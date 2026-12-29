# 决策：删除 `rhai::Dynamic`，JS 值统一用 `serde_json::Value`

> 状态：**评估定稿 + 二次核实（2026-10-20），建议按 §5 分批落地；P1 需用户拍板 ABI 换代**。
> 落地顺序见 `TODO.md` §9：**P0 → P1 → chain_access A/B/C**（P1 是链收口批次的前置）。
> 起因：2026-10-19「只翻译 Rust」裁决删掉了 Rhai 的翻译/求值层，但**保留了
> `rhai::Dynamic` 类型**（当时的理由：不动已发布的 Host trait ABI）。本文重新
> 评估这一保留决定，结论是**该保留已不成立**——`Dynamic` 现在只承担编组，
> 且被代码实证为一次无意义的 `Value → Dynamic → Value` 往返。
>
> **核实基线（2026-10-20 复测，代码稳定于 T7 `04e4d9d` 之后、对照当前树实测）**：
> - 生成代码：`Vec<rhai::Dynamic>` 签名 **190**；`json_to_dyn(...)` **269** 处；
>   `dyn_to_json(&…)` **241** 处；`src/gen` 共 **326** 个 `.rs`、`rhai` 提及 **661** 处。
> - `crates/js2rust-bridge/src/prelude_native.rs` = **1247** 行、`Dynamic` 相关 **117** 处，
>   其中生成代码**实际调用**的只有 **4** 个函数（`escape` / `unescape` /
>   `encode_uri_component` / `decode_uri_component`）。
> - `crates/js2rust-bridge/src/host_bridge.rs` = **280** 行（`Dynamic` ↔ JSON 双向转换）。
> - 依赖：`rhai = { version = "1.20", features = ["sync", "serde", "metadata"] }`
>   （Cargo.lock 锁 **1.26.1**），`js2rust-bridge` 与 `examples/znpt_graphql` 各声明一次。
>
> 本文与 `TODO.md` 顶部「架构简化裁决」配套：那节删的是 **Rhai 求值层**，
> 本文删的是 **Rhai 类型的最后一处残留**。
>
> **修订记录（2026-10-20 复测）**：初稿基线测于 T4 提交（`da7ee9f`）**之前**；T4
> 新增 `func_control_defense_label_verification_main.rs` 与 `routes_72_route.rs`
> 两个生成文件（+2 文件、+8 签名、+65 处 `rhai` 提及）后已全部重测
> （162/220/206/311/528 → **170/236/212/313/593**）。同时：§2.2「外部零引用」
> 措辞精确化；§2.3 依赖清单补 `serde`；§6 的 `output/` 备注与 §8 的验收基线
> 随工作区清理一并更新。
>
> **二次核实（2026-10-20 晚，对照当前树 `c79c619` 实测）**——数字与改动面修正，
> 落地前以本节为准：
>
> 1. **数字复测**：`Vec<rhai::Dynamic>` 签名 **190** ✅、`dyn_to_json` **241** ✅、
>    `json_to_dyn` 264 → **269**、`rhai` 提及 655 → **661**（`src/gen` 326 文件不变）。
>    `prelude_native.rs` 1247 行 / `Dynamic` 117 处 ✅、`host_bridge.rs` 280 行 ✅。
> 2. **P0 会连带生成器模板**：`prelude_plugin::{encode_uri_component, escape,
>    unescape, decode_uri_component}` 的调用点**不在生成代码里**，而是在
>    `crates/js2rust/src/pipeline.rs`（4 处，生成 `gen/gen.rs` 的模板）。P0 若把形参
>    从 `ImmutableString` 改成 `&str`，这 4 处模板的 `.into()` 依然成立、**零改动**；
>    但**必须显式确认**，否则会漏。
> 3. **P1 的模板处数是 12 处、不是 2 个文件笼统一句**：实测
>    `rust_translator/mod.rs` ×6（`:578/581/584` 与 `:772/777/782` 两组）、
>    `nested_fn.rs` ×6（`:507/510/513/527/530/533`）。
> 4. **§6 漏了 4 个 pipeline.rs 改动点**：Host trait 的 `args: Vec<rhai::Dynamic>` 模板、
>    `BRIDGE_FNS` 白名单（`dyn_to_*` 5 项 + `json_to_dyn`）、生成头的
>    `pub use js2rust_bridge::host_bridge::{…}` re-export 行、以及一处单测样本字符串。
>    漏掉任一都会让生成代码 `use` 失败或单测红。
> 5. **新增 §4.6 / §7.1'：`dyn_to_*` → `json_to_js_*` 的 4 处语义差异表**。这是 P1
>    唯一的真实风险点，原稿只写了「`json_to_js_*` 是现成实现」，没列出差异。
> **修订记录（2026-10-20 终版，代码稳定后复测）**：T5–T7（`604d22f`/`ee4b5b3`/`04e4d9d`）
> 先后新增翻译能力，`src/gen` 涨至 **326** 个 `.rs`，基线最终定格
> **170/236/212/313/593 → 190/269/241/326/661**（末位为二次核实值）。§8 验收基线为 **T7 口径**。
> `prelude_native.rs`（1247 行）与 `host_bridge.rs`（280 行）在 T5–T7 间**未变**，
> 「仅 4 个存活 prelude 函数」「生成代码 `ImmutableString` 0 次」等断言复测仍成立。

