//! 引擎端到端测试：假 ACP 子进程跑完整链路。
//!
//! 覆盖：懒启动 → 流式正文/思考 → 工具卡（含 diff）→ 内联审批放行 → 落库 →
//! 重启后从数据库恢复 → 停止回合 → 退出零孤儿进程。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    io::{BufRead, BufReader, Write},
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use agents_db::{Db, MessageRepo, SessionRepo, WorkspaceRepo};
use agents_db::{Session, Workspace};
use melody_core::CapabilityBus;
use melody_engine::types::{ForkMethod, ForkResult, SteerResult};
use melody_engine::{
    AgentPreset, EngineCmd, EngineConfig, EngineEvent, EngineHandle, EngineRuntime, OptionChange,
    SessionKey, SessionStatus, ToolCallView,
};

const DEADLINE: Duration = Duration::from_secs(20);

struct Fixture {
    _dir: tempfile::TempDir,
    db_path: PathBuf,
    config_dir: PathBuf,
    session_id: String,
    workspace: PathBuf,
    pid_file: PathBuf,
    mcp_dump: PathBuf,
    option_dump: PathBuf,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("agents.db");
    let config_dir = dir.path().join("config");
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let db = Db::open(&db_path).unwrap();
    db.migrate().unwrap();
    let workspace_row = Workspace::new("melody", workspace.to_string_lossy());
    WorkspaceRepo::new(db.clone())
        .insert(&workspace_row)
        .unwrap();
    let session = Session::new(workspace_row.id.clone(), "fake", "M1b 测试会话");
    SessionRepo::new(db.clone()).insert(&session).unwrap();
    Fixture {
        pid_file: dir.path().join("fake-agent.pid"),
        mcp_dump: dir.path().join("session-params.json"),
        option_dump: dir.path().join("option-params.jsonl"),
        _dir: dir,
        db_path,
        config_dir,
        session_id: session.id,
        workspace,
    }
}

fn preset(fixture: &Fixture) -> AgentPreset {
    AgentPreset {
        id: "fake".to_string(),
        name: "Fake Agent".to_string(),
        description: "测试用假 ACP Agent".to_string(),
        command: env!("CARGO_BIN_EXE_fake_agent").to_string(),
        args: vec![
            "--pid-file".to_string(),
            fixture.pid_file.to_string_lossy().to_string(),
        ],
        env: [
            (
                "FAKE_AGENT_MCP_DUMP".to_string(),
                fixture.mcp_dump.to_string_lossy().to_string(),
            ),
            (
                "FAKE_AGENT_OPTION_DUMP".to_string(),
                fixture.option_dump.to_string_lossy().to_string(),
            ),
        ]
        .into_iter()
        .collect(),
        distribution: agents_acp::Distribution::binary(env!("CARGO_BIN_EXE_fake_agent")),
        website: String::new(),
        docs_url: String::new(),
    }
}

fn start(fixture: &Fixture) -> EngineHandle {
    start_with(fixture, preset(fixture))
}

fn start_with(fixture: &Fixture, preset: AgentPreset) -> EngineHandle {
    EngineRuntime::start(
        EngineConfig::new(fixture.db_path.clone(), fixture.config_dir.clone())
            .with_agents(vec![preset]),
    )
    .into_handle()
}

fn preset_with_env(fixture: &Fixture, extra: &[(&str, &str)]) -> AgentPreset {
    let mut preset = preset(fixture);
    for (key, value) in extra {
        preset.env.insert((*key).to_string(), (*value).to_string());
    }
    preset
}

fn key(fixture: &Fixture) -> SessionKey {
    SessionKey {
        session_id: fixture.session_id.clone(),
        workspace: fixture.workspace.clone(),
        agent_id: "fake".to_string(),
        acp_session_id: None,
        model: None,
        mode: None,
        effort: None,
    }
}

