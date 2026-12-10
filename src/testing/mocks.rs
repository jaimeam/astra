//! Test doubles for effects that touch the outside world: `Db.memory()`,
//! `Net.replay(...)` and `Fs.read_only(...)`.
//!
//! They are selected by a test's `using effects(...)` clause. Their arguments
//! are read from the clause's syntax (literals only), not evaluated, so a
//! mock is fully known before the test body runs.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::interpreter::{FsCapability, HttpRequest, HttpResponse, NetCapability, Value};
use crate::parser::ast::Expr;

// ---------------------------------------------------------------------------
// Net.replay
// ---------------------------------------------------------------------------

/// One canned exchange: a request key and what to answer.
#[derive(Debug, Clone, PartialEq)]
pub struct NetFixture {
    pub method: String,
    pub url: String,
    pub reply: Result<HttpResponse, String>,
}

/// Requests that matched no fixture, shared between the mock and the test
/// runner so the runner can fail the test after its body ran.
pub type UnmatchedLog = Rc<RefCell<Vec<String>>>;

/// A `Net` capability answering from fixtures keyed by `(method, url)`.
///
/// Fixtures with the same key are served in order; the last one keeps being
/// served once the others are used. A request with no fixture returns `Err`
/// to the program and is recorded so the test fails.
pub struct ReplayNet {
    fixtures: Vec<NetFixture>,
    served: RefCell<Vec<usize>>,
    unmatched: UnmatchedLog,
}

impl ReplayNet {
    pub fn new(fixtures: Vec<NetFixture>) -> Self {
        let served = vec![0; fixtures.len()];
        Self {
            fixtures,
            served: RefCell::new(served),
            unmatched: Rc::new(RefCell::new(Vec::new())),
        }
    }

    /// Handle to the list of unmatched requests (`"METHOD url"`).
    pub fn unmatched(&self) -> UnmatchedLog {
        Rc::clone(&self.unmatched)
    }

    fn answer(&self, method: &str, url: &str) -> Result<HttpResponse, String> {
        let method = method.trim().to_ascii_uppercase();
        let candidates: Vec<usize> = self
            .fixtures
            .iter()
            .enumerate()
            .filter(|(_, f)| f.method == method && f.url == url)
            .map(|(i, _)| i)
            .collect();
        let Some(&last) = candidates.last() else {
            let key = format!("{} {}", method, url);
            self.unmatched.borrow_mut().push(key.clone());
            return Err(format!("Net.replay: no fixture for {}", key));
        };
        let mut served = self.served.borrow_mut();
        let pick = candidates
            .iter()
            .copied()
            .find(|&i| served[i] == 0)
            .unwrap_or(last);
        served[pick] += 1;
        self.fixtures[pick].reply.clone()
    }

    /// `Net.get`/`Net.post` semantics: a 2xx body is `Ok`, anything else `Err`.
    fn answer_body(&self, method: &str, url: &str) -> Result<Value, String> {
        let resp = self.answer(method, url)?;
        if (200..300).contains(&resp.status) {
            Ok(Value::Text(resp.body))
        } else {
            Err(format!(
                "HTTP {} failed: status code {}",
                method, resp.status
            ))
        }
    }
}

impl NetCapability for ReplayNet {
    fn get(&self, url: &str) -> Result<Value, String> {
        self.answer_body("GET", url)
    }

    fn post(&self, url: &str, _body: &str) -> Result<Value, String> {
        self.answer_body("POST", url)
    }

    fn request(&self, req: &HttpRequest) -> Result<HttpResponse, String> {
        self.answer(&req.method, &req.url)
    }
}

/// Parse a fixture file: a JSON array of objects with `method`, `url` and
/// either `error` (a transport error text) or `status` (default 200),
/// `headers` (object of text values, default none) and `body` (text, or any
/// other JSON value, which is serialized; default empty).
pub fn parse_net_fixtures(json: &str) -> Result<Vec<NetFixture>, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("invalid JSON: {}", e))?;
    let items = value
        .as_array()
        .ok_or("expected a JSON array of fixtures")?;
    items
        .iter()
        .enumerate()
        .map(|(i, item)| fixture_from_json(item).map_err(|e| format!("fixture {}: {}", i, e)))
        .collect()
}

fn fixture_from_json(item: &serde_json::Value) -> Result<NetFixture, String> {
    let obj = item.as_object().ok_or("expected an object")?;
    let text = |key: &str| -> Result<String, String> {
        obj.get(key)
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .ok_or(format!("`{}` must be text", key))
    };
    let method = text("method")?.trim().to_ascii_uppercase();
    let url = text("url")?;
    if obj.contains_key("error") {
        return Ok(NetFixture {
            method,
            url,
            reply: Err(text("error")?),
        });
    }
    let status = match obj.get("status") {
        None => 200,
        Some(v) => v.as_i64().ok_or("`status` must be an integer")?,
    };
    let mut headers: Vec<(String, String)> = Vec::new();
    if let Some(h) = obj.get("headers") {
        let h = h.as_object().ok_or("`headers` must be an object")?;
        for (name, v) in h {
            let v = v
                .as_str()
                .ok_or(format!("header `{}` must be text", name))?;
            headers.push((name.to_ascii_lowercase(), v.to_string()));
        }
    }
    let body = match obj.get("body") {
        None => String::new(),
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    };
    Ok(NetFixture {
        method,
        url,
        reply: Ok(HttpResponse {
            status,
            headers,
            body,
        }),
    })
}

