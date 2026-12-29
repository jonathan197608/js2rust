# 表达式级降级架构设计（Rust 优先 + 表达式级 Rhai 求值）

> 状态：**提案存档** · 日期 2026-10-14
>
> **本文只作为「方案从哪来」的历史依据。改代码请看细化文档。**
>
> | 本文内容 | 现状 |
> |---|---|
> | §0–§2 目标与粒度分析（最大不透明子树） | **仍有效**，是架构的思想源头 |
> | §3 六级降级阶梯 L1–L6 | **部分失效**：L5「整函数 Rhai tier」已删除（D5），实际只有 L1–L4 + L6 剔除 |
> | §4.5 `JsType::Deferred` / `VarKind::DeferredJson` / 回归层 | **否决**（细化文档 R1）：降级结果直接标 `JsType::Json` |
> | §4.3 `ctx.force_json_depth` 全局开关 | **否决**（R2）：改为 5 个报错点的定向放宽 |
> | §6 P1「L2 显式化」 | **已完成**（detail §15.12） |
> | §6 P2–P4（降级管线 / 钩子接线 / 兜底） | **未启动**，规格以 detail 为准 |
> | §8 待讨论语料清单 6 项 | **已被 P1.x 各批逐条消化**，见 detail §15 |
>
> 可执行规格：[`DESIGN_expr_fallback_detail.md`](./DESIGN_expr_fallback_detail.md)。
> Rhai 函数层已于 2026-10-14 按 D5 删除（同文 §14 执行记录）。
> 基线：删除前 fn 级 Rust 60.5%（463/765）→ 现 **73.5%（562/765）**。

## 0. 目标（本次任务的三条要求）

1. **原则上全部 JS 翻译为 Rust** —— 产物的骨架（handler / 语句 / 控制流）一律是 Rust。
2. **表达式级类型判定**：能静态确定类型的 JS 表达式 → 直接译成 Rust 表达式；不能确定的 → 译成 **Rhai 表达式**在该请求的引擎里求值，把结果带回 Rust 侧。以此「间接实现 Rust 翻译」，不再让一个表达式把整条函数拖进 Rhai tier。
3. **真的译不了的语料单列出来讨论**，逐条定处理方案（而不是静默降级）。

## 1. 现状盘点

| 维度 | 现状 |
|---|---|
| 判定粒度 | **函数级**。`fn_stats::entry_gate_detail` 要求 entry 及其 helper 传递闭包全部有 Rust 翻译，否则整条 entry 降 Rhai |
| 结果分布 | Rust 463（60.5%）· Rhai 225（29.4%）· none 77（10.1%） |
| 失败归因 | 函数级「首要原因」计数：`helper_gate` 58、`await_expression_position` 6、`chain_computed_dynamic` 6、`computed_member_dynamic_key` 5、`method_list` 5、`push_arg_type` 5、`template_interpolation_type` 5，其余 ≤4 |
| 表达式入口 | `translate_expr` 调用点 92 处（expr.rs 66 + stmt.rs 26）；失败以 `?` 逐层上抛，直到函数级 `TranslateOutcome::Failed` |
| 既有跨层能力 | `host.run_fn_dyn(name, args)` 已能让 **Rust tier 调 Rhai 具名 fn**（expr.rs ~2329/~6449），返回 `serde_json::Value` |
| 既有类型桥 | `free_var_to_dynamic(name, FreeKind, scope)` 已是「Rust 强类型局部 → Rhai Dynamic」的完整实现（含 Projection struct 走 `serde_json::to_value`） |
| 既有 Rhai 表达式翻译 | `rhai_translator::expr::translate_expr(&Expression, &mut RhaiEnv, src)` 是公开 API |

**结论**：机制 90% 已就位。缺的不是「能不能调 Rhai」，而是三件事——
(a) 降级单元怎么选、钩子挂在哪；
(b) 脚本 fn 怎么按**表达式**粒度生成与注册；
(c) 降级结果如何**回归**到消费点的静态类型（否则 Dynamic 会传染，退化成现状的函数级降级）。

