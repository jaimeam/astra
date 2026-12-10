//! Soundness regression tests (ADR-009): programs the runtime would reject
//! with a type error must be rejected by `astra check`, and well-typed
//! programs must still pass.

use super::*;
use crate::parser::{Lexer, Parser, SourceFile};
use std::path::PathBuf;

/// Error codes reported for `body` placed inside `module t`.
fn errors(source: &str) -> Vec<(String, String)> {
    let source_file = SourceFile::new(PathBuf::from("t.astra"), source.to_string());
    let lexer = Lexer::new(&source_file);
    let mut parser = Parser::new(lexer, source_file.clone());
    let module = parser.parse_module().expect("parse");
    let mut checker = TypeChecker::new();
    let _ = checker.check_module(&module);
    checker
        .diagnostics()
        .diagnostics()
        .iter()
        .filter(|d| d.is_error())
        .map(|d| (d.code.clone(), d.message.clone()))
        .collect()
}

fn assert_ok(source: &str) {
    let errs = errors(source);
    assert!(errs.is_empty(), "expected no errors, got {:?}", errs);
}

fn assert_err(source: &str, code: &str) {
    let errs = errors(source);
    assert!(
        errs.iter().any(|(c, _)| c == code),
        "expected {}, got {:?}",
        code,
        errs
    );
}

// --- Option / Result are not their payloads -------------------------------

#[test]
fn option_plus_int_is_rejected() {
    assert_err(
        "module t\nfn f() -> Int {\n  let n = to_int(\"12\")\n  n + 1\n}\n",
        "E1001",
    );
}

#[test]
fn unwrapped_option_is_accepted() {
    assert_ok("module t\nfn f() -> Int {\n  let n = to_int(\"12\").unwrap_or(0)\n  n + 1\n}\n");
}

#[test]
fn to_int_of_int_is_int() {
    assert_ok("module t\nfn f(x: Float) -> Int {\n  to_int(x) + 1\n}\n");
}

#[test]
fn map_get_returns_option() {
    assert_err(
        "module t\nfn f() -> Text {\n  let m = Map.new().set(\"a\", \"b\")\n  m.get(\"a\")\n}\n",
        "E1001",
    );
    assert_ok("module t\nfn f() -> Text {\n  let m = Map.new().set(\"a\", \"b\")\n  m.get(\"a\").unwrap_or(\"\")\n}\n");
}

#[test]
fn unwrap_or_default_must_match_payload() {
    assert_err(
        "module t\nfn f() -> Int {\n  Some(2).unwrap_or(\"x\")\n}\n",
        "E1001",
    );
}

#[test]
fn read_file_returns_result() {
    assert_err(
        "module t\nfn f() -> Text effects(Fs) {\n  read_file(\"a\")\n}\n",
        "E1001",
    );
}

// --- Records ---------------------------------------------------------------

#[test]
fn unknown_field_is_rejected() {
    assert_err(
        "module t\ntype User = { name: Text, age: Int }\nfn f(u: User) -> Text {\n  u.nmae\n}\n",
        "E1006",
    );
}

#[test]
fn record_literal_missing_field_is_rejected() {
    assert_err(
        "module t\ntype User = { name: Text, age: Int }\nfn f() -> User {\n  { name = \"a\" }\n}\n",
        "E1001",
    );
}

#[test]
fn record_literal_wrong_field_type_is_rejected() {
    assert_err(
        "module t\ntype P = { x: Int }\nfn f() -> P {\n  { x = \"a\" }\n}\n",
        "E1001",
    );
}

#[test]
fn record_field_order_does_not_matter() {
    assert_ok("module t\ntype P = { x: Int, y: Text }\nfn f() -> P {\n  { y = \"a\", x = 1 }\n}\n");
}

#[test]
fn tuple_element_access() {
    assert_ok("module t\nfn f() -> Text {\n  let p = (1, \"a\")\n  p.1\n}\n");
}

// --- Methods ---------------------------------------------------------------

