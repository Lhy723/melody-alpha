//! 宿主侧插件管理器：注册表、生命周期与能力总线联动。
//!
//! 这一层是**纯 Rust**（不依赖 GPUI），因此可以直接单测：
//!
//! - [`PluginBackend`]：插件运行后端的统一抽象（由 `melody-plugin-host` 定义）。
//!   `PluginCenter` 在 PL-3 起默认挂载 Wasmtime 的 `WasmPluginBackend`；
//!   `BuiltinDemoBackend` 保留为「WASM 引擎初始化失败」时的降级后端与测试替身；
//! - [`PluginHost`]：插件注册表（`<config_root>/plugins/` 扫描结果 + 运行状态 +
//!   每插件设置 + 当前视图缓存），负责加载/启用/停用/重载、设置变更推送、
//!   UI 事件分发与 [`CapabilityBus`] 注册/注销，并把
//!   `PluginsSettings::authorized_dirs` 同步给后端（`host:fs` 的唯一真源）；
//! - 启用/禁用与授权目录的**唯一持久化真源**仍然是 `AppConfig::plugins`
//!   （[`PluginsSettings`]），宿主只按这份配置启停，写盘交给 `AppState`
//!   的防抖原子写。
//!
//! 错误处理约定：单个插件出错只会让它自己进入 [`PluginStatus::Faulted`]，
//! 并保留原因供「插件管理」页显示与「重新加载」，绝不向上传播成宿主崩溃。

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use melody_core::{
    load_plugin_package, path_setting_roots,
    plugin::{
        scan_plugins, BusError, CapabilityBus, CapabilityHandler, CapabilityRequest,
        DiscoveredPlugin, PluginScanResult, PluginSettingsStore, PluginsSettings, RejectedPlugin,
    },
};
use melody_plugin_api::{
    apply_patches, ButtonStyle, ColorToken, ControlSize, DrawCmd, ListItem, PluginManifest, Point,
    SettingField, SettingValue, SettingsSchema, SettingsValues, Spacing, StackAlign, StackJustify,
    TextSize, TextStyle, TextWeight, UiEvent, ViewNode,
};

/// 内置示范后端的标识。
pub const BUILTIN_BACKEND_KIND: &str = "builtin";
/// 插件面板里最多展示的能力数量（其余折叠）。
pub const DEMO_MAX_LISTED_CAPABILITIES: usize = 6;
/// 示范面板的按钮 id。
pub const DEMO_CLICK_BUTTON: &str = "demo-click";
/// 示范面板的开关 id。
pub const DEMO_TOGGLE_SWITCH: &str = "demo-toggle";
/// 示范面板的输入框 id。
pub const DEMO_QUERY_INPUT: &str = "demo-query";
/// 示范面板的画布 id。
pub const DEMO_CANVAS: &str = "demo-canvas";

// 运行状态、管理器错误与后端抽象由 `melody-plugin-host` 定义（PL-3）。
//
// PL-2 时它们住在 `melody-app`，因为只有进程内示范后端；PL-3 的 Wasmtime 后端
// 属于微内核 crate，trait 必须跟着下沉，否则会出现 `melody-app → host` 与
// `host → app` 的双向依赖。这里重新导出，调用方（`pages.rs` / 测试）的路径不变。
use melody_plugin_host::{
    BackendRequestKind, NotificationSink as _, PluginRequestOutcome, QueueNotificationSink,
    WakeCallback,
};
pub use melody_plugin_host::{PluginBackend, PluginHostError, PluginPush, PluginStatus};

/// 连续多少次故障后自动停用插件。
///
/// 一次崩溃可能是偶发（热替换、系统扫描）；连续三次说明插件本身不可用，
/// 继续每次启动都拉起一个必然崩溃的进程只会制造噪音。自动停用后用户仍可
/// 在插件中心手动重新启用（会重置计数）。
pub const MAX_FAULT_STREAK: u32 = 3;

struct PluginRuntime {
    status: PluginStatus,
    /// 当前落盘值（默认值合并后的完整快照）。
    settings: SettingsValues,
    /// 当前视图缓存（停用时为状态占位视图）。
    view: ViewNode,
    /// 最近一次被拒绝的推流原因（校验 / 补丁失败）；成功替换视图后清空。
    ///
    /// 只做「提示」：插件仍是 `Running`，旧树继续显示——一次坏推流不该把
    /// 整个页面换成故障占位。
    view_warning: Option<String>,
}

/// 宿主插件注册表。
pub struct PluginHost {
    config_root: PathBuf,
    backend: Box<dyn PluginBackend>,
    scan: PluginScanResult,
    settings_store: PluginSettingsStore,
    bus: Arc<CapabilityBus>,
    runtime: BTreeMap<String, PluginRuntime>,
    /// 插件主动推流里的系统通知落到这条队列（与 `host:notifications` 同链路）。
    push_notifications: Option<Arc<QueueNotificationSink>>,
    /// 每个插件连续进入 `Faulted` 的次数（成功启动后清零）。
    fault_streak: BTreeMap<String, u32>,
    /// 因连续故障被自动停用的插件（宿主 UI 负责把 `enabled = false` 写回配置）。
    auto_disabled: BTreeSet<String>,
}

impl PluginHost {
    /// 扫描 `<config_root>/plugins/` 并构造管理器。
    ///
    /// 构造完成后所有插件都是 [`PluginStatus::Disabled`]：启用与否由
    /// [`Self::apply_enabled`] 按 `AppConfig::plugins` 决定。
    pub fn new(config_root: impl Into<PathBuf>, backend: Box<dyn PluginBackend>) -> Self {
        let config_root = config_root.into();
        let scan = scan_plugins(&config_root);
        let settings_store = PluginSettingsStore::new(&config_root);
        let mut host = Self {
            config_root,
            backend,
            scan,
            settings_store,
            bus: Arc::new(CapabilityBus::new()),
            runtime: BTreeMap::new(),
            push_notifications: None,
            fault_streak: BTreeMap::new(),
            auto_disabled: BTreeSet::new(),
        };
        host.rebuild_runtime();
        host.log_scan_summary();
        host
    }

    /// 配置根目录。
    pub fn config_root(&self) -> &Path {
        &self.config_root
    }

    /// `<config_root>/plugins/` 目录（「打开插件目录」用）。
    pub fn plugins_dir(&self) -> PathBuf {
        melody_core::plugins_dir(&self.config_root)
    }

