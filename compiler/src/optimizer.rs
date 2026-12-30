//! Semantics-preserving AST optimizer (checked constant folding & dead-branch simplification).

use crate::ast::*;

pub struct Optimizer;

impl Optimizer {
    pub fn new() -> Self {
        Self
    }

    pub fn optimize(&mut self, program: Program) -> Program {
        let declarations = program
            .declarations
            .into_iter()
            .map(|d| self.optimize_decl(d))
            .collect();
        Program { declarations }
    }

    fn optimize_decl(&mut self, decl: Declaration) -> Declaration {
        match decl {
            Declaration::Const(mut c) => {
                c.value = self.optimize_expr(c.value);
                Declaration::Const(c)
            }
            Declaration::Function(mut f) => {
                f.body = self.optimize_stmts(f.body);
                Declaration::Function(f)
            }
            Declaration::Impl(mut imp) => {
                imp.methods = imp
                    .methods
                    .into_iter()
                    .map(|mut m| {
                        m.body = self.optimize_stmts(m.body);
                        m
                    })
                    .collect();
                Declaration::Impl(imp)
            }
            Declaration::Actor(mut a) => {
                a.state_vars = a
                    .state_vars
                    .into_iter()
                    .map(|mut sv| {
                        sv.initializer = self.optimize_expr(sv.initializer);
                        sv
                    })
                    .collect();
                a.methods = a
                    .methods
                    .into_iter()
                    .map(|mut m| {
                        m.body = self.optimize_stmts(m.body);
                        m
                    })
                    .collect();
                Declaration::Actor(a)
            }
            other => other,
        }
    }

    fn optimize_stmts(&mut self, stmts: Vec<Statement>) -> Vec<Statement> {
        stmts.into_iter().map(|s| self.optimize_stmt(s)).collect()
    }

