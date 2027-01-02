//! 单个会话的对话流内存模型。
//!
//! 引擎事件在这里折叠成可直接渲染的块（用户气泡 / 助手正文 + 思考 / 工具卡片），
//! 持久化恢复时同一套块结构从 `agents-db` 的消息重建，因此「重启后看到的」和
//! 「流式过程中看到的」是同一条渲染路径。这里不碰 GPUI 布局，只保留滚动与折叠
//! 这类视图状态。

use std::collections::{HashMap, VecDeque};
use std::time::Instant;

use agents_db::{Delegation, SessionStatus};
use gpui_kit::ScrollHandle;
use melody_core::ToolExpandMode;
use melody_engine::{
    CommandView, PermissionView, PlanEntryView, RpcId, StoredMessage, ToolCallView, TurnUsage,
};

use super::view::copy_action::{CopyFeedback, CopyOutcome, CopyPhase, CopyTarget};
use super::view::question_card::{QuestionCard, QuestionDeck};
use crate::motion::{PresenceTransition, DURATION_STANDARD};

/// 离底超过这个像素距离才显示「跳到最新」按钮，避免轻微滚动就闪烁。
pub(super) const JUMP_VISIBLE_THRESHOLD: f32 = 24.0;

/// 子智能体栏提示词预览的最大字符数。
pub(super) const SUBAGENT_PROMPT_PREVIEW_CHARS: usize = 48;
/// 子智能体栏标题的最大字符数。
pub(super) const SUBAGENT_TITLE_PREVIEW_CHARS: usize = 32;
/// 子智能体栏回执文案的最大字符数。
pub(super) const SUBAGENT_MESSAGE_PREVIEW_CHARS: usize = 24;

/// 委派状态分类：由 `Delegation::status` 的真实取值映射，不猜状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SubagentState {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
    Interrupted,
}

impl SubagentState {
    /// 按真实委派状态字符串分类；未知值沿用运行中（与卡片口径一致）。
    pub fn from_status(status: &str) -> Self {
        match status {
            "queued" | "pending" => Self::Queued,
            "done" => Self::Done,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            "interrupted" => Self::Interrupted,
            _ => Self::Running,
        }
    }

    /// 界面展示的状态文案。
    pub fn label(self) -> &'static str {
        match self {
            Self::Queued => "排队中",
            Self::Running => "运行中",
            Self::Done => "已完成",
            Self::Failed => "失败",
            Self::Cancelled => "已停止",
            Self::Interrupted => "已中断",
        }
    }

    /// 是否仍在进行（排队或运行）。
    pub fn active(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }
}

/// 子智能体栏一行：一条真实委托 + 子会话标题（可选）的纯展示数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SubagentBarRow {
    /// 委托 id（点击揭示用）。
    pub delegation_id: String,
    /// 子会话 id；缺失或不存在时点击给出诚实提示。
    pub child_session_id: Option<String>,
    /// 子会话标题；没有标题时退回「委派 · Agent」。
    pub title: String,
    /// 单行提示词预览（空白折叠、超长截断）。
    pub prompt_preview: String,
    /// 真实状态分类。
    pub state: SubagentState,
    /// 最新回执（如「等待审批」），空则无。
    pub message: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl SubagentBarRow {
    /// 是否仍在运行 / 排队。
    pub fn active(&self) -> bool {
        self.state.active()
    }

    /// 状态文案。
    pub fn status_label(&self) -> &'static str {
        self.state.label()
    }
}

/// 构建一行所需的输入：一条委托记录与它可选的子会话标题。
pub(super) struct SubagentBarInput<'a> {
    pub delegation: &'a Delegation,
    pub child_title: Option<&'a str>,
}

/// 子智能体栏模型：当前会话的子委托列表 + 运行 / 排队数量徽标。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct SubagentBarModel {
    pub rows: Vec<SubagentBarRow>,
    /// 仍在运行 / 排队的委派数。
    pub active_count: usize,
}

impl SubagentBarModel {
    /// 没有子委托时整条栏隐藏。
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// 徽标文案：有进行中的显示进行数量，否则显示总数。
    pub fn badge_text(&self) -> String {
        if self.active_count > 0 {
            format!("{} 运行中", self.active_count)
        } else {
            format!("{} 个", self.rows.len())
        }
    }
}

/// 单行预览：空白折叠成一个空格，超长按字符截断并补省略号。
pub(super) fn preview_text(text: &str, max_chars: usize) -> String {
    let single_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = single_line.chars().count();
    if count <= max_chars {
        return single_line;
    }
    if max_chars == 0 {
        return String::new();
    }
    let mut out: String = single_line.chars().take(max_chars).collect();
    out.push('…');
    out
}

