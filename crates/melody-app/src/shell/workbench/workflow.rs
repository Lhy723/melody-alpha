//! Kettu 风格工作流：顺序执行状态机、首页发起卡与运行进度条。
//!
//! 状态机 [`WorkflowRunner`] 与 GPUI 解耦：每一步发一条提示词到现有引擎会话，
//! 等 `TurnFinished` 后推进；带人工确认闸门的步骤在回合结束后暂停，等用户点
//! 「继续」再进入下一步，点「停止」则取消当前回合并结束整条工作流。

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    box_shadow,
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    v_flex, ActiveTheme as _, Disableable as _, Icon, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
use melody_engine::EngineCmd;

use super::agent_icon;
use super::chat::{Block, ChatState};
use super::view::{probe, probe_dynamic, Palette, WorkbenchView};
use crate::motion;

/// 蓝图左侧轨道列宽（编号圆标 + 竖向连线）。
const BLUEPRINT_RAIL_WIDTH: f32 = 32.0;
/// 蓝图编号圆标直径。
const BLUEPRINT_DISC: f32 = 24.0;
/// 相邻节点之间的竖向连线高度。
const BLUEPRINT_CONNECTOR_HEIGHT: f32 = 18.0;
/// 首页发起卡蓝图主体的最大高度：步骤再多也只在蓝图内部滚动，不把首页顶出视口。
const BLUEPRINT_CARD_MAX_HEIGHT: f32 = 320.0;
/// 对话区进度卡蓝图主体的最大高度（贴顶进度条保持紧凑）。
const BLUEPRINT_PROGRESS_MAX_HEIGHT: f32 = 244.0;
/// 切换会话时随下一步提示词一起带过去的交接摘要上限（字符数）。
pub(super) const HANDOFF_SUMMARY_MAX_CHARS: usize = 2000;

/// 一个步骤应该在哪个会话里执行。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum StepSessionPlan {
    /// 步骤未指定预设，或预设与当前会话相同：复用当前会话。
    ReuseSession,
    /// 步骤指定了与当前会话不同的预设：在下一步开始前新建会话并切换过去。
    SwitchSession { preset: String },
}

/// 切换会话时交给下一步的交接元数据；摘要文本由视图在切换当下从旧会话取出。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StepHandoff {
    /// 工作流名称。
    pub(super) workflow_name: String,
    /// 目标步骤下标（0 起）。
    pub(super) step_index: usize,
    /// 工作流总步数。
    pub(super) total: usize,
    /// 目标步骤名称。
    pub(super) step_name: String,
    /// 上一步名称（摘要来源）。
    pub(super) previous_step_name: String,
    /// 上一步所在会话使用的 Agent 预设。
    pub(super) previous_preset: Option<String>,
}

fn normalize_preset(preset: Option<&str>) -> Option<&str> {
    preset.map(str::trim).filter(|preset| !preset.is_empty())
}

/// 决定一个步骤是复用当前会话还是为它新开一个会话。
///
/// 规则：步骤未指定预设（或为空白）→ 复用当前会话；步骤预设与当前会话预设相同
/// （忽略大小写）→ 复用；不同或当前会话预设未知 → 新开会话。
pub(super) fn plan_step_session(
    step_preset: Option<&str>,
    current_preset: Option<&str>,
) -> StepSessionPlan {
    let Some(preset) = normalize_preset(step_preset) else {
        return StepSessionPlan::ReuseSession;
    };
    match normalize_preset(current_preset) {
        Some(current) if current.eq_ignore_ascii_case(preset) => StepSessionPlan::ReuseSession,
        _ => StepSessionPlan::SwitchSession {
            preset: preset.to_string(),
        },
    }
}

/// 从起始会话的预设出发，按顺序算出每个步骤的会话形态。
pub(super) fn plan_step_sessions(
    steps: &[WorkflowStepConfig],
    initial_preset: Option<&str>,
) -> Vec<StepSessionPlan> {
    let mut current = normalize_preset(initial_preset).map(str::to_string);
    steps
        .iter()
        .map(|step| {
            let plan = plan_step_session(step.agent_preset.as_deref(), current.as_deref());
            if let StepSessionPlan::SwitchSession { preset } = &plan {
                current = Some(preset.clone());
            }
            plan
        })
        .collect()
}

/// 校验步骤要求的 Agent 预设是否可用；返回面向用户的中文错误。
///
/// 目录为空时只检查禁用列表（目录尚未回传时不误报缺失），真正的启动失败由引擎
/// 错误事件兜底。
pub(super) fn preset_launch_error(
    preset: &str,
    catalog: &[String],
    disabled: &[String],
) -> Option<String> {
    let preset = preset.trim();
    if preset.is_empty() {
        return Some("工作流步骤没有指定 Agent 预设".to_string());
    }
    if disabled.iter().any(|id| id.eq_ignore_ascii_case(preset)) {
        return Some(format!("Agent 预设「{preset}」已在设置中禁用"));
    }
    if !catalog.is_empty() && !catalog.iter().any(|id| id.eq_ignore_ascii_case(preset)) {
        return Some(format!("找不到 Agent 预设「{preset}」"));
    }
    None
}

/// 从指定块基线之后找最后一条非空助手正文。
///
/// 交接摘要借此限定在刚结束的步骤内：上一步只有工具调用或空正文时返回 `None`，
/// 不会把更早步骤的回复冒充成上一步结果。
pub(super) fn last_assistant_text_since(chat: &ChatState, baseline: usize) -> Option<String> {
    chat.blocks
        .iter()
        .skip(baseline)
        .rev()
        .find_map(|block| match block {
            Block::Assistant(assistant) if !assistant.text.trim().is_empty() => {
                Some(assistant.text.clone())
            }
            _ => None,
        })
}

/// 裁剪上一步的最终回复，最多保留 [`HANDOFF_SUMMARY_MAX_CHARS`] 个字符。
pub(super) fn capped_handoff_summary(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let count = trimmed.chars().count();
    if count <= HANDOFF_SUMMARY_MAX_CHARS {
        return trimmed.to_string();
    }
    let kept: String = trimmed.chars().take(HANDOFF_SUMMARY_MAX_CHARS).collect();
    format!("{kept}\n…（上一步回复共 {count} 字，已截断为前 {HANDOFF_SUMMARY_MAX_CHARS} 字）")
}

/// 拼出切换会话时发给下一步的提示词：明确说明只带过来上一步的回复摘要，不是完整历史。
pub(super) fn build_handoff_prompt(
    raw_prompt: &str,
    handoff: &StepHandoff,
    previous_summary: Option<&str>,
) -> String {
    let summary = previous_summary
        .map(capped_handoff_summary)
        .filter(|summary| !summary.is_empty());
    let previous_agent = handoff
        .previous_preset
        .as_deref()
        .map(str::trim)
        .filter(|preset| !preset.is_empty())
        .unwrap_or("未知");
    let header = format!(
        "【工作流交接】工作流「{}」第 {}/{} 步「{}」\n\
         上一步「{}」（Agent：{}）在另一个会话中完成；本步已切换到新会话继续。\n\
         这里只带过来上一步最终回复的以下摘要（最多 {HANDOFF_SUMMARY_MAX_CHARS} 字，不是完整上下文）：",
        handoff.workflow_name,
        handoff.step_index + 1,
        handoff.total,
        handoff.step_name,
        handoff.previous_step_name,
        previous_agent,
    );
    let body = match summary {
        Some(summary) => format!("----\n{summary}\n----"),
        None => "（上一步没有可用的文字回复摘要）".to_string(),
    };
    format!("{header}\n{body}\n请接着完成本步：\n{raw_prompt}")
}

/// 工作流运行阶段。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum WorkflowRunPhase {
    /// 当前步骤的回合正在运行。
    Running,
    /// 当前步骤回合已结束，等待人工确认后继续。
    AwaitingApproval,
    /// 所有步骤已完成。
    Completed,
    /// 用户停止或引擎取消。
    Cancelled,
    /// 某一步失败（引擎错误 / 会话或工作区丢失）。
    Failed(String),
}

/// 单步在进度视图里的状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WorkflowStepState {
    Pending,
    Running,
    AwaitingApproval,
    Done,
    Failed,
    Cancelled,
}

/// 状态机产出的下一步动作。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum WorkflowAction {
    /// 把该步提示词发给引擎会话；`session` 说明是否要换到新会话，
    /// `handoff` 在换会话且不是第一步时给出交接元数据（摘要由视图补齐）。
    SendStep {
        index: usize,
        prompt: String,
        agent_preset: Option<String>,
        session: StepSessionPlan,
        handoff: Option<StepHandoff>,
    },
    /// 回合已结束，停在人工确认闸门。
    AwaitApproval { index: usize },
    /// 全部步骤完成。
    Completed,
    /// 已取消。
    Cancelled,
}

/// 一条工作流的顺序执行状态机。
pub(super) struct WorkflowRunner {
    workflow_name: String,
    steps: Vec<WorkflowStepConfig>,
    current: usize,
    phase: WorkflowRunPhase,
    session_id: String,
    /// 当前会话实际使用的 Agent 预设（切换成功后才更新）。
    current_preset: Option<String>,
    /// 从起始会话预设算出的每步会话形态。
    step_plans: Vec<StepSessionPlan>,
    /// 当前步骤开始派发时的对话块基线；交接摘要只扫描这之后的内容。
    step_block_baseline: usize,
}

impl WorkflowRunner {
    pub(super) fn new(
        workflow: &WorkflowDefinition,
        session_id: &str,
        session_preset: Option<String>,
    ) -> Self {
        let current_preset = normalize_preset(session_preset.as_deref()).map(str::to_string);
        let step_plans = plan_step_sessions(&workflow.steps, current_preset.as_deref());
        Self {
            workflow_name: workflow.name.clone(),
            steps: workflow.steps.clone(),
            current: 0,
            phase: WorkflowRunPhase::Running,
            session_id: session_id.to_string(),
            current_preset,
            step_plans,
            step_block_baseline: 0,
        }
    }

    /// 从第一步开始；没有步骤时返回 `None`。
    pub(super) fn start(&mut self) -> Option<WorkflowAction> {
        if self.steps.is_empty() {
            return None;
        }
        self.current = 0;
        self.phase = WorkflowRunPhase::Running;
        let action = self.send_action(0);
        Some(action)
    }

    fn send_action(&mut self, index: usize) -> WorkflowAction {
        let step = self
            .steps
            .get(index)
            .cloned()
            .unwrap_or_else(WorkflowStepConfig::default);
        let plan = self
            .step_plans
            .get(index)
            .cloned()
            .unwrap_or(StepSessionPlan::ReuseSession);
        let handoff = match &plan {
            StepSessionPlan::SwitchSession { .. } if index > 0 => Some(StepHandoff {
                workflow_name: self.workflow_name.clone(),
                step_index: index,
                total: self.steps.len(),
                step_name: step.name.clone(),
                previous_step_name: self
                    .steps
                    .get(index - 1)
                    .map(|previous| previous.name.clone())
                    .unwrap_or_default(),
                previous_preset: self.current_preset.clone(),
            }),
            _ => None,
        };
        let agent_preset = match &plan {
            StepSessionPlan::SwitchSession { preset } => Some(preset.clone()),
            // 复用当前会话时显式下发当前会话的预设，避免未设预设的步骤退回 Composer 的 Agent。
            StepSessionPlan::ReuseSession => match self.current_preset.as_deref() {
                Some(preset) => Some(preset.to_string()),
                None => normalize_preset(step.agent_preset.as_deref()).map(str::to_string),
            },
        };
        WorkflowAction::SendStep {
            index,
            prompt: step.prompt,
            agent_preset,
            session: plan,
            handoff,
        }
    }

