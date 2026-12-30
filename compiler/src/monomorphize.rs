//! Worklist-based Generic Monomorphization, Call-Site Type Inference, and Trait Bound Checking.
//!
//! Specializes generic structs (`type Pair<A, B>`), generic enums (`enum Option<T>`),
//! generic impl blocks (`impl<T: Bound> Wrapper<T>`), and generic functions
//! (`fn render<T: Drawable>(x: &T)`) into concrete AST declarations with globally
//! unique `NodeId`s.
//!
//! Supports:
//! - Explicit type arguments (`identity<i32>(42)`)
//! - Call-site type-argument inference via recursive unification (`identity(42)`, `swap_pair(p)`)
//! - Trait bound verification (`<T: Trait1 + Trait2>`, including built-in `Copy` and `Clone`)

use crate::ast::*;
use crate::diagnostics::{Diagnostic, DiagnosticBag, Span};
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Default)]
struct InferEnv {
    scopes: Vec<HashMap<String, Type>>,
}

impl InferEnv {
    fn new() -> Self {
        Self { scopes: Vec::new() }
    }

    fn enter(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn exit(&mut self) {
        self.scopes.pop();
    }

    fn bind(&mut self, name: String, ty: Type) {
        if let Some(s) = self.scopes.last_mut() {
            s.insert(name, ty);
        }
    }

    fn lookup(&self, name: &str) -> Option<&Type> {
        for s in self.scopes.iter().rev() {
            if let Some(t) = s.get(name) {
                return Some(t);
            }
        }
        None
    }
}

pub struct Monomorphizer {
    next_id: NodeId,
    generic_structs: HashMap<String, StructDecl>,
    generic_enums: HashMap<String, EnumDecl>,
    generic_fns: HashMap<String, FunctionDecl>,
    generic_impls: Vec<ImplDecl>,

    /// All declared trait names (for validating trait bounds).
    known_traits: HashSet<String>,
    /// Trait declarations (used to materialize default method implementations into impl blocks).
    traits: HashMap<String, TraitDecl>,
    /// Concrete `(trait_name, concrete_type_name)` pairs that are implemented.
    trait_impls: HashSet<(String, String)>,

    /// Reverse map: `"Pair__String__Box_i32"` -> `("Pair", [OwnedStr, Box(I32)])`
    /// Used by call-site unification to match `Pair<A, B>` against an instantiated `Pair__...`.
    mangled_to_generic: HashMap<String, (String, Vec<Type>)>,

    /// Concrete type metadata for call-site expression type inference.
    fn_returns: HashMap<String, Type>,
    fn_sigs: HashMap<String, (Vec<Type>, Type)>,
    consts: HashMap<String, Type>,
    struct_fields: HashMap<String, HashMap<String, Type>>,
    enum_variants: HashMap<String, HashMap<String, Option<Type>>>,
    method_returns: HashMap<(String, String), Type>,

    instantiated_types: HashSet<String>,
    instantiated_fns: HashSet<String>,
    pending_types: VecDeque<(String, Vec<Type>, Span)>,
    pending_fns: VecDeque<(String, Vec<Type>, Span)>,
    /// Deferred trait bound checks verified once all monomorphized impls are registered.
    bound_checks: Vec<(TypeParam, Type, String, Span)>,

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
            known_traits: HashSet::new(),
            traits: HashMap::new(),
            trait_impls: HashSet::new(),
            mangled_to_generic: HashMap::new(),
            fn_returns: HashMap::new(),
            fn_sigs: HashMap::new(),
            consts: HashMap::new(),
            struct_fields: HashMap::new(),
            enum_variants: HashMap::new(),
            method_returns: HashMap::new(),
            instantiated_types: HashSet::new(),
            instantiated_fns: HashSet::new(),
            pending_types: VecDeque::new(),
            pending_fns: VecDeque::new(),
            bound_checks: Vec::new(),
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

        // 1. Separate generic templates from concrete declarations and pre-index metadata
        for decl in program.declarations {
            match decl {
                Declaration::Struct(s) if !s.type_params.is_empty() => {
                    self.generic_structs.insert(s.name.clone(), s);
                }
                Declaration::Enum(e) if !e.type_params.is_empty() => {
                    self.generic_enums.insert(e.name.clone(), e);
                }
                Declaration::Function(f) if !f.type_params.is_empty() => {
                    if f.is_export || f.is_no_mangle {
                        self.diagnostics.push(Diagnostic::error(
                            "E0301",
                            format!(
                                "generic function '{}' cannot be marked #[export] or #[no_mangle]",
                                f.name
                            ),
                            Some(f.span),
                        ));
                    }
                    if f.is_test {
                        self.diagnostics.push(Diagnostic::error(
                            "E0301",
                            format!("#[test] function '{}' cannot be generic", f.name),
                            Some(f.span),
                        ));
                    }
                    self.generic_fns.insert(f.name.clone(), f);
                }
                Declaration::Impl(imp) if !imp.type_params.is_empty() => {
                    self.generic_impls.push(imp);
                }
                other => {
                    self.index_concrete_decl_header(&other);
                    concrete_decls.push(other);
                }
            }
        }

        // 1b. Materialize default trait methods into concrete impl blocks before rewriting/indexing
        //     so that default method bodies get rewritten and return-type indexed cleanly.
        let empty_subst = HashMap::new();
        for decl in &mut concrete_decls {
            if let Declaration::Impl(imp) = decl {
                self.materialize_default_trait_methods(imp, &empty_subst);
            }
        }

        // 2. Rewrite concrete declarations (also pre-resolving types in signatures so inference sees concrete types)
        let mut rewritten_concrete = Vec::with_capacity(concrete_decls.len());
        for decl in concrete_decls {
            let rw = self.rewrite_decl(decl, &empty_subst, false);
            self.index_concrete_decl_header(&rw);
            rewritten_concrete.push(rw);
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

        // 4. Verify all recorded trait bounds against the complete set of concrete + monomorphized impls
        let checks = std::mem::take(&mut self.bound_checks);
        for (tp, concrete_ty, owner_desc, use_span) in checks {
            self.verify_single_param_bounds(&tp, &concrete_ty, &owner_desc, use_span);
        }

        if self.diagnostics.has_errors() {
            return Err(self.diagnostics.into_vec());
        }

        let mut all_decls = self.emitted_decls;
        all_decls.extend(rewritten_concrete);
        Ok(Program {
            declarations: all_decls,
        })
    }

