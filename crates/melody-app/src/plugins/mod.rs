//! 插件系统的宿主集成层（PL-2）。
//!
//! 三块职责分开、互不反向依赖：
//!
//! - [`manager`]：**纯 Rust** 的宿主插件注册表（[`PluginHost`]），负责加载/启用/
//!   停用/重载、设置变更推送、UI 事件分发与 `CapabilityBus` 联动。运行后端抽象
//!   [`PluginBackend`] 由 `melody-plugin-host` 定义：PL-3 起 `PluginCenter` 默认
//!   挂载 Wasmtime 的 `WasmPluginBackend`，进程内 `BuiltinDemoBackend` 退居
//!   「WASM 引擎不可用时的降级后端」与测试替身；
//! - [`renderer`]：把 `melody_plugin_api::ViewNode` 树渲染成原生 `gpui-kit`
//!   组件（响应式输入框由宿主缓存），并提供 `WidgetRegistry`（首批
//!   `markdown-preview` / `code-block`）与 `ViewNode::Canvas` 矢量绘制 + 命中
//!   回传；
//! - [`pages`]：插件中心（GPUI 实体，把启停状态写回 `AppState`）、Icon Rail 上的
//!   插件页面、以及按 `SettingField` 自动生成的插件设置页；
//! - [`hub`]：独立的一级「插件中心」页面（Icon Rail 底部系统区）：已安装插件的
//!   运行时管理 + 插件市场（可配置静态索引源，后台拉取）；
//! - [`install_queue`]：安装 / 更新任务的进度队列与进度条（纯渲染，无 I/O）；
//! - [`icon_asset`]：插件图标的统一渲染入口（内置语义图标 / 包内自定义
//!   `.svg`·`.png` / 市场远程图标 + 后台缓存）；
//! - [`market_detail`]：插件市场的分页切片与插件详情页（懒加载仓库 README）。

pub mod drop_target;
pub mod hub;
pub mod icon_asset;
pub mod install_queue;
pub mod manager;
pub mod market_detail;
pub mod mention_input;
pub mod pages;
pub mod push_bridge;
pub mod renderer;
pub mod split_view;
pub mod tabs_bar;
pub mod virtual_list;
pub mod widgets;
pub mod window_manager;
