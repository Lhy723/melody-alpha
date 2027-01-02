//! Kettu 工作台导航对应的原生页面：总览 / 产物 / 定时任务 / 用量 / Bot。
//!
//! 用量页的数字全部来自本地 SQLite 的 `token_usage` 表（经 [`agents_db::TokenUsageRepo`]
//! 聚合），空表时给出明确的中文空状态，不塞假统计。Bot 是「绑定 Agent 与开场
//! 提示词的快捷启动器」：选定 Agent 后在工作台开一个新会话并发送提示词。

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::rc::Rc;
use std::time::UNIX_EPOCH;

use agents_db::{
    date_key, date_key_to_day_start, day_start_ms, DbResult, Session, SessionStatus, TokenFilter,
    TokenSummary, TokenUsageRepo, UsageBucket, Workspace, DAY_MS,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    h_flex,
    input::{Escape, Input, InputState, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenuItem},
    progress::ProgressCircle,
    switch::Switch,
    tab::{Tab, TabBar},
    v_flex, ActiveTheme as _, Disableable as _, Icon, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::config::{DEFAULT_BOT_AGENT_PRESET, MONTHLY_TOKEN_BUDGET_MAX};
use melody_core::routines::{
    format_minute_in_offset, format_timezone_offset, format_utc_minute,
    local_timezone_offset_minutes, Routine, RoutineRunStatus, RoutineRunTrigger, RoutineSchedule,
    RoutineScheduleKind,
};

use crate::motion::{animated_enter, animated_enter_flow, transition_id};
use crate::shell::artifacts_preview::{self, ArtifactPreview, PreviewContent};
use crate::shell::ClickHandler;
use crate::theme_bridge::{
    semantic_palette, surface_elevated, ShellPalette, CAPTION_FONT_SIZE, HEADING_FONT_SIZE,
    SMALL_FONT_SIZE, TITLE_FONT_SIZE, UI_LINE_HEIGHT, WEIGHT_MEDIUM, WEIGHT_NORMAL,
    WEIGHT_SEMIBOLD,
};
use crate::ui::{elevation_card, RADIUS_CARD, RADIUS_LG, RADIUS_MD, RADIUS_SM, RADIUS_XS};

/// Kettu 页面行标签字号（`--text-row` / `--ui-size`）。
const PAGE_ROW_FONT_SIZE: f32 = 13.0;
/// Kettu 页面行标签行高（`--text-row--line-height`）。
const PAGE_ROW_LINE_HEIGHT: f32 = 20.0;
/// Kettu 卡片数值字号（`--text-figure`）。
const PAGE_CARD_VALUE_FONT_SIZE: f32 = 24.0;
/// Kettu 卡片数值行高（`--text-figure--line-height`）。
const PAGE_CARD_VALUE_LINE_HEIGHT: f32 = 30.0;
/// Kettu 页面标题行高（`--line-height-title`）。
const PAGE_TITLE_LINE_HEIGHT: f32 = 1.2;
/// Kettu 小号提示字号（`--text-small`）。
const PAGE_HINT_FONT_SIZE: f32 = SMALL_FONT_SIZE;
/// Kettu 小号提示行高（`--text-hint--line-height`）。
const PAGE_HINT_LINE_HEIGHT: f32 = 18.0;
/// Kettu 说明文字字号（`--text-caption`）。
const PAGE_CAPTION_FONT_SIZE: f32 = CAPTION_FONT_SIZE;
/// Kettu 说明文字行高（`--text-caption--line-height`）。
const PAGE_CAPTION_LINE_HEIGHT: f32 = 16.0;

/// 总览页工作区卡片的展示信息（名称 + 路径）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverviewWorkspace {
    /// 工作区展示名（记录缺失或名称为空时为「未知工作区」）。
    pub name: String,
    /// 工作区根目录（记录缺失或为空时为 `None`）。
    pub path: Option<String>,
}

/// 总览页活跃会话卡片的展示信息（标题 + 工作区 + Agent）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverviewSession {
    /// 会话标题（空标题或记录缺失时为「未命名会话」）。
    pub title: String,
    /// 所属工作区名称（找不到时为「未知工作区」）。
    pub workspace_name: String,
    /// 驱动会话的 Agent 预设 id（记录缺失或为空时为 `None`）。
    pub agent: Option<String>,
}

/// 总览页的真实数据快照（由 `ShellView` 从 `AppState` 组装）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OverviewData {
    /// 已启用插件数。
    pub enabled_plugins: usize,
    /// Agent 目录条目数。
    pub agents: usize,
    /// 上次选中的工作区展示信息（`None` 表示还没有工作区）。
    pub workspace: Option<OverviewWorkspace>,
    /// 上次选中的会话展示信息（`None` 表示当前没有活跃会话）。
    pub session: Option<OverviewSession>,
    /// 跨工作区的会话看板快照。
    pub board: SessionBoardData,
}

/// 工作区 id 对应的展示名；记录缺失或名称为空时如实返回「未知工作区」。
fn workspace_display_name(workspace_id: &str, workspaces: &[Workspace]) -> String {
    workspaces
        .iter()
        .find(|workspace| workspace.id == workspace_id)
        .map(|workspace| workspace.name.trim())
        .filter(|name| !name.is_empty())
        .unwrap_or("未知工作区")
        .to_string()
}

/// 把活动工作区 id 与真实工作区记录解析成总览卡片展示信息。
///
/// 没有工作区 id 时返回 `None`（页面显示「未选择」）；id 存在但记录缺失或
/// 名称为空时如实返回「未知工作区」，不伪造名称与路径。
pub fn resolve_overview_workspace(
    workspace_id: Option<&str>,
    workspaces: &[Workspace],
) -> Option<OverviewWorkspace> {
    let workspace_id = workspace_id?;
    let Some(workspace) = workspaces
        .iter()
        .find(|workspace| workspace.id == workspace_id)
    else {
        return Some(OverviewWorkspace {
            name: "未知工作区".to_string(),
            path: None,
        });
    };
    let name = workspace.name.trim();
    let path = workspace.root_path.trim();
    Some(OverviewWorkspace {
        name: if name.is_empty() {
            "未知工作区".to_string()
        } else {
            name.to_string()
        },
        path: if path.is_empty() {
            None
        } else {
            Some(path.to_string())
        },
    })
}

/// 把活动会话 id 与真实会话 / 工作区记录解析成总览卡片展示信息。
///
/// 没有会话 id 时返回 `None`（页面显示「无」）；id 存在但记录缺失时如实返回
/// 「未命名会话」+「未知工作区」，不伪造标题、工作区与 Agent。
pub fn resolve_overview_session(
    session_id: Option<&str>,
    sessions: &[Session],
    workspaces: &[Workspace],
) -> Option<OverviewSession> {
    let session_id = session_id?;
    let Some(session) = sessions.iter().find(|session| session.id == session_id) else {
        return Some(OverviewSession {
            title: "未命名会话".to_string(),
            workspace_name: "未知工作区".to_string(),
            agent: None,
        });
    };
    let title = session.title.trim();
    let agent = session.agent_id.trim();
    Some(OverviewSession {
        title: if title.is_empty() {
            "未命名会话".to_string()
        } else {
            title.to_string()
        },
        workspace_name: workspace_display_name(&session.workspace_id, workspaces),
        agent: if agent.is_empty() {
            None
        } else {
            Some(agent.to_string())
        },
    })
}

/// 活跃会话卡片的次级说明：所属工作区 + 驱动会话的 Agent 预设。
pub fn overview_session_meta(session: &OverviewSession) -> String {
    match session.agent.as_deref() {
        Some(agent) => format!("工作区 {} · Agent {agent}", session.workspace_name),
        None => format!("工作区 {}", session.workspace_name),
    }
}

/// 会话看板最多展示的会话数。
pub const SESSION_BOARD_MAX_ENTRIES: usize = 50;

/// 会话看板的一行：跨工作区的真实会话。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardSession {
    /// 所属工作区 id。
    pub workspace_id: String,
    /// 所属工作区名称。
    pub workspace_name: String,
    /// 会话 id。
    pub session_id: String,
    /// 会话标题（空标题回退为「未命名会话」）。
    pub title: String,
    /// 驱动会话的 Agent id。
    pub agent_id: String,
    /// 实时状态（优先取工作台内存里的实时状态，缺省回落到落库状态）。
    pub status: SessionStatus,
    /// 创建时间（Unix 毫秒）。
    pub created_at: i64,
    /// 最后活动时间（Unix 毫秒）。
    pub updated_at: i64,
}

/// 会话看板快照（由 `ShellView` 从工作台 SQLite 与实时状态组装）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionBoardData {
    /// 按最近活动倒序的会话（最多 [`SESSION_BOARD_MAX_ENTRIES`] 条）。
    pub sessions: Vec<BoardSession>,
    /// 是否因为条数上限而截断。
    pub truncated: bool,
    /// 读取时刻（用于相对时间展示）。
    pub loaded_at_ms: i64,
    /// 读取失败的原因（`None` 表示读取成功）。
    pub error: Option<String>,
}

/// 会话状态的中文标签。
pub fn session_status_label(status: SessionStatus) -> &'static str {
    match status {
        SessionStatus::Running => "运行中",
        SessionStatus::WaitingApproval => "等待审批",
        SessionStatus::Idle => "空闲",
        SessionStatus::Error => "失败",
    }
}

/// 把工作区、会话与实时状态映射成会话看板。
///
/// 排除委托子会话（`parent_session_id` 非空），按最后活动时间倒序（同值按会话
/// id 倒序），并截断到 `cap`。工作区缺失时如实标注「未知工作区」，不伪造名称。
pub fn map_session_board(
    workspaces: &[Workspace],
    sessions: &[Session],
    live_statuses: &HashMap<String, SessionStatus>,
    cap: usize,
) -> Vec<BoardSession> {
    let names: HashMap<&str, &str> = workspaces
        .iter()
        .map(|workspace| (workspace.id.as_str(), workspace.name.as_str()))
        .collect();
    let mut entries: Vec<BoardSession> = sessions
        .iter()
        .filter(|session| session.parent_session_id.is_none())
        .map(|session| {
            let title = session.title.trim();
            BoardSession {
                workspace_id: session.workspace_id.clone(),
                workspace_name: names
                    .get(session.workspace_id.as_str())
                    .map(|name| (*name).to_string())
                    .unwrap_or_else(|| "未知工作区".to_string()),
                session_id: session.id.clone(),
                title: if title.is_empty() {
                    "未命名会话".to_string()
                } else {
                    title.to_string()
                },
                agent_id: session.agent_id.clone(),
                status: live_statuses
                    .get(&session.id)
                    .copied()
                    .unwrap_or(session.status),
                created_at: session.created_at,
                updated_at: session.updated_at,
            }
        })
        .collect();
    entries.sort_by(|left, right| {
        right
            .updated_at
            .cmp(&left.updated_at)
            .then_with(|| right.session_id.cmp(&left.session_id))
    });
    entries.truncate(cap);
    entries
}

/// 会话看板的排序方式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BoardSort {
    /// 最近活动时间倒序（默认）。
    #[default]
    Recent,
    /// 创建时间倒序。
    Created,
    /// 标题升序（忽略大小写）。
    Title,
}

impl BoardSort {
    /// 全部排序方式（下拉菜单按此顺序展示）。
    pub const ALL: [BoardSort; 3] = [Self::Recent, Self::Created, Self::Title];

    /// 中文标签。
    pub fn label(self) -> &'static str {
        match self {
            Self::Recent => "最近活动",
            Self::Created => "创建时间",
            Self::Title => "标题",
        }
    }

    /// 稳定的元素 id 片段。
    pub fn key(self) -> &'static str {
        match self {
            Self::Recent => "recent",
            Self::Created => "created",
            Self::Title => "title",
        }
    }
}

/// 会话看板的状态筛选。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BoardStatusFilter {
    /// 不按状态过滤。
    #[default]
    All,
    /// 运行中。
    Running,
    /// 等待审批。
    WaitingApproval,
    /// 空闲。
    Idle,
    /// 错误。
    Error,
}

impl BoardStatusFilter {
    /// 全部筛选选项（状态筛选条按此顺序展示）。
    pub const ALL: [BoardStatusFilter; 5] = [
        Self::All,
        Self::Running,
        Self::WaitingApproval,
        Self::Idle,
        Self::Error,
    ];

    /// 中文标签（与任务卡的筛选条文案一致）。
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Running => "运行中",
            Self::WaitingApproval => "等待审批",
            Self::Idle => "空闲",
            Self::Error => "错误",
        }
    }

    /// 稳定的元素 id 片段。
    pub fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Running => "running",
            Self::WaitingApproval => "waiting",
            Self::Idle => "idle",
            Self::Error => "error",
        }
    }

    /// 会话状态是否落在该筛选内。
    pub fn matches(self, status: SessionStatus) -> bool {
        match self {
            Self::All => true,
            Self::Running => status == SessionStatus::Running,
            Self::WaitingApproval => status == SessionStatus::WaitingApproval,
            Self::Idle => status == SessionStatus::Idle,
            Self::Error => status == SessionStatus::Error,
        }
    }
}

/// 看板快照里的真实状态计数（用于筛选条徽标）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BoardStatusCounts {
    /// 全部会话数。
    pub total: usize,
    /// 运行中。
    pub running: usize,
    /// 等待审批。
    pub waiting_approval: usize,
    /// 空闲。
    pub idle: usize,
    /// 错误。
    pub error: usize,
}

impl BoardStatusCounts {
    /// 指定筛选对应的数量。
    pub fn count(&self, filter: BoardStatusFilter) -> usize {
        match filter {
            BoardStatusFilter::All => self.total,
            BoardStatusFilter::Running => self.running,
            BoardStatusFilter::WaitingApproval => self.waiting_approval,
            BoardStatusFilter::Idle => self.idle,
            BoardStatusFilter::Error => self.error,
        }
    }
}

/// 统计看板快照里每个状态的会话数（基于完整快照，不受当前筛选影响）。
pub fn board_status_counts(sessions: &[BoardSession]) -> BoardStatusCounts {
    let mut counts = BoardStatusCounts {
        total: sessions.len(),
        ..BoardStatusCounts::default()
    };
    for entry in sessions {
        match entry.status {
            SessionStatus::Running => counts.running += 1,
            SessionStatus::WaitingApproval => counts.waiting_approval += 1,
            SessionStatus::Idle => counts.idle += 1,
            SessionStatus::Error => counts.error += 1,
        }
    }
    counts
}

/// 会话看板当前的搜索 / 筛选 / 排序条件。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BoardViewState {
    /// 搜索词（匹配标题、工作区名或 Agent id，忽略大小写）。
    pub query: String,
    /// 状态筛选。
    pub status: BoardStatusFilter,
    /// 排序方式。
    pub sort: BoardSort,
    /// 工作区筛选（`None` 表示全部工作区）。
    pub workspace_id: Option<String>,
}

impl BoardViewState {
    /// 是否处于默认视图（无搜索词、全部状态、全部工作区、最近活动排序）。
    pub fn is_default(&self) -> bool {
        self.query.trim().is_empty()
            && self.status == BoardStatusFilter::All
            && self.sort == BoardSort::Recent
            && self.workspace_id.is_none()
    }

    /// 是否有过滤条件（不含排序）命中当前视图。
    pub fn has_active_filters(&self) -> bool {
        !self.query.trim().is_empty()
            || self.status != BoardStatusFilter::All
            || self.workspace_id.is_some()
    }

    /// 过滤 / 排序切换的动效键（不含搜索词，避免每次键入都重播入场）。
    pub fn motion_key(&self) -> String {
        format!(
            "{}:{}:{}",
            self.status.key(),
            self.sort.key(),
            self.workspace_id.as_deref().unwrap_or("all")
        )
    }
}

/// 看板条目是否匹配搜索词（标题 / 工作区名 / Agent id，忽略大小写与首尾空白）。
pub fn board_session_matches_query(entry: &BoardSession, query: &str) -> bool {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return true;
    }
    entry.title.to_lowercase().contains(&needle)
        || entry.workspace_name.to_lowercase().contains(&needle)
        || entry.agent_id.to_lowercase().contains(&needle)
}

/// 按搜索词、状态与工作区过滤并排序看板条目。
///
/// 排序只在过滤结果内进行；同值用会话 id 倒序兜底，保证顺序稳定。
pub fn filter_board_sessions<'a>(
    sessions: &'a [BoardSession],
    view: &BoardViewState,
) -> Vec<&'a BoardSession> {
    let mut entries: Vec<&BoardSession> = sessions
        .iter()
        .filter(|entry| view.status.matches(entry.status))
        .filter(|entry| {
            view.workspace_id
                .as_deref()
                .is_none_or(|workspace_id| entry.workspace_id == workspace_id)
        })
        .filter(|entry| board_session_matches_query(entry, &view.query))
        .collect();
    entries.sort_by(|left, right| match view.sort {
        BoardSort::Recent => right
            .updated_at
            .cmp(&left.updated_at)
            .then_with(|| right.session_id.cmp(&left.session_id)),
        BoardSort::Created => right
            .created_at
            .cmp(&left.created_at)
            .then_with(|| right.session_id.cmp(&left.session_id)),
        BoardSort::Title => left
            .title
            .to_lowercase()
            .cmp(&right.title.to_lowercase())
            .then_with(|| right.updated_at.cmp(&left.updated_at))
            .then_with(|| right.session_id.cmp(&left.session_id)),
    });
    entries
}

/// 从看板快照里提取去重后的工作区选项 `(workspace_id, workspace_name)`，按名称排序。
pub fn board_workspace_options(sessions: &[BoardSession]) -> Vec<(String, String)> {
    let mut options: Vec<(String, String)> = Vec::new();
    for entry in sessions {
        if !options
            .iter()
            .any(|(workspace_id, _)| workspace_id == &entry.workspace_id)
        {
            options.push((entry.workspace_id.clone(), entry.workspace_name.clone()));
        }
    }
    options.sort_by(|left, right| {
        left.1
            .to_lowercase()
            .cmp(&right.1.to_lowercase())
            .then_with(|| left.0.cmp(&right.0))
    });
    options
}

/// 榜单最多展示的条目数。
const USAGE_TOP_ENTRIES: usize = 5;

/// 一组 token 计数与来源记录数。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TokenTotals {
    /// 输入 token。
    pub input: i64,
    /// 输出 token。
    pub output: i64,
    /// 缓存读取 token。
    pub cache_read: i64,
    /// 缓存写入 token。
    pub cache_write: i64,
    /// 参与统计的用量记录条数。
    pub records: i64,
}

impl TokenTotals {
    /// 从仓储的汇总结构映射过来。
    fn from_summary(summary: &TokenSummary) -> Self {
        Self {
            input: summary.input_tokens,
            output: summary.output_tokens,
            cache_read: summary.cache_read,
            cache_write: summary.cache_write,
            records: summary.records,
        }
    }

    /// 合计：输入 + 输出 + 缓存读 + 缓存写。
    pub fn total(&self) -> i64 {
        self.input + self.output + self.cache_read + self.cache_write
    }

    /// 是否没有任何真实记录（不把「有记录但全为零」当成空表）。
    pub fn is_empty(&self) -> bool {
        self.records == 0 && self.total() == 0
    }
}

/// 用量榜单的一行（按 Agent 或按模型分组）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageEntry {
    /// 分组名（Agent id / 模型名）；原值为空时是「未知 Agent」/「未知模型」。
    pub label: String,
    /// 该组的汇总。
    pub totals: TokenTotals,
}

/// 柱状图展示的天数（含今天）。
pub const USAGE_DAILY_DAYS: usize = 7;

/// 用量页 7 日柱状图的一天（UTC 日桶）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageDay {
    /// UTC 日期 `YYYY-MM-DD`（与 `token_usage.date` 日桶一致）。
    pub date: String,
    /// 该日的汇总；没有记录的日子为零，仍占一格真实日期。
    pub totals: TokenTotals,
}

/// 用量页的真实数据快照（由 `ShellView` 从本地 `token_usage` 表组装）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageData {
    /// 全库累计。
    pub all_time: TokenTotals,
    /// 今天（`token_usage.date` 的 UTC 日桶）。
    pub today: TokenTotals,
    /// 最近 7 天（含今天，同样按日桶闭区间）。
    pub last_7_days: TokenTotals,
    /// 最近 7 天逐日（老 → 新，含今天；没有记录的日子补零，仍保留真实日期）。
    pub daily: Vec<UsageDay>,
    /// 本月（UTC 自然月）截至今天的合计，用于月度预算进度环。
    pub month_to_date: TokenTotals,
    /// 本月对应的 UTC 月份 `YYYY-MM`（空串表示还没读到快照）。
    pub month_key: String,
    /// 最近 7 天的 Agent 榜单（按 token 合计降序，最多 [`USAGE_TOP_ENTRIES`] 条）。
    pub top_agents: Vec<UsageEntry>,
    /// 最近 7 天的模型榜单（同上）。
    pub top_models: Vec<UsageEntry>,
    /// 读取本地用量库失败的原因（`None` 表示读取成功）。
    pub error: Option<String>,
}

impl UsageData {
    /// 从仓储的聚合结果组装页面快照。
    pub fn from_usage(
        all_time: &TokenSummary,
        today: &TokenSummary,
        last_7_days: &TokenSummary,
        agents: Vec<UsageBucket>,
        models: Vec<UsageBucket>,
    ) -> Self {
        Self {
            all_time: TokenTotals::from_summary(all_time),
            today: TokenTotals::from_summary(today),
            last_7_days: TokenTotals::from_summary(last_7_days),
            top_agents: top_entries(agents, "未知 Agent"),
            top_models: top_entries(models, "未知模型"),
            ..Self::default()
        }
    }

    /// 本地表为空（或还没读到任何记录）：页面显示空状态。
    pub fn is_empty(&self) -> bool {
        self.error.is_none() && self.all_time.is_empty()
    }
}

