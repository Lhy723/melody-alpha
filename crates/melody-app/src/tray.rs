//! 系统托盘（`gpui-tray`，复用 GPUI 主事件循环）。
//!
//! 关键约束（Wave 4 红线）：
//!
//! - 进程必须以 [`gpui_kit::QuitMode::Explicit`] 运行（见 `main.rs`），否则关闭
//!   最后一个窗口会直接结束进程，托盘会跟着消失；
//! - 关闭主窗口时由 `Window::on_window_should_close` 拦下并 `cx.hide()`，
//!   而不是真的关窗（关掉之后就无法再唤起了）；
//! - 托盘图标必须是 macOS 模板图（黑色 + alpha，`template = true`），
//!   才能自动适配浅色/深色菜单栏与选中态。

use gpui_kit::*;
use gpui_tray::{Icon as TrayIcon, Tray};

use crate::app_state::AppState;
use crate::services::AppServices;
use crate::settings::SettingsEntry;
use crate::shortcuts::{CheckForUpdates, OpenSettings, QuitApp};

/// 托盘图标（22pt 模板图，@2x 位图）。
const TRAY_ICON_2X: &[u8] = include_bytes!("../../../assets/icons/tray-template@2x.png");

// 托盘自己独有的 Action。设置 / 检查更新 / 退出与原生菜单栏共用
// `crate::shortcuts` 里的同一批 Action，处理器只在 `main.rs` 里注册一份。
gpui_kit::actions!(melody_tray, [ToggleMainWindow, SendTestNotification]);

