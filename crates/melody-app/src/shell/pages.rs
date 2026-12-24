//! Kettu 工作台导航对应的原生页面：总览 / 产物 / 定时任务 / 用量 / Bot。
//!
//! 用量页的数字全部来自本地 SQLite 的 `token_usage` 表（经 [`agents_db::TokenUsageRepo`]
//! 聚合），空表时给出明确的中文空状态，不塞假统计。Bot 是「绑定 Agent 的快捷
//! 启动器」：选定 Agent 后在工作台开一个新会话。

use std::rc::Rc;

use agents_db::{
    day_start_ms, DbResult, TokenFilter, TokenSummary, TokenUsageRepo, UsageBucket, DAY_MS,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::{DropdownMenu as _, PopupMenuItem},
    v_flex, ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::config::DEFAULT_BOT_AGENT_PRESET;

use crate::motion::{animated_enter, transition_id};
use crate::shell::ClickHandler;
use crate::theme_bridge::ShellPalette;

/// 总览页的真实数据快照（由 `ShellView` 从 `AppState` 组装）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OverviewData {
    /// 已启用插件数。
    pub enabled_plugins: usize,
    /// Agent 目录条目数。
    pub agents: usize,
    /// 上次选中的工作区 id（`None` 表示还没有工作区）。
    pub workspace: Option<String>,
    /// 上次选中的会话 id（`None` 表示当前没有活跃会话）。
    pub session: Option<String>,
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

/// 用量页的真实数据快照（由 `ShellView` 从本地 `token_usage` 表组装）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageData {
    /// 全库累计。
    pub all_time: TokenTotals,
    /// 今天（`token_usage.date` 的 UTC 日桶）。
    pub today: TokenTotals,
    /// 最近 7 天（含今天，同样按日桶闭区间）。
    pub last_7_days: TokenTotals,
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
            error: None,
        }
    }

    /// 本地表为空（或还没读到任何记录）：页面显示空状态。
    pub fn is_empty(&self) -> bool {
        self.error.is_none() && self.all_time.is_empty()
    }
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
    let week_start = today_start - 6 * DAY_MS;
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
    Ok(UsageData::from_usage(
        &repo.summary()?,
        &repo.summary_filtered(&today_filter)?,
        &repo.summary_filtered(&week_filter)?,
        repo.summary_by_agent_filtered(&week_filter)?,
        repo.summary_by_model_filtered(&week_filter)?,
    ))
}

/// Bot 页的删除回调（额外携带 Bot 名称）。
pub type BotRemoveHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App, String)>;
/// 选择某个 Bot 的 Agent 预设（额外携带 Bot 名称与预设 id）。
pub type BotPresetHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App, String, String)>;
/// 用某个 Bot 的配置开始会话（额外携带 Bot 名称）。
pub type BotLaunchHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App, String)>;

