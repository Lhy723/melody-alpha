//! 端到端测试用的最小旁路进程（**不是生产代码**）。
//!
//! 由 `tests/sidecar_backend.rs` 在测试运行时用 `rustc` 单独编译，然后复制进
//! 临时插件包的 `bin/` 目录，由 [`SidecarPluginBackend`] 按清单拉起。刻意只用
//! `std`：不引入依赖，也不依赖某个特定平台的 shell / 解释器。
//!
//! 行为由 `MELODY_PLUGIN_ID` 的后缀决定：
//!
//! | 后缀 | 行为 |
//! | --- | --- |
//! | `.crash` | 收到 `render` 直接 `exit(1)`（模拟异常退出） |
//! | `.silent` | 收到 `render` 不作任何应答（模拟卡死，触发宿主超时） |
//! | `.push` | 收到 `start` 应答后立刻各推一帧整树 + 一帧补丁（内容带自身插件 id） |
//! | 其它 | 正常应答，并在 `render` 之后主动推补丁 / 通知 |
//!
//! 正常流程的副作用（供测试断言）：
//! - `start` 时把注入的环境变量与原始帧写入 `<MELODY_CONFIG_DIR>/mock-start.env`；
//! - `stop` 时写 `<MELODY_CONFIG_DIR>/mock-stopped.marker`；
//! - `terminal_input` 原样回推 `terminal_output`，`terminal_resize` 回推 "宽x高"。

use std::io::{BufRead, Write};

