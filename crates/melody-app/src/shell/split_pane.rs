//! 工作台双栏分屏：状态、比例换算与分隔条渲染。
//!
//! 分屏只做两栏（主窗格 + 紧凑次窗格），比例限制在
//! [`SPLIT_RATIO_MIN`]..=[`SPLIT_RATIO_MAX`]，并在容器足够宽时保证两栏都不窄于
//! [`SPLIT_MIN_PANE_WIDTH`]。比例换算都是纯函数；拖拽起点只活在内存里，
//! 开关与比例由壳层在切换 / 松手后写入 [`WorkbenchSettings`]（防抖落盘）。

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::h_flex;
use gpui_kit::*;
use melody_core::config::{
    clamp_split_ratio, WorkbenchSettings, WORKBENCH_SPLIT_RATIO_DEFAULT, WORKBENCH_SPLIT_RATIO_MAX,
    WORKBENCH_SPLIT_RATIO_MIN,
};

/// 默认比例：两栏各占一半。
pub const SPLIT_RATIO_DEFAULT: f32 = WORKBENCH_SPLIT_RATIO_DEFAULT;
/// 主窗格最小占比。
pub const SPLIT_RATIO_MIN: f32 = WORKBENCH_SPLIT_RATIO_MIN;
/// 主窗格最大占比。
pub const SPLIT_RATIO_MAX: f32 = WORKBENCH_SPLIT_RATIO_MAX;
/// 切换分屏的快捷键（macOS `⌘\`，其他平台 `Ctrl+\`）。
pub const SPLIT_TOGGLE_KEYSTROKE: &str = if cfg!(target_os = "macos") {
    "cmd-\\"
} else {
    "ctrl-\\"
};
/// 显示给用户的快捷键文案。
pub const SPLIT_TOGGLE_HINT: &str = if cfg!(target_os = "macos") {
    "⌘\\"
} else {
    "Ctrl+\\"
};
/// 分隔条命中带宽度（逻辑像素）。
pub const SPLIT_DIVIDER_WIDTH: f32 = 6.0;
/// 容器够宽时单栏的最小宽度（逻辑像素）。
pub const SPLIT_MIN_PANE_WIDTH: f32 = 240.0;
/// 比例比较容差：同一像素内的重复移动不触发重绘。
const RATIO_EPSILON: f32 = 1e-4;

/// 分屏开关 / 关闭回调（由壳层注入，主窗格顶栏的分屏按钮与紧凑窗格的关闭按钮触发）。
pub type SplitToggleHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// 分隔条拖拽载荷：让 `on_drag_move::<SplitDividerDragHandle>` 认出分屏拖拽。
#[derive(Clone, Copy, Debug, Default)]
pub struct SplitDividerDragHandle;

impl Render for SplitDividerDragHandle {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size(px(0.))
    }
}

/// 把比例夹到允许范围；非有限值回退到默认比例，绝不让 NaN 进布局。
pub fn clamp_ratio(ratio: f32) -> f32 {
    clamp_split_ratio(ratio)
}

/// 拖拽位移 → 新比例。
///
/// `start_ratio` 是按下时的比例，`delta_x` 是沿水平主轴的位移，`extent` 是分屏
/// 容器已经布局出来的宽度。容器尚未布局（`extent <= 0`）时保持原比例，绝不拿 0
/// 当除数。
pub fn ratio_for_drag(start_ratio: f32, delta_x: f32, extent: f32) -> f32 {
    if !extent.is_finite() || extent <= 0.0 {
        return clamp_ratio(start_ratio);
    }
    clamp_ratio(start_ratio + delta_x / extent)
}

/// 按容器宽度进一步钳制比例：容器够宽时保证两栏都不窄于 [`SPLIT_MIN_PANE_WIDTH`]。
///
/// 容器太窄、两个下限互相冲突时退回 [`SPLIT_RATIO_MIN`]..=[`SPLIT_RATIO_MAX`]，
/// 让 flex 自己分配剩余空间。
pub fn ratio_for_extent(ratio: f32, extent: f32) -> f32 {
    let ratio = clamp_ratio(ratio);
    if !extent.is_finite() || extent <= 0.0 {
        return ratio;
    }
    let min_ratio = (SPLIT_MIN_PANE_WIDTH / extent).max(SPLIT_RATIO_MIN);
    let max_ratio =
        (1.0 - (SPLIT_DIVIDER_WIDTH + SPLIT_MIN_PANE_WIDTH) / extent).min(SPLIT_RATIO_MAX);
    if min_ratio <= max_ratio {
        ratio.clamp(min_ratio, max_ratio)
    } else {
        ratio
    }
}

