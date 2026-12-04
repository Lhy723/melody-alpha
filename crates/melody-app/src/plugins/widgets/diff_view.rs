//! `diff-view` 原生槽：自己解析的 unified diff + 两种版式。
//!
//! # props（JSON）
//!
//! ```json
//! {
//!   "diff": "@@ -1,3 +1,4 @@\n ...",   // 必填，unified diff 文本，上限 512 KiB
//!   "path": "src/main.rs",              // 可选，展示用
//!   "mode": "unified"                   // 可选，"unified" | "side_by_side"
//! }
//! ```
//!
//! # 解析
//!
//! [`parse_unified_diff`] 是纯函数，支持 `diff --git` / `---` / `+++` 头、
//! `@@ -a,b +c,d @@` 块头（缺省 count 按 1 算）、` ` / `+` / `-` 行与
//! `\ No newline at end of file`。冲突块（`<<<<<<<` / `=======` / `>>>>>>>`，
//! 允许带 diff 前缀）单独成块，块头右侧给「保留当前 / 保留传入 / 两者合并」
//! 三个按钮，回传：
//!
//! ```json
//! { "event": "resolve_hunk", "payload": { "hunk_index": 0, "choice": "ours" } }
//! ```
//!
//! `choice` ∈ `ours` / `theirs` / `both`；`hunk_index` 是跨文件展开后的
//! 全局块序号（0 起）。
//!
//! 非法输入不 panic：退化成纯文本 + 中文错误提示（[`render_plain_fallback`]）。

use std::ops::Range;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{h_flex, v_flex, Sizable as _};
use gpui_kit::*;

use super::{tint, WIDGET_LINE_HEIGHT};
use crate::plugins::renderer::{
    TokenPalette, ViewRenderContext, WidgetError, WidgetKind, WidgetRuntimeHandle,
};
use melody_plugin_api::Spacing;
use melody_plugin_api::UiEvent;

/// diff 文本上限（字节）。
pub const MAX_DIFF_BYTES: usize = 512 * 1024;
/// diff 视图最大高度。
pub const DIFF_VIEW_MAX_HEIGHT: f32 = 440.0;
/// 行号列宽度。
pub const DIFF_GUTTER_WIDTH: f32 = 38.0;
/// 单个 diff 最多渲染的行数（窗口化之外的硬上限，避免病态输入拖垮布局）。
pub const MAX_DIFF_ROWS: usize = 4000;

/// 版式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffMode {
    /// 单列，双行号。
    Unified,
    /// 左右对照。
    SideBySide,
}

impl DiffMode {
    /// 从 props 字符串解析（容忍 `split`）。
    pub fn from_str(value: &str) -> Option<Self> {
        match value {
            "unified" => Some(Self::Unified),
            "side_by_side" | "split" => Some(Self::SideBySide),
            _ => None,
        }
    }

    /// 协议里的字符串。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn id(self) -> &'static str {
        match self {
            Self::Unified => "unified",
            Self::SideBySide => "side_by_side",
        }
    }

    /// 中文标签。
    pub fn label(self) -> &'static str {
        match self {
            Self::Unified => "统一视图",
            Self::SideBySide => "左右对照",
        }
    }
}

/// 一行 diff 的种类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffLineKind {
    /// 上下文（未变）。
    Context,
    /// 新增。
    Add,
    /// 删除。
    Del,
    /// `\ No newline at end of file`。
    NoNewline,
}

/// 一行 diff。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    /// 种类。
    pub kind: DiffLineKind,
    /// 去掉前缀后的文本。
    pub text: String,
    /// 旧文件行号。
    pub old_no: Option<u32>,
    /// 新文件行号。
    pub new_no: Option<u32>,
}

/// 一个冲突块（`<<<<<<<` … `>>>>>>>`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictBlock {
    /// 在 [`DiffHunk::lines`] 里的起始下标（含）。
    pub start: usize,
    /// 在 [`DiffHunk::lines`] 里的结束下标（含）。
    pub end: usize,
    /// 全局块序号（跨文件展开）。
    pub hunk_index: usize,
    /// `<<<<<<<` 后面的标签（如分支名）。
    pub ours_label: String,
    /// `>>>>>>>` 后面的标签。
    pub theirs_label: String,
}

impl ConflictBlock {
    /// 覆盖的区间。
    pub fn span(&self) -> Range<usize> {
        self.start..self.end + 1
    }

    /// 某行是否落在块里。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn contains(&self, index: usize) -> bool {
        index >= self.start && index <= self.end
    }
}

/// 一个 `@@` 块。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffHunk {
    /// 原始块头（含 `@@`）。
    pub header: String,
    /// 旧文件起始行。
    pub old_start: u32,
    /// 旧文件行数。
    pub old_count: u32,
    /// 新文件起始行。
    pub new_start: u32,
    /// 新文件行数。
    pub new_count: u32,
    /// 内容行。
    pub lines: Vec<DiffLine>,
    /// 冲突块（解析时算好，渲染只查下标）。
    pub conflicts: Vec<ConflictBlock>,
    /// 在整份 diff 里的全局序号（0 起）。
    pub index: usize,
}

/// 一个文件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffFile {
    /// 旧路径。
    pub old_path: String,
    /// 新路径。
    pub new_path: String,
    /// 块列表。
    pub hunks: Vec<DiffHunk>,
}

/// 解析结果。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedDiff {
    /// 文件列表。
    pub files: Vec<DiffFile>,
    /// 非致命问题（中文）。
    pub warnings: Vec<String>,
}

