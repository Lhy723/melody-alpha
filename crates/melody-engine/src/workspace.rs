//! 工作区文件操作：严格路径越界校验 + 原子写回。
//!
//! UI 传来的路径一律先做**词法归一化**（消掉 `.` / `..`），再要求结果落在
//! 工作区根之下；删除/移动/写入还额外拒绝根目录本身。这里不做符号链接解析：
//! 校验目标是「用户点选的路径没有逃出工作区」，而不是对抗工作区内的恶意链接。
//! 所有函数都只依赖 `std::fs`，由引擎在线程池里调用，不阻塞 UI。

use std::{
    fs::{self, File, OpenOptions},
    io::{Read as _, Write as _},
    path::{Component, Path, PathBuf},
    process::Command,
};

use crate::types::{DirEntryView, FsOutcome, WorkspaceCmd};

/// 可编辑文件上限：超过这个大小只读预览。
pub const EDITABLE_LIMIT: u64 = 256 * 1024;
/// 可预览文件上限：超过直接拒绝打开。
pub const READ_LIMIT: u64 = 8 * 1024 * 1024;

/// 目录树里永远不展示的重目录。
const SKIP_DIRS: [&str; 3] = [".git", "node_modules", "target"];

/// 一次文件操作失败。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkspaceError {
    /// 失败的操作（中文，直接展示）。
    pub action: String,
    /// 原因。
    pub message: String,
}

impl WorkspaceError {
    fn new(action: &str, message: impl Into<String>) -> Self {
        Self {
            action: action.to_string(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for WorkspaceError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}：{}", self.action, self.message)
    }
}

impl std::error::Error for WorkspaceError {}

type Result<T, E = WorkspaceError> = std::result::Result<T, E>;

/// 在阻塞线程里执行一条文件命令。
pub(crate) fn run(command: WorkspaceCmd) -> Result<FsOutcome> {
    match command {
        WorkspaceCmd::ListDir { root, path } => list_dir(&root, &path),
        WorkspaceCmd::ReadFile { root, path } => read_file(&root, &path),
        WorkspaceCmd::WriteFile {
            root,
            path,
            contents,
        } => write_file(&root, &path, &contents),
        WorkspaceCmd::CreateFile { root, path } => create_file(&root, &path),
        WorkspaceCmd::CreateDir { root, path } => create_dir(&root, &path),
        WorkspaceCmd::Rename { root, from, to } => rename_entry(&root, &from, &to),
        WorkspaceCmd::Delete { root, path } => delete_entry(&root, &path),
        WorkspaceCmd::Reveal { root, path } => reveal_in_file_manager(&root, &path),
    }
}

fn list_dir(root: &Path, path: &str) -> Result<FsOutcome> {
    let (_, dir) = guard(root, path, "列出目录")?;
    let metadata = fs::metadata(&dir)
        .map_err(|error| WorkspaceError::new("列出目录", format!("无法访问：{error}")))?;
    if !metadata.is_dir() {
        return Err(WorkspaceError::new("列出目录", "目标不是目录"));
    }
    let mut entries = Vec::new();
    let reader = fs::read_dir(&dir)
        .map_err(|error| WorkspaceError::new("列出目录", format!("读取失败：{error}")))?;
    for entry in reader.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if SKIP_DIRS.contains(&name.as_str()) {
            continue;
        }
        let child = entry.path();
        let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false)
            || fs::metadata(&child)
                .map(|meta| meta.is_dir())
                .unwrap_or(false);
        entries.push(DirEntryView {
            name,
            path: child.display().to_string(),
            is_dir,
        });
    }
    entries.sort_by(|left, right| {
        right
            .is_dir
            .cmp(&left.is_dir)
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
    });
    Ok(FsOutcome::DirListed {
        path: dir.display().to_string(),
        entries,
    })
}

