//! 引擎对外的命令、事件与视图数据。
//!
//! 视图结构刻意保持「可直接渲染」：工具卡片、审批卡片、计划条目都已经是扁平化、
//! 带字符串枚举的形态，UI 不需要再理解 ACP 协议细节，也不需要跨线程持有原始 JSON。

use std::path::PathBuf;

pub use agents_acp::protocol::{Question, QuestionAction, QuestionAnswer, QuestionOption};
use agents_acp::{
    AgentPreset, ForkMethod as AcpForkMethod, ForkOutcome as AcpForkOutcome, PermissionOption,
    PermissionOptionKind, PermissionRequest, PromptPart, RpcId, SteerOutcome as AcpSteerOutcome,
    ToolCall, ToolCallContent, ToolCallUpdate, Usage,
};
pub use agents_acp::{McpServerConfig, McpTransport};
use agents_db::SessionStatus;
use serde::{Deserialize, Serialize};

/// 单段预览（工具入参/输出、diff 单侧）的最大字符数。
///
/// ACP 的 `rawInput` / `rawOutput` 经常带上整个文件内容，原样塞进 UI 会把一帧的
/// 布局成本推到几十毫秒；8 KiB 足够看清一次写文件/一次命令的全部要点。
pub const PREVIEW_LIMIT: usize = 8 * 1024;

/// 按字符边界截断到 [`PREVIEW_LIMIT`]，超出时补一行说明。
pub fn cap_preview(text: &str) -> String {
    if text.len() <= PREVIEW_LIMIT {
        return text.to_string();
    }
    let mut end = PREVIEW_LIMIT;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut capped = String::with_capacity(end + 24);
    capped.push_str(&text[..end]);
    capped.push_str("\n…（预览已截断）");
    capped
}

fn preview_json(value: &serde_json::Value) -> String {
    cap_preview(&serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string()))
}

// ── Agent 列表 ─────────────────────────────────────────────────────────────

/// 某个 Agent 在 registry 上有更新的版本。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentUpdate {
    /// Agent 预设 id。
    pub agent_id: String,
    /// registry 上的最新版本。
    pub latest: String,
}

/// 内置 Agent 预设的可用状态（异步探测结果）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentSummary {
    /// 预设 id（写进 `sessions.agent_id`）。
    pub id: String,
    /// 展示名。
    pub name: String,
    /// 一句话描述。
    pub description: String,
    /// 本机是否已安装（PATH 探测）。
    pub installed: bool,
    /// 探测到的版本（npx/uvx 是启动器版本）。
    pub version: Option<String>,
    /// 受管安装的包版本（装进应用私有前缀后才有）。
    pub managed_version: Option<String>,
    /// ACP 就绪状态（只来自真实握手探测，不靠猜）。
    pub acp: AgentAcpState,
    /// 不可用时的第一手原因（stderr 摘要 / 缺适配器说明），给下拉做 tooltip。
    pub acp_note: Option<String>,
    /// 安装或补适配器的命令提示。
    pub install_hint: Option<String>,
    /// 分发方式（包管理器 / 原生二进制），用于展示启动来源。
    pub distribution: Option<AgentDistribution>,
}

/// Agent 的分发方式。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentDistribution {
    /// `npx` / `uvx` / `binary`。
    pub kind: String,
    /// 包名或可执行文件名。
    pub package: String,
    /// 锁定的版本；`None` 表示跟随最新。
    pub pinned_version: Option<String>,
}

/// Agent 的 ACP 就绪状态。
///
/// 「已安装」不等于「能聊」：交互式 CLI、缺适配器、没登录都会让握手失败。
/// 下拉里靠这个状态让用户一眼看出该选谁。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AgentAcpState {
    /// 还没探测过（第一次选中时后台探测）。
    #[default]
    Unknown,
    /// 握手与建会话都成功，可以直接对话。
    Ready,
    /// 装是装了，但拉不起 ACP 会话（缺适配器 / 未登录 / 早退）。
    Unavailable,
}

/// 一次模型 / 模式切换请求。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OptionChange {
    /// 切到该 id（回写给 `session/set_model` / `session/set_mode`）。
    Set(String),
    /// 清掉覆盖，交回 Agent 的默认值。
    Clear,
}

// ── 用量 ───────────────────────────────────────────────────────────────────

/// 一个回合的用量。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnUsage {
    /// 输入 token。
    pub input_tokens: u64,
    /// 输出 token。
    pub output_tokens: u64,
    /// 命中缓存的输入 token。
    pub cache_read_tokens: u64,
    /// 写入缓存的 token。
    pub cache_write_tokens: u64,
}

impl TurnUsage {
    /// 是否完全没有数据（用来决定要不要渲染脚注）。
    pub fn is_empty(&self) -> bool {
        self.input_tokens == 0 && self.output_tokens == 0
    }
}

impl From<Usage> for TurnUsage {
    fn from(usage: Usage) -> Self {
        Self {
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cache_read_tokens: usage.cache_read_tokens,
            cache_write_tokens: usage.cache_write_tokens,
        }
    }
}

// ── 工具调用卡片 ───────────────────────────────────────────────────────────

/// 工具调用附带的文件 diff（原始两侧文本，渲染时再算增删行）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolDiff {
    /// 文件路径。
    pub path: String,
    /// 旧文本（新建文件时为空串）。
    pub old: String,
    /// 新文本。
    pub new: String,
}