/// Bot 页的一行：名称 + 该 Bot 绑定的 Agent 预设。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotEntry {
    /// Bot 名称（与侧栏 Bot 分组共用同一份列表）。
    pub name: String,
    /// 启动会话时使用的 Agent 预设 id。
    pub agent_preset: String,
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
    selection: Hsla,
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
                                .text_size(px(22.))
                                .font_semibold()
                                .child(title.to_string()),
                        )
                        .when_some(badge, |this, badge| {
                            this.child(
                                div()
                                    .px(px(8.))
                                    .py(px(2.))
                                    .rounded_full()
                                    .bg(selection.alpha(0.8))
                                    .text_xs()
                                    .child(badge),
                            )
                        }),
                )
                .child(
                    div()
                        .text_sm()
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

/// 带真实数据的概览卡片。
fn stat_card(
    title: &str,
    value: &str,
    hint: &str,
    palette: &ShellPalette,
    selection: Hsla,
) -> AnyElement {
    v_flex()
        .flex_1()
        .min_w(px(150.))
        .gap(px(6.))
        .p(px(14.))
        .rounded(px(10.))
        .bg(selection.alpha(0.55))
        .border_1()
        .border_color(palette.muted_text.alpha(0.14))
        .child(
            div()
                .text_xs()
                .text_color(palette.muted_text)
                .child(title.to_string()),
        )
        .child(
            div()
                .text_size(px(20.))
                .font_semibold()
                .child(value.to_string()),
        )
        .child(
            div()
                .text_xs()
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
        .child(div().text_sm().font_semibold().child(title.to_string()))
        .child(
            div()
                .text_sm()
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

/// 总览页（总览）：把宿主真实持有的工作台与扩展状态汇成一屏。
#[derive(IntoElement)]
pub struct OverviewPage {
    pub data: OverviewData,
    pub actions: PageActions,
    pub palette: ShellPalette,
    pub motion_enabled: bool,
}

impl RenderOnce for OverviewPage {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = self.palette.clone();
        let selection = cx.theme().sidebar_accent;
        let cards = v_flex()
            .w_full()
            .gap(px(14.))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(10.))
                    .child(stat_card(
                        "工作区",
                        self.data.workspace.as_deref().unwrap_or("未选择"),
                        "当前上下文目录",
                        &palette,
                        selection,
                    ))
                    .child(stat_card(
                        "活跃会话",
                        self.data.session.as_deref().unwrap_or("无"),
                        "工作台 SQLite 中记录的会话",
                        &palette,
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
                        selection,
                    ))
                    .child(stat_card(
                        "可用 Agent",
                        &self.data.agents.to_string(),
                        "内置与自定义 ACP Agent",
                        &palette,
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
                .into_any_element(),
        )
    }
}

/// 产物页：当前宿主没有独立的产物索引，给出明确空状态。
#[derive(IntoElement)]
pub struct ArtifactsPage {
    pub actions: PageActions,
    pub palette: ShellPalette,
    pub motion_enabled: bool,
}

impl RenderOnce for ArtifactsPage {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let selection = cx.theme().sidebar_accent;
        page_frame(
            "artifacts",
            "产物",
            "会话生成的文件与交付物",
            None,
            &self.palette,
            selection,
            self.motion_enabled,
            empty_state(
                IconName::Files,
                "还没有产物",
                "会话中生成的文件与交付物会汇总在这里。先在工作台开始一个会话吧。",
                None,
                self.actions.on_workbench,
                &self.palette,
            ),
        )
    }
}

/// 定时任务页：暂未接入调度器，给出明确空状态。
#[derive(IntoElement)]
pub struct RoutinesPage {
    pub actions: PageActions,
    pub palette: ShellPalette,
    pub motion_enabled: bool,
}

impl RenderOnce for RoutinesPage {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let selection = cx.theme().sidebar_accent;
        page_frame(
            "routines",
            "定时任务",
            "循环与预约运行的任务",
            None,
            &self.palette,
            selection,
            self.motion_enabled,
            empty_state(
                IconName::CalendarClock,
                "还没有定时任务",
                "安排定时或循环任务后，可以在这里查看运行记录与下一次执行时间。",
                None,
                self.actions.on_workbench,
                &self.palette,
            ),
        )
    }
}

/// 用量页：本地 `token_usage` 表的真实统计（累计 / 今天 / 最近 7 天 + 榜单）。
#[derive(IntoElement)]
pub struct UsagePage {
    pub data: UsageData,
    pub actions: PageActions,
    /// 重新读取本地用量库。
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

        let body = if let Some(error) = self.data.error.as_deref() {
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
            let on_retry = self.on_refresh.clone();
            empty_state(
                IconName::ChartPie,
                "还没有 Token 用量记录",
                "本地 SQLite 的 token_usage 表还是空的。Agent 产生用量后会按天汇总到这里；Melody 不展示估算或伪造的数字。",
                Some(EmptyPrimaryAction {
                    label: "重新读取",
                    icon: IconName::RefreshCw,
                    on_click: on_retry,
                }),
                self.actions.on_workbench.clone(),
                &palette,
            )
        } else {
            let cards = h_flex()
                .w_full()
                .gap(px(10.))
                .child(stat_card(
                    "今日 Token",
                    &format_tokens(self.data.today.total()),
                    &format!(
                        "输入 {} · 输出 {} · {} 条记录",
                        format_tokens(self.data.today.input),
                        format_tokens(self.data.today.output),
                        self.data.today.records
                    ),
                    &palette,
                    selection,
                ))
                .child(stat_card(
                    "最近 7 天",
                    &format_tokens(self.data.last_7_days.total()),
                    &format!(
                        "输入 {} · 输出 {} · {} 条记录",
                        format_tokens(self.data.last_7_days.input),
                        format_tokens(self.data.last_7_days.output),
                        self.data.last_7_days.records
                    ),
                    &palette,
                    selection,
                ))
                .child(stat_card(
                    "累计 Token",
                    &format_tokens(self.data.all_time.total()),
                    &format!("共 {} 条用量记录", self.data.all_time.records),
                    &palette,
                    selection,
                ));
            let note_row = h_flex()
                .w_full()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .text_xs()
                        .text_color(palette.muted_text)
                        .child("数字来自本地 SQLite 的 token_usage 表，按 UTC 日桶聚合。"),
                )
                .child(refresh_button);

            v_flex()
                .w_full()
                .gap(px(18.))
                .child(note_row)
                .child(cards)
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

        page_frame(
            "usage",
            "用量",
            "本地 token_usage 表的真实统计",
            badge,
            &palette,
            selection,
            self.motion_enabled,
            body,
        )
    }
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
        row.text_xs().text_color(palette.muted_text)
    } else {
        row.text_sm()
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
        .rounded(px(10.))
        .border_1()
        .border_color(palette.muted_text.alpha(0.14))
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
    selection: Hsla,
) -> AnyElement {
    let mut list = v_flex().w_full().gap(px(2.));
    if entries.is_empty() {
        list = list.child(
            div()
                .text_sm()
                .text_color(palette.muted_text)
                .child(empty_hint.to_string()),
        );
    } else {
        for entry in entries {
            list = list.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .bg(selection.alpha(0.35))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .child(entry.label.clone()),
                    )
                    .child(
                        div()
                            .w(px(88.))
                            .text_right()
                            .text_sm()
                            .font_semibold()
                            .child(format_tokens(entry.totals.total())),
                    )
                    .child(
                        div()
                            .w(px(150.))
                            .text_right()
                            .text_xs()
                            .text_color(palette.muted_text)
                            .child(format!(
                                "输入 {} · 输出 {}",
                                format_tokens(entry.totals.input),
                                format_tokens(entry.totals.output)
                            )),
                    ),
            );
        }
    }
    v_flex()
        .w_full()
        .gap(px(8.))
        .child(div().text_sm().font_semibold().child(title.to_string()))
        .child(list)
        .into_any_element()
}

