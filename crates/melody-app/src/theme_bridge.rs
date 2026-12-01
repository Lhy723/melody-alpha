//! 外观设置到 GPUI 的桥接层。
//!
//! 这一层负责把 [`AppearanceSettings`] 翻译成窗口材质、组件库主题与壳层调色板：
//!
//! - [`apply_component_theme`]：应用组件库主题（颜色模式 + 语义 Token + 字体），
//!   供外观设置页的字段 setter 使用（毛玻璃材质由
//!   [`apply_window_backdrop`] 在拿到 `Window` 时单独同步）；
//! - [`ShellPalette`]：三段式布局要用的具体颜色快照。
//!
//! 关键约束：
//!
//! - `sidebar` Token 保留 alpha（开启毛玻璃时 = 用户设定的透明度），
//!   让左侧栏透出窗口底层材质；
//! - 右侧主卡片使用的 `background` Token 强制 `alpha = 1.0`，绝不半透明；
//! - 所有视图只读取这里的产物或 `cx.theme()` 语义 Token，不出现散落色值。

use gpui_kit::component::{
    box_shadow, ActiveTheme as _, Colorize as _, Theme as ComponentTheme,
    ThemeMode as ComponentThemeMode,
};
use gpui_kit::*;
use melody_core::appearance::{
    clamp_sidebar_opacity, parse_hex as parse_hex_rgb, preset_by_id, AppearanceSettings,
    PresetPalette, ThemeMode, ThemePreset, SYSTEM_FONT_ID,
};

/// 左侧 Icon Rail 相对侧栏底色的额外透明度系数。
///
/// Rail 与侧栏共用同一层铬：沿用侧栏底色且不再额外变淡（`1.0`），两者之
/// 间只靠一条极淡描边分层。之前取 `0.35` 会让 Rail（约 27% 不透明）与侧栏
/// （78% 不透明）之间出现一条竖向色差割裂带。
pub const RAIL_ALPHA_FACTOR: f32 = 1.0;

/// Icon Rail 右侧描边相对主文字色的混合比例（极淡，只用来分层）。
const RAIL_HAIRLINE_MIX: f32 = 0.08;

/// GPUI 的系统字体虚拟家族名。
const SYSTEM_UI_FONT: &str = ".SystemUIFont";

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

/// 只应用组件库主题（颜色模式、语义 Token 与字体）。
///
/// 外观设置页的字段 setter 拿不到 `Window`，因此毛玻璃材质由壳层在下一次
/// 渲染时通过 [`apply_window_backdrop`] 同步；主题本身立即生效。
pub fn apply_component_theme(appearance: &AppearanceSettings, cx: &mut App) {
    let mode = resolve_component_mode(appearance.mode, cx);
    let dark = mode.is_dark();

    // 先切模式：`Theme::change` 会重新装载该模式注册的主题，随后的
    // `Theme::update` 在此基础上覆盖外观设置里的语义 Token。
    ComponentTheme::change(mode, None, cx);

    let preset = preset_by_id(&appearance.preset);
    let palette = preset.palette(dark);
    let opacity = clamp_sidebar_opacity(appearance.sidebar_opacity);
    let font_family = resolve_font_family(&appearance.font_family);

    ComponentTheme::update(cx, |theme| {
        // 背景必须完全不透明：右侧主卡片就画在 background 上。
        // 未自定义时从预设色板按当前明暗解析，浅深两套绝不错误搭配。
        let background = color_or(appearance.background(dark), theme.background).alpha(1.0);
        let foreground = color_or(appearance.foreground(dark), theme.foreground).alpha(1.0);
        let accent = color_or(&appearance.accent_hex, theme.primary).alpha(1.0);
        let accent_foreground = contrast_on(accent);
        let accent_soft = accent.alpha(0.16);

        // 侧栏底色保留 alpha（开启毛玻璃时），关闭毛玻璃时退回不透明。
        let sidebar_base = preset_color(palette.sidebar, theme.sidebar);
        let sidebar = if appearance.sidebar_vibrancy {
            sidebar_base.alpha(opacity)
        } else {
            sidebar_base.alpha(1.0)
        };

        let border = preset_color(palette.border, theme.border);
        let muted = preset_color(palette.muted, theme.muted);
        let muted_foreground = preset_color(palette.muted_foreground, theme.muted_foreground);

        theme.colors.background = background;
        theme.colors.foreground = foreground;
        theme.colors.popover = background;
        theme.colors.popover_foreground = foreground;

        theme.colors.muted = muted;
        theme.colors.muted_foreground = muted_foreground;
        theme.colors.secondary = muted;
        theme.colors.secondary_foreground = foreground;
        theme.colors.secondary_hover = muted.mix(foreground, 0.06);
        theme.colors.secondary_active = muted.mix(foreground, 0.12);

        theme.colors.border = border;
        theme.colors.input = border;
        theme.colors.group_box = muted;
        theme.colors.group_box_foreground = foreground;
        theme.colors.list = background;
        theme.colors.list_hover = muted;
        theme.colors.list_active = accent_soft;
        theme.colors.list_active_border = accent;
        theme.colors.tab_bar = muted;
        theme.colors.tab = background;
        theme.colors.tab_active = background;
        theme.colors.tab_active_foreground = foreground;
        theme.colors.tab_foreground = muted_foreground;

        theme.colors.sidebar = sidebar;
        theme.colors.sidebar_foreground = foreground;
        theme.colors.sidebar_border = border;
        theme.colors.sidebar_accent = accent_soft;
        theme.colors.sidebar_accent_foreground = accent;
        theme.colors.sidebar_primary = accent;
        theme.colors.sidebar_primary_foreground = accent_foreground;

        theme.colors.primary = accent;
        theme.colors.primary_hover = accent.lighten(0.08);
        theme.colors.primary_active = accent.darken(0.08);
        theme.colors.primary_foreground = accent_foreground;
        theme.colors.accent = accent_soft;
        theme.colors.accent_foreground = accent;
        theme.colors.ring = accent.alpha(0.45);

        theme.font_family = font_family;
    });

    tracing::debug!(
        ?mode,
        preset = preset.id,
        accent = %appearance.accent_hex,
        sidebar_opacity = %opacity,
        "已应用外观设置到组件库主题"
    );
}

