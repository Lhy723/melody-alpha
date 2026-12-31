//! Swarm 多代理协同数据模型、Markdown 引用解析与概览推导。
//!
//! 1:1 对齐 Kettu `src/shared/swarm.ts` 的纯数据层与推导规则，无 I/O 与 UI 依赖，
//! 供 `agents-db`、`melody-engine` 与 `melody-app` 共用。

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

/// 默认共享消息板频道名称。
pub const DEFAULT_SWARM_CHANNEL: &str = "general";

const PREVIEW_MAX_CHARS: usize = 120;

/// Swarm 成员语义角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SwarmMemberRole {
    /// 协调者（根会话）。
    Coordinator,
    /// 普通执行成员。
    Worker,
    /// 校验成员。
    Verifier,
    /// 监控成员。
    Monitor,
}

impl SwarmMemberRole {
    /// 稳定字符串表示（写库 / 日志 / 前端共用）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Coordinator => "coordinator",
            Self::Worker => "worker",
            Self::Verifier => "verifier",
            Self::Monitor => "monitor",
        }
    }

    /// 从存储字符串恢复，未知值回退为 `Worker`。
    pub fn from_db(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "coordinator" => Self::Coordinator,
            "verifier" => Self::Verifier,
            "monitor" => Self::Monitor,
            _ => Self::Worker,
        }
    }
}

/// Swarm 成员运行态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SwarmMemberState {
    /// 正在执行。
    Working,
    /// 等待唤醒 / 消息。
    Waiting,
    /// 已停止（未加载）。
    Stopped,
    /// 已永久移除。
    Killed,
}

impl SwarmMemberState {
    /// 稳定字符串表示。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Waiting => "waiting",
            Self::Stopped => "stopped",
            Self::Killed => "killed",
        }
    }

    /// 从存储字符串恢复，未知值回退为 `Stopped`。
    pub fn from_db(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "working" | "running" => Self::Working,
            "waiting" | "idle" | "queued" | "pending" => Self::Waiting,
            "killed" | "removed" => Self::Killed,
            _ => Self::Stopped,
        }
    }
}

/// Swarm 成员工作区隔离模式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SwarmWorkspaceMode {
    /// 继承主会话工作区。
    #[default]
    Inherit,
    /// 共享仓库存储的独立工作副本。
    Share,
    /// 完全隔离分支克隆。
    Branch,
}

impl SwarmWorkspaceMode {
    /// 稳定字符串表示。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inherit => "inherit",
            Self::Share => "share",
            Self::Branch => "branch",
        }
    }

    /// 规范化工作区模式，非法或缺失值回落为 `Inherit`。
    pub fn normalize(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "share" => Self::Share,
            "branch" => Self::Branch,
            _ => Self::Inherit,
        }
    }
}

/// 共享消息板帖子语义类型。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SwarmPostKind {
    /// 任务简报。
    Brief,
    /// 完成汇报。
    Done,
    /// 阻塞告警。
    Stall,
    /// 普通讨论。
    #[default]
    Normal,
}

impl SwarmPostKind {
    /// 稳定字符串表示。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Brief => "brief",
            Self::Done => "done",
            Self::Stall => "stall",
            Self::Normal => "normal",
        }
    }

    /// 从存储字符串恢复，未知值回退为 `Normal`。
    pub fn from_db(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "brief" => Self::Brief,
            "done" => Self::Done,
            "stall" | "stalled" => Self::Stall,
            _ => Self::Normal,
        }
    }
}

/// Swarm 整体状态。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SwarmStatus {
    /// 有成员正在工作。
    Active,
    /// 空闲等待。
    #[default]
    Idle,
    /// 所有成员已完成或已移除。
    Done,
}

impl SwarmStatus {
    /// 稳定字符串表示。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Idle => "idle",
            Self::Done => "done",
        }
    }

    /// 从存储字符串恢复。
    pub fn from_db(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "active" | "working" => Self::Active,
            "done" | "completed" => Self::Done,
            _ => Self::Idle,
        }
    }
}

/// Swarm 快照数据来源。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwarmSource {
    /// 只读观测磁盘 `.system_generated/swarm/`。
    Disk,
    /// 无盘场景下由 ACP 工具调用合成。
    AcpFallback,
    /// Melody 原生持久化消息板（SQLite / 委派桥接）。
    #[default]
    Local,
}

