//! 临时「组件预览」设置页（第 18 批 —— 逐项拆成 10 个独立组件卡片，1:1 对照代码改动）：
//! 1. 底部终端标签条（`view.rs`）
//! 2. 提问卡「必答」标签（`view.rs`）
//! 3. 导入会话弹窗行（`import.rs`）
//! 4. 首页拖拽遮罩（`home_drop.rs`）
//! 5. 搜索命中角色标签（`search_dialog.rs`）
//! 6. 工作流并行组容器与徽标（`workflow.rs`）
//! 7. 插件中心已安装卡片（`plugins/hub.rs`）
//! 8. 插件市场卡片（`plugins/hub.rs`）
//! 9. 插件市场详情头（`plugins/market_detail.rs`）
//! 10. 安装队列状态胶囊 & 插件引用芯片（`plugins/install_queue.rs` / `mention_input.rs`）

use std::time::Instant;

use gpui_kit::assets::IconName;
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _, Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app_state::AppState;
use crate::motion::{ease_out_quint, InterruptibleTransition, DURATION_GLIDE};
use crate::settings::{
    settings_card_bg, settings_card_shadow, SETTINGS_CAPTION_FONT_SIZE,
    SETTINGS_CAPTION_LINE_HEIGHT, SETTINGS_GROUP_RADIUS, SETTINGS_HINT_FONT_SIZE,
    SETTINGS_HINT_LINE_HEIGHT, SETTINGS_ROW_FONT_SIZE,
};
use crate::theme_bridge::{WEIGHT_MEDIUM, WEIGHT_NORMAL, WEIGHT_SEMIBOLD};

/// 临时组件展示页（第 18 批）。
pub struct PreviewPage {
    app_state: Entity<AppState>,
    active_term: usize,
    term_glide: InterruptibleTransition,
    picked_import: usize,
    chips: Vec<&'static str>,
}

