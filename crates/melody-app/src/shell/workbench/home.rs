//! Kettu 风格首页的状态：问候语文案、档位、入场代次与各段动效代次。
//!
//! 布局在 [`super::home_composer`]；「继续会话」Pickup 在
//! [`super::home_pickup`]、StarLine 在 [`super::home_starline`]、拖拽覆盖层在
//! [`super::home_drop`]。这里只放状态与文案，改布局不会牵动它。

use std::time::Instant;

use gpui_kit::SharedString;

use crate::motion::FoldTransition;

/// 首页问候语：Kettu 把「你好，我是 …」放在内容列的正上方。
pub(super) const HOME_GREETING: &str = "你好，我是 Melody";

/// 底栏的档位开关。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum HomeMode {
    /// 普通对话：首条消息直接交给 ACP 引擎。
    #[default]
    Chat,
    /// 工作流：Kettu 里是任务编排入口；首页显示工作流发起卡，按步骤顺序执行。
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

/// 下拉选项的类别：模型 / 模式 / 思考强度各自独立推进形态代次。
///
/// 共用同一个代次会让改模式时模型胶囊也跟着重播形态过渡；按类别分开后只有
/// 真正变化的那个胶囊重播。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OptionChip {
    Model,
    Mode,
    Effort,
}

impl OptionChip {
    fn index(self) -> usize {
        match self {
            Self::Model => 0,
            Self::Mode => 1,
            Self::Effort => 2,
        }
    }
}

/// 首页状态：档位、入场代次、Pickup 折叠、焦点脉冲与下拉形态代次。
pub(super) struct HomeState {
    mode: HomeMode,
    /// 入场代次：换一个首页草稿会话时自增，问候语、胶囊、输入卡与底栏重新入场，
    /// StarLine 星标也随之重播一轮。
    generation: u64,
    /// 上一次进入的会话 id。
    session: Option<SharedString>,
    /// Pickup 是否收起：只影响折叠高度，数据源始终来自工作台会话树。
    pickup_collapsed: bool,
    /// Pickup 折叠状态机（Kettu `glideFold`：320ms 高度 + 180ms 内容透明度）。
    pickup_fold: FoldTransition,
    /// 上次渲染时的 Pickup 行数：行数变了按新高度重建折叠状态机。
    pickup_rows: usize,
    /// 焦点提示代次：首页输入框重新获得焦点时自增，焦点环脉冲重播一轮（650ms）。
    focus_pulse_seq: u64,
    /// 下拉选项形态代次（按 [`OptionChip`] 分开）：对应胶囊被选中时自增，重播形态过渡。
    option_morph: [u64; 3],
    /// 文件拖到首页上方：覆盖层可见（拖拽事件驱动，离开或落下即复位）。
    drop_hover: bool,
    /// 首页工作流发起卡里选中的工作流 id（`None` 跟随配置里的上次选择）。
    workflow_selected: Option<SharedString>,
}