/// 一直拉事件直到 `done` 返回 true（或超时 panic），返回全部事件。
fn drive(
    engine: &mut EngineHandle,
    deadline: Duration,
    mut on_event: impl FnMut(&EngineEvent, &EngineHandle),
    mut done: impl FnMut(&[EngineEvent]) -> bool,
) -> Vec<EngineEvent> {
    let mut events = Vec::new();
    let limit = Instant::now() + deadline;
    while Instant::now() < limit {
        while let Some(event) = engine.poll() {
            on_event(&event, engine);
            events.push(event);
        }
        if done(&events) {
            return events;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("等待引擎事件超时；已收到 {events:#?}");
}

fn saw_turn_finished(events: &[EngineEvent]) -> bool {
    events
        .iter()
        .any(|event| matches!(event, EngineEvent::TurnFinished { .. }))
}

/// 发一条消息并跑完整个回合（自动放行审批）。
fn run_turn(engine: &mut EngineHandle, fixture: &Fixture, text: &str) -> Vec<EngineEvent> {
    engine.send(EngineCmd::SendPrompt {
        session: key(fixture),
        text: text.to_string(),
    });
    drive(
        engine,
        DEADLINE,
        |event, engine| {
            if let EngineEvent::Permission { permission, .. } = event {
                engine.send(EngineCmd::RespondPermission {
                    session_id: fixture.session_id.clone(),
                    request_id: permission.request_id.clone(),
                    option_id: "allow-once".to_string(),
                });
            }
        },
        saw_turn_finished,
    )
}

fn wait_for_file_contains(path: &Path, needle: &str) -> String {
    let limit = Instant::now() + DEADLINE;
    loop {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        if text.contains(needle) || Instant::now() >= limit {
            return text;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn stop_reason(events: &[EngineEvent]) -> String {
    events
        .iter()
        .find_map(|event| match event {
            EngineEvent::TurnFinished { stop_reason, .. } => Some(stop_reason.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

fn assistant_tools(db_path: &Path, session_id: &str) -> Vec<ToolCallView> {
    let db = Db::open(db_path).unwrap();
    let messages = MessageRepo::new(db).list_recent(session_id, 50).unwrap();
    let assistant = messages
        .iter()
        .find(|message| message.role == agents_db::MessageRole::Assistant)
        .unwrap();
    assistant
        .tool_calls_json
        .as_deref()
        .map(|json| serde_json::from_str::<Vec<ToolCallView>>(json).unwrap())
        .unwrap_or_default()
}

fn process_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        std::process::Command::new("kill")
            .arg("-0")
            .arg(pid.to_string())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }
    #[cfg(windows)]
    {
        std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .map(|output| String::from_utf8_lossy(&output.stdout).contains(&pid.to_string()))
            .unwrap_or(false)
    }
}

fn wait_for_pid(path: &Path) -> u32 {
    let limit = Instant::now() + DEADLINE;
    while Instant::now() < limit {
        if let Ok(text) = std::fs::read_to_string(path) {
            if let Ok(pid) = text.trim().parse::<u32>() {
                return pid;
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("假 Agent 没有写出 pid 文件");
}

fn wait_dead(pid: u32) -> bool {
    let limit = Instant::now() + Duration::from_secs(10);
    while Instant::now() < limit {
        if !process_alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

#[test]
fn streams_tools_permission_persists_and_recovers() {
    let fixture = fixture();
    let mut engine = start(&fixture);
    engine.send(EngineCmd::SendPrompt {
        session: key(&fixture),
        text: "帮我改一下入口".to_string(),
    });
    let events = drive(
        &mut engine,
        DEADLINE,
        |event, engine| {
            if let EngineEvent::Permission { permission, .. } = event {
                let allow = permission
                    .options
                    .iter()
                    .find(|option| option.option_id == "allow-once")
                    .unwrap();
                assert_eq!(allow.scope, "本次");
                assert!(allow.allow);
                engine.send(EngineCmd::RespondPermission {
                    session_id: fixture.session_id.clone(),
                    request_id: permission.request_id.clone(),
                    option_id: allow.option_id.clone(),
                });
            }
        },
        saw_turn_finished,
    );

    // 流式正文与思考都在。
    assert!(events.iter().any(|event| matches!(
        event,
        EngineEvent::Delta { thought: true, text, .. } if text.contains("先读")
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        EngineEvent::Delta { thought: false, text, .. } if text.contains("你好")
    )));
    // Agent 自报的模型 / 模式原样透传（Composer 的选择器就靠它）。
    let (models, modes) = events
        .iter()
        .find_map(|event| match event {
            EngineEvent::Options { models, modes, .. } => Some((models.clone(), modes.clone())),
            _ => None,
        })
        .expect("握手后应给出可选模型与模式");
    assert_eq!(models[0].id, "fake-model");
    assert_eq!(models[0].name, "Fake 模型");
    assert_eq!(modes[0].id, "default");
    // 审批卡片：标题、路径、diff、队列位置、作用域标签。
    let permission = events
        .iter()
        .find_map(|event| match event {
            EngineEvent::Permission { permission, .. } => Some(permission),
            _ => None,
        })
        .unwrap();
    assert_eq!(permission.title, "写入 src/main.rs");
    assert_eq!(permission.paths, vec!["src/main.rs".to_string()]);
    assert_eq!(permission.diffs.len(), 1);
    assert!(permission.diffs[0].new.contains("println"));
    assert_eq!(permission.queue, 1);
    assert_eq!(permission.options.len(), 3);
    // 工具卡进入终态并带上输出。
    let completed = events
        .iter()
        .filter_map(|event| match event {
            EngineEvent::Tool { tool, .. } => Some(tool),
            _ => None,
        })
        .find(|tool| tool.status == "completed")
        .unwrap();
    assert_eq!(completed.kind, "edit");
    assert!(completed
        .output
        .as_deref()
        .unwrap_or_default()
        .contains("42"));
    // 终态用量来自 prompt 响应。
    let usage = events
        .iter()
        .find_map(|event| match event {
            EngineEvent::TurnFinished { usage, .. } => Some(usage),
            _ => None,
        })
        .unwrap();
    assert_eq!(usage.input_tokens, 12);
    assert_eq!(usage.output_tokens, 34);
    assert_eq!(stop_reason(&events), "end_turn");

    // 落库：用户消息 + 助手消息（思考 / 工具 / 用量）。
    let db = Db::open(&fixture.db_path).unwrap();
    let messages = {
        let limit = Instant::now() + DEADLINE;
        loop {
            let messages = MessageRepo::new(db.clone())
                .list_recent(&fixture.session_id, 50)
                .unwrap();
            if messages.len() >= 2 || Instant::now() >= limit {
                break messages;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].role, agents_db::MessageRole::User);
    assert_eq!(messages[0].content_md, "帮我改一下入口");
    let assistant = &messages[1];
    assert_eq!(assistant.role, agents_db::MessageRole::Assistant);
    assert!(assistant.content_md.contains("已写入"));
    assert!(assistant
        .thinking_md
        .as_deref()
        .unwrap_or_default()
        .contains("先读"));
    assert_eq!(assistant.output_tokens, 34);
    let tools = assistant_tools(&fixture.db_path, &fixture.session_id);
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].status, "completed");
    // ACP 会话 id 已回写，重启可续接。
    let stored = SessionRepo::new(db.clone())
        .get(&fixture.session_id)
        .unwrap()
        .unwrap();
    assert_eq!(stored.acp_session_id.as_deref(), Some("fake-session"));

    let pid = wait_for_pid(&fixture.pid_file);
    engine.shutdown_all();
    drop(engine);
    assert!(wait_dead(pid), "退出后假 Agent 仍存活：{pid}");

    // 重启：只读历史，不拉子进程。
    let mut revived = start(&fixture);
    revived.send(EngineCmd::LoadHistory {
        session_id: fixture.session_id.clone(),
    });
    let history = drive(
        &mut revived,
        DEADLINE,
        |_, _| {},
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::History { .. }))
        },
    );
    let messages = history
        .iter()
        .find_map(|event| match event {
            EngineEvent::History { messages, .. } => Some(messages),
            _ => None,
        })
        .unwrap();
    assert_eq!(messages.len(), 2);
    assert!(messages[0].is_user());
    assert_eq!(messages[1].tools.len(), 1);
    assert_eq!(messages[1].output_tokens, 34);
    revived.shutdown_all();
}

#[test]
fn cancel_turn_and_shutdown_leave_no_orphan() {
    let fixture = fixture();
    // 让假 Agent 进入「挂起等取消」脚本。
    let mut preset = preset(&fixture);
    preset
        .env
        .insert("FAKE_AGENT_SCRIPT".to_string(), "hold".to_string());
    let mut engine = EngineRuntime::start(
        EngineConfig::new(fixture.db_path.clone(), fixture.config_dir.clone())
            .with_agents(vec![preset]),
    )
    .into_handle();

    engine.send(EngineCmd::SendPrompt {
        session: key(&fixture),
        text: "开始".to_string(),
    });
    let events = drive(
        &mut engine,
        DEADLINE,
        |_, _| {},
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::Delta { .. }))
        },
    );
    assert!(events.iter().any(|event| matches!(
        event,
        EngineEvent::Status {
            status: SessionStatus::Running,
            ..
        }
    )));
    let pid = wait_for_pid(&fixture.pid_file);

    engine.send(EngineCmd::CancelTurn {
        session_id: fixture.session_id.clone(),
    });
    let events = drive(&mut engine, DEADLINE, |_, _| {}, saw_turn_finished);
    assert_eq!(stop_reason(&events), "cancelled");
    assert!(events.iter().any(|event| matches!(
        event,
        EngineEvent::Status {
            status: SessionStatus::Idle,
            ..
        }
    )));

    // 再发一轮后立刻退出：即使回合正在跑，也必须零孤儿。
    engine.send(EngineCmd::SendPrompt {
        session: key(&fixture),
        text: "再来一次".to_string(),
    });
    drive(
        &mut engine,
        DEADLINE,
        |_, _| {},
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::Delta { .. }))
        },
    );
    engine.shutdown_all();
    drop(engine);
    assert!(wait_dead(pid), "退出后假 Agent 仍存活：{pid}");
    // 历史里两轮都有记录（第二轮是取消前的部分内容）。
    let db = Db::open(&fixture.db_path).unwrap();
    let limit = Instant::now() + DEADLINE;
    let mut count = 0;
    while Instant::now() < limit {
        count = MessageRepo::new(db.clone())
            .count(&fixture.session_id)
            .unwrap();
        if count >= 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(count >= 2, "取消的回合没有落库：{count}");
}

#[test]
fn close_session_reaps_agent_process() {
    let fixture = fixture();
    let mut engine = start(&fixture);
    engine.send(EngineCmd::SendPrompt {
        session: key(&fixture),
        text: "开始".to_string(),
    });
    // 审批卡在排队 = 子进程常驻。
    drive(
        &mut engine,
        DEADLINE,
        |_, _| {},
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::Permission { .. }))
        },
    );
    let pid = wait_for_pid(&fixture.pid_file);

    engine.send(EngineCmd::CloseSession {
        session_id: fixture.session_id.clone(),
    });
    assert!(wait_dead(pid), "关闭会话后 Agent 仍在跑：{pid}");

    // 引擎线程本身还活着：仍能响应命令。
    engine.send(EngineCmd::ListAgents);
    drive(
        &mut engine,
        DEADLINE,
        |_, _| {},
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::Agents { .. }))
        },
    );
    engine.shutdown_all();
}

