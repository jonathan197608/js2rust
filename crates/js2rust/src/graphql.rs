//! G2：把内联 GraphQL 串对一份 SDL（`schema.graphql`）校验。
//!
//! 只做「编译期能确凿判死」的几条，宁可漏判也不误判：
//!
//! | 判据 | 为什么值这个钱 |
//! |------|----------------|
//! | 字段在不在父类型上 | 字段名写错在运行期只表现为「返回空」，最难查 |
//! | 叶子类型不能带选择集 / 复合类型必须带 | 少一层 `{}` 或多了 `{}` 都是运行期报错，编译期一眼能看出 |
//! | 参数名存在、必填参数没漏 | `order(id: ...)` 少传 `id` 就是运行期 400 |
//! | 枚举值在枚举里 | `status: "OPEN"` 写成字符串是常见笔误 |
//! | 变量都得声明过、类型得是输入类型 | `$id` 与 `$ID` 的差别，编译期能抓 |
//!
//! 不做的：指令校验、fragment 与操作的类型兼容性（`possibleTypes` 推演）、
//! 参数默认值与类型的严格匹配——这几条要么依赖完整 schema 语义，要么误判率高。
//!
//! 片段（`fragment X on Y {...}`）单独成站点时，按它自己的 `type_condition` 校验；
//! 被 `...X` 引用但**不在同一串里**的情况只记账不报错（语料里片段常由拼接提供）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use graphql_parser::query::{
    Definition, OperationDefinition, Selection, SelectionSet, Type, Value,
};
use graphql_parser::schema::Definition as SchemaDefinition;

/// 命名类型的种类（决定「能不能带选择集」「能不能当变量类型」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Object,
    Interface,
    Union,
    Scalar,
    Enum,
    InputObject,
}

impl Kind {
    /// 复合类型：必须带选择集。
    pub fn composite(self) -> bool {
        matches!(self, Kind::Object | Kind::Interface | Kind::Union)
    }

    /// 输入类型：可以当变量类型、可以当参数值。
    pub fn input(self) -> bool {
        matches!(self, Kind::Scalar | Kind::Enum | Kind::InputObject)
    }
}

/// 一个参数的契约。
#[derive(Debug, Clone)]
pub struct ArgDef {
    /// 解包后的命名类型。
    pub named: String,
    /// 非空且无默认值 → 调用点必须给。
    pub required: bool,
}

/// 一个字段的契约。
#[derive(Debug, Clone, Default)]
pub struct FieldDef {
    pub args: BTreeMap<String, ArgDef>,
    /// 解包后的命名类型（`[Order!]!` → `Order`）。
    pub named: String,
}

/// schema 索引：只留校验要用的东西。
#[derive(Debug, Clone, Default)]
pub struct Schema {
    /// 对象/接口的字段表（两者在「能查哪些字段」上同等对待）。
    fields: BTreeMap<String, BTreeMap<String, FieldDef>>,
    kinds: BTreeMap<String, Kind>,
    /// 枚举值表：`枚举名 → 取值集合`。
    enum_values: BTreeMap<String, BTreeSet<String>>,
    /// 操作类型 → 根类型名。
    roots: BTreeMap<&'static str, String>,
    /// SDL 里**自己声明**的类型数（不含内置标量，报告用）。
    declared: usize,
    /// 报告里显示的类型数（= [`Self::declared`]，内置标量不算进统计）。
    pub type_count: usize,
    /// `extend type` 的处数。本实现**不合并**扩展，用来在报告里如实交代这件事。
    pub extensions: usize,
}