---

## 0. 一句话结论

**把 JS 值的运行时表示与 ABI 编组统一到 `serde_json::Value`，删除 `rhai::Dynamic` 及整个 `rhai` 依赖。**

这是一次 **ABI 收敛**，不是架构变更：真正承载 JS 语义的是静态 IR（`JsValue` / `JsType`，
已是纯 Rust 原生），`Dynamic` 只出现在 Host 边界，且其**被实际使用的值域是
`Value` 的真子集**（无 `FnPtr`、无自定义类型）。代价是一次受控的 ABI 换代 +
下游产品仓库的 `impl Host` 同步；收益是摘掉一个重型依赖（含 proc-macro）并消除每次
调用两趟转换。

---

## 1. 背景：值表示其实分两层

「用 `Dynamic` 还是 `Value`」这道题只涉及**外层**：

| 层 | 表示形态 | 与本决策的关系 |
|---|---|---|
| 静态 IR（翻译器内部） | `JsValue { code, ty: JsType }`，`JsType` = `Str/Num/Float/Bool/OptStr/OptNum/Struct/Json/Any/…` | **无关**：纯 Rust 原生，零编组，是现行主力机制 |
| 运行时动态值（Host 边界） | `rhai::Dynamic` ↔ `serde_json::Value` | **正是待决点** |

`JsType::Json` 的注释白纸黑字写着「Dynamic JSON value (`serde_json::Value`)」——
即翻译器**自己**就已经把「动态 JSON」等同于 `Value`，只用 `Dynamic` 做最后的编组信封。

当前 Host trait 的两个「动态」入口是唯一残留：

```rust
// gen/gen.rs（由 codegen 生成的 trait 模板）
async fn run_fn_dyn(&self, name: &str, args: Vec<rhai::Dynamic>) -> Result<serde_json::Value, String>;
async fn verify_func_template(&self, callback: &str, args: Vec<rhai::Dynamic>) -> Result<serde_json::Value, String>;
```

注意其**返回值本来就是 `serde_json::Value`**——参数与返回值类型不对称，
这本身就是「`Dynamic` 是历史遗留」的旁证。

---

## 2. 三条实证：`Dynamic` 现在是纯负担

### 2.1 每次 helper 调用都是一次 `Value → Dynamic → Value` 往返

- 调用方（`func_control_sms_main.rs` 等）序列化成 Dynamic 塞进去：
  `host.verify_func_template("…", vec![json_to_dyn(req.clone())])`
