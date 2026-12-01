//! Calls of built-in functions whose types depend on their arguments
//! (`to_int`, `len`, `min`, `pow`, `assert_eq`, `println`, ...).

use std::collections::HashSet;

use super::{format_type, Type, TypeChecker, TypeEnv};
use crate::diagnostics::{error_codes, Diagnostic, Span};
use crate::parser::ast::*;

impl TypeChecker {
    pub(crate) fn check_builtin_call(
        &mut self,
        name: &str,
        args: &[Expr],
        span: &Span,
        env: &TypeEnv,
        effects: &mut HashSet<String>,
    ) -> Type {
        match name {
            "print" | "println" => {
                effects.insert("Console".to_string());
                for a in args {
                    self.check_expr_d(a, env, effects, false);
                }
                return Type::Unit;
            }
            "assert" => {
                if args.is_empty() || args.len() > 2 {
                    self.arity_error(span, "1 or 2", args.len());
                }
                if let Some(c) = args.first() {
                    let t = self.check_expr_d(c, env, effects, false);
                    self.expect_type(&t, &Type::Bool, c.span(), "Assertion condition");
                }
                if let Some(m) = args.get(1) {
                    self.check_expr_d(m, env, effects, false);
                }
                return Type::Unit;
            }
            "assert_eq" => {
                let tys = self.check_args(args, 2, span, env, effects);
                if tys.len() == 2 && !self.subst.unify(&tys[0], &tys[1]) {
                    self.type_error(
                        span,
                        format!(
                            "assert_eq compares values of different types `{}` and `{}`; it can never pass",
                            format_type(&self.subst.apply(&tys[0])),
                            format_type(&self.subst.apply(&tys[1]))
                        ),
                    );
                }
                return Type::Unit;
            }
            "len" => {
                let tys = self.check_args(args, 1, span, env, effects);
                if let Some(t) = tys.first() {
                    let t = self.expand_alias(&self.subst.apply(t));
                    let ok = match &t {
                        Type::List(_) | Type::Text | Type::Tuple(_) | Type::Json => true,
                        Type::Unknown | Type::Var(_) | Type::TypeParam(_) => true,
                        Type::Named(n, _) => n == "Map" || n == "Set",
                        _ => false,
                    };
                    if !ok {
                        self.type_error(
                            span,
                            format!(
                                "len() expects Text, List, Tuple, Map or Set, found `{}`",
                                format_type(&t)
                            ),
                        );
                    }
                }
                return Type::Int;
            }
            "to_int" | "to_float" => {
                let tys = self.check_args(args, 1, span, env, effects);
                let target = if name == "to_int" {
                    Type::Int
                } else {
                    Type::Float
                };
                let Some(t) = tys.first() else {
                    return Type::Unknown;
                };
                let t = self.subst.apply(t);
                return match &t {
                    Type::Int | Type::Float => target,
                    Type::Bool if name == "to_int" => target,
                    Type::Text => Type::Option(Box::new(target)),
                    Type::Json => Type::Json,
                    Type::Unknown => Type::Unknown,
                    Type::Var(_) | Type::TypeParam(_) => self.fresh(),
                    other => {
                        self.type_error(
                            span,
                            format!(
                                "{}() expects Int, Float{} or Text, found `{}`",
                                name,
                                if name == "to_int" { ", Bool" } else { "" },
                                format_type(other)
                            ),
                        );
                        Type::Unknown
                    }
                };
            }
            "abs" => {
                let tys = self.check_args(args, 1, span, env, effects);
                return match tys.first().map(|t| self.subst.apply(t)) {
                    Some(
                        t @ (Type::Int
                        | Type::Float
                        | Type::Json
                        | Type::Var(_)
                        | Type::TypeParam(_)),
                    ) => t,
                    Some(Type::Unknown) | None => Type::Unknown,
                    Some(other) => {
                        self.type_error(
                            span,
                            format!(
                                "abs() expects Int or Float, found `{}`",
                                format_type(&other)
                            ),
                        );
                        Type::Unknown
                    }
                };
            }
            "min" | "max" => {
                let tys = self.check_args(args, 2, span, env, effects);
                if tys.len() != 2 {
                    return Type::Unknown;
                }
                if !self.subst.unify(&tys[0], &tys[1]) {
                    self.type_error(
                        span,
                        format!(
                            "{}() needs two arguments of the same numeric type, found `{}` and `{}`",
                            name,
                            format_type(&self.subst.apply(&tys[0])),
                            format_type(&self.subst.apply(&tys[1]))
                        ),
                    );
                    return Type::Unknown;
                }
                let t = self.subst.apply(&tys[0]);
                if !matches!(
                    t,
                    Type::Int
                        | Type::Float
                        | Type::Json
                        | Type::Var(_)
                        | Type::TypeParam(_)
                        | Type::Unknown
                ) {
                    self.type_error(
                        span,
                        format!(
                            "{}() expects Int or Float, found `{}`",
                            name,
                            format_type(&t)
                        ),
                    );
                    return Type::Unknown;
                }
                return t;
            }
            "pow" => {
                let tys = self.check_args(args, 2, span, env, effects);
                if tys.len() != 2 {
                    return Type::Unknown;
                }
                let b = self.subst.apply(&tys[0]);
                let e = self.subst.apply(&tys[1]);
                return match (&b, &e) {
                    (Type::Int, Type::Int) => Type::Int,
                    (Type::Float, Type::Int) | (Type::Float, Type::Float) => Type::Float,
                    (Type::Json, _) | (_, Type::Json) => Type::Json,
                    (Type::Unknown, _) | (_, Type::Unknown) => Type::Unknown,
                    (Type::Var(_), _)
                    | (_, Type::Var(_))
                    | (Type::TypeParam(_), _)
                    | (_, Type::TypeParam(_)) => self.fresh(),
                    _ => {
                        self.type_error(
                            span,
                            format!(
                                "pow() expects (Int, Int), (Float, Int) or (Float, Float), found (`{}`, `{}`)",
                                format_type(&b),
                                format_type(&e)
                            ),
                        );
                        Type::Unknown
                    }
                };
            }
            _ => {}
        }
        match self.simple_builtin_sig(name) {
            Some(sig) => self.apply_sig(sig, args, span, env, effects),
            None => {
                for a in args {
                    self.check_expr_d(a, env, effects, false);
                }
                self.fresh()
            }
        }
    }

    pub(crate) fn arity_error(&mut self, span: &Span, expected: &str, found: usize) {
        self.diagnostics.push(
            Diagnostic::error(error_codes::types::WRONG_ARGUMENT_COUNT)
                .message(format!(
                    "Expected {} argument(s) but found {}",
                    expected, found
                ))
                .span(span.clone())
                .build(),
        );
    }

    pub(crate) fn check_args(
        &mut self,
        args: &[Expr],
        arity: usize,
        span: &Span,
        env: &TypeEnv,
        effects: &mut HashSet<String>,
    ) -> Vec<Type> {
        if args.len() != arity {
            self.arity_error(span, &arity.to_string(), args.len());
        }
        args.iter()
            .map(|a| self.check_expr_d(a, env, effects, false))
            .collect()
    }
}
