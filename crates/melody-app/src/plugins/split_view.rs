//! `ViewNode::Split` 的渲染与拖拽比例状态（PL-19 / UI V3）。
//!
//! 分栏本身在 V2 就已经存在（固定比例、左右两栏）；V3 新增
//! `direction` / `resizable` / `id` 三个带默认值的字段：
//!
//! - `resizable == false` 时渲染路径与 V2 完全一致，不画分隔条、不发事件；
//! - `resizable == true` 时宿主绘制一条可拖拽的分隔条。拖拽过程中只更新**本地**
//!   比例（`window.refresh()` 重绘，不重建视图树、不发事件），松手时回传一次
//!   [`UiEvent::SplitResized`]，插件下一帧以新 `ratio` 为准。
//!
//! 比例状态按 `plugin_id:node_id` 缓存在 [`crate::plugins::renderer::PluginViewState`]
//! 里：插件回写的新比例优先，用户拖出来的比例在插件回声之前不会被旧值覆盖。
//! 拖拽位移用分隔条的相对宽度换算，不触发重排（只改两个子容器的 flex 基准）。
//!
//! 动效：分栏不引入任何动画，因此 `reduce_motion` 下行为完全一致（零调度）。

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;
use melody_plugin_api::{SplitDirection, UiEvent, ViewNode};

use super::renderer::{render_view_at, PluginViewHost, ViewEventHandler, ViewRenderContext};

/// 首侧占比下限（与协议层校验一致）。
pub const MIN_SPLIT_RATIO: f32 = 0.05;
/// 首侧占比上限（与协议层校验一致）。
pub const MAX_SPLIT_RATIO: f32 = 0.95;
/// 分隔条的命中带宽度（逻辑像素）。
pub const SPLIT_HANDLE_THICKNESS: f32 = 6.0;
/// 分栏间距（与 `Spacing::Md` 一致）。
const SPLIT_GAP: f32 = 12.0;
/// 分隔条 + 两侧间距占用的主轴长度。
pub const SPLIT_GUTTER: f32 = SPLIT_HANDLE_THICKNESS + 2.0 * SPLIT_GAP;
/// 第二栏的最小主轴长度（水平 96px / 垂直 72px）。
pub const MIN_SECOND_PANE: f32 = 96.0;
/// 垂直分栏的第二栏最小高度。
pub const MIN_SECOND_PANE_VERTICAL: f32 = 72.0;
/// 比例比较容差。
const RATIO_EPSILON: f32 = 1e-4;

/// 把比例夹到协议允许的 `0.05..=0.95`。
///
/// 非有限值（NaN / ∞）回退到 `0.5`：插件提交的树已经通过校验，这里只是
/// 渲染层的兜底，不允许一个脏值把布局算成 `NaN`。
pub fn clamp_split_ratio(ratio: f32) -> f32 {
    if !ratio.is_finite() {
        return 0.5;
    }
    ratio.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO)
}

/// 拖拽位移 → 新比例。
///
/// `start_ratio` 是按下时的比例，`delta` 是沿主轴（水平分栏用 x、垂直分栏用 y）
/// 的位移，`extent` 是分栏容器在主轴上已经布局出来的长度。容器尚未布局
/// （`extent <= 0`）时保持原比例，绝不拿 0 当除数。
/// 按容器主轴长度钳制比例，保证第二栏不会被挤成 0px。
///
/// `extent <= 0`（尚未布局）时只做协议范围钳制。
pub fn clamp_ratio_for_extent(ratio: f32, extent: f32, horizontal: bool) -> f32 {
    let ratio = clamp_split_ratio(ratio);
    if !extent.is_finite() || extent <= 0.0 {
        return ratio;
    }
    let min_second = if horizontal {
        MIN_SECOND_PANE
    } else {
        MIN_SECOND_PANE_VERTICAL
    };
    let max_ratio = 1.0 - (SPLIT_GUTTER + min_second) / extent;
    ratio.min(max_ratio.max(MIN_SPLIT_RATIO))
}

pub fn drag_ratio(start_ratio: f32, delta: f32, extent: f32) -> f32 {
    if !extent.is_finite() || extent <= 0.0 {
        return clamp_split_ratio(start_ratio);
    }
    clamp_split_ratio(start_ratio + delta / extent)
}