impl SwarmSource {
    /// 稳定字符串表示。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disk => "disk",
            Self::AcpFallback => "acp_fallback",
            Self::Local => "local",
        }
    }

    /// 从存储字符串恢复。
    pub fn from_db(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "disk" => Self::Disk,
            "acp_fallback" => Self::AcpFallback,
            _ => Self::Local,
        }
    }
}

/// Swarm 成员语义色板键（Coordinator 固定蓝色，Worker 按加入顺序循环）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SwarmMemberColorKey {
    Blue,
    Purple,
    Green,
    Cyan,
    Pink,
}

/// 非协调者成员默认配色循环。
pub const SWARM_WORKER_COLOR_KEYS: [SwarmMemberColorKey; 4] = [
    SwarmMemberColorKey::Purple,
    SwarmMemberColorKey::Green,
    SwarmMemberColorKey::Cyan,
    SwarmMemberColorKey::Pink,
];

/// 为成员分配确定性的色板键。
pub fn member_color_key(role: SwarmMemberRole, worker_index: usize) -> SwarmMemberColorKey {
    if role == SwarmMemberRole::Coordinator {
        SwarmMemberColorKey::Blue
    } else {
        SWARM_WORKER_COLOR_KEYS[worker_index % SWARM_WORKER_COLOR_KEYS.len()]
    }
}

/// Swarm 单个成员状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwarmMember {
    /// 消息板上的唯一成员名。
    pub name: String,
    /// 底层 Harness 原始会话 ID。
    pub conversation_id: String,
    /// 映射到内部会话 ID（如已发现/登记）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// 成员角色。
    pub role: SwarmMemberRole,
    /// 当前运行态。
    pub state: SwarmMemberState,
    /// 是否因配额 / 限流暂停。
    #[serde(default)]
    pub quota_paused: bool,
    /// 模型名称。
    #[serde(default)]
    pub model: Option<String>,
    /// 工作区隔离模式。
    #[serde(default)]
    pub workspace_mode: SwarmWorkspaceMode,
    /// 订阅或活跃频道列表。
    #[serde(default)]
    pub channels: Vec<String>,
    /// 已读最大帖子序号。
    #[serde(default)]
    pub last_read_seq: i64,
    /// 发出的最大帖子序号。
    #[serde(default)]
    pub last_post_seq: i64,
    /// 当前职责摘要。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

/// 共享消息板单条帖子。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwarmPost {
    /// 严格递增序号（从 1 开始）。
    pub seq: i64,
    /// 发帖成员名。
    pub agent: String,
    /// 原始 Markdown 正文。
    pub text: String,
    /// 时间戳字符串（ISO 或底层原始格式）。
    pub time: String,
    /// 语义分类。
    pub kind: SwarmPostKind,
    /// 所属频道（缺省 `general`）。
    pub channel: String,
    /// `@mention` 目标列表（去掉引导 `@`，保留 `all`/`name`/`#channel`，去重保序）。
    #[serde(default)]
    pub mentions: Vec<String>,
    /// `#seq` 引用序号列表（正整数，去重保序）。
    #[serde(default)]
    pub refs: Vec<i64>,
}

/// 概览中的单个工作流分组。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwarmWorkstream {
    /// 工作流唯一 ID。
    pub id: String,
    /// 工作流标题。
    pub title: String,
    /// 可选阶段目标。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    /// 归属成员列表。
    #[serde(default)]
    pub members: Vec<String>,
    /// 已完成成员数。
    pub done_count: usize,
    /// 成员总数。
    pub total_count: usize,
    /// `pending` / `active` / `done`。
    pub status: String,
}

/// Swarm 顶部进度概览。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwarmOverview {
    /// 可选总体目标。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    /// 已完成成员数。
    pub done_count: usize,
    /// 计入进度的成员总数。
    pub total_count: usize,
    /// 工作流分组列表。
    #[serde(default)]
    pub streams: Vec<SwarmWorkstream>,
}

