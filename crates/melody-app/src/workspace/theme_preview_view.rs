//! 「主题预览」主路由：当前主题系统的实时可视化验证台。
//!
//! 三块内容，全部只读 `cx.theme()` 与 [`crate::theme_bridge`] 的产物：
//!
//! 1. 顶部快捷切换条：颜色模式（跟随系统 / 浅色 / 深色）、内置主题预设、
//!    毛玻璃开关——都走 [`crate::settings::apply_appearance`] 统一生效并落盘；
//! 2. 语义色板总览：6 个核心 Token 的实际色值与对比度状态；
//! 3. 组件实时画廊：按钮 / 胶囊 / 输入框 / 开关 / 进度条 / 列表行在**当前**
//!    主题下的样子，调完色一眼就能核对视觉一致性。
//!
//! 视图层不出现任何字面色值：颜色一律来自语义 Token（单元测试里有源码守卫）。

use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState},
    progress::Progress,
    switch::Switch,
    tab::{Tab, TabBar},
    v_flex, ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, Theme,
};
use gpui_kit::*;
use melody_core::{ThemeMode, THEME_PRESETS};

use crate::app_state::AppState;
use crate::settings::apply_appearance;
use crate::shell::ShellRoute;
use crate::theme_bridge::{color_to_hex, contrast_ratio, flatten};

/// 主区左右内边距。
const CONTENT_PADDING_X: Pixels = px(24.);
/// 语义色板卡片宽度。
const TOKEN_CARD_WIDTH: Pixels = px(168.);
/// 语义色卡片的色块高度。
const TOKEN_SWATCH_HEIGHT: Pixels = px(40.);
/// 正文的最低可读对比度（WCAG AAA）。
const MIN_BODY_CONTRAST: f32 = 7.0;
/// 非正文元素的最低对比度（WCAG AA）。
const MIN_UI_CONTRAST: f32 = 4.5;

/// 一个语义 Token 的展示描述。
struct SemanticToken {
    /// 卡片标题。
    title: &'static str,
    /// 一句话说明。
    description: &'static str,
    /// 当前主题下的实际颜色。
    value: fn(&Theme) -> Hsla,
    /// 以它作为前景 / 背景的对照色。
    pair: fn(&Theme) -> Hsla,
    /// 期望的最低对比度；`None` 表示纯装饰（不做达标判定）。
    minimum: Option<f32>,
}

/// 6 个核心语义 Token（顺序即画廊顺序）。
fn semantic_tokens() -> [SemanticToken; 6] {
    [
        SemanticToken {
            title: "主背景",
            description: "主卡片底色，始终不透明",
            value: |theme| theme.background,
            pair: |theme| theme.foreground,
            minimum: Some(MIN_BODY_CONTRAST),
        },
        SemanticToken {
            title: "侧栏",
            description: "开启毛玻璃时按透明度透出桌面",
            value: |theme| theme.sidebar,
            pair: |theme| theme.foreground,
            minimum: Some(MIN_BODY_CONTRAST),
        },
        SemanticToken {
            title: "次级浮起",
            description: "hover 行、分组与胶囊底座",
            value: |theme| theme.muted,
            pair: |theme| theme.foreground,
            minimum: Some(MIN_BODY_CONTRAST),
        },
        SemanticToken {
            title: "边框",
            description: "1px 描边与分割线",
            value: |theme| theme.border,
            pair: |theme| theme.background,
            minimum: None,
        },
        SemanticToken {
            title: "强调色",
            description: "按钮、选中态与聚焦描边",
            value: |theme| theme.primary,
            pair: |theme| theme.primary_foreground,
            minimum: Some(MIN_UI_CONTRAST),
        },
        SemanticToken {
            title: "主文字",
            description: "正文与标题",
            value: |theme| theme.foreground,
            pair: |theme| theme.background,
            minimum: Some(MIN_BODY_CONTRAST),
        },
    ]
}

/// 主题预览视图。
pub struct ThemePreviewView {
    app_state: Entity<AppState>,
    /// 画廊里的输入框示例（只为展示视觉，不参与任何业务）。
    sample_input: Entity<InputState>,
    /// 画廊里的开关示例。
    sample_switch: bool,
    _subscriptions: Vec<Subscription>,
}

