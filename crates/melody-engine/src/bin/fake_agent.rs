//! 测试用假 ACP Agent。
//!
//! 只实现最小握手与两段脚本，用来验证引擎的完整链路：
//!
//! - `FAKE_AGENT_SCRIPT=full`（默认）：思考 → 正文 → 工具调用 → 权限审批 →
//!   审批后补完正文并回 `end_turn`（带 usage）；
//! - `FAKE_AGENT_SCRIPT=hold`：推一段正文后挂起，收到 `session/cancel` 回
//!   `cancelled`（验证停止与零孤儿回收）。
//!
//! `--pid-file <path>` 让脚本把自身 pid 写进文件，测试据此断言退出后进程消失。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, Write};

use serde_json::{json, Value};

const PERMISSION_ID: i64 = 1001;

fn main() {
    let mut args = std::env::args().skip(1);
    let mut pid_file = None;
    while let Some(arg) = args.next() {
        if arg == "--pid-file" {
            pid_file = args.next();
        }
    }
    if let Some(path) = pid_file.as_deref() {
        let _ = std::fs::write(path, std::process::id().to_string());
    }
    let hold = std::env::var("FAKE_AGENT_SCRIPT").as_deref() == Ok("hold");
    // 测试可要求把 `session/new` / `session/load` 的 params 落盘，用来断言
    // 宿主确实注入了 MCP server 配置。
    let mcp_dump = std::env::var_os("FAKE_AGENT_MCP_DUMP").map(std::path::PathBuf::from);
    let dump_mcp = |frame: &Value| {
        if let Some(path) = mcp_dump.as_ref() {
            let params = frame.get("params").cloned().unwrap_or(Value::Null);
            let _ = std::fs::write(path, params.to_string());
        }
    };
    // `FAKE_AGENT_EXIT_AFTER=<n>`：服务满 n 个 prompt 后直接退出（模拟 Agent
    // 崩溃），用来验证引擎重启时确实走 `session/load` 续接上下文。
    let exit_after: Option<u32> = std::env::var("FAKE_AGENT_EXIT_AFTER")
        .ok()
        .and_then(|value| value.parse().ok());
    // `FAKE_AGENT_HANDSHAKE_DELAY_MS=<n>`：把建会话拖慢 n 毫秒，让测试有机会
    // 在「握手还没完成」的窗口里下发命令（复现握手中切模型/模式）。
    let handshake_delay: Option<u64> = std::env::var("FAKE_AGENT_HANDSHAKE_DELAY_MS")
        .ok()
        .and_then(|value| value.parse().ok());
    // `FAKE_AGENT_REJECT_OPTIONS=1`：像不支持切换的 Agent 那样回 -32601。
    let reject_options = std::env::var("FAKE_AGENT_REJECT_OPTIONS").as_deref() == Ok("1");
    // `FAKE_AGENT_CONFIG_OPTIONS=1`：像 pi-acp 一样只在 `configOptions` 里暴露
    // 模型/模式，且没有 `session/set_model`（回 -32601），只接受
    // `session/set_config_option`。
    let config_options = std::env::var("FAKE_AGENT_CONFIG_OPTIONS").as_deref() == Ok("1");
    // `FAKE_AGENT_EFFORTS=1`：像 codex-acp 一样在 `configOptions` 里报
    // `reasoning_effort`（v2 帧用 `configId`，category 为 `thought_level`）。
    let efforts = std::env::var("FAKE_AGENT_EFFORTS").as_deref() == Ok("1");
    let mut prompts_served = 0u32;
    // `FAKE_AGENT_STARTUP_BANNER=1`：像 pi-acp 一样在建会话成功后、任何 prompt
    // 之前推一条「启动环境清单」正文（`pi v1.8.0` + 已加载 SKILL.md 路径）。
    // 引擎必须把它丢掉，不能铺到聊天屏或写进消息历史。
    let send_banner = std::env::var("FAKE_AGENT_STARTUP_BANNER").as_deref() == Ok("1");
    // `FAKE_AGENT_EXTENSIONS=1`：声明并实现 `session/fork` 与并发 prompt（steer）。
    // 也可以用 `FAKE_AGENT_FORK=1` / `FAKE_AGENT_STEER=1` 单独打开。
    let extensions = std::env::var("FAKE_AGENT_EXTENSIONS").as_deref() == Ok("1");
    let fork_enabled = extensions || std::env::var("FAKE_AGENT_FORK").as_deref() == Ok("1");
    let steer_enabled = extensions || std::env::var("FAKE_AGENT_STEER").as_deref() == Ok("1");
    // `FAKE_AGENT_REJECT_EXTERNAL_LOAD=1`：拒绝带 `_meta.externalPath` 的
    // `session/load`，用来验证 fork 的最后一档降级（新会话 + 种子）。
    let reject_external_load =
        std::env::var("FAKE_AGENT_REJECT_EXTERNAL_LOAD").as_deref() == Ok("1");
    let mut session_seq = 1u32;
    let mut fork_seq = 0u32;

    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let mut session_id = String::from("fake-session");
    let mut prompt_id: Option<Value> = None;
    let mut awaiting_permission = false;
    let mut awaiting_cancel = false;

    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(frame) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let method = frame
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let id = frame.get("id").cloned();

        if method.is_empty() {
            // 响应帧：权限回写后继续脚本。
            if awaiting_permission && id.as_ref().and_then(Value::as_i64) == Some(PERMISSION_ID) {
                awaiting_permission = false;
                update_tool(
                    &mut stdout,
                    &session_id,
                    "completed",
                    json!({ "bytes": 42 }),
                );
                text(&mut stdout, &session_id, "\n已写入 src/main.rs。");
                if let Some(prompt) = prompt_id.take() {
                    reply(
                        &mut stdout,
                        Some(prompt),
                        json!({
                            "stopReason": "end_turn",
                            "usage": { "inputTokens": 12, "outputTokens": 34 }
                        }),
                    );
                }
            }
            continue;
        }

        match method.as_str() {
            "initialize" => reply(
                &mut stdout,
                id,
                json!({
                    "protocolVersion": 1,
                    "agentCapabilities": {
                        "loadSession": true,
                        "fork": fork_enabled,
                        "steer": steer_enabled,
                        "promptCapabilities": {
                            "image": false,
                            "audio": false,
                            "embeddedContext": false
                        }
                    },
                    "agentInfo": { "name": "fake-agent", "version": "0.0.0" }
                }),
            ),
            "session/new" => {
                dump_mcp(&frame);
                dump_option(&frame);
                if let Some(delay) = handshake_delay {
                    std::thread::sleep(std::time::Duration::from_millis(delay));
                }
                // 第一次保持 `fake-session`（既有测试依赖）；后续 `session/new`
                // （例如 fork 降级）给出新 id，便于断言确实新建了会话。
                if session_seq > 1 {
                    session_id = format!("fake-session-{session_seq}");
                }
                session_seq += 1;
                let mut payload = session_payload(&session_id, config_options, efforts);
                if send_banner {
                    // 与真实 pi-acp 一致：响应里声明启动横幅原文，横幅本身在响应之后推送。
                    payload["_meta"] = json!({ "piAcp": { "startupInfo": STARTUP_BANNER } });
                }
                reply(&mut stdout, id, payload);
                if send_banner {
                    send_startup_banner(&mut stdout, &session_id);
                }
            }
            "session/load" => {
                dump_mcp(&frame);
                dump_option(&frame);
                if let Some(delay) = handshake_delay {
                    std::thread::sleep(std::time::Duration::from_millis(delay));
                }
                if reject_external_load && frame.pointer("/params/_meta/externalPath").is_some() {
                    send(
                        &mut stdout,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32602, "message": "不支持外部 transcript" },
                        }),
                    );
                    continue;
                }
                if let Some(sid) = frame.pointer("/params/sessionId").and_then(Value::as_str) {
                    session_id = sid.to_string();
                }
                reply(
                    &mut stdout,
                    id,
                    session_payload(&session_id, config_options, efforts),
                );
            }
            "session/fork" => {
                dump_option(&frame);
                if let Some(delay) = handshake_delay {
                    std::thread::sleep(std::time::Duration::from_millis(delay));
                }
                if fork_enabled {
                    fork_seq += 1;
                    session_id = format!("fake-fork-{fork_seq}");
                    reply(&mut stdout, id, json!({ "sessionId": session_id }));
                } else {
                    send(
                        &mut stdout,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32601, "message": "Method not found" },
                        }),
                    );
                }
            }
            "session/set_model" | "session/set_mode" => {
                dump_option(&frame);
                if config_options || reject_options {
                    send(
                        &mut stdout,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32601, "message": "Method not found" },
                        }),
                    );
                } else {
                    reply(&mut stdout, id, json!({}))
                }
            }
            "session/set_config_option" => {
                dump_option(&frame);
                if reject_options {
                    send(
                        &mut stdout,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32601, "message": "Method not found" },
                        }),
                    );
                } else {
                    reply(&mut stdout, id, json!({}))
                }
            }
            "session/prompt" => {
                // 也记进 option dump：测试靠行序断言补发的 set_* 先于 prompt。
                dump_option(&frame);
                // 并发 prompt（steer）：立刻单独回，不打断正在跑的回合。
                let is_steer = frame
                    .pointer("/params/_meta/steer")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if is_steer {
                    text(&mut stdout, &session_id, "（已插话）");
                    reply(&mut stdout, id, json!({ "stopReason": "end_turn" }));
                    continue;
                }
                prompt_id = id;
                thought(&mut stdout, &session_id, "先读一下现有实现。");
                text(&mut stdout, &session_id, "你好，");
                text(&mut stdout, &session_id, "我来改这个文件。");
                prompts_served += 1;
                if exit_after.is_some_and(|limit| prompts_served >= limit) {
                    let _ = stdout.flush();
                    std::process::exit(0);
                }
                if hold {
                    awaiting_cancel = true;
                    continue;
                }
                new_tool(&mut stdout, &session_id);
                ask_permission(&mut stdout, &session_id);
                awaiting_permission = true;
            }
            "session/cancel" if awaiting_cancel => {
                awaiting_cancel = false;
                if let Some(prompt) = prompt_id.take() {
                    reply(
                        &mut stdout,
                        Some(prompt),
                        json!({ "stopReason": "cancelled", "usage": { "inputTokens": 3, "outputTokens": 1 } }),
                    );
                }
            }
            _ => {}
        }
    }
}

