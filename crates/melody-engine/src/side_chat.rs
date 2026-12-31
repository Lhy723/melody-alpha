//! 独立 Side Chat 执行引擎：隔离的临时 ACP 会话 + FIFO 排队 + 只读主会话上下文。
//!
//! 严格对齐 Kettu `src/agent-host/side-chat.ts`：
//! - 侧聊运行在独立的临时 `AcpClient` 中，**不注入 MCP Bridge**，不碰主会话槽；
//! - 停止或失败绝不打断主会话；
//! - 每会话一条 FIFO 队列（上限 `SIDE_QUEUE_MAX`）；
//! - 全量记录持久化到 `agents-db`（`side_chat_entries` / `side_chat_settings`），
//!   重启时遗留的 `answering` 条目自动恢复为 `stopped`。

use std::path::PathBuf;
use std::time::Duration;

use agents_acp::{AcpClient, AgentPreset, PromptPart, SessionConfig, SessionEvent};
use agents_db::{now_ms, Db, MessageRepo, SideChatEntryRow, SideChatRepo};
use melody_core::side_chat::{
    cap_side_answer, hidden_side_prompt, side_history, SideChatCopyInfo, SideChatEntry,
    SideChatRoute, SideChatSaw, SideChatSawSource, SideChatStatus, SideChatStep, SideChatStepKind,
    StoredSideChat, SIDE_STEPS, SIDE_TIMEOUT_MS,
};
use tokio::sync::mpsc::UnboundedSender;

use crate::types::EngineEvent;

/// 从主会话抽取给侧聊的只读文本上下文最大字节数。
const CARRIED_CONTEXT_MAX_BYTES: usize = 32 * 1024;
/// 最多携带的主会话历史消息条数。
const CARRIED_MESSAGE_LIMIT: i64 = 40;

/// 侧聊流式增量推送节流间隔。
const DELTA_FLUSH_INTERVAL: Duration = Duration::from_millis(60);

/// 构建主会话的只读文本上下文快照（对齐 Kettu `CarriedContext`）。
pub fn build_carried_context(db: &Db, session_id: &str) -> (String, SideChatCopyInfo) {
    let messages = MessageRepo::new(db.clone())
        .list_recent(session_id, CARRIED_MESSAGE_LIMIT)
        .unwrap_or_default();
    let total = messages.len();
    if total == 0 {
        return (
            String::new(),
            SideChatCopyInfo {
                turns: 0,
                total: 0,
                first: false,
                bytes: 0,
            },
        );
    }
    let mut chunks = Vec::new();
    let mut bytes = 0usize;
    let mut picked = 0usize;
    for msg in messages.iter().rev() {
        let role = msg.role.as_str();
        let body = msg.content_md.trim();
        if body.is_empty() {
            continue;
        }
        let line = format!("[{role}]\n{body}");
        if picked > 0 && bytes + line.len() > CARRIED_CONTEXT_MAX_BYTES {
            break;
        }
        bytes += line.len();
        picked += 1;
        chunks.push(line);
    }
    chunks.reverse();
    let first = picked == total;
    (
        chunks.join("\n\n"),
        SideChatCopyInfo {
            turns: picked,
            total,
            first,
            bytes,
        },
    )
}

/// 将数据库行恢复为 `SideChatEntry`（损坏的 JSON 字段安全降级为空）。
pub fn row_to_entry(row: SideChatEntryRow) -> SideChatEntry {
    SideChatEntry {
        id: row.id,
        session_id: row.session_id,
        question: row.question,
        quote: row.quote,
        agent_id: row.agent_id,
        model: row.model,
        answered_model: row.answered_model,
        effort: row.effort,
        route: SideChatRoute::from_db(&row.route),
        status: SideChatStatus::from_db_recovering(&row.status),
        answer: row.answer,
        steps: serde_json::from_str(&row.steps_json).unwrap_or_default(),
        steers: serde_json::from_str(&row.steers_json).unwrap_or_default(),
        saw: row
            .saw_json
            .as_deref()
            .and_then(|raw| serde_json::from_str(raw).ok()),
        error: row.error,
        asked_at: row.asked_at,
        answered_at: row.answered_at,
    }
}

