//! `melody-mcp-bridge`：把宿主能力总线（[`melody_core::CapabilityBus`]）自动暴露为
//! 本机 MCP Server，并提供一个纯 std 的 stdio 透明转发二进制。
//!
//! 安全边界刻意收窄：只监听 `127.0.0.1:0`，每个会话一枚仅内存保存的 64 位十六进制
//! token；所有连接必须先完成 token 鉴权，才允许访问工具目录或调用工具。

use std::collections::{BTreeSet, HashMap};
use std::hash::{BuildHasher, Hash, Hasher};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use melody_core::{CapabilityBus, HOST_CALLER_ID};
use serde_json::{json, Value};

/// 单帧（一行 JSON）上限：1 MiB。
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;
/// 握手超时：10s。
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// 单次工具调用超时：30s。
pub const TOOL_CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// 单个会话的并发连接上限。
pub const MAX_CONNECTIONS_PER_SESSION: usize = 4;
/// 工具返回文本上限：超过 100,000 字符时截断并标注。
pub const TOOL_TEXT_LIMIT: usize = 100_000;
/// 受支持并参与协商的 MCP 协议版本（偏好从新到旧）。
pub const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
/// 工具名里插件与方法之间的分隔符。
const TOOL_SEPARATOR: &str = "__";
/// 客户端惯用的服务名前缀（`mcp__melody__<tool>`）。
pub const CLIENT_TOOL_PREFIX: &str = "mcp__melody__";
/// 工具执行池线程数。
const TOOL_WORKERS: usize = 2;

/// 平台无关的桥接错误。
#[derive(Debug, thiserror::Error)]
pub enum BridgeError {
    /// TCP 绑定 / 连接失败。
    #[error("回环连接失败：{0}")]
    Io(#[from] std::io::Error),
    /// 监听地址解析失败。
    #[error("监听地址无效：{0}")]
    Addr(String),
}

/// 对 UI 暴露的一条已自动接通的插件工具。
#[derive(Clone, Debug, PartialEq)]
pub struct ExposedTool {
    /// 规范化后的 MCP 工具名。
    pub name: String,
    /// 插件 id。
    pub plugin_id: String,
    /// 插件展示名。
    pub plugin_name: String,
    /// 原始方法名。
    pub method: String,
    /// 方法标题。
    pub title: String,
    /// 方法说明。
    pub description: String,
    /// 参数 JSON Schema（缺省为空对象 schema）。
    pub input_schema: Value,
}

/// 工具名反查结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolLookup {
    /// 插件 id。
    pub plugin_id: String,
    /// 插件展示名。
    pub plugin_name: String,
    /// 原始方法名。
    pub method: String,
}

struct SessionToken {
    token: String,
    active: usize,
}

struct ConnectionHandle {
    session: String,
    writer: Arc<Mutex<TcpStream>>,
}

struct Shared {
    bus: Arc<CapabilityBus>,
    tokens: Mutex<HashMap<String, SessionToken>>,
    disabled: Mutex<BTreeSet<String>>,
    tools: Mutex<Vec<ExposedTool>>,
    routes: Mutex<HashMap<String, ToolLookup>>,
    connections: Mutex<HashMap<u64, ConnectionHandle>>,
    next_connection: AtomicU64,
    tools_generation: AtomicU64,
    tool_tx: Mutex<Option<Sender<ToolJob>>>,
    closed: AtomicBool,
}

struct ToolJob {
    bus: Arc<CapabilityBus>,
    lookup: ToolLookup,
    params: Value,
    reply: Sender<Result<String, String>>,
}

