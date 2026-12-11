//! Typing of identifiers, calls, method calls and operators, plus the shared
//! "expected X, found Y" reporting.

use std::collections::{HashMap, HashSet};

use super::builtins::{Sig, BUILTIN_EFFECTS, BUILTIN_FUNCTIONS};
use super::methods::builtin_method_names;
use super::{format_type, Type, TypeChecker, TypeEnv};
use crate::diagnostics::{error_codes, Diagnostic, Note, Span};
use crate::parser::ast::*;

/// True when `name` is a local binding (let, parameter, pattern, lambda
/// parameter) and so shadows a builtin function of the same name. Top-level
/// functions are registered as function definitions and do not shadow
/// builtins.
fn shadows_builtin(name: &str, env: &TypeEnv) -> bool {
    env.lookup(name).is_some() && env.lookup_fn(name).is_none()
}

impl TypeChecker {
    pub(crate) fn check_ident(&mut self, name: &str, span: &Span, env: &TypeEnv) -> Type {
        let local = env.lookup(name).cloned();
        match name {
            "None" if local.is_none() => return Type::Option(Box::new(self.fresh())),
            "Some" if local.is_none() => {
                let a = self.fresh();
                return Type::Function {
                    params: vec![a.clone()],
                    ret: Box::new(Type::Option(Box::new(a))),
                    effects: vec![],
                };
            }
            "Ok" | "Err" if local.is_none() => {
                let a = self.fresh();
                let b = self.fresh();
                let (payload, res) = if name == "Ok" {
                    (a.clone(), Type::Result(Box::new(a), Box::new(b)))
                } else {
                    (b.clone(), Type::Result(Box::new(a), Box::new(b)))
                };
                return Type::Function {
                    params: vec![payload],
                    ret: Box::new(res),
                    effects: vec![],
                };
            }
            _ => {}
        }
        if local.is_none() && (BUILTIN_EFFECTS.contains(&name) || name == "Map" || name == "Set") {
            return self.fresh();
        }
        if BUILTIN_FUNCTIONS.contains(&name) && !shadows_builtin(name, env) {
            return match self.simple_builtin_sig(name) {
                Some(sig) => sig_to_fn(sig),
                None => self.fresh(),
            };
        }

        self.lint_use_var(name);
        self.called_fns.insert(name.to_string());
        match local {
            Some(ty) => {
                if self.generic_fns.contains(name) {
                    let mut map = HashMap::new();
                    self.subst.instantiate(&ty, &mut map)
                } else {
                    ty
                }
            }
            None => {
                let mut diag = Diagnostic::error(error_codes::types::UNKNOWN_IDENTIFIER)
                    .message(format!("Unknown identifier: {}", name))
                    .span(span.clone());
                if let Some(similar) = super::find_similar_name(name, env) {
                    diag = diag
                        .note(Note::new(format!("did you mean `{}`?", similar)))
                        .suggestion(
                            crate::diagnostics::Suggestion::new(format!(
                                "Replace with `{}`",
                                similar
                            ))
                            .with_edit(crate::diagnostics::Edit::new(span.clone(), &similar)),
                        );
                }
                self.diagnostics.push(diag.build());
                Type::Unknown
            }
        }
    }

    pub(crate) fn check_call(
        &mut self,
        func: &Expr,
        args: &[Expr],
        span: &Span,
        env: &TypeEnv,
        effects: &mut HashSet<String>,
    ) -> Type {
        if let Expr::Ident { name, .. } = func {
            if BUILTIN_FUNCTIONS.contains(&name.as_str()) && !shadows_builtin(name, env) {
                return self.check_builtin_call(name, args, span, env, effects);
            }
            // Generic function: instantiate and check trait bounds.
            if self.generic_fns.contains(name) {
                if let Some(declared) = env.lookup(name).cloned() {
                    self.lint_use_var(name);
                    self.called_fns.insert(name.clone());
                    let mut map = HashMap::new();
                    let fty = self.subst.instantiate(&declared, &mut map);
                    let ret = self.apply_call(&fty, args, span, func.span(), env, effects);
                    self.check_trait_bounds(name, &map, func.span(), env);
                    return ret;
                }
            }
        }
        let fty = self.check_expr_d(func, env, effects, false);
        self.apply_call(&fty, args, span, func.span(), env, effects)
    }

