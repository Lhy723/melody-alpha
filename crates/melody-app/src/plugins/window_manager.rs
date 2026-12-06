//! 插件子窗口 / 独立浮窗管理器。
//!
//! 插件通过 sidecar 帧 `open_window` / `update_window` / `close_window` 申请
//! 真正独立的原生窗口；这一层是**唯一**持有窗口句柄的地方（GPUI 的
//! `WindowHandle` 只能在渲染线程上操作，传输层只负责排队）。
//!
//! 三条不变量：
//!
//! 1. **数量有界**：单插件同时最多 [`MAX_PLUGIN_WINDOWS`] 个窗口；
//! 2. **id 唯一**：同一个 `window_id` 重复 `open_window` 是「聚焦 + 更新」，
//!    不会弹出第二个窗口；
//! 3. **随插件消亡**：插件停用 / 故障 / 应用退出时，该插件名下所有窗口
//!    必须关闭（[`PluginWindowManager::take_all_for`]），不留悬空句柄。
//!
//! 记账状态（窗口表、内容树、关闭队列）与 GPUI 句柄**分开保存**：句柄只能在
//! 渲染线程上取得，而「上限、去重、补丁、回收」这些规则必须能脱离 GPUI 单测。
//! 因此 [`PluginWindowManager`] 的绝大部分方法是纯逻辑，句柄通过
//! [`PluginWindowManager::attach_handle`] 单独登记。

use std::collections::BTreeMap;

use gpui_kit::AnyWindowHandle;
use melody_plugin_api::{ViewNode, WindowSpec, MAX_PLUGIN_WINDOWS};

/// 一个已登记子窗口的宿主侧记录（不含 GPUI 句柄）。
#[derive(Debug, Clone, PartialEq)]
pub struct OpenWindow {
    /// 插件 id。
    pub plugin_id: String,
    /// 插件给的窗口 id。
    pub window_id: String,
    /// 窗口标题。
    pub title: String,
    /// 是否置顶浮窗。
    pub floating: bool,
    /// 当前内容（整棵树；补丁在渲染线程上应用到这里）。
    pub view: ViewNode,
}

/// 窗口管理器的判定结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowOutcome {
    /// 已登记（或聚焦）窗口。
    Opened,
    /// 已更新窗口内容。
    Updated,
    /// 已移除窗口。
    Closed,
    /// 请求被拒绝，附带面向插件的原因。
    Rejected(String),
}

impl WindowOutcome {
    /// 是否成功（回填 `host_action_result` 的 `ok`）。
    pub fn is_ok(&self) -> bool {
        !matches!(self, Self::Rejected(_))
    }

    /// 失败原因。
    pub fn error(&self) -> Option<&str> {
        match self {
            Self::Rejected(reason) => Some(reason.as_str()),
            _ => None,
        }
    }
}

/// 一条「用户关闭了窗口」的待通知记录。
///
/// `generation` 是记录时的插件引擎代次。插件重载 / 停用 / 重扫后新实例拿到
/// 更大的代次，因此旧实例留下的记录可以被精确识别并丢弃，而不是误投给
/// 同 `window_id` 的新窗口。
#[derive(Debug, Clone, PartialEq, Eq)]
struct ClosedNotice {
    plugin_id: String,
    window_id: String,
    generation: u64,
}

/// 按插件分组的子窗口表 + 句柄表。
#[derive(Default)]
pub struct PluginWindowManager {
    /// `plugin_id` → (`window_id` → 记录)。
    windows: BTreeMap<String, BTreeMap<String, OpenWindow>>,
    /// `(plugin_id, window_id)` → GPUI 句柄。
    handles: BTreeMap<(String, String), AnyWindowHandle>,
    /// 已被用户关闭、尚未通知插件的窗口（渲染线程下一帧消费）。
    closed_queue: Vec<ClosedNotice>,
    /// `plugin_id` → 引擎代次。每次「该插件的实例被回收」自增，用于把旧的
    /// 关闭通知与新实例隔离。
    generations: BTreeMap<String, u64>,
}

impl std::fmt::Debug for PluginWindowManager {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PluginWindowManager")
            .field("plugins", &self.windows.len())
            .field("windows", &self.window_count())
            .field("closed_queue", &self.closed_queue.len())
            .field("generations", &self.generations.len())
            .finish()
    }
}

impl PluginWindowManager {
    /// 空管理器。
    pub fn new() -> Self {
        Self::default()
    }

    /// 全部插件的窗口总数。
    pub fn window_count(&self) -> usize {
        self.windows.values().map(BTreeMap::len).sum()
    }

