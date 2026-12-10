# Astra Performance Characteristics

## Architecture

Astra uses a **tree-walking interpreter** written in Rust. Source code is parsed into an
AST and evaluated directly — there is no bytecode compilation step.

This architecture prioritizes:
- **Fast startup** — no compilation phase means programs run immediately
- **Predictable behavior** — no JIT warmup, no optimization surprises
- **Simple debugging** — errors map directly to source locations
- **Small binary** — the entire toolchain is a single executable

## Performance Profile

### What Astra is Good At

| Workload | Performance | Why |
|----------|-------------|-----|
| Script-sized programs (< 1000 LOC) | Excellent | Startup dominates; interpreter overhead is negligible |
| I/O-bound programs | Excellent | Bottleneck is I/O, not interpretation |
| Development iteration | Excellent | No compilation wait; instant feedback |
| Test suites | Excellent | 150+ tests run in < 1 second |
| Pattern matching | Good | Direct AST dispatch, no indirection |
| String processing | Good | Backed by Rust's String implementation |

### What Astra is Not Optimized For

| Workload | Performance | Recommendation |
|----------|-------------|----------------|
| CPU-bound number crunching | Moderate | Use built-in functions (backed by Rust) for hot loops |
| Large data processing (> 1M records) | Moderate | Consider streaming/batching patterns |
| Long-running servers | Good for moderate load | Adequate for development and internal tools |
| Real-time systems | Not suitable | Use a compiled language |

### Complexity Guarantees

| Operation | Complexity | Notes |
|-----------|-----------|-------|
| Map get | O(log n) | Sorted vector with binary search |
| Map set/remove | O(log n) search + O(n) shift | `m = m.set(k, v)` updates in place when `m` holds the only reference; otherwise copies |
| Map.from / construction | O(n log n) | Sort on construction |
| Set contains | O(log n) | Sorted vector with binary search |
| Set add/remove | O(log n) search + O(n) shift | In place for `s = s.add(x)` when unshared |
| Set.from / construction | O(n log n) | Sort + dedup on construction |
| List append (push) | O(1) amortized for `xs = xs.push(x)` | Updated in place when `xs` holds the only reference; O(n) copy otherwise |
| List get (index) | O(1) | Direct indexing |
| List map/filter/fold | O(n) | Single pass |
| Pattern matching | O(patterns) | Linear in number of match arms |
| Module loading | O(1) amortized | Cached after first load |
| String concatenation | O(n + m) | Creates new string |

### Value Sharing

Lists, tuples, maps, sets, records and closure bodies are reference-counted
(`Rc`) inside the interpreter. Reading a variable, passing an argument,
returning a value or capturing an environment in a lambda copies a pointer,
not the data. Environment scopes are shared the same way, so creating and
calling closures does not copy every binding in scope.

Values are still immutable from the program's point of view: a builtin that
returns a changed collection copies it first if anything else refers to it
(copy-on-write). The statement `x = x.method(...)` with `push`, `set`,
`concat`, `add` or `remove` is special-cased: the old value of `x` is about
to be dropped, so when `x` holds the only reference the collection is updated
in place. This makes building a collection in a loop linear:

```astra
let mut evs = []
for i in range(0, n) {
  evs = evs.push(make_event(i))   ## O(1) amortized, no copy
}
let snapshot = evs
evs = evs.push(extra)             ## copies once: `snapshot` must not change
```

Write the update as `x = x.push(...)` (same name on both sides) to get the
fast path; `let ys = xs.push(...)` always copies `xs`.

### Benchmarks

`benches/interpreter.astra` measures collection-heavy code. Run it with a
release build: `cargo build --release && ./target/release/astra run benches/interpreter.astra`
(`N` sets the record count, default 10,000).

Release build, AMD Ryzen 9 7940HS, times in ms:

| Benchmark | v1.0 (deep copies), N=2,000 | Shared values, N=2,000 | Shared values, N=10,000 | Shared values, N=100,000 |
|-----------|----------------------------|------------------------|-------------------------|--------------------------|
| List built with `push` in a loop | 1,340 | 2 | 9 | 83 |
| `map` + `filter` over records | 12,315 | 3 | 20 | 160 |
| `for` over records | 2 | 0 | 4 | 31 |
| `Map.set` in a loop | 84 | 1 | 3 | 36 |
| `json_try_parse` of 200 KB | 4 | 1 | 1 | 0 |

Before value sharing, every closure call copied its captured environment,
so a `map` with a lambda in a function holding a large list was O(n²); at
N=10,000 a single `map` took minutes.

### Tail Call Optimization

Astra optimizes **self-recursive tail calls**. Functions whose last expression is a
call to themselves are optimized to use constant stack space:

```astra
fn sum_to(n: Int, acc: Int) -> Int {
  if n <= 0 { acc }
  else { sum_to(n - 1, acc + n) }  ## Optimized: no stack growth
}

sum_to(1000000, 0)  ## Works without stack overflow
```

Mutual recursion and non-tail calls are not optimized and will use stack space
proportional to call depth.

## Benchmarking Your Code

Use the `Clock` effect to measure execution time:

```astra
fn benchmark(label: Text, f: () -> Unit) -> Unit effects(Console, Clock) {
  let start = Clock.now()
  f()
  let elapsed = Clock.now() - start
  Console.println("${label}: ${to_text(elapsed)}ms")
}
```

## Design Philosophy

Astra is designed for **correctness and developer experience** over raw speed:

1. **Immutable by default** — slightly slower than mutation, but eliminates entire
   categories of bugs
2. **Effect tracking** — small overhead for capability checks, but enables sandboxing
   and deterministic testing
3. **Contracts checked at runtime** — requires/ensures add overhead, but catch bugs
   that types alone cannot
4. **Tree-walking interpreter** — simpler than a VM, easier to debug, adequate for
   the intended use cases

If you need C-level performance for a specific operation, the recommended approach
is to implement it as a built-in function in Rust (see the contributor guide).
