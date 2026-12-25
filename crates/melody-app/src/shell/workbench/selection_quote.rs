//! 会话交互的纯模型：选区引用（quote）与外部链接确认（link confirm）。
//!
//! 这里不碰 GPUI 布局，只放可单测的文本归一化、截断与状态迁移，供
//! `view.rs` 的对话流、Composer 与确认对话框共用。

/// 引用文本的字符上限：超出部分截断并加省略号，避免一次引用把整轮输入撑满。
pub(super) const QUOTE_MAX_CHARS: usize = 2000;
/// 链接展示文本的字符上限；完整地址在悬停时显示。
pub(super) const LINK_DISPLAY_MAX_CHARS: usize = 64;

/// 被引用消息的角色（Composer 芯片与引用块都如实标注来源）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MessageRole {
    /// 用户消息。
    User,
    /// 助手回复。
    Assistant,
    /// 跨用户与助手（或来源不唯一）的选区：中性标注为「对话」。
    Conversation,
}

impl MessageRole {
    /// 界面芯片里的中文角色名。
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::User => "用户",
            Self::Assistant => "助手",
            Self::Conversation => "对话",
        }
    }

    /// 引用块开头的来源说明。
    fn quote_origin(self) -> &'static str {
        match self {
            Self::User => "用户消息",
            Self::Assistant => "助手消息",
            Self::Conversation => "对话内容",
        }
    }
}

/// 统一换行（CRLF / CR → LF）、把 3 行以上的连续空行压成一段空行，并去掉首尾空白。
pub(super) fn normalize_quote_text(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut output = String::with_capacity(normalized.len());
    let mut newlines = 0usize;
    for ch in normalized.chars() {
        if ch == '\n' {
            newlines += 1;
            if newlines <= 2 {
                output.push('\n');
            }
        } else {
            newlines = 0;
            output.push(ch);
        }
    }
    output.trim().to_string()
}

/// 按字符数截断并加省略号；`max_chars` 包含省略号本身。
pub(super) fn cap_chars(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if max_chars == 0 {
        return String::new();
    }
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let mut output: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    output.push('…');
    output
}

/// 把一段选中文本格式化成带来源标注的 Markdown 引用块（空文本返回空串）。
pub(super) fn format_quote_block(text: &str, source: MessageRole) -> String {
    let normalized = normalize_quote_text(text);
    let capped = cap_chars(&normalized, QUOTE_MAX_CHARS);
    if capped.is_empty() {
        return String::new();
    }
    let mut lines = Vec::with_capacity(capped.lines().count() + 1);
    lines.push(format!("> 引用自{}：", source.quote_origin()));
    for line in capped.split('\n') {
        if line.trim().is_empty() {
            lines.push(">".to_string());
        } else {
            lines.push(format!("> {line}"));
        }
    }
    lines.join("\n")
}

/// Composer 里待发送的一条选区引用：真实选中文本 + 来源角色。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct QuoteChip {
    text: String,
    source: MessageRole,
}

impl QuoteChip {
    /// 归一化并截断选中文本；空白选区不产生芯片。
    pub(super) fn new(text: &str, source: MessageRole) -> Option<Self> {
        let normalized = normalize_quote_text(text);
        let capped = cap_chars(&normalized, QUOTE_MAX_CHARS);
        (!capped.is_empty()).then_some(Self {
            text: capped,
            source,
        })
    }

    /// 归一化后的引用正文。
    pub(super) fn text(&self) -> &str {
        &self.text
    }

    /// 来源消息角色。
    pub(super) fn source(&self) -> MessageRole {
        self.source
    }

    /// 单行预览：折叠换行与连续空白，再按字符上限截断。
    pub(super) fn preview(&self, max_chars: usize) -> String {
        let single = self.text.split_whitespace().collect::<Vec<_>>().join(" ");
        cap_chars(&single, max_chars)
    }