    /// 视图为新会话落库并激活后，把 runner 当前会话改绑过去。
    ///
    /// 只有切换真正成功才更新当前预设：失败的切换保留原会话预设，进度卡上的
    /// 当前 Agent 才不会显示一个从未启动过的预设。
    pub(super) fn rebind_session(&mut self, session_id: String, preset: String) {
        self.session_id = session_id;
        self.current_preset = normalize_preset(Some(preset.as_str())).map(str::to_string);
    }

    /// 当前步骤派发时的对话块基线。
    pub(super) fn step_block_baseline(&self) -> usize {
        self.step_block_baseline
    }

    pub(super) fn set_step_block_baseline(&mut self, baseline: usize) {
        self.step_block_baseline = baseline;
    }

    /// 当前步骤的回合正常结束：有闸门就暂停，否则推进到下一步或完成。
    pub(super) fn on_turn_finished(&mut self) -> Option<WorkflowAction> {
        if self.phase != WorkflowRunPhase::Running {
            return None;
        }
        let step = self.steps.get(self.current)?;
        if step.approval_gate {
            self.phase = WorkflowRunPhase::AwaitingApproval;
            return Some(WorkflowAction::AwaitApproval {
                index: self.current,
            });
        }
        Some(self.advance())
    }

    /// 用户确认当前闸门：进入下一步或完成。
    pub(super) fn approve(&mut self) -> Option<WorkflowAction> {
        if self.phase != WorkflowRunPhase::AwaitingApproval {
            return None;
        }
        Some(self.advance())
    }

    fn advance(&mut self) -> WorkflowAction {
        if self.current + 1 < self.steps.len() {
            self.current += 1;
            self.phase = WorkflowRunPhase::Running;
            self.send_action(self.current)
        } else {
            self.phase = WorkflowRunPhase::Completed;
            WorkflowAction::Completed
        }
    }

    /// 取消运行；返回取消前是否正在等一个回合（调用方据此发 `CancelTurn`）。
    pub(super) fn cancel(&mut self) -> bool {
        if matches!(
            self.phase,
            WorkflowRunPhase::Completed | WorkflowRunPhase::Cancelled | WorkflowRunPhase::Failed(_)
        ) {
            return false;
        }
        let was_running = self.phase == WorkflowRunPhase::Running;
        self.phase = WorkflowRunPhase::Cancelled;
        was_running
    }

    /// 标记失败；已经结束的运行不再改写。
    pub(super) fn fail(&mut self, message: String) -> bool {
        if matches!(
            self.phase,
            WorkflowRunPhase::Completed | WorkflowRunPhase::Cancelled | WorkflowRunPhase::Failed(_)
        ) {
            return false;
        }
        self.phase = WorkflowRunPhase::Failed(message);
        true
    }

    pub(super) fn is_running(&self) -> bool {
        self.phase == WorkflowRunPhase::Running
    }

    pub(super) fn is_active(&self) -> bool {
        matches!(
            self.phase,
            WorkflowRunPhase::Running | WorkflowRunPhase::AwaitingApproval
        )
    }

    pub(super) fn phase(&self) -> &WorkflowRunPhase {
        &self.phase
    }

    pub(super) fn session_id(&self) -> &str {
        &self.session_id
    }

    /// 当前会话实际使用的 Agent 预设（切换到新会话后随之更新）。
    pub(super) fn session_preset(&self) -> Option<&str> {
        self.current_preset.as_deref()
    }

    /// 每步的会话形态（运行进度与测试用）。
    pub(super) fn step_plans(&self) -> &[StepSessionPlan] {
        &self.step_plans
    }

    /// 某一步是否会换到新会话；换会话时给出目标预设。
    pub(super) fn step_switch_preset(&self, index: usize) -> Option<&str> {
        match self.step_plans.get(index) {
            Some(StepSessionPlan::SwitchSession { preset }) => Some(preset.as_str()),
            _ => None,
        }
    }

    fn switch_suffix(&self) -> String {
        match self.step_switch_preset(self.current) {
            Some(preset) => format!(" · 新会话 {preset}"),
            None => String::new(),
        }
    }

    pub(super) fn workflow_name(&self) -> &str {
        &self.workflow_name
    }

    pub(super) fn steps(&self) -> &[WorkflowStepConfig] {
        &self.steps
    }

    pub(super) fn current_index(&self) -> usize {
        self.current
    }

    pub(super) fn total(&self) -> usize {
        self.steps.len()
    }

    pub(super) fn current_step(&self) -> Option<&WorkflowStepConfig> {
        self.steps.get(self.current)
    }

    /// 某一步在进度视图里的状态。
    pub(super) fn step_state(&self, index: usize) -> WorkflowStepState {
        let current = self.current_index();
        match &self.phase {
            WorkflowRunPhase::Completed => WorkflowStepState::Done,
            WorkflowRunPhase::Cancelled => {
                if index < current {
                    WorkflowStepState::Done
                } else if index == current {
                    WorkflowStepState::Cancelled
                } else {
                    WorkflowStepState::Pending
                }
            }
            WorkflowRunPhase::Failed(_) => {
                if index < current {
                    WorkflowStepState::Done
                } else if index == current {
                    WorkflowStepState::Failed
                } else {
                    WorkflowStepState::Pending
                }
            }
            WorkflowRunPhase::Running => {
                if index < current {
                    WorkflowStepState::Done
                } else if index == current {
                    WorkflowStepState::Running
                } else {
                    WorkflowStepState::Pending
                }
            }
            WorkflowRunPhase::AwaitingApproval => {
                if index < current {
                    WorkflowStepState::Done
                } else if index == current {
                    WorkflowStepState::AwaitingApproval
                } else {
                    WorkflowStepState::Pending
                }
            }
        }
    }

    /// 进度摘要文案。
    pub(super) fn progress_label(&self) -> String {
        match &self.phase {
            WorkflowRunPhase::Running => {
                let name = self
                    .current_step()
                    .map(|step| step.name.as_str())
                    .unwrap_or("步骤");
                format!(
                    "第 {}/{} 步 · {name}{}",
                    self.current_index() + 1,
                    self.total(),
                    self.switch_suffix(),
                )
            }
            WorkflowRunPhase::AwaitingApproval => {
                let name = self
                    .current_step()
                    .map(|step| step.name.as_str())
                    .unwrap_or("步骤");
                format!(
                    "等待确认 · 第 {}/{} 步 · {name}{}",
                    self.current + 1,
                    self.total(),
                    self.switch_suffix(),
                )
            }
            WorkflowRunPhase::Completed => "全部步骤已完成".to_string(),
            WorkflowRunPhase::Cancelled => "已停止".to_string(),
            WorkflowRunPhase::Failed(message) => format!("失败：{message}"),
        }
    }
}

impl WorkbenchView {
    /// 选中一条工作流：更新首页选择并写回配置（防抖落盘）。
    pub(super) fn select_workflow(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.home.select_workflow(id) {
            return;
        }
        let mut config = self.app_state.read(cx).config_snapshot();
        if config.workflows.select(id) {
            self.app_state
                .update(cx, |state, cx| state.replace_config(config, cx));
        }
        cx.notify();
    }

    /// 从首页发起一条工作流：落库草稿会话并发送第一步提示词。
    pub(super) fn start_workflow_run(
        &mut self,
        workflow: &WorkflowDefinition,
        session_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.engine.borrow().is_none() {
            return false;
        }
        if self
            .workflow_run
            .as_ref()
            .is_some_and(WorkflowRunner::is_active)
        {
            return false;
        }
        let Some(session) = self.session_by_id(session_id).cloned() else {
            return false;
        };
        if self.workspace_path_for(&session.workspace_id).is_none() {
            return false;
        }
        // 起始会话的当前预设：已绑定真实 Agent 的会话用它的记录，草稿 / 旧占位值
        // 则用 Composer 此刻会启动的 Agent。
        let initial_preset =
            if session.agent_id.trim().is_empty() || session.agent_id == "workbench" {
                Some(self.composer_agent_id(cx))
            } else {
                Some(session.agent_id.clone())
            };
        let mut runner = WorkflowRunner::new(workflow, session_id, initial_preset);
        let Some(action) = runner.start() else {
            return false;
        };
        self.workflow_run = Some(runner);
        self.dispatch_workflow_action(action, cx);
        true
    }

    /// 用户点「继续」：通过当前人工确认闸门。
    pub(super) fn continue_workflow(&mut self, cx: &mut Context<Self>) {
        let Some(runner) = self.workflow_run.as_mut() else {
            return;
        };
        let Some(action) = runner.approve() else {
            return;
        };
        self.dispatch_workflow_action(action, cx);
    }

    /// 用户点「停止」：取消当前回合并结束整条工作流。
    pub(super) fn stop_workflow(&mut self, cx: &mut Context<Self>) {
        let Some(runner) = self.workflow_run.as_mut() else {
            return;
        };
        let was_running = runner.cancel();
        let session_id = runner.session_id().to_string();
        if was_running {
            if let Some(handle) = self.engine.borrow().as_ref() {
                handle.send(EngineCmd::CancelTurn { session_id });
            }
        }
        cx.notify();
    }

    /// 关闭已结束的运行卡片。
    pub(super) fn dismiss_workflow(&mut self, cx: &mut Context<Self>) {
        if self
            .workflow_run
            .as_ref()
            .is_some_and(WorkflowRunner::is_active)
        {
            return;
        }
        self.workflow_run = None;
        cx.notify();
    }

    /// 当前会话正在运行的工作流（没有则 `None`）。
    pub(super) fn workflow_run_for(&self, session_id: &str) -> Option<&WorkflowRunner> {
        self.workflow_run
            .as_ref()
            .filter(|run| run.session_id() == session_id)
    }

    /// 引擎回合结束：推进工作流（暂停在闸门 / 发下一步 / 完成 / 被取消）。
    pub(super) fn on_workflow_turn_finished(
        &mut self,
        session_id: &str,
        stop_reason: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(runner) = self.workflow_run.as_mut() else {
            return;
        };
        if runner.session_id() != session_id || !runner.is_running() {
            return;
        }
        let action = if stop_reason == "cancelled" {
            runner.cancel();
            Some(WorkflowAction::Cancelled)
        } else {
            runner.on_turn_finished()
        };
        if let Some(action) = action {
            self.dispatch_workflow_action(action, cx);
        }
    }

    /// 引擎报错：把运行中的工作流标记为失败。
    pub(super) fn on_workflow_error(
        &mut self,
        session_id: &str,
        message: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(runner) = self.workflow_run.as_mut() else {
            return;
        };
        if runner.session_id() != session_id {
            return;
        }
        if runner.fail(message.to_string()) {
            cx.notify();
        }
    }

