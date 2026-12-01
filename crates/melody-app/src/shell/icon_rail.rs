//! 最左侧固定宽度的 Icon Rail（52px）。
//!
//! 顶部 38px 是 macOS 红绿灯安全区，禁止放置任何可点击图标；中部是主导航，
//! 底部是状态指示与用户头像。

use std::{cell::Cell, rc::Rc};

use gpui_kit::component::{
    avatar::Avatar,
    button::{Button, ButtonVariants as _},
    v_flex, Icon, IconName, Selectable as _, Sizable as _,
};
use gpui_kit::*;

use crate::shell::titlebar::drag_area;
use crate::shell::{RouteHandler, ShellRoute};
use crate::theme_bridge::ShellPalette;

/// Icon Rail 固定宽度。
pub const ICON_RAIL_WIDTH: Pixels = px(52.);
/// 顶部为 macOS 红绿灯预留的安全区高度。
pub const TRAFFIC_LIGHT_SAFE_HEIGHT: Pixels = px(38.);

/// Rail 上的主要入口图标（中文文案用作 Tooltip 与无障碍标签）。
const RAIL_ENTRIES: [(ShellRoute, IconName, &str); 5] = [
    (ShellRoute::Library, IconName::BookOpen, "资料空间"),
    (ShellRoute::Workbench, IconName::LayoutDashboard, "工作台"),
    (ShellRoute::Notifications, IconName::Bell, "通知历史"),
    (ShellRoute::ThemePreview, IconName::Palette, "主题预览"),
    (ShellRoute::Settings, IconName::Settings, "设置"),
];

/// 最左侧固定图标栏。
#[derive(IntoElement)]
pub struct IconRail {
    /// 当前激活的路由。
    pub active: ShellRoute,
    /// 壳层调色板。
    pub palette: ShellPalette,
    /// 选择导航项。
    pub on_select: RouteHandler,
    /// 跨帧复用的窗口拖动状态（由 `ShellView` 持有）。
    pub drag_state: Rc<Cell<bool>>,
}

impl RenderOnce for IconRail {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let nav_buttons = RAIL_ENTRIES
            .iter()
            .enumerate()
            .map(|(index, (route, icon, label))| {
                let route = *route;
                let on_select = self.on_select.clone();
                let selected = self.active == route;

                Button::new(("rail-item", index))
                    .ghost()
                    .small()
                    .selected(selected)
                    .icon(Icon::new(icon.clone()).size_4())
                    .tooltip(*label)
                    .on_click(move |event, window, cx| on_select(route, event, window, cx))
            });

        v_flex()
            .id("icon-rail")
            .w(ICON_RAIL_WIDTH)
            .h_full()
            .flex_shrink_0()
            .items_center()
            .bg(self.palette.rail_bg)
            // 与侧栏同底色，仅用 1px 极淡描边分层：不再靠透明度差制造割裂带。
            .border_r_1()
            .border_color(self.palette.rail_border)
            .text_color(self.palette.text)
            // 红绿灯安全区：不放可点击图标，但仍可按住拖动窗口。
            .child(
                drag_area("icon-rail-drag", self.drag_state.clone())
                    .h(TRAFFIC_LIGHT_SAFE_HEIGHT)
                    .w_full()
                    .flex_shrink_0(),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_center()
                    .gap(px(6.))
                    .pt(px(4.))
                    .px(px(8.))
                    .children(nav_buttons),
            )
            .child(
                v_flex()
                    .w_full()
                    .items_center()
                    .gap(px(6.))
                    .px(px(8.))
                    .pb(px(12.))
                    .child(
                        Button::new("rail-status")
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::CircleCheck).size_4())
                            .tooltip("本地优先 · 已就绪"),
                    )
                    .child(Avatar::new().small().name("Melody")),
            )
    }
}
