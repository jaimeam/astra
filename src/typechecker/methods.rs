//! Type signatures for methods on built-in value types.
//!
//! Mirrors `Interpreter::call_value_method` / `try_ho_method` in
//! `src/interpreter/methods.rs`. A method that is not listed here does not
//! exist at runtime, so calling it is a type error (E1017) rather than a
//! runtime crash.

use super::builtins::Sig;
use super::{Type, TypeChecker};

fn opt(t: Type) -> Type {
    Type::Option(Box::new(t))
}

fn list(t: Type) -> Type {
    Type::List(Box::new(t))
}

fn func(params: Vec<Type>, ret: Type) -> Type {
    Type::Function {
        params,
        ret: Box::new(ret),
        effects: vec![],
    }
}

/// Method names available on each built-in receiver kind (for suggestions
/// and documentation).
pub(crate) fn builtin_method_names(ty: &Type) -> &'static [&'static str] {
    match ty {
        Type::List(_) => &[
            "len",
            "get",
            "contains",
            "is_empty",
            "head",
            "last",
            "push",
            "set",
            "concat",
            "tail",
            "reverse",
            "sort",
            "take",
            "drop",
            "slice",
            "enumerate",
            "zip",
            "join",
            "map",
            "filter",
            "fold",
            "each",
            "any",
            "all",
            "flat_map",
            "find",
        ],
        Type::Text => &[
            "len",
            "to_upper",
            "to_lower",
            "trim",
            "contains",
            "starts_with",
            "ends_with",
            "split",
            "replace",
            "chars",
            "repeat",
            "index_of",
            "slice",
            "substring",
            "matches",
            "find_pattern",
            "find_all_pattern",
            "replace_pattern",
            "split_pattern",
        ],
        Type::Option(_) => &["unwrap", "is_some", "is_none", "unwrap_or", "map"],
        Type::Result(_, _) => &["unwrap", "is_ok", "is_err", "unwrap_or", "map", "map_err"],
        Type::Tuple(_) => &["len", "to_list"],
        Type::Named(n, args) if n == "Map" && args.len() == 2 => &[
            "len",
            "is_empty",
            "get",
            "contains_key",
            "keys",
            "values",
            "entries",
            "set",
            "remove",
        ],
        Type::Named(n, args) if n == "Set" && args.len() == 1 => &[
            "len",
            "is_empty",
            "contains",
            "add",
            "remove",
            "to_list",
            "union",
            "intersection",
        ],
        _ => &[],
    }
}

impl TypeChecker {
    /// Signature of `method` on a receiver of (resolved) type `recv`, or
    /// `None` if the built-in type has no such method. `self` is not part
    /// of the returned parameter list.
    pub(crate) fn builtin_method_sig(&mut self, recv: &Type, method: &str) -> Option<Sig> {
        match recv {
            Type::List(elem) => self.list_method_sig(elem, method),
            Type::Text => text_method_sig(method),
            Type::Option(inner) => self.option_method_sig(inner, method),
            Type::Result(ok, err) => self.result_method_sig(ok, err, method),
            Type::Tuple(_) => match method {
                "len" => Some(Sig::new(vec![], Type::Int)),
                "to_list" => {
                    let t = self.fresh();
                    Some(Sig::new(vec![], list(t)))
                }
                _ => None,
            },
            Type::Named(n, args) if n == "Map" && args.len() == 2 => {
                map_method_sig(&args[0], &args[1], method)
            }
            Type::Named(n, args) if n == "Set" && args.len() == 1 => {
                set_method_sig(&args[0], method)
            }
            _ => None,
        }
    }

    fn list_method_sig(&mut self, elem: &Type, method: &str) -> Option<Sig> {
        let t = elem.clone();
        let lt = list(t.clone());
        let sig = match method {
            "len" => Sig::new(vec![], Type::Int),
            "get" => Sig::new(vec![Type::Int], opt(t)),
            "contains" => Sig::new(vec![t], Type::Bool),
            "is_empty" => Sig::new(vec![], Type::Bool),
            "head" | "last" => Sig::new(vec![], opt(t)),
            "push" => Sig::new(vec![t], lt),
            "set" => Sig::new(vec![Type::Int, t], lt),
            "concat" => Sig::new(vec![lt.clone()], lt),
            "tail" | "reverse" | "sort" => Sig::new(vec![], lt),
            "take" | "drop" => Sig::new(vec![Type::Int], lt),
            "slice" => Sig::new(vec![Type::Int, Type::Int], lt),
            "enumerate" => Sig::new(
                vec![],
                list(Type::Record(vec![
                    ("index".to_string(), Type::Int),
                    ("value".to_string(), t),
                ])),
            ),
            "zip" => {
                let u = self.fresh();
                Sig::new(vec![list(u.clone())], list(Type::Tuple(vec![t, u])))
            }
            "join" => Sig::new(vec![Type::Text], Type::Text),
            "map" => {
                let u = self.fresh();
                Sig::new(vec![func(vec![t], u.clone())], list(u))
            }
            "filter" => Sig::new(vec![func(vec![t], Type::Bool)], lt),
            "fold" => {
                let acc = self.fresh();
                Sig::new(
                    vec![acc.clone(), func(vec![acc.clone(), t], acc.clone())],
                    acc,
                )
            }
            "each" => {
                let r = self.fresh();
                Sig::new(vec![func(vec![t], r)], Type::Unit)
            }
            "any" | "all" => Sig::new(vec![func(vec![t], Type::Bool)], Type::Bool),
            "flat_map" => {
                let u = self.fresh();
                Sig::new(vec![func(vec![t], list(u.clone()))], list(u))
            }
            "find" => Sig::new(vec![func(vec![t.clone()], Type::Bool)], opt(t)),
            _ => return None,
        };
        Some(sig)
    }

