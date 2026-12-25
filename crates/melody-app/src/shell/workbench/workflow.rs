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
    /// 把该步提示词发给引擎会话。
    SendStep {
        index: usize,
        prompt: String,
        agent_preset: Option<String>,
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
}

impl WorkflowRunner {
    pub(super) fn new(workflow: &WorkflowDefinition, session_id: &str) -> Self {
        Self {
            workflow_name: workflow.name.clone(),
            steps: workflow.steps.clone(),
            current: 0,
            phase: WorkflowRunPhase::Running,
            session_id: session_id.to_string(),
        }
    }

    /// 从第一步开始；没有步骤时返回 `None`。
    pub(super) fn start(&mut self) -> Option<WorkflowAction> {
        if self.steps.is_empty() {
            return None;
        }
        self.current = 0;
        self.phase = WorkflowRunPhase::Running;
        Some(self.send_action(0))
    }

    fn send_action(&self, index: usize) -> WorkflowAction {
        let step = &self.steps[index];
        WorkflowAction::SendStep {
            index,
            prompt: step.prompt.clone(),
            agent_preset: step.agent_preset.clone(),
        }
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
                    "第 {}/{} 步 · {name}",
                    self.current_index() + 1,
                    self.total()
                )
            }
            WorkflowRunPhase::AwaitingApproval => {
                let name = self
                    .current_step()
                    .map(|step| step.name.as_str())
                    .unwrap_or("步骤");
                format!(
                    "等待确认 · 第 {}/{} 步 · {name}",
                    self.current + 1,
                    self.total()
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
        let mut runner = WorkflowRunner::new(workflow, session_id);
        let Some(action) = runner.start() else {
            return false;
        };
        self.flush_draft_session(cx);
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

    /// 把状态机动作落到引擎会话。
    fn dispatch_workflow_action(&mut self, action: WorkflowAction, cx: &mut Context<Self>) {
        if let WorkflowAction::SendStep {
            prompt,
            agent_preset,
            ..
        } = action
        {
            let Some(session_id) = self
                .workflow_run
                .as_ref()
                .map(|runner| runner.session_id().to_string())
            else {
                return;
            };
            let Some(session) = self.session_by_id(&session_id).cloned() else {
                if let Some(runner) = self.workflow_run.as_mut() {
                    runner.fail("会话不存在，无法继续工作流".to_string());
                }
                cx.notify();
                return;
            };
            let Some(workspace) = self.workspace_path_for(&session.workspace_id) else {
                if let Some(runner) = self.workflow_run.as_mut() {
                    runner.fail("工作区不存在，无法继续工作流".to_string());
                }
                cx.notify();
                return;
            };
            if !self.dispatch_prompt_with_agent(
                &session,
                workspace,
                prompt,
                &[],
                &[],
                agent_preset,
                cx,
            ) {
                if let Some(runner) = self.workflow_run.as_mut() {
                    runner.fail("引擎不可用，无法发送步骤提示词".to_string());
                }
            }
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
                ),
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
    let card = blueprint_step_card(index, step, &visual, style);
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

    use super::{WorkflowAction, WorkflowRunPhase, WorkflowRunner, WorkflowStepState};

    fn step(id: &str, gate: bool) -> WorkflowStepConfig {
        WorkflowStepConfig {
            id: id.to_string(),
            name: format!("步骤 {id}"),
            prompt: format!("执行 {id}"),
            agent_preset: None,
            approval_gate: gate,
        }
    }

    fn workflow(steps: Vec<WorkflowStepConfig>) -> WorkflowDefinition {
        WorkflowDefinition {
            id: "test-flow".to_string(),
            name: "测试流程".to_string(),
            description: String::new(),
            steps,
        }
    }

    #[test]
    fn start_sends_first_step_and_advances_on_turn_finished() {
        let definition = workflow(vec![step("a", false), step("b", false)]);
        let mut runner = WorkflowRunner::new(&definition, "sess-1");
        assert_eq!(runner.session_id(), "sess-1");
        assert_eq!(runner.workflow_name(), "测试流程");
        assert_eq!(runner.total(), 2);

        let Some(action) = runner.start() else {
            panic!("有步骤时应启动");
        };
        assert_eq!(
            action,
            WorkflowAction::SendStep {
                index: 0,
                prompt: "执行 a".to_string(),
                agent_preset: None,
            }
        );
        assert!(runner.is_running());
        assert_eq!(runner.step_state(0), WorkflowStepState::Running);
        assert_eq!(runner.step_state(1), WorkflowStepState::Pending);

        let Some(action) = runner.on_turn_finished() else {
            panic!("第一步结束应推进");
        };
        assert_eq!(
            action,
            WorkflowAction::SendStep {
                index: 1,
                prompt: "执行 b".to_string(),
                agent_preset: None,
            }
        );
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
        let mut runner = WorkflowRunner::new(&definition, "sess-1");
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
        assert_eq!(
            action,
            WorkflowAction::SendStep {
                index: 1,
                prompt: "执行 build".to_string(),
                agent_preset: None,
            }
        );
        assert_eq!(runner.step_state(0), WorkflowStepState::Done);
        assert_eq!(runner.step_state(1), WorkflowStepState::Running);
        assert!(runner.approve().is_none(), "非暂停态不能确认");
    }

    #[test]
    fn approval_gate_on_last_step_completes_after_continue() {
        let definition = workflow(vec![step("only", true)]);
        let mut runner = WorkflowRunner::new(&definition, "sess-1");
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
        let mut runner = WorkflowRunner::new(&definition, "sess-1");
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
        let mut paused = WorkflowRunner::new(&workflow(vec![step("a", true)]), "sess-2");
        paused.start();
        paused.on_turn_finished();
        assert!(!paused.cancel());
        assert_eq!(paused.phase(), &WorkflowRunPhase::Cancelled);
    }

    #[test]
    fn fail_marks_current_step_failed_and_is_sticky() {
        let definition = workflow(vec![step("a", false), step("b", false)]);
        let mut runner = WorkflowRunner::new(&definition, "sess-1");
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
        let mut runner = WorkflowRunner::new(&workflow(Vec::new()), "sess-1");
        assert!(runner.start().is_none());
        assert_eq!(runner.total(), 0);
    }

    #[test]
    fn agent_preset_is_carried_into_send_action() {
        let mut first = step("a", false);
        first.agent_preset = Some("codex".to_string());
        let mut runner = WorkflowRunner::new(&workflow(vec![first]), "sess-1");
        assert_eq!(
            runner.start(),
            Some(WorkflowAction::SendStep {
                index: 0,
                prompt: "执行 a".to_string(),
                agent_preset: Some("codex".to_string()),
            })
        );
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
        let mut runner = WorkflowRunner::new(&definition, "sess-blueprint");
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

        // 第一步结束 → 第二步运行中。
        harness.update(cx, |harness, cx| {
            let run = harness.run.as_mut().expect("runner 存在");
            assert_eq!(
                run.on_turn_finished(),
                Some(WorkflowAction::SendStep {
                    index: 1,
                    prompt: "执行 b".to_string(),
                    agent_preset: Some("codex".to_string()),
                })
            );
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
