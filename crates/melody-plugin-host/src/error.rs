//! 插件宿主错误类型：管理器级错误、运行状态与 Host API 调用错误。

use melody_core::plugin::{BusError, PluginError};
use melody_plugin_api::{SettingsError, UiEventError, ViewError};

/// 插件管理器错误。
///
/// 约定：任何一条错误都只描述「某个插件为什么失败」，宿主据此把该插件标成
/// [`PluginStatus::Faulted`] 并保留 `to_string()` 给 UI；绝不代表宿主整体不可用。
#[derive(Debug, thiserror::Error)]
pub enum PluginHostError {
    /// 未发现的插件 id。
    #[error("未找到插件：`{0}`")]
    UnknownPlugin(String),
    /// 插件未启用却请求了只有运行态才能做的事。
    #[error("插件未启用：`{0}`")]
    NotRunning(String),
    /// 后端实现出错（WASM 校验失败、trap、超时、导出缺失……）。
    #[error("插件后端错误：{0}")]
    Backend(String),
    /// 核心层错误（扫描 / 设置读写 / 授权路径）。
    #[error(transparent)]
    Core(#[from] PluginError),
    /// 设置 Schema 错误。
    #[error(transparent)]
    Settings(#[from] SettingsError),
    /// 视图协议错误。
    #[error(transparent)]
    View(#[from] ViewError),
    /// 能力总线错误。
    #[error(transparent)]
    Bus(#[from] BusError),
    /// 事件协议错误。
    #[error(transparent)]
    Event(#[from] UiEventError),
}

/// 插件运行状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginStatus {
    /// 未启用（或已停用）。
    Disabled,
    /// 启动中：请求已投递，等待后端异步返回首帧视图。
    Starting,
    /// 运行中，可以渲染视图与响应事件。
    Running,
    /// 加载/运行失败。宿主保留错误原因，UI 显示「重新加载」。
    Faulted {
        /// 面向用户的失败原因。
        reason: String,
    },
}

impl PluginStatus {
    /// 中文状态标签（插件管理页的徽章文案）。
    pub fn label(&self) -> &'static str {
        match self {
            Self::Disabled => "未启用",
            Self::Starting => "启动中",
            Self::Running => "运行中",
            Self::Faulted { .. } => "异常",
        }
    }

    /// 稳定 id 片段（元素 id / 测试用）。
    pub fn key(&self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Faulted { .. } => "faulted",
        }
    }

    /// 是否处于运行状态。
    pub fn is_running(&self) -> bool {
        matches!(self, Self::Running)
    }

    /// 失败原因（非 `Faulted` 为 `None`）。
    pub fn fault_reason(&self) -> Option<&str> {
        match self {
            Self::Faulted { reason } => Some(reason),
            Self::Disabled | Self::Starting | Self::Running => None,
        }
    }
}

/// Host API 调用错误。
///
/// 这些错误全部发生在**沙箱内部**：插件通过 `host:*` 导入发起请求，宿主校验
/// 失败后把错误编码成 `{"ok":false,"code":…}` 的 JSON 信封回传，插件可以自行
/// 处理；宿主不会因此崩溃，也不会把插件标成 `Faulted`（权限拒绝是预期行为）。
#[derive(Debug, thiserror::Error)]
pub enum HostApiError {
    /// 缺少对应权限声明。
    #[error("插件未声明 `{capability}` 权限")]
    PermissionDenied {
        /// 被拒绝的能力（`host:fs` 等）。
        capability: &'static str,
    },
    /// `http_domains` 白名单拒绝。
    #[error("HTTP 域名不在白名单内：`{0}`")]
    DomainNotAllowed(String),
    /// 插件没有可用的授权目录。
    #[error("插件未授权任何目录：请在「设置 → 插件」里选择 Path 设置项")]
    NoAuthorizedRoot,
    /// 授权根目录下标越界。
    #[error("授权目录下标越界：{0}")]
    UnknownRoot(usize),
    /// 路径被 `resolve_authorized_path` 拒绝（穿越 / symlink 逃逸等）。
    #[error("路径被拒绝：{0}")]
    Path(String),
    /// 键值存储错误。
    #[error("键值存储错误：{0}")]
    Kv(String),
    /// HTTP 请求 / 队列错误。
    #[error("HTTP 请求错误：{0}")]
    Http(String),
    /// 能力总线错误。
    #[error(transparent)]
    Bus(#[from] BusError),
    /// 请求 JSON 非法（缺字段、类型不符、超长）。
    #[error("请求格式非法：{0}")]
    BadRequest(String),
    /// 插件实例正在执行中，拒绝重入（防止 `A → bus → A` 自锁）。
    #[error("插件正在执行中，拒绝重入调用")]
    Reentrant,
    /// 插件尚未启动，无法使用需要运行态的能力。
    #[error("插件未处于运行态")]
    NotRunning,
    /// 单次调用已超过墙钟预算（在宿主导入处提前熔断）。
    #[error("单次插件调用超过墙钟预算（已超出 {0:?}），已停止继续执行宿主导入")]
    Timeout(std::time::Duration),
    /// 内部锁中毒（某次 panic 留下），绝不重试。
    #[error("插件宿主内部锁已中毒")]
    LockPoisoned,
    /// 其他细化错误。
    #[error("{0}")]
    Other(String),
}

impl HostApiError {
    /// 稳定错误码（回传给插件的 JSON 信封里的 `code` 字段）。
    pub fn code(&self) -> &'static str {
        match self {
            Self::PermissionDenied { .. } => "permission_denied",
            Self::DomainNotAllowed(_) => "domain_not_allowed",
            Self::NoAuthorizedRoot => "no_authorized_root",
            Self::UnknownRoot(_) => "unknown_root",
            Self::Path(_) => "path_rejected",
            Self::Kv(_) => "kv_error",
            Self::Http(_) => "http_error",
            Self::Bus(_) => "bus_error",
            Self::BadRequest(_) => "bad_request",
            Self::Reentrant => "reentrant",
            Self::NotRunning => "not_running",
            Self::Timeout(_) => "timeout",
            Self::LockPoisoned => "lock_poisoned",
            Self::Other(_) => "error",
        }
    }
}
