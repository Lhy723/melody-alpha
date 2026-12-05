//! 系统通知服务（`notify-rust` + macOS `UNUserNotificationCenter`）。
//!
//! 设计要点：
//!
//! - **平台后端可替换**：[`NotificationBackend`] 把「是否打包」「权限」「投递」三个
//!   系统动作抽象出来，[`NotificationService`] 只负责策略（总开关、降级）。因此
//!   降级逻辑可以在没有 macOS 通知中心的 CI 环境里用假后端完整单测。
//! - **Bundle 环境检测**：macOS 的 `UNUserNotificationCenter` 要求进程运行在带
//!   `CFBundleIdentifier` 的 `.app` 中且至少完成 ad-hoc 签名，否则直接崩溃
//!   （`mac-usernotifications` 的 `check_bundle`）。裸 `cargo run` 必须走降级。
//! - **优雅降级**：任何不可用/失败都返回 [`NotificationDelivery::InApp`]，由 UI 层
//!   用 `gpui-component` 的 Toast 提示，绝不 `panic`。
//! - **线程模型**：`send` 内部会走到 Objective-C（`block_on_current`），因此
//!   **必须在后台线程调用**（[`NotificationService`] 是 `Send + Sync`，UI 层用
//!   `cx.background_executor().spawn`）。文档里明确写出，避免有人从渲染线程调用。

use std::{
    fmt,
    path::{Path, PathBuf},
};

use crate::config::NotificationSettings;

/// 裸二进制模式下的降级提示（与 Wave 4 文档逐字一致）。
pub const NOT_BUNDLED_HINT: &str =
    "当前为裸二进制模式，请通过 scripts/bundle-macos.sh 启动以体验系统级通知";
/// 已运行在 `.app` 中时的提示。
pub const BUNDLE_READY_HINT: &str = "已运行在 .app Bundle 中，可使用系统级通知";
/// 非 macOS 平台无需打包的提示。
pub const NO_BUNDLE_REQUIRED_HINT: &str = "当前平台的桌面通知无需 .app 打包";
/// 通知被「启用系统通知」总开关拦下时的提示。
pub const DISABLED_HINT: &str = "已关闭系统通知，本次只在应用内展示";
/// 权限被拒绝时的提示。
pub const PERMISSION_DENIED_HINT: &str =
    "系统通知权限未授予，请在「系统设置 → 通知」中允许 Melody Alpha";
/// 平台不支持时的提示。
pub const UNSUPPORTED_HINT: &str = "当前平台不支持系统通知，已回退到应用内提示";
/// 投递失败时的提示。
pub const DELIVERY_FAILED_HINT: &str = "系统通知发送失败，已回退到应用内提示";

/// 系统通知权限状态。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NotificationPermission {
    /// 尚未询问（或服务平台不提供状态）。
    #[default]
    Unknown,
    /// 已授权。
    Granted,
    /// 被用户拒绝。
    Denied,
}

impl NotificationPermission {
    /// 中文状态文案。
    pub fn title(self) -> &'static str {
        match self {
            Self::Unknown => "未确认",
            Self::Granted => "已授权",
            Self::Denied => "已拒绝",
        }
    }

    /// 配置里的 `silent` 等场景会用到：是否明确不可用。
    pub fn is_denied(self) -> bool {
        matches!(self, Self::Denied)
    }
}

/// 当前进程的 Bundle 就绪状态（设置页会原样展示）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleStatus {
    /// 平台后端名称，例如 `macOS（UNUserNotificationCenter）`。
    pub platform: &'static str,
    /// 该平台是否强制要求 `.app` 打包。
    pub requires_bundle: bool,
    /// 是否已满足打包要求。
    pub bundle_ready: bool,
    /// 推断出的 `.app` 根目录（裸二进制时为 `None`）。
    pub bundle_path: Option<PathBuf>,
    /// 面向用户的一行说明。
    pub hint: &'static str,
}

