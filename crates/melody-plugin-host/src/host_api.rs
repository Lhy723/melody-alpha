//! Host API 桥接层：`host:kv` / `host:fs` / `host:http` / `host:notifications`
//! / `host:bus` / `host:settings`。
//!
//! 这一层是**纯 Rust**（不依赖 wasmtime），因此权限拦截、路径防穿越、域名白名单
//! 这些安全红线都可以直接用单元测试钉死；WASM 运行时只负责内存往返与 trap 隔离。
//!
//! # 请求 / 响应协议
//!
//! 每个能力模块只暴露一个函数 `call`，请求是一个带 `op` 的 JSON 对象，响应是统一
//! 信封：
//!
//! ```json
//! { "ok": true,  "data": { … } }
//! { "ok": false, "code": "permission_denied", "error": "插件未声明 `host:fs` 权限" }
//! ```
//!
//! 各能力的算子：
//!
//! | 能力 | op | 请求 | 成功 data |
//! | --- | --- | --- | --- |
//! | `host:kv` | `get` / `set` / `remove` / `keys` | `{"op":"get","key":"k"}` | `{"value":…}` |
//! | `host:fs` | `read` / `write` / `list` / `exists` / `roots` | `{"op":"read","root":0,"path":"a.md"}` | `{"contents":…}` |
//! | `host:http` | `request` / `poll` | `{"op":"request","request":{…}}` | `{"job_id":1}` |
//! | `host:notifications` | `send` | `{"op":"send","title":"…","body":"…"}` | `{"queued":true}` |
//! | `host:bus` | `invoke` / `list_capabilities` | `{"op":"invoke","target":"melody.notes","method":"notes.search","params":{…}}` | `{"result":"…"}` |
//! | `host:settings` | `get` | `{"op":"get"}` | `{"settings":{…}}` |

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use melody_core::plugin::{resolve_authorized_path, CapabilityBus};
use melody_plugin_api::{PermissionSpec, SettingsValues};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    abi,
    error::HostApiError,
    http::{domain_allowed, HttpJob, HttpRequest, HttpRuntime},
    kv::KvStore,
    notifications::{
        NotificationSink, PluginNotification, MAX_NOTIFICATION_ACTION_ID_LEN,
        MAX_NOTIFICATION_BODY_LEN, MAX_NOTIFICATION_SUBTITLE_LEN, MAX_NOTIFICATION_TITLE_LEN,
    },
};

/// 单次 `host:fs` 读取上限（4 MiB）。
pub const MAX_FS_READ_BYTES: u64 = 4 * 1024 * 1024;
/// 单次 `host:fs` 写入上限（4 MiB）。
pub const MAX_FS_WRITE_BYTES: usize = 4 * 1024 * 1024;
/// 单次 `host:fs` 目录列举上限。
pub const MAX_FS_LIST_ENTRIES: usize = 2000;
/// `host:bus` 参数 JSON 上限（256 KiB）。
pub const MAX_BUS_PARAMS_BYTES: usize = 256 * 1024;

/// 宿主能力枚举（与 `host:*` 模块一一对应）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Capability {
    /// `host:kv`
    Kv,
    /// `host:fs`
    Fs,
    /// `host:http`
    Http,
    /// `host:notifications`
    Notifications,
    /// `host:bus`
    Bus,
    /// `host:settings`
    Settings,
}

impl Capability {
    /// 全部能力（顺序即导入注册顺序）。
    pub const ALL: [Self; 6] = [
        Self::Kv,
        Self::Fs,
        Self::Http,
        Self::Notifications,
        Self::Bus,
        Self::Settings,
    ];

    /// 短标识（日志 / 信封里的 `capability`）。
    pub fn id(self) -> &'static str {
        match self {
            Self::Kv => "kv",
            Self::Fs => "fs",
            Self::Http => "http",
            Self::Notifications => "notifications",
            Self::Bus => "bus",
            Self::Settings => "settings",
        }
    }

    /// WASM 模块名（`host:kv` 等）。
    pub fn module(self) -> &'static str {
        match self {
            Self::Kv => abi::HOST_MODULE_KV,
            Self::Fs => abi::HOST_MODULE_FS,
            Self::Http => abi::HOST_MODULE_HTTP,
            Self::Notifications => abi::HOST_MODULE_NOTIFICATIONS,
            Self::Bus => abi::HOST_MODULE_BUS,
            Self::Settings => abi::HOST_MODULE_SETTINGS,
        }
    }

    /// 权限徽章文案（错误信息里用「host:kv」更具体）。
    pub fn label(self) -> &'static str {
        self.module()
    }
}

