//! Melody Alpha 桌面壳层入口。
//!
//! Wave 4 在启动链路上新增三件事（顺序有意义）：
//!
//! 1. `QuitMode::Explicit`：关窗不再自动结束进程，托盘才能常驻；
//! 2. 先注册 [`services::AppServices`]（更新 / 通知控制器 + 窗口句柄），
//!    再创建 `ShellView`——设置页的页头/回调会直接读这份全局状态；
//! 3. 主窗口就绪后安装系统托盘，并按配置触发一次「启动时自动检查更新」。
//!
//! 原生体验（`docs/09-NATIVE-EXPERIENCE-SPEC.md`）在同一个闭包里补上三步前置
//! 注册，顺序不能换：
//!
//! 1. [`shortcuts::register_key_bindings`]：把 [`shortcuts::SHORTCUT_SPECS`] 绑进 keymap；
//! 2. [`menus::install`]：注册原生菜单栏——AppKit 从 keymap 反查 Action 的绑定
//!    来展示菜单项右侧的快捷键，因此必须在绑键之后；
//! 3. [`register_global_actions`]：挂上窗口外也能响应的处理器（退出 / 设置 /
//!    关于 / 检查更新 / 关闭窗口），供菜单栏与托盘菜单派发。

// Windows 的 Release 构建隐藏控制台黑框：双击 `melody-app.exe` 不应弹出终端。
// Debug 构建保留终端，`tracing` 日志照常输出。
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]
// gpui-component 的派生宏展开层级较深，测试构建需要更高的递归上限。
#![recursion_limit = "512"]

mod app_state;
mod assets;
mod command_palette;
mod hugeicons_map;
mod mcp_probe;
mod menus;
mod motion;
mod onboarding;
mod plugins;
mod search_dialog;
mod services;
mod settings;
mod shell;
mod shortcuts;
mod system_ops;
mod terminal_surface;
mod theme_bridge;
mod tray;
mod ui;

use std::cell::{Cell, RefCell};

use gpui_kit::component as gpui_component;
use gpui_kit::component::Root;
use gpui_kit::*;
use melody_core::{AppConfig, ConfigStore};

use app_state::AppState;
use services::{AppServices, NotificationController, UpdateController};
use shell::ShellView;
use shortcuts::{CheckForUpdates, HideOrCloseWindow, OpenAbout, OpenSettings, QuitApp};
use system_ops::{GlobalHotkeyService, SleepGuard};

/// 窗口初始尺寸（逻辑像素）。
const WINDOW_INITIAL_SIZE: Size<Pixels> = size(px(1280.), px(800.));
/// 窗口最小尺寸。
const WINDOW_MIN_SIZE: Size<Pixels> = size(px(960.), px(640.));
/// 红绿灯相对窗口左上角的水平内缩，落在 52px Icon Rail 内。
#[cfg(target_os = "macos")]
const TRAFFIC_LIGHT_INSET_X: Pixels = px(9.);
/// 红绿灯垂直内缩：`12px 按钮 + 2 × 13px = 38px`，与顶栏安全区等高。
#[cfg(target_os = "macos")]
const TRAFFIC_LIGHT_INSET_Y: Pixels = px(13.);

