//! 临时「组件预览」设置页（第 8 批）：
//! 统一全仓最后几处单层阴影浮层与重置页状态点：
//! 1. `kettu-nav-customize-menu`（`shell/sidebar.rs`）；
//! 2. `bot-overlay-panel`（`shell/mod.rs`）；
//! 3. `workspace-hover-card`（`shell/workbench/workspace_hover.rs`）；
//! 4. `reset_page.rs` 残留备份 `status_dot_badge`。

use gpui_kit::assets::IconName;
use gpui_kit::component::{box_shadow, h_flex, v_flex, ActiveTheme as _, Icon};
use gpui_kit::*;

use crate::app_state::AppState;
use crate::settings::{setting_row, settings_group, status_dot_badge};
use crate::theme_bridge;

/// 临时组件展示页（第 8 批）。
pub struct PreviewPage {
    app_state: Entity<AppState>,
    has_backup: bool,
}

impl PreviewPage {
    /// 创建第 8 批组件预览页。
    pub fn new(app_state: Entity<AppState>, _cx: &mut Context<Self>) -> Self {
        Self {
            app_state,
            has_backup: false,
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

    fn popover_surface(cx: &Context<Self>) -> (Hsla, Hsla, Vec<BoxShadow>) {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let bg: Hsla = if is_dark {
            gpui::rgb(0x1c1c1f).into()
        } else {
            theme.background
        };
        let border = theme.border.alpha(if is_dark { 0.58 } else { 0.64 });
        let shadow = vec![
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
        ];
        (bg, border, shadow)
    }

    fn render_popover_pair(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let (bg, border, shadow) = Self::popover_surface(cx);
        let divider = theme.border.alpha(if is_dark { 0.42 } else { 0.48 });

        let nav_menu = v_flex()
            .w(px(236.))
            .rounded(px(12.))
            .bg(bg)
            .border_1()
            .border_color(border)
            .shadow(shadow.clone())
            .overflow_hidden()
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .px(px(12.))
                    .pt(px(10.))
                    .pb(px(8.))
                    .border_b_1()
                    .border_color(divider)
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child("自定义导航"),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme.primary)
                            .child("恢复默认"),
                    ),
            )
            .child(
                v_flex()
                    .p(px(6.))
                    .gap(px(2.))
                    .child(
                        h_flex()
                            .h(px(30.))
                            .px(px(8.))
                            .gap(px(8.))
                            .items_center()
                            .rounded(px(8.))
                            .child(Icon::new(IconName::LayoutDashboard).size_4())
                            .child(div().text_size(px(13.)).child("总览")),
                    )
                    .child(
                        h_flex()
                            .h(px(30.))
                            .px(px(8.))
                            .gap(px(8.))
                            .items_center()
                            .rounded(px(8.))
                            .bg(theme.muted.alpha(if is_dark { 0.34 } else { 0.46 }))
                            .child(Icon::new(IconName::Package).size_4())
                            .child(div().text_size(px(13.)).child("产物")),
                    ),
            );

        let bot_panel = v_flex()
            .w(px(286.))
            .gap(px(8.))
            .p(px(14.))
            .rounded(px(12.))
            .bg(bg)
            .border_1()
            .border_color(border)
            .shadow(shadow)
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child("Bot 分组菜单"),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme.muted_foreground)
                    .child("已与 shell/mod.rs 另一处 bot-overlay-panel 完全统一为深色 #1c1c1f + 细描边 + 双层柔影。"),
            );

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "1. 统一浮层表面与双层柔影（sidebar.rs + shell/mod.rs）",
                "替换 kettu-nav-customize-menu 与 bot-overlay-panel 最后两处单层旧阴影",
                cx,
            ))
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap(px(18.))
                    .py(px(6.))
                    .child(nav_menu)
                    .child(bot_panel),
            )
            .into_any_element()
    }

    fn render_hover_card_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let (bg, border, _) = Self::popover_surface(cx);
        let card = v_flex()
            .w(px(296.))
            .rounded(px(12.))
            .bg(bg)
            .border_1()
            .border_color(border)
            .shadow(vec![
                box_shadow(0., 14., 36., 0., black().opacity(0.22)),
                box_shadow(0., 2., 8., 0., black().opacity(0.10)),
            ])
            .overflow_hidden()
            .child(
                h_flex()
                    .h(px(38.))
                    .px(px(14.))
                    .items_center()
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(theme.border.alpha(if is_dark { 0.42 } else { 0.48 }))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(theme.muted_foreground)
                            .child("本机 · 这台 Mac"),
                    ),
            )
            .child(
                v_flex()
                    .p(px(14.))
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("melody-alpha"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child("~/Project/Client/melody-alpha"),
                    )
                    .child(
                        div()
                            .pt(px(4.))
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child("1 个 git 仓库 · 双层阴影已对齐"),
                    ),
            );

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "2. 项目悬停卡阴影升级（workspace_hover.rs）",
                "从单层 black(0.18) 升级为 14/36 + 2/8 双层阴影",
                cx,
            ))
            .child(h_flex().w_full().py(px(6.)).child(card))
            .into_any_element()
    }

    fn render_reset_badge_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let weak = cx.entity().downgrade();
        let badge = if self.has_backup {
            status_dot_badge("检测到 config.json.bak（2.4 KB）", theme.warning, cx)
        } else {
            status_dot_badge("没有需要清理的残留备份", theme.success, cx)
        };
        let toggle = div()
            .id("pv8-toggle-backup")
            .px(px(10.))
            .py(px(4.))
            .rounded(px(999.))
            .bg(theme.primary.alpha(0.12))
            .border_1()
            .border_color(theme.primary.alpha(0.32))
            .text_size(px(12.))
            .text_color(theme.primary)
            .cursor_pointer()
            .on_click(move |_, _, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.has_backup = !this.has_backup;
                    cx.notify();
                });
            })
            .child("切换状态");

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "3. 重置页备份状态点（settings/reset_page.rs）",
                "复用共享 status_dot_badge（6px 语义色圆点 + 正文），与通知页一致",
                cx,
            ))
            .child(settings_group(
                "备份与清理",
                None,
                vec![setting_row(
                    "残留备份",
                    "点击右侧按钮切换有/无备份状态",
                    h_flex()
                        .items_center()
                        .gap(px(12.))
                        .child(badge)
                        .child(toggle)
                        .into_any_element(),
                    cx,
                )],
                cx,
            ))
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
                        "临时预览页（第 8 批）：统一全仓最后 3 处单层旧阴影浮层与重置页状态圆点。",
                    ),
            )
            .child(self.render_popover_pair(cx))
            .child(self.render_hover_card_demo(cx))
            .child(self.render_reset_badge_demo(cx))
    }
}
