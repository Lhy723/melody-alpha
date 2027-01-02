//! 半透明可调宽侧边栏。
//!
//! 组成：38px 顶栏（折叠 + 前进/后退 + 拖拽区）+ 内容区。壳层只保留两种
//! 模式：设置导航（[`SidebarMode::Settings`]）与插件侧栏
//! （[`SidebarMode::Plugin`]）。早期 Wave 1–2 的「资料空间」假数据侧栏
//! （自定义空间 / 最近 / 回收站 / 自定义布局）已经全部移除。

use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    box_shadow,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Escape, Input, InputState},
    v_flex, ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, Theme,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use melody_core::config::{BotGroup, SIDEBAR_NAV_IDS};

use crate::motion::{
    animated_fade, animated_fade_overlay, ease_out, enter_opacity, presence_offset,
    presence_opacity, pulse_opacity, transition_id, FoldGlide, GlideRect, GlideTransition,
    InterruptibleTransition, PresenceTransition, DURATION_FAST, DURATION_FRAME_RISE,
    DURATION_GLIDE, DURATION_PULSE_REVEAL, DURATION_XS,
};
use crate::plugins::pages::PluginSummary;
use crate::settings::{SettingsEntry, SettingsSection};
use crate::shell::icon_rail::ICON_RAIL_WIDTH;
use crate::shell::titlebar::{SidebarTitleBar, TITLEBAR_HEIGHT};
use crate::shell::{ClickHandler, SidebarActionHandler};
use crate::theme_bridge::{
    ShellPalette, CAPTION_FONT_SIZE, HEADING_FONT_SIZE, SMALL_FONT_SIZE, UI_LINE_HEIGHT,
    WEIGHT_MEDIUM, WEIGHT_NORMAL, WEIGHT_SEMIBOLD,
};

/// Kettu 侧栏行字号（`--text-row` / `--ui-size`）。
const SIDEBAR_ROW_FONT_SIZE: f32 = 13.0;
/// Kettu 侧栏行高（`--text-row--line-height`）。
const SIDEBAR_ROW_LINE_HEIGHT: f32 = 20.0;
/// Kettu 侧栏分组标签字号（`--text-small`）。
const SIDEBAR_GROUP_FONT_SIZE: f32 = SMALL_FONT_SIZE;
/// Kettu 侧栏分组标签行高（`--text-group--line-height`）。
const SIDEBAR_GROUP_LINE_HEIGHT: f32 = 18.0;
/// Kettu 侧栏提示 / 计数 / 快捷键字号（`--text-caption`）。
const SIDEBAR_HINT_FONT_SIZE: f32 = CAPTION_FONT_SIZE;
/// Kettu 侧栏提示行高（`--text-caption--line-height`）。
const SIDEBAR_HINT_LINE_HEIGHT: f32 = 16.0;
/// Kettu 设置侧栏标题字号（`kettu-settings__title`）。
const SETTINGS_NAV_TITLE_FONT_SIZE: f32 = 14.0;
/// Kettu 设置侧栏标题行高。
const SETTINGS_NAV_TITLE_LINE_HEIGHT: f32 = 20.0;
/// Kettu 设置侧栏行间距（`gap: 1px`）。
const SETTINGS_NAV_ROW_GAP: f32 = 1.0;
/// Kettu 设置侧栏行圆角（px）。
const SETTINGS_NAV_ROW_RADIUS: f32 = 8.0;
/// Kettu 设置侧栏分组分割区总高度（上下各 6px + 中间 1px 细线）。
const SETTINGS_NAV_DIVIDER_HEIGHT: f32 = 13.0;

/// 侧边栏模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SidebarMode {
    /// Kettu 风格工作台导航（新建会话 / 总览 / 产物 / 定时任务 / 市场 / 用量 / Bot）。
    #[default]
    Workbench,
    /// 设置导航。
    Settings,
    /// 插件侧栏：内容完全由当前插件提交的 `ViewNode::Page::sidebar` 提供。
    Plugin,
}

impl SidebarMode {
    /// 稳定 id 片段（用作切换动画的 `ElementId` 一环）。
    pub fn key(self) -> &'static str {
        match self {
            Self::Workbench => "workbench",
            Self::Settings => "settings",
            Self::Plugin => "plugin",
        }
    }
}

/// Kettu 工作台侧栏导航项的当前高亮。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WorkbenchNav {
    /// 新建会话。
    #[default]
    NewSession,
    /// 总览。
    Overview,
    /// 产物。
    Artifacts,
    /// 定时任务。
    Routines,
    /// 市场（插件中心）。
    Marketplace,
    /// 用量。
    Usage,
    /// Bot。
    Bot,
}

/// 可自定义的内置导航项（`id` 与 [`SIDEBAR_NAV_IDS`] 一一对应）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BuiltinNavEntry {
    id: &'static str,
    nav: WorkbenchNav,
    label: &'static str,
    icon: IconName,
}

/// 六个内置导航项的展示元数据；顺序与默认顺序一致。
const BUILTIN_NAV: [BuiltinNavEntry; 6] = [
    BuiltinNavEntry {
        id: "overview",
        nav: WorkbenchNav::Overview,
        label: "总览",
        icon: IconName::LayoutDashboard,
    },
    BuiltinNavEntry {
        id: "artifacts",
        nav: WorkbenchNav::Artifacts,
        label: "产物",
        icon: IconName::Package,
    },
    BuiltinNavEntry {
        id: "routines",
        nav: WorkbenchNav::Routines,
        label: "定时任务",
        icon: IconName::CalendarClock,
    },
    BuiltinNavEntry {
        id: "marketplace",
        nav: WorkbenchNav::Marketplace,
        label: "市场",
        icon: IconName::Store,
    },
    BuiltinNavEntry {
        id: "usage",
        nav: WorkbenchNav::Usage,
        label: "用量",
        icon: IconName::ChartPie,
    },
    BuiltinNavEntry {
        id: "bot",
        nav: WorkbenchNav::Bot,
        label: "Bot",
        icon: IconName::Bot,
    },
];

fn builtin_nav(id: &str) -> Option<BuiltinNavEntry> {
    BUILTIN_NAV.iter().copied().find(|entry| entry.id == id)
}

fn workbench_nav_action(nav: WorkbenchNav) -> SidebarAction {
    match nav {
        WorkbenchNav::NewSession => SidebarAction::NewSession,
        WorkbenchNav::Overview => SidebarAction::OpenOverview,
        WorkbenchNav::Artifacts => SidebarAction::OpenArtifacts,
        WorkbenchNav::Routines => SidebarAction::OpenRoutines,
        WorkbenchNav::Marketplace => SidebarAction::OpenMarketplace,
        WorkbenchNav::Usage => SidebarAction::OpenUsage,
        WorkbenchNav::Bot => SidebarAction::OpenBot,
    }
}

/// 按配置的可见顺序解析真实内置导航项。
///
/// 未知 id、隐藏项与重复 id 一律忽略；配置中缺失的已知 id 按默认顺序补到
/// 末尾（与 `SidebarNavSettings::sanitize` 同规则），保证内置项不会因坏配置
/// 从侧栏消失。
fn visible_nav_entries(order: &[String], hidden: &[String]) -> Vec<BuiltinNavEntry> {
    let mut entries: Vec<BuiltinNavEntry> = Vec::with_capacity(BUILTIN_NAV.len());
    for id in order {
        if hidden.iter().any(|hidden_id| hidden_id == id) {
            continue;
        }
        if entries.iter().any(|entry| entry.id == id) {
            continue;
        }
        if let Some(entry) = builtin_nav(id) {
            entries.push(entry);
        }
    }
    for id in SIDEBAR_NAV_IDS {
        if hidden.iter().any(|hidden_id| hidden_id == id) {
            continue;
        }
        if entries.iter().any(|entry| entry.id == id) {
            continue;
        }
        if let Some(entry) = builtin_nav(id) {
            entries.push(entry);
        }
    }
    entries
}

/// 自定义菜单里的一行：内置导航项及其当前显隐 / 可移动状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavCustomizeEntry {
    /// 内置导航项 id。
    pub id: &'static str,
    /// 展示文案。
    pub label: &'static str,
    /// 图标。
    pub icon: IconName,
    /// 当前是否显示在侧栏。
    pub visible: bool,
    /// 是否还能上移（仅可见项参与排序）。
    pub can_move_up: bool,
    /// 是否还能下移。
    pub can_move_down: bool,
}

/// 组装自定义菜单的全部内置导航项：先列可见项（配置顺序），再补隐藏项（默认顺序）。
pub fn nav_customize_entries(order: &[String], hidden: &[String]) -> Vec<NavCustomizeEntry> {
    let visible = visible_nav_entries(order, hidden);
    let visible_count = visible.len();
    let mut entries: Vec<NavCustomizeEntry> = visible
        .iter()
        .enumerate()
        .map(|(index, entry)| NavCustomizeEntry {
            id: entry.id,
            label: entry.label,
            icon: entry.icon,
            visible: true,
            can_move_up: index > 0,
            can_move_down: index + 1 < visible_count,
        })
        .collect();
    for id in SIDEBAR_NAV_IDS {
        let is_hidden = hidden.iter().any(|hidden_id| hidden_id == id);
        let already_visible = entries.iter().any(|entry| entry.id == id);
        if let Some(entry) = builtin_nav(id).filter(|_| is_hidden && !already_visible) {
            entries.push(NavCustomizeEntry {
                id: entry.id,
                label: entry.label,
                icon: entry.icon,
                visible: false,
                can_move_up: false,
                can_move_down: false,
            });
        }
    }
    entries
}

/// 自定义菜单是否处于默认状态（全部显示且顺序与默认一致）。
fn nav_customize_is_default(entries: &[NavCustomizeEntry]) -> bool {
    entries.len() == SIDEBAR_NAV_IDS.len()
        && entries
            .iter()
            .zip(SIDEBAR_NAV_IDS)
            .all(|(entry, id)| entry.visible && entry.id == id)
}

/// 自定义菜单的宽度（固定）。
pub const NAV_CUSTOMIZE_WIDTH: Pixels = px(236.);
/// 自定义菜单的最大高度：超过后列表纵向滚动。
const NAV_CUSTOMIZE_MAX_HEIGHT: Pixels = px(360.);

/// 自定义菜单弹出位置的左上角（窗口坐标）：贴在侧栏导航区底部滑杆按钮下方。
pub fn nav_customize_menu_origin(visible_rows: usize) -> Point<Pixels> {
    let rows = visible_rows.max(1) as f32;
    let nav_height = rows * NAV_ROW_HEIGHT + (rows - 1.0) * ROW_GAP;
    point(
        ICON_RAIL_WIDTH + px(10.),
        TITLEBAR_HEIGHT + px(4.) + px(nav_height) + px(ROW_GAP + 26.),
    )
}

/// 指针进出回调（只带悬停布尔值，不参与逐帧布局）。
type HoverHandler = Rc<dyn Fn(bool, &mut Window, &mut App)>;

/// 可折叠分组（Bot / 项目）的渲染参数。
///
/// 收进一个结构体而不是继续堆参数：`workbench_fold_section` 已经要同时
/// 描述身份、显隐状态机、展开态与内容，逐项平铺容易错位。
struct FoldSection {
    /// ElementId 前缀。
    id: &'static str,
    /// 分组标题。
    title: &'static str,
    /// 分组序号（对应 `SidebarMotionState::folds`）。
    fold: usize,
    /// 分组内容是否已挂载（折叠显隐状态机）。
    mounted: bool,
    /// 是否展开（决定箭头方向与折叠目标）。
    expanded: bool,
    /// A19 折叠高度（px）。
    height: f32,
    /// A19 内容透明度（0..=1）。
    content_opacity: f32,
    /// A19 高度滑行是否仍在播放（收起时 PresenceTransition 先卸载，这里兜住）。
    running: bool,
    /// 指针悬停进度（0..=1），驱动 A26 的箭头渐显与标签提亮。
    hover: f32,
    /// 指针进出分组头时的回调。
    on_hover: Option<HoverHandler>,
    /// 点击分组头时的回调。
    on_toggle: Option<ClickHandler>,
    /// 跨帧动效状态（回写量到的内容高度）。
    motion: Entity<SidebarMotionState>,
    /// 分组内容。
    content: AnyElement,
}

/// 侧栏 Bot 列表里的一个区块：命名分组，或末尾的「未分组」区。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotGroupSection {
    /// 分组 id；`None` 表示未分组的 Bot。
    pub id: Option<String>,
    /// 分组名；未分组区为「未分组」。
    pub name: String,
    /// 分组是否折叠；未分组区始终展开。
    pub collapsed: bool,
    /// 组内 Bot 名称（保持 Bot 列表原顺序）。
    pub bots: Vec<String>,
}

/// 按配置的分组顺序组装 Bot 区块。
///
/// 命名分组按配置顺序输出（空分组也保留，界面展示真实空态），组内 Bot 按原名称
/// 列表顺序排列；未分组的 Bot 无论是否配置了分组都保持可见，统一落在最后的
/// `id = None` 区块；未知分组归属与未知 Bot 一律忽略。
pub fn bot_group_sections(
    bots: &[String],
    groups: &[BotGroup],
    members: &BTreeMap<String, String>,
) -> Vec<BotGroupSection> {
    let mut sections: Vec<BotGroupSection> = groups
        .iter()
        .map(|group| BotGroupSection {
            id: Some(group.id.clone()),
            name: group.name.clone(),
            collapsed: group.collapsed,
            bots: Vec::new(),
        })
        .collect();
    let mut ungrouped = Vec::new();
    for bot in bots {
        let assigned = members.get(bot).and_then(|group_id| {
            sections
                .iter_mut()
                .find(|s| s.id.as_deref() == Some(group_id))
        });
        match assigned {
            Some(section) => section.bots.push(bot.clone()),
            None => ungrouped.push(bot.clone()),
        }
    }
    if !ungrouped.is_empty() {
        sections.push(BotGroupSection {
            id: None,
            name: "未分组".to_string(),
            collapsed: false,
            bots: ungrouped,
        });
    }
    sections
}

/// Kettu 工作台侧栏所需的视图数据。
///
/// 全部由 `ShellView` 从真实配置 / 工作台状态组装；侧栏不自己维护第二份数据源。
pub struct WorkbenchSidebarData {
    /// 当前高亮导航项。
    pub active: WorkbenchNav,
    /// 主窗口是否置顶（对齐 Kettu `appearance.alwaysOnTop`）。
    pub pinned: bool,
    /// 底栏用户名。
    pub display_name: String,
    /// Bot 分组区块（命名分组按配置顺序 + 末尾未分组 Bot）。
    pub bot_sections: Vec<BotGroupSection>,
    /// Bot 分组是否已挂载（折叠显隐状态机）。
    pub bots_mounted: bool,
    /// Bot 分组显隐进度（0..=1）。
    ///
    /// A19 折叠高度改由 `FoldTransition` 驱动后侧栏不再读取它；字段保留给
    /// 壳层的数据契约（`shell/mod.rs` 仍在填充），后续清理壳层时可一并移除。
    #[allow(dead_code)]
    pub bots_progress: f32,
    /// Bot 分组是否展开（决定箭头方向）。
    pub bots_expanded: bool,
    /// 项目 / 会话分组是否已挂载。
    pub projects_mounted: bool,
    /// 项目 / 会话分组显隐进度（0..=1）；同 [`Self::bots_progress`]，保留给壳层契约。
    #[allow(dead_code)]
    pub projects_progress: f32,
    /// 项目 / 会话分组是否展开。
    pub projects_expanded: bool,
    /// 可用更新数量；0 时不显示更新卡。
    pub update_count: usize,
    /// 更新卡副标题。
    pub update_detail: String,
    /// 更新卡是否已被用户关闭。
    pub update_card_dismissed: bool,
    /// 「用量」导航行尾部的紧凑 token 徽标；`None` 表示零用量或读取失败，不显示。
    pub usage_badge: Option<String>,
    /// 可见的内置导航项 id（按配置顺序；未知 / 重复 id 由渲染层忽略）。
    pub nav_order: Vec<String>,
    /// 被隐藏的内置导航项 id。
    pub nav_hidden: Vec<String>,
    /// 导航自定义菜单是否展开（决定滑杆按钮的选中态）。
    pub nav_customize_open: bool,
    /// 顶栏是否显示后退与前进按钮。
    pub toolbar_show_history: bool,
    /// 顶栏是否显示窗口置顶按钮。
    pub toolbar_show_pin: bool,
    /// 顶栏右侧是否显示搜索按钮。
    pub toolbar_show_search: bool,
    /// 顶栏右侧是否显示新建会话按钮。
    pub toolbar_show_new_session: bool,
    /// 工作台原生的项目 / 会话树（由 `WorkbenchSidebar` 提供）。
    pub workbench_tree: AnyElement,
}

/// 插件侧栏：顶部插件名 + 重载 / 设置入口，正文是插件自己的侧栏子树。
///
/// 壳层只负责摆放与毛玻璃容器（[`SidebarTitleBar`] 折叠 / 前进后退 / 分割条），
/// 内容与事件全部归属插件，宿主不注入任何假数据。
pub struct PluginSidebar {
    /// 插件展示名（侧栏顶部标题）。
    pub name: String,
    /// 插件自己的侧栏子树（已渲染成原生元素）。
    pub content: AnyElement,
    /// 重新加载插件。
    pub on_reload: ClickHandler,
    /// 打开该插件的设置子页；插件没有声明设置项时为 `None`。
    pub on_settings: Option<ClickHandler>,
}

/// 侧边栏触发的操作，由 `ShellView` 统一处理。
///
/// 不是 `Copy`：设置入口里的「插件设置」需要携带插件 id（`String`），
/// 每次点击克隆一份 action 即可，语义仍然是值语义。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SidebarAction {
    /// 折叠/展开侧边栏。
    Toggle,
    /// 选择设置分组。
    SelectSettings(SettingsEntry),
    /// 新建工作台会话（顶栏 / 导航首行 / 顶栏新建按钮）。
    NewSession,
    /// 打开总览。
    OpenOverview,
    /// 打开产物。
    OpenArtifacts,
    /// 打开定时任务。
    OpenRoutines,
    /// 打开市场（插件中心）。
    OpenMarketplace,
    /// 打开用量。
    OpenUsage,
    /// 打开 Bot 页。
    OpenBot,
    /// 打开工作台。
    OpenWorkbench,
    /// 打开设置页。
    OpenSettings,
    /// 切换主窗口置顶状态（对齐 Kettu `toggleAlwaysOnTop`）。
    TogglePin,
    /// 打开全局搜索（命令面板）。
    OpenSearch,
    /// 关闭底部更新提示卡。
    DismissUpdates,
    /// 打开更新详情（设置 → 关于）。
    OpenUpdates,
    /// 打开快捷键设置（设置 → 快捷键）。
    OpenShortcuts,
    /// 展开 / 折叠 Bot 分组。
    ToggleBots,
    /// 展开 / 折叠项目与会话分组。
    ToggleProjects,
    /// 新增一个本地 Bot 条目。
    AddBot,
    /// 删除指定 Bot 条目。
    RemoveBot(String),
    /// 展开 / 折叠一个 Bot 分组。
    ToggleBotGroup(String),
    /// 打开新建 Bot 分组对话框，可顺带把某个 Bot 移入新组。
    OpenCreateBotGroup {
        /// 可选：新建后立即移入该组的 Bot 名称。
        assign_bot: Option<String>,
    },
    /// 打开某个 Bot 分组的重命名对话框。
    OpenRenameBotGroup(String),
    /// 打开某个 Bot 分组的重命名 / 删除菜单。
    OpenBotGroupMenu(String),
    /// 打开某行 Bot 的「移入分组」菜单。
    OpenBotMenu(String),
    /// 关闭 Bot 分组弹层（对话框或菜单）。
    CloseBotOverlay,
    /// 提交 Bot 分组对话框（新建或重命名）。
    SubmitBotGroupDialog,
    /// 删除指定 Bot 分组（组内 Bot 回到未分组）。
    DeleteBotGroup(String),
    /// 把某个 Bot 移入分组；`group` 为 `None` 表示移出分组。
    MoveBotToGroup {
        /// Bot 名称。
        bot: String,
        /// 目标分组 id；`None` 表示移出分组。
        group: Option<String>,
    },
    /// 打开 / 关闭侧栏导航自定义菜单。
    ToggleNavCustomize,
    /// 切换某个内置导航项的显隐。
    ToggleNavEntry(String),
    /// 在可见顺序中上移 / 下移某个内置导航项。
    MoveNavEntry {
        /// 内置导航项 id。
        id: String,
        /// 位移：负数为上移，正数为下移。
        delta: i32,
    },
    /// 恢复默认导航顺序与显隐。
    ResetNavEntries,
}

