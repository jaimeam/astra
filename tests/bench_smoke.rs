//! Keeps `benches/interpreter.astra` runnable: runs it with a small N and
//! checks every benchmark reports. Timings are not asserted here (debug
//! builds); see docs/performance.md for release numbers.

use std::process::Command;

#[test]
fn interpreter_benchmark_runs_every_step() {
    let root = env!("CARGO_MANIFEST_DIR");
    let out = Command::new(env!("CARGO_BIN_EXE_astra"))
        .args(["run", "benches/interpreter.astra"])
        .env("N", "1000")
        .current_dir(root)
        .output()
        .expect("run astra");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{}{}",
        stdout,
        String::from_utf8_lossy(&out.stderr)
    );
    for expected in [
        "list built with push, 1000 records",
        "(len=1000)",
        "map + filter over 1000 records",
        "(kept=500)",
        "for over 1000 records",
        "(total=1000)",
        "Map.set 1000 keys in a loop",
        "(size=1000)",
        "(items=1000)",
    ] {
        assert!(
            stdout.contains(expected),
            "missing {:?} in:\n{}",
            expected,
            stdout
        );
    }
}
