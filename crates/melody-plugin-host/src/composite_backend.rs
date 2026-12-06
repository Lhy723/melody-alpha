//! 复合后端：按 `manifest.runtime_tier` 把插件路由到 WASM 或旁路进程后端。
//!
//! 宿主（`melody-app`）只面对一个 [`PluginBackend`]：插件是 WASM 还是 sidecar
//! 由清单决定，UI / 设置 / 路由层不需要知道区别。路由表在 `load` / `start`
//! 时登记（按插件 id），之后的 `render` / `dispatch` / `stop` 都按表分发。
//!
//! 档位判定**不静默**：清单里未知的 `runtime_tier` 在反序列化阶段就会失败，
//! 因此这里 `match` 只有两个分支；将来新增档位会直接编译失败，逼着接入方补
//! 路由，而不是悄悄落到某个默认实现上。

use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use melody_core::plugin::{CapabilityBus, DiscoveredPlugin};
use melody_plugin_api::{RuntimeTier, SettingsValues, UiEvent, ViewNode};

use crate::{
    backend::{PluginBackend, PluginPush, WakeCallback},
    error::PluginHostError,
    sidecar_backend::SidecarPluginBackend,
    wasm_backend::WasmPluginBackend,
};

/// 复合后端的类型标识。
pub const COMPOSITE_BACKEND_KIND: &str = "composite";

/// 按运行档位路由的复合后端。
pub struct CompositePluginBackend {
    wasm: WasmPluginBackend,
    sidecar: SidecarPluginBackend,
    tiers: BTreeMap<String, RuntimeTier>,
}

impl std::fmt::Debug for CompositePluginBackend {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CompositePluginBackend")
            .field("tiers", &self.tiers)
            .finish_non_exhaustive()
    }
}

impl CompositePluginBackend {
    /// 组合两个已配置好的后端。
    pub fn new(wasm: WasmPluginBackend, sidecar: SidecarPluginBackend) -> Self {
        Self {
            wasm,
            sidecar,
            tiers: BTreeMap::new(),
        }
    }

    /// WASM 侧（诊断 / 测试）。
    pub fn wasm(&self) -> &WasmPluginBackend {
        &self.wasm
    }

    /// Sidecar 侧（诊断 / 测试）。
    pub fn sidecar(&self) -> &SidecarPluginBackend {
        &self.sidecar
    }

    /// 已登记档位的插件 id（按 id 排序）。
    pub fn routed_plugins(&self) -> Vec<(&str, RuntimeTier)> {
        self.tiers
            .iter()
            .map(|(plugin_id, tier)| (plugin_id.as_str(), *tier))
            .collect()
    }

    fn note_tier(&mut self, plugin: &DiscoveredPlugin) -> RuntimeTier {
        let tier = plugin.manifest.runtime_tier;
        self.tiers.insert(plugin.id().to_string(), tier);
        tier
    }

    fn tier_of(&self, plugin_id: &str) -> Result<RuntimeTier, PluginHostError> {
        self.tiers.get(plugin_id).copied().ok_or_else(|| {
            PluginHostError::Backend(format!(
                "插件 `{plugin_id}` 尚未加载，无法确定运行档位（先调用 `load` / `start`）"
            ))
        })
    }
}

