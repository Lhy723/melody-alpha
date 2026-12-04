//! PL-19 最后一块：三个新的宿主原生高阶组件槽。
//!
//! - [`code_view`]：`code-view` —— 带行号 / 轻量高亮 / 行选择的只读代码视图，
//!   选中非空时可以「加入对话」；
//! - [`diff_view`]：`diff-view` —— 自己解析的 unified diff，支持 unified 与
//!   side-by-side 两种版式，冲突块可以逐块裁决；
//! - [`terminal`]：`terminal` —— 用 `alacritty_terminal` 的 VT 解析器渲染
//!   旁路进程推流过来的终端字节。
//!
//! # 跨帧状态
//!
//! 三个槽都需要跨帧状态（行选择、滚动位置、终端 `Term`、待发送键盘输入）。
//! 统一放在 [`WidgetRuntime`] 里，由 [`crate::plugins::renderer::PluginViewState`]
//! 持有：
//!
//! - `begin_frame` / `end_frame` 回收本帧没有出现的槽（面板卸载 → `Term` 与
//!   积压字节立刻释放，不留到插件停用）；
//! - 插件停用 / 重载走 `PluginViewState::clear`，整份运行时一起丢掉；
//! - 运行时没有线程、没有定时器：终端输出由页面的推流唤醒驱动，光标闪烁由
//!   页面在「终端有焦点」期间挂一个自终止的 500ms 任务（见 `pages.rs`），
//!   没有焦点时彻底停摆（空闲 0% CPU）。

pub mod code_view;
pub mod diff_view;
pub mod terminal;

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

use gpui_kit::*;

use super::renderer::TokenPalette;
use code_view::CodeSelection;
use terminal::TerminalPane;

/// 三个新槽共用的跨帧运行时句柄（页面缓存 ↔ 渲染器共享）。
pub type WidgetRuntimeHandle = Rc<RefCell<WidgetRuntime>>;

/// 终端槽要回传给旁路进程的一次操作。
///
/// 渲染期间只入队，渲染结束后由页面统一 flush 到
/// [`crate::plugins::pages::PluginCenter::send_terminal_input`] /
/// [`crate::plugins::pages::PluginCenter::resize_terminal`]。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalOutbound {
    /// 键盘输入（UTF-8 字节，可能含控制序列）。
    Input {
        /// 推流给出的 `<plugin_id>:<local>` 面板 id（原样回传，不重新拼接）。
        pane_id: String,
        /// 编码后的字节。
        bytes: Vec<u8>,
    },
    /// 可视区尺寸变化。
    Resize {
        /// 推流给出的面板 id。
        pane_id: String,
        /// 列数。
        cols: u16,
        /// 行数。
        rows: u16,
    },
}

/// `code-view` 的跨帧条目。
#[derive(Debug)]
pub struct CodeEntry {
    /// 当前行选择（`None` = 没有选中）。
    pub selection: Option<CodeSelection>,
    /// 插件上一次声明的 `selected`：声明值变化时重新落位。
    pub declared: Option<(u32, u32)>,
    /// 滚动句柄（窗口化按它的 offset 计算可视区）。
    pub scroll: ScrollHandle,
}

impl Default for CodeEntry {
    fn default() -> Self {
        Self {
            selection: None,
            declared: None,
            scroll: ScrollHandle::new(),
        }
    }
}

/// `terminal` 的跨帧条目。
pub struct TerminalEntry {
    /// 推流给出的面板 id（`<plugin_id>:<local>`，原样保存）。
    pub pane_id: String,
    /// VT 解析器 + 网格。
    pub pane: Rc<RefCell<TerminalPane>>,
    /// 键盘焦点句柄。
    pub focus: FocusHandle,
    /// 只用来量可视区尺寸（不承载滚动）。
    pub measure: ScrollHandle,
    /// 上一次绘制时的窗口坐标（鼠标 → 单元格换算用）。
    pub bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    /// 拖选锚点与光标 `((row, column), (row, column))`。
    pub selection: Option<((usize, usize), (usize, usize))>,
    /// 是否正在拖选。
    pub dragging: bool,
    /// 是否已经为「量可视区尺寸」请求过补帧（只请求一次，避免死循环）。
    pub measure_requested: bool,
}

impl std::fmt::Debug for TerminalEntry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TerminalEntry")
            .field("pane_id", &self.pane_id)
            .field("dragging", &self.dragging)
            .finish_non_exhaustive()
    }
}

/// 三个新槽共用的跨帧运行时。
#[derive(Default)]
pub struct WidgetRuntime {
    code: HashMap<String, CodeEntry>,
    terminals: HashMap<String, TerminalEntry>,
    /// 页面在渲染前从插件中心取走的积压字节，等对应面板消费。
    pending: HashMap<String, Vec<u8>>,
    /// 本帧产生的回传操作。
    outbox: Vec<TerminalOutbound>,
    /// 本帧出现过的槽键（`code:{id}` / `terminal:{id}`）。
    seen: HashSet<String>,
    /// 光标闪烁相位（由页面的自终止任务翻转）。
    blink_on: bool,
}

