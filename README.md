---
AIGC:
  ContentProducer: '001191110102MAD55U9H0F10002'
  ContentPropagator: '001191110102MAD55U9H0F10002'
  Label: '1'
  ProduceID: '268dcbef-ab3f-4dff-8dd7-a674d86b33af'
  PropagateID: '268dcbef-ab3f-4dff-8dd7-a674d86b33af'
  ReservedCode1: '82577e1d-5b5f-49e3-8d10-1b6957f8ed3d'
  ReservedCode2: '82577e1d-5b5f-49e3-8d10-1b6957f8ed3d'
---

# js2rust — 0.21（当前 0.21.0）

> **与 0.5.x 语义断裂。** 0.5.x 是「把 JS 全量翻译成 Rust」的翻译器，全部版本已 yank；
> 0.20 起只做两件事：**编译期静态检查** + **运行期内嵌 QuickJS 字节码**。
> 旧配置（`schema = "v3"`）直接报错并指向 [`docs/legacy/`](docs/legacy/README.md)。

## 它解决什么问题

宿主项目里，JS 是「调用 Rust 宿主函数的编排层」：`gql()` 组查询、`redis()` 取缓存、
`load() / save()` 读写、`debug()` 打日志。这类代码翻译成 Rust 收益低（业务逻辑本来就写在
Rust 宿主里）、风险高（语义细节要一一对齐，换引擎会把跑了两年的稳定性清零）。

真正值钱的三件事全在**编译期**，不需要换引擎：

| 门 | 查什么 | 不查的代价 |
|----|--------|-----------|
| **G1 宿主契约** | 名字存在 / 参数个数 / `async` 是否 `await`。先摘掉**本地绑定**（`import` 的本地名、本文件顶层 `function`/`const`/`class`）与**引擎内置全局**（`parseInt`/`String`/`Number`…），只把真正没来处的名字算「未声明」 | 运行期静默返回 `null`，最难查的一类 bug |
| **G2 GraphQL** | 内联串对 `schema.graphql`：字段在不在、必填参数有没有漏、叶子/复合的选择集对不对、枚举值对不对、变量有没有声明 | 字段写错只表现为「返回空」 |
| **G3 SQL** | 这条 SQL 是不是拼出来的 | JS 侧执行 SQL 只有 `rows(sql)` 一条通道（无参数位），拼串就是注入面；静态 SQL 交给宿主 `sqlx::query!` 封装后由 sqlx 编译期校验 |
| **G4 类型债务** | JSDoc 里 `any` 槽只许降不许升 | 清零不现实，但「基线 + 只许降」能长期执行 |

## 四个包

| crate | 角色 | 一句话 |
|-------|------|--------|
| `js2rust` | 生成期 | 扫语料、跑五道门、出清单；`build.rs` 里写 `js2rust::build::emit();` |
| `js2rust-bridge` | 运行期 | `.jshb` 容器读写、引擎指纹、宿主契约；不换引擎、不分叉语义 |
| `js2rust-bridge-macro` | proc-macro | `bridge!()` 把清单与容器 `include_bytes!` 进消费方编译单元 |
| `cargo-js2rust` | 命令行 | `cargo js2rust check\|bundle\|manifest\|dts\|sites\|report\|baseline\|version` |

外加两个不发布的 crate：`js2rust-audit`（引擎指纹一致性、版本同步、**语料红线**）与
`js2rust-consumer-smoke`（真实消费方样例：`build.rs` 一句话 + 宏一句话 + `install()` 一句话，
`cargo test -p js2rust-consumer-smoke` 就是接入姿势的活文档）。

## 消费方接入（三句话）

```toml
# Cargo.toml
[build-dependencies]
js2rust = "0.21"

[dependencies]
js2rust-bridge = "0.21"
js2rust-bridge-macro = "0.21"
```

```rust
// build.rs
fn main() {
    js2rust::build::emit();
}
```

```rust
// lib.rs
// 一句话接线：五个常量 + boot() + 按导出表生成的 exports 模块
js2rust_bridge_macro::bridge!(host = crate::js::register_hosts);

// register_hosts 是宿主自己的既有资产（load/save/graphql …，其中可能含 Async(f)）：
pub fn register_hosts(ctx: &rquickjs::Ctx<'_>) -> Result<(), rquickjs::Error> { … }

// 运行期：挂容器（校验 magic/fmt/引擎指纹/逐条摘要/别名表/导出表）→ 建上下文 → 注册宿主
let (registry, ctx) = boot(&runtime)?;

// 按名字调（名字写错在开发期就报，错误里带该脚本真实导出列表）
let out: i64 = registry.call(&ctx, "routes/hello.js", "main", (3,))?;

// 或按生成的包装调：一脚本一结构、一导出一方法，名字拼错在**编译期**就报
let hello = exports::routes_hello_js::new(&registry);
let out: i64 = hello.r#main(&ctx, (3,))?;
```