    /// 某个插件当前打开的窗口数。
    pub fn count_for(&self, plugin_id: &str) -> usize {
        self.windows.get(plugin_id).map_or(0, BTreeMap::len)
    }

    /// 某个插件的全部窗口 id（按字典序）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn window_ids(&self, plugin_id: &str) -> Vec<String> {
        self.windows
            .get(plugin_id)
            .map(|windows| windows.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// 某个窗口的记录。
    pub fn get(&self, plugin_id: &str, window_id: &str) -> Option<&OpenWindow> {
        self.windows.get(plugin_id)?.get(window_id)
    }

    /// 某个窗口是否已登记。
    pub fn contains(&self, plugin_id: &str, window_id: &str) -> bool {
        self.get(plugin_id, window_id).is_some()
    }

    /// 登记一个新窗口（句柄稍后由 [`Self::attach_handle`] 补上）。
    ///
    /// 数量超限或 id 重复时拒绝：重复 id 应当走 [`Self::update_view`]。
    pub fn register(&mut self, plugin_id: &str, spec: &WindowSpec) -> WindowOutcome {
        if self.count_for(plugin_id) >= MAX_PLUGIN_WINDOWS {
            return WindowOutcome::Rejected(format!(
                "插件 `{plugin_id}` 的子窗口已达上限 {MAX_PLUGIN_WINDOWS} 个"
            ));
        }
        let entry = self.windows.entry(plugin_id.to_string()).or_default();
        if entry.contains_key(&spec.window_id) {
            return WindowOutcome::Rejected(format!(
                "窗口 `{}` 已存在（应当走 update_window）",
                spec.window_id
            ));
        }
        entry.insert(
            spec.window_id.clone(),
            OpenWindow {
                plugin_id: plugin_id.to_string(),
                window_id: spec.window_id.clone(),
                title: spec.title.clone(),
                floating: spec.floating,
                view: spec.view.clone(),
            },
        );
        WindowOutcome::Opened
    }

    /// 登记 GPUI 句柄（开窗成功后调用）。
    pub fn attach_handle(&mut self, plugin_id: &str, window_id: &str, handle: AnyWindowHandle) {
        self.handles
            .insert((plugin_id.to_string(), window_id.to_string()), handle);
    }

    /// 取某个窗口的句柄。
    pub fn handle_of(&self, plugin_id: &str, window_id: &str) -> Option<AnyWindowHandle> {
        self.handles
            .get(&(plugin_id.to_string(), window_id.to_string()))
            .copied()
    }

    /// 整树替换某个窗口的内容。
    pub fn update_view(
        &mut self,
        plugin_id: &str,
        window_id: &str,
        view: ViewNode,
    ) -> WindowOutcome {
        let Some(window) = self
            .windows
            .get_mut(plugin_id)
            .and_then(|windows| windows.get_mut(window_id))
        else {
            return WindowOutcome::Rejected(format!("窗口 `{window_id}` 不存在"));
        };
        window.view = view;
        WindowOutcome::Updated
    }

    /// 就地应用增量补丁；失败时旧视图一个字节都不变。
    pub fn patch_view(
        &mut self,
        plugin_id: &str,
        window_id: &str,
        ops: &[melody_plugin_api::ViewPatchOp],
    ) -> WindowOutcome {
        let Some(window) = self
            .windows
            .get_mut(plugin_id)
            .and_then(|windows| windows.get_mut(window_id))
        else {
            return WindowOutcome::Rejected(format!("窗口 `{window_id}` 不存在"));
        };
        let mut next = window.view.clone();
        if let Err(error) = melody_plugin_api::apply_patches(&mut next, ops) {
            return WindowOutcome::Rejected(format!("窗口 `{window_id}` 的补丁应用失败：{error}"));
        }
        window.view = next;
        WindowOutcome::Updated
    }

    /// 移除单个窗口的登记，返回它的记录与句柄。
    ///
    /// 顺带丢掉这个窗口的待通知关闭记录。
    pub fn take(
        &mut self,
        plugin_id: &str,
        window_id: &str,
    ) -> Option<(OpenWindow, Option<AnyWindowHandle>)> {
        // 窗口都摘掉了，再给插件发一条「它被用户关了」是重复消息。
        self.closed_queue
            .retain(|notice| !(notice.plugin_id == plugin_id && notice.window_id == window_id));
        let windows = self.windows.get_mut(plugin_id)?;
        let removed = windows.remove(window_id)?;
        if windows.is_empty() {
            self.windows.remove(plugin_id);
        }
        let handle = self
            .handles
            .remove(&(plugin_id.to_string(), window_id.to_string()));
        Some((removed, handle))
    }

    /// 移除某插件的全部窗口并返回它们（停用 / 故障 / 退出时调用）。
    pub fn take_all_for(&mut self, plugin_id: &str) -> Vec<(OpenWindow, Option<AnyWindowHandle>)> {
        // 回收即进入下一代：旧实例留下的关闭通知一并作废。
        self.advance_generation(plugin_id);
        let Some(windows) = self.windows.remove(plugin_id) else {
            return Vec::new();
        };
        windows
            .into_values()
            .map(|window| {
                let handle = self
                    .handles
                    .remove(&(plugin_id.to_string(), window.window_id.clone()));
                (window, handle)
            })
            .collect()
    }

    /// 丢弃某个窗口的句柄但保留登记（用户关窗后、通知插件之前）。
    pub fn detach_handle(&mut self, plugin_id: &str, window_id: &str) {
        self.handles
            .remove(&(plugin_id.to_string(), window_id.to_string()));
    }

    /// 当前引擎代次（未经 `advance_generation` 时恒为 0）。
    pub fn generation(&self, plugin_id: &str) -> u64 {
        self.generations.get(plugin_id).copied().unwrap_or(0)
    }

    /// 记录一个被用户关掉的窗口，等待通知插件。
    ///
    /// 记录带上当前代次；配合 [`Self::advance_generation`]，保证「用户关窗 →
    /// 通知派发前插件被回收」时这条记录不会再射向新实例的同名窗口。
    pub fn note_user_closed(&mut self, plugin_id: &str, window_id: &str) {
        let generation = self.generation(plugin_id);
        self.closed_queue.push(ClosedNotice {
            plugin_id: plugin_id.to_string(),
            window_id: window_id.to_string(),
            generation,
        });
    }

    /// 取走待通知的「用户关闭」事件。
    ///
    /// 只交出属于当前代次的记录。`advance_generation` 已经会在回收时清空旧
    /// 记录，这里再按代次过滤一次：即便将来有人新加了一条回收路径却忘了推进
    /// 代次，也不会把旧实例的关闭事件投给新实例。
    pub fn drain_user_closed(&mut self) -> Vec<(String, String)> {
        let mut current = Vec::with_capacity(self.closed_queue.len());
        for notice in std::mem::take(&mut self.closed_queue) {
            if self.generation(&notice.plugin_id) == notice.generation {
                current.push((notice.plugin_id, notice.window_id));
            } else {
                tracing::debug!(
                    plugin = %notice.plugin_id,
                    window = %notice.window_id,
                    generation = notice.generation,
                    "丢弃上一代插件实例留下的窗口关闭通知"
                );
            }
        }
        current
    }

    /// 进入该插件的下一代实例：丢弃所有属于旧代次的关闭通知，并让代次自增。
    ///
    /// 停用 / 重载 / 卸载 / 重扫 / 故障 / 退出等**一切回收路径**都必须走这里：
    /// 否则「用户关窗 → 还没来得及派发 → 插件重启 → 新实例开了同名窗口」这条
    /// 时序里，旧记录会把新窗口当成已关闭而摘掉，还会给新实例发一条假的
    /// `WindowClosed`。
    pub fn advance_generation(&mut self, plugin_id: &str) -> u64 {
        let next = self.generation(plugin_id).wrapping_add(1);
        self.generations.insert(plugin_id.to_string(), next);
        self.closed_queue
            .retain(|notice| notice.plugin_id != plugin_id);
        next
    }

    /// 待通知的关闭记录数（诊断 / 测试）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn pending_user_closed(&self) -> usize {
        self.closed_queue.len()
    }

