//! 「布局与标签页」设置页。
//!
//! 五项设置都直接写回 `AppState.layout`（Dock 相关的写入由 `ShellView` 转发）：
//!
//! - 默认视图模式（列表 / 网格）——主页立即按新模式渲染；
//! - 默认侧栏宽度滑块——实时改变左栏宽度并防抖落盘；
//! - 启动时是否恢复上次 Dock 分屏布局；
//! - 锁定布局——立即禁用 Dock 拖拽重排；
//! - 一键「重置工作区布局」——恢复默认 Dock 布局并清空保存的快照。

use gpui_kit::component::{
    button::Button,
    h_flex,
    slider::{Slider, SliderEvent, SliderState, SliderValue},
    switch::Switch,
    tab::{Tab, TabBar},
    v_flex, ActiveTheme as _, Icon, IconName, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::{ContentViewMode, SIDEBAR_WIDTH_MAX, SIDEBAR_WIDTH_MIN};

use crate::app_state::AppState;
use crate::settings::{
    hint_line, setting_row, settings_group, LayoutLockHandler, SidebarWidthHandler,
    WorkspaceLayoutResetHandler,
};

/// 视图模式下拉 / 标签的中文标签。
const VIEW_MODES: [(ContentViewMode, &str); 2] = [
    (ContentViewMode::List, "列表视图"),
    (ContentViewMode::Grid, "网格视图"),
];

/// 布局与标签页设置页。
pub struct LayoutPage {
    app_state: Entity<AppState>,
    sidebar_width: Entity<SliderState>,
    reset_workspace_layout: WorkspaceLayoutResetHandler,
    lock_layout: LayoutLockHandler,
    set_sidebar_width: SidebarWidthHandler,
    notice: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl LayoutPage {
    /// 构造布局页。
    pub fn new(
        app_state: Entity<AppState>,
        reset_workspace_layout: WorkspaceLayoutResetHandler,
        lock_layout: LayoutLockHandler,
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
            reset_workspace_layout,
            lock_layout,
            set_sidebar_width,
            notice: None,
            _subscriptions: subscriptions,
        }
    }

    /// 让滑块跟上外部宽度变化（拖动分割条、重置布局）。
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

    /// 滑块变化：实时同步分割面板尺寸，并把宽度写回 `AppState`（内部防抖落盘）。
    fn on_width_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let width = match self.sidebar_width.read(cx).value() {
            SliderValue::Single(value) => value,
            SliderValue::Range(start, _) => start,
        };
        // 先让 `ResizableState` 立即采用新宽度，侧栏才会跟着滑块实时变宽/变窄；
        // 随后写 `AppState`（防抖落盘 + notify）。
        (self.set_sidebar_width)(width, window, cx);
        self.app_state
            .update(cx, |state, cx| state.set_sidebar_width(width, cx));
    }

    /// 默认视图模式。
    fn set_view_mode(&mut self, mode: ContentViewMode, cx: &mut Context<Self>) {
        self.app_state
            .update(cx, |state, cx| state.set_view_mode(mode, cx));
    }

    /// 启动时是否恢复上次的 Dock 布局。
    fn set_restore_dock_layout(&mut self, restore: bool, cx: &mut Context<Self>) {
        self.app_state
            .update(cx, |state, cx| state.set_restore_dock_layout(restore, cx));
    }

    /// 锁定 / 解锁布局。
    ///
    /// 只调 `DockWorkspace::set_layout_locked`：它同时负责写 `AppState` 并锁定 /
    /// 解锁 `DockArea`。这里再写一次会让它的「状态未变化就提前返回」短路，
    /// 导致 DockArea 永远锁不上。
    fn set_layout_locked(&mut self, locked: bool, window: &mut Window, cx: &mut Context<Self>) {
        (self.lock_layout)(locked, window, cx);
    }

    /// 重置工作区布局。
    fn reset_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        (self.reset_workspace_layout)(window, cx);
        self.notice = Some(SharedString::from("已重置工作区布局"));
        cx.notify();
    }

    /// 视图模式切换（胶囊标签）。
    fn render_view_mode_tabs(&self, mode: ContentViewMode, cx: &mut Context<Self>) -> AnyElement {
        let selected = VIEW_MODES
            .iter()
            .position(|(candidate, _)| *candidate == mode)
            .unwrap_or(0);

        TabBar::new("layout-view-mode-tabs")
            .pill()
            .small()
            .selected_index(selected)
            .children(VIEW_MODES.iter().map(|(_, label)| Tab::new().label(*label)))
            .on_click(cx.listener(|this, index: &usize, _, cx| {
                let mode = VIEW_MODES
                    .get(*index)
                    .map(|(mode, _)| *mode)
                    .unwrap_or_default();
                this.set_view_mode(mode, cx);
            }))
            .into_any_element()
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
                    .text_xs()
                    .text_color(muted)
                    .child(format!("{} px", width.round() as i32)),
            )
            .into_any_element()
    }

    /// 「重置工作区布局」按钮。
    fn render_reset_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let page = cx.entity().downgrade();
        Button::new("layout-reset-workspace")
            .outline()
            .small()
            .label("重置工作区布局")
            .icon(Icon::new(IconName::LayoutDashboard).size_4())
            .tooltip("恢复两栏主区 + 底部标签组的默认 Dock 布局")
            .on_click(move |_, window, cx| {
                let _ = page.update(cx, |page, cx| page.reset_layout(window, cx));
            })
            .into_any_element()
    }
}

