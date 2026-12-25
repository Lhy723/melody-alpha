//! 工作台的工作区 / 会话存储。
//!
//! 实体数据只有 SQLite 一个真源：`<config_root>/workbench/workbench.db`，
//! 复用 `agents-db` 的 `workspaces` / `sessions` 两张表与仓储。界面偏好
//! （选中项、抽屉高度）留在 `config.json`，这里不重复保存。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use agents_acp::ImportedTranscript;
#[cfg(test)]
use agents_db::schema::SessionPinArchive;
use agents_db::schema::{QueuedPromptDraft, QueuedPromptRepo};
use agents_db::{
    Db, DbResult, Delegation, DelegationRepo, MessageRepo, Session, SessionRepo, Workspace,
    WorkspaceRepo,
};

use super::import;

/// 工作台数据库在配置根目录下的相对路径。
const WORKBENCH_DIR: &str = "workbench";
/// 数据库文件名。
const WORKBENCH_DB: &str = "workbench.db";
/// 一次加载的分页上限：工作台是本地单机，一次性读取足够，避免多页拼接。
const PAGE_LIMIT: i64 = 500;

/// 工作台数据库文件路径：`<config_root>/workbench/workbench.db`。
///
/// 引擎与工作台视图必须指向同一个文件（会话、消息、回合都在这个库里），
/// 因此路径只在这里推导一次。
pub(crate) fn workbench_db_path(config_root: &Path) -> PathBuf {
    config_root.join(WORKBENCH_DIR).join(WORKBENCH_DB)
}

/// 一个工作区及其会话（只含活动会话；按置顶优先、最近活动排序）。
#[derive(Debug, Clone)]
pub struct WorkspaceNode {
    /// 工作区实体。
    pub workspace: Workspace,
    /// 活动会话，置顶的在前。
    pub sessions: Vec<Session>,
}

/// 一条已归档会话及其所属工作区（侧栏「已归档」列表用）。
#[derive(Debug, Clone)]
pub struct ArchivedSession {
    /// 所属工作区 id。
    pub workspace_id: String,
    /// 所属工作区名称（跨工作区列表里标明来源）。
    pub workspace_name: String,
    /// 已归档的会话实体。
    pub session: Session,
}

/// 一条被持久化的排队消息（只含内容，顺序由数组下标决定）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredQueuedPrompt {
    /// 消息正文（已 trim）。
    pub text: String,
    /// 文件附件（JSON 数组，原样保存 / 还原）。
    pub files_json: Option<String>,
    /// 图片附件（JSON 数组，原样保存 / 还原）。
    pub images_json: Option<String>,
}

/// 某个会话的排队快照：消息按发送顺序排列，外加队列是否暂停。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueuedPromptSnapshot {
    /// 按发送顺序排列的排队消息。
    pub prompts: Vec<StoredQueuedPrompt>,
    /// 队列是否处于暂停态（Stop / 回合出错后不自动开下一轮）。
    pub paused: bool,
}

/// 工作台存储入口。
pub struct WorkbenchStore {
    workspaces: WorkspaceRepo,
    sessions: SessionRepo,
    messages: MessageRepo,
    delegations: DelegationRepo,
    queued_prompts: QueuedPromptRepo,
}

impl WorkbenchStore {
    /// 打开（或创建）配置目录下的工作台数据库并跑迁移。
    pub fn open(config_root: &Path) -> DbResult<Self> {
        let path: PathBuf = workbench_db_path(config_root);
        let db = Db::open(&path)?;
        db.migrate()?;
        Ok(Self::from_db(db))
    }

    /// 内存数据库（单测用：不碰磁盘）。
    #[cfg(test)]
    pub fn open_in_memory() -> DbResult<Self> {
        let db = Db::open_in_memory()?;
        db.migrate()?;
        Ok(Self::from_db(db))
    }

