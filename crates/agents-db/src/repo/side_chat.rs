//! 独立 Side Chat 仓储（`side_chat_settings` / `side_chat_entries`）。

use rusqlite::{params, Row};

use crate::error::DbResult;
use crate::repo::{execute, query_all, query_optional};
use crate::util::now_ms;
use crate::Db;

/// 每个会话最多保留的侧聊条目数（与 `melody_core::side_chat::SIDE_ENTRIES` 一致）。
const MAX_ENTRIES_PER_SESSION: i64 = 50;

/// `side_chat_entries` 表行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SideChatEntryRow {
    pub id: String,
    pub session_id: String,
    pub question: String,
    pub quote: Option<String>,
    pub agent_id: String,
    pub model: Option<String>,
    pub answered_model: Option<String>,
    pub effort: Option<String>,
    pub route: String,
    pub status: String,
    pub answer: String,
    pub steps_json: String,
    pub steers_json: String,
    pub saw_json: Option<String>,
    pub error: Option<String>,
    pub asked_at: i64,
    pub answered_at: Option<i64>,
}

fn map_entry(row: &Row<'_>) -> DbResult<SideChatEntryRow> {
    Ok(SideChatEntryRow {
        id: row.get(0)?,
        session_id: row.get(1)?,
        question: row.get(2)?,
        quote: row.get(3)?,
        agent_id: row.get(4)?,
        model: row.get(5)?,
        answered_model: row.get(6)?,
        effort: row.get(7)?,
        route: row.get(8)?,
        status: row.get(9)?,
        answer: row.get(10)?,
        steps_json: row.get(11)?,
        steers_json: row.get(12)?,
        saw_json: row.get(13)?,
        error: row.get(14)?,
        asked_at: row.get(15)?,
        answered_at: row.get(16)?,
    })
}

/// Side Chat 持久化仓储。
#[derive(Clone)]
pub struct SideChatRepo {
    db: Db,
}

impl SideChatRepo {
    /// 绑定数据库句柄。
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    /// 读取会话选定的侧聊回答 Agent。
    pub fn answer_agent(&self, session_id: &str) -> DbResult<Option<String>> {
        self.db.with_conn(|conn| {
            query_optional(
                conn,
                "SELECT answer_agent FROM side_chat_settings WHERE session_id = ?1",
                params![session_id],
                |row| Ok(row.get::<_, Option<String>>(0)?),
            )
            .map(Option::flatten)
        })
    }

    /// 保存会话选定的侧聊回答 Agent。
    pub fn set_answer_agent(&self, session_id: &str, agent_id: Option<&str>) -> DbResult<()> {
        self.db.with_conn(|conn| {
            execute(
                conn,
                "INSERT INTO side_chat_settings (session_id, answer_agent, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(session_id) DO UPDATE SET
                     answer_agent = excluded.answer_agent,
                     updated_at = excluded.updated_at",
                params![session_id, agent_id, now_ms()],
            )?;
            Ok(())
        })
    }

    /// 插入或更新一条侧聊记录，并按上限裁掉最旧的历史（对齐 Kettu `SIDE_ENTRIES = 50`）。
    pub fn upsert_entry(&self, entry: &SideChatEntryRow) -> DbResult<()> {
        self.db.with_tx_immediate(|tx| {
            tx.execute(
                "INSERT INTO side_chat_entries
                     (id, session_id, question, quote, agent_id, model, answered_model, effort,
                      route, status, answer, steps_json, steers_json, saw_json, error, asked_at, answered_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
                 ON CONFLICT(id) DO UPDATE SET
                     answered_model = excluded.answered_model,
                     route = excluded.route,
                     status = excluded.status,
                     answer = excluded.answer,
                     steps_json = excluded.steps_json,
                     steers_json = excluded.steers_json,
                     saw_json = excluded.saw_json,
                     error = excluded.error,
                     answered_at = excluded.answered_at",
                params![
                    entry.id,
                    entry.session_id,
                    entry.question,
                    entry.quote,
                    entry.agent_id,
                    entry.model,
                    entry.answered_model,
                    entry.effort,
                    entry.route,
                    entry.status,
                    entry.answer,
                    entry.steps_json,
                    entry.steers_json,
                    entry.saw_json,
                    entry.error,
                    entry.asked_at,
                    entry.answered_at,
                ],
            )?;
            tx.execute(
                "DELETE FROM side_chat_entries
                 WHERE session_id = ?1 AND id NOT IN (
                     SELECT id FROM side_chat_entries
                     WHERE session_id = ?1
                     ORDER BY asked_at DESC, rowid DESC
                     LIMIT ?2
                 )",
                params![entry.session_id, MAX_ENTRIES_PER_SESSION],
            )?;
            Ok(())
        })
    }

    /// 列出指定会话的侧聊记录（按 `asked_at` 升序）。
    pub fn list_entries(&self, session_id: &str) -> DbResult<Vec<SideChatEntryRow>> {
        self.db.with_conn(|conn| {
            query_all(
                conn,
                "SELECT id, session_id, question, quote, agent_id, model, answered_model, effort,
                        route, status, answer, steps_json, steers_json, saw_json, error, asked_at, answered_at
                 FROM side_chat_entries
                 WHERE session_id = ?1
                 ORDER BY asked_at ASC, rowid ASC",
                params![session_id],
                map_entry,
            )
        })
    }

    /// 启动恢复：将进程中断遗留的 `answering` 状态置为 `stopped`。
    pub fn recover_interrupted(&self) -> DbResult<usize> {
        self.db.with_conn(|conn| {
            execute(
                conn,
                "UPDATE side_chat_entries
                 SET status = 'stopped', answered_at = COALESCE(answered_at, ?1)
                 WHERE status = 'answering'",
                params![now_ms()],
            )
        })
    }

    /// 删除指定会话的全部侧聊记录。
    pub fn clear_session(&self, session_id: &str) -> DbResult<usize> {
        self.db.with_conn(|conn| {
            execute(
                conn,
                "DELETE FROM side_chat_entries WHERE session_id = ?1",
                params![session_id],
            )
        })
    }
}
