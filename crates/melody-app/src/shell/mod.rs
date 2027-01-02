//! 壳层：Icon Rail + 半透明可调宽侧边栏 + 不透明圆角主卡片。
//!
//! 路由切换统一走 [`ShellView::navigate_to`]，并维护一个
//! “`Vec<AppRoute>` + 游标”的轻量历史栈，供侧栏顶部的 `<` `>` 按钮前进/后退。
//!
//! 过渡动效统一走 [`crate::motion`]：侧栏宽度是可打断插值的实时值，主路由与
//! 侧栏模式切换用「目标键 + 切换代次」作为动画 id，普通重绘不会重播。

pub mod artifacts_preview;
pub mod icon_rail;
pub mod pages;
pub mod rail_menu;
mod routines_scheduler;
pub mod sidebar;
pub(crate) mod split_pane;
pub mod titlebar;
pub mod vendor_quota;
pub mod window_controls;
pub mod workbench;
mod workspace_shell;

use std::{
    borrow::Cow,
    cell::Cell,
    collections::{BTreeMap, HashMap},
    path::Path,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Enter, Input, InputEvent, InputState, TextareaState},
    v_flex, ActiveTheme as _, Icon, Selectable as _, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::config::{BOT_GROUP_NAME_MAX_CHARS, DEFAULT_BOT_AGENT_PRESET, MAX_BOT_GROUPS};
use melody_core::routines::{
    format_timezone_offset, format_utc_minute, parse_daily_time, parse_timezone_offset_input,
    parse_utc_datetime, RoutineDraft, RoutineList, RoutineSchedule, RoutineScheduleKind,
    RoutineStore, ROUTINE_INTERVAL_MAX_MINUTES, ROUTINE_INTERVAL_MIN_MINUTES,
};
use melody_core::{clamp_sidebar_width, ConfigError, NotificationSettings, ThemeMode, UpdateState};
use melody_mcp_bridge::McpBridge;

use crate::app_state::AppState;
use crate::command_palette::{
    CommandCategory, CommandId, CommandItem, CommandPalette, CommandRunner, PaletteDismissed,
    PluginCommandSource,
};
use crate::mcp_probe::McpProbeHub;
use crate::motion::{
    animated_enter, presence_offset, presence_opacity, transition_id, InterruptibleTransition,
    PresenceTransition, DURATION_SPATIAL, DURATION_STANDARD,
};
use crate::onboarding::{OnboardingDismissed, OnboardingView};
use crate::plugins::hub::PluginHubView;
use crate::plugins::pages::{
    page_sidebar_width, PluginCenter, PluginPageView, PluginSidebarView, PluginSummary,
};
use crate::search_dialog::{MessageHit, SearchDialog, SearchDismissed, SearchOpenHandler};
use crate::settings::settings_view::SettingsView;
use crate::settings::{SettingsEntry, SidebarWidthHandler};
use crate::shortcuts::{
    NavigateBack, NavigateForward, NewWorkbenchSession, OpenCommandPalette, OpenSearch,
    OpenWorkbench, SaveWorkbenchFile, ToggleSidebar, ToggleThemeMode, ToggleWorkbenchContextPanel,
    ToggleWorkbenchSplit, ToggleWorkbenchTerminal,
};
use crate::theme_bridge::{
    surface_elevated, ShellPalette, CAPTION_FONT_SIZE, HEADING_FONT_SIZE, SMALL_FONT_SIZE,
    UI_LINE_HEIGHT, WEIGHT_MEDIUM, WEIGHT_SEMIBOLD,
};
use crate::ui;
use melody_plugin_api::{UiEvent, ViewNode};

/// Kettu 浮层行字号（`--text-row`）。
const OVERLAY_ROW_FONT_SIZE: f32 = 13.0;
/// Kettu 浮层行高（`--text-row--line-height`）。
const OVERLAY_ROW_LINE_HEIGHT: f32 = 20.0;
/// Kettu 提示行高（`--text-hint--line-height`）。
const HINT_LINE_HEIGHT: f32 = 18.0;

use artifacts_preview::ArtifactPreview;
use icon_rail::IconRail;
use pages::{
    format_usage_badge, map_session_board, parse_monthly_budget_input, AgentPresetChoice,
    ArtifactOpenHandler, ArtifactsData, ArtifactsPage, BoardResumeHandler, BoardSort,
    BoardSortHandler, BoardStatusFilter, BoardStatusFilterHandler, BoardViewState,
    BoardWorkspaceHandler, BotEntry, BotLaunchHandler, BotPage, BotPageActions, BotPresetHandler,
    BotRemoveHandler, OverviewData, OverviewPage, OverviewSession, OverviewWorkspace, PageActions,
    RoutineBotHandler, RoutineIdHandler, RoutinePausedHandler, RoutinePresetHandler,
    RoutineScheduleKindHandler, RoutineToggleHandler, RoutinesPage, RoutinesPageActions,
    SessionBoardData, UsageData, UsagePage, ARTIFACTS_MAX_ENTRIES, SESSION_BOARD_MAX_ENTRIES,
};
use sidebar::{
    bot_group_sections, nav_customize_entries, nav_customize_menu_origin, NavCustomizeMenu,
    PluginSidebar, SidebarAction, SidebarMode, SidebarView, WorkbenchNav, WorkbenchSidebarData,
};
use split_pane::{SplitDividerDragHandle, SplitPaneState, SplitToggleHandler};
use workbench::{WorkbenchSidebar, WorkbenchView};
use workspace_shell::WorkspaceShell;

/// 通用点击回调。
pub type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
/// 路由切换回调（来自 Icon Rail 的点击）。
pub type RouteHandler = Rc<dyn Fn(ShellRoute, &ClickEvent, &mut Window, &mut App)>;
/// 侧边栏动作回调。
pub type SidebarActionHandler = Rc<dyn Fn(SidebarAction, &ClickEvent, &mut Window, &mut App)>;

/// 侧栏分割条拖拽的载荷类型。
///
/// 内容本身无意义，只是让 `on_drag_move::<SidebarDragHandle>` 能按类型
/// 认出「这是侧栏分割条的拖拽」。
#[derive(Clone, Copy, Debug, Default)]
pub struct SidebarDragHandle;

impl Render for SidebarDragHandle {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // 拖拽过程中不需要预览图（分割条本身就在光标下）。
        div().size(px(0.))
    }
}

/// 入场动画的切换代次。
///
/// 代次是动画 [`ElementId`] 的一部分：只有**真的换了目标**才自增，因此页面
/// 内的搜索输入、勾选列表项、窗口失焦重绘都不会让入场动画重播。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct MotionGenerations {
    /// 主路由切换代次。
    card: u64,
    /// 侧栏模式（工作区 ↔ 设置）切换代次。
    sidebar_mode: u64,
}

impl MotionGenerations {
    /// 记录一次路由切换：始终推动主卡片代次，只有侧栏模式变了才推动侧栏代次。
    ///
    /// 返回是否发生了侧栏模式切换（测试与调试用）。
    fn enter_route(&mut self, previous: &ShellRoute, next: &ShellRoute) -> bool {
        self.card = self.card.wrapping_add(1);
        if previous.sidebar_mode() == next.sidebar_mode() {
            return false;
        }
        self.sidebar_mode = self.sidebar_mode.wrapping_add(1);
        true
    }
}

/// 侧栏内容的透明度：跟着宽度线性衔接（展开满宽 `1.0`，收到 0 时 `0.0`）。
///
/// 只用宽度比例而不是另起一个动画状态机：侧栏宽度本来就是同一条曲线的
/// 实时值，两者天然同步，也就不会出现「宽度到了但内容还亮着」。
fn sidebar_content_opacity(animated_width: f32, configured_width: f32) -> f32 {
    if configured_width <= f32::EPSILON {
        return 1.0;
    }
    (animated_width / configured_width).clamp(0.0, 1.0)
}

/// 主卡片圆角。
pub const CARD_RADIUS: Pixels = px(12.);
/// 主卡片外层的呼吸留白。
///
/// 展开时卡片左侧是侧栏，只留上/右/下；折叠时左边没有侧栏，四边都留
/// `CONTENT_PADDING`（上方由 38px 折叠顶栏拖动带代替）。
pub const CONTENT_PADDING: Pixels = px(6.);

/// 壳层路由。
///
/// 壳层只保留三件事：已启用插件的动态页面、一级「插件中心」与「设置」。
/// 早期 Wave 1–2 的硬编码演示页（资料空间 / 工作台 / 通知历史 / 主题预览）
/// 已经全部移除，Icon Rail 顶部只会出现已启用插件。
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum ShellRoute {
    /// 原生第一方工作台（启动默认页）。
    #[default]
    Workbench,
    /// 总览。
    Overview,
    /// 产物。
    Artifacts,
    /// 定时任务。
    Routines,
    /// 用量。
    Usage,
    /// Bot。
    Bot,
    /// 插件中心（已安装插件管理 + 插件市场；无中间侧栏，自动全宽）。
    PluginHub,
    /// 设置。
    Settings,
    /// 插件页面（参数是插件 id）。
    Plugin(String),
}

impl ShellRoute {
    /// Kettu 工作台导航对应的五个原生页面；与工作台共享同一条侧栏。
    pub const KETTU_PAGES: [Self; 5] = [
        Self::Overview,
        Self::Artifacts,
        Self::Routines,
        Self::Usage,
        Self::Bot,
    ];

    /// 内置路由（Icon Rail 底部系统区的固定入口）。
    ///
    /// 顺序即 Rail 底部系统区自上而下的固定入口顺序；顶部工作区由已启用插件动态填充。
    pub const BUILTIN: [Self; 2] = [Self::PluginHub, Self::Settings];

    /// 中文标题（当前仅由单测校验路由标题的唯一性）。
    ///
    /// 宿主界面直接使用 `SettingsEntry` / 插件清单里的文案，不再从路由取标题；
    /// 这里保留成测试契约，避免内置路由新增时漏掉可读名称。
    #[cfg(test)]
    pub fn title(&self) -> String {
        match self {
            Self::PluginHub => "插件中心".to_string(),
            Self::Settings => "设置".to_string(),
            Self::Plugin(id) => format!("插件：{id}"),
            Self::Workbench => "工作台".to_string(),
            Self::Overview => "总览".to_string(),
            Self::Artifacts => "产物".to_string(),
            Self::Routines => "定时任务".to_string(),
            Self::Usage => "用量".to_string(),
            Self::Bot => "Bot".to_string(),
        }
    }

    /// 稳定 id 片段。
    pub fn key(&self) -> String {
        match self {
            Self::PluginHub => "plugin-hub".to_string(),
            Self::Settings => "settings".to_string(),
            Self::Plugin(id) => format!("plugin-{id}"),
            Self::Workbench => "workbench".to_string(),
            Self::Overview => "overview".to_string(),
            Self::Artifacts => "artifacts".to_string(),
            Self::Routines => "routines".to_string(),
            Self::Usage => "usage".to_string(),
            Self::Bot => "bot".to_string(),
        }
    }

    /// 该路由对应的侧边栏模式。
    ///
    /// 插件中心没有侧栏（宽度恒为 0），这里沿用插件模式：侧栏内容为空，
    /// 动画也没必要为一次「本来就没有的东西」重新淡入。
    pub fn sidebar_mode(&self) -> SidebarMode {
        if matches!(self, Self::PluginHub | Self::Plugin(_)) {
            return SidebarMode::Plugin;
        }
        if matches!(self, Self::Settings) {
            return SidebarMode::Settings;
        }
        // 其余路由只允许是工作台本身或 KETTU_PAGES 里的五个原生导航页。
        debug_assert!(self == &Self::Workbench || Self::KETTU_PAGES.contains(self));
        SidebarMode::Workbench
    }
}

/// 当前路由是否拥有中间侧栏。
///
/// 「插件中心」是一个**一级全宽页面**：它复用 [`effective_collapsed`] 让
/// Icon Rail 右侧整块交给插件中心内容区。插件路由只有提交了
/// `ViewNode::Page { sidebar: Some(..), .. }` 时才算「有侧栏」，否则同样自动全宽。
pub fn route_has_sidebar(route: &ShellRoute, view: Option<&ViewNode>) -> bool {
    match route {
        ShellRoute::PluginHub => false,
        // 工作台与 Kettu 导航页常驻壳层毛玻璃侧栏，主卡片只留主工作区。
        ShellRoute::Settings | ShellRoute::Workbench => true,
        ShellRoute::Plugin(_) => view
            .map(|view| crate::plugins::pages::split_page(view).0.is_some())
            .unwrap_or(false),
        other => ShellRoute::KETTU_PAGES.contains(other),
    }
}

/// 启动默认路由：优先打开排序第一的已启用插件，没有插件时停在插件中心。
///
/// `plugins` 必须已经是「已启用 + 按 `navigation.order` 排序」的快照
/// （[`PluginCenter::enabled_summaries`] 的返回值）。
pub fn start_route_for(_plugins: &[PluginSummary]) -> ShellRoute {
    ShellRoute::Workbench
}

/// 当前插件页被停用 / 卸载后的回退路由。
///
/// 返回 `Some` 时调用方必须把路由切到该值（插件中心），避免主卡片停留在
/// 一个已经不存在的插件上；其余路由返回 `None`。
pub fn fallback_route_for(route: &ShellRoute, enabled_plugin_ids: &[String]) -> Option<ShellRoute> {
    match route {
        ShellRoute::Plugin(plugin_id)
            if !enabled_plugin_ids
                .iter()
                .any(|enabled| enabled == plugin_id) =>
        {
            Some(ShellRoute::PluginHub)
        }
        _ => None,
    }
}

/// 该路由是否属于 Icon Rail 的**底部系统区**。
///
/// 系统区贴底固定，与顶部工作区（只放已启用插件）分开：
/// 插件开关再多也不会把「插件中心 / 设置」挤走。
pub fn is_system_rail_route(route: &ShellRoute) -> bool {
    matches!(route, ShellRoute::PluginHub | ShellRoute::Settings)
}

/// 由一个插件快照生成 Rail 入口。
fn rail_entry_for_plugin(plugin: &PluginSummary) -> icon_rail::RailEntry {
    icon_rail::RailEntry {
        route: ShellRoute::Plugin(plugin.id.clone()),
        icon: crate::plugins::renderer::icon_for_name(&plugin.icon),
        icon_source: crate::plugins::icon_asset::PluginIconSource::for_plugin(
            &plugin.icon,
            plugin.custom_icon_path.as_deref(),
        ),
        label: plugin.label.clone(),
    }
}

/// 生成 Icon Rail 的上下两个分区。
///
/// - 顶部区（`flex_1`）：只放已启用插件（按 `navigation.order` 排序），
///   没有启用插件时留白；
/// - 底部系统区（贴底固定）：插件中心 + 设置。
///
/// 这是旧版「顶部 = 全部已启用插件」的兼容入口（仅测试使用）；带固定 /
/// 临时激活分区的新逻辑见 [`rail_plugin_sections`]。纯函数：不碰 GPUI。
#[cfg(test)]
pub fn rail_entries_for(
    plugins: &[PluginSummary],
) -> (Vec<icon_rail::RailEntry>, Vec<icon_rail::RailEntry>) {
    let top = plugins.iter().map(rail_entry_for_plugin).collect();
    let bottom = ShellRoute::BUILTIN
        .iter()
        .filter(|route| is_system_rail_route(route))
        .map(icon_rail::RailEntry::builtin)
        .collect();
    (top, bottom)
}

/// 计算 Icon Rail 底部系统区实际渲染的入口。
///
/// 当处于工作台侧栏模式、侧栏已展开且可见导航里已包含「市场」（指向
/// [`ShellRoute::PluginHub`]）时，省略 Rail 底部重复的「插件中心」入口；
/// 其余情况（侧栏折叠、隐藏了「市场」、或处于设置 / 插件模式）一律保留，
/// 确保「插件中心」始终可达。
pub(crate) fn effective_rail_bottom_entries(
    mode: SidebarMode,
    collapsed: bool,
    marketplace_visible_in_sidebar: bool,
) -> Vec<icon_rail::RailEntry> {
    let omit_plugin_hub =
        mode == SidebarMode::Workbench && !collapsed && marketplace_visible_in_sidebar;
    ShellRoute::BUILTIN
        .iter()
        .filter(|route| is_system_rail_route(route))
        .filter(|route| !(omit_plugin_hub && **route == ShellRoute::PluginHub))
        .map(icon_rail::RailEntry::builtin)
        .collect()
}

/// Icon Rail 顶部插件区的三态分区结果（纯数据，供单测直接断言）。
pub struct RailPluginSections {
    /// 常驻固定区：已启用且未取消固定的插件（保持传入顺序 = 用户顺序）。
    pub pinned: Vec<icon_rail::RailEntry>,
    /// 临时激活区：当前激活但未固定的插件（`...` 下方、细分割线之后）。
    pub temporary: Option<icon_rail::RailEntry>,
    /// 是否存在至少 1 个已启用插件（决定 `...` 按钮是否出现）。
    pub has_enabled: bool,
}

/// 把已启用插件快照切成 Icon Rail 的三态：
///
/// 1. 常驻固定区 = `is_pinned == true` 的插件；
/// 2. `...` 按钮的出现条件 = 至少 1 个已启用插件；
/// 3. 临时激活区 = 当前路由恰好是一个「已启用但未固定」的插件。
///
/// `plugins` 必须已经是用户顺序（`PluginCenter::enabled_summaries`）。
pub fn rail_plugin_sections(
    plugins: &[PluginSummary],
    active: &ShellRoute,
    is_pinned: impl Fn(&str) -> bool,
) -> RailPluginSections {
    let pinned = plugins
        .iter()
        .filter(|plugin| is_pinned(&plugin.id))
        .map(rail_entry_for_plugin)
        .collect();
    let temporary = match active {
        ShellRoute::Plugin(active_id) => plugins
            .iter()
            .find(|plugin| &plugin.id == active_id && !is_pinned(&plugin.id))
            .map(rail_entry_for_plugin),
        _ => None,
    };
    RailPluginSections {
        pinned,
        temporary,
        has_enabled: !plugins.is_empty(),
    }
}

/// 有效折叠态：用户的折叠偏好 **或** 当前路由没有侧栏。
///
/// 这里只算「本次渲染怎么摆」，绝不回写 `AppState::sidebar_collapsed`：
/// 切回设置 / 带侧栏的插件时，用户原来的展开/收起偏好必须原样恢复。
pub fn effective_collapsed(stored_collapsed: bool, route_has_sidebar: bool) -> bool {
    stored_collapsed || !route_has_sidebar
}

/// 当前路由的 `Page.sidebar_width` 初值状态。
///
/// 插件声明的宽度只是**首次进入该路由时的初值**：用户一旦拖动/调节分割条，
/// 就清掉本路由的声明值，后续渲染始终以 `AppState` 里的用户宽度为准。声明值
/// 不写回 `AppState`，因此不会污染其他路由。
#[derive(Debug, Default)]
struct SidebarRouteWidth {
    route: Option<ShellRoute>,
    declared: Option<f32>,
}

impl SidebarRouteWidth {
    /// 解析当前路由的声明宽度；同一路由内只采纳第一次看到的声明值。
    fn resolve(&mut self, route: &ShellRoute, declared: Option<f32>) -> Option<f32> {
        if self.route.as_ref() != Some(route) {
            self.route = Some(route.clone());
            self.declared = declared.map(clamp_sidebar_width);
        }
        self.declared
    }

    /// 用户手动调整宽度后，本路由不再接受插件声明值。
    fn user_resized(&mut self) {
        self.declared = None;
    }
}

/// 侧栏 Bot 分组弹层：新建 / 重命名对话框，或分组 / Bot 的操作菜单。
///
/// 弹层状态由壳层持有（`SidebarView` 是 `RenderOnce`），显隐走
/// [`PresenceTransition`]（有限时长，`reduce_motion` 时瞬切）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum BotOverlay {
    #[default]
    None,
    /// 新建分组；可顺带把某个 Bot 移入新组。
    CreateGroup { assign_bot: Option<String> },
    /// 重命名指定分组。
    RenameGroup { group_id: String },
    /// 分组的重命名 / 删除菜单。
    GroupMenu { group_id: String },
    /// 某行 Bot 的「移入分组」菜单。
    BotMenu { bot: String },
}

/// 壳层根视图。
pub struct ShellView {
    app_state: Entity<AppState>,
    route: ShellRoute,
    /// 导航历史（游标之前的条目始终是已访问的路径）。
    history: Vec<ShellRoute>,
    /// 当前在历史栈中的位置。
    history_index: usize,
    /// 设置模式左侧栏的搜索框（跨切换保留查询串）。
    settings_search: Entity<InputState>,
    /// 右侧设置内容总入口。
    settings_view: Entity<SettingsView>,
    /// 独立的一级「插件中心」（已安装插件管理 + 插件市场）。
    plugin_hub_view: Entity<PluginHubView>,
    /// 原生第一方工作台（工作区 / 会话 / 贴底终端）。
    workbench_view: Entity<WorkbenchView>,
    /// 工作台双栏分屏状态（开关、比例、拖拽起点）。
    workbench_split: SplitPaneState,
    /// 分屏次窗格：独立的工作台实体（自己的会话 / 引擎 / 终端），关闭分屏时释放。
    workbench_secondary: Option<Entity<WorkbenchView>>,
    /// 分屏容器最近一次布局宽度（拖拽换算比例用）。
    split_extent: Rc<Cell<f32>>,
    /// 进程级 MCP 桥；退出时关闭监听。
    mcp_bridge: Option<Arc<McpBridge>>,
    /// MCP Server 连接测试的状态中心（由设置页的「MCP 服务器」子页共享）。
    mcp_probe_hub: Entity<McpProbeHub>,
    /// 工作台侧栏：渲染进壳层毛玻璃槽位，与主卡片共享同一份工作台状态。
    workbench_sidebar: Entity<WorkbenchSidebar>,
    /// 项目行悬停卡状态（WorkbenchView 驱动，壳层根覆盖层渲染）。
    workspace_hover: Entity<workbench::workspace_hover::WorkspaceHoverCard>,
    /// 悬停卡状态订阅（保活并触发壳层重绘）。
    _workspace_hover_observation: Subscription,
    /// 侧栏宽度的可打断插值（`0 ↔ sidebar_width`）。
    ///
    /// 这里存的只是动画中的瞬时值，**不会**回写到 `AppState`：动画期间
    /// 禁写配置，连按 `Cmd+B` 才能从当前进度无缝反向并准确收敛。
    sidebar_motion: InterruptibleTransition,
    /// 「悬停显示侧边栏」开启且侧栏收起时，指针悬停展开按钮触发的临时展开态。
    sidebar_peek_open: bool,
    /// Bot / 项目分组的折叠显隐状态机（Kettu 的 fold/glide 手感）。
    bots_presence: PresenceTransition,
    projects_presence: PresenceTransition,
    /// 主路由 / 侧栏模式切换代次（入场动画的 `ElementId` 一环）。
    generations: MotionGenerations,
    /// 用量页最近一次从本地 `token_usage` 表读出的快照。
    ///
    /// 只在进入用量页 / 点「刷新」时重建：渲染路径不读 SQLite。
    usage: UsageData,
    /// 侧栏「用量」行的紧凑 token 徽标（来自 `TokenUsageRepo::summary`）。
    ///
    /// 零用量或读取失败时为 `None`，不显示假徽标。
    usage_badge: Option<String>,
    /// 用量页的月度预算输入框（由壳层持有，跨重绘保留草稿）。
    usage_budget_input: Entity<InputState>,
    /// 上次提交月度预算时的校验错误（`None` 表示没有错误）。
    usage_budget_error: Option<String>,
    /// 用量页套餐额度展示模式：`false` = 已用，`true` = 剩余。
    usage_show_remaining: bool,
    /// 月度预算输入框的订阅（保活，输入时触发重绘）。
    _usage_budget_input_subscription: Subscription,
    /// 产物页最近一次扫描活动工作区得到的结果。
    ///
    /// 只在进入产物页 / 点「刷新」时重建：渲染路径不读文件系统。
    artifacts: ArtifactsData,
    /// 产物页当前打开的文件预览（`None` 表示显示文件列表）。
    ///
    /// 只在点击文件 / 刷新时读取磁盘：渲染路径不读文件内容。
    artifacts_preview: Option<ArtifactPreview>,
    /// 总览页会话看板最近一次读取的快照。
    ///
    /// 只在进入总览页 / 点「刷新」/ 低频调度器 tick 时重建。
    session_board: SessionBoardData,
    /// 总览页工作区卡片的展示信息（进入总览页时从工作台 SQLite 解析）。
    ///
    /// 渲染路径不读 SQLite；`None` 表示还没有活动工作区。
    overview_workspace: Option<OverviewWorkspace>,
    /// 总览页活跃会话卡片的展示信息（进入总览页时从工作台 SQLite 解析）。
    ///
    /// 渲染路径不读 SQLite；`None` 表示当前没有活跃会话。
    overview_session: Option<OverviewSession>,
    /// 总览会话看板的搜索输入框（跨重绘保留查询词）。
    board_search_input: Entity<InputState>,
    /// 看板搜索输入的订阅（输入变化即重绘过滤结果）。
    _board_search_subscription: Subscription,
    /// 看板状态筛选（全部 / 运行中 / 等待审批 / 空闲 / 错误）。
    board_status_filter: BoardStatusFilter,
    /// 看板排序方式（最近活动 / 创建时间 / 标题）。
    board_sort: BoardSort,
    /// 看板工作区筛选（`None` 表示全部工作区）。
    board_workspace_filter: Option<String>,
    /// 定时任务页的本地持久化列表（`<config_root>/routines.json`）。
    routines: RoutineList,
    /// 低频调度器的 tick 计数（决定何时顺带刷新用量徽标）。
    routine_tick: u32,
    /// 低频调度器任务：每 30 秒检查一次到期任务，空闲时只等待定时器。
    _routine_task: Task<()>,
    /// 每个 Bot 的开场提示词输入框（由壳层持有，跨重绘保留草稿）。
    bot_prompt_inputs: BTreeMap<String, (Entity<TextareaState>, Subscription)>,
    /// 定时任务表单：名称。
    routine_name_input: Entity<InputState>,
    /// 定时任务表单：提示词。
    routine_prompt_input: Entity<TextareaState>,
    /// 定时任务表单：间隔分钟数。
    routine_interval_input: Entity<InputState>,
    /// 定时任务表单：每日时间（`HH:MM`）。
    routine_time_input: Entity<InputState>,
    /// 定时任务表单：每日时区（留空 = 本地，或 `UTC` / `UTC+08:00`）。
    routine_timezone_input: Entity<InputState>,
    /// 定时任务表单：一次性时间（`YYYY-MM-DD HH:MM`，UTC）。
    routine_at_input: Entity<InputState>,
    /// 正在编辑的定时任务 id（`None` 表示新增）。
    routine_editing: Option<String>,
    /// 定时任务表单当前选择的触发方式。
    routine_schedule_kind: RoutineScheduleKind,
    /// 定时任务表单当前选择的 Agent 预设。
    routine_preset: String,
    /// 定时任务表单当前绑定的 Bot 名称（`None` 表示不绑定）。
    routine_bot: Option<String>,
    /// 定时任务表单 / 持久化的错误提示。
    routine_error: Option<String>,
    /// 定时任务输入框的订阅（保活，输入时触发重绘）。
    _routine_input_subscriptions: Vec<Subscription>,
    /// 分割条拖拽的起点：`(按下属标 X, 按下时的侧栏宽度)`，都是窗口坐标。
    ///
    /// 宽度必须在这里记一份：拖拽过程中 `AppState` 会不断被写成本次拖拽的
    /// 新宽度，若用「当前宽度 + 累计位移」会一路累加漂移。
    sidebar_drag_origin: Option<(f32, f32)>,
    /// 当前路由的插件侧栏宽度初值（用户拖动后失效）。
    sidebar_route_width: SidebarRouteWidth,
    /// 插件中心（启停 / 设置 / 事件分发 / 能力总线）。
    plugin_center: Entity<PluginCenter>,
    /// 已启用插件的页面（按插件 id 缓存，启停时整体重建）。
    plugin_pages: HashMap<String, Entity<PluginPageView>>,
    /// 已启用插件的侧栏内容（与 `plugin_pages` 同步重建，输入框缓存独立）。
    plugin_sidebars: HashMap<String, Entity<PluginSidebarView>>,
    /// 最近一个「有侧栏」的插件路由。
    ///
    /// 切到无侧栏插件时，侧栏会平滑收起；收起动画期间继续渲染上一个插件的
    /// 侧栏，避免面板在宽度还没收完时先闪成一块空白玻璃。
    last_sidebar_plugin: Option<String>,
    /// 全局命令面板（`⌘K`）；只在可见时挂到壳层最上层的覆盖层里。
    command_palette: Entity<CommandPalette>,
    /// 全局消息搜索弹窗（`⌘⇧F`）；关闭渐出期间保持挂载到动画播完。
    search_dialog: Entity<SearchDialog>,
    /// 首次运行引导覆盖层；全新安装未完成时盖在整个壳层之上。
    onboarding: Entity<OnboardingView>,
    /// Icon Rail 的 `...` 插件管理菜单是否展开。
    rail_menu_open: bool,
    /// `...` 菜单的双向显隐动效状态机（渐出播完才卸载）。
    rail_menu_presence: PresenceTransition,
    /// 菜单里当前悬停的插件行：未固定插件的图钉只在悬停行出现。
    rail_menu_hover: Option<String>,
    /// Icon Rail 底部账户弹出卡是否展开（向 Rail 右侧展开）。
    account_menu_open: bool,
    /// 账户弹出卡的双向显隐动效状态机（渐出播完才卸载）。
    account_menu_presence: PresenceTransition,
    /// Icon Rail 底部额度环弹出卡是否展开（向 Rail 右侧展开）。
    plan_ring_open: bool,
    /// 额度环弹出卡的双向显隐动效状态机（渐出播完才卸载）。
    plan_ring_presence: PresenceTransition,
    /// 悬停 350ms 后的轻量预览卡开关与过渡。
    plan_ring_hover_open: bool,
    plan_ring_hover_presence: PresenceTransition,
    /// 悬停防抖 / 关闭定时器任务。
    plan_ring_hover_task: Option<Task<()>>,
    /// 后台并行拉取的 Codex / Antigravity 实时云端配额快照。
    vendor_quotas: vendor_quota::VendorQuotaSnapshot,
    /// 是否正在后台拉取云端配额（避免并发重复请求）。
    vendor_quota_fetching: bool,
    /// 后台配额拉取任务（drop 即取消）。
    _vendor_quota_task: Option<Task<()>>,
    /// 侧栏导航自定义菜单是否展开。
    nav_customize_open: bool,
    /// 导航自定义菜单的双向显隐动效状态机（渐出播完才卸载）。
    nav_customize_presence: PresenceTransition,
    /// 侧栏 Bot 分组弹层（新建 / 重命名对话框或操作菜单）。
    bot_overlay: BotOverlay,
    /// Bot 分组弹层的双向显隐动效状态机（渐出播完才卸载）。
    bot_overlay_presence: PresenceTransition,
    /// Bot 分组名称输入框（跨重绘保留草稿）。
    bot_group_input: Entity<InputState>,
    /// Bot 分组对话框的校验错误。
    bot_group_error: Option<String>,
    /// Bot 分组名称输入框的订阅（保活，输入时触发重绘）。
    _bot_group_input_subscription: Subscription,
    /// 拖拽排序当前命中的插入位置（未拖拽时为 `None`）。
    rail_drop_target: Option<icon_rail::RailDropTarget>,
    /// 跨帧复用的窗口拖动状态，避免重绘时拖动标志被重置。
    drag_state: Rc<Cell<bool>>,
    focus_handle: FocusHandle,
    _app_state_observation: Subscription,
    _settings_search_observation: Subscription,
    _appearance_observation: Subscription,
    _plugin_observation: Subscription,
}