/// 宿主侧 MCP Server 的公开句柄。克隆开销是一次 `Arc` 增量。
#[derive(Clone)]
pub struct McpBridge {
    inner: Arc<Shared>,
    addr: SocketAddr,
    endpoint: String,
    accept: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl std::fmt::Debug for McpBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpBridge")
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

impl McpBridge {
    /// 绑定 `127.0.0.1:0`，启动 accept 线程与 2 线程工具执行池。
    pub fn start(bus: Arc<CapabilityBus>) -> Result<Self, BridgeError> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let endpoint = format!("127.0.0.1:{}", addr.port());
        let (tool_tx, tool_rx) = mpsc::channel::<ToolJob>();
        let tool_rx = Arc::new(Mutex::new(tool_rx));
        let shared = Arc::new(Shared {
            bus,
            tokens: Mutex::new(HashMap::new()),
            disabled: Mutex::new(BTreeSet::new()),
            tools: Mutex::new(Vec::new()),
            routes: Mutex::new(HashMap::new()),
            connections: Mutex::new(HashMap::new()),
            next_connection: AtomicU64::new(1),
            tools_generation: AtomicU64::new(0),
            tool_tx: Mutex::new(Some(tool_tx)),
            closed: AtomicBool::new(false),
        });
        for index in 0..TOOL_WORKERS {
            let rx = Arc::clone(&tool_rx);
            thread::Builder::new()
                .name(format!("melody-mcp-tool-{index}"))
                .spawn(move || tool_worker(rx))
                .map_err(BridgeError::Io)?;
        }
        drop(tool_rx);
        let accept = {
            let shared = Arc::clone(&shared);
            thread::Builder::new()
                .name("melody-mcp-accept".to_string())
                .spawn(move || accept_loop(listener, shared))
                .map_err(BridgeError::Io)?
        };
        Ok(Self {
            inner: shared,
            addr,
            endpoint,
            accept: Arc::new(Mutex::new(Some(accept))),
        })
    }

    /// 客户端应连接的回环地址（不含协议）。
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// 监听端口。
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// 为一个会话签发（或复用）64 位十六进制随机 token。
    pub fn issue_session_token(&self, session_id: &str) -> String {
        if let Some(existing) = self
            .inner
            .tokens
            .lock()
            .ok()
            .and_then(|tokens| tokens.get(session_id).map(|entry| entry.token.clone()))
        {
            return existing;
        }
        let token = random_hex_64();
        if let Ok(mut tokens) = self.inner.tokens.lock() {
            tokens.insert(
                session_id.to_string(),
                SessionToken {
                    token: token.clone(),
                    active: 0,
                },
            );
        }
        token
    }

    /// 撤销一个会话的 token，并踢掉该会话已建立的连接。
    pub fn revoke_session_token(&self, session_id: &str) {
        if let Ok(mut tokens) = self.inner.tokens.lock() {
            tokens.remove(session_id);
        }
        self.inner.close_session_connections(session_id);
    }

    /// 当前是否有该会话的有效 token（测试与 UI 使用）。
    pub fn has_session_token(&self, session_id: &str) -> bool {
        self.inner
            .tokens
            .lock()
            .map(|tokens| tokens.contains_key(session_id))
            .unwrap_or(false)
    }

    /// 设置「不暴露给 Agent」的插件 id 集合，并立即广播工具目录变化。
    pub fn set_disabled_plugins<I, S>(&self, plugins: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let next: BTreeSet<String> = plugins.into_iter().map(Into::into).collect();
        if let Ok(mut disabled) = self.inner.disabled.lock() {
            if *disabled == next {
                return;
            }
            *disabled = next;
        }
        self.notify_tools_changed();
    }

    /// 读取当前已暴露给 Agent 的插件工具（已过滤禁用插件与 `internal.`）。
    pub fn exposed_tools(&self) -> Vec<ExposedTool> {
        self.refresh_tools();
        self.inner
            .tools
            .lock()
            .map(|tools| tools.clone())
            .unwrap_or_default()
    }

    /// 全部可桥接的插件工具，**不过滤**被用户关掉的插件。
    ///
    /// 插件工具面板靠它列出「可开关项」：关掉之后工具仍在列表里，开关还能拨回来。
    pub fn all_tools(&self) -> Vec<ExposedTool> {
        self.inner.catalog().0
    }

    /// 工具集合的版本号。只有 `tools_changed` 真正改变了工具集合时才递增，
    /// UI 用它判断能否复用上一帧的 [`Self::exposed_tools`] 结果。
    pub fn tools_generation(&self) -> u64 {
        self.inner.tools_generation.load(Ordering::SeqCst)
    }

    /// 工具名反查：同时接受规范化名与 `mcp__melody__<tool>`。
    pub fn lookup_tool(&self, raw_name: &str) -> Option<ToolLookup> {
        self.refresh_tools();
        let name = raw_name
            .strip_prefix(CLIENT_TOOL_PREFIX)
            .unwrap_or(raw_name);
        self.inner
            .routes
            .lock()
            .ok()
            .and_then(|routes| routes.get(name).cloned())
    }

