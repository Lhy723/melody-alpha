//! Melody Alpha 核心层。
//!
//! 这里只放与 GPUI 无关的数据模型、约束与持久化逻辑，方便单元测试与后续
//! Wave 的服务抽象复用。

pub mod appearance;
pub mod config;
pub mod layout;

pub use appearance::{
    clamp_sidebar_opacity, AppearanceSettings, ThemeMode, SIDEBAR_OPACITY_DEFAULT,
    SIDEBAR_OPACITY_MAX, SIDEBAR_OPACITY_MIN,
};
pub use config::{
    apply_sidebar_width, AppConfig, ConfigError, ConfigStore, NotificationSettings, TraySettings,
    UpdaterSettings,
};
pub use layout::{
    clamp_sidebar_width, ContentViewMode, LayoutSettings, DOCK_LAYOUT_JSON_MAX_LEN,
    SIDEBAR_WIDTH_DEFAULT, SIDEBAR_WIDTH_MAX, SIDEBAR_WIDTH_MIN,
};
