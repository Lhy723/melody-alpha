//! 会话导出为 Markdown：真实持久化历史 + 尚未落库的实时块。
//!
//! 文件写到用户的 Downloads 目录（不存在时回退到配置根目录下的 `exports/`），
//! 文件名由标题清洗后拼 UTC 时间戳得到；导出成功 / 失败都通过应用内 Toast
//! 报告真实路径或错误原因。

use std::{
    collections::HashMap,
    ops::Range,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use agents_db::{Message, MessageRole};
use gpui_kit::component::{
    notification::{Notification, NotificationType},
    WindowExt as _,
};
use gpui_kit::{App, Window};
use melody_engine::ToolCallView;

use super::chat::Block;
use super::handoff;
use super::store::workbench_db_path;

/// 历史消息分页大小。
const HISTORY_PAGE: i64 = 500;
/// 文件名里标题的最大字符数。
const MAX_FILENAME_CHARS: usize = 48;
/// 单行摘要（标题 / 工具名）的最大字符数。
const MAX_LINE_CHARS: usize = 200;

/// 导出文件头部需要的真实会话事实。
pub(super) struct ExportMeta<'a> {
    pub title: &'a str,
    pub agent: &'a str,
    pub model: Option<&'a str>,
    pub project: Option<&'a str>,
    pub exported_at_ms: i64,
}

/// 从 `config_root` 下的工作台数据库读取会话已持久化的消息（按时间正序）。
///
/// 数据库文件还不存在时返回空列表；读取失败如实返回错误。
pub(super) fn load_stored_messages(
    config_root: &Path,
    session_id: &str,
) -> Result<Vec<Message>, String> {
    let path = workbench_db_path(config_root);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let db =
        handoff::open_workbench_db(&path).map_err(|error| format!("打开数据库失败：{error}"))?;
    let repo = agents_db::MessageRepo::new(db);
    let mut messages = Vec::new();
    let mut offset = 0i64;
    loop {
        let page = repo
            .list_page(session_id, offset, HISTORY_PAGE)
            .map_err(|error| format!("读取会话历史失败：{error}"))?;
        let count = page.len() as i64;
        messages.extend(page);
        if count < HISTORY_PAGE {
            break;
        }
        offset += HISTORY_PAGE;
    }
    Ok(messages)
}

/// 当前 Unix 毫秒时间戳。
pub(super) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// 把会话导出为 Markdown 文件，并在成功 / 失败时弹应用内 Toast。
pub(super) fn export_to_file(
    config_root: &Path,
    title: &str,
    markdown: &str,
    now_ms: i64,
    window: &mut Window,
    cx: &mut App,
) {
    let filename = export_filename(title, now_ms);
    let dir = export_dir(config_root);
    match write_export(&dir, &filename, markdown) {
        Ok(path) => notify_success(window, cx, &path),
        Err(error) => notify_error(window, cx, &error),
    }
}

/// 导出文件写入的目标目录：优先 `~/Downloads`，不存在时回退到 `<config_root>/exports`。
pub(super) fn export_dir(config_root: &Path) -> PathBuf {
    export_dir_for(config_root, agents_acp::transcript::home_dir().as_deref())
}

/// 与 [`export_dir`] 同逻辑，便于单测注入 `home`。
pub(super) fn export_dir_for(config_root: &Path, home: Option<&Path>) -> PathBuf {
    if let Some(downloads) = home
        .map(|home| home.join("Downloads"))
        .filter(|path| path.is_dir())
    {
        return downloads;
    }
    config_root.join("exports")
}

/// 写入文件；同名文件已存在时顺延 `-2`、`-3` 后缀，不覆盖已有导出。
pub(super) fn write_export(dir: &Path, filename: &str, content: &str) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("无法创建导出目录 {}：{error}", dir.display()))?;
    let path = unique_path(dir, filename);
    std::fs::write(&path, content)
        .map_err(|error| format!("写入 {} 失败：{error}", path.display()))?;
    Ok(path)
}

fn unique_path(dir: &Path, filename: &str) -> PathBuf {
    let first = dir.join(filename);
    if !first.exists() {
        return first;
    }
    let path = Path::new(filename);
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("conversation");
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("md");
    let mut index = 2u32;
    loop {
        let candidate = dir.join(format!("{stem}-{index}.{extension}"));
        if !candidate.exists() {
            return candidate;
        }
        index = index.saturating_add(1);
    }
}

/// 带时间戳的导出文件名：`<清洗后的标题>-<YYYYMMDD-HHMMSS>.md`（UTC）。
pub(super) fn export_filename(title: &str, now_ms: i64) -> String {
    format!("{}-{}.md", sanitize_filename(title), timestamp(now_ms))
}

/// 清洗标题为安全文件名：保留字母数字（含中文）与 `_` / 内部 `.`，
/// 其余字符折叠为 `-`；去掉首尾分隔符并限制长度；空标题回退 `conversation`。
pub(super) fn sanitize_filename(title: &str) -> String {
    let mut cleaned = String::new();
    let mut pending_separator = false;
    for ch in title.trim().chars() {
        if ch.is_alphanumeric() || ch == '_' {
            if pending_separator && !cleaned.is_empty() {
                cleaned.push('-');
            }
            pending_separator = false;
            cleaned.push(ch);
        } else if ch == '.' && !cleaned.is_empty() && !pending_separator {
            cleaned.push('.');
        } else {
            pending_separator = true;
        }
    }
    let trimmed = cleaned.trim_matches(['-', '.', '_']);
    let shortened: String = trimmed.chars().take(MAX_FILENAME_CHARS).collect();
    let shortened = shortened.trim_end_matches(['-', '.', '_']);
    if shortened.is_empty() {
        return "conversation".to_string();
    }
    if is_reserved_name(shortened) {
        return format!("_{shortened}");
    }
    shortened.to_string()
}