    /// 当前登记了窗口的全部插件 id（停用 / 重扫时批量回收）。
    pub fn plugin_ids(&self) -> Vec<String> {
        self.windows.keys().cloned().collect()
    }

    /// 宿主侧某个插件是否还持有窗口（诊断 / 测试）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_empty_for(&self, plugin_id: &str) -> bool {
        self.count_for(plugin_id) == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use melody_plugin_api::ViewPatchOp;

    fn spec(id: &str) -> WindowSpec {
        WindowSpec {
            window_id: id.to_string(),
            title: id.to_string(),
            width: Some(600.0),
            height: Some(400.0),
            floating: false,
            view: ViewNode::text("内容"),
        }
    }

    #[test]
    fn register_enforces_the_window_cap() {
        let mut manager = PluginWindowManager::new();
        for index in 0..MAX_PLUGIN_WINDOWS {
            let outcome = manager.register("melody.notes", &spec(&format!("w{index}")));
            assert_eq!(outcome, WindowOutcome::Opened);
        }
        let overflow = manager.register("melody.notes", &spec("one-too-many"));
        assert!(!overflow.is_ok());
        assert!(overflow
            .error()
            .is_some_and(|reason| reason.contains(&MAX_PLUGIN_WINDOWS.to_string())));
        assert_eq!(manager.count_for("melody.notes"), MAX_PLUGIN_WINDOWS);

        // 上限是**按插件**的：另一个插件不受影响。
        assert_eq!(
            manager.register("melody.assistant", &spec("w0")),
            WindowOutcome::Opened
        );
    }

