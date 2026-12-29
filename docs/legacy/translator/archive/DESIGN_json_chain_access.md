# 设计：JSON 链式取值的运行时原语收口

> 状态：**方案已确认（2026-10-20 用户拍板四项）+ 二次评估已修订（同日），可执行**。
> 落地顺序见 `TODO.md` §9（批 A 在 drop_rhai P1 之后）。
> **范围**：只针对 **JSON**（`serde_json::Value`）的链式取值与叶子转换。
> **类型化投影链（`chain_from_projection`）保持现有模式，本次不动**。
>
> **四项拍板（2026-10-20）**：
> 1. **命名精简**：所有原语调用名 **1–2 字符**（§3.1 命名表，已全量遮蔽核查）；
> 2. **`|| {}` 回退折叠纳入**（§3.4 → 批 C）；
> 3. **并入现有 `host_bridge`**，不新建 `jsonv` 模块；生成文件按需 `use` 导入，
>    调用点**无包前缀**；
> 4. **P1+P2 合并落地**（§9 批 A）。方案定稿；**批 A 待 drop_rhai P1 之后启动**。
>
> **修订记录（2026-10-20）**：
> - §6.10 新增「短名视同 Rust 关键字」完整整改逻辑（`rust_ident` 三档分派、
>   `r#` 对短名无效的论证、2 处绕过点补漏、fail-fast 门禁）；
> - **`S` 的 `K`/`D` 合并**（用户拍板）：二者遍历语义相同（同为字符串索引），
>   只保留 `K(&str)` / `X(usize)` 两变体；**数值运行时键复用 `X`**——顺带修复了
>   三变体草案 `D(&str)` 无法承载 `Num` 键 `usize` 形态的潜在类型缺口；
> - 保留名集曾 10 → 9：`{g, gm, u, un, ut, j, w, K, X}`（`S` 属类型
>   命名空间，不参与值遮蔽）；**二次评估补 `go` 后回到 10 名**，见下方「二次评估修订」；
> - **基线复测（T5 `604d22f` 落地后）**：T5 新译 5 个文件使样板全面上涨
>   （`and_then` 1380 → **1579**、叶子强转 885 → **1035**、完整包装 561 → **699**、
>   超长行 11 → **17**、体积 3.4 → **3.6 MB**）；**下面三条是历史快照，
>   数字已被「二次评估修订」一节取代，不要再引用**；
> - **基线口径说明（T6 `ee4b5b3` 复测）**：翻译器当时仍在活跃迭代，曾约定「不再
>   逐批刷新快照数字」；
> - **基线终态（代码已稳定，`a2886a4` = T7 后）**：翻译器停止迭代，快照最终刷新
>   一次。复测：`and_then` **1593**（1.7%）、叶子强转 **1038**（1.6%）、完整包装
>   **713**（2.7%）、`.unwrap_or(Null)` **2417**（2.8%）、`>2000` 行仍 **17**、
>   最长行不变（11,935 @ `func_user_trans_main.rs:123`）、**326** 文件 /
>   **75,503** 行 / **3,085,551** 字符。正文数字以本次为准（先前的 T5/T6 快照
>   作历史记录）。
>
> **二次评估修订（2026-10-20 晚，对照当前树 `c79c619` 实测）**——四处实质修正，
> 落地前以本节为准：
>
> 1. **新增 `go` 原语（`Option<&Value>` 入口）**。原方案的 `g` 只吃 `&Value`，
>    但 `json_member_links` 的**全部 4 个调用点**（`finish_chain` 的 `OptJson` /
>    `JsonLeaf` / `JsonFindOpt` / `JsonVec` 分支）基址都是 `Option<&Value>`，
>    `chain_via_json` 的根更是 `serde_json::to_value(&root).ok()`（`Option<Value>`）。
>    §5 第 2/7 项写的「base 化为 `g(..)`」在类型上做不到——必须补一个 Option 入口。
>    §3.1 已加行，§3.2 已加对照。
> 2. **所有 `file:line` 锚点改为符号锚**。上一版行号在 T5–T7 后**全量漂移**
>    （实测 +86 ~ +151 行：`translate_member_chain` 3225→3311、`finish_chain`
>    3622→3720、`build_json_value_chain` 4394→4527、`chain_via_json` 5428→5579；
>    只有 `rust_ident` 仍是 63）。执行时按**函数名**定位，不按行号。
> 3. **「17 条超长行归零」是错的**。逐行实测：17 条里 **9 条主体是 `json!` 宏体**
>    （`prettyplease`/rustfmt 不换行宏体）、**2 条是巨型字符串字面量**
>    （`make_multi_step_order_modification(host, &"{\"cust\":…}")`）、1 条是
>    `format!` 多链插值、其余是 `json!` 内嵌链。链收口最多降 **1 条**。
>    真正的归零手段是 §8 的 `json!` 构造侧改造，已升级为独立批次（`json!` 占
>    **212 KB / 6.9%** 字符，是链样板 3.3% 的两倍）。
> 4. **§9 验收基线原写 `translated 304 / dropped 88 / dispatch 255+49 / gate 198/194`
>    是 T5 之前的旧口径**，与本文头部基线和当前树都不一致；已改为当前实测
>    `317 / 75 / 265+52 / P5a 334`（`gate 198/194` 无从复现，删除）。
>
> 同时把 §6 的等价性要求从 7 条扩到 10 条（新增 `un` 的 `chain_via_json` 逐字对齐、
> 「别拿 `Value::eq` 当 JS `==`」、以及 `&[S]` 临时切片的实测结论）。

> **核心机制四条（2026-10-20 终版，均已在 scratch crate 实测通过）**：
> - `S::K(&String)` 在切片字面量里 coercion 到 `&str`（enum variant 构造是
>   coercion site）；
> - `&[K(&format!(…))]` 的临时键与切片同属一个 full expression，安全；
> - `gm` 的 `cur = cur.get_mut(..)?` 循环重新赋值在 NLL 下可编译；
> - `Option::is_none_or`（1.82+）可用 —— 工具链 **rustc 1.98.1**，
>   `crates/js2rust/src/projection.rs:782` 已在用，无需退化写法。


