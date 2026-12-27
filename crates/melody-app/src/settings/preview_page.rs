//! 临时「组件预览」设置页（第 12 批 —— 核心高频组件）：
//! 1. **侧栏项目行 + 会话行树**（`shell/workbench/view.rs`）：精确对齐 Kettu `tokens.css` 与
//!    `affect/sidebar.css`：`30px` 行高、`8px` 圆角、中性灰悬停/选中底色、16px 图标轴对齐；
//! 2. **Git 变更文件列表**（`shell/workbench/context_panel.rs`）：悬停显现行尾操作按钮、
//!    等宽计数胶囊与 `16×16` 柔和状态徽标。

use gpui_kit::assets::IconName;
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _, Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app_state::AppState;
use crate::settings::{settings_card_bg, settings_card_shadow};
use crate::shell::workbench::agent_icon::agent_icon_for_theme;
use crate::theme_bridge::{self, WEIGHT_MEDIUM, WEIGHT_NORMAL, WEIGHT_SEMIBOLD};

/// 临时组件展示页（第 12 批）。
pub struct PreviewPage {
    app_state: Entity<AppState>,
    ws_expanded: bool,
    selected_session: usize,
}

impl PreviewPage {
    /// 创建第 12 批组件预览页。
    pub fn new(app_state: Entity<AppState>, _cx: &mut Context<Self>) -> Self {
        Self {
            app_state,
            ws_expanded: true,
            selected_session: 0,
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

    /// 1. 侧栏项目行 + 会话行树（精确对齐 Kettu `tokens.css:1101-1105 / 1845-1849`）
    fn render_sidebar_tree_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let muted = theme.muted_foreground;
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
        let weak_ws = cx.entity().downgrade();
        let ws_row = h_flex()
            .id("pv12-ws")
            .w_full()
            .h(px(30.))
            .px_2()
            .gap(px(6.))
            .items_center()
            .rounded(px(8.))
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_click(move |_, _, cx| {
                let _ = weak_ws.update(cx, |this, cx| {
                    this.ws_expanded = !this.ws_expanded;
                    cx.notify();
                });
            })
            .child(
                Icon::new(if self.ws_expanded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .with_size(px(12.))
                .text_color(muted),
            )
            .child(
                div()
                    .size(px(16.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(IconName::Folder)
                            .with_size(px(15.))
                            .text_color(muted),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .text_color(row_fg)
                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                    .child("melody-alpha"),
            );

        let sessions = [
            ("claude-code", "对齐侧栏项目与会话行", Some(theme.primary)),
            ("opencode", "Git 文件列表悬停按钮", None),
            ("codex", "排查设置页切换卡顿", Some(theme.warning)),
        ];

        let mut tree = v_flex()
            .w(px(280.))
            .p(px(8.))
            .gap(px(2.))
            .rounded(px(12.))
            .bg(settings_card_bg(cx))
            .border_1()
            .border_color(theme.border.alpha(if is_dark { 0.55 } else { 0.62 }))
            .shadow(settings_card_shadow(is_dark))
            .child(ws_row);

        if self.ws_expanded {
            for (i, (agent_id, title, dot)) in sessions.iter().enumerate() {
                let selected = self.selected_session == i;
                let text_color = if selected { active_fg } else { row_fg };
                let weak = cx.entity().downgrade();
                tree = tree.child(
                    h_flex()
                        .id(SharedString::from(format!("pv12-s-{i}")))
                        .w_full()
                        .h(px(30.))
                        .pl(px(22.))
                        .pr(px(8.))
                        .gap(px(8.))
                        .items_center()
                        .rounded(px(8.))
                        .cursor_pointer()
                        .when(selected, |el| el.bg(active_bg))
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(move |_, _, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.selected_session = i;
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
                                .child(agent_icon_for_theme(agent_id, px(14.), text_color)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(13.))
                                .text_color(text_color)
                                .font_weight(FontWeight(if selected {
                                    WEIGHT_MEDIUM
                                } else {
                                    WEIGHT_NORMAL
                                }))
                                .child(*title),
                        )
                        .when_some(*dot, |el, color| {
                            el.child(div().flex_shrink_0().size(px(6.)).rounded_full().bg(color))
                        }),
                );
            }
        }

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "1. 侧栏项目行 + 会话行树（shell/workbench/view.rs）",
                "30px 行高、8px 圆角、中性灰悬停/选中底色、15px 文件夹与 16px 真实 Agent 图标",
                cx,
            ))
            .child(tree)
            .into_any_element()
    }

    /// 2. Git 变更文件列表（悬停显现行尾操作 + 等宽计数胶囊）
    fn render_git_list_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let files = [
            (
                "M",
                theme.warning,
                "crates/melody-app/src/shell/workbench/view.rs",
            ),
            (
                "M",
                theme.warning,
                "crates/melody-app/src/shell/workbench/context_panel.rs",
            ),
            (
                "A",
                theme.success,
                "crates/melody-app/src/settings/preview_page.rs",
            ),
        ];

        let rows = files.iter().enumerate().map(|(i, (code, color, path))| {
            h_flex()
                .id(SharedString::from(format!("pv12-git-{i}")))
                .group("pv12-git")
                .h(px(28.))
                .w_full()
                .px(px(8.))
                .gap(px(6.))
                .items_center()
                .rounded(px(7.))
                .cursor_pointer()
                .hover(|s| s.bg(theme.foreground.alpha(0.045)))
                .child(
                    div()
                        .flex_shrink_0()
                        .size(px(16.))
                        .rounded(px(4.))
                        .bg(color.alpha(0.14))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(10.5))
                        .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                        .text_color(*color)
                        .child(*code),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.5))
                        .text_color(theme.foreground)
                        .child(*path),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap(px(4.))
                        .opacity(0.0)
                        .group_hover("pv12-git", |s| s.opacity(1.0))
                        .child(
                            Icon::new(IconName::Plus)
                                .with_size(px(12.))
                                .text_color(theme.muted_foreground),
                        )
                        .child(
                            Icon::new(IconName::Undo)
                                .with_size(px(12.))
                                .text_color(theme.muted_foreground),
                        ),
                )
        });

        let card = v_flex()
            .w_full()
            .p(px(8.))
            .gap(px(2.))
            .rounded(px(12.))
            .bg(settings_card_bg(cx))
            .border_1()
            .border_color(theme.border.alpha(if is_dark { 0.55 } else { 0.62 }))
            .shadow(settings_card_shadow(is_dark))
            .child(
                h_flex()
                    .w_full()
                    .px(px(6.))
                    .py(px(4.))
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                            .text_color(theme.muted_foreground)
                            .child("更改"),
                    )
                    .child(
                        div()
                            .px(px(5.))
                            .rounded(px(999.))
                            .bg(theme.muted.alpha(0.32))
                            .font_family(theme.mono_font_family.clone())
                            .text_size(px(10.5))
                            .line_height(px(15.))
                            .text_color(theme.muted_foreground)
                            .child("3"),
                    ),
            )
            .children(rows);

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "2. Git 变更文件列表（shell/workbench/context_panel.rs）",
                "悬停到文件行上才显现 + / 撤销图标，顶部右侧显示等宽计数胶囊",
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
                    .child("临时预览页（第 12 批 · 核心高频组件）：侧栏项目+会话行树与 Git 变更文件列表。"),
            )
            .child(self.render_sidebar_tree_demo(cx))
            .child(self.render_git_list_demo(cx))
    }
}