/// 一张工具调用卡片的完整数据。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallView {
    /// ACP 工具调用 id。
    pub id: String,
    /// Agent / ACP 原始工具名（MCP 的 `melody_notes__notes_search` 等）。
    pub tool_name: Option<String>,
    /// 命中 MCP 桥时反查到的插件展示名。
    pub plugin_name: Option<String>,
    /// 标题（Agent 生成）。
    pub title: String,
    /// 类别（[`agents_acp::ToolKind::as_str`] 的稳定值）。
    pub kind: String,
    /// 状态（`pending` / `in_progress` / `completed` / `failed`）。
    pub status: String,
    /// 文本内容块预览。
    pub content: String,
    /// 完整入参预览。
    pub input: Option<String>,
    /// 完整输出预览。
    pub output: Option<String>,
    /// 文件 diff。
    pub diffs: Vec<ToolDiff>,
    /// 涉及位置（`path` 或 `path:line`）。
    pub locations: Vec<String>,
    /// 从首次出现到进入终态的耗时（毫秒）。
    pub duration_ms: Option<u64>,
}

impl ToolCallView {
    /// 是否处于终态。
    pub fn is_terminal(&self) -> bool {
        matches!(self.status.as_str(), "completed" | "failed")
    }
}

/// 把一次 `tool_call` 归一化成卡片数据。
pub(crate) fn tool_view(call: &ToolCall) -> ToolCallView {
    let mut view = ToolCallView {
        id: call.tool_call_id.clone(),
        tool_name: raw_tool_name(&call.raw),
        plugin_name: None,
        title: call.title.clone(),
        kind: call.kind.as_str().to_string(),
        status: call.status.as_str().to_string(),
        input: call.raw_input.as_ref().map(preview_json),
        output: call.raw_output.as_ref().map(preview_json),
        locations: call
            .locations
            .iter()
            .map(|location| match location.line {
                Some(line) => format!("{}:{line}", location.path),
                None => location.path.clone(),
            })
            .collect(),
        ..ToolCallView::default()
    };
    apply_content(&mut view, &call.content);
    view
}

/// 从 ACP 原始 `tool_call` 里尽量取到工具名。
///
/// ACP 没有强制的 `name` 字段；不同 Agent 会把它放在 `toolName`、`name`
/// 或 `_meta.toolName`，拿不到时返回 `None`，UI 再退回标题匹配。
fn raw_tool_name(raw: &serde_json::Value) -> Option<String> {
    for pointer in ["/toolName", "/name", "/_meta/toolName", "/_meta/name"] {
        if let Some(name) = raw.pointer(pointer).and_then(serde_json::Value::as_str) {
            let name = name.trim();
            if !name.is_empty() {
                return Some(name.to_string());
            }
        }
    }
    None
}

/// 把 `tool_call_update` 合并进已有卡片；返回是否发生了变化。
pub(crate) fn apply_tool_update(view: &mut ToolCallView, update: &ToolCallUpdate) -> bool {
    let mut changed = false;
    if let Some(title) = update.title.as_ref() {
        if !title.is_empty() && *title != view.title {
            view.title = title.clone();
            changed = true;
        }
    }
    if let Some(status) = update.status.as_ref() {
        let status = status.as_str().to_string();
        if status != view.status {
            view.status = status;
            changed = true;
        }
    }
    if let Some(content) = update.content.as_ref() {
        view.content.clear();
        view.diffs.clear();
        apply_content(view, content);
        changed = true;
    }
    if let Some(output) = update.raw_output.as_ref() {
        view.output = Some(preview_json(output));
        changed = true;
    }
    changed
}

fn apply_content(view: &mut ToolCallView, content: &[ToolCallContent]) {
    for block in content {
        match block {
            ToolCallContent::Content(block) => {
                if let Some(text) = block.text() {
                    if !view.content.is_empty() {
                        view.content.push('\n');
                    }
                    view.content.push_str(text);
                }
            }
            ToolCallContent::Diff {
                path,
                old_text,
                new_text,
            } => view.diffs.push(ToolDiff {
                path: path.clone(),
                old: old_text.as_deref().map(cap_preview).unwrap_or_default(),
                new: cap_preview(new_text),
            }),
            ToolCallContent::Terminal { terminal_id } => {
                view.locations.push(format!("终端 {terminal_id}"));
            }
            ToolCallContent::Unknown(_) => {}
        }
    }
    if view.content.len() > PREVIEW_LIMIT {
        view.content = cap_preview(&view.content);
    }
}

// ── 内联审批卡片 ───────────────────────────────────────────────────────────

/// 一个审批选项。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionOptionView {
    /// 回传给 Agent 的 option id。
    pub option_id: String,
    /// 展示名（Agent 原文）。
    pub name: String,
    /// 作用域标签：本次 / 本会话 / 始终。
    pub scope: String,
    /// 是否放行（决定按钮主色/危险色）。
    pub allow: bool,
}

