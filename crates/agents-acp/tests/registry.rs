//! Agent 预设注册表测试。

use std::error::Error;

use agents_acp::{AgentRegistry, CustomAgentSpec, Distribution, DistributionKind};

type TestResult = Result<(), Box<dyn Error>>;

#[test]
fn builtin_registry_covers_twenty_presets_with_unique_ids() -> TestResult {
    let registry = AgentRegistry::builtin();
    assert!(
        registry.len() >= 20,
        "预设必须 ≥20 个，实际 {}",
        registry.len()
    );
    let mut ids = std::collections::HashSet::new();
    for preset in registry.list() {
        assert!(ids.insert(preset.id.clone()), "id 重复：{}", preset.id);
        assert!(!preset.name.trim().is_empty());
        assert!(!preset.description.trim().is_empty());
        assert!(
            !preset.launch_command().program.trim().is_empty(),
            "{} 没有启动命令",
            preset.id
        );
        assert!(!preset.website.trim().is_empty(), "{} 缺少官网", preset.id);
        assert!(!preset.docs_url.trim().is_empty(), "{} 缺少文档", preset.id);
    }
    Ok(())
}

#[test]
fn presets_cover_all_distribution_kinds() -> TestResult {
    let registry = AgentRegistry::builtin();
    let kinds: std::collections::HashSet<DistributionKind> = registry
        .list()
        .iter()
        .map(|preset| preset.distribution.kind)
        .collect();
    assert!(kinds.contains(&DistributionKind::Npx));
    assert!(kinds.contains(&DistributionKind::Uvx));
    assert!(kinds.contains(&DistributionKind::Binary));
    Ok(())
}

#[test]
fn commands_are_not_reskinned() -> TestResult {
    let registry = AgentRegistry::builtin();
    let mut signatures = std::collections::HashSet::new();
    for preset in registry.list() {
        let command = preset.launch_command();
        let signature = format!("{} {:?}", command.program, command.args);
        assert!(
            signatures.insert(signature.clone()),
            "两条预设定命令行完全相同：{signature}"
        );
    }
    Ok(())
}

#[test]
fn resolves_ids_case_insensitively_and_reports_unknown() -> TestResult {
    let registry = AgentRegistry::builtin();
    assert!(registry.resolve("claude-code").is_some());
    assert!(registry.resolve("Claude-Code").is_some());
    assert!(registry.resolve("  claude-code  ").is_some());
    assert!(registry.resolve("no-such-agent").is_none());
    assert!(registry.require("no-such-agent").is_err());
    Ok(())
}

#[test]
fn custom_agent_overrides_and_can_be_removed() -> TestResult {
    let mut registry = AgentRegistry::builtin();
    let before = registry.len();
    let spec = CustomAgentSpec {
        id: "claude-code".to_string(),
        name: "内网 Claude".to_string(),
        description: "公司代理".to_string(),
        command: "/opt/claude/claude-acp".to_string(),
        args: vec!["--profile".to_string(), "corp".to_string()],
        ..CustomAgentSpec::default()
    };
    let preset = registry.register_custom(spec)?;
    assert_eq!(preset.command, "/opt/claude/claude-acp");
    assert_eq!(registry.len(), before, "覆写不应新增条目");

    let launch = registry.require("claude-code")?.launch_command();
    assert_eq!(launch.program, "/opt/claude/claude-acp");
    assert_eq!(launch.args, vec!["--profile", "corp"]);

    assert!(registry.remove("claude-code"));
    assert!(registry.resolve("claude-code").is_none());
    assert!(!registry.remove("claude-code"));
    Ok(())
}

#[test]
fn custom_agent_json_roundtrip_ignores_unknown_fields() -> TestResult {
    let value = serde_json::json!({
        "id": "corp-agent",
        "name": "公司 Agent",
        "command": "corp-acp",
        "args": ["--acp"],
        "env": { "CORP_TOKEN": "x" },
        "distribution": { "type": "npx", "package": "@corp/agent", "unknown": 1 },
        "future_field": { "nested": true }
    });
    let spec = CustomAgentSpec::from_json(&value)?;
    let preset = spec.into_preset()?;
    assert_eq!(preset.id, "corp-agent");
    assert_eq!(preset.env.get("CORP_TOKEN").map(String::as_str), Some("x"));
    assert_eq!(preset.distribution.kind, DistributionKind::Npx);
    assert_eq!(preset.distribution.package, "@corp/agent");
    Ok(())
}

#[test]
fn custom_agent_without_command_or_distribution_is_rejected() -> TestResult {
    let spec = CustomAgentSpec {
        id: "empty".to_string(),
        name: "空".to_string(),
        ..CustomAgentSpec::default()
    };
    assert!(spec.into_preset().is_err());

    let bad_id = CustomAgentSpec {
        id: "Bad ID".to_string(),
        name: "x".to_string(),
        command: "x".to_string(),
        ..CustomAgentSpec::default()
    };
    assert!(bad_id.into_preset().is_err());
    Ok(())
}