impl BundleStatus {
    /// 一行摘要，便于日志与诊断信息复用。
    pub fn summary(&self) -> String {
        format!(
            "{} · {}",
            self.platform,
            if self.bundle_ready {
                "已就绪"
            } else {
                "未就绪"
            }
        )
    }
}

/// 一条通知请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationRequest {
    /// 标题（macOS 上的 `UNNotificationContent.title`）。
    pub title: String,
    /// 副标题（可为空）。
    pub subtitle: Option<String>,
    /// 正文。
    pub body: String,
    /// 静默发送（不播放提示音）。
    pub silent: bool,
    /// 可选动作 id：用户点击通知时宿主据此激活窗口并回传插件事件。
    pub action_id: Option<String>,
}

impl NotificationRequest {
    /// 以标题 + 正文构造请求。
    pub fn new(title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            subtitle: None,
            body: body.into(),
            silent: false,
            action_id: None,
        }
    }

    /// 补上副标题。
    pub fn with_subtitle(mut self, subtitle: impl Into<String>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    /// 设置静默。
    pub fn with_silent(mut self, silent: bool) -> Self {
        self.silent = silent;
        self
    }

    /// 设置点击动作 id（非空时才启用「点击跳转」）。
    pub fn with_action_id(mut self, action_id: Option<String>) -> Self {
        self.action_id = action_id.filter(|id| !id.trim().is_empty());
        self
    }

    /// 设置页「发送测试通知」按钮使用的请求。
    pub fn test_notification() -> Self {
        Self::new(
            "Melody Alpha 测试通知",
            "如果你看到了这条横幅，说明系统通知链路已打通。",
        )
        .with_subtitle("来自「设置 → 通知」的本地测试")
    }
}

/// 通知被降级 / 跳过时的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackReason {
    /// 「启用系统通知」总开关关闭。
    Disabled,
    /// 未运行在 `.app` Bundle 中（裸 `cargo run`）。
    NotBundled,
    /// 权限被拒绝。
    PermissionDenied,
    /// 平台不支持系统通知。
    UnsupportedPlatform,
    /// 投递过程中失败。
    DeliveryFailed,
}

impl FallbackReason {
    /// 中文提示。
    pub fn hint(self) -> &'static str {
        match self {
            Self::Disabled => DISABLED_HINT,
            Self::NotBundled => NOT_BUNDLED_HINT,
            Self::PermissionDenied => PERMISSION_DENIED_HINT,
            Self::UnsupportedPlatform => UNSUPPORTED_HINT,
            Self::DeliveryFailed => DELIVERY_FAILED_HINT,
        }
    }

    /// 稳定 id（用于 UI 元素 id 与日志字段）。
    pub fn id(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::NotBundled => "not-bundled",
            Self::PermissionDenied => "permission-denied",
            Self::UnsupportedPlatform => "unsupported-platform",
            Self::DeliveryFailed => "delivery-failed",
        }
    }
}

/// 一次发送的投递结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationDelivery {
    /// 已交给系统通知中心。
    System,
    /// 回退为应用内 Toast。
    InApp(FallbackReason),
    /// 连 Toast 都不展示（总开关关闭）。
    Skipped(FallbackReason),
}

impl NotificationDelivery {
    /// 是否走了系统通知。
    pub fn is_system(self) -> bool {
        matches!(self, Self::System)
    }

    /// 是否需要在应用内补一条 Toast。
    pub fn needs_in_app_toast(self) -> bool {
        matches!(self, Self::InApp(_))
    }

    /// 降级 / 跳过原因。
    pub fn reason(self) -> Option<FallbackReason> {
        match self {
            Self::System => None,
            Self::InApp(reason) | Self::Skipped(reason) => Some(reason),
        }
    }

    /// 中文结果文案。
    pub fn title(self) -> &'static str {
        match self {
            Self::System => "已发送系统通知",
            Self::InApp(_) => "已回退为应用内提示",
            Self::Skipped(_) => "已跳过本次通知",
        }
    }
}

