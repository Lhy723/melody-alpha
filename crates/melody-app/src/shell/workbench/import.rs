//! 外部 Agent 会话历史导入：扫描、筛选、去重与落库映射。
//!
//! 扫描与解析由 `agents-acp` 的 `history` 模块完成（只读）；这里负责把扫描结果
//! 映射成工作台会话 / 消息、按 `external_path` 去重，以及面板状态与后台扫描。
//! 面板只读扫描结果，导入时把选中的会话写进当前工作区并打开。

use std::collections::{HashMap, HashSet};
use std::path::Path;

use agents_acp::{
    available_import_agents, scan_transcripts, AgentRegistry, ImportOptions, ImportScan,
    ImportedTranscript, TranscriptMessage, TranscriptRole,
};
use agents_db::{Message, MessageRole, Session};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_engine::ToolCallView;

use super::view::{probe, probe_dynamic, RightDrawer, WorkbenchView};
use crate::theme_bridge::{CAPTION_FONT_SIZE, SMALL_FONT_SIZE, WEIGHT_MEDIUM, WEIGHT_SEMIBOLD};
use crate::ui::{RADIUS_MD, RADIUS_SM};

/// Kettu 导入行字号（`--text-row`）。
const IMPORT_ROW_FONT_SIZE: f32 = 13.0;
/// Kettu 导入行高（`--text-row--line-height`）。
const IMPORT_ROW_LINE_HEIGHT: f32 = 20.0;
/// Kettu 提示行高（`--text-hint--line-height`）。
const HINT_LINE_HEIGHT: f32 = 18.0;
/// Kettu 小号行高（`--text-small--line-height`）。
const SMALL_LINE_HEIGHT: f32 = 16.0;
/// Kettu 说明行高（`--text-caption--line-height`）。
const CAPTION_LINE_HEIGHT: f32 = 16.0;

/// 右侧导入面板宽度。
const IMPORT_PANEL_WIDTH: f32 = 420.0;
/// 单次扫描最多处理多少个候选文件（与 `agents-acp` 默认值一致）。
const MAX_FILES: usize = 200;
/// 单条会话最多保留多少条消息（与 `agents-acp` 默认值一致）。
const MAX_MESSAGES: usize = 2_000;
/// 单次批量导入最多处理多少个会话；超出的会话仍保持勾选，留给下一次操作。
pub(crate) const BATCH_IMPORT_LIMIT: usize = 20;
/// 预览里最多展示多少条消息。
pub(crate) const PREVIEW_MESSAGE_LIMIT: usize = 20;
/// 预览里单条消息最多保留多少个字符。
pub(crate) const PREVIEW_TEXT_LIMIT: usize = 240;

/// 面板里的一条提示：成功 / 普通提示与错误用不同颜色。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ImportNotice {
    pub text: String,
    pub error: bool,
}

impl ImportNotice {
    fn info(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            error: false,
        }
    }

    fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            error: true,
        }
    }
}

/// 预览里的一条真实消息：角色 + 截断后的文本（不编造内容）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PreviewMessage {
    pub role: TranscriptRole,
    pub role_label: &'static str,
    /// 消息正文的截断片段；正文为空时退回真实的思考 / 工具调用摘要。
    pub text: String,
    /// 文本是否因为超出 `PREVIEW_TEXT_LIMIT` 而被截断。
    pub truncated: bool,
}

/// 一条会话的只读消息预览。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TranscriptPreview {
    /// 前 `PREVIEW_MESSAGE_LIMIT` 条消息。
    pub messages: Vec<PreviewMessage>,
    /// 会话里的消息总数。
    pub total: usize,
    /// 因超出预览上限而没有展示的消息数。
    pub omitted: usize,
}

impl TranscriptPreview {
    /// 超过预览上限时的诚实说明；没有超出返回 `None`。
    pub(crate) fn omitted_note(&self) -> Option<String> {
        (self.omitted > 0).then(|| {
            format!(
                "仅预览前 {} 条消息，共 {} 条（其余 {} 条未展示）",
                self.messages.len(),
                self.total,
                self.omitted
            )
        })
    }
}

/// 预览消息里的角色文案。
pub(crate) fn role_label(role: TranscriptRole) -> &'static str {
    match role {
        TranscriptRole::User => "用户",
        TranscriptRole::Assistant => "助手",
        TranscriptRole::System => "系统",
        TranscriptRole::Tool => "工具",
    }
}

/// 把一段真实文本压成单行片段，并按字符数截断；返回（片段，是否截断）。
pub(crate) fn preview_snippet(raw: &str, limit: usize) -> (String, bool) {
    let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = normalized.chars();
    let mut out: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        out.push('…');
        (out, true)
    } else {
        (out, false)
    }
}

/// 把一条归一化消息映射成预览行：只读取真实字段，不补造内容。
pub(crate) fn preview_message(message: &TranscriptMessage) -> PreviewMessage {
    let role = message.role;
    let role_label = role_label(role);
    if !message.content.trim().is_empty() {
        let (text, truncated) = preview_snippet(&message.content, PREVIEW_TEXT_LIMIT);
        return PreviewMessage {
            role,
            role_label,
            text,
            truncated,
        };
    }
    if !message.thinking.trim().is_empty() {
        let (snippet, truncated) = preview_snippet(&message.thinking, PREVIEW_TEXT_LIMIT);
        return PreviewMessage {
            role,
            role_label,
            text: format!("（思考）{snippet}"),
            truncated,
        };
    }
    if !message.tool_calls.is_empty() {
        let names = message
            .tool_calls
            .iter()
            .map(|call| call.name.as_str())
            .collect::<Vec<_>>()
            .join("、");
        let (snippet, truncated) = preview_snippet(&names, PREVIEW_TEXT_LIMIT);
        return PreviewMessage {
            role,
            role_label,
            text: format!("（工具调用）{snippet}"),
            truncated,
        };
    }
    PreviewMessage {
        role,
        role_label,
        text: "（空消息）".to_string(),
        truncated: false,
    }
}

/// 生成一条会话的只读消息预览：只看前 `PREVIEW_MESSAGE_LIMIT` 条并如实标注省略数。
pub(crate) fn transcript_preview_messages(all: &[TranscriptMessage]) -> TranscriptPreview {
    let total = all.len();
    let messages: Vec<PreviewMessage> = all
        .iter()
        .take(PREVIEW_MESSAGE_LIMIT)
        .map(preview_message)
        .collect();
    let omitted = total.saturating_sub(messages.len());
    TranscriptPreview {
        messages,
        total,
        omitted,
    }
}

/// 生成一条扫描结果的只读消息预览。
pub(crate) fn transcript_preview(transcript: &ImportedTranscript) -> TranscriptPreview {
    transcript_preview_messages(&transcript.messages)
}

/// 一次批量导入的计划（纯数据，便于单测）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BatchPlan {
    /// 本次要导入的路径（按扫描结果顺序，最多 `BATCH_IMPORT_LIMIT` 个）。
    pub selected: Vec<String>,
    /// 超过单次上限、仍保持勾选的数量。
    pub deferred: usize,
    /// 勾选了但已不在扫描结果里、或已导入而被忽略的数量。
    pub dropped: usize,
}

/// 按扫描列表顺序算出本次批量导入的计划：跳过已导入与失效路径，并应用单次上限。
pub(crate) fn plan_batch(
    transcripts: &[ImportedTranscript],
    picked: &HashSet<String>,
    imported: &HashSet<String>,
) -> BatchPlan {
    let mut seen: HashSet<String> = HashSet::new();
    let mut eligible: Vec<String> = Vec::new();
    for transcript in transcripts {
        let key = external_path_key(transcript);
        if !picked.contains(&key) || imported.contains(&key) || !seen.insert(key.clone()) {
            continue;
        }
        eligible.push(key);
    }
    let dropped = picked.len().saturating_sub(eligible.len());
    let deferred = eligible.len().saturating_sub(BATCH_IMPORT_LIMIT);
    eligible.truncate(BATCH_IMPORT_LIMIT);
    BatchPlan {
        selected: eligible,
        deferred,
        dropped,
    }
}

/// 一次批量导入的结果摘要：成功 / 跳过（已导入）/ 失败，以及被上限推迟的数量。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BatchImportSummary {
    pub imported: usize,
    pub skipped: usize,
    pub failed: usize,
    /// 超过单次上限、仍保持勾选的数量。
    pub deferred: usize,
    /// 第一条失败原因（有失败时展示）。
    pub first_error: Option<String>,
}

impl BatchImportSummary {
    /// 结果摘要：成功 / 跳过（已导入）/ 失败 三项计数。
    pub(crate) fn summary_text(&self) -> String {
        format!(
            "批量导入结果：成功 {} · 跳过（已导入）{} · 失败 {}",
            self.imported, self.skipped, self.failed
        )
    }

