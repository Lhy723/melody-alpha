//! 外观设置到 GPUI 的桥接层。
//!
//! 这一层负责把 [`AppearanceSettings`] 翻译成窗口材质、组件库主题与壳层调色板：
//!
//! - [`theme_colors`]：把外观设置解析成一组语义颜色快照（纯函数，不读 GPUI
//!   全局态），全部预设 × 明暗 × 毛玻璃组合的唯一真源；
//! - [`apply_component_theme`]：把快照写进组件库主题并切换颜色模式 / 排版，
//!   供外观设置页的字段 setter 使用（毛玻璃材质由
//!   [`apply_window_backdrop`] 在拿到 `Window` 时单独同步）；
//! - [`ShellPalette`]：三段式布局要用的具体颜色快照，同样由 [`theme_colors`]
//!   派生，保证壳层与组件库永远用同一套明暗。
//!
//! 关键约束：
//!
//! - `sidebar` Token 保留 alpha（开启毛玻璃时 = 用户设定的透明度），
//!   让左侧栏透出窗口底层材质；
//! - 右侧主卡片使用的 `background` Token 强制 `alpha = 1.0`，绝不半透明；
//! - 所有视图只读取这里的产物或 `cx.theme()` 语义 Token，不出现散落色值。

use gpui_kit::component::{
    box_shadow, Colorize as _, Theme as ComponentTheme, ThemeMode as ComponentThemeMode,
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

/// macOS 的系统 UI 虚拟字族名（`NSFont` 的 `.SystemUIFont`）。
pub const MACOS_SYSTEM_UI_FONT: &str = ".SystemUIFont";
/// Windows 的系统默认中文 UI 字体（Win10/11 自带的微软雅黑 UI）。
pub const WINDOWS_SYSTEM_UI_FONT: &str = "Microsoft YaHei UI";
/// 其余平台（Linux / BSD）的字体回退名。
pub const FALLBACK_SYSTEM_UI_FONT: &str = "Sans";

/// macOS 的系统等宽字体（与 gpui-component 默认一致）。
pub const MACOS_SYSTEM_MONO_FONT: &str = "Menlo";
/// Windows 的系统等宽字体（与 gpui-component 默认一致）。
pub const WINDOWS_SYSTEM_MONO_FONT: &str = "Consolas";
/// 其余平台（Linux / BSD）的等宽字体回退名。
pub const FALLBACK_SYSTEM_MONO_FONT: &str = "DejaVu Sans Mono";

/// Kettu 排版 token：界面行高。
pub const UI_LINE_HEIGHT: f32 = 1.4;
/// Kettu 排版 token：回复正文行高。
pub const PROSE_LINE_HEIGHT: f32 = 1.65;
/// Kettu 排版 token：用户消息行高。
pub const PROSE_USER_LINE_HEIGHT: f32 = 1.55;
/// Kettu 排版 token：代码行高。
pub const CODE_LINE_HEIGHT: f32 = 1.7;
/// Kettu 排版 token：小号文字字号。
pub const SMALL_FONT_SIZE: f32 = 12.0;
/// Kettu 排版 token：说明文字字号。
pub const CAPTION_FONT_SIZE: f32 = 11.0;
/// Kettu 排版 token：标题字号。
pub const HEADING_FONT_SIZE: f32 = 16.5;
/// Kettu 排版 token：副标题字号。
pub const SUBHEADING_FONT_SIZE: f32 = 15.0;
/// Kettu 排版 token：页面标题字号。
pub const TITLE_FONT_SIZE: f32 = 22.0;
/// Kettu 排版 token：问候语字号下限。
pub const GREETING_FONT_SIZE_MIN: f32 = 28.0;
/// Kettu 排版 token：问候语字号上限。
pub const GREETING_FONT_SIZE_MAX: f32 = 36.0;
/// Kettu 排版 token：常规字重。
pub const WEIGHT_NORMAL: f32 = 400.0;
/// Kettu 排版 token：中等字重。
pub const WEIGHT_MEDIUM: f32 = 500.0;
/// Kettu 排版 token：半粗字重。
pub const WEIGHT_SEMIBOLD: f32 = 600.0;
/// Kettu 排版 token：粗体字重。
pub const WEIGHT_BOLD: f32 = 700.0;

/// 一次外观解析后的排版快照。
///
/// 字体族已经按平台解析成 GPUI 可用的字族名；字号已钳制到合法区间。
/// 行高 / 字重等常量与 Kettu 的 `theme.css` 保持一致，供视图直接引用。
#[derive(Debug, Clone, PartialEq)]
pub struct Typography {
    /// 界面字体（GPUI 字族名）。
    pub ui_font_family: SharedString,
    /// 回复正文字体。
    pub prose_font_family: SharedString,
    /// 代码字体。
    pub code_font_family: SharedString,
    /// 终端字体。
    pub terminal_font_family: SharedString,
    /// 界面字号。
    pub ui_size: f32,
    /// 回复正文字号。
    pub prose_size: f32,
    /// 会话正文（thread prose）字号 = `prose_size - 1`。
    pub thread_prose_size: f32,
    /// 代码字号。
    pub code_size: f32,
    /// 终端字号。
    pub terminal_size: f32,
    /// 界面行高。
    pub ui_line_height: f32,
    /// 回复正文行高。
    pub prose_line_height: f32,
    /// 用户消息行高。
    pub prose_user_line_height: f32,
    /// 代码行高。
    pub code_line_height: f32,
    /// 小号文字字号。
    pub small_size: f32,
    /// 说明文字字号。
    pub caption_size: f32,
    /// 标题字号。
    pub heading_size: f32,
    /// 副标题字号。
    pub subheading_size: f32,
    /// 页面标题字号。
    pub title_size: f32,
    /// 问候语字号下限。
    pub greeting_size_min: f32,
    /// 问候语字号上限。
    pub greeting_size_max: f32,
    /// 常规字重。
    pub weight_normal: f32,
    /// 中等字重。
    pub weight_medium: f32,
    /// 半粗字重。
    pub weight_semibold: f32,
    /// 粗体字重。
    pub weight_bold: f32,
}

impl Typography {
    /// 终端表面使用的字体快照。
    pub fn terminal(&self) -> TerminalTypography {
        TerminalTypography {
            font_family: self.terminal_font_family.clone(),
            font_size: self.terminal_size,
        }
    }
}

/// 终端表面使用的字体快照，由 [`apply_component_theme`] 写入 GPUI 全局态。
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalTypography {
    /// 终端字体（GPUI 字族名）。
    pub font_family: SharedString,
    /// 终端字号（逻辑像素）。
    pub font_size: f32,
}

impl Global for TerminalTypography {}

/// 把外观设置解析成排版快照。
///
/// 字体继承规则：界面字体为空时回退旧版 `font_family`；回复为空时继承界面；
/// 代码为空时回退系统等宽字体；终端为空时继承代码字体。
pub(crate) fn typography(appearance: &AppearanceSettings) -> Typography {
    let settings = appearance.typography.sanitized();
    let ui_font_family = if settings.ui_font_family.is_empty() {
        resolve_font_family(&appearance.font_family)
    } else {
        resolve_font_family(&settings.ui_font_family)
    };
    let prose_font_family = if settings.prose_font_family.is_empty() {
        ui_font_family.clone()
    } else {
        resolve_font_family(&settings.prose_font_family)
    };
    let code_font_family = if settings.code_font_family.is_empty() {
        resolve_mono_font_family(SYSTEM_FONT_ID)
    } else {
        resolve_mono_font_family(&settings.code_font_family)
    };
    let terminal_font_family = if settings.terminal_font_family.is_empty() {
        code_font_family.clone()
    } else {
        resolve_mono_font_family(&settings.terminal_font_family)
    };

    Typography {
        ui_font_family,
        prose_font_family,
        code_font_family,
        terminal_font_family,
        ui_size: settings.ui_size,
        prose_size: settings.prose_size,
        thread_prose_size: (settings.prose_size - 1.0).max(1.0),
        code_size: settings.code_size,
        terminal_size: settings.terminal_size,
        ui_line_height: UI_LINE_HEIGHT,
        prose_line_height: PROSE_LINE_HEIGHT,
        prose_user_line_height: PROSE_USER_LINE_HEIGHT,
        code_line_height: CODE_LINE_HEIGHT,
        small_size: SMALL_FONT_SIZE,
        caption_size: CAPTION_FONT_SIZE,
        heading_size: HEADING_FONT_SIZE,
        subheading_size: SUBHEADING_FONT_SIZE,
        title_size: TITLE_FONT_SIZE,
        greeting_size_min: GREETING_FONT_SIZE_MIN,
        greeting_size_max: GREETING_FONT_SIZE_MAX,
        weight_normal: WEIGHT_NORMAL,
        weight_medium: WEIGHT_MEDIUM,
        weight_semibold: WEIGHT_SEMIBOLD,
        weight_bold: WEIGHT_BOLD,
    }
}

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

/// 解析颜色模式：`mode` 是显式明暗还是「跟随系统」由 `window` 决定。
///
/// 抽成不依赖 `App` 的纯函数，才能对「全部模式 × 全部系统外观」组合做断言。
fn component_mode_for(mode: ThemeMode, window: WindowAppearance) -> ComponentThemeMode {
    match mode {
        ThemeMode::Light => ComponentThemeMode::Light,
        ThemeMode::Dark => ComponentThemeMode::Dark,
        ThemeMode::System => match window {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => ComponentThemeMode::Dark,
            WindowAppearance::Light | WindowAppearance::VibrantLight => ComponentThemeMode::Light,
        },
    }
}

/// 解析颜色模式；`System` 读取当前窗口外观。
pub fn resolve_component_mode(mode: ThemeMode, cx: &App) -> ComponentThemeMode {
    component_mode_for(mode, cx.window_appearance())
}

/// 浮层、弹层、搜索条与卡片等抬升表面底色。
///
/// 浅色直接沿用主背景色（依靠描边与阴影分层）；深色在主背景色上混入少量
/// `muted` 与 `foreground`（Oklab 空间插值），保证在「默认简约 / 深海蓝 /
/// 暖纸米白」三套预设下都保留各自色温而不偏冷灰。
#[cfg_attr(not(test), allow(dead_code))]
pub fn surface_elevated(theme: &ComponentTheme) -> Hsla {
    if theme.mode.is_dark() {
        theme
            .background
            .mix_oklab(theme.muted, 0.65)
            .mix_oklab(theme.foreground, 0.96)
            .alpha(1.0)
    } else {
        theme.background
    }
}

/// 激活态标签胶囊、悬停浮起控件等更高一层表面底色。
///
/// 浅色仍沿用主背景色（避免在浅底上叠出脏灰）；深色比 [`surface_elevated`]
/// 再略微提亮，保持与预设色板同色相。
#[cfg_attr(not(test), allow(dead_code))]
pub fn surface_raised(theme: &ComponentTheme) -> Hsla {
    if theme.mode.is_dark() {
        theme
            .background
            .mix_oklab(theme.muted, 0.25)
            .mix_oklab(theme.foreground, 0.91)
            .alpha(1.0)
    } else {
        theme.background
    }
}

/// 跨视图共享的语义状态色与 Swarm 成员色板。
///
/// 全部颜色随当前明暗模式自适应；柔和底色使用透明通道叠加在目标表面上，
/// 因此会自然吸收不同主题预设的冷暖底调。
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(not(test), allow(dead_code))]
pub struct SemanticPalette {
    /// 信息色前景。
    pub info: Hsla,
    /// 信息色柔和底色。
    pub info_bg: Hsla,
    /// 成功色前景。
    pub success: Hsla,
    /// 成功色柔和底色。
    pub success_bg: Hsla,
    /// 警告色前景。
    pub warning: Hsla,
    /// 警告色柔和底色。
    pub warning_bg: Hsla,
    /// 危险/错误色前景。
    pub danger: Hsla,
    /// 危险/错误色柔和底色。
    pub danger_bg: Hsla,
    /// 紫色强调前景。
    pub purple: Hsla,
    /// 紫色柔和底色。
    pub purple_bg: Hsla,
    /// 粉色强调前景。
    pub pink: Hsla,
    /// 粉色柔和底色。
    pub pink_bg: Hsla,
    /// 青色强调前景。
    pub cyan: Hsla,
    /// 青色柔和底色。
    pub cyan_bg: Hsla,
    /// 中性色前景（随主题 `muted_foreground` 自适应）。
    pub neutral: Hsla,
    /// 中性柔和底色（随主题 `muted` 自适应）。
    pub neutral_bg: Hsla,
    /// Swarm 成员语义色数组，顺序严格对齐 `SwarmMemberColorKey`：
    /// `[Blue, Purple, Green, Cyan, Pink]`。
    pub member_colors: [Hsla; 5],
}