/// 启动阶段（尚无窗口）只应用颜色模式，避免主题初始化时读取不到窗口外观。
pub fn apply_theme(cx: &mut App, appearance: &AppearanceSettings) {
    let mode = resolve_component_mode(appearance.mode, cx);
    ComponentTheme::change(mode, None, cx);
    tracing::debug!(?mode, "已应用主题颜色模式");
}

/// 解析 `#RRGGBB` 色值；非法输入返回 `None`。
pub fn parse_hex(value: &str) -> Option<Hsla> {
    let rgb = parse_hex_rgb(value)?;
    Some(rgba(u32::from_be_bytes([rgb.r, rgb.g, rgb.b, 0xFF])).into())
}

/// 把颜色格式化成 `#RRGGBB`（忽略 alpha）。仅测试使用，用于断言调色板取值。
#[cfg(test)]
pub fn color_to_hex(color: Hsla) -> String {
    let rgb: Rgba = color.into();
    let channel = |value: f32| (value.clamp(0., 1.) * 255.).round() as u32;
    format!(
        "#{:02X}{:02X}{:02X}",
        channel(rgb.r),
        channel(rgb.g),
        channel(rgb.b)
    )
}

/// 字体标识到 GPUI 家族名的映射。
pub fn resolve_font_family(font_family: &str) -> SharedString {
    let trimmed = font_family.trim();
    if trimmed.is_empty() || trimmed == SYSTEM_FONT_ID {
        SYSTEM_UI_FONT.into()
    } else {
        trimmed.to_string().into()
    }
}

/// 在当前主题上给出一个既清晰又不刺眼的对比文字色。
fn contrast_on(background: Hsla) -> Hsla {
    if background.l > 0.6 {
        hsla(0., 0., 0.12, 1.)
    } else {
        hsla(0., 0., 0.99, 1.)
    }
}

/// 优先使用用户设置里的色值，非法时回退到当前主题的同名 Token。
fn color_or(value: &str, fallback: Hsla) -> Hsla {
    parse_hex(value).unwrap_or(fallback)
}

/// 预设色板色值 -> 具体颜色，解析失败时回退到当前主题 Token。
fn preset_color(value: &str, fallback: Hsla) -> Hsla {
    parse_hex(value).unwrap_or(fallback)
}

/// 颜色模式预览卡用的一组色（不依赖当前主题，浅/深两套都能画）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PreviewPalette {
    /// 预览卡里的“主卡片”底色。
    pub background: Hsla,
    /// 预览卡里的文字色块。
    pub foreground: Hsla,
    /// 预览卡里的左侧栏底色。
    pub sidebar: Hsla,
    /// 预览卡里的次级色块。
    pub muted: Hsla,
}

