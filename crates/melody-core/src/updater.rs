//! 自动更新服务：状态机 + 可切换后端。
//!
//! **平台红线**：macOS 的 app 是 `.app` 目录包，不能像 Windows 那样原地替换单个
//! 可执行文件，因此这里**不使用** `self_update` 这类「替换单二进制」的方案。当前
//! 提供两套后端，由 Cargo feature 与 `MELODY_UPDATER` 环境变量共同决定：
//!
//! | feature | 后端 | 用途 |
//! | :--- | :--- | :--- |
//! | `mock-updater`（默认） | [`mock::MockUpdater`] | 读取本地 JSON Appcast，离线走通 `Checking → Available → Downloading → ReadyToRestart` |
//! | `updater-velopack` | [`velopack::VelopackUpdater`] | 生产后端，[Velopack](https://docs.velopack.io/getting-started/rust) 1.2.x Rust SDK（macOS + Windows 跨平台） |
//! | 两者都关 | [`PlaceholderUpdater`] | 只回报「当前已是最新版本」的退化实现，保证 UI 永远有可用状态 |
//!
//! 所有网络/磁盘 I/O 都在 [`UpdaterService`] 的方法内同步完成，调用方（`melody-app`）
//! 负责把它们放到后台线程上，绝不在渲染线程阻塞。

use serde::{Deserialize, Serialize};

use crate::config::UpdaterSettings;

/// 「已是最新版本」的标准文案。
pub const UP_TO_DATE_MESSAGE: &str = "当前已是最新版本";
/// 当前编译进来的版本号。
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
/// 环境变量：强制指定更新后端（例如打包后用 `MELODY_UPDATER=mock` 演示 Mock 流程）。
pub const BACKEND_ENV: &str = "MELODY_UPDATER";
/// 环境变量：覆盖 Mock Appcast 文件路径。
pub const MOCK_APPCAST_ENV: &str = "MELODY_MOCK_APPCAST";
/// 环境变量：覆盖生产更新源地址。
pub const UPDATE_FEED_ENV: &str = "MELODY_UPDATE_FEED";

/// 更新通道。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum UpdateChannel {
    /// 稳定版。
    #[default]
    Stable,
    /// 测试版。
    Beta,
}

impl UpdateChannel {
    /// 全部通道（UI 顺序即此顺序）。
    pub const ALL: [Self; 2] = [Self::Stable, Self::Beta];

    /// 持久化 id（写进 `UpdaterSettings::channel`）。
    pub fn id(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
        }
    }

    /// 中文标题。
    pub fn title(self) -> &'static str {
        match self {
            Self::Stable => "稳定版 Stable",
            Self::Beta => "测试版 Beta",
        }
    }

    /// 从持久化 id 解析；未知值返回 `None`。
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_lowercase().as_str() {
            "stable" => Some(Self::Stable),
            "beta" => Some(Self::Beta),
            _ => None,
        }
    }
}

/// 一个可用版本的信息（更新日志弹窗与状态文案共用）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseInfo {
    /// 版本号，例如 `0.2.0`。
    pub version: String,
    /// 更新日志（Markdown 原文，UI 以纯文本行渲染）。
    #[serde(default)]
    pub notes: String,
    /// 发布日期（展示用字符串，缺失则显示「未知」）。
    #[serde(default)]
    pub published_at: Option<String>,
    /// 安装包字节数（0 表示未知）。
    #[serde(default)]
    pub size_bytes: u64,
    /// 安装包地址（Mock 后端用于展示，不真的下载）。
    #[serde(default)]
    pub download_url: Option<String>,
    /// 所属通道 id。
    #[serde(default = "default_channel_id")]
    pub channel: String,
}

fn default_channel_id() -> String {
    UpdateChannel::Stable.id().to_string()
}

impl ReleaseInfo {
    /// 以版本号 + 更新日志构造。
    pub fn new(version: impl Into<String>, notes: impl Into<String>) -> Self {
        Self {
            version: version.into(),
            notes: notes.into(),
            published_at: None,
            size_bytes: 0,
            download_url: None,
            channel: default_channel_id(),
        }
    }

    /// 通道枚举。
    pub fn channel_kind(&self) -> UpdateChannel {
        UpdateChannel::from_id(&self.channel).unwrap_or_default()
    }

    /// 人类可读的体积，例如 `48.2 MB`；未知时返回 `未知体积`。
    pub fn size_label(&self) -> String {
        if self.size_bytes == 0 {
            return "未知体积".to_string();
        }
        format!("{:.1} MB", self.size_bytes as f64 / (1024.0 * 1024.0))
    }

