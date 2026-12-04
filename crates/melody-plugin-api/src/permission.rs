//! 权限声明与能力总线白名单。
//!
//! `plugin.toml` 的 `[permissions]` 段直接映射为 [`PermissionSpec`]。
//! 所有权限默认关闭（最小权限原则）：插件必须显式声明，宿主再在插件管理页
//! 向用户展示并获得确认。

use serde::{Deserialize, Serialize};

use crate::manifest::is_valid_bus_rule;

/// 一个插件的权限声明。
///
/// 字段名即 `plugin.toml` 的键名，不要随意改名。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PermissionSpec {
    /// 允许读取用户授权目录内的文件。
    pub fs_read: bool,
    /// 允许写入用户授权目录内的文件。
    pub fs_write: bool,
    /// 允许访问的 HTTP 域名白名单（`example.com` / `*.example.com`）。
    pub http_domains: Vec<String>,
    /// 允许使用宿主提供的键值存储。
    pub kv: bool,
    /// 允许发送系统通知。
    pub notifications: bool,
    /// 允许执行受控子进程。
    pub process_exec: bool,
    /// 允许申请伪终端（交互式 shell / REPL）。
    pub pty: bool,
    /// 允许注册开机自启的后台守护进程。
    pub background_daemon: bool,
    /// 允许监听本地端口（HTTP / WebSocket 服务）。
    pub local_server: bool,
    /// 允许通过宿主驱动系统自动化（AppleScript / 无障碍接口等）。
    pub os_automation: bool,
    /// 允许通过能力总线调用的目标白名单。
    ///
    /// 支持四种写法：
    /// - `"*"`：调用任意插件的任意能力；
    /// - `"melody.notes"`：调用该插件的全部能力；
    /// - `"melody.notes::notes.search"`：只允许一个具体能力；
    /// - `"melody.notes::*"`：等价于只写插件 id，显式表达「该插件全部能力」。
    pub bus_invoke: Vec<String>,
}

impl PermissionSpec {
    /// 调用方是否被允许调用 `target_plugin` 的 `method`。
    pub fn allows_bus_target(&self, target_plugin: &str, method: &str) -> bool {
        self.bus_invoke
            .iter()
            .any(|rule| bus_rule_matches(rule, target_plugin, method))
    }

    /// 是否允许调用任意插件（`"*"`）。
    ///
    /// 宿主自身（`HOST_CALLER_ID`）不受白名单约束，此方法只用于插件侧提示。
    pub fn allows_any_bus_target(&self) -> bool {
        self.bus_invoke.iter().any(|rule| rule == "*")
    }

    /// 校验权限声明本身是否合法。
    ///
    /// 返回 `Err(reason)`，由清单校验统一包装成 [`crate::ManifestError`]。
    pub fn validate(&self) -> Result<(), String> {
        if self.http_domains.len() > 64 {
            return Err("http_domains 数量超过上限 64".to_string());
        }
        for domain in &self.http_domains {
            if !is_valid_http_domain(domain) {
                return Err(format!("HTTP 域名非法：`{domain}`"));
            }
        }
        if self.bus_invoke.len() > 64 {
            return Err("bus_invoke 数量超过上限 64".to_string());
        }
        for rule in &self.bus_invoke {
            if !is_valid_bus_rule(rule) {
                return Err(format!("bus_invoke 条目非法：`{rule}`"));
            }
        }
        Ok(())
    }
}

/// 单条总线白名单规则是否命中目标能力。
pub fn bus_rule_matches(rule: &str, target_plugin: &str, method: &str) -> bool {
    if rule == "*" || rule == target_plugin {
        return true;
    }
    let Some((rule_plugin, rule_method)) = rule.split_once("::") else {
        return false;
    };
    if rule_plugin != target_plugin {
        return false;
    }
    rule_method == "*" || rule_method == method
}

