//! Expression, statement and block typing.
//!
//! Soundness invariant (ADR-009): `Type::Unknown` is only produced after a
//! diagnostic has been emitted. Anything the checker cannot yet determine is
//! a type *variable* (`Type::Var`) that is resolved by unification, so a
//! program that passes `astra check` cannot hit a runtime type mismatch on
//! the paths the checker types.

use std::collections::HashSet;

use super::{format_type, Type, TypeChecker, TypeEnv};
use crate::diagnostics::{error_codes, Diagnostic, Note, Span};
use crate::parser::ast::*;

impl TypeChecker {
    /// Check an expression, returning its type.
    pub(crate) fn check_expr_with_effects(
        &mut self,
        expr: &Expr,
        env: &TypeEnv,
        effects: &mut HashSet<String>,
    ) -> Type {
        self.check_expr_d(expr, env, effects, false)
    }

    /// Check a block. When `discard` is set the block's value is unused, so
    /// trailing `if`/`match` branches need not agree on a type.
    pub(crate) fn check_block(
        &mut self,
        block: &Block,
        env: &mut TypeEnv,
        effects: &mut HashSet<String>,
        discard: bool,
    ) -> Type {
        let mut seen_return = false;
        let mut diverges = false;
        for stmt in &block.stmts {
            if seen_return {
                let stmt_span = match stmt {
                    Stmt::Let { span, .. }
                    | Stmt::LetPattern { span, .. }
                    | Stmt::Assign { span, .. }
                    | Stmt::Expr { span, .. }
                    | Stmt::Return { span, .. } => span.clone(),
                };
                self.diagnostics.push(
                    Diagnostic::warning(error_codes::warnings::UNREACHABLE_CODE)
                        .message("Unreachable code after return statement")
                        .span(stmt_span)
                        .note(Note::new("this code will never be executed"))
                        .build(),
                );
                break;
            }
            if matches!(stmt, Stmt::Return { .. }) {
                seen_return = true;
            }
            self.check_stmt(stmt, env, effects);
            diverges = match stmt {
                Stmt::Return { .. } => true,
                Stmt::Expr { expr, .. } => {
                    matches!(**expr, Expr::Break { .. } | Expr::Continue { .. })
                }
                _ => false,
            };
        }

        if let Some(expr) = &block.expr {
            if seen_return {
                self.diagnostics.push(
                    Diagnostic::warning(error_codes::warnings::UNREACHABLE_CODE)
                        .message("Unreachable expression after return statement")
                        .span(expr.span().clone())
                        .note(Note::new("this expression will never be evaluated"))
                        .build(),
                );
            }
            let ty = self.check_expr_d(expr, env, effects, discard);
            if matches!(**expr, Expr::Break { .. } | Expr::Continue { .. }) {
                return self.fresh();
            }
            ty
        } else if diverges {
            // A block that always returns has no value of its own; a fresh
            // variable unifies with whatever the context expects.
            self.fresh()
        } else {
            Type::Unit
        }
    }

