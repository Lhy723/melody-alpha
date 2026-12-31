//! 插件中心（一级全宽页面）：已安装插件的运行时管理 + 插件市场。
//!
//! 这块内容从「设置 → 插件管理」解耦出来，成为 Icon Rail 底部系统区的独立
//! 一级页面（[`crate::shell::ShellRoute::PluginHub`]）：路由本身没有中间侧栏，
//! 因此通过 `effective_collapsed` 自动全宽铺满 Icon Rail 右侧。
//!
//! 两个标签页：
//!
//! - **已安装**：搜索 + 卡片列表（运行态、权限、导出能力、启停开关）+ 未通过
//!   校验目录的提示；
//! - **插件市场**：索引来自可配置的静态 JSON（[`melody_core::plugin::MarketplaceIndex`]），
//!   拉取永远跑在后台线程里；仓库尚未上线（404）/ 离线时展示引导卡，绝不伪造
//!   可下载数据。
//!
//! 颜色一律走 `cx.theme()` / [`TokenPalette`]，不存在任何硬编码色值。

use std::{
    collections::BTreeMap,
    sync::mpsc::TryRecvError,
    time::{Duration, Instant},
};

use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    switch::Switch,
    tab::{Tab, TabBar},
    v_flex, Disableable as _, Icon, Selectable as _, Sizable as _, StyledExt as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::plugin::{
    derive_readme_candidates, install_state_for, spawn_marketplace_fetch, spawn_readme_fetch,
    DiscoveredPlugin, MarketplaceCategory, MarketplaceEntry, MarketplaceIndex,
    MarketplaceInstallState, RejectedPlugin, DEFAULT_MARKETPLACE_URL,
};
use melody_core::{
    spawn_marketplace_install_with_progress, InstallEvent, MarketplaceInstallError,
    MarketplaceInstallOutcome,
};

use crate::app_state::AppState;
use crate::motion::{
    animated_enter_directional, presence_offset, presence_opacity, transition_id, MotionDirection,
    PresenceTransition, DURATION_STANDARD,
};
use crate::plugins::icon_asset::{
    remote_icon_revision, remote_icons_pending, render_plugin_icon, PluginIconSource,
};
use crate::plugins::install_queue::{self, ActiveInstallTask};
use crate::plugins::manager::PluginStatus;
use crate::plugins::market_detail::{
    category_label, format_index_timestamp, paginate_slice, render_market_detail,
    render_market_pager, MarketDetailAction, MarketDetailView, ReadmeState, MARKET_PAGE_SIZE,
};
use crate::plugins::pages::{
    permission_badges_with_risk, status_badge, OpenPluginPage, OpenPluginSettings, PluginCenter,
};
use crate::plugins::renderer::{palette_from_app, render_permission_chip, TokenPalette};

/// 页面左右内边距（与设置页保持一致）。
const HUB_PADDING_X: Pixels = px(24.);
/// 卡片之间的间距。
const HUB_CARD_GAP: Pixels = px(10.);
/// 搜索框宽度。
const HUB_SEARCH_WIDTH: Pixels = px(240.);
/// 内容区最大宽度：大屏下整页居中收口，单列卡片不会被拉成一条细长横带。
const HUB_CONTENT_MAX_WIDTH: Pixels = px(1080.);
/// 市场卡片网格的列数。
const MARKET_GRID_COLUMNS: usize = 2;
/// 网格卡片之间的间距（横向 / 纵向共用）。
const MARKET_GRID_GAP: Pixels = px(12.);
/// 市场卡片底栏最多展示几个权限胶囊，其余折成中性的「+N」。
const MARKET_PERMISSION_CHIP_LIMIT: usize = 3;
/// 市场索引结果的轮询间隔（拉取在后台线程，这里只做非阻塞取件）。
const MARKET_POLL_INTERVAL: Duration = Duration::from_millis(60);
/// 远程市场图标的轮询间隔（下载完成后触发一次重绘，没有待下载任务即退出）。
const ICON_POLL_INTERVAL: Duration = Duration::from_millis(200);

/// 插件中心的两个标签页。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HubTab {
    /// 已安装。
    Installed,
    /// 插件市场。
    Marketplace,
}

impl HubTab {
    /// 标签文案。
    pub fn label(self) -> &'static str {
        match self {
            Self::Installed => "已安装",
            Self::Marketplace => "插件市场",
        }
    }

    /// 稳定 id（组件 id / 测试）。
    pub fn key(self) -> &'static str {
        match self {
            Self::Installed => "installed",
            Self::Marketplace => "marketplace",
        }
    }

    /// 标签在 `TabBar` 里的下标。
    pub fn index(self) -> usize {
        match self {
            Self::Installed => 0,
            Self::Marketplace => 1,
        }
    }

    /// 由 `TabBar` 的下标反查标签页。
    pub fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Marketplace,
            _ => Self::Installed,
        }
    }

    /// 两个标签页的固定顺序（`TabBar` 渲染与测试共用）。
    pub const ALL: [Self; 2] = [Self::Installed, Self::Marketplace];
}

/// 市场索引的加载状态。
#[derive(Debug, Clone, Default, PartialEq)]
pub enum MarketplaceState {
    /// 还没有拉取过（用户还没打开过市场标签页）。
    #[default]
    Idle,
    /// 正在后台拉取。
    Loading,
    /// 拉取成功。
    Ready(MarketplaceIndex),
    /// 拉取失败：仓库未上线 / 离线 / 源写错 / 格式非法。参数是中文原因。
    Unavailable(String),
}

/// 一次界面操作的回执（市场源 / 安装 / 更新 / 卸载共用）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct OperationNotice {
    /// 提示文案。
    message: String,
    /// 是否是错误（错误用危险色，成功用次级文字色）。
    is_error: bool,
}

/// 插件中心视图。
pub struct PluginHubView {
    app_state: Entity<AppState>,
    center: Entity<PluginCenter>,
    tab: HubTab,
    /// 已安装标签页的搜索框。
    installed_search: Entity<InputState>,
    /// 市场标签页的搜索框。
    market_search: Entity<InputState>,
    /// 市场分类筛选。
    market_category: MarketplaceCategory,
    /// 市场列表当前页（0 起；搜索 / 分类 / 刷新会回到第 1 页）。
    market_page: usize,
    /// 当前打开的插件详情（`None` 表示停留在市场列表）。
    selected_market_plugin: Option<String>,
    /// README 内存缓存（插件 id → 加载状态），避免来回进出详情页重复请求。
    readme_cache: BTreeMap<String, ReadmeState>,
    /// README 后台拉取的轮询任务（详情页同一时间只有一个）。
    readme_task: Option<Task<()>>,
    /// 市场状态。
    market: MarketplaceState,
    /// 「市场源配置」区是否展开。
    source_expanded: bool,
    /// 「市场源配置」面板的双向显隐：关闭时渐出播完才卸载节点。
    source_presence: PresenceTransition,
    /// 「正在安装」队列面板的双向显隐：任务开始时淡入，全部完成后渐出再卸载。
    queue_presence: PresenceTransition,
    /// 队列渐出期间的最后一帧快照：任务清空后仍能把渐出播完，而不是瞬间消失。
    queue_snapshot: Vec<ActiveInstallTask>,
    /// 当前 body 的入场方向：同级切换 `Up`、列表 → 详情 `Forward`、
    /// 详情 → 列表 `Backward`。
    body_direction: MotionDirection,
    /// 市场源输入框。
    source_input: Entity<InputState>,
    /// 市场源配置区的操作回执。
    source_notice: Option<OperationNotice>,
    /// 后台取件的轮询任务（新的请求会取消旧的）。
    fetch_task: Option<Task<()>>,
    /// 远程图标状态代次（下载完成后据此触发重绘）。
    icon_revision: u64,
    /// 远程图标下载的轮询任务。
    icon_task: Option<Task<()>>,
    /// 一键安装 / 更新中的插件（插件 id → 队列任务状态）。
    installing: BTreeMap<String, ActiveInstallTask>,
    /// 每个进行中任务的轮询句柄（插件 id → 任务；丢弃会取消轮询）。
    install_pollers: BTreeMap<String, Task<()>>,
    /// 每个插件最近一次安装 / 更新 / 卸载的回执（插件 id → 提示）。
    operation_notices: BTreeMap<String, OperationNotice>,
    /// 已安装卡片上正在等待「二次确认」的卸载目标。
    pending_uninstall: Option<String>,
    /// 标签页 / 内容切换代次（入场动画 id 的一环）。
    generation: u64,
    /// 市场列表（网格 + 分页器）的切换代次：切分类 / 翻页时只让列表区域重播入场。
    market_list_generation: u64,
    /// 「打开插件页面」回调。
    on_open_page: OpenPluginPage,
    /// 「打开插件设置子页」回调。
    on_open_settings: OpenPluginSettings,
    _center_observation: Subscription,
    _search_observation: Vec<Subscription>,
}