// ── Kettu 侧栏动效（A18 / A20 / A25 / A26）──────────────────────────────────
//
// 对照 `docs/08-MOTION-SYSTEM-SPEC.md` 与 Kettu 的 `sidebar-glide.ts`、
// `.kettu-glide-fill`、`.kettu-side-label`：
//
// - A18：一条填充在行与行之间滑行（180ms / `ease_out_expo`）；指针停在行间
//   空隙时几何不动，离开容器才淡出；
// - A20：当前导航项换人时播一轮 950ms 定位脉冲；
// - A25：行尾工具（新建会话快捷键、Bot 移除按钮）悬停 120ms 渐显；
// - A26：折叠分组标签悬停提亮，箭头 120ms 渐显、方向切换 200ms 淡入。
//
// 状态机全部来自 [`crate::motion`]：这里只回答「指针在哪一行」并换算几何。
// 所有动画都有限、播完即停帧；`reduce_motion == true` 时全部瞬时落位。

/// 导航行高（px）。
const NAV_ROW_HEIGHT: f32 = 30.0;
/// 行间距（px）。
const ROW_GAP: f32 = 2.0;
/// 行圆角（px）。
const ROW_RADIUS: f32 = 7.0;
/// Bot 子行高（px）。
const BOT_ROW_HEIGHT: f32 = 22.0;
/// 底栏行高（px）。
const FOOTER_ROW_HEIGHT: f32 = 36.0;
/// 底栏填充高度（px）：比行高少 6px，上下各留 3px 呼吸。
const FOOTER_FILL_HEIGHT: f32 = 30.0;
/// 折叠分组数量（Bot / 项目）。
const FOLD_COUNT: usize = 2;

/// 侧栏账户弹出卡（对齐 Kettu `ProfileMenu` / `account-menu.tsx` / `sidebar-foot.css`）的输入属性。
pub struct AccountMenuProps<'a> {
    /// 控件 id 前缀，避免真实侧栏与预览页冲突。
    pub id_prefix: &'static str,
    /// 显示名称。
    pub display_name: &'a str,
    /// 名称下方的说明行（本地模式 / 主机系统 / 邮箱）。
    pub subtitle: &'a str,
    /// 头部名字后的套餐 / 模式微标签：`(文案, 是否付费强调色)`。
    pub badge: Option<(&'static str, bool)>,
    /// 「版本与更新」行右侧版本号。
    pub version: &'a str,
    /// 弹出动画进度（`0.0..=1.0`）。
    pub progress: f32,
    /// 点击「用量」回调。
    pub on_usage: Option<ClickHandler>,
    /// 点击「版本与更新」回调。
    pub on_updates: Option<ClickHandler>,
    /// 点击「快捷键」回调。
    pub on_shortcuts: Option<ClickHandler>,
    /// 点击「设置」回调。
    pub on_settings: Option<ClickHandler>,
}

/// 侧栏账户弹出卡（对齐 Kettu `ProfileMenu` / `account-menu.tsx` / `sidebar-foot.css`）。
pub fn render_account_menu_panel(props: AccountMenuProps<'_>, theme: &Theme) -> AnyElement {
    let is_dark = theme.mode.is_dark();
    let op = presence_opacity(props.progress);
    let sh = op * op * op;
    let popover_bg: Hsla = if is_dark {
        gpui::rgb(0x1c1c1f).into()
    } else {
        theme.background
    };
    let hover_bg = theme.muted.alpha(if is_dark { 0.36 } else { 0.42 });
    let initial = props
        .display_name
        .chars()
        .next()
        .map(String::from)
        .unwrap_or_else(|| "星".to_string());
    let divider = || {
        div()
            .w_full()
            .h(px(1.))
            .my(px(4.))
            .bg(theme.border.alpha(0.55))
    };
    let row_item = |suffix: &'static str,
                    icon: IconName,
                    label: &'static str,
                    end: String,
                    is_value: bool,
                    on_click: Option<ClickHandler>| {
        let mut row = h_flex()
            .id(SharedString::from(format!("{}-{suffix}", props.id_prefix)))
            .w_full()
            .h(px(30.))
            .px(px(8.))
            .gap(px(8.))
            .items_center()
            .rounded(px(ROW_RADIUS))
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .child(
                Icon::new(icon)
                    .with_size(px(15.))
                    .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(SIDEBAR_ROW_FONT_SIZE))
                    .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
                    .text_color(theme.foreground)
                    .child(label),
            )
            .when(!end.is_empty(), |el| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(if is_value { 12. } else { 11.5 }))
                        .text_color(if is_value {
                            theme.muted_foreground
                        } else {
                            theme.muted_foreground.alpha(0.7)
                        })
                        .child(end),
                )
            });
        if let Some(cb) = on_click {
            row = row.on_click(move |ev, window, cx| cb(ev, window, cx));
        }
        row
    };

    let head = h_flex()
        .w_full()
        .px(px(8.))
        .py(px(8.))
        .gap(px(10.))
        .items_center()
        .child(
            div()
                .flex_shrink_0()
                .size(px(32.))
                .rounded_full()
                .bg(theme.muted.alpha(0.65))
                .border_1()
                .border_color(theme.border.alpha(0.6))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.))
                .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                .text_color(theme.foreground)
                .child(initial),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(1.))
                .child(
                    h_flex()
                        .gap(px(6.))
                        .items_center()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(SIDEBAR_ROW_FONT_SIZE))
                                .line_height(px(18.))
                                .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                                .text_color(theme.foreground)
                                .child(props.display_name.to_string()),
                        )
                        .when_some(props.badge, |el, (label, is_paid)| {
                            let (bg, fg) = if is_paid {
                                (theme.foreground.alpha(0.08), theme.foreground)
                            } else {
                                (theme.muted.alpha(0.55), theme.muted_foreground)
                            };
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .h(px(17.))
                                    .px(px(6.))
                                    .rounded(px(5.))
                                    .bg(bg)
                                    .text_size(px(CAPTION_FONT_SIZE))
                                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                                    .line_height(px(17.))
                                    .text_color(fg)
                                    .child(label),
                            )
                        }),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(SMALL_FONT_SIZE))
                        .line_height(px(16.))
                        .text_color(theme.muted_foreground)
                        .child(props.subtitle.to_string()),
                ),
        );

    v_flex()
        .id(SharedString::from(format!("{}-panel", props.id_prefix)))
        .w(px(260.))
        .p(px(6.))
        .rounded(px(12.))
        .bg(popover_bg)
        .border_1()
        .border_color(theme.border.alpha(0.65))
        .shadow(vec![
            box_shadow(
                px(0.),
                px(8.),
                px(24.),
                px(0.),
                gpui::black().alpha(0.14 * sh),
            ),
            box_shadow(
                px(0.),
                px(2.),
                px(6.),
                px(0.),
                gpui::black().alpha(0.06 * sh),
            ),
        ])
        .opacity(op)
        .child(head)
        .child(divider())
        .child(row_item(
            "usage",
            IconName::ChartPie,
            "用量",
            String::new(),
            false,
            props.on_usage,
        ))
        .child(row_item(
            "updates",
            IconName::RefreshCw,
            "版本与更新",
            props.version.to_string(),
            true,
            props.on_updates,
        ))
        .child(row_item(
            "shortcuts",
            IconName::Keyboard,
            "快捷键",
            "⌘/".to_string(),
            false,
            props.on_shortcuts,
        ))
        .child(divider())
        .child(row_item(
            "settings",
            IconName::Settings,
            "设置",
            "⌘,".to_string(),
            false,
            props.on_settings,
        ))
        .into_any_element()
}

/// 第 `index` 行导航的填充几何。
///
/// 侧栏每一行都是满宽，填充层用 `left / right: 0` 撑满，`x / width` 恒为 0；
/// 这里只推导纵向，避免依赖运行期测量。
fn nav_fill_rect(index: usize) -> GlideRect {
    GlideRect::new(
        0.0,
        index as f32 * (NAV_ROW_HEIGHT + ROW_GAP),
        0.0,
        NAV_ROW_HEIGHT,
    )
}

/// 第 `index` 个 Bot 子行的填充几何（纵向布局与导航行同构）。
fn bot_fill_rect(index: usize) -> GlideRect {
    GlideRect::new(
        0.0,
        index as f32 * (BOT_ROW_HEIGHT + ROW_GAP),
        0.0,
        BOT_ROW_HEIGHT,
    )
}

/// 底栏填充几何：单行，只淡入淡出，不滑行。
fn footer_fill_rect() -> GlideRect {
    GlideRect::new(
        0.0,
        (FOOTER_ROW_HEIGHT - FOOTER_FILL_HEIGHT) / 2.0,
        0.0,
        FOOTER_FILL_HEIGHT,
    )
}

/// 滑行填充的一帧采样：几何 + 透明度。
#[derive(Clone, Copy, Debug)]
struct GlideLayer {
    rect: GlideRect,
    opacity: f32,
}

impl GlideLayer {
    /// 铺到父容器里的填充层；完全透明时不渲染节点。
    fn into_element(self, color: Hsla, radius: f32) -> Option<AnyElement> {
        (self.opacity > 0.001).then(|| {
            div()
                .absolute()
                .left(px(self.rect.x))
                .right(px(0.0))
                .top(px(self.rect.y))
                .h(px(self.rect.height))
                .rounded(px(radius))
                .bg(color)
                .opacity(self.opacity)
                .into_any_element()
        })
    }
}

/// A20 定位脉冲：当前导航项换人时播一轮有限脉冲。
///
/// 只记录「激活项 + 起跑时刻」，透明度完全交给 [`pulse_opacity`] 的曲线，
/// 播完自然回到 `0.0`，不残留可见度也不残留调度。
#[derive(Clone, Debug, Default)]
struct RevealPulse {
    active: Option<WorkbenchNav>,
    started_at: Option<Instant>,
}

impl RevealPulse {
    /// 记录激活项；真正换到另一个导航项时才重新起跑一轮。
    ///
    /// 首帧（还没有激活项）只记录不播：启动时不该出现提示动画。
    /// `reduce_motion == true` 时停掉正在播放的脉冲，之后也不再起跑。
    fn set_active(&mut self, active: WorkbenchNav, now: Instant, reduce_motion: bool) {
        if reduce_motion {
            self.started_at = None;
        }
        if self.active == Some(active) {
            return;
        }
        let is_first = self.active.is_none();
        self.active = Some(active);
        self.started_at = (!is_first && !reduce_motion).then_some(now);
    }

    /// 当前脉冲强度（`0.0..=1.0`），播完回到 `0.0`。
    fn strength(&self, now: Instant) -> f32 {
        match self.started_at {
            Some(started_at) => pulse_opacity(
                (now.saturating_duration_since(started_at).as_secs_f32()
                    / DURATION_PULSE_REVEAL.as_secs_f32())
                .clamp(0.0, 1.0),
            ),
            None => 0.0,
        }
    }

    /// 是否仍在播放。
    fn is_running(&self, now: Instant) -> bool {
        self.started_at.is_some_and(|started_at| {
            now.saturating_duration_since(started_at) < DURATION_PULSE_REVEAL
        })
    }
}

/// 一个折叠分组的状态：A26 悬停进度 + A19 高度滑行。
struct FoldState {
    hover: InterruptibleTransition,
    glide: FoldGlide,
}

impl FoldState {
    fn new() -> Self {
        Self {
            hover: InterruptibleTransition::new(0.0, DURATION_XS),
            glide: FoldGlide::new(),
        }
    }
}

/// Bot 分组的展开 / 收起滑行状态（按分组 id 跨帧持有）。
///
/// 分组数量与顺序由配置决定，因此用 `BTreeMap` 按 id 保存；复用与顶层折叠分组
/// 相同的 [`FoldGlide`]（320ms 高度 + 180ms 内容透明度），`reduce_motion` 时瞬切，
/// 播完即停帧。
#[derive(Default)]
struct BotGroupMotionState {
    folds: BTreeMap<String, FoldGlide>,
}

impl BotGroupMotionState {
    fn new() -> Self {
        Self::default()
    }

    /// 丢弃已删除的分组状态，避免旧 id 残留。
    fn retain(&mut self, ids: &[&str]) {
        self.folds.retain(|id, _| ids.contains(&id.as_str()));
    }

    /// 推进某个分组的折叠目标（每帧重复调用安全）。
    fn sync_group(&mut self, id: &str, expanded: bool, now: Instant, reduce_motion: bool) {
        let glide = self
            .folds
            .entry(id.to_string())
            .or_insert_with(FoldGlide::new);
        glide.sync(expanded, now, reduce_motion);
    }

    /// 记录分组内容的自然高度；变化超过半像素返回 `true`。
    fn set_measured(&mut self, id: &str, height: f32) -> bool {
        let Some(glide) = self.folds.get_mut(id) else {
            return false;
        };
        glide.set_measured(height)
    }

    /// 采样某个分组的一帧折叠状态。
    fn frame(&self, id: &str, now: Instant) -> Option<FoldFrame> {
        let glide = self.folds.get(id)?;
        Some(FoldFrame {
            hover: 0.0,
            height: glide.height_at(now),
            content_opacity: glide.content_opacity(now),
            running: glide.is_running(now),
        })
    }

    /// 是否仍有分组在播放折叠动画。
    fn is_running(&self, now: Instant) -> bool {
        self.folds.values().any(|glide| glide.is_running(now))
    }
}

/// 一个折叠分组的一帧采样。
#[derive(Clone, Copy, Debug)]
struct FoldFrame {
    /// A26 悬停进度（0..=1）。
    hover: f32,
    /// A19 折叠高度（px）。
    height: f32,
    /// A19 内容透明度（0..=1）。
    content_opacity: f32,
    /// A19 高度滑行是否仍在播放。
    running: bool,
}

/// 每帧推进状态机所需的视图事实。
#[derive(Clone, Copy)]
struct MotionInput {
    reduce_motion: bool,
    nav_len: usize,
    bots_len: usize,
    active: WorkbenchNav,
    /// 当前激活项在可见导航行中的位置（隐藏或不存在时为 `None`）。
    active_index: Option<usize>,
    /// 各折叠分组是否展开（收起时清掉残留的悬停标记）。
    folds_open: [bool; FOLD_COUNT],
}

/// Kettu 侧栏动效的跨帧状态（每个窗口一份，由 `Window::use_keyed_state` 持有）。
///
/// [`SidebarView`] 是 `RenderOnce`：每帧都会重建，滑行几何、悬停行与每行
/// 120ms 的工具体渐显必须活在元素之外，否则指针一动动画就会从起点重跑。
/// 视图只写入「指针在哪」，所有目标值都在 [`Self::sync`] 里统一推进。
struct SidebarMotionState {
    nav: GlideTransition,
    bots: GlideTransition,
    footer: GlideTransition,
    /// 指针是否在导航容器内（含行间空隙）。
    nav_over: bool,
    /// 指针是否在 Bot 列表容器内。
    bots_over: bool,
    /// 指针是否在底栏上。
    footer_over: bool,
    /// 指针最后停留的导航行（决定填充几何，离开后保留用于淡出）。
    nav_row: Option<usize>,
    /// 指针当前悬停的导航行（A25 工具；滑到行间空隙即清空）。
    nav_hover: Option<usize>,
    /// 指针最后停留的 Bot 子行。
    bots_row: Option<usize>,
    /// 指针当前悬停的 Bot 子行。
    bots_hover: Option<usize>,
    /// 导航填充是否已经就位（Kettu `shown`）：刚出现时瞬移就位，之后换行才滑行。
    nav_shown: bool,
    /// Bot 填充是否已经就位。
    bots_shown: bool,
    /// 每行导航行尾工具（A25）的渐显进度。
    nav_tools: Vec<InterruptibleTransition>,
    /// 每个 Bot 子行移除按钮（A25）的渐显进度。
    bots_tools: Vec<InterruptibleTransition>,
    /// 折叠分组（A26 悬停 + A19 高度滑行）。
    folds: [FoldState; FOLD_COUNT],
    /// 各折叠分组头是否被悬停。
    fold_over: [bool; FOLD_COUNT],
    /// 上一帧各折叠分组的展开态（检测收起，清理悬停残留）。
    folds_open: [bool; FOLD_COUNT],
    pulse: RevealPulse,
}

impl SidebarMotionState {
    fn new() -> Self {
        Self {
            nav: GlideTransition::new(nav_fill_rect(0), DURATION_GLIDE),
            bots: GlideTransition::new(bot_fill_rect(0), DURATION_GLIDE),
            footer: GlideTransition::new(footer_fill_rect(), DURATION_GLIDE),
            nav_over: false,
            bots_over: false,
            footer_over: false,
            nav_row: None,
            nav_hover: None,
            bots_row: None,
            bots_hover: None,
            nav_shown: false,
            bots_shown: false,
            nav_tools: Vec::new(),
            bots_tools: Vec::new(),
            folds: std::array::from_fn(|_| FoldState::new()),
            fold_over: [false; FOLD_COUNT],
            folds_open: [true; FOLD_COUNT],
            pulse: RevealPulse::default(),
        }
    }

