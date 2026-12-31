//! Swarm 共享消息板仓储（`swarm_boards` / `swarm_members` / `swarm_posts`）。

use rusqlite::{params, Row};

use crate::error::DbResult;
use crate::repo::{execute, query_all, query_i64, query_optional};
use crate::util::now_ms;
use crate::Db;

/// `swarm_boards` 表行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwarmBoardRow {
    pub swarm_id: String,
    pub coordinator_session_id: String,
    pub title: String,
    pub status: String,
    pub source: String,
    pub goal: Option<String>,
    pub created_at: String,
    pub updated_at: i64,
}

/// `swarm_members` 表行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwarmMemberRow {
    pub swarm_id: String,
    pub name: String,
    pub conversation_id: String,
    pub session_id: Option<String>,
    pub role: String,
    pub state: String,
    pub quota_paused: bool,
    pub model: Option<String>,
    pub workspace_mode: String,
    pub channels_json: String,
    pub last_read_seq: i64,
    pub last_post_seq: i64,
    pub summary: Option<String>,
}

/// `swarm_posts` 表行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwarmPostRow {
    pub swarm_id: String,
    pub seq: i64,
    pub agent: String,
    pub text: String,
    pub time: String,
    pub kind: String,
    pub channel: String,
    pub mentions_json: String,
    pub refs_json: String,
}

fn map_board(row: &Row<'_>) -> DbResult<SwarmBoardRow> {
    Ok(SwarmBoardRow {
        swarm_id: row.get(0)?,
        coordinator_session_id: row.get(1)?,
        title: row.get(2)?,
        status: row.get(3)?,
        source: row.get(4)?,
        goal: row.get(5)?,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
    })
}

fn map_member(row: &Row<'_>) -> DbResult<SwarmMemberRow> {
    Ok(SwarmMemberRow {
        swarm_id: row.get(0)?,
        name: row.get(1)?,
        conversation_id: row.get(2)?,
        session_id: row.get(3)?,
        role: row.get(4)?,
        state: row.get(5)?,
        quota_paused: row.get::<_, i64>(6)? != 0,
        model: row.get(7)?,
        workspace_mode: row.get(8)?,
        channels_json: row.get(9)?,
        last_read_seq: row.get(10)?,
        last_post_seq: row.get(11)?,
        summary: row.get(12)?,
    })
}

fn map_post(row: &Row<'_>) -> DbResult<SwarmPostRow> {
    Ok(SwarmPostRow {
        swarm_id: row.get(0)?,
        seq: row.get(1)?,
        agent: row.get(2)?,
        text: row.get(3)?,
        time: row.get(4)?,
        kind: row.get(5)?,
        channel: row.get(6)?,
        mentions_json: row.get(7)?,
        refs_json: row.get(8)?,
    })
}

/// Swarm 持久化仓储。
#[derive(Clone)]
pub struct SwarmRepo {
    db: Db,
}