impl PluginHubView {
    /// 构造插件中心视图。
    pub fn new(
        app_state: Entity<AppState>,
        center: Entity<PluginCenter>,
        on_open_page: OpenPluginPage,
        on_open_settings: OpenPluginSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let observation = cx.observe(&center, |_, _, cx| cx.notify());
        let installed_search =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索已安装插件"));
        let market_search =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索插件名称、标签或作者"));
        let source_url = app_state
            .read(cx)
            .plugins_settings()
            .marketplace_url()
            .to_string();
        let source_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(DEFAULT_MARKETPLACE_URL)
                .default_value(source_url)
        });
        let mut searches = Vec::new();
        for search in [&installed_search, &source_input] {
            searches.push(cx.subscribe(search, |_, _, _: &InputEvent, cx| cx.notify()));
        }
        // 市场搜索词一变就回到第 1 页：否则用户会在「第 3 页」看到空结果。
        searches.push(cx.subscribe(&market_search, |view, _, _: &InputEvent, cx| {
            view.market_page = 0;
            cx.notify();
        }));
        Self {
            app_state,
            center,
            tab: HubTab::Installed,
            installed_search,
            market_search,
            market_category: MarketplaceCategory::All,
            market_page: 0,
            selected_market_plugin: None,
            readme_cache: BTreeMap::new(),
            readme_task: None,
            market: MarketplaceState::default(),
            source_expanded: false,
            source_presence: PresenceTransition::new(false, DURATION_STANDARD),
            queue_presence: PresenceTransition::new(false, DURATION_STANDARD),
            queue_snapshot: Vec::new(),
            body_direction: MotionDirection::Up,
            source_input,
            source_notice: None,
            fetch_task: None,
            icon_revision: 0,
            icon_task: None,
            installing: BTreeMap::new(),
            install_pollers: BTreeMap::new(),
            operation_notices: BTreeMap::new(),
            pending_uninstall: None,
            generation: 0,
            market_list_generation: 0,
            on_open_page,
            on_open_settings,
            _center_observation: observation,
            _search_observation: searches,
        }
    }

    /// 切换标签页（`TabBar` 回调）。
    fn on_tab_click(&mut self, index: &usize, _window: &mut Window, cx: &mut Context<Self>) {
        let next = HubTab::from_index(*index);
        if next == self.tab {
            return;
        }
        self.tab = next;
        self.generation = self.generation.wrapping_add(1);
        // 标签页是同级切换：轻量上浮，不带层级方向。
        self.body_direction = MotionDirection::Up;
        // 离开市场页时收起详情：回来先看到列表（README 缓存保留，下次秒开）。
        if next == HubTab::Installed {
            self.selected_market_plugin = None;
        }
        // 第一次进入市场页才拉索引：用户不打开市场就不会发起任何网络请求。
        if next == HubTab::Marketplace && matches!(self.market, MarketplaceState::Idle) {
            self.refresh_marketplace(cx);
        }
        cx.notify();
    }

    /// 切换市场分类（`TabBar` 回调）。
    fn on_category_click(&mut self, index: &usize, _window: &mut Window, cx: &mut Context<Self>) {
        let category = MarketplaceCategory::ALL
            .get(*index)
            .copied()
            .unwrap_or(MarketplaceCategory::All);
        if category == self.market_category {
            return;
        }
        self.market_category = category;
        // 分类一变就回到第 1 页：新筛选结果的条数通常和旧页不匹配。
        self.market_page = 0;
        // 只让列表区域重播入场，工具条保持不动。
        self.market_list_generation = self.market_list_generation.wrapping_add(1);
        cx.notify();
    }

    /// 展开 / 收起「市场源配置」面板。
    ///
    /// 显隐交给 [`PresenceTransition`]：关闭时先渐出、播完才卸载，途中再次
    /// 点击会从当前进度无缝折返；`reduce_motion` 开启时瞬时完成。
    fn set_source_expanded(&mut self, expanded: bool, cx: &mut Context<Self>) {
        if self.source_expanded == expanded {
            return;
        }
        self.source_expanded = expanded;
        let reduce_motion = self.center.read(cx).reduce_motion(cx);
        self.source_presence
            .set_open(expanded, Instant::now(), reduce_motion);
        cx.notify();
    }

    /// 远程图标下载完成后触发一次重绘。
    ///
    /// 下载本身在 [`crate::plugins::icon_asset`] 的后台线程里完成；这里只每
    /// 200ms 比较一次状态代次。没有待下载图标（或上一次轮询还没结束）时
    /// 直接返回，绝不空转。
    fn ensure_icon_poll(&mut self, cx: &mut Context<Self>) {
        let already_running = self.icon_task.as_ref().is_some_and(|task| !task.is_ready());
        if already_running || !remote_icons_pending() {
            return;
        }
        self.icon_task = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(ICON_POLL_INTERVAL).await;
            let keep_going = this.update(cx, |view, cx| {
                let revision = remote_icon_revision();
                if revision != view.icon_revision {
                    view.icon_revision = revision;
                    cx.notify();
                }
                remote_icons_pending()
            });
            if !matches!(keep_going, Ok(true)) {
                break;
            }
        }));
    }

    /// 后台拉取市场索引。
    ///
    /// 真正的 I/O 在 [`spawn_marketplace_fetch`] 的专用线程里跑，渲染线程只做
    /// 60ms 一次的非阻塞 `try_recv`，因此 8 秒超时也不会让界面卡住。
    fn refresh_marketplace(&mut self, cx: &mut Context<Self>) {
        let url = self
            .app_state
            .read(cx)
            .plugins_settings()
            .marketplace_url()
            .to_string();
        self.market = MarketplaceState::Loading;
        // 索引换了一份：回到列表第一页，避免旧页码 / 旧详情指向已下架的条目。
        self.market_page = 0;
        self.selected_market_plugin = None;
        cx.notify();
        let receiver = spawn_marketplace_fetch(url);
        self.fetch_task = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(MARKET_POLL_INTERVAL).await;
            match receiver.try_recv() {
                Ok(Ok(index)) => {
                    let _ = this.update(cx, |view, cx| {
                        view.market = MarketplaceState::Ready(index);
                        cx.notify();
                    });
                    break;
                }
                Ok(Err(error)) => {
                    let _ = this.update(cx, |view, cx| {
                        view.market = MarketplaceState::Unavailable(error.to_string());
                        cx.notify();
                    });
                    break;
                }
                Err(TryRecvError::Empty) => continue,
                Err(TryRecvError::Disconnected) => {
                    let _ = this.update(cx, |view, cx| {
                        view.market =
                            MarketplaceState::Unavailable("索引拉取任务意外退出".to_string());
                        cx.notify();
                    });
                    break;
                }
            }
        }));
    }

    /// 保存市场源地址并立即重拉。
    fn save_source_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.source_input.read(cx).value().to_string();
        let mut settings = self.app_state.read(cx).plugins_settings().clone();
        match settings.set_marketplace_url(&raw) {
            Ok(()) => {
                let resolved = settings.marketplace_url().to_string();
                self.app_state
                    .update(cx, |state, cx| state.set_plugins_settings(settings, cx));
                self.source_input.update(cx, |input, cx| {
                    input.set_value(resolved.clone(), window, cx)
                });
                self.source_notice = Some(OperationNotice {
                    message: format!("市场源已更新：{resolved}"),
                    is_error: false,
                });
                self.refresh_marketplace(cx);
            }
            Err(error) => {
                self.source_notice = Some(OperationNotice {
                    message: error.to_string(),
                    is_error: true,
                });
                cx.notify();
            }
        }
    }

    /// 恢复官方默认市场源。
    fn restore_default_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.source_input.update(cx, |input, cx| {
            input.set_value(DEFAULT_MARKETPLACE_URL, window, cx)
        });
        self.save_source_url(window, cx);
    }

    /// 当前索引地址（引导卡上原样展示，方便用户核对 / 复制）。
    fn source_url(&self, cx: &App) -> String {
        self.app_state
            .read(cx)
            .plugins_settings()
            .marketplace_url()
            .to_string()
    }

    // -----------------------------------------------------------------------
    // 分页与插件详情
    // -----------------------------------------------------------------------

    /// 本地已安装版本（没有安装返回 `None`）。
    fn installed_version_of(&self, plugin_id: &str, cx: &App) -> Option<String> {
        self.center
            .read(cx)
            .host()
            .plugins()
            .iter()
            .find(|plugin| plugin.id() == plugin_id)
            .map(|plugin| plugin.manifest.version.clone())
    }

    /// 当前详情页对应的市场条目（索引刷新 / 下架后自动失效）。
    fn selected_market_entry(&self) -> Option<MarketplaceEntry> {
        let plugin_id = self.selected_market_plugin.as_deref()?;
        match &self.market {
            MarketplaceState::Ready(index) => index.find(plugin_id).cloned(),
            _ => None,
        }
    }

    /// 当前是否真的会渲染市场详情页（标签页 + 选中项 + 索引里找得到）。
    ///
    /// 详情页自带「返回 + 面包屑」导航，因此命中时不再挂 [`Self::render_header`]，
    /// 避免出现「插件中心标题栏 + 详情页导航栏」的双层顶栏；索引刷新后条目
    /// 消失时这里返回 `false`，界面按原逻辑退回列表，不会卡在空白详情页。
    fn market_detail_active(&self) -> bool {
        self.tab == HubTab::Marketplace && self.selected_market_entry().is_some()
    }

    /// 打开某个市场条目的详情页，并按需懒加载 README。
    ///
    /// 只有用户真正点开详情页才发起网络请求；已经缓存过的插件直接命中内存，
    /// 来回进出不会重复拉取。
    fn select_market_plugin(&mut self, plugin_id: String, cx: &mut Context<Self>) {
        self.selected_market_plugin = Some(plugin_id.clone());
        // 列表 → 详情是一次真正的目标切换：代次自增，详情页入场重新起跑。
        self.generation = self.generation.wrapping_add(1);
        // 钻取方向：详情页自右侧推入。
        self.body_direction = MotionDirection::Forward;
        if self.readme_cache.contains_key(&plugin_id) {
            cx.notify();
            return;
        }
        let candidates = match &self.market {
            MarketplaceState::Ready(index) => index
                .find(&plugin_id)
                .map(derive_readme_candidates)
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        self.start_readme_fetch(plugin_id, candidates, cx);
    }

    /// 启动 README 后台拉取。
    ///
    /// 真正的 I/O 在 [`spawn_readme_fetch`] 的专用线程里跑（8 秒超时、512 KiB
    /// 上限），渲染线程只做 60ms 一次的非阻塞 `try_recv`。
    fn start_readme_fetch(
        &mut self,
        plugin_id: String,
        candidates: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if candidates.is_empty() {
            self.readme_cache.insert(
                plugin_id,
                ReadmeState::Unavailable("该插件未提供仓库说明（README）地址".to_string()),
            );
            cx.notify();
            return;
        }
        self.readme_cache
            .insert(plugin_id.clone(), ReadmeState::Loading);
        let receiver = spawn_readme_fetch(candidates);
        self.readme_task = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(MARKET_POLL_INTERVAL).await;
            let received = match receiver.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => continue,
                Err(TryRecvError::Disconnected) => Err("README 拉取任务意外退出".to_string()),
            };
            let _ = this.update(cx, |view, cx| {
                view.readme_cache.insert(
                    plugin_id.clone(),
                    match received {
                        Ok(text) => ReadmeState::Ready(text),
                        Err(error) => ReadmeState::Unavailable(error),
                    },
                );
                cx.notify();
            });
            break;
        }));
        cx.notify();
    }

    /// 「重试」：丢弃缓存后重新推导候选并拉取。
    fn retry_readme(&mut self, cx: &mut Context<Self>) {
        let Some(plugin_id) = self.selected_market_plugin.clone() else {
            return;
        };
        self.readme_cache.remove(&plugin_id);
        let candidates = match &self.market {
            MarketplaceState::Ready(index) => index
                .find(&plugin_id)
                .map(derive_readme_candidates)
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        self.start_readme_fetch(plugin_id, candidates, cx);
    }

    /// 详情页上的操作意图（返回 / 安装 / 打开 / 主页 / 重试 README）。
    fn on_market_detail_action(
        &mut self,
        action: MarketDetailAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            MarketDetailAction::Back => {
                self.selected_market_plugin = None;
                // 详情 → 列表同样是一次目标切换：代次自增，列表入场重新起跑。
                self.generation = self.generation.wrapping_add(1);
                // 返回上一级：列表自左侧回退。
                self.body_direction = MotionDirection::Backward;
                cx.notify();
            }
            MarketDetailAction::Install => {
                let Some(entry) = self.selected_market_entry() else {
                    return;
                };
                let installed = self.installed_version_of(&entry.id, cx);
                let update = matches!(
                    install_state_for(&entry, installed.as_deref()),
                    MarketplaceInstallState::UpdateAvailable { .. }
                );
                self.start_marketplace_install(&entry, update, cx);
            }
            MarketDetailAction::Open => {
                let Some(plugin_id) = self.selected_market_plugin.clone() else {
                    return;
                };
                (self.on_open_page)(&plugin_id, window, cx);
            }
            MarketDetailAction::Homepage => {
                let Some(entry) = self.selected_market_entry() else {
                    return;
                };
                if !entry.homepage.trim().is_empty() {
                    cx.open_url(&entry.homepage);
                }
            }
            MarketDetailAction::RetryReadme => self.retry_readme(cx),
        }
    }

    // -----------------------------------------------------------------------
    // 一键安装 / 更新 / 卸载
    // -----------------------------------------------------------------------

    /// 某个插件是否正在后台安装 / 更新。
    fn is_installing(&self, plugin_id: &str) -> bool {
        self.installing.contains_key(plugin_id)
    }

    /// 启动一键安装 / 更新。
    ///
    /// 下载、SHA-256 校验、解压与原子落位全部在
    /// [`spawn_marketplace_install_with_progress`] 的专用后台线程里完成；
    /// 渲染线程每 60ms 非阻塞地把已到达的进度事件灌进「正在安装」队列。
    /// 安装前先卸载运行中的 WASM 实例（释放文件句柄），结束后统一
    /// `rescan`：成功即新版本生效，失败自动恢复旧版本。
    fn start_marketplace_install(
        &mut self,
        entry: &MarketplaceEntry,
        update: bool,
        cx: &mut Context<Self>,
    ) {
        if self.installing.contains_key(&entry.id) || entry.download_url.trim().is_empty() {
            return;
        }
        // 清掉上一批已完成任务留下的轮询句柄，避免长期累积。
        self.install_pollers
            .retain(|plugin_id, _| self.installing.contains_key(plugin_id));

        let plugin_id = entry.id.clone();
        let config_root = self.center.read(cx).host().config_root().to_path_buf();
        self.center.update(cx, |center, cx| {
            center.suspend_for_marketplace_install(&plugin_id, cx)
        });
        let receiver = spawn_marketplace_install_with_progress(config_root, entry.clone());
        self.installing
            .insert(plugin_id.clone(), ActiveInstallTask::new(entry, update));
        let poller_id = plugin_id.clone();
        let task = cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(MARKET_POLL_INTERVAL).await;
            let step = this.update(cx, |view, cx| {
                let mut finished = None;
                let mut progressed = false;
                loop {
                    match receiver.try_recv() {
                        Ok(InstallEvent::Progress(progress)) => {
                            if let Some(task) = view.installing.get_mut(&poller_id) {
                                task.progress = Some(progress);
                                progressed = true;
                            }
                        }
                        Ok(InstallEvent::Finished(result)) => {
                            finished = Some(result);
                            break;
                        }
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            finished = Some(Err(MarketplaceInstallError::Thread(
                                "安装任务意外退出".to_string(),
                            )));
                            break;
                        }
                    }
                }
                if let Some(result) = finished {
                    view.installing.remove(&poller_id);
                    view.finish_marketplace_install(poller_id.clone(), update, result, cx);
                    true
                } else {
                    if progressed {
                        cx.notify();
                    }
                    false
                }
            });
            match step {
                Ok(true) => break,
                Ok(false) => continue,
                Err(_) => break,
            }
        });
        self.install_pollers.insert(plugin_id, task);
        self.operation_notices.remove(&entry.id);
        self.pending_uninstall = None;
        cx.notify();
    }

    /// 后台安装结束后的收尾：重新扫描，并写入中文回执。
    fn finish_marketplace_install(
        &mut self,
        plugin_id: String,
        update: bool,
        result: Result<MarketplaceInstallOutcome, MarketplaceInstallError>,
        cx: &mut Context<Self>,
    ) {
        // 无论成败都重扫：成功让新版本生效；失败把刚才停掉的旧版本拉回来。
        self.center.update(cx, |center, cx| {
            center.finish_marketplace_install(&plugin_id, cx)
        });
        self.operation_notices.insert(
            plugin_id,
            match result {
                Ok(outcome) => OperationNotice {
                    message: format!(
                        "{}「{}」v{} 成功{}{}",
                        if update { "更新" } else { "安装" },
                        outcome.plugin_id,
                        outcome.version,
                        if outcome.replaced {
                            "（已替换旧版本）"
                        } else {
                            ""
                        },
                        if outcome.preserved_settings {
                            "（已保留原设置）"
                        } else {
                            ""
                        },
                    ),
                    is_error: false,
                },
                Err(error) => OperationNotice {
                    message: error.to_string(),
                    is_error: true,
                },
            },
        );
        cx.notify();
    }

    /// 二次确认后卸载一个插件。
    fn confirm_uninstall(&mut self, plugin_id: String, cx: &mut Context<Self>) {
        self.pending_uninstall = None;
        let center = self.center.clone();
        let result = center.update(cx, |center, cx| center.uninstall_plugin(&plugin_id, cx));
        self.operation_notices.insert(
            plugin_id,
            match result {
                Ok(()) => OperationNotice {
                    message: "插件已卸载".to_string(),
                    is_error: false,
                },
                Err(error) => OperationNotice {
                    message: error,
                    is_error: true,
                },
            },
        );
        cx.notify();
    }

    // -----------------------------------------------------------------------
    // 已安装标签页
    // -----------------------------------------------------------------------

    /// 已安装卡片上的「卸载」入口：二次点击确认，避免误删。
    ///
    /// 第一次点击只切换到「确认卸载 / 取消」，第二次才真正停用、删除目录并
    /// 刷新列表；`pending_uninstall` 同时只保留一个目标。
    fn render_uninstall_controls(
        &self,
        plugin_id: &str,
        button_key: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.pending_uninstall.as_deref() == Some(plugin_id) {
            let confirm_id = SharedString::from(format!("hub-uninstall-confirm-{button_key}"));
            let cancel_id = SharedString::from(format!("hub-uninstall-cancel-{button_key}"));
            h_flex()
                .items_center()
                .gap(px(4.))
                .child(
                    Button::new(confirm_id)
                        .danger()
                        .small()
                        .label("确认卸载")
                        .on_click(cx.listener({
                            let plugin_id = plugin_id.to_string();
                            move |view, _, _, cx| view.confirm_uninstall(plugin_id.clone(), cx)
                        })),
                )
                .child(
                    Button::new(cancel_id)
                        .ghost()
                        .small()
                        .label("取消")
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.pending_uninstall = None;
                            cx.notify();
                        })),
                )
                .into_any_element()
        } else {
            let uninstall_id = SharedString::from(format!("hub-uninstall-{button_key}"));
            let installing = self.is_installing(plugin_id);
            Button::new(uninstall_id)
                .ghost()
                .small()
                .label("卸载")
                // 安装 / 更新进行中时目录正处于替换窗口，先禁用卸载入口。
                .when(installing, |this| this.disabled(true))
                .on_click(cx.listener({
                    let plugin_id = plugin_id.to_string();
                    move |view, _, _, cx| {
                        view.pending_uninstall = Some(plugin_id.clone());
                        cx.notify();
                    }
                }))
                .into_any_element()
        }
    }

    /// 一张已安装插件卡片。
    fn render_installed_card(
        &self,
        plugin: &DiscoveredPlugin,
        enabled: bool,
        palette: &TokenPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (status, capabilities, settings_count) = {
            let center = self.center.read(cx);
            (
                center
                    .host()
                    .status(plugin.id())
                    .cloned()
                    .unwrap_or(PluginStatus::Disabled),
                center.host().capabilities(plugin.id()).len(),
                center
                    .host()
                    .settings_schema(plugin.id())
                    .map(|schema| schema.fields().len())
                    .unwrap_or(0),
            )
        };
        let plugin_id = plugin.id().to_string();
        let badges = permission_badges_with_risk(&plugin.manifest.permissions);
        let control = self.center.clone();
        let tier = plugin.manifest.runtime_tier;
        let mcp_exposed = self.center.read(cx).is_mcp_exposed(plugin.id(), cx);

        let mut card = v_flex()
            .w_full()
            .gap(px(8.))
            .p(px(12.))
            .rounded(px(10.))
            .bg(palette.surface)
            .border_1()
            .border_color(palette.border)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        h_flex()
                            .min_w_0()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                // 对齐 Kettu `features/marketplace/redesign.css:1320-1334` `.mx-icon-tile--sm`：
                                // 30×30、8px 圆角、无描边 `--bg-subtle` 底托 + `--muted` 图标。
                                div()
                                    .flex_shrink_0()
                                    .size(px(30.))
                                    .rounded(px(8.))
                                    .bg(palette.muted.alpha(0.28))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(render_plugin_icon(
                                        &PluginIconSource::for_plugin(
                                            &plugin.manifest.navigation.icon,
                                            plugin.custom_icon_path.as_deref(),
                                        ),
                                        px(16.),
                                        palette.muted,
                                    )),
                            )
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(palette.foreground)
                                            .child(plugin.manifest.name.clone()),
                                    )
                                    .child(crate::plugins::renderer::render_runtime_tier_chip(
                                        plugin.manifest.runtime_tier,
                                        palette,
                                    )),
                            )
                            .child(status_badge(&status, palette, cx))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(palette.muted)
                                    .child(format!("v{}", plugin.manifest.version)),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                Button::new(SharedString::from(format!(
                                    "hub-open-{}",
                                    plugin.id()
                                )))
                                .ghost()
                                .small()
                                .label("打开")
                                .when(!enabled, |this| this.disabled(true))
                                .on_click({
                                    let on_open_page = self.on_open_page.clone();
                                    let plugin_id = plugin_id.clone();
                                    move |_, window, cx| on_open_page(&plugin_id, window, cx)
                                }),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "hub-settings-{}",
                                    plugin.id()
                                )))
                                .ghost()
                                .small()
                                .label("设置")
                                .when(settings_count == 0, |this| this.disabled(true))
                                .on_click({
                                    let on_open_settings = self.on_open_settings.clone();
                                    let plugin_id = plugin_id.clone();
                                    move |_, window, cx| on_open_settings(&plugin_id, window, cx)
                                }),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "hub-reload-{}",
                                    plugin.id()
                                )))
                                .ghost()
                                .small()
                                .label("重新加载")
                                .on_click({
                                    let control = control.clone();
                                    let plugin_id = plugin_id.clone();
                                    move |_, _, cx| {
                                        control.update(cx, |center, cx| {
                                            center.reload(&plugin_id, cx);
                                        });
                                    }
                                }),
                            )
                            .child(
                                Button::new(SharedString::from(format!("hub-mcp-{}", plugin.id())))
                                    .ghost()
                                    .small()
                                    .label(if mcp_exposed {
                                        "MCP 已暴露"
                                    } else {
                                        "MCP 未暴露"
                                    })
                                    .tooltip("允许 Agent 通过 MCP 调用此插件的能力")
                                    .when(!enabled, |this| this.disabled(true))
                                    .on_click({
                                        let control = control.clone();
                                        let plugin_id = plugin_id.clone();
                                        move |_, _, cx| {
                                            control.update(cx, |center, cx| {
                                                center.set_plugin_mcp_exposed(
                                                    &plugin_id,
                                                    !mcp_exposed,
                                                    cx,
                                                );
                                            });
                                        }
                                    }),
                            )
                            .child(
                                Switch::new(SharedString::from(format!(
                                    "hub-toggle-{}",
                                    plugin.id()
                                )))
                                .checked(enabled)
                                .on_change({
                                    let control = control.clone();
                                    let toggle_id = plugin_id.clone();
                                    move |checked, _, cx| {
                                        control.update(cx, |center, cx| {
                                            center.set_enabled(&toggle_id, *checked, cx);
                                        });
                                    }
                                }),
                            )
                            .child(self.render_uninstall_controls(plugin.id(), &plugin_id, cx)),
                    ),
            );
        if !plugin.manifest.description.is_empty() {
            card = card.child(
                div()
                    .text_size(px(12.))
                    .text_color(palette.muted)
                    .child(plugin.manifest.description.clone()),
            );
        }
        // 元信息只留「让你判断要不要打开它」的部分：包目录绝对路径属于排障
        // 细节，摆在卡片上只会把这一行挤成一条难读的长串。
        card = card.child(
            div()
                .text_size(px(11.))
                .text_color(palette.muted)
                .child(format!(
                    "{} · {} 项设置 · {} 项能力",
                    plugin.id(),
                    settings_count,
                    capabilities,
                )),
        );
        // 运行档位提示：sidecar 的第一句话必须是「原生可信进程、不受沙箱限制」，
        // 不能让用户把能力声明误读成宿主拦截项。
        card = card.child(crate::plugins::renderer::render_runtime_tier_notice(
            tier, palette,
        ));
        if !badges.is_empty() {
            // 与市场卡片 / 详情页共用同一份着色：只有写入 / 执行 / 联网带警示色。
            card = card.child(
                h_flex().w_full().flex_wrap().gap(px(4.)).children(
                    badges
                        .into_iter()
                        .map(|(label, risky)| render_permission_chip(label, risky, palette)),
                ),
            );
        }
        if let Some(reason) = status.fault_reason() {
            card = card.child(
                div()
                    .text_size(px(11.))
                    .text_color(palette.danger)
                    .child(format!("错误：{reason}")),
            );
        }
        if let Some(notice) = self.operation_notices.get(plugin.id()) {
            card = card.child(
                div()
                    .text_size(px(11.))
                    .text_color(if notice.is_error {
                        palette.danger
                    } else {
                        palette.success
                    })
                    .child(notice.message.clone()),
            );
        }
        card.into_any_element()
    }

    /// 「未通过校验的目录」提示区。
    fn render_rejected(&self, rejected: &[RejectedPlugin], palette: &TokenPalette) -> AnyElement {
        v_flex()
            .w_full()
            .gap(px(4.))
            .children(rejected.iter().map(|rejected| {
                v_flex()
                    .w_full()
                    .gap(px(1.))
                    .p(px(8.))
                    .rounded(px(8.))
                    .bg(palette.danger.alpha(0.06))
                    .border_1()
                    .border_color(palette.danger.alpha(0.25))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(palette.danger)
                            .child(format!("{}：{}", rejected.dir_name, rejected.reason)),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(palette.muted)
                            .child(rejected.package_dir.display().to_string()),
                    )
                    .into_any_element()
            }))
            .into_any_element()
    }

    /// 已安装标签页的内容。
    fn render_installed(&self, palette: &TokenPalette, cx: &mut Context<Self>) -> AnyElement {
        let query = self.installed_search.read(cx).value().to_string();
        let (plugins, enabled, rejected, last_error) = {
            let center = self.center.read(cx);
            (
                center.host().plugins().to_vec(),
                center
                    .enabled_summaries(cx)
                    .into_iter()
                    .map(|summary| summary.id)
                    .collect::<Vec<_>>(),
                center.host().rejected().to_vec(),
                center.last_error().map(str::to_string),
            )
        };
        let visible: Vec<&DiscoveredPlugin> = plugins
            .iter()
            .filter(|plugin| installed_matches(plugin, &query))
            .collect();

        // 工具行：左侧搜索，右侧只属于本地插件的操作组（重新扫描 / 打开目录）。
        // 能力数 / 组件槽 / 后端 / 根目录是开发者排障信息，摆在用户第一眼的
        // 位置纯属噪音；「重新扫描」和「打开插件目录」也只服务于已安装页，
        // 不再占据全局 Header。
        let center = self.center.clone();
        let mut content = v_flex().w_full().gap(HUB_CARD_GAP).child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .w(HUB_SEARCH_WIDTH)
                        .child(Input::new(&self.installed_search).small().cleanable(true)),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap(px(4.))
                        .child(
                            div()
                                .mr(px(4.))
                                .text_size(px(11.))
                                .text_color(palette.muted)
                                .child(format!("共 {} 个插件", plugins.len())),
                        )
                        .child(
                            Button::new("plugin-hub-rescan")
                                .ghost()
                                .small()
                                .icon(Icon::new(gpui_kit::assets::IconName::RefreshCw).size_4())
                                .tooltip("重新扫描本地插件")
                                .accessibility_label("重新扫描本地插件")
                                .on_click({
                                    let center = center.clone();
                                    move |_, _, cx| {
                                        center.update(cx, |center, cx| center.rescan(cx));
                                    }
                                }),
                        )
                        .child(
                            Button::new("plugin-hub-dir")
                                .ghost()
                                .small()
                                .icon(Icon::new(gpui_kit::assets::IconName::FolderOpen).size_4())
                                .tooltip("打开本地插件目录")
                                .accessibility_label("打开本地插件目录")
                                .on_click(move |_, _, cx| {
                                    center.update(cx, |center, cx| {
                                        center.open_plugins_dir(cx);
                                    });
                                }),
                        ),
                ),
        );

        if let Some(error) = last_error {
            content = content.child(
                div()
                    .w_full()
                    .text_size(px(12.))
                    .text_color(palette.danger)
                    .child(error),
            );
        }

        if plugins.is_empty() {
            content = content.child(
                v_flex()
                    .w_full()
                    .items_center()
                    .gap(px(4.))
                    .py(px(24.))
                    .child(
                        Icon::new(gpui_kit::assets::IconName::Puzzle)
                            .with_size(px(22.))
                            .text_color(palette.muted),
                    )
                    .child(
                        div()
                            .text_size(px(14.))
                            .text_color(palette.foreground)
                            .child("还没有安装插件"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(palette.muted)
                            .child("把包含 plugin.toml 的插件目录放进插件目录后点「重新扫描」"),
                    ),
            );
        } else if visible.is_empty() {
            content = content.child(
                div()
                    .w_full()
                    .py(px(24.))
                    .text_size(px(12.))
                    .text_color(palette.muted)
                    .child(format!("没有匹配「{query}」的插件")),
            );
        } else {
            content = content.child(
                v_flex().w_full().gap(HUB_CARD_GAP).children(
                    visible
                        .iter()
                        .map(|plugin| {
                            let is_enabled = enabled.iter().any(|id| id == plugin.id());
                            self.render_installed_card(plugin, is_enabled, palette, cx)
                        })
                        .collect::<Vec<_>>(),
                ),
            );
        }

        if !rejected.is_empty() {
            content = content.child(
                v_flex()
                    .w_full()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.foreground)
                            .child("未通过校验的目录"),
                    )
                    .child(self.render_rejected(&rejected, palette)),
            );
        }

        content.into_any_element()
    }

    // -----------------------------------------------------------------------
    // 插件市场标签页
    // -----------------------------------------------------------------------

    /// 市场工具条：搜索 + 分类（下划线页签）+ 刷新 + 市场源配置开关。
    fn render_market_toolbar(
        &self,
        palette: &TokenPalette,
        now: Instant,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let toolbar = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .w(HUB_SEARCH_WIDTH)
                            .child(Input::new(&self.market_search).small().cleanable(true)),
                    )
                    .child(
                        // 分类是筛选维度、不是页面级切换：下划线页签比一排
                        // 胶囊安静得多，也不会和卡片里的权限胶囊撞形。
                        TabBar::new("plugin-market-categories")
                            .underline()
                            .small()
                            .selected_index(
                                MarketplaceCategory::ALL
                                    .iter()
                                    .position(|category| *category == self.market_category)
                                    .unwrap_or(0),
                            )
                            .children(
                                MarketplaceCategory::ALL
                                    .into_iter()
                                    .map(|category| Tab::new().label(category.label())),
                            )
                            .on_click(cx.listener(Self::on_category_click)),
                    ),
            )
            .child(
                // 与「已安装」工具条同一视觉密度：纯图标 + tooltip 的紧凑按钮组，
                // 右侧基线保持一致，不再用带文字的按钮把工具条撑高。
                h_flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        Button::new("plugin-market-refresh")
                            .ghost()
                            .small()
                            .icon(Icon::new(gpui_kit::assets::IconName::RefreshCw).size_4())
                            .tooltip("刷新市场索引")
                            .accessibility_label("刷新市场索引")
                            .on_click(cx.listener(|view, _, _, cx| view.refresh_marketplace(cx))),
                    )
                    .child(
                        Button::new("plugin-market-source-toggle")
                            .ghost()
                            .small()
                            .selected(self.source_expanded)
                            .icon(Icon::new(gpui_kit::assets::IconName::SlidersHorizontal).size_4())
                            .tooltip("市场源配置")
                            .accessibility_label("市场源配置")
                            .on_click(cx.listener(|view, _, _, cx| {
                                let expanded = !view.source_expanded;
                                view.set_source_expanded(expanded, cx);
                            })),
                    ),
            );

        // 「市场源配置」是可展开的整行面板，永远排在工具条下方（不能塞进
        // 上面这条 `h_flex`，否则会跟搜索框、分类胶囊挤在同一行）。
        //
        // 显隐走 `PresenceTransition`：打开 / 关闭都是双向动画，关闭时先渐出、
        // 进度落到阈值以下才卸载节点；中途再次点击会从当前进度折返。
        let source_progress = self.source_presence.progress(now);
        v_flex()
            .w_full()
            .gap(px(8.))
            .child(toolbar)
            .when(self.source_presence.is_mounted(now), |this| {
                this.child(
                    div()
                        .w_full()
                        .opacity(presence_opacity(source_progress))
                        .pt(presence_offset(source_progress))
                        .child(self.render_source_config(palette, cx)),
                )
            })
            .into_any_element()
    }

    /// 可展开的「市场源配置」区：查看 / 修改 `marketplace_url` + 恢复默认源。
    fn render_source_config(&self, palette: &TokenPalette, cx: &mut Context<Self>) -> AnyElement {
        let notice = self.source_notice.clone();
        v_flex()
            .w_full()
            .gap(px(6.))
            .p(px(10.))
            .rounded(px(8.))
            .bg(palette.surface)
            .border_1()
            .border_color(palette.border)
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(palette.muted)
                    .child(format!(
                        "索引源必须是 https://、本机 http://127.0.0.1 / http://localhost 或 file:// 地址；默认源：{DEFAULT_MARKETPLACE_URL}"
                    )),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.source_input).small()),
                    )
                    .child(
                        Button::new("plugin-market-source-save")
                            .outline()
                            .small()
                            .label("保存并刷新")
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.save_source_url(window, cx);
                            })),
                    )
                    .child(
                        Button::new("plugin-market-source-default")
                            .ghost()
                            .small()
                            .label("恢复默认源")
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.restore_default_source(window, cx);
                            })),
                    ),
            )
            .when_some(notice, |this, notice| {
                this.child(
                    div()
                        .text_size(px(11.))
                        .text_color(if notice.is_error {
                            palette.danger
                        } else {
                            palette.muted
                        })
                        .child(notice.message),
                )
            })
            .into_any_element()
    }

    /// 市场索引不可用时的引导卡（仓库未上线 / 离线 / 源写错）。
    fn render_marketplace_unavailable(
        &self,
        reason: &str,
        palette: &TokenPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let url = self.source_url(cx);
        v_flex()
            .w_full()
            .items_center()
            .gap(px(6.))
            .p(px(20.))
            .rounded(px(10.))
            .bg(palette.surface)
            .border_1()
            .border_color(palette.border)
            .child(
                Icon::new(gpui_kit::assets::IconName::Store)
                    .with_size(px(22.))
                    .text_color(palette.muted),
            )
            .child(
                div()
                    .text_size(px(14.))
                    .text_color(palette.foreground)
                    .child("插件市场暂时不可用"),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(palette.muted)
                    .child("官方市场仓库尚未上线，或当前网络无法访问该索引地址。"),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(palette.muted)
                    .child(format!("当前索引地址：{url}")),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(palette.danger)
                    .child(reason.to_string()),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Button::new("plugin-market-retry")
                            .outline()
                            .small()
                            .label("重试")
                            .on_click(cx.listener(|view, _, _, cx| view.refresh_marketplace(cx))),
                    )
                    .child(
                        Button::new("plugin-market-configure")
                            .ghost()
                            .small()
                            .label("配置自定义源")
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.set_source_expanded(true, cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    /// 一个市场条目卡片：图标 / 名称 / 状态在顶行，简介在中层，权限与操作收在
    /// 底栏。
    ///
    /// 卡片在双列网格里均分一行宽度，所以内容一律 `min_w_0` + 截断，长描述 /
    /// 长徽章不会把另一列挤扁；权限胶囊不上色，只有「已安装 / 有更新」才贴
    /// 状态胶囊，未安装是常态，不额外标记也不写灰字。
    fn render_market_entry(
        &self,
        entry: &MarketplaceEntry,
        installed_version: Option<&str>,
        palette: &TokenPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = install_state_for(entry, installed_version);
        let icon_source = PluginIconSource::for_marketplace(entry);
        let permissions = permission_badges_with_risk(&entry.permissions);

        let status_chip = match &state {
            MarketplaceInstallState::NotInstalled => None,
            MarketplaceInstallState::Installed => Some((palette.success, "已安装")),
            MarketplaceInstallState::UpdateAvailable { .. } => Some((palette.primary, "有更新")),
        };

        let mut card = v_flex()
            .min_w_0()
            .gap(px(10.))
            .pt(px(14.))
            .px(px(14.))
            .pb(px(16.))
            .rounded(px(14.))
            .bg(palette.surface)
            .border_1()
            .border_color(palette.border.alpha(0.55))
            .shadow(vec![
                gpui_kit::component::box_shadow(
                    px(0.),
                    px(1.),
                    px(3.),
                    px(0.),
                    gpui::black().alpha(0.06),
                ),
                gpui_kit::component::box_shadow(
                    px(0.),
                    px(0.),
                    px(1.),
                    px(0.),
                    gpui::black().alpha(0.04),
                ),
            ])
            .hover(|style| {
                style.shadow(vec![
                    gpui_kit::component::box_shadow(
                        px(0.),
                        px(4.),
                        px(12.),
                        px(0.),
                        gpui::black().alpha(0.10),
                    ),
                    gpui_kit::component::box_shadow(
                        px(0.),
                        px(1.),
                        px(3.),
                        px(0.),
                        gpui::black().alpha(0.06),
                    ),
                ])
            })
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        h_flex()
                            .min_w_0()
                            .items_center()
                            .gap(px(12.))
                            .child(
                                // 对齐 Kettu `features/marketplace/redesign.css:1320-1329` `.mx-icon-tile`：
                                // 40×40、11px 圆角、无描边 `--bg-subtle` 底托 + `--muted` 图标。
                                div()
                                    .flex_shrink_0()
                                    .size(px(40.))
                                    .rounded(px(11.))
                                    .bg(palette.muted.alpha(0.28))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(render_plugin_icon(
                                        &icon_source,
                                        px(20.),
                                        palette.muted,
                                    )),
                            )
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(
                                        // 点标题进详情：和底栏「详情」是同一条路径。
                                        div()
                                            .id(SharedString::from(format!(
                                                "market-title-{}",
                                                entry.id
                                            )))
                                            .min_w_0()
                                            .truncate()
                                            .cursor_pointer()
                                            .text_size(px(15.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(palette.foreground)
                                            .hover(|style| style.text_color(palette.primary))
                                            .child(entry.name.clone())
                                            .on_click(cx.listener({
                                                let plugin_id = entry.id.clone();
                                                move |view, _, _, cx| {
                                                    view.select_market_plugin(plugin_id.clone(), cx)
                                                }
                                            })),
                                    )
                                    .child(
                                        h_flex()
                                            .min_w_0()
                                            .items_center()
                                            .gap(px(6.))
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(px(11.))
                                                    .text_color(palette.muted)
                                                    .child(market_entry_meta(entry)),
                                            )
                                            .child(
                                                crate::plugins::renderer::render_runtime_tier_chip(
                                                    entry.runtime_tier,
                                                    palette,
                                                ),
                                            ),
                                    ),
                            ),
                    )
                    .when_some(status_chip, |this, (color, label)| {
                        this.child(
                            div()
                                .flex_shrink_0()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(px(999.))
                                .bg(color.alpha(0.12))
                                .border_1()
                                .border_color(color.alpha(0.35))
                                .text_size(px(11.))
                                .text_color(color)
                                .child(label),
                        )
                    }),
            );

        // ---- 中层：简介 + 阶段文案 + 操作回执 -------------------------------
        // 三者紧挨着堆在同一个紧凑列里（间距 6px）：回执属于刚发生的事，
        // 不该和简介之间拉出跟段落一样大的空档。
        let mut middle = v_flex().w_full().gap(px(6.));
        if !entry.description.is_empty() {
            middle = middle.child(
                div()
                    .w_full()
                    .text_size(px(12.))
                    .line_height(relative(1.4))
                    .text_color(palette.muted)
                    .line_clamp(2)
                    .child(entry.description.clone()),
            );
        }

        // 安装 / 更新进行中：只留一行阶段文案。进度条统一在顶部队列里，
        // 卡片里再画一根只是同一份进度重复两遍。
        if let Some(task) = self.installing.get(&entry.id) {
            middle = middle.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Icon::new(gpui_kit::assets::IconName::LoaderCircle)
                            .with_size(px(12.))
                            .text_color(palette.primary),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(palette.primary)
                            .child(format!(
                                "{} · {}",
                                if task.is_update {
                                    "更新中"
                                } else {
                                    "安装中"
                                },
                                install_queue::install_phase_label(task.progress.as_ref()),
                            )),
                    ),
            );
        }

        if let Some(notice) = self.operation_notices.get(&entry.id) {
            middle = middle.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(11.))
                    .text_color(if notice.is_error {
                        palette.danger
                    } else {
                        palette.success
                    })
                    .child(notice.message.clone()),
            );
        }
        card = card.child(middle);

        // 把同一行里较矮的卡片撑到等高：底栏始终贴底对齐。
        card = card.child(div().flex_1());

        card.child(
            v_flex()
                .w_full()
                .gap(px(8.))
                .pt(px(10.))
                .child(div().w_full().h(px(1.)).bg(palette.border.alpha(0.6)))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(render_permission_chip_row(
                            &permissions,
                            Some(MARKET_PERMISSION_CHIP_LIMIT),
                            palette,
                        ))
                        .child(self.render_market_entry_actions(entry, &state, palette, cx)),
                ),
        )
        .into_any_element()
    }

    /// 市场卡片底栏右侧的操作区：最多「详情」+ 一个主操作。
    ///
    /// - 本地有安装包可装 / 可更新 → 「安装」/「更新」（primary，执行中禁用）；
    /// - 已经装过（含「有更新但索引没给安装包」）→ 「打开」（outline，
    ///   走 [`OpenPluginPage`] 打开插件页面）；
    /// - 既没装过、索引里也没有安装包 → 一句 11px 说明兜底。
    ///
    /// 主页入口只在详情页导航栏，卡片是浏览面，不该同时背四个入口。
    fn render_market_entry_actions(
        &self,
        entry: &MarketplaceEntry,
        state: &MarketplaceInstallState,
        palette: &TokenPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let has_archive = !entry.download_url.trim().is_empty();
        let installing = self.is_installing(&entry.id);
        let update = matches!(state, MarketplaceInstallState::UpdateAvailable { .. });
        let installed = matches!(state, MarketplaceInstallState::Installed);

        let detail_id = entry.id.clone();
        let mut actions = h_flex().flex_shrink_0().items_center().gap(px(6.)).child(
            Button::new(SharedString::from(format!("market-detail-{}", entry.id)))
                .ghost()
                .small()
                .label("详情")
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.select_market_plugin(detail_id.clone(), cx)
                })),
        );

        if has_archive && !installed {
            let button_id = SharedString::from(format!("market-install-{}", entry.id));
            let label = if installing {
                if update {
                    "更新中…"
                } else {
                    "安装中…"
                }
            } else if update {
                "更新"
            } else {
                "安装"
            };
            let entry = entry.clone();
            actions = actions.child(
                Button::new(button_id)
                    .primary()
                    .small()
                    .label(label)
                    .when(installing, |this| this.disabled(true))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.start_marketplace_install(&entry, update, cx);
                    })),
            );
        } else if installed || update {
            let on_open_page = self.on_open_page.clone();
            let plugin_id = entry.id.clone();
            actions = actions.child(
                Button::new(SharedString::from(format!("market-open-{}", entry.id)))
                    .outline()
                    .small()
                    .label("打开")
                    .on_click(move |_, window, cx| on_open_page(&plugin_id, window, cx)),
            );
        } else {
            actions = actions.child(
                div()
                    .text_size(px(11.))
                    .text_color(palette.muted)
                    .child("索引暂未提供安装包"),
            );
        }

        actions.into_any_element()
    }

    /// 插件市场标签页的内容。
    ///
    /// `motion_enabled` 由 [`Render::render`] 传入（`reduce_motion` 的取反）：
    /// 详情页与列表区域的入场都在这里决定是否包一层动画。
    fn render_marketplace(
        &self,
        palette: &TokenPalette,
        motion_enabled: bool,
        now: Instant,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut content = v_flex()
            .w_full()
            .gap(HUB_CARD_GAP)
            .child(self.render_market_toolbar(palette, now, cx));

        match &self.market {
            MarketplaceState::Idle | MarketplaceState::Loading => {
                content = content.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(6.))
                        .py(px(24.))
                        .child(
                            Icon::new(gpui_kit::assets::IconName::LoaderCircle)
                                .with_size(px(16.))
                                .text_color(palette.muted),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(palette.muted)
                                .child("正在拉取插件索引…"),
                        ),
                );
            }
            MarketplaceState::Unavailable(reason) => {
                content = content.child(self.render_marketplace_unavailable(reason, palette, cx));
            }
            MarketplaceState::Ready(index) => {
                // 详情页优先：选中的条目还在索引里就整页渲染详情（自带返回按钮）。
                if let Some(entry) = self
                    .selected_market_plugin
                    .as_deref()
                    .and_then(|plugin_id| index.find(plugin_id))
                {
                    let installed = self.installed_version_of(&entry.id, cx);
                    let readme = self
                        .readme_cache
                        .get(&entry.id)
                        .cloned()
                        .unwrap_or_default();
                    let detail = MarketDetailView {
                        entry,
                        state: install_state_for(entry, installed.as_deref()),
                        installing: self.is_installing(&entry.id),
                        install_progress: self
                            .installing
                            .get(&entry.id)
                            .and_then(|task| task.progress.as_ref()),
                        notice: self
                            .operation_notices
                            .get(&entry.id)
                            .map(|notice| (notice.message.as_str(), notice.is_error)),
                        readme: &readme,
                    };
                    let page = cx.entity().downgrade();
                    let on_action = move |action: MarketDetailAction,
                                          _: &ClickEvent,
                                          window: &mut Window,
                                          cx: &mut App| {
                        let _ = page.update(cx, |view, cx| {
                            view.on_market_detail_action(action, window, cx)
                        });
                    };
                    // 详情页的入场由 [`Render::render`] 那层统一包装负责：body 的
                    // key 已经带上 `marketplace-detail-<id>`，这里再包一层会让
                    // 位移与透明度叠成两次，看起来像顿一下。
                    return render_market_detail(detail, palette, on_action);
                }

                let query = self.market_search.read(cx).value().to_string();
                let visible = filter_marketplace(&index.plugins, &query, self.market_category);
                if visible.is_empty() {
                    content = content.child(
                        div()
                            .w_full()
                            .py(px(24.))
                            .text_size(px(12.))
                            .text_color(palette.muted)
                            .child(if query.trim().is_empty() {
                                "该分类下暂时没有插件".to_string()
                            } else {
                                format!("没有匹配「{query}」的插件")
                            }),
                    );
                } else {
                    let page = paginate_slice(&visible, self.market_page, MARKET_PAGE_SIZE);
                    // 双列商店网格：两列严格等宽（`repeat(2, minmax(0, 1fr))`），
                    // 落单的卡片留在左列，不会被拉成一条横带。
                    let mut list = v_flex().w_full().gap(HUB_CARD_GAP).child(
                        div()
                            .w_full()
                            .grid()
                            .grid_cols(MARKET_GRID_COLUMNS as u16)
                            .gap(MARKET_GRID_GAP)
                            .children(
                                page.items
                                    .iter()
                                    .copied()
                                    .map(|entry| {
                                        let installed_version =
                                            self.installed_version_of(&entry.id, cx);
                                        self.render_market_entry(
                                            entry,
                                            installed_version.as_deref(),
                                            palette,
                                            cx,
                                        )
                                    })
                                    .collect::<Vec<_>>(),
                            ),
                    );
                    if page.page_count > 1 {
                        let last_page = page.page_count - 1;
                        let pager = cx.entity().downgrade();
                        let on_page =
                            move |target: usize, _: &ClickEvent, _: &mut Window, cx: &mut App| {
                                let _ = pager.update(cx, |view, cx| {
                                    view.market_page = target.min(last_page);
                                    view.market_list_generation =
                                        view.market_list_generation.wrapping_add(1);
                                    cx.notify();
                                });
                            };
                        list = list.child(render_market_pager(
                            "plugin-market-pager",
                            page.page,
                            page.page_count,
                            visible.len(),
                            palette,
                            on_page,
                        ));
                    }
                    // 只把「网格 + 分页器」这一块包进入场：切分类 / 翻页时上方
                    // 的搜索框与分类栏原地不动，不会整片抖动。分类 / 翻页是
                    // 同级切换，明确标记 `Up`，不与列表 → 详情的方向钻取混用。
                    content = content.child(animated_enter_directional(
                        transition_id(
                            "plugin-market-list",
                            &format!("{}-{}", self.market_category.key(), page.page),
                            self.market_list_generation,
                        ),
                        MotionDirection::Up,
                        motion_enabled,
                        list,
                    ));
                }
                // 底部只留一句可读的索引元信息：时间转成易读格式，源地址不再
                // 裸打在页脚（要看完整地址去「市场源配置」）。
                content = content.child(
                    div()
                        .w_full()
                        .text_size(px(11.))
                        .text_color(palette.muted)
                        .child(format!(
                            "索引 {} 个条目 · 更新于 {} · 市场源可在「市场源配置」查看",
                            index.plugins.len(),
                            format_index_timestamp(&index.updated_at),
                        )),
                );
            }
        }

        content.into_any_element()
    }

    /// 顶部标题 + 状态概览 + 标签页。
    ///
    /// 导航与操作严格分离：Header 只负责「我在哪 / 去哪个标签页」，所有
    /// 具体操作都下沉到各标签页自己的工具条，避免同一个动作在两层出现。
    fn render_header(&self, palette: &TokenPalette, cx: &mut Context<Self>) -> AnyElement {
        let (installed_count, running_count) = {
            let host = self.center.read(cx).host();
            (host.plugins().len(), host.running_count())
        };

        v_flex()
            .w_full()
            .flex_shrink_0()
            .gap(px(10.))
            .px(HUB_PADDING_X)
            .pt(px(20.))
            .pb(px(14.))
            .child(
                h_flex()
                    .w_full()
                    .max_w(HUB_CONTENT_MAX_WIDTH)
                    .mx_auto()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        v_flex()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(24.))
                                    .font_semibold()
                                    .text_color(palette.foreground)
                                    .child("插件中心"),
                            )
                            .child(div().text_size(px(12.)).text_color(palette.muted).child(
                                format!("已安装 {installed_count} 个 · 运行中 {running_count} 个"),
                            )),
                    )
                    .child(
                        // 一级切换 Tab 是 Header 里唯一的交互元素。
                        TabBar::new("plugin-hub-tabs")
                            .pill()
                            .small()
                            .selected_index(self.tab.index())
                            .children(
                                HubTab::ALL
                                    .into_iter()
                                    .map(|tab| Tab::new().label(tab.label())),
                            )
                            .on_click(cx.listener(Self::on_tab_click)),
                    ),
            )
            .child(div().w_full().h(px(1.)).bg(palette.border))
            .into_any_element()
    }
}

