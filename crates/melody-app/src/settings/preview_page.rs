//! 临时「组件预览」设置页（第 15 批 —— 右栏核心列表与会话高频组件）：
//! 1. **文件树行**（`context_panel.rs`）：对齐 Kettu `.kp-node`（28px 高、7px 圆角、目录弱化、柔和悬浮）；
//! 2. **产物列表行**（`context_panel.rs`）：对齐 Kettu `.kp-node--change`（40px 高、7px 圆角、路径弱化）；
//! 3. **会话看板行**（`context_panel.rs`）：去主色蓝底，中性灰选中/悬浮 + 8px 圆角 + 6px 状态点；
//! 4. **终端列表行**（`context_panel.rs`）：去主色蓝底，中性灰选中/悬浮 + 30px 高 + 8px 圆角；
//! 5. **用户消息气泡与操作条**（`view.rs`）：对齐 Kettu `.ks-user` + `.ks-user__meta`（气泡贴边，操作条在正下方右对齐）；
//! 6. **会话顶栏分支徽章**（`view.rs`）：对齐 Kettu `.ks-chip`（26px 高、7px 圆角、静息无底、悬浮淡灰）。

use std::time::Instant;

use gpui_kit::assets::IconName;
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _, Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app_state::AppState;
use crate::motion::{presence_opacity, PresenceTransition, DURATION_RISE};
use crate::settings::{
    settings_card_bg, settings_card_shadow, SETTINGS_CAPTION_FONT_SIZE,
    SETTINGS_CAPTION_LINE_HEIGHT, SETTINGS_GROUP_RADIUS, SETTINGS_HINT_FONT_SIZE,
    SETTINGS_HINT_LINE_HEIGHT, SETTINGS_ROW_FONT_SIZE, SETTINGS_ROW_LINE_HEIGHT,
};

/// 临时组件展示页（第 15 批）。
pub struct PreviewPage {
    app_state: Entity<AppState>,
    dir_open: bool,
    dir_presence: PresenceTransition,
    active_board: usize,
    active_term: usize,
}

impl PreviewPage {
    /// 创建第 15 批组件预览页。
    pub fn new(app_state: Entity<AppState>, _cx: &mut Context<Self>) -> Self {
        Self {
            app_state,
            dir_open: true,
            dir_presence: PresenceTransition::new(true, DURATION_RISE),
            active_board: 0,
            active_term: 0,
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

    fn card_shell(child: AnyElement, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let card_border = if is_dark {
            gpui::white().alpha(0.08)
        } else {
            gpui::black().alpha(0.07)
        };
        v_flex()
            .w_full()
            .rounded(SETTINGS_GROUP_RADIUS)
            .bg(settings_card_bg(cx))
            .border_1()
            .border_color(card_border)
            .shadow(settings_card_shadow(is_dark))
            .p(px(12.))
            .child(child)
            .into_any_element()
    }

    fn render_file_tree_demo(
        &self,
        mounted: bool,
        progress: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let hover_bg = fg.alpha(0.045);
        let weak = cx.entity().downgrade();

        let mut rows = v_flex().w_full().gap(px(1.));
        rows = rows.child(
            h_flex()
                .id("preview-tree-dir")
                .h(px(28.))
                .w_full()
                .pl(px(8.))
                .pr(px(6.))
                .gap(px(6.))
                .items_center()
                .rounded(px(7.))
                .text_size(px(SETTINGS_ROW_FONT_SIZE))
                .text_color(muted.alpha(0.95))
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg).text_color(fg))
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.dir_open = !this.dir_open;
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
                        .child(
                            Icon::new(IconName::ChevronRight)
                                .with_size(px(11.))
                                .text_color(muted)
                                .rotate(percentage(0.25 * progress.clamp(0.0, 1.0))),
                        ),
                )
                .child("crates/melody-app/src"),
        );

