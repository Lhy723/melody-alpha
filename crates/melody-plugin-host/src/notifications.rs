//! `host:notifications` 桥接：把插件请求交回宿主通知链路。
//!
//! 沙箱里的插件无法直接触碰平台通知 API（那是 `unsafe` Objective-C / D-Bus
//! 的地盘），只能把「结构化通知请求」交给宿主。宿主侧的实现是
//! `melody-app::services::NotificationController`：它负责权限探测、系统通知投递、
//! 裸二进制降级为应用内 Toast。
//!
//! 这里刻意只定义**入队**语义（而不是同步投递）：
//! - WASM 调用发生在渲染线程，而系统通知投递可能阻塞数百毫秒；
//! - 入队是 O(1)，宿主在同一个 UI 帧结束后成批消费，既保序又不掉帧。

use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// 通知标题长度上限。
pub const MAX_NOTIFICATION_TITLE_LEN: usize = 128;
/// 通知正文长度上限。
pub const MAX_NOTIFICATION_BODY_LEN: usize = 1024;
/// 通知副标题长度上限。
pub const MAX_NOTIFICATION_SUBTITLE_LEN: usize = 128;
/// 通知动作 id 长度上限。
pub const MAX_NOTIFICATION_ACTION_ID_LEN: usize = 128;
/// 插件请求写入剪贴板的文本上限（字符数）。
pub const MAX_CLIPBOARD_TEXT_LEN: usize = 64 * 1024;

/// 一条来自插件的通知请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginNotification {
    /// 发起插件 id。
    pub plugin_id: String,
    /// 发起插件展示名（拼接在正文尾部，便于用户溯源）。
    pub plugin_name: String,
    /// 标题。
    pub title: String,
    /// 副标题。
    pub subtitle: Option<String>,
    /// 正文。
    pub body: String,
    /// 是否静音。
    pub silent: bool,
    /// 可选动作 id：用户点击通知时宿主激活窗口、切到该插件页并回传
    /// `UiEvent::NotificationClicked { id }`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_id: Option<String>,
}

/// 通知接收器（宿主实现）。
pub trait NotificationSink: Send + Sync {
    /// 入队一条通知；实现必须是 O(1) 且不阻塞。
    fn enqueue(&self, notification: PluginNotification);
}

/// 默认接收器：进程内队列，宿主在自己的 UI 帧里取走。
#[derive(Debug, Default)]
pub struct QueueNotificationSink {
    queue: Mutex<Vec<PluginNotification>>,
}

impl QueueNotificationSink {
    /// 取走全部待投递通知（保持入队顺序）。
    pub fn drain(&self) -> Vec<PluginNotification> {
        match self.queue.lock() {
            Ok(mut queue) => std::mem::take(&mut *queue),
            Err(poisoned) => {
                // 锁中毒时也不能丢通知：把队列取出来继续用。
                let mut queue = poisoned.into_inner();
                std::mem::take(&mut *queue)
            }
        }
    }

    /// 当前排队数量。
    pub fn len(&self) -> usize {
        self.queue
            .lock()
            .map(|queue| queue.len())
            .unwrap_or_default()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl NotificationSink for QueueNotificationSink {
    fn enqueue(&self, notification: PluginNotification) {
        if let Ok(mut queue) = self.queue.lock() {
            if queue.len() < 64 {
                queue.push(notification);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notification(title: &str) -> PluginNotification {
        PluginNotification {
            plugin_id: "melody.demo".to_string(),
            plugin_name: "演示插件".to_string(),
            title: title.to_string(),
            subtitle: None,
            body: "正文".to_string(),
            silent: false,
            action_id: None,
        }
    }

    #[test]
    fn queue_preserves_order_and_drains() {
        let sink = QueueNotificationSink::default();
        assert!(sink.is_empty());
        sink.enqueue(notification("a"));
        sink.enqueue(notification("b"));
        assert_eq!(sink.len(), 2);
        let drained = sink.drain();
        assert_eq!(
            drained
                .iter()
                .map(|item| item.title.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "b"]
        );
        assert!(sink.is_empty());
    }

    #[test]
    fn queue_is_bounded() {
        let sink = QueueNotificationSink::default();
        for index in 0..100 {
            sink.enqueue(notification(&format!("n{index}")));
        }
        assert_eq!(sink.len(), 64);
    }
}
