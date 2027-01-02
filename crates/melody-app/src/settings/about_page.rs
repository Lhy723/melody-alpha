//! 「关于」设置页。
//!
//! 居中展示应用标识、版本号（`CARGO_PKG_VERSION`）、构建目标架构、协议与仓库
//! 链接；下方是完整的自动更新交互闭环（Wave 4）：
//!
//! `检查更新 → 发现新版本 → 更新日志 Dialog → 下载进度条 → 立即重启更新`。
//!
//! 更新状态由全局 [`crate::services::UpdateController`] 持有（后台线程执行，
//! 前台轮询回推），本页只做呈现与触发，绝不阻塞渲染线程。

use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    clipboard::Clipboard,
    h_flex,
    progress::Progress,
    switch::Switch,
    v_flex, ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, WindowExt as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::{UpdateChannel, UpdateState};

use crate::app_state::AppState;
use crate::motion::{animated_fade, transition_id};
use crate::services::AppServices;
use crate::settings::{
    hint_line, setting_row, settings_card_bg, settings_card_shadow, settings_group,
    settings_segmented, SETTINGS_GROUP_RADIUS, SETTINGS_HINT_FONT_SIZE, SETTINGS_HINT_LINE_HEIGHT,
    SETTINGS_PAGE_GAP, SETTINGS_ROW_FONT_SIZE, SETTINGS_ROW_LINE_HEIGHT, SETTINGS_TITLE_FONT_SIZE,
    SETTINGS_TITLE_LINE_HEIGHT,
};
use crate::theme_bridge::WEIGHT_SEMIBOLD;

/// 项目仓库地址（与远端 `origin` 保持一致）。
pub const REPOSITORY_URL: &str = "https://github.com/Lhy723/melody-alpha";
/// 仓库展示名。
pub const REPOSITORY_LABEL: &str = "Lhy723/melody-alpha";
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
///
/// `backend` 必须由调用方传入**运行时**后端名（`UpdateController::backend_name()`）：
/// `MELODY_UPDATER=mock` 可以覆盖编译期默认后端，写死 feature 推断值会与关于页
/// 显示不一致。
pub fn diagnostics_summary(
    appearance: &melody_core::AppearanceSettings,
    dark: bool,
    backend: &str,
) -> String {
    let preset = appearance.resolved_preset();
    let font = melody_core::font_label(&appearance.font_family).unwrap_or(&appearance.font_family);
    let accent = melody_core::accent_name(&appearance.accent_hex).unwrap_or("自定义");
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
         侧栏毛玻璃：{vibrancy}\n\
         更新后端：{backend}",
        version = env!("CARGO_PKG_VERSION"),
        target = build_target(),
        os = std::env::consts::OS,
        kit = GPUI_KIT_VERSION,
        mode = appearance.mode.title(),
        mode_tone = mode_tone,
        preset = preset.title,
        accent = accent,
        accent_hex = appearance.accent_hex,
        background = appearance.background(dark),
        foreground = appearance.foreground(dark),
        font = font,
        vibrancy = vibrancy,
    )
}

/// 当前编译进来的默认更新后端名称（用于诊断信息与关于页展示）。
pub fn default_update_backend() -> &'static str {
    if cfg!(feature = "updater-velopack") {
        "velopack"
    } else {
        "mock-updater"
    }
}

/// 更新状态的稳定阶段键（**不含**进度数值与文案）。
///
/// 状态条的淡入 id 只用它做键：下载进度从 12% 跳到 13% 时 id 不变，因此
/// 每帧不会重播；而「检查中 → 已是最新 / 有新版本 / 失败」这类真正的阶段
/// 跃迁会换 id，状态条重新轻柔浮现。
fn update_stage_key(state: &UpdateState) -> &'static str {
    match state {
        UpdateState::Idle => "idle",
        UpdateState::Checking => "checking",
        UpdateState::UpToDate { .. } => "up-to-date",
        UpdateState::Available(_) => "available",
        UpdateState::Downloading { .. } => "downloading",
        UpdateState::ReadyToRestart(_) => "ready-to-restart",
        UpdateState::Error(_) => "error",
    }
}

/// 「关于」设置页。
pub struct AboutPage {
    app_state: Entity<AppState>,
    _subscriptions: Vec<Subscription>,
}

