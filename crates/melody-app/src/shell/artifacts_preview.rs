//! 产物页的文件预览：按扩展名与大小分类，文本 / Markdown / 代码按上限读取，
//! CSV / TSV 解析成真实表格，Markdown 从真实标题生成大纲并可点击跳转，
//! 图片校验签名后交给 GPUI 解码并提供适应 / 100% / 有限档位缩放，
//! HTML 以净化后的源码展示，二进制与超大文件给出诚实说明。
//!
//! 分类、读取、CSV 解析、标题提取与缩放计算都是纯函数（只依赖路径、大小与
//! 文件字节），渲染路径不读磁盘：点击文件时由壳层调用 [`load_preview`] 生成快照，
//! 页面只负责展示。缩放档位与 Markdown 滚动句柄放在 GPUI 全局状态里，仅用于
//! 单个预览的交互，不伪造任何文件内容。

use std::io::Read;
use std::path::{Component, Path};
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::motion::{ease_out, DURATION_FAST};
use crate::plugins::renderer::{palette_from_app, render_markdown_readonly};
use crate::theme_bridge::ShellPalette;

use super::pages::format_bytes;

/// 文本 / Markdown / 代码预览的读取上限（字节）。
pub const PREVIEW_TEXT_MAX_BYTES: u64 = 256 * 1024;
/// 图片预览的读取上限（字节）。
pub const PREVIEW_IMAGE_MAX_BYTES: u64 = 8 * 1024 * 1024;
/// 未知扩展名嗅探二进制时读取的前缀长度。
const SNIFF_BYTES: usize = 8 * 1024;
/// CSV / TSV 表格最多展示的数据行数（不含表头）；超过时如实标注截断。
pub const PREVIEW_TABLE_MAX_ROWS: usize = 200;
/// CSV / TSV 表格最多展示的列数；更宽的表在补齐前先按列截断并如实标注。
pub const PREVIEW_TABLE_MAX_COLUMNS: usize = 40;
/// 图片缩放下限（25%）。
pub const MIN_ZOOM: f32 = 0.25;
/// 图片缩放上限（400%）。
pub const MAX_ZOOM: f32 = 4.0;
/// 图片缩放档位：有限、可预期，+/- 在相邻档位间移动并在两端钳制。
const ZOOM_LEVELS: [f32; 9] = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0];
/// Markdown 文档内滚动区的高度上限（px），大纲点击跳转需要独立的滚动容器。
const MARKDOWN_VIEW_MAX_HEIGHT: f32 = 540.0;
/// 图片舞台高度（px）。
const IMAGE_STAGE_HEIGHT: f32 = 420.0;
/// 图片舞台内边距（px）；显示尺寸按 420px 高舞台减去内边距与边框计算。
const IMAGE_STAGE_PADDING: f32 = 12.0;
/// 图片舞台边框宽度（px）。
const IMAGE_STAGE_BORDER: f32 = 1.0;
/// 图片舞台内容区高度（px）：与 Fit 模式 ObjectFit::Contain 使用的区域一致。
const IMAGE_STAGE_INNER_HEIGHT: f32 =
    IMAGE_STAGE_HEIGHT - 2.0 * (IMAGE_STAGE_PADDING + IMAGE_STAGE_BORDER);
/// 舞台尚未完成首帧布局时估算「适应」比例的兜底宽度（px）。
const IMAGE_STAGE_FALLBACK_WIDTH: f32 = 720.0;
/// CSV / TSV 表格每列宽度（px）。
const TABLE_COLUMN_WIDTH: f32 = 168.0;
/// CSV / TSV 表格行号列宽度（px）。
const TABLE_ROW_HEAD_WIDTH: f32 = 44.0;
/// CSV / TSV 表格每行高度（px）。
const TABLE_ROW_HEIGHT: f32 = 28.0;

/// 文本预览的排版类别。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextPreviewKind {
    /// 纯文本 / 日志。
    Plain,
    /// Markdown 文档（带标题大纲）。
    Markdown,
    /// 代码 / 配置 / 结构化文本。
    Code,
    /// CSV 表格（逗号分隔）。
    Csv,
    /// TSV 表格（制表符分隔）。
    Tsv,
    /// HTML 源码（净化后展示，不执行脚本）。
    Html,
}

impl TextPreviewKind {
    /// 中文类别名。
    pub fn label(self) -> &'static str {
        match self {
            Self::Plain => "文本",
            Self::Markdown => "Markdown",
            Self::Code => "代码",
            Self::Csv => "CSV 表格",
            Self::Tsv => "TSV 表格",
            Self::Html => "HTML 源码",
        }
    }

    /// 表格类预览的字段分隔符。
    pub fn delimiter(self) -> Option<char> {
        match self {
            Self::Csv => Some(','),
            Self::Tsv => Some('\t'),
            _ => None,
        }
    }
}

/// 支持的图片格式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImagePreviewKind {
    /// PNG。
    Png,
    /// JPEG（`.jpg` / `.jpeg`）。
    Jpeg,
    /// WebP。
    Webp,
    /// GIF。
    Gif,
}

impl ImagePreviewKind {
    /// 格式名。
    pub fn label(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::Webp => "WebP",
            Self::Gif => "GIF",
        }
    }

    /// 交给 GPUI 解码时使用的格式。
    pub fn gpui_format(self) -> ImageFormat {
        match self {
            Self::Png => ImageFormat::Png,
            Self::Jpeg => ImageFormat::Jpeg,
            Self::Webp => ImageFormat::Webp,
            Self::Gif => ImageFormat::Gif,
        }
    }

    /// 校验文件头，避免把扩展名对不上的内容交给解码器。
    pub fn matches_signature(self, bytes: &[u8]) -> bool {
        match self {
            Self::Png => bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
            Self::Jpeg => bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
            Self::Gif => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
            Self::Webp => bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
        }
    }
}

/// 只依赖路径与大小的预览分类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewClassification {
    /// 文本 / Markdown / 代码 / 表格 / HTML 源码（超过上限时读取前缀并标注截断）。
    Text(TextPreviewKind),
    /// 图片（未超过图片上限）。
    Image(ImagePreviewKind),
    /// 扩展名未知：需要读取前缀判断文本 / 二进制。
    Unknown,
    /// 图片超过预览上限：不读取内容。
    TooLarge {
        /// 图片格式。
        kind: ImagePreviewKind,
        /// 图片允许读取的上限（字节）。
        limit_bytes: u64,
    },
}

/// 按扩展名与大小分类文件；不读取文件内容。
pub fn classify_preview(relative_path: &str, size_bytes: u64) -> PreviewClassification {
    if let Some(kind) = image_kind_for_path(relative_path) {
        if size_bytes > PREVIEW_IMAGE_MAX_BYTES {
            return PreviewClassification::TooLarge {
                kind,
                limit_bytes: PREVIEW_IMAGE_MAX_BYTES,
            };
        }
        return PreviewClassification::Image(kind);
    }
    if let Some(kind) = text_kind_for_path(relative_path) {
        return PreviewClassification::Text(kind);
    }
    PreviewClassification::Unknown
}

/// 一次文件预览的快照（路径 + 读取结果）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactPreview {
    /// 相对工作区根目录的路径。
    pub relative_path: String,
    /// 读取结果。
    pub content: PreviewContent,
}

/// 预览读取结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewContent {
    /// 文本 / Markdown / 代码 / 表格 / HTML 源码（可能因超过上限而截断）。
    Text {
        /// 排版类别。
        kind: TextPreviewKind,
        /// 已读取的文本。
        text: String,
        /// 是否因为超过上限而只读取了前缀。
        truncated: bool,
        /// 文件总大小（字节）。
        total_bytes: u64,
    },
    /// 图片字节（已校验文件头）。
    Image {
        /// 图片格式。
        kind: ImagePreviewKind,
        /// 原始字节。
        bytes: Vec<u8>,
    },
    /// 二进制文件：不尝试解码。
    Binary {
        /// 文件大小（字节）。
        size_bytes: u64,
    },
    /// 图片超过预览上限：不读取内容。
    TooLarge {
        /// 图片格式。
        kind: ImagePreviewKind,
        /// 文件大小（字节）。
        size_bytes: u64,
        /// 图片允许读取的上限（字节）。
        limit_bytes: u64,
    },
    /// 读取失败或内容与扩展名不符。
    Error(String),
}

/// 解析后的 CSV / TSV 表格（表头单独一行，数据行按最大列数补齐）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CsvTable {
    /// 表头单元格（第一行，补齐到总列数）。
    pub headers: Vec<String>,
    /// 数据行（不含表头，最多保留调用方给的上限）。
    pub rows: Vec<Vec<String>>,
    /// 解析出的数据行总数（不含表头）。
    pub total_rows: usize,
    /// 表格总列数（取所有行中最多的列数，最多 [`PREVIEW_TABLE_MAX_COLUMNS`]）。
    pub total_columns: usize,
    /// 截断前源表里最宽一行的列数（用于如实说明省略了多少列）。
    pub source_columns: usize,
    /// 是否因为列数上限而只保留了前若干列。
    pub columns_truncated: bool,
    /// 是否因为行数上限而只保留了前若干行数据。
    pub truncated: bool,
    /// 是否存在列数与表头不一致、已被补齐空单元格的行。
    pub ragged: bool,
}

/// Markdown 大纲里的一个真实标题。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownHeading {
    /// 标题层级（1..=6）。
    pub level: u8,
    /// 去掉行内 Markdown 标记后的展示文本。
    pub text: String,
    /// 标题所在行（0 起，基于 `text.lines()`）。
    pub line: usize,
    /// 标题所属的文档分段索引（与 [`split_markdown_sections`] 的返回顺序一致）。
    pub section_index: usize,
}

/// Markdown 文档分段：每个标题开始一个新分段，用于滚动跳转。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarkdownSection {
    /// 起始行（含，0 起）。
    pub start_line: usize,
    /// 结束行（不含）。
    pub end_line: usize,
}

/// 判断相对路径是否安全：必须是工作区内的普通相对路径，不能是绝对路径或包含 `..`。
pub fn is_safe_relative_path(relative_path: &str) -> bool {
    if relative_path.trim().is_empty() {
        return false;
    }
    let path = Path::new(relative_path);
    if path.is_absolute() {
        return false;
    }
    let mut has_normal = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => has_normal = true,
            _ => return false,
        }
    }
    has_normal
}

