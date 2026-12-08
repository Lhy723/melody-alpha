//! 透明 stdio ↔ 回环 TCP 转发器。
//!
//! 只从环境变量读取连接参数：token 绝不能出现在 argv（进程列表对同机用户可见）。

use std::env;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::{process, thread};

fn main() -> ExitCode {
    let endpoint = env::var("MELODY_MCP_ENDPOINT").unwrap_or_default();
    let token = env::var("MELODY_MCP_TOKEN").unwrap_or_default();
    let session = env::var("MELODY_MCP_SESSION").unwrap_or_default();
    if endpoint.is_empty() || token.is_empty() || session.is_empty() {
        eprintln!(
            "melody-mcp-bridge: 缺少 MELODY_MCP_ENDPOINT / MELODY_MCP_TOKEN / MELODY_MCP_SESSION"
        );
        return ExitCode::from(2);
    }
    let stream = match TcpStream::connect(&endpoint) {
        Ok(stream) => stream,
        Err(error) => {
            eprintln!("melody-mcp-bridge: 连接 {endpoint} 失败：{error}");
            return ExitCode::FAILURE;
        }
    };
    let _ = stream.set_nodelay(true);
    let mut writer = match stream.try_clone() {
        Ok(clone) => clone,
        Err(error) => {
            eprintln!("melody-mcp-bridge: 复制连接失败：{error}");
            return ExitCode::FAILURE;
        }
    };
    let auth = format!(
        "{{\"type\":\"auth\",\"token\":{},\"session\":{}}}\n",
        json_string(&token),
        json_string(&session)
    );
    if let Err(error) = writer
        .write_all(auth.as_bytes())
        .and_then(|()| writer.flush())
    {
        eprintln!("melody-mcp-bridge: 发送鉴权帧失败：{error}");
        return ExitCode::FAILURE;
    }
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(0) => {
            eprintln!("melody-mcp-bridge: 宿主在鉴权前关闭连接");
            return ExitCode::FAILURE;
        }
        Ok(_) if line.contains("melody/auth/ok") => {}
        Ok(_) => {
            eprintln!("melody-mcp-bridge: 鉴权失败");
            return ExitCode::FAILURE;
        }
        Err(error) => {
            eprintln!("melody-mcp-bridge: 读取鉴权结果失败：{error}");
            return ExitCode::FAILURE;
        }
    }
    let done = Arc::new(AtomicBool::new(false));
    let remote_done = Arc::clone(&done);
    thread::Builder::new()
        .name("melody-mcp-stdout".to_string())
        .spawn(move || {
            let stdout = std::io::stdout();
            let mut stdout = stdout.lock();
            for line in reader.lines() {
                match line {
                    Ok(line) => {
                        if writeln!(stdout, "{line}").is_err() {
                            break;
                        }
                        if stdout.flush().is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            remote_done.store(true, Ordering::SeqCst);
            // stdin 可能仍阻塞在终端上；远端关闭意味着宿主已结束，直接退出不留孤儿。
            process::exit(0);
        })
        .ok();
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        match line {
            Ok(line) => {
                if done.load(Ordering::SeqCst) {
                    break;
                }
                if writeln!(writer, "{line}")
                    .and_then(|()| writer.flush())
                    .is_err()
                {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let _ = writer.shutdown(std::net::Shutdown::Write);
    ExitCode::SUCCESS
}

fn json_string(value: &str) -> String {
    let mut output = String::with_capacity(value.len() + 2);
    output.push('"');
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            character if character.is_control() => {
                output.push_str(&format!("\\u{:04x}", character as u32));
            }
            character => output.push(character),
        }
    }
    output.push('"');
    output
}