## 2. 核心问题：判定粒度错位

当前 `translate_expr` 的失败语义是「**整条函数失败**」。但失败本质上是**局部的**：一条 200 行的 handler 里可能只有 1 个表达式用到 `Object.keys(x)?.[0]` 这种动态形态，其余 99% 都能静态翻译。现状却把整条函数降级为 Rhai 脚本，白白丢掉 99% 的 Rust 化收益（也丢掉了 IDE 友好、编译期检查、跨层调用零开销）。

反过来，如果把粒度无限细化到「每个子表达式」，会产生两个新问题：
- **碎片化**：一个 `f(a.b, g(c))` 生成 3 次跨层调用，每次都要 marshal 参数、进引擎、出引擎，开销远超收益；
- **Dynamic 传染**：子表达式结果一旦是动态的，其所有祖先与下游使用点都必须是动态的。

所以正确的粒度是 **「最大不透明子树」(maximal opaque subtree)**：自表达式**边界**向下整体尝试静态翻译，失败时把**该边界所辖的整棵子树**作为一个降级单元，而不是继续拆分。边界数有限（见 4.2），改造成本可控。

## 3. 目标架构：六级降级阶梯

产物的每一层都是 Rust 函数体；Rhai 只作为「表达式求值器」被 Rust 调用。

```
L1 静态强类型 Rust 表达式            ← 首选，占绝大多数
L2 JSON 动态路径 Rust 表达式         ← 显式化：serde_json::Value + 现有动态访问器（仍是纯 Rust）
L3 Rhai 表达式求值（返回 JSON 值）    ← 本方案新增；「间接 Rust」
L4 Rhai 语句块求值                   ← 语句级兜底（值必须以已知类型落回）
L5 整函数 Rhai tier                  ← 现状保留为兜底
L6 剔除 + WARNING                    ← 现状保留
```

**关键洞察（L2 的价值）**：`chain_computed_dynamic`、`computed_member_dynamic_key`、`object_value_type`、`member_on_non_projection_local` 这批桶的失败原因并不是「Rust 表达不了」，而是「**静态强类型推断失败，但 JSON 动态路径本来就能处理**」。现有代码里 JSON 动态路径已经相当完备（`JsType::Json` 的成员链 / `json_array_source` / `json_value_runtime` …），只是没被当作「降级层」显式使用。**把 L2 显式化，是一笔近乎零成本的收益**：强类型推断失败时先退 JSON，仍失败才退 Rhai。

### 数据流（单个降级表达式）

```
JS: const n = getValueByName("商品名称", order, attrList)
                              │  静态翻译失败（callee 是 hoisted 局部箭头，签名可解析但 body 含动态形态）
                              ▼
Rust: let __e7 = host.run_fn_dyn("__expr_routes_120_7", vec![
                 json_to_dyn(serde_json::to_value(&order).unwrap_or(Value::Null)),   // order: types::Route120
                 json_to_dyn(serde_json::to_value(&attrList).unwrap_or(Value::Null)),
             ]).await?;                        // -> serde_json::Value（JSON 边界）
      let n: String = __e7.as_str().map(|s| s.to_string()).unwrap_or_default();   // 类型回归
                              ▲
Rhai: fn __expr_routes_120_7(order, attrList) { get_value_by_name("商品名称", order, attrList) }
```

三个要点：**降级结果一律经 `serde_json::Value` 回归**（`run_fn_dyn` 天然就是这个边界）；**回归目标类型由消费点决定**；**注入变量走 rhai 名**（与脚本侧同一套 `to_rhai_ident`，不能混用 `rust_ident`）。

## 4. 技术设计

### 4.1 降级单元的选择

- 单元 = 表达式边界所辖的整棵子树（4.2 的入口之一）。
- 单次降级若 Rhai 侧也译不出该子树 → **不再细分**，直接上抛（L4/L5 或 Fail）。避免「逐子表达式降级」的碎片化。
- 子树常量折叠：全字面量子树（如 `[0,10,35]`）不走 Rhai，L2 处理。

