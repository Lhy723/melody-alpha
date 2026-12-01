//! 自动更新服务的占位抽象。
//!
//! Wave 3 只落地「关于页」需要的状态文案：真正的平台实现（Sparkle /
//! Velopack / 本地 Mock Feed）在 Wave 4 接入。这里先定好 [`UpdaterService`]
//! trait 与 [`UpdateState`] 状态机，UI 只依赖 trait，因此单元测试与开发期
//! 运行都不会产生任何网络副作用。

/// 更新检查的状态机。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum UpdateState {
    /// 尚未检查（或用户从未点击过「检查更新」）。
    #[default]
    Idle,
    /// 正在检查。
    Checking,
    /// 已是最新版本。
    UpToDate {
        /// 展示给用户的文案，例如「当前已是最新版本」。
        message: String,
    },
    /// 有新版本可用（Wave 4 才会真正产生）。
    Available {
        /// 新版本号。
        version: String,
    },
    /// 检查失败。
    Failed {
        /// 失败原因（面向用户的中文文案）。
        message: String,
    },
}

impl UpdateState {
    /// 启动时的初始状态：显示「当前已是最新版本」。
    pub fn initial() -> Self {
        Self::UpToDate {
            message: UP_TO_DATE_MESSAGE.to_string(),
        }
    }

    /// 状态文案。
    pub fn message(&self) -> String {
        match self {
            Self::Idle => "尚未检查更新".to_string(),
            Self::Checking => "正在检查更新…".to_string(),
            Self::UpToDate { message } => message.clone(),
            Self::Available { version } => format!("发现新版本 {version}"),
            Self::Failed { message } => format!("检查更新失败：{message}"),
        }
    }

    /// 是否处于检查中（用于禁用按钮）。
    pub fn is_checking(&self) -> bool {
        matches!(self, Self::Checking)
    }
}

/// 「已是最新版本」的标准文案。
pub const UP_TO_DATE_MESSAGE: &str = "当前已是最新版本";

/// 自动更新服务抽象。
pub trait UpdaterService {
    /// 当前状态。
    fn state(&self) -> &UpdateState;

    /// 触发一次检查；返回检查后的状态。
    fn check_for_updates(&mut self) -> UpdateState;
}

/// 占位实现：永远返回「当前已是最新版本」。
///
/// Wave 4 会用真实（或 Mock Feed）实现替换它，UI 侧不需要改动。
#[derive(Debug, Default, Clone)]
pub struct PlaceholderUpdater {
    state: UpdateState,
}

impl PlaceholderUpdater {
    /// 创建占位服务，初始状态为「当前已是最新版本」。
    pub fn new() -> Self {
        Self {
            state: UpdateState::initial(),
        }
    }
}

impl UpdaterService for PlaceholderUpdater {
    fn state(&self) -> &UpdateState {
        &self.state
    }

    fn check_for_updates(&mut self) -> UpdateState {
        self.state = UpdateState::initial();
        self.state.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholder_updater_reports_up_to_date() {
        let mut updater = PlaceholderUpdater::new();
        assert_eq!(updater.state().message(), UP_TO_DATE_MESSAGE);

        updater.state = UpdateState::Checking;
        assert!(updater.state().is_checking());

        let state = updater.check_for_updates();
        assert_eq!(state, UpdateState::initial());
        assert!(!state.is_checking());
    }
}