impl ThemePreviewView {
    /// 构造视图并订阅配置变化（外观一变整页跟着重绘）。
    pub fn new(app_state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sample_input = cx.new(|cx| InputState::new(window, cx).placeholder("输入框示例"));
        let subscription = cx.observe(&app_state, |_, _, cx| cx.notify());

        Self {
            app_state,
            sample_input,
            sample_switch: true,
            _subscriptions: vec![subscription],
        }
    }

    /// 切换颜色模式。
    fn set_mode(&mut self, mode: ThemeMode, window: &mut Window, cx: &mut Context<Self>) {
        let mut appearance = self.app_state.read(cx).appearance().clone();
        if !appearance.apply_theme_mode(mode) {
            return;
        }
        apply_appearance(&self.app_state, appearance, Some(window), cx);
    }

    /// 切换主题预设。
    fn set_preset(&mut self, preset_id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let mut appearance = self.app_state.read(cx).appearance().clone();
        if !appearance.apply_preset(preset_id) {
            return;
        }
        apply_appearance(&self.app_state, appearance, Some(window), cx);
    }

    /// 开关左侧栏毛玻璃。
    fn set_vibrancy(&mut self, vibrancy: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mut appearance = self.app_state.read(cx).appearance().clone();
        if appearance.sidebar_vibrancy == vibrancy {
            return;
        }
        appearance.sidebar_vibrancy = vibrancy;
        apply_appearance(&self.app_state, appearance, Some(window), cx);
    }

    /// 顶部快捷切换条。
    fn render_quick_switches(
        &self,
        mode: ThemeMode,
        preset_id: &str,
        vibrancy: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected_mode = ThemeMode::ALL
            .iter()
            .position(|candidate| *candidate == mode)
            .unwrap_or(0);
        let mode_tabs = TabBar::new("theme-preview-mode-tabs")
            .pill()
            .small()
            .selected_index(selected_mode)
            .children(
                ThemeMode::ALL
                    .iter()
                    .map(|mode| Tab::new().label(mode.title())),
            )
            .on_click(cx.listener(|this, index: &usize, window, cx| {
                let mode = ThemeMode::ALL.get(*index).copied().unwrap_or_default();
                this.set_mode(mode, window, cx);
            }));

        let selected_preset = THEME_PRESETS
            .iter()
            .position(|preset| preset.id == preset_id)
            .unwrap_or(0);
        let preset_tabs = TabBar::new("theme-preview-preset-tabs")
            .pill()
            .small()
            .selected_index(selected_preset)
            .children(
                THEME_PRESETS
                    .iter()
                    .map(|preset| Tab::new().label(preset.title)),
            )
            .on_click(cx.listener(|this, index: &usize, window, cx| {
                let Some(preset) = THEME_PRESETS.get(*index) else {
                    return;
                };
                this.set_preset(preset.id, window, cx);
            }));

        let vibrancy_switch = {
            let view = cx.entity().downgrade();
            Switch::new("theme-preview-vibrancy")
                .checked(vibrancy)
                .tooltip("关闭后窗口退回不透明材质")
                .on_change(move |checked, window, cx| {
                    let checked = *checked;
                    let _ = view.update(cx, |view, cx| view.set_vibrancy(checked, window, cx));
                })
        };

        h_flex()
            .w_full()
            .flex_wrap()
            .items_center()
            .gap(px(20.))
            .child(labelled("颜色模式", mode_tabs.into_any_element(), cx))
            .child(labelled("主题预设", preset_tabs.into_any_element(), cx))
            .child(labelled("毛玻璃", vibrancy_switch.into_any_element(), cx))
            .into_any_element()
    }

    /// 语义色板总览。
    fn render_palette(&self, theme: &Theme) -> AnyElement {
        h_flex()
            .w_full()
            .flex_wrap()
            .gap(px(10.))
            .children(
                semantic_tokens()
                    .iter()
                    .map(|token| render_token_card(token, theme)),
            )
            .into_any_element()
    }