    #[test]
    fn duplicate_window_id_is_rejected_not_reopened() {
        let mut manager = PluginWindowManager::new();
        assert_eq!(manager.register("p", &spec("main")), WindowOutcome::Opened);
        let duplicate = manager.register("p", &spec("main"));
        assert!(!duplicate.is_ok());
        assert!(duplicate
            .error()
            .is_some_and(|reason| reason.contains("update_window")));
        assert_eq!(manager.count_for("p"), 1, "重复 open 不能多开窗口");
    }

    #[test]
    fn update_replaces_the_tree_and_patch_applies_in_place() {
        let mut manager = PluginWindowManager::new();
        manager.register("p", &spec("w"));
        assert_eq!(
            manager.update_view("p", "w", ViewNode::text("新内容")),
            WindowOutcome::Updated
        );
        assert!(matches!(
            manager.get("p", "w").map(|window| &window.view),
            Some(ViewNode::Text { content, .. }) if content == "新内容"
        ));

        // 补丁路径：向带 id 的文本节点追加内容。
        let patch = ViewPatchOp::AppendText {
            id: "title".to_string(),
            delta: "（改过）".to_string(),
        };
        manager.update_view(
            "p",
            "w",
            ViewNode::Text {
                id: Some("title".to_string()),
                content: "原文".to_string(),
                style: Default::default(),
            },
        );
        assert_eq!(
            manager.patch_view("p", "w", std::slice::from_ref(&patch)),
            WindowOutcome::Updated
        );
        assert!(matches!(
            manager.get("p", "w").map(|window| &window.view),
            Some(ViewNode::Text { content, .. }) if content == "原文（改过）"
        ));

        // 坏补丁：拒绝，且旧视图保持不变。
        let before = manager.get("p", "w").map(|window| window.view.clone());
        let bad = ViewPatchOp::AppendText {
            id: "missing-node".to_string(),
            delta: "x".to_string(),
        };
        assert!(!manager.patch_view("p", "w", &[bad]).is_ok());
        assert_eq!(
            manager.get("p", "w").map(|window| window.view.clone()),
            before
        );
    }

    #[test]
    fn unknown_window_updates_are_rejected() {
        let mut manager = PluginWindowManager::new();
        assert!(!manager
            .update_view("p", "nope", ViewNode::text("x"))
            .is_ok());
        assert!(!manager
            .patch_view(
                "p",
                "nope",
                &[ViewPatchOp::RemoveNode {
                    id: "a".to_string()
                }]
            )
            .is_ok());
        assert_eq!(manager.window_count(), 0);
    }

    #[test]
    fn stop_cleanup_removes_every_window_of_one_plugin_only() {
        let mut manager = PluginWindowManager::new();
        manager.register("p", &spec("a"));
        manager.register("p", &spec("b"));
        manager.register("other", &spec("a"));

        let removed = manager.take_all_for("p");
        assert_eq!(removed.len(), 2);
        assert!(manager.is_empty_for("p"), "停用后不能留下悬空登记");
        assert_eq!(manager.window_ids("p"), Vec::<String>::new());
        assert_eq!(manager.count_for("other"), 1, "其他插件的窗口不受影响");

        // 幂等：再调用一次什么也不做。
        assert!(manager.take_all_for("p").is_empty());
    }

    #[test]
    fn take_returns_the_entry_and_clears_the_plugin_when_empty() {
        let mut manager = PluginWindowManager::new();
        manager.register("p", &spec("w"));
        let (window, handle) = manager
            .take("p", "w")
            .unwrap_or_else(|| panic!("窗口必须存在"));
        assert_eq!(window.window_id, "w");
        assert!(handle.is_none(), "未登记句柄时返回 None");
        assert!(manager.is_empty_for("p"));
        assert!(manager.take("p", "w").is_none());
    }