/// 一次进行中的分隔条拖拽。
#[derive(Clone, Debug, PartialEq)]
pub struct SplitDrag {
    /// 缓存键（`plugin_id:split:node_id`）。
    pub key: String,
    /// 按下时的比例。
    pub start_ratio: f32,
    /// 按下时沿主轴的窗口坐标。
    pub start_position: f32,
    /// 当前指针沿主轴的窗口坐标。
    pub current_position: f32,
    /// 是否水平分栏（决定主轴与第二栏最小尺寸）。
    pub horizontal: bool,
}

impl SplitDrag {
    /// 当前指针位置换算出的比例，并按容器主轴长度钳制。
    ///
    /// 渲染、缓存写入与 `SplitResized` 回传都必须走这里，三者严格一致。
    pub fn current_ratio(&self, extent: f32) -> f32 {
        clamp_ratio_for_extent(
            drag_ratio(
                self.start_ratio,
                self.current_position - self.start_position,
                extent,
            ),
            extent,
            self.horizontal,
        )
    }
}

/// 一个分栏节点的缓存状态。
///
/// `ratio` / `extent` 用 `Rc<Cell<_>>` 是为了让鼠标事件闭包（`'static`、拿不到
/// `&mut PluginViewState`）也能读写；拖拽本身是瞬态，不进任何持久化。
#[derive(Debug)]
pub struct SplitRatioEntry {
    /// 插件最近一次声明的比例（用于判断插件是否真的改了口径）。
    declared: f32,
    /// 当前生效比例（用户拖出来的值在这里落地）。
    ratio: Rc<Cell<f32>>,
    /// 分栏容器在主轴上已布局的长度；由覆盖层 canvas 每帧回填。
    extent: Rc<Cell<f32>>,
    /// 本帧是否在视图树里出现过（帧末回收）。
    pub(super) seen: bool,
}

impl SplitRatioEntry {
    /// 新建一个按 `declared` 起始的条目。
    pub(super) fn new(declared: f32) -> Self {
        Self {
            declared,
            ratio: Rc::new(Cell::new(declared)),
            extent: Rc::new(Cell::new(0.)),
            seen: true,
        }
    }

    /// 当前生效比例（单测 / 诊断用）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn ratio(&self) -> f32 {
        self.ratio.get()
    }

    /// 与插件声明值同步：只有插件**真的换了比例**才覆盖本地值，
    /// 避免用户刚拖完、插件还没回声时被旧值弹回去。
    pub(super) fn sync_declared(&mut self, declared: f32) {
        let declared = clamp_split_ratio(declared);
        if (self.declared - declared).abs() > RATIO_EPSILON {
            self.declared = declared;
            self.ratio.set(declared);
        }
    }

    /// 供事件闭包写入比例。
    pub(super) fn ratio_handle(&self) -> Rc<Cell<f32>> {
        Rc::clone(&self.ratio)
    }

    /// 供事件闭包读写主轴长度。
    pub(super) fn extent_handle(&self) -> Rc<Cell<f32>> {
        Rc::clone(&self.extent)
    }
}

