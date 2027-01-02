//! 「工作流」设置页：内置模板与自定义工作流的列表、创建 / 编辑 / 删除、
//! 步骤编辑器（名称 / 提示词 / 并行组 / Agent 预设 / 人工确认闸门）与当前工作流选择。
//!
//! 所有改动都通过 [`melody_core::config::WorkflowSettings`] 的
//! `upsert` / `remove` / `select` / `restore_builtin` 收口（内部会 `sanitize`），
//! 再经 [`AppState::replace_config`] 防抖落盘。内置模板不可删除，可恢复默认。
//!
//! 页面状态与校验逻辑拆成不依赖 GPUI 的纯数据模型（[`WorkflowDraft`]、
//! [`validate_draft`]、[`save_draft`] 等），便于单测覆盖编辑与 sanitize 行为。

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenuItem},
    switch::Switch,
    v_flex, ActiveTheme as _, Disableable as _, Icon, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::config::{
    builtin_workflows, is_builtin_workflow, WorkflowDefinition, WorkflowSettings,
    WorkflowStepConfig, MAX_WORKFLOW_DEFINITIONS, MAX_WORKFLOW_STEPS,
    WORKFLOW_DESCRIPTION_MAX_CHARS, WORKFLOW_NAME_MAX_CHARS, WORKFLOW_STEP_NAME_MAX_CHARS,
    WORKFLOW_STEP_PARALLEL_GROUP_MAX_CHARS, WORKFLOW_STEP_PROMPT_MAX_CHARS,
};

use crate::app_state::AppState;
use crate::settings::{
    hint_line, setting_row, settings_group, SETTINGS_CAPTION_FONT_SIZE,
    SETTINGS_CAPTION_LINE_HEIGHT, SETTINGS_HINT_FONT_SIZE, SETTINGS_HINT_LINE_HEIGHT,
    SETTINGS_PAGE_GAP, SETTINGS_ROW_FONT_SIZE, SETTINGS_ROW_LINE_HEIGHT,
};
use crate::theme_bridge::{WEIGHT_MEDIUM, WEIGHT_SEMIBOLD};

/// 编辑草稿里的一个步骤（纯数据）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowStepDraft {
    /// 步骤 id；新建步骤时自动生成，编辑已有步骤时保持不变。
    pub id: String,
    /// 步骤展示名。
    pub name: String,
    /// 发给 Agent 的提示词。
    pub prompt: String,
    /// Agent 预设 id；空串表示跟随当前 Agent。
    pub agent_preset: String,
    /// 该步回合结束后是否暂停等待用户确认。
    pub approval_gate: bool,
    /// 并行组名；空串表示顺序执行，连续同名非空组步骤并发执行。
    pub parallel_group: String,
}

/// 工作流编辑草稿（纯数据，页面与单测共用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowDraft {
    /// 稳定 id；新建时自动生成，编辑已有定义时保持不变。
    pub id: String,
    /// 展示名。
    pub name: String,
    /// 一句话说明。
    pub description: String,
    /// 按执行顺序排列的步骤。
    pub steps: Vec<WorkflowStepDraft>,
    /// 正在编辑的已有定义 id；新建时为 `None`。
    pub editing: Option<String>,
}

impl WorkflowDraft {
    /// 为新建工作流生成草稿：自动分配未占用的 `custom-N` id 与一个空白步骤。
    pub fn new_custom(settings: &WorkflowSettings) -> Self {
        Self {
            id: next_custom_id(settings),
            name: String::new(),
            description: String::new(),
            steps: vec![WorkflowStepDraft {
                id: "step-1".to_string(),
                name: String::new(),
                prompt: String::new(),
                agent_preset: String::new(),
                approval_gate: false,
                parallel_group: String::new(),
            }],
            editing: None,
        }
    }

    /// 从已有定义生成编辑草稿。
    pub fn from_definition(definition: &WorkflowDefinition) -> Self {
        Self {
            id: definition.id.clone(),
            name: definition.name.clone(),
            description: definition.description.clone(),
            steps: definition
                .steps
                .iter()
                .map(|step| WorkflowStepDraft {
                    id: step.id.clone(),
                    name: step.name.clone(),
                    prompt: step.prompt.clone(),
                    agent_preset: step.agent_preset.clone().unwrap_or_default(),
                    approval_gate: step.approval_gate,
                    parallel_group: step.parallel_group.clone().unwrap_or_default(),
                })
                .collect(),
            editing: Some(definition.id.clone()),
        }
    }

    /// 追加一个空白步骤；达到上限时返回中文错误（纯模型单测用）。
    #[cfg(test)]
    pub fn add_step(&mut self) -> Result<(), String> {
        if self.steps.len() >= MAX_WORKFLOW_STEPS {
            return Err(format!("最多 {MAX_WORKFLOW_STEPS} 个步骤"));
        }
        let id = next_step_id(self.steps.iter().map(|step| step.id.as_str()));
        self.steps.push(WorkflowStepDraft {
            id,
            name: String::new(),
            prompt: String::new(),
            agent_preset: String::new(),
            approval_gate: false,
            parallel_group: String::new(),
        });
        Ok(())
    }

    /// 删除指定下标的步骤；只剩一步或下标越界时返回 `false`（纯模型单测用）。
    #[cfg(test)]
    pub fn remove_step(&mut self, index: usize) -> bool {
        if self.steps.len() <= 1 || index >= self.steps.len() {
            return false;
        }
        self.steps.remove(index);
        true
    }

    /// 转成持久化定义；空白字段在这里裁剪，空 Agent 预设归一为 `None`。
    pub fn to_definition(&self) -> WorkflowDefinition {
        WorkflowDefinition {
            id: self.id.trim().to_string(),
            name: self.name.trim().to_string(),
            description: self.description.trim().to_string(),
            steps: self
                .steps
                .iter()
                .map(|step| {
                    let preset = step.agent_preset.trim();
                    let parallel_group = step.parallel_group.trim();
                    WorkflowStepConfig {
                        id: step.id.trim().to_string(),
                        name: step.name.trim().to_string(),
                        prompt: step.prompt.trim().to_string(),
                        agent_preset: if preset.is_empty() {
                            None
                        } else {
                            Some(preset.to_string())
                        },
                        approval_gate: step.approval_gate,
                        parallel_group: if parallel_group.is_empty() {
                            None
                        } else {
                            Some(parallel_group.to_string())
                        },
                    }
                })
                .collect(),
        }
    }
}