/// 把时刻归到所在 UTC 自然月 1 日 00:00（与 `token_usage.date` 的日桶语义一致）。
pub fn month_start_ms(now_ms: i64) -> i64 {
    let today_start = day_start_ms(now_ms);
    let key = date_key(today_start);
    let month_start_key = format!("{}-01", key.get(..7).unwrap_or_default());
    date_key_to_day_start(&month_start_key).unwrap_or(today_start)
}

/// 把 `TokenUsageRepo::summary_by_day` 的按日桶映射成连续 `days` 天（老 → 新，含今天）。
///
/// 仓储只返回有记录的日子；这里按真实日期补齐缺失的格子（零用量），所以柱状图
/// 的 X 轴永远是连续的 7 个真实日期，不会因为某天没有记录而错位。
pub fn map_daily_buckets(
    buckets: Vec<UsageBucket>,
    today_start_ms: i64,
    days: usize,
) -> Vec<UsageDay> {
    let mut by_key: HashMap<String, TokenTotals> = buckets
        .into_iter()
        .map(|bucket| (bucket.key, TokenTotals::from_summary(&bucket.summary)))
        .collect();
    let days = days.max(1);
    let first_day = today_start_ms - (days as i64 - 1) * DAY_MS;
    (0..days)
        .map(|offset| {
            let date = date_key(first_day + offset as i64 * DAY_MS);
            let totals = by_key.remove(&date).unwrap_or_default();
            UsageDay { date, totals }
        })
        .collect()
}

/// 把分组聚合转成榜单：丢掉零 token 的组，按合计降序（同值按名称稳定排序）。
fn top_entries(buckets: Vec<UsageBucket>, unknown_label: &str) -> Vec<UsageEntry> {
    let mut entries: Vec<UsageEntry> = buckets
        .into_iter()
        .filter(|bucket| {
            bucket.summary.input_tokens
                + bucket.summary.output_tokens
                + bucket.summary.cache_read
                + bucket.summary.cache_write
                > 0
        })
        .map(|bucket| {
            let key = bucket.key.trim();
            UsageEntry {
                label: if key.is_empty() {
                    unknown_label.to_string()
                } else {
                    key.to_string()
                },
                totals: TokenTotals::from_summary(&bucket.summary),
            }
        })
        .collect();
    entries.sort_by(|a, b| {
        b.totals
            .total()
            .cmp(&a.totals.total())
            .then_with(|| a.label.cmp(&b.label))
    });
    entries.truncate(USAGE_TOP_ENTRIES);
    entries
}

/// 从本地 `token_usage` 表读出用量页快照。
///
/// 日窗口与表里的日桶语义一致（[`DAY_MS`] 的 UTC 日桶，闭区间），因此「今天」
/// 「最近 7 天」不会因为本地时区偏移漏算或重复统计。
pub fn load_usage_snapshot(repo: &TokenUsageRepo, now_ms: i64) -> DbResult<UsageData> {
    let today_start = day_start_ms(now_ms);
    let week_start = today_start - (USAGE_DAILY_DAYS as i64 - 1) * DAY_MS;
    let month_start = month_start_ms(now_ms);
    let today_filter = TokenFilter {
        from_ms: Some(today_start),
        to_ms: Some(now_ms),
        ..TokenFilter::default()
    };
    let week_filter = TokenFilter {
        from_ms: Some(week_start),
        to_ms: Some(now_ms),
        ..TokenFilter::default()
    };
    let month_filter = TokenFilter {
        from_ms: Some(month_start),
        to_ms: Some(now_ms),
        ..TokenFilter::default()
    };

    let mut data = UsageData::from_usage(
        &repo.summary()?,
        &repo.summary_filtered(&today_filter)?,
        &repo.summary_filtered(&week_filter)?,
        repo.summary_by_agent_filtered(&week_filter)?,
        repo.summary_by_model_filtered(&week_filter)?,
    );
    data.month_to_date = TokenTotals::from_summary(&repo.summary_filtered(&month_filter)?);
    data.month_key = date_key(today_start)
        .get(..7)
        .unwrap_or_default()
        .to_string();
    data.daily = map_daily_buckets(
        repo.summary_by_day(week_start, today_start)?,
        today_start,
        USAGE_DAILY_DAYS,
    );
    Ok(data)
}

/// 月度预算的进度等级（进度环配色与文案用）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetLevel {
    /// 用量低于预算的 75%。
    Normal,
    /// 用量达到预算的 75% 但未超出。
    Warning,
    /// 用量达到或超出预算。
    Over,
}

/// 月度预算用量百分比（不封顶，方便文案提示已超出）；未设置或预算非正数返回 `None`。
pub fn budget_percent(used: i64, budget: Option<i64>) -> Option<f64> {
    let budget = budget.filter(|value| *value > 0)?;
    let used = used.max(0) as f64;
    Some(used / budget as f64 * 100.0)
}

/// 进度环的填充值（0..=100）；未设置预算返回 `None`。
pub fn budget_ring_value(used: i64, budget: Option<i64>) -> Option<f32> {
    budget_percent(used, budget).map(|percent| percent.clamp(0.0, 100.0) as f32)
}

/// 预算等级；未设置预算返回 `None`。
pub fn budget_level(used: i64, budget: Option<i64>) -> Option<BudgetLevel> {
    let percent = budget_percent(used, budget)?;
    Some(if percent >= 100.0 {
        BudgetLevel::Over
    } else if percent >= 75.0 {
        BudgetLevel::Warning
    } else {
        BudgetLevel::Normal
    })
}

/// 进度环中央的百分比文字：四舍五入到整数；未设置预算时是「—」。
pub fn budget_percent_label(used: i64, budget: Option<i64>) -> String {
    match budget_percent(used, budget) {
        Some(percent) => format!("{}%", percent.round() as i64),
        None => "—".to_string(),
    }
}

/// 预算卡片的说明文案：本月已用 / 预算 / 剩余，超出时如实写明超出量。
pub fn budget_summary_text(used: i64, budget: i64) -> String {
    if budget <= 0 {
        return "未设置月度预算".to_string();
    }
    let used = used.max(0);
    let percent = used as f64 / budget as f64 * 100.0;
    if used > budget {
        format!(
            "已超出 {}（{}%）· {} / {}",
            format_tokens(used - budget),
            percent.round() as i64,
            format_tokens(used),
            format_tokens(budget)
        )
    } else {
        format!(
            "已用 {} / {}（{}%）· 剩余 {}",
            format_tokens(used),
            format_tokens(budget),
            percent.round() as i64,
            format_tokens(budget - used)
        )
    }
}

/// 解析预算输入框文本：留空表示清除预算；其余必须是正整数（允许 `,` / `_` / 空格分隔）。
pub fn parse_monthly_budget_input(text: &str) -> Result<Option<i64>, &'static str> {
    let cleaned: String = text
        .chars()
        .filter(|ch| !matches!(ch, ',' | '_' | ' ' | '\t'))
        .collect();
    if cleaned.is_empty() {
        return Ok(None);
    }
    let Ok(value) = cleaned.parse::<i64>() else {
        return Err("请输入正整数 token 数（例如 5000000）；留空表示清除预算");
    };
    if value <= 0 {
        return Err("月度预算必须大于 0；留空表示清除预算");
    }
    if value > MONTHLY_TOKEN_BUDGET_MAX {
        return Err("月度预算超出上限（最多 1 万亿 token）");
    }
    Ok(Some(value))
}

/// Bot 页的删除回调（额外携带 Bot 名称）。
pub type BotRemoveHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App, String)>;
/// 选择某个 Bot 的 Agent 预设（额外携带 Bot 名称与预设 id）。
pub type BotPresetHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App, String, String)>;
/// 用某个 Bot 的配置开始会话（额外携带 Bot 名称）。
pub type BotLaunchHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App, String)>;

/// Bot 页的一行：名称 + 该 Bot 绑定的 Agent 预设 + 开场提示词。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotEntry {
    /// Bot 名称（与侧栏 Bot 分组共用同一份列表）。
    pub name: String,
    /// 启动会话时使用的 Agent 预设 id。
    pub agent_preset: String,
    /// 开始会话时自动发送的开场提示词（空串表示只开新会话）。
    pub starter_prompt: String,
}

/// Bot 页可选的 Agent 预设。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentPresetChoice {
    /// 预设 id（写进 Composer 的 `composer_agent_id`）。
    pub id: String,
    /// 展示名。
    pub label: String,
}

/// Bot 页所需的交互回调。
pub struct BotPageActions {
    /// 新增 Bot。
    pub on_add: ClickHandler,
    /// 删除指定 Bot。
    pub on_remove: BotRemoveHandler,
    /// 选择某个 Bot 的 Agent 预设。
    pub on_select_preset: BotPresetHandler,
    /// 用某个 Bot 的配置开始会话。
    pub on_launch: BotLaunchHandler,
    /// 返回工作台。
    pub on_workbench: ClickHandler,
}

/// 各页面共用的底部入口。
pub struct PageActions {
    /// 新建会话。
    pub on_new_session: ClickHandler,
    /// 返回工作台。
    pub on_workbench: ClickHandler,
}

/// 页面骨架：标题 + 副标题 + 可选右侧徽标 + 可滚动正文。
#[allow(clippy::too_many_arguments)]
fn page_frame(
    key: &'static str,
    title: &str,
    subtitle: &str,
    badge: Option<String>,
    palette: &ShellPalette,
    _selection: Hsla,
    motion_enabled: bool,
    body: AnyElement,
) -> AnyElement {
    let content = v_flex()
        .id(ElementId::Name(SharedString::from(format!(
            "kettu-page-{key}"
        ))))
        .size_full()
        .overflow_y_scroll()
        .px(px(28.))
        .py(px(24.))
        .gap(px(20.))
        .child(
            v_flex()
                .w_full()
                .gap(px(4.))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .text_size(px(TITLE_FONT_SIZE))
                                .line_height(px(TITLE_FONT_SIZE * PAGE_TITLE_LINE_HEIGHT))
                                .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                                .child(title.to_string()),
                        )
                        .when_some(badge, |this, badge| {
                            this.child(
                                div()
                                    .px(px(8.))
                                    .py(px(2.))
                                    .rounded_full()
                                    .bg(palette.muted_text.alpha(0.12))
                                    .text_size(px(PAGE_CAPTION_FONT_SIZE))
                                    .line_height(px(PAGE_CAPTION_LINE_HEIGHT))
                                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                                    .text_color(palette.muted_text)
                                    .child(badge),
                            )
                        }),
                )
                .child(
                    div()
                        .text_size(px(PAGE_HINT_FONT_SIZE))
                        .line_height(px(PAGE_HINT_LINE_HEIGHT))
                        .text_color(palette.muted_text)
                        .child(subtitle.to_string()),
                ),
        )
        .child(body);

    animated_enter(
        transition_id("kettu-page", key, 0),
        motion_enabled,
        content.into_any_element(),
    )
}

/// 带真实数据的概览卡片（对齐 Kettu `overview.css` / `artifacts.css` `--card` + `--card-shadow`）。
fn stat_card(
    title: &str,
    value: &str,
    hint: &str,
    palette: &ShellPalette,
    is_dark: bool,
    _selection: Hsla,
) -> AnyElement {
    let hover_border = palette.muted_text.alpha(0.28);
    v_flex()
        .id(SharedString::from(format!("stat-card-{title}")))
        .flex_1()
        .min_w(px(150.))
        .gap(px(6.))
        .p(px(14.))
        .rounded(px(RADIUS_LG))
        .bg(palette.card_bg)
        .border_1()
        .border_color(palette.card_border)
        .shadow(vec![palette.card_shadow.clone()])
        .hover(move |s| s.border_color(hover_border).shadow(elevation_card(is_dark)))
        .child(
            div()
                .text_size(px(PAGE_HINT_FONT_SIZE))
                .line_height(px(PAGE_HINT_LINE_HEIGHT))
                .font_weight(FontWeight(WEIGHT_MEDIUM))
                .text_color(palette.muted_text)
                .child(title.to_string()),
        )
        .child(
            div()
                .truncate()
                .text_size(px(PAGE_CARD_VALUE_FONT_SIZE))
                .line_height(px(PAGE_CARD_VALUE_LINE_HEIGHT))
                .font_weight(FontWeight(WEIGHT_MEDIUM))
                .child(value.to_string()),
        )
        .child(
            div()
                .truncate()
                .text_size(px(PAGE_HINT_FONT_SIZE))
                .line_height(px(PAGE_HINT_LINE_HEIGHT))
                .text_color(palette.muted_text)
                .child(hint.to_string()),
        )
        .into_any_element()
}

/// 空状态里的可选主操作（例如 Bot 页的「新增 Bot」）。
struct EmptyPrimaryAction {
    label: &'static str,
    icon: IconName,
    on_click: ClickHandler,
}

/// 统一空状态：图标 + 标题 + 说明 + 可选主操作 + 返回工作台。
fn empty_state(
    icon: IconName,
    title: &str,
    body: &str,
    primary: Option<EmptyPrimaryAction>,
    on_workbench: ClickHandler,
    palette: &ShellPalette,
) -> AnyElement {
    v_flex()
        .w_full()
        .flex_1()
        .items_center()
        .justify_center()
        .gap(px(10.))
        .child(Icon::new(icon).size_8().text_color(palette.muted_text))
        .child(
            div()
                .text_size(px(HEADING_FONT_SIZE))
                .line_height(px(HEADING_FONT_SIZE * UI_LINE_HEIGHT))
                .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                .child(title.to_string()),
        )
        .child(
            div()
                .text_size(px(PAGE_HINT_FONT_SIZE))
                .line_height(px(PAGE_HINT_LINE_HEIGHT))
                .text_color(palette.muted_text)
                .text_center()
                .max_w(px(360.))
                .child(body.to_string()),
        )
        .when_some(primary, |this, action| {
            let on_click = action.on_click;
            this.child(
                Button::new("kettu-page-primary-action")
                    .primary()
                    .small()
                    .label(action.label)
                    .icon(Icon::new(action.icon).size_4())
                    .on_click(move |event, window, cx| on_click(event, window, cx)),
            )
        })
        .child(
            Button::new("kettu-page-open-workbench")
                .ghost()
                .small()
                .label("打开工作台")
                .icon(Icon::new(IconName::ArrowUpRight).size_4())
                .on_click(move |event, window, cx| on_workbench(event, window, cx)),
        )
        .into_any_element()
}

/// 会话看板点击「切换 / 继续」的回调（额外携带工作区 id 与会话 id）。
pub type BoardResumeHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App, String, String)>;

/// 会话看板状态筛选切换回调。
pub type BoardStatusFilterHandler =
    Rc<dyn Fn(&ClickEvent, &mut Window, &mut App, BoardStatusFilter)>;

/// 会话看板排序选择回调。
pub type BoardSortHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App, BoardSort)>;

/// 会话看板工作区筛选回调（`None` 表示全部工作区）。
pub type BoardWorkspaceHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App, Option<String>)>;

/// 总览页（总览）：把宿主真实持有的工作台与扩展状态汇成一屏。
#[derive(IntoElement)]
pub struct OverviewPage {
    pub data: OverviewData,
    pub actions: PageActions,
    /// 重新读取工作台会话与实时状态。
    pub on_refresh_board: ClickHandler,
    /// 在工作台切换并继续某个会话。
    pub on_resume_session: BoardResumeHandler,
    /// 看板搜索框（实体由壳层持有，跨重绘保留输入）。
    pub board_search: Entity<InputState>,
    /// 看板当前的搜索 / 筛选 / 排序条件。
    pub board_view: BoardViewState,
    /// 切换状态筛选。
    pub on_board_status_filter: BoardStatusFilterHandler,
    /// 切换排序方式。
    pub on_board_sort: BoardSortHandler,
    /// 切换工作区筛选。
    pub on_board_workspace: BoardWorkspaceHandler,
    /// 清除全部筛选条件。
    pub on_board_clear_filters: ClickHandler,
    pub palette: ShellPalette,
    pub motion_enabled: bool,
}

impl RenderOnce for OverviewPage {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = self.palette.clone();
        let is_dark = cx.theme().mode.is_dark();
        let selection = cx.theme().sidebar_accent;
        let workspace_value = self
            .data
            .workspace
            .as_ref()
            .map(|workspace| workspace.name.clone())
            .unwrap_or_else(|| "未选择".to_string());
        let workspace_hint = match &self.data.workspace {
            Some(workspace) => workspace
                .path
                .clone()
                .unwrap_or_else(|| "路径未知".to_string()),
            None => "当前上下文目录".to_string(),
        };
        let session_value = self
            .data
            .session
            .as_ref()
            .map(|session| session.title.clone())
            .unwrap_or_else(|| "无".to_string());
        let session_hint = match &self.data.session {
            Some(session) => overview_session_meta(session),
            None => "工作台 SQLite 中记录的会话".to_string(),
        };
        let cards = v_flex()
            .w_full()
            .gap(px(14.))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(10.))
                    .child(stat_card(
                        "工作区",
                        &workspace_value,
                        &workspace_hint,
                        &palette,
                        is_dark,
                        selection,
                    ))
                    .child(stat_card(
                        "活跃会话",
                        &session_value,
                        &session_hint,
                        &palette,
                        is_dark,
                        selection,
                    )),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap(px(10.))
                    .child(stat_card(
                        "已启用插件",
                        &self.data.enabled_plugins.to_string(),
                        "来自插件中心",
                        &palette,
                        is_dark,
                        selection,
                    ))
                    .child(stat_card(
                        "可用 Agent",
                        &self.data.agents.to_string(),
                        "内置与自定义 ACP Agent",
                        &palette,
                        is_dark,
                        selection,
                    )),
            );
        let new_session = self.actions.on_new_session.clone();
        let workbench = self.actions.on_workbench.clone();
        let actions = h_flex()
            .w_full()
            .gap(px(8.))
            .child(
                Button::new("kettu-overview-new-session")
                    .primary()
                    .small()
                    .label("新建会话")
                    .icon(Icon::new(IconName::SquarePen).size_4())
                    .on_click(move |event, window, cx| new_session(event, window, cx)),
            )
            .child(
                Button::new("kettu-overview-workbench")
                    .ghost()
                    .small()
                    .label("进入工作台")
                    .icon(Icon::new(IconName::FolderGit2).size_4())
                    .on_click(move |event, window, cx| workbench(event, window, cx)),
            );
        let board = session_board_section(
            &self.data.board,
            &self.board_search,
            &self.board_view,
            &self.actions,
            &self.on_refresh_board,
            &self.on_resume_session,
            &self.on_board_status_filter,
            &self.on_board_sort,
            &self.on_board_workspace,
            &self.on_board_clear_filters,
            &palette,
            selection,
            self.motion_enabled,
            cx,
        );
        page_frame(
            "overview",
            "总览",
            "本机工作台与扩展的运行状态",
            None,
            &palette,
            selection,
            self.motion_enabled,
            v_flex()
                .w_full()
                .gap(px(18.))
                .child(cards)
                .child(actions)
                .child(board)
                .into_any_element(),
        )
    }
}

