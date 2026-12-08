//! 本地文件拖放：路径规范化与投递。
//!
//! GPUI 把平台的文件拖放翻译成一个内部拖拽（`ExternalPaths` 作为拖拽载荷），
//! 落在元素上时通过 `.on_drop::<ExternalPaths>()` 回调回宿主。这一层负责把
//! **原始路径**变成插件可以信任的输入：
//!
//! - `canonicalize`：去掉 `..` / 符号链接，得到绝对真实路径；
//! - 校验存在性：拖到一半被删掉的文件直接丢弃；
//! - 去重：Finder 的框选可能给出同一条路径多次；
//! - 上限：[`MAX_DROPPED_PATHS`] 条、每条 [`MAX_DROPPED_PATH_LEN`] 字符。
//!
//! 结果非空才派发 [`UiEvent::FilesDropped`]。路径本身**不**在这里做授权：
//! sidecar 是原生进程，本来就能读任意路径；宿主只负责把「用户明确拖进来的
//! 东西」如实转达，是否使用由插件自己决定。

use std::path::PathBuf;

use melody_plugin_api::{UiEvent, MAX_DROPPED_PATHS, MAX_DROPPED_PATH_LEN};

/// 规范化一组拖入路径；返回去重后的绝对路径（可能为空）。
///
/// 非绝对路径先按当前工作目录解析：平台给的都是绝对路径，但测试与脚本调用
/// 可能给相对路径，静默丢弃会让调试变得莫名其妙。
pub fn normalize_dropped_paths(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::with_capacity(MAX_DROPPED_PATHS);
    for path in paths {
        if out.len() >= MAX_DROPPED_PATHS {
            tracing::warn!(
                limit = MAX_DROPPED_PATHS,
                "一次拖入的路径超过上限，其余已丢弃"
            );
            break;
        }
        let absolute = if path.is_absolute() {
            path
        } else {
            match std::env::current_dir() {
                Ok(cwd) => cwd.join(path),
                Err(error) => {
                    tracing::warn!(%error, "解析相对拖放路径失败，已丢弃");
                    continue;
                }
            }
        };
        let Ok(canonical) = std::fs::canonicalize(&absolute) else {
            tracing::debug!(path = %absolute.display(), "拖放路径不存在，已丢弃");
            continue;
        };
        if canonical.to_string_lossy().chars().count() > MAX_DROPPED_PATH_LEN {
            tracing::warn!(path = %canonical.display(), "拖放路径过长，已丢弃");
            continue;
        }
        if !out.contains(&canonical) {
            out.push(canonical);
        }
    }
    out
}

/// 一个节点作为拖放落点时的 `target_id`（不是落点返回 `None`）。
///
/// 这是渲染层「要不要挂拖放监听、挂到哪个 id 上」的唯一判定点：三个可接收
/// 拖放的变体（`Box` / `Page` / `MentionInput`）在这里收口，渲染器只负责把
/// 监听挂到返回的 id 上。
pub fn drop_target_of(node: &melody_plugin_api::ViewNode) -> Option<&str> {
    use melody_plugin_api::ViewNode;
    match node {
        ViewNode::Box {
            id, accept_drops, ..
        } if *accept_drops => id.as_deref(),
        ViewNode::Page { drop_target, .. } => drop_target.as_deref(),
        ViewNode::MentionInput {
            id, accept_drops, ..
        } if *accept_drops => Some(id.as_str()),
        _ => None,
    }
}

