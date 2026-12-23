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
    pub partial_moved_vars: HashMap<String, Vec<(String, Type)>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum InitState {
    Owned,
    Moved { at: Span, reason: String },
    MaybeMoved { at: Span, reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BorrowEntry {
    borrower: Option<String>, // None = temporary borrow during expression/call
    mutable: bool,
    span: Span,
}

#[derive(Debug, Clone)]
struct VarState {
    ty: Type,
    mutable: bool,
    decl_depth: usize,
    is_param: bool,
    is_actor_state: bool,
    init: InitState,
    moved_fields: HashMap<String, InitState>,
    borrows: Vec<BorrowEntry>,
    /// If this variable holds a reference, the `(target_var, target_decl_depth)` it borrows from.
    borrows_from: Option<(String, usize)>,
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
}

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
        });
    }

    fn exit_scope(&mut self, type_info: &TypeInfo) -> Vec<(String, Type)> {
        let mut drops = Vec::new();
        if let Some(frame) = self.scopes.pop() {
            // Release all borrows owned by variables leaving this scope
            let dying_names: HashSet<&String> = frame.vars.keys().collect();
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
        borrows_from: Option<(String, usize)>,
    ) {
        self.bind_with_actor(name, ty, mutable, is_param, false, borrows_from);
    }

    fn bind_with_actor(
        &mut self,
        name: String,
        ty: Type,
        mutable: bool,
        is_param: bool,
        is_actor_state: bool,
        borrows_from: Option<(String, usize)>,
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
                    decl_depth: depth,
                    is_param,
                    is_actor_state,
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
        let shared = self.scopes.len().min(other.scopes.len());
        for i in 0..shared {
            for (name, self_var) in self.scopes[i].vars.iter_mut() {
                if let Some(other_var) = other.scopes[i].vars.get(name) {
                    self_var.init = join_init(&self_var.init, &other_var.init);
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
                        if !matches!(joined, InitState::Owned) {
                            merged_fields.insert(key, joined);
                        }
                    }
                    self_var.moved_fields = merged_fields;
                    // Merge any surviving borrows
                    for ob in &other_var.borrows {
                        if !self_var.borrows.contains(ob) {
                            self_var.borrows.push(ob.clone());
                        }
                    }
                }
            }
        }
    }
}

fn join_init(a: &InitState, b: &InitState) -> InitState {
    match (a, b) {
        (InitState::Owned, InitState::Owned) => InitState::Owned,
        (InitState::Moved { at, reason }, InitState::Moved { .. }) => InitState::Moved {
            at: *at,
            reason: reason.clone(),
        },
        (InitState::Owned, InitState::Moved { at, reason })
        | (InitState::Moved { at, reason }, InitState::Owned)
        | (InitState::MaybeMoved { at, reason }, _)
        | (_, InitState::MaybeMoved { at, reason }) => InitState::MaybeMoved {
            at: *at,
            reason: reason.clone(),
        },
    }
}

pub struct OwnershipChecker<'a> {
    type_info: &'a TypeInfo,
    plan: DropPlan,
    diagnostics: DiagnosticBag,
    /// Interprocedural summary: function name -> sorted parameter indices whose references may be returned.
    fn_ref_param_returns: HashMap<String, Vec<usize>>,
}

