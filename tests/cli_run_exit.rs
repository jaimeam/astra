//! End-to-end tests for `astra run`: exit status of `main`.

use std::process::{Command, Output};

fn astra_run(source: &str, args: &[&str]) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("main.astra");
    std::fs::write(&file, source).unwrap();
    Command::new(env!("CARGO_BIN_EXE_astra"))
        .arg("run")
        .arg(&file)
        .args(args)
        .output()
        .expect("run astra")
}

const RESULT_MAIN: &str = r#"module main

fn main() -> Result[Unit, Text] effects(Console, Env) {
  let args = Env.args()
  if args.len() > 0 {
    if args[0] == "fail" {
      return Err("validation failed")
    }
    if args[0] == "try" {
      Err("from try")?
    }
  }
  Console.println("fine")
  Ok(())
}
"#;

#[test]
fn main_returning_ok_exits_zero() {
    let out = astra_run(RESULT_MAIN, &[]);
    assert!(out.status.success(), "{:?}", out);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "fine\n");
}

#[test]
fn main_returning_err_exits_one_and_prints_the_error() {
    let out = astra_run(RESULT_MAIN, &["fail"]);
    assert_eq!(out.status.code(), Some(1), "{:?}", out);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("Error: validation failed"), "{}", err);
}

#[test]
fn question_mark_err_in_main_exits_one() {
    let out = astra_run(RESULT_MAIN, &["try"]);
    assert_eq!(out.status.code(), Some(1), "{:?}", out);
    assert!(String::from_utf8_lossy(&out.stderr).contains("Error: from try"));
}

#[test]
fn return_unit_in_main_exits_zero() {
    let out = astra_run(
        "module main\n\nfn main() effects(Console) {\n  if true {\n    return ()\n  }\n  Console.println(\"unreached\")\n}\n",
        &[],
    );
    assert!(out.status.success(), "{:?}", out);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
}