/// 构建当前会话的子智能体栏：只收本会话的子委托，按委托 id / 子会话 id 去重；
/// 进行中的按创建时间倒序排前，已结束的按更新时间倒序排后（与 Kettu 一致）。
pub(super) fn build_subagent_bar<'a>(
    parent_session_id: &str,
    inputs: impl IntoIterator<Item = SubagentBarInput<'a>>,
) -> SubagentBarModel {
    let mut rows: Vec<SubagentBarRow> = Vec::new();
    for input in inputs {
        let delegation = input.delegation;
        if delegation.parent_session_id.as_deref() != Some(parent_session_id) {
            continue;
        }
        let duplicate = rows.iter().any(|row| {
            row.delegation_id == delegation.id
                || (delegation.child_session_id.is_some()
                    && row.child_session_id == delegation.child_session_id)
        });
        if duplicate {
            continue;
        }
        let agent_name = if delegation.agent_name.trim().is_empty() {
            delegation.target_agent.clone()
        } else {
            delegation.agent_name.clone()
        };
        let raw_title = input
            .child_title
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("委派 · {agent_name}"));
        let state = SubagentState::from_status(&delegation.status);
        rows.push(SubagentBarRow {
            delegation_id: delegation.id.clone(),
            child_session_id: delegation.child_session_id.clone(),
            title: preview_text(&raw_title, SUBAGENT_TITLE_PREVIEW_CHARS),
            prompt_preview: preview_text(&delegation.prompt, SUBAGENT_PROMPT_PREVIEW_CHARS),
            state,
            message: delegation
                .message
                .as_deref()
                .map(|message| preview_text(message, SUBAGENT_MESSAGE_PREVIEW_CHARS))
                .filter(|message| !message.is_empty()),
            created_at: delegation.created_at,
            updated_at: delegation.updated_at,
        });
    }
    rows.sort_by(|a, b| {
        b.active()
            .cmp(&a.active())
            .then_with(|| {
                if a.active() {
                    b.created_at.cmp(&a.created_at)
                } else {
                    b.updated_at.cmp(&a.updated_at)
                }
            })
            .then_with(|| a.delegation_id.cmp(&b.delegation_id))
    });
    let active_count = rows.iter().filter(|row| row.active()).count();
    SubagentBarModel { rows, active_count }
}

/// 对话流当前是否滚离底部（`offset` 与 `max_offset` 都是 GPUI 的负向偏移）。
///
/// 贴底时 `max + offset ≈ 0`；向上滚后 `max + offset` 是距离底部的像素数。
/// 没有滚动行程（`max == 0`）时始终贴底，不显示按钮。
pub(super) fn scrolled_away_from_bottom(offset: f32, max: f32) -> bool {
    max > 0.0 && max + offset > JUMP_VISIBLE_THRESHOLD
}

/// 折叠默认值：来自设置页「对话」，只影响新建块，不改已展开的块。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ChatDefaults {
    /// 历史里的思考块是否默认展开。
    pub thinking_expanded: bool,
    /// 工具卡片默认展开策略（无 / 失败项 / 全部）。
    pub tool_expand: ToolExpandMode,
    /// 回合结束后是否自动折叠思考与工具卡片。
    pub auto_collapse_after_turn: bool,
}

impl Default for ChatDefaults {
    fn default() -> Self {
        Self {
            thinking_expanded: false,
            tool_expand: ToolExpandMode::None,
            auto_collapse_after_turn: true,
        }
    }
}

/// 对话流里的一块。
pub(super) enum Block {
    /// 用户消息。
    User {
        /// 原文（保留换行）。
        text: String,
        /// 数据库消息 id（历史块才有；实时块落库前为 `None`）。
        message_id: Option<String>,
        /// 创建时间戳（毫秒，UTC epoch；来自数据库或本地发送时刻）。
        created_at: Option<i64>,
    },
    /// 一段助手回复（正文 + 思考 + 用量）。
    Assistant(AssistantBlock),
    /// 一次工具调用。
    Tool {
        /// 引擎归一化后的卡片数据。
        view: ToolCallView,
        /// 是否展开详情。
        expanded: bool,
    },
    /// 引擎给出的用户可见提示（续接降级、回合被拒等）。
    Notice {
        /// 文案。
        text: String,
    },
    /// 一次委派（卡片内容按 id 到 `WorkbenchView::delegations` 取）。
    Delegation {
        /// 委托 id。
        id: String,
    },
}

/// 助手回复块。
pub(super) struct AssistantBlock {
    /// Markdown 正文。
    pub text: String,
    /// 思考内容。
    pub thinking: String,
    /// 思考块是否展开。
    pub thinking_open: bool,
    /// 是否仍在流式输出。
    pub streaming: bool,
    /// 回合用量（结束后才有）。
    pub usage: Option<TurnUsage>,
    /// 回合耗时（毫秒）。
    pub duration_ms: u64,
    /// 数据库消息 id（历史块才有；实时块落库前为 `None`）。
    pub message_id: Option<String>,
    /// 创建时间戳（毫秒，UTC epoch；来自数据库或本地流式起点）。
    pub created_at: Option<i64>,
}

fn now_epoch_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl AssistantBlock {
    fn streaming() -> Self {
        Self {
            text: String::new(),
            thinking: String::new(),
            thinking_open: false,
            streaming: true,
            usage: None,
            duration_ms: 0,
            message_id: None,
            created_at: Some(now_epoch_ms()),
        }
    }
}