/// 一张待审批卡片。
#[derive(Clone, Debug)]
pub struct PermissionView {
    /// 反向请求 id（回写时原样带回）。
    pub request_id: RpcId,
    /// 工具标题。
    pub title: String,
    /// 工具类别。
    pub kind: String,
    /// 待执行的命令（能从入参里读出来时）。
    pub command: Option<String>,
    /// 涉及的文件路径。
    pub paths: Vec<String>,
    /// diff 摘要。
    pub diffs: Vec<ToolDiff>,
    /// 全部选项。
    pub options: Vec<PermissionOptionView>,
    /// 队列位置（1 起）。
    pub queue: usize,
}

/// 把 ACP 审批请求归一化成卡片数据。
pub(crate) fn permission_view(
    request_id: RpcId,
    request: &PermissionRequest,
    queue: usize,
) -> PermissionView {
    let call = &request.tool_call;
    let mut paths: Vec<String> = call.locations.iter().map(|l| l.path.clone()).collect();
    let mut diffs = Vec::new();
    for block in &call.content {
        if let ToolCallContent::Diff {
            path,
            old_text,
            new_text,
        } = block
        {
            if !paths.iter().any(|known| known == path) {
                paths.push(path.clone());
            }
            diffs.push(ToolDiff {
                path: path.clone(),
                old: old_text.as_deref().map(cap_preview).unwrap_or_default(),
                new: cap_preview(new_text),
            });
        }
    }
    PermissionView {
        request_id,
        title: call.title.clone(),
        kind: call.kind.as_str().to_string(),
        command: call.raw_input.as_ref().and_then(command_of),
        paths,
        diffs,
        options: request.options.iter().map(option_view).collect(),
        queue,
    }
}

fn option_view(option: &PermissionOption) -> PermissionOptionView {
    PermissionOptionView {
        option_id: option.option_id.clone(),
        name: option.name.clone(),
        scope: scope_label(&option.kind).to_string(),
        allow: option.kind.is_allow(),
    }
}

/// 作用域标签：一次性放行是「本次」，放行并记住是「本会话」，拒绝并记住是「始终」。
fn scope_label(kind: &PermissionOptionKind) -> &'static str {
    match kind {
        PermissionOptionKind::AllowOnce => "本次",
        PermissionOptionKind::AllowAlways => "本会话",
        PermissionOptionKind::RejectOnce => "本次",
        PermissionOptionKind::RejectAlways => "始终",
        PermissionOptionKind::Unknown(_) => "",
    }
}

/// 从工具入参里读出一条可展示的命令（Codex/Claude 都放在 `command`）。
fn command_of(input: &serde_json::Value) -> Option<String> {
    match input.get("command") {
        Some(serde_json::Value::String(command)) => Some(cap_preview(command)),
        Some(serde_json::Value::Array(parts)) => {
            let joined = parts
                .iter()
                .filter_map(serde_json::Value::as_str)
                .collect::<Vec<_>>()
                .join(" ");
            (!joined.is_empty()).then(|| cap_preview(&joined))
        }
        _ => None,
    }
}

// ── 计划 / 命令 ────────────────────────────────────────────────────────────

/// 计划条目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanEntryView {
    /// 内容。
    pub content: String,
    /// 状态：`pending` / `in_progress` / `completed`。
    pub status: String,
}

/// 一个可用斜杠命令。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandView {
    /// 命令名（不带 `/`）。
    pub name: String,
    /// 描述。
    pub description: String,
    /// 参数提示（Agent 可选提供）。
    pub input_hint: Option<String>,
}

// ── 持久化消息 ─────────────────────────────────────────────────────────────

/// 从 `agents-db` 读回的一条消息（渲染历史用）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoredMessage {
    /// 主键。
    pub id: String,
    /// `user` / `assistant` / `system` / `tool`。
    pub role: String,
    /// 正文 Markdown。
    pub content: String,
    /// 思考内容。
    pub thinking: Option<String>,
    /// 工具调用摘要。
    pub tools: Vec<ToolCallView>,
    /// 输入 token。
    pub input_tokens: u64,
    /// 输出 token。
    pub output_tokens: u64,
    /// 创建时间（毫秒）。
    pub created_at: i64,
}

impl StoredMessage {
    /// 是否是用户消息。
    pub fn is_user(&self) -> bool {
        self.role == "user"
    }
}

// ── 命令 ───────────────────────────────────────────────────────────────────

/// 发起一个回合所需的会话上下文。
#[derive(Clone, Debug)]
pub struct SessionKey {
    /// melody 会话 id（`sessions.id`）。
    pub session_id: String,
    /// 工作区根目录（ACP 的 `cwd`）。
    pub workspace: PathBuf,
    /// Agent 预设 id。
    pub agent_id: String,
    /// 已存在的 ACP 会话 id（续接历史用）。
    pub acp_session_id: Option<String>,
    /// 会话级模型。
    pub model: Option<String>,
    /// 会话级模式。
    pub mode: Option<String>,
    /// 会话级思考强度。
    pub effort: Option<String>,
}

/// Composer 里选中的文件 / 资源，随用户消息一起发给 Agent。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptResource {
    /// 资源 URI（本地文件为 `file://…`）。
    pub uri: String,
    /// 展示名（通常是工作区相对路径）。
    pub name: String,
    /// MIME 类型。
    pub mime_type: Option<String>,
}

// ── 工作区文件 ─────────────────────────────────────────────────────────────

/// 目录项（`list_dir` 结果）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntryView {
    /// 文件/目录名。
    pub name: String,
    /// 绝对路径。
    pub path: String,
    /// 是否目录。
    pub is_dir: bool,
}

