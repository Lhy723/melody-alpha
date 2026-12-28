//! 临时「组件预览」设置页（第 19 批 —— 逐项拆成 10 个独立组件卡片，1:1 对照代码改动）：
//! 1. 总览统计卡片（`shell/pages.rs` `stat_card`）
//! 2. 会话看板筛选芯片与列表（`shell/pages.rs` `session_board_section`）
//! 3. 产物列表卡片（`shell/pages.rs` `ArtifactsPage`）
//! 4. 定时任务表单与模式切换（`shell/pages.rs` `RoutinesPage`）
//! 5. 用量预算卡与榜单行（`shell/pages.rs` `UsagePage`）
//! 6. 导入会话工具栏、芯片、勾选行与预览区（`import.rs`）
//! 7. 工作流蓝图卡片与运行态脉冲（`workflow.rs`）
//! 8. 大纲条目选中态（`view.rs` `wb-outline-entry`）
//! 9. 提问卡选项选中态（`view.rs` `wb-question-option`）
//! 10. 模型选择器浮层行（`view.rs` `model_row`）

use gpui_kit::assets::IconName;
use gpui_kit::component::{box_shadow, h_flex, v_flex, ActiveTheme as _, Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app_state::AppState;
use crate::motion::{ease_standard, pulse_opacity, transition_id, DURATION_PULSE_ATTENTION};
use crate::settings::{
    settings_card_bg, settings_card_shadow, SETTINGS_CAPTION_FONT_SIZE,
    SETTINGS_CAPTION_LINE_HEIGHT, SETTINGS_GROUP_RADIUS, SETTINGS_HINT_FONT_SIZE,
    SETTINGS_HINT_LINE_HEIGHT, SETTINGS_ROW_FONT_SIZE,
};
use crate::theme_bridge::{WEIGHT_MEDIUM, WEIGHT_NORMAL, WEIGHT_SEMIBOLD};

/// 临时组件展示页（第 19 批）。
pub struct PreviewPage {
    app_state: Entity<AppState>,
    board_filter: usize,
    routine_kind: usize,
    import_chip: usize,
    picked_import: usize,
    workflow_running: bool,
    workflow_gen: u64,
    outline_active: usize,
    question_selected: usize,
    model_selected: usize,
}

impl PreviewPage {
    /// 创建第 19 批组件预览页。
    pub fn new(app_state: Entity<AppState>, _cx: &mut Context<Self>) -> Self {
        Self {
            app_state,
            board_filter: 0,
            routine_kind: 1,
            import_chip: 0,
            picked_import: 0,
            workflow_running: true,
            workflow_gen: 0,
            outline_active: 1,
            question_selected: 0,
            model_selected: 1,
        }
    }

    fn card_border(cx: &Context<Self>) -> Hsla {
        if cx.theme().mode.is_dark() {
            gpui::white().alpha(0.08)
        } else {
            gpui::black().alpha(0.07)
        }
    }

    fn section(
        title: &'static str,
        note: &'static str,
        body: AnyElement,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let card_border = Self::card_border(cx);
        v_flex()
            .w_full()
            .gap(px(8.))
            .child(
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
                    ),
            )
            .child(
                v_flex()
                    .w_full()
                    .rounded(SETTINGS_GROUP_RADIUS)
                    .bg(settings_card_bg(cx))
                    .border_1()
                    .border_color(card_border)
                    .shadow(settings_card_shadow(is_dark))
                    .p(px(14.))
                    .child(body),
            )
            .into_any_element()
    }

    fn neutral_chip(
        id: SharedString,
        label: &'static str,
        count: Option<&'static str>,
        active: bool,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let border = theme.border;
        let surface = theme.background;
        let hover_bg = theme.muted.alpha(0.28);
        let active_bg = fg.alpha(0.075);
        let active_border = fg.alpha(0.24);
        let weak = cx.entity().downgrade();
        h_flex()
            .id(id)
            .h(px(26.))
            .px(px(9.))
            .gap(px(5.))
            .items_center()
            .rounded(px(7.))
            .border_1()
            .border_color(if active {
                active_border
            } else {
                border.alpha(0.85)
            })
            .bg(if active { active_bg } else { surface })
            .cursor_pointer()
            .hover(move |s| {
                s.bg(if active { active_bg } else { hover_bg })
                    .border_color(active_border)
            })
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                let _ = weak.update(cx, |this, cx| {
                    on_click(this, cx);
                    cx.notify();
                });
            })
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight(if active {
                        WEIGHT_MEDIUM
                    } else {
                        WEIGHT_NORMAL
                    }))
                    .text_color(if active { fg } else { muted })
                    .child(label),
            )
            .when_some(count, |el, count| {
                el.child(
                    div()
                        .text_size(px(12.))
                        .text_color(if active {
                            fg.alpha(0.72)
                        } else {
                            muted.alpha(0.85)
                        })
                        .child(count),
                )
            })
            .into_any_element()
    }

    fn render_stat_cards(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let card_bg = settings_card_bg(cx);
        let card_border = Self::card_border(cx);
        let hover_border = theme.muted_foreground.alpha(0.28);
        let items = [
            (
                "工作区",
                "melody-alpha",
                "/Users/lhy/Project/Client/melody-alpha",
            ),
            ("活跃会话", "第 19 批 UI 对齐", "Claude Code · 刚刚"),
            ("已启用插件", "6", "来自插件中心"),
        ];
        h_flex()
            .w_full()
            .gap(px(10.))
            .children(items.into_iter().map(|(title, value, hint)| {
                v_flex()
                    .id(SharedString::from(format!("preview-stat-{title}")))
                    .flex_1()
                    .min_w_0()
                    .gap(px(6.))
                    .p(px(14.))
                    .rounded(px(12.))
                    .bg(card_bg)
                    .border_1()
                    .border_color(card_border)
                    .shadow(settings_card_shadow(is_dark))
                    .hover(move |s| {
                        s.border_color(hover_border).shadow(vec![
                            box_shadow(px(0.), px(4.), px(12.), px(0.), black().opacity(0.07)),
                            box_shadow(px(0.), px(1.), px(3.), px(0.), black().opacity(0.04)),
                        ])
                    })
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                            .text_color(theme.muted_foreground)
                            .child(title),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(22.))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                            .text_color(theme.foreground)
                            .child(value),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child(hint),
                    )
            }))
            .into_any_element()
    }

    fn render_board_preview(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let row_hover = fg.alpha(0.04);
        let filters = [
            ("全部", "12"),
            ("运行中", "2"),
            ("待确认", "1"),
            ("错误", "0"),
        ];
        let rows = [
            (
                theme.primary,
                "运行中",
                "对齐 overview/usage 卡片",
                "melody-alpha",
                "刚刚",
            ),
            (
                theme.warning,
                "待确认",
                "重构插件中心详情页",
                "melody-alpha",
                "4 分钟前",
            ),
            (muted, "空闲", "清理旧设置项", "kettu-ref", "2 小时前"),
        ];
        v_flex()
            .w_full()
            .gap(px(10.))
            .child(h_flex().w_full().items_center().gap(px(6.)).children(
                filters.into_iter().enumerate().map(|(i, (label, cnt))| {
                    Self::neutral_chip(
                        SharedString::from(format!("preview-board-f-{i}")),
                        label,
                        Some(cnt),
                        self.board_filter == i,
                        move |this, _| this.board_filter = i,
                        cx,
                    )
                }),
            ))
            .child(
                v_flex()
                    .w_full()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(Self::card_border(cx))
                    .overflow_hidden()
                    .children(rows.into_iter().enumerate().map(
                        |(i, (dot, state, title, ws, time))| {
                            h_flex()
                                .id(SharedString::from(format!("preview-board-row-{i}")))
                                .w_full()
                                .items_center()
                                .gap(px(10.))
                                .px(px(12.))
                                .py(px(8.))
                                .when(i < 2, |el| el.border_b_1().border_color(muted.alpha(0.08)))
                                .hover(move |s| s.bg(row_hover))
                                .child(div().size(px(6.)).rounded(px(999.)).bg(dot))
                                .child(
                                    div()
                                        .w(px(52.))
                                        .text_size(px(12.))
                                        .text_color(muted)
                                        .child(state),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(13.))
                                        .text_color(fg)
                                        .child(title),
                                )
                                .child(div().text_size(px(12.)).text_color(muted).child(ws))
                                .child(
                                    div()
                                        .w(px(64.))
                                        .text_right()
                                        .text_size(px(12.))
                                        .text_color(muted)
                                        .child(time),
                                )
                        },
                    )),
            )
            .into_any_element()
    }

    fn render_artifacts_preview(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let row_hover = fg.alpha(0.04);
        let rows = [
            ("crates/melody-app/src/shell/pages.rs", "183.4 KB", "刚刚"),
            (
                "crates/melody-app/src/shell/workbench/import.rs",
                "84.2 KB",
                "3 分钟前",
            ),
            (
                "crates/melody-app/src/shell/workbench/workflow.rs",
                "162.8 KB",
                "8 分钟前",
            ),
        ];
        v_flex()
            .w_full()
            .rounded(px(12.))
            .border_1()
            .border_color(Self::card_border(cx))
            .overflow_hidden()
            .children(rows.into_iter().enumerate().map(|(i, (path, size, age))| {
                h_flex()
                    .id(SharedString::from(format!("preview-art-row-{i}")))
                    .w_full()
                    .items_center()
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(7.))
                    .when(i < 2, |el| el.border_b_1().border_color(muted.alpha(0.08)))
                    .hover(move |s| s.bg(row_hover))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .text_color(fg)
                            .child(path),
                    )
                    .child(
                        div()
                            .w(px(72.))
                            .text_right()
                            .text_size(px(12.))
                            .text_color(muted)
                            .child(size),
                    )
                    .child(
                        div()
                            .w(px(64.))
                            .text_right()
                            .text_size(px(12.))
                            .text_color(muted)
                            .child(age),
                    )
                    .child(Icon::new(IconName::ChevronRight).size_3().text_color(muted))
            }))
            .into_any_element()
    }

    fn render_routine_preview(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let kinds = ["按间隔", "每日时间", "一次性"];
        v_flex()
            .w_full()
            .gap(px(10.))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .children(kinds.into_iter().enumerate().map(|(i, label)| {
                        Self::neutral_chip(
                            SharedString::from(format!("preview-routine-k-{i}")),
                            label,
                            None,
                            self.routine_kind == i,
                            move |this, _| this.routine_kind = i,
                            cx,
                        )
                    }))
                    .child(div().flex_1())
                    .child(
                        div()
                            .px(px(6.))
                            .py(px(1.))
                            .rounded(px(5.))
                            .bg(muted.alpha(0.12))
                            .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                            .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                            .text_color(muted)
                            .child("Bot：值班助手"),
                    ),
            )
            .into_any_element()
    }

    fn render_usage_preview(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let input_c = theme.primary.alpha(0.82);
        let output_c = theme.info;
        let cache_c = muted.alpha(0.42);
        let dot = |color: Hsla, label: &'static str| {
            h_flex()
                .items_center()
                .gap(px(4.))
                .child(div().size(px(8.)).rounded_full().bg(color))
                .child(div().text_size(px(12.)).text_color(muted).child(label))
        };
        let ranks = [
            ("Claude Code", "420.5k", "输入 280.1k · 输出 140.4k"),
            ("Codex CLI", "198.2k", "输入 130.0k · 输出 68.2k"),
        ];
        v_flex()
            .w_full()
            .gap(px(12.))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .px(px(6.))
                            .py(px(1.))
                            .rounded_full()
                            .bg(muted.alpha(0.12))
                            .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                            .text_color(muted)
                            .child("本机统计"),
                    )
                    .child(div().flex_1())
                    .child(dot(input_c, "输入"))
                    .child(dot(output_c, "输出"))
                    .child(dot(cache_c, "缓存")),
            )
            .child(
                v_flex()
                    .w_full()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(Self::card_border(cx))
                    .overflow_hidden()
                    .children(
                        ranks
                            .into_iter()
                            .enumerate()
                            .map(|(i, (name, total, detail))| {
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .gap(px(8.))
                                    .px(px(12.))
                                    .py(px(7.))
                                    .when(i == 0, |el| {
                                        el.border_b_1().border_color(muted.alpha(0.08))
                                    })
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_size(px(13.))
                                            .text_color(fg)
                                            .child(name),
                                    )
                                    .child(
                                        div()
                                            .w(px(72.))
                                            .text_right()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                                            .text_color(fg)
                                            .child(total),
                                    )
                                    .child(
                                        div()
                                            .w(px(148.))
                                            .text_right()
                                            .text_size(px(12.))
                                            .text_color(muted)
                                            .child(detail),
                                    )
                            }),
                    ),
            )
            .into_any_element()
    }

    fn render_import_preview(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let border = theme.border;
        let hover = theme.muted.alpha(0.25);
        let success = theme.success;
        let primary = theme.primary;
        let primary_fg = theme.primary_foreground;
        let chips = [("全部", "18"), ("Claude", "11"), ("Codex", "7")];
        let rows = [
            ("修复排序胶囊左移问题", "Claude", true, false),
            ("对齐导入会话弹窗行样式", "Codex", false, true),
        ];
        let weak = cx.entity().downgrade();
        v_flex()
            .w_full()
            .rounded(px(10.))
            .border_1()
            .border_color(border.alpha(0.55))
            .overflow_hidden()
            .child(
                h_flex()
                    .w_full()
                    .px(px(14.))
                    .py(px(10.))
                    .gap(px(8.))
                    .items_center()
                    .bg(theme.muted.alpha(0.22))
                    .border_b_1()
                    .border_color(border.alpha(0.45))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(muted)
                            .child("点击会话查看预览并勾选，可多选后批量导入。"),
                    )
                    .child(
                        div()
                            .px(px(9.))
                            .py(px(4.))
                            .rounded(px(8.))
                            .bg(theme.background)
                            .border_1()
                            .border_color(border.alpha(0.85))
                            .text_size(px(12.))
                            .text_color(muted)
                            .child("刷新"),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .px(px(14.))
                    .py(px(8.))
                    .gap(px(6.))
                    .children(chips.into_iter().enumerate().map(|(i, (label, cnt))| {
                        Self::neutral_chip(
                            SharedString::from(format!("preview-imp-chip-{i}")),
                            label,
                            Some(cnt),
                            self.import_chip == i,
                            move |this, _| this.import_chip = i,
                            cx,
                        )
                    })),
            )
            .child(
                v_flex()
                    .w_full()
                    .px(px(14.))
                    .pb(px(10.))
                    .gap(px(4.))
                    .children(rows.into_iter().enumerate().map(
                        |(i, (title, agent, picked, imported))| {
                            let focused = self.picked_import == i;
                            let weak = weak.clone();
                            let marker = if imported {
                                div()
                                    .size(px(14.))
                                    .rounded(px(4.))
                                    .bg(success.alpha(0.16))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(Icon::new(IconName::Check).size_3().text_color(success))
                            } else if picked {
                                div()
                                    .size(px(14.))
                                    .rounded(px(4.))
                                    .bg(primary)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        Icon::new(IconName::Check).size_3().text_color(primary_fg),
                                    )
                            } else {
                                div()
                                    .size(px(14.))
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(border.alpha(0.85))
                            };
                            h_flex()
                                .id(SharedString::from(format!("preview-imp-row-{i}")))
                                .w_full()
                                .gap(px(8.))
                                .items_center()
                                .px(px(10.))
                                .py(px(9.))
                                .rounded(px(8.))
                                .border_1()
                                .border_color(if focused { border } else { transparent_black() })
                                .when(focused, |el| el.bg(hover.alpha(1.2)))
                                .cursor_pointer()
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    let _ = weak.update(cx, |this, cx| {
                                        this.picked_import = i;
                                        cx.notify();
                                    });
                                })
                                .child(marker)
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(px(13.))
                                        .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                                        .text_color(fg)
                                        .child(title),
                                )
                                .when(imported, |el| {
                                    el.child(
                                        div()
                                            .h(px(20.))
                                            .flex()
                                            .items_center()
                                            .px(px(6.))
                                            .rounded(px(5.))
                                            .bg(success.alpha(0.14))
                                            .text_size(px(11.))
                                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                                            .text_color(success)
                                            .child("已导入"),
                                    )
                                })
                                .child(
                                    div()
                                        .h(px(20.))
                                        .flex()
                                        .items_center()
                                        .px(px(6.))
                                        .rounded(px(5.))
                                        .bg(muted.alpha(0.12))
                                        .text_size(px(11.))
                                        .font_weight(FontWeight(WEIGHT_MEDIUM))
                                        .text_color(muted)
                                        .child(agent),
                                )
                        },
                    )),
            )
            .child(
                h_flex()
                    .w_full()
                    .px(px(14.))
                    .py(px(8.))
                    .gap(px(8.))
                    .items_center()
                    .bg(theme.muted.alpha(0.16))
                    .border_t_1()
                    .border_color(border.alpha(0.45))
                    .child(
                        div()
                            .w(px(36.))
                            .flex()
                            .justify_center()
                            .py(px(1.))
                            .rounded(px(5.))
                            .bg(primary.alpha(0.12))
                            .text_size(px(11.))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                            .text_color(primary)
                            .child("用户"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(fg)
                            .child("预览区采用 --dialog-well 浅底与 5px 角色胶囊。"),
                    ),
            )
            .into_any_element()
    }

    fn render_workflow_preview(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let border = theme.border;
        let primary = theme.primary;
        let panel = settings_card_bg(cx);
        let motion_enabled = !self.app_state.read(cx).reduce_motion();
        let running = self.workflow_running;
        let weak = cx.entity().downgrade();

        let step_card = v_flex()
            .w_full()
            .rounded(px(12.))
            .border_1()
            .border_color(if running {
                primary.alpha(0.48)
            } else {
                border.alpha(0.85)
            })
            .bg(panel)
            .overflow_hidden()
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(6.))
                    .px(px(10.))
                    .py(px(7.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(13.))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                            .text_color(fg)
                            .child("实现组件对齐"),
                    )
                    .child(
                        div()
                            .px(px(6.))
                            .py(px(1.))
                            .rounded(px(999.))
                            .bg(if running {
                                primary.alpha(0.12)
                            } else {
                                muted.alpha(0.12)
                            })
                            .text_size(px(11.))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                            .text_color(if running { primary } else { muted })
                            .child(if running { "运行中" } else { "待执行" }),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(6.))
                    .px(px(10.))
                    .py(px(5.))
                    .border_t_1()
                    .border_color(border.alpha(0.55))
                    .bg(theme.muted.alpha(0.32))
                    .text_size(px(12.))
                    .text_color(muted)
                    .child("Claude · 对照 Kettu 源码并同步预览页"),
            );
        let step_el = if running && motion_enabled {
            step_card
                .with_animation(
                    transition_id("preview-wf-step", "running", self.workflow_gen),
                    Animation::new(DURATION_PULSE_ATTENTION).with_easing(ease_standard),
                    move |this, delta| {
                        this.border_color(primary.alpha(0.42 + 0.36 * pulse_opacity(delta)))
                    },
                )
                .into_any_element()
        } else {
            step_card.into_any_element()
        };

        v_flex()
            .w_full()
            .rounded(px(16.))
            .border_1()
            .border_color(border.alpha(0.75))
            .bg(theme.muted.alpha(0.20))
            .overflow_hidden()
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(8.))
                    .bg(panel.alpha(0.84))
                    .border_b_1()
                    .border_color(border.alpha(0.6))
                    .child(
                        Icon::new(IconName::Sparkles)
                            .with_size(px(13.))
                            .text_color(muted),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(13.))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                            .text_color(fg)
                            .child("工作流蓝图 · 3 步"),
                    )
                    .child(
                        div()
                            .id("preview-wf-toggle")
                            .px(px(8.))
                            .py(px(2.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(border.alpha(0.8))
                            .text_size(px(11.))
                            .text_color(muted)
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                let _ = weak.update(cx, |this, cx| {
                                    this.workflow_running = !this.workflow_running;
                                    this.workflow_gen += 1;
                                    cx.notify();
                                });
                            })
                            .child(if running {
                                "切到待执行"
                            } else {
                                "切到运行中"
                            }),
                    ),
            )
            .child(div().p(px(12.)).child(step_el))
            .into_any_element()
    }

    fn render_outline_preview(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let hover = theme.muted.alpha(0.25);
        let items = [
            "# 第 19 批对齐清单",
            "## 1. overview / usage 页面",
            "## 2. import / workflow",
        ];
        let weak = cx.entity().downgrade();
        v_flex()
            .w_full()
            .gap(px(2.))
            .children(items.into_iter().enumerate().map(|(i, label)| {
                let active = self.outline_active == i;
                let weak = weak.clone();
                div()
                    .id(SharedString::from(format!("preview-outline-{i}")))
                    .w_full()
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .when(active, |el| el.bg(fg.alpha(0.075)))
                    .hover(move |s| s.bg(hover))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.outline_active = i;
                            cx.notify();
                        });
                    })
                    .text_size(px(12.))
                    .font_weight(FontWeight(if active {
                        WEIGHT_MEDIUM
                    } else {
                        WEIGHT_NORMAL
                    }))
                    .text_color(if active { fg } else { muted })
                    .child(label)
            }))
            .into_any_element()
    }

    fn render_question_preview(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let border = theme.border;
        let primary = theme.primary;
        let hover = theme.muted.alpha(0.25);
        let options = [
            (
                "一次性打包第 19 批",
                "覆盖 5 页、import、workflow 与 view.rs",
            ),
            ("只先做 plugins/pages.rs", "延后其余页面"),
        ];
        let weak = cx.entity().downgrade();
        v_flex()
            .w_full()
            .gap(px(6.))
            .children(options.into_iter().enumerate().map(|(i, (label, desc))| {
                let selected = self.question_selected == i;
                let weak = weak.clone();
                let ring = div()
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
                    });
                h_flex()
                    .id(SharedString::from(format!("preview-q-opt-{i}")))
                    .w_full()
                    .gap(px(8.))
                    .items_start()
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if selected {
                        fg.alpha(0.28)
                    } else {
                        border.alpha(0.55)
                    })
                    .bg(if selected {
                        fg.alpha(0.065)
                    } else {
                        theme.muted.alpha(0.08)
                    })
                    .hover(move |s| s.bg(hover))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.question_selected = i;
                            cx.notify();
                        });
                    })
                    .child(ring)
                    .child(
                        v_flex()
                            .flex_1()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(SETTINGS_ROW_FONT_SIZE))
                                    .text_color(fg)
                                    .child(label),
                            )
                            .child(div().text_size(px(12.)).text_color(muted).child(desc)),
                    )
            }))
            .into_any_element()
    }

    fn render_model_rows(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let primary = theme.primary;
        let hover = theme.muted.alpha(0.32);
        let models = [
            ("默认", "跟随当前 Agent 配置"),
            ("Claude Sonnet 4.6", "claude-sonnet-4-6"),
            ("GPT-5.4", "gpt-5.4"),
        ];
        let weak = cx.entity().downgrade();
        v_flex()
            .w_full()
            .gap(px(2.))
            .children(models.into_iter().enumerate().map(|(i, (label, meta))| {
                let checked = self.model_selected == i;
                let weak = weak.clone();
                h_flex()
                    .id(SharedString::from(format!("preview-model-{i}")))
                    .w_full()
                    .gap(px(8.))
                    .items_center()
                    .rounded(px(7.))
                    .px(px(8.))
                    .py(px(6.))
                    .when(checked, |el| el.bg(fg.alpha(0.075)))
                    .hover(move |s| s.bg(hover))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.model_selected = i;
                            cx.notify();
                        });
                    })
                    .child(div().w(px(14.)).flex_shrink_0().when(checked, |el| {
                        el.child(Icon::new(IconName::Check).size_3().text_color(primary))
                    }))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(13.))
                            .text_color(fg)
                            .child(label),
                    )
                    .child(div().text_size(px(12.)).text_color(muted).child(meta))
            }))
            .into_any_element()
    }
}

