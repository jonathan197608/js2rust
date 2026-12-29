//! SQL 侧事实：把 `schema.sql` 读成「表 → 列」字典，把 JS 里那几段内联 SQL
//! 读成「动词 / 表引用 / 有没有 where」。
//!
//! 只做 G3 需要的那一点：**表名对不对得上**、**改删有没有 where**、**串是不是拼出来的**。
//! 列级校验留给后续（要先做别名解析，否则噪声比收益大），这里不装懂。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// 表 → 列（列名小写；`LIKE parent` 这类派生表列集为空，不参与列举）。
#[derive(Debug, Clone, Default)]
pub struct Schema {
    tables: BTreeMap<String, BTreeSet<String>>,
    sources: Vec<String>,
}

impl Schema {
    /// 读一批 DDL 文件；任何一个读不到都算配置错（门禁不能因为文件缺失就静默放过）。
    pub fn load(files: &[PathBuf]) -> Result<Self, String> {
        let mut schema = Schema::default();
        for path in files {
            let text = std::fs::read_to_string(path)
                .map_err(|err| format!("schema 文件读不到 {}：{err}", path.display()))?;
            schema.sources.push(display_path(path));
            for (table, cols) in tables_from_ddl(&text) {
                schema.tables.entry(table).or_default().extend(cols);
            }
        }
        Ok(schema)
    }

    pub fn is_empty(&self) -> bool {
        self.tables.is_empty()
    }

    pub fn table_count(&self) -> usize {
        self.tables.len()
    }

    pub fn sources(&self) -> &[String] {
        &self.sources
    }

    pub fn has_table(&self, table: &str) -> bool {
        self.tables.contains_key(table)
    }

    /// 该列是否在任意一张表里出现（列级判据用，G3 暂不启用）。
    pub fn has_column(&self, table: &str, column: &str) -> bool {
        self.tables
            .get(table)
            .map(|cols| cols.contains(column))
            .unwrap_or(false)
    }
}

fn display_path(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string())
}

// ------------------------------------------------------------------ 词法

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    /// 标识符 / 关键字，已转小写。
    Word(String),
    /// 其余标点；字符串字面量统一折成 `?`，不参与结构判断。
    Punct(char),
}

fn lex(text: &str) -> Vec<Token> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        // 行注释
        if c == '-' && chars.get(i + 1) == Some(&'-') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        // 块注释
        if c == '/' && chars.get(i + 1) == Some(&'*') {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(chars.len());
            continue;
        }
        // 单引号字符串：整段吃掉，折成占位
        if c == '\'' {
            i += 1;
            while i < chars.len() {
                if chars[i] == '\'' {
                    if chars.get(i + 1) == Some(&'\'') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push(Token::Punct('?'));
            continue;
        }
        // 双引号 / 反引号标识符
        if c == '"' || c == '`' {
            let quote = c;
            i += 1;
            let mut word = String::new();
            while i < chars.len() && chars[i] != quote {
                word.push(chars[i]);
                i += 1;
            }
            i += 1;
            out.push(Token::Word(word.to_lowercase()));
            continue;
        }
        if c.is_alphanumeric() || c == '_' || c == '$' {
            let mut word = String::new();
            while i < chars.len()
                && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '$')
            {
                word.push(chars[i]);
                i += 1;
            }
            out.push(Token::Word(word.to_lowercase()));
            continue;
        }
        out.push(Token::Punct(c));
        i += 1;
    }
    out
}

// -------------------------------------------------------------- DDL → 字典

/// 建表项的首词是约束关键字时，整项跳过。
const CONSTRAINT_HEADS: &[&str] = &[
    "constraint",
    "primary",
    "unique",
    "check",
    "foreign",
    "like",
    "inherits",
    "exclude",
    "partition",
    "table",
];

/// 从一份 DDL 里抠出所有 `CREATE TABLE`。
pub fn tables_from_ddl(text: &str) -> BTreeMap<String, BTreeSet<String>> {
    let tokens = lex(text);
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut i = 0;
    while i + 1 < tokens.len() {
        let is_create_table = matches!(&tokens[i], Token::Word(w) if w == "create")
            && matches!(&tokens[i + 1], Token::Word(w) if w == "table");
        if !is_create_table {
            i += 1;
            continue;
        }
        let mut j = i + 2;
        while matches!(tokens.get(j), Some(Token::Word(w)) if matches!(w.as_str(), "if" | "not" | "exists"))
        {
            j += 1;
        }
        // 表名：容许 `public.orders` 这种限定形式，取最后一段。
        let mut name: Option<String> = None;
        while let Some(token) = tokens.get(j) {
            match token {
                Token::Word(w) => {
                    name = Some(w.clone());
                    j += 1;
                }
                Token::Punct('.') => j += 1,
                _ => break,
            }
        }
        let Some(name) = name else {
            i += 1;
            continue;
        };
        // 只有紧跟 `(` 的才是带列定义的建表；`CREATE TABLE x AS SELECT ...` 没有列清单。
        if tokens.get(j) != Some(&Token::Punct('(')) {
            i = j;
            continue;
        }
        j += 1;
        let mut depth = 1usize;
        let mut expect_column = true;
        let mut columns = BTreeSet::new();
        while j < tokens.len() && depth > 0 {
            match &tokens[j] {
                Token::Punct('(') => depth += 1,
                Token::Punct(')') => depth -= 1,
                Token::Punct(',') if depth == 1 => expect_column = true,
                Token::Word(w) if depth == 1 && expect_column => {
                    if !CONSTRAINT_HEADS.contains(&w.as_str()) {
                        columns.insert(w.clone());
                    }
                    expect_column = false;
                }
                _ => {}
            }
            j += 1;
        }
        out.entry(name).or_default().extend(columns);
        i = j;
    }
    out
}

