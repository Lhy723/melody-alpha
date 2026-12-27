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
    box_shadow, h_flex,
    input::{Escape, Input, InputEvent, InputState},
    v_flex, ActiveTheme as _, Icon, IconName, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app_state::AppState;
use crate::motion::{animated_fade, transition_id};
use crate::settings::{
    settings_card_bg, settings_card_shadow, SETTINGS_CAPTION_FONT_SIZE, SETTINGS_CODE_FONT_SIZE,
    SETTINGS_GROUP_RADIUS, SETTINGS_HINT_FONT_SIZE, SETTINGS_HINT_LINE_HEIGHT,
    SETTINGS_ROW_FONT_SIZE, SETTINGS_ROW_LINE_HEIGHT,
};
use crate::shortcuts::{filter_shortcuts, ShortcutGroup, ShortcutSpec};
use crate::theme_bridge::{WEIGHT_MEDIUM, WEIGHT_SEMIBOLD};

/// 搜索框最大宽度（设置页留白较大，与摘要同行紧凑排布）。
const SEARCH_MAX_WIDTH: Pixels = px(280.);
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

    /// 顶部紧凑搜索框（`Esc` 清空，对齐 Kettu `.k-sc-filter`）。
    fn render_search(&self, cx: &App) -> AnyElement {
        let escape_search = self.search.clone();
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();

        div()
            .w_full()
            .max_w(SEARCH_MAX_WIDTH)
            .rounded(px(8.))
            .bg(theme.muted.alpha(if is_dark { 0.42 } else { 0.50 }))
            .border_1()
            .border_color(theme.border.alpha(if is_dark { 0.50 } else { 0.55 }))
            // 输入框会把用不到的 `Esc` 冒泡上来：清空搜索串，恢复完整列表。
            .on_action(move |_: &Escape, window, cx| {
                escape_search.update(cx, |input, cx| input.clean(window, cx));
            })
            .child(
                Input::new(&self.search)
                    .appearance(false)
                    .small()
                    .cleanable(true)
                    .prefix(
                        Icon::new(IconName::Search)
                            .size_4()
                            .text_color(theme.muted_foreground),
                    ),
            )
            .into_any_element()
    }

    /// 一格键帽徽章（等宽字体 + 细描边 + 轻投影，对齐 Kettu `.k-sc-btn`）。
    pub(crate) fn render_keycap(label: String, mono: SharedString, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let background = settings_card_bg(cx);
        let border = theme.border.alpha(if is_dark { 0.78 } else { 0.82 });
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
            .shadow(vec![box_shadow(
                0.,
                1.,
                0.,
                0.,
                black().opacity(if is_dark { 0.35 } else { 0.08 }),
            )])
            .font_family(mono)
            .text_size(px(SETTINGS_CODE_FONT_SIZE))
            .line_height(px(15.))
            .font_weight(FontWeight(WEIGHT_MEDIUM))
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
            .gap(px(3.))
            .children(
                spec.keycaps()
                    .into_iter()
                    .map(|label| Self::render_keycap(label, mono.clone(), cx)),
            )
            .into_any_element()
    }

    /// 紧凑快捷键行（对齐 Kettu `.k-sc-row`：左侧名称 + 悬浮提示，右侧键帽，带悬停底色）。
    fn render_row(
        index: usize,
        is_last: bool,
        spec: &ShortcutSpec,
        mono: SharedString,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let divider_color = theme.border.alpha(if is_dark { 0.36 } else { 0.42 });
        let hover_bg = theme.muted.alpha(if is_dark { 0.28 } else { 0.38 });
        let keys = Self::render_keys(spec, mono, cx);

        let description = spec.description;

        div()
            .w_full()
            .when(!is_last, |this| {
                this.border_b_1().border_color(divider_color)
            })
            .child(
                h_flex()
                    .id(SharedString::from(format!("sc-row-{index}")))
                    .w_full()
                    .min_h(px(34.))
                    .px(px(6.))
                    .py(px(5.))
                    .mx(px(-6.))
                    .rounded(px(6.))
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .hover(move |style| style.bg(hover_bg))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(description).build(window, cx)
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                            .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                            .text_color(theme.foreground)
                            .child(spec.title),
                    )
                    .child(div().flex_shrink_0().child(keys)),
            )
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

        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let card_bg = settings_card_bg(cx);
        let card_border = theme.border.alpha(if is_dark { 0.55 } else { 0.62 });
        let muted = theme.muted_foreground;
        let search = self.render_search(cx);
        // 分组顺序与静态表分组顺序一致；组内保持静态表顺序。
        let mut row_counter = 0usize;
        let groups: Vec<AnyElement> = ShortcutGroup::ALL
            .iter()
            .filter_map(|group| {
                let specs: Vec<_> = matched
                    .iter()
                    .copied()
                    .filter(|spec| spec.group == *group)
                    .collect();
                if specs.is_empty() {
                    return None;
                }
                let len = specs.len();
                let rows: Vec<AnyElement> = specs
                    .into_iter()
                    .enumerate()
                    .map(|(i, spec)| {
                        let id_idx = row_counter;
                        row_counter += 1;
                        Self::render_row(id_idx, i + 1 == len, spec, mono.clone(), cx)
                    })
                    .collect();
                let group_desc = group.description();
                Some(
                    v_flex()
                        .id(crate::ui::element_id("shortcuts-group", group.key()))
                        .w_full()
                        .gap(px(4.))
                        .child(
                            div()
                                .id(crate::ui::element_id("shortcuts-group-title", group.key()))
                                .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                                .line_height(px(16.))
                                .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                                .text_color(muted)
                                .tooltip(move |window, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new(group_desc)
                                        .build(window, cx)
                                })
                                .child(group.title()),
                        )
                        .child(v_flex().w_full().children(rows))
                        .into_any_element(),
                )
            })
            .collect();

        let body = if groups.is_empty() {
            self.render_empty(&query, motion_enabled, cx)
        } else {
            let mut left_col = Vec::new();
            let mut right_col = Vec::new();
            for (idx, group_el) in groups.into_iter().enumerate() {
                if idx % 2 == 0 {
                    left_col.push(group_el);
                } else {
                    right_col.push(group_el);
                }
            }
            v_flex()
                .w_full()
                .rounded(SETTINGS_GROUP_RADIUS)
                .bg(card_bg)
                .border_1()
                .border_color(card_border)
                .shadow(settings_card_shadow(is_dark))
                .px(px(18.))
                .py(px(16.))
                .child(
                    h_flex()
                        .w_full()
                        .items_start()
                        .gap(px(26.))
                        .child(v_flex().flex_1().min_w_0().gap(px(16.)).children(left_col))
                        .child(v_flex().flex_1().min_w_0().gap(px(16.)).children(right_col)),
                )
                .into_any_element()
        };

        v_flex()
            .id("shortcuts-page")
            .w_full()
            .gap(px(14.))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .text_size(px(SETTINGS_HINT_FONT_SIZE))
                            .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                            .text_color(muted)
                            .child(format!(
                                "共 {} 条全局快捷键 · 悬停可查看完整说明",
                                matched.len()
                            )),
                    )
                    .child(search),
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
