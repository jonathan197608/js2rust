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
fmt        u16     = 2（可读 fmt 1；fmt 1 没有别名表）
flags      u16     bit0 strip_source / bit1 strip_debug
engine_fp  [u8;32] 编译这批字节码的引擎指纹
alias_n    u32     [alias_x] { len u32, 裸名; len u32, 条目名 }   # 按裸名排序
count      u32
条目 × count {
  name_len u32, name          # 相对语料根、带 .js，call() 用它
  qbc_len  u32, qbc           # QuickJS 字节码
  sha256   [u8;32]            # 该条 qbc 的摘要（运行期逐条校验）
  export_n u32, export × { len u32, bytes }   # 生成期留空，运行期取命名空间真实键
}
```

条目名必须唯一：`Bundle::parse` 遇到两条同名条目直接报 `BundleError::DuplicateName`。
不这么做的话，装载表（`名字 → 字节码` 的 `HashMap`）会让后一条**静默盖掉**前一条，
而导出表来自扫描结果，两份名单还会互相打架 —— 线上表现是「某条路径跑的是另一份代码」，
最难查的那类。生成期 `js2rust::bundle::build` 在编译前也查一遍重名，报错指到
`[corpus]` 的 glob 是否重叠。

实现：`js2rust::bundle`（生成期写）、`js2rust_bridge::bundle`（运行期解析，纯 Rust，
无引擎依赖，可单测）。两侧同一条 `sha256` 实现。生成期写完会**用运行期的读法自读一遍**
（解析 + 逐条摘要 + 条目数），写/读格式漂移在构建期就暴露。

`install()` 的装配期自校验顺序：magic/fmt → 引擎指纹 → **逐条 `sha256`** → 条目名唯一 →
别名表（非空/不重/指向真实条目）。每一条都是「早失败比晚失败便宜」的那种：
容器是 `include_bytes!` 编进二进制的，坏了通常是半截写入或产物被替换，
让 QuickJS 去读坏字节码的行为是未定义的。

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
| `CallError::NotCallable` | 导出在，但不是函数（导出的是常量/对象） | 开发期，装配错误 |
| `CallError::Js` | 脚本执行失败 | 业务期，带 JS 侧错误文本（`throw "字符串"` 也保留原文） |
| `CallError::Pending` | Promise 没跑完（job 队列耗尽仍是 `WouldBlock`） | 业务期：宿主函数是 `Async(f)` 时说明该走 `install_async` + `call_async` |

### 模块体的颗粒是上下文（实测）

`call()` 不再 `Module::load(bytes)` + `eval`，而是 `Module::import(ctx, 脚本名)`：
模块**按名字进上下文（`Context`）的模块表**，同一上下文里第二次调用直接命中，连解码都省了。
所以模块级的 `let n = 0` **跨调用保留**（`module_state_is_per_context` 测试钉住：同一上下文两次
`bump()` 返回 1、2）。

颗粒是**上下文**，不是运行期：在同一个运行期上再建一个 `Context`，模块体重新求值、模块级状态
从 0 开始（同一条测试钉住）。这一条决定了业务侧的安全形状——

- **安全**：运行期常驻 + 每请求新建上下文（状态不串请求）；
- **不安全**：共用上下文（模块级状态、请求级 `task_local` 都会串）。

旧宿主（`znpt_graphql/graph/run.rs`）是每请求 `AsyncRuntime` + `AsyncContext` + 求值，语义与本库
「每请求新建上下文」完全一致，只是每次要多付一遍建运行期的钱（见下表）。

这条改动顺带修了一个隐性缺陷：`Module::load` 出来的模块**没有名字**，顶层脚本里
`import "../js/util.js"` 这类相对路径缺少 base，规范化靠运气；`Module::import` 传的是
容器里的真名，解析基准就是脚本自己。

实测（`cargo run --release -p js2rust-bridge --example load_cost`，Windows / rustc 1.97.1）：

| 走法 | 合成脚本 9 KB 源码（≈120 个 helper） | 真语料 `func/create_workbench531.js`（105 KB 字节码） |
|------|--------------------------------------|------------------------------------|
| 每次新建运行期（含 `install` + 求值） | 0.393 ms | 10.046 ms |
| 新上下文·第一次（加载 + 求值） | 0.071 ms | 0.671 ms |
| 共享上下文·后续（走模块表） | 0.012 ms | 0.002 ms |
| 旧实现（每调 `load` + `eval`） | 0.139 ms | 0.349 ms |

结论：**加载/求值成本从「每调用一次」降到「每上下文一次」**，真语料规模下旧实现
0.349 ms → 0.002 ms（约 170×）。要点是：生产形状里每次请求仍是**新上下文**，所以这 0.002 ms
不是每请求省下来的；每请求省下来的是「解码 + 求值」那一份（上表第二行 0.671 ms 里属于解码求值的
部分），剩下的是 `Runtime::new` / `Context::full` 的固定开销。

arm64（macOS / rustc 1.99.1）上按生产形状量的真语料整链（433 条容器）：

| 形状 | `func/create_workbench531.js`（105 KB） | `routes/118.js` |
|------|----------------------------------------|-----------------|
| 每请求新运行期 + `install` + 新上下文 + 加载求值 | 0.643 ms | 0.553 ms |
| 运行期常驻 + 每请求新上下文 + 加载求值 | 0.579 ms | 0.481 ms |
| 共享上下文·后续命中（仅作对照，生产不用） | 0.0008 ms | 0.0009 ms |

运行期常驻只省 ~10%：真正的固定开销在 `Context::full`（建全量内建对象）。要再往下压只能靠
「共用上下文」，而那条路状态会串请求，不值得换。

需要跨调用共享的状态仍然建议放宿主侧（Rust 里）：模块级变量只在**同一个上下文**里
共享，而上下文的生命周期是宿主说了算的。

同一量尺在 macOS（arm64 / rustc 1.99.1）上量到的真语料同一条脚本：每次新建运行期 9.440 ms、
共享首次 0.384 ms、后续 0.001 ms、旧实现 0.232 ms。两平台的**引擎指纹完全一致**
（`974c15e4…`）——QuickJS 字节码与 CPU 架构无关，容器可以跨机复用，但换 QuickJS 版本就得重编。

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
2. **`call_async` = `Module::import` + `Promise::into_future`**：import 的 promise 解析出
   来的就是命名空间（活绑定），await 到它就能拿到最新导出。模块体的 `await` 与导出函数的
   `await` 都在同一个 future 里跑完；同名模块在**同一上下文**只求值一次。
3. **两条路不能混搭**：只要有一个宿主函数是 `Async(...)`，就**必须**上 `AsyncRuntime`。
   在同步 `Runtime` 上，这种函数建得出来、不报错，但 JS 真调到它时 rquickjs 内部 panic
   （`tried to use async function in non async runtime`）；这个 panic 被 FFI 边界吞掉、
   转成 JS 异常，宿主侧只看到 `CallError::Js("JS 异常")`（无 exception 对象、无原文）——
   别指望用 `Pending` 区分这种配置错误。另注：错误路径**不要**再进 JS（例如用
   `JSON.stringify` 展开抛出值），rquickjs 会把暂存的 panic 在下次进 JS 时 `resume_unwind`，
   于是一条可读错误变成进程级 panic。

同步 `call()` 仍然保留（默认路径）：它是给「宿主函数全是同步」的项目用的，
那种项目里 `Pending` 反而是一个有用的信号（真出现了说明有宿主 Promise 没落地）。

## 别指望什么

- 别指望「字节码 = 不可读」：`strip_source` 只挡 `toString()`。
- 别指望跨平台共享 `.jshb`：端序、指针宽度、引擎开关都会变。
- 别指望「装了容器就等于装了宿主函数」：宿主函数是消费方自己的责任，`install()` 不注册
  任何业务全局；漏注册的后果是运行期 `ReferenceError`（一次就能看出来），不是静默 `null`。
- 别指望 `call()` 帮你做类型投影：参数走 `IntoArgs`、返回走 `FromJs`，类型错了就是
  运行期错误，不在编译期。宿主函数签名请照 `OUT_DIR/js2rust.d.ts` 写（0.20.3 起）。

## 动态脚本：同一份容器里再加一条来源

静态语料走「编译期编字节码」，动态脚本（仓库里存着、运行时才登记）走**同一条执行腿**：
登记时编一次，之后每次调用都只 `JS_ReadObject`。理由与实测见方案 §十二——模块表按
**上下文**算，每调用一个新上下文时编译成本每请求都要付一次，字节码才值钱。

```rust,ignore
let dynamic = js2rust_bridge::Dynamic::new();
let registry = js2rust_bridge::Registry::parse_with_dynamic(JS2RUST_BUNDLE, dynamic.clone())?;
registry.install(&runtime);              // 装载器从此同时认容器条目与动态条目