    /// 更新日志的非空行（用于 Dialog 逐行渲染）。
    pub fn note_lines(&self) -> Vec<String> {
        let lines = self
            .notes
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(|line| line.trim_start_matches(['-', '*', '#']).trim().to_string())
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>();

        if lines.is_empty() {
            vec!["该版本未提供更新说明".to_string()]
        } else {
            lines
        }
    }
}

/// 更新检查 / 下载的状态机。
#[derive(Debug, Clone, Default, PartialEq)]
pub enum UpdateState {
    /// 尚未检查（或用户主动复位）。
    #[default]
    Idle,
    /// 正在检查。
    Checking,
    /// 已是最新版本。
    UpToDate {
        /// 展示给用户的文案。
        message: String,
    },
    /// 有新版本可用。
    Available(ReleaseInfo),
    /// 正在下载安装包（`progress` 为 0.0..=1.0）。
    Downloading {
        /// 下载进度。
        progress: f32,
    },
    /// 安装包已就绪，等待重启安装。
    ReadyToRestart(ReleaseInfo),
    /// 检查 / 下载 / 安装失败。
    Error(String),
}

impl UpdateState {
    /// 启动时的初始状态：显示「当前已是最新版本」。
    pub fn initial() -> Self {
        Self::UpToDate {
            message: UP_TO_DATE_MESSAGE.to_string(),
        }
    }

    /// 状态机允许的跃迁表。
    ///
    /// 显式白名单而不是「什么都行」，保证后台任务乱序回推时不会出现
    /// 「未检查就直接 ReadyToRestart」这类不可能状态。
    pub fn can_transition_to(&self, next: &Self) -> bool {
        use UpdateState::{
            Available, Checking, Downloading, Error, Idle, ReadyToRestart, UpToDate,
        };

        match (self, next) {
            // 复位：任何状态都可以回到 Idle（例如切换通道后重来）。
            (_, Idle) => true,
            // 开始检查。
            (Idle | UpToDate { .. } | Available(_) | ReadyToRestart(_) | Error(_), Checking) => {
                true
            }
            // 检查结果。
            (Checking, UpToDate { .. } | Available(_) | Error(_)) => true,
            // 没检查就点「下载」、重复失败等场景：空闲态都可能直接报错。
            (Idle | UpToDate { .. } | Available(_) | Error(_), Error(_)) => true,
            // 下载。
            (Available(_), Downloading { .. }) => true,
            // 下载进度（同一状态的连续更新）。
            (Downloading { .. }, Downloading { .. }) => true,
            // 下载结束。
            (Downloading { .. }, ReadyToRestart(_) | Error(_)) => true,
            // 安装：成功（Mock 模拟）或失败。
            (ReadyToRestart(_), UpToDate { .. } | Error(_)) => true,
            _ => false,
        }
    }

    /// 状态文案。
    pub fn message(&self) -> String {
        match self {
            Self::Idle => "尚未检查更新".to_string(),
            Self::Checking => "正在检查更新…".to_string(),
            Self::UpToDate { message } => message.clone(),
            Self::Available(release) => {
                format!("发现新版本 {}（{}）", release.version, release.size_label())
            }
            Self::Downloading { progress } => {
                format!(
                    "正在下载更新… {}%",
                    (progress.clamp(0., 1.) * 100.).round() as i32
                )
            }
            Self::ReadyToRestart(release) => {
                format!("新版本 {} 已准备就绪，重启后完成安装", release.version)
            }
            Self::Error(message) => format!("更新失败：{message}"),
        }
    }

    /// 是否处于检查中（用于禁用按钮）。
    pub fn is_checking(&self) -> bool {
        matches!(self, Self::Checking)
    }

    /// 是否处于检查或下载中（后台任务运行期间禁止重复触发）。
    pub fn is_busy(&self) -> bool {
        matches!(self, Self::Checking | Self::Downloading { .. })
    }

    /// 下载进度（0.0..=1.0）。
    pub fn progress(&self) -> Option<f32> {
        match self {
            Self::Downloading { progress } => Some(progress.clamp(0., 1.)),
            _ => None,
        }
    }

    /// 是否值得为用户弹一条 Toast（发现新版本 / 就绪 / 出错）。
    pub fn toast_message(&self) -> Option<String> {
        match self {
            Self::Available(_) | Self::ReadyToRestart(_) | Self::Error(_) => Some(self.message()),
            _ => None,
        }
    }
}