    pub(crate) fn check_trait_bounds(
        &mut self,
        fn_name: &str,
        map: &HashMap<String, Type>,
        span: &Span,
        env: &TypeEnv,
    ) {
        let Some(fn_def) = env.lookup_fn(fn_name).cloned() else {
            return;
        };
        for (param_name, bound_name) in &fn_def.type_param_bounds {
            let Some(var) = map.get(param_name) else {
                continue;
            };
            let concrete = self.subst.apply(var);
            if matches!(concrete, Type::Var(_) | Type::Unknown | Type::TypeParam(_)) {
                continue;
            }
            let concrete_name = format_type(&concrete);
            if !self
                .trait_impls
                .contains(&(bound_name.clone(), concrete_name.clone()))
            {
                self.diagnostics.push(
                    Diagnostic::error(error_codes::types::TRAIT_CONSTRAINT_NOT_SATISFIED)
                        .message(format!(
                            "Type `{}` does not implement trait `{}` required by type parameter `{}`",
                            concrete_name, bound_name, param_name
                        ))
                        .span(span.clone())
                        .note(Note::new(format!(
                            "add `impl {} for {} {{ ... }}` to satisfy this constraint",
                            bound_name, concrete_name
                        )))
                        .build(),
                );
            }
        }
    }

    /// Check a call of a value of type `fty` with `args`; returns the result type.
    pub(crate) fn apply_call(
        &mut self,
        fty: &Type,
        args: &[Expr],
        span: &Span,
        func_span: &Span,
        env: &TypeEnv,
        effects: &mut HashSet<String>,
    ) -> Type {
        let fty = self.subst.apply(fty);
        match &fty {
            Type::Function {
                params,
                ret,
                effects: fx,
            } => {
                if params.len() != args.len() {
                    self.diagnostics.push(
                        Diagnostic::error(error_codes::types::WRONG_ARGUMENT_COUNT)
                            .message(format!(
                                "Expected {} argument(s) but found {}",
                                params.len(),
                                args.len()
                            ))
                            .span(func_span.clone())
                            .build(),
                    );
                }
                for (i, arg) in args.iter().enumerate() {
                    let expected = params.get(i).cloned();
                    let t = self.check_expr_expecting(arg, env, effects, expected.as_ref());
                    if let Some(p) = expected {
                        if !self.subst.unify(&t, &p) {
                            let msg = format!(
                                "Type mismatch in argument {}: expected `{}`, found `{}`",
                                i + 1,
                                format_type(&self.subst.apply(&p)),
                                format_type(&self.subst.apply(&t))
                            );
                            let mut diag = Diagnostic::error(error_codes::types::TYPE_MISMATCH)
                                .message(msg)
                                .span(arg.span().clone());
                            if let Some(h) = self.mismatch_hint(&t, &p) {
                                diag = diag.note(Note::new(h));
                            }
                            self.diagnostics.push(diag.build());
                        }
                    }
                }
                for e in fx {
                    effects.insert(e.clone());
                }
                self.subst.apply(ret)
            }
            Type::Var(_) => {
                let arg_tys: Vec<Type> = args
                    .iter()
                    .map(|a| self.check_expr_d(a, env, effects, false))
                    .collect();
                let ret = self.fresh();
                let f = Type::Function {
                    params: arg_tys,
                    ret: Box::new(ret.clone()),
                    effects: vec![],
                };
                self.subst.unify(&fty, &f);
                ret
            }
            Type::Unknown | Type::Json | Type::TypeParam(_) => {
                for a in args {
                    self.check_expr_d(a, env, effects, false);
                }
                if fty == Type::Unknown {
                    Type::Unknown
                } else {
                    self.fresh()
                }
            }
            other => {
                for a in args {
                    self.check_expr_d(a, env, effects, false);
                }
                self.diagnostics.push(
                    Diagnostic::error(error_codes::types::EXPECTED_FUNCTION)
                        .message(format!(
                            "Cannot call a value of type `{}`",
                            format_type(other)
                        ))
                        .span(span.clone())
                        .build(),
                );
                Type::Unknown
            }
        }
    }