    fn from_db(db: Db) -> Self {
        Self {
            workspaces: WorkspaceRepo::new(db.clone()),
            sessions: SessionRepo::new(db.clone()),
            messages: MessageRepo::new(db.clone()),
            queued_prompts: QueuedPromptRepo::new(db.clone()),
            delegations: DelegationRepo::new(db),
        }
    }

    /// 全部工作区 + 活动会话（已归档会话不在其中，置顶行排最前）。
    pub fn list(&self) -> DbResult<Vec<WorkspaceNode>> {
        let workspaces = self.workspaces.list(0, PAGE_LIMIT)?;
        let mut nodes = Vec::with_capacity(workspaces.len());
        for workspace in workspaces {
            let mut sessions =
                self.sessions
                    .list_by_workspace_active(&workspace.id, 0, PAGE_LIMIT)?;
            // 委托子会话只在发起它的主会话里以卡片形式出现，不再占侧栏一行。
            sessions.retain(|session| session.parent_session_id.is_none());
            nodes.push(WorkspaceNode {
                workspace,
                sessions,
            });
        }
        Ok(nodes)
    }

    /// 全部已归档会话（跨工作区，最近归档的在前）。
    ///
    /// 与 [`Self::list`] 同一套口径：委托子会话不进侧栏，已归档会话只在
    /// 「已归档」区出现，不回到活动树 / 首页 Pickup。
    pub fn list_archived(&self) -> DbResult<Vec<ArchivedSession>> {
        let workspaces = self.workspaces.list(0, PAGE_LIMIT)?;
        let mut archived = Vec::new();
        for workspace in workspaces {
            let mut sessions =
                self.sessions
                    .list_archived_by_workspace(&workspace.id, 0, PAGE_LIMIT)?;
            sessions.retain(|session| session.parent_session_id.is_none());
            for session in sessions {
                archived.push(ArchivedSession {
                    workspace_id: workspace.id.clone(),
                    workspace_name: workspace.name.clone(),
                    session,
                });
            }
        }
        Ok(archived)
    }

    /// 活动会话中已置顶的 id 集合。
    pub fn pinned_session_ids(&self) -> DbResult<HashSet<String>> {
        Ok(self.sessions.pinned_ids()?.into_iter().collect())
    }

    /// 置顶 / 取消置顶会话。
    pub fn set_session_pinned(&self, id: &str, pinned: bool) -> DbResult<bool> {
        self.sessions.set_pinned(id, pinned)
    }

    /// 归档会话（写入 `archived_at`，从活动树移出）。
    pub fn archive_session(&self, id: &str) -> DbResult<bool> {
        self.sessions.set_archived(id, true)
    }

    /// 恢复已归档会话（清空 `archived_at`）。
    pub fn restore_session(&self, id: &str) -> DbResult<bool> {
        self.sessions.set_archived(id, false)
    }

    /// 读取会话的置顶 / 归档时间戳（测试断言持久化状态用）。
    #[cfg(test)]
    pub fn session_activity(&self, id: &str) -> DbResult<Option<SessionPinArchive>> {
        self.sessions.activity(id)
    }