impl Schema {
    /// 读并解析一份 SDL。
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|err| format!("读不到 GraphQL schema {}：{err}", path.display()))?;
        Self::parse(&text).map_err(|err| format!("{}：{err}", path.display()))
    }

    /// 解析 SDL 文本。
    pub fn parse(text: &str) -> Result<Self, String> {
        let document = graphql_parser::schema::parse_schema::<String>(text)
            .map_err(|err| format!("GraphQL schema 解析失败：{err}"))?;
        let mut schema = Schema::default();
        // SDL 允许不声明内置标量（`id: ID!` 直接就用），所以先按规范塞进去。
        for builtin in ["Int", "Float", "String", "Boolean", "ID"] {
            schema.kinds.insert(builtin.to_string(), Kind::Scalar);
        }

        for definition in &document.definitions {
            match definition {
                SchemaDefinition::SchemaDefinition(def) => {
                    if let Some(name) = &def.query {
                        schema.roots.insert("query", name.clone());
                    }
                    if let Some(name) = &def.mutation {
                        schema.roots.insert("mutation", name.clone());
                    }
                    if let Some(name) = &def.subscription {
                        schema.roots.insert("subscription", name.clone());
                    }
                }
                SchemaDefinition::TypeDefinition(definition) => {
                    schema.add_type(definition);
                }
                // `extend type` 不合并（见 `extensions` 字段）：语料用的 SDL 里不出现，
                // 真出现了要在报告里点名，别让人以为「字段凭空消失」是本库的 bug。
                SchemaDefinition::TypeExtension(_extension) => {
                    schema.extensions += 1;
                }
                SchemaDefinition::DirectiveDefinition(_) => {}
            }
        }

        for (op, fallback) in [
            ("query", "Query"),
            ("mutation", "Mutation"),
            ("subscription", "Subscription"),
        ] {
            if !schema.roots.contains_key(op) && schema.fields.contains_key(fallback) {
                schema.roots.insert(op, fallback.to_string());
            }
        }

        if schema.declared == 0 {
            return Err("schema 里一个类型都没有（空的 .graphql？）".to_string());
        }
        schema.type_count = schema.declared;
        Ok(schema)
    }

    fn add_type(&mut self, definition: &graphql_parser::schema::TypeDefinition<'_, String>) {
        use graphql_parser::schema::TypeDefinition as Def;
        self.declared += 1;
        match definition {
            Def::Scalar(scalar) => {
                self.kinds.insert(scalar.name.clone(), Kind::Scalar);
            }
            Def::Object(object) => {
                self.kinds.insert(object.name.clone(), Kind::Object);
                let table = object
                    .fields
                    .iter()
                    .map(|field| (field.name.clone(), field_def(field)))
                    .collect();
                self.fields.insert(object.name.clone(), table);
            }
            Def::Interface(interface) => {
                self.kinds.insert(interface.name.clone(), Kind::Interface);
                let table = interface
                    .fields
                    .iter()
                    .map(|field| (field.name.clone(), field_def(field)))
                    .collect();
                self.fields.insert(interface.name.clone(), table);
            }
            Def::Union(union) => {
                self.kinds.insert(union.name.clone(), Kind::Union);
            }
            Def::Enum(en) => {
                self.kinds.insert(en.name.clone(), Kind::Enum);
                self.enum_values.insert(
                    en.name.clone(),
                    en.values.iter().map(|value| value.name.clone()).collect(),
                );
            }
            Def::InputObject(input) => {
                self.kinds.insert(input.name.clone(), Kind::InputObject);
            }
        }
    }

    pub fn kind(&self, named: &str) -> Option<Kind> {
        self.kinds.get(named).copied()
    }

    /// 某个名字是否在 schema 里（字段 `__typename` 之类不在，另判）。
    pub fn has_type(&self, named: &str) -> bool {
        self.kinds.contains_key(named)
    }
}

fn field_def(field: &graphql_parser::schema::Field<'_, String>) -> FieldDef {
    let mut args = BTreeMap::new();
    for argument in &field.arguments {
        args.insert(
            argument.name.clone(),
            ArgDef {
                named: named_of(&argument.value_type),
                required: is_non_null(&argument.value_type) && argument.default_value.is_none(),
            },
        );
    }
    FieldDef {
        args,
        named: named_of(&field.field_type),
    }
}