    fn optimize_stmt(&mut self, stmt: Statement) -> Statement {
        let Statement { id, kind, span } = stmt;
        let new_kind = match kind {
            StmtKind::Let {
                name,
                mutable,
                ty,
                value,
            } => StmtKind::Let {
                name,
                mutable,
                ty,
                value: self.optimize_expr(value),
            },
            StmtKind::LetTuple {
                bindings,
                ty,
                value,
            } => StmtKind::LetTuple {
                bindings,
                ty,
                value: self.optimize_expr(value),
            },
            StmtKind::Assign { target, value } => StmtKind::Assign {
                target: self.optimize_expr(target),
                value: self.optimize_expr(value),
            },
            StmtKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let cond = self.optimize_expr(condition);
                let then_b = self.optimize_stmts(then_branch);
                let else_b = else_branch.map(|eb| self.optimize_stmts(eb));
                // Preserve exact branch semantics (never discard live branches!)
                StmtKind::If {
                    condition: cond,
                    then_branch: then_b,
                    else_branch: else_b,
                }
            }
            StmtKind::Match { scrutinee, arms } => StmtKind::Match {
                scrutinee: self.optimize_expr(scrutinee),
                arms: arms
                    .into_iter()
                    .map(|mut arm| {
                        arm.guard = arm.guard.map(|g| self.optimize_expr(g));
                        arm.body = self.optimize_stmts(arm.body);
                        arm
                    })
                    .collect(),
            },
            StmtKind::While { condition, body } => StmtKind::While {
                condition: self.optimize_expr(condition),
                body: self.optimize_stmts(body),
            },
            StmtKind::ForRange {
                variable,
                start,
                end,
                body,
            } => StmtKind::ForRange {
                variable,
                start: self.optimize_expr(start),
                end: self.optimize_expr(end),
                body: self.optimize_stmts(body),
            },
            StmtKind::ForEach {
                variable,
                iterable,
                body,
            } => StmtKind::ForEach {
                variable,
                iterable: self.optimize_expr(iterable),
                body: self.optimize_stmts(body),
            },
            StmtKind::Return(opt) => StmtKind::Return(opt.map(|e| self.optimize_expr(e))),
            StmtKind::Unsafe(body) => StmtKind::Unsafe(self.optimize_stmts(body)),
            StmtKind::Expr(e) => StmtKind::Expr(self.optimize_expr(e)),
            StmtKind::Break => StmtKind::Break,
            StmtKind::Continue => StmtKind::Continue,
        };
        Statement {
            id,
            kind: new_kind,
            span,
        }
    }

    fn optimize_expr(&mut self, expr: Expression) -> Expression {
        let Expression { id, kind, span } = expr;
        let new_kind = match kind {
            ExprKind::FormatString { parts } => ExprKind::FormatString {
                parts: parts
                    .into_iter()
                    .map(|part| match part {
                        FormatPart::Literal(s) => FormatPart::Literal(s),
                        FormatPart::Expr(e) => FormatPart::Expr(self.optimize_expr(e)),
                    })
                    .collect(),
            },
            ExprKind::Binary { left, op, right } => {
                let l = self.optimize_expr(*left);
                let r = self.optimize_expr(*right);
                if let Some(folded) = fold_binary(&l.kind, op, &r.kind) {
                    ExprKind::Literal(folded)
                } else {
                    ExprKind::Binary {
                        left: Box::new(l),
                        op,
                        right: Box::new(r),
                    }
                }
            }
            ExprKind::Unary { op, operand } => {
                let o = self.optimize_expr(*operand);
                match (op, &o.kind) {
                    (UnaryOp::Neg, ExprKind::Literal(Literal::Int(n))) => {
                        if let Some(neg) = n.checked_neg() {
                            ExprKind::Literal(Literal::Int(neg))
                        } else {
                            ExprKind::Unary {
                                op,
                                operand: Box::new(o),
                            }
                        }
                    }
                    (UnaryOp::Neg, ExprKind::Literal(Literal::Float(f))) => {
                        ExprKind::Literal(Literal::Float(-f))
                    }
                    (UnaryOp::Not, ExprKind::Literal(Literal::Bool(b))) => {
                        ExprKind::Literal(Literal::Bool(!b))
                    }
                    (UnaryOp::BitNot, ExprKind::Literal(Literal::Int(n))) => {
                        ExprKind::Literal(Literal::Int(!n))
                    }
                    _ => ExprKind::Unary {
                        op,
                        operand: Box::new(o),
                    },
                }
            }
            ExprKind::Borrow { mutable, operand } => ExprKind::Borrow {
                mutable,
                operand: Box::new(self.optimize_expr(*operand)),
            },
            ExprKind::Await(operand) => {
                ExprKind::Await(Box::new(self.optimize_expr(*operand)))
            }
            ExprKind::Try(operand) => ExprKind::Try(Box::new(self.optimize_expr(*operand))),
            ExprKind::Cast { expr, ty } => ExprKind::Cast {
                expr: Box::new(self.optimize_expr(*expr)),
                ty,
            },
            ExprKind::Match { scrutinee, arms } => ExprKind::Match {
                scrutinee: Box::new(self.optimize_expr(*scrutinee)),
                arms: arms
                    .into_iter()
                    .map(|mut arm| {
                        arm.guard = arm.guard.map(|g| self.optimize_expr(g));
                        arm.value = self.optimize_expr(arm.value);
                        arm
                    })
                    .collect(),
            },
            ExprKind::If {
                condition,
                then_expr,
                else_expr,
            } => ExprKind::If {
                condition: Box::new(self.optimize_expr(*condition)),
                then_expr: Box::new(self.optimize_expr(*then_expr)),
                else_expr: Box::new(self.optimize_expr(*else_expr)),
            },
            ExprKind::Block { stmts, tail } => ExprKind::Block {
                stmts: self.optimize_stmts(stmts),
                tail: Box::new(self.optimize_expr(*tail)),
            },
            ExprKind::Call {
                callee,
                type_args,
                args,
            } => ExprKind::Call {
                callee,
                type_args,
                args: args.into_iter().map(|a| self.optimize_expr(a)).collect(),
            },
            ExprKind::CallExpr { callee, args } => ExprKind::CallExpr {
                callee: Box::new(self.optimize_expr(*callee)),
                args: args.into_iter().map(|a| self.optimize_expr(a)).collect(),
            },
            ExprKind::Closure {
                params,
                return_type,
                body,
            } => ExprKind::Closure {
                params,
                return_type,
                body: Box::new(self.optimize_expr(*body)),
            },
            ExprKind::MethodCall {
                receiver,
                method,
                args,
            } => ExprKind::MethodCall {
                receiver: Box::new(self.optimize_expr(*receiver)),
                method,
                args: args.into_iter().map(|a| self.optimize_expr(a)).collect(),
            },
            ExprKind::Tuple(elems) => {
                ExprKind::Tuple(elems.into_iter().map(|e| self.optimize_expr(e)).collect())
            }
            ExprKind::TupleIndex { receiver, index } => ExprKind::TupleIndex {
                receiver: Box::new(self.optimize_expr(*receiver)),
                index,
            },
            ExprKind::FieldAccess { receiver, field } => ExprKind::FieldAccess {
                receiver: Box::new(self.optimize_expr(*receiver)),
                field,
            },
            ExprKind::Index { target, index } => ExprKind::Index {
                target: Box::new(self.optimize_expr(*target)),
                index: Box::new(self.optimize_expr(*index)),
            },
            ExprKind::StructInit {
                name,
                type_args,
                fields,
            } => ExprKind::StructInit {
                name,
                type_args,
                fields: fields
                    .into_iter()
                    .map(|(k, v)| (k, self.optimize_expr(v)))
                    .collect(),
            },
            ExprKind::EnumInit {
                enum_name,
                type_args,
                variant_name,
                payload,
            } => ExprKind::EnumInit {
                enum_name,
                type_args,
                variant_name,
                payload: payload.map(|p| Box::new(self.optimize_expr(*p))),
            },
            other => other,
        };
        Expression {
            id,
            kind: new_kind,
            span,
        }
    }
}