    fn option_method_sig(&mut self, inner: &Type, method: &str) -> Option<Sig> {
        let t = inner.clone();
        let sig = match method {
            "unwrap" => Sig::new(vec![], t),
            "is_some" | "is_none" => Sig::new(vec![], Type::Bool),
            "unwrap_or" => Sig::new(vec![t.clone()], t),
            "map" => {
                let u = self.fresh();
                Sig::new(vec![func(vec![t], u.clone())], opt(u))
            }
            _ => return None,
        };
        Some(sig)
    }

    fn result_method_sig(&mut self, ok: &Type, err: &Type, method: &str) -> Option<Sig> {
        let t = ok.clone();
        let e = err.clone();
        let sig = match method {
            "unwrap" => Sig::new(vec![], t),
            "is_ok" | "is_err" => Sig::new(vec![], Type::Bool),
            "unwrap_or" => Sig::new(vec![t.clone()], t),
            "map" => {
                let u = self.fresh();
                Sig::new(
                    vec![func(vec![t], u.clone())],
                    Type::Result(Box::new(u), Box::new(e)),
                )
            }
            "map_err" => {
                let f = self.fresh();
                Sig::new(
                    vec![func(vec![e], f.clone())],
                    Type::Result(Box::new(t), Box::new(f)),
                )
            }
            _ => return None,
        };
        Some(sig)
    }
}

fn text_method_sig(method: &str) -> Option<Sig> {
    let sig = match method {
        "len" => Sig::new(vec![], Type::Int),
        "to_upper" | "to_lower" | "trim" => Sig::new(vec![], Type::Text),
        "contains" | "starts_with" | "ends_with" | "matches" => {
            Sig::new(vec![Type::Text], Type::Bool)
        }
        "split" | "split_pattern" => Sig::new(vec![Type::Text], list(Type::Text)),
        "replace" | "replace_pattern" => Sig::new(vec![Type::Text, Type::Text], Type::Text),
        "chars" => Sig::new(vec![], list(Type::Text)),
        "repeat" => Sig::new(vec![Type::Int], Type::Text),
        "index_of" => Sig::new(vec![Type::Text], opt(Type::Int)),
        "slice" | "substring" => Sig::new(vec![Type::Int, Type::Int], Type::Text),
        "find_pattern" => Sig::new(
            vec![Type::Text],
            opt(super::builtins::regex_match_record(true)),
        ),
        "find_all_pattern" => Sig::new(
            vec![Type::Text],
            list(super::builtins::regex_match_record(false)),
        ),
        _ => return None,
    };
    Some(sig)
}

fn map_method_sig(k: &Type, v: &Type, method: &str) -> Option<Sig> {
    let m = Type::map(k.clone(), v.clone());
    let sig = match method {
        "len" => Sig::new(vec![], Type::Int),
        "is_empty" => Sig::new(vec![], Type::Bool),
        "get" => Sig::new(vec![k.clone()], opt(v.clone())),
        "contains_key" => Sig::new(vec![k.clone()], Type::Bool),
        "keys" => Sig::new(vec![], list(k.clone())),
        "values" => Sig::new(vec![], list(v.clone())),
        "entries" => Sig::new(vec![], list(Type::Tuple(vec![k.clone(), v.clone()]))),
        "set" => Sig::new(vec![k.clone(), v.clone()], m),
        "remove" => Sig::new(vec![k.clone()], m),
        _ => return None,
    };
    Some(sig)
}

fn set_method_sig(t: &Type, method: &str) -> Option<Sig> {
    let s = Type::set(t.clone());
    let sig = match method {
        "len" => Sig::new(vec![], Type::Int),
        "is_empty" => Sig::new(vec![], Type::Bool),
        "contains" => Sig::new(vec![t.clone()], Type::Bool),
        "add" | "remove" => Sig::new(vec![t.clone()], s),
        "to_list" => Sig::new(vec![], list(t.clone())),
        "union" | "intersection" => Sig::new(vec![s.clone()], s),
        _ => return None,
    };
    Some(sig)
}
