# P0 语义探针结论（表达式级降级前置实证）

> 状态：**已完成**（2026-10-16，任务 #62）。探针文件 `examples/znpt_graphql/tests/expr_defer_semantics.rs`，
> 16/16 绿。探针跑的是**引擎语义**（`new_rhai_engine()` + `ExprRuntimeBuilder`，与产物同一求值路径），
> 不是翻译器发射形态——垫片在翻译期发射（P1/P2），这里固化的是垫片必须纠正的基准事实。
>
> 上游设计：`DESIGN_expr_fallback_detail.md` §5（探针清单）/ §4.8（禁用形态）。
> **改任一探针断言必须同 commit 更新本文档对应行。**

## 1. 逐条结论

| # | 语义点 | JS 期望 | Rhai 实测（1.26.1） | 一致？ | 处置 |
|---|---|---|---|---|---|
| 1 | `1 / 2` | `0.5` | `0`（INT/INT 截断） | ✗ | **垫片 `js_div`**（prelude 尚无此 fn；translator 现直发 `/`） |
| 2 | `7 / 2 * 2` | `7` | `6`（两次截断） | ✗ | 同上 |
| 3 | `"a" + 1` / `1 + "a"` | `"a1"` / `"1a"` | `"a1"` / `"1a"`（**两序原生拼接**） | ✓ | 无需强制垫片；§4.8 原"字符串 + 混合即垫片"判定**降级**为仅特例（见 #4/#7 与 §3） |
| 4 | `[1] + 1` | `"11"` | 运行时报错（无 array+int） | ✗ | **垫片**，且 `js_add` 现有 string-fallback 不够——它会给 `"[1]1"`，垫片须按 JS `Array::toString`（`join(",")`）特判 |
| 5 | `0.1 + 0.2` | `0.30000000000000004` | 同（双方 IEEE-754 f64） | ✓ | 无需 |
| 6 | `null == undefined` | `true` | `js_eq((), ()) == true` | ✓ | 固化 |
| 7 | `null + 1` | `1`（Number） | 裸 `() + 1` **报错**；`js_add((), 1)` 返回**字符串** `"1"` | ✗ | **垫片**：`js_add` 本体须把 unit 特判为 Number `1`（现 fallback 走字符串化，类型错） |
| 8 | `"" == false` | `true`（`ToNumber("")==0`） | `js_eq("", false) == false`（**真偏差**） | ✗ | **垫片**：`dyn_eq` 缺 string↔bool 阶梯（已有 int↔string、bool↔int），须补 JS ToNumber 宽松相等阶梯；补齐前 L2/L3 拒绝该形态 |
| 9 | `typeof null` / `typeof undefined` | `"object"` / `"undefined"` | `type_of(())` 单值（Rhai `"()"`），两态不分 | ✗ | **垫片 `js_typeof`**（或 P1 定夺：结果参与分支判断的 `typeof` 直接拒绝） |
| 10 | `Object.keys({b:1,a:2})` | `["b","a"]`（插入序） | `["a","b"]`（BTreeMap 排序） | ✗ | **禁用清单**（原判据保留）：键序参与比较/索引/拼接的子树拒绝降级 |
| 11 | `[1,2,3].includes("1")` | `false` | `"1" in [1,2,3] == false`（`in` 不跨类型） | ✓ | 固化 |
| 12 | `parseInt("08")` | `8`（ES5+ 十进制） | `js_parse_int("08") == 8` | ✓ | 固化 |
| 13 | `"abc".charCodeAt(1)` | `98` | 运行时报错（无此方法） | ✗ | **垫片 `js_char_code_at`**（UTF-16 码元 0..=65535，可含 lone surrogate）；落地前 L2/L3 拒绝 |
| 14 | JSON 跨层往返（`json_to_dyn` → 读 `.x` → `dyn_to_json`） | 值保持 | 对称、值精确 | ✓ | 固化（回归护栏） |
| 15 | Date 入参（ms）跨层往返 | i64 精确 | i64 进出精确（无 f64 加宽）；`parse_date_ms` 无时区串按 UTC 墙钟解析是 **host 契约**（verify_semantic 的 Date sanity 段固化） | ✓ | 固化 |
| 16 | 降级单元内 `throw` | 可被 try/catch 捕获 | `Err(ErrorRuntime)` 携带原值冒泡 | ✓（引擎半边） | 固化；**catch 半边是 P2 契约**（`fallible_call` + break label），产物级用例随 P2 落 |