impl ShellView {
    /// 构造壳层视图，并把键盘焦点交给它，保证 `Cmd+B` 立即生效。
    pub fn new(app_state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let app_state_observation = cx.observe(&app_state, |_, _, cx| cx.notify());
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        // 启动时的侧栏宽度直接到位，不播“开机自展开”动画。
        let (initial_collapsed, initial_width) = {
            let state = app_state.read(cx);
            (state.sidebar_collapsed(), state.sidebar_width())
        };
        let mcp_probe_hub = cx.new(|_| McpProbeHub::new());
        let sidebar_motion = InterruptibleTransition::new(
            if initial_collapsed {
                0.0
            } else {
                initial_width
            },
            DURATION_SPATIAL,
        );
        let initial_sidebar_nav = app_state.read(cx).config_snapshot().sidebar_nav;
        let initial_nav = (
            initial_sidebar_nav.bots_expanded,
            initial_sidebar_nav.projects_expanded,
        );
        let bots_presence = PresenceTransition::new(initial_nav.0, DURATION_STANDARD);
        let projects_presence = PresenceTransition::new(initial_nav.1, DURATION_STANDARD);

        // 插件中心必须先于设置页与命令面板构造：设置页的「插件」分组、
        // Icon Rail 的动态入口与 `⌘K` 的插件命令都要读它的快照。
        let plugin_center = {
            let app_state = app_state.clone();
            cx.new(|cx| PluginCenter::new(app_state, cx))
        };
        // MCP 桥先于工作台与引擎启动：Composer 胶囊、工具卡反查都共享这一份。
        let mcp_bridge = {
            let bus = plugin_center.read(cx).host().bus().clone();
            match McpBridge::start(bus) {
                Ok(bridge) => {
                    tracing::info!(endpoint = %bridge.endpoint(), "MCP 桥已启动");
                    Some(Arc::new(bridge))
                }
                Err(error) => {
                    tracing::warn!(%error, "MCP 桥启动失败，Agent 将不会自动获得插件工具");
                    None
                }
            }
        };
        plugin_center.update(cx, |center, cx| {
            center.set_mcp_bridge(mcp_bridge.clone(), cx);
        });

        // 启动默认页：排序第一的已启用插件；一个插件都没启用时落到插件中心。
        let start_route = {
            let summaries = plugin_center.read(cx).enabled_summaries(cx);
            start_route_for(&summaries)
        };

        // 设置侧栏搜索框：输入即过滤，`Esc` 由侧栏负责清空。
        let settings_search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索设置"));
        let settings_search_observation =
            cx.subscribe(&settings_search, |_, _, _: &InputEvent, cx| cx.notify());

        // Bot 分组名称输入框：挂在壳层上，跨弹层动画 / 重绘保留草稿。
        let bot_group_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(format!("分组名称（最多 {BOT_GROUP_NAME_MAX_CHARS} 字）"))
        });
        let bot_group_input_subscription =
            cx.subscribe(&bot_group_input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });

        // 总览会话看板搜索框：实体挂在壳层上，切换路由 / 重绘后保留查询词。
        let board_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索标题、工作区或 Agent"));
        let board_search_subscription =
            cx.subscribe(&board_search_input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });

        // 定时任务表单输入：实体挂在壳层上，跨路由切换保留未提交的草稿。
        let routine_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("名称（留空时取提示词首行）"));
        let routine_prompt_input =
            cx.new(|cx| TextareaState::new(window, cx).placeholder("运行时发送的提示词"));
        let routine_interval_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("60（5–720 分钟）"));
        let routine_time_input = cx.new(|cx| InputState::new(window, cx).placeholder("09:00"));
        let routine_timezone_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("留空=本地 或 UTC+08:00"));
        let routine_at_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("2026-01-02 09:30（UTC）"));
        let mut routine_input_subscriptions = Vec::new();
        for input in [
            &routine_name_input,
            &routine_interval_input,
            &routine_time_input,
            &routine_timezone_input,
            &routine_at_input,
        ] {
            routine_input_subscriptions.push(cx.subscribe(
                input,
                |_, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                },
            ));
        }
        routine_input_subscriptions.push(cx.subscribe(
            &routine_prompt_input,
            |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        ));
        let routines = {
            let config_root = app_state.read(cx).config_root();
            RoutineStore::new(config_root).load()
        };
        // 用量页的月度预算输入：实体挂在壳层上，切路由后仍保留未提交的草稿。
        let usage_budget_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("月度预算（token，如 5000000；留空清除）")
        });
        let usage_budget_input_subscription =
            cx.subscribe(&usage_budget_input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
        let bot_prompt_inputs = initial_sidebar_nav
            .bots
            .iter()
            .map(|name| {
                let initial = initial_sidebar_nav.bot_starter_prompt(name).to_string();
                (
                    name.clone(),
                    make_bot_prompt_input(name.clone(), initial, window, cx),
                )
            })
            .collect();
        let routine_task = cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor()
                .timer(routines_scheduler::ROUTINE_TICK_INTERVAL)
                .await;
            let alive = this.update_in(cx, |shell, window, cx| {
                shell.tick_routines(window, cx);
            });
            if alive.is_err() {
                break;
            }
        });

        // 「跟随系统」时系统外观一变就要重建整套主题：不限外观页，否则停留在
        // 其他页面时侧栏 / 主卡片会继续用旧的一套明暗色板。
        let appearance_observer = cx.weak_entity();
        let appearance_observation = window.observe_window_appearance(move |_, cx| {
            let _ = appearance_observer.update(cx, |shell, cx| {
                let appearance = shell.app_state.read(cx).appearance().clone();
                if appearance.mode != ThemeMode::System {
                    return;
                }
                crate::theme_bridge::apply_component_theme(&appearance, cx);
                cx.notify();
            });
        });

        // 布局页拖动「侧栏宽度」滑块：直接把侧栏拉到该宽度（不播过渡动画），
        // 同时写 `AppState`（防抖落盘）。滑块本身是连续拖动，插值反而会拖尾。
        let set_sidebar_width: SidebarWidthHandler = {
            let shell = cx.weak_entity();
            Rc::new(move |width, _window, cx| {
                let _ = shell.update(cx, |this, cx| {
                    this.apply_sidebar_width(width, cx);
                });
            })
        };

        // 「打开插件页面」：插件中心的插件卡片与插件设置页都要跳回 Icon Rail 页面。
        let open_plugin_page: crate::plugins::pages::OpenPluginPage = {
            let shell = cx.weak_entity();
            Rc::new(move |plugin_id, _window, cx| {
                let _ = shell.update(cx, |this, cx| {
                    this.navigate_to(ShellRoute::Plugin(plugin_id.to_string()), cx);
                });
            })
        };
        let plugin_center_for_settings = plugin_center.clone();
        let settings_view = {
            let app_state = app_state.clone();
            cx.new(|cx| {
                SettingsView::new(
                    app_state,
                    plugin_center_for_settings,
                    set_sidebar_width,
                    window,
                    cx,
                )
            })
        };

        // 「打开插件设置」：插件中心的「设置」按钮直接跳到设置页里该插件的
        // 配置子页（插件管理已经不在设置里，但专属配置页仍然是设置页的子页）。
        let open_plugin_settings: crate::plugins::pages::OpenPluginSettings = {
            let shell = cx.weak_entity();
            Rc::new(move |plugin_id, _window, cx| {
                let _ = shell.update(cx, |this, cx| {
                    let name = this
                        .plugin_center
                        .read(cx)
                        .host()
                        .plugin(plugin_id)
                        .map(|plugin| plugin.manifest.name.clone())
                        .unwrap_or_else(|| plugin_id.to_string());
                    this.open_settings_entry(
                        SettingsEntry::PluginSettings {
                            id: plugin_id.to_string(),
                            name,
                        },
                        cx,
                    );
                });
            })
        };
        let plugin_hub_view = {
            let app_state = app_state.clone();
            let center = plugin_center.clone();
            let on_open_page = open_plugin_page.clone();
            let on_open_settings = open_plugin_settings.clone();
            cx.new(|cx| {
                PluginHubView::new(
                    app_state,
                    center,
                    on_open_page,
                    on_open_settings,
                    window,
                    cx,
                )
            })
        };

        let workbench_view = {
            let app_state = app_state.clone();
            let bridge = mcp_bridge.clone();
            cx.new(|cx| WorkbenchView::new(app_state, bridge, window, cx))
        };
        let workbench_sidebar = {
            let workbench = workbench_view.clone();
            cx.new(|cx| WorkbenchSidebar::new(workbench, cx))
        };
        let workspace_hover = workbench_view.read(cx).workspace_hover.clone();
        let workspace_hover_observation = cx.observe(&workspace_hover, |_, _, cx| cx.notify());
        // 工作台视图已打开（或创建）工作台数据库，此时读累计用量快照与徽标。
        let (usage, usage_badge) = {
            let config_root = app_state.read(cx).config_root();
            let snapshot = read_usage_snapshot(&config_root);
            let badge = if snapshot.error.is_none() {
                format_usage_badge(snapshot.all_time.total())
            } else {
                None
            };
            (snapshot, badge)
        };

        // 命令面板只负责「显示 / 搜索 / 高亮」，执行与收尾都交回壳层：
        // 面板因此不依赖路由、托盘与服务层，单测也不需要启动窗口。
        let palette_target = cx.weak_entity();
        let on_run: CommandRunner = {
            let target = palette_target.clone();
            Rc::new(move |id, window, cx| {
                let _ = target.update(cx, |shell, cx| shell.run_command(id, window, cx));
            })
        };
        let on_dismissed: PaletteDismissed = Rc::new(move |window, cx| {
            let _ = palette_target.update(cx, |shell, cx| {
                let focus_handle = shell.focus_handle.clone();
                window.focus(&focus_handle, cx);
            });
        });
        // `⌘K` 的插件命令目录：每次打开面板时现取，插件启停后无需手动刷新。
        let plugin_commands: PluginCommandSource = {
            let center = plugin_center.clone();
            Rc::new(move |cx: &App| {
                let summaries = center.read(cx).enabled_summaries(cx);
                crate::shell::plugin_commands(&summaries)
            })
        };
        let command_palette = {
            let app_state = app_state.clone();
            cx.new(|cx| {
                CommandPalette::new(app_state, plugin_commands, on_run, on_dismissed, window, cx)
            })
        };

        // 全局消息搜索弹窗：检索与展示在弹窗内完成，打开命中后交回壳层
        // 解析所属工作区并跳进对应会话（与总览看板「继续」同一条路径）。
        let search_target = cx.weak_entity();
        let on_search_open: SearchOpenHandler = {
            let target = search_target.clone();
            Rc::new(move |hit: MessageHit, window, cx| {
                let _ = target.update(cx, |shell, cx| shell.open_search_hit(hit, window, cx));
            })
        };
        let on_search_dismissed: SearchDismissed = Rc::new(move |window, cx| {
            let _ = search_target.update(cx, |shell, cx| {
                let focus_handle = shell.focus_handle.clone();
                window.focus(&focus_handle, cx);
            });
        });
        let search_dialog = {
            let app_state = app_state.clone();
            cx.new(|cx| {
                SearchDialog::new(app_state, on_search_open, on_search_dismissed, window, cx)
            })
        };

        // 首次运行引导：显隐由配置 `onboarding.should_show()` 决定；关闭后
        // 把焦点还给壳层根容器，键盘快捷键继续生效。
        let onboarding_target = cx.weak_entity();
        let on_onboarding_dismissed: OnboardingDismissed = Rc::new(move |window, cx| {
            let _ = onboarding_target.update(cx, |shell, cx| {
                window.focus(&shell.focus_handle, cx);
            });
        });
        let onboarding = {
            let app_state = app_state.clone();
            cx.new(|cx| OnboardingView::new(app_state, on_onboarding_dismissed, cx))
        };

        let plugin_observation = cx.observe(&plugin_center, |this, _, cx| {
            this.sync_plugin_pages(cx);
            cx.notify();
        });

        let (initial_split_open, initial_split_ratio) = app_state.read(cx).workbench().split();
        let mut shell = Self {
            app_state,
            route: start_route.clone(),
            history: vec![start_route],
            history_index: 0,
            settings_search,
            settings_view,
            plugin_hub_view,
            workbench_view,
            workspace_hover,
            _workspace_hover_observation: workspace_hover_observation,
            workbench_split: SplitPaneState::restore(initial_split_open, initial_split_ratio),
            workbench_secondary: None,
            split_extent: Rc::new(Cell::new(0.0)),
            workbench_sidebar,
            plugin_center,
            mcp_bridge,
            mcp_probe_hub,
            plugin_pages: HashMap::new(),
            plugin_sidebars: HashMap::new(),
            last_sidebar_plugin: None,
            command_palette,
            search_dialog,
            onboarding,
            rail_menu_open: false,
            rail_menu_presence: PresenceTransition::new(false, DURATION_STANDARD),
            rail_menu_hover: None,
            account_menu_open: false,
            account_menu_presence: PresenceTransition::new(false, DURATION_STANDARD),
            plan_ring_open: false,
            plan_ring_presence: PresenceTransition::new(false, DURATION_STANDARD),
            plan_ring_hover_open: false,
            plan_ring_hover_presence: PresenceTransition::new(false, DURATION_STANDARD),
            plan_ring_hover_task: None,
            vendor_quotas: vendor_quota::VendorQuotaSnapshot::default(),
            vendor_quota_fetching: false,
            _vendor_quota_task: None,
            nav_customize_open: false,
            nav_customize_presence: PresenceTransition::new(false, DURATION_STANDARD),
            bot_overlay: BotOverlay::None,
            bot_overlay_presence: PresenceTransition::new(false, DURATION_STANDARD),
            bot_group_input,
            bot_group_error: None,
            _bot_group_input_subscription: bot_group_input_subscription,
            rail_drop_target: None,
            sidebar_motion,
            sidebar_peek_open: false,
            bots_presence,
            projects_presence,
            generations: MotionGenerations::default(),
            usage,
            usage_badge,
            usage_budget_input,
            usage_budget_error: None,
            usage_show_remaining: false,
            _usage_budget_input_subscription: usage_budget_input_subscription,
            artifacts: ArtifactsData::default(),
            artifacts_preview: None,
            session_board: SessionBoardData::default(),
            overview_workspace: None,
            overview_session: None,
            board_search_input,
            _board_search_subscription: board_search_subscription,
            board_status_filter: BoardStatusFilter::All,
            board_sort: BoardSort::Recent,
            board_workspace_filter: None,
            routines,
            routine_tick: 1,
            _routine_task: routine_task,
            bot_prompt_inputs,
            routine_name_input,
            routine_prompt_input,
            routine_interval_input,
            routine_time_input,
            routine_timezone_input,
            routine_at_input,
            routine_editing: None,
            routine_schedule_kind: RoutineScheduleKind::Every,
            routine_preset: DEFAULT_BOT_AGENT_PRESET.to_string(),
            routine_bot: None,
            routine_error: None,
            _routine_input_subscriptions: routine_input_subscriptions,
            sidebar_drag_origin: None,
            sidebar_route_width: SidebarRouteWidth::default(),
            drag_state: Rc::new(Cell::new(false)),
            focus_handle,
            _app_state_observation: app_state_observation,
            _settings_search_observation: settings_search_observation,
            _appearance_observation: appearance_observation,
            _plugin_observation: plugin_observation,
        };
        shell.sync_plugin_pages(cx);
        // 主窗格顶栏的分屏开关：壳层持有分屏状态与次窗格实体。
        let weak_shell = cx.weak_entity();
        let split_toggle: SplitToggleHandler = Rc::new(move |window, cx| {
            let _ = weak_shell.update(cx, |shell, cx| shell.toggle_workbench_split(window, cx));
        });
        let weak_shell_activate = cx.weak_entity();
        let on_activate = Rc::new(move |cx: &mut App| {
            let weak_shell = weak_shell_activate.clone();
            // 延后到当前 update 栈帧退出后执行，避免壳层同步调 `select_session` 时重入更新 `ShellView`。
            cx.defer(move |cx| {
                let _ = weak_shell.update(cx, |shell, cx| {
                    if shell.route != ShellRoute::Workbench {
                        shell.navigate_to(ShellRoute::Workbench, cx);
                    }
                });
            });
        });
        shell.workbench_view.update(cx, |view, _| {
            view.set_split_toggle(split_toggle);
            view.set_on_activate(on_activate);
        });
        if initial_split_open {
            shell.ensure_workbench_secondary(window, cx);
            shell.workbench_view.update(cx, |view, cx| {
                view.set_split_open(true);
                cx.notify();
            });
        }
        shell.refresh_overview_if_visible(cx);
        shell.refresh_vendor_quotas(cx);
        shell
    }

    /// 供设置页「MCP 服务器」子页读取 / 发起连接测试的状态中心。
    pub fn mcp_probe_hub(&self) -> Entity<McpProbeHub> {
        self.mcp_probe_hub.clone()
    }

    /// 供 `main.rs` 在窗口创建后聚焦壳层。
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    /// 通知设置快照（托盘「发送测试通知」需要它）。
    pub fn notification_settings(&self, cx: &App) -> NotificationSettings {
        self.app_state.read(cx).notification_settings()
    }

    /// 外部入口（托盘菜单 / 快捷键）跳转到指定设置页。
    ///
    /// 与侧栏点击走同一条路由逻辑，但允许在非设置路由时直接指定分组。
    pub fn open_settings_entry(&mut self, entry: SettingsEntry, cx: &mut Context<Self>) {
        self.settings_view
            .update(cx, |view, cx| view.set_entry(entry, cx));
        self.navigate_to(ShellRoute::Settings, cx);
        cx.notify();
    }

    /// 打开「设置 → Agents」：`SettingsView::set_entry` 会在进入时触发一次真实
    /// PATH 检测，命令面板与侧栏共享同一条路由。
    fn open_agents_settings(&mut self, cx: &mut Context<Self>) {
        self.open_settings_entry(SettingsEntry::Agents, cx);
    }

    /// 关闭主窗口时是否应该隐藏到托盘（与红点关闭同一套判定）。
    ///
    /// `⌘W` / 菜单栏「关闭窗口」走全局 Action 处理器，拿不到 `AppState`，
    /// 因此由壳层转出一个只读快照：托盘开关 + 关闭时驻留配置。
    pub fn hides_on_close(&self, cx: &App) -> bool {
        let state = self.app_state.read(cx);
        state.tray_enabled() && state.close_to_tray()
    }

    /// 退出前的最终落盘。
    pub fn save_now(&self, cx: &mut App) -> Result<(), ConfigError> {
        self.app_state.read(cx).save_now()
    }

    /// 退出前回收全部插件：sidecar 的进程组、WASM 实例与能力总线一起停掉，
    /// 不允许任何插件进程活过宿主。
    pub fn shutdown_plugins(&self, cx: &mut App) {
        self.plugin_center
            .update(cx, |center, cx| center.stop_all(cx));
        if let Some(bridge) = &self.mcp_bridge {
            bridge.shutdown();
        }
    }

    /// 退出前回收工作台的全部 PTY：工作台实体不一定在主窗口销毁前析构，
    /// 显式收一次才能保证不留下孤儿 shell / 前台作业。
    pub fn shutdown_workbench_terminals(&self, cx: &mut App) {
        self.workbench_view.update(cx, |view, _| {
            // ACP 子进程和 PTY 一起收：任一漏掉都会在退出后留下孤儿。
            view.shutdown_engine();
            view.shutdown_terminals();
        });
        if let Some(secondary) = &self.workbench_secondary {
            secondary.update(cx, |view, _| {
                view.shutdown_engine();
                view.shutdown_terminals();
            });
        }
    }

    /// 按需创建紧凑次窗格（启动恢复与首次打开分屏共用）。
    fn ensure_workbench_secondary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workbench_secondary.is_some() {
            return;
        }
        let app_state = self.app_state.clone();
        let bridge = self.mcp_bridge.clone();
        let weak_shell = cx.weak_entity();
        let split_close: SplitToggleHandler = Rc::new(move |_window, cx| {
            let _ = weak_shell.update(cx, |shell, cx| shell.close_workbench_split(cx));
        });
        let secondary = cx.new(|cx| {
            let mut view = WorkbenchView::new_compact(app_state, bridge, window, cx);
            view.set_split_close(split_close);
            view
        });
        self.workbench_secondary = Some(secondary);
    }

    /// 把当前分屏开关与比例写回 `AppState`（防抖落盘）。
    fn persist_workbench_split(&mut self, cx: &mut Context<Self>) {
        let split = self.workbench_split.clone();
        self.app_state.update(cx, |state, cx| {
            let mut settings = state.workbench().clone();
            if split.write_to(&mut settings) {
                state.set_workbench(settings, cx);
            }
        });
    }

    /// 切换工作台双栏分屏：打开时按需创建紧凑次窗格，关闭时释放它。
    fn toggle_workbench_split(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.workbench_split.toggle() {
            self.close_workbench_split(cx);
            return;
        }
        self.ensure_workbench_secondary(window, cx);
        self.workbench_view.update(cx, |view, cx| {
            view.set_split_open(true);
            cx.notify();
        });
        self.persist_workbench_split(cx);
        cx.notify();
    }

    /// 关闭分屏：释放次窗格（引擎与终端随实体析构回收），回到单窗格。
    fn close_workbench_split(&mut self, cx: &mut Context<Self>) {
        self.workbench_split.close();
        self.workbench_secondary = None;
        self.workbench_view.update(cx, |view, cx| {
            view.set_split_open(false);
            cx.notify();
        });
        self.persist_workbench_split(cx);
        cx.notify();
    }

    /// 分屏分隔条按下：记录拖拽起点。
    ///
    /// 这里不调用 `cx.notify()`：GPUI 要等指针移动超过 2px 才把拖拽标记为 active，
    /// 按下后的重绘若在阈值前发生，不能把刚记下的起点清掉。
    fn begin_split_drag(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        if !self.workbench_split.is_open() {
            return;
        }
        self.workbench_split.begin_drag(event.position.x.as_f32());
    }

    /// 分屏分隔条拖拽：按容器宽度换算比例。
    fn drag_split_divider(
        &mut self,
        event: &DragMoveEvent<SplitDividerDragHandle>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let extent = self.split_extent.get();
        if self
            .workbench_split
            .drag_to(event.event.position.x.as_f32(), extent)
        {
            cx.notify();
        }
    }

    /// 松手（含在窗口外松手）：结束分屏拖拽，清掉起点与高亮。
    fn end_split_drag(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workbench_split.is_dragging() {
            self.workbench_split.end_drag();
            self.persist_workbench_split(cx);
            cx.notify();
        }
    }

    /// 已启用插件的快照（Icon Rail / 侧栏 / 命令面板共用一份顺序）。
    pub fn plugin_summaries(&self, cx: &App) -> Vec<PluginSummary> {
        self.plugin_center.read(cx).enabled_summaries(cx)
    }

    /// 渲染 `...` 浮层菜单（遮罩 + 面板），只负责摆位与动效。
    ///
    /// 面板紧贴 Icon Rail 右侧浮出；遮罩是整窗透明命中层，点外部即关闭，
    /// 并 `occlude` 阻断背后交互。渐入时面板从左侧 6px 滑入，渐出反向。
    fn render_rail_menu(
        &self,
        rows: Vec<rail_menu::RailMenuRow>,
        progress: f32,
        on_scrim: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
        handlers: RailMenuHandlers,
    ) -> AnyElement {
        let origin = rail_menu::menu_origin();
        let scrim = div()
            .id("rail-menu-scrim")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .on_mouse_down(MouseButton::Left, on_scrim);
        let panel = div()
            .id("rail-menu-panel")
            .absolute()
            .left(origin.x - presence_offset(progress))
            .top(origin.y)
            .opacity(presence_opacity(progress))
            .child(rail_menu::RailPluginMenu {
                rows,
                hovered: self.rail_menu_hover.clone(),
                on_open: handlers.on_open,
                on_toggle_pin: handlers.on_toggle_pin,
                on_hover_row: handlers.on_hover_row,
            });
        div()
            .id("rail-menu-layer")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .child(scrim)
            .child(panel)
            .into_any_element()
    }

    /// `...` 菜单：展开 / 收起。
    fn toggle_rail_menu(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.rail_menu_open = !self.rail_menu_open;
        if self.rail_menu_open {
            self.account_menu_open = false;
            self.plan_ring_open = false;
        } else {
            self.rail_menu_hover = None;
        }
        cx.notify();
    }

    /// 账户弹出卡：展开 / 收起（向 Icon Rail 右侧展开）。
    fn toggle_account_menu(
        &mut self,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.account_menu_open = !self.account_menu_open;
        if self.account_menu_open {
            self.rail_menu_open = false;
            self.rail_menu_hover = None;
            self.plan_ring_open = false;
        }
        cx.notify();
    }

    /// 后台并行拉取全部 Kettu 对齐的云厂商实时配额（不阻塞 UI 线程）。
    fn refresh_vendor_quotas(&mut self, cx: &mut Context<Self>) {
        if self.vendor_quota_fetching {
            return;
        }
        self.vendor_quota_fetching = true;
        let bg = cx.background_executor().clone();
        self._vendor_quota_task = Some(cx.spawn(async move |this, cx| {
            let snapshot = bg
                .spawn(async move { vendor_quota::fetch_all_vendor_quotas() })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.vendor_quotas.merge_from(snapshot);
                view.vendor_quota_fetching = false;
                let summaries: Vec<workbench::light_model::QuotaChipSummary> = view
                    .vendor_quotas
                    .cards()
                    .iter()
                    .filter_map(|card| {
                        let w = card.windows.first()?;
                        Some(workbench::light_model::QuotaChipSummary {
                            card_id: card.id.clone(),
                            card_title: card.title.clone(),
                            window_label: w.label.clone(),
                            used_percent: w.used_percent,
                        })
                    })
                    .collect();
                view.workbench_view.update(cx, |wb, _| {
                    wb.set_vendor_quota_summaries(summaries);
                });
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// 悬停进入 / 离开额度环：350ms 延迟展开预览卡，120ms 延迟收起（对齐 Kettu `plan-ring.tsx`）。
    fn on_plan_ring_hover(&mut self, hovered: bool, _window: &mut Window, cx: &mut Context<Self>) {
        if self.plan_ring_open {
            self.plan_ring_hover_open = false;
            self.plan_ring_hover_task = None;
            return;
        }
        let delay = if hovered {
            Duration::from_millis(350)
        } else {
            Duration::from_millis(120)
        };
        let target = hovered;
        let bg = cx.background_executor().clone();
        self.plan_ring_hover_task = Some(cx.spawn(async move |this, cx| {
            bg.timer(delay).await;
            let _ = this.update(cx, |view, cx| {
                if !view.plan_ring_open && view.plan_ring_hover_open != target {
                    view.plan_ring_hover_open = target;
                    cx.notify();
                }
            });
        }));
    }

    /// 额度环弹出卡：展开 / 收起（展开时抑制悬停预览并刷新本地用量 + 触发云端配额拉取）。
    fn toggle_plan_ring(&mut self, _: &ClickEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.plan_ring_open = !self.plan_ring_open;
        if self.plan_ring_open {
            self.rail_menu_open = false;
            self.rail_menu_hover = None;
            self.account_menu_open = false;
            self.plan_ring_hover_open = false;
            self.plan_ring_hover_task = None;
            let config_root = self.app_state.read(cx).config_root();
            self.usage = read_usage_snapshot(&config_root);
            if self.usage.error.is_none() {
                self.usage_badge = format_usage_badge(self.usage.all_time.total());
            }
            self.refresh_vendor_quotas(cx);
        }
        cx.notify();
    }

    /// 关闭额度环弹出卡。
    fn close_plan_ring(&mut self, cx: &mut Context<Self>) {
        if !self.plan_ring_open {
            return;
        }
        self.plan_ring_open = false;
        cx.notify();
    }

    /// 点外部遮罩关闭额度环弹出卡。
    fn on_plan_ring_scrim(
        &mut self,
        _: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_plan_ring(cx);
    }

    /// 计算同心双环参数：优先使用 Codex / Antigravity 真实云端配额，否则回落到本地 SQLite 用量与月度预算。
    fn build_plan_ring_props(&self, cx: &App) -> icon_rail::PlanRingProps {
        let is_dark = cx.theme().mode.is_dark();
        if let Some((_card, windows)) = self.vendor_quotas.primary_ring_card() {
            let outer_used = windows.first().map(|w| w.used_percent).unwrap_or(0.0);
            let inner_used = windows.get(1).map(|w| w.used_percent).unwrap_or(0.0);
            return icon_rail::PlanRingProps {
                outer_share: (outer_used / 100.0).clamp(0.0, 1.0),
                inner_share: (inner_used / 100.0).clamp(0.0, 1.0),
                outer_color: vendor_quota::limit_color(outer_used, is_dark),
                inner_color: vendor_quota::limit_color(inner_used, is_dark),
            };
        }
        let budget = self
            .app_state
            .read(cx)
            .config_snapshot()
            .usage
            .monthly_budget()
            .filter(|v| *v > 0);
        let month_total = self.usage.month_to_date.total().max(0);
        let week_total = self.usage.last_7_days.total().max(0);
        let today_total = self.usage.today.total().max(0);
        match budget {
            Some(limit) => {
                let outer_pct = (month_total as f32 / limit as f32 * 100.0).clamp(0.0, 100.0);
                let inner_pct = (week_total as f32 / limit as f32 * 100.0).clamp(0.0, 100.0);
                icon_rail::PlanRingProps {
                    outer_share: outer_pct / 100.0,
                    inner_share: inner_pct / 100.0,
                    outer_color: vendor_quota::limit_color(outer_pct, is_dark),
                    inner_color: vendor_quota::limit_color(inner_pct, is_dark),
                }
            }
            None => {
                let outer = if month_total > 0 {
                    (week_total as f32 / month_total as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let inner = if week_total > 0 {
                    (today_total as f32 / week_total as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let ok_color = vendor_quota::limit_color(0.0, is_dark);
                icon_rail::PlanRingProps {
                    outer_share: outer,
                    inner_share: inner,
                    outer_color: ok_color,
                    inner_color: ok_color,
                }
            }
        }
    }

    /// 渲染单个厂商配额卡（对齐 Kettu `plan-limit-card.tsx`）。
    fn render_vendor_quota_card(
        card: &vendor_quota::VendorQuotaCard,
        card_bg: Hsla,
        track_color: Hsla,
        is_dark: bool,
        theme: &gpui_kit::component::Theme,
    ) -> AnyElement {
        let windows_for_ring: Vec<&vendor_quota::QuotaWindow> = if card.windows.len() <= 2 {
            card.windows.iter().collect()
        } else {
            let scope = card
                .windows
                .iter()
                .find(|w| w.used_percent > 0.5 && w.scope.is_some())
                .or_else(|| card.windows.first())
                .and_then(|w| w.scope.as_deref());
            card.windows
                .iter()
                .filter(|w| w.scope.as_deref() == scope)
                .take(2)
                .collect()
        };
        let outer_used = windows_for_ring
            .first()
            .map(|w| w.used_percent)
            .unwrap_or(0.0);
        let inner_used = windows_for_ring
            .get(1)
            .map(|w| w.used_percent)
            .unwrap_or(0.0);
        let ring_props = icon_rail::PlanRingProps {
            outer_share: (outer_used / 100.0).clamp(0.0, 1.0),
            inner_share: (inner_used / 100.0).clamp(0.0, 1.0),
            outer_color: vendor_quota::limit_color(outer_used, is_dark),
            inner_color: vendor_quota::limit_color(inner_used, is_dark),
        };
        let mut el = v_flex()
            .w_full()
            .rounded(px(8.))
            .bg(card_bg)
            .border_1()
            .border_color(theme.border.alpha(0.45))
            .p(px(10.))
            .gap(px(8.))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(10.))
                    .child(icon_rail::render_plan_rings(
                        &ring_props,
                        32.0,
                        3.0,
                        1.8,
                        track_color,
                    ))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                                    .text_color(theme.foreground)
                                    .child(card.title.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(theme.muted_foreground)
                                    .child(card.subtitle.clone()),
                            ),
                    ),
            );
        if let Some(err) = card.error.as_deref().filter(|_| !card.has_data()) {
            el = el.child(
                div()
                    .text_size(px(11.5))
                    .text_color(theme.danger)
                    .child(err.to_string()),
            );
        } else {
            if !card.windows.is_empty() {
                let mut rows = v_flex().w_full().gap(px(6.));
                for win in &card.windows {
                    let color = vendor_quota::limit_color(win.used_percent, is_dark);
                    let title = match win.scope.as_deref() {
                        Some(scope) if card.windows.len() > 2 => format!("{scope} · {}", win.label),
                        _ => win.label.clone(),
                    };
                    let pct_text = format!("{:.0}% 已用", win.used_percent);
                    let meta = match (win.amount_hint.as_deref(), win.reset_hint.as_deref()) {
                        (Some(amt), Some(hint)) => Some(format!("{amt} · 重置：{hint}")),
                        (Some(amt), None) => Some(amt.to_string()),
                        (None, Some(hint)) => Some(format!("重置：{hint}")),
                        (None, None) => None,
                    };
                    rows = rows.child(
                        v_flex()
                            .w_full()
                            .gap(px(3.))
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(11.5))
                                            .text_color(theme.muted_foreground)
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                                            .text_color(if win.used_percent >= 95.0 {
                                                theme.danger
                                            } else if win.used_percent >= 80.0 {
                                                theme.warning
                                            } else {
                                                theme.foreground
                                            })
                                            .child(pct_text),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(px(4.))
                                    .rounded_full()
                                    .bg(track_color)
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative((win.used_percent / 100.0).clamp(0.0, 1.0)))
                                            .rounded_full()
                                            .bg(color),
                                    ),
                            )
                            .when_some(meta, |el, text| {
                                el.child(
                                    div()
                                        .text_size(px(CAPTION_FONT_SIZE))
                                        .text_color(theme.muted_foreground.alpha(0.78))
                                        .child(text),
                                )
                            }),
                    );
                }
                el = el.child(rows);
            }
            if !card.balances.is_empty() {
                let mut bal_rows = v_flex().w_full().gap(px(4.));
                if !card.windows.is_empty() {
                    bal_rows = bal_rows
                        .pt(px(6.))
                        .border_t_1()
                        .border_color(theme.border.alpha(0.4));
                }
                for bal in &card.balances {
                    let val_text = bal.formatted_value();
                    let label_text = match bal.expires_hint.as_deref() {
                        Some(exp) => format!("{}（{exp}过期）", bal.label),
                        None => bal.label.clone(),
                    };
                    bal_rows = bal_rows.child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(theme.muted_foreground)
                                    .child(label_text),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                                    .text_color(theme.foreground)
                                    .child(val_text),
                            ),
                    );
                }
                el = el.child(bal_rows);
            }
        }
        el.into_any_element()
    }

    /// 渲染 350ms 悬停预览卡（对齐 Kettu `plan-ring.tsx` `HoverCardContent`）。
    fn render_plan_ring_hover_layer(
        &self,
        props: &icon_rail::PlanRingProps,
        progress: f32,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let op = presence_opacity(progress);
        let card_bg = surface_elevated(theme);
        let track_color = theme.foreground.alpha(if is_dark { 0.14 } else { 0.09 });
        let body = if let Some((card, _)) = self.vendor_quotas.primary_ring_card() {
            Self::render_vendor_quota_card(card, card_bg, track_color, is_dark, theme)
        } else {
            h_flex()
                .w_full()
                .items_center()
                .gap(px(10.))
                .p(px(10.))
                .child(icon_rail::render_plan_rings(
                    props,
                    28.0,
                    2.6,
                    1.6,
                    track_color,
                ))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight(WEIGHT_MEDIUM))
                                .text_color(theme.foreground)
                                .child("额度与本地用量"),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(theme.muted_foreground)
                                .child(if self.vendor_quota_fetching {
                                    "正在读取云厂商配额…"
                                } else {
                                    "点击查看详情或刷新"
                                }),
                        ),
                )
                .into_any_element()
        };
        div()
            .id("rail-plan-ring-hover-panel")
            .absolute()
            .left(icon_rail::ICON_RAIL_WIDTH + px(8.) - presence_offset(progress))
            .bottom(px(50.))
            .w(px(268.))
            .rounded(px(12.))
            .bg(card_bg)
            .border_1()
            .border_color(theme.border.alpha(0.65))
            .shadow(ui::elevation_popover(is_dark))
            .opacity(op)
            .child(body)
            .into_any_element()
    }

    /// 渲染 Icon Rail 底部向右展开的额度详情卡（对齐 Kettu `sidebar-foot.css` `.kettu-plan-pop`）。
    fn render_plan_ring_layer(
        &self,
        props: &icon_rail::PlanRingProps,
        progress: f32,
        on_scrim: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
        dispatch: SidebarActionHandler,
        shell: WeakEntity<Self>,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let op = presence_opacity(progress);
        let card_bg = surface_elevated(theme);
        let well_bg = theme.muted.alpha(if is_dark { 0.34 } else { 0.45 });
        let track_color = theme.foreground.alpha(if is_dark { 0.14 } else { 0.09 });
        let week_total = self.usage.last_7_days.total().max(0);
        let today_total = self.usage.today.total().max(0);
        let fmt_tok = |n: i64| -> String {
            if n >= 1_000_000 {
                format!("{:.1}M", n as f64 / 1_000_000.0)
            } else if n >= 10_000 {
                format!("{:.1}k", n as f64 / 1_000.0)
            } else {
                n.to_string()
            }
        };
        let open_usage = {
            let shell = shell.clone();
            let dispatch = dispatch.clone();
            Rc::new(move |ev: &ClickEvent, window: &mut Window, cx: &mut App| {
                let _ = shell.update(cx, |this, cx| this.close_plan_ring(cx));
                dispatch(SidebarAction::OpenUsage, ev, window, cx);
            })
        };
        let refresh_shell = shell.clone();
        let fetching = self.vendor_quota_fetching;
        let vendor_cards = self.vendor_quotas.cards();
        let mut well = v_flex().w_full().gap(px(4.));
        if vendor_cards.is_empty() {
            well = well.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(10.))
                    .rounded(px(8.))
                    .bg(card_bg)
                    .border_1()
                    .border_color(theme.border.alpha(0.45))
                    .p(px(10.))
                    .child(icon_rail::render_plan_rings(
                        props,
                        30.0,
                        2.8,
                        1.8,
                        track_color,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child(if fetching {
                                "正在读取云厂商配额…"
                            } else {
                                "未检测到可用的登录态或余额接口"
                            }),
                    ),
            );
        } else {
            for card in vendor_cards {
                well = well.child(Self::render_vendor_quota_card(
                    card,
                    card_bg,
                    track_color,
                    is_dark,
                    theme,
                ));
            }
        }
        // 附带本地 SQLite 真实统计摘要（零估算）。
        well = well.child(
            h_flex()
                .w_full()
                .rounded(px(8.))
                .bg(card_bg)
                .border_1()
                .border_color(theme.border.alpha(0.45))
                .px(px(10.))
                .py(px(8.))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .pr(px(8.))
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme.muted_foreground)
                                .child("本地近 7 天"),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight(WEIGHT_MEDIUM))
                                .text_color(theme.foreground)
                                .child(format!("{} Token", fmt_tok(week_total))),
                        ),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .pl(px(8.))
                        .border_l_1()
                        .border_color(theme.border.alpha(0.45))
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme.muted_foreground)
                                .child("本地今日"),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight(WEIGHT_MEDIUM))
                                .text_color(theme.foreground)
                                .child(format!("{} Token", fmt_tok(today_total))),
                        ),
                ),
        );
        let scrim = div()
            .id("rail-plan-ring-scrim")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .on_mouse_down(MouseButton::Left, on_scrim);
        let card = v_flex()
            .id("rail-plan-ring-card")
            .w(px(296.))
            .p(px(5.))
            .gap(px(4.))
            .rounded(px(12.))
            .bg(card_bg)
            .border_1()
            .border_color(theme.border.alpha(0.65))
            .shadow(ui::elevation_popover(is_dark))
            .opacity(op)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .px(px(8.))
                    .pt(px(5.))
                    .pb(px(3.))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                            .text_color(theme.muted_foreground)
                            .child("配额与本地用量"),
                    )
                    .child(
                        div()
                            .id("rail-plan-ring-refresh")
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(move |s| s.bg(well_bg))
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                let _ = refresh_shell
                                    .update(cx, |this, cx| this.refresh_vendor_quotas(cx));
                            })
                            .text_size(px(11.))
                            .text_color(theme.muted_foreground)
                            .child(if fetching { "刷新中…" } else { "刷新" }),
                    ),
            )
            .child(
                div()
                    .id("rail-plan-ring-well")
                    .w_full()
                    .max_h(px(420.))
                    .overflow_y_scroll()
                    .rounded(px(ui::RADIUS_MD))
                    .bg(well_bg)
                    .p(px(4.))
                    .child(well),
            )
            .child(
                h_flex()
                    .id("rail-plan-ring-open-usage")
                    .w_full()
                    .h(px(30.))
                    .px(px(8.))
                    .rounded(px(8.))
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .hover(move |s| s.bg(well_bg))
                    .on_click(move |ev, window, cx| open_usage(ev, window, cx))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(theme.foreground)
                            .child("打开用量页"),
                    )
                    .child(
                        Icon::new(IconName::ArrowRight)
                            .with_size(px(14.))
                            .text_color(theme.muted_foreground),
                    ),
            );
        let panel = div()
            .id("rail-plan-ring-panel")
            .absolute()
            .left(icon_rail::ICON_RAIL_WIDTH + px(6.) - presence_offset(progress))
            .bottom(px(50.))
            .child(card);
        div()
            .id("rail-plan-ring-layer")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .child(scrim)
            .child(panel)
            .into_any_element()
    }

    /// 关闭账户弹出卡（点外部遮罩 / Esc / 点击菜单项后）。
    fn close_account_menu(&mut self, cx: &mut Context<Self>) {
        if !self.account_menu_open {
            return;
        }
        self.account_menu_open = false;
        cx.notify();
    }

    /// 点外部遮罩关闭账户弹出卡。
    fn on_account_menu_scrim(
        &mut self,
        _: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_account_menu(cx);
    }

    /// 渲染 Icon Rail 底部向右展开的账户弹出卡（对齐 Kettu `activity-bar.css` `.kettu-ab-account-pop`）。
    fn render_account_menu_layer(
        &self,
        display_name: &str,
        progress: f32,
        on_scrim: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
        dispatch: SidebarActionHandler,
        shell: WeakEntity<Self>,
        cx: &App,
    ) -> AnyElement {
        let scrim = div()
            .id("rail-account-menu-scrim")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .on_mouse_down(MouseButton::Left, on_scrim);
        let wrap_close = move |action: SidebarAction| -> ClickHandler {
            let shell = shell.clone();
            let dispatch = dispatch.clone();
            Rc::new(move |ev, window, cx| {
                let _ = shell.update(cx, |this, cx| this.close_account_menu(cx));
                dispatch(action.clone(), ev, window, cx);
            })
        };
        let version_label = format!("v{}", env!("CARGO_PKG_VERSION"));
        let host_subtitle = if cfg!(target_os = "macos") {
            "这台 Mac · 本地模式"
        } else {
            "这台电脑 · 本地模式"
        };
        let card = sidebar::render_account_menu_panel(
            sidebar::AccountMenuProps {
                id_prefix: "kettu-account-menu",
                display_name,
                subtitle: host_subtitle,
                badge: Some(("本地", false)),
                version: &version_label,
                progress,
                on_usage: Some(wrap_close(SidebarAction::OpenUsage)),
                on_updates: Some(wrap_close(SidebarAction::OpenUpdates)),
                on_shortcuts: Some(wrap_close(SidebarAction::OpenShortcuts)),
                on_settings: Some(wrap_close(SidebarAction::OpenSettings)),
            },
            cx.theme(),
        );
        let panel = div()
            .id("rail-account-menu-panel")
            .absolute()
            .left(icon_rail::ICON_RAIL_WIDTH + px(6.) - presence_offset(progress))
            .bottom(px(12.))
            .child(card);
        div()
            .id("rail-account-menu-layer")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .child(scrim)
            .child(panel)
            .into_any_element()
    }

    /// 关闭 `...` 菜单（点外部遮罩 / Esc / 打开插件后）。
    fn close_rail_menu(&mut self, cx: &mut Context<Self>) {
        if !self.rail_menu_open {
            return;
        }
        self.rail_menu_open = false;
        self.rail_menu_hover = None;
        cx.notify();
    }

    /// 点外部遮罩关闭菜单。
    fn on_rail_menu_scrim(
        &mut self,
        _: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_rail_menu(cx);
    }

    /// 关闭侧栏导航自定义菜单（点外部遮罩 / Esc / 路由或侧栏收起）。
    fn close_nav_customize(&mut self, cx: &mut Context<Self>) {
        if !self.nav_customize_open {
            return;
        }
        self.nav_customize_open = false;
        cx.notify();
    }

    /// 点外部遮罩关闭导航自定义菜单。
    fn on_nav_customize_scrim(
        &mut self,
        _: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_nav_customize(cx);
    }

    /// 打开 Bot 分组对话框（新建或重命名），写入初始名称并清掉旧错误。
    fn open_bot_group_dialog(
        &mut self,
        overlay: BotOverlay,
        initial: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let select_all = matches!(overlay, BotOverlay::RenameGroup { .. });
        self.bot_overlay = overlay;
        self.bot_group_error = None;
        self.bot_group_input.update(cx, |input, cx| {
            input.set_value(initial, window, cx);
            if select_all {
                input.select_all(window, cx);
            }
        });
        let handle = self.bot_group_input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    /// 关闭 Bot 分组弹层（对话框 / 菜单）。
    fn close_bot_overlay(&mut self, cx: &mut Context<Self>) {
        if self.bot_overlay == BotOverlay::None && self.bot_group_error.is_none() {
            return;
        }
        self.bot_overlay = BotOverlay::None;
        self.bot_group_error = None;
        cx.notify();
    }

    /// 点外部遮罩关闭 Bot 分组弹层。
    fn on_bot_overlay_scrim(
        &mut self,
        _: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_bot_overlay(cx);
    }

    /// 对话框里按 Enter 提交。
    fn on_bot_group_enter(&mut self, _: &Enter, _window: &mut Window, cx: &mut Context<Self>) {
        if matches!(
            self.bot_overlay,
            BotOverlay::CreateGroup { .. } | BotOverlay::RenameGroup { .. }
        ) {
            self.submit_bot_group_dialog(cx);
        }
    }

    /// 提交 Bot 分组对话框：校验名称后新建或重命名，失败时在对话框内保留草稿与原因。
    fn submit_bot_group_dialog(&mut self, cx: &mut Context<Self>) {
        let target = match &self.bot_overlay {
            overlay @ (BotOverlay::CreateGroup { .. } | BotOverlay::RenameGroup { .. }) => {
                overlay.clone()
            }
            _ => return,
        };
        let raw = self.bot_group_input.read(cx).value().to_string();
        let name = raw.trim();
        if name.is_empty() {
            self.bot_group_error = Some("分组名称不能为空".to_string());
            cx.notify();
            return;
        }
        if name.chars().count() > BOT_GROUP_NAME_MAX_CHARS {
            self.bot_group_error = Some(format!(
                "分组名称不能超过 {BOT_GROUP_NAME_MAX_CHARS} 个字符"
            ));
            cx.notify();
            return;
        }
        let mut error = None;
        match target {
            BotOverlay::CreateGroup { assign_bot } => {
                let at_cap = self
                    .app_state
                    .read(cx)
                    .config_snapshot()
                    .sidebar_nav
                    .bot_groups
                    .len()
                    >= MAX_BOT_GROUPS;
                if at_cap {
                    error = Some(format!("分组数量已达上限（{MAX_BOT_GROUPS} 个）"));
                } else {
                    let mut created = None;
                    self.update_sidebar_nav(cx, |nav| {
                        let id = nav.create_bot_group(name);
                        if let (Some(id), Some(bot)) = (id.as_deref(), assign_bot.as_deref()) {
                            nav.move_bot_to_group(bot, Some(id));
                        }
                        created = id;
                    });
                    if created.is_none() {
                        error = Some("无法创建分组".to_string());
                    }
                }
            }
            BotOverlay::RenameGroup { group_id } => {
                self.update_sidebar_nav(cx, |nav| {
                    nav.rename_bot_group(&group_id, name);
                });
            }
            _ => {}
        }
        if let Some(message) = error {
            self.bot_group_error = Some(message);
            cx.notify();
            return;
        }
        self.bot_overlay = BotOverlay::None;
        self.bot_group_error = None;
        cx.notify();
    }

    /// 渲染 Bot 分组弹层（遮罩 + 居中面板），只负责摆位与显隐动效。
    fn render_bot_overlay(
        &self,
        progress: f32,
        nav: &melody_core::config::SidebarNavSettings,
        on_action: &SidebarActionHandler,
        on_scrim: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let scrim = div()
            .id("bot-overlay-scrim")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(black().opacity(0.22));
        let panel = self.render_bot_overlay_panel(nav, on_action, cx);
        div()
            .id("bot-overlay-layer")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .opacity(presence_opacity(progress))
            .on_mouse_down(MouseButton::Left, on_scrim)
            .child(scrim)
            .child(div().pt(presence_offset(progress)).child(panel))
            .into_any_element()
    }

    /// 按弹层类型渲染面板内容：对话框或操作菜单。
    fn render_bot_overlay_panel(
        &self,
        nav: &melody_core::config::SidebarNavSettings,
        on_action: &SidebarActionHandler,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let is_dark = theme.mode.is_dark();
        let panel_bg = surface_elevated(&theme);
        let panel_border = theme.border.alpha(if is_dark { 0.58 } else { 0.64 });
        let action_handler = |action: SidebarAction| {
            let on_action = on_action.clone();
            move |event: &ClickEvent, window: &mut Window, cx: &mut App| {
                on_action(action.clone(), event, window, cx)
            }
        };
        let panel = || {
            v_flex()
                .id("bot-overlay-panel")
                .w(px(318.))
                .gap(px(10.))
                .p(px(14.))
                .rounded(px(12.))
                .bg(panel_bg)
                .text_color(theme.foreground)
                .border_1()
                .border_color(panel_border)
                .shadow(ui::elevation_modal(is_dark))
                // 面板内部点击不关闭遮罩；只阻断冒泡，不影响按钮自己的点击。
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        };

        match &self.bot_overlay {
            BotOverlay::CreateGroup { assign_bot } => {
                let hint = assign_bot
                    .as_ref()
                    .map(|bot| format!("新建后会把「{bot}」移入该分组"));
                self.render_bot_group_dialog("新建 Bot 分组", hint, on_action, cx)
            }
            BotOverlay::RenameGroup { group_id } => {
                let current = nav
                    .bot_group(group_id)
                    .map(|group| group.name.clone())
                    .unwrap_or_default();
                self.render_bot_group_dialog(
                    "重命名分组",
                    Some(format!("当前名称：{current}")),
                    on_action,
                    cx,
                )
            }
            BotOverlay::GroupMenu { group_id } => {
                let Some(group) = nav.bot_group(group_id) else {
                    return div().into_any_element();
                };
                let count = nav
                    .bots
                    .iter()
                    .filter(|bot| nav.bot_group_of(bot) == Some(group_id.as_str()))
                    .count();
                let rename = action_handler(SidebarAction::OpenRenameBotGroup(group_id.clone()));
                let delete = action_handler(SidebarAction::DeleteBotGroup(group_id.clone()));
                panel()
                    .child(
                        div()
                            .text_size(px(OVERLAY_ROW_FONT_SIZE))
                            .line_height(px(OVERLAY_ROW_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                            .child(group.name.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(SMALL_FONT_SIZE))
                            .line_height(px(HINT_LINE_HEIGHT))
                            .text_color(theme.muted_foreground)
                            .child(format!("{count} 个 Bot")),
                    )
                    .child(
                        Button::new("kettu-bot-group-rename")
                            .ghost()
                            .small()
                            .w_full()
                            .icon(Icon::new(IconName::Pencil).size_3p5())
                            .label("重命名分组")
                            .on_click(rename),
                    )
                    .child(
                        Button::new("kettu-bot-group-delete")
                            .ghost()
                            .small()
                            .w_full()
                            .icon(Icon::new(IconName::Trash).size_3p5())
                            .label("删除分组")
                            .on_click(delete),
                    )
                    .into_any_element()
            }
            BotOverlay::BotMenu { bot } => {
                let current = nav.bot_group_of(bot);
                let mut panel = panel().child(
                    h_flex().w_full().items_center().gap(px(6.)).child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(OVERLAY_ROW_FONT_SIZE))
                            .line_height(px(OVERLAY_ROW_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                            .child(format!("移动「{bot}」")),
                    ),
                );
                if nav.bot_groups.is_empty() {
                    panel = panel.child(
                        div()
                            .text_size(px(SMALL_FONT_SIZE))
                            .line_height(px(HINT_LINE_HEIGHT))
                            .text_color(theme.muted_foreground)
                            .child("还没有分组，先新建一个。"),
                    );
                } else {
                    let mut list = v_flex().w_full().gap(px(2.));
                    for group in &nav.bot_groups {
                        let selected = current == Some(group.id.as_str());
                        let move_handler = action_handler(SidebarAction::MoveBotToGroup {
                            bot: bot.clone(),
                            group: Some(group.id.clone()),
                        });
                        list = list.child(
                            Button::new(ElementId::Name(SharedString::from(format!(
                                "kettu-bot-move-{}",
                                group.id
                            ))))
                            .ghost()
                            .small()
                            .w_full()
                            .selected(selected)
                            .icon(
                                Icon::new(if selected {
                                    IconName::Check
                                } else {
                                    IconName::Folder
                                })
                                .size_3p5(),
                            )
                            .label(group.name.clone())
                            .on_click(move_handler),
                        );
                    }
                    panel = panel.child(list);
                }
                if current.is_some() {
                    let unassign = action_handler(SidebarAction::MoveBotToGroup {
                        bot: bot.clone(),
                        group: None,
                    });
                    panel = panel.child(
                        Button::new("kettu-bot-move-none")
                            .ghost()
                            .small()
                            .w_full()
                            .icon(Icon::new(IconName::Minus).size_3p5())
                            .label("移出分组")
                            .on_click(unassign),
                    );
                }
                let create = action_handler(SidebarAction::OpenCreateBotGroup {
                    assign_bot: Some(bot.clone()),
                });
                panel
                    .child(
                        Button::new("kettu-bot-move-new")
                            .ghost()
                            .small()
                            .w_full()
                            .icon(Icon::new(IconName::FolderPlus).size_3p5())
                            .label("新建分组…")
                            .on_click(create),
                    )
                    .into_any_element()
            }
            BotOverlay::None => div().into_any_element(),
        }
    }

    /// 新建 / 重命名分组对话框：标题、可选提示、名称输入框、错误提示与按钮。
    fn render_bot_group_dialog(
        &self,
        title: &'static str,
        hint: Option<String>,
        on_action: &SidebarActionHandler,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let cancel = {
            let on_action = on_action.clone();
            move |event: &ClickEvent, window: &mut Window, cx: &mut App| {
                on_action(SidebarAction::CloseBotOverlay, event, window, cx)
            }
        };
        let submit = {
            let on_action = on_action.clone();
            move |event: &ClickEvent, window: &mut Window, cx: &mut App| {
                on_action(SidebarAction::SubmitBotGroupDialog, event, window, cx)
            }
        };
        let is_dark = theme.mode.is_dark();
        let panel_bg = surface_elevated(&theme);
        let mut panel = v_flex()
            .id("bot-overlay-panel")
            .w(px(318.))
            .gap(px(10.))
            .p(px(14.))
            .rounded(px(12.))
            .bg(panel_bg)
            .text_color(theme.foreground)
            .border_1()
            .border_color(theme.border.alpha(0.65))
            .shadow(ui::elevation_modal(is_dark))
            // 面板内部点击不关闭遮罩；只阻断冒泡，不影响输入框与按钮。
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_action(cx.listener(Self::on_bot_group_enter))
            .child(
                div()
                    .text_size(px(OVERLAY_ROW_FONT_SIZE))
                    .line_height(px(OVERLAY_ROW_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                    .child(title),
            );
        if let Some(hint) = hint {
            panel = panel.child(
                div()
                    .text_size(px(SMALL_FONT_SIZE))
                    .line_height(px(HINT_LINE_HEIGHT))
                    .text_color(theme.muted_foreground)
                    .child(hint),
            );
        }
        panel = panel.child(Input::new(&self.bot_group_input).small().cleanable(false));
        if let Some(error) = self.bot_group_error.clone() {
            panel = panel.child(
                div()
                    .text_size(px(SMALL_FONT_SIZE))
                    .line_height(px(HINT_LINE_HEIGHT))
                    .text_color(theme.danger)
                    .child(error),
            );
        }
        panel
            .child(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("kettu-bot-group-dialog-cancel")
                            .ghost()
                            .small()
                            .label("取消")
                            .on_click(cancel),
                    )
                    .child(
                        Button::new("kettu-bot-group-dialog-submit")
                            .small()
                            .label("保存")
                            .on_click(submit),
                    ),
            )
            .into_any_element()
    }

    /// 渲染侧栏导航自定义菜单（遮罩 + 面板），只负责摆位与显隐动效。
    fn render_nav_customize_menu(
        &self,
        entries: Vec<sidebar::NavCustomizeEntry>,
        origin: Point<Pixels>,
        progress: f32,
        on_action: SidebarActionHandler,
        on_scrim: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let scrim = div()
            .id("nav-customize-scrim")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .on_mouse_down(MouseButton::Left, on_scrim);
        let panel = div()
            .id("nav-customize-panel")
            .absolute()
            .left(origin.x - presence_offset(progress))
            .top(origin.y)
            .opacity(presence_opacity(progress))
            .child(NavCustomizeMenu { entries, on_action });
        div()
            .id("nav-customize-layer")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .child(scrim)
            .child(panel)
            .into_any_element()
    }

    /// 壳层级 `Esc` 兜底：先关 `...` 菜单，再关当前插件页最顶层的 Modal。
    ///
    /// 不能用 gpui 的 `Escape` 动作：它只绑定在 `Input` 键上下文里，而菜单 /
    /// 弹窗打开时不抢焦点——焦点停在壳层根或插件页（非输入框）时，该动作根本
    /// 不会产生，回调永远不触发。这里改为原始 key down：
    ///
    /// - 捕获阶段先于焦点元素，焦点在任意位置（含输入框）都能收到；
    /// - 菜单展开时只关菜单（第一次 Esc，插件弹窗保持）；
    /// - 没有菜单时，若当前页有打开的 Modal，派发 `ModalClosed` 并吞掉事件
    ///   （弹窗是模态的，底下的输入框不该同时收到 Esc）；
    /// - 其余场景原样放行，不改焦点。
    // 首次引导打开期间的根级按键捕获：引导是最上层模态，Esc / Enter 交给它，
    // 其余按键也一并拦下，不让底下的菜单、命令面板或输入框收到按键。
    fn on_onboarding_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.onboarding.read(cx).is_visible() {
            return;
        }
        self.onboarding.update(cx, |onboarding, cx| {
            onboarding.on_key_down(event, window, cx)
        });
        cx.stop_propagation();
    }

    fn on_rail_menu_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key != "escape" {
            return;
        }
        if self.rail_menu_open {
            self.close_rail_menu(cx);
            return;
        }
        if self.account_menu_open {
            self.close_account_menu(cx);
            return;
        }
        if self.plan_ring_open {
            self.close_plan_ring(cx);
            return;
        }
        if self.nav_customize_open {
            self.close_nav_customize(cx);
            return;
        }
        if self.bot_overlay != BotOverlay::None {
            self.close_bot_overlay(cx);
            return;
        }
        self.close_topmost_plugin_modal(cx);
    }

    /// 当前插件页存在打开的 Modal 时，向插件派发 `ModalClosed`。
    fn close_topmost_plugin_modal(&mut self, cx: &mut Context<Self>) {
        // 命令面板是更上层的覆盖层：它自己处理 Esc，别顺手把插件弹窗也关了。
        if self.command_palette.read(cx).is_visible() {
            return;
        }
        let ShellRoute::Plugin(plugin_id) = self.route.clone() else {
            return;
        };
        let modal_id = {
            let center = self.plugin_center.read(cx);
            center
                .host()
                .view(&plugin_id)
                .and_then(crate::plugins::renderer::topmost_open_modal)
        };
        let Some(id) = modal_id else {
            return;
        };
        cx.stop_propagation();
        self.plugin_center.update(cx, |center, cx| {
            center.dispatch(&plugin_id, UiEvent::ModalClosed { id }, cx);
        });
    }

    /// 菜单行悬停：未固定插件的图钉只在悬停行出现。
    ///
    /// enter / leave 事件可能同帧乱序到达：离开只在「当前悬停的就是自己」
    /// 时清空，避免先 enter B 再 leave A 时把 B 的高亮错误清掉。
    fn on_rail_menu_row_hover(
        &mut self,
        plugin_id: &str,
        entered: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if entered {
            if self.rail_menu_hover.as_deref() != Some(plugin_id) {
                self.rail_menu_hover = Some(plugin_id.to_string());
                cx.notify();
            }
        } else if self.rail_menu_hover.as_deref() == Some(plugin_id) {
            self.rail_menu_hover = None;
            cx.notify();
        }
    }

    /// 点菜单行主体：打开插件页并关闭菜单。
    fn open_rail_menu_plugin(
        &mut self,
        plugin_id: &str,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_rail_menu(cx);
        self.navigate_to(ShellRoute::Plugin(plugin_id.to_string()), cx);
    }

    /// 点菜单图钉：只切换固定态（不关闭菜单），配置走 PluginCenter 落盘。
    fn toggle_rail_plugin_pin(
        &mut self,
        plugin_id: &str,
        pinned: bool,
        _: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.plugin_center.update(cx, |center, cx| {
            center.set_rail_pinned(plugin_id, pinned, cx);
        });
        cx.notify();
    }

    /// 拖拽掠过固定槽位：记录插入位置（根容器会先清空，见
    /// [`Self::on_rail_drag_move`]）。
    fn on_rail_slot_drag_over(
        &mut self,
        plugin_id: &str,
        insert_after: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = icon_rail::RailDropTarget {
            plugin_id: plugin_id.to_string(),
            insert_after,
        };
        if self.rail_drop_target.as_ref() == Some(&target) {
            return;
        }
        self.rail_drop_target = Some(target);
        cx.notify();
    }

    /// 根容器上的拖拽移动：先清掉上一帧的插入位置，槽位监听再按命中重设。
    ///
    /// 鼠标离开 Rail（进入主卡片 / 系统区）时只有根容器会收到事件，插入
    /// 指示线因此能及时消失。
    fn on_rail_drag_move(
        &mut self,
        _: &DragMoveEvent<icon_rail::RailPluginDrag>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.rail_drop_target.take().is_some() {
            cx.notify();
        }
    }

    /// 在固定槽位松手：按命中位置重排并原子落盘。
    fn on_rail_slot_drop(
        &mut self,
        payload: &icon_rail::RailPluginDrag,
        target_id: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let insert_after = self
            .rail_drop_target
            .as_ref()
            .filter(|target| target.plugin_id == target_id)
            .map(|target| target.insert_after)
            .unwrap_or(true);
        self.rail_drop_target = None;
        self.plugin_center.update(cx, |center, cx| {
            center.move_rail_plugin(&payload.plugin_id, target_id, insert_after, cx);
        });
        cx.notify();
    }

    /// 让缓存的插件页面与「已启用插件」保持一致。
    ///
    /// 启停 / 重扫 / 配置导入都会走到这里：新启用的插件补建页面，已停用的
    /// 插件页面连同输入框缓存一起丢弃，避免残留事件回传给已停用的插件；
    /// 当前停留的插件被停用时，路由回退到「插件中心」。
    fn sync_plugin_pages(&mut self, cx: &mut Context<Self>) {
        let summaries = self.plugin_summaries(cx);
        let enabled: Vec<String> = summaries.into_iter().map(|summary| summary.id).collect();
        self.plugin_pages
            .retain(|plugin_id, _| enabled.iter().any(|id| id == plugin_id));
        self.plugin_sidebars
            .retain(|plugin_id, _| enabled.iter().any(|id| id == plugin_id));
        for plugin_id in &enabled {
            if !self.plugin_pages.contains_key(plugin_id) {
                let center = self.plugin_center.clone();
                let page = cx.new(|cx| PluginPageView::new(plugin_id.clone(), center, cx));
                self.plugin_pages.insert(plugin_id.clone(), page);
            }
            if !self.plugin_sidebars.contains_key(plugin_id) {
                let center = self.plugin_center.clone();
                let sidebar = cx.new(|cx| PluginSidebarView::new(plugin_id.clone(), center, cx));
                self.plugin_sidebars.insert(plugin_id.clone(), sidebar);
            }
        }
        self.reconcile_route_with_enabled_plugins(&enabled);
    }

    /// 插件启停后修正当前路由与历史栈。
    ///
    /// 当前插件已经不可用时回退到「插件中心」；历史里失效的插件页也要一并
    /// 剔除，否则前进 / 后退会跳回一张不可用的空白卡片。
    fn reconcile_route_with_enabled_plugins(&mut self, enabled: &[String]) {
        let fallback = fallback_route_for(&self.route, enabled);
        let previous_route = self.route.clone();
        let previous_index = self.history_index;

        // 重建历史：只保留仍然有效的插件页，并记下旧游标在新栈里的位置。
        let mut new_history = Vec::with_capacity(self.history.len());
        let mut new_index = None;
        for (index, route) in self.history.iter().enumerate() {
            let keep = match route {
                ShellRoute::Plugin(plugin_id) => enabled.iter().any(|id| id == plugin_id),
                _ => true,
            };
            if keep {
                if index == previous_index {
                    new_index = Some(new_history.len());
                }
                new_history.push(route.clone());
            }
        }
        self.history = new_history;
        self.history_index = new_index.unwrap_or_else(|| self.history.len().saturating_sub(1));

        match fallback {
            Some(hub) => {
                self.route = hub.clone();
                // 回退后丢弃“未来”分支，并把回退目标落到当前游标处。
                self.history.truncate(self.history_index + 1);
                if self.history.last() != Some(&hub) {
                    self.history.push(hub);
                }
                self.history_index = self.history.len() - 1;
                self.enter_route(previous_route);
            }
            None => {
                if self.history.is_empty() {
                    self.history.push(self.route.clone());
                    self.history_index = 0;
                }
            }
        }
    }

    /// 插件不可用时的占位卡片（被停用 / 被删除 / 加载失败）。
    fn render_missing_plugin(&self, plugin_id: &str, cx: &App) -> AnyElement {
        let theme = cx.theme();
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(HEADING_FONT_SIZE))
                    .line_height(px(HEADING_FONT_SIZE * UI_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                    .text_color(theme.foreground)
                    .child(format!("插件 `{plugin_id}` 当前不可用")),
            )
            .child(
                div()
                    .text_size(px(OVERLAY_ROW_FONT_SIZE))
                    .line_height(relative(UI_LINE_HEIGHT))
                    .text_color(theme.muted_foreground)
                    .child("在「插件中心」中启用或重新加载后即可使用"),
            )
            .into_any_element()
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        // 顶栏图钉按钮已对齐 Kettu 改为「窗口置顶」，不再锁定侧栏折叠。
        self.sidebar_peek_open = false;
        self.app_state
            .update(cx, |state, cx| state.toggle_sidebar(cx));
    }

    /// 修改 Kettu 侧栏导航偏好并走 `AppState` 的常规防抖落盘。
    fn update_sidebar_nav(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut melody_core::config::SidebarNavSettings),
    ) {
        let mut config = self.app_state.read(cx).config_snapshot();
        edit(&mut config.sidebar_nav);
        self.app_state
            .update(cx, |state, cx| state.replace_config(config, cx));
    }

    /// 直接把侧栏宽度落到 `width`（滑块拖动 / 分割条拖动），不插值。
    ///
    /// 拖动本身已经是连续输入，再叠一层插值只会拖尾；同时把宽度写回
    /// `AppState`（内部防抖落盘）。折叠态下侧栏渲染宽度必须保持 0，
    /// 否则下一帧会从宽度“反向展开”出一闪。
    fn apply_sidebar_width(&mut self, width: f32, cx: &mut Context<Self>) {
        // 用户已经手动定宽：本路由不再让 `Page.sidebar_width` 覆盖它。
        self.sidebar_route_width.user_resized();
        let width = clamp_sidebar_width(width);
        let collapsed = self.app_state.read(cx).sidebar_collapsed();
        self.sidebar_motion
            .set_immediate(if collapsed { 0.0 } else { width });
        self.app_state
            .update(cx, |state, cx| state.set_sidebar_width(width, cx));
    }

    /// 分割条按下：记录拖拽起点（窗口坐标 X + 当时的侧栏宽度）。
    fn begin_sidebar_drag(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.app_state.read(cx).sidebar_collapsed() {
            self.sidebar_drag_origin = None;
            return;
        }
        let width = self.app_state.read(cx).sidebar_width();
        self.sidebar_drag_origin = Some((event.position.x.as_f32(), width));
    }

    /// 分割条拖拽：宽度 = 起点宽度 + 光标水平位移。
    fn drag_sidebar(
        &mut self,
        event: &DragMoveEvent<SidebarDragHandle>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((start_x, start_width)) = self.sidebar_drag_origin else {
            return;
        };
        let width = clamp_sidebar_width(start_width + (event.event.position.x.as_f32() - start_x));
        // 同一像素内的重复移动不写盘、不重绘（拖动时鼠标事件远多于一像素）。
        if (self.sidebar_motion.target() - width).abs() < 0.5 {
            return;
        }
        self.apply_sidebar_width(width, cx);
    }

    /// 路由真正发生变化后的统一收尾：推动主卡片与侧栏模式的入场代次。
    fn enter_route(&mut self, previous: ShellRoute) {
        self.generations.enter_route(&previous, &self.route);
    }

    /// 切换到目标路由，并把它压入历史栈（重复切换同一路由不会污染历史）。
    fn navigate_to(&mut self, route: ShellRoute, cx: &mut Context<Self>) {
        if self.route == route {
            return;
        }
        self.history.truncate(self.history_index + 1);
        self.history.push(route.clone());
        self.history_index = self.history.len() - 1;
        let previous = self.route.clone();
        self.route = route;
        self.enter_route(previous);
        self.refresh_usage_if_visible(cx);
        self.refresh_artifacts_if_visible(cx);
        self.refresh_overview_if_visible(cx);
        cx.notify();
    }

    /// 进入用量页时重新读一次本地 `token_usage` 表；其他路由不做磁盘 I/O。
    fn refresh_usage_if_visible(&mut self, cx: &mut Context<Self>) {
        if self.route == ShellRoute::Usage {
            self.refresh_usage(cx);
        }
    }

    /// 进入产物页时重新扫描一次活动工作区；其他路由不做文件系统扫描。
    fn refresh_artifacts_if_visible(&mut self, cx: &mut Context<Self>) {
        if self.route == ShellRoute::Artifacts {
            self.refresh_artifacts(cx);
        }
    }

    /// 进入总览页时重新读取一次会话看板；其他路由不做数据库读取。
    fn refresh_overview_if_visible(&mut self, cx: &mut Context<Self>) {
        if self.route == ShellRoute::Overview {
            self.refresh_session_board(cx);
        }
    }

    /// 重新读取本地用量库并刷新页面快照。
    ///
    /// 读取失败时页面显示错误状态而不是「没有用量」；任何一次读取都不会生成
    /// 估算值。
    fn refresh_usage(&mut self, cx: &mut Context<Self>) {
        let config_root = self.app_state.read(cx).config_root();
        self.usage = read_usage_snapshot(&config_root);
        if self.usage.error.is_none() {
            self.usage_badge = format_usage_badge(self.usage.all_time.total());
        }
        self.refresh_vendor_quotas(cx);
        cx.notify();
    }

    /// 修改本机用量偏好（月度 token 预算）并走 `AppState` 的常规防抖落盘。
    fn update_usage_settings(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut melody_core::config::UsageSettings),
    ) {
        let mut config = self.app_state.read(cx).config_snapshot();
        edit(&mut config.usage);
        // 与 `replace_config` 的 normalize 一致：越界值在落盘前就被钳制。
        config.usage.sanitize();
        self.app_state
            .update(cx, |state, cx| state.replace_config(config, cx));
    }

    /// 保存月度预算：解析输入框文本，成功则写入配置并清空输入框，失败则保留草稿并提示。
    ///
    /// 留空提交等于清除预算（回到未设置）；「清除预算」按钮不依赖输入框内容。
    fn save_usage_budget(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.usage_budget_input.read(cx).value().to_string();
        match parse_monthly_budget_input(&raw) {
            Ok(budget) => {
                self.update_usage_settings(cx, |usage| usage.set_monthly_budget(budget));
                self.usage_budget_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                self.usage_budget_error = None;
            }
            Err(error) => {
                self.usage_budget_error = Some(error.to_string());
            }
        }
        cx.notify();
    }

    /// 清除月度预算：写回 `None` 并清空输入框里的草稿。
    fn clear_usage_budget(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.update_usage_settings(cx, |usage| usage.set_monthly_budget(None));
        self.usage_budget_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.usage_budget_error = None;
        cx.notify();
    }

    /// 重新读取本地用量库的累计 token，同时刷新侧栏徽标与额度环快照。
    fn refresh_usage_badge(&mut self, cx: &mut Context<Self>) {
        let config_root = self.app_state.read(cx).config_root();
        let snapshot = read_usage_snapshot(&config_root);
        if snapshot.error.is_none() {
            self.usage_badge = format_usage_badge(snapshot.all_time.total());
        }
        self.usage = snapshot;
        cx.notify();
    }

    /// 低频调度器的一次检查：启动到期任务并记录 `last_run_ms`。
    ///
    /// 同一 tick 内先记录再落盘；即使写盘失败也保留内存里的运行时间，
    /// 避免下一个 tick 重复启动同一个任务。
    fn tick_routines(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now_ms = agents_db::now_ms();
        let plan = routines_scheduler::plan_tick(&self.routines, now_ms, self.routine_tick);
        self.routine_tick = self.routine_tick.wrapping_add(1);
        if plan.refresh_usage_badge {
            self.refresh_usage_badge(cx);
        }
        if self.route == ShellRoute::Overview {
            self.refresh_session_board(cx);
        }
        if plan.due.is_empty() {
            return;
        }
        let nav = self.app_state.read(cx).config_snapshot().sidebar_nav;
        let mut next = self.routines.clone();
        let recorded = routines_scheduler::record_launched(
            &mut next,
            &plan.due,
            now_ms,
            |routine| {
                let launch = routine.resolve_launch(&nav);
                if let Some(warning) = launch.warning.as_deref() {
                    tracing::warn!(routine = %routine.id, %warning, "定时任务绑定的 Bot 不可用，已回退");
                }
                self.workbench_view.update(cx, |view, cx| {
                    view.launch_session_with_agent_and_prompt(
                        &launch.agent_preset,
                        &launch.prompt,
                        window,
                        cx,
                    )
                })
            },
        );
        if recorded {
            let config_root = self.app_state.read(cx).config_root();
            match RoutineStore::new(config_root).save(&next) {
                Ok(()) => self.routine_error = None,
                Err(error) => {
                    tracing::warn!(%error, "定时任务运行记录写盘失败");
                    self.routine_error = Some(format!("保存定时任务失败：{error}"));
                }
            }
            self.routines = next;
            cx.notify();
        }
    }

    /// 确保某个 Bot 有开场提示词输入框（新增 Bot / 配置导入后按需创建）。
    fn ensure_bot_prompt_input(
        &mut self,
        name: &str,
        initial: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.bot_prompt_inputs.contains_key(name) {
            return;
        }
        let input = make_bot_prompt_input(name.to_string(), initial.to_string(), window, cx);
        self.bot_prompt_inputs.insert(name.to_string(), input);
    }

    /// 记录某个 Bot 的开场提示词（输入框每次变化时写回配置）。
    fn set_bot_starter_prompt(&mut self, name: &str, prompt: &str, cx: &mut Context<Self>) {
        self.update_sidebar_nav(cx, |nav| nav.set_bot_starter_prompt(name, prompt));
    }

    /// 重新扫描活动工作区并刷新产物页快照。
    fn refresh_artifacts(&mut self, cx: &mut Context<Self>) {
        let (config_root, active_workspace_id) = {
            let state = self.app_state.read(cx);
            (
                state.config_root(),
                state.config_snapshot().workbench.active_workspace_id,
            )
        };
        self.artifacts = read_artifacts_snapshot(&config_root, active_workspace_id.as_deref());
        self.reload_artifacts_preview();
        cx.notify();
    }

    /// 刷新后重读当前预览：文件还在列表里就重读内容，否则关闭预览。
    fn reload_artifacts_preview(&mut self) {
        let Some(preview) = self.artifacts_preview.as_ref() else {
            return;
        };
        let relative_path = preview.relative_path.clone();
        let Some(root) = self.artifacts.workspace_path.as_deref() else {
            self.artifacts_preview = None;
            return;
        };
        if !self
            .artifacts
            .entries
            .iter()
            .any(|entry| entry.relative_path == relative_path)
        {
            self.artifacts_preview = None;
            return;
        }
        self.artifacts_preview = Some(ArtifactPreview {
            relative_path: relative_path.clone(),
            content: artifacts_preview::load_preview(Path::new(root), &relative_path),
        });
    }

    /// 点击产物文件：读取内容并打开预览（不伪造内容，失败也如实展示）。
    fn open_artifact_preview(&mut self, relative_path: String, cx: &mut Context<Self>) {
        let Some(root) = self.artifacts.workspace_path.clone() else {
            return;
        };
        let content = artifacts_preview::load_preview(Path::new(&root), &relative_path);
        self.artifacts_preview = Some(ArtifactPreview {
            relative_path,
            content,
        });
        cx.notify();
    }

    /// 关闭产物预览，回到文件列表。
    fn close_artifact_preview(&mut self, cx: &mut Context<Self>) {
        if self.artifacts_preview.take().is_some() {
            cx.notify();
        }
    }

    /// 重新读取工作台会话与实时状态，刷新总览页的会话看板与身份卡片。
    fn refresh_session_board(&mut self, cx: &mut Context<Self>) {
        let (config_root, active_workspace_id, active_session_id) = {
            let state = self.app_state.read(cx);
            let config = state.config_snapshot();
            (
                state.config_root(),
                config.workbench.active_workspace_id,
                config.workbench.active_session_id,
            )
        };
        let (live_statuses, hidden) = {
            let view = self.workbench_view.read(cx);
            let hidden: std::collections::HashSet<String> =
                view.pending_delete_ids().into_iter().collect();
            (view.statuses.clone(), hidden)
        };
        let (overview_workspace, overview_session) = read_overview_card_data(
            &config_root,
            active_workspace_id.as_deref(),
            active_session_id.as_deref(),
        );
        self.overview_workspace = overview_workspace;
        self.overview_session = overview_session;
        self.session_board = read_session_board_snapshot(&config_root, &live_statuses, &hidden);
        // 工作区选项来自当前快照：读取成功且原筛选工作区已不在快照里时清掉，避免停留在空结果。
        if self.session_board.error.is_none() {
            if let Some(workspace_id) = self.board_workspace_filter.as_deref() {
                let still_present = self
                    .session_board
                    .sessions
                    .iter()
                    .any(|entry| entry.workspace_id == workspace_id);
                if !still_present {
                    self.board_workspace_filter = None;
                }
            }
        }
        cx.notify();
    }

    /// 切换看板状态筛选。
    fn set_board_status_filter(&mut self, filter: BoardStatusFilter, cx: &mut Context<Self>) {
        if self.board_status_filter == filter {
            return;
        }
        self.board_status_filter = filter;
        cx.notify();
    }

    /// 切换看板排序方式。
    fn set_board_sort(&mut self, sort: BoardSort, cx: &mut Context<Self>) {
        if self.board_sort == sort {
            return;
        }
        self.board_sort = sort;
        cx.notify();
    }

    /// 切换看板工作区筛选（`None` 表示全部工作区）。
    fn set_board_workspace_filter(&mut self, workspace_id: Option<String>, cx: &mut Context<Self>) {
        if self.board_workspace_filter == workspace_id {
            return;
        }
        self.board_workspace_filter = workspace_id;
        cx.notify();
    }

    /// 清除看板全部搜索 / 筛选 / 排序条件，回到默认视图。
    fn clear_board_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.board_search_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.board_status_filter = BoardStatusFilter::All;
        self.board_sort = BoardSort::Recent;
        self.board_workspace_filter = None;
        cx.notify();
    }

    /// 从会话看板切换 / 继续某个会话：进入工作台并选中它。
    fn resume_board_session(
        &mut self,
        workspace_id: String,
        session_id: String,
        cx: &mut Context<Self>,
    ) {
        self.navigate_to(ShellRoute::Workbench, cx);
        self.workbench_view.update(cx, |view, cx| {
            view.select_session(&workspace_id, &session_id, cx);
        });
    }

    /// 把定时任务列表写回 `<config_root>/routines.json`。
    ///
    /// 写盘失败时保留旧列表并在表单下方显示错误，不假装保存成功。
    fn persist_routines(&mut self, next: RoutineList, cx: &mut Context<Self>) -> bool {
        let config_root = self.app_state.read(cx).config_root();
        match RoutineStore::new(config_root).save(&next) {
            Ok(()) => {
                self.routines = next;
                self.routine_error = None;
                true
            }
            Err(error) => {
                self.routine_error = Some(format!("保存定时任务失败：{error}"));
                false
            }
        }
    }

    /// 清空定时任务表单并退出编辑态。
    fn reset_routine_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.routine_editing = None;
        self.routine_schedule_kind = RoutineScheduleKind::Every;
        self.routine_preset = DEFAULT_BOT_AGENT_PRESET.to_string();
        self.routine_bot = None;
        self.routine_error = None;
        self.routine_name_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.routine_prompt_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.routine_interval_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.routine_time_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.routine_timezone_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.routine_at_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    /// 保存定时任务表单（新增或更新）。
    fn save_routine(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.routine_name_input.read(cx).value().to_string();
        let prompt = self.routine_prompt_input.read(cx).value().to_string();
        if prompt.trim().is_empty() {
            self.routine_error = Some("提示词不能为空".to_string());
            cx.notify();
            return;
        }
        let schedule = match self.routine_schedule_kind {
            RoutineScheduleKind::Every => {
                let raw = self.routine_interval_input.read(cx).value().to_string();
                let minutes = match raw.trim().parse::<u32>() {
                    Ok(minutes)
                        if (ROUTINE_INTERVAL_MIN_MINUTES..=ROUTINE_INTERVAL_MAX_MINUTES)
                            .contains(&minutes) =>
                    {
                        minutes
                    }
                    _ => {
                        self.routine_error = Some(format!(
                            "间隔需要是 {ROUTINE_INTERVAL_MIN_MINUTES}–{ROUTINE_INTERVAL_MAX_MINUTES} 之间的整数分钟"
                        ));
                        cx.notify();
                        return;
                    }
                };
                RoutineSchedule::Every { minutes }
            }
            RoutineScheduleKind::Daily => {
                let raw = self.routine_time_input.read(cx).value().to_string();
                let timezone_raw = self.routine_timezone_input.read(cx).value().to_string();
                let timezone_offset_minutes = match parse_timezone_offset_input(&timezone_raw) {
                    Ok(offset) => offset,
                    Err(message) => {
                        self.routine_error = Some(message);
                        cx.notify();
                        return;
                    }
                };
                match parse_daily_time(&raw) {
                    Some(time) => RoutineSchedule::Daily {
                        time,
                        timezone_offset_minutes,
                    },
                    None => {
                        self.routine_error =
                            Some("每日时间格式应为 HH:MM（00:00–23:59）".to_string());
                        cx.notify();
                        return;
                    }
                }
            }
            RoutineScheduleKind::At => {
                let raw = self.routine_at_input.read(cx).value().to_string();
                match parse_utc_datetime(&raw) {
                    Some(at_ms) => RoutineSchedule::At { at_ms },
                    None => {
                        self.routine_error = Some(
                            "一次性时间格式应为 YYYY-MM-DD HH:MM（UTC，例如 2026-01-02 09:30）"
                                .to_string(),
                        );
                        cx.notify();
                        return;
                    }
                }
            }
        };
        let draft = RoutineDraft {
            name,
            prompt,
            schedule,
            agent_preset: self.routine_preset.clone(),
            bot_name: self.routine_bot.clone(),
        };
        let now_ms = agents_db::now_ms();
        let mut next = self.routines.clone();
        let saved = match self.routine_editing.clone() {
            Some(id) => next.update(&id, draft, now_ms),
            None => next.add(draft, now_ms).is_some(),
        };
        if !saved {
            self.routine_error = Some("无法保存：请检查提示词与名称".to_string());
            cx.notify();
            return;
        }
        if self.persist_routines(next, cx) {
            self.reset_routine_form(window, cx);
        }
    }

    /// 把某个定时任务回填到表单进入编辑态。
    fn edit_routine(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(routine) = self.routines.get(id).cloned() else {
            return;
        };
        self.routine_editing = Some(routine.id.clone());
        self.routine_schedule_kind = routine.schedule.kind();
        self.routine_preset = routine.agent_preset.clone();
        self.routine_bot = routine.bot_name.clone();
        self.routine_error = None;
        self.routine_name_input.update(cx, |input, cx| {
            input.set_value(routine.name.clone(), window, cx)
        });
        self.routine_prompt_input.update(cx, |input, cx| {
            input.set_value(routine.prompt.clone(), window, cx)
        });
        match &routine.schedule {
            RoutineSchedule::Every { minutes } => {
                self.routine_interval_input.update(cx, |input, cx| {
                    input.set_value(minutes.to_string(), window, cx)
                });
                self.routine_time_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                self.routine_timezone_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                self.routine_at_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
            }
            RoutineSchedule::Daily {
                time,
                timezone_offset_minutes,
            } => {
                self.routine_time_input
                    .update(cx, |input, cx| input.set_value(time.clone(), window, cx));
                self.routine_timezone_input.update(cx, |input, cx| {
                    input.set_value(format_timezone_offset(*timezone_offset_minutes), window, cx)
                });
                self.routine_interval_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                self.routine_at_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
            }
            RoutineSchedule::At { at_ms } => {
                let formatted = format_utc_minute(*at_ms);
                let input_value = formatted.trim_end_matches(" UTC").to_string();
                self.routine_at_input
                    .update(cx, |input, cx| input.set_value(input_value, window, cx));
                self.routine_interval_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                self.routine_time_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                self.routine_timezone_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
            }
        }
        cx.notify();
    }

    /// 删除一个定时任务并落盘。
    fn delete_routine(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut next = self.routines.clone();
        if !next.remove(id) {
            return;
        }
        let was_editing = self.routine_editing.as_deref() == Some(id);
        if self.persist_routines(next, cx) && was_editing {
            self.reset_routine_form(window, cx);
        }
        cx.notify();
    }

    /// 启用 / 停用一个定时任务并落盘。
    fn toggle_routine(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) {
        let mut next = self.routines.clone();
        if !next.set_enabled(id, enabled, agents_db::now_ms()) {
            return;
        }
        self.persist_routines(next, cx);
        cx.notify();
    }

    /// 暂停 / 继续一个定时任务并落盘（与启用开关独立）。
    fn set_routine_paused(&mut self, id: &str, paused: bool, cx: &mut Context<Self>) {
        let mut next = self.routines.clone();
        if !next.set_paused(id, paused, agents_db::now_ms()) {
            return;
        }
        self.persist_routines(next, cx);
        cx.notify();
    }

    /// 记录某个 Bot 的 Agent 预设（Bot 页下拉）。
    fn set_bot_agent_preset(&mut self, name: &str, preset: &str, cx: &mut Context<Self>) {
        self.update_sidebar_nav(cx, |nav| nav.set_bot_agent_preset(name, preset));
    }

    /// 用一个 Bot 的配置开一个新会话。
    ///
    /// 工作台视图是会话的唯一真源：这里把 Bot 的 Agent 预设与开场提示词交给
    /// [`WorkbenchView::launch_session_with_agent_and_prompt`]，由它新建草稿会话、
    /// 填进 Composer 并发送。没有活动工作区时留在 Bot 页（页面上的说明已经告诉
    /// 用户先添加工作区），不假装启动成功。
    fn launch_bot(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.workbench_view.read(cx).can_launch_session() {
            cx.notify();
            return;
        }
        let config = self.app_state.read(cx).config_snapshot();
        let preset = config.sidebar_nav.bot_agent_preset(name).to_string();
        let prompt = self
            .bot_prompt_inputs
            .get(name)
            .map(|(input, _)| input.read(cx).value().to_string())
            .unwrap_or_else(|| config.sidebar_nav.bot_starter_prompt(name).to_string());
        self.navigate_to(ShellRoute::Workbench, cx);
        self.workbench_view.update(cx, |view, cx| {
            view.launch_session_with_agent_and_prompt(&preset, &prompt, window, cx);
        });
    }

    fn can_go_back(&self) -> bool {
        self.history_index > 0
    }

    fn can_go_forward(&self) -> bool {
        self.history_index + 1 < self.history.len()
    }

    fn go_back(&mut self, cx: &mut Context<Self>) {
        if !self.can_go_back() {
            return;
        }
        self.history_index -= 1;
        let previous = self.route.clone();
        self.route = self.history[self.history_index].clone();
        self.enter_route(previous);
        self.refresh_usage_if_visible(cx);
        self.refresh_artifacts_if_visible(cx);
        self.refresh_overview_if_visible(cx);
        cx.notify();
    }

    fn go_forward(&mut self, cx: &mut Context<Self>) {
        if !self.can_go_forward() {
            return;
        }
        self.history_index += 1;
        let previous = self.route.clone();
        self.route = self.history[self.history_index].clone();
        self.enter_route(previous);
        self.refresh_usage_if_visible(cx);
        self.refresh_artifacts_if_visible(cx);
        self.refresh_overview_if_visible(cx);
        cx.notify();
    }

    fn handle_sidebar_action(
        &mut self,
        action: SidebarAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            SidebarAction::Toggle => self.toggle_sidebar(cx),
            SidebarAction::SelectSettings(entry) => {
                self.settings_view
                    .update(cx, |view, cx| view.set_entry(entry, cx));
                self.navigate_to(ShellRoute::Settings, cx);
            }
            SidebarAction::NewSession => {
                self.navigate_to(ShellRoute::Workbench, cx);
                self.workbench_view
                    .update(cx, |view, cx| view.new_session_in_active_workspace(cx));
            }
            SidebarAction::OpenOverview => self.navigate_to(ShellRoute::Overview, cx),
            SidebarAction::OpenArtifacts => self.navigate_to(ShellRoute::Artifacts, cx),
            SidebarAction::OpenRoutines => self.navigate_to(ShellRoute::Routines, cx),
            SidebarAction::OpenMarketplace => self.navigate_to(ShellRoute::PluginHub, cx),
            SidebarAction::OpenUsage => self.navigate_to(ShellRoute::Usage, cx),
            SidebarAction::OpenBot => self.navigate_to(ShellRoute::Bot, cx),
            SidebarAction::OpenWorkbench => self.navigate_to(ShellRoute::Workbench, cx),
            SidebarAction::OpenSettings => self.navigate_to(ShellRoute::Settings, cx),
            SidebarAction::TogglePin => {
                // 对齐 Kettu `toggleAlwaysOnTop`：切换并持久化 `appearance.always_on_top`。
                // 注：`gpui-pre-0.3.14` 尚未提供运行时 `set_window_level` 安全 API，
                // 且工作区禁止 `unsafe_code`，此处暂不强行改原生窗口层级。
                let mut appearance = self.app_state.read(cx).appearance().clone();
                appearance.always_on_top = !appearance.always_on_top;
                self.app_state
                    .update(cx, |state, cx| state.set_appearance(appearance, cx));
            }
            SidebarAction::OpenSearch => self.toggle_command_palette(window, cx),
            SidebarAction::DismissUpdates => {
                self.update_sidebar_nav(cx, |nav| nav.update_card_dismissed = true);
            }
            SidebarAction::OpenUpdates => self.open_settings_entry(SettingsEntry::About, cx),
            SidebarAction::OpenShortcuts => self.open_settings_entry(SettingsEntry::Shortcuts, cx),
            SidebarAction::ToggleBots => {
                self.update_sidebar_nav(cx, |nav| nav.bots_expanded = !nav.bots_expanded);
            }
            SidebarAction::ToggleProjects => {
                self.update_sidebar_nav(cx, |nav| nav.projects_expanded = !nav.projects_expanded);
            }
            SidebarAction::AddBot => {
                let mut added = None;
                self.update_sidebar_nav(cx, |nav| {
                    // 新 Bot 自动带默认 Agent 预设；名称序号复用空出来的位置。
                    added = Some(nav.add_bot());
                    nav.bots_expanded = true;
                });
                if let Some(name) = added {
                    self.ensure_bot_prompt_input(&name, "", window, cx);
                }
            }
            SidebarAction::RemoveBot(name) => {
                self.update_sidebar_nav(cx, |nav| nav.remove_bot(&name));
                self.bot_prompt_inputs.remove(&name);
                if matches!(&self.bot_overlay, BotOverlay::BotMenu { bot } if bot == &name) {
                    self.bot_overlay = BotOverlay::None;
                    cx.notify();
                }
            }
            SidebarAction::ToggleBotGroup(id) => {
                self.update_sidebar_nav(cx, |nav| {
                    nav.toggle_bot_group_collapsed(&id);
                });
            }
            SidebarAction::OpenCreateBotGroup { assign_bot } => {
                self.open_bot_group_dialog(BotOverlay::CreateGroup { assign_bot }, "", window, cx);
            }
            SidebarAction::OpenRenameBotGroup(id) => {
                let name = self
                    .app_state
                    .read(cx)
                    .config_snapshot()
                    .sidebar_nav
                    .bot_group(&id)
                    .map(|group| group.name.clone());
                if let Some(name) = name {
                    self.open_bot_group_dialog(
                        BotOverlay::RenameGroup { group_id: id },
                        &name,
                        window,
                        cx,
                    );
                }
            }
            SidebarAction::OpenBotGroupMenu(id) => {
                self.bot_overlay = BotOverlay::GroupMenu { group_id: id };
                self.bot_group_error = None;
                cx.notify();
            }
            SidebarAction::OpenBotMenu(bot) => {
                self.bot_overlay = BotOverlay::BotMenu { bot };
                self.bot_group_error = None;
                cx.notify();
            }
            SidebarAction::CloseBotOverlay => {
                self.close_bot_overlay(cx);
            }
            SidebarAction::SubmitBotGroupDialog => {
                self.submit_bot_group_dialog(cx);
            }
            SidebarAction::DeleteBotGroup(id) => {
                self.update_sidebar_nav(cx, |nav| {
                    nav.delete_bot_group(&id);
                });
                if matches!(
                    &self.bot_overlay,
                    BotOverlay::GroupMenu { group_id } | BotOverlay::RenameGroup { group_id }
                        if group_id == &id
                ) {
                    self.bot_overlay = BotOverlay::None;
                    self.bot_group_error = None;
                    cx.notify();
                }
            }
            SidebarAction::MoveBotToGroup { bot, group } => {
                self.update_sidebar_nav(cx, |nav| {
                    nav.move_bot_to_group(&bot, group.as_deref());
                });
                self.bot_overlay = BotOverlay::None;
                self.bot_group_error = None;
                cx.notify();
            }
            SidebarAction::ToggleNavCustomize => {
                self.nav_customize_open = !self.nav_customize_open;
                cx.notify();
            }
            SidebarAction::ToggleNavEntry(id) => {
                self.update_sidebar_nav(cx, |nav| nav.toggle_nav(&id));
            }
            SidebarAction::MoveNavEntry { id, delta } => {
                self.update_sidebar_nav(cx, |nav| {
                    nav.move_nav(&id, delta as isize);
                });
            }
            SidebarAction::ResetNavEntries => {
                self.update_sidebar_nav(cx, |nav| nav.reset_nav());
            }
        }
    }

    fn on_toggle_sidebar_action(
        &mut self,
        _: &ToggleSidebar,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_sidebar(cx);
    }

    /// `⌘⇧W`：打开原生工作台。
    fn on_open_workbench_action(
        &mut self,
        _: &OpenWorkbench,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate_to(ShellRoute::Workbench, cx);
    }

    /// 新建工作台会话（快捷键没有工作区选择，落到当前工作区）。
    fn on_new_workbench_session_action(
        &mut self,
        _: &NewWorkbenchSession,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate_to(ShellRoute::Workbench, cx);
        self.workbench_view
            .update(cx, |view, cx| view.new_session_in_active_workspace(cx));
    }

    /// `⌘J`：切换贴底终端抽屉。
    fn on_toggle_workbench_terminal_action(
        &mut self,
        _: &ToggleWorkbenchTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate_to(ShellRoute::Workbench, cx);
        self.workbench_view
            .update(cx, |view, cx| view.toggle_terminal(window, cx));
    }

    /// `⌘\` / `Ctrl+\`：切换工作台双栏分屏。
    fn on_toggle_workbench_split_action(
        &mut self,
        _: &ToggleWorkbenchSplit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate_to(ShellRoute::Workbench, cx);
        self.toggle_workbench_split(window, cx);
    }

    /// `⌘⌥B`：开关工作台右侧上下文面板。
    fn on_toggle_workbench_context_panel_action(
        &mut self,
        _: &ToggleWorkbenchContextPanel,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate_to(ShellRoute::Workbench, cx);
        self.workbench_view
            .update(cx, |view, cx| view.toggle_context_panel(cx));
    }

    /// `⌘S`：保存右侧「代码」页当前文件（不在工作台时忽略）。
    fn on_save_workbench_file_action(
        &mut self,
        _: &SaveWorkbenchFile,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route != ShellRoute::Workbench {
            return;
        }
        self.workbench_view
            .update(cx, |view, cx| view.save_active_panel_file(cx));
    }

    /// `⌘K` / 菜单栏「视图 → 命令面板…」：呼出或收起命令面板。
    fn on_open_command_palette_action(
        &mut self,
        _: &OpenCommandPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_command_palette(window, cx);
    }

    /// 呼出 / 收起命令面板，并在收起时把键盘焦点还给壳层。
    fn toggle_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.onboarding.read(cx).is_visible() {
            return;
        }
        let opening = !self.command_palette.read(cx).is_visible();
        if opening && self.search_dialog.read(cx).is_visible() {
            // 两个覆盖层不同时叠在一起：打开命令面板前先收起搜索弹窗。
            self.search_dialog.update(cx, |dialog, cx| dialog.close(cx));
        }
        self.command_palette
            .update(cx, |palette, cx| palette.toggle(window, cx));

        if !self.command_palette.read(cx).is_visible() {
            // 输入框已随面板卸载，焦点必须落回壳层，否则后续快捷键会失去
            // 分发目标（`track_focus` 在壳层根容器上）。
            window.focus(&self.focus_handle, cx);
        }
    }

    /// `⌘⇧F` / 菜单栏「视图 → 搜索消息…」：呼出或收起全局消息搜索弹窗。
    fn on_open_search_action(
        &mut self,
        _: &OpenSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_search_dialog(window, cx);
    }

    /// 呼出 / 收起消息搜索弹窗。
    fn toggle_search_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.onboarding.read(cx).is_visible() {
            return;
        }
        let opening = !self.search_dialog.read(cx).is_visible();
        if opening && self.command_palette.read(cx).is_visible() {
            // 命令面板让位给搜索弹窗，避免两层模态同时接收键盘输入。
            self.command_palette
                .update(cx, |palette, cx| palette.close(cx));
        }
        self.search_dialog
            .update(cx, |dialog, cx| dialog.toggle(window, cx));
        if !self.search_dialog.read(cx).is_visible() {
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    /// 打开搜索弹窗里的命中：解析所属工作区后切到工作台并选中该会话。
    ///
    /// 命中只带 `session_id`，工作区归属从工作台数据库真实读取（不猜、不
    /// 缓存）；会话已被删除时如实记日志并保持当前页面。
    fn open_search_hit(&mut self, hit: MessageHit, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        let config_root = self.app_state.read(cx).config_root();
        let path = config_root.join("workbench").join("workbench.db");
        let session = if path.exists() {
            agents_db::Db::open(&path).ok().and_then(|db| {
                agents_db::SessionRepo::new(db)
                    .get(&hit.session_id)
                    .ok()
                    .flatten()
            })
        } else {
            None
        };
        let Some(session) = session else {
            tracing::warn!(
                session_id = %hit.session_id,
                "搜索结果对应的会话已不存在，无法打开"
            );
            return;
        };
        self.resume_board_session(session.workspace_id, session.id, cx);
        cx.notify();
    }

    /// 记录命令面板最近执行的命令，并走 `AppState` 的常规防抖落盘。
    ///
    /// 必须在命令分发之后调用：主题 / 毛玻璃 / 减弱动态效果等命令会同步写入
    /// 配置，先取快照再覆盖会把刚做的改动冲掉。
    fn record_recent_command(&mut self, storage_key: &str, cx: &mut Context<Self>) {
        let mut config = self.app_state.read(cx).config_snapshot();
        if config.command_palette.record_recent(storage_key) {
            self.app_state
                .update(cx, |state, cx| state.replace_config(config, cx));
        }
    }

    /// 执行命令面板里的命令。
    ///
    /// `CommandPalette` 已经把调用推迟到它自己的更新结束之后，因此这里可以
    /// 安全地改壳层状态；仍会回读壳层实体的接口（托盘 / 服务层）再各自推迟
    /// 一拍，避免在 `ShellView` 更新期间重入。
    fn run_command(&mut self, id: CommandId, window: &mut Window, cx: &mut Context<Self>) {
        tracing::debug!(?id, "执行命令");
        let storage_key = id.storage_key();
        // 面板关掉了，先把焦点收回壳层。
        window.focus(&self.focus_handle, cx);

        match id {
            CommandId::OpenSettingsGeneral => {
                self.open_settings_entry(SettingsEntry::General, cx);
            }
            CommandId::OpenSettingsAppearance => {
                self.open_settings_entry(SettingsEntry::Appearance, cx);
            }
            CommandId::OpenSettingsChat => {
                self.open_settings_entry(SettingsEntry::Chat, cx);
            }
            CommandId::OpenSettingsAgents => self.open_agents_settings(cx),
            CommandId::OpenSettingsMcpServers => {
                self.open_settings_entry(SettingsEntry::McpServers, cx);
            }
            CommandId::OpenSettingsWorkflows => {
                self.open_settings_entry(SettingsEntry::Workflows, cx);
            }
            CommandId::OpenSettingsNotifications => {
                self.open_settings_entry(SettingsEntry::Notifications, cx);
            }
            CommandId::OpenSettingsLayout => {
                self.open_settings_entry(SettingsEntry::LayoutAndTabs, cx);
            }
            CommandId::OpenSettingsShortcuts => {
                self.open_settings_entry(SettingsEntry::Shortcuts, cx);
            }
            CommandId::OpenSettingsAbout => self.open_settings_entry(SettingsEntry::About, cx),
            CommandId::OpenSettingsConfigIo => {
                self.open_settings_entry(SettingsEntry::ConfigImportExport, cx);
            }
            CommandId::OpenSettingsReset => {
                self.open_settings_entry(SettingsEntry::ResetAndCleanup, cx);
            }
            CommandId::OpenWorkbench => self.navigate_to(ShellRoute::Workbench, cx),
            CommandId::NewWorkbenchSession => {
                self.navigate_to(ShellRoute::Workbench, cx);
                self.workbench_view
                    .update(cx, |view, cx| view.new_session_in_active_workspace(cx));
            }
            CommandId::OpenSearchMessages => {
                self.command_palette
                    .update(cx, |palette, cx| palette.close(cx));
                self.search_dialog
                    .update(cx, |dialog, cx| dialog.open(window, cx));
                cx.notify();
            }
            CommandId::OpenOverview => self.navigate_to(ShellRoute::Overview, cx),
            CommandId::OpenArtifacts => self.navigate_to(ShellRoute::Artifacts, cx),
            CommandId::OpenRoutines => self.navigate_to(ShellRoute::Routines, cx),
            CommandId::OpenUsage => self.navigate_to(ShellRoute::Usage, cx),
            CommandId::OpenBot => self.navigate_to(ShellRoute::Bot, cx),
            CommandId::ToggleWorkbenchTerminal => {
                self.navigate_to(ShellRoute::Workbench, cx);
                self.workbench_view
                    .update(cx, |view, cx| view.toggle_terminal(window, cx));
            }
            CommandId::ToggleWorkbenchContextPanel => {
                self.navigate_to(ShellRoute::Workbench, cx);
                self.workbench_view
                    .update(cx, |view, cx| view.toggle_context_panel(cx));
            }
            CommandId::ToggleWorkbenchSplit => {
                self.navigate_to(ShellRoute::Workbench, cx);
                self.toggle_workbench_split(window, cx);
            }
            CommandId::OpenPluginHub => self.navigate_to(ShellRoute::PluginHub, cx),
            // 插件页面的入口由插件中心动态产出：停用后命令随 Rail 一起消失。
            CommandId::OpenPluginPage(plugin_id) => {
                self.navigate_to(ShellRoute::Plugin(plugin_id), cx);
            }
            CommandId::OpenPluginSettings { id, name } => {
                self.open_settings_entry(SettingsEntry::PluginSettings { id, name }, cx);
            }
            CommandId::ToggleSidebar => self.toggle_sidebar(cx),
            CommandId::ThemeLight => self.set_theme_mode(ThemeMode::Light, window, cx),
            CommandId::ThemeDark => self.set_theme_mode(ThemeMode::Dark, window, cx),
            CommandId::ThemeSystem => self.set_theme_mode(ThemeMode::System, window, cx),
            CommandId::ToggleVibrancy => {
                let mut appearance = self.app_state.read(cx).appearance().clone();
                appearance.sidebar_vibrancy = !appearance.sidebar_vibrancy;
                crate::settings::apply_appearance(&self.app_state, appearance, Some(window), cx);
            }
            CommandId::ToggleReduceMotion => {
                let next = !self.app_state.read(cx).user_reduce_motion();
                self.app_state
                    .update(cx, |state, cx| state.set_reduce_motion(next, cx));
            }
            // 下面三条会回读壳层实体（落盘 / 跳设置页 / 发通知），在当前
            // `update` 里直接调用会触发 GPUI 的重入保护，统一推迟一拍。
            CommandId::CheckForUpdates => cx.defer(crate::tray::check_for_updates),
            CommandId::SendTestNotification => {
                cx.defer(crate::services::send_test_notification);
            }
            CommandId::Quit => cx.defer(crate::tray::quit),
        }
        self.record_recent_command(&storage_key, cx);
    }

    /// 显式设置明暗模式（命令面板的「浅色 / 深色 / 跟随系统」）。
    fn set_theme_mode(&mut self, mode: ThemeMode, window: &mut Window, cx: &mut Context<Self>) {
        let mut appearance = self.app_state.read(cx).appearance().clone();
        if appearance.mode == mode {
            return;
        }
        appearance.mode = mode;
        crate::settings::apply_appearance(&self.app_state, appearance, Some(window), cx);
    }

    /// `⌘[`：后退。
    fn on_navigate_back_action(
        &mut self,
        _: &NavigateBack,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.go_back(cx);
    }

    fn on_navigate_forward_action(
        &mut self,
        _: &NavigateForward,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.go_forward(cx);
    }

    /// `⌘⇧D`：按**当前实际渲染**的明暗切到另一种显式模式。
    ///
    /// 「跟随系统」时先解析系统明暗，再落到相反的显式模式：用户按快捷键
    /// 就是想马上看到颜色变化，不能继续依赖系统。
    fn on_toggle_theme_mode_action(
        &mut self,
        _: &ToggleThemeMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use melody_core::ThemeMode;

        let mut appearance = self.app_state.read(cx).appearance().clone();
        let dark = crate::theme_bridge::resolve_component_mode(appearance.mode, cx).is_dark();
        appearance.mode = if dark {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        };
        // 统一收口：写 `AppState`（防抖落盘）+ 刷新组件主题与窗口材质。
        crate::settings::apply_appearance(&self.app_state, appearance, Some(window), cx);
    }

    /// 工作台路由的主卡片：单窗格直接渲染主工作台；分屏时并排渲染主窗格与紧凑次窗格。
    fn render_workbench_card(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if !self.workbench_split.is_open() {
            return self.workbench_view.clone().into_any_element();
        }
        let Some(secondary) = self.workbench_secondary.clone() else {
            return self.workbench_view.clone().into_any_element();
        };
        let primary = self.workbench_view.clone().into_any_element();
        let secondary = secondary.into_any_element();
        let ratio = self.workbench_split.ratio();
        let dragging = self.workbench_split.is_dragging();
        let extent = Rc::clone(&self.split_extent);
        let accent = cx.theme().primary;
        let border = cx.theme().border;
        let on_begin_drag = cx.listener(Self::begin_split_drag);
        split_pane::render_split_pane(
            primary,
            secondary,
            ratio,
            dragging,
            extent,
            accent,
            border,
            on_begin_drag,
        )
    }

    /// 当前路由对应的主卡片内容。
    ///
    /// 入场动画 id 由「路由 key + 切换代次」拼成：同一路由内的普通重绘（输入
    /// 搜索词、勾选列表项、窗口失焦）拿到的 id 不变，动画不会重播。
    fn render_card(
        &mut self,
        route: &ShellRoute,
        motion_enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let dispatch = sidebar_dispatch(cx.weak_entity());
        let content = match route {
            ShellRoute::Workbench => self.render_workbench_card(cx),
            ShellRoute::PluginHub => self.plugin_hub_view.clone().into_any_element(),
            ShellRoute::Settings => self.settings_view.clone().into_any_element(),
            ShellRoute::Overview => {
                let state = self.app_state.read(cx);
                let actions = page_actions_from(&dispatch);
                let weak = cx.weak_entity();
                let board_query = self.board_search_input.read(cx).value().to_string();
                OverviewPage {
                    data: OverviewData {
                        enabled_plugins: self.plugin_center.read(cx).enabled_summaries(cx).len(),
                        agents: state.agent_catalog().len(),
                        workspace: self.overview_workspace.clone(),
                        session: self.overview_session.clone(),
                        board: self.session_board.clone(),
                    },
                    actions,
                    on_refresh_board: session_board_refresh_handler(weak.clone()),
                    on_resume_session: session_board_resume_handler(weak.clone()),
                    board_search: self.board_search_input.clone(),
                    board_view: BoardViewState {
                        query: board_query,
                        status: self.board_status_filter,
                        sort: self.board_sort,
                        workspace_id: self.board_workspace_filter.clone(),
                    },
                    on_board_status_filter: session_board_status_filter_handler(weak.clone()),
                    on_board_sort: session_board_sort_handler(weak.clone()),
                    on_board_workspace: session_board_workspace_handler(weak.clone()),
                    on_board_clear_filters: session_board_clear_filters_handler(weak),
                    palette: ShellPalette::new(cx, state.appearance()),
                    motion_enabled,
                }
                .into_any_element()
            }
            ShellRoute::Artifacts => {
                let weak = cx.weak_entity();
                ArtifactsPage {
                    data: self.artifacts.clone(),
                    actions: page_actions_from(&dispatch),
                    on_refresh: artifacts_refresh_handler(weak.clone()),
                    preview: self.artifacts_preview.clone(),
                    on_open: artifact_open_handler(weak.clone()),
                    on_close_preview: artifact_close_handler(weak),
                    palette: ShellPalette::new(cx, self.app_state.read(cx).appearance()),
                    motion_enabled,
                }
                .into_any_element()
            }
            ShellRoute::Routines => {
                let (presets, bots, appearance) = {
                    let state = self.app_state.read(cx);
                    let nav = state.config_snapshot().sidebar_nav;
                    let bots = nav
                        .bot_names()
                        .iter()
                        .map(|name| BotEntry {
                            name: name.clone(),
                            agent_preset: nav.bot_agent_preset(name).to_string(),
                            starter_prompt: nav.bot_starter_prompt(name).to_string(),
                        })
                        .collect();
                    (bot_preset_choices(state), bots, state.appearance().clone())
                };
                let weak = cx.weak_entity();
                RoutinesPage {
                    routines: self.routines.routines.clone(),
                    presets,
                    bots,
                    now_ms: agents_db::now_ms(),
                    editing: self.routine_editing.clone(),
                    form_name: self.routine_name_input.clone(),
                    form_prompt: self.routine_prompt_input.clone(),
                    form_schedule_kind: self.routine_schedule_kind,
                    form_interval: self.routine_interval_input.clone(),
                    form_time: self.routine_time_input.clone(),
                    form_timezone: self.routine_timezone_input.clone(),
                    form_at: self.routine_at_input.clone(),
                    form_preset: self.routine_preset.clone(),
                    form_bot: self.routine_bot.clone(),
                    form_error: self.routine_error.clone(),
                    actions: RoutinesPageActions {
                        on_save: routine_save_handler(weak.clone()),
                        on_cancel: routine_cancel_handler(weak.clone()),
                        on_edit: routine_edit_handler(weak.clone()),
                        on_delete: routine_delete_handler(weak.clone()),
                        on_toggle: routine_toggle_handler(weak.clone()),
                        on_set_paused: routine_pause_handler(weak.clone()),
                        on_select_preset: routine_preset_handler(weak.clone()),
                        on_select_bot: routine_bot_handler(weak.clone()),
                        on_select_schedule_kind: routine_schedule_kind_handler(weak.clone()),
                        on_workbench: sidebar_click(&dispatch, SidebarAction::OpenWorkbench),
                    },
                    palette: ShellPalette::new(cx, &appearance),
                    motion_enabled,
                }
                .into_any_element()
            }
            ShellRoute::Usage => {
                let state = self.app_state.read(cx);
                let weak_mode = cx.weak_entity();
                UsagePage {
                    data: self.usage.clone(),
                    vendor_quotas: self.vendor_quotas.cards().into_iter().cloned().collect(),
                    vendor_quota_fetching: self.vendor_quota_fetching,
                    show_remaining: self.usage_show_remaining,
                    on_toggle_remaining: Rc::new(move |remaining, cx| {
                        let _ = weak_mode.update(cx, |view, cx| {
                            view.usage_show_remaining = remaining;
                            cx.notify();
                        });
                    }),
                    budget: state.config_snapshot().usage.monthly_budget(),
                    budget_input: self.usage_budget_input.clone(),
                    budget_error: self.usage_budget_error.clone(),
                    on_save_budget: usage_budget_save_handler(cx.weak_entity()),
                    on_clear_budget: usage_budget_clear_handler(cx.weak_entity()),
                    actions: page_actions_from(&dispatch),
                    on_refresh: usage_refresh_handler(cx.weak_entity()),
                    palette: ShellPalette::new(cx, state.appearance()),
                    motion_enabled,
                }
                .into_any_element()
            }
            ShellRoute::Bot => {
                let (config, presets, appearance) = {
                    let state = self.app_state.read(cx);
                    (
                        state.config_snapshot(),
                        bot_preset_choices(state),
                        state.appearance().clone(),
                    )
                };
                let names = config.sidebar_nav.bots.clone();
                // 配置导入 / 外部修改后补齐输入框，并清掉已删除 Bot 的旧输入框。
                self.bot_prompt_inputs
                    .retain(|name, _| names.iter().any(|bot| bot == name));
                for name in &names {
                    let initial = config.sidebar_nav.bot_starter_prompt(name).to_string();
                    self.ensure_bot_prompt_input(name, &initial, window, cx);
                }
                let bots = names
                    .iter()
                    .map(|name| BotEntry {
                        name: name.clone(),
                        agent_preset: config.sidebar_nav.bot_agent_preset(name).to_string(),
                        starter_prompt: config.sidebar_nav.bot_starter_prompt(name).to_string(),
                    })
                    .collect();
                let prompt_inputs = self
                    .bot_prompt_inputs
                    .iter()
                    .map(|(name, (input, _))| (name.clone(), input.clone()))
                    .collect();
                let can_launch = self.workbench_view.read(cx).has_active_workspace();
                BotPage {
                    bots,
                    presets,
                    prompt_inputs,
                    can_launch,
                    actions: BotPageActions {
                        on_add: sidebar_click(&dispatch, SidebarAction::AddBot),
                        on_remove: bot_remove_handler(&dispatch),
                        on_select_preset: bot_preset_handler(cx.weak_entity()),
                        on_launch: bot_launch_handler(cx.weak_entity()),
                        on_workbench: sidebar_click(&dispatch, SidebarAction::OpenWorkbench),
                    },
                    palette: ShellPalette::new(cx, &appearance),
                    motion_enabled,
                }
                .into_any_element()
            }
            ShellRoute::Plugin(plugin_id) => self
                .plugin_pages
                .get(plugin_id)
                .map(|page| page.clone().into_any_element())
                .unwrap_or_else(|| self.render_missing_plugin(plugin_id, cx)),
        };

        animated_enter(
            transition_id("route-card", &route.key(), self.generations.card),
            motion_enabled,
            content,
        )
    }
}