    /// 发送时拼进提示词的文本：带来源的引用块 + 空行 + 用户输入。
    pub(super) fn prompt_text(&self, input: &str) -> String {
        let block = format_quote_block(&self.text, self.source);
        if block.is_empty() {
            input.to_string()
        } else {
            format!("{block}\n\n{input}")
        }
    }
}

/// 取某会话当前的引用芯片。
pub(super) fn quote_for_session<'a>(
    slot: &'a Option<(String, QuoteChip)>,
    session_id: &str,
) -> Option<&'a QuoteChip> {
    slot.as_ref()
        .filter(|(owner, _)| owner == session_id)
        .map(|(_, chip)| chip)
}

/// 移除某会话的引用芯片，返回是否真的移除了（Esc / 关闭按钮）。
pub(super) fn remove_quote_for_session(
    slot: &mut Option<(String, QuoteChip)>,
    session_id: &str,
) -> bool {
    let matches = slot.as_ref().is_some_and(|(owner, _)| owner == session_id);
    if matches {
        *slot = None;
    }
    matches
}

/// 取走某会话的引用芯片（发送成功后清空 / 失败时放回）。
pub(super) fn take_quote_for_session(
    slot: &mut Option<(String, QuoteChip)>,
    session_id: &str,
) -> Option<QuoteChip> {
    let matches = slot.as_ref().is_some_and(|(owner, _)| owner == session_id);
    if matches {
        slot.take().map(|(_, chip)| chip)
    } else {
        None
    }
}

/// 只接受 http(s) 外部链接：去空白与尖括号，拒绝控制字符、空白以及缺主机的地址。
pub(super) fn sanitize_external_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let trimmed = trimmed
        .strip_prefix('<')
        .and_then(|inner| inner.strip_suffix('>'))
        .unwrap_or(trimmed)
        .trim();
    if trimmed.is_empty()
        || trimmed
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let rest = if lower.starts_with("https://") {
        &trimmed[8..]
    } else if lower.starts_with("http://") {
        &trimmed[7..]
    } else {
        return None;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() {
        return None;
    }
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if host_port.starts_with('[') {
        host_port
            .split_once(']')
            .map(|(host, _)| format!("{host}]"))?
    } else {
        host_port.split(':').next().unwrap_or(host_port).to_string()
    };
    if host.is_empty() || host == "." || host.contains("..") || host.starts_with('.') {
        return None;
    }
    Some(trimmed.to_string())
}

/// 链接展示文本：超过上限按字符截断并加省略号，不改变真实 URL。
pub(super) fn truncate_link_display(url: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if url.chars().count() <= max_chars {
        return url.to_string();
    }
    let mut output: String = url.chars().take(max_chars.saturating_sub(1)).collect();
    output.push('…');
    output
}

/// 「打开外部链接？」对话框状态：点击时捕获真实 URL，确认后才会打开。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LinkConfirmState {
    raw: String,
    url: Option<String>,
    display: String,
    hover_full: bool,
    copied: bool,
}

impl LinkConfirmState {
    /// 从被点击的链接地址构造确认状态；不支持的协议保留原文但不可打开。
    pub(super) fn new(raw: &str) -> Self {
        let trimmed = raw.trim();
        let raw_text = trimmed
            .strip_prefix('<')
            .and_then(|inner| inner.strip_suffix('>'))
            .unwrap_or(trimmed)
            .trim()
            .to_string();
        let url = sanitize_external_url(&raw_text);
        let display = truncate_link_display(&raw_text, LINK_DISPLAY_MAX_CHARS);
        Self {
            raw: raw_text,
            url,
            display,
            hover_full: false,
            copied: false,
        }
    }

    /// 是否是允许打开的外部 http(s) 链接。
    pub(super) fn is_openable(&self) -> bool {
        self.url.is_some()
    }

    /// 归一化后的可打开地址。
    pub(super) fn url(&self) -> Option<&str> {
        self.url.as_deref()
    }