    pub(crate) fn apply_sig(
        &mut self,
        sig: Sig,
        args: &[Expr],
        span: &Span,
        env: &TypeEnv,
        effects: &mut HashSet<String>,
    ) -> Type {
        for e in &sig.effects {
            effects.insert((*e).to_string());
        }
        let f = sig_to_fn(sig);
        self.apply_call(&f, args, span, span, env, effects)
    }

    pub(crate) fn check_method_call(
        &mut self,
        receiver: &Expr,
        method: &str,
        args: &[Expr],
        span: &Span,
        env: &TypeEnv,
        effects: &mut HashSet<String>,
    ) -> Type {
        // Effect / namespace receivers (only when not shadowed by a local).
        if let Expr::Ident { name, .. } = receiver {
            if env.lookup(name).is_none() {
                if BUILTIN_EFFECTS.contains(&name.as_str()) {
                    effects.insert(name.clone());
                    return match self.effect_method_sig(name, method) {
                        Some(sig) => self.apply_sig(sig, args, span, env, effects),
                        None => {
                            let names = Self::effect_method_names(name);
                            self.unknown_method(name, method, names, span, args, env, effects)
                        }
                    };
                }
                if name == "Map" || name == "Set" {
                    return match self.static_collection_sig(name, method) {
                        Some(sig) => self.apply_sig(sig, args, span, env, effects),
                        None => {
                            let names = Self::effect_method_names(name);
                            self.unknown_method(name, method, names, span, args, env, effects)
                        }
                    };
                }
                if let Some(ops) = self.effect_ops.get(name).cloned() {
                    effects.insert(name.clone());
                    return match ops.iter().find(|op| op.name == method) {
                        Some(op) => {
                            let params: Vec<Type> = op
                                .params
                                .iter()
                                .map(|p| self.resolve_type_expr(&p.ty))
                                .collect();
                            let ret = op
                                .return_type
                                .as_ref()
                                .map(|t| self.resolve_type_expr(t))
                                .unwrap_or(Type::Unit);
                            self.apply_sig(Sig::new(params, ret), args, span, env, effects)
                        }
                        None => {
                            let names: Vec<&str> = ops.iter().map(|o| o.name.as_str()).collect();
                            self.unknown_method(name, method, &names, span, args, env, effects)
                        }
                    };
                }
            }
        }

        let recv = self.check_expr_d(receiver, env, effects, false);
        let r = self.expand_alias(&self.subst.apply(&recv));
        match &r {
            Type::Unknown | Type::Json | Type::Var(_) => {
                for a in args {
                    self.check_expr_d(a, env, effects, false);
                }
                return match r {
                    Type::Unknown => Type::Unknown,
                    Type::Json => Type::Json,
                    _ => self.fresh(),
                };
            }
            _ => {}
        }
        if let Some(sig) = self.builtin_method_sig(&r, method) {
            return self.apply_sig(sig, args, span, env, effects);
        }
        if let Some(sig) = self.impl_method_sig(&r, method) {
            return self.apply_sig(sig, args, span, env, effects);
        }
        if let Type::TypeParam(_) = r {
            for a in args {
                self.check_expr_d(a, env, effects, false);
            }
            return self.fresh();
        }
        let mut names: Vec<&str> = builtin_method_names(&r).to_vec();
        let impl_names: Vec<String> = self
            .impls
            .iter()
            .flat_map(|i| i.methods.iter().map(|m| m.name.clone()))
            .collect();
        names.extend(impl_names.iter().map(|s| s.as_str()));
        let shown = format_type(&r);
        self.unknown_method(&shown, method, &names, span, args, env, effects)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn unknown_method(
        &mut self,
        owner: &str,
        method: &str,
        known: &[&str],
        span: &Span,
        args: &[Expr],
        env: &TypeEnv,
        effects: &mut HashSet<String>,
    ) -> Type {
        for a in args {
            self.check_expr_d(a, env, effects, false);
        }
        let mut diag = Diagnostic::error(error_codes::types::UNKNOWN_METHOD)
            .message(format!("No method `{}` on `{}`", method, owner))
            .span(span.clone());
        if let Some(similar) = super::closest_name(method, known) {
            diag = diag.note(Note::new(format!("did you mean `{}`?", similar)));
        } else if !known.is_empty() {
            let mut sorted: Vec<&str> = known.to_vec();
            sorted.sort();
            sorted.dedup();
            diag = diag.note(Note::new(format!(
                "available methods: {}",
                sorted.join(", ")
            )));
        }
        self.diagnostics.push(diag.build());
        Type::Unknown
    }

    /// Find a trait-impl method for a receiver of type `recv`.
    pub(crate) fn impl_method_sig(&mut self, recv: &Type, method: &str) -> Option<Sig> {
        let candidates: Vec<(Type, FnDef)> = self
            .impls
            .iter()
            .filter_map(|imp| {
                imp.methods
                    .iter()
                    .find(|m| m.name == method)
                    .map(|m| (imp.target.clone(), m.clone()))
            })
            .collect();
        for (target, def) in candidates {
            if !self.subst.clone().unify(&target, recv) || matches!(target, Type::Unknown) {
                continue;
            }
            self.subst.unify(&target, recv);
            let saved = self.self_type.replace(target.clone());
            let params: Vec<Type> = def
                .params
                .iter()
                .skip(1)
                .map(|p| self.resolve_type_expr(&p.ty))
                .collect();
            let ret = def
                .return_type
                .as_ref()
                .map(|t| self.resolve_type_expr(t))
                .unwrap_or(Type::Unit);
            self.self_type = saved;
            let mut sig = Sig::new(params, ret);
            for e in &def.effects {
                if let Some(s) = super::builtins::BUILTIN_EFFECTS.iter().find(|b| *b == e) {
                    sig = sig.with_effect(s);
                }
            }
            return Some(sig);
        }
        None
    }

    /// Type a lambda. `expected` (if a function type) supplies parameter and
    /// return types for unannotated parameters.
    pub(crate) fn check_lambda(
        &mut self,
        params: &[LambdaParam],
        return_type: &Option<Box<TypeExpr>>,
        body: &Block,
        expected: Option<&Type>,
        env: &TypeEnv,
        effects: &mut HashSet<String>,
    ) -> Type {
        let (exp_params, exp_ret) = match expected {
            Some(Type::Function {
                params: ps, ret, ..
            }) if ps.len() == params.len() => (Some(ps.clone()), Some((**ret).clone())),
            _ => (None, None),
        };
        let mut param_types = Vec::new();
        for (i, p) in params.iter().enumerate() {
            let from_ctx = exp_params.as_ref().map(|ps| ps[i].clone());
            let ty = match &p.ty {
                Some(t) => {
                    let declared = self.resolve_type_expr(t);
                    if let Some(ctx) = &from_ctx {
                        self.expect_type(ctx, &declared, &p.span, "Lambda parameter");
                    }
                    declared
                }
                None => from_ctx.unwrap_or_else(|| self.fresh()),
            };
            param_types.push(ty);
        }
        let ret = match return_type {
            Some(t) => self.resolve_type_expr(t),
            None => exp_ret.unwrap_or_else(|| self.fresh()),
        };

        let mut lambda_env = env.clone();
        self.push_lint_scope();
        for (p, ty) in params.iter().zip(param_types.iter()) {
            lambda_env.define_var(p.name.clone(), ty.clone(), false);
            self.lint_define_var(&p.name, &p.span);
        }
        self.return_stack.push(ret.clone());
        let unit_ret = self.subst.apply(&ret) == Type::Unit;
        let body_ty = self.check_block(body, &mut lambda_env, effects, unit_ret);
        self.return_stack.pop();
        self.pop_lint_scope();
        if !unit_ret {
            let at = body
                .expr
                .as_ref()
                .map(|e| e.span().clone())
                .unwrap_or_else(|| body.span.clone());
            self.expect_type(&body_ty, &ret, &at, "Lambda body");
        }
        Type::Function {
            params: param_types.iter().map(|t| self.subst.apply(t)).collect(),
            ret: Box::new(self.subst.apply(&ret)),
            effects: Vec::new(),
        }
    }
}

pub(crate) fn sig_to_fn(sig: Sig) -> Type {
    Type::Function {
        params: sig.params,
        ret: Box::new(sig.ret),
        effects: sig.effects.iter().map(|e| e.to_string()).collect(),
    }
}
