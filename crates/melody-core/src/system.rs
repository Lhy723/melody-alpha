//! 跨平台系统能力（纯安全 Rust，无 `unsafe`）：
//!
//! - 开机自启（macOS LaunchAgent plist / Windows HKCU Run / Linux XDG `.desktop`）；
//! - macOS 系统权限状态检测（完全磁盘访问无弹窗探测、辅助功能显式检测、打开系统设置隐私页）。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// macOS LaunchAgent 标识（与打包 Bundle ID 一致）。
pub const LAUNCH_AGENT_LABEL: &str = "dev.melody.alpha";

/// 系统级偏好（开机自启、防休眠、全局唤起热键与 Computer Use 预备开关）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SystemSettings {
    /// 是否开机自动启动。
    pub open_at_login: bool,
    /// 是否防止系统空闲休眠（macOS 走 `caffeinate -i -w <pid>`）。
    pub prevent_sleep: bool,
    /// 全局唤起主窗口的热键（例如 `"Alt+Space"` / `"Super+Shift+Space"`；`None` 表示关闭）。
    pub global_toggle_shortcut: Option<String>,
    /// Computer Use 预备开关（仅记录授权意愿；键鼠注入引擎暂未内置）。
    pub computer_use_enabled: bool,
}

impl SystemSettings {
    /// 清洗非法 / 空白热键串。
    pub fn sanitize(&mut self) {
        self.global_toggle_shortcut = self
            .global_toggle_shortcut
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 64)
            .map(str::to_string);
    }
}

/// 预设的全局唤起主窗口热键（避免与系统常用组合键冲突）。
pub const GLOBAL_TOGGLE_PRESETS: [(&str, Option<&str>); 4] = [
    ("关闭", None),
    ("⌥Space", Some("Alt+Space")),
    ("⌘⇧Space", Some("Super+Shift+Space")),
    ("⌃⇧M", Some("Control+Shift+KeyM")),
];

/// 系统权限类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemPermissionKind {
    /// 辅助功能（Accessibility）。
    Accessibility,
    /// 屏幕录制（Screen Recording）。
    ScreenRecording,
    /// 完全磁盘访问（Full Disk Access）。
    FullDiskAccess,
}

impl SystemPermissionKind {
    /// 全部可检测的权限（按 Kettu 顺序）。
    pub const ALL: [Self; 3] = [
        Self::Accessibility,
        Self::ScreenRecording,
        Self::FullDiskAccess,
    ];

    /// 中文标题。
    pub fn title(self) -> &'static str {
        match self {
            Self::Accessibility => "辅助功能",
            Self::ScreenRecording => "屏幕录制",
            Self::FullDiskAccess => "完全磁盘访问",
        }
    }

    /// 简短用途说明。
    pub fn description(self) -> &'static str {
        match self {
            Self::Accessibility => "用于读取窗口结构与桌面自动化操作",
            Self::ScreenRecording => "用于捕获屏幕与窗口预览",
            Self::FullDiskAccess => "用于访问受系统保护的本地目录与配置",
        }
    }

    /// 对应的 macOS 系统设置隐私页 URL。
    pub fn settings_url(self) -> Option<&'static str> {
        if cfg!(target_os = "macos") {
            Some(match self {
                Self::Accessibility => {
                    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
                }
                Self::ScreenRecording => {
                    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
                }
                Self::FullDiskAccess => {
                    "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"
                }
            })
        } else {
            None
        }
    }
}

/// 权限检测状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionState {
    /// 已授权。
    Granted,
    /// 未授权。
    Denied,
    /// 需要用户手动检测或在系统设置中确认（避免无意弹出系统授权框）。
    NeedsManualCheck,
    /// 当前平台不适用。
    Unsupported,
}

impl PermissionState {
    /// 中文状态文案。
    pub fn label(self) -> &'static str {
        match self {
            Self::Granted => "已授权",
            Self::Denied => "未授权",
            Self::NeedsManualCheck => "待确认",
            Self::Unsupported => "不适用",
        }
    }
}

/// 单项权限状态快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemPermissionStatus {
    /// 权限类型。
    pub kind: SystemPermissionKind,
    /// 当前状态。
    pub state: PermissionState,
    /// 补充说明（如受限原因或平台差异）。
    pub detail: String,
}