/// Bot 页：把侧栏的 Bot 名称列表变成「绑定 Agent 的快捷启动器」。
#[derive(IntoElement)]
pub struct BotPage {
    pub bots: Vec<BotEntry>,
    /// 可选 Agent 预设（来自本地 Agent 目录）。
    pub presets: Vec<AgentPresetChoice>,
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
                "新增 Bot 时会自动分配默认 Agent（{DEFAULT_BOT_AGENT_PRESET}）。之后可以给它换 Agent，并用「开始会话」在工作台新开一个对话。"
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
                    &self.presets,
                    self.can_launch,
                    &self.actions,
                    selection,
                ));
            }
            if !self.can_launch {
                list = list.child(
                    div()
                        .w_full()
                        .text_xs()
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
            "绑定 Agent 的快捷启动器：选定 Agent 后在工作台新开一个会话（开场提示词待工作台接口就绪后接入）",
            Some(format!("{} 个", self.bots.len())),
            &palette,
            selection,
            self.motion_enabled,
            body,
        )
    }
}

/// 一行 Bot：名称 + Agent 预设下拉 + 开始会话 + 移除。
fn bot_row(
    bot: &BotEntry,
    presets: &[AgentPresetChoice],
    can_launch: bool,
    actions: &BotPageActions,
    selection: Hsla,
) -> AnyElement {
    let preset_label = presets
        .iter()
        .find(|choice| choice.id == bot.agent_preset)
        .map(|choice| choice.label.clone())
        .unwrap_or_else(|| bot.agent_preset.clone());
    let choices = presets.to_vec();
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
    h_flex()
        .w_full()
        .items_center()
        .gap(px(8.))
        .p(px(10.))
        .rounded(px(8.))
        .bg(selection.alpha(0.55))
        .child(Icon::new(IconName::Bot).size_4())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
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
            .on_click(move |event, window, cx| remove(event, window, cx, remove_name.clone())),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use agents_db::{day_start_ms, Db, TokenUsage, TokenUsageRepo, DAY_MS};

    use super::{format_tokens, load_usage_snapshot, OverviewData, TokenTotals};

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
            workspace: Some("melody".to_string()),
            session: None,
        };
        assert_eq!(overview.enabled_plugins, 2);
        assert_eq!(overview.agents, 3);
        assert_eq!(overview.workspace.as_deref(), Some("melody"));
        assert!(overview.session.is_none());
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
}