    /// 广播 `notifications/tools/list_changed`。
    pub fn notify_tools_changed(&self) {
        self.refresh_tools();
        let notification = json!({
            "jsonrpc": "2.0",
            "method": "notifications/tools/list_changed"
        });
        self.inner.broadcast(&notification);
    }

    /// 关闭监听与全部会话连接；可重复调用。
    pub fn shutdown(&self) {
        if self.inner.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Ok(mut slot) = self.inner.tool_tx.lock() {
            slot.take();
        }
        let sessions: Vec<String> = self
            .inner
            .tokens
            .lock()
            .map(|tokens| tokens.keys().cloned().collect())
            .unwrap_or_default();
        for session in sessions {
            self.revoke_session_token(&session);
        }
        // 唤醒阻塞在 `accept` 的监听线程。
        let _ = TcpStream::connect(self.addr);
        if let Ok(mut slot) = self.accept.lock() {
            if let Some(handle) = slot.take() {
                let _ = handle.join();
            }
        }
    }

    fn refresh_tools(&self) {
        self.inner.refresh_tools();
    }
}

fn accept_loop(listener: TcpListener, shared: Arc<Shared>) {
    loop {
        if shared.closed.load(Ordering::SeqCst) {
            return;
        }
        match listener.accept() {
            Ok((stream, _peer)) => {
                if shared.closed.load(Ordering::SeqCst) {
                    let _ = stream.shutdown(Shutdown::Both);
                    return;
                }
                let shared = Arc::clone(&shared);
                let _ = thread::Builder::new()
                    .name("melody-mcp-conn".to_string())
                    .spawn(move || handle_connection(stream, shared));
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(50));
            }
            Err(error) => {
                tracing::warn!(%error, "MCP 桥接 accept 失败");
                thread::sleep(Duration::from_millis(200));
            }
        }
    }
}

fn tool_worker(rx: Arc<Mutex<mpsc::Receiver<ToolJob>>>) {
    loop {
        let job = match rx.lock() {
            Ok(receiver) => receiver.recv(),
            Err(_) => break,
        };
        let Ok(job) = job else { break };
        let started = Instant::now();
        let params_json = job.params.to_string();
        let result = job
            .bus
            .invoke(
                HOST_CALLER_ID,
                &job.lookup.plugin_id,
                &job.lookup.method,
                &params_json,
            )
            .map_err(|error| error.to_string());
        tracing::info!(
            plugin = %job.lookup.plugin_id,
            method = %job.lookup.method,
            ms = started.elapsed().as_millis(),
            bytes = result.as_ref().map(|text| text.len()).unwrap_or(0),
            ok = result.is_ok(),
            "MCP 工具调用"
        );
        let _ = job.reply.send(result);
    }
}