impl std::fmt::Debug for WidgetRuntime {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WidgetRuntime")
            .field("code", &self.code.len())
            .field("terminals", &self.terminals.len())
            .field("pending", &self.pending.len())
            .field("outbox", &self.outbox.len())
            .finish_non_exhaustive()
    }
}

impl WidgetRuntime {
    /// 空运行时。
    pub fn new() -> Self {
        Self::default()
    }

    /// 释放全部状态（插件停用 / 重载）。
    pub fn clear(&mut self) {
        self.code.clear();
        self.terminals.clear();
        self.pending.clear();
        self.outbox.clear();
        self.seen.clear();
        self.blink_on = false;
    }

    /// 一帧开始：所有槽先视为「本帧未出现」。
    pub fn begin_frame(&mut self) {
        self.seen.clear();
    }

    /// 一帧结束：回收本帧没出现的槽与对应的积压字节。
    pub fn end_frame(&mut self) {
        self.code.retain(|key, _| self.seen.contains(key));
        self.terminals.retain(|key, _| self.seen.contains(key));
        // 面板卸载后它的积压字节没有消费者了，立刻丢掉（最多 256 KiB）。
        let mounted: HashSet<&str> = self
            .terminals
            .values()
            .map(|entry| entry.pane_id.as_str())
            .collect();
        self.pending
            .retain(|pane_id, _| mounted.contains(pane_id.as_str()));
    }

    /// 标记一个槽本帧出现过。
    pub fn mark_seen(&mut self, key: &str) {
        self.seen.insert(key.to_string());
    }

    /// 取（或建）`code-view` 的跨帧条目。
    pub fn code_entry(&mut self, key: &str) -> &mut CodeEntry {
        self.mark_seen(key);
        self.code.entry(key.to_string()).or_default()
    }

    /// 取（或建）`terminal` 的跨帧条目。
    ///
    /// `pane_id` 来自插件 props（推流同一个字符串），宿主不重新拼接。
    pub fn terminal_entry(
        &mut self,
        key: &str,
        pane_id: &str,
        cols: u16,
        rows: u16,
        focus: FocusHandle,
    ) -> &mut TerminalEntry {
        self.mark_seen(key);
        let entry = self.terminals.entry(key.to_string()).or_insert_with(|| {
            // 先按 props 的默认尺寸建，第一帧绘制出可视区后再 resize 到真实尺寸。
            let pane = TerminalPane::new(cols, rows);
            TerminalEntry {
                pane_id: pane_id.to_string(),
                pane: Rc::new(RefCell::new(pane)),
                focus,
                measure: ScrollHandle::new(),
                bounds: Rc::new(RefCell::new(None)),
                selection: None,
                dragging: false,
                measure_requested: false,
            }
        });
        // 同一个槽换面板（插件重建了 pane）时保留 focus 句柄，但把旧内容丢掉。
        if entry.pane_id != pane_id {
            entry.pane_id = pane_id.to_string();
            if let Ok(mut pane) = entry.pane.try_borrow_mut() {
                pane.reset(cols, rows);
            }
            entry.selection = None;
            entry.dragging = false;
        }
        entry
    }

    /// 开始拖选（鼠标按下）。
    pub fn begin_selection(&mut self, key: &str, row: usize, column: usize) {
        if let Some(entry) = self.terminals.get_mut(key) {
            entry.selection = Some(((row, column), (row, column)));
            entry.dragging = true;
        }
    }

    /// 拖选过程中移动光标。
    pub fn extend_selection(&mut self, key: &str, row: usize, column: usize) {
        if let Some(entry) = self.terminals.get_mut(key) {
            if !entry.dragging {
                return;
            }
            let anchor = entry
                .selection
                .map(|(anchor, _)| anchor)
                .unwrap_or((row, column));
            entry.selection = Some((anchor, (row, column)));
        }
    }

    /// 结束拖选（选择保留，直到下一次点击）。
    pub fn end_selection(&mut self, key: &str) {
        if let Some(entry) = self.terminals.get_mut(key) {
            entry.dragging = false;
        }
    }

    /// 是否已经为量尺寸请求过补帧。
    pub fn measure_requested(&self, key: &str) -> bool {
        self.terminals
            .get(key)
            .is_some_and(|entry| entry.measure_requested)
    }

    /// 记录「已请求过补帧」。
    pub fn mark_measure_requested(&mut self, key: &str) {
        if let Some(entry) = self.terminals.get_mut(key) {
            entry.measure_requested = true;
        }
    }

    /// 是否有终端面板持有键盘焦点。
    pub fn any_terminal_focused(&self, window: &Window) -> bool {
        self.terminals
            .values()
            .any(|entry| entry.focus.is_focused(window))
    }

    /// 页面把插件中心积压的终端字节转存进来（渲染前调用）。
    pub fn push_output(&mut self, pane_id: &str, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let buffer = self.pending.entry(pane_id.to_string()).or_default();
        buffer.extend_from_slice(bytes);
    }

    /// 取走某个面板的积压字节。
    pub fn take_pending(&mut self, pane_id: &str) -> Option<Vec<u8>> {
        self.pending.remove(pane_id)
    }