impl AboutPage {
    /// 构造关于页；更新能力来自全局 `AppServices`。
    pub fn new(app_state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = vec![cx.observe(&app_state, |_, _, cx| cx.notify())];

        if let Some(services) = AppServices::get(cx) {
            let controller = services.updater.clone();
            subscriptions.push(cx.observe(&controller, |_, _, cx| cx.notify()));
        }

        Self {
            app_state,
            _subscriptions: subscriptions,
        }
    }

    /// 取更新控制器实体。
    fn controller(&self, cx: &App) -> Option<Entity<crate::services::UpdateController>> {
        AppServices::get(cx).map(|services| services.updater.clone())
    }

    /// 更新状态快照。
    fn update_snapshot(&self, cx: &App) -> UpdateSnapshot {
        match self.controller(cx) {
            Some(controller) => {
                let controller = controller.read(cx);
                UpdateSnapshot {
                    backend: controller.backend_name(),
                    state: controller.state().clone(),
                    release: controller.release().cloned(),
                    notice: controller.notice().cloned(),
                    channel: controller.channel(),
                }
            }
            None => UpdateSnapshot {
                backend: default_update_backend(),
                state: UpdateState::initial(),
                release: None,
                notice: None,
                channel: self.app_state.read(cx).update_channel(),
            },
        }
    }

