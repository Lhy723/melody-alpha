//! 外观设置：颜色模式、主题预设、强调色与左侧半透明毛玻璃参数。
//!
//! 本模块只描述数据与约束，不接触 GPUI；`melody-app::theme_bridge` 负责把
//! 这里的设置翻译成 `gpui_component::Theme`。
//!
//! 所有预设色板都以 `#RRGGBB` 字符串集中定义在这里，视图层一律通过
//! `cx.theme()` 读取语义 Token，禁止散落硬编码色值。

use serde::{Deserialize, Serialize};

/// 侧边栏毛玻璃不透明度的默认值。
pub const SIDEBAR_OPACITY_DEFAULT: f32 = 0.78;
/// 侧边栏毛玻璃不透明度的下限（再低会看不清文字）。
pub const SIDEBAR_OPACITY_MIN: f32 = 0.55;
/// 侧边栏毛玻璃不透明度的上限（再高就失去透底效果）。
pub const SIDEBAR_OPACITY_MAX: f32 = 0.95;

/// 默认主题预设标识。
pub const DEFAULT_PRESET_ID: &str = "default";
/// 「系统默认字体」的稳定标识。
pub const SYSTEM_FONT_ID: &str = "system";
/// 字体名最大长度（与 Kettu 的 `MAX_FONT_FAMILY_CHARS` 一致）。
pub const FONT_FAMILY_MAX_CHARS: usize = 100;

/// 界面字号默认值。
pub const UI_SIZE_DEFAULT: f32 = 13.0;
/// 界面字号下限。
pub const UI_SIZE_MIN: f32 = 11.0;
/// 界面字号上限。
pub const UI_SIZE_MAX: f32 = 18.0;
/// 回复正文字号默认值。
pub const PROSE_SIZE_DEFAULT: f32 = 15.0;
/// 回复正文字号下限。
pub const PROSE_SIZE_MIN: f32 = 12.0;
/// 回复正文字号上限。
pub const PROSE_SIZE_MAX: f32 = 22.0;
/// 代码字号默认值。
pub const CODE_SIZE_DEFAULT: f32 = 12.0;
/// 代码字号下限。
pub const CODE_SIZE_MIN: f32 = 10.0;
/// 代码字号上限。
pub const CODE_SIZE_MAX: f32 = 18.0;
/// 终端字号默认值。
pub const TERMINAL_SIZE_DEFAULT: f32 = 12.0;
/// 终端字号下限。
pub const TERMINAL_SIZE_MIN: f32 = 10.0;
/// 终端字号上限。
pub const TERMINAL_SIZE_MAX: f32 = 20.0;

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

impl ThemeMode {
    /// 全部模式，供设置页自检与测试使用。
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    /// 中文标题。
    pub fn title(self) -> &'static str {
        match self {
            Self::System => "跟随系统",
            Self::Light => "浅色",
            Self::Dark => "深色",
        }
    }

    /// 稳定 id 片段。
    pub fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

/// 主题预设中的一套（浅色或深色）基础色板。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresetPalette {
    /// 主卡片背景色（应用时会强制为不透明）。
    pub background: &'static str,
    /// 主文字颜色。
    pub foreground: &'static str,
    /// 左侧半透明侧栏底色（应用时再叠加透明度）。
    pub sidebar: &'static str,
    /// 分割线 / 描边颜色。
    pub border: &'static str,
    /// 次级浮起背景色（hover 行、分组底色等）。
    pub muted: &'static str,
    /// 次级文字颜色。
    pub muted_foreground: &'static str,
}

/// 内置主题预设。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemePreset {
    /// 稳定标识，写进 `AppearanceSettings::preset`。
    pub id: &'static str,
    /// 中文名称。
    pub title: &'static str,
    /// 一句话说明。
    pub summary: &'static str,
    /// 该预设默认的强调色。
    pub accent_hex: &'static str,
    /// 浅色色板。
    pub light: PresetPalette,
    /// 深色色板。
    pub dark: PresetPalette,
}

impl ThemePreset {
    /// 按目标模式取色板；`dark` 为 `true` 时返回深色色板。
    pub fn palette(&self, dark: bool) -> &PresetPalette {
        if dark {
            &self.dark
        } else {
            &self.light
        }
    }
}

/// 内置主题预设（默认简约 / 深海蓝 / 暖纸米白）。
pub const THEME_PRESETS: [ThemePreset; 3] = [
    ThemePreset {
        id: DEFAULT_PRESET_ID,
        title: "默认简约",
        summary: "中性灰白，强调留白与层次",
        accent_hex: "#2563EB",
        light: PresetPalette {
            background: "#FFFFFF",
            foreground: "#1A1C1F",
            sidebar: "#F5F6F8",
            border: "#E4E6EB",
            muted: "#F1F3F5",
            muted_foreground: "#6B7280",
        },
        dark: PresetPalette {
            background: "#1C1C1F",
            foreground: "#F2F3F5",
            sidebar: "#232327",
            border: "#33343A",
            muted: "#2A2B31",
            muted_foreground: "#9AA0A6",
        },
    },
    ThemePreset {
        id: "ocean",
        title: "深海蓝",
        summary: "冷调海面蓝，适合长时间阅读",
        accent_hex: "#0EA5E9",
        light: PresetPalette {
            background: "#F7FAFC",
            foreground: "#0F2540",
            sidebar: "#E6F0F8",
            border: "#CFE0EE",
            muted: "#EDF4FA",
            muted_foreground: "#4A6685",
        },
        dark: PresetPalette {
            background: "#0B1B2B",
            foreground: "#E6F1FA",
            sidebar: "#112A3F",
            border: "#1E3E58",
            muted: "#14314A",
            muted_foreground: "#8FB0CC",
        },
    },
    ThemePreset {
        id: "warm-paper",
        title: "暖纸米白",
        summary: "低饱和暖白，像纸页一样柔和",
        accent_hex: "#A16207",
        light: PresetPalette {
            background: "#FBF7F0",
            foreground: "#2A2320",
            sidebar: "#F3EADB",
            border: "#E4D6C1",
            muted: "#F5EDE1",
            muted_foreground: "#7A6A58",
        },
        dark: PresetPalette {
            background: "#211C18",
            foreground: "#F3E9DC",
            sidebar: "#2B241E",
            border: "#3D332A",
            muted: "#2F2822",
            muted_foreground: "#B3A08B",
        },
    },
];

/// 按 id 取预设；未知 id 回退到默认预设（不 panic）。
pub fn preset_by_id(id: &str) -> &'static ThemePreset {
    THEME_PRESETS
        .iter()
        .find(|preset| preset.id == id)
        .unwrap_or(&THEME_PRESETS[0])
}

/// 默认预设。
pub fn default_preset() -> &'static ThemePreset {
    &THEME_PRESETS[0]
}