/// 渲染一个分栏节点。
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_split(
    id: Option<&str>,
    direction: SplitDirection,
    resizable: bool,
    first: &ViewNode,
    second: &ViewNode,
    ratio: f32,
    fill: bool,
    path: &str,
    ctx: &ViewRenderContext<'_>,
    host: &mut dyn PluginViewHost,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let palette = ctx.palette;
    let declared = clamp_split_ratio(ratio);
    let key = id.map(|id| host.scope_key(&format!("split:{id}")));

    // 取（或建）缓存条目；把需要跨帧的把手克隆出来后立刻结束可变借用，
    // 后面的递归渲染还要继续用 `host`。
    let mut ratio_cell = Rc::new(Cell::new(declared));
    let mut extent_cell = Rc::new(Cell::new(0.));
    let mut drag_slot: Option<Rc<RefCell<Option<SplitDrag>>>> = None;
    if let (Some(key), Some(state)) = (key.as_deref(), host.view_state_mut()) {
        let entry = state.split_entry(key, declared);
        ratio_cell = entry.ratio_handle();
        extent_cell = entry.extent_handle();
        drag_slot = Some(state.split_drag_handle());
    }

    let drag = drag_slot
        .as_ref()
        .and_then(|slot| slot.borrow().clone())
        .filter(|drag| Some(drag.key.as_str()) == key.as_deref());
    let effective = match &drag {
        Some(drag) => drag.current_ratio(extent_cell.get()),
        None => ratio_cell.get(),
    };

    let horizontal = direction == SplitDirection::Horizontal;
    let mut container = if horizontal { h_flex() } else { v_flex() };
    // 分栏间距与 V2 保持一致：旧插件不传 `resizable` 时视觉完全不变。
    container = container
        .w_full()
        // 竖排时高度来自父容器：`min_h_0` 让下栏在可滚动页面里正常收敛，
        // 不会因为内容高度撑开而溢出截断。
        .min_h_0()
        .min_w_0()
        .items_stretch()
        .relative()
        .gap(px(SPLIT_GAP));
    if fill {
        container = container.flex_1().min_h_0().min_w_0();
    }

    // 主轴长度测量：绝对定位的透明 canvas 覆盖整块分栏，paint 时把已布局
    // 的宽度 / 高度回填给缓存。它没有命中区，不会拦鼠标事件。
    let measure_extent = Rc::clone(&extent_cell);
    let measure = div().absolute().top_0().left_0().size_full().child(canvas(
        move |bounds: Bounds<Pixels>, _window, _cx| bounds,
        move |_bounds: Bounds<Pixels>, bounds, _window, _cx| {
            let size = if horizontal {
                f32::from(bounds.size.width)
            } else {
                f32::from(bounds.size.height)
            };
            if (measure_extent.get() - size).abs() > 0.5 {
                measure_extent.set(size);
            }
        },
    ));

    let pointer_axis = move |position: Point<Pixels>| {
        if horizontal {
            f32::from(position.x)
        } else {
            f32::from(position.y)
        }
    };

    // 渲染与缓存/事件共用同一个按 extent 的钳制；extent 未布局时只做协议范围钳制。
    let effective = clamp_ratio_for_extent(effective, extent_cell.get(), horizontal);
    let drag_enabled = resizable && id.is_some();
    let handle = if drag_enabled {
        let event_id = id.unwrap_or_default().to_string();
        let handle_key = key.clone().unwrap_or_default();
        let begin_drag = drag_slot.clone();
        let begin_ratio = Rc::clone(&ratio_cell);
        let finish_event = ctx.on_event.clone();
        let finish_id = event_id.clone();
        let finish_key = key.clone();
        let finish_extent = Rc::clone(&extent_cell);
        let finish_ratio = Rc::clone(&ratio_cell);
        let finish_drag = drag_slot.clone();
        // 松手可能在控件外（`on_mouse_up_out`），第二个闭包需要自己的一份捕获。
        let cancel_event = ctx.on_event.clone();
        let cancel_id = event_id.clone();
        let cancel_key = key.clone();
        let cancel_extent = Rc::clone(&extent_cell);
        let cancel_ratio = Rc::clone(&ratio_cell);
        let cancel_drag = drag_slot.clone();

        let move_drag = drag_slot.clone();
        let move_key = key.clone();
        let move_axis = pointer_axis;
        container = container
            .on_mouse_move(move |event, window, _cx| {
                let Some(slot) = move_drag.as_ref() else {
                    return;
                };
                let mut slot_value = slot.borrow_mut();
                let Some(drag) = slot_value.as_mut() else {
                    return;
                };
                if Some(drag.key.as_str()) != move_key.as_deref() {
                    return;
                }
                let current = move_axis(event.position);
                if (current - drag.current_position).abs() > 0.01 {
                    drag.current_position = current;
                    drop(slot_value);
                    window.refresh();
                }
            })
            .on_mouse_up(MouseButton::Left, move |_, window, cx| {
                finish_split_drag(
                    finish_drag.as_ref(),
                    finish_key.as_deref(),
                    &finish_extent,
                    &finish_ratio,
                    &finish_id,
                    &finish_event,
                    window,
                    cx,
                );
            })
            .on_mouse_up_out(MouseButton::Left, move |_, window, cx| {
                finish_split_drag(
                    cancel_drag.as_ref(),
                    cancel_key.as_deref(),
                    &cancel_extent,
                    &cancel_ratio,
                    &cancel_id,
                    &cancel_event,
                    window,
                    cx,
                );
            });

        let mut handle = div()
            .id(SharedString::from(format!(
                "plugin-split-handle-{event_id}"
            )))
            .flex_shrink_0()
            .cursor(if horizontal {
                CursorStyle::ResizeColumn
            } else {
                CursorStyle::ResizeRow
            })
            .bg(if drag.is_some() {
                palette.primary.alpha(0.55)
            } else {
                palette.border.alpha(0.55)
            })
            .hover(move |style| style.bg(palette.foreground.alpha(0.18)))
            .on_mouse_down(MouseButton::Left, move |event, window, _cx| {
                if let Some(slot) = begin_drag.as_ref() {
                    let position = pointer_axis(event.position);
                    *slot.borrow_mut() = Some(SplitDrag {
                        key: handle_key.clone(),
                        start_ratio: begin_ratio.get(),
                        start_position: position,
                        current_position: position,
                        horizontal,
                    });
                    window.refresh();
                }
            });
        handle = if horizontal {
            handle.w(px(SPLIT_HANDLE_THICKNESS)).h_full()
        } else {
            handle.w_full().h(px(SPLIT_HANDLE_THICKNESS))
        };
        Some(handle)
    } else {
        None
    };

    let first_element = render_view_at(
        first,
        &super::renderer::child_path(path, 0),
        ctx,
        host,
        window,
        cx,
    );
    let second_element = render_view_at(
        second,
        &super::renderer::child_path(path, 1),
        ctx,
        host,
        window,
        cx,
    );
    // 子容器必须是 flex 列：`block` 包装会截断内部的 flex 高度链，
    // 让 `fill` 的孙节点只能撑到内容高度。
    let mut first_box = div()
        .flex()
        .flex_col()
        .min_w_0()
        .min_h_0()
        .flex_shrink_0()
        .child(first_element);
    let second_box = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .overflow_hidden()
        .child(second_element);
    if horizontal {
        first_box = first_box.w(relative(effective)).min_h_0();
    } else {
        first_box = first_box.h(relative(effective)).min_w_0();
    }

    container = container.child(measure).child(first_box);
    if let Some(handle) = handle {
        container = container.child(handle);
    }
    container.child(second_box).into_any_element()
}