/// 会话看板区块：跨工作区列出真实会话、实时状态、工作区与最近活动时间。
///
/// 支持按标题 / 工作区 / Agent 搜索、按真实状态计数筛选、按最近活动 / 创建时间 / 标题
/// 排序，以及按工作区筛选。搜索与筛选只作用于已读取的快照，截断时如实说明。
#[allow(clippy::too_many_arguments)]
fn session_board_section(
    board: &SessionBoardData,
    board_search: &Entity<InputState>,
    view: &BoardViewState,
    actions: &PageActions,
    on_refresh: &ClickHandler,
    on_resume: &BoardResumeHandler,
    on_status_filter: &BoardStatusFilterHandler,
    on_sort: &BoardSortHandler,
    on_workspace: &BoardWorkspaceHandler,
    on_clear_filters: &ClickHandler,
    palette: &ShellPalette,
    _selection: Hsla,
    motion_enabled: bool,
    cx: &App,
) -> AnyElement {
    let on_refresh = on_refresh.clone();
    let refresh_button = Button::new("kettu-board-refresh")
        .ghost()
        .small()
        .label("刷新")
        .icon(Icon::new(IconName::RefreshCw).size_4())
        .tooltip("重新读取工作台会话与实时状态")
        .on_click(move |event, window, cx| on_refresh(event, window, cx));

    let counts = board_status_counts(&board.sessions);
    let filtered = filter_board_sessions(&board.sessions, view);
    let has_sessions = board.error.is_none() && !board.sessions.is_empty();
    let badge = if !has_sessions {
        None
    } else if view.has_active_filters() {
        Some(format!("{} / {} 个会话", filtered.len(), counts.total))
    } else {
        Some(format!("{} 个会话", counts.total))
    };

    let mut section = v_flex().w_full().gap(px(10.)).child(
        h_flex()
            .w_full()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(HEADING_FONT_SIZE))
                    .line_height(px(HEADING_FONT_SIZE * UI_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                    .child("会话看板"),
            )
            .when_some(badge, |this, badge| {
                this.child(
                    div()
                        .px(px(8.))
                        .py(px(2.))
                        .rounded_full()
                        .bg(palette.muted_text.alpha(0.12))
                        .text_size(px(PAGE_CAPTION_FONT_SIZE))
                        .line_height(px(PAGE_CAPTION_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_MEDIUM))
                        .text_color(palette.muted_text)
                        .child(badge),
                )
            })
            .child(div().flex_1())
            .child(refresh_button),
    );

    if let Some(error) = board.error.as_deref() {
        section = section.child(
            v_flex()
                .w_full()
                .gap(px(6.))
                .p(px(14.))
                .rounded(px(RADIUS_MD))
                .border_1()
                .border_color(palette.muted_text.alpha(0.14))
                .child(
                    div()
                        .text_size(px(PAGE_ROW_FONT_SIZE))
                        .line_height(px(PAGE_ROW_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                        .child("无法读取会话看板"),
                )
                .child(
                    div()
                        .text_size(px(PAGE_HINT_FONT_SIZE))
                        .line_height(px(PAGE_HINT_LINE_HEIGHT))
                        .text_color(palette.muted_text)
                        .child(error.to_string()),
                ),
        );
        return section.into_any_element();
    }

    if board.sessions.is_empty() {
        let on_new = actions.on_new_session.clone();
        section = section.child(
            v_flex()
                .w_full()
                .items_center()
                .gap(px(8.))
                .p(px(22.))
                .rounded(px(RADIUS_MD))
                .border_1()
                .border_color(palette.muted_text.alpha(0.14))
                .child(
                    Icon::new(IconName::LayoutDashboard)
                        .size_6()
                        .text_color(palette.muted_text),
                )
                .child(
                    div()
                        .text_size(px(PAGE_ROW_FONT_SIZE))
                        .line_height(px(PAGE_ROW_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                        .child("还没有会话"),
                )
                .child(
                    div()
                        .text_size(px(PAGE_HINT_FONT_SIZE))
                        .line_height(px(PAGE_HINT_LINE_HEIGHT))
                        .text_color(palette.muted_text)
                        .text_center()
                        .max_w(px(380.))
                        .child(
                            "在工作台新建会话后，这里会按最近活动列出跨工作区的会话与实时状态。",
                        ),
                )
                .child(
                    Button::new("kettu-board-new-session")
                        .primary()
                        .small()
                        .label("新建会话")
                        .icon(Icon::new(IconName::SquarePen).size_4())
                        .on_click(move |event, window, cx| on_new(event, window, cx)),
                ),
        );
        return section.into_any_element();
    }

    let escape_search = board_search.clone();
    let search = div()
        .flex_1()
        .min_w(px(200.))
        .on_action(move |_: &Escape, window, cx| {
            escape_search.update(cx, |input, cx| input.clean(window, cx));
        })
        .child(
            Input::new(board_search)
                .small()
                .cleanable(true)
                .prefix(Icon::new(IconName::Search).size_4()),
        );

    let current_sort = view.sort;
    let on_select_sort = on_sort.clone();
    let sort_button = Button::new("kettu-board-sort")
        .ghost()
        .small()
        .label(format!("排序：{}", current_sort.label()))
        .icon(Icon::new(IconName::ArrowUpDown).size_4())
        .dropdown_caret(true)
        .dropdown_menu(move |menu, _, _| {
            BoardSort::ALL.iter().fold(menu, |menu, choice| {
                let on_select = on_select_sort.clone();
                let sort = *choice;
                menu.item(
                    PopupMenuItem::new(sort.label())
                        .checked(sort == current_sort)
                        .on_click(move |event, window, cx| {
                            on_select(event, window, cx, sort);
                        }),
                )
            })
        });

    let workspace_options = board_workspace_options(&board.sessions);
    let current_workspace = view.workspace_id.clone();
    let workspace_label = match current_workspace.as_deref() {
        None => "全部".to_string(),
        Some(id) => workspace_options
            .iter()
            .find(|(candidate, _)| candidate == id)
            .map(|(_, name)| name.clone())
            .unwrap_or_else(|| id.to_string()),
    };
    let on_select_workspace = on_workspace.clone();
    let current_workspace_for_menu = current_workspace.clone();
    let workspace_button = Button::new("kettu-board-workspace")
        .ghost()
        .small()
        .label(format!("工作区：{workspace_label}"))
        .icon(Icon::new(IconName::FolderGit2).size_4())
        .dropdown_caret(true)
        .dropdown_menu(move |menu, _, _| {
            let on_select_all = on_select_workspace.clone();
            let menu = menu.item(
                PopupMenuItem::new("全部工作区")
                    .checked(current_workspace_for_menu.is_none())
                    .on_click(move |event, window, cx| {
                        on_select_all(event, window, cx, None);
                    }),
            );
            workspace_options
                .iter()
                .fold(menu, |menu, (workspace_id, name)| {
                    let on_select = on_select_workspace.clone();
                    let selected =
                        current_workspace_for_menu.as_deref() == Some(workspace_id.as_str());
                    let target = workspace_id.clone();
                    let label = name.clone();
                    menu.item(PopupMenuItem::new(label).checked(selected).on_click(
                        move |event, window, cx| {
                            on_select(event, window, cx, Some(target.clone()));
                        },
                    ))
                })
        });

    let on_clear = on_clear_filters.clone();
    let clear_button = Button::new("kettu-board-clear-filters")
        .ghost()
        .small()
        .label("清除筛选")
        .icon(Icon::new(IconName::X).size_4())
        .disabled(view.is_default())
        .on_click(move |event, window, cx| on_clear(event, window, cx));

    let toolbar = h_flex()
        .w_full()
        .items_center()
        .gap(px(8.))
        .child(search)
        .child(sort_button)
        .child(workspace_button)
        .child(clear_button);

    let mut chips = h_flex().w_full().flex_wrap().items_center().gap(px(6.));
    for filter in BoardStatusFilter::ALL {
        let on_select = on_status_filter.clone();
        let active = view.status == filter;
        let variant = if active {
            ButtonCustomVariant::new(cx)
                .color(palette.text.alpha(0.075))
                .foreground(palette.text)
                .hover(palette.text.alpha(0.10))
                .active(palette.text.alpha(0.12))
        } else {
            ButtonCustomVariant::new(cx)
                .color(transparent_black())
                .foreground(palette.muted_text)
                .hover(palette.text.alpha(0.045))
                .active(palette.text.alpha(0.075))
        };
        let chip_border = if active {
            palette.text.alpha(0.20)
        } else {
            palette.muted_text.alpha(0.18)
        };
        chips = chips.child(
            div()
                .rounded(px(RADIUS_SM))
                .border_1()
                .border_color(chip_border)
                .overflow_hidden()
                .child(
                    Button::new(ElementId::Name(SharedString::from(format!(
                        "kettu-board-status-{}",
                        filter.key()
                    ))))
                    .small()
                    .custom(variant)
                    .label(format!("{} {}", filter.label(), counts.count(filter)))
                    .on_click(move |event, window, cx| on_select(event, window, cx, filter)),
                ),
        );
    }

    let mut content = v_flex().w_full().gap(px(10.)).child(toolbar).child(chips);

    if filtered.is_empty() {
        let on_clear = on_clear_filters.clone();
        content = content.child(
            v_flex()
                .w_full()
                .items_center()
                .gap(px(8.))
                .p(px(22.))
                .rounded(px(RADIUS_MD))
                .border_1()
                .border_color(palette.muted_text.alpha(0.14))
                .child(
                    Icon::new(IconName::ListFilter)
                        .size_6()
                        .text_color(palette.muted_text),
                )
                .child(
                    div()
                        .text_size(px(PAGE_ROW_FONT_SIZE))
                        .line_height(px(PAGE_ROW_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                        .child("没有匹配的会话"),
                )
                .child(
                    div()
                        .text_size(px(PAGE_HINT_FONT_SIZE))
                        .line_height(px(PAGE_HINT_LINE_HEIGHT))
                        .text_color(palette.muted_text)
                        .text_center()
                        .max_w(px(380.))
                        .child(
                            "当前搜索词、状态或工作区筛选下没有会话；可以调整条件或清除筛选查看全部会话。",
                        ),
                )
                .child(
                    Button::new("kettu-board-empty-clear-filters")
                        .primary()
                        .small()
                        .label("清除筛选")
                        .icon(Icon::new(IconName::X).size_4())
                        .on_click(move |event, window, cx| on_clear(event, window, cx)),
                ),
        );
    } else {
        let danger = cx.theme().danger;
        let warning = cx.theme().warning;
        let primary = cx.theme().primary;
        let mut list = v_flex()
            .w_full()
            .rounded(px(RADIUS_LG))
            .bg(palette.card_bg)
            .border_1()
            .border_color(palette.card_border)
            .shadow(vec![palette.card_shadow.clone()])
            .overflow_hidden();
        let row_hover = palette.text.alpha(0.04);
        for (index, entry) in filtered.iter().enumerate() {
            let on_resume = on_resume.clone();
            let workspace_id = entry.workspace_id.clone();
            let session_id = entry.session_id.clone();
            let is_last = index + 1 == filtered.len();
            let status_color = match entry.status {
                SessionStatus::Running => primary,
                SessionStatus::WaitingApproval => warning,
                SessionStatus::Idle => palette.muted_text,
                SessionStatus::Error => danger,
            };
            let status_text_color = if entry.status == SessionStatus::Error {
                danger
            } else {
                palette.muted_text
            };
            list = list.child(
                h_flex()
                    .id(ElementId::Name(SharedString::from(format!(
                        "kettu-board-session-{}",
                        entry.session_id
                    ))))
                    .w_full()
                    .items_center()
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(8.))
                    .when(!is_last, |el| {
                        el.border_b_1().border_color(palette.muted_text.alpha(0.08))
                    })
                    .cursor_pointer()
                    .hover(move |style| style.bg(row_hover))
                    .on_click(move |event, window, cx| {
                        on_resume(event, window, cx, workspace_id.clone(), session_id.clone());
                    })
                    .child(div().size(px(6.)).rounded_full().bg(status_color))
                    .child(
                        div()
                            .w(px(64.))
                            .text_size(px(PAGE_HINT_FONT_SIZE))
                            .line_height(px(PAGE_HINT_LINE_HEIGHT))
                            .text_color(status_text_color)
                            .child(session_status_label(entry.status)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(PAGE_ROW_FONT_SIZE))
                            .line_height(px(PAGE_ROW_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_NORMAL))
                            .child(entry.title.clone()),
                    )
                    .child(
                        div()
                            .w(px(120.))
                            .truncate()
                            .text_size(px(PAGE_HINT_FONT_SIZE))
                            .line_height(px(PAGE_HINT_LINE_HEIGHT))
                            .text_color(palette.muted_text)
                            .child(entry.workspace_name.clone()),
                    )
                    .child(
                        div()
                            .w(px(84.))
                            .text_right()
                            .text_size(px(PAGE_HINT_FONT_SIZE))
                            .line_height(px(PAGE_HINT_LINE_HEIGHT))
                            .text_color(palette.muted_text)
                            .child(format_relative_time(entry.updated_at, board.loaded_at_ms)),
                    )
                    .child(
                        Icon::new(IconName::ArrowUpRight)
                            .size_3()
                            .text_color(palette.muted_text),
                    ),
            );
        }
        content = content
            .child(animated_enter_flow(
                transition_id("kettu-board-list", &view.motion_key(), 0),
                motion_enabled,
                list.into_any_element(),
            ))
            .child(
                div()
                    .text_size(px(PAGE_HINT_FONT_SIZE))
                    .line_height(px(PAGE_HINT_LINE_HEIGHT))
                    .text_color(palette.muted_text)
                    .child("点击任意会话可在工作台切换并继续；状态来自工作台实时运行态。"),
            );
    }

    if board.truncated {
        content = content.child(
            div()
                .text_size(px(PAGE_HINT_FONT_SIZE))
                .line_height(px(PAGE_HINT_LINE_HEIGHT))
                .text_color(palette.muted_text)
                .child(format!(
                    "看板最多读取 {} 条会话（按最近活动取前 {} 条）；搜索、筛选与排序只作用于已读取的会话，更多会话请到工作台查看。",
                    SESSION_BOARD_MAX_ENTRIES, SESSION_BOARD_MAX_ENTRIES
                )),
        );
    }

    section.child(content).into_any_element()
}

/// 产物页最多展示的最近修改文件数。
pub const ARTIFACTS_MAX_ENTRIES: usize = 50;
/// 扫描时最多检查的文件 / 目录条目数，避免超大仓库卡住界面。
const ARTIFACTS_SCAN_LIMIT: usize = 20_000;
/// 扫描时最多进入的目录层数。
const ARTIFACTS_MAX_DEPTH: usize = 8;
/// 扫描时跳过的目录名（版本库元数据、依赖与构建产物）。
const ARTIFACTS_SKIPPED_DIRS: [&str; 6] =
    [".git", ".tower", "node_modules", "target", "dist", "build"];

/// 产物页的一行：工作区里的一个普通文件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactEntry {
    /// 相对工作区根目录的路径（统一用 `/` 分隔）。
    pub relative_path: String,
    /// 文件大小（字节）。
    pub size_bytes: u64,
    /// 最后修改时间（Unix 毫秒）。
    pub modified_ms: i64,
}

/// 产物页的真实数据快照（由 `ShellView` 扫描活动工作区得到）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArtifactsData {
    /// 活动工作区名称。
    pub workspace_name: Option<String>,
    /// 活动工作区根目录。
    pub workspace_path: Option<String>,
    /// 最近修改的文件（按修改时间倒序，最多 [`ARTIFACTS_MAX_ENTRIES`] 条）。
    pub entries: Vec<ArtifactEntry>,
    /// 扫描是否因为条数 / 深度 / 目录上限而截断。
    pub truncated: bool,
    /// 扫描时间（用于相对时间展示）。
    pub scanned_at_ms: i64,
    /// 扫描失败的原因（`None` 表示扫描成功）。
    pub error: Option<String>,
}

/// 把扫描到的原始文件信息映射成页面列表。
///
/// 只保留相对路径非空的条目，按修改时间降序（同值按路径升序），并截断到 `cap`。
pub fn map_artifact_entries(mut raw: Vec<ArtifactEntry>, cap: usize) -> Vec<ArtifactEntry> {
    raw.retain(|entry| !entry.relative_path.trim().is_empty());
    raw.sort_by(|a, b| {
        b.modified_ms
            .cmp(&a.modified_ms)
            .then_with(|| a.relative_path.cmp(&b.relative_path))
    });
    raw.truncate(cap);
    raw
}

/// 扫描工作区目录，返回最近修改的普通文件（最多 `cap` 条）与是否截断。
///
/// 不跟随符号链接，跳过隐藏目录与常见构建 / 依赖目录；读取失败的子目录直接跳过，
/// 只有根目录本身不可读时才返回错误。
pub fn scan_workspace_artifacts(
    root: &Path,
    cap: usize,
) -> Result<(Vec<ArtifactEntry>, bool), String> {
    let metadata =
        std::fs::metadata(root).map_err(|error| format!("无法读取工作区目录：{error}"))?;
    if !metadata.is_dir() {
        return Err("工作区路径不是目录".to_string());
    }
    let mut raw = Vec::new();
    let mut visited = 0usize;
    let mut truncated = false;
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if visited >= ARTIFACTS_SCAN_LIMIT {
            truncated = true;
            break;
        }
        let read = match std::fs::read_dir(&dir) {
            Ok(read) => read,
            Err(error) if depth == 0 => {
                return Err(format!("无法读取工作区目录：{error}"));
            }
            Err(_) => continue,
        };
        for entry in read {
            if visited >= ARTIFACTS_SCAN_LIMIT {
                truncated = true;
                break;
            }
            let Ok(entry) = entry else { continue };
            visited += 1;
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            if file_type.is_dir() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.starts_with('.') || ARTIFACTS_SKIPPED_DIRS.contains(&name.as_ref()) {
                    continue;
                }
                if depth < ARTIFACTS_MAX_DEPTH {
                    stack.push((path, depth + 1));
                } else {
                    truncated = true;
                }
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            let Ok(modified) = meta.modified() else {
                continue;
            };
            let modified_ms = modified
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_millis() as i64)
                .unwrap_or(0);
            let Ok(relative) = path.strip_prefix(root) else {
                continue;
            };
            let relative_path = relative
                .components()
                .map(|component| component.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            raw.push(ArtifactEntry {
                relative_path,
                size_bytes: meta.len(),
                modified_ms,
            });
        }
    }
    if raw.len() > cap {
        truncated = true;
    }
    Ok((map_artifact_entries(raw, cap), truncated))
}

/// 文件大小的紧凑展示。
pub(crate) fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let value = bytes as f64;
    if value >= GB {
        format!("{:.1} GB", value / GB)
    } else if value >= MB {
        format!("{:.1} MB", value / MB)
    } else if value >= KB {
        format!("{:.1} KB", value / KB)
    } else {
        format!("{bytes} B")
    }
}

/// 相对时间展示（基于扫描时刻，避免渲染时再读系统时钟）。
fn format_relative_time(modified_ms: i64, now_ms: i64) -> String {
    let delta = now_ms.saturating_sub(modified_ms);
    if delta < 60_000 {
        "刚刚".to_string()
    } else if delta < 3_600_000 {
        format!("{} 分钟前", delta / 60_000)
    } else if delta < 86_400_000 {
        format!("{} 小时前", delta / 3_600_000)
    } else {
        format!("{} 天前", delta / 86_400_000)
    }
}

/// 点击产物文件打开预览的回调（额外携带相对路径）。
pub type ArtifactOpenHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App, String)>;

/// 产物页：扫描当前活动工作区里最近修改的文件，点击文件打开预览。
#[derive(IntoElement)]
pub struct ArtifactsPage {
    pub data: ArtifactsData,
    pub actions: PageActions,
    /// 重新扫描活动工作区。
    pub on_refresh: ClickHandler,
    /// 当前打开的文件预览（`None` 表示显示文件列表）。
    pub preview: Option<ArtifactPreview>,
    /// 点击文件打开预览。
    pub on_open: ArtifactOpenHandler,
    /// 关闭预览 / 返回列表。
    pub on_close_preview: ClickHandler,
    pub palette: ShellPalette,
    pub motion_enabled: bool,
}

impl RenderOnce for ArtifactsPage {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = self.palette.clone();
        let selection = cx.theme().sidebar_accent;
        let on_refresh = self.on_refresh.clone();
        let refresh_button = Button::new("kettu-artifacts-refresh")
            .ghost()
            .small()
            .label("刷新")
            .icon(Icon::new(IconName::RefreshCw).size_4())
            .tooltip("重新扫描活动工作区里最近修改的文件")
            .on_click(move |event, window, cx| on_refresh(event, window, cx));

        if let Some(preview) = self.preview.as_ref() {
            let on_back = self.on_close_preview.clone();
            let back_button = Button::new("kettu-artifacts-back")
                .ghost()
                .small()
                .label("返回列表")
                .icon(Icon::new(IconName::ArrowLeft).size_4())
                .on_click(move |event, window, cx| on_back(event, window, cx));
            let on_close = self.on_close_preview.clone();
            let close_button = Button::new("kettu-artifacts-close-preview")
                .ghost()
                .small()
                .label("关闭")
                .icon(Icon::new(IconName::X).size_4())
                .on_click(move |event, window, cx| on_close(event, window, cx));
            let size_label = preview_size_bytes(&preview.content)
                .map(format_bytes)
                .unwrap_or_default();
            let header = h_flex()
                .w_full()
                .items_center()
                .gap(px(8.))
                .child(back_button)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(PAGE_ROW_FONT_SIZE))
                        .line_height(px(PAGE_ROW_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                        .child(preview.relative_path.clone()),
                )
                .when(!size_label.is_empty(), |this| {
                    this.child(
                        div()
                            .text_size(px(PAGE_HINT_FONT_SIZE))
                            .line_height(px(PAGE_HINT_LINE_HEIGHT))
                            .text_color(palette.muted_text)
                            .child(size_label),
                    )
                })
                .child(refresh_button)
                .child(close_button);
            let body = v_flex()
                .w_full()
                .gap(px(12.))
                .child(header)
                .child(artifacts_preview::render_preview(
                    preview, &palette, selection, window, cx,
                ))
                .into_any_element();
            return page_frame(
                "artifacts",
                "产物",
                "当前活动工作区里最近修改的文件（真实扫描，不伪造条目）",
                Some("预览".to_string()),
                &palette,
                selection,
                self.motion_enabled,
                body,
            );
        }

        let badge = if self.data.error.is_some() || self.data.entries.is_empty() {
            None
        } else {
            Some(format!("{} 个文件", self.data.entries.len()))
        };

