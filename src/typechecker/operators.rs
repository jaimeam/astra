//! Binary operators, following the interpreter's operator table exactly.

use std::collections::HashSet;

use super::{format_type, Type, TypeChecker, TypeEnv};
use crate::diagnostics::{error_codes, Diagnostic, Note, Span};
use crate::parser::ast::*;

impl TypeChecker {
    pub(crate) fn check_binary(
        &mut self,
        op: BinaryOp,
        left: &Expr,
        right: &Expr,
        span: &Span,
        env: &TypeEnv,
        effects: &mut HashSet<String>,
    ) -> Type {
        if op == BinaryOp::Pipe {
            let l = self.check_expr_d(left, env, effects, false);
            let r = self.check_expr_d(right, env, effects, false);
            let r = self.subst.apply(&r);
            return match &r {
                Type::Function {
                    params,
                    ret,
                    effects: fx,
                } => {
                    if params.len() != 1 {
                        self.arity_error(right.span(), &params.len().to_string(), 1);
                    } else {
                        self.expect_type(&l, &params[0], left.span(), "Piped value");
                    }
                    for e in fx {
                        effects.insert(e.clone());
                    }
                    self.subst.apply(ret)
                }
                Type::Var(_) => {
                    let ret = self.fresh();
                    let f = Type::Function {
                        params: vec![l],
                        ret: Box::new(ret.clone()),
                        effects: vec![],
                    };
                    self.subst.unify(&r, &f);
                    ret
                }
                Type::Unknown => Type::Unknown,
                other => {
                    self.type_error(
                        span,
                        format!(
                            "Right side of `|>` must be a function, found `{}`",
                            format_type(other)
                        ),
                    );
                    Type::Unknown
                }
            };
        }

        let l = self.check_expr_d(left, env, effects, false);
        let r = self.check_expr_d(right, env, effects, false);
        let sym = op.as_str();
        match op {
            BinaryOp::And | BinaryOp::Or => {
                self.expect_type(
                    &l,
                    &Type::Bool,
                    left.span(),
                    &format!("Left operand of `{}`", sym),
                );
                self.expect_type(
                    &r,
                    &Type::Bool,
                    right.span(),
                    &format!("Right operand of `{}`", sym),
                );
                Type::Bool
            }
            BinaryOp::Eq | BinaryOp::Ne => {
                if !self.subst.unify(&l, &r) {
                    self.type_error(
                        span,
                        format!(
                            "Cannot compare `{}` with `{}` using `{}`: values of different types are never equal",
                            format_type(&self.subst.apply(&l)),
                            format_type(&self.subst.apply(&r)),
                            sym
                        ),
                    );
                }
                Type::Bool
            }
            BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                let unified = self.subst.unify(&l, &r);
                let t = self.subst.apply(&l);
                let orderable = matches!(
                    t,
                    Type::Int
                        | Type::Float
                        | Type::Text
                        | Type::Json
                        | Type::Unknown
                        | Type::Var(_)
                        | Type::TypeParam(_)
                ) && matches!(
                    self.subst.apply(&r),
                    Type::Int
                        | Type::Float
                        | Type::Text
                        | Type::Json
                        | Type::Unknown
                        | Type::Var(_)
                        | Type::TypeParam(_)
                );
                if !unified || !orderable {
                    let mut diag = Diagnostic::error(error_codes::types::TYPE_MISMATCH)
                        .message(format!(
                            "Cannot compare `{}` with `{}` using `{}`",
                            format_type(&self.subst.apply(&l)),
                            format_type(&self.subst.apply(&r)),
                            sym
                        ))
                        .span(span.clone());
                    if let Some(h) = self
                        .mismatch_hint(&l, &r)
                        .or_else(|| self.mismatch_hint(&r, &l))
                    {
                        diag = diag.note(Note::new(h));
                    }
                    self.diagnostics.push(diag.build());
                }
                Type::Bool
            }
            _ => self.arith_result(op, &l, &r, span),
        }
    }

    pub(crate) fn arith_result(&mut self, op: BinaryOp, l: &Type, r: &Type, span: &Span) -> Type {
        let lt = self.subst.apply(l);
        let rt = self.subst.apply(r);
        let numeric_or_text =
            |t: &Type| matches!(t, Type::Int | Type::Float | Type::Text | Type::List(_));
        let result = match (&lt, &rt) {
            (Type::Unknown, _) | (_, Type::Unknown) => return Type::Unknown,
            (Type::Json, _) | (_, Type::Json) => return Type::Json,
            (Type::Int, Type::Int) => Some(Type::Int),
            (Type::Float, Type::Float) => Some(Type::Float),
            // Mixed Int/Float promotes to Float, except for `%`.
            (Type::Int, Type::Float) | (Type::Float, Type::Int) if op != BinaryOp::Mod => {
                Some(Type::Float)
            }
            (Type::Text, Type::Text) if op == BinaryOp::Add => Some(Type::Text),
            (Type::List(a), Type::List(b)) if op == BinaryOp::Add => {
                let (a, b) = ((**a).clone(), (**b).clone());
                if self.subst.unify(&a, &b) {
                    Some(Type::List(Box::new(self.subst.apply(&a))))
                } else {
                    None
                }
            }
            (Type::TypeParam(_), _) => Some(lt.clone()),
            (_, Type::TypeParam(_)) => Some(rt.clone()),
            (Type::Var(_), other) | (other, Type::Var(_)) => {
                if matches!(other, Type::Var(_)) || numeric_or_text(other) {
                    self.subst.unify(&lt, &rt);
                    let t = self.subst.apply(&lt);
                    if t == Type::Text && op != BinaryOp::Add {
                        None
                    } else {
                        Some(t)
                    }
                } else {
                    None
                }
            }
            _ => None,
        };
        match result {
            Some(t) => t,
            None => {
                let mut diag = Diagnostic::error(error_codes::types::TYPE_MISMATCH)
                    .message(format!(
                        "Operator `{}` cannot be applied to `{}` and `{}`",
                        op.as_str(),
                        format_type(&lt),
                        format_type(&rt)
                    ))
                    .span(span.clone());
                let opt_side = [&lt, &rt]
                    .iter()
                    .any(|t| matches!(t, Type::Option(_) | Type::Result(_, _)));
                if opt_side {
                    diag = diag.note(Note::new(
                        "one operand is an Option/Result; unwrap it first, e.g. `.unwrap_or(0)`",
                    ));
                } else if lt == Type::Text || rt == Type::Text {
                    diag = diag.note(Note::new(
                        "convert the other operand with `to_text(...)` or use string interpolation `\"${...}\"`",
                    ));
                }
                self.diagnostics.push(diag.build());
                Type::Unknown
            }
        }
    }
}
