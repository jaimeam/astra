//! Typed pattern binding: every variable bound by a pattern receives the
//! type of the corresponding part of the scrutinee.

use super::{format_type, Type, TypeChecker, TypeEnv};
use crate::diagnostics::{error_codes, Diagnostic};
use crate::parser::ast::Pattern;

impl TypeChecker {
    /// Bind the variables of `pattern` (matched against a value of type `ty`)
    /// into `env`. Reports literal/variant/shape mismatches. When `lint` is
    /// set, bound names are tracked for the unused-variable lint.
    pub(crate) fn bind_pattern(
        &mut self,
        pattern: &Pattern,
        ty: &Type,
        env: &mut TypeEnv,
        lint: bool,
    ) {
        let ty = self.subst.apply(ty);
        match pattern {
            Pattern::Wildcard { .. } => {}
            Pattern::Ident { name, span, .. } => {
                env.define(name.clone(), ty);
                if lint {
                    self.lint_define_var(name, span);
                }
            }
            Pattern::IntLit { span, .. } => self.expect_pattern(&Type::Int, &ty, span),
            Pattern::FloatLit { span, .. } => self.expect_pattern(&Type::Float, &ty, span),
            Pattern::BoolLit { span, .. } => self.expect_pattern(&Type::Bool, &ty, span),
            Pattern::TextLit { span, .. } => self.expect_pattern(&Type::Text, &ty, span),
            Pattern::Tuple { elements, span, .. } => {
                let elem_tys: Vec<Type> = match &ty {
                    Type::Tuple(ts) if ts.len() == elements.len() => ts.clone(),
                    Type::Unknown | Type::Json => vec![ty.clone(); elements.len()],
                    _ => {
                        let fresh: Vec<Type> = elements.iter().map(|_| self.fresh()).collect();
                        self.expect_pattern(&Type::Tuple(fresh.clone()), &ty, span);
                        fresh
                    }
                };
                for (p, t) in elements.iter().zip(elem_tys.iter()) {
                    self.bind_pattern(p, t, env, lint);
                }
            }
            Pattern::Record { fields, span, .. } => {
                let ty = self.expand_alias(&ty);
                for (name, pat) in fields {
                    let field_ty = match &ty {
                        Type::Record(fs) => match fs.iter().find(|(n, _)| n == name) {
                            Some((_, t)) => t.clone(),
                            None => {
                                self.diagnostics.push(
                                    Diagnostic::error(error_codes::types::UNKNOWN_FIELD)
                                        .message(format!(
                                            "Pattern field `{}` does not exist on type `{}`",
                                            name,
                                            format_type(&ty)
                                        ))
                                        .span(span.clone())
                                        .build(),
                                );
                                Type::Unknown
                            }
                        },
                        Type::Json => Type::Json,
                        Type::Unknown => Type::Unknown,
                        _ => self.fresh(),
                    };
                    self.bind_pattern(pat, &field_ty, env, lint);
                }
            }
            Pattern::Variant {
                name, fields, span, ..
            } => {
                let field_tys = self.variant_pattern_fields(name, fields.len(), &ty, span);
                for (p, t) in fields.iter().zip(field_tys.iter()) {
                    self.bind_pattern(p, t, env, lint);
                }
            }
        }
    }

    fn expect_pattern(&mut self, pat_ty: &Type, scrutinee: &Type, span: &crate::diagnostics::Span) {
        if !self.subst.unify(pat_ty, scrutinee) {
            let msg = format!(
                "Pattern of type `{}` can never match a value of type `{}`",
                format_type(pat_ty),
                format_type(&self.subst.apply(scrutinee))
            );
            self.diagnostics.push(
                Diagnostic::error(error_codes::types::TYPE_MISMATCH)
                    .message(msg)
                    .span(span.clone())
                    .build(),
            );
        }
    }

    /// Types of the payload fields of variant `name` when matched against `ty`.
    fn variant_pattern_fields(
        &mut self,
        name: &str,
        arity: usize,
        ty: &Type,
        span: &crate::diagnostics::Span,
    ) -> Vec<Type> {
        let (expected_ty, field_tys): (Type, Vec<Type>) = match name {
            "Some" | "None" => {
                let t = self.fresh();
                let fields = if name == "Some" {
                    vec![t.clone()]
                } else {
                    vec![]
                };
                (Type::Option(Box::new(t)), fields)
            }
            "Ok" | "Err" => {
                let t = self.fresh();
                let e = self.fresh();
                let fields = if name == "Ok" {
                    vec![t.clone()]
                } else {
                    vec![e.clone()]
                };
                (Type::Result(Box::new(t), Box::new(e)), fields)
            }
            _ => match self.find_enum_for_variant(name, ty) {
                Some(enum_def) => {
                    let args: Vec<Type> =
                        enum_def.type_params.iter().map(|_| self.fresh()).collect();
                    let enum_ty = Type::Named(enum_def.name.clone(), args.clone());
                    let variant = enum_def
                        .variants
                        .iter()
                        .find(|v| v.name == name)
                        .cloned()
                        .expect("variant exists");
                    let saved = self.current_type_params.clone();
                    for tp in &enum_def.type_params {
                        self.current_type_params.insert(tp.clone());
                    }
                    let raw: Vec<Type> = variant
                        .fields
                        .iter()
                        .map(|f| self.resolve_type_expr(&f.ty))
                        .collect();
                    self.current_type_params = saved;
                    let mapping = enum_def
                        .type_params
                        .iter()
                        .cloned()
                        .zip(args.iter().cloned())
                        .collect();
                    let fields = raw
                        .iter()
                        .map(|t| self.substitute_type_params(t, &mapping))
                        .collect();
                    (enum_ty, fields)
                }
                None => {
                    self.diagnostics.push(
                        Diagnostic::error(error_codes::types::UNKNOWN_IDENTIFIER)
                            .message(format!("Unknown variant `{}` in pattern", name))
                            .span(span.clone())
                            .build(),
                    );
                    return vec![Type::Unknown; arity];
                }
            },
        };

        if !matches!(self.subst.apply(ty), Type::Unknown | Type::Json) {
            self.expect_pattern(&expected_ty, ty, span);
        }
        if field_tys.len() != arity && !(field_tys.is_empty() && arity == 0) {
            self.diagnostics.push(
                Diagnostic::error(error_codes::types::WRONG_ARGUMENT_COUNT)
                    .message(format!(
                        "Variant `{}` has {} field(s) but the pattern binds {}",
                        name,
                        field_tys.len(),
                        arity
                    ))
                    .span(span.clone())
                    .build(),
            );
            return vec![Type::Unknown; arity];
        }
        let json_like = matches!(self.subst.apply(ty), Type::Json);
        field_tys
            .into_iter()
            .map(|t| if json_like { Type::Json } else { t })
            .collect()
    }

    /// Find the enum that declares variant `name`, preferring the enum named
    /// by the scrutinee type when it is known.
    fn find_enum_for_variant(&self, name: &str, ty: &Type) -> Option<crate::parser::ast::EnumDef> {
        if let Type::Named(enum_name, _) = ty {
            if let Some(def) = self.env.lookup_enum(enum_name) {
                if def.variants.iter().any(|v| v.name == name) {
                    return Some(def.clone());
                }
            }
        }
        self.find_enum_containing_variant(name, &self.env)
    }
}
