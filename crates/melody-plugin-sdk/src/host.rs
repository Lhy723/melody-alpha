//! 宿主能力的安全封装：`host:kv` / `host:fs` / `host:bus` / `host:settings` …
//!
//! 宿主对每个请求都回一个统一信封：
//!
//! ```json
//! { "ok": true,  "data": { … } }
//! { "ok": false, "code": "permission_denied", "error": "插件未声明 `host:fs` 权限" }
//! ```
//!
//! 这里把信封拆成 [`HostError`]（带 `code`，便于插件区分「没权限」与「路径被拒」），
//! 并把「响应缓冲区太小」的重试逻辑收敛到一处：宿主返回负数时按所需容量扩容重试。

use std::fmt;

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::ffi::{self, Module};

/// 单次宿主响应的初始缓冲区。
const INITIAL_RESPONSE_CAPACITY: usize = 8 * 1024;
/// 单次宿主响应的最大缓冲区（与宿主侧上限匹配，避免死循环）。
const MAX_RESPONSE_CAPACITY: usize = 4 * 1024 * 1024;
/// 「缓冲区不够 → 扩容重试」的最大次数。
const MAX_RETRIES: usize = 3;

/// 一次宿主能力调用失败的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostError {
    code: String,
    message: String,
}

impl HostError {
    /// 构造一个错误。
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    /// 机器可读的错误码（`permission_denied` / `path_rejected` / `not_running` …）。
    pub fn code(&self) -> &str {
        &self.code
    }

    /// 面向用户的错误文案。
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for HostError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}（{}）", self.message, self.code)
    }
}

impl std::error::Error for HostError {}

/// 执行一次宿主能力调用并解包信封。
pub fn call(module: Module, request: &Value) -> Result<Value, HostError> {
    if !ffi::IS_WASM_TARGET {
        return Err(HostError::new(
            "not_wasm_target",
            "宿主能力只能在 wasm32 目标内调用",
        ));
    }
    let payload = request.to_string();
    let bytes = payload.as_bytes();
    let mut capacity = INITIAL_RESPONSE_CAPACITY;
    for _ in 0..MAX_RETRIES {
        let mut written = -1;
        crate::entry::with_host_buffer(capacity, |out_ptr| {
            written = ffi::call_raw(module, bytes, out_ptr, capacity as u32);
        });
        if written >= 0 {
            let text = crate::entry::copy_host_buffer(written as usize);
            return parse_envelope(&text);
        }
        // `-1` 是协议级错误；其余负数表示「至少需要这么多字节」。
        if written == -1 {
            break;
        }
        let needed = written.unsigned_abs() as usize;
        if needed <= capacity || needed > MAX_RESPONSE_CAPACITY {
            break;
        }
        capacity = needed.min(MAX_RESPONSE_CAPACITY);
    }
    Err(HostError::new(
        "host_call_failed",
        format!("宿主能力 `{}` 调用失败", module.name()),
    ))
}

fn parse_envelope(text: &str) -> Result<Value, HostError> {
    let envelope: Value = serde_json::from_str(text)
        .map_err(|error| HostError::new("bad_envelope", error.to_string()))?;
    if envelope.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(envelope.get("data").cloned().unwrap_or(Value::Null));
    }
    let code = envelope
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let message = envelope
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("宿主返回了未知错误");
    Err(HostError::new(code, message))
}

fn decode<T: DeserializeOwned>(value: Value) -> Result<T, HostError> {
    serde_json::from_value(value).map_err(|error| HostError::new("bad_payload", error.to_string()))
}

/// `host:kv`：按插件隔离的键值存储。
pub mod kv {
    use super::{decode, HostError, Module};
    use serde_json::json;

    /// 读取一个键。
    pub fn get(key: &str) -> Result<Option<String>, HostError> {
        #[derive(serde::Deserialize)]
        struct Response {
            #[serde(default)]
            value: Option<String>,
        }
        let data = super::call(Module::Kv, &json!({ "op": "get", "key": key }))?;
        Ok(decode::<Response>(data)?.value)
    }

    /// 写入一个键。
    pub fn set(key: &str, value: &str) -> Result<(), HostError> {
        super::call(
            Module::Kv,
            &json!({ "op": "set", "key": key, "value": value }),
        )?;
        Ok(())
    }

    /// 删除一个键。
    pub fn remove(key: &str) -> Result<(), HostError> {
        super::call(Module::Kv, &json!({ "op": "remove", "key": key }))?;
        Ok(())
    }
}

/// `host:fs`：只允许访问用户授权目录（宿主负责防路径穿越）。
pub mod fs {
    use super::{decode, HostError, Module};
    use serde_json::json;