#[test]
fn restarts_resume_acp_session() {
    let fixture = fixture();
    let mut preset = preset(&fixture);
    // 第一个回合推完正文就退出，模拟 Agent 崩溃。
    preset
        .env
        .insert("FAKE_AGENT_EXIT_AFTER".to_string(), "1".to_string());
    let mut engine = EngineRuntime::start(
        EngineConfig::new(fixture.db_path.clone(), fixture.config_dir.clone())
            .with_agents(vec![preset]),
    )
    .into_handle();

    engine.send(EngineCmd::SendPrompt {
        session: key(&fixture),
        text: "第一轮".to_string(),
    });
    let first = drive(
        &mut engine,
        DEADLINE,
        |_, _| {},
        |events| {
            events.iter().any(|event| {
                matches!(
                    event,
                    EngineEvent::Status {
                        status: SessionStatus::Error,
                        ..
                    }
                )
            })
        },
    );
    let acp_session_id = first
        .iter()
        .find_map(|event| match event {
            EngineEvent::Ready { acp_session_id, .. } => Some(acp_session_id.clone()),
            _ => None,
        })
        .expect("首轮握手应给出 ACP 会话 id");
    let pid = wait_for_pid(&fixture.pid_file);
    assert!(wait_dead(pid), "崩溃的假 Agent 没有被回收：{pid}");

    // 第二轮用的还是 UI 侧那份没有 acp_session_id 的 key：引擎必须自己记住。
    engine.send(EngineCmd::SendPrompt {
        session: key(&fixture),
        text: "第二轮".to_string(),
    });
    let second = drive(
        &mut engine,
        DEADLINE,
        |_, _| {},
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::Ready { .. }))
        },
    );
    let (resumed, session_id) = second
        .iter()
        .find_map(|event| match event {
            EngineEvent::Ready {
                resumed,
                acp_session_id,
                ..
            } => Some((*resumed, acp_session_id.clone())),
            _ => None,
        })
        .expect("第二轮握手应发出 Ready");
    assert_eq!(session_id, acp_session_id);
    assert!(resumed, "重启后应走 session/load 续接，而不是新建会话");
    engine.shutdown_all();
}

/// 真实回环 TCP 上做一次 auth 首帧握手；返回是否收到 `melody/auth/ok`。
fn auth_probe(endpoint: &str, session: &str, token: &str) -> bool {
    let Ok(addr) = endpoint.parse::<SocketAddr>() else {
        return false;
    };
    let Ok(stream) = TcpStream::connect(addr) else {
        return false;
    };
    stream
        .set_read_timeout(Some(Duration::from_millis(800)))
        .unwrap();
    let Ok(mut writer) = stream.try_clone() else {
        return false;
    };
    let auth = serde_json::json!({"type":"auth","session":session,"token":token});
    if writeln!(writer, "{auth}").is_err() {
        return false;
    }
    let mut line = String::new();
    if BufReader::new(stream).read_line(&mut line).is_err() {
        return false;
    }
    line.contains("melody/auth/ok")
}

#[test]
fn injects_mcp_server_and_revokes_token_on_close() {
    let fixture = fixture();
    let bridge =
        Arc::new(melody_mcp_bridge::McpBridge::start(Arc::new(CapabilityBus::new())).unwrap());
    let mut engine = EngineRuntime::start(
        EngineConfig::new(fixture.db_path.clone(), fixture.config_dir.clone())
            .with_agents(vec![preset(&fixture)])
            .with_mcp_bridge(Arc::clone(&bridge))
            .with_mcp_bridge_command(std::env::current_exe().unwrap()),
    )
    .into_handle();
    engine.send(EngineCmd::SendPrompt {
        session: key(&fixture),
        text: "读一下入口".to_string(),
    });
    drive(
        &mut engine,
        DEADLINE,
        |event, engine| {
            if let EngineEvent::Permission { permission, .. } = event {
                engine.send(EngineCmd::RespondPermission {
                    session_id: fixture.session_id.clone(),
                    request_id: permission.request_id.clone(),
                    option_id: "allow-once".to_string(),
                });
            }
        },
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::Options { .. }))
        },
    );
    let dump = loop {
        if let Ok(text) = std::fs::read_to_string(&fixture.mcp_dump) {
            break serde_json::from_str::<serde_json::Value>(&text).unwrap();
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let server = dump
        .get("mcpServers")
        .and_then(|servers| servers.as_array())
        .and_then(|servers| servers.first())
        .expect("session/new 应携带 mcpServers");
    assert_eq!(
        server.get("name").and_then(|name| name.as_str()),
        Some("melody")
    );
    assert_eq!(
        server.get("command").and_then(|command| command.as_str()),
        Some(std::env::current_exe().unwrap().to_string_lossy().as_ref())
    );
    // 回归 -32602：stdio 条目按 ACP schema 不得带 `type`，`args` 必须写成空数组。
    assert!(
        server.get("type").is_none(),
        "stdio 条目不该带 type：{server}"
    );
    assert_eq!(
        server
            .get("args")
            .and_then(|args| args.as_array())
            .map(Vec::len),
        Some(0),
        "args 必须序列化为空数组而不是省略：{server}"
    );
    let env: std::collections::HashMap<&str, &str> = server
        .get("env")
        .and_then(|env| env.as_array())
        .expect("env 应为数组")
        .iter()
        .filter_map(|entry| Some((entry.get("name")?.as_str()?, entry.get("value")?.as_str()?)))
        .collect();
    let endpoint = env.get("MELODY_MCP_ENDPOINT").copied().unwrap();
    let token = env.get("MELODY_MCP_TOKEN").copied().unwrap();
    assert_eq!(endpoint, bridge.endpoint());
    assert_eq!(token.len(), 64);
    assert_eq!(
        env.get("MELODY_MCP_SESSION").copied(),
        Some(fixture.session_id.as_str())
    );
    assert!(auth_probe(endpoint, &fixture.session_id, token));

    engine.send(EngineCmd::CloseSession {
        session_id: fixture.session_id.clone(),
    });
    let deadline = Instant::now() + DEADLINE;
    while Instant::now() < deadline && auth_probe(endpoint, &fixture.session_id, token) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !auth_probe(endpoint, &fixture.session_id, token),
        "CloseSession 后会话 token 应被撤销"
    );
    engine.shutdown_all();
}

#[test]
fn probe_reports_models_before_any_prompt() {
    // 回归：发第一条消息之前 Composer 就要有模型/模式可选项。
    // 旧实现只在 `EngineEvent::Options`（握手之后）里给列表，探测前下拉恒空。
    let fixture = fixture();
    let mut engine = start(&fixture);
    engine.send(EngineCmd::ProbeAgent {
        agent_id: "fake".to_string(),
        workspace: fixture.workspace.clone(),
    });
    let events = drive(
        &mut engine,
        DEADLINE,
        |_, _| {},
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::AgentProbe { .. }))
        },
    );
    let (ready, models, modes, error) = events
        .iter()
        .find_map(|event| match event {
            EngineEvent::AgentProbe {
                ready,
                models,
                modes,
                error,
                ..
            } => Some((*ready, models.clone(), modes.clone(), error.clone())),
            _ => None,
        })
        .expect("应收到探测结果");
    assert!(ready, "假 Agent 是标准 ACP：{error:?}");
    assert_eq!(models[0].id, "fake-model");
    assert_eq!(models[0].name, "Fake 模型");
    assert_eq!(modes[0].id, "default");
    let current_mode = events
        .iter()
        .find_map(|event| match event {
            EngineEvent::AgentProbe { current_mode, .. } => Some(current_mode.clone()),
            _ => None,
        })
        .flatten();
    assert_eq!(current_mode.as_deref(), Some("default"));
    assert!(error.is_none());
    // 探测本身不该建用户会话：没有任何 prompt 事件。
    assert!(!events
        .iter()
        .any(|event| matches!(event, EngineEvent::Delta { .. })));
}

