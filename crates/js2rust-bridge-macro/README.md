# js2rust-bridge-macro

proc-macro. `bridge!()` pulls the manifest and bytecode container that `build.rs` wrote into
`OUT_DIR` into the consumer crate with `include_str!` / `include_bytes!`, and generates call
wrappers from the export table:

```rust,ignore
js2rust_bridge_macro::bridge!(host = crate::js::register_hosts);

// Five constants:
// JS2RUST_MANIFEST        &str   the contract-surface manifest
// JS2RUST_MANIFEST_SHA256 &str   manifest digest (startup logs can prove which version is loaded)
// JS2RUST_BUNDLE          &[u8]  the .jshb container
// JS2RUST_BUNDLE_SHA256   &str   container digest
// JS2RUST_ENGINE_FP       &str   engine fingerprint written into the container header at build time

// And (when host = … is given) one-line startup: install container → create context → register host functions
let (registry, ctx) = boot(&rt)?;

// And an exports module: one struct per script, one method per export (a misspelled name fails at compile time)
let route = exports::routes_118_js::new(&registry);
let out: R = route.r#route(&ctx, (payload,))?;
```

Struct names are computed at **build time** and written into the export table (`script name<TAB>
struct name<TAB>export names…`), and the macro merely spells them out, so the two sides never keep
separate sanitization rules: ASCII alphanumerics are kept, any other run collapses into a single
`_` (`routes/118.js` → `routes_118_js`), a path containing non-ASCII characters gets a 4-character
hex digest appended (`routes/63λ.js` → something in the shape of `routes_63_js_5c9b`, so non-ASCII
names are told apart by digest rather than by collision counting), and a leading digit gets an `S`
prefix.

`host = <path>` points at the host's `fn(&Ctx<'_>) -> Result<(), rquickjs::Error>`: the macro knows
**which** host functions exist (names and argument counts from the manifest) but **not how they are
implemented** (closures, whether they are `Async`, captured state — all of that belongs to the
host), so the macro owns only call timing and ordering while the implementation stays in that one
host function.

Three prerequisites:

1. `bridge!()` may only appear at **module level** (not inside a function);
2. `js2rust::build::emit()` in `build.rs` must have run first — both the constants and the export
   table point at artifacts in `OUT_DIR`;
3. when using `host = …` or `exports::*`, the consumer must depend on `rquickjs` and
   `js2rust-bridge` itself (the expanded code uses those crates by their real names).

The dependency direction is one-way: this crate does not depend on `js2rust`, and `js2rust` does
not depend on this crate; the two share only the manifest and `.jshb` file formats.
