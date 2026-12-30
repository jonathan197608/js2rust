# cargo-js2rust

`js2rust` 的唯一命令行入口（只做 cargo 子命令，不另发二进制、不给短别名）。

```sh
cargo js2rust check    --config js2rust.toml   # 五道门；有 error 档不合即退 1
cargo js2rust manifest --config js2rust.toml   # 打印清单（可 --out 落盘）
cargo js2rust bundle   --config js2rust.toml   # 编字节码、打 .jshb（只编译不执行）
cargo js2rust dts      --config js2rust.toml   # 生成 .d.ts（--out 可选）
cargo js2rust sites    --config js2rust.toml   # 列出内联 GraphQL/SQL 站点
cargo js2rust report   --config js2rust.toml   # Markdown 体检报告（门禁不过退 1）
cargo js2rust baseline --config js2rust.toml   # 重写 G4 类型债务基线
cargo js2rust version  --config js2rust.toml   # 版本 + 配置指纹 + 引擎指纹
```

退出码：`check` / `manifest` / `report` 是 `0` 通过、`1` 有 error 档不合、`2` 没跑起来；
`sites` 总是 `0`（解析失败只在 stderr 提醒）；`bundle` / `dts` / `baseline` / `version`
是 `0` 成功、`2` 配置/编译/IO 错。`2` 一律表示"根本没跑起来"，不是"检查不过"。

日常不用这个命令：`build.rs` 里 `js2rust::build::emit()` 是同一套逻辑，CI 编译期就跑完了。
它是「本地想单看某一项」时的入口。
