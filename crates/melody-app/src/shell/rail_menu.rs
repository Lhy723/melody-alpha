//! Icon Rail 的 `...` 插件管理浮层菜单。
//!
//! 紧贴 Icon Rail 右侧浮出，列出**全部已启用插件**（按用户顺序），每行右侧
//! 是图钉按钮：
//!
//! - 已固定：常驻实心图钉（主题 `primary` 色），点击取消固定；
//! - 未固定：默认不显示，整行悬停才浮现淡色图钉，点击固定。
//!
//! 点图钉只切换固定态、**不关闭菜单**；点行主体打开插件并关闭菜单；点外部
//! 遮罩或按 `Esc` 关闭（由 [`crate::shell::ShellView`] 统一接线）。显隐动效
//! 走 [`crate::motion::PresenceTransition`]，本文件只负责「长什么样」。
//!
//! 颜色全部来自 `cx.theme()`（本文件已纳入零硬编码色值守卫）。

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    box_shadow,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _, Colorize as _, Icon, Sizable as _,
};
use gpui_kit::*;

use crate::plugins::icon_asset::{render_plugin_icon, PluginIconSource};
use crate::shell::icon_rail::{ICON_RAIL_WIDTH, TRAFFIC_LIGHT_SAFE_HEIGHT};
use crate::theme_bridge::{SMALL_FONT_SIZE, WEIGHT_MEDIUM};

/// Kettu 菜单行字号（`--text-menu` / `--ui-size`）。
const MENU_ROW_FONT_SIZE: f32 = 13.0;
/// Kettu 菜单行高（`--text-menu--line-height`）。
const MENU_ROW_LINE_HEIGHT: f32 = 20.0;
/// Kettu 提示行高（`--text-hint--line-height`）。
const HINT_LINE_HEIGHT: f32 = 18.0;

/// 菜单宽度（固定，不随内容撑开）。
pub const RAIL_MENU_WIDTH: Pixels = px(236.);
/// 菜单最大高度：超过后列表纵向滚动。
pub const RAIL_MENU_MAX_HEIGHT: Pixels = px(420.);
/// 菜单圆角。
pub const RAIL_MENU_RADIUS: Pixels = px(12.);
/// 菜单与 Icon Rail 的间距（紧贴右侧，留 4px 呼吸位）。
const RAIL_MENU_GAP: Pixels = px(4.);
/// 单行高度。
const ROW_HEIGHT: Pixels = px(34.);
/// 行内水平内边距。
const ROW_PADDING_X: Pixels = px(8.);
/// 图钉按钮的固定占位（未固定且未悬停时用等宽占位保持文本不抖动）。
const PIN_SLOT_SIZE: Pixels = px(24.);

/// 菜单弹出位置的左上角（窗口坐标）：紧贴 Icon Rail 右侧、顶部安全区下方。
pub fn menu_origin() -> Point<Pixels> {
    point(
        ICON_RAIL_WIDTH + RAIL_MENU_GAP,
        TRAFFIC_LIGHT_SAFE_HEIGHT + px(6.),
    )
}

/// 菜单里的一行（已启用插件）。
#[derive(Clone)]
pub struct RailMenuRow {
    /// 插件 id。
    pub id: String,
    /// 展示名（不是 Rail 上的短文案：菜单是管理界面，用完整名字更清楚）。
    pub label: String,
    /// 插件图标来源（内置语义图标或包内自定义图标）。
    pub icon_source: PluginIconSource,
    /// 是否固定显示在 Icon Rail 常驻区。
    pub pinned: bool,
}

/// 打开插件页的回调（参数：插件 id）。
pub type RailMenuOpenHandler = Rc<dyn Fn(&str, &ClickEvent, &mut Window, &mut App)>;
/// 切换固定态的回调（参数：插件 id、目标固定态）。
pub type RailMenuPinHandler = Rc<dyn Fn(&str, bool, &ClickEvent, &mut Window, &mut App)>;
/// 行悬停状态回调（参数：插件 id、是否进入）。
pub type RailMenuHoverHandler = Rc<dyn Fn(&str, bool, &mut Window, &mut App)>;