/// 一个会话的对话流状态。
pub(super) struct ChatState {
    /// 渲染顺序即到达顺序。
    pub blocks: Vec<Block>,
    /// 待审批队列（队首是正在等待的那张卡）。
    pub permissions: VecDeque<PermissionView>,
    /// 待回答的结构化提问队列（队首是正在等待的那张卡；未回答时跨重绘保留）。
    pub questions: VecDeque<QuestionDeck>,
    /// 运行状态（侧栏圆点与顶栏共用）。
    pub status: SessionStatus,
    /// 失败原因。
    pub error: Option<String>,
    /// 会话模式（Agent 通过 `ModeChanged` 报告）。
    pub mode: Option<String>,
    /// Agent 最近一次上报的任务计划（空 = 没有计划）。
    pub plan: Vec<PlanEntryView>,
    /// 计划面板是否展开。
    pub plan_open: bool,
    /// Agent 自报的斜杠命令（`available_commands_update`）。
    pub commands: Vec<CommandView>,
    /// 是否自动贴底：用户向上滚动后暂停，滚回底部恢复。
    pub stick: bool,
    /// 用户滚离底部期间是否来了新内容（「跳到最新」按钮上的新消息指示）。
    pub unseen: bool,
    /// 「跳到最新」按钮的显隐过渡（有限淡入 / 上浮，`reduce_motion` 瞬切）。
    pub jump_presence: PresenceTransition,
    /// 是否已经从数据库取过历史。
    pub loaded: bool,
    /// 上一帧的滚动偏移（贴底判定用：内容变高不算用户上滚）。
    pub last_offset: f32,
    /// 对话流滚动句柄。
    pub scroll: ScrollHandle,
    /// 内联审批队列的滚动句柄：路径 / diff 再多也只在中区滚动，不推走 Composer。
    pub approvals_scroll: ScrollHandle,
    /// 子智能体栏是否展开（收起后保留头部与计数徽标）。
    pub subagent_bar_open: bool,
    /// 子智能体栏列表的显隐过渡（有限淡入 / 上浮，`reduce_motion` 瞬切）。
    pub subagent_bar_presence: PresenceTransition,
    /// 点击不可用子会话时的诚实提示（挂在对应会话上）。
    pub subagent_note: Option<String>,
    /// 工具卡片展开 / 收起的有限过渡（按块索引；`reduce_motion` 下瞬切）。
    pub tool_presence: HashMap<usize, PresenceTransition>,
    /// 思考块展开 / 收起的有限过渡（按块索引；`reduce_motion` 下瞬切）。
    pub thinking_presence: HashMap<usize, PresenceTransition>,
    /// 消息 / 代码块复制按钮的短时反馈（按目标分开，换历史时清掉）。
    pub copy_feedback: HashMap<CopyTarget, CopyFeedback>,
    /// 复制反馈的单调代次：不随 `history()` 归零，旧计时器永远撞不上新代次。
    pub copy_generation: u64,
}

impl Default for ChatState {
    fn default() -> Self {
        Self::new()
    }
}

impl ChatState {
    /// 空会话。
    pub fn new() -> Self {
        Self {
            blocks: Vec::new(),
            permissions: VecDeque::new(),
            questions: VecDeque::new(),
            status: SessionStatus::Idle,
            error: None,
            mode: None,
            plan: Vec::new(),
            plan_open: true,
            commands: Vec::new(),
            stick: true,
            unseen: false,
            jump_presence: PresenceTransition::new(false, DURATION_STANDARD),
            loaded: false,
            last_offset: 0.0,
            scroll: ScrollHandle::new(),
            approvals_scroll: ScrollHandle::new(),
            subagent_bar_open: true,
            subagent_bar_presence: PresenceTransition::new(false, DURATION_STANDARD),
            subagent_note: None,
            tool_presence: HashMap::new(),
            thinking_presence: HashMap::new(),
            copy_feedback: HashMap::new(),
            copy_generation: 0,
        }
    }

    /// 折叠 / 展开子智能体栏列表。
    pub fn toggle_subagent_bar(&mut self) {
        self.subagent_bar_open = !self.subagent_bar_open;
    }

    /// 记录子会话不可用提示。
    pub fn set_subagent_note(&mut self, text: String) {
        self.subagent_note = Some(text);
    }

    /// 清掉子会话不可用提示。
    pub fn clear_subagent_note(&mut self) {
        self.subagent_note = None;
    }

    /// 是否正在跑回合。
    pub fn is_running(&self) -> bool {
        self.status == SessionStatus::Running
    }

    /// 追加一条用户消息（本地先行显示，等引擎落库后再用历史校准）。
    pub fn push_user(&mut self, text: String) {
        self.finish_streaming();
        self.blocks.push(Block::User {
            text,
            message_id: None,
            created_at: Some(now_epoch_ms()),
        });
        self.stick = true;
    }

    /// 第 `index` 个块对应的数据库消息 id（历史块才有）。
    pub fn message_id_at(&self, index: usize) -> Option<&str> {
        match self.blocks.get(index)? {
            Block::User { message_id, .. } => message_id.as_deref(),
            Block::Assistant(assistant) => assistant.message_id.as_deref(),
            _ => None,
        }
    }

    /// 实时块的分叉锚点：`(最后一个已落库历史消息 id, 锚点之后的实时消息数)`。
    ///
    /// 历史块带数据库消息 id，实时块（`None`）追加在历史之后；被点的实时块
    /// 可能还没落库，调用方据此返回「尚未保存」而不是少复制消息。
    pub fn live_fork_anchor(&self, index: usize) -> (Option<String>, usize) {
        let mut anchor: Option<String> = None;
        let mut live = 0usize;
        for (position, block) in self.blocks.iter().enumerate() {
            if position > index {
                break;
            }
            match block {
                Block::User { message_id, .. } => match message_id {
                    Some(id) => {
                        anchor = Some(id.clone());
                        live = 0;
                    }
                    None => live += 1,
                },
                Block::Assistant(assistant) => match assistant.message_id.as_deref() {
                    Some(id) => {
                        anchor = Some(id.to_string());
                        live = 0;
                    }
                    None => live += 1,
                },
                _ => {}
            }
        }
        (anchor, live)
    }

    /// 流式增量。
    pub fn delta(&mut self, thought: bool, text: &str) {
        let streaming =
            matches!(self.blocks.last(), Some(Block::Assistant(assistant)) if assistant.streaming);
        if !streaming {
            self.blocks
                .push(Block::Assistant(AssistantBlock::streaming()));
        }
        self.mark_new_content();
        let Some(Block::Assistant(assistant)) = self.blocks.last_mut() else {
            return;
        };
        if thought {
            if !assistant.thinking_open {
                assistant.thinking_open = true;
            }
            assistant.thinking.push_str(text);
        } else {
            assistant.text.push_str(text);
        }
    }

