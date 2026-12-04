//! 跨线程推流唤醒桥（PL-19）。
//!
//! 旁路进程（sidecar）的读线程会在**没有宿主请求**时主动推流（视图补丁、终端
//! 输出、通知）。它跑在普通后台线程上，而 `WakeCallback` 的签名是
//! `Fn(&str) + Send + Sync`：回调里既拿不到 `AsyncApp`（`AppCell` 不是 `Sync`），
//! 也不能直接碰 GPUI 的实体系统。
//!
//! 因此这里只做一件事：把「某插件有新推流」这件事从一个后台线程**事件驱动**地
//! 交给渲染线程上的常驻任务：
//!
//! - 读线程调用 [`PushSignal::notify`]：O(1) 入队 + 唤醒一个标准库 `Waker`；
//! - 渲染线程上的任务 `await` [`PushSignal::wait`]，被唤醒后取走插件 id，再
//!   `WeakEntity::update` 回到 `PluginCenter` 里合批应用补丁并 `cx.notify()`。
//!
//! 没有推流时任务停在 `Pending`，不占定时器、不轮询，空闲 CPU 为 0。同一插件
//! 在积压期间只保留一条唤醒（多次推流只值一次唤醒），这就是「同一帧内多次
//! 唤醒只处理一次」的合批点。

use std::{
    collections::VecDeque,
    future::Future,
    pin::Pin,
    sync::{Mutex, MutexGuard},
    task::{Context, Poll, Waker},
};

/// 取锁；锁中毒时继续使用内部数据（唤醒桥不能因为一次 panic 永久失效）。
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// 推流唤醒信号。
#[derive(Debug, Default)]
pub struct PushSignal {
    state: Mutex<PushSignalState>,
}

#[derive(Debug, Default)]
struct PushSignalState {
    /// 待处理的插件 id（按到达顺序，同一插件去重）。
    pending: VecDeque<String>,
    /// 正在等待下一次唤醒的渲染线程任务。
    waker: Option<Waker>,
}

impl PushSignal {
    /// 空信号。
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录一次唤醒（可在任意线程调用；O(1)、不阻塞）。
    ///
    /// 同一插件在积压期间只保留一条：连续推流会被合批成一次处理。
    pub fn notify(&self, plugin_id: &str) {
        let waker = {
            let mut state = lock(&self.state);
            if !state.pending.iter().any(|queued| queued == plugin_id) {
                state.pending.push_back(plugin_id.to_string());
            }
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    /// 取走最早的一条待处理唤醒（测试与 `wait` 共用）。
    fn pop(&self) -> Option<String> {
        lock(&self.state).pending.pop_front()
    }

    /// 当前积压的唤醒条数（诊断 / 测试用）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn pending(&self) -> usize {
        lock(&self.state).pending.len()
    }

    /// 等待下一次唤醒，返回被唤醒的插件 id。
    pub fn wait(&self) -> PushWait<'_> {
        PushWait { signal: self }
    }
}

/// [`PushSignal::wait`] 的 future。
pub struct PushWait<'a> {
    signal: &'a PushSignal,
}

impl Future for PushWait<'_> {
    type Output = String;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<String> {
        if let Some(plugin_id) = self.signal.pop() {
            return Poll::Ready(plugin_id);
        }
        let mut state = lock(&self.signal.state);
        // 两次取锁之间可能刚好有人 `notify`：再查一次，避免丢唤醒。
        if let Some(plugin_id) = state.pending.pop_front() {
            return Poll::Ready(plugin_id);
        }
        state.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

#[cfg(test)]
mod tests {
    // 显式导入被测项：父模块的 `use gpui_kit::*` 会把 gpui 的 `test` 过程宏
    // 带进来，`use super::*` 再导出会让 `#[test]` 解析到那个宏上。
    use super::PushSignal;
    use std::{
        future::Future,
        pin::Pin,
        sync::Arc,
        task::{Context, Poll, Waker},
    };

    #[test]
    fn notify_before_wait_is_delivered_immediately() {
        let signal = PushSignal::new();
        signal.notify("melody.notes");
        assert_eq!(signal.pending(), 1);
        let mut wait = signal.wait();
        let mut cx = Context::from_waker(Waker::noop());
        match Pin::new(&mut wait).poll(&mut cx) {
            Poll::Ready(plugin_id) => assert_eq!(plugin_id, "melody.notes"),
            Poll::Pending => panic!("已经 notify 的唤醒必须立刻可取"),
        }
        assert_eq!(signal.pending(), 0);
    }

    #[test]
    fn repeated_notifications_for_one_plugin_are_coalesced() {
        let signal = PushSignal::new();
        for _ in 0..5 {
            signal.notify("melody.notes");
        }
        assert_eq!(signal.pending(), 1, "同一插件的连续唤醒必须合批");

        signal.notify("melody.shell");
        assert_eq!(signal.pending(), 2);
        assert_eq!(signal.pop().as_deref(), Some("melody.notes"));
        assert_eq!(signal.pop().as_deref(), Some("melody.shell"));
    }

    #[test]
    fn wait_is_woken_by_a_background_thread() {
        let signal = Arc::new(PushSignal::new());
        let mut wait = Box::pin(signal.wait());

        // 第一次 poll：没有唤醒 → `Pending`，并留下 Waker。
        let waker = Arc::new(CountingWake::default());
        let std_waker = std::task::Waker::from(waker.clone());
        let mut cx = Context::from_waker(&std_waker);
        assert!(matches!(wait.as_mut().poll(&mut cx), Poll::Pending));
        assert_eq!(waker.wakes.load(std::sync::atomic::Ordering::SeqCst), 0);

        let producer = Arc::clone(&signal);
        std::thread::spawn(move || producer.notify("melody.notes"))
            .join()
            .unwrap_or_else(|error| panic!("读线程 panic：{error:?}"));

        assert_eq!(
            waker.wakes.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "notify 必须唤醒等待中的任务（事件驱动，不轮询）"
        );
        match wait.as_mut().poll(&mut cx) {
            Poll::Ready(plugin_id) => assert_eq!(plugin_id, "melody.notes"),
            Poll::Pending => panic!("被唤醒后必须能取到插件 id"),
        }
    }

    #[derive(Default)]
    struct CountingWake {
        wakes: std::sync::atomic::AtomicUsize,
    }

    impl std::task::Wake for CountingWake {
        fn wake(self: Arc<Self>) {
            self.wakes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }
}
