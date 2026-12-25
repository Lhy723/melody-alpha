//! 单个会话的对话流内存模型。
//!
//! 引擎事件在这里折叠成可直接渲染的块（用户气泡 / 助手正文 + 思考 / 工具卡片），
//! 持久化恢复时同一套块结构从 `agents-db` 的消息重建，因此「重启后看到的」和
//! 「流式过程中看到的」是同一条渲染路径。这里不碰 GPUI 布局，只保留滚动与折叠
//! 这类视图状态。

use std::collections::VecDeque;

use agents_db::SessionStatus;
use gpui_kit::ScrollHandle;
use melody_engine::{
    CommandView, PermissionView, PlanEntryView, RpcId, StoredMessage, ToolCallView, TurnUsage,
};

use crate::motion::{PresenceTransition, DURATION_STANDARD};

/// 离底超过这个像素距离才显示「跳到最新」按钮，避免轻微滚动就闪烁。
pub(super) const JUMP_VISIBLE_THRESHOLD: f32 = 24.0;

/// 对话流当前是否滚离底部（`offset` 与 `max_offset` 都是 GPUI 的负向偏移）。
///
/// 贴底时 `max + offset ≈ 0`；向上滚后 `max + offset` 是距离底部的像素数。
/// 没有滚动行程（`max == 0`）时始终贴底，不显示按钮。
pub(super) fn scrolled_away_from_bottom(offset: f32, max: f32) -> bool {
    max > 0.0 && max + offset > JUMP_VISIBLE_THRESHOLD
}

/// 折叠默认值：来自设置页「对话」，只影响新建块，不改已展开的块。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct ChatDefaults {
    /// 历史里的思考块是否默认展开。
    pub thinking_expanded: bool,
    /// 工具卡片是否默认展开。
    pub tool_expanded: bool,
}

/// 对话流里的一块。
pub(super) enum Block {
    /// 用户消息。
    User {
        /// 原文（保留换行）。
        text: String,
        /// 数据库消息 id（历史块才有；实时块落库前为 `None`）。
        message_id: Option<String>,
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
        }
    }
}

/// 一个会话的对话流状态。
pub(super) struct ChatState {
    /// 渲染顺序即到达顺序。
    pub blocks: Vec<Block>,
    /// 待审批队列（队首是正在等待的那张卡）。
    pub permissions: VecDeque<PermissionView>,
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
        }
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
            if let Block::Tool { view: known, .. } = block {
                if known.id == view.id {
                    *known = view;
                    return;
                }
            }
        }
        self.mark_new_content();
        self.blocks.push(Block::Tool {
            view,
            expanded: defaults.tool_expanded,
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

    /// 回合结束：收尾正文、记用量、按默认值折叠 / 保留思考。
    pub fn finished(&mut self, usage: TurnUsage, duration_ms: u64, defaults: ChatDefaults) {
        self.status = SessionStatus::Idle;
        self.mark_new_content();
        if let Some(Block::Assistant(assistant)) = self.blocks.last_mut() {
            assistant.streaming = false;
            assistant.thinking_open = defaults.thinking_expanded;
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
        for message in messages {
            if message.is_user() {
                self.blocks.push(Block::User {
                    text: message.content,
                    message_id: Some(message.id),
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
            }));
            for tool in message.tools {
                self.blocks.push(Block::Tool {
                    view: tool,
                    expanded: defaults.tool_expanded,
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
                tool_expanded: false,
            },
        );
        let Block::Assistant(assistant) = &chat.blocks[0] else {
            panic!("块类型被改写");
        };
        assert!(assistant.thinking_open, "默认展开时回合结束不收起");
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
        }));
        chat.blocks.push(Block::Assistant(AssistantBlock {
            text: "最终答案".to_string(),
            thinking: String::new(),
            thinking_open: false,
            streaming: false,
            usage: None,
            duration_ms: 0,
            message_id: None,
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
}
