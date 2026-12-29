# 框架 v2 实施方案（定稿待确认）

状态：**已实施，且部分已被取代**。前置分析见 `DESIGN_framework.md`（讨论稿），本文是决策落定后的执行方案。

> **⚠️ 部分已被取代（历史文档）**：本文的 **"Rhai 层脚本 fn"** 分支（整文件 JS→Rhai 翻译、`eval_ast_as_new` 合并进全局 Module、carrier 表、`run_rhai_route` / `run_rhai_func` 入口）已于 2026-10-14 按 D5 **删除**。
> 现行架构 = **单层 Rust 翻译 + Rhai 仅做表达式求值**，见 [`DESIGN_expr_fallback_detail.md`](../DESIGN_expr_fallback_detail.md) §13。
> 本文仍然有效的部分：Rust 层翻译、符号表 `{module}_{fn}` 命名、prelude 双层装配、`build.rs` 指纹与 `src/gen/` 入 git、门禁链路；其中 bridge 部分已按 D6 重写（同文 §14.6）。

## 0. 决策记录（2026-09-23 鹏哥拍板）

| # | 决策点 | 选择 |
|---|--------|------|
| 1 | 生成模式 | **A：build.rs 全量生成**（无过程宏填充），产物落盘 + 内容指纹跳写 |
| 2 | Host 进全局引擎 | **B：HostCtx 请求上下文**——最终形态按 P0 spike 修正为 per-call tag（`with_tag` + `NativeCallContext::tag`），host fn 保持自由调用（§3.2） |
| 3 | 脚本注册 | **A：per-file eval_ast_as_new → 合并全局 Module**；**前置解决子模块命名冲突**（全局改名后才能扁平合并） |
| 4 | prelude 去脚本化 | ~99 个 script fn 转为 Rust 原生实现（#[export_module]） |
| 5 | 命名规则 | 模块名 = JS 全路径文件，删最长共同前缀 → 转非标识符字符 → 尽量简短；函数 = `{module}_{js_fn}`；**入口无特殊命名，直接用函数名调用** |
| 6 | 顶层 const | 不纯（初始化器含 host 依赖/副作用）→ **编译期拒绝** |
| 7 | max_operations | **先不设置**（不进 P0 验证清单） |
| 8 | 模块名切词 | **同意驼峰切词**：`func_controlCrmRiskCustomer.js` → `func_control_crm_risk_customer` |
| 9 | 中文文件名 | **统一 hash 后缀**（不走路由拼音，确定性最强） |
| 10 | 产物去向 | **`src/gen/` 入 git，`output/` 目录废除** |
| 11 | 类型规范 | **禁用 `String`，改用 `ImmutableString`**（rhai strings 规范）；无法推断类型处用 `Dynamic` 兜底 |
| 12 | throw 翻译 | JS `throw` → Rust 层 `Result<T, Box<EvalAltResult>>`（Rhai 层用原生 `throw`，天然支持） |
| 13 | AST 策略 | **不合并 AST**。全局合并 **Module** 保留（跨文件互调解析）；AST per-file 保留，请求调用时按函数名 → 所属模块 → 选对应 AST 入口（§3.3） |
| 14 | Rust↔Rhai 边界 | **Rust 翻译函数不允许调用 rhai 函数**；翻译过程中发现要调用 rhai-only 符号 → **翻译失败处理**（编译期显式报错，同决策 6 风格）（§3.8） |
| 15 | 操作符重载 | **取消**（不采用 rhai register_fn 操作符重载对齐 JS 语义；短路操作符不可重载 + fast_operators 全局代价）（§3.9） |
| 16 | 操作符语义差 | **统一用 Rust 函数（helper）抹平**：`js_eq`/`js_truthy` 等单一机制服务 Rhai/Rust 两层，语义定义点唯一，不维护两套逻辑；发射侧现状零改动（§3.9） |

## 1. 目标运行时形态（已按决策 13/14 修订）

```
启动（一次）：
  ENGINE: LazyLock<Engine>
    ├─ register_global_module(ZnptPackage)        ← Rust 层：def_package! 汇总
    │    ├─ base 包（BasicArray/BasicMap/...）
    │    ├─ 翻译产物 Rust fn（每 JS 文件一个 #[export_module] plugin）
    │    ├─ prelude_core 移植（纯 Rust fns）
    │    └─ project_prelude 移植（纯 Rust fns）
    ├─ 全局脚本 Module（391 个 rhai 文件各自 eval_ast_as_new → merge）
    │    └─ 仅含 fn 定义（顶层 const 已统一 fn 化，无顶层语句求值）
    │       作用：跨文件 script→script 互调的解析空间（in_all_namespaces）
    ├─ host fn / prelude Ⅱ 类注册（首参 NativeCallContext，从 per-call tag 取 Arc<HostCtx>）
  ├─ FILE_ASTS: LazyLock<HashMap<module_name, Arc<AST>>>   ← per-file AST 池（决策 13，不合并）

每请求：
  let host = Arc::new(HostCtx::new(req_ctx));      ← 请求级上下文
  let ast = FILE_ASTS[module_of(name)];            ← 按函数名前缀 {module}_ 定位所属 AST
  ENGINE.call_fn_with_options(in_all_namespaces(true).with_tag(host), scope, ast, name, args)
```

调用侧统一规则：**任何函数 = 名字 + 参数**。Rust 层 fn 全局直呼；host fn 保持自由调用形态（per-call tag 携带请求上下文）；脚本 fn 已全局改名无冲突。

