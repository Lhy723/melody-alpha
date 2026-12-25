//! 会话排队消息仓储（`queued_prompts` 表）。
//!
//! 工作台的排队消息此前只活在视图内存里（`queued: HashMap<String, VecDeque<..>>`），
//! 进程重启就整队消失。这里把它落到 SQLite：
//!
//! - 每行一条待发消息，`position` 决定同会话内的发送顺序，读取一律按
//!   `position ASC, created_at ASC, id ASC` 排，重启后顺序与原队列一致；
//! - `files_json` / `images_json` 保存入队时摘下来的附件（原始 JSON 文本，本层不解析）；
//! - `paused` 每个会话内的行取值一致，表示该队列处于暂停态（Stop / 回合出错后
//!   不自动开下一轮，等用户点「继续发送」）；队列清空时行一并删掉，暂停态随之消失；
//! - `session_id` 挂 `ON DELETE CASCADE`：删会话时排队行跟着删，不留孤儿。
//!
//! 写入口径只有两个：整队替换 [`QueuedPromptRepo::save_for_session`]（入队、出队、
//! 删除、暂停 / 恢复都走它，视图内存是队列顺序的权威），以及按会话清空
//! [`QueuedPromptRepo::delete_by_session`]（清空队列 / 删会话兜底）。

use rusqlite::{params, Row};

use crate::error::DbResult;
use crate::repo::{execute, query_all, query_i64, query_optional};
use crate::util::{checked_paging, new_id, now_ms};
use crate::Db;

const COLUMNS: &str = "id, session_id, position, text, files_json, images_json, paused, created_at";

/// 一条待落库的排队消息（还没分配行 id）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QueuedPromptDraft {
    /// 消息正文（已 trim）。
    pub text: String,
    /// 入队时摘下来的文件附件（JSON 数组，原样保存）。
    pub files_json: Option<String>,
    /// 入队时摘下来的图片附件（JSON 数组，原样保存）。
    pub images_json: Option<String>,
}

/// `queued_prompts` 表的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedPromptRow {
    /// 主键（uuid v4）。
    pub id: String,
    /// 所属会话。
    pub session_id: String,
    /// 会话内顺序（0 起，越小越先发）。
    pub position: i64,
    /// 消息正文。
    pub text: String,
    /// 文件附件（JSON 数组，原样保存）。
    pub files_json: Option<String>,
    /// 图片附件（JSON 数组，原样保存）。
    pub images_json: Option<String>,
    /// 队列是否暂停（同会话的行取值一致）。
    pub paused: bool,
    /// 创建时间（毫秒）。
    pub created_at: i64,
}

fn map_row(row: &Row<'_>) -> DbResult<QueuedPromptRow> {
    Ok(QueuedPromptRow {
        id: row.get(0)?,
        session_id: row.get(1)?,
        position: row.get(2)?,
        text: row.get(3)?,
        files_json: row.get(4)?,
        images_json: row.get(5)?,
        paused: row.get(6)?,
        created_at: row.get(7)?,
    })
}

/// `queued_prompts` 表的读写入口。
#[derive(Clone)]
pub struct QueuedPromptRepo {
    db: Db,
}

impl QueuedPromptRepo {
    /// 绑定数据库句柄。
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    /// 按会话分页列出排队消息（按 `position` 升序，即发送顺序）。
    pub fn list_by_session(
        &self,
        session_id: &str,
        offset: i64,
        limit: i64,
    ) -> DbResult<Vec<QueuedPromptRow>> {
        let (offset, limit) = checked_paging(offset, limit)?;
        self.db.with_conn(|conn| {
            query_all(
                conn,
                &format!(
                    "SELECT {COLUMNS} FROM queued_prompts
                     WHERE session_id = ?1
                     ORDER BY position ASC, created_at ASC, id ASC
                     LIMIT ?2 OFFSET ?3"
                ),
                params![session_id, limit, offset],
                map_row,
            )
        })
    }

