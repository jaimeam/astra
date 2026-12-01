//! Shared "expected X, found Y" reporting with actionable hints.

use super::{format_type, Type, TypeChecker};
use crate::diagnostics::{error_codes, Diagnostic, Note, Span};

impl TypeChecker {
    pub(crate) fn type_error(&mut self, span: &Span, message: String) {
        self.diagnostics.push(
            Diagnostic::error(error_codes::types::TYPE_MISMATCH)
                .message(message)
                .span(span.clone())
                .build(),
        );
    }

    /// Require `actual` to be compatible with `expected`, binding type
    /// variables. Reports E1001 (with record-specific detail) on failure.
    pub(crate) fn expect_type(
        &mut self,
        actual: &Type,
        expected: &Type,
        span: &Span,
        context: &str,
    ) -> bool {
        let a = self.expand_alias(&self.subst.apply(actual));
        let e = self.expand_alias(&self.subst.apply(expected));
        if let (Type::Record(af), Type::Record(ef)) = (&a, &e) {
            let missing: Vec<&str> = ef
                .iter()
                .filter(|(n, _)| !af.iter().any(|(m, _)| m == n))
                .map(|(n, _)| n.as_str())
                .collect();
            let extra: Vec<&str> = af
                .iter()
                .filter(|(n, _)| !ef.iter().any(|(m, _)| m == n))
                .map(|(n, _)| n.as_str())
                .collect();
            if !missing.is_empty() || !extra.is_empty() {
                let mut parts = Vec::new();
                if !missing.is_empty() {
                    parts.push(format!("missing field(s) `{}`", missing.join("`, `")));
                }
                if !extra.is_empty() {
                    parts.push(format!("unknown field(s) `{}`", extra.join("`, `")));
                }
                let mut diag = Diagnostic::error(error_codes::types::TYPE_MISMATCH)
                    .message(format!(
                        "{}: record has {} (expected `{}`)",
                        context,
                        parts.join(" and "),
                        format_type(&e)
                    ))
                    .span(span.clone());
                for x in &extra {
                    if let Some(m) = super::closest_name(x, &missing) {
                        diag = diag.note(Note::new(format!(
                            "did you mean `{}` instead of `{}`?",
                            m, x
                        )));
                    }
                }
                self.diagnostics.push(diag.build());
                return false;
            }
            let mut ok = true;
            for (name, et) in ef {
                let at = &af.iter().find(|(n, _)| n == name).expect("field present").1;
                if !self.subst.unify(at, et) {
                    let msg = format!(
                        "{}: field `{}` expected `{}`, found `{}`",
                        context,
                        name,
                        format_type(&self.subst.apply(et)),
                        format_type(&self.subst.apply(at))
                    );
                    let mut diag = Diagnostic::error(error_codes::types::TYPE_MISMATCH)
                        .message(msg)
                        .span(span.clone());
                    if let Some(h) = self.mismatch_hint(at, et) {
                        diag = diag.note(Note::new(h));
                    }
                    self.diagnostics.push(diag.build());
                    ok = false;
                }
            }
            return ok;
        }
        if self.subst.unify(actual, expected) {
            return true;
        }
        let mut diag = Diagnostic::error(error_codes::types::TYPE_MISMATCH)
            .message(format!(
                "{}: expected `{}`, found `{}`",
                context,
                format_type(&self.subst.apply(expected)),
                format_type(&self.subst.apply(actual))
            ))
            .span(span.clone());
        if let Some(h) = self.mismatch_hint(actual, expected) {
            diag = diag.note(Note::new(h));
        }
        self.diagnostics.push(diag.build());
        false
    }

    /// An actionable hint for common mismatches (Option vs value, Int vs Float).
    pub(crate) fn mismatch_hint(&self, actual: &Type, expected: &Type) -> Option<String> {
        let a = self.subst.apply(actual);
        let e = self.subst.apply(expected);
        let compatible = |x: &Type, y: &Type| self.subst.clone().unify(x, y);
        match (&a, &e) {
            (Type::Option(inner), _) if compatible(inner, &e) => Some(
                "this value is an Option and may be None; unwrap it with `.unwrap_or(default)`, `match` or `?`"
                    .to_string(),
            ),
            (Type::Result(ok, _), _) if compatible(ok, &e) => Some(
                "this value is a Result and may be an error; unwrap it with `.unwrap_or(default)`, `match` or `?`"
                    .to_string(),
            ),
            (_, Type::Option(inner)) if compatible(&a, inner) => {
                Some("wrap the value with `Some(...)`".to_string())
            }
            (Type::Int, Type::Float) => {
                Some("use a Float literal such as `0.0`, or convert with `to_float(...)`".to_string())
            }
            (Type::Float, Type::Int) => Some("convert with `to_int(...)`".to_string()),
            _ => None,
        }
    }
}
