//! 回复中的公开网页链接预览：
//! - 严格拦截内网 / 回环 / 链路本地 / 非 `http(s)` 地址与重定向（防 SSRF）；
//! - 复用项目已有的 `ureq` v3（`rustls`），全局 4s 超时、128 KB 响应体上限；
//! - 只解析 `<title>`、`og:title`、`og:description`、`meta name="description"` 并解码常见 HTML 实体。

use std::collections::HashSet;
use std::net::{IpAddr, ToSocketAddrs};
use std::time::Duration;

/// 链接预览请求超时。
pub const LINK_PREVIEW_TIMEOUT: Duration = Duration::from_secs(4);
/// 链接预览最大读取字节数。
pub const LINK_PREVIEW_MAX_BYTES: u64 = 128 * 1024;
/// 单条助手消息最多提取的预览链接数。
pub const LINK_PREVIEW_MAX_PER_MESSAGE: usize = 3;

/// 一条公开网页链接的预览卡片数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkPreview {
    pub url: String,
    pub host: String,
    pub title: String,
    pub description: Option<String>,
    /// 经 SSRF 守卫校验后的公开 `og:image` / `twitter:image` 地址。
    pub image_url: Option<String>,
}

/// 从 Markdown 文本中提取去重后的公开 `http(s)` 链接（跳过围栏代码块与行内代码）。
pub fn extract_public_urls(md: &str, max_count: usize) -> Vec<String> {
    if md.is_empty() || max_count == 0 {
        return Vec::new();
    }
    let mut urls = Vec::new();
    let mut seen = HashSet::new();
    let mut in_fence: Option<(char, usize)> = None;

    for line in md.lines() {
        let trimmed = line.trim_start();
        if let Some((marker, len)) = in_fence {
            let cur = trimmed.chars().take_while(|c| *c == marker).count();
            if cur >= len && trimmed[cur..].trim().is_empty() {
                in_fence = None;
            }
            continue;
        }
        if let Some(marker) = trimmed.chars().next().filter(|c| *c == '`' || *c == '~') {
            let len = trimmed.chars().take_while(|c| *c == marker).count();
            if len >= 3 {
                in_fence = Some((marker, len));
                continue;
            }
        }

        // 跳过行内代码片段。
        let mut outside_code = String::with_capacity(line.len());
        let mut in_inline = false;
        for ch in line.chars() {
            if ch == '`' {
                in_inline = !in_inline;
            } else if !in_inline {
                outside_code.push(ch);
            }
        }

        let mut rest = outside_code.as_str();
        while let Some(pos) = match (rest.find("http://"), rest.find("https://")) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        } {
            let after = &rest[pos..];
            let end = after
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, ')' | ']' | '>' | '"' | '\'' | ',' | ';')
                })
                .unwrap_or(after.len());
            let candidate = after[..end].trim_end_matches(['.', '!', '?', '。', '，', '；']);
            if is_public_url(candidate) && seen.insert(candidate.to_string()) {
                urls.push(candidate.to_string());
                if urls.len() >= max_count {
                    return urls;
                }
            }
            rest = &after[end..];
        }
    }
    urls
}