**Rust/Rhai 边界（决策 14）**：Rust 翻译产物的调用依赖闭包必须全 Rust（Rust 产物 fn + Rust native prelude + host fn）；Rhai 产物不受限。两个世界唯一共享层 = Rust 原生注册（package + host fn）。

## 2. 命名规范（细则）

### 2.1 模块名确定算法（decision 5/8/9 细化）

**阶段一：路径 → 模块名（启动期一次，codegen 期执行）**

```
输入：全语料 JS 文件绝对/相对路径清单 L（代码生成时的文件列表）
输出：PATH_TO_MODULE: HashMap<path, module_name>（确定性，同输入同输出）

Step 1  共同前缀删除
  1.1 将 L 中所有路径按 '/' 分段
  1.2 求逐段最长公共目录前缀 P（仅完整路径段，禁止段内截断）；
      P 必须是目录段（如 data/），且 |L| ≥ 2 时才删除
  1.3 记录 PREFIX = P；删除后得每文件的段序列 segs[i][0..n_i]

Step 2  逐段转换（对 segs[i][j] 逐段处理）
  2.1 段含非 ASCII（中文文件名）→ 保留段内 ASCII 子串（如 "175活体成功"
      → "175"，编号不丢）；整段无 ASCII（如 "放弃处理"）→ 该段为空；
      无论是否保留子串，该文件标记 NEED_HASH = true（决策 9：统一 hash 后缀）
  2.2 驼峰切词：按 [a-z]/[0-9] → [A-Z] 边界切词；连续大写视为一个缩略词
      （controlCrmRiskCustomer → control|crm|risk|customer；parseURL → parse|url）
  2.3 切词结果全小写，非 [a-z0-9] 字符（'-'、'.'、空格等）→ '_'
  2.4 段间与词间用 '_' 连接

Step 3  规范化
  3.1 合并连续 '_' → 去首尾 '_' → 得 raw_name（例 routes/118 → routes_118）
  3.2 raw_name 为空（极端：纯中文单段）→ 用 "m" + 序号兜底 + hash

Step 4  冲突消解（全表完成后统一执行，确定性排序）
  4.1 按 raw_name 分组，组内文件数 > 1（NEED_HASH 或跨目录同名，
      例 a/x.js 与 b/x.js 前缀删除后同 raw_name）→
      对组内每个文件追加短 hash 后缀：hash = 完整原始路径的 SHA-1 前 5 位 hex
      （例 routes_175 活体成功.js → routes_175cc81d；a/x.js → x_ab12f、b/x.js → x_9de30）
  4.2 冲突消解后重建全表并断言无重名（理论上 hash 唯一，兜底防御）
  4.3 消解必须对组内**全部**成员统一加 hash（含无歧义成员），
      保证同组命名规则一致、可读性损失均摊
```

**阶段二：符号落表（同一 codegen 期，产出三张表）**

```
FOR 每文件 f（module_name = PATH_TO_MODULE[f]）:
  顶层 fn  → 符号 {module_name}_{js_fn}，落表：
    FN_TO_MODULE[{module}_{fn}] = module_name     ← module_of 反查（§3.3）
  顶层 const → fn 化为 __const_{module}_{name}，同表
  文件级落点标注（决策 14）：symbol → Rust | Rhai（§3.8 审计用）

MODULE_TO_PATH[module_name] = f                  ← FILE_ASTS 构建依据
```

三张表（PATH_TO_MODULE / FN_TO_MODULE / MODULE_TO_PATH）由 codegen 生成落盘 `src/gen/`，
启动期加载构建 FILE_ASTS；prelude/host 符号不入表（决策 5：保持现名，与 `{module}_*` 天然不冲突）。

**运行期 module_of(name)**（§3.3 调用封装第一步）：

```
module_of(name):
  FN_TO_MODULE.get(name) → Ok(module)     → FILE_ASTS[module] 作入口 AST
  未命中                                   → Err("fn not in symbol table: ...")
  （不用字符串前缀切词解析——前缀可能含 '_' 歧义，以符号表反查为准）
```

- 非 ASCII 字符处理沿用现有消毒器（中文→拼音或 hash 后缀，以现有实现为准，不新造轮子）。
- **模块冲突审计**：改名全表跑一遍，输出冲突清单；冲突仅可能出现在不同目录同名文件（如 `a/x.js` 与 `b/x.js` 在共同前缀删除后），Step 4 统一 hash 消解。
- 现有 `handler_` 前缀**废弃**（v2 命名以全路径为基础，不再人为加 handler）。
- **算法确定性验证**：同输入两次运行 PATH_TO_MODULE 完全一致（单测）；全语料跑一遍输出改名对照表入 `src/gen/`（审阅用）。

### 2.2 函数名

| 对象 | 名字 | 例 |
|------|------|----|
| 脚本/Rust 翻译函数 | `{module}_{js_fn}` | `routes_118_check_lianghao` |
| 入口（route/main） | 与普通函数同规则，无特殊后缀 | `routes_118_route` |
| 顶层常量（fn 化） | `__const_{module}_{name}` | `__const_routes_118_phone_types` |
| prelude/host | **保持现名不变**（全局单例命名空间，与所有 `{module}_*` 天然不冲突） | `js_truthy`、`__eop019`、`graphql` |

### 2.3 顶层 const（decision 6）

现状：生成器已把部分顶层 const 改写为 `fn __const_xxx()` 零参函数（懒求值），但仍有 23 个 rhai 文件存在裸 `const/let` 顶层语句。v2 统一：

