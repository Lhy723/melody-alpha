//! 生产更新后端（`updater-velopack` feature）：[Velopack](https://docs.velopack.io/getting-started/rust) 1.2.x Rust SDK。
//!
//! 选型说明（详见 CP-4 汇报）：
//!
//! - macOS 不允许原地替换单二进制（`.app` 是目录包），`self_update` 路线直接排除；
//! - `sparklers` / `sparkle-updater` 需要引入 Sparkle.framework + Objective-C/Swift
//!   构建链，且只在 macOS 可用；
//! - Velopack 官方提供 Rust SDK、macOS 与 Windows 双端安装包语义（`vpk` 打包 +
//!   后台更新代理），是跨平台路线里唯一成熟且可 `cargo build` 直接验证的方案。
//!
//! 该后端要求应用由 `vpk` 打包安装（需要 `sq.version` / `packages` 目录结构）。
//! 未安装环境（例如 `scripts/bundle-macos.sh` 产出的 ad-hoc `.app`）会在
//! `check_for_updates` 阶段返回 [`UpdateState::Error`] 并把原因写进日志，不会 panic。
//! 想在没有 CDN / 安装包的环境里演示更新 UI，请用 `MELODY_UPDATER=mock` 切到 Mock 后端。

use std::sync::mpsc;

use velopack::{
    sources::{GithubSource, HttpSource, UpdateSource},
    UpdateCheck, UpdateManager, UpdateOptions,
};

use super::{
    ReleaseInfo, UpdateChannel, UpdateState, UpdaterService, CURRENT_VERSION, UPDATE_FEED_ENV,
};

/// 生产后端的启动钩子：`VelopackApp` 必须在任何 UI / 配置加载之前运行，
/// 否则 `vpk` 安装/更新过程中的 `--veloapp-*` 参数不会被处理。
pub fn bootstrap() {
    velopack::VelopackApp::build().run();
}

/// 默认 GitHub 仓库更新源（直接读取本仓库 GitHub Releases 下的 `releases.<channel>.json`）。
pub const DEFAULT_GITHUB_REPO: &str = "https://github.com/Lhy723/melody-alpha";

/// Velopack 生产后端。
pub struct VelopackUpdater {
    channel: UpdateChannel,
    feed_url: String,
    manager: Option<UpdateManager>,
    init_error: Option<String>,
    update: Option<velopack::UpdateInfo>,
    state: UpdateState,
    release: Option<ReleaseInfo>,
}

impl std::fmt::Debug for VelopackUpdater {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("VelopackUpdater")
            .field("channel", &self.channel)
            .field("feed_url", &self.feed_url)
            .field("state", &self.state)
            .finish()
    }
}

/// 判断是否为 GitHub 仓库根 URL（如 `https://github.com/owner/repo`），而非直链文件/CDN。
pub fn is_github_repo_url(url: &str) -> bool {
    let trimmed = url.trim().trim_end_matches('/');
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"));
    let Some(rest) = rest else {
        return false;
    };
    let Some((host, path)) = rest.split_once('/') else {
        return false;
    };
    if !host.eq_ignore_ascii_case("github.com") {
        return false;
    }
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    parts.len() == 2
}

/// 根据更新源 URL 与通道构造 Velopack `UpdateSource`：
/// - GitHub 仓库 URL 走 `GithubSource`（`Stable` 排除 prerelease，`Beta` 包含 prerelease）；
/// - 其余 HTTP(S) URL 走 `HttpSource`（兼容自建 CDN / Cloudflare R2 / 本地测试源）。
fn source_for(feed_url: &str, channel: UpdateChannel) -> Box<dyn UpdateSource> {
    if is_github_repo_url(feed_url) {
        let include_prerelease = matches!(channel, UpdateChannel::Beta);
        Box::new(GithubSource::new(feed_url, None, include_prerelease))
    } else {
        Box::new(HttpSource::new(feed_url))
    }
}

/// 解析更新源地址：`MELODY_UPDATE_FEED` 环境变量优先，其次使用默认 GitHub 仓库。
pub fn feed_url_for(_channel: UpdateChannel) -> String {
    if let Ok(url) = std::env::var(UPDATE_FEED_ENV) {
        let url = url.trim();
        if !url.is_empty() {
            return url.to_string();
        }
    }
    DEFAULT_GITHUB_REPO.to_string()
}