impl<'a> OwnershipChecker<'a> {
    pub fn new(type_info: &'a TypeInfo) -> Self {
        Self {
            type_info,
            plan: DropPlan::default(),
            diagnostics: DiagnosticBag::new(),
            fn_ref_param_returns: HashMap::new(),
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

    /// Pre-pass computing which reference parameter indices can flow into each function's return value.
    fn compute_fn_ref_param_returns(&mut self, program: &Program) {
        let ref_fns: Vec<&FunctionDecl> = program
            .declarations
            .iter()
            .filter_map(|d| match d {
                Declaration::Function(f) if matches!(f.return_type, Type::Ref { .. }) => Some(f),
                _ => None,
            })
            .collect();

        if ref_fns.is_empty() {
            return;
        }

        // Fixed-point loop to propagate summaries across chained calls (bounded for safety).
        for _ in 0..=ref_fns.len() {
            let mut changed = false;
            for func in &ref_fns {
                let mut param_indices: HashMap<String, HashSet<usize>> = HashMap::new();
                for (idx, p) in func.params.iter().enumerate() {
                    if matches!(p.ty, Type::Ref { .. }) {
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
                if self.fn_ref_param_returns.get(&func.name) != Some(&sorted) {
                    self.fn_ref_param_returns.insert(func.name.clone(), sorted);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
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

    fn collect_expr_ref_params(
        &self,
        expr: &Expression,
        param_indices: &HashMap<String, HashSet<usize>>,
    ) -> HashSet<usize> {
        match &expr.kind {
            ExprKind::Ident(name) => param_indices.get(name).cloned().unwrap_or_default(),
            ExprKind::Borrow { operand, .. }
            | ExprKind::FieldAccess {
                receiver: operand, ..
            }
            | ExprKind::TupleIndex {
                receiver: operand, ..
            }
            | ExprKind::Index {
                target: operand, ..
            }
            | ExprKind::Unary { operand, .. } => {
                self.collect_expr_ref_params(operand, param_indices)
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
            _ => HashSet::new(),
        }
    }

    fn check_function(&mut self, func: &FunctionDecl, actor_name: Option<&str>) {
        let mut state = FlowState::new();
        state.enter_scope(); // scope 0: parameters & actor state

        if let Some(aname) = actor_name {
            if let Some(ai) = self.type_info.actors.get(aname) {
                for (sname, sty, smutable) in &ai.state_vars {
                    state.bind_with_actor(sname.clone(), sty.clone(), *smutable, true, true, None);
                }
            }
        }

        for p in &func.params {
            let p_mut = matches!(p.ty, Type::Ref { mutable: true, .. });
            state.bind(p.name.clone(), p.ty.clone(), p_mut, true, None);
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
        state: &mut FlowState,
    ) {
        if let Type::Tuple(elems) = ty {
            for (pat, elem_ty) in pats.iter().zip(elems.iter()) {
                match pat {
                    TuplePattern::Wildcard => {}
                    TuplePattern::Ident { name, mutable } => {
                        state.bind(name.clone(), elem_ty.clone(), *mutable, false, None);
                    }
                    TuplePattern::Tuple(inner) => {
                        self.bind_tuple_pattern_ownership(inner, elem_ty, state);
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
                        state.bind(bname.clone(), bty.clone(), false, false, None);
                    }
                }
            }
            MatchPattern::Ident(name) => {
                if name != "_" {
                    state.bind(name.clone(), ty.clone(), false, false, None);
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
                state.bind(name.clone(), ty, *mutable, false, borrows_from);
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
                    self.bind_tuple_pattern_ownership(bindings, &tuple_ty, state);
                }
                false
            }
            StmtKind::Assign { target, value } => {
                // Evaluate RHS first
                let rhs_borrow = self.extract_borrow_source(value, state);
                self.check_expr(value, true, state, record_plan);
                state.release_temp_borrows();

                match &target.kind {
                    ExprKind::Ident(var_name) => {
                        if let Some(vs) = state.lookup(var_name).cloned() {
                            if !vs.mutable {
                                self.error_with_hint(
                                    "E0406",
                                    format!("cannot assign to immutable variable '{}'", var_name),
                                    stmt.span,
                                    format!("declare '{}' as mutable using 'var' instead of 'let'", var_name),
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
                            // Check lifetime if assigning a reference into an outer variable
                            if let Some((ref src_name, src_depth)) = rhs_borrow {
                                if src_depth > vs.decl_depth {
                                    self.error_with_hint(
                                        "E0407",
                                        format!(
                                            "borrowed value '{}' does not live long enough to be assigned to '{}'",
                                            src_name, var_name
                                        ),
                                        stmt.span,
                                        format!(
                                            "assign an owned value (e.g. '{}.clone()') instead, or ensure '{}' outlives '{}'",
                                            src_name, src_name, var_name
                                        ),
                                    );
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
                            // Re-initialization restores Owned state!
                            if let Some(vmut) = state.lookup_mut(var_name) {
                                vmut.init = InitState::Owned;
                                vmut.moved_fields.clear();
                                vmut.borrows_from = rhs_borrow;
                            }
                        }
                    }
                    ExprKind::Unary {
                        op: UnaryOp::Deref,
                        operand,
                    } => {
                        self.check_expr(operand, false, state, record_plan);
                        state.release_temp_borrows();
                    }
                    ExprKind::FieldAccess { receiver, field } => {
                        if let ExprKind::Ident(var_name) = &receiver.kind {
                            self.check_place_write_field(var_name, stmt.span, state);
                            if let Some(vmut) = state.lookup_mut(var_name) {
                                vmut.moved_fields.remove(field);
                            }
                        } else {
                            self.check_place_write(receiver, stmt.span, state);
                        }
                    }
                    ExprKind::TupleIndex { receiver, index } => {
                        if let ExprKind::Ident(var_name) = &receiver.kind {
                            let field_key = index.to_string();
                            self.check_place_write_field(var_name, stmt.span, state);
                            if let Some(vmut) = state.lookup_mut(var_name) {
                                vmut.moved_fields.remove(&field_key);
                            }
                        } else {
                            self.check_place_write(receiver, stmt.span, state);
                        }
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
                self.check_expr(condition, false, state, record_plan);
                state.release_temp_borrows();

                // Pass 1 through loop body
                let pre_loop = state.clone();
                let mut iter_state = state.clone();
                let body_depth = iter_state.depth();
                iter_state.loop_depths.push(body_depth);
                iter_state.enter_scope();
                self.check_stmts(body, &mut iter_state, record_plan);
                let body_drops = iter_state.exit_scope(self.type_info);
                iter_state.loop_depths.pop();
                if record_plan {
                    self.plan.block_exit_drops.insert((stmt.id, 0), body_drops);
                }

                // Join entry state with post-iteration state and check iteration 2 (fixed-point!)
                let mut joined = pre_loop.clone();
                joined.join_from(&iter_state);

                let mut second_pass = joined.clone();
                self.check_expr(condition, false, &mut second_pass, false);
                second_pass.release_temp_borrows();
                second_pass.loop_depths.push(second_pass.depth());
                second_pass.enter_scope();
                self.check_stmts(body, &mut second_pass, false);
                second_pass.exit_scope(self.type_info);
                second_pass.loop_depths.pop();

                *state = joined;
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

                let pre_loop = state.clone();
                let mut iter_state = state.clone();
                let body_depth = iter_state.depth();
                iter_state.loop_depths.push(body_depth);
                iter_state.enter_scope();
                iter_state.bind(variable.clone(), iter_ty.clone(), false, false, None);
                self.check_stmts(body, &mut iter_state, record_plan);
                let body_drops = iter_state.exit_scope(self.type_info);
                iter_state.loop_depths.pop();
                if record_plan {
                    self.plan.block_exit_drops.insert((stmt.id, 0), body_drops);
                }

                // Second iteration check for outer variables moved inside loop
                let mut joined = pre_loop;
                joined.join_from(&iter_state);
                let mut second_pass = joined.clone();
                second_pass.loop_depths.push(second_pass.depth());
                second_pass.enter_scope();
                second_pass.bind(variable.clone(), iter_ty, false, false, None);
                self.check_stmts(body, &mut second_pass, false);
                second_pass.exit_scope(self.type_info);
                second_pass.loop_depths.pop();

                *state = joined;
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
                // Borrow the iterable for the duration of the loop if it's a reference borrow
                let it_borrows = self.extract_borrow_source(iterable, state);
                self.check_expr(iterable, false, state, record_plan);
                state.release_temp_borrows();

                let item_ty = self
                    .type_info
                    .var_types
                    .get(&stmt.id)
                    .cloned()
                    .unwrap_or(Type::I32);
                let item_mut = matches!(item_ty, Type::Ref { mutable: true, .. });

                let pre_loop = state.clone();
                let mut iter_state = state.clone();
                let body_depth = iter_state.depth();
                iter_state.loop_depths.push(body_depth);
                iter_state.enter_scope();
                iter_state.bind(variable.clone(), item_ty.clone(), item_mut, false, it_borrows.clone());
                self.check_stmts(body, &mut iter_state, record_plan);
                let body_drops = iter_state.exit_scope(self.type_info);
                iter_state.loop_depths.pop();
                if record_plan {
                    self.plan.block_exit_drops.insert((stmt.id, 0), body_drops);
                }

                // Second iteration fixed-point check for outer variables moved inside loop
                let mut joined = pre_loop;
                joined.join_from(&iter_state);
                let mut second_pass = joined.clone();
                second_pass.loop_depths.push(second_pass.depth());
                second_pass.enter_scope();
                second_pass.bind(variable.clone(), item_ty, item_mut, false, it_borrows);
                self.check_stmts(body, &mut second_pass, false);
                second_pass.exit_scope(self.type_info);
                second_pass.loop_depths.pop();

                *state = joined;
                false
            }
            StmtKind::Return(opt_expr) => {
                let mut returned_var: Option<String> = None;
                if let Some(expr) = opt_expr {
                    // Check for dangling reference return (direct, via local binding, or interprocedural)!
                    for (src_name, src_depth) in self.extract_borrow_sources(expr, state) {
                        if let Some(vs) = state.lookup(&src_name) {
                            if !vs.is_param && src_depth > 0 {
                                let msg = if let ExprKind::Call { callee, .. } = &expr.kind {
                                    format!(
                                        "cannot return reference derived from local variable '{}' via call to '{}'",
                                        src_name, callee
                                    )
                                } else {
                                    format!(
                                        "cannot return reference to local variable '{}' (dangling reference)",
                                        src_name
                                    )
                                };
                                self.error_with_hint(
                                    "E0407",
                                    msg,
                                    expr.span,
                                    format!(
                                        "return an owned value (e.g. '{}.clone()') instead of a reference to local '{}', or borrow a value that outlives this function",
                                        src_name, src_name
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
            StmtKind::Break | StmtKind::Continue => {
                if record_plan {
                    if let Some(&loop_depth) = state.loop_depths.last() {
                        let drops = state.collect_drops_down_to(loop_depth, self.type_info, None);
                        self.plan.early_exit_drops.insert(stmt.id, drops);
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

    /// Evaluates the RHS of `let/var name = expr;`, attaching any persistent borrow to `name`.
    fn check_expr_for_binding(
        &mut self,
        expr: &Expression,
        binding_name: &str,
        state: &mut FlowState,
        record_plan: bool,
    ) -> Option<(String, usize)> {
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
                return Some((target_name, target_depth));
            }
        }
        let borrowed = self.extract_borrow_source(expr, state);
        self.check_expr(expr, true, state, record_plan);
        borrowed
    }

    fn extract_borrow_source(
        &self,
        expr: &Expression,
        state: &FlowState,
    ) -> Option<(String, usize)> {
        self.extract_borrow_sources(expr, state)
            .into_iter()
            .max_by_key(|(_, depth)| *depth)
    }

    fn extract_borrow_sources(
        &self,
        expr: &Expression,
        state: &FlowState,
    ) -> Vec<(String, usize)> {
        match &expr.kind {
            ExprKind::Borrow { operand, .. } => {
                self.place_root_var(operand, state).into_iter().collect()
            }
            ExprKind::Ident(name) => state
                .lookup(name)
                .and_then(|vs| vs.borrows_from.clone())
                .into_iter()
                .collect(),
            ExprKind::Call { callee, args, .. } => {
                let mut sources = Vec::new();
                if let Some(param_indices) = self.fn_ref_param_returns.get(callee) {
                    for &idx in param_indices {
                        if let Some(arg) = args.get(idx) {
                            for src in self.extract_borrow_sources(arg, state) {
                                if !sources.contains(&src) {
                                    sources.push(src);
                                }
                            }
                        }
                    }
                }
                sources
            }
            ExprKind::If {
                then_expr,
                else_expr,
                ..
            } => {
                let mut sources = self.extract_borrow_sources(then_expr, state);
                for src in self.extract_borrow_sources(else_expr, state) {
                    if !sources.contains(&src) {
                        sources.push(src);
                    }
                }
                sources
            }
            ExprKind::Match { arms, .. } => {
                let mut sources = Vec::new();
                for arm in arms {
                    for src in self.extract_borrow_sources(&arm.value, state) {
                        if !sources.contains(&src) {
                            sources.push(src);
                        }
                    }
                }
                sources
            }
            _ => Vec::new(),
        }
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

    fn check_place_write_field(&mut self, name: &str, span: Span, state: &mut FlowState) {
        if let Some(vs) = state.lookup(name).cloned() {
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
                self.error_with_hint(
                    "E0406",
                    format!("cannot borrow immutable variable '{}' as mutable", target_name),
                    span,
                    format!(
                        "declare '{}' as mutable using 'var' instead of 'let'",
                        target_name
                    ),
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
            InitState::Moved { at, reason } => {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E0401",
                        format!("use of moved value '{}'", name),
                        Some(span),
                    )
                    .with_hint(format!(
                        "value was moved at line {} ({}); consider using '.clone()' or borrowing with '&{}'",
                        at.line, reason, name
                    )),
                );
                false
            }
            InitState::MaybeMoved { at, reason } => {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E0402",
                        format!("use of possibly-moved value '{}'", name),
                        Some(span),
                    )
                    .with_hint(format!(
                        "value may have been moved at line {} ({})",
                        at.line, reason
                    )),
                );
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
            Some(InitState::Moved { at, reason }) => {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E0401",
                        format!("use of moved value '{}.{}'", name, field_key),
                        Some(span),
                    )
                    .with_hint(format!(
                        "field was moved at line {} ({}); re-initialize '{}.{}' or use '.clone()'",
                        at.line, reason, name, field_key
                    )),
                );
                false
            }
            Some(InitState::MaybeMoved { at, reason }) => {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E0402",
                        format!("use of possibly-moved value '{}.{}'", name, field_key),
                        Some(span),
                    )
                    .with_hint(format!(
                        "field may have been moved at line {} ({}); re-initialize '{}.{}' before using it",
                        at.line, reason, name, field_key
                    )),
                );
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
            self.diagnostics.push(
                Diagnostic::error(code, format!("{} '{}'", msg_prefix, name), Some(span))
                    .with_hint(format!(
                        "field(s) {} moved at line {}; re-initialize them before using '{}' as a whole",
                        fields_str, first_at.line, name
                    )),
            );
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
                                vmut.moved_fields.insert(
                                    field_key.clone(),
                                    InitState::Moved {
                                        at: expr.span,
                                        reason: "partial move".to_string(),
                                    },
                                );
                            }
                            if record_plan {
                                self.plan
                                    .moved_field_exprs
                                    .insert(expr.id, (var_name.clone(), field_key));
                                self.plan
                                    .partial_moved_vars
                                    .insert(var_name.clone(), droppable_fields);
                            }
                            return;
                        }
                    }
                }
            }

            if is_tuple {
                self.error_with_hint(
                    "E0409",
                    format!(
                        "cannot partially move non-Copy tuple element of type '{}'; use '.clone()' or borrow '&'",
                        fty
                    ),
                    expr.span,
                    "destructure the tuple with 'let (a, _) = tuple;', or use '.clone()' / borrow '&tuple.0'",
                );
            } else {
                self.error_with_hint(
                    "E0409",
                    format!(
                        "cannot partially move non-Copy field of type '{}'; use '.clone()' or borrow '&'",
                        fty
                    ),
                    expr.span,
                    "use '.clone()' to get an owned copy or borrow the field with '&s.field'",
                );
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
                    if let Some(vmut) = state.lookup_mut(name) {
                        vmut.init = InitState::Moved {
                            at: expr.span,
                            reason: format!("moved '{}'", name),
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
                        if let Some(out_ty) = self.type_info.expr_types.get(&expr.id) {
                            if !out_ty.is_copy() {
                                self.error_with_hint(
                                    "E0409",
                                    format!(
                                        "cannot move out of dereference of type '{}'; use '.clone()'",
                                        out_ty
                                    ),
                                    expr.span,
                                    "use '.clone()' to take an owned copy or borrow instead of moving out of the dereference",
                                );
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
                    if let Some(ety) = self.type_info.expr_types.get(&expr.id) {
                        if !ety.is_copy() {
                            self.error_with_hint(
                                "E0409",
                                format!(
                                    "cannot move non-Copy element of type '{}' out of Vec index; use '.clone()', '&v[i]', or '.pop()'",
                                    ety
                                ),
                                expr.span,
                                "use '.clone()' to copy the element, borrow it with '&v[i]', or remove it with '.pop()'",
                            );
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
                    cl_state.bind(cap_name.clone(), cap_ty.clone(), false, true, None);
                }
                for p in params {
                    let p_mut = matches!(p.ty, Type::Ref { mutable: true, .. });
                    cl_state.bind(p.name.clone(), p.ty.clone(), p_mut, true, None);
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
}