/// 计算当前组件主题对应的语义状态色板。
#[cfg_attr(not(test), allow(dead_code))]
pub fn semantic_palette(theme: &ComponentTheme) -> SemanticPalette {
    let is_dark = theme.mode.is_dark();
    let bg_alpha = if is_dark { 0.16 } else { 0.10 };

    let (info, success, warning, danger, purple, pink, cyan): (
        Hsla,
        Hsla,
        Hsla,
        Hsla,
        Hsla,
        Hsla,
        Hsla,
    ) = if is_dark {
        (
            rgb(0x5ea2ff).into(),
            rgb(0x4ade80).into(),
            rgb(0xfbbf24).into(),
            rgb(0xf87171).into(),
            rgb(0xb794ff).into(),
            rgb(0xf472b6).into(),
            rgb(0x38bdf8).into(),
        )
    } else {
        (
            rgb(0x2563eb).into(),
            rgb(0x16a34a).into(),
            rgb(0xb45309).into(),
            rgb(0xdc2626).into(),
            rgb(0x7c3aed).into(),
            rgb(0xdb2777).into(),
            rgb(0x0284c7).into(),
        )
    };

    SemanticPalette {
        info,
        info_bg: info.alpha(bg_alpha),
        success,
        success_bg: success.alpha(bg_alpha),
        warning,
        warning_bg: warning.alpha(bg_alpha),
        danger,
        danger_bg: danger.alpha(bg_alpha),
        purple,
        purple_bg: purple.alpha(bg_alpha),
        pink,
        pink_bg: pink.alpha(bg_alpha),
        cyan,
        cyan_bg: cyan.alpha(bg_alpha),
        neutral: theme.muted_foreground,
        neutral_bg: theme.muted,
        member_colors: [info, purple, success, cyan, pink],
    }
}

/// 一次主题应用后的一组语义颜色快照。
///
/// 纯数据、不读 GPUI 全局态：既被 [`apply_component_theme`] 写进组件库主题，
/// 也被 [`ShellPalette`] 用来算壳层底色。组件主题与壳层因此永远出自同一份
/// 色板，「一半浅色一半深色」的混血配色没有进来的路。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThemeColors {
    /// 主卡片背景（始终不透明）。
    pub background: Hsla,
    /// 主文字颜色（始终不透明）。
    pub foreground: Hsla,
    /// 次级浮起底色（hover 行、分组、tab bar）。
    pub muted: Hsla,
    /// 次级文字颜色。
    pub muted_foreground: Hsla,
    /// 描边 / 分割线。
    pub border: Hsla,
    /// 侧栏底色（开启毛玻璃时保留用户设定的 alpha）。
    pub sidebar: Hsla,
    /// 侧栏文字颜色。
    pub sidebar_foreground: Hsla,
    /// 侧栏选中 / 悬停的柔和中性高亮。
    ///
    /// 刻意不用强调色：整块淡蓝在深色侧栏里显得很重，而中性灰既能标出
    /// 当前项，又能和侧栏底色自然融合。
    pub sidebar_selection: Hsla,
    /// 列表行 hover 底色。
    pub list_hover: Hsla,
    /// 列表行选中底色（强调色的淡色）。
    pub list_active: Hsla,
    /// 强调色本体。
    pub primary: Hsla,
    /// 强调色上的文字颜色。
    pub primary_foreground: Hsla,
    /// 强调色的淡色背景。
    pub accent: Hsla,
    /// 淡色背景上的文字 / 图标颜色。
    pub accent_foreground: Hsla,
}

