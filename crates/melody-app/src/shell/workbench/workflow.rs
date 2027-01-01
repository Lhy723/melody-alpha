//! Kettu 风格工作流：顺序 / 并行组执行状态机、首页发起卡与运行进度条。
//!
//! 状态机 [`WorkflowRunner`] 与 GPUI 解耦：顺序步骤发一条提示词到现有引擎会话，
//! 等 `TurnFinished` 后推进；连续且同名非空 `parallel_group` 的多个步骤并发执行，
//! 每步独占一个新会话，全部完成后才推进。带人工确认闸门的步骤（或并行组）在
//! 所有前置步骤结束后暂停，等用户点「继续」再进入下一步，点「停止」则取消当前
//! 回合并结束整条工作流。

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
use melody_core::config::{effective_approval_gate_count, WorkflowDefinition, WorkflowStepConfig};
use melody_engine::EngineCmd;

use super::agent_icon;
use super::chat::{Block, ChatState};
use super::view::{probe, probe_dynamic, Palette, WorkbenchView};
use crate::motion;
use crate::theme_bridge::{CAPTION_FONT_SIZE, SMALL_FONT_SIZE, WEIGHT_MEDIUM, WEIGHT_SEMIBOLD};

/// Kettu 蓝图标题字号（`--text-row`）。
const BLUEPRINT_TITLE_FONT_SIZE: f32 = 13.0;
/// Kettu 蓝图标题行高（`--text-control--line-height`）。
const BLUEPRINT_TITLE_LINE_HEIGHT: f32 = 18.0;
/// Kettu 步骤元信息行高（`--text-meta--line-height`）。
const STEP_META_LINE_HEIGHT: f32 = 16.0;
/// Kettu 说明行高（`--text-caption--line-height`）。
const CAPTION_LINE_HEIGHT: f32 = 16.0;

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
    /// 并行组步骤：必须独占一个新会话；`preset` 为 None 时回退到当前 / Composer 预设。
    Parallel { preset: Option<String> },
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

fn normalize_parallel_group(step: &WorkflowStepConfig) -> Option<&str> {
    step.parallel_group
        .as_deref()
        .map(str::trim)
        .filter(|group| !group.is_empty())
}

/// 一组连续步骤的执行单元：同一非空并行组的连续多步并发，其余单步顺序执行。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WorkflowBatch {
    /// 批内步骤下标（按工作流顺序）。
    pub(super) indices: Vec<usize>,
    /// 仅真正并行的批次（批内至少两步）带有组名；顺序批为 `None`。
    pub(super) parallel_group: Option<String>,
}

impl WorkflowBatch {
    pub(super) fn is_parallel(&self) -> bool {
        self.parallel_group.is_some()
    }

    pub(super) fn first(&self) -> usize {
        self.indices.first().copied().unwrap_or(0)
    }

    pub(super) fn last(&self) -> usize {
        self.indices.last().copied().unwrap_or(0)
    }

    /// 组内最后一个带人工确认闸门的步骤下标；闸门等整组完成后再停下。
    pub(super) fn gate_index(&self, steps: &[WorkflowStepConfig]) -> Option<usize> {
        self.indices
            .iter()
            .rev()
            .copied()
            .find(|index| steps.get(*index).is_some_and(|step| step.approval_gate))
    }
}