impl PreviewPage {
    /// 创建第 18 批组件预览页。
    pub fn new(app_state: Entity<AppState>, _cx: &mut Context<Self>) -> Self {
        Self {
            app_state,
            active_term: 0,
            term_glide: InterruptibleTransition::new(0.0, DURATION_GLIDE),
            picked_import: 0,
            chips: vec!["@context_panel.rs", "@workflow.rs"],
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
        let card_border = if is_dark {
            gpui::white().alpha(0.08)
        } else {
            gpui::black().alpha(0.07)
        };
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

    fn icon_tile(box_sz: f32, radius: f32, icon: IconName, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        div()
            .flex_shrink_0()
            .size(px(box_sz))
            .rounded(px(radius))
            .bg(theme.muted.alpha(0.28))
            .flex()
            .items_center()
            .justify_center()
            .child(
                Icon::new(icon)
                    .with_size(px(box_sz * 0.5))
                    .text_color(theme.muted_foreground),
            )
            .into_any_element()
    }

    fn render_terminal_tabs(&self, pos: f32, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        const TAB_W: f32 = 88.0;
        const GAP: f32 = 4.0;
        let tabs = ["zsh · main", "cargo test", "logs"];
        h_flex()
            .relative()
            .items_center()
            .gap(px(GAP))
            .child(
                div()
                    .absolute()
                    .top(px(0.))
                    .left(px(pos * (TAB_W + GAP)))
                    .w(px(TAB_W))
                    .h(px(24.))
                    .rounded(px(7.))
                    .bg(fg.alpha(0.08)),
            )
            .children(tabs.into_iter().enumerate().map(|(i, label)| {
                let active = i == self.active_term;
                let weak = cx.entity().downgrade();
                div()
                    .id(("preview-btm-term", i))
                    .relative()
                    .w(px(TAB_W))
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(7.))
                    .text_size(px(12.))
                    .font_weight(FontWeight(if active {
                        WEIGHT_MEDIUM
                    } else {
                        WEIGHT_NORMAL
                    }))
                    .text_color(if active { fg } else { muted })
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.active_term = i;
                            cx.notify();
                        });
                    })
                    .child(label)
            }))
            .into_any_element()
    }

    fn render_required_badge(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        h_flex()
            .w_full()
            .gap(px(8.))
            .items_center()
            .child(
                div()
                    .flex_shrink_0()
                    .rounded(px(5.))
                    .bg(theme.warning.alpha(0.12))
                    .px(px(6.))
                    .py(px(1.))
                    .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                    .text_color(theme.warning)
                    .child("必答"),
            )
            .child(
                div()
                    .flex_1()
                    .text_size(px(SETTINGS_ROW_FONT_SIZE))
                    .text_color(theme.foreground)
                    .child("是否同步提交本地改动到远程分支？"),
            )
            .into_any_element()
    }

    fn render_import_rows(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        v_flex()
            .w_full()
            .gap(px(6.))
            .children(
                [
                    ("2026-12-28 · UI 对齐会话", "42 条消息"),
                    ("2026-12-27 · 文件树排查", "18 条消息"),
                ]
                .into_iter()
                .enumerate()
                .map(|(i, (title, meta))| {
                    let active = self.picked_import == i;
                    let weak = cx.entity().downgrade();
                    h_flex()
                        .id(("preview-import-row", i))
                        .w_full()
                        .px(px(10.))
                        .py(px(9.))
                        .gap(px(10.))
                        .items_center()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(if active {
                            theme.border
                        } else {
                            gpui::transparent_black()
                        })
                        .when(active, |el| el.bg(fg.alpha(0.075)))
                        .hover(move |s| s.bg(fg.alpha(0.045)))
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.picked_import = i;
                                cx.notify();
                            });
                        })
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(SETTINGS_ROW_FONT_SIZE))
                                .font_weight(FontWeight(WEIGHT_MEDIUM))
                                .text_color(fg)
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                                .text_color(muted)
                                .child(meta),
                        )
                }),
            )
            .into_any_element()
    }

    fn render_home_drop(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let primary = theme.primary;
        let muted = theme.muted_foreground;
        div()
            .w_full()
            .p(px(4.))
            .child(
                v_flex()
                    .w_full()
                    .py(px(22.))
                    .items_center()
                    .justify_center()
                    .gap(px(6.))
                    .rounded(px(14.))
                    .border_2()
                    .border_dashed()
                    .border_color(primary)
                    .bg(primary.alpha(0.06))
                    .child(
                        Icon::new(IconName::Download)
                            .with_size(px(20.))
                            .text_color(primary),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(primary)
                            .child("松开以附加文件"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(muted)
                            .child("图片与文件会随本条消息一起发送"),
                    ),
            )
            .into_any_element()
    }

    fn render_search_hit(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let is_dark = theme.mode.is_dark();
        v_flex()
            .w_full()
            .gap(px(6.))
            .children(
                [
                    ("用户", true, "我希望每批对齐的组件是更大块的"),
                    ("助手", false, "第 18 批一次性对齐全部剩余 10 处组件"),
                ]
                .into_iter()
                .map(|(role, is_user, snippet)| {
                    h_flex()
                        .w_full()
                        .gap(px(8.))
                        .items_center()
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(7.))
                        .bg(if is_user {
                            fg.alpha(0.04)
                        } else {
                            gpui::transparent_black()
                        })
                        .child(
                            div()
                                .flex_shrink_0()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(px(5.))
                                .bg(if is_user {
                                    fg.alpha(if is_dark { 0.10 } else { 0.07 })
                                } else {
                                    theme.muted.alpha(0.25)
                                })
                                .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                                .text_color(if is_user { fg } else { muted })
                                .child(role),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(SETTINGS_ROW_FONT_SIZE))
                                .text_color(fg)
                                .child(snippet),
                        )
                }),
            )
            .into_any_element()
    }

    fn render_workflow_group(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        v_flex()
            .w_full()
            .gap(px(6.))
            .rounded(px(10.))
            .border_l(px(2.5))
            .border_color(theme.success.alpha(0.62))
            .bg(theme.success.alpha(0.05))
            .p(px(10.))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(6.))
                    .items_center()
                    .child(
                        Icon::new(IconName::Network)
                            .with_size(px(12.))
                            .text_color(muted),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                            .text_color(fg)
                            .child("并行组「代码与文档审查」"),
                    )
                    .child(
                        div()
                            .rounded_full()
                            .bg(theme.muted.alpha(0.55))
                            .border_1()
                            .border_color(theme.border.alpha(0.65))
                            .px(px(6.))
                            .py(px(1.))
                            .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                            .text_color(muted)
                            .child("2 步同时执行"),
                    ),
            )
            .children(
                ["静态检查与 clippy", "文档与链接校对"]
                    .into_iter()
                    .map(|step| {
                        h_flex()
                            .w_full()
                            .gap(px(8.))
                            .px(px(10.))
                            .py(px(7.))
                            .rounded(px(8.))
                            .bg(settings_card_bg(cx))
                            .border_1()
                            .border_color(theme.border.alpha(0.5))
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(SETTINGS_ROW_FONT_SIZE))
                                    .text_color(fg)
                                    .child(step),
                            )
                            .child(
                                h_flex()
                                    .gap(px(4.))
                                    .items_center()
                                    .rounded_full()
                                    .bg(theme.muted.alpha(0.5))
                                    .border_1()
                                    .border_color(theme.border.alpha(0.75))
                                    .px(px(6.))
                                    .py(px(1.))
                                    .child(
                                        Icon::new(IconName::Bot)
                                            .with_size(px(10.))
                                            .text_color(muted),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                                            .text_color(fg)
                                            .child("独立会话"),
                                    ),
                            )
                    }),
            )
            .into_any_element()
    }

    fn render_installed_plugin_card(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        h_flex()
            .w_full()
            .gap(px(10.))
            .items_center()
            .child(Self::icon_tile(30.0, 8.0, IconName::Puzzle, cx))
            .child(
                v_flex()
                    .flex_1()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                            .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                            .text_color(theme.foreground)
                            .child("Git Diff Enhancer"),
                    )
                    .child(
                        div()
                            .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                            .text_color(theme.muted_foreground)
                            .child("v1.4.2 · 已启用"),
                    ),
            )
            .into_any_element()
    }

    fn render_market_card(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        h_flex()
            .w_full()
            .pt(px(14.))
            .px(px(14.))
            .pb(px(16.))
            .gap(px(12.))
            .rounded(px(14.))
            .border_1()
            .border_color(theme.border.alpha(0.55))
            .shadow(vec![
                gpui_kit::component::box_shadow(
                    px(0.),
                    px(1.),
                    px(3.),
                    px(0.),
                    gpui::black().alpha(0.06),
                ),
                gpui_kit::component::box_shadow(
                    px(0.),
                    px(0.),
                    px(1.),
                    px(0.),
                    gpui::black().alpha(0.04),
                ),
            ])
            .hover(|s| {
                s.shadow(vec![
                    gpui_kit::component::box_shadow(
                        px(0.),
                        px(4.),
                        px(12.),
                        px(0.),
                        gpui::black().alpha(0.10),
                    ),
                    gpui_kit::component::box_shadow(
                        px(0.),
                        px(1.),
                        px(3.),
                        px(0.),
                        gpui::black().alpha(0.06),
                    ),
                ])
            })
            .items_center()
            .child(Self::icon_tile(40.0, 11.0, IconName::Globe, cx))
            .child(
                v_flex()
                    .flex_1()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                            .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                            .text_color(theme.foreground)
                            .child("Code Search Pro"),
                    )
                    .child(
                        div()
                            .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                            .text_color(theme.muted_foreground)
                            .child("跨仓库语义搜索与跳转（悬停看中性描边提亮）"),
                    ),
            )
            .into_any_element()
    }

    fn render_market_detail_head(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        h_flex()
            .w_full()
            .gap(px(12.))
            .items_center()
            .child(Self::icon_tile(52.0, 14.0, IconName::Layers, cx))
            .child(
                v_flex()
                    .flex_1()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                            .text_color(theme.foreground)
                            .child("Workspace Toolkit"),
                    )
                    .child(
                        div()
                            .text_size(px(SETTINGS_HINT_FONT_SIZE))
                            .text_color(theme.muted_foreground)
                            .child("详情页 52×52 统一中性图标底托 + 细描边"),
                    ),
            )
            .into_any_element()
    }

    fn render_queue_and_chips(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let weak_reset = cx.entity().downgrade();
        h_flex()
            .w_full()
            .flex_wrap()
            .gap(px(8.))
            .items_center()
            .child(
                div()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded_full()
                    .bg(fg.alpha(0.07))
                    .text_size(px(11.))
                    .text_color(fg)
                    .child("安装中"),
            )
            .child(
                div()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded_full()
                    .bg(fg.alpha(0.07))
                    .text_size(px(11.))
                    .text_color(fg)
                    .child("更新中"),
            )
            .children(self.chips.iter().enumerate().map(|(i, label)| {
                let weak_rm = cx.entity().downgrade();
                h_flex()
                    .id(("preview-mention-chip", i))
                    .gap(px(4.))
                    .pl(px(8.))
                    .pr(px(5.))
                    .py(px(2.))
                    .rounded(px(7.))
                    .bg(fg.alpha(0.06))
                    .border_1()
                    .border_color(theme.border.alpha(0.65))
                    .items_center()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        let _ = weak_rm.update(cx, |this, cx| {
                            if i < this.chips.len() {
                                this.chips.remove(i);
                                cx.notify();
                            }
                        });
                    })
                    .child(
                        div()
                            .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                            .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                            .text_color(fg)
                            .child(*label),
                    )
                    .child(Icon::new(IconName::X).with_size(px(10.)).text_color(muted))
            }))
            .when(self.chips.is_empty(), |el| {
                el.child(
                    div()
                        .id("preview-chip-restore")
                        .px(px(7.))
                        .py(px(2.))
                        .rounded(px(7.))
                        .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                        .text_color(muted)
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            let _ = weak_reset.update(cx, |this, cx| {
                                this.chips = vec!["@context_panel.rs", "@workflow.rs"];
                                cx.notify();
                            });
                        })
                        .child("恢复示例芯片"),
                )
            })
            .into_any_element()
    }
}

