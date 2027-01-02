//! 「常规」设置页：窗口行为与驻留偏好。
//!
//! 对齐 Kettu「通用」页职责：
//!
//! - **窗口置顶**：写 `appearance.always_on_top` 并与顶栏图钉按钮同步（持久化）；
//! - **关闭主窗口时最小化到系统托盘**：写 `config.tray.close_to_tray`，
//!   由 `tray::install_close_to_tray` 的 `on_window_should_close` 拦截生效。
//!
//! 系统托盘图标显隐位于「设置 → 外观」（对齐 Kettu「菜单栏图标」），
//! 自动检查更新与更新通道统一收口在「设置 → 关于 → 自动更新」。

use gpui_kit::component::{switch::Switch, v_flex, ActiveTheme as _};
use gpui_kit::*;

use crate::app_state::AppState;
use crate::settings::{
    setting_row, settings_group, SETTINGS_HINT_FONT_SIZE, SETTINGS_HINT_LINE_HEIGHT,
    SETTINGS_PAGE_GAP,
};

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

    /// 「窗口置顶」（与工作台顶栏图钉按钮共用 `appearance.always_on_top`）。
    fn set_always_on_top(&mut self, always_on_top: bool, cx: &mut Context<Self>) {
        let mut appearance = self.app_state.read(cx).appearance().clone();
        appearance.always_on_top = always_on_top;
        self.app_state
            .update(cx, |state, cx| state.set_appearance(appearance, cx));
    }

    /// 「关闭主窗口时最小化到系统托盘」。
    fn set_close_to_tray(&mut self, close_to_tray: bool, cx: &mut Context<Self>) {
        self.app_state
            .update(cx, |state, cx| state.set_close_to_tray(close_to_tray, cx));
    }
}

impl Render for GeneralPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (always_on_top, close_to_tray) = {
            let state = self.app_state.read(cx);
            (state.appearance().always_on_top, state.close_to_tray())
        };

        let muted = cx.theme().muted_foreground;

        let always_on_top_switch = {
            let page = cx.entity().downgrade();
            Switch::new("general-always-on-top")
                .checked(always_on_top)
                .tooltip("与工作台侧栏顶栏图钉按钮同步")
                .on_change(move |checked, _, cx| {
                    let checked = *checked;
                    let _ = page.update(cx, |page, cx| page.set_always_on_top(checked, cx));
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

        v_flex()
            .id("general-page")
            .w_full()
            .gap(SETTINGS_PAGE_GAP)
            .child(settings_group(
                "窗口与驻留",
                Some("窗口置顶状态与关闭按钮行为"),
                vec![
                    setting_row(
                        "窗口置顶",
                        "与侧栏顶栏图钉按钮同步；受当前 GPUI 运行时 API 限制，仅持久化偏好状态",
                        always_on_top_switch.into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "关闭主窗口时最小化到系统托盘",
                        "关闭窗口只隐藏界面，应用继续在菜单栏驻留；从托盘菜单可彻底退出",
                        close_to_tray_switch.into_any_element(),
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
                            .child("提示：系统托盘图标显隐已移至「设置 → 外观」，自动检查更新与更新通道已移至「设置 → 关于」。"),
                    )
                    .child(
                        div()
                            .text_size(px(SETTINGS_HINT_FONT_SIZE))
                            .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                            .text_color(muted)
                            .child("托盘菜单提供：显示/隐藏主窗口、快速打开设置、发送测试通知、检查更新、退出。⌘Q 会直接退出应用。"),
                    ),
            )
    }
}
