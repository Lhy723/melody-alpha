//! 临时「组件预览」设置页（第 17 批 —— 全新未对齐高频组件 + 完整交互动效）：
//! 1. **Composer 附件芯片条**（`view.rs`）：7px 圆角 + 图标 + 160ms `ease_out_quint` 淡入上浮；
//! 2. **`@` 文件/工具补全浮层**（`view.rs`）：12px 双阴影浮层 + 中性灰滑行高亮行；
//! 3. **`/` 斜杠命令浮层**（`view.rs`）：12px 双阴影浮层 + 中性灰滑行高亮行；
//! 4. **插件自绘标签条**（`plugins/tabs_bar.rs`）：7px 圆角滑行底板 + 中性徽标 + 黄色未保存点；
//! 5. **定时任务卡片**（`shell/pages.rs`）：12px 浮起卡片 + 6px 状态圆点 + 5px 静默 Bot 标签；
//! 6. **Bot 列表卡片**（`shell/pages.rs`）：12px 浮起卡片 + 统一阴影描边。

use std::time::Instant;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    box_shadow,
    button::{Button, ButtonVariants as _},
    h_flex,
    switch::Switch,
    v_flex, ActiveTheme as _, Icon, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app_state::AppState;
use crate::motion::{ease_out_quint, InterruptibleTransition, DURATION_GLIDE, DURATION_STANDARD};
use crate::settings::{
    settings_card_bg, settings_card_shadow, SETTINGS_CAPTION_FONT_SIZE,
    SETTINGS_CAPTION_LINE_HEIGHT, SETTINGS_GROUP_RADIUS, SETTINGS_HINT_FONT_SIZE,
    SETTINGS_HINT_LINE_HEIGHT, SETTINGS_ROW_FONT_SIZE, SETTINGS_ROW_LINE_HEIGHT,
};
use crate::theme_bridge::{WEIGHT_MEDIUM, WEIGHT_NORMAL, WEIGHT_SEMIBOLD};

/// 临时组件展示页（第 17 批）。
pub struct PreviewPage {
    app_state: Entity<AppState>,
    attachments: Vec<(&'static str, bool)>,
    mention_idx: usize,
    mention_glide: InterruptibleTransition,
    slash_idx: usize,
    slash_glide: InterruptibleTransition,
    plugin_tab_idx: usize,
    plugin_tab_glide: InterruptibleTransition,
    routine_enabled: bool,
}

impl PreviewPage {
    /// 创建第 17 批组件预览页。
    pub fn new(app_state: Entity<AppState>, _cx: &mut Context<Self>) -> Self {
        Self {
            app_state,
            attachments: vec![("context_panel.rs", false), ("shot.png", true)],
            mention_idx: 0,
            mention_glide: InterruptibleTransition::new(0.0, DURATION_GLIDE),
            slash_idx: 0,
            slash_glide: InterruptibleTransition::new(0.0, DURATION_GLIDE),
            plugin_tab_idx: 0,
            plugin_tab_glide: InterruptibleTransition::new(0.0, DURATION_GLIDE),
            routine_enabled: true,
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
            .p(px(14.))
            .child(child)
            .into_any_element()
    }

    fn render_attachments_demo(&self, motion_enabled: bool, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let bg = theme
            .muted
            .alpha(if theme.mode.is_dark() { 0.42 } else { 0.50 });
        let weak_add = cx.entity().downgrade();

        let mut chips = Vec::new();
        for (idx, (name, is_image)) in self.attachments.iter().enumerate() {
            let weak_rm = cx.entity().downgrade();
            let icon = if *is_image {
                IconName::Image
            } else {
                IconName::Paperclip
            };
            let label = if *is_image {
                (*name).to_string()
            } else {
                format!("@{name}")
            };
            let chip = h_flex()
                .gap(px(5.))
                .h(px(24.))
                .items_center()
                .rounded(px(7.))
                .border_1()
                .border_color(theme.border.alpha(0.45))
                .bg(bg)
                .pl(px(7.))
                .pr(px(3.))
                .child(Icon::new(icon).with_size(px(11.)).text_color(muted))
                .child(
                    div()
                        .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                        .text_color(muted)
                        .child(label),
                )
                .child(
                    Button::new(("preview-attach-rm", idx))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::X).with_size(px(10.)))
                        .on_click(move |_, _, cx| {
                            let _ = weak_rm.update(cx, |this, cx| {
                                if idx < this.attachments.len() {
                                    this.attachments.remove(idx);
                                    cx.notify();
                                }
                            });
                        }),
                );
            let el = if motion_enabled {
                chip.with_animation(
                    SharedString::from(format!("preview-attach-{name}-{idx}")),
                    Animation::new(DURATION_STANDARD).with_easing(ease_out_quint),
                    |this, delta| this.opacity(delta).relative().top(px(3.0 * (1.0 - delta))),
                )
                .into_any_element()
            } else {
                chip.into_any_element()
            };
            chips.push(el);
        }

