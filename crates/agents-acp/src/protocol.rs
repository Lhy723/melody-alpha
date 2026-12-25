//! ACP（Agent Client Protocol）的类型层。
//!
//! ACP 是 **JSON-RPC 2.0 over stdio** 的编辑器 ↔ Agent 协议：客户端发起
//! `initialize` / `session/new` / `session/load` / `session/prompt` /
//! `session/cancel` / `session/fork`，Agent 用 `session/update` 通知流式回传
//! 内容，并在需要时用 `session/request_permission`、`fs/*`、`terminal/*`
//! 反向请求客户端。
//!
//! 这一层只做**类型与解析**，不做 IO，也不知道 tokio 的存在：所有 `from_value`
//! 都是纯函数，便于拿真实 Agent 的报文做快照测试。
//!
//! # 字段命名
//!
//! ACP 线上字段是 camelCase（`sessionId`、`toolCallId`、`rawInput`…）。这里统一
//! 用 `#[serde(rename_all = "camelCase")]`，同时**接受 snake_case 作为别名**：
//! 社区实现里确实两种都出现过，宽松一点不会造成歧义。
//!
//! # 容错
//!
//! - 多态字段（`sessionUpdate`、`toolCall.content[].type`）全部手写 `from_value`，
//!   未知取值落到 `Unknown` 分支并保留原始 JSON；
//! - 所有结构体都带 `#[serde(flatten)] extra`，Agent 多写的字段不会丢，方便
//!   daemon 原样回传给 UI 做调试面板。

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{AcpError, AcpResult};
use crate::rpc::RpcId;

/// ACP 协议版本（`initialize` 握手的 `protocolVersion`）。
pub const ACP_PROTOCOL_VERSION: i64 = 1;

// ── 小工具 ─────────────────────────────────────────────────────────────────

fn value_str(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

/// 从对象里按「camelCase 优先、snake_case 兜底」取字符串。
fn get_str(object: &Map<String, Value>, camel: &str, snake: &str) -> Option<String> {
    object
        .get(camel)
        .and_then(value_str)
        .or_else(|| object.get(snake).and_then(value_str))
}

fn get_bool(object: &Map<String, Value>, camel: &str, snake: &str) -> Option<bool> {
    object
        .get(camel)
        .and_then(Value::as_bool)
        .or_else(|| object.get(snake).and_then(Value::as_bool))
}

fn get_u64(object: &Map<String, Value>, keys: &[&str]) -> u64 {
    for key in keys {
        if let Some(number) = object.get(*key).and_then(Value::as_u64) {
            return number;
        }
    }
    0
}

fn get_array<'a>(object: &'a Map<String, Value>, camel: &str, snake: &str) -> &'a [Value] {
    object
        .get(camel)
        .or_else(|| object.get(snake))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn get_object<'a>(
    object: &'a Map<String, Value>,
    camel: &str,
    snake: &str,
) -> Option<&'a Map<String, Value>> {
    object
        .get(camel)
        .or_else(|| object.get(snake))
        .and_then(Value::as_object)
}

/// 把 `_meta` 里的能力声明读出来（`_meta.fork` / `_meta.steer`）。
fn meta_flag(object: &Map<String, Value>, key: &str) -> Option<bool> {
    object
        .get("_meta")
        .and_then(Value::as_object)
        .and_then(|meta| meta.get(key))
        .and_then(Value::as_bool)
}

// ── 能力声明 ───────────────────────────────────────────────────────────────

/// 客户端（我们）声明的能力。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ClientCapabilities {
    /// 文件系统能力。
    pub fs: FsCapabilities,
    /// 是否实现 `terminal/*` 反向请求。
    pub terminal: bool,
    /// 结构化提问能力（`elicitation/create`）。
    pub elicitation: ElicitationCapabilities,
    /// 未知字段保留。
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for ClientCapabilities {
    fn default() -> Self {
        Self {
            fs: FsCapabilities::default(),
            terminal: false,
            elicitation: ElicitationCapabilities::default(),
            extra: Map::new(),
        }
    }
}

impl ClientCapabilities {
    /// 本 crate 真实实现的能力集：`fs/read_text_file`、`fs/write_text_file`、
    /// `terminal/*`、`elicitation/create` 的 form 模式。声明必须与实现一致，
    /// 否则 Agent 会发来我们答不了的反向请求。
    pub fn full() -> Self {
        Self {
            fs: FsCapabilities {
                read_text_file: true,
                write_text_file: true,
            },
            terminal: true,
            elicitation: ElicitationCapabilities::form_only(),
            extra: Map::new(),
        }
    }
}

/// 结构化提问能力：只声明 `form` 模式（`url` 模式不打开外部页面）。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ElicitationCapabilities {
    /// 接受 `mode: "form"` 的 `elicitation/create`。
    pub form: ElicitationFormCapabilities,
    /// 未知字段保留。
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl ElicitationCapabilities {
    /// 只支持表单提问。
    pub fn form_only() -> Self {
        Self {
            form: ElicitationFormCapabilities::default(),
            extra: Map::new(),
        }
    }
}

/// `form` 模式的能力对象（线上形状为 `{}`）。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ElicitationFormCapabilities {
    /// 未知字段保留。
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// 文件系统能力。
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FsCapabilities {
    /// 支持 `fs/read_text_file`。
    pub read_text_file: bool,
    /// 支持 `fs/write_text_file`。
    pub write_text_file: bool,
}

/// Agent 声明的能力。
#[derive(Clone, Debug, Default)]
pub struct AgentCapabilities {
    /// 支持 `session/load`（恢复历史会话）。
    pub load_session: bool,
    /// 提示内容能力（图片/音频/内嵌上下文）。
    pub prompt_capabilities: PromptCapabilities,
    /// MCP 传输能力。
    pub mcp_capabilities: McpCapabilities,
    /// 支持 `session/fork`（原生分叉）。
    pub fork: bool,
    /// 支持并发 prompt 实现运行中 steer（写入 `_meta.steer`）。
    pub steer: bool,
    /// 原始能力对象（未知字段原样保留）。
    pub raw: Value,
}

impl AgentCapabilities {
    /// 从 `initialize` 的 `agentCapabilities` 字段解析。缺字段一律按「不支持」。
    pub fn from_value(value: &Value) -> Self {
        let object = value.as_object().cloned().unwrap_or_default();
        let prompt = get_object(&object, "promptCapabilities", "prompt_capabilities")
            .cloned()
            .unwrap_or_default();
        let mcp = get_object(&object, "mcpCapabilities", "mcp_capabilities")
            .cloned()
            .unwrap_or_default();
        let session = get_object(&object, "sessionCapabilities", "session_capabilities")
            .cloned()
            .unwrap_or_default();

        let fork = get_bool(&object, "fork", "fork")
            .or_else(|| meta_flag(&object, "fork"))
            .or_else(|| get_bool(&session, "fork", "fork"))
            .unwrap_or(false);
        let steer = get_bool(&object, "steer", "steer")
            .or_else(|| meta_flag(&object, "steer"))
            .or_else(|| get_bool(&session, "steer", "steer"))
            .unwrap_or(false);

        Self {
            load_session: get_bool(&object, "loadSession", "load_session").unwrap_or(false),
            prompt_capabilities: PromptCapabilities {
                image: get_bool(&prompt, "image", "image").unwrap_or(false),
                audio: get_bool(&prompt, "audio", "audio").unwrap_or(false),
                embedded_context: get_bool(&prompt, "embeddedContext", "embedded_context")
                    .unwrap_or(false),
            },
            mcp_capabilities: McpCapabilities {
                http: get_bool(&mcp, "http", "http").unwrap_or(false),
                sse: get_bool(&mcp, "sse", "sse").unwrap_or(false),
            },
            fork,
            steer,
            raw: value.clone(),
        }
    }

    /// 是否声明了任何「非 ACP 标准」的扩展能力（用于日志提示）。
    pub fn has_extensions(&self) -> bool {
        self.fork || self.steer
    }
}

/// 提示内容能力。
#[derive(Clone, Copy, Debug, Default)]
pub struct PromptCapabilities {
    /// 接受图片内容块。
    pub image: bool,
    /// 接受音频内容块。
    pub audio: bool,
    /// 接受内嵌资源（`resource_link` / `resource`）。
    pub embedded_context: bool,
}

/// MCP 传输能力。
#[derive(Clone, Copy, Debug, Default)]
pub struct McpCapabilities {
    /// 支持 HTTP MCP server。
    pub http: bool,
    /// 支持 SSE MCP server。
    pub sse: bool,
}

// ── 握手 ───────────────────────────────────────────────────────────────────

/// `initialize` 请求参数。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeParams {
    /// ACP 版本。
    pub protocol_version: i64,
    /// 客户端能力。
    pub client_capabilities: ClientCapabilities,
}

/// `initialize` 响应。
#[derive(Clone, Debug)]
pub struct InitializeResult {
    /// Agent 选择的 ACP 版本。
    pub protocol_version: i64,
    /// Agent 能力。
    pub agent_capabilities: AgentCapabilities,
    /// Agent 信息（名称/版本，可选）。
    pub agent_info: Option<AgentInfo>,
    /// 认证方式（本插件不做登录，仅记录）。
    pub auth_methods: Vec<Value>,
    /// 原始响应。
    pub raw: Value,
}

/// Agent 自报的名称与版本。
#[derive(Clone, Debug, Default)]
pub struct AgentInfo {
    /// 名称。
    pub name: String,
    /// 版本。
    pub version: String,
    /// 标题（展示名，可选）。
    pub title: Option<String>,
}

impl InitializeResult {
    /// 从响应 JSON 解析。
    pub fn from_value(value: &Value) -> AcpResult<Self> {
        let object = value
            .as_object()
            .ok_or_else(|| AcpError::protocol("`initialize` 响应必须是对象"))?;
        let protocol_version = object
            .get("protocolVersion")
            .or_else(|| object.get("protocol_version"))
            .and_then(Value::as_i64)
            .unwrap_or(ACP_PROTOCOL_VERSION);
        let capabilities = object
            .get("agentCapabilities")
            .or_else(|| object.get("agent_capabilities"))
            .cloned()
            .unwrap_or(Value::Null);
        let agent_info = get_object(object, "agentInfo", "agent_info").map(|info| AgentInfo {
            name: get_str(info, "name", "name").unwrap_or_default(),
            version: get_str(info, "version", "version").unwrap_or_default(),
            title: get_str(info, "title", "title"),
        });
        Ok(Self {
            protocol_version,
            agent_capabilities: AgentCapabilities::from_value(&capabilities),
            agent_info,
            auth_methods: object
                .get("authMethods")
                .or_else(|| object.get("auth_methods"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            raw: value.clone(),
        })
    }
}

// ── 内容块 ─────────────────────────────────────────────────────────────────

/// Prompt 里的一个内容块，或 Agent 流式回传的一段内容。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    /// 纯文本。
    Text {
        /// 文本内容。
        text: String,
    },
    /// 图片（base64）。
    Image {
        /// base64 数据。
        data: String,
        /// MIME 类型。
        #[serde(rename = "mimeType")]
        mime_type: String,
        /// 可选 URI。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        uri: Option<String>,
    },
    /// 资源链接（Agent 自己去读的文件/URL）。
    ResourceLink {
        /// 资源 URI。
        uri: String,
        /// 展示名。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// MIME 类型。
        #[serde(default, rename = "mimeType", skip_serializing_if = "Option::is_none")]
        mime_type: Option<String>,
    },
    /// 内嵌资源（原文 + mime）。
    Resource {
        /// `{ uri, mimeType, text }` 或 `{ uri, mimeType, blob }`。
        resource: Value,
    },
    /// 未知内容块（保留原始 JSON，UI 降级成 code-block）。
    Unknown(Value),
}

impl ContentBlock {
    /// 从 JSON 解析；未知 `type` 落到 [`ContentBlock::Unknown`]。
    pub fn from_value(value: &Value) -> Self {
        let Some(object) = value.as_object() else {
            return Self::Unknown(value.clone());
        };
        let kind = get_str(object, "type", "type").unwrap_or_default();
        match kind.as_str() {
            "text" => Self::Text {
                text: get_str(object, "text", "text").unwrap_or_default(),
            },
            "image" => Self::Image {
                data: get_str(object, "data", "data").unwrap_or_default(),
                mime_type: get_str(object, "mimeType", "mime_type").unwrap_or_default(),
                uri: get_str(object, "uri", "uri"),
            },
            "resource_link" => Self::ResourceLink {
                uri: get_str(object, "uri", "uri").unwrap_or_default(),
                name: get_str(object, "name", "name"),
                mime_type: get_str(object, "mimeType", "mime_type"),
            },
            "resource" => Self::Resource {
                resource: object.get("resource").cloned().unwrap_or(Value::Null),
            },
            _ => Self::Unknown(value.clone()),
        }
    }