/// 把 `session/set_model` / `session/set_mode` 的请求记到 `FAKE_AGENT_OPTION_DUMP`。
///
/// 引擎测试靠它验证「用户选了模型/模式后，协议帧真的下发了」，而不是只看事件。
fn dump_option(frame: &Value) {
    let Some(path) = std::env::var_os("FAKE_AGENT_OPTION_DUMP") else {
        return;
    };
    if path.is_empty() {
        return;
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{frame}");
    }
}

fn session_payload(session_id: &str, config_options: bool, efforts: bool) -> Value {
    let mut payload = json!({
        "sessionId": session_id,
        "models": {
            "currentModelId": "fake-model",
            "availableModels": [{ "modelId": "fake-model", "name": "Fake 模型" }]
        },
        "modes": {
            "currentModeId": "default",
            "availableModes": [{ "id": "default", "name": "默认" }]
        }
    });
    if config_options {
        // pi-acp 风格：模型/模式只在 `configOptions` 里，且没有 `session/set_*`。
        payload["configOptions"] = json!([
            {
                "id": "model",
                "category": "model",
                "type": "select",
                "name": "Model",
                "currentValue": "fake-model",
                "options": [
                    { "value": "fake-model", "name": "Fake 模型" },
                    { "value": "fake-model-2", "name": "Fake 模型 2" },
                ],
            },
            {
                "id": "mode",
                "category": "mode",
                "type": "select",
                "name": "Mode",
                "currentValue": "default",
                "options": [
                    { "value": "default", "name": "默认" },
                    { "value": "plan", "name": "计划" },
                ],
            },
        ]);
    }
    if efforts {
        let mut options = payload["configOptions"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        options.push(json!({
                "configId": "reasoning_effort",
                "category": "thought_level",
                "type": "select",
                "name": "Reasoning effort",
                "currentValue": "medium",
                "options": [
                    { "value": "low", "name": "Low" },
                    { "value": "medium", "name": "Medium" },
                    { "value": "high", "name": "High" },
            ],
        }));
        payload["configOptions"] = Value::Array(options);
    }
    payload
}

fn text(out: &mut impl Write, session_id: &str, chunk: &str) {
    update(
        out,
        session_id,
        json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": chunk }
        }),
    );
}