/// 一次发送的完整结果（含环境快照，供设置页展示）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationOutcome {
    /// 投递结果。
    pub delivery: NotificationDelivery,
    /// 发送时的 Bundle 状态。
    pub bundle: BundleStatus,
    /// 发送时的权限状态。
    pub permission: NotificationPermission,
    /// 失败细节（日志与设置页展示用）。
    pub detail: Option<String>,
}

impl NotificationOutcome {
    /// 一行中文摘要。
    pub fn summary(&self) -> String {
        match self.delivery.reason() {
            None => format!(
                "{}，权限：{}",
                self.delivery.title(),
                self.permission.title()
            ),
            Some(reason) => format!("{}：{}", self.delivery.title(), reason.hint()),
        }
    }
}

/// 通知投递错误。
#[derive(Debug, thiserror::Error)]
pub enum NotificationError {
    /// 平台不可用（例如缺少 Bundle、缺少通知服务）。
    #[error("系统通知不可用：{0}")]
    Unavailable(String),
    /// 投递失败。
    #[error("系统通知发送失败：{0}")]
    Delivery(String),
}

/// 平台通知后端。
///
/// 实现必须是 `Send + Sync`：真正的投递会被放到后台线程上执行。
pub trait NotificationBackend: Send + Sync {
    /// 平台后端名称。
    fn platform_label(&self) -> &'static str;
    /// 该平台是否强制要求 `.app` 打包。
    fn requires_bundle(&self) -> bool;
    /// 当前 Bundle 就绪状态。
    fn bundle_status(&self) -> BundleStatus;
    /// 最近一次已知的权限状态。
    fn permission(&self) -> NotificationPermission;
    /// 主动请求权限（首次会弹出系统授权弹窗，可能阻塞调用线程）。
    fn request_permission(&self) -> NotificationPermission;
    /// 真正投递一条通知（可能阻塞调用线程）。
    fn deliver(&self, request: &NotificationRequest) -> Result<(), NotificationError>;

    /// 投递并在用户点击通知时回调。
    ///
    /// 默认实现忽略回调（平台不支持动作）：至少通知本身仍然送达。
    fn deliver_with_action(
        &self,
        request: &NotificationRequest,
        _on_click: Option<Box<dyn FnOnce() + Send>>,
    ) -> Result<(), NotificationError> {
        self.deliver(request)
    }
}

/// 通知服务：策略层 + 可替换的平台后端。
pub struct NotificationService {
    backend: Box<dyn NotificationBackend>,
}

impl fmt::Debug for NotificationService {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("NotificationService")
            .field("platform", &self.backend.platform_label())
            .finish()
    }
}

impl Default for NotificationService {
    fn default() -> Self {
        Self::new()
    }
}

impl NotificationService {
    /// 使用当前平台后端构造服务。
    pub fn new() -> Self {
        Self {
            backend: platform_backend(),
        }
    }

    /// 使用自定义后端（单元测试 / 未来接入其他通知通道）。
    pub fn with_backend(backend: Box<dyn NotificationBackend>) -> Self {
        Self { backend }
    }