/// 内置强调色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccentPreset {
    /// `#RRGGBB` 色值。
    pub hex: &'static str,
    /// 中文名称。
    pub name: &'static str,
}

/// 强调色胶囊下拉的内置选项。
pub const ACCENT_PRESETS: [AccentPreset; 5] = [
    AccentPreset {
        hex: "#2563EB",
        name: "默认蓝",
    },
    AccentPreset {
        hex: "#10B981",
        name: "翡翠绿",
    },
    AccentPreset {
        hex: "#F97316",
        name: "珊瑚橙",
    },
    AccentPreset {
        hex: "#8B5CF6",
        name: "紫罗兰",
    },
    AccentPreset {
        hex: "#4B5563",
        name: "石墨灰",
    },
];

/// 取强调色的中文名称；不在内置列表中的色值返回 `None`。
pub fn accent_name(hex: &str) -> Option<&'static str> {
    let normalized = normalize_hex(hex)?;
    ACCENT_PRESETS
        .iter()
        .find(|preset| normalize_hex(preset.hex).as_deref() == Some(normalized.as_str()))
        .map(|preset| preset.name)
}

/// 字体选项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontChoice {
    /// 写入 `AppearanceSettings::font_family` 的标识。
    pub id: &'static str,
    /// 下拉里显示的名称。
    pub label: &'static str,
}

/// 字体下拉的内置选项。
///
/// 前 5 项是 macOS 上最常见的选择（顺序与 id 保持不变，旧配置回照能命中）；
/// 后四项补齐 Windows 的系统字体与 Kettu 字族：`Microsoft YaHei UI` 就是
/// Windows 下「系统默认」所映射的字族，`Segoe UI` / `Inter` / `Consolas`
/// 分别覆盖 Windows 界面字体、Kettu 界面默认字族与 Windows 等宽字体；
/// `JetBrains Mono` 保留在前 5 项中作为 Kettu 代码默认字族。
pub const FONT_CHOICES: [FontChoice; 9] = [
    FontChoice {
        id: SYSTEM_FONT_ID,
        label: "系统默认",
    },
    FontChoice {
        id: "PingFang SC",
        label: "PingFang SC",
    },
    FontChoice {
        id: "SF Pro",
        label: "SF Pro",
    },
    FontChoice {
        id: "JetBrains Mono",
        label: "JetBrains Mono",
    },
    FontChoice {
        id: "Menlo",
        label: "Menlo",
    },
    FontChoice {
        id: "Microsoft YaHei UI",
        label: "Microsoft YaHei UI",
    },
    FontChoice {
        id: "Segoe UI",
        label: "Segoe UI",
    },
    FontChoice {
        id: "Inter",
        label: "Inter",
    },
    FontChoice {
        id: "Consolas",
        label: "Consolas",
    },
];

/// 取字体的显示名称；未知字体名回退为 `None`，由调用方展示原始字符串。
pub fn font_label(id: &str) -> Option<&'static str> {
    FONT_CHOICES
        .iter()
        .find(|choice| choice.id == id)
        .map(|choice| choice.label)
}

/// 全局排版设置：界面 / 回复 / 代码 / 终端四套字体与字号。
///
/// 字体族留空表示继承：界面继承旧版 [`AppearanceSettings::font_family`]，
/// 回复继承界面，代码继承系统等宽字体，终端继承代码字体。这样旧配置只写
/// `font_family` 时行为完全不变，新配置可以逐项覆盖。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TypographySettings {
    /// 界面字体；空串表示继承 `font_family`。
    pub ui_font_family: String,
    /// 回复正文字体；空串表示继承界面字体。
    pub prose_font_family: String,
    /// 代码字体；空串表示继承系统等宽字体。
    pub code_font_family: String,
    /// 终端字体；空串表示继承代码字体。
    pub terminal_font_family: String,
    /// 界面字号，范围 [`UI_SIZE_MIN`]..=[`UI_SIZE_MAX`]。
    pub ui_size: f32,
    /// 回复正文字号，范围 [`PROSE_SIZE_MIN`]..=[`PROSE_SIZE_MAX`]。
    pub prose_size: f32,
    /// 代码字号，范围 [`CODE_SIZE_MIN`]..=[`CODE_SIZE_MAX`]。
    pub code_size: f32,
    /// 终端字号，范围 [`TERMINAL_SIZE_MIN`]..=[`TERMINAL_SIZE_MAX`]。
    pub terminal_size: f32,
}

impl Default for TypographySettings {
    fn default() -> Self {
        Self {
            ui_font_family: String::new(),
            prose_font_family: String::new(),
            code_font_family: String::new(),
            terminal_font_family: String::new(),
            ui_size: UI_SIZE_DEFAULT,
            prose_size: PROSE_SIZE_DEFAULT,
            code_size: CODE_SIZE_DEFAULT,
            terminal_size: TERMINAL_SIZE_DEFAULT,
        }
    }
}

impl TypographySettings {
    /// 修正越界或非法的字段：字体名去空白 / 截断 / 丢弃非法字符，字号钳制到合法区间。
    pub fn sanitize(&mut self) {
        self.ui_font_family = sanitize_font_family(&self.ui_font_family);
        self.prose_font_family = sanitize_font_family(&self.prose_font_family);
        self.code_font_family = sanitize_font_family(&self.code_font_family);
        self.terminal_font_family = sanitize_font_family(&self.terminal_font_family);
        self.ui_size = clamp_font_size(self.ui_size, UI_SIZE_MIN, UI_SIZE_MAX, UI_SIZE_DEFAULT);
        self.prose_size = clamp_font_size(
            self.prose_size,
            PROSE_SIZE_MIN,
            PROSE_SIZE_MAX,
            PROSE_SIZE_DEFAULT,
        );
        self.code_size = clamp_font_size(
            self.code_size,
            CODE_SIZE_MIN,
            CODE_SIZE_MAX,
            CODE_SIZE_DEFAULT,
        );
        self.terminal_size = clamp_font_size(
            self.terminal_size,
            TERMINAL_SIZE_MIN,
            TERMINAL_SIZE_MAX,
            TERMINAL_SIZE_DEFAULT,
        );
    }

    /// 返回修正后的副本，供解析阶段不修改原始设置时使用。
    pub fn sanitized(&self) -> Self {
        let mut next = self.clone();
        next.sanitize();
        next
    }
}

/// 清理单个字体名：去首尾空白、丢弃控制字符与 CSS 分隔符、截断到
/// [`FONT_FAMILY_MAX_CHARS`]；空串表示「继承」。
pub fn sanitize_font_family(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.chars().any(|ch| {
        ch.is_control()
            || matches!(
                ch,
                '"' | '\'' | '`' | '\\' | ';' | ',' | '{' | '}' | '(' | ')' | '<' | '>'
            )
    }) {
        return String::new();
    }
    trimmed.chars().take(FONT_FAMILY_MAX_CHARS).collect()
}

