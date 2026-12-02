//! 主内容区视图。
//!
//! - [`home_view`]：「资料空间」主页（胶囊 Tabs + 搜索 + 列表/网格双视图）；
//! - [`notifications_view`]：「通知历史」主路由（投递历史 + 筛选 + 已读管理）；
//! - [`theme_preview_view`]：「主题预览」主路由（快捷切换 + 语义色板 + 组件画廊）；
//! - [`dock_workspace`]：基于 `gpui_component::dock` 的自定义工作台；
//! - [`panels`]：工作台的四个内置面板与共享模型；
//! - [`dock_layout_store`]：Dock 布局 JSON 的编解码与容错；
//! - [`library_data`]：演示条目与纯函数筛选逻辑。

use gpui_kit::{ElementId, SharedString};

pub mod dock_layout_store;
pub mod dock_workspace;
pub mod home_view;
pub mod library_data;
pub mod notifications_view;
pub mod panels;
pub mod theme_preview_view;

/// 由「前缀 + 条目 id」构造稳定的元素 id。
///
/// `ElementId` 只对 `(&'static str, usize/u64/EntityId)` 有直接实现，两个
/// `&'static str` 组成的元组不行，这里统一收敛成 `前缀:关键值` 的形式。
pub fn element_id(prefix: &'static str, key: &'static str) -> ElementId {
    ElementId::Name(SharedString::from(format!("{prefix}:{key}")))
}
