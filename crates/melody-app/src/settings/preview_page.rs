//! 临时「组件预览」设置页（第 10 批 —— 核心高频组件）：
//! 1. **设置 → Agents 预设卡片**（`settings/agents_page.rs`）：消除双重状态标，改用单一圆点状态 +
//!    12px 圆角白/深 `#1c1c1f` 卡片与双层柔影；
//! 2. **Git 变更 / Diff 卡片**（`shell/workbench/context_panel.rs`）：对齐 Kettu `session/changes.css`
//!    的下沉代码块容器、`30px` 等宽文件名顶栏、以及 `+` / `-` / `@@` 整行语义高亮底色。

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    switch::Switch,
    v_flex, ActiveTheme as _, Icon, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app_state::AppState;
use crate::settings::{
    settings_card_bg, settings_card_shadow, SETTINGS_CAPTION_FONT_SIZE,
    SETTINGS_CAPTION_LINE_HEIGHT, SETTINGS_CODE_FONT_SIZE, SETTINGS_HINT_FONT_SIZE,
    SETTINGS_HINT_LINE_HEIGHT, SETTINGS_ROW_FONT_SIZE, SETTINGS_ROW_LINE_HEIGHT,
};
use crate::theme_bridge::{self, WEIGHT_MEDIUM, WEIGHT_SEMIBOLD};

/// 临时组件展示页（第 10 批）。
pub struct PreviewPage {
    app_state: Entity<AppState>,
    agent_enabled: [bool; 2],
}

impl PreviewPage {
    /// 创建第 10 批组件预览页。
    pub fn new(app_state: Entity<AppState>, _cx: &mut Context<Self>) -> Self {
        Self {
            app_state,
            agent_enabled: [true, false],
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

    /// 1. `settings/agents_page.rs` 预设卡片
    fn render_agents_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let muted = theme.muted_foreground;
        let mono = theme.mono_font_family.clone();
        let card = |idx: usize,
                    name: &'static str,
                    id: &'static str,
                    ready: bool,
                    desc: &'static str| {
            let status_color = if ready { theme.success } else { muted };
            let status_label = if ready { "已就绪" } else { "未找到" };
            let weak = cx.entity().downgrade();
            v_flex()
                .w_full()
                .gap(px(8.))
                .rounded(px(12.))
                .border_1()
                .border_color(theme.border.alpha(if is_dark { 0.52 } else { 0.60 }))
                .bg(settings_card_bg(cx))
                .shadow(settings_card_shadow(is_dark))
                .px(px(16.))
                .py(px(12.))
                .child(
                    h_flex()
                        .w_full()
                        .items_start()
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(3.))
                                .child(
                                    h_flex()
                                        .gap(px(8.))
                                        .items_center()
                                        .child(
                                            div()
                                                .text_size(px(SETTINGS_ROW_FONT_SIZE))
                                                .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                                                .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                                                .child(name),
                                        )
                                        .child(
                                            div()
                                                .font_family(mono.clone())
                                                .text_size(px(SETTINGS_CODE_FONT_SIZE))
                                                .text_color(muted)
                                                .child(id),
                                        )
                                        .child(
                                            h_flex()
                                                .items_center()
                                                .gap(px(5.))
                                                .ml(px(2.))
                                                .child(
                                                    div()
                                                        .size(px(6.))
                                                        .rounded_full()
                                                        .bg(status_color),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                                                        .line_height(px(
                                                            SETTINGS_CAPTION_LINE_HEIGHT,
                                                        ))
                                                        .font_weight(FontWeight(WEIGHT_MEDIUM))
                                                        .text_color(if ready {
                                                            theme.foreground
                                                        } else {
                                                            muted
                                                        })
                                                        .child(status_label),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                        .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                        .text_color(muted)
                                        .child(desc),
                                ),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    Switch::new(SharedString::from(format!("pv10-agent-{idx}")))
                                        .checked(self.agent_enabled[idx])
                                        .on_change(move |checked, _, cx| {
                                            let checked = *checked;
                                            let _ = weak.update(cx, |this, cx| {
                                                this.agent_enabled[idx] = checked;
                                                cx.notify();
                                            });
                                        }),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "pv10-agent-btn-{idx}"
                                    )))
                                    .ghost()
                                    .small()
                                    .label("详情"),
                                ),
                        ),
                )
        };

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "1. 设置 → Agents 预设列表（settings/agents_page.rs）",
                "单张 12px 分组卡片（2 层阴影替代 110 层）+ 细分割线 + 后台 PATH 检测 + 零逐帧重排",
                cx,
            ))
            .child(card(
                0,
                "OpenCode",
                "opencode",
                true,
                "已检测到本机可执行文件，可直接创建会话。",
            ))
            .child(card(
                1,
                "Codex",
                "codex",
                false,
                "未在 PATH 中检测到，安装后点击重新检测即可启用。",
            ))
            .into_any_element()
    }

    /// 2. `context_panel.rs` Git Diff 卡片
    fn render_diff_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let lines = [
            "@@ -592,6 +592,6 @@ fn render_home_composer()",
            " let card = probe(",
            "-    .rounded(px(14.))",
            "+    .rounded(px(16.))",
            "-    .bg(surface.alpha(0.32))",
            "+    .bg(gpui::rgb(0x1c1c1f).into())",
            "     .px(px(14.))",
        ];

        let diff_rows = lines.iter().map(|line| {
            let (color, row_bg) = if line.starts_with('+') {
                (theme.success, Some(theme.success.alpha(0.11)))
            } else if line.starts_with('-') {
                (theme.danger, Some(theme.danger.alpha(0.11)))
            } else if line.starts_with("@@") {
                (theme.primary, Some(theme.primary.alpha(0.08)))
            } else {
                (theme.foreground, None)
            };
            div()
                .w_full()
                .px(px(10.))
                .when_some(row_bg, |this, bg| this.bg(bg))
                .font_family(theme.mono_font_family.clone())
                .text_size(px(12.))
                .line_height(relative(1.65))
                .text_color(color)
                .child(*line)
        });

        let card = v_flex()
            .w_full()
            .overflow_hidden()
            .rounded(px(10.))
            .bg(theme.muted.alpha(if is_dark { 0.40 } else { 0.48 }))
            .border_1()
            .border_color(theme.border.alpha(0.55))
            .child(
                h_flex()
                    .w_full()
                    .h(px(30.))
                    .px(px(10.))
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.border.alpha(0.42))
                    .child(
                        div()
                            .font_family(theme.mono_font_family.clone())
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child("home_composer.rs（工作区）"),
                    )
                    .child(
                        Icon::new(IconName::X)
                            .with_size(px(12.))
                            .text_color(theme.muted_foreground),
                    ),
            )
            .child(v_flex().w_full().py(px(4.)).children(diff_rows));

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "2. Git Diff 变更卡片（shell/workbench/context_panel.rs）",
                "对齐 Kettu changes.css：下沉 10px 圆角容器、30px 文件名顶栏与 +/-/@@ 整行语义高亮",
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
                    .child("临时预览页（第 10 批 · 核心高频组件）：设置 → Agents 预设卡片与 Git Diff 变更视图。"),
            )
            .child(self.render_agents_demo(cx))
            .child(self.render_diff_demo(cx))
    }
}