/// `...` 浮层菜单。
#[derive(IntoElement)]
pub struct RailPluginMenu {
    /// 全部已启用插件（按用户顺序）。
    pub rows: Vec<RailMenuRow>,
    /// 当前悬停的行（未固定插件的图钉只在悬停行出现）。
    pub hovered: Option<String>,
    /// 打开插件页。
    pub on_open: RailMenuOpenHandler,
    /// 切换固定态（不关闭菜单）。
    pub on_toggle_pin: RailMenuPinHandler,
    /// 行悬停进出。
    pub on_hover_row: RailMenuHoverHandler,
}

impl RailPluginMenu {
    /// 标题栏：标题 + 已启用插件数。
    fn render_header(&self, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .px(px(12.))
            .pt(px(10.))
            .pb(px(8.))
            .border_b_1()
            .border_color(theme.border.alpha(if is_dark { 0.42 } else { 0.48 }))
            .child(
                div()
                    .text_size(px(MENU_ROW_FONT_SIZE))
                    .line_height(px(MENU_ROW_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                    .text_color(theme.foreground)
                    .child("侧栏插件"),
            )
            .child(
                div()
                    .text_size(px(SMALL_FONT_SIZE))
                    .line_height(px(HINT_LINE_HEIGHT))
                    .text_color(theme.muted_foreground)
                    .child(format!("{} 个已启用", self.rows.len())),
            )
            .into_any_element()
    }

    /// 一行插件：图标 + 名称 + 图钉按钮。
    fn render_row(&self, index: usize, row: &RailMenuRow, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let hover_bg = theme.muted.alpha(if is_dark { 0.34 } else { 0.46 });
        let hovered = self.hovered.as_deref() == Some(row.id.as_str());

        let on_open = self.on_open.clone();
        let open_id = row.id.clone();

        let on_hover = self.on_hover_row.clone();
        let hover_id = row.id.clone();

        // 图钉：已固定常驻；未固定只在悬停行出现（未出现时用等宽占位，
        // 避免行文本因为按钮有无而左右抖动）。
        let pin = if row.pinned {
            self.render_pin(index, row, true, theme.primary)
        } else if hovered {
            self.render_pin(index, row, false, theme.muted_foreground)
        } else {
            div()
                .w(PIN_SLOT_SIZE)
                .h(PIN_SLOT_SIZE)
                .flex_shrink_0()
                .into_any_element()
        };

        h_flex()
            .id(("rail-menu-row", index))
            .w_full()
            .h(ROW_HEIGHT)
            .flex_shrink_0()
            .items_center()
            .gap(px(8.))
            .px(ROW_PADDING_X)
            .rounded(px(8.))
            .cursor_pointer()
            .hover(move |style| style.bg(hover_bg))
            .on_hover(move |entered, window, cx| {
                on_hover(&hover_id, *entered, window, cx);
            })
            .on_click(move |event, window, cx| on_open(&open_id, event, window, cx))
            .child(render_plugin_icon(
                &row.icon_source,
                px(16.),
                theme.foreground,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(MENU_ROW_FONT_SIZE))
                    .line_height(px(MENU_ROW_LINE_HEIGHT))
                    .text_color(theme.foreground)
                    .child(row.label.clone()),
            )
            .child(pin)
            .into_any_element()
    }

    /// 图钉按钮：`pinned` 决定 tooltip 与目标动作，颜色由调用方给。
    fn render_pin(&self, index: usize, row: &RailMenuRow, pinned: bool, color: Hsla) -> AnyElement {
        let on_toggle = self.on_toggle_pin.clone();
        let pin_id = row.id.clone();
        let next_pinned = !pinned;
        let tooltip = if pinned {
            "从侧栏取消固定"
        } else {
            "固定到侧栏"
        };
        Button::new(("rail-menu-pin", index))
            .ghost()
            .small()
            .rounded_full()
            .w(PIN_SLOT_SIZE)
            .tooltip(tooltip)
            .child(
                Icon::new(IconName::Pin)
                    .with_size(px(14.))
                    .text_color(color),
            )
            .on_click(move |event, window, cx| {
                // 只切换固定态：不关闭菜单，也不触发整行的打开动作。
                cx.stop_propagation();
                on_toggle(&pin_id, next_pinned, event, window, cx);
            })
            .into_any_element()
    }

    /// 底部提示：解释拖拽排序。
    fn render_footer(&self, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        div()
            .w_full()
            .px(px(12.))
            .py(px(8.))
            .border_t_1()
            .border_color(theme.border.alpha(if is_dark { 0.42 } else { 0.48 }))
            .text_size(px(SMALL_FONT_SIZE))
            .line_height(px(HINT_LINE_HEIGHT))
            .text_color(theme.muted_foreground)
            .child("拖动侧栏图标可调整顺序")
            .into_any_element()
    }
}

impl RenderOnce for RailPluginMenu {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let panel_bg = if is_dark {
            theme.popover.mix(theme.foreground, 0.94)
        } else {
            theme.popover
        };
        let panel_border = theme.border.alpha(if is_dark { 0.58 } else { 0.64 });
        let rows: Vec<AnyElement> = self
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| self.render_row(index, row, cx))
            .collect();

        v_flex()
            .id("rail-plugin-menu")
            .w(RAIL_MENU_WIDTH)
            .max_h(RAIL_MENU_MAX_HEIGHT)
            .rounded(RAIL_MENU_RADIUS)
            .bg(panel_bg)
            .border_1()
            .border_color(panel_border)
            .shadow(vec![
                box_shadow(
                    0.,
                    16.,
                    40.,
                    0.,
                    black().opacity(if is_dark { 0.42 } else { 0.14 }),
                ),
                box_shadow(
                    0.,
                    2.,
                    8.,
                    0.,
                    black().opacity(if is_dark { 0.28 } else { 0.06 }),
                ),
            ])
            .overflow_hidden()
            // 菜单内部点击不冒泡到遮罩（遮罩负责「点外部关闭」）。
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(self.render_header(cx))
            .child(
                v_flex()
                    .id("rail-plugin-menu-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(6.))
                    .gap(px(2.))
                    .children(rows),
            )
            .child(self.render_footer(cx))
    }
}

// 说明：这里逐个导入，避免 `use super::*` 把 gpui 的 `test` 属性宏带进来，
// 遮蔽标准库的 `#[test]`。
#[cfg(test)]
mod tests {
    use super::{menu_origin, RAIL_MENU_MAX_HEIGHT, RAIL_MENU_RADIUS, RAIL_MENU_WIDTH};
    use crate::shell::icon_rail::{ICON_RAIL_WIDTH, TRAFFIC_LIGHT_SAFE_HEIGHT};

    #[test]
    fn menu_geometry_follows_the_icon_rail() {
        // 菜单紧贴 Rail 右侧、顶部安全区下方 6px。
        let origin = menu_origin();
        assert!(origin.x > ICON_RAIL_WIDTH);
        assert_eq!(origin.y, TRAFFIC_LIGHT_SAFE_HEIGHT + gpui_kit::px(6.));

        // 尺寸是文档与界面契约。
        assert_eq!(RAIL_MENU_WIDTH, gpui_kit::px(236.));
        assert_eq!(RAIL_MENU_MAX_HEIGHT, gpui_kit::px(420.));
        assert_eq!(RAIL_MENU_RADIUS, gpui_kit::px(12.));
        assert!(RAIL_MENU_MAX_HEIGHT > RAIL_MENU_WIDTH, "菜单是纵向列表");
    }
}
