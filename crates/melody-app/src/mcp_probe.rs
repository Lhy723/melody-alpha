//! MCP Server 连接测试与工具探测。
//!
//! 对设置页里配置的服务器做一次性的「连接测试」：
//!
//! - **stdio**：启动子进程（独立进程组，超时 / 结束时整组回收），按 NDJSON 行
//!   发送 `initialize` → `notifications/initialized` → `tools/list`，解析
//!   `serverInfo` 与工具列表；
//! - **http**：向远程地址 POST 同一套 JSON-RPC 请求（`http://` 走内置的
//!   HTTP/1.1 客户端，`https://` 走系统自带的 `curl`），支持 JSON 与 SSE 响应；
//! - **sse**：旧版 HTTP+SSE（`http://` 走内置客户端，`https://` 走 `curl`）：先
//!   GET 打开常驻事件流，等待 `event: endpoint` 解析 POST 地址，再依次 POST
//!   `initialize` → `notifications/initialized` → `tools/list`，从
//!   `event: message` 里按 id 取回 JSON-RPC 响应；超时 / 结束时关闭事件流。
//!
//! 探测逻辑全部放在本模块：不依赖 GPUI 的纯函数（请求构造 / 响应解析 / 工具
//! 映射 / URL 与 HTTP 解析）与带超时的执行函数分离，便于单测覆盖。上层
//! `McpProbeHub` 持有每个服务器的探测状态（运行中 / 报告），并用代次屏蔽
//! 过期结果。

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use gpui_kit::*;
use melody_core::config::{McpServerSettings, McpServerTransport};
use serde_json::{json, Value};

/// 探测时发送的 MCP 协议版本。
pub const PROTOCOL_VERSION: &str = "2024-11-05";
/// 界面发起连接测试时使用的默认超时。
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// 探测结果最多保留的工具数量。
pub const MAX_PROBE_TOOLS: usize = 100;
/// 工具名称最大字符数。
pub const MAX_TOOL_NAME_CHARS: usize = 128;
/// 工具描述最大字符数。
pub const MAX_TOOL_DESCRIPTION_CHARS: usize = 240;
/// `tools/list` 分页最多跟随的页数。
pub const MAX_TOOL_PAGES: usize = 5;
/// 单个 `nextCursor` 最大字符数。
const MAX_CURSOR_CHARS: usize = 512;
/// 服务器名称 / 版本号最大字符数。
const MAX_SERVER_NAME_CHARS: usize = 120;
const MAX_SERVER_VERSION_CHARS: usize = 80;
/// stdio 单行输出上限（防止异常服务器无限输出撑爆内存）。
const MAX_LINE_BYTES: usize = 1024 * 1024;
/// HTTP 响应最大字节数。
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
/// stderr 保留的尾部字节数。
const MAX_STDERR_BYTES: usize = 4096;
/// stdio 读完线程向探测线程排队的最大行数（有界通道，满载时反压读线程）。
const MAX_PENDING_STDOUT_LINES: usize = 64;
/// curl 输出流读取线程向主线程排队的最大分块数。
const MAX_PENDING_STREAM_CHUNKS: usize = 8;
/// SSE 事件流读取线程向主线程排队的最大分块数（有界通道，满载时反压读线程）。
const MAX_PENDING_SSE_CHUNKS: usize = 8;
/// SSE 单行最大字节数（含超长的 data / event 行）；旧版 SSE 常把整条
/// `tools/list` 响应放在一个 data 行里，需留足余量。
const MAX_SSE_LINE_BYTES: usize = 1024 * 1024;
/// 单个 SSE 事件累计 data 的最大字节数，与 HTTP 响应上限对齐。
const MAX_SSE_EVENT_BYTES: usize = MAX_RESPONSE_BYTES;
/// SSE `event` 名称最大字符数。
const MAX_SSE_EVENT_NAME_CHARS: usize = 64;
/// SSE 握手响应头最大字节数。
const MAX_HTTP_HEAD_BYTES: usize = 64 * 1024;
/// 探测期间从 SSE 事件流读取的原始字节上限。
const MAX_SSE_STREAM_BYTES: usize = 4 * 1024 * 1024;
/// 错误文案里引用原始内容的最大字符数。
const MAX_SNIPPET_CHARS: usize = 200;

/// 一个 MCP 工具的名称与描述（已按上限截断）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeTool {
    /// 工具名。
    pub name: String,
    /// 工具描述（可能为空）。
    pub description: String,
}

/// 连接测试的结论类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeStatus {
    /// 握手成功并拿到工具列表。
    Connected,
    /// 启动 / 连接 / 协议 / 超时失败。
    Failed,
}

/// 一次连接测试的完整结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeReport {
    /// 结论类型。
    pub status: ProbeStatus,
    /// 服务器自报名称。
    pub server_name: Option<String>,
    /// 服务器自报版本。
    pub server_version: Option<String>,
    /// 协商的协议版本。
    pub protocol_version: Option<String>,
    /// 工具列表（名称与描述均已截断，数量不超过 [`MAX_PROBE_TOOLS`]）。
    pub tools: Vec<ProbeTool>,
    /// 已从服务器获取的工具数量（分页累计；`has_more_tools` 为真时只是已获取部分）。
    pub total_tools: usize,
    /// 工具列表是否被数量上限或未拉取的分页截断（不含文本裁剪）。
    pub tools_truncated: bool,
    /// 服务器是否声明了后续分页但未继续拉取（因此 `total_tools` 不是总数）。
    pub has_more_tools: bool,
    /// 保留的工具名称或描述是否被文本上限截断。
    pub tool_text_truncated: bool,
    /// 失败时的中文原因。
    pub error: Option<String>,
    /// 从发起到结束的耗时（毫秒）。
    pub elapsed_ms: u64,
}

impl ProbeReport {
    /// 是否连接成功。
    pub fn is_connected(&self) -> bool {
        self.status == ProbeStatus::Connected
    }

    /// 面向用户的一行中文状态文案。
    pub fn status_text(&self) -> String {
        match self.status {
            ProbeStatus::Connected => {
                let mut text = String::from("连接成功");
                let name = self
                    .server_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|name| !name.is_empty());
                let version = self
                    .server_version
                    .as_deref()
                    .map(str::trim)
                    .filter(|version| !version.is_empty());
                if let Some(name) = name {
                    text.push_str(" · ");
                    text.push_str(name);
                    if let Some(version) = version {
                        text.push(' ');
                        text.push_str(version);
                    }
                } else if let Some(version) = version {
                    text.push_str(" · ");
                    text.push_str(version);
                }
                if self.has_more_tools {
                    if self.tools.len() < self.total_tools {
                        text.push_str(&format!(
                            " · 已获取 {} 个工具（服务器还有更多分页，仅展示前 {} 个）",
                            self.total_tools,
                            self.tools.len()
                        ));
                    } else {
                        text.push_str(&format!(
                            " · 发现至少 {} 个工具（服务器还有更多分页）",
                            self.tools.len()
                        ));
                    }
                } else if self.tools.len() < self.total_tools {
                    text.push_str(&format!(
                        " · 发现 {} 个工具（仅展示前 {} 个）",
                        self.total_tools,
                        self.tools.len()
                    ));
                } else {
                    text.push_str(&format!(" · 发现 {} 个工具", self.total_tools));
                }
                if self.tool_text_truncated {
                    text.push_str("（部分名称或描述已截断）");
                }
                text
            }
            ProbeStatus::Failed => match self.error.as_deref() {
                Some(error) if error.starts_with("连接失败") => error.to_string(),
                Some(error) => format!("连接失败：{error}"),
                None => "连接失败".to_string(),
            },
        }
    }
}

/// 探测成功后汇总到的内部数据。
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProbeData {
    identity: ServerIdentity,
    tools: Vec<ProbeTool>,
    total_tools: usize,
    tools_truncated: bool,
    has_more_tools: bool,
    tool_text_truncated: bool,
}

/// 服务器在 `initialize` 响应里自报的信息。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ServerIdentity {
    name: Option<String>,
    version: Option<String>,
    protocol_version: Option<String>,
}

/// 探测失败的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
enum ProbeFailure {
    Failed(String),
}

impl ProbeFailure {
    fn failed(message: impl Into<String>) -> Self {
        Self::Failed(message.into())
    }
}

/// 探测一台 MCP Server，永远返回结构化报告（不 panic，不向上抛错）。
pub fn probe_server(server: &McpServerSettings, timeout: Duration) -> ProbeReport {
    let started = Instant::now();
    let outcome = if let Err(error) = server.validate() {
        Err(ProbeFailure::Failed(error))
    } else {
        match server.transport {
            McpServerTransport::Stdio => probe_stdio(server, timeout),
            McpServerTransport::Http => probe_http(server, timeout),
            McpServerTransport::Sse => probe_sse(server, timeout),
        }
    };
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    match outcome {
        Ok(data) => ProbeReport {
            status: ProbeStatus::Connected,
            server_name: data.identity.name,
            server_version: data.identity.version,
            protocol_version: data.identity.protocol_version,
            tools: data.tools,
            total_tools: data.total_tools,
            tools_truncated: data.tools_truncated,
            has_more_tools: data.has_more_tools,
            tool_text_truncated: data.tool_text_truncated,
            error: None,
            elapsed_ms,
        },
        Err(ProbeFailure::Failed(error)) => ProbeReport {
            status: ProbeStatus::Failed,
            server_name: None,
            server_version: None,
            protocol_version: None,
            tools: Vec::new(),
            total_tools: 0,
            tools_truncated: false,
            has_more_tools: false,
            tool_text_truncated: false,
            error: Some(error),
            elapsed_ms,
        },
    }
}

// ── JSON-RPC 请求构造与响应解析 ───────────────────────────────────────────

/// 构造 `initialize` 请求。
fn initialize_request(id: i64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "initialize",
        "params": {
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {
                "name": "melody-alpha",
                "version": env!("CARGO_PKG_VERSION"),
            }
        }
    })
}

/// 构造 `notifications/initialized` 通知。
fn initialized_notification() -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    })
}

/// 构造 `tools/list` 请求（可选分页游标）。
fn tools_list_request(id: i64, cursor: Option<&str>) -> Value {
    let params = match cursor {
        Some(cursor) if !cursor.is_empty() => json!({ "cursor": cursor }),
        _ => json!({}),
    };
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/list",
        "params": params
    })
}

/// 把一条 JSON-RPC 消息编码成 stdio 的 NDJSON 行。
fn encode_jsonrpc_line(value: &Value) -> String {
    let mut line = value.to_string();
    line.push('\n');
    line
}

/// 一条与请求 id 匹配的 JSON-RPC 响应。
#[derive(Debug, Clone, PartialEq)]
enum RpcReply {
    Result(Value),
    Error { code: i64, message: String },
}

/// 解析一条（或一批）JSON-RPC 消息，返回与 `expected_id` 匹配的响应。
///
/// 通知、其他 id 的响应返回 `Ok(None)`；非法 JSON 返回中文错误。
fn parse_rpc_response(raw: &str, expected_id: i64) -> Result<Option<RpcReply>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let value: Value = serde_json::from_str(trimmed).map_err(|error| {
        format!(
            "不是合法 JSON（{}）：{error}",
            snippet(trimmed, MAX_SNIPPET_CHARS)
        )
    })?;
    let mut replies = Vec::new();
    collect_rpc_replies(&value, expected_id, &mut replies);
    Ok(replies.into_iter().next())
}

fn collect_rpc_replies(value: &Value, expected_id: i64, replies: &mut Vec<RpcReply>) {
    if let Some(array) = value.as_array() {
        for item in array {
            collect_rpc_replies(item, expected_id, replies);
        }
        return;
    }
    let Some(object) = value.as_object() else {
        return;
    };
    let id_matches = match object.get("id") {
        Some(Value::Number(number)) => number.as_i64() == Some(expected_id),
        Some(Value::String(text)) => text == &expected_id.to_string(),
        _ => false,
    };
    if !id_matches {
        return;
    }
    if let Some(error) = object.get("error") {
        if let Some(error_object) = error.as_object() {
            let code = error_object
                .get("code")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let message = error_object
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("未知错误");
            replies.push(RpcReply::Error {
                code,
                message: snippet(message, MAX_SNIPPET_CHARS),
            });
        } else {
            replies.push(RpcReply::Error {
                code: 0,
                message: snippet(&error.to_string(), MAX_SNIPPET_CHARS),
            });
        }
        return;
    }
    let result = object.get("result").cloned().unwrap_or(Value::Null);
    replies.push(RpcReply::Result(result));
}

fn format_rpc_error(method: &str, reply: &RpcReply) -> String {
    match reply {
        RpcReply::Error { code, message } => {
            format!(
                "{method} 被服务器拒绝：[{code}] {}",
                snippet(message, MAX_SNIPPET_CHARS)
            )
        }
        RpcReply::Result(_) => format!("{method} 返回了非错误响应"),
    }
}

fn parse_initialize_reply(reply: &RpcReply) -> Result<ServerIdentity, String> {
    let RpcReply::Result(result) = reply else {
        return Err(format_rpc_error("initialize", reply));
    };
    let Some(object) = result.as_object() else {
        return Err("initialize 响应缺少 result 对象".to_string());
    };
    let text_field = |value: &Value, key: &str, max: usize| {
        value
            .as_object()
            .and_then(|object| object.get(key))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(|text| truncate_chars(text, max))
    };
    let server_info = object.get("serverInfo");
    let protocol_version = object
        .get("protocolVersion")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(|text| truncate_chars(text, 64));
    let name = server_info.and_then(|info| text_field(info, "name", MAX_SERVER_NAME_CHARS));
    let version =
        server_info.and_then(|info| text_field(info, "version", MAX_SERVER_VERSION_CHARS));
    Ok(ServerIdentity {
        name,
        version,
        protocol_version,
    })
}

/// `tools/list` 单页解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
struct ToolsPage {
    tools: Vec<ProbeTool>,
    listed: usize,
    /// 本页有工具因数量上限未写入 `tools`。
    list_truncated: bool,
    /// 本页写入 `tools` 的某个名称或描述被文本上限截断。
    text_truncated: bool,
    next_cursor: Option<String>,
}

fn parse_tools_page(reply: &RpcReply, limit: usize) -> Result<ToolsPage, String> {
    let RpcReply::Result(result) = reply else {
        return Err(format_rpc_error("tools/list", reply));
    };
    let Some(object) = result.as_object() else {
        return Err("tools/list 响应缺少 result 对象".to_string());
    };
    let mut tools = Vec::new();
    let mut listed = 0usize;
    let mut list_truncated = false;
    let mut text_truncated = false;
    if let Some(value) = object.get("tools") {
        let Some(array) = value.as_array() else {
            return Err("tools/list 的 result.tools 不是数组".to_string());
        };
        for item in array {
            let Some(tool) = item.as_object() else {
                continue;
            };
            let Some(raw_name) = tool.get("name").and_then(Value::as_str) else {
                continue;
            };
            let name = raw_name.trim();
            if name.is_empty() {
                continue;
            }
            listed = listed.saturating_add(1);
            if tools.len() >= limit {
                list_truncated = true;
                continue;
            }
            let capped_name = truncate_chars(name, MAX_TOOL_NAME_CHARS);
            if capped_name != name {
                text_truncated = true;
            }
            let raw_description = tool
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            let description = raw_description
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let capped_description = truncate_chars(&description, MAX_TOOL_DESCRIPTION_CHARS);
            if capped_description != description {
                text_truncated = true;
            }
            tools.push(ProbeTool {
                name: capped_name,
                description: capped_description,
            });
        }
    }
    let next_cursor = object
        .get("nextCursor")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|cursor| !cursor.is_empty())
        .map(|cursor| truncate_chars(cursor, MAX_CURSOR_CHARS));
    Ok(ToolsPage {
        tools,
        listed,
        list_truncated,
        text_truncated,
        next_cursor,
    })
}

// ── 超时与子进程回收 ─────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy)]
struct Deadline {
    timeout: Duration,
    started: Instant,
}

impl Deadline {
    fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            started: Instant::now(),
        }
    }

    fn remaining(&self) -> Duration {
        self.timeout.saturating_sub(self.started.elapsed())
    }
}

fn format_duration(duration: Duration) -> String {
    let millis = duration.as_millis();
    if millis >= 1000 && millis.is_multiple_of(1000) {
        format!("{} 秒", millis / 1000)
    } else if millis >= 1000 {
        format!("{:.1} 秒", duration.as_secs_f64())
    } else {
        format!("{millis} 毫秒")
    }
}

/// 子进程句柄：超时或 Drop 时整组结束并回收，避免留下孤儿进程。
struct ChildGuard {
    child: Option<Child>,
    group_id: Option<u32>,
    terminated: bool,
}