        if mounted {
            let children = [
                ("context_panel.rs", IconName::FileCode, theme.primary),
                ("view.rs", IconName::FileCode, theme.primary),
                ("Cargo.toml", IconName::Braces, theme.warning),
            ];
            let full_h = children.len() as f32 * 29.0;
            let list = v_flex()
                .w_full()
                .gap(px(1.))
                .children(children.into_iter().map(|(name, icon, color)| {
                    h_flex()
                        .h(px(28.))
                        .w_full()
                        .flex_shrink_0()
                        .pl(px(20.))
                        .pr(px(6.))
                        .gap(px(6.))
                        .items_center()
                        .rounded(px(7.))
                        .text_size(px(SETTINGS_ROW_FONT_SIZE))
                        .text_color(fg)
                        .hover(move |s| s.bg(hover_bg))
                        .child(
                            div()
                                .size(px(16.))
                                .flex_shrink_0()
                                .rounded(px(4.))
                                .bg(color.alpha(0.12))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(Icon::new(icon).with_size(px(12.)).text_color(color)),
                        )
                        .child(name)
                }));
            rows = rows.child(if progress >= 0.999 {
                list.into_any_element()
            } else {
                div()
                    .w_full()
                    .flex_shrink_0()
                    .overflow_hidden()
                    .h(px(full_h * progress))
                    .opacity(presence_opacity(progress))
                    .child(list)
                    .into_any_element()
            });
        }
        Self::card_shell(rows.into_any_element(), cx)
    }

    fn render_artifacts_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let hover_bg = fg.alpha(0.045);
        let items = [
            (
                "context_panel.rs",
                "crates/melody-app/src/shell/workbench",
                "194 KB",
                IconName::FileCode,
                theme.primary,
            ),
            (
                "preview_page.rs",
                "crates/melody-app/src/settings",
                "12.4 KB",
                IconName::FileCode,
                theme.primary,
            ),
            (
                "README.md",
                "docs",
                "4.8 KB",
                IconName::FileText,
                theme.success,
            ),
        ];
        let rows = v_flex()
            .w_full()
            .gap(px(2.))
            .children(items.into_iter().map(|(name, folder, size, icon, color)| {
                h_flex()
                    .h(px(40.))
                    .w_full()
                    .px(px(8.))
                    .py(px(4.))
                    .gap(px(6.))
                    .items_center()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .child(
                        div()
                            .size(px(16.))
                            .flex_shrink_0()
                            .rounded(px(4.))
                            .bg(color.alpha(0.12))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(Icon::new(icon).with_size(px(12.)).text_color(color)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(SETTINGS_ROW_FONT_SIZE))
                                    .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                                    .truncate()
                                    .text_color(fg)
                                    .child(name),
                            )
                            .child(
                                div()
                                    .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                                    .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                                    .truncate()
                                    .text_color(muted.alpha(0.8))
                                    .child(folder),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                            .text_color(muted.alpha(0.8))
                            .child(size),
                    )
            }));
        Self::card_shell(rows.into_any_element(), cx)
    }

    fn render_board_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let active_bg = fg.alpha(0.075);
        let hover_bg = fg.alpha(0.045);
        let items = [
            (
                "对齐第 15 批核心组件",
                "melody-alpha",
                "运行中",
                theme.primary,
            ),
            (
                "检查右栏文件树交互",
                "melody-alpha",
                "等待审批",
                theme.warning,
            ),
            ("梳理设置页卡片层级", "kettu-ref", "空闲", muted),
        ];
        let rows = v_flex()
            .w_full()
            .gap(px(2.))
            .children(
                items
                    .into_iter()
                    .enumerate()
                    .map(|(i, (title, ws, status, color))| {
                        let active = self.active_board == i;
                        let weak = cx.entity().downgrade();
                        h_flex()
                            .id(("preview-board-row", i))
                            .w_full()
                            .px(px(8.))
                            .py(px(6.))
                            .gap(px(8.))
                            .items_center()
                            .rounded(px(8.))
                            .cursor_pointer()
                            .when(active, |el| el.bg(active_bg))
                            .hover(move |s| s.bg(hover_bg))
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                let _ = weak.update(cx, |this, cx| {
                                    this.active_board = i;
                                    cx.notify();
                                });
                            })
                            .child(div().size(px(6.)).flex_shrink_0().rounded_full().bg(color))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(1.))
                                    .child(
                                        div()
                                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                                            .truncate()
                                            .text_color(fg)
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                                            .truncate()
                                            .text_color(muted.alpha(0.8))
                                            .child(ws),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                                    .text_color(color)
                                    .child(status),
                            )
                    }),
            );
        Self::card_shell(rows.into_any_element(), cx)
    }

    fn render_terminal_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let active_bg = fg.alpha(0.075);
        let hover_bg = fg.alpha(0.045);
        let items = [("zsh · cargo build", true), ("zsh · git log", false)];
        let rows = v_flex()
            .w_full()
            .gap(px(2.))
            .children(items.into_iter().enumerate().map(|(i, (title, running))| {
                let active = self.active_term == i;
                let weak = cx.entity().downgrade();
                let dot = if running {
                    theme.success
                } else {
                    muted.alpha(0.5)
                };
                h_flex()
                    .id(("preview-term-row", i))
                    .h(px(30.))
                    .w_full()
                    .px(px(8.))
                    .gap(px(6.))
                    .items_center()
                    .rounded(px(8.))
                    .cursor_pointer()
                    .when(active, |el| el.bg(active_bg))
                    .hover(move |s| s.bg(hover_bg))
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.active_term = i;
                            cx.notify();
                        });
                    })
                    .child(Icon::new(IconName::Terminal).size_3().text_color(muted))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                            .text_color(fg)
                            .child(title),
                    )
                    .child(div().size(px(6.)).flex_shrink_0().rounded_full().bg(dot))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                            .text_color(muted)
                            .child(if running { "运行中" } else { "已退出" }),
                    )
            }));
        Self::card_shell(rows.into_any_element(), cx)
    }

    fn render_user_bubble_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let muted = theme.muted_foreground;
        let user_fg = if is_dark {
            gpui::white().alpha(0.90)
        } else {
            gpui::black().alpha(0.88)
        };
        let bubble_bg = if is_dark {
            theme.muted.alpha(0.55)
        } else {
            theme.muted.alpha(0.45)
        };
        let hover_bg = if is_dark {
            gpui::white().alpha(0.06)
        } else {
            gpui::black().alpha(0.04)
        };
        let chip = v_flex()
            .group("preview-user-msg")
            .w_full()
            .items_end()
            .gap(px(2.))
            .child(
                div()
                    .max_w(px(520.))
                    .rounded(px(12.))
                    .bg(bubble_bg)
                    .px(px(14.))
                    .py(px(8.))
                    .text_size(px(14.))
                    .text_color(user_fg)
                    .child("把右栏文件树、产物行、看板行、终端行和用户气泡操作条一起对齐 Kettu。"),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_end()
                    .gap(px(2.))
                    .min_h(px(22.))
                    .opacity(0.35)
                    .group_hover("preview-user-msg", |s| s.opacity(1.))
                    .child(
                        div()
                            .size(px(22.))
                            .rounded(px(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(muted)
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg).text_color(theme.foreground))
                            .child(Icon::new(IconName::Split).with_size(px(13.))),
                    )
                    .child(
                        div()
                            .size(px(22.))
                            .rounded(px(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(muted)
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg).text_color(theme.foreground))
                            .child(Icon::new(IconName::Copy).with_size(px(13.))),
                    ),
            );
        Self::card_shell(chip.into_any_element(), cx)
    }

    fn render_header_chip_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let chip_hover_bg = if is_dark {
            gpui::white().alpha(0.06)
        } else {
            gpui::black().alpha(0.04)
        };
        let bar = h_flex()
            .w_full()
            .h(px(36.))
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(fg)
                    .child("对齐第 15 批核心组件"),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .h(px(26.))
                    .gap(px(5.))
                    .items_center()
                    .rounded(px(7.))
                    .px(px(7.))
                    .text_color(muted)
                    .cursor_pointer()
                    .hover(move |s| s.bg(chip_hover_bg).text_color(fg))
                    .child(Icon::new(IconName::GitBranch).with_size(px(12.)))
                    .child(
                        div()
                            .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                            .child("main"),
                    ),
            )
            .child(div().flex_1())
            .child(
                div()
                    .w(px(1.))
                    .h(px(16.))
                    .mx(px(4.))
                    .bg(theme.border.alpha(0.75)),
            )
            .child(
                Icon::new(IconName::Plus)
                    .with_size(px(15.))
                    .text_color(muted),
            )
            .child(
                Icon::new(IconName::Terminal)
                    .with_size(px(15.))
                    .text_color(muted),
            );
        Self::card_shell(bar.into_any_element(), cx)
    }
}

