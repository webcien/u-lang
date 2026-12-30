//! Abstract Syntax Tree (AST) for U-Lang with source spans and node IDs.

use crate::diagnostics::Span;
use std::collections::HashSet;
use std::fmt;

/// Unique identifier for AST expression/statement nodes (used to attach type & drop info).
pub type NodeId = usize;

/// Conditional compilation predicate parsed from `#[cfg(...)]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CfgExpr {
    Feature(String),
    TargetOs(String),
    TargetArch(String),
    TargetPointerWidth(String),
    TargetEnv(String),
    Not(Box<CfgExpr>),
    All(Vec<CfgExpr>),
    Any(Vec<CfgExpr>),
}

impl CfgExpr {
    pub fn eval(&self, enabled_features: &HashSet<String>, target_os: &str) -> bool {
        let target_env = if target_os == "wasm" {
            "wasm"
        } else {
            default_target_env()
        };
        self.eval_with_target(
            enabled_features,
            target_os,
            default_target_arch(),
            default_target_pointer_width(),
            target_env,
        )
    }

    pub fn eval_with_target(
        &self,
        enabled_features: &HashSet<String>,
        target_os: &str,
        target_arch: &str,
        target_pointer_width: &str,
        target_env: &str,
    ) -> bool {
        match self {
            CfgExpr::Feature(name) => enabled_features.contains(name),
            CfgExpr::TargetOs(os) => {
                if os == "unix" {
                    matches!(target_os, "linux" | "macos" | "unix")
                } else {
                    target_os == os
                }
            }
            CfgExpr::TargetArch(arch) => target_arch == arch,
            CfgExpr::TargetPointerWidth(width) => target_pointer_width == width,
            CfgExpr::TargetEnv(env) => target_env == env,
            CfgExpr::Not(inner) => !inner.eval_with_target(
                enabled_features,
                target_os,
                target_arch,
                target_pointer_width,
                target_env,
            ),
            CfgExpr::All(exprs) => exprs.iter().all(|e| {
                e.eval_with_target(
                    enabled_features,
                    target_os,
                    target_arch,
                    target_pointer_width,
                    target_env,
                )
            }),
            CfgExpr::Any(exprs) => exprs.iter().any(|e| {
                e.eval_with_target(
                    enabled_features,
                    target_os,
                    target_arch,
                    target_pointer_width,
                    target_env,
                )
            }),
        }
    }
}

/// Returns the default `target_os` string for the host platform (`"windows"`, `"linux"`, `"macos"`, or `"unix"`).
pub fn default_target_os() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "unix"
    }
}

/// Returns the default `target_arch` string for the host platform.
pub fn default_target_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        "riscv64" => "riscv64",
        "riscv32" => "riscv32",
        "wasm32" => "wasm32",
        other => other,
    }
}

/// Returns the default `target_pointer_width` string (`"32"` or `"64"`) for the host platform.
pub fn default_target_pointer_width() -> &'static str {
    if cfg!(target_pointer_width = "32") {
        "32"
    } else if cfg!(target_pointer_width = "64") {
        "64"
    } else if cfg!(target_pointer_width = "16") {
        "16"
    } else {
        "64"
    }
}