> **核实基线（2026-10-20，`c79c619` 实测）——本文正文引用数字的唯一来源**：
>
> - 生成产物：`examples/znpt_graphql/src/gen` = **326** 个 `.rs`、**75,503** 行、**3,089,369 字符**（3.09 MB）。
> - JSON 链样板：`and_then(|v| v.get(…))` **1593** 处（占 1.7% 字符）；叶子强转
>   `.and_then(|v| v.as_str()).map(|s| s.to_string())` **1038** 处（1.6%）；
>   `serde_json::to_value(&(…))` **748** 处；`.unwrap_or(serde_json::Value::Null)` **2417** 处（2.8%）。
> - **`json!` 宏体：675 处 / 252 个文件 / 212 KB（占总字符 6.9%）**——单项比上述链样板
>   （合计 3.3%）大一倍，也是超长行的主因（见 §8）。
> - 冗余调用：`.cloned()` **1517**、`.as_deref()` **3151**、`.as_ref()` **1837**、`as_str()` **3111**。
> - 超长行：`>200` 字符 **645** 行、`>500` **232** 行、`>2000` **17** 行，最长 **11,439** 字符
>   （`func/func_user_trans_main.rs:123`）。链样板出现在 **122** 个文件 / **961** 行里。
> - 17 条超长行的构成（逐行分类，§7 收益结论的依据）：**9 条主体是 `json!` 宏体**、
>   **2 条是巨型字符串字面量**（`make_multi_step_order_modification(host, &"{…}")`）、
>   **1 条是 `format!` 内嵌多链插值**（`routes_06cdc`，可被本次改造降到阈值以下）、
>   其余 5 条是 `json!` 里内嵌链。
>
> **与既有决策的关系**：本文不动静态 IR（`JsValue`/`JsType`）、不动 Host ABI、
> 不动 `rhai::Dynamic`（见 `DESIGN_drop_rhai_dynamic.md`）。纯发射层改造。

---

## 0. 结论

**把「JSON 路径遍历」和「JSON 叶子转换」下沉为一组运行时原语，翻译器对任何 JSON
链只发一次调用**：闭包链 → 一次 `g(..)`，多段叶子强转 → 一次 `u/un/ut/j/w(..)`。

预期收益（**已按实测修正**）：链相关样板字符回收约 **5–7%**（体积不是主要目标）；
**1593+ 个闭包归零**；JSON 叶子语义从**6 处发射器收敛到 1 处**；
**超长行只降 1 条**（`routes_06cdc`）——剩下 16 条的根因是 `json!` 宏体与巨型字面量，
不归本次管，见 §8。**原稿「17 条超长行归零」是错的，已撤回。**

---

## 1. 问题

JS 的 `a.b?.[0].c` 在翻译产物里被展开成一段闭包链，且**叶子转换在链尾再叠 2–3 层
适配器**。同一个语义在三套发射器里各写一遍，导致：

1. 表达式冗长、可读性差（病灶见 §1.1）；
2. 存在**实际运行时冗余**：重复 `to_value` 序列化、每次求值构造 `json!({})`、
   不必要的 `.cloned()`；
3. **语义修复点分散**：改一条 JS 语义要动 6 处代码，容易漏改产生行为漂移。

### 1.1 两个典型病灶（真实产物）

```rust
// A —— `|| {}` 回退把链切成两段，每段各带一次 .cloned()；json!({}) 每次求值分配一个 Map
item.get("实名信息").cloned().unwrap_or(serde_json::json!({}))
    .get("实名证件号").cloned().unwrap_or(serde_json::Value::Null).is_null()

// B —— 叶子强转后，末端再包一层 to_value：已经 to_string() 出来的 String 被重新序列化
serde_json::to_value(&(
    order.get("cust").and_then(|v| v.get("name").and_then(|v| v.as_str()).map(|s| s.to_string()))
)).unwrap_or(serde_json::Value::Null)
```

---

## 2. 现状盘点

### 2.1 三条链路，本次只动 JSON 的两条

链式取值的入口是 `translate_member_chain`（`expr.rs`），把表达式拆成
`(root, [ChainLink])` 后由 `finish_chain`（`expr.rs`）按 **root 的 `VarKind`** 分派。

> **定位方式**：本节及以下全部改用**函数名符号锚**，不写行号——上一版的行号在
> T5–T7 之后整体漂移了 86–151 行（见头部修订 2）。在 `expr.rs` 里
> `grep -n "fn <名字>"` 即为准确位置。

| 链路 | root 形态 | 发射器 | 本次 |
|---|---|---|---|
| ① 类型化投影 | `load()` 出的结构体（`order: types::Route159`） | `chain_from_projection` + `StepKind` 机制 | ❌ **不动** |
| ② 动态 JSON | `serde_json::Value` 局部（`await graphql()` 结果、JSDoc 对象） | `build_json_value_chain*` / `json_member_links` / `finish_chain` 的 JSON 分支 | ✅ **纳入** |
| ③ 投影降级 → JSON | 投影根，但字段不在本路由投影树内 | `chain_via_json` / `chain_via_projection_match` | ✅ **纳入**（仅其 JSON 遍历部分；根 `serde_json::to_value(&order).ok()` 与 `match` 分派保留） |

链路 ①的步进形态 `.as_ref().and_then(|x| x.field.clone())`（216 处，0.3%）**原样保留**。

### 2.2 JSON 链的发射点清单