        let body = if let Some(error) = self.data.error.as_deref() {
            let on_retry = self.on_refresh.clone();
            empty_state(
                IconName::TriangleAlert,
                "无法读取工作区文件",
                error,
                Some(EmptyPrimaryAction {
                    label: "重新扫描",
                    icon: IconName::RefreshCw,
                    on_click: on_retry,
                }),
                self.actions.on_workbench.clone(),
                &palette,
            )
        } else if self.data.workspace_path.is_none() {
            empty_state(
                IconName::Files,
                "还没有工作区",
                "产物页会扫描当前活动工作区里最近修改的文件。先到「工作台」添加并选中一个工作区。",
                None,
                self.actions.on_workbench.clone(),
                &palette,
            )
        } else if self.data.entries.is_empty() {
            let on_retry = self.on_refresh.clone();
            empty_state(
                IconName::Files,
                "工作区里还没有可展示的文件",
                "当前工作区目录为空，或只包含被跳过的隐藏 / 构建目录。",
                Some(EmptyPrimaryAction {
                    label: "重新扫描",
                    icon: IconName::RefreshCw,
                    on_click: on_retry,
                }),
                self.actions.on_workbench.clone(),
                &palette,
            )
        } else {
            let workspace_label = match (&self.data.workspace_name, &self.data.workspace_path) {
                (Some(name), Some(path)) => format!("{name} · {path}"),
                (None, Some(path)) => path.clone(),
                _ => String::new(),
            };
            let note = if self.data.truncated {
                format!(
                    "按修改时间倒序，最多展示 {} 条；工作区文件较多，列表已截断。点击文件可预览文本（带行号、查找与复制）/ Markdown（带大纲与匹配行）/ 代码（带行号与查找）/ CSV·TSV 表格 / HTML 源码与常见图片（支持缩放）。",
                    ARTIFACTS_MAX_ENTRIES
                )
            } else {
                format!(
                    "按修改时间倒序，最多展示 {} 条。点击文件可预览文本（带行号、查找与复制）/ Markdown（带大纲与匹配行）/ 代码（带行号与查找）/ CSV·TSV 表格 / HTML 源码与常见图片（支持缩放）。",
                    ARTIFACTS_MAX_ENTRIES
                )
            };
            let mut list = v_flex()
                .w_full()
                .rounded(px(RADIUS_LG))
                .bg(palette.card_bg)
                .border_1()
                .border_color(palette.card_border)
                .shadow(vec![palette.card_shadow.clone()])
                .overflow_hidden();
            let row_hover = palette.text.alpha(0.04);
            for (index, entry) in self.data.entries.iter().enumerate() {
                let on_open = self.on_open.clone();
                let relative_path = entry.relative_path.clone();
                let is_last = index + 1 == self.data.entries.len();
                list = list.child(
                    h_flex()
                        .id(ElementId::Name(SharedString::from(format!(
                            "kettu-artifact-row-{}",
                            entry.relative_path
                        ))))
                        .w_full()
                        .items_center()
                        .gap(px(10.))
                        .px(px(12.))
                        .py(px(7.))
                        .when(!is_last, |el| {
                            el.border_b_1().border_color(palette.muted_text.alpha(0.08))
                        })
                        .cursor_pointer()
                        .hover(move |style| style.bg(row_hover))
                        .on_click(move |event, window, cx| {
                            on_open(event, window, cx, relative_path.clone());
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(PAGE_ROW_FONT_SIZE))
                                .line_height(px(PAGE_ROW_LINE_HEIGHT))
                                .font_weight(FontWeight(WEIGHT_NORMAL))
                                .child(entry.relative_path.clone()),
                        )
                        .child(
                            div()
                                .w(px(84.))
                                .text_right()
                                .text_size(px(PAGE_HINT_FONT_SIZE))
                                .line_height(px(PAGE_HINT_LINE_HEIGHT))
                                .text_color(palette.muted_text)
                                .child(format_bytes(entry.size_bytes)),
                        )
                        .child(
                            div()
                                .w(px(96.))
                                .text_right()
                                .text_size(px(PAGE_HINT_FONT_SIZE))
                                .line_height(px(PAGE_HINT_LINE_HEIGHT))
                                .text_color(palette.muted_text)
                                .child(format_relative_time(
                                    entry.modified_ms,
                                    self.data.scanned_at_ms,
                                )),
                        )
                        .child(
                            Icon::new(IconName::ChevronRight)
                                .size_3()
                                .text_color(palette.muted_text),
                        ),
                );
            }
            v_flex()
                .w_full()
                .gap(px(12.))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(PAGE_HINT_FONT_SIZE))
                                .line_height(px(PAGE_HINT_LINE_HEIGHT))
                                .text_color(palette.muted_text)
                                .child(workspace_label),
                        )
                        .child(refresh_button),
                )
                .child(
                    div()
                        .text_size(px(PAGE_HINT_FONT_SIZE))
                        .line_height(px(PAGE_HINT_LINE_HEIGHT))
                        .text_color(palette.muted_text)
                        .child(note),
                )
                .child(list)
                .into_any_element()
        };

        page_frame(
            "artifacts",
            "产物",
            "当前活动工作区里最近修改的文件（真实扫描，不伪造条目）",
            badge,
            &palette,
            selection,
            self.motion_enabled,
            body,
        )
    }
}

/// 预览内容对应的文件大小（错误状态没有大小）。
fn preview_size_bytes(content: &PreviewContent) -> Option<u64> {
    match content {
        PreviewContent::Text { total_bytes, .. } => Some(*total_bytes),
        PreviewContent::Image { bytes, .. } => Some(bytes.len() as u64),
        PreviewContent::Binary { size_bytes } => Some(*size_bytes),
        PreviewContent::TooLarge { size_bytes, .. } => Some(*size_bytes),
        PreviewContent::Error(_) => None,
    }
}

/// 定时任务页的按 id 回调（编辑 / 删除）。
pub type RoutineIdHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App, String)>;
/// 定时任务页的启用开关回调。
pub type RoutineToggleHandler = Rc<dyn Fn(&bool, &mut Window, &mut App, String)>;
/// 定时任务表单的 Agent 预设选择回调。
pub type RoutinePresetHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App, String)>;
/// 定时任务表单的 Bot 绑定选择回调（`None` 表示不绑定）。
pub type RoutineBotHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App, Option<String>)>;
/// 定时任务表单的触发方式切换回调。
pub type RoutineScheduleKindHandler =
    Rc<dyn Fn(&ClickEvent, &mut Window, &mut App, RoutineScheduleKind)>;
/// 定时任务行的暂停 / 继续回调（额外携带目标暂停状态）。
pub type RoutinePausedHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App, String, bool)>;

/// 定时任务页所需的交互回调。
pub struct RoutinesPageActions {
    /// 保存表单（新增或更新）。
    pub on_save: ClickHandler,
    /// 取消编辑 / 清空表单。
    pub on_cancel: ClickHandler,
    /// 编辑指定任务。
    pub on_edit: RoutineIdHandler,
    /// 删除指定任务。
    pub on_delete: RoutineIdHandler,
    /// 启用 / 停用指定任务。
    pub on_toggle: RoutineToggleHandler,
    /// 暂停 / 继续指定任务（与启用开关独立）。
    pub on_set_paused: RoutinePausedHandler,
    /// 选择表单的 Agent 预设。
    pub on_select_preset: RoutinePresetHandler,
    /// 选择表单绑定的 Bot。
    pub on_select_bot: RoutineBotHandler,
    /// 切换表单的触发方式。
    pub on_select_schedule_kind: RoutineScheduleKindHandler,
    /// 返回工作台。
    pub on_workbench: ClickHandler,
}

/// 定时任务页：本地持久化的循环 / 每日任务，由壳层的低频调度器自动执行。
#[derive(IntoElement)]
pub struct RoutinesPage {
    pub routines: Vec<Routine>,
    /// 可选 Agent 预设（来自本地 Agent 目录）。
    pub presets: Vec<AgentPresetChoice>,
    /// 配置里的真实 Bot 列表（名称、Agent 预设、开场提示词）。
    pub bots: Vec<BotEntry>,
    /// 当前时间（用于推算下一次运行时间）。
    pub now_ms: i64,
    /// 正在编辑的任务 id（`None` 表示新增）。
    pub editing: Option<String>,
    pub form_name: Entity<InputState>,
    pub form_prompt: Entity<TextareaState>,
    pub form_schedule_kind: RoutineScheduleKind,
    pub form_interval: Entity<InputState>,
    pub form_time: Entity<InputState>,
    /// 每日时区输入（留空 = 本地，或 `UTC` / `UTC+08:00`）。
    pub form_timezone: Entity<InputState>,
    pub form_at: Entity<InputState>,
    pub form_preset: String,
    /// 表单当前绑定的 Bot 名称（`None` 表示不绑定）。
    pub form_bot: Option<String>,
    pub form_error: Option<String>,
    pub actions: RoutinesPageActions,
    pub palette: ShellPalette,
    pub motion_enabled: bool,
}

impl RenderOnce for RoutinesPage {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = self.palette.clone();
        let selection = cx.theme().sidebar_accent;
        let editing = self.editing.is_some();

        let mut preset_choices = self.presets.clone();
        if !preset_choices
            .iter()
            .any(|choice| choice.id == self.form_preset)
        {
            preset_choices.insert(
                0,
                AgentPresetChoice {
                    id: self.form_preset.clone(),
                    label: self.form_preset.clone(),
                },
            );
        }
        let preset_label = preset_choices
            .iter()
            .find(|choice| choice.id == self.form_preset)
            .map(|choice| choice.label.clone())
            .unwrap_or_else(|| self.form_preset.clone());
        let current_preset = self.form_preset.clone();
        let on_select_preset = self.actions.on_select_preset.clone();
        let preset_button = Button::new("kettu-routine-form-preset")
            .ghost()
            .small()
            .label(format!("Agent：{preset_label}"))
            .icon(Icon::new(IconName::Cpu).size_4())
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                preset_choices.iter().fold(menu, |menu, choice| {
                    let on_select = on_select_preset.clone();
                    let preset = choice.id.clone();
                    menu.item(
                        PopupMenuItem::new(choice.label.clone())
                            .checked(choice.id == current_preset)
                            .on_click(move |event, window, cx| {
                                on_select(event, window, cx, preset.clone());
                            }),
                    )
                })
            });

        let form_bot_missing = self
            .form_bot
            .as_deref()
            .is_some_and(|name| !self.bots.iter().any(|bot| bot.name == name));
        let mut bot_choices: Vec<String> = self.bots.iter().map(|bot| bot.name.clone()).collect();
        if let Some(form_bot) = self.form_bot.as_deref() {
            if !bot_choices.iter().any(|name| name == form_bot) {
                bot_choices.push(form_bot.to_string());
            }
        }
        let bot_label = match self.form_bot.as_deref() {
            None => "无".to_string(),
            Some(name) if form_bot_missing => format!("{name}（已不存在）"),
            Some(name) => name.to_string(),
        };
        let current_bot = self.form_bot.clone();
        let on_select_bot = self.actions.on_select_bot.clone();
        let bot_button = Button::new("kettu-routine-form-bot")
            .ghost()
            .small()
            .label(format!("Bot：{bot_label}"))
            .icon(Icon::new(IconName::Bot).size_4())
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                let on_select = on_select_bot.clone();
                let menu = menu.item(
                    PopupMenuItem::new("无（使用任务自身的 Agent 预设）")
                        .checked(current_bot.is_none())
                        .on_click(move |event, window, cx| {
                            on_select(event, window, cx, None);
                        }),
                );
                bot_choices.iter().fold(menu, |menu, name| {
                    let on_select = on_select_bot.clone();
                    let selected = current_bot.as_deref() == Some(name.as_str());
                    let bot_name = name.clone();
                    menu.item(PopupMenuItem::new(name.clone()).checked(selected).on_click(
                        move |event, window, cx| {
                            on_select(event, window, cx, Some(bot_name.clone()));
                        },
                    ))
                })
            });
        let bot_hint = match self.form_bot.as_deref() {
            None => "未绑定 Bot：到期时使用任务自身的 Agent 预设，只发送任务提示词。".to_string(),
            Some(name) => match self.bots.iter().find(|bot| bot.name == name) {
                Some(bot) => {
                    let starter = bot.starter_prompt.trim();
                    let prompt_source = if starter.is_empty() {
                        "该 Bot 未设置开场提示词，只发送任务提示词".to_string()
                    } else {
                        "该 Bot 的开场提示词会放在任务提示词之前".to_string()
                    };
                    format!(
                        "绑定了 Bot「{name}」：到期时使用该 Bot 的 Agent 预设（{}），{prompt_source}；可在 Bot 页修改 Bot 配置。",
                        bot.agent_preset
                    )
                }
                None => format!(
                    "绑定的 Bot「{name}」已不存在：到期时会回退使用任务自身的 Agent 预设与提示词，请重新选择 Bot 或改为「无」。"
                ),
            },
        };

        let kind_variant = |active: bool| {
            if active {
                ButtonCustomVariant::new(cx)
                    .color(palette.text.alpha(0.075))
                    .foreground(palette.text)
                    .hover(palette.text.alpha(0.10))
                    .active(palette.text.alpha(0.12))
            } else {
                ButtonCustomVariant::new(cx)
                    .color(transparent_black())
                    .foreground(palette.muted_text)
                    .hover(palette.text.alpha(0.045))
                    .active(palette.text.alpha(0.075))
            }
        };
        let kind_border = |active: bool| {
            if active {
                palette.text.alpha(0.20)
            } else {
                palette.muted_text.alpha(0.18)
            }
        };
        let on_kind = self.actions.on_select_schedule_kind.clone();
        let every_active = self.form_schedule_kind == RoutineScheduleKind::Every;
        let every_button = div()
            .rounded(px(RADIUS_SM))
            .border_1()
            .border_color(kind_border(every_active))
            .overflow_hidden()
            .child(
                Button::new("kettu-routine-schedule-every")
                    .small()
                    .custom(kind_variant(every_active))
                    .label("按间隔")
                    .on_click(move |event, window, cx| {
                        on_kind(event, window, cx, RoutineScheduleKind::Every);
                    }),
            );
        let on_kind = self.actions.on_select_schedule_kind.clone();
        let daily_active = self.form_schedule_kind == RoutineScheduleKind::Daily;
        let daily_button = div()
            .rounded(px(RADIUS_SM))
            .border_1()
            .border_color(kind_border(daily_active))
            .overflow_hidden()
            .child(
                Button::new("kettu-routine-schedule-daily")
                    .small()
                    .custom(kind_variant(daily_active))
                    .label("每日时间")
                    .on_click(move |event, window, cx| {
                        on_kind(event, window, cx, RoutineScheduleKind::Daily);
                    }),
            );
        let on_kind = self.actions.on_select_schedule_kind.clone();
        let at_active = self.form_schedule_kind == RoutineScheduleKind::At;
        let at_button = div()
            .rounded(px(RADIUS_SM))
            .border_1()
            .border_color(kind_border(at_active))
            .overflow_hidden()
            .child(
                Button::new("kettu-routine-schedule-at")
                    .small()
                    .custom(kind_variant(at_active))
                    .label("一次性")
                    .on_click(move |event, window, cx| {
                        on_kind(event, window, cx, RoutineScheduleKind::At);
                    }),
            );

        let schedule_input = match self.form_schedule_kind {
            RoutineScheduleKind::Every => {
                Input::new(&self.form_interval).small().into_any_element()
            }
            RoutineScheduleKind::Daily => Input::new(&self.form_time).small().into_any_element(),
            RoutineScheduleKind::At => Input::new(&self.form_at).small().into_any_element(),
        };
        let local_zone = format_timezone_offset(Some(local_timezone_offset_minutes()));
        let schedule_hint = match self.form_schedule_kind {
            RoutineScheduleKind::Every => "间隔分钟数（5–720）".to_string(),
            RoutineScheduleKind::Daily => format!(
                "每日时间 HH:MM；时区留空 = 本地（{local_zone}），也可填 UTC 或 UTC+08:00（固定偏移，不随夏令时变化）"
            ),
            RoutineScheduleKind::At => {
                "一次性时间 YYYY-MM-DD HH:MM（UTC），到点运行一次后自动停用".to_string()
            }
        };

        let on_save = self.actions.on_save.clone();
        let save_button = Button::new("kettu-routine-save")
            .primary()
            .small()
            .label(if editing {
                "保存修改"
            } else {
                "添加任务"
            })
            .icon(Icon::new(IconName::Check).size_4())
            .on_click(move |event, window, cx| on_save(event, window, cx));
        let on_cancel = self.actions.on_cancel.clone();
        let cancel_button = Button::new("kettu-routine-cancel")
            .ghost()
            .small()
            .label(if editing { "取消编辑" } else { "清空" })
            .on_click(move |event, window, cx| on_cancel(event, window, cx));

        let mut form = v_flex()
            .w_full()
            .gap(px(10.))
            .p(px(14.))
            .rounded(px(RADIUS_LG))
            .bg(palette.card_bg)
            .border_1()
            .border_color(palette.card_border)
            .shadow(vec![palette.card_shadow.clone()])
            .child(
                div()
                    .text_size(px(PAGE_ROW_FONT_SIZE))
                    .line_height(px(PAGE_ROW_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                    .child(if editing {
                        "编辑定时任务"
                    } else {
                        "新增定时任务"
                    }),
            )
            .child(div().w_full().child(Input::new(&self.form_name).small()))
            .child(
                div().w_full().child(
                    Textarea::new(&self.form_prompt)
                        .h(px(72.))
                        .w_full()
                        .text_size(px(PAGE_ROW_FONT_SIZE))
                        .line_height(px(PAGE_ROW_LINE_HEIGHT)),
                ),
            )
            .child({
                let mut row = h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .child(every_button)
                    .child(daily_button)
                    .child(at_button)
                    .child(div().flex_1().min_w_0().child(schedule_input));
                if self.form_schedule_kind == RoutineScheduleKind::Daily {
                    row = row.child(
                        div()
                            .w(px(190.))
                            .child(Input::new(&self.form_timezone).small()),
                    );
                }
                row
            })
            .child(
                div()
                    .text_size(px(PAGE_HINT_FONT_SIZE))
                    .line_height(px(PAGE_HINT_LINE_HEIGHT))
                    .text_color(palette.muted_text)
                    .child(schedule_hint),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .child(preset_button)
                    .child(bot_button)
                    .child(div().flex_1())
                    .child(cancel_button)
                    .child(save_button),
            )
            .child(
                div()
                    .w_full()
                    .text_size(px(PAGE_HINT_FONT_SIZE))
                    .line_height(px(PAGE_HINT_LINE_HEIGHT))
                    .text_color(palette.muted_text)
                    .child(bot_hint),
            );
        if let Some(error) = self.form_error.as_deref() {
            form = form.child(
                div()
                    .text_size(px(PAGE_HINT_FONT_SIZE))
                    .line_height(px(PAGE_HINT_LINE_HEIGHT))
                    .text_color(palette.muted_text)
                    .child(format!("无法保存：{error}")),
            );
        }

        let mut body = v_flex()
            .w_full()
            .gap(px(16.))
            .child(form)
            .child(
                div()
                    .text_size(px(PAGE_HINT_FONT_SIZE))
                    .line_height(px(PAGE_HINT_LINE_HEIGHT))
                    .text_color(palette.muted_text)
                    .child("定时任务保存在本机配置目录的 routines.json。壳层每 30 秒检查一次到期任务：启用且未暂停的任务会在工作台新开一个会话，按任务绑定的 Agent 发送提示词，并记录上次运行时间与最近运行历史（成功 / 失败 / 定时 / 补跑）。绑定 Bot 后，到期时改用该 Bot 的 Agent 预设，并把 Bot 开场提示词放在任务提示词之前；未绑定（或绑定的 Bot 已不存在）时使用任务自身的 Agent 预设与提示词。暂停与启用相互独立；一次性任务运行一次后自动停用。每日任务按所选时区偏移的墙钟时间运行；应用关闭期间错过多次计划时，重新打开后只补跑一次并记为「补跑」，下一次运行从当前时间重新计算。"),
            );
        if self.routines.is_empty() {
            body = body.child(empty_state(
                IconName::CalendarClock,
                "还没有定时任务",
                "在上方添加一个定时任务后，它会保存在本机配置目录，并在到期时自动在工作台启动会话。",
                None,
                self.actions.on_workbench.clone(),
                &palette,
            ));
        } else {
            let mut list = v_flex().w_full().gap(px(6.));
            for routine in &self.routines {
                list = list.child(routine_row(
                    routine,
                    &self.presets,
                    &self.bots,
                    self.now_ms,
                    &self.actions,
                    &palette,
                    selection,
                ));
            }
            body = body.child(list);
        }

        let badge = if self.routines.is_empty() {
            None
        } else {
            Some(format!("{} 个", self.routines.len()))
        };

        page_frame(
            "routines",
            "定时任务",
            "本地保存的循环 / 每日 / 一次性任务（到期自动在工作台启动会话，支持暂停 / 继续与运行历史）",
            badge,
            &palette,
            selection,
            self.motion_enabled,
            body.into_any_element(),
        )
    }
}

/// 每日任务按自身时区偏移展示时间；其他触发方式保持 UTC。
fn routine_display_offset(schedule: &RoutineSchedule) -> Option<i32> {
    match schedule {
        RoutineSchedule::Daily {
            timezone_offset_minutes,
            ..
        } => *timezone_offset_minutes,
        RoutineSchedule::Every { .. } | RoutineSchedule::At { .. } => None,
    }
}

/// 触发方式的中文展示（每日任务附带时区偏移，缺省 UTC）。
fn routine_schedule_label(schedule: &RoutineSchedule) -> String {
    match schedule {
        RoutineSchedule::Every { minutes } => format!("每 {minutes} 分钟"),
        RoutineSchedule::Daily {
            time,
            timezone_offset_minutes,
        } => format!(
            "每日 {time} {}",
            format_timezone_offset(*timezone_offset_minutes)
        ),
        RoutineSchedule::At { at_ms } => format!("一次性 {}", format_utc_minute(*at_ms)),
    }
}

/// 定时任务当前状态的中文标签（如实反映停用 / 已完成 / 暂停 / 启用）。
pub(crate) fn routine_state_label(routine: &Routine) -> &'static str {
    if !routine.enabled {
        if matches!(routine.schedule, RoutineSchedule::At { .. }) && routine.last_run_ms.is_some() {
            "已完成"
        } else {
            "已停用"
        }
    } else if routine.paused {
        "已暂停"
    } else {
        "已启用"
    }
}

/// 运行历史的启动结果标签。
pub(crate) fn routine_run_status_label(status: RoutineRunStatus) -> &'static str {
    match status {
        RoutineRunStatus::Succeeded => "成功",
        RoutineRunStatus::Failed => "失败",
    }
}

/// 运行历史的触发方式标签（定时 / 补跑）。
pub(crate) fn routine_run_trigger_label(trigger: RoutineRunTrigger) -> &'static str {
    match trigger {
        RoutineRunTrigger::Scheduled => "定时",
        RoutineRunTrigger::CatchUp => "补跑",
    }
}