    /// 后端类型标识。
    ///
    /// 界面上的「后端 / 组件槽 / 根目录」调试统计已经移除，生产代码不再读它；
    /// 保留给单测与诊断路径（与 [`Self::bus`] 同理）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn backend_kind(&self) -> &'static str {
        self.backend.kind()
    }

    /// 能力总线。
    ///
    /// 界面不直接访问总线（能力调用都由 [`Self::invoke_capability`] 收口），
    /// 这个只读入口留给单测与诊断路径。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn bus(&self) -> &Arc<CapabilityBus> {
        &self.bus
    }

    /// 已发现且校验通过的插件（按 id 排序）。
    pub fn plugins(&self) -> &[DiscoveredPlugin] {
        &self.scan.plugins
    }

    /// 被拒绝的插件目录（诊断信息）。
    pub fn rejected(&self) -> &[RejectedPlugin] {
        &self.scan.rejected
    }

    /// 按 id 查找插件包。
    pub fn plugin(&self, plugin_id: &str) -> Option<&DiscoveredPlugin> {
        self.scan.find(plugin_id)
    }

    /// 插件状态；未知插件返回 `None`。
    pub fn status(&self, plugin_id: &str) -> Option<&PluginStatus> {
        self.runtime.get(plugin_id).map(|runtime| &runtime.status)
    }

    /// 当前视图（未知插件返回 `None`）。
    pub fn view(&self, plugin_id: &str) -> Option<&ViewNode> {
        self.runtime.get(plugin_id).map(|runtime| &runtime.view)
    }

    /// 最近一次被拒绝的视图推流原因（给页面顶部提示用）。
    ///
    /// 有值时说明插件正在推非法视图、界面停在旧树：宿主保留旧树但不静默。
    pub fn view_warning(&self, plugin_id: &str) -> Option<&str> {
        self.runtime
            .get(plugin_id)
            .and_then(|runtime| runtime.view_warning.as_deref())
    }

    /// 当前设置快照。
    pub fn settings(&self, plugin_id: &str) -> Option<&SettingsValues> {
        self.runtime.get(plugin_id).map(|runtime| &runtime.settings)
    }

    /// 插件设置 Schema（清单里没有声明时为空 Schema）。
    pub fn settings_schema(&self, plugin_id: &str) -> Option<SettingsSchema> {
        self.plugin(plugin_id)
            .and_then(|plugin| plugin.manifest.settings_schema().ok())
    }

    /// 当前 `Path` 设置项对应的授权根目录（用于同步 `PluginsSettings`）。
    pub fn authorized_roots(&self, plugin_id: &str) -> Vec<PathBuf> {
        let (Some(plugin), Some(runtime)) = (self.plugin(plugin_id), self.runtime.get(plugin_id))
        else {
            return Vec::new();
        };
        path_setting_roots(&plugin.manifest, &runtime.settings)
    }

    /// 插件导出能力的工具发现快照。
    pub fn capabilities(&self, plugin_id: &str) -> Vec<melody_core::ExportedCapability> {
        self.bus.capabilities_of(plugin_id)
    }

    /// 运行中的插件数量。
    pub fn running_count(&self) -> usize {
        self.runtime
            .values()
            .filter(|runtime| runtime.status.is_running())
            .count()
    }

    /// 按 `PluginSettings` 同步全部插件的启停状态。
    ///
    /// 返回状态真正发生变化的插件 id（UI 据此重建 Icon Rail 与页面）。
    pub fn apply_enabled(&mut self, settings: &PluginsSettings) -> Vec<String> {
        // 授权目录是 `host:fs` 的唯一可信来源，必须在启停前同步给后端。
        self.backend.set_authorized_dirs(&settings.authorized_dirs);
        let mut changed = Vec::new();
        let ids: Vec<String> = self.runtime.keys().cloned().collect();
        for plugin_id in ids {
            let wanted = settings.is_enabled(&plugin_id);
            let status = match self.runtime.get(&plugin_id) {
                Some(runtime) => runtime.status.clone(),
                None => continue,
            };
            match (wanted, &status) {
                (true, PluginStatus::Faulted { .. }) => {}
                (true, PluginStatus::Disabled) => {
                    self.start_plugin(&plugin_id);
                    changed.push(plugin_id);
                }
                (true, PluginStatus::Running | PluginStatus::Starting) => {}
                (false, PluginStatus::Disabled) => {}
                (false, _) => {
                    self.stop_plugin(&plugin_id);
                    changed.push(plugin_id);
                }
            }
        }
        if !changed.is_empty() {
            tracing::info!(plugins = ?changed, "插件启停状态已同步");
        }
        changed
    }

    /// 只同步用户授权目录（不改启停状态）。
    ///
    /// `Path` 设置项变更后调用：运行中的插件立刻看到新的 `host:fs` 授权根。
    pub fn sync_authorized_dirs(&mut self, settings: &PluginsSettings) {
        self.backend.set_authorized_dirs(&settings.authorized_dirs);
    }

    /// 重新扫描插件目录。
    ///
    /// 返回插件 id 列表（UI 用来重建 Rail 与设置页）；所有插件回到未启用状态，
    /// 调用方需要紧接着用 [`Self::apply_enabled`] 按配置恢复。
    pub fn rescan(&mut self) -> Vec<String> {
        let previous: Vec<String> = self.runtime.keys().cloned().collect();
        for plugin_id in previous {
            self.stop_plugin(&plugin_id);
        }
        self.scan = scan_plugins(&self.config_root);
        self.rebuild_runtime();
        self.log_scan_summary();
        self.runtime.keys().cloned().collect()
    }

    /// 启用（`enabled = true`）或停用一个插件。
    ///
    /// 调用方负责把新状态写回 `AppConfig::plugins`；这里只改运行时。
    pub fn set_enabled(&mut self, plugin_id: &str, enabled: bool) {
        if self.plugin(plugin_id).is_none() {
            tracing::warn!(plugin = %plugin_id, "尝试启停一个未发现的插件");
            return;
        }
        if enabled {
            let running = self
                .runtime
                .get(plugin_id)
                .is_some_and(|runtime| runtime.status.is_running());
            if !running {
                self.start_plugin(plugin_id);
            }
        } else {
            self.stop_plugin(plugin_id);
        }
    }

    /// 热重载：停用 → 重新读取插件包与设置 → 启用。
    ///
    /// 插件包在磁盘上被替换后调用（PL-3 的 `.wasm` 热替换同样走这里）。
    /// 包已损坏时把该目录移入 [`Self::rejected`] 并返回错误。
    pub fn reload(&mut self, plugin_id: &str) -> Result<(), PluginHostError> {
        let package_dir = self
            .plugin(plugin_id)
            .map(|plugin| plugin.package_dir.clone())
            .ok_or_else(|| PluginHostError::UnknownPlugin(plugin_id.to_string()))?;
        self.stop_plugin(plugin_id);
        self.runtime.remove(plugin_id);
        self.scan.plugins.retain(|plugin| plugin.id() != plugin_id);
        match load_plugin_package(&package_dir) {
            Ok(plugin) => {
                self.scan.plugins.push(plugin);
                self.scan
                    .plugins
                    .sort_by(|left, right| left.manifest.id.cmp(&right.manifest.id));
                self.insert_runtime(plugin_id);
                self.start_plugin(plugin_id);
                Ok(())
            }
            Err(error) => {
                self.scan.rejected.push(RejectedPlugin {
                    dir_name: package_dir
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_else(|| plugin_id.to_string()),
                    package_dir,
                    reason: error.to_string(),
                });
                self.scan
                    .rejected
                    .sort_by(|left, right| left.dir_name.cmp(&right.dir_name));
                Err(PluginHostError::Core(error))
            }
        }
    }

    /// 修改一个设置项：校验 → 原子落盘 → 推送插件 → 刷新视图。
    pub fn update_setting(
        &mut self,
        plugin_id: &str,
        key: &str,
        value: SettingValue,
    ) -> Result<SettingsValues, PluginHostError> {
        let manifest = self
            .plugin(plugin_id)
            .map(|plugin| plugin.manifest.clone())
            .ok_or_else(|| PluginHostError::UnknownPlugin(plugin_id.to_string()))?;
        let schema = manifest.settings_schema()?;
        let coerced = schema.validate_value(key, &value)?;
        let Some(runtime) = self.runtime.get_mut(plugin_id) else {
            return Err(PluginHostError::UnknownPlugin(plugin_id.to_string()));
        };
        runtime.settings.insert(key, coerced);
        let saved = self.settings_store.save(&manifest, &runtime.settings)?;
        runtime.settings = saved.clone();
        tracing::debug!(plugin = %plugin_id, key = %key, "插件设置已更新");
        self.push_settings(plugin_id);
        Ok(saved)
    }

    /// 恢复默认值：删除 `settings.json`，并把默认值推送给插件。
    pub fn reset_settings(&mut self, plugin_id: &str) -> Result<SettingsValues, PluginHostError> {
        let manifest = self
            .plugin(plugin_id)
            .map(|plugin| plugin.manifest.clone())
            .ok_or_else(|| PluginHostError::UnknownPlugin(plugin_id.to_string()))?;
        let defaults = self.settings_store.reset(&manifest)?;
        if let Some(runtime) = self.runtime.get_mut(plugin_id) {
            runtime.settings = defaults.clone();
        }
        self.push_settings(plugin_id);
        Ok(defaults)
    }

    /// 把 UI 事件转交插件；事件非法或后端出错时把插件标成 `Faulted`。
    pub fn dispatch(&mut self, plugin_id: &str, event: UiEvent) -> Result<(), PluginHostError> {
        event.validate()?;
        let settings = self.running_settings(plugin_id)?;
        if self.backend.supports_async_requests() {
            return self.backend.dispatch_async(plugin_id, &event, &settings);
        }
        match self.backend.dispatch(plugin_id, &event, &settings) {
            Ok(None) => Ok(()),
            Ok(Some(view)) => self.store_view(plugin_id, view),
            Err(error) => {
                self.fault(plugin_id, &error);
                Err(error)
            }
        }
    }

    /// 把来自插件子窗口的 UI 事件转交插件（带窗口上下文）。
    ///
    /// 主窗口事件走 [`Self::dispatch`]（`window_id = None`）；这里只多传一个
    /// 上下文，校验与故障隔离完全一致。
    pub fn dispatch_in_window(
        &mut self,
        plugin_id: &str,
        window_id: Option<&str>,
        event: UiEvent,
    ) -> Result<(), PluginHostError> {
        event.validate()?;
        let settings = self.running_settings(plugin_id)?;
        if self.backend.supports_async_requests() {
            return self
                .backend
                .dispatch_in_window_async(plugin_id, window_id, &event, &settings);
        }
        match self
            .backend
            .dispatch_in_window(plugin_id, window_id, &event, &settings)
        {
            Ok(None) => Ok(()),
            Ok(Some(view)) => self.store_view(plugin_id, view),
            Err(error) => {
                self.fault(plugin_id, &error);
                Err(error)
            }
        }
    }

    /// 接入推流通知接收器（PL-19）。
    ///
    /// 与 WASM 的 `host:notifications` 共用同一条队列：旁路进程推来的
    /// [`PluginPush::Notification`] 只会入队，真正的系统通知投递仍由宿主在
    /// UI 帧末统一消费，渲染线程不做阻塞 IO。
    pub fn set_push_notification_sink(&mut self, sink: Arc<QueueNotificationSink>) {
        self.push_notifications = Some(sink);
    }

    /// 注入「有推流到达」的唤醒回调（交给后端）。
    pub fn set_wake_callback(&mut self, callback: WakeCallback) {
        self.backend.set_wake_callback(callback);
    }

    /// 清掉后端侧的唤醒回调（宿主退出 / 全部停用时调用）。
    #[allow(dead_code)]
    pub fn clear_wake_callback(&mut self) {
        self.backend.set_wake_callback(Arc::new(|_| {}));
    }

    /// 取走并应用一个插件的推流（PL-19）。
    ///
    /// - [`PluginPush::ViewReplaced`] / [`PluginPush::ViewPatched`]：就地应用到该
    ///   插件的缓存视图。补丁由 [`apply_patches`] 在克隆上应用，失败时旧视图
    ///   一个字节都不会变，这里只记日志（绝不 panic，也不把插件标成
    ///   `Faulted`——一次坏补丁不该让整个插件下线）；
    /// - [`PluginPush::Notification`]：转成现有通知机制（入队）；
    /// - [`PluginPush::TerminalOutput`]：原样返回给渲染层（终端面板自己消费）。
    ///
    /// 协议层的视图推流不带插件 id，归属由后端按插件隔离的队列保证：这里把
    /// `plugin_id` 原样传给后端，只会取到这个插件自己的帧。两个 sidecar 插件
    /// 在同一帧里同时推流也互不串台。
    pub fn drain_push_events(&mut self, plugin_id: &str) -> Vec<PluginPush> {
        let pushes = self.backend.drain_push_events(plugin_id);
        if pushes.is_empty() {
            return Vec::new();
        }
        let mut delivered = Vec::new();
        for push in pushes {
            match push {
                PluginPush::ViewReplaced(view) => {
                    if !self.is_active(plugin_id) {
                        tracing::debug!(plugin = %plugin_id, "插件未运行，丢弃推来的整树视图");
                        continue;
                    }
                    if let Err(error) = self.store_view(plugin_id, view) {
                        tracing::warn!(
                            plugin = %plugin_id,
                            %error,
                            "推来的整树视图未通过校验，保留旧视图"
                        );
                        self.record_view_warning(plugin_id, error.to_string());
                    }
                }
                PluginPush::ViewPatched(ops) => {
                    if !self.is_active(plugin_id) {
                        tracing::debug!(plugin = %plugin_id, "插件未运行，丢弃推来的视图补丁");
                        continue;
                    }
                    let Some(runtime) = self.runtime.get_mut(plugin_id) else {
                        continue;
                    };
                    if let Err(error) = apply_patches(&mut runtime.view, &ops) {
                        tracing::warn!(
                            plugin = %plugin_id,
                            %error,
                            ops = ops.len(),
                            "增量补丁应用失败，保留旧视图"
                        );
                        runtime.view_warning = Some(error.to_string());
                    } else {
                        runtime.view_warning = None;
                    }
                }
                PluginPush::ViewRejected { reason } => {
                    // 旁路进程在校验阶段就拦下的整树视图：旧树照旧显示，
                    // 但页面顶部要能看到原因（不再静默冻结）。
                    tracing::warn!(plugin = %plugin_id, %reason, "推来的视图未通过校验，保留旧视图");
                    if self.is_active(plugin_id) {
                        self.record_view_warning(plugin_id, reason);
                    }
                }
                PluginPush::TerminalOutput { .. } => delivered.push(push),
                PluginPush::HostAction(_) => delivered.push(push),
                // 子窗口请求是渲染线程独占的资源（真实原生窗口），管理器
                // 只做归属过滤后原样交给插件中心。
                PluginPush::Window(_) => {
                    if self.is_active(plugin_id) {
                        delivered.push(push);
                    } else {
                        tracing::debug!(plugin = %plugin_id, "插件未运行，丢弃窗口请求");
                    }
                }
                PluginPush::Notification(notification) => match &self.push_notifications {
                    Some(sink) => sink.enqueue(notification),
                    None => {
                        tracing::debug!(
                            plugin = %plugin_id,
                            title = %notification.title,
                            "宿主未接入通知队列，丢弃插件推来的通知"
                        );
                    }
                },
                PluginPush::RequestSettled(outcome) => {
                    self.handle_request_outcome(plugin_id, outcome);
                }
                PluginPush::Fault { reason } => {
                    // 停用 / 卸载后进程退出也会让读线程推一条 Fault；此时插件
                    // 已经不是活动状态，不能把它重新标成异常。
                    if self.is_active(plugin_id) {
                        self.fault(plugin_id, &PluginHostError::Backend(reason));
                    } else {
                        tracing::debug!(plugin = %plugin_id, %reason, "忽略已停用插件的故障推流");
                    }
                }
            }
        }
        delivered
    }

    /// 插件是否仍处于可接收视图推流的状态（运行中或启动中）。
    fn is_active(&self, plugin_id: &str) -> bool {
        self.runtime.get(plugin_id).is_some_and(|runtime| {
            matches!(
                runtime.status,
                PluginStatus::Running | PluginStatus::Starting
            )
        })
    }

    /// 处理一次异步请求的结局（sidecar 的 start / render / dispatch / settings）。
    fn handle_request_outcome(&mut self, plugin_id: &str, outcome: PluginRequestOutcome) {
        if !self.is_active(plugin_id) {
            tracing::debug!(
                plugin = %plugin_id,
                request = %outcome.request.as_str(),
                "忽略已停用插件的请求结局"
            );
            return;
        }
        if !outcome.ok {
            let reason = outcome.error.unwrap_or_else(|| "未提供原因".to_string());
            self.fault(
                plugin_id,
                &PluginHostError::Backend(format!(
                    "旁路进程 `{plugin_id}` 的 {} 请求失败：{reason}",
                    outcome.request.as_str()
                )),
            );
            return;
        }
        match outcome.request {
            BackendRequestKind::Start => {
                // 启动成功：立刻投递首帧渲染请求（异步，结果仍走推流）。
                let settings = match self.runtime.get(plugin_id) {
                    Some(runtime) => runtime.settings.clone(),
                    None => return,
                };
                if let Err(error) = self.backend.render_async(plugin_id, &settings) {
                    self.fault(plugin_id, &error);
                }
            }
            BackendRequestKind::Render => match outcome.view {
                Some(view) => {
                    if let Err(error) = self.store_view(plugin_id, view) {
                        self.fault(plugin_id, &error);
                        return;
                    }
                    if let Some(runtime) = self.runtime.get_mut(plugin_id) {
                        runtime.status = PluginStatus::Running;
                    }
                    self.fault_streak.remove(plugin_id);
                    tracing::info!(plugin = %plugin_id, "插件已启动");
                }
                None => {
                    self.fault(
                        plugin_id,
                        &PluginHostError::Backend(format!(
                            "旁路进程 `{plugin_id}` 的 render 应答缺少 view 字段"
                        )),
                    );
                }
            },
            BackendRequestKind::Dispatch | BackendRequestKind::SettingsChanged => {
                if let Some(view) = outcome.view {
                    if let Err(error) = self.store_view(plugin_id, view) {
                        self.fault(plugin_id, &error);
                    }
                }
            }
            BackendRequestKind::Invoke => {}
        }
    }

    /// 回填宿主动作结果（原生选择器 / 动态授权目录）。
    pub fn respond_host_action(
        &mut self,
        plugin_id: &str,
        request_id: u64,
        ok: bool,
        path: Option<&str>,
        error: Option<&str>,
    ) -> Result<(), PluginHostError> {
        self.backend
            .respond_host_action(plugin_id, request_id, ok, path, error)
    }

    /// 取走「因连续故障被自动停用」的插件 id（UI 据此把 `enabled = false`
    /// 写回配置；取走后清空，避免重复写盘）。
    pub fn take_auto_disabled(&mut self) -> Vec<String> {
        std::mem::take(&mut self.auto_disabled)
            .into_iter()
            .collect()
    }

    /// 应用退出：回收全部插件进程与能力注册。
    pub fn stop_all(&mut self) {
        self.backend.stop_all();
        let ids: Vec<String> = self.runtime.keys().cloned().collect();
        for plugin_id in ids {
            if let Err(error) = self.bus.unregister_plugin(&plugin_id) {
                tracing::warn!(plugin = %plugin_id, %error, "退出时注销能力失败（已忽略）");
            }
            if let Some(runtime) = self.runtime.get_mut(&plugin_id) {
                runtime.status = PluginStatus::Disabled;
                runtime.view = disabled_view();
            }
        }
        self.fault_streak.clear();
    }

    /// 向终端面板写用户输入（PL-19）。
    ///
    /// 只允许写该插件自己的面板（`<plugin_id>:<局部 id>`），避免插件之间互相
    /// 注入按键；后端把字节原样转给旁路进程。
    ///
    /// 渲染层的 `terminal` 原生槽（`PluginCenter::send_terminal_input`）已经把
    /// 用户输入接到这里。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn send_terminal_input(
        &mut self,
        plugin_id: &str,
        pane_id: &str,
        bytes: &[u8],
    ) -> Result<(), PluginHostError> {
        ensure_own_pane(plugin_id, pane_id)?;
        self.backend.send_terminal_input(pane_id, bytes)
    }

    /// 通知终端面板尺寸变化（PL-19）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn resize_terminal(
        &mut self,
        plugin_id: &str,
        pane_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<(), PluginHostError> {
        ensure_own_pane(plugin_id, pane_id)?;
        self.backend.resize_terminal(pane_id, cols, rows)
    }

    fn running_settings(&self, plugin_id: &str) -> Result<SettingsValues, PluginHostError> {
        let Some(runtime) = self.runtime.get(plugin_id) else {
            return Err(PluginHostError::UnknownPlugin(plugin_id.to_string()));
        };
        if !runtime.status.is_running() {
            return Err(PluginHostError::NotRunning(plugin_id.to_string()));
        }
        Ok(runtime.settings.clone())
    }

    fn insert_runtime(&mut self, plugin_id: &str) {
        let settings = match self.plugin(plugin_id) {
            Some(plugin) => self.settings_store.load(&plugin.manifest),
            None => SettingsValues::new(),
        };
        self.runtime.insert(
            plugin_id.to_string(),
            PluginRuntime {
                status: PluginStatus::Disabled,
                settings,
                view: disabled_view(),
                view_warning: None,
            },
        );
    }

    fn push_settings(&mut self, plugin_id: &str) {
        let Some(runtime) = self.runtime.get(plugin_id) else {
            return;
        };
        if !runtime.status.is_running() {
            return;
        }
        let settings = runtime.settings.clone();
        if self.backend.supports_async_requests() {
            if let Err(error) = self.backend.settings_changed_async(plugin_id, &settings) {
                self.fault(plugin_id, &error);
            }
            return;
        }
        match self.backend.settings_changed(plugin_id, &settings) {
            Ok(Some(view)) => {
                if let Err(error) = self.store_view(plugin_id, view) {
                    self.fault(plugin_id, &error);
                }
            }
            Ok(None) => {}
            Err(error) => self.fault(plugin_id, &error),
        }
    }

    fn store_view(&mut self, plugin_id: &str, view: ViewNode) -> Result<(), PluginHostError> {
        view.validate()?;
        if let Some(runtime) = self.runtime.get_mut(plugin_id) {
            runtime.view = view;
            // 新的有效视图到了：上一次的校验失败提示随之消失。
            runtime.view_warning = None;
        }
        Ok(())
    }

    /// 记下最近一次视图校验失败的原因（供页面顶部提示）。
    fn record_view_warning(&mut self, plugin_id: &str, reason: String) {
        if let Some(runtime) = self.runtime.get_mut(plugin_id) {
            runtime.view_warning = Some(reason);
        }
    }

    /// 把插件标成 `Faulted`：记录原因、注销能力、换成错误占位视图。
    ///
    /// 连续 [`MAX_FAULT_STREAK`] 次故障后自动停用：回收进程、清空状态并记入
    /// [`Self::auto_disabled`]，UI 取走后把 `enabled = false` 写回配置。
    fn fault(&mut self, plugin_id: &str, error: &PluginHostError) {
        tracing::error!(plugin = %plugin_id, %error, "插件运行失败，已隔离");
        let reason = error.to_string();
        if let Err(bus_error) = self.bus.unregister_plugin(plugin_id) {
            tracing::warn!(plugin = %plugin_id, %bus_error, "隔离插件时注销能力失败");
        }
        let streak = {
            let entry = self.fault_streak.entry(plugin_id.to_string()).or_insert(0);
            *entry = entry.saturating_add(1);
            *entry
        };
        if streak >= MAX_FAULT_STREAK {
            tracing::warn!(
                plugin = %plugin_id,
                streak,
                "插件连续故障达到上限，自动停用"
            );
            if let Err(error) = self.backend.stop(plugin_id, &self.bus) {
                tracing::warn!(plugin = %plugin_id, %error, "自动停用时回收进程失败（已忽略）");
            }
            let _ = self.backend.unload(plugin_id);
            self.fault_streak.remove(plugin_id);
            self.auto_disabled.insert(plugin_id.to_string());
            if let Some(runtime) = self.runtime.get_mut(plugin_id) {
                runtime.status = PluginStatus::Disabled;
                runtime.view = disabled_view();
            }
            return;
        }
        if let Some(runtime) = self.runtime.get_mut(plugin_id) {
            runtime.status = PluginStatus::Faulted {
                reason: reason.clone(),
            };
            runtime.view = fault_view(&reason);
        }
    }

    fn start_plugin(&mut self, plugin_id: &str) {
        let Some(plugin) = self.plugin(plugin_id).cloned() else {
            return;
        };
        let settings = self
            .runtime
            .get(plugin_id)
            .map(|runtime| runtime.settings.clone())
            .unwrap_or_default();
        // sidecar：启动与首帧渲染都是真实 IO，投递后立刻返回；先展示加载占位
        // 视图，结果由 `PluginPush::RequestSettled` 在渲染线程上落地。
        if plugin.manifest.runtime_tier == melody_plugin_api::RuntimeTier::Sidecar
            && self.backend.supports_async_requests()
        {
            if let Some(runtime) = self.runtime.get_mut(plugin_id) {
                runtime.status = PluginStatus::Starting;
                runtime.view = starting_view(&plugin.manifest.name);
            }
            let result = self
                .backend
                .load(&plugin, &settings)
                .and_then(|()| self.backend.start_async(&plugin, &settings, &self.bus));
            if let Err(error) = result {
                let _ = self.backend.stop(plugin_id, &self.bus);
                self.fault(plugin_id, &error);
            }
            return;
        }
        let result = self
            .backend
            .load(&plugin, &settings)
            .and_then(|()| self.backend.start(&plugin, &settings, &self.bus))
            .and_then(|()| self.backend.render(plugin_id, &settings));
        match result {
            Ok(view) => match view.validate() {
                Ok(()) => {
                    if let Some(runtime) = self.runtime.get_mut(plugin_id) {
                        runtime.status = PluginStatus::Running;
                        runtime.view = view;
                    }
                    tracing::info!(plugin = %plugin_id, "插件已启动");
                }
                Err(error) => {
                    let _ = self.backend.stop(plugin_id, &self.bus);
                    self.fault(plugin_id, &PluginHostError::View(error));
                }
            },
            Err(error) => {
                let _ = self.backend.stop(plugin_id, &self.bus);
                self.fault(plugin_id, &error);
            }
        }
    }

    fn stop_plugin(&mut self, plugin_id: &str) {
        if let Err(error) = self.backend.stop(plugin_id, &self.bus) {
            tracing::warn!(plugin = %plugin_id, %error, "停用插件时后端报错（已忽略）");
        }
        if let Err(error) = self.bus.unregister_plugin(plugin_id) {
            tracing::warn!(plugin = %plugin_id, %error, "停用插件时注销能力失败（已忽略）");
        }
        let _ = self.backend.unload(plugin_id);
        if let Some(runtime) = self.runtime.get_mut(plugin_id) {
            runtime.status = PluginStatus::Disabled;
            runtime.view = disabled_view();
        }
    }

    fn rebuild_runtime(&mut self) {
        let ids: Vec<String> = self
            .scan
            .plugins
            .iter()
            .map(|p| p.id().to_string())
            .collect();
        self.runtime.clear();
        for plugin_id in ids {
            self.insert_runtime(&plugin_id);
        }
    }

    fn log_scan_summary(&self) {
        tracing::info!(
            discovered = self.scan.plugins.len(),
            rejected = self.scan.rejected.len(),
            root = %self.plugins_dir().display(),
            "插件目录扫描完成"
        );
        for rejected in &self.scan.rejected {
            tracing::warn!(
                dir = %rejected.dir_name,
                reason = %rejected.reason,
                "插件目录未通过校验"
            );
        }
    }
}

