//! Worklist-based Generic Monomorphization pass for U-Lang.
//!
//! Specializes generic structs (`type Pair<A, B>`), generic enums (`enum Option<T>`),
//! generic impl blocks (`impl<T> Wrapper<T>`), and generic functions (`fn id<T>(x: T) -> T`)
//! into concrete AST declarations with globally unique `NodeId`s before type checking,
//! borrow checking, and ISO C99 codegen.

use crate::ast::*;
use crate::diagnostics::{Diagnostic, DiagnosticBag, Span};
use std::collections::{HashMap, HashSet, VecDeque};

pub struct Monomorphizer {
    next_id: NodeId,
    generic_structs: HashMap<String, StructDecl>,
    generic_enums: HashMap<String, EnumDecl>,
    generic_fns: HashMap<String, FunctionDecl>,
    generic_impls: Vec<ImplDecl>,

    instantiated_types: HashSet<String>,
    instantiated_fns: HashSet<String>,
    pending_types: VecDeque<(String, Vec<Type>, Span)>,
    pending_fns: VecDeque<(String, Vec<Type>, Span)>,

    emitted_decls: Vec<Declaration>,
    diagnostics: DiagnosticBag,
}

impl Monomorphizer {
    pub fn new(start_node_id: NodeId) -> Self {
        Self {
            next_id: start_node_id,
            generic_structs: HashMap::new(),
            generic_enums: HashMap::new(),
            generic_fns: HashMap::new(),
            generic_impls: Vec::new(),
            instantiated_types: HashSet::new(),
            instantiated_fns: HashSet::new(),
            pending_types: VecDeque::new(),
            pending_fns: VecDeque::new(),
            emitted_decls: Vec::new(),
            diagnostics: DiagnosticBag::new(),
        }
    }