impl Render for ShellView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 通知点击：激活窗口并切到对应插件页（插件中心在后台线程收到点击后
        // 只记一个待办，跳转必须发生在渲染线程）。
        if let Some(plugin_id) = self
            .plugin_center
            .update(cx, |center, _| center.take_pending_open_plugin())
        {
            cx.activate(true);
            self.navigate_to(ShellRoute::Plugin(plugin_id), cx);
        }
        // 用户关掉插件子窗口：把 `WindowClosed` 派发给插件并清掉宿主侧登记。
        // 每帧一次、队列为空时是空操作，不引入定时器。
        self.plugin_center
            .update(cx, |center, cx| center.flush_closed_windows(cx));
        if self.workbench_split.drag_started() && !cx.has_active_drag() {
            self.workbench_split.end_drag();
            self.persist_workbench_split(cx);
        }
        let (appearance, stored_collapsed, configured_width) = {
            let state = self.app_state.read(cx);
            (
                state.appearance().clone(),
                state.sidebar_collapsed(),
                state.sidebar_width(),
            )
        };
        // 「减弱动态效果」为全局总开关：所有过渡都在这里一次性退化。
        let motion_enabled = !appearance.reduce_motion;

        // 当前路由是否拥有中间侧栏：只有声明了 `ViewNode::Page { sidebar: Some(..) }`
        // 的插件路由才算「有侧栏」，其余一律自动全宽。这里不克隆视图树，
        // 只在读锁范围内做一次判定。
        let has_sidebar = match &self.route {
            ShellRoute::Plugin(plugin_id) => {
                let center = self.plugin_center.read(cx);
                route_has_sidebar(&self.route, center.host().view(plugin_id))
            }
            _ => route_has_sidebar(&self.route, None),
        };
        // 插件可以通过 `Page.sidebar_width` 定制填充式布局的侧栏初值；
        // 只在首次进入该路由、且用户尚未手动定宽时生效。声明值统一走
        // `clamp_sidebar_width`，且绝不写回 `AppState`，不会污染其他路由。
        let declared_width = match &self.route {
            ShellRoute::Plugin(plugin_id) => self
                .plugin_center
                .read(cx)
                .host()
                .view(plugin_id)
                .and_then(page_sidebar_width),
            _ => None,
        };
        let configured_width = self
            .sidebar_route_width
            .resolve(&self.route, declared_width)
            .unwrap_or(configured_width);
        // 有效折叠态：只影响本次渲染，**不写回** `AppState`（用户偏好原样保留）。
        let nav_peek_enabled = self
            .app_state
            .read(cx)
            .config_snapshot()
            .sidebar_nav
            .sidebar_hover;
        if !stored_collapsed || !has_sidebar || !nav_peek_enabled {
            self.sidebar_peek_open = false;
        }
        let collapsed =
            effective_collapsed(stored_collapsed && !self.sidebar_peek_open, has_sidebar);

        // 侧栏宽度插值：每帧重试目标（目标未变则内部直接返回），正在途中就
        // 请求下一帧。动画中间值只活在这个状态机里，绝不回写 `AppState`。
        let now = Instant::now();
        let sidebar_target = if collapsed { 0.0 } else { configured_width };
        self.sidebar_motion
            .retarget(sidebar_target, now, !motion_enabled);
        let animated_width = self.sidebar_motion.value_at(now);
        if self.sidebar_motion.is_running(now) {
            window.request_animation_frame();
        }
        // 侧栏内容透明度跟着宽度走：收起时内容同步淡出，不会在最后 1px 才消失。
        let sidebar_opacity = sidebar_content_opacity(animated_width, configured_width);
        // 收起进度（0 = 完全展开，1 = 完全收起）：折叠态顶栏高度与卡片留白都按它插值。
        let collapse_progress = 1.0 - sidebar_opacity;

        let palette = ShellPalette::new(cx, &appearance);
        // 壳层铬（Icon Rail / 侧栏 / 分割条 / 折叠态顶栏 / 主卡片外留白）
        // 统一只画一层：全部收口到根容器的这一层蒙层上，子视图一律透明。
        // 开启毛玻璃时这一层带 alpha，透出窗口底层材质；关闭毛玻璃时
        // `palette.sidebar_bg` 自身不透明，不会让 macOS 把窗口画成黑色。
        let shell = cx.entity().downgrade();

        let on_switch_route: RouteHandler = {
            let shell = shell.clone();
            Rc::new(
                move |route: ShellRoute, _: &ClickEvent, _: &mut Window, cx: &mut App| {
                    let _ = shell.update(cx, |this, cx| this.navigate_to(route, cx));
                },
            )
        };

        let on_toggle_sidebar = {
            let shell = shell.clone();
            Rc::new(move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                let _ = shell.update(cx, |this, cx| this.toggle_sidebar(cx));
            })
        };

        // 历史栈为空的一侧传入 `None`，顶栏按钮据此呈禁用态。
        let on_back: Option<ClickHandler> = if self.can_go_back() {
            let shell = shell.clone();
            Some(Rc::new(
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    let _ = shell.update(cx, |this, cx| this.go_back(cx));
                },
            ))
        } else {
            None
        };
        let on_forward: Option<ClickHandler> = if self.can_go_forward() {
            let shell = shell.clone();
            Some(Rc::new(
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    let _ = shell.update(cx, |this, cx| this.go_forward(cx));
                },
            ))
        } else {
            None
        };

        let on_sidebar_action: SidebarActionHandler = {
            let shell = shell.clone();
            Rc::new(
                move |action: SidebarAction, _: &ClickEvent, window: &mut Window, cx: &mut App| {
                    let _ = shell.update(cx, |this, cx| {
                        this.handle_sidebar_action(action, window, cx)
                    });
                },
            )
        };

        // 分割条：零宽占位容器 + 1px 细线 + 9px 透明命中带（左右各 4px 重叠）。
        //
        // 布局宽度为 0，所以侧栏与主卡片的距离与折叠动画的计算完全无关；
        // 命中带够宽才拖得动，1px 细线则保证常态下依然「无硬分割线」。
        let divider = {
            let accent = cx.theme().primary;
            let border = cx.theme().border;
            let dragging = cx.has_active_drag();
            // 拖拽中用强调色，悬停时用极淡的描边色，闲置时完全透明。
            let line_color = if dragging {
                accent.alpha(0.55)
            } else {
                transparent_black()
            };
            let hover_color = border.alpha(0.55);

            div()
                .id("melody-shell-divider-slot")
                .w(px(0.))
                .h_full()
                .flex_shrink_0()
                .relative()
                .child(
                    div()
                        .id("melody-shell-divider-line")
                        .absolute()
                        .left(px(-0.5))
                        .top_0()
                        .w(px(1.))
                        .h_full()
                        .bg(line_color)
                        .group_hover("melody-shell-divider", move |style| style.bg(hover_color)),
                )
                .child(
                    div()
                        .id("melody-shell-divider-band")
                        .group("melody-shell-divider")
                        .absolute()
                        .left(px(-4.))
                        .top_0()
                        .w(px(9.))
                        .h_full()
                        .cursor_col_resize()
                        .on_mouse_down(MouseButton::Left, cx.listener(Self::begin_sidebar_drag))
                        .on_drag(SidebarDragHandle, |_, _, _, cx| {
                            cx.new(|_| SidebarDragHandle)
                        }),
                )
                .into_any_element()
        };

        let mode = self.route.sidebar_mode();
        // 侧栏模式切换（工作区 ↔ 设置 ↔ 插件）的入场动画：id 带模式代次，
        // 因此在同一模式里打字 / 勾选不会重播；插件之间切换时用插件 id 作 key，
        // 侧栏内容整体重新淡入。
        let sidebar_anim_key = match &self.route {
            ShellRoute::Plugin(plugin_id) => format!("plugin-{plugin_id}"),
            _ => mode.key().to_string(),
        };
        // 收起动画期间沿用上一个插件的侧栏内容（见 `last_sidebar_plugin`）。
        let sidebar_plugin_id = match &self.route {
            ShellRoute::Plugin(plugin_id) if has_sidebar => Some(plugin_id.clone()),
            ShellRoute::Plugin(_) if animated_width > 0.5 => self.last_sidebar_plugin.clone(),
            _ => None,
        };
        if has_sidebar {
            if let ShellRoute::Plugin(plugin_id) = &self.route {
                self.last_sidebar_plugin = Some(plugin_id.clone());
            }
        }
        let plugin_sidebar = sidebar_plugin_id.as_deref().and_then(|plugin_id| {
            {
                self.plugin_sidebars.get(plugin_id).map(|sidebar| {
                    let plugin_id = plugin_id.to_string();
                    let (name, has_settings) = {
                        let center = self.plugin_center.read(cx);
                        let plugin = center.host().plugin(&plugin_id);
                        (
                            plugin
                                .map(|plugin| plugin.manifest.name.clone())
                                .unwrap_or_else(|| plugin_id.clone()),
                            plugin
                                .map(|plugin| !plugin.manifest.settings.is_empty())
                                .unwrap_or(false),
                        )
                    };
                    let on_reload: ClickHandler = {
                        let center = self.plugin_center.clone();
                        let plugin_id = plugin_id.clone();
                        Rc::new(move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                            center.update(cx, |center, cx| {
                                center.reload(&plugin_id, cx);
                            });
                        })
                    };
                    let on_settings: Option<ClickHandler> = has_settings.then(|| {
                        let shell = shell.clone();
                        let plugin_id = plugin_id.clone();
                        let handler: ClickHandler =
                            Rc::new(move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                                let _ = shell.update(cx, |this, cx| {
                                    let name = this
                                        .plugin_center
                                        .read(cx)
                                        .host()
                                        .plugin(&plugin_id)
                                        .map(|plugin| plugin.manifest.name.clone())
                                        .unwrap_or_else(|| plugin_id.clone());
                                    this.open_settings_entry(
                                        SettingsEntry::PluginSettings {
                                            id: plugin_id.clone(),
                                            name,
                                        },
                                        cx,
                                    );
                                });
                            });
                        handler
                    });
                    PluginSidebar {
                        name,
                        content: sidebar.clone().into_any_element(),
                        on_reload,
                        on_settings,
                    }
                })
            }
        });
        // Kettu 侧栏的两个折叠分组：显隐走 `PresenceTransition`（固定时长，
        // 播完即停帧），`reduce_motion` 时瞬切。
        let nav_settings = self.app_state.read(cx).config_snapshot().sidebar_nav;
        self.bots_presence
            .set_open(nav_settings.bots_expanded, now, !motion_enabled);
        self.projects_presence
            .set_open(nav_settings.projects_expanded, now, !motion_enabled);
        if self.bots_presence.is_running(now) || self.projects_presence.is_running(now) {
            window.request_animation_frame();
        }

        // Bot 分组弹层：目标已删除 / 切走路由 / 收起侧栏时自动关闭；显隐走
        // `PresenceTransition`（有限时长、双向），`reduce_motion` 时瞬切。
        let overlay_target_valid = match &self.bot_overlay {
            BotOverlay::None | BotOverlay::CreateGroup { .. } => true,
            BotOverlay::RenameGroup { group_id } | BotOverlay::GroupMenu { group_id } => {
                nav_settings
                    .bot_groups
                    .iter()
                    .any(|group| &group.id == group_id)
            }
            BotOverlay::BotMenu { bot } => nav_settings.bots.iter().any(|name| name == bot),
        };
        if !overlay_target_valid {
            self.bot_overlay = BotOverlay::None;
            self.bot_group_error = None;
        }
        if self.bot_overlay != BotOverlay::None && (mode != SidebarMode::Workbench || collapsed) {
            self.bot_overlay = BotOverlay::None;
            self.bot_group_error = None;
        }
        self.bot_overlay_presence.set_open(
            self.bot_overlay != BotOverlay::None,
            now,
            !motion_enabled,
        );
        if self.bot_overlay_presence.is_running(now) {
            window.request_animation_frame();
        }

        // 侧栏导航自定义菜单：只在工作台侧栏展开时存在；切走路由或收起
        // 侧栏时自动关闭。显隐走 `PresenceTransition`（有限时长、双向），
        // `reduce_motion` 时瞬切。
        if self.nav_customize_open && (mode != SidebarMode::Workbench || collapsed) {
            self.nav_customize_open = false;
        }
        self.nav_customize_presence
            .set_open(self.nav_customize_open, now, !motion_enabled);
        if self.nav_customize_presence.is_running(now) {
            window.request_animation_frame();
        }

        // 更新卡只由真实的更新状态驱动：没有可用版本时整卡不出现。
        let (update_count, update_detail) = match crate::services::AppServices::get(cx)
            .map(|services| services.updater.read(cx).state().clone())
        {
            Some(UpdateState::Available(release)) | Some(UpdateState::ReadyToRestart(release)) => {
                (1, format!("v{} 已可安装", release.version))
            }
            _ => (0, String::new()),
        };
        let always_on_top = self.app_state.read(cx).appearance().always_on_top;
        let workbench = (mode == SidebarMode::Workbench).then(|| WorkbenchSidebarData {
            active: workbench_nav_for(&self.route),
            pinned: always_on_top,
            display_name: nav_settings.display_name.clone(),
            bot_sections: bot_group_sections(
                &nav_settings.bots,
                &nav_settings.bot_groups,
                &nav_settings.bot_group_members,
            ),
            bots_mounted: self.bots_presence.is_mounted(now),
            bots_progress: self.bots_presence.progress(now),
            bots_expanded: nav_settings.bots_expanded,
            projects_mounted: self.projects_presence.is_mounted(now),
            projects_progress: self.projects_presence.progress(now),
            projects_expanded: nav_settings.projects_expanded,
            update_count,
            update_detail,
            update_card_dismissed: nav_settings.update_card_dismissed,
            usage_badge: self.usage_badge.clone(),
            nav_order: nav_settings.nav_order.clone(),
            nav_hidden: nav_settings.nav_hidden.clone(),
            nav_customize_open: self.nav_customize_open,
            toolbar_show_history: nav_settings.toolbar_show_history,
            toolbar_show_pin: nav_settings.toolbar_show_pin,
            toolbar_show_search: nav_settings.toolbar_show_search,
            toolbar_show_new_session: nav_settings.toolbar_show_new_session,
            // 项目 / 会话列表复用工作台原生树（含它自己的真实空状态）。
            workbench_tree: self.workbench_sidebar.clone().into_any_element(),
        });

        let sidebar_content = animated_enter(
            transition_id(
                "sidebar-mode",
                &sidebar_anim_key,
                self.generations.sidebar_mode,
            ),
            motion_enabled,
            SidebarView {
                mode,
                collapsed,
                // 插件管理页自己也会切到插件设置子页，侧栏高亮必须读设置视图
                // 的当前入口，而不是壳层里那份可能过期的副本。
                active_settings: self.settings_view.read(cx).entry().clone(),
                // 设置侧栏要列出全部声明了设置项的插件（禁用状态也可以先改配置）；
                // Icon Rail 与 ⌘K 只列已启用的，见 `plugin_summaries`。
                plugins: self.plugin_center.read(cx).summaries(cx),
                settings_search: if mode == SidebarMode::Settings {
                    Some(self.settings_search.clone())
                } else {
                    None
                },
                plugin: plugin_sidebar,
                workbench,
                motion_enabled,
                palette: palette.clone(),
                on_action: on_sidebar_action.clone(),
                on_back,
                on_forward,
                drag_state: self.drag_state.clone(),
            }
            .into_any_element(),
        );
        // 内容始终按保存的完整宽度排版，只让外层容器变窄并被裁切：这样
        // 侧栏内部不会每帧重排，观感上也更像“抽屉”而不是“压扁”。
        let sidebar = div()
            .id("melody-sidebar-content")
            .w(px(configured_width))
            .h_full()
            .opacity(sidebar_opacity)
            .child(sidebar_content)
            .into_any_element();

        let rail_select = on_switch_route.clone();
        let rail_plugins = self.plugin_summaries(cx);
        let rail_settings = self.app_state.read(cx).plugins_settings().clone();
        let rail_sections = rail_plugin_sections(&rail_plugins, &self.route, |plugin_id| {
            rail_settings.is_rail_pinned(plugin_id)
        });
        let marketplace_visible =
            sidebar::is_marketplace_visible(&nav_settings.nav_order, &nav_settings.nav_hidden);
        let rail_bottom = effective_rail_bottom_entries(mode, collapsed, marketplace_visible);

        // 拖拽结束（没有活动拖拽）后清掉插入指示；松手 / 离开 Rail 时也走这里。
        if !cx.has_active_drag() && self.rail_drop_target.take().is_some() {
            cx.notify();
        }

        // `...` 菜单：插件全部被卸载 / 停用时自动收起，避免留一个空菜单。
        if self.rail_menu_open && rail_plugins.is_empty() {
            self.rail_menu_open = false;
            self.rail_menu_hover = None;
        }
        self.rail_menu_presence
            .set_open(self.rail_menu_open, now, !motion_enabled);
        if self.rail_menu_presence.is_running(now) {
            window.request_animation_frame();
        }
        let rail_menu_scrim = cx.listener(Self::on_rail_menu_scrim);
        let rail_menu_layer = self.rail_menu_presence.is_mounted(now).then(|| {
            let rows: Vec<rail_menu::RailMenuRow> = rail_plugins
                .iter()
                .map(|plugin| rail_menu::RailMenuRow {
                    id: plugin.id.clone(),
                    label: plugin.name.clone(),
                    icon_source: crate::plugins::icon_asset::PluginIconSource::for_plugin(
                        &plugin.icon,
                        plugin.custom_icon_path.as_deref(),
                    ),
                    pinned: rail_settings.is_rail_pinned(&plugin.id),
                })
                .collect();
            self.render_rail_menu(
                rows,
                self.rail_menu_presence.progress(now),
                rail_menu_scrim,
                build_rail_menu_handlers(&shell),
            )
        });

        // 侧栏导航自定义浮层：紧贴侧栏滑杆按钮下方，遮罩负责点外部关闭。
        let nav_customize_scrim = cx.listener(Self::on_nav_customize_scrim);
        let nav_customize_layer = self.nav_customize_presence.is_mounted(now).then(|| {
            let entries = nav_customize_entries(&nav_settings.nav_order, &nav_settings.nav_hidden);
            let visible_rows = entries.iter().filter(|entry| entry.visible).count() + 1;
            let origin = nav_customize_menu_origin(visible_rows);
            self.render_nav_customize_menu(
                entries,
                origin,
                self.nav_customize_presence.progress(now),
                on_sidebar_action.clone(),
                nav_customize_scrim,
            )
        });

        let bot_overlay_scrim = cx.listener(Self::on_bot_overlay_scrim);
        let bot_overlay_layer = self.bot_overlay_presence.is_mounted(now).then(|| {
            self.render_bot_overlay(
                self.bot_overlay_presence.progress(now),
                &nav_settings,
                &on_sidebar_action,
                bot_overlay_scrim,
                cx,
            )
        });

        self.account_menu_presence
            .set_open(self.account_menu_open, now, !motion_enabled);
        if self.account_menu_presence.is_running(now) {
            window.request_animation_frame();
        }
        let account_menu_scrim = cx.listener(Self::on_account_menu_scrim);
        let account_menu_layer = self.account_menu_presence.is_mounted(now).then(|| {
            self.render_account_menu_layer(
                &nav_settings.display_name,
                self.account_menu_presence.progress(now),
                account_menu_scrim,
                on_sidebar_action.clone(),
                shell.clone(),
                cx,
            )
        });

        let on_rail_toggle_menu: icon_rail::RailMenuHandler = {
            let shell = shell.clone();
            Rc::new(move |event, window, cx| {
                let _ = shell.update(cx, |this, cx| this.toggle_rail_menu(event, window, cx));
            })
        };
        self.plan_ring_presence
            .set_open(self.plan_ring_open, now, !motion_enabled);
        if self.plan_ring_presence.is_running(now) {
            window.request_animation_frame();
        }
        let plan_ring_props = self.build_plan_ring_props(cx);
        let plan_ring_scrim = cx.listener(Self::on_plan_ring_scrim);
        let plan_ring_layer = self.plan_ring_presence.is_mounted(now).then(|| {
            self.render_plan_ring_layer(
                &plan_ring_props,
                self.plan_ring_presence.progress(now),
                plan_ring_scrim,
                on_sidebar_action.clone(),
                shell.clone(),
                cx,
            )
        });

        self.plan_ring_hover_presence.set_open(
            self.plan_ring_hover_open && !self.plan_ring_open,
            now,
            !motion_enabled,
        );
        if self.plan_ring_hover_presence.is_running(now) {
            window.request_animation_frame();
        }
        let plan_ring_hover_layer =
            (!self.plan_ring_open && self.plan_ring_hover_presence.is_mounted(now)).then(|| {
                self.render_plan_ring_hover_layer(
                    &plan_ring_props,
                    self.plan_ring_hover_presence.progress(now),
                    cx,
                )
            });

        let on_rail_toggle_account_menu: icon_rail::RailMenuHandler = {
            let shell = shell.clone();
            Rc::new(move |event, window, cx| {
                let _ = shell.update(cx, |this, cx| this.toggle_account_menu(event, window, cx));
            })
        };
        let on_rail_toggle_plan_ring: icon_rail::RailMenuHandler = {
            let shell = shell.clone();
            Rc::new(move |event, window, cx| {
                let _ = shell.update(cx, |this, cx| this.toggle_plan_ring(event, window, cx));
            })
        };
        let on_rail_hover_plan_ring: icon_rail::RailHoverHandler = {
            let shell = shell.clone();
            Rc::new(move |hovered, window, cx| {
                let _ = shell.update(cx, |this, cx| this.on_plan_ring_hover(hovered, window, cx));
            })
        };
        let on_rail_drag_over: icon_rail::RailDragOverHandler = {
            let shell = shell.clone();
            Rc::new(move |plugin_id, insert_after, window, cx| {
                let _ = shell.update(cx, |this, cx| {
                    this.on_rail_slot_drag_over(plugin_id, insert_after, window, cx)
                });
            })
        };
        let on_rail_drop: icon_rail::RailDropHandler = {
            let shell = shell.clone();
            Rc::new(move |payload, target_id, window, cx| {
                let _ = shell.update(cx, |this, cx| {
                    this.on_rail_slot_drop(payload, target_id, window, cx)
                });
            })
        };

        let route = self.route.clone();
        let card = self.render_card(&route, motion_enabled, window, cx);
        let workspace_hover_layer = if mode == SidebarMode::Workbench && animated_width > 0.5 {
            let viewport_height = window.viewport_size().height.as_f32();
            let theme = cx.theme();
            let hover_palette = workbench::workspace_hover::HoverCardPalette {
                popover: theme.popover,
                ink: theme.popover_foreground,
                muted: theme.muted_foreground,
                subtle: theme.muted,
                border: theme.border,
                folder: theme.blue,
            };
            let state = self.workspace_hover.read(cx);
            workbench::workspace_hover::render_workspace_hover_card(
                state,
                icon_rail::ICON_RAIL_WIDTH.as_f32() + animated_width,
                viewport_height,
                hover_palette,
                self.workbench_view.downgrade(),
                motion_enabled,
            )
        } else {
            if self.workspace_hover.read(cx).is_active() {
                self.workbench_view
                    .update(cx, |view, cx| view.clear_workspace_hover(cx));
            }
            None
        };
        // 命令面板是窗口最上层的覆盖层：只有可见时才挂进来（关闭后不留隐形
        // 输入框，空闲时不会因为光标闪烁请求重绘）。
        let command_palette = self
            .command_palette
            .read(cx)
            .is_visible()
            .then(|| self.command_palette.clone());
        // 消息搜索弹窗：打开中或关闭渐出尚未播完时保持挂载，渐出完成后
        // 弹窗自己渲染空节点，不再请求动画帧。
        let search_dialog = {
            let dialog = self.search_dialog.read(cx);
            (dialog.is_visible() || dialog.is_mounted(Instant::now()))
                .then(|| self.search_dialog.clone())
        };
        // 首次运行引导：配置要求展示，或退场渐出尚未播完时继续挂载。
        // 挂在整个根节点的最后一层，盖住壳层与其它覆盖层。
        let onboarding = {
            let now = Instant::now();
            let should_show = self
                .app_state
                .read(cx)
                .config_snapshot()
                .onboarding
                .should_show();
            (should_show || self.onboarding.read(cx).is_mounted(now))
                .then(|| self.onboarding.clone())
        };

        div()
            .id("melody-shell-root")
            .size_full()
            .relative()
            .role(Role::Group)
            .bg(palette.chrome_bg())
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_open_command_palette_action))
            .on_action(cx.listener(Self::on_open_search_action))
            .on_action(cx.listener(Self::on_navigate_back_action))
            .on_action(cx.listener(Self::on_navigate_forward_action))
            .on_action(cx.listener(Self::on_toggle_theme_mode_action))
            .on_action(cx.listener(Self::on_toggle_sidebar_action))
            .on_action(cx.listener(Self::on_open_workbench_action))
            .on_action(cx.listener(Self::on_new_workbench_session_action))
            .on_action(cx.listener(Self::on_toggle_workbench_terminal_action))
            .on_action(cx.listener(Self::on_toggle_workbench_context_panel_action))
            .on_action(cx.listener(Self::on_toggle_workbench_split_action))
            .on_action(cx.listener(Self::on_save_workbench_file_action))
            .on_drag_move(cx.listener(Self::drag_sidebar))
            .on_drag_move(cx.listener(Self::drag_split_divider))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::end_split_drag))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::end_split_drag))
            // 插件图标拖拽排序：根容器先清空上一帧的插入位置，槽位监听再按
            // 命中重设（捕获阶段从根到叶，顺序有保证）。
            .on_drag_move(cx.listener(Self::on_rail_drag_move))
            // `Esc` 关闭 `...` 菜单：原始按键捕获（不依赖只存在于 Input
            // 键上下文的 Escape 动作，见 `on_rail_menu_key_down`）。
            // 首次引导优先于菜单 / 插件弹窗的 Esc 兜底：挂在前面的捕获先拿到按键。
            .capture_key_down(cx.listener(Self::on_onboarding_key_down))
            .capture_key_down(cx.listener(Self::on_rail_menu_key_down))
            .child(WorkspaceShell {
                icon_rail: IconRail {
                    leading_entry: Some(icon_rail::RailEntry::builtin(&ShellRoute::Workbench)),
                    top_entries: rail_sections.pinned,
                    temp_entry: rail_sections.temporary,
                    has_enabled_plugins: rail_sections.has_enabled,
                    menu_open: self.rail_menu_open,
                    drop_target: self.rail_drop_target.clone(),
                    bottom_entries: rail_bottom,
                    active: self.route.clone(),
                    palette: palette.clone(),
                    // 折叠态的 Rail 直接贴着主卡片，不再画侧边描边。
                    collapsed,
                    on_select: Rc::new(move |route, event, window, cx| {
                        rail_select(route, event, window, cx)
                    }),
                    on_toggle_menu: on_rail_toggle_menu,
                    on_drag_over_slot: on_rail_drag_over,
                    on_drop_on_slot: on_rail_drop,
                    display_name: nav_settings.display_name.clone(),
                    account_menu_open: self.account_menu_open,
                    on_toggle_account_menu: on_rail_toggle_account_menu,
                    plan_ring: plan_ring_props,
                    plan_ring_open: self.plan_ring_open,
                    on_toggle_plan_ring: on_rail_toggle_plan_ring,
                    on_hover_plan_ring: on_rail_hover_plan_ring,
                    drag_state: self.drag_state.clone(),
                }
                .into_any_element(),
                sidebar,
                sidebar_width: px(animated_width),
                divider,
                card,
                collapse_progress,
                // 无侧栏的插件没有可展开的东西：折叠态顶栏不能出现空转的
                // “展开侧栏”按钮。
                can_expand_sidebar: has_sidebar,
                on_expand_sidebar: on_toggle_sidebar,
                on_hover_expand_sidebar: (stored_collapsed && has_sidebar && nav_peek_enabled)
                    .then(|| {
                        let shell = shell.clone();
                        Rc::new(move |hovered: bool, _window: &mut Window, cx: &mut App| {
                            if hovered {
                                let _ = shell.update(cx, |this, cx| {
                                    if !this.sidebar_peek_open {
                                        this.sidebar_peek_open = true;
                                        cx.notify();
                                    }
                                });
                            }
                        }) as Rc<dyn Fn(bool, &mut Window, &mut App)>
                    }),
                on_hover_sidebar: (stored_collapsed && self.sidebar_peek_open).then(|| {
                    let shell = shell.clone();
                    Rc::new(move |hovered: bool, _window: &mut Window, cx: &mut App| {
                        if !hovered {
                            let _ = shell.update(cx, |this, cx| {
                                if this.sidebar_peek_open {
                                    this.sidebar_peek_open = false;
                                    cx.notify();
                                }
                            });
                        }
                    }) as Rc<dyn Fn(bool, &mut Window, &mut App)>
                }),
                palette,
                motion_enabled,
                drag_state: self.drag_state.clone(),
                // Windows 才自绘窗口按钮；macOS 保持系统红绿灯（零回归）。
                window_controls: window_controls::controls_for_platform(),
            })
            .when_some(rail_menu_layer, |this, layer| this.child(layer))
            .when_some(account_menu_layer, |this, layer| this.child(layer))
            .when_some(plan_ring_hover_layer, |this, layer| this.child(layer))
            .when_some(plan_ring_layer, |this, layer| this.child(layer))
            .when_some(nav_customize_layer, |this, layer| this.child(layer))
            .when_some(bot_overlay_layer, |this, layer| this.child(layer))
            .when_some(workspace_hover_layer, |this, layer| this.child(layer))
            .when_some(command_palette, |this, palette| this.child(palette))
            .when_some(search_dialog, |this, dialog| this.child(dialog))
            .when_some(onboarding, |this, onboarding| this.child(onboarding))
    }
}