/// 挂载在根 Coordinator 会话上的完整 Swarm 快照。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwarmSnapshot {
    /// Swarm 唯一标识（通常等于 Coordinator 会话 ID）。
    pub swarm_id: String,
    /// Swarm 标题。
    pub title: String,
    /// 整体运行状态。
    pub status: SwarmStatus,
    /// 创建时间（ISO 或字符串）。
    #[serde(default)]
    pub created_at: Option<String>,
    /// 数据来源。
    pub source: SwarmSource,
    /// 成员列表（协调者优先）。
    #[serde(default)]
    pub members: Vec<SwarmMember>,
    /// 按 `seq` 升序排列的消息板帖子。
    #[serde(default)]
    pub posts: Vec<SwarmPost>,
    /// 所有出现或订阅的频道（去重保序）。
    #[serde(default)]
    pub channels: Vec<String>,
    /// 进度概览。
    #[serde(default)]
    pub overview: SwarmOverview,
}

/// 顶栏徽标与 Live Dock 使用的轻量摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwarmBadgeSummary {
    /// Swarm 标题。
    pub title: String,
    /// 当前处于 `Working` 状态的成员数。
    pub active_count: usize,
    /// 非 `Killed` 成员总数。
    pub total_count: usize,
    /// 消息板总帖子数。
    pub post_count: usize,
    /// 待用户审批/提问数量。
    pub waiting_approval_count: usize,
    /// 最新帖子预览。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_post_seq: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_post_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_post_preview: Option<String>,
}

/// 显式概览文件输入（兼容 `plan.json` / `overview.json` / `pane.json`）。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SwarmExplicitOverview {
    /// 字符串目标或 `{ title, line }` 对象。
    #[serde(default)]
    pub goal: Option<serde_json::Value>,
    /// 成员名 -> 职责描述。
    #[serde(default)]
    pub tasks: Option<BTreeMap<String, String>>,
    /// 显式分组（`plan.json` 的 `threads`）。
    #[serde(default)]
    pub threads: Option<Vec<SwarmExplicitGroup>>,
    /// 显式分组（`overview.json` 的 `streams`）。
    #[serde(default)]
    pub streams: Option<Vec<SwarmExplicitGroup>>,
}

/// 显式工作流分组定义。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SwarmExplicitGroup {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub goal: Option<String>,
    #[serde(default)]
    pub members: Option<Vec<String>>,
    #[serde(default)]
    pub tasks: Option<Vec<String>>,
}

/// 根据成员名与可选显式角色字段推导统一角色。
pub fn infer_swarm_member_role(name: &str, explicit_role: Option<&str>) -> SwarmMemberRole {
    if let Some(raw) = explicit_role {
        let lower = raw.trim().to_ascii_lowercase();
        match lower.as_str() {
            "coordinator" => return SwarmMemberRole::Coordinator,
            "verifier" => return SwarmMemberRole::Verifier,
            "monitor" => return SwarmMemberRole::Monitor,
            _ => {}
        }
    }
    let normalized = name.trim().to_ascii_lowercase();
    if normalized == "coordinator"
        || normalized
            .strip_prefix("coordinator")
            .is_some_and(is_numeric_suffix)
    {
        return SwarmMemberRole::Coordinator;
    }
    if normalized == "verifier" || has_role_segment(&normalized, "verifier") {
        return SwarmMemberRole::Verifier;
    }
    if normalized == "monitor"
        || normalized.starts_with("monitor-")
        || normalized.starts_with("monitor_")
        || has_role_segment(&normalized, "monitor")
    {
        return SwarmMemberRole::Monitor;
    }
    SwarmMemberRole::Worker
}

