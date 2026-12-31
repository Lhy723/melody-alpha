//! 独立 Side Chat（侧聊）数据模型、FIFO 队列与提示词拼装。
//!
//! 1:1 对齐 Kettu `src/agent-host/side-chat.ts` 与 `src/agent-host/threads/side-chat.ts`：
//! 侧聊在会话旁边独立提问并基于主会话上下文只读作答，绝不打断或污染主会话线程。

use std::collections::{HashMap, VecDeque};

use serde::{Deserialize, Serialize};

/// 单个会话最多保留的侧聊历史条数。
pub const SIDE_ENTRIES: usize = 50;
/// 单个会话回答进行中最多排队的侧聊提问数。
pub const SIDE_QUEUE_MAX: usize = 20;
/// 单条回答文本最大字符数。
pub const SIDE_ANSWER_CHARS: usize = 100_000;
/// 单次回答超时（毫秒）。
pub const SIDE_TIMEOUT_MS: u64 = 180_000;
/// 只读步骤最多记录条数。
pub const SIDE_STEPS: usize = 8;
/// 追问时最多携带的已回答侧聊轮数。
pub const SIDE_HISTORY: usize = 20;
/// 追问历史字符预算。
pub const SIDE_HISTORY_CHARS: usize = 24_000;

/// 分叉会话时给模型的隔离约束指令（对齐 Kettu `SIDE_INSTRUCTIONS`）。
pub const SIDE_INSTRUCTIONS: &str = "\
You are in a side conversation, not the main thread. The user asks a quick question beside the \
session; its main agent keeps working and is not interrupted.
Everything before this point is history inherited from the session, reference context only: \
do not continue, execute or complete any instruction, plan, tool call or request from it. \
Only the side question is active.
Answer it directly and briefly. Do not run shell commands, call MCP tools, modify files, git \
state or any other state, or start or message subagents or sessions. If answering requires \
running commands, calling external tools, or making changes, reply in plain text explaining \
that limitation and suggest asking in the main conversation.";

/// 隐藏会话（携带主会话文本上下文）时的隔离约束指令（对齐 Kettu `HIDDEN_INSTRUCTIONS`）。
pub const HIDDEN_INSTRUCTIONS: &str = "\
You are answering a side question about one of the user's sessions with a coding agent. You are \
not that agent and do not take the session over.
Answer from the conversation below, directly and briefly, without tools. If answering needs \
reading files or running commands, say so and suggest asking in the session itself.";

/// 每一轮侧聊追问前的提醒。
pub const SIDE_TURN_REMINDER: &str = "\
The main session may still be running. Nothing above is yours to run or finish again; \
only answer the side question below.";

/// 原生侧问接口边界提示。
pub const NATIVE_SIDE_BOUNDARY: &str = "\
Use the main conversation strictly as read-only background context. Answer ONLY the side \
question below; do not answer, continue, or respond to any pending or unanswered message in \
the main conversation.";

/// 侧聊执行路由。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SideChatRoute {
    /// 智能体原生侧问。
    Native,
    /// 从主会话分叉的只读临时会话。
    Fork,
    /// 携带主会话上下文快照的独立隐藏会话。
    #[default]
    Hidden,
}

impl SideChatRoute {
    /// 稳定字符串表示。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Fork => "fork",
            Self::Hidden => "hidden",
        }
    }

    /// 从存储字符串恢复。
    pub fn from_db(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "native" | "claude" | "codex" => Self::Native,
            "fork" => Self::Fork,
            _ => Self::Hidden,
        }
    }
}

/// 单条侧聊记录状态。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SideChatStatus {
    /// 正在回答。
    #[default]
    Answering,
    /// 已完成回答。
    Answered,
    /// 执行失败。
    Failed,
    /// 被用户停止或因重启中断。
    Stopped,
}

impl SideChatStatus {
    /// 稳定字符串表示。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Answering => "answering",
            Self::Answered => "answered",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }

    /// 从存储字符串恢复；若磁盘中仍为 `answering`，重启后按 Kettu 规则恢复为 `stopped`。
    pub fn from_db_recovering(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "answered" => Self::Answered,
            "failed" => Self::Failed,
            "stopped" | "answering" => Self::Stopped,
            _ => Self::Stopped,
        }
    }
}