/// `...` 菜单的三个交互回调（闭包统一在这里建，渲染函数只拿现成的）。
struct RailMenuHandlers {
    on_open: rail_menu::RailMenuOpenHandler,
    on_toggle_pin: rail_menu::RailMenuPinHandler,
    on_hover_row: rail_menu::RailMenuHoverHandler,
}

/// 把侧栏 / 页面动作统一派发回 `ShellView`。
fn sidebar_dispatch(shell: gpui_kit::WeakEntity<ShellView>) -> SidebarActionHandler {
    Rc::new(move |action, _event, window, cx| {
        let _ = shell.update(cx, |this, cx| {
            this.handle_sidebar_action(action, window, cx)
        });
    })
}

fn sidebar_click(dispatch: &SidebarActionHandler, action: SidebarAction) -> ClickHandler {
    let dispatch = dispatch.clone();
    Rc::new(move |event, window, cx| dispatch(action.clone(), event, window, cx))
}

fn bot_remove_handler(dispatch: &SidebarActionHandler) -> BotRemoveHandler {
    let dispatch = dispatch.clone();
    Rc::new(move |event, window, cx, name| {
        dispatch(SidebarAction::RemoveBot(name), event, window, cx)
    })
}

fn page_actions_from(dispatch: &SidebarActionHandler) -> PageActions {
    PageActions {
        on_new_session: sidebar_click(dispatch, SidebarAction::NewSession),
        on_workbench: sidebar_click(dispatch, SidebarAction::OpenWorkbench),
    }
}

