# js2rust-bridge-macro

proc-macro。`bridge!()` 把 build.rs 写进 `OUT_DIR` 的清单与字节码容器
`include_str!` / `include_bytes!` 进消费方 crate，并按导出表生成调用包装：

```rust,ignore
js2rust_bridge_macro::bridge!(host = crate::js::register_hosts);

// 得到五个常量：
// JS2RUST_MANIFEST        &str   契约面清单
// JS2RUST_MANIFEST_SHA256 &str   清单摘要（启动日志自证装的是哪一版）
// JS2RUST_BUNDLE          &[u8]  .jshb 容器
// JS2RUST_BUNDLE_SHA256   &str   容器摘要
// JS2RUST_ENGINE_FP       &str   生成期写进容器头的引擎指纹

// 以及（给了 host = … 时）一句话启动：挂容器 → 建上下文 → 注册宿主函数
let (registry, ctx) = boot(&rt)?;

// 以及 exports 模块：一脚本一结构、一导出一方法（名字拼错在编译期就报）
let route = exports::routes_118_js::new(&registry);
let out: R = route.r#route(&ctx, (payload,))?;
```

结构名由**生成期**算好写进导出表（`脚本名<TAB>结构名<TAB>导出名…`），宏只照拼，
所以两边不会各有一套清洗规则：ASCII 字母数字保留、其余连续一串折成一个 `_`
（`routes/118.js` → `routes_118_js`），路径里带非 ASCII 字符时再追加一段 4 位摘要
（`routes/63开始测试.js` → `routes_63_js_5c9b` 这类，中文名不靠撞号区分），数字开头补 `S`。

`host = <路径>` 指向宿主的 `fn(&Ctx<'_>) -> Result<(), rquickjs::Error>`：宏知道**有哪几个**
宿主函数（清单里的名字/参数个数），但**不知道它们的实现**（闭包、是否 `Async`、捕获的状态
都在宿主手里），所以宏只负责调用时机与顺序，实现交给宿主那一个函数。

三个使用前提：

1. `bridge!()` 只能放在**模块层**（不能写在函数里）；
2. 必须先跑过 `build.rs` 的 `js2rust::build::emit()` —— 常量与导出表都指向 `OUT_DIR` 里的产物；
3. 用 `host = …` 或 `exports::*` 时，消费方要自己依赖 `rquickjs` 与 `js2rust-bridge`
   （展开的代码用这两个 crate 的真名）。

依赖方向单向：本 crate 不依赖 `js2rust`，`js2rust` 也不依赖本 crate，
两边只共享清单与 `.jshb` 这两个文件格式。