/// 列表里的一行工作流摘要（页面模型，便于单测）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowSummary {
    /// 稳定 id。
    pub id: String,
    /// 展示名。
    pub name: String,
    /// 一句话说明。
    pub description: String,
    /// 步骤数。
    pub step_count: usize,
    /// 带人工确认闸门的步骤数。
    pub approval_gate_count: usize,
    /// 是否是内置模板。
    pub builtin: bool,
    /// 是否是当前选中的工作流。
    pub selected: bool,
    /// 内置模板是否已被改过（可恢复默认）。
    pub customized_builtin: bool,
}

/// 把当前设置映射成列表摘要。
pub fn workflow_summaries(settings: &WorkflowSettings) -> Vec<WorkflowSummary> {
    let selected = settings.selected().map(|definition| definition.id.as_str());
    let templates = builtin_workflows();
    settings
        .definitions
        .iter()
        .map(|definition| {
            let template = templates
                .iter()
                .find(|template| template.id == definition.id);
            WorkflowSummary {
                id: definition.id.clone(),
                name: definition.name.clone(),
                description: definition.description.clone(),
                step_count: definition.step_count(),
                approval_gate_count: definition.approval_gate_count(),
                builtin: template.is_some(),
                selected: selected == Some(definition.id.as_str()),
                customized_builtin: template.is_some_and(|template| template != definition),
            }
        })
        .collect()
}

/// 校验草稿；返回第一条面向用户的中文错误。
///
/// 校验先于 `upsert`，避免 `sanitize` 静默丢弃空步骤或越界字段。
pub fn validate_draft(draft: &WorkflowDraft, settings: &WorkflowSettings) -> Result<(), String> {
    let id = draft.id.trim();
    if id.is_empty() {
        return Err("工作流 id 不能为空".to_string());
    }
    match draft.editing.as_deref() {
        Some(editing) => {
            if is_builtin_workflow(editing) && editing != id {
                return Err("内置模板的 id 不可修改".to_string());
            }
            if editing != id && settings.definition(id).is_some() {
                return Err(format!("工作流 id `{id}` 已存在"));
            }
        }
        None => {
            if settings.definition(id).is_some() {
                return Err(format!("工作流 id `{id}` 已存在"));
            }
            if settings.definitions.len() >= MAX_WORKFLOW_DEFINITIONS {
                return Err(format!(
                    "最多保存 {MAX_WORKFLOW_DEFINITIONS} 个工作流定义，请先删除不用的自定义工作流"
                ));
            }
        }
    }

    let name = draft.name.trim();
    if name.is_empty() {
        return Err("请填写工作流名称".to_string());
    }
    let name_len = name.chars().count();
    if name_len > WORKFLOW_NAME_MAX_CHARS {
        return Err(format!(
            "工作流名称最多 {WORKFLOW_NAME_MAX_CHARS} 个字符（当前 {name_len}）"
        ));
    }
    let description_len = draft.description.trim().chars().count();
    if description_len > WORKFLOW_DESCRIPTION_MAX_CHARS {
        return Err(format!(
            "工作流说明最多 {WORKFLOW_DESCRIPTION_MAX_CHARS} 个字符（当前 {description_len}）"
        ));
    }
    if draft.steps.is_empty() {
        return Err("至少需要一个步骤".to_string());
    }
    if draft.steps.len() > MAX_WORKFLOW_STEPS {
        return Err(format!(
            "最多 {MAX_WORKFLOW_STEPS} 个步骤（当前 {}）",
            draft.steps.len()
        ));
    }
    for (index, step) in draft.steps.iter().enumerate() {
        let number = index + 1;
        let step_name = step.name.trim();
        if step_name.is_empty() {
            return Err(format!("第 {number} 步：请填写步骤名称"));
        }
        let step_name_len = step_name.chars().count();
        if step_name_len > WORKFLOW_STEP_NAME_MAX_CHARS {
            return Err(format!(
                "第 {number} 步：步骤名称最多 {WORKFLOW_STEP_NAME_MAX_CHARS} 个字符（当前 {step_name_len}）"
            ));
        }
        let prompt = step.prompt.trim();
        if prompt.is_empty() {
            return Err(format!("第 {number} 步：请填写提示词"));
        }
        let prompt_len = prompt.chars().count();
        if prompt_len > WORKFLOW_STEP_PROMPT_MAX_CHARS {
            return Err(format!(
                "第 {number} 步：提示词最多 {WORKFLOW_STEP_PROMPT_MAX_CHARS} 个字符（当前 {prompt_len}）"
            ));
        }
        let parallel_group = step.parallel_group.trim();
        let parallel_group_len = parallel_group.chars().count();
        if parallel_group_len > WORKFLOW_STEP_PARALLEL_GROUP_MAX_CHARS {
            return Err(format!(
                "第 {number} 步：并行组名称最多 {WORKFLOW_STEP_PARALLEL_GROUP_MAX_CHARS} 个字符（当前 {parallel_group_len}）"
            ));
        }
    }
    // 同一个连续并行组整组只看一次闸门；多个闸门会被折叠成一次确认，必须在这里明确拒绝。
    let mut index = 0;
    while index < draft.steps.len() {
        let group = draft.steps[index].parallel_group.trim();
        if !group.is_empty() {
            let mut end = index + 1;
            while end < draft.steps.len() && draft.steps[end].parallel_group.trim() == group {
                end += 1;
            }
            if end - index >= 2 {
                let gated: Vec<usize> = (index..end)
                    .filter(|&step| draft.steps[step].approval_gate)
                    .collect();
                if gated.len() > 1 {
                    let first = gated[0] + 1;
                    let second = gated[1] + 1;
                    return Err(format!(
                        "第 {second} 步：并行组「{group}」只能设置一个人工确认闸门（第 {first} 步已设置）"
                    ));
                }
                index = end;
                continue;
            }
        }
        index += 1;
    }
    Ok(())
}

/// 校验并保存草稿；返回设置是否真的发生变化。
pub fn save_draft(settings: &mut WorkflowSettings, draft: &WorkflowDraft) -> Result<bool, String> {
    validate_draft(draft, settings)?;
    let definition = draft.to_definition();
    let before = settings.clone();
    if let Some(editing) = draft.editing.as_deref() {
        if editing != definition.id && !is_builtin_workflow(editing) {
            settings.definitions.retain(|item| item.id != editing);
        }
    }
    settings.upsert(definition);
    Ok(*settings != before)
}

/// 删除一条工作流；内置模板受保护，返回中文错误。
pub fn delete_workflow(settings: &mut WorkflowSettings, id: &str) -> Result<bool, String> {
    if is_builtin_workflow(id) {
        return Err("内置模板不可删除；如需还原请使用「恢复默认」".to_string());
    }
    Ok(settings.remove(id))
}

/// 把内置模板恢复为出厂内容；非内置 id 返回错误。
pub fn restore_builtin_workflow(settings: &mut WorkflowSettings, id: &str) -> Result<bool, String> {
    if !is_builtin_workflow(id) {
        return Err("只有内置模板可以恢复默认".to_string());
    }
    Ok(settings.restore_builtin(id))
}

