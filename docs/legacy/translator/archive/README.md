# 归档：已被取代的设计文档

这里保存**不再作为实现依据**的历史设计文档。它们记录了架构演进过程中的讨论与决策，
对理解「为什么现在是这样」有价值，但文中描述的机制**大多已不存在于代码库**。

改代码时不要以本目录为据。现行真源见 [`../`](../) 下的文档。

## 目录

| 文档 | 日期 | 被什么取代 | 文中失效的核心机制 |
|------|------|-----------|-------------------|
| [`DESIGN_rhai_fallback.md`](./DESIGN_rhai_fallback.md) | 2026-09-16 | [`DESIGN_expr_fallback_detail.md`](./DESIGN_expr_fallback_detail.md) §13 | **Rhai 函数层**（整文件 JS→Rhai 翻译、跨层 helper carrier、`_helpers.rhai`）。2026-10-14 按 D5 删除 |
| [`DESIGN_rhai_fallback_detail.md`](./DESIGN_rhai_fallback_detail.md) | 2026-09-16 | 同上 | 同上（本文是该方案的细化：JS→Rhai 机械翻译规则表 + 最小 Host 函数集） |
| [`DESIGN_framework.md`](./DESIGN_framework.md) | 2026-09 | 同上 | 「Rhai 层翻译 → `eval_ast_as_new` → 全局 Module」的运行时形态。Rhai 求值已整体删除 |
| [`DESIGN_framework_plan.md`](./DESIGN_framework_plan.md) | 2026-09-23 | 同上 | 同一份方案的实施计划（P0–P5）。**仍然有效的部分已由现行文档承载**：`src/gen/` 入 git、`{module}_{js_fn}` 命名、`build.rs` 指纹、门禁链路、bridge 的 D6 重写 |
| [`DESIGN_expr_level_fallback.md`](./DESIGN_expr_level_fallback.md) | 2026-10-14 | [`DESIGN_expr_fallback_detail.md`](./DESIGN_expr_fallback_detail.md) | 表达式降级的**上游提案**（L1–L5 分层）。L5 已删、R1/R2 被否决 |
| [`DESIGN_expr_fallback_detail.md`](./DESIGN_expr_fallback_detail.md) | 2026-10-14 | 2026-10-19「只翻译 Rust」裁决 | **L3 Rhai 表达式层全家**：`defer` 收集器、`eval_js_expr` 求值原语、`rhai/expr/*.rhai` 容器、prelude 组装、bridge 引擎。现存只有 L1 + L2（JSON 定向放宽） |
| [`DESIGN_expr_defer_semantics.md`](./DESIGN_expr_defer_semantics.md) | 2026-10-16 | 同上 | L3 单元的 Rhai 语义垫片清单（`js_div`、原地 `sort` 返回数组等）与探针归属。L3 删除后这些垫片无消费者 |
| [`DESIGN_drop_rhai_dynamic.md`](./DESIGN_drop_rhai_dynamic.md) | 2026-10-20 | 2026-10-19「只翻译 Rust」裁决的后续落地 | `rhai::Dynamic` 编组类型（P0/P1 分批删除方案）。`Value` 直通已落地，bridge 无 Dynamic |
| [`DESIGN_json_chain_access.md`](./DESIGN_json_chain_access.md) | 2026-10-20 | N7–N10 库层终态批次 | 链式取值收口四项拍板的原始方案（`Value::get` Option 链、叶子转换等）。现行形态见代码 `expr.rs` 链求值 |
| [`DESIGN_host_minimization.md`](./DESIGN_host_minimization.md) | 2026-10-17 | N7–N10 + gql_complete 传输原语 | Host trait 分层下沉方案（H0–H5）。H6 的 `graphqlThrow`/`golangThrow` 合并没有按 `throw_on_error` 标志走，而是作为 lib 行挂在 `gql_complete` 之上 |
| [`DESIGN_hard_translate.md`](./DESIGN_hard_translate.md) | 2026-10-22 | 自身状态行（2026-10-23 已落地复盘） | 原 H1–H5 分批路线图（N11–N13 执行）。本文已从「待实施」转为「落地对账」，执行真源移至 `TODO.md` §9 |
| [`DESIGN_tempfunc_thunk.md`](./DESIGN_tempfunc_thunk.md) | 2026-10-23 | N19 批实施完成 | thunk 组合器习语的形状特化内联方案（178.js 卡点）。已实现：按体形状（非名字）识别组合器并内联 |
| [`TODO.md`](./TODO.md) | 2026-10-18 | 翻译终点（2026-10-25，N1–N28 全毕） | 历史待办清单与逐批执行记录（§8/§9）。B0 探针工具 `crates/js2rust/examples/lib_probe.rs` 已随归档删除 |
| [`PLAN_remaining_translation.md`](./PLAN_remaining_translation.md) | 2026-10-23 | 同上（N19–N28 全部落地） | 剩余翻译批次排期、风险登记、批次级断言与 §9 执行记录。活跃语料问题已合并至 `../PLAN_corpus_js_issues.md` |
| [`PLAN_init_jsdoc.md`](./PLAN_init_jsdoc.md) | 2026-10-25 | 实施完毕（P0–P2，`579a35f`/`9a91bb0`） | `js2rust init` 子命令与 JSDoc 契约的完整设计。现行用户说明在 `../CONFIG_GUIDE.md` §14；实施记录在本文 §9 |
| [`PLAN_toml_slimming.md`](./PLAN_toml_slimming.md) | 2026-10-25 | 实施完毕（v3 全量落地，tier 零回归） | toml v3「组化 + 名字即键」的推导规则与实测比例（3,249→720→705 行）。现行配置语义真源在 `../CONFIG_GUIDE.md` |