    /// 把状态机动作落到引擎会话：步骤预设与当前会话不同时先在同一工作区新开
    /// 会话并切过去，带上前一步的最终回复摘要作为交接上下文。
    fn dispatch_workflow_action(&mut self, action: WorkflowAction, cx: &mut Context<Self>) {
        let WorkflowAction::SendStep {
            index,
            prompt,
            agent_preset,
            session,
            handoff,
        } = action
        else {
            cx.notify();
            return;
        };
        let Some((workflow_name, current_session_id, step_name, previous_baseline)) =
            self.workflow_run.as_ref().map(|runner| {
                let step_name = runner
                    .steps()
                    .get(index)
                    .map(|step| step.name.clone())
                    .unwrap_or_default();
                (
                    runner.workflow_name().to_string(),
                    runner.session_id().to_string(),
                    step_name,
                    runner.step_block_baseline(),
                )
            })
        else {
            return;
        };
        let Some(current_session) = self.session_by_id(&current_session_id).cloned() else {
            if let Some(runner) = self.workflow_run.as_mut() {
                runner.fail("会话不存在，无法继续工作流".to_string());
            }
            cx.notify();
            return;
        };
        let Some(current_workspace) = self.workspace_path_for(&current_session.workspace_id) else {
            if let Some(runner) = self.workflow_run.as_mut() {
                runner.fail("工作区不存在，无法继续工作流".to_string());
            }
            cx.notify();
            return;
        };

        let (
            target_session,
            target_workspace,
            effective_prompt,
            skip_home_transition,
            next_baseline,
        ) = match session {
            StepSessionPlan::ReuseSession => {
                self.flush_draft_session(cx);
                let baseline = self
                    .chats
                    .get(&current_session_id)
                    .map_or(0, |chat| chat.blocks.len());
                (current_session, current_workspace, prompt, false, baseline)
            }
            StepSessionPlan::SwitchSession { preset } => {
                let previous_summary = self
                    .chats
                    .get(&current_session_id)
                    .and_then(|chat| last_assistant_text_since(chat, previous_baseline));
                let effective_prompt = match handoff.as_ref() {
                    Some(handoff) => {
                        build_handoff_prompt(&prompt, handoff, previous_summary.as_deref())
                    }
                    None => prompt,
                };
                let draft_is_current = self
                    .draft_session
                    .as_ref()
                    .is_some_and(|draft| draft.id == current_session_id);
                let replacing_empty_draft = draft_is_current
                    && self
                        .chats
                        .get(&current_session_id)
                        .is_none_or(|chat| chat.blocks.is_empty());
                // 草稿里有内容才落库；空草稿等新会话创建成功后再丢弃，失败时保留原会话。
                if draft_is_current && !replacing_empty_draft {
                    self.flush_draft_session(cx);
                }
                let new_session = match self.start_workflow_session(
                    &current_session.workspace_id,
                    &preset,
                    &workflow_name,
                    &step_name,
                    cx,
                ) {
                    Ok(session) => session,
                    Err(message) => {
                        if let Some(runner) = self.workflow_run.as_mut() {
                            runner.fail(message);
                        }
                        cx.notify();
                        return;
                    }
                };
                let moved = self.transfer_queued_prompts(&current_session_id, &new_session.id);
                if replacing_empty_draft {
                    self.chats.remove(&current_session_id);
                } else if let Some(chat) = self.chats.get_mut(&current_session_id) {
                    let queued_note = if moved > 0 {
                        format!("，{moved} 条排队消息已转到新会话")
                    } else {
                        String::new()
                    };
                    chat.notice(format!(
                        "工作流「{workflow_name}」已切换到新会话继续执行（Agent：{preset}）{queued_note}。"
                    ));
                }
                if let Some(runner) = self.workflow_run.as_mut() {
                    runner.rebind_session(new_session.id.clone(), preset.clone());
                }
                let Some(workspace) = self.workspace_path_for(&new_session.workspace_id) else {
                    if let Some(runner) = self.workflow_run.as_mut() {
                        runner.fail("工作区不存在，无法继续工作流".to_string());
                    }
                    cx.notify();
                    return;
                };
                (new_session, workspace, effective_prompt, true, 0)
            }
        };
        if self.dispatch_prompt_with_agent(
            &target_session,
            target_workspace,
            effective_prompt,
            &[],
            &[],
            agent_preset,
            skip_home_transition,
            cx,
        ) {
            if let Some(runner) = self.workflow_run.as_mut() {
                runner.set_step_block_baseline(next_baseline);
            }
        } else if let Some(runner) = self.workflow_run.as_mut() {
            runner.fail("引擎不可用，无法发送步骤提示词".to_string());
        }
        cx.notify();
    }

    /// 首页 Workflow 档位里的发起卡：工作流选择器 + 蓝图节点图 + 开始按钮。
    pub(super) fn render_workflow_card(
        &mut self,
        weak: &WeakEntity<Self>,
        session_id: &str,
        motion_enabled: bool,
        generation: u64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = Palette::from_app(cx);
        let Palette {
            border,
            surface,
            foreground,
            subtitle,
            primary,
            panel,
            ..
        } = palette;
        let danger = cx.theme().danger;
        let success = cx.theme().success;
        let warning = cx.theme().warning;

        if let Some(run) = self.workflow_run_for(session_id) {
            return render_workflow_progress(
                run,
                weak,
                motion_enabled,
                &palette,
                danger,
                success,
                warning,
            );
        }

        let settings = self.app_state.read(cx).config_snapshot().workflows;
        let selected_id = self
            .home
            .workflow_selected()
            .map(str::to_string)
            .filter(|id| settings.definition(id).is_some())
            .or_else(|| {
                settings
                    .selected_id
                    .clone()
                    .filter(|id| settings.definition(id).is_some())
            })
            .or_else(|| settings.definitions.first().map(|d| d.id.clone()));
        let selected = selected_id
            .as_deref()
            .and_then(|id| settings.definition(id))
            .cloned();

        let definitions = settings.definitions.clone();
        let current_id = selected_id.clone();
        let weak_picker = weak.clone();
        let picker_label = selected
            .as_ref()
            .map(|definition| definition.name.clone())
            .unwrap_or_else(|| "选择工作流".to_string());
        let picker = probe(
            div().id("wb-workflow-picker-wrap").flex_shrink_0().child(
                Button::new("wb-workflow-picker")
                    .ghost()
                    .small()
                    .label(picker_label)
                    .dropdown_caret(true)
                    .dropdown_menu(move |mut menu: PopupMenu, _, _| {
                        for definition in &definitions {
                            let weak = weak_picker.clone();
                            let id = definition.id.clone();
                            let mut item = PopupMenuItem::new(definition.name.clone());
                            if current_id.as_deref() == Some(id.as_str()) {
                                item = item.checked(true);
                            }
                            menu = menu.item(item.on_click(move |_, _, cx| {
                                let id = id.clone();
                                let _ = weak.update(cx, |view, cx| view.select_workflow(&id, cx));
                            }));
                        }
                        menu
                    }),
            ),
            "wb-workflow-picker",
        );

        let can_start = selected
            .as_ref()
            .is_some_and(|definition| !definition.steps.is_empty())
            && self.engine.borrow().is_some()
            && !self
                .workflow_run
                .as_ref()
                .is_some_and(WorkflowRunner::is_active);
        let weak_start = weak.clone();
        let start_workflow = selected.clone();
        let start_session = session_id.to_string();
        let start = probe(
            Button::new("wb-workflow-start")
                .primary()
                .small()
                .label("开始运行")
                .icon(Icon::new(IconName::ArrowUp).size_3())
                .disabled(!can_start)
                .on_click(move |_, _, cx| {
                    let Some(workflow) = start_workflow.clone() else {
                        return;
                    };
                    let session_id = start_session.clone();
                    let _ = weak_start.update(cx, |view, cx| {
                        view.start_workflow_run(&workflow, &session_id, cx);
                    });
                }),
            "wb-workflow-start",
        );

        let selected_steps: &[WorkflowStepConfig] = selected
            .as_ref()
            .map(|definition| definition.steps.as_slice())
            .unwrap_or(&[]);
        let step_count = selected_steps.len();
        let stats = blueprint_stats(selected_steps, &palette);
        let composer_agent = self.composer_agent_id(cx);
        let card_plans = selected
            .as_ref()
            .map(|definition| plan_step_sessions(&definition.steps, Some(composer_agent.as_str())));

        let header = h_flex()
            .id("wb-workflow-header")
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .border_b_1()
            .border_color(border.alpha(0.5))
            .bg(panel.alpha(0.55))
            .px(px(12.))
            .py(px(8.))
            .child(
                h_flex()
                    .min_w_0()
                    .flex_1()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Icon::new(IconName::Sparkles)
                            .with_size(px(13.))
                            .text_color(primary),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(foreground)
                            .child(if step_count > 0 {
                                format!("工作流蓝图 · {step_count} 步")
                            } else {
                                "工作流蓝图".to_string()
                            }),
                    )
                    .child(stats),
            )
            .child(picker);

        let mut body = v_flex().w_full().gap(px(8.)).px(px(12.)).py(px(10.));
        if let Some(definition) = &selected {
            if !definition.description.is_empty() {
                body = body.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(subtitle)
                        .child(definition.description.clone()),
                );
            }
            if definition.steps.is_empty() {
                body = body.child(empty_blueprint_note(
                    "这条工作流还没有步骤，请在设置里添加步骤。",
                    &palette,
                ));
            } else {
                let animation_key = format!("card:{}", definition.id);
                let style = BlueprintStyle {
                    palette: &palette,
                    danger,
                    success,
                    warning,
                    motion_enabled,
                    animation_key: &animation_key,
                    animation_generation: generation,
                    max_height: BLUEPRINT_CARD_MAX_HEIGHT,
                    step_plans: card_plans.as_deref(),
                };
                body = body.child(blueprint_graph(&definition.steps, None, &style));
            }
        } else {
            body = body.child(empty_blueprint_note(
                "还没有可用的工作流，请在配置里添加步骤。",
                &palette,
            ));
        }

        let summary = selected
            .as_ref()
            .map(|definition| {
                format!(
                    "{} 步 · {} 个人工确认",
                    definition.step_count(),
                    definition.approval_gate_count()
                )
            })
            .unwrap_or_default();
        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .border_t_1()
            .border_color(border.alpha(0.45))
            .bg(panel.alpha(0.35))
            .px(px(12.))
            .py(px(8.))
            .child(div().text_size(px(11.)).text_color(subtitle).child(summary))
            .child(start);

        probe(
            v_flex()
                .id("wb-workflow-card")
                .w_full()
                .rounded(px(16.))
                .border_1()
                .border_color(border.alpha(0.6))
                .bg(surface.alpha(0.26))
                .overflow_hidden()
                .child(header)
                .child(body)
                .child(footer),
            "wb-workflow-card",
        )
        .into_any_element()
    }

    /// 对话区顶部的运行进度卡：蓝图节点图 + 步骤状态 + 继续 / 停止 / 关闭。
    pub(super) fn render_workflow_progress(
        &self,
        weak: &WeakEntity<Self>,
        session_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let run = self.workflow_run_for(session_id)?;
        let palette = Palette::from_app(cx);
        let danger = cx.theme().danger;
        let success = cx.theme().success;
        let warning = cx.theme().warning;
        let motion_enabled = !self.app_state.read(cx).reduce_motion() && self.window_active;
        Some(render_workflow_progress(
            run,
            weak,
            motion_enabled,
            &palette,
            danger,
            success,
            warning,
        ))
    }
}