/// 把字号限制在合法区间内；非有限值回退默认值。
pub fn clamp_font_size(size: f32, min: f32, max: f32, default: f32) -> f32 {
    if size.is_finite() {
        size.clamp(min, max)
    } else {
        default
    }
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
    /// 主卡片背景色的**自定义覆盖**，`#RRGGBB`。
    ///
    /// `None` 表示跟随 `preset` 在当前明暗下的色板（默认状态）；只有用户主动
    /// 覆盖时才写入具体色值。旧配置里写死的 `#RRGGBB` 字符串仍然能反序列化，
    /// 由 [`Self::sanitize`] 归一化：与预设色板相同的色值会被视为「跟随预设」。
    pub background_hex: Option<String>,
    /// 主文字颜色的**自定义覆盖**，`#RRGGBB`；语义同 [`Self::background_hex`]。
    pub foreground_hex: Option<String>,
    /// `system` 或具体字体名（旧版单字体字段，继续作为界面字体回退）。
    pub font_family: String,
    /// 全局排版设置（界面 / 回复 / 代码 / 终端的字体与字号）。
    pub typography: TypographySettings,
    /// 是否开启左侧半透明毛玻璃（关闭后窗口退回不透明材质）。
    pub sidebar_vibrancy: bool,
    /// 毛玻璃透底程度，范围 [`SIDEBAR_OPACITY_MIN`]..=[`SIDEBAR_OPACITY_MAX`]。
    pub sidebar_opacity: f32,
    /// 是否减弱界面动态效果（关闭过渡动画，改为即时切换）。
    ///
    /// 默认 `false`。旧版 `config.json` 没有这个字段时由 `#[serde(default)]`
    /// 补成 `false`，完全向后兼容；开启后侧边栏伸缩、页面切换等过渡全部
    /// 退化为 0ms 即时切换（无障碍 / 低功耗场景）。
    pub reduce_motion: bool,
    /// 主窗口是否置顶（对齐 Kettu `appearance.alwaysOnTop`）。
    ///
    /// 默认 `false`。注意当前 `gpui-pre-0.3.14` 尚未提供运行时 `set_window_level`
    /// 安全 API，且工作区禁止 `unsafe_code`，因此目前先完成配置与顶栏状态对齐。
    pub always_on_top: bool,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        let preset = default_preset();
        Self {
            mode: ThemeMode::System,
            preset: preset.id.to_string(),
            accent_hex: preset.accent_hex.to_string(),
            // 默认不写死色值：跟随系统外观时由预设色板按明暗实时解析。
            background_hex: None,
            foreground_hex: None,
            font_family: SYSTEM_FONT_ID.to_string(),
            typography: TypographySettings::default(),
            sidebar_vibrancy: true,
            sidebar_opacity: SIDEBAR_OPACITY_DEFAULT,
            reduce_motion: false,
            always_on_top: false,
        }
    }
}

impl AppearanceSettings {
    /// 修正越界或非法的字段，保证 UI 拿到的设置一定可用。
    pub fn sanitize(&mut self) {
        self.sidebar_opacity = clamp_sidebar_opacity(self.sidebar_opacity);

        if preset_by_id(&self.preset).id != self.preset {
            self.preset = DEFAULT_PRESET_ID.to_string();
        }
        self.font_family = sanitize_font_family(&self.font_family);
        if self.font_family.is_empty() {
            self.font_family = SYSTEM_FONT_ID.to_string();
        }
        self.typography.sanitize();
        let preset = self.resolved_preset();
        self.accent_hex =
            normalize_hex(&self.accent_hex).unwrap_or_else(|| preset.accent_hex.to_string());

        // 只有既不是非法值、也不等于预设色板的色值才算「用户自定义覆盖」。
        // 旧配置会把预设色写死成普通字符串（浅色 / 深色都可能），这里对两套
        // 色板统一按「跟随预设」处理，否则切到深色 / 跟随深色系统时会出现
        // 浅色主卡片配深色 muted 的混血。
        self.background_hex =
            normalize_override(self.background_hex.take(), preset, |p| p.background);
        self.foreground_hex =
            normalize_override(self.foreground_hex.take(), preset, |p| p.foreground);
    }

    /// 当前生效的主题预设。
    pub fn resolved_preset(&self) -> &'static ThemePreset {
        preset_by_id(&self.preset)
    }

    /// 实际生效的主卡片背景色。
    ///
    /// 用户自定义优先；未自定义时从预设色板按 `dark` 动态解析，保证浅色下
    /// 全套浅色、深色下全套深色。
    pub fn background(&self, dark: bool) -> &str {
        self.background_hex
            .as_deref()
            .unwrap_or_else(|| self.resolved_preset().palette(dark).background)
    }

    /// 实际生效的主文字颜色；语义同 [`Self::background`]。
    pub fn foreground(&self, dark: bool) -> &str {
        self.foreground_hex
            .as_deref()
            .unwrap_or_else(|| self.resolved_preset().palette(dark).foreground)
    }

    /// 是否与默认外观完全一致（用于「重置为默认设置」按钮的可用状态）。
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// 恢复为默认外观。
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// 切换主题预设，并把强调色写回当前预设。
    ///
    /// 前/背景色的自定义覆盖会被清空：换预设意味着「重新跟随预设色板」，
    /// 未自定义时由 [`Self::background`] / [`Self::foreground`] 按明暗解析。
    ///
    /// 返回是否发生了实际变化。
    pub fn apply_preset(&mut self, preset_id: &str) -> bool {
        let preset = preset_by_id(preset_id);
        let next = Self {
            preset: preset.id.to_string(),
            accent_hex: preset.accent_hex.to_string(),
            background_hex: None,
            foreground_hex: None,
            ..self.clone()
        };
        let changed = next != *self;
        *self = next;
        changed
    }

    /// 切换颜色模式。
    ///
    /// 未自定义的前/背景色由 [`Self::background`] / [`Self::foreground`] 在每次
    /// 应用主题时按目标明暗实时解析，所以这里只需要记录模式；用户手工改过的
    /// 色值继续保留，不会因为切一次模式就丢掉自定义配色。
    pub fn apply_theme_mode(&mut self, mode: ThemeMode) -> bool {
        if self.mode == mode {
            return false;
        }
        self.mode = mode;
        true
    }
}

/// 外观导出的主题 JSON 文档。
///
/// 「复制当前主题 JSON」与「导入主题 JSON」共用这一份结构：字段是语义化
/// 的少数几个颜色，导入时逐个校验，任何非法色值都不会写进配置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThemeDocument {
    /// 主题名称（展示用）。
    #[serde(default)]
    pub name: String,
    /// 颜色模式：`light` / `dark`；缺省表示不改。
    #[serde(default)]
    pub mode: Option<String>,
    /// 语义颜色。
    pub colors: ThemeDocumentColors,
}