/// 规范化并构造拖放事件；没有可用路径时返回 `None`（不派发空事件）。
pub fn files_dropped_event(
    target_id: &str,
    paths: impl IntoIterator<Item = PathBuf>,
) -> Option<UiEvent> {
    let normalized = normalize_dropped_paths(paths);
    if normalized.is_empty() {
        return None;
    }
    Some(UiEvent::FilesDropped {
        target_id: target_id.to_string(),
        paths: normalized
            .into_iter()
            .map(|path| path.to_string_lossy().to_string())
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> Result<tempfile::TempDir, std::io::Error> {
        tempfile::TempDir::new()
    }

    #[test]
    fn normalizes_dedups_and_keeps_only_existing_paths() -> Result<(), std::io::Error> {
        let dir = temp_dir()?;
        let file = dir.path().join("a.txt");
        std::fs::write(&file, b"x")?;
        let missing = dir.path().join("missing.txt");

        let normalized = normalize_dropped_paths(vec![
            file.clone(),
            file.clone(),
            missing,
            dir.path().to_path_buf(),
        ]);
        assert_eq!(normalized.len(), 2, "重复路径必须去重，缺失路径必须丢弃");
        assert_eq!(
            normalized[0],
            std::fs::canonicalize(&file).unwrap_or_else(|e| panic!("{e}"))
        );
        assert!(normalized[1].is_dir());
        Ok(())
    }

    #[test]
    fn caps_the_number_of_paths() -> Result<(), std::io::Error> {
        let dir = temp_dir()?;
        let mut paths = Vec::new();
        for index in 0..(MAX_DROPPED_PATHS + 5) {
            let path = dir.path().join(format!("f{index}.txt"));
            std::fs::write(&path, b"x")?;
            paths.push(path);
        }
        let normalized = normalize_dropped_paths(paths);
        assert_eq!(normalized.len(), MAX_DROPPED_PATHS);
        Ok(())
    }

    #[test]
    fn relative_paths_resolve_against_cwd() -> Result<(), std::io::Error> {
        let dir = temp_dir()?;
        let file = dir.path().join("rel.txt");
        std::fs::write(&file, b"x")?;
        let relative = file
            .strip_prefix(std::env::current_dir().unwrap_or_default())
            .map(std::path::Path::to_path_buf)
            .unwrap_or(file.clone());
        let normalized = normalize_dropped_paths(vec![relative]);
        if file.starts_with(std::env::current_dir().unwrap_or_default()) {
            assert_eq!(normalized.len(), 1);
        }
        Ok(())
    }

    #[test]
    fn drop_targets_are_resolved_from_the_tree() {
        use melody_plugin_api::{Spacing, ViewNode};

        // 开启拖放的容器：id 就是 target。
        let enabled = ViewNode::Box {
            context_menu: Vec::new(),
            id: Some("inbox".to_string()),
            padding: Spacing::Md,
            radius: Default::default(),
            background: None,
            border: None,
            max_width: None,
            width: None,
            max_height: None,
            fill: false,
            clickable: false,
            accept_drops: true,
            child: Box::new(ViewNode::text("拖到这里")),
        };
        assert_eq!(drop_target_of(&enabled), Some("inbox"));

        // 未开启：不是落点。
        let disabled = ViewNode::Box {
            context_menu: Vec::new(),
            id: Some("inbox".to_string()),
            padding: Spacing::Md,
            radius: Default::default(),
            background: None,
            border: None,
            max_width: None,
            width: None,
            max_height: None,
            fill: false,
            clickable: false,
            accept_drops: false,
            child: Box::new(ViewNode::text("x")),
        };
        assert_eq!(drop_target_of(&disabled), None);

        // MentionInput 默认就是落点（拖文件 = 加附件）。
        let composer = ViewNode::MentionInput {
            id: "composer".to_string(),
            value: String::new(),
            placeholder: None,
            attachments: Vec::new(),
            suggestions: Vec::new(),
            submit_on_enter: true,
            busy: false,
            fused: false,
            accept_drops: true,
        };
        assert_eq!(drop_target_of(&composer), Some("composer"));

        // Page 用 drop_target；没声明就不是落点。
        let page = ViewNode::Page {
            sidebar: None,
            shortcuts: Vec::new(),
            drop_target: Some("page-drop".to_string()),
            fill_viewport: false,
            padding: None,
            sidebar_width: None,
            content: Box::new(ViewNode::text("x")),
        };
        assert_eq!(drop_target_of(&page), Some("page-drop"));
        let plain_page = ViewNode::Page {
            sidebar: None,
            shortcuts: Vec::new(),
            drop_target: None,
            fill_viewport: false,
            padding: None,
            sidebar_width: None,
            content: Box::new(ViewNode::text("x")),
        };
        assert_eq!(drop_target_of(&plain_page), None);

        // 其他节点一律不是落点。
        assert_eq!(drop_target_of(&ViewNode::text("x")), None);
    }

    #[test]
    fn empty_input_yields_no_event() {
        assert!(files_dropped_event("drop", Vec::new()).is_none());
        assert!(files_dropped_event("drop", vec![PathBuf::from("/definitely/missing")]).is_none());
    }

    #[test]
    fn event_carries_canonical_strings() -> Result<(), std::io::Error> {
        let dir = temp_dir()?;
        let file = dir.path().join("note.md");
        std::fs::write(&file, "# 标题")?;
        let event = files_dropped_event("composer", vec![file])
            .ok_or_else(|| std::io::Error::other("必须构造出事件"))?;
        match event {
            UiEvent::FilesDropped { target_id, paths } => {
                assert_eq!(target_id, "composer");
                assert_eq!(paths.len(), 1);
                assert!(paths[0].ends_with("note.md"));
            }
            other => panic!("期望 files_dropped，得到 {}", other.kind()),
        }
        Ok(())
    }
}
