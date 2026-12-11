//! Type signatures for built-in functions and effect operations.
//!
//! Every name dispatched by the interpreter's built-in `match` (see
//! `src/interpreter/mod.rs`) and every effect method (see
//! `src/interpreter/methods.rs`) must have a signature here. The signatures
//! mirror the *runtime* behaviour exactly — e.g. `read_file` returns
//! `Result[Text, Text]` because that is what the interpreter produces. See
//! ADR-005 and ADR-009.

use super::{Type, TypeChecker};

/// Names of the built-in effects.
pub(crate) const BUILTIN_EFFECTS: &[&str] = &["Console", "Fs", "Net", "Clock", "Rand", "Env", "Db"];

/// Names handled by the interpreter's built-in function dispatch.
pub(crate) const BUILTIN_FUNCTIONS: &[&str] = &[
    "assert",
    "assert_eq",
    "print",
    "println",
    "len",
    "to_text",
    "range",
    "abs",
    "min",
    "max",
    "pow",
    "to_int",
    "to_float",
    "sqrt",
    "floor",
    "ceil",
    "round",
    "read_file",
    "write_file",
    "http_get",
    "http_post",
    "random_int",
    "random_bool",
    "current_time_millis",
    "get_env",
    "json_parse",
    "json_try_parse",
    "json_kind",
    "json_stringify",
    "regex_match",
    "regex_find_all",
    "regex_replace",
    "regex_split",
    "regex_is_match",
];

/// A resolved signature for a call: parameter types, return type, effects.
#[derive(Debug, Clone)]
pub(crate) struct Sig {
    pub params: Vec<Type>,
    pub ret: Type,
    pub effects: Vec<&'static str>,
}

impl Sig {
    pub fn new(params: Vec<Type>, ret: Type) -> Self {
        Self {
            params,
            ret,
            effects: Vec::new(),
        }
    }

    pub fn with_effect(mut self, effect: &'static str) -> Self {
        self.effects.push(effect);
        self
    }
}

fn opt(t: Type) -> Type {
    Type::Option(Box::new(t))
}

fn res(ok: Type, err: Type) -> Type {
    Type::Result(Box::new(ok), Box::new(err))
}

fn list(t: Type) -> Type {
    Type::List(Box::new(t))
}

/// Record produced by regex matches: `{ matched, start, end }`.
pub(crate) fn regex_match_record(with_groups: bool) -> Type {
    let mut fields = vec![
        ("matched".to_string(), Type::Text),
        ("start".to_string(), Type::Int),
        ("end".to_string(), Type::Int),
    ];
    if with_groups {
        fields.push(("groups".to_string(), list(opt(Type::Text))));
    }
    Type::Record(fields)
}

/// Argument record of `Net.request`.
pub(crate) fn http_request_record() -> Type {
    Type::Record(vec![
        ("method".to_string(), Type::Text),
        ("url".to_string(), Type::Text),
        ("headers".to_string(), Type::map(Type::Text, Type::Text)),
        ("body".to_string(), Type::Text),
        ("timeout_ms".to_string(), Type::Int),
    ])
}

/// The `DbValue` enum from `std.db` (parameters and cells of `Db` calls).
pub(crate) fn db_value() -> Type {
    Type::Named("DbValue".to_string(), Vec::new())
}

/// Success record of `Net.request`.
pub(crate) fn http_response_record() -> Type {
    Type::Record(vec![
        ("status".to_string(), Type::Int),
        ("headers".to_string(), Type::map(Type::Text, Type::Text)),
        ("body".to_string(), Type::Text),
    ])
}

impl TypeChecker {
    /// Signature of a built-in function whose type does not depend on its
    /// argument types. Overloaded built-ins (`to_int`, `abs`, ...) are
    /// handled in `check_builtin_call`.
    pub(crate) fn simple_builtin_sig(&mut self, name: &str) -> Option<Sig> {
        let sig = match name {
            "print" | "println" => {
                let a = self.fresh();
                Sig::new(vec![a], Type::Unit).with_effect("Console")
            }
            "assert" => Sig::new(vec![Type::Bool], Type::Unit),
            "to_text" => {
                let a = self.fresh();
                Sig::new(vec![a], Type::Text)
            }
            "range" => Sig::new(vec![Type::Int, Type::Int], list(Type::Int)),
            "sqrt" | "floor" | "ceil" | "round" => {
                // Accept Int or Float; result is always Float at runtime.
                let a = self.fresh();
                Sig::new(vec![a], Type::Float)
            }
            "read_file" => {
                Sig::new(vec![Type::Text], res(Type::Text, Type::Text)).with_effect("Fs")
            }
            "write_file" => Sig::new(vec![Type::Text, Type::Text], res(Type::Unit, Type::Text))
                .with_effect("Fs"),
            "http_get" => {
                Sig::new(vec![Type::Text], res(Type::Text, Type::Text)).with_effect("Net")
            }
            "http_post" => Sig::new(vec![Type::Text, Type::Text], res(Type::Text, Type::Text))
                .with_effect("Net"),
            "random_int" => Sig::new(vec![Type::Int, Type::Int], Type::Int).with_effect("Rand"),
            "random_bool" => Sig::new(vec![], Type::Bool).with_effect("Rand"),
            "current_time_millis" => Sig::new(vec![], Type::Int).with_effect("Clock"),
            "get_env" => Sig::new(vec![Type::Text], opt(Type::Text)).with_effect("Env"),
            "json_parse" => Sig::new(vec![Type::Text], Type::Json),
            "json_try_parse" => Sig::new(vec![Type::Text], res(Type::Json, Type::Text)),
            "json_kind" => Sig::new(vec![Type::Json], Type::Text),
            "json_stringify" => {
                let a = self.fresh();
                Sig::new(vec![a], Type::Text)
            }
            "regex_match" => Sig::new(vec![Type::Text, Type::Text], opt(regex_match_record(true))),
            "regex_find_all" => Sig::new(
                vec![Type::Text, Type::Text],
                list(regex_match_record(false)),
            ),
            "regex_replace" => Sig::new(vec![Type::Text, Type::Text, Type::Text], Type::Text),
            "regex_split" => Sig::new(vec![Type::Text, Type::Text], list(Type::Text)),
            "regex_is_match" => Sig::new(vec![Type::Text, Type::Text], Type::Bool),
            _ => return None,
        };
        Some(sig)
    }

