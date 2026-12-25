//! 会话仓储。

use rusqlite::{params, Row};

use crate::error::DbResult;
use crate::model::{Session, SessionStatus};
use crate::repo::{execute, parse_enum, query_all, query_i64, query_optional};
use crate::schema::SessionPinArchive;
use crate::util::{checked_paging, now_ms};
use crate::Db;

pub(crate) const COLUMNS: &str =
    "id, workspace_id, agent_id, external_path, acp_session_id, title, model, \
                       reasoning_effort, mode, parent_session_id, status, created_at, updated_at";

/// 活动会话过滤：`archived_at` 为 NULL 或非正值（无效时间戳按未归档处理）。
const ACTIVE_PREDICATE: &str = "(archived_at IS NULL OR archived_at <= 0)";
/// 已归档会话过滤：只认正值时间戳。
const ARCHIVED_PREDICATE: &str = "(archived_at IS NOT NULL AND archived_at > 0)";
/// 活动列表排序：置顶行在前（最近置顶优先），其余按最近活动倒序。
const ACTIVE_ORDER: &str = "ORDER BY (pinned_at IS NOT NULL AND pinned_at > 0) DESC, \
                            CASE WHEN pinned_at > 0 THEN pinned_at ELSE 0 END DESC, \
                            updated_at DESC, id DESC";
/// 已归档列表排序：最近归档的在前。
const ARCHIVED_ORDER: &str = "ORDER BY archived_at DESC, updated_at DESC, id DESC";

pub(crate) fn map_row(row: &Row<'_>) -> DbResult<Session> {
    Ok(Session {
        id: row.get(0)?,
        workspace_id: row.get(1)?,
        agent_id: row.get(2)?,
        external_path: row.get(3)?,
        acp_session_id: row.get(4)?,
        title: row.get(5)?,
        model: row.get(6)?,
        reasoning_effort: row.get(7)?,
        mode: row.get(8)?,
        parent_session_id: row.get(9)?,
        status: parse_enum(
            row.get(10)?,
            "sessions.status",
            SessionStatus::NAMES,
            SessionStatus::parse,
        )?,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
    })
}

/// `sessions` 表的读写入口。
pub struct SessionRepo {
    db: Db,
}

impl SessionRepo {
    /// 绑定数据库句柄。
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    /// 插入会话；`workspace_id` 不存在会返回外键错误。
    pub fn insert(&self, session: &Session) -> DbResult<()> {
        self.db.with_conn(|conn| {
            execute(
                conn,
                "INSERT INTO sessions
                     (id, workspace_id, agent_id, external_path, acp_session_id, title, model,
                      reasoning_effort, mode, parent_session_id, status, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    session.id,
                    session.workspace_id,
                    session.agent_id,
                    session.external_path,
                    session.acp_session_id,
                    session.title,
                    session.model,
                    session.reasoning_effort,
                    session.mode,
                    session.parent_session_id,
                    session.status.as_str(),
                    session.created_at,
                    session.updated_at,
                ],
            )?;
            Ok(())
        })
    }

    /// 按 id 取会话。
    pub fn get(&self, id: &str) -> DbResult<Option<Session>> {
        self.db.with_conn(|conn| {
            query_optional(
                conn,
                &format!("SELECT {COLUMNS} FROM sessions WHERE id = ?1"),
                params![id],
                map_row,
            )
        })
    }

    /// 按外部历史文件路径找会话（导入去重用）。
    ///
    /// 同一个文件理论上只会导入一次，但历史版本/手工操作可能留下重复行；这里
    /// 取「最近活动」的那一行，让调用方拿到最合理的去重目标。
    pub fn get_by_external_path(&self, path: &str) -> DbResult<Option<Session>> {
        self.db.with_conn(|conn| {
            query_optional(
                conn,
                &format!(
                    "SELECT {COLUMNS} FROM sessions
                     WHERE external_path = ?1
                     ORDER BY updated_at DESC, id DESC
                     LIMIT 1"
                ),
                params![path],
                map_row,
            )
        })
    }