impl Render for PluginHubView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette_from_app(cx);
        let motion_enabled = !self.center.read(cx).reduce_motion(cx);
        // 「市场源配置」的显隐推进：每帧把真实开关同步给状态机（目标没变时
        // 内部直接返回）；渐出还没播完就继续请求下一帧，播完自动停止调度。
        let now = Instant::now();
        self.source_presence
            .set_open(self.source_expanded, now, !motion_enabled);
        if self.source_presence.is_running(now) {
            window.request_animation_frame();
        }
        // 「正在安装」队列同样走双向显隐：任务开始时淡入，全部完成后渐出，
        // 播完才卸载。每帧重复调用 set_open 是安全的（目标没变直接返回）。
        self.queue_presence
            .set_open(!self.installing.is_empty(), now, !motion_enabled);
        if self.queue_presence.is_running(now) {
            window.request_animation_frame();
        }
        let queue_progress = self.queue_presence.progress(now);
        let queue_mounted = self.queue_presence.is_mounted(now);
        let body = match self.tab {
            HubTab::Installed => self.render_installed(&palette, cx),
            HubTab::Marketplace => self.render_marketplace(&palette, motion_enabled, now, cx),
        };
        // 有远程图标在下载时挂一个轻量轮询，下载完成立即重绘。
        //
        // 必须放在 body 构建之后：远程图标的状态是在渲染时才从「没有」变成
        // `Pending` 的，先启动轮询会因为当时还没有待下载图标而直接返回，只能
        // 等下一次重绘，首屏图标就会一直停在占位图上。
        self.ensure_icon_poll(cx);
        // 市场页的 key 要区分列表与详情：两者共用同一个标签页，只按 tab 拼 id
        // 会让「列表 ↔ 详情」看起来像普通重绘（入场不重播）。
        let body_key = if self.market_detail_active() {
            format!(
                "marketplace-detail-{}",
                self.selected_market_plugin.as_deref().unwrap_or_default()
            )
        } else if self.tab == HubTab::Marketplace {
            "marketplace-list".to_string()
        } else {
            self.tab.key().to_string()
        };
        // 层级方向感：标签页切换上浮，列表 ↔ 详情按钻取 / 返回方向推拉。
        let body = animated_enter_directional(
            transition_id("plugin-hub-body", &body_key, self.generation),
            self.body_direction,
            motion_enabled,
            body,
        );
        // 详情页自带「返回 + 面包屑」导航：此时不再挂插件中心的标题栏，避免
        // 「插件中心 · 已安装 N 个」和详情页导航叠成双层顶栏。
        let in_detail = self.market_detail_active();
        let header = (!in_detail).then(|| self.render_header(&palette, cx));
        // 「正在安装」队列整块出现 / 消失：由 `PresenceTransition` 驱动。
        // 任务开始时淡入；全部完成后先淡出、播完才卸载，不再瞬间闪没。
        // 渐出期间沿用最后一帧任务快照——此时 `installing` 已清空，没有快照
        // 就只能渲染出空白。任务新增时快照自然带上新条目。
        if !self.installing.is_empty() {
            self.queue_snapshot = self.installing.values().cloned().collect();
        }
        let queue_panel = if queue_mounted {
            install_queue::render_install_queue(&self.queue_snapshot, &palette).map(|panel| {
                div()
                    .w_full()
                    .opacity(presence_opacity(queue_progress))
                    .pt(presence_offset(queue_progress))
                    .child(panel)
                    .into_any_element()
            })
        } else {
            // 渐出播完：清掉快照，不在内存里留过期任务。
            self.queue_snapshot.clear();
            None
        };

        v_flex()
            .id("plugin-hub")
            .size_full()
            .min_h_0()
            .when_some(header, |this, header| this.child(header))
            // 「正在安装（N）」队列固定在 Header 下方、可滚动内容区上方，
            // 两个标签页都能看到同一份进度。
            .when_some(queue_panel, |this, panel| {
                this.child(
                    v_flex()
                        .w_full()
                        .flex_shrink_0()
                        .px(HUB_PADDING_X)
                        .pt(px(10.))
                        .child(
                            v_flex()
                                .w_full()
                                .max_w(HUB_CONTENT_MAX_WIDTH)
                                .mx_auto()
                                .child(panel),
                        ),
                )
            })
            .child(
                v_flex()
                    .id("plugin-hub-content")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(HUB_PADDING_X)
                    .pt(px(14.))
                    .pb(px(28.))
                    // 大屏不再把整页内容拉成一条细长横带：内容列居中收口到
                    // 1080px，两侧留白随窗口变宽自然增长。
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(HUB_CONTENT_MAX_WIDTH)
                            .mx_auto()
                            .child(body),
                    ),
            )
    }
}