/// pi-acp 在建会话后、首轮 prompt 前推的启动横幅（真实报文约 5KB，这里取同形）。
const STARTUP_BANNER: &str = "pi v1.8.0\n---\n\n## Skills\n- /tmp/skills/lark-task/SKILL.md\n- /tmp/skills/lark-slides/SKILL.md\n\n## Extensions\n- /tmp/extensions/alma-live.ts\n";

fn send_startup_banner(out: &mut impl Write, session_id: &str) {
    text(out, session_id, STARTUP_BANNER);
}

fn thought(out: &mut impl Write, session_id: &str, chunk: &str) {
    update(
        out,
        session_id,
        json!({
            "sessionUpdate": "agent_thought_chunk",
            "content": { "type": "text", "text": chunk }
        }),
    );
}

fn new_tool(out: &mut impl Write, session_id: &str) {
    update(
        out,
        session_id,
        json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "tool-1",
            "title": "写入 src/main.rs",
            "kind": "edit",
            "status": "in_progress",
            "locations": [{ "path": "src/main.rs", "line": 1 }],
            "rawInput": { "path": "src/main.rs" }
        }),
    );
}

fn update_tool(out: &mut impl Write, session_id: &str, status: &str, raw_output: Value) {
    update(
        out,
        session_id,
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tool-1",
            "status": status,
            "rawOutput": raw_output
        }),
    );
}

