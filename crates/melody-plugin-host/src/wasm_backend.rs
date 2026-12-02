//! Wasmtime 微内核后端：热加载 / 热重载 / 崩溃隔离 + Host API 桥接。
//!
//! [`WasmPluginBackend`] 实现 [`PluginBackend`]，把 PL-2 定义的生命周期映射到
//! WASM 世界里：
//!
//! | 宿主操作 | WASM 侧动作 |
//! | --- | --- |
//! | `load` | 读 `plugin.wasm` → 校验 → 编译成 `Module`（不实例化，不占运行资源） |
//! | `start` | 实例化 → 调 `plugin_start` → 向 [`CapabilityBus`] 注册能力 |
//! | `render` / `dispatch` / `settings_changed` | 调同名导出，返回视图 JSON |
//! | 能力被其他插件调用 | `plugin_invoke`，参数里带 caller / depth |
//! | `stop` / `unload` | 调 `plugin_stop` → 注销能力 → 丢弃实例 |
//!
//! 隔离约定的落点：
//! - 每次调用都重设 fuel（见 [`crate::wasm_runtime`]），死循环会被 wasmtime 打断；
//! - 实例被 `Mutex` 保护且只用 `try_lock`：`A → host:bus → A` 这类自调用会直接
//!   返回「拒绝重入」，而不是把宿主锁死；
//! - 任何 trap / panic / 超时都转成 [`PluginHostError::Backend`]，外层
//!   `PluginHost` 会把该插件标成 `Faulted` 并保留错误文案供 UI 展示。

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, TryLockError},
    time::Duration,
};

use melody_core::plugin::{
    BusError, CapabilityBus, CapabilityHandler, CapabilityRequest, DiscoveredPlugin,
};
use melody_plugin_api::{PluginManifest, SettingsValues, UiEvent, ViewNode};
use serde_json::json;
use wasmtime::{Engine, Linker, Module};

use crate::{
    abi::{self, ContextKind},
    backend::PluginBackend,
    error::PluginHostError,
    host_api::HostApi,
    http::{CurlTransport, HttpRuntime, HttpTransport},
    kv::KvStore,
    notifications::NotificationSink,
    wasm_runtime::{self, CallLimits, LiveInstance, StoreState},
};

/// WASM 后端的类型标识。
pub const WASM_BACKEND_KIND: &str = "wasm";

/// WASM 后端配置。
pub struct WasmPluginConfig {
    /// 配置根目录（`<config_root>/plugins/` 与 `<config_root>/plugin-data/` 的父目录）。
    pub config_root: PathBuf,
    /// 单次调用指令配额。
    pub fuel_per_call: u64,
    /// 单次调用墙钟预算。
    pub call_timeout: Duration,
    /// 单实例线性内存上限。
    pub max_memory_bytes: usize,
    /// 通知接收器（宿主注入；缺省时 `host:notifications` 返回「未接入通知链路」）。
    pub notifications: Option<Arc<dyn NotificationSink>>,
    /// HTTP 传输层（缺省走系统 `curl`；测试可注入假实现）。
    pub http_transport: Option<Arc<dyn HttpTransport>>,
}

impl std::fmt::Debug for WasmPluginConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WasmPluginConfig")
            .field("config_root", &self.config_root)
            .field("fuel_per_call", &self.fuel_per_call)
            .field("call_timeout", &self.call_timeout)
            .field("max_memory_bytes", &self.max_memory_bytes)
            .field("notifications", &self.notifications.is_some())
            .field("http_transport", &self.http_transport.is_some())
            .finish()
    }
}

impl WasmPluginConfig {
    /// 默认配置。
    pub fn new(config_root: impl Into<PathBuf>) -> Self {
        Self {
            config_root: config_root.into(),
            fuel_per_call: wasm_runtime::DEFAULT_FUEL_PER_CALL,
            call_timeout: wasm_runtime::DEFAULT_CALL_TIMEOUT,
            max_memory_bytes: wasm_runtime::DEFAULT_MAX_MEMORY_BYTES,
            notifications: None,
            http_transport: None,
        }
    }

    /// 接入宿主通知链路。
    pub fn with_notifications(mut self, sink: Arc<dyn NotificationSink>) -> Self {
        self.notifications = Some(sink);
        self
    }

    /// 注入 HTTP 传输层。
    pub fn with_http_transport(mut self, transport: Arc<dyn HttpTransport>) -> Self {
        self.http_transport = Some(transport);
        self
    }

    /// 调整配额（测试用：把 fuel 调小可以快速复现死循环）。
    pub fn with_limits(mut self, fuel_per_call: u64, call_timeout: Duration) -> Self {
        self.fuel_per_call = fuel_per_call;
        self.call_timeout = call_timeout;
        self
    }
}

