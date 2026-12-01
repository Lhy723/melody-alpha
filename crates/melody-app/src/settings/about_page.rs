//! 「关于」设置页。
//!
//! 居中展示应用标识、版本号（`CARGO_PKG_VERSION`）、构建目标架构、协议与仓库
//! 链接；下方是「检查更新」按钮与状态文案（Wave 3 只绑定
//! [`melody_core::UpdaterService`] 的占位实现，Wave 4 换成真实更新流），
//! 以及一键复制诊断信息的剪贴板按钮。

use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    clipboard::Clipboard,
    h_flex, v_flex, ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _,
    StyledExt as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::{
    accent_name, font_label, AppearanceSettings, PlaceholderUpdater, UpdaterService,
};

use crate::app_state::AppState;
use crate::settings::{setting_row, settings_group};

/// 项目仓库地址（仓库尚未配置远端时的公开地址）。
pub const REPOSITORY_URL: &str = "https://github.com/melody-alpha/melody-alpha";
/// 仓库展示名。
pub const REPOSITORY_LABEL: &str = "melody-alpha/melody-alpha";
/// 与 `Cargo.toml` 中 `gpui-kit` 版本保持一致的展示用版本号。
pub const GPUI_KIT_VERSION: &str = "0.11";
/// 开源协议。
pub const LICENSE: &str = "MIT";
/// 应用展示名。
pub const APP_NAME: &str = "Melody Alpha";
/// 应用一句话说明。
pub const APP_TAGLINE: &str = "本地优先的桌面工作空间";

/// 构建目标三元组，例如 `aarch64-apple-darwin`。
pub fn build_target() -> String {
    format!(
        "{}-{}-{}",
        std::env::consts::ARCH,
        target_vendor(),
        target_os()
    )
}

/// 三元组里的系统片段：macOS 的标准写法是 `darwin`。
fn target_os() -> &'static str {
    if cfg!(target_os = "macos") {
        "darwin"
    } else {
        std::env::consts::OS
    }
}

/// 三元组里的厂商片段。
fn target_vendor() -> &'static str {
    if cfg!(target_vendor = "apple") {
        "apple"
    } else if cfg!(target_vendor = "pc") {
        "pc"
    } else {
        "unknown"
    }
}

/// 「复制诊断信息」写进剪贴板的内容。
pub fn diagnostics_summary(appearance: &AppearanceSettings, dark: bool) -> String {
    let preset = appearance.resolved_preset();
    let font = font_label(&appearance.font_family).unwrap_or(&appearance.font_family);
    let accent = accent_name(&appearance.accent_hex).unwrap_or("自定义");
    let mode_tone = if dark { "深色" } else { "浅色" };
    let vibrancy = if appearance.sidebar_vibrancy {
        format!(
            "开启（{}%）",
            (appearance.sidebar_opacity.clamp(0., 1.) * 100.).round() as i32
        )
    } else {
        "关闭".to_string()
    };

    format!(
        "{APP_NAME} {version}\n\
         构建目标：{target}\n\
         操作系统：{os}\n\
         GPUI Kit：{kit}\n\
         颜色模式：{mode}（当前{mode_tone}）\n\
         主题预设：{preset}\n\
         强调色：{accent} {accent_hex}\n\
         背景色：{background}\n\
         前景色：{foreground}\n\
         字体：{font}\n\
         侧栏毛玻璃：{vibrancy}",
        version = env!("CARGO_PKG_VERSION"),
        target = build_target(),
        os = std::env::consts::OS,
        kit = GPUI_KIT_VERSION,
        mode = appearance.mode.title(),
        mode_tone = mode_tone,
        preset = preset.title,
        accent = accent,
        accent_hex = appearance.accent_hex,
        background = appearance.background_hex,
        foreground = appearance.foreground_hex,
        font = font,
        vibrancy = vibrancy,
    )
}

/// 关于页。
pub struct AboutPage {
    app_state: Entity<AppState>,
    updater: Box<dyn UpdaterService>,
    notice: Option<SharedString>,
    _app_state_observation: Subscription,
}

impl AboutPage {
    /// 构造关于页；Wave 3 使用占位更新服务。
    pub fn new(app_state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let app_state_observation = cx.observe(&app_state, |_, _, cx| cx.notify());

        Self {
            app_state,
            updater: Box::new(PlaceholderUpdater::new()),
            notice: None,
            _app_state_observation: app_state_observation,
        }
    }