/// 结束拖拽：写回比例并回传一次 `SplitResized`。
#[allow(clippy::too_many_arguments)]
fn finish_split_drag(
    slot: Option<&Rc<RefCell<Option<SplitDrag>>>>,
    key: Option<&str>,
    extent: &Rc<Cell<f32>>,
    ratio: &Rc<Cell<f32>>,
    id: &str,
    on_event: &ViewEventHandler,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(slot) = slot else {
        return;
    };
    let Some(drag) = slot.borrow_mut().take() else {
        return;
    };
    if Some(drag.key.as_str()) != key {
        return;
    }
    // `current_ratio` 已经按真实 extent 钳制：缓存写回与事件回传不会出现
    // 「画面停在 0.84、插件收到 0.95」的不一致。
    let final_ratio = drag.current_ratio(extent.get());
    ratio.set(final_ratio);
    on_event(
        UiEvent::SplitResized {
            id: id.to_string(),
            ratio: final_ratio,
        },
        window,
        cx,
    );
    window.refresh();
}

#[cfg(test)]
mod tests {
    // 显式导入被测项：父模块的 `use gpui_kit::*` 会把 gpui 的 `test` 过程宏
    // 带进来，`use super::*` 再导出会让 `#[test]` 解析到那个宏上。
    use super::{
        clamp_ratio_for_extent, clamp_split_ratio, drag_ratio, SplitDrag, SplitRatioEntry,
        MAX_SPLIT_RATIO, MIN_SECOND_PANE, MIN_SPLIT_RATIO, SPLIT_GUTTER,
    };

