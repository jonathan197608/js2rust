//! 消费方 build.rs 的**唯一**一行：门禁 + 清单 + 容器全在 `emit()` 里。
//!
//! 配置文件放在 crate 根（`js2rust.toml`），语料在 `tests/fixtures/`（脱敏样例）。

fn main() {
    js2rust::build::emit_with(|options| options.config("js2rust.toml"));
}
