//! Kettu 风格首页的状态：问候语文案、档位与入场代次。
//!
//! 布局在 [`super::home_composer`]。这里只放状态与文案，改布局不会牵动它。

use gpui_kit::SharedString;

/// 首页问候语：Kettu 把「你好，我是 …」放在内容列的正上方。
pub(super) const HOME_GREETING: &str = "你好，我是 Melody";

/// 底栏的档位开关。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum HomeMode {
    /// 普通对话：首条消息直接交给 ACP 引擎。
    #[default]
    Chat,
    /// 工作流：Kettu 里是任务编排入口；本仓库引擎侧还没接，切过去只显示说明，
    /// 首条消息仍按对话发起。
    Workflow,
}

impl HomeMode {
    /// 段控上的文字。
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Chat => "对话",
            Self::Workflow => "工作流",
        }
    }
}

/// 首页状态：档位与入场代次。
pub(super) struct HomeState {
    mode: HomeMode,
    /// 入场代次：换一个首页草稿会话时自增，问候语与输入卡重新入场。
    generation: u64,
    /// 上一次进入的会话 id。
    session: Option<SharedString>,
}

impl HomeState {
    pub(super) fn new() -> Self {
        Self {
            mode: HomeMode::Chat,
            generation: 0,
            session: None,
        }
    }

    pub(super) fn mode(&self) -> HomeMode {
        self.mode
    }

    /// 切换档位；真的变了才返回 `true`（调用方据此重绘）。
    pub(super) fn select(&mut self, mode: HomeMode) -> bool {
        if self.mode == mode {
            return false;
        }
        self.mode = mode;
        true
    }

    /// 进入某个首页会话。同一个会话重复进入不推进代次，普通重绘不会重播入场。
    pub(super) fn enter(&mut self, session_id: &str) {
        if self.session.as_deref() == Some(session_id) {
            return;
        }
        self.session = Some(SharedString::from(session_id.to_string()));
        self.generation = self.generation.wrapping_add(1);
    }

    /// 当前入场代次（拼动画 id 用）。
    pub(super) fn generation(&self) -> u64 {
        self.generation
    }
}

#[cfg(test)]
mod tests {
    use super::{HomeMode, HomeState};

    #[test]
    fn entering_the_same_session_does_not_replay_the_entrance() {
        let mut home = HomeState::new();
        home.enter("a");
        let first = home.generation();
        home.enter("a");
        assert_eq!(home.generation(), first, "同一会话重绘不该重播入场");
        home.enter("b");
        assert_eq!(home.generation(), first + 1, "换会话应推进入场代次");
    }

    #[test]
    fn mode_switch_reports_only_real_changes() {
        let mut home = HomeState::new();
        assert_eq!(home.mode(), HomeMode::Chat);
        assert!(home.select(HomeMode::Workflow));
        assert!(!home.select(HomeMode::Workflow), "重复点同一档不重绘");
        assert_eq!(home.mode(), HomeMode::Workflow);
    }
}