/// 将 `SideChatEntry` 转换为数据库行。
pub fn entry_to_row(entry: &SideChatEntry) -> SideChatEntryRow {
    SideChatEntryRow {
        id: entry.id.clone(),
        session_id: entry.session_id.clone(),
        question: entry.question.clone(),
        quote: entry.quote.clone(),
        agent_id: entry.agent_id.clone(),
        model: entry.model.clone(),
        answered_model: entry.answered_model.clone(),
        effort: entry.effort.clone(),
        route: entry.route.as_str().to_string(),
        status: entry.status.as_str().to_string(),
        answer: entry.answer.clone(),
        steps_json: serde_json::to_string(&entry.steps).unwrap_or_else(|_| "[]".to_string()),
        steers_json: serde_json::to_string(&entry.steers).unwrap_or_else(|_| "[]".to_string()),
        saw_json: entry
            .saw
            .as_ref()
            .and_then(|s| serde_json::to_string(s).ok()),
        error: entry.error.clone(),
        asked_at: entry.asked_at,
        answered_at: entry.answered_at,
    }
}

/// 从 `agents-db` 加载某会话完整的侧聊记录。
pub fn load_stored_side_chat(db: &Db, session_id: &str) -> StoredSideChat {
    let repo = SideChatRepo::new(db.clone());
    let answer_agent = repo.answer_agent(session_id).ok().flatten();
    let entries = repo
        .list_entries(session_id)
        .unwrap_or_default()
        .into_iter()
        .map(row_to_entry)
        .collect();
    StoredSideChat {
        answer_agent,
        entries,
    }
}

/// 根据工具名推导侧聊步骤分类。
fn classify_step(title: &str) -> SideChatStepKind {
    let lower = title.to_ascii_lowercase();
    if lower.contains("read") || lower.contains("view") || lower.contains("cat") {
        SideChatStepKind::Read
    } else if lower.contains("search") || lower.contains("grep") || lower.contains("find") {
        SideChatStepKind::Search
    } else if lower.contains("run") || lower.contains("exec") || lower.contains("bash") {
        SideChatStepKind::Run
    } else {
        SideChatStepKind::Other
    }
}

/// 一次侧聊运行请求的全部参数。
pub struct SideChatRunRequest {
    pub db: Db,
    pub config_dir: PathBuf,
    pub preset: AgentPreset,
    pub workspace: PathBuf,
    pub entry: SideChatEntry,
    pub history_entries: Vec<SideChatEntry>,
    pub events: UnboundedSender<EngineEvent>,
    pub cancel_rx: tokio::sync::oneshot::Receiver<()>,
}

