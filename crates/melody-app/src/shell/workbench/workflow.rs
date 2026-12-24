//! Kettu 风格工作流：顺序执行状态机、首页发起卡与运行进度条。
//!
//! 状态机 [`WorkflowRunner`] 与 GPUI 解耦：每一步发一条提示词到现有引擎会话，
//! 等 `TurnFinished` 后推进；带人工确认闸门的步骤在回合结束后暂停，等用户点
//! 「继续」再进入下一步，点「停止」则取消当前回合并结束整条工作流。

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    v_flex, ActiveTheme as _, Disableable as _, Icon, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
use melody_engine::EngineCmd;

use super::view::{probe, probe_dynamic, Palette, WorkbenchView};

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

    /// 首页 Workflow 档位里的发起卡：工作流选择器 + 步骤蓝图 + 开始按钮。
    pub(super) fn render_workflow_card(
        &mut self,
        weak: &WeakEntity<Self>,
        session_id: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = Palette::from_app(cx);
        let Palette {
            border,
            surface,
            muted,
            foreground,
            subtitle,
            primary,
            ..
        } = palette;
        let danger = cx.theme().danger;
        let success = cx.theme().success;
        let warning = cx.theme().warning;

        if let Some(run) = self.workflow_run_for(session_id) {
            return render_workflow_progress(run, weak, &palette, danger, success, warning);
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
            div().id("wb-workflow-picker-wrap").child(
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

        let mut body = v_flex().w_full().gap(px(8.));
        if let Some(definition) = &selected {
            if !definition.description.is_empty() {
                body = body.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(subtitle)
                        .child(definition.description.clone()),
                );
            }
            let mut steps = v_flex().w_full().gap(px(4.));
            for (index, step) in definition.steps.iter().enumerate() {
                steps = steps.child(workflow_step_row(
                    index, step, None, &palette, danger, success, warning,
                ));
            }
            body = body.child(steps);
        } else {
            body = body.child(
                div()
                    .text_size(px(12.))
                    .text_color(muted)
                    .child("还没有可用的工作流，请在配置里添加步骤。"),
            );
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
            .child(div().text_size(px(11.)).text_color(subtitle).child(summary))
            .child(start);

        let header = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Icon::new(IconName::Sparkles)
                            .with_size(px(13.))
                            .text_color(primary),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(foreground)
                            .child("工作流"),
                    ),
            )
            .child(picker);

        probe(
            v_flex()
                .id("wb-workflow-card")
                .w_full()
                .rounded(px(14.))
                .border_1()
                .border_color(border.alpha(0.6))
                .bg(surface.alpha(0.42))
                .px(px(14.))
                .py(px(12.))
                .gap(px(10.))
                .child(header)
                .child(body)
                .child(footer),
            "wb-workflow-card",
        )
        .into_any_element()
    }

    /// 对话区顶部的运行进度条：步骤状态 + 继续 / 停止 / 关闭。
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
        Some(render_workflow_progress(
            run, weak, &palette, danger, success, warning,
        ))
    }
}

/// 运行进度卡：工作流名 + 进度摘要 + 步骤状态 + 控制按钮。
fn render_workflow_progress(
    run: &WorkflowRunner,
    weak: &WeakEntity<WorkbenchView>,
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
        ..
    } = *palette;
    let phase_color = match run.phase() {
        WorkflowRunPhase::Running => primary,
        WorkflowRunPhase::AwaitingApproval => warning,
        WorkflowRunPhase::Completed => success,
        WorkflowRunPhase::Cancelled => muted,
        WorkflowRunPhase::Failed(_) => danger,
    };

    let mut steps = v_flex().w_full().gap(px(4.));
    for (index, step) in run.steps().iter().enumerate() {
        steps = steps.child(workflow_step_row(
            index,
            step,
            Some(run.step_state(index)),
            palette,
            danger,
            success,
            warning,
        ));
    }

    let mut controls = h_flex().items_center().gap(px(6.));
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
        .w_full()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .child(
            h_flex()
                .min_w_0()
                .items_center()
                .gap(px(6.))
                .child(
                    Icon::new(IconName::Sparkles)
                        .with_size(px(13.))
                        .text_color(phase_color),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(foreground)
                        .child(run.workflow_name().to_string()),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(phase_color)
                        .child(run.progress_label()),
                ),
        )
        .child(controls);

    probe(
        v_flex()
            .id("wb-workflow-progress")
            .w_full()
            .rounded(px(12.))
            .border_1()
            .border_color(border.alpha(0.6))
            .bg(surface.alpha(0.42))
            .px(px(12.))
            .py(px(10.))
            .gap(px(8.))
            .child(header)
            .child(steps),
        "wb-workflow-progress",
    )
    .into_any_element()
}