/// [`ThemeDocument`] 里的语义颜色。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThemeDocumentColors {
    /// 主卡片背景色。
    pub background: String,
    /// 主文字前景色。
    pub foreground: String,
    /// 强调色。
    pub primary: String,
    /// 侧栏底色（可选，仅用于展示）。
    #[serde(default)]
    pub sidebar: Option<String>,
}

/// 主题 JSON 的解析 / 应用错误。
#[derive(Debug, thiserror::Error)]
pub enum ThemeDocumentError {
    /// JSON 语法或结构不合法。
    #[error("主题 JSON 无法解析：{0}")]
    Json(#[from] serde_json::Error),
    /// 颜色字段不是合法的 `#RRGGBB`。
    #[error("字段 {field} 不是合法的 6 位 Hex 色值：{value}")]
    InvalidColor {
        /// 出错的字段名。
        field: &'static str,
        /// 用户输入的原始值。
        value: String,
    },
}

impl ThemeDocument {
    /// 从当前外观生成可导出的主题文档。
    pub fn from_appearance(appearance: &AppearanceSettings) -> Self {
        let preset = appearance.resolved_preset();
        // 深色模式导出深色色板，否则「复制当前主题 JSON」会给出与界面不符的侧栏色。
        let dark = matches!(appearance.mode, ThemeMode::Dark);
        let palette = preset.palette(dark);
        Self {
            name: format!("Melody Alpha · {}", preset.title),
            mode: Some(
                match appearance.mode {
                    ThemeMode::System => "system",
                    ThemeMode::Light => "light",
                    ThemeMode::Dark => "dark",
                }
                .to_string(),
            ),
            colors: ThemeDocumentColors {
                background: appearance.background(dark).to_string(),
                foreground: appearance.foreground(dark).to_string(),
                primary: appearance.accent_hex.clone(),
                sidebar: Some(palette.sidebar.to_string()),
            },
        }
    }

    /// 序列化成便于阅读的 JSON。
    pub fn to_json(appearance: &AppearanceSettings) -> Result<String, ThemeDocumentError> {
        let document = Self::from_appearance(appearance);
        Ok(serde_json::to_string_pretty(&document)?)
    }

    /// 解析 JSON 文本。
    pub fn parse(json: &str) -> Result<Self, ThemeDocumentError> {
        Ok(serde_json::from_str(json)?)
    }

    /// 把文档写回外观设置；全部字段校验通过后才整体生效。
    pub fn apply_to(&self, appearance: &mut AppearanceSettings) -> Result<(), ThemeDocumentError> {
        let background = self.validated("colors.background", &self.colors.background)?;
        let foreground = self.validated("colors.foreground", &self.colors.foreground)?;
        let accent = self.validated("colors.primary", &self.colors.primary)?;

        appearance.background_hex = Some(background);
        appearance.foreground_hex = Some(foreground);
        appearance.accent_hex = accent;
        if let Some(mode) = self.mode.as_deref() {
            appearance.mode = match mode {
                "light" => ThemeMode::Light,
                "dark" => ThemeMode::Dark,
                _ => ThemeMode::System,
            };
        }
        appearance.sanitize();
        Ok(())
    }

    fn validated(&self, field: &'static str, value: &str) -> Result<String, ThemeDocumentError> {
        normalize_hex(value).ok_or_else(|| ThemeDocumentError::InvalidColor {
            field,
            value: value.to_string(),
        })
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

/// 一个 `#RRGGBB` 颜色拆出来的通道值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb {
    /// 红色通道。
    pub r: u8,
    /// 绿色通道。
    pub g: u8,
    /// 蓝色通道。
    pub b: u8,
}

/// 解析十六进制色值。
///
/// 接受 `#RGB` / `RGB` / `#RRGGBB` / `RRGGBB`（大小写不敏感），也接受带
/// alpha 的 `#RRGGBBAA`（忽略 alpha 通道）。任何非法输入都返回 `None`，
/// 由调用方保留上一个合法色值并提示错误，绝不 panic。
pub fn parse_hex(value: &str) -> Option<Rgb> {
    let trimmed = value.trim();
    let digits = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if !digits.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }

