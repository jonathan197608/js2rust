# PLAN: `js2rust init` 子命令与 JSDoc 结合方案

> **已归档（2026-10-25）**：P0–P2 全部实施完毕并验收（设计本身仍然准确，归档原因是「执行完毕的方案」而非「被取代」）。用户视角的现行说明见
> [`../CONFIG_GUIDE.md`](../CONFIG_GUIDE.md) §14；实施记录见本文 §9。

> 状态：**P0–P2 全部实施**（`crates/js2rust/src/init.rs` + `js2rust init` 子命令 + `host_decl` 映射缺口修复；P2 一致性核对落在 `host_decl::consistency_check` + `TranslateConfig::jsdoc_consistency_drifts`，codegen 期打印、`host_kb::jsdoc_matches_table_contract` 钉黄金语料零漂移）。目标：回答两个问题——① init 子命令如何自动生成 js2rust.toml 初始配置；② JSDoc 在其中（以及 init 之外）扮演什么角色。

## 1. 背景与目标

v3 精简后 toml 的字段分三类（见 CONFIG_GUIDE）：

- **A 必须人写**：`args`（编组决策，sig→args 仅 45/127 可推）、`sig`、少量显式覆盖；
- **B 机制可推导**：`rust_name`（smart_snake）、`layer`、`ret`/`async`（sig 推导）、call_mappings kind/target、awaited 归并；
- **C 死字段**：已删除。

`js2rust init` 的目标：**扫描语料 + 解析 JSDoc，把 A 类字段给出第一稿、B 类字段全部自动推导**，产出一个「编译能过、语义待人工确认」的 toml 骨架，把新项目接入成本从「手写 700 行」降到「逐条确认 REVIEW 标记」。

fail-closed 边界不变：init 只产草稿，不猜语义；置信度不足处打 `# REVIEW:` 标记，绝不静默编造。

## 2. 现有可复用资产（盘点结论：无需重写核心）

| 资产 | 位置 | 对 init 的价值 |
|---|---|---|
| JSDoc 块解析（`@function`/`@param`/`@return`，含 body 过滤、去重、行号） | `host_decl.rs` `doc_blocks`/`parse_blocks`/`parse` | 直接复用 |
| JSDoc 类型 → args/ret 映射（`arg_kind`/`ret_kind`，Promise 解包、`?`→Opt*） | `host_decl.rs` | 直接复用（缺口见 §6） |
| 声明→HostRow 全字段推导（args/ret/async/doc/params） | `host_decl.rs` `row`/`derived_rows` | init 的 primitive 组草稿生成器 |
| host 表面仲裁（有 body = 库代码，无 body = host） | `host_decl.rs` `surface`/`has_body` | 决定行进 native_group 还是 lib sig 草稿 |
| toml ↔ 声明双向核对 | `host_decl.rs` `cross_check` | init 自检 + 未来 L2 持续校验的地基 |
| 字段推导（smart_snake / layer / ret_from_sig / sig_is_async） | `config.rs` `resolve()` | init 输出 v3 原生形态即可，推导交给 resolve，**init 不重复实现** |
| 调用点/门禁扫描数据（function_declarations、property_accesses 等 G0–G7） | `js_parser.rs` `JsFileInfo` | 调用点归组、awaited 名单、member-call 检测 |

## 3. JSDoc 覆盖率实测（决定方案形态的关键事实）

对现有语料（169 个 native 行：12 primitive + 30 jsrt + 127 lib）实测：

- `js/rust.js`（声明文件）：仅 **7 个** `@function` 块（gql/gql_complete/debug/sleep/uuid/isValidCode/isPreview）；
- lib 文件自述：async.js 11、sync.js 11、util.js 2、ai.js 1；**redis.js / pay.js / logistics.js 的函数多数无 `@function` 块**（部分只有散落 `@param`）；
- 语料整体 JSDoc 很密（`@param {string}` 1046 处），但集中在 **routes/func 翻译目录**（G6 强制的部分），host/lib 表面的覆盖率约 **20%**。

结论：**JSDoc 不能作为 init 的唯一来源**。init 必须双源融合：

1. **调用点扫描**（全量覆盖）：语料中「被调用但未定义」的名字 = host 表面；有 body 的模块函数 = lib 表面。这回答「有哪些行」。
2. **JSDoc**（类型事实，约 20% 直接命中）：这回答「args/ret/async/params/doc 是什么」。无 JSDoc 的行打 REVIEW 标记，由人补——这与 G6 的精神一致（JSDoc 本来就是语料的强制契约）。

## 4. 设计总览：JSDoc 三层数据流

