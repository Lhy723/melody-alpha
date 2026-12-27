//! 临时「组件预览」设置页（第 3 批）：展示提问卡 QuestionCard、
//! 划词引用浮条 SelectionQuote、底部终端抽屉栏 TerminalBar，
//! 以及设置页分段开关与输入行（样式参数与真实 `view.rs` 同步）。

use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    box_shadow,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _, Disableable as _, Icon, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app_state::AppState;
use crate::motion::{
    ease_standard, transition_id, InterruptibleTransition, DURATION_GLIDE, DURATION_OPEN,
};
use crate::theme_bridge;

/// 临时组件展示页（第 3 批）。
pub struct PreviewPage {
    app_state: Entity<AppState>,
    // 1. 提问卡 QuestionCard
    q_step: usize,
    q_dir: f32,
    q_selected: usize,
    q_seq: u64,
    // 2. 划词引用浮条 SelectionQuote
    quote_visible: bool,
    quote_seq: u64,
    // 3. 底部终端抽屉栏 TerminalBar
    term_tab: usize,
    term_tab_indicator: InterruptibleTransition,
    term_open: bool,
    // 4. 设置页分段与开关
    seg_idx: usize,
    seg_indicator: InterruptibleTransition,
    switch_on: bool,
    switch_progress: InterruptibleTransition,
}

