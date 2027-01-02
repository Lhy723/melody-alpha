//! 原生第一方工作台：工作区 / 会话树、多本地 Agent 对话流与贴底终端。

pub(crate) mod agent_icon;
#[allow(dead_code)]
mod ascii_wordmark;
mod attachments;
mod chat;
mod context_panel;
mod export;
mod find;
mod git_tree;
mod handoff;
mod home;
mod home_composer;
mod home_drop;
mod home_pickup;
mod home_starline;
mod import;
pub(crate) mod light_model;
mod link_preview;
mod markdown_blocks;
mod store;
mod view;
mod workflow;
pub(crate) mod workspace_hover;

pub(crate) use view::{WorkbenchSidebar, WorkbenchView};