    fn index_concrete_decl_header(&mut self, decl: &Declaration) {
        match decl {
            Declaration::Const(c) => {
                self.consts.insert(c.name.clone(), c.ty.clone());
            }
            Declaration::Trait(t) => {
                self.known_traits.insert(t.name.clone());
                self.traits.insert(t.name.clone(), t.clone());
            }
            Declaration::Struct(s) => {
                let mut flds = HashMap::new();
                for f in &s.fields {
                    flds.insert(f.name.clone(), f.ty.clone());
                }
                self.struct_fields.insert(s.name.clone(), flds);
            }
            Declaration::Enum(e) => {
                let mut vars = HashMap::new();
                for v in &e.variants {
                    vars.insert(v.name.clone(), v.payload.clone());
                }
                self.enum_variants.insert(e.name.clone(), vars);
            }
            Declaration::Impl(imp) => {
                if let Some(tr) = &imp.trait_name {
                    self.trait_impls
                        .insert((tr.clone(), imp.target_type.clone()));
                }
                for m in &imp.methods {
                    self.method_returns.insert(
                        (imp.target_type.clone(), m.name.clone()),
                        m.return_type.clone(),
                    );
                }
            }
            Declaration::Function(f) => {
                let ret = if f.is_async {
                    Type::Future(Box::new(f.return_type.clone()))
                } else {
                    f.return_type.clone()
                };
                self.fn_returns.insert(f.name.clone(), ret.clone());
                if !f.is_async {
                    self.fn_sigs.insert(
                        f.name.clone(),
                        (f.params.iter().map(|p| p.ty.clone()).collect(), ret),
                    );
                }
            }
            Declaration::ExternBlock(eb) => {
                for ef in &eb.functions {
                    self.fn_returns
                        .insert(ef.name.clone(), ef.return_type.clone());
                }
            }
            Declaration::Actor(a) => {
                for m in &a.methods {
                    self.method_returns
                        .insert((a.name.clone(), m.name.clone()), m.return_type.clone());
                }
            }
            _ => {}
        }
    }

    fn request_type(&mut self, name: &str, args: Vec<Type>, span: Span) -> String {
        let mangled = mangle_instance(name, &args);
        self.mangled_to_generic
            .insert(mangled.clone(), (name.to_string(), args.clone()));
        if self.instantiated_types.insert(mangled.clone()) {
            self.pending_types
                .push_back((name.to_string(), args, span));
        }
        mangled
    }

    fn request_fn(&mut self, name: &str, args: Vec<Type>, span: Span) -> String {
        let mangled = mangle_instance(name, &args);
        if self.instantiated_fns.insert(mangled.clone()) {
            // Pre-register specialized return type so nested calls (e.g. `id(id(42))`) infer cleanly!
            if let Some(tpl) = self.generic_fns.get(name).cloned() {
                if tpl.type_params.len() == args.len() {
                    let subst = build_subst(&tpl.type_params, &args);
                    let ret_ty = self.rewrite_type(tpl.return_type, &subst, span);
                    let ext_ret = if tpl.is_async {
                        Type::Future(Box::new(ret_ty))
                    } else {
                        ret_ty
                    };
                    self.fn_returns.insert(mangled.clone(), ext_ret);
                }
            }
            self.pending_fns.push_back((name.to_string(), args, span));
        }
        mangled
    }

    fn record_bound_checks(
        &mut self,
        type_params: &[TypeParam],
        args: &[Type],
        owner_desc: &str,
        span: Span,
    ) {
        for (tp, arg) in type_params.iter().zip(args.iter()) {
            if !tp.bounds.is_empty() {
                self.bound_checks
                    .push((tp.clone(), arg.clone(), owner_desc.to_string(), span));
            }
        }
    }

    fn verify_single_param_bounds(
        &mut self,
        tp: &TypeParam,
        concrete_ty: &Type,
        owner_desc: &str,
        span: Span,
    ) {
        for bound in &tp.bounds {
            if bound == "Copy" {
                if !concrete_ty.is_copy() {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "E0221",
                            format!(
                                "type '{}' does not satisfy trait bound 'Copy' required by '{}'",
                                concrete_ty, owner_desc
                            ),
                            Some(span),
                        )
                        .with_hint(format!(
                            "type parameter '{}' requires Copy (only primitives, str, ptr, and &T are Copy)",
                            tp.name
                        )),
                    );
                }
                continue;
            }
            if bound == "Clone" {
                if matches!(concrete_ty, Type::Ref { mutable: true, .. }) {
                    self.diagnostics.push(Diagnostic::error(
                        "E0221",
                        format!(
                            "type '{}' does not satisfy trait bound 'Clone' required by '{}'",
                            concrete_ty, owner_desc
                        ),
                        Some(span),
                    ));
                }
                continue;
            }
            if !self.known_traits.contains(bound) {
                self.diagnostics.push(Diagnostic::error(
                    "E0211",
                    format!(
                        "unknown trait '{}' in bound on type parameter '{}' of '{}'",
                        bound, tp.name, owner_desc
                    ),
                    Some(tp.span),
                ));
                continue;
            }