/// 已安装插件是否命中搜索串（id / 展示名 / Rail 文案 / 简介）。
pub fn installed_matches(plugin: &DiscoveredPlugin, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    let haystacks = [
        plugin.id().to_lowercase(),
        plugin.manifest.name.to_lowercase(),
        plugin.manifest.navigation.label.to_lowercase(),
        plugin.manifest.description.to_lowercase(),
    ];
    query
        .split_whitespace()
        .all(|term| haystacks.iter().any(|haystack| haystack.contains(term)))
}

/// 市场条目是否命中搜索串（id / 名称 / 作者 / 简介 / 分类 / 标签）。
pub fn marketplace_entry_matches(entry: &MarketplaceEntry, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    let mut haystacks = vec![
        entry.id.to_lowercase(),
        entry.name.to_lowercase(),
        entry.author.to_lowercase(),
        entry.description.to_lowercase(),
        entry.category.to_lowercase(),
    ];
    haystacks.extend(entry.tags.iter().map(|tag| tag.to_lowercase()));
    query
        .split_whitespace()
        .all(|term| haystacks.iter().any(|haystack| haystack.contains(term)))
}

/// 市场条目的筛选结果（关键词 + 分类，保持索引里的原始顺序）。
pub fn filter_marketplace<'a>(
    entries: &'a [MarketplaceEntry],
    query: &str,
    category: MarketplaceCategory,
) -> Vec<&'a MarketplaceEntry> {
    entries
        .iter()
        .filter(|entry| {
            category.matches(&entry.category) && marketplace_entry_matches(entry, query)
        })
        .collect()
}