    /// 目录项。
    #[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
    pub struct Entry {
        /// 文件名。
        pub name: String,
        /// 是否是目录。
        #[serde(default)]
        pub is_dir: bool,
        /// 文件大小（字节）。
        #[serde(default)]
        pub size: u64,
    }

    #[derive(serde::Deserialize)]
    struct Listing {
        #[serde(default)]
        entries: Vec<Entry>,
    }

    #[derive(serde::Deserialize)]
    struct Contents {
        #[serde(default)]
        contents: String,
    }

    #[derive(serde::Deserialize)]
    struct Exists {
        #[serde(default)]
        exists: bool,
    }

    #[derive(serde::Deserialize)]
    struct Roots {
        #[serde(default)]
        roots: Vec<String>,
    }

    /// 列出宿主授予本插件的全部目录（`fs` 授权根，顺序由宿主决定）。
    ///
    /// 插件通常只关心自己的 `Path` 设置项，用 [`root_index`] 把「配置里的目录」
    /// 翻译成宿主要求的 `root` 下标即可。
    pub fn roots() -> Result<Vec<String>, HostError> {
        let data = super::call(Module::Fs, &json!({ "op": "roots" }))?;
        Ok(decode::<Roots>(data)?.roots)
    }

    /// 把用户配置的目录翻译成宿主授权根的下标。
    ///
    /// `host:fs` 的每个算子都要求一个 `root` 下标，而授权目录是「多个」的
    /// （用户可能先后授权过好几个目录）。直接写死 `0` 在换目录后会读写到旧根，
    /// 因此这里按路径比较，找不到时回退到 `0`。
    pub fn root_index(configured: &str) -> Result<usize, HostError> {
        let roots = roots()?;
        let wanted = std::path::Path::new(configured.trim());
        Ok(roots
            .iter()
            .position(|root| std::path::Path::new(root) == wanted)
            .unwrap_or(0))
    }

    /// 列举授权根 `root` 下的 `path`。
    pub fn list(root: usize, path: &str) -> Result<Vec<Entry>, HostError> {
        let data = super::call(
            Module::Fs,
            &json!({ "op": "list", "root": root, "path": path }),
        )?;
        Ok(decode::<Listing>(data)?.entries)
    }

    /// 读取一个 UTF-8 文件。
    pub fn read(root: usize, path: &str) -> Result<String, HostError> {
        let data = super::call(
            Module::Fs,
            &json!({ "op": "read", "root": root, "path": path }),
        )?;
        Ok(decode::<Contents>(data)?.contents)
    }

    /// 写入一个文件（必要时创建父目录）。
    pub fn write(root: usize, path: &str, contents: &str) -> Result<(), HostError> {
        super::call(
            Module::Fs,
            &json!({ "op": "write", "root": root, "path": path, "contents": contents }),
        )?;
        Ok(())
    }

    /// 路径是否存在。
    pub fn exists(root: usize, path: &str) -> Result<bool, HostError> {
        let data = super::call(
            Module::Fs,
            &json!({ "op": "exists", "root": root, "path": path }),
        )?;
        Ok(decode::<Exists>(data)?.exists)
    }
}

/// `host:bus`：跨插件能力总线（工具发现 + 调用）。
pub mod bus {
    use super::{decode, HostError, Module};
    use serde_json::{json, Value};

    /// 总线上的一个能力（`list_capabilities` 的条目）。
    #[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
    pub struct Capability {
        /// 提供者插件 id。
        pub plugin_id: String,
        /// 提供者插件名。
        #[serde(default)]
        pub plugin_name: String,
        /// 方法名。
        pub method: String,
        /// 全名 `<plugin_id>::<method>`。
        #[serde(default)]
        pub qualified_name: String,
        /// 短标题。
        #[serde(default)]
        pub title: String,
        /// 说明。
        #[serde(default)]
        pub description: String,
        /// 调用方是否被 `bus_invoke` 白名单允许。
        #[serde(default)]
        pub allowed: bool,
    }

    #[derive(serde::Deserialize)]
    struct Capabilities {
        #[serde(default)]
        capabilities: Vec<Capability>,
    }

    #[derive(serde::Deserialize)]
    struct InvokeResult {
        #[serde(default)]
        result: Value,
    }

    /// 列出其他插件导出的全部能力，并标注是否在调用方白名单内。
    pub fn list_capabilities() -> Result<Vec<Capability>, HostError> {
        let data = super::call(Module::Bus, &json!({ "op": "list_capabilities" }))?;
        Ok(decode::<Capabilities>(data)?.capabilities)
    }