1. **全部改写**为 `fn __const_{module}_{name}()` 零参函数 → 每文件 eval 后只剩 fn 定义，无顶层求值，无启动副作用面。
2. **纯度审计**（codegen 期，静态）：初始化器仅允许 字面量 / 数组、map 字面量 / 运算符 / 纯 prelude 调用（白名单 = 无 host 依赖的 prelude 符号表，由 `use_host` 集合驱动）。初始化器直接或间接引用 host fn → **编译期报错拒绝**，不改写不下沉（鹏哥决策：拒绝，给显式错误让上游改 JS）。

## 3. 关键设计

### 3.1 符号表与调用发射（子模块命名冲突的前置解）

- 现状：脚本函数名是文件内局部名，跨文件调用经 `RHAI_HELPER_FNS` 静态表 + `register_helpers_*` carrier 中转。
- v2：翻译器持有**全语料符号表**（symbol_table.rs 已有雏形），跨文件调用直接发射 `{module}_{fn}` 全局名；同文件内调用也统一带前缀（简化心智模型，代价是名字长——模块名已尽量短）。
- 符号表为每个符号记录**落点**（decision 14 依赖）：`Rust`（翻译产物 / prelude Ⅰ Ⅱ 类 / host fn）/ `Rhai`（Rhai 产物 fn / prelude Ⅲ 类残余）。该表同时驱动：`fn_name → module_name` 反查（§3.3 AST 定位）、翻译纯度审计（§3.8）、M7 lint 自由名宇宙、prelude 符号表契约测试。
- 改名后 `RHAI_HELPER_FNS` 表与 `register_helpers_*` carrier **整体废除**；`_helpers` 文件合并进主文件（一个 JS = 一个 rhai 编译单元 = 一个 rs 模块）。注意：Rust 产物引用 helpers 符号的前提是 helpers 符号落点为 Rust（§3.8 审计兜底）。
- M7 lint 随之简化：自由名宇宙 = prelude + host + 引擎关键字，脚本符号全部带前缀可静态核对。

### 3.2 HostCtx（decision 2-B，已按 P0 spike 实证修正）

**rhai script fn 不捕获调用方 scope**（spike 实证：scope push 的 `host` 在函数体内不可见），因此 scope 方案不可行。v2 采用 **per-call tag** 方案：

```rust
// 每请求：HostCtx 以 Arc 包裹，经 CallFnOptions::with_tag 携带
CallFnOptions::new().in_all_namespaces(true).with_tag(host.clone())

// native fn（host fn / prelude Ⅱ 类）：首参 NativeCallContext，从 tag 取回
engine.register_fn("graphql", |ctx: NativeCallContext, q: ImmutableString| {
    let host: Arc<HostCtx> = ctx.tag().ok_or("no host tag")?.clone_cast();
    ...
});
```

- **host fn 保持自由调用形态**（`graphql(...)`），翻译器调用点**零改动**——原 `host.xxx(...)` 方法形态方案作废（spike 证明 scope 变量在 fn 内不可见，方法形态无接收者可解析）。
- `extend_host_lifetime!` 的 `&'static dyn Host` 机制废弃；HostCtx 内持 `Arc<dyn Host>` + RequestContext。
- MockHost / verify_semantic：每请求构造 `Arc<HostCtx>` 传入 call 封装，探针断言不变。
- 调用侧实参必须显式 `i64`/`f64`（spike 实证：i32 字面量经 FuncArgs 保持 i32，与脚本 i64 运算不匹配）——12 RhaiRet 形状的类型化封装正是这道保证。

### 3.3 全局引擎与 AST 策略（decision 3-A + 13 修订：合并 Module，不合并 AST）

- 启动序列：建 Engine → 注册 ZnptPackage（Rust 层）→ 逐文件 compile + `Module::eval_ast_as_new`（注意是 Module 关联函数）→ 子 Module 合并进**全局 Module**（扁平合并，3.1 已保证无冲突；merge 前用 `gen_fn_signatures_with_mapper` 枚举断言无重名，冲突即启动失败）→ `register_global_module`。全局 Module 仅作**跨文件 script→script 互调的解析空间**，不作调用入口。
- **AST per-file 保留，不合并**（decision 13）：`FILE_ASTS: HashMap<module_name, Arc<AST>>`（fn-only，与 eval 所用编译产物一致，由 MODULE_TO_PATH 逐文件 compile 构建）。每请求调用时按函数名定位（**module_of 确定算法见 §2.1 阶段二/运行期**，符号表反查，不做字符串切词）：
  1. `module_of(name)` → FN_TO_MODULE 查得 module_name；未命中即报错；
  2. 取 `FILE_ASTS[module]` 作调用入口 AST；
  3. `call_fn_with_options(..., &ast, name, args)`。
- **为什么 per-file AST 入口可行且必要**（P0 spike 实证推导）：
  - 入口 fn 在真实 AST 中 → 走 `call_script_fn` 路径，**per-call tag 正常传播**到嵌套 native fn（spike 探针 4 验证）。原先依赖合并 AST 解决的"EMPTY_AST 走 `eval_fn_call_with_arguments`（api/eval.rs L395）新建 GlobalRuntimeState 丢 tag"问题**自然消解**——不再使用 EMPTY_AST 顶层路径。
  - 入口 fn 跨文件调用的 script fn：同 AST 函数池优先 → 未命中回落全局 Module（`in_all_namespaces(true)`）解析。**探针 6 已实证**：跨文件嵌套 script fn 内再调 native fn，tag 全程传播（GlobalRuntimeState 共享），无需显式转发 HostCtx。
  - 好处：AST 与文件一一对应，增量编译友好（改一个 JS 只重建一个 AST + 全局 Module 重建）；内存占用 ≈ 全语料一份（与合并 AST 等量，无冗余）。