impl PluginBackend for CompositePluginBackend {
    fn kind(&self) -> &'static str {
        COMPOSITE_BACKEND_KIND
    }

    fn load(
        &mut self,
        plugin: &DiscoveredPlugin,
        settings: &SettingsValues,
    ) -> Result<(), PluginHostError> {
        match self.note_tier(plugin) {
            RuntimeTier::Wasm => self.wasm.load(plugin, settings),
            RuntimeTier::Sidecar => self.sidecar.load(plugin, settings),
        }
    }

    fn unload(&mut self, plugin_id: &str) -> Result<(), PluginHostError> {
        match self.tiers.remove(plugin_id) {
            Some(RuntimeTier::Wasm) => self.wasm.unload(plugin_id),
            Some(RuntimeTier::Sidecar) => self.sidecar.unload(plugin_id),
            None => Ok(()),
        }
    }

    fn start(
        &mut self,
        plugin: &DiscoveredPlugin,
        settings: &SettingsValues,
        bus: &Arc<CapabilityBus>,
    ) -> Result<(), PluginHostError> {
        match self.note_tier(plugin) {
            RuntimeTier::Wasm => self.wasm.start(plugin, settings, bus),
            RuntimeTier::Sidecar => self.sidecar.start(plugin, settings, bus),
        }
    }

    fn stop(&mut self, plugin_id: &str, bus: &Arc<CapabilityBus>) -> Result<(), PluginHostError> {
        match self.tiers.get(plugin_id).copied() {
            Some(RuntimeTier::Wasm) => self.wasm.stop(plugin_id, bus),
            Some(RuntimeTier::Sidecar) => self.sidecar.stop(plugin_id, bus),
            // 没登记过 = 从来没加载成功，停用是幂等操作。
            None => Ok(()),
        }
    }

    fn render(
        &mut self,
        plugin_id: &str,
        settings: &SettingsValues,
    ) -> Result<ViewNode, PluginHostError> {
        match self.tier_of(plugin_id)? {
            RuntimeTier::Wasm => self.wasm.render(plugin_id, settings),
            RuntimeTier::Sidecar => self.sidecar.render(plugin_id, settings),
        }
    }

    fn dispatch(
        &mut self,
        plugin_id: &str,
        event: &UiEvent,
        settings: &SettingsValues,
    ) -> Result<Option<ViewNode>, PluginHostError> {
        match self.tier_of(plugin_id)? {
            RuntimeTier::Wasm => self.wasm.dispatch(plugin_id, event, settings),
            RuntimeTier::Sidecar => self.sidecar.dispatch(plugin_id, event, settings),
        }
    }

    fn settings_changed(
        &mut self,
        plugin_id: &str,
        settings: &SettingsValues,
    ) -> Result<Option<ViewNode>, PluginHostError> {
        match self.tier_of(plugin_id)? {
            RuntimeTier::Wasm => self.wasm.settings_changed(plugin_id, settings),
            RuntimeTier::Sidecar => self.sidecar.settings_changed(plugin_id, settings),
        }
    }

    fn set_authorized_dirs(&mut self, dirs: &BTreeMap<String, Vec<PathBuf>>) {
        self.wasm.set_authorized_dirs(dirs);
        self.sidecar.set_authorized_dirs(dirs);
    }

    fn set_wake_callback(&mut self, callback: WakeCallback) {
        self.wasm.set_wake_callback(Arc::clone(&callback));
        self.sidecar.set_wake_callback(callback);
    }

    fn drain_push_events(&mut self, plugin_id: &str) -> Vec<PluginPush> {
        // 只有 sidecar 会主动推流，但归属必须按插件路由：把 `plugin_id` 原样
        // 传给被路由到的后端，绝不把整个后端的推流合并到一起。
        // 未登记的插件从未启动过，不可能有推流（唤醒只来自活着的进程）。
        match self.tiers.get(plugin_id).copied() {
            Some(RuntimeTier::Wasm) => self.wasm.drain_push_events(plugin_id),
            Some(RuntimeTier::Sidecar) => self.sidecar.drain_push_events(plugin_id),
            None => Vec::new(),
        }
    }

    fn send_terminal_input(&mut self, pane_id: &str, bytes: &[u8]) -> Result<(), PluginHostError> {
        // 终端面板只由 sidecar 承载（WASM 插件用宿主原生 terminal 槽，不需要
        // 经过插件进程），因此直接转发给 sidecar 侧。
        self.sidecar.send_terminal_input(pane_id, bytes)
    }

    fn resize_terminal(
        &mut self,
        pane_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<(), PluginHostError> {
        self.sidecar.resize_terminal(pane_id, cols, rows)
    }

    fn supports_async_requests(&self) -> bool {
        self.sidecar.supports_async_requests()
    }

    fn start_async(
        &mut self,
        plugin: &DiscoveredPlugin,
        settings: &SettingsValues,
        bus: &Arc<CapabilityBus>,
    ) -> Result<(), PluginHostError> {
        match self.note_tier(plugin) {
            RuntimeTier::Wasm => self.wasm.start_async(plugin, settings, bus),
            RuntimeTier::Sidecar => self.sidecar.start_async(plugin, settings, bus),
        }
    }

    fn render_async(
        &mut self,
        plugin_id: &str,
        settings: &SettingsValues,
    ) -> Result<(), PluginHostError> {
        match self.tier_of(plugin_id)? {
            RuntimeTier::Wasm => self.wasm.render_async(plugin_id, settings),
            RuntimeTier::Sidecar => self.sidecar.render_async(plugin_id, settings),
        }
    }

    fn dispatch_async(
        &mut self,
        plugin_id: &str,
        event: &UiEvent,
        settings: &SettingsValues,
    ) -> Result<(), PluginHostError> {
        match self.tier_of(plugin_id)? {
            RuntimeTier::Wasm => self.wasm.dispatch_async(plugin_id, event, settings),
            RuntimeTier::Sidecar => self.sidecar.dispatch_async(plugin_id, event, settings),
        }
    }

    fn dispatch_in_window(
        &mut self,
        plugin_id: &str,
        window_id: Option<&str>,
        event: &UiEvent,
        settings: &SettingsValues,
    ) -> Result<Option<ViewNode>, PluginHostError> {
        match self.tier_of(plugin_id)? {
            RuntimeTier::Wasm => self
                .wasm
                .dispatch_in_window(plugin_id, window_id, event, settings),
            RuntimeTier::Sidecar => self
                .sidecar
                .dispatch_in_window(plugin_id, window_id, event, settings),
        }
    }

    fn dispatch_in_window_async(
        &mut self,
        plugin_id: &str,
        window_id: Option<&str>,
        event: &UiEvent,
        settings: &SettingsValues,
    ) -> Result<(), PluginHostError> {
        match self.tier_of(plugin_id)? {
            RuntimeTier::Wasm => self
                .wasm
                .dispatch_in_window_async(plugin_id, window_id, event, settings),
            RuntimeTier::Sidecar => self
                .sidecar
                .dispatch_in_window_async(plugin_id, window_id, event, settings),
        }
    }

    fn settings_changed_async(
        &mut self,
        plugin_id: &str,
        settings: &SettingsValues,
    ) -> Result<(), PluginHostError> {
        match self.tier_of(plugin_id)? {
            RuntimeTier::Wasm => self.wasm.settings_changed_async(plugin_id, settings),
            RuntimeTier::Sidecar => self.sidecar.settings_changed_async(plugin_id, settings),
        }
    }

    fn respond_host_action(
        &mut self,
        plugin_id: &str,
        request_id: u64,
        ok: bool,
        path: Option<&str>,
        error: Option<&str>,
    ) -> Result<(), PluginHostError> {
        self.sidecar
            .respond_host_action(plugin_id, request_id, ok, path, error)
    }

    fn stop_all(&mut self) {
        self.wasm.stop_all();
        self.sidecar.stop_all();
    }
}
