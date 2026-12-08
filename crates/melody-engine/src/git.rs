//! Git 与 Worktree 的引擎侧封装。
//!
//! 全部细节交给 `agents-git`（系统 git、零 libgit2），这一层只做三件事：
//! 把实现结果收敛成可直接渲染的视图、把写操作统一收敛为「操作后状态快照」、
//! 把冲突/脏工作区这类保护性拒绝翻成中文错误。
//!
//! 所有函数都是阻塞的，由引擎用 `spawn_blocking` 调用。

use std::{fs, path::Path};

use agents_git::{FileStatus, GitRepo, RepoStatus};

use crate::types::{
    GitBranchView, GitCmd, GitFileView, GitOutcome, GitStatusView, GitWorktreeView,
};

/// 单文件 diff 预览上限（字节）。
const DIFF_PREVIEW_BYTES: usize = 512 * 1024;
/// 未跟踪文件合成 diff 时最多展示的行数。
const UNTRACKED_PREVIEW_LINES: usize = 400;

/// 一次 Git 操作失败。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GitOpError {
    /// 失败的操作（中文，直接展示）。
    pub action: String,
    /// 原因（`agents-git` 的中文错误文案）。
    pub message: String,
}

impl GitOpError {
    fn new(action: &str, message: impl Into<String>) -> Self {
        Self {
            action: action.to_string(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for GitOpError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}：{}", self.action, self.message)
    }
}

impl std::error::Error for GitOpError {}

type Result<T, E = GitOpError> = std::result::Result<T, E>;

/// 在阻塞线程里执行一条 Git 命令。
pub(crate) fn run(command: GitCmd) -> Result<GitOutcome> {
    match command {
        GitCmd::Status { root } => status(&root),
        GitCmd::Diff { root, path, staged } => diff(&root, &path, staged),
        GitCmd::Stage { root, path } => {
            let repo = open(&root, "暂存")?;
            repo.stage(std::slice::from_ref(&path))
                .map_err(|error| GitOpError::new("暂存", error.to_string()))?;
            status_of(repo)
        }
        GitCmd::Unstage { root, path } => {
            let repo = open(&root, "取消暂存")?;
            repo.unstage(std::slice::from_ref(&path))
                .map_err(|error| GitOpError::new("取消暂存", error.to_string()))?;
            status_of(repo)
        }
        GitCmd::Discard { root, path } => {
            let repo = open(&root, "丢弃改动")?;
            let current = repo
                .status()
                .map_err(|error| GitOpError::new("丢弃改动", error.to_string()))?;
            if current.find(&path).is_some_and(|file| file.conflicted) {
                return Err(GitOpError::new(
                    "丢弃改动",
                    "冲突文件需要手动解决，不能在面板里直接丢弃",
                ));
            }
            repo.discard(std::slice::from_ref(&path))
                .map_err(|error| GitOpError::new("丢弃改动", error.to_string()))?;
            status_of(repo)
        }
        GitCmd::StageAll { root } => {
            let repo = open(&root, "全部暂存")?;
            repo.stage_all()
                .map_err(|error| GitOpError::new("全部暂存", error.to_string()))?;
            status_of(repo)
        }
        GitCmd::UnstageAll { root } => {
            let repo = open(&root, "全部取消暂存")?;
            repo.unstage_all()
                .map_err(|error| GitOpError::new("全部取消暂存", error.to_string()))?;
            status_of(repo)
        }
        GitCmd::Commit { root, message } => {
            let repo = open(&root, "提交")?;
            repo.commit(&message, false)
                .map_err(|error| GitOpError::new("提交", error.to_string()))?;
            status_of(repo)
        }
        GitCmd::ListBranches { root } => branches(&root),
        GitCmd::CheckoutBranch { root, name } => {
            let repo = open(&root, "切换分支")?;
            repo.checkout_branch(&name)
                .map_err(|error| GitOpError::new("切换分支", error.to_string()))?;
            branch_list(repo)
        }
        GitCmd::CreateBranch { root, name } => {
            let repo = open(&root, "新建分支")?;
            repo.create_branch(&name)
                .map_err(|error| GitOpError::new("新建分支", error.to_string()))?;
            branch_list(repo)
        }
        GitCmd::ListWorktrees { root } => worktrees(&root),
        GitCmd::CreateWorktree { root, branch, path } => create_worktree(&root, &branch, &path),
        GitCmd::RemoveWorktree { root, path } => remove_worktree(&root, &path),
    }
}

fn open(root: &Path, action: &str) -> Result<GitRepo> {
    GitRepo::open(root).map_err(|error| GitOpError::new(action, error.to_string()))
}

fn status(root: &Path) -> Result<GitOutcome> {
    let repo = open(root, "读取 Git 状态")?;
    status_of(repo)
}

fn status_of(repo: GitRepo) -> Result<GitOutcome> {
    let status = repo
        .status()
        .map_err(|error| GitOpError::new("读取 Git 状态", error.to_string()))?;
    Ok(GitOutcome::Status {
        root: repo.root().display().to_string(),
        status: status_view(status),
    })
}

fn branches(root: &Path) -> Result<GitOutcome> {
    let repo = open(root, "读取分支")?;
    branch_list(repo)
}

fn branch_list(repo: GitRepo) -> Result<GitOutcome> {
    let branches = repo
        .branches()
        .map_err(|error| GitOpError::new("读取分支", error.to_string()))?;
    Ok(GitOutcome::Branches {
        root: repo.root().display().to_string(),
        branches: branches
            .into_iter()
            .map(|branch| GitBranchView {
                name: branch.name,
                current: branch.is_current,
            })
            .collect(),
    })
}

fn worktrees(root: &Path) -> Result<GitOutcome> {
    let repo = open(root, "读取 Worktree")?;
    worktree_list(repo)
}

fn worktree_list(repo: GitRepo) -> Result<GitOutcome> {
    let entries = repo
        .list_worktrees()
        .map_err(|error| GitOpError::new("读取 Worktree", error.to_string()))?;
    let mut views = Vec::with_capacity(entries.len());
    for entry in entries {
        let dirty = !entry.is_main && repo.worktree_dirty(&entry.path).unwrap_or(false);
        views.push(GitWorktreeView {
            path: entry.path.display().to_string(),
            branch: entry.branch,
            dirty,
            main: entry.is_main,
        });
    }
    Ok(GitOutcome::Worktrees {
        root: repo.root().display().to_string(),
        entries: views,
    })
}

fn create_worktree(root: &Path, branch: &str, target: &Path) -> Result<GitOutcome> {
    if !target.is_absolute() {
        return Err(GitOpError::new(
            "新建 Worktree",
            format!("路径必须是绝对路径：{}", target.display()),
        ));
    }
    let parent = target
        .parent()
        .ok_or_else(|| GitOpError::new("新建 Worktree", "目标没有父目录"))?;
    if !parent.is_dir() {
        return Err(GitOpError::new("新建 Worktree", "目标父目录不存在"));
    }
    let repo = open(root, "新建 Worktree")?.with_allowed_root(parent);
    repo.create_worktree(branch, target, None)
        .map_err(|error| GitOpError::new("新建 Worktree", error.to_string()))?;
    worktree_list(repo)
}

fn remove_worktree(root: &Path, target: &Path) -> Result<GitOutcome> {
    if !target.is_absolute() {
        return Err(GitOpError::new(
            "删除 Worktree",
            format!("路径必须是绝对路径：{}", target.display()),
        ));
    }
    let repo = open(root, "删除 Worktree")?.with_allowed_root(
        target
            .parent()
            .ok_or_else(|| GitOpError::new("删除 Worktree", "目标没有父目录"))?,
    );
    repo.remove_worktree(target, false)
        .map_err(|error| GitOpError::new("删除 Worktree", error.to_string()))?;
    worktree_list(repo)
}

fn diff(root: &Path, path: &str, staged: bool) -> Result<GitOutcome> {
    let repo = open(root, "读取 Diff")?;
    let mut text = if staged {
        let diffs = repo
            .diff_staged()
            .map_err(|error| GitOpError::new("读取 Diff", error.to_string()))?;
        diffs
            .files
            .iter()
            .find(|file| file.path == path || file.old_path.as_deref() == Some(path))
            .map(|file| file.to_unified_text())
            .unwrap_or_default()
    } else {
        let diffs = repo
            .diff_worktree(Some(Path::new(path)))
            .map_err(|error| GitOpError::new("读取 Diff", error.to_string()))?;
        diffs
            .files
            .iter()
            .find(|file| file.path == path || file.old_path.as_deref() == Some(path))
            .map(|file| file.to_unified_text())
            .unwrap_or_default()
    };
    if text.is_empty() && !staged {
        text = untracked_diff(&repo, path).unwrap_or_default();
    }
    if text.len() > DIFF_PREVIEW_BYTES {
        let mut end = DIFF_PREVIEW_BYTES;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    Ok(GitOutcome::Diff {
        root: repo.root().display().to_string(),
        path: path.to_string(),
        staged,
        text,
    })
}

/// 未跟踪文件 `git diff` 是空串：合成一段 `--- /dev/null` 的 unified diff，
/// 让面板里的预览仍然说清楚「这个文件是新加的、内容是什么」。
fn untracked_diff(repo: &GitRepo, path: &str) -> Option<String> {
    let status = repo.status().ok()?;
    if !status.find(path).is_some_and(|file| file.untracked) {
        return None;
    }
    let bytes = fs::read(
        crate::workspace::guard(repo.root(), path, "读取 Diff")
            .ok()?
            .1,
    )
    .ok()?;
    let content = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = content.lines().take(UNTRACKED_PREVIEW_LINES).collect();
    let mut out = format!("--- /dev/null\n+++ b/{path}\n");
    out.push_str(&format!("@@ -0,0 +1,{} @@\n", lines.len().max(1)));
    for line in lines {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    Some(out)
}

fn status_view(status: RepoStatus) -> GitStatusView {
    let mut staged = Vec::new();
    let mut unstaged = Vec::new();
    for file in &status.files {
        if file.conflicted {
            let entry = git_file(file, 'U');
            staged.push(entry.clone());
            unstaged.push(entry);
            continue;
        }
        if file.untracked {
            unstaged.push(git_file(file, '?'));
            continue;
        }
        if file.staged || file.index_status != '.' {
            staged.push(git_file(file, file.index_status));
        }
        if file.worktree_status != '.' {
            unstaged.push(git_file(file, file.worktree_status));
        }
    }
    GitStatusView {
        branch: status.branch,
        detached: status.detached,
        ahead: status.ahead,
        behind: status.behind,
        staged,
        unstaged,
    }
}

fn git_file(file: &FileStatus, status: char) -> GitFileView {
    GitFileView {
        path: file.path.clone(),
        status,
        untracked: file.untracked,
        conflicted: file.conflicted,
    }
}

#[cfg(test)]
mod tests {
    use std::{io::Write as _, path::Path, process::Command};

    use super::*;

    type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

    fn init_repo(root: &Path) -> TestResult {
        fs::create_dir_all(root)?;
        git(root, &["init", "-q"])?;
        git(root, &["checkout", "-q", "-b", "main"])?;
        let mut config = fs::OpenOptions::new()
            .append(true)
            .open(root.join(".git/config"))?;
        config.write_all(
            b"[user]\n\tname = Melody Test\n\temail = melody@example.com\n[commit]\n\tgpgsign = false\n",
        )?;
        fs::write(root.join("base.txt"), "base\n")?;
        git(root, &["add", "--", "base.txt"])?;
        git(root, &["commit", "-q", "-m", "init"])?;
        Ok(())
    }

    fn git(root: &Path, args: &[&str]) -> TestResult {
        let status = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()?;
        if !status.status.success() {
            return Err(format!(
                "git {:?} 失败：{}",
                args,
                String::from_utf8_lossy(&status.stderr)
            )
            .into());
        }
        Ok(())
    }

    fn expect_status(outcome: GitOutcome) -> TestResult<GitStatusView> {
        match outcome {
            GitOutcome::Status { status, .. } => Ok(status),
            other => Err(format!("期望状态事件，得到 {other:?}").into()),
        }
    }

    #[test]
    fn status_splits_mm_file_and_stages_per_file() -> TestResult {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("repo");
        init_repo(&root)?;
        fs::write(root.join("new.txt"), "new\n")?;
        fs::write(root.join("both.txt"), "one\n")?;
        git(&root, &["add", "--", "both.txt"])?;
        fs::write(root.join("both.txt"), "two\n")?;

        let status = expect_status(run(GitCmd::Status { root: root.clone() })?)?;
        assert_eq!(status.branch.as_deref(), Some("main"));
        assert!(status.staged.iter().any(|file| file.path == "both.txt"));
        assert!(status.unstaged.iter().any(|file| file.path == "both.txt"));
        let untracked = status
            .unstaged
            .iter()
            .find(|file| file.path == "new.txt")
            .ok_or("缺少未跟踪文件")?;
        assert_eq!(untracked.status, '?');
        assert!(untracked.untracked);

        let staged = expect_status(run(GitCmd::Stage {
            root: root.clone(),
            path: "new.txt".to_string(),
        })?)?;
        assert!(staged.staged.iter().any(|file| file.path == "new.txt"));
        assert!(!staged.unstaged.iter().any(|file| file.path == "new.txt"));

        let unstaged = expect_status(run(GitCmd::Unstage {
            root: root.clone(),
            path: "new.txt".to_string(),
        })?)?;
        assert!(!unstaged.staged.iter().any(|file| file.path == "new.txt"));

        let diff = run(GitCmd::Diff {
            root: root.clone(),
            path: "both.txt".to_string(),
            staged: false,
        })?;
        let GitOutcome::Diff { text, .. } = diff else {
            return Err("期望 diff 事件".into());
        };
        assert!(text.contains("+two"));

        let untracked_diff = run(GitCmd::Diff {
            root: root.clone(),
            path: "new.txt".to_string(),
            staged: false,
        })?;
        let GitOutcome::Diff { text, .. } = untracked_diff else {
            return Err("期望 diff 事件".into());
        };
        assert!(text.contains("+++ b/new.txt"));
        assert!(text.contains("+new"));

        run(GitCmd::StageAll { root: root.clone() })?;
        let committed = expect_status(run(GitCmd::Commit {
            root: root.clone(),
            message: "面板提交".to_string(),
        })?)?;
        assert!(committed.staged.is_empty());
        assert!(committed.unstaged.is_empty());

        git(&root, &["reset", "-q", "HEAD~1"])?;
        assert!(run(GitCmd::Discard {
            root,
            path: "base.txt".to_string(),
        })
        .is_ok());
        Ok(())
    }

    #[test]
    fn conflicted_file_is_marked_and_discard_is_rejected() -> TestResult {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("repo");
        init_repo(&root)?;
        git(&root, &["checkout", "-q", "-b", "feature"])?;
        fs::write(root.join("base.txt"), "feature\n")?;
        git(&root, &["commit", "-q", "-am", "feature"])?;
        git(&root, &["checkout", "-q", "main"])?;
        fs::write(root.join("base.txt"), "main\n")?;
        git(&root, &["commit", "-q", "-am", "main"])?;
        let merge = Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(["merge", "feature"])
            .output()?;
        assert!(!merge.status.success());

        let status = expect_status(run(GitCmd::Status { root: root.clone() })?)?;
        for list in [&status.staged, &status.unstaged] {
            let file = list
                .iter()
                .find(|file| file.path == "base.txt")
                .ok_or("冲突文件缺失")?;
            assert!(file.conflicted);
            assert_eq!(file.status, 'U');
        }

        let error = run(GitCmd::Discard {
            root,
            path: "base.txt".to_string(),
        });
        let Err(error) = error else {
            return Err("冲突文件不应允许丢弃".into());
        };
        assert!(error.message.contains("冲突"));
        Ok(())
    }

    #[test]
    fn worktree_lifecycle_protects_dirty_and_main() -> TestResult {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("repo");
        init_repo(&root)?;
        let target = temp.path().join("wt");
        let outcome = run(GitCmd::CreateWorktree {
            root: root.clone(),
            branch: "wt-branch".to_string(),
            path: target.clone(),
        })?;
        let GitOutcome::Worktrees { entries, .. } = outcome else {
            return Err("期望 worktree 列表".into());
        };
        let canonical = fs::canonicalize(&target)?;
        let created = entries
            .iter()
            .find(|entry| fs::canonicalize(&entry.path).is_ok_and(|path| path == canonical))
            .ok_or("缺少新建 worktree")?;
        assert_eq!(created.branch.as_deref(), Some("wt-branch"));
        assert!(!created.dirty);

        fs::write(target.join("dirty.txt"), "dirty\n")?;
        let dirty = run(GitCmd::RemoveWorktree {
            root: root.clone(),
            path: target.clone(),
        });
        let Err(error) = dirty else {
            return Err("脏 worktree 应被拦截".into());
        };
        assert!(error.message.contains("未提交"));

        fs::remove_file(target.join("dirty.txt"))?;
        run(GitCmd::RemoveWorktree {
            root: root.clone(),
            path: target.clone(),
        })?;
        assert!(!target.exists());

        let main = run(GitCmd::RemoveWorktree {
            root: root.clone(),
            path: root.clone(),
        });
        assert!(main.is_err());
        Ok(())
    }

    #[test]
    fn branches_list_and_switch() -> TestResult {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("repo");
        init_repo(&root)?;
        let outcome = run(GitCmd::CreateBranch {
            root: root.clone(),
            name: "work".to_string(),
        })?;
        let GitOutcome::Branches { branches, .. } = outcome else {
            return Err("期望分支列表".into());
        };
        assert!(branches.iter().any(|branch| branch.name == "work"));
        let switched = run(GitCmd::CheckoutBranch {
            root: root.clone(),
            name: "work".to_string(),
        })?;
        let GitOutcome::Branches { branches, .. } = switched else {
            return Err("期望分支列表".into());
        };
        assert!(branches
            .iter()
            .any(|branch| branch.name == "work" && branch.current));
        Ok(())
    }
}
