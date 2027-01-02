//! 「常规」设置页：启动与电源、全局热键、窗口行为与系统权限检测。
//!
//! 全部能力均为纯安全 Rust（零 `unsafe`）：
//!
//! - **开机自动启动**：macOS 写/删 `~/Library/LaunchAgents/dev.melody.alpha.plist`，
//!   Windows 写/删 `HKCU\...\Run`，Linux 写/删 XDG autostart `.desktop`；
//! - **防止系统休眠**：macOS 拉起 `caffeinate -i -w <pid>`（主进程退出自动释放），
//!   Linux 拉起 `systemd-inhibit`；
//! - **全局唤起热键**：走 `global-hotkey` 0.11 安全 API 注册系统级快捷键；
//! - **窗口置顶**：写 `appearance.always_on_top` 并与顶栏图钉按钮同步（持久化）；
//! - **关闭主窗口时最小化到系统托盘**：写 `config.tray.close_to_tray`；
//! - **系统权限检测 & Computer Use**：完全磁盘访问无弹窗探测、辅助功能显式检测、
//!   直达 macOS 隐私设置页。键鼠注入引擎暂未内置，开关仅记录授权意愿。

use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    switch::Switch,
    v_flex, ActiveTheme as _, Disableable as _, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::{
    check_accessibility_interactive, check_full_disk_access, check_system_permissions_non_invasive,
    is_open_at_login_enabled, open_at_login_supported, open_system_permission_settings,
    set_open_at_login, PermissionState, SystemPermissionKind, SystemPermissionStatus,
    GLOBAL_TOGGLE_PRESETS,
};

use crate::app_state::AppState;
use crate::services::AppServices;
use crate::settings::{
    hint_line, setting_row, settings_group, settings_segmented, status_dot_badge,
    SETTINGS_HINT_FONT_SIZE, SETTINGS_HINT_LINE_HEIGHT, SETTINGS_PAGE_GAP,
};
use crate::system_ops::prevent_sleep_supported;

/// 「常规」设置页。
pub struct GeneralPage {
    app_state: Entity<AppState>,
    open_at_login: bool,
    system_notice: Option<SharedString>,
    system_error: Option<SharedString>,
    hotkey_error: Option<SharedString>,
    permissions: Vec<SystemPermissionStatus>,
    permission_error: Option<SharedString>,
    _app_state_observation: Subscription,
}

impl GeneralPage {
    /// 构造页面并订阅配置变化。
    pub fn new(app_state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let app_state_observation = cx.observe(&app_state, |_, _, cx| cx.notify());
        let open_at_login = is_open_at_login_enabled();
        let permissions = check_system_permissions_non_invasive();
        Self {
            app_state,
            open_at_login,
            system_notice: None,
            system_error: None,
            hotkey_error: None,
            permissions,
            permission_error: None,
            _app_state_observation: app_state_observation,
        }
    }

    /// 切换「开机自动启动」。
    fn set_open_at_login(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.system_error = None;
        self.system_notice = None;
        match set_open_at_login(enabled) {
            Ok(()) => {
                self.open_at_login = is_open_at_login_enabled();
                let mut system = self.app_state.read(cx).system_settings();
                system.open_at_login = self.open_at_login;
                self.app_state
                    .update(cx, |state, cx| state.set_system_settings(system, cx));
                self.system_notice = Some(if self.open_at_login {
                    "已写入系统开机自启项".into()
                } else {
                    "已移除系统开机自启项".into()
                });
            }
            Err(error) => {
                self.open_at_login = is_open_at_login_enabled();
                self.system_error = Some(error.into());
            }
        }
        cx.notify();
    }

    /// 切换「防止系统休眠」。
    fn set_prevent_sleep(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.system_error = None;
        self.system_notice = None;
        let result = match AppServices::get(cx) {
            Some(services) => services.sleep_guard.borrow_mut().set_enabled(enabled),
            None => Err("系统服务尚未初始化".to_string()),
        };
        match result {
            Ok(()) => {
                let mut system = self.app_state.read(cx).system_settings();
                system.prevent_sleep = enabled;
                self.app_state
                    .update(cx, |state, cx| state.set_system_settings(system, cx));
                self.system_notice = Some(if enabled {
                    "已开启防休眠守卫（退出应用时自动释放）".into()
                } else {
                    "已释放防休眠断言".into()
                });
            }
            Err(error) => {
                self.system_error = Some(error.into());
            }
        }
        cx.notify();
    }