| 位置（符号锚） | 作用 | 现状形态 | 基址类型 |
|---|---|---|---|
| `expr.rs` `build_json_value_chain` | 单/多链 + 3 种叶子 | `root.get("a").and_then(\|v\| v.get("b")).and_then(\|v\| v.as_str()).map(\|s\| s.to_string())` | `&Value` |
| `expr.rs` `json_member_links` | 追加在既有 base 后的后缀 | `.and_then(\|v\| v.get("a")).and_then(\|v\| v.get("b"))` + 叶子后缀 | **`Option<&Value>`** |
| `expr.rs` `json_member_getters` | 纯 getter 段（无叶子尾） | 同上，去尾 | **`Option<&Value>`** |
| `expr.rs` `build_json_value_chain_keep` | 叶子保 `Value`（`.cloned()`） | `…and_then(\|v\| v.get(0)).cloned()` | `&Value` |
| `expr.rs` `build_json_value_chain_ref` | 叶子借 `Option<&Value>` | `…and_then(\|v\| v.get("b"))` | `&Value` |
| `expr.rs` `build_json_value_chain_mut` | 写路径 `Option<&mut Value>` | `.get_mut(…).and_then(\|v\| v.get_mut(…))` | `&mut Value` |
| `finish_chain` 分支 | `JsonValue` / `JsonLeaf` / `CardJson` / `JsonFindOpt` / `JsonVec` | 组装上述函数 + `.length` / `KeyDyn` / truthy 特判 | 混合（后三者是 `Option`） |
| `expr.rs` `chain_via_projection_match` | 动态键降级为 `match` | 各臂内是 JSON 链 | `Option<&Value>`（各臂） |
| `expr.rs` `chain_via_json` | 投影不可见字段降级 | `serde_json::to_value(&order).ok().and_then(\|v\| v.get(…))` | **`Option<Value>`** |
| `jsvalue.rs` `truthy()` | JSON 叶子真值判断 | 依赖 `json_leaf_truthy`（`(keep).unwrap_or(Null).is_null()`） | — |
| `jsvalue.rs` `to_json_value()` | 叶子 → `Value` 的末端转换 | `serde_json::to_value(&X).unwrap_or(serde_json::Value::Null)` | — |
| `jsvalue.rs` `unwrap_str_or_empty()` / `to_display_string()` | JSON 叶子 → 字符串 | `.as_str().unwrap_or("")` | — |
| `stmt.rs` 5 处 `{root}.get(k).cloned().unwrap_or(serde_json::Value::Null)` | extra 解构 ×2 / 对象解构 / 数组解构 / 字段落局部 | 逐键 `get` + clone | `&Value` |

**「基址类型」这一列就是 `go` 原语的由来**：四行标 `Option<&Value>`、一行标 `Option<Value>`，
`g(&Value, …)` 接不上它们。执行时不要试图把 base 摊进路径——`to_value(&order).ok()`
是临时的，摊平就会 E0716。

### 2.3 现状数字小结

| 指标 | 值 |
|---|---:|
| `and_then(\|v\| v.get(…)` | 1593 处 |
| 叶子强转 `.and_then(as_str).map(to_string)` | 1038 处 |
| `serde_json::to_value(&(…)` | **748** 处 |
| `.unwrap_or(serde_json::Value::Null)` | 2417 处 |
| `.cloned().unwrap_or(json!({}))` | 35 处 |
| `json!` 宏（构造侧，**不在本次范围**） | **675 处 / 252 文件 / 212 KB（6.9%）** |
| `>2000` 字符行 | 17 条（最长 **11,439**） |

---

## 3. 方案

### 3.1 运行时原语（并入现有 `host_bridge.rs`，不新建模块）

原语落在 `crates/js2rust-bridge/src/host_bridge.rs`，与既有 `json_to_js_*` 语义相邻
（区别：`json_to_js_*` 是 `&Value → 静态类型`，新原语是链尾形态
`Option<&Value> → Option<T>`）。**所有调用名 1–2 字符**（2026-10-20 拍板）：

| 调用名 | 锚名（文档用） | 签名 | 语义（＝现有形态，逐个对齐） |
|---|---|---|---|
| `g` | `get` | `fn(&Value, &[S]) -> Option<&Value>` | JS `a.b[0].c` 遍历：任一环节缺失/类型不符 → `None` |
| **`go`** | `get_opt` | `fn(Option<&Value>, &[S]) -> Option<&Value>` | **Option 入口**：`o.and_then(\|v\| g(v, path))`。`json_member_links` 的 4 个基址、`chain_via_json` 的 `to_value(&x).ok()` 根都走它。**没有它批 A 做不成**（见 §2.2 末段） |
| `gm` | `get_mut` | `fn(&mut Value, &[S]) -> Option<&mut Value>` | 写路径（`= x` / `push`） |
| `u` | `str_of` | `fn(Option<&Value>) -> Option<String>` | `OptStr` 叶子：非字符串 → `None` |
| `un` | `num_of` | `fn(Option<&Value>) -> Option<i64>` | `OptNum` 叶子（`as_i64` 退化 `as_f64`） |
| `ut` | `text_of` | `fn(Option<&Value>) -> Option<String>` | lib 层 `total=true` 变体：非字符串渲染为 JSON 文本 |
| `j` | `val_opt` | `fn(Option<&Value>) -> Option<Value>` | keep 叶子（＝ `.cloned()`） |
| `w` | `val_of` | `fn(Option<&Value>) -> Value` | `Json` 叶子：缺失 → `Null` |

> **`go` 的命名依据**（`q` 不可用）：实测翻译器闭包参数字母池 =
> `{a,b,c,d,e,el,f,fv,h,i,it,k,l,m,mp,n,o,p,q,r,s,st,t,v,x}`（比上一版多一个 `e`），
> **`q` 在池内**；JS 语料 1–2 字符局部实测 `{i,x,s,t,b,a,at,cs,y}`（`y` 出现 7 次，`z` 0 次）。
> 两池之外 `y`/`z` 虽空但语义不明；`go` 在**两池中都是 0 次**，且与 `g` 同族可读。
> 因此 Option 入口取 **`go`**，`RESERVED` 由 9 名回增为 **10 名**
> `{g, go, gm, u, un, ut, j, w, K, X}`。