    /// 添加本地仓库；同一路径已存在时直接返回原有工作区。
    pub fn add_workspace(&self, root: &Path) -> DbResult<Workspace> {
        let root_path = root.to_string_lossy().to_string();
        if let Some(existing) = self.workspaces.get_by_root_path(&root_path)? {
            return Ok(existing);
        }
        let name = root
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| root_path.clone());
        let mut workspace = Workspace::new(name, root_path);
        workspace.updated_at = agents_db::now_ms();
        self.workspaces.insert(&workspace)?;
        Ok(workspace)
    }

    /// 移除工作区（会话由外键级联删除）。
    pub fn remove_workspace(&self, id: &str) -> DbResult<bool> {
        self.workspaces.delete(id)
    }

    /// 在工作区下新建一个空闲会话。
    #[cfg(test)]
    pub fn create_session(&self, workspace_id: &str) -> DbResult<Session> {
        let session = Session::new(workspace_id, "workbench", "新会话");
        self.sessions.insert(&session)?;
        Ok(session)
    }

    /// 删掉历史遗留的空「新会话」行：早期每点一次新建会话就落库一条，
    /// 没发过消息的会话没有任何可恢复内容。只清理标题仍是默认值、
    /// 既没有消息也没有排队消息的，用户自己改过名的或还留着待发队列的保留。
    pub fn prune_empty_sessions(&self) -> DbResult<usize> {
        let mut removed = 0;
        for workspace in self.workspaces.list(0, PAGE_LIMIT)? {
            for session in self
                .sessions
                .list_by_workspace_active(&workspace.id, 0, PAGE_LIMIT)?
            {
                if session.title != "新会话"
                    || self.messages.count(&session.id)? > 0
                    || self.queued_prompts.count_by_session(&session.id)? > 0
                {
                    continue;
                }
                if self.sessions.delete(&session.id)? {
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }

    /// 写入一个调用方已经构造好的会话（草稿会话在第一条消息时落库）。
    pub fn insert_session(&self, session: &Session) -> DbResult<()> {
        self.sessions.insert(session)
    }

    /// 已导入会话的外部历史路径集合（导入面板标记「已导入」用）。
    pub fn imported_external_paths(&self) -> DbResult<HashSet<String>> {
        let mut paths = HashSet::new();
        let mut offset = 0;
        loop {
            let page = self.sessions.list_external(offset, PAGE_LIMIT)?;
            let count = page.len() as i64;
            for session in page {
                if let Some(path) = session.external_path {
                    if !path.is_empty() {
                        paths.insert(path);
                    }
                }
            }
            if count < PAGE_LIMIT {
                break;
            }
            offset += PAGE_LIMIT;
        }
        Ok(paths)
    }

    /// 按外部历史路径查找已导入的会话（去重）。
    pub fn find_imported_session(&self, external_path: &str) -> DbResult<Option<Session>> {
        self.sessions.get_by_external_path(external_path)
    }

    /// 导入一个外部历史会话：写入会话与消息，消息整批在一个事务里落库。
    ///
    /// 同一 `external_path` 只允许导入一次；消息写入失败时删掉刚建的会话行，
    /// 不留一个没有消息的空壳。
    pub fn import_transcript_session(
        &self,
        workspace_id: &str,
        transcript: &ImportedTranscript,
    ) -> Result<Session, String> {
        let workspace = self
            .workspaces
            .get(workspace_id)
            .map_err(|error| format!("读取工作区失败：{error}"))?;
        if workspace.is_none() {
            return Err("当前工作区不存在，无法导入会话".to_string());
        }
        let external_path = import::external_path_key(transcript);
        if let Some(existing) = self
            .sessions
            .get_by_external_path(&external_path)
            .map_err(|error| format!("检查已导入会话失败：{error}"))?
        {
            return Err(format!("该会话已导入（{}）", existing.title));
        }
        let (session, messages) = import::build_import(workspace_id, transcript);
        self.sessions
            .insert(&session)
            .map_err(|error| format!("写入导入会话失败：{error}"))?;
        if let Err(error) = self.messages.insert_many(&messages) {
            let _ = self.sessions.delete(&session.id);
            return Err(format!("写入导入消息失败：{error}"));
        }
        Ok(session)
    }

    /// 重命名会话；空白标题视为无操作。
    pub fn rename_session(&self, id: &str, title: &str) -> DbResult<bool> {
        let title = title.trim();
        if title.is_empty() {
            return Ok(false);
        }
        self.sessions.rename(id, title)
    }

    /// 删除会话。
    pub fn delete_session(&self, id: &str) -> DbResult<bool> {
        self.sessions.delete(id)
    }

    /// 记录 Agent 侧的会话 id（`session/new` / `session/load` 返回），重启后续接用。
    pub fn set_acp_session(&self, id: &str, acp_session_id: &str) -> DbResult<bool> {
        self.sessions.set_acp_session_id(id, Some(acp_session_id))
    }

    /// 标记会话的运行状态（M1a 只用于失败 / 空闲切换）。
    #[cfg(test)]
    pub fn set_session_status(&self, id: &str, status: agents_db::SessionStatus) -> DbResult<bool> {
        self.sessions.update_status(id, status)
    }

    /// 按 id 取会话（委托子会话不在侧栏快照里）。
    pub fn get_session(&self, id: &str) -> DbResult<Option<Session>> {
        self.sessions.get(id)
    }

    /// 某个主会话下的全部委托（按创建时间正序）。
    pub fn list_delegations(&self, parent_session_id: &str) -> DbResult<Vec<Delegation>> {
        self.delegations
            .list_by_parent(parent_session_id, 0, PAGE_LIMIT)
    }

    /// 登记一条委托。
    pub fn insert_delegation(&self, delegation: &Delegation) -> DbResult<()> {
        self.delegations.insert(delegation)
    }

    pub fn finish_delegation(
        &self,
        id: &str,
        status: &str,
        message: &str,
        result_summary: Option<&str>,
        error: Option<&str>,
    ) -> DbResult<bool> {
        self.delegations
            .finish(id, status, message, result_summary, error)
    }

    /// 启动时把上次退出时仍在跑的委托标成中断。
    pub fn recover_interrupted_delegations(&self) -> DbResult<usize> {
        self.delegations.recover_interrupted()
    }

    /// 读取某会话的排队消息（按发送顺序）与暂停态。
    pub fn list_queued_prompts(&self, session_id: &str) -> DbResult<QueuedPromptSnapshot> {
        let mut prompts = Vec::new();
        let mut paused = false;
        let mut offset = 0;
        loop {
            let page = self
                .queued_prompts
                .list_by_session(session_id, offset, PAGE_LIMIT)?;
            let count = page.len() as i64;
            for row in page {
                paused |= row.paused;
                prompts.push(StoredQueuedPrompt {
                    text: row.text,
                    files_json: row.files_json,
                    images_json: row.images_json,
                });
            }
            if count < PAGE_LIMIT {
                break;
            }
            offset += PAGE_LIMIT;
        }
        Ok(QueuedPromptSnapshot { prompts, paused })
    }

    /// 把某会话的整个队列（顺序 + 暂停态）写入库中：事务内整队替换。
    pub fn save_queued_prompts(
        &self,
        session_id: &str,
        prompts: &[StoredQueuedPrompt],
        paused: bool,
    ) -> DbResult<()> {
        let drafts: Vec<QueuedPromptDraft> = prompts
            .iter()
            .map(|prompt| QueuedPromptDraft {
                text: prompt.text.clone(),
                files_json: prompt.files_json.clone(),
                images_json: prompt.images_json.clone(),
            })
            .collect();
        self.queued_prompts
            .save_for_session(session_id, &drafts, paused)
    }

    /// 删除某会话的全部排队消息（删会话 / 清理会话状态时用）。
    pub fn delete_queued_prompts(&self, session_id: &str) -> DbResult<usize> {
        self.queued_prompts.delete_by_session(session_id)
    }

    /// 清空某会话的排队消息（队列卡片「清空」用）。
    pub fn clear_queued_prompts(&self, session_id: &str) -> DbResult<usize> {
        self.queued_prompts.delete_by_session(session_id)
    }
}

#[cfg(test)]
mod tests {
    use super::WorkbenchStore;
    use agents_db::SessionStatus;
    use std::path::Path;

    #[test]
    fn workspace_and_session_crud_roundtrips() -> Result<(), Box<dyn std::error::Error>> {
        let store = WorkbenchStore::open_in_memory()?;
        let workspace = store.add_workspace(Path::new("/tmp/melody-workbench-alpha"))?;
        assert_eq!(workspace.name, "melody-workbench-alpha");
        // 同一路径重复添加必须复用原工作区，不产生第二行。
        let again = store.add_workspace(Path::new("/tmp/melody-workbench-alpha"))?;
        assert_eq!(again.id, workspace.id);
        assert_eq!(store.list()?.len(), 1);

        let session = store.create_session(&workspace.id)?;
        store.rename_session(&session.id, "修登录崩溃")?;
        store.set_session_status(&session.id, SessionStatus::Error)?;

        let nodes = store.list()?;
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].sessions.len(), 1);
        assert_eq!(nodes[0].sessions[0].title, "修登录崩溃");
        assert_eq!(nodes[0].sessions[0].status, SessionStatus::Error);

        assert!(store.delete_session(&session.id)?);
        assert!(store.list()?[0].sessions.is_empty());
        assert!(store.remove_workspace(&workspace.id)?);
        assert!(store.list()?.is_empty());
        Ok(())
    }

    /// 只清理默认标题且没有消息、也没有排队消息的会话；改过名的、发过消息的、
    /// 还有待发排队消息的都留着（删了会经外键级联丢队列）。
    #[test]
    fn prune_empty_sessions_keeps_titled_and_used_sessions(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use super::StoredQueuedPrompt;

        let store = WorkbenchStore::open_in_memory()?;
        let workspace = store.add_workspace(Path::new("/tmp/melody-prune"))?;
        let empty = store.create_session(&workspace.id)?;
        let titled = store.create_session(&workspace.id)?;
        store.rename_session(&titled.id, "自留地")?;
        let used = store.create_session(&workspace.id)?;
        store.messages.insert(&agents_db::Message::new(
            used.id.clone(),
            agents_db::MessageRole::User,
            "你好",
        ))?;
        let queued_only = store.create_session(&workspace.id)?;
        store.save_queued_prompts(
            &queued_only.id,
            &[StoredQueuedPrompt {
                text: "重启后还要发".to_string(),
                files_json: None,
                images_json: None,
            }],
            true,
        )?;

        assert_eq!(store.prune_empty_sessions()?, 1);
        let ids: Vec<String> = store.list()?[0]
            .sessions
            .iter()
            .map(|session| session.id.clone())
            .collect();
        assert!(!ids.contains(&empty.id), "空的新会话应被清理");
        assert!(ids.contains(&titled.id), "改过名的会话应保留");
        assert!(ids.contains(&used.id), "发过消息的会话应保留");
        assert!(
            ids.contains(&queued_only.id),
            "只有排队消息、还没落消息行的会话也必须保留"
        );
        let snapshot = store.list_queued_prompts(&queued_only.id)?;
        assert_eq!(snapshot.prompts.len(), 1, "排队消息不得被清理级联删掉");
        assert!(snapshot.paused);
        Ok(())
    }

    fn imported_transcript(path: &str) -> agents_acp::ImportedTranscript {
        use agents_acp::{TranscriptMessage, TranscriptRole};
        agents_acp::ImportedTranscript {
            agent_id: "claude-code".to_string(),
            source_path: std::path::PathBuf::from(path),
            title: "外部会话".to_string(),
            updated_at: Some(1_000),
            messages: vec![
                TranscriptMessage {
                    role: TranscriptRole::User,
                    content: "先看登录流程".to_string(),
                    thinking: String::new(),
                    tool_calls: Vec::new(),
                    created_at: Some(100),
                },
                TranscriptMessage {
                    role: TranscriptRole::Assistant,
                    content: "登录走 OAuth".to_string(),
                    thinking: "先读 auth.rs".to_string(),
                    tool_calls: Vec::new(),
                    created_at: Some(200),
                },
            ],
            native_session_id: None,
        }
    }

    #[test]
    fn import_transcript_session_writes_session_and_messages(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let store = WorkbenchStore::open_in_memory()?;
        let workspace = store.add_workspace(Path::new("/tmp/melody-import"))?;
        let transcript = imported_transcript("/tmp/external/session.jsonl");

        let session = store
            .import_transcript_session(&workspace.id, &transcript)
            .map_err(|error| format!("导入失败：{error}"))?;
        assert_eq!(session.workspace_id, workspace.id);
        assert_eq!(session.agent_id, "claude-code");
        assert_eq!(session.title, "外部会话");
        assert_eq!(
            session.external_path.as_deref(),
            Some("/tmp/external/session.jsonl")
        );
        assert_eq!(session.created_at, 100);
        assert_eq!(session.updated_at, 1_000);

        let messages = store.messages.list_page(&session.id, 0, 10)?;
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].content_md, "先看登录流程");
        assert_eq!(messages[1].content_md, "登录走 OAuth");
        assert_eq!(messages[1].thinking_md.as_deref(), Some("先读 auth.rs"));

        assert!(store
            .imported_external_paths()?
            .contains("/tmp/external/session.jsonl"));
        assert_eq!(
            store
                .find_imported_session("/tmp/external/session.jsonl")?
                .map(|found| found.id),
            Some(session.id.clone())
        );
        let nodes = store.list()?;
        assert_eq!(nodes[0].sessions.len(), 1);
        assert_eq!(nodes[0].sessions[0].id, session.id);
        Ok(())
    }

    #[test]
    fn import_transcript_session_rejects_duplicate_external_path(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let store = WorkbenchStore::open_in_memory()?;
        let workspace = store.add_workspace(Path::new("/tmp/melody-import-dedupe"))?;
        let transcript = imported_transcript("/tmp/external/same.jsonl");
        store
            .import_transcript_session(&workspace.id, &transcript)
            .map_err(|error| format!("首次导入失败：{error}"))?;

        let error = store
            .import_transcript_session(&workspace.id, &transcript)
            .err()
            .ok_or("重复导入必须报错")?;
        assert!(error.contains("已导入"), "{error}");
        let nodes = store.list()?;
        assert_eq!(nodes[0].sessions.len(), 1, "重复导入不能多出一行会话");
        let messages = store.messages.list_page(&nodes[0].sessions[0].id, 0, 10)?;
        assert_eq!(messages.len(), 2, "重复导入不能重复写消息");
        Ok(())
    }

    #[test]
    fn import_transcript_session_rejects_missing_workspace(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let store = WorkbenchStore::open_in_memory()?;
        let transcript = imported_transcript("/tmp/external/orphan.jsonl");
        let error = store
            .import_transcript_session("no-such-workspace", &transcript)
            .err()
            .ok_or("缺少工作区必须报错")?;
        assert!(error.contains("工作区不存在"), "{error}");
        assert!(store.list()?.is_empty());
        Ok(())
    }

    #[test]
    fn pin_and_archive_roundtrip_with_active_filter_and_restore(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let store = WorkbenchStore::open_in_memory()?;
        let workspace = store.add_workspace(Path::new("/tmp/melody-pin-archive"))?;
        let first = store.create_session(&workspace.id)?;
        let second = store.create_session(&workspace.id)?;

        assert!(store.set_session_pinned(&first.id, true)?);
        assert!(store.pinned_session_ids()?.contains(&first.id));
        let activity = store.session_activity(&first.id)?.ok_or("会话应当存在")?;
        assert!(activity.pinned_at.is_some(), "置顶时间戳应落库");
        assert_eq!(activity.archived_at, None);
        let nodes = store.list()?;
        assert_eq!(nodes[0].sessions[0].id, first.id, "置顶会话排最前");
        assert!(nodes[0]
            .sessions
            .iter()
            .any(|session| session.id == second.id));

        assert!(store.archive_session(&first.id)?);
        let activity = store.session_activity(&first.id)?.ok_or("会话应当存在")?;
        assert!(activity.archived_at.is_some(), "归档时间戳应落库");
        let nodes = store.list()?;
        assert!(
            nodes[0]
                .sessions
                .iter()
                .all(|session| session.id != first.id),
            "已归档会话不得出现在活动列表"
        );
        assert!(nodes[0]
            .sessions
            .iter()
            .any(|session| session.id == second.id));
        assert!(
            !store.pinned_session_ids()?.contains(&first.id),
            "归档会话不再计入活动置顶"
        );
        let archived = store.list_archived()?;
        assert_eq!(archived.len(), 1);
        assert_eq!(archived[0].session.id, first.id);
        assert_eq!(archived[0].workspace_id, workspace.id);
        assert_eq!(archived[0].workspace_name, workspace.name);

        // 启动清理不得删掉已归档会话（即便标题仍是默认的「新会话」）。
        assert_eq!(store.prune_empty_sessions()?, 1, "只清理活动空会话");
        assert!(store.get_session(&first.id)?.is_some());

        assert!(store.restore_session(&first.id)?);
        let activity = store.session_activity(&first.id)?.ok_or("会话应当存在")?;
        assert_eq!(activity.archived_at, None, "恢复必须清空归档时间戳");
        assert!(store.list()?[0]
            .sessions
            .iter()
            .any(|session| session.id == first.id));
        assert!(store.list_archived()?.is_empty());
        Ok(())
    }

    #[test]
    fn queued_prompts_roundtrip_order_pause_and_session_delete(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use super::StoredQueuedPrompt;

        let store = WorkbenchStore::open_in_memory()?;
        let workspace = store.add_workspace(Path::new("/tmp/melody-queued-host"))?;
        let first = store.create_session(&workspace.id)?;
        let second = store.create_session(&workspace.id)?;

        let empty = store.list_queued_prompts(&first.id)?;
        assert!(empty.prompts.is_empty());
        assert!(!empty.paused);

        let prompts = vec![
            StoredQueuedPrompt {
                text: "第一条".to_string(),
                files_json: Some(r#"[{"relative":"src/main.rs"}]"#.to_string()),
                images_json: None,
            },
            StoredQueuedPrompt {
                text: "第二条".to_string(),
                files_json: None,
                images_json: Some(r#"[{"name":"shot.png"}]"#.to_string()),
            },
        ];
        store.save_queued_prompts(&first.id, &prompts, true)?;
        store.save_queued_prompts(
            &second.id,
            &[StoredQueuedPrompt {
                text: "别的会话".to_string(),
                files_json: None,
                images_json: None,
            }],
            false,
        )?;

        let snapshot = store.list_queued_prompts(&first.id)?;
        assert_eq!(snapshot.prompts, prompts, "顺序与附件应原样还原");
        assert!(snapshot.paused, "暂停态应持久化");
        assert!(!store.list_queued_prompts(&second.id)?.paused);

        // 整队替换：删掉首条并解除暂停。
        store.save_queued_prompts(&first.id, &prompts[1..], false)?;
        let snapshot = store.list_queued_prompts(&first.id)?;
        assert_eq!(snapshot.prompts.len(), 1);
        assert_eq!(snapshot.prompts[0].text, "第二条");
        assert!(!snapshot.paused);

        // 清空只影响目标会话。
        assert_eq!(store.clear_queued_prompts(&first.id)?, 1);
        assert!(store.list_queued_prompts(&first.id)?.prompts.is_empty());
        assert_eq!(store.list_queued_prompts(&second.id)?.prompts.len(), 1);

        // 删会话：外键级联清掉该会话的排队行。
        store.save_queued_prompts(&first.id, &prompts, false)?;
        assert_eq!(store.delete_queued_prompts(&first.id)?, 2);
        assert!(store.list_queued_prompts(&first.id)?.prompts.is_empty());

        store.save_queued_prompts(&first.id, &prompts, false)?;
        assert!(store.delete_session(&first.id)?);
        assert!(
            store.list_queued_prompts(&first.id)?.prompts.is_empty(),
            "删会话必须级联删除排队消息"
        );
        assert_eq!(
            store.list_queued_prompts(&second.id)?.prompts.len(),
            1,
            "其他会话的排队消息不受影响"
        );
        Ok(())
    }
}
