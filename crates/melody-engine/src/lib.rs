//! 本地多 Agent 会话引擎。
//!
//! 这一层只做三件事：把 ACP 子进程会话收敛成一条命令/事件流、把消息与回合写进
//! `agents-db`、把退出清理做干净。它不依赖 GPUI：`EngineRuntime` 在独立后台线程里
//! 跑一个 multi-thread tokio runtime，UI 侧只持有 [`EngineHandle`]（命令发送端 +
//! 事件接收端），因此任何 GPUI 类型都不会跨线程。
//!
//! ```ignore
//! let engine = EngineRuntime::start(EngineConfig::new(db_path, config_dir)).into_handle();
//! engine.send(EngineCmd::ListAgents);
//! // GPUI 侧每个节流周期调用一次：
//! while let Some(event) = engine.poll() { /* 合并进视图状态 */ }
//! ```

mod engine;
mod git;
mod runtime;
mod side_chat;
mod store;
mod swarm;
mod workspace;

pub mod types;

pub use agents_acp::{AgentPreset, CustomAgentSpec, PromptPart, RpcId, StopReason};
pub use agents_db::SessionStatus;
pub use melody_core::side_chat::{
    SideChatEntry, SideChatQueuedItem, SideChatRoute, SideChatStatus, SideChatStep,
    SideChatStepKind, StoredSideChat,
};
pub use melody_core::swarm::{
    SwarmBadgeSummary, SwarmMember, SwarmMemberColorKey, SwarmMemberRole, SwarmMemberState,
    SwarmOverview, SwarmPost, SwarmPostKind, SwarmSnapshot, SwarmSource, SwarmStatus,
    SwarmWorkspaceMode, SwarmWorkstream, DEFAULT_SWARM_CHANNEL,
};
pub use runtime::{EngineConfig, EngineHandle, EngineRuntime};
pub use types::{
    AgentAcpState, AgentDistribution, AgentSummary, AgentUpdate, CommandView, DirEntryView,
    EngineCmd, EngineEvent, FsOutcome, GitBranchView, GitCmd, GitFileView, GitOutcome,
    GitStatusView, GitWorktreeView, OptionChange, PermissionOptionView, PermissionView,
    PlanEntryView, PromptResource, SessionChoice, SessionKey, StoredMessage, ToolCallView,
    ToolDiff, TurnUsage, WorkspaceCmd,
};
pub use workspace::EDITABLE_LIMIT;
