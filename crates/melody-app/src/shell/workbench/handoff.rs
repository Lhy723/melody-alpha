//! 会话分叉、Agent 交接与 Worktree 隔离的纯逻辑。
//!
//! 分叉与交接只读写工作台数据库（`agents-db`）和对话流文本，不碰 GPUI 布局；
//! Worktree 目标路径与分支名的推导也放在这里，方便单测。

use std::path::{Path, PathBuf};

use agents_db::{Db, DbResult, Message, MessageRepo, Session, SessionRepo};

/// 一次分叉最多复制的消息数（与工作台列表的分页上限一致）。
const MESSAGE_LIMIT: i64 = 500;
/// 交接上下文最多带多少条发言（从最近往前取）。
const HANDOFF_MAX_LINES: usize = 24;
/// 交接上下文里单条发言最多保留多少字符。
const HANDOFF_MAX_CHARS: usize = 4000;

/// 分叉截断点。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ForkPoint<'a> {
    /// 截至指定消息（含）。
    MessageId(&'a str),
    /// 截至第 N 条用户 / 助手消息（含，1 起）。
    Ordinal(usize),
}

/// 交接上下文里的一条发言。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HandoffLine {
    /// 是否用户发言。
    pub user: bool,
    /// 正文。
    pub text: String,
}

/// 打开工作台数据库（与 `WorkbenchStore` 指向同一个文件）。
///
/// 分叉需要读写消息表，而 `WorkbenchStore` 只暴露工作区 / 会话入口；
/// 这里用同一个路径另开一条连接，迁移是幂等的。
pub(super) fn open_workbench_db(path: &Path) -> DbResult<Db> {
    let db = Db::open(path)?;
    db.migrate()?;
    Ok(db)
}

/// 分叉会话：在同一工作区新建会话，复制截至 `point` 的消息。
///
/// 新会话不写 `parent_session_id`：那个字段留给委托子会话，写了会让分叉
/// 会话从侧栏消失。Agent 侧会话 id 也不继承，分叉是全新的 Agent 会话。
pub(super) fn fork_session(
    db: &Db,
    source: &Session,
    point: ForkPoint<'_>,
) -> Result<Session, String> {
    let messages = messages_through(db, &source.id, point)?;
    let mut fork = Session::new(
        source.workspace_id.clone(),
        source.agent_id.clone(),
        fork_title(&source.title),
    );
    fork.model = source.model.clone();
    fork.reasoning_effort = source.reasoning_effort.clone();
    fork.mode = source.mode.clone();
    let sessions = SessionRepo::new(db.clone());
    sessions
        .insert(&fork)
        .map_err(|error| format!("写入分叉会话失败：{error}"))?;
    let copies: Vec<Message> = messages
        .iter()
        .map(|message| clone_message(message, &fork.id))
        .collect();
    if let Err(error) = MessageRepo::new(db.clone()).insert_many(&copies) {
        // 消息复制失败时删掉刚建的会话，不留一个空壳。
        let _ = sessions.delete(&fork.id);
        return Err(format!("复制会话消息失败：{error}"));
    }
    Ok(fork)
}

/// 读取截至分叉点的消息（时间升序）。
fn messages_through(
    db: &Db,
    session_id: &str,
    point: ForkPoint<'_>,
) -> Result<Vec<Message>, String> {
    let repo = MessageRepo::new(db.clone());
    let messages = match point {
        ForkPoint::MessageId(message_id) => {
            let messages = repo
                .list_through(session_id, message_id, MESSAGE_LIMIT)
                .map_err(|error| format!("读取会话消息失败：{error}"))?;
            if messages.is_empty() {
                return Err("找不到要分叉的消息，可能已被删除".to_string());
            }
            messages
        }
        ForkPoint::Ordinal(count) => {
            if count == 0 {
                return Err("这条消息没有可分叉的内容".to_string());
            }
            let all = repo
                .list_page(session_id, 0, MESSAGE_LIMIT)
                .map_err(|error| format!("读取会话消息失败：{error}"))?;
            all.into_iter().take(count).collect()
        }
    };
    if messages.is_empty() {
        return Err("当前会话还没有可分叉的消息".to_string());
    }
    Ok(messages)
}

/// 复制一条消息到新会话：保留正文、思考、工具卡与用量，换新 id 与归属会话。
fn clone_message(source: &Message, session_id: &str) -> Message {
    let mut copy = Message::new(session_id, source.role, source.content_md.clone());
    copy.thinking_md = source.thinking_md.clone();
    copy.tool_calls_json = source.tool_calls_json.clone();
    copy.inline_diffs_json = source.inline_diffs_json.clone();
    copy.ui_render_json = source.ui_render_json.clone();
    copy.input_tokens = source.input_tokens;
    copy.output_tokens = source.output_tokens;
    copy.cache_read_tokens = source.cache_read_tokens;
    copy.created_at = source.created_at;
    copy
}