/// 自动更新服务抽象。
///
/// 所有方法都是阻塞的（网络 / 磁盘 / 进程重启），调用方必须放到后台线程。
pub trait UpdaterService: Send {
    /// 后端名称（展示在关于页，便于验收时确认跑的是哪个后端）。
    fn backend_name(&self) -> &'static str;

    /// 当前状态。
    fn state(&self) -> &UpdateState;

    /// 当前可用版本（若有）。
    fn release(&self) -> Option<&ReleaseInfo>;

    /// 当前通道。
    fn channel(&self) -> UpdateChannel;

    /// 切换通道（会复位状态机到 `Idle`）。
    fn set_channel(&mut self, channel: UpdateChannel);

    /// 检查更新，返回检查后的状态。
    fn check_for_updates(&mut self) -> UpdateState;

    /// 下载并准备安装包，`progress` 会被 0.0→1.0 多次回推。
    fn download_and_prepare(&mut self, progress: &mut dyn FnMut(f32)) -> UpdateState;

    /// 重启并应用更新，返回最终状态（真实后端通常直接退出进程）。
    fn restart_to_install(&mut self) -> UpdateState;
}

/// 按 feature / 环境变量选择后端。
///
/// `MELODY_UPDATER=mock` 可以强制使用 Mock 后端——打包成 `.app` 后演示更新流程
/// 时不需要真实 CDN 与签名包。
pub fn create_updater(settings: &UpdaterSettings) -> Box<dyn UpdaterService> {
    let prefer_mock = std::env::var(BACKEND_ENV)
        .map(|value| value.trim().eq_ignore_ascii_case("mock"))
        .unwrap_or(false);

    build_backend(settings.channel_kind(), prefer_mock)
}

/// 两个后端都编译进来时：生产后端优先，环境变量可切换到 Mock。
#[cfg(feature = "updater-velopack")]
fn build_backend(channel: UpdateChannel, prefer_mock: bool) -> Box<dyn UpdaterService> {
    #[cfg(feature = "mock-updater")]
    if prefer_mock {
        return Box::new(mock::MockUpdater::new(channel));
    }
    let _ = prefer_mock;
    Box::new(velopack::VelopackUpdater::new(channel))
}

/// 只有 Mock 后端时（开发期默认）。
#[cfg(all(feature = "mock-updater", not(feature = "updater-velopack")))]
fn build_backend(channel: UpdateChannel, _prefer_mock: bool) -> Box<dyn UpdaterService> {
    Box::new(mock::MockUpdater::new(channel))
}

/// 只有生产后端时。
#[cfg(all(feature = "updater-velopack", not(feature = "mock-updater")))]
fn build_backend(channel: UpdateChannel, _prefer_mock: bool) -> Box<dyn UpdaterService> {
    Box::new(velopack::VelopackUpdater::new(channel))
}

/// 两个后端都关闭时：退化实现。
#[cfg(not(any(feature = "mock-updater", feature = "updater-velopack")))]
fn build_backend(channel: UpdateChannel, _prefer_mock: bool) -> Box<dyn UpdaterService> {
    Box::new(PlaceholderUpdater::new(channel))
}

/// 生产后端的启动钩子：[`velopack::VelopackApp`] 必须在任何 UI / 配置加载之前运行，
/// 否则 `vpk` 安装/更新过程中的 `--veloapp-*` 参数不会被处理。
#[cfg(feature = "updater-velopack")]
pub fn bootstrap_velopack() {
    // 注意：这里必须走子模块转发。`updater.rs` 里声明了同名子模块 `velopack`，
    // 直接写 `velopack::VelopackApp` 会被解析成本地模块而不是外部 crate。
    velopack::bootstrap();
}

/// 未启用生产后端时是空操作（Mock / 占位后端不需要启动钩子）。
#[cfg(not(feature = "updater-velopack"))]
pub fn bootstrap_velopack() {}

/// 退化实现：永远返回「当前已是最新版本」。
///
/// 只在两个更新后端 feature 都关闭时使用，保证 UI 与单测始终有实现可依赖。
#[derive(Debug, Clone)]
pub struct PlaceholderUpdater {
    state: UpdateState,
    channel: UpdateChannel,
}

impl PlaceholderUpdater {
    /// 创建占位服务，初始状态为「当前已是最新版本」。
    pub fn new(channel: UpdateChannel) -> Self {
        Self {
            state: UpdateState::initial(),
            channel,
        }
    }
}

