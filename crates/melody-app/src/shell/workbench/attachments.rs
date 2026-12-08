//! Composer 拖拽附件：把落进来的路径分成「图片」与「普通文件」。
//!
//! 图片走 ACP 的 `PromptPart::Image`（base64 内联，单张上限 4 MiB），普通
//! 文件走 `PromptPart::ResourceLink`。分类只认扩展名与文件大小，读文件失败
//! 时把原因回给用户，而不是静默吞掉。base64 编码放在这里而不是引第三方
//! crate：输入是本地文件字节，编码表十行就够。

use std::path::{Path, PathBuf};

use melody_engine::PromptPart;

use super::view::AttachedFile;

/// 单张图片进入对话的体积上限。
pub(super) const MAX_IMAGE_BYTES: u64 = 4 * 1024 * 1024;

/// 识别出的图片 MIME。
fn image_mime(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    }
}

/// 普通文件按扩展名给一个 MIME；认不出就不声明。
fn file_mime(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "pdf" => "application/pdf",
        "json" => "application/json",
        "md" | "markdown" => "text/markdown",
        "html" => "text/html",
        "css" => "text/css",
        "js" => "text/javascript",
        "ts" => "text/typescript",
        "rs" => "text/x-rust",
        "py" => "text/x-python",
        "toml" => "text/toml",
        "yaml" | "yml" => "text/yaml",
        "txt" => "text/plain",
        _ => return None,
    };
    Some(mime.to_string())
}

/// 拖入后待发送的图片。
#[derive(Clone)]
pub(super) struct AttachedImage {
    /// 展示名（文件名）。
    pub name: String,
    /// 图片 MIME。
    pub mime: String,
    /// 原始字节；发送时才做 base64，避免拖入即编码。
    pub data: Vec<u8>,
}

/// 一次拖放被拆成的三类结果。
#[derive(Default)]
pub(super) struct DroppedFiles {
    /// 普通文件 → `ResourceLink`。
    pub files: Vec<AttachedFile>,
    /// 图片 → `Image`。
    pub images: Vec<AttachedImage>,
    /// 被拒绝的条目与原因（展示给用户）。
    pub rejected: Vec<String>,
}

/// 把规范化后的绝对路径分类成附件。
///
/// `root` 是当前工作区根：文件在工作区内时 `relative` 用相对路径，否则退回
/// 文件名，避免把整条家目录路径塞进消息芯片。
pub(super) fn classify(root: Option<&Path>, paths: Vec<PathBuf>) -> DroppedFiles {
    let mut out = DroppedFiles::default();
    for path in paths {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        if path.is_dir() {
            out.rejected.push(format!("{name}：暂不支持拖入目录"));
            continue;
        }
        let Ok(metadata) = std::fs::metadata(&path) else {
            out.rejected.push(format!("{name}：无法读取文件"));
            continue;
        };
        if let Some(mime) = image_mime(&path) {
            if metadata.len() > MAX_IMAGE_BYTES {
                out.rejected.push(format!(
                    "{name}：图片超过 {} MiB",
                    MAX_IMAGE_BYTES / 1024 / 1024
                ));
                continue;
            }
            match std::fs::read(&path) {
                Ok(data) => out.images.push(AttachedImage {
                    name,
                    mime: mime.to_string(),
                    data,
                }),
                Err(error) => out.rejected.push(format!("{name}：{error}")),
            }
            continue;
        }
        let relative = root
            .and_then(|root| path.strip_prefix(root).ok())
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or(name);
        out.files.push(AttachedFile {
            relative,
            uri: file_uri(&path),
            mime: file_mime(&path),
        });
    }
    out
}

/// 本地绝对路径的 `file://` URI（对空格、非 ASCII 字节做百分号编码）。
fn file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut uri = String::with_capacity(raw.len() + 8);
    uri.push_str("file://");
    for byte in raw.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' => {
                uri.push(*byte as char);
            }
            _ => uri.push_str(&format!("%{byte:02X}")),
        }
    }
    uri
}

/// 标准 base64（带 `=` 填充）。
pub(super) fn base64(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let first = chunk[0] as u32;
        let second = chunk.get(1).copied().unwrap_or(0) as u32;
        let third = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (first << 16) | (second << 8) | third;
        out.push(TABLE[(triple >> 18) as usize & 0x3f] as char);
        out.push(TABLE[(triple >> 12) as usize & 0x3f] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(triple >> 6) as usize & 0x3f] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[triple as usize & 0x3f] as char
        } else {
            '='
        });
    }
    out
}

/// 把芯片状态转成发送用的 `PromptPart`。文件在前、图片在后。
pub(super) fn prompt_parts(files: &[AttachedFile], images: &[AttachedImage]) -> Vec<PromptPart> {
    let mut parts = Vec::with_capacity(files.len() + images.len());
    for file in files {
        parts.push(PromptPart::ResourceLink {
            uri: file.uri.clone(),
            name: Some(file.relative.clone()),
            mime_type: file.mime.clone(),
        });
    }
    for image in images {
        parts.push(PromptPart::Image {
            data_base64: base64(&image.data),
            mime_type: image.mime.clone(),
        });
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn images_and_files_are_split_by_kind() -> TestResult {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let image = root.join("shot.png");
        std::fs::write(&image, b"png-bytes")?;
        let doc = root.join("notes.md");
        std::fs::write(&doc, b"# hi")?;
        let dropped = classify(Some(root), vec![image, doc]);
        assert_eq!(dropped.images.len(), 1);
        assert_eq!(dropped.images[0].mime, "image/png");
        assert_eq!(dropped.files.len(), 1);
        assert_eq!(dropped.files[0].relative, "notes.md");
        assert_eq!(dropped.files[0].mime.as_deref(), Some("text/markdown"));
        assert!(dropped.rejected.is_empty());
        let parts = prompt_parts(&dropped.files, &dropped.images);
        assert!(matches!(parts[0], PromptPart::ResourceLink { .. }));
        match &parts[1] {
            PromptPart::Image {
                data_base64,
                mime_type,
            } => {
                assert_eq!(mime_type, "image/png");
                assert_eq!(base64(b"png-bytes"), *data_base64);
            }
            other => panic!("expected image part, got {other:?}"),
        }
        Ok(())
    }

    #[test]
    fn oversized_image_is_rejected() -> TestResult {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let image = root.join("huge.jpg");
        std::fs::write(&image, vec![0u8; MAX_IMAGE_BYTES as usize + 1])?;
        let dropped = classify(Some(root), vec![image]);
        assert!(dropped.images.is_empty());
        assert_eq!(dropped.rejected.len(), 1);
        assert!(dropped.rejected[0].contains("超过"));
        Ok(())
    }

    #[test]
    fn base64_padding_matches_rfc4648() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }
}