/// 分叉会话标题：沿用原名并加后缀，空标题给一个可读的默认值。
fn fork_title(title: &str) -> String {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        "分叉会话".to_string()
    } else {
        format!("{trimmed} · 分叉")
    }
}

/// 交接会话标题。
pub(super) fn handoff_title(title: &str) -> String {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        "交接会话".to_string()
    } else {
        format!("{trimmed} · 交接")
    }
}

/// 从当前对话构造交接提示词：把最近的用户 / 助手正文交给新 Agent。
///
/// 只带正文，不带工具卡与思考：新 Agent 需要的是任务脉络，不是旧工具输出。
pub(super) fn handoff_prompt(lines: &[HandoffLine]) -> String {
    let start = lines.len().saturating_sub(HANDOFF_MAX_LINES);
    let mut prompt = String::from(
        "你正在接手另一个 Agent 的会话。以下是此前的对话上下文，请在此基础上继续完成用户的任务。\n\n## 对话上下文\n",
    );
    for line in &lines[start..] {
        let speaker = if line.user { "用户" } else { "助手" };
        let text = truncate_chars(line.text.trim(), HANDOFF_MAX_CHARS);
        prompt.push_str("\n### ");
        prompt.push_str(speaker);
        prompt.push('\n');
        prompt.push_str(&text);
        prompt.push('\n');
    }
    prompt.push_str(
        "\n## 你的任务\n请先确认你理解了上述上下文，然后继续处理尚未完成的工作；如果上下文不足以判断下一步，先向用户确认。",
    );
    prompt
}

/// 按字符截断（不切坏多字节字符），超出时追加省略标记。
fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(max).collect();
    cut.push_str("…（已截断）");
    cut
}

/// 工作区是否是 Git 仓库（主仓库的 `.git` 目录或 Worktree 的 `.git` 文件）。
pub(super) fn is_git_workspace(root: &Path) -> bool {
    root.join(".git").exists()
}