impl ParsedDiff {
    /// 全部块数。
    pub fn hunk_count(&self) -> usize {
        self.files.iter().map(|file| file.hunks.len()).sum()
    }

    /// 新增 / 删除行数。
    pub fn stats(&self) -> (usize, usize) {
        let mut adds = 0;
        let mut dels = 0;
        for file in &self.files {
            for hunk in &file.hunks {
                for line in &hunk.lines {
                    match line.kind {
                        DiffLineKind::Add => adds += 1,
                        DiffLineKind::Del => dels += 1,
                        _ => {}
                    }
                }
            }
        }
        (adds, dels)
    }

    /// 是否没有任何内容（空 diff）。
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}

/// 解析错误（中文，直接可展示）。
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DiffParseError {
    /// 有内容但没有任何 `@@` 块头。
    #[error("无法解析的 unified diff：没有找到 `@@` 块头，已按纯文本展示。")]
    MissingHunk,
    /// props 文本超限。
    #[error("diff 超过 512 KiB 上限，已拒绝渲染。")]
    TooLarge,
}

fn strip_prefix(line: &str) -> (DiffLineKind, &str) {
    if let Some(rest) = line.strip_prefix('+') {
        (DiffLineKind::Add, rest)
    } else if let Some(rest) = line.strip_prefix('-') {
        (DiffLineKind::Del, rest)
    } else if let Some(rest) = line.strip_prefix('\\') {
        (DiffLineKind::NoNewline, rest.trim_start())
    } else if let Some(rest) = line.strip_prefix(' ') {
        (DiffLineKind::Context, rest)
    } else {
        // 没有前缀的行按上下文处理（宽容模式，块头之外的垃圾行不会吞掉内容）。
        (DiffLineKind::Context, line)
    }
}

fn parse_hunk_header(header: &str) -> Option<(u32, u32, u32, u32)> {
    // `@@ -old_start,old_count +new_start,new_count @@ 可选上下文`
    let rest = header.strip_prefix("@@")?;
    let end = rest.find("@@")?;
    let body = rest[..end].trim();
    let mut parts = body.split_whitespace();
    let old = parts.next()?.strip_prefix('-')?;
    let new = parts.next()?.strip_prefix('+')?;
    let split = |value: &str| -> Option<(u32, u32)> {
        let mut pieces = value.split(',');
        let start = pieces.next()?.parse::<u32>().ok()?;
        let count = match pieces.next() {
            Some(count) => count.parse::<u32>().ok()?,
            None => 1,
        };
        Some((start, count))
    };
    let (old_start, old_count) = split(old)?;
    let (new_start, new_count) = split(new)?;
    Some((old_start, old_count, new_start, new_count))
}

fn is_conflict_marker(text: &str) -> Option<u8> {
    let trimmed = text.trim_start();
    let bytes = trimmed.as_bytes();
    if bytes.first() != Some(&b'<') && bytes.first() != Some(&b'=') && bytes.first() != Some(&b'>')
    {
        return None;
    }
    let first = *bytes.first()?;
    let count = bytes.iter().take_while(|byte| **byte == first).count();
    if count < 7 {
        return None;
    }
    match first {
        b'<' => Some(b'<'),
        b'=' => Some(b'='),
        b'>' => Some(b'>'),
        _ => None,
    }
}

fn marker_label(text: &str) -> String {
    text.trim_start()
        .trim_start_matches(['<', '>', '='])
        .trim()
        .to_string()
}