#[test]
fn effort_is_probed_and_switched_via_config_option() {
    // 回归：codex-acp 只用 `configOptions` 里的 `reasoning_effort`
    // （category `thought_level`，v2 帧字段名 `configId`）暴露思考强度。
    // 探测要读出来，切换要走 `session/set_config_option`。
    let fixture = fixture();
    let mut agent = preset(&fixture);
    agent
        .env
        .insert("FAKE_AGENT_EFFORTS".to_string(), "1".to_string());
    let mut engine = EngineRuntime::start(
        EngineConfig::new(fixture.db_path.clone(), fixture.config_dir.clone())
            .with_agents(vec![agent]),
    )
    .into_handle();
    engine.send(EngineCmd::ProbeAgent {
        agent_id: "fake".to_string(),
        workspace: fixture.workspace.clone(),
    });
    let events = drive(
        &mut engine,
        DEADLINE,
        |_, _| {},
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::AgentProbe { .. }))
        },
    );
    let efforts = events
        .iter()
        .find_map(|event| match event {
            EngineEvent::AgentProbe { efforts, .. } => Some(efforts.clone()),
            _ => None,
        })
        .expect("应收到探测结果");
    assert_eq!(
        efforts.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
        vec!["low", "medium", "high"]
    );
    let current_effort = events
        .iter()
        .find_map(|event| match event {
            EngineEvent::AgentProbe { current_effort, .. } => Some(current_effort.clone()),
            _ => None,
        })
        .flatten();
    assert_eq!(current_effort.as_deref(), Some("medium"));

    engine.send(EngineCmd::SendPrompt {
        session: key(&fixture),
        text: "先握个手".to_string(),
    });
    drive(
        &mut engine,
        DEADLINE,
        |event, engine| {
            if let EngineEvent::Permission { permission, .. } = event {
                engine.send(EngineCmd::RespondPermission {
                    session_id: fixture.session_id.clone(),
                    request_id: permission.request_id.clone(),
                    option_id: "allow-once".to_string(),
                });
            }
        },
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::Options { .. }))
        },
    );

    engine.send(EngineCmd::SetSessionOption {
        session_id: fixture.session_id.clone(),
        model: None,
        mode: None,
        effort: Some(OptionChange::Set("high".to_string())),
    });
    let events = drive(
        &mut engine,
        DEADLINE,
        |event, engine| {
            if let EngineEvent::Permission { permission, .. } = event {
                engine.send(EngineCmd::RespondPermission {
                    session_id: fixture.session_id.clone(),
                    request_id: permission.request_id.clone(),
                    option_id: "allow-once".to_string(),
                });
            }
        },
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::OptionApplied { .. }))
        },
    );
    let error = events
        .iter()
        .find_map(|event| match event {
            EngineEvent::OptionApplied { error, .. } => Some(error.clone()),
            _ => None,
        })
        .expect("应收到切换结果");
    assert!(error.is_none(), "切换失败：{error:?}");

    let dump = std::fs::read_to_string(&fixture.option_dump).unwrap_or_default();
    assert!(
        dump.contains("\"configId\":\"reasoning_effort\""),
        "没有下发 session/set_config_option：{dump}"
    );
    assert!(
        dump.contains("\"value\":\"high\""),
        "思考强度没有传到 Agent：{dump}"
    );
}

#[test]
fn set_option_reaches_the_agent_after_handshake() {
    // 回归：用户在 Composer 选完模型/模式后，协议层要真的收到
    // `session/set_model` / `session/set_mode`，而不是只落进设置里。
    let fixture = fixture();
    let mut engine = start(&fixture);
    engine.send(EngineCmd::SendPrompt {
        session: key(&fixture),
        text: "先握个手".to_string(),
    });
    drive(
        &mut engine,
        DEADLINE,
        |event, engine| {
            // 假 Agent 每轮都会请求权限，放行以免卡住后续请求。
            if let EngineEvent::Permission { permission, .. } = event {
                engine.send(EngineCmd::RespondPermission {
                    session_id: fixture.session_id.clone(),
                    request_id: permission.request_id.clone(),
                    option_id: "allow-once".to_string(),
                });
            }
        },
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::Options { .. }))
        },
    );

    engine.send(EngineCmd::SetSessionOption {
        session_id: fixture.session_id.clone(),
        model: Some(OptionChange::Set("fake-model".to_string())),
        mode: Some(OptionChange::Set("default".to_string())),
        effort: None,
    });
    let events = drive(
        &mut engine,
        DEADLINE,
        |event, engine| {
            if let EngineEvent::Permission { permission, .. } = event {
                engine.send(EngineCmd::RespondPermission {
                    session_id: fixture.session_id.clone(),
                    request_id: permission.request_id.clone(),
                    option_id: "allow-once".to_string(),
                });
            }
        },
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::OptionApplied { .. }))
        },
    );
    let error = events
        .iter()
        .find_map(|event| match event {
            EngineEvent::OptionApplied { error, .. } => Some(error.clone()),
            _ => None,
        })
        .expect("应收到切换结果");
    assert!(error.is_none(), "切换失败：{error:?}");

    // 现场证据：假的 Agent 把收到的两帧原样记了下来。
    let dump = std::fs::read_to_string(&fixture.option_dump).unwrap_or_default();
    assert!(
        dump.contains("\"modelId\":\"fake-model\""),
        "没有下发 session/set_model：{dump}"
    );
    assert!(
        dump.contains("\"modeId\":\"default\""),
        "没有下发 session/set_mode：{dump}"
    );
}

/// pi-acp 没有 `session/set_model`（-32601），只在 `configOptions` 里暴露模型；
/// 引擎必须自动降级到 `session/set_config_option` 并视为切换成功。
#[test]
fn option_switch_falls_back_to_set_config_option() {
    let fixture = fixture();
    let mut preset = preset(&fixture);
    preset
        .env
        .insert("FAKE_AGENT_CONFIG_OPTIONS".to_string(), "1".to_string());
    let mut engine = EngineRuntime::start(
        EngineConfig::new(fixture.db_path.clone(), fixture.config_dir.clone())
            .with_agents(vec![preset]),
    )
    .into_handle();

    engine.send(EngineCmd::SendPrompt {
        session: key(&fixture),
        text: "先握个手".to_string(),
    });
    drive(
        &mut engine,
        DEADLINE,
        |event, engine| {
            if let EngineEvent::Permission { permission, .. } = event {
                engine.send(EngineCmd::RespondPermission {
                    session_id: fixture.session_id.clone(),
                    request_id: permission.request_id.clone(),
                    option_id: "allow-once".to_string(),
                });
            }
        },
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::Options { .. }))
        },
    );

    engine.send(EngineCmd::SetSessionOption {
        session_id: fixture.session_id.clone(),
        model: Some(OptionChange::Set("fake-model-2".to_string())),
        mode: Some(OptionChange::Set("plan".to_string())),
        effort: None,
    });
    let events = drive(
        &mut engine,
        DEADLINE,
        |event, engine| {
            if let EngineEvent::Permission { permission, .. } = event {
                engine.send(EngineCmd::RespondPermission {
                    session_id: fixture.session_id.clone(),
                    request_id: permission.request_id.clone(),
                    option_id: "allow-once".to_string(),
                });
            }
        },
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::OptionApplied { .. }))
        },
    );
    let error = events
        .iter()
        .find_map(|event| match event {
            EngineEvent::OptionApplied { error, .. } => Some(error.clone()),
            _ => None,
        })
        .expect("应收到切换结果");
    assert!(error.is_none(), "降级切换不该报错：{error:?}");

    let dump = std::fs::read_to_string(&fixture.option_dump).unwrap_or_default();
    assert!(
        dump.contains("\"method\":\"session/set_model\""),
        "没有先尝试 session/set_model：{dump}"
    );
    assert!(
        dump.contains("\"method\":\"session/set_config_option\"")
            && dump.contains("\"configId\":\"model\"")
            && dump.contains("\"value\":\"fake-model-2\""),
        "模型切换没有降级到 set_config_option：{dump}"
    );
    assert!(
        dump.contains("\"configId\":\"mode\"") && dump.contains("\"value\":\"plan\""),
        "模式切换没有降级到 set_config_option：{dump}"
    );
}