/// Returns the default `target_env` string for the host platform.
pub fn default_target_env() -> &'static str {
    if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        ""
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Type {
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    USize,
    F32,
    F64,
    Bool,
    Char,
    Void,
    /// Borrowed/static string slice (`const char*`), Copy.
    Str,
    /// Heap-allocated owned string (`u_string_t`), Move + auto-dropped.
    OwnedStr,
    /// Raw C pointer (`void*`), Copy (requires unsafe for FFI).
    Ptr,
    /// Heap-allocated owned box (`Box<T>`), Move + auto-dropped.
    Box(Box<Type>),
    /// Heap-allocated owned growable vector (`Vec<T>`), Move + auto-dropped.
    Vec(Box<Type>),
    /// Heap-allocated owned hash map (`HashMap<K, V>`), Move + auto-dropped.
    HashMap(Box<Type>, Box<Type>),
    /// Asynchronous computation handle (`Future<T>`), Move + auto-dropped.
    Future(Box<Type>),
    /// Rust-style reference (`&T` immutable or `&mut T` mutable).
    Ref {
        mutable: bool,
        inner: Box<Type>,
    },
    /// User-defined struct/enum/type (`type Foo { ... }`, `enum Color { ... }`).
    Named(String),
    /// Generic type application (`Pair<i32, String>`, `Option<String>`).
    Generic {
        name: String,
        args: Vec<Type>,
    },
    /// Reference to a spawned actor (`spawn Counter`).
    ActorRef(String),
    /// Function pointer type.
    Function {
        params: Vec<Type>,
        ret: Box<Type>,
    },
    /// Native tuple type `(T1, T2, ...)`.
    Tuple(Vec<Type>),
    /// Trait object type (`dyn Trait`), used behind `&` / `&mut` as a fat pointer.
    DynTrait(String),
}

impl Type {
    /// Returns true if values of this type are trivially copied (Rust `Copy` semantics).
    /// Owned heap types (`String`, `Box<T>`), user structs (`Named`), and `&mut T` are Move.
    pub fn is_copy(&self) -> bool {
        match self {
            Type::I8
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
            | Type::Bool
            | Type::Char
            | Type::Void
            | Type::Str
            | Type::Ptr
            | Type::ActorRef(_)
            | Type::Function { .. } => true,
            Type::Tuple(elems) => elems.iter().all(|t| t.is_copy()),
            Type::Ref { mutable: false, .. } => true,
            Type::Ref { mutable: true, .. }
            | Type::OwnedStr
            | Type::Box(_)
            | Type::Vec(_)
            | Type::HashMap(_, _)
            | Type::Future(_)
            | Type::Named(_)
            | Type::Generic { .. }
            | Type::DynTrait(_) => false,
        }
    }

    pub fn is_numeric(&self) -> bool {
        self.is_integer() || self.is_float()
    }

    pub fn is_integer(&self) -> bool {
        self.is_signed_integer() || self.is_unsigned_integer()
    }

    pub fn is_signed_integer(&self) -> bool {
        matches!(self, Type::I8 | Type::I16 | Type::I32 | Type::I64)
    }

    pub fn is_unsigned_integer(&self) -> bool {
        matches!(self, Type::U8 | Type::U16 | Type::U32 | Type::U64 | Type::USize)
    }