    #[test]
    fn ratios_are_clamped_to_the_protocol_range() {
        assert!((clamp_split_ratio(0.5) - 0.5).abs() < f32::EPSILON);
        assert!((clamp_split_ratio(-1.0) - MIN_SPLIT_RATIO).abs() < f32::EPSILON);
        assert!((clamp_split_ratio(2.0) - MAX_SPLIT_RATIO).abs() < f32::EPSILON);
        // 非法浮点回退到居中，不允许 NaN 进布局。
        assert!((clamp_split_ratio(f32::NAN) - 0.5).abs() < f32::EPSILON);
        assert!((clamp_split_ratio(f32::INFINITY) - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn drag_ratio_maps_pixels_to_ratio_and_stays_in_range() {
        // 400px 宽、拖动 40px → +0.1。
        assert!((drag_ratio(0.5, 40.0, 400.0) - 0.6).abs() < 1e-5);
        assert!((drag_ratio(0.5, -40.0, 400.0) - 0.4).abs() < 1e-5);
        // 拖过头夹到边界。
        assert!((drag_ratio(0.9, 400.0, 400.0) - MAX_SPLIT_RATIO).abs() < 1e-5);
        assert!((drag_ratio(0.1, -400.0, 400.0) - MIN_SPLIT_RATIO).abs() < 1e-5);
    }

    #[test]
    fn extreme_ratios_leave_the_second_pane_usable() {
        let extent = 800.0;
        let clamped = clamp_ratio_for_extent(0.95, extent, true);
        let second = extent * (1.0 - clamped) - SPLIT_GUTTER;
        assert!(second >= MIN_SECOND_PANE - 0.01, "second pane {second}");
        // 尚未布局时保持协议范围。
        assert!((clamp_ratio_for_extent(0.9, 0.0, true) - 0.9).abs() < 1e-5);
    }

    #[test]
    fn drag_ratio_never_divides_by_zero() {
        assert!((drag_ratio(0.5, 120.0, 0.0) - 0.5).abs() < 1e-5);
        assert!((drag_ratio(0.7, 120.0, f32::NAN) - 0.7).abs() < 1e-5);
    }

    #[test]
    fn split_drag_uses_its_own_start_point() {
        let drag = SplitDrag {
            key: "melody.notes:split:main".to_string(),
            start_ratio: 0.4,
            start_position: 200.0,
            current_position: 260.0,
            horizontal: true,
        };
        assert!((drag.current_ratio(600.0) - 0.5).abs() < 1e-5);
    }

    #[test]
    fn drag_ratio_matches_render_extent_clamp_for_cache_and_event() {
        // 800px 宽、水平分栏：第二栏 96 + gutter 30 封顶，0.95 必须收敛到
        // 同一个可布局比例；渲染、缓存和事件都复用 `current_ratio`。
        let horizontal = SplitDrag {
            key: "melody.notes:split:main".to_string(),
            start_ratio: 0.5,
            start_position: 0.0,
            current_position: 10_000.0,
            horizontal: true,
        };
        let expected = clamp_ratio_for_extent(MAX_SPLIT_RATIO, 800.0, true);
        assert!((horizontal.current_ratio(800.0) - expected).abs() < 1e-6);
        assert!(horizontal.current_ratio(800.0) < MAX_SPLIT_RATIO);

        // 垂直分栏同理，使用 72px 的第二栏下限。
        let vertical = SplitDrag {
            horizontal: false,
            ..horizontal
        };
        assert!(
            (vertical.current_ratio(800.0) - clamp_ratio_for_extent(MAX_SPLIT_RATIO, 800.0, false))
                .abs()
                < 1e-6
        );
    }

    #[test]
    fn cached_ratio_only_follows_a_changed_declared_value() {
        let mut entry = SplitRatioEntry::new(0.5);
        entry.ratio.set(0.72);
        // 插件还拿着旧值回声：不能把用户刚拖出来的比例弹回去。
        entry.sync_declared(0.5);
        assert!((entry.ratio() - 0.72).abs() < 1e-5);
        // 插件真的换了口径：跟随。
        entry.sync_declared(0.3);
        assert!((entry.ratio() - 0.3).abs() < 1e-5);
    }
}