impl Render for PreviewPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let now = Instant::now();
        self.dir_presence
            .set_open(self.dir_open, now, reduce_motion);
        if self.dir_presence.is_running(now) {
            window.request_animation_frame();
        }
        let dir_mounted = self.dir_open || self.dir_presence.is_mounted(now);
        let dir_progress = self.dir_presence.progress(now);
        let muted = cx.theme().muted_foreground;

        v_flex()
            .id("preview-page")
            .w_full()
            .gap(px(22.))
            .child(
                div()
                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                    .text_color(muted)
                    .child("临时预览页（第 15 批）：共 6 个高频真实组件，改动已同步落地到右栏上下文面板与会话视图。"),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(Self::section_header(
                        "1. 文件树行（context_panel.rs）",
                        "对齐 Kettu .kp-node：28px 行高、7px 圆角、目录文字弱化、柔和悬浮提亮。",
                        cx,
                    ))
                    .child(self.render_file_tree_demo(dir_mounted, dir_progress, cx)),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(Self::section_header(
                        "2. 产物列表行（context_panel.rs）",
                        "对齐 Kettu .kp-node--change：40px 高度、7px 圆角、柔和悬浮。",
                        cx,
                    ))
                    .child(self.render_artifacts_demo(cx)),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(Self::section_header(
                        "3. 会话看板行（context_panel.rs）",
                        "移除 primary 蓝底选中，改为中性灰选中/悬浮 + 8px 圆角 + 6px 状态点（点击可切换选中）。",
                        cx,
                    ))
                    .child(self.render_board_demo(cx)),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(Self::section_header(
                        "4. 终端列表行（context_panel.rs）",
                        "移除 primary 蓝底选中，改为中性灰选中/悬浮 + 30px 行高 + 8px 圆角（点击可切换选中）。",
                        cx,
                    ))
                    .child(self.render_terminal_demo(cx)),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(Self::section_header(
                        "5. 用户消息气泡与操作条（view.rs）",
                        "对齐 Kettu .ks-user + .ks-user__meta：气泡贴右缘，分叉/复制按钮移到气泡正下方右对齐（悬停高亮）。",
                        cx,
                    ))
                    .child(self.render_user_bubble_demo(cx)),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(Self::section_header(
                        "6. 会话顶栏分支徽章（view.rs）",
                        "对齐 Kettu .ks-chip：26px 高、7px 圆角、静息无底、悬浮淡灰 + 1px 细分隔线。",
                        cx,
                    ))
                    .child(self.render_header_chip_demo(cx)),
            )
    }
}