impl UpdaterService for PlaceholderUpdater {
    fn backend_name(&self) -> &'static str {
        "placeholder"
    }

    fn state(&self) -> &UpdateState {
        &self.state
    }

    fn release(&self) -> Option<&ReleaseInfo> {
        None
    }

    fn channel(&self) -> UpdateChannel {
        self.channel
    }

    fn set_channel(&mut self, channel: UpdateChannel) {
        if self.channel == channel {
            return;
        }
        self.channel = channel;
        self.state = UpdateState::Idle;
    }

    fn check_for_updates(&mut self) -> UpdateState {
        self.state = UpdateState::initial();
        self.state.clone()
    }

    fn download_and_prepare(&mut self, _progress: &mut dyn FnMut(f32)) -> UpdateState {
        self.state = UpdateState::Error("当前构建未启用任何更新后端".to_string());
        self.state.clone()
    }

    fn restart_to_install(&mut self) -> UpdateState {
        self.state.clone()
    }
}

/// 语义化版本比较所需的数字段。
fn version_segments(version: &str) -> Vec<u64> {
    version
        .trim()
        .trim_start_matches('v')
        .split(['.', '-', '+'])
        .map(|segment| {
            segment
                .chars()
                .take_while(|character| character.is_ascii_digit())
                .collect::<String>()
        })
        .map(|digits| digits.parse::<u64>().unwrap_or(0))
        .collect()
}

/// 判断 `candidate` 是否比 `current` 新（只比较数字段，忽略预发布后缀）。
///
/// 版本号来自 feed，格式不可控，因此这里绝不允许解析失败，退化策略是「数字段
/// 缺失按 0 处理」——`0.1` 与 `0.1.0` 视为同一版本。
pub fn is_newer_version(candidate: &str, current: &str) -> bool {
    let candidate = version_segments(candidate);
    let current = version_segments(current);
    let length = candidate.len().max(current.len());

    for index in 0..length {
        let left = candidate.get(index).copied().unwrap_or(0);
        let right = current.get(index).copied().unwrap_or(0);
        if left != right {
            return left > right;
        }
    }
    false
}

#[cfg(feature = "mock-updater")]
pub mod mock;
#[cfg(feature = "updater-velopack")]
pub mod velopack;

#[cfg(test)]
mod tests {
    use super::{
        is_newer_version, PlaceholderUpdater, ReleaseInfo, UpdateChannel, UpdateState,
        UpdaterService, CURRENT_VERSION, UP_TO_DATE_MESSAGE,
    };

    fn available() -> ReleaseInfo {
        ReleaseInfo::new("9.9.9", "- 新增托盘\n- 修复通知")
    }

    #[test]
    fn legal_transitions_are_allowed() {
        let initial = UpdateState::initial();
        assert!(initial.can_transition_to(&UpdateState::Checking));
        assert!(UpdateState::Checking.can_transition_to(&UpdateState::Available(available())));
        assert!(
            UpdateState::Checking.can_transition_to(&UpdateState::UpToDate {
                message: UP_TO_DATE_MESSAGE.to_string()
            })
        );
        assert!(UpdateState::Available(available())
            .can_transition_to(&UpdateState::Downloading { progress: 0.0 }));
        assert!(UpdateState::Downloading { progress: 0.2 }
            .can_transition_to(&UpdateState::Downloading { progress: 0.4 }));
        assert!(UpdateState::Downloading { progress: 1.0 }
            .can_transition_to(&UpdateState::ReadyToRestart(available())));
        assert!(UpdateState::ReadyToRestart(available())
            .can_transition_to(&UpdateState::Error("安装失败".to_string())));
        assert!(UpdateState::ReadyToRestart(available()).can_transition_to(
            &UpdateState::UpToDate {
                message: "已模拟完成更新".to_string()
            }
        ));
        assert!(UpdateState::Error("x".to_string()).can_transition_to(&UpdateState::Checking));
        // 没检查就点「下载」→ 允许落到错误态，而不是静默卡住。
        assert!(UpdateState::UpToDate {
            message: "已是最新".to_string()
        }
        .can_transition_to(&UpdateState::Error("没有可用版本".to_string())));
        // 任何状态都能复位。
        assert!(UpdateState::ReadyToRestart(available()).can_transition_to(&UpdateState::Idle));
    }