    /// 分页列出某个 Agent 的会话（按最后活动时间倒序）。
    ///
    /// 与 `list_by_workspace` 同一套分页约定；`agent_id` 是内置预设或自定义
    /// Agent 的 id，不做大小写折叠（id 本身就区分大小写）。
    pub fn list_by_agent(&self, agent_id: &str, offset: i64, limit: i64) -> DbResult<Vec<Session>> {
        let (offset, limit) = checked_paging(offset, limit)?;
        self.db.with_conn(|conn| {
            query_all(
                conn,
                &format!(
                    "SELECT {COLUMNS} FROM sessions
                     WHERE agent_id = ?1
                     ORDER BY updated_at DESC, id DESC
                     LIMIT ?2 OFFSET ?3"
                ),
                params![agent_id, limit, offset],
                map_row,
            )
        })
    }

    /// 列出带 `external_path` 的会话（历史导入的增量判定用）。
    ///
    /// 只返回「从外部导入」的行：`external_path` 是导入的去重键，也是增量扫描
    /// 里「源文件 → 上次导入时间」的映射来源。
    pub fn list_external(&self, offset: i64, limit: i64) -> DbResult<Vec<Session>> {
        let (offset, limit) = checked_paging(offset, limit)?;
        self.db.with_conn(|conn| {
            query_all(
                conn,
                &format!(
                    "SELECT {COLUMNS} FROM sessions
                     WHERE external_path IS NOT NULL AND external_path <> ''
                     ORDER BY updated_at ASC, id ASC
                     LIMIT ?1 OFFSET ?2"
                ),
                params![limit, offset],
                map_row,
            )
        })
    }

    /// 分页列出全部会话（按最后活动时间倒序）。
    pub fn list(&self, offset: i64, limit: i64) -> DbResult<Vec<Session>> {
        let (offset, limit) = checked_paging(offset, limit)?;
        self.db.with_conn(|conn| {
            query_all(
                conn,
                &format!(
                    "SELECT {COLUMNS} FROM sessions
                     ORDER BY updated_at DESC, id DESC
                     LIMIT ?1 OFFSET ?2"
                ),
                params![limit, offset],
                map_row,
            )
        })
    }

    /// 分页列出某个工作区的会话（走 `(workspace_id, updated_at DESC)` 索引）。
    pub fn list_by_workspace(
        &self,
        workspace_id: &str,
        offset: i64,
        limit: i64,
    ) -> DbResult<Vec<Session>> {
        let (offset, limit) = checked_paging(offset, limit)?;
        self.db.with_conn(|conn| {
            query_all(
                conn,
                &format!(
                    "SELECT {COLUMNS} FROM sessions
                     WHERE workspace_id = ?1
                     ORDER BY updated_at DESC, id DESC
                     LIMIT ?2 OFFSET ?3"
                ),
                params![workspace_id, limit, offset],
                map_row,
            )
        })
    }

    /// 分页列出某个工作区的活动会话（已归档不在其中；置顶行排最前）。
    ///
    /// 与 [`Self::list_by_workspace`] 同一套分页约定，但会过滤 `archived_at`
    /// 为有效正值的行，并按 `pinned_at` 置顶优先、再按最近活动倒序。
    pub fn list_by_workspace_active(
        &self,
        workspace_id: &str,
        offset: i64,
        limit: i64,
    ) -> DbResult<Vec<Session>> {
        let (offset, limit) = checked_paging(offset, limit)?;
        self.db.with_conn(|conn| {
            query_all(
                conn,
                &format!(
                    "SELECT {COLUMNS} FROM sessions
                     WHERE workspace_id = ?1 AND {ACTIVE_PREDICATE}
                     {ACTIVE_ORDER}
                     LIMIT ?2 OFFSET ?3"
                ),
                params![workspace_id, limit, offset],
                map_row,
            )
        })
    }

    /// 分页列出某个工作区的已归档会话（最近归档的在前）。
    pub fn list_archived_by_workspace(
        &self,
        workspace_id: &str,
        offset: i64,
        limit: i64,
    ) -> DbResult<Vec<Session>> {
        let (offset, limit) = checked_paging(offset, limit)?;
        self.db.with_conn(|conn| {
            query_all(
                conn,
                &format!(
                    "SELECT {COLUMNS} FROM sessions
                     WHERE workspace_id = ?1 AND {ARCHIVED_PREDICATE}
                     {ARCHIVED_ORDER}
                     LIMIT ?2 OFFSET ?3"
                ),
                params![workspace_id, limit, offset],
                map_row,
            )
        })
    }