    /// 被单次上限推迟的诚实说明。
    pub(crate) fn deferred_note(&self) -> Option<String> {
        (self.deferred > 0).then(|| {
            format!(
                "单次最多导入 {} 个，另有 {} 个仍保持勾选，可再次点击导入",
                BATCH_IMPORT_LIMIT, self.deferred
            )
        })
    }

    pub(crate) fn has_failures(&self) -> bool {
        self.failed > 0
    }
}

/// 切换一条会话的勾选状态；已导入的会话不允许勾选（返回 `false` 表示未变化）。
pub(crate) fn toggle_pick(
    picked: &mut HashSet<String>,
    imported: &HashSet<String>,
    key: &str,
) -> bool {
    if imported.contains(key) {
        return false;
    }
    if picked.contains(key) {
        picked.remove(key);
    } else {
        picked.insert(key.to_string());
    }
    true
}

/// 当前可见且尚未导入的路径（保持列表顺序）。
pub(crate) fn visible_pickable_keys(
    visible: &[&ImportedTranscript],
    imported: &HashSet<String>,
) -> Vec<String> {
    visible
        .iter()
        .map(|transcript| external_path_key(transcript))
        .filter(|key| !imported.contains(key))
        .collect()
}

/// 把当前可见且未导入的会话全部勾选；返回本次新增的数量。
pub(crate) fn select_all_visible(
    picked: &mut HashSet<String>,
    visible: &[&ImportedTranscript],
    imported: &HashSet<String>,
) -> usize {
    let mut added = 0;
    for key in visible_pickable_keys(visible, imported) {
        if picked.insert(key) {
            added += 1;
        }
    }
    added
}

/// 去掉已经不在扫描结果里、或已经导入的勾选；返回移除了多少个。
pub(crate) fn prune_picks(
    picked: &mut HashSet<String>,
    transcripts: &[ImportedTranscript],
    imported: &HashSet<String>,
) -> usize {
    let listed: HashSet<String> = transcripts
        .iter()
        .map(external_path_key)
        .filter(|key| !imported.contains(key))
        .collect();
    let before = picked.len();
    picked.retain(|key| listed.contains(key));
    before.saturating_sub(picked.len())
}

/// 「导入会话」面板的状态。
#[derive(Debug, Default)]
pub(crate) struct ImportState {
    /// 是否正在后台扫描。
    pub scanning: bool,
    /// 是否至少完成过一次扫描（成功或失败）。
    pub loaded: bool,
    /// 最近一次成功扫描得到的会话，按最近活动倒序。
    pub transcripts: Vec<ImportedTranscript>,
    /// 已经导入过的外部文件路径（`sessions.external_path`）。
    pub imported_paths: HashSet<String>,
    /// Agent id → 展示名（来自内置预设）。
    pub agent_names: HashMap<String, String>,
    /// 当前 Agent 筛选；`None` 表示全部。
    pub agent_filter: Option<String>,
    /// 是否隐藏已导入的会话（仅影响列表展示）。
    pub hide_imported: bool,
    /// 当前聚焦（用于预览）的会话（按 `external_path` 标识）。
    pub selected: Option<String>,
    /// 多选批次：勾选待导入的会话路径。
    pub picked: HashSet<String>,
    /// 预览切换代次：只在目标真正变化时自增，驱动有限时长入场动画。
    pub selection_seq: u64,
    /// 最近一次批量导入的结果摘要。
    pub batch_result: Option<BatchImportSummary>,
    /// 扫描失败原因（整次扫描失败）。
    pub error: Option<String>,
    /// 导入结果提示（成功或失败）。
    pub notice: Option<ImportNotice>,
    /// 被跳过的文件数（解析失败 / 空会话 / 超过上限）。
    pub skipped_files: usize,
    /// 扫描过程中的人话说明（每个跳过 / 截断动作一条）。
    pub scan_errors: Vec<String>,
    /// 扫描代次：只接受最新一次扫描的结果。
    pub scan_seq: u64,
    /// 是否正在写入导入结果。
    pub importing: bool,
}

impl ImportState {
    /// 当前筛选下可见的会话（Agent 筛选 + 可选的「隐藏已导入」）。
    pub(crate) fn visible(&self) -> Vec<&ImportedTranscript> {
        filter_transcripts(&self.transcripts, self.agent_filter.as_deref())
            .into_iter()
            .filter(|transcript| !self.hide_imported || !self.is_imported(transcript))
            .collect()
    }

    /// 当前聚焦（预览）的会话。
    pub(crate) fn selected_transcript(&self) -> Option<&ImportedTranscript> {
        let selected = self.selected.as_deref()?;
        self.transcripts
            .iter()
            .find(|transcript| external_path_key(transcript) == selected)
    }

    /// 这条扫描结果是否已经导入过（按真实 `external_path` 判断）。
    pub(crate) fn is_imported(&self, transcript: &ImportedTranscript) -> bool {
        self.imported_paths.contains(&external_path_key(transcript))
    }

    /// 当前仍然有效的勾选数量：已导入或已不在扫描结果里的路径不计入。
    pub(crate) fn picked_count(&self) -> usize {
        let plan = plan_batch(&self.transcripts, &self.picked, &self.imported_paths);
        plan.selected.len() + plan.deferred
    }

    /// 当前筛选下可见且尚未导入的会话数（「全选可见」的覆盖范围）。
    pub(crate) fn visible_pickable_count(&self) -> usize {
        self.visible()
            .into_iter()
            .filter(|transcript| !self.is_imported(transcript))
            .count()
    }

    /// 把当前筛选下可见、未导入的会话全部勾选；返回本次新增数量。
    pub(crate) fn select_all_visible(&mut self) -> usize {
        let visible: Vec<&ImportedTranscript> =
            filter_transcripts(&self.transcripts, self.agent_filter.as_deref())
                .into_iter()
                .filter(|transcript| {
                    !self.hide_imported
                        || !self.imported_paths.contains(&external_path_key(transcript))
                })
                .collect();
        select_all_visible(&mut self.picked, &visible, &self.imported_paths)
    }

    /// Agent 的展示名；没有预设时退回原始 id。
    pub(crate) fn agent_name(&self, agent_id: &str) -> String {
        self.agent_names
            .get(agent_id)
            .cloned()
            .unwrap_or_else(|| agent_id.to_string())
    }
}

/// 外部历史文件路径（导入去重键，与 `sessions.external_path` 一致）。
pub(crate) fn external_path_key(transcript: &ImportedTranscript) -> String {
    transcript.source_path.to_string_lossy().into_owned()
}

/// 按 Agent 筛选扫描结果；`None` 返回全部。
pub(crate) fn filter_transcripts<'a>(
    transcripts: &'a [ImportedTranscript],
    agent_filter: Option<&str>,
) -> Vec<&'a ImportedTranscript> {
    transcripts
        .iter()
        .filter(|transcript| agent_filter.is_none_or(|agent| transcript.agent_id == agent))
        .collect()
}

/// 一个 Agent 筛选芯片：Agent id、展示名与该 Agent 的会话数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentChip {
    pub agent_id: String,
    pub label: String,
    pub count: usize,
}

/// 按会话数倒序、同数按展示名排序生成 Agent 筛选芯片。
pub(crate) fn agent_chips(
    transcripts: &[ImportedTranscript],
    agent_names: &HashMap<String, String>,
) -> Vec<AgentChip> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for transcript in transcripts {
        *counts.entry(transcript.agent_id.as_str()).or_insert(0) += 1;
    }
    let mut chips: Vec<AgentChip> = counts
        .into_iter()
        .map(|(agent_id, count)| AgentChip {
            agent_id: agent_id.to_string(),
            label: agent_names
                .get(agent_id)
                .cloned()
                .unwrap_or_else(|| agent_id.to_string()),
            count,
        })
        .collect();
    chips.sort_by(|left, right| {
        right
            .count
            .cmp(&left.count)
            .then_with(|| left.label.cmp(&right.label))
    });
    chips
}

/// 内置预设的 Agent 展示名（只覆盖有本地历史解析器的 Agent）。
pub(crate) fn agent_display_names() -> HashMap<String, String> {
    let registry = AgentRegistry::builtin();
    available_import_agents()
        .into_iter()
        .map(|id| {
            let name = registry
                .resolve(&id)
                .map(|preset| preset.name.clone())
                .unwrap_or_else(|| id.clone());
            (id, name)
        })
        .collect()
}

/// 导入后的会话标题：扫描器已兜底，这里再防一次空标题。
pub(crate) fn import_title(title: &str, source: &Path) -> String {
    let trimmed = title.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    source
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .filter(|stem| !stem.trim().is_empty())
        .unwrap_or_else(|| "未命名会话".to_string())
}

/// 把归一化消息角色映射成数据库角色。
fn message_role(role: TranscriptRole) -> MessageRole {
    match role {
        TranscriptRole::User => MessageRole::User,
        TranscriptRole::Assistant => MessageRole::Assistant,
        TranscriptRole::System => MessageRole::System,
        TranscriptRole::Tool => MessageRole::Tool,
    }
}