#[test]
fn unknown_method_is_rejected() {
    assert_err(
        "module t\nfn f(s: Text) -> Int {\n  s.length()\n}\n",
        "E1017",
    );
}

#[test]
fn method_argument_types_are_checked() {
    assert_err(
        "module t\nfn f(s: Text) -> Bool {\n  s.contains(1)\n}\n",
        "E1001",
    );
}

#[test]
fn lambda_params_are_typed_from_context() {
    assert_ok(
        "module t\ntype M = { n: Int }\nfn f(ms: List[M]) -> List[Int] {\n  ms.map(fn(m) { m.n + 1 })\n}\n",
    );
    assert_err(
        "module t\ntype M = { n: Int }\nfn f(ms: List[M]) -> List[Int] {\n  ms.map(fn(m) { m.x })\n}\n",
        "E1006",
    );
}

#[test]
fn filter_predicate_must_return_bool() {
    assert_err(
        "module t\nfn f(xs: List[Int]) -> List[Int] {\n  xs.filter(fn(x) { x + 1 })\n}\n",
        "E1001",
    );
}

#[test]
fn trait_method_on_enum_resolves() {
    assert_ok(
        "module t\ntrait D { fn d(self) -> Text }\nenum S = | A | B\nimpl D for S { fn d(self) -> Text { \"s\" } }\nfn f() -> Text {\n  A.d()\n}\n",
    );
}

// --- Operators -------------------------------------------------------------

#[test]
fn int_float_ordering_is_rejected() {
    assert_err("module t\nfn f(x: Float) -> Bool {\n  x > 0\n}\n", "E1001");
    assert_ok("module t\nfn f(x: Float) -> Bool {\n  x > 0.0\n}\n");
}

#[test]
fn mixed_arithmetic_promotes_to_float() {
    assert_ok("module t\nfn f(x: Float) -> Float {\n  x * 2 + 1\n}\n");
}

#[test]
fn list_concatenation_with_plus() {
    assert_ok("module t\nfn f() -> List[Int] {\n  [1] + [2]\n}\n");
    assert_err(
        "module t\nfn f() -> List[Int] {\n  [1] + [\"a\"]\n}\n",
        "E1001",
    );
}

#[test]
fn equality_between_unrelated_types_is_rejected() {
    assert_err(
        "module t\nfn f(x: Int) -> Bool {\n  x == \"1\"\n}\n",
        "E1001",
    );
}

#[test]
fn logical_operators_require_bool() {
    assert_err("module t\nfn f() -> Bool {\n  true and 1\n}\n", "E1001");
}

// --- Functions, returns, bindings -------------------------------------------

#[test]
fn return_type_is_checked() {
    assert_err("module t\nfn f() -> Int {\n  \"a\"\n}\n", "E1001");
}

#[test]
fn explicit_return_is_checked() {
    assert_err(
        "module t\nfn f(x: Int) -> Int {\n  if x > 0 {\n    return \"a\"\n  }\n  x\n}\n",
        "E1001",
    );
}

#[test]
fn early_return_branches_unify() {
    assert_ok(
        "module t\nfn f(x: Int) -> Int {\n  if x > 0 {\n    return 1\n  } else {\n    2\n  }\n}\n",
    );
}

#[test]
fn missing_return_value_is_rejected() {
    assert_err("module t\nfn f() -> Int {\n  let x = 1\n}\n", "E1001");
}

#[test]
fn unit_function_may_end_in_any_expression() {
    assert_ok("module t\nfn f() -> Unit {\n  [1].len()\n}\n");
}

#[test]
fn arity_is_checked() {
    assert_err(
        "module t\nfn g(a: Int) -> Int { a }\nfn f() -> Int {\n  g(1, 2)\n}\n",
        "E1007",
    );
    assert_err(
        "module t\nfn g(a: Int) -> Int { a }\nfn f() -> Int {\n  g()\n}\n",
        "E1007",
    );
}

#[test]
fn immutable_reassignment_is_rejected() {
    assert_err(
        "module t\nfn f() -> Int {\n  let x = 1\n  x = 2\n  x\n}\n",
        "E1018",
    );
    assert_ok("module t\nfn f() -> Int {\n  let mut x = 1\n  x = 2\n  x\n}\n");
}