    /// 组件实时画廊。
    fn render_gallery(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let buttons = h_flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(
                Button::new("theme-preview-button-primary")
                    .primary()
                    .small()
                    .label("主要按钮"),
            )
            .child(
                Button::new("theme-preview-button-outline")
                    .outline()
                    .small()
                    .label("次要按钮"),
            )
            .child(
                Button::new("theme-preview-button-ghost")
                    .ghost()
                    .small()
                    .label("幽灵按钮"),
            )
            .child(
                Button::new("theme-preview-button-disabled")
                    .primary()
                    .small()
                    .label("禁用按钮")
                    .disabled(true),
            );

        let pills = h_flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(pill("强调胶囊", theme.primary, theme.primary_foreground))
            .child(pill("淡色胶囊", theme.accent, theme.primary))
            .child(pill("中性胶囊", theme.muted, theme.muted_foreground));

        let sample_switch = {
            let view = cx.entity().downgrade();
            Switch::new("theme-preview-sample-switch")
                .checked(self.sample_switch)
                .on_change(move |checked, _, cx| {
                    let checked = *checked;
                    let _ = view.update(cx, |view, cx| {
                        view.sample_switch = checked;
                        cx.notify();
                    });
                })
        };

        let rows = v_flex()
            .w_full()
            .gap(px(6.))
            .child(list_row("普通列表行", "idle", theme))
            .child(list_row("悬停态列表行", "hover", theme).bg(theme.list_hover))
            .child(
                list_row("选中态列表行", "active", theme)
                    .bg(theme.list_active)
                    .border_1()
                    .border_color(theme.primary),
            );

        v_flex()
            .w_full()
            .gap(px(16.))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(px(24.))
                    .child(labelled("按钮", buttons.into_any_element(), cx))
                    .child(labelled("胶囊标签", pills.into_any_element(), cx)),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(24.))
                    .child(labelled(
                        "输入框",
                        div()
                            .w(px(220.))
                            .child(Input::new(&self.sample_input).small())
                            .into_any_element(),
                        cx,
                    ))
                    .child(labelled("开关", sample_switch.into_any_element(), cx))
                    .child(labelled(
                        "进度条",
                        div()
                            .w(px(220.))
                            .child(
                                Progress::new("theme-preview-progress")
                                    .value(62.)
                                    .small()
                                    .color(theme.primary),
                            )
                            .into_any_element(),
                        cx,
                    )),
            )
            .child(labelled("列表行", rows.into_any_element(), cx))
            .into_any_element()
    }
}

/// 一段带标题的预览区。
fn labelled(label: &'static str, body: AnyElement, cx: &App) -> AnyElement {
    v_flex()
        .gap(px(6.))
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(body)
        .into_any_element()
}

/// 语义色卡片：色块 + 名称 + 实际色值 + 对比度状态。
fn render_token_card(token: &SemanticToken, theme: &Theme) -> AnyElement {
    // 半透明 Token（毛玻璃侧栏）先合成到主背景上，再算对比度。
    let surface = flatten((token.value)(theme), theme.background);
    let pair = flatten((token.pair)(theme), theme.background);
    let ratio = contrast_ratio(pair, surface);
    let (status, status_color) = match token.minimum {
        None => ("仅装饰", theme.muted_foreground),
        Some(minimum) if ratio >= minimum => ("对比度达标", theme.success),
        Some(_) => ("对比度偏低", theme.warning),
    };

    v_flex()
        .w(TOKEN_CARD_WIDTH)
        .gap(px(8.))
        .p(px(10.))
        .rounded(px(10.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .child(
            div()
                .w_full()
                .h(TOKEN_SWATCH_HEIGHT)
                .rounded(px(7.))
                .bg(surface)
                .border_1()
                .border_color(theme.border),
        )
        .child(div().text_xs().font_medium().child(token.title))
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(token.description),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.foreground)
                .child(color_to_hex(surface)),
        )
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(div().text_xs().text_color(status_color).child(status))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("{ratio:.1}:1")),
                ),
        )
        .into_any_element()
}

/// 画廊里的胶囊标签。
fn pill(label: &'static str, background: Hsla, foreground: Hsla) -> AnyElement {
    div()
        .px(px(10.))
        .py(px(2.))
        .rounded(px(999.))
        .bg(background)
        .text_color(foreground)
        .text_xs()
        .child(label)
        .into_any_element()
}

/// 画廊里的列表行（选中 / 悬停底色由调用方补）。
fn list_row(title: &'static str, meta: &'static str, theme: &Theme) -> Div {
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .px(px(10.))
        .py(px(7.))
        .rounded(px(7.))
        .child(div().text_sm().text_color(theme.foreground).child(title))
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(meta),
        )
}

