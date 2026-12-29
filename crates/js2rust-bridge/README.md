# js2rust-bridge

运行期。把生成期产出的 `.jshb` 字节码容器装进同一个 rquickjs 引擎。

- `bundle`：`.jshb` 读写（`write` / `Bundle::parse` / `find` / `verify_engine`），纯 Rust 可单测。
- `engine`：引擎指纹 —— 字节码与编译它的引擎之间的唯一凭证。
- `contract`：宿主契约类型与装配期检查（容器条目存在、名字不重）。
- `sha256`：全家唯一实现。

`install!` / `call()` 接 `rquickjs` 在 M1，见仓库 `docs/BYTECODE.md`。