        let bar = h_flex()
            .w_full()
            .gap(px(6.))
            .flex_wrap()
            .items_center()
            .children(chips)
            .child(
                Button::new("preview-attach-reset")
                    .ghost()
                    .xsmall()
                    .label("添加示例")
                    .on_click(move |_, _, cx| {
                        let _ = weak_add.update(cx, |this, cx| {
                            let next = match this.attachments.len() % 3 {
                                0 => ("context_panel.rs", false),
                                1 => ("shot.png", true),
                                _ => ("tabs_bar.rs", false),
                            };
                            this.attachments.push(next);
                            cx.notify();
                        });
                    }),
            );
        Self::card_shell(bar.into_any_element(), cx)
    }

    fn render_popover_demo(
        &self,
        id_prefix: &'static str,
        items: &[(&'static str, &'static str)],
        active_idx: usize,
        glide_pos: f32,
        on_select: impl Fn(&mut Self, usize) + 'static + Clone,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let is_dark = theme.mode.is_dark();
        let active_bg = fg.alpha(0.075);
        let hover_bg = fg.alpha(0.045);
        const ROW_H: f32 = 30.0;
        const ROW_GAP: f32 = 2.0;

        div()
            .w_full()
            .rounded(px(12.))
            .border_1()
            .border_color(theme.border.alpha(0.55))
            .bg(settings_card_bg(cx))
            .shadow(vec![
                box_shadow(
                    px(0.),
                    px(6.),
                    px(20.),
                    px(0.),
                    gpui::black().alpha(if is_dark { 0.36 } else { 0.12 }),
                ),
                box_shadow(
                    px(0.),
                    px(1.),
                    px(3.),
                    px(0.),
                    gpui::black().alpha(if is_dark { 0.24 } else { 0.06 }),
                ),
            ])
            .p(px(5.))
            .child(
                v_flex()
                    .relative()
                    .w_full()
                    .gap(px(ROW_GAP))
                    .child(
                        div()
                            .absolute()
                            .left(px(0.))
                            .right(px(0.))
                            .top(px(glide_pos * (ROW_H + ROW_GAP)))
                            .h(px(ROW_H))
                            .rounded(px(7.))
                            .bg(active_bg),
                    )
                    .children(items.iter().enumerate().map(|(i, (title, meta))| {
                        let active = i == active_idx;
                        let weak = cx.entity().downgrade();
                        let on_select = on_select.clone();
                        h_flex()
                            .id((id_prefix, i))
                            .relative()
                            .w_full()
                            .h(px(ROW_H))
                            .px(px(8.))
                            .gap(px(8.))
                            .items_center()
                            .rounded(px(7.))
                            .cursor_pointer()
                            .when(!active, |el| el.hover(move |s| s.bg(hover_bg)))
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                let on_select = on_select.clone();
                                let _ = weak.update(cx, |this, cx| {
                                    on_select(this, i);
                                    cx.notify();
                                });
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight(if active {
                                        WEIGHT_MEDIUM
                                    } else {
                                        WEIGHT_NORMAL
                                    }))
                                    .text_color(fg)
                                    .child(*title),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.))
                                    .text_color(muted)
                                    .child(*meta),
                            )
                    })),
            )
            .into_any_element()
    }

    fn render_plugin_tabs_demo(&self, pos: f32, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        const SLOTS: [(f32, f32); 3] = [(0.0, 88.0), (92.0, 96.0), (192.0, 74.0)];
        let clamped = pos.clamp(0.0, 2.0);
        let idx = clamped.floor() as usize;
        let (pill_left, pill_width) = if idx >= 2 {
            SLOTS[2]
        } else {
            let t = clamped - idx as f32;
            (
                SLOTS[idx].0 + (SLOTS[idx + 1].0 - SLOTS[idx].0) * t,
                SLOTS[idx].1 + (SLOTS[idx + 1].1 - SLOTS[idx].1) * t,
            )
        };
        let items = [
            ("概览", Some("3"), false),
            ("改动草稿", None, true),
            ("日志", None, false),
        ];
        let strip = h_flex()
            .relative()
            .w_full()
            .items_center()
            .gap(px(4.))
            .pb(px(6.))
            .border_b_1()
            .border_color(theme.border.alpha(0.5))
            .child(
                div()
                    .absolute()
                    .top(px(0.))
                    .left(px(pill_left))
                    .w(px(pill_width))
                    .h(px(26.))
                    .rounded(px(7.))
                    .bg(fg.alpha(0.08)),
            )
            .children(
                items
                    .into_iter()
                    .enumerate()
                    .map(|(i, (label, badge, dirty))| {
                        let active = i == self.plugin_tab_idx;
                        let weak = cx.entity().downgrade();
                        h_flex()
                            .id(("preview-plugin-tab", i))
                            .relative()
                            .w(px(SLOTS[i].1))
                            .h(px(26.))
                            .items_center()
                            .justify_center()
                            .gap(px(5.))
                            .rounded(px(7.))
                            .cursor_pointer()
                            .text_size(px(13.))
                            .font_weight(FontWeight(if active {
                                WEIGHT_MEDIUM
                            } else {
                                WEIGHT_NORMAL
                            }))
                            .text_color(if active { fg } else { muted })
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                let _ = weak.update(cx, |this, cx| {
                                    this.plugin_tab_idx = i;
                                    cx.notify();
                                });
                            })
                            .child(label)
                            .when_some(badge, |el, b| {
                                el.child(
                                    div()
                                        .px(px(6.))
                                        .rounded_full()
                                        .bg(fg.alpha(0.075))
                                        .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                                        .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                                        .text_color(fg)
                                        .child(b),
                                )
                            })
                            .when(dirty, |el| {
                                el.child(div().size(px(6.)).rounded_full().bg(theme.warning))
                            })
                    }),
            );
        Self::card_shell(strip.into_any_element(), cx)
    }

    fn render_routine_bot_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let weak = cx.entity().downgrade();
        let enabled = self.routine_enabled;

        let routine = v_flex()
            .w_full()
            .gap(px(6.))
            .p(px(14.))
            .rounded(SETTINGS_GROUP_RADIUS)
            .bg(settings_card_bg(cx))
            .border_1()
            .border_color(theme.border.alpha(0.55))
            .shadow(settings_card_shadow(theme.mode.is_dark()))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Switch::new("preview-routine-switch")
                            .checked(enabled)
                            .on_change(move |checked, _, cx| {
                                let v = *checked;
                                let _ = weak.update(cx, |this, cx| {
                                    this.routine_enabled = v;
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                            .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                            .text_color(fg)
                            .child("每日变更摘要"),
                    )
                    .child(
                        div()
                            .px(px(6.))
                            .py(px(1.))
                            .rounded(px(5.))
                            .bg(fg.alpha(0.06))
                            .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                            .text_color(muted)
                            .child("Bot: 日报助手"),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(5.))
                            .child(div().size(px(6.)).rounded_full().bg(if enabled {
                                fg.alpha(0.75)
                            } else {
                                muted.alpha(0.5)
                            }))
                            .child(
                                div()
                                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                    .text_color(muted)
                                    .child(if enabled { "运行中" } else { "已暂停" }),
                            ),
                    ),
            )
            .child(
                div()
                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                    .text_color(muted)
                    .child("每天 09:00 汇总仓库提交并生成中文简报"),
            );

        let bot = h_flex()
            .w_full()
            .gap(px(8.))
            .p(px(14.))
            .rounded(SETTINGS_GROUP_RADIUS)
            .bg(settings_card_bg(cx))
            .border_1()
            .border_color(theme.border.alpha(0.55))
            .shadow(settings_card_shadow(theme.mode.is_dark()))
            .items_center()
            .child(Icon::new(IconName::Bot).size_4().text_color(muted))
            .child(
                div()
                    .flex_1()
                    .text_size(px(SETTINGS_ROW_FONT_SIZE))
                    .text_color(fg)
                    .child("代码审查 Bot"),
            )
            .child(
                Button::new("preview-bot-go")
                    .primary()
                    .xsmall()
                    .label("开始会话"),
            );

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(routine)
            .child(bot)
            .into_any_element()
    }
}