    /// 把悬停 / 激活状态写进各个状态机，每帧重复调用安全（目标未变时内部直接返回）。
    ///
    /// 填充的可见性由「指针在容器内 + 至少停留过一行」共同决定：指针从行滑到
    /// 2px 空隙里时几何停在最后一行继续显示，离开容器才淡出（Kettu `fadeOut`）。
    /// 悬停到当前激活行时填充让位（Kettu `ownsFill`）：停在该行、透明度归零，
    /// 之后移开仍从这一行滑出去。
    fn sync(&mut self, now: Instant, input: &MotionInput) {
        let MotionInput {
            reduce_motion,
            nav_len,
            bots_len,
            active,
            active_index,
            folds_open,
        } = *input;
        resize_tools(&mut self.nav_tools, nav_len);
        resize_tools(&mut self.bots_tools, bots_len);

        // 导航项可隐藏 / 重排：行号超出当前行数时同样视作「已离开」，避免
        // 列表再长回来时旧行号「复活」（与 Bot 子行同一处理）。
        self.nav_row = self.nav_row.filter(|index| *index < nav_len);
        self.nav_hover = self.nav_hover.filter(|index| *index < nav_len);

        // Bot 条目会被配置增删：行号超出当前行数时视作「已离开」，并把过滤后的
        // 结果写回，避免列表再长回来时旧行号「复活」。
        self.bots_row = self.bots_row.filter(|index| *index < bots_len);
        self.bots_hover = self.bots_hover.filter(|index| *index < bots_len);

        // 折叠收起时分组头的悬停标记复位，避免收起瞬间残留高亮。
        for index in 0..FOLD_COUNT {
            if self.folds_open[index] && !folds_open[index] {
                self.fold_over[index] = false;
            }
            self.folds_open[index] = folds_open[index];
        }
        // Bot 分组收起期间内容不可交互：悬停标记每帧都清，避免收起途中指针
        // 扫过正在淡出的子行后把状态留到再次展开。
        if !folds_open[0] {
            self.bots_over = false;
            self.bots_hover = None;
            self.bots_row = None;
            self.bots_shown = false;
        }
        let bots_row = self.bots_row;
        let bots_hover = self.bots_hover;

        // A25：工具只在「指针在容器内且正停在这一行」时显形，150ms 淡入
        // （Kettu `--duration-fast`）；离开行的那一帧立刻消失（`transition: none`），
        // 滑到行间空隙或离开容器同样如此。
        for (index, tools) in self.nav_tools.iter_mut().enumerate() {
            let shown = self.nav_over && self.nav_hover == Some(index);
            tools.retarget(hover_target(shown), now, reduce_motion || !shown);
        }
        for (index, tools) in self.bots_tools.iter_mut().enumerate() {
            let shown = self.bots_over && bots_hover == Some(index);
            tools.retarget(hover_target(shown), now, reduce_motion || !shown);
        }

        for index in 0..FOLD_COUNT {
            let fold = &mut self.folds[index];
            fold.hover
                .retarget(hover_target(self.fold_over[index]), now, reduce_motion);
            fold.glide.sync(folds_open[index], now, reduce_motion);
        }

        // A18：填充几何跟着「最后停留行」，可见性还要排除当前激活行（ownsFill）。
        let nav_placed = self.nav_over && self.nav_row.is_some();
        let nav_visible = nav_placed && self.nav_row != active_index;
        let nav_rect = match self.nav_row {
            Some(index) => nav_fill_rect(index),
            None => self.nav.rect_at(now),
        };
        let nav_fresh = nav_placed && !self.nav_shown;
        if nav_fresh && !reduce_motion && self.nav.opacity_at(now) <= 0.001 {
            // 刚出现：先瞬移就位，随后只淡入透明度（Kettu data-glide=false）。
            self.nav.retarget(nav_rect, false, now, true);
        }
        self.nav.retarget(nav_rect, nav_visible, now, reduce_motion);
        self.nav_shown = nav_placed;

        let bots_placed = self.bots_over && bots_row.is_some();
        let bots_rect = match bots_row {
            Some(index) => bot_fill_rect(index),
            None => self.bots.rect_at(now),
        };
        let bots_fresh = bots_placed && !self.bots_shown;
        if bots_fresh && !reduce_motion && self.bots.opacity_at(now) <= 0.001 {
            self.bots.retarget(bots_rect, false, now, true);
        }
        self.bots
            .retarget(bots_rect, bots_placed, now, reduce_motion);
        self.bots_shown = bots_placed;

        self.footer
            .retarget(footer_fill_rect(), self.footer_over, now, reduce_motion);
        self.pulse.set_active(active, now, reduce_motion);
    }

    /// 采样一帧快照，视图层只读。
    fn frame(&self, now: Instant) -> SidebarMotionFrame {
        SidebarMotionFrame {
            nav_fill: GlideLayer {
                rect: self.nav.rect_at(now),
                opacity: self.nav.opacity_at(now),
            },
            bots_fill: GlideLayer {
                rect: self.bots.rect_at(now),
                opacity: self.bots.opacity_at(now),
            },
            footer_fill: GlideLayer {
                rect: self.footer.rect_at(now),
                opacity: self.footer.opacity_at(now),
            },
            nav_tools: self
                .nav_tools
                .iter()
                .map(|tools| tools.value_at(now))
                .collect(),
            bots_tools: self
                .bots_tools
                .iter()
                .map(|tools| tools.value_at(now))
                .collect(),
            folds: std::array::from_fn(|index| {
                let fold = &self.folds[index];
                FoldFrame {
                    hover: fold.hover.value_at(now),
                    height: fold.glide.height_at(now),
                    content_opacity: fold.glide.content_opacity(now),
                    running: fold.glide.is_running(now),
                }
            }),
            pulse: self.pulse.strength(now),
        }
    }

    /// 是否仍需请求下一帧重绘；全部播完即返回 `false`。
    fn is_running(&self, now: Instant) -> bool {
        self.nav.is_running(now)
            || self.bots.is_running(now)
            || self.footer.is_running(now)
            || self.nav_tools.iter().any(|tools| tools.is_running(now))
            || self.bots_tools.iter().any(|tools| tools.is_running(now))
            || self
                .folds
                .iter()
                .any(|fold| fold.hover.is_running(now) || fold.glide.is_running(now))
            || self.pulse.is_running(now)
    }

    /// 指针进入某一行导航：记录当前悬停行（A25 工具）与最后停留行（A18 几何）。
    fn enter_nav_row(&mut self, index: usize) -> bool {
        let hover_changed = self.nav_hover != Some(index);
        let row_changed = self.nav_row != Some(index);
        self.nav_hover = Some(index);
        self.nav_row = Some(index);
        hover_changed || row_changed
    }

    /// 指针离开某一行导航：只清掉当前悬停行，最后停留行留给填充淡出。
    ///
    /// 从 A 行移到 B 行时 leave(A) 可能晚于 enter(B) 到达，因此只清自己。
    fn leave_nav_row(&mut self, index: usize) -> bool {
        if self.nav_hover == Some(index) {
            self.nav_hover = None;
            true
        } else {
            false
        }
    }

    /// 指针进入某个 Bot 子行。
    fn enter_bots_row(&mut self, index: usize) -> bool {
        let hover_changed = self.bots_hover != Some(index);
        let row_changed = self.bots_row != Some(index);
        self.bots_hover = Some(index);
        self.bots_row = Some(index);
        hover_changed || row_changed
    }

    /// 指针离开某个 Bot 子行。
    fn leave_bots_row(&mut self, index: usize) -> bool {
        if self.bots_hover == Some(index) {
            self.bots_hover = None;
            true
        } else {
            false
        }
    }

    /// 记录指针是否在导航容器内；离开容器时清掉当前悬停行与最后停留行。
    ///
    /// 清掉最后停留行后，从行间空隙重新进入容器不会在旧行上重新亮起（Kettu
    /// `pointerleave` 清 `current`，空隙里 `resolveGlideFillFallbackAction(false)`
    /// 走 hide）；淡出几何由 `sync` 回退到 `rect_at(now)` 保留。
    fn set_nav_over(&mut self, over: bool) -> bool {
        let mut changed = std::mem::replace(&mut self.nav_over, over) != over;
        if !over {
            changed |= self.nav_hover.take().is_some();
            changed |= self.nav_row.take().is_some();
        }
        changed
    }

    /// 记录指针是否在 Bot 列表容器内；离开容器时清掉当前悬停行与最后停留行。
    fn set_bots_over(&mut self, over: bool) -> bool {
        let mut changed = std::mem::replace(&mut self.bots_over, over) != over;
        if !over {
            changed |= self.bots_hover.take().is_some();
            changed |= self.bots_row.take().is_some();
        }
        changed
    }

    /// 记录指针是否在底栏上。
    #[cfg(test)]
    fn set_footer_over(&mut self, over: bool) -> bool {
        std::mem::replace(&mut self.footer_over, over) != over
    }

    /// 记录指针是否停在某个折叠分组头上。
    fn set_fold_over(&mut self, fold: usize, over: bool) -> bool {
        match self.fold_over.get_mut(fold) {
            Some(slot) => std::mem::replace(slot, over) != over,
            None => false,
        }
    }

    /// 记录折叠内容的自然高度（来自 `on_children_prepainted`）；变化超过半像素才返回 true。
    fn set_fold_height(&mut self, fold: usize, height: f32) -> bool {
        match self.folds.get_mut(fold) {
            Some(state) => state.glide.set_measured(height),
            None => false,
        }
    }
}

/// 一帧的动效快照：视图层只读，不再触碰状态机。
struct SidebarMotionFrame {
    nav_fill: GlideLayer,
    bots_fill: GlideLayer,
    footer_fill: GlideLayer,
    nav_tools: Vec<f32>,
    bots_tools: Vec<f32>,
    folds: [FoldFrame; FOLD_COUNT],
    pulse: f32,
}

/// 让工具渐显状态机数量与当前行数一致（Bot 条目由配置增删）。
fn resize_tools(tools: &mut Vec<InterruptibleTransition>, len: usize) {
    if tools.len() == len {
        return;
    }
    tools.resize_with(len, || InterruptibleTransition::new(0.0, DURATION_FAST));
}

/// 悬停开关到插值目标的映射：`true → 1.0`（完全显形），`false → 0.0`。
fn hover_target(hovered: bool) -> f32 {
    if hovered {
        1.0
    } else {
        0.0
    }
}

/// 折叠分组头的悬停回调：只把「指针停在第几个分组头」写进状态机。
fn fold_hover_handler(motion: Entity<SidebarMotionState>, fold: usize) -> HoverHandler {
    Rc::new(move |hovered, _window, cx| {
        motion.update(cx, |state, cx| {
            if state.set_fold_over(fold, hovered) {
                cx.notify();
            }
        });
    })
}

/// 一行导航的静态描述；悬停索引就是它在列表中的位置。
struct NavRow {
    nav: WorkbenchNav,
    label: &'static str,
    icon: IconName,
    action: SidebarAction,
    active: bool,
    end: Option<AnyElement>,
    /// 常驻行尾标记（如用量徽标），不随悬停渐显。
    badge: Option<AnyElement>,
}

/// 导航行共用的样式与动效句柄（每帧构造一次，避免逐行重复克隆）。
struct NavRowContext {
    motion: Entity<SidebarMotionState>,
    active_fill: Hsla,
    pulse_fill: Hsla,
    pulse_ring: Hsla,
    radius: f32,
}

/// 侧边栏视图。
#[derive(IntoElement)]
pub struct SidebarView {
    /// 当前模式。
    pub mode: SidebarMode,
    /// 是否折叠（只影响折叠按钮图标）。
    pub collapsed: bool,
    /// 当前设置入口。
    pub active_settings: SettingsEntry,
    /// 已启用插件（设置侧栏的「插件」分组用它）。
    pub plugins: Vec<PluginSummary>,
    /// 设置模式的搜索框（插件模式为 `None`）。
    pub settings_search: Option<Entity<InputState>>,
    /// 插件模式下的侧栏内容（其余模式为 `None`）。
    pub plugin: Option<PluginSidebar>,
    /// 工作台模式下的 Kettu 导航数据（其余模式为 `None`）。
    pub workbench: Option<WorkbenchSidebarData>,
    /// 是否开启微交互动效（`AppearanceSettings::reduce_motion` 取反）。
    pub motion_enabled: bool,
    /// 壳层调色板。
    pub palette: ShellPalette,
    /// 统一的操作回调。
    pub on_action: SidebarActionHandler,
    /// 后退回调；历史栈为空时为 `None`，按钮呈禁用态。
    pub on_back: Option<ClickHandler>,
    /// 前进回调；同上。
    pub on_forward: Option<ClickHandler>,
    /// 跨帧复用的窗口拖动状态（由 `ShellView` 持有）。
    pub drag_state: Rc<Cell<bool>>,
}

impl SidebarView {
    fn dispatch(
        &self,
        action: SidebarAction,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let on_action = self.on_action.clone();
        move |event, window, cx| on_action(action.clone(), event, window, cx)
    }

    /// 需要存入结构体 / 跨调用持有时，把动作升级成共享回调。
    fn handler(&self, action: SidebarAction) -> ClickHandler {
        Rc::new(self.dispatch(action))
    }
}

/// Kettu 设置侧栏悬停滑行填充的跨帧状态（对齐 `useSettingsNavGlide`）。
struct SettingsNavMotionState {
    glide: GlideTransition,
    over: bool,
    row: Option<usize>,
    shown: bool,
    row_ys: Vec<f32>,
}

impl SettingsNavMotionState {
    fn new() -> Self {
        Self {
            glide: GlideTransition::new(
                GlideRect::new(0.0, 0.0, 0.0, NAV_ROW_HEIGHT),
                DURATION_GLIDE,
            ),
            over: false,
            row: None,
            shown: false,
            row_ys: Vec::new(),
        }
    }

    fn enter_row(&mut self, index: usize) -> bool {
        let changed = self.row != Some(index);
        self.row = Some(index);
        changed
    }

    fn set_over(&mut self, over: bool) -> bool {
        let changed = self.over != over;
        self.over = over;
        if !over {
            self.shown = false;
        }
        changed
    }

    fn sync(
        &mut self,
        now: Instant,
        reduce_motion: bool,
        row_ys: Vec<f32>,
        active_index: Option<usize>,
    ) {
        self.row_ys = row_ys;
        let len = self.row_ys.len();
        let active_row = self.row.filter(|&ix| ix < len);
        if active_row.is_none() {
            self.row = None;
        }
        let placed = self.over && self.row.is_some();
        let visible = placed && self.row != active_index;
        let rect = match self.row {
            Some(ix) => GlideRect::new(
                0.0,
                self.row_ys.get(ix).copied().unwrap_or(0.0),
                0.0,
                NAV_ROW_HEIGHT,
            ),
            None => self.glide.rect_at(now),
        };
        let fresh = placed && !self.shown;
        if fresh && !reduce_motion && self.glide.opacity_at(now) <= 0.001 {
            // 刚出现：先瞬移就位，随后只淡入透明度（Kettu data-glide=false）。
            self.glide.retarget(rect, false, now, true);
        }
        self.glide.retarget(rect, visible, now, reduce_motion);
        self.shown = placed;
    }

    fn layer(&self, now: Instant) -> GlideLayer {
        GlideLayer {
            rect: self.glide.rect_at(now),
            opacity: self.glide.opacity_at(now),
        }
    }

    fn is_running(&self, now: Instant) -> bool {
        self.glide.is_running(now)
    }
}

impl RenderOnce for SidebarView {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if self.mode == SidebarMode::Workbench {
            return self.render_workbench(window, cx);
        }
        let palette = self.palette.clone();
        let mut plugin_panel = self.plugin.take();

        let header: AnyElement = match self.mode {
            SidebarMode::Settings => self.render_settings_header(cx),
            SidebarMode::Plugin => match plugin_panel.as_ref() {
                Some(panel) => render_plugin_header(panel),
                None => div().into_any_element(),
            },
            // 工作台模式已在函数开头提前返回。
            SidebarMode::Workbench => div().into_any_element(),
        };

        let body: AnyElement = match self.mode {
            SidebarMode::Plugin => match plugin_panel.take() {
                Some(panel) => div()
                    .id("melody-sidebar-plugin-body")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(panel.content)
                    .into_any_element(),
                None => div().into_any_element(),
            },
            SidebarMode::Settings => {
                let query = self.settings_query(cx);
                let groups = self.filtered_settings(&query);
                if groups.is_empty() {
                    // 空状态用轻量淡入（只动 opacity）：搜索从有结果变无结果时柔和浮现，
                    // 不会让上方搜索框与分组列表发生跳动。id 只带侧栏模式、不带搜索词，
                    // 因此继续输入同类无结果关键词不会反复重播。
                    animated_fade(
                        transition_id("sidebar-empty", self.mode.key(), 0),
                        self.motion_enabled,
                        self.render_settings_empty(&query),
                    )
                } else {
                    self.render_settings_nav_list(&groups, window, cx)
                }
            }
            // 工作台模式已在函数开头提前返回。
            SidebarMode::Workbench => div().into_any_element(),
        };

        v_flex()
            .id("melody-sidebar-column")
            .size_full()
            // 底色统一由根容器 `#melody-shell-root` 提供：侧栏再涂一次同色
            // 底会让 alpha 叠加两次（78% → 95%），与右侧共用单层蒙层的
            // 顶栏 / 卡片留白直接裂开。
            .text_color(palette.text)
            .child(SidebarTitleBar {
                collapsed: self.collapsed,
                text: palette.text,
                on_toggle: Rc::new(self.dispatch(SidebarAction::Toggle)),
                on_back: self.on_back.clone(),
                on_forward: self.on_forward.clone(),
                show_history: true,
                // 设置 / 插件侧栏不承载 Kettu 工具条：图钉 / 搜索 / 新建都不出现。
                pinned: false,
                on_pin: None,
                on_search: None,
                on_new: None,
                drag_state: self.drag_state.clone(),
            })
            .child(header)
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }
}

/// 插件侧栏顶栏：插件名 + 重载 / 打开插件设置。
fn render_plugin_header(panel: &PluginSidebar) -> AnyElement {
    let on_reload = panel.on_reload.clone();
    let mut actions = h_flex().gap(px(2.)).child(
        Button::new("plugin-sidebar-reload")
            .ghost()
            .small()
            .icon(Icon::new(IconName::RefreshCw).size_4())
            .tooltip("重新加载插件")
            .on_click(move |event, window, cx| on_reload(event, window, cx)),
    );
    if let Some(on_settings) = panel.on_settings.clone() {
        actions = actions.child(
            Button::new("plugin-sidebar-settings")
                .ghost()
                .small()
                .icon(Icon::new(IconName::Settings).size_4())
                .tooltip("打开插件设置")
                .on_click(move |event, window, cx| on_settings(event, window, cx)),
        );
    }

    h_flex()
        .w_full()
        .flex_shrink_0()
        .items_center()
        .justify_between()
        .px(px(14.))
        .pt(px(2.))
        .pb(px(8.))
        .child(
            div()
                .min_w_0()
                .text_size(px(HEADING_FONT_SIZE))
                .line_height(px(HEADING_FONT_SIZE * UI_LINE_HEIGHT))
                .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                .child(panel.name.clone()),
        )
        .child(actions)
        .into_any_element()
}

impl SidebarView {
    /// 设置顶栏：Kettu 风格标题 + 圆角搜索框（`Esc` 清空）。
    fn render_settings_header(&self, cx: &App) -> AnyElement {
        let is_dark = cx.theme().mode.is_dark();
        let search_bg = if is_dark {
            gpui::rgb(0x1c1c1f).into()
        } else {
            cx.theme().background
        };
        let search_border = cx.theme().border.alpha(if is_dark { 0.55 } else { 0.62 });
        let search_shadow = if is_dark {
            vec![
                box_shadow(0., 2., 6., 0., black().opacity(0.24)),
                box_shadow(0., 1., 2., 0., black().opacity(0.18)),
            ]
        } else {
            vec![
                box_shadow(0., 1., 3., 0., black().opacity(0.05)),
                box_shadow(0., 1., 1., 0., black().opacity(0.03)),
            ]
        };

        let mut header = v_flex()
            .w_full()
            .flex_shrink_0()
            .gap(px(10.))
            .px(px(12.))
            .pt(px(2.))
            .pb(px(10.))
            .child(
                div()
                    .px(px(6.))
                    .text_size(px(SETTINGS_NAV_TITLE_FONT_SIZE))
                    .line_height(px(SETTINGS_NAV_TITLE_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                    .child("设置"),
            );

        if let Some(search) = self.settings_search.clone() {
            let has_query = !search.read(cx).value().trim().is_empty();
            let escape_search = search.clone();
            let clear_search = search.clone();
            let chip_bg = self
                .palette
                .muted_text
                .alpha(if is_dark { 0.22 } else { 0.14 });
            header = header.child(
                h_flex()
                    .id("settings-nav-search")
                    .w_full()
                    .h(px(32.))
                    .items_center()
                    .gap(px(6.))
                    .pl(px(10.))
                    .pr(px(8.))
                    .rounded(px(9.))
                    .bg(search_bg)
                    .border_1()
                    .border_color(search_border)
                    .shadow(search_shadow)
                    // 输入框会把用不到的 `Esc` 冒泡上来：清空搜索串，恢复完整列表。
                    .on_action(move |_: &Escape, window, cx| {
                        escape_search.update(cx, |input, cx| input.clean(window, cx));
                    })
                    .child(
                        Icon::new(IconName::Search)
                            .with_size(px(14.))
                            .text_color(self.palette.muted_text),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&search)
                                .appearance(false)
                                .small()
                                .px_0()
                                .text_size(px(SIDEBAR_ROW_FONT_SIZE)),
                        ),
                    )
                    .when(has_query, |this| {
                        this.child(
                            div()
                                .id("settings-nav-search-clear")
                                .flex_shrink_0()
                                .size(px(18.))
                                .rounded_full()
                                .bg(chip_bg)
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_color(self.palette.muted_text)
                                .hover(|this| this.text_color(self.palette.text))
                                .on_click(move |_, window, cx| {
                                    clear_search.update(cx, |input, cx| input.clean(window, cx));
                                })
                                .child(Icon::new(IconName::X).with_size(px(10.))),
                        )
                    }),
            );
        } else {
            header = header.child(
                div()
                    .px(px(6.))
                    .text_size(px(SMALL_FONT_SIZE))
                    .line_height(px(18.))
                    .text_color(self.palette.muted_text)
                    .child("管理外观、布局与数据"),
            );
        }

        header.into_any_element()
    }