路径段类型（类型名只在 `use` 行出现一次）。**`K`/`D` 已合并（2026-10-20 拍板）**：
静态字段与运行时字符串键的遍历语义完全相同（同为 `Value::get` 的 `&str` 索引），
运行时无需区分来源——「键是不是动态」只影响翻译器侧的叶子决策（如
`finish_chain` 的「terminal `KeyDyn` 产出原始 Value」特判（`JsonValue` 与 `CardJson`
两个分支各一处），属 `ChainLink` 内部分类，保留不动），不影响走法：

```rust
pub enum S<'a> { K(&'a str), X(usize) }   // Key(str) / Idx(usize)
```

| 翻译器 `ChainLink` | 发射的运行时段 | 说明 |
|---|---|---|
| `Field(f)` | `K("f")` | 静态字段 |
| `Index(i)` | `X(i)` | 静态下标 |
| `KeyDyn`，键类型 Str / OptStr / VecStrElem / Json / OptNum（`dynamic_key_code` 产出 **String** 表达式） | `K(&(expr))` | `&String` / `&&str` 在构造点 deref 收敛到 `&str`（**已实测**）；生命周期约束见 §6.3 |
| `KeyDyn`，键类型 **Num**（产出 `(expr as usize)`） | `X((expr as usize))` | **数值运行时键复用 `X`**：`K(&str)` 表达不了 `usize` 下标——三变体草案的 `D(&str)` 在此有潜在类型缺口，合并后映射才是全函数 |

**无前缀调用**：生成文件按需在头部导入（翻译器已知本文件是否用到；按需发射，
未用到不发，避免 `unused_imports`）：

```rust
use js2rust_bridge::host_bridge::{S::*, g, go, gm, u, un, ut, j, w};
```

**关键点**：原语只做「遍历 + 逐个复刻的叶子强转」，**不引入新的 JS 语义**。
`&[S]` 是栈上常量切片，**零分配**；`S` 为 `Copy`。命名选择与遮蔽防护的依据见 §6.10。

### 3.2 发射形态对照

| JS | 现在 | 方案后 |
|---|---|---|
| `a.b` | `a.get("b").and_then(\|v\| v.as_str()).map(\|s\| s.to_string())` | `u(g(&a, &[K("b")]))` |
| `a.b.c` | `a.get("b").and_then(\|v\| v.get("c").and_then(\|v\| v.as_str()).map(\|s\| s.to_string()))` | `u(g(&a, &[K("b"), K("c")]))` |
| `a.b.c` 保 `Value` | `a.get("b").and_then(\|v\| v.get("c")).cloned()` | `j(g(&a, &[K("b"), K("c")]))` |
| `x[key].y` | `x.get(&k).and_then(\|v\| v.get("y").cloned())` | `j(g(&x, &[K(&k), K("y")]))` |
| `arr[i].x`（运行时数值下标，`i: i64`） | `arr.get(&(i as usize)).and_then(\|v\| v.get("x")…)` | `u(g(&arr, &[X(i as usize), K("x")]))` |
| `arr[0].x` | `arr.get(0).and_then(\|v\| v.get("x")…)` | `u(g(&arr, &[X(0), K("x")]))` |
| `!(a.b \|\| {}).c` | `a.get("b").cloned().unwrap_or(json!({})).get("c").cloned().unwrap_or(Null).is_null()` | `g(&a, &[K("b"), K("c")]).is_none_or(\|v\| v.is_null())` |
| 叶子 → `Value` | `serde_json::to_value(&(X)).unwrap_or(Null)` | `w(g(&a, &[…]))` |
| Option 基址（find 结果 / JsonLeaf keep / `Vec<Value>` 元素）<br>`x.as_ref().and_then(\|v\| v.get("f")).and_then(\|v\| v.as_str())…` | 后缀拼在 `.as_ref()` 之后 | `u(go(x.as_ref(), &[K("f")]))`，keep 形态 `w(go(x.as_ref(), &[…]))` |
| `chain_via_json` 根（投影降级）<br>`to_value(&order).ok().and_then(\|v\| v.get("f")).cloned()` | 6 层 `.and_then` | `w(go(serde_json::to_value(&order).ok().as_ref(), &[K("f")]))`<br>（`.ok()` 后先 `.as_ref()` 再入 `go`，避免摊平临时值） |

> `Option::is_none_or`（Rust 1.82+）仓库内已在用（`projection.rs:782`）；如需兼容更早工具链可退化为 `.map_or(true, |v| v.is_null())`。

### 3.3 叶子转换收口

现有 JSON 叶子转换散落在 6 处（`build_json_value_chain` / `json_member_links` /
`chain_via_json` / `jsvalue.rs::to_json_value` / `to_display_string` / `truthy`）。
方案后**统一由 `u/un/ut/j/w` 提供**，`JsValue` 只记录叶子种类（`OptStr` / `OptNum` /
`Val` / `Text`），发射侧调一个函数。

### 3.4 `|| {}` 回退折叠（已确认纳入，批 C）

`(a.b || {}).c` 对**只读访问**与 `a.b.c` 等价（空对象里没有 `c`）。
翻译器识别 `LogicalExpression(||)` + 对象字面量回退时折成单条路径，可一次消掉
mid-chain `.cloned()`、`json!({})` 分配，以及同一表达式被写两遍的重复求值。

---

## 4. 范围边界