/// 从 URL 提取 `(scheme, host, port)`，不引入额外 URL 解析依赖。
pub fn parse_http_url(url: &str) -> Option<(&str, String, u16)> {
    let (scheme, rest) = if let Some(r) = url.strip_prefix("https://") {
        ("https", r)
    } else {
        ("http", url.strip_prefix("http://")?)
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let close = bracketed.find(']')?;
        let host = &bracketed[..close];
        let after = &bracketed[close + 1..];
        let port = if let Some(p) = after.strip_prefix(':') {
            p.parse::<u16>().ok()?
        } else if scheme == "https" {
            443
        } else {
            80
        };
        (host.to_ascii_lowercase(), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        let port = p.parse::<u16>().ok()?;
        (h.to_ascii_lowercase(), port)
    } else {
        let port = if scheme == "https" { 443 } else { 80 };
        (authority.to_ascii_lowercase(), port)
    };
    if host.is_empty() {
        return None;
    }
    Some((scheme, host, port))
}

/// 纯静态 SSRF 守卫：拒绝非 `http(s)`、本地主机名、内网 / 回环 / 链路本地 / 保留 IP。
pub fn is_public_url(url: &str) -> bool {
    let Some((_, host, _)) = parse_http_url(url) else {
        return false;
    };
    if is_blocked_host(&host) {
        return false;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return is_public_ip(ip);
    }
    // 普通公网域名必须包含点号且不能以点开头/结尾。
    host.contains('.') && !host.starts_with('.') && !host.ends_with('.')
}

fn is_blocked_host(host: &str) -> bool {
    host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host.ends_with(".arpa")
}

fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_multicast()
                || v4.is_unspecified()
                || (a == 100 && (64..=127).contains(&b)) // CGNAT 100.64.0.0/10
                || a == 0)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_ip(IpAddr::V4(v4));
            }
            let seg0 = v6.segments()[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg0 & 0xfe00) == 0xfc00 // fc00::/7 ULA
                || (seg0 & 0xffc0) == 0xfe80) // fe80::/10 link-local
        }
    }
}

/// 在真正发起 HTTP 请求前解析 DNS，拒绝解析到内网 / 回环地址的域名（防 DNS 重绑定绕过）。
fn resolves_to_public_ips(host: &str, port: u16) -> bool {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return is_public_ip(ip);
    }
    let Ok(addrs) = (host, port).to_socket_addrs() else {
        return false;
    };
    let mut any = false;
    for addr in addrs {
        any = true;
        if !is_public_ip(addr.ip()) {
            return false;
        }
    }
    any
}

/// 抓取公开网页并提取标题与摘要（失败或被拦截时返回 `None`）。
pub fn fetch_link_preview(url: &str) -> Option<LinkPreview> {
    if !is_public_url(url) {
        return None;
    }
    let (_, host, port) = parse_http_url(url)?;
    if !resolves_to_public_ips(&host, port) {
        return None;
    }
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(LINK_PREVIEW_TIMEOUT))
        .max_redirects(0)
        .build()
        .new_agent();
    let mut resp = agent
        .get(url)
        .header("accept", "text/html,application/xhtml+xml;q=0.9")
        .header("user-agent", "MelodyAlpha/1.0 (+link-preview)")
        .call()
        .ok()?;
    let html = resp
        .body_mut()
        .with_config()
        .limit(LINK_PREVIEW_MAX_BYTES)
        .read_to_string()
        .ok()?;
    parse_html_preview(url, &host, &html)
}

/// 从 HTML 文本提取 `og:title` / `<title>` 与 `og:description` / `description`。
pub fn parse_html_preview(url: &str, host: &str, html: &str) -> Option<LinkPreview> {
    let title = extract_meta_content(html, "og:title")
        .or_else(|| extract_meta_content(html, "twitter:title"))
        .or_else(|| extract_title_tag(html))
        .map(|s| normalize_space(&decode_html_entities(&s)))
        .filter(|s| !s.is_empty())?;
    let description = extract_meta_content(html, "og:description")
        .or_else(|| extract_meta_content(html, "description"))
        .or_else(|| extract_meta_content(html, "twitter:description"))
        .map(|s| normalize_space(&decode_html_entities(&s)))
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(&s, 140));
    let image_url = extract_meta_content(html, "og:image")
        .or_else(|| extract_meta_content(html, "twitter:image"))
        .map(|s| decode_html_entities(s.trim()))
        .filter(|s| is_public_url(s));
    Some(LinkPreview {
        url: url.to_string(),
        host: host.to_string(),
        title: truncate_chars(&title, 96),
        description,
        image_url,
    })
}

fn extract_title_tag(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let gt = lower[start..].find('>')? + start + 1;
    let end = lower[gt..].find("</title>")? + gt;
    html.get(gt..end).map(str::to_string)
}