/// HTTP 域名白名单条目是否合法。
///
/// 只接受裸域名（可带端口）与 `*.` 前缀通配；拒绝协议、路径、空白与端口区间的
/// 非数字字符，避免插件用 `https://evil.com` 这类值绕过宿主的域名比对。
pub fn is_valid_http_domain(domain: &str) -> bool {
    if domain.is_empty() || domain.len() > 253 || domain.contains(char::is_whitespace) {
        return false;
    }
    if domain.contains("://") || domain.contains('/') || domain.contains('\\') {
        return false;
    }
    let host = domain.strip_prefix("*.").unwrap_or(domain);
    if host.is_empty() || host.starts_with('.') || host.ends_with('.') {
        return false;
    }
    let host = match host.split_once(':') {
        Some((host, port)) => {
            if port.is_empty() || port.len() > 5 || !port.chars().all(|c| c.is_ascii_digit()) {
                return false;
            }
            host
        }
        None => host,
    };
    if host.is_empty() {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{is_valid_bus_rule, PluginManifest};

    #[test]
    fn default_permissions_are_deny_all() {
        let permissions = PermissionSpec::default();
        assert!(!permissions.fs_read);
        assert!(!permissions.fs_write);
        assert!(!permissions.kv);
        assert!(!permissions.notifications);
        assert!(!permissions.process_exec);
        // v3 新增的四项权限同样默认关闭。
        assert!(!permissions.pty);
        assert!(!permissions.background_daemon);
        assert!(!permissions.local_server);
        assert!(!permissions.os_automation);
        assert!(permissions.http_domains.is_empty());
        assert!(permissions.bus_invoke.is_empty());
        assert!(!permissions.allows_bus_target("melody.notes", "notes.search"));
        assert!(!permissions.allows_any_bus_target());
    }

    #[test]
    fn bus_whitelist_supports_wildcards_plugins_and_exact_methods() {
        let wildcard = PermissionSpec {
            bus_invoke: vec!["*".to_string()],
            ..PermissionSpec::default()
        };
        assert!(wildcard.allows_bus_target("melody.notes", "notes.search"));
        assert!(wildcard.allows_bus_target("melody.assistant", "assistant.chat"));

        let per_plugin = PermissionSpec {
            bus_invoke: vec!["melody.notes".to_string(), "melody.notes::*".to_string()],
            ..PermissionSpec::default()
        };
        assert!(per_plugin.allows_bus_target("melody.notes", "notes.search"));
        assert!(!per_plugin.allows_bus_target("melody.assistant", "assistant.chat"));

        let exact = PermissionSpec {
            bus_invoke: vec!["melody.notes::notes.search".to_string()],
            ..PermissionSpec::default()
        };
        assert!(exact.allows_bus_target("melody.notes", "notes.search"));
        assert!(!exact.allows_bus_target("melody.notes", "notes.create"));
        assert!(!exact.allows_bus_target("melody.other", "notes.search"));
    }

    #[test]
    fn bus_rules_are_validated() {
        assert!(is_valid_bus_rule("*"));
        assert!(is_valid_bus_rule("melody.notes"));
        assert!(is_valid_bus_rule("melody.notes::*"));
        assert!(is_valid_bus_rule("melody.notes::notes.search"));
        assert!(!is_valid_bus_rule(""));
        assert!(!is_valid_bus_rule("Melody.Notes"));
        assert!(!is_valid_bus_rule("../evil"));
        assert!(!is_valid_bus_rule("melody.notes::"));
        assert!(!is_valid_bus_rule("melody.notes::bad method"));
        assert!(!is_valid_bus_rule("melody.notes::a::b"));
    }

    #[test]
    fn http_domains_reject_scheme_paths_and_bad_labels() {
        for ok in [
            "example.com",
            "api.example.com",
            "*.example.com",
            "localhost",
            "127.0.0.1",
            "example.com:8443",
        ] {
            assert!(is_valid_http_domain(ok), "必须接受：{ok}");
        }
        for bad in [
            "",
            "https://example.com",
            "example.com/path",
            "bad host.com",
            "example..com",
            "-example.com",
            "example-.com",
            "example.com:",
            "*.example.com:abc",
            "evil.com\\nheader: x",
        ] {
            assert!(!is_valid_http_domain(bad), "必须拒绝：{bad}");
        }
    }

    #[test]
    fn permission_section_is_parsed_from_manifest() -> Result<(), Box<dyn std::error::Error>> {
        let manifest = PluginManifest::from_toml(
            r#"
id = "melody.notes"
name = "本地文档库"
entry = "plugin.wasm"

[navigation]
label = "文档库"

[permissions]
fs_read = true
http_domains = ["api.example.com"]
kv = true
bus_invoke = ["melody.assistant::assistant.chat"]
"#,
        )?;
        assert!(manifest.permissions.fs_read);
        assert!(!manifest.permissions.fs_write);
        assert!(manifest.permissions.kv);
        assert_eq!(manifest.permissions.http_domains, vec!["api.example.com"]);
        assert!(manifest
            .permissions
            .allows_bus_target("melody.assistant", "assistant.chat"));
        assert!(!manifest
            .permissions
            .allows_bus_target("melody.assistant", "assistant.other"));
        Ok(())
    }

    #[test]
    fn v3_permissions_roundtrip_in_toml_and_json() -> Result<(), Box<dyn std::error::Error>> {
        let manifest = PluginManifest::from_toml(
            r#"
id = "melody.shell"
name = "命令面板"
entry = "plugin.wasm"

[navigation]
label = "命令"

[permissions]
process_exec = true
pty = true
background_daemon = true
local_server = true
os_automation = true
"#,
        )?;
        assert!(manifest.permissions.process_exec);
        assert!(manifest.permissions.pty);
        assert!(manifest.permissions.background_daemon);
        assert!(manifest.permissions.local_server);
        assert!(manifest.permissions.os_automation);

        // TOML 往返。
        let encoded = manifest.to_toml()?;
        assert!(encoded.contains("pty = true"));
        assert!(encoded.contains("os_automation = true"));
        assert_eq!(PluginManifest::from_toml(&encoded)?, manifest);

        // JSON 往返。
        let json = serde_json::to_string(&manifest)?;
        assert!(json.contains("\"background_daemon\":true"));
        let decoded: PluginManifest = serde_json::from_str(&json)?;
        assert_eq!(decoded, manifest);
        Ok(())
    }

    #[test]
    fn legacy_permissions_without_v3_flags_stay_false() -> Result<(), Box<dyn std::error::Error>> {
        let manifest = PluginManifest::from_toml(
            r#"
id = "melody.legacy"
name = "旧插件"

[navigation]
label = "旧"

[permissions]
fs_read = true
"#,
        )?;
        assert!(manifest.permissions.fs_read);
        assert!(!manifest.permissions.pty);
        assert!(!manifest.permissions.background_daemon);
        assert!(!manifest.permissions.local_server);
        assert!(!manifest.permissions.os_automation);

        // 旧 JSON 只写部分字段时同样按 `serde(default)` 补全。
        let legacy: PermissionSpec = serde_json::from_str(r#"{"fs_read":true}"#)?;
        assert!(legacy.fs_read);
        assert!(!legacy.pty);
        Ok(())
    }
}