/// 握手窗口里切模型/模式不能静默丢失。
///
/// 建会话时配置带的是启动快照，`starting` 期间改的值只写进了槽；就绪后必须
/// 补发 `session/set_model` / `session/set_mode`，且补发要排在 prompt 之前。
#[test]
fn option_set_during_handshake_is_replayed_before_the_prompt() {
    let fixture = fixture();
    let mut preset = preset(&fixture);
    preset.env.insert(
        "FAKE_AGENT_HANDSHAKE_DELAY_MS".to_string(),
        "1500".to_string(),
    );
    let mut engine = EngineRuntime::start(
        EngineConfig::new(fixture.db_path.clone(), fixture.config_dir.clone())
            .with_agents(vec![preset]),
    )
    .into_handle();

    engine.send(EngineCmd::SendPrompt {
        session: key(&fixture),
        text: "你好".to_string(),
    });
    let mut early = Vec::new();
    while let Some(event) = engine.poll() {
        early.push(event);
    }
    assert!(
        !early
            .iter()
            .any(|event| matches!(event, EngineEvent::Ready { .. })),
        "握手已经完成，测不到「握手中切换」的窗口：{early:#?}"
    );

    engine.send(EngineCmd::SetSessionOption {
        session_id: fixture.session_id.clone(),
        model: Some(OptionChange::Set("late-model".to_string())),
        mode: Some(OptionChange::Set("late-mode".to_string())),
        effort: None,
    });
    let events = drive(
        &mut engine,
        DEADLINE,
        |event, engine| {
            if let EngineEvent::Permission { permission, .. } = event {
                engine.send(EngineCmd::RespondPermission {
                    session_id: fixture.session_id.clone(),
                    request_id: permission.request_id.clone(),
                    option_id: "allow-once".to_string(),
                });
            }
        },
        saw_turn_finished,
    );

    let dump = std::fs::read_to_string(&fixture.option_dump).unwrap_or_default();
    let set_at = dump
        .find("\"modelId\":\"late-model\"")
        .unwrap_or_else(|| panic!("就绪后没有补发 session/set_model：{dump}"));
    assert!(
        dump.contains("\"modeId\":\"late-mode\""),
        "就绪后没有补发 session/set_mode：{dump}"
    );
    let prompt_at = dump
        .find("\"session/prompt\"")
        .unwrap_or_else(|| panic!("prompt 没有留痕：{dump}"));
    assert!(
        set_at < prompt_at,
        "补发必须排在 prompt 之前，否则第一轮还是旧配置：{dump}"
    );

    let applied: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            EngineEvent::OptionApplied { error, .. } => Some(error.clone()),
            _ => None,
        })
        .collect();
    assert!(!applied.is_empty(), "应收到切换结果");
    assert!(
        applied.iter().all(Option::is_none),
        "补发不该报错：{applied:?}"
    );
}

/// 补发失败要透错，不能回一句「已应用」。
#[test]
fn failed_replay_after_handshake_surfaces_the_error() {
    let fixture = fixture();
    let mut preset = preset(&fixture);
    preset.env.insert(
        "FAKE_AGENT_HANDSHAKE_DELAY_MS".to_string(),
        "1200".to_string(),
    );
    preset
        .env
        .insert("FAKE_AGENT_REJECT_OPTIONS".to_string(), "1".to_string());
    // 即使 Agent 暴露了 configOptions（pi 风格），两个方法都回 -32601 时也必须透错。
    preset
        .env
        .insert("FAKE_AGENT_CONFIG_OPTIONS".to_string(), "1".to_string());
    let mut engine = EngineRuntime::start(
        EngineConfig::new(fixture.db_path.clone(), fixture.config_dir.clone())
            .with_agents(vec![preset]),
    )
    .into_handle();

    engine.send(EngineCmd::SendPrompt {
        session: key(&fixture),
        text: "你好".to_string(),
    });
    engine.send(EngineCmd::SetSessionOption {
        session_id: fixture.session_id.clone(),
        model: Some(OptionChange::Set("late-model".to_string())),
        mode: None,
        effort: None,
    });

    let events = drive(
        &mut engine,
        DEADLINE,
        |_, _| {},
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::OptionApplied { error: Some(_), .. }))
        },
    );
    let errors: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            EngineEvent::OptionApplied {
                error: Some(error), ..
            } => Some(error.clone()),
            _ => None,
        })
        .collect();
    assert!(
        errors
            .iter()
            .any(|error| error.contains("没有暴露模型切换接口")),
        "补发失败必须带可读原因：{errors:?}"
    );
}

/// 回归（P0）：pi-acp 0.0.35 在 `session/new` 之后、首轮 `prompt` 之前会推一条
/// 约 5KB 的 `agent_message_chunk` 启动横幅（`pi v1.8.0` + `## Skills` 的
/// `/Users/.../SKILL.md` 绝对路径清单）。
///
/// 它不是回答：既不能作为助手正文铺满聊天主屏，也不能写进会话历史；首轮真实
/// 回答里也不能混进 `SKILL.md`。非回合内（idle/startup）的正文块一律丢弃。
#[test]
fn startup_banner_never_reaches_the_chat_or_history() {
    let fixture = fixture();
    let mut preset = preset(&fixture);
    preset
        .env
        .insert("FAKE_AGENT_STARTUP_BANNER".to_string(), "1".to_string());
    let mut engine = EngineRuntime::start(
        EngineConfig::new(fixture.db_path.clone(), fixture.config_dir.clone())
            .with_agents(vec![preset]),
    )
    .into_handle();

    engine.send(EngineCmd::SendPrompt {
        session: key(&fixture),
        text: "你好".to_string(),
    });
    let events = drive(
        &mut engine,
        DEADLINE,
        |event, engine| {
            if let EngineEvent::Permission { permission, .. } = event {
                engine.send(EngineCmd::RespondPermission {
                    session_id: fixture.session_id.clone(),
                    request_id: permission.request_id.clone(),
                    option_id: "allow-once".to_string(),
                });
            }
        },
        saw_turn_finished,
    );

    let deltas: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            EngineEvent::Delta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        !deltas
            .iter()
            .any(|text| text.contains("SKILL.md") || text.contains("## Skills")),
        "启动横幅混进了聊天流：{deltas:#?}"
    );
    assert!(
        deltas.iter().any(|text| text.contains("你好，")),
        "真实回答丢了：{deltas:#?}"
    );

    let db = Db::open(&fixture.db_path).unwrap();
    let messages = MessageRepo::new(db)
        .list_recent(&fixture.session_id, 50)
        .unwrap();
    let assistant = messages
        .iter()
        .find(|message| message.role == agents_db::MessageRole::Assistant)
        .expect("助手消息应落库");
    let content = assistant.content_md.as_str();
    assert!(
        !content.contains("SKILL.md"),
        "启动横幅写进了历史：{content}"
    );
    assert!(content.contains("你好，"), "历史里的回答不完整：{content}");
}