## 判据

归档而非删除，是因为这些文档里还有两类仍然有效的资产：

1. **决策记录**——`DESIGN_framework_plan.md` §0 的 16 条决策，其中多数（生成模式、命名规则、
   模块名驼峰切词、中文文件名 hash 后缀、`src/gen/` 入 git、`ImmutableString` 类型规范、
   throw → `Result`、不合并 AST）**至今仍是现行约定**。
2. **实证经验**——Rhai 语义坑（`join` 三形状、方法调用 `this` 映射、Map 键排序、原地字符串方法）、
   oxc 借用坑等，已在项目记忆与现行文档中复述。

## 时间线

```
2026-09-16  Rhai 函数层方案（DESIGN_rhai_fallback*.md）
2026-09-23  框架 v2 定稿 + 实施计划（DESIGN_framework*.md）  → 决策 13/14/15/16
2026-10-14  D5：删除 Rhai 函数层；D6：bridge 重写
            → 新增 DESIGN_expr_level_fallback.md（提案）与 DESIGN_expr_fallback_detail.md（规格）
            → 本目录四份文档自此过期
2026-10-19  「只翻译 Rust」裁决：删 L3 Rhai 表达式层、引擎、脚本组装、schema 里
            的 rhai 字段 → 三份 expr 设计文档归档，本目录七份文档全部过期
2026-10-25  收尾归档：drop_rhai_dynamic / json_chain_access / host_minimization /
            hard_translate / tempfunc_thunk 五份方案文档——对应批次（N7–N10、
            N11–N13、N19）全部实施完毕，执行真源在 TODO.md §9 与项目记忆
2026-10-25  终态归档：TODO.md 与 PLAN_remaining_translation.md 移入本目录
            （N1–N28 全毕，fn 级 763/766）；活跃语料问题合并为
            ../PLAN_corpus_js_issues.md；B0 探针 lib_probe.rs 删除
2026-10-25  收官归档：PLAN_init_jsdoc.md（init P0–P2 实施完毕）与
            PLAN_toml_slimming.md（toml v3 全量落地）——crates/docs/ 活跃层只剩
            CONFIG_GUIDE.md 与 PLAN_corpus_js_issues.md
```

> AI生成