/// 读取工作区里的一个文件，生成预览内容。
///
/// 文本 / Markdown / 代码 / 表格 / HTML 最多读取 [`PREVIEW_TEXT_MAX_BYTES`]，图片最多读取
/// [`PREVIEW_IMAGE_MAX_BYTES`]；超过上限、二进制或读取失败都返回明确的说明，
/// 不伪造内容。
pub fn load_preview(root: &Path, relative_path: &str) -> PreviewContent {
    if !is_safe_relative_path(relative_path) {
        return PreviewContent::Error("无效的文件路径".to_string());
    }
    let path = root.join(relative_path);
    let metadata = match std::fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) => return PreviewContent::Error(format!("无法读取文件：{error}")),
    };
    if !metadata.is_file() {
        return PreviewContent::Error("只能预览普通文件".to_string());
    }
    let size_bytes = metadata.len();
    match classify_preview(relative_path, size_bytes) {
        PreviewClassification::TooLarge { kind, limit_bytes } => PreviewContent::TooLarge {
            kind,
            size_bytes,
            limit_bytes,
        },
        PreviewClassification::Image(kind) => load_image(&path, kind, size_bytes),
        PreviewClassification::Text(kind) => load_text(&path, kind, size_bytes),
        PreviewClassification::Unknown => load_unknown(&path, size_bytes),
    }
}

fn image_kind_for_path(path: &str) -> Option<ImagePreviewKind> {
    match extension_lower(path).as_deref() {
        Some("png") => Some(ImagePreviewKind::Png),
        Some("jpg" | "jpeg") => Some(ImagePreviewKind::Jpeg),
        Some("webp") => Some(ImagePreviewKind::Webp),
        Some("gif") => Some(ImagePreviewKind::Gif),
        _ => None,
    }
}

fn text_kind_for_path(path: &str) -> Option<TextPreviewKind> {
    let name = file_name_lower(path);
    if matches!(
        name.as_str(),
        "readme"
            | "license"
            | "makefile"
            | "dockerfile"
            | "procfile"
            | ".gitignore"
            | ".gitattributes"
            | ".editorconfig"
    ) {
        return Some(TextPreviewKind::Plain);
    }
    let extension = extension_lower(path)?;
    match extension.as_str() {
        "md" | "markdown" | "mdx" => Some(TextPreviewKind::Markdown),
        "csv" => Some(TextPreviewKind::Csv),
        "tsv" => Some(TextPreviewKind::Tsv),
        "html" | "htm" => Some(TextPreviewKind::Html),
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "json" | "jsonc" | "toml" | "yaml"
        | "yml" | "css" | "scss" | "less" | "sh" | "bash" | "zsh" | "fish" | "py" | "rb" | "go"
        | "java" | "kt" | "kts" | "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "cs"
        | "swift" | "m" | "mm" | "php" | "lua" | "sql" | "xml" | "svg" | "gradle" | "cmake"
        | "ini" | "cfg" | "conf" | "lock" | "env" => Some(TextPreviewKind::Code),
        "txt" | "text" | "log" | "rst" | "adoc" | "org" | "tex" => Some(TextPreviewKind::Plain),
        _ => None,
    }
}

fn file_name_lower(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

fn extension_lower(path: &str) -> Option<String> {
    Path::new(path)
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
}

fn read_prefix(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|error| format!("无法打开文件：{error}"))?;
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| format!("读取文件失败：{error}"))?;
    Ok(bytes)
}

fn load_text(path: &Path, kind: TextPreviewKind, size_bytes: u64) -> PreviewContent {
    let bytes = match read_prefix(path, PREVIEW_TEXT_MAX_BYTES) {
        Ok(bytes) => bytes,
        Err(error) => return PreviewContent::Error(error),
    };
    text_from_bytes(bytes, kind, size_bytes)
}

fn load_unknown(path: &Path, size_bytes: u64) -> PreviewContent {
    let bytes = match read_prefix(path, PREVIEW_TEXT_MAX_BYTES) {
        Ok(bytes) => bytes,
        Err(error) => return PreviewContent::Error(error),
    };
    let truncated = bytes.len() as u64 > PREVIEW_TEXT_MAX_BYTES;
    let slice = if truncated {
        &bytes[..PREVIEW_TEXT_MAX_BYTES as usize]
    } else {
        &bytes[..]
    };
    if slice.contains(&0) {
        return PreviewContent::Binary { size_bytes };
    }
    // 未知扩展名只嗅探前缀：前缀不是合法 UTF-8 就按二进制处理。
    let sniff_len = slice.len().min(SNIFF_BYTES);
    if std::str::from_utf8(&slice[..sniff_len]).is_err() {
        return PreviewContent::Binary { size_bytes };
    }
    text_from_bytes(bytes, TextPreviewKind::Plain, size_bytes)
}

/// 把已读取的字节解码成文本预览：含 NUL 或非法 UTF-8 视为二进制；超过上限时
/// 只保留合法前缀并标注截断。
fn text_from_bytes(bytes: Vec<u8>, kind: TextPreviewKind, size_bytes: u64) -> PreviewContent {
    let truncated = bytes.len() as u64 > PREVIEW_TEXT_MAX_BYTES;
    let slice = if truncated {
        &bytes[..PREVIEW_TEXT_MAX_BYTES as usize]
    } else {
        &bytes[..]
    };
    if slice.contains(&0) {
        return PreviewContent::Binary { size_bytes };
    }
    let text = match std::str::from_utf8(slice) {
        Ok(text) => text.to_string(),
        // 截断可能切在多字节字符中间：只取合法前缀。
        Err(error) if truncated && error.error_len().is_none() => {
            match std::str::from_utf8(&slice[..error.valid_up_to()]) {
                Ok(text) => text.to_string(),
                Err(_) => return PreviewContent::Binary { size_bytes },
            }
        }
        Err(_) => return PreviewContent::Binary { size_bytes },
    };
    PreviewContent::Text {
        kind,
        text,
        truncated,
        total_bytes: size_bytes.max(bytes.len() as u64),
    }
}

fn load_image(path: &Path, kind: ImagePreviewKind, size_bytes: u64) -> PreviewContent {
    let bytes = match read_prefix(path, PREVIEW_IMAGE_MAX_BYTES) {
        Ok(bytes) => bytes,
        Err(error) => return PreviewContent::Error(error),
    };
    if bytes.len() as u64 > PREVIEW_IMAGE_MAX_BYTES {
        return PreviewContent::TooLarge {
            kind,
            size_bytes: size_bytes.max(bytes.len() as u64),
            limit_bytes: PREVIEW_IMAGE_MAX_BYTES,
        };
    }
    if !kind.matches_signature(&bytes) {
        return PreviewContent::Error(format!("文件内容不是有效的 {} 图片", kind.label()));
    }
    PreviewContent::Image { kind, bytes }
}

/// 把 CSV / TSV 文本按分隔符解析成行（支持 RFC 4180 风格的引号、双写引号、
/// 引号内换行与 CRLF）；空文本返回空行集，末尾换行不会凭空多出一行。
pub fn parse_delimited_rows(source: &str, delimiter: char) -> Vec<Vec<String>> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    if source.is_empty() {
        return Vec::new();
    }
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut field_started = false;
    let mut chars = source.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else if ch == '\r' {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                field.push('\n');
            } else {
                field.push(ch);
            }
            field_started = true;
        } else if ch == '"' && field.is_empty() && !field_started {
            in_quotes = true;
            field_started = true;
        } else if ch == delimiter {
            row.push(std::mem::take(&mut field));
            field_started = false;
        } else if ch == '\n' || ch == '\r' {
            if ch == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            row.push(std::mem::take(&mut field));
            rows.push(std::mem::take(&mut row));
            field_started = false;
        } else {
            field.push(ch);
            field_started = true;
        }
    }
    if field_started || !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// 把 CSV / TSV 文本解析成可展示的表格：第一行作表头，其余为数据行；
/// 不整齐的行按展示列数补空单元格并记录 `ragged`，数据行超过 `max_rows` 时
/// 只保留前 `max_rows` 行，列数超过 [`PREVIEW_TABLE_MAX_COLUMNS`] 时在补齐前
/// 先按列截断（避免超宽表按最大列数填充造成内存与元素数量爆炸），两者都如实标注。
pub fn parse_csv_table(source: &str, delimiter: char, max_rows: usize) -> CsvTable {
    let raw = parse_delimited_rows(source, delimiter);
    if raw.is_empty() {
        return CsvTable::default();
    }
    let header_len = raw[0].len();
    let source_columns = raw.iter().map(Vec::len).max().unwrap_or(0);
    let total_columns = source_columns.min(PREVIEW_TABLE_MAX_COLUMNS);
    let columns_truncated = source_columns > total_columns;
    let ragged = raw.iter().any(|row| row.len() != header_len);
    let mut headers: Vec<String> = raw[0].iter().take(total_columns).cloned().collect();
    headers.resize(total_columns, String::new());
    let data = &raw[1..];
    let total_rows = data.len();
    let shown = data.len().min(max_rows);
    let truncated = data.len() > shown;
    let rows = data[..shown]
        .iter()
        .map(|row| {
            let mut padded: Vec<String> = row.iter().take(total_columns).cloned().collect();
            padded.resize(total_columns, String::new());
            padded
        })
        .collect();
    CsvTable {
        headers,
        rows,
        total_rows,
        total_columns,
        source_columns,
        columns_truncated,
        truncated,
        ragged,
    }
}

/// 清除 HTML 源码里的控制字符并统一换行，用于惰性源码展示（不执行脚本与资源）。
pub fn sanitize_html_source(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\n');
            }
            '\n' | '\t' => out.push(ch),
            ch if ch.is_control() => {}
            ch => out.push(ch),
        }
    }
    out
}

fn parse_atx_heading(line: &str) -> Option<(u8, String)> {
    let trimmed = line.trim_start();
    let count = trimmed.chars().take_while(|ch| *ch == '#').count();
    if !(1..=6).contains(&count) {
        return None;
    }
    let rest = trimmed[count..].trim();
    if rest.is_empty() {
        return None;
    }
    // CommonMark：只有前面跟着空白（或整段都是 #）的结尾 # 序列才算闭合标记，
    // `# C#` 的 `#` 是标题文字本身。
    let without_closing = rest.trim_end_matches('#');
    let rest = if without_closing.len() == rest.len() {
        rest
    } else if without_closing.is_empty() || without_closing.ends_with(char::is_whitespace) {
        without_closing.trim_end()
    } else {
        rest
    };
    if rest.is_empty() {
        return None;
    }
    Some((count as u8, clean_inline_markdown(rest)))
}