/// 运行进度卡：工作流名 + 进度摘要 + 蓝图节点图 + 控制按钮。
fn render_workflow_progress(
    run: &WorkflowRunner,
    weak: &WeakEntity<WorkbenchView>,
    motion_enabled: bool,
    palette: &Palette,
    danger: Hsla,
    success: Hsla,
    warning: Hsla,
) -> AnyElement {
    let Palette {
        border,
        surface,
        muted,
        foreground,
        subtitle,
        primary,
        panel,
        ..
    } = *palette;
    let phase_color = match run.phase() {
        WorkflowRunPhase::Running => primary,
        WorkflowRunPhase::AwaitingApproval => warning,
        WorkflowRunPhase::Completed => success,
        WorkflowRunPhase::Cancelled => muted,
        WorkflowRunPhase::Failed(_) => danger,
    };

    let mut controls = h_flex().flex_shrink_0().items_center().gap(px(6.));
    match run.phase() {
        WorkflowRunPhase::AwaitingApproval => {
            let weak_continue = weak.clone();
            controls = controls.child(probe(
                Button::new("wb-workflow-continue")
                    .primary()
                    .small()
                    .label("继续")
                    .icon(Icon::new(IconName::ArrowUp).size_3())
                    .on_click(move |_, _, cx| {
                        let _ = weak_continue.update(cx, |view, cx| view.continue_workflow(cx));
                    }),
                "wb-workflow-continue",
            ));
            let weak_stop = weak.clone();
            controls = controls.child(probe(
                Button::new("wb-workflow-stop")
                    .danger()
                    .small()
                    .label("停止")
                    .icon(Icon::new(IconName::Square).size_3())
                    .on_click(move |_, _, cx| {
                        let _ = weak_stop.update(cx, |view, cx| view.stop_workflow(cx));
                    }),
                "wb-workflow-stop",
            ));
        }
        WorkflowRunPhase::Running => {
            let weak_stop = weak.clone();
            controls = controls.child(probe(
                Button::new("wb-workflow-stop")
                    .danger()
                    .small()
                    .label("停止")
                    .icon(Icon::new(IconName::Square).size_3())
                    .on_click(move |_, _, cx| {
                        let _ = weak_stop.update(cx, |view, cx| view.stop_workflow(cx));
                    }),
                "wb-workflow-stop",
            ));
        }
        WorkflowRunPhase::Completed | WorkflowRunPhase::Cancelled | WorkflowRunPhase::Failed(_) => {
            let weak_dismiss = weak.clone();
            controls = controls.child(probe(
                Button::new("wb-workflow-dismiss")
                    .ghost()
                    .small()
                    .label("关闭")
                    .on_click(move |_, _, cx| {
                        let _ = weak_dismiss.update(cx, |view, cx| view.dismiss_workflow(cx));
                    }),
                "wb-workflow-dismiss",
            ));
        }
    }

    let header = h_flex()
        .id("wb-workflow-progress-header")
        .w_full()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .border_b_1()
        .border_color(border.alpha(0.5))
        .bg(panel.alpha(0.55))
        .px(px(12.))
        .py(px(8.))
        .child(
            h_flex()
                .min_w_0()
                .flex_1()
                .items_center()
                .gap(px(6.))
                .child(
                    Icon::new(IconName::Sparkles)
                        .with_size(px(13.))
                        .text_color(phase_color),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(foreground)
                        .child(run.workflow_name().to_string()),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(11.5))
                        .text_color(phase_color)
                        .child(run.progress_label()),
                )
                .when_some(run.session_preset(), |this, preset| {
                    this.child(probe_dynamic(
                        h_flex()
                            .id("wb-workflow-current-agent")
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(3.))
                            .rounded(px(999.))
                            .bg(panel.alpha(0.7))
                            .border_1()
                            .border_color(border.alpha(0.6))
                            .px(px(6.))
                            .py(px(1.))
                            .child(agent_icon::agent_icon(preset, px(11.)))
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_size(px(10.5))
                                    .text_color(subtitle)
                                    .child(preset.to_string()),
                            ),
                        || "wb-workflow-current-agent".to_string(),
                    ))
                }),
        )
        .child(controls);

    let animation_key = format!("progress:{}:{}", run.session_id(), run.workflow_name());
    let style = BlueprintStyle {
        palette,
        danger,
        success,
        warning,
        motion_enabled,
        animation_key: &animation_key,
        animation_generation: 0,
        max_height: BLUEPRINT_PROGRESS_MAX_HEIGHT,
        step_plans: Some(run.step_plans()),
    };

    probe(
        v_flex()
            .id("wb-workflow-progress")
            .w_full()
            .rounded(px(16.))
            .border_1()
            .border_color(border.alpha(0.6))
            .bg(surface.alpha(0.26))
            .overflow_hidden()
            .child(header)
            .child(
                div()
                    .w_full()
                    .px(px(12.))
                    .py(px(10.))
                    .child(blueprint_graph(run.steps(), Some(run), &style)),
            ),
        "wb-workflow-progress",
    )
    .into_any_element()
}

/// 蓝图渲染共用的配色、动效与尺寸参数。
struct BlueprintStyle<'a> {
    palette: &'a Palette,
    danger: Hsla,
    success: Hsla,
    warning: Hsla,
    motion_enabled: bool,
    animation_key: &'a str,
    animation_generation: u64,
    max_height: f32,
    /// 每步的会话形态；有值时在新开步骤卡上标出「新会话」。
    step_plans: Option<&'a [StepSessionPlan]>,
}

