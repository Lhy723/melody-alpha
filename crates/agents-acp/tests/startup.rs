//! 握手失败的可诊断性：子进程早退、非 ACP 垃圾输出、超时都要带着现场证据回来。
//!
//! 回归的是 M1 实机反馈的那句「Agent 启动超时 (60s)」：只有结论、没有原因，
//! 用户和开发者都无从下手。这里用真的子进程（`sh` / `cmd`）验证错误里带上了
//! 命令、退出码、stderr 末尾与可操作建议。

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::{collections::BTreeMap, path::Path, time::Duration};

use agents_acp::{AcpClient, AcpError, AgentPreset, AuthorizedDirs, Distribution, SessionConfig};
use support::TempDir;

fn preset(command: &str, args: &[String]) -> AgentPreset {
    AgentPreset {
        id: "broken".to_string(),
        name: "Broken Agent".to_string(),
        description: "测试用：一个不会说 ACP 的命令".to_string(),
        command: command.to_string(),
        args: args.to_vec(),
        env: BTreeMap::new(),
        distribution: Distribution::binary(command),
        website: String::new(),
        docs_url: String::new(),
    }
}

fn config(dir: &Path, command: &str, args: &[String]) -> SessionConfig {
    SessionConfig::new(preset(command, args), dir)
        .with_config_dir(dir.join("config"))
        .with_authorized_dirs(AuthorizedDirs::new([dir]))
        .with_handshake_timeout(Duration::from_secs(5))
}

/// 用系统 shell 跑一段脚本（两端平台的写法不同）。
fn shell(script: &str) -> (String, Vec<String>) {
    #[cfg(unix)]
    {
        ("sh".to_string(), vec!["-c".to_string(), script.to_string()])
    }
    #[cfg(windows)]
    {
        (
            "cmd".to_string(),
            vec!["/C".to_string(), script.to_string()],
        )
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn early_exit_reports_exit_code_stderr_and_hint() {
    let dir = TempDir::new("early-exit").unwrap();
    #[cfg(unix)]
    let script = "echo 'boom: no api key configured' >&2; exit 3";
    #[cfg(windows)]
    let script = "echo boom: no api key configured 1>&2 & exit 3";
    let (command, args) = shell(script);
    let error = match AcpClient::spawn(config(dir.path(), &command, &args)).await {
        Ok(_) => panic!("命令直接退出，握手不可能成功"),
        Err(error) => error,
    };

    assert!(error.is_fatal(), "启动失败应是致命错误：{error}");
    let AcpError::Startup(failure) = &error else {
        panic!("期望 Startup 错误，实际：{error}");
    };
    assert_eq!(failure.exit.as_deref(), Some("退出码 3"));
    // 命令原文要带上（含引号转义），用户才能照着重跑一遍定位。
    assert!(failure.command.starts_with(&command), "{}", failure.command);
    assert!(failure.command.contains("exit 3"), "{}", failure.command);
    let text = error.to_string();
    assert!(text.contains("boom: no api key configured"), "{text}");
    assert!(text.contains("退出码 3"), "{text}");
    // stderr 里有登录失败的线索：建议要指向登录，而不是泛泛的「换一个 Agent」。
    assert!(failure.hint().contains("登录"), "{}", failure.hint());
}

#[tokio::test(flavor = "multi_thread")]
async fn interactive_cli_output_is_reported_as_non_acp_noise() {
    let dir = TempDir::new("noise").unwrap();
    // 交互式 CLI 的典型行为：往 stdout 打一屏欢迎语然后退出。
    #[cfg(unix)]
    let script = "printf 'welcome to the interactive TUI\\n'; exit 0";
    #[cfg(windows)]
    let script = "echo welcome to the interactive TUI & exit 0";
    let (command, args) = shell(script);
    let error = match AcpClient::spawn(config(dir.path(), &command, &args)).await {
        Ok(_) => panic!("没有 JSON-RPC 帧，握手不可能成功"),
        Err(error) => error,
    };

    let AcpError::Startup(failure) = &error else {
        panic!("期望 Startup 错误，实际：{error}");
    };
    assert!(failure
        .stdout_noise
        .iter()
        .any(|line| line.contains("welcome to the interactive TUI")));
    let text = error.to_string();
    assert!(text.contains("非 ACP 输出"), "{text}");
    assert!(
        failure.hint().contains("TUI") || failure.hint().contains("ACP"),
        "{}",
        failure.hint()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn handshake_timeout_still_carries_command_and_advice() {
    let dir = TempDir::new("timeout").unwrap();
    #[cfg(unix)]
    let script = "sleep 30";
    #[cfg(windows)]
    let script = "ping -n 30 127.0.0.1 > nul";
    let (command, args) = shell(script);
    let error = match AcpClient::spawn(
        config(dir.path(), &command, &args).with_handshake_timeout(Duration::from_millis(300)),
    )
    .await
    {
        Ok(_) => panic!("从不回应，握手必须超时"),
        Err(error) => error,
    };

    let AcpError::Startup(failure) = &error else {
        panic!("期望 Startup 错误，实际：{error}");
    };
    let text = error.to_string();
    assert!(text.contains("超时"), "{text}");
    assert!(text.contains(&failure.command), "{text}");
    assert!(text.contains("建议："), "{text}");
}