/// 工作区文件操作。
///
/// `root` 是工作区根：路径既可以是相对 `root` 的相对路径，也可以是 `root`
/// 之内的绝对路径。越界（`..` 逃逸、根本身）在后端直接拒绝。
#[derive(Clone, Debug)]
pub enum WorkspaceCmd {
    /// 列一层目录。
    ListDir {
        /// 工作区根。
        root: PathBuf,
        /// 目录路径。
        path: String,
    },
    /// 读文件（≤256 KiB 可编辑；256 KiB..8 MiB 只读截断；>8 MiB 拒绝）。
    ReadFile {
        /// 工作区根。
        root: PathBuf,
        /// 文件路径。
        path: String,
    },
    /// 原子写回文件。
    WriteFile {
        /// 工作区根。
        root: PathBuf,
        /// 文件路径。
        path: String,
        /// 完整内容。
        contents: String,
    },
    /// 新建空文件（已存在则报错）。
    CreateFile {
        /// 工作区根。
        root: PathBuf,
        /// 文件路径。
        path: String,
    },
    /// 新建目录（含缺失的父级）。
    CreateDir {
        /// 工作区根。
        root: PathBuf,
        /// 目录路径。
        path: String,
    },
    /// 重命名/移动。
    Rename {
        /// 工作区根。
        root: PathBuf,
        /// 原路径。
        from: String,
        /// 新路径。
        to: String,
    },
    /// 删除文件或目录（拒绝删除工作区根本身）。
    Delete {
        /// 工作区根。
        root: PathBuf,
        /// 待删除路径。
        path: String,
    },
    /// 在访达 / 文件管理器中显示。
    Reveal {
        /// 工作区根。
        root: PathBuf,
        /// 待显示路径。
        path: String,
    },
}

/// 文件操作结果（对应 [`WorkspaceCmd`]）。
#[derive(Clone, Debug)]
pub enum FsOutcome {
    /// 目录已列出。
    DirListed {
        /// 绝对路径。
        path: String,
        /// 子项。
        entries: Vec<DirEntryView>,
    },
    /// 文件已读入内存。
    FileOpened {
        /// 绝对路径。
        path: String,
        /// 文本内容（超限时已截断）。
        content: String,
        /// 文件字节数。
        size: u64,
        /// 是否允许编辑保存。
        editable: bool,
        /// 是否被截断。
        truncated: bool,
    },
    /// 文件已保存。
    FileSaved {
        /// 绝对路径。
        path: String,
    },
    /// 文件或目录已创建。
    Created {
        /// 绝对路径。
        path: String,
        /// 是否目录。
        is_dir: bool,
    },
    /// 已重命名。
    Renamed {
        /// 原绝对路径。
        from: String,
        /// 新绝对路径。
        to: String,
    },
    /// 已删除。
    Deleted {
        /// 绝对路径。
        path: String,
    },
    /// 已在文件管理器中显示。
    Revealed {
        /// 绝对路径。
        path: String,
    },
}

// ── Git & Worktree ─────────────────────────────────────────────────────────

/// Git 命令。
#[derive(Clone, Debug)]
pub enum GitCmd {
    /// 读工作区状态。
    Status {
        /// 仓库根。
        root: PathBuf,
    },
    /// 读单文件 unified diff。
    Diff {
        /// 仓库根。
        root: PathBuf,
        /// 仓库相对路径。
        path: String,
        /// 是否看暂存区（`git diff --cached`）。
        staged: bool,
    },
    /// 暂存单个文件。
    Stage {
        /// 仓库根。
        root: PathBuf,
        /// 仓库相对路径。
        path: String,
    },
    /// 取消暂存单个文件。
    Unstage {
        /// 仓库根。
        root: PathBuf,
        /// 仓库相对路径。
        path: String,
    },
    /// 丢弃工作区改动（冲突文件拒绝）。
    Discard {
        /// 仓库根。
        root: PathBuf,
        /// 仓库相对路径。
        path: String,
    },
    /// 暂存全部改动。
    StageAll {
        /// 仓库根。
        root: PathBuf,
    },
    /// 取消暂存全部。
    UnstageAll {
        /// 仓库根。
        root: PathBuf,
    },
    /// 提交暂存区。
    Commit {
        /// 仓库根。
        root: PathBuf,
        /// 提交说明。
        message: String,
    },
    /// 列本地分支。
    ListBranches {
        /// 仓库根。
        root: PathBuf,
    },
    /// 切换分支。
    CheckoutBranch {
        /// 仓库根。
        root: PathBuf,
        /// 分支名。
        name: String,
    },
    /// 新建分支（停留当前分支）。
    CreateBranch {
        /// 仓库根。
        root: PathBuf,
        /// 分支名。
        name: String,
    },
    /// 列 Worktree。
    ListWorktrees {
        /// 仓库根。
        root: PathBuf,
    },
    /// 新建 Worktree。
    CreateWorktree {
        /// 仓库根。
        root: PathBuf,
        /// 新分支或已有分支名。
        branch: String,
        /// 目标绝对路径。
        path: PathBuf,
    },
    /// 删除 Worktree（脏工作区拒绝）。
    RemoveWorktree {
        /// 仓库根。
        root: PathBuf,
        /// 目标绝对路径。
        path: PathBuf,
    },
}

