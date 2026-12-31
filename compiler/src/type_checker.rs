//! Real 2-pass static Type Checker for U-Lang.
//!
//! Pass 1: Collects all structs, traits, impls, functions, externs, and actors,
//!         and verifies trait conformance.
//! Pass 2: Type-checks every function, impl method, and actor method with proper
//!         lexical scoping, producing a `TypeInfo` table used by ownership checking
//!         and C codegen.

use crate::ast::*;
use crate::diagnostics::{Diagnostic, DiagnosticBag, Span, SuggestedEdit};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
pub struct StructInfo {
    pub name: String,
    pub fields: Vec<(String, Type)>,
    pub needs_drop: bool,
    pub is_pub: bool,
    pub module_id: usize,
}

#[derive(Debug, Clone)]
pub struct EnumVariantInfo {
    pub name: String,
    pub tag: usize,
    pub payload: Option<Type>,
}

#[derive(Debug, Clone)]
pub struct EnumInfo {
    pub name: String,
    pub variants: Vec<EnumVariantInfo>,
    pub needs_drop: bool,
    pub is_pub: bool,
    pub module_id: usize,
}

#[derive(Debug, Clone)]
pub struct TraitInfo {
    pub name: String,
    pub assoc_types: Vec<String>,
    pub methods: HashMap<String, TraitMethodSig>,
    pub is_pub: bool,
    pub module_id: usize,
}

#[derive(Debug, Clone)]
pub struct MethodInfo {
    pub owner_type: String,
    pub name: String,
    /// Full parameter list including optional `self`.
    pub params: Vec<Param>,
    pub return_type: Type,
    pub is_actor: bool,
}

impl MethodInfo {
    pub fn has_self(&self) -> bool {
        self.params.first().map(|p| p.is_self).unwrap_or(false)
    }

    pub fn self_is_mut(&self) -> bool {
        match self.params.first() {
            Some(p) if p.is_self => matches!(p.ty, Type::Ref { mutable: true, .. }),
            _ => false,
        }
    }

    pub fn non_self_params(&self) -> &[Param] {
        if self.has_self() {
            &self.params[1..]
        } else {
            &self.params[..]
        }
    }
}

#[derive(Debug, Clone)]
pub struct FunctionSig {
    pub name: String,
    pub params: Vec<Type>,
    pub return_type: Type,
    pub is_extern: bool,
    pub is_variadic: bool,
    pub is_async: bool,
    pub is_pub: bool,
    pub module_id: usize,
}

#[derive(Debug, Clone)]
pub struct ActorInfo {
    pub name: String,
    pub state_vars: Vec<(String, Type, bool)>,
    pub is_pub: bool,
    pub module_id: usize,
}

#[derive(Debug, Clone)]
pub enum ResolvedMethod {
    Clone {
        inner_type: Type,
    },
    VecMethod {
        elem_type: Type,
        method_name: String,
        is_mut: bool,
    },
    HashMapMethod {
        key_type: Type,
        val_type: Type,
        method_name: String,
        is_mut: bool,
    },
    StructMethod {
        type_name: String,
        method_name: String,
        has_self: bool,
        self_is_mut: bool,
    },
    ActorMethod {
        actor_name: String,
        method_name: String,
    },
    FieldCall {
        field_name: String,
        fn_type: Type,
    },
    DynTraitMethod {
        trait_name: String,
        method_name: String,
        self_is_mut: bool,
    },
}

#[derive(Debug, Clone)]
pub struct ClosureInfo {
    pub params: Vec<Param>,
    pub return_type: Type,
    pub captures: Vec<(String, Type)>,
}

#[derive(Debug, Clone)]
pub enum TryKind {
    Result {
        expr_enum: String,
        ret_enum: String,
        ok_tag: usize,
        err_tag: usize,
        err_ty: Type,
    },
    Option {
        expr_enum: String,
        ret_enum: String,
        some_tag: usize,
        none_tag: usize,
    },
}

/// Side table produced by `TypeChecker` so downstream passes never guess types.
#[derive(Debug, Default, Clone)]
pub struct TypeInfo {
    pub expr_types: HashMap<NodeId, Type>,
    pub var_types: HashMap<NodeId, Type>,
    pub structs: HashMap<String, StructInfo>,
    pub enums: HashMap<String, EnumInfo>,
    pub traits: HashMap<String, TraitInfo>,
    pub methods: HashMap<(String, String), MethodInfo>,
    pub functions: HashMap<String, FunctionSig>,
    pub consts: HashMap<String, Type>,
    pub actors: HashMap<String, ActorInfo>,
    pub method_resolutions: HashMap<NodeId, ResolvedMethod>,
    /// Match arm `NodeId` -> resolved `(enum_name, variant_tag, binding_type)` (None tag = wildcard).
    pub match_arm_info: HashMap<NodeId, (String, Option<usize>, Option<Type>)>,
    /// `?` try expression `NodeId` -> resolved propagation metadata for C codegen.
    pub try_info: HashMap<NodeId, TryKind>,
    /// Closure expression `NodeId` -> resolved params, return type, and captured outer variables.
    pub closure_info: HashMap<NodeId, ClosureInfo>,
    /// `ExprKind::Ident` `NodeId` -> top-level function name when used as a first-class function value.
    pub fn_value_idents: HashMap<NodeId, String>,
    /// `ExprKind::Call` `NodeId`s that invoke a local/parameter variable of `Type::Function`.
    pub indirect_calls: HashSet<NodeId>,
    /// Expression NodeId -> (concrete_type_name, trait_name, is_mut) for `&Concrete -> &dyn Trait`.
    pub dyn_coercions: HashMap<NodeId, (String, String, bool)>,
}

impl TypeInfo {
    /// Returns true if a value of type `ty` owns heap resources and must be dropped.
    pub fn type_needs_drop(&self, ty: &Type) -> bool {
        match ty {
            Type::OwnedStr | Type::Box(_) | Type::Vec(_) | Type::HashMap(_, _) | Type::Future(_) => true,
            Type::Tuple(elems) => elems.iter().any(|t| self.type_needs_drop(t)),
            Type::Named(name) => self
                .structs
                .get(name)
                .map(|s| s.needs_drop)
                .or_else(|| self.enums.get(name).map(|e| e.needs_drop))
                .unwrap_or(false),
            _ => false,
        }
    }
}

#[derive(Debug, Clone)]
struct LocalBinding {
    ty: Type,
    mutable: bool,
    let_span: Option<Span>,
}

#[derive(Debug, Clone)]
struct FnContext {
    name: String,
    return_type: Type,
    is_main_void: bool,
    current_self_type: Option<Type>,
    current_actor: Option<String>,
    current_module_id: usize,
    loop_depth: usize,
    unsafe_depth: usize,
}

struct CaptureFrame {
    scope_floor: usize,
    captures: Vec<(String, Type, Span)>,
    seen: HashSet<String>,
}

pub struct TypeChecker {
    info: TypeInfo,
    trait_impls: HashSet<(String, String)>,
    const_vis: HashMap<String, (bool, usize)>,
    scopes: Vec<HashMap<String, LocalBinding>>,
    capture_frames: Vec<CaptureFrame>,
    diagnostics: DiagnosticBag,
}

impl TypeChecker {
    pub fn new() -> Self {
        Self {
            info: TypeInfo::default(),
            trait_impls: HashSet::new(),
            const_vis: HashMap::new(),
            scopes: Vec::new(),
            capture_frames: Vec::new(),
            diagnostics: DiagnosticBag::new(),
        }
    }

    pub fn check(mut self, program: &Program) -> Result<TypeInfo, Vec<Diagnostic>> {
        self.pass1_collect(program);
        if self.diagnostics.has_errors() {
            return Err(self.diagnostics.into_vec());
        }
        self.compute_struct_drop_flags();
        self.pass2_check(program);
        if self.diagnostics.has_errors() {
            Err(self.diagnostics.into_vec())
        } else {
            Ok(self.info)
        }
    }

    // ==================== Pass 1: Global Declarations ====================

