//! Cloudflare D1 backend for the `Db` capability (see ADR-010 and A13).
//!
//! When `ASTRA_DB_D1_URL` is set, `astra run` routes `Db.open` / `Db.exec` /
//! `Db.query` to the Cloudflare D1 HTTP API instead of a local SQLite file.
//! The `Db` effect's surface is unchanged, so a program that only makes the
//! simple calls keeps compiling and running unchanged; the database is fixed
//! by the URL (one D1 database per process), so `Db.open` is a no-op that
//! always succeeds.
//!
//! Configuration (environment variables):
//! - `ASTRA_DB_D1_URL`   the `/query` endpoint, e.g.
//!   `https://api.cloudflare.com/client/v4/accounts/<account>/d1/database/<id>/query`
//! - `ASTRA_DB_D1_TOKEN` optional; sent as `Authorization: Bearer <token>`
//!
//! Protocol (`POST {url}` with JSON body `{"sql", "params"}`):
//! - `params` are the native JSON types of each `DbCell` (number, string, null),
//!   so SQLite binds an integer parameter as an integer and a text parameter as
//!   text — a string `"1"` never matches an INTEGER column.
//! - The response is `{"success", "errors", "result": [{"success", "results",
//!   "meta": {"changes", "last_row_id"}}]}`. `results` is an array of row
//!   objects keyed by column name. A SQL error is reported in the top-level
//!   `errors` array (still an HTTP 200); an API/auth error is a non-2xx status
//!   with the same `errors` shape. Both become `Err`, never an abort.
//!
//! Error messages never contain the URL or the token. The URL itself holds no
//! secret (account and database ids), but the token must not leak: it is only
//! ever sent in the `Authorization` header.

use std::time::Duration;

use super::capabilities::{DbCapability, DbCell, DbRow, DbStatement};

const TIMEOUT: Duration = Duration::from_secs(20);

/// A `Db` capability backed by a Cloudflare D1 database over HTTP.
pub struct D1Db {
    url: String,
    token: Option<String>,
    agent: ureq::Agent,
}

impl D1Db {
    /// Build from environment variables; `None` if `ASTRA_DB_D1_URL` is unset
    /// or empty (the caller then falls back to a local SQLite file).
    pub fn from_env() -> Option<Self> {
        let url = std::env::var("ASTRA_DB_D1_URL").ok()?;
        let token = std::env::var("ASTRA_DB_D1_TOKEN")
            .ok()
            .filter(|t| !t.is_empty());
        Self::new(&url, token)
    }

    /// Build from an explicit URL and optional bearer token; `None` for an
    /// empty URL.
    pub fn new(url: &str, token: Option<String>) -> Option<Self> {
        let url = url.trim().trim_end_matches('/').to_string();
        if url.is_empty() {
            return None;
        }
        let agent = ureq::AgentBuilder::new().timeout(TIMEOUT).build();
        Some(Self { url, token, agent })
    }

    /// POST a request body and return the parsed JSON response, with the
    /// transport/status/API-error handling shared by `run` and `batch`.
    fn call(&self, body: serde_json::Value) -> Result<serde_json::Value, String> {
        let mut request = self
            .agent
            .post(&self.url)
            .set("Content-Type", "application/json");
        if let Some(token) = &self.token {
            request = request.set("Authorization", &format!("Bearer {}", token));
        }

        let response = match request.send_string(&body.to_string()) {
            Ok(response) => response,
            Err(ureq::Error::Status(_, response)) => response,
            Err(ureq::Error::Transport(t)) => {
                let detail = t.message().map(|m| format!(": {}", m)).unwrap_or_default();
                return Err(format!("D1 query failed ({}){}", t.kind(), detail));
            }
        };

        let status = response.status();
        let payload = response
            .into_string()
            .map_err(|e| format!("D1 query failed reading the response body: {}", e))?;

        let json: serde_json::Value = serde_json::from_str(&payload)
            .map_err(|e| format!("D1 query returned invalid JSON (HTTP {}): {}", status, e))?;

        // API-level and SQL-level errors share the `errors` array. Join every
        // message so the app sees the same `Result` it would from native SQLite.
        let api_errors = collect_errors(&json);
        if !api_errors.is_empty() {
            return Err(api_errors.join("; "));
        }

        if json.get("success").and_then(|v| v.as_bool()) == Some(false) {
            return Err("D1 query failed (success: false)".to_string());
        }

        Ok(json)
    }

