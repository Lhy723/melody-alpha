//! 布局设置：侧边栏宽度/折叠状态、主内容视图模式与 Dock 布局快照。
//!
//! Dock 相关字段只是为 Wave 2 预留的持久化位置，本阶段不读写其内容。

use serde::{Deserialize, Serialize};

/// 侧边栏默认宽度（逻辑像素）。
pub const SIDEBAR_WIDTH_DEFAULT: f32 = 240.0;
/// 侧边栏宽度下限。
pub const SIDEBAR_WIDTH_MIN: f32 = 180.0;
/// 侧边栏宽度上限。
pub const SIDEBAR_WIDTH_MAX: f32 = 380.0;

/// 主内容区的展示方式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContentViewMode {
    /// 列表视图。
    #[default]
    List,
    /// 网格视图。
    Grid,
}

/// 布局设置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutSettings {
    /// 侧边栏宽度，默认 [`SIDEBAR_WIDTH_DEFAULT`]，约束在
    /// [`SIDEBAR_WIDTH_MIN`]..=[`SIDEBAR_WIDTH_MAX`]。
    pub sidebar_width: f32,
    /// 侧边栏是否折叠。
    pub sidebar_collapsed: bool,
    /// 主内容区视图模式。
    pub view_mode: ContentViewMode,
    /// DockArea 序列化布局快照（Wave 2 使用）。
    pub dock_layout_json: Option<String>,
    /// 是否锁定当前布局。
    pub layout_locked: bool,
}

impl Default for LayoutSettings {
    fn default() -> Self {
        Self {
            sidebar_width: SIDEBAR_WIDTH_DEFAULT,
            sidebar_collapsed: false,
            view_mode: ContentViewMode::List,
            dock_layout_json: None,
            layout_locked: false,
        }
    }
}

impl LayoutSettings {
    /// 修正越界或非法的字段。
    pub fn sanitize(&mut self) {
        self.sidebar_width = clamp_sidebar_width(self.sidebar_width);
    }
}

/// 把侧边栏宽度限制在合法区间内；非有限值回退默认宽度。
pub fn clamp_sidebar_width(width: f32) -> f32 {
    if width.is_finite() {
        width.clamp(SIDEBAR_WIDTH_MIN, SIDEBAR_WIDTH_MAX)
    } else {
        SIDEBAR_WIDTH_DEFAULT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_width_is_240() {
        assert!((LayoutSettings::default().sidebar_width - 240.0).abs() < f32::EPSILON);
    }

    #[test]
    fn clamp_keeps_width_inside_range() {
        assert!((clamp_sidebar_width(100.0) - SIDEBAR_WIDTH_MIN).abs() < f32::EPSILON);
        assert!((clamp_sidebar_width(999.0) - SIDEBAR_WIDTH_MAX).abs() < f32::EPSILON);
        assert!((clamp_sidebar_width(260.0) - 260.0).abs() < f32::EPSILON);
        assert!((clamp_sidebar_width(f32::NAN) - SIDEBAR_WIDTH_DEFAULT).abs() < f32::EPSILON);
    }
}
