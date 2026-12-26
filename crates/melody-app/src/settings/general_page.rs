//! 「常规」设置页：托盘驻留与更新通道。
//!
//! 四项都直接写回 [`AppState`]（防抖落盘）：
//!
//! - **显示系统托盘图标**：写 `config.tray.enabled` 并立即同步 `gpui-tray` 的显隐；
//! - **关闭主窗口时最小化到系统托盘**：写 `config.tray.close_to_tray`，
//!   由 `tray::install_close_to_tray` 的 `on_window_should_close` 拦截生效；
//! - **启动时自动检查更新**：写 `config.updater.auto_check`；
//! - **更新通道**：写 `config.updater.channel`，并同步通知 `UpdateController` 复位状态机。

use gpui_kit::component::{
    switch::Switch,
    tab::{Tab, TabBar},
    v_flex, ActiveTheme as _, Sizable as _,
};
use gpui_kit::*;
use melody_core::UpdateChannel;

use crate::app_state::AppState;
use crate::services::AppServices;
use crate::settings::{
    setting_row, settings_group, SETTINGS_HINT_FONT_SIZE, SETTINGS_HINT_LINE_HEIGHT,
};
use crate::tray;

/// 「常规」设置页。
pub struct GeneralPage {
    app_state: Entity<AppState>,
    _app_state_observation: Subscription,
}

impl GeneralPage {
    /// 构造页面并订阅配置变化。
    pub fn new(app_state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let app_state_observation = cx.observe(&app_state, |_, _, cx| cx.notify());
        Self {
            app_state,
            _app_state_observation: app_state_observation,
        }
    }

    /// 「显示系统托盘图标」。
    fn set_tray_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.app_state
            .update(cx, |state, cx| state.set_tray_enabled(enabled, cx));
        tray::set_tray_visible(enabled, cx);
    }

    /// 「关闭主窗口时最小化到系统托盘」。
    fn set_close_to_tray(&mut self, close_to_tray: bool, cx: &mut Context<Self>) {
        self.app_state
            .update(cx, |state, cx| state.set_close_to_tray(close_to_tray, cx));
    }

    /// 「启动时自动检查更新」。
    fn set_auto_check(&mut self, auto_check: bool, cx: &mut Context<Self>) {
        self.app_state
            .update(cx, |state, cx| state.set_auto_check_updates(auto_check, cx));
    }

    /// 更新通道。
    fn set_channel(&mut self, channel: UpdateChannel, cx: &mut Context<Self>) {
        self.app_state
            .update(cx, |state, cx| state.set_update_channel(channel, cx));

        let updater = AppServices::get(cx).map(|services| services.updater.clone());
        if let Some(updater) = updater {
            updater.update(cx, |controller, cx| controller.set_channel(channel, cx));
        }
    }

    /// 通道选择胶囊。
    fn render_channel_tabs(&self, channel: UpdateChannel, cx: &mut Context<Self>) -> AnyElement {
        let selected = UpdateChannel::ALL
            .iter()
            .position(|candidate| *candidate == channel)
            .unwrap_or(0);

        TabBar::new("general-update-channel")
            .pill()
            .small()
            .selected_index(selected)
            .children(
                UpdateChannel::ALL
                    .iter()
                    .map(|channel| Tab::new().label(channel.title())),
            )
            .on_click(cx.listener(|this, index: &usize, _, cx| {
                let channel = UpdateChannel::ALL.get(*index).copied().unwrap_or_default();
                this.set_channel(channel, cx);
            }))
            .into_any_element()
    }
}

impl Render for GeneralPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (tray_enabled, close_to_tray, auto_check, channel) = {
            let state = self.app_state.read(cx);
            (
                state.tray_enabled(),
                state.close_to_tray(),
                state.auto_check_updates(),
                state.update_channel(),
            )
        };

        let muted = cx.theme().muted_foreground;
        let channel_tabs = self.render_channel_tabs(channel, cx);

        let tray_switch = {
            let page = cx.entity().downgrade();
            Switch::new("general-tray-enabled")
                .checked(tray_enabled)
                .tooltip("关闭后菜单栏不再显示托盘图标，主窗口关闭即退出应用")
                .on_change(move |checked, _, cx| {
                    let checked = *checked;
                    let _ = page.update(cx, |page, cx| page.set_tray_enabled(checked, cx));
                })
        };

        let close_to_tray_switch = {
            let page = cx.entity().downgrade();
            Switch::new("general-close-to-tray")
                .checked(close_to_tray)
                .tooltip("关闭后点击窗口红色按钮会直接退出应用")
                .on_change(move |checked, _, cx| {
                    let checked = *checked;
                    let _ = page.update(cx, |page, cx| page.set_close_to_tray(checked, cx));
                })
        };

        let auto_check_switch = {
            let page = cx.entity().downgrade();
            Switch::new("general-auto-check-updates")
                .checked(auto_check)
                .tooltip("启动后在后台检查一次更新，失败不打扰使用")
                .on_change(move |checked, _, cx| {
                    let checked = *checked;
                    let _ = page.update(cx, |page, cx| page.set_auto_check(checked, cx));
                })
        };

        v_flex()
            .id("general-page")
            .w_full()
            .gap(px(16.))
            .child(settings_group(
                "启动与驻留",
                Some("托盘驻留、关闭行为与更新检查时机"),
                vec![
                    setting_row(
                        "显示系统托盘图标",
                        "在 macOS 菜单栏常驻一个模板托盘图标",
                        tray_switch.into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "关闭主窗口时最小化到系统托盘",
                        "关闭窗口只隐藏界面，应用继续在菜单栏驻留；从托盘菜单可彻底退出",
                        close_to_tray_switch.into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "启动时自动检查更新",
                        "启动后在后台检查一次更新，状态可在「关于」页查看",
                        auto_check_switch.into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "更新通道",
                        "稳定版更保守，测试版更早拿到新功能",
                        channel_tabs,
                        cx,
                    ),
                ],
                cx,
            ))
            .child(
                v_flex()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(SETTINGS_HINT_FONT_SIZE))
                            .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                            .text_color(muted)
                            .child("托盘菜单提供：显示/隐藏主窗口、快速打开设置、发送测试通知、检查更新、退出。"),
                    )
                    .child(
                        div()
                            .text_size(px(SETTINGS_HINT_FONT_SIZE))
                            .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                            .text_color(muted)
                            .child("提示：⌘Q 会直接退出应用；红点关闭按钮是否退出取决于上面的「关闭窗口时最小化到托盘」。"),
                    ),
            )
    }
}
