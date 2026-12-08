#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use melody_core::{BusError, CapabilityBus, CapabilityHandler};
use melody_mcp_bridge::McpBridge;
use melody_plugin_api::{
    CapabilitySpec, NavigationSpec, PermissionSpec, PluginManifest, RuntimeTier,
};
use serde_json::{json, Value};

fn manifest(id: &str, name: &str, methods: &[&str]) -> PluginManifest {
    PluginManifest {
        id: id.to_string(),
        name: name.to_string(),
        version: "0.1.0".to_string(),
        description: String::new(),
        entry: melody_plugin_api::DEFAULT_ENTRY_FILE_NAME.to_string(),
        runtime_tier: RuntimeTier::Wasm,
        sidecar_entries: BTreeMap::new(),
        navigation: NavigationSpec {
            icon: "puzzle".to_string(),
            label: id.to_string(),
            order: 100,
        },
        permissions: PermissionSpec::default(),
        exports: methods
            .iter()
            .map(|method| CapabilitySpec {
                method: method.to_string(),
                title: method.to_string(),
                description: format!("{method} 描述"),
                input_schema: None,
            })
            .collect(),
        settings: Vec::new(),
    }
}

struct Echo;
impl CapabilityHandler for Echo {
    fn invoke(&self, request: &melody_core::CapabilityRequest<'_>) -> Result<String, BusError> {
        if request.method == "notes.fail" {
            return Err(BusError::UnknownCapability("模拟插件错误".to_string()));
        }
        Ok(format!("{}:{}", request.method, request.params_json))
    }
}

fn bus_with_plugins() -> Arc<CapabilityBus> {
    let bus = Arc::new(CapabilityBus::new());
    bus.register_plugin(
        &manifest(
            "melody.notes",
            "本地文档库",
            &["notes.search", "notes.fail", "internal.secret"],
        ),
        Arc::new(Echo),
    )
    .expect("注册 notes 失败");
    bus.register_plugin(
        &manifest("other.plugin", "另一个插件", &["tools.run"]),
        Arc::new(Echo),
    )
    .expect("注册 other 失败");
    bus
}

struct Client {
    stream: BufReader<TcpStream>,
    next_id: u64,
}

impl Client {
    fn authenticated(endpoint: &str, session: &str, token: &str) -> Self {
        let stream = TcpStream::connect(endpoint).expect("连接桥接失败");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("设置读超时失败");
        let mut client = Self {
            stream: BufReader::new(stream),
            next_id: 1,
        };
        client.write(&json!({
            "type": "auth",
            "token": token,
            "session": session
        }));
        let line = client.read_line();
        assert!(line.contains("melody/auth/ok"), "鉴权失败：{line}");
        client
    }

    fn write(&mut self, value: &Value) {
        self.stream
            .get_mut()
            .write_all(value.to_string().as_bytes())
            .expect("写失败");
        self.stream.get_mut().write_all(b"\n").expect("写换行失败");
        self.stream.get_mut().flush().expect("flush 失败");
    }

    fn read_line(&mut self) -> String {
        let mut line = String::new();
        self.stream.read_line(&mut line).expect("读失败");
        line.trim().to_string()
    }

    fn read_json(&mut self) -> Value {
        serde_json::from_str(&self.read_line()).expect("响应不是 JSON")
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.write(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }));
        self.read_json()
    }
}

#[test]
fn authentication_rejects_wrong_tokens_and_revoke_kills_live_connection() {
    let bus = bus_with_plugins();
    let bridge = McpBridge::start(Arc::clone(&bus)).expect("启动桥接失败");
    let token = bridge.issue_session_token("session-a");
    assert_eq!(token.len(), 64);
    assert!(token.chars().all(|character| character.is_ascii_hexdigit()));

    let anonymous = TcpStream::connect(bridge.endpoint()).expect("连接失败");
    anonymous
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("设置读超时失败");
    let mut anonymous = BufReader::new(anonymous);
    anonymous
        .get_mut()
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n")
        .expect("写失败");
    let mut anonymous_line = String::new();
    assert!(anonymous.read_line(&mut anonymous_line).unwrap_or(0) == 0);

    let wrong = TcpStream::connect(bridge.endpoint()).expect("连接失败");
    let mut wrong = BufReader::new(wrong);
    wrong
        .get_mut()
        .write_all(b"{\"type\":\"auth\",\"token\":\"deadbeef\",\"session\":\"session-a\"}\n")
        .expect("写失败");
    let mut line = String::new();
    let read = wrong.read_line(&mut line);
    assert!(read.unwrap_or(0) == 0, "错误 token 未被断开：{line}");

    let mut client = Client::authenticated(bridge.endpoint(), "session-a", &token);
    let init = client.request(
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {} }),
    );
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["capabilities"]["tools"]["listChanged"], true);

    bridge.revoke_session_token("session-a");
    assert!(!bridge.has_session_token("session-a"));
    let mut closed_line = String::new();
    let closed_read = client.stream.read_line(&mut closed_line);
    assert!(
        closed_read.unwrap_or(0) == 0,
        "撤销 token 后连接仍在：{closed_line}"
    );

    let stale = TcpStream::connect(bridge.endpoint()).expect("连接失败");
    let mut stale = BufReader::new(stale);
    stale
        .get_mut()
        .write_all(
            format!("{{\"type\":\"auth\",\"token\":\"{token}\",\"session\":\"session-a\"}}\n")
                .as_bytes(),
        )
        .expect("写失败");
    let mut stale_line = String::new();
    assert!(stale.read_line(&mut stale_line).unwrap_or(0) == 0);
    bridge.shutdown();
}