fn handle_connection(stream: TcpStream, shared: Arc<Shared>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT));
    let read_half = match stream.try_clone() {
        Ok(clone) => clone,
        Err(_) => return,
    };
    let mut reader = BufReader::new(read_half);
    let frame = match read_frame(&mut reader) {
        Ok(Some(frame)) => frame,
        _ => return,
    };
    let auth = match serde_json::from_str::<Value>(&frame) {
        Ok(value) => value,
        Err(_) => return,
    };
    let session = auth
        .get("session")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let token = auth
        .get("token")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let is_auth = auth.get("type").and_then(Value::as_str) == Some("auth");
    if !is_auth || session.is_empty() || !shared.authenticate(&session, &token) {
        let _ = stream.shutdown(Shutdown::Both);
        return;
    }
    let writer = Arc::new(Mutex::new(match stream.try_clone() {
        Ok(clone) => clone,
        Err(_) => return,
    }));
    let connection_id = shared.register_connection(&session, Arc::clone(&writer));
    send_json(
        &writer,
        &json!({
            "jsonrpc": "2.0",
            "method": "melody/auth/ok",
            "params": { "session": session }
        }),
    );
    let _ = stream.set_read_timeout(None);
    loop {
        let frame = match read_frame(&mut reader) {
            Ok(Some(frame)) => frame,
            Ok(None) => break,
            Err(error) => {
                tracing::debug!(%error, "MCP 连接读帧结束");
                break;
            }
        };
        if !shared.session_token_matches(&session, &token) {
            break;
        }
        if let Some(reply) = handle_frame(&shared, &frame) {
            send_json(&writer, &reply);
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
    shared.unregister_connection(connection_id, &session);
}

fn handle_frame(shared: &Shared, frame: &str) -> Option<Value> {
    let request: Value = match serde_json::from_str(frame) {
        Ok(value) => value,
        Err(_) => return Some(error_response(Value::Null, -32700, "解析 JSON 失败")),
    };
    let method = request.get("method").and_then(Value::as_str);
    let Some(method) = method else {
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        return Some(error_response(id, -32600, "缺少 method"));
    };
    let is_notification = request.get("id").is_none();
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    match method {
        "initialize" => {
            let requested = request
                .pointer("/params/protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(PROTOCOL_VERSIONS[0]);
            let version = PROTOCOL_VERSIONS
                .iter()
                .find(|candidate| **candidate == requested)
                .copied()
                .unwrap_or(PROTOCOL_VERSIONS[0]);
            Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": true } },
                    "serverInfo": { "name": "melody-bridge", "version": env!("CARGO_PKG_VERSION") }
                }
            }))
        }
        "notifications/initialized" => None,
        "ping" => Some(json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
        "tools/list" => {
            shared.refresh_tools();
            let tools = shared
                .tools
                .lock()
                .map(|tools| tools.clone())
                .unwrap_or_default();
            let list: Vec<Value> = tools
                .iter()
                .map(|tool| {
                    json!({
                        "name": tool.name,
                        "description": format!("{}{}来自插件 {}", tool.description, if tool.description.is_empty() { "" } else { "\n\n" }, tool.plugin_name),
                        "inputSchema": tool.input_schema,
                    })
                })
                .collect();
            Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "tools": list }
            }))
        }
        "tools/call" => {
            let name = request
                .pointer("/params/name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let lookup = lookup_from_shared(shared, name);
            let Some(lookup) = lookup else {
                return Some(error_response(id, -32602, &format!("未知工具：{name}")));
            };
            let arguments = request
                .pointer("/params/arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let result = shared.submit_tool_call(lookup, arguments);
            Some(match result {
                Ok(text) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "content": [{ "type": "text", "text": truncate_tool_text(&text) }] }
                }),
                Err(error) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": error }],
                        "isError": true
                    }
                }),
            })
        }
        other if other.starts_with("notifications/") => None,
        _ => {
            if is_notification {
                None
            } else {
                Some(error_response(id, -32601, "未知方法"))
            }
        }
    }
}

impl Shared {
    fn refresh_tools(&self) {
        let disabled = self
            .disabled
            .lock()
            .map(|disabled| disabled.clone())
            .unwrap_or_default();
        let (catalog, catalog_routes) = self.catalog();
        let tools: Vec<ExposedTool> = catalog
            .into_iter()
            .filter(|tool| !disabled.contains(&tool.plugin_id))
            .collect();
        let routes: HashMap<String, ToolLookup> = catalog_routes
            .into_iter()
            .filter(|(_, lookup)| !disabled.contains(&lookup.plugin_id))
            .collect();
        self.publish_tools(tools, routes);
    }

    /// 按能力总线拼出完整工具目录（不做禁用过滤）。
    ///
    /// 工具名的重名后缀只取决于总目录，与禁用集合无关：勾掉一个插件不会让
    /// 其他插件的工具名跟着改名。
    fn catalog(&self) -> (Vec<ExposedTool>, HashMap<String, ToolLookup>) {
        let capabilities = self.bus.list_capabilities();
        let mut tools: Vec<ExposedTool> = Vec::new();
        let mut routes: HashMap<String, ToolLookup> = HashMap::new();
        let mut used: BTreeSet<String> = BTreeSet::new();
        for capability in capabilities {
            if capability.method.starts_with("internal.") {
                continue;
            }
            let base = normalize_tool_name(&capability.plugin_id, &capability.method);
            let mut name = base.clone();
            let mut suffix = 2;
            while used.contains(&name) {
                name = append_collision_suffix(&base, suffix);
                suffix += 1;
            }
            used.insert(name.clone());
            let lookup = ToolLookup {
                plugin_id: capability.plugin_id.clone(),
                plugin_name: capability.plugin_name.clone(),
                method: capability.method.clone(),
            };
            routes.insert(name.clone(), lookup.clone());
            routes.insert(format!("{CLIENT_TOOL_PREFIX}{name}"), lookup);
            tools.push(ExposedTool {
                name,
                plugin_id: capability.plugin_id,
                plugin_name: capability.plugin_name,
                method: capability.method,
                title: capability.title,
                description: capability.description,
                input_schema: capability
                    .input_schema
                    .unwrap_or_else(|| json!({ "type": "object" })),
            });
        }
        tools.sort_by(|left, right| left.name.cmp(&right.name));
        (tools, routes)
    }