- 被调方（`helper_*`）拿到手**第一件事就是转回 Value**：
  `let orderData: serde_json::Value = args.pop().map(|d| dyn_to_json(&d)).unwrap_or(Value::Null);`

实测规模：**269** 处 `json_to_dyn`（`Value → Dynamic`）+ **241** 处 `dyn_to_json`
（`Dynamic → Value`），**190** 个 helper 签名收 `Vec<rhai::Dynamic>`。
这一层不承载任何语义，净成本 = 每次调用两趟遍历 + 分配（`dyn_to_json` 实为一次
serde 序列化，`json_to_dyn` 再重建一遍）。

### 2.2 唯一「重」的旧模块 `prelude_native.rs` 已 95% 死代码

`prelude_native.rs`（1247 行）原是按 Rhai `#[export_module]` 写的 JS 兼容前奏
（`js_index` / `js_add` / `js_string` / `math_*` / `replace_all` / `js_for_each` /
`js_replace_regex_fn` …），依赖 `FnPtr` + `NativeCallContext` + `Box<EvalAltResult>`。

但「只翻译 Rust」之后，生成代码把这些**直接内联成原生 Rust**（`.to_lowercase()`、
`.chars()`、`.replace()` …）。实测：生成代码里 `ImmutableString` 出现 **0** 次；
`js_index` / `js_add` / `js_truthy` / `index_array` / `js_replace_regex_fn` 等
**在 prelude 之外没有任何调用点**（全仓库仅剩 `harness.rs` 文档注释里的一处
措辞提及，以及 `jsrt/regex.rs` 里同名的 `regex::replace_all` API）。
整个 1247 行里**只剩 4 个函数**被真实调用：

```
gen/gen.rs → prelude_plugin::{encode_uri_component, escape, unescape, decode_uri_component}
```

且每个都只是 `prelude_plugin::f(s.into()).to_string()`——**要的只是函数体，
不需要 Rhai 的装箱**。

### 2.3 依赖面可整体摘除，且部分 feature 已是死配置

`rhai` 同时被 `js2rust-bridge`（运行时 crate）和下游 `examples/znpt_graphql`
声明。其中 `metadata` feature 的注释写明「为已删除的 codegen-time `.rhai` lint 服务」——
**该 lint 已随求值层删除**，feature 成为死配置。删掉 `Dynamic` 即删掉整个 `rhai`
依赖（含 `rhai_codegen` proc-macro），运行时 crate 只剩 `serde` + `serde_json` + `regex` + `smartstring`。

---

## 3. 逐维度对比

| 维度 | `rhai::Dynamic` | `serde_json::Value` | 判定 |
|---|---|---|---|
| 覆盖 JS 值域 | null(UNIT)/bool/i64/f64/string/array/map **+ FnPtr + 任意注册类型** | null/bool/i64/u64/f64/string/array/map | 本项目**只用** Value 的子集 |
| ABI 对称性 | 参数 Dynamic、返回值 Value，**不对称** | 全链路一种类型 | Value 胜 |
| 编组成本 | 每次调用两趟遍历 + 分配 | 直接传值，0 趟 | Value 胜 |
| 依赖 | `rhai` 1.26 + `rhai_codegen` proc-macro | 零新增（已有） | Value 胜 |
| 比较能力 | 1.26 `Dynamic` 无 `PartialEq`，须自写 `js_loose_eq` | `PartialEq` / serde 一等公民 | Value 胜 |
| 克隆语义 | `Arc` 引用计数浅拷（`sync` feature），容器写入触发 COW | 深拷 | 表面对 Dynamic 有利，见 §4.3 |
| NaN / Infinity | `from_float` 可保留 | JSON Number **无法表示**（`from_f64(NaN)` → `Null`） | **Dynamic 唯一真优势**，见 §5.1 |
| `undefined` vs `null` | 都塌成 `UNIT` | 都塌成 `Null` | 无额外损失 |
| 对象键序 | `BTreeMap`（有序） | 默认 `BTreeMap`（有序） | 行为一致，无回归 |
| 整数/浮点区分 | `from_int` / `from_float` | `Number` 保留 i64/u64/f64，`as_i64`/`as_f64` | 等价 |

