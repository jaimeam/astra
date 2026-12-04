# ADR-009: Sound Type Checking — "If `check` passes, it doesn't crash on a type error"

## Status

Proposed (implemented on `claude/friendly-gauss-cb10jf`)

## Context

Astra's pitch is a fast, trustworthy agent loop: generate → `astra check` →
fix → repeat. That loop only works if a passing check *means* something. In
v1.0 it largely did not. The first real application written in Astra
(RefineLingo, ~4k lines) documents in its agent instructions:

> `astra check` passing does NOT mean the code works.

Probing v1.0 confirmed why. All of these passed `astra check` and crashed (or
misbehaved) at runtime:

| Program | v1.0 check | Runtime |
|---|---|---|
| `to_int("12") + 1` (Option + Int) | pass | E4002 |
| `fn h() -> Text { map.get("a") }` | pass | returns `Some(..)` as Text |
| `u.nmae` (typo in a record field) | pass | E4008 |
| `{ name = "a" }` returned as `User { name, age }` | pass | missing field later |
| `"abc".length()` (no such method) | pass | E4006 |
| `println` in a function without `effects(Console)` | pass | — (effect system bypassed) |
| `let x = 1` then `x = 2` | pass | runs (spec says immutable) |
| `astra run` on a file with type errors | runs | — |

The root cause was structural: the checker returned `Type::Unknown` for every
method call, every unresolved identifier, every pattern binding, every
for-loop variable, every lambda parameter and most built-ins, and `Unknown`
unified with everything. Function bodies were never compared to their
declared return types. Arity checks were skipped when either side was empty.

## Decision

### 1. The soundness invariant

> `Type::Unknown` is produced **only after a diagnostic has been emitted**.

Everything the checker cannot determine *yet* is a type variable
(`Type::Var`) resolved by unification, never a silent wildcard. Concretely:

- **Built-ins** (`builtins.rs`) and **built-in methods** (`methods.rs`) have
  signatures that mirror the interpreter exactly — e.g. `read_file` returns
  `Result[Text, Text]`, `Text.index_of` returns `Option[Int]`,
  `List.enumerate` returns `List[{ index: Int, value: T }]`. A method that is
  not in the table does not exist at runtime, so calling it is E1017.
- **Overloaded conversions** follow the runtime: `to_int(Text)` is
  `Option[Int]`, `to_int(Int | Float | Bool)` is `Int`.
- **Records**: unknown fields (E1006), missing/extra fields in literals and
  per-field type mismatches (E1001) are reported. Field order is irrelevant.
- **Functions**: bodies and `return` values are checked against the declared
  return type; arity is always checked (E1007); `?` requires a compatible
  enclosing return type.
- **Generics** are instantiated with fresh variables per use; inside a generic
  body, type parameters are rigid.
- **Patterns** bind variables with the scrutinee's component types (Option and
  Result payloads, enum variant fields, tuple elements, record fields).
- **Lambdas** get parameter types from context (`xs.map(fn(x) { ... })`).
- **Operators** follow the interpreter's table: `Int`/`Float` mix in
  arithmetic (except `%`) but not in ordering comparisons; `==` between
  unrelated types is an error (it is always false at runtime); `+` also
  concatenates `Text` and `List`.
- **Bindings** are immutable unless declared `let mut` (E1018).
- **Unknown type names** are E1012 instead of becoming opaque named types.
  A type is visible in a module if it is defined there or in a module
  reachable through its imports; otherwise it must be imported.
- **Imports** that cannot be resolved are E0011. Whole-module imports
  (`import a.b`) bring every item into scope unqualified, as the interpreter
  does.

### 2. `Json` is the only dynamic type

`Json` (what `json_parse` returns) is the explicit escape hatch: it is
compatible with every type and every method/field/index on it yields `Json`.
Dynamic data is visible in signatures instead of leaking silently.

### 3. Effects are enforced for built-ins too

`print`/`println` require `Console`, like `Console.println`. Effects used
inside lambdas count toward the enclosing function.

### 4. `run` and `test` refuse ill-typed programs

`astra run` type-checks the entry module and every local module it imports
before executing, and refuses to run on any error. `astra run --unchecked`
exists for migration only. `astra test` reports the tests of a file that
fails checking as failed (with the reason) instead of running them.

### 5. Supporting fixes required for the guarantee to hold

- The `astra check` cache key now includes a toolchain fingerprint and the
  contents of every file in the checked set. Previously a cache entry
  survived both a checker upgrade and a signature change in an imported
  module, replaying stale "no errors" results.
- Import search paths are shared by the checker and the interpreter: the
  file's directory and its ancestors up to the project root, `<root>/src`,
  the working directory, and the executable's directory. The stdlib is
  embedded in the binary.
- `astra fmt` prints `0.0` as `0.0` (it used to print `0`, which turned a
  Float into an Int and now fails checking).
- Trait methods implemented for enums and record type aliases dispatch at
  runtime (they previously failed with E4006 even though the impl existed).
- Diagnostics inside `${...}` point at the string literal instead of a
  synthetic `<interp>` file.

## Consequences

- Programs that were silently wrong are now rejected. Checking Astra's own
  stdlib found real bugs, fixed in the same change: `std.collections.frequencies`
  (returned nothing), `std.collections.chunks` (reassigned immutable
  bindings), `std.iter.reduce` (passed `Option[T]` to the reducer and
  returned `Some(Some(..))`), `std.json.parse_int` (returned `Ok(Some(n))`),
  and `std.io.read_file` (declared `Text`, returned `Result`). The fixture of
  intentional type errors (`tests/typecheck/errors.astra`) went from 10 to
  24 detected errors.
- **Compatibility.** The v1.0 stability guarantee promises that programs that
  "compile and run" keep doing so. Some v1.0 programs that ran (immutable
  reassignment; Option-returning calls whose `None` path was never hit) are
  now rejected by `check` and therefore by `run`. We treat this as a
  correctness fix of the checker rather than a language change: those
  programs relied on behavior the specification already ruled out. It
  should ship as a minor release (1.1.0) with a migration note, and
  `--unchecked` is available while code is migrated.

### Known remaining permissiveness

Leniency remains only where the program gives no type information, and it is
never a silent `Unknown`:

- An *unconstrained* type variable (for example an unannotated lambda
  parameter with no context, or an element of a list that stays empty) is
  compatible with what it is first used as. Method calls and field accesses
  on a still-unresolved variable are not checked.
- Arithmetic and method calls on a *rigid* type parameter inside a generic
  body are permitted (trait bounds are not yet used to type method calls).
- `Json` values are dynamic by design.
- Contracts (`requires`/`ensures`) are typed as `Bool` but are still only
  evaluated at runtime (see the issue on static contract verification).