    match digits.len() {
        3 => {
            let mut channels = [0u8; 3];
            for (index, ch) in digits.chars().enumerate() {
                let value = ch.to_digit(16)? as u8;
                channels[index] = value * 16 + value;
            }
            Some(Rgb {
                r: channels[0],
                g: channels[1],
                b: channels[2],
            })
        }
        6 | 8 => {
            let r = u8::from_str_radix(&digits[0..2], 16).ok()?;
            let g = u8::from_str_radix(&digits[2..4], 16).ok()?;
            let b = u8::from_str_radix(&digits[4..6], 16).ok()?;
            Some(Rgb { r, g, b })
        }
        _ => None,
    }
}

/// 把任意合法十六进制色值规范化为 `#RRGGBB`（大写）。
pub fn normalize_hex(value: &str) -> Option<String> {
    let rgb = parse_hex(value)?;
    Some(format!("#{:02X}{:02X}{:02X}", rgb.r, rgb.g, rgb.b))
}

/// 是否是合法的十六进制色值。
pub fn is_hex_color(value: &str) -> bool {
    normalize_hex(value).is_some()
}

/// 归一化「自定义色值覆盖」字段。
///
/// 非法值直接丢弃（回到跟随预设）；与预设色板相同的色值同样视为未自定义。
/// 两套色板（浅色 / 深色）**都**要比对，与当前模式无关：旧配置可能把浅色色板
/// 写死在 `mode: "Dark"` 里（旧版默认值就是 `#FFFFFF` / `#1A1C1F`），只比当前
/// 模式那套会把它当成「自定义覆盖」保留下来，深色下又变成白卡配深色 muted。
fn normalize_override(
    value: Option<String>,
    preset: &ThemePreset,
    field: fn(&PresetPalette) -> &'static str,
) -> Option<String> {
    let normalized = normalize_hex(value?.as_str())?;
    if same_hex(&normalized, field(&preset.light)) || same_hex(&normalized, field(&preset.dark)) {
        None
    } else {
        Some(normalized)
    }
}

/// 比较两个色值是否表示同一种颜色（忽略大小写与 `#`）。
fn same_hex(a: &str, b: &str) -> bool {
    match (normalize_hex(a), normalize_hex(b)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG 相对亮度（0 = 黑，1 = 白）。
    fn relative_luminance(hex: &str) -> f32 {
        let Some(rgb) = parse_hex(hex) else {
            panic!("测试色值必须合法：{hex}");
        };
        let channel = |value: u8| {
            let value = value as f32 / 255.;
            if value <= 0.039_28 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(rgb.r) + 0.7152 * channel(rgb.g) + 0.0722 * channel(rgb.b)
    }

    /// WCAG 对比度（1 = 完全一样，21 = 黑白）。
    fn contrast_ratio(a: f32, b: f32) -> f32 {
        let (light, dark) = if a >= b { (a, b) } else { (b, a) };
        (light + 0.05) / (dark + 0.05)
    }

    #[test]
    fn defaults_match_design_spec() {
        let settings = AppearanceSettings::default();
        let preset = default_preset();
        assert_eq!(settings.mode, ThemeMode::System);
        assert_eq!(settings.preset, "default");
        assert_eq!(settings.accent_hex, "#2563EB");
        assert_eq!(settings.background_hex, None, "默认不能写死自定义背景色");
        assert_eq!(settings.foreground_hex, None, "默认不能写死自定义前景色");
        assert_eq!(settings.background(false), preset.light.background);
        assert_eq!(settings.foreground(false), preset.light.foreground);
        assert_eq!(settings.background(true), preset.dark.background);
        assert_eq!(settings.foreground(true), preset.dark.foreground);
        assert_eq!(settings.font_family, SYSTEM_FONT_ID);
        assert!(settings.sidebar_vibrancy);
        assert!((settings.sidebar_opacity - SIDEBAR_OPACITY_DEFAULT).abs() < f32::EPSILON);
        assert!(!settings.reduce_motion, "默认不能减弱动态效果");
        assert!(settings.is_default());
    }

    #[test]
    fn reduce_motion_defaults_to_false_and_survives_legacy_config() {
        assert!(!AppearanceSettings::default().reduce_motion);

        // 旧版配置文件没有 `reduce_motion` 字段，必须补成 `false` 而不是报错。
        let legacy = r##"{"mode":"Dark","preset":"ocean","accent_hex":"#0EA5E9"}"##;
        let Ok(settings) = serde_json::from_str::<AppearanceSettings>(legacy) else {
            panic!("缺少 reduce_motion 的旧配置必须能解析");
        };
        assert!(
            !settings.reduce_motion,
            "旧配置缺字段时必须回落为「不减弱动态效果」"
        );

        // 显式写入的值必须被保留（关掉动画的配置不会因为重启又动起来）。
        let explicit = r##"{"reduce_motion":true}"##;
        let Ok(settings) = serde_json::from_str::<AppearanceSettings>(explicit) else {
            panic!("显式 reduce_motion 必须能解析");
        };
        assert!(settings.reduce_motion);

        // 序列化后仍带着该字段，重新读取不会丢。
        let Ok(json) = serde_json::to_string(&settings) else {
            panic!("外观设置必须能序列化");
        };
        assert!(json.contains("reduce_motion"));
        let Ok(roundtripped) = serde_json::from_str::<AppearanceSettings>(&json) else {
            panic!("序列化结果必须能重新解析");
        };
        assert!(roundtripped.reduce_motion);
    }

    #[test]
    fn reset_restores_reduce_motion_to_false() {
        let mut settings = AppearanceSettings {
            reduce_motion: true,
            ..AppearanceSettings::default()
        };
        assert!(!settings.is_default(), "开启减弱动态效果后不再是默认外观");

        settings.reset();
        assert!(!settings.reduce_motion);
        assert_eq!(settings, AppearanceSettings::default());
    }

    #[test]
    fn default_settings_stay_in_one_palette_with_readable_contrast() {
        // 回归：默认设置曾经把浅色的 #FFFFFF/#1A1C1F 写死，深色系统下就变成
        // 深色侧栏 + 白底黑字的混血。这里对每个预设、两种明暗都校验一遍：
        // background / sidebar / muted 必须同属一套明暗色板，且正文可读。
        for preset in THEME_PRESETS {
            let settings = AppearanceSettings {
                preset: preset.id.to_string(),
                ..AppearanceSettings::default()
            };
            for dark in [false, true] {
                let palette = preset.palette(dark);
                let background = settings.background(dark).to_string();
                let foreground = settings.foreground(dark).to_string();
                assert_eq!(background, palette.background);
                assert_eq!(foreground, palette.foreground);

                let background_luma = relative_luminance(&background);
                let sidebar_luma = relative_luminance(palette.sidebar);
                let muted_luma = relative_luminance(palette.muted);
                let foreground_luma = relative_luminance(&foreground);
                let muted_foreground_luma = relative_luminance(palette.muted_foreground);

                // 同一套明暗：三块背景要么全部亮、要么全部暗。
                if dark {
                    for (name, luma) in [
                        ("background", background_luma),
                        ("sidebar", sidebar_luma),
                        ("muted", muted_luma),
                    ] {
                        assert!(
                            luma < 0.12,
                            "{}/dark 的 {name} 不够深（luma={luma}）",
                            preset.id
                        );
                    }
                } else {
                    for (name, luma) in [
                        ("background", background_luma),
                        ("sidebar", sidebar_luma),
                        ("muted", muted_luma),
                    ] {
                        assert!(
                            luma > 0.8,
                            "{}/light 的 {name} 不够亮（luma={luma}）",
                            preset.id
                        );
                    }
                }

                // 正文与次要文字的对比度必须可读（绝不黑底黑字）。
                assert!(
                    contrast_ratio(background_luma, foreground_luma) >= 7.0,
                    "{}/dark={dark} 正文对比度不足",
                    preset.id
                );
                assert!(
                    contrast_ratio(sidebar_luma, foreground_luma) >= 7.0,
                    "{}/dark={dark} 侧栏正文对比度不足",
                    preset.id
                );
                assert!(
                    contrast_ratio(muted_luma, muted_foreground_luma) >= 4.0,
                    "{}/dark={dark} 次要文字对比度不足",
                    preset.id
                );
            }
        }
    }

    #[test]
    fn customize_override_wins_over_preset_palette() {
        let mut settings = AppearanceSettings {
            background_hex: Some("#123456".to_string()),
            foreground_hex: Some("#FEDCBA".to_string()),
            ..AppearanceSettings::default()
        };
        settings.sanitize();

        assert_eq!(settings.background(false), "#123456");
        assert_eq!(settings.background(true), "#123456");
        assert_eq!(settings.foreground(true), "#FEDCBA");

        // 非法值退回到「跟随预设」，而不是保留一个非法字符串。
        settings.background_hex = Some("#GGGGGG".to_string());
        settings.sanitize();
        assert_eq!(settings.background_hex, None);
    }

    #[test]
    fn legacy_config_values_equal_to_preset_are_treated_as_following_preset() {
        // 旧版配置把预设色写死成普通字符串，反序列化到 Option 后仍然可用，
        // 但必须归一成「未自定义」，否则深色系统下会继续白底黑字。
        let legacy = r##"{"mode":"System","preset":"default","background_hex":"#FFFFFF","foreground_hex":"#1A1C1F"}"##;
        let Ok(mut settings) = serde_json::from_str::<AppearanceSettings>(legacy) else {
            panic!("旧配置必须能解析");
        };
        assert_eq!(settings.background_hex.as_deref(), Some("#FFFFFF"));
        settings.sanitize();
        assert_eq!(settings.background_hex, None);
        assert_eq!(settings.foreground_hex, None);
        assert_eq!(settings.mode, ThemeMode::System);
        let preset = default_preset();
        assert_eq!(settings.background(true), preset.dark.background);
        assert_eq!(settings.foreground(true), preset.dark.foreground);
        assert!(settings.is_default(), "归一化后应等同默认外观");
    }

    #[test]
    fn legacy_light_colors_are_normalized_even_in_dark_mode() {
        // 旧配置可能把浅色色板写死在 `mode: "Dark"` 里（旧版默认值就是
        // #FFFFFF / #1A1C1F）。只与当前模式的色板比对会把它留下，于是深色下
        // 又出现白卡配深色 muted 的混血；两套色板都比对才能收敛于预设。
        let legacy = r##"{"mode":"Dark","preset":"default","background_hex":"#FFFFFF","foreground_hex":"#1A1C1F"}"##;
        let Ok(mut settings) = serde_json::from_str::<AppearanceSettings>(legacy) else {
            panic!("旧配置必须能解析");
        };
        settings.sanitize();
        assert_eq!(settings.background_hex, None);
        assert_eq!(settings.foreground_hex, None);

        let preset = default_preset();
        assert_eq!(settings.mode, ThemeMode::Dark);
        assert_eq!(settings.background(true), preset.dark.background);
        assert_eq!(settings.foreground(true), preset.dark.foreground);

        // 反过来同样成立：深色色板写死在浅色模式里也归一成「跟随预设」。
        let legacy = format!(
            r##"{{"mode":"Light","preset":"default","background_hex":"{}","foreground_hex":"{}"}}"##,
            preset.dark.background, preset.dark.foreground
        );
        let Ok(mut settings) = serde_json::from_str::<AppearanceSettings>(&legacy) else {
            panic!("旧配置必须能解析");
        };
        settings.sanitize();
        assert_eq!(settings.background_hex, None);
        assert_eq!(settings.foreground_hex, None);
        assert_eq!(settings.background(false), preset.light.background);
        assert_eq!(settings.foreground(false), preset.light.foreground);
    }

    #[test]
    fn sanitize_clamps_opacity_and_repairs_colors() {
        let mut settings = AppearanceSettings {
            sidebar_opacity: 3.0,
            accent_hex: "not-a-color".to_string(),
            preset: "no-such-preset".to_string(),
            font_family: "  ".to_string(),
            ..AppearanceSettings::default()
        };
        settings.sanitize();
        assert!((settings.sidebar_opacity - SIDEBAR_OPACITY_MAX).abs() < f32::EPSILON);
        assert_eq!(settings.accent_hex, "#2563EB");
        assert_eq!(settings.preset, DEFAULT_PRESET_ID);
        assert_eq!(settings.font_family, SYSTEM_FONT_ID);

        settings.sidebar_opacity = f32::NAN;
        settings.sanitize();
        assert!((settings.sidebar_opacity - SIDEBAR_OPACITY_DEFAULT).abs() < f32::EPSILON);
    }

    #[test]
    fn hex_parsing_accepts_valid_values_and_rejects_garbage() {
        assert_eq!(
            parse_hex("#2563EB"),
            Some(Rgb {
                r: 0x25,
                g: 0x63,
                b: 0xEB
            })
        );
        assert_eq!(normalize_hex("ffffff").as_deref(), Some("#FFFFFF"));
        assert_eq!(normalize_hex("#fff").as_deref(), Some("#FFFFFF"));
        assert_eq!(normalize_hex("#2563EBFF").as_deref(), Some("#2563EB"));

        // 非法输入必须只返回 None，不能 panic。
        assert_eq!(parse_hex("#GGGGGG"), None);
        assert_eq!(parse_hex("#12345"), None);
        assert_eq!(parse_hex(""), None);
        assert_eq!(parse_hex("#"), None);
        assert_eq!(normalize_hex("not-a-color"), None);
        assert!(!is_hex_color("#12"));
    }

    #[test]
    fn switching_preset_rewrites_palette_for_current_mode() {
        let mut settings = AppearanceSettings::default();

        assert!(settings.apply_preset("ocean"));
        let ocean = preset_by_id("ocean");
        assert_eq!(settings.preset, "ocean");
        assert_eq!(settings.accent_hex, ocean.accent_hex);
        // 未自定义时按当前明暗动态解析，避开浅色板。
        assert_eq!(settings.background_hex, None);
        assert_eq!(settings.background(false), ocean.light.background);
        assert_eq!(settings.foreground(false), ocean.light.foreground);
        assert_eq!(settings.background(true), ocean.dark.background);
        assert_eq!(settings.foreground(true), ocean.dark.foreground);

        // 换预设写入深色色板的那一套（按深色解析）。
        assert!(settings.apply_preset("warm-paper"));
        let warm = preset_by_id("warm-paper");
        assert_eq!(settings.background(true), warm.dark.background);
        assert_eq!(settings.foreground(true), warm.dark.foreground);

        // 重复选择同一预设不再产生变化，避免多余的写盘。
        assert!(!settings.apply_preset("warm-paper"));

        // 未知预设回退默认预设，不 panic。
        assert!(settings.apply_preset("missing"));
        assert_eq!(settings.preset, DEFAULT_PRESET_ID);
    }

    #[test]
    fn switching_mode_follows_preset_unless_colors_were_customized() {
        let mut settings = AppearanceSettings::default();
        let preset = default_preset();

        assert!(settings.apply_theme_mode(ThemeMode::Dark));
        assert_eq!(settings.mode, ThemeMode::Dark);
        assert_eq!(settings.background_hex, None);
        assert_eq!(settings.background(true), preset.dark.background);
        assert_eq!(settings.foreground(true), preset.dark.foreground);

        // 用户自定义过配色后，再切模式不能覆盖。
        settings.background_hex = Some("#123456".to_string());
        settings.foreground_hex = Some("#FEDCBA".to_string());
        assert!(settings.apply_theme_mode(ThemeMode::Light));
        assert_eq!(settings.background_hex.as_deref(), Some("#123456"));
        assert_eq!(settings.foreground_hex.as_deref(), Some("#FEDCBA"));
        assert_eq!(settings.background(false), "#123456");
        assert_eq!(settings.foreground(false), "#FEDCBA");

        // 重复设定同一模式不产生变化。
        assert!(!settings.apply_theme_mode(ThemeMode::Light));
    }

    #[test]
    fn resetting_restores_every_default_field() {
        let mut settings = AppearanceSettings {
            mode: ThemeMode::Dark,
            preset: "ocean".to_string(),
            accent_hex: "#10B981".to_string(),
            background_hex: Some("#000000".to_string()),
            foreground_hex: Some("#EEEEEE".to_string()),
            font_family: "Menlo".to_string(),
            typography: TypographySettings {
                ui_font_family: "Inter".to_string(),
                prose_font_family: "SF Pro".to_string(),
                code_font_family: "JetBrains Mono".to_string(),
                terminal_font_family: "Menlo".to_string(),
                ui_size: 16.0,
                prose_size: 18.0,
                code_size: 14.0,
                terminal_size: 15.0,
            },
            sidebar_vibrancy: false,
            sidebar_opacity: 0.6,
            reduce_motion: true,
            always_on_top: true,
        };
        settings.reset();

        let expected = AppearanceSettings::default();
        assert_eq!(settings, expected);
        settings.sanitize();
        assert_eq!(settings, expected, "默认值本身必须是合法的自洽状态");
        assert!(preset_by_id(&settings.preset).id == DEFAULT_PRESET_ID);
        assert!(is_hex_color(&settings.accent_hex));
        assert!(settings.background_hex.is_none());
        assert!(settings.foreground_hex.is_none());
        assert!(is_hex_color(settings.background(false)));
        assert!(is_hex_color(settings.foreground(true)));
        assert!(settings.sidebar_opacity >= SIDEBAR_OPACITY_MIN);
        assert!(settings.sidebar_opacity <= SIDEBAR_OPACITY_MAX);
        assert!(!settings.reduce_motion, "重置必须恢复为「不减弱动态效果」");
        assert_eq!(settings.typography, TypographySettings::default());
    }

    #[test]
    fn typography_defaults_match_kettu_tokens() {
        let typography = TypographySettings::default();
        assert_eq!(typography.ui_font_family, "");
        assert_eq!(typography.prose_font_family, "");
        assert_eq!(typography.code_font_family, "");
        assert_eq!(typography.terminal_font_family, "");
        assert!((typography.ui_size - 13.0).abs() < f32::EPSILON);
        assert!((typography.prose_size - 15.0).abs() < f32::EPSILON);
        assert!((typography.code_size - 12.0).abs() < f32::EPSILON);
        assert!((typography.terminal_size - 12.0).abs() < f32::EPSILON);
        assert_eq!(AppearanceSettings::default().typography, typography);
    }

    #[test]
    fn typography_roundtrips_and_legacy_config_falls_back_to_defaults() {
        // 旧配置没有 typography 字段：必须补成默认排版，且旧 font_family 保留。
        let legacy = r##"{"mode":"Dark","preset":"ocean","font_family":"Menlo"}"##;
        let Ok(settings) = serde_json::from_str::<AppearanceSettings>(legacy) else {
            panic!("缺少 typography 的旧配置必须能解析");
        };
        assert_eq!(settings.font_family, "Menlo");
        assert_eq!(settings.typography, TypographySettings::default());

        // 新配置完整往返：字体与字号都不丢。
        let settings = AppearanceSettings {
            typography: TypographySettings {
                ui_font_family: "Inter".to_string(),
                prose_font_family: "SF Pro".to_string(),
                code_font_family: "JetBrains Mono".to_string(),
                terminal_font_family: "Menlo".to_string(),
                ui_size: 14.0,
                prose_size: 17.0,
                code_size: 13.0,
                terminal_size: 15.0,
            },
            ..AppearanceSettings::default()
        };
        let Ok(json) = serde_json::to_string(&settings) else {
            panic!("外观设置必须能序列化");
        };
        assert!(json.contains("typography"));
        let Ok(roundtripped) = serde_json::from_str::<AppearanceSettings>(&json) else {
            panic!("序列化结果必须能重新解析");
        };
        assert_eq!(roundtripped, settings);
    }

    #[test]
    fn typography_sanitize_trims_caps_and_clamps() {
        let mut typography = TypographySettings {
            ui_font_family: "  Inter  ".to_string(),
            prose_font_family: "Bad\"Font".to_string(),
            code_font_family: "x".repeat(FONT_FAMILY_MAX_CHARS + 20),
            terminal_font_family: "  JetBrains Mono\n".to_string(),
            ui_size: 99.0,
            prose_size: 1.0,
            code_size: f32::NAN,
            terminal_size: f32::INFINITY,
        };
        typography.sanitize();

        assert_eq!(typography.ui_font_family, "Inter");
        assert_eq!(
            typography.prose_font_family, "",
            "非法字符的字体名回退为继承"
        );
        assert_eq!(
            typography.code_font_family.chars().count(),
            FONT_FAMILY_MAX_CHARS
        );
        assert_eq!(typography.terminal_font_family, "JetBrains Mono");
        assert!((typography.ui_size - UI_SIZE_MAX).abs() < f32::EPSILON);
        assert!((typography.prose_size - PROSE_SIZE_MIN).abs() < f32::EPSILON);
        assert!((typography.code_size - CODE_SIZE_DEFAULT).abs() < f32::EPSILON);
        assert!((typography.terminal_size - TERMINAL_SIZE_DEFAULT).abs() < f32::EPSILON);

        // 每个角色的上下限都按任务约定钳制。
        let mut typography = TypographySettings {
            ui_size: 0.0,
            prose_size: 99.0,
            code_size: 99.0,
            terminal_size: 0.0,
            ..TypographySettings::default()
        };
        typography.sanitize();
        assert!((typography.ui_size - UI_SIZE_MIN).abs() < f32::EPSILON);
        assert!((typography.prose_size - PROSE_SIZE_MAX).abs() < f32::EPSILON);
        assert!((typography.code_size - CODE_SIZE_MAX).abs() < f32::EPSILON);
        assert!((typography.terminal_size - TERMINAL_SIZE_MIN).abs() < f32::EPSILON);

        // 通过 AppearanceSettings::sanitize 也会清理嵌套排版设置。
        let mut settings = AppearanceSettings {
            typography: TypographySettings {
                ui_size: 100.0,
                code_font_family: "  Menlo  ".to_string(),
                ..TypographySettings::default()
            },
            ..AppearanceSettings::default()
        };
        settings.sanitize();
        assert!((settings.typography.ui_size - UI_SIZE_MAX).abs() < f32::EPSILON);
        assert_eq!(settings.typography.code_font_family, "Menlo");
    }

    #[test]
    fn theme_document_roundtrips_and_rejects_invalid_colors() {
        let appearance = AppearanceSettings::default();
        let Ok(json) = ThemeDocument::to_json(&appearance) else {
            panic!("导出必须成功");
        };
        let Ok(parsed) = ThemeDocument::parse(&json) else {
            panic!("导出的 JSON 必须能重新解析");
        };

        let mut applied = AppearanceSettings::default();
        assert!(applied.apply_preset("ocean"), "切换预设必须成功");
        assert!(
            parsed.apply_to(&mut applied).is_ok(),
            "合法文档必须应用成功"
        );
        assert_eq!(
            applied.background_hex.as_deref(),
            Some(appearance.background(false))
        );
        assert_eq!(
            applied.foreground_hex.as_deref(),
            Some(appearance.foreground(false))
        );
        assert_eq!(applied.accent_hex, appearance.accent_hex);

        // 深色模式导出的侧栏色必须来自深色色板，而不是写死的浅色色板。
        let preset = default_preset();
        let light_doc = ThemeDocument::from_appearance(&AppearanceSettings::default());
        assert_eq!(
            light_doc.colors.sidebar.as_deref(),
            Some(preset.light.sidebar)
        );
        let dark_appearance = AppearanceSettings {
            mode: ThemeMode::Dark,
            ..AppearanceSettings::default()
        };
        let dark_doc = ThemeDocument::from_appearance(&dark_appearance);
        assert_eq!(
            dark_doc.colors.background.as_str(),
            preset.dark.background,
            "深色导出的主卡片背景必须来自深色色板"
        );
        assert_eq!(dark_doc.colors.foreground.as_str(), preset.dark.foreground);
        assert_eq!(
            dark_doc.colors.sidebar.as_deref(),
            Some(preset.dark.sidebar)
        );
        assert_ne!(dark_doc.colors.sidebar, light_doc.colors.sidebar);
        assert_eq!(dark_doc.mode.as_deref(), Some("dark"));

        // 非法 Hex 必须被拒绝，且不修改已经生效的色值。
        let broken = r##"{"name":"坏主题","colors":{"background":"#GGGGGG","foreground":"#1A1C1F","primary":"#2563EB"}}"##;
        let Ok(document) = ThemeDocument::parse(broken) else {
            panic!("结构合法即可解析");
        };
        let before = applied.clone();
        let error = document.apply_to(&mut applied);
        assert!(matches!(
            error,
            Err(ThemeDocumentError::InvalidColor { .. })
        ));
        assert_eq!(applied, before);

        // 结构坏掉的 JSON 也只返回错误，不 panic。
        assert!(ThemeDocument::parse("{").is_err());
    }

    #[test]
    fn theme_mode_list_covers_every_variant_exactly_once() {
        assert_eq!(ThemeMode::ALL.len(), 3);
        assert!(
            ThemeMode::ALL.contains(&ThemeMode::default()),
            "默认颜色模式必须在 ALL 里"
        );

        for (index, mode) in ThemeMode::ALL.iter().enumerate() {
            assert!(!mode.title().trim().is_empty(), "颜色模式缺少中文标题");
            assert!(!mode.key().trim().is_empty(), "颜色模式缺少 key");
            for other in &ThemeMode::ALL[index + 1..] {
                assert_ne!(mode.key(), other.key(), "颜色模式 key 重复：{}", mode.key());
                assert_ne!(
                    mode.title(),
                    other.title(),
                    "颜色模式标题重复：{}",
                    mode.title()
                );
            }
        }
    }

    #[test]
    fn builtin_accents_and_fonts_are_complete_and_unique() {
        assert!(!ACCENT_PRESETS.is_empty(), "强调色预设不能为空");
        assert!(!FONT_CHOICES.is_empty(), "字体选项不能为空");

        for (index, accent) in ACCENT_PRESETS.iter().enumerate() {
            assert!(is_hex_color(accent.hex), "强调色色值非法：{}", accent.hex);
            assert!(!accent.name.trim().is_empty(), "强调色缺少中文名称");
            for other in &ACCENT_PRESETS[index + 1..] {
                assert_ne!(
                    normalize_hex(accent.hex),
                    normalize_hex(other.hex),
                    "强调色重复：{}",
                    accent.hex
                );
                assert_ne!(accent.name, other.name, "强调色名称重复：{}", accent.name);
            }
        }

        for (index, font) in FONT_CHOICES.iter().enumerate() {
            assert!(!font.id.trim().is_empty(), "字体缺少 id");
            assert!(!font.label.trim().is_empty(), "字体缺少显示名称");
            for other in &FONT_CHOICES[index + 1..] {
                assert_ne!(font.id, other.id, "字体 id 重复：{}", font.id);
            }
        }
        assert!(
            FONT_CHOICES.iter().any(|font| font.id == SYSTEM_FONT_ID),
            "字体列表必须包含「系统默认」项"
        );
    }

    #[test]
    fn font_choices_keep_the_macos_prefix_and_add_windows_families() {
        // 兼容性：前 5 项的 id 与顺序不能动（旧配置里存的字体名必须仍能
        // 命中下拉项，下拉的默认选中项也不能跑位）。
        let ids: Vec<&str> = FONT_CHOICES.iter().map(|font| font.id).collect();
        assert_eq!(
            &ids[..5],
            &[
                SYSTEM_FONT_ID,
                "PingFang SC",
                "SF Pro",
                "JetBrains Mono",
                "Menlo"
            ]
        );
        // Windows 常见字体：微软雅黑 UI 就是 Windows 下「系统默认」映射到的
        // 字族（见 `melody-app::theme_bridge::WINDOWS_SYSTEM_UI_FONT`）。
        for windows_font in ["Microsoft YaHei UI", "Segoe UI", "Consolas"] {
            assert!(
                ids.contains(&windows_font),
                "字体列表缺少 Windows 字体：{windows_font}"
            );
            assert_eq!(font_label(windows_font), Some(windows_font));
        }
        // Kettu 的界面 / 代码默认字族也必须在下拉里可选。
        for ketu_font in ["Inter", "JetBrains Mono"] {
            assert!(
                ids.contains(&ketu_font),
                "字体列表缺少 Kettu 字族：{ketu_font}"
            );
            assert_eq!(font_label(ketu_font), Some(ketu_font));
        }
    }

    #[test]
    fn font_and_accent_labels_fall_back_without_panicking() {
        // 未知 / 空白输入一律返回 `None`，由调用方回退展示原始字符串。
        assert_eq!(font_label(""), None);
        assert_eq!(font_label("   "), None);
        assert_eq!(font_label("No Such Font"), None);
        assert_eq!(accent_name(""), None);
        assert_eq!(accent_name("#GGGGGG"), None);
        assert_eq!(accent_name("#12345"), None);

        // 强调色按规范化后的色值比较，大小写与省略 `#` 都能命中。
        assert_eq!(accent_name("#2563eb"), Some("默认蓝"));
        assert_eq!(accent_name("2563EB"), Some("默认蓝"));

        // 字体标识精确匹配，不做大小写模糊匹配。
        assert_eq!(font_label(SYSTEM_FONT_ID), Some("系统默认"));
        assert_eq!(font_label("menlo"), None);
    }

    #[test]
    fn accent_and_font_labels_cover_builtin_options() {
        for accent in ACCENT_PRESETS {
            assert_eq!(accent_name(accent.hex), Some(accent.name));
        }
        assert_eq!(accent_name("#123456"), None);
        for font in FONT_CHOICES {
            assert_eq!(font_label(font.id), Some(font.label));
        }
        assert_eq!(font_label("No Such Font"), None);
    }
}
