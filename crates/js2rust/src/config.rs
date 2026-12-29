//! `js2rust.toml` **v4** —— 生成期与运行期共读的唯一配置。
//!
//! v4 与 0.5.x 的 v3 不兼容（0.5.x 是「JS 全量转译」时代的配置：`[output].dir` 下是
//! 生成的 Rust 模块树）。v4 只描述四件互不相干的事：
//!
//! 1. `[corpus]` 语料在哪（glob，相对配置文件目录）；
//! 2. `[host]` 宿主契约（谁由 Rust 提供、要几个参数、要不要 await）；
//! 3. `[gates]` 四道门的档位（off/warn/error）；
//! 4. `[bundle]` 内嵌字节码容器怎么出。
//!
//! 未知字段一律报错（`deny_unknown_fields`）：v4 是新 schema，宁可让人改一次配置，
//! 也不要让写错的键静默失效——门禁静默失效比构建失败贵得多。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// 门禁档位。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// 关掉：不扫、不报。
    Off,
    /// 只报不合（进报告，不影响退出码）。
    Warn,
    /// 不合即失败。
    #[default]
    Error,
}

impl Level {
    /// 该档位是否让 `check` 失败。
    pub fn fails(self) -> bool {
        self == Level::Error
    }

    pub fn label(self) -> &'static str {
        match self {
            Level::Off => "off",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }
}

/// 宿主函数契约。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FnSpec {
    /// 精确参数个数；给了就按它判「少传/多传」。
    #[serde(default)]
    pub params: Option<usize>,
    /// 至少几个参数（`params` 不给时生效）。
    #[serde(default)]
    pub min_params: Option<usize>,
    /// 是否返回 Promise（调用点必须 `await`，否则拿到的是 Promise 而不是结果）。
    #[serde(default, rename = "async")]
    pub is_async: bool,
    /// 返回类型（`string` / `object` / `void` / `value`），G1 用来判「对返回值取成员」。
    #[serde(default)]
    pub returns: Option<String>,
    /// 是否为「返回可写对象槽」的函数（`slot`）：读它必须 await，写它的成员不需要。
    #[serde(default)]
    pub slot: bool,
    /// 同义名（`alias = ["pushLog"]`），语义与本体完全一致。
    #[serde(default)]
    pub alias: Vec<String>,
}

impl FnSpec {
    /// 判参数个数；`None` 表示这个契约束不了个数。
    pub fn arity_check(&self, argc: usize) -> Option<String> {
        if let Some(exact) = self.params
            && argc != exact
        {
            return Some(format!("声明 {exact} 个参数，实际传 {argc} 个"));
        }
        if let Some(min) = self.min_params
            && argc < min
        {
            return Some(format!("至少 {min} 个参数，实际传 {argc} 个"));
        }
        None
    }
}

/// `[host]`
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Host {
    /// 宿主函数表：名字 → 契约。名字即 JS 里裸调用的标识符。
    #[serde(default)]
    pub funcs: BTreeMap<String, FnSpec>,
    /// 未在表里的宿主调用是否算错。缺省 `false`：先攒清单，攒齐了再开。
    #[serde(default)]
    pub strict: bool,
    /// 允许存在但不由 Rust 提供的全局（`console` 之类），G1 不报。
    #[serde(default)]
    pub ignore: Vec<String>,
}

impl Host {
    /// 按名字查契约，别名等价。
    pub fn lookup(&self, name: &str) -> Option<&FnSpec> {
        if let Some(spec) = self.funcs.get(name) {
            return Some(spec);
        }
        self.funcs
            .values()
            .find(|spec| spec.alias.iter().any(|alias| alias == name))
    }

    /// 该名字是否被显式忽略。
    pub fn ignored(&self, name: &str) -> bool {
        self.ignore.iter().any(|item| item == name)
    }
}

/// `[corpus]`
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Corpus {
    /// 语料根目录（相对配置文件所在目录）。
    #[serde(default = "default_dot")]
    pub root: String,
    /// 路由脚本 glob。
    #[serde(default = "default_routes")]
    pub routes: Vec<String>,
    /// 函数脚本 glob。
    #[serde(default = "default_func")]
    pub func: Vec<String>,
    /// 被 import 的库模块 glob（本身不是入口，但同样要过门）。
    #[serde(default = "default_libs")]
    pub libs: Vec<String>,
    /// 额外排除的相对路径前缀。
    #[serde(default)]
    pub exclude: Vec<String>,
}

fn default_dot() -> String {
    ".".to_string()
}

fn default_routes() -> Vec<String> {
    vec!["routes/**/*.js".to_string()]
}

fn default_func() -> Vec<String> {
    vec!["func/**/*.js".to_string()]
}

