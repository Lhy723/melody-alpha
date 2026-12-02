//! 插件系统的宿主集成层（PL-2）。
//!
//! 三块职责分开、互不反向依赖：
//!
//! - [`manager`]：**纯 Rust** 的插件运行后端抽象（[`PluginBackend`]）、宿主插件
//!   注册表（[`PluginHost`]）与内置示范后端，负责加载/启用/停用/重载、设置
//!   变更推送、UI 事件分发与 `CapabilityBus` 联动。PL-3 的 Wasmtime 后端直接
//!   实现 [`PluginBackend`] 即可替换示范后端；
//! - [`renderer`]：把 `melody_plugin_api::ViewNode` 树渲染成原生 `gpui-kit`
//!   组件（响应式输入框由宿主缓存），并提供 `WidgetRegistry`（首批
//!   `markdown-preview` / `code-block`）与 `ViewNode::Canvas` 矢量绘制 + 命中
//!   回传；
//! - [`pages`]：插件中心（GPUI 实体，把启停状态写回 `AppState`）、Icon Rail 上的
//!   插件页面、以及「设置 → 插件」的管理页与按 `SettingField` 自动生成的设置页。

pub mod manager;
pub mod pages;
pub mod renderer;
