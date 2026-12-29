# js2rust.toml 精简优化方案（v3 · 组化 + 名字即键）

> **已归档（2026-10-25）**：v3 已全量实施完毕（3,249 → 720 → 705 行，tier 零回归）。归档原因是「执行完毕的方案」而非「被取代」；现行配置
> 语义的真源是 [`../CONFIG_GUIDE.md`](../CONFIG_GUIDE.md)。

> **状态：已全部实施**（2026-10-25）。实际落地 3,249 → 720 行（后续注释清库
> 再至 705 行，-78%）；resolve 推导在 `crates/js2rust/src/config.rs`
> （`HostConfig::resolve` + smart_snake + layer/ret/async 推导），transform
> 实测全程 tier 763/766 零回归、codegen md5 稳定。实现细节与本文的差异
> （如 awaited_overrides、alias_overrides 两个补充分节）以
> [`CONFIG_GUIDE.md`](../CONFIG_GUIDE.md) 为准。
>
> 2026-10-25 第三版。在 v2（字段审计：哪些可推导）基础上，吸收用户设计思路升级为
> **结构重组**：①名字即键——JS 名是唯一标识，Rust 名是推导结果；②组化——同源
> 函数的公共字段（source/layer）上提；③名单化——纯继承的表退化为名字数组。
> 推导规则全部经 140/76/58 条全量数据实证，比例是实测值。
> 每个高重复度配置项给出**目标形态示例**，供确认后实施。

## 设计三原则（用户思路的提炼）

1. **名字即键**：`name`（JS camelCase）是行的唯一标识（已验证 140 行零重名）。
   `rust_name` = 推导（127/140 命中，7 例外显式覆盖）；`js_name` 字段消失。
2. **组化 hoist**：同一 `source` 的函数进一个组，`source` 写一次；`layer` 整个删除——
   由 `source ∈ lib_files` 推导（lib）否则 primitive（jsrt 行本项目 toml 为 0，
   全在 bridge 内置注册表）。
3. **名单化**：所有字段都能继承的表（awaited_calls）退化为名字数组 + 偏离小表。

---

## 1. `[[host.native_functions]]`（140 条 ~2,100 行）→ `[[host.native_group]]`

**lib 组**（9 个，对应 `corpus.lib_files`）目标形态：

```toml
[[host.native_group]]
source = "redis.js"                      # ∈ lib_files ⇒ layer=lib 自动成立
functions = [
    { name = "redisGet", args = ["Str"],            sig = "(host: &dyn Host, key: &str) -> Result<Option<String>, String>" },
    { name = "redisSet", args = ["Str", "Str", "OptNum"], sig = "(host: &dyn Host, key: &str, value: &str, seconds: i64) -> Result<bool, String>" },
    { name = "redisHSet", args = ["Str", "JsonLit"], sig = "(host: &dyn Host, key: &str, inputList: &str) -> Result<bool, String>" },
]
```

**primitive 组**（source 不在 lib_files）目标形态：

```toml
[[host.native_group]]
source = "runtime"                       # 语料不可见的基础原语
functions = [
    { name = "gql", ret = "Unit", async = true, section = "--- transport ---" },
    { name = "gql_complete", ret = "Unit", async = true },
    { name = "sleep", ret = "Unit", doc = ["Millisecond sleep."] },
    { name = "global_get", ret = "Json" },   # 纯 Rust 名直接作 name（JS 从不调用）
]
```

字段去向总表（全部实测）：

| 原字段 | 去向 | 实测依据 |
|---|---|---|
| `js_name` | 成为键 `name` | 140 行零重名；awaited 76/76 可按它对齐 |
| `rust_name` | 推导：`smart_snake(name)`（缩写词段尾切 `AIStatus→ai_status`、数字段 `531Order→531_order`、点号 `util.orderFail→util_order_fail`） | **127/140** 命中；7 例外保留一行 `rust = "…"`（eval→eval_script、AINotify→ai_notify_json、genVerifyCode→gen_verify_code_str、genRandomNumber→gen_random_number_str、eop1194Mgr→eop1194mgr、fillB2XOrder→fill_b2x_order、make531OrderModification→make_531_order_modification） |
| `layer` | 删除；`source ∈ lib_files ⇒ lib`，否则 primitive | 127 lib 行 source 全部 ∈ lib_files；toml 无 jsrt 行 |
| `source` | 上提到组，写一次 | 12 个 source，最大组 31 行 |
| `ret`/`async`（lib 行） | 从 `sig` 推导 | v2 已证 127/127（含两条映射）、126/127 |
| `ret`/`async`（primitive 行） | **保留显式** | 无 sig 可推；13 行是 Host trait 真表面 |
| `params`/`doc`（lib 行） | 删除（死字段） | v2 已证：消费点全在 primitive 门控内 |
| `doc`/`params`/`section`（primitive 行） | 保留为可选字段 | trait/NoopHost 渲染真实消费 |
| `args` | **保留**（核心项目事实） | sig→args 仅 45/127，JsonLit/OptNum 不可推 |
| `sig`/`jsrt_path`/`absent_sentinels` | 保留 | 真源本体 |

**注意**：Rust 名变为推导值后，Host trait 方法名对绝大多数函数不变（127/140 推导结果
= 现名），7 个例外按显式覆盖保持现名——**生成标识符集合不变，md5 应逐字节一致**；
若有偏差即推导规则 bug，当场暴露。