/// 步骤在蓝图里的视觉状态（编号圆标 / 描边 / 状态徽标）。
#[derive(Clone, Copy)]
struct StepVisual {
    accent: Hsla,
    badge: Option<(&'static str, Hsla)>,
    disc_bg: Hsla,
    disc_fg: Hsla,
    disc_border: Hsla,
    icon: Option<IconName>,
    card_border: Hsla,
    card_bg: Hsla,
    active: bool,
}

/// 人工确认闸门节点的视觉状态（H1 墨黑虚线框 + 实心小人圆徽）。
struct GateVisual {
    accent: Hsla,
    border: Hsla,
    disc_bg: Hsla,
    disc_fg: Hsla,
    icon: IconName,
    badge: Option<(&'static str, Hsla)>,
    pill: &'static str,
    description: String,
    active: bool,
}

fn step_visual(state: Option<WorkflowStepState>, style: &BlueprintStyle<'_>) -> StepVisual {
    let Palette {
        border,
        surface,
        muted,
        primary,
        panel,
        ..
    } = *style.palette;
    let neutral = StepVisual {
        accent: muted,
        badge: None,
        disc_bg: surface.alpha(0.9),
        disc_fg: muted,
        disc_border: border.alpha(0.9),
        icon: None,
        card_border: border.alpha(0.85),
        card_bg: panel.alpha(0.96),
        active: false,
    };
    match state {
        None => neutral,
        Some(WorkflowStepState::Pending) => StepVisual {
            badge: Some(("待执行", muted)),
            ..neutral
        },
        Some(WorkflowStepState::Running) => StepVisual {
            accent: primary,
            badge: Some(("运行中", primary)),
            disc_bg: primary.alpha(0.16),
            disc_fg: primary,
            disc_border: primary.alpha(0.5),
            icon: Some(IconName::Clock),
            card_border: primary.alpha(0.6),
            active: true,
            ..neutral
        },
        Some(WorkflowStepState::AwaitingApproval) => StepVisual {
            accent: style.warning,
            badge: Some(("等待确认", style.warning)),
            disc_bg: style.warning.alpha(0.16),
            disc_fg: style.warning,
            disc_border: style.warning.alpha(0.5),
            icon: Some(IconName::Shield),
            card_border: style.warning.alpha(0.6),
            active: true,
            ..neutral
        },
        Some(WorkflowStepState::Done) => StepVisual {
            accent: style.success,
            badge: Some(("已完成", style.success)),
            disc_bg: style.success.alpha(0.14),
            disc_fg: style.success,
            disc_border: style.success.alpha(0.45),
            icon: Some(IconName::Check),
            card_border: style.success.alpha(0.42),
            ..neutral
        },
        Some(WorkflowStepState::Failed) => StepVisual {
            accent: style.danger,
            badge: Some(("失败", style.danger)),
            disc_bg: style.danger.alpha(0.14),
            disc_fg: style.danger,
            disc_border: style.danger.alpha(0.45),
            icon: Some(IconName::TriangleAlert),
            card_border: style.danger.alpha(0.55),
            ..neutral
        },
        Some(WorkflowStepState::Cancelled) => StepVisual {
            badge: Some(("已取消", muted)),
            icon: Some(IconName::Square),
            ..neutral
        },
    }
}

fn gate_visual(
    step: &WorkflowStepConfig,
    state: Option<WorkflowStepState>,
    style: &BlueprintStyle<'_>,
) -> GateVisual {
    let Palette {
        foreground, panel, ..
    } = *style.palette;
    match state {
        Some(WorkflowStepState::AwaitingApproval) => GateVisual {
            accent: style.warning,
            border: style.warning.alpha(0.7),
            disc_bg: style.warning.alpha(0.16),
            disc_fg: style.warning,
            icon: IconName::User,
            badge: Some(("等待确认", style.warning)),
            pill: "",
            description: format!("「{}」已结束，确认后继续下一步", step.name),
            active: true,
        },
        Some(WorkflowStepState::Done) => GateVisual {
            accent: style.success,
            border: style.success.alpha(0.45),
            disc_bg: style.success,
            disc_fg: panel,
            icon: IconName::Check,
            badge: Some(("已确认", style.success)),
            pill: "",
            description: "已确认，继续下一步".to_string(),
            active: false,
        },
        _ => GateVisual {
            accent: foreground,
            border: foreground.alpha(0.28),
            disc_bg: foreground,
            disc_fg: panel,
            icon: IconName::User,
            badge: None,
            pill: "由你确认",
            description: "回合结束后暂停，等你确认再继续".to_string(),
            active: false,
        },
    }
}

/// 蓝图顶栏里的 Agent 叠层圆标与人工确认计数。
fn blueprint_stats(steps: &[WorkflowStepConfig], palette: &Palette) -> AnyElement {
    let Palette {
        panel,
        border,
        foreground,
        subtitle,
        primary,
        ..
    } = *palette;
    let agents = unique_agent_presets(steps);
    let pauses = steps.iter().filter(|step| step.approval_gate).count();
    let mut row = h_flex().min_w_0().items_center().gap(px(8.));
    if agents.is_empty() {
        row = row.child(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(4.))
                .child(
                    Icon::new(IconName::Sparkles)
                        .with_size(px(11.))
                        .text_color(primary),
                )
                .child(
                    div()
                        .whitespace_nowrap()
                        .text_size(px(11.))
                        .text_color(subtitle)
                        .child("跟随当前 Agent"),
                ),
        );
    } else {
        let marks = probe_dynamic(
            h_flex()
                .id("wb-workflow-agent-marks")
                .flex_shrink_0()
                .items_center()
                .children(agents.iter().take(4).enumerate().map(|(position, preset)| {
                    div()
                        .when(position > 0, |this| this.ml(px(-4.)))
                        .size(px(18.))
                        .rounded(px(999.))
                        .bg(panel)
                        .border_1()
                        .border_color(border.alpha(0.9))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(agent_icon::agent_icon(preset, px(11.)))
                        .into_any_element()
                })),
            || "wb-workflow-agent-marks".to_string(),
        );
        row = row.child(marks).child(
            div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_size(px(11.))
                .text_color(subtitle)
                .child(format!("{} 个 Agent", agents.len())),
        );
    }
    if pauses > 0 {
        row = row.child(probe_dynamic(
            h_flex()
                .id("wb-workflow-pause-pill")
                .flex_shrink_0()
                .items_center()
                .gap(px(3.))
                .rounded(px(999.))
                .bg(foreground.alpha(0.07))
                .border_1()
                .border_color(foreground.alpha(0.14))
                .px(px(7.))
                .py(px(1.))
                .text_size(px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(subtitle)
                .child(
                    Icon::new(IconName::Shield)
                        .with_size(px(9.))
                        .text_color(subtitle),
                )
                .child(format!("{pauses} 个人工确认")),
            || "wb-workflow-pause-pill".to_string(),
        ));
    }
    row.into_any_element()
}

/// 空蓝图占位：虚线框提示还没有可执行的工作流。
fn empty_blueprint_note(text: &'static str, palette: &Palette) -> AnyElement {
    h_flex()
        .w_full()
        .items_center()
        .gap(px(8.))
        .rounded(px(12.))
        .border_1()
        .border_dashed()
        .border_color(palette.foreground.alpha(0.22))
        .bg(palette.surface.alpha(0.35))
        .px(px(12.))
        .py(px(12.))
        .child(
            Icon::new(IconName::Sparkles)
                .with_size(px(14.))
                .text_color(palette.muted),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(palette.muted)
                .child(text),
        )
        .into_any_element()
}

/// 节点圆形徽标（编号或状态图标）。
fn blueprint_disc(content: AnyElement, bg: Hsla, fg: Hsla, border: Hsla) -> AnyElement {
    div()
        .size(px(BLUEPRINT_DISC))
        .rounded(px(999.))
        .flex()
        .items_center()
        .justify_center()
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(px(10.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(fg)
        .child(content)
        .into_any_element()
}

/// 左侧轨道单元：固定宽度的列里居中放圆标，右侧节点卡片紧贴对齐。
fn blueprint_rail(disc: AnyElement, top_pad: f32) -> AnyElement {
    div()
        .w(px(BLUEPRINT_RAIL_WIDTH))
        .flex_shrink_0()
        .flex()
        .justify_center()
        .pt(px(top_pad))
        .child(disc)
        .into_any_element()
}

/// 节点间连线颜色：跟随上一节点的完成 / 运行状态，未到达的段落保持中性。
fn connector_tone(state: Option<WorkflowStepState>, style: &BlueprintStyle<'_>) -> Hsla {
    match state {
        Some(WorkflowStepState::Done) => style.success.alpha(0.5),
        Some(WorkflowStepState::Running) => style.palette.primary.alpha(0.5),
        Some(WorkflowStepState::AwaitingApproval) => style.warning.alpha(0.55),
        Some(WorkflowStepState::Failed) => style.danger.alpha(0.45),
        _ => style.palette.foreground.alpha(0.22),
    }
}

/// 竖向连线：实线带向下箭头；进入人工确认闸门的段落用三段短虚线。
fn blueprint_connector(dashed: bool, color: Hsla) -> AnyElement {
    let rail = if dashed {
        div()
            .w(px(BLUEPRINT_RAIL_WIDTH))
            .h(px(BLUEPRINT_CONNECTOR_HEIGHT))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(2.5))
            .children((0..3).map(|_| {
                div()
                    .w(px(1.5))
                    .h(px(3.5))
                    .rounded(px(999.))
                    .bg(color)
                    .into_any_element()
            }))
            .into_any_element()
    } else {
        div()
            .w(px(BLUEPRINT_RAIL_WIDTH))
            .h(px(BLUEPRINT_CONNECTOR_HEIGHT))
            .flex_shrink_0()
            .relative()
            .flex()
            .justify_center()
            .child(div().w(px(1.5)).h(px(BLUEPRINT_CONNECTOR_HEIGHT)).bg(color))
            .child(
                div()
                    .absolute()
                    .bottom(px(0.))
                    .left(px(0.))
                    .w(px(BLUEPRINT_RAIL_WIDTH))
                    .flex()
                    .justify_center()
                    .child(
                        Icon::new(IconName::ChevronDown)
                            .with_size(px(10.))
                            .text_color(color),
                    ),
            )
            .into_any_element()
    };
    h_flex()
        .w_full()
        .h(px(BLUEPRINT_CONNECTOR_HEIGHT))
        .items_center()
        .child(rail)
        .into_any_element()
}

/// 步骤执行槽里的 Agent 标记：有预设显示品牌图标 + 预设名，否则显示跟随当前 Agent。
fn agent_preset_chip(index: usize, preset: Option<&str>, palette: &Palette) -> AnyElement {
    let Palette {
        foreground,
        subtitle,
        primary,
        ..
    } = *palette;
    match preset.map(str::trim).filter(|preset| !preset.is_empty()) {
        Some(preset) => probe_dynamic(
            h_flex()
                .id(SharedString::from(format!("wb-workflow-agent-{index}")))
                .flex_shrink_0()
                .max_w(px(160.))
                .items_center()
                .gap(px(4.))
                .child(agent_icon::agent_icon(preset, px(13.)))
                .child(
                    div()
                        .truncate()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(foreground)
                        .child(preset.to_string()),
                ),
            move || format!("wb-workflow-agent-{index}"),
        )
        .into_any_element(),
        None => h_flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(4.))
            .child(
                Icon::new(IconName::Sparkles)
                    .with_size(px(11.))
                    .text_color(primary),
            )
            .child(
                div()
                    .whitespace_nowrap()
                    .text_size(px(11.5))
                    .text_color(subtitle)
                    .child("跟随当前 Agent"),
            )
            .into_any_element(),
    }
}

/// 双段执行节点：上半区步骤语义（名称 + 状态徽标），下半区执行槽（Agent 标记 + 提示词摘要）。
fn blueprint_step_card(
    index: usize,
    step: &WorkflowStepConfig,
    plan: Option<&StepSessionPlan>,
    visual: &StepVisual,
    style: &BlueprintStyle<'_>,
) -> AnyElement {
    let Palette {
        border,
        surface,
        muted,
        foreground,
        subtitle,
        primary,
        ..
    } = *style.palette;
    let switch_preset = match plan {
        Some(StepSessionPlan::SwitchSession { preset }) => Some(preset.as_str()),
        _ => None,
    };
    let head = h_flex()
        .w_full()
        .min_w_0()
        .items_center()
        .gap(px(6.))
        .px(px(10.))
        .py(px(7.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(foreground)
                .child(step.name.clone()),
        )
        .when_some(visual.badge, |this, (label, color)| {
            this.child(
                div()
                    .flex_shrink_0()
                    .rounded(px(999.))
                    .bg(color.alpha(0.12))
                    .px(px(6.))
                    .py(px(1.))
                    .text_size(px(10.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(color)
                    .child(label),
            )
        });
    let spec = h_flex()
        .w_full()
        .min_w_0()
        .items_center()
        .gap(px(6.))
        .border_t_1()
        .border_color(border.alpha(0.5))
        .bg(surface.alpha(0.55))
        .px(px(10.))
        .py(px(5.))
        .child(agent_preset_chip(
            index,
            step.agent_preset.as_deref(),
            style.palette,
        ))
        .when_some(switch_preset, |this, preset| {
            this.child(probe_dynamic(
                h_flex()
                    .id(SharedString::from(format!("wb-workflow-switch-{index}")))
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(3.))
                    .rounded(px(999.))
                    .bg(primary.alpha(0.14))
                    .border_1()
                    .border_color(primary.alpha(0.4))
                    .px(px(6.))
                    .py(px(1.))
                    .child(
                        Icon::new(IconName::Bot)
                            .with_size(px(9.))
                            .text_color(primary),
                    )
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_size(px(10.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(primary)
                            .child(format!("新会话 {preset}")),
                    ),
                move || format!("wb-workflow-switch-{index}"),
            ))
        })
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(10.))
                .text_color(muted.alpha(0.7))
                .child("·"),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(11.))
                .text_color(subtitle)
                .child(step.prompt.clone()),
        );
    let card = v_flex()
        .flex_1()
        .min_w_0()
        .rounded(px(12.))
        .border_1()
        .border_color(visual.card_border)
        .bg(visual.card_bg)
        .overflow_hidden()
        .shadow(vec![box_shadow(0., 2., 6., 0., black().opacity(0.06))])
        .child(head)
        .child(spec);
    if visual.active && style.motion_enabled {
        let accent = visual.accent;
        let state_tag = visual.badge.map(|(label, _)| label).unwrap_or("idle");
        let key = format!("{}:step:{index}:{state_tag}", style.animation_key);
        card.with_animation(
            motion::transition_id("wb-wf-active-step", &key, style.animation_generation),
            Animation::new(motion::DURATION_PULSE_ATTENTION).with_easing(motion::ease_standard),
            move |this, delta| {
                this.border_color(accent.alpha(0.6 + 0.4 * motion::pulse_opacity(delta)))
            },
        )
        .into_any_element()
    } else {
        card.into_any_element()
    }
}

/// 人工确认闸门节点：虚线框 + 实心小人圆徽，等待确认时用警示色脉冲标出。
fn blueprint_gate_card(
    index: usize,
    visual: &GateVisual,
    style: &BlueprintStyle<'_>,
) -> AnyElement {
    let Palette {
        foreground,
        subtitle,
        panel,
        ..
    } = *style.palette;
    let card = v_flex()
        .flex_1()
        .min_w_0()
        .rounded(px(12.))
        .border_1()
        .border_dashed()
        .border_color(visual.border)
        .bg(panel.alpha(0.86))
        .px(px(10.))
        .py(px(7.))
        .gap(px(2.))
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(foreground)
                        .child("人工确认"),
                )
                .when_some(visual.badge, |this, (label, color)| {
                    this.child(
                        div()
                            .flex_shrink_0()
                            .rounded(px(999.))
                            .bg(color.alpha(0.12))
                            .px(px(6.))
                            .py(px(1.))
                            .text_size(px(10.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(color)
                            .child(label),
                    )
                })
                .when(visual.badge.is_none() && !visual.pill.is_empty(), |this| {
                    this.child(
                        div()
                            .flex_shrink_0()
                            .rounded(px(999.))
                            .bg(foreground.alpha(0.07))
                            .border_1()
                            .border_color(foreground.alpha(0.14))
                            .px(px(7.))
                            .py(px(1.))
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(subtitle)
                            .child(visual.pill),
                    )
                }),
        )
        .child(
            div()
                .truncate()
                .text_size(px(11.))
                .text_color(subtitle)
                .child(visual.description.clone()),
        );
    if visual.active && style.motion_enabled {
        let accent = visual.accent;
        let state_tag = visual.badge.map(|(label, _)| label).unwrap_or("idle");
        let key = format!("{}:gate:{index}:{state_tag}", style.animation_key);
        card.with_animation(
            motion::transition_id("wb-wf-active-gate", &key, style.animation_generation),
            Animation::new(motion::DURATION_PULSE_ATTENTION).with_easing(motion::ease_standard),
            move |this, delta| {
                this.border_color(accent.alpha(0.7 + 0.3 * motion::pulse_opacity(delta)))
            },
        )
        .into_any_element()
    } else {
        card.into_any_element()
    }
}

fn blueprint_step_row(
    index: usize,
    step: &WorkflowStepConfig,
    state: Option<WorkflowStepState>,
    style: &BlueprintStyle<'_>,
) -> AnyElement {
    let visual = step_visual(state, style);
    let plan = style.step_plans.and_then(|plans| plans.get(index));
    let disc_content = match visual.icon {
        Some(icon) => Icon::new(icon)
            .with_size(px(12.))
            .text_color(visual.disc_fg)
            .into_any_element(),
        None => div().child(format!("{:02}", index + 1)).into_any_element(),
    };
    let disc = blueprint_disc(
        disc_content,
        visual.disc_bg,
        visual.disc_fg,
        visual.disc_border,
    );
    let card = blueprint_step_card(index, step, plan, &visual, style);
    let row = h_flex()
        .id(SharedString::from(format!("wb-workflow-step-row-{index}")))
        .w_full()
        .items_start()
        .child(blueprint_rail(disc, 4.0))
        .child(card);
    probe_dynamic(row, move || format!("wb-workflow-step-{index}")).into_any_element()
}

fn blueprint_gate_row(
    index: usize,
    step: &WorkflowStepConfig,
    state: Option<WorkflowStepState>,
    style: &BlueprintStyle<'_>,
) -> AnyElement {
    let visual = gate_visual(step, state, style);
    let disc_content = Icon::new(visual.icon)
        .with_size(px(12.))
        .text_color(visual.disc_fg)
        .into_any_element();
    let disc = blueprint_disc(disc_content, visual.disc_bg, visual.disc_fg, visual.disc_bg);
    let card = blueprint_gate_card(index, &visual, style);
    let row = h_flex()
        .id(SharedString::from(format!("wb-workflow-gate-row-{index}")))
        .w_full()
        .items_start()
        .child(blueprint_rail(disc, 4.0))
        .child(card);
    probe_dynamic(row, move || format!("wb-workflow-gate-{index}")).into_any_element()
}

/// 终点节点：按整体运行阶段显示完成 / 停止 / 失败 / 待开始。
fn blueprint_end_row(phase: Option<&WorkflowRunPhase>, style: &BlueprintStyle<'_>) -> AnyElement {
    let Palette {
        panel,
        muted,
        primary,
        ..
    } = *style.palette;
    let (accent, icon, label): (Hsla, Option<IconName>, &'static str) = match phase {
        None => (muted, None, "准备就绪"),
        Some(WorkflowRunPhase::Running) => (primary, Some(IconName::Clock), "执行中"),
        Some(WorkflowRunPhase::AwaitingApproval) => {
            (style.warning, Some(IconName::User), "等待你确认")
        }
        Some(WorkflowRunPhase::Completed) => (style.success, Some(IconName::Check), "全部完成"),
        Some(WorkflowRunPhase::Cancelled) => (muted, Some(IconName::Square), "已停止"),
        Some(WorkflowRunPhase::Failed(_)) => {
            (style.danger, Some(IconName::TriangleAlert), "运行失败")
        }
    };
    let content = match icon {
        Some(icon) => Icon::new(icon)
            .with_size(px(11.))
            .text_color(accent)
            .into_any_element(),
        None => div()
            .size(px(6.))
            .rounded(px(999.))
            .bg(accent)
            .into_any_element(),
    };
    let disc = div()
        .size(px(22.))
        .rounded(px(999.))
        .flex()
        .items_center()
        .justify_center()
        .bg(panel)
        .border_1()
        .border_color(accent.alpha(0.45))
        .child(content)
        .into_any_element();
    let row = h_flex()
        .id("wb-workflow-end-row")
        .w_full()
        .items_center()
        .child(
            div()
                .w(px(BLUEPRINT_RAIL_WIDTH))
                .flex_shrink_0()
                .flex()
                .justify_center()
                .child(disc),
        )
        .child(div().text_size(px(10.5)).text_color(accent).child(label));
    probe(row, "wb-workflow-end").into_any_element()
}

/// 竖版蓝图节点图：步骤节点 → [人工确认闸门节点] → … → 终点节点，左侧轨道用连线串起。
fn blueprint_graph(
    steps: &[WorkflowStepConfig],
    run: Option<&WorkflowRunner>,
    style: &BlueprintStyle<'_>,
) -> AnyElement {
    let state_of = |index: usize| run.map(|runner| runner.step_state(index));
    let mut raw_rows: Vec<AnyElement> = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        if index > 0 {
            raw_rows.push(blueprint_connector(
                false,
                connector_tone(state_of(index - 1), style),
            ));
        }
        raw_rows.push(blueprint_step_row(index, step, state_of(index), style));
        if step.approval_gate {
            raw_rows.push(blueprint_connector(
                true,
                connector_tone(state_of(index), style),
            ));
            raw_rows.push(blueprint_gate_row(index, step, state_of(index), style));
        }
    }
    if let Some(last) = steps.len().checked_sub(1) {
        raw_rows.push(blueprint_connector(
            false,
            connector_tone(state_of(last), style),
        ));
    }
    raw_rows.push(blueprint_end_row(run.map(WorkflowRunner::phase), style));
    let rows = raw_rows.into_iter().enumerate().map(|(index, row)| {
        motion::animated_stagger_rise(
            motion::transition_id(
                "wb-wf-node",
                &format!("{}:{index}", style.animation_key),
                style.animation_generation,
            ),
            index,
            style.motion_enabled,
            motion::RISE_OFFSET,
            row,
        )
    });
    v_flex()
        .id(SharedString::from(format!(
            "wb-workflow-blueprint-{}",
            style.animation_key
        )))
        .w_full()
        .max_h(px(style.max_height))
        .overflow_y_scroll()
        .children(rows)
        .into_any_element()
}

/// 按出现顺序去重的工作流 Agent 预设列表（空预设视为跟随当前 Agent）。
fn unique_agent_presets(steps: &[WorkflowStepConfig]) -> Vec<&str> {
    let mut presets: Vec<&str> = Vec::new();
    for step in steps {
        let Some(preset) = step
            .agent_preset
            .as_deref()
            .map(str::trim)
            .filter(|preset| !preset.is_empty())
        else {
            continue;
        };
        if !presets.contains(&preset) {
            presets.push(preset);
        }
    }
    presets
}

#[cfg(test)]
mod tests {
    use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};