- 返回 Dynamic 后由 12 RhaiRet 形状封装转型（`rhai::Variant`/`RhaiResultOf` 非 pub，internals 门控，封装层用 `try_cast`）。
- 错误定位：逐文件 eval/编译错误带文件名报告，失败即启动失败（fail-fast）；`module_of(name)` 查表未命中 → 调用侧返回明确错误（不该发生的调用名 = 注册表不同步，启动期符号表契约测试兜底，见 §3.4 M8 替代项）。

### 3.4 prelude 去脚本化（decision 4）——分类清单

54（prelude_core）+ 45（project_prelude，含重载）个 script fn，分三类：

| 类 | 判据 | 处理 | 数量级 |
|----|------|------|--------|
| Ⅰ 纯函数 | 无 host 依赖（js_* 运算/类型桥、math_*、join/entries/replace_all/flat_map、escape_str、new_msg 系列、flatten_field_mapping、get_push_ai_value、make_*_order_modification、__template_stringify...） | 直接 Rust 重写进 #[export_module]，签名 Dynamic 进出保持动态语义（js_truthy 等语义逐条对齐，配单测） | ~80 |
| Ⅱ host 依赖 | to_json/graphql/md5/random_f64（__object_to_script、__eop014/015/019/614、__md5、get_default_ai_wait_time、search_all_card...） | Rust 实现，签名首参 `&mut HostCtx`，同 host fn 注册形态 | ~15 |
| Ⅲ 引擎/词法层 | 个别依赖 Rhai 内部行为的（如 js_replace_regex_fn 回调形状） | 逐个评估；确需脚本语义的保留少量 .rhai（预期 ≤5），并入 prelude 残余脚本 | ~4 |

- M8 prelude 字节契约随脚本消失而**废除**，改为"prelude 符号表契约"（Rust 侧导出名清单 vs 翻译器已知符号表一致性断言，替代原静态 HOST_FNS 表同步测试）。
- 翻译器 `translate_callee` 的 prelude 映射表全部保留（名字不变，落点从脚本变原生，调用侧零改动——Ⅱ 类除外，改为 `host.` 方法形态）。
- **与决策 14 的关系**：Ⅰ/Ⅱ 类 Rust 化是 Rust 产物可调用它们的前提——去脚本化完成后，prelude 中仅 Ⅲ 类残余（≤5）为 rhai-only；任何 Rust 翻译函数引用 Ⅲ 类符号 → 按 §3.8 翻译失败。

### 3.6 类型规范（decision 11）

依据 rhai strings 规范（`ImmutableString` 是 `Rc<SmartString>`，Rhai 内部字符串本就是它；`String` 形参每次调用都要整串克隆）：

| 位置 | 规范 |
|------|------|
| 原生 fn 注册签名（12 RhaiRet 形状、prelude Ⅱ 类、host 方法） | 字符串形参/返回值一律 `ImmutableString`，`String` 清零（clippy 可加 lint 兜底） |
| 翻译产物 Rust body | 类型不可推断处一律 `Dynamic`（翻译器现有类型推断保留，推断失败**不猜**，落 Dynamic） |
| `&str` | 仅允许出现在不持有所有权、立即消费的只读场景（如内部 helper）；跨 Rhai 边界仍 ImmutableString |
| clippy 门禁 | 新增 workspace-level 检查：`crates/`+`src/gen/` 中注册签名禁 `String`（一次性清扫 + codegen 保证不再生成） |

### 3.7 throw 翻译（decision 12）

- **Rust 层**：JS 函数体内含 `throw` → 生成签名 `fn ... -> Result<T, Box<EvalAltResult>>`；`throw "msg"` → `Err("msg".into())`；正常返回 `Ok(v)`。注册进 Engine 的原生 fn 返回 `Result` 是 Rhai 原生支持，脚本侧 `try/catch` 或上游 `?` 传播。
- **Rhai 层**：`throw` 直接发射 Rhai 原生 `throw` 语句，无需包装。
- 翻译器需新增**throw 传播分析**：调用链上被 throw 污染的 Rust fn 签名连锁变 `Result`（与现有类型推断同表维护）；Rhai 层无此问题（动态传播）。
- host fn 中原有的错误路径（graphql 失败等）统一映射 `Box<EvalAltResult>`，与 JS `throw` 语义对齐。

### 3.8 Rust/Rhai 边界（decision 14：Rust 产物禁调 rhai fn）**规则**：Rust 翻译函数（含其传递依赖闭包）**不允许调用任何落点为 Rhai 的符号**。翻译过程中（codegen 期，静态）检测到对 rhai-only 符号的调用 → **翻译失败处理**：报错带文件名 + 函数名 + 被调符号 + 依赖链，该 JS 函数不落 Rust（上游改 JS 剥离依赖，或该文件整体留 Rhai）。

- **合法调用闭包**（Rust 产物白名单）：
  | 类别 | 例 |
  |------|----|
  | 其他 Rust 翻译产物 fn | `routes_118_check_lianghao` |
  | prelude Ⅰ 类（Rust 原生） | `js_truthy`、`escape_str`、`join` |
  | prelude Ⅱ 类（带 HostCtx） | `__object_to_script`、`__eop019`、`get_default_ai_wait_time` |
  | host fn | `graphql`、`to_json`、`__md5`、`uuid` |
  | 引擎内建 / 运算符 | Rhai 原生（Rust 注册侧） |