/// 用量页的「刷新」：重新读一次本地 `token_usage` 表。
fn usage_refresh_handler(shell: gpui_kit::WeakEntity<ShellView>) -> ClickHandler {
    Rc::new(move |_event, _window, cx| {
        let _ = shell.update(cx, |view, cx| view.refresh_usage(cx));
    })
}

/// 用量页的「保存预算」：解析输入框并写入本机配置。
fn usage_budget_save_handler(shell: gpui_kit::WeakEntity<ShellView>) -> ClickHandler {
    Rc::new(move |_event, window, cx| {
        let _ = shell.update(cx, |view, cx| view.save_usage_budget(window, cx));
    })
}

/// 用量页的「清除预算」：把月度预算写回未设置。
fn usage_budget_clear_handler(shell: gpui_kit::WeakEntity<ShellView>) -> ClickHandler {
    Rc::new(move |_event, window, cx| {
        let _ = shell.update(cx, |view, cx| view.clear_usage_budget(window, cx));
    })
}

/// 产物页的「刷新」：重新扫描一次活动工作区。
fn artifacts_refresh_handler(shell: gpui_kit::WeakEntity<ShellView>) -> ClickHandler {
    Rc::new(move |_event, _window, cx| {
        let _ = shell.update(cx, |view, cx| view.refresh_artifacts(cx));
    })
}