/// 一个插件的共享单元：模块 + Host API + 当前实例。
///
/// `Arc<PluginCell>` 同时被后端与 [`CapabilityBus`] 的处理器持有，因此
/// 「能力调用」和「UI 渲染」看到的是同一个实例。
struct PluginCell {
    plugin_id: String,
    manifest: PluginManifest,
    module: Module,
    api: Arc<HostApi>,
    limits: CallLimits,
    live: Mutex<Option<LiveInstance>>,
}

impl PluginCell {
    fn context(&self, kind: ContextKind, payload: serde_json::Value) -> String {
        abi::context_json(
            &self.plugin_id,
            kind,
            &self.api.settings_snapshot(),
            payload,
        )
    }

    fn lock_live(&self) -> Result<MutexGuard<'_, Option<LiveInstance>>, PluginHostError> {
        match self.live.try_lock() {
            Ok(guard) => Ok(guard),
            Err(TryLockError::WouldBlock) => Err(PluginHostError::Backend(format!(
                "插件 `{}` 正在执行中，拒绝重入调用",
                self.plugin_id
            ))),
            Err(TryLockError::Poisoned(poisoned)) => {
                // 锁中毒说明上一次调用 panic 过：宁可重启实例也不要复用旧状态。
                Ok(poisoned.into_inner())
            }
        }
    }

    fn call(
        &self,
        kind: ContextKind,
        payload: serde_json::Value,
    ) -> Result<Option<String>, PluginHostError> {
        let context = self.context(kind, payload);
        let mut guard = self.lock_live()?;
        let live = guard
            .as_mut()
            .ok_or_else(|| PluginHostError::NotRunning(self.plugin_id.clone()))?;
        live.call_export(kind.export(), &context, self.limits)
    }

    fn call_void(&self, export: &str) -> Result<(), PluginHostError> {
        let mut guard = self.lock_live()?;
        let live = guard
            .as_mut()
            .ok_or_else(|| PluginHostError::NotRunning(self.plugin_id.clone()))?;
        live.call_void(export, self.limits)
    }

    /// 丢弃实例（停机 / 启动失败回滚）。
    ///
    /// 只用 `try_lock`：万一此刻还有调用在跑（理论上不会，但绝不允许宿主卡死），
    /// 就只解绑总线，实例留到 `unload` 时随 `PluginCell` 一起释放。
    fn shutdown(&self) {
        match self.live.try_lock() {
            Ok(mut guard) => {
                if let Some(mut live) = guard.take() {
                    live.detach_bus();
                }
            }
            Err(TryLockError::Poisoned(poisoned)) => {
                if let Some(mut live) = poisoned.into_inner().take() {
                    live.detach_bus();
                }
            }
            Err(TryLockError::WouldBlock) => {
                tracing::warn!(
                    plugin = %self.plugin_id,
                    "插件仍在执行中，延后释放实例"
                );
            }
        }
        self.api.set_bus(None);
    }

    fn update_settings(&self, settings: &SettingsValues) {
        if let Ok(mut guard) = self.api.settings_handle().lock() {
            *guard = settings.clone();
        }
    }
}

/// 转发进沙箱的能力处理器。
struct WasmCapabilityHandler {
    cell: Arc<PluginCell>,
}

impl CapabilityHandler for WasmCapabilityHandler {
    fn invoke(&self, request: &CapabilityRequest<'_>) -> Result<String, BusError> {
        let params = serde_json::from_str::<serde_json::Value>(request.params_json)
            .unwrap_or_else(|_| serde_json::Value::String(request.params_json.to_string()));
        let payload = json!({
            "method": request.method,
            "caller": request.caller_id,
            "depth": request.depth,
            "params": params,
        });
        match self.cell.call(ContextKind::Invoke, payload) {
            Ok(Some(output)) => Ok(output),
            Ok(None) => Err(BusError::HandlerFailed(
                "插件未导出 `plugin_invoke`".to_string(),
            )),
            Err(error) => Err(BusError::HandlerFailed(error.to_string())),
        }
    }
}

/// Wasmtime 插件后端。
pub struct WasmPluginBackend {
    config: WasmPluginConfig,
    engine: Engine,
    linker: Linker<StoreState>,
    kv: Arc<KvStore>,
    http: Arc<HttpRuntime>,
    notifications: Option<Arc<dyn NotificationSink>>,
    cells: BTreeMap<String, Arc<PluginCell>>,
    authorized: BTreeMap<String, Vec<PathBuf>>,
}

