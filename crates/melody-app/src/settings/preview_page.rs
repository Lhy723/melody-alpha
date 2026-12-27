//! 临时「组件预览」设置页（第 6 批）：
//! 1. 真实 `settings_group` + `setting_row` Kettu 卡片规范（白/深 `#1c1c1f` + 双柔影 + 12px 圆角）；
//! 2. 真实 `ShortcutsPage::render_keycap` 物理键帽与双栏紧凑分组布局；
//! 3. 设置子页入场动效重播（`4px → 0` / `220ms` `ease_standard`，零布局抖动）；
//! 4. 产物预览查找条（`#1c1c1f` 深色 / `10px` / 双柔影 / 等宽计数）。

use std::time::{Duration, Instant};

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
use crate::motion::{ease_out_quint, InterruptibleTransition, DURATION_BASE, DURATION_LG};
use crate::settings::shortcuts_page::ShortcutsPage;
use crate::settings::{
    setting_row, settings_card_bg, settings_card_shadow, settings_group,
    SETTINGS_CAPTION_FONT_SIZE, SETTINGS_GROUP_RADIUS, SETTINGS_ROW_FONT_SIZE,
    SETTINGS_ROW_LINE_HEIGHT,
};
use crate::theme_bridge;

/// 临时组件展示页（第 6 批）。
pub struct PreviewPage {
    app_state: Entity<AppState>,
    // 1. 真实 settings_group 交互态
    sw_motion: bool,
    sw_notify: bool,
    // 2. 设置子页连续过渡演示（对齐 settings_view.rs：稳态外卡 + overflow_hidden 内容滑入 + 高度插值）
    body_tab: usize,
    body_dir: f32,
    body_dirty: bool,
    body_enter_t: InterruptibleTransition,
    body_pill_t: InterruptibleTransition,
    body_height_t: InterruptibleTransition,
    // 3. 预览查找条计数模拟
    find_idx: usize,
    find_t: InterruptibleTransition,
}

impl PreviewPage {
    /// 创建第 6 批组件预览页。
    pub fn new(app_state: Entity<AppState>, _cx: &mut Context<Self>) -> Self {
        Self {
            app_state,
            sw_motion: true,
            sw_notify: false,
            body_tab: 0,
            body_dir: 1.0,
            body_dirty: false,
            body_enter_t: InterruptibleTransition::new(1.0, DURATION_LG),
            body_pill_t: InterruptibleTransition::new(0.0, DURATION_BASE),
            body_height_t: InterruptibleTransition::new(78.0, DURATION_LG),
            find_idx: 2,
            find_t: InterruptibleTransition::new(1.0, Duration::from_millis(160)),
        }
    }