    /// 文本内容（非文本块返回 `None`）。
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Text { text } => Some(text.as_str()),
            _ => None,
        }
    }
}

/// 客户端要发送的一段 prompt。
#[derive(Clone, Debug, PartialEq)]
pub enum PromptPart {
    /// 纯文本。
    Text(String),
    /// 资源链接。
    ResourceLink {
        /// URI。
        uri: String,
        /// 展示名。
        name: Option<String>,
        /// MIME 类型。
        mime_type: Option<String>,
    },
    /// 图片（base64）。
    Image {
        /// base64 数据。
        data_base64: String,
        /// MIME 类型。
        mime_type: String,
    },
}

impl PromptPart {
    /// 文本简写。
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text(text.into())
    }

    /// 转成 ACP 内容块。
    pub fn to_content_block(&self) -> ContentBlock {
        match self {
            Self::Text(text) => ContentBlock::Text { text: text.clone() },
            Self::ResourceLink {
                uri,
                name,
                mime_type,
            } => ContentBlock::ResourceLink {
                uri: uri.clone(),
                name: name.clone(),
                mime_type: mime_type.clone(),
            },
            Self::Image {
                data_base64,
                mime_type,
            } => ContentBlock::Image {
                data: data_base64.clone(),
                mime_type: mime_type.clone(),
                uri: None,
            },
        }
    }
}

// ── 工具调用 ───────────────────────────────────────────────────────────────

/// 工具调用类别。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ToolKind {
    /// 读文件。
    Read,
    /// 改文件。
    Edit,
    /// 删除。
    Delete,
    /// 移动/重命名。
    Move,
    /// 搜索。
    Search,
    /// 执行命令。
    Execute,
    /// 思考（部分 Agent 用工具卡展示）。
    Think,
    /// 抓取网页。
    Fetch,
    /// 切换模式。
    SwitchMode,
    /// 其他（缺省值）。
    #[default]
    Other,
    /// 未知取值（原样保留）。
    Unknown(String),
}

impl ToolKind {
    /// 从线上值解析。
    pub fn parse(value: &str) -> Self {
        match value {
            "read" => Self::Read,
            "edit" => Self::Edit,
            "delete" => Self::Delete,
            "move" => Self::Move,
            "search" => Self::Search,
            "execute" => Self::Execute,
            "think" => Self::Think,
            "fetch" => Self::Fetch,
            "switch_mode" => Self::SwitchMode,
            "" => Self::Other,
            other => Self::Unknown(other.to_string()),
        }
    }

    /// 稳定字符串（写回 `tool_calls_json` 用）。
    pub fn as_str(&self) -> &str {
        match self {
            Self::Read => "read",
            Self::Edit => "edit",
            Self::Delete => "delete",
            Self::Move => "move",
            Self::Search => "search",
            Self::Execute => "execute",
            Self::Think => "think",
            Self::Fetch => "fetch",
            Self::SwitchMode => "switch_mode",
            Self::Other => "other",
            Self::Unknown(value) => value,
        }
    }
}

/// 工具调用状态。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ToolCallStatus {
    /// 等待中（缺省值）。
    #[default]
    Pending,
    /// 运行中。
    InProgress,
    /// 成功完成。
    Completed,
    /// 失败。
    Failed,
    /// 未知取值。
    Unknown(String),
}

impl ToolCallStatus {
    /// 从线上值解析。
    pub fn parse(value: &str) -> Self {
        match value {
            "pending" => Self::Pending,
            "in_progress" => Self::InProgress,
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            other => Self::Unknown(other.to_string()),
        }
    }

    /// 稳定字符串。
    pub fn as_str(&self) -> &str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Unknown(value) => value,
        }
    }

    /// 是否是终态。
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Completed | Self::Failed)
    }
}

/// 工具调用的一个内容片段。
#[derive(Clone, Debug, PartialEq)]
pub enum ToolCallContent {
    /// 文本/图片等内容块。
    Content(ContentBlock),
    /// 文件 diff。
    Diff {
        /// 文件路径。
        path: String,
        /// 旧文本（新建文件时为 `None`）。
        old_text: Option<String>,
        /// 新文本。
        new_text: String,
    },
    /// 关联终端。
    Terminal {
        /// 终端 id。
        terminal_id: String,
    },
    /// 未知片段。
    Unknown(Value),
}

impl ToolCallContent {
    fn from_value(value: &Value) -> Self {
        let Some(object) = value.as_object() else {
            return Self::Unknown(value.clone());
        };
        match get_str(object, "type", "type").unwrap_or_default().as_str() {
            "content" => Self::Content(ContentBlock::from_value(
                object.get("content").unwrap_or(&Value::Null),
            )),
            "diff" => Self::Diff {
                path: get_str(object, "path", "path").unwrap_or_default(),
                old_text: get_str(object, "oldText", "old_text"),
                new_text: get_str(object, "newText", "new_text").unwrap_or_default(),
            },
            "terminal" => Self::Terminal {
                terminal_id: get_str(object, "terminalId", "terminal_id").unwrap_or_default(),
            },
            _ => Self::Unknown(value.clone()),
        }
    }
}

/// 工具调用涉及的位置（文件 + 行号）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolCallLocation {
    /// 文件路径。
    pub path: String,
    /// 行号（1-based）。
    pub line: Option<u64>,
}

/// 一次完整的工具调用（`session/update` 的 `tool_call`）。
#[derive(Clone, Debug, Default)]
pub struct ToolCall {
    /// 工具调用 id（后续 `tool_call_update` 用它定位）。
    pub tool_call_id: String,
    /// 标题（Agent 生成的展示文本）。
    pub title: String,
    /// 类别。
    pub kind: ToolKind,
    /// 状态。
    pub status: ToolCallStatus,
    /// 内容片段。
    pub content: Vec<ToolCallContent>,
    /// 涉及位置。
    pub locations: Vec<ToolCallLocation>,
    /// 原始输入参数。
    pub raw_input: Option<Value>,
    /// 原始输出。
    pub raw_output: Option<Value>,
    /// 原始 JSON。
    pub raw: Value,
}

impl ToolCall {
    /// 从 JSON 解析（缺 `toolCallId` 时退回空串，由调用方决定是否丢弃）。
    pub fn from_value(value: &Value) -> Self {
        let object = value.as_object().cloned().unwrap_or_default();
        let kind = get_str(&object, "kind", "kind").unwrap_or_default();
        let status = get_str(&object, "status", "status").unwrap_or_default();
        Self {
            tool_call_id: get_str(&object, "toolCallId", "tool_call_id").unwrap_or_default(),
            title: get_str(&object, "title", "title").unwrap_or_default(),
            kind: ToolKind::parse(&kind),
            status: ToolCallStatus::parse(&status),
            content: get_array(&object, "content", "content")
                .iter()
                .map(ToolCallContent::from_value)
                .collect(),
            locations: get_array(&object, "locations", "locations")
                .iter()
                .filter_map(|location| location.as_object())
                .map(|location| ToolCallLocation {
                    path: get_str(location, "path", "path").unwrap_or_default(),
                    line: location.get("line").and_then(Value::as_u64),
                })
                .collect(),
            raw_input: object
                .get("rawInput")
                .or_else(|| object.get("raw_input"))
                .cloned(),
            raw_output: object
                .get("rawOutput")
                .or_else(|| object.get("raw_output"))
                .cloned(),
            raw: value.clone(),
        }
    }
}

/// `tool_call_update` 的增量字段：只有出现的字段才更新。
#[derive(Clone, Debug, Default)]
pub struct ToolCallUpdate {
    /// 定位用的工具调用 id。
    pub tool_call_id: String,
    /// 新标题。
    pub title: Option<String>,
    /// 新状态。
    pub status: Option<ToolCallStatus>,
    /// 新增/替换的内容片段。
    pub content: Option<Vec<ToolCallContent>>,
    /// 新输出。
    pub raw_output: Option<Value>,
    /// 原始 JSON。
    pub raw: Value,
}

impl ToolCallUpdate {
    /// 从 JSON 解析。
    pub fn from_value(value: &Value) -> Self {
        let object = value.as_object().cloned().unwrap_or_default();
        Self {
            tool_call_id: get_str(&object, "toolCallId", "tool_call_id").unwrap_or_default(),
            title: get_str(&object, "title", "title"),
            status: get_str(&object, "status", "status")
                .map(|status| ToolCallStatus::parse(&status)),
            content: object
                .get("content")
                .and_then(Value::as_array)
                .map(|items| items.iter().map(ToolCallContent::from_value).collect()),
            raw_output: object
                .get("rawOutput")
                .or_else(|| object.get("raw_output"))
                .cloned(),
            raw: value.clone(),
        }
    }
}

// ── 计划 / 命令 / 模式 ─────────────────────────────────────────────────────

/// 计划条目的优先级。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanPriority {
    /// 高。
    High,
    /// 中。
    Medium,
    /// 低。
    Low,
    /// 未知。
    Unknown(String),
}

impl PlanPriority {
    fn parse(value: &str) -> Self {
        match value {
            "high" => Self::High,
            "medium" => Self::Medium,
            "low" => Self::Low,
            other => Self::Unknown(other.to_string()),
        }
    }
}

/// 计划条目的状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanStatus {
    /// 待办。
    Pending,
    /// 进行中。
    InProgress,
    /// 已完成。
    Completed,
    /// 未知。
    Unknown(String),
}

impl PlanStatus {
    fn parse(value: &str) -> Self {
        match value {
            "pending" => Self::Pending,
            "in_progress" => Self::InProgress,
            "completed" => Self::Completed,
            other => Self::Unknown(other.to_string()),
        }
    }

    /// 是否未完成（交接时提取「未完成待办」用）。
    pub fn is_open(&self) -> bool {
        !matches!(self, Self::Completed)
    }
}

