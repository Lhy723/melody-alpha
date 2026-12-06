//! `ViewNode::VirtualList` 的窗口化渲染（PL-19 / UI V3）。
//!
//! 协议要求插件提交**完整**的 `children`（最多 2000 条），宿主只对「可视区 +
//! 上下缓冲」建元素。这里的实现是「简单窗口化」：
//!
//! - 按固定行高 [`VIRTUAL_ROW_HEIGHT`] 估算首条可见行与可见条数；
//! - 窗口 = `[first - overscan, first + visible + overscan)`，上下用等高空白
//!   占位撑住滚动条，未进入窗口的子节点**不参与布局与绘制**；
//! - 行高只是估算：每个窗口内子节点用 `min_h(row_height)`，内容更高时不会
//!   被裁掉，代价是估算漂移（贴底与滚动位置仍由真实滚动句柄纠偏）；
//! - `stick_to_bottom`：仅当当前视口已经在底部时才自动贴底；用户上滚阅读历史
//!   时绝不把他弹回最新。滚回底部后自动恢复贴底。
//!
//! 滚动句柄按 `plugin_id:node_id` 缓存在
//! [`crate::plugins::renderer::PluginViewState`] 里，视图树里消失的条目在帧末
//! 回收。没有定时器、没有轮询：滚动只由用户输入驱动。

use std::{collections::HashMap, ops::Range};

use gpui_kit::component::v_flex;
use gpui_kit::*;
use melody_plugin_api::ViewNode;

use super::renderer::{child_path, render_view_at, PluginViewHost, ViewRenderContext};

/// 固定行高估算值（逻辑像素）。
pub const VIRTUAL_ROW_HEIGHT: f32 = 56.0;
/// 可视窗口上下各多渲染几条，避免快速滚动时露白。
pub const VIRTUAL_OVERSCAN: usize = 6;
/// 视口高度尚未测量出来时的兜底值（首帧）。
pub const VIRTUAL_FALLBACK_VIEWPORT: f32 = 480.0;
/// 虚拟列表自身的最大高度：没有上限的话容器会被内容撑开，窗口化就失去意义。
pub const VIRTUAL_MAX_HEIGHT: Pixels = px(480.0);

/// 一条虚拟列表的滚动句柄缓存。
#[derive(Debug)]
pub struct VirtualScrollEntry {
    /// GPUI 的滚动句柄（`Rc` 内部状态，克隆共享）。
    pub handle: ScrollHandle,
    /// 本帧是否在视图树里出现过（帧末回收）。
    pub(super) seen: bool,
}

impl VirtualScrollEntry {
    fn new() -> Self {
        Self {
            handle: ScrollHandle::new(),
            seen: true,
        }
    }
}

/// 计算需要挂载的子节点区间 `[start, end)`。
///
/// `offset_y` 是 [`gpui::ScrollHandle::offset`] 的 y（向下滚动为负），
/// `viewport_height` 是滚动容器已布局的高度。所有输入都会做有限性兜底，
/// 不允许 `NaN` / 负数把区间算成越界。
pub fn visible_range(
    child_count: usize,
    row_height: f32,
    viewport_height: f32,
    offset_y: f32,
    overscan: usize,
) -> Range<usize> {
    if child_count == 0 || !row_height.is_finite() || row_height <= 0.0 {
        return 0..0;
    }
    let viewport = if viewport_height.is_finite() && viewport_height > 0.0 {
        viewport_height
    } else {
        VIRTUAL_FALLBACK_VIEWPORT
    };
    let scrolled = if offset_y.is_finite() {
        (-offset_y).max(0.0)
    } else {
        0.0
    };
    let first = (scrolled / row_height).floor() as usize;
    let visible = (viewport / row_height).ceil().max(1.0) as usize;
    let start = first.saturating_sub(overscan).min(child_count);
    let end = first
        .saturating_add(visible)
        .saturating_add(overscan)
        .min(child_count)
        .max(start);
    start..end
}

