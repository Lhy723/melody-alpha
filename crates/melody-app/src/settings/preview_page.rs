//! 临时「组件预览」设置页（第 7 批）：
//! 1. 真实 `RailPluginMenu`（Icon Rail `...` 插件管理浮层）；
//! 2. 真实 `status_dot_badge`（Kettu `.ui-ss-badge[data-tone='ok']` 圆点状态指示）；
//! 3. `RailDragPreview` 悬浮胶囊与 `AboutPage` 双层柔影图标块；
//! 4. 模型行选中底色（`theme.primary.alpha(0.12)` 替换 `theme.accent`）。

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{box_shadow, h_flex, v_flex, ActiveTheme as _, Icon};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app_state::AppState;
use crate::plugins::icon_asset::{render_plugin_icon, PluginIconSource};
use crate::settings::{setting_row, settings_group, status_dot_badge};
use crate::shell::rail_menu::{RailMenuRow, RailPluginMenu};
use crate::theme_bridge::{self, CAPTION_FONT_SIZE, WEIGHT_MEDIUM};

/// 临时组件展示页（第 7 批）。
pub struct PreviewPage {
    app_state: Entity<AppState>,
    rail_hovered: Option<String>,
    rail_pinned: [bool; 3],
    selected_model: usize,
}

impl PreviewPage {
    /// 创建第 7 批组件预览页。
    pub fn new(app_state: Entity<AppState>, _cx: &mut Context<Self>) -> Self {
        Self {
            app_state,
            rail_hovered: Some("melody.git".to_string()),
            rail_pinned: [true, false, true],
            selected_model: 1,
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

    /// 1. 直接复用真实 `RailPluginMenu`
    fn render_rail_menu_demo(&self, cx: &Context<Self>) -> AnyElement {
        let weak_pin = cx.entity().downgrade();
        let weak_hover = cx.entity().downgrade();
        let rows = vec![
            RailMenuRow {
                id: "melody.notes".to_string(),
                label: "本地文档库".to_string(),
                icon_source: PluginIconSource::Builtin("book-open".to_string()),
                pinned: self.rail_pinned[0],
            },
            RailMenuRow {
                id: "melody.git".to_string(),
                label: "Git 工作流".to_string(),
                icon_source: PluginIconSource::Builtin("git-branch".to_string()),
                pinned: self.rail_pinned[1],
            },
            RailMenuRow {
                id: "melody.terminal".to_string(),
                label: "快捷终端".to_string(),
                icon_source: PluginIconSource::Builtin("terminal".to_string()),
                pinned: self.rail_pinned[2],
            },
        ];

        let menu = RailPluginMenu {
            rows,
            hovered: self.rail_hovered.clone(),
            on_open: Rc::new(|_, _, _, _| {}),
            on_toggle_pin: Rc::new(move |id, next, _, _, cx| {
                let idx = match id {
                    "melody.notes" => Some(0),
                    "melody.git" => Some(1),
                    "melody.terminal" => Some(2),
                    _ => None,
                };
                if let Some(idx) = idx {
                    let _ = weak_pin.update(cx, |this, cx| {
                        this.rail_pinned[idx] = next;
                        cx.notify();
                    });
                }
            }),
            on_hover_row: Rc::new(move |id, entered, _, cx| {
                let id = id.to_string();
                let _ = weak_hover.update(cx, |this, cx| {
                    if entered {
                        this.rail_hovered = Some(id);
                    } else if this.rail_hovered.as_deref() == Some(id.as_str()) {
                        this.rail_hovered = None;
                    }
                    cx.notify();
                });
            }),
        };

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "1. 侧栏插件浮层菜单（shell/rail_menu.rs）",
                "直接渲染真实 RailPluginMenu：深色 #1c1c1f + 双层柔影 + 分割线 + 悬停图钉",
                cx,
            ))
            .child(h_flex().w_full().py(px(6.)).child(menu))
            .into_any_element()
    }

