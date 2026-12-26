//! 「设置 → 快捷键」页。
//!
//! 设计规范见 `docs/09-NATIVE-EXPERIENCE-SPEC.md` §3.3。页面本身不持有任何
//! 快捷键数据：分组、名称、说明与键位全部来自
//! [`crate::shortcuts::SHORTCUT_SPECS`]，这里只负责搜索、分组排版与键帽渲染。
//!
//! 交互：
//!
//! - 顶部圆角搜索框按「功能名 / 分组名 / 键位字符」实时过滤（`cmd`、`B`、
//!   `侧边栏`、`⌘` 都能命中），`Esc` 清空并恢复完整列表；
//! - 命中结果按 [`ShortcutGroup::ALL`] 分组，右侧是等宽键帽徽章；
//! - 无结果时显示中文空状态，并用 [`animated_fade`] 淡入（尊重 `reduce_motion`）。

use gpui_kit::component::{
    h_flex,
    input::{Escape, Input, InputEvent, InputState},
    v_flex, ActiveTheme as _, Icon, IconName, Sizable as _,
};
use gpui_kit::*;

use crate::app_state::AppState;
use crate::motion::{animated_fade, transition_id};
use crate::settings::{
    settings_group, SETTINGS_CODE_FONT_SIZE, SETTINGS_HINT_FONT_SIZE, SETTINGS_HINT_LINE_HEIGHT,
    SETTINGS_ROW_FONT_SIZE, SETTINGS_ROW_LINE_HEIGHT,
};
use crate::shortcuts::{filter_shortcuts, ShortcutGroup, ShortcutSpec};
use crate::theme_bridge::WEIGHT_MEDIUM;

/// 搜索框最大宽度（设置页留白较大，整行铺满会显得空）。
const SEARCH_MAX_WIDTH: Pixels = px(420.);
/// 键帽徽章高度。
const KEYCAP_HEIGHT: Pixels = px(20.);
/// 键帽徽章最小宽度（单字符键帽保持正方感）。
const KEYCAP_MIN_WIDTH: Pixels = px(20.);
/// 键帽徽章圆角。
const KEYCAP_RADIUS: Pixels = px(5.);

/// 「设置 → 快捷键」页。
pub struct ShortcutsPage {
    app_state: Entity<AppState>,
    search: Entity<InputState>,
    _app_state_observation: Subscription,
    _search_observation: Subscription,
}

impl ShortcutsPage {
    /// 构造快捷键页（默认展示完整列表）。
    pub fn new(app_state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜索功能、分组或键位（如 cmd / B / 侧边栏）")
        });
        let app_state_observation = cx.observe(&app_state, |_, _, cx| cx.notify());
        // 输入即过滤：不需要额外状态，查询串直接来自 `InputState::value()`。
        let search_observation = cx.subscribe(&search, |_, _, _: &InputEvent, cx| cx.notify());

        Self {
            app_state,
            search,
            _app_state_observation: app_state_observation,
            _search_observation: search_observation,
        }
    }

    /// 当前搜索串（原始值，过滤时再 trim）。
    fn query(&self, cx: &App) -> String {
        self.search.read(cx).value().to_string()
    }

    /// 顶部搜索框（`Esc` 清空）。
    fn render_search(&self) -> AnyElement {
        let escape_search = self.search.clone();

        div()
            .w_full()
            .max_w(SEARCH_MAX_WIDTH)
            // 输入框会把用不到的 `Esc` 冒泡上来：清空搜索串，恢复完整列表。
            .on_action(move |_: &Escape, window, cx| {
                escape_search.update(cx, |input, cx| input.clean(window, cx));
            })
            .child(
                Input::new(&self.search)
                    .small()
                    .cleanable(true)
                    .prefix(Icon::new(IconName::Search).size_4()),
            )
            .into_any_element()
    }

    /// 一格键帽徽章（等宽字体 + 细描边，视觉上像外接键盘的键）。
    fn render_keycap(label: String, mono: SharedString, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let background = theme.background;
        let border = theme.border;
        let foreground = theme.foreground;

        div()
            .flex()
            .items_center()
            .justify_center()
            .h(KEYCAP_HEIGHT)
            .min_w(KEYCAP_MIN_WIDTH)
            .px(px(5.))
            .rounded(KEYCAP_RADIUS)
            .bg(background)
            .border_1()
            .border_color(border)
            .font_family(mono)
            .text_size(px(SETTINGS_CODE_FONT_SIZE))
            .line_height(px(16.))
            .text_color(foreground)
            .child(label)
            .into_any_element()
    }

    /// 一行的右侧控件：键帽序列，或「仅菜单栏」。
    fn render_keys(spec: &ShortcutSpec, mono: SharedString, cx: &App) -> AnyElement {
        if spec.is_menu_only() {
            return div()
                .text_size(px(SETTINGS_HINT_FONT_SIZE))
                .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                .text_color(cx.theme().muted_foreground)
                .child("仅菜单栏")
                .into_any_element();
        }

        h_flex()
            .items_center()
            .gap(px(4.))
            .children(
                spec.keycaps()
                    .into_iter()
                    .map(|label| Self::render_keycap(label, mono.clone(), cx)),
            )
            .into_any_element()
    }

    /// 一行快捷键：左侧名称 + 说明，右侧键帽。
    fn render_row(spec: &ShortcutSpec, mono: SharedString, cx: &App) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let keys = Self::render_keys(spec, mono, cx);

        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                            .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                            .child(spec.title),
                    )
                    .child(
                        div()
                            .text_size(px(SETTINGS_HINT_FONT_SIZE))
                            .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                            .text_color(muted)
                            .child(spec.description),
                    ),
            )
            .child(div().flex_shrink_0().child(keys))
            .into_any_element()
    }

    /// 搜索无结果时的空状态。
    fn render_empty(&self, query: &str, motion_enabled: bool, cx: &App) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let trimmed = query.trim();

        let empty = v_flex()
            .w_full()
            .items_center()
            .gap(px(6.))
            .py(px(48.))
            .child(Icon::new(IconName::Info).size_8().text_color(muted))
            .child(
                div()
                    .text_size(px(SETTINGS_ROW_FONT_SIZE))
                    .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                    .text_color(muted)
                    .child(format!("没有匹配「{trimmed}」的快捷键")),
            )
            .child(
                div()
                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                    .text_color(muted)
                    .child("试试功能名（侧边栏）、分组名（导航）或键位字符（cmd / ⌘ / B）。"),
            );

        animated_fade(
            transition_id("shortcuts-empty", trimmed, 0),
            motion_enabled,
            empty,
        )
    }
}