### 4.2 钩子位置（收敛入口）

不改 92 个 `translate_expr` 调用点。新增一层 `resolve_expr_owned(expr, ctx, scope) -> Result<JsValue, TranslateError>`，只挂在**表达式边界**上：

| # | 位置 | 文件/函数 |
|---|---|---|
| 1 | `let/const/var` 初始化（每个 declarator） | `stmt::translate_var_decl` |
| 2 | 赋值语句 rhs | `stmt` 赋值 lowering |
| 3 | `return` 实参 | `stmt::translate_return` |
| 4 | 表达式语句 | `stmt::translate_statement`（ExprStatement） |
| 5 | `if` / 三元 test | `stmt` + `expr::translate_conditional`（仅边界态） |
| 6 | `while`/`do-while`/`for` test | `stmt` |
| 7 | 调用实参（每个实参） | `expr::translate_call` 入参循环 |
| 8 | 数组元素 / 对象值 | `expr::translate_array_expr` / `object_expr` |
| 9 | `switch` 判别式与 case | `stmt::translate_switch` |
| 10 | 模板串插值槽 | `expr` 模板分支 |

原则：**只在「值离开一个语言的语法单元」时给一次降级机会**，单元内部不再尝试。

### 4.3 降级前先试 L2（JSON 动态路径）

```
resolve_expr_owned(e):
  match translate_expr(e):                       # L1
    Ok(v)  => v
    Err(_) => match translate_expr_json_path(e):  # L2（新增，复用现有 Json 访问器）
      Ok(v)  => v
      Err(_) => rhai_defer(e)                     # L3
```
L2 的落地方式：给 `translate_expr` 加「JSON 强制模式」开关（`ctx.force_json_depth`），在该模式下列表/对象/成员链一律按 `serde_json::Value` 处理，不要求静态元素类型。**失败桶里的 `chain_computed_dynamic` / `computed_member_dynamic_key` / `object_value_type` 预计在这里被吃掉大半。**

### 4.4 自由变量收集与注入

- 复用 `FreeIdentScan`（AST 级自由变量）+ `helper_capture_scan` 的兄弟 callee 定点转发；
- 变量名映射：脚本内是 `to_rhai_ident(js)`，注入的 scope 变量名**必须用同一个映射结果**（`free_var_to_dynamic` 现在输出 `rust_ident`，需新增一个「按 rhai 名注入」的变体，或把两处统一）；
- 注入形状由 `FreeKind`（定义处断定）决定，与第十批 helper 捕获完全同构；
- 投影 struct / `serde_json::Value` / `String` / `&str` / `Option<*>` 全部已有转换分支，**不需要新写转换器**。

### 4.5 值回流与类型回归（本方案的核心）

降级点返回一个新类型标记，**不引入 Dynamic 到 Rust 侧**：

```rust
JsType::Deferred            // 载体是 serde_json::Value（Rust 强类型，内容动态）
VarKind::DeferredJson       // 该局部在 Rust 侧声明为 serde_json::Value
```

消费点按静态已知类型回归（全部用现成工具）：

| 消费点 | 回归方式 |
|---|---|
| `let x: T`（T 已知） | `__e.as_str()` / `.as_i64()` / `.as_bool()` / `serde_json::from_value::<T>(__e)`（失败 → 默认值或显式 `?`，见门禁） |
| `return` | 直接返回 `Value`（entry 契约本就是 JSON） |
| 条件位置 | `js_truthy_json(&__e)`（已有 `js_truthy` 语义：NaN falsy、空 map/array truthy） |
| 传给 host fn（`&str` / i64 / `Value`） | 按 host 签名回归 |
| 传给 hoisted helper（强类型形参） | 按形参类型回归 |
| **无法确定** | 该局部升级为 `VarKind::DeferredJson`，下游继续走 L2 动态路径；**不再级联触发新降级** |

