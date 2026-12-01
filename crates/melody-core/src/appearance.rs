//! 外观设置：颜色模式、主题预设、强调色与左侧半透明毛玻璃参数。
//!
//! 本模块只描述数据与约束，不接触 GPUI；`melody-app::theme_bridge` 负责把
//! 这里的设置翻译成 `gpui_component::Theme`。

use serde::{Deserialize, Serialize};

/// 侧边栏毛玻璃不透明度的默认值。
pub const SIDEBAR_OPACITY_DEFAULT: f32 = 0.78;
/// 侧边栏毛玻璃不透明度的下限（再低会看不清文字）。
pub const SIDEBAR_OPACITY_MIN: f32 = 0.55;
/// 侧边栏毛玻璃不透明度的上限（再高就失去透底效果）。
pub const SIDEBAR_OPACITY_MAX: f32 = 0.95;

/// 颜色模式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    /// 跟随系统外观。
    #[default]
    System,
    /// 始终浅色。
    Light,
    /// 始终深色。
    Dark,
}

/// 外观设置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceSettings {
    /// 颜色模式。
    pub mode: ThemeMode,
    /// 主题预设标识，例如 `default` / `ocean` / `warm-paper`。
    pub preset: String,
    /// 强调色，`#RRGGBB`。
    pub accent_hex: String,
    /// 主卡片背景色，`#RRGGBB`。
    pub background_hex: String,
    /// 主文字前景色，`#RRGGBB`。
    pub foreground_hex: String,
    /// `system` 或具体字体名。
    pub font_family: String,
    /// 是否开启左侧半透明毛玻璃（关闭后窗口退回不透明材质）。
    pub sidebar_vibrancy: bool,
    /// 毛玻璃透底程度，范围 [`SIDEBAR_OPACITY_MIN`]..=[`SIDEBAR_OPACITY_MAX`]。
    pub sidebar_opacity: f32,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            mode: ThemeMode::System,
            preset: "default".to_string(),
            accent_hex: "#2563EB".to_string(),
            background_hex: "#FFFFFF".to_string(),
            foreground_hex: "#1A1C1F".to_string(),
            font_family: "system".to_string(),
            sidebar_vibrancy: true,
            sidebar_opacity: SIDEBAR_OPACITY_DEFAULT,
        }
    }
}

impl AppearanceSettings {
    /// 修正越界或非法的字段，保证 UI 拿到的设置一定可用。
    pub fn sanitize(&mut self) {
        self.sidebar_opacity = clamp_sidebar_opacity(self.sidebar_opacity);

        if self.preset.trim().is_empty() {
            self.preset = Self::default().preset;
        }
        if self.font_family.trim().is_empty() {
            self.font_family = Self::default().font_family;
        }
        if !is_hex_color(&self.accent_hex) {
            self.accent_hex = Self::default().accent_hex;
        }
        if !is_hex_color(&self.background_hex) {
            self.background_hex = Self::default().background_hex;
        }
        if !is_hex_color(&self.foreground_hex) {
            self.foreground_hex = Self::default().foreground_hex;
        }
    }
}

/// 把毛玻璃不透明度限制在合法区间内；非有限值回退默认值。
pub fn clamp_sidebar_opacity(opacity: f32) -> f32 {
    if opacity.is_finite() {
        opacity.clamp(SIDEBAR_OPACITY_MIN, SIDEBAR_OPACITY_MAX)
    } else {
        SIDEBAR_OPACITY_DEFAULT
    }
}

/// `#RRGGBB` 形式的颜色字符串。
fn is_hex_color(value: &str) -> bool {
    value.len() == 7
        && value.starts_with('#')
        && value[1..].chars().all(|ch| ch.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_design_spec() {
        let settings = AppearanceSettings::default();
        assert_eq!(settings.mode, ThemeMode::System);
        assert_eq!(settings.preset, "default");
        assert_eq!(settings.accent_hex, "#2563EB");
        assert_eq!(settings.background_hex, "#FFFFFF");
        assert_eq!(settings.foreground_hex, "#1A1C1F");
        assert_eq!(settings.font_family, "system");
        assert!(settings.sidebar_vibrancy);
        assert!((settings.sidebar_opacity - SIDEBAR_OPACITY_DEFAULT).abs() < f32::EPSILON);
    }

    #[test]
    fn sanitize_clamps_opacity_and_repairs_colors() {
        let mut settings = AppearanceSettings {
            sidebar_opacity: 3.0,
            accent_hex: "not-a-color".to_string(),
            ..AppearanceSettings::default()
        };
        settings.sanitize();
        assert!((settings.sidebar_opacity - SIDEBAR_OPACITY_MAX).abs() < f32::EPSILON);
        assert_eq!(settings.accent_hex, "#2563EB");

        settings.sidebar_opacity = f32::NAN;
        settings.sanitize();
        assert!((settings.sidebar_opacity - SIDEBAR_OPACITY_DEFAULT).abs() < f32::EPSILON);
    }
}
