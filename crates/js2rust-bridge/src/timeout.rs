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

/// 预算守卫：`arm` 时写截止时刻，`Drop` 时**还原外层**的截止时刻（panic 也还原）。
///
/// 为什么要还原而不是清成 `0`：宿主函数里可能再调一次 [`crate::Registry::call`]
/// （嵌套），内层 `arm` 会把外层的截止时刻覆盖掉。如果 `Drop` 清成 `0`，外层剩下的
/// 执行就彻底没有预算了 —— 内层跑完，外层的死循环再没人掐。
#[derive(Debug)]
pub(crate) struct Guard {
    deadline: u64,
    prev: u64,
}

impl Guard {
    /// 这次调用是不是超预算了（**必须在 `drop` 之前读**）。
    pub(crate) fn expired(&self) -> bool {
        over_budget()
    }

    /// 这一层用的绝对截止时刻（进程单调时钟，跨线程可比）。
    #[cfg(test)]
    pub(crate) fn deadline(&self) -> u64 {
        self.deadline
    }

    /// 把本层的截止时刻重新写到**当前线程**上。
    ///
    /// 异步宿主里一个 `async` 调用会跨多次 poll，任务可能在两次 poll 之间被 tokio
    /// 搬到另一条 worker 线程上；`thread_local` 不认识这次搬家，搬过去的那条线程上
    /// 截止时刻是 `0`，中断处理器就永远不响 —— 死循环于是挂到进程被重启。
    /// 所以异步入口在**每次 poll 之前**都重挂一遍（见 [`arm_on_poll`]）。
    fn resume(&self) {
        DEADLINE_MS.with(|cell| cell.set(self.deadline));
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        DEADLINE_MS.with(|cell| cell.set(self.prev));
    }
}

fn over_budget() -> bool {
    DEADLINE_MS.with(|cell| {
        let deadline = cell.get();
        deadline != 0 && now_ms() >= deadline
    })
}

/// 给这次调用设预算；`limit` 为 `None` 时**保持外层原样**（外层也没设就是 `0`）。
///
/// 嵌套时取更早的那个：外层预算对整条调用链是硬上限，内层给的预算只能更紧，
/// 不能借嵌套把外层的预算往后推。
pub(crate) fn arm(limit: Option<Duration>) -> Guard {
    let prev = DEADLINE_MS.with(|cell| cell.get());
    let deadline = match limit {
        Some(limit) if !limit.is_zero() => {
            let own = now_ms().saturating_add(limit.as_millis() as u64);
            if prev == 0 { own } else { own.min(prev) }
        }
        // `None` 不清外层：外层还在跑，它自己的预算得留着。
        _ => prev,
    };
    DEADLINE_MS.with(|cell| cell.set(deadline));
    Guard { deadline, prev }
}

/// 让一个 future 在**每次 poll 之前**都把本层截止时刻重挂到当前线程上。
///
/// 这是异步路径上防「任务被搬到别的线程、预算随之消失」的那一手；同步路径用不到。
pub(crate) async fn arm_on_poll<F: std::future::Future>(guard: &Guard, fut: F) -> F::Output {
    let mut fut = std::pin::pin!(fut);
    std::future::poll_fn(move |cx| {
        guard.resume();
        fut.as_mut().poll(cx)
    })
    .await
}

/// 中断处理器本体：QuickJS 周期性调用它，返回 `true` 表示「停下」。
pub(crate) fn handler_fires() -> bool {
    over_budget()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    fn cell_now() -> u64 {
        DEADLINE_MS.with(|cell| cell.get())
    }

    /// 一个 poll 一次 Pending（顺手把线程上的截止时刻清掉，模拟「任务被搬到别的线程」）
    /// 之后再 Ready 的 future。
    struct HopOnce(bool);

    impl Future for HopOnce {
        type Output = ();
        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
            if self.0 {
                return Poll::Ready(());
            }
            self.0 = true;
            DEADLINE_MS.with(|cell| cell.set(0));
            // 立刻叫醒执行器：否则 `block_on` 会一直等一个永远不会来的唤醒。
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }

    #[test]
    fn arm_sets_and_drop_clears() {
        assert_eq!(cell_now(), 0, "没设预算就是 0");
        let guard = arm(Some(Duration::from_secs(300)));
        assert!(cell_now() > 0, "设了预算就有截止时刻");
        drop(guard);
        assert_eq!(cell_now(), 0, "没有外层时 drop 回到 0");
    }

    #[test]
    fn nested_arm_keeps_outer_deadline_after_drop() {
        let outer = arm(Some(Duration::from_secs(300)));
        let outer_deadline = outer.deadline();
        // 内层给得更松：不能把外层的预算往后推
        let inner = arm(Some(Duration::from_secs(3600)));
        assert_eq!(inner.deadline(), outer_deadline, "内层只能更紧");
        drop(inner);
        assert_eq!(cell_now(), outer_deadline, "内层收工后外层的预算要还在");
        drop(outer);
        assert_eq!(cell_now(), 0);
    }

    #[test]
    fn nested_arm_can_only_tighten() {
        let outer = arm(Some(Duration::from_secs(300)));
        let inner = arm(Some(Duration::from_millis(1)));
        assert!(inner.deadline() < outer.deadline(), "内层更紧就按内层");
        drop(inner);
        drop(outer);
    }

    #[test]
    fn arm_without_budget_keeps_outer() {
        let outer = arm(Some(Duration::from_secs(300)));
        let outer_deadline = outer.deadline();
        drop(arm(None));
        assert_eq!(cell_now(), outer_deadline, "内层不设预算不该抹掉外层");
        drop(outer);
    }

    #[test]
    fn expired_after_deadline_passes() {
        let guard = arm(Some(Duration::from_millis(5)));
        assert!(!guard.expired());
        std::thread::sleep(Duration::from_millis(20));
        assert!(guard.expired());
    }

    #[test]
    fn resume_puts_the_deadline_back() {
        let guard = arm(Some(Duration::from_secs(300)));
        let deadline = guard.deadline();
        DEADLINE_MS.with(|cell| cell.set(0)); // 模拟搬到了另一条线程
        guard.resume();
        assert_eq!(cell_now(), deadline);
    }

    /// 异步路径的关键一条：**每次 poll 之前**都重挂截止时刻。
    /// 中间那次 poll 把线程上的值清掉了（等价于被搬到别的线程），下一次 poll 必须还在。
    #[test]
    fn arm_on_poll_restores_on_every_poll() {
        let guard = arm(Some(Duration::from_secs(300)));
        let deadline = guard.deadline();
        futures::executor::block_on(arm_on_poll(&guard, async {
            assert_eq!(cell_now(), deadline, "第一次 poll 前就该挂好");
            HopOnce(false).await;
            assert_eq!(cell_now(), deadline, "被清掉之后下一次 poll 要重挂");
        }));
        drop(guard);
    }
}