    /// Send one statement and return the parsed `(rows, changes)`.
    fn run(&self, sql: &str, params: &[DbCell]) -> Result<(Vec<DbRow>, i64), String> {
        let body = serde_json::json!({
            "sql": sql,
            "params": params.iter().map(cell_to_json).collect::<Vec<_>>(),
        });
        let json = self.call(body)?;
        let (rows, changes) = parse_statement(
            json.get("result")
                .and_then(|v| v.as_array())
                .and_then(|a| a.first())
                .ok_or_else(|| "D1 query returned no result entry".to_string())?,
        )?;
        Ok((rows, changes))
    }
}

impl DbCapability for D1Db {
    fn open(&self, _path: &str) -> Result<(), String> {
        // The database is fixed by the URL; there is no file to open.
        Ok(())
    }

    fn exec(&self, sql: &str, params: &[DbCell]) -> Result<i64, String> {
        let (_, changes) = self.run(sql, params)?;
        Ok(changes)
    }

    fn query(&self, sql: &str, params: &[DbCell]) -> Result<Vec<DbRow>, String> {
        let (rows, _) = self.run(sql, params)?;
        Ok(rows)
    }

    fn batch(&self, statements: &[DbStatement]) -> Result<i64, String> {
        let body = serde_json::json!({
            "batch": statements
                .iter()
                .map(|(sql, params)| serde_json::json!({
                    "sql": sql,
                    "params": params.iter().map(cell_to_json).collect::<Vec<_>>(),
                }))
                .collect::<Vec<_>>(),
        });
        let json = self.call(body)?;
        let entries = json
            .get("result")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "D1 batch returned no result array".to_string())?;
        let mut total = 0i64;
        for entry in entries {
            let (_, changes) = parse_statement(entry)?;
            total += changes;
        }
        Ok(total)
    }
}

/// Parse one `result[i]` entry into its rows and `meta.changes`.
fn parse_statement(statement: &serde_json::Value) -> Result<(Vec<DbRow>, i64), String> {
    if statement.get("success").and_then(|v| v.as_bool()) == Some(false) {
        return Err("D1 statement failed (success: false)".to_string());
    }

    let results = statement
        .get("results")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "D1 statement has no `results` array".to_string())?;

    let mut rows = Vec::with_capacity(results.len());
    for result in results {
        let object = result
            .as_object()
            .ok_or_else(|| "D1 result row is not an object".to_string())?;
        let mut row = Vec::with_capacity(object.len());
        for (name, value) in object {
            row.push((name.clone(), cell_from_json(value)?));
        }
        rows.push(row);
    }

    let changes = statement
        .get("meta")
        .and_then(|m| m.get("changes"))
        .and_then(|c| c.as_i64())
        .unwrap_or(0);

    Ok((rows, changes))
}

fn collect_errors(json: &serde_json::Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(errors) = json.get("errors").and_then(|e| e.as_array()) {
        for error in errors {
            if let Some(message) = error.get("message").and_then(|m| m.as_str()) {
                out.push(message.to_string());
            }
        }
    }
    out
}

fn cell_to_json(cell: &DbCell) -> serde_json::Value {
    match cell {
        DbCell::Int(n) => serde_json::Value::Number(serde_json::Number::from(*n)),
        DbCell::Float(x) => serde_json::Number::from_f64(*x)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null),
        DbCell::Text(s) => serde_json::Value::String(s.clone()),
        DbCell::Null => serde_json::Value::Null,
    }
}