/// 单侧文件状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitFileView {
    /// 仓库相对路径。
    pub path: String,
    /// 状态字母：`M` / `A` / `D` / `R` / `?` / `U`。
    pub status: char,
    /// 未跟踪。
    pub untracked: bool,
    /// 有合并冲突。
    pub conflicted: bool,
}

/// 仓库状态快照。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitStatusView {
    /// 当前分支名（detached 时为空）。
    pub branch: Option<String>,
    /// 是否 detached HEAD。
    pub detached: bool,
    /// 领先上游的提交数。
    pub ahead: u32,
    /// 落后上游的提交数。
    pub behind: u32,
    /// 已暂存（`MM` 同时出现在两侧）。
    pub staged: Vec<GitFileView>,
    /// 未暂存（含未跟踪与冲突）。
    pub unstaged: Vec<GitFileView>,
}

/// 本地分支。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitBranchView {
    /// 分支名。
    pub name: String,
    /// 是否当前分支。
    pub current: bool,
}

/// Worktree 条目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitWorktreeView {
    /// 绝对路径。
    pub path: String,
    /// 检出的分支。
    pub branch: Option<String>,
    /// 是否有未提交改动。
    pub dirty: bool,
    /// 是否仓库主工作区。
    pub main: bool,
}

/// Git 操作结果（对应 [`GitCmd`]）。
#[derive(Clone, Debug)]
pub enum GitOutcome {
    /// 状态快照（所有写操作成功后也回这个，UI 一次刷新）。
    Status {
        /// 仓库根。
        root: String,
        /// 快照。
        status: GitStatusView,
    },
    /// 单文件 diff。
    Diff {
        /// 仓库根。
        root: String,
        /// 仓库相对路径。
        path: String,
        /// 是否暂存区。
        staged: bool,
        /// unified diff 文本。
        text: String,
    },
    /// 分支列表。
    Branches {
        /// 仓库根。
        root: String,
        /// 本地分支。
        branches: Vec<GitBranchView>,
    },
    /// Worktree 列表。
    Worktrees {
        /// 仓库根。
        root: String,
        /// 条目。
        entries: Vec<GitWorktreeView>,
    },
}

// ── 运行中插话与分叉 ───────────────────────────────────────────────────────

/// 运行中插话的结果（对应 [`EngineCmd::SteerPrompt`]）。
///
/// 与 ACP 层一致：Agent 不支持并发 prompt 时返回 [`SteerResult::Queued`]，
/// 空闲时返回 [`SteerResult::NotRunning`]，调用方据此决定是否改走普通发送。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SteerResult {
    /// 已作为并发 prompt 投递给运行中的 Agent。
    Delivered {
        /// 该请求的 JSON-RPC id。
        request_id: RpcId,
    },
    /// Agent 不支持并发 prompt，已排队等当前回合结束后自动发送。
    Queued {
        /// 队列位置（1 = 下一个发送）。
        position: usize,
    },
    /// 当前没有运行中的回合，调用方应改用普通发送。
    NotRunning,
}

impl From<AcpSteerOutcome> for SteerResult {
    fn from(outcome: AcpSteerOutcome) -> Self {
        match outcome {
            AcpSteerOutcome::Delivered { request_id } => Self::Delivered { request_id },
            AcpSteerOutcome::Queued { position } => Self::Queued { position },
            AcpSteerOutcome::NotRunning => Self::NotRunning,
        }
    }
}

/// Fork 实际走的路径。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForkMethod {
    /// Agent 原生支持 `session/fork`。
    Native,
    /// 复制外部 transcript 后用 `session/load` 恢复。
    LoadedCopy,
    /// 新建会话 + 历史摘要种子（降级）。
    NewSessionWithSeed,
}

impl ForkMethod {
    /// 稳定字符串。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::LoadedCopy => "loaded_copy",
            Self::NewSessionWithSeed => "new_session_with_seed",
        }
    }

    /// 中文展示名。
    pub fn label(self) -> &'static str {
        match self {
            Self::Native => "原生 Fork",
            Self::LoadedCopy => "复制历史后加载",
            Self::NewSessionWithSeed => "新会话 + 摘要种子",
        }
    }
}

impl From<AcpForkMethod> for ForkMethod {
    fn from(method: AcpForkMethod) -> Self {
        match method {
            AcpForkMethod::Native => Self::Native,
            AcpForkMethod::LoadedCopy => Self::LoadedCopy,
            AcpForkMethod::NewSessionWithSeed => Self::NewSessionWithSeed,
        }
    }
}

/// 分叉结果（对应 [`EngineCmd::ForkSession`]）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkResult {
    /// 新会话 id（Agent 侧）。
    pub session_id: String,
    /// 实际走的路径。
    pub method: ForkMethod,
    /// 降级路径产出的种子提示词（`LoadedCopy` / `Native` 为 `None`）。
    pub seed_prompt: Option<String>,
}

impl From<AcpForkOutcome> for ForkResult {
    fn from(outcome: AcpForkOutcome) -> Self {
        Self {
            session_id: outcome.session_id,
            method: ForkMethod::from(outcome.method),
            seed_prompt: outcome.seed_prompt,
        }
    }
}