fn is_numeric_suffix(rest: &str) -> bool {
    let Some(digits) = rest.strip_prefix('-').or_else(|| rest.strip_prefix('_')) else {
        return false;
    };
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn has_role_segment(normalized: &str, role: &str) -> bool {
    if let Some(pos) = normalized.find(role) {
        let before_ok = pos == 0 || matches!(normalized.as_bytes()[pos - 1], b'-' | b'_');
        let after = &normalized[pos + role.len()..];
        let after_ok = after.is_empty() || is_numeric_suffix(after);
        return before_ok && after_ok;
    }
    false
}

/// 剥离 Markdown 围栏代码块与行内代码，保留换行与空格边界，防止误解析。
pub fn strip_markdown_code(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = Vec::new();
    let mut fence: Option<(u8, usize)> = None;

    for line in normalized.split('\n') {
        if let Some((fch, flen)) = fence {
            let trimmed = line.trim_start_matches(' ');
            let leading = line.len() - trimmed.len();
            if leading <= 3 {
                let run = trimmed.bytes().take_while(|b| *b == fch).count();
                if run >= flen && trimmed[run..].trim().is_empty() {
                    fence = None;
                }
            }
            out.push(String::new());
            continue;
        }
        let trimmed = line.trim_start_matches(' ');
        let leading = line.len() - trimmed.len();
        if leading <= 3 {
            let first = trimmed.bytes().next().unwrap_or(0);
            if first == b'`' || first == b'~' {
                let run = trimmed.bytes().take_while(|b| *b == first).count();
                let info = &trimmed[run..];
                if run >= 3 && !(first == b'`' && info.contains('`')) {
                    fence = Some((first, run));
                    out.push(String::new());
                    continue;
                }
            }
        }
        out.push(strip_inline_code(line));
    }
    out.join("\n")
}

fn strip_inline_code(line: &str) -> String {
    if !line.contains('`') {
        return line.to_string();
    }
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'`' {
            let ch = line[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        let mut ticks = 1;
        while i + ticks < bytes.len() && bytes[i + ticks] == b'`' {
            ticks += 1;
        }
        // Find matching run of exact length `ticks`.
        let mut j = i + ticks;
        let mut close = None;
        while j < bytes.len() {
            if bytes[j] != b'`' {
                j += 1;
                continue;
            }
            let mut len = 1;
            while j + len < bytes.len() && bytes[j + len] == b'`' {
                len += 1;
            }
            if len == ticks {
                close = Some(j);
                break;
            }
            j += len;
        }
        if let Some(end) = close {
            out.push(' ');
            i = end + ticks;
        } else {
            out.push_str(&line[i..i + ticks]);
            i += ticks;
        }
    }
    out
}

fn is_mention_prev_blocked(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-')
}

fn is_mention_body(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

/// 解析正文中的 `@mention` 目标（忽略代码块、邮箱和 `@scope/pkg`），去重保序返回小写标识。
pub fn parse_swarm_mentions(text: &str) -> Vec<String> {
    if !text.contains('@') {
        return Vec::new();
    }
    let cleaned = strip_markdown_code(text);
    let bytes = cleaned.as_bytes();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'@' {
            i += 1;
            continue;
        }
        if i > 0 && is_mention_prev_blocked(bytes[i - 1]) {
            i += 1;
            continue;
        }
        let mut start = i + 1;
        let has_hash = start < bytes.len() && bytes[start] == b'#';
        if has_hash {
            start += 1;
        }
        if start >= bytes.len() || !bytes[start].is_ascii_alphanumeric() {
            i += 1;
            continue;
        }
        let mut end = start;
        while end < bytes.len() && is_mention_body(bytes[end]) && end - start < 64 {
            end += 1;
        }
        if end < bytes.len() && (bytes[end] == b'/' || is_mention_body(bytes[end])) {
            i = end;
            continue;
        }
        let raw_start = if has_hash { start - 1 } else { start };
        let token = cleaned[raw_start..end].to_ascii_lowercase();
        if seen.insert(token.clone()) {
            out.push(token);
        }
        i = end;
    }
    out
}

fn is_ref_prev_blocked(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'&' | b'#' | b'/' | b'@')
}

/// 解析正文中的 `#seq` 引用序号（忽略代码块、HTML 实体、`@#channel` 和 hex 颜色），去重保序。
pub fn parse_swarm_refs(text: &str) -> Vec<i64> {
    if !text.contains('#') {
        return Vec::new();
    }
    let cleaned = strip_markdown_code(text);
    let bytes = cleaned.as_bytes();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'#' {
            i += 1;
            continue;
        }
        if i > 0 && is_ref_prev_blocked(bytes[i - 1]) {
            i += 1;
            continue;
        }
        let start = i + 1;
        if start >= bytes.len() || !bytes[start].is_ascii_digit() || bytes[start] == b'0' {
            i += 1;
            continue;
        }
        let mut end = start;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        if end - start > 7 {
            i = end;
            continue;
        }
        if end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
            i = end;
            continue;
        }
        if let Ok(seq) = cleaned[start..end].parse::<i64>() {
            if seq > 0 && seen.insert(seq) {
                out.push(seq);
            }
        }
        i = end;
    }
    out
}