    fn check_stmt(&mut self, stmt: &Stmt, env: &mut TypeEnv, effects: &mut HashSet<String>) {
        match stmt {
            Stmt::Let {
                name,
                ty,
                value,
                span,
                mutable,
                ..
            } => {
                let declared = ty.as_ref().map(|t| self.resolve_type_expr(t));
                // Allow local recursive functions: `fn go(n) { ... go(n - 1) }`.
                if matches!(**value, Expr::Lambda { .. }) {
                    let mut value_env = env.clone();
                    let placeholder = declared.clone().unwrap_or_else(|| self.fresh());
                    value_env.define(name.clone(), placeholder.clone());
                    let value_type =
                        self.check_expr_expecting(value, &value_env, effects, declared.as_ref());
                    self.subst.unify(&placeholder, &value_type);
                    env.define_var(name.clone(), declared.unwrap_or(value_type), *mutable);
                    self.lint_define_var(name, span);
                    return;
                }
                let value_type = self.check_expr_expecting(value, env, effects, declared.as_ref());
                if let Some(declared_ty) = &declared {
                    self.check_let_annotation(&value_type, declared_ty, ty.as_ref(), value.span());
                }
                let final_ty = declared.unwrap_or(value_type);
                env.define_var(name.clone(), final_ty, *mutable);
                self.lint_define_var(name, span);
            }
            Stmt::LetPattern {
                pattern, ty, value, ..
            } => {
                let declared = ty.as_ref().map(|t| self.resolve_type_expr(t));
                let value_type = self.check_expr_expecting(value, env, effects, declared.as_ref());
                if let Some(declared_ty) = &declared {
                    self.check_let_annotation(&value_type, declared_ty, ty.as_ref(), value.span());
                }
                let final_ty = declared.unwrap_or(value_type);
                self.bind_pattern(pattern, &final_ty, env, false);
            }
            Stmt::Assign {
                target,
                value,
                span,
                ..
            } => {
                let target_ty = self.check_expr_d(target, env, effects, false);
                if let Expr::Ident { name, .. } = target.as_ref() {
                    if env.is_mutable(name) == Some(false) {
                        self.diagnostics.push(
                            Diagnostic::error(error_codes::types::ASSIGN_TO_IMMUTABLE)
                                .message(format!("Cannot assign twice to immutable binding `{}`", name))
                                .span(span.clone())
                                .note(Note::new(format!(
                                    "bindings are immutable by default; declare it with `let mut {}`",
                                    name
                                )))
                                .build(),
                        );
                    }
                }
                let value_ty = self.check_expr_expecting(value, env, effects, Some(&target_ty));
                self.expect_type(&value_ty, &target_ty, value.span(), "Assigned value");
            }
            Stmt::Expr { expr, .. } => {
                self.check_expr_d(expr, env, effects, true);
            }
            Stmt::Return { value, span, .. } => {
                let ret = self.return_stack.last().cloned();
                let ty = match value {
                    Some(v) => self.check_expr_expecting(v, env, effects, ret.as_ref()),
                    None => Type::Unit,
                };
                if let Some(ret) = ret {
                    if self.subst.apply(&ret) != Type::Unit {
                        let at = value
                            .as_ref()
                            .map(|v| v.span().clone())
                            .unwrap_or_else(|| span.clone());
                        self.expect_type(&ty, &ret, &at, "Returned value");
                    }
                }
            }
        }
    }

    /// Diagnose a `let x: T = value` annotation mismatch.
    fn check_let_annotation(
        &mut self,
        value_type: &Type,
        declared: &Type,
        type_expr: Option<&TypeExpr>,
        value_span: &Span,
    ) {
        let a = self.expand_alias(&self.subst.apply(value_type));
        let e = self.expand_alias(&self.subst.apply(declared));
        if matches!((&a, &e), (Type::Record(_), Type::Record(_))) {
            self.expect_type(value_type, declared, value_span, "Let binding");
            return;
        }
        if self.subst.unify(value_type, declared) {
            return;
        }
        let shown = format_type(&self.subst.apply(value_type));
        let mut suggestion = crate::diagnostics::Suggestion::new(format!(
            "Change the type annotation to `{}`",
            shown
        ));
        if let Some(type_expr) = type_expr {
            suggestion = suggestion.with_edit(crate::diagnostics::Edit::new(
                super::type_expr_span(type_expr),
                &shown,
            ));
        }
        let mut diag = Diagnostic::error(error_codes::types::TYPE_MISMATCH)
            .message(format!(
                "Expected type {}, found {}",
                format_type(&self.subst.apply(declared)),
                shown
            ))
            .span(value_span.clone())
            .suggestion(suggestion);
        if let Some(hint) = self.mismatch_hint(value_type, declared) {
            diag = diag.note(Note::new(hint));
        }
        self.diagnostics.push(diag.build());
    }

    /// Check an expression, using `expected` to type lambda parameters.
    pub(crate) fn check_expr_expecting(
        &mut self,
        expr: &Expr,
        env: &TypeEnv,
        effects: &mut HashSet<String>,
        expected: Option<&Type>,
    ) -> Type {
        if let Expr::Lambda {
            params,
            return_type,
            body,
            ..
        } = expr
        {
            let expected = expected.map(|t| self.subst.apply(t));
            return self.check_lambda(params, return_type, body, expected.as_ref(), env, effects);
        }
        self.check_expr_d(expr, env, effects, false)
    }