    /// 点击时拿到的完整原文（悬停时展示 / 复制内容）。
    pub(super) fn raw(&self) -> &str {
        &self.raw
    }

    /// 当前展示文本：默认截断，悬停时显示完整地址。
    pub(super) fn display(&self) -> &str {
        if self.hover_full {
            &self.raw
        } else {
            &self.display
        }
    }

    /// 地址是否被截断（展示省略号而非完整地址）。
    pub(super) fn is_truncated(&self) -> bool {
        self.display.ends_with('…')
    }

    /// 悬停状态：展示完整地址。
    pub(super) fn set_hover_full(&mut self, hover: bool) {
        self.hover_full = hover;
    }

    /// 是否正在悬停展示完整地址。
    pub(super) fn hover_full(&self) -> bool {
        self.hover_full
    }

    /// 复制成功后的提示状态。
    pub(super) fn mark_copied(&mut self) {
        self.copied = true;
    }

    /// 复制反馈文案（未复制时为 `None`）。
    pub(super) fn feedback(&self) -> Option<&'static str> {
        self.copied.then_some("已复制到剪贴板")
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::{
        cap_chars, format_quote_block, normalize_quote_text, quote_for_session,
        remove_quote_for_session, sanitize_external_url, take_quote_for_session,
        truncate_link_display, LinkConfirmState, MessageRole, QuoteChip, LINK_DISPLAY_MAX_CHARS,
        QUOTE_MAX_CHARS,
    };

    #[test]
    fn normalize_quote_text_cleans_line_breaks_and_trims() {
        let raw = "  \r\n第一行\r\n\r\n\r\n\r\n第二行  \r\n";
        assert_eq!(normalize_quote_text(raw), "第一行\n\n第二行");
        assert_eq!(normalize_quote_text("   "), "");
        assert_eq!(normalize_quote_text("a\rb"), "a\nb");
        assert_eq!(normalize_quote_text("a\n\nb"), "a\n\nb", "单个空行保留");
    }

    #[test]
    fn cap_chars_respects_limit_and_boundaries() {
        assert_eq!(cap_chars("abc", 3), "abc");
        assert_eq!(cap_chars("abcdef", 4), "abc…");
        assert_eq!(cap_chars("  中文字符  ", 3), "中文…");
        assert_eq!(cap_chars("abc", 0), "");
        assert_eq!(cap_chars("", 5), "");
    }

    #[test]
    fn quote_chip_normalizes_caps_and_previews() {
        let chip = QuoteChip::new("  hello\r\n\r\n\r\nworld  ", MessageRole::Assistant)
            .expect("非空选区应生成芯片");
        assert_eq!(chip.text(), "hello\n\nworld");
        assert_eq!(chip.source(), MessageRole::Assistant);
        assert_eq!(chip.preview(80), "hello world");

        let long = "字".repeat(QUOTE_MAX_CHARS + 50);
        let chip = QuoteChip::new(&long, MessageRole::User).expect("长文本截断后仍非空");
        assert_eq!(chip.text().chars().count(), QUOTE_MAX_CHARS);
        assert!(chip.text().ends_with('…'));
        assert!(QuoteChip::new("  \n\t ", MessageRole::User).is_none());
    }

    #[test]
    fn quote_block_marks_source_and_prompt_carries_context() {
        let chip = QuoteChip::new("line1\nline2\n\nline3", MessageRole::Assistant)
            .expect("非空选区应生成芯片");
        let block = format_quote_block(chip.text(), MessageRole::Assistant);
        assert!(block.starts_with("> 引用自助手消息：\n> line1\n> line2\n>\n> line3"));
        let prompt = chip.prompt_text("请解释这段");
        assert!(prompt.starts_with(&block));
        assert!(prompt.ends_with("\n\n请解释这段"));
        assert_eq!(format_quote_block("   ", MessageRole::User), "");
        let mixed = QuoteChip::new("跨消息的一段", MessageRole::Conversation).expect("芯片");
        assert_eq!(mixed.source().label(), "对话");
        assert!(mixed
            .prompt_text("继续")
            .starts_with("> 引用自对话内容：\n> 跨消息的一段"));
    }

