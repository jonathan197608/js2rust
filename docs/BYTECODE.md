# 内嵌 QuickJS 字节码：能做什么、绑了什么、别指望什么

## 结论先行

- **不换引擎**。宿主项目已在 rquickjs 上跑了多年，语义稳定性是资产；本仓库只加
  「编译期检查」与「按名字取字节码」两件事，引擎仍是同一个。
- **字节码不是代码保护**。QuickJS 字节码可被反编译回近似源码；`strip_source` 只是
  不让 `Function.prototype.toString()` 直接把源码吐出来，不是加密。
- **字节码与引擎强绑定**。`BC_VERSION`、`CONFIG_BIGNUM`、`CONFIG_SHORT_OPCODES`
  任一不同，同一份源码编出的 `.qbc` 就可能读不了。所以容器头里必须有引擎指纹，
  运行期先比指纹再读。

## 三个已经踩到的坑

1. **`Module::write` 在 rquickjs 0.14 挂在 `Module<Evaluated>` 上**
   ⇒ 想拿字节码，可能必须先把模块 `eval()`，而 `eval()` 会**真的执行顶层代码**。
   对策：`[host]` 里声明「这台引擎上装什么」，生成期自动生成 **stub 宿主**
   （`async_` 返回已 resolve 的 Promise、`slot` 返回可写空对象），让编译期执行是安全的。
   M1 第一件事就是实测这条路径（能不能不执行就拿到 `.qbc`）。

2. **resolver v2/v3 下，`[build-dependencies] js2rust` 与 `[dependencies] js2rust-bridge`
   是两个构建图**，`rquickjs` 的 feature 可能分裂（BIGNUM / SHORT_OPCODES 不同 ⇒
   字节码不可读）。对策：
   - 两侧都用 `[workspace.dependencies] rquickjs = { version = "0.14", features = [...] }`；
   - 两个 crate 各导出 `engine_fingerprint()`，容器头写入生成期的值，运行期比对；
   - `js2rust-audit` 里加相等断言。

3. **`.qbc` 只存 `OUT_DIR`**：绝不入库、不进发布包、不跨平台共享。按
   `(源码 sha256, engine_fp)` 做增量缓存；换平台就从源码重编。

## `WriteOptions` 取舍

| 选项 | 取值 | 理由 |
|------|------|------|
| `endianness` | Little | 与容器一致，跨端序不假装兼容 |
| `allow_shared_array_buffer` | false | 不暴露跨线程共享缓冲，减小攻击面 |
| `object_reference` | false | 不引外部对象引用表，容器可自洽 |
| `strip_source` | true | 去源码文本，避免 `toString()` 直接拿到源码 |
| `strip_debug` | **false** | 保留行号：线上报错要能指到 JS 行，比省几百 KB 值钱 |

代价（实测口径）：源码 180 KB → 字节码约 801 KB（≈4.4 倍），加载 675 ms → 139 ms。
体积换启动时间，对「每次请求新建 Runtime」这种用法尤其值。

## 容器 `.jshb` 格式

```text
magic      [u8;4]  = "JSRB"
fmt        u16     = 1
flags      u16     bit0 strip_source / bit1 strip_debug
engine_fp  [u8;32] 编译这批字节码的引擎指纹
count      u32
条目 × count {
  name_len u32, name          # 相对语料根、无 .js 后缀，call() 用它
  qbc_len  u32, qbc           # QuickJS 字节码
  sha256   [u8;32]            # 该条 qbc 的摘要
  export_n u32, export × { len u32, bytes }
}
```

实现：`js2rust_bridge::bundle::{write, Bundle::parse, Bundle::verify_engine}`（纯 Rust，
无引擎依赖，可单测）。生成期写、运行期读，两侧同一条 `sha256` 实现。

## 引擎指纹

当前是**声明式**：`js2rust_bridge::engine::ENGINE_SPEC` 是「rquickjs 版本 + 编译开关」的
一行文本，指纹是它的 SHA-256。M1 接进真实引擎后，同一函数改为创建一次
`rquickjs::Runtime` 实测（`typeof BigInt` 探 BIGNUM），函数签名与写入位置不变。

## M1 要落的两件事

1. **`install!(ctx, Host)`**：把宿主函数注册进 `Ctx`，并把 `HostContract` 与容器条目对齐
   （`js2rust_bridge::contract::{check_host, check_bundle, require_entries}` 已就绪）。
2. **`call(name, args) -> Result<Value>`**：按名字取 qbc → `Module::load` → 取 `main` 结果。
   错误要区分「容器里没有这个脚本」（装配错误，启动期就该发现）与「脚本执行失败」
   （业务错误，带 JS 行号）。

在 M1 落地前，报告里 G2 明确打 `[PEND]`；运行期 `install!/call` 不在 0.20.0 的承诺面内。