/// 视口是否已经贴底（允许 1px 的布局舍入误差）。
///
/// `offset_y` 为负值（向下滚），`max_offset_y` 为最大可滚动距离。
pub fn is_at_bottom(offset_y: f32, max_offset_y: f32) -> bool {
    if !offset_y.is_finite() || !max_offset_y.is_finite() {
        return false;
    }
    if max_offset_y <= 0.0 {
        return true;
    }
    (-offset_y) >= max_offset_y - 1.0
}

/// 渲染一个虚拟列表。
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_virtual_list(
    id: &str,
    stick_to_bottom: bool,
    max_height: Option<f32>,
    fill: bool,
    children: &[ViewNode],
    path: &str,
    ctx: &ViewRenderContext<'_>,
    host: &mut dyn PluginViewHost,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let key = host.scope_key(&format!("virtual:{id}"));
    let handle = match host.view_state_mut() {
        Some(state) => state.virtual_scroll(&key),
        None => ScrollHandle::new(),
    };

    let viewport = f32::from(handle.bounds().size.height);
    let offset_y = f32::from(handle.offset().y);
    let max_offset_y = f32::from(handle.max_offset().y);
    let range = visible_range(
        children.len(),
        VIRTUAL_ROW_HEIGHT,
        viewport,
        offset_y,
        VIRTUAL_OVERSCAN,
    );

    // 贴底判定必须在渲染子节点之前读：本帧新内容还没进布局，偏移量是上一帧的。
    if stick_to_bottom && is_at_bottom(offset_y, max_offset_y) {
        handle.scroll_to_bottom();
    }

    let mut content = v_flex().w_full();
    let top_spacer = range.start as f32 * VIRTUAL_ROW_HEIGHT;
    if top_spacer > 0.0 {
        content = content.child(div().w_full().h(px(top_spacer)));
    }
    for index in range.clone() {
        if let Some(child) = children.get(index) {
            let rendered = render_view_at(child, &child_path(path, index), ctx, host, window, cx);
            content = content.child(div().w_full().min_h(px(VIRTUAL_ROW_HEIGHT)).child(rendered));
        }
    }
    let bottom_spacer = children.len().saturating_sub(range.end) as f32 * VIRTUAL_ROW_HEIGHT;
    if bottom_spacer > 0.0 {
        content = content.child(div().w_full().h(px(bottom_spacer)));
    }

    let mut list = div()
        .id(SharedString::from(format!("plugin-virtual-{id}")))
        .w_full();
    if fill {
        // 填满父容器：去掉 480px 硬上限，交给 flex 链决定视口高度。
        list = list.flex_1().min_h_0().min_w_0();
    } else {
        list = list.max_h(virtual_list_max_height(max_height));
    }
    list.overflow_y_scroll()
        .track_scroll(&handle)
        .child(content)
        .into_any_element()
}

/// 非 `fill` 列表的最大高度：插件显式声明时原样采用（协议层已校验正数且
/// 不超过 `MAX_LAYOUT_DIMENSION`），未声明时才回退到 480px。
fn virtual_list_max_height(max_height: Option<f32>) -> Pixels {
    max_height.map(px).unwrap_or(VIRTUAL_MAX_HEIGHT)
}

/// 虚拟列表滚动缓存表（挂在 [`crate::plugins::renderer::PluginViewState`] 上）。
#[derive(Debug, Default)]
pub struct VirtualScrollCache {
    entries: HashMap<String, VirtualScrollEntry>,
}

impl VirtualScrollCache {
    /// 取（或建）某个节点的滚动句柄。
    pub fn handle(&mut self, key: &str) -> ScrollHandle {
        let entry = self
            .entries
            .entry(key.to_string())
            .or_insert_with(VirtualScrollEntry::new);
        entry.seen = true;
        entry.handle.clone()
    }

    /// 帧开始：全部标记为未出现。
    pub fn begin_frame(&mut self) {
        for entry in self.entries.values_mut() {
            entry.seen = false;
        }
    }