impl Render for PreviewPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let now = Instant::now();
        self.term_glide
            .retarget(self.active_term as f32, now, reduce_motion);
        if self.term_glide.is_running(now) {
            window.request_animation_frame();
        }
        let term_pos = self.term_glide.value_at_eased(now, ease_out_quint);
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
                    .child("临时预览页（第 18 批大收口）：逐项展开全部 10 个组件，与代码改动 1:1 对应。"),
            )
            .child(Self::section(
                "1. 底部终端标签条（view.rs）",
                "7px 中性选中态 + 180ms ease_out_quint 滑行底板（点击切换）。",
                self.render_terminal_tabs(term_pos, cx),
                cx,
            ))
            .child(Self::section(
                "2. 提问卡「必答」标签（view.rs）",
                "5px 圆角，语义 warning.alpha(0.12) + warning 文字。",
                self.render_required_badge(cx),
                cx,
            ))
            .child(Self::section(
                "3. 导入会话弹窗行（import.rs）",
                "对齐 session-import.css .kettu-imp__row：8px 圆角、9/10px 内边距、静息无边框、active 才有 --border-default。",
                self.render_import_rows(cx),
                cx,
            ))
            .child(Self::section(
                "4. 首页拖拽遮罩（home_drop.rs）",
                "对齐 attachments/drop-overlay.tsx：外层 bg-card p-18，内层 14px 虚线 --control-on + 6% 浅底 + Download 图标 + 居中标题/提示。",
                self.render_home_drop(cx),
                cx,
            ))
            .child(Self::section(
                "5. 搜索命中角色标签（search_dialog.rs）",
                "用户命中标签去主色蓝底，改中性灰胶囊。",
                self.render_search_hit(cx),
                cx,
            ))
            .child(Self::section(
                "6. 工作流并行组容器与徽标（workflow.rs）",
                "对齐 workflow-start.css .kettu-wf-parallel-group：2.5px 左侧 --thread-done (62%) 引导条 + 5% 极淡底。",
                self.render_workflow_group(cx),
                cx,
            ))
            .child(Self::section(
                "7. 插件中心已安装卡片（plugins/hub.rs）",
                "对齐 marketplace/redesign.css .mx-icon-tile--sm：30×30、8px 圆角、无描边 --bg-subtle 底托。",
                self.render_installed_plugin_card(cx),
                cx,
            ))
            .child(Self::section(
                "8. 插件市场卡片（plugins/hub.rs）",
                "对齐 marketplace/redesign.css .mx-card / .mx-icon-tile：14px 圆角、双阴影悬浮抬起、40×40/11px 无描边底托。",
                self.render_market_card(cx),
                cx,
            ))
            .child(Self::section(
                "9. 插件市场详情头（plugins/market_detail.rs）",
                "对齐 .mx-icon-tile：52×52、14px 圆角、无描边 --bg-subtle 底托。",
                self.render_market_detail_head(cx),
                cx,
            ))
            .child(Self::section(
                "10. 安装队列状态胶囊 & 插件引用芯片（install_queue.rs / mention_input.rs）",
                "中性状态胶囊 + 7px 细描边引用芯片（点击芯片可移除）。",
                self.render_queue_and_chips(cx),
                cx,
            ))
    }
}