impl Render for PreviewPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let motion_enabled = !reduce_motion;
        let now = Instant::now();
        self.mention_glide
            .retarget(self.mention_idx as f32, now, reduce_motion);
        self.slash_glide
            .retarget(self.slash_idx as f32, now, reduce_motion);
        self.plugin_tab_glide
            .retarget(self.plugin_tab_idx as f32, now, reduce_motion);
        if self.mention_glide.is_running(now)
            || self.slash_glide.is_running(now)
            || self.plugin_tab_glide.is_running(now)
        {
            window.request_animation_frame();
        }
        let mention_pos = self.mention_glide.value_at_eased(now, ease_out_quint);
        let slash_pos = self.slash_glide.value_at_eased(now, ease_out_quint);
        let plugin_pos = self.plugin_tab_glide.value_at_eased(now, ease_out_quint);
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
                    .child("临时预览页（第 17 批）：全部为此前未对齐过的新组件，一次收齐 token、状态色与交互动效。"),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(Self::section_header(
                        "1. Composer 附件芯片条（view.rs）",
                        "7px 圆角 + 图标 + 淡入上浮入场（可点击添加/移除体验动效）。",
                        cx,
                    ))
                    .child(self.render_attachments_demo(motion_enabled, cx)),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(Self::section_header(
                        "2. @ 文件/工具补全浮层（view.rs）",
                        "12px 双阴影浮层 + 去蓝底中性灰高亮滑行（点击行切换）。",
                        cx,
                    ))
                    .child(self.render_popover_demo(
                        "preview-mention",
                        &[
                            ("@context_panel.rs", "工作区文件"),
                            ("@view.rs", "工作区文件"),
                            ("context7 · query-docs", "MCP 工具"),
                        ],
                        self.mention_idx,
                        mention_pos,
                        |this, i| this.mention_idx = i,
                        cx,
                    )),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(Self::section_header(
                        "3. / 斜杠命令浮层（view.rs）",
                        "12px 双阴影浮层 + 去蓝底中性灰高亮滑行（点击行切换）。",
                        cx,
                    ))
                    .child(self.render_popover_demo(
                        "preview-slash",
                        &[
                            ("/compact", "压缩当前会话上下文"),
                            ("/review", "审查当前分支改动"),
                            ("/plan", "制定分步执行计划"),
                        ],
                        self.slash_idx,
                        slash_pos,
                        |this, i| this.slash_idx = i,
                        cx,
                    )),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(Self::section_header(
                        "4. 插件自绘标签条（plugins/tabs_bar.rs）",
                        "7px 圆角滑行底板 + 中性徽标 + warning 黄色未保存点（点击切换）。",
                        cx,
                    ))
                    .child(self.render_plugin_tabs_demo(plugin_pos, cx)),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(Self::section_header(
                        "5–6. 定时任务卡片 & Bot 列表卡片（shell/pages.rs）",
                        "升级为 12px 浮起卡片 + 细描边 + 阴影 + 6px 状态圆点 + 5px 静默 Bot 标签。",
                        cx,
                    ))
                    .child(self.render_routine_bot_demo(cx)),
            )
    }
}
