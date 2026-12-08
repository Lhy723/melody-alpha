//! Melody Alpha 插件协议底座。
//!
//! 这是一个**纯数据协议** crate：不依赖 GPUI、不依赖 Wasmtime，既可以被原生
//! 宿主（`melody-core` / `melody-app`）使用，也可以被编译到 `wasm32` 目标供
//! 插件自身使用。所有类型只做三件事：序列化、校验、提供语义标签。
//!
//! 协议分为四块：
//! - [`PluginManifest`]：`plugin.toml` 清单（身份、导航、权限、能力、设置声明）；
//! - [`SettingsSchema`] / [`SettingField`] / [`SettingsValues`]：统一设置 Schema；
//! - [`CapabilitySpec`]：跨插件能力总线的导出契约；
//! - [`ViewNode`] / [`DrawCmd`] / [`UiEvent`]：分层声明式 UI 与事件回传。

pub mod event;
pub mod manifest;
pub mod patch;
pub mod permission;
pub mod settings;
pub mod view;
pub mod window;

/// 当前插件协议版本。
///
/// 后续出现破坏性协议变更时递增；宿主可据此拒绝过旧/过新的插件包。
pub const PROTOCOL_VERSION: u32 = 1;

pub use event::{
    UiEvent, UiEventError, MAX_DROPPED_PATHS, MAX_DROPPED_PATH_LEN, MAX_WIDGET_PAYLOAD_BYTES,
};
pub use manifest::{
    is_custom_icon_path, is_safe_relative_path, is_valid_bus_rule, is_valid_method_name,
    is_valid_plugin_id, is_valid_sidecar_key, is_valid_version, CapabilitySpec, ManifestError,
    NavigationSpec, PluginManifest, RuntimeTier, CUSTOM_ICON_EXTENSIONS, DEFAULT_ENTRY_FILE_NAME,
    MANIFEST_FILE_NAME, MAX_CAPABILITIES, MAX_CAPABILITY_DESCRIPTION_LEN, MAX_CAPABILITY_TITLE_LEN,
    MAX_DESCRIPTION_LEN, MAX_ENTRY_PATH_LEN, MAX_MANIFEST_BYTES, MAX_METHOD_LEN, MAX_PLUGIN_ID_LEN,
    MAX_PLUGIN_NAME_LEN, MAX_SIDECAR_KEY_LEN, NAVIGATION_ORDER_RANGE,
};
pub use patch::{apply_patches, ViewPatchOp};
pub use permission::{bus_rule_matches, is_valid_http_domain, PermissionSpec};
pub use settings::{
    is_valid_setting_key, is_valid_setting_path, SelectOption, SettingField, SettingValue,
    SettingsError, SettingsSchema, SettingsValues, MAX_SELECT_OPTIONS, MAX_SETTINGS_FIELDS,
    MAX_SETTING_DESCRIPTION_LEN, MAX_SETTING_KEY_LEN, MAX_SETTING_LABEL_LEN, MAX_SETTING_PATH_LEN,
    MAX_SETTING_SECRET_LEN, MAX_SETTING_TEXT_LEN,
};
pub use view::{
    canvas_click_event, is_valid_node_id, is_valid_shortcut_key, AccordionItem, BreadcrumbItem,
    ButtonStyle, ColorToken, ContextMenuItem, ControlSize, DrawCmd, ImageFit, ListItem, Point,
    RadiusToken, SelectOption as ViewSelectOption, ShortcutSpec, Spacing, SplitDirection,
    StackAlign, StackJustify, TabSpec, TextAlign, TextSize, TextStyle, TextWeight, TransitionKind,
    TreeAction, TreeNode, ViewError, ViewNode, MAX_ACCORDION_ITEMS, MAX_AVATAR_SIZE,
    MAX_BREADCRUMB_ITEMS, MAX_CANVAS_COMMANDS, MAX_CANVAS_DIMENSION, MAX_CODE_EDITOR_LEN,
    MAX_CODE_EDITOR_ROWS, MAX_CONTEXT_MENU_ITEMS, MAX_GRID_CHILDREN, MAX_GRID_COLUMNS,
    MAX_IMAGE_SRC_LEN, MAX_LAYOUT_DIMENSION, MAX_MENTION_ATTACHMENTS, MAX_MENTION_ATTACHMENT_LEN,
    MAX_NODE_ID_LEN, MAX_PAGE_SHORTCUTS, MAX_PAGINATION_PAGES, MAX_TABLE_CELL_LEN,
    MAX_TABLE_COLUMNS, MAX_TABLE_ROWS, MAX_TEXT_LEN, MAX_TREE_ACTIONS, MAX_TREE_DEPTH,
    MAX_VIEW_DEPTH, MAX_VIEW_SELECT_OPTIONS, MAX_VIRTUAL_LIST_CHILDREN, MAX_WIDGET_PROPS_BYTES,
};
pub use window::{
    WindowClose, WindowError, WindowSpec, WindowUpdate, DEFAULT_WINDOW_HEIGHT,
    DEFAULT_WINDOW_WIDTH, MAX_PLUGIN_WINDOWS, MAX_WINDOW_HEIGHT, MAX_WINDOW_TITLE_LEN,
    MAX_WINDOW_WIDTH, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH,
};