/// 一个插件的 Host API 视图。
///
/// 所有可变状态都用锁包起来，因为 WASM 能力处理器可能从能力总线的调用线程进入
/// （跨插件联动时是另一个插件的 `render` 栈）。
pub struct HostApi {
    plugin_id: String,
    plugin_name: String,
    permissions: PermissionSpec,
    authorized_roots: Mutex<Vec<PathBuf>>,
    kv: Arc<KvStore>,
    http: Arc<HttpRuntime>,
    notifications: Option<Arc<dyn NotificationSink>>,
    bus: Mutex<Option<Arc<CapabilityBus>>>,
    settings: Arc<Mutex<SettingsValues>>,
}

impl std::fmt::Debug for HostApi {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HostApi")
            .field("plugin_id", &self.plugin_id)
            .field("permissions", &self.permissions)
            .finish_non_exhaustive()
    }
}

impl HostApi {
    /// 构造一个插件的 Host API 视图。
    pub fn new(
        plugin_id: impl Into<String>,
        plugin_name: impl Into<String>,
        permissions: PermissionSpec,
        kv: Arc<KvStore>,
        http: Arc<HttpRuntime>,
        notifications: Option<Arc<dyn NotificationSink>>,
        settings: Arc<Mutex<SettingsValues>>,
    ) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            plugin_name: plugin_name.into(),
            permissions,
            authorized_roots: Mutex::new(Vec::new()),
            kv,
            http,
            notifications,
            bus: Mutex::new(None),
            settings,
        }
    }

    /// 插件 id。
    pub fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    /// 更新用户授权目录（来自 `PluginsSettings::authorized_dirs`）。
    pub fn set_authorized_roots(&self, roots: Vec<PathBuf>) {
        if let Ok(mut guard) = self.authorized_roots.lock() {
            *guard = roots;
        }
    }

    /// 当前授权目录快照。
    pub fn authorized_roots(&self) -> Vec<PathBuf> {
        self.authorized_roots
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// 绑定能力总线（插件启动时注入，停用时清空）。
    pub fn set_bus(&self, bus: Option<Arc<CapabilityBus>>) {
        if let Ok(mut guard) = self.bus.lock() {
            *guard = bus;
        }
    }

    /// 当前设置快照。
    pub fn settings_snapshot(&self) -> SettingsValues {
        self.settings
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// 设置快照的共享句柄（宿主更新它即可让插件读到新值）。
    pub fn settings_handle(&self) -> Arc<Mutex<SettingsValues>> {
        Arc::clone(&self.settings)
    }

    /// 执行一次 Host API 调用，返回统一信封 JSON。
    ///
    /// 便利方法：WASM 导入层与单元测试都用它，保证两条路径行为完全一致。
    pub fn call_envelope(&self, capability: Capability, request_json: &str) -> String {
        match self.call(capability, request_json) {
            Ok(data) => abi::ok_envelope(data),
            Err(error) => {
                tracing::warn!(
                    plugin = %self.plugin_id,
                    capability = capability.id(),
                    code = error.code(),
                    %error,
                    "插件 Host API 调用被拒绝"
                );
                abi::error_envelope(&error)
            }
        }
    }

    /// 执行一次 Host API 调用。
    pub fn call(&self, capability: Capability, request_json: &str) -> Result<Value, HostApiError> {
        let request: Value = serde_json::from_str(request_json)
            .map_err(|error| HostApiError::BadRequest(error.to_string()))?;
        if !request.is_object() {
            return Err(HostApiError::BadRequest("请求必须是 JSON 对象".to_string()));
        }
        match capability {
            Capability::Kv => self.call_kv(&request),
            Capability::Fs => self.call_fs(&request),
            Capability::Http => self.call_http(&request),
            Capability::Notifications => self.call_notifications(&request),
            Capability::Bus => self.call_bus(&request),
            Capability::Settings => self.call_settings(&request),
        }
    }

    fn require(&self, granted: bool, capability: Capability) -> Result<(), HostApiError> {
        if granted {
            Ok(())
        } else {
            Err(HostApiError::PermissionDenied {
                capability: capability.label(),
            })
        }
    }

    // -----------------------------------------------------------------
    // host:kv
    // -----------------------------------------------------------------

    fn call_kv(&self, request: &Value) -> Result<Value, HostApiError> {
        self.require(self.permissions.kv, Capability::Kv)?;
        let parsed: KvRequest = serde_json::from_value(request.clone())
            .map_err(|error| HostApiError::BadRequest(error.to_string()))?;
        match parsed.op.as_str() {
            "get" => Ok(json!({
                "key": parsed.key,
                "value": self.kv.get(&self.plugin_id, &parsed.key)?,
            })),
            "set" => {
                self.kv.set(&self.plugin_id, &parsed.key, &parsed.value)?;
                Ok(json!({ "key": parsed.key, "bytes": parsed.value.len() }))
            }
            "remove" => Ok(json!({
                "key": parsed.key,
                "removed": self.kv.remove(&self.plugin_id, &parsed.key)?,
            })),
            "keys" => Ok(json!({ "keys": self.kv.keys(&self.plugin_id)? })),
            other => Err(HostApiError::BadRequest(format!(
                "host:kv 不支持 op `{other}`"
            ))),
        }
    }

    // -----------------------------------------------------------------
    // host:fs
    // -----------------------------------------------------------------

    fn call_fs(&self, request: &Value) -> Result<Value, HostApiError> {
        let parsed: FsRequest = serde_json::from_value(request.clone())
            .map_err(|error| HostApiError::BadRequest(error.to_string()))?;
        match parsed.op.as_str() {
            "roots" => {
                let roots = self.authorized_roots();
                Ok(json!({
                    "roots": roots
                        .iter()
                        .map(|root| root.display().to_string())
                        .collect::<Vec<_>>()
                }))
            }
            "read" => {
                self.require(self.permissions.fs_read, Capability::Fs)?;
                let path = self.resolve_fs_path(&parsed)?;
                let metadata = std::fs::metadata(&path).map_err(|error| {
                    HostApiError::Other(format!("读取 {} 失败：{error}", path.display()))
                })?;
                if !metadata.is_file() {
                    return Err(HostApiError::Other(format!(
                        "{} 不是普通文件",
                        path.display()
                    )));
                }
                if metadata.len() > MAX_FS_READ_BYTES {
                    return Err(HostApiError::Other(format!(
                        "文件大小 {} 超过上限 {MAX_FS_READ_BYTES}",
                        metadata.len()
                    )));
                }
                let bytes = std::fs::read(&path).map_err(|error| {
                    HostApiError::Other(format!("读取 {} 失败：{error}", path.display()))
                })?;
                let text = String::from_utf8(bytes)
                    .map_err(|_| HostApiError::Other("文件不是 UTF-8 文本".to_string()))?;
                Ok(json!({
                    "path": path.display().to_string(),
                    "bytes": text.len(),
                    "contents": text,
                }))
            }
            "write" => {
                self.require(self.permissions.fs_write, Capability::Fs)?;
                if parsed.contents.len() > MAX_FS_WRITE_BYTES {
                    return Err(HostApiError::Other(format!(
                        "写入内容 {} 字节超过上限 {MAX_FS_WRITE_BYTES}",
                        parsed.contents.len()
                    )));
                }
                let path = self.resolve_fs_path(&parsed)?;
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(|error| {
                        HostApiError::Other(format!("创建 {} 失败：{error}", parent.display()))
                    })?;
                }
                std::fs::write(&path, parsed.contents.as_bytes()).map_err(|error| {
                    HostApiError::Other(format!("写入 {} 失败：{error}", path.display()))
                })?;
                Ok(json!({
                    "path": path.display().to_string(),
                    "bytes": parsed.contents.len(),
                }))
            }
            "list" => {
                self.require(self.permissions.fs_read, Capability::Fs)?;
                let path = self.resolve_fs_path(&parsed)?;
                let entries = std::fs::read_dir(&path).map_err(|error| {
                    HostApiError::Other(format!("列举 {} 失败：{error}", path.display()))
                })?;
                let mut listing = Vec::new();
                for entry in entries.flatten().take(MAX_FS_LIST_ENTRIES) {
                    let name = entry.file_name().to_string_lossy().to_string();
                    let metadata = entry.metadata().ok();
                    let is_dir = metadata.as_ref().is_some_and(|meta| meta.is_dir());
                    listing.push(json!({
                        "name": name,
                        "is_dir": is_dir,
                        "size": metadata.map(|meta| meta.len()).unwrap_or_default(),
                    }));
                }
                listing.sort_by(|left, right| {
                    left["name"]
                        .as_str()
                        .unwrap_or_default()
                        .cmp(right["name"].as_str().unwrap_or_default())
                });
                Ok(json!({
                    "path": path.display().to_string(),
                    "entries": listing,
                }))
            }
            "exists" => {
                self.require(self.permissions.fs_read, Capability::Fs)?;
                let path = self.resolve_fs_path(&parsed)?;
                Ok(json!({
                    "path": path.display().to_string(),
                    "exists": path.exists(),
                }))
            }
            other => Err(HostApiError::BadRequest(format!(
                "host:fs 不支持 op `{other}`"
            ))),
        }
    }

    fn resolve_fs_path(&self, request: &FsRequest) -> Result<PathBuf, HostApiError> {
        let roots = self.authorized_roots();
        if roots.is_empty() {
            return Err(HostApiError::NoAuthorizedRoot);
        }
        let root = roots
            .get(request.root)
            .ok_or(HostApiError::UnknownRoot(request.root))?;
        resolve_authorized_path(root, &request.path)
            .map_err(|error| HostApiError::Path(error.to_string()))
    }

    // -----------------------------------------------------------------
    // host:http
    // -----------------------------------------------------------------

    fn call_http(&self, request: &Value) -> Result<Value, HostApiError> {
        let parsed: HttpCallRequest = serde_json::from_value(request.clone())
            .map_err(|error| HostApiError::BadRequest(error.to_string()))?;
        match parsed.op.as_str() {
            "request" => {
                if self.permissions.http_domains.is_empty() {
                    return Err(HostApiError::PermissionDenied {
                        capability: Capability::Http.label(),
                    });
                }
                let request = parsed
                    .request
                    .ok_or_else(|| HostApiError::BadRequest("缺少 request 字段".to_string()))?;
                let parts = request.validate().map_err(HostApiError::Http)?;
                if !domain_allowed(&self.permissions.http_domains, &parts.host, parts.port) {
                    return Err(HostApiError::DomainNotAllowed(parts.host));
                }
                let job_id = self.http.submit(&self.plugin_id, &request)?;
                Ok(json!({ "job_id": job_id, "host": parts.host }))
            }
            "poll" => {
                let job = self.http.poll(&self.plugin_id, parsed.job_id)?;
                Ok(match job {
                    None => json!({ "state": "unknown", "job_id": parsed.job_id }),
                    Some(HttpJob::Pending) => {
                        json!({ "state": "pending", "job_id": parsed.job_id })
                    }
                    Some(HttpJob::Done(response)) => json!({
                        "state": "done",
                        "job_id": parsed.job_id,
                        "status": response.status,
                        "body": response.body,
                        "truncated": response.truncated,
                    }),
                    Some(HttpJob::Failed(error)) => json!({
                        "state": "failed",
                        "job_id": parsed.job_id,
                        "error": error,
                    }),
                })
            }
            other => Err(HostApiError::BadRequest(format!(
                "host:http 不支持 op `{other}`"
            ))),
        }
    }

    // -----------------------------------------------------------------
    // host:notifications
    // -----------------------------------------------------------------

    fn call_notifications(&self, request: &Value) -> Result<Value, HostApiError> {
        self.require(self.permissions.notifications, Capability::Notifications)?;
        let parsed: NotificationCall = serde_json::from_value(request.clone())
            .map_err(|error| HostApiError::BadRequest(error.to_string()))?;
        match parsed.op.as_str() {
            "send" => {
                let title = parsed.title.trim().to_string();
                if title.is_empty() || title.len() > MAX_NOTIFICATION_TITLE_LEN {
                    return Err(HostApiError::BadRequest(format!(
                        "title 长度必须在 1..={MAX_NOTIFICATION_TITLE_LEN}"
                    )));
                }
                if parsed.body.len() > MAX_NOTIFICATION_BODY_LEN {
                    return Err(HostApiError::BadRequest(format!(
                        "body 长度必须 <= {MAX_NOTIFICATION_BODY_LEN}"
                    )));
                }
                let subtitle = parsed.subtitle.filter(|subtitle| {
                    !subtitle.trim().is_empty() && subtitle.len() <= MAX_NOTIFICATION_SUBTITLE_LEN
                });
                let Some(sink) = &self.notifications else {
                    return Err(HostApiError::Other("宿主未接入系统通知链路".to_string()));
                };
                sink.enqueue(PluginNotification {
                    plugin_id: self.plugin_id.clone(),
                    plugin_name: self.plugin_name.clone(),
                    title,
                    subtitle,
                    body: parsed.body,
                    silent: parsed.silent,
                    action_id: parsed.action_id.filter(|id| {
                        !id.is_empty() && id.chars().count() <= MAX_NOTIFICATION_ACTION_ID_LEN
                    }),
                });
                Ok(json!({ "queued": true }))
            }
            other => Err(HostApiError::BadRequest(format!(
                "host:notifications 不支持 op `{other}`"
            ))),
        }
    }

    // -----------------------------------------------------------------
    // host:bus
    // -----------------------------------------------------------------

    fn call_bus(&self, request: &Value) -> Result<Value, HostApiError> {
        let parsed: BusCall = serde_json::from_value(request.clone())
            .map_err(|error| HostApiError::BadRequest(error.to_string()))?;
        let bus = self
            .bus
            .lock()
            .map_err(|_| HostApiError::LockPoisoned)?
            .clone()
            .ok_or(HostApiError::NotRunning)?;
        match parsed.op.as_str() {
            "invoke" => {
                if !self
                    .permissions
                    .allows_bus_target(&parsed.target, &parsed.method)
                {
                    return Err(HostApiError::PermissionDenied {
                        capability: Capability::Bus.label(),
                    });
                }
                let params = match parsed.params {
                    Value::Null => "{}".to_string(),
                    Value::String(text) => text,
                    other => other.to_string(),
                };
                if params.len() > MAX_BUS_PARAMS_BYTES {
                    return Err(HostApiError::BadRequest(format!(
                        "params 大小 {} 超过上限 {MAX_BUS_PARAMS_BYTES}",
                        params.len()
                    )));
                }
                let result =
                    bus.invoke(&self.plugin_id, &parsed.target, &parsed.method, &params)?;
                Ok(json!({
                    "target": parsed.target,
                    "method": parsed.method,
                    "result": result,
                }))
            }
            "list_capabilities" => {
                if self.permissions.bus_invoke.is_empty() {
                    return Err(HostApiError::PermissionDenied {
                        capability: Capability::Bus.label(),
                    });
                }
                let capabilities: Vec<Value> = bus
                    .list_capabilities()
                    .into_iter()
                    .filter(|capability| capability.plugin_id != self.plugin_id)
                    .map(|capability| {
                        let allowed = self
                            .permissions
                            .allows_bus_target(&capability.plugin_id, &capability.method);
                        json!({
                            "plugin_id": capability.plugin_id,
                            "plugin_name": capability.plugin_name,
                            "method": capability.method,
                            "qualified_name": capability.qualified_name,
                            "title": capability.title,
                            "description": capability.description,
                            "input_schema": capability.input_schema,
                            "allowed": allowed,
                        })
                    })
                    .collect();
                Ok(json!({ "capabilities": capabilities }))
            }
            other => Err(HostApiError::BadRequest(format!(
                "host:bus 不支持 op `{other}`"
            ))),
        }
    }

    // -----------------------------------------------------------------
    // host:settings
    // -----------------------------------------------------------------

    fn call_settings(&self, request: &Value) -> Result<Value, HostApiError> {
        let parsed: SettingsCall = serde_json::from_value(request.clone())
            .map_err(|error| HostApiError::BadRequest(error.to_string()))?;
        match parsed.op.as_str() {
            "get" => Ok(json!({
                "plugin_id": self.plugin_id,
                "settings": self.settings_snapshot(),
            })),
            other => Err(HostApiError::BadRequest(format!(
                "host:settings 不支持 op `{other}`"
            ))),
        }
    }
}