fn default_libs() -> Vec<String> {
    vec!["js/*.js".to_string()]
}

impl Default for Corpus {
    fn default() -> Self {
        Self {
            root: default_dot(),
            routes: default_routes(),
            func: default_func(),
            libs: default_libs(),
            exclude: Vec::new(),
        }
    }
}

/// `[gates]`
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gates {
    /// G1 宿主契约。
    #[serde(default = "default_error")]
    pub host: Level,
    /// G2 内联 GraphQL 串对 schema（M1 接 schema.graphql，当前 `[PEND]`）。
    #[serde(default = "default_warn")]
    pub graphql: Level,
    /// G3 内联 SQL：只判一件事——这条 SQL 是不是拼出来的。
    #[serde(default = "default_error")]
    pub sql: Level,
    /// G4 类型债务（`any` 槽基线，只许降不许升）。
    #[serde(default = "default_warn")]
    pub typing: Level,
}

fn default_error() -> Level {
    Level::Error
}

fn default_warn() -> Level {
    Level::Warn
}

impl Default for Gates {
    fn default() -> Self {
        Self {
            host: Level::Error,
            graphql: Level::Warn,
            sql: Level::Error,
            typing: Level::Warn,
        }
    }
}

/// `[sql]` —— G3 的放行名单。
///
/// G3 只判一件事：这条 SQL 是不是拼出来的。表名/列名/语句结构不做静态判定——
/// 静态 SQL 一旦改成由 Rust 宿主函数封装（`sqlx::query!` 那一侧），sqlx 的编译期
/// 校验自然覆盖它，JS 侧只剩「有没有拼串」这件 sqlx 原理上管不了的事。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SqlCfg {
    /// 已知且认可的动态 SQL 站点（`路径:行号`）。key 精确到行：行一动就得重新审。
    #[serde(default)]
    pub allow: Vec<String>,
}

/// `[graphql]` —— G2 的 schema 与放行名单。
///
/// `schema` 指向一份 SDL（`schema.graphql` / `*.graphql` 导出物）。不给 `schema` 时
/// G2 只打 `[PEND]`：宁可明说「没配」，也不要假装校验过。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphqlCfg {
    /// SDL 路径（相对配置文件目录）。
    #[serde(default)]
    pub schema: Option<String>,
    /// 已知且认可的站点（`路径:行号`），精确到行。
    #[serde(default)]
    pub allow: Vec<String>,
}

/// `[bundle]` —— 内嵌字节码容器。
///
/// 容器文件路径是**固定**的 `$OUT_DIR/js2rust.jshb`：`include_bytes!` 里没法读配置，
/// 路径一变宏就找不到。`out` 只决定 CLI（`cargo js2rust bundle`）默认落到哪。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bundle {
    /// CLI 落盘路径（相对配置文件目录）。build.rs 永远写 `$OUT_DIR/js2rust.jshb`。
    #[serde(default = "default_bundle_out")]
    pub out: String,
    /// 是否去掉字节码里的源码文本（`strip_source`）。
    #[serde(default = "default_true")]
    pub strip_source: bool,
    /// 是否去掉调试信息（`strip_debug`）。缺省保留行号：线上报错要能指到行。
    #[serde(default)]
    pub strip_debug: bool,
}

fn default_bundle_out() -> String {
    "js2rust.jshb".to_string()
}

fn default_true() -> bool {
    true
}

impl Default for Bundle {
    fn default() -> Self {
        Self {
            out: default_bundle_out(),
            strip_source: true,
            strip_debug: false,
        }
    }
}

/// `[typing]`
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Typing {
    /// 基线文件（相对配置文件目录）。
    #[serde(default = "default_baseline")]
    pub baseline: String,
}

fn default_baseline() -> String {
    "js2rust-baseline.json".to_string()
}

impl Default for Typing {
    fn default() -> Self {
        Self {
            baseline: default_baseline(),
        }
    }
}

/// 整份配置。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// schema 版本，必须是 `v4`。
    pub schema: String,
    #[serde(default)]
    pub corpus: Corpus,
    /// `[alias]`：**裸模块名 → 语料内相对路径**。
    ///
    /// 语料里 `import { x } from "SyncPub"` 这种裸名（不是相对路径）在 QuickJS 里是
    /// 模块名本身，运行期 loader 只认容器条目名（`js/sync.js`）。这张表就是两者之间的
    /// 桥：生成期按它解析 import、并把它写进容器头，运行期 loader 照着查，业务侧零改动。
    #[serde(default)]
    pub alias: BTreeMap<String, String>,
    #[serde(default)]
    pub host: Host,
    #[serde(default)]
    pub gates: Gates,
    #[serde(default)]
    pub sql: SqlCfg,
    #[serde(default)]
    pub graphql: GraphqlCfg,
    #[serde(default)]
    pub bundle: Bundle,
    #[serde(default)]
    pub typing: Typing,
    /// 配置文件自身位置（不参与序列化）。
    #[serde(skip)]
    base: PathBuf,
}