    /// 活动会话中置顶的 id（最近置顶的在前）；已归档会话不返回。
    pub fn pinned_ids(&self) -> DbResult<Vec<String>> {
        self.db.with_conn(|conn| {
            query_all(
                conn,
                &format!(
                    "SELECT id FROM sessions
                     WHERE {ACTIVE_PREDICATE} AND pinned_at IS NOT NULL AND pinned_at > 0
                     ORDER BY pinned_at DESC, id ASC"
                ),
                [],
                |row| {
                    let id: String = row.get(0)?;
                    Ok(id)
                },
            )
        })
    }

    /// 读取会话的置顶 / 归档时间戳；非正值按未设置返回。
    pub fn activity(&self, id: &str) -> DbResult<Option<SessionPinArchive>> {
        self.db.with_conn(|conn| {
            query_optional(
                conn,
                "SELECT pinned_at, archived_at FROM sessions WHERE id = ?1",
                params![id],
                |row| {
                    let pinned_at: Option<i64> = row.get(0)?;
                    let archived_at: Option<i64> = row.get(1)?;
                    Ok(SessionPinArchive {
                        pinned_at: pinned_at.filter(|value| *value > 0),
                        archived_at: archived_at.filter(|value| *value > 0),
                    })
                },
            )
        })
    }

    /// 置顶 / 取消置顶；不改 `updated_at`，避免置顶动作打乱最近活动排序。
    pub fn set_pinned(&self, id: &str, pinned: bool) -> DbResult<bool> {
        let pinned_at = pinned.then(|| now_ms().max(1));
        self.db.with_conn(|conn| {
            let changed = execute(
                conn,
                "UPDATE sessions SET pinned_at = ?2 WHERE id = ?1",
                params![id, pinned_at],
            )?;
            Ok(changed > 0)
        })
    }

    /// 归档 / 恢复会话。
    ///
    /// 归档写当前时刻；恢复清空 `archived_at`（并顺手把无效的非正置顶时间戳
    /// 归零），让会话回到活动树。已归档的会话再次归档会刷新时间戳。
    pub fn set_archived(&self, id: &str, archived: bool) -> DbResult<bool> {
        self.db.with_conn(|conn| {
            let changed = if archived {
                execute(
                    conn,
                    "UPDATE sessions SET archived_at = ?2 WHERE id = ?1",
                    params![id, now_ms().max(1)],
                )?
            } else {
                execute(
                    conn,
                    "UPDATE sessions SET
                         archived_at = NULL,
                         pinned_at = CASE
                             WHEN pinned_at IS NOT NULL AND pinned_at <= 0 THEN NULL
                             ELSE pinned_at
                         END
                     WHERE id = ?1",
                    params![id],
                )?
            };
            Ok(changed > 0)
        })
    }

    /// 分页列出某个会话 Fork 出来的子会话（多 Agent 委托树）。
    pub fn list_children(
        &self,
        parent_session_id: &str,
        offset: i64,
        limit: i64,
    ) -> DbResult<Vec<Session>> {
        let (offset, limit) = checked_paging(offset, limit)?;
        self.db.with_conn(|conn| {
            query_all(
                conn,
                &format!(
                    "SELECT {COLUMNS} FROM sessions
                     WHERE parent_session_id = ?1
                     ORDER BY created_at ASC, id ASC
                     LIMIT ?2 OFFSET ?3"
                ),
                params![parent_session_id, limit, offset],
                map_row,
            )
        })
    }

    /// 全量覆盖更新（id 不存在时返回 `false`）。
    pub fn update(&self, session: &Session) -> DbResult<bool> {
        self.db.with_conn(|conn| {
            let changed = execute(
                conn,
                "UPDATE sessions SET
                     workspace_id = ?2, agent_id = ?3, external_path = ?4,
                     acp_session_id = ?5, title = ?6, model = ?7, reasoning_effort = ?8,
                     mode = ?9, parent_session_id = ?10, status = ?11, created_at = ?12,
                     updated_at = ?13
                 WHERE id = ?1",
                params![
                    session.id,
                    session.workspace_id,
                    session.agent_id,
                    session.external_path,
                    session.acp_session_id,
                    session.title,
                    session.model,
                    session.reasoning_effort,
                    session.mode,
                    session.parent_session_id,
                    session.status.as_str(),
                    session.created_at,
                    session.updated_at,
                ],
            )?;
            Ok(changed > 0)
        })
    }