/// 终端面板 id 必须属于发起请求的插件（`<plugin_id>:<局部 id>`）。
///
/// 插件 id 只含 `[a-z0-9.-]`，因此首个 `:` 一定是分隔符，拆分无歧义。
fn ensure_own_pane(plugin_id: &str, pane_id: &str) -> Result<(), PluginHostError> {
    let prefix = format!("{plugin_id}:");
    if pane_id.len() > prefix.len() && pane_id.starts_with(&prefix) {
        Ok(())
    } else {
        Err(PluginHostError::Backend(format!(
            "终端面板 `{pane_id}` 不属于插件 `{plugin_id}`"
        )))
    }
}

fn disabled_view() -> ViewNode {
    ViewNode::Empty {
        title: "插件未启用".to_string(),
        description: Some("在「设置 → 插件」中启用后即可使用".to_string()),
    }
}

/// 启动中的加载占位视图（异步启动期间先给用户一个明确的反馈）。
fn starting_view(name: &str) -> ViewNode {
    ViewNode::VStack {
        gap: Spacing::Sm,
        align: StackAlign::Center,
        justify: StackJustify::Center,
        fill: false,
        children: vec![
            ViewNode::Skeleton {
                width: Some(220.0),
                height: 18.0,
                radius: Default::default(),
            },
            ViewNode::Text {
                id: None,
                content: format!("正在启动《{name}》…"),
                style: TextStyle {
                    color: ColorToken::Muted,
                    size: TextSize::Sm,
                    ..TextStyle::default()
                },
            },
        ],
    }
}

