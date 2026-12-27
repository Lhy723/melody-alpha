//! 临时「组件预览」设置页（第 5 批）：展示首次启动引导页（已修复 theme.accent）、
//! 全局消息搜索弹窗（-6px 轻落 / 280ms / 48px 输入行 + ↩ + 键帽芯片）、
//! 以及设置页 Kettu 表单控件规范。

use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    box_shadow,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _, Icon, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app_state::AppState;
use crate::motion::{ease_standard, transition_id, InterruptibleTransition, DURATION_OPEN};
use crate::theme_bridge;

/// 临时组件展示页（第 5 批）。
pub struct PreviewPage {
    app_state: Entity<AppState>,
    // 1. 首次启动引导页
    ob_step: usize,
    ob_step_anim: InterruptibleTransition,
    ob_body_height: InterruptibleTransition,
    ob_dir: f32,
    ob_seq: u64,
    // 2. 消息搜索弹窗重播
    search_seq: u64,
    search_selected: usize,
    // 3. 设置页表单行
    set_switch: bool,
    set_switch_t: InterruptibleTransition,
}

impl PreviewPage {
    /// 创建第 5 批组件预览页。
    pub fn new(app_state: Entity<AppState>, _cx: &mut Context<Self>) -> Self {
        Self {
            app_state,
            ob_step: 0,
            ob_step_anim: InterruptibleTransition::new(0.0, DURATION_OPEN),
            ob_body_height: InterruptibleTransition::new(134.0, DURATION_OPEN),
            ob_dir: 1.0,
            ob_seq: 0,
            search_seq: 0,
            search_selected: 0,
            set_switch: true,
            set_switch_t: InterruptibleTransition::new(1.0, Duration::from_millis(160)),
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

    /// 1. 首次启动引导页 Onboarding（同步修复 7 处 `theme.accent` → `theme.primary`）
    fn render_onboarding_demo(
        &mut self,
        now: Instant,
        reduce_motion: bool,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let target_h = match self.ob_step {
            0 => 134.0,
            1 => 172.0,
            _ => 86.0,
        };
        self.ob_step_anim
            .retarget(self.ob_step as f32, now, reduce_motion);
        self.ob_body_height.retarget(target_h, now, reduce_motion);
        if self.ob_step_anim.is_running(now) || self.ob_body_height.is_running(now) {
            window.request_animation_frame();
        }
        let step_pos = self.ob_step_anim.value_at(now);
        let body_h = self.ob_body_height.value_at(now);
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let card_bg: Hsla = if is_dark {
            gpui::rgb(0x1c1c1f).into()
        } else {
            theme.background
        };
        let mut bars = h_flex().items_center().gap(px(6.));
        for i in 0..3 {
            let weight = (1.0 - (step_pos - i as f32).abs()).clamp(0.0, 1.0);
            let w = 18.0 + 11.0 * weight;
            let col = if i == self.ob_step {
                theme.primary
            } else if i < self.ob_step {
                theme.foreground.alpha(0.34)
            } else {
                theme.border
            };
            let weak_b = cx.entity().downgrade();
            bars = bars.child(
                div()
                    .id(SharedString::from(format!("pv-ob-bar-{i}")))
                    .w(px(w))
                    .h(px(4.))
                    .rounded(px(2.))
                    .bg(col)
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        let _ = weak_b.update(cx, |this, cx| {
                            if this.ob_step != i {
                                this.ob_dir = if i >= this.ob_step { 1.0 } else { -1.0 };
                                this.ob_step = i;
                                this.ob_seq = this.ob_seq.wrapping_add(1);
                                cx.notify();
                            }
                        });
                    }),
            );
        }
        bars = bars.child(
            div()
                .ml(px(8.))
                .text_size(px(11.5))
                .text_color(theme.muted_foreground)
                .child(format!("第 {} 步，共 3 步", self.ob_step + 1)),
        );

        let body_content = match self.ob_step {
            0 => v_flex()
                .w_full()
                .gap(px(10.))
                .child(
                    div()
                        .size(px(48.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(14.))
                        .bg(theme.primary.alpha(0.14))
                        .text_color(theme.primary)
                        .child(Icon::new(IconName::Sparkles).size_6()),
                )
                .child(
                    div()
                        .text_size(px(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("欢迎使用 Melody Alpha"),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(theme.muted_foreground)
                        .child("把你在用的编码智能体放进同一个窗口，沿用终端里已有的安装与登录。"),
                )
                .into_any_element(),
            1 => {
                let agents = [
                    ("O", "OpenCode", true),
                    ("C", "Claude Code", true),
                    ("X", "Codex", false),
                ];
                let mut rows = v_flex().w_full().gap(px(8.));
                for (init, name, ok) in agents {
                    rows = rows.child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(px(12.))
                            .px(px(12.))
                            .py(px(9.))
                            .rounded(px(10.))
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.background)
                            .child(
                                div()
                                    .size(px(32.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(8.))
                                    .bg(if ok {
                                        theme.primary.alpha(0.14)
                                    } else {
                                        theme.muted
                                    })
                                    .text_color(if ok {
                                        theme.primary
                                    } else {
                                        theme.muted_foreground
                                    })
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(init),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(13.))
                                    .text_color(theme.foreground)
                                    .child(name),
                            )
                            .child(
                                div()
                                    .px(px(8.))
                                    .py(px(3.))
                                    .rounded(px(999.))
                                    .bg(if ok {
                                        theme.success.alpha(0.14)
                                    } else {
                                        theme.muted
                                    })
                                    .text_size(px(11.))
                                    .text_color(if ok {
                                        theme.success
                                    } else {
                                        theme.muted_foreground
                                    })
                                    .child(if ok { "可用" } else { "未找到" }),
                            ),
                    );
                }
                rows.into_any_element()
            }
            _ => v_flex()
                .w_full()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.primary)
                        .child("准备就绪"),
                )
                .child(
                    div()
                        .text_size(px(18.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("开始你的第一次会话"),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(theme.muted_foreground)
                        .child("随时可以在设置中调整主题、字体与默认智能体。"),
                )
                .into_any_element(),
        };

        let ob_dir = self.ob_dir;
        let body_el = if reduce_motion {
            div()
                .w_full()
                .h(px(body_h))
                .overflow_hidden()
                .child(body_content)
                .into_any_element()
        } else {
            div()
                .w_full()
                .h(px(body_h))
                .overflow_hidden()
                .child(div().w_full().child(body_content).with_animation(
                    transition_id("pv-ob-step", "", self.ob_seq),
                    Animation::new(DURATION_OPEN).with_easing(ease_standard),
                    move |this, delta| {
                        this.opacity(delta)
                            .relative()
                            .left(px(12.0 * ob_dir * (1.0 - delta)))
                    },
                ))
                .into_any_element()
        };

        let weak_prev = cx.entity().downgrade();
        let weak_next = cx.entity().downgrade();
        let card = v_flex()
            .w_full()
            .max_w(px(520.))
            .p(px(22.))
            .gap(px(16.))
            .rounded(px(14.))
            .border_1()
            .border_color(theme.border.alpha(0.65))
            .bg(card_bg)
            .shadow(vec![
                box_shadow(0., 12., 32., 0., black().opacity(0.10)),
                box_shadow(0., 2., 6., 0., black().opacity(0.05)),
            ])
            .child(bars)
            .child(body_el)
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .child(
                        Button::new("pv-ob-prev")
                            .ghost()
                            .small()
                            .label("上一步")
                            .on_click(move |_, _, cx| {
                                let _ = weak_prev.update(cx, |this, cx| {
                                    if this.ob_step > 0 {
                                        this.ob_dir = -1.0;
                                        this.ob_step -= 1;
                                        this.ob_seq = this.ob_seq.wrapping_add(1);
                                        cx.notify();
                                    }
                                });
                            }),
                    )
                    .child(
                        Button::new("pv-ob-next")
                            .primary()
                            .small()
                            .label(if self.ob_step == 2 {
                                "重新演示"
                            } else {
                                "下一步"
                            })
                            .on_click(move |_, _, cx| {
                                let _ = weak_next.update(cx, |this, cx| {
                                    let next = (this.ob_step + 1) % 3;
                                    this.ob_dir = if next >= this.ob_step { 1.0 } else { -1.0 };
                                    this.ob_step = next;
                                    this.ob_seq = this.ob_seq.wrapping_add(1);
                                    cx.notify();
                                });
                            }),
                    ),
            );

        Self::section_card(
            "1. 首次启动引导页 Onboarding（同步修复 onboarding.rs）",
            "修复全部 7 处 theme.accent 导致的隐形图标/步进条，补上三段方向滑入",
            div(),
            h_flex().w_full().justify_center().child(card),
            cx,
        )
    }