    /// 写入 Agent 侧的会话 id（首次 `session/new` 或 `session/load` 之后）。
    ///
    /// 单独一条 UPDATE：发消息路径不应该顺带改写标题/模型，否则一次普通发送
    /// 就会把并发中的重命名覆盖掉。
    pub fn set_acp_session_id(&self, id: &str, acp_session_id: Option<&str>) -> DbResult<bool> {
        self.db.with_conn(|conn| {
            let changed = execute(
                conn,
                "UPDATE sessions SET acp_session_id = ?2, updated_at = ?3 WHERE id = ?1",
                params![id, acp_session_id, now_ms()],
            )?;
            Ok(changed > 0)
        })
    }

    /// 只推进运行状态，并顺手把 `updated_at` 推到当前时刻（会话树据此排序）。
    pub fn update_status(&self, id: &str, status: SessionStatus) -> DbResult<bool> {
        self.db.with_conn(|conn| {
            let changed = execute(
                conn,
                "UPDATE sessions SET status = ?2, updated_at = ?3 WHERE id = ?1",
                params![id, status.as_str(), now_ms()],
            )?;
            Ok(changed > 0)
        })
    }

    /// 改标题（FTS 里的 title 由 `sessions_title_after_update` 触发器同步重建）。
    pub fn rename(&self, id: &str, title: &str) -> DbResult<bool> {
        self.db.with_conn(|conn| {
            let changed = execute(
                conn,
                "UPDATE sessions SET title = ?2, updated_at = ?3 WHERE id = ?1",
                params![id, title, now_ms()],
            )?;
            Ok(changed > 0)
        })
    }

    /// 只更新模型/推理强度/模式（会话工具条上切换时调用）。
    pub fn update_runtime(
        &self,
        id: &str,
        model: Option<&str>,
        reasoning_effort: Option<&str>,
        mode: Option<&str>,
    ) -> DbResult<bool> {
        self.db.with_conn(|conn| {
            let changed = execute(
                conn,
                "UPDATE sessions SET
                     model = ?2, reasoning_effort = ?3, mode = ?4, updated_at = ?5
                 WHERE id = ?1",
                params![id, model, reasoning_effort, mode, now_ms()],
            )?;
            Ok(changed > 0)
        })
    }

    /// 删除会话（消息、标签关联、用量按外键级联；子会话的 parent 置空）。
    pub fn delete(&self, id: &str) -> DbResult<bool> {
        self.db.with_conn(|conn| {
            let changed = execute(conn, "DELETE FROM sessions WHERE id = ?1", params![id])?;
            Ok(changed > 0)
        })
    }

    /// 会话总数。
    pub fn count(&self) -> DbResult<i64> {
        self.db
            .with_conn(|conn| query_i64(conn, "SELECT COUNT(*) FROM sessions", []))
    }