/// 计划中的一条。
#[derive(Clone, Debug)]
pub struct PlanEntry {
    /// 内容。
    pub content: String,
    /// 优先级。
    pub priority: PlanPriority,
    /// 状态。
    pub status: PlanStatus,
}

impl PlanEntry {
    fn from_value(value: &Value) -> Self {
        let object = value.as_object().cloned().unwrap_or_default();
        Self {
            content: get_str(&object, "content", "content").unwrap_or_default(),
            priority: PlanPriority::parse(
                &get_str(&object, "priority", "priority").unwrap_or_default(),
            ),
            status: PlanStatus::parse(&get_str(&object, "status", "status").unwrap_or_default()),
        }
    }
}

/// Agent 暴露的斜杠命令。
#[derive(Clone, Debug, Default)]
pub struct AvailableCommand {
    /// 命令名（不带 `/`）。
    pub name: String,
    /// 描述。
    pub description: String,
    /// 输入提示（可选）。
    pub input_hint: Option<String>,
}

impl AvailableCommand {
    fn from_value(value: &Value) -> Self {
        let object = value.as_object().cloned().unwrap_or_default();
        let input_hint = object
            .get("input")
            .and_then(Value::as_object)
            .and_then(|input| get_str(input, "hint", "hint"));
        Self {
            name: get_str(&object, "name", "name").unwrap_or_default(),
            description: get_str(&object, "description", "description").unwrap_or_default(),
            input_hint,
        }
    }
}

// ── session/update ─────────────────────────────────────────────────────────

/// 一条 `session/update` 通知（已归一化）。
#[derive(Clone, Debug)]
pub enum SessionUpdate {
    /// 用户消息回显（部分 Agent 会把用户输入也推一份）。
    UserMessageChunk {
        /// 内容块。
        content: ContentBlock,
    },
    /// 助手正文增量。
    AgentMessageChunk {
        /// 内容块。
        content: ContentBlock,
    },
    /// 助手思考增量。
    AgentThoughtChunk {
        /// 内容块。
        content: ContentBlock,
    },
    /// 新的工具调用。
    ToolCall {
        /// 工具调用。
        tool_call: ToolCall,
    },
    /// 工具调用增量。
    ToolCallUpdate {
        /// 增量。
        update: ToolCallUpdate,
    },
    /// 计划更新。
    Plan {
        /// 全部条目。
        entries: Vec<PlanEntry>,
    },
    /// 可用命令更新。
    AvailableCommandsUpdate {
        /// 命令列表。
        commands: Vec<AvailableCommand>,
    },
    /// 当前模式更新。
    CurrentModeUpdate {
        /// 模式 id。
        current_mode_id: String,
    },
    /// 配置项更新（会话级模型/推理强度等，原样保留）。
    ConfigOptionUpdate {
        /// 原始 JSON。
        raw: Value,
    },
    /// 未知更新类型（保留原始 JSON）。
    Unknown {
        /// `sessionUpdate` 字段的取值。
        kind: String,
        /// 原始 JSON。
        raw: Value,
    },
}

impl SessionUpdate {
    /// 从 `session/update` 通知的 `params.update` 解析。
    pub fn from_value(value: &Value) -> Self {
        let object = value.as_object().cloned().unwrap_or_default();
        let kind = get_str(&object, "sessionUpdate", "session_update").unwrap_or_default();
        match kind.as_str() {
            "user_message_chunk" => Self::UserMessageChunk {
                content: ContentBlock::from_value(object.get("content").unwrap_or(&Value::Null)),
            },
            "agent_message_chunk" => Self::AgentMessageChunk {
                content: ContentBlock::from_value(object.get("content").unwrap_or(&Value::Null)),
            },
            "agent_thought_chunk" => Self::AgentThoughtChunk {
                content: ContentBlock::from_value(object.get("content").unwrap_or(&Value::Null)),
            },
            "tool_call" => Self::ToolCall {
                tool_call: ToolCall::from_value(value),
            },
            "tool_call_update" => Self::ToolCallUpdate {
                update: ToolCallUpdate::from_value(value),
            },
            "plan" => Self::Plan {
                entries: get_array(&object, "entries", "entries")
                    .iter()
                    .map(PlanEntry::from_value)
                    .collect(),
            },
            "available_commands_update" => Self::AvailableCommandsUpdate {
                commands: get_array(&object, "availableCommands", "available_commands")
                    .iter()
                    .map(AvailableCommand::from_value)
                    .collect(),
            },
            "current_mode_update" => Self::CurrentModeUpdate {
                current_mode_id: get_str(&object, "currentModeId", "current_mode_id")
                    .unwrap_or_default(),
            },
            "config_option_update" => Self::ConfigOptionUpdate { raw: value.clone() },
            _ => Self::Unknown {
                kind,
                raw: value.clone(),
            },
        }
    }
}

// ── 权限 ───────────────────────────────────────────────────────────────────

/// 权限选项的语义类别。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PermissionOptionKind {
    /// 允许一次。
    AllowOnce,
    /// 总是允许（本会话内）。
    AllowAlways,
    /// 拒绝一次。
    RejectOnce,
    /// 总是拒绝。
    RejectAlways,
    /// 未知类别。
    Unknown(String),
}

impl PermissionOptionKind {
    fn parse(value: &str) -> Self {
        match value {
            "allow_once" => Self::AllowOnce,
            "allow_always" => Self::AllowAlways,
            "reject_once" => Self::RejectOnce,
            "reject_always" => Self::RejectAlways,
            other => Self::Unknown(other.to_string()),
        }
    }

    /// 是否是「允许」类选项（UI 上默认高亮第一个允许项）。
    pub fn is_allow(&self) -> bool {
        matches!(self, Self::AllowOnce | Self::AllowAlways)
    }

    /// 作用域提示（审批按钮上展示「本次 / 本会话 / 始终」）。
    pub fn scope_label(&self) -> Option<&'static str> {
        match self {
            Self::AllowOnce | Self::RejectOnce => Some("本次"),
            Self::AllowAlways => Some("本会话"),
            Self::RejectAlways => Some("始终"),
            Self::Unknown(_) => None,
        }
    }
}

/// 一个可选的审批选项。
#[derive(Clone, Debug)]
pub struct PermissionOption {
    /// 回传给 Agent 的 id。
    pub option_id: String,
    /// 展示名。
    pub name: String,
    /// 语义类别。
    pub kind: PermissionOptionKind,
}

impl PermissionOption {
    fn from_value(value: &Value) -> Self {
        let object = value.as_object().cloned().unwrap_or_default();
        Self {
            option_id: get_str(&object, "optionId", "option_id").unwrap_or_default(),
            name: get_str(&object, "name", "name").unwrap_or_default(),
            kind: PermissionOptionKind::parse(
                &get_str(&object, "kind", "kind").unwrap_or_default(),
            ),
        }
    }
}

/// `session/request_permission` 的归一化请求。
#[derive(Clone, Debug)]
pub struct PermissionRequest {
    /// 会话 id。
    pub session_id: String,
    /// 触发审批的工具调用。
    pub tool_call: ToolCall,
    /// 可选选项。
    pub options: Vec<PermissionOption>,
}

impl PermissionRequest {
    /// 从通知参数解析。
    pub fn from_params(params: &Value) -> Self {
        let object = params.as_object().cloned().unwrap_or_default();
        Self {
            session_id: get_str(&object, "sessionId", "session_id").unwrap_or_default(),
            tool_call: ToolCall::from_value(
                object
                    .get("toolCall")
                    .or_else(|| object.get("tool_call"))
                    .unwrap_or(&Value::Null),
            ),
            options: get_array(&object, "options", "options")
                .iter()
                .map(PermissionOption::from_value)
                .collect(),
        }
    }
}

/// 权限审批的结论。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PermissionOutcome {
    /// 选中了某个选项。
    Selected {
        /// 选项 id。
        option_id: String,
    },
    /// 用户取消（关闭审批卡/中止回合）。
    Cancelled,
}

impl PermissionOutcome {
    /// 转成 ACP 的 `outcome` 字段。
    pub fn to_value(&self) -> Value {
        match self {
            Self::Selected { option_id } => serde_json::json!({
                "outcome": "selected",
                "optionId": option_id,
            }),
            Self::Cancelled => serde_json::json!({ "outcome": "cancelled" }),
        }
    }
}

// ── 结构化提问 ─────────────────────────────────────────────────────────────

/// 一张表单最多接受的题目数；超出按不认识的表单一律拒绝。
pub const MAX_QUESTIONS: usize = 32;
/// 一道题最多接受的选项数。
pub const MAX_QUESTION_OPTIONS: usize = 64;
/// 题目标题最大字符数。
pub const MAX_QUESTION_TITLE_CHARS: usize = 200;
/// 题目说明最大字符数。
pub const MAX_QUESTION_DESCRIPTION_CHARS: usize = 500;
/// 表单顶部说明最大字符数。
pub const MAX_QUESTION_MESSAGE_CHARS: usize = 2000;

fn cap_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut capped: String = text.chars().take(max.saturating_sub(1)).collect();
    capped.push('…');
    capped
}

/// 一道选择题的选项。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionOption {
    /// 回传给 Agent 的值。
    pub value: String,
    /// 展示标题（会按 [`MAX_QUESTION_TITLE_CHARS`] 截断）。
    pub label: String,
    /// 选项说明（可空，按 [`MAX_QUESTION_DESCRIPTION_CHARS`] 截断）。
    pub description: Option<String>,
}

/// 表单里的一道问题。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    /// 主字段 key（单选/多选/自由文本字段）。
    pub key: String,
    /// 题目标题。
    pub title: String,
    /// 题目说明。
    pub description: Option<String>,
    /// 预设选项（自由文本题为空）。
    pub options: Vec<QuestionOption>,
    /// 是否多选。
    pub multi_select: bool,
    /// 是否接受用户自己输入的文本。
    pub allows_text: bool,
    /// 选择题的 `_other` 附属字段（自由文本题与无 `_other` 的题为 `None`）。
    pub other_key: Option<String>,
    /// 选项列表里表示「其他」的取值；配 `_other` 字段时由自定义文本替代。
    pub other_value: Option<String>,
    /// 是否必填（必答题没答时不能提交 Accept）。
    pub required: bool,
}

impl Question {
    /// 该题在给定答项下是否已有有效回答。
    pub fn is_answered(&self, answer: &QuestionAnswer) -> bool {
        let text = answer.text.trim();
        if self.options.is_empty() {
            return !text.is_empty();
        }
        if answer
            .choices
            .iter()
            .any(|&index| index < self.options.len())
        {
            return true;
        }
        // 纯文本只有在 `_other` 存在、且不是「必答但没有 other 选项」时才算
        // 答了本题；否则 Accept 会缺必答主字段（解析期也会拒绝这种配对）。
        !text.is_empty()
            && self.other_key.is_some()
            && (!self.required || self.other_value.is_some())
    }

    /// 这题当前选中的取值（按选项顺序，去重）。
    fn picked_values(&self, choices: &[usize]) -> Vec<String> {
        let mut indices: Vec<usize> = choices
            .iter()
            .copied()
            .filter(|&index| index < self.options.len())
            .collect();
        indices.sort_unstable();
        indices.dedup();
        let mut picked: Vec<String> = Vec::with_capacity(indices.len());
        for index in indices {
            let value = self.options[index].value.clone();
            if !picked.contains(&value) {
                picked.push(value);
            }
        }
        picked
    }
}

