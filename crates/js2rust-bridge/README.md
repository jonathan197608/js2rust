# js2rust-bridge

Runtime. Installs the `.jshb` bytecode container produced at build time into the host's **own**
rquickjs engine and calls exports by script name — no engine swap, no full transpilation, not a
single line of business JS changed.

```rust,ignore
// One-line startup: install the container → create a context → register host functions
// (this function fixes the order)
let (registry, ctx) = js2rust_bridge::install_with(&runtime, BUNDLE, register_hosts)?;
let out: String = registry.call(&ctx, "routes/118.js", "route", (payload,))?;
```

- `registry`: `install()` / `install_with()` plus `call()` (synchronous `Runtime`), and
  `install_async()` / `call_async()` (`AsyncRuntime` — the only path when a host function is
  `Async(f)`). `Registry::parse` can parse a container offline, and `Registry::exports(script)`
  returns the export names registered in the container.
- **Each call has a wall-clock budget** (300 s by default, change it with `with_timeout(..)`,
  `None` disables it): overshooting interrupts the script and reports `CallError::Timeout` (a
  separate branch, not `Js`). It can only interrupt JS bytecode; a stuck host function is beyond
  its reach.
- Async registration uses `define_async` / `refill_async`: compilation runs on `spawn_blocking`
  and does not occupy an async worker (default feature `tokio`; with it off only the synchronous
  entry points remain). Without a tokio runtime it does not panic — it falls back to compiling on
  the current thread.
- **Three rules for dynamic scripts**: identity is the content hash (`define_hashed` yields
  `dyn/<first 16 hex chars of sha256>.js`); bytecode and source share one lifetime (the source
  provider returning `None` invalidates the whole script — nothing is revived); and the script is
  **exclusive for the runtime's lifetime** — registering the same name again (including concurrent
  name grabs) reports `DefineError::AlreadyRegistered` instead of quietly succeeding.
- The budget only covers time spent **executing JS bytecode**: a synchronous `await` never hangs
  (`CallError::Pending`), while an async `await` on a promise that never resolves means the host is
  waiting, which is the caller's timeout to enforce.
- **The granularity of a module body is the context** (`Module::import` goes through the context's
  module table): within one context it is evaluated once, and later calls cost only the function
  call itself (0.002 ms per call at 105 KB of bytecode); a new context re-evaluates it. The
  production shape is "resident runtime + fresh context per request", measured at 0.58 ms per call
  end to end (arm64).
- The order inside `install_with` cannot be changed: `set_loader` must come **before** the
  `Context` is created (attaching a loader after a `Context` has borrowed the `Runtime` yields
  `RefCell already borrowed`), and host functions must be registered before any module is
  evaluated.
- `bundle`: `.jshb` read/write and self-verification (`write` / `Bundle::parse` / `verify_digests` /
  `verify_engine`), pure Rust with no engine dependency, so it is unit-testable.
- `engine`: the engine fingerprint — the sha256 of a probe's bytecode, the only credential linking
  a bytecode blob to the engine that compiled it.
- `contract`: assembly-time checks (container scripts non-empty and unique, alias table with no
  empty names, no duplicates, no dangling targets, and the type of host-registration errors).
- `compile`: source / module graph → bytecode, **compile only, never execute** (shared by build
  time and the fingerprint probe).
- `sha256`: the family's only implementation, reused directly at build time.

**Synchronous and asynchronous cannot be mixed**: when JS actually reaches an `Async(f)` function
on a synchronous `Runtime`, rquickjs turns the internal panic into a JS exception that is only
visible on the JS side — so the host must decide which path it takes while wiring things up.

See `docs/BYTECODE.md` in the repository for more.