最后一条是关键纪律：**降级不允许传播**。一个降级点最多让「它自己的直接消费变量」变成动态 JSON 变量，动态变量内部再失败就退 L4/L5，绝不让每个下游节点各生成一个 Rhai 调用。

### 4.6 语义等价约束（必须在 P0 实证，不允许猜）

Rhai 与 JS 的语义差异会在降级单元内**静默**生效，必须逐条实测并把结论写进门禁：

| # | 差异点 | 现状风险 | P0 动作 |
|---|---|---|---|
| 1 | **数字**：Rhai INT=i64、FLOAT=f64；`1/2` = 0（JS = 0.5）；大整数精度 | 高 | 实证后再决定「降级单元内禁用整数除法」或强制 f64 常量 |
| 2 | 字符串×数字 `+`：JS 拼串，Rhai 报错 | 高 | 实测 + 生成侧显式 `to_string` |
| 3 | `null` vs `undefined`（Rhai 只有 `()`） | 中 | 已有 `None(Any)` 回退策略，需确认降级单元内一致 |
| 4 | 真值性（`0`/`""`/`[]`/`{}`） | 中 | `js_truthy` 已修 NaN/空集合，需覆盖 Dynamic 入口 |
| 5 | 字符串 UTF-16 码元（surrogate pair / `charCodeAt`） | 中 | 已明确 `charCodeAt` 返回码元，降级路径一致 |
| 6 | 对象键序（Rhai BTreeMap 排序 vs JS 插入序） | 中 | `Object.keys` 顺序敏感处禁用降级 |
| 7 | Date/RegExp 对象跨层往返 | 中 | 只允许经 JSON（字符串）往返，状态型 API 禁用降级 |
| 8 | `typeof` 细粒度（Rhai 无 `undefined`） | 低 | 已有映射 |
| 9 | 异常类型与 `instanceof` | 低 | 降级单元内 throw 不上抛为 JS 异常 |
| 10 | 对象引用别名（`a = b` 后改 a 影响 b） | 低 | 语料中未发现，列入禁用清单 |

**门禁要求**：每条结论配一个 `tests/expr_defer_semantics.rs` 运行时探针（红/绿都固化），并加**生成侧静态检查**：降级单元内命中禁用形态（整数除法、`typeof x === "undefined"` 依赖、RegExp 状态）时**拒绝降级**，上抛到 L4/L5。宁可少降级，不可错降级。

## 5. 方案对比

| | A. 维持函数级 + 继续手扩比 | B. 表达式级降级（本方案） | C. 全量函数级 Rhai（放弃 Rust 优先） |
|---|---|---|---|
| Rust 化程度 | 靠人工补规则，收敛慢（近 3 批：+0.5%~3%/批） | 骨架 100% Rust，局部表达式经 Rhai | 低（29.4% 已是 Rhai，会更高） |
| 语义正确性 | 最好（每条规则人工验证） | 中（依赖 4.6 约束 + 探针） | 好（整函数 Rhai，语义一致） |
| 性能 | 最好 | 中（降级点有跨层开销） | 差（全解释执行） |
| IDE / 编译期检查 | 全覆盖 | 骨架全覆盖，降级点丢失类型检查 | 基本丢失 |
| 改造量 | 小（增量） | 中（约 10 个钩子 + 脚本 fn 生成 + 回归层） | 小（已具备） |
| 收敛上限 | 渐近但永远到不了 100% | 可到「骨架 100% Rust」（真正译不了的进 L6 讨论） | 无需 |
| 风险 | 无 | 语义静默偏差（可用探针 + 禁用清单压制） | 与目标冲突 |

**推荐：B**，且**按 L2 → L3 的顺序落地**（L2 只碰 Rust 侧类型判定，不引入任何跨层调用与语义风险；L3 才引入 Rhai 求值与 4.6 约束）。这样收益先到手、风险后引入。

## 6. 分阶段实施计划

