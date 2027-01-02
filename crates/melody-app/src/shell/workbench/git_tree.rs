//! Git 面板纯模型与后台只读查询：
//! - 把扁平的 `staged` / `unstaged` 合并成 Kettu 风格**自动压缩单子目录**的紧凑变更树；
//! - 异步读取 `git diff --numstat` / `git diff --cached --numstat`（含未跟踪小文件行数）；
//! - 异步读取 `git log` 提交历史。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::process::Command;

use melody_engine::GitStatusView;

/// Git 面板二级分页（对齐 Kettu `更改 | 历史 | Worktree`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum GitSubTab {
    #[default]
    Changes,
    History,
    Worktree,
}

impl GitSubTab {
    pub const ALL: [Self; 3] = [Self::Changes, Self::History, Self::Worktree];

    pub fn index(self) -> usize {
        match self {
            Self::Changes => 0,
            Self::History => 1,
            Self::Worktree => 2,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        Self::ALL.get(idx).copied().unwrap_or_default()
    }
}

/// 复选框三态（文件只有 `Unchecked` / `Checked`，文件夹支持 `Partial`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GitCheckState {
    Unchecked,
    Partial,
    Checked,
}

/// 拍平后的变更树显示行。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum GitTreeRow {
    Dir {
        /// 压缩后文件夹的完整相对路径（用作折叠 key）。
        path: String,
        /// 紧凑展示名（例如 `melody-app/src/shell`）。
        label: String,
        depth: usize,
        file_count: usize,
        /// 子树内所有文件的路径（点击文件夹勾选框时批量 stage / unstage）。
        all_paths: Vec<String>,
        check_state: GitCheckState,
        collapsed: bool,
    },
    File {
        path: String,
        name: String,
        depth: usize,
        status: char,
        staged: bool,
        untracked: bool,
        conflicted: bool,
        added: u32,
        removed: u32,
    },
}

/// 一条合并后的文件变更记录。
#[derive(Clone, Debug)]
struct MergedFile {
    path: String,
    status: char,
    staged: bool,
    untracked: bool,
    conflicted: bool,
}

/// 内部递归树节点。
#[derive(Default)]
struct TreeNode {
    dirs: BTreeMap<String, TreeNode>,
    files: Vec<MergedFile>,
}

/// 将 `GitStatusView` 构建为自动压缩单子目录的紧凑变更树行列表。
pub(super) fn build_git_tree(
    status: &GitStatusView,
    numstat: &HashMap<String, (u32, u32)>,
    collapsed: &BTreeSet<String>,
) -> (Vec<GitTreeRow>, usize) {
    let mut merged: BTreeMap<String, MergedFile> = BTreeMap::new();
    for f in &status.staged {
        merged.insert(
            f.path.clone(),
            MergedFile {
                path: f.path.clone(),
                status: f.status,
                staged: true,
                untracked: f.untracked,
                conflicted: f.conflicted,
            },
        );
    }
    for f in &status.unstaged {
        merged
            .entry(f.path.clone())
            .and_modify(|existing| {
                // `MM` 两侧都有改动时保留 `staged = true`（代表已加入暂存区）或取更紧急状态。
                if f.conflicted {
                    existing.conflicted = true;
                    existing.status = 'U';
                }
            })
            .or_insert_with(|| MergedFile {
                path: f.path.clone(),
                status: f.status,
                staged: false,
                untracked: f.untracked,
                conflicted: f.conflicted,
            });
    }

    let total_files = merged.len();
    let mut root = TreeNode::default();
    for file in merged.into_values() {
        let parts: Vec<&str> = file.path.split('/').filter(|s| !s.is_empty()).collect();
        let mut cursor = &mut root;
        if parts.len() > 1 {
            for dir in &parts[..parts.len() - 1] {
                cursor = cursor.dirs.entry((*dir).to_string()).or_default();
            }
        }
        cursor.files.push(file);
    }

    let mut rows = Vec::new();
    flatten_node(&root, "", 0, numstat, collapsed, &mut rows);
    (rows, total_files)
}

fn collect_all_files(node: &TreeNode, out: &mut Vec<(String, bool)>) {
    for f in &node.files {
        out.push((f.path.clone(), f.staged));
    }
    for child in node.dirs.values() {
        collect_all_files(child, out);
    }
}

fn check_state_for(items: &[(String, bool)]) -> GitCheckState {
    let staged_count = items.iter().filter(|(_, s)| *s).count();
    if staged_count == 0 {
        GitCheckState::Unchecked
    } else if staged_count == items.len() {
        GitCheckState::Checked
    } else {
        GitCheckState::Partial
    }
}