impl Config {
    /// 读配置。`v3`/`v2` 等旧 schema 直接报错并指向 `docs/legacy/`。
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|err| format!("读不到 {}：{err}", path.display()))?;
        let mut config: Config =
            toml::from_str(&text).map_err(|err| format!("{} 解析失败：{err}", path.display()))?;
        if config.schema != "v4" {
            return Err(format!(
                "{} 的 schema=\"{}\"，本版只认 v4。0.5.x 时代的 v3 配置（[output].dir 下是生成的 Rust 模块树）\n\
                 已在 0.20.0 语义断裂，迁移说明见仓库 docs/legacy/README.md。",
                path.display(),
                config.schema
            ));
        }
        config.base = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        Ok(config)
    }

    /// 配置文件所在目录（所有相对路径的基准）。
    pub fn base(&self) -> &Path {
        &self.base
    }

    /// 语料根目录的绝对路径。
    pub fn corpus_root(&self) -> PathBuf {
        self.base.join(&self.corpus.root)
    }

    /// 基线文件绝对路径。
    pub fn baseline_path(&self) -> PathBuf {
        self.base.join(&self.typing.baseline)
    }

    /// G2 的 SDL 绝对路径（没配就是 `None`）。
    pub fn schema_path(&self) -> Option<PathBuf> {
        self.graphql
            .schema
            .as_deref()
            .map(|rel| self.base.join(rel))
    }

    /// 配置指纹（G1–G4 的判据都在这份文件里，改了就得重跑）。
    pub fn fingerprint(&self) -> String {
        let mut text = String::new();
        text.push_str(&format!("schema={}\n", self.schema));
        text.push_str(&format!("corpus.root={}\n", self.corpus.root));
        for (key, spec) in &self.host.funcs {
            text.push_str(&format!(
                "host.{}={:?}/{:?}/{}/{}/{:?}\n",
                key, spec.params, spec.min_params, spec.is_async, spec.slot, spec.alias
            ));
        }
        text.push_str(&format!(
            "gates={}/{}/{}/{}\n",
            self.gates.host.label(),
            self.gates.graphql.label(),
            self.gates.sql.label(),
            self.gates.typing.label()
        ));
        // G2 的档位一动、schema 一换，判据就变了；把路径（不是内容）折进指纹。
        if let Some(schema) = &self.graphql.schema {
            text.push_str(&format!("graphql.schema={schema}\n"));
        }
        // 别名表决定 import 解析与容器内容，进指纹。
        for (name, path) in &self.alias {
            text.push_str(&format!("alias.{name}={path}\n"));
        }
        crate::sha256::hex(text.as_bytes())
    }

    /// 别名表（**按裸名排序**，保证容器字节可复现）。
    pub fn aliases(&self) -> Vec<(String, String)> {
        self.alias
            .iter()
            .map(|(name, path)| (name.clone(), path.clone()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("js2rust.toml");
        std::fs::write(&path, body).expect("写配置");
        path
    }

    #[test]
    fn v3_is_rejected_with_pointer() {
        let dir = std::env::temp_dir().join(format!("js2rust-cfg-v3-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("建目录");
        let path = write(&dir, "schema = \"v3\"\n");
        let err = Config::load(&path).expect_err("v3 必须失败");
        assert!(err.contains("docs/legacy"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn defaults_fill_in_and_alias_resolves() {
        let dir = std::env::temp_dir().join(format!("js2rust-cfg-ok-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("建目录");
        let path = write(
            &dir,
            "schema = \"v4\"\n\n[host.funcs.gql]\nparams = 2\nasync = true\n\n[host.funcs.pushLog]\nalias = [\"plog\"]\nparams = 1\n",
        );
        let config = Config::load(&path).expect("v4 应通过");
        assert_eq!(config.gates.host, Level::Error, "host 门缺省 error");
        assert_eq!(config.gates.sql, Level::Error, "sql 门缺省 error（已定档）");
        assert!(config.sql.allow.is_empty(), "[sql].allow 缺省为空");
        assert!(config.host.lookup("plog").is_some(), "别名必须能查到本体");
        assert!(config.host.lookup("gql").expect("gql").is_async);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_key_is_fatal() {
        let dir = std::env::temp_dir().join(format!("js2rust-cfg-unknown-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("建目录");
        let path = write(&dir, "schema = \"v4\"\n\n[gate]\nhost = \"warn\"\n");
        let err = Config::load(&path).expect_err("写错的键必须报错");
        assert!(err.contains("unknown field"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
