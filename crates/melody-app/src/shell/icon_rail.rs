//! 最左侧固定宽度的 Icon Rail（52px）。
//!
//! macOS 顶部 38px 是红绿灯安全区，禁止放置任何可点击图标；Windows 的窗口按钮
//! 在右上角，顶部只留一条紧凑的拖动留白（见 [`TRAFFIC_LIGHT_SAFE_HEIGHT`]）。
//!
//! Rail 分三段（自上而下）：
//!
//! 1. 顶部工作区（`flex_1`）：
//!    - **常驻固定区**：`is_rail_pinned == true` 的已启用插件（按用户顺序，
//!      支持垂直拖拽排序）；
//!    - **`...` 触发按钮**：只要存在至少 1 个已启用插件就渲染，打开插件管理
//!      浮层菜单（[`crate::shell::rail_menu`]）；
//!    - **临时激活区**：当前激活但未固定的插件，用 24px 细分割线与上面隔开，
//!      切走后自动收起；
//! 2. 底部系统区（贴底固定）：「插件中心」与「设置」，不参与插件排序；
//! 3. 状态区：1px 细分割线 +「本地就绪」状态图标与用户头像。

use std::{cell::Cell, rc::Rc};

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    avatar::Avatar,
    box_shadow,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _, Icon, Selectable as _, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::plugins::icon_asset::{render_plugin_icon, PluginIconSource};
use crate::shell::titlebar::drag_area;
use crate::shell::{RouteHandler, ShellRoute};
use crate::theme_bridge::{ShellPalette, CAPTION_FONT_SIZE, WEIGHT_MEDIUM};

/// Kettu 说明行高（`--text-caption--line-height`）。
const CAPTION_LINE_HEIGHT: f32 = 16.0;

/// Icon Rail 上图标按钮的可视尺寸（与内置图标的 icon-only 按钮一致）。
const RAIL_ICON_SIZE: Pixels = px(16.);
/// 自定义图标按钮的边长：small 按钮的 icon-only 尺寸（24px）。
const RAIL_ICON_BUTTON_SIZE: Pixels = px(24.);
/// 拖拽插入指示线宽度（槽位内水平居中）。
const INSERTION_LINE_WIDTH: Pixels = px(20.);
/// 拖拽插入指示线厚度。
const INSERTION_LINE_HEIGHT: Pixels = px(2.);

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
            ShellRoute::Workbench => (IconName::Bot, "bot", "工作台"),
            // Kettu 导航页不占 Icon Rail 入口（只由工作台侧栏进入），这里
            // 仅补齐穷尽匹配，保持 `RailEntry::builtin` 的契约。
            ShellRoute::Overview => (IconName::LayoutDashboard, "overview", "总览"),
            ShellRoute::Artifacts => (IconName::Package, "artifacts", "产物"),
            ShellRoute::Routines => (IconName::CalendarClock, "routines", "定时任务"),
            ShellRoute::Usage => (IconName::ChartPie, "usage", "用量"),
            ShellRoute::Bot => (IconName::Bot, "bot", "Bot"),
        };
        Self {
            route: route.clone(),
            icon,
            icon_source: PluginIconSource::Builtin(name.to_string()),
            label: label.to_string(),
        }
    }

    /// 插件入口对应的插件 id；系统区入口返回 `None`。
    pub fn plugin_id(&self) -> Option<&str> {
        match &self.route {
            ShellRoute::Plugin(plugin_id) => Some(plugin_id.as_str()),
            _ => None,
        }
    }
}

/// 垂直拖拽排序的载荷：被拖动的固定区插件。
///
/// 只带渲染预览需要的轻量数据（图标来源 + 文案），真正的顺序变更在
/// `on_drop` 里按 `plugin_id` 计算，不把运行时状态塞进拖拽载荷。
#[derive(Clone, Debug)]
pub struct RailPluginDrag {
    /// 被拖动的插件 id。
    pub plugin_id: String,
    /// 拖拽预览上的展示文案（Rail 文案）。
    pub label: String,
    /// 拖拽预览上的插件图标。
    pub icon_source: PluginIconSource,
}

/// 拖拽命中的插入位置。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RailDropTarget {
    /// 目标槽位的插件 id。
    pub plugin_id: String,
    /// `true` = 插到目标下方，`false` = 插到目标上方。
    pub insert_after: bool,
}

/// 打开 / 收起 `...` 菜单的回调。
pub type RailMenuHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
/// 拖拽掠过某个固定槽位的回调：`(目标插件 id, 是否插到下方)`。
pub type RailDragOverHandler = Rc<dyn Fn(&str, bool, &mut Window, &mut App)>;
/// 在某个固定槽位松手的回调：`(拖拽载荷, 目标插件 id)`。
pub type RailDropHandler = Rc<dyn Fn(&RailPluginDrag, &str, &mut Window, &mut App)>;