## 2. `[[host.awaited_calls]]`（76 条 ~450 行）→ 名单 + 偏离

```toml
[host]
awaited = [
    "save", "pushLog", "graphql", "graphqlThrow", "java", "golang", "funcScript",
    "cancel", "updateStatus", "sleep", # ... 76 个名字，~10 行
]

[[host.awaited_overrides]]     # 全表唯一真实偏离（v2 实测 75/76 继承）
name = "send531Msg"
ret = "Bool"
```

method ≡ native 表同名行 rust 名（76/76）、args 全继承、ret 75/76 继承、from 删除
（v2 已证纯文档）。

## 3. `[[host.call_mappings]]`（58 条 ~300 行）→ 最小行

```toml
[[host.call_mappings]]
name = "getUUID"               # kind 缺省 auto：查 native 表 layer；查不到才必须写 kind
ret = "Str"                    # target/args 缺省继承 native 行

[[host.call_mappings]]
name = "util.orderFail"        # 特例仍一行不省：kind/语义字段照写
kind = "helper"
target = "util_order_fail"
ret = "Unit"

[[host.call_mappings]]
name = "pairSplit"
kind = "pair_split"            # 特殊 kind（pair_split/json_stringify/host_cb_ref/…共 10 行）显式
ret = "Json"
parts = [{ suffix = "_input", key = "input", kind = "vec_str" }, { suffix = "_code", key = "code", kind = "vec_str" }]
```

实测：host/lib kind 中 target≠查表值仅 6 处（改名/点号名）；22/58 行 args 本就缺省；
special kind 10 行本来就显式。

## 4. `[corpus]`（~60 行）→ 只剩真偏离

`root`/`translate_dirs`/`kinds`/`func_kind`/`other_prefix` 与内置默认**逐项相同**
（config.rs `default_*` 对照核实）→ 全删。`aliases` 9 条中 8 条 = `Pascal(文件名)+Pub`
→ 从 `lib_files` 推导：

```toml
[corpus]
lib_files = ["js/redis.js", "js/order_data.js", "js/pay.js", "js/logistics.js",
             "js/sync.js", "js/async.js", "js/util.js", "js/ai.js", "js/realname.js"]

[corpus.alias_overrides]       # 唯一例外（ai.js → AIPub 非 AiPub）
"js/ai.js" = "AIPub"
```

## 5. `route_constructors`（7 条）→ ctor 推导

`ctor` ≡ `snake(js_name)` 除 `newSuccessAndDelay → new_success`（1 例外）：

```toml
[[route_constructors]]
constructors = [
    { name = "newRoute", shape = "route" },
    { name = "newMsg", shape = "msg" },
    { name = "newSuccessAndDelay", shape = "msg_delay", ctor = "new_success" },   # 唯一例外
    # ...
]
```

## 6. `route_struct.fields`（6 条）→ semantics 缺省 = name

6/6 行 `semantics ≡ name` → 字段改可选；`doc` 改可选：

```toml
[[route_struct.fields]]
name = "route"
type = "i8"
doc = "Route exit: >=0 = transition, -1 = stay, -2 = success msg"   # doc 保留（人类契约）
```

## 7. 不动的（真领域事实，无重复度）

`schema`/`output`/`gate`（G0–G8 语义开关）、`constants.time`、`template_builder`、
`runtime_globals`、`inline_libraries`、`[host]` 的 `extra_is_host`/`decl_files`/
`free_global_reads`、route_struct 8 个标量。

---

## 预期

| 配置项 | 现状 | 目标 |
|---|---|---|
| native_functions | ~2,100 行 | ~200 行（9 lib 组 + 3 primitive 组，一行一函数） |
| awaited_calls | ~450 行 | ~15 行 |
| call_mappings | ~300 行 | ~160 行 |
| corpus | ~60 行 | ~15 行 |
| route_constructors/fields/decls 死行 | ~180 行 | ~40 行 |
| **全文件** | **3,249** | **~750（-77%）** |

## 实施顺序与校验

1. **S1 删死字段**（decls/lib doc/params/from，v2 结论不变）——md5 逐字节兜底。
2. **S2 装配层默认值**（ret/async/method/target，v2 结论不变）——四元组 diff 零差异兜底。
3. **S3 组化 + 名字即键**（本版新增：native_group/awaited 名单/call_mappings 最小行/
   corpus 推导）——**生成标识符集合必须不变**（127/140 推导=现名 + 7 显式例外），
   codegen 两次 md5 逐字节一致作为最终证明；host_kb.rs 字母序列表同步为组序展开序。
4. 护栏：三个 Entry 结构体加 `#[serde(deny_unknown_fields)]`。
5. 不做：拆多文件/include（单一真源）；不推导 `args`（fail-closed）。

## 待确认点

- [ ] lib 组采用**一行一函数**内联形态（sig 行长 140–180 字符）？备选：保持
  `[[host.native_group.functions]]` 子表（每函数 5 行，全文件 ~1,200 行）。
- [ ] `name` 作键名（替代 js_name）？
- [ ] 7 个 rust 例外、1 个 alias 例外、1 个 ctor 例外、call_mappings 6 个 target 例外
  以显式覆盖行保留——是否符合「翻译时直接用 JS 命名」的预期？