impl HomeState {
    pub(super) fn new() -> Self {
        Self {
            mode: HomeMode::Chat,
            generation: 0,
            session: None,
            pickup_collapsed: false,
            pickup_fold: FoldTransition::new(0.0, false),
            pickup_rows: 0,
            focus_pulse_seq: 0,
            option_morph: [0; 3],
            drop_hover: false,
            workflow_selected: None,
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

    /// Pickup 是否处于收起态。
    pub(super) fn pickup_collapsed(&self) -> bool {
        self.pickup_collapsed
    }

    /// 同步 Pickup 行数：行数变化时按新的主体展开高度重建折叠状态机并保持当前折叠档位。
    ///
    /// `expanded_height` 是 `wb-pickup-body`（只含行列表、不含标题行）的展开高度。
    pub(super) fn sync_pickup_rows(&mut self, rows: usize, expanded_height: f32) {
        if self.pickup_rows == rows {
            return;
        }
        self.pickup_rows = rows;
        self.pickup_fold = FoldTransition::new(expanded_height, self.pickup_collapsed);
    }

    /// 切换 Pickup 折叠；布局与数据都没变时也能安全重复调用。
    pub(super) fn toggle_pickup(&mut self, now: Instant, reduce_motion: bool) {
        self.pickup_collapsed = !self.pickup_collapsed;
        self.pickup_fold
            .set_collapsed(self.pickup_collapsed, now, reduce_motion);
    }

    /// 折叠状态机：是否需要保持挂载（展开中或渐出未结束）。
    ///
    /// 收起到位后调用方应卸载内容，避免空占布局与重绘。
    pub(super) fn pickup_fold(&self, now: Instant) -> (f32, f32, bool) {
        let height = self.pickup_fold.height_at(now);
        let opacity = self.pickup_fold.content_opacity(now);
        let mounted = !self.pickup_collapsed || self.pickup_fold.is_running(now);
        (height, opacity, mounted)
    }

    /// Pickup 折叠动画是否需要下一帧。
    pub(super) fn pickup_fold_running(&self, now: Instant) -> bool {
        self.pickup_fold.is_running(now)
    }

    /// 首页输入框重新获得焦点：推进焦点脉冲代次，让 650ms 焦点环脉冲重播一轮。
    pub(super) fn pulse_focus(&mut self) {
        self.focus_pulse_seq = self.focus_pulse_seq.wrapping_add(1);
    }

    /// 当前焦点脉冲代次。
    pub(super) fn focus_pulse_seq(&self) -> u64 {
        self.focus_pulse_seq
    }

    /// 某个下拉胶囊被选中：只推进它自己的形态代次，别的胶囊不跟着重播。
    pub(super) fn bump_option_morph(&mut self, chip: OptionChip) {
        let slot = &mut self.option_morph[chip.index()];
        *slot = slot.wrapping_add(1);
    }

    /// 某个下拉胶囊当前的形态代次。
    pub(super) fn option_morph_seq(&self, chip: OptionChip) -> u64 {
        self.option_morph[chip.index()]
    }

    /// 首页上方是否有文件正在拖入（覆盖层可见）。
    pub(super) fn drop_hover(&self) -> bool {
        self.drop_hover
    }

    /// 设置拖拽悬停状态；真的变化时返回 `true`（调用方据此重绘）。
    pub(super) fn set_drop_hover(&mut self, hover: bool) -> bool {
        if self.drop_hover == hover {
            return false;
        }
        self.drop_hover = hover;
        true
    }

    /// 首页工作流发起卡当前选中的工作流 id。
    pub(super) fn workflow_selected(&self) -> Option<&str> {
        self.workflow_selected.as_deref()
    }

    /// 选中一条工作流；真的变化时返回 `true`。
    pub(super) fn select_workflow(&mut self, id: &str) -> bool {
        if self.workflow_selected.as_deref() == Some(id) {
            return false;
        }
        self.workflow_selected = Some(SharedString::from(id.to_string()));
        true
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{HomeMode, HomeState, OptionChip};
    use crate::motion::DURATION_OPEN as PICKUP_FOLD_DURATION;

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

    #[test]
    fn pickup_fold_toggles_and_interpolates_height() {
        let start = Instant::now();
        let mut home = HomeState::new();
        home.sync_pickup_rows(3, 120.0);
        let (height, opacity, mounted) = home.pickup_fold(start);
        assert_eq!(height, 120.0);
        assert_eq!(opacity, 1.0);
        assert!(mounted, "默认展开");

        // 折叠：中途高度回落、内容仍在挂载。
        home.toggle_pickup(start, false);
        assert!(home.pickup_collapsed());
        assert!(home.pickup_fold_running(start));
        let (mid, _, mounted) = home.pickup_fold(start + Duration::from_millis(120));
        assert!(mid > 0.0 && mid < 120.0, "折叠中途高度越界：{mid}");
        assert!(mounted, "渐出未结束前不得卸载");

        let done = start + PICKUP_FOLD_DURATION;
        let (height, opacity, mounted) = home.pickup_fold(done);
        assert!(height < 0.01, "折叠到位后高度归零：{height}");
        assert!(opacity < 0.01, "折叠到位后内容透明度归零：{opacity}");
        assert!(!mounted, "折叠到位后应卸载");
        assert!(!home.pickup_fold_running(done));

        // 再展开：从 0 回到展开高度。
        home.toggle_pickup(done, false);
        assert!(!home.pickup_collapsed());
        let (mid, _, mounted) = home.pickup_fold(done + Duration::from_millis(120));
        assert!(mid > 0.0 && mid < 120.0);
        assert!(mounted);
        let (end, opacity, _) = home.pickup_fold(done + PICKUP_FOLD_DURATION);
        assert!((end - 120.0).abs() < 0.01);
        assert!((opacity - 1.0).abs() < 0.01);
    }

    #[test]
    fn pickup_fold_snaps_when_reduce_motion_is_on() {
        let now = Instant::now();
        let mut home = HomeState::new();
        home.sync_pickup_rows(2, 80.0);
        home.toggle_pickup(now, true);
        let (height, _, mounted) = home.pickup_fold(now);
        assert!(height < 0.01);
        assert!(!mounted);
        assert!(!home.pickup_fold_running(now), "减弱动态效果时不请求重绘");
    }

    #[test]
    fn pickup_rows_change_rebuilds_fold_while_keeping_collapsed_flag() {
        let now = Instant::now();
        let mut home = HomeState::new();
        home.sync_pickup_rows(2, 80.0);
        home.toggle_pickup(now, true);
        assert!(home.pickup_collapsed());
        home.sync_pickup_rows(4, 160.0);
        assert!(home.pickup_collapsed(), "行数变化不得自动展开");
        let (height, _, mounted) = home.pickup_fold(now);
        assert!(height < 0.01);
        assert!(!mounted);
        home.sync_pickup_rows(4, 160.0);
        home.toggle_pickup(now, true);
        assert!((home.pickup_fold(now).0 - 160.0).abs() < 0.01);
    }

    #[test]
    fn focus_pulse_and_option_morph_only_advance_on_events() {
        let mut home = HomeState::new();
        assert_eq!(home.focus_pulse_seq(), 0);
        home.pulse_focus();
        home.pulse_focus();
        assert_eq!(home.focus_pulse_seq(), 2);
        for chip in [OptionChip::Model, OptionChip::Mode, OptionChip::Effort] {
            assert_eq!(home.option_morph_seq(chip), 0);
        }
        home.bump_option_morph(OptionChip::Mode);
        assert_eq!(home.option_morph_seq(OptionChip::Mode), 1);
        assert_eq!(
            home.option_morph_seq(OptionChip::Model),
            0,
            "改模式不该重播模型胶囊"
        );
        assert_eq!(home.option_morph_seq(OptionChip::Effort), 0);
        home.bump_option_morph(OptionChip::Model);
        home.bump_option_morph(OptionChip::Model);
        assert_eq!(home.option_morph_seq(OptionChip::Model), 2);
        assert!(!home.drop_hover());
        assert!(home.set_drop_hover(true));
        assert!(!home.set_drop_hover(true), "重复设置同一状态不重绘");
        assert!(home.drop_hover());
        assert!(home.set_drop_hover(false));
    }

    #[test]
    fn workflow_selection_reports_only_real_changes() {
        let mut home = HomeState::new();
        assert_eq!(home.workflow_selected(), None);
        assert!(home.select_workflow("builtin-bugfix"));
        assert!(
            !home.select_workflow("builtin-bugfix"),
            "重复选同一条不重绘"
        );
        assert_eq!(home.workflow_selected(), Some("builtin-bugfix"));
        assert!(home.select_workflow("custom"));
        assert_eq!(home.workflow_selected(), Some("custom"));
    }
}