    /// 滚离底部时来了新内容：记下「有新消息」，贴底时保持静默。
    fn mark_new_content(&mut self) {
        if !self.stick {
            self.unseen = true;
        }
    }

    /// 用户回到对话流底部（点「跳到最新」或滚回底）后清掉新消息指示。
    pub fn acknowledge_latest(&mut self) {
        self.unseen = false;
    }

    /// 工具卡片新增或更新（同一个 id 只保留一张卡）。
    pub fn tool(&mut self, view: ToolCallView, defaults: ChatDefaults) {
        for block in self.blocks.iter_mut() {
            if let Block::Tool {
                view: known,
                expanded,
            } = block
            {
                if known.id == view.id {
                    let failed = view.status == "failed";
                    if defaults.tool_expand == ToolExpandMode::Failed && failed {
                        *expanded = true;
                    }
                    *known = view;
                    return;
                }
            }
        }
        self.mark_new_content();
        let failed = view.status == "failed";
        self.blocks.push(Block::Tool {
            view,
            expanded: defaults.tool_expand.should_expand(failed),
        });
    }

    /// 新到的审批请求入队。
    pub fn permission(&mut self, view: PermissionView) {
        self.permissions.push_back(view);
    }

    /// 审批已回写：移出队列。
    pub fn permission_resolved(&mut self, request_id: &RpcId) {
        self.permissions
            .retain(|pending| &pending.request_id != request_id);
    }

    /// 新到的结构化提问入队（同一请求只保留一张卡；未回答时跨重绘保留）。
    pub fn question(&mut self, card: QuestionCard) {
        if self
            .questions
            .iter()
            .any(|deck| deck.card.request_id == card.request_id)
        {
            return;
        }
        self.questions.push_back(QuestionDeck::new(card));
    }

    /// 提问已回写或已被清理：移出队列。
    pub fn question_resolved(&mut self, request_id: &RpcId) {
        self.questions
            .retain(|deck| &deck.card.request_id != request_id);
    }

    /// 队首待回答的提问卡。
    pub fn question_deck(&self) -> Option<&QuestionDeck> {
        self.questions.front()
    }

    /// 队首待回答的提问卡（可变）。
    pub fn question_deck_mut(&mut self) -> Option<&mut QuestionDeck> {
        self.questions.front_mut()
    }

    /// 按请求 id 找到提问卡（可变）。
    pub fn question_deck_for_mut(&mut self, request_id: &RpcId) -> Option<&mut QuestionDeck> {
        self.questions
            .iter_mut()
            .find(|deck| &deck.card.request_id == request_id)
    }

    /// 把已提交 / 已拒绝 / 已取消的提问摘要记进聊天流。
    pub fn record_question_summary(&mut self, summary: String) {
        self.mark_new_content();
        self.blocks.push(Block::Notice { text: summary });
    }

    /// Agent 上报了新的计划：整体替换（ACP 每次发的都是全量列表）。
    pub fn set_plan(&mut self, entries: Vec<PlanEntryView>) {
        self.plan = entries;
        if self.plan.is_empty() {
            self.plan_open = true;
        }
    }

    /// 计划面板折叠 / 展开。
    pub fn toggle_plan(&mut self) {
        if self.plan.is_empty() {
            return;
        }
        self.plan_open = !self.plan_open;
    }

    /// 计划完成度：`(已完成, 总数)`。
    pub fn plan_progress(&self) -> (usize, usize) {
        (
            self.plan
                .iter()
                .filter(|entry| entry.status == "completed")
                .count(),
            self.plan.len(),
        )
    }

    /// Agent 上报了新的斜杠命令列表。
    pub fn set_commands(&mut self, commands: Vec<CommandView>) {
        self.commands = commands;
    }

    /// 回合结束：收尾正文、记用量、按默认值折叠 / 保留思考与工具卡片。
    pub fn finished(&mut self, usage: TurnUsage, duration_ms: u64, defaults: ChatDefaults) {
        self.status = SessionStatus::Idle;
        self.mark_new_content();
        if defaults.auto_collapse_after_turn {
            for block in &mut self.blocks {
                match block {
                    Block::Assistant(assistant) if !defaults.thinking_expanded => {
                        assistant.thinking_open = false;
                    }
                    Block::Tool { view, expanded }
                        if !defaults.tool_expand.should_expand(view.status == "failed") =>
                    {
                        *expanded = false;
                    }
                    _ => {}
                }
            }
        }
        if let Some(Block::Assistant(assistant)) = self.blocks.last_mut() {
            assistant.streaming = false;
            if defaults.thinking_expanded {
                assistant.thinking_open = true;
            }
            assistant.usage = (!usage.is_empty()).then_some(usage);
            assistant.duration_ms = duration_ms;
        }
    }

    /// 用数据库里的消息整体替换对话流。
    pub fn history(&mut self, messages: Vec<StoredMessage>, defaults: ChatDefaults) {
        // 委派卡片不来自消息表，重建历史时按原顺序保留在尾部。
        let delegations: Vec<String> = self
            .blocks
            .iter()
            .filter_map(|block| match block {
                Block::Delegation { id } => Some(id.clone()),
                _ => None,
            })
            .collect();
        self.blocks.clear();
        self.copy_feedback.clear();
        for message in messages {
            if message.is_user() {
                self.blocks.push(Block::User {
                    text: message.content,
                    message_id: Some(message.id),
                    created_at: Some(message.created_at),
                });
                continue;
            }
            let usage =
                (message.input_tokens > 0 || message.output_tokens > 0).then_some(TurnUsage {
                    input_tokens: message.input_tokens,
                    output_tokens: message.output_tokens,
                    ..TurnUsage::default()
                });
            let thinking = message.thinking.unwrap_or_default();
            let thinking_open = defaults.thinking_expanded && !thinking.is_empty();
            self.blocks.push(Block::Assistant(AssistantBlock {
                text: message.content,
                thinking,
                thinking_open,
                streaming: false,
                usage,
                duration_ms: 0,
                message_id: Some(message.id),
                created_at: Some(message.created_at),
            }));
            for tool in message.tools {
                let failed = tool.status == "failed";
                self.blocks.push(Block::Tool {
                    view: tool,
                    expanded: defaults.tool_expand.should_expand(failed),
                });
            }
        }
        for id in delegations {
            self.blocks.push(Block::Delegation { id });
        }
        self.loaded = true;
        self.stick = true;
        self.unseen = false;
    }