---

## 4. `Dynamic` 仅存的优势，逐条对号

### 4.1 FnPtr / 一等函数
回调目前**全部走「按名传 `&str`」**（`verify_func_template(callback: &str, …)`），
`FnPtr` 只剩 `prelude_native` 里那段死代码在用（`replace_regex_scan`）。
**❌ 不需要。**

### 4.2 任意 Rust 类型装箱（`Dynamic::from(custom)`）
本语料零使用；生成代码只出现 `Dynamic::from/from_int/from_float/from_bool/UNIT`。
**❌ 不需要。**

### 4.3 `Arc` 浅克隆「更省」
表面成立，但边界处**立刻** `dyn_to_json` 深序列化，净成本反而更高。
**❌ 被抵消。**

### 4.4 NaN / Infinity、超 f64 精度
唯一真实差异。但整条链路本来就以 JSON 为出口（`load()` / `gql()` / host 返回值都是
`Value`），NaN 早已不可达。**⚠️ 需在 §7 显式对齐。**

### 4.5 未来重开 Rhai 求值层
2026-10-19 已拍板「只翻译 Rust」，此路关闭。**❌ 不需要。**

> **小结：被实际用到的能力是 `Value` 的真子集，唯一缺口 NaN 在本项目里已不可达。**

### 4.6 P1 的等价性前提：`dyn_to_*` → `json_to_js_*` 不是纯改名

P1 的机械替换是 `dyn_to_json/dyn_to_i64/dyn_to_str/dyn_to_bool` →
`Value` 直接取值 / `json_to_js_int` / `json_to_js_string` / `json_to_js_bool`。
**这四对函数的边界行为并不完全一致**，逐条列明（这是唯一会静默改变行为的地方）：

| 形参 | 现在（`dyn_to_*`） | P1 后（`json_to_js_*`） | 差异 | 判定 |
|---|---|---|---|---|
| `Value` | `dyn_to_json(&d)` = `to_value(&d).unwrap_or(Null)` | `args.pop().unwrap_or(Null)` | 无（`Dynamic↔Value` 往返无损，已有单测） | ✅ |
| `i64` | `as_int` → `as_float as i64` → **`str.parse()`** → 0 | `Number` → `as_i64`/`as_f64 as i64`；`Bool` → 1/0；`String` → **`trim().parse()`** | ① `bool` 输入：`true`→**0** vs **1**；② 字符串前后空白：`" 12 "`→**0** vs **12** | ⚠️ ②是修正；①只在类型标注错误时可达 |
| `String` | unit→`""`；string→自身；**其它→`Dynamic::to_string()`** | `Null`→`""`；`String`→自身；`Bool/Number`→`to_string()`；**`Array`→`join(",")`**；**`Object`→`""`** | 数组/对象分支不同（`Dynamic::to_string()` 不是 JS 语义） | ⚠️ 新版本更符合 JS；旧版是巧合 |
| `Option<String>` | unit→`None`；其它同上 | `Null`→`None`；其它同上 | 同上 | ⚠️ 同上 |
| `bool` | **严格**：`as_bool().unwrap_or(false)`（字符串 `"x"` → **false**） | **JS truthiness**：`"x"`→**true**、`""`→false、`0`→false、`{}`→true | 语义确实不同 | ⚠️ 新版本更符合 JS |

**结论（写进验收）**：翻译器在参数位是**强类型**的（`JsValue.ty` 决定发
`Dynamic::from_bool` 还是 `from_int`），所以传输值时永远落在同构分支，**4 条差异在
正确产物里不可达**。P1 不要求「生成代码字节一致」（代码必然变），只要求
「**运行时输出一致**」；同时把上表 4 条写进 `js2rust-bridge` 的新单测，
命名为 `value_boundary_coercion_matches_js`，防止以后有人把 `json_to_js_bool`
换成严格比较。