/// 判定帖子语义类型：显式 `brief`/`done`/`stall` 优先，否则按 `[done]` / `[stall]` 标记推断。
pub fn infer_swarm_post_kind(text: &str, explicit_kind: Option<&str>) -> SwarmPostKind {
    if let Some(raw) = explicit_kind {
        match raw.trim().to_ascii_lowercase().as_str() {
            "brief" => return SwarmPostKind::Brief,
            "done" => return SwarmPostKind::Done,
            "stall" | "stalled" => return SwarmPostKind::Stall,
            _ => {}
        }
    }
    let cleaned = strip_markdown_code(text).to_ascii_lowercase();
    let done_pos = cleaned.find("[done]");
    let stall_pos = cleaned
        .find("[stalled]")
        .into_iter()
        .chain(cleaned.find("[stall]"))
        .min();
    match (done_pos, stall_pos) {
        (Some(d), Some(s)) => {
            if d <= s {
                SwarmPostKind::Done
            } else {
                SwarmPostKind::Stall
            }
        }
        (Some(_), None) => SwarmPostKind::Done,
        (None, Some(_)) => SwarmPostKind::Stall,
        (None, None) => SwarmPostKind::Normal,
    }
}

fn format_explicit_goal(goal: Option<&serde_json::Value>) -> Option<String> {
    let val = goal?;
    if let Some(s) = val.as_str() {
        let t = s.trim();
        return (!t.is_empty()).then(|| t.to_string());
    }
    let obj = val.as_object()?;
    let title = obj
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    let line = obj
        .get("line")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    match (!title.is_empty(), !line.is_empty()) {
        (true, true) => Some(format!("{title} — {line}")),
        (true, false) => Some(title.to_string()),
        (false, true) => Some(line.to_string()),
        (false, false) => None,
    }
}

fn build_done_member_set(members: &[SwarmMember], posts: &[SwarmPost]) -> HashSet<String> {
    let by_name: HashMap<&str, &SwarmMember> =
        members.iter().map(|m| (m.name.as_str(), m)).collect();
    let mut sorted: Vec<&SwarmPost> = posts.iter().collect();
    sorted.sort_by_key(|p| p.seq);
    let mut latest: HashMap<&str, SwarmPostKind> = HashMap::new();
    for post in sorted {
        if post.kind == SwarmPostKind::Done || post.kind == SwarmPostKind::Stall {
            latest.insert(post.agent.as_str(), post.kind);
        }
    }
    let mut done = HashSet::new();
    for (name, kind) in latest {
        if kind != SwarmPostKind::Done {
            continue;
        }
        if by_name
            .get(name)
            .is_some_and(|m| m.state == SwarmMemberState::Working)
        {
            continue;
        }
        done.insert(name.to_string());
    }
    done
}

fn build_workstream(
    id: String,
    title: String,
    member_names: Vec<String>,
    by_name: &HashMap<&str, &SwarmMember>,
    done_set: &HashSet<String>,
    goal: Option<String>,
) -> SwarmWorkstream {
    let mut seen = HashSet::new();
    let mut unique = Vec::new();
    for raw in member_names {
        let name = raw.trim();
        if !name.is_empty() && seen.insert(name.to_string()) {
            unique.push(name.to_string());
        }
    }
    let mut done_count = 0usize;
    let mut any_working = false;
    let mut any_posted = false;
    let mut all_killed = !unique.is_empty();
    for name in &unique {
        if done_set.contains(name) {
            done_count += 1;
        }
        if let Some(m) = by_name.get(name.as_str()) {
            if m.state == SwarmMemberState::Working {
                any_working = true;
            }
            if m.last_post_seq > 0 {
                any_posted = true;
            }
            if m.state != SwarmMemberState::Killed {
                all_killed = false;
            }
        } else {
            all_killed = false;
        }
    }
    let total_count = unique.len();
    let effective_done = if all_killed { total_count } else { done_count };
    let status = if total_count > 0 && (effective_done >= total_count || all_killed) {
        "done"
    } else if any_working || done_count > 0 || any_posted {
        "active"
    } else {
        "pending"
    };
    SwarmWorkstream {
        id,
        title,
        goal,
        members: unique,
        done_count: effective_done,
        total_count,
        status: status.to_string(),
    }
}