    /// 检查更新。
    fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        if let Some(controller) = self.controller(cx) {
            controller.update(cx, |controller, cx| controller.check(cx));
        }
    }

    /// 下载更新包。
    fn download(&mut self, cx: &mut Context<Self>) {
        if let Some(controller) = self.controller(cx) {
            controller.update(cx, |controller, cx| controller.download(cx));
        }
    }

    /// 重启安装。
    fn restart(&mut self, cx: &mut Context<Self>) {
        if let Some(controller) = self.controller(cx) {
            controller.update(cx, |controller, cx| controller.restart_to_install(cx));
        }
    }

    /// 更新日志弹窗（`gpui-component` Dialog）。
    fn show_update_notes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(release) = self.update_snapshot(cx).release else {
            return;
        };
        let lines = release.note_lines();
        let version = release.version.clone();
        let published = release
            .published_at
            .clone()
            .unwrap_or_else(|| "未知日期".to_string());
        let size = release.size_label();

        window.open_dialog(cx, move |dialog, _, cx| {
            let muted = cx.theme().muted_foreground;

            dialog
                .title(format!("更新日志 · v{version}"))
                .w(px(520.))
                .child(
                    v_flex()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                .text_color(muted)
                                .child(format!("发布：{published} · 安装包体积：{size}")),
                        )
                        .child(v_flex().gap(px(6.)).children(lines.iter().map(|line| {
                            div()
                                .text_size(px(SETTINGS_ROW_FONT_SIZE))
                                .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                                .child(line.clone())
                        }))),
                )
        });
    }

    /// 应用品牌图标（新版 α 丝带回路矢量 logo）。
    fn render_icon(&self, _cx: &App) -> AnyElement {
        div()
            .size(px(56.))
            .flex_shrink_0()
            .rounded(px(14.))
            .overflow_hidden()
            .shadow(vec![
                gpui_kit::component::box_shadow(0., 6., 16., 0., black().opacity(0.18)),
                gpui_kit::component::box_shadow(0., 1., 3., 0., black().opacity(0.12)),
            ])
            .child(img("icons/brand/melody-alpha-logo.svg").size_full())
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

    /// 切换启动时自动检查更新。
    fn set_auto_check(&mut self, auto_check: bool, cx: &mut Context<Self>) {
        self.app_state
            .update(cx, |state, cx| state.set_auto_check_updates(auto_check, cx));
    }

    /// 切换更新通道并同步复位更新控制器。
    fn set_channel(&mut self, channel: UpdateChannel, cx: &mut Context<Self>) {
        self.app_state
            .update(cx, |state, cx| state.set_update_channel(channel, cx));
        if let Some(controller) = self.controller(cx) {
            controller.update(cx, |controller, cx| controller.set_channel(channel, cx));
        }
    }

    /// 更新通道选择（中性分段控制器）。
    fn render_channel_tabs(&self, channel: UpdateChannel, cx: &mut Context<Self>) -> AnyElement {
        let selected = UpdateChannel::ALL
            .iter()
            .position(|candidate| *candidate == channel)
            .unwrap_or(0);
        let options = UpdateChannel::ALL
            .iter()
            .map(|channel| SharedString::from(channel.title()))
            .collect();
        let page = cx.entity().downgrade();

        settings_segmented(
            "about-update-channel",
            options,
            selected,
            move |index, _, cx| {
                let channel = UpdateChannel::ALL.get(index).copied().unwrap_or_default();
                let _ = page.update(cx, |this, cx| this.set_channel(channel, cx));
            },
            cx,
        )
    }

    /// 更新操作行：检查 / 下载 / 重启 / 更新日志。
    fn render_update_actions(
        &self,
        snapshot: &UpdateSnapshot,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = &snapshot.state;
        let busy = state.is_busy();
        let can_download = matches!(state, UpdateState::Available(_));
        let can_restart = matches!(state, UpdateState::ReadyToRestart(_));
        let has_release = snapshot.release.is_some();
        let page = cx.entity().downgrade();

        let check_button = {
            let page = page.clone();
            Button::new("about-check-updates")
                .primary()
                .small()
                .label(if matches!(state, UpdateState::Idle) {
                    "检查更新"
                } else {
                    "重新检查"
                })
                .icon(Icon::new(IconName::RefreshCw).size_4())
                .loading(state.is_checking())
                .disabled(busy)
                .on_click(move |_, _, cx| {
                    let _ = page.update(cx, |page, cx| page.check_for_updates(cx));
                })
        };

        let download_button = {
            let page = page.clone();
            Button::new("about-download-update")
                .outline()
                .small()
                .label("下载更新")
                .icon(Icon::new(IconName::ArrowDown).size_4())
                .disabled(!can_download || busy)
                .on_click(move |_, _, cx| {
                    let _ = page.update(cx, |page, cx| page.download(cx));
                })
        };

        let restart_button = {
            let page = page.clone();
            Button::new("about-restart-update")
                .primary()
                .small()
                .label("立即重启更新")
                .icon(Icon::new(IconName::RotateCw).size_4())
                .disabled(!can_restart)
                .on_click(move |_, _, cx| {
                    let _ = page.update(cx, |page, cx| page.restart(cx));
                })
        };

        let notes_button = {
            let page = page.clone();
            Button::new("about-update-notes")
                .ghost()
                .small()
                .label("查看更新日志")
                .icon(Icon::new(IconName::FileText).size_4())
                .disabled(!has_release)
                .on_click(move |_, window, cx| {
                    let _ = page.update(cx, |page, cx| page.show_update_notes(window, cx));
                })
        };

        h_flex()
            .items_center()
            .gap(px(6.))
            .flex_wrap()
            .child(check_button)
            .when(
                can_download || matches!(state, UpdateState::Downloading { .. }),
                |this| this.child(download_button),
            )
            .when(can_restart, |this| this.child(restart_button))
            .when(has_release, |this| this.child(notes_button))
            .into_any_element()
    }

    /// 状态行 + 下载进度条。
    ///
    /// 整条状态以 [`animated_fade`] 浮现：检查更新、发现新版本、下载完成、
    /// 失败等阶段跃迁都有一次 100ms 的轻量反馈，不推动周围布局。
    fn render_update_status(
        &self,
        snapshot: &UpdateSnapshot,
        motion_enabled: bool,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let success = theme.success;
        let warning = theme.warning;
        let danger = theme.danger;

        let color = match snapshot.state {
            UpdateState::Error(_) => danger,
            UpdateState::Available(_) | UpdateState::ReadyToRestart(_) => warning,
            UpdateState::UpToDate { .. } => success,
            _ => muted,
        };

        let stage = update_stage_key(&snapshot.state);
        let state_message = snapshot.state.message();
        // `UpdateController::notice` 有时会复用 `state.message()`，去重避免显示两遍相同文案。
        let extra_notice = snapshot
            .notice
            .clone()
            .filter(|notice| notice.as_ref() != state_message);
        let status = v_flex()
            .w_full()
            .items_start()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                    .text_color(color)
                    .child(state_message),
            )
            .when_some(snapshot.state.progress(), |this, progress| {
                this.child(
                    div()
                        .w_full()
                        .max_w(px(360.))
                        .child(Progress::new("about-update-progress").value(progress * 100.)),
                )
            })
            .when_some(extra_notice, |this, notice| {
                this.child(hint_line(notice, muted))
            });

        animated_fade(
            transition_id("about-update-status", stage, 0),
            motion_enabled,
            status,
        )
    }
}