fn cell_from_json(value: &serde_json::Value) -> Result<DbCell, String> {
    match value {
        serde_json::Value::Null => Ok(DbCell::Null),
        serde_json::Value::Bool(b) => Ok(DbCell::Int(i64::from(*b))),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(DbCell::Int(i))
            } else if let Some(f) = n.as_f64() {
                Ok(DbCell::Float(f))
            } else {
                Err(format!("D1 returned an unsupported number `{}`", n))
            }
        }
        serde_json::Value::String(s) => Ok(DbCell::Text(s.clone())),
        serde_json::Value::Array(_) => {
            Err("D1 returned an array where a column value was expected".to_string())
        }
        serde_json::Value::Object(_) => {
            Err("D1 returned an object where a column value was expected".to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Recorded request: `(url, authorization header, body)`.
    type RecordedRequest = (String, String, String);

    /// A tiny in-memory D1 API server. It records requests and answers the way
    /// the real `/query` endpoint does (typed params in, typed rows out).
    fn spawn_server() -> (String, Arc<Mutex<Vec<RecordedRequest>>>) {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        let requests: Arc<Mutex<Vec<(String, String, String)>>> = Arc::default();
        let requests_cell = requests.clone();
        std::thread::spawn(move || {
            for mut request in server.incoming_requests() {
                let mut body = String::new();
                request.as_reader().read_to_string(&mut body).unwrap();
                let auth = request
                    .headers()
                    .iter()
                    .find(|h| h.field.as_str().as_str() == "Authorization")
                    .map(|h| h.value.as_str().to_string())
                    .unwrap_or_default();
                requests_cell
                    .lock()
                    .unwrap()
                    .push((request.url().to_string(), auth, body.clone()));

                let sql = extract_sql(&body);
                let response = match sql.as_str() {
                    "error" => r#"{"result":[{"success":false,"results":[],"meta":{}}],"success":true,"errors":[{"code":7500,"message":"no such table: x"}],"messages":[]}"#.to_string(),
                    "no-rows" => r#"{"result":[{"success":true,"results":[],"meta":{"changes":0}}],"success":true,"errors":[],"messages":[]}"#.to_string(),
                    "typed" => r#"{"result":[{"success":true,"results":[{"i":7,"f":2.5,"w":1.0,"t":"hi","n":null}],"meta":{"changes":0}}],"success":true,"errors":[],"messages":[]}"#.to_string(),
                    "insert" => r#"{"result":[{"success":true,"results":[],"meta":{"changes":3,"last_row_id":9}}],"success":true,"errors":[],"messages":[]}"#.to_string(),
                    _ => r#"{"result":[{"success":true,"results":[],"meta":{"changes":0}}],"success":true,"errors":[],"messages":[]}"#.to_string(),
                };
                let _ = request.respond(
                    tiny_http::Response::from_string(response).with_header(
                        tiny_http::Header::from_bytes(
                            &b"Content-Type"[..],
                            &b"application/json"[..],
                        )
                        .unwrap(),
                    ),
                );
            }
        });
        (format!("http://127.0.0.1:{}", port), requests)
    }

    /// The `sql` field of a request body, or the body if absent (for the
    /// "unreachable server" test the body is never read).
    fn extract_sql(body: &str) -> String {
        let json: serde_json::Value = serde_json::from_str(body).unwrap_or(serde_json::Value::Null);
        json.get("sql")
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .to_string()
    }

    #[test]
    fn open_is_a_no_op() {
        let db = D1Db::new("http://127.0.0.1:1", None).unwrap();
        assert!(db.open("anything").is_ok());
    }

    #[test]
    fn query_round_trips_typed_values() {
        let (url, _) = spawn_server();
        let db = D1Db::new(&url, Some("tok".into())).unwrap();
        let rows = db.query("typed", &[]).unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(cell(&row[..], "i"), Some(DbCell::Int(7)));
        assert_eq!(cell(&row[..], "f"), Some(DbCell::Float(2.5)));
        assert_eq!(cell(&row[..], "w"), Some(DbCell::Float(1.0)));
        assert_eq!(cell(&row[..], "t"), Some(DbCell::Text("hi".to_string())));
        assert_eq!(cell(&row[..], "n"), Some(DbCell::Null));
    }

    #[test]
    fn exec_returns_changes() {
        let (url, _) = spawn_server();
        let db = D1Db::new(&url, None).unwrap();
        assert_eq!(db.exec("insert", &[]).unwrap(), 3);
    }

    /// A server that answers one fixed JSON body to every POST, so tests can
    /// script the D1 batch response.
    fn spawn_fixed_server(response: &'static str) -> String {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        std::thread::spawn(move || {
            for mut request in server.incoming_requests() {
                let mut body = String::new();
                request.as_reader().read_to_string(&mut body).unwrap();
                let _ = request.respond(tiny_http::Response::from_string(response));
            }
        });
        format!("http://127.0.0.1:{}", port)
    }

    #[test]
    fn batch_sends_the_batch_form_and_sums_changes() {
        let url = spawn_fixed_server(
            r#"{"result":[{"success":true,"results":[],"meta":{"changes":1}},{"success":true,"results":[],"meta":{"changes":2}}],"success":true,"errors":[],"messages":[]}"#,
        );
        let db = D1Db::new(&url, None).unwrap();
        let statements = vec![
            ("INSERT INTO t VALUES (?)".to_string(), vec![DbCell::Int(1)]),
            ("INSERT INTO t VALUES (?)".to_string(), vec![DbCell::Int(2)]),
        ];
        assert_eq!(db.batch(&statements).unwrap(), 3);
    }

    #[test]
    fn batch_request_uses_the_batch_array_form() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        let bodies: Arc<Mutex<Vec<String>>> = Arc::default();
        let recorded = bodies.clone();
        std::thread::spawn(move || {
            for mut request in server.incoming_requests() {
                let mut body = String::new();
                request.as_reader().read_to_string(&mut body).unwrap();
                recorded.lock().unwrap().push(body);
                let _ = request.respond(tiny_http::Response::from_string(
                    r#"{"result":[{"success":true,"results":[],"meta":{"changes":0}}],"success":true,"errors":[],"messages":[]}"#,
                ));
            }
        });
        let db = D1Db::new(&format!("http://127.0.0.1:{}", port), None).unwrap();
        let _ = db.batch(&[
            ("INSERT INTO a VALUES (?)".to_string(), vec![DbCell::Int(1)]),
            (
                "INSERT INTO b VALUES (?, ?)".to_string(),
                vec![DbCell::Text("x".into()), DbCell::Null],
            ),
        ]);
        let body: serde_json::Value = serde_json::from_str(&bodies.lock().unwrap()[0]).unwrap();
        let batch = body.get("batch").unwrap().as_array().unwrap();
        assert_eq!(batch.len(), 2);
        assert_eq!(
            batch[0].get("sql").unwrap().as_str(),
            Some("INSERT INTO a VALUES (?)")
        );
        assert!(batch[0].get("params").unwrap().as_array().unwrap()[0].is_i64());
        assert_eq!(
            batch[1].get("params").unwrap().as_array().unwrap()[1],
            serde_json::Value::Null
        );
    }

    #[test]
    fn batch_propagates_an_error() {
        let url = spawn_fixed_server(
            r#"{"result":null,"success":true,"errors":[{"code":7500,"message":"no such table: t"}],"messages":[]}"#,
        );
        let db = D1Db::new(&url, None).unwrap();
        let err = db
            .batch(&[("INSERT INTO t VALUES (?)".to_string(), vec![DbCell::Int(1)])])
            .unwrap_err();
        assert_eq!(err, "no such table: t");
    }

    #[test]
    fn params_are_sent_as_native_json_types() {
        let (url, requests) = spawn_server();
        let db = D1Db::new(&url, Some("tok".into())).unwrap();
        let _ = db.query(
            "x",
            &[
                DbCell::Int(1),
                DbCell::Float(2.5),
                DbCell::Text("a".into()),
                DbCell::Null,
            ],
        );
        let (_, auth, body) = &requests.lock().unwrap()[0];
        assert_eq!(auth, "Bearer tok");
        let json: serde_json::Value = serde_json::from_str(body).unwrap();
        let params = json.get("params").unwrap().as_array().unwrap();
        assert!(params[0].is_i64());
        assert_eq!(params[0].as_i64(), Some(1));
        assert!(params[1].is_f64());
        assert_eq!(params[1].as_f64(), Some(2.5));
        assert_eq!(params[2].as_str(), Some("a"));
        assert!(params[3].is_null());
    }

    #[test]
    fn a_sql_error_is_an_err_not_an_abort() {
        let (url, _) = spawn_server();
        let db = D1Db::new(&url, None).unwrap();
        let err = db.query("error", &[]).unwrap_err();
        assert_eq!(err, "no such table: x");
    }

    #[test]
    fn no_result_entries_is_an_err() {
        // A server that returns an empty `result` array.
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        std::thread::spawn(move || {
            for mut request in server.incoming_requests() {
                let mut body = String::new();
                request.as_reader().read_to_string(&mut body).unwrap();
                let _ = request.respond(tiny_http::Response::from_string(
                    r#"{"result":[],"success":true,"errors":[]}"#,
                ));
            }
        });
        let db = D1Db::new(&format!("http://127.0.0.1:{}", port), None).unwrap();
        assert!(db.query("anything", &[]).is_err());
    }

    #[test]
    fn a_transport_error_does_not_contain_the_url() {
        // No server on this port; the URL (with account/db ids) must not leak.
        let db = D1Db::new("http://127.0.0.1:1/accounts/x/d1/database/y/query", None).unwrap();
        let err = db.query("anything", &[]).unwrap_err();
        assert!(!err.contains("accounts"), "error leaked the URL: {}", err);
        assert!(!err.contains("database"), "error leaked the URL: {}", err);
    }

    fn cell(row: &[(String, DbCell)], name: &str) -> Option<DbCell> {
        row.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone())
    }
}