impl Render for PreviewPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        v_flex()
            .id("preview-page")
            .w_full()
            .gap(px(20.))
            .child(
                div()
                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                    .text_color(muted)
                    .child("临时预览页（第 19 批）：逐项展开全部 10 个组件，与生产代码 1:1 对应。"),
            )
            .child(Self::section(
                "1. 总览统计卡片（shell/pages.rs）",
                "移除 selection.alpha(0.45/0.9)，统一用 card_bg + card_border + card_shadow（悬浮抬起）。",
                self.render_stat_cards(cx),
                cx,
            ))
            .child(Self::section(
                "2. 会话看板筛选芯片与列表（shell/pages.rs）",
                "中性选中芯片（点击切换）、6px 状态圆点、12px 列表卡片与中性悬浮底。",
                self.render_board_preview(cx),
                cx,
            ))
            .child(Self::section(
                "3. 产物列表卡片（shell/pages.rs）",
                "12px 阴影卡片容器 + 极淡底部分隔线 + 中性悬浮底。",
                self.render_artifacts_preview(cx),
                cx,
            ))
            .child(Self::section(
                "4. 定时任务表单与模式切换（shell/pages.rs）",
                "去蓝色主按钮分段切换，改中性选中芯片（点击切换）；Bot 徽章改中性底色。",
                self.render_routine_preview(cx),
                cx,
            ))
            .child(Self::section(
                "5. 用量预算卡与榜单（shell/pages.rs）",
                "12px 卡片壳、中性「本机统计」胶囊、可读柱状图配色、统一分组榜单。",
                self.render_usage_preview(cx),
                cx,
            ))
            .child(Self::section(
                "6. 导入会话工具栏 / 芯片 / 行 / 预览区（import.rs）",
                "对齐 session-import.css：上下细线工具栏托盘、26px/7px 芯片、4px 勾选框、5px 徽标、浅底预览区。",
                self.render_import_preview(cx),
                cx,
            ))
            .child(Self::section(
                "7. 工作流蓝图卡片与运行态脉冲（workflow.rs）",
                "对齐 workflow-start.css：16px 蓝图壳、毛玻璃顶栏、双段卡片执行槽与克制呼吸脉冲（点击切换状态）。",
                self.render_workflow_preview(cx),
                cx,
            ))
            .child(Self::section(
                "8. 大纲条目选中态（view.rs）",
                "对齐 session/outline.css .ks-outline__item：中性墨色 + medium 字重 + 7.5% 淡底（点击切换）。",
                self.render_outline_preview(cx),
                cx,
            ))
            .child(Self::section(
                "9. 提问卡选项选中态（view.rs）",
                "中性选中底与细描边 + 主色单选圆点（点击切换）。",
                self.render_question_preview(cx),
                cx,
            ))
            .child(Self::section(
                "10. 模型选择器浮层行（view.rs）",
                "对齐 affect/model-picker.css：7px 圆角、中性选中底 + 主色勾选标（点击切换）。",
                self.render_model_rows(cx),
                cx,
            ))
    }
}