/// 任务行里的运行历史：最近 5 条，注明总数与调度层语义。
fn routine_runs_section(routine: &Routine, palette: &ShellPalette) -> AnyElement {
    const VISIBLE_RUNS: usize = 5;
    let mut section = v_flex().w_full().gap(px(2.));
    if routine.runs.is_empty() {
        section = section.child(
            div()
                .text_size(px(PAGE_HINT_FONT_SIZE))
                .line_height(px(PAGE_HINT_LINE_HEIGHT))
                .text_color(palette.muted_text)
                .child("运行记录：暂无"),
        );
        return section.into_any_element();
    }
    let total = routine.runs.len();
    let header = if total > VISIBLE_RUNS {
        format!("运行记录（最近 {VISIBLE_RUNS} / 共 {total} 条，仅记录调度启动结果）")
    } else {
        format!("运行记录（共 {total} 条，仅记录调度启动结果）")
    };
    section = section.child(
        div()
            .text_size(px(PAGE_HINT_FONT_SIZE))
            .line_height(px(PAGE_HINT_LINE_HEIGHT))
            .text_color(palette.muted_text)
            .child(header),
    );
    let display_offset = routine_display_offset(&routine.schedule);
    for run in routine.runs.iter().rev().take(VISIBLE_RUNS) {
        let mut line = format!(
            "{} · {} · {}",
            routine_run_status_label(run.status),
            routine_run_trigger_label(run.trigger),
            format_minute_in_offset(run.started_at_ms, display_offset)
        );
        if let Some(session_id) = run.session_id.as_deref() {
            line.push_str(&format!(" · 会话 {session_id}"));
        }
        if let Some(error) = run.error.as_deref() {
            let short: String = error.chars().take(120).collect();
            line.push_str(&format!(" · {short}"));
        }
        section = section.child(
            div()
                .w_full()
                .truncate()
                .text_size(px(PAGE_HINT_FONT_SIZE))
                .line_height(px(PAGE_HINT_LINE_HEIGHT))
                .text_color(palette.muted_text)
                .child(line),
        );
    }
    section.into_any_element()
}

/// 一行定时任务：开关 + 名称 + 计划 + 下次运行 + 编辑 / 删除。
fn routine_row(
    routine: &Routine,
    presets: &[AgentPresetChoice],
    bots: &[BotEntry],
    now_ms: i64,
    actions: &RoutinesPageActions,
    palette: &ShellPalette,
    _selection: Hsla,
) -> AnyElement {
    let on_toggle = actions.on_toggle.clone();
    let toggle_id = routine.id.clone();
    let switch = Switch::new(SharedString::from(format!(
        "kettu-routine-toggle-{}",
        routine.id
    )))
    .checked(routine.enabled)
    .tooltip(if routine.enabled {
        "停用这个定时任务"
    } else {
        "启用这个定时任务"
    })
    .on_change(move |checked, window, cx| {
        on_toggle(checked, window, cx, toggle_id.clone());
    });

    let preset_label = |id: &str| {
        presets
            .iter()
            .find(|choice| choice.id == id)
            .map(|choice| choice.label.clone())
            .unwrap_or_else(|| id.to_string())
    };
    let bound_bot = routine
        .bot_name
        .as_deref()
        .and_then(|name| bots.iter().find(|bot| bot.name == name));
    let bot_badge = routine.bot_name.as_deref().map(|name| {
        if bound_bot.is_some() {
            format!("Bot：{name}")
        } else {
            format!("Bot：{name}（已不存在）")
        }
    });
    let effective_preset = bound_bot
        .map(|bot| bot.agent_preset.as_str())
        .unwrap_or(routine.agent_preset.as_str());
    let agent_source_line = match (routine.bot_name.as_deref(), bound_bot) {
        (Some(name), Some(bot)) => {
            let starter = bot.starter_prompt.trim();
            let prompt_source = if starter.is_empty() {
                "任务提示词（Bot 未设置开场提示词）"
            } else {
                "Bot 开场提示词 + 任务提示词"
            };
            format!(
                "Agent：{}（来自 Bot「{name}」） · 提示词：{prompt_source}",
                preset_label(effective_preset)
            )
        }
        (Some(name), None) => format!(
            "Agent：{}（绑定的 Bot「{name}」已不存在，回退任务自身设置）",
            preset_label(effective_preset)
        ),
        (None, _) => format!("Agent：{}", preset_label(effective_preset)),
    };
    let prompt_preview: String = routine
        .prompt
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .chars()
        .take(80)
        .collect();
    let display_offset = routine_display_offset(&routine.schedule);
    let next_run = match routine.next_run_ms(now_ms) {
        Some(ms) if ms <= now_ms => {
            format!("已到期：{}", format_minute_in_offset(ms, display_offset))
        }
        Some(ms) => format!("下次运行：{}", format_minute_in_offset(ms, display_offset)),
        None => routine_state_label(routine).to_string(),
    };
    let last_run = match routine.last_run_ms {
        Some(ms) => format!("上次运行：{}", format_minute_in_offset(ms, display_offset)),
        None => "尚未运行".to_string(),
    };
    let state_label = routine_state_label(routine);

    let on_set_paused = actions.on_set_paused.clone();
    let pause_id = routine.id.clone();
    let target_paused = !routine.paused;
    let pause_label = if routine.paused { "继续" } else { "暂停" };
    let pause_tooltip = if routine.paused {
        "继续这个定时任务"
    } else {
        "暂停这个定时任务（保持启用）"
    };
    let pause_button = Button::new(SharedString::from(format!(
        "kettu-routine-pause-{}",
        routine.id
    )))
    .ghost()
    .xsmall()
    .label(pause_label)
    .tooltip(pause_tooltip)
    .on_click(move |event, window, cx| {
        on_set_paused(event, window, cx, pause_id.clone(), target_paused);
    });

    let on_edit = actions.on_edit.clone();
    let edit_id = routine.id.clone();
    let edit_button = Button::new(SharedString::from(format!(
        "kettu-routine-edit-{}",
        routine.id
    )))
    .ghost()
    .xsmall()
    .icon(Icon::new(IconName::SquarePen).size_3())
    .tooltip("编辑定时任务")
    .on_click(move |event, window, cx| on_edit(event, window, cx, edit_id.clone()));

    let on_delete = actions.on_delete.clone();
    let delete_id = routine.id.clone();
    let delete_button = Button::new(SharedString::from(format!(
        "kettu-routine-delete-{}",
        routine.id
    )))
    .ghost()
    .xsmall()
    .icon(Icon::new(IconName::X).size_3())
    .tooltip("删除定时任务")
    .on_click(move |event, window, cx| on_delete(event, window, cx, delete_id.clone()));

    v_flex()
        .w_full()
        .gap(px(6.))
        .p(px(14.))
        .rounded(px(RADIUS_LG))
        .bg(palette.card_bg)
        .border_1()
        .border_color(palette.card_border)
        .shadow(vec![palette.card_shadow.clone()])
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(8.))
                .child(switch)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(PAGE_ROW_FONT_SIZE))
                        .line_height(px(PAGE_ROW_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                        .child(routine.name.clone()),
                )
                .when_some(bot_badge, |this, badge| {
                    this.child(
                        div()
                            .flex_none()
                            .px(px(6.))
                            .py(px(1.))
                            .rounded(px(RADIUS_SM))
                            .bg(palette.muted_text.alpha(0.12))
                            .text_size(px(PAGE_CAPTION_FONT_SIZE))
                            .line_height(px(PAGE_CAPTION_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                            .text_color(palette.muted_text)
                            .child(badge),
                    )
                })
                .child(
                    h_flex()
                        .flex_none()
                        .items_center()
                        .gap(px(5.))
                        .child(div().size(px(6.)).rounded_full().bg(
                            if routine.enabled && !routine.paused {
                                palette.text.alpha(0.75)
                            } else {
                                palette.muted_text.alpha(0.55)
                            },
                        ))
                        .child(
                            div()
                                .text_size(px(PAGE_HINT_FONT_SIZE))
                                .line_height(px(PAGE_HINT_LINE_HEIGHT))
                                .text_color(palette.muted_text)
                                .child(state_label),
                        ),
                )
                .child(
                    div()
                        .text_size(px(PAGE_HINT_FONT_SIZE))
                        .line_height(px(PAGE_HINT_LINE_HEIGHT))
                        .text_color(palette.muted_text)
                        .child(routine_schedule_label(&routine.schedule)),
                )
                .when(routine.enabled, |this| this.child(pause_button))
                .child(edit_button)
                .child(delete_button),
        )
        .child(
            div()
                .w_full()
                .truncate()
                .text_size(px(PAGE_HINT_FONT_SIZE))
                .line_height(px(PAGE_HINT_LINE_HEIGHT))
                .text_color(palette.muted_text)
                .child(prompt_preview),
        )
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(12.))
                .child(
                    div()
                        .text_size(px(PAGE_HINT_FONT_SIZE))
                        .line_height(px(PAGE_HINT_LINE_HEIGHT))
                        .text_color(palette.muted_text)
                        .child(agent_source_line),
                )
                .child(
                    div()
                        .text_size(px(PAGE_HINT_FONT_SIZE))
                        .line_height(px(PAGE_HINT_LINE_HEIGHT))
                        .text_color(palette.muted_text)
                        .child(next_run),
                )
                .child(
                    div()
                        .text_size(px(PAGE_HINT_FONT_SIZE))
                        .line_height(px(PAGE_HINT_LINE_HEIGHT))
                        .text_color(palette.muted_text)
                        .child(last_run),
                ),
        )
        .child(routine_runs_section(routine, palette))
        .into_any_element()
}

/// 切换用量页「已用 / 剩余」模式的回调类型。
pub type ToggleRemainingHandler = Rc<dyn Fn(bool, &mut App)>;

/// 用量页：Kettu 同款双列 Hero（用量统计 + 套餐额度）+ 云厂商配额网格 + 本地预算与统计。
#[derive(IntoElement)]
pub struct UsagePage {
    pub data: UsageData,
    /// 云厂商实时配额卡片（来自 `ShellView::vendor_quotas`）。
    pub vendor_quotas: Vec<super::vendor_quota::VendorQuotaCard>,
    /// 是否正在拉取云厂商配额。
    pub vendor_quota_fetching: bool,
    /// 配额进度条是否显示「剩余」模式（`false` = 已用）。
    pub show_remaining: bool,
    /// 切换「已用 / 剩余」。
    pub on_toggle_remaining: ToggleRemainingHandler,
    /// 本机月度 token 预算（`None` 表示未设置）。
    pub budget: Option<i64>,
    /// 月度预算输入框（由壳层持有，跨重绘保留草稿）。
    pub budget_input: Entity<InputState>,
    /// 上次提交预算时的校验错误（`None` 表示没有错误）。
    pub budget_error: Option<String>,
    /// 保存输入框里的月度预算。
    pub on_save_budget: ClickHandler,
    /// 清除月度预算（回到未设置）。
    pub on_clear_budget: ClickHandler,
    pub actions: PageActions,
    /// 重新读取本地用量库与云厂商配额。
    pub on_refresh: ClickHandler,
    pub palette: ShellPalette,
    pub motion_enabled: bool,
}

impl RenderOnce for UsagePage {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = self.palette.clone();
        let selection = cx.theme().sidebar_accent;
        let on_refresh = self.on_refresh.clone();
        let refresh_button = Button::new("kettu-usage-refresh")
            .ghost()
            .small()
            .label("刷新")
            .icon(Icon::new(IconName::RefreshCw).size_4())
            .tooltip("重新读取本地 token_usage 表")
            .on_click(move |event, window, cx| on_refresh(event, window, cx));

        let badge = if self.data.error.is_some() || self.data.is_empty() {
            None
        } else {
            Some(format!(
                "累计 {} Token",
                format_tokens(self.data.all_time.total())
            ))
        };

        let is_dark = cx.theme().mode.is_dark();
        let hero_row = usage_hero_row(&self, &palette, is_dark, cx);
        let toggle_remaining = self.on_toggle_remaining.clone();
        let quota_toolbar = h_flex()
            .w_full()
            .items_center()
            .gap(px(10.))
            .child(
                TabBar::new("kettu-usage-mode")
                    .segmented()
                    .small()
                    .selected_index(usize::from(self.show_remaining))
                    .child(Tab::new().label("已用"))
                    .child(Tab::new().label("剩余"))
                    .on_click(move |idx: &usize, _, cx| toggle_remaining(*idx == 1, cx)),
            )
            .child(div().flex_1())
            .child(refresh_button);
        let quota_grid = usage_vendor_quota_grid(
            &self.vendor_quotas,
            self.show_remaining,
            self.vendor_quota_fetching,
            &self.on_refresh,
            &palette,
            is_dark,
            cx,
        );

        let local_section = if let Some(error) = self.data.error.as_deref() {
            let on_retry = self.on_refresh.clone();
            empty_state(
                IconName::TriangleAlert,
                "无法读取本地用量库",
                error,
                Some(EmptyPrimaryAction {
                    label: "重新读取",
                    icon: IconName::RefreshCw,
                    on_click: on_retry,
                }),
                self.actions.on_workbench.clone(),
                &palette,
            )
        } else if self.data.is_empty() {
            let budget_card = usage_budget_card(&self, &palette, cx);
            v_flex()
                .w_full()
                .gap(px(16.))
                .child(budget_card)
                .child(
                    div()
                        .text_size(px(PAGE_HINT_FONT_SIZE))
                        .text_color(palette.muted_text)
                        .child("本地 token_usage 表暂无记录；产生对话用量后会按 UTC 日桶自动统计在这里。"),
                )
                .into_any_element()
        } else {
            let budget_card = usage_budget_card(&self, &palette, cx);
            let daily_chart = usage_daily_chart(&self.data.daily, &palette, cx);
            v_flex()
                .w_full()
                .gap(px(18.))
                .child(budget_card)
                .child(daily_chart)
                .child(usage_totals_table(&self.data, &palette))
                .child(usage_rank_section(
                    "按 Agent（最近 7 天）",
                    &self.data.top_agents,
                    "最近 7 天还没有 Agent 维度的用量记录。",
                    &palette,
                    selection,
                ))
                .child(usage_rank_section(
                    "按模型（最近 7 天）",
                    &self.data.top_models,
                    "最近 7 天还没有模型维度的用量记录。",
                    &palette,
                    selection,
                ))
                .into_any_element()
        };

        let body = v_flex()
            .w_full()
            .gap(px(16.))
            .child(hero_row)
            .child(quota_toolbar)
            .when_some(quota_grid, |this, grid| this.child(grid))
            .child(local_section)
            .into_any_element();

        page_frame(
            "usage",
            "用量",
            "套餐额度实时监控与本地 token_usage 真实统计",
            badge,
            &palette,
            selection,
            self.motion_enabled,
            body,
        )
    }
}

/// 顶部双列 Hero：左「用量统计 + 迷你 7 日柱」，右「套餐额度 + 迷你圆环」。
fn usage_hero_row(page: &UsagePage, palette: &ShellPalette, is_dark: bool, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let sem = semantic_palette(theme);
    let card_bg = surface_elevated(theme);
    let border_col = palette.card_border.alpha(if is_dark { 0.52 } else { 0.62 });
    let fg = theme.foreground;
    let primary_blue: Hsla = sem.info;

    // 左卡：用量统计 + 7 日迷你柱状图
    let max_day = page
        .data
        .daily
        .iter()
        .map(|d| d.totals.total())
        .max()
        .unwrap_or(0)
        .max(1);
    let spark_bars = h_flex()
        .h(px(44.))
        .gap(px(4.))
        .items_end()
        .flex_shrink_0()
        .children(page.data.daily.iter().enumerate().map(|(idx, day)| {
            let total = day.totals.total();
            let h = if total == 0 {
                4.0
            } else {
                (total as f32 / max_day as f32 * 40.0).max(6.0)
            };
            let is_last = idx + 1 == page.data.daily.len();
            div()
                .w(px(6.))
                .h(px(h))
                .rounded(px(RADIUS_XS))
                .bg(if is_last && total > 0 {
                    primary_blue
                } else {
                    palette
                        .muted_text
                        .alpha(if total > 0 { 0.35 } else { 0.16 })
                })
        }));

    let left_card = v_flex()
        .flex_1()
        .min_w_0()
        .p(px(16.))
        .gap(px(10.))
        .rounded(px(RADIUS_CARD))
        .border_1()
        .border_color(border_col)
        .bg(card_bg)
        .child(
            h_flex()
                .gap(px(6.))
                .items_center()
                .text_size(px(12.))
                .text_color(palette.muted_text)
                .child(Icon::new(IconName::ChartLine).with_size(px(13.)))
                .child("用量统计"),
        )
        .child(
            h_flex()
                .w_full()
                .items_end()
                .justify_between()
                .gap(px(12.))
                .child(
                    v_flex()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            h_flex()
                                .items_baseline()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_size(px(26.))
                                        .line_height(px(30.))
                                        .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                                        .text_color(fg)
                                        .child(format_tokens(page.data.today.total())),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(palette.muted_text)
                                        .child("今天的 token"),
                                ),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(palette.muted_text)
                                .child(format!(
                                    "累计 {} · {} 条记录",
                                    format_tokens(page.data.all_time.total()),
                                    page.data.all_time.records
                                )),
                        ),
                )
                .child(spark_bars),
        );

    // 右卡：套餐额度 + 最多 4 个迷你进度圆环 + `+N`
    let cards_with_windows: Vec<&super::vendor_quota::VendorQuotaCard> = page
        .vendor_quotas
        .iter()
        .filter(|c| !c.windows.is_empty())
        .collect();
    let warn_windows = cards_with_windows
        .iter()
        .flat_map(|c| &c.windows)
        .filter(|w| w.used_percent >= 80.0)
        .count();
    let hero_number = if warn_windows > 0 {
        warn_windows
    } else {
        cards_with_windows.len()
    };
    let hero_label = if warn_windows > 0 {
        "个窗口已超过 80%"
    } else if page.vendor_quota_fetching && cards_with_windows.is_empty() {
        "正在读取云端配额…"
    } else {
        "个已连接的套餐"
    };
    let overflow = cards_with_windows.len().saturating_sub(4);
    let mini_rings = h_flex()
        .gap(px(8.))
        .items_center()
        .flex_shrink_0()
        .children(cards_with_windows.iter().take(4).map(|card| {
            let pct = card.windows[0].used_percent;
            let disp = if page.show_remaining {
                (100.0 - pct).clamp(0.0, 100.0)
            } else {
                pct.clamp(0.0, 100.0)
            };
            let color = super::vendor_quota::limit_color(pct, is_dark);
            let icon_id = card.id.strip_prefix("opencode:").unwrap_or(&card.id);
            let fg = cx.theme().foreground;
            v_flex()
                .items_center()
                .gap(px(3.))
                .child(
                    div()
                        .relative()
                        .size(px(38.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            ProgressCircle::new(SharedString::from(format!(
                                "usage-mini-ring-{}",
                                card.id
                            )))
                            .value(disp)
                            .color(color)
                            .with_size(px(38.)),
                        )
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(super::workbench::agent_icon::agent_icon_for_theme(
                                    icon_id,
                                    px(15.),
                                    fg,
                                )),
                        ),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(palette.muted_text)
                        .child(format!("{disp:.0}%")),
                )
        }))
        .when(overflow > 0, |this| {
            this.child(
                v_flex()
                    .items_center()
                    .gap(px(3.))
                    .child(
                        div()
                            .size(px(36.))
                            .rounded_full()
                            .border_1()
                            .border_color(border_col)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.))
                            .text_color(palette.muted_text)
                            .child(format!("+{overflow}")),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(palette.muted_text)
                            .child("更多"),
                    ),
            )
        });

    let right_card = v_flex()
        .flex_1()
        .min_w_0()
        .p(px(16.))
        .gap(px(10.))
        .rounded(px(RADIUS_CARD))
        .border_1()
        .border_color(border_col)
        .bg(card_bg)
        .child(
            h_flex()
                .gap(px(6.))
                .items_center()
                .text_size(px(12.))
                .text_color(palette.muted_text)
                .child(Icon::new(IconName::Gauge).with_size(px(13.)))
                .child("套餐额度"),
        )
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(
                    v_flex()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            h_flex()
                                .items_baseline()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_size(px(26.))
                                        .line_height(px(30.))
                                        .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                                        .text_color(if warn_windows > 0 { sem.warning } else { fg })
                                        .child(hero_number.to_string()),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(palette.muted_text)
                                        .child(hero_label),
                                ),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(palette.muted_text)
                                .child(if page.vendor_quota_fetching {
                                    "正在同步各厂商只读接口…"
                                } else {
                                    "来自本机登录态与只读配额接口"
                                }),
                        ),
                )
                .child(mini_rings),
        );

    h_flex()
        .w_full()
        .gap(px(12.))
        .child(left_card)
        .child(right_card)
        .into_any_element()
}

