# 内嵌 QuickJS 字节码：能做什么、绑了什么、别指望什么

## 结论先行

- **不换引擎**。宿主项目已在 rquickjs 上跑了多年，语义稳定性是资产；本仓库只加
  「编译期检查」与「按名字取字节码」两件事，引擎仍是同一个。
- **字节码不是代码保护**。QuickJS 字节码可被反编译回近似源码；`strip_source` 只是
  不让 `Function.prototype.toString()` 直接把源码吐出来，不是加密。
- **字节码与引擎强绑定**。`BC_VERSION`、`CONFIG_BIGNUM`、`CONFIG_SHORT_OPCODES`
  任一不同，同一份源码编出的 `.qbc` 就可能读不了。所以容器头里必须有引擎指纹，
  运行期先比指纹再读。

## 已经实测确认的四件事

### 1. 编译字节码**不需要执行任何 JS**（实测，推翻原假设）

`Module::write` 的 impl 挂在 `impl<'js, Evaluated> Module<'js, Evaluated>` 上——这里的
`Evaluated` 只是**泛型参数名**，遮蔽了同名 marker 类型，所以**未求值的模块也能直接
`write()`**。`js2rust-bridge` 的 `compile::compile_sources` 就是这么做的：

```text
Runtime::new() → 装内存源码表 Loader/Resolver → 逐模块 Module::declare → Module::write(WriteOptions)
```

生成期不执行任何顶层代码，因此**不需要 stub 宿主**，原设计里「为编译期执行造假宿主」
那一套整体不需要了。代价是必须在**同一个 Runtime 内整批编译**（见第 3 条）。

### 2. 引擎指纹是**实测**的，不是声明式的

`js2rust_bridge::engine_fingerprint()`：

```text
sha256( "js2rust-engine/1|" + 探针字节码(CANARY_SOURCE 编出的 .qbc) )
```

探针源码固定（`BigInt` / `Float64Array` / 模板串 / `Atomics` 类开关的用法都覆盖到），
一次 `OnceLock` 缓存。它把「rquickjs 版本 + CONFIG_BIGNUM + SHORT_OPCODES + BC_VERSION +
目标平台」全部折进 32 字节，换任何一项，两侧指纹立刻不等。

- 生成期：写进容器头 `engine_fp`，并 `cargo:rustc-env=JS2RUST_ENGINE_FP=…`
- 运行期：`Registry::install` 第一件事比对，不等就返回 `InstallError::Bundle`，**不是
  等到某个脚本报 bad bytecode**

### 3. 带 `import` 的模块，**单文件编译不可行**

QuickJS 在**编译阶段**就解析 `import`：`Module::declare` 遇到 `import { x } from "./util.js"`
会直接报 `could not load module 'js/util.js'`。对策：同一个 Runtime 里装一个**内存源码表
`Resolver`/`Loader`**，把本次扫描到的所有单元一次性喂进去，整批 `declare` → 整批 `write`。
所以「语料里被 import 的 lib」必须一起进容器——否则生成期第一步就过不去。

### 4. `.qbc` 只存 `OUT_DIR`

绝不入库、不进发布包、不跨平台共享。换平台就从源码重编（编一次约等于解析一次，
比运行期每次解析便宜得多）。

## `WriteOptions` 取舍

| 选项 | 取值 | 理由 |
|------|------|------|
| `endianness` | Little | 与容器一致，跨端序不假装兼容 |
| `allow_shared_array_buffer` | false | 不暴露跨线程共享缓冲，减小攻击面 |
| `object_reference` | false | 不引外部对象引用表，容器可自洽 |
| `strip_source` | true | 去源码文本，避免 `toString()` 直接拿到源码 |
| `strip_debug` | **false** | 保留行号：线上报错要能指到 JS 行，比省几百 KB 值钱 |

代价（实测口径）：源码 180 KB → 字节码约 801 KB（≈4.4 倍），加载 675 ms → 139 ms。
体积换启动时间，对「每次请求新建 Runtime」这种用法尤其值。

## 容器 `.jshb` 格式

```text
magic      [u8;4]  = "JSRB"
fmt        u16     = 1
flags      u16     bit0 strip_source / bit1 strip_debug
engine_fp  [u8;32] 编译这批字节码的引擎指纹
count      u32
条目 × count {
  name_len u32, name          # 相对语料根、带 .js，call() 用它
  qbc_len  u32, qbc           # QuickJS 字节码
  sha256   [u8;32]            # 该条 qbc 的摘要
  export_n u32, export × { len u32, bytes }   # 生成期留空，运行期取命名空间真实键
}
```