impl VelopackUpdater {
    /// 以指定通道构造后端（真正的 `UpdateManager` 在首次检查时惰性创建）。
    pub fn new(channel: UpdateChannel) -> Self {
        Self {
            channel,
            feed_url: feed_url_for(channel),
            manager: None,
            init_error: None,
            update: None,
            state: UpdateState::initial(),
            release: None,
        }
    }

    /// 惰性创建 `UpdateManager`：未通过 `vpk` 安装时这里会明确报错。
    fn ensure_manager(&mut self) -> Result<UpdateManager, String> {
        if let Some(manager) = self.manager.as_ref() {
            return Ok(manager.clone());
        }
        if let Some(error) = self.init_error.as_ref() {
            return Err(error.clone());
        }

        // 保持 `ExplicitChannel: None`，让 Velopack 自动读取安装包内由 `vpk pack --channel`
        // 写入的平台通道（`osx-arm64` / `win-x64`），避免跨平台误下载对方资产。
        let options = UpdateOptions::default();
        let source = source_for(&self.feed_url, self.channel);

        match UpdateManager::new_boxed(source, Some(options), None) {
            Ok(manager) => {
                self.manager = Some(manager.clone());
                Ok(manager)
            }
            Err(error) => {
                let message = format!(
                    "当前应用不是 Velopack 安装包（{error}）。请用 vpk 打包安装，或设置 MELODY_UPDATER=mock 体验离线演示"
                );
                tracing::warn!(
                    feed = %self.feed_url,
                    %error,
                    "Velopack 更新管理器初始化失败"
                );
                self.init_error = Some(message.clone());
                Err(message)
            }
        }
    }

    fn apply(&mut self, next: UpdateState) -> UpdateState {
        if !self.state.can_transition_to(&next) {
            tracing::warn!(from = ?self.state, to = ?next, "Velopack 更新状态机的非法跃迁已被忽略");
            return self.state.clone();
        }
        self.state = next;
        self.state.clone()
    }
}

/// 把 Velopack 资产转换成 UI 用的 [`ReleaseInfo`]。
fn release_from_asset(asset: &velopack::VelopackAsset, channel: UpdateChannel) -> ReleaseInfo {
    ReleaseInfo {
        version: asset.Version.clone(),
        notes: asset.NotesMarkdown.clone(),
        published_at: None,
        size_bytes: asset.Size,
        download_url: Some(asset.FileName.clone()),
        channel: channel.id().to_string(),
    }
}