/// 产物页点击文件：读取内容并打开预览。
fn artifact_open_handler(shell: gpui_kit::WeakEntity<ShellView>) -> ArtifactOpenHandler {
    Rc::new(move |_event, _window, cx, relative_path| {
        let _ = shell.update(cx, |view, cx| {
            view.open_artifact_preview(relative_path, cx);
        });
    })
}

/// 产物页关闭预览 / 返回列表。
fn artifact_close_handler(shell: gpui_kit::WeakEntity<ShellView>) -> ClickHandler {
    Rc::new(move |_event, _window, cx| {
        let _ = shell.update(cx, |view, cx| view.close_artifact_preview(cx));
    })
}

/// 会话看板的「刷新」：重新读取工作台会话与实时状态。
fn session_board_refresh_handler(shell: gpui_kit::WeakEntity<ShellView>) -> ClickHandler {
    Rc::new(move |_event, _window, cx| {
        let _ = shell.update(cx, |view, cx| view.refresh_session_board(cx));
    })
}

/// 会话看板点击会话：在工作台切换并继续。
fn session_board_resume_handler(shell: gpui_kit::WeakEntity<ShellView>) -> BoardResumeHandler {
    Rc::new(move |_event, _window, cx, workspace_id, session_id| {
        let _ = shell.update(cx, |view, cx| {
            view.resume_board_session(workspace_id, session_id, cx);
        });
    })
}

/// 会话看板状态筛选条点击。
fn session_board_status_filter_handler(
    shell: gpui_kit::WeakEntity<ShellView>,
) -> BoardStatusFilterHandler {
    Rc::new(move |_event, _window, cx, filter| {
        let _ = shell.update(cx, |view, cx| view.set_board_status_filter(filter, cx));
    })
}

/// 会话看板排序方式选择。
fn session_board_sort_handler(shell: gpui_kit::WeakEntity<ShellView>) -> BoardSortHandler {
    Rc::new(move |_event, _window, cx, sort| {
        let _ = shell.update(cx, |view, cx| view.set_board_sort(sort, cx));
    })
}

/// 会话看板工作区筛选选择。
fn session_board_workspace_handler(
    shell: gpui_kit::WeakEntity<ShellView>,
) -> BoardWorkspaceHandler {
    Rc::new(move |_event, _window, cx, workspace_id| {
        let _ = shell.update(cx, |view, cx| {
            view.set_board_workspace_filter(workspace_id, cx);
        });
    })
}

/// 会话看板「清除筛选」。
fn session_board_clear_filters_handler(shell: gpui_kit::WeakEntity<ShellView>) -> ClickHandler {
    Rc::new(move |_event, window, cx| {
        let _ = shell.update(cx, |view, cx| view.clear_board_filters(window, cx));
    })
}

/// 定时任务表单的「保存」。
fn routine_save_handler(shell: gpui_kit::WeakEntity<ShellView>) -> ClickHandler {
    Rc::new(move |_event, window, cx| {
        let _ = shell.update(cx, |view, cx| view.save_routine(window, cx));
    })
}

/// 定时任务表单的「取消 / 清空」。
fn routine_cancel_handler(shell: gpui_kit::WeakEntity<ShellView>) -> ClickHandler {
    Rc::new(move |_event, window, cx| {
        let _ = shell.update(cx, |view, cx| view.reset_routine_form(window, cx));
    })
}

/// 定时任务行的「编辑」。
fn routine_edit_handler(shell: gpui_kit::WeakEntity<ShellView>) -> RoutineIdHandler {
    Rc::new(move |_event, window, cx, id| {
        let _ = shell.update(cx, |view, cx| view.edit_routine(&id, window, cx));
    })
}

/// 定时任务行的「删除」。
fn routine_delete_handler(shell: gpui_kit::WeakEntity<ShellView>) -> RoutineIdHandler {
    Rc::new(move |_event, window, cx, id| {
        let _ = shell.update(cx, |view, cx| view.delete_routine(&id, window, cx));
    })
}

/// 定时任务行的启用开关。
fn routine_toggle_handler(shell: gpui_kit::WeakEntity<ShellView>) -> RoutineToggleHandler {
    Rc::new(move |checked, _window, cx, id| {
        let _ = shell.update(cx, |view, cx| view.toggle_routine(&id, *checked, cx));
    })
}

/// 定时任务行的暂停 / 继续按钮。
fn routine_pause_handler(shell: gpui_kit::WeakEntity<ShellView>) -> RoutinePausedHandler {
    Rc::new(move |_event, _window, cx, id, paused| {
        let _ = shell.update(cx, |view, cx| view.set_routine_paused(&id, paused, cx));
    })
}

/// 定时任务表单的 Agent 预设下拉。
fn routine_preset_handler(shell: gpui_kit::WeakEntity<ShellView>) -> RoutinePresetHandler {
    Rc::new(move |_event, _window, cx, preset| {
        let _ = shell.update(cx, |view, cx| {
            view.routine_preset = preset;
            cx.notify();
        });
    })
}

/// 定时任务表单的 Bot 绑定下拉（`None` 表示不绑定）。
fn routine_bot_handler(shell: gpui_kit::WeakEntity<ShellView>) -> RoutineBotHandler {
    Rc::new(move |_event, _window, cx, bot| {
        let _ = shell.update(cx, |view, cx| {
            view.routine_bot = bot;
            cx.notify();
        });
    })
}

/// 定时任务表单的触发方式切换。
fn routine_schedule_kind_handler(
    shell: gpui_kit::WeakEntity<ShellView>,
) -> RoutineScheduleKindHandler {
    Rc::new(move |_event, _window, cx, kind| {
        let _ = shell.update(cx, |view, cx| {
            view.routine_schedule_kind = kind;
            cx.notify();
        });
    })
}

/// Bot 页的 Agent 预设下拉：把选择写回 `SidebarNavSettings`。
fn bot_preset_handler(shell: gpui_kit::WeakEntity<ShellView>) -> BotPresetHandler {
    Rc::new(move |_event, _window, cx, name, preset| {
        let _ = shell.update(cx, |view, cx| {
            view.set_bot_agent_preset(&name, &preset, cx);
        });
    })
}

/// Bot 页的「开始会话」：切到工作台并用 Bot 的 Agent 预设与开场提示词新开会话。
fn bot_launch_handler(shell: gpui_kit::WeakEntity<ShellView>) -> BotLaunchHandler {
    Rc::new(move |_event, window, cx, name| {
        let _ = shell.update(cx, |view, cx| view.launch_bot(&name, window, cx));
    })
}

/// 为一个 Bot 创建开场提示词输入框，并把每次变化写回配置。
fn make_bot_prompt_input(
    name: String,
    initial: String,
    window: &mut Window,
    cx: &mut Context<ShellView>,
) -> (Entity<TextareaState>, Subscription) {
    let input = cx.new(|cx| {
        let mut state =
            TextareaState::new(window, cx).placeholder("开场提示词（可选）：开始会话时自动发送");
        if !initial.is_empty() {
            state.set_value(initial, window, cx);
        }
        state
    });
    let subscription = cx.subscribe(&input, move |shell, input, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change) {
            let value = input.read(cx).value().to_string();
            shell.set_bot_starter_prompt(&name, &value, cx);
        }
    });
    (input, subscription)
}

/// Bot 页可选的 Agent 预设：本地 Agent 目录；目录还没回来时至少给出默认预设。
fn bot_preset_choices(state: &AppState) -> Vec<AgentPresetChoice> {
    let mut presets: Vec<AgentPresetChoice> = state
        .agent_catalog()
        .iter()
        .map(|agent| AgentPresetChoice {
            id: agent.id.clone(),
            label: agent.name.clone(),
        })
        .collect();
    if presets.is_empty() {
        presets.push(AgentPresetChoice {
            id: DEFAULT_BOT_AGENT_PRESET.to_string(),
            label: "Claude Code".to_string(),
        });
    }
    presets
}

/// 读取本地 `token_usage` 表的用量快照。
///
/// 任何失败都落成页面上的中文错误状态：不伪造数字，也不把「读不到」误报成
/// 「没有用量」。
fn read_usage_snapshot(config_root: &Path) -> UsageData {
    let repo = match open_usage_repo(config_root) {
        Ok(repo) => repo,
        Err(error) => {
            tracing::warn!(%error, "本地工作台数据库不可用，用量页显示错误状态");
            return UsageData {
                error: Some(format!("本地用量库不可用：{error}")),
                ..UsageData::default()
            };
        }
    };
    if let Err(error) = repo.backfill_from_messages() {
        tracing::warn!(%error, "补算历史消息 token 用量失败");
    }
    match pages::load_usage_snapshot(&repo, agents_db::now_ms()) {
        Ok(data) => data,
        Err(error) => {
            tracing::warn!(%error, "读取本地 token 用量失败");
            UsageData {
                error: Some(format!("读取本地用量库失败：{error}")),
                ..UsageData::default()
            }
        }
    }
}

/// 扫描活动工作区，生成产物页快照。
///
/// 没有活动工作区时返回空快照（页面显示「还没有工作区」）；工作区记录读不到
/// 或目录不可读时返回中文错误状态，不伪造文件条目。
fn read_artifacts_snapshot(config_root: &Path, active_workspace_id: Option<&str>) -> ArtifactsData {
    let Some(workspace_id) = active_workspace_id else {
        return ArtifactsData::default();
    };
    let path = config_root.join("workbench").join("workbench.db");
    if !path.exists() {
        return ArtifactsData {
            error: Some("找不到活动工作区记录，请到「工作台」重新选择工作区。".to_string()),
            ..ArtifactsData::default()
        };
    }
    let workspace = (|| -> agents_db::DbResult<Option<agents_db::Workspace>> {
        // 只读查询：迁移由 WorkbenchStore::open / 引擎启动负责，这里再跑一次
        // migrate 会和引擎线程的 open_db 并发抢写锁，导致引擎初始化失败。
        let db = agents_db::Db::open(&path)?;
        agents_db::WorkspaceRepo::new(db).get(workspace_id)
    })();
    let workspace = match workspace {
        Ok(Some(workspace)) => workspace,
        Ok(None) => {
            return ArtifactsData {
                error: Some("找不到活动工作区记录，请到「工作台」重新选择工作区。".to_string()),
                ..ArtifactsData::default()
            };
        }
        Err(error) => {
            tracing::warn!(%error, "读取工作区记录失败，产物页显示错误状态");
            return ArtifactsData {
                error: Some(format!("无法读取工作区记录：{error}")),
                ..ArtifactsData::default()
            };
        }
    };
    let scanned_at_ms = agents_db::now_ms();
    match pages::scan_workspace_artifacts(Path::new(&workspace.root_path), ARTIFACTS_MAX_ENTRIES) {
        Ok((entries, truncated)) => ArtifactsData {
            workspace_name: Some(workspace.name),
            workspace_path: Some(workspace.root_path),
            entries,
            truncated,
            scanned_at_ms,
            error: None,
        },
        Err(error) => {
            tracing::warn!(%error, "扫描工作区文件失败，产物页显示错误状态");
            ArtifactsData {
                workspace_name: Some(workspace.name),
                workspace_path: Some(workspace.root_path),
                scanned_at_ms,
                error: Some(error),
                ..ArtifactsData::default()
            }
        }
    }
}