    /// 整队替换某会话的排队消息：先删旧行再按传入顺序写入新行。
    ///
    /// 整个替换在一个事务里完成：不会出现「删了旧行、新行写一半」的中间态。
    /// 传入空队列等价于清空该会话（暂停态也随之消失）。
    pub fn save_for_session(
        &self,
        session_id: &str,
        prompts: &[QueuedPromptDraft],
        paused: bool,
    ) -> DbResult<()> {
        let paused = i64::from(paused);
        let now = now_ms();
        self.db.with_tx(|tx| {
            execute(
                tx,
                "DELETE FROM queued_prompts WHERE session_id = ?1",
                params![session_id],
            )?;
            for (position, prompt) in prompts.iter().enumerate() {
                execute(
                    tx,
                    "INSERT INTO queued_prompts
                         (id, session_id, position, text, files_json, images_json, paused, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        new_id(),
                        session_id,
                        position as i64,
                        prompt.text,
                        prompt.files_json,
                        prompt.images_json,
                        paused,
                        now,
                    ],
                )?;
            }
            Ok(())
        })
    }

    /// 更新某会话全部排队行的暂停标记（只改暂停态、不重写队列顺序）。
    pub fn set_paused(&self, session_id: &str, paused: bool) -> DbResult<usize> {
        self.db.with_conn(|conn| {
            execute(
                conn,
                "UPDATE queued_prompts SET paused = ?2 WHERE session_id = ?1",
                params![session_id, i64::from(paused)],
            )
        })
    }

    /// 按行 id 取一条。
    pub fn get(&self, id: &str) -> DbResult<Option<QueuedPromptRow>> {
        self.db.with_conn(|conn| {
            query_optional(
                conn,
                &format!("SELECT {COLUMNS} FROM queued_prompts WHERE id = ?1"),
                params![id],
                map_row,
            )
        })
    }

    /// 删除单条排队消息。
    pub fn delete(&self, id: &str) -> DbResult<bool> {
        self.db.with_conn(|conn| {
            let changed = execute(
                conn,
                "DELETE FROM queued_prompts WHERE id = ?1",
                params![id],
            )?;
            Ok(changed > 0)
        })
    }

    /// 清空某会话的全部排队消息，返回删除行数。
    pub fn delete_by_session(&self, session_id: &str) -> DbResult<usize> {
        self.db.with_conn(|conn| {
            execute(
                conn,
                "DELETE FROM queued_prompts WHERE session_id = ?1",
                params![session_id],
            )
        })
    }