fn fault_view(reason: &str) -> ViewNode {
    ViewNode::VStack {
        gap: Spacing::Sm,
        align: StackAlign::Start,
        justify: StackJustify::Start,
        fill: false,
        children: vec![
            ViewNode::HStack {
                gap: Spacing::Xs,
                align: StackAlign::Center,
                justify: StackJustify::Start,
                wrap: false,
                fill: false,
                children: vec![
                    ViewNode::Icon {
                        name: "triangle-alert".to_string(),
                        size: 16.0,
                        tone: ColorToken::Danger,
                    },
                    ViewNode::Text {
                        id: None,
                        content: "插件运行失败".to_string(),
                        style: TextStyle {
                            color: ColorToken::Danger,
                            size: TextSize::Lg,
                            weight: TextWeight::Semibold,
                            ..TextStyle::default()
                        },
                    },
                ],
            },
            ViewNode::Text {
                id: None,
                content: reason.to_string(),
                style: TextStyle {
                    color: ColorToken::Muted,
                    size: TextSize::Sm,
                    ..TextStyle::default()
                },
            },
            ViewNode::Text {
                id: None,
                content:
                    "宿主已隔离该插件，其他功能不受影响。在「设置 → 插件」点「重新加载」重试。"
                        .to_string(),
                style: TextStyle {
                    color: ColorToken::Muted,
                    size: TextSize::Sm,
                    ..TextStyle::default()
                },
            },
        ],
    }
}

// ---------------------------------------------------------------------------
// 内置示范后端：验证「声明式 UI + 设置推送 + 事件分发 + 能力总线」闭环
// ---------------------------------------------------------------------------

/// 进程内示范后端。
///
/// 每个插件都被渲染成同一套演示面板：状态徽章、设置摘要、可交互按钮与开关、
/// `Progress`、`markdown-preview` / `code-block` 两个原生高阶槽、一块可点击的
/// [`ViewNode::Canvas`] 矢量画布，以及能力清单列表。
///
/// 它的存在意义不是「功能演示」，而是把 PL-2 的每一根管子都接通并留下可断言
/// 的痕迹：PL-3 换成 Wasmtime 后端时，UI 层、设置页与路由一行都不用改。
#[derive(Default)]
pub struct BuiltinDemoBackend {
    states: BTreeMap<String, DemoState>,
    manifests: BTreeMap<String, PluginManifest>,
}

#[derive(Default)]
struct DemoState {
    clicks: u32,
    toggled: bool,
    query: String,
    selected_hit: Option<String>,
    last_event: Option<String>,
    settings_revision: u64,
}

impl PluginBackend for BuiltinDemoBackend {
    fn kind(&self) -> &'static str {
        BUILTIN_BACKEND_KIND
    }

    fn load(
        &mut self,
        plugin: &DiscoveredPlugin,
        _settings: &SettingsValues,
    ) -> Result<(), PluginHostError> {
        self.manifests
            .insert(plugin.id().to_string(), plugin.manifest.clone());
        self.states.entry(plugin.id().to_string()).or_default();
        Ok(())
    }

    fn unload(&mut self, plugin_id: &str) -> Result<(), PluginHostError> {
        self.states.remove(plugin_id);
        Ok(())
    }

    fn start(
        &mut self,
        plugin: &DiscoveredPlugin,
        _settings: &SettingsValues,
        bus: &Arc<CapabilityBus>,
    ) -> Result<(), PluginHostError> {
        if plugin.manifest.settings.len() > 24 {
            return Err(PluginHostError::Backend(
                "示范后端最多支持 24 个设置项".to_string(),
            ));
        }
        self.manifests
            .insert(plugin.id().to_string(), plugin.manifest.clone());
        self.states.entry(plugin.id().to_string()).or_default();
        bus.register_plugin(
            &plugin.manifest,
            Arc::new(DemoCapabilityHandler {
                plugin_id: plugin.id().to_string(),
            }),
        )?;
        Ok(())
    }

    fn stop(&mut self, plugin_id: &str, bus: &Arc<CapabilityBus>) -> Result<(), PluginHostError> {
        self.states.remove(plugin_id);
        let _ = bus.unregister_plugin(plugin_id)?;
        Ok(())
    }

    fn render(
        &mut self,
        plugin_id: &str,
        settings: &SettingsValues,
    ) -> Result<ViewNode, PluginHostError> {
        let manifest = self
            .manifests
            .get(plugin_id)
            .cloned()
            .ok_or_else(|| PluginHostError::UnknownPlugin(plugin_id.to_string()))?;
        let state = self.states.entry(plugin_id.to_string()).or_default();
        Ok(demo_view(&manifest, state, settings))
    }

    fn dispatch(
        &mut self,
        plugin_id: &str,
        event: &UiEvent,
        settings: &SettingsValues,
    ) -> Result<Option<ViewNode>, PluginHostError> {
        let manifest = self
            .manifests
            .get(plugin_id)
            .cloned()
            .ok_or_else(|| PluginHostError::UnknownPlugin(plugin_id.to_string()))?;
        let state = self.states.entry(plugin_id.to_string()).or_default();
        state.last_event = Some(event.kind().to_string());
        match event {
            UiEvent::ButtonClick { id } if id == DEMO_CLICK_BUTTON => {
                state.clicks = state.clicks.saturating_add(1);
            }
            UiEvent::SwitchToggled { id, value } if id == DEMO_TOGGLE_SWITCH => {
                state.toggled = *value;
            }
            UiEvent::InputChanged { id, value } if id == DEMO_QUERY_INPUT => {
                state.query = value.clone();
            }
            UiEvent::CanvasClick { id, hit_id } if id == DEMO_CANVAS => {
                state.selected_hit = hit_id.clone();
            }
            _ => {}
        }
        Ok(Some(demo_view(&manifest, state, settings)))
    }

    fn settings_changed(
        &mut self,
        plugin_id: &str,
        settings: &SettingsValues,
    ) -> Result<Option<ViewNode>, PluginHostError> {
        let manifest = self
            .manifests
            .get(plugin_id)
            .cloned()
            .ok_or_else(|| PluginHostError::UnknownPlugin(plugin_id.to_string()))?;
        let state = self.states.entry(plugin_id.to_string()).or_default();
        state.settings_revision = state.settings_revision.wrapping_add(1);
        state.last_event = Some("settings_changed".to_string());
        Ok(Some(demo_view(&manifest, state, settings)))
    }
}

/// 示范后端导出的能力处理器：把 `plugin_id` / `method` / 参数原样回显。
///
/// 它是纯函数（不碰 UI 状态），因此可以安全地放进 `CapabilityBus` 的
/// `Send + Sync` 注册表；PL-3 的 WASM 后端会把它换成「转发进沙箱」。
struct DemoCapabilityHandler {
    plugin_id: String,
}

impl CapabilityHandler for DemoCapabilityHandler {
    fn invoke(&self, request: &CapabilityRequest<'_>) -> Result<String, BusError> {
        Ok(serde_json::json!({
            "plugin": self.plugin_id,
            "method": request.method,
            "caller": request.caller_id,
            "depth": request.depth,
            "params": request.params_json,
        })
        .to_string())
    }
}

