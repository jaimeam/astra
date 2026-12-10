# Testing in Astra

Testing is a first-class language feature in Astra. Tests are written inline with your code using the `test` keyword — no external test framework, no macros, no separate files required.

## Writing Tests

### Basic Tests

Use the `test` keyword followed by a descriptive string and a block:

```astra
module math

fn add(a: Int, b: Int) -> Int {
  a + b
}

test "add returns the sum of two numbers" {
  assert_eq(add(2, 3), 5)
}

test "add handles zero" {
  assert_eq(add(0, 0), 0)
  assert_eq(add(5, 0), 5)
  assert_eq(add(0, 5), 5)
}

test "add handles negative numbers" {
  assert_eq(add(-1, 1), 0)
  assert_eq(add(-3, -4), -7)
}
```

Tests live in the same file as the code they test, right next to the functions they exercise. This makes it easy to keep tests in sync with the code.

### Assertions

Astra provides two built-in assertion functions:

| Function | Description |
|----------|-------------|
| `assert(condition)` | Asserts that the condition is `true`. Fails with `E4008` if false. |
| `assert_eq(left, right)` | Asserts that two values are equal. Fails with `E4008` showing both values. |

```astra
test "assertions" {
  assert(2 + 2 == 4)
  assert(true)

  assert_eq(10 / 2, 5)
  assert_eq("hello", "hello")
}
```

### Running Tests

```bash
# Run all tests in the project
cargo run -- test

# Run tests in a specific file
cargo run -- test examples/fibonacci.astra

# Run tests matching a filter (by test name)
cargo run -- test "add"
```

An argument that names an existing file or directory runs only the tests found
there; any other argument filters tests by name. A `*.astra` argument that does
not exist is an error rather than a filter that matches nothing.

A file that fails to parse cannot have its tests run, so `astra test` names it
and exits non-zero even if every test it did run passed.

## Testing Pure Functions

Pure functions (no effects) are the simplest to test — no setup, no mocking:

```astra
module string_utils

fn is_palindrome(s: Text) -> Bool {
  s == reverse(s)
}

fn clamp(x: Int, lo: Int, hi: Int) -> Int {
  if x < lo {
    lo
  } else {
    if x > hi { hi } else { x }
  }
}

test "palindrome detection" {
  assert(is_palindrome("racecar"))
  assert(is_palindrome("abba"))
  assert(not is_palindrome("hello"))
}

test "clamp constrains values to range" {
  assert_eq(clamp(50, 0, 100), 50)
  assert_eq(clamp(-10, 0, 100), 0)
  assert_eq(clamp(200, 0, 100), 100)
}
```

## Testing with Effects

When testing functions that use effects, you inject mock capabilities using the `using effects(...)` clause. This makes tests deterministic.

### Mocking the Clock

```astra
test "fixed clock returns constant time"
  using effects(Clock = Clock.fixed(1700000000))
{
  let now = Clock.now()
  assert(now == 1700000000)
}

test "sleep is a no-op with fixed clock"
  using effects(Clock = Clock.fixed(5000))
{
  Clock.sleep(1000)
  let now = Clock.now()
  assert(now == 5000)  # Time didn't advance
}
```

### Mocking Randomness

```astra
test "seeded rand produces deterministic sequence"
  using effects(Rand = Rand.seeded(42))
{
  let x = Rand.int(1, 100)
  let y = Rand.int(1, 100)
  assert_eq(x, 75)  # Always 75 with seed 42
  assert_eq(y, 72)  # Always 72 next
}
```

### Multiple Mocked Effects

```astra
test "multiple effects in one test"
  using effects(Clock = Clock.fixed(999), Rand = Rand.seeded(7))
{
  let time = Clock.now()
  let random = Rand.int(1, 10)
  assert_eq(time, 999)
  assert_eq(random, 8)
}
```

### Mocking the Database

`Db = Db.memory()` gives the test a fresh, private in-memory SQLite database.
`Db.open(path)` succeeds without creating a file and keeps that database, so
code that opens its own database can be tested unchanged.

```astra
import std.db.{DbValue, DbText}

fn save(name: Text) -> Result[Int, Text] effects(Db) {
  Db.exec("CREATE TABLE IF NOT EXISTS users (name TEXT)", [])?
  Db.exec("INSERT INTO users (name) VALUES (?)", [DbText(name)])
}

test "save inserts one row"
  using effects(Db = Db.memory())
{
  assert_eq(save("ada"), Ok(1))
}
```

### Replaying Network Responses

`Net = Net.replay(...)` answers `Net.request`, `Net.get` and `Net.post` from
fixtures matched on method and exact URL. The argument is either a path to a
JSON fixture file or a list of record literals:

```astra
test "a 429 is retried"
  using effects(Net = Net.replay("tests/fixtures/api_retry.json"))
{
  assert_eq(fetch_with_retry("https://api.example.com/v1/items"), Ok("[]"))
}

test "inline fixtures"
  using effects(Net = Net.replay([
    { method = "GET", url = "https://api.example.com/v1/ping", status = 200, body = "pong" },
    { method = "GET", url = "https://api.example.com/v1/down", error = "connection refused" }
  ]))
{
  assert_eq(Net.get("https://api.example.com/v1/ping"), Ok("pong"))
}
```

A fixture file is a JSON array:

```json
[
  { "method": "POST", "url": "https://api.example.com/v1/items",
    "status": 429, "headers": { "Retry-After": "1" }, "body": "slow down" },
  { "method": "POST", "url": "https://api.example.com/v1/items",
    "status": 200, "body": { "ok": true } },
  { "method": "GET", "url": "https://api.example.com/v1/down",
    "error": "connection refused" }
]
```