- **非法**：prelude Ⅲ 类残余脚本 fn、任何 Rhai 产物的 `{module}_{fn}`。
- **审计实现**：符号表落点（§3.1）+ codegen 期对每个 Rust 目标函数做调用图闭包检查（递归沿 Rust 产物 → 遇 Rhai 落点即失败）。与顶层 const 纯度审计（§2.3 决策 6）同一机制、同一报错风格。
- **判定时机**：P1 codegen 期静态判定（而非运行期）——失败信息前置到编译阶段，fail-fast。
- **边界唯一共享层**：Rust 原生注册（def_package! + host fn）。Rhai 产物调用 Rust fn 无限制（正向单向依赖：Rhai → Rust 合法，Rust → Rhai 禁止）。
- **设计动机**（记录）：Rust body 是编译型静态代码，调用 rhai fn 意味着运行期跨引擎动态分发（查找全局 Module + 参数装箱），成本与语义风险高；禁掉后 Rust 产物自包含、可独立单测、不依赖脚本命名空间存活。
- **时序衔接**：P1 审计基于符号表的**计划落点**（prelude Ⅰ/Ⅱ 类按 P3 移植后为 Rust 计入合法白名单，Ⅲ 类为 Rhai）——P2 运行时 prelude Ⅰ/Ⅱ 类仍是脚本的过渡期属预期状态；P3 完成后新增契约测试：全语料 Rust 产物调用闭包中 Rhai 落点符号数 = 0，边界规则完全生效。

### 3.9 决策：JS 操作符语义差用 Rust 函数抹平，不采用操作符重载（2026-09-23 定稿）

依据 rhai 文档 operators / expressions 两章 + 翻译器现状评估（2026-09-23 鹏哥两决策）。现状发射规则即定稿规则：`===`→`==`（直接）、`==`→`js_eq`、`!=`→`!js_eq`、`!a`→`!js_truthy(a)`、`a&&b`/`a||b`→`(if js_truthy(a){b}else{a})` 表达式块、`+ - * / %` 直接发射。

**决策 15：操作符重载建议取消。** 经评估（记录保留于 git 历史）不采纳：
- 短路操作符 `&&`/`||`/`??` 因 rhai 短路处理**不可重载**——JS 语义最大的差异点（短路返回操作数值本身、truthy 语义 NaN falsy / 对象恒真）无论如何都必须走翻译器发射 `if js_truthy` 块；重载只能覆盖 `+`/`==` 等少数操作符，收益不完整。
- `register_fn` 覆盖内建操作符须 `set_fast_operators(false)`，全部内建操作符退化为函数分发——v2 全局 Engine 长驻 + 每请求热路径，全局性能代价换局部收益不划算。
- 重载是 Engine 全局的，影响 prelude + 全部产物脚本；`OptimizationLevel::Full` 与重载不兼容。

**决策 16：JS/rhai 操作符语义差距统一用 Rust 函数抹平（helper 单一机制）。**
- Rhai 层与 Rust 层共用同一套语义 helper（`js_eq` / `js_truthy` / 字符串拼接 helper 等，prelude Ⅰ 类，P3 移植为 Rust 原生注册）：语义定义点唯一，翻译器只管发射，不存在"rhai 内建语义 + JS 语义"两套逻辑并存或重载覆盖的问题。
- 发射侧保持现状零改动（`==`→`js_eq` 等映射表不变）；落点从脚本 fn 变 Rust 原生 fn 由 P3 完成。
- helper 的 Rust 实现细节可选复用 `NativeCallContext::engine().eval_binary_op()`（如严格相等借用 rhai 内建 i64/f64 跨类型比较、数组/Map 结构相等）——实现内部选择，不构成产物对 rhai 的依赖；但 JS 宽松相等的类型强转（`"1"==1`）rhai 无对应语义，必须自写。注意 LazyLock 递归初始化：helper 内必须经 `NativeCallContext::engine()` 取引擎，禁止直接 `&*ENGINE`（构建期死锁）。

### 3.5 生成模式（decision 1-A）

- `examples/znpt_graphql/build.rs`：以 `js2rust`（及 `js2rust-bridge`）为 build-dependency，复用现有 codegen bin 的全部生成器代码（pipeline 提为 lib API，bin 变薄壳保留手动触发能力）。
- 产物落盘 `examples/znpt_graphql/src/gen/`：
  - `gen/{module}.rs`（Rust body，沿用 quote+prettyplease / syn 校验 / rustfmt 后处理）
  - `gen/rhai/{module}.rhai`（脚本，`include_str!` 相对路径编译期内嵌）
  - `gen/mod.rs`、`gen/dispatch.rs`、`gen/package.rs`（def_package! 汇总层）
- **指纹跳写**：每文件头部注释写 `// gen-hash:<内容hash>`；重跑时 hash 未变不写盘 → cargo 不触发重编。
- 产物**入 git**（延续 output/ 现状）：可审阅、CI 无需特殊环境、diff 可见。
- build.rs 失败（含不纯 const 拒绝、改名冲突）→ panic 带定位信息，编译期 fail-fast。

## 4. 分阶段实施计划

> 门禁全程不变：`cargo fmt --check` + `clippy --workspace -D warnings` + lib tests + verify_gen + verify_semantic（探针随迁移适配）。每阶段一个提交，推送失败不重试。

### P0 — Spike 验证（✅ 2026-09-23 完成；✅ 同日按决策 13 重跑，6/6 探针通过，`examples/znpt_graphql/src/bin/spike_global_engine.rs`）

