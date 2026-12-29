# 框架 v2 讨论稿：统一 Rhai 包 + 全局引擎运行时

状态：讨论中（未定稿）。前置事实均经代码/文档核实，标注了出处。

> **⚠️ 部分已被取代（历史文档）**：本文的 **"Rhai 层翻译 → `eval_ast_as_new` → 全局 Module"** 方案已于 2026-10-14 按 D5 **删除**——Rhai 只保留表达式级求值。
> 现行架构见 [`DESIGN_expr_fallback_detail.md`](../DESIGN_expr_fallback_detail.md) §13；执行记录见同文 §14。

## 0. 目标提炼（从提案）

| # | 目标 | 一句话 |
|---|------|--------|
| G1 | 统一调用 | 任何函数（Rust/Rhai 两层）都能按"名字+参数列表"调用，无需关心落点 |
| G2 | 一文件一模块 | 一个 JS 源文件 = 一个 Rust 模块文件，命名确定性、IDE 友好 |
| G3 | 零编译请求 | 全局单例 Engine，启动时编译注册一次，请求路径只做 call_fn |
| G4 | 消除跨文件缺口 | 脚本层互调有全语料符号表支撑，顺带解决 helper_free_ident 桶 |

## 1. 现状事实（v2 的出发点）

| 维度 | 现状 | v2 目标形态 |
|------|------|-------------|
| 运行时 | 每次 `run_rhai_fn` 新建 Engine、注册 host fn、重跑顶层语句（rhai_bridge.rs L845-863）；AST 按全文缓存（rt.rs AST_CACHE） | 启动时建一次 Engine + 全局 Module，请求只 call_fn |
| 桥接 | host_reg! 12 个 RhaiRet 形状；RHAI_HELPER_FNS 静态表 38 项，unique_name 已是 `module_fn` 风格（如 `func_control_accept_verify`） | 同一张注册表覆盖 rust/rhai 两层，键 = (module, fn) |
| 文件 | 一个 JS → 1-2 个 rhai 文件（main + `_helpers`）；Rust body 真实 .rs（M1/M2） | 一个 JS → 一个 rs 模块 |
| 命名消毒 | 中文文件名已消毒+hash 后缀（`175活体成功.js` → `handler_route175cc81d`） | 沿用 |
| 顶层语句 | 391 个 rhai 文件中 16 个有顶层 const，含 `template_func_new()` 调用与闭包常量 | 变成 Module 常量，启动求值一次 |
| Host | `extend_host_lifetime!` → `&'static dyn Host`，按 carrier 注册 | 全局注册一次（见 D2） |

## 2. 提案逐项评估

| # | 提案 | 结论 | 说明 |
|---|------|------|------|
| 1 | def_package! + #[export_module] 汇总所有翻译 | **需修正** | `#[export_module]` 只能装 Rust 原生函数；脚本翻译的 Rhai 函数是 AST，进不了包。正确分层：**Rust 层翻译 → package（原生，一文件一个 plugin module，combine_with_exported_module! 扁平合并）**；**Rhai 层翻译 → eval_ast_as_new → 全局 Module**。两层都注册到同一个全局 Engine，调用侧无差别 |
| 2 | build.rs 骨架 + 过程宏填充 | **建议简化**，见 D1 | 过程宏展开的代码不可编辑、断点/错误定位差；翻译 body 本来就是生成的，宏不增加 IDE 友好度 |
| 3 | 桥接函数按返回类型划分 | **已有基础** | 12 RhaiRet 形状即按返回类型划分；v2 把两层统一进一张表：`fn_meta(module, fn) → {tier, ret_shape, caller}` |
| 4 | 命名 = module + "_" + js_fn | **可行，关键连锁** | 翻译器发跨文件调用必须带前缀 → 需要全语料符号表（symbol_table.rs 已有雏形）。顺带消灭 helper_free_ident(28) 桶 |
| 5 | 全局变量/类定义同规则命名 | **可行 + 需审计** | 顶层 const → Module 常量（天然支持，启动求值一次）。必须加**纯度审计**：const 只允许字面量/纯调用（现语料中 `template_func_new()` 纯，但规则要在编译期强制，防 graphql 之类进入启动路径） |
| 6 | JS 类 → struct+方法；继承 → struct 嵌套 | **P4 立项** | 语料实测仅 2 个类（sync.js 的 ClearFunc/TemplateFunc，27 处使用），现用 prelude 模拟已覆盖。收益/成本比低，不阻塞 v2 主体 |
| 7 | 全局 Engine + EMPTY_AST + in_all_namespaces(true) | **方向正确** | 与 znpt quickjs-v3 P2（持久缓存、请求最小化）哲学一致。三个风险点见 §3-D3 与 §5 spike |

## 3. 决策点对比

### D1 生成模式

| 方案 | 做法 | 优点 | 缺点 |
|------|------|------|------|
| A | build.rs 全量生成（无过程宏），产物落盘 src/generated/ | 一次性自动化"忘了重跑 codegen"痛点；RA 直接看到真实文件；保留 syn 校验+rustfmt | 产物是否入 git 需定；RA 对 build.rs 产物偶发需重载 |
| B | build.rs 骨架 + 过程宏填充（提案原样） | 骨架可手写部分逻辑 | 两套生成器；宏展开代码不可编辑、错误定位回宏；IDE 友好度反而低于真文件 |
| C | 维持 codegen bin 手动跑（现状） | 零改动 | 痛点保留：改 prelude 忘重跑 → 旧产物 |

