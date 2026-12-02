//! 宿主 ↔ 插件 WASM 的二进制接口（ABI）。
//!
//! # 设计目标
//!
//! 1. **极化最小 surface**：插件只需要导出 `memory` + `plugin_alloc`，其余导出
//!    （`plugin_start` / `plugin_render` / `plugin_dispatch` /
//!    `plugin_settings_changed` / `plugin_invoke` / `plugin_stop`）全部可选，
//!    缺失时按「空实现」处理；
//! 2. **零 unsafe、零 reentrancy**：宿主从不回调插件的导出函数来「取结果」，
//!    所有数据交换都走线性内存；
//! 3. **统一信封**：宿主 → 插件的每个导入返回值都是
//!    `{"ok":true,"data":…}` 或 `{"ok":false,"code":…,"error":…}`，插件只需
//!    实现一份解析逻辑。
//!
//! # 调用约定
//!
//! ## 插件导出（宿主调用）
//!
//! ```text
//! plugin_alloc(len: u32) -> u32                  // 必选：宿主写入调用上下文的缓冲区
//! plugin_render(ctx_ptr: u32, ctx_len: u32) -> i64
//! plugin_start(ctx_ptr: u32, ctx_len: u32) -> i64
//! plugin_dispatch(ctx_ptr: u32, ctx_len: u32) -> i64
//! plugin_settings_changed(ctx_ptr: u32, ctx_len: u32) -> i64
//! plugin_invoke(ctx_ptr: u32, ctx_len: u32) -> i64
//! plugin_dealloc(ptr: u32, len: u32)             // 可选：宿主复制完返回值后归还
//! plugin_stop()                                  // 可选、无返回值
//! ```
//!
//! 返回值是 64 位打包的 `(ptr, len)`：`((ptr as u64) << 32) | len`，
//! 指向插件线性内存里的 UTF-8 JSON；`(0, 0)` 表示「没有结果」（例如视图不变）。
//! 缓冲区由插件负责释放（宿主会在复制后调用 `plugin_dealloc` 若存在）。
//!
//! 调用上下文是一段 UTF-8 JSON：
//!
//! ```json
//! {
//!   "version": 1,
//!   "plugin_id": "melody.notes",
//!   "kind": "render",
//!   "settings": { "root": "…" },
//!   "payload": { "event": { "type": "button_click", "id": "save" } }
//! }
//! ```
//!
//! ## 宿主导入（插件调用）
//!
//! 每个能力一个模块，模块里只有一个函数 `call`：
//!
//! ```text
//! (module "host:kv"|"host:fs"|"host:http"|"host:notifications"|"host:bus"|"host:settings"
//!   (func (param i32 i32 i32 i32) (result i32)))   ;; (req_ptr, req_len, out_ptr, out_cap)
//! ```
//!
//! - `req_ptr/req_len`：插件自己写入的请求 JSON；
//! - `out_ptr/out_cap`：插件预留的响应缓冲区；
//! - 返回 `>= 0` 表示实际写入的字节数；返回负数表示缓冲区太小，
//!   其绝对值是所需字节数（插件扩容后重试即可），`-1` 表示协议级错误。
//!
//! 请求 JSON 里必须带 `"op"`（例如 `{"op":"get","key":"token"}`），具体算子见
//! [`crate::host_api`] 的模块文档。

use melody_plugin_api::SettingsValues;

/// 当前 ABI 版本。
pub const ABI_VERSION: u32 = 1;

/// 插件必须导出的线性内存名称。
pub const GUEST_MEMORY: &str = "memory";
/// 插件必须导出的分配器（宿主写入调用上下文用）。
pub const GUEST_ALLOC: &str = "plugin_alloc";
/// 可选的释放钩子（宿主复制返回值后调用）。
pub const GUEST_DEALLOC: &str = "plugin_dealloc";
/// 启动钩子。
pub const GUEST_START: &str = "plugin_start";
/// 渲染钩子。
pub const GUEST_RENDER: &str = "plugin_render";
/// 事件分发钩子。
pub const GUEST_DISPATCH: &str = "plugin_dispatch";
/// 设置变更钩子。
pub const GUEST_SETTINGS_CHANGED: &str = "plugin_settings_changed";
/// 能力调用钩子（`host:bus` 的目标侧）。
pub const GUEST_INVOKE: &str = "plugin_invoke";
/// 停机钩子。
pub const GUEST_STOP: &str = "plugin_stop";