fn split_shard_base(name: &str) -> Option<&str> {
    let pos = name.rfind('-')?;
    let suffix = &name[pos + 1..];
    if pos > 0
        && !suffix.is_empty()
        && !suffix.starts_with('0')
        && suffix.bytes().all(|b| b.is_ascii_digit())
    {
        Some(&name[..pos])
    } else {
        None
    }
}

/// 从成员列表、帖子流与可选显式概览推导 `SwarmOverview`。
pub fn derive_swarm_overview(
    members: &[SwarmMember],
    posts: &[SwarmPost],
    explicit: Option<&SwarmExplicitOverview>,
) -> SwarmOverview {
    let by_name: HashMap<&str, &SwarmMember> =
        members.iter().map(|m| (m.name.as_str(), m)).collect();
    let done_set = build_done_member_set(members, posts);
    let workers: Vec<&SwarmMember> = members
        .iter()
        .filter(|m| m.role != SwarmMemberRole::Coordinator)
        .collect();
    let counted: Vec<&SwarmMember> = workers
        .iter()
        .copied()
        .filter(|m| m.state != SwarmMemberState::Killed || done_set.contains(&m.name))
        .collect();
    let effective = if counted.is_empty() {
        &workers
    } else {
        &counted
    };
    let goal = explicit.and_then(|e| format_explicit_goal(e.goal.as_ref()));
    let explicit_groups = explicit.and_then(|e| {
        if e.streams.as_ref().is_some_and(|s| !s.is_empty()) {
            e.streams.as_deref()
        } else if e.threads.as_ref().is_some_and(|t| !t.is_empty()) {
            e.threads.as_deref()
        } else {
            None
        }
    });

    let mut streams = Vec::new();
    if let Some(groups) = explicit_groups {
        let mut covered = HashSet::new();
        for (idx, group) in groups.iter().enumerate() {
            let members_list: Vec<String> = group
                .members
                .as_ref()
                .or(group.tasks.as_ref())
                .into_iter()
                .flatten()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            for m in &members_list {
                covered.insert(m.clone());
            }
            let id = group
                .id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("stream-{}", idx + 1));
            let title = group
                .title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| id.clone());
            let stream_goal = group
                .goal
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            streams.push(build_workstream(
                id,
                title,
                members_list,
                &by_name,
                &done_set,
                stream_goal,
            ));
        }
        let extras: Vec<String> = effective
            .iter()
            .filter(|m| !covered.contains(&m.name))
            .map(|m| m.name.clone())
            .collect();
        if !extras.is_empty() {
            streams.push(build_workstream(
                "other".to_string(),
                "Other".to_string(),
                extras,
                &by_name,
                &done_set,
                None,
            ));
        }
    } else {
        let mut shard_counts: HashMap<&str, usize> = HashMap::new();
        for w in effective {
            if let Some(base) = split_shard_base(&w.name) {
                *shard_counts.entry(base).or_default() += 1;
            }
        }
        let mut order: Vec<String> = Vec::new();
        let mut buckets: HashMap<String, (String, Vec<String>)> = HashMap::new();
        for w in effective {
            let base =
                split_shard_base(&w.name).filter(|b| shard_counts.get(b).copied().unwrap_or(0) > 1);
            let key = base.unwrap_or(&w.name).to_string();
            let title = if let Some(b) = base {
                b.to_string()
            } else {
                explicit
                    .and_then(|e| e.tasks.as_ref())
                    .and_then(|t| t.get(&w.name))
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        w.summary
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    })
                    .unwrap_or(&w.name)
                    .to_string()
            };
            if let Some(entry) = buckets.get_mut(&key) {
                entry.1.push(w.name.clone());
            } else {
                order.push(key.clone());
                buckets.insert(key, (title, vec![w.name.clone()]));
            }
        }
        for id in order {
            if let Some((title, list)) = buckets.remove(&id) {
                streams.push(build_workstream(id, title, list, &by_name, &done_set, None));
            }
        }
    }

    let mut tracked = HashSet::new();
    let mut stream_done = HashSet::new();
    for s in &streams {
        for m in &s.members {
            tracked.insert(m.clone());
            if s.status == "done" {
                stream_done.insert(m.clone());
            }
        }
    }
    if tracked.is_empty() {
        for w in effective {
            tracked.insert(w.name.clone());
        }
    }
    let done_count = tracked
        .iter()
        .filter(|name| done_set.contains(*name) || stream_done.contains(*name))
        .count();

    SwarmOverview {
        goal,
        done_count,
        total_count: tracked.len(),
        streams,
    }
}