/// 读取总览页工作区 / 活跃会话卡片的展示信息。
///
/// 只读查询（不跑 migrate）：工作台数据库还没创建或读取失败时，仍按活动 id
/// 是否存在如实给出「未知工作区」/「未命名会话」，不伪造名称、路径或 Agent。
fn read_overview_card_data(
    config_root: &Path,
    active_workspace_id: Option<&str>,
    active_session_id: Option<&str>,
) -> (Option<OverviewWorkspace>, Option<OverviewSession>) {
    if active_workspace_id.is_none() && active_session_id.is_none() {
        return (None, None);
    }
    let fallback = || {
        (
            pages::resolve_overview_workspace(active_workspace_id, &[]),
            pages::resolve_overview_session(active_session_id, &[], &[]),
        )
    };
    let path = config_root.join("workbench").join("workbench.db");
    if !path.exists() {
        return fallback();
    }
    let result =
        (|| -> agents_db::DbResult<(Vec<agents_db::Workspace>, Vec<agents_db::Session>)> {
            // 只读查询：迁移由 WorkbenchStore::open / 引擎启动负责，这里再跑一次
            // migrate 会和引擎线程的 open_db 并发抢写锁。
            let db = agents_db::Db::open(&path)?;
            let workspace_repo = agents_db::WorkspaceRepo::new(db.clone());
            let session_repo = agents_db::SessionRepo::new(db);
            let mut workspaces = Vec::new();
            if let Some(workspace_id) = active_workspace_id {
                if let Some(workspace) = workspace_repo.get(workspace_id)? {
                    workspaces.push(workspace);
                }
            }
            let mut sessions = Vec::new();
            if let Some(session_id) = active_session_id {
                if let Some(session) = session_repo.get(session_id)? {
                    if !workspaces
                        .iter()
                        .any(|workspace| workspace.id == session.workspace_id)
                    {
                        if let Some(workspace) = workspace_repo.get(&session.workspace_id)? {
                            workspaces.push(workspace);
                        }
                    }
                    sessions.push(session);
                }
            }
            Ok((workspaces, sessions))
        })();
    match result {
        Ok((workspaces, sessions)) => (
            pages::resolve_overview_workspace(active_workspace_id, &workspaces),
            pages::resolve_overview_session(active_session_id, &sessions, &workspaces),
        ),
        Err(error) => {
            tracing::warn!(%error, "读取总览工作区 / 活跃会话信息失败");
            fallback()
        }
    }
}

/// 读取工作台 SQLite 的会话看板快照。
///
/// 只读查询（不跑 migrate）；工作台数据库还没创建时返回空看板，读取失败时
/// 返回中文错误状态，不伪造会话。已归档会话不进看板（与侧栏活动树同一口径），
/// 状态优先取工作台内存里的实时状态。
fn read_session_board_snapshot(
    config_root: &Path,
    live_statuses: &HashMap<String, agents_db::SessionStatus>,
    hidden: &std::collections::HashSet<String>,
) -> SessionBoardData {
    let loaded_at_ms = agents_db::now_ms();
    let path = config_root.join("workbench").join("workbench.db");
    if !path.exists() {
        return SessionBoardData {
            loaded_at_ms,
            ..SessionBoardData::default()
        };
    }
    let result =
        (|| -> agents_db::DbResult<(Vec<agents_db::Workspace>, Vec<agents_db::Session>)> {
            // 只读查询：迁移由 WorkbenchStore::open / 引擎启动负责，这里再跑一次
            // migrate 会和引擎线程的 open_db 并发抢写锁。
            let db = agents_db::Db::open(&path)?;
            let workspaces = agents_db::WorkspaceRepo::new(db.clone()).list(0, 500)?;
            // 与侧栏活动树同一口径：按工作区只取未归档会话，归档会话不占看板
            // 条目、也不计入截断判断（归属工作区由外键保证，不会漏掉会话）。
            let sessions = agents_db::SessionRepo::new(db);
            let mut active = Vec::new();
            for workspace in &workspaces {
                active.extend(sessions.list_by_workspace_active(&workspace.id, 0, 500)?);
            }
            Ok((workspaces, active))
        })();
    match result {
        Ok((workspaces, sessions)) => {
            // 撤销窗口内的待删会话尚未真正删库，但看板也不应把它当成可恢复会话。
            let sessions: Vec<_> = sessions
                .into_iter()
                .filter(|session| !hidden.contains(&session.id))
                .collect();
            let truncated = sessions
                .iter()
                .filter(|session| session.parent_session_id.is_none())
                .count()
                > SESSION_BOARD_MAX_ENTRIES;
            let sessions = map_session_board(
                &workspaces,
                &sessions,
                live_statuses,
                SESSION_BOARD_MAX_ENTRIES,
            );
            SessionBoardData {
                sessions,
                truncated,
                loaded_at_ms,
                error: None,
            }
        }
        Err(error) => {
            tracing::warn!(%error, "读取会话看板失败");
            SessionBoardData {
                loaded_at_ms,
                error: Some(format!("无法读取工作台会话：{error}")),
                ..SessionBoardData::default()
            }
        }
    }
}

/// 打开工作台数据库里的 token 用量仓储。
///
/// 工作台数据库固定在 `<config_root>/workbench/workbench.db`（与
/// `workbench::store` 同一个文件）；`Db` 走 WAL + busy_timeout，这里的第二个
/// 连接只做只读聚合，不和写入方抢锁。
fn open_usage_repo(config_root: &Path) -> agents_db::DbResult<agents_db::TokenUsageRepo> {
    let path = config_root.join("workbench").join("workbench.db");
    // 只读查询：迁移由 WorkbenchStore::open / 引擎启动负责，避免启动期与引擎
    // 线程的 open_db 并发 migrate 抢写锁。
    let db = agents_db::Db::open(&path)?;
    Ok(agents_db::TokenUsageRepo::new(db))
}

/// 当前路由在 Kettu 侧栏导航里的高亮项。
///
/// `市场` 复用一级「插件中心」；工作台与未知路由都落到首行「新建会话」。
fn workbench_nav_for(route: &ShellRoute) -> WorkbenchNav {
    match route {
        ShellRoute::Overview => WorkbenchNav::Overview,
        ShellRoute::Artifacts => WorkbenchNav::Artifacts,
        ShellRoute::Routines => WorkbenchNav::Routines,
        ShellRoute::Usage => WorkbenchNav::Usage,
        ShellRoute::Bot => WorkbenchNav::Bot,
        ShellRoute::PluginHub => WorkbenchNav::Marketplace,
        _ => WorkbenchNav::NewSession,
    }
}

/// 用壳层的弱引用构造菜单回调。
fn build_rail_menu_handlers(shell: &gpui_kit::WeakEntity<ShellView>) -> RailMenuHandlers {
    let on_open: rail_menu::RailMenuOpenHandler = {
        let shell = shell.clone();
        Rc::new(move |plugin_id, event, window, cx| {
            let _ = shell.update(cx, |this, cx| {
                this.open_rail_menu_plugin(plugin_id, event, window, cx)
            });
        })
    };
    let on_toggle_pin: rail_menu::RailMenuPinHandler = {
        let shell = shell.clone();
        Rc::new(move |plugin_id, pinned, event, window, cx| {
            let _ = shell.update(cx, |this, cx| {
                this.toggle_rail_plugin_pin(plugin_id, pinned, event, window, cx)
            });
        })
    };
    let on_hover_row: rail_menu::RailMenuHoverHandler = {
        let shell = shell.clone();
        Rc::new(move |plugin_id, entered, window, cx| {
            let _ = shell.update(cx, |this, cx| {
                this.on_rail_menu_row_hover(plugin_id, entered, window, cx)
            });
        })
    };
    RailMenuHandlers {
        on_open,
        on_toggle_pin,
        on_hover_row,
    }
}

