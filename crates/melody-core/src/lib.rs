//! Melody Alpha 核心层。
//!
//! 这里只放与 GPUI 无关的数据模型、约束与持久化逻辑，方便单元测试与后续
//! Wave 的服务抽象复用。

pub mod appearance;
pub mod config;
pub mod layout;
pub mod updater;

pub use appearance::{
    accent_name, clamp_sidebar_opacity, default_preset, font_label, is_hex_color, normalize_hex,
    parse_hex, preset_by_id, AccentPreset, AppearanceSettings, FontChoice, PresetPalette, Rgb,
    ThemeDocument, ThemeDocumentColors, ThemeDocumentError, ThemeMode, ThemePreset, ACCENT_PRESETS,
    DEFAULT_PRESET_ID, FONT_CHOICES, SIDEBAR_OPACITY_DEFAULT, SIDEBAR_OPACITY_MAX,
    SIDEBAR_OPACITY_MIN, SYSTEM_FONT_ID, THEME_PRESETS,
};
pub use config::{
    apply_sidebar_width, AppConfig, ConfigError, ConfigStore, NotificationSettings, TraySettings,
    UpdaterSettings,
};
pub use layout::{
    clamp_sidebar_width, ContentViewMode, LayoutSettings, DOCK_LAYOUT_JSON_MAX_LEN,
    SIDEBAR_WIDTH_DEFAULT, SIDEBAR_WIDTH_MAX, SIDEBAR_WIDTH_MIN,
};
pub use updater::{PlaceholderUpdater, UpdateState, UpdaterService, UP_TO_DATE_MESSAGE};
