# Embedded QuickJS bytecode: what it buys, what it binds, what not to expect

## The short version

- **No engine swap.** The host project has run on rquickjs for years, and that semantic stability is
  an asset; this repository adds only "compile-time checking" and "fetch bytecode by name". The
  engine stays the same.
- **Bytecode is not code protection.** QuickJS bytecode can be decompiled back to approximate
  source; `strip_source` only stops `Function.prototype.toString()` from handing out the source
  text, it is not encryption.
- **Bytecode is bound tightly to the engine.** If `BC_VERSION`, `CONFIG_BIGNUM` or
  `CONFIG_SHORT_OPCODES` differ in any way, a `.qbc` compiled from the same source may be
  unreadable. That is why the container header must carry an engine fingerprint, and the runtime
  compares it before reading anything.

## Four things measured in practice

### 1. Compiling bytecode does **not** require executing any JS (measured; the original assumption was wrong)

The impl of `Module::write` lives on `impl<'js, Evaluated> Module<'js, Evaluated>` — `Evaluated`
there is just a **generic parameter name** that shadows the marker type of the same name, so an
**unevaluated module can also be `write()`n directly**. `compile::compile_sources` in
`js2rust-bridge` does exactly that:

```text
Runtime::new() → install an in-memory source table Loader/Resolver → Module::declare per module → Module::write(WriteOptions)
```

Build time executes no top-level code, so **no stub host is needed**: the whole "fake host so the
compiler has something to run against" design from the earlier plan disappears. The price is that
the batch must be compiled **inside one Runtime** (see point 3).

### 2. The engine fingerprint is **measured**, not declarative

`js2rust_bridge::engine_fingerprint()`:

```text
sha256( "js2rust-engine/1|" + probe bytecode (the .qbc compiled from CANARY_SOURCE) )
```

The probe source is fixed (it covers usage of `BigInt` / `Float64Array` / template strings /
`Atomics`-class switches) and is cached in a `OnceLock`. It folds "rquickjs version + CONFIG_BIGNUM
+ SHORT_OPCODES + BC_VERSION + target platform" into 32 bytes: change any one of them and the two
sides' fingerprints stop matching immediately.

- Build time: written into the container header `engine_fp`, and exported as
  `cargo:rustc-env=JS2RUST_ENGINE_FP=…`
- Runtime: the first thing `Registry::install` does is compare it, returning
  `InstallError::Bundle` on a mismatch — it does **not** wait for some script to report bad
  bytecode

### 3. For modules with `import`, **per-file compilation does not work**

QuickJS resolves `import` **at compile time**: `Module::declare` hits
`import { x } from "./util.js"` and immediately reports `could not load module 'js/util.js'`. The
remedy is an **in-memory source table `Resolver`/`Loader`** installed in the same Runtime, fed with
every unit found by the scan, then batch `declare` → batch `write`. So "the libs imported by the
corpus" must go into the container too — otherwise build time fails at the very first step.

### 4. `.qbc` lives in `OUT_DIR` only

Never committed, never included in the published package, never shared across platforms. A platform
change means recompiling from source (one compile is roughly the cost of one parse, far cheaper than
parsing on every call at runtime).

## `WriteOptions` choices

| Option | Value | Reason |
|--------|-------|--------|
| `endianness` | Little | Matches the container; no pretending to be endian-agnostic |
| `allow_shared_array_buffer` | false | No cross-thread shared buffers exposed, smaller attack surface |
| `object_reference` | false | No external object-reference table; the container is self-contained |
| `strip_source` | true | Drops source text so `toString()` cannot hand it out |
| `strip_debug` | **false** | Keeps line numbers: a production error must point at a JS line, which is worth more than a few hundred KB |

The price (measured): 180 KB of source → about 801 KB of bytecode (≈4.4×), load time 675 ms →
139 ms. Size buys startup time, which pays off especially for "new Runtime per request".

## Container `.jshb` format

