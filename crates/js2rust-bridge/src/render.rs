//! 把 QuickJS 侧的错误渲染成人能读的一句话。
//!
//! 生成期（编译报错）与运行期（调用报错）都需要这件事，而两处各自实现一份的下场是
//! 同一个缺陷修两遍——`throw "字符串"` 在编译期被渲染成原文、在运行期被渲染成
//! 「无 exception 对象」，就是照抄代码留下的坑。所以只留这一份。
//!
//! 两条纪律：
//!
//! 1. **`throw "字符串"` 必须带出原文**：JS 允许抛任意值，业务里最常见的就是抛字符串。
//! 2. **错误路径不再进 JS**：rquickjs 会把宿主回调里的 panic 暂存下来，之后再进一次 JS
//!    （`JSON.stringify` 会触发 `toJSON`）就会 `resume_unwind`，把一条可读的错误变成
//!    进程级 panic。所以这里只做类型判断与原值读取，不展开对象。

use rquickjs::{Ctx, Error as JsError};

/// 渲染「刚被抛出/拒绝的那个值」；没有值返回 `None`。
pub(crate) fn caught(ctx: &Ctx<'_>) -> Option<String> {
    let value = ctx.catch();
    if value.is_undefined() {
        return None;
    }
    if let Some(exception) = value.as_exception() {
        let message: String = exception.message().unwrap_or_default();
        let stack: String = exception.stack().unwrap_or_default();
        return Some(if stack.is_empty() {
            format!("JS 异常：{message}")
        } else {
            format!("JS 异常：{message}\n{stack}")
        });
    }
    if let Some(text) = value.as_string().and_then(|text| text.to_string().ok()) {
        return Some(format!("JS 抛出：{text}"));
    }
    if let Some(number) = value.as_number() {
        return Some(format!("JS 抛出：{number}"));
    }
    if let Some(flag) = value.as_bool() {
        return Some(format!("JS 抛出：{flag}"));
    }
    Some(format!(
        "JS 抛出：{}（非 Error 值，未展开）",
        value.type_of()
    ))
}

/// 没有 `Ctx` 时的渲染（建 `Context` 失败的场合：那时还没有上下文可查）。
pub(crate) fn describe_static(err: JsError) -> String {
    err.to_string()
}

/// 渲染一个 [`JsError`]；`Exception` 走 [`caught`]，几类**常见且业务会天天撞到**的
/// 转换/参数错误换成中文（原文只有 rquickjs 的英文 + Rust 内部类型名，比如宿主问 `i64`
/// 却看到 `f64`，读起来像引擎 bug），其余仍走 `Display`。
pub(crate) fn describe(ctx: &Ctx<'_>, err: JsError) -> String {
    // rquickjs 的 `Error` 是 `#[non_exhaustive]`，只能列已知的 + `other` 兜底。
    let with_note = |base: String, note: Option<String>| match note {
        Some(note) if !note.is_empty() => format!("{base}（{note}）"),
        _ => base,
    };
    match err {
        JsError::Exception => caught(ctx).unwrap_or_else(|| "JS 异常".to_string()),
        // 返回值转不成宿主想要的 Rust 类型：最常见的一类（脚本没 return、return 了对象、
        // 宿主写了 `i64` 而脚本给的字符串……）。`to` 是 rquickjs 的 Rust 侧类型名。
        JsError::FromJs { from, to, message } => with_note(
            format!("脚本返回值读不出来：脚本给了 {from}，宿主按 {to} 接"),
            message,
        ),
        // 宿主传的 Rust 值转不成 JS 值。
        JsError::IntoJs { from, to, message } => {
            with_note(format!("参数传不进脚本：{from} 转不成 JS 的 {to}"), message)
        }
        JsError::MissingArgs { expected, given } => {
            format!("参数个数不对：宿主函数要 {expected} 个，实际只给了 {given} 个")
        }
        JsError::TooManyArgs { expected, given } => {
            format!("参数个数不对：宿主函数要 {expected} 个，实际给了 {given} 个")
        }
        JsError::Allocation => "内存不足（QuickJS 分配失败）".to_string(),
        JsError::WouldBlock => "脚本没能同步跑完（promise 未完成：该走异步入口）".to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rquickjs::{Context, Runtime};

    #[test]
    fn thrown_string_keeps_its_text() {
        let runtime = Runtime::new().expect("运行期");
        let context = Context::full(&runtime).expect("上下文");
        context.with(|ctx| {
            let err = ctx
                .eval::<(), _>("throw \"审批单不存在\"")
                .expect_err("必须抛");
            let text = describe(&ctx, err);
            assert!(text.contains("审批单不存在"), "{text}");
        });
    }

    #[test]
    fn error_object_carries_message_and_stack() {
        let runtime = Runtime::new().expect("运行期");
        let context = Context::full(&runtime).expect("上下文");
        context.with(|ctx| {
            let err = ctx
                .eval::<(), _>("throw new Error(\"字段缺失\")")
                .expect_err("必须抛");
            let text = describe(&ctx, err);
            assert!(text.contains("字段缺失"), "{text}");
            assert!(text.starts_with("JS 异常："), "{text}");
        });
    }

    #[test]
    fn return_type_mismatch_is_said_in_plain_words() {
        // 宿主按 `i64` 接，脚本给的是对象：消息必须说清「脚本给了什么、宿主按什么接」，
        // 不能把 rquickjs 的英文原文直接抛给业务。
        let runtime = Runtime::new().expect("运行期");
        let context = Context::full(&runtime).expect("上下文");
        context.with(|ctx| {
            let err = ctx.eval::<i64, _>("({ a: 1 })").expect_err("必须失败");
            let text = describe(&ctx, err);
            assert!(text.starts_with("脚本返回值读不出来："), "{text}");
            assert!(text.contains("object"), "要带上脚本给的类型：{text}");
        });
    }

    #[test]
    fn argument_count_mismatch_is_said_in_plain_words() {
        // JS 自己不查参数个数，这类错误来自宿主函数那侧（rquickjs 的 `MissingArgs`）。
        // 这里直接构造，只验消息文本。
        let runtime = Runtime::new().expect("运行期");
        let context = Context::full(&runtime).expect("上下文");
        context.with(|ctx| {
            let text = describe(
                &ctx,
                JsError::MissingArgs {
                    expected: 2,
                    given: 1,
                },
            );
            assert!(text.contains("参数个数不对"), "{text}");
            assert!(text.contains('2') && text.contains('1'), "{text}");
            assert!(!text.contains("MissingArgs"), "别把变体名漏出来：{text}");
        });
    }

    #[test]
    fn thrown_object_says_its_type_without_entering_js() {
        let runtime = Runtime::new().expect("运行期");
        let context = Context::full(&runtime).expect("上下文");
        context.with(|ctx| {
            let err = ctx.eval::<(), _>("throw { code: 1 }").expect_err("必须抛");
            let text = describe(&ctx, err);
            assert!(text.contains("object"), "{text}");
            assert!(!text.is_empty(), "{text}");
        });
    }
}