> 决策 13 重跑结论（2026-09-23）：**合并 AST 已从 spike 中移除**。per-file AST 入口 + 全局 Module 跨文件解析全部成立，包括最关键的探针 6——tag 经"入口(b 文件 AST) → 全局 Module 解析的 script fn(c 文件) → native fn"全程传播。决策 13 设计完全可行，无需 HostCtx 显式转发。

| # | 验证项 | 结果 |
|---|--------|------|
| 1 | per-file eval → merge → **per-file AST 入口**跨文件互调 | ✅ 通过（入口 AST=调用方文件，被调 fn 经全局 Module + in_all_namespaces 解析） |
| 2 | fn-only 脚本 eval 幂等 + 重名捕获 | ✅ 通过（重复 fn 被 merge assert 拦截） |
| 3 | 全局 Engine 并发 call_fn | ✅ 8 线程 × 125 次全过（per-file AST 入口下） |
| 4 | HostCtx 请求上下文 | ✅ with_tag + `NativeCallContext::tag`，host fn 保持自由调用；scope push 不可见（script fn 不捕获 scope）；EMPTY_AST 丢 tag（`eval_fn_call_with_arguments` 新建 GlobalRuntimeState）→ 调用封装仅接受脚本 fn（native fn 在 v2 由 Rust 层直接调用，不走引擎封装） |
| 5 | throw → Result<T, Box<EvalAltResult>> | ✅ 原生与脚本 throw 均正常传播（native 探针走无 tag 的独立路径） |
| 6 | **（决策 13 核心）** 跨文件嵌套 script fn 内 native fn 的 tag 传播 | ✅ **通过**：entry(b) → 全局 Module 解析 fn(c) → native fn 读到 tag，GlobalRuntimeState 全程共享，**无需显式转发 HostCtx** |
| + | module_of 反查 | ✅ 符号表未命中 → 显式报错 "fn not in symbol table" |

**附带实证**：`rhai::Variant`/`RhaiResultOf` 非 pub（internals 门控）→ 调用封装返回 Dynamic + try_cast；FuncArgs i32 字面量保持 i32 → 调用侧实参必须显式 i64/f64；`AST::empty()` 可作 native 探针调用的空入口。

**附带实证**：`rhai::Variant`/`RhaiResultOf` 非 pub（internals 门控）→ 调用封装返回 Dynamic + try_cast；FuncArgs i32 字面量保持 i32 → 调用侧实参必须显式 i64/f64。

### P1 — 命名体系与符号表（翻译器改造）

> **P1.1 已完成（2026-09-23）**：`crates/js2rust/src/naming_v2.rs` 模块名算法（9 单测，含确定性/冲突/前缀边界）+ `naming_audit.rs` 全语料审计（407 文件：确定性双跑断言 + 唯一性断言通过，对照表落 `.temp/naming_v2_map.txt`）。
> **审计发现（决策 9 影响量化，需鹏哥知悉）**：407 文件中 **228 个带 hash 后缀**（routes 中文命名占比高所致）；冲突组 61 个，最大组 `[routes]` 49 个（纯中文 stem 全部降级为 `routes_<hash5>`，如 放弃处理.js → routes_6e461）。可读性损失大但确定性与唯一性有保证；若要改决策 9（如拼音转写），只需替换 naming_v2 内一步，映射表自动重算。

1. 模块名算法实现 + 全语料改名冲突审计（输出清单，撞名加 hash）。✅（naming_v2 + naming_audit）
1b. 符号表接入 v2 命名（全语料 module/unique_name 切 v2）。✅（P1.2）
1c. **`handler_` 前缀废弃**（decision 5）：入口 fn 名 = `{module}_{js_entry_fn}`（如 `routes_104_route`、`func_create_sms_main`）。`SymbolTable::entry_unique_name` 统一解析（v1 slug 仅单文件模式 fallback）；PassingFile.entry_fn_name 贯穿翻译循环/ per-source 模块/dispatch/manifest/verify；`handler_fn_name` 标注 deprecated。✅
2. 符号表全量建表：`{module}_{fn}` 发射（跨文件 + 同文件统一前缀）；`__const_{module}_{name}` 改写 + 纯度审计（host 依赖 → 编译期拒绝）；**每符号记录落点 Rust/Rhai + `fn_name → module_name` 反向索引**（§3.3 AST 定位、§3.8 审计共用）。**rhai 层脚本 fn 全局改名 ✅（P1.4）**：`translate_to_rhai_with_module` 按模块前缀限定 fn def/调用点/`__const_` getter/global-store 键；rt.rs `run_rhai_route/run_rhai_func` 入口名参数化（wrapper 传 v2 名，单文件宏传 "route"/"main"）；carrier 表键同步限定。**附带修正本地遮蔽语义**：文件内声明的 fn 现优先于同名 host/prelude fn（JS 遮蔽语义，此前 host 优先是错的），lint 123→119（消除 4 条误报 arity 告警）。
3. **Rust 翻译纯度审计（decision 14，§3.8）**：codegen 期调用图闭包检查，Rust 目标依赖闭包遇 Rhai 落点符号 → 翻译失败，报错带依赖链。
4. 类型规范落地：翻译器 String→ImmutableString/Dynamic 兜底改造 + throw 传播分析（§3.6/§3.7）。
5. `_helpers` 文件合并进主编译单元；`RHAI_HELPER_FNS`、`register_helpers_*`、`extend_host_lifetime!` 标记 deprecated（P5 删）。
6. M7 lint 适配新命名；`handler_` 前缀废弃。✅（见 1c）
7. **手写共享 helpers 入 git**：`output/handlers.rs` 曾因整体 gitignore 误删（2026-09-23 从 `.temp/gbk_cleanup_backup/handlers.rs.bak` 恢复并补导入头/类型名），gitignore 改 `output/*` + `!output/handlers.rs` 白名单。✅