    fn section_header(
        title: &'static str,
        note: &'static str,
        controls: impl IntoElement,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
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
            )
            .into_any_element()
    }

    /// 1. 复用真实 `settings_group` + `setting_row`（同步覆盖全部 10+ 设置页）
    fn render_settings_card_demo(&self, cx: &Context<Self>) -> AnyElement {
        let weak1 = cx.entity().downgrade();
        let weak2 = cx.entity().downgrade();
        let sw1 = Switch::new("pv6-sw-motion")
            .checked(self.sw_motion)
            .on_change(move |checked, _, cx| {
                let checked = *checked;
                let _ = weak1.update(cx, |this, cx| {
                    this.sw_motion = checked;
                    cx.notify();
                });
            });
        let sw2 = Switch::new("pv6-sw-notify")
            .checked(self.sw_notify)
            .on_change(move |checked, _, cx| {
                let checked = *checked;
                let _ = weak2.update(cx, |this, cx| {
                    this.sw_notify = checked;
                    cx.notify();
                });
            });

        let group = settings_group(
            "应用偏好",
            Some("直接调用真实 settings_group / setting_row 函数渲染"),
            vec![
                setting_row(
                    "启用平滑过渡动画",
                    "12px 圆角 + 白/深 #1c1c1f + 双层柔影 + 细分割线",
                    sw1.into_any_element(),
                    cx,
                ),
                setting_row(
                    "任务完成时发送系统通知",
                    "所有设置页（常规 / 对话 / 通知 / 布局 / 工作流 / MCP）同步生效",
                    sw2.into_any_element(),
                    cx,
                ),
            ],
            cx,
        );

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "1. 设置分组卡片规范（settings/mod.rs）",
                "同步对齐 Kettu settings.css：--radius-card 12px、#1c1c1f 深色、双层柔影与 16px 内边距",
                div(),
                cx,
            ))
            .child(group)
            .into_any_element()
    }

    /// 2. 复用真实 `ShortcutsPage::render_keycap` + 双栏紧凑布局
    fn render_shortcuts_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let mono = theme.mono_font_family.clone();
        let divider_color = theme.border.alpha(if is_dark { 0.36 } else { 0.42 });
        let hover_bg = theme.muted.alpha(if is_dark { 0.28 } else { 0.38 });
        let muted = theme.muted_foreground;

        let render_col = |id_prefix: &'static str,
                          title: &'static str,
                          items: &[(&'static str, &[&'static str])]| {
            let len = items.len();
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                        .line_height(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(muted)
                        .child(title),
                )
                .child(v_flex().w_full().children(items.iter().enumerate().map(
                    |(i, (label, keys))| {
                        div()
                            .id(SharedString::from(format!("{id_prefix}-{i}")))
                            .w_full()
                            .when(i + 1 < len, |this| {
                                this.border_b_1().border_color(divider_color)
                            })
                            .child(
                                h_flex()
                                    .w_full()
                                    .min_h(px(34.))
                                    .px(px(6.))
                                    .py(px(5.))
                                    .mx(px(-6.))
                                    .rounded(px(6.))
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.))
                                    .hover(move |style| style.bg(hover_bg))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                                            .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                                            .text_color(theme.foreground)
                                            .child(*label),
                                    )
                                    .child(h_flex().gap(px(3.)).children(keys.iter().map(|k| {
                                        ShortcutsPage::render_keycap(
                                            (*k).to_string(),
                                            mono.clone(),
                                            cx,
                                        )
                                    }))),
                            )
                    },
                )))
        };

        let card = v_flex()
            .w_full()
            .rounded(SETTINGS_GROUP_RADIUS)
            .bg(settings_card_bg(cx))
            .border_1()
            .border_color(theme.border.alpha(if is_dark { 0.55 } else { 0.62 }))
            .shadow(settings_card_shadow(is_dark))
            .px(px(18.))
            .py(px(16.))
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap(px(26.))
                    .child(render_col(
                        "pv6-sc-l",
                        "导航",
                        &[
                            ("命令面板", &["⌘", "K"]),
                            ("全局消息搜索", &["⌘", "⇧", "F"]),
                        ],
                    ))
                    .child(render_col(
                        "pv6-sc-r",
                        "工作区",
                        &[("切换侧边栏", &["⌘", "B"]), ("打开设置", &["⌘", ","])],
                    )),
            );

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "2. 快捷键双栏与物理键帽（shortcuts_page.rs）",
                "同步对齐 Kettu settings-shortcuts.css：双栏网格、行悬停底色、带底边投影键帽",
                div(),
                cx,
            ))
            .child(card)
            .into_any_element()
    }

    /// 3. 设置子页入场动画重播（稳态外卡 + `overflow_hidden` 内部整体滑入 + `ease_out_quint` + 高度插值）
    fn render_body_transition_demo(
        &mut self,
        now: Instant,
        reduce_motion: bool,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let labels = ["常规", "外观", "快捷键"];
        let descriptions = [
            "启动驻留、关闭行为与更新检查时机。",
            "选择应用中显示的颜色、字体与毛玻璃材质，支持自定义强调色与背景色。",
            "紧凑双栏速查表与带底部投影的等宽键帽，支持按名称与键位实时过滤。",
        ];
        let target_h = match self.body_tab {
            0 => 76.0,
            1 => 96.0,
            _ => 84.0,
        };
        if self.body_dirty {
            self.body_dirty = false;
            if reduce_motion {
                self.body_enter_t.set_immediate(1.0);
            } else {
                self.body_enter_t.set_immediate(0.0);
                self.body_enter_t.retarget(1.0, now, false);
            }
        }
        self.body_pill_t
            .retarget(self.body_tab as f32, now, reduce_motion);
        self.body_height_t.retarget(target_h, now, reduce_motion);
        if self.body_enter_t.is_running(now)
            || self.body_pill_t.is_running(now)
            || self.body_height_t.is_running(now)
        {
            window.request_animation_frame();
        }
        let progress = if reduce_motion {
            1.0
        } else {
            self.body_enter_t.value_at_eased(now, ease_out_quint)
        };
        let pill_pos = self.body_pill_t.value_at_eased(now, ease_out_quint);
        let card_h = self.body_height_t.value_at_eased(now, ease_out_quint);
        let opacity = 0.22 + 0.78 * progress;
        let offset_y = 8.0 * self.body_dir * (1.0 - progress);

        let slot_w = 56.0_f32;
        let pill_bg = theme.primary.alpha(0.14);
        let pill_border = theme.primary.alpha(0.32);
        let mut tabs = h_flex()
            .relative()
            .p(px(2.))
            .rounded(px(999.))
            .bg(theme.muted.alpha(if is_dark { 0.36 } else { 0.48 }))
            .border_1()
            .border_color(theme.border.alpha(0.45))
            .child(
                div()
                    .absolute()
                    .top(px(2.))
                    .left(px(2.0 + pill_pos * slot_w))
                    .w(px(slot_w))
                    .h(px(22.))
                    .rounded(px(999.))
                    .bg(pill_bg)
                    .border_1()
                    .border_color(pill_border),
            );
        for (i, label) in labels.iter().enumerate() {
            let active = self.body_tab == i;
            let weak = cx.entity().downgrade();
            tabs = tabs.child(
                div()
                    .id(SharedString::from(format!("pv6-tab-{i}")))
                    .relative()
                    .w(px(slot_w))
                    .h(px(22.))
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
                        theme.primary
                    } else {
                        theme.muted_foreground
                    })
                    .on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            if this.body_tab != i {
                                this.body_dir = if i >= this.body_tab { 1.0 } else { -1.0 };
                                this.body_tab = i;
                                this.body_dirty = true;
                                cx.notify();
                            }
                        });
                    })
                    .child(*label),
            );
        }

        // 外卡（背景 + 边框 + 双层柔影）保持稳态不参与 opacity，彻底消除阴影闪烁；
        // 内部标题 + 正文作为整体按 `ease_out_quint` 垂直滑入并插值高度。
        let card = v_flex()
            .w_full()
            .h(px(card_h))
            .overflow_hidden()
            .rounded(SETTINGS_GROUP_RADIUS)
            .bg(settings_card_bg(cx))
            .border_1()
            .border_color(theme.border.alpha(if is_dark { 0.55 } else { 0.62 }))
            .shadow(settings_card_shadow(is_dark))
            .p(px(16.))
            .child(
                v_flex()
                    .w_full()
                    .gap(px(4.))
                    .when(
                        !reduce_motion && self.body_enter_t.is_running(now),
                        |this| this.opacity(opacity).relative().top(px(offset_y)),
                    )
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child(labels[self.body_tab]),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .line_height(px(19.))
                            .text_color(theme.muted_foreground)
                            .child(descriptions[self.body_tab]),
                    ),
            );

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "3. 设置子页入场动画（settings_view.rs）",
                "对齐 Kettu ease_out_quint（260ms）：标题与内容整体方向滑入 + 稳态外卡零阴影闪烁",
                tabs,
                cx,
            ))
            .child(card)
            .into_any_element()
    }

    /// 4. 产物预览查找条（`shell/artifacts_preview.rs`）
    fn render_find_bar_demo(
        &mut self,
        now: Instant,
        reduce_motion: bool,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.find_t.retarget(1.0, now, reduce_motion);
        if self.find_t.is_running(now) {
            window.request_animation_frame();
        }
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let bar_bg: Hsla = if is_dark {
            gpui::rgb(0x1c1c1f).into()
        } else {
            theme.background
        };
        let weak_prev = cx.entity().downgrade();
        let weak_next = cx.entity().downgrade();
        let total = 7usize;

        let bar = h_flex()
            .w_full()
            .h(px(34.))
            .items_center()
            .gap(px(6.))
            .px(px(10.))
            .rounded(px(10.))
            .border_1()
            .border_color(theme.border.alpha(if is_dark { 0.58 } else { 0.64 }))
            .bg(bar_bg)
            .shadow(vec![
                box_shadow(
                    0.,
                    4.,
                    14.,
                    0.,
                    black().opacity(if is_dark { 0.30 } else { 0.08 }),
                ),
                box_shadow(
                    0.,
                    1.,
                    3.,
                    0.,
                    black().opacity(if is_dark { 0.22 } else { 0.05 }),
                ),
            ])
            .child(
                Icon::new(IconName::Search)
                    .with_size(px(12.))
                    .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.5))
                    .text_color(theme.foreground)
                    .child("settings_card_shadow"),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .font_family(theme.mono_font_family.clone())
                    .text_size(px(12.))
                    .text_color(theme.muted_foreground)
                    .child(format!("{} / {total}", self.find_idx)),
            )
            .child(
                Button::new("pv6-find-prev")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::ArrowUp).with_size(px(12.)))
                    .on_click(move |_, _, cx| {
                        let _ = weak_prev.update(cx, |this, cx| {
                            this.find_idx = if this.find_idx <= 1 {
                                total
                            } else {
                                this.find_idx - 1
                            };
                            cx.notify();
                        });
                    }),
            )
            .child(
                Button::new("pv6-find-next")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::ArrowDown).with_size(px(12.)))
                    .on_click(move |_, _, cx| {
                        let _ = weak_next.update(cx, |this, cx| {
                            this.find_idx = if this.find_idx >= total {
                                1
                            } else {
                                this.find_idx + 1
                            };
                            cx.notify();
                        });
                    }),
            );

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "4. 产物预览查找条（shell/artifacts_preview.rs）",
                "替换半透明 selection 底色为实色卡片 + 10px 圆角 + 双层柔影 + 等宽命中计数",
                div(),
                cx,
            ))
            .child(bar)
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
                    .child(
                        "临时预览页（第 6 批）：全部改动已应用到真实模块，这里复用真实组件展示。",
                    ),
            )
            .child(self.render_settings_card_demo(cx))
            .child(self.render_shortcuts_demo(cx))
            .child(self.render_body_transition_demo(now, reduce_motion, window, cx))
            .child(self.render_find_bar_demo(now, reduce_motion, window, cx))
    }
}