/// 选中一条存在的工作流作为当前工作流。
pub fn select_workflow(settings: &mut WorkflowSettings, id: &str) -> Result<bool, String> {
    if settings.definition(id).is_none() {
        return Err(format!("工作流 `{id}` 不存在"));
    }
    Ok(settings.select(id))
}

fn next_custom_id(settings: &WorkflowSettings) -> String {
    let mut ordinal = 1usize;
    loop {
        let candidate = format!("custom-{ordinal}");
        if settings.definition(&candidate).is_none() && !is_builtin_workflow(&candidate) {
            return candidate;
        }
        ordinal += 1;
    }
}

fn next_step_id<'a>(existing: impl IntoIterator<Item = &'a str>) -> String {
    let used: std::collections::BTreeSet<&str> = existing.into_iter().collect();
    let mut ordinal = 1usize;
    loop {
        let candidate = format!("step-{ordinal}");
        if !used.contains(candidate.as_str()) {
            return candidate;
        }
        ordinal += 1;
    }
}

/// 编辑器里一个步骤的输入控件。
struct WorkflowStepInputs {
    id: String,
    name: Entity<InputState>,
    prompt: Entity<TextareaState>,
    /// 并行组名；空串表示顺序执行。
    parallel_group: Entity<InputState>,
    /// Agent 预设 id；空串表示跟随当前 Agent。
    agent_preset: String,
    approval_gate: bool,
}

/// 步骤 Agent 预设下拉的选项：本地 Agent 目录 + 当前已选但不在目录里的预设。
fn step_preset_choices(presets: &[(String, String)], current: &str) -> Vec<(String, String)> {
    let current = current.trim();
    let mut choices = presets.to_vec();
    if !current.is_empty()
        && !choices
            .iter()
            .any(|(id, _)| id.eq_ignore_ascii_case(current))
    {
        choices.push((current.to_string(), current.to_string()));
    }
    choices
}

/// 编辑器里的输入控件集合。
struct WorkflowEditorInputs {
    id: String,
    editing: Option<String>,
    name: Entity<InputState>,
    description: Entity<InputState>,
    steps: Vec<WorkflowStepInputs>,
}

/// 「工作流」设置页。
pub struct WorkflowsPage {
    app_state: Entity<AppState>,
    editor: Option<WorkflowEditorInputs>,
    error: Option<SharedString>,
    notice: Option<SharedString>,
    _app_state_observation: Subscription,
}

impl WorkflowsPage {
    /// 构造页面并订阅配置变化。
    pub fn new(app_state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let app_state_observation = cx.observe(&app_state, |_, _, cx| cx.notify());
        Self {
            app_state,
            editor: None,
            error: None,
            notice: None,
            _app_state_observation: app_state_observation,
        }
    }

    fn settings(&self, cx: &App) -> WorkflowSettings {
        self.app_state.read(cx).config_snapshot().workflows
    }