impl ChildGuard {
    fn new(child: Child) -> Self {
        let group_id = child.id();
        Self {
            child: Some(child),
            group_id: Some(group_id),
            terminated: false,
        }
    }

    fn try_wait(&mut self) -> Option<ExitStatus> {
        self.child
            .as_mut()
            .and_then(|child| child.try_wait().ok().flatten())
    }

    fn terminate(&mut self) {
        if self.terminated {
            return;
        }
        self.terminated = true;
        if let Some(group_id) = self.group_id.take() {
            if !agents_acp::kill_process_group(group_id) {
                if let Some(child) = self.child.as_mut() {
                    let _ = child.kill();
                }
            }
        } else if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
        }
        if let Some(child) = self.child.as_mut() {
            for _ in 0..100 {
                match child.try_wait() {
                    Ok(Some(_)) | Err(_) => break,
                    Ok(None) => thread::sleep(Duration::from_millis(2)),
                }
            }
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.terminate();
    }
}

#[cfg(unix)]
fn configure_process_group(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

#[cfg(windows)]
fn configure_process_group(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    command.creation_flags(CREATE_NEW_PROCESS_GROUP);
}

#[cfg(not(any(unix, windows)))]
fn configure_process_group(_command: &mut Command) {}

fn stderr_suffix(tail: &Arc<Mutex<String>>) -> String {
    let Ok(text) = tail.lock() else {
        return String::new();
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    format!("；stderr：{}", snippet(trimmed, 300))
}

fn spawn_stderr_reader(stderr: impl Read + Send + 'static) -> Arc<Mutex<String>> {
    let tail = Arc::new(Mutex::new(String::new()));
    let sink = tail.clone();
    thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(count) => {
                    buffer.extend_from_slice(&chunk[..count]);
                    if buffer.len() > MAX_STDERR_BYTES * 2 {
                        let drain = buffer.len() - MAX_STDERR_BYTES;
                        buffer.drain(..drain);
                    }
                }
            }
        }
        if buffer.len() > MAX_STDERR_BYTES {
            let drain = buffer.len() - MAX_STDERR_BYTES;
            buffer.drain(..drain);
        }
        if let Ok(mut guard) = sink.lock() {
            *guard = String::from_utf8_lossy(&buffer).into_owned();
        }
    });
    tail
}

fn spawn_stdout_reader(stdout: impl Read + Send + 'static) -> Receiver<Result<String, String>> {
    let (sender, receiver) = mpsc::sync_channel(MAX_PENDING_STDOUT_LINES);
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            match read_bounded_line(&mut reader, MAX_LINE_BYTES) {
                Ok(Some(line)) => {
                    if sender.send(Ok(line)).is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    let _ = sender.send(Err(error.to_string()));
                    break;
                }
            }
        }
    });
    receiver
}

/// 逐块转发子进程输出（用于 curl）：主线程可以边读边判断响应是否完成。
fn spawn_stream_reader(mut reader: impl Read + Send + 'static) -> Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::sync_channel(MAX_PENDING_STREAM_CHUNKS);
    thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(count) => {
                    if sender.send(chunk[..count].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    receiver
}

fn spawn_raw_reader(mut reader: impl Read + Send + 'static, max_bytes: usize) -> Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(count) => {
                    if buffer.len() < max_bytes {
                        let take = (max_bytes - buffer.len()).min(count);
                        buffer.extend_from_slice(&chunk[..take]);
                    }
                }
            }
        }
        let _ = sender.send(buffer);
    });
    receiver
}

/// 有界按行读取：单行超过 `max_bytes` 时报错，避免恶意 / 异常输出耗尽内存。
fn read_bounded_line(
    reader: &mut impl BufRead,
    max_bytes: usize,
) -> std::io::Result<Option<String>> {
    let mut raw = Vec::new();
    let mut saw_any = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            break;
        }
        let (chunk_len, done) = match available.iter().position(|&byte| byte == b'\n') {
            Some(position) => (position, true),
            None => (available.len(), false),
        };
        if raw.len() + chunk_len > max_bytes {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("服务器输出单行超过 {max_bytes} 字节上限"),
            ));
        }
        raw.extend_from_slice(&available[..chunk_len]);
        let consume = if done { chunk_len + 1 } else { chunk_len };
        reader.consume(consume);
        saw_any = true;
        if done {
            break;
        }
    }
    if !saw_any && raw.is_empty() {
        return Ok(None);
    }
    let text = String::from_utf8_lossy(&raw);
    Ok(Some(text.trim_end_matches('\r').to_string()))
}

// ── stdio 探测 ───────────────────────────────────────────────────────────

fn probe_stdio(server: &McpServerSettings, timeout: Duration) -> Result<ProbeData, ProbeFailure> {
    let deadline = Deadline::new(timeout);
    let mut command = Command::new(&server.command);
    command.args(&server.args);
    // GUI 启动的 `.app` 拿不到用户的 `PATH`：与 Agent 启动走同一份增强路径。
    command.env("PATH", agents_acp::registry::search_path());
    for (key, value) in &server.env {
        command.env(key, value);
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_process_group(&mut command);
    let child = command.spawn().map_err(|error| {
        ProbeFailure::failed(format!("无法启动命令 `{}`：{error}", server.command))
    })?;
    let mut guard = ChildGuard::new(child);
    let streams = guard.child.as_mut().and_then(|child| {
        Some((
            child.stdin.take()?,
            child.stdout.take()?,
            child.stderr.take()?,
        ))
    });
    let Some((mut stdin, stdout, stderr)) = streams else {
        return Err(ProbeFailure::failed("无法获取子进程的标准输入输出管道"));
    };
    let lines = spawn_stdout_reader(stdout);
    let stderr_tail = spawn_stderr_reader(stderr);

    let reply = send_and_wait(
        &mut stdin,
        &initialize_request(1),
        1,
        "initialize",
        &lines,
        &deadline,
        &mut guard,
        &stderr_tail,
    )?;
    let identity = parse_initialize_reply(&reply).map_err(ProbeFailure::Failed)?;

    send_line(
        &mut stdin,
        &initialized_notification(),
        "notifications/initialized",
    )?;

    let mut tools = Vec::new();
    let mut total_tools = 0usize;
    let mut list_truncated = false;
    let mut text_truncated = false;
    let mut has_more_tools = false;
    let mut cursor: Option<String> = None;
    let mut pages = 0usize;
    loop {
        pages += 1;
        let request_id = 1 + i64::try_from(pages).unwrap_or(i64::MAX - 1);
        let request = tools_list_request(request_id, cursor.as_deref());
        let reply = send_and_wait(
            &mut stdin,
            &request,
            request_id,
            "tools/list",
            &lines,
            &deadline,
            &mut guard,
            &stderr_tail,
        )?;
        let page = parse_tools_page(&reply, MAX_PROBE_TOOLS.saturating_sub(tools.len()))
            .map_err(ProbeFailure::Failed)?;
        total_tools = total_tools.saturating_add(page.listed);
        tools.extend(page.tools);
        list_truncated |= page.list_truncated;
        text_truncated |= page.text_truncated;
        match page.next_cursor {
            Some(next) if pages < MAX_TOOL_PAGES && tools.len() < MAX_PROBE_TOOLS => {
                cursor = Some(next);
            }
            Some(_) => {
                has_more_tools = true;
                break;
            }
            None => break,
        }
    }
    guard.terminate();
    let tools_truncated = list_truncated || has_more_tools || tools.len() < total_tools;
    Ok(ProbeData {
        identity,
        tools,
        total_tools,
        tools_truncated,
        has_more_tools,
        tool_text_truncated: text_truncated,
    })
}

fn send_line(stdin: &mut impl Write, value: &Value, step: &str) -> Result<(), ProbeFailure> {
    let line = encode_jsonrpc_line(value);
    stdin
        .write_all(line.as_bytes())
        .and_then(|_| stdin.flush())
        .map_err(|error| ProbeFailure::failed(format!("向服务器发送 {step} 失败：{error}")))
}

#[allow(clippy::too_many_arguments)]
fn send_and_wait(
    stdin: &mut impl Write,
    request: &Value,
    expected_id: i64,
    step: &str,
    lines: &Receiver<Result<String, String>>,
    deadline: &Deadline,
    guard: &mut ChildGuard,
    stderr_tail: &Arc<Mutex<String>>,
) -> Result<RpcReply, ProbeFailure> {
    send_line(stdin, request, step)?;
    wait_reply(lines, expected_id, step, deadline, guard, stderr_tail)
}

fn wait_reply(
    lines: &Receiver<Result<String, String>>,
    expected_id: i64,
    step: &str,
    deadline: &Deadline,
    guard: &mut ChildGuard,
    stderr_tail: &Arc<Mutex<String>>,
) -> Result<RpcReply, ProbeFailure> {
    loop {
        let remaining = deadline.remaining();
        if remaining.is_zero() {
            guard.terminate();
            thread::sleep(Duration::from_millis(10));
            return Err(ProbeFailure::failed(format!(
                "等待 {step} 响应超时（{}），已结束服务器进程{}",
                format_duration(deadline.timeout),
                stderr_suffix(stderr_tail)
            )));
        }
        match lines.recv_timeout(remaining) {
            Ok(Ok(line)) => {
                if line.trim().is_empty() {
                    continue;
                }
                match parse_rpc_response(&line, expected_id) {
                    Ok(Some(reply)) => return Ok(reply),
                    Ok(None) => continue,
                    Err(error) => {
                        guard.terminate();
                        return Err(ProbeFailure::failed(format!(
                            "{step} 响应格式错误：{error}"
                        )));
                    }
                }
            }
            Ok(Err(error)) => {
                guard.terminate();
                return Err(ProbeFailure::failed(format!("读取服务器输出失败：{error}")));
            }
            Err(RecvTimeoutError::Timeout) => {
                guard.terminate();
                thread::sleep(Duration::from_millis(10));
                return Err(ProbeFailure::failed(format!(
                    "等待 {step} 响应超时（{}），已结束服务器进程{}",
                    format_duration(deadline.timeout),
                    stderr_suffix(stderr_tail)
                )));
            }
            Err(RecvTimeoutError::Disconnected) => {
                let status = guard.try_wait();
                guard.terminate();
                thread::sleep(Duration::from_millis(10));
                let mut message = format!("服务器在响应 {step} 前关闭了输出");
                if let Some(status) = status {
                    message.push_str(&format!("（退出状态：{status}）"));
                }
                message.push_str(&stderr_suffix(stderr_tail));
                return Err(ProbeFailure::failed(message));
            }
        }
    }
}

// ── HTTP / HTTPS 探测 ────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HttpScheme {
    Http,
    Https,
}

impl HttpScheme {
    fn default_port(self) -> u16 {
        match self {
            Self::Http => 80,
            Self::Https => 443,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HttpEndpoint {
    scheme: HttpScheme,
    host: String,
    port: u16,
    host_header: String,
    path: String,
    url: String,
}

fn parse_http_url(url: &str) -> Result<HttpEndpoint, String> {
    let trimmed = url.trim();
    if trimmed
        .chars()
        .any(|character| matches!(character, '\r' | '\n' | '\0'))
    {
        return Err("url 含非法控制字符".to_string());
    }
    let Some((scheme_raw, rest)) = trimmed.split_once("://") else {
        return Err("url 缺少 http:// 或 https:// 前缀".to_string());
    };
    let scheme = match scheme_raw.to_ascii_lowercase().as_str() {
        "http" => HttpScheme::Http,
        "https" => HttpScheme::Https,
        other => {
            return Err(format!(
                "不支持的 url 协议 `{other}`（仅支持 http / https）"
            ))
        }
    };
    let (authority, raw_path) = match rest.find(['/', '?', '#']) {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return Err("url 缺少主机名".to_string());
    }
    if authority.contains('@') {
        return Err("url 不支持内嵌用户名或密码".to_string());
    }
    let (host, port) = parse_authority(authority, scheme)?;
    let default_port = scheme.default_port();
    let host_header = if host.contains(':') {
        if port == default_port {
            format!("[{host}]")
        } else {
            format!("[{host}]:{port}")
        }
    } else if port == default_port {
        host.clone()
    } else {
        format!("{host}:{port}")
    };
    let path = if raw_path.is_empty() {
        "/".to_string()
    } else {
        let without_fragment = match raw_path.find('#') {
            Some(index) => &raw_path[..index],
            None => raw_path,
        };
        if without_fragment.is_empty() {
            "/".to_string()
        } else if without_fragment.starts_with('/') {
            without_fragment.to_string()
        } else {
            format!("/{without_fragment}")
        }
    };
    Ok(HttpEndpoint {
        scheme,
        host,
        port,
        host_header,
        path,
        url: trimmed.to_string(),
    })
}

fn parse_authority(authority: &str, scheme: HttpScheme) -> Result<(String, u16), String> {
    let default_port = scheme.default_port();
    if let Some(rest) = authority.strip_prefix('[') {
        let Some(end) = rest.find(']') else {
            return Err("url 的 IPv6 主机缺少 `]`".to_string());
        };
        let host = &rest[..end];
        if host.is_empty() {
            return Err("url 缺少主机名".to_string());
        }
        let after = &rest[end + 1..];
        if after.is_empty() {
            return Ok((host.to_string(), default_port));
        }
        let Some(port_text) = after.strip_prefix(':') else {
            return Err("url 主机后的端口格式错误".to_string());
        };
        return Ok((host.to_string(), parse_port(port_text)?));
    }
    match authority.rsplit_once(':') {
        Some((host, port_text)) => {
            if host.is_empty() {
                return Err("url 缺少主机名".to_string());
            }
            if host.contains(':') {
                return Err("url 的 IPv6 主机需要用 `[]` 包裹".to_string());
            }
            Ok((host.to_string(), parse_port(port_text)?))
        }
        None => Ok((authority.to_string(), default_port)),
    }
}

fn parse_port(text: &str) -> Result<u16, String> {
    if text.is_empty() {
        return Err("url 端口为空".to_string());
    }
    let port: u16 = text
        .parse()
        .map_err(|_| format!("url 端口 `{text}` 不是有效数字"))?;
    if port == 0 {
        return Err("url 端口不能为 0".to_string());
    }
    Ok(port)
}

fn valid_header_value(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty() && !trimmed.contains(['\r', '\n'])).then(|| trimmed.to_string())
}

fn rpc_request_headers(
    session_id: Option<&str>,
    protocol_version: Option<&str>,
) -> Vec<(String, String)> {
    let mut headers = vec![
        ("Content-Type".to_string(), "application/json".to_string()),
        (
            "Accept".to_string(),
            "application/json, text/event-stream".to_string(),
        ),
    ];
    if let Some(session_id) = session_id.and_then(valid_header_value) {
        headers.push(("Mcp-Session-Id".to_string(), session_id));
    }
    if let Some(version) = protocol_version.and_then(valid_header_value) {
        headers.push(("MCP-Protocol-Version".to_string(), version));
    }
    headers
}

fn build_http_post_request(
    endpoint: &HttpEndpoint,
    body: &str,
    session_id: Option<&str>,
    protocol_version: Option<&str>,
) -> String {
    let mut request = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\n",
        endpoint.path, endpoint.host_header
    );
    for (name, value) in rpc_request_headers(session_id, protocol_version) {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    request.push_str(body);
    request
}

/// 解析后的 HTTP 响应。
#[derive(Debug, Clone, PartialEq, Eq)]
struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl HttpResponse {
    fn header(&self, name: &str) -> Option<&str> {
        let wanted = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(key, _)| *key == wanted)
            .map(|(_, value)| value.as_str())
    }
}

fn find_header_end(data: &[u8]) -> Option<(usize, usize)> {
    if let Some(position) = data.windows(4).position(|window| window == b"\r\n\r\n") {
        return Some((position, 4));
    }
    data.windows(2)
        .position(|window| window == b"\n\n")
        .map(|position| (position, 2))
}

fn find_crlf(data: &[u8]) -> Option<usize> {
    data.windows(2).position(|window| window == b"\r\n")
}

fn parse_status_line(line: &str) -> Result<u16, String> {
    let mut parts = line.split_whitespace();
    let Some(version) = parts.next() else {
        return Err("HTTP 响应状态行为空".to_string());
    };
    if !version.to_ascii_uppercase().starts_with("HTTP/") {
        return Err(format!(
            "HTTP 响应状态行非法：{}",
            snippet(line, MAX_SNIPPET_CHARS)
        ));
    }
    let Some(code) = parts.next() else {
        return Err("HTTP 响应缺少状态码".to_string());
    };
    code.parse::<u16>()
        .map_err(|_| format!("HTTP 状态码非法：{code}"))
}

/// curl 走 HTTP 代理时 `-i` 会在真正响应前写出 CONNECT 隧道应答块
/// （`HTTP/1.1 200 Connection established`）；它不是一个带正文的最终响应。
fn is_proxy_connect_block(status_line: &str) -> bool {
    status_line
        .to_ascii_lowercase()
        .contains("connection established")
}

fn decode_chunked(mut body: &[u8]) -> Result<Vec<u8>, String> {
    let mut output = Vec::new();
    loop {
        if body.is_empty() {
            break;
        }
        let Some(line_end) = find_crlf(body) else {
            break;
        };
        let size_line = String::from_utf8_lossy(&body[..line_end]);
        let size_text = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|_| format!("HTTP 分块大小非法：{size_text}"))?;
        body = &body[line_end + 2..];
        if size == 0 {
            break;
        }
        if body.len() < size {
            output.extend_from_slice(body);
            break;
        }
        output.extend_from_slice(&body[..size]);
        body = &body[size..];
        if body.starts_with(b"\r\n") {
            body = &body[2..];
        } else if body.is_empty() {
            break;
        }
    }
    Ok(output)
}

