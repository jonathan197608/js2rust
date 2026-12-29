# cargo-js2rust

`js2rust` 的唯一命令行入口（只做 cargo 子命令，不另发二进制、不给短别名）。

```sh
cargo js2rust check    --config js2rust.toml   # 四道门，error 档不合退 1
cargo js2rust manifest --config js2rust.toml   # 打印/落盘清单
cargo js2rust sites    --config js2rust.toml   # 列出内联 GraphQL/SQL 站点
cargo js2rust report   --config js2rust.toml   # Markdown 体检报告
cargo js2rust baseline --config js2rust.toml   # 重写 G4 基线
cargo js2rust version  --config js2rust.toml   # 版本 + 配置指纹 + 引擎指纹
```