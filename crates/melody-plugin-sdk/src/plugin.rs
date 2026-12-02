//! 插件与 SDK 之间的唯一 trait：插件只需要实现它，导出由 [`crate::export_plugin!`] 完成。

use melody_plugin_api::{UiEvent, ViewNode};
use serde_json::{json, Value};

use crate::context::Context;

/// 插件实现的能力调用错误。
///
/// 返回给调用方（可能是另一个插件）的标准形状：
/// `{"ok":false,"code":"…","error":"…"}`，与宿主信封保持一致。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityError {
    code: String,
    message: String,
}

impl CapabilityError {
    /// 构造一个错误。
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    /// 未知方法。
    pub fn unknown_method(method: &str) -> Self {
        Self::new("unknown_method", format!("插件不支持能力 `{method}`"))
    }

    /// 参数非法。
    pub fn bad_params(message: impl Into<String>) -> Self {
        Self::new("bad_params", message)
    }

    /// 由宿主能力失败透传（保留宿主的 `code`，便于调用方区分权限与 I/O 错误）。
    pub fn from_host(error: &crate::host::HostError) -> Self {
        Self::new(error.code(), error.message())
    }

    /// 错误码。
    pub fn code(&self) -> &str {
        &self.code
    }

    /// 错误文案。
    pub fn message(&self) -> &str {
        &self.message
    }

    /// 序列化成跨插件调用契约里的错误对象。
    pub fn to_json(&self) -> Value {
        json!({ "ok": false, "code": self.code, "error": self.message })
    }
}

impl std::fmt::Display for CapabilityError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}（{}）", self.message, self.code)
    }
}

impl std::error::Error for CapabilityError {}

/// 一个 Melody Alpha WASM 插件。
///
/// 生命周期与宿主 `PluginBackend` 一一对应：
///
/// | 宿主调用 | trait 方法 | 返回 |
/// | --- | --- | --- |
/// | `plugin_start` | [`Self::on_start`] | 无返回值 |
/// | `plugin_render` | [`Self::render`] | 视图树（必填） |
/// | `plugin_dispatch` | [`Self::dispatch`] | `Some(新视图)` 或 `None`（视图不变） |
/// | `plugin_settings_changed` | [`Self::on_settings_changed`] | 同上 |
/// | `plugin_invoke`（被其他插件 / 宿主调用） | [`Self::invoke`] | JSON 或 [`CapabilityError`] |
/// | `plugin_stop` | [`Self::on_stop`] | 无返回值 |
///
/// 插件类型还需要实现 `Default`：它是插件的初始状态，也是热重载后重新
/// `plugin_start` 的起点。`Default` 不作为 supertrait，是为了让 `dyn Plugin`
/// 能在 SDK 内部承载实例（`export_plugin!` 用 `Box<dyn Plugin>` 保存状态）。
pub trait Plugin: 'static {
    /// 插件启动（实例创建后第一次调用）。
    fn on_start(&mut self, _context: &Context) {}

    /// 渲染当前界面。
    fn render(&mut self, context: &Context) -> ViewNode;

    /// 处理一次 UI 事件。
    fn dispatch(&mut self, _context: &Context, _event: &UiEvent) -> Option<ViewNode> {
        None
    }

    /// 用户在设置页改了插件设置（宿主已原子落盘后再推送）。
    fn on_settings_changed(&mut self, _context: &Context) -> Option<ViewNode> {
        None
    }

    /// 被能力总线调用（`host:bus` 的接收侧）。
    fn invoke(
        &mut self,
        _context: &Context,
        method: &str,
        _params: &Value,
    ) -> Result<Value, CapabilityError> {
        Err(CapabilityError::unknown_method(method))
    }

    /// 插件停机（宿主停用 / 热重载前）。
    fn on_stop(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::{CapabilityError, Plugin};
    use crate::context::Context;
    use melody_plugin_api::ViewNode;
    use serde_json::Value;

    #[derive(Default)]
    struct Echo;

    impl Plugin for Echo {
        fn render(&mut self, _context: &Context) -> ViewNode {
            ViewNode::text("echo")
        }
    }

    #[test]
    fn default_impls_are_safe_and_inert() {
        let context = Context::default();
        let mut plugin = Echo;
        plugin.on_start(&context);
        assert_eq!(plugin.render(&context).kind(), "text");
        assert!(plugin
            .dispatch(
                &context,
                &melody_plugin_api::UiEvent::ButtonClick {
                    id: "x".to_string()
                }
            )
            .is_none());
        assert!(plugin.on_settings_changed(&context).is_none());
        let error = plugin
            .invoke(&context, "echo.say", &Value::Null)
            .err()
            .unwrap_or_else(|| CapabilityError::unknown_method("echo.say"));
        assert_eq!(error.code(), "unknown_method");
        assert!(error.to_json().is_object());
        assert_eq!(
            error.to_string(),
            "插件不支持能力 `echo.say`（unknown_method）"
        );
        plugin.on_stop();
    }
}
