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
/// Dock 布局 JSON 允许的最大长度。
///
/// 一个真实布局（含嵌套分屏与多标签）序列化后在数 KB 量级；超过这个上限
/// 只可能是被写坏的文件或外部注入，一律当作损坏数据处理。
pub const DOCK_LAYOUT_JSON_MAX_LEN: usize = 512 * 1024;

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
    /// 启动时是否恢复上次保存的 Dock 分屏布局。
    pub restore_dock_layout: bool,
}

impl Default for LayoutSettings {
    fn default() -> Self {
        Self {
            sidebar_width: SIDEBAR_WIDTH_DEFAULT,
            sidebar_collapsed: false,
            view_mode: ContentViewMode::List,
            dock_layout_json: None,
            layout_locked: false,
            restore_dock_layout: true,
        }
    }
}

impl LayoutSettings {
    /// 修正越界或非法的字段。
    pub fn sanitize(&mut self) {
        self.sidebar_width = clamp_sidebar_width(self.sidebar_width);
        self.sanitize_dock_layout_json();
    }

    /// 丢弃明显非法的 Dock 布局快照。
    ///
    /// 这里只做“成本极低且不可能误判”的粗筛（空白串、超长串）。真正的
    /// schema 校验需要 GPUI 的 `DockAreaState`，放在 `melody-app` 里做，
    /// 失败时回退默认布局。
    fn sanitize_dock_layout_json(&mut self) {
        let Some(json) = self.dock_layout_json.as_ref() else {
            return;
        };
        if json.trim().is_empty() {
            tracing::debug!("Dock 布局快照为空，已清除");
            self.dock_layout_json = None;
        } else if json.len() > DOCK_LAYOUT_JSON_MAX_LEN {
            tracing::warn!(
                len = json.len(),
                max = DOCK_LAYOUT_JSON_MAX_LEN,
                "Dock 布局快照超长，已丢弃并回退默认布局"
            );
            self.dock_layout_json = None;
        }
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
    fn dock_layout_snapshot_is_dropped_when_blank_or_oversized() {
        let mut settings = LayoutSettings {
            dock_layout_json: Some("   \n".to_string()),
            ..LayoutSettings::default()
        };

        settings.sanitize();
        assert_eq!(settings.dock_layout_json, None);

        settings.dock_layout_json = Some("{\"center\":{}}".to_string());
        settings.sanitize();
        assert_eq!(
            settings.dock_layout_json.as_deref(),
            Some("{\"center\":{}}"),
            "合法快照必须原样保留"
        );

        settings.dock_layout_json = Some("x".repeat(DOCK_LAYOUT_JSON_MAX_LEN + 1));
        settings.sanitize();
        assert_eq!(settings.dock_layout_json, None);
    }

    #[test]
    fn clamp_keeps_width_inside_range() {
        assert!((clamp_sidebar_width(100.0) - SIDEBAR_WIDTH_MIN).abs() < f32::EPSILON);
        assert!((clamp_sidebar_width(999.0) - SIDEBAR_WIDTH_MAX).abs() < f32::EPSILON);
        assert!((clamp_sidebar_width(260.0) - 260.0).abs() < f32::EPSILON);
        assert!((clamp_sidebar_width(f32::NAN) - SIDEBAR_WIDTH_DEFAULT).abs() < f32::EPSILON);
    }
}
