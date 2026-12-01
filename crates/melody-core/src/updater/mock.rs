//! 本地离线更新后端（`mock-updater` feature）。
//!
//! 读取一份本地 JSON Appcast 描述文件（默认内置 `assets/mock-appcast.json`，
//! 可用 `MELODY_MOCK_APPCAST=<path>` 覆盖），完整模拟
//! `Idle → Checking → Available → Downloading(0%→100%) → ReadyToRestart`
//! 的交互闭环。它不触网、不落盘、不重启进程，因此在没有公证证书与线上 CDN 的
//! 环境下也能完整验收更新 UI 与状态机。

use std::{path::PathBuf, time::Duration};

use serde::{Deserialize, Serialize};

use super::{
    is_newer_version, ReleaseInfo, UpdateChannel, UpdateState, UpdaterService, CURRENT_VERSION,
    MOCK_APPCAST_ENV, UP_TO_DATE_MESSAGE,
};

/// 内置示例 Appcast（编译期嵌入，保证裸二进制也有 feed 可读）。
pub const EMBEDDED_APPCAST: &str = include_str!("../../../../assets/mock-appcast.json");

/// Mock Appcast 解析错误。
#[derive(Debug, thiserror::Error)]
pub enum MockFeedError {
    /// JSON 反序列化失败。
    #[error("解析 Mock Appcast 失败：{0}")]
    Parse(#[from] serde_json::Error),
}

/// 一份 Mock Appcast：可包含多个通道的多个版本。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MockFeed {
    /// feed 生成时间（展示用）。
    pub generated_at: Option<String>,
    /// 全部可用版本。
    pub releases: Vec<ReleaseInfo>,
}

impl MockFeed {
    /// 解析 JSON。
    pub fn parse(json: &str) -> Result<Self, MockFeedError> {
        Ok(serde_json::from_str(json)?)
    }

    /// 该通道下版本号最高的条目。
    pub fn latest_for(&self, channel: UpdateChannel) -> Option<&ReleaseInfo> {
        self.releases
            .iter()
            .filter(|release| release.channel_kind() == channel)
            .fold(
                None,
                |current: Option<&ReleaseInfo>, release| match current {
                    Some(current) if !is_newer_version(&release.version, &current.version) => {
                        Some(current)
                    }
                    _ => Some(release),
                },
            )
    }
}

/// Mock Appcast 的来源，用于在关于页说明「feed 从哪来」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedSource {
    /// 环境变量指定的本地文件。
    File(PathBuf),
    /// 内置示例。
    Embedded,
}

impl FeedSource {
    /// 中文说明。
    pub fn label(&self) -> String {
        match self {
            Self::File(path) => format!("本地 Appcast：{}", path.display()),
            Self::Embedded => "内置示例 Appcast（assets/mock-appcast.json）".to_string(),
        }
    }
}

/// 默认的本地 Appcast 搜索路径（打包后位于 `.app/Contents/Resources`）。
pub fn default_appcast_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(path) = std::env::var_os(MOCK_APPCAST_ENV) {
        if !path.is_empty() {
            paths.push(PathBuf::from(path));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            paths.push(dir.join("mock-appcast.json"));
            // `.app/Contents/MacOS/binary` → `.app/Contents/Resources/mock-appcast.json`
            if let Some(contents) = dir.parent() {
                paths.push(contents.join("Resources").join("mock-appcast.json"));
            }
        }
    }
    paths
}

/// 读取 Mock Appcast：优先本地文件，失败回退到内置示例。
///
/// 任何失败都只记录日志并降级，绝不 panic。
pub fn load_feed() -> (MockFeed, FeedSource) {
    for path in default_appcast_paths() {
        match std::fs::read_to_string(&path) {
            Ok(text) => match MockFeed::parse(&text) {
                Ok(feed) => {
                    tracing::debug!(path = %path.display(), "已载入本地 Mock Appcast");
                    return (feed, FeedSource::File(path));
                }
                Err(error) => {
                    tracing::warn!(%error, path = %path.display(), "Mock Appcast 解析失败，改用内置示例")
                }
            },
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(%error, path = %path.display(), "读取 Mock Appcast 失败");
                }
            }
        }
    }

    match MockFeed::parse(EMBEDDED_APPCAST) {
        Ok(feed) => (feed, FeedSource::Embedded),
        Err(error) => {
            // 内置 JSON 是编译期常量，正常不会失败；这里仍然只降级不 panic。
            tracing::error!(%error, "内置 Mock Appcast 解析失败");
            (MockFeed::default(), FeedSource::Embedded)
        }
    }
}

/// 离线 Mock 更新后端。
pub struct MockUpdater {
    channel: UpdateChannel,
    feed: MockFeed,
    source: FeedSource,
    state: UpdateState,
    release: Option<ReleaseInfo>,
    current_version: String,
    step_delay: Duration,
    steps: u32,
}