`boot()` 内部顺序固定：`set_loader` → 建 `Context` → 注册宿主函数（`Runtime` 一旦被 `Context`
借住就挂不上 loader；宿主函数又必须赶在任何模块求值之前进 `globals`）。

宿主函数是 `Async(f)`（真 IO 的形状）时必须换另一条路：`install_async(&async_runtime, _)`
+ `call_async(...)`，两条路不能混搭（详见 [`docs/BYTECODE.md`](docs/BYTECODE.md)）。

同一上下文里，同一脚本的模块体**只求值一次**（走上下文的模块表），后续调用只剩函数调用本身：
真语料 105 KB 字节码下 0.002 ms/次，旧实现（每调 `load`+`eval`）0.349 ms/次；生产形状
（新运行期 + 新上下文 + 加载求值）在 arm64 上是 0.64 ms/次，其中绝大头是 `Context::full`
的固定开销。量尺是 `cargo run --release -p js2rust-bridge --example load_cost`。

`install()` 与 `call()` 都不做类型投影：参数走 `IntoArgs`、返回走 `FromJs`，宿主函数是
消费方自己注册的全局。错误分装配类（容器坏 / 名字不存在 / 指纹不符，启动期就该发现）
与业务类（脚本抛错、Promise 不落地），见 [`docs/BYTECODE.md`](docs/BYTECODE.md)。

`emit()` 一次办八件事：根目录推导（向上找 `[workspace]`）、`rerun-if-changed`（配置、
`JS2RUST_CONFIG`、语料根**目录**——目录是递归监视的，不逐文件刷日志）、
构建期跑五道门（error 档不合即 `panic`）、清单写前比对（内容不变不落盘）、编译字节码并打容器、
生成宿主声明 `$OUT_DIR/js2rust.d.ts`、指纹外带（`cargo:rustc-env`：容器 sha256 + 引擎指纹）、
成功安静（只在语料为空时 `cargo:warning`）。容器写完会用运行期的读法自读一遍，
写/读格式一漂移就在构建期炸，而不是等线上 `install()`。

`types/js2rust.d.ts` 只声明「有哪些宿主全局、各要几个参数、是不是 Promise」，
参数与返回值一律 `any`——`[host]` 里没有更细的类型，凭空生成 `interface` 只会给假提示。
需要把它 include 进 tsconfig（`cargo js2rust dts --out types/js2rust.d.ts` 可手动落一份）。


## 配置（`js2rust.toml` v4）

见 [`examples/js2rust.toml`](examples/js2rust.toml)（全占位名，无任何业务标识）。
九段：`[corpus]` 语料 glob、`[alias]` 裸模块名 → 语料内路径、`[host]` 宿主契约、`[gates]` 五道门档位、
`[sql]` G3 的放行名单、`[graphql]` G2 的 SDL 与放行名单、`[typing]` G4 的基线路径、
`[contract]` G5 模块契约（`quickjs` 复核开关、`entries` 入口导出约定）、
`[bundle]` 字节码选项（`out` 只被 `cargo js2rust bundle` 用；消费方走 `build.rs` 时容器固定落
`$OUT_DIR/js2rust.jshb`）。
未知键一律报错（`deny_unknown_fields`）：写错的键静默失效比构建失败贵得多。

`[alias]` 是给「语料用裸名 import」的项目准备的：`import { x } from "SyncPub"` 里的 `"SyncPub"`
在 QuickJS 眼里就是模块名，而容器条目名是 `js/sync.js`。把映射写进配置后，生成期按它解析
import、并把同一张表写进容器头（fmt 2），运行期 loader 照着查——**业务 JS 一行不改**。
别名指向不存在的脚本即构建失败。老容器（fmt 1，无别名表）仍可装。

G5 与 G3 是同一类分工：G3 管「SQL 是不是拼出来的」，G5 管「链接能不能通」。它核对两件事——
每条 `import { a } from "m"` 的 `a` 是否真在 `m` 的导出里（`export *` 与 `import * as` 静态算不全，
跳过并计数），以及入口脚本是否导出了约定名（`[contract.entries]` 下按 `kind` 写，**默认不设约定**，
公库不猜调用方命名）。这类错 QuickJS 只在**实例化**阶段报 `Could not find export 'x' in module 'y'`，
`Module::declare` 也放过它，所以只能靠静态表核对；`[contract].quickjs` 再让运行期同一个编译器把整片
语料 `declare` 一遍（编译不执行），兜住「oxc 认、QuickJS 不认」的语法分歧。