/// 解析 unified diff。
///
/// 空输入（或只有空白）返回空结果，不算错误；有内容但找不到任何 `@@` 块头
/// 返回 [`DiffParseError::MissingHunk`]（调用方退化成纯文本展示）。
pub fn parse_unified_diff(input: &str) -> Result<ParsedDiff, DiffParseError> {
    if input.len() > MAX_DIFF_BYTES {
        return Err(DiffParseError::TooLarge);
    }
    if input.trim().is_empty() {
        return Ok(ParsedDiff::default());
    }
    let mut parsed = ParsedDiff::default();
    let mut current_file: Option<DiffFile> = None;
    let mut current_hunk: Option<DiffHunk> = None;
    let mut saw_hunk = false;
    let mut global_hunk = 0usize;
    let mut old_line = 0u32;
    let mut new_line = 0u32;

    for raw in input.lines() {
        if let Some(rest) = raw.strip_prefix("diff --git ") {
            if let Some(hunk) = current_hunk.take() {
                if let Some(file) = current_file.as_mut() {
                    file.hunks.push(hunk);
                }
            }
            if let Some(file) = current_file.take() {
                parsed.files.push(file);
            }
            let (old, new) = rest.split_once(' ').unwrap_or((rest, rest));
            current_file = Some(DiffFile {
                old_path: clean_path(old),
                new_path: clean_path(new),
                hunks: Vec::new(),
            });
            continue;
        }
        if let Some(path) = raw.strip_prefix("--- ") {
            if !path.starts_with("+++") {
                // `---` 既可能是文件段的第一行，也可能是下一份文件的开始：
                // 当前文件已经有块时先收尾，再开新文件。
                if let Some(hunk) = current_hunk.take() {
                    if let Some(file) = current_file.as_mut() {
                        file.hunks.push(hunk);
                    }
                }
                if current_file
                    .as_ref()
                    .is_some_and(|file| !file.hunks.is_empty())
                {
                    if let Some(file) = current_file.take() {
                        parsed.files.push(file);
                    }
                }
                if current_file.is_none() {
                    current_file = Some(DiffFile {
                        old_path: String::new(),
                        new_path: String::new(),
                        hunks: Vec::new(),
                    });
                }
                if let Some(file) = current_file.as_mut() {
                    if file.old_path.is_empty() {
                        file.old_path = clean_path(path);
                    }
                }
                continue;
            }
        }
        if let Some(path) = raw.strip_prefix("+++ ") {
            if let Some(file) = current_file.as_mut() {
                if file.new_path.is_empty() {
                    file.new_path = clean_path(path);
                }
            }
            continue;
        }
        if raw.starts_with("@@") {
            // 没有 `diff --git` / `---` 头的裸 diff：补一个匿名文件，
            // 否则块会被丢掉（`files` 为空时整份 diff 会被误判成非法）。
            if current_file.is_none() {
                current_file = Some(DiffFile {
                    old_path: String::new(),
                    new_path: String::new(),
                    hunks: Vec::new(),
                });
            }
            if let Some(hunk) = current_hunk.take() {
                if let Some(file) = current_file.as_mut() {
                    file.hunks.push(hunk);
                }
            }
            let Some((old_start, old_count, new_start, new_count)) = parse_hunk_header(raw) else {
                parsed.warnings.push(format!("块头无法解析，已跳过：{raw}"));
                continue;
            };
            saw_hunk = true;
            old_line = old_start;
            new_line = new_start;
            current_hunk = Some(DiffHunk {
                header: raw.to_string(),
                old_start,
                old_count,
                new_start,
                new_count,
                lines: Vec::new(),
                conflicts: Vec::new(),
                index: global_hunk,
            });
            global_hunk += 1;
            continue;
        }
        let Some(hunk) = current_hunk.as_mut() else {
            continue;
        };
        if raw.starts_with("index ")
            || raw.starts_with("new file mode")
            || raw.starts_with("deleted file mode")
            || raw.starts_with("old mode")
            || raw.starts_with("new mode")
        {
            continue;
        }
        let (kind, text) = strip_prefix(raw);
        let (old_no, new_no) = match kind {
            DiffLineKind::Add => {
                let no = new_line;
                new_line = new_line.saturating_add(1);
                (None, Some(no))
            }
            DiffLineKind::Del => {
                let no = old_line;
                old_line = old_line.saturating_add(1);
                (Some(no), None)
            }
            DiffLineKind::Context => {
                let no_old = old_line;
                let no_new = new_line;
                old_line = old_line.saturating_add(1);
                new_line = new_line.saturating_add(1);
                (Some(no_old), Some(no_new))
            }
            DiffLineKind::NoNewline => {
                let previous = hunk.lines.last().map(|line| (line.old_no, line.new_no));
                match previous {
                    Some(pair) => pair,
                    None => (Some(old_line), Some(new_line)),
                }
            }
        };
        hunk.lines.push(DiffLine {
            kind,
            text: text.to_string(),
            old_no,
            new_no,
        });
    }
    if let Some(hunk) = current_hunk.take() {
        if current_file.is_none() {
            current_file = Some(DiffFile {
                old_path: String::new(),
                new_path: String::new(),
                hunks: Vec::new(),
            });
        }
        if let Some(file) = current_file.as_mut() {
            file.hunks.push(hunk);
        }
    }
    if let Some(file) = current_file.take() {
        parsed.files.push(file);
    }
    if !saw_hunk {
        return Err(DiffParseError::MissingHunk);
    }
    // 冲突块：在每个块内按 `<<<<<<<` → `>>>>>>>` 归组，全局序号用块序号。
    for file in &mut parsed.files {
        for hunk in &mut file.hunks {
            let mut index = 0usize;
            while index < hunk.lines.len() {
                let line = &hunk.lines[index];
                if line.kind == DiffLineKind::NoNewline {
                    index += 1;
                    continue;
                }
                let marker = is_conflict_marker(&line.text);
                if marker != Some(b'<') {
                    index += 1;
                    continue;
                }
                let start = index;
                let ours_label = marker_label(&line.text);
                let mut end = None;
                let mut cursor = index + 1;
                while cursor < hunk.lines.len() {
                    if is_conflict_marker(&hunk.lines[cursor].text) == Some(b'>') {
                        end = Some(cursor);
                        break;
                    }
                    cursor += 1;
                }
                let Some(end) = end else {
                    parsed
                        .warnings
                        .push("冲突块没有找到 `>>>>>>>` 结束行，已按普通行渲染。".to_string());
                    break;
                };
                let theirs_label = marker_label(&hunk.lines[end].text);
                hunk.conflicts.push(ConflictBlock {
                    start,
                    end,
                    hunk_index: hunk.index,
                    ours_label,
                    theirs_label,
                });
                index = end + 1;
            }
        }
    }
    if parsed.files.iter().all(|file| file.hunks.is_empty()) {
        return Err(DiffParseError::MissingHunk);
    }
    Ok(parsed)
}

fn clean_path(value: &str) -> String {
    let value = value.split('\t').next().unwrap_or(value).trim();
    value
        .strip_prefix("a/")
        .or_else(|| value.strip_prefix("b/"))
        .unwrap_or(value)
        .to_string()
}

// ---------------------------------------------------------------------------
// 版式计算
// ---------------------------------------------------------------------------

/// 统一视图的一行。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnifiedRow {
    /// 旧行号。
    pub old_no: Option<u32>,
    /// 新行号。
    pub new_no: Option<u32>,
    /// 文本。
    pub text: String,
    /// 种类。
    pub kind: DiffLineKind,
    /// 行下标（用于冲突块判定）。
    pub index: usize,
}

