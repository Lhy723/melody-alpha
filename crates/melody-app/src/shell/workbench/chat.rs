//! 单个会话的对话流内存模型。
//!
//! 引擎事件在这里折叠成可直接渲染的块（用户气泡 / 助手正文 + 思考 / 工具卡片），
//! 持久化恢复时同一套块结构从 `agents-db` 的消息重建，因此「重启后看到的」和
//! 「流式过程中看到的」是同一条渲染路径。这里不碰 GPUI 布局，只保留滚动与折叠
//! 这类视图状态。

use std::collections::VecDeque;

use agents_db::SessionStatus;
use gpui_kit::ScrollHandle;
use melody_engine::{PermissionView, RpcId, StoredMessage, ToolCallView, TurnUsage};

/// 对话流里的一块。
pub(super) enum Block {
    /// 用户消息。
    User {
        /// 原文（保留换行）。
        text: String,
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
    /// 是否自动贴底：用户向上滚动后暂停，滚回底部恢复。
    pub stick: bool,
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
            stick: true,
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
        self.blocks.push(Block::User { text });
        self.stick = true;
    }

    /// 流式增量。
    pub fn delta(&mut self, thought: bool, text: &str) {
        let streaming =
            matches!(self.blocks.last(), Some(Block::Assistant(assistant)) if assistant.streaming);
        if !streaming {
            self.blocks
                .push(Block::Assistant(AssistantBlock::streaming()));
        }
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

    /// 工具卡片新增或更新（同一个 id 只保留一张卡）。
    pub fn tool(&mut self, view: ToolCallView) {
        for block in self.blocks.iter_mut() {
            if let Block::Tool { view: known, .. } = block {
                if known.id == view.id {
                    *known = view;
                    return;
                }
            }
        }
        self.blocks.push(Block::Tool {
            view,
            expanded: false,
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

    /// 回合结束：收尾正文、记用量、折叠思考。
    pub fn finished(&mut self, usage: TurnUsage, duration_ms: u64) {
        self.status = SessionStatus::Idle;
        if let Some(Block::Assistant(assistant)) = self.blocks.last_mut() {
            assistant.streaming = false;
            assistant.thinking_open = false;
            assistant.usage = (!usage.is_empty()).then_some(usage);
            assistant.duration_ms = duration_ms;
        }
    }

    /// 用数据库里的消息整体替换对话流。
    pub fn history(&mut self, messages: Vec<StoredMessage>) {
        self.blocks.clear();
        for message in messages {
            if message.is_user() {
                self.blocks.push(Block::User {
                    text: message.content,
                });
                continue;
            }
            let usage =
                (message.input_tokens > 0 || message.output_tokens > 0).then_some(TurnUsage {
                    input_tokens: message.input_tokens,
                    output_tokens: message.output_tokens,
                    ..TurnUsage::default()
                });
            self.blocks.push(Block::Assistant(AssistantBlock {
                text: message.content,
                thinking: message.thinking.unwrap_or_default(),
                thinking_open: false,
                streaming: false,
                usage,
                duration_ms: 0,
            }));
            for tool in message.tools {
                self.blocks.push(Block::Tool {
                    view: tool,
                    expanded: false,
                });
            }
        }
        self.loaded = true;
        self.stick = true;
    }

    /// 引擎提示：续接降级、回合被拒之类，作为一条轻量通知块插进流里。
    pub fn notice(&mut self, text: String) {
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