#[test]
fn steer_delivers_while_running_and_reports_not_running_when_idle() {
    let fixture = fixture();
    let mut engine = start_with(
        &fixture,
        preset_with_env(&fixture, &[("FAKE_AGENT_EXTENSIONS", "1")]),
    );

    // 空白文本直接拒绝，不碰 ACP。
    engine.send(EngineCmd::SteerPrompt {
        session_id: fixture.session_id.clone(),
        text: "   ".to_string(),
    });
    let events = drive(
        &mut engine,
        DEADLINE,
        |_, _| {},
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::SteerOutcome { .. }))
        },
    );
    let (outcome, error) = events
        .iter()
        .find_map(|event| match event {
            EngineEvent::SteerOutcome { outcome, error, .. } => {
                Some((outcome.clone(), error.clone()))
            }
            _ => None,
        })
        .expect("应收到插话结果");
    assert!(outcome.is_none());
    assert_eq!(error.as_deref(), Some("插话文本不能为空"));

    // 还没有任何回合：直接回 NotRunning。
    engine.send(EngineCmd::SteerPrompt {
        session_id: fixture.session_id.clone(),
        text: "还没开始".to_string(),
    });
    let events = drive(
        &mut engine,
        DEADLINE,
        |_, _| {},
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::SteerOutcome { .. }))
        },
    );
    let (outcome, error) = events
        .iter()
        .find_map(|event| match event {
            EngineEvent::SteerOutcome { outcome, error, .. } => {
                Some((outcome.clone(), error.clone()))
            }
            _ => None,
        })
        .expect("应收到插话结果");
    assert_eq!(outcome, Some(SteerResult::NotRunning));
    assert!(error.is_none());

    // 回合跑到审批卡住时插话：Agent 声明了 steer，应直接投递。
    engine.send(EngineCmd::SendPrompt {
        session: key(&fixture),
        text: "开始".to_string(),
    });
    let running = drive(
        &mut engine,
        DEADLINE,
        |_, _| {},
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::Permission { .. }))
        },
    );
    let request_id = running
        .iter()
        .find_map(|event| match event {
            EngineEvent::Permission { permission, .. } => Some(permission.request_id.clone()),
            _ => None,
        })
        .expect("应收到审批请求");

    engine.send(EngineCmd::SteerPrompt {
        session_id: fixture.session_id.clone(),
        text: "插一句".to_string(),
    });
    let steered = drive(
        &mut engine,
        DEADLINE,
        |_, _| {},
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::SteerOutcome { .. }))
        },
    );
    let (outcome, error) = steered
        .iter()
        .find_map(|event| match event {
            EngineEvent::SteerOutcome { outcome, error, .. } => {
                Some((outcome.clone(), error.clone()))
            }
            _ => None,
        })
        .expect("应收到插话结果");
    assert!(
        matches!(outcome, Some(SteerResult::Delivered { .. })),
        "支持并发 prompt 时应直接投递：{outcome:?} / {error:?}"
    );
    assert!(error.is_none());

    // 放行审批，收完这一轮；插话正文应进入当前回合。
    engine.send(EngineCmd::RespondPermission {
        session_id: fixture.session_id.clone(),
        request_id,
        option_id: "allow-once".to_string(),
    });
    let finished = drive(&mut engine, DEADLINE, |_, _| {}, saw_turn_finished);
    let mut all = steered;
    all.extend(finished);
    assert!(
        all.iter().any(|event| matches!(
            event,
            EngineEvent::Delta { thought: false, text, .. } if text.contains("已插话")
        )),
        "插话回复没有进入当前回合：{all:#?}"
    );
    let dump = wait_for_file_contains(&fixture.option_dump, "\"steer\":true");
    assert!(
        dump.contains("\"steer\":true") && dump.contains("插一句"),
        "插话没有带 _meta.steer 发给 Agent：{dump}"
    );

    // 回合结束后再插话：客户端在但没在跑，仍回 NotRunning。
    engine.send(EngineCmd::SteerPrompt {
        session_id: fixture.session_id.clone(),
        text: "结束了".to_string(),
    });
    let idle = drive(
        &mut engine,
        DEADLINE,
        |_, _| {},
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::SteerOutcome { .. }))
        },
    );
    let outcome = idle
        .iter()
        .find_map(|event| match event {
            EngineEvent::SteerOutcome { outcome, .. } => Some(outcome.clone()),
            _ => None,
        })
        .expect("应收到插话结果");
    assert_eq!(outcome, Some(SteerResult::NotRunning));
    engine.shutdown_all();
}

#[test]
fn steer_queues_when_agent_lacks_concurrent_prompt() {
    let fixture = fixture();
    let mut engine = start(&fixture);

    engine.send(EngineCmd::SendPrompt {
        session: key(&fixture),
        text: "开始".to_string(),
    });
    let running = drive(
        &mut engine,
        DEADLINE,
        |_, _| {},
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::Permission { .. }))
        },
    );
    let request_id = running
        .iter()
        .find_map(|event| match event {
            EngineEvent::Permission { permission, .. } => Some(permission.request_id.clone()),
            _ => None,
        })
        .expect("应收到审批请求");

    engine.send(EngineCmd::SteerPrompt {
        session_id: fixture.session_id.clone(),
        text: "排队的话".to_string(),
    });
    let steered = drive(
        &mut engine,
        DEADLINE,
        |_, _| {},
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::SteerOutcome { .. }))
        },
    );
    let (outcome, error) = steered
        .iter()
        .find_map(|event| match event {
            EngineEvent::SteerOutcome { outcome, error, .. } => {
                Some((outcome.clone(), error.clone()))
            }
            _ => None,
        })
        .expect("应收到插话结果");
    assert_eq!(outcome, Some(SteerResult::Queued { position: 1 }));
    assert!(error.is_none());

    // 放行审批，主回合结束后排队的插话会作为普通 prompt 发出去。
    engine.send(EngineCmd::RespondPermission {
        session_id: fixture.session_id.clone(),
        request_id,
        option_id: "allow-once".to_string(),
    });
    drive(&mut engine, DEADLINE, |_, _| {}, saw_turn_finished);
    let dump = wait_for_file_contains(&fixture.option_dump, "排队的话");
    assert!(
        dump.contains("排队的话"),
        "排队的插话没有在回合结束后发送：{dump}"
    );
    assert!(
        !dump.contains("\"steer\":true"),
        "不支持并发 prompt 的 Agent 不该收到 _meta.steer：{dump}"
    );
    engine.shutdown_all();
}

#[test]
fn fork_uses_native_session_fork_and_keeps_source_session() {
    let fixture = fixture();
    let mut engine = start_with(
        &fixture,
        preset_with_env(&fixture, &[("FAKE_AGENT_EXTENSIONS", "1")]),
    );
    run_turn(&mut engine, &fixture, "先聊一轮");

    engine.send(EngineCmd::ForkSession {
        session_id: fixture.session_id.clone(),
        external_path: None,
        seed: None,
        auto_seed: false,
    });
    let events = drive(
        &mut engine,
        DEADLINE,
        |_, _| {},
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::ForkOutcome { .. }))
        },
    );
    let (outcome, error) = events
        .iter()
        .find_map(|event| match event {
            EngineEvent::ForkOutcome { outcome, error, .. } => {
                Some((outcome.clone(), error.clone()))
            }
            _ => None,
        })
        .expect("应收到分叉结果");
    assert_eq!(
        outcome,
        Some(ForkResult {
            session_id: "fake-fork-1".to_string(),
            method: ForkMethod::Native,
            seed_prompt: None,
        })
    );
    assert!(error.is_none());
    let dump = wait_for_file_contains(&fixture.option_dump, "\"session/fork\"");
    assert!(
        dump.contains("\"session/fork\""),
        "没有调用原生 session/fork：{dump}"
    );

    // 源会话仍按原来的 acp_session_id 续接，不会被分叉会话顶替。
    let resumed = run_turn(&mut engine, &fixture, "分叉后继续");
    let (resumed_flag, acp_session_id) = resumed
        .iter()
        .find_map(|event| match event {
            EngineEvent::Ready {
                resumed,
                acp_session_id,
                ..
            } => Some((*resumed, acp_session_id.clone())),
            _ => None,
        })
        .expect("源会话应重新握手");
    assert!(resumed_flag, "源会话应走 session/load 续接");
    assert_eq!(acp_session_id, "fake-session");
    engine.shutdown_all();
}

