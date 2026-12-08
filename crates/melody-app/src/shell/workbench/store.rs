//! 工作台的工作区 / 会话存储。
//!
//! 实体数据只有 SQLite 一个真源：`<config_root>/workbench/workbench.db`，
//! 复用 `agents-db` 的 `workspaces` / `sessions` 两张表与仓储。界面偏好
//! （选中项、抽屉高度）留在 `config.json`，这里不重复保存。

use std::path::{Path, PathBuf};

use agents_db::{Db, DbResult, Session, SessionRepo, Workspace, WorkspaceRepo};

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

/// 一个工作区及其会话（按最近活动排序）。
#[derive(Debug, Clone)]
pub struct WorkspaceNode {
    /// 工作区实体。
    pub workspace: Workspace,
    /// 会话，最近活动的在前。
    pub sessions: Vec<Session>,
}

/// 工作台存储入口。
pub struct WorkbenchStore {
    workspaces: WorkspaceRepo,
    sessions: SessionRepo,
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
            sessions: SessionRepo::new(db),
        }
    }

    /// 全部工作区 + 会话。
    pub fn list(&self) -> DbResult<Vec<WorkspaceNode>> {
        let workspaces = self.workspaces.list(0, PAGE_LIMIT)?;
        let mut nodes = Vec::with_capacity(workspaces.len());
        for workspace in workspaces {
            let sessions = self
                .sessions
                .list_by_workspace(&workspace.id, 0, PAGE_LIMIT)?;
            nodes.push(WorkspaceNode {
                workspace,
                sessions,
            });
        }
        Ok(nodes)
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
    pub fn create_session(&self, workspace_id: &str) -> DbResult<Session> {
        let session = Session::new(workspace_id, "workbench", "新会话");
        self.sessions.insert(&session)?;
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
}
