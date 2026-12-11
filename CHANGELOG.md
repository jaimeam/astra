# Changelog

All notable changes to Astra will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

Sound type checking: if `astra check` passes, the program cannot hit a runtime
type mismatch on the paths the checker types. See
[ADR-009](docs/adr/ADR-009-sound-type-checking.md).

### Changed (stricter checking — may reject programs v1.0 accepted)

- Every built-in function and method has a real signature mirroring the
  interpreter; unknown methods are E1017, unknown fields E1006, unknown types E1012.
- `to_int`/`to_float` on `Text` are typed `Option[...]`; `read_file`,
  `Fs.read`, `http_get`, `Net.get` are typed `Result[Text, Text]`.
- Function bodies and `return` values are checked against the declared return
  type; arity is always checked; record literals must have exactly the declared
  fields.
- Pattern, for-loop and lambda bindings are typed; generic functions are
  instantiated per call.
- `Int`/`Float` ordering comparisons and `==` between unrelated types are errors
  (they crash or are always false at runtime).
- Reassigning a binding not declared `let mut` is E1018.
- `print`/`println` require the `Console` effect.
- `astra run` refuses to run programs that fail type checking (`--unchecked`
  to override); `astra test` reports tests in ill-typed files as failed.
- Unresolvable imports are E0011 instead of being ignored.

### Changed

- `and`/`or` short-circuit: the right operand is evaluated only when needed
  (both sides were always evaluated, so `i < xs.len() and xs[i] == 0` crashed).
- A `(` or `[` at the start of a line begins a new expression instead of
  calling or indexing the expression on the previous line.
- `astra run` exits with status 1 and prints `Error: <e>` when `main` returns
  `Err(e)` (directly or through `?`); it used to exit 0.

### Fixed

- A local binding named like a built-in function (`let mut round = 0`, a
  parameter `max`, a lambda bound to `abs`) lost to the built-in: the checker
  typed `round` as the built-in function (`E1001 Cannot compare (_) -> Float
  with Int`, plus a bogus unused-variable warning) and calls like `abs(x)` ran
  the built-in. Locals now shadow built-ins in the checker and the
  interpreter. Top-level functions with a built-in's name still do not, and a
  caller's locals do not leak into the functions it calls.
- In expression position (match arms, `let x = { ... }`), a block whose only
  statement is an assignment, written over several lines (`{` newline
  `n = n + v` newline `}`), parsed as a one-field record literal, so the
  assignment silently never ran. It is now a block. A one-field record is
  `{ n = v }` on one line, or any layout with a comma (`{` newline `n = v,`
  newline `}`).
- Positional patterns on enum variants with several fields bound the fields
  in alphabetical order of their names instead of declaration order, so
  `Pair(z, a)` for `| Pair(zeta: Int, alpha: Text)` got `z = "a"` at run time
  while the checker typed `z` as `Int`. They now bind in declaration order,
  and `to_text` prints such variants' fields in declaration order too.
- `astra fmt` dropped parentheses that change meaning (`a and (b or c)` became
  `a and b or c`, `-(a - b)` became `-a - b`, `(if c { x } else { y }).f()`
  lost its grouping). It now prints every pair the parser needs and is
  idempotent. The `if c then a else b` form is printed with a block `else`.
- `return` inside `main` ended the run with `Runtime error: [RETURN]`.
- `std.json.parse` crashed on malformed input instead of returning `Err`; it
  now wraps `json_try_parse`.
- JSON `\uXXXX` surrogate pairs (emoji such as `\uD83D\uDD0E`) were silently
  dropped by `json_parse`; they are now decoded, and a lone surrogate becomes
  U+FFFD. An escape with fewer than four hex digits is now a parse error.
- `json_stringify` wrote control characters other than `\n \r \t` raw
  (invalid JSON); every character below U+0020 is now escaped, in keys too.
- JSON nested deeper than 128 levels overflowed the native stack; it is now a
  parse error. Parse errors quote at most 40 characters of the input.
- `Net.serve` built its `query` and `headers` maps unsorted, so `Map.get`
  could miss keys that were present when a request had several of them.
- `astra fmt` deleted every comment (`#`, `##` and trailing). It now keeps them
  in place and stays idempotent; see `docs/formatting.md`. Block and `match`
  spans now end at their closing brace.
- `std.collections.frequencies`, `std.collections.chunks`, `std.iter.reduce`,
  `std.json.parse_int`, `std.io.read_file`, `std.json.parse` (found by the new checker).
- `astra check` cache replayed stale results after a toolchain upgrade or a change
  in an imported module.