    /// 2. 真实 `status_dot_badge`（Kettu `.ui-ss-badge[data-tone='ok']`）与通知调试分组
    fn render_status_badges_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let group = settings_group(
            "状态指示与通知调试",
            Some("直接调用真实 status_dot_badge，无胶囊底、6px 语义色圆点 + 正文"),
            vec![
                setting_row(
                    "Bundle 就绪状态",
                    "对齐 Kettu .ui-ss-badge[data-tone='ok']",
                    status_dot_badge("已就绪（.app Bundle）", theme.success, cx),
                    cx,
                ),
                setting_row(
                    "裸二进制降级",
                    "未签名时自动走应用内 Toast 提醒",
                    status_dot_badge("未就绪（裸二进制）", theme.warning, cx),
                    cx,
                ),
            ],
            cx,
        );

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "2. 圆点状态指示（settings/mod.rs + notification_page.rs）",
                "同步收口「发送测试通知」进 settings_group 卡片，统一状态视觉",
                cx,
            ))
            .child(group)
            .into_any_element()
    }

    /// 3. `RailDragPreview` 悬浮胶囊与 `AboutPage` 双层柔影图标块
    fn render_drag_and_about_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let drag_bg: Hsla = if is_dark {
            gpui::rgb(0x1c1c1f).into()
        } else {
            theme.background
        };

        let drag_chip = h_flex()
            .items_center()
            .gap(px(6.))
            .px(px(9.))
            .py(px(5.))
            .rounded(px(8.))
            .bg(drag_bg)
            .border_1()
            .border_color(theme.border.alpha(if is_dark { 0.60 } else { 0.68 }))
            .shadow(vec![
                box_shadow(
                    0.,
                    10.,
                    24.,
                    0.,
                    black().opacity(if is_dark { 0.38 } else { 0.14 }),
                ),
                box_shadow(
                    0.,
                    2.,
                    6.,
                    0.,
                    black().opacity(if is_dark { 0.24 } else { 0.06 }),
                ),
            ])
            .opacity(0.95)
            .child(render_plugin_icon(
                &PluginIconSource::Builtin("book-open".to_string()),
                px(14.),
                theme.foreground,
            ))
            .child(
                div()
                    .text_size(px(CAPTION_FONT_SIZE))
                    .line_height(px(16.))
                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                    .text_color(theme.foreground)
                    .child("本地文档库"),
            );

        let about_icon = div()
            .size(px(64.))
            .rounded(px(16.))
            .bg(theme.primary)
            .border_1()
            .border_color(gpui::white().opacity(if is_dark { 0.16 } else { 0.24 }))
            .shadow(vec![
                box_shadow(0., 10., 24., 0., theme.primary.alpha(0.28)),
                box_shadow(0., 2., 6., 0., black().opacity(0.14)),
            ])
            .flex()
            .items_center()
            .justify_center()
            .child(
                Icon::new(IconName::Music4)
                    .size_8()
                    .text_color(theme.primary_foreground),
            );

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "3. 拖拽悬浮胶囊与关于页图标块（icon_rail.rs + about_page.rs）",
                "补齐 Kettu --elevation-float 双层柔影与亮边描边",
                cx,
            ))
            .child(settings_group(
                "悬浮层次对比",
                None,
                vec![
                    setting_row(
                        "Icon Rail 拖拽预览胶囊",
                        "拖动固定区插件图标时的浮动芯片",
                        drag_chip.into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "关于页应用图标块",
                        "64×64 圆角主色图标，增加主题色柔光投影",
                        about_icon.into_any_element(),
                        cx,
                    ),
                ],
                cx,
            ))
            .into_any_element()
    }

    /// 4. 模型行选中底色（修复 `view.rs:12008` 最后一处 `theme.accent`）
    fn render_model_row_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let hover = theme.muted.alpha(if is_dark { 0.34 } else { 0.46 });
        let selected_bg = theme.primary.alpha(0.12);
        let items = [
            ("Claude Sonnet 4.5", "anthropic"),
            ("Gemini 2.5 Pro", "google"),
            ("GPT-5", "openai"),
        ];

        let mut list = v_flex().w_full().gap(px(2.));
        for (i, (label, meta)) in items.iter().enumerate() {
            let checked = self.selected_model == i;
            let weak = cx.entity().downgrade();
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("pv7-model-{i}")))
                    .w_full()
                    .gap(px(8.))
                    .items_center()
                    .rounded(px(6.))
                    .px(px(8.))
                    .py(px(6.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .when(checked, |s| s.bg(selected_bg))
                    .on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.selected_model = i;
                            cx.notify();
                        });
                    })
                    .child(div().w(px(14.)).flex_shrink_0().when(checked, |s| {
                        s.child(
                            Icon::new(IconName::Check)
                                .size_3()
                                .text_color(theme.primary),
                        )
                    }))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(13.))
                            .text_color(theme.foreground)
                            .child(*label),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme.muted_foreground)
                            .child(*meta),
                    ),
            );
        }

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "4. 模型行选中底色（shell/workbench/view.rs:12008）",
                "替换最后一处 theme.accent 选中底色为统一 theme.primary.alpha(0.12)",
                cx,
            ))
            .child(settings_group(
                "模型列表",
                None,
                vec![list.into_any_element()],
                cx,
            ))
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
                        "临时预览页（第 7 批）：全部改动已应用到真实模块，这里复用真实组件展示。",
                    ),
            )
            .child(self.render_rail_menu_demo(cx))
            .child(self.render_status_badges_demo(cx))
            .child(self.render_drag_and_about_demo(cx))
            .child(self.render_model_row_demo(cx))
    }
}