**交付判据**：codegen 全量通过（改名冲突=0 或已消解；Rust 纯度审计给出全语料失败清单并全部消解——改留 Rhai 或上游改 JS）；lint 总数不升；verify_gen/verify_semantic 全绿（探针改用新名）。

### P2 — 全局引擎运行时（✅ 2026-09-24 完成，bridge + znpt 侧）

1. ✅ bridge `global_engine` 模块：`GlobalRuntime` 构建（native hook + 逐文件 compile + eval_ast_as_new + merge assert + register_global_module + **`FILE_ASTS` per-file AST 池**，不合并 AST）、`call()` 封装（`module_of` 反查 → per-file AST 入口 + in_all_namespaces + with_tag，返回 Dynamic）、`call_cast` 类型化封装；6 个单测。
2. ✅ host fn 注册迁移：新 `host_reg_v2!` 宏（12 形状全部 `NativeCallContext` 首参 + `ctx.tag().clone_cast::<Arc<HostCtx>>()` 提取；**全形状 Result 化**——缺 tag 是运行时错误而非错误默认值）；翻译器 host 调用发射保持自由调用，零改动（P0 实证）。
3. ✅ znpt 侧：codegen 生成 `output/v2_runtime.rs`（`HostCtx { host: Arc<dyn Host> }` + NoopHost 全量 stub impl + `build_global_runtime()` 全语料装配 + 文本扫描生成的 fn→module 符号表）。
4. ✅ `v2_smoke` bin 5 探针全过（fn→module 反查、跨文件解析、tag 传播到 sync/async host fn、并发、global seeds）；旧 per-call 路径保留 A/B 一轮后 P5 删。

**交付判据实测**：全语料（prelude + 391 rhai 文件、2141 script fns 合并）启动 **2.3–2.9 s（debug 构建，release 预期显著更低）**；verify_semantic 全绿。

**P2 过程中的四个新发现（已回写设计）**：
- **顶层 const 对 script fn 不可见**：`eval_ast_as_new` 把顶层 const 收进 module variables，但经 namespace 解析的 script fn 读到 `VariableNotFound` → codegen 侧**顶层 const 全量 fn 化**（`__const_{module}_{name}` getter；无引用 const 按 JS 死代码丢弃）。
- **顶层 `global_set(...)` 种子是请求级语义**（写入请求级 Host store）→ codegen 包成零参 `__global_init_{module}` fn，`call()` 在入口前按同 tag 执行**全部**已登记 init fn。全语料顶层语句清零。
- **rhai 匿名闭包名为内容哈希 `anon$<hash>`**，不同文件的相同闭包字面量 merge 冲突但内容一致，`Module::merge` 覆盖无害 → merge assert 对 `anon$` 前缀放行，具名冲突仍 fail-fast。
- **部署约束（与 v1 相同）**：async host fn 需要 tokio multi-thread runtime 上下文（block_in_place + Handle::current）；且**必须在 worker 线程调用**（thread_stack_size ≥64MB）——`block_on` 直接在主线程轮询会因编译深嵌套脚本栈溢出。

### P3 — prelude 去脚本化（✅ 2026-09-24 完成，72df129 / 4ffbca3 + P3.3）

**P3.1 core prelude 原生化（✅）**
- `js2rust-bridge/src/prelude_native.rs`：`#[export_module] prelude_plugin` 承接 prelude_core.rhai 全部 fn（js_truthy/js_eq/js_index/js_number/join/extract/entries/merge_into/replace_all/pad/for_each/filter/flat_map/math_*/js_replace_regex_fn）；`new_rhai_engine` 统一注册 → v1/v2 同一面；prelude_core.rhai 收缩为无 fn 残余。
- 热路径 js_index 用 `&mut Array`/`&mut Map` by-ref 重载（rhai by_value 对容器复用会深拷贝，实测 by_value = `data.take()`）。
- 插件宏实战结论：①同名重载必须 `#[rhai_fn(name=...)]` 改名；②Result 返回必须显式 `return_raw`（否则走 `Dynamic::from(Result)` 需 Clone）；③`Dynamic` 无 `PartialEq`（js_eq 自实现深比较）；④Map key 是 SmartString（rhai 私有别名，引 smartstring crate）；⑤`try_cast` 失败丢值，须用 `try_cast_result`。
- 修正两处旧脚本 bug（verify_semantic 裁决）：`replace_all` 返回新串（原返回 `()`）；`math_asin` 真 asin（原 acos 笔误，routes/92 haversine 依赖）。
- 奇偶锚：18 条硬断言 `prelude_native_test.rs`。

**P3.2 项目 prelude 原生化（✅）**
- `examples/znpt_graphql/src/prelude_native.rs`：`#[export_module] znpt_prelude`——Ⅰ 类 47 fn（route 构造器/字符串/序列化/search_all_card 回调形态）+ Ⅱ 类 host 版（__md5/eop014/015/019/614 走 block_in_place+tag 提 HostCtx；__get_stay_time/__diff2/get_default_ai_wait_time 走 sync host）。
- codegen `generate_v2_runtime` 约定：检测 `<project>/src/prelude_native.rs` 存在 → `scan_exported_rhai_names` 扫导出名 → 从脚本 prelude 剔除生成残余 `v2_prelude.rhai`（Ⅲ 类留脚本：template_func_new/set_new/get_push_ai_value/__flatten_field_mapping/make_multi_step/make531/__get_distance/stringify 助手）→ `#[path]` 挂载 + `register_global_module`。v1 全量脚本 prelude 零改动。
- 插件宏约束补充：私有 helper 必须放 mod 外（mod 内 &-参数/无属性 fn 都会被 codegen 检查）；非接收者位置参数禁 `&mut`。