/// Build fixtures from `Net.replay(...)`'s argument: a text literal naming a
/// fixture file (relative to `base`), or a list literal of records with
/// literal fields `method`, `url`, and `status`/`body` or `error`.
pub fn net_fixtures_from_expr(arg: Option<&Expr>, base: &Path) -> Result<Vec<NetFixture>, String> {
    match arg {
        Some(Expr::TextLit { value, .. }) => {
            let path = base.join(value);
            let json = std::fs::read_to_string(&path)
                .map_err(|e| format!("cannot read fixture file `{}`: {}", value, e))?;
            parse_net_fixtures(&json).map_err(|e| format!("fixture file `{}`: {}", value, e))
        }
        Some(Expr::ListLit { elements, .. }) => elements
            .iter()
            .enumerate()
            .map(|(i, e)| fixture_from_record(e).map_err(|m| format!("fixture {}: {}", i, m)))
            .collect(),
        _ => Err(
            "Net.replay expects a fixture file path (text literal) or a list of record literals"
                .to_string(),
        ),
    }
}

fn fixture_from_record(expr: &Expr) -> Result<NetFixture, String> {
    let Expr::Record { fields, .. } = expr else {
        return Err("expected a record literal".to_string());
    };
    let field = |name: &str| fields.iter().find(|(n, _)| n == name).map(|(_, e)| e);
    let text = |name: &str| -> Result<Option<String>, String> {
        match field(name).map(|e| e.as_ref()) {
            None => Ok(None),
            Some(Expr::TextLit { value, .. }) => Ok(Some(value.clone())),
            Some(_) => Err(format!("`{}` must be a text literal", name)),
        }
    };
    for (name, _) in fields {
        if !["method", "url", "status", "body", "error"].contains(&name.as_str()) {
            return Err(format!("unknown field `{}`", name));
        }
    }
    let method = text("method")?
        .ok_or("missing `method`")?
        .trim()
        .to_ascii_uppercase();
    let url = text("url")?.ok_or("missing `url`")?;
    if let Some(error) = text("error")? {
        return Ok(NetFixture {
            method,
            url,
            reply: Err(error),
        });
    }
    let status = match field("status").map(|e| e.as_ref()) {
        None => 200,
        Some(Expr::IntLit { value, .. }) => *value,
        Some(_) => return Err("`status` must be an integer literal".to_string()),
    };
    Ok(NetFixture {
        method,
        url,
        reply: Ok(HttpResponse {
            status,
            headers: Vec::new(),
            body: text("body")?.unwrap_or_default(),
        }),
    })
}

// ---------------------------------------------------------------------------
// Fs.read_only
// ---------------------------------------------------------------------------

/// An `Fs` capability that reads real files inside one directory and refuses
/// every write. Relative paths are resolved against `base` (the project root),
/// the same way a program run from the project root sees them.
pub struct ReadOnlyFs {
    base: PathBuf,
    root: PathBuf,
}

impl ReadOnlyFs {
    /// `dir` is relative to `base` (or absolute) and must exist.
    pub fn new(base: &Path, dir: &str) -> Result<Self, String> {
        let root = std::fs::canonicalize(base.join(dir))
            .map_err(|e| format!("Fs.read_only: cannot open directory `{}`: {}", dir, e))?;
        if !root.is_dir() {
            return Err(format!("Fs.read_only: `{}` is not a directory", dir));
        }
        Ok(Self {
            base: base.to_path_buf(),
            root,
        })
    }

    /// The canonical path of `path` if it exists inside the root.
    fn resolve(&self, path: &str) -> Result<PathBuf, String> {
        let full = std::fs::canonicalize(self.base.join(path))
            .map_err(|e| format!("cannot read `{}`: {}", path, e))?;
        if full.starts_with(&self.root) {
            Ok(full)
        } else {
            Err(format!(
                "Fs.read_only: `{}` is outside the readable directory",
                path
            ))
        }
    }
}

impl FsCapability for ReadOnlyFs {
    fn read(&self, path: &str) -> Result<String, String> {
        let full = self.resolve(path)?;
        std::fs::read_to_string(full).map_err(|e| format!("cannot read `{}`: {}", path, e))
    }

    fn write(&self, path: &str, _content: &str) -> Result<(), String> {
        Err(format!(
            "Fs.read_only: writes are not allowed in this test (`{}`)",
            path
        ))
    }

    fn exists(&self, path: &str) -> bool {
        self.resolve(path).is_ok()
    }
}

#[cfg(test)]
#[path = "mocks_tests.rs"]
mod tests;