实现：`js2rust::bundle`（生成期写）、`js2rust_bridge::bundle`（运行期解析，纯 Rust，
无引擎依赖，可单测）。两侧同一条 `sha256` 实现。

导出表留空是刻意的：模块命名空间在 `Module::load` 之后才可枚举，运行期拿真实键填，
生成期不猜。猜错的导出表只会在 `call()` 时变成假阴性。

## 运行期怎么读

```rust
// 一行 inject：把容器与摘要带进编译单元
js2rust_bridge_macro::bridge!();     // JS2RUST_BUNDLE / _SHA256 / _ENGINE_FP / _MANIFEST…

// 装：校验 magic/fmt/指纹 → 逐条 Module::load(unsafe) → 建 name → Module 表
let registry = js2rust_bridge::install(&runtime, JS2RUST_BUNDLE)?;

// 调：按名字取模块 → eval → 取导出 → Function::call → 若是 Promise 就驱动 job 队列到完成
let out: i64 = registry.call(&ctx, "routes/hello.js", "main", (3,))?;
```

错误分两类，别混：

| 变体 | 含义 | 该在哪发现 |
|------|------|-----------|
| `InstallError::Bundle` / `CallError::Bundle` | 容器坏了、指纹不符 | 启动期，装配错误 |
| `CallError::MissingScript` / `MissingExport` | 名字写错 | 启动期/开发期，装配错误（`MissingExport` 会带上该模块真实导出列表） |
| `CallError::Js` | 脚本执行失败 | 业务期，带 JS 侧错误文本 |
| `CallError::Pending` | Promise 没跑完（job 队列耗尽仍是 `WouldBlock`） | 业务期，通常是宿主函数返回了不会落地的 Promise |

## 异步运行期（`AsyncRuntime` + 异步宿主函数）

业务宿主常见形态是**每请求一个 `AsyncRuntime`**、宿主函数都是
`Function::new(ctx, Async(|q: String| async move { gql(&cx, q).await }))`。这条路走同步
`call()` 会立刻卡在 `WouldBlock`，所以 bridge 给了同名同构的异步版本：

```rust
let runtime = AsyncRuntime::new()?;
let registry = js2rust_bridge::install_async(&runtime, JS2RUST_BUNDLE).await?;
let ctx = AsyncContext::full(&runtime).await?;

let out: Route = ctx
    .async_with(async |ctx| registry.call_async(&ctx, "routes/a.js", "main", (arg,)).await)
    .await?;
```

三条实测结论（`crates/js2rust-consumer-smoke/tests/async_runtime.rs` 就是这两条的活文档）：

1. **`install_async` 只是 `set_loader` 变成 async**，容器解析、指纹校验、`Module::load`
   全部不变——同一份 `.jshb` 同步/异步两种运行期都能装。
2. **`call_async` = `instantiate` + `Promise::into_future`**：命名空间在 `Module::eval`
   之后立刻可用（活绑定），所以先拿 namespace、再 await 模块体 promise，导出读到的
   一定是最新绑定。模块体的 `await` 与导出函数的 `await` 都在同一个 future 里跑完。
3. **两条路不能混搭**：只要有一个宿主函数是 `Async(...)`，就**必须**上 `AsyncRuntime`。
   在同步 `Runtime` 上，这种函数建得出来、不报错，但 JS 真调到它时 rquickjs 内部 panic
   （`tried to use async function in non async runtime`）；这个 panic 被 FFI 边界吞掉、
   转成 JS 异常，宿主侧只看到 `CallError::Js("JS 异常（无 exception 对象）")`——
   别指望用 `Pending` 区分这种配置错误。

同步 `call()` 仍然保留（M1 的接线默认路径）：它是给「宿主函数全是同步」的项目用的，
那种项目里 `Pending` 反而是一个有用的信号（真出现了说明有宿主 Promise 没落地）。

## 别指望什么

- 别指望「字节码 = 不可读」：`strip_source` 只挡 `toString()`。
- 别指望跨平台共享 `.jshb`：端序、指针宽度、引擎开关都会变。
- 别指望「装了容器就等于装了宿主函数」：宿主函数是消费方自己的责任，`install()` 不注册
  任何业务全局；漏注册的后果是运行期 `ReferenceError`（一次就能看出来），不是静默 `null`。
- 别指望 `call()` 帮你做类型投影：参数走 `IntoArgs`、返回走 `FromJs`，类型错了就是
  运行期错误，不在编译期。宿主函数签名请照 `OUT_DIR/js2rust.d.ts` 写（0.20.3 起）。