| | 项 |
|---|---|
| ✅ **纳入** | 所有对 `serde_json::Value` 的**路径遍历**与**叶子转换**：§2.2 清单全部 |
| ✅ **纳入** | `chain_via_json` / `chain_via_projection_match` 的 **JSON 遍历部分**（root 与 `match` 分派保留） |
| ✅ **纳入** | `jsvalue.rs` 中 `JsType::Json` / `OptJson` 相关的叶子与真值分支 |
| ✅ **纳入** | §3.4 `\|\| {}` 回退折叠（2026-10-20 拍板） |
| ❌ **不纳入** | `chain_from_projection` 的类型化步进、`StepKind` 机制、`.as_ref().and_then(\|x\| x.f.clone())` 形态 |
| ❌ **不纳入** | 静态 IR（`JsValue` / `JsType` 定义）、Host ABI、`rhai::Dynamic` |
| ❌ **不纳入** | `VarKind::Str` / `SplitPair` 等非 JSON 分支的既有形态 |
| ❌ **不纳入** | `json!` 巨型对象字面量改为 `Map` 构建（见 §8 关联项，需另行决策） |

---

## 5. 逐发射点改造清单

| # | 文件 · 符号锚 | 改法 |
|---|---|---|
| 1 | `expr.rs` `build_json_value_chain` | 主体改为 `g(&root, &[…])`；叶子改为 `u`/`un`/`ut`/`j` |
| 2 | `expr.rs` `json_member_links` | **改签名为 `(base_expr, links, keep, total)`**，直接产出 `u(go(<base>, &[…])))` / `w(go(…))` / `j(go(…))` 整式。不能只是「后缀续接」——4 个调用点的 base 是 `Option<&Value>`，`g` 接不上；也不要把 base 摊进路径（会 E0716） |
| 3 | `expr.rs` `build_json_value_chain_keep` | → `j(g(..))` |
| 4 | `expr.rs` `build_json_value_chain_ref` | → `g(..)`（直通） |
| 5 | `expr.rs` `build_json_value_chain_mut` | → `gm(..)`；保留 `links.is_empty()` 时的 `Some(&mut root)` 分支 |
| 6 | `finish_chain` 的 `JsonValue` / `JsonLeaf` / `CardJson` / `JsonFindOpt` / `JsonVec` 五个分支 | `.length` 特判改用 `g(..)`/`go(..)` + `.and_then(as_array)`；`KeyDyn` 按键类型映射（字符串键 `K(&(expr))`、数值键 `X(..)`，见 §3.1 表）；`json_leaf_truthy` 改用 `is_none_or(is_null)` |
| 7 | `expr.rs` `chain_via_json` | 保留 `to_value(&root).ok()` 根，根改 `.ok().as_ref()` 后入 `go`；`OptNum` 叶子**逐字**复刻 `v.get(k).and_then(\|v\| v.as_i64().or_else(\|\| v.as_f64().map(\|f\| f as i64)))`（§6.2 新增） |
| 8 | `expr.rs` `chain_via_projection_match` | 保留 `match` 分派，各臂换 `go`/`g` |
| 9 | `jsvalue.rs` `truthy()` / `unwrap_str_or_empty()` / `to_json_value()` / `to_display_string()` | JSON 分支改为引用原语（或改为直接由发射侧产出，不再包 `to_value`） |
| 10 | `stmt.rs` 5 处 `{root}.get(k).cloned().unwrap_or(Null)` | → `w(g(&root, &[K(k)]))`（extra 解构 ×2 / 对象解构 / 数组解构 / 字段落局部） |
| 11 | `crates/js2rust-bridge/src/host_bridge.rs` | 原语 + 路径段类型 `S` 并入此模块（不新建 `jsonv`）；生成器按需发射 `use js2rust_bridge::host_bridge::{S::*, g, go, gm, u, un, ut, j, w};`。**注意前置**：drop_rhai P1 会先删掉本模块的 `Dynamic` 半，批 A 在这个已瘦身的模块上加 |
| 12 | `crates/js2rust-bridge/**` 单测 | `g/go/gm/u/un/ut/j/w` 每个的边界（非字符串→None、缺失→Null、total 变体、Option 入口、运行时键两种形态 `K(&..)` / `X(..)`）+ **4 条机制实测**（`&String` coercion、临时键同表达式、`gm` 循环可变借用、`is_none_or`）钉死 |
| 13 | `expr.rs` `rust_ident` + `verify` 结构检查 | **短名视同 Rust 关键字**（§6.10）：三档分派 + `RESERVED` 编译期常量数组（**10 名** `{g, go, gm, u, un, ut, j, w, K, X}`）+ 2 处绕过点补漏（解构参数的 `local`、split-pair 双侧绑定/引用）+ fail-fast 门禁断言「生成代码中不存在值为 `RESERVED` 成员的 `let` 绑定 / `fn` 参数 / 闭包参数」 |

---

## 6. 语义等价性要求（最容易出偏差的地方）

1. **`str_of` 必须返回 `None` 而非 `""`**：非字符串叶子（数字/对象/数组）在现有
   `.as_str()` 下是 `None`。任何「顺手返回空串」的写法都会改变真值与比较结果。
2. **`total=true`（lib 层）变体必须保留**：`build_json_value_chain` 的 `total` 分支
   会把非字符串叶子渲染为 JSON 文本（B1 的语义，`res.incr`/`res.lrange` 依赖它）。
   **routes 侧保持 `total=false`，不得因本次改造统一成 `true`。**
3. **`KeyDyn` 生命周期（已实测，不再是隐患）**：`K(&k)` 里
   - `k: String` → `&String` 在 variant 构造处 coercion 到 `&str` ✅
   - `k` 是 `&format!(…)` 临时值 → 与 `&[S]` 切片同属一个 full expression，
     drop 在语句末 ✅
   由此得出一条**硬约束**：`g/go/gm` 的 `&[…]` 切片**只允许在单个表达式内构造**，
   不得先 `let path = &[K(&k)];` 再跨语句使用（E0716）。批 A 的发射器天然满足，
   但**单测要钉住这一点**，别在后续重构里把 path 提出来复用。
4. **`|| {}` 折叠的边界**：只对**只读**访问成立。必须扫描回退结果是否被写入
   （`(a.b || {}).c = 1`）或被当作值整体返回；**不确定则不折**。
