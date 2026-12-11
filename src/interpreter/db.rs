//! SQLite implementation of the `Db` capability (see ADR-010).

use std::cell::RefCell;

use rusqlite::types::{Value as SqlValue, ValueRef};
use rusqlite::Connection;

use super::capabilities::{DbCapability, DbCell, DbRow, DbStatement};

/// A `Db` capability backed by one SQLite connection.
#[derive(Default)]
pub struct SqliteDb {
    conn: RefCell<Option<Connection>>,
    /// Set by [`SqliteDb::memory`]: the connection is a private in-memory
    /// database and `open` keeps it instead of touching the filesystem.
    in_memory: bool,
}

impl SqliteDb {
    /// A capability with no open database (`Db.open` must be called first).
    pub fn new() -> Self {
        Self::default()
    }

    /// A capability backed by a fresh, private in-memory database, for tests
    /// (`using effects(Db = Db.memory())`). `Db.open(path)` succeeds without
    /// creating a file and keeps the same in-memory database.
    pub fn memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory()
            .map_err(|e| format!("cannot open an in-memory database: {}", e))?;
        Ok(Self {
            conn: RefCell::new(Some(conn)),
            in_memory: true,
        })
    }

    fn with_conn<T>(&self, f: impl FnOnce(&Connection) -> Result<T, String>) -> Result<T, String> {
        let conn = self.conn.borrow();
        match conn.as_ref() {
            Some(c) => f(c),
            None => Err("no database is open: call Db.open(path) first".to_string()),
        }
    }
}

fn to_sql(cell: &DbCell) -> SqlValue {
    match cell {
        DbCell::Int(n) => SqlValue::Integer(*n),
        DbCell::Float(x) => SqlValue::Real(*x),
        DbCell::Text(s) => SqlValue::Text(s.clone()),
        DbCell::Null => SqlValue::Null,
    }
}

fn from_sql(column: &str, value: ValueRef<'_>) -> Result<DbCell, String> {
    match value {
        ValueRef::Null => Ok(DbCell::Null),
        ValueRef::Integer(n) => Ok(DbCell::Int(n)),
        ValueRef::Real(x) => Ok(DbCell::Float(x)),
        ValueRef::Text(bytes) => Ok(DbCell::Text(String::from_utf8_lossy(bytes).into_owned())),
        ValueRef::Blob(_) => Err(format!(
            "column `{}` holds a BLOB, which Db does not support",
            column
        )),
    }
}

fn params_of(params: &[DbCell]) -> Vec<SqlValue> {
    params.iter().map(to_sql).collect()
}

impl DbCapability for SqliteDb {
    fn open(&self, path: &str) -> Result<(), String> {
        if self.in_memory {
            return Ok(());
        }
        let conn = Connection::open(path)
            .map_err(|e| format!("cannot open database `{}`: {}", path, e))?;
        *self.conn.borrow_mut() = Some(conn);
        Ok(())
    }