/// 左右对照的一格。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SplitCell {
    /// 行号。
    pub no: Option<u32>,
    /// 文本。
    pub text: String,
    /// 种类。
    pub kind: DiffLineKind,
}

/// 左右对照的一行。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SplitRow {
    /// 左侧（旧文件）。
    pub old: Option<SplitCell>,
    /// 右侧（新文件）。
    pub new: Option<SplitCell>,
}

/// 把块内容切成统一视图的行。
#[cfg_attr(not(test), allow(dead_code))]
pub fn unified_rows(hunk: &DiffHunk) -> Vec<UnifiedRow> {
    hunk.lines
        .iter()
        .enumerate()
        .map(|(index, line)| UnifiedRow {
            old_no: line.old_no,
            new_no: line.new_no,
            text: line.text.clone(),
            kind: line.kind,
            index,
        })
        .collect()
}

/// 把一段（不含冲突块的）行切成左右对照：连续的删除 / 新增段两两配对，
/// 上下文左右同排。冲突块由调用方单独渲染成卡片。
pub fn side_by_side_rows(lines: &[DiffLine]) -> Vec<SplitRow> {
    let mut rows: Vec<SplitRow> = Vec::new();
    let mut index = 0usize;
    while index < lines.len() {
        match lines[index].kind {
            DiffLineKind::NoNewline => {
                // 归属上一行：追加到对应侧。
                let text = lines[index].text.clone();
                if let Some(row) = rows.last_mut() {
                    if let Some(cell) = row.new.as_mut() {
                        cell.text.push('\n');
                        cell.text.push_str(&text);
                    } else if let Some(cell) = row.old.as_mut() {
                        cell.text.push('\n');
                        cell.text.push_str(&text);
                    }
                }
                index += 1;
            }
            DiffLineKind::Context => {
                let line = &lines[index];
                rows.push(SplitRow {
                    old: Some(SplitCell {
                        no: line.old_no,
                        text: line.text.clone(),
                        kind: line.kind,
                    }),
                    new: Some(SplitCell {
                        no: line.new_no,
                        text: line.text.clone(),
                        kind: line.kind,
                    }),
                });
                index += 1;
            }
            DiffLineKind::Del | DiffLineKind::Add => {
                let deletion_start = index;
                while index < lines.len() && lines[index].kind == DiffLineKind::Del {
                    index += 1;
                }
                let deletion_end = index;
                let insertion_start = index;
                while index < lines.len() && lines[index].kind == DiffLineKind::Add {
                    index += 1;
                }
                let insertion_end = index;
                let deletions = &lines[deletion_start..deletion_end];
                let insertions = &lines[insertion_start..insertion_end];
                let count = deletions.len().max(insertions.len());
                for offset in 0..count {
                    rows.push(SplitRow {
                        old: deletions.get(offset).map(|line| SplitCell {
                            no: line.old_no,
                            text: line.text.clone(),
                            kind: line.kind,
                        }),
                        new: insertions.get(offset).map(|line| SplitCell {
                            no: line.new_no,
                            text: line.text.clone(),
                            kind: line.kind,
                        }),
                    });
                }
            }
        }
    }
    rows
}

// ---------------------------------------------------------------------------
// 解析 props
// ---------------------------------------------------------------------------

/// `diff-view` 的解析结果。
#[derive(Clone, Debug, PartialEq)]
pub struct DiffViewProps {
    /// 原始 diff。
    pub diff: String,
    /// 路径。
    pub path: Option<String>,
    /// 版式。
    pub mode: DiffMode,
}

/// 解析 props。
pub fn parse_props(
    kind: &str,
    map: &serde_json::Map<String, serde_json::Value>,
) -> Result<DiffViewProps, WidgetError> {
    let diff = map
        .get("diff")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| WidgetError::InvalidProp {
            kind: kind.to_string(),
            prop: "diff",
            expected: "字符串",
        })?;
    if diff.len() > MAX_DIFF_BYTES {
        return Err(WidgetError::PropTooLarge {
            kind: kind.to_string(),
            prop: "diff",
            limit: MAX_DIFF_BYTES,
        });
    }
    let path = match map.get("path") {
        None | Some(serde_json::Value::Null) => None,
        Some(value) => Some(
            value
                .as_str()
                .ok_or_else(|| WidgetError::InvalidProp {
                    kind: kind.to_string(),
                    prop: "path",
                    expected: "字符串",
                })?
                .to_string(),
        ),
    };
    let mode = match map.get("mode") {
        None | Some(serde_json::Value::Null) => DiffMode::Unified,
        Some(value) => {
            let raw = value.as_str().ok_or_else(|| WidgetError::InvalidProp {
                kind: kind.to_string(),
                prop: "mode",
                expected: "unified | side_by_side",
            })?;
            DiffMode::from_str(raw).ok_or_else(|| WidgetError::InvalidProp {
                kind: kind.to_string(),
                prop: "mode",
                expected: "unified | side_by_side",
            })?
        }
    };
    Ok(DiffViewProps {
        diff: diff.to_string(),
        path,
        mode,
    })
}

// ---------------------------------------------------------------------------
// 渲染
// ---------------------------------------------------------------------------