/// 题目在 JSON Schema 属性里的自然顺序：`q2` 排在 `q10` 前、`question_2` 排在 `question_10` 前。
fn natural_key_order(a: &str, b: &str) -> std::cmp::Ordering {
    fn split(key: &str) -> (&str, Option<u64>) {
        let digits = key.chars().rev().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 {
            return (key, None);
        }
        let split_at = key.len() - digits;
        match key[split_at..].parse::<u64>() {
            Ok(number) => (&key[..split_at], Some(number)),
            Err(_) => (key, None),
        }
    }
    match (split(a), split(b)) {
        ((prefix_a, Some(number_a)), (prefix_b, Some(number_b))) if prefix_a == prefix_b => {
            number_a.cmp(&number_b)
        }
        _ => a.cmp(b),
    }
}

fn parse_question_options(list: &Value) -> Option<Vec<QuestionOption>> {
    let items = list.as_array()?;
    if items.is_empty() || items.len() > MAX_QUESTION_OPTIONS {
        return None;
    }
    let mut options: Vec<QuestionOption> = Vec::with_capacity(items.len());
    for item in items {
        match item {
            Value::String(value) => {
                let label = value.trim();
                if label.is_empty() {
                    return None;
                }
                options.push(QuestionOption {
                    value: value.clone(),
                    label: cap_chars(label, MAX_QUESTION_TITLE_CHARS),
                    description: None,
                });
            }
            Value::Object(option) => {
                let value = option.get("const").and_then(Value::as_str)?;
                if value.trim().is_empty() {
                    return None;
                }
                let title = option.get("title").and_then(Value::as_str)?;
                let title = title.trim();
                if title.is_empty() {
                    return None;
                }
                let description = option
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(|text| cap_chars(text, MAX_QUESTION_DESCRIPTION_CHARS));
                options.push(QuestionOption {
                    value: value.to_string(),
                    label: cap_chars(title, MAX_QUESTION_TITLE_CHARS),
                    description,
                });
            }
            _ => return None,
        }
    }
    if options.iter().enumerate().any(|(index, option)| {
        options[..index]
            .iter()
            .any(|known| known.value == option.value)
    }) {
        return None;
    }
    Some(options)
}

/// 字段是不是「选择题」（string + oneOf/enum，或 array + items 选项）。
fn is_choice_field(field: &Map<String, Value>) -> bool {
    match field.get("type").and_then(Value::as_str) {
        Some("string") => field.get("oneOf").is_some() || field.get("enum").is_some(),
        Some("array") => true,
        _ => false,
    }
}

/// 字段是不是「纯文本题」（string，且没有 oneOf/enum）。
fn is_open_text_field(field: &Map<String, Value>) -> bool {
    field.get("type").and_then(Value::as_str) == Some("string")
        && field.get("oneOf").is_none()
        && field.get("enum").is_none()
}

fn choice_options(field: &Map<String, Value>) -> Option<Vec<QuestionOption>> {
    match field.get("type").and_then(Value::as_str)? {
        "string" => {
            let list = field.get("oneOf").or_else(|| field.get("enum"))?;
            parse_question_options(list)
        }
        "array" => {
            let items = field.get("items")?.as_object()?;
            let list = items
                .get("anyOf")
                .or_else(|| items.get("oneOf"))
                .or_else(|| items.get("enum"))?;
            parse_question_options(list)
        }
        _ => None,
    }
}

/// 把 `requestedSchema` 解析成题目列表；不是可展示的表单（未知类型、空选项、
/// 重复选项、必填的 `_other` 等）返回 `None`。
pub fn parse_question_form(schema: &Value) -> Option<Vec<Question>> {
    let root = schema.as_object()?;
    if let Some(kind) = root.get("type").and_then(Value::as_str) {
        if kind != "object" {
            return None;
        }
    }
    let properties = root.get("properties")?.as_object()?;
    if properties.is_empty() {
        return None;
    }
    let required: Vec<&str> = match root.get("required") {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
        Some(Value::Null) | None => Vec::new(),
        Some(_) => return None,
    };
    let mut keys: Vec<&str> = properties.keys().map(String::as_str).collect();
    keys.sort_by(|a, b| natural_key_order(a, b));

    // 先配对 `x` 与 `x_other`：`x` 是选择题、`x_other` 是纯文本。
    let mut paired_other: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    let mut consumed: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for key in &keys {
        let Some(base) = key.strip_suffix("_other") else {
            continue;
        };
        if base.is_empty() || !properties.contains_key(base) {
            continue;
        }
        let base_field = properties.get(base)?.as_object()?;
        let other_field = properties.get(*key)?.as_object()?;
        if !is_choice_field(base_field) || !is_open_text_field(other_field) {
            return None;
        }
        if required.contains(key) {
            return None;
        }
        paired_other.insert(base, *key);
        consumed.insert(*key);
    }

    let mut questions: Vec<Question> = Vec::new();
    for key in &keys {
        if consumed.contains(key) {
            continue;
        }
        if key.is_empty() || key.chars().count() > MAX_QUESTION_TITLE_CHARS {
            return None;
        }
        let field = properties.get(*key)?.as_object()?;
        let other_key = paired_other.get(key).map(|value| (*value).to_string());
        let is_choice = is_choice_field(field);
        if !is_choice && !is_open_text_field(field) {
            return None;
        }
        // 孤儿 `_other`（没有主字段）按 agy 的开放式问题处理；有主字段但主字段不是
        // 选择题时已在上面的配对循环里拒绝。
        if key.ends_with("_other") && !is_open_text_field(field) {
            return None;
        }
        let raw_title = field
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|title| !title.is_empty());
        let title = cap_chars(raw_title.unwrap_or(key), MAX_QUESTION_TITLE_CHARS);
        let description = field
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(|text| cap_chars(text, MAX_QUESTION_DESCRIPTION_CHARS));
        let is_required = required.contains(key);
        if !is_choice {
            questions.push(Question {
                key: (*key).to_string(),
                title,
                description,
                options: Vec::new(),
                multi_select: false,
                allows_text: true,
                other_key: None,
                other_value: None,
                required: is_required,
            });
            continue;
        }
        let multi_select = field.get("type").and_then(Value::as_str) == Some("array");
        let mut options = choice_options(field)?;
        let mut other_value = None;
        if other_key.is_some() {
            if let Some(position) = options
                .iter()
                .position(|option| option.value.eq_ignore_ascii_case("other"))
            {
                let option = options.remove(position);
                other_value = Some(option.value);
            }
        }
        if options.is_empty() {
            return None;
        }
        // 必答选择题配了 `_other` 却没有 `other` 选项：用户只填自定义文本时主字段
        // 会被省略，Accept 就违反 Agent 自己的 required 约束（agy 的表单没有
        // required，不受影响；Droid 配了 `other` 选项）。解析期直接拒绝配对。
        if is_required && other_key.is_some() && other_value.is_none() {
            return None;
        }
        questions.push(Question {
            key: (*key).to_string(),
            title,
            description,
            options,
            multi_select,
            allows_text: other_key.is_some(),
            other_key,
            other_value,
            required: is_required,
        });
        if questions.len() > MAX_QUESTIONS {
            return None;
        }
    }
    if questions.is_empty() || questions.len() > MAX_QUESTIONS {
        return None;
    }
    Some(questions)
}

/// 用户对一道题的回答（选项下标 + 自定义文本）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuestionAnswer {
    /// 题目下标（对应 [`QuestionRequest::questions`]）。
    pub question: usize,
    /// 选中的选项下标（按选项顺序；重复下标在映射时去掉）。
    pub choices: Vec<usize>,
    /// 自定义文本或自由文本。
    pub text: String,
}

/// 用户对一张提问表单的最终动作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuestionAction {
    /// 提交回答。
    Accept,
    /// 拒绝回答（Agent 可按跳过处理）。
    Decline,
    /// 取消（用户中止 / 请求撤回）。
    Cancel,
}

/// 已确定的提问答复：动作 + （仅 Accept 时）表单 content。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionReply {
    /// 用户动作。
    pub action: QuestionAction,
    /// 表单 content（仅 Accept 使用）。
    pub content: Option<Map<String, Value>>,
}

impl QuestionReply {
    /// 构造一次接受答复。
    pub fn accept(content: Map<String, Value>) -> Self {
        Self {
            action: QuestionAction::Accept,
            content: Some(content),
        }
    }

    /// 构造一次拒绝 / 取消答复。
    pub fn from_action(action: QuestionAction) -> Self {
        Self {
            action,
            content: None,
        }
    }

    /// `elicitation/create` 的响应体。
    pub fn to_value(&self) -> Value {
        self.action.response(self.content.clone())
    }
}

impl QuestionAction {
    /// 线上的 `action` 字面量。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accept => "accept",
            Self::Decline => "decline",
            Self::Cancel => "cancel",
        }
    }

    /// `elicitation/create` 的响应体：只有 Accept 带 `content`。
    pub fn response(self, content: Option<Map<String, Value>>) -> Value {
        match self {
            Self::Accept => serde_json::json!({
                "action": "accept",
                "content": content.unwrap_or_default(),
            }),
            Self::Decline => serde_json::json!({ "action": "decline" }),
            Self::Cancel => serde_json::json!({ "action": "cancel" }),
        }
    }
}

/// `elicitation/create`（`mode: "form"`）的归一化提问请求。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionRequest {
    /// 会话 id（params 可能不带）。
    pub session_id: String,
    /// 触发提问的工具调用 id（可选）。
    pub tool_call_id: Option<String>,
    /// 表单顶部的说明文字。
    pub message: String,
    /// 题目列表。
    pub questions: Vec<Question>,
}

