//! 插件运行后端的统一抽象（PL-2 定义，PL-3 落地 Wasmtime 实现）。

use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use melody_core::plugin::{CapabilityBus, DiscoveredPlugin};
use melody_plugin_api::{SettingsValues, UiEvent, ViewNode};

use crate::error::PluginHostError;

/// 插件运行后端。
///
/// 生命周期：`load` → `start` →（`render` / `dispatch` / `settings_changed`）*
/// → `stop` → `unload`。`reload` 由宿主管理器组合 `stop` + `load` + `start`。
///
/// 实现约定：
/// - `start` 失败、`render`/`dispatch`/`settings_changed` 返回错误，都只意味着
///   **这个插件**坏了，宿主会把状态置为 `Faulted` 并把错误文本展示给用户；
/// - 后端不得 panic、不得 `unwrap`，任何异常都要转成 [`PluginHostError`]；
/// - `dispatch` / `settings_changed` 返回 `Ok(None)` 表示视图不变。
pub trait PluginBackend {
    /// 后端类型标识（`builtin` / `wasm`），只用于日志与诊断。
    fn kind(&self) -> &'static str;

    /// 加载插件资源（不注册能力总线）。
    fn load(
        &mut self,
        plugin: &DiscoveredPlugin,
        settings: &SettingsValues,
    ) -> Result<(), PluginHostError>;

    /// 卸载插件资源；插件不存在时视为成功。
    fn unload(&mut self, plugin_id: &str) -> Result<(), PluginHostError>;

    /// 启动插件：注册能力总线并产出首帧视图所需的状态。
    ///
    /// `bus` 是 `Arc`：WASM 后端需要把它交给 `host:bus` 桥接与能力处理器。
    fn start(
        &mut self,
        plugin: &DiscoveredPlugin,
        settings: &SettingsValues,
        bus: &Arc<CapabilityBus>,
    ) -> Result<(), PluginHostError>;

    /// 停用插件：注销能力总线。插件不存在时视为成功。
    fn stop(&mut self, plugin_id: &str, bus: &Arc<CapabilityBus>) -> Result<(), PluginHostError>;

    /// 渲染当前视图。
    fn render(
        &mut self,
        plugin_id: &str,
        settings: &SettingsValues,
    ) -> Result<ViewNode, PluginHostError>;

    /// 分发一个 UI 事件；返回新的视图树（`None` 表示视图不变）。
    fn dispatch(
        &mut self,
        plugin_id: &str,
        event: &UiEvent,
        settings: &SettingsValues,
    ) -> Result<Option<ViewNode>, PluginHostError>;

    /// 设置变更推送；返回新的视图树（`None` 表示视图不变）。
    fn settings_changed(
        &mut self,
        plugin_id: &str,
        settings: &SettingsValues,
    ) -> Result<Option<ViewNode>, PluginHostError>;

    /// 同步用户授权目录（`PluginsSettings::authorized_dirs` 的唯一真源快照）。
    ///
    /// 进程内示范后端不需要它；WASM 后端的 `host:fs` 只在这些目录内工作，
    /// 因此每次启停同步都必须刷新一次。默认实现是空操作。
    fn set_authorized_dirs(&mut self, _dirs: &BTreeMap<String, Vec<PathBuf>>) {}
}