impl ThemeColors {
    /// 把快照写进组件库主题的全部语义 Token。
    pub fn apply_to(self, theme: &mut ComponentTheme) {
        theme.colors.background = self.background;
        theme.colors.foreground = self.foreground;
        theme.colors.popover = self.background;
        theme.colors.popover_foreground = self.foreground;

        theme.colors.muted = self.muted;
        theme.colors.muted_foreground = self.muted_foreground;
        theme.colors.secondary = self.muted;
        theme.colors.secondary_foreground = self.foreground;
        // 注意 `Colorize::mix` 的 factor 是**第一个参数（self）的权重**：
        // 想得到「muted 为主、掺一点前景色」的浅灰，必须传接近 1 的系数。
        // 之前写成 0.06 会变成 94% 前景色（近黑），幽灵按钮的 hover / 选中
        // 因此画成一块黑底，选中图标几乎看不见。
        theme.colors.secondary_hover = self.muted.mix(self.foreground, 0.94);
        theme.colors.secondary_active = self.muted.mix(self.foreground, 0.88);

        theme.colors.border = self.border;
        theme.colors.input = self.border;
        theme.colors.group_box = self.muted;
        theme.colors.group_box_foreground = self.foreground;
        theme.colors.list = self.background;
        theme.colors.list_hover = self.list_hover;
        theme.colors.list_active = self.list_active;
        theme.colors.list_active_border = self.primary;
        theme.colors.tab_bar = self.muted;
        theme.colors.tab = self.background;
        theme.colors.tab_active = self.background;
        theme.colors.tab_active_foreground = self.foreground;
        theme.colors.tab_foreground = self.muted_foreground;

        theme.colors.sidebar = self.sidebar;
        theme.colors.sidebar_foreground = self.sidebar_foreground;
        theme.colors.sidebar_border = self.border;
        theme.colors.sidebar_accent = self.sidebar_selection;
        theme.colors.sidebar_accent_foreground = self.sidebar_foreground;
        theme.colors.sidebar_primary = self.primary;
        theme.colors.sidebar_primary_foreground = self.primary_foreground;

        theme.colors.primary = self.primary;
        theme.colors.primary_hover = self.primary.lighten(0.08);
        theme.colors.primary_active = self.primary.darken(0.08);
        theme.colors.primary_foreground = self.primary_foreground;
        theme.colors.accent = self.accent;
        theme.colors.accent_foreground = self.accent_foreground;
        theme.colors.ring = self.primary.alpha(0.45);
    }
}