- `astra fmt` printed `0.0` as `0`.
- Trait methods implemented for enums and record type aliases now dispatch at runtime.
- Diagnostics inside `${...}` now point at the string literal.
- Imports resolve from the file's ancestor directories and `<project>/src`
  (same rules for `check` and `run`); the stdlib is embedded in the binary.
- `x ?else return e` (documented in the README and ADR-003) now parses, as
  shorthand for `x ?else { return e }`. README's regex example used a
  non-existent `import std.regex { ... }` form; it now uses `import std.regex.{...}`.
- String literals inside `${...}` interpolation (`"${xs.join(",")}"`) no longer
  end the enclosing string early.
- `\$` now escapes interpolation as documented: `"\${x}"` is the text `${x}`
  (it printed `\` followed by the value of `x`). `astra fmt` keeps escapes in
  interpolated strings (it wrote `\\`, `\t`, `\n` back unescaped).
- A bare `return` alone on its line is a complete statement. It used to take
  the next line as its value (`return` + newline + `f()` ran `return f()`).
  A return value must now start on the same line as `return`.
- `astra test` fails (exit 1) and names the file when a discovered `.astra` file
  does not parse; it used to skip the file and could report "0 failed" with
  exit 0. `--json` output lists such files under `parse_errors`.
- `astra test <path>` runs the tests of that file or directory, as documented;
  it used to treat the path as a test-name filter and scan the whole current
  directory (usually reporting 0 tests). Non-path arguments still filter by
  name; a missing `*.astra` argument is an error.
- `astra fmt` keeps a `"""` multiline string that contains `${...}` multiline;
  it used to rewrite it as a `"..."` string with the newlines inside it.

### Performance

- Interpreter: `List`, `Tuple`, `Set`, `Map` and `Record` values and closure bodies are
  reference-counted (`Rc`) with copy-on-write, so reading a variable or passing a value
  to a function no longer deep-copies it. Programs that pass a large record around
  (e.g. a content store) get 15-60x faster request handling; semantics are unchanged.
- Interpreter: environment scopes are shared (`Rc`, copy-on-write), so creating a
  lambda and calling a closure no longer copy every binding in scope. A `map` or
  `filter` with a lambda over 10,000 records went from minutes to ~20 ms.
- `x = x.push(...)` (also `set`, `concat`, `add`, `remove`) updates the collection in
  place when `x` holds the only reference, so building a List/Map/Set in a loop is
  O(n) instead of O(n²).
- `benches/interpreter.astra` and a benchmark table in `docs/performance.md`.

### Added

- `json_try_parse(Text) -> Result[Json, Text]`: JSON parsing where malformed
  input is a value, not a crash (`json_parse` keeps its behaviour).
- `json_kind(Json) -> Text`: `null|bool|int|float|text|list|object`.
- `Net.request({method, url, headers, body, timeout_ms})` returning
  `Result[{status, headers, body}, Text]`: custom request headers, any status
  code as `Ok` (body kept), per-request timeout, lowercased response header
  names. Transport error texts never include the URL. Net capabilities gain a
  `request` method with a refusing default.
- `Db` effect for SQLite (ADR-010): `Db.open(path)`, `Db.exec(sql, params)`
  (rows changed) and `Db.query(sql, params)` (rows as `Map[Text, DbValue]`),
  bound parameters only, SQL errors as `Err`. New module `std.db` with the
  `DbValue` enum (`DbInt`, `DbFloat`, `DbText`, `DbBool`, `DbNull`) and typed
  readers (`db_int`, `db_row_text`, ...). `astra run` provides a real
  connection; tests use `Db = Db.memory()`.
- Test mocks for effects that touch the outside world, chosen in
  `using effects(...)`: `Db = Db.memory()` (private in-memory SQLite per test;
  `Db.open` keeps it), `Net = Net.replay("fixtures.json")` or
  `Net.replay([{ method = ..., url = ..., status = ..., body = ... }])`
  (answers by method and URL, repeated keys in order; a request with no
  fixture returns `Err` and fails the test), and
  `Fs = Fs.read_only("dir")` (reads real files under `dir`, refuses writes).
  Paths are relative to the project root. A malformed mock fails the test with
  the reason. See `docs/testing.md`.
- `Db` backend over Cloudflare D1 (HTTP): set `ASTRA_DB_D1_URL` to route
  `Db.open`/`Db.exec`/`Db.query` to the D1 `/query` endpoint instead of a local
  SQLite file (native SQLite and `Db.memory()` are unchanged). `Db.open` becomes
  a no-op; bound parameters are sent as their native JSON types so an integer
  parameter stays an integer; result rows and `meta.changes` map back to the
  same `DbValue`s and rows-changed count. API and SQL errors become `Err`, never
  an abort, and error messages never contain the URL or the token. See the `Db`
  section of `docs/effects.md`.
- `Db.batch(statements)` — `(List[{sql: Text, params: List[DbValue]}]) ->
  Result[Int, Text]`: run several statements atomically. On native SQLite it
  wraps them in a transaction; on the D1 backend it sends them as one atomic
  `batch` array. Returns the total rows changed.
- Error codes E1017 (unknown method) and E1018 (assignment to immutable binding).

## [1.0.0] - 2026-03-05

Astra v1.0 — the first stable release, ready for real projects.
See [docs/stability.md](docs/stability.md) for the stability guarantee.

### Language

- Full syntax: modules, functions, let bindings, if/else, match, for/while loops,
  break/continue/return
- Type system with inference, generics, traits, type aliases, and invariants
- Enums with associated data, Option[T], Result[T, E], and the `?` / `?else` operators
- Capability-based effects system (Console, Fs, Net, Clock, Rand, Env) with user-defined effects
- Pattern matching with exhaustiveness checking and guard clauses
- String interpolation (`"${expr}"`), multiline strings (`"""..."""`), escape sequences
- Range expressions (`0..10`, `0..=10`)
- Pipe operator (`value |> fn`)
- Tail call optimization for self-recursive functions
- Contracts (`requires`/`ensures`) and type invariants
- Mutable bindings (`let mut`) with compound assignment (`+=`, `-=`, `*=`, `/=`, `%=`)
- Closures and lambdas as first-class values

### Toolchain

- `astra run` — execute programs with real Fs/Net/Clock/Rand capabilities
- `astra check` — type check with JSON output, `--watch` mode, incremental caching
- `astra test` — deterministic test runner with mock injection, `--filter`, `--seed`, `--watch`
- `astra fmt` — canonical formatter (idempotent, deterministic)
- `astra fix` — auto-apply diagnostic suggestions with `--dry-run`
- `astra explain` — detailed error code explanations (57 codes)
- `astra repl` — interactive REPL
- `astra init` — project scaffolding with `--lib` support
- `astra doc` — generate API docs from `##` comments (markdown/html)
- `astra lsp` — LSP server with diagnostics, hover, completion, and code actions

### Standard Library (15 modules)

- `std.core` — identity, constant, Unit type alias
- `std.prelude` — auto-imported common utilities
- `std.option` — Option handling: is_some, is_none, unwrap_or, map
- `std.result` — Result handling: is_ok, is_err, unwrap_or, map, map_err
- `std.error` — Error utilities: wrap, from_text, or_else
- `std.list` — List utilities: is_empty, head, sort_by
- `std.collections` — Advanced collections: group_by, frequencies, chunks
- `std.iter` — Iterator functions: sum, product, all, any, reduce, flat_map
- `std.string` — String utilities: is_blank, pad_left, pad_right, chars
- `std.math` — Math functions: abs_val, min_val, max_val, clamp, is_even, is_odd
- `std.io` — I/O wrappers with effect declarations
- `std.json` — JSON parse and stringify
- `std.regex` — Regular expression matching, replace, split
- `std.datetime` — Date parsing, formatting, arithmetic, leap year detection
- `std.path` — File path manipulation: basename, dirname, extension, join, normalize

### Diagnostics (57 error codes)

- E0xxx: Syntax/parsing errors (11 codes)
- E1xxx: Type errors (16 codes)
- E2xxx: Effect errors (7 codes)
- E3xxx: Contract violations (5 codes)
- E4xxx: Runtime errors (8 codes)
- W0xxx: Warnings (8 codes)
- Multi-error recovery: parser reports multiple errors per file
- Stack traces with source locations (file:line:col)
- Machine-actionable suggestions with auto-fix support
- JSON output format for tool integration (`--json`)

### Performance

- Map/Set operations use O(log n) sorted binary search
- Tail-call optimization for self-recursive functions
- Incremental caching for `astra check`
- See [docs/performance.md](docs/performance.md) for full details

### Architecture Decisions

- ADR-001: Rust as implementation language
- ADR-002: Explicit effects over monads
- ADR-003: No null — Option[T] and Result[T, E] instead
- ADR-004: Built-in linting in `astra check`
- ADR-005: Interpreter-TypeChecker sync invariant
- ADR-006: v1.0 release assessment
- ADR-007: Async/await and package manager deferred to v1.1

### Not Included (Planned for v1.1)

- Async/await — syntax reserved, not yet functional
- Package manager — `astra pkg` command exists, resolution not implemented
- See [ADR-007](docs/adr/ADR-007-defer-async-pkg-to-v1.1.md) for rationale
