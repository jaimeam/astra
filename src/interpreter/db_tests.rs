//! Tests for the `Db` effect: the SQLite capability and the Astra bridge.

use super::*;
use crate::interpreter::{Capabilities, MockConsole};
use crate::parser::{Lexer, Parser, SourceFile};
use std::path::PathBuf;

fn opened_memory_db() -> SqliteDb {
    let db = SqliteDb::new();
    db.open(":memory:").expect("open :memory:");
    db
}

// --- SqliteDb ---------------------------------------------------------------

#[test]
fn exec_before_open_is_an_error_not_a_panic() {
    let db = SqliteDb::new();
    let err = db.exec("CREATE TABLE t (x INT)", &[]).unwrap_err();
    assert!(err.contains("Db.open"), "{}", err);
    assert!(db.query("SELECT 1", &[]).is_err());
}

#[test]
fn create_insert_and_query_back_with_params() {
    let db = opened_memory_db();
    assert_eq!(
        db.exec(
            "CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT, score REAL, note TEXT)",
            &[]
        ),
        Ok(0)
    );
    let n = db
        .exec(
            "INSERT INTO t (name, score, note) VALUES (?, ?, ?)",
            &[DbCell::Text("Ana".into()), DbCell::Float(1.5), DbCell::Null],
        )
        .unwrap();
    assert_eq!(n, 1);
    let rows = db
        .query(
            "SELECT id, name, score, note FROM t WHERE name = ?1",
            &[DbCell::Text("Ana".into())],
        )
        .unwrap();
    assert_eq!(
        rows,
        vec![vec![
            ("id".to_string(), DbCell::Int(1)),
            ("name".to_string(), DbCell::Text("Ana".into())),
            ("score".to_string(), DbCell::Float(1.5)),
            ("note".to_string(), DbCell::Null),
        ]]
    );
}

#[test]
fn params_are_bound_never_spliced_into_sql() {
    let db = opened_memory_db();
    db.exec("CREATE TABLE t (name TEXT)", &[]).unwrap();
    let evil = "x'); DROP TABLE t; --";
    db.exec(
        "INSERT INTO t (name) VALUES (?)",
        &[DbCell::Text(evil.into())],
    )
    .unwrap();
    let rows = db.query("SELECT name FROM t", &[]).unwrap();
    assert_eq!(rows[0][0].1, DbCell::Text(evil.into()));
}

#[test]
fn exec_reports_rows_changed_and_zero_for_statements_that_change_nothing() {
    let db = opened_memory_db();
    db.exec("CREATE TABLE t (x INT)", &[]).unwrap();
    for i in 0..3 {
        db.exec("INSERT INTO t VALUES (?)", &[DbCell::Int(i)])
            .unwrap();
    }
    assert_eq!(db.exec("UPDATE t SET x = x + 1", &[]), Ok(3));
    assert_eq!(db.exec("CREATE TABLE u (y INT)", &[]), Ok(0));
    assert_eq!(db.exec("SELECT * FROM t", &[]), Ok(0));
    assert_eq!(
        db.exec("DELETE FROM t WHERE x > ?", &[DbCell::Int(1)]),
        Ok(2)
    );
}

#[test]
fn transactions_via_exec_roll_back() {
    let db = opened_memory_db();
    db.exec("CREATE TABLE t (x INT)", &[]).unwrap();
    db.exec("BEGIN", &[]).unwrap();
    db.exec("INSERT INTO t VALUES (1)", &[]).unwrap();
    db.exec("ROLLBACK", &[]).unwrap();
    assert!(db.query("SELECT * FROM t", &[]).unwrap().is_empty());
}

#[test]
fn batch_runs_statements_atomically_and_rolls_back_on_failure() {
    let db = opened_memory_db();
    db.exec("CREATE TABLE t (x INT UNIQUE)", &[]).unwrap();
    // Two statements succeed and their changes are summed.
    let n = db
        .batch(&[
            ("INSERT INTO t VALUES (?)".to_string(), vec![DbCell::Int(1)]),
            ("INSERT INTO t VALUES (?)".to_string(), vec![DbCell::Int(2)]),
        ])
        .unwrap();
    assert_eq!(n, 2);
    assert_eq!(
        db.query("SELECT COUNT(*) AS c FROM t", &[]).unwrap()[0][0].1,
        DbCell::Int(2)
    );
    // A mid-batch failure leaves nothing behind: the second insert violates the
    // UNIQUE constraint, so the first insert is rolled back too.
    let err = db
        .batch(&[
            ("INSERT INTO t VALUES (?)".to_string(), vec![DbCell::Int(3)]),
            ("INSERT INTO t VALUES (?)".to_string(), vec![DbCell::Int(1)]),
        ])
        .unwrap_err();
    assert!(err.contains("UNIQUE"), "{}", err);
    assert_eq!(
        db.query("SELECT COUNT(*) AS c FROM t", &[]).unwrap()[0][0].1,
        DbCell::Int(2)
    );
}