/// 单步蓝图行：序号 / 状态圆标 + 名称 + Agent 预设 + 人工确认徽标 + 提示词摘要。
fn workflow_step_row(
    index: usize,
    step: &WorkflowStepConfig,
    state: Option<WorkflowStepState>,
    palette: &Palette,
    danger: Hsla,
    success: Hsla,
    warning: Hsla,
) -> AnyElement {
    let Palette {
        surface,
        muted,
        foreground,
        subtitle,
        primary,
        ..
    } = *palette;
    let (disc_bg, disc_fg) = match state {
        Some(WorkflowStepState::Done) => (success.alpha(0.14), success),
        Some(WorkflowStepState::Running) => (primary.alpha(0.16), primary),
        Some(WorkflowStepState::AwaitingApproval) => (warning.alpha(0.16), warning),
        Some(WorkflowStepState::Failed) => (danger.alpha(0.14), danger),
        Some(WorkflowStepState::Cancelled) => (surface, muted),
        _ => (surface, muted),
    };
    let disc_icon = match state {
        Some(WorkflowStepState::Done) => Some(IconName::Check),
        Some(WorkflowStepState::Running) => Some(IconName::Clock),
        Some(WorkflowStepState::AwaitingApproval) => Some(IconName::Shield),
        Some(WorkflowStepState::Failed) => Some(IconName::TriangleAlert),
        Some(WorkflowStepState::Cancelled) => Some(IconName::Square),
        _ => None,
    };
    let mut disc = div()
        .size(px(20.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(999.))
        .bg(disc_bg)
        .text_size(px(11.))
        .text_color(disc_fg);
    if let Some(icon) = disc_icon {
        disc = disc.child(Icon::new(icon).with_size(px(11.)).text_color(disc_fg));
    } else {
        disc = disc.child((index + 1).to_string());
    }

    let gate = step.approval_gate.then(|| {
        probe_dynamic(
            h_flex()
                .id(SharedString::from(format!("wb-workflow-gate-{index}")))
                .flex_shrink_0()
                .items_center()
                .gap(px(3.))
                .rounded(px(999.))
                .bg(warning.alpha(0.14))
                .px(px(6.))
                .py(px(1.))
                .text_size(px(10.))
                .text_color(warning)
                .child(
                    Icon::new(IconName::Shield)
                        .with_size(px(9.))
                        .text_color(warning),
                )
                .child("人工确认"),
            move || format!("wb-workflow-gate-{index}"),
        )
    });

    let state_badge = state.map(|state| {
        let (label, color) = match state {
            WorkflowStepState::Pending => ("待执行", muted),
            WorkflowStepState::Running => ("运行中", primary),
            WorkflowStepState::AwaitingApproval => ("等待确认", warning),
            WorkflowStepState::Done => ("已完成", success),
            WorkflowStepState::Failed => ("失败", danger),
            WorkflowStepState::Cancelled => ("已取消", muted),
        };
        div()
            .flex_shrink_0()
            .text_size(px(10.5))
            .text_color(color)
            .child(label)
    });

    let row = h_flex()
        .id(SharedString::from(format!("wb-workflow-step-{index}")))
        .w_full()
        .min_h(px(34.))
        .items_center()
        .gap(px(8.))
        .px(px(8.))
        .py(px(4.))
        .rounded(px(8.))
        .bg(surface.alpha(0.35))
        .child(disc)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(1.))
                .child(
                    h_flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(foreground)
                                .child(step.name.clone()),
                        )
                        .when_some(step.agent_preset.clone(), |this, preset| {
                            this.child(
                                div()
                                    .flex_shrink_0()
                                    .rounded(px(999.))
                                    .bg(surface)
                                    .px(px(6.))
                                    .py(px(1.))
                                    .text_size(px(10.))
                                    .text_color(subtitle)
                                    .child(preset),
                            )
                        })
                        .when_some(gate, |this, gate| this.child(gate)),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(11.))
                        .text_color(subtitle)
                        .child(step.prompt.clone()),
                ),
        )
        .when_some(state_badge, |this, badge| this.child(badge));

    probe_dynamic(row, move || format!("wb-workflow-step-{index}")).into_any_element()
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
