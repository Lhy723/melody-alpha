//! 插件调用上下文：宿主通过 `plugin_alloc` 写入的调用信封。
//!
//! 宿主 → 插件的每次调用都带一份 JSON：
//!
//! ```json
//! {
//!   "version": 1,
//!   "plugin_id": "melody.notes",
//!   "kind": "dispatch",
//!   "settings": { "root": "/Users/me/notes" },
//!   "payload": { "event": { "type": "button_click", "id": "notes.create" } }
//! }
//! ```

use melody_plugin_api::{SettingValue, SettingsValues, UiEvent};

/// 一次调用的上下文快照。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Context {
    /// 插件 id（宿主注入，插件可以据此做日志）。
    pub plugin_id: String,
    /// 调用类型：`start` / `render` / `dispatch` / `settings_changed` / `invoke`。
    pub kind: String,
    /// 用户当前的设置快照（已按 Schema 归一化）。
    pub settings: SettingsValues,
    /// 调用负载（事件 / 能力参数等）。
    pub payload: serde_json::Value,
}

impl Context {
    /// 解析宿主写入的信封；格式非法时返回 `None`（插件不应该因此崩溃）。
    pub fn parse(json: &str) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_str(json).ok()?;
        let settings = value
            .get("settings")
            .and_then(|settings| serde_json::from_value(settings.clone()).ok())
            .unwrap_or_default();
        Some(Self {
            plugin_id: value
                .get("plugin_id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string(),
            kind: value
                .get("kind")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string(),
            settings,
            payload: value
                .get("payload")
                .cloned()
                .unwrap_or(serde_json::Value::Null),
        })
    }

    /// 读取一个文本类设置项（`Text` / `Secret` / `Select` / `Path`）。
    pub fn setting_text(&self, key: &str) -> String {
        self.settings
            .get(key)
            .and_then(SettingValue::as_text)
            .unwrap_or_default()
            .to_string()
    }

    /// 读取一个布尔设置项。
    pub fn setting_bool(&self, key: &str) -> bool {
        self.settings
            .get(key)
            .and_then(SettingValue::as_bool)
            .unwrap_or(false)
    }

    /// 读取一个数值设置项。
    pub fn setting_number(&self, key: &str) -> Option<f64> {
        self.settings.get(key).and_then(SettingValue::as_number)
    }

    /// 解析 `dispatch` 事件；不是事件调用或事件非法时返回 `None`。
    pub fn event(&self) -> Option<UiEvent> {
        let event = self.payload.get("event")?;
        serde_json::from_value(event.clone()).ok()
    }

    /// `plugin_invoke` 携带的方法名。
    pub fn method(&self) -> &str {
        self.payload
            .get("method")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
    }

    /// `plugin_invoke` 携带的参数。
    pub fn params(&self) -> &serde_json::Value {
        self.payload
            .get("params")
            .unwrap_or(&serde_json::Value::Null)
    }

    /// `plugin_invoke` 的调用方插件 id（宿主调用时为 `@host`）。
    pub fn caller(&self) -> &str {
        self.payload
            .get("caller")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::Context;

    #[test]
    fn envelope_roundtrips_through_the_host_shape() -> Result<(), Box<dyn std::error::Error>> {
        let json = serde_json::json!({
            "version": 1,
            "plugin_id": "melody.notes",
            "kind": "dispatch",
            "settings": { "root": "/tmp/notes", "show_graph": true },
            "payload": {
                "event": { "type": "button_click", "id": "notes.create" },
            },
        })
        .to_string();
        let context = Context::parse(&json).ok_or("上下文必须能解析")?;
        assert_eq!(context.plugin_id, "melody.notes");
        assert_eq!(context.kind, "dispatch");
        assert_eq!(context.setting_text("root"), "/tmp/notes");
        assert!(context.setting_bool("show_graph"));
        assert_eq!(
            context.event().map(|event| event.node_id().to_string()),
            Some("notes.create".to_string())
        );

        // 缺字段 / 非法 JSON 一律降级，不 panic。
        assert!(Context::parse("not json").is_none());
        let minimal = Context::parse(r#"{"kind":"render"}"#).unwrap_or_default();
        assert_eq!(minimal.kind, "render");
        assert!(minimal.settings.is_empty());
        assert!(minimal.event().is_none());
        assert_eq!(minimal.method(), "");
        assert_eq!(minimal.params(), &serde_json::Value::Null);
        Ok(())
    }

    #[test]
    fn invoke_context_exposes_method_params_and_caller() {
        let json = serde_json::json!({
            "version": 1,
            "plugin_id": "melody.notes",
            "kind": "invoke",
            "settings": {},
            "payload": { "method": "notes.search", "params": { "query": "rust" }, "caller": "@host" },
        })
        .to_string();
        let context = Context::parse(&json).unwrap_or_default();
        assert_eq!(context.method(), "notes.search");
        assert_eq!(context.params()["query"], "rust");
        assert_eq!(context.caller(), "@host");
    }
}