/// 工具入参 / 输出的展示文本：字符串原样，其余用紧凑 JSON。
fn json_preview(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// 把一条归一化消息映射成工作台消息（含思考与工具调用卡片）。
pub(crate) fn message_from_transcript(
    session_id: &str,
    message: &TranscriptMessage,
    fallback_time: i64,
) -> Message {
    let mut out = Message::new(
        session_id,
        message_role(message.role),
        message.content.clone(),
    );
    if !message.thinking.trim().is_empty() {
        out.thinking_md = Some(message.thinking.clone());
    }
    if !message.tool_calls.is_empty() {
        let tools: Vec<ToolCallView> = message
            .tool_calls
            .iter()
            .map(|call| ToolCallView {
                id: call.call_id.clone().unwrap_or_else(agents_db::new_id),
                tool_name: Some(call.name.clone()),
                plugin_name: None,
                title: call.name.clone(),
                kind: "other".to_string(),
                status: call
                    .status
                    .as_deref()
                    .map(|status| {
                        agents_acp::ToolCallStatus::parse(status)
                            .as_str()
                            .to_string()
                    })
                    .unwrap_or_else(|| "completed".to_string()),
                content: String::new(),
                input: call.input.as_ref().map(json_preview),
                output: call.output.as_ref().map(json_preview),
                diffs: Vec::new(),
                locations: Vec::new(),
                duration_ms: None,
            })
            .collect();
        if let Ok(json) = serde_json::to_string(&tools) {
            out.tool_calls_json = Some(json);
        }
    }
    out.created_at = message.created_at.unwrap_or(fallback_time);
    out
}

/// 把一条扫描结果映射成工作台会话与消息。
///
/// 会话写入 `agent_id`、`title`、`external_path`；消息按原顺序映射，时间缺失时
/// 退回会话的 `updated_at`（再缺就取当前时间），保证同批消息按插入顺序排列。
pub(crate) fn build_import(
    workspace_id: &str,
    transcript: &ImportedTranscript,
) -> (Session, Vec<Message>) {
    let external_path = external_path_key(transcript);
    let mut session = Session::new(
        workspace_id,
        transcript.agent_id.clone(),
        import_title(&transcript.title, &transcript.source_path),
    );
    session.external_path = Some(external_path);
    let fallback_time = transcript.updated_at.unwrap_or_else(agents_db::now_ms);
    let messages: Vec<Message> = transcript
        .messages
        .iter()
        .map(|message| message_from_transcript(&session.id, message, fallback_time))
        .collect();
    let created_at = messages
        .first()
        .map(|message| message.created_at)
        .unwrap_or(fallback_time);
    let updated_at = transcript
        .updated_at
        .or_else(|| messages.last().map(|message| message.created_at))
        .unwrap_or(fallback_time)
        .max(created_at);
    session.created_at = created_at;
    session.updated_at = updated_at;
    (session, messages)
}

/// 相对时间 / 日期标签（用于列表里的「更新于」）。
pub(crate) fn format_updated_at(updated_at: Option<i64>, now: i64) -> String {
    let Some(ms) = updated_at else {
        return "未知时间".to_string();
    };
    let delta = now.saturating_sub(ms);
    if delta < 60_000 {
        return "刚刚".to_string();
    }
    if delta < 3_600_000 {
        return format!("{} 分钟前", delta / 60_000);
    }
    if delta < 86_400_000 {
        return format!("{} 小时前", delta / 3_600_000);
    }
    if delta < 7 * 86_400_000 {
        return format!("{} 天前", delta / 86_400_000);
    }
    agents_db::date_key(ms)
}

impl WorkbenchView {
    /// 顶栏 / 侧栏的「导入会话」入口：展开或收起右侧面板。
    pub(super) fn toggle_import_panel(&mut self, cx: &mut Context<Self>) {
        self.import_open = !self.import_open;
        if self.import_open {
            self.close_other_right_drawers(RightDrawer::Import, cx);
            self.start_import_scan(cx);
        }
        cx.notify();
    }

    /// 在后台扫描本机外部 Agent 的会话历史；已有扫描在跑时不重复启动。
    pub(super) fn start_import_scan(&mut self, cx: &mut Context<Self>) {
        if self.import_state.scanning {
            return;
        }
        self.import_state.scan_seq = self.import_state.scan_seq.wrapping_add(1);
        let seq = self.import_state.scan_seq;
        self.import_state.scanning = true;
        self.import_state.error = None;
        self.import_state.notice = None;
        self.import_state.batch_result = None;
        self.import_state.agent_names = agent_display_names();
        if let Some(store) = self.store.as_ref() {
            match store.imported_external_paths() {
                Ok(paths) => self.import_state.imported_paths = paths,
                Err(error) => {
                    tracing::warn!(%error, "读取已导入会话路径失败");
                }
            }
        }
        let Some(home) = agents_acp::transcript::home_dir() else {
            self.import_state.scanning = false;
            self.import_state.loaded = true;
            self.import_state.error = Some("找不到用户主目录，无法扫描外部会话".to_string());
            cx.notify();
            return;
        };
        let options = ImportOptions::new(home).with_limits(MAX_FILES, MAX_MESSAGES);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { scan_transcripts(&options).map_err(|error| error.to_string()) })
                .await;
            let _ = this.update(cx, |view, cx| view.finish_import_scan(seq, result, cx));
        })
        .detach();
        cx.notify();
    }

    /// 后台扫描完成：只接受最新代次的结果。
    fn finish_import_scan(
        &mut self,
        seq: u64,
        result: Result<ImportScan, String>,
        cx: &mut Context<Self>,
    ) {
        if seq != self.import_state.scan_seq {
            return;
        }
        self.import_state.scanning = false;
        self.import_state.loaded = true;
        match result {
            Ok(scan) => {
                self.import_state.transcripts = scan.transcripts;
                self.import_state.skipped_files = scan.skipped_files;
                self.import_state.scan_errors = scan.errors;
                self.import_state.error = None;
                if let Some(selected) = self.import_state.selected.as_deref() {
                    let still_listed = self
                        .import_state
                        .transcripts
                        .iter()
                        .any(|transcript| external_path_key(transcript) == selected);
                    if !still_listed {
                        self.import_state.selected = None;
                    }
                }
            }
            Err(error) => {
                self.import_state.error = Some(error);
            }
        }
        if let Some(store) = self.store.as_ref() {
            match store.imported_external_paths() {
                Ok(paths) => self.import_state.imported_paths = paths,
                Err(error) => tracing::warn!(%error, "读取已导入会话路径失败"),
            }
        }
        let imported = self.import_state.imported_paths.clone();
        prune_picks(
            &mut self.import_state.picked,
            &self.import_state.transcripts,
            &imported,
        );
        cx.notify();
    }

    /// 切换 Agent 筛选；再次点击同一个 Agent 回到「全部」。
    pub(super) fn set_import_agent_filter(
        &mut self,
        agent: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.import_state.agent_filter = match (agent, self.import_state.agent_filter.as_deref()) {
            (Some(next), Some(current)) if next == current => None,
            (next, _) => next,
        };
        cx.notify();
    }

    /// 切换是否隐藏已导入的会话。
    pub(super) fn toggle_import_hide_imported(&mut self, cx: &mut Context<Self>) {
        self.import_state.hide_imported = !self.import_state.hide_imported;
        cx.notify();
    }

    /// 点击列表里的一行：聚焦预览；未导入的行同时切换勾选，已导入的行只预览。
    pub(super) fn click_import_transcript(&mut self, path: String, cx: &mut Context<Self>) {
        if self.import_state.selected.as_deref() != Some(path.as_str()) {
            self.import_state.selected = Some(path.clone());
            self.import_state.selection_seq = self.import_state.selection_seq.wrapping_add(1);
        }
        self.import_state.notice = None;
        self.import_state.batch_result = None;
        let key = self
            .import_state
            .transcripts
            .iter()
            .find(|transcript| external_path_key(transcript) == path)
            .map(external_path_key);
        if let Some(key) = key {
            toggle_pick(
                &mut self.import_state.picked,
                &self.import_state.imported_paths,
                &key,
            );
        }
        cx.notify();
    }

    /// 关闭预览（不影响已勾选的批次）。
    pub(super) fn clear_import_preview(&mut self, cx: &mut Context<Self>) {
        self.import_state.selected = None;
        cx.notify();
    }

    /// 勾选当前筛选下可见且未导入的会话。
    pub(super) fn select_all_import_visible(&mut self, cx: &mut Context<Self>) {
        let visible_pickable = self.import_state.visible_pickable_count();
        let added = self.import_state.select_all_visible();
        self.import_state.batch_result = None;
        self.import_state.notice = if visible_pickable == 0 {
            Some(ImportNotice::error("当前筛选下没有可导入的会话"))
        } else if added == 0 {
            Some(ImportNotice::info(format!(
                "当前可见的 {visible_pickable} 个会话已全部勾选"
            )))
        } else {
            Some(ImportNotice::info(format!(
                "已勾选当前可见的 {visible_pickable} 个会话"
            )))
        };
        cx.notify();
    }

    /// 清空多选批次。
    pub(super) fn clear_import_picks(&mut self, cx: &mut Context<Self>) {
        self.import_state.picked.clear();
        self.import_state.notice = None;
        self.import_state.batch_result = None;
        cx.notify();
    }

    /// 批量导入勾选的会话到活动工作区；单次最多处理 `BATCH_IMPORT_LIMIT` 个。
    pub(super) fn import_picked_transcripts(&mut self, cx: &mut Context<Self>) {
        if self.import_state.importing {
            return;
        }
        let Some(workspace_id) = self.active_workspace.clone() else {
            self.import_state.notice =
                Some(ImportNotice::error("请先添加并选中一个工作区，再导入会话"));
            cx.notify();
            return;
        };
        let Some(store) = self.store.as_ref() else {
            self.import_state.notice = Some(ImportNotice::error("工作台存储不可用，无法导入会话"));
            cx.notify();
            return;
        };
        let plan = plan_batch(
            &self.import_state.transcripts,
            &self.import_state.picked,
            &self.import_state.imported_paths,
        );
        if plan.selected.is_empty() {
            let message = if self.import_state.picked.is_empty() {
                "请先勾选要导入的会话"
            } else {
                "勾选的会话均已导入或不在扫描结果中，请重新勾选"
            };
            self.import_state.notice = Some(ImportNotice::error(message));
            cx.notify();
            return;
        }
        let transcripts: Vec<ImportedTranscript> = plan
            .selected
            .iter()
            .filter_map(|key| {
                self.import_state
                    .transcripts
                    .iter()
                    .find(|transcript| external_path_key(transcript) == *key)
                    .cloned()
            })
            .collect();
        self.import_state.importing = true;
        self.import_state.notice = None;
        let mut summary = BatchImportSummary {
            deferred: plan.deferred,
            ..BatchImportSummary::default()
        };
        let mut first_imported: Option<Session> = None;
        for transcript in &transcripts {
            let key = external_path_key(transcript);
            match store.find_imported_session(&key) {
                Ok(Some(_)) => {
                    self.import_state.imported_paths.insert(key.clone());
                    self.import_state.picked.remove(&key);
                    summary.skipped += 1;
                    continue;
                }
                Ok(None) => {}
                Err(error) => {
                    summary.failed += 1;
                    if summary.first_error.is_none() {
                        summary.first_error = Some(format!("检查已导入会话失败：{error}"));
                    }
                    continue;
                }
            }
            match store.import_transcript_session(&workspace_id, transcript) {
                Ok(session) => {
                    self.import_state.imported_paths.insert(key.clone());
                    self.import_state.picked.remove(&key);
                    summary.imported += 1;
                    if first_imported.is_none() {
                        first_imported = Some(session);
                    }
                }
                Err(error) => {
                    summary.failed += 1;
                    if summary.first_error.is_none() {
                        summary.first_error = Some(error);
                    }
                }
            }
        }
        self.import_state.importing = false;
        self.import_state.batch_result = Some(summary.clone());
        let single_clean_import = summary.imported == 1
            && summary.skipped == 0
            && summary.failed == 0
            && summary.deferred == 0;
        if summary.imported > 0 {
            self.reload(cx);
        }
        if single_clean_import {
            if let Some(session) = first_imported {
                self.import_state.selected = None;
                self.select_session(&session.workspace_id, &session.id, cx);
            }
        }
        cx.notify();
    }

    /// 右侧「导入会话」面板：扫描状态、Agent 筛选、会话列表与导入按钮。
    pub(super) fn render_import_panel(
        &self,
        weak: &WeakEntity<Self>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let accent = theme.primary;
        let danger = theme.danger;
        let hover = theme.muted.alpha(0.25);
        let foreground = theme.foreground;
        let state = &self.import_state;
        let now = agents_db::now_ms();
        let motion_enabled = crate::motion::motion_enabled(cx);

        let close = {
            let weak = weak.clone();
            Button::new("wb-import-close")
                .ghost()
                .small()
                .tooltip("关闭导入面板")
                .icon(Icon::new(IconName::X).size_4())
                .on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |view, cx| view.toggle_import_panel(cx));
                })
        };
        let head = h_flex()
            .h(px(32.))
            .w_full()
            .flex_shrink_0()
            .gap_2()
            .items_center()
            .px(px(12.))
            .border_b_1()
            .border_color(border.alpha(0.4))
            .child(Icon::new(IconName::Import).size_4().text_color(muted))
            .child(
                div()
                    .text_size(px(IMPORT_ROW_FONT_SIZE))
                    .line_height(px(IMPORT_ROW_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                    .child("导入会话"),
            )
            .child(div().flex_1())
            .child(close);

        let mut body = v_flex()
            .id("wb-import-body")
            .flex_1()
            .min_h_0()
            .w_full()
            .child(head);

        let show_list = !state.transcripts.is_empty();
        let show_center = !show_list && (state.scanning || state.error.is_some() || state.loaded);

        if show_center {
            body = body.child(self.render_import_center(weak, cx));
        } else if show_list {
            body = body.child(self.render_import_toolbar(weak, cx));
            if let Some(error) = state.error.as_deref() {
                body = body.child(
                    div()
                        .px(px(12.))
                        .pb(px(6.))
                        .text_size(px(SMALL_FONT_SIZE))
                        .line_height(px(HINT_LINE_HEIGHT))
                        .text_color(danger)
                        .child(format!("上次扫描失败：{error}")),
                );
            }
            body = body.child(self.render_import_chips(weak, cx));
            body = body.child(self.render_import_selection(weak, cx));
            body = body.child(
                self.render_import_list(weak, now, hover, accent, muted, border, foreground, cx),
            );
            if let Some(transcript) = state.selected_transcript() {
                body = body.child(self.render_import_preview(transcript, weak, motion_enabled, cx));
            }
            if state.skipped_files > 0 {
                let note = match state.scan_errors.first() {
                    Some(first) => format!(
                        "已跳过 {} 个无法读取的文件（{}）",
                        state.skipped_files, first
                    ),
                    None => format!("已跳过 {} 个无法读取的文件", state.skipped_files),
                };
                body = body.child(
                    div()
                        .px(px(12.))
                        .pb(px(4.))
                        .text_size(px(CAPTION_FONT_SIZE))
                        .line_height(px(CAPTION_LINE_HEIGHT))
                        .text_color(muted)
                        .child(note),
                );
            }
            body = body.child(self.render_import_footer(weak, cx));
        }

        probe(
            v_flex()
                .id("wb-import-panel")
                .h_full()
                .w(px(IMPORT_PANEL_WIDTH))
                .flex_shrink_0()
                .min_w_0()
                .bg(cx.theme().background)
                .border_l_1()
                .border_color(border.alpha(0.35))
                .child(body),
            "wb-import-panel",
        )
        .into_any_element()
    }

    /// 空态 / 加载 / 扫描失败时的居中提示。
    fn render_import_center(&self, weak: &WeakEntity<Self>, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let state = &self.import_state;
        let (icon, title, description, color) = if state.scanning {
            (
                IconName::LoaderCircle,
                "正在扫描外部会话…",
                "读取本机其他 Agent 的历史记录，稍等片刻。".to_string(),
                muted,
            )
        } else if let Some(error) = state.error.as_deref() {
            (
                IconName::TriangleAlert,
                "扫描失败",
                error.to_string(),
                danger,
            )
        } else {
            (
                IconName::Inbox,
                "没有找到可导入的外部会话",
                "支持 Claude Code、Codex、Gemini 等本机 Agent 的历史记录。".to_string(),
                muted,
            )
        };
        let retry = {
            let weak = weak.clone();
            Button::new("wb-import-retry")
                .outline()
                .small()
                .label("重新扫描")
                .icon(Icon::new(IconName::RefreshCw).size_4())
                .disabled(state.scanning)
                .on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |view, cx| view.start_import_scan(cx));
                })
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .items_center()
            .justify_center()
            .gap_3()
            .px(px(24.))
            .child(Icon::new(icon).with_size(px(22.)).text_color(color))
            .child(
                div()
                    .text_size(px(IMPORT_ROW_FONT_SIZE))
                    .line_height(px(IMPORT_ROW_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                    .child(title),
            )
            .child(
                div()
                    .text_center()
                    .text_size(px(SMALL_FONT_SIZE))
                    .line_height(px(HINT_LINE_HEIGHT))
                    .text_color(muted)
                    .child(description),
            )
            .child(retry)
            .into_any_element()
    }

    /// 工具栏：说明文字 + 刷新按钮（对齐 Kettu `session-import.css:52-61` `.kettu-imp__toolbar`）。
    fn render_import_toolbar(&self, weak: &WeakEntity<Self>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let foreground = theme.foreground;
        let hover = theme.muted.alpha(0.32);
        let tray_bg = theme.muted.alpha(0.22);
        let surface = theme.background;
        let scanning = self.import_state.scanning;
        let refresh = {
            let weak = weak.clone();
            let variant = ButtonCustomVariant::new(cx)
                .color(surface)
                .foreground(muted)
                .hover(hover)
                .active(foreground.alpha(0.08));
            div()
                .rounded(px(8.))
                .border_1()
                .border_color(border.alpha(0.85))
                .overflow_hidden()
                .child(
                    Button::new("wb-import-refresh")
                        .custom(variant)
                        .small()
                        .label(if scanning { "扫描中…" } else { "刷新" })
                        .icon(Icon::new(IconName::RefreshCw).size_4())
                        .disabled(scanning)
                        .on_click(move |_, _, cx| {
                            let _ = weak.update(cx, |view, cx| view.start_import_scan(cx));
                        }),
                )
        };
        h_flex()
            .w_full()
            .flex_shrink_0()
            .gap_2()
            .items_center()
            .px(px(14.))
            .py(px(10.))
            .bg(tray_bg)
            .border_t_1()
            .border_b_1()
            .border_color(border.alpha(0.45))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(SMALL_FONT_SIZE))
                    .line_height(px(HINT_LINE_HEIGHT))
                    .text_color(muted)
                    .child("点击会话查看预览并勾选，可多选后批量导入到当前工作区。"),
            )
            .child(refresh)
            .into_any_element()
    }

    /// Agent 筛选芯片：全部 + 每个 Agent 的会话数（对齐 `session-import.css:178-221` `.kettu-imp__chip`）。
    fn render_import_chips(&self, weak: &WeakEntity<Self>, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.import_state;
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let border = theme.border;
        let surface = theme.background;
        let hover_bg = theme.muted.alpha(0.28);
        let chips = agent_chips(&state.transcripts, &state.agent_names);
        let make_chip = |id: SharedString,
                         label: String,
                         count: usize,
                         active: bool,
                         target: Option<String>,
                         weak: &WeakEntity<Self>| {
            let weak = weak.clone();
            let active_border = fg.alpha(0.24);
            let idle_border = border.alpha(0.85);
            let active_bg = fg.alpha(0.075);
            h_flex()
                .id(id)
                .h(px(26.))
                .px(px(9.))
                .gap(px(5.))
                .items_center()
                .rounded(px(RADIUS_MD))
                .border_1()
                .border_color(if active { active_border } else { idle_border })
                .bg(if active { active_bg } else { surface })
                .cursor_pointer()
                .hover(move |style| {
                    style
                        .bg(if active { active_bg } else { hover_bg })
                        .border_color(active_border)
                })
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    let target = target.clone();
                    let _ = weak.update(cx, |view, cx| view.set_import_agent_filter(target, cx));
                })
                .child(
                    div()
                        .text_size(px(SMALL_FONT_SIZE))
                        .line_height(px(SMALL_LINE_HEIGHT))
                        .font_weight(FontWeight(if active {
                            WEIGHT_MEDIUM
                        } else {
                            crate::theme_bridge::WEIGHT_NORMAL
                        }))
                        .text_color(if active { fg } else { muted })
                        .child(label),
                )
                .child(
                    div()
                        .text_size(px(SMALL_FONT_SIZE))
                        .line_height(px(SMALL_LINE_HEIGHT))
                        .text_color(if active {
                            fg.alpha(0.72)
                        } else {
                            muted.alpha(0.85)
                        })
                        .child(count.to_string()),
                )
        };
        let all_active = state.agent_filter.is_none();
        let mut row = h_flex()
            .w_full()
            .flex_shrink_0()
            .flex_wrap()
            .gap(px(6.))
            .px(px(14.))
            .pt(px(10.))
            .pb(px(8.))
            .child(make_chip(
                SharedString::from("wb-import-chip-all"),
                "全部".to_string(),
                state.transcripts.len(),
                all_active,
                None,
                weak,
            ));
        for chip in chips {
            let active = state.agent_filter.as_deref() == Some(chip.agent_id.as_str());
            row = row.child(make_chip(
                SharedString::from(format!("wb-import-chip-{}", chip.agent_id)),
                chip.label.clone(),
                chip.count,
                active,
                Some(chip.agent_id.clone()),
                weak,
            ));
        }
        row.into_any_element()
    }

    /// 多选操作栏：已选数量、隐藏已导入、全选可见与清除。
    fn render_import_selection(
        &self,
        weak: &WeakEntity<Self>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = &self.import_state;
        let muted = cx.theme().muted_foreground;
        let fg = cx.theme().foreground;
        let picked = state.picked_count();
        let hidden = state.hide_imported;
        let select_all = {
            let weak = weak.clone();
            Button::new("wb-import-select-all")
                .ghost()
                .xsmall()
                .label("全选可见")
                .disabled(state.scanning || state.visible_pickable_count() == 0)
                .on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |view, cx| view.select_all_import_visible(cx));
                })
        };
        let clear = {
            let weak = weak.clone();
            Button::new("wb-import-clear-picks")
                .ghost()
                .xsmall()
                .label("清除")
                .disabled(picked == 0)
                .on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |view, cx| view.clear_import_picks(cx));
                })
        };
        let hide_toggle = {
            let weak = weak.clone();
            Button::new("wb-import-toggle-imported")
                .ghost()
                .xsmall()
                .label(if hidden {
                    "显示已导入"
                } else {
                    "隐藏已导入"
                })
                .selected(hidden)
                .on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |view, cx| view.toggle_import_hide_imported(cx));
                })
        };
        probe_dynamic(
            h_flex()
                .id("wb-import-selection")
                .w_full()
                .flex_shrink_0()
                .gap(px(4.))
                .items_center()
                .px(px(14.))
                .pb(px(6.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(SMALL_FONT_SIZE))
                        .line_height(px(HINT_LINE_HEIGHT))
                        .font_weight(FontWeight(if picked > 0 {
                            WEIGHT_MEDIUM
                        } else {
                            crate::theme_bridge::WEIGHT_NORMAL
                        }))
                        .text_color(if picked > 0 { fg } else { muted })
                        .child(if picked > 0 {
                            format!("已选 {picked} 个")
                        } else {
                            "未勾选会话".to_string()
                        }),
                )
                .child(hide_toggle)
                .child(select_all)
                .child(clear),
            || "wb-import-selection".to_string(),
        )
        .into_any_element()
    }

    /// 预览区：聚焦会话的前 20 条真实消息（角色 + 截断文本）与省略说明。
    fn render_import_preview(
        &self,
        transcript: &ImportedTranscript,
        weak: &WeakEntity<Self>,
        motion_enabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let accent = theme.primary;
        let success = theme.success;
        let warning = theme.warning;
        let foreground = theme.foreground;
        let preview = transcript_preview(transcript);
        let key = external_path_key(transcript);
        let title = import_title(&transcript.title, &transcript.source_path);
        let imported = self.import_state.is_imported(transcript);
        let close = {
            let weak = weak.clone();
            Button::new("wb-import-preview-close")
                .ghost()
                .xsmall()
                .tooltip("关闭预览")
                .icon(Icon::new(IconName::X).size_3())
                .on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |view, cx| view.clear_import_preview(cx));
                })
        };
        let imported_pill = imported.then(|| {
            div()
                .flex_shrink_0()
                .h(px(20.))
                .flex()
                .items_center()
                .rounded(px(RADIUS_SM))
                .px(px(6.))
                .bg(success.alpha(0.14))
                .text_size(px(CAPTION_FONT_SIZE))
                .line_height(px(CAPTION_LINE_HEIGHT))
                .font_weight(FontWeight(WEIGHT_MEDIUM))
                .text_color(success)
                .child("已导入")
        });
        let header = h_flex()
            .w_full()
            .flex_shrink_0()
            .gap_2()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(SMALL_FONT_SIZE))
                    .line_height(px(HINT_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                    .text_color(foreground)
                    .child(format!("预览 · {title}")),
            )
            .when_some(imported_pill, |element, pill| element.child(pill))
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(CAPTION_FONT_SIZE))
                    .line_height(px(CAPTION_LINE_HEIGHT))
                    .text_color(muted)
                    .child(format!("{} 条消息", preview.total)),
            )
            .child(close);

        let mut lines = v_flex().w_full().gap(px(5.));
        if preview.messages.is_empty() {
            lines = lines.child(
                div()
                    .text_size(px(SMALL_FONT_SIZE))
                    .line_height(px(HINT_LINE_HEIGHT))
                    .text_color(muted)
                    .child("这条会话没有可预览的消息"),
            );
        }
        for (index, message) in preview.messages.iter().enumerate() {
            let role_color = match message.role {
                TranscriptRole::User => accent,
                TranscriptRole::Assistant => success,
                TranscriptRole::System => warning,
                TranscriptRole::Tool => muted,
            };
            let row = probe_dynamic(
                h_flex()
                    .id(SharedString::from(format!("wb-import-preview-row-{index}")))
                    .w_full()
                    .items_start()
                    .gap_2()
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(36.))
                            .flex()
                            .justify_center()
                            .rounded(px(RADIUS_SM))
                            .py(px(1.))
                            .bg(role_color.alpha(0.12))
                            .text_size(px(CAPTION_FONT_SIZE))
                            .line_height(px(CAPTION_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                            .text_color(role_color)
                            .child(message.role_label),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .line_clamp(3)
                            .text_size(px(SMALL_FONT_SIZE))
                            .line_height(px(HINT_LINE_HEIGHT))
                            .text_color(foreground)
                            .child(message.text.clone()),
                    ),
                move || format!("wb-import-preview-row-{index}"),
            );
            lines = lines.child(row);
        }
        if let Some(note) = preview.omitted_note() {
            lines = lines.child(
                div()
                    .pt(px(2.))
                    .text_size(px(CAPTION_FONT_SIZE))
                    .line_height(px(CAPTION_LINE_HEIGHT))
                    .text_color(muted)
                    .child(note),
            );
        }
        let scroll = v_flex()
            .id("wb-import-preview-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .child(lines);
        let preview_well_bg = theme.muted.alpha(0.16);
        let preview_el = probe_dynamic(
            v_flex()
                .id("wb-import-preview")
                .w_full()
                .flex_shrink_0()
                .max_h(px(220.))
                .gap(px(6.))
                .px(px(14.))
                .pt(px(9.))
                .pb(px(9.))
                .bg(preview_well_bg)
                .border_t_1()
                .border_color(border.alpha(0.45))
                .child(header)
                .child(scroll),
            || "wb-import-preview".to_string(),
        );
        if motion_enabled {
            div()
                .w_full()
                .flex_shrink_0()
                .child(preview_el)
                .with_animation(
                    crate::motion::transition_id(
                        "wb-import-preview",
                        &key,
                        self.import_state.selection_seq,
                    ),
                    Animation::new(crate::motion::DURATION_STANDARD)
                        .with_easing(crate::motion::ease_out),
                    |this, delta| this.opacity(crate::motion::enter_opacity(delta)),
                )
                .into_any_element()
        } else {
            preview_el.into_any_element()
        }
    }

    /// 会话列表：勾选标记 / Agent / 标题 / 更新时间 / 消息数 / 源路径。
    #[allow(clippy::too_many_arguments)]
    fn render_import_list(
        &self,
        weak: &WeakEntity<Self>,
        now: i64,
        hover: Hsla,
        accent: Hsla,
        muted: Hsla,
        border: Hsla,
        foreground: Hsla,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = &self.import_state;
        let visible = state.visible();
        let mut list = v_flex()
            .id("wb-import-list")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .px(px(12.))
            .pb(px(8.))
            .gap(px(4.));
        if visible.is_empty() {
            list = list.child(
                div()
                    .py(px(16.))
                    .text_center()
                    .text_size(px(SMALL_FONT_SIZE))
                    .line_height(px(HINT_LINE_HEIGHT))
                    .text_color(muted)
                    .child("当前筛选下没有会话"),
            );
        }
        for (index, transcript) in visible.iter().enumerate() {
            let key = external_path_key(transcript);
            let focused = state.selected.as_deref() == Some(key.as_str());
            let imported = state.imported_paths.contains(&key);
            let picked = !imported && state.picked.contains(&key);
            let title = import_title(&transcript.title, &transcript.source_path);
            let agent = state.agent_name(&transcript.agent_id);
            let updated = format_updated_at(transcript.updated_at, now);
            let count = transcript.messages.len();
            let row_weak = weak.clone();
            let row_key = key.clone();
            let success = cx.theme().success;
            let primary_foreground = cx.theme().primary_foreground;
            let marker = if imported {
                div()
                    .flex_shrink_0()
                    .w(px(14.))
                    .h(px(14.))
                    .rounded(px(4.))
                    .bg(success.alpha(0.16))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(IconName::Check).size_3().text_color(success))
            } else if picked {
                div()
                    .flex_shrink_0()
                    .w(px(14.))
                    .h(px(14.))
                    .rounded(px(4.))
                    .bg(accent)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(IconName::Check)
                            .size_3()
                            .text_color(primary_foreground),
                    )
            } else {
                div()
                    .flex_shrink_0()
                    .w(px(14.))
                    .h(px(14.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(border.alpha(0.85))
            };
            let agent_pill = div()
                .flex_shrink_0()
                .h(px(20.))
                .flex()
                .items_center()
                .rounded(px(RADIUS_SM))
                .px(px(6.))
                .bg(muted.alpha(0.12))
                .text_size(px(CAPTION_FONT_SIZE))
                .line_height(px(CAPTION_LINE_HEIGHT))
                .font_weight(FontWeight(WEIGHT_MEDIUM))
                .text_color(muted)
                .child(agent);
            let imported_pill = imported.then(|| {
                div()
                    .flex_shrink_0()
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .rounded(px(RADIUS_SM))
                    .px(px(6.))
                    .bg(success.alpha(0.14))
                    .text_size(px(CAPTION_FONT_SIZE))
                    .line_height(px(CAPTION_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                    .text_color(success)
                    .child("已导入")
            });
            let row = probe_dynamic(
                v_flex()
                    .id(SharedString::from(format!("wb-import-row-{index}")))
                    .w_full()
                    .flex_shrink_0()
                    .gap(px(4.))
                    .px(px(10.))
                    .py(px(9.))
                    .rounded(px(8.))
                    .border_1()
                    // 对齐 Kettu `session-import.css:352-375` `.kettu-imp__row`：
                    // 静息态无边框；`picked` 为 `--bg-hover`；`active` 为 `--bg-selected` + `--border-default`。
                    .border_color(if focused {
                        border
                    } else {
                        gpui::transparent_black()
                    })
                    .when(focused, |element| element.bg(hover.alpha(1.2)))
                    .when(!focused && picked, |element| element.bg(hover))
                    .hover(move |style| style.bg(hover))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        let key = row_key.clone();
                        let _ =
                            row_weak.update(cx, |view, cx| view.click_import_transcript(key, cx));
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .gap_2()
                            .items_center()
                            .child(marker)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(IMPORT_ROW_FONT_SIZE))
                                    .line_height(px(IMPORT_ROW_LINE_HEIGHT))
                                    .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                                    .text_color(foreground)
                                    .child(title),
                            )
                            .when_some(imported_pill, |element, pill| element.child(pill))
                            .child(agent_pill),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(SMALL_FONT_SIZE))
                            .line_height(px(SMALL_LINE_HEIGHT))
                            .text_color(muted)
                            .child(format!("{updated} · {count} 条消息")),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .truncate()
                            .text_size(px(CAPTION_FONT_SIZE))
                            .line_height(px(CAPTION_LINE_HEIGHT))
                            .text_color(muted)
                            .child(key),
                    ),
                move || format!("wb-import-row-{index}"),
            );
            list = list.child(row);
        }
        list.into_any_element()
    }

    /// 底部：目标工作区、批量导入按钮、结果摘要与提示。
    fn render_import_footer(&self, weak: &WeakEntity<Self>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let danger = theme.danger;
        let success = theme.success;
        let state = &self.import_state;
        let workspace = self
            .active_workspace
            .as_ref()
            .and_then(|id| self.nodes.iter().find(|node| &node.workspace.id == id))
            .map(|node| node.workspace.name.clone());
        let target = match workspace {
            Some(name) => format!("导入到：{name}"),
            None => "未选择工作区".to_string(),
        };
        let picked = state.picked_count();
        let to_import = picked.min(BATCH_IMPORT_LIMIT);
        let button_label = if state.importing {
            "导入中…".to_string()
        } else if picked == 0 {
            "导入会话".to_string()
        } else {
            format!("导入 {to_import} 个")
        };
        let import = {
            let weak = weak.clone();
            probe(
                Button::new("wb-import-confirm")
                    .primary()
                    .small()
                    .label(button_label)
                    .icon(Icon::new(IconName::Download).size_4())
                    .disabled(state.importing || picked == 0)
                    .on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |view, cx| view.import_picked_transcripts(cx));
                    }),
                "wb-import-confirm",
            )
        };
        let mut footer = v_flex()
            .w_full()
            .flex_shrink_0()
            .gap(px(6.))
            .px(px(14.))
            .py(px(10.))
            .bg(theme.muted.alpha(0.22))
            .border_t_1()
            .border_color(border.alpha(0.45));
        if picked > BATCH_IMPORT_LIMIT {
            footer = footer.child(
                div()
                    .text_size(px(CAPTION_FONT_SIZE))
                    .line_height(px(CAPTION_LINE_HEIGHT))
                    .text_color(muted)
                    .child(format!(
                        "已选 {picked} 个，单次最多导入 {BATCH_IMPORT_LIMIT} 个，超出部分仍保持勾选"
                    )),
            );
        }
        if let Some(summary) = state.batch_result.as_ref() {
            footer = footer.child(
                div()
                    .text_size(px(SMALL_FONT_SIZE))
                    .line_height(px(HINT_LINE_HEIGHT))
                    .text_color(if summary.has_failures() {
                        danger
                    } else {
                        success
                    })
                    .child(summary.summary_text()),
            );
            if let Some(note) = summary.deferred_note() {
                footer = footer.child(
                    div()
                        .text_size(px(CAPTION_FONT_SIZE))
                        .line_height(px(CAPTION_LINE_HEIGHT))
                        .text_color(muted)
                        .child(note),
                );
            }
            if let Some(error) = summary.first_error.as_deref() {
                footer = footer.child(
                    div()
                        .text_size(px(CAPTION_FONT_SIZE))
                        .line_height(px(CAPTION_LINE_HEIGHT))
                        .text_color(danger)
                        .child(format!("首个失败原因：{error}")),
                );
            }
        }
        if let Some(notice) = state.notice.as_ref() {
            footer = footer.child(
                div()
                    .text_size(px(SMALL_FONT_SIZE))
                    .line_height(px(HINT_LINE_HEIGHT))
                    .text_color(if notice.error { danger } else { success })
                    .child(notice.text.clone()),
            );
        }
        footer
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(SMALL_FONT_SIZE))
                            .line_height(px(HINT_LINE_HEIGHT))
                            .text_color(muted)
                            .child(target),
                    )
                    .child(import),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        agent_chips, build_import, external_path_key, filter_transcripts, format_updated_at,
        plan_batch, preview_message, preview_snippet, prune_picks, role_label, select_all_visible,
        toggle_pick, transcript_preview_messages, visible_pickable_keys, BatchImportSummary,
        ImportState, BATCH_IMPORT_LIMIT, PREVIEW_MESSAGE_LIMIT, PREVIEW_TEXT_LIMIT,
    };
    use agents_acp::{ImportedTranscript, TranscriptMessage, TranscriptRole, TranscriptToolCall};
    use agents_db::MessageRole;
    use melody_engine::ToolCallView;
    use std::collections::{HashMap, HashSet};
    use std::path::PathBuf;

    fn transcript(
        agent: &str,
        path: &str,
        title: &str,
        updated_at: Option<i64>,
    ) -> ImportedTranscript {
        ImportedTranscript {
            agent_id: agent.to_string(),
            source_path: PathBuf::from(path),
            title: title.to_string(),
            updated_at,
            messages: vec![TranscriptMessage::text(TranscriptRole::User, "你好")],
            native_session_id: None,
        }
    }

    #[test]
    fn filter_transcripts_by_agent_and_all() {
        let list = vec![
            transcript("claude-code", "/tmp/a.jsonl", "A", Some(1)),
            transcript("codex", "/tmp/b.jsonl", "B", Some(2)),
            transcript("claude-code", "/tmp/c.jsonl", "C", Some(3)),
        ];
        assert_eq!(filter_transcripts(&list, None).len(), 3);
        let only_codex = filter_transcripts(&list, Some("codex"));
        assert_eq!(only_codex.len(), 1);
        assert_eq!(only_codex[0].title, "B");
        assert!(filter_transcripts(&list, Some("gemini")).is_empty());
    }

    #[test]
    fn agent_chips_sort_by_count_then_label() {
        let list = vec![
            transcript("codex", "/tmp/a.jsonl", "A", None),
            transcript("claude-code", "/tmp/b.jsonl", "B", None),
            transcript("codex", "/tmp/c.jsonl", "C", None),
        ];
        let mut names = HashMap::new();
        names.insert("codex".to_string(), "Codex CLI".to_string());
        names.insert("claude-code".to_string(), "Claude Code".to_string());
        let chips = agent_chips(&list, &names);
        assert_eq!(chips.len(), 2);
        assert_eq!(chips[0].agent_id, "codex");
        assert_eq!(chips[0].label, "Codex CLI");
        assert_eq!(chips[0].count, 2);
        assert_eq!(chips[1].agent_id, "claude-code");
        assert_eq!(chips[1].count, 1);
    }

    #[test]
    fn build_import_maps_session_and_messages() {
        let mut source = transcript(
            "claude-code",
            "/tmp/session.jsonl",
            "  修登录崩溃  ",
            Some(1_000),
        );
        source.messages = vec![
            TranscriptMessage {
                role: TranscriptRole::User,
                content: "先看登录流程".to_string(),
                thinking: String::new(),
                tool_calls: Vec::new(),
                created_at: Some(100),
            },
            TranscriptMessage {
                role: TranscriptRole::Assistant,
                content: "登录走 OAuth".to_string(),
                thinking: "先读 auth.rs".to_string(),
                tool_calls: vec![TranscriptToolCall {
                    call_id: Some("call-1".to_string()),
                    name: "Read".to_string(),
                    input: Some(serde_json::json!({"path": "auth.rs"})),
                    output: Some(serde_json::json!("ok")),
                    status: Some("completed".to_string()),
                }],
                created_at: Some(200),
            },
        ];
        let (session, messages) = build_import("ws-1", &source);
        assert_eq!(session.workspace_id, "ws-1");
        assert_eq!(session.agent_id, "claude-code");
        assert_eq!(session.title, "修登录崩溃");
        assert_eq!(session.external_path.as_deref(), Some("/tmp/session.jsonl"));
        assert_eq!(session.created_at, 100);
        assert_eq!(session.updated_at, 1_000);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].role, MessageRole::User);
        assert_eq!(messages[0].content_md, "先看登录流程");
        assert_eq!(messages[0].created_at, 100);
        assert_eq!(messages[1].role, MessageRole::Assistant);
        assert_eq!(messages[1].thinking_md.as_deref(), Some("先读 auth.rs"));
        let tools: Vec<ToolCallView> =
            serde_json::from_str(messages[1].tool_calls_json.as_deref().unwrap_or_default())
                .unwrap_or_default();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].id, "call-1");
        assert_eq!(tools[0].title, "Read");
        assert_eq!(tools[0].status, "completed");
        assert_eq!(tools[0].input.as_deref(), Some("{\"path\":\"auth.rs\"}"));
        assert_eq!(tools[0].output.as_deref(), Some("ok"));
    }

    #[test]
    fn build_import_falls_back_for_empty_title_and_missing_times() {
        let mut source = transcript("codex", "/tmp/rollout-1.jsonl", "", None);
        source.messages = vec![TranscriptMessage {
            role: TranscriptRole::Tool,
            content: "工具输出".to_string(),
            thinking: String::new(),
            tool_calls: Vec::new(),
            created_at: None,
        }];
        let (session, messages) = build_import("ws-1", &source);
        assert_eq!(session.title, "rollout-1");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].role, MessageRole::Tool);
        assert_eq!(messages[0].created_at, session.updated_at);
        assert!(session.created_at <= session.updated_at);
    }

    #[test]
    fn format_updated_at_is_relative_then_date() {
        let now = 10 * 86_400_000;
        assert_eq!(format_updated_at(None, now), "未知时间");
        assert_eq!(format_updated_at(Some(now - 10_000), now), "刚刚");
        assert_eq!(format_updated_at(Some(now - 5 * 60_000), now), "5 分钟前");
        assert_eq!(
            format_updated_at(Some(now - 3 * 3_600_000), now),
            "3 小时前"
        );
        assert_eq!(format_updated_at(Some(now - 2 * 86_400_000), now), "2 天前");
        assert_eq!(format_updated_at(Some(0), now), agents_db::date_key(0));
    }

    #[test]
    fn import_state_visible_and_selected_respect_filter() {
        let mut state = ImportState {
            transcripts: vec![
                transcript("claude-code", "/tmp/a.jsonl", "A", Some(1)),
                transcript("codex", "/tmp/b.jsonl", "B", Some(2)),
            ],
            selected: Some("/tmp/b.jsonl".to_string()),
            ..ImportState::default()
        };
        assert_eq!(state.visible().len(), 2);
        assert_eq!(
            state.selected_transcript().map(|t| t.title.as_str()),
            Some("B")
        );
        state.agent_filter = Some("claude-code".to_string());
        assert_eq!(state.visible().len(), 1);
        assert_eq!(state.visible()[0].title, "A");
        state.selected = Some("/tmp/missing.jsonl".to_string());
        assert!(state.selected_transcript().is_none());
    }

    fn numbered_messages(count: usize) -> Vec<TranscriptMessage> {
        (0..count)
            .map(|index| {
                let role = if index % 2 == 0 {
                    TranscriptRole::User
                } else {
                    TranscriptRole::Assistant
                };
                TranscriptMessage::text(role, format!("消息 {index}"))
            })
            .collect()
    }

    #[test]
    fn preview_limits_to_first_messages_and_reports_omitted() {
        let preview = transcript_preview_messages(&numbered_messages(25));
        assert_eq!(preview.total, 25);
        assert_eq!(preview.messages.len(), PREVIEW_MESSAGE_LIMIT);
        assert_eq!(preview.omitted, 5);
        assert_eq!(preview.messages[0].text, "消息 0");
        assert_eq!(preview.messages[19].text, "消息 19");
        let note = preview.omitted_note().unwrap_or_default();
        assert!(!note.is_empty(), "超出预览上限应有说明");
        assert!(note.contains(&PREVIEW_MESSAGE_LIMIT.to_string()));
        assert!(note.contains("25"));
        assert!(note.contains('5'));

        let short = transcript_preview_messages(&numbered_messages(3));
        assert_eq!(short.messages.len(), 3);
        assert_eq!(short.omitted, 0);
        assert!(short.omitted_note().is_none());

        let empty = transcript_preview_messages(&[]);
        assert!(empty.messages.is_empty());
        assert!(empty.omitted_note().is_none());
    }

    #[test]
    fn preview_snippet_truncates_on_char_boundaries() {
        let long = "登".repeat(PREVIEW_TEXT_LIMIT + 20);
        let (snippet, truncated) = preview_snippet(&long, PREVIEW_TEXT_LIMIT);
        assert!(truncated);
        assert_eq!(snippet.chars().count(), PREVIEW_TEXT_LIMIT + 1);
        assert!(snippet.ends_with('…'));

        let (exact, truncated) =
            preview_snippet(&"a".repeat(PREVIEW_TEXT_LIMIT), PREVIEW_TEXT_LIMIT);
        assert!(!truncated);
        assert_eq!(exact.chars().count(), PREVIEW_TEXT_LIMIT);

        let (collapsed, truncated) = preview_snippet(" 第一行\n\n第二行  ", PREVIEW_TEXT_LIMIT);
        assert!(!truncated);
        assert_eq!(collapsed, "第一行 第二行");
    }

    #[test]
    fn preview_message_maps_roles_and_falls_back_honestly() {
        assert_eq!(role_label(TranscriptRole::User), "用户");
        assert_eq!(role_label(TranscriptRole::Assistant), "助手");
        assert_eq!(role_label(TranscriptRole::System), "系统");
        assert_eq!(role_label(TranscriptRole::Tool), "工具");

        let user = preview_message(&TranscriptMessage::text(TranscriptRole::User, "你好"));
        assert_eq!(user.role, TranscriptRole::User);
        assert_eq!(user.role_label, "用户");
        assert_eq!(user.text, "你好");
        assert!(!user.truncated);

        let long = preview_message(&TranscriptMessage::text(
            TranscriptRole::Assistant,
            "长".repeat(PREVIEW_TEXT_LIMIT + 1),
        ));
        assert!(long.truncated);
        assert!(long.text.ends_with('…'));

        let thinking = preview_message(&TranscriptMessage {
            role: TranscriptRole::Assistant,
            thinking: "先读代码".to_string(),
            ..TranscriptMessage::default()
        });
        assert_eq!(thinking.text, "（思考）先读代码");
        assert_eq!(thinking.role_label, "助手");

        let tool = preview_message(&TranscriptMessage {
            role: TranscriptRole::Tool,
            tool_calls: vec![TranscriptToolCall {
                call_id: None,
                name: "Read".to_string(),
                input: None,
                output: None,
                status: None,
            }],
            ..TranscriptMessage::default()
        });
        assert_eq!(tool.text, "（工具调用）Read");

        let empty = preview_message(&TranscriptMessage::default());
        assert_eq!(empty.text, "（空消息）");
        assert!(!empty.truncated);
    }

    #[test]
    fn selection_model_skips_imported_and_selects_visible() {
        let list = [
            transcript("claude-code", "/tmp/a.jsonl", "A", Some(1)),
            transcript("codex", "/tmp/b.jsonl", "B", Some(2)),
            transcript("claude-code", "/tmp/c.jsonl", "C", Some(3)),
        ];
        let mut imported = HashSet::new();
        imported.insert("/tmp/b.jsonl".to_string());

        let mut picked = HashSet::new();
        assert!(toggle_pick(&mut picked, &imported, "/tmp/a.jsonl"));
        assert!(picked.contains("/tmp/a.jsonl"));
        assert!(toggle_pick(&mut picked, &imported, "/tmp/a.jsonl"));
        assert!(picked.is_empty());
        assert!(!toggle_pick(&mut picked, &imported, "/tmp/b.jsonl"));
        assert!(!picked.contains("/tmp/b.jsonl"));

        let visible: Vec<&ImportedTranscript> = list.iter().collect();
        assert_eq!(
            visible_pickable_keys(&visible, &imported),
            vec!["/tmp/a.jsonl".to_string(), "/tmp/c.jsonl".to_string()]
        );
        let added = select_all_visible(&mut picked, &visible, &imported);
        assert_eq!(added, 2);
        assert_eq!(picked.len(), 2);
        assert_eq!(select_all_visible(&mut picked, &visible, &imported), 0);

        let removed = prune_picks(&mut picked, &list[..2], &imported);
        assert_eq!(removed, 1);
        assert!(picked.contains("/tmp/a.jsonl"));
        assert!(!picked.contains("/tmp/c.jsonl"));
    }

    #[test]
    fn plan_batch_applies_limit_in_scan_order() {
        let list: Vec<ImportedTranscript> = (0..25)
            .map(|index| {
                transcript(
                    "codex",
                    &format!("/tmp/{index:02}.jsonl"),
                    &format!("会话 {index}"),
                    None,
                )
            })
            .collect();
        let picked: HashSet<String> = list.iter().map(external_path_key).collect();
        let plan = plan_batch(&list, &picked, &HashSet::new());
        assert_eq!(plan.selected.len(), BATCH_IMPORT_LIMIT);
        assert_eq!(plan.selected[0], "/tmp/00.jsonl");
        assert_eq!(
            plan.selected[BATCH_IMPORT_LIMIT - 1],
            format!("/tmp/{:02}.jsonl", BATCH_IMPORT_LIMIT - 1)
        );
        assert_eq!(plan.deferred, 5);
        assert_eq!(plan.dropped, 0);

        let mut imported = HashSet::new();
        imported.insert("/tmp/00.jsonl".to_string());
        let mut picks = HashSet::new();
        picks.insert("/tmp/00.jsonl".to_string());
        picks.insert("/tmp/01.jsonl".to_string());
        picks.insert("/tmp/missing.jsonl".to_string());
        let plan = plan_batch(&list, &picks, &imported);
        assert_eq!(plan.selected, vec!["/tmp/01.jsonl".to_string()]);
        assert_eq!(plan.dropped, 2);
        assert_eq!(plan.deferred, 0);
    }

    #[test]
    fn batch_summary_reports_counts_and_limit_note() {
        let summary = BatchImportSummary {
            imported: 3,
            skipped: 1,
            failed: 2,
            deferred: 4,
            first_error: Some("写入导入消息失败：disk I/O".to_string()),
        };
        assert_eq!(
            summary.summary_text(),
            "批量导入结果：成功 3 · 跳过（已导入）1 · 失败 2"
        );
        assert!(summary.has_failures());
        let note = summary.deferred_note().unwrap_or_default();
        assert!(!note.is_empty(), "超出上限应有说明");
        assert!(note.contains(&BATCH_IMPORT_LIMIT.to_string()));
        assert!(note.contains('4'));

        let clean = BatchImportSummary::default();
        assert!(!clean.has_failures());
        assert!(clean.deferred_note().is_none());
    }

    #[test]
    fn import_state_marks_imported_and_counts_picks() {
        let mut state = ImportState {
            transcripts: vec![
                transcript("claude-code", "/tmp/a.jsonl", "A", Some(1)),
                transcript("codex", "/tmp/b.jsonl", "B", Some(2)),
            ],
            imported_paths: HashSet::from(["/tmp/b.jsonl".to_string()]),
            ..ImportState::default()
        };
        assert!(!state.is_imported(&state.transcripts[0]));
        assert!(state.is_imported(&state.transcripts[1]));
        assert_eq!(state.picked_count(), 0);

        state.picked.insert("/tmp/a.jsonl".to_string());
        state.picked.insert("/tmp/b.jsonl".to_string());
        state.picked.insert("/tmp/missing.jsonl".to_string());
        assert_eq!(state.picked_count(), 1);
        assert_eq!(state.visible_pickable_count(), 1);

        state.hide_imported = true;
        assert_eq!(state.visible().len(), 1);
        assert_eq!(external_path_key(state.visible()[0]), "/tmp/a.jsonl");
        state.hide_imported = false;
        assert_eq!(state.visible().len(), 2);

        state.picked.clear();
        let added = state.select_all_visible();
        assert_eq!(added, 1);
        assert!(state.picked.contains("/tmp/a.jsonl"));
        assert!(!state.picked.contains("/tmp/b.jsonl"));
    }
}