fn decode_http_body(
    headers: &[(String, String)],
    body: &[u8],
    transfer_decoded: bool,
) -> Result<String, String> {
    let header = |name: &str| {
        headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    };
    let chunked = header("transfer-encoding")
        .is_some_and(|encoding| encoding.to_ascii_lowercase().contains("chunked"));
    let text = if chunked {
        if transfer_decoded {
            // curl 已经按 chunked 解码过响应体，但 `-i` 保留的响应头里仍有
            // `Transfer-Encoding: chunked`；再解一次会把 JSON / SSE 洗坏。
            String::from_utf8_lossy(body).into_owned()
        } else {
            let decoded = decode_chunked(body)?;
            String::from_utf8_lossy(&decoded).into_owned()
        }
    } else {
        let slice = if let Some(length_text) = header("content-length") {
            let length: usize = length_text
                .trim()
                .parse()
                .map_err(|_| format!("HTTP 响应 Content-Length 非法：{length_text}"))?;
            if body.len() < length {
                return Err(format!(
                    "HTTP 响应体不完整：期望 {length} 字节，实际 {} 字节",
                    body.len()
                ));
            }
            &body[..length]
        } else {
            body
        };
        String::from_utf8_lossy(slice).into_owned()
    };
    if transfer_decoded {
        if let Some(trailer) = header("trailer") {
            return Ok(strip_trailer_block(&text, trailer));
        }
    }
    Ok(text)
}

/// curl `-i` 会把 chunked 响应的 trailer 直接接在已解码正文后面（没有分隔符）。
/// 按 `Trailer` 头里的字段名找到尾部 trailer 块并裁掉，避免污染 JSON / SSE。
fn strip_trailer_block(body: &str, trailer_header: &str) -> String {
    let names: Vec<String> = trailer_header
        .split(',')
        .map(|name| name.trim().to_ascii_lowercase())
        .filter(|name| !name.is_empty())
        .collect();
    if names.is_empty() {
        return body.to_string();
    }
    let lower = body.to_ascii_lowercase();
    let mut candidates = Vec::new();
    for name in &names {
        let needle = format!("{name}:");
        let mut search_from = 0usize;
        while let Some(offset) = lower[search_from..].find(&needle) {
            let index = search_from + offset;
            let preceded_ok = index == 0 || {
                let previous = lower.as_bytes()[index - 1];
                matches!(previous, b'\n' | b'\r' | b'}' | b']')
            };
            if preceded_ok && is_trailer_tail(&body[index..], &names) {
                candidates.push(index);
            }
            search_from = index + needle.len();
        }
    }
    let Some(cut) = candidates.into_iter().min() else {
        return body.to_string();
    };
    body[..cut].trim_end_matches(['\r', '\n']).to_string()
}

fn is_trailer_tail(tail: &str, names: &[String]) -> bool {
    let mut saw_field = false;
    for line in tail.lines() {
        let line = line.trim_end_matches('\r').trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, _)) = line.split_once(':') else {
            return false;
        };
        let key = key.trim().to_ascii_lowercase();
        if !names.iter().any(|name| name == &key) {
            return false;
        }
        saw_field = true;
    }
    saw_field
}

fn parse_http_response(raw: &[u8]) -> Result<HttpResponse, String> {
    parse_http_response_mode(raw, false)
}

/// 解析由 curl 输出的响应：curl 已经做过传输解码（chunked），只保留原始头。
fn parse_http_response_transfer_decoded(raw: &[u8]) -> Result<HttpResponse, String> {
    parse_http_response_mode(raw, true)
}

fn parse_http_response_mode(raw: &[u8], transfer_decoded: bool) -> Result<HttpResponse, String> {
    let mut rest = raw;
    loop {
        let Some((header_end, sep_len)) = find_header_end(rest) else {
            return Err("HTTP 响应缺少响应头结束标记".to_string());
        };
        let head = String::from_utf8_lossy(&rest[..header_end]);
        let mut lines = head.lines();
        let Some(status_line) = lines.next() else {
            return Err("HTTP 响应缺少状态行".to_string());
        };
        let status = parse_status_line(status_line)?;
        if (100..200).contains(&status) {
            rest = &rest[header_end + sep_len..];
            if rest.is_empty() {
                return Err("HTTP 响应只有临时状态码，没有最终响应".to_string());
            }
            continue;
        }
        if is_proxy_connect_block(status_line) {
            rest = &rest[header_end + sep_len..];
            if rest.is_empty() {
                return Err("HTTP 响应只有代理 CONNECT 应答，没有最终响应".to_string());
            }
            continue;
        }
        let mut headers = Vec::new();
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
            }
        }
        let body_bytes = &rest[header_end + sep_len..];
        let body = decode_http_body(&headers, body_bytes, transfer_decoded)?;
        return Ok(HttpResponse {
            status,
            headers,
            body,
        });
    }
}

fn parse_sse_messages(body: &str) -> Vec<String> {
    let mut messages = Vec::new();
    let mut current = String::new();
    for line in body.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            if !current.is_empty() {
                messages.push(std::mem::take(&mut current));
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("data:") {
            let data = rest.strip_prefix(' ').unwrap_or(rest);
            if !current.is_empty() {
                current.push('\n');
            }
            current.push_str(data);
        }
    }
    if !current.is_empty() {
        messages.push(current);
    }
    messages
}

fn parse_sse_reply(body: &str, expected_id: i64) -> Result<Option<RpcReply>, String> {
    for message in parse_sse_messages(body) {
        match parse_rpc_response(&message, expected_id) {
            Ok(Some(reply)) => return Ok(Some(reply)),
            Ok(None) | Err(_) => {
                // 有些服务器省略事件间的空行，或把多条 JSON 放在同一事件里，逐行再试。
                for line in message.lines() {
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    if let Ok(Some(reply)) = parse_rpc_response(line, expected_id) {
                        return Ok(Some(reply));
                    }
                }
            }
        }
    }
    Ok(None)
}

/// 原始 chunked 帧是否已经读到零长度块（之后可以跟任意 trailer 行）。
fn chunked_is_finished(body: &[u8]) -> bool {
    let mut rest = body;
    loop {
        let Some(line_end) = find_crlf(rest) else {
            return false;
        };
        let size_line = String::from_utf8_lossy(&rest[..line_end]);
        let size_text = size_line.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(size_text, 16) else {
            return false;
        };
        rest = &rest[line_end + 2..];
        if size == 0 {
            return true;
        }
        if rest.len() < size + 2 {
            return false;
        }
        if &rest[size..size + 2] != b"\r\n" {
            return false;
        }
        rest = &rest[size + 2..];
    }
}

fn response_is_complete(buf: &[u8], expected_id: Option<i64>) -> bool {
    response_is_complete_mode(buf, expected_id, false)
}

fn response_is_complete_mode(buf: &[u8], expected_id: Option<i64>, transfer_decoded: bool) -> bool {
    let Some((header_end, sep_len)) = find_header_end(buf) else {
        return false;
    };
    let head = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = head.lines();
    let Some(status_line) = lines.next() else {
        return false;
    };
    let Ok(status) = parse_status_line(status_line) else {
        return false;
    };
    if (100..200).contains(&status) {
        let rest = &buf[header_end + sep_len..];
        return !rest.is_empty() && response_is_complete_mode(rest, expected_id, transfer_decoded);
    }
    if is_proxy_connect_block(status_line) {
        let rest = &buf[header_end + sep_len..];
        return !rest.is_empty() && response_is_complete_mode(rest, expected_id, transfer_decoded);
    }
    if status == 204 || status == 304 {
        return true;
    }
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    let mut event_stream = false;
    let mut trailer: Option<String> = None;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim();
        match name.as_str() {
            "content-length" => content_length = value.parse().ok(),
            "transfer-encoding" if value.to_ascii_lowercase().contains("chunked") => {
                chunked = true;
            }
            "content-type" if value.to_ascii_lowercase().contains("text/event-stream") => {
                event_stream = true;
            }
            "trailer" => trailer = Some(value.to_string()),
            _ => {}
        }
    }
    let body = &buf[header_end + sep_len..];
    let decoded_body = || {
        let text = String::from_utf8_lossy(body).into_owned();
        if transfer_decoded {
            if let Some(trailer) = trailer.as_deref() {
                return strip_trailer_block(&text, trailer);
            }
        }
        text
    };
    if event_stream {
        return match expected_id {
            Some(id) => {
                let text = decoded_body();
                matches!(parse_sse_reply(&text, id), Ok(Some(_)))
            }
            None => true,
        };
    }
    if chunked && !transfer_decoded {
        if let Some(length) = content_length {
            if body.len() >= length {
                return true;
            }
        }
        if let Some(id) = expected_id {
            let text = String::from_utf8_lossy(body);
            if matches!(parse_sse_reply(&text, id), Ok(Some(_))) {
                return true;
            }
        }
        return chunked_is_finished(body);
    }
    if let Some(length) = content_length {
        if transfer_decoded && chunked {
            // curl 去掉 chunk 帧后 Content-Length（若有）不再可靠，按 JSON 可解析判断。
            return match expected_id {
                Some(id) => body_has_rpc_reply(&decoded_body(), id),
                None => true,
            };
        }
        return body.len() >= length;
    }
    match expected_id {
        Some(id) => body_has_rpc_reply(&decoded_body(), id),
        None => true,
    }
}

fn body_has_rpc_reply(body: &str, expected_id: i64) -> bool {
    matches!(parse_rpc_response(body, expected_id), Ok(Some(_)))
}

fn extract_http_reply(
    response: &HttpResponse,
    expected_id: i64,
    step: &str,
) -> Result<RpcReply, ProbeFailure> {
    if !(200..300).contains(&response.status) {
        let preview = snippet(response.body.trim(), 160);
        let suffix = if preview.is_empty() {
            String::new()
        } else {
            format!("：{preview}")
        };
        return Err(ProbeFailure::failed(format!(
            "{step} 被服务器拒绝：HTTP {}{suffix}",
            response.status
        )));
    }
    let event_stream = response
        .header("content-type")
        .is_some_and(|value| value.to_ascii_lowercase().contains("text/event-stream"));
    if event_stream {
        return match parse_sse_reply(&response.body, expected_id) {
            Ok(Some(reply)) => Ok(reply),
            Ok(None) => Err(ProbeFailure::failed(format!(
                "SSE 响应中未找到 {step} 的 JSON-RPC 结果"
            ))),
            Err(error) => Err(ProbeFailure::failed(format!(
                "{step} 的 SSE 响应解析失败：{error}"
            ))),
        };
    }
    let body = response.body.trim();
    if body.is_empty() {
        return Err(ProbeFailure::failed(format!(
            "服务器对 {step} 返回了空响应（HTTP {}）",
            response.status
        )));
    }
    match parse_rpc_response(body, expected_id) {
        Ok(Some(reply)) => Ok(reply),
        Ok(None) => Err(ProbeFailure::failed(format!(
            "{step} 响应缺少匹配的 JSON-RPC 结果（期望 id {expected_id}）"
        ))),
        Err(error) => Err(ProbeFailure::failed(format!(
            "{step} 响应解析失败：{error}"
        ))),
    }
}

fn connect_tcp_endpoint(
    endpoint: &HttpEndpoint,
    deadline: &Deadline,
) -> Result<TcpStream, ProbeFailure> {
    if deadline.remaining().is_zero() {
        return Err(ProbeFailure::failed(format!(
            "连接 {} 超时（{}）",
            endpoint.host_header,
            format_duration(deadline.timeout)
        )));
    }
    let addrs = (endpoint.host.as_str(), endpoint.port)
        .to_socket_addrs()
        .map_err(|error| {
            ProbeFailure::failed(format!("无法解析主机 {}：{error}", endpoint.host))
        })?;
    let mut stream: Option<TcpStream> = None;
    let mut last_error = String::new();
    for addr in addrs {
        let remaining = deadline.remaining();
        if remaining.is_zero() {
            break;
        }
        match TcpStream::connect_timeout(&addr, remaining) {
            Ok(connected) => {
                stream = Some(connected);
                break;
            }
            Err(error) => last_error = error.to_string(),
        }
    }
    match stream {
        Some(stream) => Ok(stream),
        None if deadline.remaining().is_zero() => Err(ProbeFailure::failed(format!(
            "连接 {} 超时（{}）",
            endpoint.host_header,
            format_duration(deadline.timeout)
        ))),
        None => {
            let reason = if last_error.is_empty() {
                "连接失败".to_string()
            } else {
                last_error
            };
            Err(ProbeFailure::failed(format!(
                "无法连接 {}：{reason}",
                endpoint.host_header
            )))
        }
    }
}

fn http_post_tcp(
    endpoint: &HttpEndpoint,
    body: &str,
    session_id: Option<&str>,
    protocol_version: Option<&str>,
    deadline: &Deadline,
    expected_id: Option<i64>,
) -> Result<HttpResponse, ProbeFailure> {
    let mut stream = connect_tcp_endpoint(endpoint, deadline)?;
    let request = build_http_post_request(endpoint, body, session_id, protocol_version);
    let write_timeout = deadline.remaining().max(Duration::from_millis(1));
    let _ = stream.set_write_timeout(Some(write_timeout));
    stream
        .write_all(request.as_bytes())
        .and_then(|_| stream.flush())
        .map_err(|error| ProbeFailure::failed(format!("发送 HTTP 请求失败：{error}")))?;
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let remaining = deadline.remaining();
        if remaining.is_zero() {
            break;
        }
        let _ = stream.set_read_timeout(Some(remaining));
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                buffer.extend_from_slice(&chunk[..count]);
                if buffer.len() > MAX_RESPONSE_BYTES {
                    return Err(ProbeFailure::failed(format!(
                        "HTTP 响应超过 {MAX_RESPONSE_BYTES} 字节上限"
                    )));
                }
                if response_is_complete(&buffer, expected_id) {
                    break;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                break;
            }
            Err(error) => {
                if buffer.is_empty() {
                    return Err(ProbeFailure::failed(format!("读取 HTTP 响应失败：{error}")));
                }
                break;
            }
        }
    }
    if buffer.is_empty() {
        if deadline.remaining().is_zero() {
            return Err(ProbeFailure::failed(format!(
                "等待 HTTP 响应超时（{}）",
                format_duration(deadline.timeout)
            )));
        }
        return Err(ProbeFailure::failed("服务器没有返回任何 HTTP 响应"));
    }
    parse_http_response(&buffer)
        .map_err(|error| ProbeFailure::failed(format!("解析 HTTP 响应失败：{error}")))
}

fn curl_seconds(remaining: Duration) -> u64 {
    let ceil_seconds = remaining.as_millis().div_ceil(1000).max(1);
    u64::try_from(ceil_seconds).unwrap_or(u64::MAX)
}

fn curl_args(
    endpoint: &HttpEndpoint,
    session_id: Option<&str>,
    protocol_version: Option<&str>,
    remaining: Duration,
) -> Vec<String> {
    let mut args = vec![
        "-sS".to_string(),
        "-i".to_string(),
        "-N".to_string(),
        "--suppress-connect-headers".to_string(),
        "--max-time".to_string(),
        curl_seconds(remaining).to_string(),
        "-X".to_string(),
        "POST".to_string(),
    ];
    for (name, value) in rpc_request_headers(session_id, protocol_version) {
        args.push("-H".to_string());
        args.push(format!("{name}: {value}"));
    }
    args.push("-H".to_string());
    args.push("Connection: close".to_string());
    args.push("--data-binary".to_string());
    args.push("@-".to_string());
    args.push(endpoint.url.clone());
    args
}

