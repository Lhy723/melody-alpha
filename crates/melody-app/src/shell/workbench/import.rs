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
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _,
    StyledExt as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_engine::ToolCallView;

use super::view::{probe, probe_dynamic, WorkbenchView};

/// 右侧导入面板宽度。
const IMPORT_PANEL_WIDTH: f32 = 420.0;
/// 单次扫描最多处理多少个候选文件（与 `agents-acp` 默认值一致）。
const MAX_FILES: usize = 200;
/// 单条会话最多保留多少条消息（与 `agents-acp` 默认值一致）。
const MAX_MESSAGES: usize = 2_000;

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
    /// 当前选中的会话（按 `external_path` 标识）。
    pub selected: Option<String>,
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
    /// 当前筛选下可见的会话。
    pub(crate) fn visible(&self) -> Vec<&ImportedTranscript> {
        filter_transcripts(&self.transcripts, self.agent_filter.as_deref())
    }

    /// 当前选中的会话。
    pub(crate) fn selected_transcript(&self) -> Option<&ImportedTranscript> {
        let selected = self.selected.as_deref()?;
        self.transcripts
            .iter()
            .find(|transcript| external_path_key(transcript) == selected)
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

    /// 选中列表里的一行。
    pub(super) fn select_import_transcript(&mut self, path: String, cx: &mut Context<Self>) {
        self.import_state.selected = Some(path);
        self.import_state.notice = None;
        cx.notify();
    }

    /// 把当前选中的会话导入活动工作区，并打开新会话。
    pub(super) fn import_selected_transcript(&mut self, cx: &mut Context<Self>) {
        if self.import_state.importing {
            return;
        }
        let Some(selected) = self.import_state.selected.clone() else {
            self.import_state.notice = Some(ImportNotice::error("请先选择一个要导入的会话"));
            cx.notify();
            return;
        };
        let Some(transcript) = self
            .import_state
            .transcripts
            .iter()
            .find(|transcript| external_path_key(transcript) == selected)
            .cloned()
        else {
            self.import_state.notice = Some(ImportNotice::error(
                "选中的会话已不在扫描结果中，请刷新后重试",
            ));
            cx.notify();
            return;
        };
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
        match store.find_imported_session(&selected) {
            Ok(Some(existing)) => {
                self.import_state.imported_paths.insert(selected);
                self.import_state.notice = Some(ImportNotice::error(format!(
                    "该会话已导入（{}）",
                    existing.title
                )));
                cx.notify();
                return;
            }
            Ok(None) => {}
            Err(error) => {
                self.import_state.notice =
                    Some(ImportNotice::error(format!("检查已导入会话失败：{error}")));
                cx.notify();
                return;
            }
        }
        self.import_state.importing = true;
        let result = store.import_transcript_session(&workspace_id, &transcript);
        self.import_state.importing = false;
        match result {
            Ok(session) => {
                self.import_state.imported_paths.insert(selected);
                self.import_state.selected = None;
                self.import_state.notice =
                    Some(ImportNotice::info(format!("已导入「{}」", session.title)));
                self.reload(cx);
                self.select_session(&session.workspace_id, &session.id, cx);
                cx.notify();
            }
            Err(error) => {
                self.import_state.notice = Some(ImportNotice::error(error));
                cx.notify();
            }
        }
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
        let accent = theme.accent;
        let danger = theme.danger;
        let hover = theme.muted.alpha(0.25);
        let foreground = theme.foreground;
        let state = &self.import_state;
        let now = agents_db::now_ms();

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
            .child(div().text_sm().font_semibold().child("导入会话"))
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
                        .text_size(px(11.))
                        .text_color(danger)
                        .child(format!("上次扫描失败：{error}")),
                );
            }
            body = body.child(self.render_import_chips(weak, cx));
            body = body.child(
                self.render_import_list(weak, now, hover, accent, muted, border, foreground, cx),
            );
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
                        .text_size(px(10.))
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
            .child(div().text_size(px(13.)).font_semibold().child(title))
            .child(
                div()
                    .text_center()
                    .text_size(px(11.))
                    .text_color(muted)
                    .child(description),
            )
            .child(retry)
            .into_any_element()
    }

    /// 工具栏：说明文字 + 刷新按钮。
    fn render_import_toolbar(&self, weak: &WeakEntity<Self>, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let scanning = self.import_state.scanning;
        let refresh = {
            let weak = weak.clone();
            Button::new("wb-import-refresh")
                .ghost()
                .small()
                .label(if scanning { "扫描中…" } else { "刷新" })
                .icon(Icon::new(IconName::RefreshCw).size_4())
                .disabled(scanning)
                .on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |view, cx| view.start_import_scan(cx));
                })
        };
        h_flex()
            .w_full()
            .flex_shrink_0()
            .gap_2()
            .items_center()
            .px(px(12.))
            .pt(px(8.))
            .pb(px(6.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(11.))
                    .text_color(muted)
                    .child("选择一条外部会话，导入到当前工作区。"),
            )
            .child(refresh)
            .into_any_element()
    }

    /// Agent 筛选芯片：全部 + 每个 Agent 的会话数。
    fn render_import_chips(&self, weak: &WeakEntity<Self>, _cx: &mut Context<Self>) -> AnyElement {
        let state = &self.import_state;
        let chips = agent_chips(&state.transcripts, &state.agent_names);
        let all_active = state.agent_filter.is_none();
        let all = {
            let weak = weak.clone();
            Button::new("wb-import-chip-all")
                .ghost()
                .small()
                .selected(all_active)
                .label(format!("全部 {}", state.transcripts.len()))
                .on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |view, cx| view.set_import_agent_filter(None, cx));
                })
        };
        let mut row = h_flex()
            .w_full()
            .flex_shrink_0()
            .flex_wrap()
            .gap(px(4.))
            .px(px(12.))
            .pb(px(8.))
            .child(all);
        for chip in chips {
            let active = state.agent_filter.as_deref() == Some(chip.agent_id.as_str());
            let weak = weak.clone();
            let id = chip.agent_id.clone();
            row = row.child(
                Button::new(SharedString::from(format!(
                    "wb-import-chip-{}",
                    chip.agent_id
                )))
                .ghost()
                .small()
                .selected(active)
                .label(format!("{} {}", chip.label, chip.count))
                .on_click(move |_, _, cx| {
                    let id = id.clone();
                    let _ = weak.update(cx, |view, cx| view.set_import_agent_filter(Some(id), cx));
                }),
            );
        }
        row.into_any_element()
    }

    /// 会话列表：Agent / 标题 / 更新时间 / 消息数 / 源路径。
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
                    .text_size(px(11.))
                    .text_color(muted)
                    .child("当前筛选下没有会话"),
            );
        }
        for (index, transcript) in visible.iter().enumerate() {
            let key = external_path_key(transcript);
            let selected = state.selected.as_deref() == Some(key.as_str());
            let imported = state.imported_paths.contains(&key);
            let title = import_title(&transcript.title, &transcript.source_path);
            let agent = state.agent_name(&transcript.agent_id);
            let updated = format_updated_at(transcript.updated_at, now);
            let count = transcript.messages.len();
            let row_weak = weak.clone();
            let row_key = key.clone();
            let agent_pill = div()
                .flex_shrink_0()
                .rounded(px(999.))
                .px(px(6.))
                .py(px(1.))
                .bg(muted.alpha(0.16))
                .text_size(px(10.))
                .text_color(muted)
                .child(agent);
            let imported_pill = imported.then(|| {
                div()
                    .flex_shrink_0()
                    .rounded(px(999.))
                    .px(px(6.))
                    .py(px(1.))
                    .bg(cx.theme().success.alpha(0.16))
                    .text_size(px(10.))
                    .text_color(cx.theme().success)
                    .child("已导入")
            });
            let row = probe_dynamic(
                v_flex()
                    .id(SharedString::from(format!("wb-import-row-{index}")))
                    .w_full()
                    .flex_shrink_0()
                    .gap(px(3.))
                    .p(px(8.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if selected {
                        accent.alpha(0.7)
                    } else {
                        border.alpha(0.35)
                    })
                    .when(selected, |element| element.bg(accent.alpha(0.08)))
                    .hover(move |style| style.bg(hover))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        let key = row_key.clone();
                        let _ =
                            row_weak.update(cx, |view, cx| view.select_import_transcript(key, cx));
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.))
                                    .font_semibold()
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
                            .text_size(px(10.))
                            .text_color(muted)
                            .child(format!("{updated} · {count} 条消息")),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .truncate()
                            .text_size(px(10.))
                            .text_color(muted)
                            .child(key),
                    ),
                move || format!("wb-import-row-{index}"),
            );
            list = list.child(row);
        }
        list.into_any_element()
    }

    /// 底部：导入提示、目标工作区与导入按钮。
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
        let selected = state.selected_transcript();
        let selected_imported = selected.is_some_and(|transcript| {
            state
                .imported_paths
                .contains(&external_path_key(transcript))
        });
        let button_label = if state.importing {
            "导入中…"
        } else if selected_imported {
            "已导入"
        } else {
            "导入会话"
        };
        let import = {
            let weak = weak.clone();
            probe(
                Button::new("wb-import-confirm")
                    .primary()
                    .small()
                    .label(button_label)
                    .icon(Icon::new(IconName::Download).size_4())
                    .disabled(state.importing)
                    .on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |view, cx| view.import_selected_transcript(cx));
                    }),
                "wb-import-confirm",
            )
        };
        let mut footer = v_flex()
            .w_full()
            .flex_shrink_0()
            .gap(px(6.))
            .px(px(12.))
            .py(px(8.))
            .border_t_1()
            .border_color(border.alpha(0.35));
        if let Some(notice) = state.notice.as_ref() {
            footer = footer.child(
                div()
                    .text_size(px(11.))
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
                            .text_size(px(11.))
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
    use super::{agent_chips, build_import, filter_transcripts, format_updated_at, ImportState};
    use agents_acp::{ImportedTranscript, TranscriptMessage, TranscriptRole, TranscriptToolCall};
    use agents_db::MessageRole;
    use melody_engine::ToolCallView;
    use std::collections::HashMap;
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
}