/// 市场卡片次行的元信息：`作者 · v版本 · 中文分类`。
pub fn market_entry_meta(entry: &MarketplaceEntry) -> String {
    format!(
        "{} · v{} · {}",
        if entry.author.trim().is_empty() {
            "未知作者"
        } else {
            entry.author.trim()
        },
        entry.version,
        category_label(&entry.category),
    )
}

/// 一行权限微胶囊：`limit` 为 `Some(n)` 时最多展示 n 个，其余收成中性 `+N`。
fn render_permission_chip_row(
    permissions: &[(String, bool)],
    limit: Option<usize>,
    palette: &TokenPalette,
) -> AnyElement {
    let shown = limit
        .map(|limit| permissions.len().min(limit))
        .unwrap_or(permissions.len());
    let mut row = h_flex().min_w_0().flex_wrap().gap(px(4.));
    for (label, risky) in permissions.iter().take(shown) {
        row = row.child(render_permission_chip(label.clone(), *risky, palette));
    }
    if permissions.len() > shown {
        row = row.child(render_permission_chip(
            format!("+{}", permissions.len() - shown),
            false,
            palette,
        ));
    }
    row.into_any_element()
}

#[cfg(test)]
mod tests {
    use melody_core::plugin::{MarketplaceCategory, MarketplaceEntry};
    use melody_plugin_api::PermissionSpec;
    use melody_plugin_api::PluginManifest;