    #[test]
    fn user_closed_queue_drains_once() {
        let mut manager = PluginWindowManager::new();
        manager.note_user_closed("p", "w1");
        manager.note_user_closed("p", "w2");
        let drained = manager.drain_user_closed();
        assert_eq!(drained.len(), 2);
        assert_eq!(drained[0], ("p".to_string(), "w1".to_string()));
        assert!(manager.drain_user_closed().is_empty(), "队列必须取空");
    }

    /// Terra 阻塞项 1 的回归：用户关窗后、通知派发前插件被回收，随后新实例
    /// 用同一个 `window_id` 开了新窗口 —— 旧记录不能摘掉新窗口，也不能给新
    /// 实例发假的 `WindowClosed`。
    #[test]
    fn stale_notice_does_not_hit_the_next_generation() {
        let mut manager = PluginWindowManager::new();
        manager.register("p", &spec("preview"));
        manager.note_user_closed("p", "preview");
        assert_eq!(manager.pending_user_closed(), 1);

        // 回收（停用 / 重载 / 重扫 …）：推进代次并清空旧记录。
        let removed = manager.take_all_for("p");
        assert_eq!(removed.len(), 1);
        assert_eq!(
            manager.pending_user_closed(),
            0,
            "回收必须清掉该插件的残留关闭通知"
        );

        // 新实例用同一个 window_id 开窗。
        assert_eq!(
            manager.register("p", &spec("preview")),
            WindowOutcome::Opened
        );
        assert!(
            manager.drain_user_closed().is_empty(),
            "旧实例的关闭通知不能投给新实例"
        );
        assert!(
            manager.contains("p", "preview"),
            "同名新窗口不能被旧记录摘掉"
        );
    }

    /// 即便有人漏了推进代次，drain 也会按代次过滤掉旧记录（第二道保险）。
    #[test]
    fn drain_filters_by_generation_even_without_explicit_purge() {
        let mut manager = PluginWindowManager::new();
        manager.note_user_closed("p", "preview");
        // 只推进代次、不清队列（模拟「新增回收路径但忘了调 take_all_for」）。
        manager.advance_generation("p");
        assert!(
            manager.drain_user_closed().is_empty(),
            "上一代的记录不得被派发"
        );
        assert_eq!(manager.pending_user_closed(), 0, "旧记录应当被丢弃");

        // 当前代次的记录照常派发。
        manager.note_user_closed("p", "preview");
        assert_eq!(
            manager.drain_user_closed(),
            vec![("p".to_string(), "preview".to_string())]
        );
    }

    /// 关闭单个窗口会丢掉它的待通知记录：避免「插件主动 close + 其余路径」
    /// 之后还给插件发一条重复的关闭事件。
    #[test]
    fn taking_a_window_drops_its_pending_notice() {
        let mut manager = PluginWindowManager::new();
        manager.register("p", &spec("preview"));
        manager.note_user_closed("p", "preview");
        assert!(manager.take("p", "preview").is_some());
        assert_eq!(manager.pending_user_closed(), 0);
        assert!(manager.drain_user_closed().is_empty());
    }

    /// 代次只影响本插件：别的插件的待通知记录不受牵连。
    #[test]
    fn generation_is_scoped_per_plugin() {
        let mut manager = PluginWindowManager::new();
        manager.note_user_closed("p", "a");
        manager.note_user_closed("other", "b");
        manager.advance_generation("p");
        assert_eq!(
            manager.drain_user_closed(),
            vec![("other".to_string(), "b".to_string())],
            "只有被回收的那个插件的记录作废"
        );
    }

    #[test]
    fn outcome_maps_to_host_action_result() {
        assert!(WindowOutcome::Opened.is_ok());
        assert!(WindowOutcome::Updated.is_ok());
        assert!(WindowOutcome::Closed.is_ok());
        assert_eq!(
            WindowOutcome::Rejected("原因".to_string()).error(),
            Some("原因")
        );
        assert!(!WindowOutcome::Rejected("原因".to_string()).is_ok());
    }

    #[test]
    fn spec_view_is_stored_verbatim() {
        let mut manager = PluginWindowManager::new();
        let mut floating = spec("toolbar");
        floating.floating = true;
        floating.title = "工具条".to_string();
        manager.register("p", &floating);
        let window = manager
            .get("p", "toolbar")
            .unwrap_or_else(|| panic!("必须存在"));
        assert!(window.floating);
        assert_eq!(window.title, "工具条");
        assert_eq!(window.plugin_id, "p");
        assert_eq!(window.view, ViewNode::text("内容"));
    }
}