    fn alloc_id(&mut self) -> NodeId {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn monomorphize(mut self, program: Program) -> Result<Program, Vec<Diagnostic>> {
        let mut concrete_decls = Vec::new();

        // 1. Separate generic templates from concrete declarations
        for decl in program.declarations {
            match decl {
                Declaration::Struct(s) if !s.type_params.is_empty() => {
                    self.generic_structs.insert(s.name.clone(), s);
                }
                Declaration::Enum(e) if !e.type_params.is_empty() => {
                    self.generic_enums.insert(e.name.clone(), e);
                }
                Declaration::Function(f) if !f.type_params.is_empty() => {
                    self.generic_fns.insert(f.name.clone(), f);
                }
                Declaration::Impl(imp) if !imp.type_params.is_empty() => {
                    self.generic_impls.push(imp);
                }
                other => concrete_decls.push(other),
            }
        }

        // 2. Rewrite concrete declarations, collecting initial generic instantiations
        let empty_subst = HashMap::new();
        let mut rewritten_concrete = Vec::with_capacity(concrete_decls.len());
        for decl in concrete_decls {
            rewritten_concrete.push(self.rewrite_decl(decl, &empty_subst, false));
        }

        // 3. Drain worklist until fixed point (handles nested & transitive generics!)
        while !self.pending_types.is_empty() || !self.pending_fns.is_empty() {
            while let Some((name, args, span)) = self.pending_types.pop_front() {
                self.instantiate_type(&name, &args, span);
            }
            while let Some((name, args, span)) = self.pending_fns.pop_front() {
                self.instantiate_fn(&name, &args, span);
            }
        }

        if self.diagnostics.has_errors() {
            return Err(self.diagnostics.into_vec());
        }

        // Emit monomorphized types/impls/fns before concrete declarations
        let mut all_decls = self.emitted_decls;
        all_decls.extend(rewritten_concrete);
        Ok(Program {
            declarations: all_decls,
        })
    }

    fn request_type(&mut self, name: &str, args: Vec<Type>, span: Span) -> String {
        let mangled = mangle_instance(name, &args);
        if self.instantiated_types.insert(mangled.clone()) {
            self.pending_types
                .push_back((name.to_string(), args, span));
        }
        mangled
    }

    fn request_fn(&mut self, name: &str, args: Vec<Type>, span: Span) -> String {
        let mangled = mangle_instance(name, &args);
        if self.instantiated_fns.insert(mangled.clone()) {
            self.pending_fns.push_back((name.to_string(), args, span));
        }
        mangled
    }

    fn instantiate_type(&mut self, name: &str, args: &[Type], span: Span) {
        let mangled = mangle_instance(name, args);

        if let Some(tpl) = self.generic_structs.get(name).cloned() {
            if tpl.type_params.len() != args.len() {
                self.diagnostics.push(Diagnostic::error(
                    "E0220",
                    format!(
                        "generic struct '{}' expects {} type argument(s), got {}",
                        name,
                        tpl.type_params.len(),
                        args.len()
                    ),
                    Some(span),
                ));
                return;
            }
            let subst = build_subst(&tpl.type_params, args);
            let fields = tpl
                .fields
                .into_iter()
                .map(|mut f| {
                    f.ty = self.rewrite_type(f.ty, &subst, f.span);
                    f
                })
                .collect();
            self.emitted_decls.push(Declaration::Struct(StructDecl {
                name: mangled.clone(),
                type_params: Vec::new(),
                fields,
                span: tpl.span,
            }));
            self.instantiate_impls_for(name, &mangled, args);
            return;
        }

        if let Some(tpl) = self.generic_enums.get(name).cloned() {
            if tpl.type_params.len() != args.len() {
                self.diagnostics.push(Diagnostic::error(
                    "E0220",
                    format!(
                        "generic enum '{}' expects {} type argument(s), got {}",
                        name,
                        tpl.type_params.len(),
                        args.len()
                    ),
                    Some(span),
                ));
                return;
            }
            let subst = build_subst(&tpl.type_params, args);
            let variants = tpl
                .variants
                .into_iter()
                .map(|mut v| {
                    v.payload = v.payload.map(|ty| self.rewrite_type(ty, &subst, v.span));
                    v
                })
                .collect();
            self.emitted_decls.push(Declaration::Enum(EnumDecl {
                name: mangled.clone(),
                type_params: Vec::new(),
                variants,
                span: tpl.span,
            }));
            self.instantiate_impls_for(name, &mangled, args);
            return;
        }

        self.diagnostics.push(Diagnostic::error(
            "E0215",
            format!("unknown generic type '{}'", name),
            Some(span),
        ));
    }

    fn instantiate_impls_for(&mut self, base_name: &str, mangled_name: &str, args: &[Type]) {
        let matching: Vec<ImplDecl> = self
            .generic_impls
            .iter()
            .filter(|imp| imp.target_type == base_name && imp.type_params.len() == args.len())
            .cloned()
            .collect();

        for imp in matching {
            let mut subst = build_subst(&imp.type_params, args);
            // Also rewrite bare `base_name` (from `self` params) to `mangled_name`
            subst.insert(base_name.to_string(), Type::Named(mangled_name.to_string()));

            let methods = imp
                .methods
                .into_iter()
                .map(|m| self.rewrite_fn(m, &subst, true))
                .collect();
            self.emitted_decls.push(Declaration::Impl(ImplDecl {
                type_params: Vec::new(),
                trait_name: imp.trait_name,
                target_type: mangled_name.to_string(),
                target_type_args: Vec::new(),
                methods,
                span: imp.span,
            }));
        }
    }

    fn instantiate_fn(&mut self, name: &str, args: &[Type], span: Span) {
        let mangled = mangle_instance(name, args);
        let tpl = match self.generic_fns.get(name).cloned() {
            Some(f) => f,
            None => {
                self.diagnostics.push(Diagnostic::error(
                    "E0316",
                    format!("unknown generic function '{}'", name),
                    Some(span),
                ));
                return;
            }
        };
        if tpl.type_params.len() != args.len() {
            self.diagnostics.push(Diagnostic::error(
                "E0220",
                format!(
                    "generic function '{}' expects {} type argument(s), got {}",
                    name,
                    tpl.type_params.len(),
                    args.len()
                ),
                Some(span),
            ));
            return;
        }
        let subst = build_subst(&tpl.type_params, args);
        let mut specialized = self.rewrite_fn(tpl, &subst, true);
        specialized.name = mangled;
        specialized.type_params.clear();
        self.emitted_decls.push(Declaration::Function(specialized));
    }

    // ==================== Recursive AST Rewriting ====================

    fn rewrite_decl(
        &mut self,
        decl: Declaration,
        subst: &HashMap<String, Type>,
        reallocate_ids: bool,
    ) -> Declaration {
        match decl {
            Declaration::Function(f) => {
                Declaration::Function(self.rewrite_fn(f, subst, reallocate_ids))
            }
            Declaration::Struct(mut s) => {
                s.fields = s
                    .fields
                    .into_iter()
                    .map(|mut f| {
                        f.ty = self.rewrite_type(f.ty, subst, f.span);
                        f
                    })
                    .collect();
                Declaration::Struct(s)
            }
            Declaration::Enum(mut e) => {
                e.variants = e
                    .variants
                    .into_iter()
                    .map(|mut v| {
                        v.payload = v.payload.map(|ty| self.rewrite_type(ty, subst, v.span));
                        v
                    })
                    .collect();
                Declaration::Enum(e)
            }
            Declaration::Impl(mut imp) => {
                imp.methods = imp
                    .methods
                    .into_iter()
                    .map(|m| self.rewrite_fn(m, subst, reallocate_ids))
                    .collect();
                Declaration::Impl(imp)
            }
            Declaration::Actor(mut a) => {
                a.state_vars = a
                    .state_vars
                    .into_iter()
                    .map(|mut sv| {
                        if reallocate_ids {
                            sv.id = self.alloc_id();
                        }
                        sv.ty = sv.ty.map(|t| self.rewrite_type(t, subst, sv.span));
                        sv.initializer = self.rewrite_expr(sv.initializer, subst, reallocate_ids);
                        sv
                    })
                    .collect();
                a.methods = a
                    .methods
                    .into_iter()
                    .map(|m| self.rewrite_fn(m, subst, reallocate_ids))
                    .collect();
                Declaration::Actor(a)
            }
            other => other,
        }
    }

    fn rewrite_fn(
        &mut self,
        mut f: FunctionDecl,
        subst: &HashMap<String, Type>,
        reallocate_ids: bool,
    ) -> FunctionDecl {
        if reallocate_ids {
            f.id = self.alloc_id();
        }
        f.params = f
            .params
            .into_iter()
            .map(|mut p| {
                p.ty = self.rewrite_type(p.ty, subst, p.span);
                p
            })
            .collect();
        f.return_type = self.rewrite_type(f.return_type, subst, f.span);
        f.body = f
            .body
            .into_iter()
            .map(|s| self.rewrite_stmt(s, subst, reallocate_ids))
            .collect();
        f
    }

    fn rewrite_stmt(
        &mut self,
        mut stmt: Statement,
        subst: &HashMap<String, Type>,
        reallocate_ids: bool,
    ) -> Statement {
        if reallocate_ids {
            stmt.id = self.alloc_id();
        }
        stmt.kind = match stmt.kind {
            StmtKind::Let {
                name,
                mutable,
                ty,
                value,
            } => StmtKind::Let {
                name,
                mutable,
                ty: ty.map(|t| self.rewrite_type(t, subst, stmt.span)),
                value: self.rewrite_expr(value, subst, reallocate_ids),
            },
            StmtKind::Assign { target, value } => StmtKind::Assign {
                target: self.rewrite_expr(target, subst, reallocate_ids),
                value: self.rewrite_expr(value, subst, reallocate_ids),
            },
            StmtKind::If {
                condition,
                then_branch,
                else_branch,
            } => StmtKind::If {
                condition: self.rewrite_expr(condition, subst, reallocate_ids),
                then_branch: then_branch
                    .into_iter()
                    .map(|s| self.rewrite_stmt(s, subst, reallocate_ids))
                    .collect(),
                else_branch: else_branch.map(|eb| {
                    eb.into_iter()
                        .map(|s| self.rewrite_stmt(s, subst, reallocate_ids))
                        .collect()
                }),
            },
            StmtKind::Match { scrutinee, arms } => StmtKind::Match {
                scrutinee: self.rewrite_expr(scrutinee, subst, reallocate_ids),
                arms: arms
                    .into_iter()
                    .map(|mut arm| {
                        if reallocate_ids {
                            arm.id = self.alloc_id();
                        }
                        arm.body = arm
                            .body
                            .into_iter()
                            .map(|s| self.rewrite_stmt(s, subst, reallocate_ids))
                            .collect();
                        arm
                    })
                    .collect(),
            },
            StmtKind::While { condition, body } => StmtKind::While {
                condition: self.rewrite_expr(condition, subst, reallocate_ids),
                body: body
                    .into_iter()
                    .map(|s| self.rewrite_stmt(s, subst, reallocate_ids))
                    .collect(),
            },
            StmtKind::ForRange {
                variable,
                start,
                end,
                body,
            } => StmtKind::ForRange {
                variable,
                start: self.rewrite_expr(start, subst, reallocate_ids),
                end: self.rewrite_expr(end, subst, reallocate_ids),
                body: body
                    .into_iter()
                    .map(|s| self.rewrite_stmt(s, subst, reallocate_ids))
                    .collect(),
            },
            StmtKind::Return(opt) => {
                StmtKind::Return(opt.map(|e| self.rewrite_expr(e, subst, reallocate_ids)))
            }
            StmtKind::Unsafe(body) => StmtKind::Unsafe(
                body.into_iter()
                    .map(|s| self.rewrite_stmt(s, subst, reallocate_ids))
                    .collect(),
            ),
            StmtKind::Expr(e) => StmtKind::Expr(self.rewrite_expr(e, subst, reallocate_ids)),
            StmtKind::Break => StmtKind::Break,
            StmtKind::Continue => StmtKind::Continue,
        };
        stmt
    }

    fn rewrite_expr(
        &mut self,
        mut expr: Expression,
        subst: &HashMap<String, Type>,
        reallocate_ids: bool,
    ) -> Expression {
        if reallocate_ids {
            expr.id = self.alloc_id();
        }
        let span = expr.span;
        expr.kind = match expr.kind {
            ExprKind::StructInit {
                name,
                type_args,
                fields,
            } => {
                let fields = fields
                    .into_iter()
                    .map(|(k, v)| (k, self.rewrite_expr(v, subst, reallocate_ids)))
                    .collect();
                if !type_args.is_empty() {
                    let concrete: Vec<Type> = type_args
                        .into_iter()
                        .map(|t| self.rewrite_type(t, subst, span))
                        .collect();
                    let mangled = self.request_type(&name, concrete, span);
                    ExprKind::StructInit {
                        name: mangled,
                        type_args: Vec::new(),
                        fields,
                    }
                } else {
                    ExprKind::StructInit {
                        name,
                        type_args: Vec::new(),
                        fields,
                    }
                }
            }
            ExprKind::EnumInit {
                enum_name,
                type_args,
                variant_name,
                payload,
            } => {
                let payload = payload.map(|p| Box::new(self.rewrite_expr(*p, subst, reallocate_ids)));
                if !type_args.is_empty() {
                    let concrete: Vec<Type> = type_args
                        .into_iter()
                        .map(|t| self.rewrite_type(t, subst, span))
                        .collect();
                    let mangled = self.request_type(&enum_name, concrete, span);
                    ExprKind::EnumInit {
                        enum_name: mangled,
                        type_args: Vec::new(),
                        variant_name,
                        payload,
                    }
                } else if let Some(Type::Named(mapped)) = subst.get(&enum_name) {
                    ExprKind::EnumInit {
                        enum_name: mapped.clone(),
                        type_args: Vec::new(),
                        variant_name,
                        payload,
                    }
                } else {
                    ExprKind::EnumInit {
                        enum_name,
                        type_args: Vec::new(),
                        variant_name,
                        payload,
                    }
                }
            }
            ExprKind::Call {
                callee,
                type_args,
                args,
            } => {
                let args = args
                    .into_iter()
                    .map(|a| self.rewrite_expr(a, subst, reallocate_ids))
                    .collect();
                if !type_args.is_empty() {
                    let concrete: Vec<Type> = type_args
                        .into_iter()
                        .map(|t| self.rewrite_type(t, subst, span))
                        .collect();
                    if matches!(callee.as_str(), "vec_new" | "hashmap_new") {
                        ExprKind::Call {
                            callee,
                            type_args: concrete,
                            args,
                        }
                    } else {
                        let mangled = self.request_fn(&callee, concrete, span);
                        ExprKind::Call {
                            callee: mangled,
                            type_args: Vec::new(),
                            args,
                        }
                    }
                } else {
                    ExprKind::Call {
                        callee,
                        type_args: Vec::new(),
                        args,
                    }
                }
            }
            ExprKind::Binary { left, op, right } => ExprKind::Binary {
                left: Box::new(self.rewrite_expr(*left, subst, reallocate_ids)),
                op,
                right: Box::new(self.rewrite_expr(*right, subst, reallocate_ids)),
            },
            ExprKind::Unary { op, operand } => ExprKind::Unary {
                op,
                operand: Box::new(self.rewrite_expr(*operand, subst, reallocate_ids)),
            },
            ExprKind::Borrow { mutable, operand } => ExprKind::Borrow {
                mutable,
                operand: Box::new(self.rewrite_expr(*operand, subst, reallocate_ids)),
            },
            ExprKind::MethodCall {
                receiver,
                method,
                args,
            } => ExprKind::MethodCall {
                receiver: Box::new(self.rewrite_expr(*receiver, subst, reallocate_ids)),
                method,
                args: args
                    .into_iter()
                    .map(|a| self.rewrite_expr(a, subst, reallocate_ids))
                    .collect(),
            },
            ExprKind::FieldAccess { receiver, field } => ExprKind::FieldAccess {
                receiver: Box::new(self.rewrite_expr(*receiver, subst, reallocate_ids)),
                field,
            },
            ExprKind::Index { target, index } => ExprKind::Index {
                target: Box::new(self.rewrite_expr(*target, subst, reallocate_ids)),
                index: Box::new(self.rewrite_expr(*index, subst, reallocate_ids)),
            },
            other => other,
        };
        expr
    }

    fn rewrite_type(&mut self, ty: Type, subst: &HashMap<String, Type>, span: Span) -> Type {
        match ty {
            Type::Named(ref n) => {
                if let Some(replacement) = subst.get(n) {
                    replacement.clone()
                } else {
                    ty
                }
            }
            Type::Generic { name, args } => {
                let concrete: Vec<Type> = args
                    .into_iter()
                    .map(|a| self.rewrite_type(a, subst, span))
                    .collect();
                let mangled = self.request_type(&name, concrete, span);
                Type::Named(mangled)
            }
            Type::Box(inner) => Type::Box(Box::new(self.rewrite_type(*inner, subst, span))),
            Type::Vec(inner) => Type::Vec(Box::new(self.rewrite_type(*inner, subst, span))),
            Type::HashMap(k, v) => Type::HashMap(
                Box::new(self.rewrite_type(*k, subst, span)),
                Box::new(self.rewrite_type(*v, subst, span)),
            ),
            Type::Ref { mutable, inner } => Type::Ref {
                mutable,
                inner: Box::new(self.rewrite_type(*inner, subst, span)),
            },
            Type::Function { params, ret } => Type::Function {
                params: params
                    .into_iter()
                    .map(|p| self.rewrite_type(p, subst, span))
                    .collect(),
                ret: Box::new(self.rewrite_type(*ret, subst, span)),
            },
            other => other,
        }
    }
}

fn build_subst(params: &[String], args: &[Type]) -> HashMap<String, Type> {
    params
        .iter()
        .cloned()
        .zip(args.iter().cloned())
        .collect()
}

pub fn mangle_instance(base: &str, args: &[Type]) -> String {
    let parts: Vec<String> = args.iter().map(mangle_arg).collect();
    format!("{}__{}", base, parts.join("__"))
}

fn mangle_arg(ty: &Type) -> String {
    match ty {
        Type::I32 => "i32".to_string(),
        Type::I64 => "i64".to_string(),
        Type::F64 => "f64".to_string(),
        Type::Bool => "bool".to_string(),
        Type::Void => "void".to_string(),
        Type::Str => "str".to_string(),
        Type::OwnedStr => "String".to_string(),
        Type::Ptr => "ptr".to_string(),
        Type::Box(inner) => format!("Box_{}", mangle_arg(inner)),
        Type::Vec(inner) => format!("Vec_{}", mangle_arg(inner)),
        Type::HashMap(k, v) => format!("HM_{}_{}", mangle_arg(k), mangle_arg(v)),
        Type::Ref { mutable: false, inner } => format!("Ref_{}", mangle_arg(inner)),
        Type::Ref { mutable: true, inner } => format!("MutRef_{}", mangle_arg(inner)),
        Type::Named(n) => n.clone(),
        Type::Generic { name, args } => mangle_instance(name, args),
        Type::ActorRef(n) => format!("Actor_{}", n),
        Type::Function { .. } => "Fn".to_string(),
    }
}