    /// 切换「全局唤起主窗口」热键。
    fn set_global_toggle_shortcut(&mut self, spec: Option<&str>, cx: &mut Context<Self>) {
        self.hotkey_error = None;
        let hotkey = AppServices::get(cx).map(|services| services.global_hotkey.clone());
        let result = match hotkey {
            Some(hotkey) => hotkey.borrow_mut().set_toggle_shortcut(spec, cx),
            None => Err("系统服务尚未初始化".to_string()),
        };
        match result {
            Ok(()) => {
                let mut system = self.app_state.read(cx).system_settings();
                system.global_toggle_shortcut = spec.map(str::to_string);
                self.app_state
                    .update(cx, |state, cx| state.set_system_settings(system, cx));
            }
            Err(error) => {
                self.hotkey_error = Some(error.into());
            }
        }
        cx.notify();
    }

    /// 切换「Computer Use」预备开关。
    fn set_computer_use_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let mut system = self.app_state.read(cx).system_settings();
        system.computer_use_enabled = enabled;
        self.app_state
            .update(cx, |state, cx| state.set_system_settings(system, cx));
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

    /// 刷新某项系统权限状态（辅助功能为显式触发，避免冷启动弹出授权框）。
    fn refresh_permission(&mut self, kind: SystemPermissionKind, cx: &mut Context<Self>) {
        self.permission_error = None;
        let (state, detail) = match kind {
            SystemPermissionKind::Accessibility => {
                let state = check_accessibility_interactive();
                let detail = match state {
                    PermissionState::Granted => "System Events 访问正常，已获得辅助功能授权",
                    PermissionState::Denied => "系统拒绝了辅助功能访问，请在系统设置中勾选后重试",
                    _ => "未能自动确认授权状态，请在系统设置中查看",
                };
                (state, detail.to_string())
            }
            SystemPermissionKind::FullDiskAccess => {
                let state = check_full_disk_access();
                let detail = match state {
                    PermissionState::Granted => "已可读取受 TCC 保护的用户目录",
                    PermissionState::Denied => "访问受保护目录被系统拒绝",
                    _ => "未命中常见受保护路径，请在系统设置中核对",
                };
                (state, detail.to_string())
            }
            SystemPermissionKind::ScreenRecording => (
                PermissionState::NeedsManualCheck,
                "无 `unsafe` API 时无法静默预检，请点击「打开系统设置」确认".to_string(),
            ),
        };
        if let Some(entry) = self.permissions.iter_mut().find(|item| item.kind == kind) {
            entry.state = state;
            entry.detail = detail;
        }
        cx.notify();
    }

    /// 打开对应隐私设置页。
    fn open_permission_pane(&mut self, kind: SystemPermissionKind, cx: &mut Context<Self>) {
        self.permission_error = None;
        if let Err(error) = open_system_permission_settings(kind) {
            self.permission_error = Some(error.into());
        }
        cx.notify();
    }

    fn render_hotkey_tabs(&self, current: Option<&str>, cx: &mut Context<Self>) -> AnyElement {
        let selected = GLOBAL_TOGGLE_PRESETS
            .iter()
            .position(|(_, spec)| *spec == current)
            .unwrap_or(0);
        let options = GLOBAL_TOGGLE_PRESETS
            .iter()
            .map(|(label, _)| SharedString::from(*label))
            .collect();
        let page = cx.entity().downgrade();

        settings_segmented(
            "general-global-hotkey",
            options,
            selected,
            move |index, _, cx| {
                let spec = GLOBAL_TOGGLE_PRESETS.get(index).and_then(|(_, spec)| *spec);
                let _ = page.update(cx, |this, cx| this.set_global_toggle_shortcut(spec, cx));
            },
            cx,
        )
    }
}

