//! 「设置 → 配置导入导出」页。
//!
//! 三个分组：
//!
//! 1. **配置文件**：`config.json` 的完整路径与配置版本，支持「复制路径」与
//!    「在系统文件管理器中显示」（后台线程拉起 `open -R` / `explorer /select,`，
//!    绝不阻塞渲染线程；按钮文案按平台显示「在访达中显示」/「在资源管理器中显示」）；
//! 2. **导出配置**：一键把当前完整配置序列化成美化 JSON 复制到剪贴板；
//! 3. **导入配置**：粘贴完整 JSON → [`parse_and_normalize_config`] 先校验并
//!    钳制越界字段，非法输入只显示中文提示，**绝不**动现有配置。
//!
//! 视图层只读 [`AppState`] 的快照，写盘仍然由 `AppState` 统一负责。

use std::{
    path::Path,
    sync::mpsc::{self, TryRecvError},
    time::Duration,
};

use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    clipboard::Clipboard,
    h_flex,
    input::{Textarea, TextareaState},
    v_flex, ActiveTheme as _, Icon, IconName, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::AppConfig;

use crate::app_state::AppState;
use crate::motion::{animated_fade, transition_id};
use crate::settings::{
    apply_appearance, hint_line, setting_row, setting_row_stacked, settings_group,
    SETTINGS_HINT_FONT_SIZE, SETTINGS_HINT_LINE_HEIGHT, SETTINGS_ROW_FONT_SIZE,
    SETTINGS_ROW_LINE_HEIGHT,
};

/// 后台「在文件管理器中显示」结果的轮询间隔。
const REVEAL_POLL_INTERVAL: Duration = Duration::from_millis(30);

/// 「在系统文件管理器中显示」的按钮文案（按平台显示系统叫法）。
#[cfg(target_os = "macos")]
pub const REVEAL_LABEL: &str = "在访达中显示";
#[cfg(target_os = "windows")]
pub const REVEAL_LABEL: &str = "在资源管理器中显示";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub const REVEAL_LABEL: &str = "在文件管理器中显示";

/// 定位成功的回执文案。
#[cfg(target_os = "macos")]
pub const REVEAL_SUCCESS: &str = "已在访达中定位配置文件";
#[cfg(target_os = "windows")]
pub const REVEAL_SUCCESS: &str = "已在资源管理器中定位配置文件";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub const REVEAL_SUCCESS: &str = "已在文件管理器中定位配置文件";

/// Windows 资源管理器「选中这个文件」的命令行参数：`/select,<path>`。
///
/// `/select,` 与路径之间**不能**有空格，否则 explorer 会把路径当成另一个
/// 待打开的目录。路径一律加双引号：`C:\\Users\\Melody Name\\config.json`
/// 这类带空格的路径不加引号会被 explorer 拆成两段参数。
///
/// 纯函数：不涉及子进程，因此在任何平台（包含 macOS 开发机）都能直接单测。
// macOS 上这条分支不参与编译，函数只被 Windows 分支与单测使用。
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn explorer_select_arg(path: &Path) -> String {
    format!("/select,\"{}\"", path.display())
}

/// 校验并归一一段完整配置 JSON。
///
/// 纯函数：合法 JSON 先反序列化再 [`AppConfig::normalize`]（越界字段自动钳制），
/// 非法 JSON 只返回中文错误串。导入页先跑这里，失败时现有配置一个字节都不动。
pub fn parse_and_normalize_config(json: &str) -> Result<AppConfig, String> {
    if json.trim().is_empty() {
        return Err("请先粘贴要导入的完整配置 JSON".to_string());
    }
    let mut config: AppConfig =
        serde_json::from_str(json).map_err(|error| format!("配置 JSON 无法解析：{error}"))?;
    config.normalize();
    Ok(config)
}

/// 在系统文件管理器里定位配置文件。
///
/// macOS 用 `open -R` 在访达中选中文件，Windows 用
/// `explorer /select,<path>` 在资源管理器中选中文件；两者的退出码都不可靠
/// （`explorer.exe` 成功时也经常返回 1），因此只把「进程拉不起来」当失败，
/// 并把失败原因翻成中文。调用方统一放到后台线程执行（macOS 的 `open -R`
/// 会阻塞到子进程退出）。
fn reveal_in_file_manager(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        match std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .status()
        {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err(format!("「{REVEAL_LABEL}」调用失败（退出码 {status}）")),
            Err(error) => Err(format!("无法调用 open：{error}")),
        }
    }
    #[cfg(target_os = "windows")]
    {
        // `explorer.exe` 成功时也常以 1 退出，退出码在这里不能当判据。
        std::process::Command::new("explorer")
            .arg(explorer_select_arg(path))
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("无法调用 explorer：{error}"))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = path;
        Err(format!("当前平台暂不支持「{REVEAL_LABEL}」"))
    }
}