fn row_background(kind: DiffLineKind, palette: &TokenPalette) -> Option<Hsla> {
    match kind {
        DiffLineKind::Add => Some(tint(palette.success, 0.10)),
        DiffLineKind::Del => Some(tint(palette.danger, 0.10)),
        DiffLineKind::Context => None,
        DiffLineKind::NoNewline => Some(tint(palette.surface, 0.5)),
    }
}

fn code_text(text: &str, kind: DiffLineKind, palette: &TokenPalette) -> AnyElement {
    div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .text_size(px(12.))
        .font_family("monospace")
        .text_color(match kind {
            DiffLineKind::Add => palette.success,
            DiffLineKind::Del => palette.danger,
            DiffLineKind::NoNewline => palette.muted,
            DiffLineKind::Context => palette.foreground,
        })
        .child(text.replace('\t', "    "))
        .into_any_element()
}

fn gutter(text: String, palette: &TokenPalette, width: f32) -> AnyElement {
    div()
        .w(px(width))
        .flex_shrink_0()
        .pr(px(4.))
        .text_right()
        .text_size(px(11.))
        .font_family("monospace")
        .text_color(palette.muted)
        .child(text)
        .into_any_element()
}

fn unified_row(row: &UnifiedRow, palette: &TokenPalette) -> AnyElement {
    let background = row_background(row.kind, palette);
    let mut element = h_flex()
        .w_full()
        .h(px(WIDGET_LINE_HEIGHT))
        .items_center()
        .child(gutter(
            row.old_no.map(|no| no.to_string()).unwrap_or_default(),
            palette,
            DIFF_GUTTER_WIDTH,
        ))
        .child(gutter(
            row.new_no.map(|no| no.to_string()).unwrap_or_default(),
            palette,
            DIFF_GUTTER_WIDTH,
        ))
        .child(code_text(&row.text, row.kind, palette));
    if let Some(background) = background {
        element = element.bg(background);
    }
    element.into_any_element()
}

fn split_row(row: &SplitRow, palette: &TokenPalette) -> AnyElement {
    let mut left = h_flex().flex_1().min_w_0().items_center();
    if let Some(cell) = row.old.as_ref() {
        left = left
            .child(gutter(
                cell.no.map(|no| no.to_string()).unwrap_or_default(),
                palette,
                DIFF_GUTTER_WIDTH,
            ))
            .child(code_text(&cell.text, cell.kind, palette));
        if let Some(background) = row_background(cell.kind, palette) {
            left = left.bg(background);
        }
    } else {
        left = left.child(div().flex_1().bg(tint(palette.surface, 0.35)).h_full());
    }
    let mut right = h_flex().flex_1().min_w_0().items_center();
    if let Some(cell) = row.new.as_ref() {
        right = right
            .child(gutter(
                cell.no.map(|no| no.to_string()).unwrap_or_default(),
                palette,
                DIFF_GUTTER_WIDTH,
            ))
            .child(code_text(&cell.text, cell.kind, palette));
        if let Some(background) = row_background(cell.kind, palette) {
            right = right.bg(background);
        }
    } else {
        right = right.child(div().flex_1().bg(tint(palette.surface, 0.35)).h_full());
    }
    h_flex()
        .w_full()
        .h(px(WIDGET_LINE_HEIGHT))
        .items_center()
        .child(left)
        .child(div().w(px(1.)).h_full().bg(palette.border))
        .child(right)
        .into_any_element()
}

fn conflict_card(
    block: &ConflictBlock,
    hunk: &DiffHunk,
    palette: &TokenPalette,
    node_id: &str,
    ctx: &ViewRenderContext<'_>,
) -> AnyElement {
    let mut body = v_flex().w_full().gap(px(1.));
    for index in block.span() {
        if let Some(line) = hunk.lines.get(index) {
            body = body.child(
                div()
                    .w_full()
                    .px(px(Spacing::Sm.value()))
                    .text_size(px(12.))
                    .font_family("monospace")
                    .text_color(match line.kind {
                        DiffLineKind::Add => palette.success,
                        DiffLineKind::Del => palette.danger,
                        _ => palette.warning,
                    })
                    .child(line.text.replace('\t', "    ")),
            );
        }
    }
    let on_event = ctx.on_event.clone();
    let event_id = node_id.to_string();
    let hunk_index = block.hunk_index;
    let mut buttons = h_flex().items_center().gap(px(4.));
    for (choice, label, tip) in [
        ("ours", "保留当前", "只保留当前分支的版本"),
        ("theirs", "保留传入", "只保留下游传入的版本"),
        ("both", "两者合并", "两个版本都保留（先当前后传入）"),
    ] {
        let on_event = on_event.clone();
        let event_id = event_id.clone();
        buttons = buttons.child(
            Button::new(SharedString::from(format!(
                "diff-{node_id}-{hunk_index}-{}-{choice}",
                block.start
            )))
            .ghost()
            .small()
            .label(label)
            .tooltip(tip)
            .on_click(move |_, window, cx| {
                on_event(
                    UiEvent::WidgetEvent {
                        id: event_id.clone(),
                        kind: WidgetKind::DiffView.id().to_string(),
                        event: "resolve_hunk".to_string(),
                        payload: serde_json::json!({
                            "hunk_index": hunk_index,
                            "choice": choice,
                        }),
                    },
                    window,
                    cx,
                );
            }),
        );
    }
    v_flex()
        .w_full()
        .my(px(2.))
        .rounded(px(6.))
        .border_1()
        .border_color(tint(palette.warning, 0.5))
        .bg(tint(palette.warning, 0.08))
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(Spacing::Xs.value()))
                .px(px(Spacing::Sm.value()))
                .py(px(3.))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(palette.warning)
                        .child(format!(
                            "冲突块 #{}（{} ↔ {}）",
                            hunk_index + 1,
                            if block.ours_label.is_empty() {
                                "当前"
                            } else {
                                block.ours_label.as_str()
                            },
                            if block.theirs_label.is_empty() {
                                "传入"
                            } else {
                                block.theirs_label.as_str()
                            },
                        )),
                )
                .child(buttons),
        )
        .child(body)
        .into_any_element()
}

