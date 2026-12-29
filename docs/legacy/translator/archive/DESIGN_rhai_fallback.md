---
AIGC:
  ContentProducer: '001191110102MAD55U9H0F10002'
  ContentPropagator: '001191110102MAD55U9H0F10002'
  Label: '1'
  ProduceID: '7b499d66-27ce-4ac8-aae5-4fc7b8dbe6fe'
  PropagateID: '7b499d66-27ce-4ac8-aae5-4fc7b8dbe6fe'
  ReservedCode1: 'c4bd78fd-d685-4f4d-a922-f9cc064e3401'
  ReservedCode2: 'c4bd78fd-d685-4f4d-a922-f9cc064e3401'
---

# js2rust 项目完成度评估与非静态 JS → Rhai 翻译设计方案

> **⚠️ 已被取代（历史文档）**：本文描述的 **Rhai 函数层**（整文件 JS→Rhai 翻译 + 跨层 helper carrier）已于 2026-10-14 **删除**。
> 现行架构见 [`DESIGN_expr_fallback_detail.md`](../DESIGN_expr_fallback_detail.md)（§13 终态架构）：Rhai 只保留**表达式级求值**。
> 本文保留作为设计过程的记录，其中的机制（`run_fn_dyn` / `_helpers.rhai` / 整文件降级）不再存在于代码库。

> 评估日期：2026-09-16  
> 项目路径：`/Volumes/DELL/rust/js2rust`  
> 版本：v0.3.0

---

## 目录

