//! `agents-db` 读写封装。
//!
//! SQLite 写操作一律走 `spawn_blocking`：引擎线程跑的是 tokio multi-thread
//! runtime，绝不能让一次 `fsync` 卡住整个 worker。

use agents_db::{Db, Message, MessageRepo, MessageRole, SessionRepo, TokenUsage, TokenUsageRepo};

use crate::types::{StoredMessage, ToolCallView};

/// 写入一条用户消息。
pub(crate) async fn insert_user(db: Db, session_id: &str, text: &str) -> Result<(), String> {
    let session_id = session_id.to_string();
    let text = text.to_string();
    blocking(move || {
        MessageRepo::new(db).insert(&Message::new(session_id, MessageRole::User, text))
    })
    .await
}

/// 写入一条助手消息；若携带真实 token 用量，幂等同步写入 `token_usage` 表。
pub(crate) async fn insert_assistant(db: Db, message: Message) -> Result<(), String> {
    blocking(move || {
        MessageRepo::new(db.clone()).insert(&message)?;
        if message.input_tokens > 0 || message.output_tokens > 0 || message.cache_read_tokens > 0 {
            let session = SessionRepo::new(db.clone()).get(&message.session_id)?;
            let usage = TokenUsage {
                id: format!("msg:{}", message.id),
                date: message.created_at,
                workspace_id: session.as_ref().map(|s| s.workspace_id.clone()),
                agent_id: session.as_ref().map(|s| s.agent_id.clone()),
                model: session.as_ref().and_then(|s| s.model.clone()),
                session_id: Some(message.session_id.clone()),
                input_tokens: message.input_tokens.max(0),
                output_tokens: message.output_tokens.max(0),
                cache_read: message.cache_read_tokens.max(0),
                cache_write: 0,
                estimated_cost_usd: 0.0,
            };
            TokenUsageRepo::new(db).insert_or_ignore(&usage)?;
        }
        Ok(())
    })
    .await
}

/// 读取最近的历史消息（时间升序）。
pub(crate) async fn history(
    db: Db,
    session_id: &str,
    limit: i64,
) -> Result<Vec<StoredMessage>, String> {
    let session_id = session_id.to_string();
    blocking(move || {
        MessageRepo::new(db)
            .list_recent(&session_id, limit)
            .map(|messages| messages.into_iter().map(stored).collect())
    })
    .await
}

/// 记录 ACP 会话 id（重启后续接用）。
pub(crate) async fn set_acp_session(
    db: Db,
    session_id: &str,
    acp_session_id: &str,
) -> Result<(), String> {
    let session_id = session_id.to_string();
    let acp_session_id = acp_session_id.to_string();
    blocking(move || {
        SessionRepo::new(db)
            .set_acp_session_id(&session_id, Some(&acp_session_id))
            .map(|_| ())
    })
    .await
}

async fn blocking<T, F>(work: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> agents_db::DbResult<T> + Send + 'static,
{
    tokio::task::spawn_blocking(move || work().map_err(|error| error.to_string()))
        .await
        .map_err(|error| format!("数据库任务失败：{error}"))?
}

fn stored(message: Message) -> StoredMessage {
    let tools = message
        .tool_calls_json
        .as_deref()
        .and_then(|json| serde_json::from_str::<Vec<ToolCallView>>(json).ok())
        .unwrap_or_default();
    StoredMessage {
        id: message.id,
        role: role_str(message.role).to_string(),
        content: message.content_md,
        thinking: message.thinking_md.filter(|text| !text.trim().is_empty()),
        tools,
        input_tokens: message.input_tokens.max(0) as u64,
        output_tokens: message.output_tokens.max(0) as u64,
        created_at: message.created_at,
    }
}

fn role_str(role: MessageRole) -> &'static str {
    match role {
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::System => "system",
        MessageRole::Tool => "tool",
    }
}