/// 2 列云厂商实时配额卡片网格（复用 `ShellView::vendor_quotas` 真实数据）。
fn usage_vendor_quota_grid(
    cards: &[super::vendor_quota::VendorQuotaCard],
    show_remaining: bool,
    fetching: bool,
    on_refresh: &ClickHandler,
    palette: &ShellPalette,
    is_dark: bool,
    cx: &App,
) -> Option<AnyElement> {
    if cards.is_empty() && !fetching {
        return None;
    }
    if cards.is_empty() {
        return Some(
            div()
                .w_full()
                .py(px(18.))
                .text_size(px(PAGE_HINT_FONT_SIZE))
                .text_color(palette.muted_text)
                .child("正在读取本机登录态对应的云厂商套餐额度…")
                .into_any_element(),
        );
    }

    let card_bg = surface_elevated(cx.theme());
    let border_col = palette.card_border.alpha(if is_dark { 0.52 } else { 0.62 });
    let fg = cx.theme().foreground;
    let track_bg = palette.muted_text.alpha(if is_dark { 0.22 } else { 0.14 });
    let err_bg = cx.theme().danger.alpha(0.12);
    let err_fg = cx.theme().danger;

    let render_card = |card: &super::vendor_quota::VendorQuotaCard| -> AnyElement {
        let icon_id = card.id.strip_prefix("opencode:").unwrap_or(&card.id);
        let has_error_only =
            card.windows.is_empty() && card.balances.is_empty() && card.error.is_some();
        let mut el = v_flex()
            .flex_1()
            .min_w_0()
            .p(px(14.))
            .gap(px(10.))
            .rounded(px(RADIUS_CARD))
            .border_1()
            .border_color(border_col)
            .bg(card_bg)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .child(super::workbench::agent_icon::agent_icon_for_theme(
                        icon_id,
                        px(18.),
                        fg,
                    ))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(14.))
                            .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                            .text_color(fg)
                            .child(card.title.clone()),
                    )
                    .when(has_error_only, |h| {
                        h.child(
                            div()
                                .flex_shrink_0()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(px(RADIUS_SM))
                                .bg(err_bg)
                                .text_size(px(CAPTION_FONT_SIZE))
                                .text_color(err_fg)
                                .child("读取失败"),
                        )
                    })
                    .when(!has_error_only && !card.subtitle.is_empty(), |h| {
                        h.child(
                            div()
                                .flex_shrink_0()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(px(RADIUS_SM))
                                .bg(palette.muted_text.alpha(0.12))
                                .text_size(px(CAPTION_FONT_SIZE))
                                .text_color(palette.muted_text)
                                .child(card.subtitle.clone()),
                        )
                    }),
            );

        if has_error_only {
            let on_retry = on_refresh.clone();
            el = el.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(err_fg)
                            .child(card.error.clone().unwrap_or_default()),
                    )
                    .child(
                        Button::new(SharedString::from(format!("usage-retry-{}", card.id)))
                            .outline()
                            .xsmall()
                            .label("重试")
                            .on_click(move |ev, w, cx| on_retry(ev, w, cx)),
                    ),
            );
        } else {
            let mut last_scope: Option<&str> = None;
            for win in &card.windows {
                if let Some(scope) = win.scope.as_deref() {
                    if last_scope != Some(scope) {
                        el = el.child(
                            div()
                                .pt(px(if last_scope.is_some() { 4. } else { 0. }))
                                .text_size(px(11.5))
                                .font_weight(FontWeight(WEIGHT_MEDIUM))
                                .text_color(palette.muted_text)
                                .child(scope.to_string()),
                        );
                        last_scope = Some(scope);
                    }
                }
                let disp = if show_remaining {
                    (100.0 - win.used_percent).clamp(0.0, 100.0)
                } else {
                    win.used_percent.clamp(0.0, 100.0)
                };
                let bar_color = super::vendor_quota::limit_color(win.used_percent, is_dark);
                let hint_text = win.reset_hint.as_deref().map(|h| {
                    if h.contains("重置") || h.contains("开始") {
                        h.to_string()
                    } else {
                        format!("{h}重置")
                    }
                });
                el = el.child(
                    h_flex()
                        .w_full()
                        .gap(px(10.))
                        .items_center()
                        .child(
                            div()
                                .w(px(44.))
                                .flex_shrink_0()
                                .text_size(px(12.))
                                .text_color(palette.muted_text)
                                .child(win.label.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .h(px(6.))
                                .rounded(px(RADIUS_XS))
                                .bg(track_bg)
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(relative((disp / 100.0).clamp(0.0, 1.0)))
                                        .rounded(px(RADIUS_XS))
                                        .bg(bar_color),
                                ),
                        )
                        .child(
                            div()
                                .w(px(34.))
                                .flex_shrink_0()
                                .text_right()
                                .text_size(px(12.))
                                .font_weight(FontWeight(WEIGHT_MEDIUM))
                                .text_color(fg)
                                .child(format!("{disp:.0}%")),
                        )
                        .when_some(hint_text, |r, hint| {
                            r.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.))
                                    .text_color(palette.muted_text)
                                    .child(hint),
                            )
                        }),
                );
            }
            for bal in &card.balances {
                el = el.child(
                    h_flex()
                        .w_full()
                        .gap(px(12.))
                        .items_center()
                        .child(
                            div()
                                .w(px(64.))
                                .flex_shrink_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(palette.muted_text)
                                .child(bal.label.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight(WEIGHT_MEDIUM))
                                .text_color(if bal.amount < 0.0 { err_fg } else { fg })
                                .child(bal.formatted_value()),
                        ),
                );
            }
        }
        el.into_any_element()
    };

    let mut rows = Vec::new();
    for chunk in cards.chunks(2) {
        let mut row = h_flex().w_full().items_start().gap(px(12.));
        for card in chunk {
            row = row.child(render_card(card));
        }
        if chunk.len() == 1 {
            row = row.child(div().flex_1());
        }
        rows.push(row);
    }
    Some(
        v_flex()
            .w_full()
            .gap(px(12.))
            .children(rows)
            .into_any_element(),
    )
}

/// 柱状图柱体的最大高度（逻辑像素）。
const USAGE_BAR_MAX_HEIGHT: f32 = 116.0;
/// 非零用量柱体的最小可见高度（避免小用量日看起来像没记录）。
const USAGE_BAR_MIN_HEIGHT: f32 = 4.0;

/// 日期键 `YYYY-MM-DD` 的短标签 `MM-DD`；不是合法日期键时原样返回。
fn short_day_label(date: &str) -> &str {
    date.get(5..)
        .filter(|rest| !rest.is_empty())
        .unwrap_or(date)
}

/// 堆叠柱的一段：高度为 0 的段不画。
fn usage_bar_segment(height: f32, color: Hsla) -> Option<AnyElement> {
    (height > 0.0).then(|| div().w_full().h(px(height)).bg(color).into_any_element())
}

/// 最近 7 天的堆叠柱状图：每一天一根柱（输入 / 输出 / 缓存），X 轴是真实 UTC 日期。
///
/// 没有记录的日子保留零柱与真实日期，不跳过、不伪造；整段 7 天为零时给出明确提示。
fn usage_daily_chart(days: &[UsageDay], palette: &ShellPalette, cx: &App) -> AnyElement {
    let input_color = cx.theme().primary.alpha(0.82);
    let output_color = cx.theme().info;
    let cache_color = palette.muted_text.alpha(0.42);
    let max_total = days
        .iter()
        .map(|day| day.totals.total().max(0))
        .max()
        .unwrap_or(0);
    let all_zero = max_total <= 0;
    let last_index = days.len().saturating_sub(1);

    let legend_dot = |color: Hsla, label: &'static str| {
        h_flex()
            .items_center()
            .gap(px(4.))
            .child(div().size(px(8.)).rounded_full().bg(color))
            .child(
                div()
                    .text_size(px(PAGE_HINT_FONT_SIZE))
                    .line_height(px(PAGE_HINT_LINE_HEIGHT))
                    .text_color(palette.muted_text)
                    .child(label),
            )
    };

    let legend = h_flex()
        .items_center()
        .gap(px(12.))
        .child(legend_dot(input_color, "输入"))
        .child(legend_dot(output_color, "输出"))
        .child(legend_dot(cache_color, "缓存"));

    let mut columns = h_flex().w_full().items_end().gap(px(8.));
    if days.is_empty() {
        columns = columns.child(
            div()
                .text_size(px(PAGE_HINT_FONT_SIZE))
                .line_height(px(PAGE_HINT_LINE_HEIGHT))
                .text_color(palette.muted_text)
                .child("还没有可展示的每日用量。"),
        );
    } else {
        for (index, day) in days.iter().enumerate() {
            let totals = day.totals;
            let total = totals.total().max(0);
            let bar_height = if total > 0 && max_total > 0 {
                ((total as f64 / max_total as f64) * USAGE_BAR_MAX_HEIGHT as f64)
                    .clamp(USAGE_BAR_MIN_HEIGHT as f64, USAGE_BAR_MAX_HEIGHT as f64)
                    as f32
            } else {
                0.0
            };
            let cache = totals.cache_read.max(0) + totals.cache_write.max(0);
            let segment_height = |value: i64| -> f32 {
                if total > 0 && value > 0 {
                    bar_height * (value as f32 / total as f32)
                } else {
                    0.0
                }
            };
            let is_today = index == last_index;
            let mut bar = v_flex()
                .w(px(28.))
                .rounded_t(px(4.))
                .overflow_hidden()
                .justify_end();
            if let Some(segment) = usage_bar_segment(segment_height(totals.input), input_color) {
                bar = bar.child(segment);
            }
            if let Some(segment) = usage_bar_segment(segment_height(totals.output), output_color) {
                bar = bar.child(segment);
            }
            if let Some(segment) = usage_bar_segment(segment_height(cache), cache_color) {
                bar = bar.child(segment);
            }
            let date_label = if is_today {
                format!("{} 今天", short_day_label(&day.date))
            } else {
                short_day_label(&day.date).to_string()
            };
            columns = columns.child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(PAGE_CAPTION_FONT_SIZE))
                            .line_height(px(PAGE_CAPTION_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                            .text_color(if total > 0 {
                                palette.text
                            } else {
                                palette.muted_text
                            })
                            .child(format_tokens(total)),
                    )
                    .child(
                        v_flex()
                            .h(px(USAGE_BAR_MAX_HEIGHT))
                            .w_full()
                            .items_center()
                            .justify_end()
                            .rounded(px(RADIUS_SM))
                            .bg(palette.muted_text.alpha(0.07))
                            .child(bar),
                    )
                    .child(
                        div()
                            .text_size(px(PAGE_CAPTION_FONT_SIZE))
                            .line_height(px(PAGE_CAPTION_LINE_HEIGHT))
                            .font_weight(FontWeight(if is_today {
                                WEIGHT_MEDIUM
                            } else {
                                WEIGHT_NORMAL
                            }))
                            .text_color(if is_today {
                                palette.text
                            } else {
                                palette.muted_text
                            })
                            .child(date_label),
                    ),
            );
        }
    }

    v_flex()
        .w_full()
        .gap(px(10.))
        .p(px(14.))
        .rounded(px(RADIUS_LG))
        .bg(palette.card_bg)
        .border_1()
        .border_color(palette.card_border)
        .shadow(vec![palette.card_shadow.clone()])
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(HEADING_FONT_SIZE))
                        .line_height(px(HEADING_FONT_SIZE * UI_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                        .child("最近 7 天每日用量（UTC 日桶）"),
                )
                .child(legend),
        )
        .when(all_zero, |this| {
            this.child(
                div()
                    .text_size(px(PAGE_HINT_FONT_SIZE))
                    .line_height(px(PAGE_HINT_LINE_HEIGHT))
                    .text_color(palette.muted_text)
                    .child("最近 7 天没有用量记录；每一列仍是真实的 UTC 日期。"),
            )
        })
        .child(columns)
        .into_any_element()
}

/// 月度预算卡片：已配置时是真实进度环（本月合计 vs 预算）；未配置时是诚实的未设置提示。
fn usage_budget_card(page: &UsagePage, palette: &ShellPalette, cx: &App) -> AnyElement {
    let primary = cx.theme().primary;
    let warning = cx.theme().warning;
    let danger = cx.theme().danger;
    let used = page.data.month_to_date.total().max(0);
    let budget = page.budget.filter(|value| *value > 0);
    let month_suffix = if page.data.month_key.is_empty() {
        String::new()
    } else {
        format!("（{}）", page.data.month_key)
    };

    let ring_value = budget_ring_value(used, budget).unwrap_or(0.0);
    let ring_color = match budget_level(used, budget) {
        Some(BudgetLevel::Over) => danger,
        Some(BudgetLevel::Warning) => warning,
        _ if budget.is_some() => primary,
        _ => palette.muted_text,
    };
    let ring = ProgressCircle::new("kettu-usage-budget-ring")
        .value(ring_value)
        .color(ring_color)
        .size(px(120.))
        .child(
            v_flex()
                .items_center()
                .gap(px(1.))
                .child(
                    div()
                        .text_size(px(PAGE_CARD_VALUE_FONT_SIZE))
                        .line_height(px(PAGE_CARD_VALUE_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_MEDIUM))
                        .child(budget_percent_label(used, budget)),
                )
                .child(
                    div()
                        .text_size(px(PAGE_HINT_FONT_SIZE))
                        .line_height(px(PAGE_HINT_LINE_HEIGHT))
                        .text_color(palette.muted_text)
                        .child(if budget.is_some() {
                            "已用"
                        } else {
                            "未设置"
                        }),
                ),
        );

    let (value_text, hint_text) = match budget {
        Some(budget) => (
            budget_summary_text(used, budget),
            "预算只与本机 token_usage 表的本月合计比较，不拦截任何请求，也不代表任何厂商的配额。"
                .to_string(),
        ),
        None => (
            format!("本月已用 {}", format_tokens(used)),
            "尚未设置月度 token 预算：填写下方的月度上限后，这里会显示本月已用与预算的进度环。预算只在本机计算，不影响任何请求。"
                .to_string(),
        ),
    };

    let on_save = page.on_save_budget.clone();
    let save_button = Button::new("kettu-usage-budget-save")
        .primary()
        .small()
        .label("保存预算")
        .on_click(move |event, window, cx| on_save(event, window, cx));
    let on_clear = page.on_clear_budget.clone();
    let clear_button = Button::new("kettu-usage-budget-clear")
        .ghost()
        .small()
        .label("清除预算")
        .on_click(move |event, window, cx| on_clear(event, window, cx));

    let mut controls = h_flex()
        .items_center()
        .gap(px(8.))
        .child(
            Input::new(&page.budget_input)
                .small()
                .cleanable(true)
                .w(px(240.)),
        )
        .child(save_button);
    if budget.is_some() {
        controls = controls.child(clear_button);
    }

    v_flex()
        .w_full()
        .gap(px(10.))
        .p(px(14.))
        .rounded(px(RADIUS_LG))
        .bg(palette.card_bg)
        .border_1()
        .border_color(palette.card_border)
        .shadow(vec![palette.card_shadow.clone()])
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(HEADING_FONT_SIZE))
                        .line_height(px(HEADING_FONT_SIZE * UI_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                        .child(format!("月度预算{month_suffix}")),
                )
                .child(
                    div()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded_full()
                        .bg(palette.muted_text.alpha(0.12))
                        .text_size(px(PAGE_CAPTION_FONT_SIZE))
                        .line_height(px(PAGE_CAPTION_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_MEDIUM))
                        .text_color(palette.muted_text)
                        .child("本机统计"),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(16.))
                .child(ring)
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(PAGE_CARD_VALUE_FONT_SIZE))
                                .line_height(px(PAGE_CARD_VALUE_LINE_HEIGHT))
                                .font_weight(FontWeight(WEIGHT_MEDIUM))
                                .child(value_text),
                        )
                        .child(
                            div()
                                .text_size(px(PAGE_HINT_FONT_SIZE))
                                .line_height(px(PAGE_HINT_LINE_HEIGHT))
                                .text_color(palette.muted_text)
                                .child(hint_text),
                        )
                        .child(controls),
                ),
        )
        .when_some(page.budget_error.clone(), |this, error| {
            this.child(
                div()
                    .text_size(px(PAGE_HINT_FONT_SIZE))
                    .line_height(px(PAGE_HINT_LINE_HEIGHT))
                    .text_color(danger)
                    .child(error),
            )
        })
        .into_any_element()
}

/// token 数的紧凑展示：万位以上用 `k` / `M`，避免长数字撑破列宽。
fn format_tokens(value: i64) -> String {
    let value = value.max(0);
    if value >= 1_000_000 {
        format!("{:.1}M", value as f64 / 1_000_000.0)
    } else if value >= 10_000 {
        format!("{:.1}k", value as f64 / 1_000.0)
    } else {
        value.to_string()
    }
}

/// 侧栏「用量」行的紧凑徽标：零用量不显示，万位以上用中文「万 / 亿」。
///
/// 与用量页的 [`format_tokens`] 不同，这里按中文界面习惯展示（例如 `1.2万`、
/// `3.3亿`），避免长数字撑破侧栏行宽；零或负数返回 `None`，不显示假徽标。
pub fn format_usage_badge(total: i64) -> Option<String> {
    if total <= 0 {
        return None;
    }
    if total < 10_000 {
        return Some(total.to_string());
    }
    let wan = (total as f64 / 10_000.0 * 10.0).round() / 10.0;
    if wan < 10_000.0 {
        return Some(format!("{}万", trim_one_decimal(wan)));
    }
    let yi = (total as f64 / 100_000_000.0 * 10.0).round() / 10.0;
    Some(format!("{}亿", trim_one_decimal(yi)))
}

/// 保留一位小数并去掉多余的 `.0`。
fn trim_one_decimal(value: f64) -> String {
    if (value - value.round()).abs() < 1e-9 {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    }
}

/// 「范围 × 输入 / 输出 / 缓存 / 合计」的一行统计。
fn usage_totals_row(
    label: &str,
    cells: [String; 5],
    palette: &ShellPalette,
    header: bool,
) -> AnyElement {
    let row = h_flex()
        .w_full()
        .items_center()
        .gap(px(8.))
        .px(px(12.))
        .py(px(7.));
    let row = if header {
        row.text_size(px(PAGE_HINT_FONT_SIZE))
            .line_height(px(PAGE_HINT_LINE_HEIGHT))
            .font_weight(FontWeight(WEIGHT_MEDIUM))
            .text_color(palette.muted_text)
    } else {
        row.text_size(px(PAGE_ROW_FONT_SIZE))
            .line_height(px(PAGE_ROW_LINE_HEIGHT))
            .font_weight(FontWeight(WEIGHT_NORMAL))
    };
    let mut row = row.child(div().w(px(96.)).child(label.to_string()));
    for cell in cells {
        row = row.child(div().flex_1().text_right().child(cell));
    }
    row.into_any_element()
}

/// 累计 / 今天 / 最近 7 天的明细表。
fn usage_totals_table(data: &UsageData, palette: &ShellPalette) -> AnyElement {
    let rows = [
        ("今天", data.today),
        ("最近 7 天", data.last_7_days),
        ("累计", data.all_time),
    ];
    let mut table = v_flex()
        .w_full()
        .rounded(px(RADIUS_LG))
        .bg(palette.card_bg)
        .border_1()
        .border_color(palette.card_border)
        .shadow(vec![palette.card_shadow.clone()])
        .overflow_hidden()
        .child(usage_totals_row(
            "范围",
            [
                "输入".to_string(),
                "输出".to_string(),
                "缓存读".to_string(),
                "缓存写".to_string(),
                "合计".to_string(),
            ],
            palette,
            true,
        ));
    for (label, totals) in rows {
        table = table.child(usage_totals_row(
            label,
            [
                format_tokens(totals.input),
                format_tokens(totals.output),
                format_tokens(totals.cache_read),
                format_tokens(totals.cache_write),
                format_tokens(totals.total()),
            ],
            palette,
            false,
        ));
    }
    table.into_any_element()
}

/// 榜单区块：标题 + 最多 [`USAGE_TOP_ENTRIES`] 行「名称 / 合计 / 输入 · 输出」。
fn usage_rank_section(
    title: &str,
    entries: &[UsageEntry],
    empty_hint: &str,
    palette: &ShellPalette,
    _selection: Hsla,
) -> AnyElement {
    let list_body = if entries.is_empty() {
        div()
            .text_size(px(PAGE_HINT_FONT_SIZE))
            .line_height(px(PAGE_HINT_LINE_HEIGHT))
            .text_color(palette.muted_text)
            .child(empty_hint.to_string())
            .into_any_element()
    } else {
        let mut card = v_flex()
            .w_full()
            .rounded(px(RADIUS_LG))
            .bg(palette.card_bg)
            .border_1()
            .border_color(palette.card_border)
            .shadow(vec![palette.card_shadow.clone()])
            .overflow_hidden();
        for (index, entry) in entries.iter().enumerate() {
            let is_last = index + 1 == entries.len();
            card = card.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(7.))
                    .when(!is_last, |el| {
                        el.border_b_1().border_color(palette.muted_text.alpha(0.08))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(PAGE_ROW_FONT_SIZE))
                            .line_height(px(PAGE_ROW_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_NORMAL))
                            .child(entry.label.clone()),
                    )
                    .child(
                        div()
                            .w(px(88.))
                            .text_right()
                            .text_size(px(PAGE_ROW_FONT_SIZE))
                            .line_height(px(PAGE_ROW_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                            .child(format_tokens(entry.totals.total())),
                    )
                    .child(
                        div()
                            .w(px(150.))
                            .text_right()
                            .text_size(px(PAGE_HINT_FONT_SIZE))
                            .line_height(px(PAGE_HINT_LINE_HEIGHT))
                            .text_color(palette.muted_text)
                            .child(format!(
                                "输入 {} · 输出 {}",
                                format_tokens(entry.totals.input),
                                format_tokens(entry.totals.output)
                            )),
                    ),
            );
        }
        card.into_any_element()
    };
    v_flex()
        .w_full()
        .gap(px(8.))
        .child(
            div()
                .text_size(px(HEADING_FONT_SIZE))
                .line_height(px(HEADING_FONT_SIZE * UI_LINE_HEIGHT))
                .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                .child(title.to_string()),
        )
        .child(list_body)
        .into_any_element()
}

/// Bot 页：把侧栏的 Bot 名称列表变成「绑定 Agent 与开场提示词的快捷启动器」。
#[derive(IntoElement)]
pub struct BotPage {
    pub bots: Vec<BotEntry>,
    /// 可选 Agent 预设（来自本地 Agent 目录）。
    pub presets: Vec<AgentPresetChoice>,
    /// 每个 Bot 的开场提示词输入框（由壳层持有，跨重绘保留草稿）。
    pub prompt_inputs: BTreeMap<String, Entity<TextareaState>>,
    /// 当前是否有可用的活动工作区；没有时「开始会话」禁用并给出说明。
    pub can_launch: bool,
    pub actions: BotPageActions,
    pub palette: ShellPalette,
    pub motion_enabled: bool,
}