// ------------------------------------------------------- 内联 SQL 的静态事实

/// 一段内联 SQL 的可判定事实。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SqlFacts {
    /// 主语句动词（`select` / `insert` / `update` / `delete` / `with` / `truncate`）。
    pub verb: Option<String>,
    /// 引用到的表名（小写，已去重）。
    pub tables: Vec<String>,
    /// 是否有 `where`。
    pub has_where: bool,
    /// 是否含 `*` 通配列。
    pub star: bool,
}

const VERBS: &[&str] = &["select", "insert", "update", "delete", "with", "truncate"];
/// 紧跟在 from/into/update 之后、但不是表名的词。
const TABLE_NOISE: &[&str] = &[
    "only", "lateral", "if", "not", "exists", "set", "values", "table", "select", "as",
];

/// 把 JS 模板里的 `${…}` 折成 `?`，剩下才是真 SQL。
fn strip_placeholders(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '$' && chars.get(i + 1) == Some(&'{') {
            let mut depth = 0usize;
            let mut j = i + 1;
            while j < chars.len() {
                if chars[j] == '{' {
                    depth += 1;
                } else if chars[j] == '}' {
                    depth -= 1;
                    if depth == 0 {
                        j += 1;
                        break;
                    }
                }
                j += 1;
            }
            out.push('?');
            i = j;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// 抽事实。看不懂的语法一律「不判定」，不猜。
pub fn analyze(text: &str) -> SqlFacts {
    let tokens = lex(&strip_placeholders(text));

    let verb = tokens.iter().find_map(|token| match token {
        Token::Word(w) if VERBS.contains(&w.as_str()) => Some(w.clone()),
        _ => None,
    });

    let mut tables: BTreeSet<String> = BTreeSet::new();
    let mut has_where = false;
    let mut star = false;
    for (index, token) in tokens.iter().enumerate() {
        match token {
            Token::Word(w) if w == "where" => has_where = true,
            Token::Punct('*') => star = true,
            Token::Word(w) if matches!(w.as_str(), "from" | "join" | "into" | "update") => {
                let mut next = index + 1;
                while matches!(tokens.get(next), Some(Token::Word(noise)) if TABLE_NOISE.contains(&noise.as_str()))
                {
                    next += 1;
                }
                if let Some(Token::Word(table)) = tokens.get(next) {
                    tables.insert(table.clone());
                }
            }
            _ => {}
        }
    }
    SqlFacts {
        verb,
        tables: tables.into_iter().collect(),
        has_where,
        star,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DDL: &str = r#"
-- 注释里的 create table 不算
CREATE TYPE predicate AS ENUM ('create', 'set');
/* 块注释 CREATE TABLE fake (x int); */
CREATE TABLE orders (
    id bigint NOT NULL,
    code character varying(64),
    created_at timestamp with time zone DEFAULT now(),
    CONSTRAINT orders_pkey PRIMARY KEY (id),
    CHECK (id > 0)
);
CREATE TABLE public.multiple_orders (
    id bigint,
    order_id bigint references orders(id)
);
CREATE TABLE saler_actions_dup ( LIKE orders INCLUDING INDEXES ) INHERITS (orders);
"#;

    #[test]
    fn ddl_yields_tables_and_columns() {
        let tables = tables_from_ddl(DDL);
        assert!(tables.contains_key("orders"), "{tables:?}");
        assert!(tables.contains_key("multiple_orders"), "限定名要取最后一段");
        assert!(
            tables.contains_key("saler_actions_dup"),
            "LIKE 派生表也要登记"
        );
        let orders = &tables["orders"];
        assert!(orders.contains("id") && orders.contains("code") && orders.contains("created_at"));
        assert!(!orders.contains("constraint"), "约束首词不是列：{orders:?}");
        assert!(!orders.contains("check"));
        assert!(!tables.contains_key("fake"), "块注释里的建表不算");
        assert!(!tables.contains_key("predicate"), "CREATE TYPE 不是表");
    }

    #[test]
    fn analyze_reports_verb_tables_and_where() {
        let facts = analyze(
            "select a.id from orders a join multiple_orders m on m.id = a.id where a.id = ?",
        );
        assert_eq!(facts.verb.as_deref(), Some("select"));
        assert_eq!(
            facts.tables,
            vec!["multiple_orders".to_string(), "orders".to_string()]
        );
        assert!(facts.has_where);

        let facts = analyze("delete from orders");
        assert_eq!(facts.verb.as_deref(), Some("delete"));
        assert!(!facts.has_where);
        assert_eq!(facts.tables, vec!["orders".to_string()]);

        let facts = analyze("update only orders set code = 'x'");
        assert_eq!(facts.tables, vec!["orders".to_string()]);
    }

    #[test]
    fn placeholders_do_not_become_tables() {
        let facts = analyze("select * from (select id from orders where id in (${ids})) t");
        assert_eq!(facts.tables, vec!["orders".to_string()], "{facts:?}");
        assert!(facts.star);
    }
}
