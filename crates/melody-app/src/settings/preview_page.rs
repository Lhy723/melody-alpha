//! 临时「组件预览」设置页（第 4 批）：展示导入会话列表行、一级页面统计卡、
//! Bot 分组弹窗与主分割条手柄（参数与真实 `import.rs` / `pages.rs` / `shell/mod.rs` 同步）。

use gpui_kit::component::{
    box_shadow,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app_state::AppState;
use crate::motion::{ease_standard, transition_id, DURATION_OPEN};
use crate::theme_bridge;

/// 临时组件展示页（第 4 批）。
pub struct PreviewPage {
    app_state: Entity<AppState>,
    import_focused: usize,
    import_picked: [bool; 3],
    dialog_seq: u64,
    divider_dragging: bool,
    divider_width: f32,
    divider_drag_start: Option<(f32, f32)>,
}

impl PreviewPage {
    /// 创建第 4 批组件预览页。
    pub fn new(app_state: Entity<AppState>, _cx: &mut Context<Self>) -> Self {
        Self {
            app_state,
            import_focused: 0,
            import_picked: [true, false, false],
            dialog_seq: 0,
            divider_dragging: false,
            divider_width: 140.0,
            divider_drag_start: None,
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

    /// 1. 导入会话列表行（同步 `import.rs:916-1560`）
    fn render_import_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let accent = theme.primary;
        let border = theme.border;
        let hover = theme.muted.alpha(0.25);

        let rows = [
            (
                "重构上下文面板 Tab 滑行",
                "OpenCode · 18 条消息 · 昨天",
                true,
            ),
            (
                "排查 macOS 打包签名错误",
                "Claude Code · 32 条消息 · 2 天前",
                false,
            ),
            ("整理工作流节点设计规范", "Codex · 9 条消息 · 1 周前", false),
        ];
        let mut list = v_flex().w_full().gap(px(6.));
        for (i, (title, meta, imported)) in rows.iter().enumerate() {
            let focused = self.import_focused == i;
            let picked = self.import_picked[i];
            let weak_r = cx.entity().downgrade();
            list = list.child(
                v_flex()
                    .id(SharedString::from(format!("pv-import-{i}")))
                    .w_full()
                    .gap(px(4.))
                    .p(px(10.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if focused {
                        accent.alpha(0.55)
                    } else if picked {
                        accent.alpha(0.32)
                    } else {
                        border.alpha(0.45)
                    })
                    .when(focused, |el| el.bg(accent.alpha(0.10)))
                    .when(!focused && picked, |el| el.bg(accent.alpha(0.05)))
                    .hover(move |s| s.bg(hover))
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        let _ = weak_r.update(cx, |this, cx| {
                            this.import_focused = i;
                            this.import_picked[i] = !this.import_picked[i];
                            cx.notify();
                        });
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child(*title),
                            )
                            .when(*imported, |el| {
                                el.child(
                                    div()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded(px(5.))
                                        .bg(theme.success.alpha(0.12))
                                        .text_size(px(10.5))
                                        .text_color(theme.success)
                                        .child("已导入"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme.muted_foreground)
                            .child(*meta),
                    ),
            );
        }

        Self::section_card(
            "1. 导入会话列表行（同步 import.rs）",
            "修复 theme.accent 导致的隐形选中框；点击行切换聚焦与勾选态",
            div(),
            list,
            cx,
        )
    }

    /// 2. 一级页面统计卡 `stat_card`（同步 `pages.rs:956-995`）
    fn render_stats_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let selection = theme.muted.alpha(0.45);
        let hover_bg = selection.alpha(0.9);
        let hover_border = theme.muted_foreground.alpha(0.36);
        let items = [
            ("活跃会话", "12", "较上周 +3"),
            ("本月 Token", "2.4M", "主模型 DeepSeek V4.1"),
            ("已归档", "48", "随时可恢复"),
        ];
        let mut row = h_flex().w_full().gap(px(10.));
        for (i, (title, val, hint)) in items.iter().enumerate() {
            row = row.child(
                v_flex()
                    .id(SharedString::from(format!("pv-stat-{i}")))
                    .flex_1()
                    .min_w(px(140.))
                    .gap(px(6.))
                    .p(px(14.))
                    .rounded(px(12.))
                    .bg(selection.alpha(0.45))
                    .border_1()
                    .border_color(theme.muted_foreground.alpha(0.18))
                    .shadow(vec![
                        box_shadow(px(0.), px(2.), px(8.), px(0.), black().opacity(0.04)),
                        box_shadow(px(0.), px(1.), px(2.), px(0.), black().opacity(0.03)),
                    ])
                    .hover(move |s| {
                        s.bg(hover_bg).border_color(hover_border).shadow(vec![
                            box_shadow(px(0.), px(4.), px(12.), px(0.), black().opacity(0.08)),
                            box_shadow(px(0.), px(1.), px(3.), px(0.), black().opacity(0.04)),
                        ])
                    })
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted_foreground)
                            .child(*title),
                    )
                    .child(
                        div()
                            .text_size(px(22.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(*val),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme.muted_foreground)
                            .child(*hint),
                    ),
            );
        }

        Self::section_card(
            "2. 一级页面统计卡 stat_card（同步 pages.rs）",
            "12px 圆角 + 轻双层阴影 + 悬停柔和提亮",
            div(),
            row,
            cx,
        )
    }

    /// 3. Bot 分组弹窗与主分割条手柄（同步 `shell/mod.rs:1677, 3591`）
    fn render_dialog_and_divider_demo(
        &self,
        reduce_motion: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let panel_bg: Hsla = if theme.mode.is_dark() {
            gpui::rgb(0x1c1c1f).into()
        } else {
            theme.background
        };
        let dialog = v_flex()
            .w(px(318.))
            .gap(px(10.))
            .p(px(14.))
            .rounded(px(12.))
            .bg(panel_bg)
            .border_1()
            .border_color(theme.border.alpha(0.65))
            .shadow(vec![
                box_shadow(0., 16., 40., 0., black().opacity(0.20)),
                box_shadow(0., 2., 8., 0., black().opacity(0.08)),
            ])
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child("新建 Bot 分组"),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme.muted_foreground)
                    .child("给常用 Agent 提示词建立分组，侧栏中可随时折叠"),
            )
            .child(
                div()
                    .w_full()
                    .h(px(32.))
                    .px(px(10.))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(theme.border.alpha(0.65))
                    .flex()
                    .items_center()
                    .text_size(px(12.5))
                    .text_color(theme.foreground)
                    .child("代码审查"),
            )
            .child(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap(px(6.))
                    .child(Button::new("pv-dlg-cancel").ghost().small().label("取消"))
                    .child(Button::new("pv-dlg-ok").primary().small().label("创建")),
            );
        let dialog_el = if reduce_motion {
            dialog.into_any_element()
        } else {
            dialog
                .with_animation(
                    transition_id("pv-bot-dlg", "", self.dialog_seq),
                    Animation::new(DURATION_OPEN).with_easing(ease_standard),
                    |this, delta| this.opacity(delta).relative().top(px(8.0 * (1.0 - delta))),
                )
                .into_any_element()
        };

        let weak_down = cx.entity().downgrade();
        let weak_move = cx.entity().downgrade();
        let weak_up = cx.entity().downgrade();
        let weak_up_out = cx.entity().downgrade();
        let is_dragging = self.divider_dragging || self.divider_drag_start.is_some();
        let sidebar_w = self.divider_width;
        let line_color = if is_dragging {
            theme.primary.alpha(0.65)
        } else {
            theme.border.alpha(0.45)
        };
        let divider_demo = h_flex()
            .id("pv-split-container")
            .flex_1()
            .h(px(88.))
            .rounded(px(10.))
            .border_1()
            .border_color(theme.border.alpha(0.45))
            .overflow_hidden()
            .on_mouse_move(move |ev, _, cx| {
                let _ = weak_move.update(cx, |this, cx| {
                    if let Some((start_x, start_w)) = this.divider_drag_start {
                        let dx = f32::from(ev.position.x) - start_x;
                        this.divider_width = (start_w + dx).clamp(64.0, 280.0);
                        cx.notify();
                    }
                });
            })
            .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                let _ = weak_up.update(cx, |this, cx| {
                    if this.divider_drag_start.take().is_some() {
                        this.divider_dragging = false;
                        cx.notify();
                    }
                });
            })
            .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                let _ = weak_up_out.update(cx, |this, cx| {
                    if this.divider_drag_start.take().is_some() {
                        this.divider_dragging = false;
                        cx.notify();
                    }
                });
            })
            .child(
                div()
                    .w(px(sidebar_w))
                    .h_full()
                    .flex_shrink_0()
                    .bg(theme.sidebar)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.))
                    .text_color(theme.muted_foreground)
                    .child(format!("侧栏 {:.0}px", sidebar_w)),
            )
            .child(
                div()
                    .id("pv-split-handle")
                    .w(px(8.))
                    .h_full()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_col_resize()
                    .hover(|s| s.bg(theme.primary.alpha(0.14)))
                    .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
                        let _ = weak_down.update(cx, |this, cx| {
                            this.divider_drag_start =
                                Some((f32::from(ev.position.x), this.divider_width));
                            this.divider_dragging = true;
                            cx.notify();
                        });
                    })
                    .child(div().w(px(2.)).h_full().bg(line_color)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.))
                    .text_color(theme.muted_foreground)
                    .child("按住中间分割线左右拖动"),
            );

        let controls = h_flex()
            .gap(px(4.))
            .child(Self::pill_toggle(
                "pv-dlg-replay",
                "重播弹窗",
                false,
                |this, _| this.dialog_seq = this.dialog_seq.wrapping_add(1),
                cx,
            ))
            .child(Self::pill_toggle(
                "pv-div-drag",
                if self.divider_dragging {
                    "结束拖拽态"
                } else {
                    "模拟拖拽态"
                },
                self.divider_dragging,
                |this, _| this.divider_dragging = !this.divider_dragging,
                cx,
            ));

        Self::section_card(
            "3. Bot 分组弹窗与主分割条手柄（同步 shell/mod.rs）",
            "暗色 #1c1c1f + 双层浮层阴影 + 主分割条 primary 拖拽高亮",
            controls,
            h_flex()
                .w_full()
                .gap(px(16.))
                .items_center()
                .child(dialog_el)
                .child(divider_demo),
            cx,
        )
    }
}

impl Render for PreviewPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
                    .child("临时预览页（第 4 批）：导入会话行、一级页面统计卡、Bot 分组弹窗与主分割条手柄。"),
            )
            .child(self.render_import_demo(cx))
            .child(self.render_stats_demo(cx))
            .child(self.render_dialog_and_divider_demo(reduce_motion, cx))
    }
}