#[derive(Deserialize)]
struct KvRequest {
    op: String,
    #[serde(default)]
    key: String,
    #[serde(default)]
    value: String,
}

#[derive(Deserialize)]
struct FsRequest {
    op: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    root: usize,
    #[serde(default)]
    contents: String,
}

#[derive(Deserialize)]
struct HttpCallRequest {
    op: String,
    #[serde(default)]
    request: Option<HttpRequest>,
    #[serde(default)]
    job_id: u64,
}

#[derive(Deserialize)]
struct NotificationCall {
    op: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    subtitle: Option<String>,
    #[serde(default)]
    silent: bool,
    #[serde(default)]
    action_id: Option<String>,
}

#[derive(Deserialize)]
struct BusCall {
    op: String,
    #[serde(default)]
    target: String,
    #[serde(default)]
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Deserialize)]
struct SettingsCall {
    op: String,
}

#[cfg(test)]
mod tests {
    use super::{Capability, HostApi, MAX_BUS_PARAMS_BYTES};
    use crate::{
        error::HostApiError,
        http::{HttpRequest, HttpResponse, HttpRuntime, HttpTransport},
        kv::KvStore,
        notifications::QueueNotificationSink,
    };
    use melody_core::plugin::{CapabilityBus, HOST_CALLER_ID};
    use melody_plugin_api::{PermissionSpec, PluginManifest, SettingValue, SettingsValues};
    use serde_json::Value;
    use std::{path::Path, sync::Arc, time::Duration};
    use tempfile::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    struct FakeTransport;

