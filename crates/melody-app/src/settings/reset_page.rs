//! 「设置 → 重置与清理」页。
//!
//! 两组能力：
//!
//! 1. **分级重置**（每次都要经 `window.open_alert_dialog` 二次确认）：
//!    - 仅重置外观：`AppearanceSettings::default()`，同步刷新主题与窗口毛玻璃；
//!    - 仅重置布局：`LayoutSettings::default()`，同步侧栏宽度与折叠状态；
//!    - 恢复全部出厂设置：`AppConfig::default()`，同步主题 / 毛玻璃 / 侧栏宽度
//!      并立即写盘；
//! 2. **备份与清理**：检测配置目录下由「损坏配置自动备份」留下的
//!    `config.json.bak`，展示体积并支持一键清理（不存在时按钮禁用）。
//!
//! 检测与删除都是纯函数（接收配置根目录），单测基于 `tempfile::TempDir`，
//! 绝不碰真实用户目录。

use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName as AssetIcon;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _,
    WindowExt as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::{AppConfig, AppearanceSettings, CONFIG_BACKUP_FILE_NAME, SIDEBAR_WIDTH_DEFAULT};

use crate::app_state::AppState;
use crate::motion::{animated_fade, transition_id};
use crate::settings::{
    apply_appearance, hint_line, setting_row, settings_group, SidebarWidthHandler,
    SETTINGS_HINT_FONT_SIZE, SETTINGS_HINT_LINE_HEIGHT, SETTINGS_ROW_FONT_SIZE,
    SETTINGS_ROW_LINE_HEIGHT,
};

/// 残留备份的完整路径。
fn backup_path(root: &Path) -> PathBuf {
    root.join(CONFIG_BACKUP_FILE_NAME)
}

/// 残留备份的体积（字节）；文件不存在时返回 `None`。
pub fn backup_size(root: &Path) -> Option<u64> {
    let metadata = std::fs::metadata(backup_path(root)).ok()?;
    metadata.is_file().then_some(metadata.len())
}

/// 删除残留备份；返回是否真的删除了文件（不存在时 `Ok(false)`）。
pub fn remove_backup(root: &Path) -> Result<bool, String> {
    match std::fs::remove_file(backup_path(root)) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("清理残留备份失败：{error}")),
    }
}

/// 人类可读的体积文案。
fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    if bytes < 1024 {
        format!("{bytes} B")
    } else {
        format!("{:.1} KB", bytes as f64 / KB)
    }
}

/// 分级重置的作用域。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResetScope {
    /// 只恢复外观设置。
    Appearance,
    /// 只恢复布局与侧边栏设置。
    Layout,
    /// 恢复整份 `AppConfig`。
    Everything,
}

impl ResetScope {
    fn title(self) -> &'static str {
        match self {
            Self::Appearance => "仅重置外观？",
            Self::Layout => "仅重置布局？",
            Self::Everything => "恢复全部出厂设置？",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Appearance => {
                "颜色模式、主题预设、强调色、前背景色、字体与毛玻璃都会恢复默认，其他设置保持不变。"
            }
            Self::Layout => "侧栏宽度与折叠状态会恢复默认，其他设置保持不变。",
            Self::Everything => {
                "外观、布局、通知、更新与托盘在内的一切设置都会恢复出厂值，并立即写入配置文件。"
            }
        }
    }

    fn ok_text(self) -> &'static str {
        match self {
            Self::Appearance => "重置外观",
            Self::Layout => "重置布局",
            Self::Everything => "恢复出厂设置",
        }
    }
}