impl std::fmt::Debug for MockUpdater {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MockUpdater")
            .field("channel", &self.channel)
            .field("state", &self.state)
            .field("current_version", &self.current_version)
            .finish()
    }
}

impl MockUpdater {
    /// 使用本地/内置 Appcast 构造后端。
    pub fn new(channel: UpdateChannel) -> Self {
        let (feed, source) = load_feed();
        Self {
            channel,
            feed,
            source,
            state: UpdateState::initial(),
            release: None,
            current_version: CURRENT_VERSION.to_string(),
            step_delay: Duration::from_millis(45),
            steps: 20,
        }
    }

    /// 用给定 feed 构造（单元测试 / 演示用）。
    pub fn with_feed(
        channel: UpdateChannel,
        feed: MockFeed,
        source: FeedSource,
        current_version: impl Into<String>,
    ) -> Self {
        Self {
            channel,
            feed,
            source,
            state: UpdateState::initial(),
            release: None,
            current_version: current_version.into(),
            step_delay: Duration::ZERO,
            steps: 4,
        }
    }

    /// 调整每步下载耗时与步数。
    pub fn with_download_profile(mut self, steps: u32, step_delay: Duration) -> Self {
        self.steps = steps.max(1);
        self.step_delay = step_delay;
        self
    }

    /// Appcast 来源。
    pub fn feed_source(&self) -> &FeedSource {
        &self.source
    }

    /// 应用一次状态跃迁：非法跃迁只记录日志并保持原状态。
    fn apply(&mut self, next: UpdateState) -> UpdateState {
        if !self.state.can_transition_to(&next) {
            tracing::warn!(
                from = ?self.state,
                to = ?next,
                "Mock 更新状态机的非法跃迁已被忽略"
            );
            return self.state.clone();
        }
        self.state = next;
        self.state.clone()
    }

    /// 可用的版本信息（`Available` / `ReadyToRestart` 之外为 `None`）。
    fn set_release(&mut self, release: Option<ReleaseInfo>) {
        self.release = release;
    }
}

