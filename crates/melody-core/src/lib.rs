//! Melody Alpha 核心层。
//!
//! 这里只放与 GPUI 无关的数据模型、约束、持久化逻辑与平台服务抽象
//! （系统通知、自动更新），方便单元测试与 UI 层复用。

pub mod appearance;
pub mod config;
pub mod layout;
pub mod marketplace_install;
pub mod notification;
pub mod plugin;
pub mod routines;
pub mod side_chat;
pub mod swarm;
pub mod system;
pub mod updater;

pub use appearance::{
    accent_name, clamp_sidebar_opacity, default_preset, font_label, is_hex_color, normalize_hex,
    parse_hex, preset_by_id, AccentPreset, AppearanceSettings, FontChoice, PresetPalette, Rgb,
    ThemeDocument, ThemeDocumentColors, ThemeDocumentError, ThemeMode, ThemePreset, ACCENT_PRESETS,
    DEFAULT_PRESET_ID, FONT_CHOICES, SIDEBAR_OPACITY_DEFAULT, SIDEBAR_OPACITY_MAX,
    SIDEBAR_OPACITY_MIN, SYSTEM_FONT_ID, THEME_PRESETS,
};
pub use config::{
    apply_sidebar_width, AgentSettings, AppConfig, ChatSettings, ConfigError, ConfigStore,
    CustomAgentConfig, ModelLinePart, NotificationSettings, ReplyCardsMode, RunningSendMode,
    SendKey, ToolExpandMode, TraySettings, UpdaterSettings, WorkbenchHeaderTool, WorkbenchSettings,
    CHAT_WIDTH_DEFAULT, CONFIG_BACKUP_FILE_NAME, CONFIG_FILE_NAME, CONFIG_VERSION,
    DEFAULT_HEADER_TOOLS_HIDDEN, SESSION_TITLE_CONSTRAINTS_MAX_CHARS,
    THINKING_TRANSLATION_MODEL_MAX_CHARS, WORKBENCH_CONTEXT_WIDTH_DEFAULT,
    WORKBENCH_CONTEXT_WIDTH_MAX, WORKBENCH_CONTEXT_WIDTH_MIN, WORKBENCH_TERMINAL_HEIGHT_DEFAULT,
    WORKBENCH_TERMINAL_HEIGHT_MAX, WORKBENCH_TERMINAL_HEIGHT_MIN,
};
pub use layout::{
    clamp_sidebar_width, sanitize_window_bounds, ContentViewMode, DisplayWorkArea, LayoutSettings,
    WindowBoundsConfig, DOCK_LAYOUT_JSON_MAX_LEN, SIDEBAR_WIDTH_DEFAULT, SIDEBAR_WIDTH_MAX,
    SIDEBAR_WIDTH_MIN, WINDOW_TITLEBAR_MIN_VISIBLE_WIDTH, WINDOW_TITLEBAR_SAFE_HEIGHT,
};
pub use marketplace_install::{
    install_marketplace_plugin, spawn_marketplace_install, spawn_marketplace_install_with_progress,
    uninstall_plugin, InstallEvent, InstallPhase, InstallProgress, MarketplaceInstallError,
    MarketplaceInstallOutcome, MARKETPLACE_DOWNLOAD_CHUNK_BYTES, MARKETPLACE_DOWNLOAD_TIMEOUT,
    MARKETPLACE_PROGRESS_INTERVAL, MAX_PLUGIN_ARCHIVE_BYTES, MAX_PLUGIN_ARCHIVE_ENTRIES,
    MAX_PLUGIN_UNPACKED_BYTES,
};
pub use notification::{
    bundle_path_from_exe, current_bundle_path, BundleStatus, FallbackReason, NotificationBackend,
    NotificationDelivery, NotificationError, NotificationOutcome, NotificationPermission,
    NotificationRequest, NotificationService, BUNDLE_READY_HINT, DELIVERY_FAILED_HINT,
    DISABLED_HINT, NOT_BUNDLED_HINT, NO_BUNDLE_REQUIRED_HINT, PERMISSION_DENIED_HINT,
    UNSUPPORTED_HINT,
};
pub use plugin::{
    compare_versions, derive_readme_candidates, install_state_for, is_path_within,
    load_marketplace_index, load_plugin_package, load_readme, parse_marketplace_index,
    path_setting_roots, plugins_dir, resolve_authorized_path, sanitize_relative_path, scan_plugins,
    spawn_marketplace_fetch, spawn_readme_fetch, validate_marketplace_url, BusError, CapabilityBus,
    CapabilityHandler, CapabilityRequest, DiscoveredPlugin, ExportedCapability,
    MarketplaceCategory, MarketplaceEntry, MarketplaceError, MarketplaceIndex,
    MarketplaceInstallState, MarketplaceUrlError, PathError, PluginError, PluginScanResult,
    PluginSettingsStore, PluginsSettings, RejectedPlugin, DEFAULT_MARKETPLACE_URL, HOST_CALLER_ID,
    LEGACY_DEFAULT_MARKETPLACE_URL, MARKETPLACE_FETCH_TIMEOUT, MARKETPLACE_SCHEMA_VERSION,
    MAX_AUTHORIZED_PATH_LEN, MAX_CALL_DEPTH, MAX_MARKETPLACE_INDEX_BYTES, MAX_PLUGIN_ENTRY_BYTES,
    MAX_PLUGIN_SETTINGS_BYTES, MAX_README_BYTES, PLUGINS_DIR_NAME, PLUGIN_MANIFEST_FILE_NAME,
    PLUGIN_SETTINGS_FILE_NAME, PLUGIN_SETTINGS_TMP_FILE_NAME,
};
pub use routines::{
    format_utc_minute, parse_daily_time, Routine, RoutineDraft, RoutineError, RoutineList,
    RoutineSchedule, RoutineScheduleKind, RoutineStore, ROUTINES_FILE_NAME, ROUTINES_TMP_FILE_NAME,
    ROUTINES_VERSION, ROUTINE_DAILY_DEFAULT_TIME, ROUTINE_INTERVAL_DEFAULT_MINUTES,
    ROUTINE_INTERVAL_MAX_MINUTES, ROUTINE_INTERVAL_MIN_MINUTES, ROUTINE_MAX_COUNT,
    ROUTINE_NAME_FROM_PROMPT, ROUTINE_NAME_MAX_CHARS, ROUTINE_PROMPT_MAX_CHARS,
};
pub use side_chat::{
    SideChatCopyInfo, SideChatEntry, SideChatQueue, SideChatQueueFullError, SideChatQueuedItem,
    SideChatRoute, SideChatSaw, SideChatSawSource, SideChatStatus, SideChatSteer, SideChatStep,
    SideChatStepKind, StoredSideChat, SIDE_ANSWER_CHARS, SIDE_ENTRIES, SIDE_HISTORY,
    SIDE_HISTORY_CHARS, SIDE_QUEUE_MAX, SIDE_STEPS, SIDE_TIMEOUT_MS,
};
pub use swarm::{
    collect_swarm_channels, derive_swarm_badge_summary, derive_swarm_overview, derive_swarm_status,
    infer_swarm_member_role, infer_swarm_post_kind, member_color_key, parse_swarm_mentions,
    parse_swarm_refs, strip_markdown_code, SwarmBadgeSummary, SwarmExplicitGroup,
    SwarmExplicitOverview, SwarmMember, SwarmMemberColorKey, SwarmMemberRole, SwarmMemberState,
    SwarmOverview, SwarmPost, SwarmPostKind, SwarmSnapshot, SwarmSource, SwarmStatus,
    SwarmWorkspaceMode, SwarmWorkstream, DEFAULT_SWARM_CHANNEL, SWARM_WORKER_COLOR_KEYS,
};
pub use system::{
    check_accessibility_interactive, check_full_disk_access, check_system_permissions_non_invasive,
    is_open_at_login_enabled, launch_agent_plist, open_at_login_supported,
    open_system_permission_settings, set_open_at_login, PermissionState, SystemPermissionKind,
    SystemPermissionStatus, SystemSettings, GLOBAL_TOGGLE_PRESETS, LAUNCH_AGENT_LABEL,
};
pub use updater::{
    bootstrap_velopack, create_updater, is_newer_version, PlaceholderUpdater, ReleaseInfo,
    UpdateChannel, UpdateState, UpdaterService, BACKEND_ENV, CURRENT_VERSION, MOCK_APPCAST_ENV,
    UPDATE_FEED_ENV, UP_TO_DATE_MESSAGE,
};