    pub(crate) fn check_expr_d(
        &mut self,
        expr: &Expr,
        env: &TypeEnv,
        effects: &mut HashSet<String>,
        discard: bool,
    ) -> Type {
        match expr {
            Expr::IntLit { .. } => Type::Int,
            Expr::FloatLit { .. } => Type::Float,
            Expr::BoolLit { .. } => Type::Bool,
            Expr::TextLit { .. } => Type::Text,
            Expr::UnitLit { .. } => Type::Unit,
            Expr::Ident { name, span, .. } => self.check_ident(name, span, env),
            Expr::QualifiedIdent { module, .. } => {
                if super::builtins::BUILTIN_EFFECTS.contains(&module.as_str()) {
                    effects.insert(module.clone());
                }
                self.fresh()
            }
            Expr::Binary {
                op,
                left,
                right,
                span,
                ..
            } => self.check_binary(*op, left, right, span, env, effects),
            Expr::Unary { op, expr, span, .. } => {
                let ty = self.check_expr_d(expr, env, effects, false);
                match op {
                    UnaryOp::Not => {
                        self.expect_type(&ty, &Type::Bool, span, "Operand of `not`");
                        Type::Bool
                    }
                    UnaryOp::Neg => {
                        let t = self.subst.apply(&ty);
                        match t {
                            Type::Int | Type::Float | Type::Json | Type::Unknown => t,
                            Type::Var(_) | Type::TypeParam(_) => t,
                            other => {
                                self.type_error(
                                    span,
                                    format!(
                                        "Cannot negate a value of type `{}`",
                                        format_type(&other)
                                    ),
                                );
                                Type::Unknown
                            }
                        }
                    }
                }
            }
            Expr::If {
                cond,
                then_branch,
                else_branch,
                span,
                ..
            } => {
                let cond_ty = self.check_expr_d(cond, env, effects, false);
                if !self.subst.unify(&cond_ty, &Type::Bool) {
                    self.type_error(
                        cond.span(),
                        format!(
                            "Condition must be Bool, found `{}`",
                            format_type(&self.subst.apply(&cond_ty))
                        ),
                    );
                }
                let mut then_env = env.clone();
                let then_ty = self.check_block(then_branch, &mut then_env, effects, discard);
                match else_branch {
                    Some(else_expr) => {
                        let else_ty = self.check_expr_d(else_expr, env, effects, discard);
                        if discard {
                            return Type::Unit;
                        }
                        if !self.subst.unify(&then_ty, &else_ty) {
                            self.type_error(
                                span,
                                format!(
                                    "If branches have different types: `{}` and `{}`",
                                    format_type(&self.subst.apply(&then_ty)),
                                    format_type(&self.subst.apply(&else_ty))
                                ),
                            );
                            return Type::Unknown;
                        }
                        self.subst.apply(&then_ty)
                    }
                    None => Type::Unit,
                }
            }
            Expr::Match {
                expr: scrutinee,
                arms,
                span,
                ..
            } => {
                let scrutinee_ty = self.check_expr_d(scrutinee, env, effects, false);
                let result = self.fresh();
                for arm in arms {
                    let mut arm_env = env.clone();
                    self.bind_pattern(&arm.pattern, &scrutinee_ty, &mut arm_env, false);
                    if let Some(guard) = &arm.guard {
                        let g = self.check_expr_d(guard, &arm_env, effects, false);
                        self.expect_type(&g, &Type::Bool, guard.span(), "Match guard");
                    }
                    let arm_ty = self.check_expr_d(&arm.body, &arm_env, effects, discard);
                    if !discard && !self.subst.unify(&result, &arm_ty) {
                        self.type_error(
                            &arm.span,
                            format!(
                                "Match arms have different types: expected `{}`, found `{}`",
                                format_type(&self.subst.apply(&result)),
                                format_type(&self.subst.apply(&arm_ty))
                            ),
                        );
                    }
                }
                let patterns: Vec<&Pattern> = arms.iter().map(|a| &a.pattern).collect();
                let resolved = self.subst.apply(&scrutinee_ty);
                self.check_match_exhaustiveness(&resolved, &patterns, span, env);
                if discard {
                    Type::Unit
                } else {
                    self.subst.apply(&result)
                }
            }
            Expr::Call {
                func, args, span, ..
            } => self.check_call(func, args, span, env, effects),
            Expr::MethodCall {
                receiver,
                method,
                args,
                span,
                ..
            } => self.check_method_call(receiver, method, args, span, env, effects),
            Expr::Record { fields, span, .. } => {
                let mut seen = HashSet::new();
                let mut field_types = Vec::new();
                for (name, value) in fields {
                    if !seen.insert(name.clone()) {
                        self.diagnostics.push(
                            Diagnostic::error(error_codes::types::DUPLICATE_FIELD)
                                .message(format!("Duplicate field `{}` in record literal", name))
                                .span(span.clone())
                                .build(),
                        );
                    }
                    let t = self.check_expr_d(value, env, effects, false);
                    field_types.push((name.clone(), t));
                }
                Type::Record(field_types)
            }
            Expr::FieldAccess {
                expr, field, span, ..
            } => self.check_field_access(expr, field, span, env, effects),
            Expr::Block { block, .. } => {
                let mut block_env = env.clone();
                self.check_block(block, &mut block_env, effects, discard)
            }
            Expr::Try { expr, span, .. } => self.check_try(expr, span, env, effects, true),
            Expr::TryElse {
                expr,
                else_expr,
                span,
                ..
            } => {
                let inner = self.check_try(expr, span, env, effects, false);
                let else_ty = self.check_expr_expecting(else_expr, env, effects, Some(&inner));
                self.expect_type(&else_ty, &inner, else_expr.span(), "`?else` fallback");
                self.subst.apply(&inner)
            }
            Expr::ListLit { elements, .. } => {
                let elem = self.fresh();
                for e in elements {
                    let t = self.check_expr_expecting(e, env, effects, Some(&elem));
                    self.expect_type(&t, &elem, e.span(), "List element");
                }
                Type::List(Box::new(self.subst.apply(&elem)))
            }
            Expr::TupleLit { elements, .. } => Type::Tuple(
                elements
                    .iter()
                    .map(|e| self.check_expr_d(e, env, effects, false))
                    .collect(),
            ),
            Expr::MapLit { entries, .. } => {
                let k = self.fresh();
                let v = self.fresh();
                for (ke, ve) in entries {
                    let kt = self.check_expr_d(ke, env, effects, false);
                    self.expect_type(&kt, &k, ke.span(), "Map key");
                    let vt = self.check_expr_d(ve, env, effects, false);
                    self.expect_type(&vt, &v, ve.span(), "Map value");
                }
                Type::map(self.subst.apply(&k), self.subst.apply(&v))
            }
            Expr::Lambda {
                params,
                return_type,
                body,
                ..
            } => self.check_lambda(params, return_type, body, None, env, effects),
            Expr::ForIn {
                binding,
                pattern,
                iter,
                body,
                ..
            } => {
                let iter_ty = self.check_expr_d(iter, env, effects, false);
                let elem = self.iteration_element(&iter_ty, iter.span());
                let mut loop_env = env.clone();
                self.push_lint_scope();
                if let Some(pat) = pattern {
                    self.bind_pattern(pat, &elem, &mut loop_env, true);
                } else {
                    loop_env.define_var(binding.clone(), elem, false);
                    self.lint_define_var(binding, iter.span());
                }
                self.check_block(body, &mut loop_env, effects, true);
                self.pop_lint_scope();
                Type::Unit
            }
            Expr::While { cond, body, .. } => {
                let c = self.check_expr_d(cond, env, effects, false);
                self.expect_type(&c, &Type::Bool, cond.span(), "While condition");
                let mut loop_env = env.clone();
                self.push_lint_scope();
                self.check_block(body, &mut loop_env, effects, true);
                self.pop_lint_scope();
                Type::Unit
            }
            Expr::Break { .. } | Expr::Continue { .. } => Type::Unit,
            Expr::StringInterp { parts, .. } => {
                for part in parts {
                    if let StringPart::Expr(e) = part {
                        self.check_expr_d(e, env, effects, false);
                    }
                }
                Type::Text
            }
            Expr::Range { start, end, .. } => {
                let s = self.check_expr_d(start, env, effects, false);
                if !self.subst.unify(&s, &Type::Int) {
                    self.type_error(
                        start.span(),
                        format!(
                            "Range start must be Int, found {}",
                            format_type(&self.subst.apply(&s))
                        ),
                    );
                }
                let e = self.check_expr_d(end, env, effects, false);
                if !self.subst.unify(&e, &Type::Int) {
                    self.type_error(
                        end.span(),
                        format!(
                            "Range end must be Int, found {}",
                            format_type(&self.subst.apply(&e))
                        ),
                    );
                }
                Type::List(Box::new(Type::Int))
            }
            Expr::IndexAccess {
                expr, index, span, ..
            } => self.check_index(expr, index, span, env, effects),
            Expr::Await { expr, .. } => self.check_expr_d(expr, env, effects, discard),
            Expr::Hole { span, .. } => {
                self.diagnostics.push(
                    Diagnostic::info("H0001")
                        .message("Typed hole - type unknown")
                        .span(span.clone())
                        .build(),
                );
                self.fresh()
            }
        }
    }
}
