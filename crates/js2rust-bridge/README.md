# js2rust-bridge

运行期。把生成期产出的 `.jshb` 字节码容器装进宿主**自己**的 rquickjs 引擎，按脚本名调导出——
不换引擎、不做全量转译，业务 JS 一行不改。

```rust,ignore
// 一句话启动：挂容器 → 建上下文 → 注册宿主函数（顺序由本函数固定）
let (registry, ctx) = js2rust_bridge::install_with(&runtime, BUNDLE, register_hosts)?;
let out: String = registry.call(&ctx, "routes/118.js", "route", (payload,))?;
```

- `registry`：`install()` / `install_with()` + `call()`（同步 `Runtime`），`install_async()` /
  `call_async()`（`AsyncRuntime`，宿主函数里有 `Async(f)` 时只能走这条）；
  `Registry::parse` 可离线解析容器，`Registry::exports(script)` 取容器里登记的导出名。
- **单次调用有墙钟预算**（默认 300 秒，`with_timeout(..)` 改，`None` 关）：跑过就中断，
  报 `CallError::Timeout`（独立分支，不是 `Js`）。只掐得动 JS 字节码，宿主函数卡住救不了。
- 异步登记用 `define_async` / `refill_async`：编译走 `spawn_blocking`，不占 async worker
  （默认 feature `tokio`；关掉后只剩同步入口）。没有 tokio 运行期时不 panic，退回当前线程编译。
- **动态脚本三条口径**：身份＝内容哈希（`define_hashed` 给 `dyn/<sha256 前16位>.js`）；
  字节码与源码同生命周期（来源回 `None` 即整体失效，不救活）；**运行期独占**——同名再登记
  （含并发抢名）报 `DefineError::AlreadyRegistered`，不静默当成功。
- 预算只覆盖「JS 字节码正在执行」的时间：同步 `await` 不会挂（`CallError::Pending`），
  异步 `await` 一个永不 resolve 的 promise 属「宿主在等」，靠调用方超时兜。
- **模块体的颗粒是上下文**（`Module::import` 走上下文的模块表）：同一上下文里只求值一次，
  后续调用只剩函数调用本身（105 KB 字节码 0.002 ms/次）；换上下文就重新求值。
  生产形状是「运行期常驻 + 每请求新建上下文」，实测整链 0.58 ms/次（arm64）。
- `install_with` 的顺序不能调换：`set_loader` 必须在建 `Context` **之前**（`Runtime` 被
  `Context` 借住后再挂 loader 会 `RefCell already borrowed`），宿主函数必须赶在任何模块求值之前。
- `bundle`：`.jshb` 读写与自校验（`write` / `Bundle::parse` / `verify_digests` / `verify_engine`），
  纯 Rust、无引擎依赖，可单测。
- `engine`：引擎指纹——实测探针字节码的 sha256，字节码与编译它的引擎之间的唯一凭证。
- `contract`：装配期检查（容器脚本不空/不重、别名表无空名/重名/指向缺失、宿主注册错误的类型）。
- `compile`：源码 / 模块图 → 字节码，只编译**不执行**（生成期与指纹探针共用）。
- `sha256`：全家唯一实现，生成期直接复用。

**同步与异步不能混搭**：同步 `Runtime` 上 JS 真调到 `Async(f)`，rquickjs 会把内部 panic
变成 JS 异常，只在 JS 侧可见——所以宿主在接线阶段就要定下走哪条路。

更多见仓库 `docs/BYTECODE.md`。
