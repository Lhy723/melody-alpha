//! 产物页的文件预览：按扩展名与大小分类，文本 / Markdown / 代码按上限读取，
//! 图片校验签名后交给 GPUI 解码，二进制与超大文件给出诚实说明。
//!
//! 分类与读取都是纯函数（只依赖路径、大小与文件字节），渲染路径不读磁盘：
//! 点击文件时由壳层调用 [`load_preview`] 生成快照，页面只负责展示。

use std::io::Read;
use std::path::{Component, Path};
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{v_flex, ActiveTheme as _, Icon, StyledExt as _};
use gpui_kit::*;

use crate::plugins::renderer::{palette_from_app, render_markdown_readonly};
use crate::theme_bridge::ShellPalette;

use super::pages::format_bytes;

/// 文本 / Markdown / 代码预览的读取上限（字节）。
pub const PREVIEW_TEXT_MAX_BYTES: u64 = 256 * 1024;
/// 图片预览的读取上限（字节）。
pub const PREVIEW_IMAGE_MAX_BYTES: u64 = 8 * 1024 * 1024;
/// 未知扩展名嗅探二进制时读取的前缀长度。
const SNIFF_BYTES: usize = 8 * 1024;

/// 文本预览的排版类别。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextPreviewKind {
    /// 纯文本 / 日志 / CSV。
    Plain,
    /// Markdown 文档。
    Markdown,
    /// 代码 / 配置 / 结构化文本。
    Code,
}

impl TextPreviewKind {
    /// 中文类别名。
    pub fn label(self) -> &'static str {
        match self {
            Self::Plain => "文本",
            Self::Markdown => "Markdown",
            Self::Code => "代码",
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
    /// 文本 / Markdown / 代码（超过上限时读取前缀并标注截断）。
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
    /// 文本 / Markdown / 代码（可能因超过上限而截断）。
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
/// 文本 / Markdown / 代码最多读取 [`PREVIEW_TEXT_MAX_BYTES`]，图片最多读取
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
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "json" | "jsonc" | "toml" | "yaml"
        | "yml" | "html" | "htm" | "css" | "scss" | "less" | "sh" | "bash" | "zsh" | "fish"
        | "py" | "rb" | "go" | "java" | "kt" | "kts" | "c" | "h" | "cc" | "cpp" | "cxx" | "hpp"
        | "hh" | "cs" | "swift" | "m" | "mm" | "php" | "lua" | "sql" | "xml" | "svg" | "gradle"
        | "cmake" | "ini" | "cfg" | "conf" | "lock" | "env" => Some(TextPreviewKind::Code),
        "txt" | "text" | "log" | "csv" | "tsv" | "rst" | "adoc" | "org" | "tex" => {
            Some(TextPreviewKind::Plain)
        }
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

/// 预览正文：文本 / Markdown / 代码 / 图片，或二进制、超大、错误的诚实说明。
pub fn render_preview(
    preview: &ArtifactPreview,
    palette: &ShellPalette,
    selection: Hsla,
    cx: &mut App,
) -> AnyElement {
    match &preview.content {
        PreviewContent::Text {
            kind,
            text,
            truncated,
            total_bytes,
        } => render_text_preview(
            *kind,
            text,
            *truncated,
            *total_bytes,
            palette,
            selection,
            cx,
        ),
        PreviewContent::Image { kind, bytes } => {
            let image = Image::from_bytes(kind.gpui_format(), bytes.clone());
            v_flex()
                .w_full()
                .gap(px(8.))
                .child(
                    v_flex()
                        .w_full()
                        .items_center()
                        .justify_center()
                        .p(px(12.))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(palette.muted_text.alpha(0.14))
                        .bg(selection.alpha(0.25))
                        .child(
                            img(Arc::new(image))
                                .w_full()
                                .h(px(420.))
                                .object_fit(ObjectFit::Contain),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.muted_text)
                        .child(format!(
                            "{} 图片 · {}",
                            kind.label(),
                            format_bytes(bytes.len() as u64)
                        )),
                )
                .into_any_element()
        }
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

fn render_text_preview(
    kind: TextPreviewKind,
    text: &str,
    truncated: bool,
    total_bytes: u64,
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
        TextPreviewKind::Markdown => div()
            .w_full()
            .child(render_markdown_readonly(text, &palette_from_app(cx)))
            .into_any_element(),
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
        classify_preview, is_safe_relative_path, load_preview, ImagePreviewKind,
        PreviewClassification, PreviewContent, TextPreviewKind, PREVIEW_IMAGE_MAX_BYTES,
        PREVIEW_TEXT_MAX_BYTES,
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
}