/// 把步骤序列切成执行批次。
///
/// 连续多个步骤共享同一个非空 `parallel_group` 时合成一个并行批；只有一步的组、
/// 未设组的步骤以及相邻但组名不同的步骤都各自成为顺序批，行为与旧版完全一致。
pub(super) fn plan_step_batches(steps: &[WorkflowStepConfig]) -> Vec<WorkflowBatch> {
    let mut batches = Vec::new();
    let mut index = 0;
    while index < steps.len() {
        if let Some(group) = normalize_parallel_group(&steps[index]) {
            let mut end = index + 1;
            while end < steps.len() && normalize_parallel_group(&steps[end]) == Some(group) {
                end += 1;
            }
            if end - index >= 2 {
                batches.push(WorkflowBatch {
                    parallel_group: Some(group.to_string()),
                    indices: (index..end).collect(),
                });
                index = end;
                continue;
            }
        }
        batches.push(WorkflowBatch {
            indices: vec![index],
            parallel_group: None,
        });
        index += 1;
    }
    batches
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

/// 从起始会话的预设出发，按批次顺序算出每个步骤的会话形态。
///
/// 顺序步骤沿用既有复用 / 切换规则；并行组里的每一步都规划为独占新会话，
/// 目标预设取步骤自身预设，未设则沿用进入该组时的当前预设。
pub(super) fn plan_step_sessions(
    steps: &[WorkflowStepConfig],
    initial_preset: Option<&str>,
) -> Vec<StepSessionPlan> {
    let batches = plan_step_batches(steps);
    let mut current = normalize_preset(initial_preset).map(str::to_string);
    let mut plans = vec![StepSessionPlan::ReuseSession; steps.len()];
    for batch in batches {
        if batch.is_parallel() {
            let group_base = current.clone();
            let mut last_target = None;
            for &index in &batch.indices {
                let step = &steps[index];
                let target = normalize_preset(step.agent_preset.as_deref())
                    .map(str::to_string)
                    .or_else(|| group_base.clone());
                plans[index] = StepSessionPlan::Parallel {
                    preset: target.clone(),
                };
                last_target = target;
            }
            if let Some(target) = last_target {
                current = Some(target);
            }
        } else {
            let index = batch.first();
            let plan = plan_step_session(steps[index].agent_preset.as_deref(), current.as_deref());
            if let StepSessionPlan::SwitchSession { preset } = &plan {
                current = Some(preset.clone());
            }
            plans[index] = plan;
        }
    }
    plans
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

/// 并行组中单个步骤的派发动作。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ParallelStepDispatch {
    /// 步骤下标（0 起）。
    pub(super) index: usize,
    /// 发给该步骤新会话的提示词。
    pub(super) prompt: String,
    /// 目标 Agent 预设；`None` 时视图回退到 Composer 当前预设。
    pub(super) agent_preset: Option<String>,
    /// 从上一批切换过来时的交接元数据（摘要由视图补齐）。
    pub(super) handoff: Option<StepHandoff>,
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
    /// 并行组：批内每个步骤各自新开会话并发派发。
    SendParallel { steps: Vec<ParallelStepDispatch> },
    /// 回合已结束，停在人工确认闸门。
    AwaitApproval { index: usize },
    /// 全部步骤完成。
    Completed,
    /// 已取消。
    Cancelled,
}

/// 一条工作流的执行状态机（顺序步骤 + 并行组）。
pub(super) struct WorkflowRunner {
    workflow_name: String,
    steps: Vec<WorkflowStepConfig>,
    /// 按并行组切好的执行批次。
    batches: Vec<WorkflowBatch>,
    /// 当前执行到哪个批次。
    current_batch: usize,
    phase: WorkflowRunPhase,
    /// 当前主会话（顺序步骤所在会话，或刚完成的并行组的最后一步会话）。
    session_id: String,
    /// 主会话实际使用的 Agent 预设（切换成功后才更新）。
    current_preset: Option<String>,
    /// 从起始会话预设算出的每步会话形态。
    step_plans: Vec<StepSessionPlan>,
    /// 当前批派发时的对话块基线；交接摘要只扫描这之后的内容。
    step_block_baseline: usize,
    /// 每一步当前状态；未到达的步骤保持 `Pending`。
    step_states: Vec<WorkflowStepState>,
    /// 当前批已绑定会话的步骤：步骤下标 -> 会话 id。
    active_sessions: Vec<(usize, String)>,
    /// 失败发生在哪一步（用于「记录哪一步失败」）。
    failed_step: Option<usize>,
}

impl WorkflowRunner {
    pub(super) fn new(
        workflow: &WorkflowDefinition,
        session_id: &str,
        session_preset: Option<String>,
    ) -> Self {
        let current_preset = normalize_preset(session_preset.as_deref()).map(str::to_string);
        let step_plans = plan_step_sessions(&workflow.steps, current_preset.as_deref());
        let batches = plan_step_batches(&workflow.steps);
        let step_states = vec![WorkflowStepState::Pending; workflow.steps.len()];
        Self {
            workflow_name: workflow.name.clone(),
            steps: workflow.steps.clone(),
            batches,
            current_batch: 0,
            phase: WorkflowRunPhase::Running,
            session_id: session_id.to_string(),
            current_preset,
            step_plans,
            step_block_baseline: 0,
            step_states,
            active_sessions: Vec::new(),
            failed_step: None,
        }
    }

    /// 从第一批开始；没有步骤时返回 `None`。
    pub(super) fn start(&mut self) -> Option<WorkflowAction> {
        if self.steps.is_empty() {
            return None;
        }
        self.current_batch = 0;
        self.phase = WorkflowRunPhase::Running;
        self.step_states = vec![WorkflowStepState::Pending; self.steps.len()];
        self.active_sessions.clear();
        self.failed_step = None;
        Some(self.dispatch_batch(0))
    }

    fn dispatch_batch(&mut self, batch_index: usize) -> WorkflowAction {
        let Some(batch) = self.batches.get(batch_index).cloned() else {
            self.phase = WorkflowRunPhase::Completed;
            return WorkflowAction::Completed;
        };
        for &index in &batch.indices {
            if let Some(state) = self.step_states.get_mut(index) {
                *state = WorkflowStepState::Running;
            }
        }
        if batch.is_parallel() {
            self.parallel_send_action(&batch)
        } else {
            self.send_action(batch.first())
        }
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
            StepSessionPlan::SwitchSession { .. } | StepSessionPlan::Parallel { .. }
                if index > 0 =>
            {
                Some(StepHandoff {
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
                })
            }
            _ => None,
        };
        let agent_preset = match &plan {
            StepSessionPlan::SwitchSession { preset } => Some(preset.clone()),
            StepSessionPlan::Parallel { preset } => preset.clone(),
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

    /// 并行组的派发动作：每个步骤各自带目标预设与交接元数据。
    fn parallel_send_action(&mut self, batch: &WorkflowBatch) -> WorkflowAction {
        let previous_step = batch
            .first()
            .checked_sub(1)
            .and_then(|index| self.steps.get(index))
            .cloned();
        let previous_preset = self.current_preset.clone();
        let steps = batch
            .indices
            .iter()
            .map(|&index| {
                let step = self
                    .steps
                    .get(index)
                    .cloned()
                    .unwrap_or_else(WorkflowStepConfig::default);
                let agent_preset = match self.step_plans.get(index) {
                    Some(StepSessionPlan::Parallel { preset }) => preset.clone(),
                    _ => normalize_preset(step.agent_preset.as_deref())
                        .map(str::to_string)
                        .or_else(|| previous_preset.clone()),
                };
                let handoff = previous_step.as_ref().map(|previous| StepHandoff {
                    workflow_name: self.workflow_name.clone(),
                    step_index: index,
                    total: self.steps.len(),
                    step_name: step.name.clone(),
                    previous_step_name: previous.name.clone(),
                    previous_preset: previous_preset.clone(),
                });
                ParallelStepDispatch {
                    index,
                    prompt: step.prompt,
                    agent_preset,
                    handoff,
                }
            })
            .collect();
        WorkflowAction::SendParallel { steps }
    }

    /// 视图为顺序步骤的新会话落库并激活后，把 runner 当前会话改绑过去。
    ///
    /// 只有切换真正成功才更新当前预设：失败的切换保留原会话预设，进度卡上的
    /// 当前 Agent 才不会显示一个从未启动过的预设。
    pub(super) fn rebind_session(&mut self, session_id: String, preset: String) {
        self.session_id = session_id.clone();
        self.current_preset = normalize_preset(Some(preset.as_str())).map(str::to_string);
        if let Some(batch) = self.batches.get(self.current_batch) {
            if !batch.is_parallel() {
                let index = batch.first();
                self.active_sessions.retain(|(step, _)| *step != index);
                self.active_sessions.push((index, session_id));
            }
        }
    }

    /// 并行组某一步的新会话创建成功后绑定到该步骤。
    ///
    /// 组内最后一步的会话与预设成为整组完成后的主会话；其他并行会话记录在
    /// `active_sessions`，用于进度卡归属与回合 / 错误事件路由。
    pub(super) fn bind_parallel_session(
        &mut self,
        step_index: usize,
        session_id: String,
        preset: String,
    ) {
        self.active_sessions
            .retain(|(index, _)| *index != step_index);
        self.active_sessions.push((step_index, session_id.clone()));
        let normalized = normalize_preset(Some(preset.as_str())).map(str::to_string);
        if let Some(plan) = self.step_plans.get_mut(step_index) {
            if normalized.is_some() {
                *plan = StepSessionPlan::Parallel {
                    preset: normalized.clone(),
                };
            }
        }
        if let Some(batch) = self.batches.get(self.current_batch) {
            if batch.is_parallel() && step_index == batch.last() {
                self.session_id = session_id;
                if normalized.is_some() {
                    self.current_preset = normalized;
                }
            }
        }
    }

    /// 当前步骤派发时的对话块基线。
    pub(super) fn step_block_baseline(&self) -> usize {
        self.step_block_baseline
    }

    pub(super) fn set_step_block_baseline(&mut self, baseline: usize) {
        self.step_block_baseline = baseline;
    }

    /// 当前批的回合正常结束（顺序执行单测兼容入口：按批内顺序结束第一个运行中步骤）。
    #[cfg(test)]
    pub(super) fn on_turn_finished(&mut self) -> Option<WorkflowAction> {
        if self.phase != WorkflowRunPhase::Running {
            return None;
        }
        let batch = self.batches.get(self.current_batch)?;
        let index = batch
            .indices
            .iter()
            .copied()
            .find(|index| self.step_state(*index) == WorkflowStepState::Running)?;
        self.finish_step(index)
    }

    /// 某个会话的回合正常结束：按会话找到对应步骤并推进。
    pub(super) fn on_turn_finished_in(&mut self, session_id: &str) -> Option<WorkflowAction> {
        if self.phase != WorkflowRunPhase::Running {
            return None;
        }
        let index = self.step_for_session(session_id)?;
        if self.step_state(index) != WorkflowStepState::Running {
            return None;
        }
        self.finish_step(index)
    }

    fn finish_step(&mut self, index: usize) -> Option<WorkflowAction> {
        if self.step_states.get(index).copied() != Some(WorkflowStepState::Running) {
            return None;
        }
        self.step_states[index] = WorkflowStepState::Done;
        let batch = self.batches.get(self.current_batch)?.clone();
        let all_done = batch
            .indices
            .iter()
            .all(|&step| self.step_state(step) == WorkflowStepState::Done);
        if !all_done {
            return None;
        }
        if batch.is_parallel() {
            self.commit_batch_primary(&batch);
        }
        if let Some(gate_index) = batch.gate_index(&self.steps) {
            if let Some(state) = self.step_states.get_mut(gate_index) {
                *state = WorkflowStepState::AwaitingApproval;
            }
            self.phase = WorkflowRunPhase::AwaitingApproval;
            return Some(WorkflowAction::AwaitApproval { index: gate_index });
        }
        Some(self.advance())
    }

    /// 并行组全部完成后，把主会话与当前预设落到组内最后一步的会话上，
    /// 后续顺序步骤从那里继续。
    fn commit_batch_primary(&mut self, batch: &WorkflowBatch) {
        if !batch.is_parallel() {
            return;
        }
        let last = batch.last();
        if let Some((_, session_id)) = self
            .active_sessions
            .iter()
            .find(|(index, _)| *index == last)
        {
            self.session_id = session_id.clone();
        }
        if let Some(StepSessionPlan::Parallel {
            preset: Some(preset),
        }) = self.step_plans.get(last)
        {
            self.current_preset = normalize_preset(Some(preset.as_str())).map(str::to_string);
        }
    }

    /// 用户确认当前闸门：进入下一批或完成。
    pub(super) fn approve(&mut self) -> Option<WorkflowAction> {
        if self.phase != WorkflowRunPhase::AwaitingApproval {
            return None;
        }
        let batch = self.batches.get(self.current_batch)?.clone();
        if let Some(gate_index) = batch.gate_index(&self.steps) {
            if self.step_states.get(gate_index).copied()
                == Some(WorkflowStepState::AwaitingApproval)
            {
                self.step_states[gate_index] = WorkflowStepState::Done;
            }
        }
        Some(self.advance())
    }

    fn advance(&mut self) -> WorkflowAction {
        let next_batch = self.current_batch + 1;
        if next_batch < self.batches.len() {
            self.current_batch = next_batch;
            self.phase = WorkflowRunPhase::Running;
            self.active_sessions.clear();
            self.dispatch_batch(next_batch)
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
        for state in &mut self.step_states {
            if matches!(
                state,
                WorkflowStepState::Running | WorkflowStepState::AwaitingApproval
            ) {
                *state = WorkflowStepState::Cancelled;
            }
        }
        self.phase = WorkflowRunPhase::Cancelled;
        was_running
    }

    /// 标记失败（通用入口：顺序批标记当前步，并行批标记批内第一步）；已结束的运行不再改写。
    pub(super) fn fail(&mut self, message: String) -> bool {
        let index = self
            .batches
            .get(self.current_batch)
            .map(WorkflowBatch::first)
            .unwrap_or(0);
        self.fail_at(index, message)
    }

    /// 把指定步骤标记失败：记录失败步骤、把同批未分发的剩余步骤退回 Pending，
    /// 已绑定的并发步骤标记为 Cancelled（调用方会取消它们的回合）。
    pub(super) fn fail_step(&mut self, index: usize, message: String) -> bool {
        self.fail_at(index, message)
    }

    fn fail_at(&mut self, index: usize, message: String) -> bool {
        if matches!(
            self.phase,
            WorkflowRunPhase::Completed | WorkflowRunPhase::Cancelled | WorkflowRunPhase::Failed(_)
        ) {
            return false;
        }
        let failed_index = if index < self.steps.len() { index } else { 0 };
        let batch = self.batches.get(self.current_batch).cloned();
        let parallel = batch.as_ref().is_some_and(WorkflowBatch::is_parallel);
        if let Some(state) = self.step_states.get_mut(failed_index) {
            *state = WorkflowStepState::Failed;
        }
        if let Some(batch) = batch.as_ref().filter(|batch| batch.is_parallel()) {
            for &step_index in &batch.indices {
                if step_index == failed_index {
                    continue;
                }
                if self.step_states.get(step_index).copied() == Some(WorkflowStepState::Running) {
                    let bound = self
                        .active_sessions
                        .iter()
                        .any(|(index, _)| *index == step_index);
                    self.step_states[step_index] = if bound {
                        WorkflowStepState::Cancelled
                    } else {
                        WorkflowStepState::Pending
                    };
                }
            }
        }
        self.failed_step = Some(failed_index);
        let message = if parallel {
            let name = self
                .steps
                .get(failed_index)
                .map(|step| step.name.clone())
                .unwrap_or_else(|| format!("第 {} 步", failed_index + 1));
            format!("步骤「{name}」失败：{message}")
        } else {
            message
        };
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

    /// 是否拥有该会话（主会话或当前并行批里某个步骤的会话）。
    pub(super) fn owns_session(&self, session_id: &str) -> bool {
        self.session_id == session_id || self.active_sessions.iter().any(|(_, id)| id == session_id)
    }

    /// 本运行涉及的全部会话：主会话加上当前并行批里已绑定的会话。
    pub(super) fn owned_sessions(&self) -> Vec<String> {
        let mut sessions = vec![self.session_id.clone()];
        for (_, id) in &self.active_sessions {
            if !sessions.iter().any(|existing| existing == id) {
                sessions.push(id.clone());
            }
        }
        sessions
    }

    /// 该会话是否正被工作流占用来抑制排队派发。
    ///
    /// 主会话可能被后续步骤复用，活动期间一直保留；并行组里已经完成的非主会话
    /// 不再属于活动工作流，其排队消息可在空闲时正常派发。
    pub(super) fn session_workflow_active(&self, session_id: &str) -> bool {
        if !self.owns_session(session_id) || !self.is_active() {
            return false;
        }
        if self.session_id == session_id {
            return true;
        }
        self.step_for_session(session_id).is_some_and(|index| {
            matches!(
                self.step_state(index),
                WorkflowStepState::Running | WorkflowStepState::AwaitingApproval
            )
        })
    }

    /// 某个会话对应的当前步骤下标。
    pub(super) fn step_for_session(&self, session_id: &str) -> Option<usize> {
        if let Some((index, _)) = self.active_sessions.iter().find(|(_, id)| id == session_id) {
            return Some(*index);
        }
        let batch = self.batches.get(self.current_batch)?;
        if batch.is_parallel() {
            return None;
        }
        (self.session_id == session_id).then(|| batch.first())
    }

    /// 该会话当前是否正有一个工作流步骤在运行（用于状态同步）。
    pub(super) fn session_step_running(&self, session_id: &str) -> bool {
        self.is_running()
            && self
                .step_for_session(session_id)
                .is_some_and(|index| self.step_state(index) == WorkflowStepState::Running)
    }

    /// 当前批里正在运行步骤的会话；顺序批尚未绑定时回退到主会话。
    pub(super) fn running_sessions(&self) -> Vec<String> {
        let mut sessions: Vec<String> = self
            .active_sessions
            .iter()
            .filter(|(index, _)| self.step_state(*index) == WorkflowStepState::Running)
            .map(|(_, id)| id.clone())
            .collect();
        if sessions.is_empty()
            && self.phase == WorkflowRunPhase::Running
            && self
                .batches
                .get(self.current_batch)
                .is_some_and(|batch| !batch.is_parallel())
        {
            sessions.push(self.session_id.clone());
        }
        sessions
    }

    /// 除指定会话外，当前批里仍在运行步骤的会话（失败 / 停止时取消兄弟步骤）。
    pub(super) fn running_sessions_excluding(&self, session_id: &str) -> Vec<String> {
        self.running_sessions()
            .into_iter()
            .filter(|id| id != session_id)
            .collect()
    }

    /// 当前并行组完成后将接手后续步骤的主会话（组内最后一步的会话）。
    pub(super) fn parallel_primary_session(&self) -> Option<&str> {
        let batch = self.current_batch_parallel()?;
        let last = batch.last();
        self.active_sessions
            .iter()
            .find(|(index, _)| *index == last)
            .map(|(_, id)| id.as_str())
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
            Some(StepSessionPlan::Parallel {
                preset: Some(preset),
            }) => Some(preset.as_str()),
            _ => None,
        }
    }

    fn switch_suffix(&self) -> String {
        match self.step_plans.get(self.current_index()) {
            Some(StepSessionPlan::SwitchSession { .. }) => self
                .step_switch_preset(self.current_index())
                .map(|preset| format!(" · 新会话 {preset}"))
                .unwrap_or_default(),
            _ => String::new(),
        }
    }

    pub(super) fn workflow_name(&self) -> &str {
        &self.workflow_name
    }

    pub(super) fn steps(&self) -> &[WorkflowStepConfig] {
        &self.steps
    }

    pub(super) fn current_index(&self) -> usize {
        self.batches
            .get(self.current_batch)
            .map(WorkflowBatch::first)
            .unwrap_or(0)
    }

    pub(super) fn total(&self) -> usize {
        self.steps.len()
    }

    pub(super) fn current_step(&self) -> Option<&WorkflowStepConfig> {
        self.steps.get(self.current_index())
    }

    fn current_batch_parallel(&self) -> Option<&WorkflowBatch> {
        self.batches
            .get(self.current_batch)
            .filter(|batch| batch.is_parallel())
    }

    /// 某一步在进度视图里的状态。
    pub(super) fn step_state(&self, index: usize) -> WorkflowStepState {
        self.step_states
            .get(index)
            .copied()
            .unwrap_or(WorkflowStepState::Pending)
    }

    /// 失败发生在哪一步（并行组里用于记录具体失败步骤）。
    pub(super) fn failed_step(&self) -> Option<usize> {
        self.failed_step
    }

    /// 进度摘要文案。
    pub(super) fn progress_label(&self) -> String {
        match &self.phase {
            WorkflowRunPhase::Running => {
                if let Some(batch) = self.current_batch_parallel() {
                    return format!(
                        "并行组「{}」· 第 {}-{}/{} 步",
                        batch.parallel_group.as_deref().unwrap_or(""),
                        batch.first() + 1,
                        batch.last() + 1,
                        self.total(),
                    );
                }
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
                if let Some(batch) = self.current_batch_parallel() {
                    return format!(
                        "等待确认 · 并行组「{}」· 第 {}-{}/{} 步",
                        batch.parallel_group.as_deref().unwrap_or(""),
                        batch.first() + 1,
                        batch.last() + 1,
                        self.total(),
                    );
                }
                let name = self
                    .current_step()
                    .map(|step| step.name.as_str())
                    .unwrap_or("步骤");
                format!(
                    "等待确认 · 第 {}/{} 步 · {name}{}",
                    self.current_index() + 1,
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
        // 闸门等待期间用户可能往非主并行会话里排了消息；`approve` 推进批次会清空
        // `active_sessions`，所以先在确认成功前把组内队列归并到主会话。
        let Some((primary, others)) = self.workflow_run.as_ref().map(|runner| {
            let primary = runner.session_id().to_string();
            let others: Vec<String> = runner
                .owned_sessions()
                .into_iter()
                .filter(|id| id != &primary)
                .collect();
            (primary, others)
        }) else {
            return;
        };
        let Some(action) = self
            .workflow_run
            .as_mut()
            .and_then(|runner| runner.approve())
        else {
            return;
        };
        for other in others {
            self.transfer_queued_prompts(&other, &primary);
        }
        self.dispatch_workflow_action(action, cx);
        // 若这是最后一个闸门（工作流直接完成），把排队消息及时派发出去。
        if self
            .workflow_run
            .as_ref()
            .is_some_and(|runner| !runner.is_active())
        {
            self.flush_retired_workflow_queues(None, cx);
        }
    }

    /// 用户点「停止」：取消当前回合并结束整条工作流。
    pub(super) fn stop_workflow(&mut self, cx: &mut Context<Self>) {
        let Some(runner) = self.workflow_run.as_mut() else {
            return;
        };
        let mut targets = runner.running_sessions();
        if targets.is_empty() && runner.is_running() {
            targets.push(runner.session_id().to_string());
        }
        let was_running = runner.cancel();
        if was_running {
            for session_id in targets {
                self.send_engine(EngineCmd::CancelTurn { session_id });
            }
        }
        // 在闸门等待时停止不会再有引擎 Idle 事件；把空闲且未暂停的排队消息及时派发。
        self.flush_retired_workflow_queues(None, cx);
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

    /// 当前会话正在运行的工作流（没有则 `None`）；并行组批内每个步骤的会话都归属同一条运行。
    pub(super) fn workflow_run_for(&self, session_id: &str) -> Option<&WorkflowRunner> {
        self.workflow_run
            .as_ref()
            .filter(|run| run.owns_session(session_id))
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
        if !runner.is_running() || runner.step_for_session(session_id).is_none() {
            return;
        }
        let mut retire_queue_to: Option<String> = None;
        let mut consolidate_queues: Option<(String, Vec<String>)> = None;
        let action = if stop_reason == "cancelled" {
            let targets = runner.running_sessions_excluding(session_id);
            let was_running = runner.cancel();
            if was_running {
                for target in targets {
                    self.send_engine(EngineCmd::CancelTurn { session_id: target });
                }
            }
            Some(WorkflowAction::Cancelled)
        } else {
            let finishing_step = runner.step_for_session(session_id);
            let primary = runner.parallel_primary_session().map(str::to_string);
            let action = runner.on_turn_finished_in(session_id);
            if let (Some(primary), Some(index)) = (primary.clone(), finishing_step) {
                if primary != session_id
                    && runner.step_state(index) == WorkflowStepState::Done
                    && runner.failed_step().is_none()
                {
                    // 非主并行会话不再被后续步骤复用，把它排队的消息转交给组内主会话，
                    // 避免工作流结束后队列卡在旧会话。
                    retire_queue_to = Some(primary);
                }
            }
            if action.is_some() {
                if let Some(primary) = primary {
                    let others: Vec<String> = runner
                        .owned_sessions()
                        .into_iter()
                        .filter(|id| id != &primary)
                        .collect();
                    if !others.is_empty() {
                        consolidate_queues = Some((primary, others));
                    }
                }
            }
            action
        };
        if let Some(primary) = retire_queue_to {
            self.transfer_queued_prompts(session_id, &primary);
        }
        if let Some((primary, others)) = consolidate_queues {
            for other in others {
                self.transfer_queued_prompts(&other, &primary);
            }
        }
        if let Some(action) = action {
            self.dispatch_workflow_action(action, cx);
        } else {
            cx.notify();
        }
        // 工作流已进入非活动阶段（完成 / 取消 / 失败）时，把主会话及其他组内会话里
        // 仍留着的排队消息在空闲且未暂停时立即派发；跳过刚结束的会话，它同一批随后的
        // `Status Idle` 会负责自己的队列，避免提前派发后被覆盖回 Idle。
        self.flush_retired_workflow_queues(Some(session_id), cx);
    }

    /// 引擎报错：把运行中的工作流标记为失败；并行组里取消仍在运行的兄弟步骤。
    pub(super) fn on_workflow_error(
        &mut self,
        session_id: &str,
        message: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(runner) = self.workflow_run.as_mut() else {
            return;
        };
        let Some(index) = runner.step_for_session(session_id) else {
            return;
        };
        let targets = runner.running_sessions_excluding(session_id);
        if runner.fail_step(index, message.to_string()) {
            for target in targets {
                self.send_engine(EngineCmd::CancelTurn { session_id: target });
            }
            cx.notify();
        }
    }

    /// 把状态机动作落到引擎会话。
    fn dispatch_workflow_action(&mut self, action: WorkflowAction, cx: &mut Context<Self>) {
        match action {
            WorkflowAction::SendStep {
                index,
                prompt,
                agent_preset,
                session,
                handoff,
            } => {
                self.dispatch_workflow_step(index, prompt, agent_preset, session, handoff, cx);
                cx.notify();
            }
            WorkflowAction::SendParallel { steps } => {
                self.dispatch_workflow_parallel(steps, cx);
            }
            _ => cx.notify(),
        }
    }

    /// 顺序步骤：步骤预设与当前会话不同时先在同一工作区新开会话并切过去，
    /// 带上前一步的最终回复摘要作为交接上下文。
    fn dispatch_workflow_step(
        &mut self,
        index: usize,
        prompt: String,
        agent_preset: Option<String>,
        session: StepSessionPlan,
        handoff: Option<StepHandoff>,
        cx: &mut Context<Self>,
    ) {
        let session = match session {
            StepSessionPlan::Parallel { preset } => StepSessionPlan::SwitchSession {
                preset: preset.unwrap_or_else(|| self.composer_agent_id(cx)),
            },
            other => other,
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
            return;
        };
        let Some(current_workspace) = self.workspace_path_for(&current_session.workspace_id) else {
            if let Some(runner) = self.workflow_run.as_mut() {
                runner.fail("工作区不存在，无法继续工作流".to_string());
            }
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
                    return;
                };
                (new_session, workspace, effective_prompt, true, 0)
            }
            StepSessionPlan::Parallel { .. } => {
                unreachable!("并行组步骤只通过 SendParallel 派发")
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
    }

    /// 并行组：批内每一步都在同一工作区新开独立会话（即使预设相同也不复用），
    /// 全部创建后逐个并发派发提示词；任何一步创建 / 派发失败就标记失败、取消已派发步骤、
    /// 不再派发剩余组内步骤。
    fn dispatch_workflow_parallel(
        &mut self,
        steps: Vec<ParallelStepDispatch>,
        cx: &mut Context<Self>,
    ) {
        let Some((workflow_name, base_session_id, previous_baseline)) =
            self.workflow_run.as_ref().map(|runner| {
                (
                    runner.workflow_name().to_string(),
                    runner.session_id().to_string(),
                    runner.step_block_baseline(),
                )
            })
        else {
            return;
        };
        let Some(base_session) = self.session_by_id(&base_session_id).cloned() else {
            if let Some(runner) = self.workflow_run.as_mut() {
                runner.fail("会话不存在，无法继续工作流".to_string());
            }
            cx.notify();
            return;
        };
        let Some(base_workspace) = self.workspace_path_for(&base_session.workspace_id) else {
            if let Some(runner) = self.workflow_run.as_mut() {
                runner.fail("工作区不存在，无法继续工作流".to_string());
            }
            cx.notify();
            return;
        };
        let previous_summary = self
            .chats
            .get(&base_session_id)
            .and_then(|chat| last_assistant_text_since(chat, previous_baseline));
        let draft_is_current = self
            .draft_session
            .as_ref()
            .is_some_and(|draft| draft.id == base_session_id);
        let replacing_empty_draft = draft_is_current
            && self
                .chats
                .get(&base_session_id)
                .is_none_or(|chat| chat.blocks.is_empty());
        if draft_is_current && !replacing_empty_draft {
            self.flush_draft_session(cx);
        }

        let mut created_sessions: Vec<String> = Vec::new();
        let mut dispatched: Vec<String> = Vec::new();
        let mut failed = false;
        for dispatch in &steps {
            let index = dispatch.index;
            let step_name = self
                .workflow_run
                .as_ref()
                .and_then(|runner| runner.steps().get(index))
                .map(|step| step.name.clone())
                .unwrap_or_default();
            let preset = dispatch
                .agent_preset
                .clone()
                .unwrap_or_else(|| self.composer_agent_id(cx));
            let session = match self.start_workflow_session(
                &base_session.workspace_id,
                &preset,
                &workflow_name,
                &step_name,
                cx,
            ) {
                Ok(session) => session,
                Err(message) => {
                    self.abort_parallel_dispatch(&dispatched, index, message, cx);
                    failed = true;
                    break;
                }
            };
            created_sessions.push(session.id.clone());
            if let Some(runner) = self.workflow_run.as_mut() {
                runner.bind_parallel_session(index, session.id.clone(), preset.clone());
            }
            let effective_prompt = match dispatch.handoff.as_ref() {
                Some(handoff) => {
                    build_handoff_prompt(&dispatch.prompt, handoff, previous_summary.as_deref())
                }
                None => dispatch.prompt.clone(),
            };
            if self.dispatch_prompt_with_agent(
                &session,
                base_workspace.clone(),
                effective_prompt,
                &[],
                &[],
                Some(preset),
                true,
                cx,
            ) {
                dispatched.push(session.id.clone());
            } else {
                self.abort_parallel_dispatch(
                    &dispatched,
                    index,
                    "引擎不可用，无法发送步骤提示词".to_string(),
                    cx,
                );
                failed = true;
                break;
            }
        }

        if let Some(last_session_id) = created_sessions.last().cloned() {
            let moved = self.transfer_queued_prompts(&base_session_id, &last_session_id);
            if replacing_empty_draft {
                self.chats.remove(&base_session_id);
            } else if let Some(chat) = self.chats.get_mut(&base_session_id) {
                let queued_note = if moved > 0 {
                    format!("，{moved} 条排队消息已转到新会话")
                } else {
                    String::new()
                };
                let outcome = if failed {
                    format!(
                        "工作流「{workflow_name}」的并行组启动失败，已取消 {} 个已发送步骤，其余步骤未派发",
                        dispatched.len()
                    )
                } else {
                    format!(
                        "工作流「{workflow_name}」的并行组已切换到 {} 个新会话同时执行",
                        created_sessions.len()
                    )
                };
                chat.notice(format!("{outcome}{queued_note}。"));
            }
            self.active_session = Some(last_session_id);
            self.active_workspace = Some(base_session.workspace_id.clone());
        }
        if !failed {
            if let Some(runner) = self.workflow_run.as_mut() {
                runner.set_step_block_baseline(0);
            }
        }
        cx.notify();
    }

    /// 并行组派发失败：取消已经发出的兄弟步骤回合，并记录失败步骤。
    fn abort_parallel_dispatch(
        &mut self,
        dispatched: &[String],
        failed_index: usize,
        message: String,
        cx: &mut Context<Self>,
    ) {
        for session_id in dispatched {
            self.send_engine(EngineCmd::CancelTurn {
                session_id: session_id.clone(),
            });
        }
        if let Some(runner) = self.workflow_run.as_mut() {
            runner.fail_step(failed_index, message);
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
            .border_color(border.alpha(0.6))
            .bg(panel.alpha(0.84))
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
                            .text_color(subtitle),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(BLUEPRINT_TITLE_FONT_SIZE))
                            .line_height(px(BLUEPRINT_TITLE_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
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
                        .text_size(px(SMALL_FONT_SIZE))
                        .line_height(px(STEP_META_LINE_HEIGHT))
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
            .child(
                div()
                    .text_size(px(SMALL_FONT_SIZE))
                    .line_height(px(STEP_META_LINE_HEIGHT))
                    .text_color(subtitle)
                    .child(summary),
            )
            .child(start);

        probe(
            v_flex()
                .id("wb-workflow-card")
                .w_full()
                .rounded(px(16.))
                .border_1()
                .border_color(border.alpha(0.75))
                .bg(surface.alpha(0.42))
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
        let motion_enabled = crate::motion::motion_enabled(cx);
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
        .border_color(border.alpha(0.6))
        .bg(panel.alpha(0.84))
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
                        .text_size(px(BLUEPRINT_TITLE_FONT_SIZE))
                        .line_height(px(BLUEPRINT_TITLE_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_MEDIUM))
                        .text_color(foreground)
                        .child(run.workflow_name().to_string()),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(SMALL_FONT_SIZE))
                        .line_height(px(STEP_META_LINE_HEIGHT))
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
                                    .text_size(px(CAPTION_FONT_SIZE))
                                    .line_height(px(CAPTION_LINE_HEIGHT))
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
            .border_color(border.alpha(0.75))
            .bg(surface.alpha(0.42))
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
            disc_bg: primary.alpha(0.12),
            disc_fg: primary,
            disc_border: primary.alpha(0.45),
            icon: Some(IconName::Clock),
            card_border: primary.alpha(0.48),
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
    parallel_group: Option<&str>,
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
            description: match parallel_group {
                Some(group) => format!("并行组「{group}」已全部结束，确认后继续下一步"),
                None => format!("「{}」已结束，确认后继续下一步", step.name),
            },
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
            description: match parallel_group {
                Some(group) => format!("并行组「{group}」全部完成后暂停，等你确认再继续"),
                None => "回合结束后暂停，等你确认再继续".to_string(),
            },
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
    let pauses = effective_approval_gate_count(steps);
    let parallel_groups = plan_step_batches(steps)
        .iter()
        .filter(|batch| batch.is_parallel())
        .count();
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
                        .text_size(px(SMALL_FONT_SIZE))
                        .line_height(px(STEP_META_LINE_HEIGHT))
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
                .text_size(px(SMALL_FONT_SIZE))
                .line_height(px(STEP_META_LINE_HEIGHT))
                .text_color(subtitle)
                .child(format!("{} 个 Agent", agents.len())),
        );
    }
    if parallel_groups > 0 {
        row = row.child(probe_dynamic(
            h_flex()
                .id("wb-workflow-parallel-pill")
                .flex_shrink_0()
                .items_center()
                .gap(px(4.))
                .rounded(px(999.))
                .bg(palette.surface.alpha(0.85))
                .border_1()
                .border_color(border.alpha(0.65))
                .px(px(7.))
                .py(px(1.))
                .text_size(px(CAPTION_FONT_SIZE))
                .line_height(px(CAPTION_LINE_HEIGHT))
                .font_weight(FontWeight(WEIGHT_MEDIUM))
                .text_color(subtitle)
                .child(
                    Icon::new(IconName::Network)
                        .with_size(px(10.))
                        .text_color(subtitle),
                )
                .child(format!("{parallel_groups} 个并行组")),
            || "wb-workflow-parallel-pill".to_string(),
        ));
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
                .text_size(px(CAPTION_FONT_SIZE))
                .line_height(px(CAPTION_LINE_HEIGHT))
                .font_weight(FontWeight(WEIGHT_MEDIUM))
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
                .text_size(px(SMALL_FONT_SIZE))
                .line_height(px(STEP_META_LINE_HEIGHT))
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
        .text_size(px(CAPTION_FONT_SIZE))
        .line_height(px(CAPTION_LINE_HEIGHT))
        .font_weight(FontWeight(WEIGHT_SEMIBOLD))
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
                        .text_size(px(SMALL_FONT_SIZE))
                        .line_height(px(STEP_META_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_MEDIUM))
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
                    .text_size(px(SMALL_FONT_SIZE))
                    .line_height(px(STEP_META_LINE_HEIGHT))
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
        ..
    } = *style.palette;
    let session_badge = match plan {
        Some(StepSessionPlan::SwitchSession { preset }) => Some(format!("新会话 {preset}")),
        Some(StepSessionPlan::Parallel {
            preset: Some(preset),
        }) => Some(format!("独立会话 {preset}")),
        Some(StepSessionPlan::Parallel { preset: None }) => Some("独立会话".to_string()),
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
                .text_size(px(BLUEPRINT_TITLE_FONT_SIZE))
                .line_height(px(BLUEPRINT_TITLE_LINE_HEIGHT))
                .font_weight(FontWeight(WEIGHT_MEDIUM))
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
                    .text_size(px(CAPTION_FONT_SIZE))
                    .line_height(px(CAPTION_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_MEDIUM))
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
        .border_color(border.alpha(0.55))
        .bg(surface.alpha(0.64))
        .px(px(10.))
        .py(px(5.))
        .child(agent_preset_chip(
            index,
            step.agent_preset.as_deref(),
            style.palette,
        ))
        .when_some(session_badge, |this, label| {
            this.child(probe_dynamic(
                h_flex()
                    .id(SharedString::from(format!("wb-workflow-switch-{index}")))
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(4.))
                    .rounded(px(999.))
                    .bg(surface.alpha(0.9))
                    .border_1()
                    .border_color(border.alpha(0.75))
                    .px(px(6.))
                    .py(px(1.))
                    .child(
                        Icon::new(IconName::Bot)
                            .with_size(px(10.))
                            .text_color(muted),
                    )
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_size(px(CAPTION_FONT_SIZE))
                            .line_height(px(CAPTION_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                            .text_color(foreground)
                            .child(label),
                    ),
                move || format!("wb-workflow-switch-{index}"),
            ))
        })
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(CAPTION_FONT_SIZE))
                .line_height(px(CAPTION_LINE_HEIGHT))
                .text_color(muted.alpha(0.7))
                .child("·"),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(SMALL_FONT_SIZE))
                .line_height(px(STEP_META_LINE_HEIGHT))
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
        .shadow(vec![
            box_shadow(0., 4., 12., 0., black().opacity(0.07)),
            box_shadow(0., 1., 3., 0., black().opacity(0.04)),
        ])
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
                this.border_color(accent.alpha(0.42 + 0.36 * motion::pulse_opacity(delta)))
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
                        .text_size(px(BLUEPRINT_TITLE_FONT_SIZE))
                        .line_height(px(BLUEPRINT_TITLE_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_MEDIUM))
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
                            .text_size(px(CAPTION_FONT_SIZE))
                            .line_height(px(CAPTION_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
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
                            .text_size(px(CAPTION_FONT_SIZE))
                            .line_height(px(CAPTION_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                            .text_color(subtitle)
                            .child(visual.pill),
                    )
                }),
        )
        .child(
            div()
                .truncate()
                .text_size(px(SMALL_FONT_SIZE))
                .line_height(px(STEP_META_LINE_HEIGHT))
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
                this.border_color(accent.alpha(0.50 + 0.35 * motion::pulse_opacity(delta)))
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
    parallel_group: Option<&str>,
    style: &BlueprintStyle<'_>,
) -> AnyElement {
    let visual = gate_visual(step, state, parallel_group, style);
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
        .border_color(accent.alpha(0.35))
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
        .child(
            div()
                .text_size(px(CAPTION_FONT_SIZE))
                .line_height(px(CAPTION_LINE_HEIGHT))
                .text_color(accent)
                .child(label),
        );
    probe(row, "wb-workflow-end").into_any_element()
}

/// 一个批次在进度视图里的聚合状态（顺序批即单步状态，并行批取最需要关注的步骤状态）。
fn batch_state(batch: &WorkflowBatch, run: Option<&WorkflowRunner>) -> Option<WorkflowStepState> {
    let runner = run?;
    let states: Vec<WorkflowStepState> = batch
        .indices
        .iter()
        .map(|&index| runner.step_state(index))
        .collect();
    if states.contains(&WorkflowStepState::Failed) {
        Some(WorkflowStepState::Failed)
    } else if states.contains(&WorkflowStepState::AwaitingApproval) {
        Some(WorkflowStepState::AwaitingApproval)
    } else if states.contains(&WorkflowStepState::Running) {
        Some(WorkflowStepState::Running)
    } else if !states.is_empty() && states.iter().all(|state| *state == WorkflowStepState::Done) {
        Some(WorkflowStepState::Done)
    } else if states.contains(&WorkflowStepState::Cancelled) {
        Some(WorkflowStepState::Cancelled)
    } else {
        Some(WorkflowStepState::Pending)
    }
}

/// 并行组容器：组名 + 并发步数 + 组内每步各自的状态卡片。
fn blueprint_parallel_group(
    batch: &WorkflowBatch,
    steps: &[WorkflowStepConfig],
    run: Option<&WorkflowRunner>,
    style: &BlueprintStyle<'_>,
) -> AnyElement {
    let Palette {
        panel: _,
        foreground,
        muted,
        primary,
        ..
    } = *style.palette;
    let first = batch.first();
    let group = batch.parallel_group.as_deref().unwrap_or("");
    let aggregate = batch_state(batch, run);
    let accent = match aggregate {
        Some(WorkflowStepState::Failed) => style.danger,
        Some(WorkflowStepState::AwaitingApproval) => style.warning,
        Some(WorkflowStepState::Running) => primary,
        Some(WorkflowStepState::Done) => style.success,
        _ => muted,
    };
    let failed_hint = run
        .and_then(|runner| runner.failed_step())
        .filter(|index| batch.indices.contains(index))
        .map(|index| format!("第 {} 步失败", index + 1));
    let group_pill = failed_hint
        .clone()
        .unwrap_or_else(|| format!("{} 步同时执行", batch.indices.len()));
    let header = h_flex()
        .w_full()
        .min_w_0()
        .items_center()
        .gap(px(6.))
        .child(
            Icon::new(IconName::Network)
                .with_size(px(12.))
                .text_color(accent),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(BLUEPRINT_TITLE_FONT_SIZE))
                .line_height(px(BLUEPRINT_TITLE_LINE_HEIGHT))
                .font_weight(FontWeight(WEIGHT_MEDIUM))
                .text_color(foreground)
                .child(format!("并行组「{group}」")),
        )
        .child(
            div()
                .flex_shrink_0()
                .rounded(px(999.))
                .bg(style.palette.surface.alpha(0.85))
                .border_1()
                .border_color(style.palette.border.alpha(0.65))
                .px(px(6.))
                .py(px(1.))
                .text_size(px(CAPTION_FONT_SIZE))
                .line_height(px(CAPTION_LINE_HEIGHT))
                .font_weight(FontWeight(WEIGHT_MEDIUM))
                .text_color(muted)
                .child(group_pill),
        );
    let rows = batch.indices.iter().map(|&index| {
        let step = steps
            .get(index)
            .cloned()
            .unwrap_or_else(WorkflowStepConfig::default);
        blueprint_step_row(
            index,
            &step,
            run.map(|runner| runner.step_state(index)),
            style,
        )
    });
    // 对齐 Kettu `affect/workflow-start.css:202-206` `.kettu-wf-parallel-group`：
    // 2.5px 左侧语义完成色引导条（`--thread-done` 62%）+ 5% 极淡底色。
    let container = v_flex()
        .id(SharedString::from(format!(
            "wb-workflow-parallel-row-{first}"
        )))
        .w_full()
        .gap(px(6.))
        .rounded(px(10.))
        .border_l(px(2.5))
        .border_color(style.success.alpha(0.62))
        .bg(style.success.alpha(0.05))
        .p(px(10.))
        .child(header)
        .children(rows);
    probe_dynamic(container, move || format!("wb-workflow-parallel-{first}")).into_any_element()
}

/// 并行组闸门的有效状态：组内还有步骤没结束时，闸门保持未到达的默认样子。
fn parallel_gate_state(
    batch: &WorkflowBatch,
    gate_index: usize,
    run: Option<&WorkflowRunner>,
) -> Option<WorkflowStepState> {
    let runner = run?;
    let all_finished = batch.indices.iter().all(|&index| {
        matches!(
            runner.step_state(index),
            WorkflowStepState::Done
                | WorkflowStepState::AwaitingApproval
                | WorkflowStepState::Failed
                | WorkflowStepState::Cancelled
        )
    });
    if all_finished {
        Some(runner.step_state(gate_index))
    } else {
        Some(WorkflowStepState::Pending)
    }
}

/// 竖版蓝图节点图：步骤 / 并行组节点 → [人工确认闸门节点] → … → 终点节点，左侧轨道用连线串起。
fn blueprint_graph(
    steps: &[WorkflowStepConfig],
    run: Option<&WorkflowRunner>,
    style: &BlueprintStyle<'_>,
) -> AnyElement {
    let batches = plan_step_batches(steps);
    let state_of = |index: usize| run.map(|runner| runner.step_state(index));
    let mut raw_rows: Vec<AnyElement> = Vec::new();
    for (position, batch) in batches.iter().enumerate() {
        if position > 0 {
            raw_rows.push(blueprint_connector(
                false,
                connector_tone(batch_state(&batches[position - 1], run), style),
            ));
        }
        if batch.is_parallel() {
            raw_rows.push(blueprint_parallel_group(batch, steps, run, style));
        } else if let Some(index) = batch.indices.first().copied() {
            if let Some(step) = steps.get(index) {
                raw_rows.push(blueprint_step_row(index, step, state_of(index), style));
            }
        }
        if let Some(gate_index) = batch.gate_index(steps) {
            let gate_state = if batch.is_parallel() {
                parallel_gate_state(batch, gate_index, run)
            } else {
                state_of(gate_index)
            };
            raw_rows.push(blueprint_connector(true, connector_tone(gate_state, style)));
            if let Some(step) = steps.get(gate_index) {
                raw_rows.push(blueprint_gate_row(
                    gate_index,
                    step,
                    gate_state,
                    batch.parallel_group.as_deref(),
                    style,
                ));
            }
        }
    }
    if let Some(last_batch) = batches.last() {
        raw_rows.push(blueprint_connector(
            false,
            connector_tone(batch_state(last_batch, run), style),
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
        build_handoff_prompt, capped_handoff_summary, last_assistant_text_since, plan_step_batches,
        plan_step_session, plan_step_sessions, preset_launch_error, StepHandoff, StepSessionPlan,
        WorkflowAction, WorkflowRunPhase, WorkflowRunner, WorkflowStepState,
        HANDOFF_SUMMARY_MAX_CHARS,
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
            parallel_group: None,
        }
    }

    fn step_with_preset(id: &str, gate: bool, preset: Option<&str>) -> WorkflowStepConfig {
        let mut step = step(id, gate);
        step.agent_preset = preset.map(str::to_string);
        step
    }

    fn step_with_group(id: &str, gate: bool, group: Option<&str>) -> WorkflowStepConfig {
        let mut step = step(id, gate);
        step.parallel_group = group.map(str::to_string);
        step
    }

    fn step_with_group_preset(
        id: &str,
        gate: bool,
        group: Option<&str>,
        preset: Option<&str>,
    ) -> WorkflowStepConfig {
        let mut step = step_with_group(id, gate, group);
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
                    created_at: None,
                }),
                Block::User {
                    text: "执行 b".to_string(),
                    message_id: None,
                    created_at: None,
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

    #[test]
    fn plan_step_batches_merges_only_consecutive_same_group_runs() {
        let steps = vec![
            step("a", false),
            step_with_group("b", false, Some(" 前端 ")),
            step_with_group("c", false, Some("前端")),
            step_with_group("d", false, Some("后端")),
            step_with_group("e", false, Some("前端")),
            step_with_group("f", false, Some("   ")),
            step("g", false),
            step_with_group("h", false, Some("前端")),
            step_with_group("i", false, Some("前端")),
        ];
        let batches = plan_step_batches(&steps);
        let shape: Vec<(Vec<usize>, Option<&str>)> = batches
            .iter()
            .map(|batch| (batch.indices.clone(), batch.parallel_group.as_deref()))
            .collect();
        assert_eq!(
            shape,
            vec![
                (vec![0], None),
                (vec![1, 2], Some("前端")),
                (vec![3], None),
                (vec![4], None),
                (vec![5], None),
                (vec![6], None),
                (vec![7, 8], Some("前端")),
            ],
            "只有连续同名非空组才并行；孤立组、空白组与不同组都按顺序"
        );
        assert!(batches[1].is_parallel());
        assert!(!batches[0].is_parallel());
        assert!(!batches[3].is_parallel());
        assert_eq!(batches[1].first(), 1);
        assert_eq!(batches[1].last(), 2);
        assert_eq!(batches[1].gate_index(&steps), None);
    }

    #[test]
    fn plan_step_sessions_gives_each_parallel_step_its_own_session() {
        let steps = vec![
            step_with_preset("a", false, None),
            step_with_group_preset("b", false, Some("g"), None),
            step_with_group_preset("c", false, Some("g"), Some("codex")),
            step_with_preset("d", false, None),
        ];
        assert_eq!(
            plan_step_sessions(&steps, Some("claude-code")),
            vec![
                StepSessionPlan::ReuseSession,
                StepSessionPlan::Parallel {
                    preset: Some("claude-code".to_string())
                },
                StepSessionPlan::Parallel {
                    preset: Some("codex".to_string())
                },
                StepSessionPlan::ReuseSession,
            ],
            "并行组最后一步的预设成为后续顺序步骤的当前预设"
        );
        // 两步预设相同也必须各自是新会话，不能退回复用。
        let same = vec![
            step_with_group_preset("a", false, Some("g"), Some("codex")),
            step_with_group_preset("b", false, Some("g"), Some("codex")),
        ];
        assert_eq!(
            plan_step_sessions(&same, Some("codex")),
            vec![
                StepSessionPlan::Parallel {
                    preset: Some("codex".to_string())
                },
                StepSessionPlan::Parallel {
                    preset: Some("codex".to_string())
                },
            ]
        );
    }

    #[test]
    fn parallel_two_step_group_dispatches_separate_sessions_and_waits_for_both() {
        let definition = workflow(vec![
            step_with_group_preset("a", false, Some("g"), None),
            step_with_group_preset("b", false, Some("g"), None),
            step("c", false),
        ]);
        let mut runner =
            WorkflowRunner::new(&definition, "sess-base", Some("claude-code".to_string()));
        let Some(action) = runner.start() else {
            panic!("应启动并行组");
        };
        let WorkflowAction::SendParallel { steps: dispatches } = action else {
            panic!("并发组应返回 SendParallel，实际：{action:?}");
        };
        assert_eq!(dispatches.len(), 2);
        assert_eq!(dispatches[0].index, 0);
        assert_eq!(dispatches[0].prompt, "执行 a");
        assert_eq!(dispatches[0].agent_preset.as_deref(), Some("claude-code"));
        assert_eq!(dispatches[0].handoff, None);
        assert_eq!(dispatches[1].index, 1);
        assert_eq!(dispatches[1].prompt, "执行 b");
        assert_eq!(dispatches[1].agent_preset.as_deref(), Some("claude-code"));
        assert_eq!(dispatches[1].handoff, None);
        assert_eq!(
            runner.step_plans()[0],
            StepSessionPlan::Parallel {
                preset: Some("claude-code".to_string())
            }
        );
        assert_eq!(
            runner.step_plans()[1],
            StepSessionPlan::Parallel {
                preset: Some("claude-code".to_string())
            }
        );
        assert_eq!(runner.step_state(0), WorkflowStepState::Running);
        assert_eq!(runner.step_state(1), WorkflowStepState::Running);
        assert_eq!(runner.step_state(2), WorkflowStepState::Pending);
        assert!(runner.progress_label().contains("并行组「g」"));

        runner.bind_parallel_session(0, "sess-a".to_string(), "claude-code".to_string());
        runner.bind_parallel_session(1, "sess-b".to_string(), "claude-code".to_string());
        assert!(runner.owns_session("sess-a"));
        assert!(runner.owns_session("sess-b"));
        assert_eq!(
            runner.session_id(),
            "sess-b",
            "组内最后一步的会话成为主会话"
        );

        assert_eq!(runner.on_turn_finished_in("sess-a"), None);
        assert_eq!(runner.step_state(0), WorkflowStepState::Done);
        assert_eq!(runner.step_state(1), WorkflowStepState::Running);
        assert!(runner.is_running());

        let Some(action) = runner.on_turn_finished_in("sess-b") else {
            panic!("整组完成应推进到下一步");
        };
        assert_eq!(action, reuse(2, "执行 c", Some("claude-code")));
        assert_eq!(runner.current_index(), 2);
        assert_eq!(runner.session_id(), "sess-b");
        assert_eq!(runner.step_state(0), WorkflowStepState::Done);
        assert_eq!(runner.step_state(1), WorkflowStepState::Done);
        assert_eq!(runner.step_state(2), WorkflowStepState::Running);
        assert_eq!(runner.on_turn_finished(), Some(WorkflowAction::Completed));
        assert_eq!(runner.step_state(2), WorkflowStepState::Done);
    }

    #[test]
    fn parallel_group_after_prior_step_carries_handoff_even_with_same_preset() {
        let definition = workflow(vec![
            step_with_preset("a", false, None),
            step_with_group_preset("b", false, Some("g"), Some("codex")),
            step_with_group_preset("c", false, Some("g"), Some("codex")),
        ]);
        let mut runner =
            WorkflowRunner::new(&definition, "sess-base", Some("claude-code".to_string()));
        assert_eq!(
            runner.start(),
            Some(reuse(0, "执行 a", Some("claude-code")))
        );
        let Some(action) = runner.on_turn_finished() else {
            panic!("第一步结束应进入并行组");
        };
        let WorkflowAction::SendParallel { steps: dispatches } = action else {
            panic!("应返回 SendParallel，实际：{action:?}");
        };
        assert_eq!(dispatches.len(), 2);
        for dispatch in &dispatches {
            assert_eq!(dispatch.agent_preset.as_deref(), Some("codex"));
            let Some(handoff) = dispatch.handoff.as_ref() else {
                panic!("分支自前一步应有交接");
            };
            assert_eq!(handoff.workflow_name, "测试流程");
            assert_eq!(handoff.step_index, dispatch.index);
            assert_eq!(handoff.previous_step_name, "步骤 a");
            assert_eq!(handoff.previous_preset.as_deref(), Some("claude-code"));
        }
        for index in [1, 2] {
            assert!(
                matches!(runner.step_plans()[index], StepSessionPlan::Parallel { .. }),
                "同预设的并行步骤也必须各自新开会话"
            );
        }
        runner.bind_parallel_session(1, "sess-b".to_string(), "codex".to_string());
        runner.bind_parallel_session(2, "sess-c".to_string(), "codex".to_string());
        assert_eq!(runner.session_id(), "sess-c");
        assert_eq!(runner.session_preset(), Some("codex"));
    }

    #[test]
    fn parallel_group_gate_waits_after_all_group_steps_complete() {
        let definition = workflow(vec![
            step_with_group_preset("a", false, Some("g"), None),
            step_with_group_preset("b", true, Some("g"), None),
            step("c", false),
        ]);
        let mut runner =
            WorkflowRunner::new(&definition, "sess-base", Some("claude-code".to_string()));
        assert!(matches!(
            runner.start(),
            Some(WorkflowAction::SendParallel { .. })
        ));
        runner.bind_parallel_session(0, "sess-a".to_string(), "claude-code".to_string());
        runner.bind_parallel_session(1, "sess-b".to_string(), "claude-code".to_string());

        assert_eq!(runner.on_turn_finished_in("sess-a"), None);
        assert_eq!(runner.step_state(0), WorkflowStepState::Done);
        assert_eq!(runner.step_state(1), WorkflowStepState::Running);
        assert_eq!(runner.phase(), &WorkflowRunPhase::Running);

        assert_eq!(
            runner.on_turn_finished_in("sess-b"),
            Some(WorkflowAction::AwaitApproval { index: 1 })
        );
        assert_eq!(runner.phase(), &WorkflowRunPhase::AwaitingApproval);
        assert_eq!(runner.step_state(0), WorkflowStepState::Done);
        assert_eq!(runner.step_state(1), WorkflowStepState::AwaitingApproval);
        assert_eq!(runner.step_state(2), WorkflowStepState::Pending);
        assert!(runner.progress_label().contains("等待确认"));
        assert!(runner.progress_label().contains("并行组「g」"));

        let Some(action) = runner.approve() else {
            panic!("确认后应进入下一步");
        };
        assert_eq!(action, reuse(2, "执行 c", Some("claude-code")));
        assert_eq!(runner.step_state(0), WorkflowStepState::Done);
        assert_eq!(runner.step_state(1), WorkflowStepState::Done);
        assert_eq!(runner.session_id(), "sess-b");
    }

    #[test]
    fn parallel_failure_records_failed_step_and_never_dispatches_remaining() {
        let definition = workflow(vec![
            step_with_group_preset("a", false, Some("g"), None),
            step_with_group_preset("b", false, Some("g"), None),
            step_with_group_preset("c", false, Some("g"), None),
        ]);
        let mut runner =
            WorkflowRunner::new(&definition, "sess-base", Some("claude-code".to_string()));
        assert!(matches!(
            runner.start(),
            Some(WorkflowAction::SendParallel { .. })
        ));
        runner.bind_parallel_session(0, "sess-a".to_string(), "claude-code".to_string());
        assert!(runner.fail_step(1, "boom".to_string()));
        assert_eq!(runner.failed_step(), Some(1));
        assert_eq!(runner.step_state(0), WorkflowStepState::Cancelled);
        assert_eq!(runner.step_state(1), WorkflowStepState::Failed);
        assert_eq!(runner.step_state(2), WorkflowStepState::Pending);
        match runner.phase() {
            WorkflowRunPhase::Failed(message) => {
                assert!(message.contains("步骤 b"), "{message}");
                assert!(message.contains("boom"), "{message}");
            }
            other => panic!("应失败，实际：{other:?}"),
        }
        assert!(runner.running_sessions_excluding("sess-a").is_empty());
        assert!(!runner.fail_step(2, "again".to_string()), "失败后不再改写");
    }

    #[test]
    fn parallel_runtime_error_marks_step_failed_and_reports_running_siblings() {
        let definition = workflow(vec![
            step_with_group_preset("a", false, Some("g"), None),
            step_with_group_preset("b", false, Some("g"), None),
            step("c", false),
        ]);
        let mut runner =
            WorkflowRunner::new(&definition, "sess-base", Some("claude-code".to_string()));
        assert!(matches!(
            runner.start(),
            Some(WorkflowAction::SendParallel { .. })
        ));
        runner.bind_parallel_session(0, "sess-a".to_string(), "claude-code".to_string());
        runner.bind_parallel_session(1, "sess-b".to_string(), "claude-code".to_string());
        assert_eq!(
            runner.running_sessions_excluding("sess-a"),
            vec!["sess-b".to_string()]
        );
        assert!(runner.fail_step(0, "boom".to_string()));
        assert_eq!(runner.step_state(0), WorkflowStepState::Failed);
        assert_eq!(runner.step_state(1), WorkflowStepState::Cancelled);
        assert_eq!(runner.step_state(2), WorkflowStepState::Pending);
        assert_eq!(runner.failed_step(), Some(0));
        assert!(runner.on_turn_finished_in("sess-b").is_none());
        assert!(runner.on_turn_finished_in("sess-a").is_none());
    }

    #[test]
    fn cancel_parallel_group_cancels_running_steps_and_reports_running_turn() {
        let definition = workflow(vec![
            step_with_group_preset("a", false, Some("g"), None),
            step_with_group_preset("b", false, Some("g"), None),
        ]);
        let mut runner =
            WorkflowRunner::new(&definition, "sess-base", Some("claude-code".to_string()));
        assert!(matches!(
            runner.start(),
            Some(WorkflowAction::SendParallel { .. })
        ));
        runner.bind_parallel_session(0, "sess-a".to_string(), "claude-code".to_string());
        runner.bind_parallel_session(1, "sess-b".to_string(), "claude-code".to_string());
        assert_eq!(runner.running_sessions().len(), 2);
        assert!(runner.cancel());
        assert_eq!(runner.step_state(0), WorkflowStepState::Cancelled);
        assert_eq!(runner.step_state(1), WorkflowStepState::Cancelled);
        assert_eq!(runner.phase(), &WorkflowRunPhase::Cancelled);
        assert!(!runner.cancel());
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
            parallel_group: None,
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

    #[gpui_kit::test]
    fn blueprint_renders_parallel_group_with_per_step_status_and_gate_after_group(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let mut gated = step("b", true, None);
        gated.parallel_group = Some("并行g".to_string());
        let mut first = step("a", false, None);
        first.parallel_group = Some("并行g".to_string());
        let steps = vec![first, gated, step("c", false, None)];
        let definition = WorkflowDefinition {
            id: "parallel-flow".to_string(),
            name: "并行流程".to_string(),
            description: String::new(),
            steps: steps.clone(),
        };
        let mut runner = WorkflowRunner::new(
            &definition,
            "sess-blueprint",
            Some("claude-code".to_string()),
        );
        assert!(matches!(
            runner.start(),
            Some(WorkflowAction::SendParallel { .. })
        ));
        runner.bind_parallel_session(0, "sess-a".to_string(), "claude-code".to_string());
        runner.bind_parallel_session(1, "sess-b".to_string(), "claude-code".to_string());
        assert_eq!(runner.on_turn_finished_in("sess-a"), None);
        assert_eq!(
            runner.on_turn_finished_in("sess-b"),
            Some(WorkflowAction::AwaitApproval { index: 1 })
        );

        let (_harness, cx) = cx.add_window_view(|_window, _cx| BlueprintHarness {
            steps,
            run: Some(runner),
            key: "progress:parallel",
            motion_enabled: true,
        });
        cx.simulate_resize(size(px(520.), px(720.)));
        draw(cx);

        let group = bounds(cx, "wb-workflow-parallel-0");
        let first = bounds(cx, "wb-workflow-step-0");
        let second = bounds(cx, "wb-workflow-step-1");
        let gate = bounds(cx, "wb-workflow-gate-1");
        let third = bounds(cx, "wb-workflow-step-2");
        let end = bounds(cx, "wb-workflow-end");
        assert!(
            group.origin.y <= first.origin.y && group.origin.y <= second.origin.y,
            "并行组容器应包住组内步骤: group {group:?} first {first:?} second {second:?}"
        );
        assert!(
            first.origin.y < second.origin.y,
            "组内步骤各自占一行显示状态"
        );
        assert!(group.origin.y < gate.origin.y, "闸门在并行组之后");
        assert!(gate.origin.y < third.origin.y, "下一步骤在闸门之后");
        assert!(third.origin.y < end.origin.y, "终点在最后一步之后");
        assert!(
            cx.debug_bounds("wb-workflow-switch-0").is_some()
                && cx.debug_bounds("wb-workflow-switch-1").is_some(),
            "并行步骤应各自标出独立会话"
        );
        assert!(
            cx.debug_bounds("wb-workflow-switch-2").is_none(),
            "顺序步骤不应标独立会话"
        );
    }
}