    /// Signature of an operation on a built-in effect (`Console.println`, ...).
    /// Returns `None` if the effect has no such operation.
    pub(crate) fn effect_method_sig(&mut self, effect: &str, method: &str) -> Option<Sig> {
        let sig = match (effect, method) {
            ("Console", "print") | ("Console", "println") => {
                let a = self.fresh();
                Sig::new(vec![a], Type::Unit)
            }
            ("Console", "read_line") => Sig::new(vec![], opt(Type::Text)),
            ("Fs", "read") => Sig::new(vec![Type::Text], res(Type::Text, Type::Text)),
            ("Fs", "write") => Sig::new(vec![Type::Text, Type::Text], res(Type::Unit, Type::Text)),
            ("Fs", "exists") => Sig::new(vec![Type::Text], Type::Bool),
            ("Net", "get") => Sig::new(vec![Type::Text], res(Type::Text, Type::Text)),
            ("Net", "post") => Sig::new(vec![Type::Text, Type::Text], res(Type::Text, Type::Text)),
            ("Net", "request") => Sig::new(
                vec![http_request_record()],
                res(http_response_record(), Type::Text),
            ),
            ("Net", "serve") => {
                let req = self.fresh();
                let resp = self.fresh();
                Sig::new(
                    vec![
                        Type::Int,
                        Type::Function {
                            params: vec![req],
                            ret: Box::new(resp),
                            effects: vec![],
                        },
                    ],
                    Type::Unit,
                )
            }
            ("Clock", "now") => Sig::new(vec![], Type::Int),
            ("Clock", "sleep") => Sig::new(vec![Type::Int], Type::Unit),
            ("Clock", "today") => Sig::new(vec![], Type::Text),
            ("Rand", "int") => Sig::new(vec![Type::Int, Type::Int], Type::Int),
            ("Rand", "bool") => Sig::new(vec![], Type::Bool),
            ("Rand", "float") => Sig::new(vec![], Type::Float),
            ("Env", "get") => Sig::new(vec![Type::Text], opt(Type::Text)),
            ("Env", "args") => Sig::new(vec![], list(Type::Text)),
            ("Db", "open") => Sig::new(vec![Type::Text], res(Type::Unit, Type::Text)),
            ("Db", "exec") => Sig::new(
                vec![Type::Text, list(db_value())],
                res(Type::Int, Type::Text),
            ),
            ("Db", "query") => Sig::new(
                vec![Type::Text, list(db_value())],
                res(list(Type::map(Type::Text, db_value())), Type::Text),
            ),
            ("Db", "batch") => Sig::new(
                vec![list(Type::Record(vec![
                    ("sql".to_string(), Type::Text),
                    ("params".to_string(), list(db_value())),
                ]))],
                res(Type::Int, Type::Text),
            ),
            _ => return None,
        };
        Some(sig)
    }

    /// Known operation names for a built-in effect (for suggestions).
    pub(crate) fn effect_method_names(effect: &str) -> &'static [&'static str] {
        match effect {
            "Console" => &["print", "println", "read_line"],
            "Fs" => &["read", "write", "exists"],
            "Net" => &["get", "post", "request", "serve"],
            "Clock" => &["now", "sleep", "today"],
            "Rand" => &["int", "bool", "float"],
            "Env" => &["get", "args"],
            "Db" => &["open", "exec", "query", "batch"],
            "Map" => &["new", "from"],
            "Set" => &["new", "from"],
            _ => &[],
        }
    }

    /// Signature of `Map.new`, `Map.from`, `Set.new`, `Set.from`.
    pub(crate) fn static_collection_sig(&mut self, ns: &str, method: &str) -> Option<Sig> {
        let sig = match (ns, method) {
            ("Map", "new") => {
                let k = self.fresh();
                let v = self.fresh();
                Sig::new(vec![], Type::map(k, v))
            }
            ("Map", "from") => {
                let k = self.fresh();
                let v = self.fresh();
                Sig::new(
                    vec![list(Type::Tuple(vec![k.clone(), v.clone()]))],
                    Type::map(k, v),
                )
            }
            ("Set", "new") => {
                let t = self.fresh();
                Sig::new(vec![], Type::set(t))
            }
            ("Set", "from") => {
                let t = self.fresh();
                Sig::new(vec![list(t.clone())], Type::set(t))
            }
            _ => return None,
        };
        Some(sig)
    }
}