fn extract_meta_content(html: &str, target: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let target_lower = target.to_ascii_lowercase();
    let mut offset = 0usize;
    while let Some(rel) = lower[offset..].find("<meta") {
        let start = offset + rel;
        let end = lower[start..].find('>')? + start + 1;
        let tag = html.get(start..end)?;
        let tag_lower = lower.get(start..end)?;
        let matches_key = attr_value(tag, tag_lower, "property")
            .or_else(|| attr_value(tag, tag_lower, "name"))
            .is_some_and(|v| v.eq_ignore_ascii_case(&target_lower));
        if matches_key {
            if let Some(content) = attr_value(tag, tag_lower, "content") {
                return Some(content);
            }
        }
        offset = end;
    }
    None
}

fn attr_value(tag: &str, tag_lower: &str, attr: &str) -> Option<String> {
    let pattern = format!("{attr}=");
    let pos = tag_lower.find(&pattern)?;
    let rest = tag.get(pos + pattern.len()..)?.trim_start();
    if let Some(q) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') {
        let inner = &rest[q.len_utf8()..];
        let end = inner.find(q)?;
        return Some(inner[..end].to_string());
    }
    let end = rest
        .find(|c: char| c.is_whitespace() || c == '>')
        .unwrap_or(rest.len());
    Some(rest[..end].to_string())
}

fn decode_html_entities(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
}

fn normalize_space(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    let count = input.chars().count();
    if count <= max_chars {
        return input.to_string();
    }
    let mut out: String = input.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssrf_guard_blocks_private_loopback_and_non_http() {
        for bad in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "http://localhost:8080/api",
            "http://127.0.0.1/secret",
            "http://10.0.0.1/admin",
            "http://172.16.5.4/internal",
            "http://192.168.1.1/",
            "http://169.254.169.254/latest/meta-data",
            "http://[::1]:3000/",
            "http://[fd00::1]/",
            "https://printer.local/",
            "https://intranet/",
            "https://user:pass@example.com/",
        ] {
            assert!(!is_public_url(bad), "expected blocked: {bad}");
        }
        assert!(is_public_url("https://github.com/KettuAI/Kettu"));
        assert!(is_public_url("https://doc.rust-lang.org/std/index.html"));
    }

    #[test]
    fn extracts_public_urls_skipping_code_and_private_hosts() {
        let md = "看 https://github.com/KettuAI/Kettu 和 http://127.0.0.1:8000\n`https://ignored.example.com`\n```\nhttps://in-fence.example.com\n```\n还有 (https://doc.rust-lang.org/)。";
        let urls = extract_public_urls(md, 5);
        assert_eq!(
            urls,
            vec![
                "https://github.com/KettuAI/Kettu".to_string(),
                "https://doc.rust-lang.org/".to_string()
            ]
        );
    }

    #[test]
    fn parses_og_metadata_and_decodes_entities() {
        let html = r#"
            <html><head>
              <title>Fallback &amp; Title</title>
              <meta property="og:title" content="Kettu &amp; Melody Alpha" />
              <meta name="description" content="A fast desktop AI &quot;workbench&quot;." />
              <meta property="og:image" content="https://cdn.example.com/cover.png" />
            </head><body></body></html>
        "#;
        let Some(preview) = parse_html_preview("https://example.com", "example.com", html) else {
            panic!("expected parsed preview");
        };
        assert_eq!(preview.title, "Kettu & Melody Alpha");
        assert_eq!(
            preview.description.as_deref(),
            Some("A fast desktop AI \"workbench\".")
        );
        assert_eq!(
            preview.image_url.as_deref(),
            Some("https://cdn.example.com/cover.png")
        );
        let private_img_html = r#"<html><head><title>Safe</title><meta property="og:image" content="http://127.0.0.1/secret.png" /></head></html>"#;
        let Some(private_preview) =
            parse_html_preview("https://example.com", "example.com", private_img_html)
        else {
            panic!("expected parsed preview");
        };
        assert!(private_preview.image_url.is_none(), "内网封面图必须拦截");
    }
}