/// 托盘安装错误。
#[derive(Debug, thiserror::Error)]
pub enum TrayError {
    /// 系统托盘创建失败。
    #[error("创建系统托盘失败：{0}")]
    Build(#[from] gpui_tray::Error),
    /// 全局服务尚未注册（`AppServices` 必须在窗口创建后注册）。
    #[error("托盘安装前必须已注册 AppServices")]
    MissingServices,
}

/// 安装系统托盘并注册菜单动作。
///
/// 必须在主窗口创建之后调用：菜单动作需要 `AppServices` 里的窗口句柄与 Shell。
pub fn install(cx: &mut App) -> Result<(), TrayError> {
    if AppServices::get(cx).is_none() {
        return Err(TrayError::MissingServices);
    }

    let mut builder = Tray::builder()
        .tooltip("Melody Alpha — 本地优先的桌面工作空间")
        .menu(build_menu);

    if let Some(icon) = build_icon(cx) {
        builder = builder.icon(icon);
    }

    let tray = builder.build(cx)?;

    if let Some(services) = cx.try_global::<AppServices>() {
        services.tray.replace(Some(tray));
    }

    register_actions(cx);
    tracing::info!("系统托盘已就绪");
    Ok(())
}

/// 注册托盘菜单独有的全局动作监听。
///
/// 「设置…」「检查更新…」「退出」直接复用原生菜单栏那批 Action，处理器在
/// `main.rs::register_global_actions` 里统一注册，这里不再重复挂一份（重复
/// 注册会让同一个动作跑两遍，例如重复检查更新）。
fn register_actions(cx: &mut App) {
    cx.on_action(|_: &ToggleMainWindow, cx: &mut App| toggle_main_window(cx))
        .on_action(|_: &SendTestNotification, cx: &mut App| send_test_notification(cx));
}

/// 构造模板托盘图标；PNG 解码失败时退回程序化绘制的等价图形。
fn build_icon(cx: &App) -> Option<TrayIcon> {
    let image = Image::from_bytes(ImageFormat::Png, TRAY_ICON_2X.to_vec());
    let builder = TrayIcon::from_gpui(&image, cx);
    #[cfg(target_os = "macos")]
    let builder = builder.scale_factor(2.0).template(true);

    match builder.build() {
        Ok(icon) => Some(icon),
        Err(error) => {
            tracing::warn!(%error, "托盘模板图标解码失败，改用程序化绘制的图标");
            fallback_icon()
        }
    }
}

/// 程序化绘制的兜底图标：44×44（@2x）三根竖条，语义等价于模板图。
fn fallback_icon() -> Option<TrayIcon> {
    const SIZE: u32 = 44;
    const BARS: [(u32, u32); 3] = [(9, 10), (18, 20), (29, 10)];

    let mut rgba = vec![0_u8; (SIZE * SIZE * 4) as usize];
    for (x, height) in BARS {
        let top = (SIZE - height) / 2;
        for y in top..top + height {
            for dx in 0..3 {
                let offset = (((y * SIZE) + x + dx) * 4) as usize;
                rgba[offset..offset + 4].copy_from_slice(&[0, 0, 0, 255]);
            }
        }
    }

    let builder = TrayIcon::from_rgba(rgba, SIZE, SIZE);
    #[cfg(target_os = "macos")]
    let builder = builder.scale_factor(2.0).template(true);

    match builder.build() {
        Ok(icon) => Some(icon),
        Err(error) => {
            // 尺寸与像素数自洽，正常不会失败；仍然只降级不 panic。
            tracing::error!(%error, "兜底托盘图标构造失败，本次不显示托盘图标");
            None
        }
    }
}

/// 托盘菜单。每次菜单动作后 `gpui-tray` 会重新调用本函数刷新状态。
fn build_menu(cx: &mut App) -> Vec<MenuItem> {
    let version = env!("CARGO_PKG_VERSION");
    // 只读旁路缓存：菜单构建发生在 `UpdateController` 可变借用期间，直接 `read`
    // 该 Entity 会 panic（GPUI 的「already being updated」保护）。
    let update_summary = AppServices::get(cx)
        .map(|services| services.update_status.borrow().clone())
        .unwrap_or_else(|| SharedString::from("更新：尚未检查更新"));

    let mut items = vec![
        MenuItem::action(format!("Melody Alpha v{version}"), NoAction).disabled(true),
        MenuItem::separator(),
        MenuItem::action("显示 / 隐藏主窗口", ToggleMainWindow),
        MenuItem::action("快速打开设置…", OpenSettings),
        MenuItem::separator(),
        MenuItem::action("发送测试通知", SendTestNotification),
        MenuItem::action("检查更新…", CheckForUpdates),
    ];

    items.push(MenuItem::action(update_summary, NoAction).disabled(true));

    items.push(MenuItem::separator());
    items.push(MenuItem::action("退出 Melody Alpha", QuitApp));
    items
}

/// 显示主窗口（并唤起应用）。
pub fn show_main_window(cx: &mut App) {
    let handle = {
        let Some(services) = cx.try_global::<AppServices>() else {
            return;
        };
        services.window_hidden.set(false);
        services.main_window.get()
    };

    cx.activate(true);
    let Some(handle) = handle else {
        return;
    };
    if let Err(error) = handle.update(cx, |_, window, _| window.activate_window()) {
        tracing::warn!(%error, "唤起主窗口失败");
    }
}

/// 隐藏主窗口（应用继续在托盘常驻）。
pub fn hide_main_window(cx: &mut App) {
    if let Some(services) = cx.try_global::<AppServices>() {
        services.window_hidden.set(true);
    }
    cx.hide();
}

/// 显示 / 隐藏主窗口。
///
/// 判定「当前是隐藏态」有两个来源：我们自己记录的 `window_hidden`（红点关闭 /
/// 托盘隐藏），以及系统层面的「没有活动窗口」（`⌘H` 隐藏应用、切换到其他 App）。
/// 后者也应当视作隐藏，否则第一次点托盘只会「再隐藏一次」。
pub fn toggle_main_window(cx: &mut App) {
    let hidden = cx
        .try_global::<AppServices>()
        .map(|services| services.window_hidden.get())
        .unwrap_or(false);
    let no_active_window = cx.active_window().is_none();

    if hidden || no_active_window {
        show_main_window(cx);
    } else {
        hide_main_window(cx);
    }
}

/// 刷新托盘菜单。
///
/// 菜单里的「更新：…」状态行是动态内容，UI 侧更新状态变化后必须重建菜单，
/// 否则托盘会一直显示旧状态（与关于页不一致）。
pub fn refresh_menu(cx: &mut App) {
    let Some(services) = cx.try_global::<AppServices>() else {
        return;
    };
    // `Tray` 是轻量句柄（内部 `Rc`），克隆一份即可避免 RefCell 借用跨过调用。
    let tray = services.tray.borrow().clone();
    let Some(tray) = tray else {
        return;
    };

    if let Err(error) = tray.refresh_menu(cx) {
        tracing::debug!(%error, "刷新托盘菜单失败");
    }
}

/// 显示 / 隐藏托盘图标（设置页「显示系统托盘图标」开关）。
pub fn set_tray_visible(visible: bool, cx: &mut App) {
    let Some(services) = cx.try_global::<AppServices>() else {
        return;
    };
    let tray = services.tray.borrow().clone();
    let Some(tray) = tray else {
        tracing::debug!("托盘图标尚未创建，跳过可见性切换");
        return;
    };

    if let Err(error) = tray.set_visible(visible, cx) {
        tracing::warn!(%error, visible, "切换托盘图标可见性失败");
    }
}

/// 唤醒窗口并路由到设置页。
pub fn open_settings(cx: &mut App) {
    show_main_window(cx);
    let Some(shell) = shell_entity(cx) else {
        tracing::warn!("Shell 尚未就绪，无法跳转到设置页");
        return;
    };

    shell.update(cx, |shell, cx| {
        shell.open_settings_entry(SettingsEntry::General, cx);
    });
}

/// 唤醒窗口并路由到「设置 → 关于」（原生菜单栏「关于 Melody Alpha」）。
pub fn open_about(cx: &mut App) {
    show_main_window(cx);
    let Some(shell) = shell_entity(cx) else {
        tracing::warn!("Shell 尚未就绪，无法跳转到关于页");
        return;
    };

    shell.update(cx, |shell, cx| {
        shell.open_settings_entry(SettingsEntry::About, cx);
    });
}

/// 发送一条测试通知（打包环境走系统通知中心，裸二进制降级为应用内 Toast）。
fn send_test_notification(cx: &mut App) {
    crate::services::send_test_notification(cx);
}

/// 检查更新：唤起窗口 → 跳到关于页 → 触发检查。
pub fn check_for_updates(cx: &mut App) {
    show_main_window(cx);

    let Some(services) = cx.try_global::<AppServices>() else {
        return;
    };
    let updater = services.updater.clone();
    let shell = shell_entity(cx);

    if let Some(shell) = shell {
        shell.update(cx, |shell, cx| {
            shell.open_settings_entry(SettingsEntry::About, cx);
        });
    }

    updater.update(cx, |controller, cx| controller.check(cx));
}

/// 取当前 Shell 实体。
fn shell_entity(cx: &App) -> Option<Entity<crate::shell::ShellView>> {
    AppServices::get(cx)?.shell_entity()
}

/// 真正退出：同步落盘 → 关托盘图标 → 结束进程。
///
/// 落盘先做一次同步写入（配置 + Dock 布局立即写盘），不依赖退出回调里的
/// 异步刷新；`main.rs` 的 `on_app_quit` 仍作为第二道保险。
pub fn quit(cx: &mut App) {
    if let Some(shell) = shell_entity(cx) {
        match shell.downgrade().update(cx, |shell, cx| shell.save_now(cx)) {
            Ok(Ok(())) => tracing::debug!("退出前配置已同步写入磁盘"),
            Ok(Err(error)) => tracing::warn!(%error, "退出前保存配置失败"),
            Err(_) => tracing::debug!("壳层已释放，跳过退出前落盘"),
        }
    }

    let tray = cx
        .try_global::<AppServices>()
        .and_then(|services| services.tray.borrow_mut().take());

    if let Some(tray) = tray {
        if let Err(error) = tray.close(cx) {
            tracing::warn!(%error, "关闭托盘图标失败");
        }
    }

    tracing::info!("退出 Melody Alpha");
    cx.quit();
}

/// `⌘W` / 菜单栏「关闭窗口」：按托盘配置隐藏到托盘或真正关窗。
///
/// 判定与红点关闭完全一致（`install_close_to_tray`）：只有「配置允许隐藏 +
/// 托盘启用且确实存在」时才隐藏，否则真的关窗（`on_window_closed` 随后
/// 退出进程），避免养出一个既没窗口也没入口的后台孤儿进程。
pub fn hide_or_close_window(cx: &mut App) {
    // 先把需要的句柄拷出来，避开对全局 `AppServices` 的长期借用。
    let handle = cx
        .try_global::<AppServices>()
        .and_then(|services| services.main_window.get());
    let shell = shell_entity(cx);
    let tray_available = cx
        .try_global::<AppServices>()
        .map(|services| services.tray.borrow().is_some())
        .unwrap_or(false);
    let wants_hide = shell
        .map(|shell| shell.update(cx, |shell, cx| shell.hides_on_close(cx)))
        .unwrap_or(false);

    if wants_hide && tray_available {
        hide_main_window(cx);
        tracing::debug!("关闭窗口已按配置隐藏到托盘");
        return;
    }

    let Some(handle) = handle else {
        tracing::debug!("没有主窗口可关，直接退出应用");
        quit(cx);
        return;
    };

    if let Err(error) = handle.update(cx, |_, window, _| window.remove_window()) {
        tracing::warn!(%error, "关闭主窗口失败，改为直接退出");
        quit(cx);
    }
}

/// 注册「关闭窗口时最小化到托盘」拦截器。
///
/// 返回 `false` 表示「不要关窗」，此时应用继续在托盘常驻；返回 `true` 时窗口
/// 真的关闭，`main.rs` 里的 `on_window_closed` 会随后结束进程。
///
/// 只有「配置允许 + 托盘图标确实存在」时才允许隐藏：否则关窗后会变成既没有
/// 窗口、也没有托盘入口的后台孤儿进程（用户只能去活动监视器杀进程）。
pub fn install_close_to_tray(window: &mut Window, cx: &mut App, app_state: Entity<AppState>) {
    window.on_window_should_close(cx, move |_window, cx| {
        let (tray_enabled, close_to_tray) = {
            let state = app_state.read(cx);
            (state.tray_enabled(), state.close_to_tray())
        };
        if !tray_enabled || !close_to_tray {
            return true;
        }

        let tray_available = cx
            .try_global::<AppServices>()
            .map(|services| services.tray.borrow().is_some())
            .unwrap_or(false);
        if !tray_available {
            tracing::info!("托盘图标不可用，关闭主窗口将直接退出应用（避免无入口的孤儿进程）");
            return true;
        }

        hide_main_window(cx);
        tracing::debug!("已拦截关闭按钮：主窗口隐藏到托盘");
        false
    });
}