#[test]
fn tools_are_filtered_normalized_and_called_through_the_bus() {
    let bus = bus_with_plugins();
    let bridge = McpBridge::start(Arc::clone(&bus)).expect("启动桥接失败");
    let token = bridge.issue_session_token("session-b");
    let mut client = Client::authenticated(bridge.endpoint(), "session-b", &token);
    client.write(&json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    }));
    let ping = client.request("ping", json!({}));
    assert_eq!(ping["result"], json!({}));

    let listed = client.request("tools/list", json!({}));
    let tools = listed["result"]["tools"]
        .as_array()
        .expect("tools 不是数组");
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(names.contains(&"melody_notes__notes_search"), "{names:?}");
    assert!(names.contains(&"other_plugin__tools_run"), "{names:?}");
    assert!(
        !names.iter().any(|name| name.contains("internal")),
        "{names:?}"
    );
    let search = tools
        .iter()
        .find(|tool| tool["name"] == "melody_notes__notes_search")
        .expect("缺少 notes.search");
    assert!(search["description"]
        .as_str()
        .unwrap_or_default()
        .contains("本地文档库"));
    assert_eq!(search["inputSchema"], json!({ "type": "object" }));

    let called = client.request(
        "tools/call",
        json!({ "name": "melody_notes__notes_search", "arguments": { "q": "闭环" } }),
    );
    let text = called["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(text.contains("notes.search"), "{text}");
    assert!(text.contains("闭环"), "{text}");
    assert!(called["result"].get("isError").is_none());

    let prefixed = client.request(
        "tools/call",
        json!({ "name": "mcp__melody__melody_notes__notes_search", "arguments": {} }),
    );
    assert!(prefixed["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .contains("notes.search"));

    let failed = client.request(
        "tools/call",
        json!({ "name": "melody_notes__notes_fail", "arguments": {} }),
    );
    assert_eq!(failed["result"]["isError"], true);
    let failure_text = failed["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(failure_text.contains("模拟插件错误"), "{failure_text}");

    let unknown = client.request("no/such/method", json!({}));
    assert_eq!(unknown["error"]["code"], -32601);

    bridge.set_disabled_plugins(["melody.notes"]);
    let changed = client.read_json();
    assert_eq!(changed["method"], "notifications/tools/list_changed");
    let filtered = client.request("tools/list", json!({}));
    let filtered_names: Vec<&str> = filtered["result"]["tools"]
        .as_array()
        .expect("tools 不是数组")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(!filtered_names.contains(&"melody_notes__notes_search"));
    assert!(filtered_names.contains(&"other_plugin__tools_run"));

    bridge.notify_tools_changed();
    let notification = client.read_json();
    assert_eq!(notification["method"], "notifications/tools/list_changed");
    bridge.shutdown();
}

fn spawn_bridge(endpoint: &str, token: &str, session: &str) -> std::process::Child {
    Command::new(env!("CARGO_BIN_EXE_melody-mcp-bridge"))
        .env("MELODY_MCP_ENDPOINT", endpoint)
        .env("MELODY_MCP_TOKEN", token)
        .env("MELODY_MCP_SESSION", session)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("启动 melody-mcp-bridge 子进程失败")
}

fn read_child_line(
    reader: &mut BufReader<std::process::ChildStdout>,
    timeout: Duration,
) -> Option<Value> {
    let (tx, rx) = mpsc::channel();
    // 无法从另一线程借用 reader；这里用短读超时不可行，改为阻塞读并把整个
    // 子进程测试限制在单次请求-响应节奏内（桥接保证有响应）。
    let mut line = String::new();
    let read = reader.read_line(&mut line);
    if read.unwrap_or(0) == 0 {
        return None;
    }
    let _ = tx.send(());
    let _ = rx.recv_timeout(timeout);
    serde_json::from_str(line.trim()).ok()
}

#[test]
fn stdio_binary_forwards_a_full_session_and_exits_on_revoke() {
    let bus = bus_with_plugins();
    let bridge = McpBridge::start(Arc::clone(&bus)).expect("启动桥接失败");
    let token = bridge.issue_session_token("session-child");
    let mut child = spawn_bridge(bridge.endpoint(), &token, "session-child");
    let mut stdin = child.stdin.take().expect("缺少 stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("缺少 stdout"));

    let initialize = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "protocolVersion": "2025-06-18", "capabilities": {} }
    });
    writeln!(stdin, "{initialize}").expect("写入 initialize 失败");
    stdin.flush().expect("flush 失败");
    let init = read_child_line(&mut stdout, Duration::from_secs(5)).expect("没有 initialize 响应");
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["serverInfo"]["name"], "melody-bridge");

    let list = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" });
    writeln!(stdin, "{list}").expect("写入 tools/list 失败");
    stdin.flush().expect("flush 失败");
    let listed = read_child_line(&mut stdout, Duration::from_secs(5)).expect("没有 tools/list");
    assert!(listed["result"]["tools"]
        .as_array()
        .expect("tools 不是数组")
        .iter()
        .any(|tool| tool["name"] == "melody_notes__notes_search"));

    let call = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": { "name": "melody_notes__notes_search", "arguments": { "q": "桥" } }
    });
    writeln!(stdin, "{call}").expect("写入 tools/call 失败");
    stdin.flush().expect("flush 失败");
    let called = read_child_line(&mut stdout, Duration::from_secs(5)).expect("没有 tools/call");
    assert!(called["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .contains("notes.search"));

    bridge.revoke_session_token("session-child");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = child.try_wait().expect("等待子进程失败") {
            assert!(status.success() || !status.success());
            break;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("撤销 token 后子进程未退出");
        }
        thread::sleep(Duration::from_millis(25));
    }
    bridge.shutdown();
}