    use crate::plugins::market_detail::{category_label, version_change_label};

    use super::{
        filter_marketplace, installed_matches, market_entry_meta, marketplace_entry_matches,
        HubTab, MarketplaceState,
    };

    fn entry(id: &str, name: &str, category: &str, tags: &[&str]) -> MarketplaceEntry {
        MarketplaceEntry {
            id: id.to_string(),
            name: name.to_string(),
            version: "1.0.0".to_string(),
            author: "Melody".to_string(),
            description: "纯本地工具".to_string(),
            icon: "puzzle".to_string(),
            category: category.to_string(),
            tags: tags.iter().map(|tag| (*tag).to_string()).collect(),
            runtime_tier: Default::default(),
            permissions: PermissionSpec {
                fs_read: true,
                ..PermissionSpec::default()
            },
            ..MarketplaceEntry::default()
        }
    }

    #[test]
    fn hub_tabs_round_trip_their_indices() {
        assert_eq!(HubTab::ALL.len(), 2);
        for tab in HubTab::ALL {
            assert_eq!(HubTab::from_index(tab.index()), tab);
            assert!(!tab.label().is_empty());
        }
        assert_eq!(HubTab::from_index(99), HubTab::Installed);
        assert_ne!(HubTab::Installed.key(), HubTab::Marketplace.key());
        assert_eq!(MarketplaceState::default(), MarketplaceState::Idle);
    }