/// 按预设与明暗取预览色板。
pub fn preview_palette(preset: &ThemePreset, dark: bool) -> PreviewPalette {
    let palette: &PresetPalette = preset.palette(dark);
    let fallback = |value: f32| hsla(0., 0., value, 1.);
    PreviewPalette {
        background: parse_hex(palette.background)
            .unwrap_or_else(|| fallback(if dark { 0.11 } else { 1. })),
        foreground: parse_hex(palette.foreground)
            .unwrap_or_else(|| fallback(if dark { 0.95 } else { 0.1 })),
        sidebar: parse_hex(palette.sidebar)
            .unwrap_or_else(|| fallback(if dark { 0.16 } else { 0.96 })),
        muted: parse_hex(palette.muted).unwrap_or_else(|| fallback(if dark { 0.2 } else { 0.93 })),
    }
}

/// Icon Rail 的最终 alpha：与侧栏同一层铬，只保留色板自身的透明度。
fn rail_alpha(sidebar_opacity: f32) -> f32 {
    (sidebar_opacity * RAIL_ALPHA_FACTOR).clamp(0.0, 1.0)
}

/// 壳层调色板：把主题色与外观设置合并成三段式布局要用的具体颜色。
#[derive(Debug, Clone)]
pub struct ShellPalette {
    /// 最左 Icon Rail 底色（与侧栏同一底色，保留毛玻璃 alpha）。
    pub rail_bg: Hsla,
    /// Icon Rail 右侧极淡描边（用于与侧栏分层，而不是靠色差）。
    pub rail_border: Hsla,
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

        // `sidebar` Token 已经带上了用户设定的 alpha（见 `apply_component_theme`），
        // 这里不能再乘一次，否则透明度会被平方。
        let sidebar_bg = if appearance.sidebar_vibrancy {
            theme.sidebar
        } else {
            theme.sidebar.alpha(1.0)
        };

        // Icon Rail 与侧栏同底色、同 alpha：两段之间不再出现竖向色差割裂带，
        // 仅靠 `rail_border` 的 1px 极淡描边分层。
        let rail_bg = if appearance.sidebar_vibrancy {
            theme.sidebar.alpha(rail_alpha(opacity))
        } else if dark {
            theme.sidebar
        } else {
            theme.background
        };

        Self {
            rail_bg,
            rail_border: theme.foreground.alpha(RAIL_HAIRLINE_MIX),
            sidebar_bg,
            card_bg: theme.background.alpha(1.0),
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
    use super::{
        backdrop_appearance, color_to_hex, parse_hex, preview_palette, rail_alpha,
        resolve_font_family,
    };
    use gpui_kit::WindowBackgroundAppearance;
    use melody_core::{
        default_preset, AppearanceSettings, SIDEBAR_OPACITY_DEFAULT, SIDEBAR_OPACITY_MAX,
        SIDEBAR_OPACITY_MIN, SYSTEM_FONT_ID,
    };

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

    #[test]
    fn hex_round_trip_keeps_the_same_color() {
        let Some(color) = parse_hex("#2563EB") else {
            panic!("合法色值必须解析成功");
        };
        assert_eq!(color_to_hex(color), "#2563EB");
        assert_eq!(color.a, 1.0);
        assert!(parse_hex("#GGGGGG").is_none());
    }

    #[test]
    fn preview_palettes_are_distinct_per_mode() {
        let preset = default_preset();
        let light = preview_palette(preset, false);
        let dark = preview_palette(preset, true);
        assert!(light.background.l > dark.background.l);
        assert!(light.foreground.l < dark.foreground.l);
        assert!(light.sidebar.l > dark.sidebar.l);
        assert_ne!(light.background, dark.background);
    }

    #[test]
    fn rail_opacity_stays_close_to_the_sidebar_layer() {
        // 回归：RAIL_ALPHA_FACTOR 曾经是 0.35，Rail（约 27% 不透明）与侧栏
        // （78% 不透明）之间因此出现一条极突兀的竖向色差割裂带。
        for opacity in [
            SIDEBAR_OPACITY_MIN,
            SIDEBAR_OPACITY_DEFAULT,
            SIDEBAR_OPACITY_MAX,
        ] {
            let rail = rail_alpha(opacity);
            assert!(
                (rail - opacity).abs() < 0.05,
                "opacity={opacity} 时 Rail alpha 必须与侧栏接近，实际 {rail}"
            );
            assert!(rail > 0.5, "Rail 不能太透，否则会透出暗色割裂带");
        }
    }

    #[test]
    fn system_font_maps_to_gpui_virtual_family() {
        assert_eq!(
            resolve_font_family(SYSTEM_FONT_ID).as_ref(),
            ".SystemUIFont"
        );
        assert_eq!(resolve_font_family("").as_ref(), ".SystemUIFont");
        assert_eq!(resolve_font_family("PingFang SC").as_ref(), "PingFang SC");
    }
}