/// 由已启用插件生成 `⌘K` 命令目录。
///
/// 每个插件一条「打开页面」命令；声明了设置项的插件再加一条「设置」命令。
/// 分类固定为 [`CommandCategory::Plugins`]，因此它们会集中出现在面板的同一段
/// 里，并且随着插件启停即时增删。
pub fn plugin_commands(summaries: &[PluginSummary]) -> Vec<CommandItem> {
    let mut items = Vec::new();
    for summary in summaries {
        items.push(CommandItem {
            id: CommandId::OpenPluginPage(summary.id.clone()),
            title: Cow::Owned(format!("插件：{}", summary.label)),
            subtitle: Cow::Owned(format!("打开「{}」的插件页面", summary.name)),
            category: CommandCategory::Plugins,
            keywords: &["plugin", "插件", "页面"],
            shortcut: None,
        });
        if summary.has_settings {
            items.push(CommandItem {
                id: CommandId::OpenPluginSettings {
                    id: summary.id.clone(),
                    name: summary.name.clone(),
                },
                title: Cow::Owned(format!("设置：插件 · {}", summary.name)),
                subtitle: Cow::Owned("由插件清单声明的设置项".to_string()),
                category: CommandCategory::Plugins,
                keywords: &["plugin", "插件", "设置", "配置"],
                shortcut: None,
            });
        }
    }
    items
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use std::collections::BTreeSet;

    use gpui_kit::{AppContext as _, Focusable as _, TestAppContext};
    use melody_core::{
        clamp_sidebar_opacity, AppearanceSettings, SIDEBAR_OPACITY_DEFAULT, SIDEBAR_OPACITY_MAX,
        SIDEBAR_OPACITY_MIN, THEME_PRESETS,
    };

    use super::{
        fallback_route_for, read_overview_card_data, read_session_board_snapshot,
        sidebar_content_opacity, start_route_for, MotionGenerations, ShellRoute, SidebarRouteWidth,
        SESSION_BOARD_MAX_ENTRIES,
    };
    use crate::plugins::pages::PluginSummary;
    use crate::shell::pages::board_status_counts;
    use crate::theme_bridge::ShellPalette;

    fn plugin_summary(id: &str, order: i32) -> PluginSummary {
        PluginSummary {
            id: id.to_string(),
            name: format!("插件 {id}"),
            label: format!("入口 {id}"),
            icon: "puzzle".to_string(),
            custom_icon_path: None,
            order,
            enabled: true,
            has_settings: false,
            exports: 0,
        }
    }

    #[test]
    fn plugin_routes_are_dynamic_and_stay_out_of_the_builtin_set() {
        let route = ShellRoute::Plugin("melody.notes".to_string());
        assert_eq!(route.key(), "plugin-melody.notes");
        assert!(route.title().contains("melody.notes"));
        assert_eq!(route.sidebar_mode(), super::SidebarMode::Plugin);
        assert_ne!(route, ShellRoute::PluginHub);

        // 内置路由只剩系统区两项；插件入口由 `rail_plugin_sections` 动态分区。
        assert_eq!(ShellRoute::BUILTIN.len(), 2);
        assert!(ShellRoute::BUILTIN
            .iter()
            .all(|route| !matches!(route, ShellRoute::Plugin(_))));
        assert_eq!(
            ShellRoute::BUILTIN,
            [ShellRoute::PluginHub, ShellRoute::Settings]
        );
    }

    #[test]
    fn start_route_is_always_the_native_workbench() {
        // M1a：原生工作台是唯一启动页，与已启用插件顺序无关。
        let plugins = [
            plugin_summary("melody.notes", 100),
            plugin_summary("melody.assistant", 200),
        ];
        assert_eq!(start_route_for(&plugins), ShellRoute::Workbench);
        assert_eq!(start_route_for(&[]), ShellRoute::Workbench);
        assert_eq!(ShellRoute::default(), ShellRoute::Workbench);
    }

    #[test]
    fn disabling_the_current_plugin_falls_back_to_the_hub() {
        let current = ShellRoute::Plugin("melody.notes".to_string());
        let enabled = vec!["melody.assistant".to_string()];

        // 当前插件已不在启用列表：回退到插件中心。
        assert_eq!(
            fallback_route_for(&current, &enabled),
            Some(ShellRoute::PluginHub)
        );
        // 仍然启用时不需要回退。
        assert_eq!(
            fallback_route_for(&current, &["melody.notes".to_string()]),
            None
        );
        // 系统页永远不需要回退。
        assert_eq!(fallback_route_for(&ShellRoute::PluginHub, &enabled), None);
        assert_eq!(fallback_route_for(&ShellRoute::Settings, &enabled), None);
        // 一个插件都没启用时也回退。
        assert_eq!(
            fallback_route_for(&current, &[]),
            Some(ShellRoute::PluginHub)
        );
    }

    #[test]
    fn plugin_routes_without_sidebar_fill_the_rail_and_keep_the_stored_preference() {
        use melody_plugin_api::ViewNode;

        use super::{effective_collapsed, route_has_sidebar};

        let with_sidebar = ViewNode::Page {
            shortcuts: Vec::new(),
            sidebar: Some(Box::new(ViewNode::text("插件侧栏"))),
            drop_target: None,
            fill_viewport: false,
            padding: None,
            sidebar_width: None,
            content: Box::new(ViewNode::text("正文")),
        };
        let full_width = ViewNode::Page {
            shortcuts: Vec::new(),
            sidebar: None,
            drop_target: None,
            fill_viewport: false,
            padding: None,
            sidebar_width: None,
            content: Box::new(ViewNode::text("正文")),
        };
        let plain = ViewNode::vstack(vec![ViewNode::text("助手")]);
        let plugin = ShellRoute::Plugin("melody.notes".to_string());

        // 只有 `Page { sidebar: Some(..) }` 才算「该路由有侧栏」。
        assert!(route_has_sidebar(&plugin, Some(&with_sidebar)));
        assert!(!route_has_sidebar(&plugin, Some(&full_width)));
        assert!(!route_has_sidebar(&plugin, Some(&plain)));
        assert!(
            !route_has_sidebar(&plugin, None),
            "插件还没产出视图时不能假设有侧栏"
        );
        // 内置路由里设置与工作台都有侧栏；插件中心是一级全宽页面。
        for route in ShellRoute::BUILTIN
            .iter()
            .cloned()
            .chain(std::iter::once(ShellRoute::Workbench))
        {
            assert_eq!(
                route_has_sidebar(&route, None),
                route != ShellRoute::PluginHub,
                "只有设置页与工作台有侧栏：{}",
                route.key()
            );
        }

        // 无侧栏插件：有效折叠态自动为「收起」（主卡片全宽），
        // 但存储的偏好完全不受影响（切回设置时原样恢复）。
        assert!(effective_collapsed(false, false));
        assert!(effective_collapsed(true, false));
        assert!(!effective_collapsed(false, true));
        assert!(effective_collapsed(true, true));

        // 源码守卫：`render` 绝不能把「当前路由没有侧栏」写回持久化偏好。
        let render_impl = include_str!("mod.rs")
            .split("impl Render for ShellView")
            .nth(1)
            .and_then(|rest| rest.split("#[cfg(test)]").next())
            .unwrap_or_default();
        assert!(
            !render_impl.is_empty(),
            "找不到 ShellView::render，守卫失效"
        );
        assert!(
            !render_impl.contains("set_sidebar_collapsed"),
            "无侧栏插件不得覆盖 AppState::sidebar_collapsed 偏好"
        );
        assert!(
            render_impl.contains("effective_collapsed"),
            "有效折叠态必须由 effective_collapsed 统一计算"
        );
    }

    #[test]
    fn plugin_commands_follow_enabled_plugins_and_declared_settings() {
        use crate::command_palette::{CommandCategory, CommandId};
        use crate::plugins::pages::PluginSummary;

        let with_settings = PluginSummary {
            id: "melody.notes".to_string(),
            name: "本地文档库".to_string(),
            label: "文档库".to_string(),
            icon: "book-open".to_string(),
            custom_icon_path: None,
            order: 100,
            enabled: true,
            has_settings: true,
            exports: 3,
        };
        let without_settings = PluginSummary {
            id: "melody.plain".to_string(),
            name: "无设置插件".to_string(),
            label: "无设置".to_string(),
            icon: "puzzle".to_string(),
            custom_icon_path: None,
            order: 200,
            enabled: true,
            has_settings: false,
            exports: 0,
        };

        let items = super::plugin_commands(&[with_settings.clone(), without_settings]);
        assert_eq!(items.len(), 3, "每个插件一条页面命令 + 有设置项的再加一条");
        assert!(items
            .iter()
            .all(|item| item.category == CommandCategory::Plugins));
        assert!(matches!(
            items[0].id,
            CommandId::OpenPluginPage(ref id) if id == "melody.notes"
        ));
        assert!(matches!(
            items[1].id,
            CommandId::OpenPluginSettings { ref id, .. } if id == "melody.notes"
        ));
        assert!(matches!(
            items[2].id,
            CommandId::OpenPluginPage(ref id) if id == "melody.plain"
        ));
        // 插件命令的标题/副标题是中文且能被搜索到。
        assert!(items.iter().all(|item| !item.title.is_ascii()));
        assert!(items
            .iter()
            .all(|item| item.title.contains("插件") || item.title.contains("设置")));
        assert!(items.iter().all(|item| item.keywords.contains(&"plugin")));

        // 没有启用插件时命令目录为空（面板不出现空的「插件」分组）。
        assert!(super::plugin_commands(&[]).is_empty());
    }

    #[test]
    fn every_route_has_a_distinct_title_and_key() {
        let mut titles = BTreeSet::new();
        let mut keys = BTreeSet::new();

        for route in ShellRoute::BUILTIN
            .iter()
            .cloned()
            .chain(std::iter::once(ShellRoute::Workbench))
        {
            assert!(
                titles.insert(route.title()),
                "路由标题重复：{}",
                route.title()
            );
            assert!(keys.insert(route.key()), "路由 key 重复：{}", route.key());
        }

        assert_eq!(titles.len(), ShellRoute::BUILTIN.len() + 1);
        assert_eq!(keys.len(), ShellRoute::BUILTIN.len() + 1);
        assert_eq!(ShellRoute::default(), ShellRoute::Workbench);
    }

    #[test]
    fn history_stack_walks_back_and_forward_like_a_cursor() {
        // 复刻 `ShellView::navigate_to / go_back / go_forward` 的游标语义：
        // 后退后再选新路由会截断“未来”分支。
        let notes = ShellRoute::Plugin("melody.notes".to_string());
        let assistant = ShellRoute::Plugin("melody.assistant".to_string());
        let mut history = vec![ShellRoute::PluginHub];
        let mut index = 0usize;

        let push = |route: ShellRoute, history: &mut Vec<ShellRoute>, index: &mut usize| {
            history.truncate(*index + 1);
            history.push(route);
            *index = history.len() - 1;
        };

        push(notes.clone(), &mut history, &mut index);
        push(ShellRoute::Settings, &mut history, &mut index);
        assert_eq!(index, 2);

        // 后退一步后，前进可用。
        index -= 1;
        assert_eq!(history[index], notes);
        assert!(index + 1 < history.len());

        // 在中间位置选新路由：截断前进分支。
        push(assistant.clone(), &mut history, &mut index);
        assert_eq!(history, vec![ShellRoute::PluginHub, notes, assistant]);
        assert!(!(index + 1 < history.len()), "截断后不应还能前进");
    }

    #[test]
    fn chrome_layer_is_painted_exactly_once_under_every_appearance() {
        // 回归：根容器曾经在毛玻璃开启时涂 0% 蒙层，Rail / 侧栏各自涂
        // `rail_bg` / `sidebar_bg`，而 `#melody-main-column`（折叠态顶栏 +
        // 卡片外留白）与分割条什么都没涂，`x = 52px` 处因此出现明显断层。
        // 现在铬底色只由根容器的 `chrome_bg()` 绘制一层，子视图一律透明，
        // 只有真正与根底色不同层的 Rail 才允许覆盖一层不透明底色。
        for preset in THEME_PRESETS.iter() {
            for dark in [false, true] {
                for vibrancy in [true, false] {
                    for opacity in [
                        SIDEBAR_OPACITY_MIN,
                        SIDEBAR_OPACITY_DEFAULT,
                        SIDEBAR_OPACITY_MAX,
                    ] {
                        let appearance = AppearanceSettings {
                            preset: preset.id.to_string(),
                            sidebar_vibrancy: vibrancy,
                            sidebar_opacity: opacity,
                            ..AppearanceSettings::default()
                        };
                        let palette = ShellPalette::for_appearance(&appearance, dark);
                        let label = format!(
                            "{}/dark={dark}/vibrancy={vibrancy}/opacity={opacity}",
                            preset.id
                        );

                        // 根容器的那一层就是侧栏底色：左右两侧看到同一层 alpha。
                        assert_eq!(
                            palette.chrome_bg(),
                            palette.sidebar_bg,
                            "{label}：壳层铬底色必须收口到根容器"
                        );
                        let expected_alpha = if vibrancy {
                            clamp_sidebar_opacity(opacity)
                        } else {
                            1.0
                        };
                        assert!(
                            (palette.chrome_bg().a - expected_alpha).abs() < 1e-6,
                            "{label}：单层蒙层的 alpha 必须就是设置值的唯一一次合成"
                        );

                        // Rail 只在 `rail_bg != sidebar_bg`（浅色 + 关闭毛玻璃）
                        // 时自绘，其余情况透明共用根底色。
                        match palette.rail_overlay_bg() {
                            Some(overlay) => {
                                assert!(
                                    !vibrancy && !dark,
                                    "{label}：只有浅色且关闭毛玻璃时 Rail 才自绘底色"
                                );
                                assert_eq!(
                                    overlay.a, 1.0,
                                    "{label}：Rail 覆盖层必须不透明，不能叠加两次蒙层"
                                );
                            }
                            None => assert_eq!(
                                palette.rail_bg, palette.sidebar_bg,
                                "{label}：Rail 不自绘时必须与根底色同层"
                            ),
                        }

                        // 中缝回归：折叠态 Rail 直接贴着主卡片，右侧描边
                        // 会和卡片左描边叠成一道贯通全窗口的竖线。
                        assert_eq!(
                            palette.rail_divider(true).a,
                            0.0,
                            "{label}：折叠态 Rail 描边必须透明"
                        );
                        assert_eq!(
                            palette.rail_divider(false),
                            palette.rail_border,
                            "{label}：展开态必须保留 Rail 分层描边"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn views_do_not_repaint_the_shell_chrome_layer() {
        // 单层绘制约束的源码守卫：视图层再涂一次同色底，alpha 会叠加两
        // 次（78% → 95%），左右两侧立刻裂开；裸写 `rail_bg` 则会在毛玻璃
        // 下把 Rail 和侧栏拆成两层。
        assert!(
            !include_str!("sidebar.rs").contains("sidebar_bg"),
            "SidebarView 不能自绘 sidebar_bg，壳层底色统一由根容器提供"
        );
        assert!(
            !include_str!("icon_rail.rs").contains("bg(self.palette.rail_bg)"),
            "IconRail 不能无条件自绘 rail_bg，应走 palette.rail_overlay_bg()"
        );
        // 描边宽度必须始终占位（只换颜色），否则折叠切换时整条 Rail 会抖 1px。
        assert!(
            include_str!("icon_rail.rs").contains(".border_r_1()"),
            "IconRail 必须始终保留 1px 描边占位，只由 rail_divider 决定颜色"
        );
        // 折叠态卡片左侧必须有留白，否则卡片描边会贴着 Rail，在窗口中间
        // 画出一道贯通上下的竖线。
        assert!(
            include_str!("workspace_shell.rs").contains("pl(CONTENT_PADDING * progress)"),
            "折叠态主卡片必须补左侧 CONTENT_PADDING（按收起进度插值），不能贴着 Icon Rail"
        );
    }

    #[test]
    fn route_generation_replays_only_on_real_switches() {
        let mut generations = MotionGenerations::default();

        // 首次进入：两个代次都从 0 出发。
        assert_eq!(generations.card, 0);
        assert_eq!(generations.sidebar_mode, 0);

        // 插件中心 → 设置：跨模式，两个代次都推进。
        assert!(generations.enter_route(&ShellRoute::PluginHub, &ShellRoute::Settings));
        assert_eq!(generations.card, 1);
        assert_eq!(generations.sidebar_mode, 1);

        let notes = ShellRoute::Plugin("melody.notes".to_string());
        let assistant = ShellRoute::Plugin("melody.assistant".to_string());

        // 设置 → 插件页：跨模式，两个代次都推进。
        assert!(generations.enter_route(&ShellRoute::Settings, &notes));
        assert_eq!(generations.card, 2);
        assert_eq!(generations.sidebar_mode, 2);

        // 插件页 → 插件页：同一侧栏模式，只推动主卡片代次。
        assert!(!generations.enter_route(&notes, &assistant));
        assert_eq!(generations.card, 3);
        assert_eq!(generations.sidebar_mode, 2);
    }

    #[test]
    fn ordinary_redraws_keep_the_same_animation_id() {
        // 回归：同一路由内输入搜索词 / 勾选列表项会触发大量重绘，
        // 只要代次不变，入场动画的 `ElementId` 就必须完全一致，否则
        // `with_animation` 会把动画从头播一遍。
        let mut generations = MotionGenerations::default();
        assert!(generations.enter_route(&ShellRoute::PluginHub, &ShellRoute::Settings));
        let entered = generations;

        // 模拟「同一页面内的普通重绘」：没有新的路由切换，代次原样保留。
        for _ in 0..10 {
            assert_eq!(generations, entered);
        }

        // 重复点击同一个路由也不会推进代次（`navigate_to` 提前返回）。
        // 这里直接比对 key 与代次拼出来的 id 语义。
        assert_eq!(
            crate::motion::transition_id("route-card", &ShellRoute::Settings.key(), entered.card),
            crate::motion::transition_id("route-card", &ShellRoute::Settings.key(), entered.card)
        );
    }

    #[test]
    fn plugin_sidebar_width_is_only_a_clamped_route_entry_default() {
        let mut widths = SidebarRouteWidth::default();
        let plugin = ShellRoute::Plugin("melody.notes".to_string());
        // 首次进入插件路由：声明值经宿主上限收敛后作为初值。
        assert_eq!(widths.resolve(&plugin, Some(480.0)), Some(380.0));
        assert_eq!(widths.resolve(&plugin, Some(200.0)), Some(380.0));
        // 用户拖动后本路由以用户宽度为准，即使插件仍声明旧值。
        widths.user_resized();
        assert_eq!(widths.resolve(&plugin, Some(200.0)), None);
        // 进入另一个声明宽度的路由时才启用它自己的初值。
        let other = ShellRoute::Plugin("melody.other".to_string());
        assert_eq!(widths.resolve(&other, Some(300.0)), Some(300.0));
        // 切到内置路由不会沿用任何插件声明。
        assert_eq!(widths.resolve(&ShellRoute::Settings, None), None);
    }

    #[test]
    fn render_never_writes_the_animated_width_back() {
        // 硬约束（见 docs/08-MOTION-SYSTEM-SPEC.md §2.4）：侧栏伸缩动画期间
        // 严禁把中间宽度回写给 `AppState::set_sidebar_width`，否则连按
        // `Cmd+B` 会把配置写成某个中间值。`render` 只允许读 `AppState` 并
        // 推动自己的插值状态机。
        let source = include_str!("mod.rs");
        let render_impl = source
            .split("impl Render for ShellView")
            .nth(1)
            .and_then(|rest| rest.split("#[cfg(test)]").next())
            .unwrap_or_default();
        assert!(
            !render_impl.is_empty(),
            "找不到 `impl Render for ShellView`，守卫失效"
        );
        assert!(
            !render_impl.contains("set_sidebar_width"),
            "render 里不能回写侧栏宽度：动画中间值只活在 InterruptibleTransition 里"
        );
        // 侧栏宽度必须来自这个状态机，而不是直接铺配置值。
        assert!(
            render_impl.contains("sidebar_motion.value_at"),
            "侧栏宽度必须由可打断插值状态机采样"
        );
    }

    #[test]
    fn window_controls_are_mounted_only_where_the_system_draws_none() {
        // macOS 由系统在左上角画红绿灯，DOM 里不能多出任何窗口按钮节点；
        // Windows 才把自绘按钮挂到顶栏最右侧。模块本身保持全平台编译。
        assert!(
            include_str!("mod.rs").contains("window_controls::controls_for_platform()"),
            "窗口控制按钮必须走单一挂载点 controls_for_platform()"
        );
        assert!(
            include_str!("window_controls.rs").contains("cfg!(target_os = \"windows\").then("),
            "controls_for_platform() 必须按平台判定是否挂载"
        );
        assert_eq!(
            crate::shell::window_controls::controls_for_platform().is_some(),
            cfg!(target_os = "windows"),
            "只有 Windows 才自绘窗口控制按钮"
        );
    }

    #[test]
    fn sidebar_content_opacity_follows_the_animated_width() {
        // 满宽完全不透明，收到 0 时完全透明，中途线性衔接。
        assert!((sidebar_content_opacity(240.0, 240.0) - 1.0).abs() < f32::EPSILON);
        assert!((sidebar_content_opacity(120.0, 240.0) - 0.5).abs() < f32::EPSILON);
        assert!((sidebar_content_opacity(0.0, 240.0) - 0.0).abs() < f32::EPSILON);
        // 越界输入不能产生非法 alpha。
        assert!((sidebar_content_opacity(300.0, 240.0) - 1.0).abs() < f32::EPSILON);
        assert!((sidebar_content_opacity(-10.0, 240.0) - 0.0).abs() < f32::EPSILON);
        // 宽度配置缺失时不把整个界面擦掉。
        assert!((sidebar_content_opacity(0.0, 0.0) - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn plugin_hub_route_is_full_width_and_keeps_the_stored_preference() {
        use super::{effective_collapsed, route_has_sidebar};

        let hub = ShellRoute::PluginHub;
        assert_eq!(hub.title(), "插件中心");
        assert_eq!(hub.key(), "plugin-hub");
        assert!(!route_has_sidebar(&hub, None));

        // 没有侧栏 → 有效折叠态恒为 true（主卡片自动全宽铺满 Icon Rail 右侧）。
        assert!(effective_collapsed(false, route_has_sidebar(&hub, None)));
        assert!(effective_collapsed(true, route_has_sidebar(&hub, None)));
        // 但用户的持久化偏好不会被改写：切回设置时原样恢复。
        assert!(!effective_collapsed(
            false,
            route_has_sidebar(&ShellRoute::Settings, None)
        ));

        // 源码守卫：插件中心不得写回 `AppState::sidebar_collapsed`。
        let render_impl = include_str!("mod.rs")
            .split("impl Render for ShellView")
            .nth(1)
            .and_then(|rest| rest.split("#[cfg(test)]").next())
            .unwrap_or_default();
        assert!(
            !render_impl.is_empty(),
            "找不到 ShellView::render，守卫失效"
        );
        assert!(
            !render_impl.contains("set_sidebar_collapsed"),
            "插件中心（无侧栏路由）不得覆盖侧栏折叠偏好"
        );
        // 插件中心必须真的作为主卡片内容挂进来，而不是空白占位。
        assert!(
            include_str!("mod.rs").contains("ShellRoute::PluginHub => self.plugin_hub_view"),
            "插件中心路由必须渲染 PluginHubView"
        );
    }

    #[test]
    fn icon_rail_splits_plugin_entries_and_system_entries() {
        use crate::plugins::pages::PluginSummary;

        use super::{is_system_rail_route, rail_entries_for};

        let summary = |id: &str, label: &str, order: i32| PluginSummary {
            id: id.to_string(),
            name: format!("插件 {id}"),
            label: label.to_string(),
            icon: "puzzle".to_string(),
            custom_icon_path: None,
            order,
            enabled: true,
            has_settings: false,
            exports: 0,
        };

        // 没有插件时：顶部留白，底部固定是插件中心 + 设置。
        let (top, bottom) = rail_entries_for(&[]);
        assert!(
            top.is_empty(),
            "没有任何已启用插件时，Icon Rail 顶部必须留白"
        );
        assert_eq!(
            bottom
                .iter()
                .map(|entry| entry.route.clone())
                .collect::<Vec<_>>(),
            vec![ShellRoute::PluginHub, ShellRoute::Settings]
        );
        assert_eq!(bottom[0].label, "插件中心");
        assert_eq!(bottom[1].label, "设置");

        // 系统区两个入口既不在顶部区，也永远不会被插件挤走。
        for entry in &bottom {
            assert!(is_system_rail_route(&entry.route));
            assert!(
                !top.iter().any(|other| other.route == entry.route),
                "{} 只能出现在底部系统区",
                entry.label
            );
        }
        for entry in &top {
            assert!(!is_system_rail_route(&entry.route));
        }

        // 挂上插件后：插件全部进顶部区，系统区保持不变。
        let plugins = [
            summary("melody.notes", "文档库", 100),
            summary("melody.assistant", "助手", 200),
        ];
        let (top, bottom) = rail_entries_for(&plugins);
        assert_eq!(
            top.iter()
                .map(|entry| entry.route.clone())
                .collect::<Vec<_>>(),
            vec![
                ShellRoute::Plugin("melody.notes".to_string()),
                ShellRoute::Plugin("melody.assistant".to_string()),
            ]
        );
        assert_eq!(top[0].label, "文档库");
        assert_eq!(top.len(), 2);
        assert_eq!(bottom.len(), 2);
        assert!(bottom
            .iter()
            .all(|entry| !matches!(entry.route, ShellRoute::Plugin(_))));
    }

    #[test]
    fn effective_rail_bottom_deduplicates_plugin_hub_only_when_workbench_marketplace_visible() {
        use super::{effective_rail_bottom_entries, SidebarMode};

        let routes = |entries: Vec<crate::shell::icon_rail::RailEntry>| {
            entries.into_iter().map(|e| e.route).collect::<Vec<_>>()
        };

        // 工作台侧栏展开且市场可见：省略重复的「插件中心」，仅保留「设置」。
        assert_eq!(
            routes(effective_rail_bottom_entries(
                SidebarMode::Workbench,
                false,
                true,
            )),
            vec![ShellRoute::Settings]
        );

        // 工作台侧栏折叠：保留「插件中心」与「设置」，确保入口可达。
        assert_eq!(
            routes(effective_rail_bottom_entries(
                SidebarMode::Workbench,
                true,
                true,
            )),
            vec![ShellRoute::PluginHub, ShellRoute::Settings]
        );

        // 工作台侧栏展开但用户隐藏了「市场」：Rail 仍保留「插件中心」。
        assert_eq!(
            routes(effective_rail_bottom_entries(
                SidebarMode::Workbench,
                false,
                false,
            )),
            vec![ShellRoute::PluginHub, ShellRoute::Settings]
        );

        // 设置 / 插件模式：无论折叠与否，Rail 始终保留「插件中心」。
        for mode in [SidebarMode::Settings, SidebarMode::Plugin] {
            for collapsed in [false, true] {
                assert_eq!(
                    routes(effective_rail_bottom_entries(mode, collapsed, true)),
                    vec![ShellRoute::PluginHub, ShellRoute::Settings],
                    "mode={mode:?}, collapsed={collapsed} 时必须保留插件中心"
                );
            }
        }
    }

    #[gpui_kit::test]
    fn open_settings_agents_command_routes_to_agents_page(cx: &mut TestAppContext) {
        use melody_core::{AppConfig, ConfigStore};

        use super::ShellView;
        use crate::app_state::AppState;
        use crate::command_palette::CommandId;
        use crate::settings::SettingsEntry;

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let store = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(store, AppConfig::default())));
        let (shell, cx) = cx.add_window_view(|window, cx| ShellView::new(app_state, window, cx));
        cx.run_until_parked();

        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.run_command(CommandId::OpenSettingsAgents, window, cx);
            });
        });
        cx.run_until_parked();
        shell.read_with(cx, |shell, cx| {
            assert_eq!(shell.route, ShellRoute::Settings);
            assert_eq!(
                shell.settings_view.read(cx).entry(),
                &SettingsEntry::Agents,
                "命令面板「设置：Agents」必须落到 Agents 设置页"
            );
        });
    }

    #[gpui_kit::test]
    fn palette_command_toggles_split_and_persists(cx: &mut TestAppContext) {
        use melody_core::{AppConfig, ConfigStore};

        use super::ShellView;
        use crate::app_state::AppState;
        use crate::command_palette::CommandId;

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let store = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(store, AppConfig::default())));
        let (shell, cx) =
            cx.add_window_view(|window, cx| ShellView::new(app_state.clone(), window, cx));
        cx.run_until_parked();
        assert!(!shell.read_with(cx, |shell, _| shell.workbench_split.is_open()));
        assert!(shell.read_with(cx, |shell, _| shell.workbench_secondary.is_none()));

        // 命令面板「切换分屏」打开分屏：创建次窗格并写入配置。
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.run_command(CommandId::ToggleWorkbenchSplit, window, cx);
            });
        });
        assert!(shell.read_with(cx, |shell, _| shell.workbench_split.is_open()));
        assert!(shell.read_with(cx, |shell, _| shell.workbench_secondary.is_some()));
        assert!(app_state.read_with(cx, |state, _| state.workbench().split_open));
        assert!(
            (app_state.read_with(cx, |state, _| state.workbench().split_ratio) - 0.5).abs()
                < f32::EPSILON
        );

        // 再执行一次关闭分屏：释放次窗格并把开关写回 false（比例保留）。
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.run_command(CommandId::ToggleWorkbenchSplit, window, cx);
            });
        });
        assert!(!shell.read_with(cx, |shell, _| shell.workbench_split.is_open()));
        assert!(shell.read_with(cx, |shell, _| shell.workbench_secondary.is_none()));
        assert!(!app_state.read_with(cx, |state, _| state.workbench().split_open));
    }

    #[gpui_kit::test]
    fn message_search_shortcut_filters_and_opens_session(cx: &mut TestAppContext) {
        use agents_db::{
            Db, Message, MessageRepo, MessageRole, Session, SessionRepo, Workspace, WorkspaceRepo,
        };
        use melody_core::{AppConfig, ConfigStore};

        use super::ShellView;
        use crate::app_state::AppState;
        use crate::command_palette::CommandId;
        use crate::search_dialog::{hit_count, SearchStatus};
        use crate::shortcuts::{register_key_bindings, SHORTCUT_SPECS};

        cx.update(gpui_kit::init);
        cx.update(register_key_bindings);
        let dir = tempfile::tempdir().expect("临时目录");
        let config_root = dir.path().join("config");
        let db_path = config_root.join("workbench").join("workbench.db");
        let db = Db::open(&db_path).expect("打开工作台数据库");
        db.migrate().expect("迁移工作台数据库");
        let workspace = Workspace::new("搜索测试", "/tmp/search-test");
        WorkspaceRepo::new(db.clone())
            .insert(&workspace)
            .expect("插入工作区");
        let session = Session::new(&workspace.id, "claude-code", "苹果派会话");
        let session_id = session.id.clone();
        SessionRepo::new(db.clone())
            .insert(&session)
            .expect("插入会话");
        MessageRepo::new(db)
            .insert(&Message::new(
                session_id.clone(),
                MessageRole::User,
                "请帮我写下 apple pie 的做法",
            ))
            .expect("插入消息");

        let mut config = AppConfig::default();
        config.appearance.reduce_motion = true;
        // 存量用户：已经完成首次引导，快捷键不受引导覆盖层拦截。
        config.onboarding.mark_completed();
        let store = ConfigStore::new(&config_root);
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(store, config)));
        let (shell, cx) =
            cx.add_window_view(|window, cx| ShellView::new(app_state.clone(), window, cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(!shell.read_with(cx, |shell, cx| {
            shell.search_dialog.read(cx).is_visible()
        }));

        let keystroke = SHORTCUT_SPECS
            .iter()
            .find(|spec| spec.id == "open-message-search")
            .and_then(|spec| spec.keystroke())
            .expect("快捷键表应包含搜索消息");
        cx.simulate_keystrokes(keystroke);
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            shell.read_with(cx, |shell, cx| shell.search_dialog.read(cx).is_visible()),
            "Cmd/Ctrl+Shift+F 应打开消息搜索弹窗"
        );
        assert!(cx.debug_bounds("search-dialog-panel").is_some());

        cx.simulate_input("apple pie");
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(
                crate::search_dialog::SEARCH_DEBOUNCE_MS + 20,
            ));
        cx.run_until_parked();
        let (status, hits) = shell.read_with(cx, |shell, cx| {
            let dialog = shell.search_dialog.read(cx);
            (dialog.status().clone(), hit_count(dialog.groups()))
        });
        assert!(matches!(status, SearchStatus::Results));
        assert_eq!(hits, 1);

        // 回车打开命中：切到工作台并选中命中消息所属会话。
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(!shell.read_with(cx, |shell, cx| {
            shell.search_dialog.read(cx).is_visible()
        }));
        assert_eq!(
            app_state.read_with(cx, |state, _| state.workbench().active_session_id.clone()),
            Some(session_id)
        );

        // 命令面板「搜索消息」命令也能打开弹窗，Esc 关闭。
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.run_command(CommandId::OpenSearchMessages, window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(shell.read_with(cx, |shell, cx| shell.search_dialog.read(cx).is_visible()));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!shell.read_with(cx, |shell, cx| {
            shell.search_dialog.read(cx).is_visible()
        }));
    }

    #[gpui_kit::test]
    fn shell_restores_persisted_split_layout_on_startup(cx: &mut TestAppContext) {
        use melody_core::{AppConfig, ConfigStore};

        use super::ShellView;
        use crate::app_state::AppState;

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let store = ConfigStore::new(dir.path().join("config"));
        let mut config = AppConfig::default();
        config.workbench.set_split(true, 0.63);
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(store, config)));
        let (shell, cx) =
            cx.add_window_view(|window, cx| ShellView::new(app_state.clone(), window, cx));
        cx.run_until_parked();
        assert!(shell.read_with(cx, |shell, _| shell.workbench_split.is_open()));
        assert!(
            (shell.read_with(cx, |shell, _| shell.workbench_split.ratio()) - 0.63).abs() < 1e-5
        );
        assert!(
            shell.read_with(cx, |shell, _| shell.workbench_secondary.is_some()),
            "启动恢复分屏时次窗格应同时创建"
        );
    }

    #[gpui_kit::test]
    fn split_shortcut_toggles_split(cx: &mut TestAppContext) {
        use melody_core::{AppConfig, ConfigStore};

        use super::ShellView;
        use crate::app_state::AppState;
        use crate::shortcuts::{register_key_bindings, SHORTCUT_SPECS};

        cx.update(gpui_kit::init);
        cx.update(register_key_bindings);
        let dir = tempfile::tempdir().expect("临时目录");
        let store = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(store, AppConfig::default())));
        let (shell, cx) =
            cx.add_window_view(|window, cx| ShellView::new(app_state.clone(), window, cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(!shell.read_with(cx, |shell, _| shell.workbench_split.is_open()));
        let keystroke = SHORTCUT_SPECS
            .iter()
            .find(|spec| spec.id == "toggle-workbench-split")
            .and_then(|spec| spec.keystroke())
            .expect("快捷键表应包含切换分屏");
        cx.simulate_keystrokes(keystroke);
        cx.run_until_parked();
        assert!(
            shell.read_with(cx, |shell, _| shell.workbench_split.is_open()),
            "快捷键应切换分屏"
        );
    }

    #[gpui_kit::test]
    fn render_time_lost_mouse_up_fallback_persists_dragged_ratio(cx: &mut TestAppContext) {
        use melody_core::{AppConfig, ConfigStore};

        use super::ShellView;
        use crate::app_state::AppState;

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let store = ConfigStore::new(dir.path().join("config"));
        let mut config = AppConfig::default();
        config.workbench.set_split(true, 0.5);
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(store, config)));
        let (shell, cx) =
            cx.add_window_view(|window, cx| ShellView::new(app_state.clone(), window, cx));
        cx.run_until_parked();

        // 拖拽改了比例但松手事件丢失（例如 Cmd+Tab 失焦）：只剩 drag_started。
        shell.update(cx, |shell, _| {
            shell.workbench_split.begin_drag(100.0);
            assert!(shell.workbench_split.drag_to(200.0, 1000.0));
            assert!(shell.workbench_split.drag_started());
            assert!(shell.workbench_split.is_dragging());
        });
        assert!(
            (app_state.read_with(cx, |state, _| state.workbench().split_ratio) - 0.5).abs()
                < f32::EPSILON,
            "渲染前不应提前写配置"
        );
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            !shell.read_with(cx, |shell, _| shell.workbench_split.drag_started()),
            "渲染兜底应结束拖拽"
        );
        assert!(!shell.read_with(cx, |shell, _| shell.workbench_split.is_dragging()));
        let ratio = app_state.read_with(cx, |state, _| state.workbench().split_ratio);
        assert!(
            (ratio - 0.6).abs() < 0.02,
            "丢失松手事件时渲染兜底应持久化拖拽比例，实际 {ratio}"
        );
    }

    #[test]
    fn plugin_hub_command_opens_the_first_class_page() {
        use crate::command_palette::{CommandCategory, CommandId, COMMANDS};

        let command = COMMANDS
            .iter()
            .find(|command| command.id == CommandId::OpenPluginHub)
            .unwrap_or_else(|| panic!("命令面板必须提供「插件中心」"));
        assert_eq!(command.title, "插件中心");
        assert_eq!(command.subtitle, "管理已安装插件与浏览插件市场");
        assert_eq!(command.category, CommandCategory::Navigation);
        for keyword in ["plugin", "插件", "市场", "marketplace"] {
            assert!(command.keywords.contains(&keyword));
        }
        // 旧的「设置 → 插件管理」入口已经彻底移除。
        assert!(!COMMANDS
            .iter()
            .any(|command| command.title.contains("插件管理")));
    }

    #[test]
    fn rail_plugin_sections_split_pinned_and_temporarily_active_plugins() {
        use crate::plugins::pages::PluginSummary;

        use super::rail_plugin_sections;

        let summary = |id: &str, order: i32| PluginSummary {
            id: id.to_string(),
            name: format!("插件 {id}"),
            label: format!("入口 {id}"),
            icon: "puzzle".to_string(),
            custom_icon_path: None,
            order,
            enabled: true,
            has_settings: false,
            exports: 0,
        };
        let plugins = [
            summary("melody.notes", 100),
            summary("melody.assistant", 200),
            summary("melody.timer", 300),
        ];

        // 全部固定：常驻区保持传入顺序（= 用户顺序），没有临时区。
        let all_pinned = rail_plugin_sections(&plugins, &ShellRoute::PluginHub, |_| true);
        assert!(all_pinned.has_enabled);
        assert_eq!(
            all_pinned
                .pinned
                .iter()
                .map(|entry| entry.route.clone())
                .collect::<Vec<_>>(),
            vec![
                ShellRoute::Plugin("melody.notes".to_string()),
                ShellRoute::Plugin("melody.assistant".to_string()),
                ShellRoute::Plugin("melody.timer".to_string()),
            ]
        );
        assert!(all_pinned.temporary.is_none());

        // 激活的恰好是未固定插件：它只进临时区，不进常驻区。
        let with_temp = rail_plugin_sections(
            &plugins,
            &ShellRoute::Plugin("melody.assistant".into()),
            |id| id != "melody.assistant",
        );
        assert_eq!(
            with_temp
                .pinned
                .iter()
                .map(|entry| entry.route.clone())
                .collect::<Vec<_>>(),
            vec![
                ShellRoute::Plugin("melody.notes".to_string()),
                ShellRoute::Plugin("melody.timer".to_string()),
            ]
        );
        let temporary = with_temp
            .temporary
            .as_ref()
            .unwrap_or_else(|| panic!("激活的未固定插件必须出现在临时区"));
        assert_eq!(
            temporary.route,
            ShellRoute::Plugin("melody.assistant".to_string())
        );
        assert_eq!(temporary.label, "入口 melody.assistant");

        // 未固定的插件没被激活：只隐藏，不进临时区。
        let idle_unpinned =
            rail_plugin_sections(&plugins, &ShellRoute::PluginHub, |id| id != "melody.timer");
        assert_eq!(idle_unpinned.pinned.len(), 2);
        assert!(idle_unpinned.temporary.is_none());

        // 全部取消固定：常驻区为空，但 `...` 按钮仍要出现（has_enabled）。
        let none_pinned =
            rail_plugin_sections(&plugins, &ShellRoute::Plugin("melody.notes".into()), |_| {
                false
            });
        assert!(none_pinned.pinned.is_empty());
        assert!(none_pinned.has_enabled);
        assert_eq!(
            none_pinned
                .temporary
                .as_ref()
                .map(|entry| entry.route.clone()),
            Some(ShellRoute::Plugin("melody.notes".to_string()))
        );

        // 一个已启用插件都没有：`...` 不出现，Rail 顶部留白。
        let empty = rail_plugin_sections(&[], &ShellRoute::PluginHub, |_| true);
        assert!(!empty.has_enabled);
        assert!(empty.pinned.is_empty());
        assert!(empty.temporary.is_none());

        // 激活的是系统页：临时区永远为空（系统页不属于插件）。
        let settings_active = rail_plugin_sections(&plugins, &ShellRoute::Settings, |_| false);
        assert!(settings_active.temporary.is_none());
    }

    #[test]
    fn rail_menu_escape_uses_root_key_capture_not_input_only_action() {
        let source = include_str!("mod.rs");
        // 只扫描生产代码：测试模块自己的字符串字面量不能影响判定。
        // 注意不能按第一个 `#[cfg(test)]` 截断——`rail_entries_for` 等测试
        // 辅助函数也带这个属性，会提前把 render 实现切掉。
        let production = source.split("mod tests {").next().unwrap_or(source);
        let render_impl = production
            .split("impl Render for ShellView")
            .nth(1)
            .unwrap_or_default();
        assert!(
            !render_impl.is_empty(),
            "找不到 ShellView::render，守卫失效"
        );
        assert!(
            render_impl.contains(".capture_key_down(cx.listener(Self::on_rail_menu_key_down))"),
            "Esc 关闭菜单必须在壳层根做原始按键捕获：Escape 动作只绑在 Input 键上下文，菜单不抢焦点时不会触发"
        );

        let handler = production
            .split("fn on_rail_menu_key_down")
            .nth(1)
            .and_then(|rest| rest.split("\n    fn ").next())
            .unwrap_or_default();
        assert!(
            !handler.is_empty(),
            "找不到 on_rail_menu_key_down，守卫失效"
        );
        assert!(
            handler.contains("rail_menu_open"),
            "只在菜单展开时响应 Esc，不能影响其它页面的 Esc 行为"
        );
        assert!(handler.contains("\"escape\""), "只响应 Esc 键");
        assert!(
            !handler.contains("stop_propagation"),
            "不能吞掉输入框自己的 Esc 语义"
        );
        // 旧实现依赖只在 Input 上下文生效的 Escape 动作：菜单不抢焦点时
        // 回调永远不触发，禁止回退。
        assert!(
            !production.contains("on_rail_menu_escape"),
            "不能回退到 Escape 动作（菜单不抢焦点时永不触发）"
        );
    }

    #[test]
    fn overview_card_data_resolves_real_names_from_db_and_falls_back_honestly(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::TempDir::new()?;
        let (workspace, session) = read_overview_card_data(dir.path(), Some("ws-1"), Some("s-1"));
        let workspace = workspace.expect("有工作区 id 时必须有工作区卡片");
        assert_eq!(workspace.name, "未知工作区", "数据库缺失时不能伪造名称");
        assert!(workspace.path.is_none());
        let session = session.expect("有会话 id 时必须有会话卡片");
        assert_eq!(session.title, "未命名会话");
        assert_eq!(session.workspace_name, "未知工作区");
        assert!(session.agent.is_none());
        assert_eq!(
            read_overview_card_data(dir.path(), None, None),
            (None, None)
        );

        let workbench_dir = dir.path().join("workbench");
        std::fs::create_dir_all(&workbench_dir)?;
        let db = agents_db::Db::open(&workbench_dir.join("workbench.db"))?;
        db.migrate()?;
        let mut stored_workspace = agents_db::Workspace::new("melody", "/tmp/melody");
        stored_workspace.id = "ws-1".to_string();
        agents_db::WorkspaceRepo::new(db.clone()).insert(&stored_workspace)?;
        let mut stored_session = agents_db::Session::new("ws-1", "claude-code", "实现总览卡片");
        stored_session.id = "s-1".to_string();
        agents_db::SessionRepo::new(db.clone()).insert(&stored_session)?;
        let mut untitled = agents_db::Session::new("ws-1", "codex", "");
        untitled.id = "s-2".to_string();
        agents_db::SessionRepo::new(db).insert(&untitled)?;

        let (workspace, session) = read_overview_card_data(dir.path(), Some("ws-1"), Some("s-1"));
        let workspace = workspace.expect("工作区记录存在");
        assert_eq!(workspace.name, "melody");
        assert_eq!(workspace.path.as_deref(), Some("/tmp/melody"));
        let session = session.expect("会话记录存在");
        assert_eq!(session.title, "实现总览卡片");
        assert_eq!(session.workspace_name, "melody");
        assert_eq!(session.agent.as_deref(), Some("claude-code"));

        let (_, untitled_card) = read_overview_card_data(dir.path(), Some("ws-1"), Some("s-2"));
        let untitled_card = untitled_card.expect("会话记录存在");
        assert_eq!(untitled_card.title, "未命名会话");
        assert_eq!(untitled_card.workspace_name, "melody");
        assert_eq!(untitled_card.agent.as_deref(), Some("codex"));

        let (_, missing) = read_overview_card_data(dir.path(), Some("ws-1"), Some("s-missing"));
        let missing = missing.expect("缺失记录也要如实显示");
        assert_eq!(missing.title, "未命名会话");
        assert_eq!(missing.workspace_name, "未知工作区");
        assert!(missing.agent.is_none());
        Ok(())
    }

    #[test]
    fn session_board_snapshot_reads_real_db_and_live_statuses(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::TempDir::new()?;
        let empty = std::collections::HashSet::new();
        let missing =
            read_session_board_snapshot(dir.path(), &std::collections::HashMap::new(), &empty);
        assert!(
            missing.error.is_none(),
            "数据库还没创建时是空看板，不是错误"
        );
        assert!(missing.sessions.is_empty());
        assert!(missing.loaded_at_ms > 0);

        let workbench_dir = dir.path().join("workbench");
        std::fs::create_dir_all(&workbench_dir)?;
        let db = agents_db::Db::open(&workbench_dir.join("workbench.db"))?;
        db.migrate()?;
        let mut workspace = agents_db::Workspace::new("melody", "/tmp/melody");
        workspace.id = "ws-1".to_string();
        agents_db::WorkspaceRepo::new(db.clone()).insert(&workspace)?;
        let mut session = agents_db::Session::new("ws-1", "claude-code", "实现会话看板");
        session.id = "s-1".to_string();
        session.updated_at = 1_700_000_000_000;
        agents_db::SessionRepo::new(db.clone()).insert(&session)?;
        let mut child = agents_db::Session::new("ws-1", "claude-code", "子会话");
        child.id = "s-child".to_string();
        child.parent_session_id = Some("s-1".to_string());
        agents_db::SessionRepo::new(db).insert(&child)?;

        let mut live = std::collections::HashMap::new();
        live.insert("s-1".to_string(), agents_db::SessionStatus::Running);
        let snapshot = read_session_board_snapshot(dir.path(), &live, &empty);
        assert!(snapshot.error.is_none());
        assert_eq!(snapshot.sessions.len(), 1, "委托子会话不进入看板");
        assert_eq!(snapshot.sessions[0].session_id, "s-1");
        assert_eq!(snapshot.sessions[0].workspace_name, "melody");
        assert_eq!(
            snapshot.sessions[0].status,
            agents_db::SessionStatus::Running,
            "实时状态覆盖落库快照"
        );
        assert!(!snapshot.truncated);
        // 删除撤销窗口内的待删会话也从看板快照里滤掉。
        let hidden: std::collections::HashSet<String> = ["s-1".to_string()].into_iter().collect();
        let filtered = read_session_board_snapshot(dir.path(), &live, &hidden);
        assert!(filtered.sessions.is_empty(), "待删会话不得出现在总览看板");
        Ok(())
    }

    #[test]
    fn session_board_snapshot_excludes_archived_sessions_and_keeps_cap_honest(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::TempDir::new()?;
        let workbench_dir = dir.path().join("workbench");
        std::fs::create_dir_all(&workbench_dir)?;
        let db = agents_db::Db::open(&workbench_dir.join("workbench.db"))?;
        db.migrate()?;
        let mut workspace = agents_db::Workspace::new("melody", "/tmp/melody");
        workspace.id = "ws-1".to_string();
        agents_db::WorkspaceRepo::new(db.clone()).insert(&workspace)?;
        let repo = agents_db::SessionRepo::new(db);

        for index in 0..SESSION_BOARD_MAX_ENTRIES as i64 {
            let mut active =
                agents_db::Session::new("ws-1", "claude-code", format!("活动 {index}"));
            active.id = format!("active-{index:02}");
            active.updated_at = 1_000_000 + index;
            repo.insert(&active)?;
        }
        // 归档会话更新时间更晚：若未排除，会挤进看板并触发截断。
        for index in 0..5 {
            let mut archived =
                agents_db::Session::new("ws-1", "claude-code", format!("归档 {index}"));
            archived.id = format!("archived-{index}");
            archived.updated_at = 2_000_000 + index;
            repo.insert(&archived)?;
            assert!(repo.set_archived(&archived.id, true)?);
        }

        let empty = std::collections::HashSet::new();
        let snapshot =
            read_session_board_snapshot(dir.path(), &std::collections::HashMap::new(), &empty);
        assert!(snapshot.error.is_none());
        assert_eq!(
            snapshot.sessions.len(),
            SESSION_BOARD_MAX_ENTRIES,
            "归档会话不得占看板条目"
        );
        assert!(!snapshot.truncated, "归档会话不得触发看板截断");
        assert!(
            snapshot
                .sessions
                .iter()
                .all(|session| !session.session_id.starts_with("archived-")),
            "归档会话不得出现在总览看板"
        );
        assert_eq!(snapshot.sessions[0].session_id, "active-49");
        let counts = board_status_counts(&snapshot.sessions);
        assert_eq!(counts.total, SESSION_BOARD_MAX_ENTRIES, "计数不含归档会话");

        // 恢复归档后回到看板，并如实反映超过上限的截断。
        assert!(repo.set_archived("archived-0", false)?);
        let restored =
            read_session_board_snapshot(dir.path(), &std::collections::HashMap::new(), &empty);
        assert_eq!(restored.sessions.len(), SESSION_BOARD_MAX_ENTRIES);
        assert_eq!(restored.sessions[0].session_id, "archived-0");
        assert!(restored.truncated, "活动会话超过上限时如实标记截断");
        Ok(())
    }

    #[test]
    fn session_board_snapshot_caps_at_fifty_and_counts_match_snapshot(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use agents_db::SessionStatus;

        let dir = tempfile::TempDir::new()?;
        let workbench_dir = dir.path().join("workbench");
        std::fs::create_dir_all(&workbench_dir)?;
        let db = agents_db::Db::open(&workbench_dir.join("workbench.db"))?;
        db.migrate()?;
        let mut workspace = agents_db::Workspace::new("melody", "/tmp/melody");
        workspace.id = "ws-1".to_string();
        agents_db::WorkspaceRepo::new(db.clone()).insert(&workspace)?;
        let statuses = [
            SessionStatus::Running,
            SessionStatus::WaitingApproval,
            SessionStatus::Idle,
            SessionStatus::Error,
        ];
        let session_repo = agents_db::SessionRepo::new(db);
        let total = SESSION_BOARD_MAX_ENTRIES + 5;
        for index in 0..total {
            let mut session =
                agents_db::Session::new("ws-1", "claude-code", format!("会话 {index}"));
            session.id = format!("s-{index:03}");
            session.status = statuses[index % statuses.len()];
            session.created_at = 10_000 + index as i64;
            session.updated_at = 1_000_000 + index as i64;
            session_repo.insert(&session)?;
        }

        let empty = std::collections::HashSet::new();
        let snapshot =
            read_session_board_snapshot(dir.path(), &std::collections::HashMap::new(), &empty);
        assert!(snapshot.error.is_none());
        assert_eq!(
            snapshot.sessions.len(),
            SESSION_BOARD_MAX_ENTRIES,
            "看板快照截断到上限 50 条"
        );
        assert!(snapshot.truncated, "数据库里有更多会话时必须如实标记截断");
        assert_eq!(snapshot.sessions[0].session_id, "s-054");
        assert_eq!(
            snapshot.sessions[0].created_at, 10_054,
            "创建时间随快照保留"
        );
        assert!(snapshot
            .sessions
            .windows(2)
            .all(|pair| pair[0].updated_at >= pair[1].updated_at));

        let counts = board_status_counts(&snapshot.sessions);
        assert_eq!(counts.total, SESSION_BOARD_MAX_ENTRIES, "计数基于快照条目");
        assert_eq!(
            counts.running + counts.waiting_approval + counts.idle + counts.error,
            counts.total,
            "各状态计数之和等于快照总数"
        );
        assert_eq!(counts.running, 12);
        assert_eq!(counts.waiting_approval, 13);
        assert_eq!(counts.idle, 13);
        assert_eq!(counts.error, 12);
        Ok(())
    }

    #[gpui_kit::test]
    fn opening_bot_group_dialog_focuses_name_input(cx: &mut TestAppContext) {
        use melody_core::{AppConfig, ConfigStore};

        use super::{BotOverlay, ShellView, SidebarAction};
        use crate::app_state::AppState;

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let store = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(store, AppConfig::default())));
        let (shell, cx) =
            cx.add_window_view(|window, cx| ShellView::new(app_state.clone(), window, cx));
        cx.run_until_parked();

        // 新建分组：对话框打开后焦点直接落到名称输入框，无需先点击。
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.handle_sidebar_action(
                    SidebarAction::OpenCreateBotGroup { assign_bot: None },
                    window,
                    cx,
                );
                assert!(matches!(shell.bot_overlay, BotOverlay::CreateGroup { .. }));
            });
        });
        let input_focus = shell.read_with(cx, |shell, cx| {
            shell.bot_group_input.read(cx).focus_handle(cx)
        });
        assert_eq!(
            cx.update(|window, cx| window.focused(cx)),
            Some(input_focus),
            "新建分组对话框打开后名称输入框必须获得焦点"
        );

        // 重命名：同样聚焦，并全选当前名称，直接键入即可替换。
        let mut group_id = None;
        shell.update(cx, |shell, cx| {
            shell.update_sidebar_nav(cx, |nav| {
                group_id = nav.create_bot_group("研究");
            });
        });
        let group_id = group_id.expect("分组应创建成功");
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.handle_sidebar_action(
                    SidebarAction::OpenRenameBotGroup(group_id.clone()),
                    window,
                    cx,
                );
                let input = shell.bot_group_input.read(cx);
                assert_eq!(input.value().as_ref(), "研究");
                assert_eq!(
                    input.selected_range(),
                    0.."研究".len(),
                    "重命名打开时全选当前分组名"
                );
                assert!(matches!(shell.bot_overlay, BotOverlay::RenameGroup { .. }));
            });
        });
        let input_focus = shell.read_with(cx, |shell, cx| {
            shell.bot_group_input.read(cx).focus_handle(cx)
        });
        assert_eq!(
            cx.update(|window, cx| window.focused(cx)),
            Some(input_focus),
            "重命名对话框打开后名称输入框必须获得焦点"
        );
    }
}