#[test]
fn bad_sql_and_constraint_violations_are_errors() {
    let db = opened_memory_db();
    assert!(db
        .exec("SELEC nope", &[])
        .unwrap_err()
        .contains("syntax error"));
    assert!(db
        .query("SELECT * FROM missing", &[])
        .unwrap_err()
        .contains("no such table"));
    db.exec("CREATE TABLE t (x INT UNIQUE)", &[]).unwrap();
    db.exec("INSERT INTO t VALUES (1)", &[]).unwrap();
    let err = db
        .exec("INSERT INTO t VALUES (?)", &[DbCell::Int(1)])
        .unwrap_err();
    assert!(err.contains("UNIQUE"), "{}", err);
}

#[test]
fn wrong_parameter_count_is_an_error() {
    let db = opened_memory_db();
    db.exec("CREATE TABLE t (x INT)", &[]).unwrap();
    assert!(db.exec("INSERT INTO t VALUES (?)", &[]).is_err());
}

#[test]
fn blob_columns_are_an_error() {
    let db = opened_memory_db();
    let err = db.query("SELECT x'00ff' AS b", &[]).unwrap_err();
    assert!(err.contains("BLOB"), "{}", err);
}

#[test]
fn data_survives_reopening_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    let path = path.to_str().unwrap();
    let db = SqliteDb::new();
    db.open(path).unwrap();
    db.exec("CREATE TABLE t (x INT)", &[]).unwrap();
    db.exec("INSERT INTO t VALUES (42)", &[]).unwrap();
    let db2 = SqliteDb::new();
    db2.open(path).unwrap();
    let rows = db2.query("SELECT x FROM t", &[]).unwrap();
    assert_eq!(rows[0][0].1, DbCell::Int(42));
}

#[test]
fn open_failure_is_an_error() {
    let db = SqliteDb::new();
    assert!(db.open("/nonexistent-dir/sub/t.db").is_err());
}

// --- Astra programs ---------------------------------------------------------

fn eval_with_db(source: &str, db: Option<SqliteDb>) -> Result<Value, RuntimeError> {
    let source_file = SourceFile::new(PathBuf::from("test.astra"), source.to_string());
    let lexer = Lexer::new(&source_file);
    let mut parser = Parser::new(lexer, source_file.clone());
    let module = parser.parse_module().expect("parse failed");
    let capabilities = Capabilities {
        console: Some(Box::new(MockConsole::new())),
        db: db.map(|d| Box::new(d) as Box<dyn DbCapability>),
        ..Default::default()
    };
    let mut interpreter = Interpreter::with_capabilities(capabilities);
    if let Ok(cwd) = std::env::current_dir() {
        interpreter.add_search_path(cwd);
    }
    interpreter.eval_module(&module)
}

#[test]
fn astra_program_creates_inserts_and_reads_rows() {
    let source = r#"
module example

import std.db.{DbValue, DbInt, DbFloat, DbText, DbBool, DbNull, db_row_int, db_row_text, db_row_float, db_row_bool, db_row_is_null}

fn run() -> Result[Text, Text] effects(Db) {
  Db.open(":memory:")?
  Db.exec("CREATE TABLE p (id INTEGER PRIMARY KEY, name TEXT, score REAL, ok INTEGER, note TEXT)", [])?
  let n = Db.exec("INSERT INTO p (name, score, ok, note) VALUES (?, ?, ?, ?)", [DbText("Ana"), DbFloat(1.5), DbBool(true), DbNull])?
  let rows = Db.query("SELECT * FROM p WHERE id = ?", [DbInt(1)])?
  match rows.get(0) {
    Some(row) => {
      let id = db_row_int(row, "id").unwrap_or(-1)
      let name = db_row_text(row, "name").unwrap_or("?")
      let score = db_row_float(row, "score").unwrap_or(0.0)
      let ok = db_row_bool(row, "ok").unwrap_or(false)
      let null_note = db_row_is_null(row, "note")
      Ok("${n} ${id} ${name} ${score} ${ok} ${null_note} ${len(rows)}")
    }
    None => Err("no row")
  }
}

fn main() -> Text effects(Db) {
  match run() {
    Ok(t) => t
    Err(e) => "error: ${e}"
  }
}
"#;
    let value = eval_with_db(source, Some(SqliteDb::new())).unwrap();
    assert!(
        matches!(&value, Value::Text(t) if t == "1 1 Ana 1.5 true true 1"),
        "{:?}",
        value
    );
}