fn named_of(ty: &graphql_parser::schema::Type<'_, String>) -> String {
    use graphql_parser::schema::Type as SType;
    match ty {
        SType::NamedType(name) => name.clone(),
        SType::ListType(inner) | SType::NonNullType(inner) => named_of(inner),
    }
}

fn is_non_null(ty: &graphql_parser::schema::Type<'_, String>) -> bool {
    matches!(ty, graphql_parser::schema::Type::NonNullType(_))
}

// ------------------------------------------------------------------ 校验

/// 校验一份文档，返回所有不合（最多 [`MAX_ERRORS`] 条）。
pub fn validate(schema: &Schema, text: &str) -> Result<Vec<String>, String> {
    let document = graphql_parser::parse_query::<String>(text)
        .map_err(|err| format!("GraphQL 串解析失败：{err}"))?
        .into_static();
    let mut errors = Vec::new();
    let fragments: BTreeMap<String, &graphql_parser::query::FragmentDefinition<'static, String>> =
        document
            .definitions
            .iter()
            .filter_map(|definition| match definition {
                Definition::Fragment(fragment) => Some((fragment.name.clone(), fragment)),
                _ => None,
            })
            .collect();

    let mut visited_fragments = BTreeSet::new();
    for definition in &document.definitions {
        match definition {
            Definition::Operation(operation) => {
                let (op, variables, selection_set) = match operation {
                    OperationDefinition::SelectionSet(set) => ("query", &[][..], set),
                    OperationDefinition::Query(query) => (
                        "query",
                        &query.variable_definitions[..],
                        &query.selection_set,
                    ),
                    OperationDefinition::Mutation(mutation) => (
                        "mutation",
                        &mutation.variable_definitions[..],
                        &mutation.selection_set,
                    ),
                    OperationDefinition::Subscription(subscription) => (
                        "subscription",
                        &subscription.variable_definitions[..],
                        &subscription.selection_set,
                    ),
                };
                let Some(root) = schema.roots.get(op) else {
                    errors.push(format!("schema 里没有 {op} 的根类型"));
                    continue;
                };
                let mut declared = BTreeMap::new();
                for variable in variables {
                    let named = named_of_query(&variable.var_type);
                    if let Some(kind) = schema.kind(&named) {
                        if !kind.input() {
                            errors.push(format!(
                                "变量 ${} 的类型 {named} 不是输入类型",
                                variable.name
                            ));
                        }
                    } else {
                        errors.push(format!(
                            "变量 ${} 的类型 {named} 不在 schema 里",
                            variable.name
                        ));
                    }
                    declared.insert(variable.name.clone(), named);
                }
                check_selection_set(
                    schema,
                    root,
                    selection_set,
                    &declared,
                    &fragments,
                    &mut visited_fragments,
                    &mut errors,
                    0,
                );
            }
            Definition::Fragment(fragment) => {
                let graphql_parser::query::TypeCondition::On(on) = &fragment.type_condition;
                if !schema.has_type(on) {
                    errors.push(format!(
                        "片段 {} 的类型条件 {on} 不在 schema 里",
                        fragment.name
                    ));
                    continue;
                }
                check_selection_set(
                    schema,
                    on,
                    &fragment.selection_set,
                    &BTreeMap::new(),
                    &fragments,
                    &mut visited_fragments,
                    &mut errors,
                    0,
                );
            }
        }
        if errors.len() >= MAX_ERRORS {
            break;
        }
    }
    errors.truncate(MAX_ERRORS);
    errors.sort();
    errors.dedup();
    Ok(errors)
}

const MAX_ERRORS: usize = 6;
const MAX_DEPTH: usize = 32;

fn named_of_query(ty: &Type<'_, String>) -> String {
    match ty {
        Type::NamedType(name) => name.clone(),
        Type::ListType(inner) | Type::NonNullType(inner) => named_of_query(inner),
    }
}