    impl HttpTransport for FakeTransport {
        fn execute(
            &self,
            request: &HttpRequest,
            _timeout: Duration,
            _max_body: usize,
        ) -> Result<HttpResponse, String> {
            Ok(HttpResponse {
                status: 200,
                body: format!("ok:{}", request.url),
                truncated: false,
            })
        }
    }

    struct Fixture {
        dir: TempDir,
        sink: Arc<QueueNotificationSink>,
    }

    fn fixture() -> Result<Fixture, Box<dyn std::error::Error>> {
        Ok(Fixture {
            dir: TempDir::new()?,
            sink: Arc::new(QueueNotificationSink::default()),
        })
    }

    fn new_api(fixture: &Fixture, permissions: PermissionSpec) -> HostApi {
        let kv = Arc::new(KvStore::new(fixture.dir.path()));
        let http = Arc::new(HttpRuntime::new(Arc::new(FakeTransport)));
        let mut settings = SettingsValues::new();
        settings.insert("title", SettingValue::Text("未命名".to_string()));
        HostApi::new(
            "melody.demo",
            "演示插件",
            permissions,
            kv,
            http,
            Some(fixture.sink.clone()),
            Arc::new(std::sync::Mutex::new(settings)),
        )
    }

    fn parse(envelope: &str) -> Value {
        serde_json::from_str(envelope).unwrap_or_default()
    }