impl UpdaterService for VelopackUpdater {
    fn backend_name(&self) -> &'static str {
        "velopack"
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
        self.feed_url = feed_url_for(channel);
        self.manager = None;
        self.init_error = None;
        self.update = None;
        self.release = None;
        self.state = UpdateState::Idle;
    }

    fn check_for_updates(&mut self) -> UpdateState {
        self.apply(UpdateState::Checking);

        let manager = match self.ensure_manager() {
            Ok(manager) => manager,
            Err(message) => return self.apply(UpdateState::Error(message)),
        };

        match manager.check_for_updates() {
            Ok(UpdateCheck::UpdateAvailable(info)) => {
                let release = release_from_asset(&info.TargetFullRelease, self.channel);
                tracing::info!(
                    current = CURRENT_VERSION,
                    available = %release.version,
                    "Velopack 发现新版本"
                );
                self.release = Some(release.clone());
                self.update = Some(*info);
                self.apply(UpdateState::Available(release))
            }
            Ok(UpdateCheck::NoUpdateAvailable | UpdateCheck::RemoteIsEmpty) => {
                self.release = None;
                self.update = None;
                self.apply(UpdateState::UpToDate {
                    message: "当前已是最新版本".to_string(),
                })
            }
            Err(error) => {
                tracing::warn!(%error, "Velopack 检查更新失败");
                self.apply(UpdateState::Error(error.to_string()))
            }
        }
    }

    fn download_and_prepare(&mut self, progress: &mut dyn FnMut(f32)) -> UpdateState {
        let Some(update) = self.update.clone() else {
            return self.apply(UpdateState::Error(
                "请先检查更新，或当前没有可用版本".to_string(),
            ));
        };
        let manager = match self.ensure_manager() {
            Ok(manager) => manager,
            Err(message) => return self.apply(UpdateState::Error(message)),
        };

        self.apply(UpdateState::Downloading { progress: 0.0 });

        // `download_updates` 是同步阻塞调用，进度通过 `std::sync::mpsc` 回推；
        // 真正的下载放到独立线程，当前（后台）线程只负责转发进度。
        let (sender, receiver) = mpsc::channel::<i16>();
        let downloader = std::thread::Builder::new()
            .name("melody-velopack-download".to_string())
            .spawn(move || manager.download_updates(&update, Some(sender)));

        let downloader = match downloader {
            Ok(handle) => handle,
            Err(error) => {
                return self.apply(UpdateState::Error(format!("无法启动下载线程：{error}")));
            }
        };

        while let Ok(value) = receiver.recv() {
            let ratio = (f32::from(value) / 100.0).clamp(0., 1.);
            progress(ratio);
            if self.state.is_busy() {
                self.state = UpdateState::Downloading { progress: ratio };
            }
        }

        match downloader.join() {
            Ok(Ok(())) => match self.release.clone() {
                Some(release) => {
                    tracing::info!(version = %release.version, "Velopack 更新包已下载完成");
                    self.apply(UpdateState::ReadyToRestart(release))
                }
                None => self.apply(UpdateState::Error("下载完成但缺少版本信息".to_string())),
            },
            Ok(Err(error)) => {
                tracing::warn!(%error, "Velopack 下载更新失败");
                self.apply(UpdateState::Error(error.to_string()))
            }
            Err(_) => self.apply(UpdateState::Error("下载线程异常退出".to_string())),
        }
    }

    fn restart_to_install(&mut self) -> UpdateState {
        let (Some(update), Ok(manager)) = (self.update.clone(), self.ensure_manager()) else {
            return self.apply(UpdateState::Error("没有可安装的更新包".to_string()));
        };

        // 真实 Velopack 会在这里结束进程并由更新代理完成替换，正常情况下不会返回。
        match manager.apply_updates_and_restart(update) {
            Ok(()) => self.apply(UpdateState::UpToDate {
                message: "已交给 Velopack 更新代理，应用即将重启".to_string(),
            }),
            Err(error) => {
                tracing::warn!(%error, "Velopack 应用更新失败");
                self.apply(UpdateState::Error(error.to_string()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        feed_url_for, is_github_repo_url, release_from_asset, VelopackUpdater, DEFAULT_GITHUB_REPO,
    };
    use crate::updater::{UpdateChannel, UpdateState, UpdaterService, UPDATE_FEED_ENV};

    #[test]
    fn feed_url_defaults_to_github_repo() {
        // 该测试不并发写环境变量，只用默认分支避免污染其他测试。
        if std::env::var(UPDATE_FEED_ENV).is_err() {
            assert_eq!(feed_url_for(UpdateChannel::Stable), DEFAULT_GITHUB_REPO);
            assert_eq!(feed_url_for(UpdateChannel::Beta), DEFAULT_GITHUB_REPO);
        }
    }

    #[test]
    fn is_github_repo_url_distinguishes_repo_and_http_feed() {
        assert!(is_github_repo_url("https://github.com/Lhy723/melody-alpha"));
        assert!(is_github_repo_url(
            "https://github.com/Lhy723/melody-alpha/"
        ));
        assert!(!is_github_repo_url(
            "https://github.com/Lhy723/melody-alpha/releases/latest/download"
        ));
        assert!(!is_github_repo_url("https://updates.example.com/stable"));
        assert!(!is_github_repo_url("not-a-url"));
    }

    #[test]
    fn release_info_is_mapped_from_velopack_asset() {
        let asset = velopack::VelopackAsset {
            Version: "1.2.3".to_string(),
            Size: 2048,
            NotesMarkdown: "- 修复托盘".to_string(),
            FileName: "melody-1.2.3-full.nupkg".to_string(),
            ..Default::default()
        };
        let release = release_from_asset(&asset, UpdateChannel::Beta);
        assert_eq!(release.version, "1.2.3");
        assert_eq!(release.size_bytes, 2048);
        assert_eq!(release.channel_kind(), UpdateChannel::Beta);
        assert_eq!(release.note_lines(), vec!["修复托盘"]);
    }

    #[test]
    fn updater_starts_in_known_state_and_resets_on_channel_switch() {
        let mut updater = VelopackUpdater::new(UpdateChannel::Stable);
        assert_eq!(updater.backend_name(), "velopack");
        assert_eq!(*updater.state(), UpdateState::initial());

        updater.set_channel(UpdateChannel::Beta);
        assert_eq!(updater.channel(), UpdateChannel::Beta);
        assert_eq!(*updater.state(), UpdateState::Idle);
    }
}