    pub fn is_float(&self) -> bool {
        matches!(self, Type::F32 | Type::F64)
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Type::I8 => write!(f, "i8"),
            Type::I16 => write!(f, "i16"),
            Type::I32 => write!(f, "i32"),
            Type::I64 => write!(f, "i64"),
            Type::U8 => write!(f, "u8"),
            Type::U16 => write!(f, "u16"),
            Type::U32 => write!(f, "u32"),
            Type::U64 => write!(f, "u64"),
            Type::USize => write!(f, "usize"),
            Type::F32 => write!(f, "f32"),
            Type::F64 => write!(f, "f64"),
            Type::Bool => write!(f, "bool"),
            Type::Char => write!(f, "char"),
            Type::Void => write!(f, "void"),
            Type::Str => write!(f, "str"),
            Type::OwnedStr => write!(f, "String"),
            Type::Ptr => write!(f, "ptr"),
            Type::Box(inner) => write!(f, "Box<{}>", inner),
            Type::Vec(inner) => write!(f, "Vec<{}>", inner),
            Type::HashMap(k, v) => write!(f, "HashMap<{}, {}>", k, v),
            Type::Future(inner) => write!(f, "Future<{}>", inner),
            Type::Ref { mutable: false, inner } => write!(f, "&{}", inner),
            Type::Ref { mutable: true, inner } => write!(f, "&mut {}", inner),
            Type::Named(name) => write!(f, "{}", name),
            Type::Generic { name, args } => {
                let ps: Vec<String> = args.iter().map(|a| a.to_string()).collect();
                write!(f, "{}<{}>", name, ps.join(", "))
            }
            Type::ActorRef(name) => write!(f, "Actor<{}>", name),
            Type::Function { params, ret } => {
                let ps: Vec<String> = params.iter().map(|p| p.to_string()).collect();
                write!(f, "fn({}) -> {}", ps.join(", "), ret)
            }
            Type::Tuple(elems) => {
                let ps: Vec<String> = elems.iter().map(|e| e.to_string()).collect();
                if elems.len() == 1 {
                    write!(f, "({},)", ps[0])
                } else {
                    write!(f, "({})", ps.join(", "))
                }
            }
            Type::DynTrait(name) => write!(f, "dyn {}", name),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Program {
    pub declarations: Vec<Declaration>,
}

#[derive(Debug, Clone)]
pub enum Declaration {
    Import(ImportDecl),
    Const(ConstDecl),
    Function(FunctionDecl),
    Struct(StructDecl),
    Enum(EnumDecl),
    Trait(TraitDecl),
    Impl(ImplDecl),
    Actor(ActorDecl),
    ExternBlock(ExternBlock),
    UiBlock(UiBlock),
}

#[derive(Debug, Clone)]
pub struct ImportDecl {
    /// Either a relative file path (`"utils.ul"`) or a dotted stdlib path (`"std.math"`).
    pub path: String,
    pub is_std: bool,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct ConstDecl {
    pub id: NodeId,
    pub name: String,
    pub ty: Type,
    pub value: Expression,
    pub is_pub: bool,
    pub module_id: usize,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeParam {
    pub name: String,
    pub bounds: Vec<String>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub name: String,
    pub ty: Type,
    pub is_self: bool,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct FunctionDecl {
    pub id: NodeId,
    pub name: String,
    pub is_async: bool,
    pub is_pub: bool,
    pub is_export: bool,
    pub export_name: Option<String>,
    pub is_no_mangle: bool,
    pub is_test: bool,
    pub is_ignore: bool,
    pub module_id: usize,
    pub type_params: Vec<TypeParam>,
    pub params: Vec<Param>,
    pub return_type: Type,
    pub body: Vec<Statement>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct StructField {
    pub name: String,
    pub ty: Type,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct StructDecl {
    pub name: String,
    pub is_pub: bool,
    pub is_repr_c: bool,
    pub module_id: usize,
    pub type_params: Vec<TypeParam>,
    pub fields: Vec<StructField>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct EnumVariant {
    pub name: String,
    pub payload: Option<Type>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct EnumDecl {
    pub name: String,
    pub is_pub: bool,
    pub is_repr_c: bool,
    pub module_id: usize,
    pub type_params: Vec<TypeParam>,
    pub variants: Vec<EnumVariant>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct TraitMethodSig {
    pub name: String,
    pub params: Vec<Param>,
    pub return_type: Type,
    pub body: Option<Vec<Statement>>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct TraitDecl {
    pub name: String,
    pub is_pub: bool,
    pub module_id: usize,
    pub assoc_types: Vec<String>,
    pub methods: Vec<TraitMethodSig>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct ImplDecl {
    pub type_params: Vec<TypeParam>,
    /// `Some(trait_name)` for `impl Trait for Type`, `None` for inherent `impl Type`.
    pub trait_name: Option<String>,
    pub target_type: String,
    pub target_type_args: Vec<Type>,
    pub assoc_types: Vec<(String, Type)>,
    pub methods: Vec<FunctionDecl>,
    pub module_id: usize,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct ActorStateVar {
    pub id: NodeId,
    pub name: String,
    pub mutable: bool,
    pub ty: Option<Type>,
    pub initializer: Expression,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct ActorDecl {
    pub name: String,
    pub is_pub: bool,
    pub module_id: usize,
    pub state_vars: Vec<ActorStateVar>,
    pub methods: Vec<FunctionDecl>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct ExternFn {
    pub name: String,
    pub params: Vec<Param>,
    pub return_type: Type,
    pub is_variadic: bool,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct ExternBlock {
    pub abi: String,
    pub functions: Vec<ExternFn>,
    pub span: Span,
}

/// Preserved UI DSL AST (parsed cleanly; GUI runtime is deferred to a later phase).
#[derive(Debug, Clone)]
pub struct UiBlock {
    pub name: String,
    pub root: Widget,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct Widget {
    pub kind: String,
    pub properties: Vec<(String, WidgetValue)>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum WidgetValue {
    String(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    Ident(String),
    Widget(Box<Widget>),
    List(Vec<WidgetValue>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Statement {
    pub id: NodeId,
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StmtKind {
    Let {
        name: String,
        mutable: bool,
        ty: Option<Type>,
        value: Expression,
    },
    LetTuple {
        bindings: Vec<TuplePattern>,
        ty: Option<Type>,
        value: Expression,
    },
    Assign {
        target: Expression,
        value: Expression,
    },
    If {
        condition: Expression,
        then_branch: Vec<Statement>,
        else_branch: Option<Vec<Statement>>,
    },
    Match {
        scrutinee: Expression,
        arms: Vec<MatchArm>,
    },
    While {
        condition: Expression,
        body: Vec<Statement>,
    },
    ForRange {
        variable: String,
        start: Expression,
        end: Expression,
        body: Vec<Statement>,
    },
    ForEach {
        variable: String,
        iterable: Expression,
        body: Vec<Statement>,
    },
    Return(Option<Expression>),
    Break,
    Continue,
    Unsafe(Vec<Statement>),
    Expr(Expression),
}

#[derive(Debug, Clone, PartialEq)]
pub struct MatchArm {
    pub id: NodeId,
    pub pattern: MatchPattern,
    pub guard: Option<Expression>,
    pub body: Vec<Statement>,
    pub span: Span,
}

/// Pattern element for nested tuple destructuring in `let` and function parameters.
#[derive(Debug, Clone, PartialEq)]
pub enum TuplePattern {
    Ident { name: String, mutable: bool },
    Wildcard,
    Tuple(Vec<TuplePattern>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum MatchPattern {
    /// `EnumName::Variant` or `EnumName::Variant(binding)` (or shorthand `Variant` / `Variant(binding)`)
    Variant {
        enum_name: Option<String>,
        variant_name: String,
        binding: Option<String>,
    },
    /// Literal pattern (`0`, `-1`, `true`, `false`, `"GET"`)
    Literal(Literal),
    /// Tuple pattern (`(0, y)`, `(x, _)`, `((a, b), c)`)
    Tuple(Vec<MatchPattern>),
    /// Binding pattern inside a tuple pattern (`x` in `(0, x)`)
    Ident(String),
    /// `_` wildcard arm
    Wildcard,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MatchExprArm {
    pub id: NodeId,
    pub pattern: MatchPattern,
    pub guard: Option<Expression>,
    pub value: Expression,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Expression {
    pub id: NodeId,
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FormatPart {
    Literal(String),
    Expr(Expression),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    Literal(Literal),
    FormatString {
        parts: Vec<FormatPart>,
    },
    Ident(String),
    SelfValue,
    StructInit {
        name: String,
        type_args: Vec<Type>,
        fields: Vec<(String, Expression)>,
    },
    EnumInit {
        enum_name: String,
        type_args: Vec<Type>,
        variant_name: String,
        payload: Option<Box<Expression>>,
    },
    Binary {
        left: Box<Expression>,
        op: BinaryOp,
        right: Box<Expression>,
    },
    Unary {
        op: UnaryOp,
        operand: Box<Expression>,
    },
    Borrow {
        mutable: bool,
        operand: Box<Expression>,
    },
    Call {
        callee: String,
        type_args: Vec<Type>,
        args: Vec<Expression>,
    },
    CallExpr {
        callee: Box<Expression>,
        args: Vec<Expression>,
    },
    Closure {
        params: Vec<Param>,
        return_type: Option<Type>,
        body: Box<Expression>,
    },
    MethodCall {
        receiver: Box<Expression>,
        method: String,
        args: Vec<Expression>,
    },
    FieldAccess {
        receiver: Box<Expression>,
        field: String,
    },
    Tuple(Vec<Expression>),
    TupleIndex {
        receiver: Box<Expression>,
        index: usize,
    },
    Index {
        target: Box<Expression>,
        index: Box<Expression>,
    },
    Spawn {
        actor_name: String,
    },
    Await(Box<Expression>),
    Try(Box<Expression>),
    Cast {
        expr: Box<Expression>,
        ty: Type,
    },
    Match {
        scrutinee: Box<Expression>,
        arms: Vec<MatchExprArm>,
    },
    If {
        condition: Box<Expression>,
        then_expr: Box<Expression>,
        else_expr: Box<Expression>,
    },
    Block {
        stmts: Vec<Statement>,
        tail: Box<Expression>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    Int(i64),
    Float(f64),
    Bool(bool),
    Char(char),
    Str(String),
    Null,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

impl fmt::Display for BinaryOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "/",
            BinaryOp::Mod => "%",
            BinaryOp::BitAnd => "&",
            BinaryOp::BitOr => "|",
            BinaryOp::BitXor => "^",
            BinaryOp::Shl => "<<",
            BinaryOp::Shr => ">>",
            BinaryOp::Eq => "==",
            BinaryOp::Ne => "!=",
            BinaryOp::Lt => "<",
            BinaryOp::Le => "<=",
            BinaryOp::Gt => ">",
            BinaryOp::Ge => ">=",
            BinaryOp::And => "&&",
            BinaryOp::Or => "||",
        };
        write!(f, "{}", s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Not,
    BitNot,
    Deref,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cfg_eval_with_target_predicates() {
        let mut feats = HashSet::new();
        feats.insert("bare_metal".to_string());

        let expr = CfgExpr::All(vec![
            CfgExpr::TargetArch("riscv32".to_string()),
            CfgExpr::TargetPointerWidth("32".to_string()),
            CfgExpr::TargetEnv("freestanding".to_string()),
            CfgExpr::Feature("bare_metal".to_string()),
        ]);

        assert!(expr.eval_with_target(&feats, "none", "riscv32", "32", "freestanding"));
        assert!(!expr.eval_with_target(&feats, "none", "riscv64", "64", "freestanding"));
        assert!(!expr.eval_with_target(&feats, "none", "riscv32", "64", "freestanding"));
        assert!(!expr.eval_with_target(&feats, "none", "riscv32", "32", "linux"));

        let any_expr = CfgExpr::Any(vec![
            CfgExpr::TargetArch("wasm32".to_string()),
            CfgExpr::Not(Box::new(CfgExpr::TargetPointerWidth("64".to_string()))),
        ]);
        assert!(any_expr.eval_with_target(&feats, "none", "riscv32", "32", "freestanding"));
        assert!(any_expr.eval_with_target(&feats, "wasm", "wasm32", "64", "wasm"));
        assert!(!any_expr.eval_with_target(&feats, "linux", "x86_64", "64", "linux"));
    }

    #[test]
    fn test_cfg_eval_backwards_compat() {
        let feats = HashSet::new();
        assert!(CfgExpr::TargetArch(default_target_arch().to_string()).eval(&feats, default_target_os()));
        assert!(CfgExpr::TargetPointerWidth(default_target_pointer_width().to_string()).eval(&feats, default_target_os()));
        assert!(CfgExpr::TargetEnv("wasm".to_string()).eval(&feats, "wasm"));
        assert!(CfgExpr::TargetOs("unix".to_string()).eval(&feats, "linux"));
        assert!(!CfgExpr::TargetOs("unix".to_string()).eval(&feats, "windows"));
    }
}