    /// 调用另一个插件的能力。
    ///
    /// 宿主把对方的返回值当作字符串塞进信封，这里尽力把它解析成 JSON，
    /// 解析不了就原样返回字符串 —— 插件无需关心对端是否返回结构化数据。
    ///
    /// 约定：对端返回 `{"ok": false, "code": …, "error": …}` 时（即
    /// [`crate::CapabilityError`] 的形状）视为调用失败，转成 [`HostError`]，
    /// 这样调用方不需要自己检查每个返回值的 `ok` 字段。
    pub fn invoke(target: &str, method: &str, params: &Value) -> Result<Value, HostError> {
        let data = super::call(
            Module::Bus,
            &json!({ "op": "invoke", "target": target, "method": method, "params": params }),
        )?;
        decode_result(decode::<InvokeResult>(data)?.result)
    }

    /// 把「对端返回值」归一成 JSON，并把 `{"ok":false}` 转成错误。
    fn decode_result(result: Value) -> Result<Value, HostError> {
        let parsed = match &result {
            Value::String(text) => {
                serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.clone()))
            }
            other => other.clone(),
        };
        if parsed.get("ok").and_then(Value::as_bool) == Some(false) {
            let code = parsed
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("handler_failed");
            let message = parsed
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("被调用插件返回了错误");
            return Err(HostError::new(code, message));
        }
        Ok(parsed)
    }

    #[cfg(test)]
    mod tests {
        use super::decode_result;
        use serde_json::json;

        #[test]
        fn results_are_normalised_and_errors_are_lifted() -> Result<(), Box<dyn std::error::Error>>
        {
            // 对端返回字符串化 JSON：解析成结构化数据。
            let parsed = decode_result(json!("{\"count\":2}"))?;
            assert_eq!(parsed["count"], 2);
            // 纯文本：原样返回。
            let plain = decode_result(json!("plain text"))?;
            assert_eq!(plain, json!("plain text"));
            // `{"ok":false}`：变成 HostError（带错误码）。
            let error = decode_result(json!(
                "{\"ok\":false,\"code\":\"no_directory\",\"error\":\"先选目录\"}"
            ))
            .err()
            .ok_or("必须识别为错误")?;
            assert_eq!(error.code(), "no_directory");
            assert_eq!(error.message(), "先选目录");
            // 没有 ok 字段的对象不算错误。
            let ok = decode_result(json!({ "ok": true, "value": 1 }))?;
            assert_eq!(ok["value"], 1);
            Ok(())
        }
    }
}

/// `host:settings`：读取宿主侧的设置快照（与调用上下文里的 `settings` 同源）。
pub mod settings {
    use super::{HostError, Module};
    use melody_plugin_api::SettingsValues;
    use serde_json::json;

    #[derive(serde::Deserialize)]
    struct Snapshot {
        #[serde(default)]
        settings: SettingsValues,
    }

    /// 读取设置快照。
    pub fn get() -> Result<SettingsValues, HostError> {
        let data = super::call(Module::Settings, &json!({ "op": "get" }))?;
        Ok(super::decode::<Snapshot>(data)?.settings)
    }
}

/// `host:notifications`：投递一条系统通知（宿主负责权限与展示）。
pub mod notifications {
    use super::{HostError, Module};
    use serde_json::json;

    /// 发送通知。
    pub fn send(title: &str, body: &str, silent: bool) -> Result<(), HostError> {
        super::call(
            Module::Notifications,
            &json!({ "op": "send", "title": title, "body": body, "silent": silent }),
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_envelope, HostError, Module};
    use serde_json::json;

    #[test]
    fn envelopes_split_into_data_and_errors() -> Result<(), Box<dyn std::error::Error>> {
        let data = parse_envelope(r#"{"ok":true,"data":{"value":"v"}}"#)?;
        assert_eq!(data["value"], "v");
        let error = parse_envelope(r#"{"ok":false,"code":"permission_denied","error":"没有权限"}"#)
            .err()
            .ok_or("必须解析成错误")?;
        assert_eq!(error.code(), "permission_denied");
        assert!(error.message().contains("没有权限"));
        assert!(parse_envelope("not json").is_err());
        assert_eq!(error.to_string(), "没有权限（permission_denied）");
        Ok(())
    }

    #[test]
    fn host_calls_are_unavailable_outside_wasm() {
        // 宿主侧单测跑在非 wasm 目标：必须给出明确错误而不是 panic。
        let error = super::call(Module::Kv, &json!({ "op": "get", "key": "k" }))
            .err()
            .ok_or("非 wasm 目标必须返回错误")
            .unwrap_or_else(|reason| panic!("{reason}"));
        assert_eq!(error.code(), "not_wasm_target");
        assert_eq!(Module::Bus.name(), "host:bus");
        assert_eq!(HostError::new("x", "y").code(), "x");
    }
}