fn http_post_curl(
    endpoint: &HttpEndpoint,
    body: &str,
    session_id: Option<&str>,
    protocol_version: Option<&str>,
    deadline: &Deadline,
    expected_id: Option<i64>,
) -> Result<HttpResponse, ProbeFailure> {
    let remaining = deadline.remaining();
    if remaining.is_zero() {
        return Err(ProbeFailure::failed(format!(
            "等待 HTTPS 响应超时（{}）",
            format_duration(deadline.timeout)
        )));
    }
    let mut command = Command::new("curl");
    command.args(curl_args(endpoint, session_id, protocol_version, remaining));
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_process_group(&mut command);
    let child = command
        .spawn()
        .map_err(|error| ProbeFailure::failed(format!("无法启动 curl 发起 https 请求：{error}")))?;
    let mut guard = ChildGuard::new(child);
    let streams = guard.child.as_mut().and_then(|child| {
        Some((
            child.stdin.take()?,
            child.stdout.take()?,
            child.stderr.take()?,
        ))
    });
    let Some((mut stdin, stdout, stderr)) = streams else {
        return Err(ProbeFailure::failed("无法获取 curl 的标准输入输出管道"));
    };
    let write_result = stdin.write_all(body.as_bytes()).and_then(|_| stdin.flush());
    drop(stdin);
    let stdout_rx = spawn_stream_reader(stdout);
    let stderr_rx = spawn_raw_reader(stderr, MAX_STDERR_BYTES);
    let mut stdout_bytes = Vec::new();
    let mut timed_out = false;
    let mut overflow = false;
    loop {
        // curl 已经解好 chunked 响应体：按「传输已解码」判断响应是否到齐，
        // 到齐就立刻杀掉仍可能挂着的事件流 / keep-alive 连接。
        if response_is_complete_mode(&stdout_bytes, expected_id, true) {
            break;
        }
        let remaining = deadline.remaining();
        if remaining.is_zero() {
            timed_out = true;
            break;
        }
        match stdout_rx.recv_timeout(remaining.min(Duration::from_millis(50))) {
            Ok(chunk) => {
                stdout_bytes.extend_from_slice(&chunk);
                if stdout_bytes.len() > MAX_RESPONSE_BYTES {
                    overflow = true;
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if guard.try_wait().is_some() {
                    while let Ok(chunk) = stdout_rx.try_recv() {
                        stdout_bytes.extend_from_slice(&chunk);
                        if stdout_bytes.len() > MAX_RESPONSE_BYTES {
                            overflow = true;
                            break;
                        }
                    }
                    break;
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    if guard.try_wait().is_none() {
        guard.terminate();
    }
    while let Ok(chunk) = stdout_rx.try_recv() {
        if stdout_bytes.len() < MAX_RESPONSE_BYTES {
            let take = (MAX_RESPONSE_BYTES - stdout_bytes.len()).min(chunk.len());
            stdout_bytes.extend_from_slice(&chunk[..take]);
        }
    }
    if overflow {
        return Err(ProbeFailure::failed(format!(
            "HTTPS 响应超过 {MAX_RESPONSE_BYTES} 字节上限"
        )));
    }
    let stderr_bytes = stderr_rx
        .recv_timeout(Duration::from_millis(200))
        .unwrap_or_default();
    guard.terminate();
    if stdout_bytes.is_empty() {
        if let Err(error) = write_result {
            return Err(ProbeFailure::failed(format!(
                "向 curl 写入请求体失败：{error}"
            )));
        }
        let stderr_text = String::from_utf8_lossy(&stderr_bytes);
        let reason = if timed_out || deadline.remaining().is_zero() {
            format!(
                "等待 HTTPS 响应超时（{}）",
                format_duration(deadline.timeout)
            )
        } else if stderr_text.trim().is_empty() {
            "服务器没有返回任何 HTTP 响应".to_string()
        } else {
            format!("curl 请求失败：{}", snippet(stderr_text.trim(), 240))
        };
        return Err(ProbeFailure::failed(reason));
    }
    parse_http_response_transfer_decoded(&stdout_bytes)
        .map_err(|error| ProbeFailure::failed(format!("解析 HTTPS 响应失败：{error}")))
}

fn http_post(
    endpoint: &HttpEndpoint,
    body: &str,
    session_id: Option<&str>,
    protocol_version: Option<&str>,
    deadline: &Deadline,
    expected_id: Option<i64>,
) -> Result<HttpResponse, ProbeFailure> {
    match endpoint.scheme {
        HttpScheme::Http => http_post_tcp(
            endpoint,
            body,
            session_id,
            protocol_version,
            deadline,
            expected_id,
        ),
        HttpScheme::Https => http_post_curl(
            endpoint,
            body,
            session_id,
            protocol_version,
            deadline,
            expected_id,
        ),
    }
}

fn probe_http(server: &McpServerSettings, timeout: Duration) -> Result<ProbeData, ProbeFailure> {
    let deadline = Deadline::new(timeout);
    let endpoint = parse_http_url(&server.url).map_err(ProbeFailure::Failed)?;

    let init_body = initialize_request(1).to_string();
    let init_response = http_post(&endpoint, &init_body, None, None, &deadline, Some(1))?;
    let session_id = init_response
        .header("mcp-session-id")
        .and_then(valid_header_value);
    let init_reply = extract_http_reply(&init_response, 1, "initialize")?;
    let identity = parse_initialize_reply(&init_reply).map_err(ProbeFailure::Failed)?;
    let protocol_version = identity.protocol_version.clone();

    let notification_body = initialized_notification().to_string();
    let notification_response = http_post(
        &endpoint,
        &notification_body,
        session_id.as_deref(),
        protocol_version.as_deref(),
        &deadline,
        None,
    )?;
    if !(200..300).contains(&notification_response.status) {
        return Err(ProbeFailure::failed(format!(
            "服务器拒绝了 notifications/initialized：HTTP {}",
            notification_response.status
        )));
    }

    let mut tools = Vec::new();
    let mut total_tools = 0usize;
    let mut list_truncated = false;
    let mut text_truncated = false;
    let mut has_more_tools = false;
    let mut cursor: Option<String> = None;
    let mut pages = 0usize;
    loop {
        pages += 1;
        let request_id = 1 + i64::try_from(pages).unwrap_or(i64::MAX - 1);
        let request_body = tools_list_request(request_id, cursor.as_deref()).to_string();
        let response = http_post(
            &endpoint,
            &request_body,
            session_id.as_deref(),
            protocol_version.as_deref(),
            &deadline,
            Some(request_id),
        )?;
        let reply = extract_http_reply(&response, request_id, "tools/list")?;
        let page = parse_tools_page(&reply, MAX_PROBE_TOOLS.saturating_sub(tools.len()))
            .map_err(ProbeFailure::Failed)?;
        total_tools = total_tools.saturating_add(page.listed);
        tools.extend(page.tools);
        list_truncated |= page.list_truncated;
        text_truncated |= page.text_truncated;
        match page.next_cursor {
            Some(next) if pages < MAX_TOOL_PAGES && tools.len() < MAX_PROBE_TOOLS => {
                cursor = Some(next);
            }
            Some(_) => {
                has_more_tools = true;
                break;
            }
            None => break,
        }
    }
    let tools_truncated = list_truncated || has_more_tools || tools.len() < total_tools;
    Ok(ProbeData {
        identity,
        tools,
        total_tools,
        tools_truncated,
        has_more_tools,
        tool_text_truncated: text_truncated,
    })
}

// ── 旧版 HTTP+SSE 探测 ───────────────────────────────────────────────────

/// 一条解析后的 SSE 事件（`name == None` 表示未指定事件类型，按默认的 message 处理）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct SseEvent {
    name: Option<String>,
    data: String,
}

impl SseEvent {
    fn is_endpoint(&self) -> bool {
        self.name
            .as_deref()
            .is_some_and(|name| name.eq_ignore_ascii_case("endpoint"))
    }

    fn is_message(&self) -> bool {
        match self.name.as_deref() {
            None => true,
            Some(name) => name.eq_ignore_ascii_case("message"),
        }
    }
}

/// 增量 SSE 行 / 事件解析器：按字节喂入，限制单行与单事件大小。
struct SseEventParser {
    line: Vec<u8>,
    event_name: Option<String>,
    data: String,
}

impl SseEventParser {
    fn new() -> Self {
        Self {
            line: Vec::new(),
            event_name: None,
            data: String::new(),
        }
    }

    fn push(&mut self, bytes: &[u8]) -> Result<Vec<SseEvent>, String> {
        let mut events = Vec::new();
        let mut rest = bytes;
        while let Some(position) = rest.iter().position(|&byte| byte == b'\n') {
            let chunk = &rest[..position];
            rest = &rest[position + 1..];
            if self.line.len().saturating_add(chunk.len()) > MAX_SSE_LINE_BYTES {
                return Err(format!("SSE 单行超过 {MAX_SSE_LINE_BYTES} 字节上限"));
            }
            self.line.extend_from_slice(chunk);
            let line = std::mem::take(&mut self.line);
            self.process_line(&line, &mut events)?;
        }
        if !rest.is_empty() {
            if self.line.len().saturating_add(rest.len()) > MAX_SSE_LINE_BYTES {
                return Err(format!("SSE 单行超过 {MAX_SSE_LINE_BYTES} 字节上限"));
            }
            self.line.extend_from_slice(rest);
        }
        Ok(events)
    }

    fn process_line(&mut self, bytes: &[u8], events: &mut Vec<SseEvent>) -> Result<(), String> {
        let bytes = match bytes.last() {
            Some(b'\r') => &bytes[..bytes.len() - 1],
            _ => bytes,
        };
        if bytes.is_empty() {
            if self.data.is_empty() && self.event_name.is_none() {
                return Ok(());
            }
            events.push(SseEvent {
                name: self.event_name.take(),
                data: std::mem::take(&mut self.data),
            });
            return Ok(());
        }
        if bytes[0] == b':' {
            // 注释行（keep-alive / heartbeat）忽略。
            return Ok(());
        }
        let line = String::from_utf8_lossy(bytes);
        let line: &str = &line;
        let (field, value) = match line.find(':') {
            Some(index) => (&line[..index], &line[index + 1..]),
            None => (line, ""),
        };
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => {
                if value.is_empty() {
                    self.event_name = None;
                } else if value.chars().count() > MAX_SSE_EVENT_NAME_CHARS {
                    return Err(format!(
                        "SSE event 名称超过 {MAX_SSE_EVENT_NAME_CHARS} 个字符上限"
                    ));
                } else {
                    self.event_name = Some(value.to_string());
                }
            }
            "data" => {
                let separator = usize::from(!self.data.is_empty());
                if self
                    .data
                    .len()
                    .saturating_add(separator)
                    .saturating_add(value.len())
                    > MAX_SSE_EVENT_BYTES
                {
                    return Err(format!("SSE 事件数据超过 {MAX_SSE_EVENT_BYTES} 字节上限"));
                }
                if separator == 1 {
                    self.data.push('\n');
                }
                self.data.push_str(value);
            }
            _ => {}
        }
        Ok(())
    }
}

/// 增量 HTTP chunked 传输解码器（供 TCP 上的 SSE 长连接使用）。
struct ChunkedDecoder {
    raw: Vec<u8>,
    remaining: usize,
    need_crlf: bool,
    done: bool,
}

impl ChunkedDecoder {
    fn new() -> Self {
        Self {
            raw: Vec::new(),
            remaining: 0,
            need_crlf: false,
            done: false,
        }
    }

    fn push(&mut self, bytes: &[u8]) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        if self.done {
            return Ok(out);
        }
        self.raw.extend_from_slice(bytes);
        loop {
            if self.done {
                break;
            }
            if self.remaining > 0 {
                if self.raw.is_empty() {
                    break;
                }
                let take = self.remaining.min(self.raw.len());
                out.extend_from_slice(&self.raw[..take]);
                self.raw.drain(..take);
                self.remaining -= take;
                if self.remaining == 0 {
                    self.need_crlf = true;
                }
                continue;
            }
            if self.need_crlf {
                if self.raw.len() < 2 {
                    break;
                }
                if &self.raw[..2] != b"\r\n" {
                    return Err("SSE 分块数据后缺少 CRLF".to_string());
                }
                self.raw.drain(..2);
                self.need_crlf = false;
                continue;
            }
            let Some(line_end) = find_crlf(&self.raw) else {
                if self.raw.len() > MAX_SSE_LINE_BYTES {
                    return Err(format!("SSE 分块大小行超过 {MAX_SSE_LINE_BYTES} 字节上限"));
                }
                break;
            };
            let size = {
                let size_line = String::from_utf8_lossy(&self.raw[..line_end]);
                let text = size_line.split(';').next().unwrap_or("").trim().to_string();
                usize::from_str_radix(&text, 16)
                    .map_err(|_| format!("SSE 分块大小非法：{}", snippet(&text, 80)))?
            };
            self.raw.drain(..line_end + 2);
            if size == 0 {
                self.done = true;
                self.raw.clear();
                break;
            }
            self.remaining = size;
        }
        Ok(out)
    }
}

/// 流式响应头解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
struct StreamHead {
    status: u16,
    headers: Vec<(String, String)>,
}

impl StreamHead {
    fn header(&self, name: &str) -> Option<&str> {
        let wanted = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(key, _)| *key == wanted)
            .map(|(_, value)| value.as_str())
    }
}

/// 从流式缓冲区里取出一个完整的最终响应头（跳过 1xx 与代理 CONNECT 应答）。
/// 已经把消费掉的字节从 `buffer` 移除；未到齐时返回 `Ok(None)`。
fn take_stream_head(buffer: &mut Vec<u8>) -> Result<Option<StreamHead>, String> {
    loop {
        let Some((header_end, sep_len)) = find_header_end(buffer) else {
            if buffer.len() > MAX_HTTP_HEAD_BYTES {
                return Err(format!("响应头超过 {MAX_HTTP_HEAD_BYTES} 字节上限"));
            }
            return Ok(None);
        };
        if header_end > MAX_HTTP_HEAD_BYTES {
            return Err(format!("响应头超过 {MAX_HTTP_HEAD_BYTES} 字节上限"));
        }
        let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
        let mut lines = head.lines();
        let Some(status_line) = lines.next() else {
            return Err("响应缺少状态行".to_string());
        };
        let status = parse_status_line(status_line)?;
        buffer.drain(..header_end + sep_len);
        if (100..200).contains(&status) || is_proxy_connect_block(status_line) {
            if buffer.is_empty() {
                return Ok(None);
            }
            continue;
        }
        let mut headers = Vec::new();
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
            }
        }
        return Ok(Some(StreamHead { status, headers }));
    }
}

fn read_sse_handshake(
    rx: &Receiver<Result<Vec<u8>, String>>,
    stderr_rx: Option<&Receiver<Vec<u8>>>,
    deadline: &Deadline,
    head_buf: &mut Vec<u8>,
) -> Result<StreamHead, ProbeFailure> {
    loop {
        let remaining = deadline.remaining();
        if remaining.is_zero() {
            return Err(ProbeFailure::failed(format!(
                "等待 SSE 握手响应超时（{}）",
                format_duration(deadline.timeout)
            )));
        }
        match rx.recv_timeout(remaining) {
            Ok(Ok(chunk)) => {
                head_buf.extend_from_slice(&chunk);
                match take_stream_head(head_buf) {
                    Ok(Some(head)) => return Ok(head),
                    Ok(None) => continue,
                    Err(error) => {
                        return Err(ProbeFailure::failed(format!(
                            "解析 SSE 握手响应失败：{error}"
                        )));
                    }
                }
            }
            Ok(Err(error)) => {
                return Err(ProbeFailure::failed(format!(
                    "读取 SSE 握手响应失败：{error}{}",
                    curl_stderr_suffix(stderr_rx)
                )));
            }
            Err(RecvTimeoutError::Timeout) => {
                return Err(ProbeFailure::failed(format!(
                    "等待 SSE 握手响应超时（{}）",
                    format_duration(deadline.timeout)
                )));
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err(ProbeFailure::failed(format!(
                    "SSE 服务器在返回握手响应前关闭了连接{}",
                    curl_stderr_suffix(stderr_rx)
                )));
            }
        }
    }
}

fn validate_sse_handshake(head: &StreamHead) -> Result<(), ProbeFailure> {
    if !(200..300).contains(&head.status) {
        return Err(ProbeFailure::failed(format!(
            "SSE 握手被服务器拒绝：HTTP {}",
            head.status
        )));
    }
    if let Some(content_type) = head.header("content-type") {
        if !content_type
            .to_ascii_lowercase()
            .contains("text/event-stream")
        {
            return Err(ProbeFailure::failed(format!(
                "SSE 握手响应的 Content-Type 不是 text/event-stream：{}",
                snippet(content_type, MAX_SNIPPET_CHARS)
            )));
        }
    }
    Ok(())
}