    #[test]
    fn capability_modules_are_stable() {
        let modules: Vec<&str> = Capability::ALL.iter().map(|item| item.module()).collect();
        assert_eq!(
            modules,
            vec![
                "host:kv",
                "host:fs",
                "host:http",
                "host:notifications",
                "host:bus",
                "host:settings"
            ]
        );
        assert_eq!(Capability::Kv.id(), "kv");
        assert_eq!(Capability::Notifications.label(), "host:notifications");
    }

    #[test]
    fn kv_requires_permission_and_is_scoped() -> TestResult {
        let fixture = fixture()?;
        let denied = new_api(&fixture, PermissionSpec::default());
        let envelope =
            parse(&denied.call_envelope(Capability::Kv, r#"{"op":"set","key":"k","value":"v"}"#));
        assert_eq!(envelope["ok"], false);
        assert_eq!(envelope["code"], "permission_denied");

        let allowed = new_api(
            &fixture,
            PermissionSpec {
                kv: true,
                ..PermissionSpec::default()
            },
        );
        let envelope =
            parse(&allowed.call_envelope(Capability::Kv, r#"{"op":"set","key":"k","value":"v"}"#));
        assert_eq!(envelope["ok"], true);
        let envelope = parse(&allowed.call_envelope(Capability::Kv, r#"{"op":"get","key":"k"}"#));
        assert_eq!(envelope["data"]["value"], "v");
        // 数据落在 `<config_root>/plugin-data/<plugin-id>/`，与其他插件隔离。
        assert!(fixture
            .dir
            .path()
            .join("plugin-data")
            .join("melody.demo")
            .join("kv.json")
            .is_file());
        Ok(())
    }

    #[test]
    fn settings_snapshot_needs_no_permission() -> TestResult {
        let fixture = fixture()?;
        let api = new_api(&fixture, PermissionSpec::default());
        let envelope = parse(&api.call_envelope(Capability::Settings, r#"{"op":"get"}"#));
        assert_eq!(envelope["ok"], true);
        assert_eq!(envelope["data"]["plugin_id"], "melody.demo");
        assert_eq!(envelope["data"]["settings"]["title"], "未命名");
        assert!(api.call(Capability::Settings, r#"{"op":"nope"}"#).is_err());
        Ok(())
    }

    #[test]
    fn fs_is_confined_to_authorized_roots() -> TestResult {
        let fixture = fixture()?;
        let root = fixture.dir.path().join("notes");
        std::fs::create_dir_all(&root)?;
        std::fs::write(root.join("a.md"), "# hi")?;
        let outside = fixture.dir.path().join("outside.txt");
        std::fs::write(&outside, "secret")?;

        let permissions = PermissionSpec {
            fs_read: true,
            fs_write: true,
            ..PermissionSpec::default()
        };
        let api = new_api(&fixture, permissions.clone());

        // 没有授权目录时拒绝一切访问。
        let envelope = parse(&api.call_envelope(Capability::Fs, r#"{"op":"read","path":"a.md"}"#));
        assert_eq!(envelope["code"], "no_authorized_root");

        api.set_authorized_roots(vec![root.clone()]);
        let envelope = parse(&api.call_envelope(Capability::Fs, r#"{"op":"read","path":"a.md"}"#));
        assert_eq!(envelope["ok"], true);
        assert_eq!(envelope["data"]["contents"], "# hi");

        // 路径穿越、绝对路径、越权目录全部被拒绝。
        for bad_path in ["../outside.txt", "/etc/passwd", "a/../../outside.txt"] {
            let request = format!(r#"{{"op":"read","path":"{bad_path}"}}"#);
            let envelope = parse(&api.call_envelope(Capability::Fs, &request));
            assert_eq!(envelope["ok"], false, "`{bad_path}` 必须被拒绝");
            assert_eq!(envelope["code"], "path_rejected");
        }

        // 符号链接逃逸：授权目录里放一条指向外部的软链。
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, root.join("link.txt"))?;
            let envelope =
                parse(&api.call_envelope(Capability::Fs, r#"{"op":"read","path":"link.txt"}"#));
            assert_eq!(envelope["ok"], false);
            assert_eq!(envelope["code"], "path_rejected");
        }

        // 写：只允许新建在授权目录内。
        let envelope = parse(&api.call_envelope(
            Capability::Fs,
            r#"{"op":"write","path":"sub/b.md","contents":"hello"}"#,
        ));
        assert_eq!(envelope["ok"], true);
        assert_eq!(
            std::fs::read_to_string(root.join("sub").join("b.md"))?,
            "hello"
        );

        // 列举：按名字排序且能看到刚写的文件。
        let envelope = parse(&api.call_envelope(Capability::Fs, r#"{"op":"list","path":""}"#));
        assert_eq!(envelope["ok"], true);
        let entries = envelope["data"]["entries"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let names: Vec<&str> = entries
            .iter()
            .filter_map(|entry| entry["name"].as_str())
            .collect();
        assert!(names.contains(&"a.md"), "列举结果：{names:?}");
        assert!(names.contains(&"sub"), "列举结果：{names:?}");
        assert!(
            names.windows(2).all(|pair| pair[0] <= pair[1]),
            "列举必须按名字排序：{names:?}"
        );

        // 只读插件不能写。
        let mut read_only = permissions;
        read_only.fs_write = false;
        let read_only_api = api_with_roots(&fixture, read_only, root.clone());
        let envelope = parse(&read_only_api.call_envelope(
            Capability::Fs,
            r#"{"op":"write","path":"c.md","contents":"x"}"#,
        ));
        assert_eq!(envelope["code"], "permission_denied");

        // 没有 fs_read 权限时连 roots 之外的基本读也被拒绝。
        let denied = api_with_roots(&fixture, PermissionSpec::default(), root);
        let envelope =
            parse(&denied.call_envelope(Capability::Fs, r#"{"op":"read","path":"a.md"}"#));
        assert_eq!(envelope["code"], "permission_denied");
        Ok(())
    }

    fn api_with_roots(
        fixture: &Fixture,
        permissions: PermissionSpec,
        root: impl AsRef<Path>,
    ) -> HostApi {
        let api = new_api(fixture, permissions);
        api.set_authorized_roots(vec![root.as_ref().to_path_buf()]);
        api
    }

    #[test]
    fn http_checks_domain_whitelist_then_runs_in_background() -> TestResult {
        let fixture = fixture()?;
        let api = new_api(
            &fixture,
            PermissionSpec {
                http_domains: vec!["api.example.com".to_string()],
                ..PermissionSpec::default()
            },
        );

        let envelope = parse(&api.call_envelope(
            Capability::Http,
            r#"{"op":"request","request":{"url":"https://evil.com/x"}}"#,
        ));
        assert_eq!(envelope["ok"], false);
        assert_eq!(envelope["code"], "domain_not_allowed");

        let envelope = parse(&api.call_envelope(
            Capability::Http,
            r#"{"op":"request","request":{"url":"https://api.example.com/v1"}}"#,
        ));
        assert_eq!(envelope["ok"], true);
        let job_id = envelope["data"]["job_id"].as_u64().unwrap_or_default();
        assert!(job_id > 0);

        // 轮询拿到后台结果（最多等 2s，避免 flaky）。
        let mut body = String::new();
        for _ in 0..200 {
            let envelope = parse(&api.call_envelope(
                Capability::Http,
                &format!(r#"{{"op":"poll","job_id":{job_id}}}"#),
            ));
            if envelope["data"]["state"] == "done" {
                body = envelope["data"]["body"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(body, "ok:https://api.example.com/v1");

        // 没有声明任何域名 = 没有网络权限。
        let denied = new_api(&fixture, PermissionSpec::default());
        let envelope = parse(&denied.call_envelope(
            Capability::Http,
            r#"{"op":"request","request":{"url":"https://api.example.com/v1"}}"#,
        ));
        assert_eq!(envelope["code"], "permission_denied");
        Ok(())
    }

    #[test]
    fn notifications_are_queued_for_the_host() -> TestResult {
        let fixture = fixture()?;
        let denied = new_api(&fixture, PermissionSpec::default());
        let envelope = parse(&denied.call_envelope(
            Capability::Notifications,
            r#"{"op":"send","title":"hi","body":"there"}"#,
        ));
        assert_eq!(envelope["code"], "permission_denied");

        let allowed = new_api(
            &fixture,
            PermissionSpec {
                notifications: true,
                ..PermissionSpec::default()
            },
        );
        let envelope = parse(&allowed.call_envelope(
            Capability::Notifications,
            r#"{"op":"send","title":"构建完成","body":"全部通过","silent":true}"#,
        ));
        assert_eq!(envelope["ok"], true);
        let queued = fixture.sink.drain();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].plugin_id, "melody.demo");
        assert_eq!(queued[0].plugin_name, "演示插件");
        assert_eq!(queued[0].title, "构建完成");
        assert!(queued[0].silent);
        // 空标题被拒绝。
        let envelope = parse(&allowed.call_envelope(
            Capability::Notifications,
            r#"{"op":"send","title":"  ","body":"x"}"#,
        ));
        assert_eq!(envelope["code"], "bad_request");
        Ok(())
    }

    #[test]
    fn bus_requires_whitelist_and_reaches_registered_plugins() -> TestResult {
        let fixture = fixture()?;
        let bus = Arc::new(CapabilityBus::new());
        let manifest = PluginManifest::from_toml(
            r#"
id = "melody.notes"
name = "文档库"

[navigation]
icon = "book-open"
label = "文档库"

[[exports]]
method = "notes.search"
title = "搜索"
"#,
        )?;
        bus.register_plugin(
            &manifest,
            Arc::new(|request: &melody_core::plugin::CapabilityRequest<'_>| {
                Ok(format!("hits:{}", request.params_json))
            }),
        )?;

        // 调用方本身也必须在总线上（否则总线会以 CallerNotRunning 拒绝）。
        let caller_manifest = PluginManifest::from_toml(
            r#"
id = "melody.demo"
name = "演示插件"

[navigation]
icon = "puzzle"
label = "演示"

[permissions]
bus_invoke = ["melody.notes"]
"#,
        )?;
        bus.register_plugin(
            &caller_manifest,
            Arc::new(|_: &melody_core::plugin::CapabilityRequest<'_>| Ok(String::new())),
        )?;

        let api = new_api(
            &fixture,
            PermissionSpec {
                bus_invoke: vec!["melody.notes".to_string()],
                ..PermissionSpec::default()
            },
        );
        // 未启动（没有绑定总线）时拒绝。
        let envelope = parse(&api.call_envelope(Capability::Bus, r#"{"op":"list_capabilities"}"#));
        assert_eq!(envelope["code"], "not_running");

        api.set_bus(Some(bus.clone()));
        let envelope = parse(&api.call_envelope(
            Capability::Bus,
            r#"{"op":"invoke","target":"melody.notes","method":"notes.search","params":"rust"}"#,
        ));
        assert_eq!(envelope["ok"], true);
        assert_eq!(envelope["data"]["result"], "hits:rust");

        // 白名单外的目标被拒绝。
        let envelope = parse(&api.call_envelope(
            Capability::Bus,
            r#"{"op":"invoke","target":"melody.other","method":"x","params":"{}"}"#,
        ));
        assert_eq!(envelope["code"], "permission_denied");

        // 工具发现：只列别的插件，并标注是否在白名单内。
        let envelope = parse(&api.call_envelope(Capability::Bus, r#"{"op":"list_capabilities"}"#));
        assert_eq!(envelope["ok"], true);
        let capabilities = envelope["data"]["capabilities"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert_eq!(capabilities.len(), 1);
        assert_eq!(
            capabilities[0]["qualified_name"],
            "melody.notes::notes.search"
        );
        assert_eq!(capabilities[0]["allowed"], true);

        // 宿主调用方不受白名单限制（宿主是权限来源）。
        let host_output = bus.invoke(HOST_CALLER_ID, "melody.notes", "notes.search", "x")?;
        assert_eq!(host_output, "hits:x");

        // 超长参数在进入总线前被拦下。
        let big = "x".repeat(MAX_BUS_PARAMS_BYTES + 1);
        let request = serde_json::json!({
            "op": "invoke",
            "target": "melody.notes",
            "method": "notes.search",
            "params": big,
        });
        let result = api.call(Capability::Bus, &request.to_string());
        assert!(matches!(result, Err(HostApiError::BadRequest(_))));
        Ok(())
    }
}