/// 把外观设置解析成一组语义颜色。
///
/// `dark` 由调用方给出（`System` 模式由窗口外观决定），所有颜色都按这个
/// 明暗解析：背景 / 侧栏 / hover 行来自**同一套**预设色板，绝不交叉搭配。
pub fn theme_colors(appearance: &AppearanceSettings, dark: bool) -> ThemeColors {
    let preset = preset_by_id(&appearance.preset);
    let palette = preset.palette(dark);
    let fallback = FallbackPalette::for_mode(dark);
    let opacity = clamp_sidebar_opacity(appearance.sidebar_opacity);

    // 背景必须完全不透明：右侧主卡片就画在 background 上。
    let background = color_or(appearance.background(dark), fallback.background).alpha(1.0);
    let foreground = color_or(appearance.foreground(dark), fallback.foreground).alpha(1.0);

    // 侧栏底色保留 alpha（开启毛玻璃时），关闭毛玻璃时退回不透明。
    let sidebar_base = preset_color(palette.sidebar, fallback.sidebar);
    let sidebar = if appearance.sidebar_vibrancy {
        sidebar_base.alpha(opacity)
    } else {
        sidebar_base.alpha(1.0)
    };

    let muted = preset_color(palette.muted, fallback.muted);
    let primary = color_or(
        &appearance.accent_hex,
        preset_color(preset.accent_hex, fallback.accent),
    )
    .alpha(1.0);
    let primary_foreground = contrast_on(primary);
    let accent = primary.alpha(0.16);

    ThemeColors {
        background,
        foreground,
        muted,
        muted_foreground: preset_color(palette.muted_foreground, fallback.muted_foreground),
        border: preset_color(palette.border, fallback.border),
        sidebar,
        sidebar_foreground: foreground,
        // factor 是 `muted` 的权重：93% / 88% 的 muted 掺入少量主文字色，
        // 浅色下得到比侧栏略深的浅灰，深色下得到略亮的深灰。
        sidebar_selection: muted.mix(foreground, if dark { 0.88 } else { 0.93 }),
        list_hover: muted,
        list_active: accent,
        primary,
        primary_foreground,
        accent,
        accent_foreground: primary,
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

    let colors = theme_colors(appearance, dark);
    let typography = typography(appearance);
    cx.set_global(typography.terminal());

    ComponentTheme::update(cx, |theme| {
        colors.apply_to(theme);
        theme.font_family = typography.ui_font_family.clone();
        theme.font_size = px(typography.ui_size);
        theme.mono_font_family = typography.code_font_family.clone();
        theme.mono_font_size = px(typography.code_size);
    });

    tracing::debug!(
        ?mode,
        preset = appearance.preset,
        accent = %appearance.accent_hex,
        sidebar_opacity = %clamp_sidebar_opacity(appearance.sidebar_opacity),
        ui_size = typography.ui_size,
        code_size = typography.code_size,
        "已应用外观设置到组件库主题"
    );
}

/// 启动阶段（尚无窗口）只应用颜色模式与排版快照，避免主题初始化时读取不到窗口外观。
pub fn apply_theme(cx: &mut App, appearance: &AppearanceSettings) {
    let mode = resolve_component_mode(appearance.mode, cx);
    ComponentTheme::change(mode, None, cx);
    cx.set_global(typography(appearance).terminal());
    tracing::debug!(?mode, "已应用主题颜色模式");
}

/// 解析 `#RRGGBB` 色值；非法输入返回 `None`。
pub fn parse_hex(value: &str) -> Option<Hsla> {
    let rgb = parse_hex_rgb(value)?;
    Some(rgba(u32::from_be_bytes([rgb.r, rgb.g, rgb.b, 0xFF])).into())
}

/// 把颜色格式化成 `#RRGGBB`（忽略 alpha）。
///
/// 仅供颜色相关的单测核对色值，不参与生产渲染；因此只在测试构建里存在。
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

/// 把带 alpha 的颜色合成到不透明的 `base` 上（结果 alpha 恒为 1）。
///
/// 仅供颜色相关的单测核对对比度，不参与生产渲染。
#[cfg(test)]
pub fn flatten(color: Hsla, base: Hsla) -> Hsla {
    let foreground: Rgba = color.into();
    let background: Rgba = base.into();
    let alpha = foreground.a.clamp(0., 1.);
    let mix = |foreground: f32, background: f32| foreground * alpha + background * (1. - alpha);
    Rgba {
        r: mix(foreground.r, background.r),
        g: mix(foreground.g, background.g),
        b: mix(foreground.b, background.b),
        a: 1.0,
    }
    .into()
}

/// WCAG 相对亮度（输入应为不透明颜色）。
#[cfg(test)]
fn relative_luminance(color: Hsla) -> f32 {
    let rgb: Rgba = color.into();
    let channel = |value: f32| {
        if value <= 0.039_28 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(rgb.r) + 0.7152 * channel(rgb.g) + 0.0722 * channel(rgb.b)
}

/// 两个不透明颜色的 WCAG 对比度（`1.0` = 完全相同，`21.0` = 黑白）。
///
/// 仅供颜色对比度单测使用；输入若带 alpha，应先
/// 用 [`flatten`] 合成到同一明暗的底板上。
#[cfg(test)]
pub fn contrast_ratio(a: Hsla, b: Hsla) -> f32 {
    let a = relative_luminance(a);
    let b = relative_luminance(b);
    let (light, dark) = if a >= b { (a, b) } else { (b, a) };
    (light + 0.05) / (dark + 0.05)
}

/// 字体标识到 GPUI 家族名的映射（按目标平台解析系统字体）。
pub fn resolve_font_family(font_family: &str) -> SharedString {
    resolve_font_family_for_platform(font_family, std::env::consts::OS)
}

/// 字体标识到 GPUI 家族名的映射，平台由调用方显式传入。
///
/// 抽成纯函数的目的：系统字体是**平台相关**的——macOS 的 `.SystemUIFont`
/// 在 Windows 上并不存在（会静默回退到某个不可控字族），Windows 必须显式
/// 请求 `Microsoft YaHei UI` 才有正确的中文渲染。`os` 与
/// `std::env::consts::OS` 同名（`macos` / `windows` / `linux`），因此在 macOS
/// 上也能对三个平台的解析结果做断言。
///
/// 用户显式指定的字体名原样透传：只有「系统默认」与空串才走平台映射。
pub fn resolve_font_family_for_platform(font_family: &str, os: &str) -> SharedString {
    let trimmed = font_family.trim();
    if !trimmed.is_empty() && trimmed != SYSTEM_FONT_ID {
        return trimmed.to_string().into();
    }

    match os {
        "macos" => MACOS_SYSTEM_UI_FONT.into(),
        "windows" => WINDOWS_SYSTEM_UI_FONT.into(),
        _ => FALLBACK_SYSTEM_UI_FONT.into(),
    }
}

/// 等宽字体标识到 GPUI 家族名的映射（按目标平台解析系统等宽字体）。
pub fn resolve_mono_font_family(font_family: &str) -> SharedString {
    resolve_mono_font_family_for_platform(font_family, std::env::consts::OS)
}

/// 等宽字体标识到 GPUI 家族名的映射，平台由调用方显式传入。
///
/// 与 [`resolve_font_family_for_platform`] 同构：`system` 与空串落到各平台
/// 的系统等宽字体，显式字族原样透传。
pub fn resolve_mono_font_family_for_platform(font_family: &str, os: &str) -> SharedString {
    let trimmed = font_family.trim();
    if !trimmed.is_empty() && trimmed != SYSTEM_FONT_ID {
        return trimmed.to_string().into();
    }

    match os {
        "macos" => MACOS_SYSTEM_MONO_FONT.into(),
        "windows" => WINDOWS_SYSTEM_MONO_FONT.into(),
        _ => FALLBACK_SYSTEM_MONO_FONT.into(),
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

/// 优先使用用户设置里的色值，非法时回退到同一明暗下的兜底色。
fn color_or(value: &str, fallback: Hsla) -> Hsla {
    parse_hex(value).unwrap_or(fallback)
}

/// 预设色板色值 -> 具体颜色，解析失败时回退到同一明暗下的兜底色。
fn preset_color(value: &str, fallback: Hsla) -> Hsla {
    parse_hex(value).unwrap_or(fallback)
}

/// 预设色板里出现非法色值时的兜底色板。
///
/// 按明暗各备一套——兜底也必须留在同一套明暗里，绝不跨明暗借色。
#[derive(Debug, Clone, Copy)]
struct FallbackPalette {
    background: Hsla,
    foreground: Hsla,
    sidebar: Hsla,
    border: Hsla,
    muted: Hsla,
    muted_foreground: Hsla,
    accent: Hsla,
}

impl FallbackPalette {
    fn for_mode(dark: bool) -> Self {
        if dark {
            Self {
                background: hsla(0., 0., 0.11, 1.),
                foreground: hsla(0., 0., 0.95, 1.),
                sidebar: hsla(0., 0., 0.16, 1.),
                border: hsla(0., 0., 0.22, 1.),
                muted: hsla(0., 0., 0.20, 1.),
                muted_foreground: hsla(0., 0., 0.70, 1.),
                accent: hsla(217., 0.91, 0.53, 1.),
            }
        } else {
            Self {
                background: hsla(0., 0., 1., 1.),
                foreground: hsla(0., 0., 0.10, 1.),
                sidebar: hsla(0., 0., 0.96, 1.),
                border: hsla(0., 0., 0.88, 1.),
                muted: hsla(0., 0., 0.94, 1.),
                muted_foreground: hsla(0., 0., 0.45, 1.),
                accent: hsla(217., 0.91, 0.53, 1.),
            }
        }
    }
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
    ///
    /// 默认与 [`Self::sidebar_bg`] 完全相同——此时 Rail 不自绘底色，直接
    /// 共用根容器的单层蒙层；只有「浅色 + 关闭毛玻璃」时它才等于
    /// [`Self::card_bg`]，需要由 [`Self::rail_overlay_bg`] 单独覆盖一层。
    pub rail_bg: Hsla,
    /// Icon Rail 右侧极淡描边（用于与侧栏分层，而不是靠色差）。
    ///
    /// 实际绘制值由 [`Self::rail_divider`] 给出：折叠态会退成透明（Rail
    /// 直接贴主卡片，描边会变成一道贯通全窗口的竖线）。
    pub rail_border: Hsla,
    /// 中间侧边栏底色（半透明），同时是**壳层铬的唯一一层**，见
    /// [`Self::chrome_bg`]。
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
    /// 壳层内浮起的浅色块（仅供单元测试核对色板同源）。
    #[cfg(test)]
    pub surface: Hsla,
}

impl ShellPalette {
    /// 依据当前外观设置计算调色板（`System` 模式按当前窗口外观定明暗）。
    pub fn new(cx: &App, appearance: &AppearanceSettings) -> Self {
        let dark = resolve_component_mode(appearance.mode, cx).is_dark();
        Self::for_appearance(appearance, dark)
    }

    /// 明暗由调用方给出的版本，供单元测试遍历全部预设 × 模式。
    pub fn for_appearance(appearance: &AppearanceSettings, dark: bool) -> Self {
        Self::from_colors(&theme_colors(appearance, dark), appearance, dark)
    }

    /// 从主题色快照派生壳层调色板。
    ///
    /// 与 [`apply_component_theme`] 共用同一份 [`ThemeColors`]：壳层和组件库
    /// 不会各自算一套颜色，因此不存在「侧栏深、卡片浅」这类割裂。
    pub fn from_colors(colors: &ThemeColors, appearance: &AppearanceSettings, dark: bool) -> Self {
        let opacity = clamp_sidebar_opacity(appearance.sidebar_opacity);

        // `sidebar` 已经带上了用户设定的 alpha（见 [`theme_colors`]），
        // 这里不能再乘一次，否则透明度会被平方。
        let sidebar_bg = colors.sidebar;

        // Icon Rail 与侧栏同底色、同 alpha：两段之间不再出现竖向色差割裂带，
        // 仅靠 `rail_border` 的 1px 极淡描边分层。
        let rail_bg = if appearance.sidebar_vibrancy {
            sidebar_bg.alpha(rail_alpha(opacity))
        } else if dark {
            sidebar_bg
        } else {
            colors.background
        };

        Self {
            rail_bg,
            rail_border: colors.foreground.alpha(RAIL_HAIRLINE_MIX),
            sidebar_bg,
            card_bg: colors.background.alpha(1.0),
            card_border: colors.border,
            card_shadow: box_shadow(0., 4., 18., 0., colors.foreground.alpha(0.06)),
            text: colors.foreground,
            muted_text: colors.muted_foreground,
            #[cfg(test)]
            surface: colors.muted,
        }
    }

    /// 壳层铬底色：整窗唯一的一层蒙层，由根容器 `#melody-shell-root` 绘制。
    ///
    /// Icon Rail、侧边栏、闲置分割条、折叠态 38px 顶栏与主卡片外围留白都
    /// 透明地坐在这一层上，因此无论折叠与否，左右两侧看到的都是同一次
    /// alpha 合成，不会在 `x = 52px` 处出现明暗断层。
    pub fn chrome_bg(&self) -> Hsla {
        self.sidebar_bg
    }

    /// Icon Rail 需要单独覆盖的底色；`None` 表示保持透明、共用根底色。
    ///
    /// 只有 `rail_bg` 与根底色不同（即「浅色 + 关闭毛玻璃」）时才返回
    /// `Some`。这种覆盖层是**完全不透明**的（来自 `card_bg`），所以不会与
    /// 根蒙层再叠一次 alpha；其余情况 Rail 只保留 1px `rail_border` 分层。
    pub fn rail_overlay_bg(&self) -> Option<Hsla> {
        (self.rail_bg != self.sidebar_bg).then_some(self.rail_bg)
    }

    /// Icon Rail 右侧那条 1px 分隔描边的颜色。
    ///
    /// 展开时 Rail 旁边是同一层玻璃的侧栏，极淡描边负责结构分层；折叠时
    /// Rail 直接贴着主卡片，那条描边会与卡片左描边并成一条从窗口顶部到底部
    /// 的竖线（看起来像把左侧玻璃劈开的断层），所以折叠态直接透明。
    /// 描边宽度始终占位，只换颜色，折叠切换时不会产生 1px 抖动。
    pub fn rail_divider(&self, sidebar_collapsed: bool) -> Hsla {
        if sidebar_collapsed {
            transparent_black()
        } else {
            self.rail_border
        }
    }
}

// 逐个导入，避免把 gpui 的 `test` 属性宏带进测试模块。
#[cfg(test)]
mod tests {
    use std::fs;

    use super::{
        backdrop_appearance, color_to_hex, component_mode_for, parse_hex, preview_palette,
        rail_alpha, resolve_font_family, resolve_font_family_for_platform,
        resolve_mono_font_family_for_platform, semantic_palette, surface_elevated, surface_raised,
        theme_colors, typography, ShellPalette, ThemeColors, RAIL_HAIRLINE_MIX,
    };
    use gpui_kit::component::{Theme as ComponentTheme, ThemeMode as ComponentThemeMode};
    use gpui_kit::{hsla, Hsla, Rgba, WindowAppearance, WindowBackgroundAppearance};
    use melody_core::{
        appearance::{clamp_sidebar_opacity, TypographySettings},
        default_preset, preset_by_id, AppearanceSettings, ConfigStore, ThemeMode,
        SIDEBAR_OPACITY_DEFAULT, SIDEBAR_OPACITY_MAX, SIDEBAR_OPACITY_MIN, SYSTEM_FONT_ID,
        THEME_PRESETS,
    };

    /// 正文的最低可读对比度（WCAG AAA 正文）。
    const MIN_BODY_CONTRAST: f32 = 7.0;
    /// 次级文字 / 非正文元素的最低对比度（WCAG AA）。
    const MIN_UI_CONTRAST: f32 = 4.5;

    /// 全部系统外观取值（`System` 模式要按它定明暗）。
    const ALL_WINDOW_APPEARANCES: [WindowAppearance; 4] = [
        WindowAppearance::Light,
        WindowAppearance::VibrantLight,
        WindowAppearance::Dark,
        WindowAppearance::VibrantDark,
    ];

    /// 某一明暗下的「窗口底层」，半透明色按它合成。
    ///
    /// 必须同明暗合成：拿浅色底板算深色半透明色会把对比度算虚。
    fn mode_base(dark: bool) -> Hsla {
        if dark {
            hsla(0., 0., 0.11, 1.)
        } else {
            hsla(0., 0., 1., 1.)
        }
    }

    /// WCAG 相对亮度（0 = 黑，1 = 白）；半透明色先按 `over` 合成。
    fn relative_luminance(color: Hsla, over: Hsla) -> f32 {
        let fg: Rgba = color.into();
        let bg: Rgba = over.into();
        let alpha = fg.a.clamp(0., 1.);
        let channel = |fg: f32, bg: f32| {
            let value = fg * alpha + bg * (1. - alpha);
            if value <= 0.039_28 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(fg.r, bg.r) + 0.7152 * channel(fg.g, bg.g) + 0.0722 * channel(fg.b, bg.b)
    }

    /// 明暗内的相对亮度：半透明色按同明暗底板合成。
    fn luminance_in_mode(color: Hsla, dark: bool) -> f32 {
        relative_luminance(color, mode_base(dark))
    }

    /// WCAG 对比度（1 = 完全一样，21 = 黑白）。
    fn contrast_ratio(a: f32, b: f32) -> f32 {
        let (light, dark) = if a >= b { (a, b) } else { (b, a) };
        (light + 0.05) / (dark + 0.05)
    }

    /// 断言一组主题颜色「同属一套明暗」且关键配对都达到最低可读对比度。
    ///
    /// 这是防「浅深色混血」的核心断言：背景 / 侧栏 / hover 行必须全亮或全暗，
    /// 正文落在对立面；任何一半浅色一半深色的组合都会在这里失败。
    fn assert_theme_is_readable(colors: &ThemeColors, dark: bool, label: &str) {
        let mode = if dark { "深色" } else { "浅色" };
        let background = luminance_in_mode(colors.background, dark);
        let sidebar = luminance_in_mode(colors.sidebar, dark);
        let list_hover = luminance_in_mode(colors.list_hover, dark);
        let foreground = luminance_in_mode(colors.foreground, dark);

        for (name, luma) in [
            ("background", background),
            ("sidebar", sidebar),
            ("list_hover", list_hover),
        ] {
            if dark {
                assert!(
                    luma < 0.12,
                    "{label}：{mode}下 {name} 不够深（luma={luma:.4}），出现浅深混血"
                );
            } else {
                assert!(
                    luma > 0.8,
                    "{label}：{mode}下 {name} 不够亮（luma={luma:.4}），出现浅深混血"
                );
            }
        }
        if dark {
            assert!(
                foreground > 0.5,
                "{label}：{mode}下正文不够亮（luma={foreground:.4}），会看不清"
            );
        } else {
            assert!(
                foreground < 0.2,
                "{label}：{mode}下正文不够深（luma={foreground:.4}），会看不清"
            );
        }

        let pairs = [
            (
                "background / foreground",
                background,
                foreground,
                MIN_BODY_CONTRAST,
            ),
            (
                "sidebar / sidebar_foreground",
                sidebar,
                luminance_in_mode(colors.sidebar_foreground, dark),
                MIN_BODY_CONTRAST,
            ),
            (
                "list_hover / foreground",
                list_hover,
                foreground,
                MIN_BODY_CONTRAST,
            ),
            (
                "background / muted_foreground",
                background,
                luminance_in_mode(colors.muted_foreground, dark),
                MIN_UI_CONTRAST,
            ),
        ];
        for (pair, a, b, minimum) in pairs {
            let ratio = contrast_ratio(a, b);
            assert!(
                ratio >= minimum,
                "{label}：{mode}下 {pair} 对比度 {ratio:.2} 低于 {minimum}"
            );
        }

        // 主卡片与正文必须完全不透明，否则窗口底层材质会透出来变成怪色。
        assert_eq!(colors.background.a, 1.0, "{label}：主卡片背景必须不透明");
        assert_eq!(colors.foreground.a, 1.0, "{label}：主文字必须不透明");
    }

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
    fn system_font_maps_to_the_platform_family() {
        // 当前平台与显式平台两条路径必须一致。
        assert_eq!(
            resolve_font_family(SYSTEM_FONT_ID),
            resolve_font_family_for_platform(SYSTEM_FONT_ID, std::env::consts::OS)
        );
        assert_eq!(
            resolve_font_family(""),
            resolve_font_family_for_platform("", std::env::consts::OS)
        );
        if cfg!(target_os = "macos") {
            assert_eq!(
                resolve_font_family(SYSTEM_FONT_ID).as_ref(),
                ".SystemUIFont"
            );
        }
        assert_eq!(resolve_font_family("PingFang SC").as_ref(), "PingFang SC");
    }

    #[test]
    fn system_font_family_follows_each_platform() {
        // 三平台全覆盖：macOS 的 `.SystemUIFont` 在 Windows 上并不存在，
        // Linux 也没有这个虚拟字族名，各自必须映射到真实可用的字体。
        assert_eq!(
            resolve_font_family_for_platform(SYSTEM_FONT_ID, "macos").as_ref(),
            ".SystemUIFont"
        );
        assert_eq!(
            resolve_font_family_for_platform(SYSTEM_FONT_ID, "windows").as_ref(),
            "Microsoft YaHei UI"
        );
        assert_eq!(
            resolve_font_family_for_platform(SYSTEM_FONT_ID, "linux").as_ref(),
            "Sans"
        );
        // 空串与纯空白同样落到平台默认字体（旧配置里字体字段可能为空）。
        for blank in ["", "   ", "\t"] {
            assert_eq!(
                resolve_font_family_for_platform(blank, "windows").as_ref(),
                "Microsoft YaHei UI"
            );
        }
        // 未知平台名走通用回退，不能回退到 macOS 的虚拟字族。
        assert_eq!(
            resolve_font_family_for_platform(SYSTEM_FONT_ID, "freebsd").as_ref(),
            "Sans"
        );
    }

    #[test]
    fn explicit_font_choices_pass_through_on_every_platform() {
        // 用户显式选的字体不受平台影响（两侧平台都原样透传，不改写也不报错）。
        for os in ["macos", "windows", "linux"] {
            for font in ["Segoe UI", "Microsoft YaHei UI", "PingFang SC", "Menlo"] {
                assert_eq!(resolve_font_family_for_platform(font, os).as_ref(), font);
            }
            // 前后空白会被裁掉：字体名带空格时仍然能命中真实字族。
            assert_eq!(
                resolve_font_family_for_platform("  Segoe UI ", os).as_ref(),
                "Segoe UI"
            );
        }
    }

    #[test]
    fn mono_font_family_follows_each_platform() {
        assert_eq!(
            resolve_mono_font_family_for_platform(SYSTEM_FONT_ID, "macos").as_ref(),
            "Menlo"
        );
        assert_eq!(
            resolve_mono_font_family_for_platform(SYSTEM_FONT_ID, "windows").as_ref(),
            "Consolas"
        );
        assert_eq!(
            resolve_mono_font_family_for_platform(SYSTEM_FONT_ID, "linux").as_ref(),
            "DejaVu Sans Mono"
        );
        for blank in ["", "   ", "\t"] {
            assert_eq!(
                resolve_mono_font_family_for_platform(blank, "windows").as_ref(),
                "Consolas"
            );
        }
        for os in ["macos", "windows", "linux"] {
            for font in ["JetBrains Mono", "Menlo", "Consolas"] {
                assert_eq!(
                    resolve_mono_font_family_for_platform(font, os).as_ref(),
                    font
                );
            }
        }
    }

    #[test]
    fn typography_defaults_resolve_to_system_fonts_and_kettu_tokens() {
        let appearance = AppearanceSettings::default();
        let resolved = typography(&appearance);

        assert_eq!(resolved.ui_font_family, resolve_font_family(SYSTEM_FONT_ID));
        assert_eq!(
            resolved.prose_font_family, resolved.ui_font_family,
            "回复字体为空时继承界面字体"
        );
        assert_eq!(
            resolved.code_font_family,
            resolve_mono_font_family_for_platform(SYSTEM_FONT_ID, std::env::consts::OS),
            "代码字体为空时回退系统等宽字体"
        );
        assert_eq!(
            resolved.terminal_font_family, resolved.code_font_family,
            "终端字体为空时继承代码字体"
        );

        assert!((resolved.ui_size - 13.0).abs() < f32::EPSILON);
        assert!((resolved.prose_size - 15.0).abs() < f32::EPSILON);
        assert!((resolved.thread_prose_size - 14.0).abs() < f32::EPSILON);
        assert!((resolved.code_size - 12.0).abs() < f32::EPSILON);
        assert!((resolved.terminal_size - 12.0).abs() < f32::EPSILON);

        assert!((resolved.ui_line_height - 1.4).abs() < f32::EPSILON);
        assert!((resolved.prose_line_height - 1.65).abs() < f32::EPSILON);
        assert!((resolved.prose_user_line_height - 1.55).abs() < f32::EPSILON);
        assert!((resolved.code_line_height - 1.7).abs() < f32::EPSILON);
        assert!((resolved.small_size - 12.0).abs() < f32::EPSILON);
        assert!((resolved.caption_size - 11.0).abs() < f32::EPSILON);
        assert!((resolved.heading_size - 16.5).abs() < f32::EPSILON);
        assert!((resolved.subheading_size - 15.0).abs() < f32::EPSILON);
        assert!((resolved.title_size - 22.0).abs() < f32::EPSILON);
        assert!((resolved.greeting_size_min - 28.0).abs() < f32::EPSILON);
        assert!((resolved.greeting_size_max - 36.0).abs() < f32::EPSILON);
        assert!((resolved.weight_normal - 400.0).abs() < f32::EPSILON);
        assert!((resolved.weight_medium - 500.0).abs() < f32::EPSILON);
        assert!((resolved.weight_semibold - 600.0).abs() < f32::EPSILON);
        assert!((resolved.weight_bold - 700.0).abs() < f32::EPSILON);
    }

    #[test]
    fn typography_respects_legacy_fallback_and_explicit_overrides() {
        // 旧配置只写 font_family：界面 / 回复跟随它，代码 / 终端仍走系统等宽。
        let legacy = AppearanceSettings {
            font_family: "Menlo".to_string(),
            ..AppearanceSettings::default()
        };
        let resolved = typography(&legacy);
        assert_eq!(resolved.ui_font_family.as_ref(), "Menlo");
        assert_eq!(resolved.prose_font_family.as_ref(), "Menlo");
        assert_eq!(
            resolved.code_font_family,
            resolve_mono_font_family_for_platform(SYSTEM_FONT_ID, std::env::consts::OS)
        );
        assert_eq!(resolved.terminal_font_family, resolved.code_font_family);

        // 新配置逐项覆盖：界面 / 回复 / 代码 / 终端各自生效。
        let explicit = AppearanceSettings {
            typography: TypographySettings {
                ui_font_family: "Inter".to_string(),
                prose_font_family: "SF Pro".to_string(),
                code_font_family: "JetBrains Mono".to_string(),
                terminal_font_family: "Consolas".to_string(),
                ui_size: 14.0,
                prose_size: 18.0,
                code_size: 13.0,
                terminal_size: 15.0,
            },
            ..AppearanceSettings::default()
        };
        let resolved = typography(&explicit);
        assert_eq!(resolved.ui_font_family.as_ref(), "Inter");
        assert_eq!(resolved.prose_font_family.as_ref(), "SF Pro");
        assert_eq!(resolved.code_font_family.as_ref(), "JetBrains Mono");
        assert_eq!(resolved.terminal_font_family.as_ref(), "Consolas");
        assert!((resolved.ui_size - 14.0).abs() < f32::EPSILON);
        assert!((resolved.prose_size - 18.0).abs() < f32::EPSILON);
        assert!((resolved.thread_prose_size - 17.0).abs() < f32::EPSILON);
        assert!((resolved.code_size - 13.0).abs() < f32::EPSILON);
        assert!((resolved.terminal_size - 15.0).abs() < f32::EPSILON);

        // 终端留空时继承代码字体；代码留空时回退系统等宽。
        let inherit = AppearanceSettings {
            typography: TypographySettings {
                code_font_family: "JetBrains Mono".to_string(),
                ..TypographySettings::default()
            },
            ..AppearanceSettings::default()
        };
        let resolved = typography(&inherit);
        assert_eq!(resolved.code_font_family.as_ref(), "JetBrains Mono");
        assert_eq!(resolved.terminal_font_family.as_ref(), "JetBrains Mono");

        // 未 sanitize 的越界字号在解析快照里也会被钳制。
        let dirty = AppearanceSettings {
            typography: TypographySettings {
                ui_size: 99.0,
                prose_size: 1.0,
                code_size: f32::NAN,
                terminal_size: 99.0,
                ..TypographySettings::default()
            },
            ..AppearanceSettings::default()
        };
        let resolved = typography(&dirty);
        assert!((resolved.ui_size - 18.0).abs() < f32::EPSILON);
        assert!((resolved.prose_size - 12.0).abs() < f32::EPSILON);
        assert!((resolved.code_size - 12.0).abs() < f32::EPSILON);
        assert!((resolved.terminal_size - 20.0).abs() < f32::EPSILON);
    }

    #[test]
    fn system_mode_tracks_the_window_and_explicit_modes_ignore_it() {
        for window in ALL_WINDOW_APPEARANCES {
            let window_is_dark = matches!(
                window,
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            );
            assert_eq!(
                component_mode_for(ThemeMode::System, window).is_dark(),
                window_is_dark,
                "跟随系统必须落到窗口外观的明暗：{window:?}"
            );
            assert!(
                !component_mode_for(ThemeMode::Light, window).is_dark(),
                "浅色模式不能被系统外观带跑：{window:?}"
            );
            assert!(
                component_mode_for(ThemeMode::Dark, window).is_dark(),
                "深色模式不能被系统外观带跑：{window:?}"
            );
        }
    }

    #[test]
    fn every_preset_stays_readable_in_every_mode() {
        // 核心回归测试："混血配色" = 背景 / 侧栏 / hover 行各取一套明暗。
        // 这里把「全部预设 × （浅色 / 深色 / 跟随系统）× 毛玻璃开关 ×
        // 侧栏透明度端点」全交叉跑一遍，任何一组出现浅深错搭或对比度不足
        // 都会失败。
        for preset in THEME_PRESETS.iter() {
            for theme_mode in ThemeMode::ALL {
                for window in ALL_WINDOW_APPEARANCES {
                    let dark = component_mode_for(theme_mode, window).is_dark();
                    let Some(expected_background) = parse_hex(preset.palette(dark).background)
                    else {
                        panic!("预设 {} 的背景色必须合法", preset.id);
                    };
                    let Some(expected_foreground) = parse_hex(preset.palette(dark).foreground)
                    else {
                        panic!("预设 {} 的前景色必须合法", preset.id);
                    };

                    for vibrancy in [true, false] {
                        for opacity in [
                            SIDEBAR_OPACITY_MIN,
                            SIDEBAR_OPACITY_DEFAULT,
                            SIDEBAR_OPACITY_MAX,
                        ] {
                            let appearance = AppearanceSettings {
                                mode: theme_mode,
                                preset: preset.id.to_string(),
                                sidebar_vibrancy: vibrancy,
                                sidebar_opacity: opacity,
                                ..AppearanceSettings::default()
                            };
                            let label = format!(
                                "{}/{:?}/window={window:?}/vibrancy={vibrancy}/opacity={opacity}",
                                preset.id, theme_mode
                            );
                            let colors = theme_colors(&appearance, dark);

                            // 未自定义时前后背景必须直接来自当前明暗的色板，
                            // 而不是回退兜底色（否则等于预设没生效）。
                            assert_eq!(
                                colors.background, expected_background,
                                "{label}：背景必须来自当前明暗的预设色板"
                            );
                            assert_eq!(
                                colors.foreground, expected_foreground,
                                "{label}：正文必须来自当前明暗的预设色板"
                            );
                            assert_theme_is_readable(&colors, dark, &label);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn shell_palette_keeps_rail_sidebar_and_card_on_one_layer() {
        // 壳层冒烟测试：主卡片不透明、Rail 与侧栏同层、文字在两侧都可读。
        for preset in THEME_PRESETS.iter() {
            for dark in [false, true] {
                for vibrancy in [true, false] {
                    for opacity in [SIDEBAR_OPACITY_MIN, SIDEBAR_OPACITY_MAX] {
                        let appearance = AppearanceSettings {
                            preset: preset.id.to_string(),
                            sidebar_vibrancy: vibrancy,
                            sidebar_opacity: opacity,
                            ..AppearanceSettings::default()
                        };
                        let palette = ShellPalette::for_appearance(&appearance, dark);
                        let colors = theme_colors(&appearance, dark);
                        let label = format!(
                            "{}/dark={dark}/vibrancy={vibrancy}/opacity={opacity}",
                            preset.id
                        );

                        assert_eq!(
                            palette.card_bg, colors.background,
                            "{label}：主卡片必须用主题背景色"
                        );
                        assert_eq!(palette.card_bg.a, 1.0, "{label}：主卡片必须不透明");
                        assert_eq!(palette.text, colors.foreground, "{label}：正文色必须同源");
                        assert_eq!(palette.surface, colors.muted, "{label}：浮起色必须同源");
                        assert_eq!(
                            palette.rail_border.a, RAIL_HAIRLINE_MIX,
                            "{label}：Rail 分层描边必须是极淡的一条"
                        );
                        // 展开态靠这条描边给 Rail / 侧栏分层；折叠态 Rail
                        // 直接贴着主卡片，描边会与卡片左描边并成一条贯通全
                        // 窗口的竖线，必须退成透明。
                        assert_eq!(
                            palette.rail_divider(false),
                            palette.rail_border,
                            "{label}：展开态必须保留 Rail 分层描边"
                        );
                        assert_eq!(
                            palette.rail_divider(true).a,
                            0.0,
                            "{label}：折叠态 Rail 描边必须透明，不能贴着卡片形成中缝"
                        );

                        // 壳层铬底色只有根容器一层：Rail / 侧栏 / 闲置分割条 /
                        // 折叠态 38px 顶栏 / 主卡片外 6px 留白全部透明地画在
                        // 这一层上，因此左右两侧的合成 alpha 必然一致。
                        assert_eq!(
                            palette.chrome_bg(),
                            palette.sidebar_bg,
                            "{label}：根容器必须用侧栏底色作为唯一一层铬"
                        );
                        assert_eq!(
                            palette.chrome_bg(),
                            colors.sidebar,
                            "{label}：铬底色必须与主题 sidebar Token 同源"
                        );
                        if vibrancy {
                            // 单层蒙层的有效不透明度必须等于用户设定值，
                            // 不能被任何子视图再叠一次（78% → 95%）。
                            assert!(
                                (palette.chrome_bg().a - clamp_sidebar_opacity(opacity)).abs()
                                    < 1e-6,
                                "{label}：单层蒙层 alpha 必须等于侧栏透明度设置"
                            );
                        } else {
                            assert_eq!(
                                palette.chrome_bg().a,
                                1.0,
                                "{label}：关闭毛玻璃后铬底色必须不透明，否则会透黑"
                            );
                        }

                        // Rail 只有在与根底色不同层（浅色 + 关闭毛玻璃，
                        // 此时跟主卡片同色）时才单独覆盖，且覆盖层必须不透明。
                        match palette.rail_overlay_bg() {
                            Some(overlay) => {
                                assert!(
                                    !vibrancy && !dark,
                                    "{label}：Rail 只应在浅色且关闭毛玻璃时自绘底色"
                                );
                                assert_eq!(
                                    overlay, palette.card_bg,
                                    "{label}：Rail 覆盖层必须跟主卡片同色"
                                );
                                assert_eq!(
                                    overlay.a, 1.0,
                                    "{label}：Rail 覆盖层必须不透明，不能与根蒙层叠 alpha"
                                );
                            }
                            None => assert_eq!(
                                palette.rail_bg, palette.sidebar_bg,
                                "{label}：不自绘时 Rail 必须透明共用根底色"
                            ),
                        }

                        // Rail 与侧栏同底色同 alpha（开启毛玻璃 / 深色时不透明底
                        // 也保持同层）；浅色 + 关闭毛玻璃时 Rail 跟主卡片同色，
                        // 这段分支是既有行为，显式钉住避免无意改动。
                        let expected_rail = if vibrancy || dark {
                            palette.sidebar_bg
                        } else {
                            palette.card_bg
                        };
                        assert_eq!(
                            palette.rail_bg, expected_rail,
                            "{label}：Rail 与侧栏必须同层，不能出现竖向割裂带"
                        );
                        if !vibrancy {
                            assert_eq!(
                                palette.sidebar_bg.a, 1.0,
                                "{label}：关闭毛玻璃后侧栏必须不透明，否则会透黑"
                            );
                        }

                        // 文字在主卡片与 Rail/侧栏上都必须可读。
                        let base = mode_base(dark);
                        let card = relative_luminance(palette.card_bg, base);
                        let rail = luminance_in_mode(palette.rail_bg, dark);
                        let text = relative_luminance(palette.text, base);
                        let muted_text = relative_luminance(palette.muted_text, base);
                        for (surface, luma) in [("主卡片", card), ("Rail/侧栏", rail)] {
                            let ratio = contrast_ratio(luma, text);
                            assert!(
                                ratio >= MIN_BODY_CONTRAST,
                                "{label}：{surface}上的正文对比度 {ratio:.2} 不足"
                            );
                        }
                        let ratio = contrast_ratio(card, muted_text);
                        assert!(
                            ratio >= MIN_UI_CONTRAST,
                            "{label}：主卡片上的次级文字对比度 {ratio:.2} 不足"
                        );
                        assert_eq!(palette.text.a, 1.0, "{label}：壳层正文色必须不透明");
                    }
                }
            }
        }
    }

    #[test]
    fn invalid_appearance_settings_still_produce_a_readable_theme() {
        // 冒烟：脏配置（非法预设 / 非法强调色 / 非法自定义色值）经 sanitize
        // 后必须回到默认外观，并且照样通过对比度断言，不能 panic。
        let mut appearance = AppearanceSettings {
            preset: "no-such-preset".to_string(),
            accent_hex: "#GGGGGG".to_string(),
            background_hex: Some("#XXXXXX".to_string()),
            foreground_hex: Some("   ".to_string()),
            ..AppearanceSettings::default()
        };
        appearance.sanitize();
        assert_eq!(appearance, AppearanceSettings::default());

        for dark in [false, true] {
            let colors = theme_colors(&appearance, dark);
            assert_theme_is_readable(&colors, dark, "非法配置回退默认");
        }
    }

    #[test]
    fn legacy_config_with_hardcoded_light_colors_never_mixes_modes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 兼容性回归：旧版把浅色色板写死进 config.json。载入后必须归一成
        // 「跟随预设」，深色模式下绝不能再出现白卡配深色侧栏的混血。
        let dir = tempfile::TempDir::new()?;
        let store = ConfigStore::new(dir.path());

        for preset in THEME_PRESETS.iter() {
            for mode in ["System", "Light", "Dark"] {
                let legacy = format!(
                    r##"{{"version":1,"appearance":{{"mode":"{mode}","preset":"{}","accent_hex":"{}","background_hex":"{}","foreground_hex":"{}","sidebar_vibrancy":true,"sidebar_opacity":0.78}}}}"##,
                    preset.id, preset.accent_hex, preset.light.background, preset.light.foreground
                );
                fs::write(store.config_path(), legacy)?;

                let config = store.read()?;
                let label = format!("旧配置 {}/mode={mode}", preset.id);
                assert_eq!(
                    config.appearance.background_hex, None,
                    "{label}：预设色板的背景色必须归一成「跟随预设」"
                );
                assert_eq!(
                    config.appearance.foreground_hex, None,
                    "{label}：预设色板的正文色必须归一成「跟随预设」"
                );

                let resolved = preset_by_id(&config.appearance.preset);
                for dark in [false, true] {
                    let colors = theme_colors(&config.appearance, dark);
                    let Some(expected) = parse_hex(resolved.palette(dark).background) else {
                        panic!("{label}：预设背景色必须合法");
                    };
                    assert_eq!(
                        colors.background, expected,
                        "{label}：dark={dark} 时必须回到当前明暗的预设背景"
                    );
                    assert_theme_is_readable(&colors, dark, &format!("{label}/dark={dark}"));
                }
            }
        }
        Ok(())
    }

    #[test]
    fn legacy_default_config_in_dark_mode_uses_the_dark_palette(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 需求里点名的具体形态：旧版默认配置里写死 #FFFFFF / #1A1C1F。
        let dir = tempfile::TempDir::new()?;
        let store = ConfigStore::new(dir.path());
        fs::write(
            store.config_path(),
            br##"{"version":1,"appearance":{"mode":"System","preset":"default","accent_hex":"#2563EB","background_hex":"#FFFFFF","foreground_hex":"#1A1C1F","sidebar_vibrancy":true,"sidebar_opacity":0.78}}"##,
        )?;

        let config = store.read()?;
        let preset = default_preset();
        assert_eq!(config.appearance.background_hex, None);
        assert_eq!(config.appearance.foreground_hex, None);
        assert_eq!(config.appearance, AppearanceSettings::default());

        let dark = theme_colors(&config.appearance, true);
        let Some(expected_background) = parse_hex(preset.dark.background) else {
            panic!("预设深色背景色必须合法");
        };
        let Some(expected_foreground) = parse_hex(preset.dark.foreground) else {
            panic!("预设深色正文色必须合法");
        };
        assert_eq!(
            dark.background, expected_background,
            "深色下主卡片必须是深色色板"
        );
        assert_eq!(
            dark.foreground, expected_foreground,
            "深色下正文必须是深色色板"
        );
        assert_ne!(
            color_to_hex(dark.background),
            "#FFFFFF",
            "深色下绝不能沿用旧配置里的白色主卡片"
        );
        assert_ne!(
            color_to_hex(dark.foreground),
            "#1A1C1F",
            "深色下绝不能沿用旧配置里的近黑正文"
        );
        assert_theme_is_readable(&dark, true, "旧默认配置/深色");
        Ok(())
    }

    #[test]
    fn elevated_and_raised_surfaces_adapt_across_all_presets_and_modes() {
        for preset in THEME_PRESETS.iter() {
            for dark in [false, true] {
                let appearance = AppearanceSettings {
                    preset: preset.id.to_string(),
                    ..AppearanceSettings::default()
                };
                let mut theme = ComponentTheme::default();
                theme.mode = if dark {
                    ComponentThemeMode::Dark
                } else {
                    ComponentThemeMode::Light
                };
                theme_colors(&appearance, dark).apply_to(&mut theme);

                let elevated = surface_elevated(&theme);
                let raised = surface_raised(&theme);
                let label = format!("{}/dark={dark}", preset.id);

                assert_eq!(elevated.a, 1.0, "{label}：surface_elevated 必须不透明");
                assert_eq!(raised.a, 1.0, "{label}：surface_raised 必须不透明");

                if dark {
                    let bg_luma = luminance_in_mode(theme.background, true);
                    let elevated_luma = luminance_in_mode(elevated, true);
                    let raised_luma = luminance_in_mode(raised, true);
                    let fg_luma = luminance_in_mode(theme.foreground, true);
                    let muted_fg_luma = luminance_in_mode(theme.muted_foreground, true);

                    assert_ne!(
                        elevated, theme.background,
                        "{label}：深色下 surface_elevated 必须与背景区分"
                    );
                    assert!(
                        elevated_luma > bg_luma,
                        "{label}：深色下 surface_elevated 必须比背景更亮"
                    );
                    assert!(
                        raised_luma > elevated_luma,
                        "{label}：深色下 surface_raised 必须比 surface_elevated 更亮"
                    );

                    // 非默认预设不能退化成硬编码冷灰。
                    if preset.id != "default" {
                        assert_ne!(color_to_hex(elevated), "#1C1C1F", "{label}：禁止写死冷灰");
                        assert_ne!(color_to_hex(raised), "#27272A", "{label}：禁止写死冷灰");
                    }

                    assert!(
                        contrast_ratio(elevated_luma, fg_luma) >= MIN_BODY_CONTRAST,
                        "{label}：surface_elevated 上正文对比度不足"
                    );
                    assert!(
                        contrast_ratio(raised_luma, fg_luma) >= MIN_BODY_CONTRAST,
                        "{label}：surface_raised 上正文对比度不足"
                    );
                    assert!(
                        contrast_ratio(elevated_luma, muted_fg_luma) >= MIN_UI_CONTRAST,
                        "{label}：surface_elevated 上次级文字对比度不足"
                    );
                } else {
                    assert_eq!(
                        elevated, theme.background,
                        "{label}：浅色下 surface_elevated 必须等于背景"
                    );
                    assert_eq!(
                        raised, theme.background,
                        "{label}：浅色下 surface_raised 必须等于背景"
                    );
                }
            }
        }
    }

    #[test]
    fn semantic_palette_fields_are_valid_and_aligned() {
        for preset in THEME_PRESETS.iter() {
            for dark in [false, true] {
                let appearance = AppearanceSettings {
                    preset: preset.id.to_string(),
                    ..AppearanceSettings::default()
                };
                let mut theme = ComponentTheme::default();
                theme.mode = if dark {
                    ComponentThemeMode::Dark
                } else {
                    ComponentThemeMode::Light
                };
                theme_colors(&appearance, dark).apply_to(&mut theme);

                let palette = semantic_palette(&theme);
                let label = format!("{}/dark={dark}", preset.id);
                let bg_luma = luminance_in_mode(theme.background, dark);

                for (name, fg, bg) in [
                    ("info", palette.info, palette.info_bg),
                    ("success", palette.success, palette.success_bg),
                    ("warning", palette.warning, palette.warning_bg),
                    ("danger", palette.danger, palette.danger_bg),
                    ("purple", palette.purple, palette.purple_bg),
                    ("pink", palette.pink, palette.pink_bg),
                    ("cyan", palette.cyan, palette.cyan_bg),
                ] {
                    assert_eq!(fg.a, 1.0, "{label}：{name} 前景色必须不透明");
                    assert!(
                        bg.a > 0.0 && bg.a < 0.5,
                        "{label}：{name}_bg 必须为柔和半透明底色，实际 a={}",
                        bg.a
                    );
                    let fg_luma = luminance_in_mode(fg, dark);
                    let ratio = contrast_ratio(bg_luma, fg_luma);
                    assert!(
                        ratio >= 3.0,
                        "{label}：{name} 在背景上的对比度 {ratio:.2} 过低"
                    );
                }

                assert_eq!(palette.neutral, theme.muted_foreground);
                assert_eq!(palette.neutral_bg, theme.muted);
                assert_eq!(
                    palette.member_colors,
                    [
                        palette.info,
                        palette.purple,
                        palette.success,
                        palette.cyan,
                        palette.pink,
                    ],
                    "{label}：member_colors 必须按 Blue, Purple, Green, Cyan, Pink 排列"
                );
            }
        }
    }
}

/// 对比度工具的独立单测模块：避免与上面测试模块里的同名局部辅助函数冲突。
#[cfg(test)]
mod contrast_tests {
    use super::{color_to_hex, contrast_ratio, flatten};
    use gpui_kit::{hsla, Hsla};

    const BLACK: Hsla = Hsla {
        h: 0.,
        s: 0.,
        l: 0.,
        a: 1.,
    };
    const WHITE: Hsla = Hsla {
        h: 0.,
        s: 0.,
        l: 1.,
        a: 1.,
    };

    #[test]
    fn contrast_matches_the_wcag_endpoints() {
        assert!((contrast_ratio(BLACK, WHITE) - 21.0).abs() < 0.01);
        assert!(
            (contrast_ratio(WHITE, BLACK) - 21.0).abs() < 0.01,
            "对比度与参数顺序无关"
        );
        assert!((contrast_ratio(WHITE, WHITE) - 1.0).abs() < 0.001);
    }

    #[test]
    fn flatten_composites_alpha_onto_the_base_and_becomes_opaque() {
        let half_black = hsla(0., 0., 0., 0.5);
        let flattened = flatten(half_black, WHITE);
        assert_eq!(flattened.a, 1.0, "合成结果必须不透明");
        assert!(
            flattened.l > 0.3 && flattened.l < 0.7,
            "50% 黑叠在白色上应得到中灰，实际 l={}",
            flattened.l
        );
        assert_eq!(color_to_hex(flattened), "#808080");

        // 半透明侧栏叠到底板上后与完全不透明一致。
        let opaque = hsla(0., 0., 0.5, 1.);
        assert_eq!(flatten(opaque, WHITE), opaque);
    }
}