    /// 某会话当前的排队条数。
    pub fn count_by_session(&self, session_id: &str) -> DbResult<i64> {
        self.db.with_conn(|conn| {
            query_i64(
                conn,
                "SELECT COUNT(*) FROM queued_prompts WHERE session_id = ?1",
                params![session_id],
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{QueuedPromptDraft, QueuedPromptRepo};
    use crate::{Db, Session, SessionRepo, Workspace, WorkspaceRepo};

    fn seeded() -> Result<(Db, String, String), Box<dyn std::error::Error>> {
        let db = Db::open_in_memory()?;
        db.migrate()?;
        let workspaces = WorkspaceRepo::new(db.clone());
        let workspace = Workspace::new("排队测试", "/tmp/melody-queue-db");
        workspaces.insert(&workspace)?;
        let sessions = SessionRepo::new(db.clone());
        let first = Session::new(&workspace.id, "claude-code", "会话一");
        let second = Session::new(&workspace.id, "claude-code", "会话二");
        sessions.insert(&first)?;
        sessions.insert(&second)?;
        Ok((db, first.id, second.id))
    }

    fn draft(text: &str) -> QueuedPromptDraft {
        QueuedPromptDraft {
            text: text.to_string(),
            files_json: None,
            images_json: None,
        }
    }

    #[test]
    fn save_and_list_roundtrips_order_and_attachments() -> Result<(), Box<dyn std::error::Error>> {
        let (db, session_id, _) = seeded()?;
        let repo = QueuedPromptRepo::new(db);
        let prompts = vec![
            QueuedPromptDraft {
                text: "第一条".to_string(),
                files_json: Some(r#"[{"relative":"a.rs"}]"#.to_string()),
                images_json: None,
            },
            draft("第二条"),
            QueuedPromptDraft {
                text: "第三条".to_string(),
                files_json: None,
                images_json: Some(r#"[{"name":"shot.png"}]"#.to_string()),
            },
        ];
        repo.save_for_session(&session_id, &prompts, false)?;

        let rows = repo.list_by_session(&session_id, 0, 10)?;
        assert_eq!(rows.len(), 3);
        let texts: Vec<&str> = rows.iter().map(|row| row.text.as_str()).collect();
        assert_eq!(texts, ["第一条", "第二条", "第三条"]);
        let positions: Vec<i64> = rows.iter().map(|row| row.position).collect();
        assert_eq!(positions, [0, 1, 2]);
        assert_eq!(
            rows[0].files_json.as_deref(),
            Some(r#"[{"relative":"a.rs"}]"#)
        );
        assert_eq!(
            rows[2].images_json.as_deref(),
            Some(r#"[{"name":"shot.png"}]"#)
        );
        assert!(rows.iter().all(|row| !row.paused));
        assert!(rows.iter().all(|row| !row.id.is_empty()));
        Ok(())
    }

    #[test]
    fn save_replaces_queue_and_preserves_paused_flag() -> Result<(), Box<dyn std::error::Error>> {
        let (db, session_id, _) = seeded()?;
        let repo = QueuedPromptRepo::new(db);
        repo.save_for_session(&session_id, &[draft("一"), draft("二"), draft("三")], true)?;

        let rows = repo.list_by_session(&session_id, 0, 10)?;
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|row| row.paused), "暂停态应随行落库");

        // 删除第二条并重排：新顺序与位置重新编号。
        repo.save_for_session(&session_id, &[draft("三"), draft("一")], true)?;
        let rows = repo.list_by_session(&session_id, 0, 10)?;
        let texts: Vec<&str> = rows.iter().map(|row| row.text.as_str()).collect();
        assert_eq!(texts, ["三", "一"]);
        assert_eq!(rows[0].position, 0);
        assert_eq!(rows[1].position, 1);
        assert!(rows.iter().all(|row| row.paused));

        // 解除暂停只改标记，不动顺序与条数。
        assert_eq!(repo.set_paused(&session_id, false)?, 2);
        let rows = repo.list_by_session(&session_id, 0, 10)?;
        assert!(rows.iter().all(|row| !row.paused));
        let texts: Vec<&str> = rows.iter().map(|row| row.text.as_str()).collect();
        assert_eq!(texts, ["三", "一"]);
        Ok(())
    }

    #[test]
    fn delete_and_clear_are_scoped_per_session() -> Result<(), Box<dyn std::error::Error>> {
        let (db, first_id, second_id) = seeded()?;
        let repo = QueuedPromptRepo::new(db);
        repo.save_for_session(&first_id, &[draft("A1"), draft("A2")], false)?;
        repo.save_for_session(&second_id, &[draft("B1")], true)?;

        let first_rows = repo.list_by_session(&first_id, 0, 10)?;
        assert!(repo.delete(&first_rows[0].id)?);
        assert!(!repo.delete(&first_rows[0].id)?);
        let remaining = repo.list_by_session(&first_id, 0, 10)?;
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].text, "A2");

        assert_eq!(repo.delete_by_session(&first_id)?, 1);
        assert_eq!(repo.count_by_session(&first_id)?, 0);
        assert_eq!(repo.count_by_session(&second_id)?, 1, "另一会话不受影响");
        Ok(())
    }

    #[test]
    fn deleting_session_cascades_queued_prompts() -> Result<(), Box<dyn std::error::Error>> {
        let (db, session_id, _) = seeded()?;
        let repo = QueuedPromptRepo::new(db.clone());
        repo.save_for_session(&session_id, &[draft("待发一"), draft("待发二")], true)?;
        assert_eq!(repo.count_by_session(&session_id)?, 2);

        let sessions = SessionRepo::new(db);
        assert!(sessions.delete(&session_id)?);
        assert_eq!(
            repo.count_by_session(&session_id)?,
            0,
            "删会话必须级联删掉排队行"
        );
        Ok(())
    }

    #[test]
    fn missing_session_insert_is_rejected_by_foreign_key() -> Result<(), Box<dyn std::error::Error>>
    {
        let db = Db::open_in_memory()?;
        db.migrate()?;
        let repo = QueuedPromptRepo::new(db);
        let result = repo.save_for_session("no-such-session", &[draft("孤儿")], false);
        assert!(result.is_err(), "不存在的会话不允许写入排队行");
        Ok(())
    }
}