    /// 平台后端名称。
    pub fn platform(&self) -> &'static str {
        self.backend.platform_label()
    }

    /// 当前 Bundle 就绪状态。
    pub fn bundle_status(&self) -> BundleStatus {
        self.backend.bundle_status()
    }

    /// 最近一次已知权限（不会触发授权弹窗）。
    pub fn permission(&self) -> NotificationPermission {
        self.backend.permission()
    }

    /// 主动请求权限（首次会弹系统授权弹窗，**不要**在渲染线程调用）。
    pub fn request_permission(&self) -> NotificationPermission {
        self.backend.request_permission()
    }

    /// 按配置发送一条通知。
    ///
    /// 纯策略，不含任何 I/O 之外的副作用，因此可以用假后端单测：
    ///
    /// 1. 总开关关闭 → [`NotificationDelivery::Skipped`]；
    /// 2. 平台要求 Bundle 但未运行在 `.app` 中 → 应用内 Toast 降级；
    /// 3. 权限被拒绝 → 应用内 Toast 降级；
    /// 4. 后端返回错误 → 应用内 Toast 降级，并记录 `tracing::warn`。
    ///
    /// **必须在后台线程调用**（内部会阻塞在 Objective-C / D-Bus 上）。
    pub fn send(
        &self,
        settings: &NotificationSettings,
        request: &NotificationRequest,
    ) -> NotificationOutcome {
        self.send_with_click(settings, request, None)
    }

    /// 发送并在用户点击时回调（回调在后台线程执行，不得触碰 UI）。
    pub fn send_with_click(
        &self,
        settings: &NotificationSettings,
        request: &NotificationRequest,
        on_click: Option<Box<dyn FnOnce() + Send>>,
    ) -> NotificationOutcome {
        let bundle = self.backend.bundle_status();

        if !settings.enabled {
            return NotificationOutcome {
                delivery: NotificationDelivery::Skipped(FallbackReason::Disabled),
                bundle,
                permission: self.backend.permission(),
                detail: None,
            };
        }

        if self.backend.requires_bundle() && !bundle.bundle_ready {
            tracing::info!(
                platform = self.backend.platform_label(),
                "未运行在 .app Bundle 中，系统通知降级为应用内提示"
            );
            return NotificationOutcome {
                delivery: NotificationDelivery::InApp(FallbackReason::NotBundled),
                bundle,
                permission: self.backend.permission(),
                detail: None,
            };
        }

        let permission = self.backend.permission();
        if permission.is_denied() {
            return NotificationOutcome {
                delivery: NotificationDelivery::InApp(FallbackReason::PermissionDenied),
                bundle,
                permission,
                detail: None,
            };
        }

        let request = NotificationRequest {
            silent: request.silent || settings.silent,
            ..request.clone()
        };

        match self.backend.deliver_with_action(&request, on_click) {
            Ok(()) => {
                tracing::debug!(title = %request.title, "系统通知已投递");
                NotificationOutcome {
                    delivery: NotificationDelivery::System,
                    bundle,
                    permission,
                    detail: None,
                }
            }
            Err(error) => {
                tracing::warn!(%error, title = %request.title, "系统通知投递失败，降级为应用内提示");
                NotificationOutcome {
                    delivery: NotificationDelivery::InApp(FallbackReason::DeliveryFailed),
                    bundle,
                    permission,
                    detail: Some(error.to_string()),
                }
            }
        }
    }
}

/// 从可执行文件路径推断 `.app` Bundle 根目录。
///
/// 只认 macOS 的标准结构 `<Name>.app/Contents/MacOS/<binary>`，避免把普通目录
/// 误判成 Bundle。纯函数，便于单元测试。
pub fn bundle_path_from_exe(exe: &Path) -> Option<PathBuf> {
    let macos_dir = exe.parent()?;
    if macos_dir.file_name()? != "MacOS" {
        return None;
    }
    let contents = macos_dir.parent()?;
    if contents.file_name()? != "Contents" {
        return None;
    }
    let bundle = contents.parent()?;
    let name = bundle.file_name()?.to_string_lossy();
    if !name.ends_with(".app") || name.len() <= ".app".len() {
        return None;
    }
    Some(bundle.to_path_buf())
}

/// 当前进程所在 `.app` 的根目录。
pub fn current_bundle_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    bundle_path_from_exe(&exe)
}

/// 选择当前平台的通知后端。
fn platform_backend() -> Box<dyn NotificationBackend> {
    #[cfg(target_os = "macos")]
    {
        Box::new(macos::MacOsNotificationBackend::default())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Box::new(desktop::DesktopNotificationBackend)
    }
}

/// macOS：`notify-rust` 的 `UNUserNotificationCenter` 后端。
#[cfg(target_os = "macos")]
mod macos {
    use std::sync::atomic::{AtomicU8, Ordering};

    use super::{
        bundle_path_from_exe, current_bundle_path, BundleStatus, NotificationBackend,
        NotificationError, NotificationPermission, NotificationRequest, BUNDLE_READY_HINT,
        NOT_BUNDLED_HINT,
    };

