//! 主内容区（Wave 1 占位）。
//!
//! 这里不做业务内容，只提供 Wave 2 / Wave 3 的挂载点：当前路由标题、
//! 侧栏宽度实时数值，以及“资料空间 / 设置”两个侧栏模式的切换测试入口。

use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, Icon, IconName, Selectable as _, Sizable as _, StyledExt as _,
};
use gpui_kit::*;

use crate::shell::{ClickHandler, RouteHandler, ShellRoute};
use crate::theme_bridge::ShellPalette;

/// 主内容卡片里的占位视图。
#[derive(IntoElement)]
pub struct HomeView {
    /// 当前路由。
    pub route: ShellRoute,
    /// 侧边栏实时宽度。
    pub sidebar_width: Pixels,
    /// 侧边栏是否折叠。
    pub sidebar_collapsed: bool,
    /// 壳层调色板。
    pub palette: ShellPalette,
    /// 切换路由。
    pub on_switch_route: RouteHandler,
    /// 折叠/展开侧边栏。
    pub on_toggle_sidebar: ClickHandler,
}

impl HomeView {
    fn info_row(&self, label: &'static str, value: SharedString) -> AnyElement {
        h_flex()
            .w_full()
            .justify_between()
            .items_center()
            .px(px(14.))
            .py(px(10.))
            .rounded(px(8.))
            .bg(self.palette.surface)
            .child(
                div()
                    .text_sm()
                    .text_color(self.palette.muted_text)
                    .child(label),
            )
            .child(div().text_sm().font_medium().child(value))
            .into_any_element()
    }
}

impl RenderOnce for HomeView {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let palette = self.palette.clone();
        let toggle_icon = if self.sidebar_collapsed {
            IconName::PanelLeftOpen
        } else {
            IconName::PanelLeftClose
        };
        let toggle_tooltip = if self.sidebar_collapsed {
            "展开侧边栏 (⌘B)"
        } else {
            "折叠侧边栏 (⌘B)"
        };

        let route_buttons = ShellRoute::ALL.iter().map(|route| {
            let route = *route;
            let on_switch_route = self.on_switch_route.clone();
            let active = self.route == route;

            let button = Button::new(format!("route-{}", route.key()))
                .small()
                .label(route.title())
                .on_click(move |event, window, cx| on_switch_route(route, event, window, cx));

            if active {
                button.primary().selected(true)
            } else {
                button.outline()
            }
        });

        let width_value = format!("{:.0} px", self.sidebar_width.as_f32());
        let collapsed_value = if self.sidebar_collapsed {
            "已折叠"
        } else {
            "展开"
        };

        let on_toggle_sidebar = self.on_toggle_sidebar.clone();

        v_flex()
            .id("home-view")
            .size_full()
            .child(
                h_flex()
                    .w_full()
                    .flex_shrink_0()
                    .items_start()
                    .justify_between()
                    .px(px(24.))
                    .pt(px(20.))
                    .pb(px(12.))
                    .child(
                        v_flex()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(22.))
                                    .font_semibold()
                                    .child(self.route.title()),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(palette.muted_text)
                                    .child("Wave 1 壳层联调占位视图"),
                            ),
                    )
                    .child(
                        Button::new("home-toggle-sidebar")
                            .ghost()
                            .small()
                            .icon(Icon::new(toggle_icon).size_4())
                            .tooltip(toggle_tooltip)
                            .on_click(move |event, window, cx| {
                                on_toggle_sidebar(event, window, cx)
                            }),
                    ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .gap(px(12.))
                    .px(px(24.))
                    .pb(px(24.))
                    .child(self.info_row("当前路由", self.route.title().into()))
                    .child(self.info_row("侧边栏宽度", width_value.into()))
                    .child(self.info_row("侧边栏状态", collapsed_value.into()))
                    .child(
                        v_flex()
                            .gap(px(8.))
                            .pt(px(8.))
                            .child(div().text_sm().font_medium().child("切换侧边栏模式"))
                            .child(h_flex().flex_wrap().gap(px(8.)).children(route_buttons)),
                    )
                    .child(div().text_xs().text_color(palette.muted_text).child(
                        "按 ⌘B 折叠或展开侧边栏；拖动侧栏右侧的分割线可调整宽度（180–380px），\
                                 松开后会自动保存。",
                    )),
            )
    }
}
