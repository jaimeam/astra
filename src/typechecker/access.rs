//! Field access, indexing, `?`/`?else` and iteration.

use std::collections::HashSet;

use super::{format_type, Type, TypeChecker, TypeEnv};
use crate::diagnostics::{error_codes, Diagnostic, Note, Span};
use crate::parser::ast::*;

impl TypeChecker {
    pub(crate) fn check_field_access(
        &mut self,
        expr: &Expr,
        field: &str,
        span: &Span,
        env: &TypeEnv,
        effects: &mut HashSet<String>,
    ) -> Type {
        let base = self.check_expr_d(expr, env, effects, false);
        let ty = self.expand_alias(&self.subst.apply(&base));
        match &ty {
            Type::Record(fields) => match fields.iter().find(|(n, _)| n == field) {
                Some((_, t)) => t.clone(),
                None => {
                    let names: Vec<&str> = fields.iter().map(|(n, _)| n.as_str()).collect();
                    let mut diag = Diagnostic::error(error_codes::types::UNKNOWN_FIELD)
                        .message(format!(
                            "Unknown field `{}` on type `{}`",
                            field,
                            format_type(&ty)
                        ))
                        .span(span.clone());
                    if let Some(similar) = super::closest_name(field, &names) {
                        diag = diag.note(Note::new(format!("did you mean `{}`?", similar)));
                    } else {
                        diag =
                            diag.note(Note::new(format!("available fields: {}", names.join(", "))));
                    }
                    self.diagnostics.push(diag.build());
                    Type::Unknown
                }
            },
            Type::Tuple(elems) => match field.parse::<usize>() {
                Ok(i) if i < elems.len() => elems[i].clone(),
                _ => {
                    self.diagnostics.push(
                        Diagnostic::error(error_codes::types::UNKNOWN_FIELD)
                            .message(format!(
                                "Tuple `{}` has no element `.{}`",
                                format_type(&ty),
                                field
                            ))
                            .span(span.clone())
                            .build(),
                    );
                    Type::Unknown
                }
            },
            Type::Json => Type::Json,
            Type::Unknown => Type::Unknown,
            Type::Var(_) | Type::TypeParam(_) => self.fresh(),
            other => {
                let mut diag = Diagnostic::error(error_codes::types::EXPECTED_RECORD)
                    .message(format!(
                        "Type `{}` has no field `{}`",
                        format_type(other),
                        field
                    ))
                    .span(span.clone());
                if matches!(other, Type::Option(_) | Type::Result(_, _)) {
                    diag = diag.note(Note::new(
                        "unwrap the value first (e.g. with `match`, `?` or `.unwrap_or(...)`)",
                    ));
                }
                self.diagnostics.push(diag.build());
                Type::Unknown
            }
        }
    }

    pub(crate) fn check_index(
        &mut self,
        expr: &Expr,
        index: &Expr,
        span: &Span,
        env: &TypeEnv,
        effects: &mut HashSet<String>,
    ) -> Type {
        let coll = self.check_expr_d(expr, env, effects, false);
        let idx = self.check_expr_d(index, env, effects, false);
        let coll = self.expand_alias(&self.subst.apply(&coll));
        match &coll {
            Type::List(inner) => {
                self.expect_type(&idx, &Type::Int, index.span(), "List index");
                (**inner).clone()
            }
            Type::Text => {
                self.expect_type(&idx, &Type::Int, index.span(), "Text index");
                Type::Text
            }
            Type::Named(n, args) if n == "Map" && args.len() == 2 => {
                self.expect_type(&idx, &args[0], index.span(), "Map key");
                args[1].clone()
            }
            Type::Tuple(elements) => {
                if let Expr::IntLit { value, .. } = index {
                    if (*value as usize) < elements.len() && *value >= 0 {
                        return elements[*value as usize].clone();
                    }
                }
                self.type_error(
                    span,
                    "Tuple index must be an in-range integer literal".to_string(),
                );
                Type::Unknown
            }
            Type::Json => Type::Json,
            Type::Unknown => Type::Unknown,
            Type::Var(_) | Type::TypeParam(_) => self.fresh(),
            other => {
                self.type_error(
                    span,
                    format!("Type `{}` cannot be indexed", format_type(other)),
                );
                Type::Unknown
            }
        }
    }

    pub(crate) fn check_try(
        &mut self,
        expr: &Expr,
        span: &Span,
        env: &TypeEnv,
        effects: &mut HashSet<String>,
        propagates: bool,
    ) -> Type {
        let ty = self.check_expr_d(expr, env, effects, false);
        let ty = self.subst.apply(&ty);
        let op = if propagates { "?" } else { "?else" };
        match &ty {
            Type::Option(inner) => {
                if propagates {
                    if let Some(ret) = self.return_stack.last().cloned() {
                        let want = Type::Option(Box::new(self.fresh()));
                        if !self.subst.unify(&ret, &want) {
                            self.type_error(
                                span,
                                format!(
                                    "`?` on an Option returns None early, but the enclosing function returns `{}`",
                                    format_type(&self.subst.apply(&ret))
                                ),
                            );
                        }
                    }
                }
                (**inner).clone()
            }
            Type::Result(ok, err) => {
                if propagates {
                    if let Some(ret) = self.return_stack.last().cloned() {
                        let want = Type::Result(Box::new(self.fresh()), err.clone());
                        if !self.subst.unify(&ret, &want) {
                            self.type_error(
                                span,
                                format!(
                                    "`?` on `{}` returns the error early, but the enclosing function returns `{}`",
                                    format_type(&ty),
                                    format_type(&self.subst.apply(&ret))
                                ),
                            );
                        }
                    }
                }
                (**ok).clone()
            }
            Type::Json => Type::Json,
            Type::Unknown => Type::Unknown,
            Type::Var(_) | Type::TypeParam(_) => self.fresh(),
            other => {
                self.type_error(
                    span,
                    format!(
                        "`{}` can only be applied to Option or Result, found `{}`",
                        op,
                        format_type(other)
                    ),
                );
                Type::Unknown
            }
        }
    }

    /// Element type produced by iterating over a value of type `ty`.
    pub(crate) fn iteration_element(&mut self, ty: &Type, span: &Span) -> Type {
        let t = self.expand_alias(&self.subst.apply(ty));
        match &t {
            Type::List(inner) => (**inner).clone(),
            Type::Json => Type::Json,
            Type::Unknown => Type::Unknown,
            Type::Var(_) => {
                let elem = self.fresh();
                self.subst.unify(&t, &Type::List(Box::new(elem.clone())));
                elem
            }
            Type::TypeParam(_) => self.fresh(),
            other => {
                let hint = match other {
                    Type::Named(n, _) if n == "Map" => {
                        Some("iterate over `.entries()`, `.keys()` or `.values()` instead")
                    }
                    Type::Named(n, _) if n == "Set" => Some("iterate over `.to_list()` instead"),
                    Type::Text => Some("iterate over `.chars()` instead"),
                    _ => None,
                };
                let mut diag = Diagnostic::error(error_codes::types::TYPE_MISMATCH)
                    .message(format!(
                        "`for` loops iterate over a List, found `{}`",
                        format_type(other)
                    ))
                    .span(span.clone());
                if let Some(h) = hint {
                    diag = diag.note(Note::new(h));
                }
                self.diagnostics.push(diag.build());
                Type::Unknown
            }
        }
    }
}
