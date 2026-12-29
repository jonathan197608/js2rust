# js2rust-bridge-macro

proc-macro。`bridge!()` 把 build.rs 写进 `OUT_DIR` 的清单与字节码容器
`include_str!` / `include_bytes!` 进消费方 crate：

```rust,ignore
js2rust_bridge_macro::bridge!();
// 得到 JS2RUST_MANIFEST / JS2RUST_MANIFEST_SHA256 / JS2RUST_BUNDLE
```

依赖方向单向：本 crate 不依赖 `js2rust`，`js2rust` 也不依赖本 crate，
两边只共享清单与 `.jshb` 这两个文件格式。