1. [项目完成度评估](#一项目完成度评估)
2. [当前架构与能力边界](#二当前架构与能力边界)
3. [非静态 JS → Rhai 翻译设计方案](#三非静态-js--rhai-翻译设计方案)
4. [JS 兜底策略](#四js-兜底策略)
5. [实施路线图](#五实施路线图)
6. [风险与对策](#六风险与对策)

---

## 一、项目完成度评估

### 1.1 总体完成度：**65%**（纯静态翻译路径已完成，动态翻译+兜底路径未开始）

| 维度 | 完成度 | 说明 |
|------|--------|------|
| Gate 检查器 (G0-G7) | ✅ 100% | 8 条规则全部实现，覆盖 parse/fields/graphql/typeof/dynamic-key/JSDoc/global |
| GraphQL Schema 解析 | ✅ 100% | SDL 解析器完整，支持 list/non-null 修饰符、类型查找 |
| Projection 类型展开 | ✅ 100% | selection set 解析→schema 展开→Rust 结构体生成，含去重/循环检测/指令 |
| JS→Rust 表达式翻译 | ✅ 85% | 6429 行 expr.rs，覆盖字面量/成员链/宿主调用/逻辑运算/数组/对象等 |
| JS→Rust 语句翻译 | ✅ 80% | 3162 行 stmt.rs，覆盖 if/else/return/switch/for-of/forEach 内联等 |
| 代码生成管线 | ✅ 90% | codegen.rs 输出 types.rs/dispatch.rs/gen.rs，含编译验证 |
| CLI 工具链 | ✅ 100% | 10 个 binary（scan/codegen/translate_all_scan/verify_compile 等） |
| 测试覆盖 | ⚠️ 60% | 25 个单元测试（schema+projection），翻译器本身无单元测试 |
| **非静态 JS → Rhai 翻译** | ❌ **0%** | 完全未实现，无 rhai 依赖、无 rhai 代码生成 |
| **JS 兜底运行时** | ❌ **0%** | 当前仅生成 stub handler 注释，无 JS 引擎兜底 |

### 1.2 语料库翻译现状（321 个路由文件）

```
321 个路由文件
├── Gate 通过: 204 个 (63.6%)
│   ├── 翻译成功: 177 个 (87.0%)     ← 纯 Rust handler
│   └── 翻译失败: 27 个 (13.0%)      ← 当前生成 stub，目标走 Rhai 翻译
└── Gate 失败: 117 个 (36.4%)        ← 当前生成 stub，目标走 Rhai 翻译或 JS 兜底

71 个 func 文件
└── Gate 失败: 71 个 (100%)          ← 当前生成 stub，目标走 Rhai 翻译或 JS 兜底

15 个 js 库文件
├── Gate 通过: 7 个 (typedef)        ← 无需翻译
└── Gate 失败: 8 个 (功能库)         ← 已内联为 Host trait 方法
```

### 1.3 翻译失败的 27 个路由分类

| 失败类别 | 数量 | 根因 |
|----------|------|------|
| chain_outside_projection | 4 | 访问了 fields 未声明的字段 |
| await_expression_position | 2 | await 在非预期位置（await routeWarmHeart / await eval） |
| host_call_arg_json | 2 | 宿主调用的参数是动态 JSON 数组 |
| missing_argument | 2 | 宿主调用缺少必需参数 |
| new_route_arg_type | 2 | newRoute 参数是 Option<string> 而非确定类型 |
| try_statement | 1 | try/catch 不支持 |
| 各种边缘类型 | 14 | padStart/toLocaleString/ternary_mixed_types 等 |

### 1.4 代码量统计

| 组件 | 行数 | 状态 |
|------|------|------|
| expr.rs（表达式翻译） | 6,429 | 核心完成 |
| stmt.rs（语句翻译） | 3,162 | 核心完成 |
| projection.rs（投影+代码生成） | 1,205 | 完成 |
| codegen.rs（全量生成） | 1,196 | 完成 |
| js_parser.rs（Gate 信息提取） | 454 | 完成 |
| gate.rs（Gate 规则） | 387 | 完成 |
| jsvalue.rs（值 IR） | 394 | 完成 |
| env.rs（翻译环境） | 271 | 完成 |
| schema_parser.rs | 264 | 完成 |
| bin/（10 个 CLI） | ~1,420 | 完成 |
| **源码合计** | **~18,200** | — |
| **生成产物** | **~13,700** | gen.rs(8311) + types.rs(3258) + handlers.rs(1875) + dispatch.rs(238) |

### 1.5 技术债

- ❌ 翻译器无单元测试（expr.rs 6429 行、stmt.rs 3162 行均无 `#[cfg(test)]`）
- ❌ `expr.rs` 和 `stmt.rs` 严重过大，需拆分为子模块
- ❌ 无 Rhai 相关代码
- ❌ 无 JS 运行时兜底机制
- ⚠️ 仅 1 处 TODO 标记（codegen.rs 中 stub handler 注释）

---

## 二、当前架构与能力边界

### 2.1 现有架构

```
┌─────────────────────────────────────────────────────┐
│                   js2rust 管线                        │
│                                                       │
│  JS 源文件 ──→ oxc 解析 ──→ Gate 检查 (G0-G7)        │
│                                  │                    │
│                          ┌───────┴───────┐            │
│                          │               │            │
│                     Gate 通过        Gate 失败       │
│                          │               │            │
│                   JS→Rust 翻译      生成 stub        │
│                    (expr+stmt)    (注释占位)         │
│                          │               │            │
│                          ▼               ▼            │
│                    纯 Rust handler   stub handler    │
│                          │               │            │
│                          └───────┬───────┘            │
│                                  ▼                    │
│                    gen.rs + types.rs + dispatch.rs   │
│                          │                            │
│                          ▼                            │
│                    编译验证 (verify_compile)          │
└─────────────────────────────────────────────────────┘
```

### 2.2 能力边界

**能翻译的（静态子集）：**
- `export async function route(code)` / `route(code, extra)` / `route(code, {a, b})`
- `const order = await load(code, fields)` → 投影结构体反序列化
- 投影成员链 `order.a?.b?.c`（类型化 Option<T> 访问）
- if/else-if/else、switch、for-of、forEach 内联
- 50+ 宿主函数调用（save/pushLog/graphql/java/golang/redis/pay/...）
- 路由构造器（newRoute/newDelay/newMsg/newSuccess/...）
- JSDoc 类型推断（boolean/string/number/string[]/Object）

**不能翻译的（非静态子集）：**
- try/catch 语句
- `eval()` 动态代码执行
- 动态属性键 `obj[variable]`
- `typeof` 类型检查
- 动态 graphql 模板插值（非简单变量）
- 在投影树之外的成员访问
- `padStart`、`toLocaleString`、`replaceAll` 等部分字符串方法
- 数组 sort 回调、Date 运算
- func/ 目录的全部 71 个校验脚本

---

## 三、非静态 JS → Rhai 翻译设计方案

### 3.1 设计目标

将当前 **Gate 失败 + 翻译失败** 的文件（117 + 27 + 71 = 215 个）通过 Rhai 翻译实现运行，无法翻译到 Rhai 的用原始 JS 兜底。

### 3.2 三级翻译策略

```
JS 源文件
    │
    ▼
┌──────────────┐
│  第一级：Gate  │  静态可判定子集
│  检查通过？    │
└──────┬───────┘
       │ 是
       ▼
┌──────────────┐
│ 第二级：JS→   │  翻译失败（27 个路由）
│ Rust 翻译    │
│ 成功？        │
└──────┬───────┘
       │ 否 ──────────────────┐
       │ 是                    │
       ▼                       ▼
┌──────────────┐     ┌──────────────────┐
│ 纯 Rust      │     │ 第三级：JS→Rhai   │  新增
│ handler      │     │ 翻译             │
│ (零开销)     │     └────────┬─────────┘
└──────────────┘              │
                     ┌────────┴─────────┐
                     │ 翻译成功？        │
                     └────────┬─────────┘
                              │
                     ┌────────┴────────┐
                     │ 是              │ 否
                     ▼                 ▼
              ┌──────────────┐  ┌──────────────┐
              │ Rhai 脚本     │  │ JS 兜底      │  新增
              │ handler       │  │ (QuickJS)    │
              │ (低开销)      │  │ (原引擎兼容) │
              └──────────────┘  └──────────────┘
```

### 3.3 Rhai 翻译器架构

```
src/
├── rust_translator/         # 现有：JS → Rust 翻译器
│   ├── mod.rs
│   ├── env.rs
│   ├── error.rs
│   ├── expr.rs
│   ├── stmt.rs
│   └── jsvalue.rs
│
├── rhai_translator/        # 新增：JS → Rhai 翻译器
│   ├── mod.rs              # 翻译入口 + TranslateOutcome
│   ├── env.rs              # Rhai 翻译环境（作用域+上下文）
│   ├── error.rs            # Rhai 翻译错误分类
│   ├── expr.rs             # 表达式翻译（JS AST → Rhai 表达式）
│   ├── stmt.rs             # 语句翻译（JS AST → Rhai 语句）
│   ├── host_bridge.rs      # 宿主函数桥接定义（JS 库函数 → Rhai 注册函数）
│   └── value.rs            # Rhai 值表示 + 类型映射
│
├── fallback/               # 新增：JS 兜底运行时
│   ├── mod.rs              # 兜底策略选择器
│   ├── builtin_gen.rs      # 生成builtin JS handler（调用QuickJS执行原始JS）
│   └── classify.rs         # 翻译失败原因 → 兜底策略分类
│
└── codegen/
    └── mod.rs              # 修改：三级代码生成器
```

### 3.4 Rhai 翻译器详细设计

#### 3.4.1 翻译入口

```rust
/// rhai_translator/mod.rs

use oxc::allocator::Allocator;
use oxc::parser::Parser;
use oxc::span::SourceType;

/// 结果：成功翻译为 Rhai 脚本，或无法翻译
pub enum RhaiTranslateOutcome {
    /// 成功翻译为 Rhai 脚本文本
    Translated { rhai_script: String, host_deps: Vec<HostDep> },
    /// 无法翻译，附带原因
    Failed(RhaiTranslateError),
}

pub fn translate_to_rhai(
    rel_path: &str,
    js_source: &str,
    file_kind: FileKind,  // Route 或 Func
) -> RhaiTranslateOutcome {
    // 1. oxc 解析（复用现有解析器）
    let allocator = Allocator::default();
    let source_type = SourceType::from_path(rel_path).unwrap_or(SourceType::mjs());
    let ret = Parser::new(&allocator, js_source, source_type).parse();
    if !ret.diagnostics.is_empty() {
        return RhaiTranslateOutcome::Failed(RhaiTranslateError::ParseFailed(...));
    }

    // 2. 识别入口函数（route 或 main）
    let entry = match find_entry_function(&ret.program, file_kind) {
        Some(f) => f,
        None => return RhaiTranslateOutcome::Failed(RhaiTranslateError::NoEntryFunction),
    };

    // 3. 翻译为 Rhai
    let mut ctx = RhaiCtx::new(rel_path, js_source, file_kind);
    match stmt::translate_function_body(&mut ctx, entry) {
        Ok(script) => RhaiTranslateOutcome::Translated {
            rhai_script: script,
            host_deps: ctx.host_deps.into_iter().collect(),
        },
        Err(e) => RhaiTranslateOutcome::Failed(e),
    }
}
```

#### 3.4.2 Rhai 与 JS 的语法映射

Rhai 原生支持大量 JS 语法，翻译器主要处理**语法差异**和**宿主函数桥接**：

| JS 语法 | Rhai 对应 | 翻译难度 |
|---------|----------|----------|
| `const x = ...` / `let x = ...` | `let x = ...;` | 无差异 |
| `if/else if/else` | `if ... { } else if ... { } else { }` | 无差异 |
| `for (const x of arr)` | `for x in arr { }` | 低 |
| `arr.forEach(fn)` | `for item in arr { ... }` | 低（内联） |
| `try { } catch(e) { }` | `try { } catch(e) { }` ✅ | **无差异（Rhai 原生支持）** |
| `typeof x` | `type_of(x)` | 低 |
| `obj[key]` 动态属性 | `obj[key]` ✅ | **无差异（Rhai 原生支持）** |
| `arr.map/filter/find` | `arr.map(filter_fn)` 或内联 for | 中（Rhai 闭包语法不同） |
| 箭头函数 `(x) => x + 1` | `|x| x + 1` | 低（语法替换） |
| `async/await` | `await expr` ✅ | **Rhai 支持 async/await** |
| 模板字符串 `` `Hello ${name}` `` | `"Hello " + name` | 低（Rhai 无模板字面量） |
| `JSON.stringify(obj)` | `to_json(obj)` 或自定义 | 中（需注册） |
| `JSON.parse(str)` | `from_json(str)` 或自定义 | 中（需注册） |
| `new Date()` | `timestamp()` 或自定义 | 中（需注册） |
| `throw "msg"` | `throw "msg"` ✅ | 无差异 |
| `switch/case` | `switch` ✅ | 无差异（Rhai 支持） |
| `?.` 可选链 | 手动 `if x != () { x.field }` | 中 |
| `===` / `!==` 严格相等 | `==` / `!=`（Rhai 无 ===） | 低（Rhai 默认严格） |
| 对象字面量 `{a: 1}` | `#{a: 1}` | 低（语法替换） |
| 数组方法 `includes/push` | `contains()` / `push()` | 中（部分需注册） |
| `replaceAll` 等字符串方法 | 自定义注册函数 | 中 |
| `eval()` | ❌ 支持不了 | 高（直接走 JS 兜底） |

#### 3.4.3 宿主函数桥接

Rhai 通过 `Engine::register_fn` 注册 Rust 函数供脚本调用。我们需要为所有 JS 库函数注册 Rhai 等价物：

```rust
/// rhai_translator/host_bridge.rs

/// 宿主函数依赖：翻译过程中收集，用于生成注册代码
#[derive(Debug, Clone, Hash, Eq, PartialEq)]
pub enum HostDep {
    // 异步操作类
    Load,           // load(code, fields) -> order_data
    Save,           // save(code, data)
    PushLog,        // push_log(code, msg)
    Graphql,        // graphql(query) -> result
    GraphqlThrow,   // graphql_throw(query) -> result
    Java,           // java(api, params) -> result
    Golang,         // golang(api, params) -> result
    FuncScript,     // func_script(name, params) -> result
    Cancel,         // cancel(code)
    Sleep,          // sleep(ms)
    UpdateStatus,   // update_status(code, status)

    // Redis 类
    RedisGet, RedisSet, RedisExists, RedisDel, RedisTryLock,
    RedisIncr, RedisExpire, RedisTTL, RedisHGet, RedisSRemove,

    // 支付类
    PayCreate, PayClose, PayQuerySign, PayMerge, CrmRefund,

    // 工具类
    SendSMS, SendQYWX, SendTemplateSMS,
    GetAddressByGPS, NewID, Eop157,

    // 路由构造
    NewRoute, NewDelay, NewMsg, NewSuccess, NewMsgAndDelay, NewDelayShort,

    // 时间工具
    Diff, GetCurrentTime, GetTimeWithFormat, GetStayTime,

    // 其他
    Debug,
    // ... 完整列表参照现有 50+ 宿主映射表
}

/// 生成 Rhai 引擎初始化代码（注册所有用到的宿主函数）
pub fn gen_engine_init(host_deps: &[HostDep]) -> String {
    let mut code = String::new();
    code.push_str("// Rhai engine initialization\n");
    for dep in host_deps {
        code.push_str(&format!("engine.register_fn(\"{}\", host_{});\n",
            dep.rhai_name(), dep.rust_fn_name()));
    }
    code
}

/// 生成单个 Rhai handler 函数
pub fn gen_rhai_handler(
    fn_name: &str,
    rhai_script: &str,
    host_deps: &[HostDep],
) -> String {
    format!(r#"
/// Auto-translated from JS to Rhai.
#[allow(non_snake_case, unused_variables)]
async fn {fn_name}(code: &str, extra: &str, host: &dyn Host) -> Result<Route, String> {{
    let script = r#"{rhai_script}"#;

    // Execute via Rhai engine with host bridge
    let mut engine = rhai::Engine::new();
    {host_registrations}

    let result = engine.eval::<rhai::Dynamic>(script)
        .map_err(|e| format!("Rhai eval error: {{}}", e))?;

    // Convert Rhai result to Route
    rhai_result_to_route(result)
        .ok_or_else(|| "Rhai script returned non-Route value".to_string())
}}
"#,
        fn_name = fn_name,
        rhai_script = rhai_script,
        host_registrations = gen_engine_init(host_deps),
    )
}
```

#### 3.4.4 Host Bridge Trait

Rhai 函数需要访问底层 Host trait（与纯 Rust handler 共享同一个 Host）：

```rust
/// 运行时 Host 桥接：Rhai 调用 → Host trait 方法
/// 在 znpt_graphql 中实现，js2rust 只生成调用代码

/// 翻译后的 Rhai 脚本通过这个桥接调用宿主能力
pub trait RhaiHostBridge {
    fn load(&mut self, code: &str, fields: &str) -> Result<rhai::Dynamic, String>;
    fn save(&mut self, code: &str, data: rhai::Dynamic) -> Result<(), String>;
    fn push_log(&mut self, code: &str, msg: &str) -> Result<(), String>;
    fn graphql(&mut self, query: &str) -> Result<rhai::Dynamic, String>;
    fn graphql_throw(&mut self, query: &str) -> Result<rhai::Dynamic, String>;
    fn java(&mut self, api: &str, params: rhai::Dynamic) -> Result<rhai::Dynamic, String>;
    fn golang(&mut self, api: &str, params: rhai::Dynamic) -> Result<rhai::Dynamic, String>;
    fn func_script(&mut self, name: &str, params: rhai::Dynamic) -> Result<rhai::Dynamic, String>;
    fn debug(&mut self, msg: &str);
    fn new_route(&mut self, step: i64) -> rhai::Dynamic;
    fn new_delay(&mut self, ms: i64) -> rhai::Dynamic;
    fn new_msg(&mut self, msg: &str) -> rhai::Dynamic;
    fn new_success(&mut self) -> rhai::Dynamic;
    fn diff(&mut self, timestamp: i64) -> i64;
    fn sleep(&mut self, ms: i64) -> Result<(), String>;
    // ... 50+ methods
}
```

#### 3.4.5 翻译策略：宽松模式

与 JS→Rust 翻译器的核心区别：**Rhai 翻译器使用宽松模式**，不要求静态类型可判定，而是：

1. **不检查 Gate 规则**：动态属性键、typeof、try/catch 全部允许
2. **不做投影树约束**：成员访问不做编译期字段存在性检查
3. **动态类型**：所有变量类型为 `rhai::Dynamic`，不做静态类型推断
4. **宿主调用动态分发**：参数类型不做编译期检查，运行时桥接层处理类型转换
5. **失败即降级**：遇到无法翻译的语法（如 `eval`）直接返回 `Failed`，走 JS 兜底

```rust
/// rhai_translator/stmt.rs 核心差异

fn translate_try_statement(
    cx: &mut RhaiCtx,
    try_block: &Block,
    catch_param: Option<&str>,
    catch_block: &Block,
) -> Result<String, RhaiTranslateError> {
    // JS: try { ... } catch (e) { ... }
    // Rhai: try { ... } catch (e) { ... }  ← 直接保留！
    let try_body = translate_block(cx, try_block)?;
    let catch_body = translate_block(cx, catch_block)?;
    let param = catch_param.unwrap_or("_err_");
    Ok(format!("try {{\n{}\n}} catch ({}) {{\n{}\n}}", try_body, param, catch_body))
}

fn translate_dynamic_member(
    cx: &mut RhaiCtx,
    object: &str,
    key: &str,  // 动态 key 表达式
) -> Result<String, RhaiTranslateError> {
    // JS: obj[varKey]
    // Rhai: obj[varKey]  ← 直接保留！
    Ok(format!("{}[{}]", object, key))
}

fn translate_typeof(expr: &str) -> Result<String, RhaiTranslateError> {
    // JS: typeof x
    // Rhai: type_of(x)
    Ok(format!("type_of({})", expr))
}
```

#### 3.4.6 不支持翻译到 Rhai 的语法（直接走 JS 兜底）

| 语法 | 原因 | 涉及文件 |
|------|------|----------|
| `eval(...)` | Rhai 无代码动态执行 | routes/数据修复.js |
| `new Function(...)` | 同上 | — |
| `import()` 动态导入 | Rhai 无模块系统 | — |
| `with` 语句 | Rhai 不支持 | — |
| `Symbol` / `Proxy` / `Reflect` | ES 高级特性 | — |
| `WeakMap` / `WeakSet` | 弱引用 | — |
| `SharedArrayBuffer` / `Atomics` | 并发原语 | — |

---

## 四、JS 兜底策略

### 4.1 兜底分类器

```rust
/// fallback/classify.rs

/// 翻译失败原因 → 兜底策略
pub enum FallbackStrategy {
    /// 生成调用 QuickJS 执行原始 JS 的 handler
    JsRuntime {
        js_source: String,
        file_kind: FileKind,
    },
    /// 无法运行（极少数情况）
    Unrunnable(String),
}

pub fn classify_fallback(
    rel_path: &str,
    js_source: &str,
    rust_translate_err: Option<&TranslateError>,
    rhai_translate_err: Option<&RhaiTranslateError>,
) -> FallbackStrategy {
    // eval / new Function → JS 兜底
    // 其他所有失败 → JS 兜底
    // 理论上所有 JS 都可以被 QuickJS 执行
    FallbackStrategy::JsRuntime {
        js_source: js_source.to_string(),
        file_kind: detect_file_kind(rel_path),
    }
}
```

### 4.2 JS 兜底 Handler 生成

```rust
/// fallback/builtin_gen.rs

/// 生成 JS 兜底 handler：将原始 JS 嵌入，运行时通过 QuickJS 执行
pub fn gen_js_fallback_handler(
    fn_name: &str,
    rel_path: &str,
    js_source: &str,
    file_kind: FileKind,
) -> String {
    // 将 JS 源码 base64 编码嵌入（避免转义问题）
    let js_b64 = base64::encode(js_source);
    let entry = match file_kind {
        FileKind::Route => "route",
        FileKind::Func => "main",
    };

    format!(r#"
/// Fallback handler: runs original JS via QuickJS runtime.
#[allow(non_snake_case, unused_variables)]
async fn {fn_name}(code: &str, extra: &str, host: &dyn Host) -> Result<Route, String> {{
    let js_source = base64_decode("{js_b64}");
    let result = quickjs_runtime::execute_route(&js_source, "{entry}", code, extra, host)
        .map_err(|e| format!("JS runtime error in {rel_path}: {{}}", e))?;
    Ok(result)
}}
"#,
        fn_name = fn_name,
        js_b64 = js_b64,
        entry = entry,
        rel_path = rel_path,
    )
}
```

### 4.3 运行时架构（三级共存）

```
┌──────────────────────────────────────────────────────────────────┐
│                    znpt_graphql 运行时                            │
│                                                                  │
│  dispatch.rs 路由表                                              │
│  ┌──────────────────────────────────────────────────────────┐   │
│  │  match route_id {                                        │   │
│  │    "51" => handler_route51(code, extra, host).await,    │   │  纯 Rust
│  │    "117" => handler_route117(code, extra, host).await,  │   │  Rhai 脚本
│  │    "数据修复" => handler_route_数据修复(..).await,      │   │  JS 兜底
│  │    _ => handler_default(code, extra, host).await,        │   │
│  │  }                                                       │   │
│  └──────────────────────────────────────────────────────────┘   │
│                                                                  │
│  ┌─────────────────┐  ┌─────────────────┐  ┌────────────────┐  │
│  │ 纯 Rust handler │  │ Rhai 引擎        │  │ QuickJS 引擎   │  │
│  │ (零开销)        │  │ (低开销)        │  │ (原引擎兼容)   │  │
│  │                 │  │                 │  │                │  │
│  │ 直接调用        │  │ Engine::eval    │  │ execute_route  │  │
│  │ Host trait      │  │ + host bridge   │  │ + host bridge  │  │
│  └────────┬────────┘  └────────┬────────┘  └───────┬────────┘  │
│           │                    │                   │            │
│           └────────────────────┴───────────────────┘            │
│                                │                                │
│                                ▼                                │
│                    ┌──────────────────────┐                     │
│                    │   Host Trait         │                     │
│                    │ (save/load/graphql   │                     │
│                    │  /redis/pay/...)     │                     │
│                    └──────────────────────┘                     │
└──────────────────────────────────────────────────────────────────┘
```

---

## 五、实施路线图

### 阶段 1：Rhai 翻译器 MVP（预计 2-3 周）

**目标**：将翻译失败的 27 个路由文件翻译为 Rhai

| 步骤 | 内容 | 工作量 |
|------|------|--------|
| 1.1 | 添加 rhai 依赖到 Cargo.toml | 0.5 天 |
| 1.2 | 创建 `rhai_translator/` 模块骨架 | 1 天 |
| 1.3 | 实现语句翻译：if/else/return/try-catch/switch/for-of | 3 天 |
| 1.4 | 实现表达式翻译：字面量/标识符/成员链/调用/模板字符串/箭头函数 | 3 天 |
| 1.5 | 实现宿主函数桥接定义（host_bridge.rs） | 2 天 |
| 1.6 | 实现 `translate_to_rhai()` 入口 + rhai_all_scan CLI | 1 天 |
| 1.7 | 编写测试：覆盖 27 个翻译失败的 routes | 2 天 |
| 1.8 | 集成到 codegen 管线：Rust→Rhai→JS 三级 fallback | 2 天 |

### 阶段 2：JS 兜底机制（预计 1 周）

**目标**：为无法翻译到 Rhai 的文件生成 JS 兜底 handler

| 步骤 | 内容 | 工作量 |
|------|------|--------|
| 2.1 | 创建 `fallback/` 模块 | 0.5 天 |
| 2.2 | 实现兜底分类器 | 0.5 天 |
| 2.3 | 实现 JS 兜底 handler 生成器 | 1 天 |
| 2.4 | 集成到 codegen 管线 | 1 天 |
| 2.5 | 验证所有 407 个文件都有可执行 handler | 2 天 |

### 阶段 3：Gate 失败文件翻译（预计 2-3 周）

**目标**：将 117 个 Gate 失败路由 + 71 个 func 文件尽量翻译为 Rhai

| 步骤 | 内容 | 工作量 |
|------|------|--------|
| 3.1 | 扩展 Rhai 翻译器：支持动态属性键、typeof | 2 天 |
| 3.2 | 扩展 Rhai 翻译器：支持动态 graphql 模板插值 | 2 天 |
| 3.3 | 扩展 Rhai 翻译器：支持 func/ 入口函数 (main) | 1 天 |
| 3.4 | 支持 verifyFuncTemplate 模式 | 2 天 |
| 3.5 | 实现 Date/JSON/字符串方法注册函数 | 3 天 |
| 3.6 | 批量验证 + 边缘 case 修复 | 3 天 |

### 阶段 4：优化与清理（预计 1-2 周）

| 步骤 | 内容 | 工作量 |
|------|------|--------|
| 4.1 | 为 Rhai 翻译器添加单元测试 | 3 天 |
| 4.2 | 性能基准：Rust vs Rhai vs JS 兜底的延迟对比 | 2 天 |
| 4.3 | 拆分 expr.rs/stmt.rs 为子模块 | 2 天 |
| 4.4 | 更新 README 和文档 | 1 天 |

---

## 六、风险与对策

### 6.1 Rhai 异步支持

**风险**：Rhai 的 async/await 支持基于 `async-starter` 特性，可能不够成熟。

**对策**：
- 启用 rhai 的 `async-std` feature
- 宿主函数返回 `Result<Dynamic, Box<dyn Error>>`，在 Rust 侧异步执行后同步返回
- 如果 Rhai async 不稳定，改为回调模式：Rhai 脚本通过 `yield` 暂停，Rust 侧异步执行宿主调用后恢复

### 6.2 Rhai 与 JS 语义差异

**风险**：Rhai 的类型系统与 JS 有细微差异（如 `==` vs `===`、truthiness 规则、数字精度）。

**对策**：
- 注册自定义 `js_eq(a, b)` / `js_strict_eq(a, b)` 函数替代原生 `==`
- 注册 `js_truthy(x)` 函数用于 if 条件
- 数字统一用 `f64`（Rhai 默认），避免 i64 精度问题
- 预定义 JS 兼容 prelude 脚本，每个 Rhai handler 前注入

### 6.3 JS 兜底性能

**风险**：QuickJS 启动 + JS 执行开销可能显著。

**对策**：
- 保持 QuickJS 引擎实例池（复用而非每次创建）
- 将 JS 源码预编译为 QuickJS bytecode 缓存
- Rhai 翻译覆盖率尽量提高，减少需要 JS 兜底的文件数

### 6.4 宿主函数桥接一致性

**风险**：三级 handler（Rust/Rhai/JS）调用同一个 Host trait，参数类型转换可能不一致。

**对策**：
- 统一 Host trait 定义，所有级别共享
- Rhai 桥接层做 `Dynamic → 具体类型` 转换，失败时报错而非静默
- JS 桥接层保持与现有 rquickjs 实现一致
- 建立交叉验证测试：同一路由用三种方式执行，结果必须一致

---

## 附：预期最终覆盖率

| 翻译级别 | 路由文件数 | 占比 | func 文件数 | 占比 |
|----------|-----------|------|------------|------|
| 纯 Rust handler | ~177 | 55.1% | 0 | 0% |
| Rhai 脚本 handler | ~130 | 40.5% | ~60 | 84.5% |
| JS 兜底 handler | ~14 | 4.4% | ~11 | 15.5% |
| **合计可执行** | **~321** | **100%** | **~71** | **100%** |

> Rhai 翻译覆盖率为预估值，实际取决于 func/ 文件中 eval 等不可翻译语法的比例。
> 路由中仅 `数据修复.js`（eval）确认必须走 JS 兜底，其余 13 个预估为边缘 case。