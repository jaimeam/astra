# ADR-010: SQLite Access as the `Db` Effect

## Status

Accepted

## Context

Astra programs that run for a long time (bots, schedulers, small services)
need durable state. Until now the only option was `Fs` with hand-written
serialisation, which loses data on a crash mid-write and has no queries.
SQLite is the usual answer for a single-process program: one file, no server,
transactions, and a mature Rust binding (`rusqlite`).

Database access is I/O, so it must be visible in signatures like every other
capability. It also needs a way to pass values of different SQL types in one
parameter list and to read rows whose columns have different types, in a
language without null and without implicit dynamic typing.

## Decision

### A new built-in effect, `Db`

`Db` joins `Console`, `Fs`, `Net`, `Clock`, `Rand` and `Env`. A function that
calls `Db.*` must declare `effects(Db)`; the type checker rejects it otherwise
(the same `E2xxx` rules as for the other effects).

| Operation | Signature |
|-----------|-----------|
| `Db.open(path)` | `(Text) -> Result[Unit, Text]` |
| `Db.exec(sql, params)` | `(Text, List[DbValue]) -> Result[Int, Text]` (rows changed) |
| `Db.query(sql, params)` | `(Text, List[DbValue]) -> Result[List[Map[Text, DbValue]], Text]` |

- One connection per process. `Db.open` opens (or creates) the file and
  replaces any previous connection. `":memory:"` opens a private in-memory
  database. Using `exec`/`query` before `open` is an `Err`, not a crash.
- `exec` runs exactly one statement. `query` returns one map per row, keyed
  by column name (alias columns to keep names unique; a later duplicate name
  wins).
- Values are only ever passed as bound parameters (`?`, `?1`, `:name` is not
  supported because params are positional). There is no API that splices
  values into SQL text.
- SQL errors (syntax, constraint violations, missing tables) are `Err(Text)`
  with SQLite's message. They never include parameter values.
- Transactions are plain statements: `Db.exec("BEGIN", [])`,
  `Db.exec("COMMIT", [])`, `Db.exec("ROLLBACK", [])`. A closure-taking
  `Db.transaction` was left out: it would need effectful callbacks through a
  builtin, and the three statements cover the need.

### `DbValue` is an ordinary enum in `std.db`

```astra
enum DbValue =
  | DbInt(value: Int)
  | DbFloat(value: Float)
  | DbText(value: Text)
  | DbBool(value: Bool)
  | DbNull
```

Programs import it like any other enum:
`import std.db.{DbValue, DbInt, DbText, DbNull}`. The type checker refers to it
nominally (`Named("DbValue")`), and the interpreter builds and reads the same
`Value::Variant`s that user code does, so pattern matching works unchanged.

Alternatives considered:

- **`Json` as the value type.** `Json` unifies with anything, so the type
  checker would accept wrong code; a heterogeneous list literal is still a type
  error; and there is no way to ask a `Json` value its kind. Rejected for
  soundness (ADR-009).
- **`Option[...]` for NULL**, as first sketched. A parameter list mixes types,
  so it has to be one sum type anyway; NULL is simply one more variant
  (`DbNull`) and needs no extra wrapping.
- **A built-in enum known to the type checker without import**, like
  `Option`. More invasive (special cases in name resolution, patterns and the
  runtime) for the benefit of one import line.

Mapping to SQLite storage classes:

| Astra | SQLite in | SQLite out |
|-------|-----------|------------|
| `DbInt(n)` | INTEGER | `DbInt(n)` |
| `DbFloat(x)` | REAL | `DbFloat(x)` |
| `DbText(s)` | TEXT | `DbText(s)` |
| `DbBool(b)` | INTEGER 1/0 | `DbInt(1)` / `DbInt(0)` (SQLite has no boolean) |
| `DbNull` | NULL | `DbNull` |
| — | BLOB | `Err` (not supported yet) |

`std.db` also ships small pure helpers (`db_int`, `db_float`, `db_text`,
`db_bool`, `db_is_null`) that turn a `DbValue` into an `Option` of the plain
type.

### Runtime shape

`DbCapability` (in `src/interpreter/capabilities.rs`) is a trait with plain
Rust types, like `NetCapability`. `SqliteDb` (`src/interpreter/db.rs`) is the
real implementation, used by `astra run`. `astra test` does not provide `Db`
yet (calls fail with `E4004 capability not available: Db`); an in-memory mock
for tests is separate work.

## Consequences

- Programs get durable, queryable state with effects visible in signatures.
- The binary grows by the bundled SQLite (`rusqlite` with `bundled`), but needs
  no system library.
- `Db` becomes a reserved identifier like the other effect names.
- BLOBs, named parameters and multiple connections are not supported; each can
  be added later without breaking this API.