#[test]
fn fork_falls_back_to_loaded_transcript_copy() {
    let fixture = fixture();
    let mut engine = start(&fixture);
    run_turn(&mut engine, &fixture, "先聊一轮");
    let source = fixture._dir.path().join("history.jsonl");
    std::fs::write(&source, "{\"role\":\"user\",\"content\":\"旧会话\"}\n").unwrap();

    engine.send(EngineCmd::ForkSession {
        session_id: fixture.session_id.clone(),
        external_path: Some(source),
        seed: None,
        auto_seed: false,
    });
    let events = drive(
        &mut engine,
        DEADLINE,
        |_, _| {},
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::ForkOutcome { .. }))
        },
    );
    let (outcome, error) = events
        .iter()
        .find_map(|event| match event {
            EngineEvent::ForkOutcome { outcome, error, .. } => {
                Some((outcome.clone(), error.clone()))
            }
            _ => None,
        })
        .expect("应收到分叉结果");
    let result = outcome.expect("降级分叉应成功");
    assert_eq!(result.method, ForkMethod::LoadedCopy);
    assert!(result.seed_prompt.is_none());
    assert_ne!(result.session_id, "fake-session");
    assert!(error.is_none());

    let copy = fixture
        .config_dir
        .join("sessions")
        .join(&result.session_id)
        .join("transcript.jsonl");
    assert!(
        copy.is_file(),
        "应复制外部 transcript 到新会话目录：{copy:?}"
    );
    let dump = wait_for_file_contains(&fixture.option_dump, "\"session/load\"");
    assert!(
        dump.contains("\"session/fork\"") && dump.contains("\"session/load\""),
        "降级路径应先试 session/fork 再 session/load：{dump}"
    );
    engine.shutdown_all();
}

#[test]
fn fork_falls_back_to_new_session_with_seed() {
    let fixture = fixture();
    let mut engine = start_with(
        &fixture,
        preset_with_env(&fixture, &[("FAKE_AGENT_REJECT_EXTERNAL_LOAD", "1")]),
    );
    run_turn(&mut engine, &fixture, "先聊一轮");
    let source = fixture._dir.path().join("history.jsonl");
    std::fs::write(&source, "{\"role\":\"user\",\"content\":\"旧会话\"}\n").unwrap();

    engine.send(EngineCmd::ForkSession {
        session_id: fixture.session_id.clone(),
        external_path: Some(source),
        seed: Some("# 会话交接\n\n请继续。".to_string()),
        auto_seed: false,
    });
    let events = drive(
        &mut engine,
        DEADLINE,
        |_, _| {},
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::ForkOutcome { .. }))
        },
    );
    let (outcome, error) = events
        .iter()
        .find_map(|event| match event {
            EngineEvent::ForkOutcome { outcome, error, .. } => {
                Some((outcome.clone(), error.clone()))
            }
            _ => None,
        })
        .expect("应收到分叉结果");
    let result = outcome.expect("最后一档降级应成功");
    assert_eq!(result.method, ForkMethod::NewSessionWithSeed);
    assert_eq!(result.session_id, "fake-session-2");
    assert!(result
        .seed_prompt
        .as_deref()
        .unwrap_or_default()
        .contains("会话交接"));
    assert!(error.is_none());

    let dump = wait_for_file_contains(&fixture.option_dump, "\"session/fork\"");
    assert!(
        dump.matches("\"method\":\"session/new\"").count() >= 2,
        "应新建第二个会话：{dump}"
    );
    assert!(
        dump.contains("\"method\":\"session/load\""),
        "应先尝试复制 transcript 后加载：{dump}"
    );
    engine.shutdown_all();
}

#[test]
fn fork_reports_errors_without_live_idle_session() {
    let fixture = fixture();
    let mut engine = start(&fixture);

    // 还没有会话槽：直接报错。
    engine.send(EngineCmd::ForkSession {
        session_id: fixture.session_id.clone(),
        external_path: None,
        seed: None,
        auto_seed: false,
    });
    let events = drive(
        &mut engine,
        DEADLINE,
        |_, _| {},
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::ForkOutcome { .. }))
        },
    );
    let (outcome, error) = events
        .iter()
        .find_map(|event| match event {
            EngineEvent::ForkOutcome { outcome, error, .. } => {
                Some((outcome.clone(), error.clone()))
            }
            _ => None,
        })
        .expect("应收到分叉结果");
    assert!(outcome.is_none());
    assert!(error.as_deref().unwrap_or_default().contains("尚未启动"));

    // 回合运行中也不允许分叉。
    engine.send(EngineCmd::SendPrompt {
        session: key(&fixture),
        text: "开始".to_string(),
    });
    let running = drive(
        &mut engine,
        DEADLINE,
        |_, _| {},
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::Permission { .. }))
        },
    );
    let request_id = running
        .iter()
        .find_map(|event| match event {
            EngineEvent::Permission { permission, .. } => Some(permission.request_id.clone()),
            _ => None,
        })
        .expect("应收到审批请求");
    engine.send(EngineCmd::ForkSession {
        session_id: fixture.session_id.clone(),
        external_path: None,
        seed: None,
        auto_seed: false,
    });
    let events = drive(
        &mut engine,
        DEADLINE,
        |_, _| {},
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::ForkOutcome { .. }))
        },
    );
    let (outcome, error) = events
        .iter()
        .find_map(|event| match event {
            EngineEvent::ForkOutcome { outcome, error, .. } => {
                Some((outcome.clone(), error.clone()))
            }
            _ => None,
        })
        .expect("应收到分叉结果");
    assert!(outcome.is_none());
    assert!(error.as_deref().unwrap_or_default().contains("仍在运行"));

    engine.send(EngineCmd::RespondPermission {
        session_id: fixture.session_id.clone(),
        request_id,
        option_id: "allow-once".to_string(),
    });
    drive(&mut engine, DEADLINE, |_, _| {}, saw_turn_finished);
    engine.shutdown_all();
}