---

## 5. 变更方案（分批）

| 批 | 内容 | 风险 | 可独立提交 |
|---|---|---|---|
| **P0 死代码清理** | 删 `prelude_native.rs` 中不可达函数（保留 4 个存活函数改为普通 Rust，形参从 `ImmutableString` 改 `&str`）；删 `metadata` feature。**不动 ABI、不动生成代码**。连带确认 `pipeline.rs` 那 4 处 `prelude_plugin::{…}(x.into())` 模板仍然编译（`.into()` 对 `&str → &str` 也成立） | 极低 | ✅ |
| **P1 ABI 收敛** | ① Host trait 参数 `Vec<rhai::Dynamic>` → `Vec<serde_json::Value>`（`pipeline.rs` 模板 1 处）；② helper 签名模板 **12 处**（`mod.rs` ×6、`nested_fn.rs` ×6）；③ 12 处 `args.pop().map(\|d\| dyn_to_*())` 换成 Value 取值 / `json_to_js_*`；④ `jsvalue.rs::to_dynamic_expr` → `to_value_expr`（8 分支里 `Json` 只 clone、`Str/Num/Float/Bool/OptStr/OptNum` 直接 `Value::from`，**一半分支消失**）；⑤ `pipeline.rs` 的 `BRIDGE_FNS` 白名单 + re-export 行 + 单测样本；⑥ 删 `host_bridge` 的 `Dynamic` 半（6 个 `dyn_to_*` + `json_to_dyn` + 3 个单测）；⑦ 重生成 + 摘 `rhai` 依赖（2 处 Cargo.toml） | 中（需下游同步） | 建议整批 |
| **P2 收尾** | 清 `Cargo.lock`、摘 `smartstring`（只被 `prelude_native` 的 `ImmutableString` 用）、更新 `CONFIG_GUIDE.md` / 本仓库文档与代码注释里的 `rhai` 措辞 | 低 | ✅ |

**不做什么**：不改 `JsValue` / `JsType` 静态 IR；不改 `json_to_js_*`（Value → 静态
Rust 类型）那半——那正是取代 `dyn_to_*` 的现成实现；不重排生成代码目录结构。

---

## 6. 迁移面清单（逐文件）