```text
magic      [u8;4]  = "JSRB"
fmt        u16     = 2 (fmt 1 still readable; fmt 1 has no alias table)
flags      u16     bit0 strip_source / bit1 strip_debug
engine_fp  [u8;32] engine fingerprint of the engine that compiled this bytecode
alias_n    u32     [alias_x] { len u32, bare name; len u32, entry name }   # sorted by bare name
count      u32
entry × count {
  name_len u32, name          # relative to the corpus root, with .js; call() uses it
  qbc_len  u32, qbc           # QuickJS bytecode
  sha256   [u8;32]            # digest of this entry's qbc (verified per entry at runtime)
  export_n u32, export × { len u32, bytes }   # left empty at build time; runtime fills real namespace keys
}
```

Entry names must be unique: `Bundle::parse` reports `BundleError::DuplicateName` on two entries with
the same name. Without that check, the load table (a `HashMap` of `name → bytecode`) would let the
later entry **silently overwrite** the earlier one, while the export table comes from scan results —
the two lists would then fight each other, and the production symptom is "some path runs a different
piece of code", the hardest class to diagnose. `js2rust::bundle::build` also checks for duplicates
before compiling and reports whether the `[corpus]` globs overlap.

Implementation: `js2rust::bundle` (build-time writer) and `js2rust_bridge::bundle` (runtime parser,
pure Rust, no engine dependency, unit-testable). Both sides share one `sha256` implementation. After
writing, build time **reads the container back with the runtime reader** (parse + per-entry digest +
entry count), so a writer/reader format drift surfaces at build time.

`install()`'s assembly-time self-check order: magic/fmt → engine fingerprint → **per-entry
`sha256`** → unique entry names → alias table (non-empty, no duplicates, targets a real entry). Each
of these is a "failing early is cheaper than failing late" kind of check: the container is compiled
into the binary via `include_bytes!`, so corruption is usually a truncated write or a swapped
artifact, and letting QuickJS read broken bytecode has undefined behavior.

Leaving the export table empty is deliberate: a module namespace only becomes enumerable after
`Module::load`, so the runtime fills in the real keys and build time does not guess. A wrong guess
would only turn into a false negative at `call()` time.

## How the runtime reads it

```rust
// One-line inject: bring the container and digests into the compilation unit
js2rust_bridge_macro::bridge!();     // JS2RUST_BUNDLE / _SHA256 / _ENGINE_FP / _MANIFEST…

// Install: verify magic/fmt/fingerprint → Module::load(unsafe) per entry → build the name → Module table
let registry = js2rust_bridge::install(&runtime, JS2RUST_BUNDLE)?;

// Call: fetch the module by name → eval → take the export → Function::call → drive the job queue
// to completion if it is a Promise
let out: i64 = registry.call(&ctx, "routes/hello.js", "main", (3,))?;
```

Errors come in two classes; do not mix them:

| Variant | Meaning | Where it should surface |
|---------|---------|-------------------------|
| `InstallError::Bundle` / `CallError::Bundle` | Container corrupted, fingerprint mismatch | Startup: an assembly error |
| `CallError::MissingScript` / `MissingExport` | Wrong name | Startup / development: an assembly error (`MissingExport` carries the module's real export list) |
| `CallError::NotCallable` | The export exists but is not a function (it is a constant or object) | Development: an assembly error |
| `CallError::Js` | Script execution failed | Business time: carries the JS-side error text (`throw "string"` is preserved verbatim) |
| `CallError::Pending` | The Promise did not finish (the job queue is drained and it is still `WouldBlock`) | Business time: if a host function is `Async(f)`, this means you should be on `install_async` + `call_async` |

### The granularity of a module body is the context (measured)

`call()` no longer does `Module::load(bytes)` + `eval`; it does `Module::import(ctx, script name)`:
the module enters the context's (`Context`) module table **by name**, and a second call in the same
context hits it directly, skipping even decoding. As a result, a module-level `let n = 0`
**persists across calls** (`module_state_is_per_context` pins this down: two `bump()` calls in the
same context return 1 and 2).

The granularity is the **context**, not the runtime: create another `Context` on the same runtime
and the module body is re-evaluated with module-level state starting from 0 (the same test pins
this). That is what fixes the safe shape on the business side —

- **Safe**: resident runtime + a fresh context per request (state never crosses requests);
- **Unsafe**: a shared context (module-level state and request-level `task_local` both leak across
  requests).

The old host (`znpt_graphql/graph/run.rs`) creates an `AsyncRuntime` + `AsyncContext` per request
and evaluates; semantically identical to this library's "fresh context per request", except it pays
for building a runtime every time (see the table below).

This change also fixed a latent defect: modules produced by `Module::load` **have no name**, so a
relative import such as `import "../js/util.js"` in a top-level script lacks a base and its
normalization depends on luck; `Module::import` passes the container's real name, so the resolution
base is the script itself.

Measured (`cargo run --release -p js2rust-bridge --example load_cost`, Windows / rustc 1.97.1):

| Path | Synthetic script, 9 KB source (≈120 helpers) | Real corpus `func/create_workbench531.js` (105 KB bytecode) |
|------|----------------------------------------------|------------------------------------------------------------|
| New runtime per call (incl. `install` + evaluation) | 0.393 ms | 10.046 ms |
| Fresh context, first call (load + evaluate) | 0.071 ms | 0.671 ms |
| Shared context, later calls (module table) | 0.012 ms | 0.002 ms |
| Old implementation (`load` + `eval` per call) | 0.139 ms | 0.349 ms |

Conclusion: **load/evaluate cost drops from "once per call" to "once per context"**, from 0.349 ms
to 0.002 ms (about 170×) at real corpus scale. The important nuance: the production shape still uses
a **fresh context per request**, so those 0.002 ms are not what a request saves; what a request
saves is the "decode + evaluate" portion (part of the 0.671 ms on the second row), and what remains
is the fixed cost of `Runtime::new` / `Context::full`.

On arm64 (macOS / rustc 1.99.1), measured end to end in the production shape (433-entry container):

| Shape | `func/create_workbench531.js` (105 KB) | `routes/118.js` |
|-------|----------------------------------------|-----------------|
| Fresh runtime per request + `install` + fresh context + load/evaluate | 0.643 ms | 0.553 ms |
| Resident runtime + fresh context per request + load/evaluate | 0.579 ms | 0.481 ms |
| Shared context, later hit (comparison only, not used in production) | 0.0008 ms | 0.0009 ms |

A resident runtime saves only ~10%: the real fixed cost is `Context::full` (creating the full set of
built-in objects). Squeezing further would require a shared context, and that path leaks state
across requests — not worth the trade.

State that must be shared across calls still belongs on the host side (in Rust): module-level
variables are shared only within **one context**, and the context's lifetime is the host's decision.

The same yardstick on macOS (arm64 / rustc 1.99.1) for the same real script: new runtime per call
9.440 ms, shared context first 0.384 ms, later 0.001 ms, old implementation 0.232 ms. The two
platforms produce **exactly the same engine fingerprint** (`974c15e4…`) — QuickJS bytecode is
independent of CPU architecture, so a container can be reused across machines, but a QuickJS version
change forces a recompile.

## Async runtime (`AsyncRuntime` + async host functions)

A common business shape is **one `AsyncRuntime` per request**, with every host function built as
`Function::new(ctx, Async(|q: String| async move { gql(&cx, q).await }))`. Taking the synchronous
`call()` path with these blocks immediately on `WouldBlock`, so the bridge provides structurally
identical async versions:

```rust
let runtime = AsyncRuntime::new()?;
let registry = js2rust_bridge::install_async(&runtime, JS2RUST_BUNDLE).await?;
let ctx = AsyncContext::full(&runtime).await?;

let out: Route = ctx
    .async_with(async |ctx| registry.call_async(&ctx, "routes/a.js", "main", (arg,)).await)
    .await?;
```

Three measured conclusions (`crates/js2rust-consumer-smoke/tests/async_runtime.rs` is the living
documentation for the first two):

1. **`install_async` only makes `set_loader` async**; container parsing, fingerprint verification
   and `Module::load` are unchanged — the same `.jshb` installs into both synchronous and
   asynchronous runtimes.
2. **`call_async` = `Module::import` + `Promise::into_future`**: the import's promise resolves to the
   namespace (live bindings), and awaiting it yields the latest exports. Both the module body's
   `await` and the exported function's `await` run inside the same future; a module of the same name
   is evaluated once per **context**.
3. **The two paths cannot be mixed**: if even one host function is `Async(...)`, you **must** use
   `AsyncRuntime`. On a synchronous `Runtime` such a function can be created without an error, but
   when JS actually reaches it rquickjs panics internally (`tried to use async function in non async
   runtime`); the panic is swallowed at the FFI boundary and turned into a JS exception, so the host
   side only sees `CallError::Js("JS exception")` (no exception object, no original text) — do not
   expect to distinguish this misconfiguration via `Pending`. Another note: after an error, **do not
   re-enter JS** (for example to expand a thrown value with `JSON.stringify`), because rquickjs
   `resume_unwind`s the stored panic on the next JS entry and turns a readable error into a
   process-level panic.

The synchronous `call()` remains (it is the default path): it serves projects whose host functions
are all synchronous, where `Pending` is actually a useful signal (if it ever appears, some host
promise did not settle).

## What not to expect

- Do not expect "bytecode = unreadable": `strip_source` only blocks `toString()`.
- Do not expect to share `.jshb` across platforms: endianness, pointer width and engine switches all
  change.
- Do not expect "installing the container installs the host functions": host functions are the
  consumer's responsibility and `install()` registers no business globals; a missing registration
  shows up as a runtime `ReferenceError` (visible immediately), not as a silent `null`.
- Do not expect `call()` to do type projection: arguments go through `IntoArgs`, returns through
  `FromJs`, and a type mismatch is a runtime error, not a compile-time one. Write host function
  signatures according to `OUT_DIR/js2rust.d.ts` (since 0.20.3).

## Dynamic scripts: one more source on top of the same container

Static corpus goes through "compile bytecode at build time"; dynamic scripts (stored somewhere in
the business system, registered at runtime) go through **the same execution leg**: compiled once at
registration, after which every call is just `JS_ReadObject`. The rationale and measurements live in
section 12 of the design document — the module table is per **context**, so with a fresh context per
call the compile cost would be paid on every request, which is exactly what bytecode is for.

```rust,ignore
let dynamic = js2rust_bridge::Dynamic::new();
let registry = js2rust_bridge::Registry::parse_with_dynamic(JS2RUST_BUNDLE, dynamic.clone())?;
registry.install(&runtime);              // the loader now accepts both container and dynamic entries

dynamic.define(&registry, "dyn/a.js", source)?;       // register (compiles once, one-shot)
let name = dynamic.define_hashed(&registry, source)?; // name from the content hash (recommended)
let out: i64 = ctx.with(|ctx| registry.call(&ctx, &name, "route", ()))?;
```

### Three storage rules (business table and library side share one set)

1. **The table is keyed by content hash.** A dynamic script's **identity is its content hash**:
   `define_hashed` computes the name as `dyn/<first 16 hex chars of sha256>.js`. Change one character
   and it is a different script (a different name); unchanged content is the same script — so "same
   name, different source" cannot happen under hash naming, and one row equals one source plus the
   bytecode compiled from it.
2. **Bytecode expires together with the source.** The library stores bytecode only, does not store
   the source, and does not extend the source's lifetime; whenever the business table's copy expires,
   `set_source_provider` should return `None` at that point (returning `None` means the whole script
   is invalid → calls get `MissingScript`, rather than reviving a dead script).
3. **Exclusive: re-registration is refused.** Registering the same name again — whether the source is
   identical and whether it is concurrent — always yields `DefineError::AlreadyRegistered`; among
   concurrent grabs for one name exactly one succeeds and the later ones get the same error. The
   business side should treat it as "someone already installed it" and not write it again.

Four hard constraints, all pinned in code (with same-named tests):

1. **A dynamic script may only import the static corpus.** Registration uses a one-shot runtime with
   a loader that only knows the static container, so `import "UtilPub"` (an `[alias]` bare name)
   resolves, while dynamic-to-dynamic imports fail **at registration time**;
2. **Registration is validation**: a syntax error or unresolvable import fails immediately with
   `DefineError::Compile` instead of waiting for production;
3. **The name is a virtual module name resolved by exact table lookup** (hash naming is the default
   posture, `dyn/<hash>.js`). Nothing lands on disk, no `FileLoader` is installed, and the business
   side simply re-registers after a restart; the name and the call name must match character for
   character, and the prefix is only a convention;
4. **All three meters are enforced**: entry count (256 by default), single source size (512 KiB), and
   the total bytecode budget for the whole table (16 MiB). `strip_source = false` stores the source
   too, and limiting only the entry count is no limit at all — 256 × 512 KiB is 128 MiB. Over budget
   evicts the oldest registrations; a single entry's bytecode exceeding the budget yields
   `DefineError::Budget` directly.

Colliding with a static entry is **refused** (`DefineError::NameTaken`): the loader always prefers the
static container, so the dynamic copy would be unreachable even if stored — an immediate error beats
a silent no-op.

### Coming back after eviction: attach a source provider, self-healing lives in the library

Eviction happens passively by count or total bytes, so callers cannot predict it, which means
"evicted → call the same name → `MissingScript`" must not become a `catch → define → retry` at every
call site. Attaching a source provider is enough:

```rust,ignore
dynamic.set_source_provider(|name| db.load_script_source(name)); // Option<String>
let out: i64 = ctx.with(|ctx| registry.call(&ctx, "dyn/a.js", "route", ()))?; // a single call
```

On a miss the loader asks the provider once, compiles once, and retries; it tries once and does not
loop (if the provider says there is none, there is none). The refill goes through exactly the same
validation as `define`, so self-healing bypasses no gate:

| Situation | Result |
| --- | --- |
| Already in the table | Untouched, executed directly |
| A static container entry | The provider is never consulted |
| Provider returns `None` (expired together with the source) | `CallError::MissingScript`; nothing is revived |
| Self-healing collides with a concurrent refill of the same name | Treated as "already in place"; no `AlreadyRegistered` |
| Provider supplies source and it compiles | Filled in and executed (the business side sees no error) |
| Provider returns `None` | `CallError::MissingScript(name)` (a misspelled name is not swallowed) |
| Provider supplies source but it does not compile | `CallError::Refill { name, error }` (raise it as a config/code problem; do not retry) |

Note that `Refill` is a **separate branch** and is not folded into `CallError::Js`: it means "the
script itself is broken", not a runtime exception.

## Runaway scripts: a wall-clock budget per call (300 s by default)

QuickJS has an interrupt callback, and this library uses it as a **wall-clock budget**: `install`
attaches the interrupt handler, and `call` / `call_async` / `eval` / `eval_async` /
`namespace_async` write a deadline on entry and interrupt once it is exceeded — **every public
evaluation and call entry point carries a budget** (`namespace_async` is the only async entry point
that only evaluates, and missing it would leave a hole that cannot be interrupted).

```rust,ignore
let registry = Registry::parse(JS2RUST_BUNDLE)?.with_timeout(Some(Duration::from_secs(300))); // 300 s is the default
let registry = registry.with_timeout(None);                                                   // disabled
```

Going over the budget yields `CallError::Timeout { script, function, limit }` — a **separate
branch**, not folded into `CallError::Js`: it is not an exception thrown by the script but the host
interrupting it deliberately, so callers should alert rather than retry.

Four boundaries you must know:

1. **It can only interrupt JS bytecode.** Host functions are written in Rust and the interrupt
   handler cannot get inside them; if a host function itself hangs (synchronous IO, a deadlock), the
   budget cannot save you — that needs the host's own timeout.
2. **The budget is per thread, not per `Registry`.** `Registry` is shared across threads, so putting
   the deadline on it would make two concurrent requests overwrite each other's budget. The runtime
   and the interrupt handler live on the same thread, so `thread_local` is used — which also
   guarantees isolation in the "fresh runtime per request" shape. Two patches make this hold in real
   call shapes:
   - **Re-arm before every poll on the async path** (`arm_on_poll`). An `async` call spans multiple
     polls, and a multi-threaded tokio runtime may move the task to another worker between polls;
     the destination thread's deadline is `0`, so the handler would never fire and an infinite loop
     would run until the process restarts. Hence the deadline is rewritten before each poll.
   - **A nested call's budget can only be tighter.** When a host function calls `call` again, the
     inner deadline is `min(its own, whatever remains of the outer one)`, and the outer one is
     restored when the inner call finishes (not reset to `0`) — otherwise, once the inner call
     returns, an infinite loop left in the outer script would have no budget.
3. **After an interrupt the runtime is no longer trustworthy** (modules may be half-evaluated).
   Production uses a fresh runtime per request, so discarding it is trivial; a host that shares a
   runtime must discard it itself and must not keep using it for other requests.
4. **`Some(Duration::ZERO)` is equivalent to off** (`with_timeout` folds it to `None`).
5. **JS cannot swallow the budget.** Three forms were measured — `try { while(true){} } catch(e){}`,
   `finally { return 7 }`, and an infinite loop inside `catch` — and all of them return `Timeout`
   when the budget expires, because QuickJS's interrupt exception cannot be caught by JS. Regression
   test: `tests/timeout.rs::js_cannot_swallow_the_interrupt`.
6. **The budget only covers time spent executing JS bytecode.** While `await`ing a promise that never
   resolves, no JS is executing and nothing will wake up, so the interrupt handler has nothing to
   fire on — that is "the host is waiting", the same class as a stuck host function, and it needs the
   caller's own timeout (connection-level or request-level). The synchronous path is unaffected:
   `promise.finish()` returns `CallError::Pending` right away instead of hanging.

## Async registration: compilation does not occupy an async worker

Compiling a dynamic script means building a new QuickJS runtime (tens of microseconds at minimum,
longer for large scripts). Compiling directly inside an `async` context occupies a tokio worker,
and every other request on that thread waits with it. So the async entry points move compilation to
the blocking pool:

```rust,ignore
dynamic.define_async(&registry, "dyn/a.js", source).await?;   // compiled inside spawn_blocking
dynamic.define_hashed_async(&registry, source).await?;
let out: i64 = ctx.async_with(async |ctx| registry.call_async(&ctx, "dyn/a.js", "route", ()).await).await?;
```

The **self-healing refill** inside `call_async` takes the same route
(`ensure_registered_async` → `refill_async`), so an async call after eviction likewise does not
block the worker.

| Entry point | Applies to | Where compilation runs |
| --- | --- | --- |
| `define` / `refill` / `define_hashed` | Synchronous context | The current thread (blocking is expected there) |
| `define_async` / `refill_async` / `define_hashed_async` | `async` context | The `spawn_blocking` thread (current thread when there is no tokio runtime) |
| The refill inside `call_async` | Same as above | Same as above |

### Can `spawn_blocking` be called inside `block_on`

The async entry points first ask `Handle::try_current()` whether a tokio runtime exists: if so,
compilation goes to the blocking pool; if not, it **compiles on the current thread** (same semantics,
just blocking this thread for that one step). Four driving modes were measured:

| Driving mode | `spawn_blocking` | Library behavior |
| --- | --- | --- |
| `tokio::runtime::Runtime::block_on` (multi-threaded) | Available | Blocking pool |
| `Runtime::block_on` (current_thread, `rt` only, no `enable_*`) | Available (the runtime brings its blocking pool) | Blocking pool |
| `futures::executor::block_on` + `Handle::enter()` | Available | Blocking pool |
| `futures::executor::block_on` (**no** tokio runtime) | **panics** (`there is no reactor running…`) | Falls back to the current thread |

That last row is the entire reason a fallback exists: `futures::executor::block_on` is a legitimate
way to drive futures (tests, non-tokio hosts) and should not explode because of a threading choice
inside the library. Regression pinned in
`tests/async_define.rs::block_on_without_tokio_runtime_does_not_panic`.

`spawn_blocking` belongs to tokio's blocking pool, so this optimization hangs off `js2rust-bridge`'s
default feature `tokio`. Hosts that do not want tokio can use `default-features = false`; those async
entry points then do not exist (the synchronous ones stay as they are, and `call_async`'s refill
compiles on the current thread).

Both gates are identical on the two paths: `precheck` (single-entry size / name already registered /
collides with a static entry) and `insert` (total budget / concurrent exclusivity / FIFO eviction)
are shared by the synchronous and asynchronous routes, so there is no "one gate fewer because the
thread changed".