impl QuestionRequest {
    /// 解析 `elicitation/create` 的 params；不是 form 表单或 schema 不支持时返回 `None`。
    pub fn from_params(params: &Value) -> Option<Self> {
        let root = params.as_object()?;
        if root.get("mode").and_then(Value::as_str) != Some("form") {
            return None;
        }
        let schema = root
            .get("requestedSchema")
            .or_else(|| root.get("requested_schema"))?;
        let questions = parse_question_form(schema)?;
        let message = root
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(|text| cap_chars(text, MAX_QUESTION_MESSAGE_CHARS))
            .unwrap_or_default();
        let session_id = root
            .get("sessionId")
            .or_else(|| root.get("session_id"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let tool_call_id = root
            .get("toolCallId")
            .or_else(|| root.get("tool_call_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string);
        Some(Self {
            session_id,
            tool_call_id,
            message,
            questions,
        })
    }

    /// 卡片标题：优先表单 message，没有就用第一题标题。
    pub fn title(&self) -> String {
        if !self.message.is_empty() {
            self.message.clone()
        } else {
            self.questions
                .first()
                .map(|question| question.title.clone())
                .unwrap_or_default()
        }
    }

    /// 把答项映射成表单 `content`；必答题未答或没有任何可发送字段时返回 `None`。
    pub fn answer_content(&self, answers: &[QuestionAnswer]) -> Option<Map<String, Value>> {
        question_answer_content(&self.questions, answers)
    }
}

/// 将题目与答项映射成 `elicitation/create` 的 `content` 字段。
///
/// 选择题按选项值回写；带 `_other` 的选择题把自定义文本写进 `_other` 字段
/// （Droid 风格：选项里有 `other` 时同时回写 `other` 选项值）；自由文本题写回
/// 自己的字段；必答题没答或最终没有字段可发时返回 `None`。
pub fn question_answer_content(
    questions: &[Question],
    answers: &[QuestionAnswer],
) -> Option<Map<String, Value>> {
    let mut content = Map::new();
    let mut answered = vec![false; questions.len()];
    for answer in answers {
        let Some(question) = questions.get(answer.question) else {
            continue;
        };
        let text = answer.text.trim();
        if question.options.is_empty() {
            if text.is_empty() {
                continue;
            }
            content.insert(question.key.clone(), Value::String(text.to_string()));
            answered[answer.question] = true;
            continue;
        }
        let mut picked = question.picked_values(&answer.choices);
        let mut has_answer = false;
        if !text.is_empty() && question.other_key.is_some() {
            if let Some(other_key) = &question.other_key {
                content.insert(other_key.clone(), Value::String(text.to_string()));
                has_answer = true;
            }
            if question.multi_select {
                if let Some(other_value) = &question.other_value {
                    if !picked.iter().any(|known| known == other_value) {
                        picked.push(other_value.clone());
                    }
                }
            }
        }
        if question.multi_select {
            if !picked.is_empty() {
                content.insert(
                    question.key.clone(),
                    Value::Array(picked.into_iter().map(Value::String).collect()),
                );
                has_answer = true;
            }
        } else if !text.is_empty() && question.other_value.is_some() {
            // Droid 风格：选项里的 `other` 由自定义文本替代，文本优先于已选项。
            if let Some(other_value) = &question.other_value {
                content.insert(question.key.clone(), Value::String(other_value.clone()));
                has_answer = true;
            }
        } else if let Some(value) = picked.first() {
            content.insert(question.key.clone(), Value::String(value.clone()));
            has_answer = true;
        }
        if has_answer {
            answered[answer.question] = true;
        }
    }
    for (index, question) in questions.iter().enumerate() {
        if !question.required {
            continue;
        }
        if !answered[index] {
            return None;
        }
        // 必答选择题必须真正回写主字段（只填 `_other` 文本不算答了本题）。
        if !question.options.is_empty() && !content.contains_key(&question.key) {
            return None;
        }
    }
    if content.is_empty() {
        None
    } else {
        Some(content)
    }
}

// ── 会话 ───────────────────────────────────────────────────────────────────

/// MCP server 的环境变量。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EnvVar {
    /// 变量名。
    pub name: String,
    /// 变量值。
    pub value: String,
}

/// MCP server 的传输方式（ACP `mcpServers` 条目的判别字段）。
///
/// ACP 规范里 `mcpServers` 是带 `type` 判别字段的联合：`stdio` 条目带
/// `command` / `args` / `env`，`http` 与 `sse` 条目带 `url` / `headers`。
/// 序列化时 `type` 一律写出（省略会让严格实现把它当成未知形态拒收）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpTransport {
    /// 本地子进程。
    #[default]
    Stdio,
    /// 远程 HTTP（Streamable HTTP）。
    Http,
    /// 远程 SSE。
    Sse,
}

impl McpTransport {
    /// 落库 / 配置里的字面量。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::Http => "http",
            Self::Sse => "sse",
        }
    }

    /// 从字面量还原（不认识的一律 `None`，由调用方决定是拒绝还是降级）。
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "stdio" => Some(Self::Stdio),
            "http" | "streamable-http" | "streamable_http" => Some(Self::Http),
            "sse" => Some(Self::Sse),
            _ => None,
        }
    }

    /// 是否远程（http / sse）。
    pub fn is_remote(self) -> bool {
        !matches!(self, Self::Stdio)
    }
}

/// 传给 Agent 的 MCP server 配置（`session/new` 的 `mcpServers`）。
///
/// stdio 与远程两种形态共用一个结构，**序列化必须逐字段对齐 ACP v1 的
/// `McpServer` 联合**（`@agentclientprotocol/sdk` 用 Zod 严格校验，缺一个
/// 必填字段整帧就被 `-32602 Invalid params` 打回）：
///
/// - stdio：`{ name, command, args, env }`，**没有 `type` 字段**，`args` 与
///   `env` 即使为空也必须写出；
/// - http / sse：`{ name, type, url, headers }`，`headers` 即使为空也必须写出。
///
/// 反序列化时 `type` 缺省按 stdio 处理（官方 schema 的 stdio 分支没有判别字段），
/// 缺失的 `args` / `env` / `headers` 按空数组补齐，兼容旧版本写出的报文。
#[derive(Clone, Debug, Default)]
pub struct McpServerConfig {
    /// 名称（Agent 侧展示用）。
    pub name: String,
    /// 传输方式。
    pub transport: McpTransport,
    /// 启动命令（仅 stdio）。
    pub command: Option<String>,
    /// 命令参数（仅 stdio）。
    pub args: Vec<String>,
    /// 环境变量（仅 stdio）。
    pub env: Vec<EnvVar>,
    /// 远程地址（仅 http / sse）。
    pub url: Option<String>,
    /// 远程请求头（仅 http / sse，例如 `Authorization: Bearer …`）。
    pub headers: Vec<EnvVar>,
}

impl Serialize for McpServerConfig {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;

        match self.transport {
            McpTransport::Stdio => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("name", &self.name)?;
                // 空 command 也写出：Zod 要求 `command: string`，缺字段直接拒收。
                map.serialize_entry("command", self.command.as_deref().unwrap_or_default())?;
                map.serialize_entry("args", &self.args)?;
                map.serialize_entry("env", &self.env)?;
                map.end()
            }
            McpTransport::Http | McpTransport::Sse => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("name", &self.name)?;
                map.serialize_entry("type", self.transport.as_str())?;
                map.serialize_entry("url", self.url.as_deref().unwrap_or_default())?;
                map.serialize_entry("headers", &self.headers)?;
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for McpServerConfig {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Raw {
            name: String,
            #[serde(rename = "type", default)]
            transport: McpTransport,
            #[serde(default)]
            command: Option<String>,
            #[serde(default)]
            args: Vec<String>,
            #[serde(default)]
            env: Vec<EnvVar>,
            #[serde(default)]
            url: Option<String>,
            #[serde(default)]
            headers: Vec<EnvVar>,
        }

        let raw = Raw::deserialize(deserializer)?;
        Ok(Self {
            name: raw.name,
            transport: raw.transport,
            command: raw.command,
            args: raw.args,
            env: raw.env,
            url: raw.url,
            headers: raw.headers,
        })
    }
}

impl McpServerConfig {
    /// 用命令与参数构造一个 stdio 条目（无 env）。
    pub fn new(name: impl Into<String>, command: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            name: name.into(),
            transport: McpTransport::Stdio,
            command: Some(command.into()),
            args,
            env: Vec::new(),
            url: None,
            headers: Vec::new(),
        }
    }

    /// 构造一个远程条目（http / sse）。
    ///
    /// `transport` 传 `Stdio` 时退回 [`Self::new`] 的形态是不合理的，因此这里
    /// 只接受远程形态；调用方拿到的 `None` 表示「这个 transport 不能建远程条目」。
    pub fn remote(
        name: impl Into<String>,
        transport: McpTransport,
        url: impl Into<String>,
    ) -> Option<Self> {
        if !transport.is_remote() {
            return None;
        }
        Some(Self {
            name: name.into(),
            transport,
            command: None,
            args: Vec::new(),
            env: Vec::new(),
            url: Some(url.into()),
            headers: Vec::new(),
        })
    }

    /// 追加一个环境变量（stdio 条目用）。
    pub fn with_env(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push(EnvVar {
            name: name.into(),
            value: value.into(),
        });
        self
    }

    /// 追加一个请求头（远程条目用）。
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push(EnvVar {
            name: name.into(),
            value: value.into(),
        });
        self
    }

    /// 序列化前的自检：stdio 必须有 command，远程必须有 url。
    ///
    /// 返回中文原因，调用方决定是丢弃这条还是整批失败。
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("MCP Server 名称不能为空".to_string());
        }
        match self.transport {
            McpTransport::Stdio => {
                if self
                    .command
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("")
                    .is_empty()
                {
                    return Err(format!(
                        "MCP Server `{}` 是 stdio 但缺少 command",
                        self.name
                    ));
                }
            }
            McpTransport::Http | McpTransport::Sse => {
                let url = self.url.as_deref().map(str::trim).unwrap_or("");
                if url.is_empty() {
                    return Err(format!(
                        "MCP Server `{}` 是 {} 但缺少 url",
                        self.name,
                        self.transport.as_str()
                    ));
                }
                let lower = url.to_ascii_lowercase();
                if !(lower.starts_with("http://") || lower.starts_with("https://")) {
                    return Err(format!(
                        "MCP Server `{}` 的 url 必须是 http(s) 地址：{url}",
                        self.name
                    ));
                }
            }
        }
        Ok(())
    }
}

/// `session/new` 请求参数。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSessionParams {
    /// 工作目录（绝对路径）。
    pub cwd: String,
    /// MCP server 列表。
    pub mcp_servers: Vec<McpServerConfig>,
}

/// `session/load` 请求参数。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadSessionParams {
    /// Agent 侧的会话 id。
    pub session_id: String,
    /// 工作目录。
    pub cwd: String,
    /// MCP server 列表。
    pub mcp_servers: Vec<McpServerConfig>,
    /// 扩展字段（例如把外部 transcript 路径塞进 `_meta.externalPath`）。
    #[serde(rename = "_meta", skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
}

/// 会话可用的模型。
#[derive(Clone, Debug, Default)]
pub struct SessionModels {
    /// 当前模型 id。
    pub current_model_id: String,
    /// 可选模型。
    pub available: Vec<ModelInfo>,
    /// `configOptions` 里承载模型的 `configId`（如 `pi-acp` 的 `model`）。
    ///
    /// 有它时，`session/set_model` 返回 -32601 可降级为
    /// `session/set_config_option { configId, value }`。
    pub config_option_id: Option<String>,
}

/// 单个模型信息。
#[derive(Clone, Debug, Default)]
pub struct ModelInfo {
    /// 模型 id。
    pub model_id: String,
    /// 名称。
    pub name: String,
    /// 描述。
    pub description: Option<String>,
}

/// 会话可用的模式。
#[derive(Clone, Debug, Default)]
pub struct SessionModes {
    /// 当前模式 id。
    pub current_mode_id: String,
    /// 可选模式。
    pub available: Vec<ModeInfo>,
    /// `configOptions` 里承载模式的 `configId`（如 `pi-acp` 的 `mode`）。
    pub config_option_id: Option<String>,
}

/// 单个模式信息。
#[derive(Clone, Debug, Default)]
pub struct ModeInfo {
    /// 模式 id。
    pub id: String,
    /// 名称。
    pub name: String,
    /// 描述。
    pub description: Option<String>,
}

/// 会话可用的思考强度（`configOptions` 里 category 为 `thought_level` 的项）。
///
/// 只有支持推理强度调节的 Agent 才会报（如 codex-acp 的
/// `reasoning_effort`）；没有独立的 `session/set_*` 方法，切换一律走
/// `session/set_config_option`。
#[derive(Clone, Debug, Default)]
pub struct SessionEfforts {
    /// 当前思考强度 id。
    pub current_effort_id: String,
    /// 可选强度。
    pub available: Vec<EffortInfo>,
    /// `configOptions` 里承载强度的 `configId`（如 `reasoning_effort`）。
    pub config_option_id: Option<String>,
}