/// 更新状态快照（渲染期一次性取好，避免长借用）。
#[derive(Debug, Clone)]
struct UpdateSnapshot {
    backend: &'static str,
    state: UpdateState,
    release: Option<melody_core::ReleaseInfo>,
    notice: Option<SharedString>,
    channel: UpdateChannel,
}

impl Render for AboutPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let appearance = self.app_state.read(cx).appearance().clone();
        let dark = crate::theme_bridge::resolve_component_mode(appearance.mode, cx).is_dark();
        let theme_note = format!("主题预设：{}", appearance.resolved_preset().title);

        let snapshot = self.update_snapshot(cx);
        let backend = snapshot.backend;
        // 诊断信息必须写运行时后端（`MELODY_UPDATER=mock` 可覆盖编译期默认值）。
        let diagnostics = diagnostics_summary(&appearance, dark, backend);
        let auto_check = self.app_state.read(cx).auto_check_updates();
        let channel_tabs = self.render_channel_tabs(snapshot.channel, cx);
        let auto_check_switch = {
            let page = cx.entity().downgrade();
            Switch::new("about-auto-check-updates")
                .checked(auto_check)
                .tooltip("启动后在后台检查一次更新，失败不打扰使用")
                .on_change(move |checked, _, cx| {
                    let checked = *checked;
                    let _ = page.update(cx, |page, cx| page.set_auto_check(checked, cx));
                })
        };
        let release_version = snapshot
            .release
            .as_ref()
            .map(|release| release.version.clone())
            .unwrap_or_else(|| "—".to_string());

        let icon = self.render_icon(cx);
        let repository = self.render_repository_link(cx);
        let update_actions = self.render_update_actions(&snapshot, cx);
        let motion_enabled = crate::motion::motion_enabled(cx);
        let update_status = self.render_update_status(&snapshot, motion_enabled, cx);
        let theme = cx.theme();
        let muted = theme.muted_foreground;

        let is_dark = theme.mode.is_dark();
        let card_bg = settings_card_bg(cx);
        let card_border = theme.border.alpha(if is_dark { 0.55 } else { 0.62 });
        let hero_card = v_flex()
            .w_full()
            .rounded(SETTINGS_GROUP_RADIUS)
            .bg(card_bg)
            .border_1()
            .border_color(card_border)
            .shadow(settings_card_shadow(is_dark))
            .p(px(16.))
            .gap(px(14.))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(14.))
                    .child(icon)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(SETTINGS_TITLE_FONT_SIZE))
                                    .line_height(px(SETTINGS_TITLE_LINE_HEIGHT))
                                    .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                                    .child(APP_NAME),
                            )
                            .child(
                                div()
                                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                    .text_color(muted)
                                    .child(format!(
                                        "{APP_TAGLINE} · v{}",
                                        env!("CARGO_PKG_VERSION")
                                    )),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(update_actions)
                    .child(update_status),
            );

        v_flex()
            .id("about-page")
            .w_full()
            .gap(SETTINGS_PAGE_GAP)
            .child(hero_card)
            .child(settings_group(
                "自动更新",
                Some("发现新版本后可查看更新日志、下载并在重启后完成安装"),
                vec![
                    setting_row(
                        "启动时自动检查更新",
                        "启动后在后台检查一次更新，失败不打扰使用",
                        auto_check_switch.into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "更新通道",
                        "稳定版更保守，测试版更早拿到新功能",
                        channel_tabs,
                        cx,
                    ),
                    setting_row(
                        "更新后端",
                        "由 Cargo feature 决定：mock-updater 仅用于离线演示",
                        div()
                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                            .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                            .child(backend)
                            .into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "最新可用版本",
                        "检查更新后显示",
                        div()
                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                            .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                            .child(release_version)
                            .into_any_element(),
                        cx,
                    ),
                ],
                cx,
            ))
            .child(settings_group(
                "应用信息",
                Some("用于反馈问题与排错的环境信息"),
                vec![
                    setting_row(
                        "版本",
                        "读取 Cargo 包版本号",
                        div()
                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                            .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                            .child(env!("CARGO_PKG_VERSION"))
                            .into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "构建目标",
                        "编译该二进制时的目标架构三元组",
                        div()
                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                            .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                            .child(build_target())
                            .into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "GPUI Kit",
                        "界面组件库版本",
                        div()
                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                            .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                            .child(GPUI_KIT_VERSION)
                            .into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "开源协议",
                        "本项目以该协议开源发布",
                        div()
                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                            .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                            .child(LICENSE)
                            .into_any_element(),
                        cx,
                    ),
                    setting_row("仓库", "点击用系统默认浏览器打开项目主页", repository, cx),
                    setting_row(
                        "当前主题",
                        "摘要会随复制诊断信息一起写入剪贴板",
                        div()
                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                            .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                            .child(theme_note)
                            .into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "诊断信息",
                        "包含版本、系统、GPUI Kit 版本、主题配置与更新后端",
                        Clipboard::new("about-copy-diagnostics")
                            .label("复制诊断信息")
                            .value(diagnostics)
                            .small()
                            .tooltip("复制版本、系统、GPUI Kit 版本、主题配置与更新后端")
                            .into_any_element(),
                        cx,
                    ),
                ],
                cx,
            ))
    }
}