    fn open_editor(&mut self, draft: WorkflowDraft, window: &mut Window, cx: &mut Context<Self>) {
        let WorkflowDraft {
            id,
            name: draft_name,
            description: draft_description,
            steps: draft_steps,
            editing,
        } = draft;
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("工作流名称")
                .default_value(draft_name)
        });
        let description = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("一句话说明（可选）")
                .default_value(draft_description)
        });
        let steps = draft_steps
            .into_iter()
            .map(|step| {
                let name = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("步骤名称")
                        .default_value(step.name)
                });
                let prompt = cx.new(|cx| {
                    let mut state =
                        TextareaState::new(window, cx).placeholder("发给 Agent 的提示词");
                    if !step.prompt.is_empty() {
                        state.set_value(step.prompt, window, cx);
                    }
                    state
                });
                let parallel_group = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("并行组（可选）")
                        .default_value(step.parallel_group)
                });
                let agent_preset = step.agent_preset;
                WorkflowStepInputs {
                    id: step.id,
                    name,
                    prompt,
                    parallel_group,
                    agent_preset,
                    approval_gate: step.approval_gate,
                }
            })
            .collect();
        self.editor = Some(WorkflowEditorInputs {
            id,
            editing,
            name,
            description,
            steps,
        });
        self.error = None;
        self.notice = None;
        cx.notify();
    }

    fn draft_from_inputs(&self, cx: &App) -> Option<WorkflowDraft> {
        let editor = self.editor.as_ref()?;
        Some(WorkflowDraft {
            id: editor.id.clone(),
            editing: editor.editing.clone(),
            name: editor.name.read(cx).value().to_string(),
            description: editor.description.read(cx).value().to_string(),
            steps: editor
                .steps
                .iter()
                .map(|step| WorkflowStepDraft {
                    id: step.id.clone(),
                    name: step.name.read(cx).value().to_string(),
                    prompt: step.prompt.read(cx).value().to_string(),
                    agent_preset: step.agent_preset.clone(),
                    approval_gate: step.approval_gate,
                    parallel_group: step.parallel_group.read(cx).value().to_string(),
                })
                .collect(),
        })
    }

    fn start_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.settings(cx);
        let draft = WorkflowDraft::new_custom(&settings);
        self.open_editor(draft, window, cx);
    }

    fn start_edit(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.settings(cx);
        let Some(definition) = settings.definition(id) else {
            self.error = Some(SharedString::from(format!("工作流 `{id}` 不存在")));
            self.notice = None;
            cx.notify();
            return;
        };
        let draft = WorkflowDraft::from_definition(definition);
        self.open_editor(draft, window, cx);
    }

    fn cancel_editor(&mut self, cx: &mut Context<Self>) {
        self.editor = None;
        self.error = None;
        self.notice = None;
        cx.notify();
    }

    fn save_editor(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.draft_from_inputs(cx) else {
            return;
        };
        let mut config = self.app_state.read(cx).config_snapshot();
        match save_draft(&mut config.workflows, &draft) {
            Ok(changed) => {
                if changed {
                    self.app_state
                        .update(cx, |state, cx| state.replace_config(config, cx));
                }
                self.editor = None;
                self.error = None;
                self.notice = Some(SharedString::from(if draft.editing.is_some() {
                    "已保存工作流"
                } else {
                    "已创建工作流"
                }));
            }
            Err(message) => {
                self.error = Some(SharedString::from(message));
                self.notice = None;
            }
        }
        cx.notify();
    }

    fn delete(&mut self, id: &str, cx: &mut Context<Self>) {
        let mut config = self.app_state.read(cx).config_snapshot();
        match delete_workflow(&mut config.workflows, id) {
            Ok(true) => {
                self.app_state
                    .update(cx, |state, cx| state.replace_config(config, cx));
                if self
                    .editor
                    .as_ref()
                    .is_some_and(|editor| editor.editing.as_deref() == Some(id))
                {
                    self.editor = None;
                }
                self.error = None;
                self.notice = Some(SharedString::from("已删除工作流"));
            }
            Ok(false) => {
                self.error = Some(SharedString::from(format!("工作流 `{id}` 不存在")));
                self.notice = None;
            }
            Err(message) => {
                self.error = Some(SharedString::from(message));
                self.notice = None;
            }
        }
        cx.notify();
    }

    fn select(&mut self, id: &str, cx: &mut Context<Self>) {
        let mut config = self.app_state.read(cx).config_snapshot();
        match select_workflow(&mut config.workflows, id) {
            Ok(true) => {
                self.app_state
                    .update(cx, |state, cx| state.replace_config(config, cx));
                self.error = None;
                self.notice = Some(SharedString::from("已设为当前工作流"));
            }
            Ok(false) => {
                self.error = None;
                self.notice = None;
            }
            Err(message) => {
                self.error = Some(SharedString::from(message));
                self.notice = None;
            }
        }
        cx.notify();
    }

    fn restore(&mut self, id: &str, cx: &mut Context<Self>) {
        let mut config = self.app_state.read(cx).config_snapshot();
        match restore_builtin_workflow(&mut config.workflows, id) {
            Ok(true) => {
                self.app_state
                    .update(cx, |state, cx| state.replace_config(config, cx));
                if self
                    .editor
                    .as_ref()
                    .is_some_and(|editor| editor.editing.as_deref() == Some(id))
                {
                    self.editor = None;
                }
                self.error = None;
                self.notice = Some(SharedString::from("已恢复内置模板默认内容"));
            }
            Ok(false) => {
                self.error = None;
                self.notice = Some(SharedString::from("内置模板已是默认内容"));
            }
            Err(message) => {
                self.error = Some(SharedString::from(message));
                self.notice = None;
            }
        }
        cx.notify();
    }

    fn add_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(step_count) = self.editor.as_ref().map(|editor| editor.steps.len()) else {
            return;
        };
        if step_count >= MAX_WORKFLOW_STEPS {
            self.error = Some(SharedString::from(format!(
                "最多 {MAX_WORKFLOW_STEPS} 个步骤"
            )));
            self.notice = None;
            cx.notify();
            return;
        }
        let id = self
            .editor
            .as_ref()
            .map(|editor| next_step_id(editor.steps.iter().map(|step| step.id.as_str())))
            .unwrap_or_else(|| "step-1".to_string());
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("步骤名称"));
        let prompt = cx.new(|cx| TextareaState::new(window, cx).placeholder("发给 Agent 的提示词"));
        if let Some(editor) = self.editor.as_mut() {
            let parallel_group =
                cx.new(|cx| InputState::new(window, cx).placeholder("并行组（可选）"));
            editor.steps.push(WorkflowStepInputs {
                id,
                name,
                prompt,
                parallel_group,
                agent_preset: String::new(),
                approval_gate: false,
            });
        }
        self.error = None;
        cx.notify();
    }

    fn remove_step(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        if editor.steps.len() <= 1 {
            self.error = Some(SharedString::from("至少保留一个步骤"));
            self.notice = None;
            cx.notify();
            return;
        }
        if index < editor.steps.len() {
            editor.steps.remove(index);
            self.error = None;
            cx.notify();
        }
    }

    fn toggle_gate(&mut self, index: usize, checked: bool, cx: &mut Context<Self>) {
        if let Some(step) = self
            .editor
            .as_mut()
            .and_then(|editor| editor.steps.get_mut(index))
        {
            step.approval_gate = checked;
            cx.notify();
        }
    }

    fn set_step_preset(&mut self, index: usize, preset: String, cx: &mut Context<Self>) {
        if let Some(step) = self
            .editor
            .as_mut()
            .and_then(|editor| editor.steps.get_mut(index))
        {
            step.agent_preset = preset;
            cx.notify();
        }
    }

    fn render_workflow_row(&self, summary: &WorkflowSummary, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let danger = theme.danger;
        let success = theme.success;

        let mut badges = h_flex().gap(px(8.)).items_center().child(
            div()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(crate::ui::RADIUS_SM))
                .bg(theme
                    .muted
                    .alpha(if theme.mode.is_dark() { 0.45 } else { 0.55 }))
                .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                .font_weight(FontWeight(WEIGHT_MEDIUM))
                .text_color(muted)
                .child(if summary.builtin {
                    "内置模板"
                } else {
                    "自定义"
                }),
        );
        if summary.selected {
            // 对齐 Kettu `.ui-ss-badge[data-tone='ok']`：6px 绿点 + 文本。
            badges = badges.child(
                h_flex()
                    .items_center()
                    .gap(px(5.))
                    .child(div().size(px(6.)).rounded_full().bg(success))
                    .child(
                        div()
                            .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                            .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                            .text_color(theme.foreground)
                            .child("当前"),
                    ),
            );
        }

        let mut meta = format!(
            "{} 步 · {} 个确认闸门 · {}",
            summary.step_count, summary.approval_gate_count, summary.id
        );
        if summary.customized_builtin {
            meta.push_str(" · 已修改");
        }

        let mut actions = h_flex().gap(px(6.)).items_center();
        if !summary.selected {
            let id = summary.id.clone();
            let page = cx.entity().downgrade();
            actions = actions.child(
                Button::new(SharedString::from(format!(
                    "workflows-select-{}",
                    summary.id
                )))
                .label("设为当前")
                .small()
                .on_click(move |_, _, cx| {
                    let id = id.clone();
                    let _ = page.update(cx, |page, cx| page.select(&id, cx));
                }),
            );
        }
        {
            let id = summary.id.clone();
            let page = cx.entity().downgrade();
            actions = actions.child(
                Button::new(SharedString::from(format!("workflows-edit-{}", summary.id)))
                    .label("编辑")
                    .small()
                    .on_click(move |_, window, cx| {
                        let id = id.clone();
                        let _ = page.update(cx, |page, cx| page.start_edit(&id, window, cx));
                    }),
            );
        }
        if summary.builtin && summary.customized_builtin {
            let id = summary.id.clone();
            let page = cx.entity().downgrade();
            actions = actions.child(
                Button::new(SharedString::from(format!(
                    "workflows-restore-{}",
                    summary.id
                )))
                .label("恢复默认")
                .small()
                .on_click(move |_, _, cx| {
                    let id = id.clone();
                    let _ = page.update(cx, |page, cx| page.restore(&id, cx));
                }),
            );
        }
        if !summary.builtin {
            let id = summary.id.clone();
            let page = cx.entity().downgrade();
            actions = actions.child(
                Button::new(SharedString::from(format!(
                    "workflows-delete-{}",
                    summary.id
                )))
                .label("删除")
                .ghost()
                .small()
                .text_color(danger)
                .on_click(move |_, _, cx| {
                    let id = id.clone();
                    let _ = page.update(cx, |page, cx| page.delete(&id, cx));
                }),
            );
        }

        let mut info = v_flex().flex_1().min_w_0().gap(px(2.)).child(
            h_flex()
                .gap(px(8.))
                .items_center()
                .child(
                    div()
                        .text_size(px(SETTINGS_ROW_FONT_SIZE))
                        .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_MEDIUM))
                        .child(summary.name.clone()),
                )
                .child(badges),
        );
        if !summary.description.is_empty() {
            info = info.child(
                div()
                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                    .text_color(muted)
                    .child(summary.description.clone()),
            );
        }
        info = info.child(
            div()
                .text_size(px(SETTINGS_HINT_FONT_SIZE))
                .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                .text_color(muted)
                .child(meta),
        );

        // 已在 settings_group 卡片内：对齐 Kettu settings.css，去掉多余嵌套描边，补上 16px 前置图标。
        let _ = border;
        h_flex()
            .w_full()
            .gap(px(12.))
            .items_center()
            .child(
                div()
                    .size(px(20.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(IconName::Workflow).size_4().text_color(muted)),
            )
            .child(info)
            .child(actions)
            .into_any_element()
    }

    fn render_editor(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let editor = self.editor.as_ref()?;
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let danger = theme.danger;
        let warning = theme.warning;
        let surface = theme.muted;
        let foreground = theme.foreground;
        let background = theme.background;
        let primary = theme.primary;

        let title = if editor.editing.is_some() {
            format!("编辑工作流 · {}", editor.id)
        } else {
            format!("新建工作流 · {}", editor.id)
        };

        let mut content = v_flex()
            .w_full()
            .gap(px(10.))
            .child(
                div()
                    .text_size(px(SETTINGS_ROW_FONT_SIZE))
                    .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                    .child(title),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(SETTINGS_HINT_FONT_SIZE))
                            .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                            .text_color(muted)
                            .child("名称"),
                    )
                    .child(Input::new(&editor.name).small()),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(SETTINGS_HINT_FONT_SIZE))
                            .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                            .text_color(muted)
                            .child("说明"),
                    )
                    .child(Input::new(&editor.description).small()),
            );

        let main_presets: Vec<(String, String)> = {
            let catalog = self.app_state.read(cx).agent_catalog();
            let mut presets: Vec<(String, String)> = catalog
                .iter()
                .map(|agent| (agent.id.clone(), agent.name.clone()))
                .collect();
            if presets.is_empty() {
                presets.push((
                    melody_core::config::DEFAULT_BOT_AGENT_PRESET.to_string(),
                    "Claude Code".to_string(),
                ));
            }
            presets
        };

        let mut step_rows: Vec<AnyElement> = Vec::with_capacity(editor.steps.len() * 2);
        for (index, step) in editor.steps.iter().enumerate() {
            let gate = {
                let page = cx.entity().downgrade();
                Switch::new(SharedString::from(format!("workflow-step-gate-{index}")))
                    .checked(step.approval_gate)
                    .on_change(move |checked, _, cx| {
                        let checked = *checked;
                        let _ = page.update(cx, |page, cx| page.toggle_gate(index, checked, cx));
                    })
            };
            let remove = {
                let page = cx.entity().downgrade();
                Button::new(SharedString::from(format!("workflow-step-remove-{index}")))
                    .label("删除步骤")
                    .ghost()
                    .small()
                    .text_color(danger)
                    .disabled(editor.steps.len() <= 1)
                    .on_click(move |_, _, cx| {
                        let _ = page.update(cx, |page, cx| page.remove_step(index, cx));
                    })
            };
            let preset = step.agent_preset.trim().to_string();
            let preset_choices = step_preset_choices(&main_presets, &preset);
            let preset_label = preset_choices
                .iter()
                .find(|(id, _)| id.eq_ignore_ascii_case(&preset))
                .map(|(_, label)| label.clone())
                .unwrap_or_else(|| "跟随当前 Agent".to_string());
            let preset_label = if preset.is_empty() {
                "跟随当前 Agent".to_string()
            } else {
                preset_label
            };
            let agent_chip: AnyElement = if preset.is_empty() {
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(4.))
                    .rounded(px(crate::ui::RADIUS_SM))
                    .bg(foreground.alpha(0.055))
                    .px(px(6.))
                    .py(px(2.))
                    .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                    .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                    .text_color(muted)
                    .child(
                        Icon::new(IconName::Sparkles)
                            .with_size(px(11.))
                            .text_color(primary),
                    )
                    .child("跟随当前 Agent")
                    .into_any_element()
            } else {
                h_flex()
                    .flex_shrink_0()
                    .max_w(px(160.))
                    .items_center()
                    .gap(px(4.))
                    .rounded(px(crate::ui::RADIUS_SM))
                    .bg(foreground.alpha(0.055))
                    .px(px(6.))
                    .py(px(2.))
                    .child(
                        Icon::new(IconName::Bot)
                            .with_size(px(11.))
                            .text_color(muted),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                            .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                            .text_color(foreground)
                            .child(preset.clone()),
                    )
                    .into_any_element()
            };
            let gate_pill = step.approval_gate.then(|| {
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(3.))
                    .rounded(px(crate::ui::RADIUS_SM))
                    .bg(warning.alpha(0.10))
                    .border_1()
                    .border_color(warning.alpha(0.28))
                    .px(px(6.))
                    .py(px(1.))
                    .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                    .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                    .text_color(warning)
                    .child(
                        Icon::new(IconName::Shield)
                            .with_size(px(9.))
                            .text_color(warning),
                    )
                    .child("人工确认")
                    .into_any_element()
            });
            let disc = div()
                .size(px(24.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(surface)
                .border_1()
                .border_color(if step.approval_gate {
                    warning.alpha(0.5)
                } else {
                    border.alpha(0.9)
                })
                .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                .text_color(if step.approval_gate { warning } else { muted })
                .child(format!("{:02}", index + 1));
            let card = v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(6.))
                .rounded(px(12.))
                .border_1()
                .border_color(if step.approval_gate {
                    warning.alpha(0.45)
                } else {
                    border.alpha(0.9)
                })
                .when(step.approval_gate, |this| this.border_dashed())
                .bg(background.alpha(0.75))
                .p(px(10.))
                .child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            h_flex()
                                .min_w_0()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(SETTINGS_ROW_FONT_SIZE))
                                        .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                                        .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                                        .child(format!("步骤 {}", index + 1)),
                                )
                                .when_some(gate_pill, |this, pill| this.child(pill))
                                .child(agent_chip),
                        )
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .gap(px(8.))
                                .items_center()
                                .child(
                                    div()
                                        .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                        .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                        .text_color(muted)
                                        .child("人工确认闸门"),
                                )
                                .child(gate)
                                .child(remove),
                        ),
                )
                .child(
                    v_flex()
                        .w_full()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                .text_color(muted)
                                .child("步骤名称"),
                        )
                        .child(Input::new(&step.name).small()),
                )
                .child(
                    v_flex()
                        .w_full()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                .text_color(muted)
                                .child("提示词"),
                        )
                        .child(
                            Textarea::new(&step.prompt)
                                .h(px(96.))
                                .w_full()
                                .text_size(px(SETTINGS_ROW_FONT_SIZE))
                                .line_height(px(SETTINGS_ROW_LINE_HEIGHT)),
                        ),
                )
                .child(
                    v_flex()
                        .w_full()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                .text_color(muted)
                                .child("并行组（可选）"),
                        )
                        .child(Input::new(&step.parallel_group).small())
                        .child(
                            div()
                                .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                .text_color(muted)
                                .child("连续多步填写相同的非空组名会同时并发执行，每步各用独立会话；留空按顺序执行"),
                        ),
                )
                .child(
                    v_flex()
                        .w_full()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                .text_color(muted)
                                .child("Agent 预设（换到不同预设时该步会在新会话里执行）"),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .gap(px(8.))
                                .child({
                                    let page = cx.entity().downgrade();
                                    let current = preset.clone();
                                    let choices = preset_choices.clone();
                                    Button::new(SharedString::from(format!(
                                        "workflow-step-preset-{index}"
                                    )))
                                    .label(preset_label)
                                    .small()
                                    .dropdown_caret(true)
                                    .dropdown_menu(
                                        move |menu, _, _| {
                                            let clear_page = page.clone();
                                            let mut menu = menu.item(
                                                PopupMenuItem::new("跟随当前 Agent")
                                                    .checked(current.is_empty())
                                                    .on_click(move |_, _, cx| {
                                                        let _ =
                                                            clear_page.update(cx, |page, cx| {
                                                                page.set_step_preset(
                                                                    index,
                                                                    String::new(),
                                                                    cx,
                                                                );
                                                            });
                                                    }),
                                            );
                                            for (id, label) in &choices {
                                                let page = page.clone();
                                                let id = id.clone();
                                                let checked =
                                                    current.eq_ignore_ascii_case(id.as_str());
                                                menu = menu.item(
                                                    PopupMenuItem::new(label.clone())
                                                        .checked(checked)
                                                        .on_click(move |_, _, cx| {
                                                            let id = id.clone();
                                                            let _ = page.update(cx, |page, cx| {
                                                                page.set_step_preset(index, id, cx);
                                                            });
                                                        }),
                                                );
                                            }
                                            menu
                                        },
                                    )
                                })
                                .child(
                                    div()
                                        .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                        .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                        .text_color(muted)
                                        .child("留空跟随当前 Agent；预设不同则切换到新会话继续"),
                                ),
                        ),
                );
            step_rows.push(
                h_flex()
                    .w_full()
                    .items_start()
                    .child(
                        div()
                            .w(px(32.))
                            .flex_shrink_0()
                            .flex()
                            .justify_center()
                            .pt(px(8.))
                            .child(disc),
                    )
                    .child(card)
                    .into_any_element(),
            );
            if index + 1 < editor.steps.len() {
                let next = &editor.steps[index + 1];
                let next_gated = next.approval_gate;
                let current_group = step.parallel_group.read(cx).value().trim().to_string();
                let next_group = next.parallel_group.read(cx).value().trim().to_string();
                let same_parallel_group = !current_group.is_empty() && current_group == next_group;
                let tone = if next_gated {
                    warning.alpha(0.5)
                } else if same_parallel_group {
                    primary.alpha(0.55)
                } else {
                    foreground.alpha(0.2)
                };
                step_rows.push(editor_step_connector(next_gated, tone));
            }
        }
        content = content.child(v_flex().w_full().gap(px(0.)).children(step_rows));

        let add_step = {
            let page = cx.entity().downgrade();
            Button::new("workflow-step-add")
                .label("添加步骤")
                .small()
                .on_click(move |_, window, cx| {
                    let _ = page.update(cx, |page, cx| page.add_step(window, cx));
                })
        };
        let save = {
            let page = cx.entity().downgrade();
            Button::new("workflow-editor-save")
                .label("保存")
                .primary()
                .small()
                .on_click(move |_, _, cx| {
                    let _ = page.update(cx, |page, cx| page.save_editor(cx));
                })
        };
        let cancel = {
            let page = cx.entity().downgrade();
            Button::new("workflow-editor-cancel")
                .label("取消")
                .ghost()
                .small()
                .on_click(move |_, _, cx| {
                    let _ = page.update(cx, |page, cx| page.cancel_editor(cx));
                })
        };

        content = content.child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(add_step)
                .child(
                    h_flex()
                        .gap(px(8.))
                        .items_center()
                        .child(cancel)
                        .child(save),
                ),
        );

        Some(content.into_any_element())
    }
}