dynamic.define(&registry, "dyn/a.js", source)?;      // 登记（编译一次，一次性）
let name = dynamic.define_hashed(&registry, source)?; // 名字取内容哈希（推荐）
let out: i64 = ctx.with(|ctx| registry.call(&ctx, &name, "route", ()))?;
```

### 三条存储口径（业务表与库侧同一套）

1. **表按内容哈希存**。动态脚本的**身份就是内容哈希**：`define_hashed` 把名字算成
   `dyn/<sha256 前 16 位>.js`。改一个字就是另一个脚本（另一个名字），内容不变就是同一个
   脚本——所以「同名不同源」在哈希命名下不存在，表里一行 = 一份源码 + 它编出来的字节码。
2. **字节码连源码一起过期**。库侧只存字节码、不存源码、也不延长源码的寿命；业务表里那份
   什么时候过期，`set_source_provider` 就该什么时候回 `None`（回 `None` = 这个脚本已整体
   失效 → 调用得到 `MissingScript`，而不是把死脚本救活）。
3. **独占，不允许重新登记**。同名再登记——不管源码是否相同、是否并发——一律
   `DefineError::AlreadyRegistered`；并发抢同一个名字只有一个成功，后到的报同一个错。
   业务侧拿到它当「别人已经装好了」处理即可，不要重写一遍。

四条硬约束，都在代码里钉着（测试同名）：

1. **动态只能 import 静态语料**。登记用一次性运行期 + 只装静态容器的装载器，所以
   `import "UtilPub"`（`[alias]` 裸名）能解析，而动态之间互相 import 在**登记阶段**就失败；
2. **登记即校验**：语法错、import 解析不到，当场 `DefineError::Compile`，不留到线上；
3. **名字是精确查表的虚拟模块名**（哈希命名是默认姿态 `dyn/<hash>.js`）。不落磁盘、
   不装 `FileLoader`，重启后由业务重新登记即可；名字与调用名必须逐字一致，前缀只是约定；
4. **三道门都限流**：条数（默认 256）、单条源码（512 KiB）、整表字节码总预算（16 MiB）。
   `strip_source = false` 会连源码一起存，只按条数限流等于不限——256 × 512 KiB 是 128 MiB。
   超预算按登记顺序淘汰最旧的；单条字节码本身超预算直接 `DefineError::Budget`。

与静态条目**撞名会被拒**（`DefineError::NameTaken`）：装载器永远优先静态容器，动态那份
存进去也取不到，与其静默失效不如当场报错。

### 淘汰之后怎么回来：挂一个源码来源，自愈沉在库里

淘汰是按条数/总字节被动发生的，调用方无从预知，所以「淘汰 → 同名再调 → `MissingScript`」
不该变成每个调用点都要写一遍 `catch → define → 重试`。把源码来源挂上即可：

```rust,ignore
dynamic.set_source_provider(|name| db.load_script_source(name)); // Option<String>
let out: i64 = ctx.with(|ctx| registry.call(&ctx, "dyn/a.js", "route", ()))?; // 一次调用
```

装载器在 miss 时先问一次来源、补编一次，再重试；只试一次不循环（来源说没有就是没有）。
补编走与 `define` 完全相同的校验，所以自愈不会绕开任何门：

| 情况 | 结果 |
| --- | --- |
| 表里已经有 | 不闻不问，直接执行 |
| 静态容器条目 | 永远不碰来源 |
| 来源回 `None`（已与源码一起过期） | `CallError::MissingScript`，不救活 |
| 自愈撞上别人也在补编同名 | 按「已就位」处理，不报 `AlreadyRegistered` |
| 来源给了源码、编得过 | 补上并执行（业务侧看不到错误） |
| 来源给 `None` | `CallError::MissingScript(name)`（拼错的名字不会被吞掉） |
| 来源给了源码、编不过 | `CallError::Refill { name, error }`（当配置/代码问题告警，不要重试） |

注意 `Refill` 是**独立分支**，不并进 `CallError::Js`：那是「脚本本身坏了」，不是运行时异常。

## 失控脚本：单次调用的墙钟预算（默认 300 秒）

QuickJS 有一道中断回调，本库把它当**墙钟预算**用：`install` 时挂上中断处理器，`call` /
`call` / `call_async` / `eval` / `eval_async` / `namespace_async` 进门时写一个截止时刻，跑过就中断——
**所有公开的求值/调用入口都带预算**（`namespace_async` 是唯一一条只求值的异步入口，漏了它就成了掐不断的口子）。

```rust,ignore
let registry = Registry::parse(JS2RUST_BUNDLE)?.with_timeout(Some(Duration::from_secs(300))); // 默认就是 300 秒
let registry = registry.with_timeout(None);                                                   // 关掉
```

跑到预算外，结果是 `CallError::Timeout { script, function, limit }` —— **独立分支**，不并进
`CallError::Js`：它不是脚本抛的异常，而是宿主主动掐断的，调用方该告警而不是重试。

四条边界，必须知道：

1. **只掐得动 JS 字节码**。宿主函数是 Rust 写的，中断处理器进不去；某个宿主函数自己卡住
   （同步 IO、死锁），预算救不了 —— 那要靠宿主自己的超时。
2. **预算按线程算，不按 `Registry` 算**。`Registry` 是跨线程共享的，把截止时刻放在它身上，
   两个并发请求会互相改写对方的预算。运行期与中断处理器在同一条线程上，所以用
   `thread_local` —— 这同时保证了「每请求一个新运行期」的形状下互不干扰。
   两处补丁让这条在真实调用形态下站得住：
   - **异步路径每次 poll 之前重挂**（`arm_on_poll`）。一个 `async` 调用会跨多次 poll，
     tokio 多线程运行期可能在两次 poll 之间把任务搬到另一条 worker 上，搬过去的线程上
     截止时刻是 `0`，处理器就永远不响 —— 死循环会挂到进程重启。所以每 poll 前重写一遍。
   - **嵌套调用的预算只能更紧**。宿主函数里再调一次 `call` 时，内层的截止时刻取
     `min(内层自己的, 外层剩下的)`，内层收工时还原外层（不是清成 `0`）——否则内层跑完，
     外层剩下的死循环就没预算了。
3. **中断之后这个运行期不再可信**（模块可能停在半求值）。生产形状是每请求一个新运行期，
   丢掉即可；共用运行期的宿主必须自己丢弃它，别继续拿它跑别的请求。
4. **`some(0)` 等同关闭**（`with_timeout` 会把它折成 `None`）。
5. **JS 吞不掉预算**。实测 `try { while(true){} } catch(e){}`、`finally { return 7 }`、
   catch 里接着死循环三种写法，都在预算到点时返回 `Timeout` —— QuickJS 的中断异常不可被
   JS 捕获。回归在 `tests/timeout.rs::js_cannot_swallow_the_interrupt`。
6. **预算只覆盖「JS 字节码正在执行」的时间**。`await` 一个永远不 resolve 的 promise 时，
   没有 JS 在执行、也没有任何唤醒，中断处理器无从触发 —— 那是「宿主在等」，和宿主函数
   自己卡住同类，得靠调用方自己的超时（连接级/请求级）。同步路径不受影响：`promise.finish()`
   当场返回 `CallError::Pending`，不会挂。

## 异步登记：编译不占 async worker

编译一份动态脚本要新建一个 QuickJS 运行期（几十微秒起步，语料大的更久）。在 `async` 上下文里
直接编，等于把一个 tokio worker 占住 —— 同线程上的其它请求陪着等。所以异步入口把编译挪到
阻塞线程池：

```rust,ignore
dynamic.define_async(&registry, "dyn/a.js", source).await?;   // 编译在 spawn_blocking 里
dynamic.define_hashed_async(&registry, source).await?;
let out: i64 = ctx.async_with(async |ctx| registry.call_async(&ctx, "dyn/a.js", "route", ()).await).await?;
```

`call_async` 里的**自愈补编**也走这条路（`ensure_registered_async` → `refill_async`），
所以淘汰后的一次异步调用同样不会卡住 worker。

| 入口 | 适用 | 编译在哪 |
| --- | --- | --- |
| `define` / `refill` / `define_hashed` | 同步上下文 | 当前线程（本来就该阻塞） |
| `define_async` / `refill_async` / `define_hashed_async` | `async` 上下文 | `spawn_blocking` 的线程（没有 tokio 运行期时退回当前线程） |
| `call_async` 内部的补编 | 同上 | 同上 |

### `block_on` 里能不能 `spawn_blocking`

异步入口先用 `Handle::try_current()` 问一句「有没有 tokio 运行期」：有就把编译交给阻塞池，
**没有就在当前线程编**（语义不变，只是这一下阻塞当前线程）。四种驱动方式实测：

| 驱动方式 | `spawn_blocking` | 库内行为 |
| --- | --- | --- |
| `tokio::runtime::Runtime::block_on`（多线程） | 可用 | 阻塞池 |
| `Runtime::block_on`（current_thread，只开 `rt`、不 `enable_*`） | 可用（运行期自带阻塞池） | 阻塞池 |
| `futures::executor::block_on` + `Handle::enter()` | 可用 | 阻塞池 |
| `futures::executor::block_on`（**没有** tokio 运行期） | **panic**（`there is no reactor running…`） | 退回当前线程 |

最后一行就是要有兜底的全部理由：`futures::executor::block_on` 是个正当的驱动方式（测试、
非 tokio 宿主），不该因为库内部的线程调度选择而炸。回归钉在
`tests/async_define.rs::block_on_without_tokio_runtime_does_not_panic`。

`spawn_blocking` 属于 tokio 的阻塞池，所以这条优化挂在 `js2rust-bridge` 的默认 feature
`tokio` 上。不要 tokio 的宿主可以 `default-features = false`，那几条异步入口就不存在
（同步入口照旧，`call_async` 的补编退回在当前线程上编）。

两道门的口径完全一致：`precheck`（单条体积 / 同名已登记 / 撞静态条目）与 `insert`（总预算 /
并发独占 / FIFO 淘汰）被同步与异步两条路共用，不存在「换了线程就少查一道」。