    fn publish_tools(&self, tools: Vec<ExposedTool>, routes: HashMap<String, ToolLookup>) {
        let mut changed = true;
        if let Ok(mut slot) = self.tools.lock() {
            changed = *slot != tools;
            *slot = tools;
        }
        if let Ok(mut slot) = self.routes.lock() {
            *slot = routes;
        }
        if changed {
            self.tools_generation.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn close_session_connections(&self, session_id: &str) {
        let writers: Vec<Arc<Mutex<TcpStream>>> = self
            .connections
            .lock()
            .map(|connections| {
                connections
                    .values()
                    .filter(|handle| handle.session == session_id)
                    .map(|handle| Arc::clone(&handle.writer))
                    .collect()
            })
            .unwrap_or_default();
        for writer in writers {
            if let Ok(stream) = writer.lock() {
                let _ = stream.shutdown(Shutdown::Both);
            }
        }
    }

    fn broadcast(&self, value: &Value) {
        let mut line = value.to_string();
        line.push('\n');
        let writers: Vec<Arc<Mutex<TcpStream>>> = self
            .connections
            .lock()
            .map(|connections| {
                connections
                    .values()
                    .map(|handle| Arc::clone(&handle.writer))
                    .collect()
            })
            .unwrap_or_default();
        for writer in writers {
            if let Ok(mut stream) = writer.lock() {
                let _ = stream.write_all(line.as_bytes());
                let _ = stream.flush();
            }
        }
    }

    fn authenticate(&self, session: &str, token: &str) -> bool {
        self.tokens
            .lock()
            .map(|mut tokens| match tokens.get_mut(session) {
                Some(entry)
                    if entry.active < MAX_CONNECTIONS_PER_SESSION
                        && constant_time_eq(entry.token.as_bytes(), token.as_bytes()) =>
                {
                    entry.active += 1;
                    true
                }
                _ => false,
            })
            .unwrap_or(false)
    }

    fn register_connection(&self, session: &str, writer: Arc<Mutex<TcpStream>>) -> u64 {
        let id = self.next_connection.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut connections) = self.connections.lock() {
            connections.insert(
                id,
                ConnectionHandle {
                    session: session.to_string(),
                    writer,
                },
            );
        }
        id
    }

    fn unregister_connection(&self, id: u64, session: &str) {
        if let Ok(mut tokens) = self.tokens.lock() {
            if let Some(entry) = tokens.get_mut(session) {
                entry.active = entry.active.saturating_sub(1);
            }
        }
        if let Ok(mut connections) = self.connections.lock() {
            connections.remove(&id);
        }
    }

    fn session_token_matches(&self, session: &str, token: &str) -> bool {
        self.tokens
            .lock()
            .map(|tokens| {
                tokens
                    .get(session)
                    .map(|entry| constant_time_eq(entry.token.as_bytes(), token.as_bytes()))
                    .unwrap_or(false)
            })
            .unwrap_or(false)
    }

    fn submit_tool_call(&self, lookup: ToolLookup, params: Value) -> Result<String, String> {
        let (tx, rx) = mpsc::channel();
        let sender = self
            .tool_tx
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .ok_or_else(|| "桥接已关闭".to_string())?;
        sender
            .send(ToolJob {
                bus: Arc::clone(&self.bus),
                lookup,
                params,
                reply: tx,
            })
            .map_err(|_| "工具执行池不可用".to_string())?;
        match rx.recv_timeout(TOOL_CALL_TIMEOUT) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                Err(format!("工具调用超时（{}s）", TOOL_CALL_TIMEOUT.as_secs()))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err("工具执行池已关闭".to_string()),
        }
    }
}