impl Render for GeneralPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (always_on_top, close_to_tray, system) = {
            let state = self.app_state.read(cx);
            (
                state.appearance().always_on_top,
                state.close_to_tray(),
                state.system_settings(),
            )
        };

        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let success = theme.success;
        let warning = theme.warning;
        let danger = theme.danger;

        let open_at_login_switch = {
            let page = cx.entity().downgrade();
            Switch::new("general-open-at-login")
                .checked(self.open_at_login)
                .disabled(!open_at_login_supported())
                .tooltip("写入或移除当前用户的登录启动项")
                .on_change(move |checked, _, cx| {
                    let checked = *checked;
                    let _ = page.update(cx, |page, cx| page.set_open_at_login(checked, cx));
                })
        };

        let prevent_sleep_switch = {
            let page = cx.entity().downgrade();
            Switch::new("general-prevent-sleep")
                .checked(system.prevent_sleep)
                .disabled(!prevent_sleep_supported())
                .tooltip("运行期间阻止系统空闲休眠，退出应用时自动释放")
                .on_change(move |checked, _, cx| {
                    let checked = *checked;
                    let _ = page.update(cx, |page, cx| page.set_prevent_sleep(checked, cx));
                })
        };

        let hotkey_tabs = self.render_hotkey_tabs(system.global_toggle_shortcut.as_deref(), cx);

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

        let computer_use_switch = {
            let page = cx.entity().downgrade();
            Switch::new("general-computer-use-enabled")
                .checked(system.computer_use_enabled)
                .tooltip("仅记录权限预备状态；键鼠自动化执行引擎暂未内置")
                .on_change(move |checked, _, cx| {
                    let checked = *checked;
                    let _ = page.update(cx, |page, cx| page.set_computer_use_enabled(checked, cx));
                })
        };

        let mut startup_rows = vec![
            setting_row(
                "开机自动启动",
                if cfg!(target_os = "macos") {
                    "写入 ~/Library/LaunchAgents/dev.melody.alpha.plist"
                } else if cfg!(target_os = "windows") {
                    "写入当前用户 HKCU Run 启动项"
                } else {
                    "写入 XDG autostart 配置"
                },
                open_at_login_switch.into_any_element(),
                cx,
            ),
            setting_row(
                "防止系统休眠",
                if cfg!(target_os = "macos") {
                    "使用系统 caffeinate -i -w 守卫，主进程退出或崩溃后自动释放"
                } else if cfg!(target_os = "linux") {
                    "使用 systemd-inhibit 阻止空闲休眠"
                } else {
                    "Windows 暂未接入免 unsafe 防休眠 API"
                },
                prevent_sleep_switch.into_any_element(),
                cx,
            ),
        ];
        if let Some(message) = self.system_error.clone() {
            startup_rows.push(hint_line(message, danger));
        } else if let Some(message) = self.system_notice.clone() {
            startup_rows.push(hint_line(message, success));
        }

        let mut hotkey_rows = vec![setting_row(
            "全局唤起主窗口",
            "在任意应用中按下组合键显示或隐藏 Melody Alpha",
            hotkey_tabs,
            cx,
        )];
        if let Some(message) = self.hotkey_error.clone() {
            hotkey_rows.push(hint_line(message, danger));
        }

        let mut permission_rows: Vec<AnyElement> = self
            .permissions
            .iter()
            .map(|status| {
                let kind = status.kind;
                let dot_color = match status.state {
                    PermissionState::Granted => success,
                    PermissionState::Denied => danger,
                    PermissionState::NeedsManualCheck => warning,
                    PermissionState::Unsupported => muted,
                };
                let can_probe = matches!(
                    kind,
                    SystemPermissionKind::Accessibility | SystemPermissionKind::FullDiskAccess
                ) && cfg!(target_os = "macos");
                let page_probe = cx.entity().downgrade();
                let page_open = cx.entity().downgrade();
                let actions = h_flex()
                    .items_center()
                    .gap(px(8.))
                    .child(status_dot_badge(status.state.label(), dot_color, cx))
                    .when(can_probe, |this| {
                        this.child(
                            Button::new(SharedString::from(format!("perm-check-{}", kind.title())))
                                .ghost()
                                .xsmall()
                                .label(if kind == SystemPermissionKind::Accessibility {
                                    "检测"
                                } else {
                                    "刷新"
                                })
                                .on_click(move |_, _, cx| {
                                    let _ = page_probe
                                        .update(cx, |page, cx| page.refresh_permission(kind, cx));
                                }),
                        )
                    })
                    .when(kind.settings_url().is_some(), |this| {
                        this.child(
                            Button::new(SharedString::from(format!("perm-open-{}", kind.title())))
                                .outline()
                                .xsmall()
                                .label("打开系统设置")
                                .on_click(move |_, _, cx| {
                                    let _ = page_open
                                        .update(cx, |page, cx| page.open_permission_pane(kind, cx));
                                }),
                        )
                    })
                    .into_any_element();
                setting_row(
                    kind.title(),
                    format!("{} · {}", kind.description(), status.detail),
                    actions,
                    cx,
                )
            })
            .collect();
        permission_rows.push(setting_row(
            "Computer Use 预备开关",
            "记录桌面自动化授权意愿；当前尚未内置键鼠注入执行引擎",
            computer_use_switch.into_any_element(),
            cx,
        ));
        if let Some(message) = self.permission_error.clone() {
            permission_rows.push(hint_line(message, danger));
        }

        v_flex()
            .id("general-page")
            .w_full()
            .gap(SETTINGS_PAGE_GAP)
            .child(settings_group(
                "启动与电源",
                Some("管理登录自启与空闲防休眠守卫"),
                startup_rows,
                cx,
            ))
            .child(settings_group(
                "全局热键",
                Some("系统级快捷键，切到其他应用时也能响应"),
                hotkey_rows,
                cx,
            ))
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
            .child(settings_group(
                "系统权限与 Computer Use",
                Some("检测 macOS 隐私授权状态并直达系统设置对应页面"),
                permission_rows,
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
                            .child("提示：系统托盘图标显隐位于「设置 → 外观」，自动检查更新与更新通道位于「设置 → 关于」。"),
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