#[test]
fn reassignment_keeps_type() {
    assert_err(
        "module t\nfn f() -> Int {\n  let mut x = 1\n  x = \"a\"\n  0\n}\n",
        "E1001",
    );
}

#[test]
fn empty_list_infers_element_type() {
    assert_ok("module t\nfn f() -> List[Int] {\n  let mut xs = []\n  xs = xs.push(1)\n  xs\n}\n");
    assert_err(
        "module t\nfn f() -> List[Text] {\n  let mut xs = []\n  xs = xs.push(1)\n  xs\n}\n",
        "E1001",
    );
}

#[test]
fn heterogeneous_list_is_rejected() {
    assert_err(
        "module t\nfn f() -> Int {\n  let xs = [1, \"a\"]\n  0\n}\n",
        "E1001",
    );
}

#[test]
fn local_recursive_function() {
    assert_ok(
        "module t\nfn f() -> Int {\n  fn go(n: Int) -> Int {\n    if n == 0 { 0 } else { go(n - 1) }\n  }\n  go(3)\n}\n",
    );
}

#[test]
fn question_mark_requires_compatible_return() {
    assert_err(
        "module t\nfn f(s: Text) -> Int {\n  let n = to_int(s)?\n  n\n}\n",
        "E1001",
    );
    assert_ok("module t\nfn f(s: Text) -> Option[Int] {\n  let n = to_int(s)?\n  Some(n + 1)\n}\n");
}

#[test]
fn for_over_map_is_rejected() {
    assert_err(
        "module t\nfn f(m: Map[Text, Int]) -> Unit {\n  for x in m {\n    let _y = x\n  }\n}\n",
        "E1001",
    );
}

#[test]
fn match_binds_payload_types() {
    assert_err(
        "module t\nfn f(o: Option[Int]) -> Text {\n  match o {\n    Some(n) => n\n    None => \"none\"\n  }\n}\n",
        "E1001",
    );
}

#[test]
fn generic_functions_are_instantiated_per_call() {
    assert_ok(
        "module t\nfn id[T](x: T) -> T { x }\nfn f() -> Text {\n  let _n = id(1) + 1\n  id(\"a\")\n}\n",
    );
    assert_err(
        "module t\nfn id[T](x: T) -> T { x }\nfn f() -> Text {\n  id(1)\n}\n",
        "E1001",
    );
}

#[test]
fn unknown_type_is_reported() {
    assert_err("module t\nfn f(q: Questoin) -> Int {\n  0\n}\n", "E1012");
}

#[test]
fn json_is_the_explicit_dynamic_type() {
    assert_ok(
        "module t\nfn f(body: Text) -> Text {\n  let data = json_parse(body)\n  to_text(data.get(\"name\").unwrap_or(\"\"))\n}\n",
    );
}

// --- Effects ---------------------------------------------------------------

#[test]
fn println_requires_console_effect() {
    assert_err("module t\nfn f() -> Unit {\n  println(\"x\")\n}\n", "E2001");
    assert_ok("module t\nfn f() -> Unit effects(Console) {\n  println(\"x\")\n}\n");
}

#[test]
fn effects_inside_lambdas_count() {
    assert_err(
        "module t\nfn f() -> Unit {\n  [1].each(fn(x) {\n    println(x)\n  })\n}\n",
        "E2001",
    );
}

#[test]
fn type_only_import_counts_as_used() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("shapes.astra"),
        "module shapes\n\ntype Point = { x: Int, y: Int }\n",
    )
    .unwrap();
    let source = "module t\n\nimport shapes.{Point}\n\npublic fn origin() -> Point {\n  { x = 0, y = 0 }\n}\n";
    let source_file = SourceFile::new(dir.path().join("t.astra"), source.to_string());
    let lexer = Lexer::new(&source_file);
    let mut parser = Parser::new(lexer, source_file.clone());
    let module = parser.parse_module().expect("parse");
    let mut checker = TypeChecker::new();
    checker.add_search_path(dir.path().to_path_buf());
    let result = checker.check_module(&module);
    assert!(result.is_ok(), "{:?}", result.err());
    assert!(
        !checker
            .diagnostics()
            .diagnostics()
            .iter()
            .any(|d| d.code == "W0002"),
        "type-only import should not be reported as unused"
    );
}