    /// 帧末回收本帧未出现的句柄。
    pub fn end_frame(&mut self) {
        self.entries.retain(|_, entry| entry.seen);
    }

    /// 清空全部句柄（插件停用 / 重载）。
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// 已缓存的句柄数（单测 / 诊断用）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    // 显式导入被测项：父模块的 `use gpui_kit::*` 会把 gpui 的 `test` 过程宏
    // 带进来，`use super::*` 再导出会让 `#[test]` 解析到那个宏上。
    use super::{
        is_at_bottom, virtual_list_max_height, visible_range, VirtualScrollCache,
        VIRTUAL_MAX_HEIGHT,
    };
    use gpui_kit::px;

    #[test]
    fn declared_max_height_is_not_silently_clamped() {
        assert_eq!(virtual_list_max_height(Some(900.0)), px(900.0));
        assert_eq!(virtual_list_max_height(Some(240.0)), px(240.0));
        assert_eq!(virtual_list_max_height(None), VIRTUAL_MAX_HEIGHT);
    }

    #[test]
    fn first_frame_without_measurement_renders_a_bounded_window() {
        let range = visible_range(2000, 50.0, 0.0, 0.0, 2);
        assert_eq!(range.start, 0);
        // 兜底视口 480 / 50 = 10 行 + overscan。
        assert_eq!(range.end, 12);
    }

    #[test]
    fn scrolling_moves_the_window_and_keeps_overscan() {
        let range = visible_range(1000, 50.0, 400.0, -500.0, 2);
        // 已经滚过 10 行；视口 400px / 50px = 8 行 + 上下各 2 行缓冲。
        assert_eq!(range, 8..20);
        // 滚到末尾时窗口被夹在子节点数量内。
        let tail = visible_range(30, 50.0, 400.0, -1400.0, 2);
        assert_eq!(tail.end, 30);
        assert!(tail.start < tail.end);
    }

    #[test]
    fn window_never_exceeds_the_child_count() {
        let range = visible_range(3, 50.0, 400.0, 0.0, 10);
        assert_eq!(range, 0..3);
        assert_eq!(visible_range(0, 50.0, 400.0, 0.0, 10), 0..0);
        // 非法行高直接空窗口，绝不除零。
        assert_eq!(visible_range(10, 0.0, 400.0, 0.0, 2), 0..0);
        assert_eq!(visible_range(10, f32::NAN, 400.0, 0.0, 2), 0..0);
    }

    #[test]
    fn invalid_offsets_fall_back_to_the_top() {
        let range = visible_range(100, 50.0, 400.0, f32::NAN, 0);
        assert_eq!(range, 0..8);
        let negative = visible_range(100, 50.0, 400.0, 100.0, 0);
        assert_eq!(negative, 0..8);
    }

    #[test]
    fn bottom_detection_tolerates_layout_rounding() {
        assert!(is_at_bottom(0.0, 0.0));
        assert!(is_at_bottom(-500.0, 500.0));
        assert!(is_at_bottom(-499.4, 500.0));
        assert!(!is_at_bottom(-300.0, 500.0));
        assert!(!is_at_bottom(f32::NAN, 500.0));
        assert!(!is_at_bottom(0.0, f32::NAN));
    }

    #[test]
    fn scroll_cache_rekeys_by_node_and_drops_stale_entries() {
        let mut cache = VirtualScrollCache::default();
        cache.begin_frame();
        let _first = cache.handle("melody.notes:virtual:log");
        cache.begin_frame();
        let _again = cache.handle("melody.notes:virtual:log");
        assert_eq!(cache.len(), 1, "同一节点必须复用同一条缓存");
        cache.handle("melody.notes:virtual:second");
        assert_eq!(cache.len(), 2);
        // 下一帧两个节点都没出现：帧末回收。
        cache.begin_frame();
        cache.end_frame();
        assert_eq!(cache.len(), 0);
    }
}