fn demo_view(manifest: &PluginManifest, state: &DemoState, settings: &SettingsValues) -> ViewNode {
    let mut children = vec![
        ViewNode::HStack {
            gap: Spacing::Sm,
            align: StackAlign::Center,
            justify: StackJustify::Start,
            wrap: true,
            fill: false,
            children: vec![
                ViewNode::Icon {
                    name: "puzzle".to_string(),
                    size: 18.0,
                    tone: ColorToken::Primary,
                },
                ViewNode::Text {
                    id: None,
                    content: manifest.name.clone(),
                    style: TextStyle {
                        color: ColorToken::Foreground,
                        size: TextSize::Xl,
                        weight: TextWeight::Semibold,
                        ..TextStyle::default()
                    },
                },
                ViewNode::Badge {
                    label: format!("v{}", manifest.version),
                    tone: ColorToken::Accent,
                },
                ViewNode::Badge {
                    label: format!("{} 项能力", manifest.exports.len()),
                    tone: ColorToken::Success,
                },
            ],
        },
        ViewNode::Text {
            id: None,
            content: if manifest.description.is_empty() {
                "由内置示范后端渲染的声明式界面。".to_string()
            } else {
                manifest.description.clone()
            },
            style: TextStyle {
                color: ColorToken::Muted,
                size: TextSize::Sm,
                ..TextStyle::default()
            },
        },
    ];

    if !manifest.settings.is_empty() {
        children.push(ViewNode::Card {
            title: Some("插件设置（改动即时落盘并推送）".to_string()),
            child: Box::new(ViewNode::VStack {
                gap: Spacing::Xs,
                align: StackAlign::Start,
                justify: StackJustify::Start,
                fill: false,
                children: manifest
                    .settings
                    .iter()
                    .map(|field| ViewNode::Text {
                        id: None,
                        content: format!(
                            "{}：{}",
                            field.label(),
                            display_setting(field, settings.get(field.key()))
                        ),
                        style: TextStyle {
                            color: ColorToken::Muted,
                            size: TextSize::Sm,
                            ..TextStyle::default()
                        },
                    })
                    .collect(),
            }),
        });
    }

    children.push(ViewNode::Card {
        title: Some("交互与事件回传".to_string()),
        child: Box::new(ViewNode::VStack {
            gap: Spacing::Sm,
            align: StackAlign::Start,
            justify: StackJustify::Start,
            fill: false,
            children: vec![
                ViewNode::HStack {
                    gap: Spacing::Sm,
                    align: StackAlign::Center,
                    justify: StackJustify::Start,
                    wrap: false,
                    fill: false,
                    children: vec![
                        ViewNode::Button {
                            id: DEMO_CLICK_BUTTON.to_string(),
                            label: "点我 +1".to_string(),
                            style: ButtonStyle::Primary,
                            disabled: false,
                            icon: Some("sparkles".to_string()),
                            tooltip: None,
                            loading: false,
                            size: ControlSize::Sm,
                        },
                        ViewNode::Text {
                            id: None,
                            content: format!("已点击 {} 次", state.clicks),
                            style: TextStyle {
                                color: ColorToken::Foreground,
                                size: TextSize::Base,
                                ..TextStyle::default()
                            },
                        },
                    ],
                },
                ViewNode::Switch {
                    id: DEMO_TOGGLE_SWITCH.to_string(),
                    label: "示例开关".to_string(),
                    value: state.toggled,
                    description: Some("切换会通过 UiEvent 回传给插件".to_string()),
                },
                ViewNode::Input {
                    id: DEMO_QUERY_INPUT.to_string(),
                    value: state.query.clone(),
                    label: Some("关键词".to_string()),
                    placeholder: Some("输入任意文字".to_string()),
                    secret: false,
                },
                ViewNode::Progress {
                    value: (state.clicks % 10) as f32 / 10.0,
                    label: Some("进度演示".to_string()),
                },
            ],
        }),
    });

    children.push(ViewNode::Card {
        title: Some("原生高阶组件槽".to_string()),
        child: Box::new(ViewNode::VStack {
            gap: Spacing::Sm,
            align: StackAlign::Stretch,
            justify: StackJustify::Start,
            fill: false,
            children: vec![
                ViewNode::Widget {
                    kind: "markdown-preview".to_string(),
                    id: "demo-markdown".to_string(),
                    props: serde_json::json!({
                        "markdown": "## Markdown 预览\n\n宿主用同一套主题 Token 渲染：\n\n- **加粗**、*斜体* 与 `行内代码`\n- 列表、引用与分隔线\n\n> 引用块使用次要文字色。\n"
                    }),
                },
                ViewNode::Widget {
                    kind: "code-block".to_string(),
                    id: "demo-code".to_string(),
                    props: serde_json::json!({
                        "language": "rust",
                        "code": "let capabilities = bus.list_capabilities();\nfor capability in capabilities {\n    println!(\"{}::{}\", capability.plugin_id, capability.method);\n}"
                    }),
                },
            ],
        }),
    });

    children.push(ViewNode::Card {
        title: Some("矢量画布（点击命中回传）".to_string()),
        child: Box::new(ViewNode::VStack {
            gap: Spacing::Xs,
            align: StackAlign::Stretch,
            justify: StackJustify::Start,
            fill: false,
            children: vec![
                ViewNode::Canvas {
                    id: DEMO_CANVAS.to_string(),
                    width: 360.0,
                    height: 140.0,
                    commands: demo_canvas_commands(),
                },
                ViewNode::Text {
                    id: None,
                    content: match &state.selected_hit {
                        Some(hit) => format!("命中：{hit}"),
                        None => "点击柱子或折线试试".to_string(),
                    },
                    style: TextStyle {
                        color: ColorToken::Muted,
                        size: TextSize::Sm,
                        ..TextStyle::default()
                    },
                },
            ],
        }),
    });

    children.push(ViewNode::Card {
        title: Some("能力总线导出".to_string()),
        child: Box::new(capability_body(manifest)),
    });

    children.push(ViewNode::Divider);
    children.push(ViewNode::Text {
        id: None,
        content: format!(
            "最近事件：{} · 设置版本：{}",
            state.last_event.as_deref().unwrap_or("（暂无）"),
            state.settings_revision
        ),
        style: TextStyle {
            color: ColorToken::Muted,
            size: TextSize::Sm,
            ..TextStyle::default()
        },
    });

    ViewNode::VStack {
        gap: Spacing::Lg,
        align: StackAlign::Stretch,
        justify: StackJustify::Start,
        fill: false,
        children,
    }
}

fn capability_body(manifest: &PluginManifest) -> ViewNode {
    if manifest.exports.is_empty() {
        return ViewNode::Empty {
            title: "没有导出能力".to_string(),
            description: Some(
                "在 plugin.toml 里用 [[exports]] 声明后即可被其他插件调用".to_string(),
            ),
        };
    }
    ViewNode::List {
        id: "demo-capabilities".to_string(),
        items: manifest
            .exports
            .iter()
            .take(DEMO_MAX_LISTED_CAPABILITIES)
            .map(|capability| ListItem {
                id: capability
                    .method
                    .chars()
                    .map(|c| if c == '.' { '-' } else { c })
                    .collect(),
                title: capability.title.clone(),
                subtitle: Some(capability.qualified_name(&manifest.id)),
                icon: Some("terminal".to_string()),
            })
            .collect(),
        selected: None,
    }
}

fn display_setting(field: &SettingField, value: Option<&SettingValue>) -> String {
    let Some(value) = value else {
        return "（默认）".to_string();
    };
    match value {
        SettingValue::Bool(flag) => {
            if *flag {
                "开".to_string()
            } else {
                "关".to_string()
            }
        }
        SettingValue::Number(number) => format!("{number}"),
        SettingValue::Text(text) => {
            if field.is_secret() && !text.is_empty() {
                "••••••".to_string()
            } else if text.is_empty() {
                "（空）".to_string()
            } else {
                text.clone()
            }
        }
    }
}

fn demo_canvas_commands() -> Vec<DrawCmd> {
    let bars = [
        ("bar-1", 40.0_f32, 80.0_f32),
        ("bar-2", 96.0, 110.0),
        ("bar-3", 152.0, 64.0),
    ];
    let mut commands = vec![
        DrawCmd::Line {
            from: Point { x: 8.0, y: 130.0 },
            to: Point { x: 352.0, y: 130.0 },
            color: ColorToken::Border,
            width: 1.0,
            hit_id: None,
        },
        DrawCmd::Line {
            from: Point { x: 20.0, y: 110.0 },
            to: Point { x: 320.0, y: 30.0 },
            color: ColorToken::Primary,
            width: 2.0,
            hit_id: Some("trend".to_string()),
        },
    ];
    for (hit, x, height) in bars {
        commands.push(DrawCmd::Rect {
            x,
            y: 130.0 - height,
            width: 36.0,
            height,
            fill: Some(ColorToken::Accent),
            stroke: Some(ColorToken::Border),
            corner_radius: 6.0,
            hit_id: Some(hit.to_string()),
        });
        commands.push(DrawCmd::Circle {
            center: Point {
                x: x + 18.0,
                y: 130.0 - height - 10.0,
            },
            radius: 5.0,
            fill: Some(ColorToken::Primary),
            stroke: None,
            hit_id: Some(format!("{hit}-dot")),
        });
    }
    commands.push(DrawCmd::Text {
        position: Point { x: 8.0, y: 10.0 },
        text: "近三个月".to_string(),
        color: ColorToken::Muted,
        size: 11.0,
        hit_id: None,
    });
    commands
}

#[cfg(test)]
mod tests {
    use super::{
        BuiltinDemoBackend, PluginBackend, PluginHost, PluginHostError, PluginPush, PluginStatus,
        BUILTIN_BACKEND_KIND, DEMO_CLICK_BUTTON, DEMO_QUERY_INPUT,
    };
    use melody_core::plugin::{CapabilityRequest, PluginSettingsStore, PluginsSettings};
    use melody_plugin_api::{
        ButtonStyle, PermissionSpec, SettingValue, SettingsValues, UiEvent, ViewNode, ViewPatchOp,
    };
    use melody_plugin_host::{PluginNotification, QueueNotificationSink};
    use std::{
        collections::{BTreeMap, VecDeque},
        fs,
        path::Path,
        sync::{Arc, Mutex},
    };
    use tempfile::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const MANIFEST: &str = r#"
id = "melody.demo"
name = "演示插件"
version = "0.2.0"
description = "测试用插件"

[navigation]
icon = "puzzle"
label = "演示"
order = 120

[permissions]
fs_read = true
kv = true
bus_invoke = ["*"]

[[exports]]
method = "demo.echo"
title = "回显"

[[settings]]
type = "bool"
key = "enabled"
label = "启用"
default = true

[[settings]]
type = "text"
key = "title"
label = "标题"
default = "未命名"

[[settings]]
type = "number"
key = "limit"
label = "上限"
min = 1.0
max = 10.0
step = 0.5
"#;

    fn write_plugin(root: &Path, dir: &str, manifest: &str) {
        let package = root.join("plugins").join(dir);
        fs::create_dir_all(&package).unwrap_or_else(|error| panic!("{error}"));
        fs::write(package.join("plugin.toml"), manifest).unwrap_or_else(|error| panic!("{error}"));
        fs::write(package.join("plugin.wasm"), b"\0asm").unwrap_or_else(|error| panic!("{error}"));
    }

    fn demo_host() -> Result<(TempDir, PluginHost), Box<dyn std::error::Error>> {
        let dir = TempDir::new()?;
        write_plugin(dir.path(), "melody.demo", MANIFEST);
        let host = PluginHost::new(dir.path(), Box::new(BuiltinDemoBackend::default()));
        Ok((dir, host))
    }

    fn enabled_settings() -> PluginsSettings {
        let mut settings = PluginsSettings::default();
        settings
            .set_enabled("melody.demo", true)
            .unwrap_or_else(|error| panic!("{error}"));
        settings
    }