    /// 当前搜索串（去除首尾空白）。
    fn settings_query(&self, cx: &App) -> String {
        match self.settings_search.as_ref() {
            Some(search) => search.read(cx).value().trim().to_string(),
            None => String::new(),
        }
    }

    /// 按搜索串过滤后的分组（空分组直接丢弃）。
    ///
    /// 分组内容与顺序唯一来源是 [`SettingsSection::entries`]：静态页与插件
    /// 动态子页都由它产出，视图层不再维护副本。
    fn filtered_settings(&self, query: &str) -> Vec<(SettingsSection, Vec<SettingsEntry>)> {
        SettingsSection::ALL
            .into_iter()
            .map(|section| {
                let entries = section
                    .entries(&self.plugins)
                    .into_iter()
                    .filter(|entry| entry.matches_query(query))
                    .collect::<Vec<_>>();
                (section, entries)
            })
            .filter(|(_, entries)| !entries.is_empty())
            .collect()
    }

    /// Kettu 风格设置导航列表：15px 图标 + 单条滑行悬停填充 + 分组细线。
    fn render_settings_nav_list(
        &self,
        groups: &[(SettingsSection, Vec<SettingsEntry>)],
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let palette = self.palette.clone();
        let selection = cx.theme().sidebar_accent;
        let hover_fill = selection.alpha(0.55);
        let active_fill = selection.alpha(0.95);
        let hairline = palette.muted_text.alpha(0.14);
        let reduce_motion = !self.motion_enabled;
        let now = Instant::now();

        let motion = window.use_keyed_state(
            ElementId::Name(SharedString::from("kettu-settings-nav-motion")),
            cx,
            |_, _| SettingsNavMotionState::new(),
        );

        let mut row_ys = Vec::new();
        let mut active_index = None;
        let mut y = 0.0_f32;
        for (group_index, (_, entries)) in groups.iter().enumerate() {
            if group_index > 0 {
                y += SETTINGS_NAV_DIVIDER_HEIGHT;
            }
            for (item_index, entry) in entries.iter().enumerate() {
                if item_index > 0 {
                    y += SETTINGS_NAV_ROW_GAP;
                }
                if &self.active_settings == entry {
                    active_index = Some(row_ys.len());
                }
                row_ys.push(y);
                y += NAV_ROW_HEIGHT;
            }
        }

        motion.update(cx, |state, _| {
            state.sync(now, reduce_motion, row_ys, active_index);
        });
        let running = motion.read(cx).is_running(now);
        let layer = motion.read(cx).layer(now);
        if running {
            window.request_animation_frame();
        }

        let host_motion = motion.clone();
        let mut list = v_flex()
            .id("settings-nav-groups")
            .relative()
            .w_full()
            .on_hover(move |hovered, _window, cx| {
                host_motion.update(cx, |state, cx| {
                    if state.set_over(*hovered) {
                        cx.notify();
                    }
                });
            });

        if let Some(fill) = layer.into_element(hover_fill, SETTINGS_NAV_ROW_RADIUS) {
            list = list.child(fill);
        }

        let mut flat_index = 0usize;
        for (group_index, (section, entries)) in groups.iter().enumerate() {
            if group_index > 0 {
                list = list.child(
                    div()
                        .w_full()
                        .h(px(SETTINGS_NAV_DIVIDER_HEIGHT))
                        .flex()
                        .items_center()
                        .child(div().w_full().h(px(1.)).bg(hairline)),
                );
            }
            let mut group_el = v_flex()
                .id(ElementId::Name(SharedString::from(format!(
                    "settings-nav-group-{group_index}"
                ))))
                .w_full()
                .gap(px(SETTINGS_NAV_ROW_GAP))
                .aria_label(section.title());
            for entry in entries {
                let row_index = flat_index;
                flat_index += 1;
                let active = &self.active_settings == entry;
                let row_motion = motion.clone();
                let fg = if active {
                    palette.text
                } else {
                    palette.text.alpha(0.78)
                };
                let icon_fg = if active {
                    palette.text
                } else {
                    palette.text.alpha(0.74)
                };
                let row_id = format!("settings-nav-{}", entry.key());
                let row = h_flex()
                    .id(ElementId::Name(SharedString::from(row_id.clone())))
                    .relative()
                    .h(px(NAV_ROW_HEIGHT))
                    .w_full()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(9.))
                    .px(px(8.))
                    .rounded(px(SETTINGS_NAV_ROW_RADIUS))
                    .cursor_pointer()
                    .text_color(fg)
                    .when(active, |this| this.bg(active_fill))
                    .on_hover(move |hovered, _window, cx| {
                        if *hovered {
                            row_motion.update(cx, |state, cx| {
                                if state.enter_row(row_index) {
                                    cx.notify();
                                }
                            });
                        }
                    })
                    .on_click(self.dispatch(SidebarAction::SelectSettings(entry.clone())))
                    .child(
                        Icon::new(entry.icon())
                            .with_size(px(15.))
                            .text_color(icon_fg),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(SIDEBAR_ROW_FONT_SIZE))
                            .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
                            .font_weight(FontWeight(if active {
                                WEIGHT_MEDIUM
                            } else {
                                WEIGHT_NORMAL
                            }))
                            .child(entry.title()),
                    );
                group_el = group_el.child(row);
            }
            list = list.child(group_el);
        }

        div()
            .id("settings-nav-list")
            .size_full()
            .overflow_y_scroll()
            .px(px(12.))
            .pb(px(12.))
            .child(list)
            .into_any_element()
    }

    /// 搜索无匹配时的中文空状态。
    fn render_settings_empty(&self, query: &str) -> AnyElement {
        v_flex()
            .id("settings-search-empty")
            .w_full()
            .items_center()
            .gap(px(6.))
            .px(px(16.))
            .pt(px(24.))
            .child(
                Icon::new(IconName::Search)
                    .size_6()
                    .text_color(self.palette.muted_text),
            )
            .child(
                div()
                    .text_size(px(SIDEBAR_ROW_FONT_SIZE))
                    .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                    .text_color(self.palette.text)
                    .child("没有匹配的设置项"),
            )
            .child(
                div()
                    .text_size(px(SMALL_FONT_SIZE))
                    .line_height(px(18.))
                    .text_color(self.palette.muted_text)
                    .child(format!("没有找到「{query}」，试试搜索「外观」「字体」")),
            )
            .child(
                div()
                    .text_size(px(SMALL_FONT_SIZE))
                    .line_height(px(18.))
                    .text_color(self.palette.muted_text)
                    .child("按 Esc 清空搜索"),
            )
            .into_any_element()
    }

    /// Kettu 风格工作台侧栏：顶栏工具条 + 导航菜单 + Bot / 项目折叠列表 + 更新卡 + 用户底栏。
    fn render_workbench(mut self, window: &mut Window, cx: &mut App) -> AnyElement {
        let Some(wb) = self.workbench.take() else {
            return div().into_any_element();
        };
        let palette = self.palette.clone();
        // 悬停 / 选中填充统一取组件主题的中性侧栏高亮色，和设置侧栏同源。
        let selection = cx.theme().sidebar_accent;
        let hover_fill = selection.alpha(0.55);
        let active_fill = selection.alpha(0.95);
        let hairline = palette.muted_text.alpha(0.14);
        let reduce_motion = !self.motion_enabled;

        let on_pin = wb
            .toolbar_show_pin
            .then(|| self.handler(SidebarAction::TogglePin));
        let on_search = wb
            .toolbar_show_search
            .then(|| self.handler(SidebarAction::OpenSearch));
        let on_new = wb
            .toolbar_show_new_session
            .then(|| self.handler(SidebarAction::NewSession));

        // 跨帧动效状态每个窗口一份：`SidebarView` 是 `RenderOnce`，滑行几何与
        // 悬停行必须活在元素之外，否则每次重绘都会从起点重新起跑。
        let motion = window.use_keyed_state(
            ElementId::Name(SharedString::from("kettu-sidebar-motion")),
            cx,
            |_, _| SidebarMotionState::new(),
        );

        let new_shortcut = crate::shortcuts::SHORTCUT_SPECS
            .iter()
            .find(|spec| spec.action == crate::shortcuts::ShortcutAction::NewWorkbenchSession)
            .map(|spec| crate::shortcuts::keycaps_text(&spec.keycaps(), spec.uses_mac_symbols()))
            .unwrap_or_default();

        // 导航行：新建会话固定第一，其后按配置的可见顺序渲染内置导航项；
        // 行序就是滑行填充的悬停索引，激活行号按当前可见行实时解析。
        let visible_entries = visible_nav_entries(&wb.nav_order, &wb.nav_hidden);
        let mut rows: Vec<NavRow> = Vec::with_capacity(visible_entries.len() + 1);
        rows.push(NavRow {
            nav: WorkbenchNav::NewSession,
            label: "新建会话",
            icon: IconName::SquarePen,
            action: SidebarAction::NewSession,
            active: wb.active == WorkbenchNav::NewSession,
            end: Some(
                div()
                    .text_size(px(SIDEBAR_HINT_FONT_SIZE))
                    .line_height(px(SIDEBAR_HINT_LINE_HEIGHT))
                    .text_color(palette.muted_text)
                    .child(new_shortcut)
                    .into_any_element(),
            ),
            badge: None,
        });
        rows.extend(visible_entries.into_iter().map(|entry| {
            let nav = entry.nav;
            NavRow {
                nav,
                label: entry.label,
                icon: entry.icon,
                action: workbench_nav_action(nav),
                active: wb.active == nav,
                end: None,
                badge: (nav == WorkbenchNav::Usage)
                    .then(|| {
                        wb.usage_badge.as_ref().map(|badge| {
                            div()
                                .text_size(px(SIDEBAR_HINT_FONT_SIZE))
                                .line_height(px(SIDEBAR_HINT_LINE_HEIGHT))
                                .text_color(palette.muted_text)
                                .child(badge.clone())
                                .into_any_element()
                        })
                    })
                    .flatten(),
            }
        }));
        let nav_len = rows.len();
        let active_index = rows.iter().position(|row| row.active);

        // Bot 分组折叠状态与主侧栏动效共用同一时间基准；分组数量随配置变化，
        // 按 id 存在独立状态里，播完即停帧，reduce_motion 时瞬切。
        let group_motion = window.use_keyed_state(
            ElementId::Name(SharedString::from("kettu-bot-group-motion")),
            cx,
            |_, _| BotGroupMotionState::new(),
        );
        let now = Instant::now();
        group_motion.update(cx, |state, _| {
            let ids: Vec<&str> = wb
                .bot_sections
                .iter()
                .filter_map(|section| section.id.as_deref())
                .collect();
            state.retain(&ids);
            for section in &wb.bot_sections {
                if let Some(id) = section.id.as_deref() {
                    state.sync_group(id, !section.collapsed, now, reduce_motion);
                }
            }
        });
        let group_frames: Vec<Option<FoldFrame>> = wb
            .bot_sections
            .iter()
            .map(|section| {
                section
                    .id
                    .as_deref()
                    .and_then(|id| group_motion.read(cx).frame(id, now))
            })
            .collect();
        let group_running = group_motion.read(cx).is_running(now);
        let has_bot_groups = wb.bot_sections.iter().any(|section| section.id.is_some());
        // 扁平行数必须与渲染时完全一致：分组标题、展开的 Bot 行、空分组占位行
        // 与（有分组时的）未分组标题都占用一行，滑行填充按同一网格定位。
        let mut bots_len = 0usize;
        for (index, section) in wb.bot_sections.iter().enumerate() {
            let fold = group_frames.get(index).copied().flatten();
            let mounted = !section.collapsed || fold.is_some_and(|frame| frame.running);
            if section.id.is_some() || has_bot_groups {
                bots_len += 1;
            }
            if !mounted {
                continue;
            }
            bots_len += if section.bots.is_empty() && section.id.is_some() {
                1
            } else {
                section.bots.len()
            };
        }

        // 每帧只推进一次状态机：目标没变时所有 `retarget` 都是空操作，
        // 全部播完后 `is_running` 返回 false，空闲时不再申请下一帧。
        let input = MotionInput {
            reduce_motion,
            nav_len,
            bots_len,
            active: wb.active,
            active_index,
            folds_open: [wb.bots_expanded, wb.projects_expanded],
        };
        motion.update(cx, |state, _| state.sync(now, &input));
        let running = motion.read(cx).is_running(now) || group_running;
        let frame = motion.read(cx).frame(now);
        if running {
            window.request_animation_frame();
        }

        let nav_ctx = NavRowContext {
            motion: motion.clone(),
            active_fill,
            pulse_fill: selection.alpha(0.30),
            pulse_ring: selection.alpha(0.65),
            radius: ROW_RADIUS,
        };

        // A18：一条填充铺在所有行下面，指针移到哪一行就滑到哪；容器自己接管
        // 悬停进出，指针落在 2px 行间空隙时几何停在原处，离开容器才淡出。
        let nav_motion = motion.clone();
        let mut nav_host = v_flex()
            .id("kettu-nav-fill-host")
            .relative()
            .w_full()
            .gap(px(ROW_GAP))
            .on_hover(move |hovered, _window, cx| {
                nav_motion.update(cx, |state, cx| {
                    if state.set_nav_over(*hovered) {
                        cx.notify();
                    }
                });
            });
        if let Some(fill) = frame.nav_fill.into_element(hover_fill, ROW_RADIUS) {
            nav_host = nav_host.child(fill);
        }
        for (index, row) in rows.into_iter().enumerate() {
            nav_host = nav_host.child(self.workbench_nav_row(
                index,
                row,
                &nav_ctx,
                frame.nav_tools.get(index).copied().unwrap_or(0.0),
                frame.pulse,
            ));
        }
        let nav = v_flex()
            .w_full()
            .flex_shrink_0()
            .px(px(10.))
            .pt(px(4.))
            .pb(px(4.))
            .child(nav_host)
            .child(
                h_flex()
                    .w_full()
                    .mt(px(4.))
                    .h(px(18.))
                    .items_center()
                    .gap(px(6.))
                    .child(div().flex_1().h(px(1.)).bg(hairline))
                    .child(
                        Button::new("kettu-nav-customize")
                            .ghost()
                            .xsmall()
                            .size(px(24.))
                            .selected(wb.nav_customize_open)
                            .icon(Icon::new(IconName::SlidersHorizontal).with_size(px(14.)))
                            .tooltip("自定义导航")
                            .on_click(self.dispatch(SidebarAction::ToggleNavCustomize)),
                    ),
            );

        // Bot 行：命名分组按配置顺序排列，组头显示真实 Bot 数与折叠状态；未分组
        // Bot 保持可见。组内子行与分组头共用同一条滑行填充（行高统一为
        // BOT_ROW_HEIGHT，扁平索引与 `bot_fill_rect` 网格一致）。
        // 收起期间内容仍在淡出，但悬停与点击都要停用（Kettu `inert={!open}`）。
        let bots_expanded = wb.bots_expanded;
        let bots_motion = motion.clone();
        let mut bots_host = v_flex()
            .id("kettu-bot-fill-host")
            .relative()
            .w_full()
            .gap(px(ROW_GAP))
            .on_hover(move |hovered, _window, cx| {
                if !bots_expanded {
                    return;
                }
                bots_motion.update(cx, |state, cx| {
                    if state.set_bots_over(*hovered) {
                        cx.notify();
                    }
                });
            });
        if let Some(fill) = frame.bots_fill.into_element(hover_fill, ROW_RADIUS) {
            bots_host = bots_host.child(fill);
        }
        let bots_empty = wb.bot_sections.is_empty();
        if bots_empty {
            bots_host =
                bots_host.child(probe(
                    h_flex()
                        .id("kettu-bot-empty")
                        .h(px(BOT_ROW_HEIGHT))
                        .w_full()
                        .items_center()
                        .gap(px(4.))
                        .px(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(SMALL_FONT_SIZE))
                                .line_height(px(18.))
                                .text_color(palette.muted_text)
                                .child("还没有 Bot"),
                        )
                        .child(
                            Button::new("kettu-bot-add")
                                .ghost()
                                .xsmall()
                                .disabled(!bots_expanded)
                                .label("新增 Bot")
                                .on_click(self.dispatch(SidebarAction::AddBot)),
                        )
                        .child(
                            Button::new("kettu-bot-group-add")
                                .ghost()
                                .xsmall()
                                .disabled(!bots_expanded)
                                .icon(Icon::new(IconName::FolderPlus).size_3())
                                .tooltip("新建分组")
                                .on_click(self.dispatch(SidebarAction::OpenCreateBotGroup {
                                    assign_bot: None,
                                })),
                        ),
                    "kettu-bot-empty",
                ));
        } else {
            let mut flat_row = 0usize;
            for (section_index, section) in wb.bot_sections.iter().enumerate() {
                let fold = group_frames
                    .get(section_index)
                    .copied()
                    .flatten()
                    .unwrap_or(FoldFrame {
                        hover: 0.0,
                        height: 0.0,
                        content_opacity: 1.0,
                        running: false,
                    });
                if let Some(group_id) = section.id.clone() {
                    let expanded = !section.collapsed;
                    let header_index = flat_row;
                    flat_row += 1;
                    let chevron = if expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    };
                    let row_motion = motion.clone();
                    let on_toggle = self.dispatch(SidebarAction::ToggleBotGroup(group_id.clone()));
                    let on_menu = self.dispatch(SidebarAction::OpenBotGroupMenu(group_id.clone()));
                    let menu_id = ElementId::Name(SharedString::from(format!(
                        "kettu-bot-group-menu-{group_id}"
                    )));
                    let group_row_id = format!("kettu-bot-group-row-{group_id}");
                    let group_row_selector = group_row_id.clone();
                    let head_id = ElementId::Name(SharedString::from(format!(
                        "kettu-bot-group-head-{group_id}"
                    )));
                    bots_host = bots_host.child(probe_dynamic(
                        h_flex()
                            .id(ElementId::Name(SharedString::from(group_row_id)))
                            .h(px(BOT_ROW_HEIGHT))
                            .w_full()
                            .items_center()
                            .gap(px(4.))
                            .px(px(6.))
                            .rounded(px(ROW_RADIUS))
                            .on_hover(move |hovered, _window, cx| {
                                if !bots_expanded {
                                    return;
                                }
                                row_motion.update(cx, |state, cx| {
                                    let changed = if *hovered {
                                        state.enter_bots_row(header_index)
                                    } else {
                                        state.leave_bots_row(header_index)
                                    };
                                    if changed {
                                        cx.notify();
                                    }
                                });
                            })
                            .child(
                                h_flex()
                                    .id(head_id)
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .items_center()
                                    .gap(px(4.))
                                    .cursor_pointer()
                                    .on_click(move |event, window, cx| on_toggle(event, window, cx))
                                    .child(animated_chevron(
                                        transition_id(
                                            "kettu-bot-group-chevron",
                                            &group_id,
                                            u64::from(expanded),
                                        ),
                                        self.motion_enabled,
                                        chevron,
                                    ))
                                    .child(
                                        Icon::new(if expanded {
                                            IconName::FolderOpen
                                        } else {
                                            IconName::Folder
                                        })
                                        .size_3p5()
                                        .text_color(palette.muted_text),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(SIDEBAR_GROUP_FONT_SIZE))
                                            .line_height(px(SIDEBAR_GROUP_LINE_HEIGHT))
                                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                                            .text_color(palette.muted_text)
                                            .child(section.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(SIDEBAR_HINT_FONT_SIZE))
                                            .line_height(px(SIDEBAR_HINT_LINE_HEIGHT))
                                            .text_color(palette.muted_text)
                                            .child(format!("{}", section.bots.len())),
                                    ),
                            )
                            .child(
                                Button::new(menu_id)
                                    .ghost()
                                    .xsmall()
                                    .disabled(!bots_expanded)
                                    .icon(Icon::new(IconName::Ellipsis).size_3())
                                    .tooltip("分组操作")
                                    .on_click(move |event, window, cx| on_menu(event, window, cx)),
                            ),
                        move || group_row_selector.clone(),
                    ));
                    let mounted = expanded || fold.running;
                    if mounted {
                        let measure = group_motion.clone();
                        let measure_id = group_id.clone();
                        let mut body = v_flex()
                            .w_full()
                            .gap(px(ROW_GAP))
                            .on_children_prepainted(move |bounds, _window, cx| {
                                let Some(child) = bounds.first() else {
                                    return;
                                };
                                let height = child.size.height.as_f32();
                                measure.update(cx, |state, cx| {
                                    if state.set_measured(&measure_id, height) {
                                        cx.notify();
                                    }
                                });
                            })
                            .overflow_hidden()
                            .opacity(fold.content_opacity);
                        // 完全展开且静止时交还自然高度，内容增删不被裁切。
                        if !(expanded && !fold.running) {
                            body = body.h(px(fold.height));
                        }
                        if !expanded {
                            body = body
                                .occlude()
                                .capture_any_mouse_down(|_, _, cx| cx.stop_propagation());
                        }
                        if section.bots.is_empty() {
                            flat_row += 1;
                            let empty_selector = format!("kettu-bot-group-empty-{group_id}");
                            body = body.child(probe_dynamic(
                                h_flex()
                                    .id(ElementId::Name(SharedString::from(empty_selector.clone())))
                                    .h(px(BOT_ROW_HEIGHT))
                                    .w_full()
                                    .items_center()
                                    .px(px(8.))
                                    .child(
                                        div()
                                            .text_size(px(SMALL_FONT_SIZE))
                                            .line_height(px(18.))
                                            .text_color(palette.muted_text)
                                            .child("这个分组还没有 Bot。"),
                                    ),
                                move || empty_selector.clone(),
                            ));
                        } else {
                            let mut rows = v_flex().w_full().gap(px(ROW_GAP));
                            for name in &section.bots {
                                let tools_opacity =
                                    frame.bots_tools.get(flat_row).copied().unwrap_or(0.0);
                                rows = rows.child(self.workbench_bot_row(
                                    flat_row,
                                    name,
                                    bots_expanded && expanded,
                                    &palette,
                                    &motion,
                                    tools_opacity,
                                ));
                                flat_row += 1;
                            }
                            body = body.child(rows);
                        }
                        bots_host = bots_host.child(body);
                    }
                } else {
                    if has_bot_groups {
                        flat_row += 1;
                        bots_host = bots_host.child(probe(
                            h_flex()
                                .id("kettu-bot-ungrouped-head")
                                .h(px(BOT_ROW_HEIGHT))
                                .w_full()
                                .items_center()
                                .gap(px(4.))
                                .px(px(6.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(SIDEBAR_GROUP_FONT_SIZE))
                                        .line_height(px(SIDEBAR_GROUP_LINE_HEIGHT))
                                        .font_weight(FontWeight(WEIGHT_MEDIUM))
                                        .text_color(palette.muted_text)
                                        .child(section.name.clone()),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(SIDEBAR_HINT_FONT_SIZE))
                                        .line_height(px(SIDEBAR_HINT_LINE_HEIGHT))
                                        .text_color(palette.muted_text)
                                        .child(format!("{}", section.bots.len())),
                                ),
                            "kettu-bot-ungrouped-head",
                        ));
                    }
                    for name in &section.bots {
                        let tools_opacity = frame.bots_tools.get(flat_row).copied().unwrap_or(0.0);
                        bots_host = bots_host.child(self.workbench_bot_row(
                            flat_row,
                            name,
                            bots_expanded,
                            &palette,
                            &motion,
                            tools_opacity,
                        ));
                        flat_row += 1;
                    }
                }
            }
            debug_assert_eq!(flat_row, bots_len);
        }
        let mut bots_body = v_flex().w_full().gap(px(ROW_GAP)).child(bots_host);
        if !bots_empty {
            bots_body =
                bots_body.child(probe(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(4.))
                        .child(
                            Button::new("kettu-bot-add")
                                .ghost()
                                .xsmall()
                                .disabled(!bots_expanded)
                                .label("新增 Bot")
                                .icon(Icon::new(IconName::Plus).size_3())
                                .on_click(self.dispatch(SidebarAction::AddBot)),
                        )
                        .child(
                            Button::new("kettu-bot-group-add")
                                .ghost()
                                .xsmall()
                                .disabled(!bots_expanded)
                                .label("新建分组")
                                .icon(Icon::new(IconName::FolderPlus).size_3())
                                .on_click(self.dispatch(SidebarAction::OpenCreateBotGroup {
                                    assign_bot: None,
                                })),
                        ),
                    "kettu-bot-actions",
                ));
        }
        let bots_body = bots_body.into_any_element();

        // 项目 / 会话列表直接复用工作台原生树：它自带「还没有工作区」的真实
        // 空状态，这里不再叠加第二层提示。
        let projects_body = v_flex().w_full().gap(px(2.)).child(wb.workbench_tree);

        let list = v_flex()
            .id("kettu-sidebar-list")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .px(px(10.))
            .gap(px(8.))
            .child(self.workbench_fold_section(FoldSection {
                id: "kettu-bots-fold",
                title: "Bot",
                fold: 0,
                mounted: wb.bots_mounted,
                expanded: wb.bots_expanded,
                height: frame.folds[0].height,
                content_opacity: frame.folds[0].content_opacity,
                running: frame.folds[0].running,
                hover: frame.folds[0].hover,
                on_hover: Some(fold_hover_handler(motion.clone(), 0)),
                on_toggle: Some(self.handler(SidebarAction::ToggleBots)),
                motion: motion.clone(),
                content: bots_body,
            }))
            .child(self.workbench_fold_section(FoldSection {
                id: "kettu-projects-fold",
                title: "项目",
                fold: 1,
                mounted: wb.projects_mounted,
                expanded: wb.projects_expanded,
                height: frame.folds[1].height,
                content_opacity: frame.folds[1].content_opacity,
                running: frame.folds[1].running,
                hover: frame.folds[1].hover,
                on_hover: Some(fold_hover_handler(motion.clone(), 1)),
                on_toggle: Some(self.handler(SidebarAction::ToggleProjects)),
                motion: motion.clone(),
                content: projects_body.into_any_element(),
            }));

        let mut column = v_flex()
            .id("melody-kettu-sidebar")
            .size_full()
            .text_color(palette.text)
            .child(SidebarTitleBar {
                collapsed: self.collapsed,
                text: palette.text,
                on_toggle: Rc::new(self.dispatch(SidebarAction::Toggle)),
                on_back: self.on_back.clone(),
                on_forward: self.on_forward.clone(),
                show_history: wb.toolbar_show_history,
                pinned: wb.pinned,
                on_pin,
                on_search,
                on_new,
                drag_state: self.drag_state.clone(),
            })
            .child(nav)
            .child(list);

        // 底部更新卡：真实可用更新数驱动，关闭时走 PresenceTransition 平滑淡出卸载。
        struct UpdateCardState {
            presence: PresenceTransition,
            last_count: usize,
            last_detail: SharedString,
        }
        let update_state = window.use_keyed_state(
            ElementId::Name(SharedString::from("kettu-update-card-presence")),
            cx,
            |_, _| UpdateCardState {
                presence: PresenceTransition::new(false, DURATION_FAST),
                last_count: 0,
                last_detail: SharedString::default(),
            },
        );
        let show_update = !wb.update_card_dismissed && wb.update_count > 0;
        let reduce_update_motion = !crate::motion::motion_enabled(cx);
        let (update_mounted, update_progress, update_running, update_count, update_detail) =
            update_state.update(cx, |state, _| {
                if show_update {
                    state.last_count = wb.update_count;
                    state.last_detail = wb.update_detail.clone().into();
                }
                state
                    .presence
                    .set_open(show_update, now, reduce_update_motion);
                (
                    state.presence.is_mounted(now),
                    state.presence.progress(now),
                    state.presence.is_running(now),
                    state.last_count,
                    state.last_detail.clone(),
                )
            });
        if update_running {
            window.request_animation_frame();
        }
        if update_mounted && update_count > 0 {
            let dismiss = self.dispatch(SidebarAction::DismissUpdates);
            let open_updates = self.dispatch(SidebarAction::OpenUpdates);
            let card = probe(
                v_flex()
                    .id("kettu-update-card")
                    .relative()
                    .top(presence_offset(update_progress))
                    .opacity(presence_opacity(update_progress))
                    .w_full()
                    .flex_shrink_0()
                    .p(px(10.))
                    .gap(px(8.))
                    .rounded(px(12.))
                    .bg(cx.theme().background)
                    .border_1()
                    .border_color(hairline)
                    .shadow(vec![gpui_kit::component::box_shadow(
                        px(0.),
                        px(1.),
                        px(3.),
                        px(0.),
                        black().alpha(0.05),
                    )])
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                Icon::new(IconName::Sparkles)
                                    .size_4()
                                    .text_color(palette.muted_text),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(SIDEBAR_ROW_FONT_SIZE))
                                    .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
                                    .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                                    .child(format!("{update_count} 个更新")),
                            )
                            .child(
                                Button::new("kettu-update-dismiss")
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::new(IconName::X).size_3())
                                    .tooltip("关闭更新提示")
                                    .on_click(move |event, window, cx| dismiss(event, window, cx)),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_size(px(SMALL_FONT_SIZE))
                            .line_height(px(18.))
                            .text_color(palette.muted_text)
                            .child(update_detail),
                    )
                    .child(probe(
                        Button::new("kettu-update-all")
                            .w_full()
                            .small()
                            .label("全部更新")
                            .on_click(move |event, window, cx| open_updates(event, window, cx)),
                        "kettu-update-all",
                    )),
                "kettu-update-card",
            );
            column = column.child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .px(px(8.))
                    .pb(px(10.))
                    .child(card),
            );
        }

        // 账户头像与设置入口已统一收拢到最左侧 Icon Rail 底部，
        // 弹出卡片自 Rail 向右侧展开（不再在中间侧栏底部重复渲染）。
        let _ = &frame.footer_fill;
        let _ = &wb.display_name;

        probe(column, "melody-kettu-sidebar").into_any_element()
    }

    /// 侧栏里的一个 Bot 子行：图标 + 名称 + 悬停渐显的「移入分组」与移除按钮。
    ///
    /// `row_index` 是整棵 Bot 列表（含分组标题与空态占位行）里的扁平行号，
    /// 与 `bot_fill_rect` 的滑行网格同源。
    fn workbench_bot_row(
        &self,
        row_index: usize,
        name: &str,
        interactive: bool,
        palette: &ShellPalette,
        motion: &Entity<SidebarMotionState>,
        tools_opacity: f32,
    ) -> AnyElement {
        let remove_name = name.to_string();
        let remove_id = ElementId::Name(SharedString::from(format!(
            "kettu-bot-remove-{remove_name}"
        )));
        let on_remove = self.dispatch(SidebarAction::RemoveBot(name.to_string()));
        let menu_id = ElementId::Name(SharedString::from(format!("kettu-bot-menu-{remove_name}")));
        let on_menu = self.dispatch(SidebarAction::OpenBotMenu(name.to_string()));
        let row_motion = motion.clone();
        probe_dynamic(
            h_flex()
                .id(ElementId::Name(SharedString::from(format!(
                    "kettu-bot-row-{row_index}"
                ))))
                .relative()
                .h(px(BOT_ROW_HEIGHT))
                .w_full()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .rounded(px(ROW_RADIUS))
                .on_hover(move |hovered, _window, cx| {
                    if !interactive {
                        return;
                    }
                    row_motion.update(cx, |state, cx| {
                        let changed = if *hovered {
                            state.enter_bots_row(row_index)
                        } else {
                            state.leave_bots_row(row_index)
                        };
                        if changed {
                            cx.notify();
                        }
                    });
                })
                .child(
                    Icon::new(IconName::Bot)
                        .size_3p5()
                        .text_color(palette.muted_text),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(SIDEBAR_ROW_FONT_SIZE))
                        .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_NORMAL))
                        .child(name.to_string()),
                )
                // A25：行尾工具占好位置，悬停时 150ms 渐显；隐藏期间不可点
                // （Kettu `pointer-events: none`），避免透明按钮被误触。
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .opacity(tools_opacity)
                        .child(
                            Button::new(menu_id)
                                .ghost()
                                .xsmall()
                                .disabled(!interactive || tools_opacity <= 0.001)
                                .icon(Icon::new(IconName::Ellipsis).size_3())
                                .tooltip("移入分组")
                                .on_click(move |event, window, cx| on_menu(event, window, cx)),
                        )
                        .child(
                            Button::new(remove_id)
                                .ghost()
                                .xsmall()
                                .disabled(!interactive || tools_opacity <= 0.001)
                                .icon(Icon::new(IconName::X).size_3())
                                .tooltip("移除 Bot")
                                .on_click(move |event, window, cx| on_remove(event, window, cx)),
                        ),
                ),
            move || format!("kettu-bot-row-{row_index}"),
        )
        .into_any_element()
    }

    /// 一行 Kettu 导航：悬停填充由外层那条滑行层统一绘制，行内只放高亮、
    /// 定位脉冲（A20）与随悬停 150ms 渐显的行尾工具（A25）。
    fn workbench_nav_row(
        &self,
        index: usize,
        row: NavRow,
        ctx: &NavRowContext,
        tools_opacity: f32,
        pulse: f32,
    ) -> AnyElement {
        let NavRow {
            nav,
            label,
            icon,
            action,
            active,
            end,
            badge,
        } = row;
        let id = workbench_nav_id(nav);
        let on_click = self.handler(action);
        let hover_motion = ctx.motion.clone();
        let mut element = probe(
            h_flex()
                .id(ElementId::Name(SharedString::from(id)))
                .relative()
                .h(px(NAV_ROW_HEIGHT))
                .w_full()
                .flex_shrink_0()
                .items_center()
                .gap(px(8.))
                .px(px(8.))
                .rounded(px(ctx.radius))
                .cursor_pointer()
                // 进入记录当前悬停行与最后停留行；离开只清当前悬停行，
                // 填充几何留给容器收尾，滑过 2px 空隙时填充不闪、工具立刻收起。
                .on_hover(move |hovered, _window, cx| {
                    hover_motion.update(cx, |state, cx| {
                        let changed = if *hovered {
                            state.enter_nav_row(index)
                        } else {
                            state.leave_nav_row(index)
                        };
                        if changed {
                            cx.notify();
                        }
                    });
                })
                .on_click(move |event, window, cx| on_click(event, window, cx)),
            id,
        );
        if active {
            element = element.child(animated_fade_overlay(
                transition_id("kettu-nav-active", id, 0),
                self.motion_enabled,
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(ctx.radius))
                    .bg(ctx.active_fill),
            ));
            // A20：换到这一项的那一轮脉冲，播完自动消失。
            if pulse > 0.0 {
                element = element.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(ctx.radius))
                        .bg(ctx.pulse_fill)
                        .border_1()
                        .border_color(ctx.pulse_ring)
                        .opacity(pulse),
                );
            }
        }
        let icon_path = match nav {
            WorkbenchNav::NewSession => "icons/ui/new-session.svg",
            WorkbenchNav::Overview => "icons/ui/overview.svg",
            WorkbenchNav::Artifacts => "icons/ui/artifacts.svg",
            WorkbenchNav::Routines => "icons/ui/routines.svg",
            WorkbenchNav::Marketplace => "icons/ui/marketplace.svg",
            WorkbenchNav::Usage => "icons/ui/usage.svg",
            WorkbenchNav::Bot => "icons/ui/bot.svg",
        };
        let _ = icon;
        element = element
            .child(svg().path(icon_path).size(px(16.)).text_color(if active {
                self.palette.text
            } else {
                self.palette.text.alpha(0.84)
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(SIDEBAR_ROW_FONT_SIZE))
                    .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
                    .font_weight(FontWeight(if active {
                        WEIGHT_MEDIUM
                    } else {
                        WEIGHT_NORMAL
                    }))
                    .child(label.to_string()),
            );
        if let Some(badge) = badge {
            element = element.child(div().flex_shrink_0().child(badge));
        }
        if let Some(end) = end {
            // 空间先占好，只动透明度：渐显不会让标题长度跳变。
            element = element.child(div().flex_shrink_0().opacity(tools_opacity).child(end));
        }
        element.into_any_element()
    }

    /// 可折叠分组（Bot / 项目）：A19 高度滑行来自 `FoldTransition`（320ms 高度 +
    /// 180ms 内容透明度），展开高度由 `on_children_prepainted` 量到的内容自然高度给出。
    ///
    /// A26：分组标签在悬停时提亮，箭头只在折叠态常驻、展开态随悬停渐显；
    /// 方向切换用 200ms 淡入代替 Kettu 的 90° 旋转（GPUI 没有通用旋转）。
    fn workbench_fold_section(&self, section: FoldSection) -> AnyElement {
        let FoldSection {
            id,
            title,
            fold,
            mounted,
            expanded,
            height,
            content_opacity,
            running,
            hover,
            on_hover,
            on_toggle,
            motion,
            content,
        } = section;
        let chevron = if expanded {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        let hover = hover.clamp(0.0, 1.0);
        let label_color = self
            .palette
            .muted_text
            .blend(self.palette.text.alpha(hover));
        let arrow_opacity = if expanded { hover } else { 1.0 };
        let head_id = ElementId::Name(SharedString::from(format!("{id}-head")));
        let body_id = ElementId::Name(SharedString::from(format!("{id}-body")));
        let mut head = h_flex()
            .id(head_id)
            .w_full()
            .items_center()
            .gap(px(4.))
            .px(px(4.))
            .py(px(4.))
            .cursor_pointer()
            .text_size(px(SIDEBAR_GROUP_FONT_SIZE))
            .line_height(px(SIDEBAR_GROUP_LINE_HEIGHT))
            .font_weight(FontWeight(WEIGHT_MEDIUM))
            .text_color(label_color)
            .child(
                div()
                    .flex_shrink_0()
                    .opacity(arrow_opacity)
                    .child(animated_chevron(
                        transition_id("kettu-fold-chevron", id, u64::from(expanded)),
                        self.motion_enabled,
                        chevron,
                    )),
            )
            .child(div().child(title.to_string()));
        if let Some(on_hover) = on_hover {
            head = head.on_hover(move |hovered, window, cx| on_hover(*hovered, window, cx));
        }
        if let Some(on_toggle) = on_toggle {
            head = head.on_click(move |event, window, cx| on_toggle(event, window, cx));
        }
        let mut section = v_flex().w_full().gap(px(2.)).child(head);
        // 收起时 PresenceTransition 先卸载（160ms），高度滑行要 320ms：两者取并集，
        // 滑完才真正卸载（Kettu `SidebarFold` 的 `kept`）。
        if mounted || expanded || running {
            let measure = motion.clone();
            let mut body = div()
                .on_children_prepainted(move |bounds, _window, cx| {
                    let Some(child) = bounds.first() else {
                        return;
                    };
                    let height = child.size.height.as_f32();
                    measure.update(cx, |state, cx| {
                        if state.set_fold_height(fold, height) {
                            cx.notify();
                        }
                    });
                })
                .id(body_id)
                .w_full()
                .overflow_hidden()
                .opacity(content_opacity);
            // 完全展开且静止时交还自然高度（Kettu `releaseFold`），内容增删不被裁切。
            if !(expanded && !running) {
                body = body.h(px(height));
            }
            // 收起期间内容不可交互（Kettu `inert={!open}`）：`.occlude()` 只挡住
            // 身后的命中盒，子节点仍会收到事件，所以再在捕获阶段截断鼠标按下，
            // 让 Bot 行、按钮与项目树在 320ms 收起途中都点不动。
            if !expanded {
                body = body
                    .occlude()
                    .capture_any_mouse_down(|_, _window, cx| cx.stop_propagation());
            }
            section = section.child(body.child(div().w_full().flex_shrink_0().child(content)));
        }
        section.into_any_element()
    }
}

