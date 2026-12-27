//! 临时「组件预览」设置页：集中展示会话页各组件、不同状态与真实过渡动效，
//! 方便逐项核对与 Kettu 参考实现的对齐度。

use std::time::Instant;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    box_shadow,
    button::{Button, ButtonVariants as _},
    h_flex,
    popover::Popover,
    v_flex, ActiveTheme as _, Icon, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app_state::AppState;
use crate::motion::{
    ease_standard, presence_offset, presence_opacity, transition_id, PresenceTransition,
    DURATION_OPEN, DURATION_STANDARD,
};
use crate::theme_bridge;

/// 工具步骤演示状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DemoToolStatus {
    Running,
    Success,
    Failed,
}

/// 权限审批演示决定。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DemoPermissionDecision {
    AllowedOnce,
    AllowedAlways,
    Denied,
}

/// 输入框演示状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DemoComposerState {
    Empty,
    Ready,
    Running,
}

/// 临时组件展示页实体。
pub struct PreviewPage {
    app_state: Entity<AppState>,
    // 1. 顶栏
    header_has_branch: bool,
    header_menu_open: bool,
    header_menu_presence: PresenceTransition,
    // 2. 思考块 & 消息
    thinking_open: bool,
    thinking_streaming: bool,
    thinking_presence: PresenceTransition,
    user_copied: bool,
    reply_copied: bool,
    // 3. 工具调用（独立步骤 + 展开白卡）
    tool_status: DemoToolStatus,
    tool_open: bool,
    tool_group_open: bool,
    tool_presence: PresenceTransition,
    tool_group_presence: PresenceTransition,
    // 4. 权限审批卡
    permission_destructive: bool,
    permission_decision: Option<DemoPermissionDecision>,
    permission_seq: u64,
    // 5. 结构化提问卡
    question_step: usize,
    question_choice: Option<usize>,
    question_multi: [bool; 3],
    question_submitted: bool,
    // 6. 任务计划 & 子智能体栏
    plan_open: bool,
    subagent_open: bool,
    // 7. 排队栈 & 跳到最新
    queue_open: bool,
    queue_count: usize,
    jump_visible: bool,
    jump_unseen: bool,
    jump_presence: PresenceTransition,
    // 8. 输入框
    composer_state: DemoComposerState,
    composer_full_access: bool,
}

impl PreviewPage {
    /// 创建组件预览页。
    pub fn new(app_state: Entity<AppState>, _cx: &mut Context<Self>) -> Self {
        Self {
            app_state,
            header_has_branch: true,
            header_menu_open: false,
            header_menu_presence: PresenceTransition::new(false, DURATION_STANDARD),
            thinking_open: false,
            thinking_streaming: false,
            thinking_presence: PresenceTransition::new(false, DURATION_OPEN),
            user_copied: false,
            reply_copied: false,
            tool_status: DemoToolStatus::Success,
            tool_open: true,
            tool_group_open: false,
            tool_presence: PresenceTransition::new(true, DURATION_OPEN),
            tool_group_presence: PresenceTransition::new(false, DURATION_OPEN),
            permission_destructive: false,
            permission_decision: None,
            permission_seq: 0,
            question_step: 0,
            question_choice: Some(0),
            question_multi: [true, false, true],
            question_submitted: false,
            plan_open: true,
            subagent_open: true,
            queue_open: false,
            queue_count: 3,
            jump_visible: true,
            jump_unseen: true,
            jump_presence: PresenceTransition::new(true, DURATION_STANDARD),
            composer_state: DemoComposerState::Ready,
            composer_full_access: false,
        }
    }

