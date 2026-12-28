//! 临时「组件预览」设置页（第 14 批 —— 设置页核心大件）：
//! 1. **MCP 服务器列表行**（`settings/mcp_page.rs`）：对齐 Kettu `.k-code` 无描边等宽协议徽标 +
//!    `.ui-ss-badge[data-tone='ok']` 6px 状态圆点；
//! 2. **工作流列表行**（`settings/workflows_page.rs`）：无描边来源标签 + 6px 绿色「当前」圆点。

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::Button, h_flex, switch::Switch, v_flex, ActiveTheme as _, Icon, Sizable as _,
};
use gpui_kit::*;

use crate::app_state::AppState;
use crate::settings::{
    settings_group, SETTINGS_CAPTION_FONT_SIZE, SETTINGS_CAPTION_LINE_HEIGHT,
    SETTINGS_HINT_FONT_SIZE, SETTINGS_HINT_LINE_HEIGHT, SETTINGS_ROW_FONT_SIZE,
    SETTINGS_ROW_LINE_HEIGHT,
};
use crate::theme_bridge::{self, WEIGHT_MEDIUM};

/// 临时组件展示页（第 14 批）。
pub struct PreviewPage {
    app_state: Entity<AppState>,
    mcp_enabled: [bool; 2],
    selected_workflow: usize,
}

impl PreviewPage {
    /// 创建第 14 批组件预览页。
    pub fn new(app_state: Entity<AppState>, _cx: &mut Context<Self>) -> Self {
        Self {
            app_state,
            mcp_enabled: [true, false],
            selected_workflow: 0,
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

    fn render_mcp_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let muted = theme.muted_foreground;
        let mono = theme.mono_font_family.clone();
        let chip_bg = theme.muted.alpha(if is_dark { 0.45 } else { 0.55 });
        let items = [
            ("context7", "stdio", "npx -y @upstash/context7-mcp"),
            ("remote-docs", "http", "https://mcp.example.com/v1"),
        ];
        let rows = items
            .iter()
            .enumerate()
            .map(|(i, (name, transport, detail))| {
                let enabled = self.mcp_enabled[i];
                let weak = cx.entity().downgrade();
                let (dot, label, text_color) = if enabled {
                    (theme.success, "已启用", theme.foreground)
                } else {
                    (muted, "已停用", muted)
                };
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .size(px(20.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(Icon::new(IconName::Wrench).size_4().text_color(muted)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                h_flex()
                                    .gap(px(8.))
                                    .items_center()
                                    .child(
                                        div()
                                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                                            .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                                            .child(*name),
                                    )
                                    .child(
                                        div()
                                            .px(px(6.))
                                            .py(px(1.))
                                            .rounded(px(5.))
                                            .bg(chip_bg)
                                            .font_family(mono.clone())
                                            .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                                            .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                                            .text_color(muted)
                                            .child(*transport),
                                    )
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap(px(5.))
                                            .child(div().size(px(6.)).rounded_full().bg(dot))
                                            .child(
                                                div()
                                                    .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                                                    .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                                                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                                                    .text_color(text_color)
                                                    .child(label),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                    .text_color(muted)
                                    .child(*detail),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .items_center()
                            .child(
                                Button::new(SharedString::from(format!("pv14-mcp-edit-{i}")))
                                    .small()
                                    .label("编辑"),
                            )
                            .child(
                                Switch::new(SharedString::from(format!("pv14-mcp-sw-{i}")))
                                    .checked(enabled)
                                    .on_change(move |checked, _, cx| {
                                        let checked = *checked;
                                        let _ = weak.update(cx, |this, cx| {
                                            this.mcp_enabled[i] = checked;
                                            cx.notify();
                                        });
                                    }),
                            ),
                    )
                    .into_any_element()
            })
            .collect();

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "1. MCP 服务器列表行（settings/mcp_page.rs）",
                "对齐 Kettu .k-code 无描边等宽协议徽标 + 6px 状态圆点",
                cx,
            ))
            .child(settings_group("全部服务器", None, rows, cx))
            .into_any_element()
    }

    fn render_workflow_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let muted = theme.muted_foreground;
        let chip_bg = theme.muted.alpha(if is_dark { 0.45 } else { 0.55 });
        let items = [
            ("实现并验证", "内置模板", "4 步 · 1 个确认闸门"),
            ("UI 对齐巡检", "自定义", "3 步 · 0 个确认闸门"),
        ];
        let rows = items
            .iter()
            .enumerate()
            .map(|(i, (name, source, meta))| {
                let selected = self.selected_workflow == i;
                let weak = cx.entity().downgrade();
                let mut badges = h_flex().gap(px(8.)).items_center().child(
                    div()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(5.))
                        .bg(chip_bg)
                        .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                        .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_MEDIUM))
                        .text_color(muted)
                        .child(*source),
                );
                if selected {
                    badges = badges.child(
                        h_flex()
                            .items_center()
                            .gap(px(5.))
                            .child(div().size(px(6.)).rounded_full().bg(theme.success))
                            .child(
                                div()
                                    .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                                    .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                                    .text_color(theme.foreground)
                                    .child("当前"),
                            ),
                    );
                }
                let mut actions = h_flex().gap(px(6.)).items_center();
                if !selected {
                    actions = actions.child(
                        Button::new(SharedString::from(format!("pv14-wf-sel-{i}")))
                            .small()
                            .label("设为当前")
                            .on_click(move |_, _, cx| {
                                let _ = weak.update(cx, |this, cx| {
                                    this.selected_workflow = i;
                                    cx.notify();
                                });
                            }),
                    );
                }
                actions = actions.child(
                    Button::new(SharedString::from(format!("pv14-wf-edit-{i}")))
                        .small()
                        .label("编辑"),
                );

                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .size(px(20.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(Icon::new(IconName::Workflow).size_4().text_color(muted)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                h_flex()
                                    .gap(px(8.))
                                    .items_center()
                                    .child(
                                        div()
                                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                                            .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                                            .child(*name),
                                    )
                                    .child(badges),
                            )
                            .child(
                                div()
                                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                    .text_color(muted)
                                    .child(*meta),
                            ),
                    )
                    .child(actions)
                    .into_any_element()
            })
            .collect();

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "2. 工作流列表行（settings/workflows_page.rs）",
                "无描边来源标签 + 6px 绿色「当前」圆点指示",
                cx,
            ))
            .child(settings_group("全部工作流", None, rows, cx))
            .into_any_element()
    }
}

impl Render for PreviewPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
                        "临时预览页（第 14 批 · 设置页核心大件）：MCP 服务器列表行与工作流列表行。",
                    ),
            )
            .child(self.render_mcp_demo(cx))
            .child(self.render_workflow_demo(cx))
    }
}
