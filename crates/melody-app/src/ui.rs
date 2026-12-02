//! 视图层共用的小工具。

use gpui_kit::{ElementId, SharedString};

/// 由「前缀 + 条目 id」构造稳定的元素 id。
///
/// `ElementId` 只对 `(&'static str, usize/u64/EntityId)` 有直接实现，两个
/// `&'static str` 组成的元组不行，这里统一收敛成 `前缀:关键值` 的形式。
pub fn element_id(prefix: &'static str, key: &'static str) -> ElementId {
    ElementId::Name(SharedString::from(format!("{prefix}:{key}")))
}