fn build_sse_get_request(endpoint: &HttpEndpoint) -> String {
    format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nAccept: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\n\r\n",
        endpoint.path, endpoint.host_header
    )
}

fn sse_curl_args(endpoint: &HttpEndpoint, remaining: Duration) -> Vec<String> {
    vec![
        "-sS".to_string(),
        "-i".to_string(),
        "-N".to_string(),
        "--suppress-connect-headers".to_string(),
        "--max-time".to_string(),
        curl_seconds(remaining).to_string(),
        "-X".to_string(),
        "GET".to_string(),
        "-H".to_string(),
        "Accept: text/event-stream".to_string(),
        "-H".to_string(),
        "Cache-Control: no-cache".to_string(),
        "-H".to_string(),
        "Connection: keep-alive".to_string(),
        endpoint.url.clone(),
    ]
}

fn spawn_sse_reader(mut reader: impl Read + Send + 'static) -> Receiver<Result<Vec<u8>, String>> {
    let (sender, receiver) = mpsc::sync_channel(MAX_PENDING_SSE_CHUNKS);
    thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(count) => {
                    if sender.send(Ok(chunk[..count].to_vec())).is_err() {
                        break;
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    let _ = sender.send(Err(error.to_string()));
                    break;
                }
            }
        }
    });
    receiver
}

fn curl_stderr_suffix(stderr_rx: Option<&Receiver<Vec<u8>>>) -> String {
    let Some(rx) = stderr_rx else {
        return String::new();
    };
    let Ok(bytes) = rx.recv_timeout(Duration::from_millis(100)) else {
        return String::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("；curl：{}", snippet(trimmed, MAX_SNIPPET_CHARS))
    }
}

/// 事件流连接的清理守卫：Drop 时关闭 socket / 结束 curl 并等待读取线程退出。
struct SseStreamGuard {
    stop: Arc<AtomicBool>,
    reader: Option<thread::JoinHandle<()>>,
    tcp_shutdown: Option<TcpStream>,
    child: Option<ChildGuard>,
}

impl Drop for SseStreamGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(stream) = self.tcp_shutdown.take() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        if let Some(mut child) = self.child.take() {
            child.terminate();
        }
        if let Some(handle) = self.reader.take() {
            let _ = handle.join();
        }
    }
}

struct SseStream {
    // 必须先于 `_guard` 声明：Drop 时字段按声明顺序释放，先关闭接收端让可能
    // 阻塞在背压 send 上的读取线程退出，再由 guard 关闭连接并 join，避免死锁。
    rx: Receiver<Result<Vec<u8>, String>>,
    _guard: SseStreamGuard,
    stderr_rx: Option<Receiver<Vec<u8>>>,
    chunked: Option<ChunkedDecoder>,
    parser: SseEventParser,
    events: VecDeque<SseEvent>,
    total_bytes: usize,
}

impl SseStream {
    fn open(endpoint: &HttpEndpoint, deadline: &Deadline) -> Result<Self, ProbeFailure> {
        let (guard, rx, stderr_rx, transfer_decoded) = match endpoint.scheme {
            HttpScheme::Http => {
                let mut stream = connect_tcp_endpoint(endpoint, deadline)?;
                let request = build_sse_get_request(endpoint);
                let write_timeout = deadline.remaining().max(Duration::from_millis(1));
                let _ = stream.set_write_timeout(Some(write_timeout));
                stream
                    .write_all(request.as_bytes())
                    .and_then(|_| stream.flush())
                    .map_err(|error| {
                        ProbeFailure::failed(format!("发送 SSE 握手请求失败：{error}"))
                    })?;
                let tcp_shutdown = stream.try_clone().ok();
                let stop = Arc::new(AtomicBool::new(false));
                let stop_thread = stop.clone();
                let (sender, rx) = mpsc::sync_channel(MAX_PENDING_SSE_CHUNKS);
                let reader = thread::spawn(move || {
                    let mut stream = stream;
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
                    let mut chunk = [0u8; 4096];
                    loop {
                        if stop_thread.load(Ordering::Relaxed) {
                            break;
                        }
                        match stream.read(&mut chunk) {
                            Ok(0) => break,
                            Ok(count) => {
                                if sender.send(Ok(chunk[..count].to_vec())).is_err() {
                                    break;
                                }
                            }
                            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {
                                continue;
                            }
                            Err(error)
                                if matches!(
                                    error.kind(),
                                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                                ) =>
                            {
                                continue;
                            }
                            Err(error) => {
                                let _ = sender.send(Err(error.to_string()));
                                break;
                            }
                        }
                    }
                });
                (
                    SseStreamGuard {
                        stop,
                        reader: Some(reader),
                        tcp_shutdown,
                        child: None,
                    },
                    rx,
                    None,
                    false,
                )
            }
            HttpScheme::Https => {
                let remaining = deadline.remaining();
                if remaining.is_zero() {
                    return Err(ProbeFailure::failed(format!(
                        "等待 HTTPS SSE 握手超时（{}）",
                        format_duration(deadline.timeout)
                    )));
                }
                let mut command = Command::new("curl");
                command.args(sse_curl_args(endpoint, remaining));
                command
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                configure_process_group(&mut command);
                let child = command.spawn().map_err(|error| {
                    ProbeFailure::failed(format!("无法启动 curl 发起 https SSE 握手：{error}"))
                })?;
                let mut child_guard = ChildGuard::new(child);
                let streams = child_guard
                    .child
                    .as_mut()
                    .and_then(|child| Some((child.stdout.take()?, child.stderr.take()?)));
                let Some((stdout, stderr)) = streams else {
                    return Err(ProbeFailure::failed("无法获取 curl 的标准输出管道"));
                };
                let rx = spawn_sse_reader(stdout);
                let stderr_rx = spawn_raw_reader(stderr, MAX_STDERR_BYTES);
                (
                    SseStreamGuard {
                        stop: Arc::new(AtomicBool::new(false)),
                        reader: None,
                        tcp_shutdown: None,
                        child: Some(child_guard),
                    },
                    rx,
                    Some(stderr_rx),
                    true,
                )
            }
        };

        let mut head_buf: Vec<u8> = Vec::new();
        let head = match read_sse_handshake(&rx, stderr_rx.as_ref(), deadline, &mut head_buf) {
            Ok(head) => head,
            Err(error) => {
                // 先释放接收端：读取线程若被有界通道背压阻塞在 send 上，会立刻
                // 返回错误并退出，随后 guard 关闭连接并 join 才不会互相等待。
                drop(rx);
                return Err(error);
            }
        };
        if let Err(error) = validate_sse_handshake(&head) {
            drop(rx);
            return Err(error);
        }
        let chunked = !transfer_decoded
            && head
                .header("transfer-encoding")
                .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"));
        let mut stream = Self {
            rx,
            _guard: guard,
            stderr_rx,
            chunked: chunked.then(ChunkedDecoder::new),
            parser: SseEventParser::new(),
            events: VecDeque::new(),
            total_bytes: 0,
        };
        if !head_buf.is_empty() {
            stream.total_bytes = head_buf.len();
            stream.feed_bytes(&head_buf)?;
        }
        Ok(stream)
    }

    fn feed_bytes(&mut self, bytes: &[u8]) -> Result<(), ProbeFailure> {
        if let Some(decoder) = self.chunked.as_mut() {
            let decoded = decoder
                .push(bytes)
                .map_err(|error| ProbeFailure::failed(format!("解析 SSE 分块传输失败：{error}")))?;
            self.parse_bytes(&decoded)
        } else {
            self.parse_bytes(bytes)
        }
    }

    fn parse_bytes(&mut self, bytes: &[u8]) -> Result<(), ProbeFailure> {
        if bytes.is_empty() {
            return Ok(());
        }
        let events = self
            .parser
            .push(bytes)
            .map_err(|error| ProbeFailure::failed(format!("SSE 事件解析失败：{error}")))?;
        self.events.extend(events);
        Ok(())
    }

    fn stderr_detail(&self) -> String {
        curl_stderr_suffix(self.stderr_rx.as_ref())
    }

    /// 取下一个事件；连接断开返回 `Ok(None)`，超时 / 协议 / 大小超限返回错误。
    fn poll_event(
        &mut self,
        deadline: &Deadline,
        label: &str,
    ) -> Result<Option<SseEvent>, ProbeFailure> {
        loop {
            if let Some(event) = self.events.pop_front() {
                return Ok(Some(event));
            }
            let remaining = deadline.remaining();
            if remaining.is_zero() {
                return Err(ProbeFailure::failed(format!(
                    "等待{label}超时（{}）",
                    format_duration(deadline.timeout)
                )));
            }
            match self.rx.recv_timeout(remaining) {
                Ok(Ok(chunk)) => {
                    self.total_bytes = self.total_bytes.saturating_add(chunk.len());
                    if self.total_bytes > MAX_SSE_STREAM_BYTES {
                        return Err(ProbeFailure::failed(format!(
                            "SSE 流数据超过 {MAX_SSE_STREAM_BYTES} 字节上限"
                        )));
                    }
                    self.feed_bytes(&chunk)?;
                }
                Ok(Err(error)) => {
                    return Err(ProbeFailure::failed(format!(
                        "读取 SSE 流失败：{error}{}",
                        self.stderr_detail()
                    )));
                }
                Err(RecvTimeoutError::Timeout) => {
                    return Err(ProbeFailure::failed(format!(
                        "等待{label}超时（{}）",
                        format_duration(deadline.timeout)
                    )));
                }
                Err(RecvTimeoutError::Disconnected) => return Ok(None),
            }
        }
    }

    fn wait_endpoint(
        &mut self,
        base: &HttpEndpoint,
        deadline: &Deadline,
    ) -> Result<HttpEndpoint, ProbeFailure> {
        loop {
            match self.poll_event(deadline, " SSE endpoint 事件")? {
                Some(event) => {
                    if event.is_endpoint() {
                        return resolve_sse_endpoint(base, &event.data).map_err(|error| {
                            ProbeFailure::failed(format!("SSE endpoint 事件无效：{error}"))
                        });
                    }
                }
                None => {
                    return Err(ProbeFailure::failed(format!(
                        "SSE 服务器在发送 endpoint 事件前关闭了连接{}",
                        self.stderr_detail()
                    )));
                }
            }
        }
    }

    fn wait_reply(
        &mut self,
        expected_id: i64,
        step: &str,
        deadline: &Deadline,
    ) -> Result<RpcReply, ProbeFailure> {
        loop {
            match self.poll_event(deadline, &format!(" {step} 响应"))? {
                Some(event) => {
                    if !event.is_message() {
                        continue;
                    }
                    let data = event.data.trim();
                    if data.is_empty() {
                        continue;
                    }
                    match parse_rpc_response(data, expected_id) {
                        Ok(Some(reply)) => return Ok(reply),
                        Ok(None) => continue,
                        Err(error) => {
                            // 少数服务器省略事件分隔或多个 JSON 写在同一事件里，逐行再试。
                            let mut matched = None;
                            for line in data.lines() {
                                let line = line.trim();
                                if line.is_empty() {
                                    continue;
                                }
                                if let Ok(Some(reply)) = parse_rpc_response(line, expected_id) {
                                    matched = Some(reply);
                                    break;
                                }
                            }
                            if let Some(reply) = matched {
                                return Ok(reply);
                            }
                            return Err(ProbeFailure::failed(format!(
                                "{step} 的 SSE 消息格式错误：{error}"
                            )));
                        }
                    }
                }
                None => {
                    return Err(ProbeFailure::failed(format!(
                        "SSE 服务器在返回 {step} 响应前关闭了连接（未收到匹配 id {expected_id} 的消息）{}",
                        self.stderr_detail()
                    )));
                }
            }
        }
    }
}

/// 把 endpoint 事件里的地址解析成 POST 端点：支持相对路径、绝对路径与同源绝对地址。
fn resolve_sse_endpoint(base: &HttpEndpoint, data: &str) -> Result<HttpEndpoint, String> {
    let raw = data.trim();
    if raw.is_empty() {
        return Err("endpoint 事件缺少地址".to_string());
    }
    if raw
        .chars()
        .any(|character| matches!(character, '\r' | '\n' | '\0'))
    {
        return Err("endpoint 地址含非法控制字符".to_string());
    }
    if raw.chars().any(char::is_whitespace) {
        return Err("endpoint 地址含空白字符".to_string());
    }
    let lower = raw.to_ascii_lowercase();
    let candidate = if lower.starts_with("http://") || lower.starts_with("https://") {
        raw.to_string()
    } else if raw.starts_with("//") {
        format!("{}:{raw}", base.scheme.as_str())
    } else if raw.contains("://") {
        return Err(format!(
            "endpoint 使用了不支持的协议：{}",
            snippet(raw, MAX_SNIPPET_CHARS)
        ));
    } else if raw.starts_with('/') {
        format!("{}://{}{raw}", base.scheme.as_str(), base.host_header)
    } else if raw.starts_with('?') {
        format!(
            "{}://{}{}{raw}",
            base.scheme.as_str(),
            base.host_header,
            base.path
        )
    } else {
        let base_path = base.path.split('?').next().unwrap_or("/");
        let directory = match base_path.rfind('/') {
            Some(index) => &base_path[..=index],
            None => "/",
        };
        format!(
            "{}://{}{directory}{raw}",
            base.scheme.as_str(),
            base.host_header
        )
    };
    let resolved =
        parse_http_url(&candidate).map_err(|error| format!("endpoint 地址非法：{error}"))?;
    if resolved.scheme != base.scheme
        || !resolved.host.eq_ignore_ascii_case(&base.host)
        || resolved.port != base.port
    {
        return Err(format!("endpoint 指向了不同的服务器：{}", resolved.url));
    }
    Ok(resolved)
}

/// 向 SSE 握手得到的端点 POST 一条 JSON-RPC 消息，只要求 2xx（响应正文走事件流）。
fn sse_post(
    endpoint: &HttpEndpoint,
    body: &str,
    deadline: &Deadline,
    step: &str,
) -> Result<(), ProbeFailure> {
    let response = http_post(endpoint, body, None, None, deadline, None)?;
    if !(200..300).contains(&response.status) {
        let preview = snippet(response.body.trim(), 160);
        let suffix = if preview.is_empty() {
            String::new()
        } else {
            format!("：{preview}")
        };
        return Err(ProbeFailure::failed(format!(
            "{step} 被服务器拒绝：HTTP {}{suffix}",
            response.status
        )));
    }
    Ok(())
}

fn probe_sse(server: &McpServerSettings, timeout: Duration) -> Result<ProbeData, ProbeFailure> {
    let deadline = Deadline::new(timeout);
    let base = parse_http_url(&server.url).map_err(ProbeFailure::Failed)?;
    let mut stream = SseStream::open(&base, &deadline)?;
    let post_endpoint = stream.wait_endpoint(&base, &deadline)?;

    let init_body = initialize_request(1).to_string();
    sse_post(&post_endpoint, &init_body, &deadline, "initialize")?;
    let init_reply = stream.wait_reply(1, "initialize", &deadline)?;
    let identity = parse_initialize_reply(&init_reply).map_err(ProbeFailure::Failed)?;

    let notification_body = initialized_notification().to_string();
    sse_post(
        &post_endpoint,
        &notification_body,
        &deadline,
        "notifications/initialized",
    )?;

    let mut tools = Vec::new();
    let mut total_tools = 0usize;
    let mut list_truncated = false;
    let mut text_truncated = false;
    let mut has_more_tools = false;
    let mut cursor: Option<String> = None;
    let mut pages = 0usize;
    loop {
        pages += 1;
        let request_id = 1 + i64::try_from(pages).unwrap_or(i64::MAX - 1);
        let request_body = tools_list_request(request_id, cursor.as_deref()).to_string();
        sse_post(&post_endpoint, &request_body, &deadline, "tools/list")?;
        let reply = stream.wait_reply(request_id, "tools/list", &deadline)?;
        let page = parse_tools_page(&reply, MAX_PROBE_TOOLS.saturating_sub(tools.len()))
            .map_err(ProbeFailure::Failed)?;
        total_tools = total_tools.saturating_add(page.listed);
        tools.extend(page.tools);
        list_truncated |= page.list_truncated;
        text_truncated |= page.text_truncated;
        match page.next_cursor {
            Some(next) if pages < MAX_TOOL_PAGES && tools.len() < MAX_PROBE_TOOLS => {
                cursor = Some(next);
            }
            Some(_) => {
                has_more_tools = true;
                break;
            }
            None => break,
        }
    }
    let tools_truncated = list_truncated || has_more_tools || tools.len() < total_tools;
    Ok(ProbeData {
        identity,
        tools,
        total_tools,
        tools_truncated,
        has_more_tools,
        tool_text_truncated: text_truncated,
    })
}