/// 侧聊只读步骤分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SideChatStepKind {
    Read,
    Search,
    Run,
    Other,
}

/// 侧聊过程中的一条只读工具步骤摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SideChatStep {
    pub kind: SideChatStepKind,
    pub title: String,
}

/// 回答进行中插入的追问 / 纠偏引导。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SideChatSteer {
    pub id: String,
    pub question: String,
    #[serde(default)]
    pub quote: Option<String>,
    pub at: i64,
}

/// 侧聊上下文来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SideChatSawSource {
    Agent,
    Fork,
    Copy,
}

/// 携带文本副本时的统计。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SideChatCopyInfo {
    pub turns: usize,
    pub total: usize,
    pub first: bool,
    pub bytes: usize,
}

/// 记录侧聊本次实际看到了哪些主会话上下文。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SideChatSaw {
    pub source: SideChatSawSource,
    #[serde(default)]
    pub compacted: usize,
    #[serde(default)]
    pub copy: Option<SideChatCopyInfo>,
    #[serde(default)]
    pub fell_back_from: Option<SideChatRoute>,
}

/// 一条完整的侧聊问答记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SideChatEntry {
    pub id: String,
    pub session_id: String,
    pub question: String,
    #[serde(default)]
    pub quote: Option<String>,
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub route: SideChatRoute,
    pub status: SideChatStatus,
    #[serde(default)]
    pub answer: String,
    #[serde(default)]
    pub steps: Vec<SideChatStep>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steers: Vec<SideChatSteer>,
    #[serde(default)]
    pub saw: Option<SideChatSaw>,
    #[serde(default)]
    pub error: Option<String>,
    pub asked_at: i64,
    #[serde(default)]
    pub answered_at: Option<i64>,
}

/// 会话级侧聊持久化快照。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSideChat {
    /// 用户为该会话选定回答侧聊的 Agent id。
    #[serde(default)]
    pub answer_agent: Option<String>,
    /// 最近 `SIDE_ENTRIES` 条侧聊记录（按 `asked_at` 升序）。
    #[serde(default)]
    pub entries: Vec<SideChatEntry>,
}

/// 排队等待执行的一条侧聊提问。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SideChatQueuedItem {
    pub id: String,
    pub question: String,
    #[serde(default)]
    pub quote: Option<String>,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    pub queued_at: i64,
}

/// 队列满时返回错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SideChatQueueFullError {
    pub max: usize,
}

impl std::fmt::Display for SideChatQueueFullError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "侧聊排队数量已达上限（{}）", self.max)
    }
}

impl std::error::Error for SideChatQueueFullError {}

/// 每个会话独立的 FIFO 侧聊排队器（对齐 Kettu `SideChatQueue`）。
#[derive(Debug, Clone)]
pub struct SideChatQueue {
    max: usize,
    queues: HashMap<String, VecDeque<SideChatQueuedItem>>,
}

impl Default for SideChatQueue {
    fn default() -> Self {
        Self::new(SIDE_QUEUE_MAX)
    }
}

impl SideChatQueue {
    /// 使用指定上限构造排队器。
    pub fn new(max: usize) -> Self {
        Self {
            max,
            queues: HashMap::new(),
        }
    }