/// 「配置导入导出」页。
pub struct ConfigIoPage {
    app_state: Entity<AppState>,
    import_json: Entity<TextareaState>,
    error: Option<SharedString>,
    notice: Option<SharedString>,
    reveal_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl ConfigIoPage {
    /// 构造页面并订阅配置变化。
    pub fn new(app_state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let import_json = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(r#"{"version":1,"appearance":{…},"layout":{…}}"#)
        });
        let subscription = cx.observe(&app_state, |_, _, cx| cx.notify());

        Self {
            app_state,
            import_json,
            error: None,
            notice: None,
            reveal_task: None,
            _subscriptions: vec![subscription],
        }
    }

    /// 校验并导入整份配置；非法输入不破坏现有配置。
    fn import_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.import_json.read(cx).value().to_string();
        match parse_and_normalize_config(&raw) {
            Ok(config) => {
                let appearance = config.appearance.clone();
                self.app_state
                    .update(cx, |state, cx| state.replace_config(config, cx));
                // 统一收口：写 `AppState`（已替换）+ 刷新组件主题与窗口毛玻璃。
                apply_appearance(&self.app_state, appearance, Some(&mut *window), cx);
                self.error = None;
                self.notice = Some(SharedString::from(
                    "已导入配置：外观、布局与通知等设置已立即生效",
                ));
            }
            Err(message) => {
                self.error = Some(SharedString::from(message));
                self.notice = None;
            }
        }
        cx.notify();
    }

    /// 在访达中显示配置文件（后台线程执行，结果回推提示）。
    fn reveal_config(&mut self, cx: &mut Context<Self>) {
        let path = self.app_state.read(cx).config_path();
        let (sender, receiver) = mpsc::channel::<Result<(), String>>();
        cx.background_executor()
            .spawn(async move {
                let _ = sender.send(reveal_in_file_manager(&path));
            })
            .detach();

        self.reveal_task = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(REVEAL_POLL_INTERVAL).await;
            match receiver.try_recv() {
                Ok(Ok(())) => {
                    let _ = this.update(cx, |page, cx| {
                        page.error = None;
                        page.notice = Some(SharedString::from(REVEAL_SUCCESS));
                        cx.notify();
                    });
                    break;
                }
                Ok(Err(message)) => {
                    let _ = this.update(cx, |page, cx| {
                        page.notice = None;
                        page.error = Some(SharedString::from(message));
                        cx.notify();
                    });
                    break;
                }
                Err(TryRecvError::Empty) => continue,
                Err(TryRecvError::Disconnected) => {
                    let _ = this.update(cx, |page, cx| {
                        page.notice = None;
                        page.error = Some(SharedString::from(format!(
                            "「{REVEAL_LABEL}」任务意外退出"
                        )));
                        cx.notify();
                    });
                    break;
                }
            }
        }));
    }

    /// 配置文件信息组。
    fn render_file_group(
        &self,
        path_text: SharedString,
        root_text: SharedString,
        version: u32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;

        let copy_path = Clipboard::new("config-copy-path")
            .value(path_text.clone())
            .small()
            .label("复制路径")
            .tooltip("复制 config.json 的完整路径")
            .accessibility_label("复制配置文件路径");

        let reveal = {
            let page = cx.entity().downgrade();
            Button::new("config-reveal-in-finder")
                .outline()
                .small()
                .label(REVEAL_LABEL)
                .icon(Icon::new(IconName::FolderOpen).size_4())
                .tooltip(format!(
                    "{REVEAL_LABEL}：在系统文件管理器中选中 config.json"
                ))
                .on_click(move |_, _, cx| {
                    let _ = page.update(cx, |page, cx| page.reveal_config(cx));
                })
        };

        settings_group(
            "配置文件",
            Some("所有设置都保存在这一个 JSON 文件里，可直接备份或迁移到另一台机器"),
            vec![
                setting_row_stacked(
                    "config.json 路径",
                    "导入导出都以这个文件为准",
                    v_flex()
                        .w_full()
                        .gap(px(8.))
                        .child(
                            div()
                                .w_full()
                                .px(px(10.))
                                .py(px(6.))
                                .rounded(px(8.))
                                .bg(theme.muted.alpha(if theme.mode.is_dark() {
                                    0.35
                                } else {
                                    0.45
                                }))
                                .border_1()
                                .border_color(theme.border.alpha(0.55))
                                .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                .text_color(theme.foreground)
                                .child(path_text),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap(px(8.))
                                .child(copy_path)
                                .child(reveal),
                        )
                        .into_any_element(),
                    cx,
                ),
                setting_row(
                    "配置版本",
                    "对应 config.json 的 version 字段",
                    div()
                        .text_size(px(SETTINGS_ROW_FONT_SIZE))
                        .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                        .child(format!("v{version}"))
                        .into_any_element(),
                    cx,
                ),
                setting_row(
                    "配置目录",
                    "同目录下还会出现临时文件与损坏备份",
                    div()
                        .max_w(px(320.))
                        .text_size(px(SETTINGS_HINT_FONT_SIZE))
                        .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                        .text_color(muted)
                        .child(root_text)
                        .into_any_element(),
                    cx,
                ),
            ],
            cx,
        )
    }

    /// 导出分组。
    fn render_export_group(&self, config_json: SharedString, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;

        let copy_json = Clipboard::new("config-copy-json")
            .value(config_json)
            .small()
            .label("复制完整配置 JSON")
            .tooltip("把当前全部配置以美化 JSON 复制到剪贴板")
            .accessibility_label("复制完整配置 JSON");

        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                            .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                            .child("导出配置"),
                    )
                    .child(
                        div()
                            .text_size(px(SETTINGS_HINT_FONT_SIZE))
                            .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                            .text_color(muted)
                            .child("复制得到的 JSON 可以直接粘贴到另一台机器的「导入配置」"),
                    ),
            )
            .child(div().flex_shrink_0().child(copy_json))
            .into_any_element()
    }

    /// 导入分组。
    fn render_import_group(&self, motion_enabled: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;

        let import_button = {
            let page = cx.entity().downgrade();
            Button::new("config-import-apply")
                .primary()
                .small()
                .label("校验并导入")
                .on_click(move |_, window, cx| {
                    let _ = page.update(cx, |page, cx| page.import_config(window, cx));
                })
        };

        v_flex()
            .w_full()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(SETTINGS_ROW_FONT_SIZE))
                    .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                    .child("导入配置"),
            )
            .child(
                div()
                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                    .text_color(muted)
                    .child(
                        "粘贴「复制完整配置 JSON」得到的内容；越界字段会自动钳制，非法 JSON 不会改动现有配置",
                    ),
            )
            .child(
                Textarea::new(&self.import_json)
                    .h(px(150.))
                    .accessibility_id("config-import-json"),
            )
            .when_some(self.error.clone(), |this, message| {
                this.child(animated_fade(
                    transition_id("config-io-error", &message, 0),
                    motion_enabled,
                    hint_line(message, theme.danger),
                ))
            })
            .when_some(self.notice.clone(), |this, message| {
                this.child(animated_fade(
                    transition_id("config-io-notice", &message, 0),
                    motion_enabled,
                    hint_line(message, theme.success),
                ))
            })
            .child(h_flex().w_full().justify_end().child(import_button))
            .into_any_element()
    }
}

