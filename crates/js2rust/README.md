# js2rust

生成期工具。`build.rs` 一句话 `js2rust::build::emit();` 即把四道门与清单接进构建。

- `build::emit()` / `emit_with(|o| ...)`：根目录推导、`rerun-if-changed`、构建期门禁、
  写前比对、`cargo:rustc-env` 指纹、失败 `panic`。
- `config`：`js2rust.toml` v4（`[corpus]/[host]/[gates]/[bundle]`），未知键报错。
- `scan`：oxc 解析语料，抽取调用点（名字/实参个数/是否 `await`）、内联 GraphQL/SQL 站点、
  import、JSDoc 债务。
- `gate`：G1 宿主契约、G3 SQL（拼串）、G4 类型债务基线（G2 在 M1，报告里打 `[PEND]`）。
- `manifest`：每文件一行的契约面清单（`\u{1e}` 分隔，头行带配置与引擎指纹）。
- `sha256`：复用 `js2rust-bridge` 的实现，全家只有一份。

不执行任何 JS，也不生成 Rust 源码（0.5.x 的翻译器已废弃）。