```
L1 init 引导（一次性）      JSDoc ──┐
                                    ├─→ js2rust.toml 草稿（A 类字段第一稿 + REVIEW 标记）
      调用点扫描 ──────────┘
L2 持续校验（每次 codegen）  JSDoc ←cross_check→ toml   （已有双向核对，可加严）
L3 文档透传（每次 codegen）  @description → doc → Host trait 文档注释
                            @param 名   → params/sig 形参名（铁律：lib sig 参数名=JS 形参原名）
```

- **L1**：JSDoc 是类型事实（R3 外部事实）的第一来源；init 把它翻译成配置。
- **L2**：`cross_check` 已存在，本方案仅扩展检查项（§7），不改架构。
- **L3**：toml 中 `doc`/`params` 字段由 JSDoc 自动灌入，消除「JSDoc 与 toml 双份维护」——toml 里不再手写文档。

## 5. init 子命令规格

### 5.1 CLI 与模式判定

```
js2rust init [--config js2rust.toml] [--corpus data] [--write] [--force]
```

**按 toml 是否存在自动选模式**（也可 `--mode bootstrap|reconcile` 显式指定）：

- **bootstrap**（toml 不存在）：生成完整骨架（§5.2），一切照新项目接入。
- **reconcile**（toml 已存在，默认只报告）：**三向差分**（§5.4）——现有行一律不动（人工编组决策是 A 类资产，机器不覆写），只追加新草稿与报告差异。
- 默认 REPORT 模式打到 stdout，不写盘；`--write` 落盘，目标已存在时 bootstrap 拒绝（需 `--force`），reconcile 允许（因为只增不改）。

### 5.2 生成内容与推导规则（输出 v3 原生形态）

**① `[corpus]` 骨架**：`translate_dirs`/`kinds` 用默认值；`lib_files` = 扫描出的「有 body 且被其他文件调用」的 js 文件；`decl_files` = 只有 JSDoc 无 body 的文件（surface.hosts 非空）。

**② `[[host.native_group]]`**（核心）：

| 步骤 | 来源 | 规则 |
|---|---|---|
| 表面收集 | 调用点扫描 + `host_decl::surface` | 无 body 声明 → host 行；有 body 的模块 fn → lib 行；jsrt（未来）不在 init 范围 |
| 分组 source | 定义位置 | lib 行 → 其所在文件；primitive 行 → decl 文件（如 `js/rust.js`） |
| args/ret/async/params/doc | `host_decl::row`（JSDoc） | 命中 JSDoc 块 → 全套推导；未命中 → REVIEW 标记 |
| rust_name | 不写 | v3 已推导（smart_snake），仅 7 类例外需显式 `rust =`，由 REVIEW 提示 |
| awaited | 调用点扫描 | 调用点带 `await` 的名字进 `[host] awaited` |
| call_mappings | 属性访问扫描 | `import {x} from "M"` + `x.y(...)` 调用点 → `{ name = "M.y" }`（kind/target 留空，resolve 推导）；DSL 构造器/特殊 kind 列 REVIEW |

**③ lib `sig` 草稿**（JSDoc→Rust 反向映射）：

- `{string}` → `&str`，`{number}` → `i64`，`{boolean}` → `bool`，`{Object}`/命名类型 → `&serde_json::Value`，`{Array<string>}` → `&[String]`，`{string|null}` → `Option<&str>`；
- `@returns {Promise<T>}` → `-> Result<T, String>` + async；`{T}` → `-> T`；
- 形参名直接取 `@param` 名（满足 lib sig 参数名=JS 形参原名铁律；JSDoc 缺失时回退 JS 形参名）；
- 首参按是否引用 Host 注入 `host: &dyn Host`（调用点扫描是否传宿主能力——不可判时 REVIEW）。

**④ REVIEW 标记分类**（fail-closed 显式化）：

| 标记 | 触发条件 | 人工动作 |
|---|---|---|
| `REVIEW(no-jsdoc)` | 无 `@function` 块的行 | 补 JSDoc（推荐：改语料而非改 toml，L1 数据就位后重跑 init） |
| `REVIEW(ambiguous-type)` | `{Object}`/`{*}`/`{any}`/union 非空 | 确认 args 编组（JsonLit vs Json vs JsonProj） |
| `REVIEW(absent-sentinel)` | lib 函数体对形参做 `!== null` 测试 | 声明 `absent_sentinels`（JSDoc 无法表达，结构上不可推） |
| `REVIEW(host-inject)` | sig 首参 host 注入不确定 | 确认 sig |
| `REVIEW(dsl)` | 未定义却无 JSDoc 声明的调用名 | 确认是否 route_constructors / 特殊 kind |

**⑤ 明确不做**：`[route_struct]` 字段表、领域常量（route_field_type 等）、schema 解析——这些是项目语义决策，骨架中留注释占位指向 CONFIG_GUIDE。

### 5.3 现有 toml = 黄金基准与 REVIEW 判断依据

`examples/znpt_graphql/js2rust.toml` 已完成注释清库（720→705 行），保留的注释严格分两类：

