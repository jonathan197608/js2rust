# js2rust

Build-time tooling. One line in `build.rs` — `js2rust::build::emit()` (or
`emit_with(|o| ...)` to point at a specific config) — wires the five gates, the manifest and the
bytecode container into the build; a failing gate `panic`s, so CI catches it at compile time.

- `build`: root discovery, directory-level `rerun-if-changed`, build-time gates, compare-before-write,
  `cargo:rustc-env` fingerprints, and a read-back check of its own output.
- `config`: `js2rust.toml` v4 (`[corpus]/[alias]/[host]/[gates]/[sql]/[graphql]/[typing]/[bundle]`);
  unknown keys are rejected, and an alias that collides with another alias or with a real entry name
  fails at load time.
- `scan`: parses the corpus with oxc and extracts call sites (name / argument count / whether
  `await`ed), inline GraphQL and SQL sites, the `import` table and JSDoc debt. The source is read
  once; gates and artifacts share the same pass.
- `gate`: G1 host contract, G2 inline GraphQL against the schema, G3 SQL concatenation, G4 type-debt
  baseline.
- `graphql`: schema parsing and field-existence validation (used by G2).
- `dts`: produces a `.d.ts` from JSDoc and scan results, for front-ends and editors.
- `bundle`: compiles the corpus into QuickJS bytecode and packs `.jshb` (compile only, never
  execute), then immediately self-verifies what it wrote.
- `manifest`: one contract-surface line per file (`\u{1e}` separated, with a header line carrying the
  config and engine fingerprints).
- `sha256`: reuses the `js2rust-bridge` implementation, so the family has exactly one.

It executes no JS and generates no Rust source (the 0.5.x translator is obsolete).