/// 新 Worktree 的分支名与目标路径：`melody/wt-<n>` 与 `<repo>-worktree-<n>`。
///
/// `taken` 是已知被占用的分支名（当前分支、分支列表与 Worktree 列表），
/// 路径已存在或分支已占用时递增序号，避免撞名。
pub(super) fn next_worktree_target(root: &Path, taken: &[String]) -> (String, PathBuf) {
    let repo_name = root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "workspace".to_string());
    let parent = root.parent().unwrap_or(root);
    let mut index = 1usize;
    loop {
        let branch = format!("melody/wt-{index}");
        let path = parent.join(format!("{repo_name}-worktree-{index}"));
        let branch_taken = taken.iter().any(|name| name == &branch);
        if !branch_taken && !path.exists() {
            return (branch, path);
        }
        index += 1;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::*;
    use agents_db::{MessageRole, Workspace, WorkspaceRepo};

    fn seeded_db() -> Result<(Db, Session), String> {
        let db = Db::open_in_memory().map_err(|error| error.to_string())?;
        db.migrate().map_err(|error| error.to_string())?;
        let workspace = Workspace::new("repo", "/tmp/repo");
        WorkspaceRepo::new(db.clone())
            .insert(&workspace)
            .map_err(|error| error.to_string())?;
        let mut session = Session::new(&workspace.id, "claude-code", "修登录崩溃");
        session.model = Some("claude-sonnet-4".to_string());
        session.mode = Some("agent".to_string());
        session.acp_session_id = Some("acp-old".to_string());
        SessionRepo::new(db.clone())
            .insert(&session)
            .map_err(|error| error.to_string())?;
        let repo = MessageRepo::new(db.clone());
        let mut user = Message::new(&session.id, MessageRole::User, "先看登录流程");
        user.created_at = 1;
        let mut assistant = Message::new(&session.id, MessageRole::Assistant, "登录走 OAuth");
        assistant.created_at = 2;
        assistant.thinking_md = Some("先读 auth.rs".to_string());
        assistant.tool_calls_json = Some("[]".to_string());
        assistant.input_tokens = 12;
        assistant.output_tokens = 34;
        let mut follow_up = Message::new(&session.id, MessageRole::User, "再补一个测试");
        follow_up.created_at = 3;
        repo.insert_many(&[user, assistant, follow_up])
            .map_err(|error| error.to_string())?;
        Ok((db, session))
    }

    #[test]
    fn fork_session_copies_messages_through_anchor() -> Result<(), String> {
        let (db, source) = seeded_db()?;
        let messages = MessageRepo::new(db.clone())
            .list_page(&source.id, 0, 10)
            .map_err(|error| error.to_string())?;
        let anchor = &messages[1].id;

        let fork = fork_session(&db, &source, ForkPoint::MessageId(anchor))?;
        assert_eq!(fork.workspace_id, source.workspace_id);
        assert_eq!(fork.agent_id, source.agent_id);
        assert_eq!(fork.title, "修登录崩溃 · 分叉");
        assert_eq!(fork.model.as_deref(), Some("claude-sonnet-4"));
        assert_eq!(fork.mode.as_deref(), Some("agent"));
        assert!(fork.acp_session_id.is_none(), "分叉不继承 Agent 会话 id");
        assert!(fork.parent_session_id.is_none(), "分叉不能写成委托子会话");

        let copied = MessageRepo::new(db.clone())
            .list_page(&fork.id, 0, 10)
            .map_err(|error| error.to_string())?;
        assert_eq!(copied.len(), 2, "只复制到锚点为止");
        assert_eq!(copied[0].content_md, "先看登录流程");
        assert_eq!(copied[1].content_md, "登录走 OAuth");
        assert_eq!(copied[1].thinking_md.as_deref(), Some("先读 auth.rs"));
        assert_eq!(copied[1].input_tokens, 12);
        assert_eq!(copied[1].output_tokens, 34);
        assert_ne!(copied[0].id, messages[0].id, "复制出的消息要有新 id");
        assert_eq!(copied[0].session_id, fork.id);

        let original = MessageRepo::new(db.clone())
            .list_page(&source.id, 0, 10)
            .map_err(|error| error.to_string())?;
        assert_eq!(original.len(), 3, "原会话消息不受影响");
        Ok(())
    }

    #[test]
    fn fork_session_ordinal_copies_prefix() -> Result<(), String> {
        let (db, source) = seeded_db()?;
        let fork = fork_session(&db, &source, ForkPoint::Ordinal(1))?;
        let copied = MessageRepo::new(db.clone())
            .list_page(&fork.id, 0, 10)
            .map_err(|error| error.to_string())?;
        assert_eq!(copied.len(), 1);
        assert_eq!(copied[0].content_md, "先看登录流程");

        let whole = fork_session(&db, &source, ForkPoint::Ordinal(3))?;
        let copied = MessageRepo::new(db.clone())
            .list_page(&whole.id, 0, 10)
            .map_err(|error| error.to_string())?;
        assert_eq!(copied.len(), 3);
        Ok(())
    }

    #[test]
    fn fork_session_reports_missing_anchor_and_empty_source() -> Result<(), String> {
        let (db, source) = seeded_db()?;
        let missing = fork_session(&db, &source, ForkPoint::MessageId("no-such-message"));
        assert!(missing.is_err(), "锚点不存在要报错而不是静默建空会话");
        let sessions = SessionRepo::new(db.clone())
            .list_by_workspace(&source.workspace_id, 0, 10)
            .map_err(|error| error.to_string())?;
        assert_eq!(sessions.len(), 1, "失败时不能留下空壳会话");

        let empty = Session::new(&source.workspace_id, "claude-code", "空会话");
        SessionRepo::new(db.clone())
            .insert(&empty)
            .map_err(|error| error.to_string())?;
        assert!(fork_session(&db, &empty, ForkPoint::Ordinal(1)).is_err());
        Ok(())
    }

    #[test]
    fn handoff_prompt_keeps_recent_lines_and_truncates_long_text() {
        let mut lines: Vec<HandoffLine> = (0..30)
            .map(|index| HandoffLine {
                user: index % 2 == 0,
                text: format!("第 {index} 条"),
            })
            .collect();
        lines.push(HandoffLine {
            user: false,
            text: "长".repeat(HANDOFF_MAX_CHARS + 10),
        });
        let prompt = handoff_prompt(&lines);
        assert!(prompt.contains("你正在接手另一个 Agent 的会话"));
        assert!(prompt.contains("### 用户"));
        assert!(prompt.contains("### 助手"));
        assert!(!prompt.contains("第 0 条"), "只带最近的消息");
        assert!(prompt.contains("第 29 条"));
        assert!(prompt.contains("…（已截断）"));
        assert!(prompt.contains("## 你的任务"));
    }

    #[test]
    fn handoff_title_handles_blank() {
        assert_eq!(handoff_title("  "), "交接会话");
        assert_eq!(handoff_title("修登录"), "修登录 · 交接");
    }

    #[test]
    fn next_worktree_target_skips_taken_branches_and_existing_paths() {
        let dir = tempfile::tempdir().expect("临时目录");
        let repo = dir.path().join("melody");
        std::fs::create_dir_all(&repo).expect("仓库目录");
        let taken = vec!["melody/wt-1".to_string()];
        let (branch, path) = next_worktree_target(&repo, &taken);
        assert_eq!(branch, "melody/wt-2");
        assert_eq!(path, dir.path().join("melody-worktree-2"));

        std::fs::create_dir_all(dir.path().join("melody-worktree-2")).expect("占位目录");
        let (branch, path) = next_worktree_target(&repo, &taken);
        assert_eq!(branch, "melody/wt-3");
        assert_eq!(path, dir.path().join("melody-worktree-3"));
    }

    #[test]
    fn is_git_workspace_checks_dot_git() {
        let dir = tempfile::tempdir().expect("临时目录");
        assert!(!is_git_workspace(dir.path()));
        std::fs::create_dir_all(dir.path().join(".git")).expect("占位 .git");
        assert!(is_git_workspace(dir.path()));
    }
}