    fn section_card(
        title: &'static str,
        note: &'static str,
        controls: impl IntoElement,
        body: impl IntoElement,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        v_flex()
            .w_full()
            .gap(px(10.))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        v_flex()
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
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap(px(4.))
                            .items_center()
                            .child(controls),
                    ),
            )
            .child(
                v_flex()
                    .w_full()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme.border.alpha(if is_dark { 0.6 } else { 0.55 }))
                    .bg(if is_dark {
                        theme.background.alpha(0.6)
                    } else {
                        theme.background
                    })
                    .p(px(18.))
                    .gap(px(12.))
                    .child(body),
            )
            .into_any_element()
    }

    fn pill_toggle(
        id: impl Into<ElementId>,
        label: &'static str,
        active: bool,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let weak = cx.entity().downgrade();
        let bg = if active {
            theme.primary.alpha(0.12)
        } else {
            theme.muted.alpha(0.32)
        };
        let fg = if active {
            theme.primary
        } else {
            theme.muted_foreground
        };
        let hover_bg = theme.muted.alpha(0.55);
        div()
            .id(id)
            .h(px(24.))
            .px(px(9.))
            .rounded(px(999.))
            .bg(bg)
            .border_1()
            .border_color(if active {
                theme.primary.alpha(0.35)
            } else {
                theme.border.alpha(0.45)
            })
            .flex()
            .items_center()
            .cursor_pointer()
            .hover(move |style| style.bg(if active { bg } else { hover_bg }))
            .text_size(px(12.))
            .font_weight(if active {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .text_color(fg)
            .on_click(move |_, _, cx| {
                let _ = weak.update(cx, |this, cx| {
                    on_click(this, cx);
                    cx.notify();
                });
            })
            .child(label)
            .into_any_element()
    }

    fn render_header_demo(
        &mut self,
        now: Instant,
        reduce_motion: bool,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.header_menu_presence
            .set_open(self.header_menu_open, now, reduce_motion);
        if self.header_menu_presence.is_running(now) {
            window.request_animation_frame();
        }
        let menu_visible = self.header_menu_open || self.header_menu_presence.is_mounted(now);
        let menu_progress = self.header_menu_presence.progress(now);

        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let chip_hover = theme.muted.alpha(if is_dark { 0.35 } else { 0.45 });
        let weak_menu = cx.entity().downgrade();
        let popover_bg = if is_dark {
            theme.popover
        } else {
            theme.background
        };
        let hover_bg = theme.muted.alpha(if is_dark { 0.36 } else { 0.42 });

        let menu_row =
            |icon: IconName, label: &'static str, shortcut: &'static str, danger: bool| {
                let fg = if danger {
                    theme.danger
                } else {
                    theme.foreground
                };
                let icon_fg = if danger {
                    theme.danger
                } else {
                    theme.muted_foreground
                };
                h_flex()
                    .w_full()
                    .h(px(30.))
                    .px(px(8.))
                    .gap(px(8.))
                    .items_center()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .hover(move |s| {
                        s.bg(if danger {
                            theme.danger.alpha(0.10)
                        } else {
                            hover_bg
                        })
                    })
                    .child(Icon::new(icon).with_size(px(14.)).text_color(icon_fg))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(13.))
                            .text_color(fg)
                            .child(label),
                    )
                    .when(!shortcut.is_empty(), |this| {
                        this.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(theme.muted_foreground.alpha(0.75))
                                .child(shortcut),
                        )
                    })
            };
        let divider = || {
            div()
                .w_full()
                .h(px(1.))
                .my(px(4.))
                .bg(theme.border.alpha(0.55))
        };

        let trigger = Button::new("pv-hdr-chevron").ghost().xsmall().icon(
            Icon::new(IconName::ChevronDown)
                .with_size(px(14.))
                .text_color(if menu_visible {
                    theme.foreground
                } else {
                    theme.muted_foreground
                }),
        );

        let mut menu_popover = Popover::new("pv-hdr-menu-popover")
            .anchor(Anchor::TopLeft)
            .offset(px(6.))
            .appearance(false)
            .overlay_closable(true)
            .open(menu_visible)
            .on_open_change(move |open, _, cx| {
                let open = *open;
                let _ = weak_menu.update(cx, |this, cx| {
                    this.header_menu_open = open;
                    let rm = this.app_state.read(cx).reduce_motion();
                    this.header_menu_presence.set_open(open, Instant::now(), rm);
                    cx.notify();
                });
            })
            .trigger(trigger);

        if menu_visible {
            let opacity = presence_opacity(menu_progress);
            let sh = opacity * opacity * opacity;
            let panel = v_flex()
                .w(px(260.))
                .p(px(6.))
                .rounded(px(12.))
                .bg(popover_bg)
                .border_1()
                .border_color(theme.border.alpha(0.65))
                .shadow(vec![
                    box_shadow(
                        px(0.),
                        px(8.),
                        px(24.),
                        px(0.),
                        gpui::black().alpha(0.14 * sh),
                    ),
                    box_shadow(
                        px(0.),
                        px(2.),
                        px(6.),
                        px(0.),
                        gpui::black().alpha(0.06 * sh),
                    ),
                ])
                .opacity(opacity)
                .relative()
                .top(presence_offset(menu_progress) * -0.5)
                .child(
                    h_flex()
                        .w_full()
                        .px(px(8.))
                        .py(px(8.))
                        .gap(px(10.))
                        .items_center()
                        .child(
                            Icon::new(IconName::Bot)
                                .with_size(px(24.))
                                .text_color(theme.primary),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(1.))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child("Google Antigravity"),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(theme.muted_foreground)
                                        .child("Gemini Helium · 1.8亿 tokens"),
                                ),
                        ),
                )
                .child(divider())
                .child(menu_row(IconName::Pencil, "重命名…", "R", false))
                .child(menu_row(IconName::Split, "从这里另开会话", "F", false))
                .child(menu_row(
                    IconName::GitBranch,
                    "在新 Worktree 中新建会话",
                    "",
                    false,
                ))
                .child(divider())
                .child(menu_row(IconName::FileDown, "导出为 Markdown", "", false))
                .child(menu_row(IconName::Import, "导入会话", "", false))
                .child(divider())
                .child(menu_row(IconName::Archive, "归档", "A", false))
                .child(menu_row(IconName::Trash, "删除…", "⌫", true));
            menu_popover = menu_popover.child(panel);
        }

        let header = h_flex()
            .w_full()
            .h(px(38.))
            .px(px(12.))
            .rounded(px(9.))
            .border_1()
            .border_color(theme.border.alpha(0.55))
            .bg(if is_dark {
                theme.muted.alpha(0.18)
            } else {
                theme.background
            })
            .gap(px(6.))
            .items_center()
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(6.))
                    .items_center()
                    .child(
                        Icon::new(IconName::Bot)
                            .with_size(px(16.))
                            .text_color(theme.primary),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child("了解项目整体结构与背景"),
                    )
                    .child(menu_popover)
                    .when(self.header_has_branch, |this| {
                        this.child(
                            h_flex()
                                .flex_shrink_0()
                                .h(px(24.))
                                .px(px(7.))
                                .gap(px(4.))
                                .items_center()
                                .rounded(px(7.))
                                .hover(move |style| style.bg(chip_hover))
                                .child(
                                    Icon::new(IconName::GitBranch)
                                        .with_size(px(12.))
                                        .text_color(theme.muted_foreground),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(theme.muted_foreground)
                                        .child("main"),
                                ),
                        )
                    }),
            )
            .when(self.header_has_branch, |this| {
                this.child(
                    div()
                        .w(px(1.))
                        .h(px(16.))
                        .mx(px(4.))
                        .bg(theme.border.alpha(0.75)),
                )
            })
            .child(
                h_flex()
                    .gap(px(2.))
                    .items_center()
                    .child(
                        Button::new("pv-hdr-plus")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Plus),
                    )
                    .child(
                        Button::new("pv-hdr-term")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Terminal),
                    )
                    .child(
                        Button::new("pv-hdr-panel")
                            .ghost()
                            .xsmall()
                            .icon(IconName::PanelRight),
                    ),
            );

        let controls = h_flex().gap(px(4.)).child(Self::pill_toggle(
            "pv-hdr-branch",
            "分支芯片",
            self.header_has_branch,
            |this, _| this.header_has_branch = !this.header_has_branch,
            cx,
        ));

        Self::section_card(
            "1. 会话顶栏 SessionHeader（点击 ⌄ 查看展开菜单）",
            "对齐 Kettu 截图：顶部 Agent 信息头 + token 统计 + 分组菜单项 + 快捷键 + 底部红字删除",
            controls,
            header,
            cx,
        )
    }

    fn render_messages_demo(
        &mut self,
        now: Instant,
        reduce_motion: bool,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.thinking_presence
            .set_open(self.thinking_open, now, reduce_motion);
        if self.thinking_presence.is_running(now) {
            window.request_animation_frame();
        }
        let think_mounted = self.thinking_presence.is_mounted(now);
        let think_progress = self.thinking_presence.progress(now);

        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let weak_think = cx.entity().downgrade();
        let weak_ucopy = cx.entity().downgrade();
        let weak_rcopy = cx.entity().downgrade();
        let bubble_bg = theme.muted.alpha(if is_dark { 0.55 } else { 0.45 });
        let card_bg = if is_dark {
            theme.muted.alpha(0.22)
        } else {
            theme.background
        };
        let think_hover = theme.muted.alpha(if is_dark { 0.30 } else { 0.36 });
        let think_shadow = think_progress * think_progress * think_progress;
        let show_think_card = think_mounted || self.thinking_open;

        let user_row = h_flex()
            .group("pv-user")
            .relative()
            .w_full()
            .justify_end()
            .pr(px(28.))
            .child(
                v_flex()
                    .max_w(px(520.))
                    .rounded(px(12.))
                    .bg(bubble_bg)
                    .px(px(14.))
                    .py(px(8.))
                    .text_size(px(14.))
                    .line_height(px(22.))
                    .text_color(theme.foreground)
                    .child("请把工具调用、权限审批卡和排队消息栈都对齐 Kettu，顺便检查一下动效。"),
            )
            .child(
                div()
                    .id("pv-user-copy")
                    .absolute()
                    .right(px(2.))
                    .bottom(px(4.))
                    .size(px(20.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(theme.muted.alpha(0.5)))
                    .opacity(if self.user_copied { 1. } else { 0.55 })
                    .on_click(move |_, _, cx| {
                        let _ = weak_ucopy.update(cx, |this, cx| {
                            this.user_copied = !this.user_copied;
                            cx.notify();
                        });
                    })
                    .child(
                        Icon::new(if self.user_copied {
                            IconName::Check
                        } else {
                            IconName::Copy
                        })
                        .with_size(px(12.))
                        .text_color(if self.user_copied {
                            theme.success
                        } else {
                            theme.muted_foreground
                        }),
                    ),
            );

        let think_block = v_flex()
            .mx(px(-10.))
            .rounded(px(10.))
            .when(show_think_card, |this| {
                this.border_1()
                    .border_color(theme.border.alpha(0.65 * think_progress))
                    .bg(card_bg.alpha(think_progress))
                    .shadow(vec![
                        box_shadow(
                            px(0.),
                            px(1.),
                            px(3.),
                            px(0.),
                            gpui::black().alpha((if is_dark { 0.25 } else { 0.05 }) * think_shadow),
                        ),
                        box_shadow(
                            px(0.),
                            px(0.),
                            px(1.),
                            px(0.),
                            gpui::black().alpha((if is_dark { 0.18 } else { 0.04 }) * think_shadow),
                        ),
                    ])
            })
            .child(
                h_flex()
                    .id("pv-think-head")
                    .w_full()
                    .min_h(px(30.))
                    .px(px(10.))
                    .py(px(4.))
                    .gap(px(8.))
                    .items_center()
                    .rounded(px(10.))
                    .cursor_pointer()
                    .when(!show_think_card, |this| {
                        this.hover(move |s| s.bg(think_hover))
                    })
                    .on_click(move |_, _, cx| {
                        let _ = weak_think.update(cx, |this, cx| {
                            this.thinking_open = !this.thinking_open;
                            cx.notify();
                        });
                    })
                    .child(
                        Icon::new(IconName::ChevronRight)
                            .with_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .rotate(percentage(0.25 * think_progress)),
                    )
                    .child(
                        div()
                            .size(px(18.))
                            .flex_shrink_0()
                            .rounded(px(5.))
                            .bg(card_bg)
                            .border_1()
                            .border_color(theme.border.alpha(0.6))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::Brain)
                                    .with_size(px(11.))
                                    .text_color(theme.muted_foreground),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(theme.foreground)
                            .child(if self.thinking_streaming {
                                "思考中…"
                            } else {
                                "思考"
                            }),
                    )
                    .when(!self.thinking_streaming, |this| {
                        this.child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme.muted_foreground.alpha(0.75))
                                .child("· 2.4s"),
                        )
                    }),
            )
            .when(think_mounted, |this| {
                this.child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .h(px(62.0 * think_progress))
                        .opacity(presence_opacity(think_progress))
                        .child(
                            div()
                                .w_full()
                                .border_t_1()
                                .border_color(theme.border.alpha(0.5))
                                .px(px(12.))
                                .py(px(10.))
                                .text_size(px(12.5))
                                .line_height(px(20.))
                                .text_color(theme.muted_foreground)
                                .child("先读取 Kettu 的 tool-calls.css 与 requests.css，核对独立步骤前导箭头、内联耗时和展开白卡的阴影参数，再同步到 Melody 的工作台组件。"),
                        ),
                )
            });

        let assistant = v_flex()
            .w_full()
            .gap(px(8.))
            .child(think_block)
            .child(
                div()
                    .w_full()
                    .text_size(px(14.))
                    .line_height(px(23.))
                    .text_color(theme.foreground)
                    .child("思考块对齐 Kettu ThoughtStep（无左侧竖线，点击旋转箭头并抬升白卡）；下方复制与分叉改为 28×28 纯图标幽灵方块。"),
            )
            .child(
                h_flex()
                    .w_full()
                    .min_h(px(28.))
                    .ml(px(-6.))
                    .items_center()
                    .child(
                        h_flex()
                            .flex_1()
                            .gap(px(2.))
                            .items_center()
                            .child(
                                div()
                                    .id("pv-reply-copy")
                                    .size(px(28.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(theme.muted.alpha(0.14)))
                                    .on_click(move |_, _, cx| {
                                        let _ = weak_rcopy.update(cx, |this, cx| {
                                            this.reply_copied = !this.reply_copied;
                                            cx.notify();
                                        });
                                    })
                                    .child(
                                        Icon::new(if self.reply_copied {
                                            IconName::Check
                                        } else {
                                            IconName::Copy
                                        })
                                        .with_size(px(15.))
                                        .text_color(if self.reply_copied {
                                            theme.success
                                        } else {
                                            theme.muted_foreground
                                        }),
                                    ),
                            )
                            .child(
                                div()
                                    .size(px(28.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(theme.muted.alpha(0.14)))
                                    .child(
                                        Icon::new(IconName::Split)
                                            .with_size(px(15.))
                                            .text_color(theme.muted_foreground),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground.alpha(0.75))
                            .child("输入 15,405 · 输出 347 · 2.4s"),
                    ),
            );

        let controls = h_flex()
            .gap(px(4.))
            .child(Self::pill_toggle(
                "pv-think-stream",
                "思考中",
                self.thinking_streaming,
                |this, _| this.thinking_streaming = !this.thinking_streaming,
                cx,
            ))
            .child(Self::pill_toggle(
                "pv-think-toggle",
                if self.thinking_open {
                    "收起思考"
                } else {
                    "展开思考"
                },
                self.thinking_open,
                |this, _| this.thinking_open = !this.thinking_open,
                cx,
            ));

        Self::section_card(
            "2. 用户气泡、思考块与回复页脚",
            "思考块对齐 Kettu ThoughtStep（无左侧竖线）；复制/分叉对齐 message-actions.tsx（28×28 纯图标）",
            controls,
            v_flex().w_full().gap(px(14.)).child(user_row).child(assistant),
            cx,
        )
    }

    fn render_tools_demo(
        &mut self,
        now: Instant,
        reduce_motion: bool,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.tool_presence
            .set_open(self.tool_open, now, reduce_motion);
        self.tool_group_presence
            .set_open(self.tool_group_open, now, reduce_motion);
        if self.tool_presence.is_running(now) || self.tool_group_presence.is_running(now) {
            window.request_animation_frame();
        }
        let tool_mounted = self.tool_presence.is_mounted(now);
        let tool_progress = self.tool_presence.progress(now);
        let group_mounted = self.tool_group_presence.is_mounted(now);
        let group_progress = self.tool_group_presence.progress(now);

        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let weak_toggle = cx.entity().downgrade();
        let weak_group = cx.entity().downgrade();
        let card_bg = if is_dark {
            theme.muted.alpha(0.22)
        } else {
            theme.background
        };
        let row_hover = theme.muted.alpha(if is_dark { 0.30 } else { 0.36 });
        let tile_border = theme.border.alpha(0.65);

        let stacked_tile = |icon: IconName, overlap: bool| {
            div()
                .size(px(20.))
                .flex_shrink_0()
                .when(overlap, |el| el.ml(px(-5.)))
                .rounded(px(6.))
                .bg(card_bg)
                .border_1()
                .border_color(tile_border)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(icon)
                        .with_size(px(11.))
                        .text_color(theme.muted_foreground),
                )
        };
        let group = v_flex()
            .w_full()
            .gap(px(2.))
            .child(
                h_flex()
                    .id("pv-tool-group")
                    .min_h(px(30.))
                    .px(px(10.))
                    .mx(px(-10.))
                    .gap(px(8.))
                    .items_center()
                    .rounded(px(10.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(row_hover))
                    .on_click(move |_, _, cx| {
                        let _ = weak_group.update(cx, |this, cx| {
                            this.tool_group_open = !this.tool_group_open;
                            cx.notify();
                        });
                    })
                    .child(
                        Icon::new(IconName::ChevronRight)
                            .with_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .rotate(percentage(0.25 * group_progress)),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .child(stacked_tile(IconName::Brain, false))
                            .child(stacked_tile(IconName::FileText, true))
                            .child(stacked_tile(IconName::Terminal, true)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .text_color(theme.muted_foreground)
                            .child("读取了 command_palette.rs · 运行了 2 条命令 · 编辑了 preview_page.rs"),
                    ),
            )
            .when(group_mounted, |this| {
                this.child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .h(px(60.0 * group_progress))
                        .opacity(presence_opacity(group_progress))
                        .child(
                            h_flex()
                                .w_full()
                                .pl(px(5.))
                                .gap(px(12.))
                                .items_stretch()
                        .child(div().w(px(1.5)).flex_shrink_0().bg(theme.border.alpha(0.65)))
                        .child(
                            v_flex()
                                .flex_1()
                                .gap(px(2.))
                                .child(
                                    h_flex()
                                        .h(px(28.))
                                        .gap(px(8.))
                                        .items_center()
                                        .child(Icon::new(IconName::FileText).with_size(px(12.)).text_color(theme.muted_foreground))
                                        .child(div().text_size(px(13.)).text_color(theme.foreground).child("读取 command_palette.rs"))
                                        .child(div().text_size(px(12.)).text_color(theme.muted_foreground.alpha(0.7)).child("· 0.4s")),
                                )
                                .child(
                                    h_flex()
                                        .h(px(28.))
                                        .gap(px(8.))
                                        .items_center()
                                        .child(Icon::new(IconName::Terminal).with_size(px(12.)).text_color(theme.muted_foreground))
                                        .child(div().text_size(px(13.)).text_color(theme.foreground).child("cargo test -p melody-app"))
                                        .child(div().text_size(px(12.)).text_color(theme.muted_foreground.alpha(0.7)).child("· 0.7s")),
                                ),
                        ),)
                )
            });

        let is_failed = self.tool_status == DemoToolStatus::Failed;
        let is_running = self.tool_status == DemoToolStatus::Running;
        let show_tool_card = tool_mounted || self.tool_open;
        let tool_shadow = tool_progress * tool_progress * tool_progress;
        let tool_card = v_flex()
            .mx(px(-10.))
            .rounded(px(10.))
            .when(show_tool_card, |this| {
                this.border_1()
                    .border_color(theme.border.alpha(0.65 * tool_progress))
                    .bg(card_bg.alpha(tool_progress))
                    .shadow(vec![
                        box_shadow(
                            px(0.),
                            px(1.),
                            px(3.),
                            px(0.),
                            gpui::black().alpha((if is_dark { 0.25 } else { 0.06 }) * tool_shadow),
                        ),
                        box_shadow(
                            px(0.),
                            px(0.),
                            px(1.),
                            px(0.),
                            gpui::black().alpha((if is_dark { 0.18 } else { 0.04 }) * tool_shadow),
                        ),
                    ])
            })
            .child(
                h_flex()
                    .id("pv-tool-toggle")
                    .w_full()
                    .min_h(px(30.))
                    .px(px(10.))
                    .py(px(4.))
                    .gap(px(8.))
                    .items_center()
                    .rounded(px(10.))
                    .cursor_pointer()
                    .when(!show_tool_card, |this| this.hover(move |s| s.bg(row_hover)))
                    .on_click(move |_, _, cx| {
                        let _ = weak_toggle.update(cx, |this, cx| {
                            this.tool_open = !this.tool_open;
                            cx.notify();
                        });
                    })
                    .child(
                        Icon::new(IconName::ChevronRight)
                            .with_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .rotate(percentage(0.25 * tool_progress)),
                    )
                    .child(
                        div()
                            .size(px(18.))
                            .flex_shrink_0()
                            .rounded(px(5.))
                            .bg(card_bg)
                            .border_1()
                            .border_color(theme.border.alpha(0.6))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::Pencil)
                                    .with_size(px(11.))
                                    .text_color(theme.muted_foreground),
                            ),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .text_color(theme.foreground)
                            .child("edit_file · view.rs"),
                    )
                    .when(is_failed, |this| {
                        this.child(
                            div()
                                .h(px(18.))
                                .px(px(6.))
                                .rounded(px(5.))
                                .bg(theme.danger.alpha(0.10))
                                .text_size(px(11.5))
                                .line_height(px(18.))
                                .text_color(theme.danger)
                                .child("失败 · 0.9s"),
                        )
                    })
                    .when(is_running, |this| {
                        this.child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme.primary)
                                .child("· 运行中…"),
                        )
                    })
                    .when(!is_failed && !is_running, |this| {
                        this.child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme.muted_foreground.alpha(0.75))
                                .child("· 0.4s"),
                        )
                    }),
            )
            .when(tool_mounted, |this| {
                this.child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .h(px(96.0 * tool_progress))
                        .opacity(presence_opacity(tool_progress))
                        .child(
                            v_flex()
                                .w_full()
                                .border_t_1()
                                .border_color(theme.border.alpha(0.5))
                                .px(px(12.))
                                .py(px(10.))
                                .gap(px(6.))
                                .font_family(theme.mono_font_family.clone())
                                .text_size(px(12.))
                                .child(
                                    div()
                                        .text_color(theme.primary)
                                        .child("@@ -12311,4 +12311,6 @@"),
                                )
                                .child(
                                    div()
                                        .rounded(px(3.))
                                        .px(px(6.))
                                        .py(px(2.))
                                        .bg(theme.danger.alpha(0.10))
                                        .text_color(theme.danger)
                                        .child("− .bg(theme.muted.alpha(0.18)).border_1()"),
                                )
                                .child(
                                    div()
                                        .rounded(px(3.))
                                        .px(px(6.))
                                        .py(px(2.))
                                        .bg(theme.success.alpha(0.10))
                                        .text_color(theme.success)
                                        .child("+ .when(show_card, |t| t.bg(card_bg).shadow(...))"),
                                ),
                        ),
                )
            });

        let controls = h_flex()
            .gap(px(4.))
            .child(Self::pill_toggle(
                "pv-tool-run",
                "运行中",
                self.tool_status == DemoToolStatus::Running,
                |this, _| this.tool_status = DemoToolStatus::Running,
                cx,
            ))
            .child(Self::pill_toggle(
                "pv-tool-ok",
                "成功",
                self.tool_status == DemoToolStatus::Success,
                |this, _| this.tool_status = DemoToolStatus::Success,
                cx,
            ))
            .child(Self::pill_toggle(
                "pv-tool-fail",
                "失败",
                self.tool_status == DemoToolStatus::Failed,
                |this, _| this.tool_status = DemoToolStatus::Failed,
                cx,
            ));

        Self::section_card(
            "3. 工具调用组与展开白卡 ToolCallCard",
            "叠放图标块折叠行 + 展开/收起双向动画（旋转箭头 0°→90° + 描边阴影与内容淡入位移）",
            controls,
            v_flex().w_full().gap(px(10.)).child(group).child(tool_card),
            cx,
        )
    }

    fn render_permission_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let motion_enabled = !self.app_state.read(cx).reduce_motion();
        let weak_once = cx.entity().downgrade();
        let weak_always = cx.entity().downgrade();
        let weak_deny = cx.entity().downgrade();
        let weak_revoke = cx.entity().downgrade();

        let card_bg: Hsla = if is_dark {
            gpui::rgb(0x1c1c1f).into()
        } else {
            theme.background
        };
        let solid_bg: Hsla = if is_dark {
            gpui::rgb(0xededed).into()
        } else {
            gpui::rgb(0x171717).into()
        };
        let solid_fg: Hsla = if is_dark {
            gpui::rgb(0x111113).into()
        } else {
            gpui::white()
        };

        let content: AnyElement = match self.permission_decision {
            Some(decision) => {
                let (label, color) = match decision {
                    DemoPermissionDecision::AllowedOnce => ("已允许一次", theme.success),
                    DemoPermissionDecision::AllowedAlways => ("已始终允许", theme.success),
                    DemoPermissionDecision::Denied => ("已拒绝", theme.danger),
                };
                h_flex()
                    .w_full()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme.border.alpha(0.6))
                    .bg(theme.muted.alpha(if is_dark { 0.25 } else { 0.32 }))
                    .px(px(14.))
                    .py(px(11.))
                    .gap(px(10.))
                    .items_center()
                    .child(
                        Icon::new(if decision == DemoPermissionDecision::Denied {
                            IconName::X
                        } else {
                            IconName::Check
                        })
                        .with_size(px(15.))
                        .text_color(color),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child(label),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_family(theme.mono_font_family.clone())
                                    .text_color(theme.muted_foreground)
                                    .child(if self.permission_destructive {
                                        "git push --force origin main"
                                    } else {
                                        "cargo test -p melody-app"
                                    }),
                            ),
                    )
                    .child(
                        Button::new("pv-perm-revoke")
                            .ghost()
                            .xsmall()
                            .label("撤销")
                            .on_click(move |_, _, cx| {
                                let _ = weak_revoke.update(cx, |this, cx| {
                                    this.permission_decision = None;
                                    this.permission_seq = this.permission_seq.wrapping_add(1);
                                    cx.notify();
                                });
                            }),
                    )
                    .into_any_element()
            }
            None => v_flex()
                .w_full()
                .rounded(px(12.))
                .border_1()
                .border_color(theme.border.alpha(0.65))
                .bg(card_bg)
                .shadow(vec![
                    box_shadow(
                        px(0.),
                        px(1.),
                        px(2.),
                        px(0.),
                        gpui::black().alpha(if is_dark { 0.35 } else { 0.05 }),
                    ),
                    box_shadow(
                        px(0.),
                        px(1.),
                        px(1.),
                        px(-1.),
                        gpui::black().alpha(if is_dark { 0.22 } else { 0.08 }),
                    ),
                ])
                .overflow_hidden()
                .child(
                    h_flex()
                        .w_full()
                        .px(px(16.))
                        .pt(px(14.))
                        .pb(px(12.))
                        .gap(px(10.))
                        .items_start()
                        .child(
                            div()
                                .size(px(28.))
                                .flex_shrink_0()
                                .rounded(px(7.))
                                .bg(card_bg)
                                .border_1()
                                .border_color(theme.border.alpha(0.65))
                                .shadow(vec![box_shadow(
                                    px(0.),
                                    px(1.),
                                    px(2.),
                                    px(0.),
                                    gpui::black().alpha(0.05),
                                )])
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(IconName::Bot)
                                        .with_size(px(16.))
                                        .text_color(theme.foreground),
                                ),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    h_flex()
                                        .gap(px(4.))
                                        .items_baseline()
                                        .text_size(px(13.))
                                        .child(
                                            div()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.foreground)
                                                .child("OpenCode"),
                                        )
                                        .child(
                                            div()
                                                .text_color(theme.muted_foreground)
                                                .child("请求执行"),
                                        )
                                        .child(
                                            div()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.foreground)
                                                .child("终端命令"),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .gap(px(5.))
                                        .items_center()
                                        .child(
                                            Icon::new(IconName::Terminal)
                                                .with_size(px(12.))
                                                .text_color(theme.muted_foreground),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .font_family(theme.mono_font_family.clone())
                                                .text_size(px(12.))
                                                .text_color(theme.muted_foreground)
                                                .child("~/Project/Client/melody-alpha"),
                                        ),
                                ),
                        )
                        .child(
                            h_flex()
                                .h(px(18.))
                                .px(px(6.))
                                .gap(px(3.))
                                .items_center()
                                .rounded(px(4.))
                                .bg(if self.permission_destructive {
                                    theme.danger.alpha(0.12)
                                } else {
                                    theme.warning.alpha(0.14)
                                })
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if self.permission_destructive {
                                    theme.danger
                                } else {
                                    theme.warning
                                })
                                .child(Icon::new(IconName::TriangleAlert).with_size(px(11.)))
                                .child(if self.permission_destructive {
                                    "破坏性"
                                } else {
                                    "有风险"
                                }),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .border_t_1()
                        .border_color(theme.border.alpha(0.5))
                        .px(px(16.))
                        .py(px(10.))
                        .child(
                            div()
                                .w_full()
                                .rounded(px(8.))
                                .border_1()
                                .border_color(theme.border.alpha(0.5))
                                .bg(theme.muted.alpha(if is_dark { 0.35 } else { 0.42 }))
                                .px(px(12.))
                                .py(px(9.))
                                .font_family(theme.mono_font_family.clone())
                                .text_size(px(12.))
                                .text_color(theme.foreground)
                                .child(if self.permission_destructive {
                                    "$ git push --force origin main"
                                } else {
                                    "$ cargo test -p melody-app"
                                }),
                        ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .border_t_1()
                        .border_color(theme.border.alpha(0.5))
                        .px(px(14.))
                        .py(px(10.))
                        .gap(px(6.))
                        .items_center()
                        .justify_end()
                        .when(self.permission_destructive, |this| {
                            this.child(
                                div()
                                    .flex_1()
                                    .text_size(px(11.5))
                                    .text_color(theme.muted_foreground)
                                    .child("破坏性操作无法始终允许"),
                            )
                        })
                        .child(
                            h_flex()
                                .id("pv-perm-deny")
                                .h(px(28.))
                                .px(px(10.))
                                .gap(px(6.))
                                .items_center()
                                .rounded(px(6.))
                                .cursor_pointer()
                                .hover(move |s| s.bg(theme.danger.alpha(0.08)))
                                .on_click(move |_, _, cx| {
                                    let _ = weak_deny.update(cx, |this, cx| {
                                        this.permission_decision =
                                            Some(DemoPermissionDecision::Denied);
                                        this.permission_seq = this.permission_seq.wrapping_add(1);
                                        cx.notify();
                                    });
                                })
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.danger)
                                        .child("拒绝"),
                                )
                                .child(
                                    div()
                                        .px(px(4.))
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(theme.muted.alpha(0.28))
                                        .text_size(px(10.))
                                        .text_color(theme.muted_foreground)
                                        .child("Esc"),
                                ),
                        )
                        .when(!self.permission_destructive, |this| {
                            this.child(
                                h_flex()
                                    .id("pv-perm-always")
                                    .h(px(28.))
                                    .px(px(10.))
                                    .items_center()
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(theme.success.alpha(0.08)))
                                    .on_click(move |_, _, cx| {
                                        let _ = weak_always.update(cx, |this, cx| {
                                            this.permission_decision =
                                                Some(DemoPermissionDecision::AllowedAlways);
                                            this.permission_seq =
                                                this.permission_seq.wrapping_add(1);
                                            cx.notify();
                                        });
                                    })
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.success)
                                            .child("始终允许"),
                                    ),
                            )
                        })
                        .child(
                            h_flex()
                                .id("pv-perm-once")
                                .h(px(28.))
                                .px(px(10.))
                                .gap(px(6.))
                                .items_center()
                                .rounded(px(6.))
                                .bg(if self.permission_destructive {
                                    card_bg
                                } else {
                                    solid_bg
                                })
                                .when(self.permission_destructive, |this| {
                                    this.border_1().border_color(theme.border.alpha(0.65))
                                })
                                .cursor_pointer()
                                .hover(move |s| {
                                    s.bg(if self.permission_destructive {
                                        theme.danger.alpha(0.08)
                                    } else {
                                        solid_bg.opacity(0.88)
                                    })
                                })
                                .on_click(move |_, _, cx| {
                                    let _ = weak_once.update(cx, |this, cx| {
                                        this.permission_decision =
                                            Some(DemoPermissionDecision::AllowedOnce);
                                        this.permission_seq = this.permission_seq.wrapping_add(1);
                                        cx.notify();
                                    });
                                })
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if self.permission_destructive {
                                            theme.danger
                                        } else {
                                            solid_fg
                                        })
                                        .child("允许一次"),
                                )
                                .child(
                                    div()
                                        .px(px(4.))
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(if self.permission_destructive {
                                            theme.danger.alpha(0.10)
                                        } else {
                                            solid_fg.alpha(0.16)
                                        })
                                        .text_size(px(10.))
                                        .text_color(if self.permission_destructive {
                                            theme.danger
                                        } else {
                                            solid_fg.alpha(0.75)
                                        })
                                        .child(if self.permission_destructive {
                                            "⌘↵"
                                        } else {
                                            "↵"
                                        }),
                                ),
                        ),
                )
                .into_any_element(),
        };

        let animated = if motion_enabled {
            div()
                .w_full()
                .child(content)
                .with_animation(
                    transition_id("pv-perm", "", self.permission_seq),
                    Animation::new(DURATION_STANDARD).with_easing(ease_standard),
                    |el, d| el.opacity(presence_opacity(d)),
                )
                .into_any_element()
        } else {
            content
        };

        let controls = h_flex().gap(px(4.)).child(Self::pill_toggle(
            "pv-perm-dest",
            "破坏性模式",
            self.permission_destructive,
            |this, _| {
                this.permission_destructive = !this.permission_destructive;
                this.permission_decision = None;
                this.permission_seq = this.permission_seq.wrapping_add(1);
            },
            cx,
        ));

        Self::section_card(
            "4. 权限审批卡 PermissionRequest",
            "严格对齐 Kettu permission-request.tsx / requests.css：中性白底、28px 头像方块、顶部右侧风险标签、分隔线、深墨主按钮（破坏性改白底红字）",
            controls,
            animated,
            cx,
        )
    }

    fn render_question_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let weak_step0 = cx.entity().downgrade();
        let weak_step1 = cx.entity().downgrade();
        let weak_next = cx.entity().downgrade();
        let weak_reset = cx.entity().downgrade();
        let card_bg = if is_dark {
            theme.muted.alpha(0.22)
        } else {
            theme.background
        };

        let card: AnyElement = if self.question_submitted {
            h_flex()
                .w_full()
                .rounded(px(10.))
                .border_1()
                .border_color(theme.border.alpha(0.55))
                .bg(theme.muted.alpha(0.25))
                .px(px(12.))
                .py(px(9.))
                .gap(px(8.))
                .items_center()
                .child(
                    Icon::new(IconName::Check)
                        .with_size(px(14.))
                        .text_color(theme.success),
                )
                .child(
                    div()
                        .flex_1()
                        .text_size(px(13.))
                        .text_color(theme.foreground)
                        .child("已提交 2 个回答 · 方案：对齐 Kettu 默认"),
                )
                .child(
                    Button::new("pv-q-reset")
                        .ghost()
                        .xsmall()
                        .label("重置")
                        .on_click(move |_, _, cx| {
                            let _ = weak_reset.update(cx, |this, cx| {
                                this.question_submitted = false;
                                this.question_step = 0;
                                cx.notify();
                            });
                        }),
                )
                .into_any_element()
        } else {
            let options = [
                "对齐 Kettu 默认（推荐）",
                "保留当前 Melody 布局",
                "混合方案",
            ];
            let multi_labels = ["工具调用行", "权限审批卡", "排队消息栈"];
            let mut body = v_flex().w_full().gap(px(6.));
            if self.question_step == 0 {
                for (idx, label) in options.iter().enumerate() {
                    let selected = self.question_choice == Some(idx);
                    let weak_opt = cx.entity().downgrade();
                    body = body.child(
                        h_flex()
                            .id(SharedString::from(format!("pv-q-opt-{idx}")))
                            .w_full()
                            .h(px(36.))
                            .px(px(10.))
                            .gap(px(8.))
                            .items_center()
                            .rounded(px(8.))
                            .cursor_pointer()
                            .bg(if selected {
                                theme.primary.alpha(0.08)
                            } else {
                                gpui::transparent_black()
                            })
                            .hover(move |s| s.bg(theme.muted.alpha(0.35)))
                            .on_click(move |_, _, cx| {
                                let _ = weak_opt.update(cx, |this, cx| {
                                    this.question_choice = Some(idx);
                                    cx.notify();
                                });
                            })
                            .child(
                                div()
                                    .size(px(14.))
                                    .rounded(px(999.))
                                    .border_1()
                                    .border_color(if selected {
                                        theme.primary
                                    } else {
                                        theme.border
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(selected, |el| {
                                        el.child(
                                            div().size(px(7.)).rounded(px(999.)).bg(theme.primary),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(theme.foreground)
                                    .child(*label),
                            ),
                    );
                }
            } else {
                for (idx, label) in multi_labels.iter().enumerate() {
                    let checked = self.question_multi[idx];
                    let weak_m = cx.entity().downgrade();
                    body = body.child(
                        h_flex()
                            .id(SharedString::from(format!("pv-q-multi-{idx}")))
                            .w_full()
                            .h(px(34.))
                            .px(px(10.))
                            .gap(px(8.))
                            .items_center()
                            .rounded(px(8.))
                            .cursor_pointer()
                            .hover(move |s| s.bg(theme.muted.alpha(0.35)))
                            .on_click(move |_, _, cx| {
                                let _ = weak_m.update(cx, |this, cx| {
                                    this.question_multi[idx] = !this.question_multi[idx];
                                    cx.notify();
                                });
                            })
                            .child(
                                div()
                                    .size(px(14.))
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(if checked {
                                        theme.primary
                                    } else {
                                        theme.border
                                    })
                                    .bg(if checked {
                                        theme.primary
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(checked, |el| {
                                        el.child(
                                            Icon::new(IconName::Check)
                                                .with_size(px(10.))
                                                .text_color(theme.primary_foreground),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(theme.foreground)
                                    .child(*label),
                            ),
                    );
                }
            }

            v_flex()
                .w_full()
                .rounded(px(12.))
                .border_1()
                .border_color(theme.border.alpha(0.65))
                .bg(card_bg)
                .shadow(vec![box_shadow(
                    px(0.),
                    px(2.),
                    px(8.),
                    px(0.),
                    gpui::black().alpha(if is_dark { 0.25 } else { 0.05 }),
                )])
                .p(px(14.))
                .gap(px(10.))
                .child(
                    h_flex()
                        .gap(px(4.))
                        .p(px(3.))
                        .rounded(px(8.))
                        .bg(theme.muted.alpha(0.35))
                        .child(
                            div()
                                .id("pv-q-s0")
                                .h(px(24.))
                                .px(px(10.))
                                .rounded(px(6.))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .bg(if self.question_step == 0 {
                                    theme.background
                                } else {
                                    gpui::transparent_black()
                                })
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if self.question_step == 0 {
                                    theme.foreground
                                } else {
                                    theme.muted_foreground
                                })
                                .on_click(move |_, _, cx| {
                                    let _ = weak_step0.update(cx, |this, cx| {
                                        this.question_step = 0;
                                        cx.notify();
                                    });
                                })
                                .child("1. 方案"),
                        )
                        .child(
                            div()
                                .id("pv-q-s1")
                                .h(px(24.))
                                .px(px(10.))
                                .rounded(px(6.))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .bg(if self.question_step == 1 {
                                    theme.background
                                } else {
                                    gpui::transparent_black()
                                })
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if self.question_step == 1 {
                                    theme.foreground
                                } else {
                                    theme.muted_foreground
                                })
                                .on_click(move |_, _, cx| {
                                    let _ = weak_step1.update(cx, |this, cx| {
                                        this.question_step = 1;
                                        cx.notify();
                                    });
                                })
                                .child("2. 范围"),
                        ),
                )
                .child(body)
                .child(
                    h_flex().w_full().justify_end().gap(px(6.)).child(
                        Button::new("pv-q-next")
                            .primary()
                            .small()
                            .label(if self.question_step == 0 {
                                "下一步"
                            } else {
                                "提交回答"
                            })
                            .on_click(move |_, _, cx| {
                                let _ = weak_next.update(cx, |this, cx| {
                                    if this.question_step == 0 {
                                        this.question_step = 1;
                                    } else {
                                        this.question_submitted = true;
                                    }
                                    cx.notify();
                                });
                            }),
                    ),
                )
                .into_any_element()
        };

        Self::section_card(
            "5. 结构化提问卡 QuestionCard",
            "顶部步骤分段切换 + 单选 / 多选行，提交后收起为单行摘要",
            div(),
            card,
            cx,
        )
    }

    fn render_plan_and_subagent_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let weak_plan = cx.entity().downgrade();
        let weak_sub = cx.entity().downgrade();
        let surface = if is_dark {
            theme.muted.alpha(0.22)
        } else {
            theme.background
        };

        let plan = v_flex()
            .w_full()
            .rounded(px(10.))
            .border_1()
            .border_color(theme.border.alpha(0.6))
            .bg(surface)
            .px(px(12.))
            .py(px(7.))
            .gap(px(6.))
            .child(
                h_flex()
                    .id("pv-plan-head")
                    .w_full()
                    .gap(px(6.))
                    .items_center()
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        let _ = weak_plan.update(cx, |this, cx| {
                            this.plan_open = !this.plan_open;
                            cx.notify();
                        });
                    })
                    .child(
                        Icon::new(IconName::Check)
                            .size_3()
                            .text_color(theme.primary),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child("任务计划"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child("1/3"),
                    )
                    .child(div().flex_1())
                    .child(
                        Icon::new(if self.plan_open {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .with_size(px(12.))
                        .text_color(theme.muted_foreground),
                    ),
            )
            .when(self.plan_open, |this| {
                this.child(
                    v_flex()
                        .gap(px(4.))
                        .child(
                            h_flex()
                                .gap(px(8.))
                                .items_center()
                                .child(
                                    Icon::new(IconName::Check)
                                        .size_2()
                                        .text_color(theme.success),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .line_through()
                                        .text_color(theme.muted_foreground.alpha(0.7))
                                        .child("读取 Kettu 参考实现 CSS"),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap(px(8.))
                                .items_center()
                                .child(div().size(px(6.)).rounded_full().bg(theme.primary))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(theme.foreground)
                                        .child("搭建临时组件预览页"),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap(px(8.))
                                .items_center()
                                .child(
                                    div()
                                        .size(px(6.))
                                        .rounded_full()
                                        .border_1()
                                        .border_color(theme.muted_foreground.alpha(0.6)),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(theme.muted_foreground)
                                        .child("逐项核对像素与动效"),
                                ),
                        ),
                )
            });

        let subagent = v_flex()
            .w_full()
            .rounded(px(10.))
            .border_1()
            .border_color(theme.border.alpha(0.6))
            .bg(surface)
            .px(px(12.))
            .py(px(7.))
            .gap(px(6.))
            .child(
                h_flex()
                    .id("pv-sub-head")
                    .w_full()
                    .gap(px(6.))
                    .items_center()
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        let _ = weak_sub.update(cx, |this, cx| {
                            this.subagent_open = !this.subagent_open;
                            cx.notify();
                        });
                    })
                    .child(
                        Icon::new(IconName::Split)
                            .size_3()
                            .text_color(theme.primary),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child("子智能体"),
                    )
                    .child(
                        div()
                            .px(px(5.))
                            .py(px(1.))
                            .rounded(px(4.))
                            .bg(theme.primary.alpha(0.12))
                            .text_size(px(11.))
                            .text_color(theme.primary)
                            .child("1 运行中 / 2"),
                    )
                    .child(div().flex_1())
                    .child(
                        Icon::new(if self.subagent_open {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .with_size(px(12.))
                        .text_color(theme.muted_foreground),
                    ),
            )
            .when(self.subagent_open, |this| {
                this.child(
                    v_flex()
                        .gap(px(4.))
                        .child(
                            h_flex()
                                .gap(px(8.))
                                .items_center()
                                .child(div().size(px(6.)).rounded_full().bg(theme.primary))
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(px(12.5))
                                        .text_color(theme.foreground)
                                        .child("UI 对齐核查 · 正在读取 requests.css"),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap(px(8.))
                                .items_center()
                                .child(div().size(px(6.)).rounded_full().bg(theme.success))
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(px(12.5))
                                        .text_color(theme.muted_foreground)
                                        .child("单测校验 · 13 passed"),
                                ),
                        ),
                )
            });

        Self::section_card(
            "6. 任务计划与子智能体栏",
            "统一 10px 圆角与主色进度圆点（不再使用半透明 accent）",
            div(),
            v_flex().w_full().gap(px(10.)).child(plan).child(subagent),
            cx,
        )
    }

    fn render_queue_and_jump_demo(
        &mut self,
        now: Instant,
        reduce_motion: bool,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.jump_presence
            .set_open(self.jump_visible, now, reduce_motion);
        if self.jump_presence.is_running(now) {
            window.request_animation_frame();
        }
        let jump_mounted = self.jump_presence.is_mounted(now);
        let jump_progress = self.jump_presence.progress(now);

        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let weak_q = cx.entity().downgrade();
        let queue_bg = if is_dark {
            theme.muted.alpha(0.32)
        } else {
            theme.muted.alpha(0.45)
        };
        let messages = [
            "1. 检查暗色模式对比度",
            "2. 对齐工具卡折叠动画",
            "3. 运行 CI 检查清单",
        ];

        let mut stack = v_flex().w_full().items_center().gap(px(4.));
        if self.queue_count > 0 {
            let shown = self.queue_count.min(3);
            let mut inner = v_flex()
                .id("pv-queue-stack")
                .w_full()
                .px(px(14.))
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    let _ = weak_q.update(cx, |this, cx| {
                        this.queue_open = !this.queue_open;
                        cx.notify();
                    });
                });
            if self.queue_open {
                for (i, msg) in messages.iter().take(shown).enumerate() {
                    inner = inner.child(
                        h_flex()
                            .w_full()
                            .h(px(34.))
                            .px(px(12.))
                            .mb(px(4.))
                            .gap(px(8.))
                            .items_center()
                            .rounded(px(10.))
                            .border_1()
                            .border_color(theme.border.alpha(0.6))
                            .bg(theme.background)
                            .shadow(vec![box_shadow(
                                px(0.),
                                px(2.),
                                px(6.),
                                px(0.),
                                gpui::black().alpha(if is_dark { 0.25 } else { 0.05 }),
                            )])
                            .child(
                                div()
                                    .size(px(18.))
                                    .rounded(px(5.))
                                    .bg(queue_bg)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(11.))
                                    .text_color(theme.muted_foreground)
                                    .child(format!("{}", i + 1)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(12.5))
                                    .text_color(theme.foreground)
                                    .child(*msg),
                            ),
                    );
                }
            } else {
                inner = inner.child(
                    h_flex()
                        .w_full()
                        .h(px(34.))
                        .px(px(12.))
                        .gap(px(8.))
                        .items_center()
                        .rounded_t(px(14.))
                        .border_t_1()
                        .border_l_1()
                        .border_r_1()
                        .border_color(theme.border.alpha(0.6))
                        .bg(queue_bg)
                        .child(
                            div()
                                .size(px(18.))
                                .rounded(px(5.))
                                .bg(theme.background)
                                .border_1()
                                .border_color(theme.border.alpha(0.65))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(11.))
                                .text_color(theme.muted_foreground)
                                .child(format!("{}", self.queue_count)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(12.5))
                                .text_color(theme.foreground)
                                .child(messages[0]),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(theme.muted_foreground)
                                .child("点击展开"),
                        ),
                );
            }
            stack = stack.child(inner);
        }

        let jump_opacity = presence_opacity(jump_progress);
        let jump_btn = jump_mounted.then(|| {
            let shadow_alpha = jump_opacity * jump_opacity * jump_opacity;
            div()
                .h(px(34.))
                .when(self.jump_unseen, |el| el.px(px(12.)))
                .when(!self.jump_unseen, |el| el.w(px(34.)))
                .rounded(px(999.))
                .border_1()
                .border_color(theme.border.alpha(0.65))
                .bg(theme.background.alpha(0.96))
                .shadow(vec![box_shadow(
                    px(0.),
                    px(4.),
                    px(12.),
                    px(0.),
                    gpui::black().alpha(0.10 * shadow_alpha),
                )])
                .opacity(jump_opacity)
                .relative()
                .top(presence_offset(jump_progress))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .child(
                    Icon::new(IconName::ArrowDown)
                        .with_size(px(15.))
                        .text_color(if self.jump_unseen {
                            theme.primary
                        } else {
                            theme.foreground
                        }),
                )
                .when(self.jump_unseen, |el| {
                    el.child(div().size(px(6.)).rounded_full().bg(theme.primary))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.primary)
                                .child("新消息"),
                        )
                })
        });

        let composer_mock = self.render_composer_mock(cx);

        let controls = h_flex()
            .gap(px(4.))
            .child(Self::pill_toggle(
                "pv-q-fan",
                if self.queue_open {
                    "收起队列"
                } else {
                    "扇出队列"
                },
                self.queue_open,
                |this, _| this.queue_open = !this.queue_open,
                cx,
            ))
            .child(Self::pill_toggle(
                "pv-jump-vis",
                "跳到最新",
                self.jump_visible,
                |this, _| this.jump_visible = !this.jump_visible,
                cx,
            ))
            .child(Self::pill_toggle(
                "pv-jump-new",
                "未读圆点",
                self.jump_unseen,
                |this, _| this.jump_unseen = !this.jump_unseen,
                cx,
            ));

        Self::section_card(
            "7. 排队消息栈、跳到最新浮钮与底栏输入卡",
            "队列叠在输入框上沿，点击可展开；浮钮带 PresenceTransition 淡入上浮",
            controls,
            v_flex()
                .w_full()
                .gap(px(12.))
                .child(
                    div()
                        .w_full()
                        .h(px(44.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .children(jump_btn),
                )
                .child(v_flex().w_full().child(stack).child(composer_mock)),
            cx,
        )
    }

    fn render_composer_mock(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let weak_mode = cx.entity().downgrade();
        let weak_state = cx.entity().downgrade();

        let (send_bg, send_fg) = match self.composer_state {
            DemoComposerState::Empty => (theme.muted.alpha(0.85), theme.muted_foreground),
            DemoComposerState::Ready => (theme.primary, theme.primary_foreground),
            DemoComposerState::Running => (theme.foreground, theme.background),
        };
        let mode_bg = if self.composer_full_access {
            theme.danger.alpha(0.13)
        } else {
            theme.muted.alpha(0.35)
        };
        let mode_fg = if self.composer_full_access {
            theme.danger
        } else {
            theme.muted_foreground
        };

        v_flex()
            .w_full()
            .gap(px(8.))
            .child(
                v_flex()
                    .w_full()
                    .rounded(px(14.))
                    .border_1()
                    .border_color(if is_dark {
                        theme.border.alpha(0.65)
                    } else {
                        gpui::black().alpha(0.08)
                    })
                    .bg(if is_dark {
                        theme.muted.alpha(0.32)
                    } else {
                        theme.background
                    })
                    .shadow(vec![
                        box_shadow(
                            px(0.),
                            px(1.),
                            px(2.),
                            px(0.),
                            gpui::black().alpha(if is_dark { 0.32 } else { 0.05 }),
                        ),
                        box_shadow(
                            px(0.),
                            px(1.),
                            px(1.),
                            px(-1.),
                            gpui::black().alpha(if is_dark { 0.20 } else { 0.08 }),
                        ),
                    ])
                    .px(px(14.))
                    .py(px(10.))
                    .gap(px(10.))
                    .child(
                        div()
                            .h(px(36.))
                            .text_size(px(14.))
                            .text_color(theme.muted_foreground.alpha(0.7))
                            .child(match self.composer_state {
                                DemoComposerState::Empty => "给 Agent 一条指令，Enter 发送…",
                                DemoComposerState::Ready => "继续对齐权限审批卡和工具调用组",
                                DemoComposerState::Running => "正在执行中，点击右侧墨色按钮停止…",
                            }),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                Button::new("pv-cmp-plus")
                                    .ghost()
                                    .xsmall()
                                    .rounded(px(999.))
                                    .icon(IconName::Plus),
                            )
                            .child(
                                h_flex()
                                    .id("pv-cmp-mode")
                                    .h(px(28.))
                                    .px(px(10.))
                                    .gap(px(5.))
                                    .items_center()
                                    .rounded(px(999.))
                                    .bg(mode_bg)
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        let _ = weak_mode.update(cx, |this, cx| {
                                            this.composer_full_access = !this.composer_full_access;
                                            cx.notify();
                                        });
                                    })
                                    .child(
                                        Icon::new(if self.composer_full_access {
                                            IconName::TriangleAlert
                                        } else {
                                            IconName::Pencil
                                        })
                                        .with_size(px(13.))
                                        .text_color(mode_fg),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(mode_fg)
                                            .child(if self.composer_full_access {
                                                "完全访问"
                                            } else {
                                                "Build"
                                            }),
                                    ),
                            )
                            .child(div().flex_1())
                            .child(
                                h_flex()
                                    .gap(px(4.))
                                    .items_center()
                                    .text_size(px(12.5))
                                    .child(div().text_color(theme.muted_foreground).child("magpie"))
                                    .child(
                                        div()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.primary)
                                            .child("DeepSeek V4.1 Flash"),
                                    )
                                    .child(
                                        div()
                                            .text_color(theme.muted_foreground.alpha(0.75))
                                            .child("· OpenCode Go High"),
                                    )
                                    .child(
                                        Icon::new(IconName::ChevronDown)
                                            .with_size(px(12.))
                                            .text_color(theme.muted_foreground),
                                    ),
                            )
                            .child(
                                div()
                                    .id("pv-cmp-send")
                                    .size(px(30.))
                                    .rounded(px(999.))
                                    .bg(send_bg)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        let _ = weak_state.update(cx, |this, cx| {
                                            this.composer_state = match this.composer_state {
                                                DemoComposerState::Empty => {
                                                    DemoComposerState::Ready
                                                }
                                                DemoComposerState::Ready => {
                                                    DemoComposerState::Running
                                                }
                                                DemoComposerState::Running => {
                                                    DemoComposerState::Empty
                                                }
                                            };
                                            cx.notify();
                                        });
                                    })
                                    .child(
                                        Icon::new(
                                            if self.composer_state == DemoComposerState::Running {
                                                IconName::Square
                                            } else {
                                                IconName::ArrowUp
                                            },
                                        )
                                        .with_size(px(12.))
                                        .text_color(send_fg),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }
}

impl Render for PreviewPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let reduce_motion = self.app_state.read(cx).reduce_motion();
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
                    .child("临时预览页：集中展示会话页各组件的状态、布局与动效。对齐确认后可整体移除。"),
            )
            .child(self.render_header_demo(now, reduce_motion, window, cx))
            .child(self.render_messages_demo(now, reduce_motion, window, cx))
            .child(self.render_tools_demo(now, reduce_motion, window, cx))
            .child(self.render_permission_demo(cx))
            .child(self.render_question_demo(cx))
            .child(self.render_plan_and_subagent_demo(cx))
            .child(self.render_queue_and_jump_demo(now, reduce_motion, window, cx))
    }
}
