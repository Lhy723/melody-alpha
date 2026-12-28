//! 临时「组件预览」设置页（第 16 批 —— 含实时滑行与切换动效）：
//! 1. **侧栏账户头**（`shell/sidebar.rs`）：中性圆头像 + 细描边 + 静默徽章；
//! 2. **代码页文件标签条**（`context_panel.rs`）：7px 圆角滑行卡片指示器 + 正文切换滑入；
//! 3. **文件/产物排序胶囊**（`context_panel.rs`）：6px 圆角滑行中性底板（`ease_out_quint`）；
//! 4. **右栏顶栏分页与指示条**（`context_panel.rs`）：36px 高、`--tab-indicator` 中性滑行指示条 + 内容滑入；
//! 5. **插件来源、风险徽章、子任务状态标签 & Git `.kp-badge`**（`view.rs` + `context_panel.rs`）。

use std::time::Instant;

use gpui_kit::assets::IconName;
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _, Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app_state::AppState;
use crate::motion::{ease_out_quint, InterruptibleTransition, DURATION_GLIDE, DURATION_STANDARD};
use crate::plugins::widgets::mono_font;
use crate::settings::{
    settings_card_bg, settings_card_shadow, SETTINGS_CAPTION_FONT_SIZE,
    SETTINGS_CAPTION_LINE_HEIGHT, SETTINGS_GROUP_RADIUS, SETTINGS_HINT_FONT_SIZE,
    SETTINGS_HINT_LINE_HEIGHT, SETTINGS_ROW_FONT_SIZE, SETTINGS_ROW_LINE_HEIGHT,
};
use crate::theme_bridge::{WEIGHT_MEDIUM, WEIGHT_NORMAL, WEIGHT_SEMIBOLD};

fn interp_slot(slots: &[(f32, f32)], pos: f32) -> (f32, f32) {
    let max_idx = slots.len().saturating_sub(1);
    let clamped = pos.clamp(0.0, max_idx as f32);
    let idx = clamped.floor() as usize;
    if idx >= max_idx {
        return slots[max_idx];
    }
    let t = clamped - idx as f32;
    let (l0, w0) = slots[idx];
    let (l1, w1) = slots[idx + 1];
    (l0 + (l1 - l0) * t, w0 + (w1 - w0) * t)
}

/// 临时组件展示页（第 16 批）。
pub struct PreviewPage {
    app_state: Entity<AppState>,
    active_code_tab: usize,
    code_tab_glide: InterruptibleTransition,
    active_sort: usize,
    sort_glide: InterruptibleTransition,
    sort_desc: bool,
    active_panel_tab: usize,
    panel_tab_glide: InterruptibleTransition,
    panel_tab_dir: i8,
}