    use super::{
        build_handoff_prompt, capped_handoff_summary, last_assistant_text_since, plan_step_session,
        plan_step_sessions, preset_launch_error, StepHandoff, StepSessionPlan, WorkflowAction,
        WorkflowRunPhase, WorkflowRunner, WorkflowStepState, HANDOFF_SUMMARY_MAX_CHARS,
    };
    use crate::shell::workbench::chat::{AssistantBlock, Block, ChatState};
    use melody_engine::ToolCallView;

    fn step(id: &str, gate: bool) -> WorkflowStepConfig {
        WorkflowStepConfig {
            id: id.to_string(),
            name: format!("步骤 {id}"),
            prompt: format!("执行 {id}"),
            agent_preset: None,
            approval_gate: gate,
        }
    }

    fn step_with_preset(id: &str, gate: bool, preset: Option<&str>) -> WorkflowStepConfig {
        let mut step = step(id, gate);
        step.agent_preset = preset.map(str::to_string);
        step
    }

    fn workflow(steps: Vec<WorkflowStepConfig>) -> WorkflowDefinition {
        WorkflowDefinition {
            id: "test-flow".to_string(),
            name: "测试流程".to_string(),
            description: String::new(),
            steps,
        }
    }

    fn reuse(index: usize, prompt: &str, preset: Option<&str>) -> WorkflowAction {
        WorkflowAction::SendStep {
            index,
            prompt: prompt.to_string(),
            agent_preset: preset.map(str::to_string),
            session: StepSessionPlan::ReuseSession,
            handoff: None,
        }
    }

    fn switch(
        index: usize,
        prompt: &str,
        preset: &str,
        handoff: Option<StepHandoff>,
    ) -> WorkflowAction {
        WorkflowAction::SendStep {
            index,
            prompt: prompt.to_string(),
            agent_preset: Some(preset.to_string()),
            session: StepSessionPlan::SwitchSession {
                preset: preset.to_string(),
            },
            handoff,
        }
    }

    #[test]
    fn start_sends_first_step_and_advances_on_turn_finished() {
        let definition = workflow(vec![step("a", false), step("b", false)]);
        let mut runner = WorkflowRunner::new(&definition, "sess-1", None);
        assert_eq!(runner.session_id(), "sess-1");
        assert_eq!(runner.workflow_name(), "测试流程");
        assert_eq!(runner.total(), 2);

        let Some(action) = runner.start() else {
            panic!("有步骤时应启动");
        };
        assert_eq!(action, reuse(0, "执行 a", None));
        assert!(runner.is_running());
        assert_eq!(runner.step_state(0), WorkflowStepState::Running);
        assert_eq!(runner.step_state(1), WorkflowStepState::Pending);

        let Some(action) = runner.on_turn_finished() else {
            panic!("第一步结束应推进");
        };
        assert_eq!(action, reuse(1, "执行 b", None));
        assert_eq!(runner.current_index(), 1);
        assert_eq!(runner.step_state(0), WorkflowStepState::Done);
        assert_eq!(runner.step_state(1), WorkflowStepState::Running);

        let Some(action) = runner.on_turn_finished() else {
            panic!("最后一步结束应完成");
        };
        assert_eq!(action, WorkflowAction::Completed);
        assert_eq!(runner.phase(), &WorkflowRunPhase::Completed);
        assert!(!runner.is_active());
        assert_eq!(runner.step_state(0), WorkflowStepState::Done);
        assert_eq!(runner.step_state(1), WorkflowStepState::Done);
        assert!(runner.on_turn_finished().is_none(), "完成后不再推进");
    }

    #[test]
    fn approval_gate_pauses_and_continue_resumes() {
        let definition = workflow(vec![step("plan", true), step("build", false)]);
        let mut runner = WorkflowRunner::new(&definition, "sess-1", None);
        runner.start();
        let Some(action) = runner.on_turn_finished() else {
            panic!("闸门应暂停");
        };
        assert_eq!(action, WorkflowAction::AwaitApproval { index: 0 });
        assert_eq!(runner.phase(), &WorkflowRunPhase::AwaitingApproval);
        assert!(runner.is_active());
        assert!(!runner.is_running());
        assert_eq!(runner.step_state(0), WorkflowStepState::AwaitingApproval);
        assert_eq!(runner.step_state(1), WorkflowStepState::Pending);
        assert!(runner.on_turn_finished().is_none(), "暂停期间不重复推进");

        let Some(action) = runner.approve() else {
            panic!("确认后进入下一步");
        };
        assert_eq!(action, reuse(1, "执行 build", None));
        assert_eq!(runner.step_state(0), WorkflowStepState::Done);
        assert_eq!(runner.step_state(1), WorkflowStepState::Running);
        assert!(runner.approve().is_none(), "非暂停态不能确认");
    }

    #[test]
    fn approval_gate_on_last_step_completes_after_continue() {
        let definition = workflow(vec![step("only", true)]);
        let mut runner = WorkflowRunner::new(&definition, "sess-1", None);
        runner.start();
        assert_eq!(
            runner.on_turn_finished(),
            Some(WorkflowAction::AwaitApproval { index: 0 })
        );
        assert_eq!(runner.approve(), Some(WorkflowAction::Completed));
        assert_eq!(runner.phase(), &WorkflowRunPhase::Completed);
        assert_eq!(runner.step_state(0), WorkflowStepState::Done);
    }