/// 「重置与清理」页。
pub struct ResetPage {
    app_state: Entity<AppState>,
    set_sidebar_width: SidebarWidthHandler,
    notice: Option<SharedString>,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl ResetPage {
    /// 构造页面：订阅配置变化，并接上壳层的侧栏宽度回调。
    pub fn new(
        app_state: Entity<AppState>,
        set_sidebar_width: SidebarWidthHandler,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.observe(&app_state, |_, _, cx| cx.notify());

        Self {
            app_state,
            set_sidebar_width,
            notice: None,
            error: None,
            _subscriptions: vec![subscription],
        }
    }

    fn set_notice(&mut self, message: impl Into<SharedString>) {
        self.notice = Some(message.into());
        self.error = None;
    }

    fn set_error(&mut self, message: impl Into<SharedString>) {
        self.error = Some(message.into());
        self.notice = None;
    }

    /// 弹确认框，确认后执行分级重置。
    fn confirm_reset(&mut self, scope: ResetScope, window: &mut Window, cx: &mut Context<Self>) {
        let page = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let page = page.clone();
            alert
                .confirm()
                .title(scope.title())
                .description(scope.description())
                .ok_text(scope.ok_text())
                .cancel_text("取消")
                .on_ok(move |_, window, cx| {
                    let _ = page.update(cx, |page, cx| page.apply_reset(scope, window, cx));
                    true
                })
        });
    }

    /// 执行重置：配置写回 `AppState`，视图侧同步交给壳层回调。
    fn apply_reset(&mut self, scope: ResetScope, window: &mut Window, cx: &mut Context<Self>) {
        match scope {
            ResetScope::Appearance => {
                apply_appearance(
                    &self.app_state,
                    AppearanceSettings::default(),
                    Some(&mut *window),
                    cx,
                );
                self.set_notice("已重置外观：颜色模式、预设、强调色与毛玻璃回到默认");
            }
            ResetScope::Layout => {
                self.app_state
                    .update(cx, |state, cx| state.reset_layout_settings(cx));
                (self.set_sidebar_width)(SIDEBAR_WIDTH_DEFAULT, window, cx);
                self.set_notice("已重置布局：侧栏宽度与折叠状态回到默认");
            }
            ResetScope::Everything => {
                let config = AppConfig::default();
                let appearance = config.appearance.clone();
                self.app_state
                    .update(cx, |state, cx| state.replace_config(config, cx));
                apply_appearance(&self.app_state, appearance, Some(&mut *window), cx);
                (self.set_sidebar_width)(SIDEBAR_WIDTH_DEFAULT, window, cx);
                match self.app_state.read(cx).save_now() {
                    Ok(()) => self.set_notice("已恢复全部出厂设置并写入配置文件"),
                    Err(error) => {
                        self.set_error(format!("恢复出厂设置已生效，但写入配置文件失败：{error}"));
                    }
                }
            }
        }
        cx.notify();
    }

    /// 清理残留备份。
    fn cleanup_backup(&mut self, cx: &mut Context<Self>) {
        let root = self.app_state.read(cx).config_root();
        match remove_backup(&root) {
            Ok(true) => self.set_notice("已清理 config.json.bak 残留备份"),
            Ok(false) => self.set_notice("没有需要清理的残留备份"),
            Err(message) => self.set_error(message),
        }
        cx.notify();
    }

    /// 单个重置按钮。
    fn render_reset_button(&self, scope: ResetScope, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity().downgrade();
        let button = match scope {
            ResetScope::Appearance => Button::new("reset-appearance")
                .outline()
                .small()
                .label("仅重置外观")
                .icon(Icon::new(AssetIcon::RotateCcw).size_4()),
            ResetScope::Layout => Button::new("reset-layout")
                .outline()
                .small()
                .label("仅重置布局")
                .icon(Icon::new(IconName::LayoutDashboard).size_4()),
            ResetScope::Everything => Button::new("reset-everything")
                .danger()
                .small()
                .label("恢复全部出厂设置")
                .icon(Icon::new(AssetIcon::ShieldAlert).size_4()),
        };

        button
            .tooltip(scope.ok_text())
            .on_click(move |_, window, cx| {
                let _ = view.update(cx, |view, cx| view.confirm_reset(scope, window, cx));
            })
            .into_any_element()
    }
}