/// 双栏分屏状态：是否打开、主窗格占比、当前拖拽起点。
#[derive(Clone, Debug, PartialEq)]
pub struct SplitPaneState {
    open: bool,
    ratio: f32,
    /// `(按下时的指针 X, 按下时的比例)`，窗口坐标。
    drag_origin: Option<(f32, f32)>,
    /// 是否已经越过拖拽阈值并收到过 `drag_to`：用于区分「按下后尚未开始拖拽」
    /// 与「拖拽已结束但松手事件丢失」，避免按下后的重绘清掉拖拽起点。
    drag_started: bool,
}

impl Default for SplitPaneState {
    fn default() -> Self {
        Self::new()
    }
}

impl SplitPaneState {
    pub fn new() -> Self {
        Self {
            open: false,
            ratio: SPLIT_RATIO_DEFAULT,
            drag_origin: None,
            drag_started: false,
        }
    }

    /// 从持久化的布局恢复（比例经 [`clamp_ratio`] 钳制，拖拽状态清空）。
    pub fn restore(open: bool, ratio: f32) -> Self {
        Self {
            open,
            ratio: clamp_ratio(ratio),
            drag_origin: None,
            drag_started: false,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn ratio(&self) -> f32 {
        self.ratio
    }

    pub fn is_dragging(&self) -> bool {
        self.drag_origin.is_some()
    }

    /// 拖拽是否已经真正开始（收到过 `drag_to`）。
    pub fn drag_started(&self) -> bool {
        self.drag_started
    }

    pub fn open(&mut self) {
        self.open = true;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.drag_origin = None;
        self.drag_started = false;
    }

    /// 切换开关，返回切换后的状态。
    pub fn toggle(&mut self) -> bool {
        if self.open {
            self.close();
        } else {
            self.open();
        }
        self.open
    }

    /// 分隔条按下：记录拖拽起点。
    pub fn begin_drag(&mut self, pointer_x: f32) {
        self.drag_origin = Some((pointer_x, self.ratio));
        self.drag_started = false;
    }

    /// 分隔条拖拽：按容器宽度换算新比例，返回比例是否真的变了。
    pub fn drag_to(&mut self, pointer_x: f32, extent: f32) -> bool {
        let Some((start_x, start_ratio)) = self.drag_origin else {
            return false;
        };
        self.drag_started = true;
        let next = ratio_for_extent(
            ratio_for_drag(start_ratio, pointer_x - start_x, extent),
            extent,
        );
        if (next - self.ratio).abs() < RATIO_EPSILON {
            return false;
        }
        self.ratio = next;
        true
    }

    pub fn end_drag(&mut self) {
        self.drag_origin = None;
        self.drag_started = false;
    }

    /// 把当前开关与比例写入配置；比例被钳制后再比较，返回是否真的变化。
    pub fn write_to(&self, settings: &mut WorkbenchSettings) -> bool {
        let (open, ratio) = self.persisted();
        let before = settings.split();
        if before == (open, ratio) {
            return false;
        }
        settings.set_split(open, ratio);
        true
    }

    /// 当前需要持久化的 `(开关, 比例)`。
    pub fn persisted(&self) -> (bool, f32) {
        (self.open, clamp_ratio(self.ratio))
    }
}

/// 给布局探针挂上 `debug_selector`（仅测试构建记录边界）。
#[cfg(test)]
fn probe<E: InteractiveElement>(el: E, selector: &'static str) -> E {
    el.debug_selector(move || selector.to_string())
}

#[cfg(not(test))]
fn probe<E>(el: E, _selector: &'static str) -> E {
    el
}

/// 渲染两栏分屏：主窗格按比例占宽，中间是 6px 分隔条，次窗格吃掉剩余宽度。
///
/// 容器上覆盖一层无命中区的透明 canvas，把已布局宽度回填给 `extent`，供拖拽换算
/// 比例；拖拽本身由调用方通过 `on_begin_drag` 与根节点的 `on_drag_move` 处理。
#[allow(clippy::too_many_arguments)]
pub fn render_split_pane(
    primary: AnyElement,
    secondary: AnyElement,
    ratio: f32,
    dragging: bool,
    extent: Rc<Cell<f32>>,
    accent: Hsla,
    border: Hsla,
    on_begin_drag: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let effective = ratio_for_extent(ratio, extent.get());
    let measure_extent = Rc::clone(&extent);
    let measure = div().absolute().top_0().left_0().size_full().child(canvas(
        move |bounds: Bounds<Pixels>, _window, _cx| bounds,
        move |_bounds: Bounds<Pixels>, bounds, window, _cx| {
            let width = f32::from(bounds.size.width);
            if (measure_extent.get() - width).abs() > 0.5 {
                measure_extent.set(width);
                // 测量值变了：请求下一帧重绘，让 ratio_for_extent 的钳制跟上新宽度。
                window.request_animation_frame();
            }
        },
    ));
    let primary_box = probe(
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .min_h_0()
            .h_full()
            .flex_shrink_0()
            .w(relative(effective))
            .child(primary),
        "wb-split-primary",
    );
    let divider = probe(
        div()
            .id("wb-split-divider")
            .w(px(SPLIT_DIVIDER_WIDTH))
            .h_full()
            .flex_shrink_0()
            .cursor_col_resize()
            .bg(if dragging {
                accent.alpha(0.55)
            } else {
                border.alpha(0.35)
            })
            .hover(move |style| style.bg(accent.alpha(0.45)))
            .on_mouse_down(MouseButton::Left, on_begin_drag)
            .on_drag(SplitDividerDragHandle, |_, _, _, cx| {
                cx.new(|_| SplitDividerDragHandle)
            }),
        "wb-split-divider",
    );
    let secondary_box = probe(
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .overflow_hidden()
            .child(secondary),
        "wb-split-secondary",
    );
    probe(
        h_flex()
            .id("wb-split-root")
            .size_full()
            .min_w_0()
            .min_h_0()
            .items_stretch()
            .relative()
            .child(measure)
            .child(primary_box)
            .child(divider)
            .child(secondary_box),
        "wb-split-root",
    )
    .into_any_element()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use gpui_kit::component::ActiveTheme as _;
    use gpui_kit::{
        div, point, px, size, Context, DragMoveEvent, InteractiveElement as _, IntoElement,
        Modifiers, MouseButton, ParentElement as _, Render, Styled as _, TestAppContext, Window,
    };

    use melody_core::config::WorkbenchSettings;

    use super::{
        clamp_ratio, ratio_for_drag, ratio_for_extent, render_split_pane, SplitDividerDragHandle,
        SplitPaneState, SPLIT_DIVIDER_WIDTH, SPLIT_MIN_PANE_WIDTH, SPLIT_RATIO_DEFAULT,
        SPLIT_RATIO_MAX, SPLIT_RATIO_MIN, SPLIT_TOGGLE_KEYSTROKE,
    };
    use crate::shell::ToggleWorkbenchSplit;

    #[test]
    fn toggle_open_close_round_trips() {
        let mut state = SplitPaneState::new();
        assert!(!state.is_open());
        assert_eq!(state.ratio(), SPLIT_RATIO_DEFAULT);
        assert!(state.toggle());
        assert!(state.is_open());
        assert!(!state.toggle());
        assert!(!state.is_open());
        state.open();
        assert!(state.is_open());
        state.close();
        assert!(!state.is_open());
    }

    #[test]
    fn ratio_is_clamped_and_non_finite_falls_back() {
        assert!((clamp_ratio(0.5) - 0.5).abs() < f32::EPSILON);
        assert!((clamp_ratio(-1.0) - SPLIT_RATIO_MIN).abs() < f32::EPSILON);
        assert!((clamp_ratio(2.0) - SPLIT_RATIO_MAX).abs() < f32::EPSILON);
        assert!((clamp_ratio(f32::NAN) - SPLIT_RATIO_DEFAULT).abs() < f32::EPSILON);
        assert!((clamp_ratio(f32::INFINITY) - SPLIT_RATIO_DEFAULT).abs() < f32::EPSILON);
    }

    #[test]
    fn drag_maps_pointer_delta_to_ratio_and_clamps() {
        // 1000px 宽、拖动 100px → +0.1。
        assert!((ratio_for_drag(0.5, 100.0, 1000.0) - 0.6).abs() < 1e-5);
        assert!((ratio_for_drag(0.5, -100.0, 1000.0) - 0.4).abs() < 1e-5);
        // 拖过头夹到边界。
        assert!((ratio_for_drag(0.7, 1000.0, 1000.0) - SPLIT_RATIO_MAX).abs() < 1e-5);
        assert!((ratio_for_drag(0.3, -1000.0, 1000.0) - SPLIT_RATIO_MIN).abs() < 1e-5);
        // 尚未布局时保持原比例，绝不除以 0。
        assert!((ratio_for_drag(0.6, 120.0, 0.0) - 0.6).abs() < 1e-5);
        assert!((ratio_for_drag(0.6, 120.0, f32::NAN) - 0.6).abs() < 1e-5);
    }

    #[test]
    fn extent_clamp_keeps_both_panes_usable() {
        // 1000px 宽：0.25..=0.75 已经保证两栏 >= 240px，比例不变。
        assert!((ratio_for_extent(0.5, 1000.0) - 0.5).abs() < 1e-5);
        // 600px 宽：两栏各至少 240px，比例被夹到 0.4..=0.59。
        let clamped = ratio_for_extent(0.75, 600.0);
        let primary = 600.0 * clamped;
        let secondary = 600.0 * (1.0 - clamped) - SPLIT_DIVIDER_WIDTH;
        assert!(primary >= SPLIT_MIN_PANE_WIDTH - 0.01, "primary {primary}");
        assert!(
            secondary >= SPLIT_MIN_PANE_WIDTH - 0.01,
            "secondary {secondary}"
        );
        // 太窄时退回协议范围，不产生反向区间。
        assert!((ratio_for_extent(0.5, 300.0) - 0.5).abs() < 1e-5);
        // 尚未布局时只做范围钳制。
        assert!((ratio_for_extent(0.9, 0.0) - SPLIT_RATIO_MAX).abs() < 1e-5);
    }

    #[test]
    fn drag_requires_begin_and_uses_its_own_start_point() {
        let mut state = SplitPaneState::new();
        assert!(!state.drag_to(400.0, 1000.0), "未按下时拖拽应被忽略");
        state.begin_drag(200.0);
        assert!(state.is_dragging());
        assert!(!state.drag_started(), "按下后尚未越过拖拽阈值");
        assert!(state.drag_to(300.0, 1000.0));
        assert!(state.drag_started());
        assert!((state.ratio() - 0.6).abs() < 1e-5);
        // 同一像素内的重复移动不触发重绘。
        assert!(!state.drag_to(300.0, 1000.0));
        state.end_drag();
        assert!(!state.is_dragging());
        assert!(!state.drag_started());
        assert!(!state.drag_to(400.0, 1000.0));
    }

    #[test]
    fn drag_origin_survives_until_drag_move_or_end() {
        let mut state = SplitPaneState::new();
        state.open();
        state.begin_drag(100.0);
        // 按下后、越过阈值前的重绘不能清掉起点：drag_started 仍为 false。
        assert!(state.is_dragging());
        assert!(!state.drag_started());
        // 真正开始拖拽后才标记 drag_started，供渲染期兜底清理使用。
        assert!(state.drag_to(150.0, 1000.0));
        assert!(state.drag_started());
        assert!((state.ratio() - 0.55).abs() < 1e-5);
        state.end_drag();
        assert!(!state.is_dragging());
        assert!(!state.drag_started());
    }

    #[test]
    fn restore_clamps_ratio_and_discards_drag_state() {
        let restored = SplitPaneState::restore(true, 0.9);
        assert!(restored.is_open());
        assert!((restored.ratio() - SPLIT_RATIO_MAX).abs() < f32::EPSILON);
        assert!(!restored.is_dragging());
        assert!(!restored.drag_started());

        let broken = SplitPaneState::restore(true, f32::NAN);
        assert!((broken.ratio() - SPLIT_RATIO_DEFAULT).abs() < f32::EPSILON);
        assert_eq!(broken.persisted(), (true, SPLIT_RATIO_DEFAULT));

        let closed = SplitPaneState::restore(false, 0.4);
        assert!(!closed.is_open());
        assert!((closed.ratio() - 0.4).abs() < f32::EPSILON);
    }

    #[test]
    fn drag_end_commits_ratio_to_workbench_settings() {
        let mut state = SplitPaneState::restore(true, 0.5);
        let mut settings = WorkbenchSettings::default();
        assert!(state.write_to(&mut settings), "打开状态应写入配置");
        assert_eq!(settings.split(), (true, 0.5));
        assert!(!state.write_to(&mut settings), "无变化不重复写");

        // 拖动期间只改内存比例，松手（end_drag）后才写回配置。
        state.begin_drag(100.0);
        assert!(state.drag_to(200.0, 1000.0));
        assert!((state.ratio() - 0.6).abs() < 1e-5);
        assert_eq!(settings.split(), (true, 0.5), "拖动中不写配置");
        state.end_drag();
        assert!(state.write_to(&mut settings));
        assert!((settings.split_ratio - 0.6).abs() < 1e-5);
        assert!(settings.split_open);

        // 关闭分屏保留上次比例，只把开关置回 false。
        state.close();
        assert!(state.write_to(&mut settings));
        assert!(!settings.split_open);
        assert!((settings.split_ratio - 0.6).abs() < 1e-5);
    }

    #[test]
    fn toggle_keystroke_is_parseable() {
        let _binding =
            gpui_kit::KeyBinding::new(SPLIT_TOGGLE_KEYSTROKE, ToggleWorkbenchSplit, None);
    }

    #[test]
    fn close_clears_drag_origin() {
        let mut state = SplitPaneState::new();
        state.open();
        state.begin_drag(100.0);
        assert!(state.is_dragging());
        state.close();
        assert!(!state.is_open());
        assert!(!state.is_dragging());
        assert!(!state.drag_started());
    }

    struct SplitHarness {
        ratio: f32,
        extent: Rc<Cell<f32>>,
    }

    impl Render for SplitHarness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let accent = cx.theme().primary;
            let border = cx.theme().border;
            let extent = Rc::clone(&self.extent);
            render_split_pane(
                div().id("test-primary").into_any_element(),
                div().id("test-secondary").into_any_element(),
                self.ratio,
                false,
                extent,
                accent,
                border,
                |_, _, _| {},
            )
        }
    }