fn all_workers_killed(members: &[SwarmMember]) -> bool {
    let mut saw_worker = false;
    for m in members {
        if m.role != SwarmMemberRole::Coordinator {
            saw_worker = true;
            if m.state != SwarmMemberState::Killed {
                return false;
            }
        }
    }
    saw_worker
}

/// 推导 Swarm 整体运行态。
pub fn derive_swarm_status(
    members: &[SwarmMember],
    overview: &SwarmOverview,
    post_count: usize,
) -> SwarmStatus {
    if all_workers_killed(members) {
        return SwarmStatus::Done;
    }
    if members.iter().any(|m| m.state == SwarmMemberState::Working) {
        return SwarmStatus::Active;
    }
    if overview.total_count > 0 && overview.done_count >= overview.total_count {
        return SwarmStatus::Done;
    }
    if !overview.streams.is_empty() && overview.streams.iter().all(|s| s.status == "done") {
        return SwarmStatus::Done;
    }
    if members.is_empty() && post_count == 0 {
        return SwarmStatus::Idle;
    }
    SwarmStatus::Idle
}

/// 收集并去重频道列表（保证 `general` 仅在出现或空集时按序存在）。
pub fn collect_swarm_channels(members: &[SwarmMember], posts: &[SwarmPost]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for p in posts {
        let ch = if p.channel.trim().is_empty() {
            DEFAULT_SWARM_CHANNEL
        } else {
            p.channel.trim()
        };
        if seen.insert(ch.to_string()) {
            out.push(ch.to_string());
        }
    }
    for m in members {
        for raw in &m.channels {
            let ch = raw.trim();
            if !ch.is_empty() && seen.insert(ch.to_string()) {
                out.push(ch.to_string());
            }
        }
    }
    if out.is_empty() {
        out.push(DEFAULT_SWARM_CHANNEL.to_string());
    }
    out
}

fn format_post_preview(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = collapsed.chars().collect();
    if chars.len() <= PREVIEW_MAX_CHARS {
        collapsed
    } else {
        let prefix: String = chars[..PREVIEW_MAX_CHARS].iter().collect();
        format!("{}…", prefix.trim_end())
    }
}