fn clean_inline_markdown(input: &str) -> String {
    let mut out = String::new();
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            }
            '`' | '*' => {}
            '~' if chars.peek() == Some(&'~') => {
                chars.next();
            }
            '!' if chars.peek() == Some(&'[') => {
                chars.next();
                let label = take_bracket_label(&mut chars);
                skip_link_target(&mut chars);
                out.push_str(&clean_inline_markdown(&label));
            }
            '[' => {
                let label = take_bracket_label(&mut chars);
                if chars.peek() == Some(&'(') {
                    skip_link_target(&mut chars);
                    out.push_str(&clean_inline_markdown(&label));
                } else {
                    out.push('[');
                    out.push_str(&label);
                }
            }
            _ => out.push(ch),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn take_bracket_label(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut label = String::new();
    let mut depth = 1usize;
    for ch in chars.by_ref() {
        match ch {
            '[' => {
                depth += 1;
                label.push(ch);
            }
            ']' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
                label.push(ch);
            }
            _ => label.push(ch),
        }
    }
    label
}

fn skip_link_target(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    if chars.peek() != Some(&'(') {
        return;
    }
    chars.next();
    let mut depth = 1usize;
    for ch in chars.by_ref() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
    }
}

/// 从 Markdown 源文本提取真实的 ATX 标题（H1-H6，`#` 开头，与
/// `render_markdown_readonly` 的块解析一致），跳过围栏代码块里的 `#` 行，
/// 行内标记（代码反引号、加粗、链接等）只保留可读文字。
///
/// 只识别 ATX 风格标题；Setext 标题（`Title` 后跟 `===` / `---` 下划线）不会
/// 进入大纲，因为预览渲染器本身也不把下划线行当作标题。
pub fn extract_markdown_headings(text: &str) -> Vec<MarkdownHeading> {
    let lines: Vec<&str> = text.lines().collect();
    let mut raw: Vec<(u8, String, usize)> = Vec::new();
    let mut in_fence = false;
    for (line_index, line) in lines.iter().enumerate() {
        let trimmed = line.trim_end();
        if trimmed.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if let Some((level, heading)) = parse_atx_heading(trimmed) {
            raw.push((level, heading, line_index));
        }
    }
    let intro = match raw.first() {
        Some((_, _, first_line)) => lines
            .iter()
            .take(*first_line)
            .any(|line| !line.trim().is_empty()),
        None => false,
    };
    let offset = usize::from(intro);
    raw.into_iter()
        .enumerate()
        .map(|(index, (level, text, line))| MarkdownHeading {
            level,
            text,
            line,
            section_index: index + offset,
        })
        .collect()
}

/// 按标题把 Markdown 切成可独立渲染的分段：首个标题前的非空正文单独成段，
/// 之后每个标题开始一个新分段。空文档返回空分段。
pub fn split_markdown_sections(text: &str, headings: &[MarkdownHeading]) -> Vec<MarkdownSection> {
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return Vec::new();
    }
    if headings.is_empty() {
        return vec![MarkdownSection {
            start_line: 0,
            end_line: lines.len(),
        }];
    }
    let mut sections = Vec::new();
    let first_line = headings[0].line.min(lines.len());
    if first_line > 0
        && lines
            .iter()
            .take(first_line)
            .any(|line| !line.trim().is_empty())
    {
        sections.push(MarkdownSection {
            start_line: 0,
            end_line: first_line,
        });
    }
    for (index, heading) in headings.iter().enumerate() {
        let start = heading.line.min(lines.len());
        let end = headings
            .get(index + 1)
            .map(|next| next.line.min(lines.len()))
            .unwrap_or(lines.len());
        if start < end {
            sections.push(MarkdownSection {
                start_line: start,
                end_line: end,
            });
        }
    }
    sections
}

fn markdown_slice(text: &str, section: MarkdownSection) -> String {
    text.lines()
        .skip(section.start_line)
        .take(section.end_line.saturating_sub(section.start_line))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 把图片缩放值钳制到 [`MIN_ZOOM`, `MAX_ZOOM`]；非有限值回退到 100%。
pub fn clamp_zoom(zoom: f32) -> f32 {
    if !zoom.is_finite() {
        return 1.0;
    }
    zoom.clamp(MIN_ZOOM, MAX_ZOOM)
}

/// 在有限档位间步进缩放：正方向取下一个更大的档位，负方向取下一个更小的档位，
/// 两端钳制；0 返回当前（钳制后的）缩放值。
pub fn step_zoom(current: f32, direction: i32) -> f32 {
    let current = clamp_zoom(current);
    if direction > 0 {
        next_level_above(current).unwrap_or(MAX_ZOOM)
    } else if direction < 0 {
        next_level_below(current).unwrap_or(MIN_ZOOM)
    } else {
        current
    }
}

fn next_level_above(scale: f32) -> Option<f32> {
    ZOOM_LEVELS
        .iter()
        .copied()
        .find(|level| *level > scale + 0.0001)
}

fn next_level_below(scale: f32) -> Option<f32> {
    ZOOM_LEVELS
        .iter()
        .rev()
        .copied()
        .find(|level| *level < scale - 0.0001)
}

/// 计算图片在舞台几何里的「适应」显示比例：与 Fit 模式的 contain 使用同一块
/// 内部区域（舞台尺寸减去内边距与边框），所以小图可以被放大到超过 100%。
pub fn fit_scale_for(
    image_width: u32,
    image_height: u32,
    stage_width: f32,
    stage_height: f32,
) -> f32 {
    let chrome = 2.0 * (IMAGE_STAGE_PADDING + IMAGE_STAGE_BORDER);
    let available_width = (stage_width - chrome).max(1.0);
    let available_height = (stage_height - chrome).max(1.0);
    let image_width = image_width.max(1) as f32;
    let image_height = image_height.max(1) as f32;
    (available_width / image_width)
        .min(available_height / image_height)
        .max(0.001)
}

/// 缩放值对应的百分比文本数值。
pub fn zoom_percent(zoom: f32) -> u32 {
    (clamp_zoom(zoom) * 100.0).round() as u32
}

/// 图片缩放的交互模式。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum ImageZoom {
    /// 适应窗口（contain）。
    #[default]
    Fit,
    /// 显式缩放倍率（1.0 = 100%，即原始像素尺寸）。
    Scale(f32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ZoomAction {
    Fit,
    Actual,
    StepIn,
    StepOut,
}

/// 从 Fit 步进时，以当前真实显示的适应比例为基准，取有限档位里严格大于 / 小于
/// 它的最近一档；已超出所有档位（例如超大图 fit < 25%）时保持 Fit 不动。
fn next_zoom(current: ImageZoom, action: ZoomAction, fit_scale: f32) -> ImageZoom {
    match action {
        ZoomAction::Fit => ImageZoom::Fit,
        ZoomAction::Actual => ImageZoom::Scale(1.0),
        ZoomAction::StepIn => match current {
            ImageZoom::Fit => next_level_above(fit_scale)
                .map(ImageZoom::Scale)
                .unwrap_or(ImageZoom::Fit),
            ImageZoom::Scale(zoom) => ImageZoom::Scale(step_zoom(zoom, 1)),
        },
        ZoomAction::StepOut => match current {
            ImageZoom::Fit => next_level_below(fit_scale)
                .map(ImageZoom::Scale)
                .unwrap_or(ImageZoom::Fit),
            ImageZoom::Scale(zoom) => ImageZoom::Scale(step_zoom(zoom, -1)),
        },
    }
}

fn fit_scale_from_handle(handle: &ScrollHandle, dimensions: (u32, u32)) -> f32 {
    let bounds = handle.bounds();
    let width = f32::from(bounds.size.width);
    let height = f32::from(bounds.size.height);
    let stage_width = if width > 0.0 && width.is_finite() {
        width
    } else {
        IMAGE_STAGE_FALLBACK_WIDTH
    };
    let stage_height = if height > 0.0 && height.is_finite() {
        height
    } else {
        IMAGE_STAGE_HEIGHT
    };
    fit_scale_for(dimensions.0, dimensions.1, stage_width, stage_height)
}

/// 从图片文件头读取真实像素尺寸（用于 100% 与缩放档位）；读不出时返回 `None`。
fn image_dimensions(kind: ImagePreviewKind, bytes: &[u8]) -> Option<(u32, u32)> {
    match kind {
        ImagePreviewKind::Png => {
            if bytes.len() < 24 {
                return None;
            }
            let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
            let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
            (width > 0 && height > 0).then_some((width, height))
        }
        ImagePreviewKind::Gif => {
            if bytes.len() < 10 {
                return None;
            }
            let width = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
            let height = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
            (width > 0 && height > 0).then_some((width, height))
        }
        ImagePreviewKind::Jpeg => jpeg_dimensions(bytes),
        ImagePreviewKind::Webp => webp_dimensions(bytes),
    }
}

fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut offset = 2usize;
    while offset + 3 <= bytes.len() {
        if bytes[offset] != 0xFF {
            offset += 1;
            continue;
        }
        let mut marker_offset = offset + 1;
        while marker_offset < bytes.len() && bytes[marker_offset] == 0xFF {
            marker_offset += 1;
        }
        if marker_offset >= bytes.len() {
            return None;
        }
        let marker = bytes[marker_offset];
        offset = marker_offset + 1;
        if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            continue;
        }
        if marker == 0xD9 || marker == 0xDA {
            return None;
        }
        if offset + 2 > bytes.len() {
            return None;
        }
        let length = u16::from_be_bytes([bytes[offset], bytes[offset + 1]]) as usize;
        if length < 2 || offset + length > bytes.len() {
            return None;
        }
        let is_sof = matches!(
            marker,
            0xC0 | 0xC1
                | 0xC2
                | 0xC3
                | 0xC5
                | 0xC6
                | 0xC7
                | 0xC9
                | 0xCA
                | 0xCB
                | 0xCD
                | 0xCE
                | 0xCF
        );
        if is_sof {
            if length < 7 {
                return None;
            }
            let height = u16::from_be_bytes([bytes[offset + 3], bytes[offset + 4]]) as u32;
            let width = u16::from_be_bytes([bytes[offset + 5], bytes[offset + 6]]) as u32;
            return (width > 0 && height > 0).then_some((width, height));
        }
        offset += length;
    }
    None
}