    #[test]
    fn cancel_marks_current_step_cancelled_and_reports_running_turn() {
        let definition = workflow(vec![step("a", false), step("b", false)]);
        let mut runner = WorkflowRunner::new(&definition, "sess-1", None);
        runner.start();
        assert!(runner.cancel(), "运行中取消需要通知引擎 CancelTurn");
        assert_eq!(runner.phase(), &WorkflowRunPhase::Cancelled);
        assert!(!runner.is_active());
        assert_eq!(runner.step_state(0), WorkflowStepState::Cancelled);
        assert_eq!(runner.step_state(1), WorkflowStepState::Pending);
        assert!(!runner.cancel(), "重复取消不再发 CancelTurn");
        assert!(runner.on_turn_finished().is_none(), "取消后不再推进");
        assert!(runner.approve().is_none());

        // 暂停在闸门时取消：没有在跑的回合，不需要 CancelTurn。
        let mut paused = WorkflowRunner::new(&workflow(vec![step("a", true)]), "sess-2", None);
        paused.start();
        paused.on_turn_finished();
        assert!(!paused.cancel());
        assert_eq!(paused.phase(), &WorkflowRunPhase::Cancelled);
    }

    #[test]
    fn fail_marks_current_step_failed_and_is_sticky() {
        let definition = workflow(vec![step("a", false), step("b", false)]);
        let mut runner = WorkflowRunner::new(&definition, "sess-1", None);
        runner.start();
        assert!(runner.fail("boom".to_string()));
        assert_eq!(
            runner.phase(),
            &WorkflowRunPhase::Failed("boom".to_string())
        );
        assert_eq!(runner.step_state(0), WorkflowStepState::Failed);
        assert_eq!(runner.step_state(1), WorkflowStepState::Pending);
        assert!(!runner.fail("again".to_string()), "失败后不再改写");
        assert!(!runner.cancel(), "失败后取消不触发 CancelTurn");
        assert!(runner.on_turn_finished().is_none());
        assert!(runner.progress_label().contains("boom"));
    }

    #[test]
    fn empty_workflow_does_not_start() {
        let mut runner = WorkflowRunner::new(&workflow(Vec::new()), "sess-1", None);
        assert!(runner.start().is_none());
        assert_eq!(runner.total(), 0);
    }

    #[test]
    fn plan_step_session_covers_same_different_and_unset() {
        assert_eq!(
            plan_step_session(None, Some("claude-code")),
            StepSessionPlan::ReuseSession
        );
        assert_eq!(
            plan_step_session(Some("   "), Some("claude-code")),
            StepSessionPlan::ReuseSession
        );
        assert_eq!(
            plan_step_session(Some("codex"), Some("codex")),
            StepSessionPlan::ReuseSession
        );
        assert_eq!(
            plan_step_session(Some(" CODEX "), Some("codex")),
            StepSessionPlan::ReuseSession,
            "预设比较忽略首尾空白与大小写"
        );
        assert_eq!(
            plan_step_session(Some("codex"), Some("claude-code")),
            StepSessionPlan::SwitchSession {
                preset: "codex".to_string()
            }
        );
        assert_eq!(
            plan_step_session(Some("codex"), None),
            StepSessionPlan::SwitchSession {
                preset: "codex".to_string()
            },
            "当前会话预设未知时为落实步骤预设而新开会话"
        );
    }

    #[test]
    fn plan_step_sessions_tracks_effective_preset_across_steps() {
        let steps = vec![
            step_with_preset("a", false, None),
            step_with_preset("b", false, Some("codex")),
            step_with_preset("c", false, Some("codex")),
            step_with_preset("d", false, None),
            step_with_preset("e", false, Some("claude-code")),
            step_with_preset("f", false, Some("  ")),
        ];
        assert_eq!(
            plan_step_sessions(&steps, Some("claude-code")),
            vec![
                StepSessionPlan::ReuseSession,
                StepSessionPlan::SwitchSession {
                    preset: "codex".to_string()
                },
                StepSessionPlan::ReuseSession,
                StepSessionPlan::ReuseSession,
                StepSessionPlan::SwitchSession {
                    preset: "claude-code".to_string()
                },
                StepSessionPlan::ReuseSession,
            ]
        );
        assert_eq!(
            plan_step_sessions(&steps[..2], None),
            vec![
                StepSessionPlan::ReuseSession,
                StepSessionPlan::SwitchSession {
                    preset: "codex".to_string()
                },
            ]
        );
    }

    #[test]
    fn preset_launch_error_reports_missing_or_disabled_presets() {
        let catalog = vec!["claude-code".to_string(), "codex".to_string()];
        let disabled = vec!["old-agent".to_string()];
        assert_eq!(preset_launch_error("codex", &catalog, &disabled), None);
        assert_eq!(preset_launch_error("CODEX", &catalog, &disabled), None);
        assert_eq!(preset_launch_error("ghost", &[], &disabled), None);

        let Some(missing) = preset_launch_error("ghost", &catalog, &disabled) else {
            panic!("应报告缺失预设");
        };
        assert!(missing.contains("找不到") && missing.contains("ghost"));
        let Some(disabled) = preset_launch_error("old-agent", &catalog, &disabled) else {
            panic!("应报告已禁用预设");
        };
        assert!(disabled.contains("禁用") && disabled.contains("old-agent"));
        let Some(blank) = preset_launch_error("  ", &catalog, &[]) else {
            panic!("空预设应报错");
        };
        assert!(blank.contains("没有指定"));
    }

    #[test]
    fn first_step_preset_switches_when_different_and_reuses_when_same_or_unset() {
        let definition = workflow(vec![step_with_preset("a", false, Some("codex"))]);
        let mut switched =
            WorkflowRunner::new(&definition, "sess-1", Some("claude-code".to_string()));
        assert_eq!(
            switched.start(),
            Some(switch(0, "执行 a", "codex", None)),
            "第一步预设与当前会话不同也要新开会话"
        );
        assert_eq!(
            switched.session_preset(),
            Some("claude-code"),
            "切换尚未成功前不能把当前预设改成目标 Agent"
        );
        assert_eq!(switched.step_switch_preset(0), Some("codex"));
        assert!(switched.progress_label().contains("新会话 codex"));
        switched.rebind_session("sess-2".to_string(), "codex".to_string());
        assert_eq!(switched.session_preset(), Some("codex"));

        let mut same = WorkflowRunner::new(&definition, "sess-1", Some("codex".to_string()));
        assert_eq!(same.start(), Some(reuse(0, "执行 a", Some("codex"))));
        assert_eq!(same.session_preset(), Some("codex"));
        assert_eq!(same.step_switch_preset(0), None);
        assert!(!same.progress_label().contains("新会话"));

        let unset_steps = workflow(vec![step_with_preset("a", false, None)]);
        let mut unset = WorkflowRunner::new(&unset_steps, "sess-1", Some("codex".to_string()));
        assert_eq!(
            unset.start(),
            Some(reuse(0, "执行 a", Some("codex"))),
            "未设预设的步骤显式沿用当前会话预设，而不是退回 Composer"
        );
        assert_eq!(unset.session_preset(), Some("codex"));
    }

    #[test]
    fn preset_switch_mid_flow_emits_handoff_and_keeps_session_for_same_or_unset() {
        let definition = workflow(vec![
            step_with_preset("a", false, None),
            step_with_preset("b", false, Some("codex")),
            step_with_preset("c", false, None),
            step_with_preset("d", false, Some("codex")),
            step_with_preset("e", false, Some("claude-code")),
        ]);
        let mut runner =
            WorkflowRunner::new(&definition, "sess-1", Some("claude-code".to_string()));
        assert_eq!(
            runner.start(),
            Some(reuse(0, "执行 a", Some("claude-code")))
        );

        assert_eq!(
            runner.on_turn_finished(),
            Some(switch(
                1,
                "执行 b",
                "codex",
                Some(StepHandoff {
                    workflow_name: "测试流程".to_string(),
                    step_index: 1,
                    total: 5,
                    step_name: "步骤 b".to_string(),
                    previous_step_name: "步骤 a".to_string(),
                    previous_preset: Some("claude-code".to_string()),
                }),
            ))
        );
        assert_eq!(runner.session_preset(), Some("claude-code"));
        assert!(runner.progress_label().contains("新会话 codex"));
        runner.rebind_session("sess-2".to_string(), "codex".to_string());
        assert_eq!(runner.session_id(), "sess-2");
        assert_eq!(runner.session_preset(), Some("codex"));

        assert_eq!(
            runner.on_turn_finished(),
            Some(reuse(2, "执行 c", Some("codex"))),
            "未指定预设的步骤沿用当前（已切换的）会话预设"
        );
        assert_eq!(
            runner.on_turn_finished(),
            Some(reuse(3, "执行 d", Some("codex"))),
            "与当前会话相同预设的步骤不重复切换"
        );
        assert_eq!(runner.session_id(), "sess-2");

        assert_eq!(
            runner.on_turn_finished(),
            Some(switch(
                4,
                "执行 e",
                "claude-code",
                Some(StepHandoff {
                    workflow_name: "测试流程".to_string(),
                    step_index: 4,
                    total: 5,
                    step_name: "步骤 e".to_string(),
                    previous_step_name: "步骤 d".to_string(),
                    previous_preset: Some("codex".to_string()),
                }),
            ))
        );
        assert_eq!(
            runner.session_preset(),
            Some("codex"),
            "切换未确认前当前预设仍为 codex"
        );
        runner.rebind_session("sess-3".to_string(), "claude-code".to_string());
        assert_eq!(runner.session_id(), "sess-3");
        assert_eq!(runner.session_preset(), Some("claude-code"));
        assert_eq!(runner.on_turn_finished(), Some(WorkflowAction::Completed));
    }

    #[test]
    fn approval_gate_then_switch_waits_for_continue_before_handoff() {
        let definition = workflow(vec![
            step_with_preset("plan", true, None),
            step_with_preset("build", false, Some("codex")),
        ]);
        let mut runner =
            WorkflowRunner::new(&definition, "sess-1", Some("claude-code".to_string()));
        assert_eq!(
            runner.start(),
            Some(reuse(0, "执行 plan", Some("claude-code")))
        );
        assert_eq!(
            runner.on_turn_finished(),
            Some(WorkflowAction::AwaitApproval { index: 0 })
        );
        assert_eq!(
            runner.session_preset(),
            Some("claude-code"),
            "闸门等待期间不切换"
        );
        let Some(action) = runner.approve() else {
            panic!("确认后进入下一步");
        };
        assert_eq!(
            action,
            switch(
                1,
                "执行 build",
                "codex",
                Some(StepHandoff {
                    workflow_name: "测试流程".to_string(),
                    step_index: 1,
                    total: 2,
                    step_name: "步骤 build".to_string(),
                    previous_step_name: "步骤 plan".to_string(),
                    previous_preset: Some("claude-code".to_string()),
                }),
            )
        );
        assert_eq!(
            runner.session_preset(),
            Some("claude-code"),
            "确认后、切换成功前当前预设仍是 claude-code"
        );
        runner.rebind_session("sess-2".to_string(), "codex".to_string());
        assert_eq!(runner.session_preset(), Some("codex"));
        assert_eq!(runner.step_state(0), WorkflowStepState::Done);
        assert_eq!(runner.step_state(1), WorkflowStepState::Running);
    }