// --- `?else return e` ----------------------------------------------------

#[test]
fn try_else_return_is_checked_against_return_type() {
    assert_ok("module t\nfn f(x: Option[Int]) -> Int {\n  let v = x ?else return 0\n  v + 1\n}\n");
    assert_err(
        "module t\nfn f(x: Option[Int]) -> Int {\n  let v = x ?else return \"s\"\n  v + 1\n}\n",
        "E1001",
    );
}

// --- Net.request ------------------------------------------------------------

#[test]
fn net_request_well_typed_is_accepted() {
    assert_ok(
        "module t\n\
         fn f(url: Text) -> Result[Int, Text] effects(Net) {\n\
         \x20 let resp = Net.request({method = \"GET\", url = url, headers = Map.new().set(\"A\", \"b\"), body = \"\", timeout_ms = 1000})?\n\
         \x20 let ct: Option[Text] = resp.headers.get(\"content-type\")\n\
         \x20 Ok(resp.status + len(resp.body))\n\
         }\n",
    );
}

#[test]
fn net_request_missing_field_is_rejected() {
    let errs = errors(
        "module t\n\
         fn f(url: Text) -> Result[Int, Text] effects(Net) {\n\
         \x20 let resp = Net.request({method = \"GET\", url = url, headers = Map.new(), body = \"\"})?\n\
         \x20 Ok(resp.status)\n\
         }\n",
    );
    assert!(!errs.is_empty(), "missing timeout_ms should be an error");
}

#[test]
fn net_request_without_net_effect_is_rejected() {
    assert_err(
        "module t\n\
         fn f(url: Text) -> Bool {\n\
         \x20 Net.request({method = \"GET\", url = url, headers = Map.new(), body = \"\", timeout_ms = 0}).is_ok()\n\
         }\n",
        "E2001",
    );
}

// --- Db ---------------------------------------------------------------------

#[test]
fn db_calls_well_typed_are_accepted() {
    assert_ok(
        "module t\n\
         import std.db.{DbValue, DbInt, DbText, db_row_int}\n\
         fn f(name: Text) -> Result[Int, Text] effects(Db) {\n\
         \x20 Db.open(\":memory:\")?\n\
         \x20 let n = Db.exec(\"INSERT INTO t VALUES (?, ?)\", [DbInt(1), DbText(name)])?\n\
         \x20 let rows: List[Map[Text, DbValue]] = Db.query(\"SELECT x FROM t\", [])?\n\
         \x20 Ok(n + len(rows))\n\
         }\n",
    );
}

#[test]
fn db_without_db_effect_is_rejected() {
    assert_err(
        "module t\n\
         fn f() -> Bool {\n\
         \x20 Db.exec(\"DELETE FROM t\", []).is_ok()\n\
         }\n",
        "E2001",
    );
}

#[test]
fn db_params_must_be_db_values() {
    assert_err(
        "module t\n\
         fn f() -> Result[Int, Text] effects(Db) {\n\
         \x20 Db.exec(\"DELETE FROM t WHERE x = ?\", [1])\n\
         }\n",
        "E1001",
    );
}

#[test]
fn db_query_rows_are_not_text() {
    assert_err(
        "module t\n\
         fn f() -> Result[Text, Text] effects(Db) {\n\
         \x20 let rows = Db.query(\"SELECT 1\", [])?\n\
         \x20 Ok(rows)\n\
         }\n",
        "E1001",
    );
}

#[test]
fn db_unknown_method_is_rejected() {
    let errs = errors(
        "module t\n\
         fn f() -> Unit effects(Db) {\n\
         \x20 Db.connect(\"x\")\n\
         }\n",
    );
    assert!(!errs.is_empty(), "Db.connect should be an error");
}