/// 拖拽预览：跟随光标的半透明胶囊（插件图标 + 文案）。
struct RailDragPreview {
    payload: RailPluginDrag,
}

impl RailDragPreview {
    fn new(payload: RailPluginDrag) -> Self {
        Self { payload }
    }
}

impl Render for RailDragPreview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let bg: Hsla = if is_dark {
            gpui::rgb(0x1c1c1f).into()
        } else {
            theme.background
        };
        h_flex()
            .items_center()
            .gap(px(6.))
            .px(px(9.))
            .py(px(5.))
            .rounded(px(8.))
            .bg(bg)
            .border_1()
            .border_color(theme.border.alpha(if is_dark { 0.60 } else { 0.68 }))
            .shadow(vec![
                box_shadow(
                    0.,
                    10.,
                    24.,
                    0.,
                    black().opacity(if is_dark { 0.38 } else { 0.14 }),
                ),
                box_shadow(
                    0.,
                    2.,
                    6.,
                    0.,
                    black().opacity(if is_dark { 0.24 } else { 0.06 }),
                ),
            ])
            .opacity(0.95)
            .child(render_plugin_icon(
                &self.payload.icon_source,
                px(14.),
                theme.foreground,
            ))
            .child(
                div()
                    .text_size(px(CAPTION_FONT_SIZE))
                    .line_height(px(CAPTION_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                    .text_color(theme.foreground)
                    .child(self.payload.label.clone()),
            )
    }
}

/// 最左侧固定图标栏。
#[derive(IntoElement)]
pub struct IconRail {
    /// 顶部固定第一位入口（工作台）：不参与插件拖拽排序。
    pub leading_entry: Option<RailEntry>,
    /// 顶部常驻固定区（只放固定 + 已启用的插件，按用户顺序）。
    pub top_entries: Vec<RailEntry>,
    /// 临时激活区：当前激活但未固定的插件（`...` 下方、细分割线之后）。
    pub temp_entry: Option<RailEntry>,
    /// 是否至少存在 1 个已启用插件（决定 `...` 按钮是否出现）。
    pub has_enabled_plugins: bool,
    /// `...` 菜单是否展开（选中高亮）。
    pub menu_open: bool,
    /// 当前拖拽命中的插入位置（未拖拽时为 `None`）。
    pub drop_target: Option<RailDropTarget>,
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
    /// 打开 / 收起 `...` 菜单。
    pub on_toggle_menu: RailMenuHandler,
    /// 拖拽掠过固定槽位。
    pub on_drag_over_slot: RailDragOverHandler,
    /// 在固定槽位松手。
    pub on_drop_on_slot: RailDropHandler,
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

    /// 一个可拖拽排序的固定区槽位。
    ///
    /// 插入指示线用绝对定位叠在槽位上下边缘：不参与布局，拖拽过程中槽位
    /// 高度不变，不会因为「线一出现就把其它图标推开」而抖动。
    fn plugin_slot(&self, index: usize, entry: &RailEntry, primary: Hsla) -> Stateful<Div> {
        let Some(plugin_id) = entry.plugin_id().map(str::to_string) else {
            // 固定区只放插件入口；万一混入系统区入口，退化成普通按钮。
            return v_flex()
                .id(("rail-plugin-slot", index))
                .w_full()
                .items_center()
                .child(self.nav_button("rail-top", index, entry));
        };

        let indicator_above = self
            .drop_target
            .as_ref()
            .is_some_and(|target| target.plugin_id == plugin_id && !target.insert_after);
        let indicator_below = self
            .drop_target
            .as_ref()
            .is_some_and(|target| target.plugin_id == plugin_id && target.insert_after);

        let drag_payload = RailPluginDrag {
            plugin_id: plugin_id.clone(),
            label: entry.label.clone(),
            icon_source: entry.icon_source.clone(),
        };
        let on_over = self.on_drag_over_slot.clone();
        let over_id = plugin_id.clone();
        let on_drop = self.on_drop_on_slot.clone();
        let drop_id = plugin_id.clone();
        let can_drop_id = plugin_id.clone();

        // 拖拽源挂在按钮外层：`on_drag` 是 `StatefulInteractiveElement` 的
        // 方法，需要一个显式 id 的元素；`Button` 自身的点击语义（on_click）
        // 不受影响——GPUI 按位移阈值区分单击与拖拽。
        let button = div()
            .id(("rail-plugin-drag", index))
            .on_drag(
                drag_payload,
                |payload: &RailPluginDrag, _offset, _window, cx| {
                    let payload = payload.clone();
                    cx.new(|_| RailDragPreview::new(payload))
                },
            )
            .child(self.nav_button("rail-top", index, entry));

        let mut slot = v_flex()
            .id(("rail-plugin-slot", index))
            .relative()
            .w_full()
            .items_center()
            .when(indicator_above, |this| {
                this.child(insertion_indicator(primary, true))
            })
            .child(button)
            .when(indicator_below, |this| {
                this.child(insertion_indicator(primary, false))
            })
            // 拖拽掠过：以槽位垂直中线判定插到上方 / 下方。
            .on_drag_move::<RailPluginDrag>(move |event, window, cx| {
                let insert_after = event.event.position.y > event.bounds.center().y;
                on_over(&over_id, insert_after, window, cx);
            })
            // 拖到自己身上不算有效目标：不显示指示线、松手也不写配置。
            .can_drop(move |drag, _, _| {
                drag.downcast_ref::<RailPluginDrag>()
                    .is_some_and(|payload| payload.plugin_id != can_drop_id)
            })
            .on_drop::<RailPluginDrag>(move |payload, window, cx| {
                if payload.plugin_id != drop_id {
                    on_drop(payload, &drop_id, window, cx);
                }
            });

        if self.drop_target.is_some() {
            slot = slot.cursor_grabbing();
        }

        slot
    }
}