/// GPUI 侧发给引擎的命令。
#[derive(Clone, Debug)]
pub enum EngineCmd {
    /// 探测内置 Agent 列表与可用状态。
    ListAgents,
    /// 把固定版本的 npx 包装进应用私有前缀（受管安装）。
    InstallAgent {
        /// Agent 预设 id。
        agent_id: String,
        /// 覆盖版本；`None` = 注册表 pin 的版本。
        version: Option<String>,
    },
    /// 删除某个 Agent 的全部受管安装。
    UninstallAgent {
        /// Agent 预设 id。
        agent_id: String,
    },
    /// 查询各 npx 包在 registry 上的最新版本，用于「更新」提示。
    CheckAgentUpdates,
    /// 替换自定义 Agent 预设（设置页增删改后热更新，无需重启）。
    SetAgents {
        /// 完整预设列表（内置注册表仍会追加在后面，同 id 时这里的优先）。
        agents: Vec<AgentPreset>,
    },
    /// 替换用户配置的 MCP Server（设置页增删改后热更新，下次建会话生效）。
    SetMcpServers {
        /// 启用的用户 MCP Server（已按 ACP 形态转换；插件桥由引擎自行追加）。
        servers: Vec<McpServerConfig>,
    },
    /// 探测某个 Agent 的 ACP 就绪状态与可选模型/模式。
    ///
    /// 后台执行，结果按 `agent_id` 缓存：Composer 在用户发第一条消息前就能列出
    /// 模型与模式，而不是等懒启动握手完才有列表。
    ProbeAgent {
        /// Agent 预设 id。
        agent_id: String,
        /// 探测用的工作目录（ACP 的 `cwd`）。
        workspace: PathBuf,
    },
    /// 实时切换会话的模型 / 模式。
    ///
    /// 会话还没起 ACP 连接时只记进槽里，首轮握手后按新值应用；已在运行时
    /// 立即下发 `session/set_model` / `session/set_mode`。
    SetSessionOption {
        /// 会话 id。
        session_id: String,
        /// 模型变更（`None` = 不动）。
        model: Option<OptionChange>,
        /// 模式变更（`None` = 不动）。
        mode: Option<OptionChange>,
        /// 思考强度变更（`None` = 不动）。
        effort: Option<OptionChange>,
    },
    /// 发送一条用户消息（首次会懒启动子进程）。
    SendPrompt {
        /// 会话上下文。
        session: SessionKey,
        /// 用户输入。
        text: String,
    },
    /// 发送一条带资源引用的用户消息（`@` 上下文文件）。
    SendPromptWithResources {
        /// 会话上下文。
        session: SessionKey,
        /// 用户输入正文（已含 `@相对路径`）。
        text: String,
        /// 额外注入的资源链接。
        resources: Vec<PromptResource>,
    },
    /// 停止当前回合。
    CancelTurn {
        /// 会话 id。
        session_id: String,
    },
    /// 运行中插话：把一句话送进正在跑的回合。
    ///
    /// 后台调用 ACP 的 `steer`，结果通过 [`EngineEvent::SteerOutcome`] 回传，
    /// 不阻塞命令循环。
    SteerPrompt {
        /// 会话 id。
        session_id: String,
        /// 插话文本。
        text: String,
    },
    /// 分叉会话：优先 Agent 原生 `session/fork`，不支持则降级。
    ///
    /// 后台调用 ACP 的 `fork`，结果通过 [`EngineEvent::ForkOutcome`] 回传。
    /// 源会话的槽会在分叉后摘掉客户端，下一次发消息按原 `acp_session_id`
    /// 重新续接，不会悄悄跑到分叉出来的会话上。
    ForkSession {
        /// 会话 id。
        session_id: String,
        /// 外部 transcript 路径（降级路径要复制的源文件）。
        external_path: Option<PathBuf>,
        /// 新会话的种子提示词（降级路径用）。
        seed: Option<String>,
        /// 是否立刻把种子发出去。
        auto_seed: bool,
    },
    /// 彻底关闭一个会话：停回合、杀子进程、丢弃槽。
    ///
    /// 会话被删除后调用，避免被删会话的 Agent 继续在后台跑、继续往库里写。
    CloseSession {
        /// 会话 id。
        session_id: String,
    },
    /// 回写内联审批结果。
    RespondPermission {
        /// 会话 id。
        session_id: String,
        /// 审批请求 id。
        request_id: RpcId,
        /// 选中的 option id。
        option_id: String,
    },
    /// 回写结构化提问的答复。
    RespondQuestion {
        /// 会话 id。
        session_id: String,
        /// 提问请求 id。
        request_id: RpcId,
        /// 用户动作（提交 / 拒绝 / 取消）。
        action: QuestionAction,
        /// 答项（提交时由引擎映射成表单 content）。
        answers: Vec<QuestionAnswer>,
    },
    /// 发送一条自定义 `PromptPart` 的用户消息（拖拽的图片/文件）。
    SendPromptWithParts {
        /// 会话上下文。
        session: SessionKey,
        /// 用户输入正文。
        text: String,
        /// `Text` 之外的附件（图片 / 资源链接）。
        parts: Vec<PromptPart>,
    },
    /// 工作区文件操作（`spawn_blocking` 执行）。
    Workspace(WorkspaceCmd),
    /// Git / Worktree 操作（`spawn_blocking` 执行）。
    Git(GitCmd),
    /// 从数据库读取历史消息。
    LoadHistory {
        /// 会话 id。
        session_id: String,
    },
    /// 读取指定会话的 Swarm 消息板快照（磁盘只读观测 -> SQLite -> 委派桥接）。
    LoadSwarm {
        /// 会话 id。
        session_id: String,
        /// 底层外部会话 id（如 Antigravity conversation id，用于只读探测磁盘 Swarm）。
        external_session_id: Option<String>,
        /// 会话标题（兜底显示）。
        title: String,
    },
    /// 向本地 Swarm 消息板发帖（自动解析 `@mention`、`#seq`、`[done]`/`[stall]`）。
    PostSwarmMessage {
        /// 协调者会话 id。
        session_id: String,
        /// 发帖成员名（缺省 `coordinator`）。
        agent: String,
        /// Markdown 正文。
        text: String,
        /// 频道名（缺省 `general`）。
        channel: String,
        /// 可选显式类型。
        kind: Option<String>,
    },
    /// 加载指定会话的独立 Side Chat 历史与排队列表。
    LoadSideChat {
        /// 主会话 id。
        session_id: String,
    },
    /// 发起一条独立 Side Chat 提问（若当前正在回答则自动入队）。
    AskSideChat {
        /// 主会话 id。
        session_id: String,
        /// 主会话工作目录。
        workspace: PathBuf,
        /// 回答 Agent 预设 id。
        agent_id: String,
        /// 可选模型覆盖。
        model: Option<String>,
        /// 可选思考强度覆盖。
        effort: Option<String>,
        /// 提问正文。
        question: String,
        /// 可选引用片段。
        quote: Option<String>,
    },
    /// 停止指定会话当前正在运行的 Side Chat 回答（绝不影响主会话）。
    StopSideChat {
        /// 主会话 id。
        session_id: String,
    },
    /// 保存指定会话默认回答 Side Chat 的 Agent id。
    SetSideChatAgent {
        /// 主会话 id。
        session_id: String,
        /// Agent id（`None` 清空覆盖）。
        agent_id: Option<String>,
    },
    /// 从 Side Chat 队列移除某项。
    RemoveSideChatQueueItem {
        /// 主会话 id。
        session_id: String,
        /// 排队项 id。
        item_id: String,
    },
    /// 清空指定会话的 Side Chat 排队项。
    ClearSideChatQueue {
        /// 主会话 id。
        session_id: String,
    },
    /// 清空指定会话的 Side Chat 历史与排队项。
    ClearSideChat {
        /// 主会话 id。
        session_id: String,
    },
    /// 关闭全部子进程并退出引擎线程。
    Shutdown,
}