5. **`get` 与 `pointer` 的区别**：本方案**不用** `Value::pointer`（JSON Pointer 需要
   `/`、`~` 转义，且表达不了运行时键），保持与 `.get()` 逐一对应的语义。
6. **`Option<&mut Value>` 路径**：`get_mut` 必须与现有 `get_mut` 链的借用收窄行为一致
   （现有 `build_json_value_chain_mut` 的 `Some(&mut root)` 空链分支要保留）。
   已实测 `let mut cur = v; for s in path { cur = match s { … cur.get_mut(..)? … } }`
   在 NLL 下可编译。
7. **`un` 必须逐字复刻 `chain_via_json` 的数值叶子**：那条路径现在发的是
   `v.get(k).and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))`。
   `un` 的文档措辞「`as_i64` 退化 `as_f64`」如果实现成 `.as_i64().or(as_f64 as i64)`
   就漏了**浮点截断**这一支（`1.9` 必须得 `1` 而不是 `None`）。批 B 切换时按上式对齐。
8. **不要用 `Value` 的 `==` 当 JS 的 `==`**：`Dynamic` 删掉后 `Value` 有 `PartialEq`，
   但 `Value::from(1) == Value::from("1")` 是 `false`，JS `1 == "1"` 是 `true`。
   现有的 `js_loose_eq` 语义**必须保留**，本次改造不碰比较运算，别顺手「简化」。
9. **`u`/`w` 与 `to_json_value` 的等价性**：`to_json_value()` 是
   `to_value(&X).unwrap_or(Null)`，对 `Option<String>` 得 `String`/`Null`；
   `w(Option<&Value>)` 是 `clone().unwrap_or(Null)`，得 `String`/`Null` ✅ 等价。
   差别只在**当 X 是 i64/f64 时**：`to_value(&1.9)` 保留 `1.9`，而 `w` 直接搬 Value
   里的原值 —— 也一致。**唯一不等价处**：`to_value(&f64::NAN)` → `Null`，
   而 JSON 里本来就没有 NaN，故不可达（与 drop_rhai §7.1 同一条结论）。
10. **短名遮蔽防护（1–2 字符命名的硬前提）**：调用名一旦被局部/闭包参数遮蔽，
   被遮蔽处 `g(..)` 就变成「调用一个 `Value`」的编译错误。全量核查（2026-10-20 二次复测）：
   - 翻译器发射的闭包参数字母池 =
     `{a,b,c,d,e,el,f,fv,h,i,it,k,l,m,mp,n,o,p,q,r,s,st,t,v,x}`——注意 **`q` 在池内**，
     所以 Option 入口不能叫 `q`；
   - JS 语料 1–2 字符局部 = `{i,x,s,t,b,a,at,cs,y}`（`y` 出现 7 次、`z` 0 次）；
   - 两池之外可用的单字符只剩 `g,u,j,w,z`；`go` 在两池中**均为 0 次**；`K/X` 靠
     大小写隔离且生成代码/语料中无同名标识符。
   最终集 `{g, go, gm, u, un, ut, j, w, K, X}` 与两池交集均为空 → **当前语料零改名**。

   **整改逻辑（2026-10-20 补充：短名视同 Rust 关键字，禁止占用）**

   保留名集 `RESERVED`（值命名空间）＝ `{g, go, gm, u, un, ut, j, w, K, X}`（**10 个**；
   上一版合掉 `K`/`D` 后是 9 个，二次评估补 `go` 后回到 10 个）。
   **`S` 不列入**：枚举类型名与局部分属不同命名空间，`let S` 不遮蔽 `enum S`，
   且 `S` 只在 `use` 行出现一次。

   接入点＝现有的关键字逃逸唯一入口 `rust_ident()`（`expr.rs:63`），升为三档：

   | 命中 | 处理 | 理由 |
   |---|---|---|
   | Rust 严格关键字 | `r#name`（现状不变） | 关键字不可能被 `use` 导入，raw 拼写不撞任何符号 |
   | `RESERVED` 成员 | **改名** `g → g_`（确定性后缀；同作用域已存在字面 `g_` 时继续追加 `_` 直到不冲突） | **`r#` 对短名无效**：raw 与非 raw 拼写指向同一符号（`r#g` ≡ `g`），逃不掉 `use` 进来的 `g`——必须真正换名 |
   | 其它 | 原样 | — |

   配套四条不变量（批 A 落地）：

   1. **作用域键不变**：JS 名仍是 Scope 的键（与现关键字处理一致）；所有引用
      经 `rust_ident` 二次映射 → 改名自动一致。已核实 `rust_ident` 调用
      **138 处**（stmt 71 / expr 61 / mod 3 / nested_fn 2 / lib_fn 1）覆盖
      绑定与引用主路径；新增发射路径必须走它，由第 4 条兜底。
   2. **绕过点补漏（整改必做，已实测存在两处）**：
      - **解构参数**：`local` 取自 JS 名后**未经映射**直接填 `let mut {local}`
        （`translate_route_signature` / `emit_hoisted` 一带的多处发射点）；
      - **split-pair 双侧**：绑定侧 `format!("{name}{}", part.suffix)` 与引用侧
        `format!("{}{}", root, p.suffix)` **须同步**改为填 `rust_ident(&name)` 的
        结果，两侧保持同一构造，否则改名后引用失联。
   3. **闭包参数字母池**：发射器新增硬编码闭包参数字母时，必须取
      `RESERVED ∪ 现有字母池` 之外；`RESERVED` 在 `rust_ident` 旁以编译期
      常量数组定义（紧邻 `RUST_STRICT_KEYWORDS`），不再是散落的约定。
   4. **门禁断言（fail-fast）**：`verify` 结构检查新增——生成代码中不存在
      任何值命名空间下名为 `RESERVED` 成员的 `let` 绑定 / `fn` 参数 /
      闭包参数；命中即 codegen 失败（构建期暴露，非评审期）。

   当前语料实证：`data/js` 中无任何 `RESERVED` 命名的局部（两池交集为空），
   故本机制对现网产物**零影响**，纯属未来语料的防撞网。