fn main() {
    // 没有宿主注入的插件 id 说明不是被 sidecar 后端拉起的（例如被误当成普通程序
    // 执行）：安静退出，不产生任何输出。
    let Ok(plugin_id) = std::env::var("MELODY_PLUGIN_ID") else {
        return;
    };

    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let mut line = String::new();
    loop {
        line.clear();
        match stdin.lock().read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => break,
        }
        let kind = field(&line, "type").unwrap_or_default();
        let request_id = request_id(&line);
        match kind.as_str() {
            "start" => {
                dump_start(&line);
                respond(&mut stdout, request_id, true, None, None);
                // 协议版本：`<MELODY_CONFIG_DIR>/mock-protocol` 可覆盖（重启回归测试
                // 用它模拟同一个插件从 v2 降级到 v1、再升级回 v2）；`.legacy` 后缀
                // 固定模拟只实现 v1 的旧插件（不发 ready）。
                let protocol = if plugin_id.ends_with(".legacy") {
                    1
                } else {
                    protocol_override().unwrap_or(2)
                };
                if protocol >= 2 {
                    writeln!(
                        stdout,
                        "{{\"type\":\"ready\",\"protocol\":{protocol},\"plugin_version\":\"0.1.0\"}}"
                    )
                    .ok();
                    stdout.flush().ok();
                }
                // `.tree` 后缀：拉起一个孙进程，验证宿主按进程组回收。
                if plugin_id.ends_with(".tree") {
                    if let Ok(mut child) = std::process::Command::new("sleep")
                        .arg("60")
                        .spawn()
                    {
                        if let Some(config_dir) = std::env::var_os("MELODY_CONFIG_DIR") {
                            let path =
                                std::path::PathBuf::from(config_dir).join("mock-child.pid");
                            std::fs::write(path, child.id().to_string()).ok();
                        }
                        // 不 wait：孙进程活到进程组被宿主杀掉为止。
                        std::mem::forget(child);
                    }
                }
                // `.clip` 后缀：启动后请求写剪贴板。
                if plugin_id.ends_with(".clip") {
                    writeln!(
                        stdout,
                        "{{\"type\":\"clipboard_write\",\"text\":\"来自旁路\"}}"
                    )
                    .ok();
                    stdout.flush().ok();
                }
                // `.push` 后缀：各推一帧整树 + 一帧补丁，内容带自身插件 id，
                // 供「两个 sidecar 同时推流、队列按插件隔离」的测试断言归属。
                if plugin_id.ends_with(".push") {
                    writeln!(
                        stdout,
                        "{{\"type\":\"view_replaced\",\"view\":{{\"type\":\"empty\",\"title\":\"推流自 {plugin_id}\"}}}}"
                    )
                    .ok();
                    writeln!(
                        stdout,
                        "{{\"type\":\"view_patched\",\"ops\":[{{\"op\":\"append_text\",\"id\":\"log-view\",\"delta\":\"{plugin_id}\"}}]}}"
                    )
                    .ok();
                    stdout.flush().ok();
                }
            }
            "render" => {
                // `.stale` + 一次性标记：第一次 render 故意不回应答，只推一帧
                // 旧视图与终端字节，模拟「重启时仍有在途请求」的进程。
                if plugin_id.ends_with(".stale") && take_stale_marker() {
                    writeln!(
                        stdout,
                        "{{\"type\":\"view_patched\",\"ops\":[{{\"op\":\"append_text\",\"id\":\"log-view\",\"delta\":\"stale\"}}]}}"
                    )
                    .ok();
                    writeln!(
                        stdout,
                        "{{\"type\":\"terminal_output\",\"pane_id\":\"pane\",\"bytes\":[115,116,97,108,101]}}"
                    )
                    .ok();
                    stdout.flush().ok();
                    continue;
                }
                if plugin_id.ends_with(".crash") {
                    std::process::exit(1);
                }
                if plugin_id.ends_with(".silent") {
                    continue;
                }
                respond(
                    &mut stdout,
                    request_id,
                    true,
                    Some("{\"type\":\"empty\",\"title\":\"sidecar ok\"}"),
                    None,
                );
                if plugin_id.ends_with(".pick") {
                    writeln!(
                        stdout,
                        "{{\"type\":\"pick_path\",\"request_id\":900,\"mode\":\"directory\",\"title\":\"选择目录\"}}"
                    )
                    .ok();
                    stdout.flush().ok();
                }
                // 主动推流：一个补丁 + 一条通知。
                writeln!(
                    stdout,
                    "{{\"type\":\"view_patched\",\"ops\":[{{\"op\":\"append_text\",\"id\":\"log-view\",\"delta\":\"tick\"}}]}}"
                )
                .ok();
                writeln!(
                    stdout,
                    "{{\"type\":\"notification\",\"title\":\"来自旁路\",\"body\":\"hello\",\"silent\":false}}"
                )
                .ok();
                stdout.flush().ok();
            }
            "dispatch" => {
                if plugin_id.ends_with(".silent") {
                    continue;
                }
                // 落盘原始帧：测试据此断言窗口上下文是否随事件送达。
                record_frame(&line);
                respond(&mut stdout, request_id, true, None, None);
                // 回推一整棵树，验证 `view_replaced` 推流。
                writeln!(
                    stdout,
                    "{{\"type\":\"view_replaced\",\"view\":{{\"type\":\"empty\",\"title\":\"dispatch 之后\"}}}}"
                )
                .ok();
                stdout.flush().ok();
            }
            "settings_changed" => {
                if plugin_id.ends_with(".silent") {
                    continue;
                }
                respond(&mut stdout, request_id, true, None, None);
            }
            "terminal_input" => {
                let pane_id = field(&line, "pane_id").unwrap_or_default();
                let bytes = number_list(&line, "bytes");
                writeln!(
                    stdout,
                    "{{\"type\":\"terminal_output\",\"pane_id\":\"{pane_id}\",\"bytes\":[{bytes}]}}"
                )
                .ok();
                stdout.flush().ok();
            }
            "terminal_resize" => {
                let pane_id = field(&line, "pane_id").unwrap_or_default();
                let cols = number(&line, "cols").unwrap_or(0);
                let rows = number(&line, "rows").unwrap_or(0);
                let bytes: Vec<String> = format!("{cols}x{rows}")
                    .bytes()
                    .map(|byte| byte.to_string())
                    .collect();
                writeln!(
                    stdout,
                    "{{\"type\":\"terminal_output\",\"pane_id\":\"{pane_id}\",\"bytes\":[{}]}}",
                    bytes.join(",")
                )
                .ok();
                stdout.flush().ok();
            }
            "invoke" => {
                let method = field(&line, "method").unwrap_or_default();
                record_frame(&line);
                writeln!(
                    stdout,
                    "{{\"type\":\"response\",\"request_id\":{request_id},\"ok\":true,\"result\":{{\"echo\":\"{method}\"}}}}"
                )
                .ok();
                stdout.flush().ok();
            }
            "authorized_dirs_changed" => {
                record_frame(&line);
            }
            "host_action_result" => {
                record_frame(&line);
            }
            "stop" => {
                if let Some(config_dir) = std::env::var_os("MELODY_CONFIG_DIR") {
                    let path = std::path::PathBuf::from(config_dir).join("mock-stopped.marker");
                    std::fs::write(path, b"stopped").ok();
                }
                respond(&mut stdout, request_id, true, None, None);
            }
            "shutdown" => break,
            _ => {}
        }
    }
}