// ── 小工具 ───────────────────────────────────────────────────────────────

fn snippet(text: &str, max_chars: usize) -> String {
    let single_line = text
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>();
    let trimmed = single_line.trim();
    truncate_chars(trimmed, max_chars)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

// ── 界面共享的探测状态 ───────────────────────────────────────────────────

/// 单个服务器的探测状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpProbeState {
    /// 正在后台探测。
    Running,
    /// 探测已结束。
    Finished(ProbeReport),
}

/// 探测状态中心：由壳层持有（`ShellView::mcp_probe_hub`），页面通过它
/// 发起后台探测并读取每个服务器的最新状态，切换设置子页后结果仍然保留。
pub struct McpProbeHub {
    states: HashMap<String, McpProbeState>,
    sequences: HashMap<String, u64>,
}

impl McpProbeHub {
    /// 构造空的状态中心。
    pub fn new() -> Self {
        Self {
            states: HashMap::new(),
            sequences: HashMap::new(),
        }
    }

    /// 读取指定服务器 id 的探测状态。
    pub fn state(&self, id: &str) -> Option<&McpProbeState> {
        self.states.get(id)
    }

    /// 指定服务器是否正在探测。
    pub fn is_running(&self, id: &str) -> bool {
        matches!(self.states.get(id), Some(McpProbeState::Running))
    }

    /// 在后台发起一次探测（以配置里的服务器 id 为键）；同一键的旧任务结果会被代次丢弃。
    pub fn start(&mut self, server: McpServerSettings, timeout: Duration, cx: &mut Context<Self>) {
        let key = server.id.clone();
        self.start_keyed(key, server, timeout, cx);
    }

    /// 以自定义键在后台发起探测（编辑器草稿用独立键，避免覆盖已保存行的结果）。
    pub fn start_keyed(
        &mut self,
        key: String,
        server: McpServerSettings,
        timeout: Duration,
        cx: &mut Context<Self>,
    ) {
        let sequence = {
            let entry = self.sequences.entry(key.clone()).or_insert(0);
            *entry = entry.wrapping_add(1);
            *entry
        };
        self.states.insert(key.clone(), McpProbeState::Running);
        cx.spawn(async move |this, cx| {
            let report = cx
                .background_executor()
                .spawn(async move { probe_server(&server, timeout) })
                .await;
            let _ = this.update(cx, |hub, cx| hub.finish(&key, sequence, report, cx));
        })
        .detach();
        cx.notify();
    }

    fn finish(&mut self, id: &str, sequence: u64, report: ProbeReport, cx: &mut Context<Self>) {
        if self.sequences.get(id).copied() != Some(sequence) {
            return;
        }
        self.states
            .insert(id.to_string(), McpProbeState::Finished(report));
        cx.notify();
    }

    /// 清掉指定服务器的状态（配置变更或删除后旧结果不再可信）。
    pub fn clear(&mut self, id: &str) {
        if let Some(entry) = self.sequences.get_mut(id) {
            *entry = entry.wrapping_add(1);
        }
        self.states.remove(id);
    }
}

impl Default for McpProbeHub {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    // 逐个导入被测项：`use super::*` 会把父模块的 `use gpui_kit::*` 带进来，
    // 让 `#[test]` 解析到 GPUI 的 `test` 属性宏上。
    use super::{
        build_http_post_request, build_sse_get_request, curl_args, encode_jsonrpc_line,
        find_header_end, initialize_request, initialized_notification, parse_http_response,
        parse_http_response_transfer_decoded, parse_http_url, parse_initialize_reply,
        parse_rpc_response, parse_sse_messages, parse_sse_reply, parse_tools_page, probe_server,
        resolve_sse_endpoint, response_is_complete, response_is_complete_mode, sse_curl_args,
        tools_list_request, ChunkedDecoder, HttpScheme, ProbeReport, ProbeStatus, ProbeTool,
        RpcReply, ServerIdentity, SseEventParser, SseStream, SseStreamGuard, MAX_PROBE_TOOLS,
        MAX_RESPONSE_BYTES, MAX_SSE_EVENT_BYTES, MAX_SSE_LINE_BYTES, MAX_TOOL_DESCRIPTION_CHARS,
        MAX_TOOL_NAME_CHARS, PROTOCOL_VERSION,
    };
    use melody_core::config::{McpServerSettings, McpServerTransport};
    use serde_json::{json, Value};
    use std::collections::BTreeMap;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    fn stdio_server(command: &str, args: &[&str], env: &[(&str, &str)]) -> McpServerSettings {
        McpServerSettings {
            id: "mcp-1".to_string(),
            name: "Test".to_string(),
            transport: McpServerTransport::Stdio,
            command: command.to_string(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
            env: env
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect::<BTreeMap<_, _>>(),
            url: String::new(),
            enabled: true,
        }
    }

    #[test]
    fn initialize_request_has_expected_shape() {
        let request = initialize_request(7);
        assert_eq!(request["jsonrpc"], "2.0");
        assert_eq!(request["id"], 7);
        assert_eq!(request["method"], "initialize");
        assert_eq!(request["params"]["protocolVersion"], PROTOCOL_VERSION);
        assert!(request["params"]["capabilities"].is_object());
        assert_eq!(request["params"]["clientInfo"]["name"], "melody-alpha");
        assert!(request["params"]["clientInfo"]["version"].is_string());

        let notification = initialized_notification();
        assert_eq!(notification["jsonrpc"], "2.0");
        assert_eq!(notification["method"], "notifications/initialized");
        assert!(notification.get("id").is_none());

        let page = tools_list_request(2, Some("cursor-1"));
        assert_eq!(page["method"], "tools/list");
        assert_eq!(page["id"], 2);
        assert_eq!(page["params"]["cursor"], "cursor-1");
        let first = tools_list_request(2, None);
        assert_eq!(first["params"], json!({}));
    }

    #[test]
    fn jsonrpc_line_is_compact_newline_terminated() {
        let line = encode_jsonrpc_line(&initialize_request(1));
        assert!(line.ends_with('\n'));
        assert!(!line.trim_end().contains("\n  "));
        assert!(serde_json::from_str::<Value>(line.trim()).is_ok());
    }

    #[test]
    fn rpc_response_parsing_matches_ids_and_reports_errors() {
        let result = parse_rpc_response(r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#, 1)
            .unwrap()
            .unwrap();
        assert_eq!(result, RpcReply::Result(json!({"ok": true})));

        let error = parse_rpc_response(
            r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32601,"message":"Method not found"}}"#,
            2,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            error,
            RpcReply::Error {
                code: -32601,
                message: "Method not found".to_string()
            }
        );

        // 字符串 id 也接受。
        let string_id = parse_rpc_response(r#"{"jsonrpc":"2.0","id":"3","result":{}}"#, 3)
            .unwrap()
            .unwrap();
        assert_eq!(string_id, RpcReply::Result(json!({})));

        // 通知 / 其他 id 的响应 / 空行一律忽略。
        assert_eq!(
            parse_rpc_response(r#"{"jsonrpc":"2.0","method":"notifications/progress"}"#, 1)
                .unwrap(),
            None
        );
        assert_eq!(
            parse_rpc_response(r#"{"jsonrpc":"2.0","id":9,"result":{}}"#, 1).unwrap(),
            None
        );
        assert_eq!(parse_rpc_response("   \n", 1).unwrap(), None);

        // 批量响应里找匹配 id。
        let batch = parse_rpc_response(
            r#"[{"jsonrpc":"2.0","id":1,"result":{"a":1}},{"jsonrpc":"2.0","id":2,"result":{"b":2}}]"#,
            2,
        )
        .unwrap()
        .unwrap();
        assert_eq!(batch, RpcReply::Result(json!({"b": 2})));

        let malformed = parse_rpc_response("not json", 1).unwrap_err();
        assert!(malformed.contains("不是合法 JSON"), "{malformed}");
    }

    #[test]
    fn initialize_reply_extracts_server_identity_and_errors() {
        let reply = RpcReply::Result(json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "filesystem", "version": "1.2.3"}
        }));
        let identity = parse_initialize_reply(&reply).unwrap();
        assert_eq!(identity.name.as_deref(), Some("filesystem"));
        assert_eq!(identity.version.as_deref(), Some("1.2.3"));
        assert_eq!(identity.protocol_version.as_deref(), Some("2024-11-05"));

        let bare = parse_initialize_reply(&RpcReply::Result(json!({}))).unwrap();
        assert_eq!(bare, ServerIdentity::default());

        let rejected = parse_initialize_reply(&RpcReply::Error {
            code: -32600,
            message: "bad request".to_string(),
        })
        .unwrap_err();
        assert!(rejected.contains("initialize"), "{rejected}");
        assert!(rejected.contains("-32600"), "{rejected}");

        let not_object = parse_initialize_reply(&RpcReply::Result(json!("oops"))).unwrap_err();
        assert!(not_object.contains("result"), "{not_object}");
    }

    #[test]
    fn tools_reply_maps_and_caps_tools() {
        let reply = RpcReply::Result(json!({
            "tools": [
                {"name": "read_file", "description": "读取\n文件   内容"},
                {"name": "write_file"},
                {"description": "缺少名称"},
                {"name": "   "},
            ],
            "nextCursor": "page-2"
        }));
        let page = parse_tools_page(&reply, 10).unwrap();
        assert_eq!(page.listed, 2);
        assert_eq!(
            page.tools,
            vec![
                ProbeTool {
                    name: "read_file".to_string(),
                    description: "读取 文件 内容".to_string(),
                },
                ProbeTool {
                    name: "write_file".to_string(),
                    description: String::new(),
                },
            ]
        );
        assert_eq!(page.next_cursor.as_deref(), Some("page-2"));
        assert!(!page.list_truncated);
        assert!(!page.text_truncated);

        // 数量上限触发截断，但 listed 仍反映服务器声明总数。
        let many = RpcReply::Result(json!({
            "tools": (0..MAX_PROBE_TOOLS + 5)
                .map(|index| json!({"name": format!("tool-{index}"), "description": "d"}))
                .collect::<Vec<_>>()
        }));
        let capped = parse_tools_page(&many, MAX_PROBE_TOOLS).unwrap();
        assert_eq!(capped.tools.len(), MAX_PROBE_TOOLS);
        assert_eq!(capped.listed, MAX_PROBE_TOOLS + 5);
        assert!(capped.list_truncated);
        assert!(!capped.text_truncated);

        // 名称 / 描述分别截断。
        let long = RpcReply::Result(json!({
            "tools": [{
                "name": "n".repeat(MAX_TOOL_NAME_CHARS + 10),
                "description": "描".repeat(MAX_TOOL_DESCRIPTION_CHARS + 10)
            }]
        }));
        let clipped = parse_tools_page(&long, 10).unwrap();
        assert!(!clipped.list_truncated);
        assert!(clipped.text_truncated);
        assert_eq!(clipped.tools[0].name.chars().count(), MAX_TOOL_NAME_CHARS);
        assert!(clipped.tools[0].name.ends_with('…'));
        assert_eq!(
            clipped.tools[0].description.chars().count(),
            MAX_TOOL_DESCRIPTION_CHARS
        );

        // 缺少 tools 视为空列表；非数组报错；错误响应报错。
        let empty = parse_tools_page(&RpcReply::Result(json!({})), 10).unwrap();
        assert_eq!(empty.listed, 0);
        assert!(empty.tools.is_empty());
        let bad_shape =
            parse_tools_page(&RpcReply::Result(json!({"tools": "nope"})), 10).unwrap_err();
        assert!(bad_shape.contains("不是数组"), "{bad_shape}");
        let error_reply = parse_tools_page(
            &RpcReply::Error {
                code: -32601,
                message: "nope".to_string(),
            },
            10,
        )
        .unwrap_err();
        assert!(error_reply.contains("tools/list"), "{error_reply}");
        assert!(error_reply.contains("-32601"), "{error_reply}");
    }

    #[test]
    fn http_url_parsing_handles_defaults_paths_ports_and_errors() {
        let http = parse_http_url("http://example.com/mcp?v=1").unwrap();
        assert_eq!(http.scheme, HttpScheme::Http);
        assert_eq!(http.host, "example.com");
        assert_eq!(http.port, 80);
        assert_eq!(http.host_header, "example.com");
        assert_eq!(http.path, "/mcp?v=1");

        let https = parse_http_url("HTTPS://Example.com:8443").unwrap();
        assert_eq!(https.scheme, HttpScheme::Https);
        assert_eq!(https.port, 8443);
        assert_eq!(https.host_header, "Example.com:8443");
        assert_eq!(https.path, "/");

        let ipv6 = parse_http_url("http://[::1]:9000/rpc#frag").unwrap();
        assert_eq!(ipv6.host, "::1");
        assert_eq!(ipv6.port, 9000);
        assert_eq!(ipv6.host_header, "[::1]:9000");
        assert_eq!(ipv6.path, "/rpc");

        let default_https = parse_http_url("https://host/path#ignored").unwrap();
        assert_eq!(default_https.port, 443);
        assert_eq!(default_https.host_header, "host");
        assert_eq!(default_https.path, "/path");

        assert!(parse_http_url("ftp://example.com")
            .unwrap_err()
            .contains("协议"));
        assert!(parse_http_url("example.com/mcp")
            .unwrap_err()
            .contains("http"));
        assert!(parse_http_url("http://").unwrap_err().contains("主机名"));
        assert!(parse_http_url("http://user:pass@example.com")
            .unwrap_err()
            .contains("用户名"));
        assert!(parse_http_url("http://example.com:0")
            .unwrap_err()
            .contains("端口"));
        assert!(parse_http_url("http://example.com:abc")
            .unwrap_err()
            .contains("端口"));
        assert!(parse_http_url("http://example.com\r\nX: 1")
            .unwrap_err()
            .contains("控制字符"));
        assert!(parse_http_url("http://::1/mcp")
            .unwrap_err()
            .contains("IPv6"));
    }

    #[test]
    fn http_request_building_includes_headers_and_body() {
        let endpoint = parse_http_url("http://127.0.0.1:8080/mcp").unwrap();
        let body = r#"{"jsonrpc":"2.0","id":1}"#;
        let request =
            build_http_post_request(&endpoint, body, Some("session-1"), Some(PROTOCOL_VERSION));
        assert!(request.starts_with("POST /mcp HTTP/1.1\r\n"), "{request}");
        assert!(request.contains("Host: 127.0.0.1:8080\r\n"));
        assert!(request.contains("Content-Type: application/json\r\n"));
        assert!(request.contains("Mcp-Session-Id: session-1\r\n"));
        assert!(request.contains("MCP-Protocol-Version: 2024-11-05\r\n"));
        assert!(request.contains(&format!("Content-Length: {}\r\n", body.len())));
        assert!(request.ends_with(&format!("\r\n\r\n{body}")));

        // 带换行的 session id 不能注入额外请求头。
        let sanitized = build_http_post_request(&endpoint, body, Some("bad\r\nX-Evil: 1"), None);
        assert!(!sanitized.contains("X-Evil"), "{sanitized}");
    }

