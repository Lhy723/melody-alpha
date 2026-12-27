//! 临时「组件预览」设置页（第 9 批 —— 核心高频组件）：
//! 1. **主输入框 Composer**（`view.rs` + `home_composer.rs`）：16px 圆角、`#1c1c1f` 深色实底、
//!    对齐 Kettu `--composer-border` / `--composer-shadow`（普通聚焦无光环）、内嵌引用芯片与发送按钮；
//! 2. **Markdown 代码块**（`view.rs` + `plugins/renderer.rs`）：32px 顶栏、等宽语言标签、
//!    仅图标复制按钮（点击切换绿色勾选反馈）、10px 圆角与细分割线；
//! 3. **GFM 表格**（`plugins/renderer.rs`）：10px 圆角、柔和底色表头与细分割线。

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    box_shadow,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _, Icon, Sizable as _,
};
use gpui_kit::*;

use crate::app_state::AppState;
use crate::theme_bridge;

/// 临时组件展示页（第 9 批）。
pub struct PreviewPage {
    app_state: Entity<AppState>,
    composer_has_text: bool,
    code_copied: bool,
}

impl PreviewPage {
    /// 创建第 9 批组件预览页。
    pub fn new(app_state: Entity<AppState>, _cx: &mut Context<Self>) -> Self {
        Self {
            app_state,
            composer_has_text: true,
            code_copied: false,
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
            .child(h_flex().gap(px(6.)).items_center().child(controls))
            .into_any_element()
    }

    fn toggle_chip(
        id: impl Into<ElementId>,
        label: &'static str,
        active: bool,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let weak = cx.entity().downgrade();
        div()
            .id(id)
            .h(px(24.))
            .px(px(9.))
            .rounded(px(999.))
            .bg(if active {
                theme.primary.alpha(0.12)
            } else {
                theme.muted.alpha(0.32)
            })
            .border_1()
            .border_color(if active {
                theme.primary.alpha(0.35)
            } else {
                theme.border.alpha(0.45)
            })
            .flex()
            .items_center()
            .cursor_pointer()
            .text_size(px(12.))
            .text_color(if active {
                theme.primary
            } else {
                theme.muted_foreground
            })
            .on_click(move |_, _, cx| {
                let _ = weak.update(cx, |this, cx| {
                    on_click(this, cx);
                    cx.notify();
                });
            })
            .child(label)
            .into_any_element()
    }

    /// 1. 会话与首页主输入框 Composer
    fn render_composer_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let primary = theme.primary;
        let card_bg: Hsla = if is_dark {
            gpui::rgb(0x1c1c1f).into()
        } else {
            theme.background
        };
        let border_color = if is_dark {
            gpui::white().alpha(0.08)
        } else {
            gpui::black().alpha(0.06)
        };
        let shadow = if is_dark {
            vec![
                box_shadow(px(0.), px(0.), px(0.), px(0.5), gpui::white().alpha(0.10)),
                box_shadow(px(0.), px(1.), px(2.), px(0.), gpui::black().alpha(0.40)),
            ]
        } else {
            vec![
                box_shadow(px(0.), px(0.), px(0.), px(0.5), gpui::black().alpha(0.06)),
                box_shadow(px(0.), px(1.), px(1.), px(-1.), gpui::black().alpha(0.10)),
                box_shadow(px(0.), px(1.), px(2.), px(0.), gpui::black().alpha(0.05)),
            ]
        };

        let controls = h_flex().gap(px(4.)).child(Self::toggle_chip(
            "pv9-text",
            if self.composer_has_text {
                "有内容"
            } else {
                "空输入"
            },
            self.composer_has_text,
            |this, _| this.composer_has_text = !this.composer_has_text,
            cx,
        ));

        let send_bg = if self.composer_has_text {
            primary
        } else {
            theme.muted.alpha(0.55)
        };
        let send_fg = if self.composer_has_text {
            theme.primary_foreground
        } else {
            theme.muted_foreground
        };
        let send_shadow = if self.composer_has_text {
            vec![
                box_shadow(px(0.), px(2.), px(6.), px(0.), primary.alpha(0.28)),
                box_shadow(px(0.), px(1.), px(2.), px(0.), black().opacity(0.12)),
            ]
        } else {
            vec![]
        };

        let quote_chip = h_flex()
            .w_full()
            .items_center()
            .gap(px(8.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme.border.alpha(if is_dark { 0.48 } else { 0.56 }))
            .bg(theme.muted.alpha(if is_dark { 0.36 } else { 0.48 }))
            .px(px(10.))
            .py(px(6.))
            .child(
                Icon::new(IconName::MessageSquareQuote)
                    .with_size(px(13.))
                    .text_color(primary),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(primary)
                    .child("引用 · 助手消息"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(theme.muted_foreground)
                    .child("对齐 Kettu composer.css 的 16px 圆角、聚焦光环与内嵌引用芯片"),
            )
            .child(
                Icon::new(IconName::X)
                    .with_size(px(11.))
                    .text_color(theme.muted_foreground),
            );

        let card = v_flex()
            .w_full()
            .rounded(px(16.))
            .border_1()
            .border_color(border_color)
            .bg(card_bg)
            .shadow(shadow)
            .px(px(14.))
            .py(px(11.))
            .gap(px(8.))
            .child(quote_chip)
            .child(
                div()
                    .h(px(40.))
                    .text_size(px(14.))
                    .text_color(if self.composer_has_text {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .child(if self.composer_has_text {
                        "帮我把代码块和表格也对齐到 Kettu 的规范"
                    } else {
                        "描述一个任务..."
                    }),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(
                        h_flex()
                            .gap(px(6.))
                            .items_center()
                            .child(
                                Icon::new(IconName::Plus)
                                    .size_4()
                                    .text_color(theme.muted_foreground),
                            )
                            .child(
                                div()
                                    .px(px(8.))
                                    .py(px(3.))
                                    .rounded(px(999.))
                                    .bg(theme.muted.alpha(0.45))
                                    .text_size(px(12.))
                                    .text_color(theme.foreground)
                                    .child("默认模式"),
                            ),
                    )
                    .child(
                        div()
                            .size(px(30.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(999.))
                            .bg(send_bg)
                            .shadow(send_shadow)
                            .child(Icon::new(IconName::ArrowUp).size_3().text_color(send_fg)),
                    ),
            );

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "1. 主输入框 Composer（view.rs + home_composer.rs）",
                "对齐 Kettu tokens.css：16px 圆角 + 0.5px 描边 + 轻阴影（普通聚焦无光环）+ 内嵌引用芯片",
                controls,
                cx,
            ))
            .child(card)
            .into_any_element()
    }

    /// 2. Markdown 代码块（32px 顶栏 + 等宽语言标签 + 仅图标复制）
    fn render_code_block_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let weak = cx.entity().downgrade();
        let block = v_flex()
            .w_full()
            .overflow_hidden()
            .rounded(px(10.))
            .bg(theme.muted.alpha(if is_dark { 0.40 } else { 0.50 }))
            .border_1()
            .border_color(theme.border.alpha(0.55))
            .child(
                h_flex()
                    .w_full()
                    .h(px(32.))
                    .px(px(12.))
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.border.alpha(0.45))
                    .child(
                        div()
                            .font_family(theme.mono_font_family.clone())
                            .text_size(px(11.5))
                            .text_color(theme.muted_foreground)
                            .child("rust"),
                    )
                    .child(
                        Button::new("pv9-code-copy")
                            .ghost()
                            .xsmall()
                            .tooltip(if self.code_copied {
                                "已复制"
                            } else {
                                "复制代码"
                            })
                            .icon(
                                Icon::new(if self.code_copied {
                                    IconName::Check
                                } else {
                                    IconName::Copy
                                })
                                .with_size(px(12.))
                                .text_color(if self.code_copied {
                                    theme.success
                                } else {
                                    theme.muted_foreground
                                }),
                            )
                            .on_click(move |_, _, cx| {
                                let _ = weak.update(cx, |this, cx| {
                                    this.code_copied = !this.code_copied;
                                    cx.notify();
                                });
                            }),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .px(px(12.))
                    .py(px(10.))
                    .font_family(theme.mono_font_family.clone())
                    .text_size(px(12.))
                    .line_height(relative(1.7))
                    .text_color(theme.foreground)
                    .child("fn main() {\n    println!(\"hello, kettu\");\n}"),
            );

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "2. Markdown 代码块（view.rs + plugins/renderer.rs）",
                "32px 顶栏 + 细分割线 + 等宽语言标签 + 仅图标复制（不再显示「复制代码」文字）",
                div(),
                cx,
            ))
            .child(block)
            .into_any_element()
    }