/// 从完整快照推导轻量顶栏徽标摘要。
pub fn derive_swarm_badge_summary(
    snapshot: &SwarmSnapshot,
    waiting_approval_count: usize,
) -> SwarmBadgeSummary {
    let ended_by_kill = all_workers_killed(&snapshot.members);
    let mut active_count = 0usize;
    let mut total_count = 0usize;
    for m in &snapshot.members {
        if m.state == SwarmMemberState::Killed {
            continue;
        }
        total_count += 1;
        if m.state == SwarmMemberState::Working
            && !(ended_by_kill && m.role == SwarmMemberRole::Coordinator)
        {
            active_count += 1;
        }
    }
    let latest = snapshot.posts.iter().max_by_key(|p| p.seq);
    SwarmBadgeSummary {
        title: snapshot.title.clone(),
        active_count,
        total_count,
        post_count: snapshot.posts.len(),
        waiting_approval_count,
        latest_post_seq: latest.map(|p| p.seq),
        latest_post_agent: latest.map(|p| p.agent.clone()),
        latest_post_preview: latest.map(|p| format_post_preview(&p.text)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_member(name: &str, role: SwarmMemberRole, state: SwarmMemberState) -> SwarmMember {
        SwarmMember {
            name: name.to_string(),
            conversation_id: format!("conv-{name}"),
            session_id: None,
            role,
            state,
            quota_paused: false,
            model: None,
            workspace_mode: SwarmWorkspaceMode::Inherit,
            channels: vec![DEFAULT_SWARM_CHANNEL.to_string()],
            last_read_seq: 0,
            last_post_seq: 0,
            summary: None,
        }
    }

    #[test]
    fn parses_mentions_and_refs_ignoring_code_and_emails() {
        let text = "请 @Alice 和 @#backend 看 #3，不要误伤 `code @Bob #9` 或 test@example.com 以及 @scope/pkg 和 #ff00aa\n```\n@InFence #12\n```\n补充 @all #3 #10。";
        assert_eq!(parse_swarm_mentions(text), vec!["alice", "#backend", "all"]);
        assert_eq!(parse_swarm_refs(text), vec![3, 10]);
    }

    #[test]
    fn infers_roles_and_post_kinds() {
        assert_eq!(
            infer_swarm_member_role("coordinator", None),
            SwarmMemberRole::Coordinator
        );
        assert_eq!(
            infer_swarm_member_role("ui-verifier-1", None),
            SwarmMemberRole::Verifier
        );
        assert_eq!(
            infer_swarm_member_role("monitor", None),
            SwarmMemberRole::Monitor
        );
        assert_eq!(
            infer_swarm_member_role("worker-a", None),
            SwarmMemberRole::Worker
        );
        assert_eq!(
            infer_swarm_post_kind("`[done]` in code only", None),
            SwarmPostKind::Normal
        );
        assert_eq!(
            infer_swarm_post_kind("all tests green [done]", None),
            SwarmPostKind::Done
        );
        assert_eq!(
            infer_swarm_post_kind("blocked on API [stalled]", None),
            SwarmPostKind::Stall
        );
        assert_eq!(
            infer_swarm_post_kind("normal body", Some("brief")),
            SwarmPostKind::Brief
        );
    }

    #[test]
    fn derives_shard_overview_status_and_badge() {
        let members = vec![
            mk_member(
                "coordinator",
                SwarmMemberRole::Coordinator,
                SwarmMemberState::Waiting,
            ),
            mk_member(
                "worker-1",
                SwarmMemberRole::Worker,
                SwarmMemberState::Waiting,
            ),
            mk_member(
                "worker-2",
                SwarmMemberRole::Worker,
                SwarmMemberState::Waiting,
            ),
        ];
        let posts = vec![
            SwarmPost {
                seq: 1,
                agent: "worker-1".to_string(),
                text: "part 1 [done]".to_string(),
                time: "2027-01-01T00:00:00Z".to_string(),
                kind: SwarmPostKind::Done,
                channel: DEFAULT_SWARM_CHANNEL.to_string(),
                mentions: Vec::new(),
                refs: Vec::new(),
            },
            SwarmPost {
                seq: 2,
                agent: "worker-2".to_string(),
                text: "part 2 [done]".to_string(),
                time: "2027-01-01T00:01:00Z".to_string(),
                kind: SwarmPostKind::Done,
                channel: DEFAULT_SWARM_CHANNEL.to_string(),
                mentions: vec!["coordinator".to_string()],
                refs: vec![1],
            },
        ];
        let overview = derive_swarm_overview(&members, &posts, None);
        assert_eq!(overview.streams.len(), 1);
        assert_eq!(overview.streams[0].title, "worker");
        assert_eq!(overview.done_count, 2);
        assert_eq!(overview.total_count, 2);
        assert_eq!(
            derive_swarm_status(&members, &overview, posts.len()),
            SwarmStatus::Done
        );

        let snap = SwarmSnapshot {
            swarm_id: "s1".to_string(),
            title: "对齐 Swarm".to_string(),
            status: SwarmStatus::Done,
            created_at: None,
            source: SwarmSource::Local,
            members,
            posts,
            channels: vec![DEFAULT_SWARM_CHANNEL.to_string()],
            overview,
        };
        let badge = derive_swarm_badge_summary(&snap, 1);
        assert_eq!(badge.active_count, 0);
        assert_eq!(badge.total_count, 3);
        assert_eq!(badge.post_count, 2);
        assert_eq!(badge.waiting_approval_count, 1);
        assert_eq!(badge.latest_post_seq, Some(2));
    }
}