    const PERMISSION_UNKNOWN: u8 = 0;
    const PERMISSION_GRANTED: u8 = 1;
    const PERMISSION_DENIED: u8 = 2;

    /// macOS 原生通知后端。
    #[derive(Debug, Default)]
    pub struct MacOsNotificationBackend {
        permission: AtomicU8,
    }

    impl MacOsNotificationBackend {
        fn store_permission(&self, permission: NotificationPermission) {
            let raw = match permission {
                NotificationPermission::Unknown => PERMISSION_UNKNOWN,
                NotificationPermission::Granted => PERMISSION_GRANTED,
                NotificationPermission::Denied => PERMISSION_DENIED,
            };
            self.permission.store(raw, Ordering::Relaxed);
        }
    }

    impl NotificationBackend for MacOsNotificationBackend {
        fn platform_label(&self) -> &'static str {
            "macOS（UNUserNotificationCenter）"
        }

        fn requires_bundle(&self) -> bool {
            true
        }

        fn bundle_status(&self) -> BundleStatus {
            // `check_bundle` 是 `UNUserNotificationCenter` 的硬性前置条件，
            // 直接复用官方实现，保证与真正投递时的判断完全一致。
            let bundle_ready = notify_rust::check_bundle().is_ok();
            let bundle_path = current_bundle_path().or_else(|| {
                std::env::current_exe()
                    .ok()
                    .and_then(|exe| bundle_path_from_exe(&exe))
            });
            BundleStatus {
                platform: self.platform_label(),
                requires_bundle: true,
                bundle_ready,
                bundle_path,
                hint: if bundle_ready {
                    BUNDLE_READY_HINT
                } else {
                    NOT_BUNDLED_HINT
                },
            }
        }

        fn permission(&self) -> NotificationPermission {
            match self.permission.load(Ordering::Relaxed) {
                PERMISSION_GRANTED => NotificationPermission::Granted,
                PERMISSION_DENIED => NotificationPermission::Denied,
                _ => NotificationPermission::Unknown,
            }
        }

        fn request_permission(&self) -> NotificationPermission {
            if !self.bundle_status().bundle_ready {
                // 裸二进制下调用 `request_auth_blocking` 会走到 `check_bundle`
                // 并返回错误，这里提前短路，避免无意义的系统调用。
                self.store_permission(NotificationPermission::Unknown);
                return NotificationPermission::Unknown;
            }

            match notify_rust::request_auth_blocking() {
                Ok(true) => {
                    self.store_permission(NotificationPermission::Granted);
                    NotificationPermission::Granted
                }
                Ok(false) => {
                    self.store_permission(NotificationPermission::Denied);
                    NotificationPermission::Denied
                }
                Err(error) => {
                    tracing::warn!(%error, "请求通知权限失败");
                    NotificationPermission::Unknown
                }
            }
        }

        fn deliver(&self, request: &NotificationRequest) -> Result<(), NotificationError> {
            self.deliver_with_action(request, None)
        }

        fn deliver_with_action(
            &self,
            request: &NotificationRequest,
            on_click: Option<Box<dyn FnOnce() + Send>>,
        ) -> Result<(), NotificationError> {
            use notify_rust::Notification as NativeNotification;

            let mut notification = NativeNotification::new();
            notification.summary(&request.title).body(&request.body);
            if let Some(subtitle) = request.subtitle.as_deref() {
                notification.subtitle(subtitle);
            }
            if !request.silent {
                notification.sound_name("default");
            }
            if request.action_id.is_some() {
                notification.action("default", "打开");
            }

            let handle = notification
                .show()
                .map_err(|error| NotificationError::Delivery(error.to_string()))?;
            match (on_click, request.action_id.is_some()) {
                (Some(on_click), true) => {
                    // `wait_for_action` 会阻塞到用户点击 / 关闭通知：必须离开
                    // 投递线程，否则后续通知会被一起拖住。
                    let spawned = std::thread::Builder::new()
                        .name("melody-notification-click".to_string())
                        .spawn(move || {
                            handle.wait_for_action(move |action| {
                                if action == "default" {
                                    on_click();
                                }
                            });
                        });
                    if let Err(error) = spawned {
                        tracing::warn!(%error, "启动通知点击监听线程失败");
                    }
                }
                _ => {
                    // 句柄被丢弃后通知仍然留在通知中心，这里不需要保留它。
                }
            }
            Ok(())
        }
    }
}