| 阶段 | 内容 | 验收 |
|---|---|---|
| **P0** 语义实证 spike | 4.6 十条差异逐条写成运行时探针（`tests/expr_defer_semantics.rs`），确定「禁用形态清单」 | 探针固化；禁用清单成文；不改产线 |
| **P1** L2 显式化 | `ctx.force_json_depth` + `resolve_expr_owned` 的 L1→L2 回退；先在 3 个桶（`chain_computed_dynamic` / `computed_member_dynamic_key` / `object_value_type`）验证 | 比率提升；零跨层调用；门禁全绿 |
| **P2** 降级产物管线 | ①`DeferredExpr{id, rhai_src, free:[(name, FreeKind)]}` 收集器；②pipeline 聚合生成 `__expr_{module}_{n}` script fn 注册进符号表；③`GlobalRuntime::call_no_init`（表达式求值**不跑** `__global_init_*` 种子）；④`DeferredJson` 类型与回归层 | 单个手工降级点跑通（smoke 探针） |
| **P3** 钩子全面接线 | 4.2 的 10 个边界接 `resolve_expr_owned`；禁用清单拦截；`fn_tier_report` 增加 `defer_points` 统计 | 比率显著提升；Rhai tier 占比下降；`helper_gate` 级联释放 |
| **P4** 兜底与收尾 | L4 语句级降级；L5/L6 保留；未覆盖语料输出「讨论清单」（第 8 节格式） | 全语料 100% 有归属；讨论清单确认 |

每阶段独立可交付、独立提交，沿用现有收尾流程（两次 codegen md5 / fmt / clippy -D warnings / `cargo test -p znpt-graphql` / `cargo test --workspace`）。

## 7. 门禁策略

1. **真实产物编译**：`cargo test -p znpt-graphql`（`cargo build` 不编译 gen，必须走测试）。
2. **语义探针**：每个降级点至少一条运行时探针（`verify_semantic` 扩展），断言「降级结果 == JS 语义期望」。
3. **禁用形态静态拦截**：4.6 清单命中即拒绝降级（不是告警）。
4. **确定性**：两次 codegen md5 一致（降级点 id 生成必须稳定，禁用 HashMap 迭代序）。
5. **可观测**：报告新增 `defer_points`（每文件降级点数 + 桶名），让「降级」是显式可见的架构决策，而不是隐藏的失败。
6. **回归护栏**：`ratio_gate` 之外增加「降级点不得因无关改动而增加」的对比门禁（防止手扩比被降级掩盖）。

## 8. 待讨论语料清单（第 3 条要求）

| # | 语料 / 形态 | 为什么译不了 | 备选方案 | 待定 |
|---|---|---|---|---|
| 1 | `routes/数据修复.js:21` `await eval(\`(async () => {...})\`)` | 真·动态代码求值，静态不可见 | ①人工改写（推荐）②内置受限 Rhai eval 桥 ③永久 L6 | **需定稿** |
| 2 | TemplateFunc 闭包对象（`method_list` 5 处） | 需要「函数值」一等公民语义（跨层传闭包） | ①具名化改写 ②`run_fn_dyn` 函数名代际 ③放弃 | **需定稿** |
| 3 | 依赖 JS Number=f64 精确语义（大整数、位运算） | Rhai INT=i64 | 降级单元禁用位运算/大整数 | 由 P0 结论决定 |
| 4 | 对象引用别名语义（`a = b` 后互改） | Rust 值语义 / Rhai 值语义均无别名 | 静态拦截（语料未发现） | 观察 |
| 5 | 依赖 RegExp 对象状态（`lastIndex`、`g` 标志） | 正则对象无法跨层往返 | 降级单元禁用状态型正则 | 由 P0 结论决定 |
| 6 | 依赖 prototype / getter-setter / Proxy | 无原型世界 | 静态拦截（语料未发现） | 观察 |

## 9. 下一步（待鹏哥拍板）

1. 是否认可 **B 方案 + L2 优先** 的顺序；
2. 第 8 节 #1 / #2 两项的处理方案（这两项决定「能不能到 100% 有归属」）；
3. P0 spike 是否立即开工（约 10 条探针，纯测试代码，不动产线）。