    /// 「检查更新」：Wave 3 只跑占位状态机，永远回报「当前已是最新版本」。
    fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        let state = self.updater.check_for_updates();
        tracing::debug!(?state, "占位更新检查完成");
        self.notice = None;
        cx.notify();
    }

    /// 应用图标块（暂无 .icns 资源，用主题色 + 图标合成）。
    fn render_icon(&self, cx: &App) -> AnyElement {
        let theme = cx.theme();

        div()
            .size(px(64.))
            .rounded(px(16.))
            .bg(theme.primary)
            .flex()
            .items_center()
            .justify_center()
            .child(
                Icon::new(gpui_kit::assets::IconName::Music4)
                    .size_8()
                    .text_color(theme.primary_foreground),
            )
            .into_any_element()
    }

    /// 仓库链接按钮：点击用系统默认浏览器打开。
    fn render_repository_link(&self, cx: &App) -> AnyElement {
        let theme = cx.theme();

        Button::new("about-repository")
            .ghost()
            .small()
            .label(REPOSITORY_LABEL)
            .icon(Icon::new(IconName::ExternalLink).size_4())
            .tooltip(REPOSITORY_URL)
            .text_color(theme.primary)
            .on_click(|_, _, cx| cx.open_url(REPOSITORY_URL))
            .into_any_element()
    }

    /// 操作行：检查更新 + 复制诊断信息。
    fn render_actions(&self, diagnostics: String, cx: &mut Context<Self>) -> AnyElement {
        let page = cx.entity().downgrade();
        let status = self.updater.state().message();
        let checking = self.updater.state().is_checking();
        let muted = cx.theme().muted_foreground;

        let check_button = Button::new("about-check-updates")
            .primary()
            .small()
            .label("检查更新")
            .icon(Icon::new(IconName::RefreshCw).size_4())
            .loading(checking)
            .disabled(checking)
            .on_click(move |_, _, cx| {
                let _ = page.update(cx, |page, cx| page.check_for_updates(cx));
            });

        v_flex()
            .items_center()
            .gap(px(8.))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(6.))
                    .child(check_button)
                    .child(
                        Clipboard::new("about-copy-diagnostics")
                            .label("复制诊断信息")
                            .value(diagnostics)
                            .small()
                            .tooltip("复制版本、系统、GPUI Kit 版本与当前主题配置"),
                    ),
            )
            .child(div().text_xs().text_color(muted).child(status))
            .when_some(self.notice.clone(), |this, notice| {
                this.child(div().text_xs().text_color(muted).child(notice))
            })
            .into_any_element()
    }
}

impl Render for AboutPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let appearance = self.app_state.read(cx).appearance().clone();
        let dark = crate::theme_bridge::resolve_component_mode(appearance.mode, cx).is_dark();
        let diagnostics = diagnostics_summary(&appearance, dark);
        let theme_note = format!("主题预设：{}", appearance.resolved_preset().title);

        let icon = self.render_icon(cx);
        let repository = self.render_repository_link(cx);
        let actions = self.render_actions(diagnostics, cx);
        let theme = cx.theme();
        let muted = theme.muted_foreground;

        v_flex()
            .id("about-page")
            .w_full()
            .items_center()
            .gap(px(18.))
            .child(
                v_flex()
                    .items_center()
                    .gap(px(8.))
                    .pt(px(8.))
                    .child(icon)
                    .child(div().text_size(px(22.)).font_semibold().child(APP_NAME))
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(format!("{APP_TAGLINE} · v{}", env!("CARGO_PKG_VERSION"))),
                    )
                    .child(actions),
            )
            .child(div().w_full().max_w(px(520.)).child(settings_group(
                "应用信息",
                Some("用于反馈问题与排错的环境信息"),
                vec![
                        setting_row(
                            "版本",
                            "读取 Cargo 包版本号",
                            div().text_sm().child(env!("CARGO_PKG_VERSION")).into_any_element(),
                            cx,
                        ),
                        setting_row(
                            "构建目标",
                            "编译该二进制时的目标架构三元组",
                            div().text_sm().child(build_target()).into_any_element(),
                            cx,
                        ),
                        setting_row(
                            "GPUI Kit",
                            "界面组件库版本",
                            div().text_sm().child(GPUI_KIT_VERSION).into_any_element(),
                            cx,
                        ),
                        setting_row(
                            "开源协议",
                            "本项目以该协议开源发布",
                            div().text_sm().child(LICENSE).into_any_element(),
                            cx,
                        ),
                        setting_row(
                            "仓库",
                            "点击用系统默认浏览器打开项目主页",
                            repository,
                            cx,
                        ),
                        setting_row(
                            "当前主题",
                            "摘要会随复制诊断信息一起写入剪贴板",
                            div().text_sm().child(theme_note).into_any_element(),
                            cx,
                        ),
                    ],
                cx,
            )))
            .child(
                div()
                    .max_w(px(520.))
                    .text_xs()
                    .text_color(muted)
                    .child("更新通道将在 Wave 4 接入真实 / Mock 更新流，当前为占位状态。"),
            )
    }
}

/// 说明：逐个导入，避免把 gpui 的 `test` 属性宏带进测试模块。
#[cfg(test)]
mod tests {
    use super::{build_target, diagnostics_summary, target_os, target_vendor, REPOSITORY_URL};
    use melody_core::AppearanceSettings;

    #[test]
    fn build_target_uses_standard_triple() {
        let target = build_target();
        assert_eq!(
            target,
            format!(
                "{}-{}-{}",
                std::env::consts::ARCH,
                target_vendor(),
                target_os()
            )
        );
        assert!(target.contains('-'), "三元组必须由三段组成：{target}");
        if cfg!(target_os = "macos") {
            assert!(
                target.ends_with("darwin"),
                "macOS 必须写成 darwin：{target}"
            );
            assert!(!target.contains("macos"), "不应出现 macos：{target}");
        }
    }

    #[test]
    fn diagnostics_summary_contains_version_and_theme_fields() {
        let appearance = AppearanceSettings::default();
        let summary = diagnostics_summary(&appearance, false);

        assert!(summary.contains(env!("CARGO_PKG_VERSION")));
        assert!(summary.contains(&build_target()));
        assert!(summary.contains("GPUI Kit"));
        assert!(summary.contains(appearance.background_hex.as_str()));
        assert!(summary.contains(appearance.foreground_hex.as_str()));
        assert!(summary.contains("默认简约"));
        assert!(summary.contains("78%"), "默认侧栏透明度应写进摘要");
        assert!(summary.contains("浅色"));

        let dark = diagnostics_summary(&appearance, true);
        assert!(dark.contains("深色"));
    }

    #[test]
    fn repository_url_is_https() {
        assert!(REPOSITORY_URL.starts_with("https://"));
    }
}