impl UpdaterService for MockUpdater {
    fn backend_name(&self) -> &'static str {
        "mock-updater"
    }

    fn state(&self) -> &UpdateState {
        &self.state
    }

    fn release(&self) -> Option<&ReleaseInfo> {
        self.release.as_ref()
    }

    fn channel(&self) -> UpdateChannel {
        self.channel
    }

    fn set_channel(&mut self, channel: UpdateChannel) {
        if self.channel == channel {
            return;
        }
        self.channel = channel;
        self.set_release(None);
        self.state = UpdateState::Idle;
    }

    fn check_for_updates(&mut self) -> UpdateState {
        self.apply(UpdateState::Checking);

        let latest = self.feed.latest_for(self.channel).cloned();
        let next = match latest {
            Some(release) if is_newer_version(&release.version, &self.current_version) => {
                self.set_release(Some(release.clone()));
                UpdateState::Available(release)
            }
            Some(_) | None => {
                self.set_release(None);
                UpdateState::UpToDate {
                    message: if self.channel == UpdateChannel::Stable {
                        UP_TO_DATE_MESSAGE.to_string()
                    } else {
                        format!("{}（{} 通道）", UP_TO_DATE_MESSAGE, self.channel.title())
                    },
                }
            }
        };

        self.apply(next)
    }

    fn download_and_prepare(&mut self, progress: &mut dyn FnMut(f32)) -> UpdateState {
        let Some(release) = self.release.clone() else {
            return self.apply(UpdateState::Error(
                "请先检查更新，或当前没有可用版本".to_string(),
            ));
        };

        self.apply(UpdateState::Downloading { progress: 0.0 });
        if !matches!(self.state, UpdateState::Downloading { .. }) {
            // 状态机不接受该跃迁（例如上一轮还在检查中），直接返回当前状态。
            return self.state.clone();
        }

        for step in 1..=self.steps {
            if !self.step_delay.is_zero() {
                std::thread::sleep(self.step_delay);
            }
            let ratio = step as f32 / self.steps as f32;
            progress(ratio);
            self.state = UpdateState::Downloading { progress: ratio };
        }

        tracing::info!(version = %release.version, "Mock 更新包已准备就绪（未真正下载）");
        self.apply(UpdateState::ReadyToRestart(release))
    }

    fn restart_to_install(&mut self) -> UpdateState {
        match &self.state {
            UpdateState::ReadyToRestart(release) => {
                tracing::info!(
                    version = %release.version,
                    "Mock 后端不会重启应用，已模拟完成安装"
                );
            }
            _ => return self.state.clone(),
        }

        self.set_release(None);
        self.apply(UpdateState::UpToDate {
            message: "已模拟完成更新（Mock 后端不会重启应用）".to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{FeedSource, MockFeed, MockUpdater, EMBEDDED_APPCAST};
    use crate::updater::{ReleaseInfo, UpdateChannel, UpdateState, UpdaterService};

    fn feed() -> MockFeed {
        match MockFeed::parse(
            r#"{
                "generated_at": "2026-01-08T10:00:00Z",
                "releases": [
                    { "version": "0.2.0", "channel": "stable", "notes": "- 托盘\n- 通知", "size_bytes": 1048576 },
                    { "version": "0.3.0-beta.1", "channel": "beta", "notes": "- 测试通道" },
                    { "version": "0.1.1", "channel": "stable", "notes": "- 补丁" }
                ]
            }"#,
        ) {
            Ok(feed) => feed,
            Err(error) => panic!("测试 feed 必须是合法 JSON：{error}"),
        }
    }

    #[test]
    fn embedded_appcast_is_valid_and_has_releases() -> Result<(), serde_json::Error> {
        let feed: MockFeed = serde_json::from_str(EMBEDDED_APPCAST)?;
        assert!(
            !feed.releases.is_empty(),
            "内置 Appcast 至少要有一个版本供演示"
        );
        assert!(feed.latest_for(UpdateChannel::Stable).is_some());
        Ok(())
    }

    #[test]
    fn latest_for_channel_picks_highest_version() {
        let feed = feed();
        let stable = feed
            .latest_for(UpdateChannel::Stable)
            .map(|r| r.version.clone());
        let beta = feed
            .latest_for(UpdateChannel::Beta)
            .map(|r| r.version.clone());
        assert_eq!(stable.as_deref(), Some("0.2.0"));
        assert_eq!(beta.as_deref(), Some("0.3.0-beta.1"));
    }

    #[test]
    fn mock_updater_walks_the_full_flow() {
        let mut updater =
            MockUpdater::with_feed(UpdateChannel::Stable, feed(), FeedSource::Embedded, "0.1.0")
                .with_download_profile(5, std::time::Duration::ZERO);

        assert_eq!(updater.backend_name(), "mock-updater");
        assert_eq!(*updater.state(), UpdateState::initial());

        let state = updater.check_for_updates();
        let UpdateState::Available(release) = &state else {
            panic!("稳定通道应发现 0.2.0：{state:?}");
        };
        assert_eq!(release.version, "0.2.0");
        assert_eq!(updater.release().map(|r| r.version.as_str()), Some("0.2.0"));

        let mut steps = Vec::new();
        let state = updater.download_and_prepare(&mut |progress| steps.push(progress));
        assert!(matches!(state, UpdateState::ReadyToRestart(_)));
        assert_eq!(steps.len(), 5);
        assert!(steps.last().copied().is_some_and(|last| last >= 0.999));
        assert!(
            steps.windows(2).all(|pair| pair[0] <= pair[1]),
            "下载进度必须单调递增：{steps:?}"
        );

        let state = updater.restart_to_install();
        assert!(matches!(state, UpdateState::UpToDate { .. }));
        assert!(updater.release().is_none());
    }

    #[test]
    fn mock_updater_reports_up_to_date_when_current_version_is_newer() {
        let mut updater =
            MockUpdater::with_feed(UpdateChannel::Stable, feed(), FeedSource::Embedded, "9.0.0");
        let state = updater.check_for_updates();
        assert!(matches!(state, UpdateState::UpToDate { .. }));
        assert!(updater.release().is_none());
    }

    #[test]
    fn beta_channel_reads_beta_release() {
        let mut updater =
            MockUpdater::with_feed(UpdateChannel::Stable, feed(), FeedSource::Embedded, "0.1.0");
        updater.set_channel(UpdateChannel::Beta);
        assert_eq!(updater.channel(), UpdateChannel::Beta);

        let state = updater.check_for_updates();
        let UpdateState::Available(release) = state else {
            panic!("切到 Beta 后应发现 0.3.0-beta.1");
        };
        assert_eq!(release.channel_kind(), UpdateChannel::Beta);
    }

    #[test]
    fn download_without_available_release_errors_instead_of_panicking() {
        let mut updater = MockUpdater::with_feed(
            UpdateChannel::Stable,
            MockFeed::default(),
            FeedSource::Embedded,
            "0.1.0",
        );
        let state = updater.download_and_prepare(&mut |_| {});
        assert!(matches!(state, UpdateState::Error(_)));
    }

    #[test]
    fn release_info_defaults_are_stable_channel() {
        let release = ReleaseInfo::new("1.0.0", "");
        assert_eq!(release.channel_kind(), UpdateChannel::Stable);
    }
}