| Field | Meaning |
|-------|---------|
| `method`, `url` | The request key (method is case-insensitive, URL exact) |
| `status` | Response status, default 200 |
| `headers` | Response headers (object of text), names are lowercased; file form only |
| `body` | Response body; a JSON value that is not text is serialized; default empty |
| `error` | Instead of a response, a transport error: the call returns `Err(error)` |

Rules:

- Fixtures with the same method and URL are served in order; the last one
  keeps being served after the others are used.
- `Net.get`/`Net.post` return `Ok(body)` for a 2xx status and `Err` otherwise;
  `Net.request` returns any status as `Ok`.
- A request with no fixture returns `Err("Net.replay: no fixture for METHOD url")`
  to the program, **and the test fails** after its body runs, even if the
  program handled the error.
- Request headers and bodies are not matched.

### Reading Fixture Files

`Fs = Fs.read_only("dir")` reads real files, but only under `dir`; every
`Fs.write` returns `Err` and nothing is written. Use it for loaders and for
API payload fixtures kept as `.json` files.

```astra
test "story loader reads the sample"
  using effects(Fs = Fs.read_only("tests/fixtures"))
{
  let text = Fs.read("tests/fixtures/story.json")
  assert(text.is_ok())
}
```

Paths given to `Net.replay`, `Fs.read_only` and to `Fs.read` under that mock
are relative to the **project root** (the nearest directory above the test
file with an `astra.toml`; else the current directory), as in a program run
from the project root. Reading a path outside `dir` returns `Err`.

Any other `Fs = ...` or `Net = ...` binding gives a stub that answers
`"mocked content"` / `"mocked response"` to everything. A malformed mock (a
missing fixture file, invalid JSON, `Db = ` anything but `Db.memory()`) fails
the test with `invalid mock in `using effects``.

Mock arguments are read from the source as literals, not evaluated: write the
path or the fixture records directly in the `using effects(...)` clause.

## Testing with Contracts

Functions with `requires` and `ensures` clauses have their contracts checked at runtime:

```astra
fn divide(a: Int, b: Int) -> Int
  requires b != 0
{
  a / b
}

fn abs(x: Int) -> Int
  ensures result >= 0
{
  if x < 0 { 0 - x } else { x }
}

test "divide works with valid inputs" {
  assert_eq(divide(10, 2), 5)
  assert_eq(divide(7, 3), 2)
}

test "abs returns non-negative values" {
  assert_eq(abs(5), 5)
  assert_eq(abs(0 - 5), 5)
  assert_eq(abs(0), 0)
}
```

Calling `divide(10, 0)` would produce a runtime error `E3001: Precondition violated: b != 0`.

## Testing Enums and Pattern Matching

```astra
module user

enum Status =
  | Active
  | Inactive
  | Pending(reason: Text)

fn describe(s: Status) -> Text {
  match s {
    Active => "active"
    Inactive => "inactive"
    Pending(r) => "pending: " + r
  }
}

test "describe all status variants" {
  assert_eq(describe(Active), "active")
  assert_eq(describe(Inactive), "inactive")
  assert_eq(describe(Pending(reason = "review")), "pending: review")
}
```

## Testing Option and Result

```astra
module lookup

fn find_user(id: Int) -> Option[Text] {
  if id == 1 {
    Some("Alice")
  } else {
    None
  }
}

fn parse_int(s: Text) -> Result[Int, Text] {
  if s == "42" {
    Ok(42)
  } else {
    Err("not a number: " + s)
  }
}

test "find_user returns Some for known id" {
  match find_user(1) {
    Some(name) => assert_eq(name, "Alice")
    None => assert(false)
  }
}

test "find_user returns None for unknown id" {
  assert(find_user(999).is_none())
}

test "parse_int succeeds on valid input" {
  assert(parse_int("42").is_ok())
}

test "parse_int fails on invalid input" {
  assert(parse_int("abc").is_err())
}
```

## Test Organization

Tests should be placed directly after the functions they test:

```astra
module calculator

fn add(a: Int, b: Int) -> Int { a + b }

test "add" {
  assert_eq(add(1, 2), 3)
}

fn multiply(a: Int, b: Int) -> Int { a * b }

test "multiply" {
  assert_eq(multiply(3, 4), 12)
}
```

This keeps tests close to the code they verify, making it easy to see at a glance whether a function is tested and what behaviors are covered.

## Property Tests

Astra supports property-based testing with the `property` keyword:

```astra
property "addition is commutative" {
  let a = Rand.int(-100, 100)
  let b = Rand.int(-100, 100)
  assert_eq(add(a, b), add(b, a))
}
```

Property tests use seeded randomness internally, so they are deterministic and reproducible.

## Key Differences from Other Languages

| Feature | Python (pytest) | TypeScript (Jest) | Go | Rust | Astra |
|---------|----------------|-------------------|-----|------|-------|
| Test syntax | `def test_foo():` | `it("foo", () => { })` | `func TestFoo(t *testing.T)` | `#[test] fn test_foo()` | `test "foo" { }` |
| Assertions | `assert x == y` | `expect(x).toBe(y)` | `if x != y { t.Error() }` | `assert_eq!(x, y)` | `assert_eq(x, y)` |
| Test location | Separate files | Separate files | `_test.go` files | Same file, `#[cfg(test)]` | Same file, inline |
| Mocking I/O | External libraries | External libraries | External libraries / interfaces | External libraries | Built-in `using effects()` |
| Determinism | Not guaranteed | Not guaranteed | Not guaranteed | Not guaranteed | Guaranteed by design |
| Test runner | External (`pytest`) | External (`jest` / `vitest`) | Built-in (`go test`) | Built-in (`cargo test`) | Built-in (`astra test`) |