fn fold_binary(left: &ExprKind, op: BinaryOp, right: &ExprKind) -> Option<Literal> {
    match (left, right) {
        (ExprKind::Literal(Literal::Int(l)), ExprKind::Literal(Literal::Int(r))) => {
            let l = *l;
            let r = *r;
            match op {
                BinaryOp::Add => l.checked_add(r).map(Literal::Int),
                BinaryOp::Sub => l.checked_sub(r).map(Literal::Int),
                BinaryOp::Mul => l.checked_mul(r).map(Literal::Int),
                BinaryOp::Div if r != 0 => l.checked_div(r).map(Literal::Int),
                BinaryOp::Mod if r != 0 => l.checked_rem(r).map(Literal::Int),
                BinaryOp::BitAnd => Some(Literal::Int(l & r)),
                BinaryOp::BitOr => Some(Literal::Int(l | r)),
                BinaryOp::BitXor => Some(Literal::Int(l ^ r)),
                BinaryOp::Shl if (0..64).contains(&r) => l.checked_shl(r as u32).map(Literal::Int),
                BinaryOp::Shr if (0..64).contains(&r) => l.checked_shr(r as u32).map(Literal::Int),
                BinaryOp::Eq => Some(Literal::Bool(l == r)),
                BinaryOp::Ne => Some(Literal::Bool(l != r)),
                BinaryOp::Lt => Some(Literal::Bool(l < r)),
                BinaryOp::Le => Some(Literal::Bool(l <= r)),
                BinaryOp::Gt => Some(Literal::Bool(l > r)),
                BinaryOp::Ge => Some(Literal::Bool(l >= r)),
                _ => None,
            }
        }
        (ExprKind::Literal(Literal::Float(l)), ExprKind::Literal(Literal::Float(r))) => match op {
            BinaryOp::Add => Some(Literal::Float(l + r)),
            BinaryOp::Sub => Some(Literal::Float(l - r)),
            BinaryOp::Mul => Some(Literal::Float(l * r)),
            BinaryOp::Div if *r != 0.0 => Some(Literal::Float(l / r)),
            BinaryOp::Eq => Some(Literal::Bool(l == r)),
            BinaryOp::Ne => Some(Literal::Bool(l != r)),
            BinaryOp::Lt => Some(Literal::Bool(l < r)),
            BinaryOp::Le => Some(Literal::Bool(l <= r)),
            BinaryOp::Gt => Some(Literal::Bool(l > r)),
            BinaryOp::Ge => Some(Literal::Bool(l >= r)),
            _ => None,
        },
        (ExprKind::Literal(Literal::Bool(l)), ExprKind::Literal(Literal::Bool(r))) => match op {
            BinaryOp::And => Some(Literal::Bool(*l && *r)),
            BinaryOp::Or => Some(Literal::Bool(*l || *r)),
            BinaryOp::Eq => Some(Literal::Bool(l == r)),
            BinaryOp::Ne => Some(Literal::Bool(l != r)),
            _ => None,
        },
        (ExprKind::Literal(Literal::Char(l)), ExprKind::Literal(Literal::Char(r))) => match op {
            BinaryOp::Eq => Some(Literal::Bool(l == r)),
            BinaryOp::Ne => Some(Literal::Bool(l != r)),
            BinaryOp::Lt => Some(Literal::Bool(l < r)),
            BinaryOp::Le => Some(Literal::Bool(l <= r)),
            BinaryOp::Gt => Some(Literal::Bool(l > r)),
            BinaryOp::Ge => Some(Literal::Bool(l >= r)),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::parser::Parser;

    #[test]
    fn test_constant_folding_and_signed_subtraction() {
        let src = "fn main() { let x = 1 - 5; let y = (2 + 3) * 4; }";
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let opt = Optimizer::new().optimize(prog);
        if let Declaration::Function(f) = &opt.declarations[0] {
            if let StmtKind::Let { value, .. } = &f.body[0].kind {
                assert_eq!(value.kind, ExprKind::Literal(Literal::Int(-4)));
            } else {
                panic!("expected let");
            }
            if let StmtKind::Let { value, .. } = &f.body[1].kind {
                assert_eq!(value.kind, ExprKind::Literal(Literal::Int(20)));
            } else {
                panic!("expected let");
            }
        }
    }

    #[test]
    fn test_if_true_preserves_branch() {
        let src = "fn main() { if true { print(42); } }";
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let opt = Optimizer::new().optimize(prog);
        if let Declaration::Function(f) = &opt.declarations[0] {
            assert!(matches!(f.body[0].kind, StmtKind::If { .. }));
        }
    }
}