    #[test]
    fn marketplace_filters_follow_query_and_category() {
        let entries = vec![
            entry(
                "melody.notes",
                "本地文档库",
                "knowledge",
                &["markdown", "笔记"],
            ),
            entry("melody.assistant", "AI 助手", "assistant", &["ai"]),
            entry("melody.tools", "工具箱", "productivity", &["tool"]),
        ];

        assert_eq!(
            filter_marketplace(&entries, "", MarketplaceCategory::All).len(),
            3
        );
        assert_eq!(
            filter_marketplace(&entries, "", MarketplaceCategory::Knowledge)
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            vec!["melody.notes"]
        );
        // 中英文分类都能命中。
        assert_eq!(
            filter_marketplace(&entries, "", MarketplaceCategory::Assistant)
                .first()
                .map(|entry| entry.id.as_str()),
            Some("melody.assistant")
        );
        // 关键词命中名称 / 标签 / id。
        for query in ["文档", "markdown", "notes"] {
            assert_eq!(
                filter_marketplace(&entries, query, MarketplaceCategory::All)
                    .iter()
                    .map(|entry| entry.id.as_str())
                    .collect::<Vec<_>>(),
                vec!["melody.notes"],
                "关键词「{query}」应命中本地文档库"
            );
        }
        // 多关键词是 AND 语义。
        assert!(filter_marketplace(&entries, "文档 ai", MarketplaceCategory::All).is_empty());
        assert!(marketplace_entry_matches(&entries[0], "   "));
        assert!(!marketplace_entry_matches(&entries[0], "不存在的插件"));
    }

    #[test]
    fn installed_search_matches_id_name_label_and_summary() -> Result<(), String> {
        let manifest = PluginManifest::from_toml(
            r#"
id = "melody.notes"
name = "本地文档库"
description = "纯本地 Markdown 文档库"

[navigation]
label = "文档库"
"#,
        )
        .map_err(|error| error.to_string())?;
        let plugin = melody_core::plugin::DiscoveredPlugin {
            manifest,
            package_dir: std::path::PathBuf::from("/tmp/plugins/melody.notes"),
            entry_path: std::path::PathBuf::from("/tmp/plugins/melody.notes/plugin.wasm"),
            entry_bytes: 1,
            custom_icon_path: None,
        };
        for query in ["notes", "文档", "markdown", "文档库"] {
            assert!(installed_matches(&plugin, query), "关键词「{query}」应命中");
        }
        assert!(!installed_matches(&plugin, "助手"));
        assert!(installed_matches(&plugin, ""));
        Ok(())
    }

    #[test]
    fn install_state_ordering_and_labels() {
        let entry = entry("melody.notes", "本地文档库", "knowledge", &[]);
        let not_installed = melody_core::plugin::install_state_for(&entry, None);
        let installed = melody_core::plugin::install_state_for(&entry, Some("1.0.0"));
        let updatable = melody_core::plugin::install_state_for(&entry, Some("0.9.0"));

        assert_ne!(not_installed, installed);
        assert_eq!(
            version_change_label(&updatable),
            Some("0.9.0 → 1.0.0".to_string())
        );
        assert_eq!(version_change_label(&installed), None);
    }