fn main() {
    // 生产更新后端（Velopack）必须最先运行：`vpk` 安装/更新时进程会带
    // `--veloapp-*` 参数，需要在任何 UI、配置加载之前处理完。
    melody_core::bootstrap_velopack();

    init_logging();

    let store = match ConfigStore::for_platform() {
        Ok(store) => store,
        Err(error) => {
            tracing::warn!(%error, "无法定位配置目录，本次运行使用临时目录");
            ConfigStore::new(std::env::temp_dir().join("melody-alpha"))
        }
    };
    let config = store.load();
    let auto_check = config.updater.auto_check;
    // 托盘初始可见性来自配置：`config` 之后会被移进窗口闭包，先取出开关。
    let tray_enabled = config.tray.enabled;

    gpui_kit::application()
        .with_assets(assets::AppAssets)
        // 托盘常驻的前提：关掉最后一个窗口也不结束进程，只有托盘菜单的
        // 「退出 Melody Alpha」才会真正 `cx.quit()`。
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            // 全界面默认简体中文。
            gpui_component::set_locale("zh-CN");
            gpui_kit::init(cx);
            theme_bridge::apply_theme(cx, &config.appearance);
            // 顺序有意义：先绑快捷键，再注册原生菜单栏（AppKit 从 keymap 反查
            // Action 的绑定来展示菜单项右侧键位），最后挂全局 Action 处理器。
            shortcuts::register_key_bindings(cx);
            menus::install(cx);
            register_global_actions(cx);

            if let Err(error) = open_main_window(cx, store, config) {
                tracing::error!(%error, "主窗口创建失败");
                cx.quit();
                return;
            }

            let tray_ready = match tray::install(cx) {
                Ok(()) => true,
                Err(error) => {
                    // 托盘失败不致命：主窗口仍可用，只是没有常驻入口。
                    tracing::warn!(%error, "系统托盘安装失败，本次运行不常驻菜单栏");
                    false
                }
            };

            // 配置里关闭了托盘图标时，安装后立刻隐藏（菜单栏保持干净）。
            if tray_ready && !tray_enabled {
                tray::set_tray_visible(false, cx);
                tracing::debug!("按 config.tray.enabled=false 隐藏托盘图标");
            }

            // 「关闭窗口时最小化到托盘」关闭时，窗口一旦关闭就退出进程。
            cx.on_window_closed(|cx, _| cx.quit()).detach();

            log_startup_environment(cx);

            // 自动化自检入口：`MELODY_SEND_TEST_NOTIFICATION=1` 启动即发一条测试通知，
            // 便于在没有 UI 自动化权限的环境里核对通知链路。
            if std::env::var("MELODY_SEND_TEST_NOTIFICATION").is_ok_and(|value| value == "1") {
                tracing::info!("按 MELODY_SEND_TEST_NOTIFICATION 触发启动自检通知");
                services::send_test_notification(cx);
            }

            if auto_check {
                start_background_update_check(cx);
            }
        });
}

/// 启动环境自检日志：托盘 / 通知 Bundle / 更新后端一次性打齐。
///
/// 排查「为什么没有托盘图标」「为什么没有弹系统通知」时先看这一行。
fn log_startup_environment(cx: &mut App) {
    let Some(services) = AppServices::get(cx) else {
        return;
    };
    let tray_ready = services.tray.borrow().is_some();
    let notification = services.notification.read(cx);
    let bundle = notification.bundle_status();
    let updater = services.updater.read(cx);

    tracing::info!(
        tray_ready,
        notification_platform = notification.platform(),
        bundle_ready = bundle.bundle_ready,
        bundle_path = ?bundle.bundle_path,
        updater_backend = updater.backend_name(),
        update_state = %updater.state().message(),
        "启动环境自检"
    );
}

/// 启动时在后台检查一次更新（状态可在「关于」页查看）。
fn start_background_update_check(cx: &mut App) {
    let Some(updater) = AppServices::get(cx).map(|services| services.updater.clone()) else {
        return;
    };
    tracing::debug!("启动时自动检查更新");
    updater.update(cx, |controller, cx| controller.check(cx));
}

/// 初始化 `tracing`，失败时退回 `eprintln`，绝不 panic。
fn init_logging() {
    use tracing_subscriber::{fmt, EnvFilter};

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new("warn,melody_app=debug,melody_core=debug,gpui_component=info")
    });

    // `gpui-tray` 与 `mac-usernotifications` 走 `log` facade；`tracing-subscriber`
    // 的 `tracing-log` feature 会把它们桥接进同一个日志管道。

    if let Err(error) = fmt().with_env_filter(filter).with_target(true).try_init() {
        eprintln!("无法初始化日志订阅器：{error}");
    }
}

/// 注册全局快捷键：全部键位来自 [`shortcuts::SHORTCUT_SPECS`]。
///
/// 这些 Action 不只在窗口内触发：窗口失焦、隐藏到托盘或被关掉后，
/// 菜单栏 / 托盘菜单仍会派发它们，所以必须挂在应用级监听上。
fn register_global_actions(cx: &mut App) {
    cx.on_action(|_: &QuitApp, cx: &mut App| tray::quit(cx))
        .on_action(|_: &OpenSettings, cx: &mut App| tray::open_settings(cx))
        .on_action(|_: &OpenAbout, cx: &mut App| tray::open_about(cx))
        .on_action(|_: &CheckForUpdates, cx: &mut App| tray::check_for_updates(cx))
        .on_action(|_: &HideOrCloseWindow, cx: &mut App| tray::hide_or_close_window(cx));
}