| 文件 | 动作 |
|---|---|
| `crates/js2rust-bridge/src/host_bridge.rs` | 删 `json_to_dyn` / `dyn_to_json` / `dyn_to_str` / `dyn_to_i64` / `dyn_to_bool` / `dyn_to_opt_str` 及其 3 个单测；保留 `json_to_js_*` 半。**P1 之后本文件只剩 8 个 `json_to_js_*` + 3 个单测**，chain_access 批 A 就是在这一版上追加链原语 |
| `crates/js2rust-bridge/src/prelude_native.rs` | 仅 4 个存活函数改为普通 Rust（去 `#[export_module]` / `FnPtr` / `NativeCallContext` / `EvalAltResult` 返回），其余删除；`Dynamic` / `ImmutableString` 等 import 清零。1247 行 → 约 60 行 |
| `crates/js2rust-bridge/Cargo.toml` | 摘 `rhai` 依赖与 `metadata` feature；`smartstring` 只被 `prelude_native` 的 `ImmutableString`/`SmartString` 使用（实测无其它引用）→ **P2 一并摘掉** |
| `crates/js2rust/src/pipeline.rs`（**原稿遗漏**） | ① Host trait 模板 `args: Vec<rhai::Dynamic>`（1 处）；② `const BRIDGE_FNS` 里的 `dyn_to_bool/dyn_to_i64/dyn_to_json/dyn_to_opt_str/dyn_to_str/json_to_dyn`（5+1 项）；③ 生成头 `pub use js2rust_bridge::host_bridge::{…}` 的 re-export 行；④ 一处单测样本字符串含 `dyn_to_str` |
| 生成器模板：`rust_translator/mod.rs`（**6 处**）/ `nested_fn.rs`（**6 处**） | helper 签名 `mut args: Vec<rhai::Dynamic>` → `Vec<serde_json::Value>`；12 处 `args.pop().map(\|d\| dyn_to_*())` 换成 `unwrap_or(Null)` / `json_to_js_int` / `json_to_js_string` |
| `rust_translator/expr.rs`（52 处 `Dynamic`） / `stmt.rs`（3） / `env.rs` / `jsvalue.rs`（17） | 参数编组 `c::Dynamic::*` → `serde_json::Value`；`to_dynamic_expr` 改名 `to_value_expr` |
| `rust_translator/jsvalue.rs` | `to_json_value` 保留（值路径的现成实现），`to_dynamic_expr` → `to_value_expr`（8 分支 → 5 分支） |
| `examples/znpt_graphql/src/gen/**` | **重跑 codegen**（勿手改） |
| `examples/znpt_graphql/Cargo.toml` | 摘 `rhai` 依赖 |
| `examples/znpt_graphql/tests/{verify_semantic,host_kb,stmt_lowering_probe}.rs` | 签名同步（`MockHost` / `NoopHost` 已在 `src/gen/runtime.rs` 生成） |
| `../CONFIG_GUIDE.md` | 清「`rhai_*` / `Vec<rhai::Dynamic>` ABI」措辞 |
| **下游产品仓库 `znpt_graphql`（不在本仓库）** | 其手写 `impl Host` 的两个方法签名同步 —— **唯一的外部协调点** |

> `examples/znpt_graphql/output/`（旧 Rhai 层产物，791 个文件）已于 2026-10-20 随
> 工作区清理移除（移入废纸篓），**当前树中已不存在**，不在迁移范围内。
> `.gitignore` 里「legacy output/ dir is retired」的说明文字仍保留。

---

## 7. 风险与必须对齐的语义点

1. **NaN / Infinity**（唯一实质差异）：JS 数值可为 NaN/±Infinity，JSON 不能。
   两个方案都无法在 JSON 出口保留它。建议在 host 边界**显式 `null` 化**并加测试钉住，
   避免依赖 `serde_json::to_value(NaN)` 隐式落 `Null` 的偶然行为。
2. **`undefined` / `null` 的塌陷**：`UNIT` 与 `Null` 语义相同（都表示「缺失」），
   迁移不改变任何可观测行为。
3. **f64 字符串化 parity**：现由 `Dynamic::to_string()` 保证打印 `"3.0"`（
   `prelude_native.rs` 顶部注明），迁移后 4 个存活函数须显式复刻该格式。
4. **对象键序**：`rhai::Map` 与 `serde_json` 默认都是有序 `BTreeMap`，无回归；
   若日后启用 `serde_json/preserve_order` 再单独评估。
5. **下游同步**：本仓库 `src/gen/runtime.rs` 只有 `NoopHost`，真正的 `impl Host`
   在 `znpt_graphql` 产品仓库——ABI 换代必须与它联动，否则编译不过（fail-fast，可接受）。
6. **四对转换函数的边界差异**（§4.6 表）：`dyn_to_i64`/`dyn_to_str`/`dyn_to_bool`
   与 `json_to_js_int`/`json_to_js_string`/`json_to_js_bool` 在
   **bool→int、数组/对象→string、严格 bool vs truthiness** 三处不同。
   类型标注正确时不可达，但**必须补一条 `value_boundary_coercion_matches_js` 单测**
   把新行为钉死，并在提交信息里写明「这三处是有意从『严格』改为『JS 语义』」。
7. **P1 的验收不是「生成代码字节一致」**（代码必然变），而是
   「**运行时输出一致**」+「gate 口径不回归」。原稿 §8 的措辞已按此修正。