fn read_file(root: &Path, path: &str) -> Result<FsOutcome> {
    let (_, file_path) = guard(root, path, "读取文件")?;
    let metadata = fs::metadata(&file_path)
        .map_err(|error| WorkspaceError::new("读取文件", format!("无法访问：{error}")))?;
    if !metadata.is_file() {
        return Err(WorkspaceError::new("读取文件", "目标不是文件"));
    }
    let size = metadata.len();
    if size > READ_LIMIT {
        return Err(WorkspaceError::new(
            "读取文件",
            format!("文件 {size} 字节，超过 8 MiB 预览上限"),
        ));
    }
    let limit = editable_limit(size);
    let mut bytes = Vec::with_capacity(limit.min(size) as usize);
    File::open(&file_path)
        .and_then(|file| file.take(limit).read_to_end(&mut bytes))
        .map_err(|error| WorkspaceError::new("读取文件", format!("读取失败：{error}")))?;
    let truncated = size > limit;
    let (content, valid) = match String::from_utf8(bytes) {
        Ok(text) => (text, true),
        Err(error) => (
            String::from_utf8_lossy(error.as_bytes()).into_owned(),
            false,
        ),
    };
    let editable = valid && !truncated;
    Ok(FsOutcome::FileOpened {
        path: file_path.display().to_string(),
        content,
        size,
        editable,
        truncated,
    })
}

fn editable_limit(size: u64) -> u64 {
    size.min(EDITABLE_LIMIT)
}

fn write_file(root: &Path, path: &str, contents: &str) -> Result<FsOutcome> {
    let (root, file_path) = guard(root, path, "保存文件")?;
    if file_path == root {
        return Err(WorkspaceError::new(
            "保存文件",
            "不能把工作区根目录当文件写入",
        ));
    }
    let parent = file_path
        .parent()
        .ok_or_else(|| WorkspaceError::new("保存文件", "目标没有父目录"))?;
    if !parent.is_dir() {
        return Err(WorkspaceError::new("保存文件", "目标目录不存在"));
    }
    let name = file_path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let unique = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default()
    );
    let temp = parent.join(format!(".{name}.melody-{unique}.tmp"));
    // 目标已存在时继承原权限：`scripts/*.sh` 保存后仍保留 +x。
    let permissions = fs::metadata(&file_path).ok().map(|meta| meta.permissions());
    let write = || -> std::io::Result<()> {
        let mut file = File::create(&temp)?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        if let Some(permissions) = permissions.clone() {
            fs::set_permissions(&temp, permissions)?;
        }
        fs::rename(&temp, &file_path)
    };
    if let Err(error) = write() {
        let _ = fs::remove_file(&temp);
        return Err(WorkspaceError::new(
            "保存文件",
            format!("原子写回失败：{error}"),
        ));
    }
    Ok(FsOutcome::FileSaved {
        path: file_path.display().to_string(),
    })
}

fn create_file(root: &Path, path: &str) -> Result<FsOutcome> {
    let (root, file_path) = guard(root, path, "新建文件")?;
    if file_path == root {
        return Err(WorkspaceError::new("新建文件", "目标不能是工作区根目录"));
    }
    let parent = file_path
        .parent()
        .ok_or_else(|| WorkspaceError::new("新建文件", "目标没有父目录"))?;
    if !parent.is_dir() {
        return Err(WorkspaceError::new("新建文件", "目标目录不存在"));
    }
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&file_path)
        .map_err(|error| WorkspaceError::new("新建文件", format!("创建失败：{error}")))?;
    Ok(FsOutcome::Created {
        path: file_path.display().to_string(),
        is_dir: false,
    })
}

fn create_dir(root: &Path, path: &str) -> Result<FsOutcome> {
    let (root, dir_path) = guard(root, path, "新建目录")?;
    if dir_path == root {
        return Err(WorkspaceError::new("新建目录", "目录已存在"));
    }
    fs::create_dir_all(&dir_path)
        .map_err(|error| WorkspaceError::new("新建目录", format!("创建失败：{error}")))?;
    Ok(FsOutcome::Created {
        path: dir_path.display().to_string(),
        is_dir: true,
    })
}