fn webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 30 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }
    match &bytes[12..16] {
        b"VP8 " => {
            if bytes[23] != 0x9D || bytes[24] != 0x01 || bytes[25] != 0x2A {
                return None;
            }
            let width = (u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF) as u32;
            let height = (u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF) as u32;
            (width > 0 && height > 0).then_some((width, height))
        }
        b"VP8L" => {
            if bytes[20] != 0x2F {
                return None;
            }
            let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
            let width = (bits & 0x3FFF) + 1;
            let height = ((bits >> 14) & 0x3FFF) + 1;
            Some((width, height))
        }
        b"VP8X" => {
            let width = 1 + (bytes[24] as u32 | (bytes[25] as u32) << 8 | (bytes[26] as u32) << 16);
            let height =
                1 + (bytes[27] as u32 | (bytes[28] as u32) << 8 | (bytes[29] as u32) << 16);
            Some((width, height))
        }
        _ => None,
    }
}

/// 预览交互状态（缩放档位与 Markdown 滚动句柄）。
///
/// 只在 [`artifacts_preview`] 内部使用：壳层每次渲染预览都会读取同一份全局状态，
/// 切换文件时自动重置缩放并回到文档顶部。
#[derive(Default)]
struct ArtifactsPreviewState {
    relative_path: Option<String>,
    zoom: ImageZoom,
    zoom_generation: u64,
    markdown_scroll: ScrollHandle,
    image_stage: ScrollHandle,
}

impl Global for ArtifactsPreviewState {}

struct PreviewStateSnapshot {
    zoom: ImageZoom,
    zoom_generation: u64,
    markdown_scroll: ScrollHandle,
    image_stage: ScrollHandle,
}

fn preview_state(cx: &mut App, relative_path: &str) -> PreviewStateSnapshot {
    if !cx.has_global::<ArtifactsPreviewState>() {
        cx.set_global(ArtifactsPreviewState::default());
    }
    let state = cx.global_mut::<ArtifactsPreviewState>();
    if state.relative_path.as_deref() != Some(relative_path) {
        state.relative_path = Some(relative_path.to_string());
        state.zoom = ImageZoom::Fit;
        state.zoom_generation = state.zoom_generation.wrapping_add(1);
        state.markdown_scroll.set_offset(point(px(0.), px(0.)));
        state.image_stage.set_offset(point(px(0.), px(0.)));
    }
    PreviewStateSnapshot {
        zoom: state.zoom,
        zoom_generation: state.zoom_generation,
        markdown_scroll: state.markdown_scroll.clone(),
        image_stage: state.image_stage.clone(),
    }
}

fn apply_zoom_action(cx: &mut App, action: ZoomAction, dimensions: Option<(u32, u32)>) {
    if !cx.has_global::<ArtifactsPreviewState>() {
        cx.set_global(ArtifactsPreviewState::default());
    }
    {
        let state = cx.global_mut::<ArtifactsPreviewState>();
        let fit_scale = dimensions
            .map(|dims| fit_scale_from_handle(&state.image_stage, dims))
            .unwrap_or(1.0);
        let next = next_zoom(state.zoom, action, fit_scale);
        if next != state.zoom {
            state.zoom = next;
            state.zoom_generation = state.zoom_generation.wrapping_add(1);
        }
    }
    cx.refresh_windows();
}

/// 预览正文：文本 / Markdown / 代码 / 表格 / HTML 源码 / 图片，或二进制、超大、错误的诚实说明。
pub fn render_preview(
    preview: &ArtifactPreview,
    palette: &ShellPalette,
    selection: Hsla,
    motion_enabled: bool,
    cx: &mut App,
) -> AnyElement {
    let snapshot = preview_state(cx, &preview.relative_path);
    match &preview.content {
        PreviewContent::Text {
            kind,
            text,
            truncated,
            total_bytes,
        } => render_text_preview(
            &preview.relative_path,
            *kind,
            text,
            *truncated,
            *total_bytes,
            &snapshot,
            palette,
            selection,
            cx,
        ),
        PreviewContent::Image { kind, bytes } => render_image_preview(
            &preview.relative_path,
            *kind,
            bytes,
            &snapshot,
            palette,
            selection,
            motion_enabled,
        ),
        PreviewContent::Binary { size_bytes } => preview_note(
            IconName::FileText,
            "二进制文件",
            &format!(
                "这个文件（{}）不是可预览的文本或图片，未读取内容。",
                format_bytes(*size_bytes)
            ),
            palette,
        ),
        PreviewContent::TooLarge {
            kind,
            size_bytes,
            limit_bytes,
        } => preview_note(
            IconName::TriangleAlert,
            "文件过大",
            &format!(
                "{} 图片（{}）超过预览上限 {}，未读取内容。",
                kind.label(),
                format_bytes(*size_bytes),
                format_bytes(*limit_bytes)
            ),
            palette,
        ),
        PreviewContent::Error(reason) => {
            preview_note(IconName::TriangleAlert, "无法预览", reason, palette)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_text_preview(
    relative_path: &str,
    kind: TextPreviewKind,
    text: &str,
    truncated: bool,
    total_bytes: u64,
    snapshot: &PreviewStateSnapshot,
    palette: &ShellPalette,
    selection: Hsla,
    cx: &mut App,
) -> AnyElement {
    let mut body = v_flex().w_full().gap(px(8.)).child(
        div()
            .w_full()
            .text_xs()
            .text_color(palette.muted_text)
            .child(format!("{} · {}", kind.label(), format_bytes(total_bytes))),
    );
    if truncated {
        body = body.child(
            div()
                .w_full()
                .text_xs()
                .text_color(palette.muted_text)
                .child(format!(
                    "文件较大，仅显示前 {}（共 {}）。",
                    format_bytes(PREVIEW_TEXT_MAX_BYTES),
                    format_bytes(total_bytes)
                )),
        );
    }
    if text.is_empty() {
        return body
            .child(
                div()
                    .text_sm()
                    .text_color(palette.muted_text)
                    .child("（空文件）"),
            )
            .into_any_element();
    }
    let content = match kind {
        TextPreviewKind::Markdown => {
            render_markdown_preview(relative_path, text, snapshot, palette, selection, cx)
        }
        TextPreviewKind::Csv | TextPreviewKind::Tsv => {
            render_csv_preview(text, kind, palette, selection)
        }
        TextPreviewKind::Html => render_html_source_preview(text, palette, selection, cx),
        TextPreviewKind::Code => {
            let mono = cx.theme().mono_font_family.clone();
            div()
                .w_full()
                .rounded(px(10.))
                .border_1()
                .border_color(palette.muted_text.alpha(0.14))
                .bg(selection.alpha(0.25))
                .p(px(12.))
                .overflow_x_hidden()
                .child(
                    div()
                        .w_full()
                        .font_family(mono)
                        .text_size(px(12.))
                        .line_height(px(18.))
                        .child(text.to_string()),
                )
                .into_any_element()
        }
        TextPreviewKind::Plain => div()
            .w_full()
            .rounded(px(10.))
            .border_1()
            .border_color(palette.muted_text.alpha(0.14))
            .p(px(12.))
            .child(
                div()
                    .w_full()
                    .text_sm()
                    .line_height(px(20.))
                    .child(text.to_string()),
            )
            .into_any_element(),
    };
    body.child(content).into_any_element()
}

fn render_markdown_preview(
    relative_path: &str,
    text: &str,
    snapshot: &PreviewStateSnapshot,
    palette: &ShellPalette,
    selection: Hsla,
    cx: &mut App,
) -> AnyElement {
    let headings = extract_markdown_headings(text);
    let token_palette = palette_from_app(cx);
    if headings.is_empty() {
        return div()
            .w_full()
            .child(render_markdown_readonly(text, &token_palette))
            .into_any_element();
    }
    let sections = split_markdown_sections(text, &headings);
    let scroll = snapshot.markdown_scroll.clone();
    let mut document = v_flex()
        .id(SharedString::from(format!(
            "artifact-markdown-scroll-{relative_path}"
        )))
        .flex_1()
        .min_w_0()
        .max_h(px(MARKDOWN_VIEW_MAX_HEIGHT))
        .overflow_y_scroll()
        .track_scroll(&scroll)
        .gap(px(10.));
    for section in &sections {
        let section_text = markdown_slice(text, *section);
        document = document.child(
            div()
                .w_full()
                .child(render_markdown_readonly(&section_text, &token_palette)),
        );
    }
    let mut outline = v_flex()
        .w(px(232.))
        .flex_shrink_0()
        .gap(px(2.))
        .p(px(10.))
        .rounded(px(10.))
        .border_1()
        .border_color(palette.muted_text.alpha(0.14))
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .pb(px(4.))
                .child(div().text_xs().font_semibold().child("大纲"))
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.muted_text)
                        .child(format!("{} 个标题", headings.len())),
                ),
        );
    for (index, heading) in headings.iter().enumerate() {
        let scroll = scroll.clone();
        let section_index = heading.section_index.min(sections.len().saturating_sub(1));
        let outline_id =
            SharedString::from(format!("artifact-markdown-outline-{relative_path}-{index}"));
        let indent = (heading.level.saturating_sub(1) as f32) * 10.0;
        outline = outline.child(
            h_flex()
                .id(outline_id)
                .w_full()
                .items_center()
                .gap(px(6.))
                .pl(px(6. + indent))
                .pr(px(6.))
                .py(px(4.))
                .rounded(px(6.))
                .cursor_pointer()
                .hover(move |style| style.bg(selection.alpha(0.4)))
                .on_click(move |_, window, cx| {
                    scroll.scroll_to_top_of_item(section_index);
                    window.refresh();
                    cx.refresh_windows();
                })
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(palette.muted_text)
                        .child(format!("H{}", heading.level)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .child(heading.text.clone()),
                ),
        );
    }
    h_flex()
        .w_full()
        .items_start()
        .gap(px(14.))
        .child(outline)
        .child(document)
        .into_any_element()
}