impl Render for ThemePreviewView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let appearance = self.app_state.read(cx).appearance().clone();
        let preset_id = appearance.resolved_preset().id;
        let mode = appearance.mode;
        let vibrancy = appearance.sidebar_vibrancy;
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;

        v_flex()
            .id("theme-preview-view")
            .size_full()
            .min_h_0()
            .child(
                v_flex()
                    .w_full()
                    .flex_shrink_0()
                    .gap(px(3.))
                    .px(CONTENT_PADDING_X)
                    .pt(px(20.))
                    .pb(px(12.))
                    .child(
                        div()
                            .text_size(px(24.))
                            .font_semibold()
                            .child(ShellRoute::ThemePreview.title()),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .child("当前主题的实时验证台：切换后立即生效并写入配置"),
                    ),
            )
            .child(
                v_flex()
                    .id("theme-preview-content")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(CONTENT_PADDING_X)
                    .pb(px(28.))
                    .gap(px(16.))
                    .child(preview_section(
                        "快捷切换",
                        "与「设置 → 外观」完全同源，改这里等于改外观设置",
                        self.render_quick_switches(mode, preset_id, vibrancy, cx),
                        cx,
                    ))
                    .child(preview_section(
                        "语义色板",
                        "当前主题的 6 个核心 Token、实际色值与对比度状态",
                        self.render_palette(&theme),
                        cx,
                    ))
                    .child(preview_section(
                        "组件画廊",
                        "同一屏核对按钮、胶囊、输入框、开关、进度条与列表行",
                        self.render_gallery(&theme, cx),
                        cx,
                    )),
            )
    }
}

/// 预览区容器：标题 + 说明 + 浅色卡片。
fn preview_section(
    title: &'static str,
    description: &'static str,
    body: AnyElement,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();

    v_flex()
        .w_full()
        .gap(px(8.))
        .child(
            v_flex()
                .gap(px(2.))
                .child(div().text_sm().font_semibold().child(title))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(description),
                ),
        )
        .child(
            v_flex()
                .w_full()
                .gap(px(12.))
                .p(px(14.))
                .rounded(px(10.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.muted)
                .child(body),
        )
        .into_any_element()
}

/// 说明：逐项导入，避免 `use super::*` 把 gpui 的 `test` 属性宏带进来。
#[cfg(test)]
mod tests {
    use super::{semantic_tokens, MIN_BODY_CONTRAST, MIN_UI_CONTRAST};

    /// 本文件源码：用于源码守卫断言。
    const SOURCE: &str = include_str!("theme_preview_view.rs");

    /// 守卫只看测试模块之前的源码，否则断言会匹配到自身的字符串字面量。
    fn production_source() -> &'static str {
        SOURCE.split("#[cfg(test)]").next().unwrap_or(SOURCE)
    }

    #[test]
    fn palette_overview_covers_the_six_core_tokens() {
        let tokens = semantic_tokens();
        assert_eq!(tokens.len(), 6, "语义色板总览必须正好 6 个核心 Token");

        let mut titles = std::collections::BTreeSet::new();
        for token in tokens.iter() {
            assert!(
                titles.insert(token.title),
                "Token 标题重复：{}",
                token.title
            );
            assert!(!token.description.is_empty(), "每个 Token 都要有中文说明");
            assert!(
                token.minimum.is_none_or(|minimum| minimum > 1.0),
                "对比度阈值必须大于 1"
            );
        }
        const { assert!(MIN_UI_CONTRAST < MIN_BODY_CONTRAST) };
    }

    #[test]
    fn the_view_never_hardcodes_a_color() {
        let source = production_source();
        assert!(
            !source.contains("\"#"),
            "主题预览的视图层不能保有任何字面色值"
        );
        assert!(
            !source.contains("hsla("),
            "主题预览不能自己造颜色，必须读语义 Token"
        );
    }

    #[test]
    fn every_quick_switch_funnels_through_apply_appearance() {
        let source = production_source();
        assert_eq!(
            source.matches("apply_appearance(").count(),
            3,
            "颜色模式 / 预设 / 毛玻璃三个入口都必须收口到 apply_appearance"
        );
    }
}