/// 执行单次独立 Side Chat 问答，完成后通知引擎事件通道并清理临时 ACP 子进程。
pub async fn run_side_chat_turn(req: SideChatRunRequest) -> SideChatEntry {
    let SideChatRunRequest {
        db,
        config_dir,
        preset,
        workspace,
        mut entry,
        history_entries,
        events,
        mut cancel_rx,
    } = req;

    let session_id = entry.session_id.clone();
    let entry_id = entry.id.clone();
    let (carried, copy_info) = build_carried_context(&db, &session_id);
    entry.saw = Some(SideChatSaw {
        source: SideChatSawSource::Copy,
        compacted: 0,
        copy: Some(copy_info),
        fell_back_from: None,
    });
    let _ = SideChatRepo::new(db.clone()).upsert_entry(&entry_to_row(&entry));
    let _ = events.send(EngineEvent::SideChatEntryUpdated {
        session_id: session_id.clone(),
        entry: entry.clone(),
    });

    let history = side_history(&history_entries);
    let prompt_text =
        hidden_side_prompt(&carried, &history, &entry.question, entry.quote.as_deref());

    let mut config = SessionConfig::new(preset, workspace)
        .with_config_dir(config_dir)
        .with_handshake_timeout(Duration::from_secs(30));
    if let Some(model) = entry.model.clone() {
        config = config.with_model(model);
    }
    if let Some(effort) = entry.effort.clone() {
        config = config.with_effort(effort);
    }
    // 刻意不注入任何 MCP Bridge / 工具 server，确保侧聊只读、不碰主会话状态。

    let spawned = tokio::select! {
        _ = &mut cancel_rx => {
            entry.status = SideChatStatus::Stopped;
            entry.answered_at = Some(now_ms());
            let _ = SideChatRepo::new(db).upsert_entry(&entry_to_row(&entry));
            return entry;
        }
        res = tokio::time::timeout(Duration::from_secs(45), AcpClient::spawn(config)) => res,
    };

    let (client, mut handle) = match spawned {
        Ok(Ok(pair)) => pair,
        Ok(Err(err)) => {
            entry.status = SideChatStatus::Failed;
            entry.error = Some(format!("启动侧聊 Agent 失败：{err}"));
            entry.answered_at = Some(now_ms());
            let _ = SideChatRepo::new(db).upsert_entry(&entry_to_row(&entry));
            return entry;
        }
        Err(_) => {
            entry.status = SideChatStatus::Failed;
            entry.error = Some("启动侧聊 Agent 超时".to_string());
            entry.answered_at = Some(now_ms());
            let _ = SideChatRepo::new(db).upsert_entry(&entry_to_row(&entry));
            return entry;
        }
    };

    if let Some(models) = client.session_models() {
        if !models.current_model_id.is_empty() {
            entry.answered_model = Some(models.current_model_id);
        }
    }

    let prompt_fut = client.prompt(vec![PromptPart::Text(prompt_text)]);
    tokio::pin!(prompt_fut);
    let timeout = tokio::time::sleep(Duration::from_millis(SIDE_TIMEOUT_MS));
    tokio::pin!(timeout);
    let mut flush = tokio::time::interval(DELTA_FLUSH_INTERVAL);
    flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut dirty = false;
    let mut cancelled = false;
    let mut timed_out = false;
    let mut prompt_error: Option<String> = None;

    loop {
        tokio::select! {
            _ = &mut cancel_rx => {
                cancelled = true;
                let _ = client.cancel().await;
                break;
            }
            _ = &mut timeout => {
                timed_out = true;
                let _ = client.cancel().await;
                break;
            }
            _ = flush.tick() => {
                if dirty {
                    dirty = false;
                    let _ = events.send(EngineEvent::SideChatEntryUpdated {
                        session_id: session_id.clone(),
                        entry: entry.clone(),
                    });
                }
            }
            Some(ev) = handle.events.recv() => {
                match ev {
                    SessionEvent::ContentDelta { text, .. } => {
                        if !text.is_empty() {
                            entry.answer.push_str(&text);
                            entry.answer = cap_side_answer(&entry.answer);
                            dirty = true;
                        }
                    }
                    SessionEvent::ToolCall { tool_call } => {
                        if entry.steps.len() < SIDE_STEPS {
                            entry.steps.push(SideChatStep {
                                kind: classify_step(&tool_call.title),
                                title: tool_call.title,
                            });
                            dirty = true;
                        }
                    }
                    SessionEvent::PermissionRequest { .. } | SessionEvent::QuestionRequest { .. } => {
                        // 侧聊严格只读：若模型意外请求工具审批，直接取消该轮并提示去主会话。
                        prompt_error = Some("该问题需要工具权限，请在主会话中提问".to_string());
                        let _ = client.cancel().await;
                        break;
                    }
                    _ => {}
                }
            }
            res = &mut prompt_fut => {
                if let Err(err) = res {
                    prompt_error = Some(err.to_string());
                }
                break;
            }
        }
    }

    // 清空临时通道里残余文本。
    while let Ok(SessionEvent::ContentDelta { text, .. }) = handle.events.try_recv() {
        if !text.is_empty() {
            entry.answer.push_str(&text);
            entry.answer = cap_side_answer(&entry.answer);
        }
    }

    let _ = tokio::time::timeout(Duration::from_secs(3), client.shutdown()).await;

    entry.answered_at = Some(now_ms());
    if cancelled {
        entry.status = SideChatStatus::Stopped;
    } else if timed_out {
        entry.status = SideChatStatus::Failed;
        entry.error = Some("侧聊回答超时（180 秒）".to_string());
    } else if let Some(err) = prompt_error {
        entry.status = SideChatStatus::Failed;
        entry.error = Some(err);
    } else {
        entry.status = SideChatStatus::Answered;
    }

    let _ = SideChatRepo::new(db).upsert_entry(&entry_to_row(&entry));
    let _ = events.send(EngineEvent::SideChatEntryUpdated {
        session_id,
        entry: entry.clone(),
    });
    let _ = entry_id;
    entry
}