#[test]
fn distribution_json_variants_parse() -> TestResult {
    let npx = Distribution::from_json(&serde_json::json!({
        "distribution": { "type": "npx", "package": "@zed-industries/codex-acp", "version": "0.2.0" }
    }))?;
    assert_eq!(npx.kind, DistributionKind::Npx);
    assert_eq!(
        npx.launch_command().args,
        vec!["-y", "@zed-industries/codex-acp@0.2.0"]
    );

    let uvx = Distribution::from_json(&serde_json::json!({
        "type": "uvx", "package": "openhands-ai", "args": ["--from", "openhands-ai"]
    }))?;
    assert_eq!(uvx.kind, DistributionKind::Uvx);
    assert_eq!(uvx.launch_command().program, "uvx");

    let binary = Distribution::from_json(&serde_json::json!({
        "distribution": { "type": "binary", "package": "gemini" }
    }))?;
    assert_eq!(binary.launch_command().program, "gemini");

    assert!(
        Distribution::from_json(&serde_json::json!({ "type": "apt", "package": "x" })).is_err()
    );
    assert!(Distribution::from_json(&serde_json::json!({ "type": "npx" })).is_err());
    Ok(())
}

#[test]
fn install_hint_mentions_the_package() -> TestResult {
    let registry = AgentRegistry::builtin();
    let preset = registry.require("claude-code")?;
    let hint = preset.install_hint();
    assert!(hint.contains("npx"));
    assert!(hint.contains("claude-agent-acp"));
    Ok(())
}

#[test]
fn managed_install_needs_pinned_npx_with_bin() -> TestResult {
    let registry = AgentRegistry::builtin();
    let pinned = registry.require("claude-code")?;
    let root = std::path::Path::new("/tmp/melody-managed-check");
    assert_eq!(
        pinned.managed_install_dir(root),
        Some(root.join("claude-code").join("0.117.0"))
    );
    assert_eq!(
        pinned.managed_install_dir_for(root, "0.10.0"),
        Some(root.join("claude-code").join("0.10.0"))
    );
    // 没有完整安装时解析不到可执行文件。
    assert_eq!(pinned.managed_bin(root), None);

    // 没有 pin / bin / 显式 command 的预设不能受管安装。
    let mut unpinned = pinned.clone();
    unpinned.distribution.version = None;
    assert_eq!(unpinned.managed_install_dir(root), None);
    let mut explicit = pinned.clone();
    explicit.command = "npx".to_string();
    assert_eq!(explicit.managed_install_dir(root), None);
    Ok(())
}

#[test]
fn managed_launch_rewrites_command_only_when_bin_exists() -> TestResult {
    let registry = AgentRegistry::builtin();
    let preset = registry.require("claude-code")?;
    let root = std::env::temp_dir().join(format!(
        "melody-managed-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));

    // 没装：保持 npx 推导。
    assert_eq!(preset.clone().with_managed_launch(&root), preset.clone());
    assert_eq!(preset.managed_version(&root), None);

    let dir = preset
        .managed_install_dir(&root)
        .ok_or("受管安装目录缺失")?;
    let bin = dir
        .join("node_modules")
        .join(".bin")
        .join(if cfg!(windows) {
            "claude-agent-acp.cmd"
        } else {
            "claude-agent-acp"
        });
    std::fs::create_dir_all(bin.parent().ok_or("bin 目录缺失")?)?;
    std::fs::write(&bin, b"#!/bin/sh\n")?;

    let launched = preset.clone().with_managed_launch(&root);
    assert_eq!(launched.command, bin.to_string_lossy());
    assert_eq!(launched.launch_command().program, bin.to_string_lossy());
    assert_eq!(
        launched.env.get("MELODY_MANAGED_AGENT").map(String::as_str),
        Some("1")
    );
    assert_eq!(preset.managed_version(&root), Some("0.117.0".to_string()));

    std::fs::remove_dir_all(&root)?;
    Ok(())
}

#[test]
fn managed_versions_resolve_highest_numeric_version() -> TestResult {
    let registry = AgentRegistry::builtin();
    let preset = registry.require("claude-code")?;
    let root = std::env::temp_dir().join(format!(
        "melody-managed-versions-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));

    // 0.9.0 与 0.10.0 完整安装，字符串排序会把 0.9.0 排后面。
    for version in ["0.9.0", "0.10.0"] {
        let dir = preset
            .managed_install_dir_for(&root, version)
            .ok_or("受管目录缺失")?;
        let bin = dir
            .join("node_modules")
            .join(".bin")
            .join(if cfg!(windows) {
                "claude-agent-acp.cmd"
            } else {
                "claude-agent-acp"
            });
        std::fs::create_dir_all(bin.parent().ok_or("bin 目录缺失")?)?;
        std::fs::write(&bin, b"#!/bin/sh\n")?;
    }
    // 只有目录、没有二进制的版本不算安装。
    std::fs::create_dir_all(root.join("claude-code").join("0.11.0"))?;

    assert_eq!(preset.managed_versions(&root), vec!["0.9.0", "0.10.0"]);
    assert_eq!(preset.managed_version(&root), Some("0.10.0".to_string()));
    let launched = preset.clone().with_managed_launch(&root);
    let expected = root
        .join("claude-code")
        .join("0.10.0")
        .join("node_modules")
        .join(".bin")
        .join(if cfg!(windows) {
            "claude-agent-acp.cmd"
        } else {
            "claude-agent-acp"
        });
    assert_eq!(launched.command, expected.to_string_lossy());

    std::fs::remove_dir_all(&root)?;
    Ok(())
}

#[test]
fn version_compare_orders_numerically_and_prefers_release() {
    assert!(agents_acp::version_is_newer("0.10.0", "0.9.0"));
    assert!(!agents_acp::version_is_newer("0.9.0", "0.10.0"));
    assert!(!agents_acp::version_is_newer("1.2.3", "1.2.3"));
    assert!(agents_acp::version_is_newer("1.2.3", "1.2.3-beta.1"));
    assert!(!agents_acp::version_is_newer("1.2.3-beta.1", "1.2.3"));
}