    fn pass1_collect(&mut self, program: &Program) {
        // 1a. Collect structs, traits, actors, functions, externs
        for decl in &program.declarations {
            match decl {
                Declaration::Struct(s) => {
                    if self.info.structs.contains_key(&s.name) {
                        self.error(
                            "E0201",
                            format!("duplicate struct/type declaration '{}'", s.name),
                            s.span,
                        );
                        continue;
                    }
                    let mut seen = HashSet::new();
                    let mut fields = Vec::new();
                    for f in &s.fields {
                        if !seen.insert(f.name.clone()) {
                            self.error(
                                "E0202",
                                format!("duplicate field '{}' in type '{}'", f.name, s.name),
                                f.span,
                            );
                        }
                        fields.push((f.name.clone(), f.ty.clone()));
                    }
                    self.info.structs.insert(
                        s.name.clone(),
                        StructInfo {
                            name: s.name.clone(),
                            fields,
                            needs_drop: false,
                            is_pub: s.is_pub,
                            module_id: s.module_id,
                        },
                    );
                }
                Declaration::Enum(e) => {
                    if self.info.enums.contains_key(&e.name)
                        || self.info.structs.contains_key(&e.name)
                    {
                        self.error(
                            "E0201",
                            format!("duplicate enum/type declaration '{}'", e.name),
                            e.span,
                        );
                        continue;
                    }
                    let mut seen = HashSet::new();
                    let mut variants = Vec::new();
                    for (tag, v) in e.variants.iter().enumerate() {
                        if !seen.insert(v.name.clone()) {
                            self.error(
                                "E0202",
                                format!("duplicate variant '{}' in enum '{}'", v.name, e.name),
                                v.span,
                            );
                        }
                        variants.push(EnumVariantInfo {
                            name: v.name.clone(),
                            tag,
                            payload: v.payload.clone(),
                        });
                    }
                    self.info.enums.insert(
                        e.name.clone(),
                        EnumInfo {
                            name: e.name.clone(),
                            variants,
                            needs_drop: false,
                            is_pub: e.is_pub,
                            module_id: e.module_id,
                        },
                    );
                }
                Declaration::Trait(t) => {
                    if self.info.traits.contains_key(&t.name) {
                        self.error(
                            "E0203",
                            format!("duplicate trait declaration '{}'", t.name),
                            t.span,
                        );
                        continue;
                    }
                    let mut methods = HashMap::new();
                    for m in &t.methods {
                        if methods.contains_key(&m.name) {
                            self.error(
                                "E0204",
                                format!("duplicate method '{}' in trait '{}'", m.name, t.name),
                                m.span,
                            );
                        }
                        methods.insert(m.name.clone(), m.clone());
                    }
                    self.info.traits.insert(
                        t.name.clone(),
                        TraitInfo {
                            name: t.name.clone(),
                            assoc_types: t.assoc_types.clone(),
                            methods,
                            is_pub: t.is_pub,
                            module_id: t.module_id,
                        },
                    );
                }
                Declaration::Actor(a) => {
                    if self.info.actors.contains_key(&a.name) {
                        self.error(
                            "E0205",
                            format!("duplicate actor declaration '{}'", a.name),
                            a.span,
                        );
                        continue;
                    }
                    self.info.actors.insert(
                        a.name.clone(),
                        ActorInfo {
                            name: a.name.clone(),
                            state_vars: Vec::new(),
                            is_pub: a.is_pub,
                            module_id: a.module_id,
                        },
                    );
                    for m in &a.methods {
                        let key = (a.name.clone(), m.name.clone());
                        if self.info.methods.contains_key(&key) {
                            self.error(
                                "E0206",
                                format!("duplicate method '{}' in actor '{}'", m.name, a.name),
                                m.span,
                            );
                        }
                        self.info.methods.insert(
                            key,
                            MethodInfo {
                                owner_type: a.name.clone(),
                                name: m.name.clone(),
                                params: m.params.clone(),
                                return_type: m.return_type.clone(),
                                is_actor: true,
                            },
                        );
                    }
                }
                Declaration::Function(f) => {
                    if self.info.functions.contains_key(&f.name) {
                        self.error(
                            "E0207",
                            format!("duplicate function declaration '{}'", f.name),
                            f.span,
                        );
                        continue;
                    }
                    if f.is_async && f.name == "main" {
                        self.error(
                            "E0321",
                            "'main' function cannot be declared 'async'",
                            f.span,
                        );
                    }
                    if let Some(ref ename) = f.export_name {
                        if !is_valid_c_ident(ename) {
                            self.error(
                                "E0301",
                                format!(
                                    "invalid #[export] symbol name '{}': must be a valid C identifier ([A-Za-z_][A-Za-z0-9_]*)",
                                    ename
                                ),
                                f.span,
                            );
                        }
                    }
                    if f.is_export || f.is_no_mangle {
                        if !f.type_params.is_empty() {
                            self.error(
                                "E0301",
                                format!(
                                    "generic function '{}' cannot be marked #[export] or #[no_mangle]",
                                    f.name
                                ),
                                f.span,
                            );
                        }
                        if f.is_async {
                            self.error(
                                "E0301",
                                format!(
                                    "async function '{}' cannot be marked #[export] or #[no_mangle]",
                                    f.name
                                ),
                                f.span,
                            );
                        }
                    }
                    if f.is_test {
                        if !f.params.is_empty() {
                            self.error(
                                "E0315",
                                format!(
                                    "#[test] function '{}' must take no parameters, found {}",
                                    f.name,
                                    f.params.len()
                                ),
                                f.span,
                            );
                        }
                        if !f.type_params.is_empty() {
                            self.error(
                                "E0301",
                                format!("#[test] function '{}' cannot be generic", f.name),
                                f.span,
                            );
                        }
                        if f.is_async {
                            self.error(
                                "E0301",
                                format!("#[test] function '{}' cannot be declared 'async'", f.name),
                                f.span,
                            );
                        }
                        if f.return_type != Type::Void {
                            self.error(
                                "E0301",
                                format!(
                                    "#[test] function '{}' must return void, found '{}'",
                                    f.name, f.return_type
                                ),
                                f.span,
                            );
                        }
                    }
                    let ext_ret = if f.is_async {
                        Type::Future(Box::new(f.return_type.clone()))
                    } else {
                        f.return_type.clone()
                    };
                    self.info.functions.insert(
                        f.name.clone(),
                        FunctionSig {
                            name: f.name.clone(),
                            params: f.params.iter().map(|p| p.ty.clone()).collect(),
                            return_type: ext_ret,
                            is_extern: false,
                            is_variadic: false,
                            is_async: f.is_async,
                            is_pub: f.is_pub,
                            module_id: f.module_id,
                        },
                    );
                }
                Declaration::ExternBlock(eb) => {
                    for ef in &eb.functions {
                        if self.info.functions.contains_key(&ef.name) {
                            self.error(
                                "E0207",
                                format!("duplicate extern function '{}'", ef.name),
                                ef.span,
                            );
                            continue;
                        }
                        self.info.functions.insert(
                            ef.name.clone(),
                            FunctionSig {
                                name: ef.name.clone(),
                                params: ef.params.iter().map(|p| p.ty.clone()).collect(),
                                return_type: ef.return_type.clone(),
                                is_extern: true,
                                is_variadic: ef.is_variadic,
                                is_async: false,
                                is_pub: true,
                                module_id: 0,
                            },
                        );
                    }
                }
                Declaration::Const(c) => {
                    if self.info.consts.contains_key(&c.name) {
                        self.error(
                            "E0207",
                            format!("duplicate constant '{}'", c.name),
                            c.span,
                        );
                        continue;
                    }
                    if !(c.ty.is_numeric() || matches!(c.ty, Type::Bool | Type::Char | Type::Str)) {
                        self.error(
                            "E0301",
                            format!(
                                "constant '{}' must have type i8, i16, i32, i64, u8, u16, u32, u64, usize, f32, f64, bool, char, or str (found '{}')",
                                c.name, c.ty
                            ),
                            c.span,
                        );
                    }
                    self.info.consts.insert(c.name.clone(), c.ty.clone());
                    self.const_vis.insert(c.name.clone(), (c.is_pub, c.module_id));
                }
                Declaration::Import(_) | Declaration::Impl(_) | Declaration::UiBlock(_) => {}
            }
        }

        // 1b. Validate types referenced in structs, functions, externs
        for decl in &program.declarations {
            match decl {
                Declaration::Struct(s) => {
                    for f in &s.fields {
                        self.validate_type(&f.ty, s.module_id, f.span);
                    }
                }
                Declaration::Enum(e) => {
                    for v in &e.variants {
                        if let Some(pty) = &v.payload {
                            self.validate_type(pty, e.module_id, v.span);
                        }
                    }
                }
                Declaration::Function(f) => {
                    let mut pnames = HashSet::new();
                    for p in &f.params {
                        if !pnames.insert(p.name.clone()) {
                            self.error(
                                "E0208",
                                format!("duplicate parameter '{}' in function '{}'", p.name, f.name),
                                p.span,
                            );
                        }
                        self.validate_type(&p.ty, f.module_id, p.span);
                    }
                    self.validate_type(&f.return_type, f.module_id, f.span);
                }
                Declaration::ExternBlock(eb) => {
                    for ef in &eb.functions {
                        for p in &ef.params {
                            self.validate_type(&p.ty, 0, p.span);
                        }
                        self.validate_type(&ef.return_type, 0, ef.span);
                    }
                }
                _ => {}
            }
        }

        // 1c. Collect and validate impl blocks & trait conformance
        for decl in &program.declarations {
            if let Declaration::Impl(imp) = decl {
                if let Some(s) = self.info.structs.get(&imp.target_type).cloned() {
                    self.check_visibility(&imp.target_type, s.is_pub, s.module_id, imp.module_id, imp.span);
                } else if let Some(e) = self.info.enums.get(&imp.target_type).cloned() {
                    self.check_visibility(&imp.target_type, e.is_pub, e.module_id, imp.module_id, imp.span);
                } else {
                    self.error(
                        "E0209",
                        format!("impl target type '{}' is not defined", imp.target_type),
                        imp.span,
                    );
                    continue;
                }

                let mut impl_methods = HashMap::new();
                for m in &imp.methods {
                    for p in &m.params {
                        self.validate_type(&p.ty, imp.module_id, p.span);
                    }
                    self.validate_type(&m.return_type, imp.module_id, m.span);

                    let key = (imp.target_type.clone(), m.name.clone());
                    if self.info.methods.contains_key(&key) {
                        self.error(
                            "E0210",
                            format!(
                                "duplicate method '{}' for type '{}'",
                                m.name, imp.target_type
                            ),
                            m.span,
                        );
                    }
                    let minfo = MethodInfo {
                        owner_type: imp.target_type.clone(),
                        name: m.name.clone(),
                        params: m.params.clone(),
                        return_type: m.return_type.clone(),
                        is_actor: false,
                    };
                    self.info.methods.insert(key, minfo);
                    impl_methods.insert(m.name.clone(), m);
                }

                if let Some(trait_name) = &imp.trait_name {
                    let trait_info = match self.info.traits.get(trait_name).cloned() {
                        Some(ti) => ti,
                        None => {
                            self.error(
                                "E0211",
                                format!("trait '{}' is not defined", trait_name),
                                imp.span,
                            );
                            continue;
                        }
                    };
                    self.check_visibility(
                        trait_name,
                        trait_info.is_pub,
                        trait_info.module_id,
                        imp.module_id,
                        imp.span,
                    );
                    self.trait_impls
                        .insert((imp.target_type.clone(), trait_name.clone()));
                    let self_ty = if imp.target_type_args.is_empty() {
                        Type::Named(imp.target_type.clone())
                    } else {
                        Type::Generic {
                            name: imp.target_type.clone(),
                            args: imp.target_type_args.clone(),
                        }
                    };
                    for req_assoc in &trait_info.assoc_types {
                        if !imp.assoc_types.iter().any(|(name, _)| name == req_assoc) {
                            self.error(
                                "E0215",
                                format!(
                                    "impl of trait '{}' for '{}' is missing required associated type '{}'",
                                    trait_name, imp.target_type, req_assoc
                                ),
                                imp.span,
                            );
                        }
                    }
                    let mut assoc_map = HashMap::new();
                    for (act_assoc, act_ty) in &imp.assoc_types {
                        if !trait_info.assoc_types.contains(act_assoc) {
                            self.error(
                                "E0216",
                                format!(
                                    "associated type '{}' is not a member of trait '{}'",
                                    act_assoc, trait_name
                                ),
                                imp.span,
                            );
                        }
                        self.validate_type(act_ty, imp.module_id, imp.span);
                        assoc_map.insert(format!("Self::{}", act_assoc), act_ty.clone());
                    }
                    fn subst_self_ty(
                        ty: &Type,
                        self_ty: &Type,
                        assoc_map: &HashMap<String, Type>,
                    ) -> Type {
                        match ty {
                            Type::Named(n) if n == "Self" => self_ty.clone(),
                            Type::Named(n) => assoc_map
                                .get(n)
                                .cloned()
                                .unwrap_or_else(|| Type::Named(n.clone())),
                            Type::Ref { mutable, inner } => Type::Ref {
                                mutable: *mutable,
                                inner: Box::new(subst_self_ty(inner, self_ty, assoc_map)),
                            },
                            Type::Box(inner) => {
                                Type::Box(Box::new(subst_self_ty(inner, self_ty, assoc_map)))
                            }
                            Type::Vec(inner) => {
                                Type::Vec(Box::new(subst_self_ty(inner, self_ty, assoc_map)))
                            }
                            Type::HashMap(k, v) => Type::HashMap(
                                Box::new(subst_self_ty(k, self_ty, assoc_map)),
                                Box::new(subst_self_ty(v, self_ty, assoc_map)),
                            ),
                            Type::Future(inner) => {
                                Type::Future(Box::new(subst_self_ty(inner, self_ty, assoc_map)))
                            }
                            Type::Tuple(elems) => Type::Tuple(
                                elems
                                    .iter()
                                    .map(|e| subst_self_ty(e, self_ty, assoc_map))
                                    .collect(),
                            ),
                            Type::Function { params, ret } => Type::Function {
                                params: params
                                    .iter()
                                    .map(|p| subst_self_ty(p, self_ty, assoc_map))
                                    .collect(),
                                ret: Box::new(subst_self_ty(ret, self_ty, assoc_map)),
                            },
                            Type::Generic { name, args } => Type::Generic {
                                name: name.clone(),
                                args: args
                                    .iter()
                                    .map(|a| subst_self_ty(a, self_ty, assoc_map))
                                    .collect(),
                            },
                            other => other.clone(),
                        }
                    }
                    for (req_name, req_sig) in &trait_info.methods {
                        match impl_methods.get(req_name) {
                            None => {
                                if req_sig.body.is_none() {
                                    self.error(
                                        "E0212",
                                        format!(
                                            "impl of trait '{}' for '{}' is missing required method '{}'",
                                            trait_name, imp.target_type, req_name
                                        ),
                                        imp.span,
                                    );
                                }
                            }
                            Some(actual) => {
                                let req_non_self: Vec<Type> = req_sig
                                    .params
                                    .iter()
                                    .filter(|p| !p.is_self)
                                    .map(|p| subst_self_ty(&p.ty, &self_ty, &assoc_map))
                                    .collect();
                                let act_non_self: Vec<Type> = actual
                                    .params
                                    .iter()
                                    .filter(|p| !p.is_self)
                                    .map(|p| p.ty.clone())
                                    .collect();
                                if req_non_self != act_non_self {
                                    self.error(
                                        "E0213",
                                        format!(
                                            "method '{}' in impl '{}' for '{}' has mismatched parameter types",
                                            req_name, trait_name, imp.target_type
                                        ),
                                        actual.span,
                                    );
                                }
                                let expected_ret =
                                    subst_self_ty(&req_sig.return_type, &self_ty, &assoc_map);
                                if expected_ret != actual.return_type {
                                    self.error(
                                        "E0214",
                                        format!(
                                            "method '{}' in impl '{}' for '{}' returns '{}', expected '{}'",
                                            req_name,
                                            trait_name,
                                            imp.target_type,
                                            actual.return_type,
                                            expected_ret
                                        ),
                                        actual.span,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    fn compute_struct_drop_flags(&mut self) {
        // Fixed-point propagation for nested structs and enums containing owned fields/payloads
        let mut changed = true;
        while changed {
            changed = false;
            let s_names: Vec<String> = self.info.structs.keys().cloned().collect();
            for name in s_names {
                let fields = self.info.structs[&name].fields.clone();
                let needs = fields.iter().any(|(_, ty)| self.info.type_needs_drop(ty));
                let entry = self.info.structs.get_mut(&name).unwrap();
                if needs && !entry.needs_drop {
                    entry.needs_drop = true;
                    changed = true;
                }
            }
            let e_names: Vec<String> = self.info.enums.keys().cloned().collect();
            for name in e_names {
                let variants = self.info.enums[&name].variants.clone();
                let needs = variants
                    .iter()
                    .any(|v| v.payload.as_ref().map(|ty| self.info.type_needs_drop(ty)).unwrap_or(false));
                let entry = self.info.enums.get_mut(&name).unwrap();
                if needs && !entry.needs_drop {
                    entry.needs_drop = true;
                    changed = true;
                }
            }
        }
    }

    fn is_const_expr(&self, expr: &Expression) -> bool {
        match &expr.kind {
            ExprKind::Literal(_) => true,
            ExprKind::Ident(name) => self.info.consts.contains_key(name),
            ExprKind::Unary { op, operand } => {
                matches!(op, UnaryOp::Neg | UnaryOp::Not | UnaryOp::BitNot)
                    && self.is_const_expr(operand)
            }
            ExprKind::Binary { left, right, .. } => {
                self.is_const_expr(left) && self.is_const_expr(right)
            }
            ExprKind::Cast { expr, .. } => self.is_const_expr(expr),
            _ => false,
        }
    }

    fn check_visibility(
        &mut self,
        item_name: &str,
        is_pub: bool,
        item_module_id: usize,
        current_module_id: usize,
        span: Span,
    ) {
        if !is_pub && item_module_id != current_module_id {
            self.error(
                "E0325",
                format!(
                    "item '{}' is private to its module; mark it 'pub' to export it",
                    item_name
                ),
                span,
            );
        }
    }

    fn validate_type(&mut self, ty: &Type, current_module_id: usize, span: Span) {
        match ty {
            Type::Named(name) if name != "Self" => {
                if let Some(s) = self.info.structs.get(name).cloned() {
                    self.check_visibility(name, s.is_pub, s.module_id, current_module_id, span);
                } else if let Some(e) = self.info.enums.get(name).cloned() {
                    self.check_visibility(name, e.is_pub, e.module_id, current_module_id, span);
                } else if let Some(a) = self.info.actors.get(name).cloned() {
                    self.check_visibility(name, a.is_pub, a.module_id, current_module_id, span);
                } else {
                    self.error("E0215", format!("unknown type '{}'", name), span);
                }
            }
            Type::Box(inner) | Type::Vec(inner) | Type::Future(inner) => {
                self.validate_type(inner, current_module_id, span)
            }
            Type::HashMap(k, v) => {
                self.validate_type(k, current_module_id, span);
                self.validate_type(v, current_module_id, span);
            }
            Type::Ref { inner, .. } => self.validate_type(inner, current_module_id, span),
            Type::Function { params, ret } => {
                for p in params {
                    self.validate_type(p, current_module_id, span);
                }
                self.validate_type(ret, current_module_id, span);
            }
            Type::Tuple(elems) => {
                for e in elems {
                    self.validate_type(e, current_module_id, span);
                }
            }
            Type::DynTrait(name) => {
                let trait_info = match self.info.traits.get(name).cloned() {
                    Some(ti) => ti,
                    None => {
                        self.error("E0215", format!("unknown trait '{}'", name), span);
                        return;
                    }
                };
                self.check_visibility(
                    name,
                    trait_info.is_pub,
                    trait_info.module_id,
                    current_module_id,
                    span,
                );
                for (mname, msig) in &trait_info.methods {
                    let has_self = msig.params.first().map(|p| p.is_self).unwrap_or(false);
                    if !has_self {
                        self.error(
                            "E0326",
                            format!(
                                "trait '{}' is not object-safe: method '{}' does not have a 'self' receiver",
                                name, mname
                            ),
                            span,
                        );
                    }
                    let non_self = if has_self {
                        &msig.params[1..]
                    } else {
                        &msig.params[..]
                    };
                    for p in non_self {
                        if type_mentions_self(&p.ty) {
                            self.error(
                                "E0326",
                                format!(
                                    "trait '{}' is not object-safe: method '{}' references 'Self' in parameter '{}'",
                                    name, mname, p.name
                                ),
                                span,
                            );
                        }
                    }
                    if type_mentions_self(&msig.return_type) {
                        self.error(
                            "E0326",
                            format!(
                                "trait '{}' is not object-safe: method '{}' references 'Self' in return type",
                                name, mname
                            ),
                            span,
                        );
                    }
                }
            }
            _ => {}
        }
    }

    // ==================== Pass 2: Body Checking ====================

    fn pass2_check(&mut self, program: &Program) {
        // Validate top-level constant initializers
        for decl in &program.declarations {
            if let Declaration::Const(c) = decl {
                let mut const_ctx = FnContext {
                    name: format!("const {}", c.name),
                    return_type: c.ty.clone(),
                    is_main_void: false,
                    current_self_type: None,
                    current_actor: None,
                    current_module_id: c.module_id,
                    loop_depth: 0,
                    unsafe_depth: 0,
                };
                self.enter_scope();
                let val_ty = self.check_expr(&c.value, Some(&c.ty), &mut const_ctx);
                self.exit_scope();
                if !self.types_compatible(&c.ty, &val_ty) {
                    self.error(
                        "E0301",
                        format!(
                            "type mismatch in const '{}': expected {}, found {}",
                            c.name, c.ty, val_ty
                        ),
                        c.span,
                    );
                }
                if !self.is_const_expr(&c.value) {
                    self.error(
                        "E0301",
                        format!("initializer for const '{}' must be a compile-time constant expression", c.name),
                        c.value.span,
                    );
                }
            }
        }

        // First infer/check all actor state variable initializers so methods know their types
        for decl in &program.declarations {
            if let Declaration::Actor(a) = decl {
                let mut state_entries = Vec::new();
                let mut seen = HashSet::new();
                let mut dummy_ctx = FnContext {
                    name: format!("actor {}", a.name),
                    return_type: Type::Void,
                    is_main_void: false,
                    current_self_type: None,
                    current_actor: None,
                    current_module_id: a.module_id,
                    loop_depth: 0,
                    unsafe_depth: 0,
                };
                self.enter_scope();
                for sv in &a.state_vars {
                    if !seen.insert(sv.name.clone()) {
                        self.error(
                            "E0216",
                            format!("duplicate state variable '{}' in actor '{}'", sv.name, a.name),
                            sv.span,
                        );
                    }
                    let init_ty = self.check_expr(&sv.initializer, sv.ty.as_ref(), &mut dummy_ctx);
                    let final_ty = if let Some(ann) = &sv.ty {
                        if !self.types_compatible(ann, &init_ty) {
                            self.error(
                                "E0301",
                                format!(
                                    "type mismatch for actor state '{}': expected {}, found {}",
                                    sv.name, ann, init_ty
                                ),
                                sv.span,
                            );
                        }
                        ann.clone()
                    } else {
                        init_ty
                    };
                    self.info.var_types.insert(sv.id, final_ty.clone());
                    state_entries.push((sv.name.clone(), final_ty, sv.mutable));
                }
                self.exit_scope();
                if let Some(ai) = self.info.actors.get_mut(&a.name) {
                    ai.state_vars = state_entries;
                }
            }
        }

        // Now check all function bodies, impl methods, and actor methods
        for decl in &program.declarations {
            match decl {
                Declaration::Function(f) => {
                    self.check_function(f, None, None, f.module_id);
                }
                Declaration::Impl(imp) => {
                    for m in &imp.methods {
                        self.check_function(m, Some(&imp.target_type), None, imp.module_id);
                    }
                }
                Declaration::Actor(a) => {
                    for m in &a.methods {
                        self.check_function(m, Some(&a.name), Some(&a.name), a.module_id);
                    }
                }
                _ => {}
            }
        }
    }

    fn check_function(
        &mut self,
        func: &FunctionDecl,
        self_type_name: Option<&str>,
        actor_name: Option<&str>,
        module_id: usize,
    ) {
        let is_main_void =
            func.name == "main" && self_type_name.is_none() && func.return_type == Type::Void;
        let mut ctx = FnContext {
            name: func.name.clone(),
            return_type: func.return_type.clone(),
            is_main_void,
            current_self_type: self_type_name.map(|n| Type::Named(n.to_string())),
            current_actor: actor_name.map(|n| n.to_string()),
            current_module_id: module_id,
            loop_depth: 0,
            unsafe_depth: 0,
        };

        self.enter_scope();

        // If inside an actor method, bind actor state variables in outer method scope
        if let Some(aname) = actor_name {
            if let Some(ai) = self.info.actors.get(aname).cloned() {
                for (sname, sty, smutable) in ai.state_vars {
                    self.bind_local(sname, sty, smutable);
                }
            }
        }

        // Bind function parameters
        for p in &func.params {
            let p_mutable = matches!(p.ty, Type::Ref { mutable: true, .. });
            self.bind_local(p.name.clone(), p.ty.clone(), p_mutable);
        }

        let guarantees_return = self.check_block_statements(&func.body, &mut ctx);
        if func.return_type != Type::Void && !guarantees_return {
            self.error(
                "E0302",
                format!(
                    "function '{}' does not return a value of type '{}' on all paths",
                    func.name, func.return_type
                ),
                func.span,
            );
        }

        self.exit_scope();
    }

    /// Returns true if the block unconditionally terminates via `return`.
    fn check_block_statements(&mut self, stmts: &[Statement], ctx: &mut FnContext) -> bool {
        let mut always_returns = false;
        for stmt in stmts {
            if self.check_statement(stmt, ctx) {
                always_returns = true;
            }
        }
        always_returns
    }

    fn check_statement(&mut self, stmt: &Statement, ctx: &mut FnContext) -> bool {
        match &stmt.kind {
            StmtKind::Let {
                name,
                mutable,
                ty,
                value,
            } => {
                if let Some(ann) = ty {
                    self.validate_type(ann, ctx.current_module_id, stmt.span);
                }
                let val_ty = self.check_expr(value, ty.as_ref(), ctx);
                let final_ty = if let Some(ann) = ty {
                    if !self.types_compatible(ann, &val_ty) {
                        self.error(
                            "E0301",
                            format!(
                                "type mismatch in declaration of '{}': expected {}, found {}",
                                name, ann, val_ty
                            ),
                            stmt.span,
                        );
                    } else {
                        self.record_dyn_coercion(value.id, ann, &val_ty);
                    }
                    ann.clone()
                } else {
                    if val_ty == Type::Void {
                        self.error(
                            "E0303",
                            format!("cannot bind variable '{}' to a void expression", name),
                            stmt.span,
                        );
                    }
                    val_ty
                };
                self.info.var_types.insert(stmt.id, final_ty.clone());
                let let_span = if !*mutable && stmt.span.end >= stmt.span.start + 3 {
                    Some(Span::new(
                        stmt.span.start,
                        stmt.span.start + 3,
                        stmt.span.line,
                        stmt.span.column,
                    ))
                } else {
                    None
                };
                self.bind_local_with_span(name.clone(), final_ty, *mutable, let_span);
                false
            }
            StmtKind::LetTuple {
                bindings,
                ty,
                value,
            } => {
                if let Some(ann) = ty {
                    self.validate_type(ann, ctx.current_module_id, stmt.span);
                }
                let val_ty = self.check_expr(value, ty.as_ref(), ctx);
                let final_ty = if let Some(ann) = ty {
                    if !self.types_compatible(ann, &val_ty) {
                        self.error(
                            "E0301",
                            format!(
                                "type mismatch in tuple destructuring: expected {}, found {}",
                                ann, val_ty
                            ),
                            stmt.span,
                        );
                    }
                    ann.clone()
                } else {
                    val_ty.clone()
                };
                match &final_ty {
                    Type::Tuple(_) => {
                        let mut seen = HashSet::new();
                        self.bind_tuple_pattern(bindings, &final_ty, stmt.span, &mut seen);
                    }
                    _ => {
                        self.error(
                            "E0301",
                            format!(
                                "cannot destructure non-tuple type '{}' in tuple let binding",
                                val_ty
                            ),
                            stmt.span,
                        );
                    }
                }
                self.info.var_types.insert(stmt.id, final_ty);
                false
            }
            StmtKind::Assign { target, value } => {
                let target_ty = self.check_lvalue(target, ctx);
                let val_ty = self.check_expr(value, Some(&target_ty), ctx);
                if !self.types_compatible(&target_ty, &val_ty) {
                    self.error(
                        "E0301",
                        format!(
                            "type mismatch in assignment: cannot assign {} to {}",
                            val_ty, target_ty
                        ),
                        stmt.span,
                    );
                } else {
                    self.record_dyn_coercion(value.id, &target_ty, &val_ty);
                }
                false
            }
            StmtKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let cond_ty = self.check_expr(condition, Some(&Type::Bool), ctx);
                if cond_ty != Type::Bool {
                    self.error(
                        "E0304",
                        format!("if condition must be 'bool', found '{}'", cond_ty),
                        condition.span,
                    );
                }
                self.enter_scope();
                let then_ret = self.check_block_statements(then_branch, ctx);
                self.exit_scope();

                let else_ret = if let Some(eb) = else_branch {
                    self.enter_scope();
                    let r = self.check_block_statements(eb, ctx);
                    self.exit_scope();
                    r
                } else {
                    false
                };
                then_ret && else_ret
            }
            StmtKind::Match { scrutinee, arms } => {
                let scr_ty = self.check_expr(scrutinee, None, ctx);
                if is_literal_match_type(&scr_ty) {
                    let mut has_wildcard = false;
                    let mut seen_true = false;
                    let mut seen_false = false;
                    let mut all_arms_return = !arms.is_empty();

                    for arm in arms {
                        self.enter_scope();
                        let has_guard = arm.guard.is_some();
                        match &arm.pattern {
                            MatchPattern::Wildcard => {
                                if !has_guard {
                                    has_wildcard = true;
                                }
                            }
                            MatchPattern::Ident(name) => {
                                if !has_guard {
                                    has_wildcard = true;
                                }
                                if name != "_" {
                                    self.bind_local(name.clone(), scr_ty.clone(), false);
                                }
                            }
                            MatchPattern::Tuple(_) => {
                                self.error(
                                    "E0319",
                                    format!(
                                        "cannot use tuple pattern when matching on '{}'",
                                        scr_ty
                                    ),
                                    arm.span,
                                );
                            }
                            MatchPattern::Literal(lit) => {
                                let mut arm_seen_true = seen_true;
                                let mut arm_seen_false = seen_false;
                                self.check_literal_pattern(
                                    lit,
                                    &scr_ty,
                                    arm.span,
                                    &mut arm_seen_true,
                                    &mut arm_seen_false,
                                );
                                if !has_guard {
                                    seen_true = arm_seen_true;
                                    seen_false = arm_seen_false;
                                }
                            }
                            MatchPattern::Variant { .. } => {
                                self.error(
                                    "E0319",
                                    format!(
                                        "cannot use enum variant pattern when matching on '{}'",
                                        scr_ty
                                    ),
                                    arm.span,
                                );
                            }
                        }
                        if let Some(guard) = &arm.guard {
                            let g_ty = self.check_expr(guard, Some(&Type::Bool), ctx);
                            if g_ty != Type::Bool {
                                self.error(
                                    "E0301",
                                    format!("match guard must be 'bool', found '{}'", g_ty),
                                    guard.span,
                                );
                            }
                        }
                        let arm_ret = self.check_block_statements(&arm.body, ctx);
                        if !arm_ret {
                            all_arms_return = false;
                        }
                        self.exit_scope();
                    }

                    if scr_ty == Type::Bool {
                        if !has_wildcard && !(seen_true && seen_false) {
                            self.error(
                                "E0320",
                                "non-exhaustive match on 'bool': cover both 'true' and 'false' or add a '_' wildcard arm",
                                stmt.span,
                            );
                        }
                    } else if !has_wildcard {
                        self.error(
                            "E0320",
                            format!(
                                "non-exhaustive match on '{}': add a '_' wildcard arm",
                                scr_ty
                            ),
                            stmt.span,
                        );
                    }
                    return all_arms_return;
                }

                if matches!(scr_ty, Type::Tuple(_)) {
                    let mut has_wildcard = false;
                    let mut all_arms_return = !arms.is_empty();

                    for arm in arms {
                        self.enter_scope();
                        let has_guard = arm.guard.is_some();
                        match &arm.pattern {
                            MatchPattern::Wildcard => {
                                if !has_guard {
                                    has_wildcard = true;
                                }
                            }
                            MatchPattern::Ident(name) => {
                                if !has_guard {
                                    has_wildcard = true;
                                }
                                if name != "_" {
                                    self.bind_local(name.clone(), scr_ty.clone(), false);
                                }
                            }
                            MatchPattern::Tuple(pats) => {
                                if !has_guard && is_irrefutable_pattern(&arm.pattern) {
                                    has_wildcard = true;
                                }
                                let mut seen = HashSet::new();
                                self.check_tuple_match_pattern(pats, &scr_ty, arm.span, &mut seen);
                            }
                            MatchPattern::Literal(_) => {
                                self.error(
                                    "E0319",
                                    format!(
                                        "cannot use literal pattern when matching on tuple '{}'",
                                        scr_ty
                                    ),
                                    arm.span,
                                );
                            }
                            MatchPattern::Variant { .. } => {
                                self.error(
                                    "E0319",
                                    format!(
                                        "cannot use enum variant pattern when matching on tuple '{}'",
                                        scr_ty
                                    ),
                                    arm.span,
                                );
                            }
                        }
                        if let Some(guard) = &arm.guard {
                            let g_ty = self.check_expr(guard, Some(&Type::Bool), ctx);
                            if g_ty != Type::Bool {
                                self.error(
                                    "E0301",
                                    format!("match guard must be 'bool', found '{}'", g_ty),
                                    guard.span,
                                );
                            }
                        }
                        let arm_ret = self.check_block_statements(&arm.body, ctx);
                        if !arm_ret {
                            all_arms_return = false;
                        }
                        self.exit_scope();
                    }

                    if !has_wildcard {
                        self.error(
                            "E0320",
                            format!(
                                "non-exhaustive match on '{}': add a '_' wildcard or irrefutable tuple arm",
                                scr_ty
                            ),
                            stmt.span,
                        );
                    }
                    return all_arms_return;
                }

                let (is_ref, ref_mut, enum_name) = match &scr_ty {
                    Type::Named(n) => (false, false, n.clone()),
                    Type::Ref { mutable, inner } => match inner.as_ref() {
                        Type::Named(n) => (true, *mutable, n.clone()),
                        other => {
                            self.error(
                                "E0318",
                                format!("cannot match on non-enum type '{}'", other),
                                scrutinee.span,
                            );
                            return false;
                        }
                    },
                    other => {
                        self.error(
                            "E0318",
                            format!("cannot match on non-enum type '{}'", other),
                            scrutinee.span,
                        );
                        return false;
                    }
                };

                let einfo = match self.info.enums.get(&enum_name).cloned() {
                    Some(e) => e,
                    None => {
                        self.error(
                            "E0318",
                            format!("match scrutinee '{}' is not an enum type", enum_name),
                            scrutinee.span,
                        );
                        return false;
                    }
                };

                let mut covered = HashSet::new();
                let mut has_wildcard = false;
                let mut all_arms_return = !arms.is_empty();

                for arm in arms {
                    self.enter_scope();
                    let has_guard = arm.guard.is_some();
                    match &arm.pattern {
                        MatchPattern::Wildcard => {
                            if !has_guard {
                                has_wildcard = true;
                            }
                            self.info
                                .match_arm_info
                                .insert(arm.id, (enum_name.clone(), None, None));
                        }
                        MatchPattern::Ident(name) => {
                            self.error(
                                "E0319",
                                format!(
                                    "cannot use binding pattern '{}' when matching on enum '{}'",
                                    name, enum_name
                                ),
                                arm.span,
                            );
                        }
                        MatchPattern::Tuple(_) => {
                            self.error(
                                "E0319",
                                format!(
                                    "cannot use tuple pattern when matching on enum '{}'",
                                    enum_name
                                ),
                                arm.span,
                            );
                        }
                        MatchPattern::Literal(_) => {
                            self.error(
                                "E0319",
                                format!(
                                    "cannot use literal pattern when matching on enum '{}'",
                                    enum_name
                                ),
                                arm.span,
                            );
                        }
                        MatchPattern::Variant {
                            enum_name: pat_enum,
                            variant_name,
                            binding,
                        } => {
                            if let Some(pe) = pat_enum {
                                let matches_base = pe == &enum_name
                                    || enum_name.starts_with(&format!("{}__", pe));
                                if !matches_base {
                                    self.error(
                                        "E0319",
                                        format!(
                                            "match pattern '{}::{}' does not match scrutinee enum '{}'",
                                            pe, variant_name, enum_name
                                        ),
                                        arm.span,
                                    );
                                }
                            }
                            match einfo.variants.iter().find(|v| &v.name == variant_name) {
                                None => {
                                    self.error(
                                        "E0319",
                                        format!(
                                            "enum '{}' has no variant '{}'",
                                            enum_name, variant_name
                                        ),
                                        arm.span,
                                    );
                                }
                                Some(vinfo) => {
                                    if !has_guard {
                                        covered.insert(vinfo.tag);
                                    }
                                    let bound_ty = match (&vinfo.payload, binding) {
                                        (Some(pty), Some(bname)) => {
                                            let actual_bty = if is_ref {
                                                Type::Ref {
                                                    mutable: ref_mut,
                                                    inner: Box::new(pty.clone()),
                                                }
                                            } else {
                                                pty.clone()
                                            };
                                            if bname != "_" {
                                                self.bind_local(
                                                    bname.clone(),
                                                    actual_bty.clone(),
                                                    false,
                                                );
                                            }
                                            Some(actual_bty)
                                        }
                                        (None, Some(bname)) => {
                                            self.error(
                                                "E0319",
                                                format!(
                                                    "variant '{}::{}' has no payload to bind '{}'",
                                                    enum_name, variant_name, bname
                                                ),
                                                arm.span,
                                            );
                                            None
                                        }
                                        (Some(_), None) => None, // ignoring payload is allowed
                                        (None, None) => None,
                                    };
                                    self.info.match_arm_info.insert(
                                        arm.id,
                                        (enum_name.clone(), Some(vinfo.tag), bound_ty),
                                    );
                                }
                            }
                        }
                    }
                    if let Some(guard) = &arm.guard {
                        let g_ty = self.check_expr(guard, Some(&Type::Bool), ctx);
                        if g_ty != Type::Bool {
                            self.error(
                                "E0301",
                                format!("match guard must be 'bool', found '{}'", g_ty),
                                guard.span,
                            );
                        }
                    }
                    let arm_ret = self.check_block_statements(&arm.body, ctx);
                    if !arm_ret {
                        all_arms_return = false;
                    }
                    self.exit_scope();
                }

                if !has_wildcard {
                    for v in &einfo.variants {
                        if !covered.contains(&v.tag) {
                            self.error(
                                "E0320",
                                format!(
                                    "non-exhaustive match on enum '{}': missing variant '{}'",
                                    enum_name, v.name
                                ),
                                stmt.span,
                            );
                        }
                    }
                }

                all_arms_return
            }
            StmtKind::While { condition, body } => {
                let cond_ty = self.check_expr(condition, Some(&Type::Bool), ctx);
                if cond_ty != Type::Bool {
                    self.error(
                        "E0304",
                        format!("while condition must be 'bool', found '{}'", cond_ty),
                        condition.span,
                    );
                }
                self.enter_scope();
                ctx.loop_depth += 1;
                self.check_block_statements(body, ctx);
                ctx.loop_depth -= 1;
                self.exit_scope();
                false
            }
            StmtKind::ForRange {
                variable,
                start,
                end,
                body,
            } => {
                let s_ty = self.check_expr(start, Some(&Type::I32), ctx);
                let e_ty = self.check_expr(end, Some(&s_ty), ctx);
                if !s_ty.is_integer() || !e_ty.is_integer() {
                    self.error(
                        "E0305",
                        format!(
                            "for-range bounds must be integers, found '{}' and '{}'",
                            s_ty, e_ty
                        ),
                        stmt.span,
                    );
                }
                let iter_ty = if s_ty == Type::I64 || e_ty == Type::I64 {
                    Type::I64
                } else if s_ty == e_ty && s_ty.is_integer() {
                    s_ty
                } else {
                    Type::I32
                };
                self.info.var_types.insert(stmt.id, iter_ty.clone());
                self.enter_scope();
                self.bind_local(variable.clone(), iter_ty, false);
                ctx.loop_depth += 1;
                self.check_block_statements(body, ctx);
                ctx.loop_depth -= 1;
                self.exit_scope();
                false
            }
            StmtKind::ForEach {
                variable,
                iterable,
                body,
            } => {
                let it_ty = self.check_expr(iterable, None, ctx);
                let item_ty = match &it_ty {
                    Type::Ref { mutable, inner } => match inner.as_ref() {
                        Type::Vec(elem) => Type::Ref {
                            mutable: *mutable,
                            inner: elem.clone(),
                        },
                        other => {
                            self.error(
                                "E0305",
                                format!("cannot iterate over '&{}' (expected Vec<T> or integer)", other),
                                iterable.span,
                            );
                            Type::I32
                        }
                    },
                    Type::Vec(elem) => (**elem).clone(),
                    t if t.is_integer() => t.clone(),
                    other => {
                        self.error(
                            "E0305",
                            format!("cannot iterate over type '{}' (expected Vec<T>, &Vec<T>, or integer)", other),
                            iterable.span,
                        );
                        Type::I32
                    }
                };
                self.info.var_types.insert(stmt.id, item_ty.clone());
                self.enter_scope();
                let item_mut = matches!(item_ty, Type::Ref { mutable: true, .. });
                self.bind_local(variable.clone(), item_ty, item_mut);
                ctx.loop_depth += 1;
                self.check_block_statements(body, ctx);
                ctx.loop_depth -= 1;
                self.exit_scope();
                false
            }
            StmtKind::Return(opt_expr) => {
                match opt_expr {
                    None => {
                        if ctx.return_type != Type::Void {
                            self.error(
                                "E0306",
                                format!(
                                    "missing return value in function '{}' expecting '{}'",
                                    ctx.name, ctx.return_type
                                ),
                                stmt.span,
                            );
                        }
                    }
                    Some(expr) => {
                        let expected = if ctx.is_main_void {
                            Type::I32
                        } else {
                            ctx.return_type.clone()
                        };
                        let val_ty = self.check_expr(expr, Some(&expected), ctx);
                        if !self.types_compatible(&expected, &val_ty) {
                            self.error(
                                "E0306",
                                format!(
                                    "return type mismatch in '{}': expected {}, found {}",
                                    ctx.name, expected, val_ty
                                ),
                                expr.span,
                            );
                        } else {
                            self.record_dyn_coercion(expr.id, &expected, &val_ty);
                        }
                    }
                }
                true
            }
            StmtKind::Break => {
                if ctx.loop_depth == 0 {
                    self.error("E0307", "'break' used outside of a loop", stmt.span);
                }
                false
            }
            StmtKind::Continue => {
                if ctx.loop_depth == 0 {
                    self.error("E0307", "'continue' used outside of a loop", stmt.span);
                }
                false
            }
            StmtKind::Unsafe(body) => {
                self.enter_scope();
                ctx.unsafe_depth += 1;
                let r = self.check_block_statements(body, ctx);
                ctx.unsafe_depth -= 1;
                self.exit_scope();
                r
            }
            StmtKind::Expr(expr) => {
                let diag_start = self.diagnostics.len();
                self.check_expr(expr, None, ctx);
                if ctx.unsafe_depth == 0
                    && stmt.span.start == expr.span.start
                    && stmt.span.end > expr.span.end
                {
                    if let ExprKind::Call { callee, args, .. } = &expr.kind {
                        let is_extern = self
                            .info
                            .functions
                            .get(callee)
                            .is_some_and(|s| s.is_extern);
                        let single_line = args.iter().all(|a| a.span.line == expr.span.line);
                        if is_extern && single_line {
                            let start_ins = Span::new(
                                stmt.span.start,
                                stmt.span.start,
                                stmt.span.line,
                                stmt.span.column,
                            );
                            let end_ins = Span::new(
                                stmt.span.end,
                                stmt.span.end,
                                stmt.span.line,
                                stmt.span.column + (stmt.span.end - stmt.span.start),
                            );
                            if let Some(diag) = self.diagnostics.diagnostics_mut()[diag_start..]
                                .iter_mut()
                                .find(|d| d.code == "E0310" && d.span == Some(expr.span))
                            {
                                diag.suggestions.push(SuggestedEdit {
                                    span: start_ins,
                                    replacement: "unsafe { ".to_string(),
                                    description: "wrap extern call in unsafe block".to_string(),
                                });
                                diag.suggestions.push(SuggestedEdit {
                                    span: end_ins,
                                    replacement: " }".to_string(),
                                    description: "close unsafe block".to_string(),
                                });
                            }
                        }
                    }
                }
                false
            }
        }
    }

    fn check_lvalue(&mut self, target: &Expression, ctx: &mut FnContext) -> Type {
        match &target.kind {
            ExprKind::Ident(name) => {
                if let Some((scope_idx, binding)) = self.lookup_local_with_depth(name) {
                    if let Some(frame) = self.capture_frames.last() {
                        if scope_idx < frame.scope_floor {
                            self.error(
                                "E0410",
                                format!(
                                    "cannot assign to captured outer variable '{}' inside closure",
                                    name
                                ),
                                target.span,
                            );
                        }
                    }
                    if !binding.mutable {
                        self.error_immutable_binding(
                            format!("cannot assign to immutable variable '{}'", name),
                            target.span,
                            target,
                            true,
                        );
                    }
                    self.info.expr_types.insert(target.id, binding.ty.clone());
                    binding.ty
                } else if let Some(cty) = self.info.consts.get(name).cloned() {
                    self.error(
                        "E0308",
                        format!("cannot assign to immutable constant '{}'", name),
                        target.span,
                    );
                    self.info.expr_types.insert(target.id, cty.clone());
                    cty
                } else {
                    self.error("E0309", format!("undefined variable '{}'", name), target.span);
                    Type::I32
                }
            }
            ExprKind::Unary {
                op: UnaryOp::Deref,
                operand,
            } => {
                let inner_ty = self.check_expr(operand, None, ctx);
                let result = match inner_ty {
                    Type::Ref {
                        mutable: true,
                        inner,
                    } => *inner,
                    Type::Ref {
                        mutable: false,
                        inner,
                    } => {
                        self.error(
                            "E0308",
                            "cannot assign through an immutable reference '&T'",
                            target.span,
                        );
                        *inner
                    }
                    Type::Box(inner) => {
                        // Box deref assignment requires mutable binding on root
                        if !self.place_is_mutable(operand) {
                            self.error_immutable_binding(
                                "cannot mutate through an immutable Box binding",
                                target.span,
                                operand,
                                false,
                            );
                        }
                        *inner
                    }
                    other => {
                        self.error(
                            "E0301",
                            format!("cannot dereference non-reference type '{}'", other),
                            target.span,
                        );
                        Type::I32
                    }
                };
                self.info.expr_types.insert(target.id, result.clone());
                result
            }
            ExprKind::FieldAccess { receiver, field } => {
                if !self.place_is_mutable(receiver) {
                    self.error_immutable_binding(
                        format!("cannot mutate field '{}' of immutable value", field),
                        target.span,
                        receiver,
                        false,
                    );
                }
                self.check_expr(target, None, ctx)
            }
            ExprKind::TupleIndex { receiver, index } => {
                if !self.place_is_mutable(receiver) {
                    self.error_immutable_binding(
                        format!("cannot mutate tuple element '.{}' of immutable value", index),
                        target.span,
                        receiver,
                        false,
                    );
                }
                self.check_expr(target, None, ctx)
            }
            ExprKind::Index { target: vec_expr, .. } => {
                if !self.place_is_mutable(vec_expr) {
                    self.error_immutable_binding(
                        "cannot mutate indexed element of an immutable Vec",
                        target.span,
                        vec_expr,
                        false,
                    );
                }
                self.check_expr(target, None, ctx)
            }
            _ => {
                self.error(
                    "E0308",
                    "invalid assignment target (must be variable, field, or mutable dereference)",
                    target.span,
                );
                self.check_expr(target, None, ctx)
            }
        }
    }

    fn place_is_mutable(&self, expr: &Expression) -> bool {
        match &expr.kind {
            ExprKind::Ident(name) => self
                .lookup_local(name)
                .map(|b| b.mutable || matches!(b.ty, Type::Ref { mutable: true, .. }))
                .unwrap_or(false),
            ExprKind::SelfValue => self
                .lookup_local("self")
                .map(|b| b.mutable || matches!(b.ty, Type::Ref { mutable: true, .. }))
                .unwrap_or(true), // actor `self` inside actor method
            ExprKind::FieldAccess { receiver, .. } => self.place_is_mutable(receiver),
            ExprKind::TupleIndex { receiver, .. } => self.place_is_mutable(receiver),
            ExprKind::Unary {
                op: UnaryOp::Deref,
                operand,
            } => matches!(
                self.info.expr_types.get(&operand.id),
                Some(Type::Ref { mutable: true, .. })
            ),
            _ => false,
        }
    }

    fn check_expr(
        &mut self,
        expr: &Expression,
        expected: Option<&Type>,
        ctx: &mut FnContext,
    ) -> Type {
        let ty = match &expr.kind {
            ExprKind::Literal(lit) => match lit {
                Literal::Int(v) => {
                    if matches!(
                        expected,
                        Some(
                            Type::I8
                                | Type::I16
                                | Type::I64
                                | Type::U8
                                | Type::U16
                                | Type::U32
                                | Type::U64
                                | Type::USize
                        )
                    ) {
                        expected.unwrap().clone()
                    } else if *v > i32::MAX as i64 || *v < i32::MIN as i64 {
                        Type::I64
                    } else {
                        Type::I32
                    }
                }
                Literal::Float(_) => match expected {
                    Some(Type::F32) => Type::F32,
                    _ => Type::F64,
                },
                Literal::Bool(_) => Type::Bool,
                Literal::Char(_) => Type::Char,
                Literal::Str(_) => Type::Str,
                Literal::Null => Type::Ptr,
            },
            ExprKind::FormatString { parts } => {
                for part in parts {
                    if let FormatPart::Expr(e) = part {
                        let part_ty = self.check_expr(e, None, ctx);
                        if !self.is_formattable_type(&part_ty) {
                            self.error(
                                "E0301",
                                format!(
                                    "cannot format expression of type '{}' in format string",
                                    part_ty
                                ),
                                e.span,
                            );
                        }
                    }
                }
                Type::OwnedStr
            }
            ExprKind::Ident(name) => {
                if let Some(binding) = self.resolve_local_with_capture(name, expr.span) {
                    binding.ty
                } else if let Some(cty) = self.info.consts.get(name).cloned() {
                    if let Some(&(is_pub, mod_id)) = self.const_vis.get(name) {
                        self.check_visibility(name, is_pub, mod_id, ctx.current_module_id, expr.span);
                    }
                    cty
                } else if let Some(sig) = self.info.functions.get(name).cloned() {
                    self.check_visibility(name, sig.is_pub, sig.module_id, ctx.current_module_id, expr.span);
                    if sig.is_extern || sig.is_variadic {
                        self.error(
                            "E0301",
                            format!(
                                "cannot use extern or variadic function '{}' as a first-class function value",
                                name
                            ),
                            expr.span,
                        );
                    } else if sig.is_async {
                        self.error(
                            "E0301",
                            format!(
                                "cannot use async function '{}' as a first-class function value",
                                name
                            ),
                            expr.span,
                        );
                    } else if name == "main" {
                        self.error(
                            "E0301",
                            "cannot use 'main' as a first-class function value",
                            expr.span,
                        );
                    } else {
                        self.info.fn_value_idents.insert(expr.id, name.clone());
                    }
                    Type::Function {
                        params: sig.params,
                        ret: Box::new(sig.return_type),
                    }
                } else {
                    self.error("E0309", format!("undefined variable '{}'", name), expr.span);
                    Type::I32
                }
            }
            ExprKind::SelfValue => {
                if let Some(binding) = self.lookup_local("self") {
                    binding.ty.clone()
                } else if let Some(st) = &ctx.current_self_type {
                    Type::Ref {
                        mutable: true,
                        inner: Box::new(st.clone()),
                    }
                } else {
                    self.error("E0309", "'self' used outside of a method", expr.span);
                    Type::I32
                }
            }
            ExprKind::StructInit { name, fields, .. } => {
                let sinfo = match self.info.structs.get(name).cloned() {
                    Some(s) => s,
                    None => {
                        self.error("E0215", format!("unknown struct/type '{}'", name), expr.span);
                        return Type::Named(name.clone());
                    }
                };
                self.check_visibility(name, sinfo.is_pub, sinfo.module_id, ctx.current_module_id, expr.span);
                let mut provided = HashSet::new();
                for (fname, fexpr) in fields {
                    if !provided.insert(fname.clone()) {
                        self.error(
                            "E0311",
                            format!("duplicate field '{}' in initializer for '{}'", fname, name),
                            fexpr.span,
                        );
                    }
                    match sinfo.fields.iter().find(|(n, _)| n == fname) {
                        Some((_, expected_ty)) => {
                            let actual_ty = self.check_expr(fexpr, Some(expected_ty), ctx);
                            if !self.types_compatible(expected_ty, &actual_ty) {
                                self.error(
                                    "E0301",
                                    format!(
                                        "field '{}' of '{}' expects {}, found {}",
                                        fname, name, expected_ty, actual_ty
                                    ),
                                    fexpr.span,
                                );
                            } else {
                                self.record_dyn_coercion(fexpr.id, expected_ty, &actual_ty);
                            }
                        }
                        None => {
                            self.error(
                                "E0312",
                                format!("type '{}' has no field named '{}'", name, fname),
                                fexpr.span,
                            );
                            self.check_expr(fexpr, None, ctx);
                        }
                    }
                }
                for (req_field, _) in &sinfo.fields {
                    if !provided.contains(req_field) {
                        self.error(
                            "E0313",
                            format!("missing field '{}' in initializer for '{}'", req_field, name),
                            expr.span,
                        );
                    }
                }
                Type::Named(name.clone())
            }
            ExprKind::EnumInit {
                enum_name,
                variant_name,
                payload,
                ..
            } => {
                let einfo = match self.info.enums.get(enum_name).cloned() {
                    Some(e) => e,
                    None => {
                        self.error("E0215", format!("unknown enum '{}'", enum_name), expr.span);
                        if let Some(p) = payload {
                            self.check_expr(p, None, ctx);
                        }
                        return Type::Named(enum_name.clone());
                    }
                };
                self.check_visibility(
                    enum_name,
                    einfo.is_pub,
                    einfo.module_id,
                    ctx.current_module_id,
                    expr.span,
                );
                match einfo.variants.iter().find(|v| &v.name == variant_name) {
                    None => {
                        self.error(
                            "E0319",
                            format!("enum '{}' has no variant '{}'", enum_name, variant_name),
                            expr.span,
                        );
                        if let Some(p) = payload {
                            self.check_expr(p, None, ctx);
                        }
                    }
                    Some(vinfo) => match (&vinfo.payload, payload) {
                        (Some(expected_ty), Some(pexpr)) => {
                            let actual_ty = self.check_expr(pexpr, Some(expected_ty), ctx);
                            if !self.types_compatible(expected_ty, &actual_ty) {
                                self.error(
                                    "E0301",
                                    format!(
                                        "payload for '{}::{}' expects {}, found {}",
                                        enum_name, variant_name, expected_ty, actual_ty
                                    ),
                                    pexpr.span,
                                );
                            } else {
                                self.record_dyn_coercion(pexpr.id, expected_ty, &actual_ty);
                            }
                        }
                        (Some(expected_ty), None) => {
                            self.error(
                                "E0315",
                                format!(
                                    "variant '{}::{}' requires a payload of type '{}'",
                                    enum_name, variant_name, expected_ty
                                ),
                                expr.span,
                            );
                        }
                        (None, Some(pexpr)) => {
                            self.error(
                                "E0315",
                                format!(
                                    "variant '{}::{}' does not take a payload",
                                    enum_name, variant_name
                                ),
                                pexpr.span,
                            );
                            self.check_expr(pexpr, None, ctx);
                        }
                        (None, None) => {}
                    },
                }
                Type::Named(enum_name.clone())
            }
            ExprKind::Binary { left, op, right } => {
                let left_exp = if matches!(
                    op,
                    BinaryOp::BitAnd
                        | BinaryOp::BitOr
                        | BinaryOp::BitXor
                        | BinaryOp::Shl
                        | BinaryOp::Shr
                ) {
                    expected.filter(|t| t.is_integer())
                } else if matches!(
                    op,
                    BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod
                ) {
                    expected.filter(|t| t.is_numeric())
                } else {
                    None
                };
                let l_ty = self.check_expr(left, left_exp, ctx);
                let r_ty = self.check_expr(right, Some(&l_ty), ctx);
                match op {
                    BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod => {
                        if !l_ty.is_numeric() || !r_ty.is_numeric() {
                            self.error(
                                "E0301",
                                format!(
                                    "arithmetic operator '{}' requires numeric operands, found '{}' and '{}'",
                                    op, l_ty, r_ty
                                ),
                                expr.span,
                            );
                            Type::I32
                        } else if l_ty != r_ty {
                            self.error(
                                "E0301",
                                format!(
                                    "mismatched operand types for '{}': '{}' and '{}'",
                                    op, l_ty, r_ty
                                ),
                                expr.span,
                            );
                            l_ty
                        } else if *op == BinaryOp::Mod && l_ty.is_float() {
                            self.error(
                                "E0301",
                                "modulo operator '%' is only valid for integer types",
                                expr.span,
                            );
                            l_ty
                        } else {
                            l_ty
                        }
                    }
                    BinaryOp::BitAnd
                    | BinaryOp::BitOr
                    | BinaryOp::BitXor
                    | BinaryOp::Shl
                    | BinaryOp::Shr => {
                        if !l_ty.is_integer() || !r_ty.is_integer() {
                            self.error(
                                "E0301",
                                format!(
                                    "bitwise operator '{}' requires integer operands, found '{}' and '{}'",
                                    op, l_ty, r_ty
                                ),
                                expr.span,
                            );
                            Type::I32
                        } else if l_ty == r_ty {
                            l_ty
                        } else if l_ty == Type::I64 || r_ty == Type::I64 {
                            Type::I64
                        } else if matches!(op, BinaryOp::Shl | BinaryOp::Shr) {
                            l_ty
                        } else {
                            self.error(
                                "E0301",
                                format!(
                                    "mismatched operand types for '{}': '{}' and '{}'",
                                    op, l_ty, r_ty
                                ),
                                expr.span,
                            );
                            l_ty
                        }
                    }
                    BinaryOp::Eq | BinaryOp::Ne => {
                        if l_ty != r_ty {
                            self.error(
                                "E0301",
                                format!(
                                    "cannot compare '{}' and '{}' with '{}'",
                                    l_ty, r_ty, op
                                ),
                                expr.span,
                            );
                        }
                        Type::Bool
                    }
                    BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                        if !(l_ty.is_numeric() || l_ty == Type::Char) || l_ty != r_ty {
                            self.error(
                                "E0301",
                                format!(
                                    "ordering operator '{}' requires matching numeric or char types, found '{}' and '{}'",
                                    op, l_ty, r_ty
                                ),
                                expr.span,
                            );
                        }
                        Type::Bool
                    }
                    BinaryOp::And | BinaryOp::Or => {
                        if l_ty != Type::Bool || r_ty != Type::Bool {
                            self.error(
                                "E0301",
                                format!(
                                    "logical operator '{}' requires 'bool' operands, found '{}' and '{}'",
                                    op, l_ty, r_ty
                                ),
                                expr.span,
                            );
                        }
                        Type::Bool
                    }
                }
            }
            ExprKind::Unary { op, operand } => match op {
                UnaryOp::Neg => {
                    let t = self.check_expr(operand, expected, ctx);
                    if !(t.is_signed_integer() || t.is_float()) {
                        self.error(
                            "E0301",
                            format!("unary '-' requires a signed numeric type, found '{}'", t),
                            expr.span,
                        );
                    }
                    t
                }
                UnaryOp::Not => {
                    let t = self.check_expr(operand, Some(&Type::Bool), ctx);
                    if t != Type::Bool {
                        self.error(
                            "E0301",
                            format!("unary '!' requires 'bool', found '{}'", t),
                            expr.span,
                        );
                    }
                    Type::Bool
                }
                UnaryOp::BitNot => {
                    let t = self.check_expr(operand, expected.filter(|e| e.is_integer()), ctx);
                    if !t.is_integer() {
                        self.error(
                            "E0301",
                            format!(
                                "unary '~' requires an integer type, found '{}'",
                                t
                            ),
                            expr.span,
                        );
                        Type::I32
                    } else {
                        t
                    }
                }
                UnaryOp::Deref => {
                    let t = self.check_expr(operand, None, ctx);
                    match t {
                        Type::Ref { inner, .. } => *inner,
                        Type::Box(inner) => *inner,
                        other => {
                            self.error(
                                "E0301",
                                format!("cannot dereference type '{}'", other),
                                expr.span,
                            );
                            Type::I32
                        }
                    }
                }
            },
            ExprKind::Borrow { mutable, operand } => {
                let inner_ty = self.check_expr(operand, None, ctx);
                if *mutable && !self.place_is_mutable(operand) {
                    self.error_immutable_binding(
                        "cannot take mutable borrow '&mut' of an immutable value",
                        expr.span,
                        operand,
                        matches!(operand.kind, ExprKind::Ident(_)),
                    );
                }
                Type::Ref {
                    mutable: *mutable,
                    inner: Box::new(inner_ty),
                }
            }
            ExprKind::Await(operand) => {
                let fut_ty = self.check_expr(operand, None, ctx);
                match fut_ty {
                    Type::Future(inner) => *inner,
                    other => {
                        self.error(
                            "E0322",
                            format!("'await' requires a 'Future<T>', found '{}'", other),
                            expr.span,
                        );
                        Type::Void
                    }
                }
            }
            ExprKind::Cast { expr: inner, ty } => {
                self.validate_type(ty, ctx.current_module_id, expr.span);
                let src_ty = self.check_expr(inner, None, ctx);
                let valid = (src_ty.is_numeric() && ty.is_numeric())
                    || (src_ty == Type::Bool && ty.is_integer())
                    || (src_ty == Type::Char && ty.is_integer())
                    || (matches!(src_ty, Type::U8 | Type::U32) && *ty == Type::Char)
                    || src_ty == *ty;
                if !valid {
                    self.error(
                        "E0301",
                        format!("invalid cast from '{}' to '{}'", src_ty, ty),
                        expr.span,
                    );
                }
                ty.clone()
            }
            ExprKind::Try(operand) => self.check_try_expr(expr.id, operand, expr.span, ctx),
            ExprKind::Match { scrutinee, arms } => {
                self.check_match_expr(scrutinee, arms, expected, expr.span, ctx)
            }
            ExprKind::Block { stmts, tail } => {
                self.enter_scope();
                self.check_block_statements(stmts, ctx);
                let tail_ty = self.check_expr(tail, expected, ctx);
                self.exit_scope();
                tail_ty
            }
            ExprKind::If {
                condition,
                then_expr,
                else_expr,
            } => {
                let cond_ty = self.check_expr(condition, Some(&Type::Bool), ctx);
                if cond_ty != Type::Bool {
                    self.error(
                        "E0301",
                        format!("if expression condition must be bool, found '{}'", cond_ty),
                        condition.span,
                    );
                }
                let then_ty = self.check_expr(then_expr, expected, ctx);
                let else_ty = self.check_expr(else_expr, expected.or(Some(&then_ty)), ctx);
                if !self.types_compatible(&then_ty, &else_ty) {
                    self.error(
                        "E0301",
                        format!(
                            "if expression branches have incompatible types: then is '{}', else is '{}'",
                            then_ty, else_ty
                        ),
                        else_expr.span,
                    );
                    then_ty
                } else if (then_ty == Type::I32 && else_ty == Type::I64)
                    || (then_ty == Type::I64 && else_ty == Type::I32)
                {
                    Type::I64
                } else {
                    then_ty
                }
            }
            ExprKind::Call {
                callee,
                type_args,
                args,
            } => self.check_call(expr.id, callee, type_args, args, expr.span, ctx),
            ExprKind::CallExpr { callee, args } => {
                let callee_ty = self.check_expr(callee, None, ctx);
                match callee_ty {
                    Type::Function { params, ret } => {
                        if args.len() != params.len() {
                            self.error(
                                "E0315",
                                format!(
                                    "function value expects {} argument(s), found {}",
                                    params.len(),
                                    args.len()
                                ),
                                expr.span,
                            );
                        }
                        for (i, arg) in args.iter().enumerate() {
                            let exp = params.get(i);
                            let actual = self.check_expr(arg, exp, ctx);
                            if let Some(expected_ty) = exp {
                                if !self.types_compatible(expected_ty, &actual) {
                                    self.report_arg_type_mismatch(
                                        format!(
                                            "argument {} to function value has type {}, expected {}",
                                            i + 1,
                                            actual,
                                            expected_ty
                                        ),
                                        arg,
                                        expected_ty,
                                        &actual,
                                    );
                                } else {
                                    self.record_dyn_coercion(arg.id, expected_ty, &actual);
                                }
                            }
                        }
                        *ret
                    }
                    other => {
                        self.error(
                            "E0301",
                            format!("cannot call expression of non-function type '{}'", other),
                            callee.span,
                        );
                        for a in args {
                            self.check_expr(a, None, ctx);
                        }
                        Type::I32
                    }
                }
            }
            ExprKind::Closure {
                params,
                return_type,
                body,
            } => self.check_closure(expr.id, params, return_type.as_ref(), body, expected, expr.span, ctx),
            ExprKind::MethodCall {
                receiver,
                method,
                args,
            } => self.check_method_call(expr.id, receiver, method, args, expr.span, ctx),
            ExprKind::Index { target, index } => {
                let target_ty = self.check_expr(target, None, ctx);
                let idx_ty = self.check_expr(index, Some(&Type::I64), ctx);
                if !idx_ty.is_integer() {
                    self.error(
                        "E0301",
                        format!("index expression must be integer (i32 or i64), found '{}'", idx_ty),
                        index.span,
                    );
                }
                let base_ty = match &target_ty {
                    Type::Ref { inner, .. } | Type::Box(inner) => inner.as_ref(),
                    other => other,
                };
                match base_ty {
                    Type::Vec(elem) => (**elem).clone(),
                    other => {
                        self.error(
                            "E0301",
                            format!("cannot index into type '{}' (only Vec<T> supports indexing)", other),
                            expr.span,
                        );
                        Type::I32
                    }
                }
            }
            ExprKind::FieldAccess { receiver, field } => {
                let recv_ty = self.check_expr(receiver, None, ctx);
                let base_ty = match &recv_ty {
                    Type::Ref { inner, .. } | Type::Box(inner) => inner.as_ref(),
                    other => other,
                };
                match base_ty {
                    Type::Named(sname) => {
                        if let Some(sinfo) = self.info.structs.get(sname) {
                            if let Some((_, fty)) = sinfo.fields.iter().find(|(n, _)| n == field) {
                                fty.clone()
                            } else {
                                self.error(
                                    "E0312",
                                    format!("type '{}' has no field '{}'", sname, field),
                                    expr.span,
                                );
                                Type::I32
                            }
                        } else if let Some(ainfo) = self.info.actors.get(sname) {
                            // Inside actor method via `self.field`
                            if ctx.current_actor.as_deref() == Some(sname.as_str()) {
                                if let Some((_, fty, _)) =
                                    ainfo.state_vars.iter().find(|(n, _, _)| n == field)
                                {
                                    fty.clone()
                                } else {
                                    self.error(
                                        "E0312",
                                        format!("actor '{}' has no state field '{}'", sname, field),
                                        expr.span,
                                    );
                                    Type::I32
                                }
                            } else {
                                self.error(
                                    "E0314",
                                    format!(
                                        "cannot access private state field '{}' of actor '{}'",
                                        field, sname
                                    ),
                                    expr.span,
                                );
                                Type::I32
                            }
                        } else {
                            self.error("E0215", format!("unknown type '{}'", sname), expr.span);
                            Type::I32
                        }
                    }
                    Type::ActorRef(aname) => {
                        self.error(
                            "E0314",
                            format!(
                                "cannot directly access private state field '{}' of actor '{}'",
                                field, aname
                            ),
                            expr.span,
                        );
                        Type::I32
                    }
                    other => {
                        self.error(
                            "E0312",
                            format!("type '{}' has no fields (cannot access '.{}')", other, field),
                            expr.span,
                        );
                        Type::I32
                    }
                }
            }
            ExprKind::Tuple(elems) => {
                let exp_elems = match expected {
                    Some(Type::Tuple(ee)) if ee.len() == elems.len() => Some(ee.as_slice()),
                    _ => None,
                };
                let mut elem_types = Vec::with_capacity(elems.len());
                for (i, elem) in elems.iter().enumerate() {
                    let exp = exp_elems.and_then(|ee| ee.get(i));
                    let elem_ty = self.check_expr(elem, exp, ctx);
                    if elem_ty == Type::Void {
                        self.error(
                            "E0301",
                            "tuple element cannot have type 'void'",
                            elem.span,
                        );
                    }
                    elem_types.push(elem_ty);
                }
                Type::Tuple(elem_types)
            }
            ExprKind::TupleIndex { receiver, index } => {
                let recv_ty = self.check_expr(receiver, None, ctx);
                let base_ty = match &recv_ty {
                    Type::Ref { inner, .. } | Type::Box(inner) => inner.as_ref(),
                    other => other,
                };
                match base_ty {
                    Type::Tuple(elems) => {
                        if let Some(elem_ty) = elems.get(*index) {
                            elem_ty.clone()
                        } else {
                            self.error(
                                "E0312",
                                format!(
                                    "tuple index {} out of bounds for tuple '{}' of length {}",
                                    index,
                                    base_ty,
                                    elems.len()
                                ),
                                expr.span,
                            );
                            Type::I32
                        }
                    }
                    other => {
                        self.error(
                            "E0312",
                            format!(
                                "type '{}' is not a tuple (cannot access '.{}')",
                                other, index
                            ),
                            expr.span,
                        );
                        Type::I32
                    }
                }
            }
            ExprKind::Spawn { actor_name } => {
                if let Some(ainfo) = self.info.actors.get(actor_name).cloned() {
                    self.check_visibility(
                        actor_name,
                        ainfo.is_pub,
                        ainfo.module_id,
                        ctx.current_module_id,
                        expr.span,
                    );
                } else {
                    self.error(
                        "E0215",
                        format!("cannot spawn unknown actor '{}'", actor_name),
                        expr.span,
                    );
                }
                Type::ActorRef(actor_name.clone())
            }
        };

        self.info.expr_types.insert(expr.id, ty.clone());
        ty
    }

    fn check_literal_pattern(
        &mut self,
        lit: &Literal,
        scr_ty: &Type,
        span: Span,
        seen_true: &mut bool,
        seen_false: &mut bool,
    ) {
        let ok = match (lit, scr_ty) {
            (Literal::Int(_), t) if t.is_integer() => true,
            (Literal::Char(_), Type::Char) => true,
            (Literal::Bool(b), Type::Bool) => {
                if *b {
                    *seen_true = true;
                } else {
                    *seen_false = true;
                }
                true
            }
            (Literal::Str(_), Type::Str | Type::OwnedStr) => true,
            (Literal::Str(_), Type::Ref { inner, .. }) if **inner == Type::OwnedStr => true,
            _ => false,
        };
        if !ok {
            self.error(
                "E0301",
                format!("match pattern literal does not match scrutinee type '{}'", scr_ty),
                span,
            );
        }
    }

    fn check_match_expr(
        &mut self,
        scrutinee: &Expression,
        arms: &[MatchExprArm],
        expected: Option<&Type>,
        span: Span,
        ctx: &mut FnContext,
    ) -> Type {
        let scr_ty = self.check_expr(scrutinee, None, ctx);
        if is_literal_match_type(&scr_ty) {
            let mut has_wildcard = false;
            let mut seen_true = false;
            let mut seen_false = false;
            let mut unified_ty: Option<Type> = expected.cloned();

            for arm in arms {
                self.enter_scope();
                let has_guard = arm.guard.is_some();
                match &arm.pattern {
                    MatchPattern::Wildcard => {
                        if !has_guard {
                            has_wildcard = true;
                        }
                    }
                    MatchPattern::Ident(name) => {
                        if !has_guard {
                            has_wildcard = true;
                        }
                        if name != "_" {
                            self.bind_local(name.clone(), scr_ty.clone(), false);
                        }
                    }
                    MatchPattern::Tuple(_) => {
                        self.error(
                            "E0319",
                            format!(
                                "cannot use tuple pattern when matching on '{}'",
                                scr_ty
                            ),
                            arm.span,
                        );
                    }
                    MatchPattern::Literal(lit) => {
                        let mut arm_seen_true = seen_true;
                        let mut arm_seen_false = seen_false;
                        self.check_literal_pattern(
                            lit,
                            &scr_ty,
                            arm.span,
                            &mut arm_seen_true,
                            &mut arm_seen_false,
                        );
                        if !has_guard {
                            seen_true = arm_seen_true;
                            seen_false = arm_seen_false;
                        }
                    }
                    MatchPattern::Variant { .. } => {
                        self.error(
                            "E0319",
                            format!(
                                "cannot use enum variant pattern when matching on '{}'",
                                scr_ty
                            ),
                            arm.span,
                        );
                    }
                }
                if let Some(guard) = &arm.guard {
                    let g_ty = self.check_expr(guard, Some(&Type::Bool), ctx);
                    if g_ty != Type::Bool {
                        self.error(
                            "E0301",
                            format!("match guard must be 'bool', found '{}'", g_ty),
                            guard.span,
                        );
                    }
                }
                let arm_ty = self.check_expr(&arm.value, unified_ty.as_ref(), ctx);
                self.exit_scope();

                match &unified_ty {
                    None => unified_ty = Some(arm_ty),
                    Some(exp_ty) => {
                        if !self.types_compatible(exp_ty, &arm_ty) {
                            self.error(
                                "E0301",
                                format!(
                                    "match arms have incompatible types: expected '{}', found '{}'",
                                    exp_ty, arm_ty
                                ),
                                arm.value.span,
                            );
                        }
                    }
                }
            }

            if scr_ty == Type::Bool {
                if !has_wildcard && !(seen_true && seen_false) {
                    self.error(
                        "E0320",
                        "non-exhaustive match on 'bool': cover both 'true' and 'false' or add a '_' wildcard arm",
                        span,
                    );
                }
            } else if !has_wildcard {
                self.error(
                    "E0320",
                    format!(
                        "non-exhaustive match on '{}': add a '_' wildcard arm",
                        scr_ty
                    ),
                    span,
                );
            }

            return unified_ty.unwrap_or(Type::Void);
        }

        if matches!(scr_ty, Type::Tuple(_)) {
            let mut has_wildcard = false;
            let mut unified_ty: Option<Type> = expected.cloned();

            for arm in arms {
                self.enter_scope();
                let has_guard = arm.guard.is_some();
                match &arm.pattern {
                    MatchPattern::Wildcard => {
                        if !has_guard {
                            has_wildcard = true;
                        }
                    }
                    MatchPattern::Ident(name) => {
                        if !has_guard {
                            has_wildcard = true;
                        }
                        if name != "_" {
                            self.bind_local(name.clone(), scr_ty.clone(), false);
                        }
                    }
                    MatchPattern::Tuple(pats) => {
                        if !has_guard && is_irrefutable_pattern(&arm.pattern) {
                            has_wildcard = true;
                        }
                        let mut seen = HashSet::new();
                        self.check_tuple_match_pattern(pats, &scr_ty, arm.span, &mut seen);
                    }
                    MatchPattern::Literal(_) => {
                        self.error(
                            "E0319",
                            format!(
                                "cannot use literal pattern when matching on tuple '{}'",
                                scr_ty
                            ),
                            arm.span,
                        );
                    }
                    MatchPattern::Variant { .. } => {
                        self.error(
                            "E0319",
                            format!(
                                "cannot use enum variant pattern when matching on tuple '{}'",
                                scr_ty
                            ),
                            arm.span,
                        );
                    }
                }
                if let Some(guard) = &arm.guard {
                    let g_ty = self.check_expr(guard, Some(&Type::Bool), ctx);
                    if g_ty != Type::Bool {
                        self.error(
                            "E0301",
                            format!("match guard must be 'bool', found '{}'", g_ty),
                            guard.span,
                        );
                    }
                }
                let arm_ty = self.check_expr(&arm.value, unified_ty.as_ref(), ctx);
                self.exit_scope();

                match &unified_ty {
                    None => unified_ty = Some(arm_ty),
                    Some(exp_ty) => {
                        if !self.types_compatible(exp_ty, &arm_ty) {
                            self.error(
                                "E0301",
                                format!(
                                    "match arms have incompatible types: expected '{}', found '{}'",
                                    exp_ty, arm_ty
                                ),
                                arm.value.span,
                            );
                        }
                    }
                }
            }

            if !has_wildcard {
                self.error(
                    "E0320",
                    format!(
                        "non-exhaustive match on '{}': add a '_' wildcard or irrefutable tuple arm",
                        scr_ty
                    ),
                    span,
                );
            }

            return unified_ty.unwrap_or(Type::Void);
        }

        let (is_ref, ref_mut, enum_name) = match &scr_ty {
            Type::Named(n) => (false, false, n.clone()),
            Type::Ref { mutable, inner } => match inner.as_ref() {
                Type::Named(n) => (true, *mutable, n.clone()),
                other => {
                    self.error(
                        "E0318",
                        format!("cannot match on non-enum type '{}'", other),
                        scrutinee.span,
                    );
                    return expected.cloned().unwrap_or(Type::Void);
                }
            },
            other => {
                self.error(
                    "E0318",
                    format!("cannot match on non-enum type '{}'", other),
                    scrutinee.span,
                );
                return expected.cloned().unwrap_or(Type::Void);
            }
        };

        let einfo = match self.info.enums.get(&enum_name).cloned() {
            Some(e) => e,
            None => {
                self.error(
                    "E0318",
                    format!("match scrutinee '{}' is not an enum type", enum_name),
                    scrutinee.span,
                );
                return expected.cloned().unwrap_or(Type::Void);
            }
        };

        let mut covered = HashSet::new();
        let mut has_wildcard = false;
        let mut unified_ty: Option<Type> = expected.cloned();

        for arm in arms {
            self.enter_scope();
            let has_guard = arm.guard.is_some();
            match &arm.pattern {
                MatchPattern::Wildcard => {
                    if !has_guard {
                        has_wildcard = true;
                    }
                    self.info
                        .match_arm_info
                        .insert(arm.id, (enum_name.clone(), None, None));
                }
                MatchPattern::Ident(name) => {
                    self.error(
                        "E0319",
                        format!(
                            "cannot use binding pattern '{}' when matching on enum '{}'",
                            name, enum_name
                        ),
                        arm.span,
                    );
                }
                MatchPattern::Tuple(_) => {
                    self.error(
                        "E0319",
                        format!(
                            "cannot use tuple pattern when matching on enum '{}'",
                            enum_name
                        ),
                        arm.span,
                    );
                }
                MatchPattern::Literal(_) => {
                    self.error(
                        "E0319",
                        format!(
                            "cannot use literal pattern when matching on enum '{}'",
                            enum_name
                        ),
                        arm.span,
                    );
                }
                MatchPattern::Variant {
                    enum_name: pat_enum,
                    variant_name,
                    binding,
                } => {
                    if let Some(pe) = pat_enum {
                        let matches_base = pe == &enum_name
                            || enum_name.starts_with(&format!("{}__", pe));
                        if !matches_base {
                            self.error(
                                "E0319",
                                format!(
                                    "match pattern '{}::{}' does not match scrutinee enum '{}'",
                                    pe, variant_name, enum_name
                                ),
                                arm.span,
                            );
                        }
                    }
                    match einfo.variants.iter().find(|v| &v.name == variant_name) {
                        None => {
                            self.error(
                                "E0319",
                                format!("enum '{}' has no variant '{}'", enum_name, variant_name),
                                arm.span,
                            );
                        }
                        Some(vinfo) => {
                            if !has_guard {
                                covered.insert(vinfo.tag);
                            }
                            let bound_ty = match (&vinfo.payload, binding) {
                                (Some(pty), Some(bname)) => {
                                    let bty = if is_ref {
                                        Type::Ref {
                                            mutable: ref_mut,
                                            inner: Box::new(pty.clone()),
                                        }
                                    } else {
                                        pty.clone()
                                    };
                                    if bname != "_" {
                                        self.bind_local(bname.clone(), bty.clone(), false);
                                    }
                                    Some(bty)
                                }
                                (Some(_), None) => {
                                    self.error(
                                        "E0319",
                                        format!(
                                            "variant '{}::{}' carries a payload; bind it as `{}(x)` or `{}(_)`",
                                            enum_name, variant_name, variant_name, variant_name
                                        ),
                                        arm.span,
                                    );
                                    None
                                }
                                (None, Some(_)) => {
                                    self.error(
                                        "E0319",
                                        format!(
                                            "variant '{}::{}' does not carry a payload",
                                            enum_name, variant_name
                                        ),
                                        arm.span,
                                    );
                                    None
                                }
                                (None, None) => None,
                            };
                            self.info.match_arm_info.insert(
                                arm.id,
                                (enum_name.clone(), Some(vinfo.tag), bound_ty),
                            );
                        }
                    }
                }
            }
            if let Some(guard) = &arm.guard {
                let g_ty = self.check_expr(guard, Some(&Type::Bool), ctx);
                if g_ty != Type::Bool {
                    self.error(
                        "E0301",
                        format!("match guard must be 'bool', found '{}'", g_ty),
                        guard.span,
                    );
                }
            }
            let arm_ty = self.check_expr(&arm.value, unified_ty.as_ref(), ctx);
            self.exit_scope();

            match &unified_ty {
                None => unified_ty = Some(arm_ty),
                Some(exp_ty) => {
                    if !self.types_compatible(exp_ty, &arm_ty) {
                        self.error(
                            "E0301",
                            format!(
                                "match arms have incompatible types: expected '{}', found '{}'",
                                exp_ty, arm_ty
                            ),
                            arm.value.span,
                        );
                    }
                }
            }
        }

        if !has_wildcard {
            let missing: Vec<&str> = einfo
                .variants
                .iter()
                .filter(|v| !covered.contains(&v.tag))
                .map(|v| v.name.as_str())
                .collect();
            if !missing.is_empty() {
                self.error(
                    "E0320",
                    format!(
                        "non-exhaustive match on '{}': missing variant(s) {}",
                        enum_name,
                        missing.join(", ")
                    ),
                    span,
                );
            }
        }

        unified_ty.unwrap_or(Type::Void)
    }

    fn check_try_expr(
        &mut self,
        node_id: NodeId,
        operand: &Expression,
        span: Span,
        ctx: &mut FnContext,
    ) -> Type {
        let op_ty = self.check_expr(operand, None, ctx);
        let Type::Named(expr_enum) = &op_ty else {
            self.error(
                "E0324",
                format!("'?' operator can only be applied to Result or Option, found '{}'", op_ty),
                span,
            );
            return Type::Void;
        };
        let Some(expr_einfo) = self.info.enums.get(expr_enum).cloned() else {
            self.error(
                "E0324",
                format!("'?' operator requires a Result or Option enum, found '{}'", op_ty),
                span,
            );
            return Type::Void;
        };

        // Check Result<U, E> pattern (variants Ok(U) and Err(E))
        let ok_v = expr_einfo.variants.iter().find(|v| v.name == "Ok");
        let err_v = expr_einfo.variants.iter().find(|v| v.name == "Err");
        if let (Some(ok_v), Some(err_v)) = (ok_v, err_v) {
            if let (Some(ok_ty), Some(err_ty)) = (&ok_v.payload, &err_v.payload) {
                let Type::Named(ret_enum) = &ctx.return_type else {
                    self.error(
                        "E0324",
                        format!(
                            "'?' on '{}' requires enclosing function '{}' to return a compatible Result<_, {}>",
                            expr_enum, ctx.name, err_ty
                        ),
                        span,
                    );
                    return ok_ty.clone();
                };
                let ret_err_ok = self
                    .info
                    .enums
                    .get(ret_enum)
                    .and_then(|re| re.variants.iter().find(|v| v.name == "Err"))
                    .and_then(|v| v.payload.as_ref())
                    .map(|re_ty| re_ty == err_ty)
                    .unwrap_or(false);
                if !ret_err_ok {
                    self.error(
                        "E0324",
                        format!(
                            "incompatible error type in '?' operator: expression error is '{}', but function '{}' returns '{}'",
                            err_ty, ctx.name, ctx.return_type
                        ),
                        span,
                    );
                } else {
                    self.info.try_info.insert(
                        node_id,
                        TryKind::Result {
                            expr_enum: expr_enum.clone(),
                            ret_enum: ret_enum.clone(),
                            ok_tag: ok_v.tag,
                            err_tag: err_v.tag,
                            err_ty: err_ty.clone(),
                        },
                    );
                }
                return ok_ty.clone();
            }
        }

        // Check Option<U> pattern (variants Some(U) and None)
        let some_v = expr_einfo.variants.iter().find(|v| v.name == "Some");
        let none_v = expr_einfo.variants.iter().find(|v| v.name == "None");
        if let (Some(some_v), Some(none_v)) = (some_v, none_v) {
            if let Some(some_ty) = &some_v.payload {
                let Type::Named(ret_enum) = &ctx.return_type else {
                    self.error(
                        "E0324",
                        format!(
                            "'?' on '{}' requires enclosing function '{}' to return an Option<...>",
                            expr_enum, ctx.name
                        ),
                        span,
                    );
                    return some_ty.clone();
                };
                let ret_has_none = self
                    .info
                    .enums
                    .get(ret_enum)
                    .map(|re| re.variants.iter().any(|v| v.name == "None" && v.payload.is_none()))
                    .unwrap_or(false);
                if !ret_has_none {
                    self.error(
                        "E0324",
                        format!(
                            "'?' on Option requires enclosing function '{}' to return Option, found '{}'",
                            ctx.name, ctx.return_type
                        ),
                        span,
                    );
                } else {
                    self.info.try_info.insert(
                        node_id,
                        TryKind::Option {
                            expr_enum: expr_enum.clone(),
                            ret_enum: ret_enum.clone(),
                            some_tag: some_v.tag,
                            none_tag: none_v.tag,
                        },
                    );
                }
                return some_ty.clone();
            }
        }

        self.error(
            "E0324",
            format!("'?' operator requires Result<T, E> or Option<T>, found '{}'", op_ty),
            span,
        );
        Type::Void
    }

    fn check_closure(
        &mut self,
        node_id: NodeId,
        params: &[Param],
        return_type: Option<&Type>,
        body: &Expression,
        expected: Option<&Type>,
        span: Span,
        ctx: &mut FnContext,
    ) -> Type {
        let mut seen_params = HashSet::new();
        for p in params {
            if !seen_params.insert(p.name.clone()) {
                self.error(
                    "E0208",
                    format!("duplicate parameter '{}' in closure", p.name),
                    p.span,
                );
            }
            self.validate_type(&p.ty, ctx.current_module_id, p.span);
        }
        if let Some(rt) = return_type {
            self.validate_type(rt, ctx.current_module_id, span);
        }

        let expected_ret: Option<Type> = return_type.cloned().or_else(|| {
            if let Some(Type::Function { ret, .. }) = expected {
                Some((**ret).clone())
            } else {
                None
            }
        });

        let scope_floor = self.scopes.len();
        self.capture_frames.push(CaptureFrame {
            scope_floor,
            captures: Vec::new(),
            seen: HashSet::new(),
        });
        self.enter_scope();
        for p in params {
            let p_mut = matches!(p.ty, Type::Ref { mutable: true, .. });
            self.bind_local(p.name.clone(), p.ty.clone(), p_mut);
        }

        let mut closure_ctx = FnContext {
            name: format!("<closure@{}>", span.line),
            return_type: expected_ret.clone().unwrap_or(Type::Void),
            is_main_void: false,
            current_self_type: None,
            current_actor: None,
            current_module_id: ctx.current_module_id,
            loop_depth: 0,
            unsafe_depth: ctx.unsafe_depth,
        };
        let body_ty = self.check_expr(body, expected_ret.as_ref(), &mut closure_ctx);

        self.exit_scope();
        let frame = self.capture_frames.pop().unwrap();

        let final_ret = if let Some(ann) = return_type {
            if !self.types_compatible(ann, &body_ty) {
                self.error(
                    "E0301",
                    format!(
                        "closure body type mismatch: expected '{}', found '{}'",
                        ann, body_ty
                    ),
                    body.span,
                );
            }
            ann.clone()
        } else {
            body_ty
        };

        let mut final_captures = Vec::new();
        let mut total_bytes: usize = 0;
        for (cap_name, cap_ty, cap_span) in frame.captures {
            if !cap_ty.is_copy() {
                self.error(
                    "E0410",
                    format!(
                        "closure cannot capture non-Copy variable '{}' of type '{}' by value",
                        cap_name, cap_ty
                    ),
                    cap_span,
                );
                continue;
            }
            total_bytes += capture_slot_bytes(&cap_ty);
            final_captures.push((cap_name, cap_ty));
        }
        if total_bytes > 64 {
            self.error(
                "E0410",
                format!(
                    "closure captures exceed maximum inline environment size of 64 bytes (estimated {} bytes)",
                    total_bytes
                ),
                span,
            );
        }

        self.info.closure_info.insert(
            node_id,
            ClosureInfo {
                params: params.to_vec(),
                return_type: final_ret.clone(),
                captures: final_captures,
            },
        );

        Type::Function {
            params: params.iter().map(|p| p.ty.clone()).collect(),
            ret: Box::new(final_ret),
        }
    }

    fn check_call(
        &mut self,
        call_id: NodeId,
        callee: &str,
        type_args: &[Type],
        args: &[Expression],
        span: Span,
        ctx: &mut FnContext,
    ) -> Type {
        // Indirect call on a local variable or parameter holding a `fn(...) -> ...` value
        if type_args.is_empty()
            && self
                .lookup_local(callee)
                .map(|b| matches!(b.ty, Type::Function { .. }))
                .unwrap_or(false)
        {
            if let Some(binding) = self.resolve_local_with_capture(callee, span) {
                if let Type::Function { params, ret } = binding.ty {
                    if args.len() != params.len() {
                        self.error(
                            "E0315",
                            format!(
                                "function value '{}' expects {} argument(s), found {}",
                                callee,
                                params.len(),
                                args.len()
                            ),
                            span,
                        );
                    }
                    for (i, arg) in args.iter().enumerate() {
                        let exp = params.get(i);
                        let actual = self.check_expr(arg, exp, ctx);
                        if let Some(expected_ty) = exp {
                            if !self.types_compatible(expected_ty, &actual) {
                                self.report_arg_type_mismatch(
                                    format!(
                                        "argument {} to '{}' has type {}, expected {}",
                                        i + 1,
                                        callee,
                                        actual,
                                        expected_ty
                                    ),
                                    arg,
                                    expected_ty,
                                    &actual,
                                );
                            } else {
                                self.record_dyn_coercion(arg.id, expected_ty, &actual);
                            }
                        }
                    }
                    self.info.indirect_calls.insert(call_id);
                    return *ret;
                }
            }
        }

        // Core built-ins
        match callee {
            "vec_new" => {
                if type_args.len() != 1 {
                    self.error(
                        "E0315",
                        "vec_new<T>() expects exactly 1 type argument",
                        span,
                    );
                    return Type::Vec(Box::new(Type::I32));
                }
                if !args.is_empty() {
                    self.error("E0315", "vec_new<T>() expects 0 value arguments", span);
                }
                self.validate_type(&type_args[0], ctx.current_module_id, span);
                return Type::Vec(Box::new(type_args[0].clone()));
            }
            "hashmap_new" => {
                if type_args.len() != 2 {
                    self.error(
                        "E0315",
                        "hashmap_new<K, V>() expects exactly 2 type arguments",
                        span,
                    );
                    return Type::HashMap(Box::new(Type::OwnedStr), Box::new(Type::I32));
                }
                if !args.is_empty() {
                    self.error("E0315", "hashmap_new<K, V>() expects 0 value arguments", span);
                }
                self.validate_type(&type_args[0], ctx.current_module_id, span);
                self.validate_type(&type_args[1], ctx.current_module_id, span);
                if !matches!(
                    type_args[0],
                    Type::OwnedStr
                        | Type::Str
                        | Type::Bool
                        | Type::I8
                        | Type::I16
                        | Type::I32
                        | Type::I64
                        | Type::U8
                        | Type::U16
                        | Type::U32
                        | Type::U64
                        | Type::USize
                        | Type::F32
                        | Type::F64
                        | Type::Char
                        | Type::Ptr
                ) {
                    self.error(
                        "E0301",
                        format!(
                            "HashMap key type must be a primitive scalar, str, String, or ptr; found '{}'",
                            type_args[0]
                        ),
                        span,
                    );
                }
                return Type::HashMap(
                    Box::new(type_args[0].clone()),
                    Box::new(type_args[1].clone()),
                );
            }
            "print" => {
                if args.len() != 1 {
                    self.error("E0315", "print() expects exactly 1 argument", span);
                }
                for a in args {
                    let t = self.check_expr(a, None, ctx);
                    let ok = t.is_numeric()
                        || matches!(t, Type::Bool | Type::Char | Type::Str | Type::OwnedStr | Type::Ptr)
                        || matches!(&t, Type::Ref { inner, .. } if inner.is_numeric() || matches!(inner.as_ref(), Type::OwnedStr | Type::Bool | Type::Char));
                    if !ok {
                        self.error(
                            "E0301",
                            format!("print() does not support type '{}'", t),
                            a.span,
                        );
                    }
                }
                return Type::Void;
            }
            "print_int" => {
                if args.len() != 1 {
                    self.error("E0315", "print_int() expects 1 integer argument", span);
                } else {
                    let t = self.check_expr(&args[0], Some(&Type::I32), ctx);
                    if !t.is_integer() {
                        self.error(
                            "E0301",
                            format!("print_int() expects i32 or i64, found '{}'", t),
                            args[0].span,
                        );
                    }
                }
                return Type::Void;
            }
            "print_str" => {
                if args.len() != 1 {
                    self.error("E0315", "print_str() expects 1 string argument", span);
                } else {
                    let t = self.check_expr(&args[0], None, ctx);
                    let ok = matches!(t, Type::Str | Type::OwnedStr)
                        || matches!(&t, Type::Ref { inner, .. } if **inner == Type::OwnedStr);
                    if !ok {
                        self.error(
                            "E0301",
                            format!("print_str() expects str or String, found '{}'", t),
                            args[0].span,
                        );
                    }
                }
                return Type::Void;
            }
            "string_from" => {
                if args.len() != 1 {
                    self.error("E0315", "string_from() expects 1 argument of type 'str'", span);
                } else {
                    let t = self.check_expr(&args[0], Some(&Type::Str), ctx);
                    if t != Type::Str {
                        self.error(
                            "E0301",
                            format!("string_from() expects 'str', found '{}'", t),
                            args[0].span,
                        );
                    }
                }
                return Type::OwnedStr;
            }
            "string_concat" => {
                if args.len() != 2 {
                    self.error("E0315", "string_concat() expects 2 '&String' arguments", span);
                } else {
                    let ref_str = Type::Ref {
                        mutable: false,
                        inner: Box::new(Type::OwnedStr),
                    };
                    for a in args {
                        let t = self.check_expr(a, Some(&ref_str), ctx);
                        if !self.types_compatible(&ref_str, &t) {
                            self.report_arg_type_mismatch(
                                format!("string_concat() expects '&String', found '{}'", t),
                                a,
                                &ref_str,
                                &t,
                            );
                        }
                    }
                }
                return Type::OwnedStr;
            }
            "string_len" => {
                if args.len() != 1 {
                    self.error("E0315", "string_len() expects 1 '&String' argument", span);
                } else {
                    let ref_str = Type::Ref {
                        mutable: false,
                        inner: Box::new(Type::OwnedStr),
                    };
                    let t = self.check_expr(&args[0], Some(&ref_str), ctx);
                    if !self.types_compatible(&ref_str, &t) {
                        self.report_arg_type_mismatch(
                            format!("string_len() expects '&String', found '{}'", t),
                            &args[0],
                            &ref_str,
                            &t,
                        );
                    }
                }
                return Type::I64;
            }
            "str_byte_at" => {
                if args.len() != 2 {
                    self.error("E0315", "str_byte_at() expects 2 arguments (&String, i64)", span);
                } else {
                    let ref_str = Type::Ref {
                        mutable: false,
                        inner: Box::new(Type::OwnedStr),
                    };
                    let t0 = self.check_expr(&args[0], Some(&ref_str), ctx);
                    if !self.types_compatible(&ref_str, &t0) {
                        self.report_arg_type_mismatch(
                            format!("str_byte_at() expects '&String' as first argument, found '{}'", t0),
                            &args[0],
                            &ref_str,
                            &t0,
                        );
                    }
                    let t1 = self.check_expr(&args[1], Some(&Type::I64), ctx);
                    if !self.types_compatible(&Type::I64, &t1) {
                        self.error(
                            "E0301",
                            format!("str_byte_at() expects 'i64' index, found '{}'", t1),
                            args[1].span,
                        );
                    }
                }
                return Type::I32;
            }
            "str_utf8_len" => {
                if args.len() != 1 {
                    self.error("E0315", "str_utf8_len() expects 1 '&String' argument", span);
                } else {
                    let ref_str = Type::Ref {
                        mutable: false,
                        inner: Box::new(Type::OwnedStr),
                    };
                    let t = self.check_expr(&args[0], Some(&ref_str), ctx);
                    if !self.types_compatible(&ref_str, &t) {
                        self.report_arg_type_mismatch(
                            format!("str_utf8_len() expects '&String', found '{}'", t),
                            &args[0],
                            &ref_str,
                            &t,
                        );
                    }
                }
                return Type::I64;
            }
            "string_eq" => {
                if args.len() != 2 {
                    self.error("E0315", "string_eq() expects 2 '&String' arguments", span);
                } else {
                    let ref_str = Type::Ref {
                        mutable: false,
                        inner: Box::new(Type::OwnedStr),
                    };
                    for a in args {
                        let t = self.check_expr(a, Some(&ref_str), ctx);
                        if !self.types_compatible(&ref_str, &t) {
                            self.report_arg_type_mismatch(
                                format!("string_eq() expects '&String', found '{}'", t),
                                a,
                                &ref_str,
                                &t,
                            );
                        }
                    }
                }
                return Type::Bool;
            }
            "box_new" => {
                if args.len() != 1 {
                    self.error("E0315", "box_new() expects 1 argument", span);
                    return Type::Box(Box::new(Type::I32));
                }
                let inner = self.check_expr(&args[0], None, ctx);
                if inner == Type::Void {
                    self.error("E0301", "cannot box a void value", args[0].span);
                }
                return Type::Box(Box::new(inner));
            }
            "drop" => {
                if args.len() != 1 {
                    self.error("E0315", "drop() expects 1 argument", span);
                } else {
                    self.check_expr(&args[0], None, ctx);
                }
                return Type::Void;
            }
            "fs_read_raw" | "env_get_raw" | "str_trim" | "str_to_upper" | "str_to_lower" => {
                let ref_str = Type::Ref {
                    mutable: false,
                    inner: Box::new(Type::OwnedStr),
                };
                if args.len() != 1 {
                    self.error("E0315", format!("{}() expects 1 '&String' argument", callee), span);
                } else {
                    let t = self.check_expr(&args[0], Some(&ref_str), ctx);
                    if !self.types_compatible(&ref_str, &t) {
                        self.report_arg_type_mismatch(
                            format!("{}() expects '&String', found '{}'", callee, t),
                            &args[0],
                            &ref_str,
                            &t,
                        );
                    }
                }
                return Type::OwnedStr;
            }
            "fs_read_bytes_raw" => {
                let ref_str = Type::Ref {
                    mutable: false,
                    inner: Box::new(Type::OwnedStr),
                };
                if args.len() != 1 {
                    self.error("E0315", "fs_read_bytes_raw() expects 1 '&String' argument", span);
                } else {
                    let t = self.check_expr(&args[0], Some(&ref_str), ctx);
                    if !self.types_compatible(&ref_str, &t) {
                        self.report_arg_type_mismatch(
                            format!("fs_read_bytes_raw() expects '&String', found '{}'", t),
                            &args[0],
                            &ref_str,
                            &t,
                        );
                    }
                }
                return Type::Vec(Box::new(Type::U8));
            }
            "fs_write_bytes_raw" => {
                let ref_str = Type::Ref {
                    mutable: false,
                    inner: Box::new(Type::OwnedStr),
                };
                let ref_bytes = Type::Ref {
                    mutable: false,
                    inner: Box::new(Type::Vec(Box::new(Type::U8))),
                };
                if args.len() != 2 {
                    self.error("E0315", "fs_write_bytes_raw() expects 2 arguments (&String, &Vec<u8>)", span);
                } else {
                    let t0 = self.check_expr(&args[0], Some(&ref_str), ctx);
                    if !self.types_compatible(&ref_str, &t0) {
                        self.report_arg_type_mismatch(
                            format!("fs_write_bytes_raw() arg 1 expects '&String', found '{}'", t0),
                            &args[0],
                            &ref_str,
                            &t0,
                        );
                    }
                    let t1 = self.check_expr(&args[1], Some(&ref_bytes), ctx);
                    if !self.types_compatible(&ref_bytes, &t1) {
                        self.report_arg_type_mismatch(
                            format!("fs_write_bytes_raw() arg 2 expects '&Vec<u8>', found '{}'", t1),
                            &args[1],
                            &ref_bytes,
                            &t1,
                        );
                    }
                }
                return Type::Bool;
            }
            "fs_read_dir_raw" => {
                let ref_str = Type::Ref {
                    mutable: false,
                    inner: Box::new(Type::OwnedStr),
                };
                if args.len() != 1 {
                    self.error("E0315", "fs_read_dir_raw() expects 1 '&String' argument", span);
                } else {
                    let t = self.check_expr(&args[0], Some(&ref_str), ctx);
                    if !self.types_compatible(&ref_str, &t) {
                        self.report_arg_type_mismatch(
                            format!("fs_read_dir_raw() expects '&String', found '{}'", t),
                            &args[0],
                            &ref_str,
                            &t,
                        );
                    }
                }
                return Type::Vec(Box::new(Type::OwnedStr));
            }
            "fs_file_size_raw" => {
                let ref_str = Type::Ref {
                    mutable: false,
                    inner: Box::new(Type::OwnedStr),
                };
                if args.len() != 1 {
                    self.error("E0315", "fs_file_size_raw() expects 1 '&String' argument", span);
                } else {
                    let t = self.check_expr(&args[0], Some(&ref_str), ctx);
                    if !self.types_compatible(&ref_str, &t) {
                        self.report_arg_type_mismatch(
                            format!("fs_file_size_raw() expects '&String', found '{}'", t),
                            &args[0],
                            &ref_str,
                            &t,
                        );
                    }
                }
                return Type::I64;
            }
            "crypto_random_bytes_raw" => {
                if args.len() != 1 {
                    self.error("E0315", "crypto_random_bytes_raw() expects 1 'i64' argument", span);
                } else {
                    let t = self.check_expr(&args[0], Some(&Type::I64), ctx);
                    if !t.is_integer() {
                        self.error(
                            "E0301",
                            format!("crypto_random_bytes_raw() expects integer, found '{}'", t),
                            args[0].span,
                        );
                    }
                }
                return Type::Vec(Box::new(Type::U8));
            }
            "fs_exists"
            | "fs_remove"
            | "fs_create_dir_raw"
            | "fs_remove_dir_raw"
            | "fs_is_dir_raw"
            | "fs_is_file_raw"
            | "env_has" => {
                let ref_str = Type::Ref {
                    mutable: false,
                    inner: Box::new(Type::OwnedStr),
                };
                if args.len() != 1 {
                    self.error("E0315", format!("{}() expects 1 '&String' argument", callee), span);
                } else {
                    let t = self.check_expr(&args[0], Some(&ref_str), ctx);
                    if !self.types_compatible(&ref_str, &t) {
                        self.report_arg_type_mismatch(
                            format!("{}() expects '&String', found '{}'", callee, t),
                            &args[0],
                            &ref_str,
                            &t,
                        );
                    }
                }
                return Type::Bool;
            }
            "str_find" => {
                let ref_str = Type::Ref {
                    mutable: false,
                    inner: Box::new(Type::OwnedStr),
                };
                if args.len() != 2 {
                    self.error("E0315", "str_find() expects 2 '&String' arguments", span);
                } else {
                    for a in args {
                        let t = self.check_expr(a, Some(&ref_str), ctx);
                        if !self.types_compatible(&ref_str, &t) {
                            self.report_arg_type_mismatch(
                                format!("str_find() expects '&String', found '{}'", t),
                                a,
                                &ref_str,
                                &t,
                            );
                        }
                    }
                }
                return Type::I64;
            }
            "fs_write_raw"
            | "fs_append_raw"
            | "fs_rename_raw"
            | "str_contains"
            | "str_starts_with"
            | "str_ends_with" => {
                let ref_str = Type::Ref {
                    mutable: false,
                    inner: Box::new(Type::OwnedStr),
                };
                if args.len() != 2 {
                    self.error("E0315", format!("{}() expects 2 '&String' arguments", callee), span);
                } else {
                    for a in args {
                        let t = self.check_expr(a, Some(&ref_str), ctx);
                        if !self.types_compatible(&ref_str, &t) {
                            self.report_arg_type_mismatch(
                                format!("{}() expects '&String', found '{}'", callee, t),
                                a,
                                &ref_str,
                                &t,
                            );
                        }
                    }
                }
                return Type::Bool;
            }
            "io_eprint" => {
                let ref_str = Type::Ref {
                    mutable: false,
                    inner: Box::new(Type::OwnedStr),
                };
                if args.len() != 1 {
                    self.error("E0315", "io_eprint() expects 1 '&String' argument", span);
                } else {
                    let t = self.check_expr(&args[0], Some(&ref_str), ctx);
                    if !self.types_compatible(&ref_str, &t) {
                        self.report_arg_type_mismatch(
                            format!("io_eprint() expects '&String', found '{}'", t),
                            &args[0],
                            &ref_str,
                            &t,
                        );
                    }
                }
                return Type::Void;
            }
            "io_last_ok" => {
                if !args.is_empty() {
                    self.error("E0315", "io_last_ok() expects 0 arguments", span);
                }
                return Type::Bool;
            }
            "io_last_errno" => {
                if !args.is_empty() {
                    self.error("E0315", "io_last_errno() expects 0 arguments", span);
                }
                return Type::I32;
            }
            "io_read_line" => {
                if !args.is_empty() {
                    self.error("E0315", "io_read_line() expects 0 arguments", span);
                }
                return Type::OwnedStr;
            }
            "time_now_ms" => {
                if !args.is_empty() {
                    self.error("E0315", "time_now_ms() expects 0 arguments", span);
                }
                return Type::I64;
            }
            "time_monotonic_ms" => {
                if !args.is_empty() {
                    self.error("E0315", "time_monotonic_ms() expects 0 arguments", span);
                }
                return Type::I64;
            }
            "time_sleep_ms" => {
                if args.len() != 1 {
                    self.error("E0315", "time_sleep_ms() expects 1 'i64' argument", span);
                } else {
                    let t = self.check_expr(&args[0], Some(&Type::I64), ctx);
                    if !t.is_integer() {
                        self.error(
                            "E0301",
                            format!("time_sleep_ms() expects integer, found '{}'", t),
                            args[0].span,
                        );
                    }
                }
                return Type::Void;
            }
            "actor_cancel" => {
                if args.len() != 1 {
                    self.error("E0315", "actor_cancel() expects 1 actor argument", span);
                } else {
                    let t = self.check_expr(&args[0], None, ctx);
                    if !matches!(t, Type::ActorRef(_)) {
                        self.error(
                            "E0301",
                            format!("actor_cancel() expects an actor reference, found '{}'", t),
                            args[0].span,
                        );
                    }
                }
                return Type::Void;
            }
            "actor_is_cancelled" => {
                if args.len() != 1 {
                    self.error(
                        "E0315",
                        "actor_is_cancelled() expects 1 actor argument",
                        span,
                    );
                } else {
                    let t = self.check_expr(&args[0], None, ctx);
                    if !matches!(t, Type::ActorRef(_)) {
                        self.error(
                            "E0301",
                            format!(
                                "actor_is_cancelled() expects an actor reference, found '{}'",
                                t
                            ),
                            args[0].span,
                        );
                    }
                }
                return Type::Bool;
            }
            "actor_terminate" => {
                if args.len() != 1 {
                    self.error("E0315", "actor_terminate() expects 1 actor argument", span);
                } else {
                    let t = self.check_expr(&args[0], None, ctx);
                    if !matches!(t, Type::ActorRef(_)) {
                        self.error(
                            "E0301",
                            format!(
                                "actor_terminate() expects an actor reference, found '{}'",
                                t
                            ),
                            args[0].span,
                        );
                    }
                }
                return Type::Void;
            }
            "actor_is_terminated" => {
                if args.len() != 1 {
                    self.error(
                        "E0315",
                        "actor_is_terminated() expects 1 actor argument",
                        span,
                    );
                } else {
                    let t = self.check_expr(&args[0], None, ctx);
                    if !matches!(t, Type::ActorRef(_)) {
                        self.error(
                            "E0301",
                            format!(
                                "actor_is_terminated() expects an actor reference, found '{}'",
                                t
                            ),
                            args[0].span,
                        );
                    }
                }
                return Type::Bool;
            }
            "actor_send_timeout" | "actor_call_timeout" => {
                if args.len() != 2 {
                    self.error(
                        "E0315",
                        format!("{}() expects 2 arguments (actor, timeout_ms)", callee),
                        span,
                    );
                } else {
                    let actor_ty = self.check_expr(&args[0], None, ctx);
                    if !matches!(actor_ty, Type::ActorRef(_)) {
                        self.error(
                            "E0301",
                            format!(
                                "{}() expects an actor reference as first argument, found '{}'",
                                callee, actor_ty
                            ),
                            args[0].span,
                        );
                    }
                    let timeout_ty = self.check_expr(&args[1], Some(&Type::I64), ctx);
                    if !timeout_ty.is_integer() {
                        self.error(
                            "E0301",
                            format!(
                                "{}() expects integer timeout_ms as second argument, found '{}'",
                                callee, timeout_ty
                            ),
                            args[1].span,
                        );
                    }
                }
                return Type::Bool;
            }
            "int_to_string" => {
                if args.len() != 1 {
                    self.error("E0315", "int_to_string() expects 1 integer argument", span);
                } else {
                    let t = self.check_expr(&args[0], Some(&Type::I64), ctx);
                    if !t.is_integer() {
                        self.error(
                            "E0301",
                            format!("int_to_string() expects i32 or i64, found '{}'", t),
                            args[0].span,
                        );
                    }
                }
                return Type::OwnedStr;
            }
            "float_to_string" => {
                if args.len() != 1 {
                    self.error("E0315", "float_to_string() expects 1 'f64' argument", span);
                } else {
                    let t = self.check_expr(&args[0], Some(&Type::F64), ctx);
                    if t != Type::F64 {
                        self.error(
                            "E0301",
                            format!("float_to_string() expects 'f64', found '{}'", t),
                            args[0].span,
                        );
                    }
                }
                return Type::OwnedStr;
            }
            "str_parse_f64" => {
                let ref_str = Type::Ref {
                    mutable: false,
                    inner: Box::new(Type::OwnedStr),
                };
                if args.len() != 1 {
                    self.error("E0315", "str_parse_f64() expects 1 '&String' argument", span);
                } else {
                    let t = self.check_expr(&args[0], Some(&ref_str), ctx);
                    if !self.types_compatible(&ref_str, &t) {
                        self.report_arg_type_mismatch(
                            format!("str_parse_f64() expects '&String', found '{}'", t),
                            &args[0],
                            &ref_str,
                            &t,
                        );
                    }
                }
                return Type::F64;
            }
            "ui_get_state" | "ui_get_textfield" => {
                if args.len() != 1 {
                    self.error(
                        "E0315",
                        format!("{}() expects 1 'i32' argument", callee),
                        span,
                    );
                } else {
                    let t = self.check_expr(&args[0], Some(&Type::I32), ctx);
                    if !t.is_integer() {
                        self.error(
                            "E0301",
                            format!("{}() expects 'i32', found '{}'", callee, t),
                            args[0].span,
                        );
                    }
                }
                return Type::OwnedStr;
            }
            "ui_set_state" | "ui_set_textfield" => {
                if args.len() != 2 {
                    self.error(
                        "E0315",
                        format!("{}() expects 2 arguments (i32, str | String | &String)", callee),
                        span,
                    );
                } else {
                    let t0 = self.check_expr(&args[0], Some(&Type::I32), ctx);
                    if !t0.is_integer() {
                        self.error(
                            "E0301",
                            format!("{}() arg 1 expects 'i32', found '{}'", callee, t0),
                            args[0].span,
                        );
                    }
                    let t1 = self.check_expr(&args[1], None, ctx);
                    let ok = matches!(t1, Type::Str | Type::OwnedStr)
                        || matches!(&t1, Type::Ref { inner, .. } if **inner == Type::OwnedStr);
                    if !ok {
                        self.error(
                            "E0301",
                            format!(
                                "{}() arg 2 expects str, String, or &String, found '{}'",
                                callee, t1
                            ),
                            args[1].span,
                        );
                    }
                }
                return Type::Void;
            }
            "ui_set_textfield_readonly" => {
                if args.len() != 2 {
                    self.error(
                        "E0315",
                        "ui_set_textfield_readonly() expects 2 arguments (i32, bool)",
                        span,
                    );
                } else {
                    let t0 = self.check_expr(&args[0], Some(&Type::I32), ctx);
                    if !t0.is_integer() {
                        self.error(
                            "E0301",
                            format!(
                                "ui_set_textfield_readonly() arg 1 expects 'i32', found '{}'",
                                t0
                            ),
                            args[0].span,
                        );
                    }
                    let t1 = self.check_expr(&args[1], Some(&Type::Bool), ctx);
                    if t1 != Type::Bool {
                        self.error(
                            "E0301",
                            format!(
                                "ui_set_textfield_readonly() arg 2 expects 'bool', found '{}'",
                                t1
                            ),
                            args[1].span,
                        );
                    }
                }
                return Type::Void;
            }
            "ui_on_change" => {
                let expected_cb = Type::Function {
                    params: Vec::new(),
                    ret: Box::new(Type::Void),
                };
                if args.len() != 1 {
                    self.error(
                        "E0315",
                        "ui_on_change() expects 1 argument (fn() -> void)",
                        span,
                    );
                } else {
                    let t0 = self.check_expr(&args[0], Some(&expected_cb), ctx);
                    if t0 != expected_cb {
                        self.error(
                            "E0301",
                            format!(
                                "ui_on_change() expects 'fn() -> void', found '{}'",
                                t0
                            ),
                            args[0].span,
                        );
                    } else if !self.info.fn_value_idents.contains_key(&args[0].id) {
                        self.error(
                            "E0301",
                            "ui_on_change() requires a top-level zero-arg 'fn() -> void' function",
                            args[0].span,
                        );
                    }
                }
                return Type::Void;
            }
            "str_replace" => {
                let ref_str = Type::Ref {
                    mutable: false,
                    inner: Box::new(Type::OwnedStr),
                };
                if args.len() != 3 {
                    self.error("E0315", "str_replace() expects 3 '&String' arguments", span);
                } else {
                    for (i, a) in args.iter().enumerate() {
                        let t = self.check_expr(a, Some(&ref_str), ctx);
                        if !self.types_compatible(&ref_str, &t) {
                            self.report_arg_type_mismatch(
                                format!("str_replace() arg {} expects '&String', found '{}'", i + 1, t),
                                a,
                                &ref_str,
                                &t,
                            );
                        }
                    }
                }
                return Type::OwnedStr;
            }
            "str_slice" => {
                let ref_str = Type::Ref {
                    mutable: false,
                    inner: Box::new(Type::OwnedStr),
                };
                if args.len() != 3 {
                    self.error("E0315", "str_slice() expects 3 arguments (&String, i64, i64)", span);
                } else {
                    let t0 = self.check_expr(&args[0], Some(&ref_str), ctx);
                    if !self.types_compatible(&ref_str, &t0) {
                        self.report_arg_type_mismatch(
                            format!("str_slice() arg 1 expects '&String', found '{}'", t0),
                            &args[0],
                            &ref_str,
                            &t0,
                        );
                    }
                    let t1 = self.check_expr(&args[1], Some(&Type::I64), ctx);
                    if !t1.is_integer() {
                        self.error("E0301", format!("str_slice() arg 2 expects integer, found '{}'", t1), args[1].span);
                    }
                    let t2 = self.check_expr(&args[2], Some(&Type::I64), ctx);
                    if !t2.is_integer() {
                        self.error("E0301", format!("str_slice() arg 3 expects integer, found '{}'", t2), args[2].span);
                    }
                }
                return Type::OwnedStr;
            }
            "str_parse_i64" => {
                let ref_str = Type::Ref {
                    mutable: false,
                    inner: Box::new(Type::OwnedStr),
                };
                if args.len() != 1 {
                    self.error("E0315", "str_parse_i64() expects 1 '&String' argument", span);
                } else {
                    let t = self.check_expr(&args[0], Some(&ref_str), ctx);
                    if !self.types_compatible(&ref_str, &t) {
                        self.report_arg_type_mismatch(
                            format!("str_parse_i64() expects '&String', found '{}'", t),
                            &args[0],
                            &ref_str,
                            &t,
                        );
                    }
                }
                return Type::I64;
            }
            "str_split" => {
                let ref_str = Type::Ref {
                    mutable: false,
                    inner: Box::new(Type::OwnedStr),
                };
                if args.len() != 2 {
                    self.error("E0315", "str_split() expects 2 '&String' arguments", span);
                } else {
                    for a in args {
                        let t = self.check_expr(a, Some(&ref_str), ctx);
                        if !self.types_compatible(&ref_str, &t) {
                            self.report_arg_type_mismatch(
                                format!("str_split() expects '&String', found '{}'", t),
                                a,
                                &ref_str,
                                &t,
                            );
                        }
                    }
                }
                return Type::Vec(Box::new(Type::OwnedStr));
            }
            "env_args" => {
                if !args.is_empty() {
                    self.error("E0315", "env_args() expects 0 arguments", span);
                }
                return Type::Vec(Box::new(Type::OwnedStr));
            }
            "proc_exec" => {
                let ref_str = Type::Ref {
                    mutable: false,
                    inner: Box::new(Type::OwnedStr),
                };
                if args.len() != 1 {
                    self.error("E0315", "proc_exec() expects 1 '&String' argument", span);
                } else {
                    let t = self.check_expr(&args[0], Some(&ref_str), ctx);
                    if !self.types_compatible(&ref_str, &t) {
                        self.report_arg_type_mismatch(
                            format!("proc_exec() expects '&String', found '{}'", t),
                            &args[0],
                            &ref_str,
                            &t,
                        );
                    }
                }
                return Type::I32;
            }
            "proc_exit" => {
                if args.len() != 1 {
                    self.error("E0315", "proc_exit() expects 1 'i32' argument", span);
                } else {
                    let t = self.check_expr(&args[0], Some(&Type::I32), ctx);
                    if !t.is_integer() {
                        self.error("E0301", format!("proc_exit() expects integer, found '{}'", t), args[0].span);
                    }
                }
                return Type::Void;
            }
            "net_tcp_listen" | "net_tcp_connect" | "net_udp_bind" => {
                let ref_str = Type::Ref {
                    mutable: false,
                    inner: Box::new(Type::OwnedStr),
                };
                if args.len() != 2 {
                    self.error("E0315", format!("{}() expects 2 arguments (&String, i32)", callee), span);
                } else {
                    let t0 = self.check_expr(&args[0], Some(&ref_str), ctx);
                    if !self.types_compatible(&ref_str, &t0) {
                        self.report_arg_type_mismatch(
                            format!("{}() arg 1 expects '&String', found '{}'", callee, t0),
                            &args[0],
                            &ref_str,
                            &t0,
                        );
                    }
                    let t1 = self.check_expr(&args[1], Some(&Type::I32), ctx);
                    if !t1.is_integer() {
                        self.error("E0301", format!("{}() arg 2 expects integer port, found '{}'", callee, t1), args[1].span);
                    }
                }
                return Type::I64;
            }
            "net_tcp_local_port" => {
                if args.len() != 1 {
                    self.error("E0315", "net_tcp_local_port() expects 1 'i64' fd argument", span);
                } else {
                    let t = self.check_expr(&args[0], Some(&Type::I64), ctx);
                    if !t.is_integer() {
                        self.error("E0301", format!("net_tcp_local_port() expects i64, found '{}'", t), args[0].span);
                    }
                }
                return Type::I32;
            }
            "net_tcp_accept" => {
                if args.len() != 1 {
                    self.error("E0315", "net_tcp_accept() expects 1 'i64' fd argument", span);
                } else {
                    let t = self.check_expr(&args[0], Some(&Type::I64), ctx);
                    if !t.is_integer() {
                        self.error("E0301", format!("net_tcp_accept() expects i64, found '{}'", t), args[0].span);
                    }
                }
                return Type::I64;
            }
            "net_tcp_write" => {
                let ref_str = Type::Ref {
                    mutable: false,
                    inner: Box::new(Type::OwnedStr),
                };
                if args.len() != 2 {
                    self.error("E0315", "net_tcp_write() expects 2 arguments (i64, &String)", span);
                } else {
                    let t0 = self.check_expr(&args[0], Some(&Type::I64), ctx);
                    if !t0.is_integer() {
                        self.error("E0301", format!("net_tcp_write() arg 1 expects i64, found '{}'", t0), args[0].span);
                    }
                    let t1 = self.check_expr(&args[1], Some(&ref_str), ctx);
                    if !self.types_compatible(&ref_str, &t1) {
                        self.report_arg_type_mismatch(
                            format!("net_tcp_write() arg 2 expects '&String', found '{}'", t1),
                            &args[1],
                            &ref_str,
                            &t1,
                        );
                    }
                }
                return Type::I64;
            }
            "net_tcp_read" => {
                if args.len() != 2 {
                    self.error("E0315", "net_tcp_read() expects 2 arguments (i64, i64)", span);
                } else {
                    let t0 = self.check_expr(&args[0], Some(&Type::I64), ctx);
                    if !t0.is_integer() {
                        self.error("E0301", format!("net_tcp_read() arg 1 expects i64, found '{}'", t0), args[0].span);
                    }
                    let t1 = self.check_expr(&args[1], Some(&Type::I64), ctx);
                    if !t1.is_integer() {
                        self.error("E0301", format!("net_tcp_read() arg 2 expects i64, found '{}'", t1), args[1].span);
                    }
                }
                return Type::OwnedStr;
            }
            "net_tcp_close" => {
                if args.len() != 1 {
                    self.error("E0315", "net_tcp_close() expects 1 'i64' fd argument", span);
                } else {
                    let t = self.check_expr(&args[0], Some(&Type::I64), ctx);
                    if !t.is_integer() {
                        self.error("E0301", format!("net_tcp_close() expects i64, found '{}'", t), args[0].span);
                    }
                }
                return Type::Void;
            }
            "net_tcp_set_timeout_ms" => {
                if args.len() != 2 {
                    self.error("E0315", "net_tcp_set_timeout_ms() expects 2 arguments (i64, i32)", span);
                } else {
                    let t0 = self.check_expr(&args[0], Some(&Type::I64), ctx);
                    if !t0.is_integer() {
                        self.error(
                            "E0301",
                            format!("net_tcp_set_timeout_ms() arg 1 expects i64, found '{}'", t0),
                            args[0].span,
                        );
                    }
                    let t1 = self.check_expr(&args[1], Some(&Type::I32), ctx);
                    if !t1.is_integer() {
                        self.error(
                            "E0301",
                            format!("net_tcp_set_timeout_ms() arg 2 expects i32, found '{}'", t1),
                            args[1].span,
                        );
                    }
                }
                return Type::Bool;
            }
            "net_dns_resolve" => {
                let ref_str = Type::Ref {
                    mutable: false,
                    inner: Box::new(Type::OwnedStr),
                };
                if args.len() != 1 {
                    self.error("E0315", "net_dns_resolve() expects 1 '&String' argument", span);
                } else {
                    let t = self.check_expr(&args[0], Some(&ref_str), ctx);
                    if !self.types_compatible(&ref_str, &t) {
                        self.report_arg_type_mismatch(
                            format!("net_dns_resolve() expects '&String', found '{}'", t),
                            &args[0],
                            &ref_str,
                            &t,
                        );
                    }
                }
                return Type::Vec(Box::new(Type::OwnedStr));
            }
            "net_udp_send_to" => {
                let ref_str = Type::Ref {
                    mutable: false,
                    inner: Box::new(Type::OwnedStr),
                };
                if args.len() != 4 {
                    self.error(
                        "E0315",
                        "net_udp_send_to() expects 4 arguments (i64, &String, i32, &String)",
                        span,
                    );
                } else {
                    let t0 = self.check_expr(&args[0], Some(&Type::I64), ctx);
                    if !t0.is_integer() {
                        self.error(
                            "E0301",
                            format!("net_udp_send_to() arg 1 expects i64, found '{}'", t0),
                            args[0].span,
                        );
                    }
                    let t1 = self.check_expr(&args[1], Some(&ref_str), ctx);
                    if !self.types_compatible(&ref_str, &t1) {
                        self.report_arg_type_mismatch(
                            format!("net_udp_send_to() arg 2 expects '&String', found '{}'", t1),
                            &args[1],
                            &ref_str,
                            &t1,
                        );
                    }
                    let t2 = self.check_expr(&args[2], Some(&Type::I32), ctx);
                    if !t2.is_integer() {
                        self.error(
                            "E0301",
                            format!("net_udp_send_to() arg 3 expects i32, found '{}'", t2),
                            args[2].span,
                        );
                    }
                    let t3 = self.check_expr(&args[3], Some(&ref_str), ctx);
                    if !self.types_compatible(&ref_str, &t3) {
                        self.report_arg_type_mismatch(
                            format!("net_udp_send_to() arg 4 expects '&String', found '{}'", t3),
                            &args[3],
                            &ref_str,
                            &t3,
                        );
                    }
                }
                return Type::I64;
            }
            "net_udp_recv_from" => {
                if args.len() != 2 {
                    self.error("E0315", "net_udp_recv_from() expects 2 arguments (i64, i64)", span);
                } else {
                    let t0 = self.check_expr(&args[0], Some(&Type::I64), ctx);
                    if !t0.is_integer() {
                        self.error(
                            "E0301",
                            format!("net_udp_recv_from() arg 1 expects i64, found '{}'", t0),
                            args[0].span,
                        );
                    }
                    let t1 = self.check_expr(&args[1], Some(&Type::I64), ctx);
                    if !t1.is_integer() {
                        self.error(
                            "E0301",
                            format!("net_udp_recv_from() arg 2 expects i64, found '{}'", t1),
                            args[1].span,
                        );
                    }
                }
                return Type::OwnedStr;
            }
            "sync_mutex_new" | "sync_rwlock_new" => {
                if !args.is_empty() {
                    self.error("E0315", format!("{}() expects 0 arguments", callee), span);
                }
                return Type::I64;
            }
            "sync_chan_i64_new" | "sync_chan_str_new" | "sync_atomic_i64_new"
            | "sync_chan_i64_recv" | "sync_chan_i64_try_recv"
            | "sync_chan_i64_len" | "sync_chan_str_len" | "sync_atomic_i64_load" => {
                if args.len() != 1 {
                    self.error(
                        "E0315",
                        format!("{}() expects 1 'i64' argument", callee),
                        span,
                    );
                } else {
                    let t = self.check_expr(&args[0], Some(&Type::I64), ctx);
                    if !t.is_integer() {
                        self.error(
                            "E0301",
                            format!("{}() expects i64, found '{}'", callee, t),
                            args[0].span,
                        );
                    }
                }
                return Type::I64;
            }
            "sync_mutex_lock"
            | "sync_mutex_unlock"
            | "sync_mutex_destroy"
            | "sync_rwlock_read_lock"
            | "sync_rwlock_read_unlock"
            | "sync_rwlock_write_lock"
            | "sync_rwlock_write_unlock"
            | "sync_rwlock_destroy"
            | "sync_chan_i64_close"
            | "sync_chan_i64_destroy"
            | "sync_chan_str_close"
            | "sync_chan_str_destroy"
            | "sync_atomic_i64_destroy" => {
                if args.len() != 1 {
                    self.error(
                        "E0315",
                        format!("{}() expects 1 'i64' argument", callee),
                        span,
                    );
                } else {
                    let t = self.check_expr(&args[0], Some(&Type::I64), ctx);
                    if !t.is_integer() {
                        self.error(
                            "E0301",
                            format!("{}() expects i64, found '{}'", callee, t),
                            args[0].span,
                        );
                    }
                }
                return Type::Void;
            }
            "sync_mutex_try_lock"
            | "sync_rwlock_try_read_lock"
            | "sync_rwlock_try_write_lock"
            | "sync_chan_i64_is_closed"
            | "sync_chan_str_is_closed" => {
                if args.len() != 1 {
                    self.error(
                        "E0315",
                        format!("{}() expects 1 'i64' argument", callee),
                        span,
                    );
                } else {
                    let t = self.check_expr(&args[0], Some(&Type::I64), ctx);
                    if !t.is_integer() {
                        self.error(
                            "E0301",
                            format!("{}() expects i64, found '{}'", callee, t),
                            args[0].span,
                        );
                    }
                }
                return Type::Bool;
            }
            "sync_chan_str_recv" | "sync_chan_str_try_recv" => {
                if args.len() != 1 {
                    self.error(
                        "E0315",
                        format!("{}() expects 1 'i64' argument", callee),
                        span,
                    );
                } else {
                    let t = self.check_expr(&args[0], Some(&Type::I64), ctx);
                    if !t.is_integer() {
                        self.error(
                            "E0301",
                            format!("{}() expects i64, found '{}'", callee, t),
                            args[0].span,
                        );
                    }
                }
                return Type::OwnedStr;
            }
            "sync_chan_i64_send" | "sync_chan_i64_try_send" => {
                if args.len() != 2 {
                    self.error(
                        "E0315",
                        format!("{}() expects 2 arguments (i64, i64)", callee),
                        span,
                    );
                } else {
                    let t0 = self.check_expr(&args[0], Some(&Type::I64), ctx);
                    if !t0.is_integer() {
                        self.error(
                            "E0301",
                            format!("{}() arg 1 expects i64, found '{}'", callee, t0),
                            args[0].span,
                        );
                    }
                    let t1 = self.check_expr(&args[1], Some(&Type::I64), ctx);
                    if !t1.is_integer() {
                        self.error(
                            "E0301",
                            format!("{}() arg 2 expects i64, found '{}'", callee, t1),
                            args[1].span,
                        );
                    }
                }
                return Type::Bool;
            }
            "sync_atomic_i64_store" => {
                if args.len() != 2 {
                    self.error(
                        "E0315",
                        "sync_atomic_i64_store() expects 2 arguments (i64, i64)",
                        span,
                    );
                } else {
                    let t0 = self.check_expr(&args[0], Some(&Type::I64), ctx);
                    if !t0.is_integer() {
                        self.error(
                            "E0301",
                            format!("sync_atomic_i64_store() arg 1 expects i64, found '{}'", t0),
                            args[0].span,
                        );
                    }
                    let t1 = self.check_expr(&args[1], Some(&Type::I64), ctx);
                    if !t1.is_integer() {
                        self.error(
                            "E0301",
                            format!("sync_atomic_i64_store() arg 2 expects i64, found '{}'", t1),
                            args[1].span,
                        );
                    }
                }
                return Type::Void;
            }
            "sync_atomic_i64_fetch_add" => {
                if args.len() != 2 {
                    self.error(
                        "E0315",
                        "sync_atomic_i64_fetch_add() expects 2 arguments (i64, i64)",
                        span,
                    );
                } else {
                    let t0 = self.check_expr(&args[0], Some(&Type::I64), ctx);
                    if !t0.is_integer() {
                        self.error(
                            "E0301",
                            format!(
                                "sync_atomic_i64_fetch_add() arg 1 expects i64, found '{}'",
                                t0
                            ),
                            args[0].span,
                        );
                    }
                    let t1 = self.check_expr(&args[1], Some(&Type::I64), ctx);
                    if !t1.is_integer() {
                        self.error(
                            "E0301",
                            format!(
                                "sync_atomic_i64_fetch_add() arg 2 expects i64, found '{}'",
                                t1
                            ),
                            args[1].span,
                        );
                    }
                }
                return Type::I64;
            }
            "sync_atomic_i64_compare_exchange" => {
                if args.len() != 3 {
                    self.error(
                        "E0315",
                        "sync_atomic_i64_compare_exchange() expects 3 arguments (i64, i64, i64)",
                        span,
                    );
                } else {
                    for (idx, arg) in args.iter().enumerate() {
                        let t = self.check_expr(arg, Some(&Type::I64), ctx);
                        if !t.is_integer() {
                            self.error(
                                "E0301",
                                format!(
                                    "sync_atomic_i64_compare_exchange() arg {} expects i64, found '{}'",
                                    idx + 1,
                                    t
                                ),
                                arg.span,
                            );
                        }
                    }
                }
                return Type::Bool;
            }
            "sync_chan_str_send" | "sync_chan_str_try_send" => {
                let ref_str = Type::Ref {
                    mutable: false,
                    inner: Box::new(Type::OwnedStr),
                };
                if args.len() != 2 {
                    self.error(
                        "E0315",
                        format!("{}() expects 2 arguments (i64, &String)", callee),
                        span,
                    );
                } else {
                    let t0 = self.check_expr(&args[0], Some(&Type::I64), ctx);
                    if !t0.is_integer() {
                        self.error(
                            "E0301",
                            format!("{}() arg 1 expects i64, found '{}'", callee, t0),
                            args[0].span,
                        );
                    }
                    let t1 = self.check_expr(&args[1], Some(&ref_str), ctx);
                    if !self.types_compatible(&ref_str, &t1) {
                        self.report_arg_type_mismatch(
                            format!("{}() arg 2 expects '&String', found '{}'", callee, t1),
                            &args[1],
                            &ref_str,
                            &t1,
                        );
                    }
                }
                return Type::Bool;
            }
            _ => {}
        }

        // User-defined or extern function
        let sig = match self.info.functions.get(callee).cloned() {
            Some(s) => s,
            None => {
                if let Some(binding) = self.lookup_local(callee).cloned() {
                    self.error(
                        "E0301",
                        format!(
                            "cannot call local variable '{}' of non-function type '{}'",
                            callee, binding.ty
                        ),
                        span,
                    );
                } else {
                    self.error("E0316", format!("undefined function '{}'", callee), span);
                }
                for a in args {
                    self.check_expr(a, None, ctx);
                }
                return Type::I32;
            }
        };

        self.check_visibility(callee, sig.is_pub, sig.module_id, ctx.current_module_id, span);

        if sig.is_extern && ctx.unsafe_depth == 0 {
            self.error(
                "E0310",
                format!(
                    "call to extern function '{}' requires an 'unsafe {{ ... }}' block",
                    callee
                ),
                span,
            );
        }

        if sig.is_variadic {
            if args.len() < sig.params.len() {
                self.error(
                    "E0315",
                    format!(
                        "function '{}' expects at least {} arguments, found {}",
                        callee,
                        sig.params.len(),
                        args.len()
                    ),
                    span,
                );
            }
        } else if args.len() != sig.params.len() {
            self.error(
                "E0315",
                format!(
                    "function '{}' expects {} arguments, found {}",
                    callee,
                    sig.params.len(),
                    args.len()
                ),
                span,
            );
        }

        for (i, arg) in args.iter().enumerate() {
            let expected = sig.params.get(i);
            let actual = self.check_expr(arg, expected, ctx);
            if let Some(exp) = expected {
                let compat = self.types_compatible(exp, &actual)
                    || (sig.is_extern && *exp == Type::Ptr && actual == Type::Str);
                if !compat {
                    self.report_arg_type_mismatch(
                        format!(
                            "argument {} to '{}' has type {}, expected {}",
                            i + 1,
                            callee,
                            actual,
                            exp
                        ),
                        arg,
                        exp,
                        &actual,
                    );
                } else {
                    self.record_dyn_coercion(arg.id, exp, &actual);
                }
            }
        }

        sig.return_type
    }

    fn check_method_call(
        &mut self,
        node_id: NodeId,
        receiver: &Expression,
        method: &str,
        args: &[Expression],
        span: Span,
        ctx: &mut FnContext,
    ) -> Type {
        let recv_ty = self.check_expr(receiver, None, ctx);

        // Built-in `.clone()`
        if method == "clone" {
            if !args.is_empty() {
                self.error("E0315", "clone() takes 0 arguments", span);
            }
            let cloned_ty = match &recv_ty {
                Type::Ref { inner, .. } => (**inner).clone(),
                other => other.clone(),
            };
            if matches!(cloned_ty, Type::Future(_)) {
                self.error(
                    "E0323",
                    format!("cannot clone '{}' (futures are move-only handles)", cloned_ty),
                    span,
                );
            }
            self.info.method_resolutions.insert(
                node_id,
                ResolvedMethod::Clone {
                    inner_type: cloned_ty.clone(),
                },
            );
            return cloned_ty;
        }

        // Built-in Vec<T> and HashMap<K, V> methods
        let unref_recv = match &recv_ty {
            Type::Ref { inner, .. } | Type::Box(inner) => inner.as_ref().clone(),
            other => other.clone(),
        };
        if let Type::Vec(elem_ty) = unref_recv {
            let elem = *elem_ty;
            let (is_mut, ret_ty) = match method {
                "push" => {
                    if args.len() != 1 {
                        self.error("E0315", "Vec::push() expects 1 argument", span);
                    } else {
                        let a_ty = self.check_expr(&args[0], Some(&elem), ctx);
                        if !self.types_compatible(&elem, &a_ty) {
                            self.error(
                                "E0301",
                                format!("Vec::push() expected {}, found {}", elem, a_ty),
                                args[0].span,
                            );
                        }
                    }
                    (true, Type::Void)
                }
                "pop" => {
                    if !args.is_empty() {
                        self.error("E0315", "Vec::pop() expects 0 arguments", span);
                    }
                    (true, elem.clone())
                }
                "len" => {
                    if !args.is_empty() {
                        self.error("E0315", "Vec::len() expects 0 arguments", span);
                    }
                    (false, Type::I64)
                }
                "is_empty" => {
                    if !args.is_empty() {
                        self.error("E0315", "Vec::is_empty() expects 0 arguments", span);
                    }
                    (false, Type::Bool)
                }
                "clear" => {
                    if !args.is_empty() {
                        self.error("E0315", "Vec::clear() expects 0 arguments", span);
                    }
                    (true, Type::Void)
                }
                _ => {
                    self.error(
                        "E0317",
                        format!("Vec<{}> has no method '{}'", elem, method),
                        span,
                    );
                    return Type::I32;
                }
            };
            if is_mut && !self.place_is_mutable(receiver) {
                self.error_immutable_binding(
                    format!("cannot call mutable method 'Vec::{}' on immutable binding", method),
                    span,
                    receiver,
                    false,
                );
            }
            self.info.method_resolutions.insert(
                node_id,
                ResolvedMethod::VecMethod {
                    elem_type: elem,
                    method_name: method.to_string(),
                    is_mut,
                },
            );
            return ret_ty;
        }
        if let Type::HashMap(k_ty, v_ty) = unref_recv {
            let key_type = *k_ty;
            let val_type = *v_ty;
            let ref_key = Type::Ref {
                mutable: false,
                inner: Box::new(key_type.clone()),
            };
            let (is_mut, ret_ty) = match method {
                "insert" => {
                    if args.len() != 2 {
                        self.error("E0315", "HashMap::insert() expects 2 arguments (key, value)", span);
                    } else {
                        let ak = self.check_expr(&args[0], Some(&key_type), ctx);
                        let av = self.check_expr(&args[1], Some(&val_type), ctx);
                        if !self.types_compatible(&key_type, &ak) {
                            self.error(
                                "E0301",
                                format!("HashMap::insert() key expected {}, found {}", key_type, ak),
                                args[0].span,
                            );
                        }
                        if !self.types_compatible(&val_type, &av) {
                            self.error(
                                "E0301",
                                format!("HashMap::insert() value expected {}, found {}", val_type, av),
                                args[1].span,
                            );
                        }
                    }
                    (true, Type::Void)
                }
                "contains_key" => {
                    if args.len() != 1 {
                        self.error("E0315", "HashMap::contains_key() expects 1 argument (&K)", span);
                    } else {
                        let ak = self.check_expr(&args[0], Some(&ref_key), ctx);
                        if !self.types_compatible(&ref_key, &ak) {
                            self.report_arg_type_mismatch(
                                format!("HashMap::contains_key() expected {}, found {}", ref_key, ak),
                                &args[0],
                                &ref_key,
                                &ak,
                            );
                        }
                    }
                    (false, Type::Bool)
                }
                "get_or" => {
                    if args.len() != 2 {
                        self.error("E0315", "HashMap::get_or() expects 2 arguments (&K, default)", span);
                    } else {
                        let ak = self.check_expr(&args[0], Some(&ref_key), ctx);
                        let ad = self.check_expr(&args[1], Some(&val_type), ctx);
                        if !self.types_compatible(&ref_key, &ak) {
                            self.report_arg_type_mismatch(
                                format!("HashMap::get_or() key expected {}, found {}", ref_key, ak),
                                &args[0],
                                &ref_key,
                                &ak,
                            );
                        }
                        if !self.types_compatible(&val_type, &ad) {
                            self.error(
                                "E0301",
                                format!("HashMap::get_or() default expected {}, found {}", val_type, ad),
                                args[1].span,
                            );
                        }
                    }
                    (false, val_type.clone())
                }
                "remove" => {
                    if args.len() != 1 {
                        self.error("E0315", "HashMap::remove() expects 1 argument (&K)", span);
                    } else {
                        let ak = self.check_expr(&args[0], Some(&ref_key), ctx);
                        if !self.types_compatible(&ref_key, &ak) {
                            self.report_arg_type_mismatch(
                                format!("HashMap::remove() expected {}, found {}", ref_key, ak),
                                &args[0],
                                &ref_key,
                                &ak,
                            );
                        }
                    }
                    (true, Type::Bool)
                }
                "len" => {
                    if !args.is_empty() {
                        self.error("E0315", "HashMap::len() expects 0 arguments", span);
                    }
                    (false, Type::I64)
                }
                "clear" => {
                    if !args.is_empty() {
                        self.error("E0315", "HashMap::clear() expects 0 arguments", span);
                    }
                    (true, Type::Void)
                }
                "keys" => {
                    if !args.is_empty() {
                        self.error("E0315", "HashMap::keys() expects 0 arguments", span);
                    }
                    (false, Type::Vec(Box::new(key_type.clone())))
                }
                "entries" => {
                    if !args.is_empty() {
                        self.error("E0315", "HashMap::entries() expects 0 arguments", span);
                    }
                    (
                        false,
                        Type::Vec(Box::new(Type::Tuple(vec![
                            key_type.clone(),
                            val_type.clone(),
                        ]))),
                    )
                }
                _ => {
                    self.error(
                        "E0317",
                        format!("HashMap<{}, {}> has no method '{}'", key_type, val_type, method),
                        span,
                    );
                    return Type::I32;
                }
            };
            if is_mut && !self.place_is_mutable(receiver) {
                self.error_immutable_binding(
                    format!("cannot call mutable method 'HashMap::{}' on immutable binding", method),
                    span,
                    receiver,
                    false,
                );
            }
            self.info.method_resolutions.insert(
                node_id,
                ResolvedMethod::HashMapMethod {
                    key_type,
                    val_type,
                    method_name: method.to_string(),
                    is_mut,
                },
            );
            return ret_ty;
        }

        if let Type::Ref {
            mutable: recv_mut,
            inner,
        } = &recv_ty
        {
            if let Type::DynTrait(trait_name) = inner.as_ref() {
                let trait_info = match self.info.traits.get(trait_name).cloned() {
                    Some(ti) => ti,
                    None => {
                        self.error(
                            "E0215",
                            format!("unknown trait '{}'", trait_name),
                            span,
                        );
                        for a in args {
                            self.check_expr(a, None, ctx);
                        }
                        return Type::I32;
                    }
                };
                let sig = match trait_info.methods.get(method).cloned() {
                    Some(s) => s,
                    None => {
                        self.error(
                            "E0317",
                            format!("trait '{}' has no method '{}'", trait_name, method),
                            span,
                        );
                        for a in args {
                            self.check_expr(a, None, ctx);
                        }
                        return Type::I32;
                    }
                };
                let has_self = sig.params.first().map(|p| p.is_self).unwrap_or(false);
                let self_is_mut = sig
                    .params
                    .first()
                    .map(|p| p.is_self && matches!(p.ty, Type::Ref { mutable: true, .. }))
                    .unwrap_or(false);
                if self_is_mut && !*recv_mut {
                    self.error(
                        "E0308",
                        format!(
                            "cannot call mutable trait method '{}.{}' on immutable reference '&dyn {}'",
                            trait_name, method, trait_name
                        ),
                        span,
                    );
                }
                let expected_params = if has_self {
                    &sig.params[1..]
                } else {
                    &sig.params[..]
                };
                if args.len() != expected_params.len() {
                    self.error(
                        "E0315",
                        format!(
                            "method '{}.{}' expects {} arguments, found {}",
                            trait_name,
                            method,
                            expected_params.len(),
                            args.len()
                        ),
                        span,
                    );
                }
                for (i, arg) in args.iter().enumerate() {
                    let exp = expected_params.get(i).map(|p| &p.ty);
                    let actual = self.check_expr(arg, exp, ctx);
                    if let Some(expected_ty) = exp {
                        if !self.types_compatible(expected_ty, &actual) {
                            self.report_arg_type_mismatch(
                                format!(
                                    "argument {} to '{}.{}' has type {}, expected {}",
                                    i + 1,
                                    trait_name,
                                    method,
                                    actual,
                                    expected_ty
                                ),
                                arg,
                                expected_ty,
                                &actual,
                            );
                        } else {
                            self.record_dyn_coercion(arg.id, expected_ty, &actual);
                        }
                    }
                }
                self.info.method_resolutions.insert(
                    node_id,
                    ResolvedMethod::DynTraitMethod {
                        trait_name: trait_name.clone(),
                        method_name: method.to_string(),
                        self_is_mut,
                    },
                );
                return sig.return_type;
            }
        }

        let (owner_name, is_actor) = match &recv_ty {
            Type::Named(n) => (n.clone(), false),
            Type::Ref { inner, .. } | Type::Box(inner) => match inner.as_ref() {
                Type::Named(n) => (n.clone(), false),
                other => {
                    self.error(
                        "E0317",
                        format!("type '{}' has no method '{}'", other, method),
                        span,
                    );
                    return Type::I32;
                }
            },
            Type::ActorRef(a) => (a.clone(), true),
            other => {
                self.error(
                    "E0317",
                    format!("type '{}' has no method '{}'", other, method),
                    span,
                );
                return Type::I32;
            }
        };

        let minfo = match self
            .info
            .methods
            .get(&(owner_name.clone(), method.to_string()))
            .cloned()
        {
            Some(m) => m,
            None => {
                // Allow calling a struct field of function type (`obj.cb(args...)`)
                if !is_actor {
                    if let Some(sinfo) = self.info.structs.get(&owner_name).cloned() {
                        if let Some((_, fty)) = sinfo.fields.iter().find(|(n, _)| n == method) {
                            if let Type::Function { params, ret } = fty {
                                if args.len() != params.len() {
                                    self.error(
                                        "E0315",
                                        format!(
                                            "field '{}.{}' expects {} argument(s), found {}",
                                            owner_name,
                                            method,
                                            params.len(),
                                            args.len()
                                        ),
                                        span,
                                    );
                                }
                                for (i, arg) in args.iter().enumerate() {
                                    let exp = params.get(i);
                                    let actual = self.check_expr(arg, exp, ctx);
                                    if let Some(expected_ty) = exp {
                                        if !self.types_compatible(expected_ty, &actual) {
                                            self.report_arg_type_mismatch(
                                                format!(
                                                    "argument {} to '{}.{}' has type {}, expected {}",
                                                    i + 1,
                                                    owner_name,
                                                    method,
                                                    actual,
                                                    expected_ty
                                                ),
                                                arg,
                                                expected_ty,
                                                &actual,
                                            );
                                        } else {
                                            self.record_dyn_coercion(arg.id, expected_ty, &actual);
                                        }
                                    }
                                }
                                self.info.method_resolutions.insert(
                                    node_id,
                                    ResolvedMethod::FieldCall {
                                        field_name: method.to_string(),
                                        fn_type: fty.clone(),
                                    },
                                );
                                return (**ret).clone();
                            }
                        }
                    }
                }
                self.error(
                    "E0317",
                    format!("no method named '{}' found for type '{}'", method, owner_name),
                    span,
                );
                for a in args {
                    self.check_expr(a, None, ctx);
                }
                return Type::I32;
            }
        };

        // Check `&mut self` mutability on non-actor receivers
        if !is_actor && minfo.self_is_mut() && !self.place_is_mutable(receiver) {
            self.error_immutable_binding(
                format!(
                    "cannot call mutable method '{}' on immutable value",
                    method
                ),
                span,
                receiver,
                false,
            );
        }

        let expected_params = minfo.non_self_params();
        if args.len() != expected_params.len() {
            self.error(
                "E0315",
                format!(
                    "method '{}.{}' expects {} arguments, found {}",
                    owner_name,
                    method,
                    expected_params.len(),
                    args.len()
                ),
                span,
            );
        }

        for (i, arg) in args.iter().enumerate() {
            let exp = expected_params.get(i).map(|p| &p.ty);
            let actual = self.check_expr(arg, exp, ctx);
            if let Some(expected_ty) = exp {
                if !self.types_compatible(expected_ty, &actual) {
                    self.report_arg_type_mismatch(
                        format!(
                            "argument {} to '{}.{}' has type {}, expected {}",
                            i + 1,
                            owner_name,
                            method,
                            actual,
                            expected_ty
                        ),
                        arg,
                        expected_ty,
                        &actual,
                    );
                } else {
                    self.record_dyn_coercion(arg.id, expected_ty, &actual);
                }
            }
        }

        let res = if is_actor {
            ResolvedMethod::ActorMethod {
                actor_name: owner_name,
                method_name: method.to_string(),
            }
        } else {
            ResolvedMethod::StructMethod {
                type_name: owner_name,
                method_name: method.to_string(),
                has_self: minfo.has_self(),
                self_is_mut: minfo.self_is_mut(),
            }
        };
        self.info.method_resolutions.insert(node_id, res);
        minfo.return_type
    }

    fn types_compatible(&self, expected: &Type, actual: &Type) -> bool {
        if expected == actual {
            return true;
        }
        if let (Type::Tuple(a), Type::Tuple(b)) = (expected, actual) {
            return a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|(ea, eb)| self.types_compatible(ea, eb));
        }
        // Allow `&mut T` to coerce to `&T` (shared reborrow, just like Rust)
        if let (
            Type::Ref {
                mutable: false,
                inner: e_in,
            },
            Type::Ref {
                mutable: true,
                inner: a_in,
            },
        ) = (expected, actual)
        {
            if e_in == a_in {
                return true;
            }
        }
        // Allow `&[mut] Concrete -> &[mut] dyn Trait` when `Concrete` implements `Trait`
        if let (
            Type::Ref {
                mutable: e_mut,
                inner: e_in,
            },
            Type::Ref {
                mutable: a_mut,
                inner: a_in,
            },
        ) = (expected, actual)
        {
            if let (Type::DynTrait(trait_name), Type::Named(concrete_name)) =
                (e_in.as_ref(), a_in.as_ref())
            {
                if (!*e_mut || *a_mut)
                    && self
                        .trait_impls
                        .contains(&(concrete_name.clone(), trait_name.clone()))
                {
                    return true;
                }
            }
        }
        false
    }

    fn record_dyn_coercion(&mut self, expr_id: NodeId, expected: &Type, actual: &Type) {
        if let (
            Type::Ref {
                mutable: e_mut,
                inner: e_in,
            },
            Type::Ref {
                mutable: a_mut,
                inner: a_in,
            },
        ) = (expected, actual)
        {
            if let (Type::DynTrait(trait_name), Type::Named(concrete_name)) =
                (e_in.as_ref(), a_in.as_ref())
            {
                if (!*e_mut || *a_mut)
                    && self
                        .trait_impls
                        .contains(&(concrete_name.clone(), trait_name.clone()))
                {
                    self.info.dyn_coercions.insert(
                        expr_id,
                        (concrete_name.clone(), trait_name.clone(), *e_mut),
                    );
                }
            }
        }
    }

    // ==================== Scope Helpers ====================

    fn enter_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn exit_scope(&mut self) {
        self.scopes.pop();
    }

    fn bind_tuple_pattern(
        &mut self,
        pats: &[TuplePattern],
        ty: &Type,
        span: Span,
        seen: &mut HashSet<String>,
    ) {
        match ty {
            Type::Tuple(elems) => {
                if elems.len() != pats.len() {
                    self.error(
                        "E0301",
                        format!(
                            "tuple destructuring expects {} element(s), found tuple '{}' of length {}",
                            pats.len(),
                            ty,
                            elems.len()
                        ),
                        span,
                    );
                }
                for (pat, elem_ty) in pats.iter().zip(elems.iter()) {
                    match pat {
                        TuplePattern::Wildcard => {}
                        TuplePattern::Ident { name, mutable } => {
                            if !seen.insert(name.clone()) {
                                self.error(
                                    "E0208",
                                    format!("duplicate binding '{}' in tuple pattern", name),
                                    span,
                                );
                            }
                            if *elem_ty == Type::Void {
                                self.error(
                                    "E0303",
                                    format!(
                                        "cannot bind variable '{}' to a void expression",
                                        name
                                    ),
                                    span,
                                );
                            }
                            self.bind_local(name.clone(), elem_ty.clone(), *mutable);
                        }
                        TuplePattern::Tuple(inner) => {
                            self.bind_tuple_pattern(inner, elem_ty, span, seen);
                        }
                    }
                }
            }
            _ => {
                self.error(
                    "E0301",
                    format!(
                        "cannot destructure non-tuple type '{}' in tuple let binding",
                        ty
                    ),
                    span,
                );
            }
        }
    }

    fn is_formattable_type(&self, ty: &Type) -> bool {
        match ty {
            t if t.is_numeric() => true,
            Type::Bool | Type::Char | Type::Str | Type::OwnedStr => true,
            Type::Ref { inner, .. } => **inner == Type::OwnedStr,
            Type::Tuple(elems) => elems.iter().all(|e| self.is_formattable_type(e)),
            _ => false,
        }
    }

    fn check_tuple_match_pattern(
        &mut self,
        pats: &[MatchPattern],
        ty: &Type,
        span: Span,
        seen: &mut HashSet<String>,
    ) {
        match ty {
            Type::Tuple(elems) => {
                if elems.len() != pats.len() {
                    self.error(
                        "E0301",
                        format!(
                            "tuple pattern expects {} element(s), found tuple '{}' of length {}",
                            pats.len(),
                            ty,
                            elems.len()
                        ),
                        span,
                    );
                }
                for (pat, elem_ty) in pats.iter().zip(elems.iter()) {
                    match pat {
                        MatchPattern::Wildcard => {}
                        MatchPattern::Ident(name) => {
                            if !seen.insert(name.clone()) {
                                self.error(
                                    "E0208",
                                    format!("duplicate binding '{}' in tuple match pattern", name),
                                    span,
                                );
                            }
                            if *elem_ty == Type::Void {
                                self.error(
                                    "E0303",
                                    format!(
                                        "cannot bind variable '{}' to a void expression",
                                        name
                                    ),
                                    span,
                                );
                            }
                            self.bind_local(name.clone(), elem_ty.clone(), false);
                        }
                        MatchPattern::Literal(lit) => {
                            let mut dummy_t = false;
                            let mut dummy_f = false;
                            self.check_literal_pattern(
                                lit,
                                elem_ty,
                                span,
                                &mut dummy_t,
                                &mut dummy_f,
                            );
                        }
                        MatchPattern::Tuple(inner) => {
                            self.check_tuple_match_pattern(inner, elem_ty, span, seen);
                        }
                        MatchPattern::Variant { .. } => {
                            self.error(
                                "E0319",
                                format!(
                                    "cannot use enum variant pattern when matching on '{}'",
                                    elem_ty
                                ),
                                span,
                            );
                        }
                    }
                }
            }
            other => {
                self.error(
                    "E0319",
                    format!(
                        "cannot use tuple pattern when matching on non-tuple type '{}'",
                        other
                    ),
                    span,
                );
            }
        }
    }

    fn bind_local(&mut self, name: String, ty: Type, mutable: bool) {
        self.bind_local_with_span(name, ty, mutable, None);
    }

    fn bind_local_with_span(
        &mut self,
        name: String,
        ty: Type,
        mutable: bool,
        let_span: Option<Span>,
    ) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(
                name,
                LocalBinding {
                    ty,
                    mutable,
                    let_span,
                },
            );
        }
    }

    fn lookup_local(&self, name: &str) -> Option<&LocalBinding> {
        for scope in self.scopes.iter().rev() {
            if let Some(b) = scope.get(name) {
                return Some(b);
            }
        }
        None
    }

    fn lookup_local_with_depth(&self, name: &str) -> Option<(usize, LocalBinding)> {
        for (idx, scope) in self.scopes.iter().enumerate().rev() {
            if let Some(b) = scope.get(name) {
                return Some((idx, b.clone()));
            }
        }
        None
    }

    fn resolve_local_with_capture(&mut self, name: &str, span: Span) -> Option<LocalBinding> {
        let (scope_idx, binding) = self.lookup_local_with_depth(name)?;
        for frame in &mut self.capture_frames {
            if scope_idx < frame.scope_floor && frame.seen.insert(name.to_string()) {
                frame
                    .captures
                    .push((name.to_string(), binding.ty.clone(), span));
            }
        }
        Some(binding)
    }

    fn error(&mut self, code: &str, msg: impl Into<String>, span: Span) {
        self.diagnostics.push(Diagnostic::error(code, msg, Some(span)));
    }

    fn immutable_let_span(
        &self,
        expr: &Expression,
        through_ref_ok: bool,
    ) -> Option<(String, Span)> {
        match &expr.kind {
            ExprKind::Ident(name) => self.lookup_local(name).and_then(|b| {
                if b.mutable || matches!(b.ty, Type::Ref { mutable: true, .. }) {
                    return None;
                }
                if !through_ref_ok && matches!(b.ty, Type::Ref { mutable: false, .. }) {
                    return None;
                }
                b.let_span.map(|sp| (name.clone(), sp))
            }),
            ExprKind::FieldAccess { receiver, .. } => self.immutable_let_span(receiver, false),
            ExprKind::TupleIndex { receiver, .. } => self.immutable_let_span(receiver, false),
            ExprKind::Unary {
                op: UnaryOp::Deref,
                operand,
            } => {
                if matches!(self.info.expr_types.get(&operand.id), Some(Type::Box(_))) {
                    self.immutable_let_span(operand, false)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn error_immutable_binding(
        &mut self,
        msg: impl Into<String>,
        span: Span,
        place: &Expression,
        through_ref_ok: bool,
    ) {
        let mut diag = Diagnostic::error("E0308", msg, Some(span));
        if let Some((var_name, let_span)) = self.immutable_let_span(place, through_ref_ok) {
            diag = diag.with_suggestion(SuggestedEdit {
                span: let_span,
                replacement: "var".to_string(),
                description: format!("change 'let {}' to 'var {}'", var_name, var_name),
            });
        }
        self.diagnostics.push(diag);
    }

    fn report_arg_type_mismatch(
        &mut self,
        msg: impl Into<String>,
        arg: &Expression,
        expected: &Type,
        actual: &Type,
    ) {
        let mut diag = Diagnostic::error("E0301", msg, Some(arg.span));
        if is_borrowable_place(arg) && arg.span.start < arg.span.end {
            if let Type::Ref { mutable, inner } = expected {
                if **inner == *actual && !matches!(inner.as_ref(), Type::DynTrait(_)) {
                    let insert_span = Span::new(
                        arg.span.start,
                        arg.span.start,
                        arg.span.line,
                        arg.span.column,
                    );
                    if !*mutable {
                        diag = diag.with_suggestion(SuggestedEdit {
                            span: insert_span,
                            replacement: "&".to_string(),
                            description: "borrow argument with '&'".to_string(),
                        });
                    } else if self.place_is_mutable(arg) {
                        diag = diag.with_suggestion(SuggestedEdit {
                            span: insert_span,
                            replacement: "&mut ".to_string(),
                            description: "borrow argument mutably with '&mut'".to_string(),
                        });
                    }
                }
            }
        }
        self.diagnostics.push(diag);
    }
}

fn is_borrowable_place(expr: &Expression) -> bool {
    matches!(
        expr.kind,
        ExprKind::Ident(_)
            | ExprKind::FieldAccess { .. }
            | ExprKind::TupleIndex { .. }
            | ExprKind::Index { .. }
    )
}

fn type_mentions_self(ty: &Type) -> bool {
    match ty {
        Type::Named(n) => n == "Self",
        Type::Ref { inner, .. }
        | Type::Box(inner)
        | Type::Vec(inner)
        | Type::Future(inner) => type_mentions_self(inner),
        Type::HashMap(k, v) => type_mentions_self(k) || type_mentions_self(v),
        Type::Tuple(elems) => elems.iter().any(type_mentions_self),
        Type::Function { params, ret } => {
            params.iter().any(type_mentions_self) || type_mentions_self(ret)
        }
        Type::Generic { args, .. } => args.iter().any(type_mentions_self),
        _ => false,
    }
}

fn capture_slot_bytes(ty: &Type) -> usize {
    match ty {
        Type::Function { .. } => 72,
        Type::Void => 0,
        Type::Tuple(elems) => elems.iter().map(capture_slot_bytes).sum(),
        _ => 8,
    }
}

pub(crate) fn is_literal_match_type(ty: &Type) -> bool {
    ty.is_integer()
        || matches!(ty, Type::Bool | Type::Char | Type::Str | Type::OwnedStr)
        || matches!(ty, Type::Ref { inner, .. } if **inner == Type::OwnedStr)
}

fn is_irrefutable_pattern(pat: &MatchPattern) -> bool {
    match pat {
        MatchPattern::Wildcard | MatchPattern::Ident(_) => true,
        MatchPattern::Tuple(pats) => pats.iter().all(is_irrefutable_pattern),
        _ => false,
    }
}

fn is_valid_c_ident(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::parser::Parser;

    fn check_src(src: &str) -> Result<TypeInfo, Vec<Diagnostic>> {
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        TypeChecker::new().check(&prog)
    }

    #[test]
    fn test_catches_type_mismatch() {
        let err = check_src("fn main() { let x: i32 = \"hello\"; }").unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0301"));
    }

    #[test]
    fn test_catches_extern_without_unsafe() {
        let src = r#"
            extern "C" { fn puts(s: ptr) -> i32; }
            fn main() { puts("hi"); }
        "#;
        let err = check_src(src).unwrap_err();
        let diag = err
            .iter()
            .find(|d| d.code == "E0310")
            .expect("expected E0310");
        assert_eq!(diag.suggestions.len(), 2);
        let fixed = crate::diagnostics::apply_suggested_edits(src, &diag.suggestions).unwrap();
        assert!(fixed.contains("unsafe { puts(\"hi\"); }"));
        assert!(check_src(&fixed).is_ok());
    }

    #[test]
    fn test_catches_missing_trait_method() {
        let src = r#"
            trait Foo { fn bar(&self); fn baz(&self) -> i32; }
            type S { x: i32 }
            impl Foo for S { fn bar(&self) {} }
            fn main() {}
        "#;
        let err = check_src(src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0212"));
    }

    #[test]
    fn test_catches_block_scope_leak() {
        let src = "fn main() { if true { let inner = 1; } print(inner); }";
        let err = check_src(src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0309"));
    }

    #[test]
    fn test_catches_missing_return() {
        let src = "fn f(x: i32) -> i32 { if x > 0 { return 1; } } fn main() {}";
        let err = check_src(src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0302"));
    }

    #[test]
    fn test_hashmap_supported_and_rejected_keys() {
        let ok_src = r#"
            fn main() {
                let m_i8 = hashmap_new<i8, i32>();
                let m_i16 = hashmap_new<i16, i32>();
                let m_i32 = hashmap_new<i32, i32>();
                let m_i64 = hashmap_new<i64, i32>();
                let m_u8 = hashmap_new<u8, i32>();
                let m_u16 = hashmap_new<u16, i32>();
                let m_u32 = hashmap_new<u32, i32>();
                let m_usize = hashmap_new<usize, i32>();
                let m_f32 = hashmap_new<f32, i32>();
                let m_f64 = hashmap_new<f64, i32>();
                let m_bool = hashmap_new<bool, i32>();
                let m_str = hashmap_new<str, i32>();
                let m_string = hashmap_new<String, i32>();
                let m_ptr = hashmap_new<ptr, i32>();
                print(m_i8.len() + m_i16.len() + m_i32.len() + m_i64.len());
                print(m_u8.len() + m_u16.len() + m_u32.len() + m_usize.len());
                print(m_f32.len() + m_f64.len() + m_bool.len() + m_str.len());
                print(m_string.len() + m_ptr.len());
            }
        "#;
        assert!(check_src(ok_src).is_ok(), "{:?}", check_src(ok_src).err());

        for bad in [
            "type Point { x: i32 } fn main() { let m = hashmap_new<Point, i32>(); }",
            "enum Kind { A, B } fn main() { let m = hashmap_new<Kind, i32>(); }",
            "fn main() { let m = hashmap_new<(i32, i32), i32>(); }",
        ] {
            let err = check_src(bad).unwrap_err();
            assert!(
                err.iter().any(|d| d.code == "E0301"),
                "expected E0301 for `{bad}`, got {err:?}"
            );
        }
    }

    #[test]
    fn test_time_monotonic_ms_and_io_last_errno_signatures() {
        let ok_src = r#"
            fn main() {
                let t: i64 = time_monotonic_ms();
                let e: i32 = io_last_errno();
                print(t);
                print(e);
            }
        "#;
        assert!(check_src(ok_src).is_ok(), "{:?}", check_src(ok_src).err());

        for bad in [
            "fn main() { let t = time_monotonic_ms(1); }",
            "fn main() { let e = io_last_errno(1); }",
        ] {
            let err = check_src(bad).unwrap_err();
            assert!(
                err.iter().any(|d| d.code == "E0315"),
                "expected E0315 for `{bad}`, got {err:?}"
            );
        }
    }

    #[test]
    fn test_abi_and_test_attribute_validation() {
        let ok_src = r#"
            #[repr(C)]
            struct PointC { x: i32, y: i32 }

            #[repr(C)]
            enum StatusC { Ok, Err }

            #[export]
            pub fn add(a: i32, b: i32) -> i32 { return a + b; }

            #[export("custom_mul_2")]
            pub fn mul(a: i32, b: i32) -> i32 { return a * b; }

            #[no_mangle]
            fn helper_c() {}

            #[test]
            fn checks_add() {}

            #[test]
            #[ignore]
            fn skipped_case() {}

            fn main() {}
        "#;
        assert!(check_src(ok_src).is_ok(), "{:?}", check_src(ok_src).err());

        for (bad, code) in [
            ("#[export(\"\")] fn f() {} fn main() {}", "E0301"),
            ("#[export(\"1bad\")] fn f() {} fn main() {}", "E0301"),
            ("#[export(\"bad-name\")] fn f() {} fn main() {}", "E0301"),
            ("#[export] fn id<T>(x: T) -> T { return x; } fn main() {}", "E0301"),
            ("#[no_mangle] fn id<T>(x: T) -> T { return x; } fn main() {}", "E0301"),
            ("#[export] async fn f() -> i32 { return 1; } fn main() {}", "E0301"),
            ("#[no_mangle] async fn f() -> i32 { return 1; } fn main() {}", "E0301"),
            ("#[test] fn t(x: i32) {} fn main() {}", "E0315"),
            ("#[test] fn t<T>() {} fn main() {}", "E0301"),
            ("#[test] async fn t() {} fn main() {}", "E0301"),
            ("#[test] fn t() -> i32 { return 0; } fn main() {}", "E0301"),
        ] {
            let err = check_src(bad).unwrap_err();
            assert!(
                err.iter().any(|d| d.code == code),
                "expected {code} for `{bad}`, got {err:?}"
            );
        }
    }

    #[test]
    fn test_e0308_suggests_var_for_immutable_bindings() {
        for src in [
            "fn main() { let x = 1; x = 2; }",
            "type Point { x: i32 } fn main() { let p = Point { x: 1 }; p.x = 2; }",
            "fn main() { let v = vec_new<i32>(); v.push(1); }",
            "fn main() { let x = 1; let r = &mut x; print(*r); }",
            "type Counter { n: i32 } impl Counter { fn inc(&mut self) { self.n = self.n + 1; } } fn main() { let c = Counter { n: 0 }; c.inc(); }",
        ] {
            let err = check_src(src).expect_err(&format!("expected E0308 for `{src}`"));
            let diag = err
                .iter()
                .find(|d| d.code == "E0308")
                .unwrap_or_else(|| panic!("expected E0308 for `{src}`, got {err:?}"));
            assert_eq!(
                diag.suggestions.len(),
                1,
                "expected 1 suggestion for `{src}`, got {diag:?}"
            );
            let fixed =
                crate::diagnostics::apply_suggested_edits(src, &diag.suggestions).unwrap();
            assert!(
                check_src(&fixed).is_ok(),
                "expected fixed source `{fixed}` to type-check, got {:?}",
                check_src(&fixed).err()
            );
        }

        // Parameters and immutable reference targets must NOT suggest `let -> var`.
        for src in [
            "fn f(x: i32) { x = 2; } fn main() {}",
            "type Point { x: i32 } fn f(p: &Point) { p.x = 2; } fn main() {}",
            "type Point { x: i32 } fn main() { let p = Point { x: 1 }; let r = &p; r.x = 2; }",
        ] {
            let err = check_src(src).expect_err(&format!("expected E0308 for `{src}`"));
            let diag = err
                .iter()
                .find(|d| d.code == "E0308")
                .unwrap_or_else(|| panic!("expected E0308 for `{src}`, got {err:?}"));
            assert!(
                diag.suggestions.is_empty(),
                "unexpected suggestion for `{src}`: {diag:?}"
            );
        }
    }

    #[test]
    fn test_e0301_suggests_borrow_for_ref_args() {
        for src in [
            "fn main() { let s = string_from(\"hi\"); let n = string_len(s); print(n); }",
            "fn main() { let a = string_from(\"a\"); let b = string_from(\"b\"); let eq = string_eq(a, b); print(eq); }",
            "fn take(x: &i32) { print(*x); } fn main() { let n = 5; take(n); }",
            "fn inc(x: &mut i32) { *x = *x + 1; } fn main() { var n = 5; inc(n); }",
            "fn has(m: &HashMap<String, i32>, k: String) -> bool { return m.contains_key(k); } fn main() {}",
        ] {
            let err = check_src(src).expect_err(&format!("expected E0301 for `{src}`"));
            let edits: Vec<SuggestedEdit> = err
                .iter()
                .filter(|d| d.code == "E0301")
                .flat_map(|d| d.suggestions.iter().cloned())
                .collect();
            assert!(!edits.is_empty(), "expected suggestion for `{src}`, got {err:?}");
            let fixed = crate::diagnostics::apply_suggested_edits(src, &edits).unwrap();
            assert!(
                check_src(&fixed).is_ok(),
                "expected fixed source `{fixed}` to type-check, got {:?}",
                check_src(&fixed).err()
            );
        }

        // Non-place literals and immutable `&mut` args must NOT get false suggestions.
        for src in [
            "fn main() { let n = string_len(\"hi\"); print(n); }",
            "fn inc(x: &mut i32) { *x = *x + 1; } fn main() { let n = 5; inc(n); }",
        ] {
            let err = check_src(src).expect_err(&format!("expected E0301 for `{src}`"));
            let edits: Vec<SuggestedEdit> = err
                .iter()
                .filter(|d| d.code == "E0301")
                .flat_map(|d| d.suggestions.iter().cloned())
                .collect();
            assert!(
                edits.is_empty(),
                "unexpected suggestion for `{src}`: {edits:?}"
            );
        }
    }

    #[test]
    fn test_loop_while_let_and_match_guards() {
        let valid = r#"
            enum Opt { Some(i32), None }
            fn classify(o: Opt, n: i32) -> i32 {
                var acc: i32 = 0;
                loop {
                    acc = acc + 1;
                    break;
                }
                while let Opt::Some(v) = o {
                    acc = acc + v;
                    break;
                }
                match o {
                    Opt::Some(v) if v > 10 => { return v; },
                    Opt::Some(v) => { return v + acc; },
                    Opt::None => { return 0; },
                }
            }
            fn classify_expr(n: i32) -> i32 {
                return match n {
                    _ if n < 0 => -1,
                    0 => 0,
                    _ => 1,
                };
            }
        "#;
        assert!(check_src(valid).is_ok(), "got {:?}", check_src(valid).err());

        // Non-bool guard must fail with E0301
        let bad_guard = r#"
            fn f(n: i32) -> i32 {
                return match n {
                    _ if n + 1 => 1,
                    _ => 0,
                };
            }
        "#;
        let errs = check_src(bad_guard).unwrap_err();
        assert!(errs.iter().any(|d| d.code == "E0301"), "got {errs:?}");

        // Guarded wildcard does NOT satisfy exhaustiveness (E0320)
        let non_exhaustive = r#"
            fn f(b: bool) -> i32 {
                return match b {
                    true if false => 1,
                    false => 0,
                };
            }
        "#;
        let errs = check_src(non_exhaustive).unwrap_err();
        assert!(errs.iter().any(|d| d.code == "E0320"), "got {errs:?}");

        // Guarded enum variant does NOT satisfy exhaustiveness (E0320)
        let non_exhaustive_enum = r#"
            enum E { A, B }
            fn f(e: E) -> i32 {
                return match e {
                    E::A if true => 1,
                    E::B => 2,
                };
            }
        "#;
        let errs = check_src(non_exhaustive_enum).unwrap_err();
        assert!(errs.iter().any(|d| d.code == "E0320"), "got {errs:?}");
    }

    #[test]
    fn test_u64_and_char_types() {
        let src = r#"
            const MAX_TAG: u64 = 42;
            const SEP: char = ',';
            fn main() {
                let a: u64 = 10;
                let b: u64 = a + MAX_TAG;
                print(b);
                let mut m_u64 = hashmap_new<u64, i32>();
                m_u64.insert(b, 1);

                let c: char = 'a';
                let d: char = '\n';
                let eq = c == SEP;
                let ord = c < 'z';
                let code_u32 = c as u32;
                let code_i32 = c as i32;
                let code_i64 = c as i64;
                let code_u64 = c as u64;
                let code_u8 = c as u8;
                let back1 = code_u32 as char;
                let back2 = code_u8 as char;
                print(c);
                print(back1);
                print(back2);
                print(eq);
                print(ord);
                let s = f"char={c}";
                print(s);
                let mut m_char = hashmap_new<char, i32>();
                m_char.insert(c, code_i32 + (code_i64 as i32) + (code_u64 as i32));
                print(m_char.len() + m_u64.len());
                let k = match d {
                    '\n' => 1,
                    _ => 0,
                };
                print(k);
            }
        "#;
        assert!(check_src(src).is_ok(), "got {:?}", check_src(src).err());
    }
}