impl Render for LayoutPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (mode, width, restore, locked) = {
            let state = self.app_state.read(cx);
            (
                state.view_mode(),
                state.sidebar_width(),
                state.restore_dock_layout(),
                state.layout_locked(),
            )
        };

        // 先把颜色拷出来，避免 `&Theme` 的不可变借用与下面 `&mut Context` 冲突。
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let success = theme.success;

        // 三个渲染辅助函数都要 `&mut Context`，必须在组树之前算好。
        let view_mode_tabs = self.render_view_mode_tabs(mode, cx);
        let width_slider = self.render_width_slider(width, cx);
        let reset_button = self.render_reset_button(cx);

        let restore_switch = {
            let page = cx.entity().downgrade();
            Switch::new("layout-restore-dock")
                .checked(restore)
                .tooltip("关闭后每次启动都从默认布局开始")
                .on_change(move |checked, _, cx| {
                    let checked = *checked;
                    let _ = page.update(cx, |page, cx| page.set_restore_dock_layout(checked, cx));
                })
        };

        let lock_switch = {
            let page = cx.entity().downgrade();
            Switch::new("layout-lock")
                .checked(locked)
                .tooltip("锁定后工作台禁止拖拽重排与分屏")
                .on_change(move |checked, window, cx| {
                    let checked = *checked;
                    let _ = page.update(cx, |page, cx| page.set_layout_locked(checked, window, cx));
                })
        };

        v_flex()
            .id("layout-page")
            .w_full()
            .gap(px(16.))
            .child(settings_group(
                "布局",
                Some("默认视图、侧栏宽度与工作台 Dock 行为"),
                vec![
                    setting_row(
                        "默认视图模式",
                        "资料空间主页默认使用列表还是网格展示条目",
                        view_mode_tabs,
                        cx,
                    ),
                    setting_row(
                        "侧栏宽度",
                        "拖动侧栏分割条也会同步这里的数值（180–380 px）",
                        width_slider,
                        cx,
                    ),
                    setting_row(
                        "启动时恢复上次 Dock 布局",
                        "关闭后每次启动都回到默认的两栏主区 + 底部标签组",
                        restore_switch.into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "锁定布局",
                        "锁定后工作台禁止拖拽面板、拆分割屏与关闭标签",
                        lock_switch.into_any_element(),
                        cx,
                    ),
                ],
                cx,
            ))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        v_flex()
                            .gap(px(2.))
                            .child(div().text_sm().child("重置工作区布局"))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted)
                                    .child("恢复默认 Dock 布局，并清空已保存的分屏快照"),
                            ),
                    )
                    .child(reset_button),
            )
            .when_some(self.notice.clone(), |this, notice| {
                this.child(hint_line(notice, success))
            })
    }
}