/// 说明：逐个导入，避免把 gpui 的 `test` 属性宏带进测试模块。
#[cfg(test)]
mod tests {
    use super::{
        build_target, default_update_backend, diagnostics_summary, target_os, target_vendor,
        update_stage_key, REPOSITORY_URL,
    };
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
        let summary = diagnostics_summary(&appearance, false, "mock-updater");

        assert!(summary.contains(env!("CARGO_PKG_VERSION")));
        assert!(summary.contains(&build_target()));
        assert!(summary.contains("GPUI Kit"));
        assert!(summary.contains(appearance.background(false)));
        assert!(summary.contains(appearance.foreground(false)));
        assert!(summary.contains("默认简约"));
        assert!(summary.contains("78%"), "默认侧栏透明度应写进摘要");
        assert!(summary.contains("浅色"));
        assert!(summary.contains("更新后端：mock-updater"));

        let dark = diagnostics_summary(&appearance, true, "velopack");
        assert!(dark.contains("深色"));
        assert!(dark.contains("更新后端：velopack"));
        // 未自定义时摘要里的前/背景色必须跟着明暗预设走，不能继续写浅色值。
        assert!(dark.contains(appearance.background(true)));
        assert!(dark.contains(appearance.foreground(true)));
        assert!(!dark.contains(appearance.background(false)));
    }

    #[test]
    fn diagnostics_uses_runtime_backend_instead_of_compile_time_feature() {
        // `MELODY_UPDATER=mock` 覆盖时，诊断信息必须跟着运行时后端走，
        // 不能写死 feature 推断值。
        let appearance = AppearanceSettings::default();
        let summary = diagnostics_summary(&appearance, false, "mock-updater");

        assert!(summary.contains("更新后端：mock-updater"));
        if cfg!(feature = "updater-velopack") {
            assert_ne!(
                default_update_backend(),
                "mock-updater",
                "该用例的前提是 feature 后端与运行时后端不同"
            );
        }
    }

    #[test]
    fn repository_url_is_https() {
        assert!(REPOSITORY_URL.starts_with("https://"));
    }

    #[test]
    fn update_stage_key_ignores_progress_and_messages() {
        use melody_core::UpdateState;

        assert_eq!(update_stage_key(&UpdateState::Idle), "idle");
        assert_eq!(update_stage_key(&UpdateState::Checking), "checking");

        // 同一阶段内的数值/文案变化不得换 key，否则下载进度每帧都会重播淡入。
        assert_eq!(
            update_stage_key(&UpdateState::Downloading { progress: 0.12 }),
            update_stage_key(&UpdateState::Downloading { progress: 0.87 }),
        );
        assert_eq!(
            update_stage_key(&UpdateState::Error("网络错误".to_string())),
            update_stage_key(&UpdateState::Error("签名失败".to_string())),
        );
        assert_eq!(
            update_stage_key(&UpdateState::UpToDate {
                message: "已是最新".to_string()
            }),
            update_stage_key(&UpdateState::UpToDate {
                message: UpdateState::initial().message()
            }),
        );

        // 真正的阶段跃迁必须换 key，让状态条重新淡入一次。
        assert_ne!(
            update_stage_key(&UpdateState::Checking),
            update_stage_key(&UpdateState::initial()),
        );
        assert_ne!(
            update_stage_key(&UpdateState::Downloading { progress: 1.0 }),
            update_stage_key(&UpdateState::Error("下载失败".to_string())),
        );
    }

    #[test]
    fn default_backend_matches_enabled_feature() {
        let backend = default_update_backend();
        if cfg!(feature = "updater-velopack") {
            assert_eq!(backend, "velopack");
        } else {
            assert_eq!(backend, "mock-updater");
        }
    }
}