    #[gpui_kit::test]
    fn split_pane_renders_two_panes_with_divider_at_ratio(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let extent = Rc::new(Cell::new(0.0));
        let (_harness, cx) = cx.add_window_view(|_window, _cx| SplitHarness {
            ratio: 0.4,
            extent: Rc::clone(&extent),
        });
        cx.simulate_resize(size(px(1000.0), px(600.0)));
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        let root = cx.debug_bounds("wb-split-root").expect("分屏根容器");
        let primary = cx.debug_bounds("wb-split-primary").expect("主窗格");
        let divider = cx.debug_bounds("wb-split-divider").expect("分隔条");
        let secondary = cx.debug_bounds("wb-split-secondary").expect("次窗格");

        assert_eq!(root.size.width, px(1000.0));
        assert_eq!(root.size.height, px(600.0));
        assert!((primary.size.width - px(400.0)).abs() <= px(1.0));
        assert_eq!(divider.size.width, px(SPLIT_DIVIDER_WIDTH));
        assert_eq!(primary.right(), divider.left());
        assert_eq!(divider.right(), secondary.left());
        assert!((secondary.size.width - px(594.0)).abs() <= px(1.0));
        assert_eq!(primary.size.height, px(600.0));
        assert_eq!(secondary.size.height, px(600.0));
        // canvas 回填了容器宽度，拖拽换算有真实基准。
        assert!(
            (extent.get() - 1000.0).abs() <= 1.0,
            "extent {}",
            extent.get()
        );
        // 首次测量宽度变化应请求下一帧重绘，让 ratio_for_extent 的钳制跟上新宽度。
        let scheduled = cx.update(|window, cx| window.simulate_next_frame(cx));
        assert!(scheduled >= 1, "首次测量宽度变化应请求重绘");
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let scheduled_again = cx.update(|window, cx| window.simulate_next_frame(cx));
        assert_eq!(scheduled_again, 0, "宽度未变不应重复请求重绘");
    }