---

## 7. 收益预估

| 项 | 现状（实测） | 方案后 | 依据 |
|---|---|---|---|
| 链样板字符 | 3.3%（`and_then` 1593 + 叶子 1038） | 约 1–1.5% | 全部折成 `g/go` 单调用 |
| 产物体积 | 3,089,369 字符 | ≈ 2.9 M（回收 5–7%） | 上述占比 |
| `>2000` 字符行 | 17 | **16**（只有 `routes_06cdc` 的 `format!` 多链插值这条会降） | **逐行分类实测**：9 条是 `json!` 宏体、2 条是巨型字符串字面量、5 条是 `json!` 内嵌链 —— **本次动不了** |
| 闭包数量 | 1593+ | **0** | 全部改为单次函数调用 |
| 运行时冗余 | 重复 `to_value`、每次 `json!({})` 分配、多余 `.cloned()` | 消除 | §1.1 病灶 A/B |
| JSON 叶子语义修复点 | 6 处 | **1 处** | §3.3 |
| 编译期 | 未测 | 未测 | **不承诺**（闭包减少理论上降低单态化，但没量过） |

**三点注意**：
1. **体积回收只有 5–7%，不是数量级**。真正的价值在闭包清零、冗余分配消除、
   语义修复点收敛。若目标是「大幅缩短代码量」，期望需要下调。
2. 超长行**不是**链样板造成的，`json!` 宏体才是（见 §8）。谁承诺「超长行归零」
   谁就得先做 §8。
3. 按字符计，`json!` 改造（6.9%）的收益是链收口（3.3%）的**两倍**；按「语义修复点
   收敛」计，链收口更重要。两者互补，不是一个替代另一个。编译期收益未实测，不承诺。

---

## 8. 关联项：`json!` 构造侧收口（**升级为独立批次 N6**，本次仍不做）

原先只把这当成「一条超长行」的特例；二次实测后它其实是**比链收口更大的目标**：

| 指标 | 实测 |
|---|---|
| `json!` 出现 | **675 处 / 252 个文件** |
| 占用字符 | **212 KB / 3,089 KB = 6.9%**（链样板合计只有 3.3%） |
| 造成的 `>2000` 字符行 | **9 / 17**（另 5 条是 `json!` 内嵌链） |
| 宏内嵌的 `to_value(&(x)).unwrap_or(Null)` | 748 处里的大部分 |

**为什么格式化救不了它**：`json!` 的入参是 token tree，
`prettyplease` / rustfmt 一律不对宏体换行，所以只能改发射形态。

**实际改法（N6 已落地）**：对象字面量 → `o([(k, v), …])` 调用，而不是块表达式 + `Map::insert`

```rust
// 之前
let params: serde_json::Value = serde_json::json!({"a": (to_value(&(a)).unwrap_or(Null)), …});
// 之后
let params: serde_json::Value = o([("a", sv(&(a))), …]);
```

两处偏离原方案，都是实测后改的：

1. **`o` 而不是块表达式**。`o` 是新增原语（`host_bridge::o<const N>([(&str, Value); N])`），
   作用是**让 rustfmt 能换行**：宏 token 树它不碰，普通调用它按 100 列折。块表达式同样能折，
   但每个属性多出 `let mut m` / `serde_json::Value::Object(m)` 的样板和 4 行缩进，
   字符与行数都更差。`o([])` 顺带替掉了 234 处空对象。
2. **`sv(&x)` 叶子原语**。原 emit 是 `(serde_json::to_value(&(x)).unwrap_or(Null))`，
   60 字符/属性，正是 `(key, value)` 元组撑破 100 列的主因。收成 `sv`（`to_value` 失败才给 `Null`）
   后一行放得下，元组不再被拆成 5 行。

**关键语义点（踩过一次）**：`serde_json::json!` 对普通表达式是**按引用**序列化的
（`to_value(&$expr)`），不是 move。所以 `json!({"k": filePath})` 之后 `filePath` 仍可用；
直接写 `("k", filePath)` 会 move，编译报 E0382。因此 `JsType::Json` 叶子也必须走
`sv(&(..))`，不能直传。

**字符量：不降反升，原预估作废**。实测 2,889,363 → 3,063,087（**+6.0%**），行数
71,022 → 78,648（+10.7%）。原因是这笔改造本质上是**把横向字符换成纵向缩进**：
`json!` 把所有 token 压在一行里最省字节，能换行的形态必然更贵。N6 真正买到的是
「超长行 12 → 5」和「对象字面量可 diff」，不是字符量。原先那句
「6.9% → ~4%」按「`json!` 自身占用字符归零」理解才成立（现在确实是 0），按总字节理解是错的。

**与本次的关系**：批 B 把叶子 → Value 的发射收口成 `w`/`j` 之后，N6 才能一次写对
（否则要先发 `to_json_value(..)`、N6 再改一遍）。**这就是批 A/B 排在 N6 之前的唯一理由**，
不是技术依赖。

**风险**：字面量可以出现在任意位置（`let` 初始化、实参、返回值、数组元素、嵌套）。
调用表达式在所有这些位置都合法；`o([..])` 的参数按书写顺序求值，与 JS 对象字面量
逐属性求值同序（`Map::insert` 的重复键取最后一个，也与 JS 一致）。嵌套字面量自底向上转换。

**副产品（N6 顺手修掉的 3 个真 bug）**：

- **闭包参数不转义**：7 处 arrow 回调发射把 JS 形参名直接当 Rust binder 用。语料里有个
  `o => …`，一旦 `o` 成了导入原语，binder 与函数名就撞了。改成 `js_param`（作用域键）
  / `param = rust_ident(&js_param)`（发射文本）双轨。