fn lookup_from_shared(shared: &Shared, raw_name: &str) -> Option<ToolLookup> {
    let name = raw_name
        .strip_prefix(CLIENT_TOOL_PREFIX)
        .unwrap_or(raw_name);
    shared
        .routes
        .lock()
        .ok()
        .and_then(|routes| routes.get(name).cloned())
}

fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
}

fn send_json(writer: &Arc<Mutex<TcpStream>>, value: &Value) {
    if let Ok(mut stream) = writer.lock() {
        let _ = stream.write_all(value.to_string().as_bytes());
        let _ = stream.write_all(b"\n");
        let _ = stream.flush();
    }
}

fn read_frame(reader: &mut BufReader<TcpStream>) -> std::io::Result<Option<String>> {
    let mut line: Vec<u8> = Vec::new();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if line.is_empty() {
                return Ok(None);
            }
            break;
        }
        if let Some(position) = available.iter().position(|byte| *byte == b'\n') {
            if line.len() + position + 1 > MAX_FRAME_BYTES {
                return Err(std::io::Error::new(
                    ErrorKind::InvalidData,
                    "MCP 帧超过 1 MiB",
                ));
            }
            line.extend_from_slice(&available[..=position]);
            reader.consume(position + 1);
            break;
        }
        if line.len() + available.len() > MAX_FRAME_BYTES {
            return Err(std::io::Error::new(
                ErrorKind::InvalidData,
                "MCP 帧超过 1 MiB",
            ));
        }
        let consumed = available.len();
        line.extend_from_slice(available);
        reader.consume(consumed);
    }
    while line
        .last()
        .is_some_and(|byte| *byte == b'\n' || *byte == b'\r')
    {
        line.pop();
    }
    String::from_utf8(line)
        .map(Some)
        .map_err(|_| std::io::Error::new(ErrorKind::InvalidData, "MCP 帧不是 UTF-8"))
}

fn random_hex_64() -> String {
    // 零依赖随机源：`RandomState` 的键来自操作系统随机数；再混入时间、pid 与计数器。
    let state = std::collections::hash_map::RandomState::new();
    let mut output = String::with_capacity(64);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    for index in 0..4u64 {
        let mut hasher = state.build_hasher();
        index.hash(&mut hasher);
        nanos.hash(&mut hasher);
        std::process::id().hash(&mut hasher);
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        COUNTER.fetch_add(1, Ordering::Relaxed).hash(&mut hasher);
        output.push_str(&format!("{:016x}", hasher.finish()));
    }
    output
}

fn normalize_tool_name(plugin_id: &str, method: &str) -> String {
    let combined = format!("{plugin_id}{TOOL_SEPARATOR}{method}");
    sanitize_tool_name(&combined).chars().take(64).collect()
}

fn append_collision_suffix(base: &str, suffix: usize) -> String {
    let tail = format!("_{suffix}");
    let mut head: String = base
        .chars()
        .take(64usize.saturating_sub(tail.len()))
        .collect();
    head.push_str(&tail);
    head
}

fn sanitize_tool_name(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for character in value.replace("::", "__").chars() {
        match character {
            '.' => output.push('_'),
            'A'..='Z' | 'a'..='z' | '0'..='9' | '_' | '-' => output.push(character),
            _ => output.push('_'),
        }
    }
    output
}

fn truncate_tool_text(text: &str) -> String {
    if text.chars().count() <= TOOL_TEXT_LIMIT {
        return text.to_string();
    }
    let mut end = text.len().min(TOOL_TEXT_LIMIT);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n…（输出已截断，共 {} 字符）",
        &text[..end],
        text.chars().count()
    )
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    let mut difference = left.len() ^ right.len();
    let length = left.len().max(right.len());
    for index in 0..length {
        let left_byte = left.get(index).copied().unwrap_or(0);
        let right_byte = right.get(index).copied().unwrap_or(0);
        difference |= usize::from(left_byte ^ right_byte);
    }
    difference == 0
}