/// 转义 XML 文本内容，避免路径包含 `&` / `<` 等字符时生成损坏 plist。
pub fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// 生成 macOS LaunchAgent plist 内容。
pub fn launch_agent_plist(exe_path: &Path) -> String {
    let exe = escape_xml(&exe_path.display().to_string());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LAUNCH_AGENT_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>
"#
    )
}

/// 生成 Linux XDG autostart `.desktop` 文件内容。
pub fn linux_autostart_desktop(exe_path: &Path) -> String {
    let exe = exe_path.display().to_string().replace('"', "\\\"");
    format!(
        "[Desktop Entry]\nType=Application\nName=Melody Alpha\nExec=\"{exe}\"\nX-GNOME-Autostart-enabled=true\n"
    )
}

/// 当前平台是否支持纯安全 Rust 开机自启配置。
pub fn open_at_login_supported() -> bool {
    cfg!(any(
        target_os = "macos",
        target_os = "windows",
        target_os = "linux"
    ))
}

#[cfg(target_os = "macos")]
fn autostart_file_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(
        PathBuf::from(home)
            .join("Library")
            .join("LaunchAgents")
            .join(format!("{LAUNCH_AGENT_LABEL}.plist")),
    )
}

#[cfg(target_os = "linux")]
fn autostart_file_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("autostart").join("melody-alpha.desktop"))
}

/// 将 LaunchAgent / `.desktop` 写入指定路径（供单元测试复用）。
pub fn write_autostart_file(path: &Path, contents: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建自启目录失败：{e}"))?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, contents).map_err(|e| format!("写入自启配置失败：{e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("更新自启配置失败：{e}")
    })
}

/// 读取当前操作系统中真实的开机自启状态。
pub fn is_open_at_login_enabled() -> bool {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        autostart_file_path().is_some_and(|path| path.is_file())
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("reg")
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                "/v",
                "Melody Alpha",
            ])
            .output()
            .is_ok_and(|out| out.status.success())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        false
    }
}

/// 开启或关闭开机自启（同步执行，建议在用户点击后触发）。
pub fn set_open_at_login(enabled: bool) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let path = autostart_file_path().ok_or_else(|| "无法定位 LaunchAgents 目录".to_string())?;
        if enabled {
            let exe =
                std::env::current_exe().map_err(|e| format!("无法获取当前可执行文件路径：{e}"))?;
            write_autostart_file(&path, &launch_agent_plist(&exe))
        } else {
            match std::fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(format!("移除 LaunchAgent 失败：{e}")),
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        let path = autostart_file_path().ok_or_else(|| "无法定位 autostart 目录".to_string())?;
        if enabled {
            let exe =
                std::env::current_exe().map_err(|e| format!("无法获取当前可执行文件路径：{e}"))?;
            write_autostart_file(&path, &linux_autostart_desktop(&exe))
        } else {
            match std::fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(format!("移除自启项失败：{e}")),
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        if enabled {
            let exe =
                std::env::current_exe().map_err(|e| format!("无法获取当前可执行文件路径：{e}"))?;
            let status = std::process::Command::new("reg")
                .args([
                    "add",
                    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                    "/v",
                    "Melody Alpha",
                    "/t",
                    "REG_SZ",
                    "/d",
                    &format!("\"{}\"", exe.display()),
                    "/f",
                ])
                .status()
                .map_err(|e| format!("调用 reg.exe 失败：{e}"))?;
            if status.success() {
                Ok(())
            } else {
                Err("写入开机自启注册表项失败".to_string())
            }
        } else {
            let status = std::process::Command::new("reg")
                .args([
                    "delete",
                    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                    "/v",
                    "Melody Alpha",
                    "/f",
                ])
                .status()
                .map_err(|e| format!("调用 reg.exe 失败：{e}"))?;
            if status.success() {
                Ok(())
            } else {
                // 不存在时也视作已关闭。
                Ok(())
            }
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = enabled;
        Err("当前平台暂不支持开机自启".to_string())
    }
}

/// 无弹窗探测「完全磁盘访问」权限（仅在 macOS 有效）。
pub fn check_full_disk_access() -> PermissionState {
    #[cfg(target_os = "macos")]
    {
        let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
            return PermissionState::NeedsManualCheck;
        };
        let probes = [
            home.join("Library/Application Support/com.apple.TCC/TCC.db"),
            home.join("Library/Safari/Bookmarks.plist"),
            home.join("Library/Mail"),
        ];
        let mut saw_denied = false;
        for probe in probes {
            match std::fs::metadata(&probe) {
                Ok(_) => {
                    // `metadata` 有时不受 TCC 限制，再试一次实际打开/列目录。
                    let opened = if probe.is_dir() {
                        std::fs::read_dir(&probe).map(|_| ())
                    } else {
                        std::fs::File::open(&probe).map(|_| ())
                    };
                    match opened {
                        Ok(()) => return PermissionState::Granted,
                        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                            saw_denied = true;
                        }
                        Err(_) => {}
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    saw_denied = true;
                }
                Err(_) => {}
            }
        }
        if saw_denied {
            PermissionState::Denied
        } else {
            PermissionState::NeedsManualCheck
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        PermissionState::Unsupported
    }
}

/// 显式探测「辅助功能」权限（仅用户点击「检测」时调用，避免冷启动弹出授权框）。
pub fn check_accessibility_interactive() -> PermissionState {
    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("/usr/bin/osascript")
            .args([
                "-e",
                "tell application \"System Events\" to get name of first process",
            ])
            .output();
        match output {
            Ok(out) if out.status.success() => PermissionState::Granted,
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr).to_lowercase();
                if stderr.contains("not allowed assistive access")
                    || stderr.contains("-25211")
                    || stderr.contains("1002")
                {
                    PermissionState::Denied
                } else {
                    PermissionState::NeedsManualCheck
                }
            }
            Err(_) => PermissionState::NeedsManualCheck,
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        PermissionState::Unsupported
    }
}