- **链根不转义**：`finish_chain` 用 JS 名拼 `g(&(o), ..)`，同一个 `o` 会在闭包里解析成函数项。
  入口统一 `let root = rust_ident(js_root)`，作用域查表仍用 JS 名。
- **框架文件被 `cargo fmt` 反改**：`src/gen/gen.rs|dispatch.rs|runtime.rs` 原先把布局交给
  prettyplease、刻意跳过 rustfmt。`examples/znpt_graphql` 加了 `src/lib.rs` crate root 之后
  这三个文件进了 cargo target，`cargo fmt --all` 每次都要重排它们 → 与 codegen 产物打架。
  现在 codegen 一并 rustfmt，两步字节一致（`framework check` 的 syn parse 断言保留）。

---

## 9. 分批落地与验收

| 批 | 内容 | 风险 | 可独立提交 |
|---|---|---|---|
| **A（= 原 P1+P2，合并落地）** | §3.1 原语（含 **`go`**）入 `host_bridge` + 单测（§5 第 12 项）+ §6.10 保留名防护（§5 第 13 项）+ §5 第 1–5 项（五个 `build_json_value_chain*` / `json_member_links` 换原语）+ 重生成。<br>**前置：drop_rhai P1 已落地**（`host_bridge` 已删掉 `Dynamic` 半） | 中 | ✅ |
| **B（= 原 P3）** | §5 第 6–10 项：`finish_chain` 五分支、`chain_via_*`、`jsvalue.rs`、`stmt.rs` 5 处 | 中 | ✅ |
| **C（= 原 P4，已确认纳入）** | §3.4 `\|\| {}` 回退折叠（含只读性扫描） | 中 | ✅ |

**验收（按当前树口径）**

- `cargo test -p znpt-graphql`（`verify_semantic` / `host_kb` / `stmt_lowering_probe`）全绿；
- **gate 基线不回归**：`Rust translated 317` / `Dropped 75` /
  `dispatch 265 routes + 52 funcs` / `P5a 334/373` / codegen md5 变化但两次一致；
- **功能等价性**：抽 3–5 条路由（含 `chain_via_json` 降级路径与 `KeyDyn` 路径各一），
  迁移前后**运行时输出字节一致**；
- **批 A 专项**：`json_member_links` 的 4 个调用点全部走 `go`；
  `grep -ro 'and_then(|v| v.get(' src/gen | wc -l` 从 **1593** 显著下降；
- 量化对比：产物体积、`awk 'length>2000'` 计数（预期 17 → 16）、上述 `and_then` 计数；
- `cargo fmt` + `cargo clippy --all-targets -- -D warnings` 零告警；
- `js2rust-bridge` 新原语单测覆盖 §6 的 **10 条**等价性要求；
- **保留名门禁生效**：生成代码中不存在任何名为 `{g,go,gm,u,un,ut,j,w,K,X}` 的
  `let` 绑定 / 闭包参数（§6.10 断言通过）。

---

## 10. 决策记录

- **2026-10-20（用户拍板，四项全部落定，方案定稿）**：
  1. **命名精简**：所有原语调用名 **1–2 字符**——`g`/`gm`/`u`/`un`/`ut`/`j`/`w` +
     路径段 `K`/`X`（类型 `S`），命名选择依据与遮蔽防护见 §6.10；
  2. **`|| {}` 回退折叠纳入**（原待确认项 2），落地为批 C；
  3. **并入现有 `host_bridge`**（原待确认项 3），不新建 `jsonv` 模块；生成文件按需
     `use js2rust_bridge::host_bridge::{S::*, g, go, gm, u, un, ut, j, w};`，调用点无包前缀；
  4. **P1+P2 合并**为批 A（原待确认项 4）；
  5. ~~**方案确定，暂不执行**——落地时机另行启动。~~ **（已被下方二次评估取代：
     方案转可执行，顺序见 `TODO.md` §9。）**
- **2026-10-20（二次补充，用户拍板）**：`S` 的 `K`/`D` **合并**为单一 `K(&str)`
  （二者遍历语义相同，同为字符串索引）；**数值运行时键复用 `X(usize)`**
  （`dynamic_key_code` 对 `JsType::Num` 产出 `(expr as usize)`，
  三变体草案的 `D(&str)` 无法承载该形态——合并顺带修复此类型缺口）；
  当时保留名集 10 → 9，`RESERVED = {g, gm, u, un, ut, j, w, K, X}`。
- **2026-10-20（二次评估，AI 复核 + 实证）—— 四处修正，方案转为可执行**：
  1. **补 `go`**（Option 入口）。原方案漏了 `json_member_links` 的 4 个 `Option<&Value>`
     基址与 `chain_via_json` 的 `Option<Value>` 根 —— 缺它批 A 无法开工。
     `q` 因落在闭包参数字母池内被排除，`go` 两池皆空，保留名集回到 **10 名**。
  2. **行号锚点全部废除**，改函数名符号锚（旧行号漂移 86–151 行）。
  3. **撤回「17 条超长行归零」**：逐行分类证明主因是 `json!` 宏体（9 条）与巨型字符串
     字面量（2 条），链收口只降 1 条。`json!` 改造升为独立批次 N6（6.9% 字符，是链的 2 倍）。
  4. **验收基线从 T5 前的 304/88/255+49 改为当前 317/75/265+52**，删掉无法复现的
     `gate 198/194`。
  另：§6 从 7 条扩到 10 条（`un` 逐字对齐、`Value::eq ≠ JS ==`、`&[S]` 单表达式约束），
  四条机制假设（`&String` coercion / 临时键 / `gm` 循环可变借用 / `is_none_or`）已实测。
- **落地顺序**：`TODO.md` §9 —— drop_rhai P0 → **P1（前置）** → 本批 A → B → C → N6。
- 原 §10 的四项待确认项已全部关闭，无遗留未决项。