/// `host:kv` 模块名。
pub const HOST_MODULE_KV: &str = "host:kv";
/// `host:fs` 模块名。
pub const HOST_MODULE_FS: &str = "host:fs";
/// `host:http` 模块名。
pub const HOST_MODULE_HTTP: &str = "host:http";
/// `host:notifications` 模块名。
pub const HOST_MODULE_NOTIFICATIONS: &str = "host:notifications";
/// `host:bus` 模块名。
pub const HOST_MODULE_BUS: &str = "host:bus";
/// `host:settings` 模块名。
pub const HOST_MODULE_SETTINGS: &str = "host:settings";

/// 每个 `host:*` 模块里唯一的函数名。
pub const HOST_FUNC_CALL: &str = "call";

/// 调用上下文的类型标识。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextKind {
    /// `plugin_start`
    Start,
    /// `plugin_render`
    Render,
    /// `plugin_dispatch`
    Dispatch,
    /// `plugin_settings_changed`
    SettingsChanged,
    /// `plugin_invoke`
    Invoke,
}

impl ContextKind {
    /// JSON 里的 `kind` 值。
    pub fn id(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Render => "render",
            Self::Dispatch => "dispatch",
            Self::SettingsChanged => "settings_changed",
            Self::Invoke => "invoke",
        }
    }

    /// 对应的插件导出名。
    pub fn export(self) -> &'static str {
        match self {
            Self::Start => GUEST_START,
            Self::Render => GUEST_RENDER,
            Self::Dispatch => GUEST_DISPATCH,
            Self::SettingsChanged => GUEST_SETTINGS_CHANGED,
            Self::Invoke => GUEST_INVOKE,
        }
    }
}

/// 把 `(ptr, len)` 打包成插件返回值。
pub fn pack(ptr: u32, len: u32) -> i64 {
    (((ptr as u64) << 32) | (len as u64)) as i64
}

/// 解包插件返回值；`(0, 0)` 表示没有结果。
pub fn unpack(packed: i64) -> (u32, u32) {
    let bits = packed as u64;
    (((bits >> 32) as u32), (bits as u32))
}

/// 构造一次调用上下文 JSON。
pub fn context_json(
    plugin_id: &str,
    kind: ContextKind,
    settings: &SettingsValues,
    payload: serde_json::Value,
) -> String {
    serde_json::json!({
        "version": ABI_VERSION,
        "plugin_id": plugin_id,
        "kind": kind.id(),
        "settings": settings,
        "payload": payload,
    })
    .to_string()
}

/// 宿主 → 插件的成功信封。
pub fn ok_envelope(data: serde_json::Value) -> String {
    serde_json::json!({ "ok": true, "data": data }).to_string()
}

/// 宿主 → 插件的失败信封。
pub fn error_envelope(error: &crate::error::HostApiError) -> String {
    serde_json::json!({
        "ok": false,
        "code": error.code(),
        "error": error.to_string(),
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::{context_json, pack, unpack, ContextKind, ABI_VERSION};
    use melody_plugin_api::SettingsValues;

    #[test]
    fn packed_pointers_round_trip() {
        for (ptr, len) in [(0u32, 0u32), (1024, 12), (u32::MAX, 7), (16, u32::MAX)] {
            assert_eq!(unpack(pack(ptr, len)), (ptr, len));
        }
        assert_eq!(unpack(pack(0, 0)), (0, 0));
    }

    #[test]
    fn context_json_carries_version_kind_settings_and_payload() {
        let mut settings = SettingsValues::new();
        settings.insert(
            "token",
            melody_plugin_api::SettingValue::Text("x".to_string()),
        );
        let json = context_json(
            "melody.demo",
            ContextKind::Dispatch,
            &settings,
            serde_json::json!({ "event": { "type": "button_click", "id": "go" } }),
        );
        let value: serde_json::Value = serde_json::from_str(&json).unwrap_or_default();
        assert_eq!(value["version"], ABI_VERSION);
        assert_eq!(value["plugin_id"], "melody.demo");
        assert_eq!(value["kind"], "dispatch");
        assert_eq!(value["settings"]["token"], "x");
        assert_eq!(value["payload"]["event"]["id"], "go");
        // 每种上下文都有唯一的导出名，避免路由写错。
        for kind in [
            ContextKind::Start,
            ContextKind::Render,
            ContextKind::Dispatch,
            ContextKind::SettingsChanged,
            ContextKind::Invoke,
        ] {
            assert!(kind.export().starts_with("plugin_"));
            assert!(!kind.id().is_empty());
        }
    }
}