/// 系统红绿灯 / 窗口按钮的位置。
///
/// macOS 由系统在左上角画红绿灯，必须显式给一个落在 52px Icon Rail 内的坐标；
/// Windows / Linux 的无边框窗口没有红绿灯（右上角的最小化 / 最大化 / 关闭由
/// [`shell::window_controls`] 自绘），这里传给平台层的必须是 `None`——否则系统
/// 会按 macOS 的标题栏几何预留一块多余的内边距。
fn traffic_light_position() -> Option<Point<Pixels>> {
    #[cfg(target_os = "macos")]
    {
        Some(point(TRAFFIC_LIGHT_INSET_X, TRAFFIC_LIGHT_INSET_Y))
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// 创建主窗口，并用 `gpui_component::Root` 包裹壳层视图。
///
/// 窗口几何来自上次退出时的保存值（`config.layout.window_bounds`）：
/// 先过 [`app_state::initial_window_bounds`] 的多屏安全钳制，再交给窗口选项。
/// 窗口创建后挂一个 bounds 观察者，把用户拖拽 / 缩放后的几何交回
/// `AppState`（内部 400ms 防抖写盘，退出前 `save_now` 同步落盘）。
fn open_main_window(cx: &mut App, store: ConfigStore, config: AppConfig) -> Result<(), String> {
    let appearance = config.appearance.clone();
    let channel = config.updater.channel_kind();
    let window_bounds =
        app_state::initial_window_bounds(&config, WINDOW_MIN_SIZE, WINDOW_INITIAL_SIZE, cx);
    // 先建实体再开窗：窗口就绪后需要它来接收 bounds 观察者回调。
    let app_state = cx.new(|_| AppState::new(store, config.clone()));
    let bounds_state = app_state.clone();
    let motion_state = app_state.clone();
    let motion_state_boot = app_state.clone();

    let options = WindowOptions {
        window_bounds: Some(window_bounds),
        window_min_size: Some(WINDOW_MIN_SIZE),
        titlebar: Some(TitlebarOptions {
            title: Some("Melody".into()),
            appears_transparent: true,
            traffic_light_position: traffic_light_position(),
        }),
        // 壳层自绘顶栏，拖拽由 `SidebarTitleBar` 显式发起。
        app_owns_titlebar_drag: true,
        window_background: theme_bridge::backdrop_appearance(&appearance),
        ..Default::default()
    };

    let handle = cx
        .open_window(options, move |window, cx| {
            theme_bridge::apply_window_backdrop(window, &appearance);
            // 重启后必须把配置里的完整外观（颜色模式、预设、强调色、前/背景色、
            // 字体与侧栏 alpha）重新应用到组件库主题上，否则只恢复窗口材质。
            theme_bridge::apply_component_theme(&appearance, cx);
            // 首帧即把已保存的减弱动态效果同步到 GPUI 原生 `cx.reduce_motion()`。
            motion::sync_reduce_motion(cx, appearance.reduce_motion, false);

            let updater = cx.new(|_| UpdateController::new(channel));
            let notification = cx.new(|_| NotificationController::new());

            let system_settings = app_state.read(cx).system_settings();
            let mut sleep_guard = SleepGuard::new();
            if system_settings.prevent_sleep {
                if let Err(error) = sleep_guard.set_enabled(true) {
                    tracing::warn!(%error, "启动时开启防休眠失败");
                }
            }
            let mut global_hotkey = GlobalHotkeyService::new();
            if let Some(shortcut) = system_settings.global_toggle_shortcut.as_deref() {
                if let Err(error) = global_hotkey.set_toggle_shortcut(Some(shortcut), cx) {
                    tracing::warn!(%error, shortcut, "启动时注册全局热键失败");
                }
            }

            // 先把服务注册成全局，再创建壳层：设置页构造时会订阅这两者。
            cx.set_global(AppServices {
                updater,
                notification,
                tray: RefCell::new(None),
                main_window: Cell::new(Some(window.window_handle())),
                window_hidden: Cell::new(false),
                update_status: RefCell::new(SharedString::from(format!(
                    "更新：{}",
                    melody_core::UpdateState::initial().message()
                ))),
                shell: RefCell::new(None),
                sleep_guard: RefCell::new(sleep_guard),
                global_hotkey: std::rc::Rc::new(RefCell::new(global_hotkey)),
            });

            let shell = cx.new(|cx| ShellView::new(app_state.clone(), window, cx));
            let focus_handle = shell.read(cx).focus_handle();
            window.focus(&focus_handle, cx);

            if let Some(services) = cx.try_global::<AppServices>() {
                services.shell.replace(Some(shell.downgrade()));
            }

            // 关闭主窗口 → 隐藏到托盘（而不是退出）。
            tray::install_close_to_tray(window, cx, app_state);

            // 退出前补一次同步落盘：把内存里的最新配置原子写入磁盘，
            // 避免防抖窗口内退出丢掉最后一次改动。
            let flush_state = shell.clone();
            cx.on_app_quit(move |cx| {
                if let Some(services) = AppServices::get(cx) {
                    services.sleep_guard.borrow_mut().stop();
                    services.global_hotkey.borrow_mut().shutdown();
                }
                // 先回收插件进程（sidecar 进程组）与工作台 PTY，再落盘。
                flush_state.update(cx, |shell, cx| shell.shutdown_plugins(cx));
                flush_state.update(cx, |shell, cx| shell.shutdown_workbench_terminals(cx));
                let flush = flush_state.update(cx, |shell, cx| shell.save_now(cx));
                async move {
                    if let Err(error) = flush {
                        tracing::warn!(%error, "退出前保存配置失败");
                    }
                }
            })
            .detach();

            cx.new(|cx| {
                // gpui-component 的 WindowState 根插件会把 `theme.tokens.background`
                // 涂在 Root 表面上，这会完全挡住窗口毛玻璃。Root 实例样式在插件样式
                // 之后 refine，优先级更高，因此根表面始终透明：开启毛玻璃时透出桌面
                // 模糊，关闭毛玻璃时由 `ShellView` 自己绘制不透明的 `palette.card_bg`。
                // 始终透明还保证「毛玻璃开关」能在运行时来回切换，无需重建窗口。
                Root::new(shell, window, cx).bg(transparent_black())
            })
        })
        .map_err(|error| format!("{error}"))?;

    // 让窗口出现在最前面；失败只记录日志。
    if let Err(error) = handle.update(cx, |_, window, cx| {
        window.activate_window();
        cx.activate(true);
    }) {
        tracing::warn!(%error, "窗口激活失败");
    }

    // 异步探测系统辅助功能「减弱动态效果」（零阻塞首帧）。
    {
        let bg = cx.background_executor().clone();
        cx.spawn(async move |cx| {
            let sys = bg
                .spawn(async { motion::read_system_reduce_motion() })
                .await;
            cx.update(|cx| {
                motion_state_boot.update(cx, |state, cx| state.set_system_reduce_motion(sys, cx));
            });
        })
        .detach();
    }

    // 窗口几何变化（拖动 / 缩放 / 最大化）→ `AppState` 防抖落盘。
    // 观察者挂在根视图的上下文中，并且 `detach` 到窗口生命周期上：
    // 主窗口一直在，写的又是同一份配置，关窗驻留后再唤起也不会漏记。
    if let Err(error) = handle.update(cx, move |_, window, cx| {
        cx.observe_window_bounds(window, move |_, window, cx| {
            let Some(bounds) = app_state::window_bounds_snapshot(window) else {
                return;
            };
            bounds_state.update(cx, |state, cx| state.set_window_bounds(bounds, cx));
        })
        .detach();
        // 窗口重新激活时刷新系统「减弱动态效果」状态（切换系统设置后切回立即生效）。
        cx.observe_window_activation(window, move |_, window, cx| {
            if !window.is_window_active() {
                return;
            }
            let bg = cx.background_executor().clone();
            let target = motion_state.clone();
            cx.spawn(async move |_this, cx| {
                let sys = bg
                    .spawn(async { motion::read_system_reduce_motion() })
                    .await;
                target.update(cx, |state, cx| state.set_system_reduce_motion(sys, cx));
            })
            .detach();
        })
        .detach();
    }) {
        tracing::warn!(%error, "挂载窗口几何观察者失败，本次运行不会持久化窗口位置");
    }

    Ok(())
}