fn ask_permission(out: &mut impl Write, session_id: &str) {
    update(
        out,
        session_id,
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tool-1",
            "content": [{
                "type": "diff",
                "path": "src/main.rs",
                "oldText": "fn main() {}\n",
                "newText": "fn main() {\n    println!(\"hi\");\n}\n"
            }]
        }),
    );
    send(
        out,
        &json!({
            "jsonrpc": "2.0",
            "id": PERMISSION_ID,
            "method": "session/request_permission",
            "params": {
                "sessionId": session_id,
                "toolCall": {
                    "toolCallId": "tool-1",
                    "title": "写入 src/main.rs",
                    "kind": "edit",
                    "status": "pending",
                    "locations": [{ "path": "src/main.rs", "line": 1 }],
                    "content": [{
                        "type": "diff",
                        "path": "src/main.rs",
                        "oldText": "fn main() {}\n",
                        "newText": "fn main() {\n    println!(\"hi\");\n}\n"
                    }]
                },
                "options": [
                    { "optionId": "allow-once", "name": "允许一次", "kind": "allow_once" },
                    { "optionId": "allow-always", "name": "本会话都允许", "kind": "allow_always" },
                    { "optionId": "reject-once", "name": "拒绝", "kind": "reject_once" }
                ]
            }
        }),
    );
}

fn update(out: &mut impl Write, session_id: &str, update: Value) {
    send(
        out,
        &json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": { "sessionId": session_id, "update": update }
        }),
    );
}

fn reply(out: &mut impl Write, id: Option<Value>, result: Value) {
    let Some(id) = id else { return };
    send(
        out,
        &json!({ "jsonrpc": "2.0", "id": id, "result": result }),
    );
}

fn send(out: &mut impl Write, frame: &Value) {
    let Ok(line) = serde_json::to_string(frame) else {
        return;
    };
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}
