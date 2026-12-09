//! End-to-end tests for `astra test`: exit status and file discovery.
//!
//! These run the real binary because `astra test` reports through its exit
//! status, which unit tests cannot observe.

use std::path::Path;
use std::process::{Command, Output};

fn astra_test(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_astra"))
        .arg("test")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run astra")
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

const PASSING: &str = "module ok\n\ntest \"passes\" {\n  assert_eq(1, 1)\n}\n";

#[test]
fn parse_error_in_a_test_file_fails_the_run() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("ok.astra"), PASSING).unwrap();
    std::fs::write(
        dir.path().join("broken.astra"),
        "module broken\n\ntest \"x\" {\n  assert_eq(1,\n}\n",
    )
    .unwrap();

    let out = astra_test(dir.path(), &[]);
    let all = text(&out);
    assert!(!out.status.success(), "must exit non-zero:\n{}", all);
    assert!(all.contains("broken.astra"), "must name the file:\n{}", all);
    assert!(all.contains("failed to parse"), "{}", all);

    let out = astra_test(dir.path(), &["--json"]);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("\"parse_errors\":[{\"file\":"),
        "{}",
        text(&out)
    );
}
