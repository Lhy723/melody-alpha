//! 原生第一方工作台：工作区 / 会话树、多本地 Agent 对话流与贴底终端。

mod agent_icon;
mod ascii_wordmark;
mod attachments;
mod chat;
mod context_panel;
mod store;
mod view;

pub(crate) use view::{WorkbenchEvent, WorkbenchSidebar, WorkbenchView};