/// 其他桌面平台：`notify-rust` 的系统桌面通知（无需 `.app`）。
#[cfg(not(target_os = "macos"))]
mod desktop {
    use super::{
        current_bundle_path, BundleStatus, NotificationBackend, NotificationError,
        NotificationPermission, NotificationRequest, NO_BUNDLE_REQUIRED_HINT,
    };

    /// Linux / *BSD / Windows 的桌面通知后端。
    ///
    /// 无状态 unit struct：非 macOS 分支直接用包名构造，避免
    /// `clippy::default_constructed_unit_structs`（`-D warnings` 下会升级为错误）。
    #[derive(Debug, Default)]
    pub struct DesktopNotificationBackend;

    impl NotificationBackend for DesktopNotificationBackend {
        fn platform_label(&self) -> &'static str {
            if cfg!(target_os = "windows") {
                "Windows（Toast）"
            } else {
                "Linux / BSD（D-Bus）"
            }
        }

        fn requires_bundle(&self) -> bool {
            false
        }

        fn bundle_status(&self) -> BundleStatus {
            BundleStatus {
                platform: self.platform_label(),
                requires_bundle: false,
                bundle_ready: true,
                bundle_path: current_bundle_path(),
                hint: NO_BUNDLE_REQUIRED_HINT,
            }
        }

        fn permission(&self) -> NotificationPermission {
            // 这些平台没有显式的通知授权流程，桌面环境直接呈现。
            NotificationPermission::Granted
        }

        fn request_permission(&self) -> NotificationPermission {
            NotificationPermission::Granted
        }

        fn deliver(&self, request: &NotificationRequest) -> Result<(), NotificationError> {
            self.deliver_with_action(request, None)
        }