fn render_csv_preview(
    text: &str,
    kind: TextPreviewKind,
    palette: &ShellPalette,
    selection: Hsla,
) -> AnyElement {
    let delimiter = kind.delimiter().unwrap_or(',');
    let table = parse_csv_table(text, delimiter, PREVIEW_TABLE_MAX_ROWS);
    if table.headers.is_empty() {
        return div()
            .text_sm()
            .text_color(palette.muted_text)
            .child("（空表格）")
            .into_any_element();
    }
    let mut notes =
        v_flex()
            .w_full()
            .gap(px(2.))
            .child(
                div()
                    .text_xs()
                    .text_color(palette.muted_text)
                    .child(format!(
                        "{} 列 · {} 行数据",
                        table.total_columns, table.total_rows
                    )),
            );
    if table.columns_truncated {
        notes = notes.child(
            div()
                .text_xs()
                .text_color(palette.muted_text)
                .child(format!(
                    "表格共 {} 列，仅显示前 {} 列（已省略 {} 列）。",
                    table.source_columns,
                    table.total_columns,
                    table.source_columns - table.total_columns
                )),
        );
    }
    if table.truncated {
        notes = notes.child(
            div()
                .text_xs()
                .text_color(palette.muted_text)
                .child(format!(
                    "仅显示前 {} 行数据（共 {} 行）。",
                    table.rows.len(),
                    table.total_rows
                )),
        );
    }
    if table.ragged {
        notes = notes.child(
            div()
                .text_xs()
                .text_color(palette.muted_text)
                .child("部分行的列数与表头不一致，已按最大列数补齐空单元格。"),
        );
    }
    if table.rows.is_empty() {
        notes = notes.child(
            div()
                .text_xs()
                .text_color(palette.muted_text)
                .child("表格只有表头行，没有数据行。"),
        );
    }

    let border = palette.muted_text.alpha(0.12);
    let total_width = TABLE_ROW_HEAD_WIDTH + TABLE_COLUMN_WIDTH * table.total_columns as f32;
    let mut header_row = h_flex()
        .w_full()
        .items_center()
        .bg(selection.alpha(0.45))
        .border_b_1()
        .border_color(border)
        .child(
            h_flex()
                .w(px(TABLE_ROW_HEAD_WIDTH))
                .h(px(TABLE_ROW_HEIGHT))
                .flex_shrink_0()
                .items_center()
                .px(px(8.))
                .text_xs()
                .text_color(palette.muted_text)
                .child("#"),
        );
    for (column_index, cell) in table.headers.iter().enumerate() {
        header_row = header_row.child(
            h_flex()
                .w(px(TABLE_COLUMN_WIDTH))
                .h(px(TABLE_ROW_HEIGHT))
                .flex_shrink_0()
                .items_center()
                .px(px(8.))
                .when(column_index > 0, |this| {
                    this.border_l_1().border_color(border)
                })
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .font_semibold()
                        .child(cell.clone()),
                ),
        );
    }
    let mut grid = v_flex()
        .w(px(total_width))
        .rounded(px(10.))
        .border_1()
        .border_color(palette.muted_text.alpha(0.14))
        .child(header_row);
    for (row_index, row) in table.rows.iter().enumerate() {
        let mut line = h_flex()
            .w_full()
            .items_center()
            .border_b_1()
            .border_color(palette.muted_text.alpha(0.08))
            .hover(move |style| style.bg(selection.alpha(0.24)))
            .child(
                h_flex()
                    .w(px(TABLE_ROW_HEAD_WIDTH))
                    .h(px(TABLE_ROW_HEIGHT))
                    .flex_shrink_0()
                    .items_center()
                    .px(px(8.))
                    .text_xs()
                    .text_color(palette.muted_text)
                    .child(format!("{}", row_index + 1)),
            );
        for (column_index, cell) in row.iter().enumerate() {
            line = line.child(
                h_flex()
                    .w(px(TABLE_COLUMN_WIDTH))
                    .h(px(TABLE_ROW_HEIGHT))
                    .flex_shrink_0()
                    .items_center()
                    .px(px(8.))
                    .when(column_index > 0, |this| {
                        this.border_l_1().border_color(border)
                    })
                    .child(div().min_w_0().truncate().text_xs().child(cell.clone())),
            );
        }
        grid = grid.child(line);
    }
    v_flex()
        .w_full()
        .gap(px(8.))
        .child(notes)
        .child(
            div()
                .id(SharedString::from("artifact-csv-table-scroll"))
                .w_full()
                .overflow_x_scroll()
                .child(grid),
        )
        .into_any_element()
}

