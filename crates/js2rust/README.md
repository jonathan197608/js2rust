# js2rust

生成期工具。`build.rs` 一句话 `js2rust::build::emit()`（或 `emit_with(|o| ...)` 指定配置）
即把四道门、清单与字节码容器接进构建；门禁不合就 `panic`，CI 编译期就能拦住。

- `build`：根目录推导、目录级 `rerun-if-changed`、构建期门禁、写前比对、
  `cargo:rustc-env` 指纹、产物自读校验。
- `config`：`js2rust.toml` v4（`[corpus]/[alias]/[host]/[gates]/[sql]/[graphql]/[typing]/[bundle]`），
  未知键报错，别名撞名/撞真名在加载期就判死。
- `scan`：oxc 解析语料，抽取调用点（名字 / 实参个数 / 是否 `await`）、内联 GraphQL 与 SQL 站点、
  `import` 表、JSDoc 债务；源码只读一遍，门禁与出货共用同一份。
- `gate`：G1 宿主契约、G2 内联 GraphQL 对照 schema、G3 SQL 拼串、G4 类型债务基线。
- `graphql`：schema 解析与字段存在性校验（G2 用）。
- `dts`：从 JSDoc 与扫描结果产出 `.d.ts`，给前端/编辑器用。
- `bundle`：把语料编译成 QuickJS 字节码并打包 `.jshb`（只编译不执行），写完立即自校验。
- `manifest`：每文件一行的契约面清单（`\u{1e}` 分隔，头行带配置与引擎指纹）。
- `sha256`：复用 `js2rust-bridge` 的实现，全家只有一份。

不执行任何 JS，也不生成 Rust 源码（0.5.x 的翻译器已废弃）。
