//! 临时「组件预览」设置页（第 11 批 —— 核心高频组件）：
//! 1. **外观模式选择卡**（`settings/appearance_page.rs`）：清零全仓最后一处 `theme.accent` 填充，
//!    对齐 Kettu `settings-appearance.css` 的 `12px` 卡片 + `2px` 主色环 + `8px` 色板预览；
//! 2. **会话提示条 `Block::Notice`**（`shell/workbench/view.rs`）：对齐 Kettu `session/notices.css`
//!    的下沉 `10px` 圆角条、细描边与 `13px` 图标；
//! 3. **侧栏会话行**（`shell/workbench/view.rs`）：对齐 `sidebar.rs` 的 `7px` 圆角与 `0.12` 选中底色。

use gpui_kit::assets::IconName;
use gpui_kit::component::{box_shadow, h_flex, v_flex, ActiveTheme as _, Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app_state::AppState;
use crate::settings::{settings_card_bg, settings_card_shadow};
use crate::theme_bridge;

/// 临时组件展示页（第 11 批）。
pub struct PreviewPage {
    app_state: Entity<AppState>,
    mode_idx: usize,
    active_session: usize,
}

impl PreviewPage {
    /// 创建第 11 批组件预览页。
    pub fn new(app_state: Entity<AppState>, _cx: &mut Context<Self>) -> Self {
        Self {
            app_state,
            mode_idx: 2,
            active_session: 0,
        }
    }

    fn section_header(title: &'static str, note: &'static str, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        v_flex()
            .w_full()
            .gap(px(2.))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(title),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme.muted_foreground)
                    .child(note),
            )
            .into_any_element()
    }

    /// 1. 外观模式卡（`appearance_page.rs`）
    fn render_mode_cards_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let card_bg = settings_card_bg(cx);
        let items = [
            ("跟随系统", true, false),
            ("浅色", false, false),
            ("深色", false, true),
        ];
        let cards = items.iter().enumerate().map(|(i, (label, split, dark))| {
            let selected = self.mode_idx == i;
            let weak = cx.entity().downgrade();
            let mut shadow = settings_card_shadow(is_dark);
            if selected {
                shadow.insert(0, box_shadow(0., 0., 0., 2., theme.primary));
            }
            let swatch = if *split {
                h_flex()
                    .w_full()
                    .h(px(56.))
                    .overflow_hidden()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.border.alpha(0.45))
                    .child(div().flex_1().h_full().bg(gpui::rgb(0xf6f6f7)))
                    .child(div().flex_1().h_full().bg(gpui::rgb(0x161619)))
                    .into_any_element()
            } else {
                div()
                    .w_full()
                    .h(px(56.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.border.alpha(0.45))
                    .bg(if *dark {
                        gpui::rgb(0x161619)
                    } else {
                        gpui::rgb(0xf6f6f7)
                    })
                    .into_any_element()
            };
            v_flex()
                .id(SharedString::from(format!("pv11-mode-{i}")))
                .w(px(148.))
                .gap(px(8.))
                .p(px(10.))
                .rounded(px(12.))
                .border_1()
                .border_color(if selected {
                    theme.primary
                } else {
                    theme.border.alpha(if is_dark { 0.55 } else { 0.62 })
                })
                .bg(card_bg)
                .shadow(shadow)
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mode_idx = i;
                        cx.notify();
                    });
                })
                .child(swatch)
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if selected {
                            theme.foreground
                        } else {
                            theme.muted_foreground
                        })
                        .child(*label),
                )
        });

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "1. 外观模式选择卡（settings/appearance_page.rs）",
                "清零全仓最后一处 theme.accent：12px 卡片 + 2px 主色环 + 8px 预览色板",
                cx,
            ))
            .child(h_flex().w_full().gap(px(12.)).py(px(4.)).children(cards))
            .into_any_element()
    }

    /// 2. 会话提示条（`Block::Notice`）
    fn render_notice_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let notice = h_flex()
            .w_full()
            .gap(px(8.))
            .items_start()
            .px(px(12.))
            .py(px(8.))
            .rounded(px(10.))
            .bg(theme.muted.alpha(if is_dark { 0.34 } else { 0.44 }))
            .border_1()
            .border_color(theme.border.alpha(0.48))
            .child(
                Icon::new(IconName::Info)
                    .with_size(px(13.))
                    .mt(px(2.))
                    .flex_shrink_0()
                    .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .text_color(theme.muted_foreground)
                    .child("已切换到新会话，之前的上下文不会自动带入。"),
            );

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "2. 会话提示条 Block::Notice（shell/workbench/view.rs）",
                "对齐 Kettu notices.css：从裸文字改为下沉 10px 圆角条 + 细描边",
                cx,
            ))
            .child(notice)
            .into_any_element()
    }

    /// 3. 侧栏会话行（精确对齐 Kettu `affect/sidebar.css` + `tokens.css:1101-1105 / 1845-1849`）
    fn render_session_rows_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let row_fg = if is_dark {
            gpui::white().alpha(0.80)
        } else {
            gpui::black().alpha(0.78)
        };
        let active_fg = if is_dark {
            gpui::white().alpha(0.90)
        } else {
            gpui::black().alpha(0.88)
        };
        let hover_bg = if is_dark {
            gpui::white().alpha(0.05)
        } else {
            gpui::black().alpha(0.03)
        };
        let active_bg = if is_dark {
            gpui::white().alpha(0.08)
        } else {
            gpui::black().alpha(0.055)
        };
        let items = [
            (
                "claude-code",
                "对齐 Kettu 第 11 批核心组件",
                Some(theme.primary),
            ),
            ("opencode", "优化 dev 依赖编译速度", None),
            ("codex", "修复 Agents 列表掉帧", Some(theme.warning)),
        ];
        let rows = items.iter().enumerate().map(|(i, (agent_id, title, dot))| {
            let selected = self.active_session == i;
            let weak = cx.entity().downgrade();
            let text_color = if selected { active_fg } else { row_fg };
            h_flex()
                .id(SharedString::from(format!("pv11-session-{i}")))
                .w_full()
                .h(px(30.))
                .px(px(8.))
                .gap(px(8.))
                .items_center()
                .rounded(px(8.))
                .cursor_pointer()
                .when(selected, |el| el.bg(active_bg))
                .hover(move |s| s.bg(hover_bg))
                .on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.active_session = i;
                        cx.notify();
                    });
                })
                .child(
                    div()
                        .size(px(16.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(crate::shell::workbench::agent_icon::agent_icon_for_theme(
                            agent_id,
                            px(14.),
                            text_color,
                        )),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.))
                        .text_color(text_color)
                        .font_weight(if selected {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .child(*title),
                )
                .when_some(*dot, |el, dot_color| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .size(px(6.))
                            .rounded_full()
                            .bg(dot_color),
                    )
                })
        });

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "3. 侧栏会话行（shell/workbench/view.rs）",
                "精确对齐 Kettu：30px 行高、8px 圆角、中性灰选中底色、16px 真实 Agent 图标 + 非空闲尾圆点",
                cx,
            ))
            .child(
                v_flex()
                    .w(px(280.))
                    .p(px(8.))
                    .gap(px(2.))
                    .rounded(px(12.))
                    .bg(settings_card_bg(cx))
                    .border_1()
                    .border_color(theme.border.alpha(if is_dark { 0.55 } else { 0.62 }))
                    .shadow(settings_card_shadow(is_dark))
                    .children(rows),
            )
            .into_any_element()
    }
}

impl Render for PreviewPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let typography = theme_bridge::typography(self.app_state.read(cx).appearance());

        v_flex()
            .id("settings-preview-page")
            .w_full()
            .max_w(px(780.))
            .gap(px(22.))
            .child(
                div()
                    .w_full()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(cx.theme().primary.alpha(0.08))
                    .border_1()
                    .border_color(cx.theme().primary.alpha(0.25))
                    .text_size(px(typography.small_size))
                    .text_color(cx.theme().foreground)
                    .child("临时预览页（第 11 批 · 核心高频组件）：外观模式选择卡、会话提示条与侧栏会话行。"),
            )
            .child(self.render_mode_cards_demo(cx))
            .child(self.render_notice_demo(cx))
            .child(self.render_session_rows_demo(cx))
    }
}