    struct SplitDragHarness {
        state: Rc<RefCell<SplitPaneState>>,
        extent: Rc<Cell<f32>>,
    }

    impl Render for SplitDragHarness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let accent = cx.theme().primary;
            let border = cx.theme().border;
            let (ratio, dragging) = {
                let state = self.state.borrow();
                (state.ratio(), state.is_dragging())
            };
            let begin_state = Rc::clone(&self.state);
            let move_state = Rc::clone(&self.state);
            let move_extent = Rc::clone(&self.extent);
            let up_state = Rc::clone(&self.state);
            let out_state = Rc::clone(&self.state);
            let extent = Rc::clone(&self.extent);
            div()
                .size_full()
                .on_drag_move(
                    move |event: &DragMoveEvent<SplitDividerDragHandle>, window, _cx| {
                        let changed = move_state
                            .borrow_mut()
                            .drag_to(event.event.position.x.as_f32(), move_extent.get());
                        if changed {
                            window.refresh();
                        }
                    },
                )
                .on_mouse_up(MouseButton::Left, move |_, window, _| {
                    up_state.borrow_mut().end_drag();
                    window.refresh();
                })
                .on_mouse_up_out(MouseButton::Left, move |_, window, _| {
                    out_state.borrow_mut().end_drag();
                    window.refresh();
                })
                .child(render_split_pane(
                    div().id("test-primary").into_any_element(),
                    div().id("test-secondary").into_any_element(),
                    ratio,
                    dragging,
                    extent,
                    accent,
                    border,
                    move |event, _window, _cx| {
                        begin_state
                            .borrow_mut()
                            .begin_drag(event.position.x.as_f32());
                    },
                ))
        }
    }

    #[gpui_kit::test]
    fn divider_drag_survives_mouse_down_repaint_and_resizes(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let state = Rc::new(RefCell::new(SplitPaneState::new()));
        state.borrow_mut().open();
        let extent = Rc::new(Cell::new(0.0));
        let (_harness, cx) = cx.add_window_view(|_window, _cx| SplitDragHarness {
            state: Rc::clone(&state),
            extent: Rc::clone(&extent),
        });
        cx.simulate_resize(size(px(1000.0), px(600.0)));
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let divider = cx.debug_bounds("wb-split-divider").expect("分隔条");
        let start = divider.center();
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        // 按下后的重绘：旧实现会在 !has_active_drag() 时清掉拖拽起点。
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(state.borrow().is_dragging(), "按下后重绘不应清掉拖拽起点");
        // 第一次移动越过 2px 阈值启动拖拽，第二次移动触发 on_drag_move。
        cx.simulate_mouse_move(
            start + point(px(10.0), px(0.0)),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.simulate_mouse_move(
            start + point(px(100.0), px(0.0)),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let ratio = state.borrow().ratio();
        assert!(
            (ratio - 0.6).abs() < 0.02,
            "拖拽后比例应约为 0.6，实际 {ratio}"
        );
        let primary = cx.debug_bounds("wb-split-primary").expect("主窗格");
        assert!(
            (primary.size.width - px(600.0)).abs() <= px(2.0),
            "主窗格宽度应跟随比例：{:?}",
            primary
        );
        cx.simulate_mouse_up(
            start + point(px(100.0), px(0.0)),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(!state.borrow().is_dragging(), "松手后应结束拖拽");
    }

    #[gpui_kit::test]
    fn split_pane_clicking_divider_does_not_panic(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let extent = Rc::new(Cell::new(0.0));
        let (_harness, cx) = cx.add_window_view(|_window, _cx| SplitHarness { ratio: 0.5, extent });
        cx.simulate_resize(size(px(800.0), px(500.0)));
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let divider = cx.debug_bounds("wb-split-divider").expect("分隔条");
        cx.simulate_click(divider.center(), Modifiers::default());
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }
}