    /// 当前已挂载的面板 id（页面据此只从插件中心取这些面板的字节）。
    pub fn mounted_panes(&self) -> Vec<String> {
        self.terminals
            .values()
            .map(|entry| entry.pane_id.clone())
            .collect()
    }

    /// 渲染期间入队一次回传操作。
    pub fn push_outbound(&mut self, item: TerminalOutbound) {
        // 同一面板的连续输入合并成一条，避免一次按键一个闭包。
        if let TerminalOutbound::Input { pane_id, bytes } = &item {
            if let Some(TerminalOutbound::Input {
                pane_id: last_pane,
                bytes: last_bytes,
            }) = self.outbox.last_mut()
            {
                if last_pane == pane_id {
                    last_bytes.extend_from_slice(bytes);
                    return;
                }
            }
        }
        self.outbox.push(item);
    }

    /// 取走本帧的全部回传操作。
    pub fn take_outbox(&mut self) -> Vec<TerminalOutbound> {
        std::mem::take(&mut self.outbox)
    }

    /// 翻转光标闪烁相位。
    pub fn toggle_blink(&mut self) {
        self.blink_on = !self.blink_on;
    }

    /// 有焦点时是否该画光标：无焦点常亮；开启动效时按相位闪；`reduce_motion`
    /// 时常亮（不闪）。
    pub fn cursor_visible(&self, focused: bool, motion_enabled: bool) -> bool {
        if !focused || !motion_enabled {
            return true;
        }
        self.blink_on
    }
}

/// `code-view` / `diff-view` / `terminal` 三个槽共用的等宽字体。
pub(crate) fn mono_font() -> Font {
    font("monospace")
}

/// 终端 / 代码视图的行高（逻辑像素）。
pub const WIDGET_LINE_HEIGHT: f32 = 18.0;
/// 等宽字符宽度估算值：gpui 没有暴露字形 advance，按 12.5px 字号取经验值。
pub const MONO_CHAR_WIDTH: f32 = 7.5;

/// 中文占位：宿主运行时不可用（测试替身 / 设置页预览）时用。
pub(crate) fn runtime_unavailable(palette: &TokenPalette) -> AnyElement {
    div()
        .text_size(px(12.))
        .text_color(palette.muted)
        .child("宿主运行时不可用，原生组件无法保存交互状态。")
        .into_any_element()
}

/// 浅色高亮：把语义色按透明度铺一层（不引入任何字面色值）。
pub(crate) fn tint(color: Hsla, alpha: f32) -> Hsla {
    color.alpha(alpha)
}

#[cfg(test)]
mod tests {
    use super::{code_view::CodeSelection, TerminalOutbound, WidgetRuntime};

    #[test]
    fn code_entries_are_reclaimed_when_they_disappear() {
        let mut runtime = WidgetRuntime::new();
        runtime.begin_frame();
        runtime.code_entry("code:a").selection = Some(CodeSelection::single(3));
        runtime.end_frame();
        assert_eq!(runtime.code.len(), 1);
        // 下一帧没有再出现 → 帧末回收，选择不残留到新节点。
        runtime.begin_frame();
        runtime.end_frame();
        assert!(runtime.code.is_empty());
    }

    #[test]
    fn pending_bytes_are_dropped_when_the_pane_unmounts() {
        let mut runtime = WidgetRuntime::new();
        runtime.push_output("p:1", b"hello");
        assert_eq!(runtime.take_pending("p:1"), Some(b"hello".to_vec()));
        // 没有对应的终端条目时，帧末把积压字节清掉（最多 256 KiB 不会常驻）。
        runtime.push_output("p:1", b"abc");
        runtime.begin_frame();
        runtime.end_frame();
        assert_eq!(runtime.take_pending("p:1"), None);
    }

    #[test]
    fn outbound_input_is_coalesced_per_pane() {
        let mut runtime = WidgetRuntime::new();
        runtime.push_outbound(TerminalOutbound::Input {
            pane_id: "p:1".to_string(),
            bytes: vec![b'a'],
        });
        runtime.push_outbound(TerminalOutbound::Input {
            pane_id: "p:1".to_string(),
            bytes: vec![b'b'],
        });
        runtime.push_outbound(TerminalOutbound::Input {
            pane_id: "p:2".to_string(),
            bytes: vec![b'c'],
        });
        let outbox = runtime.take_outbox();
        assert_eq!(outbox.len(), 2);
        assert_eq!(
            outbox[0],
            TerminalOutbound::Input {
                pane_id: "p:1".to_string(),
                bytes: vec![b'a', b'b'],
            }
        );
        assert!(runtime.take_outbox().is_empty());
    }

    #[test]
    fn cursor_blinks_only_when_focused_and_motion_is_on() {
        let mut runtime = WidgetRuntime::new();
        // 无焦点 / reduce_motion：常亮。
        assert!(runtime.cursor_visible(false, true));
        assert!(runtime.cursor_visible(true, false));
        // 有焦点且开启动效：跟随闪烁相位。
        assert!(!runtime.cursor_visible(true, true));
        runtime.toggle_blink();
        assert!(runtime.cursor_visible(true, true));
    }
}