    fn exec(&self, sql: &str, params: &[DbCell]) -> Result<i64, String> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
            let values = params_of(params);
            let before = conn.total_changes();
            // Step to completion so `INSERT ... RETURNING` and friends finish.
            let mut rows = stmt
                .query(rusqlite::params_from_iter(values.iter()))
                .map_err(|e| e.to_string())?;
            while rows.next().map_err(|e| e.to_string())?.is_some() {}
            drop(rows);
            // `changes()` keeps the count of the last INSERT/UPDATE/DELETE, so
            // a statement that changed nothing (DDL, SELECT, BEGIN) reports 0.
            if conn.total_changes() == before {
                Ok(0)
            } else {
                Ok(conn.changes() as i64)
            }
        })
    }

    fn query(&self, sql: &str, params: &[DbCell]) -> Result<Vec<DbRow>, String> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
            let names: Vec<String> = stmt.column_names().map(|n| n.to_string()).collect();
            let values = params_of(params);
            let mut rows = stmt
                .query(rusqlite::params_from_iter(values.iter()))
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            while let Some(row) = rows.next().map_err(|e| e.to_string())? {
                let mut cells = Vec::with_capacity(names.len());
                for (i, name) in names.iter().enumerate() {
                    let value = row.get_ref(i).map_err(|e| e.to_string())?;
                    cells.push((name.clone(), from_sql(name, value)?));
                }
                out.push(cells);
            }
            Ok(out)
        })
    }

    fn batch(&self, statements: &[DbStatement]) -> Result<i64, String> {
        self.with_conn(|conn| {
            conn.execute_batch("BEGIN").map_err(|e| e.to_string())?;
            let mut total = 0i64;
            let result = (|| -> Result<i64, String> {
                for (sql, params) in statements {
                    let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
                    let values = params_of(params);
                    let before = conn.total_changes();
                    let mut rows = stmt
                        .query(rusqlite::params_from_iter(values.iter()))
                        .map_err(|e| e.to_string())?;
                    while rows.next().map_err(|e| e.to_string())?.is_some() {}
                    drop(rows);
                    if conn.total_changes() != before {
                        total += conn.changes() as i64;
                    }
                }
                Ok(total)
            })();
            match result {
                Ok(total) => {
                    conn.execute_batch("COMMIT").map_err(|e| e.to_string())?;
                    Ok(total)
                }
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK");
                    Err(e)
                }
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Bridge between Astra values and the capability
// ---------------------------------------------------------------------------

use super::error::RuntimeError;
use super::value::Value;
use super::Interpreter;

/// Convert a `std.db.DbValue` variant into a `DbCell`.
fn cell_from_value(value: &Value) -> Result<DbCell, RuntimeError> {
    let mismatch = || RuntimeError::type_mismatch("DbValue", &format!("{:?}", value));
    match value {
        Value::Variant { name, data, .. } => match (name.as_str(), data.as_deref()) {
            ("DbInt", Some(Value::Int(n))) => Ok(DbCell::Int(*n)),
            ("DbFloat", Some(Value::Float(x))) => Ok(DbCell::Float(*x)),
            ("DbText", Some(Value::Text(s))) => Ok(DbCell::Text(s.clone())),
            ("DbBool", Some(Value::Bool(b))) => Ok(DbCell::Int(i64::from(*b))),
            ("DbNull", None) => Ok(DbCell::Null),
            _ => Err(mismatch()),
        },
        _ => Err(mismatch()),
    }
}

/// Convert a `DbCell` into a `std.db.DbValue` variant.
fn cell_to_value(cell: DbCell) -> Value {
    let variant = |name: &str, data: Value| Value::Variant {
        name: name.to_string(),
        data: Some(Box::new(data)),
        field_order: None,
    };
    match cell {
        DbCell::Int(n) => variant("DbInt", Value::Int(n)),
        DbCell::Float(x) => variant("DbFloat", Value::Float(x)),
        DbCell::Text(s) => variant("DbText", Value::Text(s)),
        DbCell::Null => Value::Variant {
            name: "DbNull".to_string(),
            data: None,
            field_order: None,
        },
    }
}

/// A row as a `Map[Text, DbValue]`; with duplicate column names the last wins.
fn row_to_value(row: DbRow) -> Value {
    // `sorted_map_from` keeps the first of equal keys, so feed it reversed.
    let pairs = row
        .into_iter()
        .rev()
        .map(|(name, cell)| (Value::Text(name), cell_to_value(cell)))
        .collect();
    Value::Map(std::rc::Rc::new(super::value::sorted_map_from(pairs)))
}

/// Read the `(sql, params)` arguments of `Db.exec` / `Db.query`.
fn sql_and_params(args: &[Value]) -> Result<(String, Vec<DbCell>), RuntimeError> {
    if args.len() != 2 {
        return Err(RuntimeError::arity_mismatch(2, args.len()));
    }
    let sql = match &args[0] {
        Value::Text(s) => s.clone(),
        _ => return Err(RuntimeError::type_mismatch("Text", "other")),
    };
    let params = match &args[1] {
        Value::List(items) => items
            .iter()
            .map(cell_from_value)
            .collect::<Result<Vec<_>, _>>()?,
        _ => return Err(RuntimeError::type_mismatch("List[DbValue]", "other")),
    };
    Ok((sql, params))
}

/// Read the one argument of `Db.batch`: a list of `{sql, params}` records.
fn batch_statements(args: &[Value]) -> Result<Vec<DbStatement>, RuntimeError> {
    if args.len() != 1 {
        return Err(RuntimeError::arity_mismatch(1, args.len()));
    }
    let items = match &args[0] {
        Value::List(items) => items,
        _ => {
            return Err(RuntimeError::type_mismatch(
                "List[{sql: Text, params: List[DbValue]}]",
                "other",
            ))
        }
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items.iter() {
        let fields = match item {
            Value::Record(fields) => fields,
            _ => {
                return Err(RuntimeError::type_mismatch(
                    "batch statement record",
                    "other",
                ))
            }
        };
        let sql = match fields.get("sql") {
            Some(Value::Text(s)) => s.clone(),
            _ => return Err(RuntimeError::type_mismatch("Text field `sql`", "other")),
        };
        let params = match fields.get("params") {
            Some(Value::List(ps)) => ps
                .iter()
                .map(cell_from_value)
                .collect::<Result<Vec<_>, _>>()?,
            _ => {
                return Err(RuntimeError::type_mismatch(
                    "List[DbValue] field `params`",
                    "other",
                ))
            }
        };
        out.push((sql, params));
    }
    Ok(out)
}

fn result_value<T>(result: Result<T, String>, ok: impl FnOnce(T) -> Value) -> Value {
    match result {
        Ok(v) => Value::Ok(Box::new(ok(v))),
        Err(e) => Value::Err(Box::new(Value::Text(e))),
    }
}

impl Interpreter {
    /// Call a Db effect method (`Db.open`, `Db.exec`, `Db.query`).
    pub(super) fn call_db_method(
        &self,
        method: &str,
        args: Vec<Value>,
    ) -> Result<Value, RuntimeError> {
        let db = self
            .capabilities
            .db
            .as_ref()
            .ok_or_else(|| RuntimeError::capability_not_available("Db"))?;
        match method {
            "open" => {
                if args.len() != 1 {
                    return Err(RuntimeError::arity_mismatch(1, args.len()));
                }
                let path = match &args[0] {
                    Value::Text(p) => p.clone(),
                    _ => return Err(RuntimeError::type_mismatch("Text", "other")),
                };
                Ok(result_value(db.open(&path), |_| Value::Unit))
            }
            "exec" => {
                let (sql, params) = sql_and_params(&args)?;
                Ok(result_value(db.exec(&sql, &params), Value::Int))
            }
            "query" => {
                let (sql, params) = sql_and_params(&args)?;
                Ok(result_value(db.query(&sql, &params), |rows| {
                    Value::List(std::rc::Rc::new(
                        rows.into_iter().map(row_to_value).collect(),
                    ))
                }))
            }
            "batch" => {
                let statements = batch_statements(&args)?;
                Ok(result_value(db.batch(&statements), Value::Int))
            }
            _ => Err(RuntimeError::unknown_method("Db", method)),
        }
    }
}

#[cfg(test)]
#[path = "db_tests.rs"]
mod tests;