impl Render for ConfigIoPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let snapshot = self.app_state.read(cx).config_snapshot();
        let path_text =
            SharedString::from(self.app_state.read(cx).config_path().display().to_string());
        let root_text =
            SharedString::from(self.app_state.read(cx).config_root().display().to_string());
        let config_json = SharedString::from(
            serde_json::to_string_pretty(&snapshot)
                .unwrap_or_else(|error| format!("配置序列化失败：{error}")),
        );
        let version = snapshot.version;
        let motion_enabled = !self.app_state.read(cx).reduce_motion();

        v_flex()
            .id("config-io-page")
            .w_full()
            .gap(px(16.))
            .child(self.render_file_group(path_text, root_text, version, cx))
            .child(settings_group(
                "导出",
                Some("把当前配置完整复制出来备份"),
                vec![self.render_export_group(config_json, cx)],
                cx,
            ))
            .child(settings_group(
                "导入",
                Some("用一段 JSON 整体替换当前配置"),
                vec![self.render_import_group(motion_enabled, cx)],
                cx,
            ))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{explorer_select_arg, parse_and_normalize_config, REVEAL_LABEL, REVEAL_SUCCESS};
    use melody_core::{
        AppConfig, SIDEBAR_OPACITY_MAX, SIDEBAR_OPACITY_MIN, SIDEBAR_WIDTH_MAX, SIDEBAR_WIDTH_MIN,
    };

    #[test]
    fn explorer_select_argument_targets_the_exact_file() {
        // `/select,` 与路径之间不能有空格，否则 explorer 会把路径当成另一个目录。
        let plain = explorer_select_arg(Path::new(r"C:\Users\melody\config.json"));
        assert_eq!(plain, "/select,\"C:\\Users\\melody\\config.json\"");
        assert!(
            plain.starts_with("/select,") && !plain.starts_with("/select, "),
            "/select, 与路径之间不能有空格：{plain}"
        );

        // 带空格的路径必须整体加引号，否则会被 explorer 拆成两段参数。
        let spaced = explorer_select_arg(Path::new(r"C:\Users\Melody Alpha\config.json"));
        assert_eq!(spaced, "/select,\"C:\\Users\\Melody Alpha\\config.json\"");
        assert!(
            spaced.matches('"').count() == 2,
            "路径必须恰好被一对双引号包住：{spaced}"
        );

        // 非 Windows 路径也能构造参数（纯函数，不读平台）。
        assert_eq!(
            explorer_select_arg(Path::new("/tmp/melody/config.json")),
            "/select,\"/tmp/melody/config.json\""
        );
    }

    #[test]
    fn reveal_copy_is_localized_per_platform() {
        // 按钮与回执文案必须说的是**当前平台**的文件管理器名字。
        assert!(!REVEAL_LABEL.trim().is_empty());
        assert!(!REVEAL_SUCCESS.trim().is_empty());
        if cfg!(target_os = "macos") {
            assert_eq!(REVEAL_LABEL, "在访达中显示");
            assert!(REVEAL_SUCCESS.contains("访达"));
        }
        if cfg!(target_os = "windows") {
            assert_eq!(REVEAL_LABEL, "在资源管理器中显示");
            assert!(REVEAL_SUCCESS.contains("资源管理器"));
        }
    }

    #[test]
    fn valid_json_imports_every_group() {
        let json = r##"{
            "version": 1,
            "appearance": {"mode": "Dark", "preset": "ocean", "sidebar_opacity": 0.66},
            "layout": {"sidebar_width": 300.0, "sidebar_collapsed": true, "view_mode": "Grid"},
            "notifications": {"enabled": false},
            "tray": {"enabled": false, "close_to_tray": false}
        }"##;

        let config = match parse_and_normalize_config(json) {
            Ok(config) => config,
            Err(error) => panic!("合法 JSON 必须导入成功：{error}"),
        };
        assert_eq!(config.appearance.preset, "ocean");
        assert_eq!(config.appearance.mode, melody_core::ThemeMode::Dark);
        assert!(config.layout.sidebar_collapsed);
        assert_eq!(config.layout.view_mode, melody_core::ContentViewMode::Grid);
        assert!(!config.notifications.enabled);
        assert!(!config.tray.enabled);
        assert!(!config.tray.close_to_tray);
    }

    #[test]
    fn out_of_range_fields_are_clamped_instead_of_persisted() {
        let json = r##"{
            "version": 0,
            "appearance": {"sidebar_opacity": 0.1, "preset": "no-such-preset"},
            "layout": {"sidebar_width": 9999.0},
            "updater": {"channel": "nightly"}
        }"##;

        let config = match parse_and_normalize_config(json) {
            Ok(config) => config,
            Err(error) => panic!("越界值必须被钳制而不是拒绝：{error}"),
        };
        assert!(
            (config.layout.sidebar_width - SIDEBAR_WIDTH_MAX).abs() < f32::EPSILON,
            "宽度必须钳到上限"
        );
        assert!(
            (SIDEBAR_OPACITY_MIN..=SIDEBAR_OPACITY_MAX)
                .contains(&config.appearance.sidebar_opacity),
            "透明度必须钳到合法区间"
        );
        assert_eq!(config.appearance.preset, "default", "未知预设回退默认");
        assert_eq!(config.updater.channel, "stable", "未知通道回退稳定版");
        assert_eq!(
            config.version,
            melody_core::CONFIG_VERSION,
            "版本 0 回退当前版本"
        );

        // 反向越界同样被钳制。
        let narrow = match parse_and_normalize_config(r#"{"layout":{"sidebar_width":1.0}}"#) {
            Ok(config) => config,
            Err(error) => panic!("合法 JSON 必须导入成功：{error}"),
        };
        assert!((narrow.layout.sidebar_width - SIDEBAR_WIDTH_MIN).abs() < f32::EPSILON);
    }

    #[test]
    fn corrupted_json_is_rejected_and_leaves_the_defaults_untouched() {
        let defaults = AppConfig::default();

        for broken in [
            "",
            "   ",
            "{",
            "not json at all",
            r#"{"layout":{"sidebar_width":"宽"}}"#,
            r#"{"layout":{"unknown_field":1},"appearance":7}"#,
        ] {
            let result = parse_and_normalize_config(broken);
            assert!(result.is_err(), "非法输入必须被拒绝：{broken}");
            let message = result.err().unwrap_or_default();
            assert!(!message.is_empty(), "拒绝时必须给出中文提示");
        }

        // 上面所有失败都没有副作用：默认配置仍然是干净的。
        assert_eq!(AppConfig::default(), defaults);
    }
}