## 2. 对 §4.8 禁用清单的回填

实测后清单分三档（取代 §4.8 原表的"处置"列）：

**垫片覆盖（不停机，P1/P2 落垫片后放开）**

| 形态 | 判据 | 垫片 |
|---|---|---|
| 整数除法 / 取模 | `op ∈ {/,%}` 且两侧非 Float | `js_div`（**尚不存在**，随垫片补） |
| `+` 的 null / array / bool 特例 | `op ==` 且一侧为 unit/array/bool | `js_add` **本体需先修**（unit→Number 1；array→`join(",")`；bool→Number），否则发射反而引入 #7/#4 的类型偏差 |
| `typeof` | `UnaryExpression typeof` | `js_typeof`（返回 `"object"`/`"undefined"`/… JS 值）；或直接拒绝（P1 定夺） |
| `charCodeAt` | 方法名 `charCodeAt` | `js_char_code_at`（UTF-16 码元语义） |
| string↔bool 宽松相等 | `js_eq` 两参类型为 string/bool 交叉 | `dyn_eq` 补 ToNumber 阶梯 |

**禁用（拒绝降级，静态拦截）**

| 形态 | 判据 | 理由 |
|---|---|---|
| 对象键序敏感 | 子树含 `Object.keys/values/entries` 且结果参与比较/索引/拼接 | Rhai BTreeMap 排序（#10 实证） |
| RegExp 状态（`g`/`lastIndex`） | 带 `g`/`y` 字面量被 `.test/.exec` 复用 | 状态跨调用不可保持 |
| 位运算 / 大整数 | `op ∈ {&,\|,^,<<,>>,>>>}` | Rhai i64 vs JS ToInt32 |
| 引用别名 | 同一对象局部 `a = b` 后又改其一 | 值语义（语料未发现） |
| `eval` / `new Function` / `.prototype` | 直接判据 | 无对应语义 |

**无需（实测一致，直接放行）**

| 形态 | 证据 |
|---|---|
| 字符串 + 数字/混合拼接（两序） | #3 实测 `+` 原生即 JS 语义 |
| f64 加法 | #5 |
| `null == undefined`、`includes` 跨类型、`parseInt("08")` | #6/#11/#12 |
| JSON 往返、Date ms 往返、`throw` 冒泡 | #14/#15/#16 |

## 3. 残余风险（探针未覆盖，P1 前须补）

1. **`js_add` 现本体对 #7/#4 是错的**（unit→字符串 `"1"`、array→`"[1]1"`）。若 P1 决定发射 `js_add`，必须先修本体；若继续直发 `+`，则 null/array/bool 特例在 L2/L3 静态拒绝。**两案均可行，不能不选。**
2. `1 + true`（bool+int 加法）、`true + "a"` 未探测——Rhai 大概率报错；并入残余风险 1 的处置。
3. `type_of(())` 的精确串值未固化进断言（探针只断言非 `"object"`/`"undefined"`）；若 `js_typeof` 落地，连带固化。

## 4. 旧 Rhai-tier 探针的归属（§14.5 遗留项收口）

原 `verify_semantic.rs` 的 Rhai-tier 端到端探针（route 32/49/95/39/104/167、func create_sms /
man_set_status / create_modify / create_make_input）随函数层删除（D5），期望值存于 git
`13bf0cc^`。归属定稿：

- **104 / 151**：断言已翻转为 `!has_compiled_route`（verify_semantic 注释带" P2/P3 恢复后翻回"），维持。
- **route 32/49/95/39/167 与四个 func 探针**：P0 **不重建**——函数层已删，无产物可跑；它们的端到端形态在 P2/P3 落地后以 **Rust-tier + 表达式降级**的路由重建（预期值从 `13bf0cc^` 取回）。
- 表达式层的语义保障由本文档 16 条探针承担。