/// 非法 diff 的退化展示：纯文本 + 中文错误提示。
pub fn render_plain_fallback(raw: &str, error: &str, palette: &TokenPalette) -> AnyElement {
    v_flex()
        .w_full()
        .gap(px(Spacing::Xs.value()))
        .child(
            div()
                .w_full()
                .px(px(Spacing::Sm.value()))
                .py(px(4.))
                .rounded(px(6.))
                .bg(tint(palette.warning, 0.08))
                .border_1()
                .border_color(tint(palette.warning, 0.4))
                .text_size(px(12.))
                .text_color(palette.warning)
                .child(error.to_string()),
        )
        .child(
            div()
                .id("diff-fallback-scroll")
                .w_full()
                .max_h(px(DIFF_VIEW_MAX_HEIGHT))
                .overflow_y_scroll()
                .rounded(px(6.))
                .border_1()
                .border_color(palette.border)
                .p(px(Spacing::Sm.value()))
                .child(
                    div()
                        .font_family("monospace")
                        .text_size(px(12.))
                        .text_color(palette.foreground)
                        .child(raw.to_string()),
                ),
        )
        .into_any_element()
}

/// 渲染 `diff-view`。
pub fn render(
    props: &DiffViewProps,
    node_id: &str,
    ctx: &ViewRenderContext<'_>,
    runtime: Option<&WidgetRuntimeHandle>,
) -> AnyElement {
    // 差异视图是纯函数渲染，不依赖跨帧状态（`runtime` 只为与其它槽保持
    // 同一套签名）。
    let _ = runtime;
    let palette = ctx.palette;
    let parsed = match parse_unified_diff(&props.diff) {
        Ok(parsed) => parsed,
        Err(error) => return render_plain_fallback(&props.diff, &error.to_string(), &palette),
    };
    if parsed.is_empty() {
        return div()
            .w_full()
            .p(px(Spacing::Sm.value()))
            .text_size(px(12.))
            .text_color(palette.muted)
            .child("（没有差异）")
            .into_any_element();
    }
    let (adds, dels) = parsed.stats();
    let mut body = v_flex().w_full().gap(px(6.));
    let mut rendered_rows = 0usize;
    for file in &parsed.files {
        let title = if file.old_path == file.new_path || file.new_path.is_empty() {
            if file.new_path.is_empty() {
                file.old_path.clone()
            } else {
                file.new_path.clone()
            }
        } else {
            format!("{} → {}", file.old_path, file.new_path)
        };
        body = body.child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(Spacing::Xs.value()))
                .text_size(px(11.))
                .text_color(palette.muted)
                .child(title),
        );
        for hunk in &file.hunks {
            body = body.child(
                div()
                    .w_full()
                    .px(px(Spacing::Sm.value()))
                    .py(px(1.))
                    .rounded(px(4.))
                    .bg(tint(palette.primary, 0.08))
                    .text_size(px(11.))
                    .font_family("monospace")
                    .text_color(palette.primary)
                    .child(hunk.header.clone()),
            );
            // 按冲突块把块内容切成若干段：段内按版式铺行，冲突块整块渲染成
            // 带三个裁决按钮的卡片，位置与原始行序一致。
            let mut cursor = 0usize;
            while cursor < hunk.lines.len() && rendered_rows < MAX_DIFF_ROWS {
                if let Some(block) = hunk.conflicts.iter().find(|block| block.start == cursor) {
                    body = body.child(conflict_card(block, hunk, &palette, node_id, ctx));
                    cursor = block.end + 1;
                    continue;
                }
                let segment_end = hunk
                    .conflicts
                    .iter()
                    .find(|block| block.start > cursor)
                    .map(|block| block.start)
                    .unwrap_or(hunk.lines.len());
                let segment = &hunk.lines[cursor..segment_end];
                match props.mode {
                    DiffMode::Unified => {
                        for (offset, line) in segment.iter().enumerate() {
                            if rendered_rows >= MAX_DIFF_ROWS {
                                break;
                            }
                            let row = UnifiedRow {
                                old_no: line.old_no,
                                new_no: line.new_no,
                                text: line.text.clone(),
                                kind: line.kind,
                                index: cursor + offset,
                            };
                            body = body.child(unified_row(&row, &palette));
                            rendered_rows += 1;
                        }
                    }
                    DiffMode::SideBySide => {
                        for row in side_by_side_rows(segment) {
                            if rendered_rows >= MAX_DIFF_ROWS {
                                break;
                            }
                            body = body.child(split_row(&row, &palette));
                            rendered_rows += 1;
                        }
                    }
                }
                cursor = segment_end;
            }
        }
    }
    if rendered_rows >= MAX_DIFF_ROWS {
        body = body.child(
            div()
                .w_full()
                .text_size(px(11.))
                .text_color(palette.muted)
                .child(format!("（diff 过长，仅渲染前 {MAX_DIFF_ROWS} 行）")),
        );
    }
    let mut header = h_flex()
        .w_full()
        .items_center()
        .gap(px(Spacing::Sm.value()))
        .px(px(Spacing::Sm.value()))
        .py(px(4.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_size(px(11.))
                .text_color(palette.muted)
                .child(match props.path.as_deref() {
                    Some(path) => path.to_string(),
                    None => format!("{} 个块", parsed.hunk_count()),
                }),
        )
        .child(
            div()
                .text_size(px(11.))
                .text_color(palette.success)
                .child(format!("+{adds}")),
        )
        .child(
            div()
                .text_size(px(11.))
                .text_color(palette.danger)
                .child(format!("-{dels}")),
        )
        .child(
            div()
                .text_size(px(11.))
                .text_color(palette.muted)
                .child(props.mode.label()),
        );
    if !parsed.warnings.is_empty() {
        header = header.child(
            div()
                .text_size(px(11.))
                .text_color(palette.warning)
                .child(format!("{} 条提示", parsed.warnings.len())),
        );
    }
    v_flex()
        .w_full()
        .min_w_0()
        .rounded(px(6.))
        .border_1()
        .border_color(palette.border)
        .bg(tint(palette.surface, 0.6))
        .child(header)
        .child(
            div()
                .id(SharedString::from(format!("diff-scroll-{node_id}")))
                .w_full()
                .max_h(px(DIFF_VIEW_MAX_HEIGHT))
                .overflow_y_scroll()
                .p(px(Spacing::Xs.value()))
                .child(body),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{
        parse_unified_diff, side_by_side_rows, unified_rows, ConflictBlock, DiffLineKind, DiffMode,
        DiffParseError,
    };

    const SAMPLE: &str = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,3 +1,4 @@\n fn main() {\n-    old();\n+    new();\n+    more();\n }\n";

    #[test]
    fn parses_hunks_with_line_numbers() {
        let parsed = match parse_unified_diff(SAMPLE) {
            Ok(parsed) => parsed,
            Err(error) => panic!("必须解析成功：{error}"),
        };
        assert_eq!(parsed.files.len(), 1);
        let file = &parsed.files[0];
        assert_eq!(file.old_path, "src/a.rs");
        assert_eq!(file.new_path, "src/a.rs");
        assert_eq!(file.hunks.len(), 1);
        let hunk = &file.hunks[0];
        assert_eq!(
            (
                hunk.old_start,
                hunk.old_count,
                hunk.new_start,
                hunk.new_count
            ),
            (1, 3, 1, 4)
        );
        assert_eq!(hunk.lines.len(), 5);
        assert_eq!(hunk.lines[0].kind, DiffLineKind::Context);
        assert_eq!(
            (hunk.lines[0].old_no, hunk.lines[0].new_no),
            (Some(1), Some(1))
        );
        assert_eq!(hunk.lines[1].kind, DiffLineKind::Del);
        assert_eq!(
            (hunk.lines[1].old_no, hunk.lines[1].new_no),
            (Some(2), None)
        );
        assert_eq!(hunk.lines[2].kind, DiffLineKind::Add);
        assert_eq!(
            (hunk.lines[2].old_no, hunk.lines[2].new_no),
            (None, Some(2))
        );
        assert_eq!(
            (hunk.lines[3].old_no, hunk.lines[3].new_no),
            (None, Some(3))
        );
        assert_eq!(
            (hunk.lines[4].old_no, hunk.lines[4].new_no),
            (Some(3), Some(4))
        );
        assert_eq!(parsed.stats(), (2, 1));
        assert_eq!(parsed.hunk_count(), 1);
        assert_eq!(hunk.index, 0);
    }

    #[test]
    fn parses_multiple_files_and_hunks_with_global_index() {
        let input = "--- a/a\n+++ b/a\n@@ -1 +1 @@\n-a\n+b\n--- a/b\n+++ b/b\n@@ -10,2 +10,2 @@\n x\n-y\n+z\n";
        let parsed = match parse_unified_diff(input) {
            Ok(parsed) => parsed,
            Err(error) => panic!("必须解析成功：{error}"),
        };
        assert_eq!(parsed.files.len(), 2);
        assert_eq!(parsed.files[0].hunks[0].index, 0);
        assert_eq!(parsed.files[1].hunks[0].index, 1);
        assert_eq!(parsed.files[1].hunks[0].old_start, 10);
    }

    #[test]
    fn keeps_no_newline_markers() {
        let input =
            "@@ -1 +1 @@\n-old\n\\ No newline at end of file\n+new\n\\ No newline at end of file\n";
        let parsed = match parse_unified_diff(input) {
            Ok(parsed) => parsed,
            Err(error) => panic!("必须解析成功：{error}"),
        };
        let hunk = &parsed.files[0].hunks[0];
        assert_eq!(hunk.lines[1].kind, DiffLineKind::NoNewline);
        assert_eq!(hunk.lines[3].kind, DiffLineKind::NoNewline);
        // 标记行不推进行号：第二个标记仍挂在新增行上。
        assert_eq!(hunk.lines[3].new_no, Some(1));
    }

    #[test]
    fn detects_conflict_blocks_with_labels() {
        let input =
            "@@ -1,7 +1,9 @@\n line\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> feature\n tail\n";
        let parsed = match parse_unified_diff(input) {
            Ok(parsed) => parsed,
            Err(error) => panic!("必须解析成功：{error}"),
        };
        let hunk = &parsed.files[0].hunks[0];
        assert_eq!(hunk.conflicts.len(), 1);
        let block = &hunk.conflicts[0];
        assert_eq!(block.span(), 1..6);
        assert_eq!(block.hunk_index, 0);
        assert_eq!(block.ours_label, "HEAD");
        assert_eq!(block.theirs_label, "feature");
        assert!(block.contains(3));
        assert!(!block.contains(6));
        assert_eq!(
            hunk.conflicts[0],
            ConflictBlock {
                start: 1,
                end: 5,
                hunk_index: 0,
                ours_label: "HEAD".to_string(),
                theirs_label: "feature".to_string(),
            }
        );
    }

    #[test]
    fn unterminated_conflict_is_reported_but_does_not_panic() {
        let input = "@@ -1,3 +1,3 @@\n<<<<<<< HEAD\nours\n";
        let parsed = match parse_unified_diff(input) {
            Ok(parsed) => parsed,
            Err(error) => panic!("必须解析成功：{error}"),
        };
        assert!(parsed.files[0].hunks[0].conflicts.is_empty());
        assert!(parsed
            .warnings
            .iter()
            .any(|warning| warning.contains("冲突块")));
    }

    #[test]
    fn invalid_input_degrades_instead_of_panicking() {
        assert_eq!(
            parse_unified_diff("这不是 diff\n随便两行"),
            Err(DiffParseError::MissingHunk)
        );
        // 空 diff 是合法的「没有差异」。
        assert_eq!(
            parse_unified_diff("   \n").map(|diff| diff.is_empty()),
            Ok(true)
        );
        // 块头写坏了只提示，不影响其它块。
        let input = "@@ 坏块头 @@\n@@ -1 +1 @@\n-a\n+b\n";
        let parsed = match parse_unified_diff(input) {
            Ok(parsed) => parsed,
            Err(error) => panic!("必须解析成功：{error}"),
        };
        assert_eq!(parsed.hunk_count(), 1);
        assert!(!parsed.warnings.is_empty());
    }

    #[test]
    fn side_by_side_pairs_deletions_with_insertions() {
        let input = "@@ -1,3 +1,4 @@\n same\n-a\n-b\n+x\n+y\n+z\n end\n";
        let parsed = match parse_unified_diff(input) {
            Ok(parsed) => parsed,
            Err(error) => panic!("必须解析成功：{error}"),
        };
        let rows = side_by_side_rows(&parsed.files[0].hunks[0].lines);
        // 上下文 / 两对增删 / 多出来的一行新增 / 上下文 = 5 行。
        assert_eq!(rows.len(), 5);
        assert_eq!(
            rows[0].old.as_ref().map(|cell| cell.text.as_str()),
            Some("same")
        );
        assert_eq!(
            rows[0].new.as_ref().map(|cell| cell.text.as_str()),
            Some("same")
        );
        assert_eq!(
            rows[1].old.as_ref().map(|cell| cell.text.as_str()),
            Some("a")
        );
        assert_eq!(
            rows[1].new.as_ref().map(|cell| cell.text.as_str()),
            Some("x")
        );
        assert_eq!(
            rows[2].old.as_ref().map(|cell| cell.text.as_str()),
            Some("b")
        );
        assert_eq!(
            rows[2].new.as_ref().map(|cell| cell.text.as_str()),
            Some("y")
        );
        assert!(rows[3].old.is_none());
        assert_eq!(
            rows[3].new.as_ref().map(|cell| cell.text.as_str()),
            Some("z")
        );
        // 行号也带过来了。
        assert_eq!(rows[1].old.as_ref().and_then(|cell| cell.no), Some(2));
        assert_eq!(rows[1].new.as_ref().and_then(|cell| cell.no), Some(2));
    }

    #[test]
    fn side_by_side_skips_conflict_markers_for_the_card() {
        let input = "@@ -1,5 +1,7 @@\n a\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> x\n b\n";
        let parsed = match parse_unified_diff(input) {
            Ok(parsed) => parsed,
            Err(error) => panic!("必须解析成功：{error}"),
        };
        let hunk = &parsed.files[0].hunks[0];
        let block = &hunk.conflicts[0];
        let rest: Vec<_> = hunk
            .lines
            .iter()
            .enumerate()
            .filter(|(index, _)| !block.contains(*index))
            .map(|(_, line)| line.clone())
            .collect();
        let rows = side_by_side_rows(&rest);
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows[0].old.as_ref().map(|cell| cell.text.as_str()),
            Some("a")
        );
        assert_eq!(
            rows[1].new.as_ref().map(|cell| cell.text.as_str()),
            Some("b")
        );
    }

    #[test]
    fn unified_rows_keep_original_indices() {
        let parsed = match parse_unified_diff(SAMPLE) {
            Ok(parsed) => parsed,
            Err(error) => panic!("必须解析成功：{error}"),
        };
        let rows = unified_rows(&parsed.files[0].hunks[0]);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[2].index, 2);
        assert_eq!(rows[2].kind, DiffLineKind::Add);
        assert_eq!(rows[2].text, "    new();");
    }

    #[test]
    fn diff_mode_parses_both_spellings() {
        assert_eq!(DiffMode::from_str("unified"), Some(DiffMode::Unified));
        assert_eq!(
            DiffMode::from_str("side_by_side"),
            Some(DiffMode::SideBySide)
        );
        assert_eq!(DiffMode::from_str("split"), Some(DiffMode::SideBySide));
        assert_eq!(DiffMode::from_str("triple"), None);
        assert_eq!(DiffMode::Unified.label(), "统一视图");
        assert_eq!(DiffMode::SideBySide.id(), "side_by_side");
    }
}