impl Render for ShortcutsPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let motion_enabled = !self.app_state.read(cx).reduce_motion();
        let query = self.query(cx);
        let matched = filter_shortcuts(&query);
        let mono = cx.theme().mono_font_family.clone();

        let search = self.render_search();
        // 分组顺序与静态表分组顺序一致；组内保持静态表顺序。
        let groups: Vec<AnyElement> = ShortcutGroup::ALL
            .iter()
            .filter_map(|group| {
                let rows: Vec<AnyElement> = matched
                    .iter()
                    .copied()
                    .filter(|spec| spec.group == *group)
                    .map(|spec| Self::render_row(spec, mono.clone(), cx))
                    .collect();
                if rows.is_empty() {
                    return None;
                }
                Some(
                    div()
                        .id(crate::ui::element_id("shortcuts-group", group.key()))
                        .w_full()
                        .child(settings_group(
                            group.title(),
                            Some(group.description()),
                            rows,
                            cx,
                        ))
                        .into_any_element(),
                )
            })
            .collect();

        let body = if groups.is_empty() {
            self.render_empty(&query, motion_enabled, cx)
        } else {
            v_flex()
                .w_full()
                .gap(px(16.))
                .children(groups)
                .into_any_element()
        };

        v_flex()
            .id("shortcuts-page")
            .w_full()
            .gap(px(16.))
            .child(search)
            .child(
                div()
                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                    .text_color(cx.theme().muted_foreground)
                    .child(format!(
                        "共 {} 条全局快捷键 · 自定义绑定将在后续版本开放",
                        matched.len()
                    )),
            )
            .child(body)
    }
}

// 说明：逐个导入，避免 `use super::*` 把 gpui 的 `test` 属性宏带进来。
#[cfg(test)]
mod tests {
    use super::{KEYCAP_HEIGHT, KEYCAP_RADIUS, SEARCH_MAX_WIDTH};
    use crate::settings::SettingsEntry;
    use crate::shortcuts::{filter_shortcuts, SHORTCUT_SPECS};

    #[test]
    fn shortcuts_entry_is_searchable() {
        assert!(
            SettingsEntry::Shortcuts.matches_query("快捷键"),
            "快捷键页必须能在设置侧栏搜到"
        );
        assert!(SettingsEntry::Shortcuts.matches_query("cmd"));
        assert!(SettingsEntry::Shortcuts.matches_query("键盘"));
        assert!(!SettingsEntry::Shortcuts.matches_query("毛玻璃"));
    }

    #[test]
    fn filtered_groups_cover_every_entry_once() {
        // 设置页按分组渲染：把过滤结果按分组摊平后必须与原表一一对应，
        // 既不能漏（分组没渲染）也不能重（同一行出现两次）。
        let matched = filter_shortcuts("");
        assert_eq!(matched.len(), SHORTCUT_SPECS.len());

        for group in crate::shortcuts::ShortcutGroup::ALL {
            let rows: Vec<_> = matched
                .iter()
                .copied()
                .filter(|spec| spec.group == group)
                .collect();
            assert!(
                !rows.is_empty(),
                "分组 {} 在设置页里没有任何行",
                group.title()
            );
            assert!(rows
                .iter()
                .all(|spec| !spec.keycaps().is_empty() || spec.is_menu_only()));
        }
    }

    #[test]
    fn layout_tokens_stay_compact() {
        // 键帽必须比正文行矮、圆角要小于设置分组卡片（10px），否则会显得笨重。
        assert!(KEYCAP_HEIGHT.as_f32() <= 20.0);
        assert!(KEYCAP_RADIUS.as_f32() < 10.0);
        assert!(SEARCH_MAX_WIDTH.as_f32() <= 480.0);
    }
}