fn rename_entry(root: &Path, from: &str, to: &str) -> Result<FsOutcome> {
    let (root_path, from_path) = guard(root, from, "重命名")?;
    let (_, to_path) = guard(&root_path, to, "重命名")?;
    if from_path == root_path {
        return Err(WorkspaceError::new("重命名", "不能移动工作区根目录"));
    }
    if to_path.exists() {
        return Err(WorkspaceError::new("重命名", "目标已存在"));
    }
    if let Some(parent) = to_path.parent() {
        if !parent.is_dir() {
            return Err(WorkspaceError::new("重命名", "目标目录不存在"));
        }
    }
    fs::rename(&from_path, &to_path)
        .map_err(|error| WorkspaceError::new("重命名", format!("移动失败：{error}")))?;
    Ok(FsOutcome::Renamed {
        from: from_path.display().to_string(),
        to: to_path.display().to_string(),
    })
}

fn delete_entry(root: &Path, path: &str) -> Result<FsOutcome> {
    let (root, target) = guard(root, path, "删除")?;
    if target == root {
        return Err(WorkspaceError::new("删除", "不能删除工作区根目录"));
    }
    let metadata = fs::symlink_metadata(&target)
        .map_err(|error| WorkspaceError::new("删除", format!("无法访问：{error}")))?;
    let result = if metadata.is_dir() {
        fs::remove_dir_all(&target)
    } else {
        fs::remove_file(&target)
    };
    result.map_err(|error| WorkspaceError::new("删除", format!("删除失败：{error}")))?;
    Ok(FsOutcome::Deleted {
        path: target.display().to_string(),
    })
}

fn reveal_in_file_manager(root: &Path, path: &str) -> Result<FsOutcome> {
    let (_, target) = guard(root, path, "在访达中显示")?;
    if !target.exists() {
        return Err(WorkspaceError::new("在访达中显示", "目标不存在"));
    }
    let status = if cfg!(target_os = "macos") {
        Command::new("open").arg("-R").arg(&target).status()
    } else if cfg!(target_os = "windows") {
        Command::new("explorer")
            .arg(format!("/select,{}", target.display()))
            .status()
    } else {
        let parent = target.parent().unwrap_or(root);
        Command::new("xdg-open").arg(parent).status()
    };
    match status {
        Ok(status) if status.success() => Ok(FsOutcome::Revealed {
            path: target.display().to_string(),
        }),
        Ok(status) => Err(WorkspaceError::new(
            "在访达中显示",
            format!("文件管理器退出码 {status}"),
        )),
        Err(error) => Err(WorkspaceError::new(
            "在访达中显示",
            format!("无法启动文件管理器：{error}"),
        )),
    }
}

/// 校验并归一化一条工作区路径，返回 `(归一化根, 归一化目标)`。
/// 对其他模块（如 Diff 预览读取未跟踪文件）同样可作为越界 guard 复用。
pub(crate) fn guard(root: &Path, path: &str, action: &str) -> Result<(PathBuf, PathBuf)> {
    let root = normalize_absolute(root, action)?;
    let raw = Path::new(path.trim());
    let joined = if raw.as_os_str().is_empty() {
        root.clone()
    } else if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        root.join(raw)
    };
    let target = normalize(&joined);
    if !target.starts_with(&root) {
        return Err(WorkspaceError::new(
            action,
            format!("路径越出工作区：{}", target.display()),
        ));
    }
    Ok((root, target))
}

fn normalize_absolute(root: &Path, action: &str) -> Result<PathBuf> {
    if !root.is_absolute() {
        return Err(WorkspaceError::new(
            action,
            format!("工作区根不是绝对路径：{}", root.display()),
        ));
    }
    Ok(normalize(root))
}