    /// 追加一张委派卡片（已存在则忽略）。
    pub fn push_delegation(&mut self, id: String) {
        if self.has_delegation(&id) {
            return;
        }
        self.finish_streaming();
        self.mark_new_content();
        self.blocks.push(Block::Delegation { id });
        self.stick = true;
    }

    /// 对话流里是否已有这张委派卡片。
    pub fn has_delegation(&self, id: &str) -> bool {
        self.blocks
            .iter()
            .any(|block| matches!(block, Block::Delegation { id: known } if known == id))
    }

    /// 最后一条非空助手正文（委派结果摘要用）。
    pub fn last_assistant_text(&self) -> Option<String> {
        self.blocks.iter().rev().find_map(|block| match block {
            Block::Assistant(assistant) if !assistant.text.trim().is_empty() => {
                Some(assistant.text.clone())
            }
            _ => None,
        })
    }

    /// 引擎提示：续接降级、回合被拒之类，作为一条轻量通知块插进流里。
    pub fn notice(&mut self, text: String) {
        self.mark_new_content();
        self.blocks.push(Block::Notice { text });
    }

    /// 折叠 / 展开一张工具卡片。
    pub fn toggle_tool_at(&mut self, index: usize) {
        if let Some(Block::Tool { expanded, .. }) = self.blocks.get_mut(index) {
            *expanded = !*expanded;
        }
    }

    /// 折叠 / 展开某一段思考。
    pub fn toggle_thinking_at(&mut self, index: usize) {
        if let Some(Block::Assistant(assistant)) = self.blocks.get_mut(index) {
            assistant.thinking_open = !assistant.thinking_open;
        }
    }

    /// 收尾流式段（新消息或回合结束前调用）。
    fn finish_streaming(&mut self) {
        if let Some(Block::Assistant(assistant)) = self.blocks.last_mut() {
            assistant.streaming = false;
            assistant.thinking_open = false;
        }
    }

    /// 记录一次复制结果并返回 `(代次, 当前阶段)`；代次交给超时任务判定过期。
    ///
    /// 代次来自 [`Self::copy_generation`]，不因换历史重置，因此清掉旧反馈后
    /// 残留的旧计时器也不会清掉新的反馈。
    pub fn record_copy(
        &mut self,
        target: CopyTarget,
        outcome: CopyOutcome,
        now: Instant,
    ) -> (u64, CopyPhase) {
        self.copy_generation = self.copy_generation.wrapping_add(1);
        let generation = self.copy_generation;
        let feedback = self.copy_feedback.entry(target).or_default();
        feedback.record(outcome, now, generation);
        (generation, feedback.phase())
    }

    /// 反馈超时收起：只清掉同一代次，期间再次复制会重新计时。
    pub fn expire_copy(&mut self, target: CopyTarget, generation: u64) -> bool {
        let Some(feedback) = self.copy_feedback.get_mut(&target) else {
            return false;
        };
        feedback.expire(generation)
    }