1. **指路型**（6 处）：一行指向 CONFIG_GUIDE 对应章节（字段语义、枚举值），toml 内不复述规则；
2. **决策型**（5 处）：**init 不可推导的项目决策理由**——free_global_reads 待语料修复（PLAN_corpus_js_issues 问题 2）、`util.orderFail` 键≠native 行名故显式 kind/target、getOperatorFromExtra/searchAllCard 的 JS 语义摘录（JSDoc 未覆盖的行，人读代码得出的编组依据）、redis helper `is_host = false` 的 metadata-only 理由。

**决策型注释就是 bootstrap 的 REVIEW 判断依据**：它们枚举了「JSDoc 之外还需要人说什么」的全部真实类别，与 §5.2 ⑤ 的 REVIEW 分类一一对应——`free_global_reads`↔R3 外部事实、JS 语义摘录↔`REVIEW(no-jsdoc)` 行的人补内容、显式 kind/target↔成员调用特例。init 的 REVIEW 标记体系以这 5 处为校准样本；新项目 bootstrap 产出中，同类别位置应打出同款标记。

验收方式（对现有语料回归）：init 对 znpt_graphql 语料跑 REPORT 模式，输出「草稿 vs 现有 toml（黄金基准）」差异表：

- primitive 组：7 个 JSDoc 行应零差异；其余行应全部带 `REVIEW(no-jsdoc)`；
- lib 组：有 JSDoc 的行（save/load/graphql/toStr 等 ~30 个）args/ret/async 应与现有 toml 一致或标记出**现有 toml 的编组决策**（如 JsonLit）与 JSDoc 默认（Json）的差异——差异是预期且有价值的（编组决策本来就是 A 类人写字段）；
- awaited 名单应与现有 76 项高度重合（差异项即 REVIEW）。

### 5.4 reconcile：toml 已存在时的三向差分

数据三方：**语料表面**（调用点扫描 + decl/lib fn 收集，§3 双源中的「存在性」一方）、**JSDoc 类型事实**、**现有 toml**。差分判定与动作：

| 差异类别 | 判定条件 | reconcile 动作 |
|---|---|---|
| **新增行** | 语料表面有、toml 无（新 decl 块 / 新 lib fn / 新 host 调用名） | 草稿行以**注释块**附加到对应 group 尾部（带 JSDoc 推导与 REVIEW 标记）——进正文的前提是人去掉注释并确认 |
| **消失行** | toml 有、语料表面无 | 仅列入报告（stale 候选），**不自动删**——动态调用/route_constructor 可能不被静态扫描命中，误删即断链 |
| **签名漂移** | JSDoc 与 toml 行不一致：@param 个数 ≠ args.len()、Promise≠async、参数名漂移 | 报告两侧现值（人裁决）；若已实施 §7 L2，codegen 时同步报 error/warning |
| **JSDoc 补全** | 行原带 `REVIEW(no-jsdoc)`，现在语料有了 JSDoc 块 | 报告可推导值，人确认后手改 toml（或删旧行后重跑 bootstrap 对照） |
| **改名对** | 同一 group 内同时出现消失+新增且 JSDoc 类型相同 | 报告提示「疑似改名」，人裁决（不做自动改名） |

reconcile 的**幂等性约定**：重复跑多次，输出与追加内容确定一致（差分基于三方现状，不依赖运行历史）；不产生第二次追加（已追加的注释草稿行在下次差分中被识别为「待确认草稿」而非新增——草稿行带 `# DRAFT:` 前缀便于识别）。

### 5.5 语料 JS 更新时的闭环

语料更新后的完整链路（init 不在 codegen 热路径上，闭环靠既有机制 + 一个低成本提示）：

1. **重建触发**：`.temp/.gen_fingerprint.json` 已覆盖语料内容 → codegen 自动重跑（现有机制，不新增）。
2. **新表面无配置**：JS 新调用了一个未定义且未配置的名字 → 既有 fail-closed 门禁（dependency gate / E0425 钉死）拒绝该文件——这正是「翻译成功 ⇒ 编译通过」不变量的表现，init 无需发明新检查。
3. **闭环提示**：在 fail-closed 报错消息中追加一句 hint——「该名字无 native 行且 decl 文件无声明，可能是语料新增：运行 `js2rust init` 查看草稿」。一行字符串成本，把「配置漂移」的发现时机从人工排查提前到编译失败现场。
4. **配置化漂移**（非新增）：JSDoc 签名与 toml 行不一致 → §7 L2 一致性核对在每次 codegen 报 warning/error。

即：**bootstrap 一次，reconcile 按需**；日常迭代由 fingerprint（重建）+ fail-closed（缺配置）+ L2（配置漂移）三道既有闸门兜底，init 只在闸门报警时介入。

## 6. JSDoc 类型映射表：现状与缺口