/// 单个思考强度信息。
#[derive(Clone, Debug, Default)]
pub struct EffortInfo {
    /// 强度 id（`low` / `medium` / `high` …）。
    pub id: String,
    /// 名称。
    pub name: String,
    /// 描述。
    pub description: Option<String>,
}

/// `session/new` / `session/load` / `session/fork` 的响应。
#[derive(Clone, Debug, Default)]
pub struct SessionInfo {
    /// Agent 侧会话 id。
    pub session_id: String,
    /// 模型信息。
    pub models: Option<SessionModels>,
    /// 模式信息。
    pub modes: Option<SessionModes>,
    /// 思考强度信息（仅支持推理强度调节的 Agent 会报）。
    pub efforts: Option<SessionEfforts>,
    /// 原始响应。
    pub raw: Value,
}

impl SessionInfo {
    /// 从响应 JSON 解析。
    pub fn from_value(value: &Value) -> AcpResult<Self> {
        let object = value
            .as_object()
            .ok_or_else(|| AcpError::protocol("会话响应必须是对象"))?;
        let session_id = get_str(object, "sessionId", "session_id")
            .filter(|id| !id.is_empty())
            .ok_or_else(|| AcpError::protocol("会话响应缺少 `sessionId`"))?;

        let mut models = get_object(object, "models", "models").map(|models| SessionModels {
            current_model_id: get_str(models, "currentModelId", "current_model_id")
                .unwrap_or_default(),
            available: get_array(models, "availableModels", "available_models")
                .iter()
                .filter_map(Value::as_object)
                .map(|model| ModelInfo {
                    model_id: get_str(model, "modelId", "model_id").unwrap_or_default(),
                    name: get_str(model, "name", "name").unwrap_or_default(),
                    description: get_str(model, "description", "description"),
                })
                .collect(),
            config_option_id: None,
        });
        let mut modes = get_object(object, "modes", "modes").map(|modes| SessionModes {
            current_mode_id: get_str(modes, "currentModeId", "current_mode_id").unwrap_or_default(),
            available: get_array(modes, "availableModes", "available_modes")
                .iter()
                .filter_map(Value::as_object)
                .map(|mode| ModeInfo {
                    id: get_str(mode, "id", "id").unwrap_or_default(),
                    name: get_str(mode, "name", "name").unwrap_or_default(),
                    description: get_str(mode, "description", "description"),
                })
                .collect(),
            config_option_id: None,
        });
        // 新式 `configOptions`：pi-acp / opencode / claude 只在这里暴露模型与模式，
        // 且没有 `session/set_model`；记下 `configId` 供切换时降级到
        // `session/set_config_option`。
        let mut efforts: Option<SessionEfforts> = None;
        for option in get_array(object, "configOptions", "config_options") {
            let Some(option) = option.as_object() else {
                continue;
            };
            // ACP v1 用 `id`，codex-acp 的 v2 帧用 `configId`；两者都认。
            let id = get_str(option, "configId", "config_id")
                .or_else(|| get_str(option, "id", "id"))
                .unwrap_or_default();
            if id.is_empty() {
                continue;
            }
            let category = get_str(option, "category", "category").unwrap_or_default();
            let current = get_str(option, "currentValue", "current_value").unwrap_or_default();
            let choices: Vec<(String, String, Option<String>)> =
                get_array(option, "options", "options")
                    .iter()
                    .filter_map(Value::as_object)
                    .map(|choice| {
                        (
                            get_str(choice, "value", "value").unwrap_or_default(),
                            get_str(choice, "name", "name").unwrap_or_default(),
                            get_str(choice, "description", "description"),
                        )
                    })
                    .collect();
            if category == "model" || id == "model" {
                let slot = models.get_or_insert_with(SessionModels::default);
                slot.config_option_id = Some(id.clone());
                if slot.current_model_id.is_empty() {
                    slot.current_model_id = current;
                }
                if slot.available.is_empty() {
                    slot.available = choices
                        .iter()
                        .map(|(value, name, description)| ModelInfo {
                            model_id: value.clone(),
                            name: name.clone(),
                            description: description.clone(),
                        })
                        .collect();
                }
            } else if category == "mode" || id == "mode" {
                let slot = modes.get_or_insert_with(SessionModes::default);
                slot.config_option_id = Some(id.clone());
                if slot.current_mode_id.is_empty() {
                    slot.current_mode_id = current;
                }
                if slot.available.is_empty() {
                    slot.available = choices
                        .iter()
                        .map(|(value, name, description)| ModeInfo {
                            id: value.clone(),
                            name: name.clone(),
                            description: description.clone(),
                        })
                        .collect();
                }
            } else if category == "thought_level"
                || category == "thinking"
                || id == "reasoning_effort"
                || id == "thought_level"
                || id == "effort"
            {
                let slot = efforts.get_or_insert_with(SessionEfforts::default);
                slot.config_option_id = Some(id.clone());
                if slot.current_effort_id.is_empty() {
                    slot.current_effort_id = current;
                }
                if slot.available.is_empty() {
                    slot.available = choices
                        .iter()
                        .map(|(value, name, description)| EffortInfo {
                            id: value.clone(),
                            name: name.clone(),
                            description: description.clone(),
                        })
                        .collect();
                }
            }
        }

        Ok(Self {
            session_id,
            models,
            modes,
            efforts,
            raw: value.clone(),
        })
    }
}

/// 回合结束原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopReason {
    /// 正常结束。
    EndTurn,
    /// 达到 token 上限。
    MaxTokens,
    /// 达到单回合请求上限。
    MaxTurnRequests,
    /// Agent 拒绝执行。
    Refusal,
    /// 被取消。
    Cancelled,
    /// 未知取值。
    Unknown(String),
}

impl StopReason {
    /// 从线上值解析。
    pub fn parse(value: &str) -> Self {
        match value {
            "end_turn" => Self::EndTurn,
            "max_tokens" => Self::MaxTokens,
            "max_turn_requests" => Self::MaxTurnRequests,
            "refusal" => Self::Refusal,
            "cancelled" => Self::Cancelled,
            other => Self::Unknown(other.to_string()),
        }
    }

    /// 稳定字符串。
    pub fn as_str(&self) -> &str {
        match self {
            Self::EndTurn => "end_turn",
            Self::MaxTokens => "max_tokens",
            Self::MaxTurnRequests => "max_turn_requests",
            Self::Refusal => "refusal",
            Self::Cancelled => "cancelled",
            Self::Unknown(value) => value,
        }
    }

    /// 是否是「被主动取消」。
    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
    }
}

/// token 用量。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// 输入 token。
    pub input_tokens: u64,
    /// 输出 token。
    pub output_tokens: u64,
    /// 命中缓存的输入 token。
    pub cache_read_tokens: u64,
    /// 写入缓存的 token。
    pub cache_write_tokens: u64,
    /// 总 token（部分 Agent 直接给）。
    pub total_tokens: u64,
}

impl Usage {
    /// 从 JSON 解析（缺字段按 0）。
    pub fn from_value(value: &Value) -> Self {
        let Some(object) = value.as_object() else {
            return Self::default();
        };
        Self {
            input_tokens: get_u64(object, &["inputTokens", "input_tokens"]),
            output_tokens: get_u64(object, &["outputTokens", "output_tokens"]),
            cache_read_tokens: get_u64(object, &["cacheReadTokens", "cache_read_tokens"]),
            cache_write_tokens: get_u64(object, &["cacheWriteTokens", "cache_write_tokens"]),
            total_tokens: get_u64(object, &["totalTokens", "total_tokens"]),
        }
    }

    /// 输入 + 输出（不含缓存）的总量，UI 上的「本回合用量」用这个。
    pub fn billable_tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
}

/// `session/prompt` 的响应。
#[derive(Clone, Debug)]
pub struct PromptResponse {
    /// 结束原因。
    pub stop_reason: StopReason,
    /// 用量。
    pub usage: Option<Usage>,
    /// 原始响应。
    pub raw: Value,
}

impl PromptResponse {
    /// 从响应 JSON 解析。
    pub fn from_value(value: &Value) -> Self {
        let object = value.as_object().cloned().unwrap_or_default();
        Self {
            stop_reason: StopReason::parse(
                &get_str(&object, "stopReason", "stop_reason").unwrap_or_default(),
            ),
            usage: object
                .get("usage")
                .filter(|usage| !usage.is_null())
                .map(Usage::from_value),
            raw: value.clone(),
        }
    }
}

/// 反向请求里携带的会话 id（`fs/*`、`terminal/*` 都有）。
pub fn session_id_of(params: &Value) -> Option<String> {
    params
        .as_object()
        .and_then(|object| get_str(object, "sessionId", "session_id"))
}

