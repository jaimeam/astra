//! Capability traits and mock implementations for the Astra effect system.

use super::value::Value;

/// An HTTP request for `Net.request`.
#[derive(Debug, Clone, PartialEq)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
    /// Whole-request timeout in milliseconds; `0` or less means no timeout.
    pub timeout_ms: i64,
}

/// An HTTP response for `Net.request`. Any status code (including 4xx and
/// 5xx) is a response; only transport failures are errors.
#[derive(Debug, Clone, PartialEq)]
pub struct HttpResponse {
    pub status: i64,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

/// Capability interface for Net effect
pub trait NetCapability {
    fn get(&self, url: &str) -> Result<Value, String>;
    fn post(&self, url: &str, body: &str) -> Result<Value, String>;
    /// General HTTP call. The default refuses, so capabilities written before
    /// `Net.request` existed keep compiling.
    fn request(&self, _req: &HttpRequest) -> Result<HttpResponse, String> {
        Err("Net.request is not supported by this Net capability".to_string())
    }
}

/// Perform an HTTP request over the network with `ureq`.
///
/// Non-2xx statuses are returned as `Ok`. Transport errors never contain the
/// request URL (URLs often carry secrets such as API tokens), only the
/// error kind and a short message.
pub fn perform_http_request(req: &HttpRequest) -> Result<HttpResponse, String> {
    let method = req.method.trim().to_ascii_uppercase();
    if method.is_empty() || !method.chars().all(|c| c.is_ascii_alphabetic()) {
        return Err(format!("invalid HTTP method '{}'", req.method));
    }
    let agent = ureq::AgentBuilder::new().build();
    let mut request = agent.request(&method, &req.url);
    if req.timeout_ms > 0 {
        request = request.timeout(std::time::Duration::from_millis(req.timeout_ms as u64));
    }
    for (name, value) in &req.headers {
        request = request.set(name, value);
    }
    let result = if method == "GET" || method == "HEAD" || req.body.is_empty() {
        request.call()
    } else {
        request.send_string(&req.body)
    };
    let response = match result {
        Ok(response) => response,
        Err(ureq::Error::Status(_, response)) => response,
        Err(ureq::Error::Transport(t)) => {
            let detail = t.message().map(|m| format!(": {}", m)).unwrap_or_default();
            return Err(format!("HTTP {} failed ({}){}", method, t.kind(), detail));
        }
    };
    let status = response.status() as i64;
    let mut headers: Vec<(String, String)> = Vec::new();
    for name in response.headers_names() {
        let lower = name.to_ascii_lowercase();
        if headers.iter().any(|(n, _)| *n == lower) {
            continue;
        }
        let value = response.all(&name).join(", ");
        headers.push((lower, value));
    }
    let body = response
        .into_string()
        .map_err(|e| format!("HTTP {} failed reading the response body: {}", method, e))?;
    Ok(HttpResponse {
        status,
        headers,
        body,
    })
}

/// Capability interface for Fs effect
pub trait FsCapability {
    fn read(&self, path: &str) -> Result<String, String>;
    fn write(&self, path: &str, content: &str) -> Result<(), String>;
    fn exists(&self, path: &str) -> bool;
}

/// Capability interface for Clock effect
pub trait ClockCapability {
    fn now(&self) -> i64;
    fn sleep(&self, millis: u64);
    /// Return the current date as "YYYY-MM-DD" string
    fn today(&self) -> String {
        // Default implementation: derive from now() millis
        let millis = self.now();
        let secs = millis / 1000;
        // Convert unix timestamp to date components
        let days = secs / 86400;
        // Civil date from days since epoch (algorithm from Howard Hinnant)
        let z = days + 719468;
        let era = if z >= 0 { z } else { z - 146096 } / 146097;
        let doe = (z - era * 146097) as u64; // day of era [0, 146096]
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // year of era [0, 399]
        let y = (yoe as i64) + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // day of year [0, 365]
        let mp = (5 * doy + 2) / 153; // month index [0, 11]
        let d = doy - (153 * mp + 2) / 5 + 1; // day [1, 31]
        let m = if mp < 10 { mp + 3 } else { mp - 9 }; // month [1, 12]
        let y = if m <= 2 { y + 1 } else { y };
        format!("{:04}-{:02}-{:02}", y, m, d)
    }
}

/// Capability interface for Rand effect
pub trait RandCapability {
    fn int(&self, min: i64, max: i64) -> i64;
    fn bool(&self) -> bool;
    fn float(&self) -> f64;
}

/// Capability interface for Console effect
pub trait ConsoleCapability {
    fn print(&self, text: &str);
    fn println(&self, text: &str);
    fn read_line(&self) -> Option<String>;
}

/// Capability interface for Env effect
pub trait EnvCapability {
    fn get(&self, name: &str) -> Option<String>;
    fn args(&self) -> Vec<String>;
}

/// A value crossing the `Db` boundary: a bound parameter or a result cell.
/// Astra's `DbBool` is sent as `Int` (SQLite has no boolean type).
#[derive(Debug, Clone, PartialEq)]
pub enum DbCell {
    Int(i64),
    Float(f64),
    Text(String),
    Null,
}

/// One result row: `(column name, value)` in column order.
pub type DbRow = Vec<(String, DbCell)>;

/// One statement of a `Db.batch`: SQL plus bound parameters.
pub type DbStatement = (String, Vec<DbCell>);

/// Capability interface for Db effect (one connection per capability).
pub trait DbCapability {
    /// Open (or create) the database at `path`, replacing any open connection.
    fn open(&self, path: &str) -> Result<(), String>;
    /// Run one statement with bound parameters; returns the rows changed.
    fn exec(&self, sql: &str, params: &[DbCell]) -> Result<i64, String>;
    /// Run one query with bound parameters; returns every row.
    fn query(&self, sql: &str, params: &[DbCell]) -> Result<Vec<DbRow>, String>;
    /// Run several statements atomically (all or nothing); returns the total
    /// rows changed. The default refuses, so capabilities written before
    /// `Db.batch` existed keep compiling.
    fn batch(&self, _statements: &[DbStatement]) -> Result<i64, String> {
        Err("Db.batch is not supported by this Db capability".to_string())
    }
}

/// Runtime capabilities
#[derive(Default)]
pub struct Capabilities {
    pub net: Option<Box<dyn NetCapability>>,
    pub fs: Option<Box<dyn FsCapability>>,
    pub clock: Option<Box<dyn ClockCapability>>,
    pub rand: Option<Box<dyn RandCapability>>,
    pub console: Option<Box<dyn ConsoleCapability>>,
    pub env: Option<Box<dyn EnvCapability>>,
    pub db: Option<Box<dyn DbCapability>>,
}

/// Mock console capability for testing
pub struct MockConsole {
    output: std::cell::RefCell<Vec<String>>,
}

impl MockConsole {
    pub fn new() -> Self {
        Self {
            output: std::cell::RefCell::new(Vec::new()),
        }
    }