            let satisfied = match concrete_ty {
                Type::Named(tname) => self.trait_impls.contains(&(bound.clone(), tname.clone())),
                _ => false,
            };
            if !satisfied {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E0221",
                        format!(
                            "type '{}' does not satisfy trait bound '{}' required by '{}'",
                            concrete_ty, bound, owner_desc
                        ),
                        Some(span),
                    )
                    .with_hint(format!(
                        "implement `impl {} for {} {{ ... }}`",
                        bound, concrete_ty
                    )),
                );
            }
        }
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
            self.record_bound_checks(&tpl.type_params, args, name, span);
            let subst = build_subst(&tpl.type_params, args);
            let fields: Vec<StructField> = tpl
                .fields
                .into_iter()
                .map(|mut f| {
                    f.ty = self.rewrite_type(f.ty, &subst, f.span);
                    f
                })
                .collect();
            let decl = Declaration::Struct(StructDecl {
                name: mangled.clone(),
                is_pub: tpl.is_pub,
                is_repr_c: tpl.is_repr_c,
                module_id: tpl.module_id,
                type_params: Vec::new(),
                fields,
                span: tpl.span,
            });
            self.index_concrete_decl_header(&decl);
            self.emitted_decls.push(decl);
            self.instantiate_impls_for(name, &mangled, args, span);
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
            self.record_bound_checks(&tpl.type_params, args, name, span);
            let subst = build_subst(&tpl.type_params, args);
            let variants = tpl
                .variants
                .into_iter()
                .map(|mut v| {
                    v.payload = v.payload.map(|ty| self.rewrite_type(ty, &subst, v.span));
                    v
                })
                .collect();
            let decl = Declaration::Enum(EnumDecl {
                name: mangled.clone(),
                is_pub: tpl.is_pub,
                is_repr_c: tpl.is_repr_c,
                module_id: tpl.module_id,
                type_params: Vec::new(),
                variants,
                span: tpl.span,
            });
            self.index_concrete_decl_header(&decl);
            self.emitted_decls.push(decl);
            self.instantiate_impls_for(name, &mangled, args, span);
            return;
        }

        self.diagnostics.push(Diagnostic::error(
            "E0215",
            format!("unknown generic type '{}'", name),
            Some(span),
        ));
    }

    fn instantiate_impls_for(
        &mut self,
        base_name: &str,
        mangled_name: &str,
        args: &[Type],
        use_span: Span,
    ) {
        let matching: Vec<ImplDecl> = self
            .generic_impls
            .iter()
            .filter(|imp| imp.target_type == base_name && imp.type_params.len() == args.len())
            .cloned()
            .collect();

        for imp in matching {
            let owner_desc = match &imp.trait_name {
                Some(tr) => format!("impl {} for {}", tr, base_name),
                None => format!("impl {}", base_name),
            };
            self.record_bound_checks(&imp.type_params, args, &owner_desc, use_span);

            let mut subst = build_subst(&imp.type_params, args);
            subst.insert(base_name.to_string(), Type::Named(mangled_name.to_string()));

            let mut assoc_subst = subst.clone();
            let assoc_types: Vec<(String, Type)> = imp
                .assoc_types
                .into_iter()
                .map(|(assoc_name, ty)| {
                    let concrete_ty = self.rewrite_type(ty, &subst, imp.span);
                    assoc_subst.insert(format!("Self::{}", assoc_name), concrete_ty.clone());
                    (assoc_name, concrete_ty)
                })
                .collect();

            let methods = imp
                .methods
                .into_iter()
                .map(|m| self.rewrite_fn(m, &assoc_subst, true))
                .collect();
            let mut decl_impl = ImplDecl {
                type_params: Vec::new(),
                trait_name: imp.trait_name,
                target_type: mangled_name.to_string(),
                target_type_args: Vec::new(),
                assoc_types,
                methods,
                module_id: imp.module_id,
                span: imp.span,
            };
            self.materialize_default_trait_methods(&mut decl_impl, &assoc_subst);
            let decl = Declaration::Impl(decl_impl);
            self.index_concrete_decl_header(&decl);
            self.emitted_decls.push(decl);
        }
    }

    fn materialize_default_trait_methods(
        &mut self,
        imp: &mut ImplDecl,
        subst: &HashMap<String, Type>,
    ) {
        let Some(trait_name) = imp.trait_name.clone() else {
            return;
        };
        let Some(trait_decl) = self.traits.get(&trait_name).cloned() else {
            return;
        };

        let self_ty = if imp.target_type_args.is_empty() {
            Type::Named(imp.target_type.clone())
        } else {
            Type::Generic {
                name: imp.target_type.clone(),
                args: imp.target_type_args.clone(),
            }
        };
        let mut method_subst = subst.clone();
        method_subst.insert("Self".to_string(), self_ty);
        let assoc_types = imp.assoc_types.clone();
        for (assoc_name, ty) in assoc_types {
            let concrete_ty = self.rewrite_type(ty, subst, imp.span);
            method_subst.insert(format!("Self::{}", assoc_name), concrete_ty);
        }

        for sig in trait_decl.methods {
            let Some(default_body) = sig.body else {
                continue;
            };
            if imp.methods.iter().any(|m| m.name == sig.name) {
                continue;
            }
            let synth = FunctionDecl {
                id: self.alloc_id(),
                name: sig.name,
                is_async: false,
                is_pub: true,
                is_export: false,
                export_name: None,
                is_no_mangle: false,
                is_test: false,
                is_ignore: false,
                module_id: imp.module_id,
                type_params: Vec::new(),
                params: sig.params,
                return_type: sig.return_type,
                body: default_body,
                span: sig.span,
            };
            let rewritten = self.rewrite_fn(synth, &method_subst, true);
            self.method_returns.insert(
                (imp.target_type.clone(), rewritten.name.clone()),
                rewritten.return_type.clone(),
            );
            imp.methods.push(rewritten);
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
        self.record_bound_checks(&tpl.type_params, args, name, span);
        let subst = build_subst(&tpl.type_params, args);
        let mut specialized = self.rewrite_fn(tpl, &subst, true);
        specialized.name = mangled;
        specialized.type_params.clear();
        let decl = Declaration::Function(specialized);
        self.index_concrete_decl_header(&decl);
        self.emitted_decls.push(decl);
    }

    // ==================== Call-Site Type Argument Inference ====================

    fn infer_generic_call_args(
        &mut self,
        callee: &str,
        args: &[Expression],
        env: &InferEnv,
        span: Span,
    ) -> Option<Vec<Type>> {
        let tpl = self.generic_fns.get(callee)?.clone();
        let param_names: HashSet<String> =
            tpl.type_params.iter().map(|tp| tp.name.clone()).collect();
        let mut bindings: HashMap<String, Type> = HashMap::new();

        for (param, arg_expr) in tpl.params.iter().zip(args.iter()) {
            if let Some(arg_ty) = self.infer_expr_type(arg_expr, env) {
                if let Err((tp_name, prev_ty, new_ty)) =
                    self.unify_type(&param.ty, &arg_ty, &param_names, &mut bindings)
                {
                    self.diagnostics.push(Diagnostic::error(
                        "E0222",
                        format!(
                            "conflicting inferred types for type parameter '{}' in call to '{}': '{}' vs '{}'",
                            tp_name, callee, prev_ty, new_ty
                        ),
                        Some(arg_expr.span),
                    ));
                    return None;
                }
            }
        }

        let mut inferred = Vec::with_capacity(tpl.type_params.len());
        for tp in &tpl.type_params {
            match bindings.get(&tp.name) {
                Some(ty) => inferred.push(ty.clone()),
                None => {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "E0222",
                            format!(
                                "cannot infer type argument '{}' in call to generic function '{}'",
                                tp.name, callee
                            ),
                            Some(span),
                        )
                        .with_hint(format!(
                            "specify type arguments explicitly, e.g. `{}<...>(...)`",
                            callee
                        )),
                    );
                    return None;
                }
            }
        }
        Some(inferred)
    }

    fn unify_type(
        &self,
        pattern: &Type,
        concrete: &Type,
        param_names: &HashSet<String>,
        bindings: &mut HashMap<String, Type>,
    ) -> Result<(), (String, Type, Type)> {
        match (pattern, concrete) {
            (Type::Named(p), c) if param_names.contains(p) => {
                if let Some(existing) = bindings.get(p) {
                    if existing != c {
                        return Err((p.clone(), existing.clone(), c.clone()));
                    }
                } else {
                    bindings.insert(p.clone(), c.clone());
                }
                Ok(())
            }
            (
                Type::Ref {
                    mutable: p_mut,
                    inner: p_in,
                },
                Type::Ref {
                    mutable: c_mut,
                    inner: c_in,
                },
            ) => {
                // `&mut T` can coerce to `&T`
                if !*p_mut || *c_mut {
                    self.unify_type(p_in, c_in, param_names, bindings)
                } else {
                    Ok(())
                }
            }
            (Type::Box(p_in), Type::Box(c_in))
            | (Type::Vec(p_in), Type::Vec(c_in))
            | (Type::Future(p_in), Type::Future(c_in)) => {
                self.unify_type(p_in, c_in, param_names, bindings)
            }
            (Type::HashMap(pk, pv), Type::HashMap(ck, cv)) => {
                self.unify_type(pk, ck, param_names, bindings)?;
                self.unify_type(pv, cv, param_names, bindings)
            }
            (
                Type::Generic {
                    name: p_name,
                    args: p_args,
                },
                Type::Named(c_mangled),
            ) => {
                if let Some((c_base, c_args)) = self.mangled_to_generic.get(c_mangled) {
                    if c_base == p_name && c_args.len() == p_args.len() {
                        for (pa, ca) in p_args.iter().zip(c_args.iter()) {
                            self.unify_type(pa, ca, param_names, bindings)?;
                        }
                    }
                }
                Ok(())
            }
            (
                Type::Generic {
                    name: p_name,
                    args: p_args,
                },
                Type::Generic {
                    name: c_name,
                    args: c_args,
                },
            ) if p_name == c_name && p_args.len() == c_args.len() => {
                for (pa, ca) in p_args.iter().zip(c_args.iter()) {
                    self.unify_type(pa, ca, param_names, bindings)?;
                }
                Ok(())
            }
            (Type::Tuple(p_elems), Type::Tuple(c_elems)) if p_elems.len() == c_elems.len() => {
                for (pe, ce) in p_elems.iter().zip(c_elems.iter()) {
                    self.unify_type(pe, ce, param_names, bindings)?;
                }
                Ok(())
            }
            (
                Type::Function {
                    params: p_params,
                    ret: p_ret,
                },
                Type::Function {
                    params: c_params,
                    ret: c_ret,
                },
            ) if p_params.len() == c_params.len() => {
                for (pp, cp) in p_params.iter().zip(c_params.iter()) {
                    self.unify_type(pp, cp, param_names, bindings)?;
                }
                self.unify_type(p_ret, c_ret, param_names, bindings)
            }
            _ => Ok(()),
        }
    }

    fn bind_tuple_pattern_types(env: &mut InferEnv, bindings: &[TuplePattern], ty: Option<Type>) {
        if let Some(Type::Tuple(elems)) = ty {
            for (pat, elem_ty) in bindings.iter().zip(elems.into_iter()) {
                match pat {
                    TuplePattern::Ident { name, .. } => {
                        if name != "_" {
                            env.bind(name.clone(), elem_ty);
                        }
                    }
                    TuplePattern::Wildcard => {}
                    TuplePattern::Tuple(inner) => {
                        Self::bind_tuple_pattern_types(env, inner, Some(elem_ty));
                    }
                }
            }
        }
    }

    fn bind_match_pattern_types(
        &self,
        env: &mut InferEnv,
        pattern: &MatchPattern,
        scr_ty: Option<&Type>,
    ) {
        match pattern {
            MatchPattern::Variant {
                variant_name,
                binding: Some(bname),
                ..
            } => {
                if bname != "_" {
                    if let Some(pty) = self.infer_match_binding_type(scr_ty, variant_name) {
                        env.bind(bname.clone(), pty);
                    }
                }
            }
            MatchPattern::Ident(name) => {
                if name != "_" {
                    if let Some(t) = scr_ty {
                        env.bind(name.clone(), t.clone());
                    }
                }
            }
            MatchPattern::Tuple(pats) => {
                if let Some(Type::Tuple(elems)) = scr_ty {
                    for (pat, elem_ty) in pats.iter().zip(elems.iter()) {
                        self.bind_match_pattern_types(env, pat, Some(elem_ty));
                    }
                }
            }
            MatchPattern::Variant { .. } | MatchPattern::Literal(_) | MatchPattern::Wildcard => {}
        }
    }

    fn infer_expr_type(&self, expr: &Expression, env: &InferEnv) -> Option<Type> {
        match &expr.kind {
            ExprKind::Literal(lit) => Some(match lit {
                Literal::Int(v) => {
                    if *v > i32::MAX as i64 || *v < i32::MIN as i64 {
                        Type::I64
                    } else {
                        Type::I32
                    }
                }
                Literal::Float(_) => Type::F64,
                Literal::Bool(_) => Type::Bool,
                Literal::Char(_) => Type::Char,
                Literal::Str(_) => Type::Str,
                Literal::Null => Type::Ptr,
            }),
            ExprKind::FormatString { .. } => Some(Type::OwnedStr),
            ExprKind::Ident(n) => env
                .lookup(n)
                .cloned()
                .or_else(|| self.consts.get(n).cloned())
                .or_else(|| {
                    self.fn_sigs.get(n).map(|(params, ret)| Type::Function {
                        params: params.clone(),
                        ret: Box::new(ret.clone()),
                    })
                }),
            ExprKind::SelfValue => env.lookup("self").cloned(),
            ExprKind::StructInit { name, .. } => Some(Type::Named(name.clone())),
            ExprKind::EnumInit { enum_name, .. } => Some(Type::Named(enum_name.clone())),
            ExprKind::Spawn { actor_name } => Some(Type::ActorRef(actor_name.clone())),
            ExprKind::Borrow { mutable, operand } => Some(Type::Ref {
                mutable: *mutable,
                inner: Box::new(self.infer_expr_type(operand, env)?),
            }),
            ExprKind::Await(operand) => match self.infer_expr_type(operand, env)? {
                Type::Future(inner) => Some(*inner),
                _ => None,
            },
            ExprKind::Cast { ty, .. } => Some(ty.clone()),
            ExprKind::Match { scrutinee, arms } => {
                let scr_ty = self.infer_expr_type(scrutinee, env);
                for arm in arms {
                    let mut arm_env = InferEnv {
                        scopes: env.scopes.clone(),
                    };
                    arm_env.enter();
                    if let MatchPattern::Variant { .. }
                    | MatchPattern::Tuple(_)
                    | MatchPattern::Ident(_) = &arm.pattern
                    {
                        self.bind_match_pattern_types(&mut arm_env, &arm.pattern, scr_ty.as_ref());
                    }
                    if let Some(t) = self.infer_expr_type(&arm.value, &arm_env) {
                        return Some(t);
                    }
                }
                None
            }
            ExprKind::If {
                then_expr,
                else_expr,
                ..
            } => self
                .infer_expr_type(then_expr, env)
                .or_else(|| self.infer_expr_type(else_expr, env)),
            ExprKind::Block { stmts, tail } => {
                let mut block_env = InferEnv {
                    scopes: env.scopes.clone(),
                };
                block_env.enter();
                for stmt in stmts {
                    match &stmt.kind {
                        StmtKind::Let {
                            name, ty, value, ..
                        } => {
                            let bound = ty
                                .clone()
                                .or_else(|| self.infer_expr_type(value, &block_env));
                            if let Some(t) = bound {
                                block_env.bind(name.clone(), t);
                            }
                        }
                        StmtKind::LetTuple {
                            bindings,
                            ty,
                            value,
                        } => {
                            let tup_ty = ty
                                .clone()
                                .or_else(|| self.infer_expr_type(value, &block_env));
                            Self::bind_tuple_pattern_types(&mut block_env, bindings, tup_ty);
                        }
                        _ => {}
                    }
                }
                self.infer_expr_type(tail, &block_env)
            }
            ExprKind::Try(operand) => {
                let inner = self.infer_expr_type(operand, env)?;
                if let Type::Named(ename) = inner {
                    let vars = self.enum_variants.get(&ename)?;
                    if let Some(Some(ok_ty)) = vars.get("Ok") {
                        return Some(ok_ty.clone());
                    }
                    if let Some(Some(some_ty)) = vars.get("Some") {
                        return Some(some_ty.clone());
                    }
                }
                None
            }
            ExprKind::Unary { op, operand } => match op {
                UnaryOp::Not => Some(Type::Bool),
                UnaryOp::Neg | UnaryOp::BitNot => self.infer_expr_type(operand, env),
                UnaryOp::Deref => match self.infer_expr_type(operand, env)? {
                    Type::Ref { inner, .. } | Type::Box(inner) => Some(*inner),
                    _ => None,
                },
            },
            ExprKind::Binary { left, op, right } => match op {
                BinaryOp::Eq
                | BinaryOp::Ne
                | BinaryOp::Lt
                | BinaryOp::Le
                | BinaryOp::Gt
                | BinaryOp::Ge
                | BinaryOp::And
                | BinaryOp::Or => Some(Type::Bool),
                BinaryOp::BitAnd
                | BinaryOp::BitOr
                | BinaryOp::BitXor
                | BinaryOp::Shl
                | BinaryOp::Shr => {
                    let lt = self.infer_expr_type(left, env);
                    let rt = self.infer_expr_type(right, env);
                    if lt == rt {
                        lt
                    } else if lt == Some(Type::I64) || rt == Some(Type::I64) {
                        Some(Type::I64)
                    } else if lt.as_ref().map(|t| t.is_integer()).unwrap_or(false) {
                        lt
                    } else {
                        rt
                    }
                }
                _ => self.infer_expr_type(left, env),
            },
            ExprKind::Tuple(elems) => {
                let mut elem_tys = Vec::with_capacity(elems.len());
                for e in elems {
                    elem_tys.push(self.infer_expr_type(e, env)?);
                }
                Some(Type::Tuple(elem_tys))
            }
            ExprKind::TupleIndex { receiver, index } => {
                let rty = self.infer_expr_type(receiver, env)?;
                let base = match rty {
                    Type::Ref { inner, .. } | Type::Box(inner) => *inner,
                    other => other,
                };
                if let Type::Tuple(elems) = base {
                    elems.get(*index).cloned()
                } else {
                    None
                }
            }
            ExprKind::FieldAccess { receiver, field } => {
                let rty = self.infer_expr_type(receiver, env)?;
                let base = match rty {
                    Type::Ref { inner, .. } | Type::Box(inner) => *inner,
                    other => other,
                };
                if let Type::Named(sname) = base {
                    self.struct_fields.get(&sname)?.get(field).cloned()
                } else {
                    None
                }
            }
            ExprKind::Index { target, .. } => {
                let tty = self.infer_expr_type(target, env)?;
                let base = match tty {
                    Type::Ref { inner, .. } | Type::Box(inner) => *inner,
                    other => other,
                };
                if let Type::Vec(elem) = base {
                    Some(*elem)
                } else {
                    None
                }
            }
            ExprKind::Call {
                callee,
                type_args,
                args,
            } => match callee.as_str() {
                "string_from"
                | "string_concat"
                | "fs_read_raw"
                | "io_read_line"
                | "env_get_raw"
                | "int_to_string"
                | "float_to_string"
                | "str_slice"
                | "str_trim"
                | "str_replace"
                | "str_to_upper"
                | "str_to_lower"
                | "net_tcp_read"
                | "net_udp_recv_from" => Some(Type::OwnedStr),
                "str_parse_f64" => Some(Type::F64),
                "str_split" | "env_args" | "fs_read_dir_raw" | "net_dns_resolve" => {
                    Some(Type::Vec(Box::new(Type::OwnedStr)))
                }
                "fs_read_bytes_raw" | "crypto_random_bytes_raw" => {
                    Some(Type::Vec(Box::new(Type::U8)))
                }
                "proc_exec" | "net_tcp_local_port" | "io_last_errno" => Some(Type::I32),
                "string_len"
                | "time_now_ms"
                | "time_monotonic_ms"
                | "str_parse_i64"
                | "fs_file_size_raw"
                | "net_tcp_listen"
                | "net_tcp_accept"
                | "net_tcp_connect"
                | "net_tcp_write"
                | "net_udp_bind"
                | "net_udp_send_to"
                | "str_find" => Some(Type::I64),
                "string_eq"
                | "fs_write_raw"
                | "fs_write_bytes_raw"
                | "fs_append_raw"
                | "fs_exists"
                | "fs_remove"
                | "fs_create_dir_raw"
                | "fs_remove_dir_raw"
                | "fs_rename_raw"
                | "fs_is_dir_raw"
                | "fs_is_file_raw"
                | "net_tcp_set_timeout_ms"
                | "io_last_ok"
                | "env_has"
                | "str_contains"
                | "str_starts_with"
                | "str_ends_with" => Some(Type::Bool),
                "io_eprint" | "time_sleep_ms" | "proc_exit" | "net_tcp_close" => Some(Type::Void),
                "box_new" => {
                    let inner = self.infer_expr_type(args.first()?, env)?;
                    Some(Type::Box(Box::new(inner)))
                }
                "vec_new" => Some(Type::Vec(Box::new(type_args.first()?.clone()))),
                "hashmap_new" => Some(Type::HashMap(
                    Box::new(type_args.first()?.clone()),
                    Box::new(type_args.get(1)?.clone()),
                )),
                "print" | "print_int" | "print_str" | "drop" => Some(Type::Void),
                other => {
                    if let Some(Type::Function { ret, .. }) = env.lookup(other) {
                        Some((**ret).clone())
                    } else {
                        self.fn_returns.get(other).cloned()
                    }
                }
            },
            ExprKind::CallExpr { callee, .. } => match self.infer_expr_type(callee, env)? {
                Type::Function { ret, .. } => Some(*ret),
                _ => None,
            },
            ExprKind::Closure {
                params,
                return_type,
                body,
            } => {
                let param_tys: Vec<Type> = params.iter().map(|p| p.ty.clone()).collect();
                let ret_ty = if let Some(rt) = return_type {
                    rt.clone()
                } else {
                    let mut cl_env = InferEnv {
                        scopes: env.scopes.clone(),
                    };
                    cl_env.enter();
                    for p in params {
                        cl_env.bind(p.name.clone(), p.ty.clone());
                    }
                    self.infer_expr_type(body, &cl_env)?
                };
                Some(Type::Function {
                    params: param_tys,
                    ret: Box::new(ret_ty),
                })
            }
            ExprKind::MethodCall {
                receiver, method, ..
            } => {
                let rty = self.infer_expr_type(receiver, env)?;
                let base = match rty {
                    Type::Ref { inner, .. } | Type::Box(inner) => *inner,
                    other => other,
                };
                if method == "clone" {
                    return Some(base);
                }
                match &base {
                    Type::Vec(elem) => match method.as_str() {
                        "pop" => Some((**elem).clone()),
                        "len" => Some(Type::I64),
                        "is_empty" => Some(Type::Bool),
                        _ => Some(Type::Void),
                    },
                    Type::HashMap(_, val) => match method.as_str() {
                        "get_or" => Some((**val).clone()),
                        "contains_key" | "remove" => Some(Type::Bool),
                        "len" => Some(Type::I64),
                        _ => Some(Type::Void),
                    },
                    Type::Named(owner) | Type::ActorRef(owner) => {
                        self.method_returns.get(&(owner.clone(), method.clone())).cloned()
                    }
                    Type::DynTrait(trait_name) => self
                        .traits
                        .get(trait_name)
                        .and_then(|t| t.methods.iter().find(|m| &m.name == method))
                        .map(|m| m.return_type.clone()),
                    _ => None,
                }
            }
        }
    }

    // ==================== Recursive AST Rewriting ====================

    fn rewrite_decl(
        &mut self,
        decl: Declaration,
        subst: &HashMap<String, Type>,
        reallocate_ids: bool,
    ) -> Declaration {
        match decl {
            Declaration::Const(mut c) => {
                let env = InferEnv::new();
                c.ty = self.rewrite_type(c.ty, subst, c.span);
                c.value = self.rewrite_expr(c.value, subst, &env, reallocate_ids);
                Declaration::Const(c)
            }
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
                let mut assoc_subst = subst.clone();
                imp.assoc_types = imp
                    .assoc_types
                    .into_iter()
                    .map(|(assoc_name, ty)| {
                        let concrete_ty = self.rewrite_type(ty, subst, imp.span);
                        assoc_subst.insert(format!("Self::{}", assoc_name), concrete_ty.clone());
                        (assoc_name, concrete_ty)
                    })
                    .collect();
                imp.methods = imp
                    .methods
                    .into_iter()
                    .map(|m| self.rewrite_fn(m, &assoc_subst, reallocate_ids))
                    .collect();
                Declaration::Impl(imp)
            }
            Declaration::Actor(mut a) => {
                let mut env = InferEnv::new();
                env.enter();
                a.state_vars = a
                    .state_vars
                    .into_iter()
                    .map(|mut sv| {
                        if reallocate_ids {
                            sv.id = self.alloc_id();
                        }
                        sv.ty = sv.ty.map(|t| self.rewrite_type(t, subst, sv.span));
                        sv.initializer =
                            self.rewrite_expr(sv.initializer, subst, &env, reallocate_ids);
                        let inferred = sv
                            .ty
                            .clone()
                            .or_else(|| self.infer_expr_type(&sv.initializer, &env));
                        if let Some(t) = inferred {
                            env.bind(sv.name.clone(), t);
                        }
                        sv
                    })
                    .collect();
                a.methods = a
                    .methods
                    .into_iter()
                    .map(|m| self.rewrite_fn_with_outer(m, subst, &env, reallocate_ids))
                    .collect();
                Declaration::Actor(a)
            }
            other => other,
        }
    }

    fn rewrite_fn(
        &mut self,
        f: FunctionDecl,
        subst: &HashMap<String, Type>,
        reallocate_ids: bool,
    ) -> FunctionDecl {
        let env = InferEnv::new();
        self.rewrite_fn_with_outer(f, subst, &env, reallocate_ids)
    }

    fn rewrite_fn_with_outer(
        &mut self,
        mut f: FunctionDecl,
        subst: &HashMap<String, Type>,
        outer_env: &InferEnv,
        reallocate_ids: bool,
    ) -> FunctionDecl {
        if reallocate_ids {
            f.id = self.alloc_id();
        }
        let mut env = InferEnv {
            scopes: outer_env.scopes.clone(),
        };
        env.enter();
        f.params = f
            .params
            .into_iter()
            .map(|mut p| {
                p.ty = self.rewrite_type(p.ty, subst, p.span);
                env.bind(p.name.clone(), p.ty.clone());
                p
            })
            .collect();
        f.return_type = self.rewrite_type(f.return_type, subst, f.span);
        f.body = f
            .body
            .into_iter()
            .map(|s| self.rewrite_stmt(s, subst, &mut env, reallocate_ids))
            .collect();
        env.exit();
        f
    }

    fn rewrite_stmt(
        &mut self,
        mut stmt: Statement,
        subst: &HashMap<String, Type>,
        env: &mut InferEnv,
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
            } => {
                let rw_ty = ty.map(|t| self.rewrite_type(t, subst, stmt.span));
                let rw_val = self.rewrite_expr(value, subst, env, reallocate_ids);
                let bound = rw_ty
                    .clone()
                    .or_else(|| self.infer_expr_type(&rw_val, env));
                if let Some(t) = bound {
                    env.bind(name.clone(), t);
                }
                StmtKind::Let {
                    name,
                    mutable,
                    ty: rw_ty,
                    value: rw_val,
                }
            }
            StmtKind::LetTuple {
                bindings,
                ty,
                value,
            } => {
                let rw_ty = ty.map(|t| self.rewrite_type(t, subst, stmt.span));
                let rw_val = self.rewrite_expr(value, subst, env, reallocate_ids);
                let tup_ty = rw_ty
                    .clone()
                    .or_else(|| self.infer_expr_type(&rw_val, env));
                Self::bind_tuple_pattern_types(env, &bindings, tup_ty);
                StmtKind::LetTuple {
                    bindings,
                    ty: rw_ty,
                    value: rw_val,
                }
            }
            StmtKind::Assign { target, value } => StmtKind::Assign {
                target: self.rewrite_expr(target, subst, env, reallocate_ids),
                value: self.rewrite_expr(value, subst, env, reallocate_ids),
            },
            StmtKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let cond = self.rewrite_expr(condition, subst, env, reallocate_ids);
                env.enter();
                let then_b = then_branch
                    .into_iter()
                    .map(|s| self.rewrite_stmt(s, subst, env, reallocate_ids))
                    .collect();
                env.exit();
                let else_b = else_branch.map(|eb| {
                    env.enter();
                    let r = eb
                        .into_iter()
                        .map(|s| self.rewrite_stmt(s, subst, env, reallocate_ids))
                        .collect();
                    env.exit();
                    r
                });
                StmtKind::If {
                    condition: cond,
                    then_branch: then_b,
                    else_branch: else_b,
                }
            }
            StmtKind::Match { scrutinee, arms } => {
                let scr = self.rewrite_expr(scrutinee, subst, env, reallocate_ids);
                let scr_ty = self.infer_expr_type(&scr, env);
                let new_arms = arms
                    .into_iter()
                    .map(|mut arm| {
                        if reallocate_ids {
                            arm.id = self.alloc_id();
                        }
                        env.enter();
                        // Bind payload variable type if known so generic calls inside match arms infer!
                        self.bind_match_pattern_types(env, &arm.pattern, scr_ty.as_ref());
                        arm.guard = arm
                            .guard
                            .map(|g| self.rewrite_expr(g, subst, env, reallocate_ids));
                        arm.body = arm
                            .body
                            .into_iter()
                            .map(|s| self.rewrite_stmt(s, subst, env, reallocate_ids))
                            .collect();
                        env.exit();
                        arm
                    })
                    .collect();
                StmtKind::Match {
                    scrutinee: scr,
                    arms: new_arms,
                }
            }
            StmtKind::While { condition, body } => {
                let cond = self.rewrite_expr(condition, subst, env, reallocate_ids);
                env.enter();
                let b = body
                    .into_iter()
                    .map(|s| self.rewrite_stmt(s, subst, env, reallocate_ids))
                    .collect();
                env.exit();
                StmtKind::While {
                    condition: cond,
                    body: b,
                }
            }
            StmtKind::ForRange {
                variable,
                start,
                end,
                body,
            } => {
                let s_expr = self.rewrite_expr(start, subst, env, reallocate_ids);
                let e_expr = self.rewrite_expr(end, subst, env, reallocate_ids);
                let iter_ty = match (
                    self.infer_expr_type(&s_expr, env),
                    self.infer_expr_type(&e_expr, env),
                ) {
                    (Some(Type::I64), _) | (_, Some(Type::I64)) => Type::I64,
                    (Some(s), Some(e)) if s == e && s.is_integer() => s,
                    (Some(s), _) if s.is_integer() && s != Type::I32 => s,
                    _ => Type::I32,
                };
                env.enter();
                env.bind(variable.clone(), iter_ty);
                let b = body
                    .into_iter()
                    .map(|s| self.rewrite_stmt(s, subst, env, reallocate_ids))
                    .collect();
                env.exit();
                StmtKind::ForRange {
                    variable,
                    start: s_expr,
                    end: e_expr,
                    body: b,
                }
            }
            StmtKind::ForEach {
                variable,
                iterable,
                body,
            } => {
                let it_expr = self.rewrite_expr(iterable, subst, env, reallocate_ids);
                let item_ty = self.infer_expr_type(&it_expr, env).and_then(|t| match t {
                    Type::Ref { mutable, inner } => match *inner {
                        Type::Vec(elem) => Some(Type::Ref {
                            mutable,
                            inner: elem,
                        }),
                        _ => None,
                    },
                    Type::Vec(elem) => Some(*elem),
                    t if t.is_integer() => Some(t),
                    _ => None,
                });
                env.enter();
                if let Some(ty) = item_ty {
                    env.bind(variable.clone(), ty);
                }
                let b = body
                    .into_iter()
                    .map(|s| self.rewrite_stmt(s, subst, env, reallocate_ids))
                    .collect();
                env.exit();
                StmtKind::ForEach {
                    variable,
                    iterable: it_expr,
                    body: b,
                }
            }
            StmtKind::Return(opt) => {
                StmtKind::Return(opt.map(|e| self.rewrite_expr(e, subst, env, reallocate_ids)))
            }
            StmtKind::Unsafe(body) => {
                env.enter();
                let b = body
                    .into_iter()
                    .map(|s| self.rewrite_stmt(s, subst, env, reallocate_ids))
                    .collect();
                env.exit();
                StmtKind::Unsafe(b)
            }
            StmtKind::Expr(e) => StmtKind::Expr(self.rewrite_expr(e, subst, env, reallocate_ids)),
            StmtKind::Break => StmtKind::Break,
            StmtKind::Continue => StmtKind::Continue,
        };
        stmt
    }

    fn infer_match_binding_type(&self, scr_ty: Option<&Type>, variant_name: &str) -> Option<Type> {
        let scr_ty = scr_ty?;
        let (is_ref, ref_mut, enum_name) = match scr_ty {
            Type::Named(n) => (false, false, n.as_str()),
            Type::Ref { mutable, inner } => match inner.as_ref() {
                Type::Named(n) => (true, *mutable, n.as_str()),
                _ => return None,
            },
            _ => return None,
        };
        let payload_ty = self
            .enum_variants
            .get(enum_name)?
            .get(variant_name)?
            .clone()?;
        if is_ref {
            Some(Type::Ref {
                mutable: ref_mut,
                inner: Box::new(payload_ty),
            })
        } else {
            Some(payload_ty)
        }
    }

    fn rewrite_expr(
        &mut self,
        mut expr: Expression,
        subst: &HashMap<String, Type>,
        env: &InferEnv,
        reallocate_ids: bool,
    ) -> Expression {
        if reallocate_ids {
            expr.id = self.alloc_id();
        }
        let span = expr.span;
        expr.kind = match expr.kind {
            ExprKind::FormatString { parts } => ExprKind::FormatString {
                parts: parts
                    .into_iter()
                    .map(|part| match part {
                        FormatPart::Literal(s) => FormatPart::Literal(s),
                        FormatPart::Expr(e) => {
                            FormatPart::Expr(self.rewrite_expr(e, subst, env, reallocate_ids))
                        }
                    })
                    .collect(),
            },
            ExprKind::StructInit {
                name,
                type_args,
                fields,
            } => {
                let fields = fields
                    .into_iter()
                    .map(|(k, v)| (k, self.rewrite_expr(v, subst, env, reallocate_ids)))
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
                let payload =
                    payload.map(|p| Box::new(self.rewrite_expr(*p, subst, env, reallocate_ids)));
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
                let args: Vec<Expression> = args
                    .into_iter()
                    .map(|a| self.rewrite_expr(a, subst, env, reallocate_ids))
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
                } else if env.lookup(&callee).is_none() && self.generic_fns.contains_key(&callee) {
                    // Call-site generic type argument inference!
                    if let Some(inferred) = self.infer_generic_call_args(&callee, &args, env, span)
                    {
                        let mangled = self.request_fn(&callee, inferred, span);
                        ExprKind::Call {
                            callee: mangled,
                            type_args: Vec::new(),
                            args,
                        }
                    } else {
                        ExprKind::Call {
                            callee,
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
            ExprKind::CallExpr { callee, args } => ExprKind::CallExpr {
                callee: Box::new(self.rewrite_expr(*callee, subst, env, reallocate_ids)),
                args: args
                    .into_iter()
                    .map(|a| self.rewrite_expr(a, subst, env, reallocate_ids))
                    .collect(),
            },
            ExprKind::Closure {
                params,
                return_type,
                body,
            } => {
                let mut cl_env = InferEnv {
                    scopes: env.scopes.clone(),
                };
                cl_env.enter();
                let new_params: Vec<Param> = params
                    .into_iter()
                    .map(|mut p| {
                        p.ty = self.rewrite_type(p.ty, subst, p.span);
                        cl_env.bind(p.name.clone(), p.ty.clone());
                        p
                    })
                    .collect();
                let new_ret = return_type.map(|rt| self.rewrite_type(rt, subst, span));
                let new_body = self.rewrite_expr(*body, subst, &cl_env, reallocate_ids);
                ExprKind::Closure {
                    params: new_params,
                    return_type: new_ret,
                    body: Box::new(new_body),
                }
            }
            ExprKind::Binary { left, op, right } => ExprKind::Binary {
                left: Box::new(self.rewrite_expr(*left, subst, env, reallocate_ids)),
                op,
                right: Box::new(self.rewrite_expr(*right, subst, env, reallocate_ids)),
            },
            ExprKind::Unary { op, operand } => ExprKind::Unary {
                op,
                operand: Box::new(self.rewrite_expr(*operand, subst, env, reallocate_ids)),
            },
            ExprKind::Borrow { mutable, operand } => ExprKind::Borrow {
                mutable,
                operand: Box::new(self.rewrite_expr(*operand, subst, env, reallocate_ids)),
            },
            ExprKind::Await(operand) => ExprKind::Await(Box::new(self.rewrite_expr(
                *operand,
                subst,
                env,
                reallocate_ids,
            ))),
            ExprKind::Try(operand) => ExprKind::Try(Box::new(self.rewrite_expr(
                *operand,
                subst,
                env,
                reallocate_ids,
            ))),
            ExprKind::Cast { expr, ty } => ExprKind::Cast {
                expr: Box::new(self.rewrite_expr(*expr, subst, env, reallocate_ids)),
                ty: self.rewrite_type(ty, subst, span),
            },
            ExprKind::Match { scrutinee, arms } => {
                let scr = self.rewrite_expr(*scrutinee, subst, env, reallocate_ids);
                let scr_ty = self.infer_expr_type(&scr, env);
                let new_arms = arms
                    .into_iter()
                    .map(|mut arm| {
                        if reallocate_ids {
                            arm.id = self.alloc_id();
                        }
                        let mut arm_env = InferEnv {
                            scopes: env.scopes.clone(),
                        };
                        arm_env.enter();
                        self.bind_match_pattern_types(&mut arm_env, &arm.pattern, scr_ty.as_ref());
                        arm.guard = arm
                            .guard
                            .map(|g| self.rewrite_expr(g, subst, &arm_env, reallocate_ids));
                        arm.value = self.rewrite_expr(arm.value, subst, &arm_env, reallocate_ids);
                        arm
                    })
                    .collect();
                ExprKind::Match {
                    scrutinee: Box::new(scr),
                    arms: new_arms,
                }
            }
            ExprKind::If {
                condition,
                then_expr,
                else_expr,
            } => ExprKind::If {
                condition: Box::new(self.rewrite_expr(*condition, subst, env, reallocate_ids)),
                then_expr: Box::new(self.rewrite_expr(*then_expr, subst, env, reallocate_ids)),
                else_expr: Box::new(self.rewrite_expr(*else_expr, subst, env, reallocate_ids)),
            },
            ExprKind::Block { stmts, tail } => {
                let mut block_env = InferEnv {
                    scopes: env.scopes.clone(),
                };
                block_env.enter();
                let new_stmts = stmts
                    .into_iter()
                    .map(|s| self.rewrite_stmt(s, subst, &mut block_env, reallocate_ids))
                    .collect();
                let new_tail = self.rewrite_expr(*tail, subst, &block_env, reallocate_ids);
                ExprKind::Block {
                    stmts: new_stmts,
                    tail: Box::new(new_tail),
                }
            }
            ExprKind::MethodCall {
                receiver,
                method,
                args,
            } => ExprKind::MethodCall {
                receiver: Box::new(self.rewrite_expr(*receiver, subst, env, reallocate_ids)),
                method,
                args: args
                    .into_iter()
                    .map(|a| self.rewrite_expr(a, subst, env, reallocate_ids))
                    .collect(),
            },
            ExprKind::Tuple(elems) => ExprKind::Tuple(
                elems
                    .into_iter()
                    .map(|e| self.rewrite_expr(e, subst, env, reallocate_ids))
                    .collect(),
            ),
            ExprKind::TupleIndex { receiver, index } => ExprKind::TupleIndex {
                receiver: Box::new(self.rewrite_expr(*receiver, subst, env, reallocate_ids)),
                index,
            },
            ExprKind::FieldAccess { receiver, field } => ExprKind::FieldAccess {
                receiver: Box::new(self.rewrite_expr(*receiver, subst, env, reallocate_ids)),
                field,
            },
            ExprKind::Index { target, index } => ExprKind::Index {
                target: Box::new(self.rewrite_expr(*target, subst, env, reallocate_ids)),
                index: Box::new(self.rewrite_expr(*index, subst, env, reallocate_ids)),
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
            Type::Future(inner) => Type::Future(Box::new(self.rewrite_type(*inner, subst, span))),
            Type::Ref { mutable, inner } => Type::Ref {
                mutable,
                inner: Box::new(self.rewrite_type(*inner, subst, span)),
            },
            Type::Tuple(elems) => Type::Tuple(
                elems
                    .into_iter()
                    .map(|e| self.rewrite_type(e, subst, span))
                    .collect(),
            ),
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

fn build_subst(params: &[TypeParam], args: &[Type]) -> HashMap<String, Type> {
    params
        .iter()
        .map(|tp| tp.name.clone())
        .zip(args.iter().cloned())
        .collect()
}

pub fn mangle_instance(base: &str, args: &[Type]) -> String {
    let parts: Vec<String> = args.iter().map(mangle_arg).collect();
    format!("{}__{}", base, parts.join("__"))
}

fn mangle_arg(ty: &Type) -> String {
    match ty {
        Type::I8 => "i8".to_string(),
        Type::I16 => "i16".to_string(),
        Type::I32 => "i32".to_string(),
        Type::I64 => "i64".to_string(),
        Type::U8 => "u8".to_string(),
        Type::U16 => "u16".to_string(),
        Type::U32 => "u32".to_string(),
        Type::U64 => "u64".to_string(),
        Type::USize => "usize".to_string(),
        Type::F32 => "f32".to_string(),
        Type::F64 => "f64".to_string(),
        Type::Bool => "bool".to_string(),
        Type::Char => "char".to_string(),
        Type::Void => "void".to_string(),
        Type::Str => "str".to_string(),
        Type::OwnedStr => "String".to_string(),
        Type::Ptr => "ptr".to_string(),
        Type::Box(inner) => format!("Box_{}", mangle_arg(inner)),
        Type::Vec(inner) => format!("Vec_{}", mangle_arg(inner)),
        Type::HashMap(k, v) => format!("HM_{}_{}", mangle_arg(k), mangle_arg(v)),
        Type::Future(inner) => format!("Future_{}", mangle_arg(inner)),
        Type::Ref {
            mutable: false,
            inner,
        } => format!("Ref_{}", mangle_arg(inner)),
        Type::Ref {
            mutable: true,
            inner,
        } => format!("MutRef_{}", mangle_arg(inner)),
        Type::Named(n) => n.clone(),
        Type::Generic { name, args } => mangle_instance(name, args),
        Type::ActorRef(n) => format!("Actor_{}", n),
        Type::DynTrait(n) => format!("Dyn_{}", n),
        Type::Tuple(elems) => format!(
            "Tup{}_{}",
            elems.len(),
            elems.iter().map(mangle_arg).collect::<Vec<_>>().join("_")
        ),
        Type::Function { params, ret } => {
            let ps: Vec<String> = if params.is_empty() {
                vec!["void".to_string()]
            } else {
                params.iter().map(mangle_arg).collect()
            };
            format!("Fn{}_{}_to_{}", params.len(), ps.join("_"), mangle_arg(ret))
        }
    }
}