`arg_kind`/`ret_kind` 现状已覆盖 string/number/int/boolean/bool/Array/Promise 解包/`?` 可选/首字母大写直通。实测语料后的缺口：

| 语料形态 | 出现次数 | 现状 | 建议 |
|---|---|---|---|
| `string\|null` / `T\|null` | 5 | 落 Json（错） | 识别 `\|null`/`\|undefined` → Opt*（与 `?` 同路） |
| `Array<{...}>` / `Array<Object>` | 6 | VecStr（错） | 泛型参数非 string → Json |
| `Object<string, ...>` / `Object<{...}>` | 4 | Json | 保持 Json（对），补注释说明 |
| 命名类型 `{Order}` `{CancelExtra}` | ~20 | Json | 保持 Json + 可选投影名 hint（JsonProj 的 struct 名内容派生不受影响，hint 仅作文档） |
| `{*}` / `{any}` / `{promise<string>}`（小写） | 4 | Json / Json | Json + REVIEW(ambiguous-type)；小写 promise 大小写归一 |

改动点集中在 `host_decl.rs::arg_kind`/`ret_kind` 两个纯函数，各加 3–4 个分支 + 单测，风险低。

## 7. L2 扩展：cross_check 加严（后续批次，非 init 必须）

现状 cross_check 核对「声明存在性」双向差异。可加严为**一致性核对**：

1. JSDoc `@param` 个数 vs toml 行 `args.len()`（lib 行）或声明行 args（primitive 行）——个数不一致即 error；
2. JSDoc `@param` 名 vs toml `params`/sig 形参名——名字漂移即 warning；
3. JSDoc `Promise` 与 toml `async` 不一致即 error。

这把 G6 从「有 JSDoc」升级为「JSDoc 与配置一致」，JSDoc 真正成为持续生效的类型契约。

## 8. 实施步骤

- **P0（init 骨架 + 报告）**：CLI 子命令（含模式判定：toml 存在 → reconcile 差分报告）；decl 文件 JSDoc → primitive 组草稿；调用点归组 + awaited + call_mappings 检测；REPORT 模式；对现有语料出差异表（对现有 toml 跑 reconcile 即验收）。不改任何现有管线行为。
- **P1（sig 草稿 + REVIEW 体系 + reconcile --write）**：lib sig 草稿生成；REVIEW 标记全表；arg_kind/ret_kind 缺口修复（§6）；reconcile 的注释草稿行追加（`# DRAFT:` 前缀 + 幂等性，§5.4）；fail-closed 报错消息追加 init hint（§5.5.3）。
- **P2（L2 加严）**：cross_check 一致性扩展（个数/参数名/async），codegen 期生效。

验收：P0/P1 各自 `cargo test --workspace` 全绿、clippy -D warnings 零警告；init REPORT 输出与 §5.3 验收表吻合；reconcile 对现有 toml 连跑两次输出一致（幂等验收）；**现有 znpt-graphql codegen 产物 md5 不变**（init 不触碰管线）。

## 9. 实施记录（2026-10-25 收官）

| 阶段 | 落点 | 验收 |
|------|------|------|
| P0 | `crates/js2rust/src/init.rs`（表面收集 + bootstrap/reconcile）+ `bin/js2rust.rs` 的 `Init` 子命令 | znpt 语料 reconcile：stale 0 / drift 0 / additions 38 全部可解释 |
| P1 | `host_decl::arg_kind`/`ret_kind` 缺口修复（`T\|null`→Opt*、`Array<非string>`→Json、小写 promise、`string[]`）+ `# DRAFT:` 幂等追加 + REVIEW 体系 | 单测覆盖；js2rust 101 测试全绿 |
| P2 | `host_decl::consistency_check`（ArityDrift/AsyncDrift error，ParamNameDrift warning）+ `TranslateConfig::jsdoc_consistency_drifts`（只核项目表行）+ codegen 报告 `JSDoc ⇄ table consistency:` 行 | 黄金语料仅 1 条漂移（sleep JSDoc `delay_ms`→`ms` 修语料归零）；`host_kb::jsdoc_matches_table_contract` 钉零漂移 |

交付时门禁：clippy `--workspace --all-targets -D warnings` 零 error、
workspace 15 组测试全绿、codegen md5 双跑一致、`src/gen` 对 git 零 diff
（提交 `579a35f` P0+P1、`9a91bb0` P2）。

实施中的新发现：realname.js 第 80 行 `@function makeRealnamePicPath`
张冠李戴（实际文档化 `updatePhoneRealname`）——已作为语料问题 4 入档
[`PLAN_corpus_js_issues.md`](../PLAN_corpus_js_issues.md)；早前记录的
「中文对象 JSDoc 截断」实为此 bug 的误判。

后续维护入口：CONFIG_GUIDE §14（用户视角）；本文保留为设计依据。