    /// 当前时刻各复制目标的反馈阶段（已过期的目标不进入快照）。
    pub fn copy_phases(&self, now: Instant) -> HashMap<CopyTarget, CopyPhase> {
        self.copy_feedback
            .iter()
            .filter_map(|(target, feedback)| {
                let phase = feedback.phase_at(now);
                (phase != CopyPhase::Idle).then_some((*target, phase))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assistant_with_thinking() -> Block {
        Block::Assistant(AssistantBlock {
            text: String::new(),
            thinking: "先看代码".to_string(),
            thinking_open: true,
            streaming: true,
            usage: None,
            duration_ms: 0,
            message_id: None,
            created_at: None,
        })
    }

    #[test]
    fn finished_keeps_thinking_open_only_when_default_says_so() {
        let mut chat = ChatState::new();
        chat.blocks.push(assistant_with_thinking());
        chat.finished(TurnUsage::default(), 12, ChatDefaults::default());
        let Block::Assistant(assistant) = &chat.blocks[0] else {
            panic!("块类型被改写");
        };
        assert!(!assistant.thinking_open, "默认收起");

        let mut chat = ChatState::new();
        chat.blocks.push(assistant_with_thinking());
        chat.finished(
            TurnUsage::default(),
            12,
            ChatDefaults {
                thinking_expanded: true,
                tool_expand: ToolExpandMode::None,
                auto_collapse_after_turn: true,
            },
        );
        let Block::Assistant(assistant) = &chat.blocks[0] else {
            panic!("块类型被改写");
        };
        assert!(assistant.thinking_open, "默认展开时回合结束不收起");
    }

    #[test]
    fn tool_expand_failed_mode_expands_and_keeps_only_failed_tools_open() {
        let mut chat = ChatState::new();
        let defaults = ChatDefaults {
            thinking_expanded: false,
            tool_expand: ToolExpandMode::Failed,
            auto_collapse_after_turn: true,
        };
        let ok_tool = ToolCallView {
            id: "t-ok".to_string(),
            status: "completed".to_string(),
            ..ToolCallView::default()
        };
        let bad_tool = ToolCallView {
            id: "t-bad".to_string(),
            status: "running".to_string(),
            ..ToolCallView::default()
        };
        chat.tool(ok_tool, defaults);
        chat.tool(bad_tool, defaults);
        let Block::Tool {
            expanded: ok_exp, ..
        } = &chat.blocks[0]
        else {
            panic!("expected tool block");
        };
        assert!(!ok_exp, "成功工具在失败项模式下保持折叠");

        // 工具从 running 更新为 failed 时自动展开
        chat.tool(
            ToolCallView {
                id: "t-bad".to_string(),
                status: "failed".to_string(),
                ..ToolCallView::default()
            },
            defaults,
        );
        let Block::Tool {
            expanded: bad_exp, ..
        } = &chat.blocks[1]
        else {
            panic!("expected tool block");
        };
        assert!(*bad_exp, "失败工具在失败项模式下自动展开");

        // 回合结束后依然保留失败项展开
        chat.finished(TurnUsage::default(), 10, defaults);
        let Block::Tool {
            expanded: bad_after,
            ..
        } = &chat.blocks[1]
        else {
            panic!("expected tool block");
        };
        assert!(*bad_after, "回合结束后失败项仍保持展开");
    }

    #[test]
    fn history_keeps_delegation_cards() {
        let mut chat = ChatState::new();
        chat.push_delegation("d1".to_string());
        chat.push_delegation("d1".to_string());
        chat.history(Vec::new(), ChatDefaults::default());
        assert!(chat.has_delegation("d1"));
        assert_eq!(
            chat.blocks
                .iter()
                .filter(|block| matches!(block, Block::Delegation { .. }))
                .count(),
            1,
            "同一张委派卡片不重复"
        );
    }

    #[test]
    fn last_assistant_text_skips_empty_blocks() {
        let mut chat = ChatState::new();
        chat.blocks.push(Block::Assistant(AssistantBlock {
            text: String::new(),
            thinking: "只有思考".to_string(),
            thinking_open: false,
            streaming: false,
            usage: None,
            duration_ms: 0,
            message_id: None,
            created_at: None,
        }));
        chat.blocks.push(Block::Assistant(AssistantBlock {
            text: "最终答案".to_string(),
            thinking: String::new(),
            thinking_open: false,
            streaming: false,
            usage: None,
            duration_ms: 0,
            message_id: None,
            created_at: None,
        }));
        chat.blocks.push(Block::Notice {
            text: "收尾".to_string(),
        });
        assert_eq!(chat.last_assistant_text().as_deref(), Some("最终答案"));
    }

    #[test]
    fn history_records_message_ids_and_ordinals() {
        let mut chat = ChatState::new();
        chat.history(
            vec![
                StoredMessage {
                    id: "m1".to_string(),
                    role: "user".to_string(),
                    content: "问".to_string(),
                    thinking: None,
                    tools: Vec::new(),
                    input_tokens: 0,
                    output_tokens: 0,
                    created_at: 1,
                },
                StoredMessage {
                    id: "m2".to_string(),
                    role: "assistant".to_string(),
                    content: "答".to_string(),
                    thinking: None,
                    tools: Vec::new(),
                    input_tokens: 0,
                    output_tokens: 0,
                    created_at: 2,
                },
            ],
            ChatDefaults::default(),
        );
        assert_eq!(chat.message_id_at(0), Some("m1"));
        assert_eq!(chat.message_id_at(1), Some("m2"));
        assert_eq!(chat.live_fork_anchor(0), (Some("m1".to_string()), 0));
        assert_eq!(chat.live_fork_anchor(1), (Some("m2".to_string()), 0));
        chat.push_user("实时".to_string());
        assert_eq!(chat.message_id_at(2), None, "实时块还没有落库 id");
        assert_eq!(chat.live_fork_anchor(2), (Some("m2".to_string()), 1));
        chat.delta(false, "流式回复");
        assert_eq!(chat.message_id_at(3), None);
        assert_eq!(
            chat.live_fork_anchor(3),
            (Some("m2".to_string()), 2),
            "锚点之后连续两条实时块"
        );
    }

    #[test]
    fn jump_visibility_threshold_holds_only_when_scrolled_away() {
        use super::{scrolled_away_from_bottom, JUMP_VISIBLE_THRESHOLD};
        // 贴底：offset = -max。
        assert!(!scrolled_away_from_bottom(-1000.0, 1000.0));
        // 没有滚动行程（内容不足一屏）。
        assert!(!scrolled_away_from_bottom(0.0, 0.0));
        // 轻微滚动在阈值内不显示，避免闪烁。
        assert!(!scrolled_away_from_bottom(
            -1000.0 + JUMP_VISIBLE_THRESHOLD,
            1000.0
        ));
        assert!(scrolled_away_from_bottom(
            -1000.0 + JUMP_VISIBLE_THRESHOLD + 1.0,
            1000.0
        ));
        // 向上滚到顶部。
        assert!(scrolled_away_from_bottom(0.0, 1000.0));
        // 回弹越界（低于底部）仍算贴底。
        assert!(!scrolled_away_from_bottom(-1020.0, 1000.0));
    }

    #[test]
    fn new_content_marks_unseen_only_while_scrolled_away() {
        let mut chat = ChatState::new();
        chat.delta(false, "跟随输出");
        assert!(!chat.unseen, "贴底时新内容不显示未读指示");

        chat.stick = false;
        chat.delta(false, "滚走后的增量");
        assert!(chat.unseen, "滚离底部时新内容应标记未读");
        chat.acknowledge_latest();
        assert!(!chat.unseen);

        chat.notice("引擎提示".to_string());
        assert!(chat.unseen, "通知块也算新内容");
        chat.acknowledge_latest();

        chat.finished(TurnUsage::default(), 10, ChatDefaults::default());
        assert!(chat.unseen, "回合结束时仍在底部之外应保留新消息指示");

        chat.stick = true;
        chat.acknowledge_latest();
        chat.delta(false, "贴底继续");
        assert!(!chat.unseen);
    }

    #[test]
    fn jump_presence_starts_hidden_and_reduce_motion_snaps() {
        let mut chat = ChatState::new();
        let now = std::time::Instant::now();
        assert!(!chat.jump_presence.is_mounted(now));
        chat.jump_presence.set_open(true, now, true);
        assert!(chat.jump_presence.is_mounted(now));
        assert!(!chat.jump_presence.is_running(now));
        chat.jump_presence.set_open(false, now, true);
        assert!(!chat.jump_presence.is_mounted(now));
    }

    #[test]
    fn plan_progress_counts_completed_entries() {
        let mut chat = ChatState::new();
        chat.set_plan(vec![
            PlanEntryView {
                content: "读代码".to_string(),
                status: "completed".to_string(),
            },
            PlanEntryView {
                content: "改代码".to_string(),
                status: "in_progress".to_string(),
            },
            PlanEntryView {
                content: "跑测试".to_string(),
                status: "pending".to_string(),
            },
        ]);
        assert_eq!(chat.plan_progress(), (1, 3));
        assert!(chat.plan_open, "新计划默认展开");
        chat.toggle_plan();
        assert!(!chat.plan_open);
        // 空计划不画面板，也不接受折叠切换。
        chat.set_plan(Vec::new());
        assert_eq!(chat.plan_progress(), (0, 0));
        chat.toggle_plan();
        assert!(chat.plan_open);
    }

    fn bar_delegation(
        id: &str,
        parent: &str,
        child: Option<&str>,
        status: &str,
        created_at: i64,
        updated_at: i64,
        prompt: &str,
    ) -> Delegation {
        let mut delegation = Delegation::new(id, "codex", prompt);
        delegation.parent_session_id = Some(parent.to_string());
        delegation.child_session_id = child.map(str::to_string);
        delegation.agent_name = "Codex CLI".to_string();
        delegation.status = status.to_string();
        delegation.created_at = created_at;
        delegation.updated_at = updated_at;
        delegation
    }

    fn bar_inputs(delegations: &[Delegation]) -> Vec<SubagentBarInput<'_>> {
        delegations
            .iter()
            .map(|delegation| SubagentBarInput {
                delegation,
                child_title: None,
            })
            .collect()
    }

    #[test]
    fn subagent_state_labels_follow_real_delegation_status() {
        for (status, state, label, active) in [
            ("queued", SubagentState::Queued, "排队中", true),
            ("pending", SubagentState::Queued, "排队中", true),
            ("running", SubagentState::Running, "运行中", true),
            ("done", SubagentState::Done, "已完成", false),
            ("failed", SubagentState::Failed, "失败", false),
            ("cancelled", SubagentState::Cancelled, "已停止", false),
            ("interrupted", SubagentState::Interrupted, "已中断", false),
            ("unexpected", SubagentState::Running, "运行中", true),
        ] {
            let parsed = SubagentState::from_status(status);
            assert_eq!(parsed, state, "状态 {status} 分类不对");
            assert_eq!(parsed.label(), label, "状态 {status} 文案不对");
            assert_eq!(parsed.active(), active, "状态 {status} 活跃判定不对");
        }
    }

    #[test]
    fn subagent_bar_filters_parent_and_dedupes_rows() {
        let first = bar_delegation("d1", "parent", Some("child-1"), "running", 1, 1, "第一条");
        let duplicate_id = bar_delegation(
            "d1",
            "parent",
            Some("child-other"),
            "done",
            2,
            2,
            "重复 id 应忽略",
        );
        let duplicate_child = bar_delegation(
            "d2",
            "parent",
            Some("child-1"),
            "running",
            3,
            3,
            "重复子会话应忽略",
        );
        let other_parent =
            bar_delegation("d3", "other", Some("child-3"), "running", 4, 4, "别的会话");
        let inputs = vec![
            SubagentBarInput {
                delegation: &first,
                child_title: Some("子会话一"),
            },
            SubagentBarInput {
                delegation: &duplicate_id,
                child_title: None,
            },
            SubagentBarInput {
                delegation: &duplicate_child,
                child_title: None,
            },
            SubagentBarInput {
                delegation: &other_parent,
                child_title: None,
            },
        ];
        let model = build_subagent_bar("parent", inputs);
        assert_eq!(
            model.rows.len(),
            1,
            "同 id / 同子会话只留一行，且过滤别的父会话"
        );
        assert_eq!(model.rows[0].delegation_id, "d1");
        assert_eq!(model.rows[0].title, "子会话一");
        assert_eq!(model.rows[0].prompt_preview, "第一条");
        assert_eq!(model.active_count, 1);
    }

    #[test]
    fn subagent_bar_orders_active_first_then_finished_newest_first() {
        let delegations = vec![
            bar_delegation("running-old", "p", Some("c1"), "running", 10, 10, "old"),
            bar_delegation("running-new", "p", Some("c2"), "running", 30, 30, "new"),
            bar_delegation("done", "p", Some("c3"), "done", 5, 100, "done"),
            bar_delegation("failed", "p", Some("c4"), "failed", 40, 50, "failed"),
            bar_delegation("queued", "p", Some("c5"), "queued", 20, 20, "queued"),
        ];
        let model = build_subagent_bar("p", bar_inputs(&delegations));
        let order: Vec<&str> = model
            .rows
            .iter()
            .map(|row| row.delegation_id.as_str())
            .collect();
        assert_eq!(
            order,
            vec!["running-new", "queued", "running-old", "done", "failed"],
            "进行中按创建时间倒序排前，已结束按更新时间倒序排后"
        );
        assert_eq!(model.active_count, 3);
        assert_eq!(model.badge_text(), "3 运行中");
        assert_eq!(model.rows[0].status_label(), "运行中");
        assert_eq!(model.rows[3].status_label(), "已完成");
        assert_eq!(model.rows[4].status_label(), "失败");
    }

    #[test]
    fn subagent_bar_active_count_and_badge_drop_to_total_when_finished() {
        let delegations = vec![
            bar_delegation("a", "p", Some("c1"), "done", 1, 5, "a"),
            bar_delegation("b", "p", Some("c2"), "interrupted", 2, 6, "b"),
        ];
        let model = build_subagent_bar("p", bar_inputs(&delegations));
        assert_eq!(model.active_count, 0);
        assert_eq!(model.badge_text(), "2 个");
        assert_eq!(model.rows[0].delegation_id, "b", "按更新时间倒序");
        assert_eq!(model.rows[0].status_label(), "已中断");
        assert!(build_subagent_bar("p", bar_inputs(&[])).is_empty());
    }

    #[test]
    fn subagent_bar_previews_collapse_whitespace_and_truncate_by_chars() {
        let long_prompt = format!("检查\n{}\n并发\t问题", "非常长的任务描述".repeat(12));
        let long_title = "这是一个很长的子会话标题".repeat(4);
        let delegation = bar_delegation("d1", "p", Some("child-1"), "running", 1, 1, &long_prompt);
        let model = build_subagent_bar(
            "p",
            vec![SubagentBarInput {
                delegation: &delegation,
                child_title: Some(&long_title),
            }],
        );
        let row = &model.rows[0];
        assert_eq!(
            row.prompt_preview.chars().count(),
            SUBAGENT_PROMPT_PREVIEW_CHARS + 1,
            "中文按字符截断并补省略号"
        );
        assert!(row.prompt_preview.ends_with('…'));
        assert!(!row.prompt_preview.contains('\n') && !row.prompt_preview.contains('\t'));
        assert_eq!(row.title.chars().count(), SUBAGENT_TITLE_PREVIEW_CHARS + 1);
        assert!(row.title.ends_with('…'));

        // 没有子会话标题时退回「委派 · Agent」；短提示词原样保留。
        let short = bar_delegation("d2", "p", None, "done", 2, 2, "  短任务  ");
        let model = build_subagent_bar("p", bar_inputs(&[short]));
        assert_eq!(model.rows[0].title, "委派 · Codex CLI");
        assert_eq!(model.rows[0].prompt_preview, "短任务");
        assert_eq!(preview_text("a\n b   c", 10), "a b c");
        assert_eq!(preview_text("abcdef", 3), "abc…");
        assert_eq!(preview_text("abcdef", 0), "");
    }

    #[test]
    fn subagent_bar_toggle_and_note_stay_per_chat_state() {
        let mut chat = ChatState::new();
        assert!(chat.subagent_bar_open, "默认展开");
        chat.toggle_subagent_bar();
        assert!(!chat.subagent_bar_open);
        chat.toggle_subagent_bar();
        assert!(chat.subagent_bar_open);
        chat.set_subagent_note("子会话不可用".to_string());
        assert_eq!(chat.subagent_note.as_deref(), Some("子会话不可用"));
        chat.clear_subagent_note();
        assert!(chat.subagent_note.is_none());
    }

    #[test]
    fn chat_copy_feedback_scopes_targets_and_keeps_generation_across_history() {
        let now = std::time::Instant::now();
        let target = CopyTarget::UserMessage { block: 0 };
        let other = CopyTarget::CodeBlock { block: 1, key: 7 };
        let mut chat = ChatState::new();
        assert!(chat.copy_phases(now).is_empty());

        let (generation, phase) = chat.record_copy(target, CopyOutcome::Copied, now);
        assert_eq!(phase, CopyPhase::Copied);
        assert_eq!(
            chat.copy_phases(now).get(&target).copied(),
            Some(CopyPhase::Copied)
        );
        assert!(!chat.copy_phases(now).contains_key(&other));
        assert!(chat.expire_copy(target, generation));
        assert!(chat.copy_phases(now).is_empty());

        // history() 清掉反馈表但不重置代次：旧计时器不得清掉换历史后的新反馈。
        chat.record_copy(other, CopyOutcome::Unavailable, now);
        let (pre_history_generation, _) = chat.record_copy(target, CopyOutcome::Copied, now);
        chat.history(Vec::new(), ChatDefaults::default());
        assert!(
            chat.copy_phases(now).is_empty(),
            "重建历史必须清掉旧目标的反馈"
        );
        let (post_history_generation, phase) = chat.record_copy(target, CopyOutcome::Copied, now);
        assert!(
            post_history_generation > pre_history_generation,
            "换历史后代次仍须单调递增"
        );
        assert_eq!(phase, CopyPhase::Copied);
        assert!(
            !chat.expire_copy(target, pre_history_generation),
            "换历史前的旧计时器不得清掉新反馈"
        );
        assert_eq!(
            chat.copy_phases(now).get(&target).copied(),
            Some(CopyPhase::Copied)
        );
        assert!(chat.expire_copy(target, post_history_generation));
        assert!(chat.copy_phases(now).is_empty());
    }
}