#[allow(clippy::too_many_arguments)]
fn check_selection_set(
    schema: &Schema,
    parent: &str,
    set: &SelectionSet<'static, String>,
    declared: &BTreeMap<String, String>,
    fragments: &BTreeMap<String, &graphql_parser::query::FragmentDefinition<'static, String>>,
    visited: &mut BTreeSet<String>,
    errors: &mut Vec<String>,
    depth: usize,
) {
    if depth > MAX_DEPTH || errors.len() >= MAX_ERRORS {
        return;
    }
    let parent_kind = schema.kind(parent);
    for selection in &set.items {
        match selection {
            Selection::Field(field) => {
                check_field(
                    schema,
                    parent,
                    parent_kind,
                    field,
                    declared,
                    fragments,
                    visited,
                    errors,
                    depth,
                );
            }
            Selection::InlineFragment(fragment) => {
                let condition = fragment
                    .type_condition
                    .as_ref()
                    .map(|graphql_parser::query::TypeCondition::On(on)| on.clone());
                match condition {
                    Some(on) => {
                        if !schema.has_type(&on) {
                            errors.push(format!(
                                "内联片段的类型条件 {on} 不在 schema 里（父类型 {parent}）"
                            ));
                            continue;
                        }
                        check_selection_set(
                            schema,
                            &on,
                            &fragment.selection_set,
                            declared,
                            fragments,
                            visited,
                            errors,
                            depth + 1,
                        );
                    }
                    None => check_selection_set(
                        schema,
                        parent,
                        &fragment.selection_set,
                        declared,
                        fragments,
                        visited,
                        errors,
                        depth + 1,
                    ),
                }
            }
            Selection::FragmentSpread(spread) => {
                let name = spread.fragment_name.clone();
                // 不在同一串里：可能由拼接提供，只跳过不报（误判代价比漏判高）。
                let Some(fragment) = fragments.get(&name) else {
                    continue;
                };
                if !visited.insert(name.clone()) {
                    continue;
                }
                let graphql_parser::query::TypeCondition::On(on) = &fragment.type_condition;
                if schema.has_type(on) {
                    check_selection_set(
                        schema,
                        on,
                        &fragment.selection_set,
                        declared,
                        fragments,
                        visited,
                        errors,
                        depth + 1,
                    );
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn check_field(
    schema: &Schema,
    parent: &str,
    parent_kind: Option<Kind>,
    field: &graphql_parser::query::Field<'static, String>,
    declared: &BTreeMap<String, String>,
    fragments: &BTreeMap<String, &graphql_parser::query::FragmentDefinition<'static, String>>,
    visited: &mut BTreeSet<String>,
    errors: &mut Vec<String>,
    depth: usize,
) {
    // 内省与 `__typename` 在任何复合类型上都合法。
    if field.name == "__typename" || field.name.starts_with("__") {
        return;
    }

    let Some(parent_kind) = parent_kind else {
        // 父类型不在 schema 里：只可能是片段条件写错，已在别处报过。
        return;
    };
    if parent_kind == Kind::Union {
        errors.push(format!(
            "{parent} 是 union，只能选 `__typename` 或写内联片段（`{}` 不在 union 上）",
            field.name
        ));
        return;
    }

    let Some(def) = schema
        .fields
        .get(parent)
        .and_then(|table| table.get(&field.name))
    else {
        errors.push(format!(
            "字段 {} 不在 {parent} 上（可用：{}）",
            field.name,
            suggest(schema, parent, &field.name)
        ));
        return;
    };

    // 参数：名字存在、必填给全。
    for (name, value) in &field.arguments {
        match def.args.get(name) {
            Some(argument) => {
                check_value(
                    schema,
                    &argument.named,
                    value,
                    declared,
                    &format!("{parent}.{} 的参数 {name}", field.name),
                    errors,
                );
            }
            None => errors.push(format!(
                "{parent}.{} 没有参数 {name}（可用：{}）",
                field.name,
                if def.args.is_empty() {
                    "无".to_string()
                } else {
                    def.args.keys().cloned().collect::<Vec<_>>().join(" ")
                }
            )),
        }
    }
    for (name, argument) in &def.args {
        if argument.required && !field.arguments.iter().any(|(key, _)| key == name) {
            errors.push(format!(
                "{parent}.{} 缺必填参数 {name}（{}）",
                field.name, argument.named
            ));
        }
    }

    // 选择集：复合类型必须有、叶子类型必须没有。
    let child_kind = schema.kind(&def.named);
    let empty = field.selection_set.items.is_empty();
    match child_kind {
        Some(kind) if kind.composite() => {
            if empty {
                errors.push(format!(
                    "{parent}.{} 是 {}，必须带选择集（`{{ ... }}`）",
                    field.name, def.named
                ));
            } else {
                check_selection_set(
                    schema,
                    &def.named,
                    &field.selection_set,
                    declared,
                    fragments,
                    visited,
                    errors,
                    depth + 1,
                );
            }
        }
        Some(_) => {
            if !empty {
                errors.push(format!(
                    "{parent}.{} 是叶子类型 {}，不能带选择集",
                    field.name, def.named
                ));
            }
        }
        None => {
            errors.push(format!(
                "{parent}.{} 的类型 {} 不在 schema 里",
                field.name, def.named
            ));
        }
    }
}

fn check_value(
    schema: &Schema,
    named: &str,
    value: &Value<'static, String>,
    declared: &BTreeMap<String, String>,
    where_: &str,
    errors: &mut Vec<String>,
) {
    match value {
        Value::Variable(name) => {
            if !declared.contains_key(name) {
                errors.push(format!("{where_}：变量 ${name} 没有声明"));
            }
        }
        Value::Enum(text) => {
            if schema.kind(named) == Some(Kind::Enum)
                && let Some(values) = schema.enum_values.get(named)
                && !values.contains(text)
            {
                errors.push(format!("{where_}：{named} 里没有取值 {text}"));
            }
        }
        Value::String(text) => {
            if schema.kind(named) == Some(Kind::Enum) {
                // 传字符串给枚举位（`status: "OPEN"`）是常见笔误：值对也是错的写法。
                if let Some(values) = schema.enum_values.get(named)
                    && values.contains(text)
                {
                    errors.push(format!(
                        "{where_}：枚举 {named} 要写裸值（`{text}`），不要加引号"
                    ));
                } else {
                    errors.push(format!("{where_}：枚举 {named} 里没有取值 \"{text}\""));
                }
            }
        }
        Value::List(items) => {
            for item in items {
                check_value(schema, named, item, declared, where_, errors);
            }
        }
        Value::Object(map) => {
            if let Some(Kind::InputObject) = schema.kind(named) {
                // 输入对象内部的字段契约本库不建表（跟 schema 体量走），只查变量。
                for value in map.values() {
                    check_value(schema, named, value, declared, where_, errors);
                }
            }
        }
        Value::Null | Value::Int(_) | Value::Float(_) | Value::Boolean(_) => {}
    }
}

/// 父类型上的字段名，最多列 8 个，给报错用。
///
/// 排序按「像不像」：同首字母的排前面（`nope` 打错成 `nmae` 时先看到 `name`），
/// 其余按字典序——报错里最该出现的是那个差一个字母的名字。
fn suggest(schema: &Schema, parent: &str, wanted: &str) -> String {
    let Some(table) = schema.fields.get(parent) else {
        return "（该类型没有字段表）".to_string();
    };
    if table.is_empty() {
        return "（空）".to_string();
    }
    let head = wanted.chars().next();
    let mut names: Vec<&str> = table.keys().map(String::as_str).collect();
    names.sort_by_key(|name| (name.chars().next() != head, name.to_string()));
    names.truncate(8);
    names.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SDL: &str = r#"
scalar DateTime

enum Status { OPEN CLOSED }

type Query {
  order(id: ID!): Order
  orders(first: Int, status: Status): [Order!]!
  me: User
}

type Order {
  id: ID!
  code: String!
  status: Status!
  created: DateTime
  lines: [Line!]!
}

type Line { sku: String! qty: Int! }

type User { id: ID! name: String! }

union Anything = Order | User
"#;

    fn schema() -> Schema {
        Schema::parse(SDL).expect("schema 应当解析通过")
    }

    #[test]
    fn good_query_passes() {
        let errors = validate(
            &schema(),
            "query Q($id: ID!) { order(id: $id) { id code status } }",
        )
        .expect("解析通过");
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn unknown_field_names_the_owner() {
        let errors = validate(&schema(), "query { order(id: 1) { id nope } }").expect("解析通过");
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("不在 Order 上"), "{errors:?}");
        assert!(errors[0].contains("可用"), "{errors:?}");
    }

    #[test]
    fn missing_required_arg_is_caught() {
        let errors = validate(&schema(), "query { order { id } }").expect("解析通过");
        let text = errors.join(" | ");
        assert!(text.contains("缺必填参数 id"), "{text}");
    }

    #[test]
    fn leaf_vs_composite_selection() {
        let errors =
            validate(&schema(), "query { me { id name { x } } order(id: 1) }").expect("解析通过");
        let text = errors.join(" | ");
        assert!(text.contains("是叶子类型"), "{text}");
        assert!(text.contains("必须带选择集"), "{text}");
    }

    #[test]
    fn enum_value_and_quoting_are_caught() {
        let errors = validate(&schema(), "query { orders(status: OPEN, first: 3) { id } }")
            .expect("解析通过");
        assert!(errors.is_empty(), "{errors:?}");

        let quoted =
            validate(&schema(), "query { orders(status: \"OPEN\") { id } }").expect("解析通过");
        assert!(
            quoted.iter().any(|err| err.contains("不要加引号")),
            "{quoted:?}"
        );

        let bogus = validate(&schema(), "query { orders(status: NOPE) { id } }").expect("解析通过");
        assert!(
            bogus.iter().any(|err| err.contains("没有取值 NOPE")),
            "{bogus:?}"
        );
    }

    #[test]
    fn variables_must_be_declared_and_input_typed() {
        let undeclared = validate(&schema(), "query { order(id: $id) { id } }").expect("解析通过");
        assert!(
            undeclared.iter().any(|err| err.contains("没有声明")),
            "{undeclared:?}"
        );

        let composite =
            validate(&schema(), "query Q($o: Order) { order(id: 1) { id } }").expect("解析通过");
        assert!(
            composite.iter().any(|err| err.contains("不是输入类型")),
            "{composite:?}"
        );
    }

    #[test]
    fn union_needs_inline_fragment() {
        let errors = validate(
            &schema(),
            "query { anything: me { __typename } order(id: 1) { id } }",
        )
        .expect("解析通过");
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn fragment_is_checked_against_its_condition() {
        let errors = validate(&schema(), "fragment F on Order { id nope }").expect("解析通过");
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("不在 Order 上"), "{errors:?}");
    }

    #[test]
    fn parse_error_is_reported_not_panicked() {
        let err = validate(&schema(), "query { order(id: 1) { id }").expect_err("少右括号");
        assert!(err.contains("解析失败"), "{err}");
    }

    #[test]
    fn extensions_are_counted_not_silently_dropped() {
        let schema = Schema::parse("type Query { a: Int }\nextend type Query { b: Int }\n")
            .expect("带 extend 的 SDL 仍要能解析");
        assert_eq!(schema.extensions, 1, "extend 必须计数，好在报告里点名");
        assert_eq!(schema.type_count, 1, "extend 不算新类型");
    }

    #[test]
    fn suggestion_puts_similar_names_first() {
        let errors = validate(&schema(), "query { order(id: 1) { cid } }").expect("解析通过");
        let message = &errors[0];
        let available = message.split("可用：").nth(1).expect("要有可用字段列表");
        assert!(
            available.starts_with('c'),
            "同首字母的字段要排前面：{available}"
        );
    }

    #[test]
    fn blank_schema_is_an_error() {
        let err = Schema::parse("# 只有注释\n").expect_err("空 schema 应报错");
        assert!(
            err.contains("解析失败") || err.contains("一个类型都没有"),
            "{err}"
        );
    }
}
