//! 最左侧固定宽度的 Icon Rail（52px）。
//!
//! macOS 顶部 38px 是红绿灯安全区，禁止放置任何可点击图标；Windows 的窗口按钮
//! 在右上角，顶部只留一条紧凑的拖动留白（见 [`TRAFFIC_LIGHT_SAFE_HEIGHT`]）。
//! 中部是主导航，底部是状态指示与用户头像。

use std::{cell::Cell, rc::Rc};

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    avatar::Avatar,
    button::{Button, ButtonVariants as _},
    v_flex, Icon, Selectable as _, Sizable as _,
};
use gpui_kit::*;

use crate::shell::titlebar::drag_area;
use crate::shell::{RouteHandler, ShellRoute};
use crate::theme_bridge::ShellPalette;

/// Icon Rail 固定宽度。
pub const ICON_RAIL_WIDTH: Pixels = px(52.);
/// 顶部拖动 / 红绿灯安全区高度。
///
/// macOS 的红绿灯占据窗口左上角，Rail 顶部必须让出整条 38px 顶栏的高度；
/// Windows 的窗口按钮在右上角（见 [`crate::shell::window_controls`]），Rail
/// 顶部只需要一条可供拖动的紧凑留白，否则导航图标会被白白压下去 38px。
#[cfg(target_os = "macos")]
pub const TRAFFIC_LIGHT_SAFE_HEIGHT: Pixels = px(38.);
/// 非 macOS：紧凑顶部留白（仍可按住拖动窗口）。
#[cfg(not(target_os = "macos"))]
pub const TRAFFIC_LIGHT_SAFE_HEIGHT: Pixels = px(10.);

/// Rail 上的一个入口。
///
/// 静态五项由 [`RailEntry::builtin`] 生成，插件入口由壳层按
/// `PluginSummary::navigation` 动态追加（插在「设置」之前）。文案同时用作
/// Tooltip 与无障碍标签。
#[derive(Clone)]
pub struct RailEntry {
    /// 点击后跳转的路由。
    pub route: ShellRoute,
    /// 图标。
    pub icon: IconName,
    /// Tooltip / 无障碍文案。
    pub label: String,
}

impl RailEntry {
    /// 内置五项之一（顺序由 `ShellRoute::BUILTIN` 决定）。
    pub fn builtin(route: &ShellRoute) -> Self {
        let (icon, label) = match route {
            ShellRoute::Library => (IconName::BookOpen, "资料空间"),
            ShellRoute::Workbench => (IconName::LayoutDashboard, "工作台"),
            ShellRoute::Notifications => (IconName::Bell, "通知历史"),
            ShellRoute::ThemePreview => (IconName::Palette, "主题预览"),
            ShellRoute::Settings => (IconName::Settings, "设置"),
            ShellRoute::Plugin(_) => (IconName::Puzzle, "插件"),
        };
        Self {
            route: route.clone(),
            icon,
            label: label.to_string(),
        }
    }
}

/// 最左侧固定图标栏。
#[derive(IntoElement)]
pub struct IconRail {
    /// 全部入口（静态 + 已启用插件，插件插在「设置」之前）。
    pub entries: Vec<RailEntry>,
    /// 当前激活的路由。
    pub active: ShellRoute,
    /// 壳层调色板。
    pub palette: ShellPalette,
    /// 是否处于折叠态。
    ///
    /// 折叠时 Rail 右侧直接贴着主卡片，分隔描边会与卡片的左描边并成一条
    /// 贯穿全窗口高度的竖线，因此这种形态下不画描边。
    pub collapsed: bool,
    /// 选择导航项。
    pub on_select: RouteHandler,
    /// 跨帧复用的窗口拖动状态（由 `ShellView` 持有）。
    pub drag_state: Rc<Cell<bool>>,
}

impl RenderOnce for IconRail {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let nav_buttons = self.entries.iter().enumerate().map(|(index, entry)| {
            let route = entry.route.clone();
            let on_select = self.on_select.clone();
            let selected = self.active == entry.route;

            Button::new(("rail-item", index))
                .ghost()
                .small()
                .selected(selected)
                .icon(Icon::new(entry.icon).size_4())
                .tooltip(entry.label.clone())
                .on_click(move |event, window, cx| on_select(route.clone(), event, window, cx))
        });

        let mut rail = v_flex()
            .id("icon-rail")
            .w(ICON_RAIL_WIDTH)
            .h_full()
            .flex_shrink_0()
            .items_center()
            // 底色默认透明，直接共用根容器的单层蒙层；只有「浅色 + 关闭
            // 毛玻璃」时 Rail 需要跟主卡片同色，才单独覆盖一层不透明底色。
            // 与侧栏仍用 1px 极淡描边分层：不再靠透明度差制造割裂带。
            .border_r_1()
            // 描边宽度始终占位（避免折叠切换时 1px 抖动），只是折叠态透明：
            // 否则这条线会贴住卡片左描边，一路上到窗口顶部，看起来像一道
            // 把左侧玻璃和右侧区域劈开的竖线。
            .border_color(self.palette.rail_divider(self.collapsed))
            .text_color(self.palette.text)
            // 顶部安全区：不放可点击图标，但仍可按住拖动窗口。
            // macOS = 38px 红绿灯避让，Windows = 10px 紧凑留白。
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
            );

        if let Some(bg) = self.palette.rail_overlay_bg() {
            rail = rail.bg(bg);
        }

        rail
    }
}

// 说明：这里逐个导入，避免 `use super::*` 把 gpui 的 `test` 属性宏带进来，
// 遮蔽标准库的 `#[test]`。
#[cfg(test)]
mod tests {
    use super::RailEntry;
    use crate::shell::ShellRoute;

    #[test]
    fn builtin_entries_cover_the_fixed_routes() {
        for route in ShellRoute::BUILTIN {
            let entry = RailEntry::builtin(&route);
            assert_eq!(entry.route, route);
            assert!(!entry.label.is_empty(), "Rail 入口必须有 Tooltip 文案");
        }
        // 插件路由的兜底入口（正常情况下由壳层用清单图标覆盖）。
        let plugin = RailEntry::builtin(&ShellRoute::Plugin("melody.notes".to_string()));
        assert_eq!(plugin.label, "插件");
        assert_eq!(plugin.route.key(), "plugin-melody.notes");
    }
}
