//! Melody Alpha 桌面壳层入口。
//!
//! Wave 1 只负责：工程骨架、窗口毛玻璃、三段式壳层（Icon Rail / 可调宽半透明
//! 侧栏 / 不透明圆角主卡片）、红绿灯融合与宽度持久化。Dock、设置页、托盘与
//! 自动更新分别在 Wave 2–4 接入。

// gpui-component 的派生宏展开层级较深，测试构建需要更高的递归上限。
#![recursion_limit = "512"]

mod app_state;
mod settings;
mod shell;
mod theme_bridge;
mod workspace;

use gpui_kit::component as gpui_component;
use gpui_kit::component::Root;
use gpui_kit::*;
use melody_core::{AppConfig, ConfigStore};

use app_state::AppState;
use shell::ShellView;

gpui_kit::actions!(melody, [ToggleSidebar]);

/// 窗口初始尺寸（逻辑像素）。
const WINDOW_INITIAL_SIZE: Size<Pixels> = size(px(1280.), px(800.));
/// 窗口最小尺寸。
const WINDOW_MIN_SIZE: Size<Pixels> = size(px(960.), px(640.));
/// 红绿灯相对窗口左上角的水平内缩，落在 52px Icon Rail 内。
const TRAFFIC_LIGHT_INSET_X: Pixels = px(9.);
/// 红绿灯垂直内缩：`12px 按钮 + 2 × 13px = 38px`，与顶栏安全区等高。
const TRAFFIC_LIGHT_INSET_Y: Pixels = px(13.);

fn main() {
    init_logging();

    let store = match ConfigStore::for_platform() {
        Ok(store) => store,
        Err(error) => {
            tracing::warn!(%error, "无法定位配置目录，本次运行使用临时目录");
            ConfigStore::new(std::env::temp_dir().join("melody-alpha"))
        }
    };
    let config = store.load();

    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            // 全界面默认简体中文。
            gpui_component::set_locale("zh-CN");
            gpui_kit::init(cx);
            theme_bridge::apply_theme(cx, &config.appearance);
            register_key_bindings(cx);

            if let Err(error) = open_main_window(cx, store, config) {
                tracing::error!(%error, "主窗口创建失败");
                cx.quit();
            }
        });
}

/// 初始化 `tracing`，失败时退回 `eprintln`，绝不 panic。
fn init_logging() {
    use tracing_subscriber::{fmt, EnvFilter};

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new("warn,melody_app=debug,melody_core=debug,gpui_component=info")
    });

    if let Err(error) = fmt().with_env_filter(filter).with_target(true).try_init() {
        eprintln!("无法初始化日志订阅器：{error}");
    }
}

/// 注册全局快捷键：`Cmd+B` / `Ctrl+B` 折叠或展开侧边栏。
fn register_key_bindings(cx: &mut App) {
    let toggle_keystroke = if cfg!(target_os = "macos") {
        "cmd-b"
    } else {
        "ctrl-b"
    };

    cx.bind_keys([KeyBinding::new(toggle_keystroke, ToggleSidebar, None)]);
}

/// 创建主窗口，并用 `gpui_component::Root` 包裹壳层视图。
fn open_main_window(cx: &mut App, store: ConfigStore, config: AppConfig) -> Result<(), String> {
    let appearance = config.appearance.clone();

    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(None, WINDOW_INITIAL_SIZE, cx)),
        window_min_size: Some(WINDOW_MIN_SIZE),
        titlebar: Some(TitlebarOptions {
            title: Some("Melody".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(TRAFFIC_LIGHT_INSET_X, TRAFFIC_LIGHT_INSET_Y)),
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

            let app_state = cx.new(|_| AppState::new(store, config));

            let shell = cx.new(|cx| ShellView::new(app_state, window, cx));
            let focus_handle = shell.read(cx).focus_handle();
            window.focus(&focus_handle, cx);

            // 退出前补一次同步落盘：先把 Dock 布局刷回内存配置（避免防抖窗口内
            // 退出丢掉最后一次分屏改动），再原子写入磁盘。
            let flush_state = shell.clone();
            cx.on_app_quit(move |cx| {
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

    Ok(())
}