/// 拿到反向请求的 id（用于 `respond_permission` 定位）。
pub fn request_id_of(id: &RpcId) -> RpcId {
    id.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// stdio 条目必须**不带 `type`**，且 `args` / `env` 即使为空也要写出：
    /// `@agentclientprotocol/sdk` 的 Zod union 把这两项当必填，缺了就整帧 -32602。
    #[test]
    fn stdio_entry_matches_acp_schema() -> Result<(), Box<dyn std::error::Error>> {
        let config = McpServerConfig::new("files", "npx", Vec::new());
        let value = serde_json::to_value(&config)?;
        assert_eq!(
            value,
            serde_json::json!({
                "name": "files",
                "command": "npx",
                "args": [],
                "env": [],
            })
        );
        assert!(
            value.get("type").is_none(),
            "stdio 条目不该带 type：{value}"
        );
        assert!(value.get("url").is_none(), "stdio 条目不该带 url：{value}");
        assert!(
            value.get("headers").is_none(),
            "stdio 条目不该带 headers：{value}"
        );
        Ok(())
    }

    /// 带参数与环境变量的 stdio 条目：结构与官方 schema 一致，无多余字段。
    #[test]
    fn stdio_entry_with_args_and_env_serializes_flat() -> Result<(), Box<dyn std::error::Error>> {
        let config = McpServerConfig::new(
            "melody",
            "/Applications/melody.app/Contents/MacOS/melody-mcp-bridge",
            vec!["--stdio".to_string()],
        )
        .with_env("MELODY_MCP_TOKEN", "secret");
        let value = serde_json::to_value(&config)?;
        assert!(
            value.get("type").is_none(),
            "stdio 条目不该带 type：{value}"
        );
        assert_eq!(value["name"], "melody");
        assert_eq!(value["args"], serde_json::json!(["--stdio"]));
        assert_eq!(
            value["env"],
            serde_json::json!([{ "name": "MELODY_MCP_TOKEN", "value": "secret" }])
        );
        assert!(value.get("url").is_none(), "stdio 条目不该带 url：{value}");
        assert!(
            value.get("headers").is_none(),
            "stdio 条目不该带 headers：{value}"
        );
        Ok(())
    }

    /// 远程条目：`type` / `url` / `headers` 都存在，`headers` 为空也要写出。
    #[test]
    fn remote_entry_matches_acp_schema() -> Result<(), Box<dyn std::error::Error>> {
        let bare = McpServerConfig::remote("docs", McpTransport::Sse, "https://example.com/sse")
            .ok_or("远程条目构造失败")?;
        assert_eq!(
            serde_json::to_value(&bare)?,
            serde_json::json!({
                "name": "docs",
                "type": "sse",
                "url": "https://example.com/sse",
                "headers": [],
            })
        );

        let config = bare.with_header("Authorization", "Bearer abc");
        let value = serde_json::to_value(&config)?;
        assert_eq!(value["type"], "sse");
        assert_eq!(value["url"], "https://example.com/sse");
        assert_eq!(
            value["headers"],
            serde_json::json!([{ "name": "Authorization", "value": "Bearer abc" }])
        );
        assert!(
            value.get("command").is_none(),
            "远程条目不该带 command：{value}"
        );
        assert!(value.get("args").is_none(), "远程条目不该带 args：{value}");
        assert!(value.get("env").is_none(), "远程条目不该带 env：{value}");
        Ok(())
    }

    /// 往返：官方形态（stdio 无 `type`）能解析回同一个结构；旧报文也能读。
    #[test]
    fn entries_round_trip_through_json() -> Result<(), Box<dyn std::error::Error>> {
        let stdio = McpServerConfig::new("local", "/usr/bin/srv", Vec::new());
        let remote = McpServerConfig::remote("remote", McpTransport::Http, "https://x.test/mcp")
            .ok_or("远程条目构造失败")?
            .with_header("X-Token", "t");
        for config in [stdio, remote] {
            let text = serde_json::to_string(&config)?;
            let parsed: McpServerConfig = serde_json::from_str(&text)?;
            assert_eq!(parsed.name, config.name);
            assert_eq!(parsed.transport, config.transport);
            assert_eq!(parsed.command, config.command);
            assert_eq!(parsed.args, config.args);
            assert_eq!(parsed.env.len(), config.env.len());
            assert_eq!(parsed.url, config.url);
            assert_eq!(parsed.headers.len(), config.headers.len());
        }

        // 旧版本会写出 `type: "stdio"` 并省略 `args`：读回来按空数组补齐。
        let legacy: McpServerConfig =
            serde_json::from_str(r#"{"name":"a","type":"stdio","command":"srv","env":[]}"#)?;
        assert_eq!(legacy.transport, McpTransport::Stdio);
        assert!(legacy.args.is_empty(), "缺失的 args 应按空数组补齐");
        Ok(())
    }

    /// `session/new` 与 `session/load` 的 `mcpServers` 序列化完全一致。
    #[test]
    fn session_params_serialize_mcp_servers_per_schema() -> Result<(), Box<dyn std::error::Error>> {
        let servers = vec![
            McpServerConfig::new("a", "srv", Vec::new()),
            McpServerConfig::remote("b", McpTransport::Http, "https://x.test/mcp")
                .ok_or("远程条目构造失败")?,
        ];
        let expected = serde_json::json!([
            { "name": "a", "command": "srv", "args": [], "env": [] },
            { "name": "b", "type": "http", "url": "https://x.test/mcp", "headers": [] },
        ]);

        let new_params = NewSessionParams {
            cwd: "/tmp".to_string(),
            mcp_servers: servers.clone(),
        };
        let new_value = serde_json::to_value(&new_params)?;
        assert_eq!(new_value["mcpServers"], expected);

        let load_params = LoadSessionParams {
            session_id: "s-1".to_string(),
            cwd: "/tmp".to_string(),
            mcp_servers: servers,
            meta: None,
        };
        let load_value = serde_json::to_value(&load_params)?;
        assert_eq!(load_value["mcpServers"], expected);
        assert_eq!(load_value["sessionId"], "s-1");
        Ok(())
    }

    /// `configOptions` 是 pi-acp / opencode / claude 唯一暴露模型与模式的地方：
    /// 必须把 `configId` 与当前值/选项都读出来，供 -32601 时降级切换。
    #[test]
    fn config_options_expose_model_and_mode_config_ids() -> Result<(), Box<dyn std::error::Error>> {
        let value = serde_json::json!({
            "sessionId": "s-1",
            "configOptions": [
                {
                    "id": "model",
                    "category": "model",
                    "type": "select",
                    "currentValue": "magpie/mimo-pro",
                    "options": [
                        { "value": "magpie/mimo-pro", "name": "MiMo Pro", "description": null },
                        { "value": "magpie/deepseek-flash", "name": "DeepSeek Flash" },
                    ],
                },
                {
                    "id": "thought_level",
                    "category": "thought_level",
                    "type": "select",
                    "currentValue": "high",
                    "options": [{ "value": "high", "name": "High" }],
                },
                {
                    "id": "mode",
                    "category": "mode",
                    "type": "select",
                    "currentValue": "default",
                    "options": [{ "value": "default", "name": "默认" }],
                },
            ],
        });
        let info = SessionInfo::from_value(&value)?;
        let models = info.models.as_ref().ok_or("缺少模型配置")?;
        assert_eq!(models.config_option_id.as_deref(), Some("model"));
        assert_eq!(models.current_model_id, "magpie/mimo-pro");
        assert_eq!(models.available.len(), 2);
        assert_eq!(models.available[1].model_id, "magpie/deepseek-flash");
        let modes = info.modes.as_ref().ok_or("缺少模式配置")?;
        assert_eq!(modes.config_option_id.as_deref(), Some("mode"));
        assert_eq!(modes.current_mode_id, "default");
        assert_eq!(modes.available[0].id, "default");
        let efforts = info.efforts.as_ref().ok_or("缺少思考强度配置")?;
        assert_eq!(efforts.config_option_id.as_deref(), Some("thought_level"));
        assert_eq!(efforts.current_effort_id, "high");
        assert_eq!(efforts.available[0].id, "high");
        Ok(())
    }

    /// codex-acp 的 v2 帧用 `configId` 而不是 `id`，也要读到思考强度。
    #[test]
    fn config_options_accept_config_id_key_for_effort() -> Result<(), Box<dyn std::error::Error>> {
        let value = serde_json::json!({
            "sessionId": "s-1",
            "configOptions": [{
                "configId": "reasoning_effort",
                "category": "thought_level",
                "type": "select",
                "currentValue": "medium",
                "options": [
                    { "value": "low", "name": "Low" },
                    { "value": "medium", "name": "Medium" },
                ],
            }],
        });
        let info = SessionInfo::from_value(&value)?;
        let efforts = info.efforts.as_ref().ok_or("缺少思考强度配置")?;
        assert_eq!(
            efforts.config_option_id.as_deref(),
            Some("reasoning_effort")
        );
        assert_eq!(efforts.current_effort_id, "medium");
        assert_eq!(efforts.available.len(), 2);
        Ok(())
    }

    #[test]
    fn transport_parsing_accepts_aliases_and_rejects_junk() {
        assert_eq!(McpTransport::parse("stdio"), Some(McpTransport::Stdio));
        assert_eq!(McpTransport::parse(" HTTP "), Some(McpTransport::Http));
        assert_eq!(
            McpTransport::parse("streamable-http"),
            Some(McpTransport::Http)
        );
        assert_eq!(McpTransport::parse("sse"), Some(McpTransport::Sse));
        assert_eq!(McpTransport::parse("websocket"), None);
        assert!(McpTransport::Http.is_remote());
        assert!(!McpTransport::Stdio.is_remote());
        assert_eq!(McpTransport::Sse.as_str(), "sse");
    }

    #[test]
    fn validation_rejects_incomplete_entries() -> Result<(), Box<dyn std::error::Error>> {
        let stdio_without_command = McpServerConfig {
            name: "a".to_string(),
            ..McpServerConfig::default()
        };
        assert!(stdio_without_command.validate().is_err());

        let remote_without_url = McpServerConfig {
            name: "b".to_string(),
            transport: McpTransport::Sse,
            ..McpServerConfig::default()
        };
        let error = remote_without_url
            .validate()
            .err()
            .unwrap_or_else(|| "应当拒绝缺 url 的远程条目".to_string());
        assert!(error.contains("url"), "{error}");

        let remote_bad_scheme = McpServerConfig::remote("c", McpTransport::Http, "ftp://x")
            .ok_or("远程条目构造失败")?;
        assert!(
            remote_bad_scheme.validate().is_err(),
            "非 http(s) 的地址要拒绝"
        );

        assert!(McpServerConfig::new("d", "srv", Vec::new())
            .validate()
            .is_ok());
        assert!(
            McpServerConfig::remote("e", McpTransport::Stdio, "https://x").is_none(),
            "stdio 不能建成远程条目"
        );
        Ok(())
    }

    #[test]
    fn client_capabilities_advertise_form_elicitation() -> Result<(), Box<dyn std::error::Error>> {
        let value = serde_json::to_value(ClientCapabilities::full())?;
        assert_eq!(value["elicitation"]["form"], serde_json::json!({}));
        assert!(value["elicitation"].get("url").is_none());
        Ok(())
    }

    fn question_a_other() -> Question {
        let mut question = choice_question("q_choice", "可选选择", &[("a", "A"), ("b", "B")]);
        question.required = false;
        question.allows_text = true;
        question.other_key = Some("q_choice_other".to_string());
        question
    }

    fn choice_question(key: &str, title: &str, options: &[(&str, &str)]) -> Question {
        Question {
            key: key.to_string(),
            title: title.to_string(),
            description: None,
            options: options
                .iter()
                .map(|(value, label)| QuestionOption {
                    value: (*value).to_string(),
                    label: (*label).to_string(),
                    description: None,
                })
                .collect(),
            multi_select: false,
            allows_text: false,
            other_key: None,
            other_value: None,
            required: true,
        }
    }

    #[test]
    fn parses_single_multi_and_open_questions() -> Result<(), Box<dyn std::error::Error>> {
        let schema = serde_json::json!({
            "type": "object",
            "required": ["q1", "q3"],
            "properties": {
                "q2": {
                    "type": "array",
                    "title": "选几个",
                    "description": "可多选",
                    "items": {
                        "anyOf": [
                            { "const": "a", "title": "甲", "description": "第一个" },
                            { "const": "b", "title": "乙" }
                        ]
                    }
                },
                "q1": {
                    "type": "string",
                    "title": "选一个",
                    "oneOf": [
                        { "const": "x", "title": "X 选项", "description": " 描述 " },
                        { "const": "y", "title": "Y 选项" }
                    ]
                },
                "q3": { "type": "string", "title": "你的想法" },
                "q10": { "type": "string", "title": "第十题", "enum": ["e1", "e2"] }
            }
        });
        let questions = parse_question_form(&schema).ok_or("应解析成功")?;
        let keys: Vec<&str> = questions.iter().map(|q| q.key.as_str()).collect();
        assert_eq!(keys, vec!["q1", "q2", "q3", "q10"], "按数字自然顺序");
        assert!(!questions[0].multi_select && !questions[0].allows_text);
        assert_eq!(questions[0].options[0].description.as_deref(), Some("描述"));
        assert!(questions[0].required);
        assert!(questions[1].multi_select);
        assert_eq!(questions[1].description.as_deref(), Some("可多选"));
        assert_eq!(questions[1].options.len(), 2);
        assert!(questions[2].options.is_empty() && questions[2].allows_text);
        assert!(questions[2].required);
        assert_eq!(questions[3].options[1].value, "e2");
        Ok(())
    }

    #[test]
    fn pairs_other_fields_for_agy_and_droid_forms() -> Result<(), Box<dyn std::error::Error>> {
        let agy = serde_json::json!({
            "type": "object",
            "properties": {
                "q1": {
                    "type": "string",
                    "title": "选方案",
                    "oneOf": [{ "const": "fast", "title": "快" }, { "const": "safe", "title": "稳" }]
                },
                "q1_other": { "type": "string", "title": "其他" },
                "q2_other": { "type": "string", "title": "补充说明" }
            }
        });
        let questions = parse_question_form(&agy).ok_or("agy 表单应解析成功")?;
        assert_eq!(questions.len(), 2);
        assert_eq!(questions[0].other_key.as_deref(), Some("q1_other"));
        assert!(questions[0].allows_text);
        assert_eq!(questions[1].key, "q2_other");
        assert!(questions[1].options.is_empty());

        let droid = serde_json::json!({
            "type": "object",
            "required": ["question_1"],
            "properties": {
                "question_1": {
                    "type": "string",
                    "title": "用哪个？",
                    "oneOf": [
                        { "const": "a", "title": "A" },
                        { "const": "other", "title": "其他" }
                    ]
                },
                "question_1_other": { "type": "string" }
            }
        });
        let questions = parse_question_form(&droid).ok_or("droid 表单应解析成功")?;
        assert_eq!(questions[0].options.len(), 1);
        assert_eq!(questions[0].other_value.as_deref(), Some("other"));
        Ok(())
    }

    #[test]
    fn rejects_malformed_question_schemas() {
        let cases = [
            serde_json::json!({ "type": "array", "properties": {} }),
            serde_json::json!({ "type": "object", "properties": {} }),
            serde_json::json!({
                "type": "object",
                "properties": { "q1": { "type": "string", "title": "空选项", "oneOf": [] } }
            }),
            serde_json::json!({
                "type": "object",
                "properties": { "q1": { "type": "number", "title": "数字" } }
            }),
            serde_json::json!({
                "type": "object",
                "properties": { "q1": { "type": "boolean", "title": "布尔" } }
            }),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "q1": {
                        "type": "string",
                        "title": "重复",
                        "oneOf": [
                            { "const": "a", "title": "A" },
                            { "const": "a", "title": "A2" }
                        ]
                    }
                }
            }),
            serde_json::json!({
                "type": "object",
                "properties": { "q1": { "type": "string", "oneOf": [{ "const": "a" }] } }
            }),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "q1": {
                        "type": "string",
                        "title": "题",
                        "oneOf": [{ "const": "a", "title": "A" }]
                    },
                    "q1_other": { "type": "string" }
                },
                "required": ["q1_other"]
            }),
            serde_json::json!({
                "type": "object",
                "properties": { "q1": { "type": "array", "title": "缺 items" } }
            }),
            // 必答单选配 `_other` 但没有 `other` 选项：只填文本会漏掉必答主字段。
            serde_json::json!({
                "type": "object",
                "required": ["q1"],
                "properties": {
                    "q1": {
                        "type": "string",
                        "title": "单选",
                        "oneOf": [
                            { "const": "a", "title": "A" },
                            { "const": "b", "title": "B" }
                        ]
                    },
                    "q1_other": { "type": "string" }
                }
            }),
            // 必答多选同理。
            serde_json::json!({
                "type": "object",
                "required": ["question_1"],
                "properties": {
                    "question_1": {
                        "type": "array",
                        "title": "多选",
                        "items": { "anyOf": [{ "const": "a", "title": "A" }] }
                    },
                    "question_1_other": { "type": "string" }
                }
            }),
        ];
        for schema in cases {
            assert!(parse_question_form(&schema).is_none(), "应拒绝：{schema}");
        }
        assert!(QuestionRequest::from_params(&serde_json::json!({
            "mode": "url",
            "message": "打开链接",
            "url": "https://example.com",
            "requestedSchema": { "type": "object", "properties": { "q1": { "type": "string" } } }
        }))
        .is_none());
        assert!(QuestionRequest::from_params(&serde_json::json!({ "mode": "form" })).is_none());
    }

    #[test]
    fn caps_titles_descriptions_and_question_count() -> Result<(), Box<dyn std::error::Error>> {
        let long_title = "题".repeat(MAX_QUESTION_TITLE_CHARS + 20);
        let long_description = "说".repeat(MAX_QUESTION_DESCRIPTION_CHARS + 20);
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "q1": { "type": "string", "title": long_title, "description": long_description }
            }
        });
        let questions = parse_question_form(&schema).ok_or("应解析成功")?;
        assert_eq!(
            questions[0].title.chars().count(),
            MAX_QUESTION_TITLE_CHARS,
            "标题按字符截断（含省略号）"
        );
        assert!(questions[0].title.ends_with('…'));
        assert_eq!(
            questions[0]
                .description
                .as_deref()
                .map(|d| d.chars().count()),
            Some(MAX_QUESTION_DESCRIPTION_CHARS)
        );

        let mut properties = Map::new();
        for index in 0..=MAX_QUESTIONS {
            properties.insert(
                format!("q{index}"),
                serde_json::json!({ "type": "string", "title": format!("题 {index}") }),
            );
        }
        assert!(
            parse_question_form(&serde_json::json!({ "type": "object", "properties": properties }))
                .is_none(),
            "超过题目上限应整体拒绝"
        );
        Ok(())
    }

    #[test]
    fn parses_form_params_and_title() -> Result<(), Box<dyn std::error::Error>> {
        let params = serde_json::json!({
            "mode": "form",
            "sessionId": "sess-1",
            "toolCallId": "call-9",
            "message": " 请先回答几个问题 ",
            "requestedSchema": {
                "type": "object",
                "properties": {
                    "q1": {
                        "type": "string",
                        "title": "选一个",
                        "oneOf": [{ "const": "a", "title": "A" }, { "const": "b", "title": "B" }]
                    }
                }
            }
        });
        let request = QuestionRequest::from_params(&params).ok_or("应解析成功")?;
        assert_eq!(request.session_id, "sess-1");
        assert_eq!(request.tool_call_id.as_deref(), Some("call-9"));
        assert_eq!(request.message, "请先回答几个问题");
        assert_eq!(request.title(), "请先回答几个问题");

        let mut no_message = params.clone();
        no_message["message"] = serde_json::json!("");
        let request = QuestionRequest::from_params(&no_message).ok_or("应解析成功")?;
        assert_eq!(request.title(), "选一个");
        Ok(())
    }

    #[test]
    fn maps_question_answers_to_content_and_actions() -> Result<(), Box<dyn std::error::Error>> {
        let single = choice_question("q1", "选一个", &[("a", "A"), ("b", "B")]);
        let mut multi = choice_question("q2", "多选", &[("x", "X"), ("y", "Y"), ("z", "Z")]);
        multi.multi_select = true;
        multi.required = false;
        let mut open = choice_question("q3", "自由", &[]);
        open.required = false;
        let mut other = choice_question("q4", "其他", &[("p", "P"), ("q", "Q")]);
        other.required = false;
        other.allows_text = true;
        other.other_key = Some("q4_other".to_string());
        let questions = vec![single, multi, open, other];

        let content = question_answer_content(
            &questions,
            &[
                QuestionAnswer {
                    question: 0,
                    choices: vec![1],
                    text: String::new(),
                },
                QuestionAnswer {
                    question: 1,
                    choices: vec![2, 0, 2],
                    text: String::new(),
                },
                QuestionAnswer {
                    question: 2,
                    choices: Vec::new(),
                    text: "  补充  ".to_string(),
                },
                QuestionAnswer {
                    question: 3,
                    choices: vec![0],
                    text: "自己的话".to_string(),
                },
            ],
        )
        .ok_or("全部必答已答")?;
        assert_eq!(content.get("q1"), Some(&serde_json::json!("b")));
        assert_eq!(content.get("q2"), Some(&serde_json::json!(["x", "z"])));
        assert_eq!(content.get("q3"), Some(&serde_json::json!("补充")));
        assert_eq!(content.get("q4"), Some(&serde_json::json!("p")));
        assert_eq!(
            content.get("q4_other"),
            Some(&serde_json::json!("自己的话"))
        );

        // 必答题未答 → None；全部可选题都未答 → None。
        assert!(question_answer_content(&questions, &[]).is_none());
        let optional: Vec<Question> = questions
            .iter()
            .map(|question| {
                let mut question = question.clone();
                question.required = false;
                question
            })
            .collect();
        assert!(question_answer_content(&optional, &[]).is_none());

        // 必答选择题（没有 other 选项）只填 `_other` 文本：不能算答了必答题，
        // 映射返回 None，避免 Accept 漏掉 required 主字段。
        let mut required_other = choice_question("q5", "必答选择", &[("a", "A"), ("b", "B")]);
        required_other.allows_text = true;
        required_other.other_key = Some("q5_other".to_string());
        assert!(question_answer_content(
            &[required_other.clone()],
            &[QuestionAnswer {
                question: 0,
                choices: Vec::new(),
                text: "只有文本".to_string(),
            }],
        )
        .is_none());
        let content = question_answer_content(
            &[required_other],
            &[QuestionAnswer {
                question: 0,
                choices: vec![0],
                text: "附注".to_string(),
            }],
        )
        .ok_or("选了选项即可答")?;
        assert_eq!(content.get("q5"), Some(&serde_json::json!("a")));
        assert_eq!(content.get("q5_other"), Some(&serde_json::json!("附注")));

        // agy 风格的可选题只填 `_other` 文本：只回写附属字段，主字段省略。
        let content = question_answer_content(
            &[question_a_other()],
            &[QuestionAnswer {
                question: 0,
                choices: Vec::new(),
                text: "自己的话".to_string(),
            }],
        )
        .ok_or("可选题文本可单独提交")?;
        assert!(!content.contains_key("q_choice"));
        assert_eq!(
            content.get("q_choice_other"),
            Some(&serde_json::json!("自己的话"))
        );

        // Droid 的 other 选项：文本存在时主字段回写 other 选项值。
        let mut droid = choice_question("question_1", "选", &[("a", "A"), ("other", "其他")]);
        droid.options.remove(1);
        droid.allows_text = true;
        droid.other_key = Some("question_1_other".to_string());
        droid.other_value = Some("other".to_string());
        let content = question_answer_content(
            &[droid.clone()],
            &[QuestionAnswer {
                question: 0,
                choices: Vec::new(),
                text: "自定义".to_string(),
            }],
        )
        .ok_or("文本回答可接受")?;
        assert_eq!(content.get("question_1"), Some(&serde_json::json!("other")));
        assert_eq!(
            content.get("question_1_other"),
            Some(&serde_json::json!("自定义"))
        );
        // 选项与文本同时存在时文本优先，主字段仍是 `other`。
        let content = question_answer_content(
            &[droid],
            &[QuestionAnswer {
                question: 0,
                choices: vec![0],
                text: "自定义".to_string(),
            }],
        )
        .ok_or("文本回答可接受")?;
        assert_eq!(content.get("question_1"), Some(&serde_json::json!("other")));

        // 动作响应体：只有 accept 带 content。
        assert_eq!(
            QuestionAction::Accept.response(Some(content.clone())),
            serde_json::json!({ "action": "accept", "content": content })
        );
        assert_eq!(
            QuestionAction::Decline.response(None),
            serde_json::json!({ "action": "decline" })
        );
        assert_eq!(
            QuestionAction::Cancel.response(None),
            serde_json::json!({ "action": "cancel" })
        );
        assert_eq!(QuestionAction::Accept.as_str(), "accept");
        Ok(())
    }
}