/// Windows 保留设备名，避免生成无法创建的文件。
fn is_reserved_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim()
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// 生成整份会话 Markdown：标题、真实事实列表、然后按顺序是用户 / 助手文本、
/// 工具卡片与 diff；`stored` 是数据库里的持久化消息，`blocks` 是对话流（其中
/// 尚未落库的实时块接在历史之后，已落库的块不重复导出）。
pub(super) fn conversation_markdown(
    meta: &ExportMeta<'_>,
    stored: &[Message],
    blocks: &[Block],
) -> String {
    let mut body = MarkdownBuilder::default();
    let mut stored_items: Vec<StoredItem<'_>> = Vec::with_capacity(stored.len());
    let mut stored_index: HashMap<&str, usize> = HashMap::with_capacity(stored.len());
    for message in stored {
        stored_index.insert(message.id.as_str(), stored_items.len());
        // 与 ChatState::history 的角色映射一致：只有 user 是用户块，其余
        // （assistant / system / tool）都按助手块导出。
        match message.role {
            MessageRole::User => {
                let text = message.content_md.as_str();
                body.user(text);
                stored_items.push(StoredItem::User { text });
            }
            MessageRole::Assistant | MessageRole::System | MessageRole::Tool => {
                let text = message.content_md.as_str();
                let tools = parse_tools(message.tool_calls_json.as_deref());
                body.assistant_text(text);
                for tool in &tools {
                    body.tool(tool);
                }
                stored_items.push(StoredItem::Assistant { text, tools });
            }
        }
    }
    // 实时块不保证带 message_id（引擎落库后不回写 id），而且工具调用会把一段
    // 助手回复切成多个 Assistant 块（[Assistant, Tool, Assistant]），存储里却
    // 是拼接好的单条助手消息。因此：
    // - 带 message_id 且该 id 已在存储里的历史块直接跳过（含其后的历史工具块）；
    // - 带 message_id 但不在存储里的块原样输出，不参与正文对账；
    // - 只有不带 message_id 的实时块才按回合缓冲，拼接正文后与下一条未消费
    //   的存储助手消息对账。
    let mut cursor = 0usize;
    let mut turn = TurnBuffer::default();
    let mut skip_history_tools = false;
    for block in blocks {
        match block {
            Block::User {
                text, message_id, ..
            } => {
                flush_turn(&mut body, &stored_items, &mut cursor, &mut turn);
                skip_history_tools = false;
                if let Some(id) = message_id.as_deref() {
                    if let Some(index) = stored_index.get(id).copied() {
                        cursor = cursor.max(index + 1);
                        continue;
                    }
                    body.user(text);
                    continue;
                }
                if consume_user(&stored_items, &mut cursor, text) {
                    continue;
                }
                body.user(text);
            }
            Block::Assistant(assistant) => {
                if let Some(id) = assistant.message_id.as_deref() {
                    flush_turn(&mut body, &stored_items, &mut cursor, &mut turn);
                    if let Some(index) = stored_index.get(id).copied() {
                        cursor = cursor.max(index + 1);
                        skip_history_tools = true;
                        continue;
                    }
                    skip_history_tools = false;
                    turn.foreign_history = true;
                    turn.push(TurnItem::Text(&assistant.text));
                    continue;
                }
                skip_history_tools = false;
                turn.push(TurnItem::Text(&assistant.text));
            }
            Block::Tool { view, .. } => {
                if skip_history_tools {
                    continue;
                }
                turn.push(TurnItem::Tool(view));
            }
            Block::Notice { .. } | Block::Delegation { .. } => {}
        }
    }
    flush_turn(&mut body, &stored_items, &mut cursor, &mut turn);

    let title = {
        let line = one_line(meta.title);
        if line.is_empty() {
            "未命名会话".to_string()
        } else {
            line
        }
    };
    let mut facts = vec![format!(
        "- Agent：{}",
        if meta.agent.trim().is_empty() {
            "未知"
        } else {
            meta.agent.trim()
        }
    )];
    if let Some(model) = meta.model.map(str::trim).filter(|model| !model.is_empty()) {
        facts.push(format!("- 模型：{model}"));
    }
    if let Some(project) = meta
        .project
        .map(str::trim)
        .filter(|project| !project.is_empty())
    {
        facts.push(format!("- 项目：`{}`", inline_code(project)));
    }
    facts.push(format!("- 导出时间：{}", format_utc(meta.exported_at_ms)));

    let mut head = vec![format!("# {title}"), facts.join("\n"), "---".to_string()];
    head.extend(body.blocks);
    format!("{}\n", head.join("\n\n"))
}

/// 已落库会话消息的导出排序单元（用于与对话流块对账）。
enum StoredItem<'a> {
    User {
        text: &'a str,
    },
    Assistant {
        text: &'a str,
        tools: Vec<ToolCallView>,
    },
}

