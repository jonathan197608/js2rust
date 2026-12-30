# js2rust — 0.21 (current 0.21.1)

> **Semantics break at 0.5.x.** 0.5.x was a translator that rewrote all JS into Rust; every
> version of it is yanked. Since 0.20 this project does exactly two things:
> **compile-time static checking** and **runtime loading of embedded QuickJS bytecode**.
> Old configs (`schema = "v3"`) are rejected with a pointer to [`docs/legacy/`](docs/legacy/README.md).

## The problem it solves

In host projects, JS is the *orchestration layer over Rust host functions*: `gql()` builds a
query, `redis()` reads a cache, `load()` / `save()` do I/O, `debug()` logs. Translating such
code into Rust has low payoff (the actual business logic already lives in the Rust host) and
high risk (every semantic detail has to be matched one by one, and swapping the engine throws
away two years of proven stability).

The three things that are genuinely worth having all sit at **compile time** and need no engine
swap:

| Gate | What it checks | Cost of not checking |
|------|----------------|----------------------|
| **G1 host contract** | Name exists / argument count / whether an `async` result is `await`ed. Local bindings (`import`ed local names, top-level `function`/`const`/`class` in the same file) and engine built-in globals (`parseInt`/`String`/`Number`…) are stripped first, so only names with a genuine missing origin count as "undeclared" | Silent `null` at runtime — the hardest class of bug to track down |
| **G2 GraphQL** | Inline strings against `schema.graphql`: field exists, required arguments present, leaf/composite selection sets correct, enum values valid, variables declared | A mistyped field only shows up as "returns empty" |
| **G3 SQL** | Whether this SQL is string-concatenated | The only channel for JS-side SQL is `rows(sql)` (no parameter slots), so concatenation *is* the injection surface; static SQL is wrapped by a host `sqlx::query!` and validated by sqlx at compile time |
| **G4 type debt** | In JSDoc, the number of `any` slots may only go down, never up | Reaching zero is unrealistic, but "baseline + monotonically decreasing" is enforceable long term |

## The four packages

| crate | Role | In one line |
|-------|------|-------------|
| `js2rust` | Build time | Scans the corpus, runs five gates, writes the manifest; in `build.rs` you write `js2rust::build::emit();` |
| `js2rust-bridge` | Runtime | `.jshb` container read/write, engine fingerprint, host contract; no engine swap, no semantic fork |
| `js2rust-bridge-macro` | proc-macro | `bridge!()` pulls the manifest and container into the consumer's compilation unit via `include_bytes!` |
| `cargo-js2rust` | CLI | `cargo js2rust check\|bundle\|manifest\|dts\|sites\|report\|baseline\|version` |

Plus two non-published crates: `js2rust-audit` (engine-fingerprint consistency, version sync,
**corpus red line**) and `js2rust-consumer-smoke` (a real consumer example: one line in
`build.rs` + one macro line + one `install()` line; `cargo test -p js2rust-consumer-smoke` is
the living documentation for how to wire things up).

## Consumer integration (three lines)

```toml
# Cargo.toml
[build-dependencies]
js2rust = "0.21"

[dependencies]
js2rust-bridge = "0.21"
js2rust-bridge-macro = "0.21"
```

```rust
// build.rs
fn main() {
    js2rust::build::emit();
}
```

```rust
// lib.rs
// One line wires everything: five constants + boot() + an exports module generated from the export table
js2rust_bridge_macro::bridge!(host = crate::js::register_hosts);

// register_hosts is the host's own pre-existing asset (load/save/graphql …, possibly including Async(f)):
pub fn register_hosts(ctx: &rquickjs::Ctx<'_>) -> Result<(), rquickjs::Error> { … }

// Runtime: install the container (verify magic/fmt/engine fingerprint/per-entry digest/alias table/export table)
// → create a context → register host functions
let (registry, ctx) = boot(&runtime)?;

// Call by name (a wrong name fails during development, and the error carries the real export list of that script)
let out: i64 = registry.call(&ctx, "routes/hello.js", "main", (3,))?;

// Or call through the generated wrapper: one struct per script, one method per export, so a
// misspelled name fails at **compile time**
let hello = exports::routes_hello_js::new(&registry);
let out: i64 = hello.r#main(&ctx, (3,))?;
```