#[test]
fn prompt_and_second_fork_are_held_while_fork_is_in_flight() {
    let fixture = fixture();
    let mut engine = start_with(
        &fixture,
        preset_with_env(
            &fixture,
            &[
                ("FAKE_AGENT_EXTENSIONS", "1"),
                ("FAKE_AGENT_HANDSHAKE_DELAY_MS", "800"),
            ],
        ),
    );
    run_turn(&mut engine, &fixture, "先聊一轮");

    // 分叉请求还在等 Agent 响应时，立刻再发一次分叉和一条新消息。
    engine.send(EngineCmd::ForkSession {
        session_id: fixture.session_id.clone(),
        external_path: None,
        seed: None,
        auto_seed: false,
    });
    engine.send(EngineCmd::ForkSession {
        session_id: fixture.session_id.clone(),
        external_path: None,
        seed: None,
        auto_seed: false,
    });
    engine.send(EngineCmd::SendPrompt {
        session: key(&fixture),
        text: "分叉时发的".to_string(),
    });

    let events = drive(
        &mut engine,
        DEADLINE,
        |_, _| {},
        |events| {
            events
                .iter()
                .filter(|event| matches!(event, EngineEvent::ForkOutcome { .. }))
                .count()
                >= 2
        },
    );
    let forked: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            EngineEvent::ForkOutcome { outcome, error, .. } => {
                Some((outcome.clone(), error.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(forked.len(), 2, "应有两次分叉结果：{forked:#?}");
    assert!(forked[0].0.is_none());
    assert!(
        forked[0]
            .1
            .as_deref()
            .unwrap_or_default()
            .contains("正在分叉"),
        "分叉进行中应拒绝第二次分叉：{forked:#?}"
    );
    assert_eq!(
        forked[1].0,
        Some(ForkResult {
            session_id: "fake-fork-1".to_string(),
            method: ForkMethod::Native,
            seed_prompt: None,
        })
    );
    assert!(forked[1].1.is_none());

    // ForkOutcome 到达时，分叉期间发的消息还没有下发给 Agent。
    let dump = std::fs::read_to_string(&fixture.option_dump).unwrap_or_default();
    assert!(
        !dump.contains("分叉时发的"),
        "分叉尚未收尾就下发了新 prompt：{dump}"
    );

    // 分叉结束后，积压的消息才真正跑起来（源会话按原 acp_session_id 续接）。
    let finished = drive(
        &mut engine,
        DEADLINE,
        |event, engine| {
            if let EngineEvent::Permission { permission, .. } = event {
                engine.send(EngineCmd::RespondPermission {
                    session_id: fixture.session_id.clone(),
                    request_id: permission.request_id.clone(),
                    option_id: "allow-once".to_string(),
                });
            }
        },
        saw_turn_finished,
    );
    let dump = wait_for_file_contains(&fixture.option_dump, "分叉时发的");
    assert!(
        dump.contains("分叉时发的"),
        "分叉结束后积压的消息没有下发：{dump}"
    );
    assert!(
        finished.iter().any(|event| matches!(
            event,
            EngineEvent::Ready {
                resumed: true,
                acp_session_id,
                ..
            } if acp_session_id == "fake-session"
        )),
        "分叉后的新回合应继续原会话：{finished:#?}"
    );
    engine.shutdown_all();
}

#[test]
fn fork_is_rejected_while_session_is_starting() {
    let fixture = fixture();
    let mut engine = start_with(
        &fixture,
        preset_with_env(
            &fixture,
            &[
                ("FAKE_AGENT_EXTENSIONS", "1"),
                ("FAKE_AGENT_HANDSHAKE_DELAY_MS", "1200"),
            ],
        ),
    );
    engine.send(EngineCmd::SendPrompt {
        session: key(&fixture),
        text: "你好".to_string(),
    });
    // 握手还在拖：确认还没收到 Ready。
    let mut early = Vec::new();
    while let Some(event) = engine.poll() {
        early.push(event);
    }
    assert!(
        !early
            .iter()
            .any(|event| matches!(event, EngineEvent::Ready { .. })),
        "握手已经完成，测不到 starting 窗口：{early:#?}"
    );

    engine.send(EngineCmd::ForkSession {
        session_id: fixture.session_id.clone(),
        external_path: None,
        seed: None,
        auto_seed: false,
    });
    let events = drive(
        &mut engine,
        DEADLINE,
        |event, engine| {
            if let EngineEvent::Permission { permission, .. } = event {
                engine.send(EngineCmd::RespondPermission {
                    session_id: fixture.session_id.clone(),
                    request_id: permission.request_id.clone(),
                    option_id: "allow-once".to_string(),
                });
            }
        },
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::ForkOutcome { .. }))
        },
    );
    let (outcome, error) = events
        .iter()
        .find_map(|event| match event {
            EngineEvent::ForkOutcome { outcome, error, .. } => {
                Some((outcome.clone(), error.clone()))
            }
            _ => None,
        })
        .expect("应收到分叉结果");
    assert!(outcome.is_none());
    assert!(
        error.as_deref().unwrap_or_default().contains("启动中"),
        "启动中分叉应明确拒绝：{error:?}"
    );

    // 让这一轮正常收尾，避免残留握手任务。
    drive(
        &mut engine,
        DEADLINE,
        |event, engine| {
            if let EngineEvent::Permission { permission, .. } = event {
                engine.send(EngineCmd::RespondPermission {
                    session_id: fixture.session_id.clone(),
                    request_id: permission.request_id.clone(),
                    option_id: "allow-once".to_string(),
                });
            }
        },
        saw_turn_finished,
    );
    engine.shutdown_all();
}

#[test]
fn option_change_during_fork_is_rejected_and_prompt_stays_deferred() {
    let fixture = fixture();
    let mut engine = start_with(
        &fixture,
        preset_with_env(
            &fixture,
            &[
                ("FAKE_AGENT_EXTENSIONS", "1"),
                ("FAKE_AGENT_HANDSHAKE_DELAY_MS", "800"),
            ],
        ),
    );
    run_turn(&mut engine, &fixture, "先聊一轮");

    // 分叉、切选项、发消息背靠背：分叉期间选项切换应被拒绝，prompt 应积压。
    engine.send(EngineCmd::ForkSession {
        session_id: fixture.session_id.clone(),
        external_path: None,
        seed: None,
        auto_seed: false,
    });
    engine.send(EngineCmd::SetSessionOption {
        session_id: fixture.session_id.clone(),
        model: Some(OptionChange::Set("late-model".to_string())),
        mode: None,
        effort: None,
    });
    engine.send(EngineCmd::SendPrompt {
        session: key(&fixture),
        text: "分叉时发的".to_string(),
    });

    let events = drive(
        &mut engine,
        DEADLINE,
        |_, _| {},
        |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::ForkOutcome { .. }))
        },
    );
    let error = events
        .iter()
        .find_map(|event| match event {
            EngineEvent::OptionApplied { error, .. } => Some(error.clone()),
            _ => None,
        })
        .expect("分叉期间切换选项应得到明确结果");
    assert!(
        error.as_deref().unwrap_or_default().contains("正在分叉"),
        "分叉期间应拒绝选项切换：{error:?}"
    );
    let fork = events
        .iter()
        .find_map(|event| match event {
            EngineEvent::ForkOutcome { outcome, .. } => Some(outcome.clone()),
            _ => None,
        })
        .expect("应收到分叉结果");
    assert_eq!(
        fork,
        Some(ForkResult {
            session_id: "fake-fork-1".to_string(),
            method: ForkMethod::Native,
            seed_prompt: None,
        })
    );

    // ForkOutcome 到达时，prompt 还没下发，选项 RPC 也没有插进分叉。
    let dump = std::fs::read_to_string(&fixture.option_dump).unwrap_or_default();
    assert!(
        !dump.contains("分叉时发的"),
        "分叉尚未收尾就下发了新 prompt：{dump}"
    );
    assert!(
        !dump.contains("\"modelId\":\"late-model\""),
        "分叉期间不应下发 session/set_model：{dump}"
    );

    // 分叉结束后积压的 prompt 才真正跑起来。
    let finished = drive(
        &mut engine,
        DEADLINE,
        |event, engine| {
            if let EngineEvent::Permission { permission, .. } = event {
                engine.send(EngineCmd::RespondPermission {
                    session_id: fixture.session_id.clone(),
                    request_id: permission.request_id.clone(),
                    option_id: "allow-once".to_string(),
                });
            }
        },
        saw_turn_finished,
    );
    let dump = wait_for_file_contains(&fixture.option_dump, "分叉时发的");
    assert!(
        dump.contains("分叉时发的"),
        "分叉结束后积压的消息没有下发：{dump}"
    );
    assert!(
        finished.iter().any(|event| matches!(
            event,
            EngineEvent::Ready {
                resumed: true,
                acp_session_id,
                ..
            } if acp_session_id == "fake-session"
        )),
        "分叉后的新回合应继续原会话：{finished:#?}"
    );
    engine.shutdown_all();
}