fn same_content(left: &str, right: &str) -> bool {
    left.trim() == right.trim()
}

/// 消费一条与实时用户块匹配的存储用户消息；顺序向后找，兼容历史未加载时
/// 实时块只对应存储消息尾部的情况。
fn consume_user(stored: &[StoredItem<'_>], cursor: &mut usize, text: &str) -> bool {
    for (index, item) in stored.iter().enumerate().skip(*cursor) {
        if let StoredItem::User { text: stored_text } = item {
            if same_content(stored_text, text) {
                *cursor = index + 1;
                return true;
            }
        }
    }
    false
}

/// 回合缓冲里的一个对话流块：助手正文片段或工具卡。
#[derive(Clone, Copy)]
enum TurnItem<'a> {
    Text(&'a str),
    Tool(&'a ToolCallView),
}

/// 一个实时回合的缓冲：不带 message_id 的助手片段与工具卡。
#[derive(Default)]
struct TurnBuffer<'a> {
    items: Vec<TurnItem<'a>>,
    /// 本回合含有带 message_id 但不在存储里的历史块：原样输出，不做正文对账。
    foreign_history: bool,
}

impl<'a> TurnBuffer<'a> {
    fn push(&mut self, item: TurnItem<'a>) {
        self.items.push(item);
    }
}

fn emit_turn_items(body: &mut MarkdownBuilder, items: &[TurnItem<'_>]) {
    for item in items {
        match item {
            TurnItem::Text(text) => body.assistant_text(text),
            TurnItem::Tool(view) => body.tool(view),
        }
    }
}

/// 把连续的助手 / 工具块按「助手片段」分组：每个文本片段开一组，紧随其后的
/// 工具块归入该组；开头没有文本的工具块单独成组。
fn turn_groups(items: &[TurnItem<'_>]) -> Vec<Range<usize>> {
    let mut groups: Vec<Range<usize>> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        match item {
            TurnItem::Text(_) => groups.push(index..index + 1),
            TurnItem::Tool(_) => {
                if let Some(last) = groups.last_mut() {
                    last.end = index + 1;
                } else {
                    groups.push(index..index + 1);
                }
            }
        }
    }
    groups
}

fn combined_assistant_text(items: &[TurnItem<'_>]) -> String {
    let mut combined = String::new();
    for item in items {
        if let TurnItem::Text(fragment) = item {
            combined.push_str(fragment);
        }
    }
    combined.trim().to_string()
}

/// 在未消费的存储消息里找正文匹配的助手消息，返回其下标；不前进游标。
fn find_stored_assistant(stored: &[StoredItem<'_>], cursor: usize, text: &str) -> Option<usize> {
    for (index, item) in stored.iter().enumerate().skip(cursor) {
        if let StoredItem::Assistant {
            text: stored_text, ..
        } = item
        {
            if same_content(stored_text, text) {
                return Some(index);
            }
        }
    }
    None
}

fn tool_matches(stored: &ToolCallView, live: &ToolCallView) -> bool {
    if !stored.id.is_empty() && !live.id.is_empty() {
        return stored.id == live.id;
    }
    stored.title.trim() == live.title.trim()
        && stored.status.trim() == live.status.trim()
        && stored.kind.trim() == live.kind.trim()
}

fn consume_tool(pending: &mut Vec<ToolCallView>, view: &ToolCallView) -> bool {
    let Some(index) = pending.iter().position(|stored| tool_matches(stored, view)) else {
        return false;
    };
    pending.remove(index);
    true
}

/// 处理一个实时回合缓冲：从最长的助手片段前缀开始，拼出正文并匹配下一条
/// 未消费的存储助手消息；命中则消耗该存储消息、吞掉已落库片段与工具卡，只保留
/// 额外未落库的工具卡；整段都匹配不上才按原顺序作为实时内容输出。
fn flush_turn(
    body: &mut MarkdownBuilder,
    stored: &[StoredItem<'_>],
    cursor: &mut usize,
    turn: &mut TurnBuffer<'_>,
) {
    let emit_all = turn.foreign_history;
    turn.foreign_history = false;
    let items = std::mem::take(&mut turn.items);
    if items.is_empty() {
        return;
    }
    if emit_all {
        emit_turn_items(body, &items);
        return;
    }
    let groups = turn_groups(&items);
    let mut position = 0usize;
    while position < items.len() {
        let mut matched: Option<(usize, usize)> = None;
        for group in groups.iter().rev() {
            if group.end <= position {
                continue;
            }
            let end = group.end;
            let text = combined_assistant_text(&items[position..end]);
            if let Some(stored_index) = find_stored_assistant(stored, *cursor, &text) {
                matched = Some((end, stored_index));
                break;
            }
        }
        if let Some((end, stored_index)) = matched {
            let mut remaining_tools = match &stored[stored_index] {
                StoredItem::Assistant { tools, .. } => tools.clone(),
                StoredItem::User { .. } => Vec::new(),
            };
            *cursor = stored_index + 1;
            for item in &items[position..end] {
                if let TurnItem::Tool(view) = item {
                    if consume_tool(&mut remaining_tools, view) {
                        continue;
                    }
                    body.tool(view);
                }
            }
            position = end;
        } else {
            emit_turn_items(body, &items[position..]);
            position = items.len();
        }
    }
}

fn parse_tools(json: Option<&str>) -> Vec<ToolCallView> {
    json.and_then(|raw| serde_json::from_str::<Vec<ToolCallView>>(raw).ok())
        .unwrap_or_default()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    User,
    Assistant,
}

#[derive(Default)]
struct MarkdownBuilder {
    blocks: Vec<String>,
    section: Option<Section>,
}

impl MarkdownBuilder {
    fn user(&mut self, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        self.blocks.push(format!("## 用户\n\n{text}"));
        self.section = Some(Section::User);
    }

    fn assistant_text(&mut self, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        self.ensure_assistant();
        self.blocks.push(text.to_string());
    }

    fn tool(&mut self, view: &ToolCallView) {
        self.ensure_assistant();
        push_tool_blocks(&mut self.blocks, view);
    }

    fn ensure_assistant(&mut self) {
        if self.section != Some(Section::Assistant) {
            self.blocks.push("## 助手".to_string());
            self.section = Some(Section::Assistant);
        }
    }
}

fn push_tool_blocks(blocks: &mut Vec<String>, view: &ToolCallView) {
    let title = {
        let title = one_line(&view.title);
        if !title.is_empty() {
            title
        } else if let Some(name) = view
            .tool_name
            .as_deref()
            .map(one_line)
            .filter(|name| !name.is_empty())
        {
            name
        } else if !view.kind.trim().is_empty() {
            one_line(&view.kind)
        } else {
            "工具调用".to_string()
        }
    };
    blocks.push(format!("### 工具：{title}"));

    let mut facts = Vec::new();
    if !view.status.trim().is_empty() {
        facts.push(format!("- 状态：{}", view.status.trim()));
    }
    if !view.kind.trim().is_empty() {
        facts.push(format!("- 类型：{}", view.kind.trim()));
    }
    if !view.locations.is_empty() {
        let locations = view
            .locations
            .iter()
            .map(|location| format!("`{}`", inline_code(location)))
            .collect::<Vec<_>>()
            .join("、");
        facts.push(format!("- 位置：{locations}"));
    }
    if !facts.is_empty() {
        blocks.push(facts.join("\n"));
    }
    if let Some(input) = view.input.as_deref().filter(|text| !text.trim().is_empty()) {
        blocks.push(format!("**入参**\n\n{}", fenced(input, "text")));
    }
    if let Some(output) = view
        .output
        .as_deref()
        .filter(|text| !text.trim().is_empty())
    {
        blocks.push(format!("**输出**\n\n{}", fenced(output, "text")));
    }
    if !view.content.trim().is_empty() {
        blocks.push(format!("**内容**\n\n{}", fenced(&view.content, "text")));
    }
    for diff in &view.diffs {
        if diff.old.is_empty() && diff.new.is_empty() && diff.path.trim().is_empty() {
            continue;
        }
        let path = if diff.path.trim().is_empty() {
            "（未知路径）"
        } else {
            diff.path.trim()
        };
        blocks.push(format!(
            "**Diff：{path}**\n\n{}",
            fenced(&render_diff(&diff.path, &diff.old, &diff.new), "diff")
        ));
    }
}

/// 把旧 / 新两侧内容按行标成删除 / 新增行（真实原文，不计算假 hunk）。
fn render_diff(path: &str, old: &str, new: &str) -> String {
    let name = if path.trim().is_empty() {
        "unknown"
    } else {
        path.trim()
    };
    let mut lines = Vec::new();
    lines.push(if old.is_empty() {
        "--- /dev/null".to_string()
    } else {
        format!("--- a/{name}")
    });
    lines.push(if new.is_empty() {
        "+++ /dev/null".to_string()
    } else {
        format!("+++ b/{name}")
    });
    for line in old.lines() {
        lines.push(format!("-{line}"));
    }
    for line in new.lines() {
        lines.push(format!("+{line}"));
    }
    lines.join("\n")
}

/// 用比正文里最长反引号串多一个的围栏包住内容，避免提前闭合。
fn fenced(content: &str, language: &str) -> String {
    let mut longest = 0usize;
    let mut run = 0usize;
    for ch in content.chars() {
        if ch == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let fence = "`".repeat((longest + 1).max(3));
    if content.ends_with('\n') {
        format!("{fence}{language}\n{content}{fence}")
    } else {
        format!("{fence}{language}\n{content}\n{fence}")
    }
}

/// 把文本压成一行（空白折叠），超长截断。
fn one_line(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = line.chars();
    let head: String = chars.by_ref().take(MAX_LINE_CHARS).collect();
    if chars.next().is_some() {
        let mut shortened: String = head.chars().take(MAX_LINE_CHARS - 1).collect();
        shortened.push('…');
        shortened
    } else {
        head
    }
}

/// 行内代码里不允许出现反引号或换行。
fn inline_code(text: &str) -> String {
    text.chars()
        .map(|ch| match ch {
            '`' => '\'',
            '\r' | '\n' => ' ',
            other => other,
        })
        .collect()
}

/// `YYYY-MM-DD HH:MM:SS UTC`。
pub(super) fn format_utc(ms: i64) -> String {
    let (year, month, day, hour, minute, second) = utc_parts(ms);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} UTC")
}

/// `YYYYMMDD-HHMMSS`。
fn timestamp(ms: i64) -> String {
    let (year, month, day, hour, minute, second) = utc_parts(ms);
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
}

fn utc_parts(ms: i64) -> (i64, u32, u32, u32, u32, u32) {
    let seconds = ms.div_euclid(1000);
    let days = seconds.div_euclid(86_400);
    let rem = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    (
        year,
        month,
        day,
        (rem / 3600) as u32,
        ((rem % 3600) / 60) as u32,
        (rem % 60) as u32,
    )
}

/// 公历日期（Howard Hinnant 的 civil_from_days 算法）。
pub(super) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// 成功 Toast：标题「已导出对话」，正文是完整保存路径。
pub(super) fn notify_success(window: &mut Window, cx: &mut App, path: &Path) {
    window.push_notification(
        Notification::new()
            .with_type(NotificationType::Success)
            .title("已导出对话")
            .message(format!("已保存到 {}", path.display()))
            .autohide(true),
        cx,
    );
}

/// 失败 Toast：如实报告错误原因。
pub(super) fn notify_error(window: &mut Window, cx: &mut App, message: &str) {
    window.push_notification(
        Notification::new()
            .with_type(NotificationType::Error)
            .title("导出失败")
            .message(message.to_string())
            .autohide(true),
        cx,
    );
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::*;
    use crate::shell::workbench::chat::AssistantBlock;
    use melody_engine::ToolDiff;

    fn meta() -> ExportMeta<'static> {
        ExportMeta {
            title: "修复登录",
            agent: "Claude Code",
            model: Some("Claude Sonnet 4"),
            project: Some("/tmp/melody-profile"),
            exported_at_ms: 0,
        }
    }

    fn tool_view() -> ToolCallView {
        ToolCallView {
            id: "t1".to_string(),
            tool_name: Some("edit_file".to_string()),
            title: "编辑 auth.rs".to_string(),
            kind: "edit".to_string(),
            status: "completed".to_string(),
            input: Some("{\"path\":\"src/auth.rs\"}".to_string()),
            output: Some("ok".to_string()),
            locations: vec!["src/auth.rs".to_string()],
            diffs: vec![ToolDiff {
                path: "src/auth.rs".to_string(),
                old: "let token = 1;".to_string(),
                new: "let token = 2;".to_string(),
            }],
            ..ToolCallView::default()
        }
    }

    fn user_block(text: &str, message_id: Option<&str>) -> Block {
        Block::User {
            text: text.to_string(),
            message_id: message_id.map(str::to_string),
            created_at: None,
        }
    }

    fn assistant_block(text: &str, message_id: Option<&str>) -> Block {
        Block::Assistant(AssistantBlock {
            text: text.to_string(),
            thinking: String::new(),
            thinking_open: false,
            streaming: false,
            usage: None,
            duration_ms: 0,
            message_id: message_id.map(str::to_string),
            created_at: None,
        })
    }

    fn tool_block(view: ToolCallView) -> Block {
        Block::Tool {
            view,
            expanded: false,
        }
    }

    #[test]
    fn export_filename_sanitizes_and_stamps_utc() {
        assert_eq!(
            export_filename("  ../Fix: Login / Crash?  ", 1_700_000_000_000),
            "Fix-Login-Crash-20231114-221320.md"
        );
        assert_eq!(
            export_filename("修复登录崩溃", 0),
            "修复登录崩溃-19700101-000000.md"
        );
        assert_eq!(sanitize_filename("/// ???"), "conversation");
        assert_eq!(sanitize_filename("   "), "conversation");
        assert_eq!(
            sanitize_filename("a\\b/c:d*e?f\"g<h>i|j"),
            "a-b-c-d-e-f-g-h-i-j"
        );
        assert_eq!(
            sanitize_filename("release-v1.2 notes"),
            "release-v1.2-notes"
        );
        assert_eq!(sanitize_filename("CON"), "_CON");
        let long = "a".repeat(100);
        assert_eq!(sanitize_filename(&long).chars().count(), MAX_FILENAME_CHARS);
    }

    #[test]
    fn format_utc_handles_known_timestamps() {
        assert_eq!(format_utc(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(format_utc(1_700_000_000_000), "2023-11-14 22:13:20 UTC");
        assert_eq!(format_utc(951_782_400_000), "2000-02-29 00:00:00 UTC");
    }

    #[test]
    fn conversation_markdown_live_turn_repeating_stored_history_is_not_swallowed() {
        let stored = vec![
            Message::new("s1", MessageRole::User, "hi"),
            Message::new("s1", MessageRole::Assistant, "hello"),
            Message::new("s1", MessageRole::User, "hi"),
        ];
        let blocks = vec![
            user_block("hi", Some(stored[0].id.as_str())),
            assistant_block("hello", Some(stored[1].id.as_str())),
            user_block("hi", None),
            assistant_block("hello", None),
        ];

        let markdown = conversation_markdown(&meta(), &stored, &blocks);
        assert_eq!(
            markdown.matches("## 用户\n\nhi").count(),
            2,
            "两次用户 hi 都应出现：{markdown}"
        );
        assert_eq!(
            markdown.matches("## 助手\n\nhello").count(),
            2,
            "存储的历史 hello 与尚未落库的实时 hello 都应出现：{markdown}"
        );
    }

    #[test]
    fn conversation_markdown_live_turn_repeating_stored_text_remains_exported() {
        let stored = vec![
            Message::new("s1", MessageRole::User, "hi"),
            Message::new("s1", MessageRole::Assistant, "hello"),
        ];
        let blocks = vec![
            user_block("hi", Some(stored[0].id.as_str())),
            assistant_block("hello", Some(stored[1].id.as_str())),
            user_block("hi", None),
            assistant_block("hello", None),
        ];

        let markdown = conversation_markdown(&meta(), &stored, &blocks);
        assert_eq!(
            markdown.matches("## 用户\n\nhi").count(),
            2,
            "历史用户与重复文本的实时用户都应出现：{markdown}"
        );
        assert_eq!(
            markdown.matches("## 助手\n\nhello").count(),
            2,
            "历史助手与重复文本的实时助手都应出现：{markdown}"
        );
    }

    #[test]
    fn conversation_markdown_reconciles_stored_system_message_history() {
        let stored = vec![
            Message::new("s1", MessageRole::User, "用户问题"),
            Message::new("s1", MessageRole::System, "系统提示"),
            Message::new("s1", MessageRole::Assistant, "助手回答"),
        ];
        let blocks = vec![
            user_block("用户问题", Some(stored[0].id.as_str())),
            assistant_block("系统提示", Some(stored[1].id.as_str())),
            assistant_block("助手回答", Some(stored[2].id.as_str())),
        ];

        for markdown in [
            conversation_markdown(&meta(), &stored, &blocks),
            conversation_markdown(&meta(), &stored, &[]),
        ] {
            assert_eq!(markdown.matches("用户问题").count(), 1, "{markdown}");
            assert_eq!(markdown.matches("系统提示").count(), 1, "{markdown}");
            assert_eq!(markdown.matches("助手回答").count(), 1, "{markdown}");
            let user_at = markdown.find("用户问题").expect("用户内容");
            let system_at = markdown.find("系统提示").expect("系统内容");
            let assistant_at = markdown.find("助手回答").expect("助手内容");
            assert!(
                user_at < system_at && system_at < assistant_at,
                "顺序应与存储一致：{markdown}"
            );
        }
    }

    #[test]
    fn conversation_markdown_reconciles_stored_tool_role_history() {
        let stored = vec![
            Message::new("s1", MessageRole::Tool, "工具输出文本"),
            Message::new("s1", MessageRole::Assistant, "助手回答"),
        ];
        let blocks = vec![
            assistant_block("工具输出文本", Some(stored[0].id.as_str())),
            assistant_block("助手回答", Some(stored[1].id.as_str())),
        ];

        for markdown in [
            conversation_markdown(&meta(), &stored, &blocks),
            conversation_markdown(&meta(), &stored, &[]),
        ] {
            assert_eq!(markdown.matches("工具输出文本").count(), 1, "{markdown}");
            assert_eq!(markdown.matches("助手回答").count(), 1, "{markdown}");
            assert_eq!(markdown.matches("## 助手").count(), 1, "{markdown}");
            let tool_at = markdown.find("工具输出文本").expect("工具角色内容");
            let assistant_at = markdown.find("助手回答").expect("助手内容");
            assert!(tool_at < assistant_at, "顺序应与存储一致：{markdown}");
        }
    }

    #[test]
    fn conversation_markdown_reconciles_text_tool_text_turn() {
        let tool = ToolCallView {
            id: "t1".to_string(),
            title: "查看文件".to_string(),
            kind: "read".to_string(),
            status: "completed".to_string(),
            ..ToolCallView::default()
        };
        let mut assistant = Message::new("s1", MessageRole::Assistant, "前半后半");
        assistant.tool_calls_json = Some(serde_json::to_string(&vec![tool.clone()]).unwrap());
        let stored = vec![Message::new("s1", MessageRole::User, "问题"), assistant];
        let blocks = vec![
            user_block("问题", None),
            assistant_block("前半", None),
            tool_block(tool),
            assistant_block("后半", None),
        ];

        let markdown = conversation_markdown(&meta(), &stored, &blocks);
        assert_eq!(markdown.matches("问题").count(), 1);
        assert_eq!(markdown.matches("前半后半").count(), 1);
        assert_eq!(markdown.matches("前半").count(), 1);
        assert_eq!(markdown.matches("后半").count(), 1);
        assert_eq!(markdown.matches("### 工具：查看文件").count(), 1);
        assert_eq!(markdown.matches("## 助手").count(), 1);
    }

    #[test]
    fn conversation_markdown_uses_real_stored_and_live_content() {
        let mut stored = vec![Message::new("s1", MessageRole::User, "帮我修登录")];
        let mut reply = Message::new("s1", MessageRole::Assistant, "登录走 OAuth");
        reply.tool_calls_json = Some(serde_json::to_string(&vec![tool_view()]).unwrap());
        stored.push(reply);

        let blocks = vec![
            user_block("帮我修登录", Some(stored[0].id.as_str())),
            assistant_block("登录走 OAuth", Some(stored[1].id.as_str())),
            user_block("实时追问", None),
            assistant_block("实时回答", None),
            tool_block(ToolCallView {
                title: "实时工具".to_string(),
                status: "in_progress".to_string(),
                ..ToolCallView::default()
            }),
        ];

        let markdown = conversation_markdown(&meta(), &stored, &blocks);
        assert!(
            markdown.starts_with("# 修复登录\n\n- Agent：Claude Code\n"),
            "{markdown}"
        );
        assert!(markdown.contains("- 模型：Claude Sonnet 4"));
        assert!(markdown.contains("- 项目：`/tmp/melody-profile`"));
        assert!(markdown.contains("- 导出时间：1970-01-01 00:00:00 UTC"));
        assert!(markdown.contains("## 用户\n\n帮我修登录"));
        assert!(markdown.contains("## 助手\n\n登录走 OAuth"));
        assert!(markdown.contains("### 工具：编辑 auth.rs"));
        assert!(markdown.contains("- 状态：completed"));
        assert!(markdown.contains("- 类型：edit"));
        assert!(markdown.contains("- 位置：`src/auth.rs`"));
        assert!(markdown.contains("**入参**\n\n```text\n{\"path\":\"src/auth.rs\"}\n```"));
        assert!(markdown.contains("**输出**\n\n```text\nok\n```"));
        assert!(markdown.contains("**Diff：src/auth.rs**"));
        assert!(markdown
            .contains("--- a/src/auth.rs\n+++ b/src/auth.rs\n-let token = 1;\n+let token = 2;"));
        // 实时块接在历史之后，且历史消息不重复。
        assert!(markdown.contains("## 用户\n\n实时追问"));
        assert!(markdown.contains("## 助手\n\n实时回答"));
        assert!(markdown.contains("### 工具：实时工具"));
        assert_eq!(markdown.matches("帮我修登录").count(), 1);
        assert_eq!(markdown.matches("登录走 OAuth").count(), 1);
        assert!(markdown.ends_with('\n'));
    }

    #[test]
    fn conversation_markdown_skips_already_persisted_chat_blocks() {
        let history_tool = ToolCallView {
            id: "history-tool".to_string(),
            title: "历史工具".to_string(),
            status: "completed".to_string(),
            kind: "edit".to_string(),
            ..ToolCallView::default()
        };
        let mut assistant = Message::new("s1", MessageRole::Assistant, "历史回答");
        assistant.tool_calls_json =
            Some(serde_json::to_string(&vec![history_tool.clone()]).unwrap());
        let stored = vec![Message::new("s1", MessageRole::User, "历史问题"), assistant];
        let blocks = vec![
            user_block("历史问题", Some(stored[0].id.as_str())),
            assistant_block("历史回答", Some(stored[1].id.as_str())),
            tool_block(history_tool),
            user_block("新问题", None),
            assistant_block("新回答", None),
        ];

        let markdown = conversation_markdown(&meta(), &stored, &blocks);
        assert_eq!(markdown.matches("历史问题").count(), 1);
        assert_eq!(markdown.matches("历史回答").count(), 1);
        assert_eq!(
            markdown.matches("### 工具：历史工具").count(),
            1,
            "已落库的工具卡由存储消息导出，对话流里的同名块不重复"
        );
        assert!(markdown.contains("## 用户\n\n新问题"));
        assert!(markdown.contains("## 助手\n\n新回答"));
    }

    #[test]
    fn conversation_markdown_does_not_duplicate_persisted_live_blocks_without_ids() {
        let live_tool = ToolCallView {
            id: "t-live".to_string(),
            title: "编辑 main.rs".to_string(),
            kind: "edit".to_string(),
            status: "completed".to_string(),
            ..ToolCallView::default()
        };
        let tool_before_text = ToolCallView {
            id: "t-live-2".to_string(),
            title: "读取 lib.rs".to_string(),
            kind: "read".to_string(),
            status: "completed".to_string(),
            ..ToolCallView::default()
        };
        let mut reply = Message::new("s1", MessageRole::Assistant, "刚收到的回答");
        reply.tool_calls_json = Some(serde_json::to_string(&vec![live_tool.clone()]).unwrap());
        let mut reply_second = Message::new("s1", MessageRole::Assistant, "第二个回答");
        reply_second.tool_calls_json =
            Some(serde_json::to_string(&vec![tool_before_text.clone()]).unwrap());
        let stored = vec![
            Message::new("s1", MessageRole::User, "历史问题"),
            Message::new("s1", MessageRole::Assistant, "历史回答"),
            Message::new("s1", MessageRole::User, "刚发出的问题"),
            reply,
            Message::new("s1", MessageRole::User, "第二个问题"),
            reply_second,
        ];

        // 引擎落库后不回写 message_id：实时会话里这些块仍是 None。
        let blocks = vec![
            user_block("历史问题", None),
            assistant_block("历史回答", None),
            user_block("刚发出的问题", None),
            assistant_block("刚收到的回答", None),
            tool_block(live_tool),
            user_block("第二个问题", None),
            // 工具块可能先于助手正文块出现。
            tool_block(tool_before_text),
            assistant_block("第二个回答", None),
            // 还在运行、尚未落库的一轮必须保留。
            user_block("还没落库的问题", None),
            assistant_block("还在流式的回答", None),
        ];

        let markdown = conversation_markdown(&meta(), &stored, &blocks);
        assert_eq!(markdown.matches("历史问题").count(), 1);
        assert_eq!(markdown.matches("历史回答").count(), 1);
        assert_eq!(markdown.matches("刚发出的问题").count(), 1);
        assert_eq!(markdown.matches("刚收到的回答").count(), 1);
        assert_eq!(markdown.matches("编辑 main.rs").count(), 1);
        assert_eq!(markdown.matches("第二个问题").count(), 1);
        assert_eq!(markdown.matches("第二个回答").count(), 1);
        assert_eq!(markdown.matches("读取 lib.rs").count(), 1);
        assert_eq!(markdown.matches("还没落库的问题").count(), 1);
        assert_eq!(markdown.matches("还在流式的回答").count(), 1);
    }

    #[test]
    fn conversation_markdown_reconciles_live_only_blocks_against_stored_tail() {
        let stored = vec![
            Message::new("s1", MessageRole::User, "旧问题"),
            Message::new("s1", MessageRole::Assistant, "旧回答"),
            Message::new("s1", MessageRole::User, "新问题"),
            Message::new("s1", MessageRole::Assistant, "新回答"),
        ];
        // 历史还没加载进对话流时，块只包含刚发出的尾部消息。
        let blocks = vec![user_block("新问题", None), assistant_block("新回答", None)];

        let markdown = conversation_markdown(&meta(), &stored, &blocks);
        assert_eq!(markdown.matches("旧问题").count(), 1);
        assert_eq!(markdown.matches("旧回答").count(), 1);
        assert_eq!(markdown.matches("新问题").count(), 1);
        assert_eq!(markdown.matches("新回答").count(), 1);
    }

    #[test]
    fn conversation_markdown_falls_back_to_blocks_without_stored_history() {
        let blocks = vec![
            user_block("只有实时", None),
            assistant_block("实时回答", None),
        ];
        let markdown = conversation_markdown(
            &ExportMeta {
                title: "未命名",
                agent: "melody",
                model: None,
                project: None,
                exported_at_ms: 0,
            },
            &[],
            &blocks,
        );
        assert!(markdown.contains("# 未命名"));
        assert!(markdown.contains("- Agent：melody"));
        assert!(!markdown.contains("- 模型："));
        assert!(!markdown.contains("- 项目："));
        assert!(markdown.contains("## 用户\n\n只有实时"));
        assert!(markdown.contains("## 助手\n\n实时回答"));
    }

    #[test]
    fn write_export_creates_directory_and_avoids_overwriting() {
        let temp = tempfile::tempdir().expect("临时目录");
        let dir = temp.path().join("exports");
        let first = write_export(&dir, "note.md", "第一份").expect("第一次写入");
        assert_eq!(first, dir.join("note.md"));
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "第一份");
        let second = write_export(&dir, "note.md", "第二份").expect("第二次写入");
        assert_eq!(second, dir.join("note-2.md"));
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "第二份");
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "第一份");
    }

    #[test]
    fn export_dir_prefers_downloads_and_falls_back_to_config() {
        let temp = tempfile::tempdir().expect("临时目录");
        let config_root = temp.path().join("config");
        let home = temp.path().join("home");
        assert_eq!(
            export_dir_for(&config_root, Some(&home)),
            config_root.join("exports")
        );
        std::fs::create_dir_all(home.join("Downloads")).unwrap();
        assert_eq!(
            export_dir_for(&config_root, Some(&home)),
            home.join("Downloads")
        );
        assert_eq!(
            export_dir_for(&config_root, None),
            config_root.join("exports")
        );
    }

    #[test]
    fn loads_stored_messages_from_workbench_db() {
        use agents_db::{Session, SessionRepo, Workspace, WorkspaceRepo};

        let temp = tempfile::tempdir().expect("临时目录");
        let config_root = temp.path();
        let db = handoff::open_workbench_db(&workbench_db_path(config_root)).expect("打开库");
        let workspace = Workspace::new("find-test", "/tmp/find-test");
        WorkspaceRepo::new(db.clone())
            .insert(&workspace)
            .expect("写入工作区");
        let session = Session::new(&workspace.id, "workbench", "导出测试");
        let other = Session::new(&workspace.id, "workbench", "别的会话");
        let sessions = SessionRepo::new(db.clone());
        sessions.insert(&session).expect("写入会话");
        sessions.insert(&other).expect("写入其他会话");
        let repo = agents_db::MessageRepo::new(db);
        repo.insert(&Message::new(&session.id, MessageRole::User, "问题"))
            .expect("写入用户消息");
        repo.insert(&Message::new(&session.id, MessageRole::Assistant, "回答"))
            .expect("写入助手消息");
        repo.insert(&Message::new(&other.id, MessageRole::User, "别的会话"))
            .expect("写入其他会话消息");

        let messages = load_stored_messages(config_root, &session.id).expect("读取历史");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].role, MessageRole::User);
        assert_eq!(messages[0].content_md, "问题");
        assert_eq!(messages[1].role, MessageRole::Assistant);
        assert_eq!(messages[1].content_md, "回答");
    }

    #[test]
    fn fenced_uses_longer_fence_when_content_has_backticks() {
        let fenced = fenced("```\ncode\n```", "md");
        assert!(fenced.starts_with("````md\n"), "{fenced}");
        assert!(fenced.ends_with("\n````"), "{fenced}");
    }
}