/// 无弹窗获取全部系统权限状态快照。
pub fn check_system_permissions_non_invasive() -> Vec<SystemPermissionStatus> {
    if !cfg!(target_os = "macos") {
        return SystemPermissionKind::ALL
            .into_iter()
            .map(|kind| SystemPermissionStatus {
                kind,
                state: PermissionState::Unsupported,
                detail: "仅 macOS 需要系统隐私授权".to_string(),
            })
            .collect();
    }

    vec![
        SystemPermissionStatus {
            kind: SystemPermissionKind::Accessibility,
            state: PermissionState::NeedsManualCheck,
            detail: "点击右侧「检测」可发起检测（可能触发系统提示）".to_string(),
        },
        SystemPermissionStatus {
            kind: SystemPermissionKind::ScreenRecording,
            state: PermissionState::NeedsManualCheck,
            detail: "无 `unsafe` API 时无法静默预检，请点击「打开系统设置」确认".to_string(),
        },
        {
            let state = check_full_disk_access();
            let detail = match state {
                PermissionState::Granted => "已可读取受 TCC 保护的用户目录".to_string(),
                PermissionState::Denied => "访问受保护目录被系统拒绝".to_string(),
                _ => "未命中常见受保护路径，请在系统设置中核对".to_string(),
            };
            SystemPermissionStatus {
                kind: SystemPermissionKind::FullDiskAccess,
                state,
                detail,
            }
        },
    ]
}

/// 打开对应的 macOS 系统设置隐私面板。
pub fn open_system_permission_settings(kind: SystemPermissionKind) -> Result<(), String> {
    let url = kind
        .settings_url()
        .ok_or_else(|| "当前平台无需打开 macOS 隐私设置".to_string())?;
    let status = std::process::Command::new("/usr/bin/open")
        .arg(url)
        .status()
        .map_err(|e| format!("无法打开系统设置：{e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("打开系统设置返回异常状态".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_escape_and_plist_generation_handle_special_chars() {
        let exe = Path::new("/Applications/Melody & Alpha.app/Contents/MacOS/melody-app");
        let plist = launch_agent_plist(exe);
        assert!(plist.contains(LAUNCH_AGENT_LABEL));
        assert!(plist.contains("Melody &amp; Alpha.app"));
        assert!(plist.contains("<true/>"));
    }

    #[test]
    fn autostart_file_round_trips_in_temp_dir() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let path = dir.path().join("LaunchAgents/dev.melody.alpha.plist");
        let content = launch_agent_plist(Path::new("/usr/local/bin/melody-app"));
        write_autostart_file(&path, &content)?;
        let read = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
        assert_eq!(read, content);
        Ok(())
    }

    #[test]
    fn system_settings_sanitizes_blank_shortcut() {
        let mut settings = SystemSettings {
            global_toggle_shortcut: Some("   ".to_string()),
            ..Default::default()
        };
        settings.sanitize();
        assert_eq!(settings.global_toggle_shortcut, None);
    }
}