/// 折叠箭头（A26）：方向切换走 `DURATION_FRAME_RISE` 淡入，对齐 Kettu 的 200ms 旋转。
fn animated_chevron(id: ElementId, enabled: bool, icon: IconName) -> AnyElement {
    let icon = Icon::new(icon).size_3();
    if !enabled {
        return icon.into_any_element();
    }
    div()
        .child(icon)
        .with_animation(
            id,
            Animation::new(DURATION_FRAME_RISE).with_easing(ease_out),
            |this, delta| this.opacity(enter_opacity(delta)),
        )
        .into_any_element()
}

fn workbench_nav_id(nav: WorkbenchNav) -> &'static str {
    match nav {
        WorkbenchNav::NewSession => "kettu-nav-new-session",
        WorkbenchNav::Overview => "kettu-nav-overview",
        WorkbenchNav::Artifacts => "kettu-nav-artifacts",
        WorkbenchNav::Routines => "kettu-nav-routines",
        WorkbenchNav::Marketplace => "kettu-nav-marketplace",
        WorkbenchNav::Usage => "kettu-nav-usage",
        WorkbenchNav::Bot => "kettu-nav-bot",
    }
}

/// 侧栏导航自定义菜单：列出全部真实内置导航项，支持显隐切换、上下移与恢复默认。
///
/// 只负责「长什么样」；顺序 / 显隐变更通过 [`SidebarAction`] 派发回壳层，由
/// `SidebarNavSettings` 走既有的防抖配置落盘。
#[derive(IntoElement)]
pub struct NavCustomizeMenu {
    /// 全部内置导航项（可见项按当前顺序在前、隐藏项在后）。
    pub entries: Vec<NavCustomizeEntry>,
    /// 统一动作回调（`ToggleNavEntry` / `MoveNavEntry` / `ResetNavEntries`）。
    pub on_action: SidebarActionHandler,
}

