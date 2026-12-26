//! 「布局与标签页」设置页。
//!
//! 早期 Wave 2 的「资料空间列表 / 网格视图」与「工作台 Dock 锁定 / 重置布局」
//! 已随演示页一起移除；当前只剩真实生效的「默认侧栏宽度」滑块：
//! 拖动即实时改变左栏宽度，并交给 `AppState` 防抖落盘。折叠状态仍由
//! `⌘B` / 侧栏顶栏按钮控制，不在本页重复设置。

use gpui_kit::component::{
    h_flex,
    slider::{Slider, SliderEvent, SliderState, SliderValue},
    v_flex, ActiveTheme as _,
};
use gpui_kit::*;
use melody_core::{SIDEBAR_WIDTH_MAX, SIDEBAR_WIDTH_MIN};

use crate::app_state::AppState;
use crate::settings::{
    setting_row, settings_group, SidebarWidthHandler, SETTINGS_HINT_FONT_SIZE,
    SETTINGS_HINT_LINE_HEIGHT,
};

/// 布局与标签页设置页。
pub struct LayoutPage {
    app_state: Entity<AppState>,
    sidebar_width: Entity<SliderState>,
    set_sidebar_width: SidebarWidthHandler,
    _subscriptions: Vec<Subscription>,
}

impl LayoutPage {
    /// 构造布局页。
    pub fn new(
        app_state: Entity<AppState>,
        set_sidebar_width: SidebarWidthHandler,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let width = app_state.read(cx).sidebar_width();
        let sidebar_width = cx.new(|_| {
            SliderState::new()
                .min(SIDEBAR_WIDTH_MIN)
                .max(SIDEBAR_WIDTH_MAX)
                .step(1.)
                .default_value(width)
        });

        let subscriptions = vec![
            cx.observe_in(&app_state, window, |this, state, window, cx| {
                // 侧栏被直接拖动时，滑块要跟着走。
                let width = state.read(cx).sidebar_width();
                this.sync_width_slider(width, window, cx);
                cx.notify();
            }),
            cx.subscribe_in(
                &sidebar_width,
                window,
                |this, _, event: &SliderEvent, window, cx| {
                    if matches!(event, SliderEvent::Change(_) | SliderEvent::Release(_)) {
                        this.on_width_changed(window, cx);
                    }
                },
            ),
        ];

        Self {
            app_state,
            sidebar_width,
            set_sidebar_width,
            _subscriptions: subscriptions,
        }
    }

    /// 让滑块跟上外部宽度变化（拖动分割条）。
    fn sync_width_slider(&self, width: f32, window: &mut Window, cx: &mut Context<Self>) {
        let current = match self.sidebar_width.read(cx).value() {
            SliderValue::Single(value) => value,
            SliderValue::Range(start, _) => start,
        };
        if (current - width).abs() < 0.5 {
            return;
        }
        self.sidebar_width.update(cx, |slider, cx| {
            slider.set_value(width, window, cx);
        });
    }

    /// 滑块变化：实时同步侧栏宽度，并把宽度写回 `AppState`（内部防抖落盘）。
    fn on_width_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let width = match self.sidebar_width.read(cx).value() {
            SliderValue::Single(value) => value,
            SliderValue::Range(start, _) => start,
        };
        // 先让壳层把侧栏拉到新宽度（拖动过程不插值，滑块与侧栏必须同步）；
        // 随后写 `AppState`（防抖落盘 + notify）。
        (self.set_sidebar_width)(width, window, cx);
        self.app_state
            .update(cx, |state, cx| state.set_sidebar_width(width, cx));
    }

    /// 侧栏宽度滑块 + 数值。
    fn render_width_slider(&self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;

        h_flex()
            .w(px(260.))
            .items_center()
            .gap(px(10.))
            .child(Slider::new(&self.sidebar_width).flex_1())
            .child(
                div()
                    .w(px(56.))
                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                    .text_color(muted)
                    .child(format!("{} px", width.round() as i32)),
            )
            .into_any_element()
    }
}

impl Render for LayoutPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = self.app_state.read(cx).sidebar_width();
        let width_slider = self.render_width_slider(width, cx);

        v_flex()
            .id("layout-page")
            .w_full()
            .gap(px(16.))
            .child(settings_group(
                "侧边栏",
                Some("拖动下方滑块或侧栏分割条都会同步这一数值"),
                vec![setting_row(
                    "侧栏宽度",
                    "180–380 px；折叠状态由 ⌘B 或侧栏顶栏按钮控制",
                    width_slider,
                    cx,
                )],
                cx,
            ))
    }
}