    /// 2. 消息搜索弹窗 SearchDialog（同步 search_dialog.rs：-6px → 0px / 280ms / 48px 输入行 + ↩ / 键帽芯片）
    fn render_search_demo(&self, reduce_motion: bool, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let panel_bg: Hsla = if is_dark {
            gpui::rgb(0x1c1c1f).into()
        } else {
            theme.background
        };
        let selected_bg = theme.muted.alpha(if is_dark { 0.42 } else { 0.55 });
        let hover_bg = theme.muted.alpha(if is_dark { 0.24 } else { 0.30 });
        let keycap = |text: &'static str| {
            div()
                .px(px(5.))
                .py(px(1.))
                .rounded(px(4.))
                .bg(theme.muted.alpha(if is_dark { 0.42 } else { 0.55 }))
                .text_size(px(10.5))
                .line_height(px(14.))
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let hits = [
            ("用户", true, "帮我把消息搜索弹窗的弹出动画对齐 Kettu"),
            (
                "助手",
                false,
                "已把 translateY 修正为 -6px → 0px，时长 280ms",
            ),
        ];
        let mut results = v_flex().w_full().p(px(6.)).gap(px(2.));
        for (i, (role, is_user, text)) in hits.iter().enumerate() {
            let selected = self.search_selected == i;
            let weak_h = cx.entity().downgrade();
            results = results.child(
                v_flex()
                    .id(SharedString::from(format!("pv-sr-{i}")))
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .gap(px(4.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .when(selected, |el| el.bg(selected_bg))
                    .when(!selected, |el| el.hover(move |s| s.bg(hover_bg)))
                    .on_click(move |_, _, cx| {
                        let _ = weak_h.update(cx, |this, cx| {
                            this.search_selected = i;
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .w(px(36.))
                            .px(px(6.))
                            .py(px(1.))
                            .rounded(px(5.))
                            .bg(if *is_user {
                                theme.primary.alpha(0.12)
                            } else {
                                theme.muted.alpha(0.20)
                            })
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if *is_user {
                                theme.primary
                            } else {
                                theme.muted_foreground
                            })
                            .child(*role),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(theme.foreground)
                            .child(*text),
                    ),
            );
        }

        let panel = v_flex()
            .w_full()
            .max_w(px(600.))
            .rounded(px(12.))
            .bg(panel_bg)
            .border_1()
            .border_color(theme.border.alpha(0.65))
            .shadow(vec![
                box_shadow(0., 18., 48., 0., black().opacity(0.18)),
                box_shadow(0., 3., 10., 0., black().opacity(0.06)),
            ])
            .overflow_hidden()
            .child(
                h_flex()
                    .w_full()
                    .h(px(48.))
                    .px(px(14.))
                    .gap(px(12.))
                    .items_center()
                    .border_b_1()
                    .border_color(theme.border.alpha(0.5))
                    .child(
                        Icon::new(IconName::Search)
                            .size_4()
                            .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(14.))
                            .text_color(theme.foreground)
                            .child("搜索弹窗"),
                    )
                    .child(
                        div()
                            .px(px(5.))
                            .py(px(2.))
                            .rounded(px(5.))
                            .border_1()
                            .border_color(theme.border.alpha(0.55))
                            .bg(theme.muted.alpha(if is_dark { 0.30 } else { 0.40 }))
                            .text_size(px(11.))
                            .text_color(theme.muted_foreground)
                            .child("↩"),
                    ),
            )
            .child(results)
            .child(
                h_flex()
                    .w_full()
                    .px(px(14.))
                    .py(px(8.))
                    .border_t_1()
                    .border_color(theme.border.alpha(0.5))
                    .justify_between()
                    .items_center()
                    .child(
                        h_flex()
                            .gap(px(10.))
                            .items_center()
                            .child(
                                h_flex().gap(px(4.)).child(keycap("↑↓")).child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(theme.muted_foreground)
                                        .child("选择"),
                                ),
                            )
                            .child(
                                h_flex().gap(px(4.)).child(keycap("↩")).child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(theme.muted_foreground)
                                        .child("打开会话"),
                                ),
                            )
                            .child(
                                h_flex().gap(px(4.)).child(keycap("esc")).child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(theme.muted_foreground)
                                        .child("关闭"),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme.muted_foreground)
                            .child("2 条命中 · 1 个会话"),
                    ),
            );

        let panel_el = if reduce_motion {
            panel.into_any_element()
        } else {
            panel
                .with_animation(
                    transition_id("pv-search-drop", "", self.search_seq),
                    Animation::new(Duration::from_millis(280)).with_easing(ease_standard),
                    |this, delta| this.opacity(delta).relative().top(px(-6.0 * (1.0 - delta))),
                )
                .into_any_element()
        };

        let controls = Self::pill_toggle(
            "pv-search-replay",
            "重播下落动画",
            false,
            |this, _| this.search_seq = this.search_seq.wrapping_add(1),
            cx,
        );

        Self::section_card(
            "2. 全局消息搜索弹窗 SearchDialog（同步 search_dialog.rs）",
            "600px 宽 + 48px 输入行 + 右侧 ↩ 键帽 + 从上方 -6px 轻落（280ms）",
            controls,
            h_flex()
                .w_full()
                .justify_center()
                .py(px(6.))
                .child(panel_el),
            cx,
        )
    }

    /// 3. 设置页 Kettu 表单行规范（`settings-controls.css`）
    fn render_settings_row_demo(
        &mut self,
        now: Instant,
        reduce_motion: bool,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.set_switch_t
            .retarget(if self.set_switch { 1.0 } else { 0.0 }, now, reduce_motion);
        if self.set_switch_t.is_running(now) {
            window.request_animation_frame();
        }
        let sw_t = self.set_switch_t.value_at(now);
        let theme = cx.theme();
        let weak_sw = cx.entity().downgrade();
        let sw_bg = theme.muted.alpha(0.55).blend(theme.primary.opacity(sw_t));
        let row = h_flex()
            .w_full()
            .px(px(14.))
            .py(px(12.))
            .gap(px(12.))
            .items_center()
            .rounded(px(10.))
            .border_1()
            .border_color(theme.border.alpha(0.55))
            .bg(theme.background)
            .child(
                v_flex()
                    .flex_1()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child("启用平滑过渡动画"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child("关闭后所有弹窗、折叠与滑行指示条将瞬时落位"),
                    ),
            )
            .child(
                div()
                    .id("pv-set-sw")
                    .w(px(36.))
                    .h(px(20.))
                    .rounded_full()
                    .bg(sw_bg)
                    .p(px(2.))
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        let _ = weak_sw.update(cx, |this, cx| {
                            this.set_switch = !this.set_switch;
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
                    ),
            );

        Self::section_card(
            "3. 设置页表单行规范（settings-controls.css）",
            "双行标题 + 说明文字 + 160ms 顺滑开关",
            div(),
            row,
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
                    .child("临时预览页（第 5 批）：首次启动引导页、消息搜索弹窗（含 -6px 下落重播）与设置页表单行规范。"),
            )
            .child(self.render_onboarding_demo(now, reduce_motion, window, cx))
            .child(self.render_search_demo(reduce_motion, cx))
            .child(self.render_settings_row_demo(now, reduce_motion, window, cx))
    }
}