impl std::fmt::Debug for WasmPluginBackend {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WasmPluginBackend")
            .field("config", &self.config)
            .field("plugins", &self.cells.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl WasmPluginBackend {
    /// 创建后端（引擎与链接器一次性初始化）。
    pub fn new(config: WasmPluginConfig) -> Result<Self, PluginHostError> {
        let engine = wasm_runtime::build_engine()?;
        let linker = wasm_runtime::build_linker(&engine)?;
        let kv = Arc::new(KvStore::new(&config.config_root));
        let transport: Arc<dyn HttpTransport> = config
            .http_transport
            .clone()
            .unwrap_or_else(|| Arc::new(CurlTransport));
        let http = Arc::new(HttpRuntime::new(transport));
        let notifications = config.notifications.clone();
        Ok(Self {
            config,
            engine,
            linker,
            kv,
            http,
            notifications,
            cells: BTreeMap::new(),
            authorized: BTreeMap::new(),
        })
    }

    /// 键值存储（诊断 / 测试）。
    pub fn kv(&self) -> &Arc<KvStore> {
        &self.kv
    }

    /// 已加载的插件 id。
    pub fn loaded_plugins(&self) -> Vec<&str> {
        self.cells.keys().map(String::as_str).collect()
    }

    /// 插件当前是否有活实例。
    pub fn is_live(&self, plugin_id: &str) -> bool {
        self.cells
            .get(plugin_id)
            .and_then(|cell| cell.live.lock().ok().map(|guard| guard.is_some()))
            .unwrap_or(false)
    }

    fn cell(&self, plugin_id: &str) -> Result<Arc<PluginCell>, PluginHostError> {
        self.cells
            .get(plugin_id)
            .cloned()
            .ok_or_else(|| PluginHostError::UnknownPlugin(plugin_id.to_string()))
    }

    fn create_cell(
        &self,
        plugin: &DiscoveredPlugin,
        settings: &SettingsValues,
    ) -> Result<Arc<PluginCell>, PluginHostError> {
        let plugin_id = plugin.id().to_string();
        let entry = plugin.entry_path.clone();
        // 入口大小上限已在扫描期校验；这里再兜一次，防止热替换后绕过扫描。
        let metadata = std::fs::metadata(&entry)
            .map_err(|error| PluginHostError::Backend(format!("读取插件入口失败：{error}")))?;
        if metadata.len() > melody_core::MAX_PLUGIN_ENTRY_BYTES {
            return Err(PluginHostError::Backend(format!(
                "插件入口 {} 字节超过上限 {}",
                metadata.len(),
                melody_core::MAX_PLUGIN_ENTRY_BYTES
            )));
        }
        let bytes = std::fs::read(&entry)
            .map_err(|error| PluginHostError::Backend(format!("读取插件入口失败：{error}")))?;
        let module = Module::from_binary(&self.engine, &bytes).map_err(|error| {
            PluginHostError::Backend(format!("插件 `{plugin_id}` 的 WASM 校验失败：{error}"))
        })?;
        let settings_handle = Arc::new(Mutex::new(settings.clone()));
        let api = Arc::new(HostApi::new(
            plugin_id.clone(),
            plugin.manifest.name.clone(),
            plugin.manifest.permissions.clone(),
            Arc::clone(&self.kv),
            Arc::clone(&self.http),
            self.notifications.clone(),
            settings_handle,
        ));
        api.set_authorized_roots(self.authorized.get(&plugin_id).cloned().unwrap_or_default());
        Ok(Arc::new(PluginCell {
            plugin_id,
            manifest: plugin.manifest.clone(),
            module,
            api,
            limits: CallLimits {
                fuel: self.config.fuel_per_call,
                timeout: self.config.call_timeout,
            },
            live: Mutex::new(None),
        }))
    }
}

impl PluginBackend for WasmPluginBackend {
    fn kind(&self) -> &'static str {
        WASM_BACKEND_KIND
    }

    fn load(
        &mut self,
        plugin: &DiscoveredPlugin,
        settings: &SettingsValues,
    ) -> Result<(), PluginHostError> {
        let cell = self.create_cell(plugin, settings)?;
        tracing::debug!(
            plugin = %plugin.id(),
            bytes = plugin.entry_bytes,
            "WASM 插件已加载（模块校验通过，尚未实例化）"
        );
        self.cells.insert(plugin.id().to_string(), cell);
        Ok(())
    }

    fn unload(&mut self, plugin_id: &str) -> Result<(), PluginHostError> {
        if let Some(cell) = self.cells.remove(plugin_id) {
            cell.shutdown();
        }
        Ok(())
    }

    fn start(
        &mut self,
        plugin: &DiscoveredPlugin,
        settings: &SettingsValues,
        bus: &Arc<CapabilityBus>,
    ) -> Result<(), PluginHostError> {
        let plugin_id = plugin.id().to_string();
        if !self.cells.contains_key(&plugin_id) {
            self.load(plugin, settings)?;
        }
        let cell = self.cell(&plugin_id)?;
        cell.update_settings(settings);
        cell.api
            .set_authorized_roots(self.authorized.get(&plugin_id).cloned().unwrap_or_default());
        cell.api.set_bus(Some(Arc::clone(bus)));

        let live = match wasm_runtime::instantiate(
            &self.engine,
            &self.linker,
            &cell.module,
            Arc::clone(&cell.api),
            self.config.max_memory_bytes,
        ) {
            Ok(live) => live,
            Err(error) => {
                cell.api.set_bus(None);
                return Err(error);
            }
        };
        match cell.live.lock() {
            Ok(mut guard) => *guard = Some(live),
            Err(poisoned) => *poisoned.into_inner() = Some(live),
        }

        // 可选启动钩子：失败同样按「插件坏了」处理。
        if let Err(error) = cell.call(ContextKind::Start, json!({})) {
            cell.shutdown();
            return Err(error);
        }
        if let Err(error) = bus.register_plugin(
            &cell.manifest,
            Arc::new(WasmCapabilityHandler {
                cell: Arc::clone(&cell),
            }),
        ) {
            cell.shutdown();
            return Err(PluginHostError::Bus(error));
        }
        tracing::info!(
            plugin = %plugin_id,
            capabilities = cell.manifest.exports.len(),
            "WASM 插件已启动"
        );
        Ok(())
    }

    fn stop(&mut self, plugin_id: &str, bus: &Arc<CapabilityBus>) -> Result<(), PluginHostError> {
        if let Some(cell) = self.cells.get(plugin_id) {
            // 只有活实例才需要跑停机钩子；启动失败回滚 / 重复停用时跳过，
            // 避免把「本来就没起来」写成一条误导性的 warn 日志。
            let live = cell
                .live
                .try_lock()
                .map(|guard| guard.is_some())
                .unwrap_or(false);
            if live {
                if let Err(error) = cell.call_void(abi::GUEST_STOP) {
                    tracing::warn!(plugin = %plugin_id, %error, "plugin_stop 执行失败（已忽略）");
                }
            }
            cell.shutdown();
        }
        match bus.unregister_plugin(plugin_id) {
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(plugin = %plugin_id, %error, "注销插件能力失败（已忽略）");
            }
        }
        Ok(())
    }

