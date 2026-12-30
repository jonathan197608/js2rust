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

/// 渲染一个 [`JsError`]；`Exception` 走 [`caught`]，其余走 `Display`。
pub(crate) fn describe(ctx: &Ctx<'_>, err: JsError) -> String {
    match err {
        JsError::Exception => caught(ctx).unwrap_or_else(|| "JS 异常".to_string()),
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
