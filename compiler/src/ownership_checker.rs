//! CFG-based Rust-style Ownership, Borrow, Lifetime, and Drop-Elaboration Checker.
//!
//! Enforces:
//! - Copy vs Move semantics using real resolved types from `TypeChecker`
//! - Aliasing XOR Mutability (`&T` shared borrows vs `&mut T` exclusive borrows)
//! - Conflict detection across call arguments (e.g. `f(&mut x, &x)`)
//! - Lexical lifetime / dangling reference prevention (`return &local`)
//! - Branch-sensitive CFG joins (`if`/`else` -> `MaybeMoved` with runtime drop flags)
//! - Loop fixed-point checking (catches moving outer variables across iterations)
//! - Re-initialization of moved `var`s with drop-before-overwrite
//! - Exact LIFO drop elaboration for normal scope exits and `return`/`break`/`continue`

use crate::ast::*;
use crate::diagnostics::{Diagnostic, DiagnosticBag, Span, SuggestedEdit};
use crate::type_checker::{ResolvedMethod, TypeInfo};
use std::collections::{HashMap, HashSet};

/// Drop & move metadata emitted for C codegen.
#[derive(Debug, Default, Clone)]
pub struct DropPlan {
    /// Expression NodeIds (`Ident`) that move an owned variable (codegen clears `__drop_<var>`).
    pub moved_ident_exprs: HashMap<NodeId, String>,
    /// `StmtKind::Assign` NodeIds that overwrite a droppable local variable (codegen drops old value first).
    pub overwrite_drops: HashMap<NodeId, (String, Type)>,
    /// `StmtKind::Return`/`Break`/`Continue` NodeIds -> LIFO list of owned variables to drop before jumping.
    pub early_exit_drops: HashMap<NodeId, Vec<(String, Type)>>,
    /// Function/statement block exit drops:
    /// Key = `(owner_node_id, branch_slot)` where slot 0 = body/then, slot 1 = else.
    pub block_exit_drops: HashMap<(NodeId, u8), Vec<(String, Type)>>,
    /// Direct field/tuple-index move expr NodeId -> (root_var_name, field_key).
    /// For structs: field_key = field name (e.g. "name").
    /// For tuples: field_key = index string (e.g. "0", "1").
    pub moved_field_exprs: HashMap<NodeId, (String, String)>,
    /// Variables that undergo at least one partial move -> droppable field keys & types
    /// in reverse declaration order (drop order).
    /// Retained for compatibility with backends that do not yet track declaration scopes.
    pub partial_moved_vars: HashMap<String, Vec<(String, Type)>>,
    /// Variables that undergo at least one partial move, scoped by `(decl_id, var_name)`
    /// where `decl_id` is the owning binding's `NodeId` (`func.id` / `closure.id` for params,
    /// `stmt.id` for `let` / `let (...)` / `for`, `arm.id` for match arms).
    pub partial_moved_vars_by_decl: HashMap<(NodeId, String), Vec<(String, Type)>>,
    /// Direct field/tuple-index move expr NodeId -> owning declaration `NodeId` of the variable.
    pub moved_field_expr_decls: HashMap<NodeId, NodeId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum InitState {
    Owned,
    Moved {
        at: Span,
        reason: String,
        clone_at: Option<Span>,
    },
    MaybeMoved {
        at: Span,
        reason: String,
        clone_at: Option<Span>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BorrowEntry {
    borrower: Option<String>, // None = temporary borrow during expression/call
    mutable: bool,
    span: Span,
}

/// Tracks a borrow origin held by a variable (a `&T`/`&mut T`, or a struct containing one).
#[derive(Debug, Clone, PartialEq, Eq)]
struct BorrowOrigin {
    target: String,
    depth: usize,
    mutable: bool,
}

/// Detailed borrow source extracted from an expression (with field key and span).
#[derive(Debug, Clone, PartialEq, Eq)]
struct BorrowSource {
    target: String,
    depth: usize,
    field_key: Option<String>,
    mutable: bool,
    span: Span,
}

/// Accumulated `break` and `continue` states for an active loop.
#[derive(Debug, Clone)]
struct LoopFlow {
    break_states: Vec<FlowState>,
    continue_states: Vec<FlowState>,
}

#[derive(Debug, Clone)]
struct VarState {
    ty: Type,
    mutable: bool,
    decl_id: Option<NodeId>,
    decl_depth: usize,
    is_param: bool,
    is_actor_state: bool,
    let_span: Option<Span>,
    init: InitState,
    moved_fields: HashMap<String, InitState>,
    borrows: Vec<BorrowEntry>,
    /// Variables this binding borrows from (references or structs containing references).
    borrows_from: Vec<BorrowOrigin>,
}

#[derive(Debug, Clone)]
struct FlowState {
    /// Stack of lexical scopes; each scope maps variable names declared in it to their state,
    /// plus preserves declaration order for LIFO drop emission.
    scopes: Vec<ScopeFrame>,
    /// Loop stack storing the `scope_depth` at the start of each active loop body.
    loop_depths: Vec<usize>,
}

#[derive(Debug, Clone)]
struct ScopeFrame {
    vars: HashMap<String, VarState>,
    decl_order: Vec<String>,
    /// Synthetic borrower tokens scoped to this frame (e.g. `for x in &vec` iterable borrows).
    extra_borrowers: Vec<String>,
}

const MAX_LOOP_FIXPOINT_ITERS: usize = 16;

impl FlowState {
    fn new() -> Self {
        Self {
            scopes: Vec::new(),
            loop_depths: Vec::new(),
        }
    }

    fn depth(&self) -> usize {
        self.scopes.len()
    }

    fn enter_scope(&mut self) {
        self.scopes.push(ScopeFrame {
            vars: HashMap::new(),
            decl_order: Vec::new(),
            extra_borrowers: Vec::new(),
        });
    }

    fn exit_scope(&mut self, type_info: &TypeInfo) -> Vec<(String, Type)> {
        let mut drops = Vec::new();
        if let Some(frame) = self.scopes.pop() {
            // Release all borrows owned by variables and loop-iter tokens leaving this scope
            let dying_names: HashSet<&String> = frame
                .vars
                .keys()
                .chain(frame.extra_borrowers.iter())
                .collect();
            for outer in &mut self.scopes {
                for v in outer.vars.values_mut() {
                    v.borrows.retain(|b| match &b.borrower {
                        Some(bn) => !dying_names.contains(bn),
                        None => true,
                    });
                }
            }

            // Collect droppable variables in reverse declaration order (LIFO)
            for name in frame.decl_order.into_iter().rev() {
                if let Some(vs) = frame.vars.get(&name) {
                    if type_info.type_needs_drop(&vs.ty) && !matches!(vs.init, InitState::Moved { .. }) {
                        drops.push((name, vs.ty.clone()));
                    }
                }
            }
        }
        drops
    }

    fn bind(
        &mut self,
        name: String,
        ty: Type,
        mutable: bool,
        is_param: bool,
        decl_id: Option<NodeId>,
        borrows_from: Vec<BorrowOrigin>,
    ) {
        self.bind_with_span(name, ty, mutable, is_param, false, decl_id, None, borrows_from);
    }

    fn bind_with_actor(
        &mut self,
        name: String,
        ty: Type,
        mutable: bool,
        is_param: bool,
        is_actor_state: bool,
        decl_id: Option<NodeId>,
        borrows_from: Vec<BorrowOrigin>,
    ) {
        self.bind_with_span(name, ty, mutable, is_param, is_actor_state, decl_id, None, borrows_from);
    }

    fn bind_with_span(
        &mut self,
        name: String,
        ty: Type,
        mutable: bool,
        is_param: bool,
        is_actor_state: bool,
        decl_id: Option<NodeId>,
        let_span: Option<Span>,
        borrows_from: Vec<BorrowOrigin>,
    ) {
        let depth = self.scopes.len();
        if let Some(frame) = self.scopes.last_mut() {
            if !frame.vars.contains_key(&name) {
                frame.decl_order.push(name.clone());
            }
            frame.vars.insert(
                name,
                VarState {
                    ty,
                    mutable,
                    decl_id,
                    decl_depth: depth,
                    is_param,
                    is_actor_state,
                    let_span,
                    init: InitState::Owned,
                    moved_fields: HashMap::new(),
                    borrows: Vec::new(),
                    borrows_from,
                },
            );
        }
    }

    fn lookup(&self, name: &str) -> Option<&VarState> {
        for frame in self.scopes.iter().rev() {
            if let Some(v) = frame.vars.get(name) {
                return Some(v);
            }
        }
        None
    }

    fn lookup_mut(&mut self, name: &str) -> Option<&mut VarState> {
        for frame in self.scopes.iter_mut().rev() {
            if let Some(v) = frame.vars.get_mut(name) {
                return Some(v);
            }
        }
        None
    }

    fn release_temp_borrows(&mut self) {
        for frame in &mut self.scopes {
            for v in frame.vars.values_mut() {
                v.borrows.retain(|b| b.borrower.is_some());
            }
        }
    }

    fn release_borrows_owned_by(&mut self, borrower: &str) {
        for frame in &mut self.scopes {
            for v in frame.vars.values_mut() {
                v.borrows
                    .retain(|b| b.borrower.as_deref() != Some(borrower));
            }
        }
    }

    /// Snapshot current state unwound to `target_depth` (releasing borrows owned by inner locals).
    fn unwind_to_depth(&self, target_depth: usize, type_info: &TypeInfo) -> FlowState {
        let mut snap = self.clone();
        while snap.scopes.len() > target_depth {
            snap.exit_scope(type_info);
        }
        snap
    }

    /// Collect all live droppable variables from innermost scope down to `min_scope_idx` (inclusive).
    fn collect_drops_down_to(
        &self,
        min_scope_idx: usize,
        type_info: &TypeInfo,
        exclude_var: Option<&str>,
    ) -> Vec<(String, Type)> {
        let mut drops = Vec::new();
        for idx in (min_scope_idx..self.scopes.len()).rev() {
            let frame = &self.scopes[idx];
            for name in frame.decl_order.iter().rev() {
                if exclude_var == Some(name.as_str()) {
                    continue;
                }
                if let Some(vs) = frame.vars.get(name) {
                    if type_info.type_needs_drop(&vs.ty)
                        && !matches!(vs.init, InitState::Moved { .. })
                    {
                        drops.push((name.clone(), vs.ty.clone()));
                    }
                }
            }
        }
        drops
    }

    /// Join two branch post-states on their shared outer scopes.
    fn join_from(&mut self, other: &FlowState) {
        let _ = self.join_from_changed(other);
    }

    /// Join `other` into `self` on shared outer scopes, returning `true` if any state grew.
    fn join_from_changed(&mut self, other: &FlowState) -> bool {
        let mut changed = false;
        let shared = self.scopes.len().min(other.scopes.len());
        for i in 0..shared {
            for (name, self_var) in self.scopes[i].vars.iter_mut() {
                if let Some(other_var) = other.scopes[i].vars.get(name) {
                    let joined_init = join_init(&self_var.init, &other_var.init);
                    if std::mem::discriminant(&joined_init)
                        != std::mem::discriminant(&self_var.init)
                    {
                        self_var.init = joined_init;
                        changed = true;
                    }
                    // Merge moved_fields across branches (missing key = InitState::Owned)
                    let all_keys: HashSet<String> = self_var
                        .moved_fields
                        .keys()
                        .chain(other_var.moved_fields.keys())
                        .cloned()
                        .collect();
                    let mut merged_fields = HashMap::new();
                    for key in all_keys {
                        let a = self_var
                            .moved_fields
                            .get(&key)
                            .unwrap_or(&InitState::Owned);
                        let b = other_var
                            .moved_fields
                            .get(&key)
                            .unwrap_or(&InitState::Owned);
                        let joined = join_init(a, b);
                        if std::mem::discriminant(&joined) != std::mem::discriminant(a) {
                            changed = true;
                        }
                        if !matches!(joined, InitState::Owned) {
                            merged_fields.insert(key, joined);
                        }
                    }
                    self_var.moved_fields = merged_fields;
                    // Merge any surviving borrows
                    for ob in &other_var.borrows {
                        if !self_var.borrows.contains(ob) {
                            self_var.borrows.push(ob.clone());
                            changed = true;
                        }
                    }
                    // Merge borrow origins across branches
                    for origin in &other_var.borrows_from {
                        if !self_var.borrows_from.contains(origin) {
                            self_var.borrows_from.push(origin.clone());
                            changed = true;
                        }
                    }
                }
            }
        }
        changed
    }
}

fn join_init(a: &InitState, b: &InitState) -> InitState {
    match (a, b) {
        (InitState::Owned, InitState::Owned) => InitState::Owned,
        (
            InitState::Moved {
                at,
                reason,
                clone_at,
            },
            InitState::Moved { .. },
        ) => InitState::Moved {
            at: *at,
            reason: reason.clone(),
            clone_at: *clone_at,
        },
        (
            InitState::Owned,
            InitState::Moved {
                at,
                reason,
                clone_at,
            },
        )
        | (
            InitState::Moved {
                at,
                reason,
                clone_at,
            },
            InitState::Owned,
        )
        | (
            InitState::MaybeMoved {
                at,
                reason,
                clone_at,
            },
            _,
        )
        | (
            _,
            InitState::MaybeMoved {
                at,
                reason,
                clone_at,
            },
        ) => InitState::MaybeMoved {
            at: *at,
            reason: reason.clone(),
            clone_at: *clone_at,
        },
    }
}

pub struct OwnershipChecker<'a> {
    type_info: &'a TypeInfo,
    plan: DropPlan,
    diagnostics: DiagnosticBag,
    /// Interprocedural summary: function name -> sorted parameter indices whose references may be returned.
    fn_ref_param_returns: HashMap<String, Vec<usize>>,
    /// Interprocedural summary: `(type_name, method_name)` -> sorted parameter indices whose references may be returned.
    method_ref_param_returns: HashMap<(String, String), Vec<usize>>,
    /// Per-loop `break`/`continue` state accumulators for innermost-loop join tracking.
    loop_stack: Vec<LoopFlow>,
}

impl<'a> OwnershipChecker<'a> {
    pub fn new(type_info: &'a TypeInfo) -> Self {
        Self {
            type_info,
            plan: DropPlan::default(),
            diagnostics: DiagnosticBag::new(),
            fn_ref_param_returns: HashMap::new(),
            method_ref_param_returns: HashMap::new(),
            loop_stack: Vec::new(),
        }
    }

    pub fn check(mut self, program: &Program) -> Result<DropPlan, Vec<Diagnostic>> {
        self.compute_fn_ref_param_returns(program);
        for decl in &program.declarations {
            match decl {
                Declaration::Function(f) => self.check_function(f, None),
                Declaration::Impl(imp) => {
                    for m in &imp.methods {
                        self.check_function(m, None);
                    }
                }
                Declaration::Actor(a) => {
                    for m in &a.methods {
                        self.check_function(m, Some(&a.name));
                    }
                }
                _ => {}
            }
        }

        if self.diagnostics.has_errors() {
            Err(self.diagnostics.into_vec())
        } else {
            Ok(self.plan)
        }
    }

    fn type_may_contain_ref(&self, ty: &Type) -> bool {
        let mut visited = HashSet::new();
        self.type_may_contain_ref_inner(ty, &mut visited)
    }

    fn type_may_contain_ref_inner(&self, ty: &Type, visited: &mut HashSet<String>) -> bool {
        match ty {
            Type::Ref { .. } => true,
            Type::Named(name) => {
                if !visited.insert(name.clone()) {
                    return false;
                }
                self.type_info
                    .structs
                    .get(name)
                    .map(|si| {
                        si.fields
                            .iter()
                            .any(|(_, ft)| self.type_may_contain_ref_inner(ft, visited))
                    })
                    .unwrap_or(false)
            }
            Type::Tuple(elems) => elems
                .iter()
                .any(|e| self.type_may_contain_ref_inner(e, visited)),
            Type::Generic { args, .. } => args
                .iter()
                .any(|a| self.type_may_contain_ref_inner(a, visited)),
            _ => false,
        }
    }

    /// Pre-pass computing which parameter indices can flow into each function/method's return value
    /// (covering direct references and structs/tuples containing references).
    fn compute_fn_ref_param_returns(&mut self, program: &Program) {
        let ref_fns: Vec<&FunctionDecl> = program
            .declarations
            .iter()
            .filter_map(|d| match d {
                Declaration::Function(f) if self.type_may_contain_ref(&f.return_type) => Some(f),
                _ => None,
            })
            .collect();

        let mut ref_methods: Vec<(String, &FunctionDecl)> = Vec::new();
        for decl in &program.declarations {
            if let Declaration::Impl(imp) = decl {
                for m in &imp.methods {
                    if self.type_may_contain_ref(&m.return_type) {
                        ref_methods.push((imp.target_type.clone(), m));
                    }
                }
            }
        }

        if ref_fns.is_empty() && ref_methods.is_empty() {
            return;
        }

        let max_iters = ref_fns.len() + ref_methods.len();
        // Fixed-point loop to propagate summaries across chained calls (bounded for safety).
        for _ in 0..=max_iters {
            let mut changed = false;
            for func in &ref_fns {
                let sorted = self.compute_single_ref_summary(func);
                if self.fn_ref_param_returns.get(&func.name) != Some(&sorted) {
                    self.fn_ref_param_returns.insert(func.name.clone(), sorted);
                    changed = true;
                }
            }
            for (type_name, method) in &ref_methods {
                let sorted = self.compute_single_ref_summary(method);
                let key = (type_name.clone(), method.name.clone());
                if self.method_ref_param_returns.get(&key) != Some(&sorted) {
                    self.method_ref_param_returns.insert(key, sorted);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }

    fn compute_single_ref_summary(&self, func: &FunctionDecl) -> Vec<usize> {
        let mut param_indices: HashMap<String, HashSet<usize>> = HashMap::new();
        for (idx, p) in func.params.iter().enumerate() {
            if self.type_may_contain_ref(&p.ty) {
                let mut set = HashSet::new();
                set.insert(idx);
                param_indices.insert(p.name.clone(), set);
            }
        }

        let mut ret_params: HashSet<usize> = HashSet::new();
        self.collect_returned_ref_params_stmts(
            &func.body,
            &mut param_indices,
            &mut ret_params,
            true,
        );

        let mut sorted: Vec<usize> = ret_params.into_iter().collect();
        sorted.sort_unstable();
        sorted
    }

    fn merge_param_index_maps(
        target: &mut HashMap<String, HashSet<usize>>,
        other: HashMap<String, HashSet<usize>>,
    ) {
        for (name, indices) in other {
            if !indices.is_empty() {
                target.entry(name).or_default().extend(indices);
            }
        }
    }

    fn collect_returned_ref_params_stmts(
        &self,
        stmts: &[Statement],
        param_indices: &mut HashMap<String, HashSet<usize>>,
        ret_params: &mut HashSet<usize>,
        is_tail: bool,
    ) {
        let last_idx = stmts.len().saturating_sub(1);
        for (idx, stmt) in stmts.iter().enumerate() {
            self.collect_returned_ref_params_stmt(
                stmt,
                param_indices,
                ret_params,
                is_tail && idx == last_idx,
            );
        }
    }

    fn collect_returned_ref_params_stmt(
        &self,
        stmt: &Statement,
        param_indices: &mut HashMap<String, HashSet<usize>>,
        ret_params: &mut HashSet<usize>,
        is_tail: bool,
    ) {
        match &stmt.kind {
            StmtKind::Let { name, value, .. } => {
                let srcs = self.collect_expr_ref_params(value, param_indices);
                if srcs.is_empty() {
                    param_indices.remove(name);
                } else {
                    param_indices.insert(name.clone(), srcs);
                }
            }
            StmtKind::Assign { target, value } => {
                if let ExprKind::Ident(name) = &target.kind {
                    let srcs = self.collect_expr_ref_params(value, param_indices);
                    if !srcs.is_empty() {
                        param_indices.entry(name.clone()).or_default().extend(srcs);
                    }
                }
            }
            StmtKind::Return(Some(expr)) => {
                ret_params.extend(self.collect_expr_ref_params(expr, param_indices));
            }
            StmtKind::If {
                then_branch,
                else_branch,
                ..
            } => {
                let mut then_map = param_indices.clone();
                self.collect_returned_ref_params_stmts(then_branch, &mut then_map, ret_params, is_tail);
                let mut merged = then_map;
                if let Some(eb) = else_branch {
                    let mut else_map = param_indices.clone();
                    self.collect_returned_ref_params_stmts(eb, &mut else_map, ret_params, is_tail);
                    Self::merge_param_index_maps(&mut merged, else_map);
                } else {
                    Self::merge_param_index_maps(&mut merged, param_indices.clone());
                }
                *param_indices = merged;
            }
            StmtKind::Match { arms, .. } => {
                let mut merged = HashMap::new();
                for arm in arms {
                    let mut arm_map = param_indices.clone();
                    self.collect_returned_ref_params_stmts(&arm.body, &mut arm_map, ret_params, is_tail);
                    Self::merge_param_index_maps(&mut merged, arm_map);
                }
                if !arms.is_empty() {
                    *param_indices = merged;
                }
            }
            StmtKind::While { body, .. }
            | StmtKind::ForRange { body, .. }
            | StmtKind::ForEach { body, .. }
            | StmtKind::Unsafe(body) => {
                self.collect_returned_ref_params_stmts(body, param_indices, ret_params, false);
            }
            StmtKind::Expr(expr) => {
                if is_tail {
                    ret_params.extend(self.collect_expr_ref_params(expr, param_indices));
                }
            }
            _ => {}
        }
    }

    fn collect_place_ref_params(
        &self,
        expr: &Expression,
        param_indices: &HashMap<String, HashSet<usize>>,
    ) -> HashSet<usize> {
        match &expr.kind {
            ExprKind::Ident(name) => param_indices.get(name).cloned().unwrap_or_default(),
            ExprKind::SelfValue => param_indices.get("self").cloned().unwrap_or_default(),
            ExprKind::FieldAccess {
                receiver: operand, ..
            }
            | ExprKind::TupleIndex {
                receiver: operand, ..
            }
            | ExprKind::Index {
                target: operand, ..
            }
            | ExprKind::Unary { operand, .. }
            | ExprKind::Borrow { operand, .. } => {
                self.collect_place_ref_params(operand, param_indices)
            }
            _ => self.collect_expr_ref_params(expr, param_indices),
        }
    }

    fn collect_expr_ref_params(
        &self,
        expr: &Expression,
        param_indices: &HashMap<String, HashSet<usize>>,
    ) -> HashSet<usize> {
        match &expr.kind {
            ExprKind::Ident(name) => param_indices.get(name).cloned().unwrap_or_default(),
            ExprKind::SelfValue => param_indices.get("self").cloned().unwrap_or_default(),
            ExprKind::Borrow { operand, .. } => {
                self.collect_place_ref_params(operand, param_indices)
            }
            ExprKind::Index {
                target: operand, ..
            }
            | ExprKind::Unary { operand, .. } => {
                self.collect_expr_ref_params(operand, param_indices)
            }
            ExprKind::FieldAccess {
                receiver: operand, ..
            }
            | ExprKind::TupleIndex {
                receiver: operand, ..
            } => {
                if self
                    .type_info
                    .expr_types
                    .get(&expr.id)
                    .map(|t| self.type_may_contain_ref(t))
                    .unwrap_or(true)
                {
                    self.collect_expr_ref_params(operand, param_indices)
                } else {
                    HashSet::new()
                }
            }
            ExprKind::StructInit { fields, .. } => {
                let mut out = HashSet::new();
                for (_, fexpr) in fields {
                    out.extend(self.collect_expr_ref_params(fexpr, param_indices));
                }
                out
            }
            ExprKind::Tuple(elems) => {
                let mut out = HashSet::new();
                for elem in elems {
                    out.extend(self.collect_expr_ref_params(elem, param_indices));
                }
                out
            }
            ExprKind::If {
                then_expr,
                else_expr,
                ..
            } => {
                let mut out = self.collect_expr_ref_params(then_expr, param_indices);
                out.extend(self.collect_expr_ref_params(else_expr, param_indices));
                out
            }
            ExprKind::Match { arms, .. } => {
                let mut out = HashSet::new();
                for arm in arms {
                    out.extend(self.collect_expr_ref_params(&arm.value, param_indices));
                }
                out
            }
            ExprKind::Block { stmts, tail } => {
                let mut block_map = param_indices.clone();
                let mut ignored_ret = HashSet::new();
                self.collect_returned_ref_params_stmts(stmts, &mut block_map, &mut ignored_ret, false);
                self.collect_expr_ref_params(tail, &block_map)
            }
            ExprKind::Call { callee, args, .. } => {
                let mut out = HashSet::new();
                if let Some(indices) = self.fn_ref_param_returns.get(callee) {
                    for &idx in indices {
                        if let Some(arg) = args.get(idx) {
                            out.extend(self.collect_expr_ref_params(arg, param_indices));
                        }
                    }
                }
                out
            }
            ExprKind::MethodCall { receiver, args, .. } => {
                let mut out = HashSet::new();
                if let Some(ResolvedMethod::StructMethod {
                    type_name,
                    method_name,
                    has_self,
                    ..
                }) = self.type_info.method_resolutions.get(&expr.id)
                {
                    if let Some(indices) = self
                        .method_ref_param_returns
                        .get(&(type_name.clone(), method_name.clone()))
                    {
                        for &idx in indices {
                            if *has_self && idx == 0 {
                                out.extend(self.collect_expr_ref_params(receiver, param_indices));
                            } else {
                                let arg_idx = if *has_self { idx - 1 } else { idx };
                                if let Some(arg) = args.get(arg_idx) {
                                    out.extend(self.collect_expr_ref_params(arg, param_indices));
                                }
                            }
                        }
                    }
                }
                out
            }
            _ => HashSet::new(),
        }
    }

    fn check_function(&mut self, func: &FunctionDecl, actor_name: Option<&str>) {
        let mut state = FlowState::new();
        state.enter_scope(); // scope 0: parameters & actor state

        if let Some(aname) = actor_name {
            if let Some(ai) = self.type_info.actors.get(aname) {
                for (sname, sty, smutable) in &ai.state_vars {
                    state.bind_with_actor(
                        sname.clone(),
                        sty.clone(),
                        *smutable,
                        true,
                        true,
                        Some(func.id),
                        Vec::new(),
                    );
                }
            }
        }

        for p in &func.params {
            let p_mut = matches!(p.ty, Type::Ref { mutable: true, .. });
            state.bind(p.name.clone(), p.ty.clone(), p_mut, true, Some(func.id), Vec::new());
        }

        // Body scope (scope 1)
        state.enter_scope();
        self.check_stmts(&func.body, &mut state, true);
        let mut exit_drops = state.exit_scope(self.type_info);
        // Also drop owned value parameters (not actor state vars)
        if actor_name.is_none() {
            let param_drops = state.exit_scope(self.type_info);
            exit_drops.extend(param_drops);
        } else {
            state.scopes.pop();
        }
        self.plan
            .block_exit_drops
            .insert((func.id, 0), exit_drops);
    }

    /// Returns `true` if control unconditionally diverges (`return` / `break` / `continue`).
    fn bind_tuple_pattern_ownership(
        &mut self,
        pats: &[TuplePattern],
        ty: &Type,
        decl_id: NodeId,
        state: &mut FlowState,
    ) {
        if let Type::Tuple(elems) = ty {
            for (pat, elem_ty) in pats.iter().zip(elems.iter()) {
                match pat {
                    TuplePattern::Wildcard => {}
                    TuplePattern::Ident { name, mutable } => {
                        state.bind(
                            name.clone(),
                            elem_ty.clone(),
                            *mutable,
                            false,
                            Some(decl_id),
                            Vec::new(),
                        );
                    }
                    TuplePattern::Tuple(inner) => {
                        self.bind_tuple_pattern_ownership(inner, elem_ty, decl_id, state);
                    }
                }
            }
        }
    }

    fn bind_match_pattern_ownership(
        &mut self,
        pattern: &MatchPattern,
        ty: &Type,
        arm_id: NodeId,
        state: &mut FlowState,
    ) {
        match pattern {
            MatchPattern::Variant {
                binding: Some(bname),
                ..
            } => {
                if bname != "_" {
                    if let Some((_, _, Some(bty))) = self.type_info.match_arm_info.get(&arm_id) {
                        state.bind(
                            bname.clone(),
                            bty.clone(),
                            false,
                            false,
                            Some(arm_id),
                            Vec::new(),
                        );
                    }
                }
            }
            MatchPattern::Ident(name) => {
                if name != "_" {
                    state.bind(
                        name.clone(),
                        ty.clone(),
                        false,
                        false,
                        Some(arm_id),
                        Vec::new(),
                    );
                }
            }
            MatchPattern::Tuple(pats) => {
                if let Type::Tuple(elems) = ty {
                    for (pat, elem_ty) in pats.iter().zip(elems.iter()) {
                        self.bind_match_pattern_ownership(pat, elem_ty, arm_id, state);
                    }
                }
            }
            MatchPattern::Wildcard
            | MatchPattern::Literal(_)
            | MatchPattern::Variant { binding: None, .. } => {}
        }
    }

    fn check_stmts(&mut self, stmts: &[Statement], state: &mut FlowState, record_plan: bool) -> bool {
        let mut diverged = false;
        for stmt in stmts {
            if self.check_stmt(stmt, state, record_plan) {
                diverged = true;
                break;
            }
        }
        diverged
    }

    fn check_stmt(&mut self, stmt: &Statement, state: &mut FlowState, record_plan: bool) -> bool {
        match &stmt.kind {
            StmtKind::Let {
                name,
                mutable,
                value,
                ..
            } => {
                let ty = self
                    .type_info
                    .var_types
                    .get(&stmt.id)
                    .cloned()
                    .unwrap_or(Type::I32);

                // Track if initializer creates a named borrow (`let r = &x;` / `let r = &mut x;`)
                let borrows_from = self.check_expr_for_binding(value, name, state, record_plan);
                state.release_temp_borrows();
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
                state.bind_with_span(
                    name.clone(),
                    ty,
                    *mutable,
                    false,
                    false,
                    Some(stmt.id),
                    let_span,
                    borrows_from,
                );
                false
            }
            StmtKind::LetTuple {
                bindings,
                ty,
                value,
            } => {
                self.check_expr(value, true, state, record_plan);
                state.release_temp_borrows();
                if let Some(tuple_ty) = self
                    .type_info
                    .expr_types
                    .get(&value.id)
                    .or(ty.as_ref())
                    .cloned()
                {
                    self.bind_tuple_pattern_ownership(bindings, &tuple_ty, stmt.id, state);
                }
                false
            }
            StmtKind::Assign { target, value } => {
                // Evaluate RHS first, capturing any persistent borrow sources before releasing temps
                let rhs_sources = self.extract_borrow_sources_detailed(value, state);
                let errs_before = self.diagnostics.len();
                self.check_expr(value, true, state, record_plan);
                state.release_temp_borrows();

                match &target.kind {
                    ExprKind::Ident(var_name) => {
                        if let Some(vs) = state.lookup(var_name).cloned() {
                            if !vs.mutable {
                                self.error_immutable_e0406(
                                    format!("cannot assign to immutable variable '{}'", var_name),
                                    stmt.span,
                                    var_name,
                                    &vs,
                                );
                            }
                            if let Some(borrow) = vs.borrows.first() {
                                self.error_with_hint(
                                    "E0405",
                                    format!(
                                        "cannot assign to '{}' because it is currently borrowed",
                                        var_name
                                    ),
                                    stmt.span,
                                    format!(
                                        "active borrow started at line {}; finish using the borrow before assigning to '{}'",
                                        borrow.span.line, var_name
                                    ),
                                );
                            }
                            // Check lifetime if assigning a reference (or struct containing refs) into an outer variable
                            let mut has_lifetime_err = false;
                            for src in &rhs_sources {
                                if src.depth > vs.decl_depth {
                                    has_lifetime_err = true;
                                    self.error_with_hint(
                                        "E0407",
                                        format!(
                                            "borrowed value '{}' does not live long enough to be assigned to '{}'",
                                            src.target, var_name
                                        ),
                                        stmt.span,
                                        format!(
                                            "assign an owned value (e.g. '{}.clone()') instead, or ensure '{}' outlives '{}'",
                                            src.target, src.target, var_name
                                        ),
                                    );
                                    break;
                                }
                            }
                            // Drop-before-overwrite if variable currently holds an owned droppable value
                            if record_plan
                                && self.type_info.type_needs_drop(&vs.ty)
                                && !matches!(vs.init, InitState::Moved { .. })
                            {
                                self.plan
                                    .overwrite_drops
                                    .insert(stmt.id, (var_name.clone(), vs.ty.clone()));
                            }
                            // Release previous named borrows and register the new ones on valid reassignment
                            if vs.mutable && vs.borrows.is_empty() {
                                state.release_borrows_owned_by(var_name);
                                if !rhs_sources.is_empty()
                                    && !has_lifetime_err
                                    && self.diagnostics.len() == errs_before
                                {
                                    self.transfer_and_register_named_borrows(
                                        value,
                                        var_name,
                                        &rhs_sources,
                                        state,
                                    );
                                }
                            }
                            // Re-initialization restores Owned state and updates borrow origins!
                            if let Some(vmut) = state.lookup_mut(var_name) {
                                vmut.init = InitState::Owned;
                                vmut.moved_fields.clear();
                                vmut.borrows_from = Self::origins_from_sources(&rhs_sources);
                            }
                        }
                    }
                    ExprKind::Unary {
                        op: UnaryOp::Deref,
                        operand,
                    } => {
                        let operand_ty = self.type_info.expr_types.get(&operand.id).cloned();
                        self.check_expr(operand, false, state, record_plan);
                        state.release_temp_borrows();

                        match operand_ty.as_ref() {
                            Some(Type::Ref { mutable: false, .. }) => {
                                self.error_with_hint(
                                    "E0406",
                                    "cannot assign through immutable reference",
                                    stmt.span,
                                    "use a mutable reference '&mut ...' to modify the referenced value",
                                );
                            }
                            Some(Type::Box(_)) => {
                                if let Some((root_name, _)) = self.place_root_var(operand, state) {
                                    if let Some(vs) = state.lookup(&root_name).cloned() {
                                        if !vs.mutable
                                            && !matches!(vs.ty, Type::Ref { mutable: true, .. })
                                        {
                                            self.error_immutable_e0406(
                                                format!(
                                                    "cannot assign through immutable Box '{}'",
                                                    root_name
                                                ),
                                                stmt.span,
                                                &root_name,
                                                &vs,
                                            );
                                        }
                                        if let Some(borrow) = vs.borrows.first() {
                                            self.error_with_hint(
                                                "E0405",
                                                format!(
                                                    "cannot assign through '{}' while it is borrowed",
                                                    root_name
                                                ),
                                                stmt.span,
                                                format!(
                                                    "active borrow started at line {}; finish using the borrow before mutating '{}'",
                                                    borrow.span.line, root_name
                                                ),
                                            );
                                        }
                                        self.check_indirect_write_lifetime(
                                            &root_name,
                                            vs.decl_depth,
                                            &rhs_sources,
                                            stmt.span,
                                        );
                                    }
                                }
                            }
                            Some(Type::Ref { mutable: true, .. }) => {
                                if let Some((root_name, _)) = self.place_root_var(operand, state) {
                                    if let Some(vs) = state.lookup(&root_name).cloned() {
                                        if let Some(borrow) = vs.borrows.first() {
                                            self.error_with_hint(
                                                "E0405",
                                                format!(
                                                    "cannot assign through '{}' while it is borrowed",
                                                    root_name
                                                ),
                                                stmt.span,
                                                format!(
                                                    "active borrow started at line {}; finish using the borrow before mutating '{}'",
                                                    borrow.span.line, root_name
                                                ),
                                            );
                                        }
                                        let target_depth = vs
                                            .borrows_from
                                            .iter()
                                            .map(|o| o.depth)
                                            .min()
                                            .unwrap_or(vs.decl_depth);
                                        self.check_indirect_write_lifetime(
                                            &root_name,
                                            target_depth,
                                            &rhs_sources,
                                            stmt.span,
                                        );
                                    }
                                }
                            }
                            _ => {}
                        }
                        // Note: DropPlan::overwrite_drops strictly targets bare local names;
                        // codegen/c.rs handles deref/field drop-before-overwrite directly via
                        // `is_owned_place_overwrite`.
                    }
                    ExprKind::FieldAccess { receiver, field } => {
                        self.check_field_assign(
                            receiver,
                            field,
                            value,
                            &rhs_sources,
                            errs_before,
                            stmt.span,
                            state,
                        );
                    }
                    ExprKind::TupleIndex { receiver, index } => {
                        let field_key = index.to_string();
                        self.check_field_assign(
                            receiver,
                            &field_key,
                            value,
                            &rhs_sources,
                            errs_before,
                            stmt.span,
                            state,
                        );
                    }
                    ExprKind::Index {
                        target: vec_expr,
                        index,
                    } => {
                        self.check_place_write(vec_expr, stmt.span, state);
                        self.check_expr(index, false, state, record_plan);
                        state.release_temp_borrows();
                    }
                    _ => {}
                }
                false
            }
            StmtKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.check_expr(condition, false, state, record_plan);
                state.release_temp_borrows();

                let mut then_state = state.clone();
                then_state.enter_scope();
                let then_div = self.check_stmts(then_branch, &mut then_state, record_plan);
                let then_drops = then_state.exit_scope(self.type_info);
                if record_plan {
                    self.plan.block_exit_drops.insert((stmt.id, 0), then_drops);
                }

                let mut else_state = state.clone();
                let else_div = if let Some(eb) = else_branch {
                    else_state.enter_scope();
                    let d = self.check_stmts(eb, &mut else_state, record_plan);
                    let else_drops = else_state.exit_scope(self.type_info);
                    if record_plan {
                        self.plan.block_exit_drops.insert((stmt.id, 1), else_drops);
                    }
                    d
                } else {
                    false
                };

                match (then_div, else_div) {
                    (true, true) => true,
                    (true, false) => {
                        *state = else_state;
                        false
                    }
                    (false, true) => {
                        *state = then_state;
                        false
                    }
                    (false, false) => {
                        then_state.join_from(&else_state);
                        *state = then_state;
                        false
                    }
                }
            }
            StmtKind::Match { scrutinee, arms } => {
                // Matching by value consumes non-Copy enum; matching on `&enum` borrows!
                let scr_ty = self
                    .type_info
                    .expr_types
                    .get(&scrutinee.id)
                    .cloned()
                    .unwrap_or(Type::I32);
                let consumes_scrutinee = !scr_ty.is_copy();
                self.check_expr(scrutinee, consumes_scrutinee, state, record_plan);
                state.release_temp_borrows();

                let mut merged_post: Option<FlowState> = None;
                let mut all_diverged = !arms.is_empty();

                for arm in arms {
                    let mut arm_state = state.clone();
                    arm_state.enter_scope();
                    self.bind_match_pattern_ownership(&arm.pattern, &scr_ty, arm.id, &mut arm_state);
                    if let Some(guard) = &arm.guard {
                        self.check_expr(guard, false, &mut arm_state, record_plan);
                        arm_state.release_temp_borrows();
                    }
                    let arm_div = self.check_stmts(&arm.body, &mut arm_state, record_plan);
                    let arm_drops = arm_state.exit_scope(self.type_info);
                    if record_plan {
                        self.plan.block_exit_drops.insert((arm.id, 0), arm_drops);
                    }
                    if !arm_div {
                        all_diverged = false;
                        match &mut merged_post {
                            None => merged_post = Some(arm_state),
                            Some(acc) => acc.join_from(&arm_state),
                        }
                    }
                }

                if let Some(post) = merged_post {
                    *state = post;
                }
                all_diverged
            }
            StmtKind::While { condition, body } => {
                let mut loop_head = state.clone();
                self.check_loop_fixpoint(
                    stmt.id,
                    Some(condition),
                    body,
                    None,
                    &[],
                    &[],
                    false,
                    &mut loop_head,
                    record_plan,
                );
                *state = loop_head;
                false
            }
            StmtKind::ForRange {
                variable,
                start,
                end,
                body,
            } => {
                self.check_expr(start, false, state, record_plan);
                self.check_expr(end, false, state, record_plan);
                state.release_temp_borrows();

                let iter_ty = self
                    .type_info
                    .var_types
                    .get(&stmt.id)
                    .cloned()
                    .unwrap_or(Type::I32);

                let mut loop_head = state.clone();
                self.check_loop_fixpoint(
                    stmt.id,
                    None,
                    body,
                    Some((variable.as_str(), &iter_ty)),
                    &[],
                    &[],
                    false,
                    &mut loop_head,
                    record_plan,
                );
                *state = loop_head;
                false
            }
            StmtKind::ForEach {
                variable,
                iterable,
                body,
            } => {
                let iter_ty = self
                    .type_info
                    .expr_types
                    .get(&iterable.id)
                    .cloned()
                    .unwrap_or(Type::I32);
                // Reject moving non-Copy Vec elements in `for x in vec` (require `for x in &vec`)
                if let Type::Vec(elem) = &iter_ty {
                    if !elem.is_copy() {
                        let mut diag = Diagnostic::error(
                            "E0409",
                            format!(
                                "cannot iterate by value over Vec<{}> of non-Copy elements; use 'for {} in &vec' to borrow",
                                elem, variable
                            ),
                            Some(iterable.span),
                        )
                        .with_hint(format!(
                            "borrow the collection with 'for {} in &vec' or clone elements inside the loop",
                            variable
                        ));
                        let safe_to_borrow = matches!(
                            iterable.kind,
                            ExprKind::Ident(_)
                                | ExprKind::FieldAccess { .. }
                                | ExprKind::TupleIndex { .. }
                                | ExprKind::Index { .. }
                        ) && iterable.span.start < iterable.span.end;
                        if safe_to_borrow {
                            diag = diag.with_suggestion(SuggestedEdit {
                                span: Span::new(
                                    iterable.span.start,
                                    iterable.span.start,
                                    iterable.span.line,
                                    iterable.span.column,
                                ),
                                replacement: "&".to_string(),
                                description: "borrow the Vec instead of iterating by value"
                                    .to_string(),
                            });
                        }
                        self.diagnostics.push(diag);
                    }
                }
                // Keep iterable borrowed for the entire loop body (prevents mutating `vec` inside `for x in &vec` / `for x in vec`)
                let mut it_sources = self.extract_borrow_sources_detailed(iterable, state);
                if it_sources.is_empty() && matches!(&iter_ty, Type::Vec(_) | Type::Ref { .. }) {
                    if let Some((target, depth)) = self.place_root_var(iterable, state) {
                        it_sources.push(BorrowSource {
                            target,
                            depth,
                            field_key: Self::direct_field_key(iterable),
                            mutable: matches!(&iter_ty, Type::Ref { mutable: true, .. }),
                            span: iterable.span,
                        });
                    }
                }
                let it_borrows = Self::origins_from_sources(&it_sources);
                let errs_before_iter = self.diagnostics.len();
                self.check_expr(iterable, false, state, record_plan);
                state.release_temp_borrows();
                let active_it_sources = if self.diagnostics.len() == errs_before_iter {
                    it_sources.as_slice()
                } else {
                    &[]
                };

                let item_ty = self
                    .type_info
                    .var_types
                    .get(&stmt.id)
                    .cloned()
                    .unwrap_or(Type::I32);
                let item_mut = matches!(item_ty, Type::Ref { mutable: true, .. });

                let mut loop_head = state.clone();
                self.check_loop_fixpoint(
                    stmt.id,
                    None,
                    body,
                    Some((variable.as_str(), &item_ty)),
                    &it_borrows,
                    active_it_sources,
                    item_mut,
                    &mut loop_head,
                    record_plan,
                );
                *state = loop_head;
                false
            }
            StmtKind::Return(opt_expr) => {
                let mut returned_var: Option<String> = None;
                if let Some(expr) = opt_expr {
                    // Check for dangling reference return (direct, via struct/local binding, or interprocedural)!
                    for src in self.extract_borrow_sources_detailed(expr, state) {
                        if let Some(vs) = state.lookup(&src.target) {
                            if !vs.is_param && src.depth > 0 {
                                let msg = if let ExprKind::Call { callee, .. } = &expr.kind {
                                    format!(
                                        "cannot return reference derived from local variable '{}' via call to '{}'",
                                        src.target, callee
                                    )
                                } else {
                                    format!(
                                        "cannot return reference to local variable '{}' (dangling reference)",
                                        src.target
                                    )
                                };
                                self.error_with_hint(
                                    "E0407",
                                    msg,
                                    expr.span,
                                    format!(
                                        "return an owned value (e.g. '{}.clone()') instead of a reference to local '{}', or borrow a value that outlives this function",
                                        src.target, src.target
                                    ),
                                );
                                break;
                            }
                        }
                    }
                    if let ExprKind::Ident(n) = &expr.kind {
                        returned_var = Some(n.clone());
                    }
                    self.check_expr(expr, true, state, record_plan);
                    state.release_temp_borrows();
                }
                if record_plan {
                    let drops =
                        state.collect_drops_down_to(0, self.type_info, returned_var.as_deref());
                    self.plan.early_exit_drops.insert(stmt.id, drops);
                }
                true
            }
            StmtKind::Break => {
                if let Some(&loop_depth) = state.loop_depths.last() {
                    if record_plan {
                        let drops = state.collect_drops_down_to(loop_depth, self.type_info, None);
                        self.plan.early_exit_drops.insert(stmt.id, drops);
                    }
                    let unwound = state.unwind_to_depth(loop_depth, self.type_info);
                    if let Some(lf) = self.loop_stack.last_mut() {
                        lf.break_states.push(unwound);
                    }
                }
                true
            }
            StmtKind::Continue => {
                if let Some(&loop_depth) = state.loop_depths.last() {
                    if record_plan {
                        let drops = state.collect_drops_down_to(loop_depth, self.type_info, None);
                        self.plan.early_exit_drops.insert(stmt.id, drops);
                    }
                    let unwound = state.unwind_to_depth(loop_depth, self.type_info);
                    if let Some(lf) = self.loop_stack.last_mut() {
                        lf.continue_states.push(unwound);
                    }
                }
                true
            }
            StmtKind::Unsafe(body) => {
                state.enter_scope();
                let div = self.check_stmts(body, state, record_plan);
                let drops = state.exit_scope(self.type_info);
                if record_plan {
                    self.plan.block_exit_drops.insert((stmt.id, 0), drops);
                }
                div
            }
            StmtKind::Expr(expr) => {
                self.check_expr(expr, false, state, record_plan);
                state.release_temp_borrows();
                false
            }
        }
    }

    /// Evaluates the RHS of `let/var name = expr;`, attaching any persistent borrow(s) to `name`.
    fn check_expr_for_binding(
        &mut self,
        expr: &Expression,
        binding_name: &str,
        state: &mut FlowState,
        record_plan: bool,
    ) -> Vec<BorrowOrigin> {
        if let ExprKind::Borrow { mutable, operand } = &expr.kind {
            if let Some((target_name, target_depth)) = self.place_root_var(operand, state) {
                let fk = Self::direct_field_key(operand);
                self.register_borrow_with_field(
                    &target_name,
                    fk.as_deref(),
                    Some(binding_name.to_string()),
                    *mutable,
                    expr.span,
                    state,
                );
                return vec![BorrowOrigin {
                    target: target_name,
                    depth: target_depth,
                    mutable: *mutable,
                }];
            }
        }
        let sources = self.extract_borrow_sources_detailed(expr, state);
        let errs_before = self.diagnostics.len();
        self.check_expr(expr, true, state, record_plan);
        state.release_temp_borrows();
        if !sources.is_empty() && self.diagnostics.len() == errs_before {
            self.transfer_and_register_named_borrows(expr, binding_name, &sources, state);
        }
        Self::origins_from_sources(&sources)
    }

    fn transfer_and_register_named_borrows(
        &mut self,
        expr: &Expression,
        binding_name: &str,
        sources: &[BorrowSource],
        state: &mut FlowState,
    ) {
        let mut transferred = Vec::new();
        self.collect_transferred_borrow_owners(expr, state, &mut transferred);
        for old_owner in transferred {
            state.release_borrows_owned_by(&old_owner);
        }
        for src in sources {
            self.register_borrow_with_field(
                &src.target,
                src.field_key.as_deref(),
                Some(binding_name.to_string()),
                src.mutable,
                src.span,
                state,
            );
        }
    }

    fn collect_transferred_borrow_owners(
        &self,
        expr: &Expression,
        state: &FlowState,
        out: &mut Vec<String>,
    ) {
        match &expr.kind {
            ExprKind::Ident(name) => {
                if let Some(vs) = state.lookup(name) {
                    if matches!(vs.init, InitState::Moved { .. })
                        && !vs.borrows_from.is_empty()
                        && !out.contains(name)
                    {
                        out.push(name.clone());
                    }
                }
            }
            ExprKind::StructInit { fields, .. } => {
                for (_, fexpr) in fields {
                    self.collect_transferred_borrow_owners(fexpr, state, out);
                }
            }
            ExprKind::Tuple(elems) => {
                for elem in elems {
                    self.collect_transferred_borrow_owners(elem, state, out);
                }
            }
            ExprKind::Call { callee, args, .. } => {
                if let Some(indices) = self.fn_ref_param_returns.get(callee) {
                    for &idx in indices {
                        if let Some(arg) = args.get(idx) {
                            self.collect_transferred_borrow_owners(arg, state, out);
                        }
                    }
                }
            }
            ExprKind::MethodCall { receiver, args, .. } => {
                if let Some(ResolvedMethod::StructMethod {
                    type_name,
                    method_name,
                    has_self,
                    ..
                }) = self.type_info.method_resolutions.get(&expr.id)
                {
                    if let Some(indices) = self
                        .method_ref_param_returns
                        .get(&(type_name.clone(), method_name.clone()))
                    {
                        for &idx in indices {
                            if *has_self && idx == 0 {
                                self.collect_transferred_borrow_owners(receiver, state, out);
                            } else {
                                let arg_idx = if *has_self { idx - 1 } else { idx };
                                if let Some(arg) = args.get(arg_idx) {
                                    self.collect_transferred_borrow_owners(arg, state, out);
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn push_unique_borrow_source(out: &mut Vec<BorrowSource>, src: BorrowSource) {
        if let Some(existing) = out
            .iter_mut()
            .find(|s| s.target == src.target && s.field_key == src.field_key)
        {
            existing.mutable |= src.mutable;
            existing.depth = existing.depth.max(src.depth);
        } else {
            out.push(src);
        }
    }

    fn origins_from_sources(sources: &[BorrowSource]) -> Vec<BorrowOrigin> {
        let mut out: Vec<BorrowOrigin> = Vec::new();
        for src in sources {
            if let Some(existing) = out
                .iter_mut()
                .find(|o| o.target == src.target && o.depth == src.depth)
            {
                existing.mutable |= src.mutable;
            } else {
                out.push(BorrowOrigin {
                    target: src.target.clone(),
                    depth: src.depth,
                    mutable: src.mutable,
                });
            }
        }
        out
    }

    fn extract_borrow_sources_detailed(
        &self,
        expr: &Expression,
        state: &FlowState,
    ) -> Vec<BorrowSource> {
        let mut sources = Vec::new();
        match &expr.kind {
            ExprKind::Borrow { mutable, operand } => {
                if let Some((target, depth)) = self.place_root_var(operand, state) {
                    Self::push_unique_borrow_source(
                        &mut sources,
                        BorrowSource {
                            target,
                            depth,
                            field_key: Self::direct_field_key(operand),
                            mutable: *mutable,
                            span: expr.span,
                        },
                    );
                }
            }
            ExprKind::Ident(name) => {
                if let Some(vs) = state.lookup(name) {
                    for origin in &vs.borrows_from {
                        Self::push_unique_borrow_source(
                            &mut sources,
                            BorrowSource {
                                target: origin.target.clone(),
                                depth: origin.depth,
                                field_key: None,
                                mutable: origin.mutable,
                                span: expr.span,
                            },
                        );
                    }
                }
            }
            ExprKind::StructInit { fields, .. } => {
                for (_, fexpr) in fields {
                    for src in self.extract_borrow_sources_detailed(fexpr, state) {
                        Self::push_unique_borrow_source(&mut sources, src);
                    }
                }
            }
            ExprKind::Tuple(elems) => {
                for elem in elems {
                    for src in self.extract_borrow_sources_detailed(elem, state) {
                        Self::push_unique_borrow_source(&mut sources, src);
                    }
                }
            }
            ExprKind::FieldAccess { receiver, .. } | ExprKind::TupleIndex { receiver, .. } => {
                if self
                    .type_info
                    .expr_types
                    .get(&expr.id)
                    .map(|t| self.type_may_contain_ref(t))
                    .unwrap_or(false)
                {
                    for src in self.extract_borrow_sources_detailed(receiver, state) {
                        Self::push_unique_borrow_source(&mut sources, src);
                    }
                }
            }
            ExprKind::Call { callee, args, .. } => {
                if let Some(param_indices) = self.fn_ref_param_returns.get(callee) {
                    let ret_mut_override = match self.type_info.expr_types.get(&expr.id) {
                        Some(Type::Ref { mutable, .. }) => Some(*mutable),
                        _ => None,
                    };
                    for &idx in param_indices {
                        if let Some(arg) = args.get(idx) {
                            for mut src in self.extract_borrow_sources_detailed(arg, state) {
                                if let Some(rm) = ret_mut_override {
                                    src.mutable = rm;
                                }
                                Self::push_unique_borrow_source(&mut sources, src);
                            }
                        }
                    }
                }
            }
            ExprKind::MethodCall { receiver, args, .. } => {
                if let Some(ResolvedMethod::StructMethod {
                    type_name,
                    method_name,
                    has_self,
                    self_is_mut,
                }) = self.type_info.method_resolutions.get(&expr.id)
                {
                    if let Some(param_indices) = self
                        .method_ref_param_returns
                        .get(&(type_name.clone(), method_name.clone()))
                    {
                        let ret_mut_override = match self.type_info.expr_types.get(&expr.id) {
                            Some(Type::Ref { mutable, .. }) => Some(*mutable),
                            _ => None,
                        };
                        for &idx in param_indices {
                            if *has_self && idx == 0 {
                                let recv_srcs = self.extract_borrow_sources_detailed(receiver, state);
                                if !recv_srcs.is_empty() {
                                    for mut src in recv_srcs {
                                        if let Some(rm) = ret_mut_override {
                                            src.mutable = rm;
                                        }
                                        Self::push_unique_borrow_source(&mut sources, src);
                                    }
                                } else if let Some((target, depth)) =
                                    self.place_root_var(receiver, state)
                                {
                                    Self::push_unique_borrow_source(
                                        &mut sources,
                                        BorrowSource {
                                            target,
                                            depth,
                                            field_key: Self::direct_field_key(receiver),
                                            mutable: ret_mut_override.unwrap_or(*self_is_mut),
                                            span: receiver.span,
                                        },
                                    );
                                }
                            } else {
                                let arg_idx = if *has_self { idx - 1 } else { idx };
                                if let Some(arg) = args.get(arg_idx) {
                                    for mut src in self.extract_borrow_sources_detailed(arg, state) {
                                        if let Some(rm) = ret_mut_override {
                                            src.mutable = rm;
                                        }
                                        Self::push_unique_borrow_source(&mut sources, src);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            ExprKind::If {
                then_expr,
                else_expr,
                ..
            } => {
                for src in self.extract_borrow_sources_detailed(then_expr, state) {
                    Self::push_unique_borrow_source(&mut sources, src);
                }
                for src in self.extract_borrow_sources_detailed(else_expr, state) {
                    Self::push_unique_borrow_source(&mut sources, src);
                }
            }
            ExprKind::Match { arms, .. } => {
                for arm in arms {
                    for src in self.extract_borrow_sources_detailed(&arm.value, state) {
                        Self::push_unique_borrow_source(&mut sources, src);
                    }
                }
            }
            ExprKind::Block { tail, .. } => {
                for src in self.extract_borrow_sources_detailed(tail, state) {
                    Self::push_unique_borrow_source(&mut sources, src);
                }
            }
            _ => {}
        }
        sources
    }

    fn direct_field_key(expr: &Expression) -> Option<String> {
        match &expr.kind {
            ExprKind::FieldAccess { receiver, field }
                if matches!(receiver.kind, ExprKind::Ident(_)) =>
            {
                Some(field.clone())
            }
            ExprKind::TupleIndex { receiver, index }
                if matches!(receiver.kind, ExprKind::Ident(_)) =>
            {
                Some(index.to_string())
            }
            _ => None,
        }
    }

    fn place_root_var(&self, expr: &Expression, state: &FlowState) -> Option<(String, usize)> {
        match &expr.kind {
            ExprKind::Ident(name) => state.lookup(name).map(|v| (name.clone(), v.decl_depth)),
            ExprKind::FieldAccess { receiver, .. } => self.place_root_var(receiver, state),
            ExprKind::TupleIndex { receiver, .. } => self.place_root_var(receiver, state),
            ExprKind::Index { target, .. } => self.place_root_var(target, state),
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_loop_fixpoint(
        &mut self,
        stmt_id: NodeId,
        condition: Option<&Expression>,
        body: &[Statement],
        loop_var: Option<(&str, &Type)>,
        loop_var_borrows: &[BorrowOrigin],
        iter_borrow_sources: &[BorrowSource],
        loop_var_mut: bool,
        loop_head: &mut FlowState,
        record_plan: bool,
    ) {
        let iter_borrower = (!iter_borrow_sources.is_empty()).then(|| format!("__for_iter_{}", stmt_id));

        // Converge loop-head FlowState silently with a bounded iteration cap.
        let saved_diags = std::mem::take(&mut self.diagnostics);
        for _ in 0..MAX_LOOP_FIXPOINT_ITERS {
            let mut iter_state = loop_head.clone();
            let (body_div, lf, _) = self.run_loop_body_pass(
                stmt_id,
                condition,
                body,
                loop_var,
                loop_var_borrows,
                iter_borrower.as_deref(),
                iter_borrow_sources,
                loop_var_mut,
                &mut iter_state,
                false,
            );
            let mut changed = false;
            if !body_div {
                changed |= loop_head.join_from_changed(&iter_state);
            }
            for cs in &lf.continue_states {
                changed |= loop_head.join_from_changed(cs);
            }
            if !changed {
                break;
            }
        }
        self.diagnostics = saved_diags;

        // Final pass from the converged loop head: emit diagnostics once and record DropPlan.
        let mut final_state = loop_head.clone();
        let (_, final_lf, body_drops) = self.run_loop_body_pass(
            stmt_id,
            condition,
            body,
            loop_var,
            loop_var_borrows,
            iter_borrower.as_deref(),
            iter_borrow_sources,
            loop_var_mut,
            &mut final_state,
            record_plan,
        );
        if record_plan {
            self.plan.block_exit_drops.insert((stmt_id, 0), body_drops);
        }
        for bs in final_lf.break_states {
            loop_head.join_from(&bs);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_loop_body_pass(
        &mut self,
        stmt_id: NodeId,
        condition: Option<&Expression>,
        body: &[Statement],
        loop_var: Option<(&str, &Type)>,
        loop_var_borrows: &[BorrowOrigin],
        iter_borrower: Option<&str>,
        iter_borrow_sources: &[BorrowSource],
        loop_var_mut: bool,
        state: &mut FlowState,
        record_plan: bool,
    ) -> (bool, LoopFlow, Vec<(String, Type)>) {
        if let Some(cond) = condition {
            self.check_expr(cond, false, state, record_plan);
            state.release_temp_borrows();
        }
        let body_depth = state.depth();
        state.loop_depths.push(body_depth);
        self.loop_stack.push(LoopFlow {
            break_states: Vec::new(),
            continue_states: Vec::new(),
        });
        state.enter_scope();
        if let Some(borrower) = iter_borrower {
            if let Some(frame) = state.scopes.last_mut() {
                frame.extra_borrowers.push(borrower.to_string());
            }
            for src in iter_borrow_sources {
                self.register_borrow_with_field(
                    &src.target,
                    src.field_key.as_deref(),
                    Some(borrower.to_string()),
                    src.mutable,
                    src.span,
                    state,
                );
            }
        }
        if let Some((var_name, var_ty)) = loop_var {
            state.bind(
                var_name.to_string(),
                var_ty.clone(),
                loop_var_mut,
                false,
                Some(stmt_id),
                loop_var_borrows.to_vec(),
            );
        }
        let body_div = self.check_stmts(body, state, record_plan);
        let body_drops = state.exit_scope(self.type_info);
        state.loop_depths.pop();
        let lf = self.loop_stack.pop().unwrap();
        (body_div, lf, body_drops)
    }

    fn check_indirect_write_lifetime(
        &mut self,
        root_name: &str,
        target_depth: usize,
        rhs_sources: &[BorrowSource],
        span: Span,
    ) {
        for src in rhs_sources {
            if src.depth > target_depth {
                self.error_with_hint(
                    "E0407",
                    format!(
                        "borrowed value '{}' does not live long enough to be assigned through '{}'",
                        src.target, root_name
                    ),
                    span,
                    format!(
                        "assign an owned value (e.g. '{}.clone()') instead, or ensure '{}' outlives the referent of '{}'",
                        src.target, src.target, root_name
                    ),
                );
                break;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_field_assign(
        &mut self,
        receiver: &Expression,
        field_key: &str,
        value: &Expression,
        rhs_sources: &[BorrowSource],
        errs_before: usize,
        span: Span,
        state: &mut FlowState,
    ) {
        if let ExprKind::Ident(var_name) = &receiver.kind {
            self.check_place_write_field(var_name, span, state);
            if let Some(vs) = state.lookup(var_name).cloned() {
                let mut has_lifetime_err = false;
                if !rhs_sources.is_empty() {
                    let target_depth = match &vs.ty {
                        Type::Ref { .. } => vs
                            .borrows_from
                            .iter()
                            .map(|o| o.depth)
                            .min()
                            .unwrap_or(vs.decl_depth),
                        _ => vs.decl_depth,
                    };
                    for src in rhs_sources {
                        if src.depth > target_depth {
                            has_lifetime_err = true;
                            self.error_with_hint(
                                "E0407",
                                format!(
                                    "borrowed value '{}' does not live long enough to be assigned to '{}.{}'",
                                    src.target, var_name, field_key
                                ),
                                span,
                                format!(
                                    "assign an owned value (e.g. '{}.clone()') instead, or ensure '{}' outlives '{}'",
                                    src.target, src.target, var_name
                                ),
                            );
                            break;
                        }
                    }
                }
                if !has_lifetime_err
                    && !rhs_sources.is_empty()
                    && self.diagnostics.len() == errs_before
                    && vs.borrows.is_empty()
                {
                    self.transfer_and_register_named_borrows(value, var_name, rhs_sources, state);
                }
            }
            if let Some(vmut) = state.lookup_mut(var_name) {
                vmut.moved_fields.remove(field_key);
                for origin in Self::origins_from_sources(rhs_sources) {
                    if !vmut.borrows_from.contains(&origin) {
                        vmut.borrows_from.push(origin);
                    }
                }
            }
        } else {
            self.check_place_write(receiver, span, state);
        }
    }

    fn check_place_write_field(&mut self, name: &str, span: Span, state: &mut FlowState) {
        if let Some(vs) = state.lookup(name).cloned() {
            if matches!(vs.ty, Type::Ref { mutable: false, .. }) {
                self.error_with_hint(
                    "E0406",
                    format!("cannot mutate through immutable reference '{}'", name),
                    span,
                    "use a mutable reference '&mut ...' instead",
                );
            }
            self.ensure_whole_owned(name, &vs, span);
            if let Some(borrow) = vs.borrows.first() {
                self.error_with_hint(
                    "E0405",
                    format!("cannot mutate '{}' while it is borrowed", name),
                    span,
                    format!(
                        "active borrow started at line {}; finish using the borrow before mutating '{}'",
                        borrow.span.line, name
                    ),
                );
            }
        }
    }

    fn check_place_write(&mut self, expr: &Expression, span: Span, state: &mut FlowState) {
        if let Some((name, _)) = self.place_root_var(expr, state) {
            if let Some(vs) = state.lookup(&name).cloned() {
                self.ensure_owned(&name, &vs, span);
                if let Some(borrow) = vs.borrows.first() {
                    self.error_with_hint(
                        "E0405",
                        format!("cannot mutate '{}' while it is borrowed", name),
                        span,
                        format!(
                            "active borrow started at line {}; finish using the borrow before mutating '{}'",
                            borrow.span.line, name
                        ),
                    );
                }
            }
        }
    }

    fn register_borrow(
        &mut self,
        target_name: &str,
        borrower: Option<String>,
        mutable: bool,
        span: Span,
        state: &mut FlowState,
    ) {
        self.register_borrow_with_field(target_name, None, borrower, mutable, span, state);
    }

    fn register_borrow_with_field(
        &mut self,
        target_name: &str,
        field_key: Option<&str>,
        borrower: Option<String>,
        mutable: bool,
        span: Span,
        state: &mut FlowState,
    ) {
        let vs = match state.lookup(target_name).cloned() {
            Some(v) => v,
            None => return,
        };
        if let Some(fk) = field_key {
            self.ensure_whole_owned(target_name, &vs, span);
            self.ensure_field_owned(target_name, fk, &vs, span);
        } else {
            self.ensure_owned(target_name, &vs, span);
        }

        if mutable {
            if !vs.mutable {
                self.error_immutable_e0406(
                    format!("cannot borrow immutable variable '{}' as mutable", target_name),
                    span,
                    target_name,
                    &vs,
                );
            }
            if let Some(borrow) = vs.borrows.first() {
                self.error_with_hint(
                    "E0404",
                    format!(
                        "cannot borrow '{}' as mutable because it is already borrowed",
                        target_name
                    ),
                    span,
                    format!(
                        "previous borrow started at line {}; end the previous borrow before borrowing '{}' mutably, or use '.clone()'",
                        borrow.span.line, target_name
                    ),
                );
                return;
            }
        } else if let Some(borrow) = vs.borrows.iter().find(|b| b.mutable) {
            self.error_with_hint(
                "E0403",
                format!(
                    "cannot borrow '{}' as immutable because it is already mutably borrowed",
                    target_name
                ),
                span,
                format!(
                    "active mutable borrow started at line {}; end the previous borrow before borrowing '{}' again, or use '.clone()'",
                    borrow.span.line, target_name
                ),
            );
            return;
        }

        if let Some(vmut) = state.lookup_mut(target_name) {
            vmut.borrows.push(BorrowEntry {
                borrower,
                mutable,
                span,
            });
        }
    }

    fn ensure_whole_owned(&mut self, name: &str, vs: &VarState, span: Span) -> bool {
        match &vs.init {
            InitState::Owned => true,
            InitState::Moved {
                at,
                reason,
                clone_at,
            } => {
                let mut diag = Diagnostic::error(
                    "E0401",
                    format!("use of moved value '{}'", name),
                    Some(span),
                )
                .with_hint(format!(
                    "value was moved at line {} ({}); consider using '.clone()' or borrowing with '&{}'",
                    at.line, reason, name
                ));
                if let Some(sp) = clone_at {
                    diag = diag.with_suggestion(clone_edit_at(*sp));
                }
                self.diagnostics.push(diag);
                false
            }
            InitState::MaybeMoved {
                at,
                reason,
                clone_at,
            } => {
                let mut diag = Diagnostic::error(
                    "E0402",
                    format!("use of possibly-moved value '{}'", name),
                    Some(span),
                )
                .with_hint(format!(
                    "value may have been moved at line {} ({})",
                    at.line, reason
                ));
                if let Some(sp) = clone_at {
                    diag = diag.with_suggestion(clone_edit_at(*sp));
                }
                self.diagnostics.push(diag);
                false
            }
        }
    }

    fn ensure_field_owned(
        &mut self,
        name: &str,
        field_key: &str,
        vs: &VarState,
        span: Span,
    ) -> bool {
        if !self.ensure_whole_owned(name, vs, span) {
            return false;
        }
        match vs.moved_fields.get(field_key) {
            None | Some(InitState::Owned) => true,
            Some(InitState::Moved {
                at,
                reason,
                clone_at,
            }) => {
                let mut diag = Diagnostic::error(
                    "E0401",
                    format!("use of moved value '{}.{}'", name, field_key),
                    Some(span),
                )
                .with_hint(format!(
                    "field was moved at line {} ({}); re-initialize '{}.{}' or use '.clone()'",
                    at.line, reason, name, field_key
                ));
                if let Some(sp) = clone_at {
                    diag = diag.with_suggestion(clone_edit_at(*sp));
                }
                self.diagnostics.push(diag);
                false
            }
            Some(InitState::MaybeMoved {
                at,
                reason,
                clone_at,
            }) => {
                let mut diag = Diagnostic::error(
                    "E0402",
                    format!("use of possibly-moved value '{}.{}'", name, field_key),
                    Some(span),
                )
                .with_hint(format!(
                    "field may have been moved at line {} ({}); re-initialize '{}.{}' before using it",
                    at.line, reason, name, field_key
                ));
                if let Some(sp) = clone_at {
                    diag = diag.with_suggestion(clone_edit_at(*sp));
                }
                self.diagnostics.push(diag);
                false
            }
        }
    }

    fn ensure_owned(&mut self, name: &str, vs: &VarState, span: Span) -> bool {
        if !self.ensure_whole_owned(name, vs, span) {
            return false;
        }
        if !vs.moved_fields.is_empty() {
            let mut moved_keys: Vec<(&String, &InitState)> = vs.moved_fields.iter().collect();
            moved_keys.sort_by_key(|(k, _)| *k);
            let has_definite_move = moved_keys
                .iter()
                .any(|(_, s)| matches!(s, InitState::Moved { .. }));
            let (code, msg_prefix, first_at) = if has_definite_move {
                let at = moved_keys
                    .iter()
                    .find_map(|(_, s)| match s {
                        InitState::Moved { at, .. } => Some(*at),
                        _ => None,
                    })
                    .unwrap_or(span);
                ("E0401", "use of partially moved value", at)
            } else {
                let at = moved_keys
                    .iter()
                    .find_map(|(_, s)| match s {
                        InitState::MaybeMoved { at, .. } => Some(*at),
                        _ => None,
                    })
                    .unwrap_or(span);
                ("E0402", "use of possibly partially moved value", at)
            };
            let field_list: Vec<&str> = moved_keys.iter().map(|(k, _)| k.as_str()).collect();
            let fields_str = field_list.join(", ");
            let mut diag = Diagnostic::error(code, format!("{} '{}'", msg_prefix, name), Some(span))
                .with_hint(format!(
                    "field(s) {} moved at line {}; re-initialize them before using '{}' as a whole",
                    fields_str, first_at.line, name
                ));
            let mut seen_clone_ends = HashSet::new();
            for (_, st) in &moved_keys {
                let clone_at = match st {
                    InitState::Moved { clone_at, .. } | InitState::MaybeMoved { clone_at, .. } => {
                        *clone_at
                    }
                    InitState::Owned => None,
                };
                if let Some(sp) = clone_at {
                    if seen_clone_ends.insert(sp.end) {
                        diag = diag.with_suggestion(clone_edit_at(sp));
                    }
                }
            }
            self.diagnostics.push(diag);
            return false;
        }
        true
    }

    fn check_field_or_tuple_access(
        &mut self,
        expr: &Expression,
        receiver: &Expression,
        field_key: String,
        is_tuple: bool,
        consuming: bool,
        state: &mut FlowState,
        record_plan: bool,
    ) {
        let field_ty = self.type_info.expr_types.get(&expr.id).cloned();
        let needs_move = consuming && field_ty.as_ref().map(|t| !t.is_copy()).unwrap_or(false);

        if needs_move {
            let fty = field_ty.unwrap();
            if let ExprKind::Ident(var_name) = &receiver.kind {
                if let Some(vs) = state.lookup(var_name).cloned() {
                    let droppable_fields_rev: Option<Vec<(String, Type)>> = if !vs.is_actor_state {
                        match &vs.ty {
                            Type::Named(struct_name) => {
                                self.type_info.structs.get(struct_name).map(|sinfo| {
                                    sinfo
                                        .fields
                                        .iter()
                                        .rev()
                                        .filter(|(_, ty)| self.type_info.type_needs_drop(ty))
                                        .cloned()
                                        .collect()
                                })
                            }
                            Type::Tuple(elems) => Some(
                                elems
                                    .iter()
                                    .enumerate()
                                    .rev()
                                    .filter(|(_, ty)| self.type_info.type_needs_drop(ty))
                                    .map(|(i, ty)| (i.to_string(), ty.clone()))
                                    .collect(),
                            ),
                            _ => None,
                        }
                    } else {
                        None
                    };

                    if let Some(droppable_fields) = droppable_fields_rev {
                        if matches!(vs.init, InitState::Owned) && vs.borrows.is_empty() {
                            if !self.ensure_field_owned(var_name, &field_key, &vs, expr.span) {
                                return;
                            }
                            if let Some(vmut) = state.lookup_mut(var_name) {
                                let clone_at = if expr.span.start < expr.span.end
                                    && is_cloneable_type(&fty, self.type_info)
                                {
                                    Some(expr.span)
                                } else {
                                    None
                                };
                                vmut.moved_fields.insert(
                                    field_key.clone(),
                                    InitState::Moved {
                                        at: expr.span,
                                        reason: "partial move".to_string(),
                                        clone_at,
                                    },
                                );
                            }
                            if record_plan {
                                self.plan
                                    .moved_field_exprs
                                    .insert(expr.id, (var_name.clone(), field_key));
                                self.plan
                                    .partial_moved_vars
                                    .insert(var_name.clone(), droppable_fields.clone());
                                if let Some(decl_id) = vs.decl_id {
                                    self.plan
                                        .moved_field_expr_decls
                                        .insert(expr.id, decl_id);
                                    self.plan
                                        .partial_moved_vars_by_decl
                                        .insert((decl_id, var_name.clone()), droppable_fields);
                                }
                            }
                            return;
                        }
                    }
                }
            }

            let clone_ok =
                expr.span.start < expr.span.end && is_cloneable_type(&fty, self.type_info);
            if is_tuple {
                let mut diag = Diagnostic::error(
                    "E0409",
                    format!(
                        "cannot partially move non-Copy tuple element of type '{}'; use '.clone()' or borrow '&'",
                        fty
                    ),
                    Some(expr.span),
                )
                .with_hint(
                    "destructure the tuple with 'let (a, _) = tuple;', or use '.clone()' / borrow '&tuple.0'",
                );
                if clone_ok {
                    diag = diag.with_suggestion(clone_postfix_edit(
                        expr.span,
                        "clone tuple element instead of moving",
                    ));
                }
                self.diagnostics.push(diag);
            } else {
                let mut diag = Diagnostic::error(
                    "E0409",
                    format!(
                        "cannot partially move non-Copy field of type '{}'; use '.clone()' or borrow '&'",
                        fty
                    ),
                    Some(expr.span),
                )
                .with_hint(
                    "use '.clone()' to get an owned copy or borrow the field with '&s.field'",
                );
                if clone_ok {
                    diag = diag.with_suggestion(clone_postfix_edit(
                        expr.span,
                        "clone field instead of moving",
                    ));
                }
                self.diagnostics.push(diag);
            }
        }

        // Reading a field / tuple element (or after a disallowed partial move):
        // allow reading an unmoved sibling field even when another field is moved.
        if let ExprKind::Ident(var_name) = &receiver.kind {
            if let Some(vs) = state.lookup(var_name).cloned() {
                if !self.ensure_field_owned(var_name, &field_key, &vs, expr.span) {
                    return;
                }
                if let Some(borrow) = vs.borrows.iter().find(|b| b.mutable) {
                    self.error_with_hint(
                        "E0403",
                        format!(
                            "cannot read '{}' while it is mutably borrowed",
                            var_name
                        ),
                        receiver.span,
                        format!(
                            "active mutable borrow started at line {}; end the previous borrow before reading '{}', or use '.clone()'",
                            borrow.span.line, var_name
                        ),
                    );
                }
                return;
            }
        }
        self.check_expr(receiver, false, state, record_plan);
    }

    /// Checks expression ownership. If `consuming` is true and the expression is a non-Copy `Ident`,
    /// ownership is transferred (moved).
    fn check_expr(
        &mut self,
        expr: &Expression,
        consuming: bool,
        state: &mut FlowState,
        record_plan: bool,
    ) {
        match &expr.kind {
            ExprKind::Literal(_) | ExprKind::SelfValue | ExprKind::Spawn { .. } => {}
            ExprKind::FormatString { parts } => {
                for part in parts {
                    if let FormatPart::Expr(e) = part {
                        self.check_expr(e, false, state, record_plan);
                        state.release_temp_borrows();
                    }
                }
            }
            ExprKind::Ident(name) => {
                let vs = match state.lookup(name).cloned() {
                    Some(v) => v,
                    None => return,
                };
                if !self.ensure_owned(name, &vs, expr.span) {
                    return;
                }
                if consuming && !vs.ty.is_copy() {
                    if let Some(borrow) = vs.borrows.first() {
                        self.error_with_hint(
                            "E0405",
                            format!("cannot move '{}' while it is borrowed", name),
                            expr.span,
                            format!(
                                "active borrow started at line {}; finish using the borrow before moving '{}'",
                                borrow.span.line, name
                            ),
                        );
                        return;
                    }
                    let clone_at = if expr.span.start < expr.span.end
                        && is_cloneable_type(&vs.ty, self.type_info)
                    {
                        Some(expr.span)
                    } else {
                        None
                    };
                    if let Some(vmut) = state.lookup_mut(name) {
                        vmut.init = InitState::Moved {
                            at: expr.span,
                            reason: format!("moved '{}'", name),
                            clone_at,
                        };
                    }
                    if record_plan {
                        self.plan.moved_ident_exprs.insert(expr.id, name.clone());
                    }
                } else {
                    // Reading: forbidden if mutably borrowed
                    if let Some(borrow) = vs.borrows.iter().find(|b| b.mutable) {
                        self.error_with_hint(
                            "E0403",
                            format!(
                                "cannot read '{}' while it is mutably borrowed",
                                name
                            ),
                            expr.span,
                            format!(
                                "active mutable borrow started at line {}; end the previous borrow before reading '{}', or use '.clone()'",
                                borrow.span.line, name
                            ),
                        );
                    }
                }
            }
            ExprKind::Borrow { mutable, operand } => {
                if let Some((target_name, _)) = self.place_root_var(operand, state) {
                    let fk = Self::direct_field_key(operand);
                    self.register_borrow_with_field(
                        &target_name,
                        fk.as_deref(),
                        None,
                        *mutable,
                        expr.span,
                        state,
                    );
                } else {
                    self.check_expr(operand, false, state, record_plan);
                }
            }
            ExprKind::Await(operand) => {
                // `await fut` consumes ownership of the `Future<T>` so it cannot be awaited twice.
                self.check_expr(operand, true, state, record_plan);
            }
            ExprKind::Cast { expr: inner, .. } => {
                self.check_expr(inner, false, state, record_plan);
            }
            ExprKind::Try(operand) => {
                // `?` consumes the Result/Option and may early-return, dropping all live outer locals.
                self.check_expr(operand, true, state, record_plan);
                if record_plan {
                    let drops = state.collect_drops_down_to(0, self.type_info, None);
                    self.plan.early_exit_drops.insert(expr.id, drops);
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                let scr_ty = self
                    .type_info
                    .expr_types
                    .get(&scrutinee.id)
                    .cloned()
                    .unwrap_or(Type::I32);
                let consumes_scrutinee = !scr_ty.is_copy();
                self.check_expr(scrutinee, consumes_scrutinee, state, record_plan);
                state.release_temp_borrows();

                let mut merged_post: Option<FlowState> = None;
                for arm in arms {
                    let mut arm_state = state.clone();
                    arm_state.enter_scope();
                    self.bind_match_pattern_ownership(&arm.pattern, &scr_ty, arm.id, &mut arm_state);
                    if let Some(guard) = &arm.guard {
                        self.check_expr(guard, false, &mut arm_state, record_plan);
                        arm_state.release_temp_borrows();
                    }
                    self.check_expr(&arm.value, true, &mut arm_state, record_plan);
                    arm_state.release_temp_borrows();
                    let arm_drops = arm_state.exit_scope(self.type_info);
                    if record_plan {
                        self.plan.block_exit_drops.insert((arm.id, 0), arm_drops);
                    }
                    match &mut merged_post {
                        None => merged_post = Some(arm_state),
                        Some(acc) => acc.join_from(&arm_state),
                    }
                }
                if let Some(post) = merged_post {
                    *state = post;
                }
            }
            ExprKind::If {
                condition,
                then_expr,
                else_expr,
            } => {
                self.check_expr(condition, false, state, record_plan);
                state.release_temp_borrows();
                let mut then_state = state.clone();
                self.check_expr(then_expr, true, &mut then_state, record_plan);
                then_state.release_temp_borrows();
                let mut else_state = state.clone();
                self.check_expr(else_expr, true, &mut else_state, record_plan);
                else_state.release_temp_borrows();
                then_state.join_from(&else_state);
                *state = then_state;
            }
            ExprKind::Block { stmts, tail } => {
                state.enter_scope();
                let diverged = self.check_stmts(stmts, state, record_plan);
                if !diverged {
                    self.check_expr(tail, true, state, record_plan);
                    state.release_temp_borrows();
                }
                let drops = state.exit_scope(self.type_info);
                if record_plan {
                    self.plan.block_exit_drops.insert((expr.id, 0), drops);
                }
            }
            ExprKind::Binary { left, right, .. } => {
                self.check_expr(left, false, state, record_plan);
                self.check_expr(right, false, state, record_plan);
            }
            ExprKind::Unary { op, operand } => {
                if *op == UnaryOp::Deref {
                    // Deref reads the inner value (copy if Copy, cannot move out of `&T`)
                    if consuming {
                        if let Some(out_ty) = self.type_info.expr_types.get(&expr.id).cloned() {
                            if !out_ty.is_copy() {
                                let mut diag = Diagnostic::error(
                                    "E0409",
                                    format!(
                                        "cannot move out of dereference of type '{}'; use '.clone()'",
                                        out_ty
                                    ),
                                    Some(expr.span),
                                )
                                .with_hint(
                                    "use '.clone()' to take an owned copy or borrow instead of moving out of the dereference",
                                );
                                if expr.span.start < expr.span.end
                                    && is_cloneable_type(&out_ty, self.type_info)
                                {
                                    diag = diag
                                        .with_suggestion(SuggestedEdit {
                                            span: Span::new(
                                                expr.span.start,
                                                expr.span.start,
                                                expr.span.line,
                                                expr.span.column,
                                            ),
                                            replacement: "(".to_string(),
                                            description: "parenthesize dereference for '.clone()'"
                                                .to_string(),
                                        })
                                        .with_suggestion(SuggestedEdit {
                                            span: Span::new(
                                                expr.span.end,
                                                expr.span.end,
                                                expr.span.line,
                                                expr.span.column
                                                    + expr.span.end.saturating_sub(expr.span.start),
                                            ),
                                            replacement: ").clone()".to_string(),
                                            description: "clone dereferenced value instead of moving"
                                                .to_string(),
                                        });
                                }
                                self.diagnostics.push(diag);
                            }
                        }
                    }
                }
                self.check_expr(operand, false, state, record_plan);
            }
            ExprKind::StructInit { fields, .. } => {
                for (_, fexpr) in fields {
                    self.check_expr(fexpr, true, state, record_plan);
                }
            }
            ExprKind::Tuple(elems) => {
                for elem in elems {
                    self.check_expr(elem, true, state, record_plan);
                }
            }
            ExprKind::EnumInit { payload, .. } => {
                if let Some(p) = payload {
                    self.check_expr(p, true, state, record_plan);
                }
            }
            ExprKind::FieldAccess { receiver, field } => {
                self.check_field_or_tuple_access(
                    expr,
                    receiver,
                    field.clone(),
                    false,
                    consuming,
                    state,
                    record_plan,
                );
            }
            ExprKind::TupleIndex { receiver, index } => {
                self.check_field_or_tuple_access(
                    expr,
                    receiver,
                    index.to_string(),
                    true,
                    consuming,
                    state,
                    record_plan,
                );
            }
            ExprKind::Index { target, index } => {
                if consuming {
                    if let Some(ety) = self.type_info.expr_types.get(&expr.id).cloned() {
                        if !ety.is_copy() {
                            let mut diag = Diagnostic::error(
                                "E0409",
                                format!(
                                    "cannot move non-Copy element of type '{}' out of Vec index; use '.clone()', '&v[i]', or '.pop()'",
                                    ety
                                ),
                                Some(expr.span),
                            )
                            .with_hint(
                                "use '.clone()' to copy the element, borrow it with '&v[i]', or remove it with '.pop()'",
                            );
                            if expr.span.start < expr.span.end
                                && is_cloneable_type(&ety, self.type_info)
                            {
                                diag = diag.with_suggestion(clone_postfix_edit(
                                    expr.span,
                                    "clone indexed element instead of moving",
                                ));
                            }
                            self.diagnostics.push(diag);
                        }
                    }
                }
                self.check_expr(target, false, state, record_plan);
                self.check_expr(index, false, state, record_plan);
            }
            ExprKind::Call { callee, args, .. } => {
                if self.type_info.indirect_calls.contains(&expr.id) {
                    if let Some(vs) = state.lookup(callee).cloned() {
                        if self.ensure_owned(callee, &vs, expr.span) {
                            if let Some(borrow) = vs.borrows.iter().find(|b| b.mutable) {
                                self.error_with_hint(
                                    "E0403",
                                    format!(
                                        "cannot call '{}' while it is mutably borrowed",
                                        callee
                                    ),
                                    expr.span,
                                    format!(
                                        "active mutable borrow started at line {}; end the previous borrow before calling '{}', or use '.clone()'",
                                        borrow.span.line, callee
                                    ),
                                );
                            }
                        }
                    }
                    for arg in args {
                        self.check_expr(arg, true, state, record_plan);
                    }
                } else {
                    // `print` / `print_str` / `print_int` borrow their argument (do not consume owned Strings)
                    let consumes_args =
                        !matches!(callee.as_str(), "print" | "print_str" | "print_int");
                    for arg in args {
                        self.check_expr(arg, consumes_args, state, record_plan);
                    }
                }
            }
            ExprKind::CallExpr { callee, args } => {
                self.check_expr(callee, false, state, record_plan);
                state.release_temp_borrows();
                for arg in args {
                    self.check_expr(arg, true, state, record_plan);
                }
            }
            ExprKind::Closure { params, body, .. } => {
                let captures = self
                    .type_info
                    .closure_info
                    .get(&expr.id)
                    .map(|c| c.captures.clone())
                    .unwrap_or_default();

                // Verify every captured outer variable is alive and not mutably borrowed
                for (cap_name, _) in &captures {
                    if let Some(vs) = state.lookup(cap_name).cloned() {
                        if self.ensure_owned(cap_name, &vs, expr.span) {
                            if let Some(borrow) = vs.borrows.iter().find(|b| b.mutable) {
                                self.error_with_hint(
                                    "E0403",
                                    format!(
                                        "cannot capture '{}' while it is mutably borrowed",
                                        cap_name
                                    ),
                                    expr.span,
                                    format!(
                                        "active mutable borrow started at line {}; end the previous borrow before capturing '{}', or use '.clone()'",
                                        borrow.span.line, cap_name
                                    ),
                                );
                            }
                        }
                    }
                }

                // Check closure body in an isolated FlowState seeded with captures + parameters
                let mut cl_state = FlowState::new();
                cl_state.enter_scope(); // scope 0: captures + parameters
                for (cap_name, cap_ty) in &captures {
                    cl_state.bind(
                        cap_name.clone(),
                        cap_ty.clone(),
                        false,
                        true,
                        Some(expr.id),
                        Vec::new(),
                    );
                }
                for p in params {
                    let p_mut = matches!(p.ty, Type::Ref { mutable: true, .. });
                    cl_state.bind(
                        p.name.clone(),
                        p.ty.clone(),
                        p_mut,
                        true,
                        Some(expr.id),
                        Vec::new(),
                    );
                }
                cl_state.enter_scope(); // scope 1: body
                self.check_expr(body, true, &mut cl_state, record_plan);
                cl_state.release_temp_borrows();
                let mut drops = cl_state.exit_scope(self.type_info);
                let param_drops = cl_state.exit_scope(self.type_info);
                drops.extend(param_drops);
                if record_plan {
                    self.plan.block_exit_drops.insert((expr.id, 0), drops);
                }
            }
            ExprKind::MethodCall {
                receiver,
                method: _,
                args,
            } => {
                let self_is_mut = matches!(
                    self.type_info.method_resolutions.get(&expr.id),
                    Some(
                        ResolvedMethod::StructMethod {
                            self_is_mut: true,
                            ..
                        } | ResolvedMethod::VecMethod { is_mut: true, .. }
                            | ResolvedMethod::HashMapMethod { is_mut: true, .. }
                    )
                );
                if let Some((target_name, _)) = self.place_root_var(receiver, state) {
                    self.register_borrow(&target_name, None, self_is_mut, receiver.span, state);
                } else {
                    self.check_expr(receiver, false, state, record_plan);
                }
                for arg in args {
                    self.check_expr(arg, true, state, record_plan);
                }
            }
        }
    }

    fn error_with_hint(
        &mut self,
        code: &str,
        msg: impl Into<String>,
        span: Span,
        hint: impl Into<String>,
    ) {
        self.diagnostics
            .push(Diagnostic::error(code, msg, Some(span)).with_hint(hint));
    }

    fn error_immutable_e0406(
        &mut self,
        msg: impl Into<String>,
        span: Span,
        var_name: &str,
        vs: &VarState,
    ) {
        let mut diag = Diagnostic::error("E0406", msg, Some(span)).with_hint(format!(
            "declare '{}' as mutable using 'var' instead of 'let'",
            var_name
        ));
        if !vs.is_param && !vs.is_actor_state {
            if let Some(let_span) = vs.let_span {
                diag = diag.with_suggestion(SuggestedEdit {
                    span: let_span,
                    replacement: "var".to_string(),
                    description: format!("change 'let {}' to 'var {}'", var_name, var_name),
                });
            }
        }
        self.diagnostics.push(diag);
    }
}

fn clone_postfix_edit(span: Span, description: &str) -> SuggestedEdit {
    let col = span.column + span.end.saturating_sub(span.start);
    SuggestedEdit {
        span: Span::new(span.end, span.end, span.line, col),
        replacement: ".clone()".to_string(),
        description: description.to_string(),
    }
}

fn clone_edit_at(span: Span) -> SuggestedEdit {
    clone_postfix_edit(span, "clone value at move site to preserve ownership")
}

fn is_cloneable_type(ty: &Type, type_info: &TypeInfo) -> bool {
    let mut visiting = HashSet::new();
    is_cloneable_type_inner(ty, type_info, &mut visiting)
}

fn is_cloneable_type_inner(
    ty: &Type,
    type_info: &TypeInfo,
    visiting: &mut HashSet<String>,
) -> bool {
    match ty {
        Type::Future(_) | Type::DynTrait(_) | Type::Ref { .. } | Type::ActorRef(_) | Type::Void => {
            false
        }
        Type::OwnedStr => true,
        Type::Box(inner) | Type::Vec(inner) => {
            is_cloneable_type_inner(inner, type_info, visiting)
        }
        Type::HashMap(k, v) => {
            is_cloneable_type_inner(k, type_info, visiting)
                && is_cloneable_type_inner(v, type_info, visiting)
        }
        Type::Tuple(elems) => elems
            .iter()
            .all(|t| is_cloneable_type_inner(t, type_info, visiting)),
        Type::Named(name) => {
            if !visiting.insert(name.clone()) {
                return true;
            }
            let ok = if let Some(sinfo) = type_info.structs.get(name) {
                sinfo
                    .fields
                    .iter()
                    .all(|(_, fty)| is_cloneable_type_inner(fty, type_info, visiting))
            } else if let Some(einfo) = type_info.enums.get(name) {
                einfo.variants.iter().all(|v| match &v.payload {
                    Some(pty) => is_cloneable_type_inner(pty, type_info, visiting),
                    None => true,
                })
            } else {
                false
            };
            visiting.remove(name);
            ok
        }
        _ => ty.is_copy(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::type_checker::TypeChecker;

    fn run_ownership(src: &str) -> Result<DropPlan, Vec<Diagnostic>> {
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).expect("type check failed");
        OwnershipChecker::new(&tinfo).check(&prog)
    }

    #[test]
    fn test_move_and_use_after_move_detected() {
        let src = r#"
            fn main() {
                let s = string_from("hello");
                let s2 = s;
                print(s);
            }
        "#;
        let err = run_ownership(src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0401"));
    }

    #[test]
    fn test_double_drop_detected() {
        let src = r#"
            fn main() {
                let s = string_from("hello");
                drop(s);
                drop(s);
            }
        "#;
        let err = run_ownership(src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0401"));
    }

    #[test]
    fn test_clone_keeps_original_valid() {
        let src = r#"
            fn main() {
                let s = string_from("hello");
                let s2 = s.clone();
                print(s);
                print(s2);
            }
        "#;
        assert!(run_ownership(src).is_ok());
    }

    #[test]
    fn test_if_else_independent_branches_and_maybe_moved() {
        // Moving in BOTH mutually exclusive branches is valid!
        let ok_src = r#"
            fn consume(s: String) { print(s); }
            fn main() {
                let s = string_from("hi");
                if true {
                    consume(s);
                } else {
                    consume(s);
                }
            }
        "#;
        assert!(run_ownership(ok_src).is_ok());

        // Moving in ONE branch then using afterwards is MaybeMoved (E0402)!
        let bad_src = r#"
            fn consume(s: String) { print(s); }
            fn main() {
                let s = string_from("hi");
                if true {
                    consume(s);
                }
                print(s);
            }
        "#;
        let err = run_ownership(bad_src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0402"));
    }

    #[test]
    fn test_loop_move_outer_var_caught() {
        let src = r#"
            fn consume(s: String) { print(s); }
            fn main() {
                let s = string_from("loop");
                var i = 0;
                while i < 3 {
                    consume(s);
                    i = i + 1;
                }
            }
        "#;
        let err = run_ownership(src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0401" || d.code == "E0402"));
    }

    #[test]
    fn test_aliasing_xor_mutability() {
        let src = r#"
            fn main() {
                var x = 10;
                let r1 = &x;
                let r2 = &mut x;
                print(*r1);
                print(*r2);
            }
        "#;
        let err = run_ownership(src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0404"));
    }

    #[test]
    fn test_dangling_reference_return_caught() {
        let src = r#"
            fn bad() -> &i32 {
                let x = 42;
                return &x;
            }
            fn main() {}
        "#;
        let err = run_ownership(src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0407"));
    }

    #[test]
    fn test_reinit_after_move_allowed() {
        let src = r#"
            fn consume(s: String) { print(s); }
            fn main() {
                var s = string_from("first");
                consume(s);
                s = string_from("second");
                print(s);
            }
        "#;
        assert!(run_ownership(src).is_ok());
    }

    #[test]
    fn test_tuple_index_move_hint_suggests_destructuring() {
        let src = r#"
            fn main() {
                let t = (string_from("a"), 1);
                let r = &t;
                let s = r.0;
                print(s);
            }
        "#;
        let err = run_ownership(src).unwrap_err();
        let diag = err.iter().find(|d| d.code == "E0409").expect("expected E0409");
        assert!(
            diag.hint.as_deref().unwrap_or("").contains("let ("),
            "expected destructuring hint, got: {:?}",
            diag.hint
        );
    }

    #[test]
    fn test_partial_field_move_allowed_and_double_move_rejected() {
        // Moving one tuple field and reading an unmoved sibling is allowed.
        let ok_src = r#"
            fn main() {
                let t = (string_from("a"), 1);
                let s = t.0;
                print(t.1);
                print(s);
            }
        "#;
        assert!(run_ownership(ok_src).is_ok());

        // Moving the same field twice is rejected with E0401.
        let double_move_src = r#"
            fn main() {
                let t = (string_from("a"), 1);
                let s1 = t.0;
                let s2 = t.0;
                print(s1);
                print(s2);
            }
        "#;
        let err = run_ownership(double_move_src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0401"));

        // Using the whole tuple after a partial move is rejected with E0401.
        let whole_use_src = r#"
            fn main() {
                let t = (string_from("a"), 1);
                let s = t.0;
                let t2 = t;
                print(t2.1);
                print(s);
            }
        "#;
        let err = run_ownership(whole_use_src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0401"));

        // Conditionally moving a field and moving it again afterwards is rejected with E0402.
        let cond_move_src = r#"
            fn main() {
                let t = (string_from("a"), 1);
                let cond = true;
                if cond {
                    let s = t.0;
                    print(s);
                }
                let s2 = t.0;
                print(s2);
            }
        "#;
        let err = run_ownership(cond_move_src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0402"));
    }

    #[test]
    fn test_borrow_conflict_and_e0407_include_hints() {
        let conflict_src = r#"
            fn main() {
                var x = 1;
                let r1 = &mut x;
                let r2 = &x;
                print(*r1 + *r2);
            }
        "#;
        let conflict_err = run_ownership(conflict_src).unwrap_err();
        let e0403 = conflict_err
            .iter()
            .find(|d| d.code == "E0403")
            .expect("expected E0403");
        assert!(!e0403.hint.as_deref().unwrap_or("").is_empty());

        let dangling_src = r#"
            fn bad() -> &i32 {
                let x = 42;
                return &x;
            }
            fn main() {}
        "#;
        let dangling_err = run_ownership(dangling_src).unwrap_err();
        let e0407 = dangling_err
            .iter()
            .find(|d| d.code == "E0407")
            .expect("expected E0407");
        assert!(!e0407.hint.as_deref().unwrap_or("").is_empty());
    }

    #[test]
    fn test_interprocedural_dangling_ref_return_caught() {
        let src = r#"
            fn id_ref(x: &i32) -> &i32 { return x; }
            fn bad() -> &i32 {
                let local = 1;
                return id_ref(&local);
            }
            fn main() {}
        "#;
        let err = run_ownership(src).unwrap_err();
        let e0407 = err
            .iter()
            .find(|d| d.code == "E0407")
            .expect("expected E0407");
        assert!(e0407.message.contains("id_ref"));
        assert!(e0407.hint.as_deref().unwrap_or("").contains(".clone()"));
    }

    #[test]
    fn test_interprocedural_dangling_ref_via_local_binding_caught() {
        let src = r#"
            fn id_ref(x: &i32) -> &i32 { return x; }
            fn bad() -> &i32 {
                let local = 1;
                let r = id_ref(&local);
                return r;
            }
            fn main() {}
        "#;
        let err = run_ownership(src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0407"));
    }

    #[test]
    fn test_interprocedural_param_ref_return_allowed() {
        let src = r#"
            fn id_ref(x: &i32) -> &i32 { return x; }
            fn wrap(p: &i32) -> &i32 { return id_ref(p); }
            fn pick(a: &i32, b: &i32) -> &i32 {
                if true {
                    return a;
                }
                return b;
            }
            fn main() {
                let x = 1;
                let y = 2;
                let r = pick(&x, &y);
                print(*r);
            }
        "#;
        assert!(run_ownership(src).is_ok());
    }

    #[test]
    fn test_e0409_foreach_non_copy_vec_suggests_borrow() {
        let src = r#"
            fn show(items: Vec<String>) {
                for s in items {
                    print(s);
                }
            }
            fn main() {}
        "#;
        let err = run_ownership(src).unwrap_err();
        let diag = err
            .iter()
            .find(|d| d.code == "E0409")
            .expect("expected E0409");
        assert_eq!(diag.suggestions.len(), 1);
        let fixed = crate::diagnostics::apply_suggested_edits(src, &diag.suggestions).unwrap();
        assert!(fixed.contains("for s in &items"));
        assert!(run_ownership(&fixed).is_ok());
    }

    #[test]
    fn test_struct_holding_ref_dangling_return_and_mutation_caught() {
        // Direct return of struct containing reference to local variable -> E0407
        let dangling_direct = r#"
            type Holder { r: &i32 }
            fn bad() -> Holder {
                let x = 10;
                return Holder { r: &x };
            }
            fn main() {}
        "#;
        let err = run_ownership(dangling_direct).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0407"));

        // Return of local struct binding holding reference to local -> E0407
        let dangling_via_binding = r#"
            type Holder { r: &i32 }
            fn bad() -> Holder {
                let x = 10;
                let h = Holder { r: &x };
                return h;
            }
            fn main() {}
        "#;
        let err = run_ownership(dangling_via_binding).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0407"));

        // Returning struct ref field referencing local -> E0407
        let dangling_field = r#"
            type Holder { r: &i32 }
            fn bad() -> &i32 {
                let x = 10;
                let h = Holder { r: &x };
                return h.r;
            }
            fn main() {}
        "#;
        let err = run_ownership(dangling_field).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0407"));

        // Mutating referent while struct borrowing it is live -> E0405
        let mutate_referent = r#"
            type Holder { r: &i32 }
            fn main() {
                var x = 1;
                let h = Holder { r: &x };
                x = 2;
                print(*h.r);
            }
        "#;
        let err = run_ownership(mutate_referent).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0405"));

        // Mutating Vec while struct borrows element -> E0404
        let mutate_vec = r#"
            type Holder { r: &i32 }
            fn main() {
                var v = vec_new<i32>();
                v.push(1);
                let h = Holder { r: &v[0] };
                v.push(2);
                print(*h.r);
            }
        "#;
        let err = run_ownership(mutate_vec).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0404"));

        // Dropping referent while struct borrowing it is live -> E0405
        let drop_referent = r#"
            type StrHolder { r: &String }
            fn main() {
                let s = string_from("hello");
                let h = StrHolder { r: &s };
                drop(s);
                print(string_len(h.r));
            }
        "#;
        let err = run_ownership(drop_referent).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0405"));
    }

    #[test]
    fn test_loop_break_and_continue_move_tracking() {
        // Move before break inside if, then use after loop -> E0402
        let break_use_after = r#"
            fn consume(s: String) { print(s); }
            fn main() {
                let s = string_from("a");
                var i = 0;
                while i < 3 {
                    if i == 1 {
                        consume(s);
                        break;
                    }
                    i = i + 1;
                }
                print(s);
            }
        "#;
        let err = run_ownership(break_use_after).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0401" || d.code == "E0402"));

        // Move before continue inside if -> next iteration sees possible move (E0402)
        let continue_next_iter = r#"
            fn consume(s: String) { print(s); }
            fn main() {
                let s = string_from("a");
                var i = 0;
                while i < 3 {
                    if i == 1 {
                        consume(s);
                        continue;
                    }
                    i = i + 1;
                }
            }
        "#;
        let err = run_ownership(continue_next_iter).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0401" || d.code == "E0402"));

        // Move before break inside for-range, then use after loop -> E0402
        let for_break_use_after = r#"
            fn consume(s: String) { print(s); }
            fn main() {
                let s = string_from("a");
                for i in 0..3 {
                    if i == 1 {
                        consume(s);
                        break;
                    }
                }
                print(s);
            }
        "#;
        let err = run_ownership(for_break_use_after).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0401" || d.code == "E0402"));

        // Re-initializing before continue keeps loop valid
        let reinit_before_continue = r#"
            fn consume(s: String) { print(s); }
            fn main() {
                var s = string_from("first");
                var i = 0;
                while i < 3 {
                    if i == 1 {
                        consume(s);
                        s = string_from("second");
                        continue;
                    }
                    i = i + 1;
                }
                print(s);
            }
        "#;
        assert!(run_ownership(reinit_before_continue).is_ok());

        // Borrow created inside loop does not leak past break
        let break_releases_inner_borrow = r#"
            fn main() {
                var x = 1;
                var i = 0;
                while i < 3 {
                    let r = &x;
                    if i == 1 {
                        print(*r);
                        break;
                    }
                    i = i + 1;
                }
                x = 2;
                print(x);
            }
        "#;
        assert!(run_ownership(break_releases_inner_borrow).is_ok());
    }

    #[test]
    fn test_reference_reassignment_releases_old_and_borrows_new() {
        // After `r = &y`, `x` is released and can be mutated
        let release_old_ok = r#"
            fn main() {
                var x = 1;
                var y = 2;
                var r = &x;
                r = &y;
                x = 10;
                print(*r);
                print(x);
            }
        "#;
        assert!(run_ownership(release_old_ok).is_ok());

        // After `r = &y`, `y` is now borrowed and cannot be mutated (E0405)
        let enforce_new_mut = r#"
            fn main() {
                var x = 1;
                var y = 2;
                var r = &x;
                r = &y;
                y = 20;
                print(*r);
            }
        "#;
        let err = run_ownership(enforce_new_mut).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0405"));

        // After `r = &y`, `y` cannot be mutably borrowed (E0404)
        let enforce_new_borrow = r#"
            fn main() {
                var x = 1;
                var y = 2;
                var r = &x;
                r = &y;
                let ry = &mut y;
                print(*r);
                print(*ry);
            }
        "#;
        let err = run_ownership(enforce_new_borrow).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0404"));

        // Reassigning `r` to inner-scope local `&y` -> E0407
        let dangling_reassign = r#"
            fn main() {
                var x = 1;
                var r = &x;
                if true {
                    let y = 2;
                    r = &y;
                }
                print(*r);
            }
        "#;
        let err = run_ownership(dangling_reassign).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0407"));
    }

    #[test]
    fn test_direct_and_indirect_vec_element_borrow_blocks_push() {
        // Direct borrow of Vec element blocks `push` -> E0404
        let direct_src = r#"
            fn main() {
                var v = vec_new<i32>();
                v.push(10);
                let r = &v[0];
                v.push(20);
                print(*r);
            }
        "#;
        let err = run_ownership(direct_src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0404"));

        // Indirect borrow through ref-returning function blocks `push` -> E0404
        let indirect_src = r#"
            fn id_ref(x: &i32) -> &i32 { return x; }
            fn main() {
                var v = vec_new<i32>();
                v.push(10);
                let r = id_ref(&v[0]);
                v.push(20);
                print(*r);
            }
        "#;
        let err = run_ownership(indirect_src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0404"));

        // Method returning `&self` field blocks mutating receiver while borrow is live -> E0405
        let method_ref_src = r#"
            type BoxVal { val: i32 }
            impl BoxVal {
                fn get_ref(&self) -> &i32 { return &self.val; }
            }
            fn main() {
                var b = BoxVal { val: 7 };
                let r = b.get_ref();
                b.val = 9;
                print(*r);
            }
        "#;
        let err = run_ownership(method_ref_src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0405"));
    }

    #[test]
    fn test_e0406_suggests_var_for_local_let_only() {
        let tinfo = TypeInfo::default();
        let mut checker = OwnershipChecker::new(&tinfo);
        let let_span = Span::new(10, 13, 2, 5);
        let err_span = Span::new(25, 31, 3, 5);
        let local_vs = VarState {
            ty: Type::I32,
            mutable: false,
            decl_id: None,
            decl_depth: 1,
            is_param: false,
            is_actor_state: false,
            let_span: Some(let_span),
            init: InitState::Owned,
            moved_fields: HashMap::new(),
            borrows: Vec::new(),
            borrows_from: Vec::new(),
        };
        checker.error_immutable_e0406("cannot assign to immutable variable 'x'", err_span, "x", &local_vs);
        let param_vs = VarState {
            is_param: true,
            ..local_vs.clone()
        };
        checker.error_immutable_e0406("cannot borrow immutable variable 'p' as mutable", err_span, "p", &param_vs);

        let diags = checker.diagnostics.into_vec();
        assert_eq!(diags.len(), 2);
        assert_eq!(diags[0].code, "E0406");
        assert_eq!(diags[0].suggestions.len(), 1);
        assert_eq!(diags[0].suggestions[0].span, let_span);
        assert_eq!(diags[0].suggestions[0].replacement, "var");
        assert_eq!(diags[1].code, "E0406");
        assert!(diags[1].suggestions.is_empty());
    }

    #[test]
    fn test_e0401_and_e0402_suggest_clone_at_move_site() {
        for (src, expected_code) in [
            (
                "fn consume(s: String) { print(s); } fn main() { let s = string_from(\"hi\"); consume(s); consume(s); }",
                "E0401",
            ),
            (
                "fn consume(s: String) { print(s); } fn main() { let s = string_from(\"hi\"); if true { consume(s); } consume(s); }",
                "E0402",
            ),
            (
                "fn consume(s: String) { print(s); } fn main() { let s = string_from(\"hi\"); for i in 0..3 { consume(s); } }",
                "E0402",
            ),
        ] {
            let err = run_ownership(src).expect_err(&format!("expected {expected_code} for `{src}`"));
            let diag = err
                .iter()
                .find(|d| d.code == expected_code)
                .unwrap_or_else(|| panic!("expected {expected_code} for `{src}`, got {err:?}"));
            assert_eq!(diag.suggestions.len(), 1, "got {diag:?}");
            let fixed =
                crate::diagnostics::apply_suggested_edits(src, &diag.suggestions).unwrap();
            assert!(
                fixed.contains("consume(s.clone())"),
                "expected cloned call in `{fixed}`"
            );
            assert!(
                run_ownership(&fixed).is_ok(),
                "expected fixed source `{fixed}` to pass ownership check, got {:?}",
                run_ownership(&fixed).err()
            );
        }

        // Move-only `Future<T>` must NOT suggest `.clone()`.
        let fut_src = r#"
            async fn make() -> i32 { return 1; }
            fn take(f: Future<i32>) {}
            fn main() {
                let f = make();
                take(f);
                take(f);
            }
        "#;
        let err = run_ownership(fut_src).unwrap_err();
        let diag = err.iter().find(|d| d.code == "E0401").expect("expected E0401");
        assert!(
            diag.suggestions.is_empty(),
            "unexpected clone suggestion for Future: {diag:?}"
        );
    }

    #[test]
    fn test_e0409_deref_index_and_field_suggest_clone() {
        let deref_src = "fn main() { let s = string_from(\"hi\"); let r = &s; let t = *r; print(t); }";
        let err = run_ownership(deref_src).unwrap_err();
        let diag = err.iter().find(|d| d.code == "E0409").expect("expected E0409");
        let fixed = crate::diagnostics::apply_suggested_edits(deref_src, &diag.suggestions).unwrap();
        assert!(fixed.contains("(*r).clone()"), "got `{fixed}`");
        assert!(run_ownership(&fixed).is_ok(), "got {:?}", run_ownership(&fixed).err());

        let index_src = "fn main() { var v = vec_new<String>(); v.push(string_from(\"hi\")); let t = v[0]; print(t); }";
        let err = run_ownership(index_src).unwrap_err();
        let diag = err.iter().find(|d| d.code == "E0409").expect("expected E0409");
        let fixed = crate::diagnostics::apply_suggested_edits(index_src, &diag.suggestions).unwrap();
        assert!(fixed.contains("v[0].clone()"), "got `{fixed}`");
        assert!(run_ownership(&fixed).is_ok(), "got {:?}", run_ownership(&fixed).err());

        let field_src = "type Pair { name: String, other: String } fn main() { let p = Pair { name: string_from(\"a\"), other: string_from(\"b\") }; let r = &p; let t = p.name; print(t); print(r.other); }";
        let err = run_ownership(field_src).unwrap_err();
        let diag = err.iter().find(|d| d.code == "E0409").expect("expected E0409");
        let fixed = crate::diagnostics::apply_suggested_edits(field_src, &diag.suggestions).unwrap();
        assert!(fixed.contains("p.name.clone()"), "got `{fixed}`");
        assert!(run_ownership(&fixed).is_ok(), "got {:?}", run_ownership(&fixed).err());
    }

    #[test]
    fn test_match_guard_borrows_without_consuming_and_while_let() {
        let src = r#"
            enum Msg { Text(String), Empty }
            fn handle(m: Msg) -> i32 {
                match m {
                    Msg::Text(s) if string_len(&s) > 0 => {
                        let out = string_len(&s) as i32;
                        print(s);
                        return out;
                    },
                    Msg::Text(s) => {
                        print(s);
                        return 0;
                    },
                    Msg::Empty => {
                        return -1;
                    },
                }
            }
            fn drain(m: &Msg) {
                while let Msg::Text(s) = m {
                    print(s);
                    break;
                }
            }
            fn main() {
                print(handle(Msg::Text(string_from("ok"))));
                let empty = Msg::Empty;
                drain(&empty);
            }
        "#;
        assert!(run_ownership(src).is_ok(), "got {:?}", run_ownership(src).err());
    }

    #[test]
    fn test_foreach_iterable_borrow_blocks_mutation_allows_read() {
        // Mutating a borrowed Vec inside `for x in &vec` must be rejected (E0404/E0405).
        let mut_inside = r#"
            fn main() {
                var items = vec_new<i32>();
                items.push(1);
                for x in &items {
                    items.push(*x);
                }
            }
        "#;
        let err = run_ownership(mut_inside).unwrap_err();
        assert!(
            err.iter().any(|d| d.code == "E0404" || d.code == "E0405"),
            "expected E0404/E0405, got {err:?}"
        );

        // Reading the borrowed Vec immutably inside `for x in &vec` and mutating after exit is allowed.
        let read_inside_and_mut_after = r#"
            fn main() {
                var items = vec_new<i32>();
                items.push(1);
                for x in &items {
                    let n = items.len();
                    print(*x + (n as i32));
                }
                items.push(2);
            }
        "#;
        assert!(
            run_ownership(read_inside_and_mut_after).is_ok(),
            "got {:?}",
            run_ownership(read_inside_and_mut_after).err()
        );

        // Breaking out of `for x in &vec` releases the iterable borrow cleanly.
        let break_releases = r#"
            fn main() {
                var items = vec_new<i32>();
                items.push(1);
                for x in &items {
                    if *x == 1 {
                        break;
                    }
                }
                items.push(2);
            }
        "#;
        assert!(
            run_ownership(break_releases).is_ok(),
            "got {:?}",
            run_ownership(break_releases).err()
        );
    }

    #[test]
    fn test_loop_fixpoint_three_step_chain() {
        // 3-step chained move across loop iterations: a -> b -> c
        let move_chain = r#"
            fn consume(s: String) { print(s); }
            fn main() {
                var a = string_from("a");
                var b = string_from("b");
                var c = string_from("c");
                var i = 0;
                while i < 5 {
                    consume(c);
                    c = b;
                    b = a;
                    i = i + 1;
                }
            }
        "#;
        let err = run_ownership(move_chain).unwrap_err();
        assert!(
            err.iter().any(|d| d.code == "E0401" || d.code == "E0402"),
            "expected E0401/E0402, got {err:?}"
        );

        // 3-step chained ref reassignment requires >2 passes to propagate `a` into `r3`.
        let ref_chain = r#"
            fn main() {
                var a = 1;
                var b = 2;
                var c = 3;
                let r1 = &a;
                var r2 = &b;
                var r3 = &c;
                var i = 0;
                while i < 5 {
                    r3 = r2;
                    r2 = r1;
                    i = i + 1;
                }
                a = 10;
                print(*r3);
            }
        "#;
        let err = run_ownership(ref_chain).unwrap_err();
        assert!(
            err.iter().any(|d| d.code == "E0405"),
            "expected E0405 from 3-step ref chain fixpoint, got {err:?}"
        );
    }

    #[test]
    fn test_deref_assignment_mutability_and_lifetime() {
        // Writing through mutable `&mut T` is accepted.
        let mut_ok = r#"
            fn main() {
                var x = 1;
                let r = &mut x;
                *r = 42;
                print(*r);
            }
        "#;
        assert!(
            run_ownership(mut_ok).is_ok(),
            "got {:?}",
            run_ownership(mut_ok).err()
        );

        // Writing through immutable `&T` is rejected by OwnershipChecker directly with E0406
        // (and TypeChecker also rejects it earlier with E0308).
        let immut_src = r#"
            fn main() {
                var x = 1;
                let r = &x;
                *r = 42;
            }
        "#;
        let tokens = Lexer::new(immut_src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let mut tinfo = TypeInfo::default();
        // Record `r: &i32` on the deref operand ExprKind::Ident("r") in `*r = 42;`.
        if let Declaration::Function(f) = &prog.declarations[0] {
            if let StmtKind::Assign { target, .. } = &f.body[2].kind {
                if let ExprKind::Unary { operand, .. } = &target.kind {
                    tinfo.expr_types.insert(
                        operand.id,
                        Type::Ref {
                            mutable: false,
                            inner: Box::new(Type::I32),
                        },
                    );
                }
            }
        }
        let err = OwnershipChecker::new(&tinfo).check(&prog).unwrap_err();
        assert!(
            err.iter().any(|d| d.code == "E0406"),
            "expected E0406 for immutable deref assign, got {err:?}"
        );

        // Assigning a shorter-lived local reference through `*r = &local` is rejected (E0407).
        let dangling_deref = r#"
            fn main() {
                var x = 1;
                var p = &x;
                let r = &mut p;
                if true {
                    let local = 2;
                    *r = &local;
                }
                print(**r);
            }
        "#;
        let err = run_ownership(dangling_deref).unwrap_err();
        assert!(
            err.iter().any(|d| d.code == "E0407"),
            "expected E0407 for dangling deref assign, got {err:?}"
        );
    }
}