/// 消费一次性标记 `<MELODY_CONFIG_DIR>/mock-stale-once`（存在即删除并返回 true）。
fn take_stale_marker() -> bool {
    let Some(config_dir) = std::env::var_os("MELODY_CONFIG_DIR") else {
        return false;
    };
    let path = std::path::PathBuf::from(config_dir).join("mock-stale-once");
    if !path.is_file() {
        return false;
    }
    std::fs::remove_file(&path).ok();
    true
}

/// 读取 `<MELODY_CONFIG_DIR>/mock-protocol` 里的协议版本覆盖值。
fn protocol_override() -> Option<u32> {
    let config_dir = std::env::var_os("MELODY_CONFIG_DIR")?;
    let text = std::fs::read_to_string(std::path::PathBuf::from(config_dir).join("mock-protocol"))
        .ok()?;
    text.trim().parse().ok()
}

/// 把收到的帧追加到 `<MELODY_CONFIG_DIR>/mock-frames.log`（供测试断言）。
fn record_frame(line: &str) {
    let Some(config_dir) = std::env::var_os("MELODY_CONFIG_DIR") else {
        return;
    };
    let path = std::path::PathBuf::from(config_dir).join("mock-frames.log");
    let mut existing = std::fs::read_to_string(&path).unwrap_or_default();
    existing.push_str(line.trim());
    existing.push('\n');
    std::fs::write(path, existing).ok();
}

/// 把注入的环境变量与 `start` 原始帧落盘（测试据此断言握手内容）。
fn dump_start(start_line: &str) {
    let Some(config_dir) = std::env::var_os("MELODY_CONFIG_DIR") else {
        return;
    };
    let mut text = String::new();
    for key in [
        "MELODY_PLUGIN_ID",
        "MELODY_CONFIG_DIR",
        "MELODY_PLUGIN_DIR",
        "MELODY_AUTHORIZED_DIRS",
        "MELODY_PROTOCOL_VERSION",
    ] {
        text.push_str(key);
        text.push('=');
        text.push_str(&std::env::var(key).unwrap_or_default());
        text.push('\n');
    }
    text.push_str("START_FRAME=");
    text.push_str(start_line.trim());
    text.push('\n');
    let path = std::path::PathBuf::from(config_dir).join("mock-start.env");
    std::fs::write(path, text).ok();
}

fn respond(
    stdout: &mut std::io::Stdout,
    request_id: u64,
    ok: bool,
    view: Option<&str>,
    error: Option<&str>,
) {
    let mut text = format!("{{\"type\":\"response\",\"request_id\":{request_id},\"ok\":{ok}");
    if let Some(view) = view {
        text.push_str(",\"view\":");
        text.push_str(view);
    }
    if let Some(error) = error {
        text.push_str(",\"error\":\"");
        text.push_str(error);
        text.push('"');
    }
    text.push('}');
    writeln!(stdout, "{text}").ok();
    stdout.flush().ok();
}

/// 取 `"key":"value"` 里的 `value`（帧里没有转义字符，够用即可）。
fn field(line: &str, key: &str) -> Option<String> {
    let pattern = format!("\"{key}\":\"");
    let start = line.find(&pattern)? + pattern.len();
    let rest = &line[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// 取 `"key":123` 里的数字。
fn number(line: &str, key: &str) -> Option<u64> {
    let pattern = format!("\"{key}\":");
    let start = line.find(&pattern)? + pattern.len();
    let digits: String = line[start..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// 取 `"request_id":123`（帧里一定带）。
fn request_id(line: &str) -> u64 {
    number(line, "request_id").unwrap_or(0)
}

/// 取 `"key":[1,2,3]` 并格式化成 JSON 数字列表。
fn number_list(line: &str, key: &str) -> String {
    let pattern = format!("\"{key}\":[");
    let Some(start) = line.find(&pattern).map(|index| index + pattern.len()) else {
        return String::new();
    };
    let rest = &line[start..];
    let Some(end) = rest.find(']') else {
        return String::new();
    };
    rest[..end]
        .split(',')
        .filter_map(|part| part.trim().parse::<u8>().ok())
        .map(|byte| byte.to_string())
        .collect::<Vec<_>>()
        .join(",")
}