/// 2px 主题色圆角插入指示线（绝对定位，不参与布局）。
fn insertion_indicator(primary: Hsla, above: bool) -> Div {
    let line = div()
        .absolute()
        .left(px(8.))
        .w(INSERTION_LINE_WIDTH)
        .h(INSERTION_LINE_HEIGHT)
        .rounded_full()
        .bg(primary);
    if above {
        line.top(px(-4.))
    } else {
        line.bottom(px(-4.))
    }
}

impl RenderOnce for IconRail {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let primary = cx.theme().primary;
        let top_slots: Vec<Stateful<Div>> = self
            .top_entries
            .iter()
            .enumerate()
            .map(|(index, entry)| self.plugin_slot(index, entry, primary))
            .collect();

        let on_toggle_menu = self.on_toggle_menu.clone();
        let menu_button = Button::new("rail-plugin-menu")
            .ghost()
            .small()
            .rounded_full()
            .selected(self.menu_open)
            .tooltip("管理侧栏插件")
            .icon(Icon::new(IconName::Ellipsis).size_4())
            .on_click(move |event, window, cx| on_toggle_menu(event, window, cx));

        let temp_button = self
            .temp_entry
            .as_ref()
            .map(|entry| self.nav_button("rail-temp", 0, entry));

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
                    .id("icon-rail-plugins")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_center()
                    .gap(px(6.))
                    .pt(px(4.))
                    .px(px(8.))
                    .when_some(
                        self.leading_entry
                            .as_ref()
                            .map(|entry| self.nav_button("rail-leading", 0, entry)),
                        |this, button| this.child(button),
                    )
                    .children(top_slots)
                    // `...`：只要存在已启用插件就常驻（全部取消固定时也要能
                    // 从菜单里把插件固定回来）。
                    .when(self.has_enabled_plugins, |this| this.child(menu_button))
                    // 临时激活区：24px 细分割线 + 当前激活的未固定插件，
                    // 切走后自动收起（temp_entry 由壳层按路由计算）。
                    .when_some(temp_button, |this, button| {
                        this.child(
                            div()
                                .w(px(24.))
                                .h(px(1.))
                                .my(px(2.))
                                .bg(self.palette.rail_border),
                        )
                        .child(button)
                    }),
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
    use super::{RailEntry, RailPluginDrag, ICON_RAIL_WIDTH};
    use crate::plugins::icon_asset::PluginIconSource;
    use crate::shell::ShellRoute;

    #[test]
    fn builtin_entries_cover_the_fixed_routes() {
        for route in ShellRoute::BUILTIN {
            let entry = RailEntry::builtin(&route);
            assert_eq!(entry.route, route);
            assert!(!entry.label.is_empty(), "Rail 入口必须有 Tooltip 文案");
            assert!(entry.plugin_id().is_none(), "系统区入口没有插件 id");
        }
        // 插件路由的兜底入口（正常情况下由壳层用清单图标覆盖）。
        let plugin = RailEntry::builtin(&ShellRoute::Plugin("melody.notes".to_string()));
        assert_eq!(plugin.label, "插件");
        assert_eq!(plugin.route.key(), "plugin-melody.notes");
        assert_eq!(plugin.plugin_id(), Some("melody.notes"));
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

    #[test]
    fn rail_dimensions_and_drag_payload_are_stable_contracts() {
        // Rail 宽度是壳层布局契约（rail_menu 的弹出位置也依赖它）。
        assert_eq!(ICON_RAIL_WIDTH, gpui_kit::px(52.));

        let payload = RailPluginDrag {
            plugin_id: "melody.notes".to_string(),
            label: "文档库".to_string(),
            icon_source: PluginIconSource::Builtin("book-open".to_string()),
        };
        // 载荷必须能在拖拽 / drop 之间按值克隆（GPUI 的 drag API 要求 'static）。
        let cloned = payload.clone();
        assert_eq!(cloned.plugin_id, payload.plugin_id);
        assert_eq!(cloned.label, payload.label);
        assert_eq!(cloned.icon_source, payload.icon_source);
    }
}