/// 词法归一化：消掉 `.`，用 `..` 回退上一级。
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn rejects_parent_escape() -> TestResult {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("workspace");
        fs::create_dir(&root)?;
        let outside = temp.path().join("outside.txt");
        fs::write(&outside, "secret")?;

        let error = read_file(&root, "../outside.txt").err();
        assert!(error.is_some());
        assert!(error.is_some_and(|error| error.message.contains("越出工作区")));

        let absolute = outside.display().to_string();
        assert!(read_file(&root, &absolute).is_err());

        let write = write_file(&root, "../escaped.txt", "x");
        assert!(write.is_err());
        assert!(!temp.path().join("escaped.txt").exists());
        Ok(())
    }

    #[test]
    fn rejects_deleting_workspace_root() -> TestResult {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("workspace");
        fs::create_dir(&root)?;
        fs::write(root.join("keep.txt"), "keep")?;

        let root_string = root.display().to_string();
        assert!(delete_entry(&root, &root_string).is_err());
        assert!(delete_entry(&root, ".").is_err());
        assert!(root.join("keep.txt").exists());
        assert!(rename_entry(&root, &root_string, "moved").is_err());
        Ok(())
    }

    #[test]
    fn lists_sorted_dirs_and_skips_heavy_folders() -> TestResult {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("workspace");
        fs::create_dir(&root)?;
        fs::write(root.join("b.txt"), "b")?;
        fs::create_dir(root.join("src"))?;
        for skipped in SKIP_DIRS {
            fs::create_dir(root.join(skipped))?;
        }

        let FsOutcome::DirListed { entries, .. } = list_dir(&root, "")? else {
            return Err("expected dir listing".into());
        };
        let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, vec!["src", "b.txt"]);
        assert!(entries[0].is_dir);
        Ok(())
    }

    #[test]
    fn read_file_marks_large_files_read_only_and_rejects_huge() -> TestResult {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("workspace");
        fs::create_dir(&root)?;
        let large = root.join("large.txt");
        let mut file = File::create(&large)?;
        file.write_all(&vec![b'x'; EDITABLE_LIMIT as usize + 16])?;
        drop(file);

        let FsOutcome::FileOpened {
            editable,
            truncated,
            content,
            ..
        } = read_file(&root, "large.txt")?
        else {
            return Err("expected file".into());
        };
        assert!(!editable);
        assert!(truncated);
        assert_eq!(content.len() as u64, EDITABLE_LIMIT);

        let huge = root.join("huge.bin");
        File::create(&huge)?.set_len(READ_LIMIT + 1)?;
        assert!(read_file(&root, "huge.bin").is_err());
        Ok(())
    }

    #[test]
    fn create_write_rename_and_delete_roundtrip() -> TestResult {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("workspace");
        fs::create_dir(&root)?;

        assert!(create_file(&root, "notes/a.md").is_err());
        create_dir(&root, "notes")?;
        create_file(&root, "notes/a.md")?;
        assert!(create_file(&root, "notes/a.md").is_err());
        write_file(&root, "notes/a.md", "# hi")?;
        assert_eq!(fs::read_to_string(root.join("notes/a.md"))?, "# hi");
        rename_entry(&root, "notes/a.md", "notes/b.md")?;
        assert!(!root.join("notes/a.md").exists());
        assert!(root.join("notes/b.md").exists());
        delete_entry(&root, "notes/b.md")?;
        assert!(!root.join("notes/b.md").exists());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn write_file_preserves_executable_mode() -> TestResult {
        use std::os::unix::fs::PermissionsExt as _;

        let temp = tempfile::tempdir()?;
        let root = temp.path().join("workspace");
        fs::create_dir(&root)?;
        let script = root.join("run.sh");
        fs::write(&script, "#!/bin/sh\necho old\n")?;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755))?;

        write_file(&root, "run.sh", "#!/bin/sh\necho new\n")?;
        let mode = fs::metadata(&script)?.permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
        assert_eq!(fs::read_to_string(&script)?, "#!/bin/sh\necho new\n");
        Ok(())
    }
}