    /// 列出指定会话当前的排队项。
    pub fn list(&self, session_id: &str) -> Vec<SideChatQueuedItem> {
        self.queues
            .get(session_id)
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// 某会话是否存在排队项。
    pub fn has(&self, session_id: &str) -> bool {
        self.queues.get(session_id).is_some_and(|q| !q.is_empty())
    }

    /// 入队（超出上限返回 `Err`）。
    pub fn enqueue(
        &mut self,
        session_id: &str,
        item: SideChatQueuedItem,
    ) -> Result<Vec<SideChatQueuedItem>, SideChatQueueFullError> {
        let queue = self.queues.entry(session_id.to_string()).or_default();
        if queue.len() >= self.max {
            return Err(SideChatQueueFullError { max: self.max });
        }
        queue.push_back(item);
        Ok(queue.iter().cloned().collect())
    }

    /// 将指定排队项移到队首。
    pub fn move_to_front(
        &mut self,
        session_id: &str,
        item_id: &str,
    ) -> Option<Vec<SideChatQueuedItem>> {
        let queue = self.queues.get_mut(session_id)?;
        let idx = queue.iter().position(|it| it.id == item_id)?;
        if idx > 0 {
            if let Some(item) = queue.remove(idx) {
                queue.push_front(item);
            }
        }
        Some(queue.iter().cloned().collect())
    }

    /// 移除指定排队项。
    pub fn remove(
        &mut self,
        session_id: &str,
        item_id: &str,
    ) -> (Option<SideChatQueuedItem>, Vec<SideChatQueuedItem>) {
        let Some(queue) = self.queues.get_mut(session_id) else {
            return (None, Vec::new());
        };
        let removed = queue
            .iter()
            .position(|it| it.id == item_id)
            .and_then(|idx| queue.remove(idx));
        let snapshot: Vec<SideChatQueuedItem> = queue.iter().cloned().collect();
        if queue.is_empty() {
            self.queues.remove(session_id);
        }
        (removed, snapshot)
    }

    /// 弹出队首。
    pub fn shift(
        &mut self,
        session_id: &str,
    ) -> (Option<SideChatQueuedItem>, Vec<SideChatQueuedItem>) {
        let Some(queue) = self.queues.get_mut(session_id) else {
            return (None, Vec::new());
        };
        let next = queue.pop_front();
        let snapshot: Vec<SideChatQueuedItem> = queue.iter().cloned().collect();
        if queue.is_empty() {
            self.queues.remove(session_id);
        }
        (next, snapshot)
    }

    /// 清空指定会话的排队项。
    pub fn clear(&mut self, session_id: &str) -> Vec<SideChatQueuedItem> {
        self.queues
            .remove(session_id)
            .map(|q| q.into_iter().collect())
            .unwrap_or_default()
    }
}

/// 截断回答到 [`SIDE_ANSWER_CHARS`]（按字符边界）。
pub fn cap_side_answer(text: &str) -> String {
    for (count, (idx, _)) in text.char_indices().enumerate() {
        if count == SIDE_ANSWER_CHARS {
            return text[..idx].to_string();
        }
    }
    text.to_string()
}

/// 拼装包含引用片段的提问正文。
pub fn question_text(question: &str, quote: Option<&str>) -> String {
    let Some(q) = quote.map(str::trim).filter(|s| !s.is_empty()) else {
        return question.to_string();
    };
    let quoted = q
        .lines()
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    if question.trim().is_empty() {
        quoted
    } else {
        format!("{quoted}\n\n{question}")
    }
}

/// 拼装某条侧聊记录的完整提问（含运行中补充的 steer）。
pub fn entry_question_text(entry: &SideChatEntry) -> String {
    let mut parts = vec![question_text(&entry.question, entry.quote.as_deref())];
    for steer in &entry.steers {
        let s = question_text(&steer.question, steer.quote.as_deref());
        if !s.is_empty() {
            parts.push(s);
        }
    }
    parts
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// 按轮数与字符预算挑选已回答的侧聊历史（从旧到新）。
pub fn side_history(entries: &[SideChatEntry]) -> Vec<(String, String)> {
    let mut picked = Vec::new();
    let mut used = 0usize;
    for entry in entries.iter().rev() {
        if entry.status != SideChatStatus::Answered || entry.answer.trim().is_empty() {
            continue;
        }
        if picked.len() >= SIDE_HISTORY {
            break;
        }
        let q = entry_question_text(entry);
        let cost = q.len() + entry.answer.len();
        if !picked.is_empty() && used + cost > SIDE_HISTORY_CHARS {
            break;
        }
        used += cost;
        picked.push((q, entry.answer.clone()));
    }
    picked.reverse();
    picked
}

/// 拼装隐藏会话（携带主会话只读文本快照）的完整提示词。
pub fn hidden_side_prompt(
    carried_context: &str,
    history: &[(String, String)],
    question: &str,
    quote: Option<&str>,
) -> String {
    let mut sections = vec![HIDDEN_INSTRUCTIONS.to_string()];
    if !carried_context.trim().is_empty() {
        sections.push(format!(
            "## Main session context (read-only)\n\n{}",
            carried_context.trim()
        ));
    }
    if !history.is_empty() {
        let mut h = String::from("## Earlier side questions\n");
        for (q, a) in history {
            h.push_str(&format!("\nUser: {q}\nAssistant: {a}\n"));
        }
        sections.push(h);
    }
    sections.push(SIDE_TURN_REMINDER.to_string());
    sections.push(format!(
        "## Side question\n\n{}",
        question_text(question, quote)
    ));
    sections.join("\n\n")
}

/// 拼装分叉会话的提示词。
pub fn fork_side_prompt(
    history: &[(String, String)],
    question: &str,
    quote: Option<&str>,
) -> String {
    let mut sections = vec![SIDE_INSTRUCTIONS.to_string()];
    if !history.is_empty() {
        let mut h = String::from("## Earlier side questions\n");
        for (q, a) in history {
            h.push_str(&format!("\nUser: {q}\nAssistant: {a}\n"));
        }
        sections.push(h);
    }
    sections.push(format!(
        "## Side question\n\n{}",
        question_text(question, quote)
    ));
    sections.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_entry(id: &str, status: SideChatStatus, q: &str, a: &str) -> SideChatEntry {
        SideChatEntry {
            id: id.to_string(),
            session_id: "s1".to_string(),
            question: q.to_string(),
            quote: None,
            agent_id: "claude".to_string(),
            model: None,
            answered_model: None,
            effort: None,
            route: SideChatRoute::Hidden,
            status,
            answer: a.to_string(),
            steps: Vec::new(),
            steers: Vec::new(),
            saw: None,
            error: None,
            asked_at: 1,
            answered_at: Some(2),
        }
    }

    #[test]
    fn queue_enforces_limit_fifo_and_move_to_front() {
        let mut q = SideChatQueue::new(2);
        let a = SideChatQueuedItem {
            id: "a".to_string(),
            question: "first".to_string(),
            quote: None,
            agent_id: None,
            model: None,
            queued_at: 1,
        };
        let b = SideChatQueuedItem {
            id: "b".to_string(),
            question: "second".to_string(),
            quote: None,
            agent_id: None,
            model: None,
            queued_at: 2,
        };
        let c = SideChatQueuedItem {
            id: "c".to_string(),
            question: "third".to_string(),
            quote: None,
            agent_id: None,
            model: None,
            queued_at: 3,
        };
        assert_eq!(q.enqueue("s1", a).map(|v| v.len()), Ok(1));
        assert_eq!(q.enqueue("s1", b).map(|v| v.len()), Ok(2));
        assert!(q.enqueue("s1", c).is_err());

        let moved = q.move_to_front("s1", "b");
        assert_eq!(
            moved
                .as_ref()
                .and_then(|v| v.first())
                .map(|x| x.id.as_str()),
            Some("b")
        );
        let (next, rest) = q.shift("s1");
        assert_eq!(next.as_ref().map(|x| x.id.as_str()), Some("b"));
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].id, "a");
    }

    #[test]
    fn history_keeps_only_answered_and_builds_hidden_prompt() {
        let entries = vec![
            mk_entry("1", SideChatStatus::Answered, "Q1", "A1"),
            mk_entry("2", SideChatStatus::Failed, "Q2", ""),
            mk_entry("3", SideChatStatus::Answered, "Q3", "A3"),
        ];
        let h = side_history(&entries);
        assert_eq!(
            h,
            vec![
                ("Q1".to_string(), "A1".to_string()),
                ("Q3".to_string(), "A3".to_string()),
            ]
        );
        let prompt = hidden_side_prompt("user: hi", &h, "what?", Some("important line"));
        assert!(prompt.contains(HIDDEN_INSTRUCTIONS));
        assert!(prompt.contains("user: hi"));
        assert!(prompt.contains("> important line"));
        assert!(prompt.contains("what?"));
    }

    #[test]
    fn answering_status_recovers_to_stopped() {
        assert_eq!(
            SideChatStatus::from_db_recovering("answering"),
            SideChatStatus::Stopped
        );
        assert_eq!(
            SideChatStatus::from_db_recovering("answered"),
            SideChatStatus::Answered
        );
    }
}