impl SwarmRepo {
    /// 绑定数据库句柄。
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    /// 写入或更新消息板主记录。
    pub fn upsert_board(&self, board: &SwarmBoardRow) -> DbResult<()> {
        self.db.with_conn(|conn| {
            execute(
                conn,
                "INSERT INTO swarm_boards
                     (swarm_id, coordinator_session_id, title, status, source, goal, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(swarm_id) DO UPDATE SET
                     title = excluded.title,
                     status = excluded.status,
                     source = excluded.source,
                     goal = excluded.goal,
                     updated_at = excluded.updated_at",
                params![
                    board.swarm_id,
                    board.coordinator_session_id,
                    board.title,
                    board.status,
                    board.source,
                    board.goal,
                    board.created_at,
                    board.updated_at,
                ],
            )?;
            Ok(())
        })
    }

    /// 读取指定会话对应的 Swarm 主记录。
    pub fn board_for_session(&self, session_id: &str) -> DbResult<Option<SwarmBoardRow>> {
        self.db.with_conn(|conn| {
            query_optional(
                conn,
                "SELECT swarm_id, coordinator_session_id, title, status, source, goal, created_at, updated_at
                 FROM swarm_boards
                 WHERE coordinator_session_id = ?1
                 ORDER BY updated_at DESC
                 LIMIT 1",
                params![session_id],
                map_board,
            )
        })
    }

    /// 写入或更新成员状态。
    pub fn upsert_member(&self, member: &SwarmMemberRow) -> DbResult<()> {
        self.db.with_conn(|conn| {
            execute(
                conn,
                "INSERT INTO swarm_members
                     (swarm_id, name, conversation_id, session_id, role, state, quota_paused,
                      model, workspace_mode, channels_json, last_read_seq, last_post_seq, summary)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                 ON CONFLICT(swarm_id, name) DO UPDATE SET
                     conversation_id = excluded.conversation_id,
                     session_id = excluded.session_id,
                     role = excluded.role,
                     state = excluded.state,
                     quota_paused = excluded.quota_paused,
                     model = excluded.model,
                     workspace_mode = excluded.workspace_mode,
                     channels_json = excluded.channels_json,
                     last_read_seq = excluded.last_read_seq,
                     last_post_seq = excluded.last_post_seq,
                     summary = excluded.summary",
                params![
                    member.swarm_id,
                    member.name,
                    member.conversation_id,
                    member.session_id,
                    member.role,
                    member.state,
                    i64::from(member.quota_paused),
                    member.model,
                    member.workspace_mode,
                    member.channels_json,
                    member.last_read_seq,
                    member.last_post_seq,
                    member.summary,
                ],
            )?;
            Ok(())
        })
    }

    /// 列出消息板的全部成员（协调者优先，其余按名称稳定排序）。
    pub fn list_members(&self, swarm_id: &str) -> DbResult<Vec<SwarmMemberRow>> {
        self.db.with_conn(|conn| {
            query_all(
                conn,
                "SELECT swarm_id, name, conversation_id, session_id, role, state, quota_paused,
                        model, workspace_mode, channels_json, last_read_seq, last_post_seq, summary
                 FROM swarm_members
                 WHERE swarm_id = ?1
                 ORDER BY CASE role WHEN 'coordinator' THEN 0 ELSE 1 END, name ASC",
                params![swarm_id],
                map_member,
            )
        })
    }

    /// 追加一条消息板帖子（在 IMMEDIATE 事务内分配严格递增的 `seq` 并更新成员 `last_post_seq`）。
    pub fn append_post(&self, mut post: SwarmPostRow) -> DbResult<SwarmPostRow> {
        self.db.with_tx_immediate(|tx| {
            let next_seq = if post.seq > 0 {
                post.seq
            } else {
                let max_seq = query_i64(
                    tx,
                    "SELECT COALESCE(MAX(seq), 0) FROM swarm_posts WHERE swarm_id = ?1",
                    params![post.swarm_id],
                )?;
                max_seq + 1
            };
            post.seq = next_seq;
            tx.execute(
                "INSERT INTO swarm_posts
                     (swarm_id, seq, agent, text, time, kind, channel, mentions_json, refs_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(swarm_id, seq) DO UPDATE SET
                     agent = excluded.agent,
                     text = excluded.text,
                     time = excluded.time,
                     kind = excluded.kind,
                     channel = excluded.channel,
                     mentions_json = excluded.mentions_json,
                     refs_json = excluded.refs_json",
                params![
                    post.swarm_id,
                    post.seq,
                    post.agent,
                    post.text,
                    post.time,
                    post.kind,
                    post.channel,
                    post.mentions_json,
                    post.refs_json,
                ],
            )?;
            tx.execute(
                "UPDATE swarm_members
                 SET last_post_seq = MAX(last_post_seq, ?3)
                 WHERE swarm_id = ?1 AND name = ?2",
                params![post.swarm_id, post.agent, post.seq],
            )?;
            tx.execute(
                "UPDATE swarm_boards SET updated_at = ?2 WHERE swarm_id = ?1",
                params![post.swarm_id, now_ms()],
            )?;
            Ok(post)
        })
    }

    /// 按 `seq` 升序列出消息板帖子。
    pub fn list_posts(&self, swarm_id: &str) -> DbResult<Vec<SwarmPostRow>> {
        self.db.with_conn(|conn| {
            query_all(
                conn,
                "SELECT swarm_id, seq, agent, text, time, kind, channel, mentions_json, refs_json
                 FROM swarm_posts
                 WHERE swarm_id = ?1
                 ORDER BY seq ASC",
                params![swarm_id],
                map_post,
            )
        })
    }

    /// 整板原子同步（供磁盘只读观测快照落库使用）。
    pub fn replace_snapshot(
        &self,
        board: &SwarmBoardRow,
        members: &[SwarmMemberRow],
        posts: &[SwarmPostRow],
    ) -> DbResult<()> {
        self.db.with_tx_immediate(|tx| {
            tx.execute(
                "INSERT INTO swarm_boards
                     (swarm_id, coordinator_session_id, title, status, source, goal, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(swarm_id) DO UPDATE SET
                     title = excluded.title,
                     status = excluded.status,
                     source = excluded.source,
                     goal = excluded.goal,
                     updated_at = excluded.updated_at",
                params![
                    board.swarm_id,
                    board.coordinator_session_id,
                    board.title,
                    board.status,
                    board.source,
                    board.goal,
                    board.created_at,
                    board.updated_at,
                ],
            )?;
            tx.execute(
                "DELETE FROM swarm_members WHERE swarm_id = ?1",
                params![board.swarm_id],
            )?;
            for m in members {
                tx.execute(
                    "INSERT INTO swarm_members
                         (swarm_id, name, conversation_id, session_id, role, state, quota_paused,
                          model, workspace_mode, channels_json, last_read_seq, last_post_seq, summary)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                    params![
                        m.swarm_id,
                        m.name,
                        m.conversation_id,
                        m.session_id,
                        m.role,
                        m.state,
                        i64::from(m.quota_paused),
                        m.model,
                        m.workspace_mode,
                        m.channels_json,
                        m.last_read_seq,
                        m.last_post_seq,
                        m.summary,
                    ],
                )?;
            }
            tx.execute(
                "DELETE FROM swarm_posts WHERE swarm_id = ?1",
                params![board.swarm_id],
            )?;
            for p in posts {
                tx.execute(
                    "INSERT INTO swarm_posts
                         (swarm_id, seq, agent, text, time, kind, channel, mentions_json, refs_json)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![
                        p.swarm_id,
                        p.seq,
                        p.agent,
                        p.text,
                        p.time,
                        p.kind,
                        p.channel,
                        p.mentions_json,
                        p.refs_json,
                    ],
                )?;
            }
            Ok(())
        })
    }

    /// 删除指定消息板。
    pub fn delete_board(&self, swarm_id: &str) -> DbResult<bool> {
        self.db.with_conn(|conn| {
            let n = execute(
                conn,
                "DELETE FROM swarm_boards WHERE swarm_id = ?1",
                params![swarm_id],
            )?;
            Ok(n > 0)
        })
    }
}