**建议 A**：build.rs 全量生成 + 文件头指纹（内容 hash 不变则跳过写盘，避免无谓重编）。过程宏只保留在手写胶水处（host_reg! 现状职责不变）。

### D2 Host / 请求上下文如何进全局引擎

| 方案 | 做法 | 优点 | 缺点 |
|------|------|------|------|
| A | 全局静态 Host（LazyLock 持 Arc<dyn Host>），请求上下文走 scope（如提案中 request_id） | host_reg 全部形状零改动；启动注册一次 | 原生注册函数**拿不到 scope**；若生产 Host 需要请求级上下文（鉴权/trace），此路不通 |
| B | Host 上下文作为 Rhai CustomType 每请求 push 进 scope，host fn 签名带 `&mut HostCtx` | 显式传递、类型安全、可演进 | 12 个形状签名全改；每请求构造 HostCtx |
| C | 保留 per-call engine（现状） | 兼容 | 放弃 G3 全部收益 |

**建议**：示例工程 A 先行（当前 Host 无请求级状态）；若生产侧确认需要请求上下文，P2 演进到 B。**这是本方案最大的外部依赖问题，需鹏哥确认生产 Host 形态。**

### D3 Rhai 层脚本注册方式

| 方案 | 做法 | 优点 | 缺点 |
|------|------|------|------|
| A | 每文件 eval_ast_as_new → 391 个子 Module 合并进全局模块 | 隔离好、错误定位准、可并行、增量 | 合并方式（嵌套 merge vs 扁平）影响名字解析，需 spike |
| B | 全部拼接成一个大脚本一次编译一次 eval | 实现最简单 | 391 文件一锅编译：错误定位差、编译慢、无增量；同名冲突需前缀后才能走 |
| C | per-call（现状） | 兼容 | 每请求重跑顶层 + 建 Engine |

**建议 A**。合并后跨文件调用解析是 v2 成败关键，列为 P0 spike 第一项。

## 4. 命名规范（细则提案）

```
模块名   = handler_route{N} / handler_func{sanitize(name)}     // 沿用现状 + hash 后缀防撞
函数名   = {module}_{js_fn}                                    // 提案规则
入口     = {module}（route/main 不再加后缀，对齐 unique_name 现状 func_control_accept_verify）
常量     = {module}_{CONST}
类方法   = {module}_{Class}_{method}                           // P4 后生效
```

连锁改造：rhai 脚本互调（含对共享库、跨 route 的调用）由翻译器按符号表发射前缀名；prelude/host 函数保持现有名字（全局命名空间单例，无冲突）。

## 5. 分阶段计划（每阶段独立可交付，门禁不变：fmt/clippy -D/47 tests/verify_gen/verify_semantic）

| 阶段 | 内容 | 交付判据 |
|------|------|----------|
| P0 spike | ① eval_ast_as_new 产物跨文件互调验证（两个脚本文件各自 eval→合并→EMPTY_AST 调用）；② 顶层 const 纯度审计规则草案；③ set_max_operations 语义确认（per-eval 重置？）；④ 全局 Engine 多线程并发 call_fn 验证 | mini demo：3 个脚本 + 1 个 rust fn，全局引擎跑通 G1 |
| P1 运行时骨架 | bridge 增加 global_engine 模块：启动构建（package + 全局 Module + EMPTY_AST + call 封装）；旧 per-call 路径保留做 A/B | verify_semantic 在新运行时下全绿 |
| P2 命名与符号表 | 全语料符号表 → 前缀调用发射；helper_free_ident(28) 消灭 | lint 相应桶清零 |
| P3 生成模式 | codegen bin → build.rs（方案 A），指纹跳写 | 空改 cargo build 不触发重编；门禁全绿 |
| P4 类/继承 | struct+方法、嵌套继承（语料仅 2 类 27 处，收益有限） | 单独立项讨论 |
| P5 清理 | 删 per-call 路径、extend_host_lifetime 等旧机制 | clippy 零警告 |

## 6. 待确认问题

1. **D1 / D2 / D3 各选哪项**（我的建议：A / A 先行 / A）。
2. **生产 Host 是否有请求级上下文**（鉴权、trace）——决定 D2 是否必须直接上 B。
3. prelude 里 ~50 个 script fn 是否趁势转成 #[export_module] Rust 原生实现（去脚本化、类型化；一次性工作量，中等）。
4. 入口命名 `{module}`（不加 _route 后缀）是否接受。
5. 顶层 const 纯度：不纯的编译期**拒绝**还是自动**下沉**到函数体？
6. `set_max_operations(2_000_000)` 数值依据？现有语料最重 route 的操作数需实测标定。

## 7. 与既有工作的关系

- M1/M2（真模块+显式 import）：v2 保留其"IDE 看到真实文件"的原则，生成者从 codegen bin 换成 build.rs。
- M3/M4（quote+prettyplease / syn 校验）：build.rs 生成沿用同一套生成器代码，只是触发时机改变。
- M7 lint：前缀命名落地后，未定义符号检查反而更简单（自由名只剩 prelude/host 宇宙）。
- M8 字节契约：prelude 若去脚本化（问题 3），该机制随之演进。
- rhai 语义记忆（join 三形状、方法调用 this 映射、Map 排序、replace 原地）在 P0/P2 直接复用。