**P3.3 契约与验证（✅）**
- M8 装配**公式**契约保留（v1 仍用拼接 prelude）；新增 `native_prelude_contract_tests`：①core 原生导出名 ⊆ new_rhai_engine 注册面；②prelude_core.rhai 永久无 fn 断言。
- lint 119 条与 P1.5 基线持平（原生导出经 gen_fn_signatures 自动计入宇宙，零回归）。
- verify_semantic 新增 v2 奇偶段：route 104 经全局 runtime + MockHost tag 复测（case1 native new_route 链、case3 host diff 经 tag），与 v1 tier-2 同输入同期望；native 直接 eval 冒烟。注意：rhai 1.26 small-int 内部变体使 `as_int()` 对小整数失败，取值用 Display 形态。
- v2_smoke 5/5（script fns 2141→2050）；全门禁绿。

**遗留**：Ⅲ 类 8 fn 留脚本（闭包 map/模板插值机制，原生化收益低风险高）；`extract` 数组形态维持旧错误行为（脚本 fn 遮蔽原生，语料未用）；推送积压待凭据修复一次性补推。

### P4 — build.rs 生成模式切换（✅ 2026-09-24 完成，c9bc8af）

1. **✅** `translate_all_with_base` 已是 lib API；codegen bin 保持薄壳（手动触发保留，仍是 translator 变更后的权威重生成入口）。
2. **✅** `examples/znpt_graphql/build.rs`：FNV-1a 指纹（js2rust.toml + data/** 全树 + project_prelude.rhai + src/prelude_native.rs，按 (path,len,content) 排序流式哈希）；命中 `.gen_fingerprint.json`（gitignored）则完全跳写（src/gen mtime 稳定 → rustc 零重编）；漂移则调 translate_all_with_base，翻译错误 panic fail-fast；逐输入发 `cargo:rerun-if-changed`。**不追踪**：js2rust crate 自身变更（需手动 codegen 或删指纹文件）。
3. **✅** `[output].dir = "src/gen"`（决策 10）：全部产物（gen.rs/types.rs/dispatch.rs/rhai_bridge.rs/v2_runtime.rs、per-source rust/、391 rhai 脚本、manifest.json）落 src/gen/ 入 git；bridge! 宏从 config 解析目录，消费端零改动；手写 handlers.rs 迁入 src/gen/（handlers_file 跳写规则继续生效）；output/ 目录退役删除。
4. **✅** 实测：空改动 build 0.26s 无操作；单 JS touch → build script 重跑 + 重生成 + 重编（32s）；恢复后再次 no-op。验证链全绿（verify_gen / verify_semantic v1+tier-2+v2+MockHost / v2_smoke 5/5 / clippy -D 0 / workspace tests）。

**注意**：Windows 下秒内连续 touch + build 可能因 mtime 粒度漏触发（实测一次），touch 后重跑即恢复；产物入 git 后 fresh clone 首次 build 会重生成一遍（内容幂等）。

**遗留**：推送积压（凭据/网络），c9bc8af 等 16+ 提交待补推。

### P5 — 清理

删 per-call engine 路径、RHAI_HELPER_FNS、register_helpers_*、extend_host_lifetime!、静态 HOST_FNS 同步测试、旧 codegen 产物目录；clippy 零警告；`rhaitranslator` 记忆中已知坑（join、\u 转义、replace 原地）复核是否随原生化消除。

## 5. 风险与对策

| 风险 | 对策 |
|------|------|
| **（决策 14）** Rust 纯度审计失败量大（Rust 目标函数依赖 helpers/rhai 产物） | P1 先跑审计输出全量失败清单评估规模，再决定逐条改 JS / 留 Rhai / 扩 prelude Ⅰ 类移植范围；决策权在鹏哥，审计结果先行 |
| eval_ast_as_new 对闭包/`this`/Fn 类型捕获有语义差异（v2 讨论稿已列） | P0-1/2 spike 先行验证；语料中闭包常量形态已确认存在（`__const_` 内），单测覆盖 |
| 391 文件逐个 eval 启动耗时 | P2 实测；超出预算再议并行 eval（merge 串行兜底） |
| 全局改名一次性 diff 大（391 文件） | P1 单独成提交，产物 diff 机器生成不人工审行级；符号表一致性测试护航 |
| `host.` 方法形态与现脚本内既存调用混存期不一致 | P2 一次性全量切换翻译器发射，不留双形态 |
| prelude Ⅱ 类 Dynamic 语义移植走样（to_json null 形态等） | 逐函数单测 + 现有 verify_semantic 探针全量保留护航 |
| 推送凭据偶发失败 | 沿用约定：失败不重试，下阶段先补 push |

## 6. 待确认项（已于 2026-09-23 全部确认）

1. 模块名驼峰切词 ✅（决策 8）
2. 中文文件名统一 hash 后缀 ✅（决策 9）
3. `src/gen/` 入 git、`output/` 废除 ✅（决策 10）
4. 类型规范 ImmutableString/Dynamic 兜底 ✅（决策 11，§3.6）
5. throw → Result<T, Box<EvalAltResult>> ✅（决策 12，§3.7）
6. 不合并 AST，按请求函数定位 per-file AST 入口 ✅（决策 13，§3.3）
7. Rust 翻译函数禁调 rhai fn，违规即翻译失败 ✅（决策 14，§3.8）