impl RenderOnce for NavCustomizeMenu {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let is_default = nav_customize_is_default(&self.entries);
        let rows: Vec<AnyElement> = self
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let on_toggle = self.on_action.clone();
                let toggle_id = entry.id.to_string();
                let on_move_up = self.on_action.clone();
                let up_id = entry.id.to_string();
                let on_move_down = self.on_action.clone();
                let down_id = entry.id.to_string();
                let label_color = if entry.visible {
                    theme.foreground
                } else {
                    theme.muted_foreground
                };
                h_flex()
                    .id(("kettu-nav-customize-row", index))
                    .w_full()
                    .h(px(32.))
                    .items_center()
                    .gap(px(6.))
                    .px(px(6.))
                    .rounded(px(7.))
                    .child(
                        Button::new(("kettu-nav-customize-visibility", index))
                            .ghost()
                            .xsmall()
                            .icon(
                                Icon::new(if entry.visible {
                                    IconName::Eye
                                } else {
                                    IconName::EyeOff
                                })
                                .size_3(),
                            )
                            .tooltip(if entry.visible {
                                "隐藏导航项"
                            } else {
                                "显示导航项"
                            })
                            .on_click(move |event, window, cx| {
                                on_toggle(
                                    SidebarAction::ToggleNavEntry(toggle_id.clone()),
                                    event,
                                    window,
                                    cx,
                                )
                            }),
                    )
                    .child(Icon::new(entry.icon).size_3p5().text_color(label_color))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(SIDEBAR_ROW_FONT_SIZE))
                            .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_NORMAL))
                            .text_color(label_color)
                            .child(entry.label),
                    )
                    .child(
                        Button::new(("kettu-nav-customize-up", index))
                            .ghost()
                            .xsmall()
                            .disabled(!entry.can_move_up)
                            .icon(Icon::new(IconName::ArrowUp).size_3())
                            .tooltip("上移")
                            .on_click(move |event, window, cx| {
                                on_move_up(
                                    SidebarAction::MoveNavEntry {
                                        id: up_id.clone(),
                                        delta: -1,
                                    },
                                    event,
                                    window,
                                    cx,
                                )
                            }),
                    )
                    .child(
                        Button::new(("kettu-nav-customize-down", index))
                            .ghost()
                            .xsmall()
                            .disabled(!entry.can_move_down)
                            .icon(Icon::new(IconName::ArrowDown).size_3())
                            .tooltip("下移")
                            .on_click(move |event, window, cx| {
                                on_move_down(
                                    SidebarAction::MoveNavEntry {
                                        id: down_id.clone(),
                                        delta: 1,
                                    },
                                    event,
                                    window,
                                    cx,
                                )
                            }),
                    )
                    .into_any_element()
            })
            .collect();
        let is_dark = theme.mode.is_dark();
        let panel_bg: Hsla = if is_dark {
            gpui::rgb(0x1c1c1f).into()
        } else {
            theme.background
        };
        let panel_border = theme.border.alpha(if is_dark { 0.58 } else { 0.64 });
        let on_reset = self.on_action.clone();
        v_flex()
            .id("kettu-nav-customize-menu")
            .w(NAV_CUSTOMIZE_WIDTH)
            .max_h(NAV_CUSTOMIZE_MAX_HEIGHT)
            .rounded(px(12.))
            .bg(panel_bg)
            .text_color(theme.foreground)
            .border_1()
            .border_color(panel_border)
            .shadow(vec![
                box_shadow(
                    0.,
                    16.,
                    40.,
                    0.,
                    black().opacity(if is_dark { 0.42 } else { 0.14 }),
                ),
                box_shadow(
                    0.,
                    2.,
                    8.,
                    0.,
                    black().opacity(if is_dark { 0.28 } else { 0.06 }),
                ),
            ])
            .overflow_hidden()
            // 菜单内部点击不冒泡到遮罩（遮罩负责「点外部关闭」）。
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .px(px(12.))
                    .pt(px(10.))
                    .pb(px(8.))
                    .border_b_1()
                    .border_color(theme.border.alpha(if is_dark { 0.42 } else { 0.48 }))
                    .child(
                        div()
                            .text_size(px(SIDEBAR_ROW_FONT_SIZE))
                            .line_height(px(SIDEBAR_ROW_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                            .text_color(theme.foreground)
                            .child("自定义导航"),
                    )
                    .child(
                        div()
                            .text_size(px(SIDEBAR_HINT_FONT_SIZE))
                            .line_height(px(SIDEBAR_HINT_LINE_HEIGHT))
                            .text_color(theme.muted_foreground)
                            .child(format!("{} 项", self.entries.len())),
                    ),
            )
            .child(
                v_flex()
                    .id("kettu-nav-customize-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(6.))
                    .pb(px(6.))
                    .children(rows),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .px(px(10.))
                    .py(px(8.))
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        Button::new("kettu-nav-customize-reset")
                            .ghost()
                            .small()
                            .w_full()
                            .disabled(is_default)
                            .icon(Icon::new(IconName::RotateCcw).size_3())
                            .label("恢复默认")
                            .on_click(move |event, window, cx| {
                                on_reset(SidebarAction::ResetNavEntries, event, window, cx)
                            }),
                    ),
            )
    }
}

/// 给布局测试挂 `debug_selector`（仅测试构建记录边界，生产构建原样返回）。
#[cfg(test)]
fn probe<E: InteractiveElement>(el: E, selector: &'static str) -> E {
    el.debug_selector(move || selector.to_string())
}

#[cfg(not(test))]
fn probe<E>(el: E, _selector: &'static str) -> E {
    el
}

/// 同 [`probe`]，选择器在运行期拼出（Bot 子行按下标编号）。
#[cfg(test)]
fn probe_dynamic<E: InteractiveElement>(el: E, selector: impl Fn() -> String + 'static) -> E {
    el.debug_selector(selector)
}