        fn deliver_with_action(
            &self,
            request: &NotificationRequest,
            on_click: Option<Box<dyn FnOnce() + Send>>,
        ) -> Result<(), NotificationError> {
            use notify_rust::Notification as NativeNotification;

            let mut notification = NativeNotification::new();
            notification.summary(&request.title).body(&request.body);
            if let Some(subtitle) = request.subtitle.as_deref() {
                notification.subtitle(subtitle);
            }
            if !request.silent {
                notification.sound_name("default");
            }
            if request.action_id.is_some() {
                notification.action("default", "打开");
            }

            let handle = notification
                .show()
                .map_err(|error| NotificationError::Delivery(error.to_string()))?;
            match (on_click, request.action_id.is_some()) {
                (Some(on_click), true) => {
                    let spawned = std::thread::Builder::new()
                        .name("melody-notification-click".to_string())
                        .spawn(move || {
                            handle.wait_for_action(move |action| {
                                if action == "default" {
                                    on_click();
                                }
                            });
                        });
                    if let Err(error) = spawned {
                        tracing::warn!(%error, "启动通知点击监听线程失败");
                    }
                }
                _ => {}
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{
        bundle_path_from_exe, FallbackReason, NotificationBackend, NotificationDelivery,
        NotificationError, NotificationPermission, NotificationRequest, NotificationService,
    };
    use crate::config::NotificationSettings;

    /// 可编程的假后端：把「Bundle 就绪 / 权限 / 投递结果」三个维度都变成输入。
    #[derive(Debug, Default)]
    struct FakeBackend {
        bundle_ready: bool,
        requires_bundle: bool,
        permission: NotificationPermission,
        fail_delivery: bool,
        delivered: std::sync::atomic::AtomicUsize,
        last_request: std::sync::Mutex<Option<NotificationRequest>>,
    }

    impl FakeBackend {
        fn bundled() -> Self {
            Self {
                bundle_ready: true,
                requires_bundle: true,
                permission: NotificationPermission::Granted,
                ..Default::default()
            }
        }

        fn delivered_count(&self) -> usize {
            self.delivered.load(std::sync::atomic::Ordering::Relaxed)
        }

        fn last_request(&self) -> Option<NotificationRequest> {
            self.last_request
                .lock()
                .ok()
                .and_then(|guard| guard.clone())
        }
    }

    impl NotificationBackend for FakeBackend {
        fn platform_label(&self) -> &'static str {
            "fake"
        }

        fn requires_bundle(&self) -> bool {
            self.requires_bundle
        }

        fn bundle_status(&self) -> super::BundleStatus {
            super::BundleStatus {
                platform: "fake",
                requires_bundle: self.requires_bundle,
                bundle_ready: self.bundle_ready,
                bundle_path: None,
                hint: "fake",
            }
        }

        fn permission(&self) -> NotificationPermission {
            self.permission
        }

        fn request_permission(&self) -> NotificationPermission {
            self.permission
        }

        fn deliver(&self, request: &NotificationRequest) -> Result<(), NotificationError> {
            if self.fail_delivery {
                return Err(NotificationError::Delivery("模拟失败".to_string()));
            }
            self.delivered
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if let Ok(mut slot) = self.last_request.lock() {
                *slot = Some(request.clone());
            }
            Ok(())
        }
    }

    #[test]
    fn bare_binary_falls_back_to_in_app_toast_instead_of_failing() {
        let backend = FakeBackend {
            bundle_ready: false,
            requires_bundle: true,
            permission: NotificationPermission::Unknown,
            ..Default::default()
        };
        let service = NotificationService::with_backend(Box::new(backend));

        let outcome = service.send(
            &NotificationSettings::default(),
            &NotificationRequest::test_notification(),
        );

        assert_eq!(
            outcome.delivery,
            NotificationDelivery::InApp(FallbackReason::NotBundled)
        );
        assert!(outcome.delivery.needs_in_app_toast());
        assert!(!outcome.delivery.is_system());
        assert_eq!(
            outcome.delivery.reason().map(FallbackReason::hint),
            Some(super::NOT_BUNDLED_HINT)
        );
        assert!(outcome.bundle.bundle_path.is_none());
        assert!(outcome.summary().contains("裸二进制"));
    }

    #[test]
    fn bundled_binary_delivers_through_system_backend() {
        let backend = std::sync::Arc::new(FakeBackend::bundled());
        let service = NotificationService::with_backend(Box::new(FakeProbe(backend.clone())));

        let outcome = service.send(
            &NotificationSettings::default(),
            &NotificationRequest::new("标题", "正文").with_subtitle("副标题"),
        );

        assert!(outcome.delivery.is_system());
        assert!(outcome.detail.is_none());
        assert_eq!(outcome.permission, NotificationPermission::Granted);
        assert_eq!(backend.delivered_count(), 1);
        assert_eq!(
            backend.last_request().and_then(|request| request.subtitle),
            Some("副标题".to_string())
        );
    }

    /// 共享同一份 [`FakeBackend`] 的探针，便于在发送后断言后端收到的请求。
    struct FakeProbe(std::sync::Arc<FakeBackend>);

    impl NotificationBackend for FakeProbe {
        fn platform_label(&self) -> &'static str {
            self.0.platform_label()
        }
        fn requires_bundle(&self) -> bool {
            self.0.requires_bundle()
        }
        fn bundle_status(&self) -> super::BundleStatus {
            self.0.bundle_status()
        }
        fn permission(&self) -> NotificationPermission {
            self.0.permission()
        }
        fn request_permission(&self) -> NotificationPermission {
            self.0.request_permission()
        }
        fn deliver(&self, request: &NotificationRequest) -> Result<(), NotificationError> {
            self.0.deliver(request)
        }
    }