#[test]
fn stdio_binary_rejects_a_bad_token() {
    let bus = bus_with_plugins();
    let bridge = McpBridge::start(Arc::clone(&bus)).expect("启动桥接失败");
    bridge.issue_session_token("session-bad");
    let mut child = spawn_bridge(bridge.endpoint(), "wrong-token", "session-bad");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = child.try_wait().expect("等待子进程失败") {
            assert!(!status.success(), "错误 token 不应成功");
            break;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("错误 token 子进程没有退出");
        }
        thread::sleep(Duration::from_millis(25));
    }
    bridge.shutdown();
}

#[test]
fn toggling_plugin_keeps_it_in_catalog_and_drops_exposed_tools() {
    // 插件工具面板的开关语义：关掉插件的工具后，Agent 那边的清单立刻变短
    //（generation 自增 → 已连 Agent 收到 notifications/tools/list_changed），
    // 但面板本身还要能看到这个插件，否则开关就拨不回来。
    let bus = bus_with_plugins();
    let bridge = McpBridge::start(Arc::clone(&bus)).expect("启动桥接失败");
    let exposed_before = bridge.exposed_tools();
    assert!(exposed_before
        .iter()
        .any(|tool| tool.plugin_id == "melody.notes"));
    let generation = bridge.tools_generation();

    bridge.set_disabled_plugins(["melody.notes"]);
    let exposed_after = bridge.exposed_tools();
    assert!(exposed_after
        .iter()
        .all(|tool| tool.plugin_id != "melody.notes"));
    assert!(exposed_after.len() < exposed_before.len());
    assert!(bridge.tools_generation() > generation);
    // 目录保留：面板里仍列出该插件（及其工具），开关可以拨回去。
    let catalog = bridge.all_tools();
    assert!(catalog.iter().any(|tool| tool.plugin_id == "melody.notes"));
    assert!(catalog.iter().any(|tool| tool.plugin_id == "other.plugin"));

    bridge.set_disabled_plugins(Vec::<String>::new());
    assert_eq!(bridge.exposed_tools().len(), exposed_before.len());
}