#[cfg(not(test))]
fn probe_dynamic<E>(el: E, _selector: impl Fn() -> String + 'static) -> E {
    el
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gpui_kit::px;

    use super::{
        bot_fill_rect, bot_group_sections, builtin_nav, footer_fill_rect, nav_customize_entries,
        nav_customize_is_default, nav_customize_menu_origin, nav_fill_rect, visible_nav_entries,
        FoldGlide, MotionInput, SidebarMotionState, WorkbenchNav, BOT_ROW_HEIGHT, DURATION_FAST,
        DURATION_GLIDE, DURATION_PULSE_REVEAL, DURATION_XS, FOOTER_FILL_HEIGHT,
        NAV_CUSTOMIZE_WIDTH, NAV_ROW_HEIGHT, ROW_GAP,
    };
    use crate::motion::{DURATION_BASE, DURATION_OPEN};
    use melody_core::config::BotGroup;

    fn step(millis: u64) -> Duration {
        Duration::from_millis(millis)
    }

    /// 默认顺序下激活项所在的行号（合成输入只用来验证状态机对行号的响应）。
    fn default_nav_index(active: WorkbenchNav) -> Option<usize> {
        if active == WorkbenchNav::NewSession {
            return Some(0);
        }
        melody_core::config::SIDEBAR_NAV_IDS
            .iter()
            .position(|id| builtin_nav(id).is_some_and(|entry| entry.nav == active))
            .map(|index| index + 1)
    }

    /// 默认输入：7 行导航、无 Bot、两个折叠分组都展开、动效开启。
    fn input(active: WorkbenchNav) -> MotionInput {
        MotionInput {
            reduce_motion: false,
            nav_len: 7,
            bots_len: 0,
            active,
            active_index: default_nav_index(active),
            folds_open: [true, true],
        }
    }

    fn bots_input(active: WorkbenchNav, bots_len: usize) -> MotionInput {
        MotionInput {
            bots_len,
            ..input(active)
        }
    }

    #[test]
    fn fill_rects_sit_on_the_row_grid() {
        // 导航：30px 行高 + 2px 间距，逐行下移，和 `workbench_nav_row` 的布局同源。
        assert_eq!(nav_fill_rect(0).y, 0.0);
        assert_eq!(nav_fill_rect(0).height, NAV_ROW_HEIGHT);
        assert_eq!(nav_fill_rect(1).y, NAV_ROW_HEIGHT + ROW_GAP);
        assert_eq!(nav_fill_rect(6).y, 6.0 * (NAV_ROW_HEIGHT + ROW_GAP));

        // Bot 子行与导航行同构，只是行高更矮。
        assert_eq!(bot_fill_rect(2).y, 2.0 * (BOT_ROW_HEIGHT + ROW_GAP));
        assert_eq!(bot_fill_rect(2).height, BOT_ROW_HEIGHT);

        // 底栏：单行填充上下各留 3px 呼吸，不贴边。
        let footer = footer_fill_rect();
        assert_eq!(footer.height, FOOTER_FILL_HEIGHT);
        assert!(footer.y > 0.0);
    }

    #[test]
    fn first_hover_fades_in_at_the_row_without_sliding_from_the_top() {
        let start = Instant::now();
        let mut state = SidebarMotionState::new();
        state.sync(start, &input(WorkbenchNav::NewSession));
        assert!(
            state.frame(start).nav_fill.opacity.abs() < f32::EPSILON,
            "静止时填充完全透明"
        );
        assert!(!state.is_running(start), "静止态不得请求重绘");

        // 第一次悬停第 3 行：几何直接落在该行，只有透明度淡入（Kettu data-glide=false）。
        state.set_nav_over(true);
        state.enter_nav_row(3);
        state.sync(start, &input(WorkbenchNav::NewSession));
        assert!(state.is_running(start));

        let target = nav_fill_rect(3);
        let appeared = state.frame(start).nav_fill;
        assert_eq!(appeared.rect, target, "首次出现不得从列表顶部滑下来");
        assert!(appeared.opacity.abs() < f32::EPSILON, "从全透明起跑");

        let mid = state.frame(start + step(60)).nav_fill;
        assert_eq!(mid.rect, target, "淡入期间几何不动");
        assert!(
            mid.opacity > 0.0 && mid.opacity < 1.0,
            "中途透明度越界：{}",
            mid.opacity
        );

        let landed = state.frame(start + DURATION_GLIDE).nav_fill;
        assert_eq!(landed.rect, target);
        assert!((landed.opacity - 1.0).abs() < f32::EPSILON);
        assert!(
            !state.is_running(start + DURATION_GLIDE),
            "落地后必须停止申请重绘"
        );
    }

    #[test]
    fn moving_between_rows_slides_without_fading_back_in() {
        let start = Instant::now();
        let mut state = SidebarMotionState::new();
        state.set_nav_over(true);
        state.enter_nav_row(3);
        state.sync(start, &input(WorkbenchNav::NewSession));
        let switch = start + DURATION_GLIDE;

        // 指针移到下一行：几何从第 3 行滑向第 5 行，透明度保持 1。
        state.leave_nav_row(3);
        state.enter_nav_row(5);
        state.sync(switch, &input(WorkbenchNav::NewSession));
        let halfway = state.frame(switch + step(30)).nav_fill;
        assert!(
            halfway.rect.y > nav_fill_rect(3).y && halfway.rect.y < nav_fill_rect(5).y,
            "中途应停在第 3 与第 5 行之间：{}",
            halfway.rect.y
        );
        assert!(
            (halfway.opacity - 1.0).abs() < f32::EPSILON,
            "换行只滑几何，不重新淡入"
        );
        assert_eq!(
            state.frame(switch + DURATION_GLIDE).nav_fill.rect,
            nav_fill_rect(5)
        );
    }

    #[test]
    fn pointer_in_the_gap_between_rows_keeps_the_fill_shown() {
        let start = Instant::now();

        // 指针只在容器内、还没进入任何一行：不显示填充（也不从第 0 行凭空淡入）。
        let mut state = SidebarMotionState::new();
        state.set_nav_over(true);
        state.sync(start, &input(WorkbenchNav::NewSession));
        assert!(state.frame(start).nav_fill.opacity.abs() < f32::EPSILON);

        // 停在第 1 行后又滑到 2px 行间空隙：行悬停清空、容器仍为 hover，
        // 填充留在原处，但行尾工具立刻收起。
        state.enter_nav_row(1);
        state.sync(start, &input(WorkbenchNav::NewSession));
        let after = start + DURATION_GLIDE;
        state.leave_nav_row(1);
        state.sync(after, &input(WorkbenchNav::NewSession));
        let shown = state.frame(after);
        assert!((shown.nav_fill.opacity - 1.0).abs() < f32::EPSILON);
        assert_eq!(shown.nav_fill.rect, nav_fill_rect(1));
        assert!(
            shown.nav_tools[1].abs() < f32::EPSILON,
            "滑到行间空隙时行尾工具必须收起"
        );
        assert!(!state.is_running(after));
    }

    #[test]
    fn nav_ordering_helper_filters_hidden_unknown_and_duplicates() {
        // 可见顺序按配置执行；未知 / 重复 / 隐藏项被忽略；缺失的已知项按默认顺序补齐。
        let order = vec![
            "usage".to_string(),
            "ghost".to_string(),
            "overview".to_string(),
            "usage".to_string(),
            "bot".to_string(),
        ];
        let hidden = vec!["artifacts".to_string(), "bot".to_string()];
        let entries = visible_nav_entries(&order, &hidden);
        let ids: Vec<&str> = entries.iter().map(|entry| entry.id).collect();
        assert_eq!(
            ids,
            vec!["usage", "overview", "routines", "marketplace"],
            "缺失项按默认顺序补齐，隐藏项不得出现"
        );

        // 全部隐藏时返回空列表，不把内置项复活。
        let all_hidden = vec![
            "overview".to_string(),
            "artifacts".to_string(),
            "routines".to_string(),
            "marketplace".to_string(),
            "usage".to_string(),
            "bot".to_string(),
        ];
        assert!(visible_nav_entries(&[], &all_hidden).is_empty());
    }

    #[test]
    fn nav_customize_entries_show_visible_then_hidden_with_move_bounds() {
        let order = vec![
            "usage".to_string(),
            "overview".to_string(),
            "artifacts".to_string(),
            "routines".to_string(),
            "marketplace".to_string(),
            "bot".to_string(),
        ];
        let hidden = vec![
            "artifacts".to_string(),
            "bot".to_string(),
            "ghost".to_string(),
        ];
        let entries = nav_customize_entries(&order, &hidden);
        let visible: Vec<&str> = entries
            .iter()
            .filter(|entry| entry.visible)
            .map(|entry| entry.id)
            .collect();
        let hidden_ids: Vec<&str> = entries
            .iter()
            .filter(|entry| !entry.visible)
            .map(|entry| entry.id)
            .collect();
        assert_eq!(
            visible,
            vec!["usage", "overview", "routines", "marketplace"],
            "可见项保持配置顺序，缺失项补齐"
        );
        assert_eq!(hidden_ids, vec!["artifacts", "bot"], "隐藏项按默认顺序列出");
        assert_eq!(entries.len(), 6, "每个内置项只出现一次，未知 id 不出现");
        assert!(!nav_customize_is_default(&entries));

        // 首项不能上移、末项不能下移；隐藏项不参与排序。
        let Some(first) = entries.iter().find(|entry| entry.id == "usage") else {
            panic!("自定义菜单必须列出 usage");
        };
        assert!(!first.can_move_up && first.can_move_down);
        let Some(last) = entries.iter().find(|entry| entry.id == "marketplace") else {
            panic!("自定义菜单必须列出 marketplace");
        };
        assert!(last.can_move_up && !last.can_move_down);
        for entry in entries.iter().filter(|entry| !entry.visible) {
            assert!(!entry.can_move_up && !entry.can_move_down);
        }

        let default_entries =
            nav_customize_entries(&melody_core::config::default_sidebar_nav_order(), &[]);
        assert!(nav_customize_is_default(&default_entries));
    }

    #[test]
    fn nav_customize_menu_sits_below_the_nav_rows() {
        let three = nav_customize_menu_origin(3);
        let six = nav_customize_menu_origin(6);
        assert!(six.y > three.y, "可见行越多，菜单锚点越往下");
        assert!(three.x > crate::shell::icon_rail::ICON_RAIL_WIDTH);
        assert_eq!(NAV_CUSTOMIZE_WIDTH, px(236.));
    }

    #[test]
    fn hidden_active_entry_keeps_the_glide_fill_visible() {
        let start = Instant::now();
        let mut state = SidebarMotionState::new();
        state.set_nav_over(true);
        state.enter_nav_row(0);
        let mut hidden_active = input(WorkbenchNav::Bot);
        hidden_active.active_index = None;
        state.sync(start, &hidden_active);
        let shown = state.frame(start + DURATION_GLIDE).nav_fill;
        assert_eq!(shown.rect, nav_fill_rect(0));
        assert!(
            (shown.opacity - 1.0).abs() < f32::EPSILON,
            "激活项被隐藏时没有 ownsFill 行，填充应正常显示"
        );
    }

    #[test]
    fn hover_tools_hide_when_the_pointer_leaves_the_row_or_container() {
        let start = Instant::now();
        // 激活项是「总览」（第 1 行），悬停第 0 行时填充正常显形。
        let active = WorkbenchNav::Overview;
        let mut state = SidebarMotionState::new();
        state.set_nav_over(true);
        state.set_bots_over(true);
        state.enter_nav_row(0);
        state.enter_bots_row(0);
        state.sync(start, &bots_input(active, 2));

        // 150ms 淡入（Kettu `--duration-fast`）。
        let mid = state.frame(start + step(75));
        assert!(mid.nav_tools[0] > 0.0 && mid.nav_tools[0] < 1.0);
        assert!(mid.bots_tools[0] > 0.0 && mid.bots_tools[0] < 1.0);
        let shown = state.frame(start + DURATION_FAST);
        assert!((shown.nav_tools[0] - 1.0).abs() < f32::EPSILON);
        assert!((shown.bots_tools[0] - 1.0).abs() < f32::EPSILON);

        // 滑到行间空隙：工具立刻消失（Kettu `transition: none`），填充仍留在原行。
        let gap = start + DURATION_GLIDE;
        state.leave_nav_row(0);
        state.leave_bots_row(0);
        state.sync(gap, &bots_input(active, 2));
        let in_gap = state.frame(gap);
        assert!(
            in_gap.nav_tools[0].abs() < f32::EPSILON,
            "空隙里导航行工具必须收起"
        );
        assert!(in_gap.bots_tools[0].abs() < f32::EPSILON);
        assert!(
            (in_gap.nav_fill.opacity - 1.0).abs() < f32::EPSILON,
            "填充仍留在原行"
        );
        assert!((in_gap.bots_fill.opacity - 1.0).abs() < f32::EPSILON);

        // 回到行上再离开容器：容器离开同样清掉悬停行，工具保持隐藏、填充淡出。
        state.enter_nav_row(2);
        state.enter_bots_row(1);
        state.sync(gap, &bots_input(active, 2));
        assert!((state.frame(gap + DURATION_FAST).nav_tools[2] - 1.0).abs() < f32::EPSILON);
        let leave = gap + DURATION_GLIDE;
        state.set_nav_over(false);
        state.set_bots_over(false);
        state.sync(leave, &bots_input(active, 2));
        let left = state.frame(leave);
        assert!(
            left.nav_tools[2].abs() < f32::EPSILON,
            "离开容器后导航行工具必须收起"
        );
        assert!(left.bots_tools[1].abs() < f32::EPSILON);
        let fading = state.frame(leave + step(60));
        assert!(
            fading.nav_fill.opacity > 0.0 && fading.nav_fill.opacity < 1.0,
            "填充在最后一行淡出"
        );
        assert_eq!(fading.nav_fill.rect, nav_fill_rect(2));
        assert!(!state.is_running(leave + DURATION_GLIDE));
    }

    #[test]
    fn leaving_the_container_fades_the_fill_at_its_last_row() {
        let start = Instant::now();
        let mut state = SidebarMotionState::new();
        state.set_nav_over(true);
        state.enter_nav_row(2);
        state.sync(start, &input(WorkbenchNav::Overview));
        let landed = start + DURATION_GLIDE;

        // 离开容器：只淡出透明度，几何停在最后一行（Kettu fadeOut 语义）。
        state.set_nav_over(false);
        state.sync(landed, &input(WorkbenchNav::Overview));
        let fading = state.frame(landed + step(60)).nav_fill;
        assert_eq!(fading.rect, nav_fill_rect(2), "淡出时几何不得滑回顶部");
        assert!(fading.opacity > 0.0 && fading.opacity < 1.0);

        let gone = state.frame(landed + DURATION_GLIDE);
        assert!(gone.nav_fill.opacity.abs() < f32::EPSILON);
        assert!(!state.is_running(landed + DURATION_GLIDE));
    }

    #[test]
    fn hovering_the_active_row_hides_the_glide_fill_at_that_row() {
        let start = Instant::now();
        // 「总览」是第 1 行，也是当前激活项。
        let active = WorkbenchNav::Overview;
        let mut state = SidebarMotionState::new();
        state.set_nav_over(true);
        state.enter_nav_row(1);
        state.sync(start, &input(active));

        // 指针停在当前激活行：激活行自己的填充接管，滑行层让位（Kettu ownsFill），
        // 几何停在该行。
        let covered = state.frame(start + DURATION_GLIDE).nav_fill;
        assert_eq!(covered.rect, nav_fill_rect(1));
        assert!(
            covered.opacity.abs() < f32::EPSILON,
            "激活行自己的填充接管，滑行层让位"
        );

        // 移开后从激活行滑出去，而不是从别处起跑。
        let leave_active = start + DURATION_GLIDE;
        state.leave_nav_row(1);
        state.enter_nav_row(3);
        state.sync(leave_active, &input(active));
        let sliding = state.frame(leave_active + step(30)).nav_fill;
        assert!(
            sliding.rect.y > nav_fill_rect(1).y && sliding.rect.y < nav_fill_rect(3).y,
            "从激活行滑出：{}",
            sliding.rect.y
        );
        assert!(sliding.opacity > 0.0);
        let landed = state.frame(leave_active + DURATION_GLIDE).nav_fill;
        assert_eq!(landed.rect, nav_fill_rect(3));
        assert!((landed.opacity - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn hover_tools_reveal_in_150ms_and_switch_rows() {
        let start = Instant::now();
        let active = WorkbenchNav::Overview;
        let mut state = SidebarMotionState::new();
        state.set_nav_over(true);
        state.set_bots_over(true);
        state.enter_nav_row(0);
        state.enter_bots_row(0);
        state.sync(start, &bots_input(active, 2));

        // 150ms 内渐显：75ms 处半显，未悬停的行保持隐藏。
        let mid = state.frame(start + step(75));
        assert!(mid.nav_tools[0] > 0.0 && mid.nav_tools[0] < 1.0);
        assert!(mid.bots_tools[0] > 0.0 && mid.bots_tools[0] < 1.0);
        assert!(
            mid.nav_tools[1].abs() < f32::EPSILON,
            "未悬停的行工具保持隐藏"
        );
        assert!(mid.bots_tools[1].abs() < f32::EPSILON);

        let shown = state.frame(start + DURATION_FAST);
        assert!((shown.nav_tools[0] - 1.0).abs() < f32::EPSILON);
        assert!((shown.bots_tools[0] - 1.0).abs() < f32::EPSILON);
        assert!(
            !state.is_running(start + DURATION_GLIDE),
            "滑行与工具都应在 180ms 内播完，不留常驻帧"
        );

        // 换行：旧行工具立刻收起，新行 150ms 渐显。
        let switch = start + DURATION_FAST;
        state.leave_nav_row(0);
        state.enter_nav_row(2);
        state.leave_bots_row(0);
        state.enter_bots_row(1);
        state.sync(switch, &bots_input(active, 2));
        let switching = state.frame(switch);
        assert!(
            switching.nav_tools[0].abs() < f32::EPSILON,
            "旧行工具立刻收起"
        );
        assert!(switching.bots_tools[0].abs() < f32::EPSILON);
        let mid_switch = state.frame(switch + step(75));
        assert!(
            mid_switch.nav_tools[2] > 0.0 && mid_switch.nav_tools[2] < 1.0,
            "新行工具渐显"
        );
        assert!(mid_switch.bots_tools[1] > 0.0 && mid_switch.bots_tools[1] < 1.0);
        let settled = state.frame(switch + DURATION_FAST);
        assert!((settled.nav_tools[2] - 1.0).abs() < f32::EPSILON);
        assert!((settled.bots_tools[1] - 1.0).abs() < f32::EPSILON);
        assert!(!state.is_running(switch + DURATION_GLIDE));
    }

    #[test]
    fn reveal_pulse_plays_once_per_active_change() {
        let start = Instant::now();
        let mut state = SidebarMotionState::new();
        state.sync(start, &input(WorkbenchNav::NewSession));
        assert!(
            state.frame(start).pulse.abs() < f32::EPSILON,
            "首帧只记录激活项，不播脉冲"
        );

        // 换到「总览」：起跑一轮 950ms 脉冲，18%（171ms）处到峰值。
        let switch = start + step(16);
        state.sync(switch, &input(WorkbenchNav::Overview));
        assert!(
            state.frame(switch).pulse.abs() < f32::EPSILON,
            "脉冲从 0 起跑"
        );
        let peak = state.frame(switch + step(171)).pulse;
        assert!(peak > 0.9, "18% 处应到达峰值，实际 {peak}");

        // 同一激活项的普通重绘不重播。
        let sampled = state.frame(switch + step(300)).pulse;
        state.sync(switch + step(300), &input(WorkbenchNav::Overview));
        let repeated = state.frame(switch + step(300)).pulse;
        assert!(
            (repeated - sampled).abs() < f32::EPSILON,
            "重复 sync 不得重播脉冲"
        );

        // 有限一轮：结尾回到 0 并停止申请重绘。
        assert!(state.frame(switch + DURATION_PULSE_REVEAL).pulse.abs() < f32::EPSILON);
        assert!(!state.is_running(switch + DURATION_PULSE_REVEAL));
    }

    #[test]
    fn section_label_hover_fades_in_and_out() {
        let start = Instant::now();
        let mut state = SidebarMotionState::new();
        state.sync(start, &input(WorkbenchNav::NewSession));
        assert_eq!(state.frame(start).folds[0].hover, 0.0);
        assert_eq!(state.frame(start).folds[1].hover, 0.0);

        state.set_fold_over(0, true);
        state.sync(start, &input(WorkbenchNav::NewSession));
        let mid = state.frame(start + step(60));
        assert!(mid.folds[0].hover > 0.0 && mid.folds[0].hover < 1.0);
        assert!(
            mid.folds[1].hover.abs() < f32::EPSILON,
            "未悬停的分组头保持静默"
        );
        assert!((state.frame(start + DURATION_XS).folds[0].hover - 1.0).abs() < f32::EPSILON);
        assert!(!state.is_running(start + DURATION_XS));

        state.set_fold_over(0, false);
        state.sync(start + DURATION_XS, &input(WorkbenchNav::NewSession));
        let leaving = state.frame(start + DURATION_XS + step(60)).folds[0].hover;
        assert!(leaving > 0.0 && leaving < 1.0);
        assert!(
            state.frame(start + DURATION_XS + DURATION_XS).folds[0]
                .hover
                .abs()
                < f32::EPSILON
        );
    }

    #[test]
    fn fold_glide_animates_height_and_content_opacity() {
        let start = Instant::now();
        let mut glide = FoldGlide::new();
        glide.set_measured(120.0);

        // 首次量到高度并展开：直接落位（启动时不该播展开动画）。
        glide.sync(true, start, false);
        assert!((glide.height_at(start) - 120.0).abs() < f32::EPSILON);
        assert!(!glide.is_running(start));

        // 收起：320ms 高度滑到 0，内容在后 180ms 淡出。
        let collapse = start + step(16);
        glide.sync(false, collapse, false);
        assert!(glide.is_running(collapse));
        let mid = glide.height_at(collapse + step(160));
        assert!(mid > 0.0 && mid < 120.0, "中途高度越界：{mid}");
        assert!(
            (glide.content_opacity(collapse) - 1.0).abs() < f32::EPSILON,
            "折叠起跑时内容仍完全可见"
        );
        let mid_opacity = glide.content_opacity(collapse + step(120));
        assert!(
            mid_opacity > 0.0 && mid_opacity < 1.0,
            "折叠途中内容透明度越界：{mid_opacity}"
        );
        assert!(glide.height_at(collapse + DURATION_OPEN).abs() < f32::EPSILON);
        assert!(glide.content_opacity(collapse + DURATION_OPEN).abs() < f32::EPSILON);
        assert!(!glide.is_running(collapse + DURATION_OPEN));

        // 展开：320ms 高度 0 → 120，内容在前 180ms 淡入。
        let open = collapse + DURATION_OPEN;
        glide.sync(true, open, false);
        assert!(glide.is_running(open));
        let mid_open = glide.height_at(open + step(160));
        assert!(
            mid_open > 0.0 && mid_open < 120.0,
            "中途高度越界：{mid_open}"
        );
        assert!(glide.content_opacity(open + step(90)) > 0.0);
        assert!(
            (glide.content_opacity(open + DURATION_BASE) - 1.0).abs() < 1e-4,
            "180ms 内容完全淡入"
        );
        assert!((glide.height_at(open + DURATION_OPEN) - 120.0).abs() < f32::EPSILON);
        assert!(!glide.is_running(open + DURATION_OPEN));

        // 展开态内容高度变化：静止时直接落到新高度，不裁切。
        glide.set_measured(160.0);
        glide.sync(true, open + DURATION_OPEN, false);
        assert!((glide.height_at(open + DURATION_OPEN) - 160.0).abs() < f32::EPSILON);
        assert!(!glide.is_running(open + DURATION_OPEN));

        // reduce_motion：瞬切并停止调度。
        glide.sync(false, open + DURATION_OPEN, true);
        assert!(glide.height_at(open + DURATION_OPEN).abs() < f32::EPSILON);
        assert!(!glide.is_running(open + DURATION_OPEN));
    }

    #[test]
    fn first_expansion_of_a_collapsed_fold_glides_from_zero() {
        let start = Instant::now();
        let mut glide = FoldGlide::new();

        // 启动时收起：内容不挂载，量不到高度。
        glide.sync(false, start, false);
        assert!(glide.height_at(start).abs() < f32::EPSILON);
        assert!(!glide.is_running(start));

        // 首次展开：内容挂载后量到 120px，必须走 0 → 120 的 320ms 滑行，
        // 而不是直接弹出（Kettu `SidebarFold` 的 none → full）。
        let open = start + step(16);
        glide.sync(true, open, false);
        glide.set_measured(120.0);
        glide.sync(true, open, false);
        assert!(glide.is_running(open), "首次展开必须滑行而不是直接弹出");
        let mid = glide.height_at(open + step(160));
        assert!(mid > 0.0 && mid < 120.0, "中途高度越界：{mid}");
        assert!(glide.content_opacity(open + step(90)) > 0.0);
        assert!((glide.height_at(open + DURATION_OPEN) - 120.0).abs() < f32::EPSILON);
        assert!(!glide.is_running(open + DURATION_OPEN));

        // 收起后再展开：同样滑行，不回到「首次展开」的判定分支。
        let close = open + DURATION_OPEN;
        glide.sync(false, close, false);
        let reopen = close + DURATION_OPEN;
        glide.sync(true, reopen, false);
        assert!(glide.is_running(reopen));
        assert!((glide.height_at(reopen + DURATION_OPEN) - 120.0).abs() < f32::EPSILON);
    }

    #[test]
    fn hovering_a_bot_row_while_the_fold_is_collapsed_stays_cleared() {
        let start = Instant::now();
        let mut state = SidebarMotionState::new();
        let mut collapsed = bots_input(WorkbenchNav::NewSession, 2);
        collapsed.folds_open = [false, true];

        // 收起期间指针扫过 Bot 行：悬停写入必须被状态机清掉。
        state.set_bots_over(true);
        state.enter_bots_row(0);
        state.sync(start, &collapsed);
        assert!(!state.bots_over);
        assert_eq!(state.bots_row, None);
        assert_eq!(state.bots_hover, None);
        assert!(!state.bots_shown);
        let frame = state.frame(start + DURATION_GLIDE);
        assert!(frame.bots_fill.opacity.abs() < f32::EPSILON);
        assert!(frame.bots_tools.iter().all(|t| t.abs() < f32::EPSILON));

        // 再次展开：不得把收起期间的悬停「复活」成填充或工具。
        let expand = start + DURATION_GLIDE;
        state.sync(expand, &bots_input(WorkbenchNav::NewSession, 2));
        let reopened = state.frame(expand + DURATION_GLIDE);
        assert!(reopened.bots_fill.opacity.abs() < f32::EPSILON);
        assert!(reopened.bots_tools.iter().all(|t| t.abs() < f32::EPSILON));
    }

    #[test]
    fn re_entering_through_the_gap_does_not_revive_the_last_row() {
        let start = Instant::now();
        let mut state = SidebarMotionState::new();
        state.set_nav_over(true);
        state.enter_nav_row(2);
        state.sync(start, &input(WorkbenchNav::NewSession));
        let landed = start + DURATION_GLIDE;
        assert!((state.frame(landed).nav_fill.opacity - 1.0).abs() < f32::EPSILON);

        // 离开容器：当前行与最后停留行都清掉，填充仍在最后一行淡出。
        state.set_nav_over(false);
        state.sync(landed, &input(WorkbenchNav::NewSession));
        assert_eq!(state.nav_row, None);
        let fading = state.frame(landed + step(60)).nav_fill;
        assert_eq!(fading.rect, nav_fill_rect(2), "淡出几何停在最后一行");
        assert!(fading.opacity > 0.0 && fading.opacity < 1.0);
        let gone = landed + DURATION_GLIDE;
        assert!(state.frame(gone).nav_fill.opacity.abs() < f32::EPSILON);

        // 从行间空隙重新进入容器（还没落到任何一行）：不得在旧行上重新亮起。
        state.set_nav_over(true);
        state.sync(gone, &input(WorkbenchNav::NewSession));
        assert!(state.frame(gone).nav_fill.opacity.abs() < f32::EPSILON);
        assert!(!state.is_running(gone));
    }

    #[test]
    fn collapsing_a_fold_clears_stale_hover_flags() {
        let start = Instant::now();
        let mut state = SidebarMotionState::new();
        state.set_bots_over(true);
        state.enter_bots_row(0);
        state.set_fold_over(0, true);
        state.sync(start, &bots_input(WorkbenchNav::NewSession, 2));
        assert!(state.frame(start + DURATION_FAST).bots_tools[0] > 0.9);

        // Bot 分组收起：指向内容的悬停标记与分组头悬停都要清掉。
        let collapse = start + DURATION_FAST;
        let mut collapsed = bots_input(WorkbenchNav::NewSession, 2);
        collapsed.folds_open = [false, true];
        state.sync(collapse, &collapsed);
        let after = state.frame(collapse + DURATION_GLIDE);
        assert!(
            after.bots_tools[0].abs() < f32::EPSILON,
            "收起后 Bot 工具必须收起"
        );
        assert!(
            after.folds[0].hover.abs() < f32::EPSILON,
            "收起后分组头悬停复位"
        );
        assert!(after.bots_fill.opacity.abs() < f32::EPSILON);
        assert!(!state.bots_over);
        assert_eq!(state.bots_row, None);
        assert_eq!(state.bots_hover, None);
    }

    #[test]
    fn reduce_motion_snaps_every_motion_state_and_stops_scheduling() {
        let now = Instant::now();
        let mut state = SidebarMotionState::new();
        state.set_nav_over(true);
        state.enter_nav_row(4);
        state.set_bots_over(true);
        state.enter_bots_row(1);
        state.set_footer_over(true);
        state.set_fold_over(0, true);
        let mut snapped = bots_input(WorkbenchNav::Usage, 3);
        snapped.reduce_motion = true;
        state.sync(now, &snapped);

        let frame = state.frame(now);
        assert_eq!(frame.nav_fill.rect, nav_fill_rect(4));
        assert!((frame.nav_fill.opacity - 1.0).abs() < f32::EPSILON);
        assert_eq!(frame.bots_fill.rect, bot_fill_rect(1));
        assert!((frame.bots_fill.opacity - 1.0).abs() < f32::EPSILON);
        assert!((frame.footer_fill.opacity - 1.0).abs() < f32::EPSILON);
        assert!(
            (frame.nav_tools[4] - 1.0).abs() < f32::EPSILON,
            "行尾工具瞬时到位"
        );
        assert!((frame.bots_tools[1] - 1.0).abs() < f32::EPSILON);
        assert!((frame.folds[0].hover - 1.0).abs() < f32::EPSILON);
        assert!(frame.pulse.abs() < f32::EPSILON, "减弱动态效果不播定位脉冲");
        assert!(!state.is_running(now), "减弱动态效果不得申请重绘");
    }

    #[test]
    fn bot_group_sections_order_groups_then_ungrouped_and_keep_empty_groups() {
        let bots: Vec<String> = ["Bot 1", "Bot 2", "Bot 3", "Bot 4"]
            .into_iter()
            .map(String::from)
            .collect();
        let groups = vec![
            BotGroup {
                id: "g1".to_string(),
                name: "研究".to_string(),
                collapsed: true,
            },
            BotGroup {
                id: "g2".to_string(),
                name: "空组".to_string(),
                collapsed: false,
            },
        ];
        let members = std::collections::BTreeMap::from([
            ("Bot 3".to_string(), "g1".to_string()),
            ("Bot 1".to_string(), "ghost".to_string()),
            ("Ghost".to_string(), "g1".to_string()),
        ]);
        let sections = bot_group_sections(&bots, &groups, &members);
        assert_eq!(sections.len(), 3, "两个命名分组 + 未分组区");
        assert_eq!(sections[0].id.as_deref(), Some("g1"));
        assert_eq!(sections[0].name, "研究");
        assert!(sections[0].collapsed);
        assert_eq!(
            sections[0].bots,
            vec!["Bot 3".to_string()],
            "组内按原列表顺序"
        );
        assert_eq!(sections[1].id.as_deref(), Some("g2"));
        assert!(sections[1].bots.is_empty(), "空分组保留，界面展示真实空态");
        let ungrouped = &sections[2];
        assert_eq!(ungrouped.id, None);
        assert_eq!(ungrouped.name, "未分组");
        assert!(!ungrouped.collapsed);
        assert_eq!(
            ungrouped.bots,
            vec![
                "Bot 1".to_string(),
                "Bot 2".to_string(),
                "Bot 4".to_string()
            ],
            "未知分组归属回到未分组，未分组 Bot 保持可见"
        );

        // 没有配置分组时只有未分组区；没有 Bot 时为空。
        assert!(bot_group_sections(&[], &[], &std::collections::BTreeMap::new()).is_empty());
        let plain = bot_group_sections(&bots, &[], &std::collections::BTreeMap::new());
        assert_eq!(plain.len(), 1);
        assert_eq!(plain[0].id, None);
        assert_eq!(plain[0].bots, bots);
    }

    #[test]
    fn bot_rows_shrink_and_grow_with_the_config_without_panicking() {
        let start = Instant::now();
        let mut state = SidebarMotionState::new();
        state.set_bots_over(true);
        state.enter_bots_row(2);
        state.sync(start, &bots_input(WorkbenchNav::NewSession, 4));
        assert_eq!(
            state.frame(start + DURATION_GLIDE).bots_fill.rect,
            bot_fill_rect(2)
        );

        // 删掉 Bot 后行数变少：状态机随行数收缩，并把过滤后的行号写回。
        let shrink = start + DURATION_GLIDE;
        state.sync(shrink, &bots_input(WorkbenchNav::NewSession, 1));
        let frame = state.frame(shrink);
        assert_eq!(frame.bots_tools.len(), 1);
        assert!(frame.bots_tools[0].abs() < f32::EPSILON, "悬停行已不存在");
        assert_eq!(state.bots_row, None, "越界行号必须清掉");
        assert_eq!(state.bots_hover, None);

        // 列表再长回来：旧行号不得「复活」。
        let grow = shrink + step(16);
        state.sync(grow, &bots_input(WorkbenchNav::NewSession, 4));
        let regrown = state.frame(grow + DURATION_GLIDE);
        assert!(
            regrown.bots_fill.opacity.abs() < f32::EPSILON,
            "旧悬停不得复活"
        );
        assert!(regrown.bots_tools.iter().all(|t| t.abs() < f32::EPSILON));
    }

    #[test]
    fn hover_writers_report_only_real_changes() {
        let mut state = SidebarMotionState::new();
        assert!(state.enter_nav_row(3));
        assert!(!state.enter_nav_row(3));
        assert!(state.leave_nav_row(3));
        assert!(!state.leave_nav_row(3), "重复离开不得重复通知");
        assert!(state.enter_bots_row(1));
        assert!(!state.enter_bots_row(1));
        assert!(state.leave_bots_row(1));
        assert!(!state.leave_bots_row(1));
        assert!(state.set_nav_over(true));
        assert!(!state.set_nav_over(true));
        assert!(state.set_fold_over(1, true));
        assert!(!state.set_fold_over(1, true));
        assert!(!state.set_fold_over(9, true), "越界分组不能打乱状态机");
    }

    #[test]
    fn workbench_motion_stays_on_the_shared_primitives() {
        let source = include_str!("sidebar.rs");
        assert!(
            source.contains("window.request_animation_frame()"),
            "动效必须按需申请下一帧，不能常驻重绘"
        );
        assert!(
            source.contains("window.use_keyed_state"),
            "滑行几何与悬停行必须跨帧持有"
        );
        assert!(
            source.contains("state.sync(now, &input)"),
            "必须把 reduce_motion 与折叠状态交给状态机"
        );
        assert!(
            source.contains("FoldTransition"),
            "A19 折叠必须走共享的 FoldTransition 原语"
        );
        // 拼接字面量，避免守卫匹配到测试源码自己。
        let instant_hover = ["group_", "hover(id"].concat();
        assert!(
            !source.contains(&instant_hover),
            "导航行不得回退到瞬时 group hover 填充"
        );
        let repeat = [".rep", "eat()"].concat();
        assert!(!source.contains(&repeat), "侧栏动效必须有限，不得常驻循环");
    }
}

#[cfg(test)]
mod render_tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use std::cell::Cell;
    use std::rc::Rc;

    // 这里逐项导入，不能 `use gpui_kit::*`：glob 会把 `gpui_kit::test`
    // 这个过程宏带进模块，遮蔽内建 `#[test]`，`#[gpui_kit::test]` 生成的
    // 外层 `#[test]` 会被再次展开成自己，直到栈溢出。
    use gpui_kit::{
        div, px, size, Bounds, Context, IntoElement, Pixels, Render, TestAppContext,
        VisualTestContext, Window,
    };
    use melody_core::appearance::AppearanceSettings;

    use super::{
        BotGroupSection, SidebarMode, SidebarView, WorkbenchNav, WorkbenchSidebarData,
        BOT_ROW_HEIGHT, NAV_ROW_HEIGHT, ROW_GAP,
    };
    use crate::settings::SettingsEntry;
    use crate::shell::SidebarActionHandler;
    use crate::theme_bridge::ShellPalette;

    /// 渲染 Kettu 工作台侧栏的最小宿主。
    ///
    /// `SidebarView` 是 `RenderOnce`，每帧都会被消费重建；宿主只保留「当前导航项」，
    /// 让测试真正走一遍带 `use_keyed_state` 的渲染路径。
    struct SidebarHarness {
        active: WorkbenchNav,
        nav_order: Vec<String>,
        nav_hidden: Vec<String>,
        bot_sections: Vec<BotGroupSection>,
        update_count: usize,
        update_detail: String,
        update_card_dismissed: bool,
    }

    impl SidebarHarness {
        fn new(active: WorkbenchNav) -> Self {
            Self {
                active,
                nav_order: melody_core::config::default_sidebar_nav_order(),
                nav_hidden: Vec::new(),
                bot_sections: vec![BotGroupSection {
                    id: None,
                    name: "未分组".to_string(),
                    collapsed: false,
                    bots: vec!["研究 Bot".to_string()],
                }],
                update_count: 0,
                update_detail: String::new(),
                update_card_dismissed: true,
            }
        }
    }

    impl Render for SidebarHarness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let palette = ShellPalette::new(cx, &AppearanceSettings::default());
            let on_action: SidebarActionHandler = Rc::new(|_, _, _, _| {});
            SidebarView {
                mode: SidebarMode::Workbench,
                collapsed: false,
                active_settings: SettingsEntry::default(),
                plugins: Vec::new(),
                settings_search: None,
                plugin: None,
                workbench: Some(WorkbenchSidebarData {
                    active: self.active,
                    pinned: false,
                    display_name: "林".to_string(),
                    bot_sections: self.bot_sections.clone(),
                    bots_mounted: true,
                    bots_progress: 1.0,
                    bots_expanded: true,
                    projects_mounted: true,
                    projects_progress: 1.0,
                    projects_expanded: true,
                    update_count: self.update_count,
                    update_detail: self.update_detail.clone(),
                    update_card_dismissed: self.update_card_dismissed,
                    usage_badge: None,
                    nav_order: self.nav_order.clone(),
                    nav_hidden: self.nav_hidden.clone(),
                    nav_customize_open: false,
                    toolbar_show_history: true,
                    toolbar_show_pin: true,
                    toolbar_show_search: true,
                    toolbar_show_new_session: false,
                    workbench_tree: div().into_any_element(),
                }),
                motion_enabled: true,
                palette,
                on_action,
                on_back: None,
                on_forward: None,
                drag_state: Rc::new(Cell::new(false)),
            }
        }
    }

    fn row_bounds(cx: &mut VisualTestContext, id: &'static str) -> Bounds<Pixels> {
        cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} 未渲染"))
    }

    #[gpui_kit::test]
    fn workbench_rows_sit_on_the_glide_grid(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (_harness, cx) =
            cx.add_window_view(|_window, _cx| SidebarHarness::new(WorkbenchNav::Overview));
        cx.simulate_resize(size(px(240.), px(720.)));
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        // 滑行填充的几何按这两条常量推导：布局必须落在同一条网格上。
        let new_session = row_bounds(cx, "kettu-nav-new-session");
        let overview = row_bounds(cx, "kettu-nav-overview");
        assert_eq!(new_session.size.height, px(NAV_ROW_HEIGHT));
        assert_eq!(
            overview.origin.y - new_session.origin.y,
            px(NAV_ROW_HEIGHT + ROW_GAP),
            "导航行间距与 nav_fill_rect 的推导不一致"
        );
        assert_eq!(
            row_bounds(cx, "kettu-bot-row-0").size.height,
            px(BOT_ROW_HEIGHT),
            "Bot 子行高与 bot_fill_rect 的推导不一致"
        );

        // 再画一帧：跨帧动效状态（`use_keyed_state`）复用后几何不变，也不得 panic。
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert_eq!(row_bounds(cx, "kettu-nav-overview"), overview);
    }

    #[gpui_kit::test]
    fn workbench_rows_follow_configured_order_and_hidden_entries(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (_harness, cx) = cx.add_window_view(|_window, _cx| SidebarHarness {
            active: WorkbenchNav::Overview,
            nav_order: vec![
                "usage".to_string(),
                "overview".to_string(),
                "artifacts".to_string(),
                "routines".to_string(),
                "marketplace".to_string(),
                "bot".to_string(),
            ],
            nav_hidden: vec!["usage".to_string()],
            ..SidebarHarness::new(WorkbenchNav::Overview)
        });
        cx.simulate_resize(size(px(240.), px(720.)));
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        // 隐藏的用量行不渲染；其余项按配置顺序排在新建会话之后。
        assert!(
            cx.debug_bounds("kettu-nav-usage").is_none(),
            "隐藏的内置导航项不得渲染"
        );
        let new_session = row_bounds(cx, "kettu-nav-new-session");
        let overview = row_bounds(cx, "kettu-nav-overview");
        let artifacts = row_bounds(cx, "kettu-nav-artifacts");
        assert_eq!(
            overview.origin.y - new_session.origin.y,
            px(NAV_ROW_HEIGHT + ROW_GAP)
        );
        assert_eq!(
            artifacts.origin.y - overview.origin.y,
            px(NAV_ROW_HEIGHT + ROW_GAP)
        );
        assert!(row_bounds(cx, "kettu-nav-bot").origin.y > artifacts.origin.y);
    }

    #[gpui_kit::test]
    fn bot_groups_render_headers_counts_and_collapsed_state(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (_harness, cx) = cx.add_window_view(|_window, _cx| SidebarHarness {
            bot_sections: vec![
                BotGroupSection {
                    id: Some("g1".to_string()),
                    name: "研究".to_string(),
                    collapsed: false,
                    bots: vec!["Bot A".to_string()],
                },
                BotGroupSection {
                    id: None,
                    name: "未分组".to_string(),
                    collapsed: false,
                    bots: vec!["Bot B".to_string()],
                },
            ],
            ..SidebarHarness::new(WorkbenchNav::Overview)
        });
        cx.simulate_resize(size(px(240.), px(720.)));
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        let group_row = cx
            .debug_bounds("kettu-bot-group-row-g1")
            .unwrap_or_else(|| panic!("分组标题未渲染"));
        assert_eq!(group_row.size.height, px(BOT_ROW_HEIGHT));
        let bot_a = row_bounds(cx, "kettu-bot-row-1");
        assert_eq!(
            bot_a.origin.y - group_row.origin.y,
            px(BOT_ROW_HEIGHT + ROW_GAP),
            "组内 Bot 行紧贴分组标题并落在滑行网格上"
        );
        let ungrouped = cx
            .debug_bounds("kettu-bot-ungrouped-head")
            .unwrap_or_else(|| panic!("未分组标题未渲染"));
        assert_eq!(
            ungrouped.origin.y - bot_a.origin.y,
            px(BOT_ROW_HEIGHT + ROW_GAP)
        );
        let bot_b = row_bounds(cx, "kettu-bot-row-3");
        assert_eq!(
            bot_b.origin.y - ungrouped.origin.y,
            px(BOT_ROW_HEIGHT + ROW_GAP),
            "未分组 Bot 保持可见并排在分组之后"
        );

        // 折叠分组：组内 Bot 不渲染，未分组 Bot 仍可见且落在新网格上。
        let (_collapsed, cx) = cx.add_window_view(|_window, _cx| SidebarHarness {
            bot_sections: vec![
                BotGroupSection {
                    id: Some("g1".to_string()),
                    name: "研究".to_string(),
                    collapsed: true,
                    bots: vec!["Bot A".to_string()],
                },
                BotGroupSection {
                    id: Some("g2".to_string()),
                    name: "空组".to_string(),
                    collapsed: false,
                    bots: Vec::new(),
                },
                BotGroupSection {
                    id: None,
                    name: "未分组".to_string(),
                    collapsed: false,
                    bots: vec!["Bot B".to_string()],
                },
            ],
            ..SidebarHarness::new(WorkbenchNav::Overview)
        });
        cx.simulate_resize(size(px(240.), px(720.)));
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("kettu-bot-row-0").is_none(),
            "折叠分组里的 Bot 不渲染"
        );
        assert!(
            cx.debug_bounds("kettu-bot-group-empty-g2").is_some(),
            "空分组展示真实空态"
        );
        let bot_b = row_bounds(cx, "kettu-bot-row-4");
        let ungrouped = cx
            .debug_bounds("kettu-bot-ungrouped-head")
            .unwrap_or_else(|| panic!("未分组标题未渲染"));
        assert_eq!(
            bot_b.origin.y - ungrouped.origin.y,
            px(BOT_ROW_HEIGHT + ROW_GAP)
        );
        assert!(cx.debug_bounds("kettu-bot-group-row-g2").is_some());
    }

    #[gpui_kit::test]
    fn empty_bot_section_renders_one_compact_row_with_inline_actions(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (_empty, cx) = cx.add_window_view(|_window, _cx| SidebarHarness {
            bot_sections: Vec::new(),
            ..SidebarHarness::new(WorkbenchNav::Overview)
        });
        cx.simulate_resize(size(px(240.), px(720.)));
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        let empty = cx
            .debug_bounds("kettu-bot-empty")
            .unwrap_or_else(|| panic!("空态行未渲染"));
        assert_eq!(
            empty.size.height,
            px(BOT_ROW_HEIGHT),
            "空态只占一行 Bot 子行高"
        );
        assert!(
            cx.debug_bounds("kettu-bot-actions").is_none(),
            "空态的行内操作替代底部按钮行"
        );
        assert!(cx.debug_bounds("kettu-bot-row-0").is_none());

        let (_filled, cx) =
            cx.add_window_view(|_window, _cx| SidebarHarness::new(WorkbenchNav::Overview));
        cx.simulate_resize(size(px(240.), px(720.)));
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("kettu-bot-empty").is_none(),
            "有 Bot 时不渲染空态行"
        );
        assert!(
            cx.debug_bounds("kettu-bot-actions").is_some(),
            "非空保持底部新增 / 新建分组行"
        );
    }

    #[gpui_kit::test]
    fn update_card_stays_within_sidebar_bounds(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (_harness, cx) = cx.add_window_view(|_window, _cx| SidebarHarness {
            update_count: 1,
            update_detail: "v0.2.0 已可安装".to_string(),
            update_card_dismissed: false,
            ..SidebarHarness::new(WorkbenchNav::Overview)
        });
        cx.simulate_resize(size(px(240.), px(720.)));
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        let sidebar = row_bounds(cx, "melody-kettu-sidebar");
        let card = row_bounds(cx, "kettu-update-card");
        let update_all = row_bounds(cx, "kettu-update-all");

        assert!(
            card.origin.x >= sidebar.origin.x,
            "更新卡左边缘越出侧栏：card={card:?} sidebar={sidebar:?}"
        );
        assert!(
            card.origin.x + card.size.width <= sidebar.origin.x + sidebar.size.width,
            "更新卡右边缘越出侧栏：card={card:?} sidebar={sidebar:?}"
        );
        assert!(
            update_all.origin.x >= card.origin.x
                && update_all.origin.x + update_all.size.width <= card.origin.x + card.size.width,
            "「全部更新」按钮越出更新卡：button={update_all:?} card={card:?}"
        );
        assert!(
            update_all.origin.y >= card.origin.y
                && update_all.origin.y + update_all.size.height <= card.origin.y + card.size.height,
            "「全部更新」按钮越出更新卡：button={update_all:?} card={card:?}"
        );
    }
}
