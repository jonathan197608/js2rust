//! 失控脚本的硬超时：给运行期挂一个 QuickJS 中断处理器。
//!
//! QuickJS 在执行字节码时会周期性回调「中断处理器」，返回 `true` 就中断当前执行。
//! 我们把它当成**墙钟预算**用：进入一次调用前写一个截止时刻，执行中处理器读它，
//! 过了就中断。
//!
//! 为什么用 `thread_local` 而不是挂在 `Registry` 上：`Registry` 是跨线程共享的
//! （每请求一个新运行期，全部从一个容器装），若把截止时刻放在 `Registry` 里，
//! 两个请求会互相覆盖对方的预算 —— A 请求刚设 300 秒，B 请求就可能把 A 的预算改成
//! 别的值，甚至让 A 被误中断。运行期与它的中断处理器都在**同一条线程**上跑，所以
//! `thread_local` 天然就是「每运行期（每线程）」的粒度，也不需要加锁。
//!
//! 中断之后运行期不再可信（模块可能停在半求值），业务形状本来就是每请求一个新运行期，
//! 丢掉即可；共用运行期的宿主需要自己丢弃它，这一点写在 `docs/BYTECODE.md`。

use std::cell::Cell;
use std::time::{Duration, Instant};

/// 默认预算：300 秒。业务侧要改就 `Registry::with_timeout(Some(...))`。
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(300);

thread_local! {
    /// 当前线程上「正在执行的这次调用」的截止时刻（`0` = 没设预算）。
    static DEADLINE_MS: Cell<u64> = const { Cell::new(0) };
}

/// 单调时钟的起点。`Instant` 不能跨线程比较，但我们只在同一线程上读写，
/// 因此用一个进程内的固定起点把它折算成 `u64` 毫秒。
fn now_ms() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let start = START.get_or_init(Instant::now);
    start.elapsed().as_millis() as u64
}

/// 预算守卫：`arm` 时写截止时刻，`Drop` 时清掉（panic 也清）。
pub(crate) struct Guard;

impl Guard {
    /// 这次调用是不是超预算了（**必须在 `drop` 之前读**）。
    pub(crate) fn expired(&self) -> bool {
        over_budget()
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        DEADLINE_MS.with(|cell| cell.set(0));
    }
}

fn over_budget() -> bool {
    DEADLINE_MS.with(|cell| {
        let deadline = cell.get();
        deadline != 0 && now_ms() >= deadline
    })
}

/// 给这次调用设预算；`limit` 为 `None` 时不做任何事（也不装处理器）。
pub(crate) fn arm(limit: Option<Duration>) -> Guard {
    match limit {
        Some(limit) if !limit.is_zero() => {
            DEADLINE_MS.with(|cell| cell.set(now_ms().saturating_add(limit.as_millis() as u64)));
        }
        _ => DEADLINE_MS.with(|cell| cell.set(0)),
    }
    Guard
}

/// 中断处理器本体：QuickJS 周期性调用它，返回 `true` 表示「停下」。
pub(crate) fn handler_fires() -> bool {
    over_budget()
}