/// Agent 自报的一个可选项（模型 / 模式）。
///
/// 只透传 id 与展示名：支持哪些值是 Agent 的能力，引擎不猜。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionChoice {
    /// 选项 id（回写给 `session/set_model` / `session/set_mode`）。
    pub id: String,
    /// 展示名。
    pub name: String,
}

// ── 事件 ───────────────────────────────────────────────────────────────────

/// 引擎发给 GPUI 侧的事件。
#[derive(Clone, Debug)]
pub enum EngineEvent {
    /// Agent 列表探测完成。
    Agents {
        /// 全部预设及可用状态。
        agents: Vec<AgentSummary>,
    },
    /// 受管安装开始。
    AgentInstallStarted {
        /// Agent 预设 id。
        agent_id: String,
    },
    /// 受管安装结束（成功或失败）。
    AgentInstallFinished {
        /// Agent 预设 id。
        agent_id: String,
        /// 安装成功的版本。
        version: Option<String>,
        /// 失败原因。
        error: Option<String>,
    },
    /// 各 Agent 是否有比当前版本更新的 registry 版本。
    AgentUpdates {
        /// 只包含确实有更新的条目，按 Agent 目录顺序。
        updates: Vec<AgentUpdate>,
    },
    /// 某个 Agent 的 ACP 探测结果（模型/模式可选项一并回传）。
    AgentProbe {
        /// Agent 预设 id。
        agent_id: String,
        /// 握手与建会话是否成功。
        ready: bool,
        /// 自报的可选模型（失败时为空）。
        models: Vec<SessionChoice>,
        /// 自报的可选模式（失败时为空）。
        modes: Vec<SessionChoice>,
        /// 自报的可选思考强度（失败或不支持时为空）。
        efforts: Vec<SessionChoice>,
        /// Agent 自报的当前模式 id（探测成功且支持模式时）。
        current_mode: Option<String>,
        /// Agent 自报的当前思考强度 id（不支持时为空）。
        current_effort: Option<String>,
        /// 失败原因（带命令、stderr 摘要与建议）。
        error: Option<String>,
    },
    /// 运行中会话的模型 / 模式切换结果。
    OptionApplied {
        /// 会话 id。
        session_id: String,
        /// 失败原因（`None` = 已生效，或会在首轮握手时生效）。
        error: Option<String>,
    },
    /// ACP 会话就绪（懒启动完成）。
    Ready {
        /// 会话 id。
        session_id: String,
        /// ACP 会话 id。
        acp_session_id: String,
        /// 是否走 `session/load` 续接了历史。
        resumed: bool,
    },
    /// 会话自报的可选模型与模式（握手后一次性给出）。
    Options {
        /// 会话 id。
        session_id: String,
        /// 可选模型。
        models: Vec<SessionChoice>,
        /// 可选模式。
        modes: Vec<SessionChoice>,
        /// 可选思考强度（不支持时为空）。
        efforts: Vec<SessionChoice>,
        /// 握手后的当前模式 id。
        current_mode: Option<String>,
        /// 握手后的当前思考强度 id。
        current_effort: Option<String>,
    },
    /// 运行状态变化。
    Status {
        /// 会话 id。
        session_id: String,
        /// 新状态。
        status: SessionStatus,
        /// 失败原因（`Error` 状态时）。
        error: Option<String>,
    },
    /// 流式增量。
    Delta {
        /// 会话 id。
        session_id: String,
        /// 是否是思考内容。
        thought: bool,
        /// 增量文本。
        text: String,
    },
    /// 工具卡片新增或更新。
    Tool {
        /// 会话 id。
        session_id: String,
        /// 完整卡片。
        tool: ToolCallView,
    },
    /// 需要内联审批。
    Permission {
        /// 会话 id。
        session_id: String,
        /// 审批卡片。
        permission: PermissionView,
    },
    /// 审批已回写。
    PermissionResolved {
        /// 会话 id。
        session_id: String,
        /// 已处理的请求 id。
        request_id: RpcId,
    },
    /// 需要用户回答结构化提问（`elicitation/create` 的 form 表单）。
    QuestionRequest {
        /// 会话 id。
        session_id: String,
        /// 提问请求 id（回写时原样带回）。
        request_id: RpcId,
        /// 卡片标题（表单 message，缺省为第一题标题）。
        title: String,
        /// 表单顶部说明文字（可能为空）。
        message: String,
        /// 题目列表。
        questions: Vec<Question>,
        /// 队列位置（1 起）。
        queue: usize,
    },
    /// 提问已回写或已随回合结束 / 会话关闭清理。
    QuestionResolved {
        /// 会话 id。
        session_id: String,
        /// 已处理的请求 id。
        request_id: RpcId,
    },
    /// 计划更新。
    Plan {
        /// 会话 id。
        session_id: String,
        /// 全部条目。
        entries: Vec<PlanEntryView>,
    },
    /// 模式变化。
    Mode {
        /// 会话 id。
        session_id: String,
        /// 新模式 id。
        mode_id: String,
    },
    /// 可用命令更新。
    Commands {
        /// 会话 id。
        session_id: String,
        /// 命令列表。
        commands: Vec<CommandView>,
    },
    /// 运行中插话的结果。
    SteerOutcome {
        /// 会话 id。
        session_id: String,
        /// 投递结果（失败时为 `None`）。
        outcome: Option<SteerResult>,
        /// 失败原因。
        error: Option<String>,
    },
    /// 分叉会话的结果。
    ForkOutcome {
        /// 原会话 id。
        session_id: String,
        /// 分叉结果（失败时为 `None`）。
        outcome: Option<ForkResult>,
        /// 失败原因。
        error: Option<String>,
    },
    /// 回合结束（消息已落库）。
    TurnFinished {
        /// 会话 id。
        session_id: String,
        /// 用量。
        usage: TurnUsage,
        /// 结束原因。
        stop_reason: String,
        /// 耗时（毫秒）。
        duration_ms: u64,
    },
    /// 历史消息（切回会话 / 重启恢复 / 回合结束后校准）。
    History {
        /// 会话 id。
        session_id: String,
        /// 按时间升序的消息。
        messages: Vec<StoredMessage>,
    },
    /// 需要提示用户但不算失败的信息。
    Notice {
        /// 会话 id。
        session_id: String,
        /// 文案。
        message: String,
    },
    /// 错误。
    Error {
        /// 会话 id（引擎启动失败时为空串）。
        session_id: String,
        /// 文案。
        message: String,
    },
    /// 工作区文件操作结果。
    Fs(FsOutcome),
    /// Git / Worktree 操作结果。
    Git(GitOutcome),
    /// 工作区操作失败（文件与 Git 共用）。
    WorkspaceError {
        /// 失败的操作（中文，直接展示）。
        action: String,
        /// 原因。
        message: String,
    },
    /// Swarm 快照已更新（或确认当前会话无 Swarm）。
    SwarmSnapshot {
        /// 会话 id。
        session_id: String,
        /// 快照（`None` 表示该会话无 Swarm）。
        snapshot: Option<melody_core::swarm::SwarmSnapshot>,
    },
    /// 独立 Side Chat 加载完成。
    SideChatLoaded {
        /// 主会话 id。
        session_id: String,
        /// 持久化状态（含已恢复中断的记录）。
        side_chat: melody_core::side_chat::StoredSideChat,
        /// 当前内存排队列表。
        queue: Vec<melody_core::side_chat::SideChatQueuedItem>,
    },
    /// 单条 Side Chat 记录状态或增量更新。
    SideChatEntryUpdated {
        /// 主会话 id。
        session_id: String,
        /// 更新后的记录。
        entry: melody_core::side_chat::SideChatEntry,
    },
    /// Side Chat 排队列表变化。
    SideChatQueueChanged {
        /// 主会话 id。
        session_id: String,
        /// 最新排队列表。
        queue: Vec<melody_core::side_chat::SideChatQueuedItem>,
    },
}