    #[test]
    fn last_assistant_text_since_ignores_earlier_steps_and_tool_only_turns() {
        let chat = ChatState {
            blocks: vec![
                Block::Assistant(AssistantBlock {
                    text: "更早步骤的结论".to_string(),
                    thinking: String::new(),
                    thinking_open: false,
                    streaming: false,
                    usage: None,
                    duration_ms: 0,
                    message_id: None,
                }),
                Block::User {
                    text: "执行 b".to_string(),
                    message_id: None,
                },
                Block::Tool {
                    view: ToolCallView {
                        id: "t1".to_string(),
                        tool_name: Some("bash".to_string()),
                        plugin_name: None,
                        title: "运行测试".to_string(),
                        kind: "execute".to_string(),
                        status: "completed".to_string(),
                        content: "ok".to_string(),
                        input: None,
                        output: None,
                        diffs: Vec::new(),
                        locations: Vec::new(),
                        duration_ms: Some(1),
                    },
                    expanded: false,
                },
            ],
            ..ChatState::new()
        };
        assert_eq!(
            last_assistant_text_since(&chat, 0).as_deref(),
            Some("更早步骤的结论")
        );
        assert_eq!(
            last_assistant_text_since(&chat, 1),
            None,
            "基线之后只有工具调用时必须返回 None，不能拿更早步骤的助手回复充数"
        );
        assert_eq!(last_assistant_text_since(&chat, 99), None);
    }

    #[test]
    fn handoff_summary_caps_at_character_limit() {
        assert_eq!(capped_handoff_summary("  结论  "), "结论");
        assert_eq!(capped_handoff_summary("   "), "");

        let exact = "甲".repeat(HANDOFF_SUMMARY_MAX_CHARS);
        assert_eq!(capped_handoff_summary(&exact), exact);

        let long = format!(
            "{}{}",
            "甲".repeat(HANDOFF_SUMMARY_MAX_CHARS),
            "尾巴".repeat(40)
        );
        let capped = capped_handoff_summary(&long);
        assert!(capped.starts_with(&exact));
        assert!(!capped.contains("尾巴"), "超限部分不得带入交接摘要");
        assert!(capped.contains("已截断"));
        assert!(capped.contains(&format!("共 {} 字", HANDOFF_SUMMARY_MAX_CHARS + 80)));
    }

    #[test]
    fn handoff_prompt_is_explicit_about_partial_context_and_caps_summary() {
        let handoff = StepHandoff {
            workflow_name: "交付流程".to_string(),
            step_index: 1,
            total: 3,
            step_name: "实现改动".to_string(),
            previous_step_name: "需求拆解".to_string(),
            previous_preset: Some("claude-code".to_string()),
        };
        let prompt = build_handoff_prompt("执行 build", &handoff, Some("  已完成拆解  "));
        assert!(prompt.contains("【工作流交接】"));
        assert!(prompt.contains("第 2/3 步"));
        assert!(prompt.contains("交付流程"));
        assert!(prompt.contains("实现改动"));
        assert!(prompt.contains("需求拆解"));
        assert!(prompt.contains("claude-code"));
        assert!(prompt.contains("不是完整上下文"));
        assert!(prompt.contains("已完成拆解"));
        assert!(prompt.ends_with("执行 build"));

        let missing = build_handoff_prompt("执行 build", &handoff, None);
        assert!(missing.contains("没有可用的文字回复摘要"));
        assert!(missing.ends_with("执行 build"));
        let blank = build_handoff_prompt("执行 build", &handoff, Some("   "));
        assert!(blank.contains("没有可用的文字回复摘要"));

        let unknown = build_handoff_prompt(
            "执行 build",
            &StepHandoff {
                previous_preset: None,
                ..handoff.clone()
            },
            None,
        );
        assert!(unknown.contains("Agent：未知"));

        let long = format!(
            "{}{}",
            "甲".repeat(HANDOFF_SUMMARY_MAX_CHARS),
            "不应出现的尾部"
        );
        let capped = build_handoff_prompt("执行 build", &handoff, Some(&long));
        assert!(capped.contains("已截断"));
        assert!(!capped.contains("不应出现的尾部"));
    }
}

#[cfg(test)]
mod blueprint_render_tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use gpui_kit::component::ActiveTheme as _;
    use gpui_kit::{
        div, px, size, Bounds, Context, IntoElement, ParentElement as _, Pixels, Render, Styled,
        TestAppContext, VisualTestContext, Window,
    };
    use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};

    use super::{
        blueprint_graph, unique_agent_presets, BlueprintStyle, WorkflowAction, WorkflowRunner,
        WorkflowStepState, BLUEPRINT_CARD_MAX_HEIGHT,
    };
    use crate::shell::workbench::view::Palette;

    /// 只渲染蓝图节点图的最小宿主，直接验证几何排序与状态切换。
    struct BlueprintHarness {
        steps: Vec<WorkflowStepConfig>,
        run: Option<WorkflowRunner>,
        key: &'static str,
        motion_enabled: bool,
    }

    impl Render for BlueprintHarness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let palette = Palette::from_app(cx);
            let theme = cx.theme();
            let style = BlueprintStyle {
                palette: &palette,
                danger: theme.danger,
                success: theme.success,
                warning: theme.warning,
                motion_enabled: self.motion_enabled,
                animation_key: self.key,
                animation_generation: 0,
                max_height: BLUEPRINT_CARD_MAX_HEIGHT,
                step_plans: self.run.as_ref().map(WorkflowRunner::step_plans),
            };
            div()
                .w_full()
                .p(px(12.))
                .child(blueprint_graph(&self.steps, self.run.as_ref(), &style))
        }
    }

    fn step(id: &str, gate: bool, preset: Option<&str>) -> WorkflowStepConfig {
        WorkflowStepConfig {
            id: id.to_string(),
            name: format!("步骤 {id}"),
            prompt: format!("执行 {id}"),
            agent_preset: preset.map(str::to_string),
            approval_gate: gate,
        }
    }

    fn bounds(cx: &mut VisualTestContext, id: &'static str) -> Bounds<Pixels> {
        cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} 未渲染"))
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }

    #[test]
    fn unique_agent_presets_keep_first_seen_order() {
        let steps = vec![
            step("a", false, None),
            step("b", false, Some("codex")),
            step("c", true, Some("claude-code")),
            step("d", false, Some("codex")),
            step("e", false, Some("  ")),
        ];
        assert_eq!(unique_agent_presets(&steps), vec!["codex", "claude-code"]);
    }

    #[gpui_kit::test]
    fn blueprint_renders_vertical_nodes_with_gate_between_steps(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let steps = vec![
            step("a", false, Some("claude-code")),
            step("b", true, Some("codex")),
            step("c", false, None),
        ];
        let (_harness, cx) = cx.add_window_view(|_window, _cx| BlueprintHarness {
            steps,
            run: None,
            key: "card:test-flow",
            motion_enabled: false,
        });
        cx.simulate_resize(size(px(560.), px(720.)));
        draw(cx);

        let first = bounds(cx, "wb-workflow-step-0");
        let second = bounds(cx, "wb-workflow-step-1");
        let gate = bounds(cx, "wb-workflow-gate-1");
        let third = bounds(cx, "wb-workflow-step-2");
        let end = bounds(cx, "wb-workflow-end");

        assert!(first.size.height >= px(48.), "节点应为双段卡片而非单行");
        assert!(first.origin.y < second.origin.y, "步骤按顺序自上而下排列");
        assert!(second.origin.y < gate.origin.y, "闸门节点紧跟带闸门的步骤");
        assert!(gate.origin.y < third.origin.y, "闸门节点在下一步之前");
        assert!(third.origin.y < end.origin.y, "终点节点在最后一步之后");
        assert!(
            first.right() <= px(560.),
            "节点宽度不应超出可用宽度: {first:?}"
        );
        assert!(
            cx.debug_bounds("wb-workflow-agent-0").is_some(),
            "带预设的步骤应渲染 Agent 标记"
        );
        assert!(
            cx.debug_bounds("wb-workflow-gate-0").is_none(),
            "无闸门的步骤不应渲染闸门节点"
        );
    }

    #[gpui_kit::test]
    fn blueprint_progress_tracks_running_gate_and_done_states(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let definition = WorkflowDefinition {
            id: "progress-flow".to_string(),
            name: "进度流程".to_string(),
            description: String::new(),
            steps: vec![step("a", false, None), step("b", true, Some("codex"))],
        };
        let mut runner = WorkflowRunner::new(
            &definition,
            "sess-blueprint",
            Some("claude-code".to_string()),
        );
        runner.start();
        assert_eq!(runner.step_state(0), WorkflowStepState::Running);
        assert_eq!(runner.step_state(1), WorkflowStepState::Pending);

        let (harness, cx) = cx.add_window_view(|_window, _cx| BlueprintHarness {
            steps: definition.steps.clone(),
            run: Some(runner),
            key: "progress:test",
            motion_enabled: true,
        });
        cx.simulate_resize(size(px(520.), px(720.)));
        draw(cx);

        let first = bounds(cx, "wb-workflow-step-0");
        let second = bounds(cx, "wb-workflow-step-1");
        let gate = bounds(cx, "wb-workflow-gate-1");
        let end = bounds(cx, "wb-workflow-end");
        assert!(first.origin.y < second.origin.y);
        assert!(second.origin.y < gate.origin.y);
        assert!(gate.origin.y < end.origin.y);
        assert!(
            cx.debug_bounds("wb-workflow-switch-1").is_some(),
            "切换到新预设的步骤应标出「新会话」"
        );
        assert!(
            cx.debug_bounds("wb-workflow-switch-0").is_none(),
            "沿用当前会话的步骤不应标新会话"
        );

        // 第一步结束 → 第二步运行中。
        harness.update(cx, |harness, cx| {
            let run = harness.run.as_mut().expect("runner 存在");
            let action = run.on_turn_finished().expect("推进到第二步");
            assert!(matches!(
                action,
                WorkflowAction::SendStep {
                    index: 1,
                    session: super::StepSessionPlan::SwitchSession { .. },
                    handoff: Some(_),
                    ..
                }
            ));
            assert_eq!(run.step_state(0), WorkflowStepState::Done);
            assert_eq!(run.step_state(1), WorkflowStepState::Running);
            cx.notify();
        });
        draw(cx);
        assert!(bounds(cx, "wb-workflow-step-0").origin.y < px(720.));
        assert!(bounds(cx, "wb-workflow-gate-1").origin.y < px(720.));

        // 第二步回结束 → 停在人工确认闸门，节点与闸门仍挂载。
        harness.update(cx, |harness, cx| {
            let run = harness.run.as_mut().expect("runner 存在");
            assert_eq!(
                run.on_turn_finished(),
                Some(WorkflowAction::AwaitApproval { index: 1 })
            );
            assert_eq!(run.step_state(1), WorkflowStepState::AwaitingApproval);
            cx.notify();
        });
        draw(cx);
        let gate_waiting = bounds(cx, "wb-workflow-gate-1");
        assert!(gate_waiting.size.height >= px(40.));
        assert!(gate_waiting.origin.y < bounds(cx, "wb-workflow-end").origin.y);

        // 确认闸门 → 全部完成。
        harness.update(cx, |harness, cx| {
            let run = harness.run.as_mut().expect("runner 存在");
            assert_eq!(run.approve(), Some(WorkflowAction::Completed));
            assert_eq!(run.step_state(0), WorkflowStepState::Done);
            assert_eq!(run.step_state(1), WorkflowStepState::Done);
            cx.notify();
        });
        draw(cx);
        assert!(bounds(cx, "wb-workflow-step-0").origin.y < bounds(cx, "wb-workflow-end").origin.y);
    }
}