impl RenderOnce for BotPage {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = self.palette.clone();
        let selection = cx.theme().sidebar_accent;
        let body = if self.bots.is_empty() {
            let on_add = self.actions.on_add.clone();
            let empty_hint = format!(
                "新增 Bot 时会自动分配默认 Agent（{DEFAULT_BOT_AGENT_PRESET}）。之后可以给它换 Agent、写开场提示词，并用「开始会话」在工作台新开一个对话。"
            );
            empty_state(
                IconName::Bot,
                "还没有 Bot",
                &empty_hint,
                Some(EmptyPrimaryAction {
                    label: "新增 Bot",
                    icon: IconName::Plus,
                    on_click: Rc::new(move |event, window, cx| on_add(event, window, cx)),
                }),
                self.actions.on_workbench.clone(),
                &palette,
            )
        } else {
            let mut list = v_flex().w_full().gap(px(6.));
            for bot in &self.bots {
                list = list.child(bot_row(
                    bot,
                    self.prompt_inputs.get(&bot.name),
                    &self.presets,
                    self.can_launch,
                    &self.actions,
                    &palette,
                ));
            }
            if !self.can_launch {
                list = list.child(
                    div()
                        .w_full()
                        .text_size(px(PAGE_HINT_FONT_SIZE))
                        .line_height(px(PAGE_HINT_LINE_HEIGHT))
                        .text_color(palette.muted_text)
                        .child(
                        "还没有可用的工作区：先到「工作台」添加并选中一个工作区，再回来开始会话。",
                    ),
                );
            }
            let on_add = self.actions.on_add.clone();
            list.child(
                h_flex().child(
                    Button::new("kettu-bot-page-add")
                        .ghost()
                        .small()
                        .label("新增 Bot")
                        .icon(Icon::new(IconName::Plus).size_4())
                        .on_click(move |event, window, cx| on_add(event, window, cx)),
                ),
            )
            .into_any_element()
        };

        page_frame(
            "bot",
            "Bot",
            "绑定 Agent 与开场提示词的快捷启动器：开始会话时在工作台新开一个对话并自动发送提示词",
            Some(format!("{} 个", self.bots.len())),
            &palette,
            selection,
            self.motion_enabled,
            body,
        )
    }
}

/// 一行 Bot：名称 + Agent 预设下拉 + 开始会话 + 移除，下方是该 Bot 的开场提示词。
fn bot_row(
    bot: &BotEntry,
    prompt_input: Option<&Entity<TextareaState>>,
    presets: &[AgentPresetChoice],
    can_launch: bool,
    actions: &BotPageActions,
    palette: &ShellPalette,
) -> AnyElement {
    let preset_label = presets
        .iter()
        .find(|choice| choice.id == bot.agent_preset)
        .map(|choice| choice.label.clone())
        .unwrap_or_else(|| bot.agent_preset.clone());
    let mut choices = presets.to_vec();
    if !choices.iter().any(|choice| choice.id == bot.agent_preset) {
        choices.insert(
            0,
            AgentPresetChoice {
                id: bot.agent_preset.clone(),
                label: bot.agent_preset.clone(),
            },
        );
    }
    let current = bot.agent_preset.clone();
    let on_select = actions.on_select_preset.clone();
    let select_name = bot.name.clone();
    let preset_button = Button::new(ElementId::Name(SharedString::from(format!(
        "kettu-bot-preset-{}",
        bot.name
    ))))
    .ghost()
    .small()
    .label(format!("Agent：{preset_label}"))
    .icon(Icon::new(IconName::Cpu).size_4())
    .dropdown_caret(true)
    .dropdown_menu(move |menu, _, _| {
        choices.iter().fold(menu, |menu, choice| {
            let on_select = on_select.clone();
            let bot_name = select_name.clone();
            let preset = choice.id.clone();
            menu.item(
                PopupMenuItem::new(choice.label.clone())
                    .checked(choice.id == current)
                    .on_click(move |event, window, cx| {
                        on_select(event, window, cx, bot_name.clone(), preset.clone());
                    }),
            )
        })
    });

    let on_launch = actions.on_launch.clone();
    let launch_name = bot.name.clone();
    let launch = Button::new(ElementId::Name(SharedString::from(format!(
        "kettu-bot-launch-{}",
        bot.name
    ))))
    .primary()
    .xsmall()
    .label("开始会话")
    .icon(Icon::new(IconName::Sparkles).size_3());
    let launch = if can_launch {
        launch.on_click(move |event, window, cx| on_launch(event, window, cx, launch_name.clone()))
    } else {
        launch
            .disabled(true)
            .tooltip("先在工作台添加并选中一个工作区")
    };

    let remove = actions.on_remove.clone();
    let remove_name = bot.name.clone();
    let mut card = v_flex()
        .w_full()
        .gap(px(8.))
        .p(px(14.))
        .rounded(px(RADIUS_LG))
        .bg(palette.card_bg)
        .border_1()
        .border_color(palette.card_border)
        .shadow(vec![palette.card_shadow.clone()])
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(8.))
                .child(Icon::new(IconName::Bot).size_4())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(PAGE_ROW_FONT_SIZE))
                        .line_height(px(PAGE_ROW_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_NORMAL))
                        .child(bot.name.clone()),
                )
                .child(preset_button)
                .child(launch)
                .child(
                    Button::new(ElementId::Name(SharedString::from(format!(
                        "kettu-bot-remove-{}",
                        bot.name
                    ))))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::X).size_3())
                    .tooltip("移除 Bot")
                    .on_click(move |event, window, cx| {
                        remove(event, window, cx, remove_name.clone())
                    }),
                ),
        );
    if let Some(input) = prompt_input {
        card = card.child(
            Textarea::new(input)
                .h(px(56.))
                .w_full()
                .text_size(px(PAGE_ROW_FONT_SIZE))
                .line_height(px(PAGE_ROW_LINE_HEIGHT)),
        );
    }
    card.into_any_element()
}

#[cfg(test)]
mod tests {
    use agents_db::{day_start_ms, Db, TokenUsage, TokenUsageRepo, DAY_MS};

    use super::{
        board_session_matches_query, board_status_counts, board_workspace_options, budget_level,
        budget_percent, budget_percent_label, budget_ring_value, budget_summary_text,
        filter_board_sessions, format_bytes, format_relative_time, format_tokens,
        format_usage_badge, load_usage_snapshot, map_artifact_entries, map_daily_buckets,
        map_session_board, month_start_ms, overview_session_meta, parse_monthly_budget_input,
        resolve_overview_session, resolve_overview_workspace, scan_workspace_artifacts,
        session_status_label, short_day_label, ArtifactEntry, BoardSession, BoardSort,
        BoardStatusFilter, BoardViewState, BudgetLevel, OverviewData, OverviewSession,
        OverviewWorkspace, SessionBoardData, TokenTotals, UsageDay, SESSION_BOARD_MAX_ENTRIES,
        USAGE_DAILY_DAYS,
    };

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn memory_repo() -> Result<TokenUsageRepo, Box<dyn std::error::Error>> {
        let db = Db::open_in_memory()?;
        db.migrate()?;
        Ok(TokenUsageRepo::new(db))
    }

    #[test]
    fn overview_snapshot_is_plain_data() {
        let overview = OverviewData {
            enabled_plugins: 2,
            agents: 3,
            workspace: Some(OverviewWorkspace {
                name: "melody".to_string(),
                path: Some("/tmp/melody".to_string()),
            }),
            session: None,
            board: SessionBoardData::default(),
        };
        assert_eq!(overview.enabled_plugins, 2);
        assert_eq!(overview.agents, 3);
        assert_eq!(
            overview.workspace.as_ref().map(|w| w.name.as_str()),
            Some("melody")
        );
        assert_eq!(
            overview.workspace.as_ref().and_then(|w| w.path.as_deref()),
            Some("/tmp/melody")
        );
        assert!(overview.session.is_none());
        assert!(overview.board.sessions.is_empty());
    }

    #[test]
    fn overview_cards_resolve_real_names_and_honest_fallbacks() -> TestResult {
        use agents_db::{Session, Workspace};

        let mut workspace = Workspace::new("melody", "/tmp/melody");
        workspace.id = "ws-1".to_string();

        let mut named = Session::new("ws-1", "claude-code", "实现总览卡片");
        named.id = "s-1".to_string();

        let mut untitled = Session::new("ws-1", "codex", "  ");
        untitled.id = "s-2".to_string();

        let workspaces = [workspace];
        let sessions = [named, untitled];

        let workspace_card = resolve_overview_workspace(Some("ws-1"), &workspaces)
            .ok_or("有工作区 id 必须解析出卡片")?;
        assert_eq!(workspace_card.name, "melody");
        assert_eq!(workspace_card.path.as_deref(), Some("/tmp/melody"));
        assert!(resolve_overview_workspace(None, &workspaces).is_none());

        let missing_workspace = resolve_overview_workspace(Some("ws-missing"), &workspaces)
            .ok_or("记录缺失仍要如实显示")?;
        assert_eq!(missing_workspace.name, "未知工作区");
        assert!(missing_workspace.path.is_none());

        let session_card = resolve_overview_session(Some("s-1"), &sessions, &workspaces)
            .ok_or("有会话 id 必须解析出卡片")?;
        assert_eq!(session_card.title, "实现总览卡片");
        assert_eq!(session_card.workspace_name, "melody");
        assert_eq!(session_card.agent.as_deref(), Some("claude-code"));
        assert_eq!(
            overview_session_meta(&session_card),
            "工作区 melody · Agent claude-code"
        );
        assert!(resolve_overview_session(None, &sessions, &workspaces).is_none());

        let untitled_card = resolve_overview_session(Some("s-2"), &sessions, &workspaces)
            .ok_or("空标题会话仍要如实显示")?;
        assert_eq!(untitled_card.title, "未命名会话");
        assert_eq!(untitled_card.workspace_name, "melody");
        assert_eq!(untitled_card.agent.as_deref(), Some("codex"));

        let missing_session = resolve_overview_session(Some("s-missing"), &sessions, &workspaces)
            .ok_or("记录缺失仍要如实显示")?;
        assert_eq!(missing_session.title, "未命名会话");
        assert_eq!(missing_session.workspace_name, "未知工作区");
        assert!(missing_session.agent.is_none());
        assert_eq!(overview_session_meta(&missing_session), "工作区 未知工作区");
        assert_eq!(
            missing_session,
            OverviewSession {
                title: "未命名会话".to_string(),
                workspace_name: "未知工作区".to_string(),
                agent: None,
            }
        );
        Ok(())
    }

    #[test]
    fn session_board_maps_workspaces_statuses_and_order() -> TestResult {
        use agents_db::{Session, SessionStatus, Workspace};
        use std::collections::HashMap;

        let mut workspace_a = Workspace::new("melody", "/tmp/melody");
        workspace_a.id = "ws-a".to_string();
        let mut workspace_b = Workspace::new("kettu", "/tmp/kettu");
        workspace_b.id = "ws-b".to_string();

        let mut running = Session::new("ws-a", "claude-code", "实现预览");
        running.id = "s-running".to_string();
        running.updated_at = 300;
        running.status = SessionStatus::Idle;

        let mut waiting = Session::new("ws-b", "codex", "等待审批");
        waiting.id = "s-waiting".to_string();
        waiting.updated_at = 200;
        waiting.status = SessionStatus::WaitingApproval;

        let mut failed = Session::new("ws-a", "claude-code", "  ");
        failed.id = "s-failed".to_string();
        failed.updated_at = 100;
        failed.status = SessionStatus::Error;

        let mut child = Session::new("ws-a", "claude-code", "子会话");
        child.id = "s-child".to_string();
        child.parent_session_id = Some("s-running".to_string());
        child.updated_at = 999;

        let mut orphan = Session::new("ws-missing", "codex", "孤儿会话");
        orphan.id = "s-orphan".to_string();
        orphan.updated_at = 50;

        let mut live = HashMap::new();
        live.insert("s-running".to_string(), SessionStatus::Running);

        let board = map_session_board(
            &[workspace_a, workspace_b],
            &[running, waiting, failed, child, orphan],
            &live,
            10,
        );
        assert_eq!(board.len(), 4, "委托子会话不进入看板");
        assert_eq!(board[0].session_id, "s-running");
        assert_eq!(board[0].status, SessionStatus::Running, "实时状态优先");
        assert_eq!(board[0].workspace_name, "melody");
        assert_eq!(board[0].title, "实现预览");
        assert_eq!(board[1].session_id, "s-waiting");
        assert_eq!(board[1].status, SessionStatus::WaitingApproval);
        assert_eq!(board[1].workspace_name, "kettu");
        assert_eq!(board[2].session_id, "s-failed");
        assert_eq!(board[2].status, SessionStatus::Error);
        assert_eq!(board[2].title, "未命名会话", "空标题回退为未命名");
        assert_eq!(board[3].session_id, "s-orphan");
        assert_eq!(board[3].workspace_name, "未知工作区");
        assert_eq!(board[3].status, SessionStatus::Idle, "缺省回落到落库状态");
        assert!(board
            .windows(2)
            .all(|pair| pair[0].updated_at >= pair[1].updated_at));
        Ok(())
    }

    #[test]
    fn session_board_is_capped_and_status_labels_are_chinese() -> TestResult {
        use agents_db::{Session, SessionStatus, Workspace};
        use std::collections::HashMap;

        let mut workspace = Workspace::new("melody", "/tmp/melody");
        workspace.id = "ws".to_string();
        let sessions: Vec<Session> = (0..(SESSION_BOARD_MAX_ENTRIES + 3))
            .map(|index| {
                let mut session = Session::new("ws", "claude-code", format!("会话 {index}"));
                session.id = format!("s-{index:02}");
                session.updated_at = index as i64;
                session
            })
            .collect();
        let board = map_session_board(
            &[workspace],
            &sessions,
            &HashMap::new(),
            SESSION_BOARD_MAX_ENTRIES,
        );
        assert_eq!(board.len(), SESSION_BOARD_MAX_ENTRIES);
        assert_eq!(
            board[0].session_id,
            format!("s-{:02}", SESSION_BOARD_MAX_ENTRIES + 2)
        );

        assert_eq!(session_status_label(SessionStatus::Running), "运行中");
        assert_eq!(
            session_status_label(SessionStatus::WaitingApproval),
            "等待审批"
        );
        assert_eq!(session_status_label(SessionStatus::Idle), "空闲");
        assert_eq!(session_status_label(SessionStatus::Error), "失败");
        Ok(())
    }

    #[test]
    fn board_session_is_plain_data() {
        let entry = BoardSession {
            workspace_id: "ws".to_string(),
            workspace_name: "melody".to_string(),
            session_id: "s-1".to_string(),
            title: "会话".to_string(),
            agent_id: "claude-code".to_string(),
            status: agents_db::SessionStatus::Idle,
            created_at: 7,
            updated_at: 42,
        };
        assert_eq!(entry.workspace_name, "melody");
        assert_eq!(entry.created_at, 7);
        assert_eq!(entry.updated_at, 42);
    }

    #[allow(clippy::too_many_arguments)]
    fn board_row(
        id: &str,
        workspace_id: &str,
        workspace_name: &str,
        title: &str,
        agent_id: &str,
        status: agents_db::SessionStatus,
        created_at: i64,
        updated_at: i64,
    ) -> BoardSession {
        BoardSession {
            workspace_id: workspace_id.to_string(),
            workspace_name: workspace_name.to_string(),
            session_id: id.to_string(),
            title: title.to_string(),
            agent_id: agent_id.to_string(),
            status,
            created_at,
            updated_at,
        }
    }

    #[test]
    fn board_status_counts_match_snapshot_statuses() {
        use agents_db::SessionStatus;

        let rows = vec![
            board_row(
                "s-1",
                "ws-a",
                "melody",
                "甲",
                "claude-code",
                SessionStatus::Running,
                1,
                10,
            ),
            board_row(
                "s-2",
                "ws-a",
                "melody",
                "乙",
                "codex",
                SessionStatus::WaitingApproval,
                2,
                20,
            ),
            board_row(
                "s-3",
                "ws-b",
                "kettu",
                "丙",
                "claude-code",
                SessionStatus::Idle,
                3,
                30,
            ),
            board_row(
                "s-4",
                "ws-b",
                "kettu",
                "丁",
                "codex",
                SessionStatus::Error,
                4,
                40,
            ),
            board_row(
                "s-5",
                "ws-b",
                "kettu",
                "戊",
                "codex",
                SessionStatus::Idle,
                5,
                50,
            ),
        ];
        let counts = board_status_counts(&rows);
        assert_eq!(counts.total, 5);
        assert_eq!(counts.running, 1);
        assert_eq!(counts.waiting_approval, 1);
        assert_eq!(counts.idle, 2);
        assert_eq!(counts.error, 1);
        for filter in BoardStatusFilter::ALL {
            let expected = match filter {
                BoardStatusFilter::All => 5,
                BoardStatusFilter::Running => 1,
                BoardStatusFilter::WaitingApproval => 1,
                BoardStatusFilter::Idle => 2,
                BoardStatusFilter::Error => 1,
            };
            assert_eq!(counts.count(filter), expected, "{filter:?}");
        }
        assert_eq!(board_status_counts(&[]), Default::default());
    }