fn render_html_source_preview(
    text: &str,
    palette: &ShellPalette,
    selection: Hsla,
    cx: &mut App,
) -> AnyElement {
    let sanitized = sanitize_html_source(text);
    let mono = cx.theme().mono_font_family.clone();
    v_flex()
        .w_full()
        .gap(px(6.))
        .child(
            div()
                .text_xs()
                .text_color(palette.muted_text)
                .child("HTML 以净化后的源码显示：已移除控制字符，不执行脚本，也不加载外部资源。"),
        )
        .child(
            div()
                .w_full()
                .rounded(px(10.))
                .border_1()
                .border_color(palette.muted_text.alpha(0.14))
                .bg(selection.alpha(0.25))
                .p(px(12.))
                .overflow_x_hidden()
                .child(
                    div()
                        .w_full()
                        .font_family(mono)
                        .text_size(px(12.))
                        .line_height(px(18.))
                        .child(sanitized),
                ),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_image_preview(
    relative_path: &str,
    kind: ImagePreviewKind,
    bytes: &[u8],
    snapshot: &PreviewStateSnapshot,
    palette: &ShellPalette,
    selection: Hsla,
    motion_enabled: bool,
) -> AnyElement {
    let dimensions = image_dimensions(kind, bytes);
    let zoom = snapshot.zoom;
    let fit_scale = dimensions
        .map(|dims| fit_scale_from_handle(&snapshot.image_stage, dims))
        .unwrap_or(1.0);
    let displayed_scale = match zoom {
        ImageZoom::Fit => fit_scale,
        ImageZoom::Scale(scale) => scale,
    };
    let zoom_label = match zoom {
        ImageZoom::Fit => "适应".to_string(),
        ImageZoom::Scale(scale) => format!("{}%", zoom_percent(scale)),
    };
    let at_min = displayed_scale <= MIN_ZOOM + 0.0001;
    let at_max = displayed_scale >= MAX_ZOOM - 0.0001;
    let has_dimensions = dimensions.is_some();

    let zoom_out = Button::new(SharedString::from(format!(
        "artifact-image-zoom-out-{relative_path}"
    )))
    .ghost()
    .small()
    .icon(Icon::new(IconName::Minus).size_3())
    .tooltip("缩小一档（有限档位）")
    .disabled(at_min || !has_dimensions)
    .on_click(move |_, window, cx| {
        apply_zoom_action(cx, ZoomAction::StepOut, dimensions);
        window.refresh();
    });
    let zoom_in = Button::new(SharedString::from(format!(
        "artifact-image-zoom-in-{relative_path}"
    )))
    .ghost()
    .small()
    .icon(Icon::new(IconName::Plus).size_3())
    .tooltip("放大一档（有限档位）")
    .disabled(at_max || !has_dimensions)
    .on_click(move |_, window, cx| {
        apply_zoom_action(cx, ZoomAction::StepIn, dimensions);
        window.refresh();
    });
    let fit_button = Button::new(SharedString::from(format!(
        "artifact-image-zoom-fit-{relative_path}"
    )))
    .small()
    .label("适应")
    .tooltip("适应窗口大小")
    .when_ghost(zoom != ImageZoom::Fit)
    .on_click(move |_, window, cx| {
        apply_zoom_action(cx, ZoomAction::Fit, dimensions);
        window.refresh();
    });
    let actual_button = Button::new(SharedString::from(format!(
        "artifact-image-zoom-actual-{relative_path}"
    )))
    .small()
    .label("100%")
    .tooltip("原始像素尺寸")
    .disabled(!has_dimensions)
    .when_ghost(zoom != ImageZoom::Scale(1.0))
    .on_click(move |_, window, cx| {
        apply_zoom_action(cx, ZoomAction::Actual, dimensions);
        window.refresh();
    });

    let dims_label = dimensions
        .map(|(width, height)| format!("{width}×{height}"))
        .unwrap_or_else(|| "尺寸未知".to_string());
    let toolbar = h_flex()
        .w_full()
        .items_center()
        .gap(px(6.))
        .child(zoom_out)
        .child(
            div()
                .min_w(px(48.))
                .text_center()
                .text_xs()
                .text_color(palette.muted_text)
                .child(zoom_label),
        )
        .child(zoom_in)
        .child(fit_button)
        .child(actual_button)
        .child(div().flex_1())
        .child(
            div()
                .text_xs()
                .text_color(palette.muted_text)
                .child(dims_label),
        );

    let stage: AnyElement = match (zoom, dimensions) {
        (ImageZoom::Scale(scale), Some((width, height))) => {
            let scaled_width = (width as f32 * scale).max(1.0);
            let scaled_height = (height as f32 * scale).max(1.0);
            let image = Image::from_bytes(kind.gpui_format(), bytes.to_vec());
            let image_element = img(Arc::new(image))
                .w(px(scaled_width))
                .h(px(scaled_height))
                .object_fit(ObjectFit::Fill);
            let framed = if motion_enabled {
                div()
                    .child(image_element)
                    .with_animation(
                        ElementId::Name(SharedString::from(format!(
                            "artifact-image-zoom-{}",
                            snapshot.zoom_generation
                        ))),
                        Animation::new(DURATION_FAST).with_easing(ease_out),
                        |this, delta| this.opacity(0.35 + 0.65 * delta),
                    )
                    .into_any_element()
            } else {
                div().child(image_element).into_any_element()
            };
            div()
                .id(SharedString::from(format!(
                    "artifact-image-stage-{relative_path}"
                )))
                .w_full()
                .h(px(IMAGE_STAGE_HEIGHT))
                .overflow_x_scroll()
                .overflow_y_scroll()
                .track_scroll(&snapshot.image_stage)
                .p(px(IMAGE_STAGE_PADDING))
                .rounded(px(10.))
                .border_1()
                .border_color(palette.muted_text.alpha(0.14))
                .bg(selection.alpha(0.25))
                .child(framed)
                .into_any_element()
        }
        _ => {
            let image = Image::from_bytes(kind.gpui_format(), bytes.to_vec());
            let image_element = img(Arc::new(image))
                .w_full()
                .h(px(IMAGE_STAGE_INNER_HEIGHT))
                .object_fit(ObjectFit::Contain);
            let framed = if motion_enabled {
                div()
                    .w_full()
                    .child(image_element)
                    .with_animation(
                        ElementId::Name(SharedString::from(format!(
                            "artifact-image-zoom-{}",
                            snapshot.zoom_generation
                        ))),
                        Animation::new(DURATION_FAST).with_easing(ease_out),
                        |this, delta| this.opacity(0.35 + 0.65 * delta),
                    )
                    .into_any_element()
            } else {
                div().w_full().child(image_element).into_any_element()
            };
            v_flex()
                .id(SharedString::from(format!(
                    "artifact-image-stage-{relative_path}"
                )))
                .w_full()
                .h(px(IMAGE_STAGE_HEIGHT))
                .items_center()
                .justify_center()
                .track_scroll(&snapshot.image_stage)
                .p(px(IMAGE_STAGE_PADDING))
                .rounded(px(10.))
                .border_1()
                .border_color(palette.muted_text.alpha(0.14))
                .bg(selection.alpha(0.25))
                .child(framed)
                .into_any_element()
        }
    };

    let mut footer = format!(
        "{} 图片 · {}",
        kind.label(),
        format_bytes(bytes.len() as u64)
    );
    if let Some((width, height)) = dimensions {
        footer.push_str(&format!(" · {width}×{height}"));
    }
    if !has_dimensions {
        footer.push_str(" · 无法读取图片尺寸，仅支持适应窗口");
    }
    v_flex()
        .w_full()
        .gap(px(8.))
        .child(toolbar)
        .child(stage)
        .child(div().text_xs().text_color(palette.muted_text).child(footer))
        .into_any_element()
}

trait ZoomButtonStyle {
    fn when_ghost(self, ghost: bool) -> Self;
}

impl ZoomButtonStyle for Button {
    fn when_ghost(self, ghost: bool) -> Self {
        if ghost {
            self.ghost()
        } else {
            self.outline()
        }
    }
}

fn preview_note(icon: IconName, title: &str, body: &str, palette: &ShellPalette) -> AnyElement {
    v_flex()
        .w_full()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .py(px(40.))
        .px(px(16.))
        .rounded(px(10.))
        .border_1()
        .border_color(palette.muted_text.alpha(0.14))
        .child(Icon::new(icon).size_6().text_color(palette.muted_text))
        .child(div().text_sm().font_semibold().child(title.to_string()))
        .child(
            div()
                .text_sm()
                .text_color(palette.muted_text)
                .text_center()
                .max_w(px(420.))
                .child(body.to_string()),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{
        clamp_zoom, classify_preview, extract_markdown_headings, fit_scale_for, image_dimensions,
        is_safe_relative_path, load_preview, next_zoom, parse_csv_table, parse_delimited_rows,
        sanitize_html_source, split_markdown_sections, step_zoom, zoom_percent, ImagePreviewKind,
        ImageZoom, PreviewClassification, PreviewContent, TextPreviewKind, ZoomAction, MAX_ZOOM,
        MIN_ZOOM, PREVIEW_IMAGE_MAX_BYTES, PREVIEW_TABLE_MAX_COLUMNS, PREVIEW_TEXT_MAX_BYTES,
    };

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn classification_covers_text_markdown_code_and_images() {
        assert_eq!(
            classify_preview("README.md", 100),
            PreviewClassification::Text(TextPreviewKind::Markdown)
        );
        assert_eq!(
            classify_preview("src/main.rs", 100),
            PreviewClassification::Text(TextPreviewKind::Code)
        );
        assert_eq!(
            classify_preview("notes.txt", 100),
            PreviewClassification::Text(TextPreviewKind::Plain)
        );
        assert_eq!(
            classify_preview("data.csv", 100),
            PreviewClassification::Text(TextPreviewKind::Csv)
        );
        assert_eq!(
            classify_preview("data.TSV", 100),
            PreviewClassification::Text(TextPreviewKind::Tsv)
        );
        assert_eq!(
            classify_preview("index.html", 100),
            PreviewClassification::Text(TextPreviewKind::Html)
        );
        assert_eq!(
            classify_preview("page.HTM", 100),
            PreviewClassification::Text(TextPreviewKind::Html)
        );
        assert_eq!(
            classify_preview("assets/logo.png", 100),
            PreviewClassification::Image(ImagePreviewKind::Png)
        );
        assert_eq!(
            classify_preview("photo.JPG", 100),
            PreviewClassification::Image(ImagePreviewKind::Jpeg)
        );
        assert_eq!(
            classify_preview("anim.gif", 100),
            PreviewClassification::Image(ImagePreviewKind::Gif)
        );
        assert_eq!(
            classify_preview("pic.webp", 100),
            PreviewClassification::Image(ImagePreviewKind::Webp)
        );
        assert_eq!(
            classify_preview("archive.zip", 100),
            PreviewClassification::Unknown
        );
        assert_eq!(
            classify_preview("Makefile", 100),
            PreviewClassification::Text(TextPreviewKind::Plain)
        );
    }

    #[test]
    fn classification_reports_size_caps_per_kind() {
        assert_eq!(
            classify_preview("notes.txt", PREVIEW_TEXT_MAX_BYTES),
            PreviewClassification::Text(TextPreviewKind::Plain)
        );
        assert_eq!(
            classify_preview("notes.txt", PREVIEW_TEXT_MAX_BYTES + 1),
            PreviewClassification::Text(TextPreviewKind::Plain),
            "文本超过上限时仍按文本读取前缀并标注截断"
        );
        assert_eq!(
            classify_preview("logo.png", PREVIEW_IMAGE_MAX_BYTES),
            PreviewClassification::Image(ImagePreviewKind::Png)
        );
        assert_eq!(
            classify_preview("logo.png", PREVIEW_IMAGE_MAX_BYTES + 1),
            PreviewClassification::TooLarge {
                kind: ImagePreviewKind::Png,
                limit_bytes: PREVIEW_IMAGE_MAX_BYTES,
            }
        );
        assert_eq!(
            classify_preview("unknown.bin", PREVIEW_TEXT_MAX_BYTES + 1),
            PreviewClassification::Unknown,
            "未知扩展名先嗅探内容再决定"
        );
    }

    #[test]
    fn relative_paths_must_stay_inside_the_workspace() {
        assert!(is_safe_relative_path("src/main.rs"));
        assert!(is_safe_relative_path("README.md"));
        assert!(!is_safe_relative_path(""));
        assert!(!is_safe_relative_path("   "));
        assert!(!is_safe_relative_path("/etc/passwd"));
        assert!(!is_safe_relative_path("../secret.txt"));
        assert!(!is_safe_relative_path("src/../../secret.txt"));
        assert!(!is_safe_relative_path("./main.rs"));
    }

    #[test]
    fn text_preview_reads_real_content() -> TestResult {
        let dir = tempfile::TempDir::new()?;
        std::fs::write(dir.path().join("notes.md"), "# 标题\n\n正文")?;
        let preview = load_preview(dir.path(), "notes.md");
        match preview {
            PreviewContent::Text {
                kind,
                text,
                truncated,
                total_bytes,
            } => {
                assert_eq!(kind, TextPreviewKind::Markdown);
                assert_eq!(text, "# 标题\n\n正文");
                assert!(!truncated);
                assert_eq!(total_bytes, "# 标题\n\n正文".len() as u64);
            }
            other => return Err(format!("应识别为 Markdown 文本，实际：{other:?}").into()),
        }
        Ok(())
    }

    #[test]
    fn text_preview_truncates_at_cap_on_char_boundary() -> TestResult {
        let dir = tempfile::TempDir::new()?;
        // 每个汉字 3 字节；上限 256 KiB 不是 3 的倍数，截断点会落在字符中间。
        let content = "汉".repeat((PREVIEW_TEXT_MAX_BYTES as usize / 3) + 10);
        std::fs::write(dir.path().join("big.txt"), &content)?;
        match load_preview(dir.path(), "big.txt") {
            PreviewContent::Text {
                text,
                truncated,
                total_bytes,
                ..
            } => {
                assert!(truncated);
                assert!(text.len() <= PREVIEW_TEXT_MAX_BYTES as usize);
                assert!(text.chars().all(|ch| ch == '汉'));
                assert!(!text.is_empty());
                assert_eq!(total_bytes, content.len() as u64);
            }
            other => return Err(format!("应截断为文本预览，实际：{other:?}").into()),
        }
        Ok(())
    }

    #[test]
    fn binary_and_unknown_files_are_reported_honestly() -> TestResult {
        let dir = tempfile::TempDir::new()?;
        std::fs::write(dir.path().join("data.bin"), [0u8, 1, 2, 3, 255])?;
        match load_preview(dir.path(), "data.bin") {
            PreviewContent::Binary { size_bytes } => assert_eq!(size_bytes, 5),
            other => return Err(format!("应识别为二进制，实际：{other:?}").into()),
        }

        // 扩展名未知但内容是合法 UTF-8：按纯文本预览。
        std::fs::write(dir.path().join("notes.custom"), "hello 世界")?;
        match load_preview(dir.path(), "notes.custom") {
            PreviewContent::Text { kind, text, .. } => {
                assert_eq!(kind, TextPreviewKind::Plain);
                assert_eq!(text, "hello 世界");
            }
            other => return Err(format!("未知扩展名的文本应按纯文本预览，实际：{other:?}").into()),
        }

        // 扩展名未知且超过文本上限：嗅探为文本后只读取前缀并标注截断。
        let big = "a".repeat(PREVIEW_TEXT_MAX_BYTES as usize + 8);
        std::fs::write(dir.path().join("big.custom"), &big)?;
        match load_preview(dir.path(), "big.custom") {
            PreviewContent::Text {
                kind,
                text,
                truncated,
                total_bytes,
            } => {
                assert_eq!(kind, TextPreviewKind::Plain);
                assert!(truncated);
                assert_eq!(text.len(), PREVIEW_TEXT_MAX_BYTES as usize);
                assert_eq!(total_bytes, big.len() as u64);
            }
            other => return Err(format!("未知扩展名的超大文本应截断预览，实际：{other:?}").into()),
        }
        Ok(())
    }

    #[test]
    fn images_require_matching_signature() -> TestResult {
        let dir = tempfile::TempDir::new()?;
        let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0];
        std::fs::write(dir.path().join("logo.png"), png)?;
        match load_preview(dir.path(), "logo.png") {
            PreviewContent::Image { kind, bytes } => {
                assert_eq!(kind, ImagePreviewKind::Png);
                assert_eq!(bytes, png);
            }
            other => return Err(format!("应识别为 PNG 图片，实际：{other:?}").into()),
        }

        std::fs::write(dir.path().join("fake.png"), b"not a png")?;
        match load_preview(dir.path(), "fake.png") {
            PreviewContent::Error(reason) => assert!(reason.contains("PNG")),
            other => return Err(format!("签名不符应报错，实际：{other:?}").into()),
        }
        Ok(())
    }

    #[test]
    fn oversized_images_are_not_read() -> TestResult {
        let dir = tempfile::TempDir::new()?;
        // 稀疏文件：只改元数据大小，不实际写入 8 MiB。
        let file = std::fs::File::create(dir.path().join("huge.png"))?;
        file.set_len(PREVIEW_IMAGE_MAX_BYTES + 1)?;
        match load_preview(dir.path(), "huge.png") {
            PreviewContent::TooLarge {
                kind,
                size_bytes,
                limit_bytes,
            } => {
                assert_eq!(kind, ImagePreviewKind::Png);
                assert_eq!(size_bytes, PREVIEW_IMAGE_MAX_BYTES + 1);
                assert_eq!(limit_bytes, PREVIEW_IMAGE_MAX_BYTES);
            }
            other => return Err(format!("超大图片应报超大，实际：{other:?}").into()),
        }
        Ok(())
    }

    #[test]
    fn missing_and_unsafe_paths_return_errors() -> TestResult {
        let dir = tempfile::TempDir::new()?;
        assert!(matches!(
            load_preview(dir.path(), "missing.txt"),
            PreviewContent::Error(_)
        ));
        assert!(matches!(
            load_preview(dir.path(), "../outside.txt"),
            PreviewContent::Error(_)
        ));
        Ok(())
    }

    #[test]
    fn csv_parsing_handles_quotes_ragged_rows_and_empty_input() {
        let table = parse_csv_table("name,note\n\"Ada\",\"said \"\"hi\"\", ok\"\nBob", ',', 100);
        assert_eq!(table.headers, vec!["name", "note"]);
        assert_eq!(
            table.rows,
            vec![
                vec!["Ada".to_string(), "said \"hi\", ok".to_string()],
                vec!["Bob".to_string(), String::new()],
            ]
        );
        assert_eq!(table.total_rows, 2);
        assert_eq!(table.total_columns, 2);
        assert!(table.ragged);
        assert!(!table.truncated);

        // 引号内的换行保留为单元格内容，CRLF 归一化。
        let multiline = parse_delimited_rows("a,b\r\n\"line1\r\nline2\",x\r\n", ',');
        assert_eq!(
            multiline,
            vec![
                vec!["a".to_string(), "b".to_string()],
                vec!["line1\nline2".to_string(), "x".to_string()],
            ]
        );

        // 比表头更宽的行决定总列数，表头与短行都补齐空单元格。
        let wide = parse_csv_table("a,b\n1,2,3\n4", ',', 100);
        assert_eq!(wide.headers, vec!["a", "b", ""]);
        assert_eq!(
            wide.rows,
            vec![
                vec!["1".to_string(), "2".to_string(), "3".to_string()],
                vec!["4".to_string(), String::new(), String::new()],
            ]
        );
        assert_eq!(wide.total_columns, 3);
        assert!(wide.ragged);

        // 空文本与仅表头都没有假数据。
        let empty = parse_csv_table("", ',', 100);
        assert_eq!(empty, Default::default());
        let header_only = parse_csv_table("a,b\n", ',', 100);
        assert_eq!(header_only.headers, vec!["a", "b"]);
        assert!(header_only.rows.is_empty());
        assert_eq!(header_only.total_rows, 0);
        assert!(!header_only.truncated);

        // TSV 用制表符分隔；末尾换行不会多出空行。
        let tsv = parse_csv_table("k\tv\n1\t2\n3\t4\n", '\t', 100);
        assert_eq!(tsv.headers, vec!["k", "v"]);
        assert_eq!(tsv.total_rows, 2);
        assert_eq!(tsv.rows[1], vec!["3".to_string(), "4".to_string()]);
    }

    #[test]
    fn csv_table_caps_rows_and_reports_truncation() {
        let source = "id,value\n1,a\n2,b\n3,c\n4,d\n";
        let table = parse_csv_table(source, ',', 2);
        assert_eq!(table.total_rows, 4);
        assert_eq!(table.rows.len(), 2);
        assert!(table.truncated);
        assert_eq!(table.rows[1], vec!["2".to_string(), "b".to_string()]);

        let all = parse_csv_table(source, ',', 100);
        assert_eq!(all.rows.len(), 4);
        assert!(!all.truncated);
    }

    #[test]
    fn csv_table_caps_columns_before_padding() {
        // 超宽表头（10 万列）+ 50 行短数据：必须在补齐前先按列截断，
        // 否则旧实现会把 50 行都撑到 10 万列（约 500 万个 String 槽位）。
        let source_columns = 100_000usize;
        let header = (0..source_columns)
            .map(|index| format!("c{index}"))
            .collect::<Vec<_>>()
            .join(",");
        let mut source = header;
        for row in 0..50 {
            source.push_str(&format!("\nv{row}"));
        }
        let table = parse_csv_table(&source, ',', 1000);
        assert_eq!(table.total_columns, PREVIEW_TABLE_MAX_COLUMNS);
        assert_eq!(table.source_columns, source_columns);
        assert!(table.columns_truncated);
        assert_eq!(table.total_rows, 50);
        assert_eq!(table.headers.len(), PREVIEW_TABLE_MAX_COLUMNS);
        assert_eq!(table.headers[0], "c0");
        assert_eq!(
            table.headers[PREVIEW_TABLE_MAX_COLUMNS - 1],
            format!("c{}", PREVIEW_TABLE_MAX_COLUMNS - 1)
        );
        assert_eq!(table.rows.len(), 50);
        assert!(table
            .rows
            .iter()
            .all(|row| row.len() == PREVIEW_TABLE_MAX_COLUMNS));
        assert_eq!(table.rows[0][0], "v0");
        assert_eq!(table.rows[0][PREVIEW_TABLE_MAX_COLUMNS - 1], "");
        // 被省略的列不进入表头或数据行，且不再按源列数补齐。
        assert!(table.headers.iter().all(|cell| cell != "c40"));

        // 列数未超过上限时不标记列截断。
        let narrow = parse_csv_table("a,b\n1,2\n", ',', 10);
        assert_eq!(narrow.total_columns, 2);
        assert_eq!(narrow.source_columns, 2);
        assert!(!narrow.columns_truncated);
    }

    #[test]
    fn markdown_headings_skip_fences_and_clean_inline_markup() {
        let source = "\
# 标题
简介
```
# 代码里的井号不是标题
```
## 第二节
### **加粗** `code` [链接](https://example.com)
";
        let headings = extract_markdown_headings(source);
        assert_eq!(headings.len(), 3);
        assert_eq!(headings[0].level, 1);
        assert_eq!(headings[0].text, "标题");
        assert_eq!(headings[0].line, 0);
        assert_eq!(headings[0].section_index, 0);
        assert_eq!(headings[1].level, 2);
        assert_eq!(headings[1].text, "第二节");
        assert_eq!(headings[1].line, 5);
        assert_eq!(headings[1].section_index, 1);
        assert_eq!(headings[2].level, 3);
        assert_eq!(headings[2].text, "加粗 code 链接");
        assert_eq!(headings[2].section_index, 2);

        let sections = split_markdown_sections(source, &headings);
        assert_eq!(sections.len(), 3);
        assert_eq!((sections[0].start_line, sections[0].end_line), (0, 5));
        assert_eq!((sections[1].start_line, sections[1].end_line), (5, 6));
        assert_eq!((sections[2].start_line, sections[2].end_line), (6, 7));

        assert!(extract_markdown_headings("没有标题\n只有正文").is_empty());
        assert!(extract_markdown_headings("###\n# \n").is_empty());

        // CommonMark 结尾 # 规则：只有空白前的 # 序列才算闭合标记，
        // 所以 `# C#` 的 # 是文字本身，和文档渲染结果一致。
        let closing = extract_markdown_headings("# C#\n## C ##\n### 标题#\n# C# #");
        assert_eq!(closing.len(), 4);
        assert_eq!(closing[0].text, "C#");
        assert_eq!(closing[1].text, "C");
        assert_eq!(closing[2].text, "标题#");
        assert_eq!(closing[3].text, "C#");

        // 只识别 ATX 标题：Setext 下划线标题不进入大纲（渲染器也不把它当标题）。
        assert!(extract_markdown_headings("Setext 标题\n====\n正文").is_empty());
        assert_eq!(extract_markdown_headings("# 只有一个问题#\n").len(), 1);
        assert_eq!(
            extract_markdown_headings("# 只有一个问题#\n")[0].text,
            "只有一个问题#"
        );
    }

    #[test]
    fn markdown_sections_include_intro_only_when_non_empty() {
        let with_intro = "前言\n\n# A\n正文\n## B\n";
        let headings = extract_markdown_headings(with_intro);
        assert_eq!(headings.len(), 2);
        assert_eq!(headings[0].section_index, 1);
        assert_eq!(headings[1].section_index, 2);
        let sections = split_markdown_sections(with_intro, &headings);
        assert_eq!(sections.len(), 3);
        assert_eq!((sections[0].start_line, sections[0].end_line), (0, 2));
        assert_eq!((sections[1].start_line, sections[1].end_line), (2, 4));
        assert_eq!((sections[2].start_line, sections[2].end_line), (4, 5));

        // 首个标题前只有空行：不生成空的前言分段，标题分段索引从 0 开始。
        let blank_intro = "\n\n# A\n正文";
        let headings = extract_markdown_headings(blank_intro);
        assert_eq!(headings.len(), 1);
        assert_eq!(headings[0].section_index, 0);
        let sections = split_markdown_sections(blank_intro, &headings);
        assert_eq!(sections.len(), 1);
        assert_eq!((sections[0].start_line, sections[0].end_line), (2, 4));

        // 无标题时整篇作为一个分段；空文档没有分段。
        let plain = split_markdown_sections("只有正文", &[]);
        assert_eq!(plain.len(), 1);
        assert_eq!((plain[0].start_line, plain[0].end_line), (0, 1));
        assert!(split_markdown_sections("", &[]).is_empty());
    }

    #[test]
    fn zoom_levels_are_finite_and_clamped() {
        assert_eq!(clamp_zoom(f32::NAN), 1.0);
        assert_eq!(clamp_zoom(f32::INFINITY), 1.0);
        assert_eq!(clamp_zoom(0.01), MIN_ZOOM);
        assert_eq!(clamp_zoom(99.0), MAX_ZOOM);
        assert_eq!(clamp_zoom(1.25), 1.25);

        assert_eq!(step_zoom(1.0, 1), 1.25);
        assert_eq!(step_zoom(1.0, -1), 0.75);
        assert_eq!(step_zoom(1.1, 1), 1.25);
        assert_eq!(step_zoom(1.1, -1), 1.0);
        assert_eq!(step_zoom(MAX_ZOOM, 1), MAX_ZOOM);
        assert_eq!(step_zoom(MIN_ZOOM, -1), MIN_ZOOM);
        assert_eq!(step_zoom(2.0, 0), 2.0);
        assert_eq!(zoom_percent(1.25), 125);
        assert_eq!(zoom_percent(0.01), 25);

        assert_eq!(
            next_zoom(ImageZoom::Fit, ZoomAction::StepIn, 1.0),
            ImageZoom::Scale(1.25)
        );
        assert_eq!(
            next_zoom(ImageZoom::Fit, ZoomAction::StepOut, 1.0),
            ImageZoom::Scale(0.75)
        );
        assert_eq!(
            next_zoom(ImageZoom::Scale(1.25), ZoomAction::Actual, 1.0),
            ImageZoom::Scale(1.0)
        );
        assert_eq!(
            next_zoom(ImageZoom::Scale(4.0), ZoomAction::StepIn, 1.0),
            ImageZoom::Scale(MAX_ZOOM)
        );
        assert_eq!(
            next_zoom(ImageZoom::Scale(0.75), ZoomAction::Fit, 1.0),
            ImageZoom::Fit
        );
    }

    #[test]
    fn fit_baseline_steps_from_displayed_fit_scale() {
        // 常见 1920×1080 照片放进 900×420 舞台：Fit 实际显示约 36.5%（< 0.75）。
        let large_fit = fit_scale_for(1920, 1080, 900.0, 420.0);
        assert!(large_fit > 0.35 && large_fit < 0.38, "fit={large_fit}");
        assert!(large_fit < 0.75);
        // 从 Fit 点「−」必须缩小到下一档 25%，而不是跳到 75%；
        // 点「+」到下一档 50%，而不是跳到 125%。
        assert_eq!(
            next_zoom(ImageZoom::Fit, ZoomAction::StepOut, large_fit),
            ImageZoom::Scale(0.25)
        );
        assert_eq!(
            next_zoom(ImageZoom::Fit, ZoomAction::StepIn, large_fit),
            ImageZoom::Scale(0.5)
        );

        // 小图 100×100 在大舞台里 Fit 会放大到约 3.94（> 1.25）。
        let small_fit = fit_scale_for(100, 100, 900.0, 420.0);
        assert!(small_fit > 1.25, "fit={small_fit}");
        assert!(small_fit < 4.0);
        assert_eq!(
            next_zoom(ImageZoom::Fit, ZoomAction::StepIn, small_fit),
            ImageZoom::Scale(4.0)
        );
        assert_eq!(
            next_zoom(ImageZoom::Fit, ZoomAction::StepOut, small_fit),
            ImageZoom::Scale(3.0)
        );

        // 固定 420px 高舞台几何：恰好适配的图片 Fit = 1.0。
        let exact_fit = fit_scale_for(874, 394, 900.0, 420.0);
        assert!((exact_fit - 1.0).abs() < 0.001, "fit={exact_fit}");
        assert_eq!(
            next_zoom(ImageZoom::Fit, ZoomAction::StepIn, exact_fit),
            ImageZoom::Scale(1.25)
        );
        assert_eq!(
            next_zoom(ImageZoom::Fit, ZoomAction::StepOut, exact_fit),
            ImageZoom::Scale(0.75)
        );

        // Fit 已超过最大档位（极小图）：放大保持 Fit，缩小落到 400%。
        let tiny_fit = fit_scale_for(40, 40, 900.0, 420.0);
        assert!(tiny_fit > MAX_ZOOM);
        assert_eq!(
            next_zoom(ImageZoom::Fit, ZoomAction::StepIn, tiny_fit),
            ImageZoom::Fit
        );
        assert_eq!(
            next_zoom(ImageZoom::Fit, ZoomAction::StepOut, tiny_fit),
            ImageZoom::Scale(MAX_ZOOM)
        );

        // Fit 已小于最小档位（细长超大图）：缩小保持 Fit，放大落到 25%。
        let huge_fit = fit_scale_for(1000, 4000, 900.0, 420.0);
        assert!(huge_fit < MIN_ZOOM);
        assert_eq!(
            next_zoom(ImageZoom::Fit, ZoomAction::StepOut, huge_fit),
            ImageZoom::Fit
        );
        assert_eq!(
            next_zoom(ImageZoom::Fit, ZoomAction::StepIn, huge_fit),
            ImageZoom::Scale(MIN_ZOOM)
        );
    }

    #[test]
    fn html_source_is_sanitized_for_inert_display() -> TestResult {
        let source = "a\r\nb\r\n\u{0}script\t\u{7}end\r";
        assert_eq!(sanitize_html_source(source), "a\nb\nscript\tend\n");

        let dir = tempfile::TempDir::new()?;
        std::fs::write(dir.path().join("page.html"), "<script>alert(1)</script>")?;
        match load_preview(dir.path(), "page.html") {
            PreviewContent::Text { kind, text, .. } => {
                assert_eq!(kind, TextPreviewKind::Html);
                assert_eq!(text, "<script>alert(1)</script>");
            }
            other => return Err(format!("HTML 应识别为源码预览，实际：{other:?}").into()),
        }
        Ok(())
    }

    #[test]
    fn image_dimensions_are_read_from_real_headers() {
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png.extend_from_slice(&[0, 0, 0, 13, b'I', b'H', b'D', b'R']);
        png.extend_from_slice(&640u32.to_be_bytes());
        png.extend_from_slice(&480u32.to_be_bytes());
        assert_eq!(
            image_dimensions(ImagePreviewKind::Png, &png),
            Some((640, 480))
        );

        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&320u16.to_le_bytes());
        gif.extend_from_slice(&200u16.to_le_bytes());
        assert_eq!(
            image_dimensions(ImagePreviewKind::Gif, &gif),
            Some((320, 200))
        );

        // SOI + APP0 (长度 16) + SOF0（高 1080、宽 1920）
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        jpeg.extend_from_slice(&[0u8; 14]);
        jpeg.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08]);
        jpeg.extend_from_slice(&1080u16.to_be_bytes());
        jpeg.extend_from_slice(&1920u16.to_be_bytes());
        jpeg.extend_from_slice(&[0u8; 10]);
        assert_eq!(
            image_dimensions(ImagePreviewKind::Jpeg, &jpeg),
            Some((1920, 1080))
        );

        assert_eq!(image_dimensions(ImagePreviewKind::Png, b"not png"), None);
    }

    fn webp_chunk(fourcc: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut body = body.to_vec();
        if body.len() < 10 {
            body.resize(10, 0);
        }
        let mut bytes = Vec::with_capacity(20 + body.len());
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&((body.len() + 4) as u32).to_le_bytes());
        bytes.extend_from_slice(b"WEBP");
        bytes.extend_from_slice(fourcc);
        bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&body);
        bytes
    }

    #[test]
    fn webp_dimensions_and_malformed_headers_are_handled() {
        // VP8 有损：帧标记 3 字节 + 起始码 9D 01 2A + 14 位宽高。
        let vp8_body = [
            0, 0, 0, 0x9D, 0x01, 0x2A, 0x80, 0x02, 0x68, 0x01, 0, 0, 0, 0,
        ];
        assert_eq!(
            image_dimensions(ImagePreviewKind::Webp, &webp_chunk(b"VP8 ", &vp8_body)),
            Some((640, 360))
        );

        // VP8L 无损：签名 0x2F + 14 位 (宽-1) + 14 位 (高-1)。
        let bits = 319u32 | (239u32 << 14);
        let mut vp8l_body = vec![0x2F];
        vp8l_body.extend_from_slice(&bits.to_le_bytes());
        vp8l_body.extend_from_slice(&[0, 0, 0, 0, 0]);
        assert_eq!(
            image_dimensions(ImagePreviewKind::Webp, &webp_chunk(b"VP8L", &vp8l_body)),
            Some((320, 240))
        );

        // VP8X 扩展：24 位 (宽-1) + 24 位 (高-1)。
        let vp8x_body = [0u8, 0, 0, 0, 0x7F, 0x07, 0x00, 0x37, 0x04, 0x00];
        assert_eq!(
            image_dimensions(ImagePreviewKind::Webp, &webp_chunk(b"VP8X", &vp8x_body)),
            Some((1920, 1080))
        );

        // 破损 / 截断的 WebP 头。
        assert_eq!(
            image_dimensions(ImagePreviewKind::Webp, b"RIFF\x00\x00\x00\x00WEBP"),
            None
        );
        let mut bad_vp8 = vp8_body;
        bad_vp8[3] = 0;
        assert_eq!(
            image_dimensions(ImagePreviewKind::Webp, &webp_chunk(b"VP8 ", &bad_vp8)),
            None
        );
        let mut bad_vp8l = vp8l_body;
        bad_vp8l[0] = 0x2E;
        assert_eq!(
            image_dimensions(ImagePreviewKind::Webp, &webp_chunk(b"VP8L", &bad_vp8l)),
            None
        );
        assert_eq!(
            image_dimensions(ImagePreviewKind::Webp, &webp_chunk(b"ABCD", &vp8x_body)),
            None
        );
        let mut short_webp = webp_chunk(b"VP8X", &vp8x_body);
        short_webp.truncate(25);
        assert_eq!(image_dimensions(ImagePreviewKind::Webp, &short_webp), None);

        // PNG / GIF / JPEG 的截断、零尺寸与非法段长度都不能 panic。
        assert_eq!(
            image_dimensions(ImagePreviewKind::Png, &[0x89, b'P', b'N', b'G']),
            None
        );
        let mut zero_png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        zero_png.extend_from_slice(&[0u8; 16]);
        assert_eq!(image_dimensions(ImagePreviewKind::Png, &zero_png), None);
        assert_eq!(image_dimensions(ImagePreviewKind::Gif, b"GIF89a"), None);
        assert_eq!(
            image_dimensions(ImagePreviewKind::Gif, b"GIF89a\0\0\0\0"),
            None
        );
        assert_eq!(
            image_dimensions(ImagePreviewKind::Jpeg, &[0xFF, 0xD8, 0xFF]),
            None
        );
        assert_eq!(
            image_dimensions(
                ImagePreviewKind::Jpeg,
                &[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x01]
            ),
            None
        );
        assert_eq!(
            image_dimensions(
                ImagePreviewKind::Jpeg,
                &[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x00]
            ),
            None
        );
        assert_eq!(
            image_dimensions(
                ImagePreviewKind::Jpeg,
                &[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, 0xFF, 0xD9]
            ),
            None
        );
    }
}