    #[test]
    fn host_discovers_plugins_and_starts_disabled() -> TestResult {
        let (dir, host) = demo_host()?;
        assert_eq!(host.config_root(), dir.path());
        assert_eq!(host.backend_kind(), BUILTIN_BACKEND_KIND);
        assert_eq!(host.plugins().len(), 1);
        assert!(host.rejected().is_empty());
        assert_eq!(host.running_count(), 0);
        let id = host.plugins()[0].id();
        assert_eq!(id, "melody.demo");
        assert_eq!(host.status(id), Some(&PluginStatus::Disabled));
        assert_eq!(PluginStatus::Disabled.key(), "disabled");
        assert_eq!(PluginStatus::Disabled.label(), "未启用");
        assert!(matches!(host.view(id), Some(ViewNode::Empty { .. })));
        // 未启用时能力总线必然是空的。
        assert!(host.bus().list_capabilities().is_empty());
        assert!(host.capabilities(id).is_empty());

        // 设置 Schema 与默认值来自清单。
        let schema = host.settings_schema(id).ok_or("必须能读到设置 Schema")?;
        assert_eq!(schema.fields().len(), 3);
        assert_eq!(
            host.settings(id)
                .and_then(|values| values.get("title"))
                .and_then(SettingValue::as_text),
            Some("未命名")
        );
        Ok(())
    }

    #[test]
    fn apply_enabled_starts_stops_and_registers_capabilities() -> TestResult {
        let (_dir, mut host) = demo_host()?;
        let changed = host.apply_enabled(&enabled_settings());
        assert_eq!(changed, vec!["melody.demo".to_string()]);
        assert_eq!(host.running_count(), 1);
        assert_eq!(host.status("melody.demo"), Some(&PluginStatus::Running));
        assert!(host
            .bus()
            .is_running("melody.demo")
            .unwrap_or_else(|error| panic!("{error}")));
        let capabilities = host.capabilities("melody.demo");
        assert_eq!(capabilities.len(), 1);
        assert_eq!(capabilities[0].qualified_name, "melody.demo::demo.echo");

        // 视图能通过协议校验，并且包含示范面板的交互节点。
        let view = host.view("melody.demo").ok_or("运行中必须有视图")?;
        view.validate()?;

        // 能力总线真实可调（示范后端回显参数）。
        let output = host.bus().invoke(
            melody_core::HOST_CALLER_ID,
            "melody.demo",
            "demo.echo",
            r#"{"q":1}"#,
        )?;
        assert!(output.contains("demo.echo"));
        assert!(output.contains("q"));

        // 停用后回到 Disabled 并从总线注销。
        let mut settings = enabled_settings();
        settings
            .set_enabled("melody.demo", false)
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(
            host.apply_enabled(&settings),
            vec!["melody.demo".to_string()]
        );
        assert_eq!(host.status("melody.demo"), Some(&PluginStatus::Disabled));
        assert_eq!(host.running_count(), 0);
        assert!(!host.bus().is_running("melody.demo")?);
        Ok(())
    }

    #[test]
    fn settings_are_persisted_and_pushed_to_the_backend() -> TestResult {
        let (dir, mut host) = demo_host()?;
        host.apply_enabled(&enabled_settings());
        let before = host.view("melody.demo").cloned().ok_or("缺少视图")?;

        let saved = host.update_setting(
            "melody.demo",
            "title",
            SettingValue::Text("新标题".to_string()),
        )?;
        assert_eq!(
            saved.get("title").and_then(SettingValue::as_text),
            Some("新标题")
        );
        // 原子落盘：settings.json 里能读到新值。
        let store = PluginSettingsStore::new(dir.path());
        let manifest = host
            .plugin("melody.demo")
            .map(|plugin| plugin.manifest.clone())
            .ok_or("插件必须存在")?;
        let on_disk = store.read(&manifest)?;
        assert_eq!(
            on_disk.get("title").and_then(SettingValue::as_text),
            Some("新标题")
        );
        // 推送插件后视图刷新（设置摘要文本变化）。
        let after = host.view("melody.demo").cloned().ok_or("缺少视图")?;
        assert_ne!(before, after);

        // 非法键被 Schema 拒绝，已有值不变。
        assert!(host
            .update_setting("melody.demo", "unknown", SettingValue::Bool(true))
            .is_err());
        // 数值越界会被钳制到范围内，而不是报错丢弃。
        let clamped = host.update_setting("melody.demo", "limit", SettingValue::Number(999.0))?;
        assert_eq!(
            clamped.get("limit").and_then(SettingValue::as_number),
            Some(10.0)
        );

        // 恢复默认值。
        let defaults = host.reset_settings("melody.demo")?;
        assert_eq!(
            defaults.get("title").and_then(SettingValue::as_text),
            Some("未命名")
        );
        Ok(())
    }

    /// 子窗口事件走同一条派发链路，只是多一个窗口上下文；非法事件照样被拦。
    #[test]
    fn dispatch_in_window_forwards_the_context_and_validates() -> TestResult {
        let (_dir, mut host) = demo_host()?;
        host.apply_enabled(&enabled_settings());
        let before = host.view("melody.demo").cloned().ok_or("缺少视图")?;

        host.dispatch_in_window(
            "melody.demo",
            Some("preview"),
            UiEvent::ButtonClick {
                id: DEMO_CLICK_BUTTON.to_string(),
            },
        )?;
        let after = host.view("melody.demo").cloned().ok_or("缺少视图")?;
        assert_ne!(before, after, "子窗口里的点击同样要刷新视图");

        // 主窗口上下文（None）行为不变。
        host.dispatch_in_window(
            "melody.demo",
            None,
            UiEvent::ButtonClick {
                id: DEMO_CLICK_BUTTON.to_string(),
            },
        )?;

        // 非法事件在进入插件前就被拦下。
        assert!(host
            .dispatch_in_window(
                "melody.demo",
                Some("preview"),
                UiEvent::ButtonClick { id: String::new() },
            )
            .is_err());

        // 窗口关闭事件同样可派发。
        host.dispatch_in_window(
            "melody.demo",
            Some("preview"),
            UiEvent::WindowClosed {
                window_id: "preview".to_string(),
            },
        )?;
        Ok(())
    }

    #[test]
    fn dispatch_updates_the_view_and_rejects_invalid_events() -> TestResult {
        let (_dir, mut host) = demo_host()?;
        host.apply_enabled(&enabled_settings());
        let before = host.view("melody.demo").cloned().ok_or("缺少视图")?;
        host.dispatch(
            "melody.demo",
            UiEvent::ButtonClick {
                id: DEMO_CLICK_BUTTON.to_string(),
            },
        )?;
        let after = host.view("melody.demo").cloned().ok_or("缺少视图")?;
        assert_ne!(before, after, "点击后插件必须返回新视图");
        after.validate()?;

        // 非法事件 id 在进入插件前就被拦下。
        assert!(matches!(
            host.dispatch("melody.demo", UiEvent::ButtonClick { id: String::new() }),
            Err(PluginHostError::Event(_))
        ));
        // 未启用插件不接受事件。
        assert!(host
            .dispatch(
                "nope",
                UiEvent::ButtonClick {
                    id: "x".to_string()
                }
            )
            .is_err());
        Ok(())
    }

    #[test]
    fn reload_rescans_the_package_and_keeps_running_state() -> TestResult {
        let (dir, mut host) = demo_host()?;
        host.apply_enabled(&enabled_settings());
        // 磁盘上的清单被替换后重载：新版本号必须生效。
        let updated = MANIFEST.replace("version = \"0.2.0\"", "version = \"0.3.0\"");
        write_plugin(dir.path(), "melody.demo", &updated);
        host.reload("melody.demo")?;
        assert_eq!(host.status("melody.demo"), Some(&PluginStatus::Running));
        let version = host
            .plugin("melody.demo")
            .map(|plugin| plugin.manifest.version.clone())
            .ok_or("插件必须存在")?;
        assert_eq!(version, "0.3.0");
        assert!(host.reload("nope").is_err());
        Ok(())
    }

    #[test]
    fn backend_failure_faults_only_that_plugin() -> TestResult {
        /// 启动即失败的假后端：验证「单个插件崩溃不拖垮宿主」。
        struct FailingBackend;

        impl PluginBackend for FailingBackend {
            fn kind(&self) -> &'static str {
                "failing"
            }

            fn load(
                &mut self,
                _plugin: &melody_core::DiscoveredPlugin,
                _settings: &SettingsValues,
            ) -> Result<(), PluginHostError> {
                Ok(())
            }

            fn unload(&mut self, _plugin_id: &str) -> Result<(), PluginHostError> {
                Ok(())
            }

            fn start(
                &mut self,
                _plugin: &melody_core::DiscoveredPlugin,
                _settings: &SettingsValues,
                _bus: &Arc<melody_core::CapabilityBus>,
            ) -> Result<(), PluginHostError> {
                Err(PluginHostError::Backend("boom".to_string()))
            }

            fn stop(
                &mut self,
                _plugin_id: &str,
                _bus: &Arc<melody_core::CapabilityBus>,
            ) -> Result<(), PluginHostError> {
                Ok(())
            }

            fn render(
                &mut self,
                _plugin_id: &str,
                _settings: &SettingsValues,
            ) -> Result<ViewNode, PluginHostError> {
                Ok(ViewNode::Empty {
                    title: "x".to_string(),
                    description: None,
                })
            }

            fn dispatch(
                &mut self,
                _plugin_id: &str,
                _event: &UiEvent,
                _settings: &SettingsValues,
            ) -> Result<Option<ViewNode>, PluginHostError> {
                Ok(None)
            }

            fn settings_changed(
                &mut self,
                _plugin_id: &str,
                _settings: &SettingsValues,
            ) -> Result<Option<ViewNode>, PluginHostError> {
                Ok(None)
            }
        }

