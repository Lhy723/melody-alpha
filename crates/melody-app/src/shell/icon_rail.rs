//! 最左侧固定宽度的 Icon Rail（52px）。
//!
//! macOS 顶部 38px 是红绿灯安全区，禁止放置任何可点击图标；Windows 的窗口按钮
//! 在右上角，顶部只留一条紧凑的拖动留白（见 [`TRAFFIC_LIGHT_SAFE_HEIGHT`]）。
//!
//! Rail 分三段（自上而下）：
//!
//! 1. 顶部工作区入口（`flex_1`）：只放已启用插件（按 `navigation.order` 排序），
//!    没有启用插件时留白；
//! 2. 底部系统区（贴底固定）：「插件中心」与「设置」；
//! 3. 状态区：1px 细分割线 +「本地就绪」状态图标与用户头像。

use std::{cell::Cell, rc::Rc};

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    avatar::Avatar,
    button::{Button, ButtonVariants as _},
    v_flex, Icon, Selectable as _, Sizable as _,
};
use gpui_kit::*;

use crate::plugins::icon_asset::{render_plugin_icon, PluginIconSource};
use crate::shell::titlebar::drag_area;
use crate::shell::{RouteHandler, ShellRoute};
use crate::theme_bridge::ShellPalette;

/// Icon Rail 上图标按钮的可视尺寸（与内置图标的 icon-only 按钮一致）。
const RAIL_ICON_SIZE: Pixels = px(16.);
/// 自定义图标按钮的边长：small 按钮的 icon-only 尺寸（24px）。
const RAIL_ICON_BUTTON_SIZE: Pixels = px(24.);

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
/// 系统区入口由 [`RailEntry::builtin`] 生成，插件入口由壳层按
/// `PluginSummary::navigation` 动态追加到顶部区。
/// 文案同时用作 Tooltip 与无障碍标签。
#[derive(Clone)]
pub struct RailEntry {
    /// 点击后跳转的路由。
    pub route: ShellRoute,
    /// 内置图标（也是自定义图标不可用时的回退）。
    pub icon: IconName,
    /// 实际渲染来源：内置语义图标，或插件包内的 `.svg` / `.png`。
    pub icon_source: PluginIconSource,
    /// Tooltip / 无障碍文案。
    pub label: String,
}

impl RailEntry {
    /// 内置入口之一（顺序由 `ShellRoute::BUILTIN` 决定）。
    pub fn builtin(route: &ShellRoute) -> Self {
        let (icon, name, label) = match route {
            ShellRoute::PluginHub => (IconName::Puzzle, "puzzle", "插件中心"),
            ShellRoute::Settings => (IconName::Settings, "settings", "设置"),
            ShellRoute::Plugin(_) => (IconName::Puzzle, "puzzle", "插件"),
        };
        Self {
            route: route.clone(),
            icon,
            icon_source: PluginIconSource::Builtin(name.to_string()),
            label: label.to_string(),
        }
    }
}

/// 最左侧固定图标栏。
#[derive(IntoElement)]
pub struct IconRail {
    /// 顶部插件入口（只放已启用插件）。
    pub top_entries: Vec<RailEntry>,
    /// 底部系统区入口（插件中心 / 设置），贴底固定。
    pub bottom_entries: Vec<RailEntry>,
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

impl IconRail {
    /// 一颗导航按钮（顶部 / 底部共用同一套视觉）。
    fn nav_button(&self, scope: &'static str, index: usize, entry: &RailEntry) -> Button {
        let route = entry.route.clone();
        let on_select = self.on_select.clone();
        let selected = self.active == entry.route;
        let button = Button::new((scope, index))
            .ghost()
            .small()
            .selected(selected)
            .tooltip(entry.label.clone())
            .on_click(move |event, window, cx| on_select(route.clone(), event, window, cx));
        match &entry.icon_source {
            // 内置图标保持 icon-only 按钮的既有视觉（图标跟随按钮文字色）。
            PluginIconSource::Builtin(_) => button.icon(Icon::new(entry.icon).size_4()),
            // 自定义图标作为按钮内容渲染，并锁定成 icon-only 按钮的 24px 宽，
            // 避免 small 按钮的左右内边距把 Rail 撑宽。
            source => button
                .child(render_plugin_icon(
                    source,
                    RAIL_ICON_SIZE,
                    self.palette.text,
                ))
                .w(RAIL_ICON_BUTTON_SIZE),
        }
    }
}

impl RenderOnce for IconRail {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let nav_buttons = self
            .top_entries
            .iter()
            .enumerate()
            .map(|(index, entry)| self.nav_button("rail-top", index, entry));
        let system_buttons = self
            .bottom_entries
            .iter()
            .enumerate()
            .map(|(index, entry)| self.nav_button("rail-bottom", index, entry));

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
            // 顶部工作区：占满剩余高度，插件入口多了也只会把系统区挤到贴底。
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
            // 底部系统区 + 状态区：贴底固定，不参与 `flex_1` 的分配。
            .child(
                v_flex()
                    .w_full()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(6.))
                    .px(px(8.))
                    .pb(px(12.))
                    .children(system_buttons)
                    // 1px 细分割线：把「插件中心 / 设置」与状态图标、头像分开。
                    // 宽度收窄到按钮图标宽度，不横贯整条 Rail，避免看起来像
                    // 又一条页面级分割线。
                    .child(
                        div()
                            .w(px(24.))
                            .h(px(1.))
                            .my(px(2.))
                            .bg(self.palette.rail_border),
                    )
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

    #[test]
    fn plugin_hub_and_settings_are_bottom_system_entries() {
        // 系统区两个入口的图标与文案是界面契约，单测直接钉死。
        let hub = RailEntry::builtin(&ShellRoute::PluginHub);
        assert_eq!(hub.label, "插件中心");
        assert_eq!(hub.icon, gpui_kit::assets::IconName::Puzzle);
        let settings = RailEntry::builtin(&ShellRoute::Settings);
        assert_eq!(settings.label, "设置");
        assert_eq!(settings.icon, gpui_kit::assets::IconName::Settings);
        assert!(crate::shell::is_system_rail_route(&ShellRoute::PluginHub));
        assert!(crate::shell::is_system_rail_route(&ShellRoute::Settings));
        // 插件入口不属于系统区。
        assert!(!crate::shell::is_system_rail_route(&ShellRoute::Plugin(
            "melody.notes".to_string()
        )));
    }
}