    #[test]
    fn http_response_parsing_handles_content_length_chunked_and_interim() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: abc\r\nContent-Length: 11\r\n\r\n{\"ok\":true}";
        let response = parse_http_response(raw).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.header("mcp-session-id"), Some("abc"));
        assert_eq!(response.header("Content-Type"), Some("application/json"));
        assert_eq!(response.body, r#"{"ok":true}"#);

        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\n{\"a\":\r\n2\r\n1}\r\n0\r\n\r\n";
        let response = parse_http_response(chunked).unwrap();
        assert_eq!(response.body, r#"{"a":1}"#);

        let interim =
            b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";
        let response = parse_http_response(interim).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, "{}");

        let incomplete = b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n{}";
        assert!(parse_http_response(incomplete)
            .unwrap_err()
            .contains("不完整"));
        assert!(parse_http_response(b"garbage")
            .unwrap_err()
            .contains("响应头"));
    }

    #[test]
    fn curl_style_transfer_decoded_responses_are_not_dechunked_twice() {
        let json_body = r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#;
        let raw = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n{json_body}"
        );
        let response = parse_http_response_transfer_decoded(raw.as_bytes()).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, json_body);
        // 对照：同一段「带头部 + 已解码正文」交给 TCP 路径会被当成 chunked 再解一次。
        assert!(parse_http_response(raw.as_bytes()).unwrap().body.is_empty());
        assert!(response_is_complete_mode(raw.as_bytes(), Some(1), true));
        let partial = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n{}",
            &json_body[..20]
        );
        assert!(!response_is_complete_mode(
            partial.as_bytes(),
            Some(1),
            true
        ));

        let sse_body =
            "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[]}}\n\n";
        let raw = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n{sse_body}"
        );
        let response = parse_http_response_transfer_decoded(raw.as_bytes()).unwrap();
        assert_eq!(response.body, sse_body);
        assert!(matches!(parse_sse_reply(&response.body, 2), Ok(Some(_))));
        assert!(response_is_complete_mode(raw.as_bytes(), Some(2), true));
    }

    #[test]
    fn curl_args_suppress_proxy_connect_headers() {
        let endpoint = parse_http_url("https://example.com/mcp").unwrap();
        let args = curl_args(
            &endpoint,
            Some("sess-1"),
            Some(PROTOCOL_VERSION),
            Duration::from_secs(3),
        );
        assert!(
            args.iter().any(|arg| arg == "--suppress-connect-headers"),
            "{args:?}"
        );
        assert!(args.contains(&"Mcp-Session-Id: sess-1".to_string()));
        assert!(args.contains(&format!("MCP-Protocol-Version: {PROTOCOL_VERSION}")));
        assert_eq!(
            args.last().map(String::as_str),
            Some("https://example.com/mcp")
        );
    }

    #[test]
    fn curl_connect_block_is_skipped_before_the_real_response() {
        let connect = "HTTP/1.1 200 Connection established\r\n\r\n";
        let json_body = r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#;
        let real = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{json_body}",
            json_body.len()
        );
        let raw = format!("{connect}{real}");
        let response = parse_http_response_transfer_decoded(raw.as_bytes()).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, json_body);
        assert!(!response_is_complete_mode(
            connect.as_bytes(),
            Some(1),
            true
        ));
        assert!(response_is_complete_mode(raw.as_bytes(), Some(1), true));
        assert!(parse_http_response_transfer_decoded(connect.as_bytes())
            .unwrap_err()
            .contains("代理 CONNECT"));
    }

    #[test]
    fn raw_chunked_with_trailers_completes_at_the_zero_chunk() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nTrailer: X-Checksum\r\n\r\n5\r\n{\"a\":\r\n2\r\n1}\r\n0\r\nX-Checksum: abc\r\n\r\n";
        let response = parse_http_response(raw).unwrap();
        assert_eq!(response.body, r#"{"a":1}"#);
        assert!(response_is_complete(raw, Some(1)));

        // 还没读到零长度块（哪怕正文已经够解析）就不算完成。
        let partial = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nTrailer: X-Checksum\r\n\r\n5\r\n{\"a\":\r\n2\r\n1}\r\n";
        assert!(!response_is_complete(partial, Some(1)));
    }

    #[test]
    fn curl_decoded_bodies_strip_trailer_lines_before_parsing() {
        let json_body = r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#;
        let raw = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nTrailer: X-Checksum\r\n\r\n{json_body}X-Checksum: abc\r\n\r\n"
        );
        let response = parse_http_response_transfer_decoded(raw.as_bytes()).unwrap();
        assert_eq!(response.body, json_body);
        assert!(response_is_complete_mode(raw.as_bytes(), Some(1), true));

        // trailer 到达前正文不完整：不能被误判为完成。
        let partial = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nTrailer: X-Checksum\r\n\r\n{}X-Checksum: abc\r\n\r\n",
            &json_body[..24]
        );
        assert!(!response_is_complete_mode(
            partial.as_bytes(),
            Some(1),
            true
        ));

        // SSE + trailer：事件内容不能被 trailer 污染。
        let sse_body =
            "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[]}}\n\n";
        let raw = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nTrailer: X-Checksum\r\n\r\n{sse_body}X-Checksum: abc\r\n\r\n"
        );
        let response = parse_http_response_transfer_decoded(raw.as_bytes()).unwrap();
        assert!(matches!(parse_sse_reply(&response.body, 2), Ok(Some(_))));
        assert!(response_is_complete_mode(raw.as_bytes(), Some(2), true));
    }

    #[test]
    fn sse_messages_and_replies_are_parsed() {
        let body =
            "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[]}}\n\n";
        let messages = parse_sse_messages(body);
        assert_eq!(messages.len(), 1);
        assert!(messages[0].contains("\"id\":2"));
        let reply = parse_sse_reply(body, 2).unwrap().unwrap();
        assert_eq!(reply, RpcReply::Result(json!({"tools": []})));

        // 缺少空行分隔时退化为逐行解析。
        let packed = "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"ok\":true}}\n";
        let reply = parse_sse_reply(packed, 2).unwrap().unwrap();
        assert_eq!(reply, RpcReply::Result(json!({"ok": true})));

        assert!(parse_sse_reply("data: not-json\n\n", 2).unwrap().is_none());
    }

    #[test]
    fn sse_event_parser_handles_comments_multiline_data_and_caps() {
        let mut parser = SseEventParser::new();
        let events = parser
            .push(b": keep-alive\n\nevent: endpoint\ndata: /messages?sessionId=1\n\n")
            .unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].name.as_deref(), Some("endpoint"));
        assert!(events[0].is_endpoint());
        assert!(!events[0].is_message());
        assert_eq!(events[0].data, "/messages?sessionId=1");

        let events = parser
            .push(b"event: message\r\ndata: {\"a\":1}\r\ndata: {\"b\":2}\r\n\r\n: ping\n\n")
            .unwrap();
        assert_eq!(events.len(), 1);
        assert!(events[0].is_message());
        assert_eq!(events[0].data, "{\"a\":1}\n{\"b\":2}");

        // 未指定事件类型时按 message 处理；半行缓冲到下一次 push。
        assert!(parser.push(b"data: {\"a\":").unwrap().is_empty());
        let events = parser.push(b"2}\n\n").unwrap();
        assert_eq!(events.len(), 1);
        assert!(events[0].is_message());
        assert_eq!(events[0].data, "{\"a\":2}");

        // 大体积单行 payload（旧版 SSE 常把整条 tools/list 响应放进一个 data 行）
        // 不应被旧上限误杀；上限与 HTTP 响应上限对齐。
        assert_eq!(MAX_SSE_EVENT_BYTES, MAX_RESPONSE_BYTES);
        let mut parser = SseEventParser::new();
        let big_payload = "z".repeat(512 * 1024);
        let raw = format!("event: message\ndata: {big_payload}\n\n");
        let events = parser.push(raw.as_bytes()).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].data.len(), big_payload.len());

        // 超出单行上限报错。
        let mut parser = SseEventParser::new();
        let long_line = format!("data: {}\n", "x".repeat(MAX_SSE_LINE_BYTES));
        assert!(parser
            .push(long_line.as_bytes())
            .unwrap_err()
            .contains("单行"));

        // 多行 data 累计超过事件上限报错。
        let mut parser = SseEventParser::new();
        let line_bytes = MAX_SSE_LINE_BYTES - 32;
        let line = format!("data: {}\n", "y".repeat(line_bytes));
        let mut payload = String::new();
        for _ in 0..(MAX_SSE_EVENT_BYTES / line_bytes + 2) {
            payload.push_str(&line);
        }
        assert!(parser
            .push(payload.as_bytes())
            .unwrap_err()
            .contains("事件数据"));
    }

    #[test]
    fn sse_stream_drop_unblocks_bounded_reader_before_joining() {
        let (sender, rx) = std::sync::mpsc::sync_channel::<Result<Vec<u8>, String>>(1);
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            // 第一条填满队列，第二条阻塞在 send 上，直到接收端被释放。
            let _ = sender.send(Ok(vec![b'a']));
            let blocked = sender.send(Ok(vec![b'b']));
            let _ = done_tx.send(blocked.is_err());
        });
        std::thread::sleep(Duration::from_millis(20));
        let stream = SseStream {
            rx,
            _guard: SseStreamGuard {
                stop: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                reader: Some(reader),
                tcp_shutdown: None,
                child: None,
            },
            stderr_rx: None,
            chunked: None,
            parser: SseEventParser::new(),
            events: std::collections::VecDeque::new(),
            total_bytes: 0,
        };
        drop(stream);
        assert!(matches!(
            done_rx.recv_timeout(Duration::from_secs(1)),
            Ok(true)
        ));
    }

    #[test]
    fn chunked_decoder_handles_split_frames_and_rejects_bad_sizes() {
        let raw = b"5\r\n{\"a\":\r\n2\r\n1}\r\n0\r\nX-Check: ok\r\n\r\n";
        let mut decoder = ChunkedDecoder::new();
        let mut out = Vec::new();
        for piece in raw.chunks(3) {
            out.extend_from_slice(&decoder.push(piece).unwrap());
        }
        assert_eq!(out, b"{\"a\":1}");

        let mut bad = ChunkedDecoder::new();
        assert!(bad.push(b"zz\r\n").unwrap_err().contains("分块大小"));
    }

    #[test]
    fn sse_endpoint_resolution_handles_relative_absolute_and_invalid_values() {
        let base = parse_http_url("http://127.0.0.1:8123/sse").unwrap();
        let relative = resolve_sse_endpoint(&base, "messages?sessionId=abc").unwrap();
        assert_eq!(relative.url, "http://127.0.0.1:8123/messages?sessionId=abc");
        assert_eq!(relative.path, "/messages?sessionId=abc");
        assert_eq!(relative.port, 8123);

        let rooted = resolve_sse_endpoint(&base, "/rpc").unwrap();
        assert_eq!(rooted.path, "/rpc");

        let query = resolve_sse_endpoint(&base, "?token=1").unwrap();
        assert_eq!(query.path, "/sse?token=1");

        let absolute = resolve_sse_endpoint(&base, "http://127.0.0.1:8123/custom").unwrap();
        assert_eq!(absolute.path, "/custom");

        let nested_base = parse_http_url("https://example.com/api/sse").unwrap();
        let nested = resolve_sse_endpoint(&nested_base, "messages").unwrap();
        assert_eq!(nested.url, "https://example.com/api/messages");
        let nested_abs = resolve_sse_endpoint(&nested_base, "https://example.com/m2").unwrap();
        assert_eq!(nested_abs.url, "https://example.com/m2");

        assert!(resolve_sse_endpoint(&base, "  ")
            .unwrap_err()
            .contains("缺少"));
        assert!(resolve_sse_endpoint(&base, "http://evil.example/x")
            .unwrap_err()
            .contains("不同"));
        assert!(resolve_sse_endpoint(&base, "https://127.0.0.1:8123/x")
            .unwrap_err()
            .contains("不同"));
        assert!(resolve_sse_endpoint(&base, "ftp://host/x")
            .unwrap_err()
            .contains("协议"));
        assert!(resolve_sse_endpoint(&base, "/bad\npath")
            .unwrap_err()
            .contains("控制字符"));
        assert!(resolve_sse_endpoint(&base, "/bad path")
            .unwrap_err()
            .contains("空白"));
    }

    #[test]
    fn sse_get_and_curl_requests_target_the_stream() {
        let endpoint = parse_http_url("http://127.0.0.1:8080/sse?x=1").unwrap();
        let request = build_sse_get_request(&endpoint);
        assert!(
            request.starts_with("GET /sse?x=1 HTTP/1.1\r\n"),
            "{request}"
        );
        assert!(request.contains("Host: 127.0.0.1:8080\r\n"), "{request}");
        assert!(
            request.contains("Accept: text/event-stream\r\n"),
            "{request}"
        );
        assert!(request.ends_with("\r\n\r\n"), "{request}");

        let https = parse_http_url("https://example.com/sse").unwrap();
        let args = sse_curl_args(&https, Duration::from_secs(2));
        assert!(args.iter().any(|arg| arg == "-N"), "{args:?}");
        assert!(args.contains(&"Accept: text/event-stream".to_string()));
        assert_eq!(
            args.last().map(String::as_str),
            Some("https://example.com/sse")
        );
    }

    #[test]
    fn status_text_summarizes_connected_and_failed_reports() {
        let connected = ProbeReport {
            status: ProbeStatus::Connected,
            server_name: Some("filesystem".to_string()),
            server_version: Some("1.2.0".to_string()),
            protocol_version: Some(PROTOCOL_VERSION.to_string()),
            tools: vec![ProbeTool {
                name: "read".to_string(),
                description: String::new(),
            }],
            total_tools: 1,
            tools_truncated: false,
            has_more_tools: false,
            tool_text_truncated: false,
            error: None,
            elapsed_ms: 12,
        };
        assert_eq!(
            connected.status_text(),
            "连接成功 · filesystem 1.2.0 · 发现 1 个工具"
        );

        let truncated = ProbeReport {
            total_tools: 500,
            tools_truncated: true,
            ..connected.clone()
        };
        assert!(truncated.status_text().contains("仅展示前 1 个"));

        let clipped = ProbeReport {
            tool_text_truncated: true,
            ..connected.clone()
        };
        let text = clipped.status_text();
        assert!(text.contains("部分名称或描述已截断"), "{text}");
        assert!(!text.contains("仅展示前"), "{text}");

        let more = ProbeReport {
            total_tools: 1,
            tools_truncated: true,
            has_more_tools: true,
            ..connected.clone()
        };
        let text = more.status_text();
        assert!(text.contains("至少 1 个工具"), "{text}");
        assert!(text.contains("还有更多分页"), "{text}");
        assert!(!text.contains("仅展示前"), "{text}");
        assert!(!text.contains("发现 1 个工具"), "{text}");

        let more_and_capped = ProbeReport {
            total_tools: 150,
            tools_truncated: true,
            has_more_tools: true,
            ..connected.clone()
        };
        let text = more_and_capped.status_text();
        assert!(text.contains("已获取 150 个工具"), "{text}");
        assert!(text.contains("仅展示前 1 个"), "{text}");

        let failed = ProbeReport {
            status: ProbeStatus::Failed,
            error: Some("无法启动命令".to_string()),
            ..connected
        };
        assert_eq!(failed.status_text(), "连接失败：无法启动命令");
        assert!(!failed.is_connected());
    }

    #[test]
    fn invalid_server_settings_fail_before_spawning() {
        let server = McpServerSettings {
            id: "mcp-bad".to_string(),
            name: String::new(),
            transport: McpServerTransport::Stdio,
            command: "true".to_string(),
            args: Vec::new(),
            env: BTreeMap::new(),
            url: String::new(),
            enabled: true,
        };
        let report = probe_server(&server, Duration::from_millis(100));
        assert_eq!(report.status, ProbeStatus::Failed);
        assert!(report.status_text().contains("名称不能为空"));
    }

    #[cfg(unix)]
    #[test]
    fn stdio_probe_handshakes_and_lists_tools() {
        let script = r#"
printf '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"%s","version":"0.1.0"}}}\n' "$MCP_TEST_NAME"
printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/message","params":{}}'
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"read_file","description":"读取文件"},{"name":"write_file","description":"写入文件"}]}}'
cat >/dev/null
"#;
        let server = stdio_server("sh", &["-c", script], &[("MCP_TEST_NAME", "demo-server")]);
        let report = probe_server(&server, Duration::from_secs(5));
        assert_eq!(report.status, ProbeStatus::Connected, "{report:?}");
        assert_eq!(report.server_name.as_deref(), Some("demo-server"));
        assert_eq!(report.server_version.as_deref(), Some("0.1.0"));
        assert_eq!(report.protocol_version.as_deref(), Some(PROTOCOL_VERSION));
        assert_eq!(report.total_tools, 2);
        assert!(!report.tools_truncated);
        assert_eq!(report.tools[0].name, "read_file");
        assert_eq!(report.tools[0].description, "读取文件");
        assert_eq!(report.tools[1].name, "write_file");
        assert_eq!(
            report.status_text(),
            "连接成功 · demo-server 0.1.0 · 发现 2 个工具"
        );
    }

    #[cfg(unix)]
    #[test]
    fn stdio_probe_reports_rpc_errors_and_bad_shapes() {
        let error_script = r#"
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05","serverInfo":{"name":"srv","version":"1"}}}'
printf '%s\n' '{"jsonrpc":"2.0","id":2,"error":{"code":-32601,"message":"tools disabled"}}'
cat >/dev/null
"#;
        let report = probe_server(
            &stdio_server("sh", &["-c", error_script], &[]),
            Duration::from_secs(5),
        );
        assert_eq!(report.status, ProbeStatus::Failed);
        let text = report.status_text();
        assert!(text.contains("tools/list"), "{text}");
        assert!(text.contains("tools disabled"), "{text}");

        let garbage_script = r#"
printf '%s\n' 'not-json'
cat >/dev/null
"#;
        let report = probe_server(
            &stdio_server("sh", &["-c", garbage_script], &[]),
            Duration::from_secs(5),
        );
        assert_eq!(report.status, ProbeStatus::Failed);
        assert!(report.status_text().contains("不是合法 JSON"), "{report:?}");
    }

    #[cfg(unix)]
    #[test]
    fn stdio_probe_times_out_and_kills_the_child() {
        let started = Instant::now();
        let report = probe_server(
            &stdio_server("sh", &["-c", "cat >/dev/null"], &[]),
            Duration::from_millis(250),
        );
        assert_eq!(report.status, ProbeStatus::Failed);
        let text = report.status_text();
        assert!(text.contains("超时"), "{text}");
        assert!(text.contains("initialize"), "{text}");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "超时后应尽快返回，实际 {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn stdio_probe_reports_spawn_and_early_exit_failures() {
        let missing = probe_server(
            &stdio_server("melody-definitely-missing-command-xyz", &[], &[]),
            Duration::from_millis(300),
        );
        assert_eq!(missing.status, ProbeStatus::Failed);
        assert!(
            missing.status_text().contains("无法启动命令"),
            "{missing:?}"
        );

        #[cfg(unix)]
        {
            let early_exit = probe_server(
                &stdio_server("sh", &["-c", "echo boom >&2; exit 3"], &[]),
                Duration::from_secs(2),
            );
            assert_eq!(early_exit.status, ProbeStatus::Failed);
            let text = early_exit.status_text();
            assert!(
                text.contains("关闭了输出") || text.contains("超时"),
                "{text}"
            );
        }
    }

    #[test]
    fn http_probe_handshakes_against_a_local_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(8);
            let mut handled = 0usize;
            let mut saw_session_header = false;
            while handled < 3 && Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // macOS 上 listener 的非阻塞标志会被 accept 出的 stream 继承，
                        // 必须先切回阻塞模式，否则 read 立刻返回 WouldBlock 被当成 EOF。
                        if stream.set_nonblocking(false).is_err() {
                            continue;
                        }
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
                        let mut buffer = Vec::new();
                        let mut chunk = [0u8; 4096];
                        let mut header_end = None;
                        let mut content_length = 0usize;
                        loop {
                            match stream.read(&mut chunk) {
                                Ok(0) | Err(_) => break,
                                Ok(count) => {
                                    buffer.extend_from_slice(&chunk[..count]);
                                    if header_end.is_none() {
                                        if let Some((end, sep)) = find_header_end(&buffer) {
                                            header_end = Some((end, sep));
                                            let head = String::from_utf8_lossy(&buffer[..end]);
                                            for line in head.lines() {
                                                if let Some((name, value)) = line.split_once(':') {
                                                    if name
                                                        .trim()
                                                        .eq_ignore_ascii_case("content-length")
                                                    {
                                                        content_length =
                                                            value.trim().parse().unwrap_or(0);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    if let Some((end, sep)) = header_end {
                                        if buffer.len() >= end + sep + content_length {
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                        let Some((end, sep)) = header_end else {
                            continue;
                        };
                        if buffer.len() < end + sep + content_length {
                            continue;
                        }
                        let head = String::from_utf8_lossy(&buffer[..end]).to_string();
                        if head.to_ascii_lowercase().contains("mcp-session-id: sess-1") {
                            saw_session_header = true;
                        }
                        let body = String::from_utf8_lossy(&buffer[end + sep..])
                            .trim()
                            .to_string();
                        let (response_body, extra_headers) = if body.contains("\"initialize\"") {
                            let json = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05","serverInfo":{"name":"http-demo","version":"2.0"}}}"#;
                            (json.to_string(), "Mcp-Session-Id: sess-1\r\n")
                        } else if body.contains("\"tools/list\"") {
                            let json = r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"ping","description":"Ping 工具"}]}}"#;
                            (json.to_string(), "Mcp-Session-Id: sess-1\r\n")
                        } else {
                            (String::new(), "Mcp-Session-Id: sess-1\r\n")
                        };
                        let status = if body.contains("notifications/initialized") {
                            "202 Accepted"
                        } else {
                            "200 OK"
                        };
                        let response = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
                            response_body.len()
                        );
                        let _ = stream.write_all(response.as_bytes());
                        let _ = stream.flush();
                        handled += 1;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            saw_session_header
        });
        let server_settings = McpServerSettings {
            id: "mcp-http".to_string(),
            name: "HTTP".to_string(),
            transport: McpServerTransport::Http,
            command: String::new(),
            args: Vec::new(),
            env: BTreeMap::new(),
            url: format!("http://{addr}/mcp"),
            enabled: true,
        };
        let report = probe_server(&server_settings, Duration::from_secs(5));
        assert_eq!(report.status, ProbeStatus::Connected, "{report:?}");
        assert_eq!(report.server_name.as_deref(), Some("http-demo"));
        assert_eq!(report.server_version.as_deref(), Some("2.0"));
        assert_eq!(report.total_tools, 1);
        assert_eq!(report.tools[0].name, "ping");
        assert_eq!(report.tools[0].description, "Ping 工具");
        assert!(server.join().unwrap(), "后续请求应回带 Mcp-Session-Id");
    }

    fn sse_settings(url: String) -> McpServerSettings {
        McpServerSettings {
            id: "mcp-sse".to_string(),
            name: "SSE Demo".to_string(),
            transport: McpServerTransport::Sse,
            command: String::new(),
            args: Vec::new(),
            env: BTreeMap::new(),
            url,
            enabled: true,
        }
    }

    fn bind_local_listener() -> (TcpListener, std::net::SocketAddr) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        (listener, addr)
    }

    fn accept_sse_connection(
        listener: &TcpListener,
        deadline: Instant,
    ) -> Option<std::net::TcpStream> {
        while Instant::now() < deadline {
            match listener.accept() {
                Ok((stream, _)) => {
                    // macOS 上 listener 的非阻塞标志会被 accept 出的 stream 继承，
                    // 必须先切回阻塞模式，否则 read 立刻返回 WouldBlock 被当成 EOF。
                    if stream.set_nonblocking(false).is_err() {
                        continue;
                    }
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
                    return Some(stream);
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => return None,
            }
        }
        None
    }

    fn read_http_request(stream: &mut std::net::TcpStream) -> Option<(String, String)> {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 4096];
        let mut header_end: Option<(usize, usize)> = None;
        let mut content_length = 0usize;
        loop {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(count) => {
                    buffer.extend_from_slice(&chunk[..count]);
                    if header_end.is_none() {
                        if let Some((end, sep)) = find_header_end(&buffer) {
                            header_end = Some((end, sep));
                            let head = String::from_utf8_lossy(&buffer[..end]);
                            for line in head.lines() {
                                if let Some((name, value)) = line.split_once(':') {
                                    if name.trim().eq_ignore_ascii_case("content-length") {
                                        content_length = value.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some((end, sep)) = header_end {
                        if buffer.len() >= end + sep + content_length {
                            break;
                        }
                    }
                }
            }
        }
        let (end, sep) = header_end?;
        let head = String::from_utf8_lossy(&buffer[..end]).to_string();
        let body = String::from_utf8_lossy(&buffer[end + sep..]).to_string();
        Some((head, body))
    }

    fn write_sse_head(stream: &mut std::net::TcpStream, chunked: bool) -> std::io::Result<()> {
        let transfer = if chunked {
            "Transfer-Encoding: chunked\r\n"
        } else {
            ""
        };
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n{transfer}\r\n"
        );
        stream.write_all(head.as_bytes())?;
        stream.flush()
    }

    fn write_sse(
        stream: &mut std::net::TcpStream,
        chunked: bool,
        raw: &str,
    ) -> std::io::Result<()> {
        if chunked {
            let frame = format!("{:x}\r\n{raw}\r\n", raw.len());
            stream.write_all(frame.as_bytes())?;
        } else {
            stream.write_all(raw.as_bytes())?;
        }
        stream.flush()
    }

    fn wait_for_client_close(stream: &mut std::net::TcpStream) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
        let mut scratch = [0u8; 1];
        let _ = stream.read(&mut scratch);
    }

    #[test]
    fn sse_probe_handshakes_against_a_local_server() {
        let (listener, addr) = bind_local_listener();
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(6);
            let Some(mut stream) = accept_sse_connection(&listener, deadline) else {
                return (String::new(), Vec::new());
            };
            let Some((get_head, _)) = read_http_request(&mut stream) else {
                return (String::new(), Vec::new());
            };
            let _ = write_sse_head(&mut stream, true);
            let _ = write_sse(&mut stream, true, ": keep-alive\n\n");
            let _ = write_sse(
                &mut stream,
                true,
                "event: endpoint\ndata: messages?sessionId=abc\n\n",
            );
            let mut requests = Vec::new();
            for _ in 0..3 {
                let Some(mut post_stream) = accept_sse_connection(&listener, deadline) else {
                    break;
                };
                let Some((head, body)) = read_http_request(&mut post_stream) else {
                    continue;
                };
                requests.push((head, body.clone()));
                let _ = post_stream.write_all(
                    b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
                let _ = post_stream.flush();
                drop(post_stream);
                if body.contains("\"method\":\"initialize\"") {
                    let _ = write_sse(&mut stream, true, ": heartbeat\n\n");
                    let _ = write_sse(
                        &mut stream,
                        true,
                        "event: message\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\n",
                    );
                    let _ = write_sse(
                        &mut stream,
                        true,
                        "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":\"2024-11-05\",\"serverInfo\":{\"name\":\"sse-demo\",\"version\":\"3.0\"}}}\n\n",
                    );
                } else if body.contains("notifications/initialized") {
                    let _ = write_sse(&mut stream, true, ": ping\n\n");
                } else if body.contains("\"method\":\"tools/list\"") {
                    let _ = write_sse(
                        &mut stream,
                        true,
                        "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"read_file\",\"description\":\"读取文件\"},{\"name\":\"ping\"}]}}\n\n",
                    );
                }
            }
            wait_for_client_close(&mut stream);
            (get_head, requests)
        });

        let report = probe_server(
            &sse_settings(format!("http://{addr}/sse")),
            Duration::from_secs(5),
        );
        assert_eq!(report.status, ProbeStatus::Connected, "{report:?}");
        assert_eq!(report.server_name.as_deref(), Some("sse-demo"));
        assert_eq!(report.server_version.as_deref(), Some("3.0"));
        assert_eq!(report.protocol_version.as_deref(), Some(PROTOCOL_VERSION));
        assert_eq!(report.total_tools, 2);
        assert!(!report.tools_truncated);
        assert_eq!(report.tools[0].name, "read_file");
        assert_eq!(report.tools[0].description, "读取文件");
        assert_eq!(report.tools[1].name, "ping");
        assert!(
            report.status_text().contains("连接成功 · sse-demo 3.0"),
            "{report:?}"
        );

        let (get_head, requests) = server.join().unwrap();
        assert!(get_head.starts_with("GET /sse HTTP/1.1"), "{get_head}");
        assert!(
            get_head
                .to_ascii_lowercase()
                .contains("accept: text/event-stream"),
            "{get_head}"
        );
        assert_eq!(requests.len(), 3);
        for (head, _) in &requests {
            assert!(
                head.starts_with("POST /messages?sessionId=abc HTTP/1.1"),
                "{head}"
            );
        }
        assert_eq!(requests[0].1, initialize_request(1).to_string());
        assert_eq!(requests[1].1, initialized_notification().to_string());
        assert!(requests[2].1.contains("\"method\":\"tools/list\""));
    }

    #[test]
    fn sse_probe_times_out_without_endpoint_event_and_cleans_up() {
        let (listener, addr) = bind_local_listener();
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            let Some(mut stream) = accept_sse_connection(&listener, deadline) else {
                return false;
            };
            let _ = read_http_request(&mut stream);
            let _ = write_sse_head(&mut stream, false);
            let _ = write_sse(&mut stream, false, ": keep-alive\n\n");
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut scratch = [0u8; 1];
            matches!(stream.read(&mut scratch), Ok(0) | Err(_))
        });

        let started = Instant::now();
        let report = probe_server(
            &sse_settings(format!("http://{addr}/sse")),
            Duration::from_millis(200),
        );
        assert_eq!(report.status, ProbeStatus::Failed, "{report:?}");
        let text = report.status_text();
        assert!(text.contains("超时"), "{text}");
        assert!(text.contains("endpoint"), "{text}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "超时后应尽快返回，实际 {:?}",
            started.elapsed()
        );
        let joined_at = Instant::now();
        assert!(server.join().unwrap(), "探测端超时后应关闭 SSE 连接");
        assert!(
            joined_at.elapsed() < Duration::from_secs(1),
            "服务端读取未及时结束：{:?}",
            joined_at.elapsed()
        );
    }

    #[test]
    fn sse_probe_reports_eof_before_reply() {
        let (listener, addr) = bind_local_listener();
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            let Some(mut stream) = accept_sse_connection(&listener, deadline) else {
                return false;
            };
            let _ = read_http_request(&mut stream);
            let _ = write_sse_head(&mut stream, false);
            let _ = write_sse(&mut stream, false, "event: endpoint\ndata: /messages\n\n");
            let Some(mut post_stream) = accept_sse_connection(&listener, deadline) else {
                return false;
            };
            let Some((head, _)) = read_http_request(&mut post_stream) else {
                return false;
            };
            let _ = post_stream.write_all(
                b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
            let _ = post_stream.flush();
            drop(post_stream);
            // 不发送 initialize 的 message 事件，直接关闭 SSE 流。
            drop(stream);
            head.starts_with("POST /messages HTTP/1.1")
        });

        let report = probe_server(
            &sse_settings(format!("http://{addr}/sse")),
            Duration::from_secs(3),
        );
        assert_eq!(report.status, ProbeStatus::Failed, "{report:?}");
        let text = report.status_text();
        assert!(text.contains("关闭"), "{text}");
        assert!(text.contains("initialize"), "{text}");
        assert!(server.join().unwrap());
    }

    #[test]
    fn sse_probe_reports_non_2xx_handshake() {
        let (listener, addr) = bind_local_listener();
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            let Some(mut stream) = accept_sse_connection(&listener, deadline) else {
                return;
            };
            let _ = read_http_request(&mut stream);
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
            let _ = stream.flush();
        });
        let report = probe_server(
            &sse_settings(format!("http://{addr}/sse")),
            Duration::from_secs(2),
        );
        assert_eq!(report.status, ProbeStatus::Failed, "{report:?}");
        assert!(report.status_text().contains("HTTP 404"), "{report:?}");
        server.join().unwrap();
    }

    #[test]
    fn sse_probe_rejects_cross_origin_endpoint_event() {
        let (listener, addr) = bind_local_listener();
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            let Some(mut stream) = accept_sse_connection(&listener, deadline) else {
                return;
            };
            let _ = read_http_request(&mut stream);
            let _ = write_sse_head(&mut stream, false);
            let _ = write_sse(
                &mut stream,
                false,
                "event: endpoint\ndata: http://evil.example/messages\n\n",
            );
            wait_for_client_close(&mut stream);
        });
        let report = probe_server(
            &sse_settings(format!("http://{addr}/sse")),
            Duration::from_secs(2),
        );
        assert_eq!(report.status, ProbeStatus::Failed, "{report:?}");
        let text = report.status_text();
        assert!(text.contains("endpoint"), "{text}");
        assert!(text.contains("不同的服务器"), "{text}");
        server.join().unwrap();
    }

    #[test]
    fn sse_probe_reports_rejected_post() {
        let (listener, addr) = bind_local_listener();
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            let Some(mut stream) = accept_sse_connection(&listener, deadline) else {
                return false;
            };
            let _ = read_http_request(&mut stream);
            let _ = write_sse_head(&mut stream, false);
            let _ = write_sse(&mut stream, false, "event: endpoint\ndata: /messages\n\n");
            let Some(mut post_stream) = accept_sse_connection(&listener, deadline) else {
                return false;
            };
            let Some((head, _)) = read_http_request(&mut post_stream) else {
                return false;
            };
            let body = "bad request";
            let response = format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = post_stream.write_all(response.as_bytes());
            let _ = post_stream.flush();
            drop(post_stream);
            wait_for_client_close(&mut stream);
            head.starts_with("POST /messages HTTP/1.1")
        });
        let report = probe_server(
            &sse_settings(format!("http://{addr}/sse")),
            Duration::from_secs(2),
        );
        assert_eq!(report.status, ProbeStatus::Failed, "{report:?}");
        let text = report.status_text();
        assert!(text.contains("initialize 被服务器拒绝"), "{text}");
        assert!(text.contains("HTTP 400"), "{text}");
        assert!(text.contains("bad request"), "{text}");
        assert!(server.join().unwrap());
    }
}
