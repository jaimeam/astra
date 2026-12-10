//! The standard library sources, embedded in the binary so `std.*`
//! imports resolve even when no `stdlib/` directory is on disk.

/// Source of the stdlib module `name` (e.g. `"list"` for `std.list`).
pub fn embedded_source(name: &str) -> Option<&'static str> {
    let src = match name {
        "collections" => include_str!("../stdlib/collections.astra"),
        "core" => include_str!("../stdlib/core.astra"),
        "datetime" => include_str!("../stdlib/datetime.astra"),
        "db" => include_str!("../stdlib/db.astra"),
        "error" => include_str!("../stdlib/error.astra"),
        "io" => include_str!("../stdlib/io.astra"),
        "iter" => include_str!("../stdlib/iter.astra"),
        "json" => include_str!("../stdlib/json.astra"),
        "list" => include_str!("../stdlib/list.astra"),
        "math" => include_str!("../stdlib/math.astra"),
        "option" => include_str!("../stdlib/option.astra"),
        "path" => include_str!("../stdlib/path.astra"),
        "prelude" => include_str!("../stdlib/prelude.astra"),
        "regex" => include_str!("../stdlib/regex.astra"),
        "result" => include_str!("../stdlib/result.astra"),
        "string" => include_str!("../stdlib/string.astra"),
        _ => return None,
    };
    Some(src)
}

#[cfg(test)]
#[path = "stdlib_tests.rs"]
mod tests;