    #[test]
    fn illegal_transitions_are_rejected() {
        // 没检查就直接下载。
        assert!(!UpdateState::Idle.can_transition_to(&UpdateState::Downloading { progress: 0.0 }));
        // 没检查就直接就绪。
        assert!(!UpdateState::Idle.can_transition_to(&UpdateState::ReadyToRestart(available())));
        // 已是最新版本时不可能出现「待安装」。
        assert!(!UpdateState::UpToDate {
            message: UP_TO_DATE_MESSAGE.to_string()
        }
        .can_transition_to(&UpdateState::ReadyToRestart(available())));
        // 检查中不能直接跳到下载。
        assert!(
            !UpdateState::Checking.can_transition_to(&UpdateState::Downloading { progress: 0.0 })
        );
        // 下载失败后不能直接变成「已就绪」。
        assert!(!UpdateState::Error("网络错误".to_string())
            .can_transition_to(&UpdateState::ReadyToRestart(available())));
        // 下载完成后不能再回退到「发现新版本」。
        assert!(!UpdateState::ReadyToRestart(available())
            .can_transition_to(&UpdateState::Available(available())));
    }

    #[test]
    fn state_messages_are_chinese_and_carry_progress() {
        assert_eq!(UpdateState::Idle.message(), "尚未检查更新");
        assert_eq!(UpdateState::Checking.message(), "正在检查更新…");
        assert!(UpdateState::UpToDate {
            message: UP_TO_DATE_MESSAGE.to_string()
        }
        .message()
        .contains("最新版本"));
        assert!(UpdateState::Available(available())
            .message()
            .contains("9.9.9"));
        let downloading = UpdateState::Downloading { progress: 0.42 };
        assert!(downloading.message().contains("42%"));
        assert_eq!(downloading.progress(), Some(0.42));
        assert!(downloading.is_busy());
        assert!(!UpdateState::Idle.is_busy());
        assert!(UpdateState::Error("超时".to_string())
            .message()
            .contains("超时"));
    }

    #[test]
    fn channel_ids_roundtrip_and_fall_back_to_stable() {
        assert_eq!(UpdateChannel::default(), UpdateChannel::Stable);
        for channel in UpdateChannel::ALL {
            assert_eq!(UpdateChannel::from_id(channel.id()), Some(channel));
            assert!(!channel.title().is_empty());
        }
        assert_eq!(UpdateChannel::from_id("nightly"), None);
        assert_eq!(UpdateChannel::from_id(" BETA "), Some(UpdateChannel::Beta));
    }

    #[test]
    fn version_comparison_handles_noisy_feeds() {
        assert!(is_newer_version("0.2.0", CURRENT_VERSION));
        assert!(!is_newer_version(CURRENT_VERSION, CURRENT_VERSION));
        assert!(is_newer_version("v1.0.0", "0.9.9"));
        assert!(is_newer_version("1.0", "0.9.9"));
        assert!(!is_newer_version("1.0", "1.0.0"));
        assert!(!is_newer_version("0.1.0-beta", "0.1.0"));
        assert!(is_newer_version("0.10.0", "0.9.0"));
        assert!(!is_newer_version("garbage", "0.1.0"));
    }

    #[test]
    fn release_info_formats_size_and_notes() {
        let mut release = available();
        release.size_bytes = 50 * 1024 * 1024;
        assert_eq!(release.size_label(), "50.0 MB");
        assert_eq!(release.channel_kind(), UpdateChannel::Stable);

        let lines = release.note_lines();
        assert_eq!(lines, vec!["新增托盘", "修复通知"]);

        let empty = ReleaseInfo::new("1.0.0", "");
        assert_eq!(empty.note_lines(), vec!["该版本未提供更新说明"]);
        assert_eq!(ReleaseInfo::new("1.0.0", "").size_label(), "未知体积");
    }

    #[test]
    fn placeholder_updater_reports_up_to_date_and_refuses_download() {
        let mut updater = PlaceholderUpdater::new(UpdateChannel::Stable);
        assert_eq!(updater.backend_name(), "placeholder");
        assert_eq!(updater.state().message(), UP_TO_DATE_MESSAGE);

        let state = updater.check_for_updates();
        assert_eq!(state, UpdateState::initial());
        assert!(!state.is_checking());

        let mut steps = Vec::new();
        let state = updater.download_and_prepare(&mut |progress| steps.push(progress));
        assert!(matches!(state, UpdateState::Error(_)));
        assert!(steps.is_empty());

        updater.set_channel(UpdateChannel::Beta);
        assert_eq!(updater.channel(), UpdateChannel::Beta);
        assert_eq!(*updater.state(), UpdateState::Idle);
    }
}