---

## 8. 验收标准

- **P0**：`cargo test -p js2rust-bridge` 全绿；生成代码零改动；`rg -c 'metadata' Cargo.toml` 为 0。
- **P1**：
  - `grep -r "rhai" crates/ examples/znpt_graphql/src/gen -g '*.rs'` → **0**；
  - `Cargo.lock` 里 `js2rust-bridge` 与 `znpt-graphql` 的依赖列表移除 `rhai`；
  - **gate 口径不回归**（当前树实测：`Rust translated 317`、`Dropped 75`、
    `dispatch 265 routes + 52 funcs`、`P5a helpers 334/373`、lib probe `138/155`、
    `COMPILED_ROUTE_COUNT = 265`、`manifest.handlers = 317`。
    原稿的 `gate 198/194` 无从复现，**已删除**）；
  - `cargo test -p znpt-graphql`（`verify_semantic` / `host_kb` / `stmt_lowering_probe`）全绿；
  - **功能等价性**：抽 3–5 个代表 route（含 `simplify` 走 helper 调用链的）
    做迁移前后**运行时输出**对比，字节一致（**不是**生成代码字节一致）；
  - **§4.6 的 4 处边界差异**由 `value_boundary_coercion_matches_js` 单测钉住。
- **P2**：`cargo clippy --all-targets -- -D warnings` 零告警；`cargo fmt` 已跑。

---

## 9. 决策记录

- **2026-10-19（前次裁决）**：保留 `rhai::Dynamic` 类型，理由是「不动已发布的 Host ABI」。当时的求值层删除是对的，但「保留类型」的理由**未被后续代码验证**。
- **2026-10-20（本次评估）**：实测证明 `Dynamic` 只承担编组、且为纯往返；被用到的值域是 `Value` 的真子集；唯一缺口 NaN 在本项目不可达。**建议按 §5 分批删除。**
- **2026-10-20（二次核实，AI 复核）**：数字复测（`json_to_dyn` 269 / `rhai` 661）；
  P0 的 `pipeline.rs` 4 处模板调用、P1 的 12 处模板 + 3 个 `pipeline.rs` 改动点补进 §6；
  新增 §4.6 的 4 处边界差异表。**结论不变：P1 值得做**。
- **落地位置（相对其它批次）**：`TODO.md` §9 —— **P0 → P1 → chain_access A/B/C**。
  理由三条：
  1. P1 是**减法**，`host_bridge.rs` 删干净后（只剩 `json_to_js_*`），chain_access
     批 A 往里追加链原语时不会与 `Dynamic` 代码交叉；
  2. P1 会重生成全部产物，之后 chain_access 的 md5 基线是新的，两次改造的 diff 不混；
  3. P1 的「gate 不回归」用**当前** T7 基线（317/75/265+52）一次验完；若先做
     chain_access，P1 的基线要重测一遍。
  反过来「P1 放后面只需一次重生成」的论点**不成立**——重生成本来就是免费的，
  真正的成本在翻译器代码的 12 处模板，早做晚做一样多。

### 未决项（需用户拍板）

1. 是否接受一次 **Host ABI 换代**（需 `znpt_graphql` 产品仓库同步）？
   → **建议接受**：改动仅在产品仓库 `impl Host` 的两个方法（参数 `Vec<Dynamic>` →
   `Vec<Value>`，方法体里原本就要转 Value，改后更简单）。
2. 采纳范围：**仅 P0 死代码清理** vs **P0+P1 全量收敛** vs 暂缓。
   → **建议 P0+P1**：只做 P0 会留下一半转换函数和整个 `rhai` 依赖，收益（摘依赖、
   消 510 处往返）全在 P1。
3. NaN/Infinity 的对外语义：`null` 化（推荐）还是抛错。
   → **建议 `null` 化**并在 `host_bridge` 顶部注明（JSON 本来表达不了）。

> AI生成