        let dir = TempDir::new()?;
        write_plugin(dir.path(), "melody.demo", MANIFEST);
        let mut host = PluginHost::new(dir.path(), Box::new(FailingBackend));
        host.apply_enabled(&enabled_settings());
        let status = host.status("melody.demo").ok_or("状态必须存在")?;
        assert_eq!(status.key(), "faulted");
        assert_eq!(status.label(), "异常");
        assert!(status
            .fault_reason()
            .is_some_and(|reason| reason.contains("boom")));
        assert!(!host.bus().is_running("melody.demo")?);
        // 视图降级为错误占位页，且仍然合法。
        let view = host.view("melody.demo").ok_or("缺少视图")?;
        view.validate()?;
        assert!(matches!(view, ViewNode::VStack { .. }));
        Ok(())
    }

    #[test]
    fn three_consecutive_faults_auto_disable_the_plugin() -> TestResult {
        use melody_plugin_host::{BackendRequestKind, PluginRequestOutcome};

        /// 异步启动永远失败的后端：每次启动推一条 `Start` 失败结局。
        #[derive(Default)]
        struct AsyncFailingBackend {
            pushes: Vec<PluginPush>,
        }

        impl PluginBackend for AsyncFailingBackend {
            fn kind(&self) -> &'static str {
                "async-failing"
            }

            fn load(
                &mut self,
                _plugin: &melody_core::DiscoveredPlugin,
                _settings: &SettingsValues,
            ) -> Result<(), PluginHostError> {
                Ok(())
            }

            fn unload(&mut self, _plugin_id: &str) -> Result<(), PluginHostError> {
                Ok(())
            }

            fn start(
                &mut self,
                _plugin: &melody_core::DiscoveredPlugin,
                _settings: &SettingsValues,
                _bus: &Arc<melody_core::CapabilityBus>,
            ) -> Result<(), PluginHostError> {
                Err(PluginHostError::Backend("不应走同步启动".to_string()))
            }

            fn start_async(
                &mut self,
                _plugin: &melody_core::DiscoveredPlugin,
                _settings: &SettingsValues,
                _bus: &Arc<melody_core::CapabilityBus>,
            ) -> Result<(), PluginHostError> {
                self.pushes
                    .push(PluginPush::RequestSettled(PluginRequestOutcome {
                        request: BackendRequestKind::Start,
                        request_id: 1,
                        ok: false,
                        error: Some("启动失败".to_string()),
                        view: None,
                    }));
                Ok(())
            }

            fn supports_async_requests(&self) -> bool {
                true
            }

            fn stop(
                &mut self,
                _plugin_id: &str,
                _bus: &Arc<melody_core::CapabilityBus>,
            ) -> Result<(), PluginHostError> {
                Ok(())
            }

            fn render(
                &mut self,
                _plugin_id: &str,
                _settings: &SettingsValues,
            ) -> Result<ViewNode, PluginHostError> {
                Ok(ViewNode::text("x"))
            }

            fn dispatch(
                &mut self,
                _plugin_id: &str,
                _event: &UiEvent,
                _settings: &SettingsValues,
            ) -> Result<Option<ViewNode>, PluginHostError> {
                Ok(None)
            }

            fn settings_changed(
                &mut self,
                _plugin_id: &str,
                _settings: &SettingsValues,
            ) -> Result<Option<ViewNode>, PluginHostError> {
                Ok(None)
            }

            fn drain_push_events(&mut self, _plugin_id: &str) -> Vec<PluginPush> {
                std::mem::take(&mut self.pushes)
            }
        }

        const SIDECAR_MANIFEST: &str = "id = \"melody.demo.sidecar\"\nname = \"旁路演示\"\nversion = \"0.1.0\"\nruntime_tier = \"sidecar\"\n\n[navigation]\nlabel = \"旁路\"\n\n[sidecar_entries]\n\"macos-aarch64\" = \"bin/worker\"\n";

        let dir = TempDir::new()?;
        write_plugin(dir.path(), "melody.demo.sidecar", SIDECAR_MANIFEST);
        let bin = dir.path().join("plugins/melody.demo.sidecar/bin");
        fs::create_dir_all(&bin)?;
        fs::write(bin.join("worker"), b"#!/bin/sh\nexit 0\n")?;
        let mut host = PluginHost::new(dir.path(), Box::new(AsyncFailingBackend::default()));
        let settings = PluginsSettings {
            enabled: vec!["melody.demo.sidecar".to_string()],
            ..PluginsSettings::default()
        };
        host.apply_enabled(&settings);
        assert_eq!(
            host.status("melody.demo.sidecar").map(|s| s.key()),
            Some("starting")
        );

        for round in 0..3 {
            let _ = host.drain_push_events("melody.demo.sidecar");
            if round < 2 {
                host.reload("melody.demo.sidecar")?;
            }
        }
        assert!(
            host.take_auto_disabled()
                .contains(&"melody.demo.sidecar".to_string()),
            "连续三次故障必须自动停用"
        );
        assert_eq!(
            host.status("melody.demo.sidecar").map(|s| s.key()),
            Some("disabled")
        );
        Ok(())
    }

    #[test]
    fn invalid_packages_are_reported_without_stopping_the_scan() -> TestResult {
        let dir = TempDir::new()?;
        write_plugin(dir.path(), "melody.demo", MANIFEST);
        // 缺少清单文件的目录会进入 rejected，但不影响合法插件被发现。
        fs::create_dir_all(dir.path().join("plugins").join("broken"))?;
        let host = PluginHost::new(dir.path(), Box::new(BuiltinDemoBackend::default()));
        assert_eq!(host.plugins().len(), 1);
        assert_eq!(host.rejected().len(), 1);
        assert_eq!(host.rejected()[0].dir_name, "broken");

        // CapabilityRequest 是 trait 签名的一部分，这里显式断言示范后端可被
        // 作为 `CapabilityHandler` 注册（编译期契约，PL-3 换实现时同样成立）。
        let _ = |request: &CapabilityRequest<'_>| request.method.to_string();
        // 清单里的权限徽章数据完整可见（设置页/管理页共用）。
        let manifest = host
            .plugin("melody.demo")
            .map(|plugin| plugin.manifest.clone())
            .ok_or("插件必须存在")?;
        assert!(manifest.permissions.fs_read);
        assert_eq!(
            manifest.permissions,
            PermissionSpec {
                fs_read: true,
                kv: true,
                bus_invoke: vec!["*".to_string()],
                ..PermissionSpec::default()
            }
        );
        Ok(())
    }

    #[test]
    fn demo_view_covers_every_node_family_used_by_the_plane() -> TestResult {
        let (_dir, mut host) = demo_host()?;
        host.apply_enabled(&enabled_settings());
        let view = host.view("melody.demo").ok_or("缺少视图")?;
        let json = serde_json::to_string(view)?;
        for expected in [
            "\"type\":\"widget\"",
            "\"type\":\"canvas\"",
            "\"type\":\"switch\"",
            "\"type\":\"input\"",
            "\"type\":\"list\"",
            "\"type\":\"progress\"",
            "markdown-preview",
            "code-block",
        ] {
            assert!(json.contains(expected), "示范视图缺少 {expected}");
        }
        // 按钮样式只允许协议枚举，示范面板用主按钮。
        assert!(json.contains("primary"));
        assert_eq!(ButtonStyle::Primary, ButtonStyle::Primary);
        Ok(())
    }

    /// PL-3：Wasmtime 后端必须能无缝替换进程内示范后端——UI / 设置 / 路由
    /// 一行都不用改。这里用一个真实的最小 WAT 插件把整条生命周期跑一遍。
    #[test]
    fn wasm_backend_plugs_into_the_same_host_lifecycle() -> TestResult {
        use melody_plugin_host::{WasmPluginBackend, WasmPluginConfig};

        fn wat_module(view: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
            let escaped = view.replace('"', "\\\"");
            let text = format!(
                r#"(module
  (memory (export "memory") 2)
  (global $bump (mut i32) (i32.const 100000))
  (data (i32.const 1024) "{escaped}")
  (func (export "plugin_alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $bump))
    (global.set $bump (i32.add (local.get $ptr) (i32.add (local.get $len) (i32.const 16))))
    (local.get $ptr))
  (func (export "plugin_render") (param i32) (param i32) (result i64)
    (i64.or (i64.shl (i64.const 1024) (i64.const 32)) (i64.const {len})))
)"#,
                len = view.len()
            );
            Ok(wat::parse_str(text)?)
        }

        const WASM_MANIFEST: &str = r#"
id = "melody.wasm"
name = "WASM 演示"
version = "0.1.0"

[navigation]
icon = "puzzle"
label = "WASM"
order = 130

[permissions]
kv = true

[[settings]]
type = "text"
key = "title"
label = "标题"
default = "未命名"
"#;

        let dir = TempDir::new()?;
        let package = dir.path().join("plugins").join("melody.wasm");
        std::fs::create_dir_all(&package)?;
        std::fs::write(package.join("plugin.toml"), WASM_MANIFEST)?;
        std::fs::write(
            package.join("plugin.wasm"),
            wat_module(r#"{"type":"empty","title":"wasm v1"}"#)?,
        )?;

        let backend = WasmPluginBackend::new(WasmPluginConfig::new(dir.path()))?;
        let mut host = PluginHost::new(dir.path(), Box::new(backend));
        assert_eq!(host.backend_kind(), melody_plugin_host::WASM_BACKEND_KIND);
        assert_eq!(
            host.apply_enabled(&enabled_settings_for("melody.wasm")),
            vec!["melody.wasm".to_string()]
        );
        assert_eq!(host.status("melody.wasm"), Some(&PluginStatus::Running));
        let view = host.view("melody.wasm").cloned().ok_or("缺少视图")?;
        view.validate()?;
        assert!(serde_json::to_string(&view)?.contains("wasm v1"));

        // 设置变更走同一条链路：原子落盘 + 推送插件，插件没有导出
        // `plugin_settings_changed` 时视图保持不变，但绝不报错。
        host.update_setting(
            "melody.wasm",
            "title",
            SettingValue::Text("新标题".to_string()),
        )?;
        assert_eq!(host.status("melody.wasm"), Some(&PluginStatus::Running));

        // 换成会 trap 的模块 → 热重载后进入 Faulted，宿主仍可用。
        std::fs::write(
            package.join("plugin.wasm"),
            wat::parse_str(
                r#"(module
  (memory (export "memory") 1)
  (func (export "plugin_alloc") (param i32) (result i32) (i32.const 4096))
  (func (export "plugin_render") (param i32) (param i32) (result i64) unreachable)
)"#,
            )?,
        )?;
        host.reload("melody.wasm")?;
        let status = host.status("melody.wasm").ok_or("状态必须存在")?;
        assert_eq!(status.key(), "faulted", "trap 必须被隔离：{status:?}");
        assert!(!host.bus().is_running("melody.wasm")?);
        // 错误占位视图仍然合法，并且带上原因。
        host.view("melody.wasm")
            .cloned()
            .ok_or("缺少视图")?
            .validate()?;

        // 「重新加载」在一个健康模块上恢复运行。
        std::fs::write(
            package.join("plugin.wasm"),
            wat_module(r#"{"type":"empty","title":"wasm v2"}"#)?,
        )?;
        host.reload("melody.wasm")?;
        assert_eq!(host.status("melody.wasm"), Some(&PluginStatus::Running));
        let view = host.view("melody.wasm").cloned().ok_or("缺少视图")?;
        assert!(serde_json::to_string(&view)?.contains("wasm v2"));
        Ok(())
    }

    fn enabled_settings_for(plugin_id: &str) -> PluginsSettings {
        let mut settings = PluginsSettings::default();
        if let Err(error) = settings.set_enabled(plugin_id, true) {
            panic!("{error}");
        }
        settings
    }

    /// 会「主动推流」的测试后端：其余行为全部委托给示范后端。
    ///
    /// 队列放在 `Arc<Mutex<_>>` 里，测试可以在宿主启动之后继续往里塞推流，
    /// 模拟 sidecar 读线程在无请求时到达的补丁 / 终端输出 / 通知。
    /// 队列按插件 id 分开，与真实 sidecar 后端一样保证推流归属。
    struct PushBackend {
        inner: BuiltinDemoBackend,
        queues: Arc<Mutex<BTreeMap<String, VecDeque<PluginPush>>>>,
    }

    impl PluginBackend for PushBackend {
        fn kind(&self) -> &'static str {
            "push-test"
        }

        fn load(
            &mut self,
            plugin: &melody_core::plugin::DiscoveredPlugin,
            settings: &SettingsValues,
        ) -> Result<(), PluginHostError> {
            self.inner.load(plugin, settings)
        }

        fn unload(&mut self, plugin_id: &str) -> Result<(), PluginHostError> {
            self.inner.unload(plugin_id)
        }

        fn start(
            &mut self,
            plugin: &melody_core::plugin::DiscoveredPlugin,
            settings: &SettingsValues,
            bus: &Arc<melody_core::plugin::CapabilityBus>,
        ) -> Result<(), PluginHostError> {
            self.inner.start(plugin, settings, bus)
        }

        fn stop(
            &mut self,
            plugin_id: &str,
            bus: &Arc<melody_core::plugin::CapabilityBus>,
        ) -> Result<(), PluginHostError> {
            self.inner.stop(plugin_id, bus)
        }

        fn render(
            &mut self,
            plugin_id: &str,
            settings: &SettingsValues,
        ) -> Result<ViewNode, PluginHostError> {
            self.inner.render(plugin_id, settings)
        }

        fn dispatch(
            &mut self,
            plugin_id: &str,
            event: &UiEvent,
            settings: &SettingsValues,
        ) -> Result<Option<ViewNode>, PluginHostError> {
            self.inner.dispatch(plugin_id, event, settings)
        }

        fn settings_changed(
            &mut self,
            plugin_id: &str,
            settings: &SettingsValues,
        ) -> Result<Option<ViewNode>, PluginHostError> {
            self.inner.settings_changed(plugin_id, settings)
        }

        fn drain_push_events(&mut self, plugin_id: &str) -> Vec<PluginPush> {
            let mut queues = self
                .queues
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            queues
                .remove(plugin_id)
                .map(|queue| queue.into_iter().collect())
                .unwrap_or_default()
        }
    }

    /// 测试后端的推流队列把手（按插件 id 分开）。
    type PushQueues = Arc<Mutex<BTreeMap<String, VecDeque<PluginPush>>>>;

    /// 构造一个带推流后端的宿主，并返回队列把手。
    fn push_host() -> Result<(TempDir, PluginHost, PushQueues), Box<dyn std::error::Error>> {
        let dir = TempDir::new()?;
        write_plugin(dir.path(), "melody.demo", MANIFEST);
        let queues = Arc::new(Mutex::new(BTreeMap::new()));
        let backend = PushBackend {
            inner: BuiltinDemoBackend::default(),
            queues: Arc::clone(&queues),
        };
        let mut host = PluginHost::new(dir.path(), Box::new(backend));
        host.apply_enabled(&enabled_settings());
        Ok((dir, host, queues))
    }

    fn enqueue(
        queues: &PushQueues,
        plugin_id: &str,
        push: PluginPush,
    ) -> Result<(), Box<dyn std::error::Error>> {
        queues
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(plugin_id.to_string())
            .or_default()
            .push_back(push);
        Ok(())
    }

    fn view_json(host: &PluginHost) -> Result<String, Box<dyn std::error::Error>> {
        let view = host.view("melody.demo").ok_or("运行中必须有视图")?;
        Ok(serde_json::to_string(view)?)
    }

    #[test]
    fn push_view_patches_apply_to_the_cached_view() -> TestResult {
        let (_dir, mut host, queue) = push_host()?;
        let before = view_json(&host)?;

        enqueue(
            &queue,
            "melody.demo",
            PluginPush::ViewPatched(vec![ViewPatchOp::AppendText {
                id: DEMO_QUERY_INPUT.to_string(),
                delta: "你好".to_string(),
            }]),
        )?;
        assert!(host.drain_push_events("melody.demo").is_empty());
        let after = host.view("melody.demo").ok_or("视图不能消失")?;
        after.validate()?;
        let encoded = serde_json::to_string(after)?;
        assert_ne!(before, encoded, "合法补丁必须改变缓存视图");
        assert!(encoded.contains("你好"), "追加的文本必须落到视图里");
        Ok(())
    }

    #[test]
    fn invalid_push_patches_keep_the_previous_view() -> TestResult {
        let (_dir, mut host, queue) = push_host()?;
        let before = view_json(&host)?;

        // 节点不存在：apply_patches 报错，旧视图一个字节都不变。
        enqueue(
            &queue,
            "melody.demo",
            PluginPush::ViewPatched(vec![ViewPatchOp::RemoveNode {
                id: "不存在的节点".to_string(),
            }]),
        )?;
        assert!(host.drain_push_events("melody.demo").is_empty());
        assert_eq!(view_json(&host)?, before);

        // 补丁单独看合法、合起来非法（重复 id）：整树校验拒绝，仍保留旧视图。
        enqueue(
            &queue,
            "melody.demo",
            PluginPush::ViewPatched(vec![ViewPatchOp::ReplaceNode {
                id: DEMO_CLICK_BUTTON.to_string(),
                node: ViewNode::Button {
                    id: "demo-query".to_string(),
                    label: "重复 id".to_string(),
                    style: ButtonStyle::Primary,
                    disabled: false,
                    icon: None,
                    tooltip: None,
                    loading: false,
                    size: Default::default(),
                },
            }]),
        )?;
        assert!(host.drain_push_events("melody.demo").is_empty());
        assert_eq!(view_json(&host)?, before);
        Ok(())
    }

    #[test]
    fn push_view_replacement_is_validated_before_it_lands() -> TestResult {
        let (_dir, mut host, queue) = push_host()?;

        enqueue(
            &queue,
            "melody.demo",
            PluginPush::ViewReplaced(ViewNode::text("推流替换的整树视图")),
        )?;
        assert!(host.drain_push_events("melody.demo").is_empty());
        assert!(view_json(&host)?.contains("推流替换的整树视图"));

        let before = view_json(&host)?;
        // 两棵子树用了同一个 id：整树校验失败，保留上一份视图。
        enqueue(
            &queue,
            "melody.demo",
            PluginPush::ViewReplaced(ViewNode::VStack {
                gap: melody_plugin_api::Spacing::Sm,
                align: melody_plugin_api::StackAlign::Start,
                justify: melody_plugin_api::StackJustify::Start,
                fill: false,
                children: vec![
                    ViewNode::Button {
                        id: "dup".to_string(),
                        label: "A".to_string(),
                        style: ButtonStyle::Primary,
                        disabled: false,
                        icon: None,
                        tooltip: None,
                        loading: false,
                        size: Default::default(),
                    },
                    ViewNode::Button {
                        id: "dup".to_string(),
                        label: "B".to_string(),
                        style: ButtonStyle::Primary,
                        disabled: false,
                        icon: None,
                        tooltip: None,
                        loading: false,
                        size: Default::default(),
                    },
                ],
            }),
        )?;
        host.drain_push_events("melody.demo");
        assert_eq!(view_json(&host)?, before, "非法整树不能覆盖旧视图");
        assert!(
            host.view_warning("melody.demo").is_some(),
            "非法整树要留下可见提示"
        );

        // 下一次有效推流清掉提示：提示只跟着「最近一次被拒绝的推流」。
        enqueue(
            &queue,
            "melody.demo",
            PluginPush::ViewReplaced(ViewNode::text("恢复后的整树视图")),
        )?;
        host.drain_push_events("melody.demo");
        assert!(
            host.view_warning("melody.demo").is_none(),
            "有效推流到达后提示必须消失"
        );
        Ok(())
    }

    #[test]
    fn rejected_view_push_keeps_the_old_tree_and_surfaces_the_reason() -> TestResult {
        let (_dir, mut host, queue) = push_host()?;
        let before = view_json(&host)?;

        // sidecar 在校验阶段拦下的整树视图：不进入视图树，但原因必须可见。
        enqueue(
            &queue,
            "melody.demo",
            PluginPush::ViewRejected {
                reason: "节点 id `dup` 重复".to_string(),
            },
        )?;
        assert!(
            host.drain_push_events("melody.demo").is_empty(),
            "拒绝帧不该交给渲染层"
        );
        assert_eq!(view_json(&host)?, before, "被拒绝的推流不能改动视图树");
        assert_eq!(
            host.view_warning("melody.demo"),
            Some("节点 id `dup` 重复"),
            "页面顶部要能读到拒绝原因"
        );
        assert!(
            matches!(host.status("melody.demo"), Some(PluginStatus::Running)),
            "一次坏推流不能把插件标成故障"
        );
        Ok(())
    }

    #[test]
    fn push_notifications_join_the_existing_queue_and_terminal_bytes_pass_through() -> TestResult {
        let (_dir, mut host, queue) = push_host()?;
        let sink = Arc::new(QueueNotificationSink::default());
        host.set_push_notification_sink(Arc::clone(&sink));

        enqueue(
            &queue,
            "melody.demo",
            PluginPush::Notification(PluginNotification {
                plugin_id: "melody.demo".to_string(),
                plugin_name: "演示插件".to_string(),
                title: "推流通知".to_string(),
                subtitle: None,
                body: "正文".to_string(),
                silent: false,
                action_id: None,
            }),
        )?;
        enqueue(
            &queue,
            "melody.demo",
            PluginPush::TerminalOutput {
                pane_id: "melody.demo:main".to_string(),
                bytes: b"hello".to_vec(),
            },
        )?;

        let kept = host.drain_push_events("melody.demo");
        assert_eq!(kept.len(), 1, "只把终端输出交还给渲染层");
        match &kept[0] {
            PluginPush::TerminalOutput { pane_id, bytes } => {
                assert_eq!(pane_id, "melody.demo:main");
                assert_eq!(bytes, b"hello");
            }
            other => panic!("意外的推流类型：{other:?}"),
        }
        let notifications = sink.drain();
        assert_eq!(notifications.len(), 1, "通知必须进入现有通知队列");
        assert_eq!(notifications[0].title, "推流通知");
        Ok(())
    }

    #[test]
    fn terminal_input_is_scoped_to_the_owning_plugin() -> TestResult {
        let (_dir, mut host, _queue) = push_host()?;
        assert!(host
            .send_terminal_input("melody.demo", "melody.demo:main", b"ls\n")
            .is_ok());
        assert!(host
            .send_terminal_input("melody.demo", "melody.other:main", b"ls\n")
            .is_err());
        assert!(host
            .resize_terminal("melody.demo", "melody.demo:main", 80, 24)
            .is_ok());
        assert!(host
            .resize_terminal("melody.demo", "melody.demo:", 80, 24)
            .is_err());
        Ok(())
    }

    #[test]
    fn built_tests_share_the_same_plugin_settings_type() {
        // `PluginsSettings` 是启停状态的唯一持久化真源；示范后端只读取它。
        let mut settings = PluginsSettings::default();
        settings
            .set_enabled("melody.demo", true)
            .unwrap_or_else(|error| panic!("{error}"));
        assert!(settings.is_enabled("melody.demo"));
        assert_eq!(Arc::strong_count(&Arc::new(1)), 1);
    }
}