Inside `boot()` the order is fixed: `set_loader` → create `Context` → register host functions
(once a `Runtime` is borrowed by a `Context` you can no longer attach a loader; and host
functions must be in `globals` before any module is evaluated).

If your host functions are `Async(f)` (the shape real I/O takes), you must take the other path:
`install_async(&async_runtime, _)` + `call_async(...)`. The two paths cannot be mixed (see
[`docs/BYTECODE.md`](docs/BYTECODE.md)).

Within one context, a script's module body is **evaluated once** (through the context's module
table); later calls cost only the function call itself: 0.002 ms per call with 105 KB of real
bytecode, versus 0.349 ms per call for the old implementation (a `load`+`eval` per call). The
production shape (fresh runtime + fresh context + load and evaluate) measures 0.64 ms per call
on arm64, and the overwhelming majority of that is the fixed cost of `Context::full`. The
yardstick is `cargo run --release -p js2rust-bridge --example load_cost`.

Neither `install()` nor `call()` does type projection: arguments go through `IntoArgs`, returns
through `FromJs`, and host functions are globals registered by the consumer itself. Errors split
into assembly errors (bad container / unknown name / fingerprint mismatch — all should surface at
startup) and business errors (script threw, promise never settled); see
[`docs/BYTECODE.md`](docs/BYTECODE.md).

`emit()` does eight things in one go: root discovery (walk up to `[workspace]`),
`rerun-if-changed` (config, `JS2RUST_CONFIG`, and the corpus root **directory** — directories are
watched recursively instead of logging one line per file), run the five gates at build time
(`panic` when an `error`-tier gate fails), compare the manifest before writing (no rewrite when
content is unchanged), compile bytecode and pack the container, generate the host declarations at
`$OUT_DIR/js2rust.d.ts`, export fingerprints via `cargo:rustc-env` (container sha256 + engine
fingerprint), and stay quiet on success (a `cargo:warning` only when the corpus is empty). After
writing the container it reads it back using the runtime reader, so a format drift between writer
and reader explodes at build time instead of waiting for `install()` in production.

`types/js2rust.d.ts` only declares *which host globals exist, how many arguments each takes, and
whether it is a Promise*. Arguments and returns are all `any` — `[host]` has no finer type
information, and generating `interface`s out of thin air would only offer false hints. Include it
in your tsconfig if you want it (`cargo js2rust dts --out types/js2rust.d.ts` writes a copy by
hand).

## Configuration (`js2rust.toml` v4)

See [`examples/js2rust.toml`](examples/js2rust.toml) (placeholder names only, no business
identifiers). Nine sections: `[corpus]` corpus globs, `[alias]` bare module name → in-corpus path,
`[host]` host contract, `[gates]` the five gate tiers, `[sql]` the G3 allow list, `[graphql]` G2's
SDL and allow list, `[typing]` the G4 baseline path, `[contract]` G5 module contract (the `quickjs`
recheck switch and the `entries` export convention), `[bundle]` bytecode options (`out` is used by
`cargo js2rust bundle` only; when the consumer goes through `build.rs` the container is always
written to `$OUT_DIR/js2rust.jshb`). Unknown keys are rejected (`deny_unknown_fields`): a
misspelled key failing silently is far more expensive than a failed build.

`[alias]` exists for projects whose corpus imports bare names: in `import { x } from "SyncPub"`
the `"SyncPub"` is a module name as far as QuickJS is concerned, while the container entry is
named `js/sync.js`. Once the mapping is in the config, build time resolves imports through it and
writes the same table into the container header (fmt 2), and the runtime loader looks it up —
**without a single line of business JS changing**. An alias pointing at a missing script fails the
build. Older containers (fmt 1, no alias table) still install.