    fn render(
        &mut self,
        plugin_id: &str,
        settings: &SettingsValues,
    ) -> Result<ViewNode, PluginHostError> {
        let cell = self.cell(plugin_id)?;
        cell.update_settings(settings);
        match cell.call(ContextKind::Render, json!({}))? {
            Some(text) => parse_view(plugin_id, &text),
            None => Ok(missing_render_view(&cell.manifest)),
        }
    }

    fn dispatch(
        &mut self,
        plugin_id: &str,
        event: &UiEvent,
        settings: &SettingsValues,
    ) -> Result<Option<ViewNode>, PluginHostError> {
        let cell = self.cell(plugin_id)?;
        cell.update_settings(settings);
        let payload = json!({ "event": event });
        match cell.call(ContextKind::Dispatch, payload)? {
            Some(text) => {
                if text.trim() == "null" {
                    Ok(None)
                } else {
                    parse_view(plugin_id, &text).map(Some)
                }
            }
            None => Ok(None),
        }
    }

    fn settings_changed(
        &mut self,
        plugin_id: &str,
        settings: &SettingsValues,
    ) -> Result<Option<ViewNode>, PluginHostError> {
        let cell = self.cell(plugin_id)?;
        cell.update_settings(settings);
        match cell.call(ContextKind::SettingsChanged, json!({}))? {
            Some(text) => {
                if text.trim() == "null" {
                    Ok(None)
                } else {
                    parse_view(plugin_id, &text).map(Some)
                }
            }
            None => Ok(None),
        }
    }

    fn set_authorized_dirs(&mut self, dirs: &BTreeMap<String, Vec<PathBuf>>) {
        self.authorized = dirs.clone();
        for (plugin_id, cell) in &self.cells {
            cell.api
                .set_authorized_roots(dirs.get(plugin_id).cloned().unwrap_or_default());
        }
    }
}

fn parse_view(plugin_id: &str, text: &str) -> Result<ViewNode, PluginHostError> {
    serde_json::from_str::<ViewNode>(text).map_err(|error| {
        PluginHostError::Backend(format!("插件 `{plugin_id}` 返回的视图 JSON 非法：{error}"))
    })
}

fn missing_render_view(manifest: &PluginManifest) -> ViewNode {
    ViewNode::Empty {
        title: format!("{} 没有导出界面", manifest.name),
        description: Some(
            "WASM 插件需要导出 `plugin_render(ctx_ptr, ctx_len) -> i64` 才能渲染界面".to_string(),
        ),
    }
}
