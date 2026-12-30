# cargo-js2rust

The only command-line entry point for `js2rust` (a cargo subcommand and nothing else — no separate
binary, no short alias).

```sh
cargo js2rust check    --config js2rust.toml   # the five gates; exits 1 if any error-tier gate fails
cargo js2rust manifest --config js2rust.toml   # print the manifest (--out writes it to disk)
cargo js2rust bundle   --config js2rust.toml   # compile bytecode, pack .jshb (compile only, never run)
cargo js2rust dts      --config js2rust.toml   # generate .d.ts (--out optional)
cargo js2rust sites    --config js2rust.toml   # list inline GraphQL/SQL sites
cargo js2rust report   --config js2rust.toml   # Markdown report (exits 1 when a gate fails)
cargo js2rust baseline --config js2rust.toml   # rewrite the G4 type-debt baseline
cargo js2rust version  --config js2rust.toml   # version + config fingerprint + engine fingerprint
```

Exit codes: `check` / `manifest` / `report` return `0` for pass, `1` for an error-tier gate failure
and `2` for "never got started"; `sites` always returns `0` (parse failures are only reported on
stderr); `bundle` / `dts` / `baseline` / `version` return `0` on success and `2` for config /
compile / IO errors. A `2` always means "it did not run", never "the check failed".

You do not need this command day to day: `js2rust::build::emit()` in `build.rs` runs the same logic,
and CI already covers it at compile time. This CLI is the entry point for looking at one specific
thing locally.