    #[test]
    fn quote_slot_belongs_to_its_session_and_can_be_removed_or_taken() {
        let mut slot = Some((
            "s1".to_string(),
            QuoteChip::new("选中的一句话", MessageRole::Assistant).expect("芯片"),
        ));
        assert!(quote_for_session(&slot, "s2").is_none());
        assert!(quote_for_session(&slot, "s1").is_some());
        assert!(!remove_quote_for_session(&mut slot, "s2"), "别的会话不移除");
        assert!(slot.is_some());
        assert!(remove_quote_for_session(&mut slot, "s1"));
        assert!(slot.is_none(), "Esc / 关闭后芯片应移除");

        let mut slot = Some((
            "s1".to_string(),
            QuoteChip::new("发送前引用", MessageRole::User).expect("芯片"),
        ));
        assert!(take_quote_for_session(&mut slot, "s2").is_none());
        assert!(slot.is_some());
        let taken = take_quote_for_session(&mut slot, "s1").expect("取走芯片");
        assert_eq!(taken.text(), "发送前引用");
        assert!(slot.is_none());
    }

    #[test]
    fn sanitize_external_url_accepts_only_http_and_https() {
        assert_eq!(
            sanitize_external_url("  https://example.com/a?b=1#c  ").as_deref(),
            Some("https://example.com/a?b=1#c")
        );
        assert_eq!(
            sanitize_external_url("<http://localhost:8080/x>").as_deref(),
            Some("http://localhost:8080/x")
        );
        assert_eq!(
            sanitize_external_url("HTTPS://Example.COM/Path").as_deref(),
            Some("HTTPS://Example.COM/Path"),
            "保留原始大小写"
        );
        for rejected in [
            "",
            "   ",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,hi",
            "mailto:a@b.com",
            "https://",
            "https:///path",
            "https://exa mple.com",
            "https://example.com/\nnext",
            "ftp://example.com",
        ] {
            assert!(
                sanitize_external_url(rejected).is_none(),
                "应拒绝：{rejected:?}"
            );
        }
    }

    #[test]
    fn link_display_truncates_and_full_url_is_shown_on_hover() {
        let url = format!("https://example.com/{}", "a".repeat(120));
        let display = truncate_link_display(&url, LINK_DISPLAY_MAX_CHARS);
        assert_eq!(display.chars().count(), LINK_DISPLAY_MAX_CHARS);
        assert!(display.ends_with('…'));
        assert_eq!(truncate_link_display("https://a.cn", 64), "https://a.cn");

        let mut state = LinkConfirmState::new(&url);
        assert!(state.is_openable());
        assert!(state.is_truncated());
        assert_eq!(state.display(), display);
        assert!(!state.hover_full());
        state.set_hover_full(true);
        assert!(state.hover_full());
        assert_eq!(state.display(), url, "悬停展示完整地址");
        state.set_hover_full(false);
        assert_eq!(state.display(), display);

        let mut state = LinkConfirmState::new("  https://example.com/x  ");
        assert_eq!(state.url(), Some("https://example.com/x"));
        assert_eq!(state.raw(), "https://example.com/x");
        assert!(!state.is_truncated());
        assert_eq!(state.feedback(), None);
        state.mark_copied();
        assert_eq!(state.feedback(), Some("已复制到剪贴板"));

        let blocked = LinkConfirmState::new("javascript:alert(1)");
        assert!(!blocked.is_openable());
        assert_eq!(blocked.url(), None);
        assert_eq!(blocked.raw(), "javascript:alert(1)");
    }
}