    #[test]
    fn marketplace_fetch_never_runs_on_the_render_thread() {
        // 硬约束：市场索引拉取（最长 8 秒）绝不能出现在渲染路径上。
        let production = include_str!("hub.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap_or_default();
        assert!(
            production.contains("spawn_marketplace_fetch"),
            "市场索引必须走后台线程拉取"
        );
        assert!(
            !production.contains("load_marketplace_index("),
            "渲染层不能直接调用阻塞的 load_marketplace_index"
        );
    }

    #[test]
    fn marketplace_readme_never_runs_on_the_render_thread() {
        // 硬约束：README 拉取（最长 8 秒）只在点开详情页时触发，必须走后台线程。
        let production = include_str!("hub.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap_or_default();
        assert!(
            production.contains("spawn_readme_fetch"),
            "README 必须走后台线程拉取"
        );
        assert!(
            !production.contains("load_readme("),
            "渲染层不能直接调用阻塞的 load_readme"
        );
    }

    #[test]
    fn icon_poll_starts_after_the_body_has_requested_remote_icons() {
        // 远程图标的状态是在 body 渲染时才置为 `Pending` 的：轮询必须放在
        // `let body = ...` 之后，否则首帧还会看到「没有待下载图标」而直接
        // 返回，只能等下一次重绘，图标会一直停在占位图上。
        let production = include_str!("hub.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap_or_default();
        let missing = usize::MAX;
        let render_impl = production
            .split("impl Render for PluginHubView")
            .nth(1)
            .unwrap_or_default();
        assert!(!render_impl.is_empty(), "PluginHubView 必须实现 Render");
        let body_position = render_impl
            .find("let body = match self.tab")
            .unwrap_or(missing);
        let poll_position = render_impl
            .find("self.ensure_icon_poll(cx);")
            .unwrap_or(missing);
        assert_ne!(body_position, missing, "render 里应有 body 构建");
        assert_ne!(poll_position, missing, "render 里必须启动远程图标轮询");
        assert!(
            poll_position > body_position,
            "ensure_icon_poll 必须在 body 构建之后调用"
        );
    }

    #[test]
    fn marketplace_install_never_runs_on_the_render_thread() {
        // 硬约束：下载 + 校验 + 解压可能长达 30 秒，绝不能出现在渲染路径上。
        let production = include_str!("hub.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap_or_default();
        assert!(
            production.contains("spawn_marketplace_install"),
            "一键安装必须走后台线程"
        );
        assert!(
            !production.contains("install_marketplace_plugin("),
            "渲染层不能直接调用阻塞的 install_marketplace_plugin"
        );
    }

    #[test]
    fn market_layout_is_a_two_column_grid_inside_a_capped_column() {
        // 回归守卫：市场列表曾经是单列全宽，窗口一宽卡片就被拉成细长条；
        // 每个配方都各自画一根进度条。这里把三条布局约束钉死。
        let production = include_str!("hub.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap_or_default();
        assert_eq!(super::MARKET_GRID_COLUMNS, 2);
        assert!(production.contains(".grid_cols(MARKET_GRID_COLUMNS as u16)"));
        assert!(production.contains("max_w(HUB_CONTENT_MAX_WIDTH)"));
        assert!(
            !production.contains("render_compact_install_progress"),
            "市场卡片 / 详情页不能再画第二根进度条，进度统一交给顶部队列"
        );
        assert!(
            !production.contains("查看详情"),
            "卡片操作区只留「详情」+「安装 / 更新」，不再堆一排便按钮"
        );
    }

    #[test]
    fn market_card_uses_the_shared_permission_chips() {
        // 回归守卫：市场卡片曾经把所有权限一律刷成警示黄（整排 warning），
        // 也不区分高风险与中性权限。现在只允许走共享的 render_permission_chip。
        let production = include_str!("hub.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap_or_default();
        let card = production
            .split("fn render_market_entry(")
            .nth(1)
            .unwrap_or_default();
        assert!(!card.is_empty(), "市场卡片渲染函数必须存在");
        assert!(card.contains("render_permission_chip_row"));
        assert!(!card.contains("palette.warning.alpha("));
        assert!(!card.contains("permission_badge_chip"));
        // 底栏权限胶囊有数量上限，超出收成「+N」。
        assert!(card.contains("MARKET_PERMISSION_CHIP_LIMIT"));

        // 已安装卡片的权限胶囊同样走共享实现。
        let installed_card = production
            .split("fn render_installed_card(")
            .nth(1)
            .unwrap_or_default();
        assert!(!installed_card.is_empty(), "已安装卡片渲染函数必须存在");
        assert!(installed_card.contains("permission_badges_with_risk"));
        assert!(!installed_card.contains("palette.warning.alpha("));

        // 卡片有 40px 图标底托（图标本身 20px），不再裸贴图标。
        assert!(card.contains(".size(px(40.))"));
        assert!(card.contains("px(20.)"));

        // 已安装时「打开」必须是底栏唯一主操作，不能被挤掉。
        let actions = production
            .split("fn render_market_entry_actions(")
            .nth(1)
            .unwrap_or_default();
        assert!(!actions.is_empty(), "市场卡片操作区必须存在");
        assert!(actions.contains("market-open-"));
        // 卡片上不再放「主页」按钮（主页只在详情页导航栏）。
        assert!(!actions.contains("主页"));
    }

    #[test]
    fn market_card_meta_and_category_labels_are_chinese() {
        let entry = entry("melody.notes", "本地文档库", "knowledge", &[]);
        assert_eq!(market_entry_meta(&entry), "Melody · v1.0.0 · 知识管理");
        assert_eq!(category_label("developer"), "开发者");
        assert_eq!(category_label("自定义"), "自定义");
    }

    #[test]
    fn market_detail_hides_the_hub_header() {
        // 回归守卫：详情页曾和插件中心标题栏叠成双层顶栏。命中详情时不再挂
        // render_header，判定必须同时看标签页与「索引里找得到选中项」。
        let production = include_str!("hub.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap_or_default();
        let active = production
            .split("fn market_detail_active(")
            .nth(1)
            .unwrap_or_default();
        assert!(!active.is_empty(), "必须存在详情态判定");
        assert!(active.contains("HubTab::Marketplace"));
        assert!(active.contains("selected_market_entry()"));

        let render_impl = production
            .split("impl Render for PluginHubView")
            .nth(1)
            .unwrap_or_default();
        assert!(!render_impl.is_empty(), "PluginHubView 必须实现 Render");
        assert!(render_impl.contains("self.market_detail_active()"));
        assert!(render_impl.contains("render_header"));
    }

    #[test]
    fn market_body_enters_with_the_layer_direction() {
        // 回归守卫：列表 ↔ 详情必须带层级方向（详情右推入、返回左回退），
        // 标签页级切换保持上浮；不能退回成不区分方向的单一入场。
        let production = include_str!("hub.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap_or_default();
        assert!(production.contains("animated_enter_directional"));
        assert!(production.contains("self.body_direction"));

        let select = production
            .split("fn select_market_plugin(")
            .nth(1)
            .unwrap_or_default();
        assert!(
            select.contains("MotionDirection::Forward"),
            "列表 → 详情必须标记 Forward"
        );

        let back = production
            .split("MarketDetailAction::Back =>")
            .nth(1)
            .unwrap_or_default();
        assert!(
            back.contains("MotionDirection::Backward"),
            "详情 → 列表必须标记 Backward"
        );

        let tab = production
            .split("fn on_tab_click(")
            .nth(1)
            .unwrap_or_default();
        assert!(tab.contains("MotionDirection::Up"), "标签页切换必须回到 Up");

        let market = production
            .split("fn render_marketplace(")
            .nth(1)
            .unwrap_or_default();
        assert!(
            market.contains("MotionDirection::Up"),
            "市场分类 / 翻页必须沿用同级 Up，不能借用钻取方向"
        );
    }

    #[test]
    fn hub_header_keeps_only_navigation() {
        // 回归守卫：Header 曾同时挂「重新扫描 / 打开插件目录」，与标签页
        // 工具条语义重复。现在 Header 只保留标题 + 副标题 + 一级切换 Tab。
        let production = include_str!("hub.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap_or_default();
        let header = production
            .split("fn render_header(")
            .nth(1)
            .unwrap_or_default();
        assert!(!header.is_empty(), "render_header 必须存在");
        assert!(header.contains("plugin-hub-tabs"));
        assert!(
            !header.contains("plugin-hub-rescan"),
            "Header 不再承载重新扫描"
        );
        assert!(
            !header.contains("plugin-hub-dir"),
            "Header 不再承载打开插件目录"
        );
        assert!(!header.contains("重新扫描"));
        assert!(!header.contains("打开插件目录"));
    }

    #[test]
    fn installed_toolbar_owns_local_plugin_actions() {
        // 「重新扫描 / 打开插件目录」只属于已安装页：工具条右侧的纯图标
        // 按钮 + tooltip，不再用文字按钮把工具条撑高。
        let production = include_str!("hub.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap_or_default();
        let installed = production
            .split("fn render_installed(")
            .nth(1)
            .unwrap_or_default()
            .split("fn render_market_toolbar(")
            .next()
            .unwrap_or_default();
        assert!(!installed.is_empty(), "render_installed 必须存在");
        assert!(installed.contains("plugin-hub-rescan"));
        assert!(installed.contains("IconName::RefreshCw"));
        assert!(installed.contains("重新扫描本地插件"));
        assert!(installed.contains("plugin-hub-dir"));
        assert!(installed.contains("IconName::FolderOpen"));
        assert!(installed.contains("打开本地插件目录"));
        assert!(!installed.contains(".label(\"重新扫描\")"));
        assert!(!installed.contains(".label(\"打开插件目录\")"));
    }

    #[test]
    fn market_toolbar_uses_compact_icon_actions() {
        // 市场工具条与已安装页保持同一视觉密度：纯图标 + tooltip，
        // 「市场源配置」展开时按钮高亮。
        let production = include_str!("hub.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap_or_default();
        let toolbar = production
            .split("fn render_market_toolbar(")
            .nth(1)
            .unwrap_or_default()
            .split("fn render_source_config(")
            .next()
            .unwrap_or_default();
        assert!(!toolbar.is_empty(), "render_market_toolbar 必须存在");
        assert!(toolbar.contains("plugin-market-refresh"));
        assert!(toolbar.contains("IconName::RefreshCw"));
        assert!(toolbar.contains("刷新市场索引"));
        assert!(toolbar.contains("plugin-market-source-toggle"));
        assert!(toolbar.contains("IconName::SlidersHorizontal"));
        assert!(toolbar.contains("市场源配置"));
        assert!(
            toolbar.contains(".selected(self.source_expanded)"),
            "展开态必须高亮"
        );
        assert!(!toolbar.contains(".label(\"刷新\")"));
        assert!(!toolbar.contains(".label(\"市场源配置\")"));
    }

    #[test]
    fn install_queue_uses_a_two_way_presence_transition() {
        // 回归守卫：安装队列曾经只做一次性入场，任务全部完成后瞬间闪没。
        // 现在必须由 PresenceTransition 驱动：渐出播完才卸载，并用最后
        // 一帧任务快照撑住渐出内容。
        let production = include_str!("hub.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap_or_default();
        assert!(production.contains("queue_presence"));
        assert!(
            production.contains(".set_open(!self.installing.is_empty(), now, !motion_enabled)"),
            "每帧必须把队列的真实显隐同步给状态机"
        );
        assert!(
            production.contains("self.queue_presence.is_mounted(now)"),
            "面板挂载 / 卸载必须由 is_mounted 决定"
        );
        assert!(
            production.contains("self.queue_snapshot"),
            "渐出期间必须沿用最后一帧任务快照"
        );
        assert!(
            !production.contains("plugin-hub-install-queue"),
            "队列不能退回一次性入场动画"
        );

        let render_impl = production
            .split("impl Render for PluginHubView")
            .nth(1)
            .unwrap_or_default();
        assert!(
            render_impl.contains("self.queue_presence.is_running(now)"),
            "渐出未播完时必须继续请求下一帧"
        );
    }

    #[test]
    fn market_source_panel_uses_a_two_way_presence_transition() {
        // 回归守卫：市场源面板曾经「打开有入场、关闭直接消失」。现在必须由
        // PresenceTransition 驱动：关闭时渐出播完才卸载，途中折返不闪跳。
        let production = include_str!("hub.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap_or_default();
        assert!(production.contains("source_presence"));
        assert!(
            production.contains(".set_open(self.source_expanded, now, !motion_enabled)"),
            "每帧必须把真实开关同步给显隐状态机"
        );
        assert!(
            production.contains("self.source_presence.is_mounted(now)"),
            "面板挂载 / 卸载必须由 is_mounted 决定"
        );
        assert!(
            !production.contains(".when(self.source_expanded"),
            "不能再按布尔值瞬切面板，必须走 PresenceTransition"
        );

        let render_impl = production
            .split("impl Render for PluginHubView")
            .nth(1)
            .unwrap_or_default();
        assert!(
            render_impl.contains("self.source_presence.is_running(now)"),
            "渐出未播完时必须继续请求下一帧"
        );
        assert!(render_impl.contains("window.request_animation_frame()"));
    }
}
