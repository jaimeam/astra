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

#[test]
fn path_argument_runs_only_that_file_or_directory() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("sub")).unwrap();
    std::fs::write(dir.path().join("sub/ok.astra"), PASSING).unwrap();
    std::fs::write(
        dir.path().join("other.astra"),
        "module other\n\ntest \"elsewhere\" {\n  assert_eq(2, 2)\n}\n",
    )
    .unwrap();

    for arg in ["sub/ok.astra", "sub"] {
        let out = astra_test(dir.path(), &[arg]);
        let all = text(&out);
        assert!(out.status.success(), "{}: {}", arg, all);
        assert!(all.contains("PASS: passes"), "{}: {}", arg, all);
        assert!(
            !all.contains("elsewhere"),
            "{} ran other files: {}",
            arg,
            all
        );
        assert!(all.contains("1 tests: 1 passed"), "{}: {}", arg, all);
    }

    // Anything that is not a path is still a filter on test names.
    let out = astra_test(dir.path(), &["elsewhere"]);
    let all = text(&out);
    assert!(
        all.contains("1 tests: 1 passed") && all.contains("PASS: elsewhere"),
        "{}",
        all
    );
}

#[test]
fn missing_astra_file_argument_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("ok.astra"), PASSING).unwrap();
    let out = astra_test(dir.path(), &["missing.astra"]);
    let all = text(&out);
    assert!(!out.status.success(), "{}", all);
    assert!(all.contains("no such file: missing.astra"), "{}", all);
}

/// A project directory with `astra.toml`, fixtures and one test file.
fn mock_project(test_source: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(
        root.join("astra.toml"),
        "[package]\nname = \"p\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join("tests/fixtures")).unwrap();
    std::fs::write(
        root.join("tests/fixtures/net.json"),
        r#"[{"method": "GET", "url": "https://api.test/x", "headers": {"X-A": "1"}, "body": {"ok": true}},
            {"method": "POST", "url": "https://api.test/y", "status": 429, "body": "slow"},
            {"method": "POST", "url": "https://api.test/y", "status": 200, "body": "done"}]"#,
    )
    .unwrap();
    std::fs::write(
        root.join("tests/fixtures/story.json"),
        "{\"name\": \"villa\"}",
    )
    .unwrap();
    std::fs::write(root.join("tests/m_test.astra"), test_source).unwrap();
    dir
}

const MOCKED_SHELL: &str = r#"module m_test

import std.db.{DbValue, DbText, db_row_text}

fn fetch(method: Text, url: Text) -> Result[{ status: Int, headers: Map[Text, Text], body: Text }, Text]
  effects(Net)
{
  Net.request({ method = method, url = url, headers = Map.new(), body = "", timeout_ms = 0 })
}

fn store_and_fetch(url: Text) -> Result[Text, Text]
  effects(Net, Db)
{
  Db.open("never-created.db")?
  Db.exec("CREATE TABLE t (body TEXT)", [])?
  let resp = fetch("GET", url)?
  Db.exec("INSERT INTO t (body) VALUES (?)", [DbText(resp.body)])?
  let rows = Db.query("SELECT body FROM t", [])?
  Ok(db_row_text(rows[0], "body").unwrap_or("none"))
}

test "net and db mocks"
  using effects(Net = Net.replay("tests/fixtures/net.json"), Db = Db.memory())
{
  assert_eq(store_and_fetch("https://api.test/x"), Ok("{\"ok\":true}"))
  let resp = fetch("GET", "https://api.test/x")
  assert_eq(resp.map(fn(r) { r.headers.get("x-a").unwrap_or("") }), Ok("1"))
  let statuses = [fetch("POST", "https://api.test/y"), fetch("POST", "https://api.test/y")]
    .map(fn(r) { r.map(fn(x) { x.status }).unwrap_or(0) })
  assert_eq(statuses, [429, 200])
}

test "each test gets a fresh database"
  using effects(Db = Db.memory())
{
  assert(Db.exec("CREATE TABLE t (body TEXT)", []).is_ok())
}

test "inline replay"
  using effects(Net = Net.replay([{ method = "GET", url = "u", status = 503, body = "down" }, { method = "GET", url = "e", error = "timed out" }]))
{
  assert_eq(fetch("GET", "u").map(fn(r) { r.status }), Ok(503))
  assert_eq(fetch("GET", "e").map(fn(r) { r.status }), Err("timed out"))
}

test "read only fs"
  using effects(Fs = Fs.read_only("tests/fixtures"))
{
  assert_eq(Fs.read("tests/fixtures/story.json"), Ok("{\"name\": \"villa\"}"))
  assert(Fs.exists("tests/fixtures/story.json"))
  assert(Fs.write("tests/fixtures/new.txt", "y").is_err())
  assert(Fs.read("astra.toml").is_err())
}
"#;

#[test]
fn db_memory_net_replay_and_read_only_fs_mocks_work() {
    let dir = mock_project(MOCKED_SHELL);
    let out = astra_test(dir.path(), &[]);
    let all = text(&out);
    assert!(out.status.success(), "{}", all);
    assert!(all.contains("4 tests: 4 passed"), "{}", all);
    assert!(!dir.path().join("never-created.db").exists());
    assert!(!dir.path().join("tests/fixtures/new.txt").exists());

    // Paths resolve from the project root, wherever `astra test` runs.
    let out = astra_test(&dir.path().join("tests"), &["m_test.astra"]);
    assert!(out.status.success(), "{}", text(&out));
}

#[test]
fn unmatched_replay_request_fails_the_test_even_if_handled() {
    let src = "module m_test\n\ntest \"handled\"\n  using effects(Net = Net.replay([]))\n{\n  assert(Net.get(\"https://nope\").is_err())\n}\n";
    let dir = mock_project(src);
    let out = astra_test(dir.path(), &[]);
    let all = text(&out);
    assert!(!out.status.success(), "{}", all);
    assert!(
        all.contains("Net.replay: no fixture for 1 request(s): GET https://nope"),
        "{}",
        all
    );
}

#[test]
fn broken_mock_setup_fails_the_test_with_the_reason() {
    for (binding, reason) in [
        (
            "Net = Net.replay(\"tests/fixtures/missing.json\")",
            "cannot read fixture file",
        ),
        ("Fs = Fs.read_only(\"nowhere\")", "cannot open directory"),
        ("Db = Db.file(\"x.db\")", "use `Db = Db.memory()`"),
    ] {
        let src = format!(
            "module m_test\n\ntest \"t\"\n  using effects({})\n{{\n  assert(true)\n}}\n",
            binding
        );
        let dir = mock_project(&src);
        let out = astra_test(dir.path(), &[]);
        let all = text(&out);
        assert!(!out.status.success(), "{}: {}", binding, all);
        assert!(all.contains("invalid mock in `using effects`"), "{}", all);
        assert!(all.contains(reason), "{}: {}", binding, all);
    }
}