    /// 3. GFM 表格（10px 圆角 + 细分割线）
    fn render_table_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let hairline = theme.border.alpha(0.52);
        let row = |a: &'static str, b: &'static str, c: &'static str, header: bool| {
            let color = if header {
                theme.muted_foreground
            } else {
                theme.foreground
            };
            h_flex()
                .w_full()
                .px(px(12.))
                .py(px(8.))
                .bg(if header {
                    theme.foreground.alpha(0.04)
                } else {
                    gpui::transparent_black()
                })
                .child(
                    div()
                        .flex_1()
                        .text_size(px(13.))
                        .font_weight(if header {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(color)
                        .child(a),
                )
                .child(
                    div()
                        .flex_1()
                        .text_size(px(13.))
                        .font_weight(if header {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(color)
                        .child(b),
                )
                .child(
                    div()
                        .flex_1()
                        .text_size(px(13.))
                        .font_weight(if header {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(color)
                        .child(c),
                )
        };

        let table = v_flex()
            .w_full()
            .overflow_hidden()
            .rounded(px(10.))
            .border_1()
            .border_color(theme.border.alpha(0.58))
            .child(row("Token", "旧值", "Kettu 对齐值", true))
            .child(div().w_full().h(px(1.)).bg(hairline))
            .child(row("Composer 圆角", "14px", "16px", false))
            .child(div().w_full().h(px(1.)).bg(hairline))
            .child(row("代码块顶栏", "28px + 文字按钮", "32px + 仅图标", false))
            .child(div().w_full().h(px(1.)).bg(hairline))
            .child(row("表格圆角", "8px", "10px + 细分割线", false));

        v_flex()
            .w_full()
            .gap(px(10.))
            .child(Self::section_header(
                "3. Markdown GFM 表格（plugins/renderer.rs）",
                "10px 圆角 + 柔和表头底色 + 0.52 alpha 细分割线",
                div(),
                cx,
            ))
            .child(table)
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
                    .child("临时预览页（第 9 批 · 核心高频组件）：主输入框、Markdown 代码块与 GFM 表格，改动已同步到真实会话页与首页。"),
            )
            .child(self.render_composer_demo(cx))
            .child(self.render_code_block_demo(cx))
            .child(self.render_table_demo(cx))
    }
}