#[test]
fn astra_rows_match_on_db_value_variants() {
    let source = r#"
module example

import std.db.{DbValue, DbInt, DbFloat, DbText, DbBool, DbNull}

fn kind(v: DbValue) -> Text {
  match v {
    DbInt(_) => "int"
    DbFloat(_) => "float"
    DbText(_) => "text"
    DbBool(_) => "bool"
    DbNull => "null"
  }
}

fn main() -> Text effects(Db) {
  let opened = Db.open(":memory:")
  assert(opened.is_ok())
  match Db.query("SELECT 1 AS a, 2.5 AS b, 'x' AS c, NULL AS d, 7 AS a", []) {
    Ok(rows) => {
      let row = rows.get(0).unwrap()
      let a = row.get("a").map(fn(v) { kind(v) }).unwrap_or("-")
      let b = row.get("b").map(fn(v) { kind(v) }).unwrap_or("-")
      let c = row.get("c").map(fn(v) { kind(v) }).unwrap_or("-")
      let d = row.get("d").map(fn(v) { kind(v) }).unwrap_or("-")
      let last_a = match row.get("a") {
        Some(DbInt(n)) => n
        _ => 0
      }
      "${a} ${b} ${c} ${d} ${last_a} ${len(row)}"
    }
    Err(e) => "error: ${e}"
  }
}
"#;
    let value = eval_with_db(source, Some(SqliteDb::new())).unwrap();
    assert!(
        matches!(&value, Value::Text(t) if t == "int float text null 7 4"),
        "{:?}",
        value
    );
}

#[test]
fn astra_sql_errors_are_err_values() {
    let source = r#"
module example

fn main() -> Text effects(Db) {
  let before = match Db.exec("CREATE TABLE t (x INT)", []) {
    Ok(_) => "ok"
    Err(e) => e
  }
  let opened = Db.open(":memory:")
  assert(opened.is_ok())
  let bad = match Db.query("SELEC 1", []) {
    Ok(_) => "ok"
    Err(e) => e
  }
  "${before} | ${bad}"
}
"#;
    let value = eval_with_db(source, Some(SqliteDb::new())).unwrap();
    let Value::Text(text) = value else {
        panic!("expected text, got {:?}", value)
    };
    assert!(text.contains("Db.open"), "{}", text);
    assert!(text.contains("syntax error"), "{}", text);
}

#[test]
fn astra_batch_runs_statements_atomically() {
    let source = r#"
module example

import std.db.{DbInt}

fn main() -> Text effects(Db) {
  Db.open(":memory:")?
  Db.exec("CREATE TABLE t (x INT UNIQUE)", [])?
  let n = Db.batch([
    { sql = "INSERT INTO t VALUES (?)", params = [DbInt(1)] },
    { sql = "INSERT INTO t VALUES (?)", params = [DbInt(2)] },
  ])
  let bad = Db.batch([
    { sql = "INSERT INTO t VALUES (?)", params = [DbInt(3)] },
    { sql = "INSERT INTO t VALUES (?)", params = [DbInt(1)] },
  ])
  let n_text = match n { Ok(v) => to_text(v) Err(e) => "err:" + e }
  "${n_text} ${bad.is_ok()}"
}
"#;
    let value = eval_with_db(source, Some(SqliteDb::new())).unwrap();
    assert!(
        matches!(&value, Value::Text(t) if t == "2 false"),
        "{:?}",
        value
    );
}

#[test]
fn astra_db_without_capability_is_a_capability_error() {
    let source = r#"
module example

fn main() -> Bool effects(Db) {
  Db.open(":memory:").is_ok()
}
"#;
    let err = eval_with_db(source, None).unwrap_err();
    assert_eq!(err.code, "E4004", "{:?}", err);
}

#[test]
fn bridge_converts_every_db_value_variant() {
    let v = |name: &str, data: Option<Value>| Value::Variant {
        name: name.to_string(),
        data: data.map(Box::new),
        field_order: None,
    };
    assert_eq!(
        cell_from_value(&v("DbInt", Some(Value::Int(3)))).unwrap(),
        DbCell::Int(3)
    );
    assert_eq!(
        cell_from_value(&v("DbBool", Some(Value::Bool(true)))).unwrap(),
        DbCell::Int(1)
    );
    assert_eq!(cell_from_value(&v("DbNull", None)).unwrap(), DbCell::Null);
    assert!(cell_from_value(&Value::Int(3)).is_err());
    assert!(cell_from_value(&v("Other", Some(Value::Int(3)))).is_err());
    assert!(matches!(
        cell_to_value(DbCell::Null),
        Value::Variant { name, data: None, .. } if name == "DbNull"
    ));
}