impl PreviewPage {
    /// 创建第 16 批组件预览页。
    pub fn new(app_state: Entity<AppState>, _cx: &mut Context<Self>) -> Self {
        Self {
            app_state,
            active_code_tab: 0,
            code_tab_glide: InterruptibleTransition::new(0.0, DURATION_GLIDE),
            active_sort: 0,
            sort_glide: InterruptibleTransition::new(0.0, DURATION_GLIDE),
            sort_desc: false,
            active_panel_tab: 0,
            panel_tab_glide: InterruptibleTransition::new(0.0, DURATION_GLIDE),
            panel_tab_dir: 1,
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

    fn render_account_head_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let row = h_flex()
            .w_full()
            .px(px(6.))
            .py(px(6.))
            .gap(px(10.))
            .items_center()
            .child(
                div()
                    .flex_shrink_0()
                    .size(px(32.))
                    .rounded_full()
                    .bg(theme.muted.alpha(0.65))
                    .border_1()
                    .border_color(theme.border.alpha(0.6))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.))
                    .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                    .text_color(theme.foreground)
                    .child("L"),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(
                        h_flex()
                            .gap(px(6.))
                            .items_center()
                            .child(
                                div()
                                    .text_size(px(SETTINGS_ROW_FONT_SIZE))
                                    .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                                    .text_color(theme.foreground)
                                    .child("Lhy"),
                            )
                            .child(
                                div()
                                    .h(px(17.))
                                    .px(px(6.))
                                    .rounded(px(5.))
                                    .bg(theme.foreground.alpha(0.08))
                                    .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                                    .line_height(px(17.))
                                    .text_color(theme.foreground)
                                    .child("Pro"),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(SETTINGS_HINT_FONT_SIZE))
                            .text_color(theme.muted_foreground)
                            .child("本机 · 已登录"),
                    ),
            );
        Self::card_shell(row.into_any_element(), cx)
    }

    fn render_code_tabs_demo(
        &self,
        pos: f32,
        motion_enabled: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let active_bg = theme.background;
        let hover_bg = fg.alpha(0.045);
        const SLOTS: [(f32, f32); 3] = [(0.0, 126.0), (130.0, 80.0), (214.0, 68.0)];
        let (pill_left, pill_width) = interp_slot(&SLOTS, pos);
        let tabs = [
            (
                "context_panel.rs *",
                "fn sort_controls(..., glide_pos: f32)",
            ),
            ("sidebar.rs", "let head = h_flex().gap(px(10.))"),
            ("view.rs", "let chip_bg = theme.muted.alpha(...)"),
        ];
        let strip = h_flex()
            .relative()
            .w_full()
            .gap(px(4.))
            .items_center()
            .child(
                div()
                    .absolute()
                    .top(px(0.))
                    .bottom(px(0.))
                    .left(px(pill_left))
                    .w(px(pill_width))
                    .rounded(px(7.))
                    .bg(active_bg)
                    .border_1()
                    .border_color(theme.border.alpha(0.65)),
            )
            .children(tabs.iter().enumerate().map(|(i, (label, _))| {
                let active = self.active_code_tab == i;
                let weak = cx.entity().downgrade();
                h_flex()
                    .id(("preview-code-tab", i))
                    .relative()
                    .w(px(SLOTS[i].1))
                    .h(px(26.))
                    .items_center()
                    .justify_center()
                    .rounded(px(7.))
                    .text_size(px(SETTINGS_ROW_FONT_SIZE))
                    .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                    .font_weight(FontWeight(if active {
                        WEIGHT_MEDIUM
                    } else {
                        WEIGHT_NORMAL
                    }))
                    .cursor_pointer()
                    .text_color(if active { fg } else { muted })
                    .when(!active, |el| {
                        el.hover(move |s| s.bg(hover_bg).text_color(fg))
                    })
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.active_code_tab = i;
                            cx.notify();
                        });
                    })
                    .child(*label)
            }));
        let snippet = div()
            .w_full()
            .px(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .bg(theme.muted.alpha(0.3))
            .font(mono_font())
            .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
            .text_color(muted)
            .child(tabs[self.active_code_tab].1);
        let snippet = if motion_enabled {
            snippet
                .with_animation(
                    SharedString::from(format!("preview-code-snippet-{}", self.active_code_tab)),
                    Animation::new(DURATION_STANDARD).with_easing(ease_out_quint),
                    |this, delta| {
                        this.opacity(0.28 + 0.72 * delta)
                            .relative()
                            .left(px(6.0 * (1.0 - delta)))
                    },
                )
                .into_any_element()
        } else {
            snippet.into_any_element()
        };
        Self::card_shell(
            v_flex()
                .w_full()
                .gap(px(8.))
                .child(strip)
                .child(snippet)
                .into_any_element(),
            cx,
        )
    }

    fn render_sort_demo(&self, pos: f32, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let active_bg = fg.alpha(0.075);
        let hover_bg = fg.alpha(0.045);
        const SLOTS: [(f32, f32); 3] = [(0.0, 52.0), (54.0, 52.0), (108.0, 76.0)];
        let (pill_left, pill_width) = interp_slot(&SLOTS, pos);
        let items = ["名称", "大小", "修改时间"];
        let arrow = if self.sort_desc {
            IconName::ArrowDown
        } else {
            IconName::ArrowUp
        };
        let row = h_flex()
            .relative()
            .w_full()
            .gap(px(2.))
            .items_center()
            .child(
                div()
                    .absolute()
                    .top(px(0.))
                    .bottom(px(0.))
                    .left(px(pill_left))
                    .w(px(pill_width))
                    .rounded(px(6.))
                    .bg(active_bg),
            )
            .children(items.into_iter().enumerate().map(|(i, label)| {
                let active = self.active_sort == i;
                let weak = cx.entity().downgrade();
                h_flex()
                    .id(("preview-sort", i))
                    .relative()
                    .w(px(SLOTS[i].1))
                    .justify_center()
                    .gap(px(3.))
                    .py(px(2.))
                    .rounded(px(6.))
                    .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                    .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                    .cursor_pointer()
                    .when(active, |el| {
                        el.font_weight(FontWeight(WEIGHT_MEDIUM)).text_color(fg)
                    })
                    .when(!active, |el| {
                        el.text_color(muted)
                            .hover(move |s| s.bg(hover_bg).text_color(fg))
                    })
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            if this.active_sort == i {
                                this.sort_desc = !this.sort_desc;
                            } else {
                                this.active_sort = i;
                                this.sort_desc = false;
                            }
                            cx.notify();
                        });
                    })
                    .child(label)
                    .child(
                        div()
                            .w(px(10.))
                            .h(px(10.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .opacity(if active { 1.0 } else { 0.0 })
                            .child(Icon::new(arrow).with_size(px(10.)).text_color(fg)),
                    )
            }));
        Self::card_shell(row.into_any_element(), cx)
    }

    fn render_panel_tabs_demo(
        &self,
        pos: f32,
        motion_enabled: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        const SLOT_W: f32 = 46.0;
        let items = [
            ("文件", "文件树：28px 行高 · 展开/收起过渡 · 整行箭头可点"),
            ("代码", "代码页：7px 卡片标签滑行 + 正文切换滑入"),
            ("Git", "Git 页：16×16 等宽状态块 + 悬停操作"),
            ("产物", "产物页：40px 列表行 + 排序滑行胶囊"),
            ("看板", "看板页：中性灰选中/悬浮 + 6px 状态点"),
            ("终端", "终端页：30px 中性列表行 + 内嵌视图"),
        ];
        let dir = self.panel_tab_dir as f32;
        let bar = h_flex()
            .h(px(36.))
            .w_full()
            .items_center()
            .border_b_1()
            .border_color(theme.border.alpha(0.4))
            .child(
                h_flex()
                    .relative()
                    .h_full()
                    .children(items.iter().enumerate().map(|(i, (label, _))| {
                        let active = self.active_panel_tab == i;
                        let weak = cx.entity().downgrade();
                        div()
                            .id(("preview-panel-tab", i))
                            .w(px(SLOT_W))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                            .font_weight(FontWeight(if active {
                                WEIGHT_MEDIUM
                            } else {
                                WEIGHT_NORMAL
                            }))
                            .text_color(if active { fg } else { muted.alpha(0.82) })
                            .cursor_pointer()
                            .hover(move |s| s.text_color(fg))
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                let _ = weak.update(cx, |this, cx| {
                                    if i != this.active_panel_tab {
                                        this.panel_tab_dir =
                                            if i > this.active_panel_tab { 1 } else { -1 };
                                        this.active_panel_tab = i;
                                        cx.notify();
                                    }
                                });
                            })
                            .child(*label)
                    }))
                    .child(
                        div()
                            .absolute()
                            .left(px(pos * SLOT_W + 8.0))
                            .bottom(px(0.))
                            .w(px(SLOT_W - 16.0))
                            .h(px(2.))
                            .rounded_t(px(2.))
                            .bg(fg.alpha(0.88)),
                    ),
            );
        let body = div()
            .w_full()
            .py(px(8.))
            .px(px(4.))
            .text_size(px(SETTINGS_HINT_FONT_SIZE))
            .text_color(muted)
            .child(items[self.active_panel_tab].1);
        let body = if motion_enabled {
            body.with_animation(
                SharedString::from(format!("preview-panel-body-{}", self.active_panel_tab)),
                Animation::new(DURATION_STANDARD).with_easing(ease_out_quint),
                move |this, delta| {
                    this.opacity(0.28 + 0.72 * delta)
                        .relative()
                        .left(px(10.0 * dir * (1.0 - delta)))
                },
            )
            .into_any_element()
        } else {
            body.into_any_element()
        };
        Self::card_shell(
            v_flex().w_full().child(bar).child(body).into_any_element(),
            cx,
        )
    }

    fn render_badges_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let muted = theme.muted_foreground;
        let mono = theme.mono_font_family.clone();
        let chip_bg = theme.muted.alpha(if is_dark { 0.45 } else { 0.55 });
        let row = h_flex()
            .w_full()
            .flex_wrap()
            .gap(px(10.))
            .items_center()
            .child(
                div()
                    .rounded(px(5.))
                    .bg(chip_bg)
                    .px(px(6.))
                    .py(px(1.))
                    .font_family(mono)
                    .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                    .text_color(muted)
                    .child("via context7"),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap(px(4.))
                    .rounded(px(6.))
                    .bg(theme.warning.alpha(0.12))
                    .border_1()
                    .border_color(theme.warning.alpha(0.24))
                    .px(px(6.))
                    .py(px(1.))
                    .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                    .text_color(theme.warning)
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .with_size(px(10.))
                            .text_color(theme.warning),
                    )
                    .child("需确认"),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().size(px(6.)).rounded_full().bg(theme.primary))
                    .child(
                        div()
                            .rounded_full()
                            .bg(theme.primary.alpha(0.12))
                            .px(px(7.))
                            .py(px(1.))
                            .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                            .text_color(theme.primary)
                            .child("运行中"),
                    ),
            )
            .child(
                h_flex().gap(px(4.)).items_center().children(
                    [
                        ("M", theme.warning),
                        ("A", theme.success),
                        ("D", theme.danger),
                    ]
                    .into_iter()
                    .map(|(ch, color)| {
                        div()
                            .size(px(16.))
                            .rounded(px(4.))
                            .bg(color.alpha(0.12))
                            .flex()
                            .items_center()
                            .justify_center()
                            .font(mono_font())
                            .text_size(px(10.))
                            .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                            .text_color(color)
                            .child(ch)
                    }),
                ),
            );
        Self::card_shell(row.into_any_element(), cx)
    }
}