    #[test]
    fn board_filter_matches_title_workspace_and_agent_case_insensitively() {
        use agents_db::SessionStatus;

        let rows = vec![
            board_row(
                "s-1",
                "ws-a",
                "Melody",
                "Fix LOGIN crash",
                "Claude-Code",
                SessionStatus::Running,
                1,
                30,
            ),
            board_row(
                "s-2",
                "ws-b",
                "kettu",
                "重构看板",
                "codex",
                SessionStatus::Idle,
                2,
                20,
            ),
        ];
        assert!(board_session_matches_query(&rows[0], "  login "));
        assert!(board_session_matches_query(&rows[0], "MELODY"));
        assert!(board_session_matches_query(&rows[0], "claude"));
        assert!(board_session_matches_query(&rows[1], "看板"));
        assert!(!board_session_matches_query(&rows[1], "login"));
        assert!(
            board_session_matches_query(&rows[0], "   "),
            "空搜索词匹配全部"
        );

        let view = BoardViewState {
            query: "CLAUDE".to_string(),
            ..BoardViewState::default()
        };
        let shown = filter_board_sessions(&rows, &view);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].session_id, "s-1");
    }

    #[test]
    fn board_filter_applies_status_and_workspace_with_real_counts() {
        use agents_db::SessionStatus;

        let rows = vec![
            board_row(
                "s-1",
                "ws-a",
                "melody",
                "甲",
                "claude-code",
                SessionStatus::Running,
                1,
                30,
            ),
            board_row(
                "s-2",
                "ws-a",
                "melody",
                "乙",
                "codex",
                SessionStatus::Idle,
                2,
                20,
            ),
            board_row(
                "s-3",
                "ws-b",
                "kettu",
                "丙",
                "codex",
                SessionStatus::Idle,
                3,
                10,
            ),
        ];
        let running = BoardViewState {
            status: BoardStatusFilter::Running,
            ..BoardViewState::default()
        };
        let shown = filter_board_sessions(&rows, &running);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].session_id, "s-1");

        let workspace = BoardViewState {
            workspace_id: Some("ws-a".to_string()),
            ..BoardViewState::default()
        };
        let shown = filter_board_sessions(&rows, &workspace);
        let ids: Vec<&str> = shown
            .iter()
            .map(|entry| entry.session_id.as_str())
            .collect();
        assert_eq!(ids, vec!["s-1", "s-2"]);

        let combined = BoardViewState {
            status: BoardStatusFilter::Idle,
            workspace_id: Some("ws-a".to_string()),
            sort: BoardSort::Title,
            query: "乙".to_string(),
        };
        let shown = filter_board_sessions(&rows, &combined);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].session_id, "s-2");

        let none = BoardViewState {
            status: BoardStatusFilter::Error,
            ..BoardViewState::default()
        };
        assert!(filter_board_sessions(&rows, &none).is_empty());
        assert!(combined.has_active_filters());
        assert!(!BoardViewState::default().has_active_filters());
        assert!(BoardViewState::default().is_default());
        assert!(!combined.is_default());
    }

    #[test]
    fn board_sort_orders_by_recent_created_and_title() {
        use agents_db::SessionStatus;

        let rows = vec![
            board_row(
                "s-b",
                "ws-b",
                "kettu",
                "beta",
                "codex",
                SessionStatus::Idle,
                30,
                10,
            ),
            board_row(
                "s-a",
                "ws-a",
                "melody",
                "Alpha",
                "claude-code",
                SessionStatus::Running,
                10,
                30,
            ),
            board_row(
                "s-c",
                "ws-a",
                "melody",
                "gamma",
                "codex",
                SessionStatus::Idle,
                20,
                20,
            ),
        ];
        let ids_for = |sort: BoardSort| -> Vec<&'static str> {
            let view = BoardViewState {
                sort,
                ..BoardViewState::default()
            };
            filter_board_sessions(&rows, &view)
                .iter()
                .map(|entry| match entry.session_id.as_str() {
                    "s-a" => "s-a",
                    "s-b" => "s-b",
                    "s-c" => "s-c",
                    other => panic!("unexpected id {other}"),
                })
                .collect()
        };
        assert_eq!(ids_for(BoardSort::Recent), vec!["s-a", "s-c", "s-b"]);
        assert_eq!(ids_for(BoardSort::Created), vec!["s-b", "s-c", "s-a"]);
        assert_eq!(
            ids_for(BoardSort::Title),
            vec!["s-a", "s-b", "s-c"],
            "标题排序忽略大小写"
        );
        assert_eq!(BoardSort::ALL.len(), 3);
        assert_eq!(BoardSort::Recent.label(), "最近活动");
        assert_eq!(BoardSort::Created.label(), "创建时间");
        assert_eq!(BoardSort::Title.label(), "标题");
        assert_eq!(BoardStatusFilter::ALL.len(), 5);
        assert_eq!(BoardStatusFilter::Error.label(), "错误");
        assert_eq!(BoardStatusFilter::WaitingApproval.label(), "等待审批");
    }

    #[test]
    fn board_workspace_options_dedupe_and_sort_by_name() {
        use agents_db::SessionStatus;

        let rows = vec![
            board_row(
                "s-1",
                "ws-b",
                "zeta",
                "甲",
                "codex",
                SessionStatus::Idle,
                1,
                1,
            ),
            board_row(
                "s-2",
                "ws-a",
                "Alpha",
                "乙",
                "codex",
                SessionStatus::Idle,
                1,
                1,
            ),
            board_row(
                "s-3",
                "ws-b",
                "zeta",
                "丙",
                "codex",
                SessionStatus::Idle,
                1,
                1,
            ),
        ];
        let options = board_workspace_options(&rows);
        assert_eq!(
            options,
            vec![
                ("ws-a".to_string(), "Alpha".to_string()),
                ("ws-b".to_string(), "zeta".to_string()),
            ]
        );
        assert!(board_workspace_options(&[]).is_empty());
    }

    #[test]
    fn usage_badge_formats_compact_chinese_units_and_hides_zero() {
        assert_eq!(format_usage_badge(0), None);
        assert_eq!(format_usage_badge(-5), None);
        assert_eq!(format_usage_badge(980).as_deref(), Some("980"));
        assert_eq!(format_usage_badge(9_999).as_deref(), Some("9999"));
        assert_eq!(format_usage_badge(10_000).as_deref(), Some("1万"));
        assert_eq!(format_usage_badge(12_345).as_deref(), Some("1.2万"));
        assert_eq!(format_usage_badge(1_200_000).as_deref(), Some("120万"));
        assert_eq!(format_usage_badge(99_999_999).as_deref(), Some("1亿"));
        assert_eq!(format_usage_badge(330_000_000).as_deref(), Some("3.3亿"));
    }

    #[test]
    fn token_totals_sum_all_categories() {
        let totals = TokenTotals {
            input: 1,
            output: 2,
            cache_read: 3,
            cache_write: 4,
            records: 5,
        };
        assert_eq!(totals.total(), 10);
        assert!(!totals.is_empty());

        let empty = TokenTotals::default();
        assert_eq!(empty.total(), 0);
        assert!(empty.is_empty());

        // 有记录但全为零：不是空表，只是零消耗，页面仍应展示真实行。
        let zero_row = TokenTotals {
            records: 1,
            ..TokenTotals::default()
        };
        assert!(!zero_row.is_empty());
    }

    #[test]
    fn usage_snapshot_reads_real_rows_and_windows() -> TestResult {
        let repo = memory_repo()?;
        let today = day_start_ms(1_750_000_000_000);

        let mut row = TokenUsage::new(today);
        row.agent_id = Some("claude-code".to_string());
        row.model = Some("sonnet".to_string());
        row.input_tokens = 100;
        row.output_tokens = 50;
        row.cache_read = 10;
        row.cache_write = 5;
        repo.insert(&row)?;

        let mut row = TokenUsage::new(today - DAY_MS);
        row.agent_id = Some("codex".to_string());
        row.model = Some("gpt-x".to_string());
        row.input_tokens = 40;
        row.output_tokens = 20;
        repo.insert(&row)?;

        // 8 天前：进累计，但不进「今天」与「最近 7 天」。
        let mut row = TokenUsage::new(today - 8 * DAY_MS);
        row.agent_id = Some("gemini".to_string());
        row.model = Some("gemini-pro".to_string());
        row.input_tokens = 7;
        repo.insert(&row)?;

        let data = load_usage_snapshot(&repo, today + 3_600_000)?;
        assert_eq!(data.all_time.input, 147);
        assert_eq!(data.all_time.output, 70);
        assert_eq!(data.all_time.cache_read, 10);
        assert_eq!(data.all_time.cache_write, 5);
        assert_eq!(data.all_time.records, 3);
        assert_eq!(data.all_time.total(), 232);

        assert_eq!(data.today.input, 100);
        assert_eq!(data.today.records, 1);
        assert_eq!(data.today.total(), 165);

        assert_eq!(data.last_7_days.input, 140);
        assert_eq!(data.last_7_days.records, 2);
        assert_eq!(data.last_7_days.total(), 225);

        assert_eq!(data.top_agents.len(), 2, "8 天前的 Agent 不在近 7 天榜单");
        assert_eq!(data.top_agents[0].label, "claude-code");
        assert_eq!(data.top_agents[0].totals.total(), 165);
        assert_eq!(data.top_agents[1].label, "codex");
        assert_eq!(data.top_models[0].label, "sonnet");
        assert!(!data.is_empty());
        assert!(data.error.is_none());
        Ok(())
    }

    #[test]
    fn unknown_group_keys_get_honest_labels() -> TestResult {
        let repo = memory_repo()?;
        let today = day_start_ms(1_750_000_000_000);
        let mut row = TokenUsage::new(today);
        row.input_tokens = 9;
        repo.insert(&row)?;

        let data = load_usage_snapshot(&repo, today)?;
        assert_eq!(data.top_agents.len(), 1);
        assert_eq!(data.top_agents[0].label, "未知 Agent");
        assert_eq!(data.top_models[0].label, "未知模型");
        Ok(())
    }

    #[test]
    fn empty_table_maps_to_empty_snapshot() -> TestResult {
        let repo = memory_repo()?;
        let data = load_usage_snapshot(&repo, day_start_ms(1_750_000_000_000))?;
        assert!(data.is_empty());
        assert_eq!(data.all_time, TokenTotals::default());
        assert!(data.top_agents.is_empty());
        assert!(data.top_models.is_empty());
        assert!(data.error.is_none());
        Ok(())
    }

    #[test]
    fn top_entries_are_capped_and_sorted_by_tokens() -> TestResult {
        let repo = memory_repo()?;
        let today = day_start_ms(1_750_000_000_000);
        for step in 0..7i64 {
            let mut row = TokenUsage::new(today);
            row.agent_id = Some(format!("agent-{step}"));
            row.model = Some(format!("model-{step}"));
            row.input_tokens = 10 + step;
            repo.insert(&row)?;
        }

        let data = load_usage_snapshot(&repo, today)?;
        assert_eq!(data.top_models.len(), 5, "榜单最多展示 5 条");
        assert_eq!(data.top_models[0].label, "model-6");
        assert_eq!(data.top_models[4].label, "model-2");
        assert!(data
            .top_models
            .windows(2)
            .all(|pair| pair[0].totals.total() >= pair[1].totals.total()));
        Ok(())
    }

    #[test]
    fn tokens_are_formatted_compactly() {
        assert_eq!(format_tokens(0), "0");
        assert_eq!(format_tokens(9_999), "9999");
        assert_eq!(format_tokens(10_000), "10.0k");
        assert_eq!(format_tokens(12_340), "12.3k");
        assert_eq!(format_tokens(2_500_000), "2.5M");
    }

    #[test]
    fn artifact_entries_map_sorted_capped_and_filtered() {
        let raw = vec![
            ArtifactEntry {
                relative_path: "b.txt".to_string(),
                size_bytes: 2,
                modified_ms: 100,
            },
            ArtifactEntry {
                relative_path: "   ".to_string(),
                size_bytes: 1,
                modified_ms: 999,
            },
            ArtifactEntry {
                relative_path: "a.txt".to_string(),
                size_bytes: 3,
                modified_ms: 100,
            },
            ArtifactEntry {
                relative_path: "newest.txt".to_string(),
                size_bytes: 4,
                modified_ms: 300,
            },
            ArtifactEntry {
                relative_path: "older.txt".to_string(),
                size_bytes: 5,
                modified_ms: 50,
            },
        ];
        let mapped = map_artifact_entries(raw, 3);
        assert_eq!(mapped.len(), 3, "截断到上限");
        assert_eq!(mapped[0].relative_path, "newest.txt");
        assert_eq!(mapped[1].relative_path, "a.txt", "同 mtime 按路径升序");
        assert_eq!(mapped[2].relative_path, "b.txt");
        assert!(mapped
            .iter()
            .all(|entry| !entry.relative_path.trim().is_empty()));
    }

    #[test]
    fn scan_workspace_artifacts_lists_real_files_and_skips_build_dirs() -> TestResult {
        let dir = tempfile::TempDir::new()?;
        std::fs::create_dir_all(dir.path().join("src"))?;
        std::fs::create_dir_all(dir.path().join("target"))?;
        std::fs::create_dir_all(dir.path().join(".git"))?;
        std::fs::write(dir.path().join("src/main.rs"), "fn main() {}")?;
        std::fs::write(dir.path().join("README.md"), "hello")?;
        std::fs::write(dir.path().join("target/ignored.bin"), "x")?;
        std::fs::write(dir.path().join(".git/config"), "x")?;

        let (entries, truncated) =
            scan_workspace_artifacts(dir.path(), 50).map_err(std::io::Error::other)?;
        assert!(!truncated);
        let paths: Vec<&str> = entries
            .iter()
            .map(|entry| entry.relative_path.as_str())
            .collect();
        assert!(paths.contains(&"src/main.rs"));
        assert!(paths.contains(&"README.md"));
        assert!(!paths.iter().any(|path| path.starts_with("target/")));
        assert!(!paths.iter().any(|path| path.starts_with(".git/")));

        let main = entries
            .iter()
            .find(|entry| entry.relative_path == "src/main.rs")
            .ok_or("应扫描到 src/main.rs")?;
        assert_eq!(main.size_bytes, "fn main() {}".len() as u64);
        assert!(main.modified_ms > 0);
        Ok(())
    }

    #[test]
    fn scan_workspace_artifacts_caps_and_reports_truncation() -> TestResult {
        let dir = tempfile::TempDir::new()?;
        for index in 0..5 {
            std::fs::write(dir.path().join(format!("f{index}.txt")), "x")?;
        }
        let (entries, truncated) =
            scan_workspace_artifacts(dir.path(), 2).map_err(std::io::Error::other)?;
        assert_eq!(entries.len(), 2);
        assert!(truncated);
        Ok(())
    }

    #[test]
    fn scan_workspace_artifacts_rejects_missing_root() -> TestResult {
        let dir = tempfile::TempDir::new()?;
        let missing = dir.path().join("does-not-exist");
        assert!(scan_workspace_artifacts(&missing, 10).is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn scan_workspace_artifacts_rejects_unreadable_root() -> TestResult {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::TempDir::new()?;
        let root = dir.path().join("locked");
        std::fs::create_dir(&root)?;
        std::fs::write(root.join("secret.txt"), "x")?;
        let mut permissions = std::fs::metadata(&root)?.permissions();
        permissions.set_mode(0o000);
        std::fs::set_permissions(&root, permissions)?;

        // 以 root 运行时 mode 000 仍可读，无法构造不可读目录，此时跳过断言。
        let readable = std::fs::read_dir(&root).is_ok();
        let result = scan_workspace_artifacts(&root, 10);

        let mut restore = std::fs::metadata(&root)?.permissions();
        restore.set_mode(0o755);
        std::fs::set_permissions(&root, restore)?;

        if readable {
            return Ok(());
        }
        assert!(result.is_err(), "根目录不可读时必须返回错误状态");
        Ok(())
    }

    #[test]
    fn artifact_sizes_and_relative_times_are_readable() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.0 MB");
        assert_eq!(format_relative_time(1_000, 1_000), "刚刚");
        assert_eq!(format_relative_time(0, 5 * 60_000), "5 分钟前");
        assert_eq!(format_relative_time(0, 3 * 3_600_000), "3 小时前");
        assert_eq!(format_relative_time(0, 2 * 86_400_000), "2 天前");
    }

    #[test]
    fn routine_state_and_run_labels_are_honest() {
        use melody_core::routines::{
            Routine, RoutineRunStatus, RoutineRunTrigger, RoutineSchedule,
        };

        use super::{
            routine_run_status_label, routine_run_trigger_label, routine_schedule_label,
            routine_state_label,
        };

        let mut routine = Routine {
            enabled: true,
            paused: false,
            schedule: RoutineSchedule::Every { minutes: 30 },
            ..Routine::default()
        };
        assert_eq!(routine_state_label(&routine), "已启用");
        routine.paused = true;
        assert_eq!(routine_state_label(&routine), "已暂停");
        routine.enabled = false;
        assert_eq!(routine_state_label(&routine), "已停用");

        let at = 1_767_225_600_000 + 3_600_000;
        let mut once = Routine {
            enabled: true,
            paused: false,
            schedule: RoutineSchedule::At { at_ms: at },
            ..Routine::default()
        };
        assert_eq!(routine_state_label(&once), "已启用");
        once.enabled = false;
        assert_eq!(routine_state_label(&once), "已停用");
        once.last_run_ms = Some(at);
        assert_eq!(routine_state_label(&once), "已完成");

        assert_eq!(
            routine_schedule_label(&RoutineSchedule::At { at_ms: at }),
            format!("一次性 {}", melody_core::routines::format_utc_minute(at))
        );
        assert_eq!(
            routine_run_status_label(RoutineRunStatus::Succeeded),
            "成功"
        );
        assert_eq!(routine_run_status_label(RoutineRunStatus::Failed), "失败");
        assert_eq!(
            routine_run_trigger_label(RoutineRunTrigger::Scheduled),
            "定时"
        );
        assert_eq!(
            routine_run_trigger_label(RoutineRunTrigger::CatchUp),
            "补跑"
        );
        assert_eq!(
            routine_schedule_label(&RoutineSchedule::Daily {
                time: "09:00".to_string(),
                timezone_offset_minutes: None,
            }),
            "每日 09:00 UTC"
        );
        assert_eq!(
            routine_schedule_label(&RoutineSchedule::Daily {
                time: "09:00".to_string(),
                timezone_offset_minutes: Some(480),
            }),
            "每日 09:00 UTC+08:00"
        );
        assert_eq!(
            routine_schedule_label(&RoutineSchedule::Daily {
                time: "09:00".to_string(),
                timezone_offset_minutes: Some(-330),
            }),
            "每日 09:00 UTC-05:30"
        );
    }

    #[test]
    fn daily_buckets_map_to_seven_real_dates_with_zero_gaps() -> TestResult {
        let repo = memory_repo()?;
        let today = day_start_ms(1_750_000_000_000);

        let mut row = TokenUsage::new(today);
        row.input_tokens = 100;
        row.output_tokens = 50;
        row.cache_read = 10;
        row.cache_write = 5;
        repo.insert(&row)?;

        let mut row = TokenUsage::new(today - 2 * DAY_MS);
        row.input_tokens = 40;
        repo.insert(&row)?;

        let mut row = TokenUsage::new(today - 6 * DAY_MS);
        row.input_tokens = 7;
        repo.insert(&row)?;

        // 7 天窗口之外（第 8 天前）：不进 daily，只进累计。
        let mut row = TokenUsage::new(today - 7 * DAY_MS);
        row.input_tokens = 999;
        repo.insert(&row)?;

        let data = load_usage_snapshot(&repo, today + 3_600_000)?;
        assert_eq!(data.daily.len(), USAGE_DAILY_DAYS);
        let dates: Vec<&str> = data.daily.iter().map(|day| day.date.as_str()).collect();
        assert_eq!(dates[0], agents_db::date_key(today - 6 * DAY_MS));
        assert_eq!(dates[6], agents_db::date_key(today));
        assert_eq!(dates[6], "2025-06-15", "测试时间戳落在 2025-06-15 UTC");
        assert!(
            dates.windows(2).all(|pair| pair[0] < pair[1]),
            "7 个真实日期必须严格递增"
        );

        // 有记录的日子按真实日桶对齐；没记录的日子补零，但仍占一格真实日期。
        assert_eq!(data.daily[0].totals.total(), 7);
        assert_eq!(data.daily[1].totals, TokenTotals::default());
        assert_eq!(data.daily[1].totals.records, 0);
        assert_eq!(data.daily[2].totals, TokenTotals::default());
        assert_eq!(data.daily[4].totals.total(), 40);
        assert_eq!(data.daily[6].totals.input, 100);
        assert_eq!(data.daily[6].totals.output, 50);
        assert_eq!(data.daily[6].totals.cache_read, 10);
        assert_eq!(data.daily[6].totals.cache_write, 5);
        assert_eq!(data.daily[6].totals.total(), 165);
        assert_eq!(
            data.daily.iter().map(|day| day.totals.total()).sum::<i64>(),
            data.last_7_days.total(),
            "每日柱之和必须等于最近 7 天合计"
        );
        Ok(())
    }

    #[test]
    fn map_daily_buckets_ignores_unknown_keys_and_clamps_days() {
        // 仓储返回了窗口之外 / 不存在的键：映射时忽略，不会偏移任何一格。
        let today = day_start_ms(1_750_000_000_000);
        let buckets = vec![
            agents_db::UsageBucket {
                key: agents_db::date_key(today),
                summary: agents_db::TokenSummary {
                    input_tokens: 12,
                    output_tokens: 0,
                    cache_read: 0,
                    cache_write: 0,
                    estimated_cost_usd: 0.0,
                    records: 1,
                },
            },
            agents_db::UsageBucket {
                key: "1999-01-01".to_string(),
                summary: agents_db::TokenSummary {
                    input_tokens: 500,
                    output_tokens: 0,
                    cache_read: 0,
                    cache_write: 0,
                    estimated_cost_usd: 0.0,
                    records: 1,
                },
            },
        ];
        let days = map_daily_buckets(buckets.clone(), today, USAGE_DAILY_DAYS);
        assert_eq!(days.len(), USAGE_DAILY_DAYS);
        assert_eq!(days[6].totals.total(), 12);
        assert!(days[..6].iter().all(|day| day.totals.is_empty()));

        // 不足 7 个桶的输入返回空；`days = 0` 至少保留今天一格。
        assert!(map_daily_buckets(Vec::new(), today, 0).len() == 1);
        assert_eq!(
            map_daily_buckets(Vec::new(), today, 0)[0].date,
            agents_db::date_key(today)
        );
        let mapped: Vec<UsageDay> = map_daily_buckets(Vec::new(), today, 3);
        assert_eq!(mapped.len(), 3);
    }

    #[test]
    fn month_start_and_month_to_date_follow_utc_month() -> TestResult {
        let repo = memory_repo()?;
        let today = day_start_ms(1_750_000_000_000);
        assert_eq!(agents_db::date_key(today), "2025-06-15");
        let month_start = month_start_ms(today);
        assert_eq!(agents_db::date_key(month_start), "2025-06-01");

        // 上月最后一天：不算本月。
        let mut row = TokenUsage::new(month_start - DAY_MS);
        row.input_tokens = 5;
        repo.insert(&row)?;
        // 本月 1 日：算本月。
        let mut row = TokenUsage::new(month_start);
        row.input_tokens = 10;
        repo.insert(&row)?;
        // 今天：算本月。
        let mut row = TokenUsage::new(today);
        row.input_tokens = 20;
        repo.insert(&row)?;

        let data = load_usage_snapshot(&repo, today + 3_600_000)?;
        assert_eq!(data.month_key, "2025-06");
        assert_eq!(data.month_to_date.input, 30);
        assert_eq!(data.month_to_date.records, 2);
        assert_eq!(data.all_time.input, 35, "累计仍包含上月记录");
        Ok(())
    }

    #[test]
    fn budget_percent_ring_and_levels_are_honest() {
        assert_eq!(budget_percent(50, Some(200)), Some(25.0));
        assert_eq!(budget_percent(-5, Some(100)), Some(0.0));
        assert_eq!(budget_percent(50, None), None);
        assert_eq!(budget_percent(50, Some(0)), None);
        assert_eq!(budget_percent(50, Some(-10)), None);

        assert_eq!(budget_ring_value(50, Some(200)), Some(25.0));
        assert_eq!(
            budget_ring_value(250, Some(200)),
            Some(100.0),
            "超出预算的环封顶 100%"
        );
        assert_eq!(budget_ring_value(0, Some(100)), Some(0.0));
        assert_eq!(budget_ring_value(10, None), None);

        assert_eq!(budget_level(50, Some(200)), Some(BudgetLevel::Normal));
        assert_eq!(budget_level(149, Some(200)), Some(BudgetLevel::Normal));
        assert_eq!(budget_level(150, Some(200)), Some(BudgetLevel::Warning));
        assert_eq!(budget_level(200, Some(200)), Some(BudgetLevel::Over));
        assert_eq!(budget_level(400, Some(200)), Some(BudgetLevel::Over));
        assert_eq!(budget_level(400, None), None);

        assert_eq!(budget_percent_label(50, Some(200)), "25%");
        assert_eq!(budget_percent_label(1, Some(3)), "33%");
        assert_eq!(budget_percent_label(300, Some(200)), "150%");
        assert_eq!(
            budget_percent_label(0, None),
            "—",
            "未设置预算不显示假百分比"
        );
    }

    #[test]
    fn budget_summary_text_reports_used_remaining_and_overrun() {
        assert_eq!(
            budget_summary_text(1_200_000, 3_000_000),
            "已用 1.2M / 3.0M（40%）· 剩余 1.8M"
        );
        assert_eq!(
            budget_summary_text(0, 2_000_000),
            "已用 0 / 2.0M（0%）· 剩余 2.0M"
        );
        assert_eq!(
            budget_summary_text(3_400_000, 3_000_000),
            "已超出 400.0k（113%）· 3.4M / 3.0M"
        );
        assert_eq!(budget_summary_text(10, 0), "未设置月度预算");
    }

    #[test]
    fn monthly_budget_input_parses_and_rejects_garbage() {
        assert_eq!(parse_monthly_budget_input(""), Ok(None));
        assert_eq!(parse_monthly_budget_input("   "), Ok(None));
        assert_eq!(parse_monthly_budget_input("5000000"), Ok(Some(5_000_000)));
        assert_eq!(parse_monthly_budget_input("5,000,000"), Ok(Some(5_000_000)));
        assert_eq!(parse_monthly_budget_input(" 1_000 "), Ok(Some(1_000)));
        assert!(parse_monthly_budget_input("abc").is_err());
        assert!(parse_monthly_budget_input("0").is_err());
        assert!(parse_monthly_budget_input("-10").is_err());
        assert!(parse_monthly_budget_input("1.5").is_err());
        assert!(
            parse_monthly_budget_input("1000000000000000").is_err(),
            "超出上限要拒绝"
        );
    }

    #[test]
    fn short_day_label_strips_year_prefix_only_for_date_keys() {
        assert_eq!(short_day_label("2026-12-25"), "12-25");
        assert_eq!(short_day_label("2025-06-15"), "06-15");
        assert_eq!(short_day_label(""), "");
        assert_eq!(short_day_label("2026"), "2026");
    }
}
