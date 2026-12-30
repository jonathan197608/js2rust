# 历史方案（只读）

这里放三个已经退役的东西，保留只为「有人拿着旧配置/旧版本进来时能对上话」。

## 1. 0.5.x：JS → Rust 全量翻译器（已废弃，全部版本已 yank）

- 代码：`git show fc39ba35:crates/js2rust/src` 可取回（当前树里已删除）。
- 结论：翻译器本体不收敛。语料是「调用宿主函数的编排层」，把它翻成 Rust，
  收益主要是「少一个运行时」，代价是语义要逐条对齐 —— 跑了两年的 rquickjs 稳定性
  会被换实现清零，而静态价值的 90%（宿主契约、GraphQL 串、SQL 串）在检查层面就能拿到。
- 处置：`js2rust` / `js2rust-bridge` / `js2rust-bridge-macro` 的旧版本已全部 yank，
  同一条版本线从 **0.20.0** 重新起版。

## 2. `schema = "v3"` 配置

0.5.x 的 `js2rust.toml` 描述的是「翻译产物怎么落到 `src/gen/`」：`[output].dir`、
`[routes]`、`[func]`、`[lib]`、模板构造器……0.20.0 的 v4 只描述四件事
（`[corpus]` / `[host]` / `[gates]` / `[bundle]`），两者没有可迁移的对应关系。

遇到 v3 配置时，工具报错并指到这里，而不是猜着兼容 —— 猜错的代价是门禁静默失效。

| v3 | v4 | 说明 |
|----|----|------|
| `[output].dir` | `[bundle].out` | 从「生成 Rust 源码目录」变成「生成 `.jshb` 容器目录」 |
| `[routes]` / `[func]` / `[lib]` 表 | `[corpus].routes/func/libs` glob | 从「逐文件登记」变成「按 glob 扫」 |
| `[host]` 大写表 + 构造器/模板 | `[host.funcs]` 契约表 | 只留 `params / min_params / async / returns / slot / alias` |
| — | `[gates]` | 新增：五道门档位（off/warn/error） |

## 3. Rhai / 全量转译运行期

`js2rust-bridge` 在 0.1.x 时代是「Rhai + 生成的 Rust 模块」；archived 记录里还有
更早的「给 js2rust 生成的 Zig 代码做 FFI bridge」世代（0.8–0.18）。
现在运行期只有一条路：**rquickjs + 内嵌 QuickJS 字节码**，见 `docs/BYTECODE.md`。