    /// 某个工作区下的会话数。
    pub fn count_by_workspace(&self, workspace_id: &str) -> DbResult<i64> {
        self.db.with_conn(|conn| {
            query_i64(
                conn,
                "SELECT COUNT(*) FROM sessions WHERE workspace_id = ?1",
                params![workspace_id],
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::SessionRepo;
    use crate::schema::SessionPinArchive;
    use crate::{Db, Session, Workspace, WorkspaceRepo};

    fn seed(db: &Db, name: &str) -> Result<Workspace, crate::DbError> {
        let workspace = Workspace::new(name, format!("/tmp/{name}"));
        WorkspaceRepo::new(db.clone()).insert(&workspace)?;
        Ok(workspace)
    }

    fn session(workspace_id: &str, title: &str, updated_at: i64) -> Session {
        let mut session = Session::new(workspace_id, "claude-code", title);
        session.created_at = updated_at;
        session.updated_at = updated_at;
        session
    }

    #[test]
    fn pinned_sessions_sort_first_and_persist() -> Result<(), Box<dyn std::error::Error>> {
        let db = Db::open_in_memory()?;
        db.migrate()?;
        let workspace = seed(&db, "pin-sort")?;
        let repo = SessionRepo::new(db.clone());
        let older = session(&workspace.id, "older", 100);
        let newer = session(&workspace.id, "newer", 300);
        repo.insert(&older)?;
        repo.insert(&newer)?;

        assert!(repo.set_pinned(&older.id, true)?);
        let activity = repo.activity(&older.id)?.ok_or("会话应当存在")?;
        assert!(activity.pinned_at.is_some(), "置顶时间戳应落库");
        assert_eq!(activity.archived_at, None);
        assert_eq!(repo.pinned_ids()?, vec![older.id.clone()]);

        let listed = repo.list_by_workspace_active(&workspace.id, 0, 10)?;
        let ids: Vec<&str> = listed.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![older.id.as_str(), newer.id.as_str()],
            "置顶行排最前"
        );
        assert_eq!(listed[0].updated_at, 100, "置顶不应当改写 updated_at");

        assert!(repo.set_pinned(&older.id, false)?);
        assert_eq!(repo.pinned_ids()?, Vec::<String>::new());
        let listed = repo.list_by_workspace_active(&workspace.id, 0, 10)?;
        assert_eq!(listed[0].id, newer.id, "取消置顶后回到最近活动排序");
        assert!(!repo.set_pinned("missing", true)?);
        Ok(())
    }

    #[test]
    fn archived_sessions_leave_active_list_and_restore_clears_timestamp(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = Db::open_in_memory()?;
        db.migrate()?;
        let workspace = seed(&db, "archive-filter")?;
        let repo = SessionRepo::new(db.clone());
        let kept = session(&workspace.id, "kept", 200);
        let archived = session(&workspace.id, "archived", 100);
        repo.insert(&kept)?;
        repo.insert(&archived)?;

        assert!(repo.set_archived(&archived.id, true)?);
        let activity = repo.activity(&archived.id)?.ok_or("会话应当存在")?;
        assert!(activity.archived_at.is_some(), "归档时间戳应落库");
        let active = repo.list_by_workspace_active(&workspace.id, 0, 10)?;
        assert_eq!(active.len(), 1, "已归档会话不得出现在活动列表");
        assert_eq!(active[0].id, kept.id);
        let archived_list = repo.list_archived_by_workspace(&workspace.id, 0, 10)?;
        assert_eq!(archived_list.len(), 1);
        assert_eq!(archived_list[0].id, archived.id);
        assert!(repo.pinned_ids()?.is_empty(), "置顶列表只含活动会话");

        // 恢复：archived_at 清空，会话回到活动列表。
        assert!(repo.set_archived(&archived.id, false)?);
        assert_eq!(
            repo.activity(&archived.id)?,
            Some(SessionPinArchive::default()),
            "恢复必须清掉归档时间戳"
        );
        let active = repo.list_by_workspace_active(&workspace.id, 0, 10)?;
        assert_eq!(active.len(), 2);
        assert!(repo
            .list_archived_by_workspace(&workspace.id, 0, 10)?
            .is_empty());
        assert!(!repo.set_archived("missing", true)?);
        Ok(())
    }

    #[test]
    fn nonpositive_timestamps_are_sanitized_on_read_and_restore(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = Db::open_in_memory()?;
        db.migrate()?;
        let workspace = seed(&db, "archive-sanitize")?;
        let repo = SessionRepo::new(db.clone());
        let session = session(&workspace.id, "legacy", 100);
        repo.insert(&session)?;
        // 手工写入 0 / 负值：按无效时间戳处理，不能把会话误判成已归档或已置顶。
        db.with_conn(|conn| {
            conn.execute(
                "UPDATE sessions SET pinned_at = -5, archived_at = 0 WHERE id = ?1",
                [&session.id],
            )?;
            Ok(())
        })?;
        assert_eq!(
            repo.activity(&session.id)?,
            Some(SessionPinArchive::default())
        );
        assert!(repo.pinned_ids()?.is_empty());
        assert_eq!(
            repo.list_by_workspace_active(&workspace.id, 0, 10)?.len(),
            1
        );
        assert!(repo
            .list_archived_by_workspace(&workspace.id, 0, 10)?
            .is_empty());

        // 恢复路径把无效置顶时间戳清成 NULL。
        assert!(repo.set_archived(&session.id, false)?);
        let raw: Option<i64> = db.with_conn(|conn| {
            let value = conn.query_row(
                "SELECT pinned_at FROM sessions WHERE id = ?1",
                [&session.id],
                |row| row.get(0),
            )?;
            Ok(value)
        })?;
        assert_eq!(raw, None);
        Ok(())
    }
}