G5 and G3 split the work the same way: G3 answers "is this SQL concatenated", G5 answers "do the
links connect". G5 checks two things — whether each `import { a } from "m"` really has `a` among
`m`'s exports (`export *` and `import * as` cannot be statically resolved, so they are skipped and
counted), and whether entry scripts export the agreed name (configured under `[contract.entries]`
by `kind`, and **no convention is assumed by default** — a public library does not guess the
caller's naming). QuickJS only reports this class of error at **instantiation** time
(`Could not find export 'x' in module 'y'`), and `Module::declare` lets it through, which is why a
static table check is the only option; `[contract].quickjs` additionally makes the runtime's own
compiler `declare` the whole corpus (compile without executing) to catch syntax disagreements
where "oxc accepts it, QuickJS does not".

G2 prints `[PEND]` when `[graphql].schema` is absent (it does not pretend to have validated
anything); when present, every inline string is checked against the SDL. Strings containing
`${…}` interpolation are checked as a **skeleton** (interpolation inside quotes becomes `x`,
parameter slots become `0`, whole field positions are dropped); if the skeleton does not parse,
the site is only recorded, not reported — interpolation may legitimately stand for an entire field
selection, so a hard error there would be a false positive. Measured scale (433-file corpus): 858
GraphQL sites, 63 static / 795 dynamic, 561 checked and 297 skipped; the reported mismatch
concentrates in one dynamic site (the schema's `Facet` disagrees with a runtime dynamic field —
"look here" rather than "written wrong", which `[graphql].allow` can suppress down to the line).

G3 is fixed at tier `error` and judges exactly one thing: SQL assembled with `+` or `${…}` fails
(`[sql].allow` suppresses known sites by exact `path:line`, and any line shift forces a re-review).
Table names, column names and statement structure are not judged here — once static SQL is wrapped
in Rust host functions, sqlx's compile-time checking covers it naturally, so there is no second DDL
snapshot to maintain and no need to replicate `sqlx prepare`'s offline data.

## Manifest and container

- **Manifest**: one line per file, `<path>␞<route|func|lib>␞<contract-surface payload>␞<sha>␞`, with a
  header line carrying the config fingerprint and engine fingerprint. What you diff is "who gained a
  host call / lost an `await`".
- **Container `.jshb`**: `magic "JSRB" | fmt | flags | engine_fp[32] | alias_n + (bare name, entry
  name)×n | count` plus `name / qbc / sha256 / exports` per entry. It lives in `OUT_DIR` only, is
  never committed and never shared across platforms — bytecode is bound to both engine and platform,
  see [`docs/BYTECODE.md`](docs/BYTECODE.md). `install()` verifies every registered `sha256`: a
  corrupted or swapped container fails at startup instead of letting QuickJS read garbage bytes.

## Corpus red line

**Business corpus never enters the repository.** The criterion is the git **index** (not the working
tree), plus the **history** of every ref: both `js2rust-audit` and CI check whether indexed `.js`
files appear only under `examples/` and `crates/*/tests/`, whether paths such as `data.zip` or
`znpt_graphql/` exist, and whether they ever appeared in `git log --all` (corpus in history gets
carried out by `git push --all/--mirror`, which a clean index cannot prevent). Current state and
remediation are recorded in [`docs/CORPUS.md`](docs/CORPUS.md).

## Publishing

Driven by tags only: `vX.Y.Z` must match the `Cargo.toml` version, then the crates are published to
crates.io in dependency order `js2rust-bridge → js2rust → js2rust-bridge-macro → cargo-js2rust`
(`.github/workflows/release.yml`). On push/PR, CI runs fmt, clippy `-D warnings`, unit tests, the
sanitized-sample check and `js2rust-audit` (`ci.yml`, Linux only).

## Status (stated honestly)

- **In place**: G1 host contract, G2 GraphQL (active once `[graphql].schema` is set), G3 SQL
  (concatenation), G4 type-debt baseline, manifest and `.jshb` container format, host declarations
  `js2rust.d.ts`, `build::emit`, all `cargo js2rust` subcommands, **runtime `install()` / `call()`
  and `install_async()` / `call_async()` (rquickjs + embedded bytecode, cross-file imports, async
  exports, measured engine fingerprint)**, the `[alias]` table for bare-name imports (container
  fmt 2), and the corpus red line.
- **Out of scope for this repository**: replacing `js/rust.js` in your business project with
  `js2rust-bridge` — that is one line of `build.rs` plus one `bridge!()` line on the consumer side,
  and `crates/js2rust-consumer-smoke` is the living documentation for that shape.

Note: when 0.20.0 was published the runtime and G2 were not wired yet; `install()`/`call()` arrived
in 0.20.1, G2 in 0.20.2, host declarations in 0.20.3, the async runtime in 0.20.4, and `[alias]`
with container fmt 2 in 0.20.5. **0.21.0 was the first release after convergence, and 0.21.1 only refreshes the English
documentation and package metadata (no code change); every 0.20.x version is yanked.**

## License

MIT