    #[test]
    fn disabled_settings_skip_without_touching_backend() {
        let service = NotificationService::with_backend(Box::new(FakeBackend::bundled()));
        let settings = NotificationSettings {
            enabled: false,
            ..Default::default()
        };

        let outcome = service.send(&settings, &NotificationRequest::new("标题", "正文"));

        assert_eq!(
            outcome.delivery,
            NotificationDelivery::Skipped(FallbackReason::Disabled)
        );
        assert!(!outcome.delivery.needs_in_app_toast());
    }

    #[test]
    fn denied_permission_falls_back_to_in_app_toast() {
        let service = NotificationService::with_backend(Box::new(FakeBackend {
            permission: NotificationPermission::Denied,
            ..FakeBackend::bundled()
        }));

        let outcome = service.send(
            &NotificationSettings::default(),
            &NotificationRequest::new("标题", "正文"),
        );

        assert_eq!(
            outcome.delivery,
            NotificationDelivery::InApp(FallbackReason::PermissionDenied)
        );
    }

    #[test]
    fn delivery_errors_degrade_to_in_app_toast_with_detail() {
        let service = NotificationService::with_backend(Box::new(FakeBackend {
            fail_delivery: true,
            ..FakeBackend::bundled()
        }));

        let outcome = service.send(
            &NotificationSettings::default(),
            &NotificationRequest::new("标题", "正文"),
        );

        assert_eq!(
            outcome.delivery,
            NotificationDelivery::InApp(FallbackReason::DeliveryFailed)
        );
        assert!(outcome
            .detail
            .as_deref()
            .is_some_and(|d| d.contains("模拟失败")));
    }

    #[test]
    fn silent_setting_is_forwarded_to_backend() {
        let backend = std::sync::Arc::new(std::sync::Mutex::new(None::<NotificationRequest>));
        struct Capture(std::sync::Arc<std::sync::Mutex<Option<NotificationRequest>>>);
        impl NotificationBackend for Capture {
            fn platform_label(&self) -> &'static str {
                "capture"
            }
            fn requires_bundle(&self) -> bool {
                false
            }
            fn bundle_status(&self) -> super::BundleStatus {
                super::BundleStatus {
                    platform: "capture",
                    requires_bundle: false,
                    bundle_ready: true,
                    bundle_path: None,
                    hint: "",
                }
            }
            fn permission(&self) -> NotificationPermission {
                NotificationPermission::Granted
            }
            fn request_permission(&self) -> NotificationPermission {
                NotificationPermission::Granted
            }
            fn deliver(&self, request: &NotificationRequest) -> Result<(), NotificationError> {
                if let Ok(mut slot) = self.0.lock() {
                    *slot = Some(request.clone());
                }
                Ok(())
            }
        }

        let service = NotificationService::with_backend(Box::new(Capture(backend.clone())));
        let settings = NotificationSettings {
            silent: true,
            ..Default::default()
        };
        let _ = service.send(&settings, &NotificationRequest::new("标题", "正文"));

        let captured = backend.lock().ok().and_then(|guard| guard.clone());
        assert_eq!(captured.map(|request| request.silent), Some(true));
    }

    #[test]
    fn bundle_path_is_detected_only_for_standard_app_layout() {
        let bundled = Path::new("/Applications/Melody Alpha.app/Contents/MacOS/melody-app");
        assert_eq!(
            bundle_path_from_exe(bundled),
            Some(Path::new("/Applications/Melody Alpha.app").to_path_buf())
        );

        let bare = Path::new("/Users/dev/melody-alpha/target/debug/melody-app");
        assert_eq!(bundle_path_from_exe(bare), None);

        // 结构不完整（缺少 Contents）时不能误判。
        let incomplete = Path::new("/tmp/Melody.app/MacOS/melody-app");
        assert_eq!(bundle_path_from_exe(incomplete), None);

        // 名字里出现 .app 但不是 Bundle 根目录。
        let lookalike = Path::new("/tmp/x.app/Contents/MacOS/melody-app");
        assert_eq!(
            bundle_path_from_exe(lookalike),
            Some(Path::new("/tmp/x.app").to_path_buf())
        );
    }
}