/// 编辑器步骤卡之间的轨道连线：目标步骤带人工确认闸门时用虚线提示。
fn editor_step_connector(dashed: bool, color: Hsla) -> AnyElement {
    let rail = if dashed {
        div()
            .w(px(32.))
            .h(px(16.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(2.5))
            .children((0..3).map(|_| {
                div()
                    .w(px(1.5))
                    .h(px(3.))
                    .rounded_full()
                    .bg(color)
                    .into_any_element()
            }))
            .into_any_element()
    } else {
        div()
            .w(px(32.))
            .h(px(16.))
            .flex_shrink_0()
            .relative()
            .flex()
            .justify_center()
            .child(div().w(px(1.5)).h(px(16.)).bg(color))
            .child(
                div()
                    .absolute()
                    .bottom(px(0.))
                    .left(px(0.))
                    .w(px(32.))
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
        .h(px(16.))
        .items_center()
        .child(rail)
        .into_any_element()
}

impl Render for WorkflowsPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.settings(cx);
        let summaries = workflow_summaries(&settings);
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let danger = theme.danger;
        let success = theme.success;

        let selected_label = settings
            .selected()
            .map(|definition| format!("{}（{} 步）", definition.name, definition.step_count()))
            .unwrap_or_else(|| "未选择".to_string());

        let new_button = {
            let page = cx.entity().downgrade();
            Button::new("workflows-new")
                .label("新建工作流")
                .primary()
                .small()
                .on_click(move |_, window, cx| {
                    let _ = page.update(cx, |page, cx| page.start_new(window, cx));
                })
        };

        let mut top_rows = vec![
            setting_row(
                "当前工作流",
                "工作台首页启动卡片默认选中的工作流",
                div()
                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                    .text_color(muted)
                    .child(selected_label)
                    .into_any_element(),
                cx,
            ),
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(
                    div()
                        .text_size(px(SETTINGS_HINT_FONT_SIZE))
                        .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                        .text_color(muted)
                        .child(format!("共 {} 条定义", summaries.len())),
                )
                .child(new_button)
                .into_any_element(),
        ];
        if let Some(error) = self.error.clone() {
            top_rows.push(hint_line(error, danger));
        }
        if let Some(notice) = self.notice.clone() {
            top_rows.push(hint_line(notice, success));
        }

        let mut list_rows: Vec<AnyElement> = summaries
            .iter()
            .map(|summary| self.render_workflow_row(summary, cx))
            .collect();
        if list_rows.is_empty() {
            list_rows.push(
                div()
                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                    .text_color(muted)
                    .child("还没有工作流定义。")
                    .into_any_element(),
            );
        }

        let mut page = v_flex()
            .id("workflows-page")
            .w_full()
            .gap(SETTINGS_PAGE_GAP)
            .child(settings_group(
                "工作流",
                Some("工作流定义保存在 config.json；内置模板不可删除，可随时恢复默认"),
                top_rows,
                cx,
            ))
            .child(settings_group("全部工作流", None, list_rows, cx));

        if let Some(editor) = self.render_editor(cx) {
            page = page.child(settings_group("工作流编辑器", None, vec![editor], cx));
        }

        #[cfg(test)]
        let page = page.debug_selector(|| "workflows-page".to_string());
        page
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::{
        delete_workflow, restore_builtin_workflow, save_draft, select_workflow,
        step_preset_choices, validate_draft, workflow_summaries, WorkflowDraft,
    };
    use melody_core::config::{
        builtin_workflows, is_builtin_workflow, WorkflowSettings, MAX_WORKFLOW_STEPS,
        WORKFLOW_NAME_MAX_CHARS, WORKFLOW_STEP_PARALLEL_GROUP_MAX_CHARS,
    };

    fn filled_draft(settings: &WorkflowSettings) -> WorkflowDraft {
        let mut draft = WorkflowDraft::new_custom(settings);
        draft.name = "  我的流程  ".to_string();
        draft.description = "  说明  ".to_string();
        draft.steps[0].name = "  第一步  ".to_string();
        draft.steps[0].prompt = "  做点事  ".to_string();
        draft.steps[0].agent_preset = "  codex  ".to_string();
        draft.steps[0].approval_gate = true;
        draft
    }

    #[test]
    fn new_custom_draft_gets_unique_id_and_blank_step() {
        let mut settings = WorkflowSettings::default();
        let first = WorkflowDraft::new_custom(&settings);
        assert_eq!(first.id, "custom-1");
        assert!(first.editing.is_none());
        assert_eq!(first.steps.len(), 1);
        assert!(first.steps[0].prompt.is_empty());

        let draft = filled_draft(&settings);
        assert!(save_draft(&mut settings, &draft).expect("保存成功"));
        let second = WorkflowDraft::new_custom(&settings);
        assert_eq!(second.id, "custom-2", "已占用的 id 要跳过");
    }

    #[test]
    fn validation_reports_honest_errors() {
        let settings = WorkflowSettings::default();
        let mut draft = WorkflowDraft::new_custom(&settings);
        assert!(validate_draft(&draft, &settings)
            .unwrap_err()
            .contains("名称"));
        draft.name = "流程".to_string();
        assert!(validate_draft(&draft, &settings)
            .unwrap_err()
            .contains("步骤名称"));
        draft.steps[0].name = "步骤".to_string();
        assert!(validate_draft(&draft, &settings)
            .unwrap_err()
            .contains("提示词"));
        draft.steps[0].prompt = "做事".to_string();
        assert!(validate_draft(&draft, &settings).is_ok());

        draft.name = "名".repeat(WORKFLOW_NAME_MAX_CHARS + 1);
        assert!(validate_draft(&draft, &settings)
            .unwrap_err()
            .contains("最多"));
        draft.name = "流程".to_string();
        draft.steps.clear();
        assert!(validate_draft(&draft, &settings)
            .unwrap_err()
            .contains("至少需要一个步骤"));
    }

    #[test]
    fn save_draft_trims_and_sanitizes_through_workflow_settings() {
        let mut settings = WorkflowSettings::default();
        let draft = filled_draft(&settings);
        assert!(save_draft(&mut settings, &draft).expect("保存成功"));
        let saved = settings.definition("custom-1").expect("自定义流程已保存");
        assert_eq!(saved.name, "我的流程");
        assert_eq!(saved.description, "说明");
        assert_eq!(saved.steps[0].name, "第一步");
        assert_eq!(saved.steps[0].prompt, "做点事");
        assert_eq!(saved.steps[0].agent_preset.as_deref(), Some("codex"));
        assert!(saved.steps[0].approval_gate);
        for builtin in builtin_workflows() {
            assert!(settings.definition(&builtin.id).is_some());
        }
    }

    #[test]
    fn editing_existing_workflow_keeps_id_and_updates_steps() {
        let mut settings = WorkflowSettings::default();
        let draft = filled_draft(&settings);
        save_draft(&mut settings, &draft).expect("创建成功");
        let mut editing = WorkflowDraft::from_definition(
            settings.definition("custom-1").expect("自定义流程存在"),
        );
        assert_eq!(editing.editing.as_deref(), Some("custom-1"));
        editing.name = "改名后的流程".to_string();
        editing.steps[0].approval_gate = false;
        editing.add_step().expect("可以加步骤");
        editing.steps[1].name = "第二步".to_string();
        editing.steps[1].prompt = "继续".to_string();
        assert!(save_draft(&mut settings, &editing).expect("保存成功"));
        let saved = settings.definition("custom-1").expect("仍存在");
        assert_eq!(saved.name, "改名后的流程");
        assert_eq!(saved.steps.len(), 2);
        assert!(!saved.steps[0].approval_gate);
        assert_eq!(saved.steps[1].id, "step-2");
        assert_eq!(
            settings
                .definitions
                .iter()
                .filter(|definition| definition.id == "custom-1")
                .count(),
            1
        );
    }

    #[test]
    fn builtins_are_protected_from_delete_and_restorable() {
        let mut settings = WorkflowSettings::default();
        let builtin = builtin_workflows().into_iter().next().expect("内置模板");
        assert!(delete_workflow(&mut settings, &builtin.id).is_err());
        assert!(settings.definition(&builtin.id).is_some());

        let mut draft =
            WorkflowDraft::from_definition(settings.definition(&builtin.id).expect("内置模板存在"));
        draft.name = "改过的内置模板".to_string();
        save_draft(&mut settings, &draft).expect("内置模板可编辑");
        let summary = workflow_summaries(&settings)
            .into_iter()
            .find(|summary| summary.id == builtin.id)
            .expect("摘要存在");
        assert!(summary.builtin);
        assert!(summary.customized_builtin);

        assert!(restore_builtin_workflow(&mut settings, &builtin.id).expect("恢复成功"));
        assert_eq!(settings.definition(&builtin.id), Some(&builtin));
        assert!(!restore_builtin_workflow(&mut settings, &builtin.id).expect("再次恢复"));
        assert!(restore_builtin_workflow(&mut settings, "custom-1").is_err());
    }

    #[test]
    fn selection_and_delete_fallback() {
        let mut settings = WorkflowSettings::default();
        let second = builtin_workflows()
            .get(1)
            .expect("第二个内置模板")
            .id
            .clone();
        assert!(select_workflow(&mut settings, &second).expect("选中成功"));
        assert_eq!(settings.selected_id.as_deref(), Some(second.as_str()));
        assert!(!select_workflow(&mut settings, &second).expect("重复选中不变化"));
        assert!(select_workflow(&mut settings, "missing").is_err());

        let draft = filled_draft(&settings);
        save_draft(&mut settings, &draft).expect("创建成功");
        assert!(select_workflow(&mut settings, "custom-1").expect("选中自定义"));
        assert!(delete_workflow(&mut settings, "custom-1").expect("删除成功"));
        assert!(settings.definition("custom-1").is_none());
        assert_eq!(
            settings.selected_id.as_deref(),
            settings.definitions.first().map(|d| d.id.as_str()),
            "删除当前选中项后回退到第一条"
        );
    }

    #[test]
    fn step_editing_respects_limits() {
        let settings = WorkflowSettings::default();
        let mut draft = WorkflowDraft::new_custom(&settings);
        assert!(!draft.remove_step(0), "至少保留一个步骤");
        for _ in 1..MAX_WORKFLOW_STEPS {
            draft.add_step().expect("未到上限");
        }
        assert_eq!(draft.steps.len(), MAX_WORKFLOW_STEPS);
        assert!(draft.add_step().is_err(), "超过上限要报错");
        let ids: std::collections::BTreeSet<&str> =
            draft.steps.iter().map(|step| step.id.as_str()).collect();
        assert_eq!(ids.len(), draft.steps.len(), "步骤 id 唯一");
        assert!(draft.remove_step(0));
        assert_eq!(draft.steps.len(), MAX_WORKFLOW_STEPS - 1);
    }

    #[test]
    fn parallel_group_roundtrips_trims_and_validates_length() {
        let mut settings = WorkflowSettings::default();
        let mut draft = filled_draft(&settings);
        draft.steps[0].parallel_group = "  前端  ".to_string();
        draft.add_step().expect("可以加步骤");
        draft.steps[1].name = "第二步".to_string();
        draft.steps[1].prompt = "继续".to_string();
        draft.steps[1].parallel_group = "前端".to_string();
        save_draft(&mut settings, &draft).expect("保存成功");
        let saved = settings.definition("custom-1").expect("自定义流程已保存");
        assert_eq!(saved.steps[0].parallel_group.as_deref(), Some("前端"));
        assert_eq!(saved.steps[1].parallel_group.as_deref(), Some("前端"));
        let editing = WorkflowDraft::from_definition(saved);
        assert_eq!(editing.steps[0].parallel_group, "前端");
        assert_eq!(editing.steps[1].parallel_group, "前端");

        let mut draft = draft.clone();
        draft.editing = Some("custom-1".to_string());
        draft.steps[0].parallel_group = "   ".to_string();
        save_draft(&mut settings, &draft).expect("空白组名保存成功");
        assert_eq!(
            settings.definition("custom-1").expect("仍存在").steps[0].parallel_group,
            None,
            "空白并行组归一为 None"
        );

        let mut too_long = draft.clone();
        too_long.steps[0].parallel_group = "组".repeat(WORKFLOW_STEP_PARALLEL_GROUP_MAX_CHARS + 1);
        let error = validate_draft(&too_long, &settings).expect_err("超长并行组应报错");
        assert!(error.contains("并行组名称最多"), "{error}");

        // 同一个连续并行组里多个闸门会被折叠成一次确认，保存前必须明确报错。
        let mut multi_gate = draft.clone();
        multi_gate.steps[0].parallel_group = "并行".to_string();
        multi_gate.steps[0].approval_gate = true;
        multi_gate.steps[1].parallel_group = "并行".to_string();
        multi_gate.steps[1].approval_gate = true;
        let error = validate_draft(&multi_gate, &settings).expect_err("同组多闸门应报错");
        assert!(error.contains("只能设置一个人工确认闸门"), "{error}");
        assert!(error.contains("并行"), "{error}");
        // 不同组或顺序步骤各自带闸门合法。
        multi_gate.steps[1].parallel_group = "另一组".to_string();
        assert!(validate_draft(&multi_gate, &settings).is_ok());
    }

    #[test]
    fn step_preset_choices_include_catalog_and_keep_unknown_current() {
        let presets = vec![
            ("claude-code".to_string(), "Claude Code".to_string()),
            ("codex".to_string(), "Codex".to_string()),
        ];
        assert_eq!(
            step_preset_choices(&presets, "codex"),
            presets,
            "目录里已有的预设不重复追加"
        );
        let with_missing = step_preset_choices(&presets, "  custom-local  ");
        assert_eq!(with_missing.len(), 3);
        assert_eq!(
            with_missing
                .last()
                .map(|(id, label)| (id.as_str(), label.as_str())),
            Some(("custom-local", "custom-local")),
            "旧配置里不在目录的预设仍要显示为当前选项"
        );
        assert_eq!(step_preset_choices(&presets, "  "), presets);
    }

    #[test]
    fn summaries_mark_selected_and_builtin() {
        let settings = WorkflowSettings::default();
        let summaries = workflow_summaries(&settings);
        assert_eq!(summaries.len(), builtin_workflows().len());
        assert!(summaries
            .iter()
            .all(|summary| summary.builtin && !summary.customized_builtin));
        assert_eq!(
            summaries.iter().filter(|summary| summary.selected).count(),
            1
        );
        assert!(summaries[0].selected);
        assert!(is_builtin_workflow(&summaries[0].id));
    }
}