fn flatten_node(
    node: &TreeNode,
    prefix: &str,
    depth: usize,
    numstat: &HashMap<String, (u32, u32)>,
    collapsed: &BTreeSet<String>,
    rows: &mut Vec<GitTreeRow>,
) {
    // 1) 目录优先（与 Kettu 一致），并自动压缩只有一个子目录且无直接文件的链。
    for (dir_name, child) in &node.dirs {
        let mut label = dir_name.clone();
        let mut full_path = if prefix.is_empty() {
            dir_name.clone()
        } else {
            format!("{prefix}/{dir_name}")
        };
        let mut current = child;
        while current.files.is_empty() && current.dirs.len() == 1 {
            let Some((next_name, next_node)) = current.dirs.iter().next() else {
                break;
            };
            label.push('/');
            label.push_str(next_name);
            full_path.push('/');
            full_path.push_str(next_name);
            current = next_node;
        }

        let mut descendants = Vec::new();
        collect_all_files(current, &mut descendants);
        let file_count = descendants.len();
        let check_state = check_state_for(&descendants);
        let all_paths = descendants.into_iter().map(|(p, _)| p).collect();
        let is_collapsed = collapsed.contains(&full_path);

        rows.push(GitTreeRow::Dir {
            path: full_path.clone(),
            label,
            depth,
            file_count,
            all_paths,
            check_state,
            collapsed: is_collapsed,
        });
        if !is_collapsed {
            flatten_node(current, &full_path, depth + 1, numstat, collapsed, rows);
        }
    }

    // 2) 当前目录直接包含的文件。
    for file in &node.files {
        let name = file
            .path
            .rsplit('/')
            .next()
            .unwrap_or(&file.path)
            .to_string();
        let (added, removed) = numstat.get(&file.path).copied().unwrap_or((0, 0));
        rows.push(GitTreeRow::File {
            path: file.path.clone(),
            name,
            depth,
            status: file.status,
            staged: file.staged,
            untracked: file.untracked,
            conflicted: file.conflicted,
            added,
            removed,
        });
    }
}

/// 一条 Git 提交历史记录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GitCommitItem {
    pub hash: String,
    pub subject: String,
    pub author: String,
    pub timestamp_secs: i64,
    pub relative_time: String,
}

/// 将 Unix 秒时间戳格式化为 Kettu 同款简洁中文相对时间。
pub(super) fn format_relative_time_zh(ts_secs: i64, now_secs: i64) -> String {
    let diff = now_secs.saturating_sub(ts_secs).max(0);
    if diff < 60 {
        "刚刚".to_string()
    } else if diff < 3600 {
        format!("{} 分钟前", diff / 60)
    } else if diff < 86_400 {
        format!("{} 小时前", diff / 3600)
    } else if diff < 2 * 86_400 {
        "昨天".to_string()
    } else if diff < 4 * 86_400 {
        format!("{} 天前", diff / 86_400)
    } else {
        // UTC+8 近似本地日期 YYYY-MM-DD（对齐 Kettu 历史列表）。
        let days = (ts_secs + 8 * 3600).div_euclid(86_400);
        let (y, m, d) = super::export::civil_from_days(days);
        format!("{y:04}-{m:02}-{d:02}")
    }
}

/// 读取工作区与暂存区的逐文件增删行数（含未跟踪小文本文件行数，不超过 512 KB）。
pub(super) fn fetch_git_numstat(
    root: &Path,
    untracked_paths: &[String],
) -> HashMap<String, (u32, u32)> {
    let mut map: HashMap<String, (u32, u32)> = HashMap::new();
    for args in [
        &["diff", "--numstat"][..],
        &["diff", "--cached", "--numstat"][..],
    ] {
        let Ok(output) = Command::new("git").current_dir(root).args(args).output() else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        for (path, add, del) in parse_numstat(&stdout) {
            let entry = map.entry(path).or_insert((0, 0));
            entry.0 = entry.0.saturating_add(add);
            entry.1 = entry.1.saturating_add(del);
        }
    }
    for rel in untracked_paths {
        if map.contains_key(rel) {
            continue;
        }
        let full = root.join(rel);
        let Ok(meta) = std::fs::metadata(&full) else {
            continue;
        };
        if !meta.is_file() || meta.len() > 512 * 1024 {
            continue;
        }
        if let Ok(bytes) = std::fs::read(&full) {
            if !bytes.contains(&0) {
                let lines = bytes.iter().filter(|&&b| b == b'\n').count() as u32
                    + u32::from(!bytes.is_empty() && !bytes.ends_with(b"\n"));
                map.insert(rel.clone(), (lines, 0));
            }
        }
    }
    map
}