impl Render for ResetPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = self.app_state.read(cx).config_root();
        let backup = backup_size(&root);
        let motion_enabled = !self.app_state.read(cx).reduce_motion();
        let muted = cx.theme().muted_foreground;
        let success = cx.theme().success;
        let warning = cx.theme().warning;
        let danger = cx.theme().danger;

        let backup_status = match backup {
            Some(bytes) => format!(
                "检测到 config.json.bak（{}），清理后不可恢复",
                format_size(bytes)
            ),
            None => "没有需要清理的残留备份".to_string(),
        };
        let backup_color = if backup.is_some() { warning } else { muted };

        let cleanup_button = {
            let view = cx.entity().downgrade();
            Button::new("reset-cleanup-backup")
                .outline()
                .small()
                .label("清理残留备份")
                .icon(Icon::new(AssetIcon::Trash).size_4())
                .disabled(backup.is_none())
                .tooltip("删除损坏配置自动留下的 config.json.bak")
                .on_click(move |_, _, cx| {
                    let _ = view.update(cx, |view, cx| view.cleanup_backup(cx));
                })
        };

        v_flex()
            .id("reset-page")
            .w_full()
            .gap(px(16.))
            .child(settings_group(
                "分级重置",
                Some("每一项操作前都会二次确认；写盘由 AppState 统一负责"),
                vec![
                    setting_row(
                        "仅重置外观",
                        "颜色模式、主题预设、强调色、前背景色、字体与毛玻璃",
                        self.render_reset_button(ResetScope::Appearance, cx),
                        cx,
                    ),
                    setting_row(
                        "仅重置布局",
                        "侧栏宽度与折叠状态",
                        self.render_reset_button(ResetScope::Layout, cx),
                        cx,
                    ),
                    setting_row(
                        "恢复全部出厂设置",
                        "外观、布局、通知、更新与托盘在内的全部设置",
                        self.render_reset_button(ResetScope::Everything, cx),
                        cx,
                    ),
                ],
                cx,
            ))
            .child(settings_group(
                "备份与清理",
                Some("配置 JSON 损坏时会被自动改名备份，避免下次启动继续读坏文件"),
                vec![setting_row(
                    "残留备份",
                    "config.json.bak 只会在检测到损坏配置时生成",
                    h_flex()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                .text_color(backup_color)
                                .child(backup_status),
                        )
                        .child(cleanup_button)
                        .into_any_element(),
                    cx,
                )],
                cx,
            ))
            .child(
                v_flex()
                    .w_full()
                    .gap(px(6.))
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(px(12.))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                                            .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                                            .child("配置目录"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                            .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                            .text_color(muted)
                                            .child("重置与清理都只作用于这个目录"),
                                    ),
                            )
                            .child(
                                div()
                                    .max_w(px(320.))
                                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                    .text_color(muted)
                                    .child(root.display().to_string()),
                            ),
                    )
                    // 操作回执统一走 `animated_fade`：文案一变才重播。
                    .when_some(self.notice.clone(), |this, message| {
                        this.child(animated_fade(
                            transition_id("reset-notice", &message, 0),
                            motion_enabled,
                            hint_line(message, success),
                        ))
                    })
                    .when_some(self.error.clone(), |this, message| {
                        this.child(animated_fade(
                            transition_id("reset-error", &message, 0),
                            motion_enabled,
                            hint_line(message, danger),
                        ))
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::{backup_size, format_size, remove_backup};
    use melody_core::CONFIG_BACKUP_FILE_NAME;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn missing_backup_reports_none_and_cleanup_is_a_no_op() -> TestResult {
        let dir = TempDir::new()?;
        assert_eq!(backup_size(dir.path()), None);
        assert!(!remove_backup(dir.path())?, "不存在时清理不应报错");
        assert_eq!(backup_size(dir.path()), None);
        Ok(())
    }

    #[test]
    fn existing_backup_is_measured_then_removed() -> TestResult {
        let dir = TempDir::new()?;
        let backup = dir.path().join(CONFIG_BACKUP_FILE_NAME);
        fs::write(&backup, b"{ broken json")?;

        let Some(size) = backup_size(dir.path()) else {
            panic!("必须检测到残留备份");
        };
        assert_eq!(size, 13, "体积必须是文件的真实字节数");
        assert_eq!(format_size(size), "13 B");
        assert_eq!(format_size(2048), "2.0 KB");

        assert!(remove_backup(dir.path())?, "首次清理必须真的删除文件");
        assert_eq!(backup_size(dir.path()), None, "清理后不能再检测到备份");
        assert!(!remove_backup(dir.path())?, "重复清理必须安全返回 false");
        Ok(())
    }

    #[test]
    fn a_directory_named_like_the_backup_is_not_treated_as_a_file() -> TestResult {
        let dir = TempDir::new()?;
        fs::create_dir(dir.path().join(CONFIG_BACKUP_FILE_NAME))?;
        assert_eq!(backup_size(dir.path()), None, "目录不能被当成残留备份文件");
        Ok(())
    }

    #[test]
    fn cleanup_only_touches_the_backup_file() -> TestResult {
        let dir = TempDir::new()?;
        let config = dir.path().join(melody_core::CONFIG_FILE_NAME);
        fs::write(&config, b"{\"version\":1}")?;
        fs::write(dir.path().join(CONFIG_BACKUP_FILE_NAME), b"{}")?;

        assert!(remove_backup(dir.path())?);
        assert!(config.exists(), "清理备份绝不能碰到 config.json 本身");
        Ok(())
    }
}
