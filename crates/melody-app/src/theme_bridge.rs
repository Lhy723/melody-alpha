//! 外观设置到 GPUI 的桥接层。
//!
//! 这一层负责把 [`AppearanceSettings`] 翻译成窗口材质、组件库主题与壳层调色板。
//! Wave 3 的外观设置页会复用这里的函数做实时预览，因此所有与窗口材质相关的
//! 平台细节都必须收敛在 [`apply_window_backdrop`] 这一个入口。

use gpui_kit::component::{
    box_shadow, ActiveTheme as _, Theme as ComponentTheme, ThemeMode as ComponentThemeMode,
};
use gpui_kit::*;
use melody_core::appearance::{clamp_sidebar_opacity, AppearanceSettings, ThemeMode};

/// 窗口底层材质。
///
/// macOS 27 上如果 `NSVisualEffectMaterial` 再次失效（zed#64284），
/// 只需修改这一个函数内的实现（例如降级为 `Opaque` 或补充 AppKit 桥接），
/// 不必触碰任何业务视图。
pub fn backdrop_appearance(appearance: &AppearanceSettings) -> WindowBackgroundAppearance {
    if appearance.sidebar_vibrancy {
        WindowBackgroundAppearance::Blurred
    } else {
        WindowBackgroundAppearance::Opaque
    }
}

/// 把外观设置应用到窗口背景材质。
pub fn apply_window_backdrop(window: &mut Window, appearance: &AppearanceSettings) {
    let backdrop = backdrop_appearance(appearance);
    window.set_background_appearance(backdrop);
    tracing::debug!(?backdrop, "已应用窗口背景材质");
}

/// 解析颜色模式；`System` 读取当前窗口外观。
pub fn resolve_component_mode(mode: ThemeMode, cx: &App) -> ComponentThemeMode {
    match mode {
        ThemeMode::Light => ComponentThemeMode::Light,
        ThemeMode::Dark => ComponentThemeMode::Dark,
        ThemeMode::System => match cx.window_appearance() {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => ComponentThemeMode::Dark,
            WindowAppearance::Light | WindowAppearance::VibrantLight => ComponentThemeMode::Light,
        },
    }
}

/// 应用组件库主题（颜色模式）。
pub fn apply_theme(cx: &mut App, appearance: &AppearanceSettings) {
    let mode = resolve_component_mode(appearance.mode, cx);
    ComponentTheme::change(mode, None, cx);
    tracing::debug!(?mode, "已应用主题颜色模式");
}

/// 壳层调色板：把主题色与外观设置合并成三段式布局要用的具体颜色。
#[derive(Debug, Clone)]
pub struct ShellPalette {
    /// 最左 Icon Rail 底色（半透明）。
    pub rail_bg: Hsla,
    /// 中间侧边栏底色（半透明）。
    pub sidebar_bg: Hsla,
    /// 右侧主卡片背景（完全不透明）。
    pub card_bg: Hsla,
    /// 主卡片极浅描边。
    pub card_border: Hsla,
    /// 主卡片阴影。
    pub card_shadow: BoxShadow,
    /// 主文字颜色。
    pub text: Hsla,
    /// 次级文字颜色。
    pub muted_text: Hsla,
    /// 壳层内浮起的浅色块（例如占位信息卡）。
    pub surface: Hsla,
}

impl ShellPalette {
    /// 依据当前主题与外观设置计算调色板。
    pub fn new(cx: &App, appearance: &AppearanceSettings) -> Self {
        let theme = cx.theme();
        let dark = theme.mode.is_dark();
        let opacity = clamp_sidebar_opacity(appearance.sidebar_opacity);

        // 侧栏底色带 alpha，才能透出窗口底层的毛玻璃；关闭毛玻璃时使用不透明色。
        let sidebar_bg = if appearance.sidebar_vibrancy {
            theme.sidebar.alpha(opacity)
        } else {
            theme.sidebar
        };

        // Icon Rail 在浅色下叠一层 25% 白，在深色下叠一层 35% 近黑。
        let rail_bg: Hsla = if appearance.sidebar_vibrancy {
            if dark {
                rgba(0x1818_1B59).into()
            } else {
                rgba(0xFFFF_FF40).into()
            }
        } else if dark {
            theme.sidebar
        } else {
            theme.background
        };

        Self {
            rail_bg,
            sidebar_bg,
            card_bg: theme.background,
            card_border: theme.border,
            card_shadow: box_shadow(0., 4., 18., 0., theme.foreground.alpha(0.06)),
            text: theme.foreground,
            muted_text: theme.muted_foreground,
            surface: theme.muted,
        }
    }
}

// 逐个导入，避免把 gpui 的 `test` 属性宏带进测试模块。
#[cfg(test)]
mod tests {
    use super::backdrop_appearance;
    use gpui_kit::WindowBackgroundAppearance;
    use melody_core::AppearanceSettings;

    #[test]
    fn vibrancy_switch_maps_to_window_backdrop() {
        let mut appearance = AppearanceSettings::default();
        assert_eq!(
            backdrop_appearance(&appearance),
            WindowBackgroundAppearance::Blurred
        );

        appearance.sidebar_vibrancy = false;
        assert_eq!(
            backdrop_appearance(&appearance),
            WindowBackgroundAppearance::Opaque
        );
    }
}