impl PreviewPage {
    /// 创建第 3 批组件预览页。
    pub fn new(app_state: Entity<AppState>, _cx: &mut Context<Self>) -> Self {
        Self {
            app_state,
            q_step: 0,
            q_dir: 1.0,
            q_selected: 0,
            q_seq: 0,
            quote_visible: true,
            quote_seq: 0,
            term_tab: 0,
            term_tab_indicator: InterruptibleTransition::new(0.0, DURATION_GLIDE),
            term_open: true,
            seg_idx: 1,
            seg_indicator: InterruptibleTransition::new(1.0, DURATION_GLIDE),
            switch_on: true,
            switch_progress: InterruptibleTransition::new(1.0, Duration::from_millis(160)),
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

    /// 1. 提问卡 QuestionCard（同步真实 `view.rs:9427-9755`）
    fn render_question_demo(&self, reduce_motion: bool, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let card_bg: Hsla = if is_dark {
            gpui::rgb(0x1c1c1f).into()
        } else {
            theme.background
        };
        let primary = theme.primary;
        let border = theme.border;
        let surface = theme.muted;
        let muted = theme.muted_foreground;
        let fg = theme.foreground;

        let steps = [
            (
                "选择提交范围",
                "本批变更包含 3 个模块，请选择要纳入 commit 的内容",
                [
                    ("仅 UI 样式与动效对齐", "保留现有后端行为不变"),
                    ("同时修复 clippy 警告", "顺带清理 workspace_hover.rs 单测"),
                    ("跳过暂存，继续下一批", "保持当前工作区改动"),
                ],
            ),
            (
                "选择验证方式",
                "提交前是否运行完整 macOS 校验流程？",
                [
                    ("定向单测 + clippy（推荐）", "约 20s，快速覆盖改动面"),
                    ("完整 workspace 测试", "约 90s，覆盖所有 crate"),
                    ("仅检查编译", "最快，适合原型迭代"),
                ],
            ),
        ];
        let (title, msg, opts) = steps[self.q_step];

        let mut step_bars = h_flex().items_center().gap(px(3.));
        for i in 0..steps.len() {
            let weak_s = cx.entity().downgrade();
            step_bars = step_bars.child(
                div()
                    .id(SharedString::from(format!("pv-q-step-{i}")))
                    .w(px(12.))
                    .h(px(8.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        let _ = weak_s.update(cx, |this, cx| {
                            if this.q_step != i {
                                this.q_dir = if i >= this.q_step { 1.0 } else { -1.0 };
                                this.q_step = i;
                                this.q_selected = 0;
                                this.q_seq = this.q_seq.wrapping_add(1);
                                cx.notify();
                            }
                        });
                    })
                    .child(
                        div()
                            .w_full()
                            .h(px(3.))
                            .rounded_full()
                            .bg(if i <= self.q_step {
                                primary
                            } else {
                                border.alpha(0.7)
                            }),
                    ),
            );
        }

        let head = h_flex()
            .w_full()
            .gap_2()
            .items_center()
            .child(
                div()
                    .flex_shrink_0()
                    .size(px(26.))
                    .rounded(px(7.))
                    .bg(surface.alpha(0.45))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(IconName::MessageCircleReply)
                            .with_size(px(14.))
                            .text_color(primary),
                    ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(fg)
                            .child(title),
                    )
                    .child(div().text_size(px(12.)).text_color(muted).child(msg)),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_2()
                    .items_center()
                    .child(div().text_size(px(12.)).text_color(muted).child(format!(
                        "问题 {}/{}",
                        self.q_step + 1,
                        steps.len()
                    )))
                    .child(step_bars),
            );

        let mut opt_list = v_flex().w_full().gap(px(5.));
        for (i, (label, desc)) in opts.iter().enumerate() {
            let selected = self.q_selected == i;
            let weak_o = cx.entity().downgrade();
            opt_list = opt_list.child(
                h_flex()
                    .id(SharedString::from(format!("pv-q-opt-{i}")))
                    .w_full()
                    .gap_2()
                    .items_start()
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if selected {
                        primary.alpha(0.45)
                    } else {
                        border.alpha(0.55)
                    })
                    .bg(if selected {
                        primary.alpha(0.10)
                    } else {
                        surface.alpha(0.10)
                    })
                    .cursor_pointer()
                    .hover(move |s| {
                        s.bg(if selected {
                            primary.alpha(0.12)
                        } else {
                            surface.alpha(0.32)
                        })
                    })
                    .on_click(move |_, _, cx| {
                        let _ = weak_o.update(cx, |this, cx| {
                            this.q_selected = i;
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .mt(px(2.))
                            .size(px(14.))
                            .rounded_full()
                            .border_1()
                            .border_color(if selected { primary } else { border })
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(selected, |el| {
                                el.child(div().size(px(6.)).rounded_full().bg(primary))
                            }),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(if selected {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(fg)
                                    .child(*label),
                            )
                            .child(div().text_size(px(11.5)).text_color(muted).child(*desc)),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(muted)
                            .child(format!("{}", i + 1)),
                    ),
            );
        }

        let q_dir = self.q_dir;
        let body_el = if reduce_motion {
            opt_list.into_any_element()
        } else {
            div()
                .w_full()
                .overflow_hidden()
                .child(opt_list.with_animation(
                    transition_id("pv-q-step-body", "", self.q_seq),
                    Animation::new(DURATION_OPEN).with_easing(ease_standard),
                    move |this, delta| {
                        this.opacity(delta)
                            .relative()
                            .left(px(14.0 * q_dir * (1.0 - delta)))
                    },
                ))
                .into_any_element()
        };

        let weak_back = cx.entity().downgrade();
        let weak_next = cx.entity().downgrade();
        let card = v_flex()
            .w_full()
            .rounded(px(12.))
            .border_1()
            .border_color(border.alpha(0.65))
            .bg(card_bg)
            .shadow(vec![
                box_shadow(px(0.), px(6.), px(18.), px(0.), black().opacity(0.08)),
                box_shadow(px(0.), px(1.), px(3.), px(0.), black().opacity(0.04)),
            ])
            .px(px(14.))
            .py(px(12.))
            .gap(px(10.))
            .child(head)
            .child(body_el)
            .child(
                h_flex()
                    .w_full()
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(border.alpha(0.45))
                    .justify_between()
                    .child(
                        Button::new("pv-q-back")
                            .ghost()
                            .small()
                            .label("上一步")
                            .disabled(self.q_step == 0)
                            .on_click(move |_, _, cx| {
                                let _ = weak_back.update(cx, |this, cx| {
                                    this.q_dir = -1.0;
                                    this.q_step = 0;
                                    this.q_selected = 0;
                                    this.q_seq = this.q_seq.wrapping_add(1);
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        Button::new("pv-q-next")
                            .primary()
                            .small()
                            .label(if self.q_step + 1 == steps.len() {
                                "提交"
                            } else {
                                "下一步"
                            })
                            .on_click(move |_, _, cx| {
                                let _ = weak_next.update(cx, |this, cx| {
                                    let next = (this.q_step + 1) % steps.len();
                                    this.q_dir = if next >= this.q_step { 1.0 } else { -1.0 };
                                    this.q_step = next;
                                    this.q_selected = 0;
                                    this.q_seq = this.q_seq.wrapping_add(1);
                                    cx.notify();
                                });
                            }),
                    ),
            );

        Self::section_card(
            "1. 提问卡 QuestionCard（同步 view.rs）",
            "中性白 / #1c1c1f 圆角 12px 卡片 + 双层阴影 + 26px 图标方框 + 步骤切换过渡",
            div(),
            card,
            cx,
        )
    }

    /// 2. 划词引用浮条 SelectionQuote（同步 view.rs:9214）
    fn render_quote_demo(&self, reduce_motion: bool, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let card_bg: Hsla = if is_dark {
            gpui::rgb(0x1c1c1f).into()
        } else {
            theme.background
        };
        let pill = h_flex()
            .items_center()
            .gap_2()
            .rounded(px(999.))
            .border_1()
            .border_color(theme.border.alpha(0.65))
            .bg(card_bg)
            .shadow(vec![
                box_shadow(px(0.), px(8.), px(24.), px(0.), black().opacity(0.14)),
                box_shadow(px(0.), px(2.), px(6.), px(0.), black().opacity(0.06)),
            ])
            .px(px(10.))
            .py(px(5.))
            .child(
                Icon::new(IconName::MessageCircleReply)
                    .with_size(px(12.))
                    .text_color(theme.primary),
            )
            .child(
                div()
                    .max_w(px(320.))
                    .truncate()
                    .text_size(px(11.5))
                    .text_color(theme.foreground)
                    .child("助手 · 使用 GlideTransition 让高亮药丸丝滑滑行…"),
            )
            .child(
                Button::new("pv-quote-apply")
                    .primary()
                    .xsmall()
                    .label("引用到输入框"),
            )
            .child(
                Button::new("pv-quote-cancel")
                    .ghost()
                    .xsmall()
                    .label("取消"),
            );

        let body = if !self.quote_visible {
            div()
                .text_size(px(12.))
                .text_color(theme.muted_foreground)
                .child("已隐藏，点击右上角按钮重播入场")
                .into_any_element()
        } else if reduce_motion {
            pill.into_any_element()
        } else {
            pill.with_animation(
                transition_id("pv-quote-enter", "", self.quote_seq),
                Animation::new(DURATION_OPEN).with_easing(ease_standard),
                |this, delta| this.opacity(delta).relative().top(px(8.0 * (1.0 - delta))),
            )
            .into_any_element()
        };

        let controls = Self::pill_toggle(
            "pv-quote-replay",
            if self.quote_visible {
                "重播浮入"
            } else {
                "显示浮条"
            },
            self.quote_visible,
            |this, _| {
                this.quote_visible = true;
                this.quote_seq = this.quote_seq.wrapping_add(1);
            },
            cx,
        );

        Self::section_card(
            "2. 划词引用浮条 SelectionQuote（同步 view.rs）",
            "胶囊圆角 + 双层浮层阴影 + 淡入微升",
            controls,
            h_flex().w_full().justify_center().py(px(8.)).child(body),
            cx,
        )
    }

    /// 3. 底部终端抽屉栏 TerminalBar（同步 view.rs:12390-12495）
    fn render_terminal_demo(
        &mut self,
        now: Instant,
        reduce_motion: bool,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.term_tab_indicator
            .retarget(self.term_tab as f32, now, reduce_motion);
        if self.term_tab_indicator.is_running(now) {
            window.request_animation_frame();
        }
        let pos = self.term_tab_indicator.value_at(now);
        let theme = cx.theme();
        let primary = theme.primary;
        let border = theme.border.alpha(0.5);
        let hover = theme.muted.alpha(0.45);
        const TAB_W: f32 = 82.0;

        let tab_names = ["zsh · main", "cargo watch"];
        let mut tabs = h_flex().relative().h_full().items_center().child(
            div()
                .absolute()
                .left(px(pos * TAB_W))
                .top(px(5.))
                .w(px(TAB_W - 4.))
                .h(px(24.))
                .rounded(px(6.))
                .bg(primary.alpha(0.12)),
        );
        for (i, name) in tab_names.iter().enumerate() {
            let selected = self.term_tab == i;
            let weak_t = cx.entity().downgrade();
            tabs = tabs.child(
                div()
                    .id(SharedString::from(format!("pv-term-tab-{i}")))
                    .w(px(TAB_W))
                    .h(px(24.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .font_weight(if selected {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if selected {
                        primary
                    } else {
                        theme.muted_foreground
                    })
                    .hover(move |s| s.text_color(theme.foreground))
                    .on_click(move |_, _, cx| {
                        let _ = weak_t.update(cx, |this, cx| {
                            this.term_tab = i;
                            cx.notify();
                        });
                    })
                    .child(*name),
            );
        }

        let bar = v_flex()
            .w_full()
            .rounded(px(10.))
            .border_1()
            .border_color(border)
            .overflow_hidden()
            .child(
                div()
                    .id("pv-term-handle")
                    .w_full()
                    .h(px(4.))
                    .cursor_row_resize()
                    .hover(move |s| s.bg(primary.alpha(0.55))),
            )
            .child(
                h_flex()
                    .w_full()
                    .h(px(34.))
                    .px(px(10.))
                    .items_center()
                    .border_b_1()
                    .border_color(border)
                    .child(tabs)
                    .child(div().flex_1())
                    .child(
                        Button::new("pv-term-new")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Plus).size_3()),
                    ),
            )
            .when(self.term_open, |el| {
                el.child(
                    div()
                        .w_full()
                        .px(px(12.))
                        .py(px(10.))
                        .bg(hover.alpha(0.25))
                        .font_family(theme.mono_font_family.clone())
                        .text_size(px(12.))
                        .text_color(theme.muted_foreground)
                        .child(if self.term_tab == 0 {
                            "$ cargo test -p melody-app  # 51 passed"
                        } else {
                            "Watching crates/melody-app/src..."
                        }),
                )
            });

        let controls = Self::pill_toggle(
            "pv-term-toggle",
            if self.term_open {
                "收起抽屉"
            } else {
                "展开抽屉"
            },
            self.term_open,
            |this, _| this.term_open = !this.term_open,
            cx,
        );

        Self::section_card(
            "3. 底部终端抽屉栏 TerminalBar（同步 view.rs）",
            "修复拖拽条 hover 与选中 Tab 之前因 theme.accent 导致的隐形高亮；悬停顶缘试拖拽条",
            controls,
            bar,
            cx,
        )
    }

    /// 4. 设置页分段与开关控件
    fn render_controls_demo(
        &mut self,
        now: Instant,
        reduce_motion: bool,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.seg_indicator
            .retarget(self.seg_idx as f32, now, reduce_motion);
        self.switch_progress
            .retarget(if self.switch_on { 1.0 } else { 0.0 }, now, reduce_motion);
        if self.seg_indicator.is_running(now) || self.switch_progress.is_running(now) {
            window.request_animation_frame();
        }
        let seg_pos = self.seg_indicator.value_at(now);
        let sw_t = self.switch_progress.value_at(now);
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        const SEG_W: f32 = 58.0;

        let mut seg = h_flex()
            .relative()
            .p(px(2.))
            .rounded(px(8.))
            .bg(theme.muted.alpha(if is_dark { 0.35 } else { 0.45 }))
            .child(
                div()
                    .absolute()
                    .left(px(2.0 + seg_pos * SEG_W))
                    .top(px(2.))
                    .w(px(SEG_W))
                    .h(px(24.))
                    .rounded(px(6.))
                    .bg(if is_dark {
                        gpui::rgb(0x27272a).into()
                    } else {
                        theme.background
                    })
                    .shadow(vec![box_shadow(
                        px(0.),
                        px(1.),
                        px(2.),
                        px(0.),
                        black().opacity(0.08),
                    )]),
            );
        for (i, label) in ["浅色", "跟随", "深色"].iter().enumerate() {
            let active = self.seg_idx == i;
            let weak_s = cx.entity().downgrade();
            seg = seg.child(
                div()
                    .id(SharedString::from(format!("pv-seg-{i}")))
                    .w(px(SEG_W))
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_size(px(12.))
                    .font_weight(if active {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if active {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .on_click(move |_, _, cx| {
                        let _ = weak_s.update(cx, |this, cx| {
                            this.seg_idx = i;
                            cx.notify();
                        });
                    })
                    .child(*label),
            );
        }

        let weak_sw = cx.entity().downgrade();
        let sw_track_bg = theme.muted.alpha(0.55).blend(theme.primary.opacity(sw_t));
        let switch = div()
            .id("pv-switch")
            .w(px(36.))
            .h(px(20.))
            .rounded_full()
            .bg(sw_track_bg)
            .p(px(2.))
            .cursor_pointer()
            .on_click(move |_, _, cx| {
                let _ = weak_sw.update(cx, |this, cx| {
                    this.switch_on = !this.switch_on;
                    cx.notify();
                });
            })
            .child(
                div()
                    .size(px(16.))
                    .rounded_full()
                    .bg(gpui::white())
                    .shadow(vec![box_shadow(
                        px(0.),
                        px(1.),
                        px(2.),
                        px(0.),
                        black().opacity(0.18),
                    )])
                    .relative()
                    .left(px(16.0 * sw_t)),
            );

        Self::section_card(
            "4. 设置页通用控件（Segmented / Switch）",
            "滑行分段胶囊 + 160ms 顺滑开关",
            div(),
            h_flex()
                .w_full()
                .justify_between()
                .items_center()
                .child(seg)
                .child(switch),
            cx,
        )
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
                    .child("临时预览页（第 3 批）：提问卡 QuestionCard、划词引用浮条 SelectionQuote、底部终端抽屉栏 TerminalBar 与设置页通用控件。"),
            )
            .child(self.render_question_demo(reduce_motion, cx))
            .child(self.render_quote_demo(reduce_motion, cx))
            .child(self.render_terminal_demo(now, reduce_motion, window, cx))
            .child(self.render_controls_demo(now, reduce_motion, window, cx))
    }
}
