//! Melody Alpha 插件微内核运行时（PL-3）。
//!
//! 这一层负责把 `melody-plugin-api` 的纯协议契约变成**真正可执行的沙箱**：
//!
//! - [`backend::PluginBackend`]：宿主与插件运行后端之间的唯一抽象（PL-2 定义）。
//!   进程内示范后端与 WASM 后端都实现它，UI / 设置 / 路由层因此完全无感；
//! - [`wasm_backend::WasmPluginBackend`]：Wasmtime 实现（热加载、热重载、卸载、
//!   trap / panic / 超时隔离、能力总线注册）；
//! - [`sidecar_backend::SidecarPluginBackend`]：旁路原生进程实现（NDJSON 传输、
//!   主动推流、唤醒回调、停机阶梯与孤儿进程回收）；
//! - [`composite_backend::CompositePluginBackend`]：按 `runtime_tier` 把上面两者
//!   合成一个后端；
//! - [`host_api::HostApi`]：`host:kv` / `host:fs` / `host:http` /
//!   `host:notifications` / `host:bus` / `host:settings` 的权限校验与实现；
//!   纯 Rust、零 wasmtime 依赖，因此安全红线可以直接单测；
//! - [`wasm_runtime`]：引擎配置（fuel 计量、内存上限）、导入注册、错误翻译；
//! - [`kv`] / [`http`] / [`notifications`]：三项需要宿主资源的支撑设施
//!   （按插件隔离的持久化、后台 HTTP 作业、通知入队）。
//!
//! 包边界：`melody-plugin-host` 只依赖 `melody-core` + `melody-plugin-api` +
//! `wasmtime`，不依赖 GPUI；`melody-app` 把它挂到插件管理器上。

pub mod abi;
pub mod backend;
pub mod composite_backend;
pub mod error;
pub mod host_api;
pub mod http;
pub mod kv;
pub mod notifications;
pub mod sidecar_backend;
pub mod wasm_backend;
pub mod wasm_runtime;

pub use backend::{
    BackendRequestKind, HostActionRequest, PathPickMode, PluginBackend, PluginPush,
    PluginRequestOutcome, QueuedPluginNotification, WakeCallback, WindowAction, WindowRequest,
};
pub use composite_backend::{CompositePluginBackend, COMPOSITE_BACKEND_KIND};
pub use error::{HostApiError, PluginHostError, PluginStatus};
pub use host_api::{Capability, HostApi};
pub use http::{
    CurlTransport, HttpJob, HttpRequest, HttpResponse, HttpRuntime, HttpTransport,
    DEFAULT_HTTP_TIMEOUT, MAX_HTTP_BODY_BYTES,
};
pub use kv::{KvStore, MAX_KV_ENTRIES, MAX_KV_KEY_LEN, MAX_KV_VALUE_BYTES};
pub use notifications::{
    NotificationSink, PluginNotification, QueueNotificationSink, MAX_CLIPBOARD_TEXT_LEN,
    MAX_NOTIFICATION_ACTION_ID_LEN, MAX_NOTIFICATION_BODY_LEN, MAX_NOTIFICATION_TITLE_LEN,
};
pub use sidecar_backend::{
    SidecarConfig, SidecarPluginBackend, DEFAULT_READY_TIMEOUT, DEFAULT_SIDECAR_TIMEOUT,
    DEFAULT_STOP_GRACE, MAX_PENDING_PUSHES, MAX_SIDECAR_FRAME_BYTES, MAX_TERMINAL_CHUNK_BYTES,
    SIDECAR_BACKEND_KIND, SIDECAR_PROTOCOL_MIN, SIDECAR_PROTOCOL_VERSION,
};
pub use wasm_backend::{WasmPluginBackend, WasmPluginConfig, WASM_BACKEND_KIND};
pub use wasm_runtime::{
    CallLimits, DEFAULT_CALL_TIMEOUT, DEFAULT_FUEL_PER_CALL, DEFAULT_MAX_MEMORY_BYTES,
};
