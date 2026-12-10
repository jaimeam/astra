//! Tests for shared (reference-counted) values: copy-on-write must keep
//! Astra's value semantics, including the in-place `x = x.method(...)` path.

use super::*;
use crate::parser::{Lexer, Parser, SourceFile};
use std::path::PathBuf;

fn eval_text(source: &str) -> String {
    let source_file = SourceFile::new(PathBuf::from("test.astra"), source.to_string());
    let lexer = Lexer::new(&source_file);
    let mut parser = Parser::new(lexer, source_file.clone());
    let module = parser.parse_module().expect("parse failed");
    let capabilities = Capabilities {
        console: Some(Box::new(MockConsole::new())),
        ..Default::default()
    };
    let mut interpreter = Interpreter::with_capabilities(capabilities);
    match interpreter.eval_module(&module) {
        Ok(Value::Text(s)) => s,
        Ok(other) => panic!("expected Text, got {:?}", other),
        Err(e) => panic!("runtime error: {}", e.message),
    }
}

fn eval_err(source: &str) -> RuntimeError {
    let source_file = SourceFile::new(PathBuf::from("test.astra"), source.to_string());
    let lexer = Lexer::new(&source_file);
    let mut parser = Parser::new(lexer, source_file.clone());
    let module = parser.parse_module().expect("parse failed");
    let mut interpreter = Interpreter::new();
    interpreter
        .eval_module(&module)
        .expect_err("expected a runtime error")
}

#[test]
fn push_in_place_does_not_change_an_alias() {
    let out = eval_text(
        r#"
module example
fn main() -> Text {
  let a = [1, 2]
  let mut b = a
  b = b.push(3)
  "${a.len()} ${b.len()}"
}
"#,
    );
    assert_eq!(out, "2 3");
}

#[test]
fn push_in_place_does_not_change_a_captured_list() {
    let out = eval_text(
        r#"
module example
fn main() -> Text {
  let mut xs = [1]
  let count = fn() { xs.len() }
  xs = xs.push(2)
  xs = xs.push(3)
  "${count()} ${xs.len()}"
}
"#,
    );
    assert_eq!(out, "1 3");
}

#[test]
fn list_built_in_a_loop_keeps_order() {
    let out = eval_text(
        r#"
module example
fn main() -> Text {
  let mut xs = []
  for i in range(0, 5) {
    xs = xs.push(i * 10)
  }
  xs = xs.set(0, 7)
  xs = xs.concat([99])
  "${xs}"
}
"#,
    );
    assert_eq!(out, "[7, 10, 20, 30, 40, 99]");
}

#[test]
fn map_and_set_updates_in_place_match_the_normal_path() {
    let out = eval_text(
        r#"
module example
fn main() -> Text {
  let mut m = Map.new()
  let before = m
  m = m.set("b", 2)
  m = m.set("a", 1)
  m = m.set("b", 3)
  m = m.remove("a")
  m = m.remove("zz")
  let mut s = Set.new()
  s = s.add(2)
  s = s.add(1)
  s = s.add(2)
  s = s.remove(1)
  "${before.len()} ${m.len()} ${m.get("b")} ${s.len()} ${s.contains(2)}"
}
"#,
    );
    assert_eq!(out, "0 1 Some(3) 1 true");
}

#[test]
fn argument_that_rebinds_the_variable_sees_the_original_receiver() {
    // The receiver is read before the arguments, as in the normal path.
    let out = eval_text(
        r#"
module example
fn main() -> Text {
  let mut xs = [1]
  xs = xs.push({
    xs = [5, 6, 7]
    2
  })
  "${xs}"
}
"#,
    );
    assert_eq!(out, "[1, 2]");
}

#[test]
fn record_copy_is_independent() {
    let out = eval_text(
        r#"
module example
fn main() -> Text {
  let a = { n = 1, tags = ["x"] }
  let mut b = a
  b = { n = 2, tags = b.tags.push("y") }
  "${a.n} ${a.tags.len()} ${b.n} ${b.tags.len()}"
}
"#,
    );
    assert_eq!(out, "1 1 2 2");
}

#[test]
fn closure_sees_the_environment_at_creation() {
    let out = eval_text(
        r#"
module example
fn main() -> Text {
  let mut n = 1
  let f = fn() { n }
  n = 2
  let g = fn() { n }
  "${f()} ${g()} ${n}"
}
"#,
    );
    assert_eq!(out, "1 2 2");
}

#[test]
fn list_set_out_of_bounds_is_still_an_error() {
    let err = eval_err(
        r#"
module example
fn main() -> Unit {
  let mut xs = [1]
  xs = xs.set(3, 9)
}
"#,
    );
    assert_eq!(err.code, "E4010", "{}", err.message);
}
