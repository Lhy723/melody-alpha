//! 临时「组件预览」设置页（第 13 批 —— 核心高频组件）：
//! 1. **排队消息卡片**（`shell/workbench/view.rs` `render_queued_prompts`）：对齐 Kettu
//!    `affect/composer.css` 的 `.kettu-queue__n` `18×18` 编号徽标、`12px` 圆角实底卡与细描边；
//! 2. **委派子智能体卡片**（`shell/workbench/view.rs` `render_delegation_card`）：
//!    `12px` 白/深 `#1c1c1f` 卡片、双层柔影与 Kettu 6px 圆点状态指示。

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _, Icon, Sizable as _,
};
use gpui_kit::*;

use crate::app_state::AppState;
use crate::settings::{settings_card_bg, settings_card_shadow};
use crate::theme_bridge;

/// 临时组件展示页（第 13 批）。
pub struct PreviewPage {
    app_state: Entity<AppState>,
    delegation_running: bool,
}

impl PreviewPage {
    /// 创建第 13 批组件预览页。
    pub fn new(app_state: Entity<AppState>, _cx: &mut Context<Self>) -> Self {
        Self {
            app_state,
            delegation_running: true,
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

    /// 1. 排队消息卡片（`.kettu-queue__card` + `.kettu-queue__n`）
    fn render_queue_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let card_bg = settings_card_bg(cx);
        let border = if is_dark {
            gpui::white().alpha(0.08)
        } else {
            gpui::black().alpha(0.06)
        };
        let items = ["跑一下 clippy 并修复剩余警告", "把改动总结成简洁的提交说明"];
        let cards = items.iter().enumerate().map(|(i, text)| {
            h_flex()
                .w_full()
                .items_center()
                .gap(px(8.))
                .px(px(12.))
                .py(px(8.))
                .rounded(px(12.))
                .border_1()
                .border_color(border)
                .bg(card_bg)
                .child(
                    div()
                        .flex_shrink_0()
                        .min_w(px(18.))
                        .h(px(18.))
                        .px(px(5.))
                        .rounded(px(6.))
                        .bg(theme.muted.alpha(if is_dark { 0.45 } else { 0.55 }))
                        .border_1()
                        .border_color(if is_dark {
                            gpui::white().alpha(0.10)
                        } else {
                            gpui::black().alpha(0.08)
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.))
                        .line_height(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted_foreground)
                        .child((i + 1).to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.))
                        .text_color(theme.foreground)
                        .child(*text),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme.primary)
                        .child("立即引导"),
                )
                .child(
                    div()
                        .size(px(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .child(
                            Icon::new(IconName::X)
                                .with_size(px(11.))
                                .text_color(theme.muted_foreground),
                        ),
                )
        });

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "1. 排队消息卡片（shell/workbench/view.rs）",
                "对齐 Kettu .kettu-queue__n 18×18 编号徽标 + 12px 实底卡片与细描边",
                cx,
            ))
            .child(v_flex().w_full().gap(px(6.)).children(cards))
            .into_any_element()
    }

    /// 2. 委派子智能体卡片（`render_delegation_card`）
    fn render_delegation_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let weak = cx.entity().downgrade();
        let dot_color = if self.delegation_running {
            theme.primary
        } else {
            theme.success
        };
        let label = if self.delegation_running {
            "运行中"
        } else {
            "已完成"
        };

        let card = v_flex()
            .w_full()
            .rounded(px(12.))
            .border_1()
            .border_color(theme.border.alpha(if is_dark { 0.55 } else { 0.62 }))
            .bg(settings_card_bg(cx))
            .shadow(settings_card_shadow(is_dark))
            .px(px(14.))
            .py(px(12.))
            .gap(px(6.))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(8.))
                    .items_center()
                    .child(
                        Icon::new(IconName::Split)
                            .with_size(px(13.))
                            .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("委派 · Codebase Researcher"),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(5.))
                            .child(div().size(px(6.)).rounded_full().bg(dot_color))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(theme.muted_foreground)
                                    .child(label),
                            ),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("pv13-del-toggle")
                            .ghost()
                            .small()
                            .label("切换状态")
                            .on_click(move |_, _, cx| {
                                let _ = weak.update(cx, |this, cx| {
                                    this.delegation_running = !this.delegation_running;
                                    cx.notify();
                                });
                            }),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(relative(1.4))
                    .text_color(theme.muted_foreground)
                    .child("检索工作区里所有未对齐 Kettu 规范的核心组件与对应 CSS 行号。"),
            );

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "2. 委派子智能体卡片（shell/workbench/view.rs）",
                "12px 圆角白/深 #1c1c1f 卡片 + 双层柔影 + 6px 圆点状态指示",
                cx,
            ))
            .child(card)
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
                    .child(
                        "临时预览页（第 13 批 · 核心高频组件）：排队消息卡片与委派子智能体卡片。",
                    ),
            )
            .child(self.render_queue_demo(cx))
            .child(self.render_delegation_demo(cx))
    }
}