    pub fn output(&self) -> Vec<String> {
        self.output.borrow().clone()
    }
}

impl Default for MockConsole {
    fn default() -> Self {
        Self::new()
    }
}

impl ConsoleCapability for MockConsole {
    fn print(&self, text: &str) {
        self.output.borrow_mut().push(text.to_string());
    }

    fn println(&self, text: &str) {
        self.output.borrow_mut().push(format!("{}\n", text));
    }

    fn read_line(&self) -> Option<String> {
        None
    }
}

/// Seeded random capability for deterministic testing
pub struct SeededRand {
    seed: std::cell::Cell<u64>,
}

impl SeededRand {
    pub fn new(seed: u64) -> Self {
        Self {
            seed: std::cell::Cell::new(seed),
        }
    }

    fn next(&self) -> u64 {
        // Simple xorshift64
        let mut x = self.seed.get();
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.seed.set(x);
        x
    }
}

impl RandCapability for SeededRand {
    fn int(&self, min: i64, max: i64) -> i64 {
        let range = (max - min + 1) as u64;
        let r = self.next() % range;
        min + r as i64
    }

    fn bool(&self) -> bool {
        self.next().is_multiple_of(2)
    }

    fn float(&self) -> f64 {
        (self.next() as f64) / (u64::MAX as f64)
    }
}

/// Fixed clock capability for deterministic testing
pub struct FixedClock {
    time: i64,
}

impl FixedClock {
    pub fn new(time: i64) -> Self {
        Self { time }
    }
}

impl ClockCapability for FixedClock {
    fn now(&self) -> i64 {
        self.time
    }

    fn sleep(&self, _millis: u64) {
        // No-op for fixed clock
    }
}