impl Render for PreviewPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let motion_enabled = !reduce_motion;
        let now = Instant::now();
        self.code_tab_glide
            .retarget(self.active_code_tab as f32, now, reduce_motion);
        self.sort_glide
            .retarget(self.active_sort as f32, now, reduce_motion);
        self.panel_tab_glide
            .retarget(self.active_panel_tab as f32, now, reduce_motion);
        if self.code_tab_glide.is_running(now)
            || self.sort_glide.is_running(now)
            || self.panel_tab_glide.is_running(now)
        {
            window.request_animation_frame();
        }
        let code_pos = self.code_tab_glide.value_at_eased(now, ease_out_quint);
        let sort_pos = self.sort_glide.value_at_eased(now, ease_out_quint);
        let panel_pos = self.panel_tab_glide.value_at_eased(now, ease_out_quint);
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
                    .child("临时预览页（第 16 批）：全部交互项已接通 ease_out_quint 滑行与内容过渡。"),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(Self::section_header(
                        "1. 侧栏账户头（shell/sidebar.rs）",
                        "移除 primary 蓝底圆头像与付费徽章，改为中性底 + 细描边。",
                        cx,
                    ))
                    .child(self.render_account_head_demo(cx)),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(Self::section_header(
                        "2. 代码页文件标签条（context_panel.rs）",
                        "卡片选中态滑行指示器（180ms ease_out_quint）+ 代码正文切换滑入。",
                        cx,
                    ))
                    .child(self.render_code_tabs_demo(code_pos, motion_enabled, cx)),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(Self::section_header(
                        "3. 排序控制胶囊（context_panel.rs）",
                        "滑行中性灰底板 + 点击同一项翻转升降序（同步落地到真实文件/产物页）。",
                        cx,
                    ))
                    .child(self.render_sort_demo(sort_pos, cx)),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(Self::section_header(
                        "4. 右栏顶栏分页与指示条（context_panel.rs）",
                        "36px 高，中性 --tab-indicator 滑行 + 方向内容滑入。",
                        cx,
                    ))
                    .child(self.render_panel_tabs_demo(panel_pos, motion_enabled, cx)),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(Self::section_header(
                        "5–6. 插件来源、风险徽章、子任务标签与 Git 状态徽章",
                        "via plugin 等宽静默标签；风险徽章 6px 圆角；子任务 6px 圆点 + 胶囊；Git .kp-badge 等宽 10px 粗体。",
                        cx,
                    ))
                    .child(self.render_badges_demo(cx)),
            )
    }
}