pub(super) fn parse_numstat(stdout: &str) -> Vec<(String, u32, u32)> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let mut parts = line.split('\t');
        let (Some(a), Some(d), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let add = a.parse::<u32>().unwrap_or(0);
        let del = d.parse::<u32>().unwrap_or(0);
        if !path.is_empty() {
            out.push((path.to_string(), add, del));
        }
    }
    out
}

/// 读取最近 `limit` 条提交历史（支持仅当前分支或 `--all` 全部分支）。
pub(super) fn fetch_git_history(
    root: &Path,
    limit: usize,
    all_branches: bool,
) -> Vec<GitCommitItem> {
    let limit_arg = format!("-n{limit}");
    let mut cmd = Command::new("git");
    cmd.current_dir(root).arg("log");
    if all_branches {
        cmd.arg("--all");
    }
    let Ok(output) = cmd
        .args([&limit_arg, "--pretty=format:%h%x1f%s%x1f%an%x1f%ct"])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .filter_map(|line| {
            let mut parts = line.split('\x1f');
            let hash = parts.next()?.trim().to_string();
            let subject = parts.next()?.trim().to_string();
            let author = parts.next().unwrap_or("").trim().to_string();
            let ts_secs = parts
                .next()
                .and_then(|s| s.trim().parse::<i64>().ok())
                .unwrap_or(0);
            if hash.is_empty() {
                None
            } else {
                let relative_time = if ts_secs > 0 {
                    format_relative_time_zh(ts_secs, now_secs)
                } else {
                    String::new()
                };
                Some(GitCommitItem {
                    hash,
                    subject,
                    author,
                    timestamp_secs: ts_secs,
                    relative_time,
                })
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use melody_engine::GitFileView;

    #[test]
    fn collapses_single_child_dirs_and_computes_partial_check_state() {
        let status = GitStatusView {
            branch: Some("main".to_string()),
            staged: vec![GitFileView {
                path: "crates/agents-db/src/repo/token_usage.rs".to_string(),
                status: 'M',
                untracked: false,
                conflicted: false,
            }],
            unstaged: vec![GitFileView {
                path: "crates/agents-db/tests/usage_automation.rs".to_string(),
                status: 'M',
                untracked: false,
                conflicted: false,
            }],
            ..GitStatusView::default()
        };
        let mut numstat = HashMap::new();
        numstat.insert(
            "crates/agents-db/src/repo/token_usage.rs".to_string(),
            (91, 0),
        );
        let (rows, total) = build_git_tree(&status, &numstat, &BTreeSet::new());
        assert_eq!(total, 2);
        // 顶层自动压缩成 `crates/agents-db`，状态为 Partial
        assert!(matches!(
            &rows[0],
            GitTreeRow::Dir { label, file_count: 2, check_state: GitCheckState::Partial, .. }
            if label == "crates/agents-db"
        ));
        assert!(matches!(
            &rows[1],
            GitTreeRow::Dir { label, file_count: 1, check_state: GitCheckState::Checked, .. }
            if label == "src/repo"
        ));
        assert!(matches!(
            &rows[2],
            GitTreeRow::File { name, staged: true, added: 91, removed: 0, .. }
            if name == "token_usage.rs"
        ));
    }

    #[test]
    fn formats_zh_relative_times_matching_kettu() {
        let now = 1_798_876_800; // 2027-01-02 UTC
        assert_eq!(format_relative_time_zh(now - 30, now), "刚刚");
        assert_eq!(format_relative_time_zh(now - 27 * 60, now), "27 分钟前");
        assert_eq!(format_relative_time_zh(now - 3 * 3600, now), "3 小时前");
        assert_eq!(format_relative_time_zh(now - 30 * 3600, now), "昨天");
        assert_eq!(format_relative_time_zh(now - 5 * 86_400, now), "2026-12-28");
    }

    #[test]
    fn parses_git_numstat_skipping_binary_dashes() {
        let raw = "12\t3\tsrc/main.rs\n-\t-\tassets/logo.png\n";
        assert_eq!(
            parse_numstat(raw),
            vec![
                ("src/main.rs".to_string(), 12, 3),
                ("assets/logo.png".to_string(), 0, 0),
            ]
        );
    }
}