G2 不给 `[graphql].schema` 就打 `[PEND]`（不假装校验过）；给了就把每处内联串对 SDL
校验。含 `${…}` 插值的串按**骨架**校验（引号内插值换成 `x`、参数位换成 `0`、整段字段位
删掉），骨架解析不成就只记账不报——插值本来就可能代表整段字段，硬报就是误判。
实测量级（433 文件语料）：858 处 GraphQL 站点，静态 63 / 动态 795，校验 561 处、
跳过 297 处，报出的不合集中在 1 个动态站点（schema 的 `Facet` 与运行期动态字段不一致，
属"看这里"而非"写错了"，可用 `[graphql].allow` 精确到行放行）。

G3 定档 `error`，只判一条：`+` 或 `${…}` 拼出来的 SQL 即不合（`[sql].allow` 精确到
`路径:行号` 放行已知站点，行一动就得重新审）。表名、列名、语句结构不在这里判——
静态 SQL 改由 Rust 宿主函数封装后，sqlx 的编译期校验自然覆盖，不必维护第二份 DDL
快照，也不必复刻 `sqlx prepare` 的离线数据。

## 清单与容器

- **清单**：每个文件一行，`<路径>␞<route|func|lib>␞<契约面 payload>␞<sha>␞`，
  头行带配置指纹与引擎指纹。diff 出来的是「谁多了个宿主调用 / 少了个 `await`」。
- **容器 `.jshb`**：`magic "JSRB" | fmt | flags | engine_fp[32] | alias_n + (裸名, 条目名)×n | count`
  + 每条 `name / qbc / sha256 / exports`。只放 `OUT_DIR`，不入库、不跨平台共享——
  字节码与引擎、平台都绑定，见 [`docs/BYTECODE.md`](docs/BYTECODE.md)。`install()` 会逐条
  校验登记的 `sha256`：容器被写坏/被替换，启动即失败，而不是让 QuickJS 去读垃圾字节。

## 语料红线

**业务语料绝不入库。** 判据是 git **索引**（不是工作区），外加所有引用的**历史**：
`js2rust-audit` 与 CI 都查索引里的 `.js` 是否只出现在 `examples/`、`crates/*/tests/`，
有没有 `data.zip`、`znpt_graphql/` 这类路径，以及 `git log --all` 里是否出现过它们
（历史里的语料会被 `git push --all/--mirror` 带出去，索引干净挡不住）。现状与处置记录见
[`docs/CORPUS.md`](docs/CORPUS.md)。

## 发布

只由 tag 驱动：`vX.Y.Z` 与 `Cargo.toml` 版本一致 → 按依赖顺序
`js2rust-bridge → js2rust → js2rust-bridge-macro → cargo-js2rust` 发到 crates.io
（`.github/workflows/release.yml`）。CI 在 push/PR 上跑 fmt、clippy `-D warnings`、
单测、脱敏样例体检与 `js2rust-audit`（`.github/workflows/ci.yml`）。

## 状态（诚实标注）

- **已落地**：G1 宿主契约、G2 GraphQL（配 `[graphql].schema` 即生效）、G3 SQL（拼串）、
  G4 类型债务基线、清单与 `.jshb` 容器格式、宿主声明 `js2rust.d.ts`、`build::emit`、
  `cargo js2rust` 全部子命令、**运行期 `install()` / `call()` 与 `install_async()` /
  `call_async()`（rquickjs + 内嵌字节码，跨文件 import、async 导出、实测引擎指纹）**、
  裸名 import 的 `[alias]` 表（容器 fmt 2）、语料红线。
- **不在本仓库范围**：把业务工程的 `js/rust.js` 换成 `js2rust-bridge`——那是消费方自己改
  一行 `build.rs` + 一行 `bridge!()`，`crates/js2rust-consumer-smoke` 就是这姿势的活文档。

注：0.20.0 发布时运行期与 G2 尚未接线；`install()`/`call()` 从 0.20.1 起、G2 从 0.20.2 起、
宿主声明从 0.20.3 起、异步运行期从 0.20.4 起、`[alias]` 与容器 fmt 2 从 0.20.5 起提供；
**0.21.0 是收敛后的首个正式发布版本，0.20.x 全部 yank。**

## License

MIT
