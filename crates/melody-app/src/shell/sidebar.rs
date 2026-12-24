//! 半透明可调宽侧边栏。
//!
//! 组成：38px 顶栏（折叠 + 前进/后退 + 拖拽区）+ 内容区。壳层只保留两种
//! 模式：设置导航（[`SidebarMode::Settings`]）与插件侧栏
//! （[`SidebarMode::Plugin`]）。早期 Wave 1–2 的「资料空间」假数据侧栏
//! （自定义空间 / 最近 / 回收站 / 自定义布局）已经全部移除。

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Escape, Input, InputState},
    sidebar::{Sidebar, SidebarCollapsible, SidebarGroup, SidebarMenuItem},
    v_flex, ActiveTheme as _, Icon, Sizable as _, StyledExt as _,
};
use gpui_kit::*;

use crate::motion::{
    animated_fade, animated_fade_overlay, presence_offset, presence_opacity, transition_id,
};
use crate::plugins::pages::PluginSummary;
use crate::settings::{SettingsEntry, SettingsSection};
use crate::shell::titlebar::SidebarTitleBar;
use crate::shell::{ClickHandler, SidebarActionHandler};
use crate::theme_bridge::ShellPalette;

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

/// 可折叠分组（Bot / 项目）的渲染参数。
///
/// 收进一个结构体而不是继续堆参数：`workbench_fold_section` 已经要同时
/// 描述身份、显隐状态机、展开态与内容，逐项平铺容易错位。
struct FoldSection {
    /// ElementId 前缀。
    id: &'static str,
    /// 分组标题。
    title: &'static str,
    /// 分组内容是否已挂载（折叠显隐状态机）。
    mounted: bool,
    /// 显隐进度（0..=1）。
    progress: f32,
    /// 是否展开（决定箭头方向）。
    expanded: bool,
    /// 点击分组头时的回调。
    on_toggle: Option<ClickHandler>,
    /// 分组内容。
    content: AnyElement,
}

/// Kettu 工作台侧栏所需的视图数据。
///
/// 全部由 `ShellView` 从真实配置 / 工作台状态组装；侧栏不自己维护第二份数据源。
pub struct WorkbenchSidebarData {
    /// 当前高亮导航项。
    pub active: WorkbenchNav,
    /// 侧栏是否钉住。
    pub pinned: bool,
    /// 底栏用户名。
    pub display_name: String,
    /// Bot 分组列表。
    pub bots: Vec<String>,
    /// Bot 分组是否已挂载（折叠显隐状态机）。
    pub bots_mounted: bool,
    /// Bot 分组显隐进度（0..=1）。
    pub bots_progress: f32,
    /// Bot 分组是否展开（决定箭头方向）。
    pub bots_expanded: bool,
    /// 项目 / 会话分组是否已挂载。
    pub projects_mounted: bool,
    /// 项目 / 会话分组显隐进度（0..=1）。
    pub projects_progress: f32,
    /// 项目 / 会话分组是否展开。
    pub projects_expanded: bool,
    /// 可用更新数量；0 时不显示更新卡。
    pub update_count: usize,
    /// 更新卡副标题。
    pub update_detail: String,
    /// 更新卡是否已被用户关闭。
    pub update_card_dismissed: bool,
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
    /// 钉住 / 取消钉住侧栏。
    TogglePin,
    /// 打开全局搜索（命令面板）。
    OpenSearch,
    /// 关闭底部更新提示卡。
    DismissUpdates,
    /// 打开更新详情（设置 → 关于）。
    OpenUpdates,
    /// 展开 / 折叠 Bot 分组。
    ToggleBots,
    /// 展开 / 折叠项目与会话分组。
    ToggleProjects,
    /// 新增一个本地 Bot 条目。
    AddBot,
    /// 删除指定 Bot 条目。
    RemoveBot(String),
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

/// 侧边栏内容段落：带标题的设置分组。
type SidebarSection = SidebarGroup<SidebarMenuItem>;

impl RenderOnce for SidebarView {
    fn render(mut self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        if self.mode == SidebarMode::Workbench {
            return self.render_workbench(cx);
        }
        let palette = self.palette.clone();
        let mut plugin_panel = self.plugin.take();
        let mut sidebar = Sidebar::new("melody-sidebar")
            .collapsible(SidebarCollapsible::None)
            .w_full()
            // 底色由外层容器统一提供，避免 alpha 叠加两次；侧栏自带的分割线
            // 也一并抹掉，左右层次只靠半透明 to 不透明卡片的自然反差。
            .bg(transparent_black())
            .border_color(transparent_black());

        // 设置模式搜索无结果时，整块列表换成中文空状态。
        let mut empty_state: Option<AnyElement> = None;

        match self.mode {
            SidebarMode::Settings => {
                let query = self.settings_query(cx);
                let groups = self.filtered_settings(&query);
                if groups.is_empty() {
                    empty_state = Some(self.render_settings_empty(&query));
                } else {
                    for (section, entries) in groups {
                        sidebar = sidebar.child(self.render_settings_group(section, &entries));
                    }
                }
            }
            // 插件模式不使用 `Sidebar` 的分组导航：正文就是插件自己的子树。
            // 工作台模式已在函数开头提前返回。
            SidebarMode::Workbench | SidebarMode::Plugin => {}
        }

        let header: AnyElement = match self.mode {
            SidebarMode::Settings => self.render_settings_header(),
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
            SidebarMode::Settings => match empty_state {
                // 空状态用轻量淡入（只动 opacity）：搜索从有结果变无结果时柔和浮现，
                // 不会让上方搜索框与分组列表发生跳动。id 只带侧栏模式、不带搜索词，
                // 因此继续输入同类无结果关键词不会反复重播。
                Some(empty) => animated_fade(
                    transition_id("sidebar-empty", self.mode.key(), 0),
                    self.motion_enabled,
                    empty,
                ),
                None => sidebar.into_any_element(),
            },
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
                .text_size(px(16.))
                .font_semibold()
                .child(panel.name.clone()),
        )
        .child(actions)
        .into_any_element()
}

impl SidebarView {
    /// 设置顶栏：大标题 + 圆角搜索框（`Esc` 清空）。
    fn render_settings_header(&self) -> AnyElement {
        let mut header = v_flex()
            .w_full()
            .flex_shrink_0()
            .gap(px(8.))
            .px(px(14.))
            .pt(px(2.))
            .pb(px(8.))
            .child(div().text_size(px(20.)).font_semibold().child("设置"));

        if let Some(search) = self.settings_search.clone() {
            let escape_search = search.clone();
            header = header.child(
                div()
                    .w_full()
                    // 输入框会把用不到的 `Esc` 冒泡上来：清空搜索串，恢复完整列表。
                    .on_action(move |_: &Escape, window, cx| {
                        escape_search.update(cx, |input, cx| input.clean(window, cx));
                    })
                    .child(
                        Input::new(&search)
                            .small()
                            .cleanable(true)
                            .prefix(Icon::new(IconName::Search).size_4()),
                    ),
            );
        } else {
            header = header.child(
                div()
                    .text_xs()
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
        [
            SettingsSection::Application,
            SettingsSection::Plugins,
            SettingsSection::DataPrivacy,
        ]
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

    /// 一个分组导航（标题 + 入口列表）。
    fn render_settings_group(
        &self,
        section: SettingsSection,
        entries: &[SettingsEntry],
    ) -> SidebarSection {
        SidebarGroup::new(section.title()).children(entries.iter().map(|entry| {
            SidebarMenuItem::new(entry.title())
                .active(&self.active_settings == entry)
                .on_click(self.dispatch(SidebarAction::SelectSettings(entry.clone())))
        }))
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
                    .text_sm()
                    .text_color(self.palette.text)
                    .child("没有匹配的设置项"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(self.palette.muted_text)
                    .child(format!("没有找到「{query}」，试试搜索「外观」「字体」")),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(self.palette.muted_text)
                    .child("按 Esc 清空搜索"),
            )
            .into_any_element()
    }

    /// Kettu 风格工作台侧栏：顶栏工具条 + 导航菜单 + Bot / 项目折叠列表 + 更新卡 + 用户底栏。
    fn render_workbench(mut self, cx: &mut App) -> AnyElement {
        let Some(wb) = self.workbench.take() else {
            return div().into_any_element();
        };
        let palette = self.palette.clone();
        // 悬停 / 选中填充统一取组件主题的中性侧栏高亮色，和设置侧栏同源。
        let selection = cx.theme().sidebar_accent;
        let hover_fill = selection.alpha(0.55);
        let active_fill = selection.alpha(0.95);
        let hairline = palette.muted_text.alpha(0.14);

        let on_pin = Some(self.handler(SidebarAction::TogglePin));
        let on_search = Some(self.handler(SidebarAction::OpenSearch));
        let on_new = Some(self.handler(SidebarAction::NewSession));

        let new_shortcut = crate::shortcuts::SHORTCUT_SPECS
            .iter()
            .find(|spec| spec.action == crate::shortcuts::ShortcutAction::NewWorkbenchSession)
            .map(|spec| crate::shortcuts::keycaps_text(&spec.keycaps(), spec.uses_mac_symbols()))
            .unwrap_or_default();

        let mut nav = v_flex()
            .w_full()
            .flex_shrink_0()
            .gap(px(2.))
            .px(px(10.))
            .pt(px(4.))
            .pb(px(10.))
            .child(
                self.workbench_nav_row(
                    "kettu-nav-new-session",
                    "新建会话",
                    IconName::SquarePen,
                    wb.active == WorkbenchNav::NewSession,
                    active_fill,
                    hover_fill,
                    Some(
                        div()
                            .text_xs()
                            .text_color(palette.muted_text)
                            .child(new_shortcut)
                            .into_any_element(),
                    ),
                    self.handler(SidebarAction::NewSession),
                ),
            );

        let items: [(
            WorkbenchNav,
            &str,
            IconName,
            SidebarAction,
            Option<AnyElement>,
        ); 6] = [
            (
                WorkbenchNav::Overview,
                "总览",
                IconName::LayoutDashboard,
                SidebarAction::OpenOverview,
                None,
            ),
            (
                WorkbenchNav::Artifacts,
                "产物",
                IconName::Package,
                SidebarAction::OpenArtifacts,
                None,
            ),
            (
                WorkbenchNav::Routines,
                "定时任务",
                IconName::CalendarClock,
                SidebarAction::OpenRoutines,
                None,
            ),
            (
                WorkbenchNav::Marketplace,
                "市场",
                IconName::Store,
                SidebarAction::OpenMarketplace,
                None,
            ),
            (
                WorkbenchNav::Usage,
                "用量",
                IconName::ChartPie,
                SidebarAction::OpenUsage,
                None,
            ),
            (
                WorkbenchNav::Bot,
                "Bot",
                IconName::Bot,
                SidebarAction::OpenBot,
                None,
            ),
        ];
        for (key, label, icon, action, end) in items {
            nav = nav.child(self.workbench_nav_row(
                workbench_nav_id(key),
                label,
                icon,
                wb.active == key,
                active_fill,
                hover_fill,
                end,
                self.handler(action),
            ));
        }
        let nav = nav.child(div().h(px(1.)).w_full().bg(hairline));

        // Bot 行：空态与有内容都渲染「新增 Bot」按钮；Bot 目前只是本地配置
        // 标签（尚无运行时后端），文案如实说明。
        let mut bots_body = v_flex().w_full().gap(px(2.));
        if wb.bots.is_empty() {
            bots_body = bots_body.child(
                div()
                    .px(px(8.))
                    .py(px(4.))
                    .text_xs()
                    .text_color(palette.muted_text)
                    .child("还没有 Bot。Bot 目前是本地配置标签，点下方新增。"),
            );
        } else {
            for name in &wb.bots {
                let remove_name = name.clone();
                let remove_id = ElementId::Name(SharedString::from(format!(
                    "kettu-bot-remove-{remove_name}"
                )));
                let on_remove = self.dispatch(SidebarAction::RemoveBot(name.clone()));
                bots_body = bots_body.child(
                    h_flex()
                        .gap(px(6.))
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(6.))
                        .hover(move |style| style.bg(hover_fill))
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
                                .text_sm()
                                .child(name.clone()),
                        )
                        .child(
                            Button::new(remove_id)
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::X).size_3())
                                .tooltip("移除 Bot")
                                .on_click(move |event, window, cx| on_remove(event, window, cx)),
                        ),
                );
            }
        }
        bots_body = bots_body.child(
            Button::new("kettu-bot-add")
                .ghost()
                .xsmall()
                .label("新增 Bot")
                .icon(Icon::new(IconName::Plus).size_3())
                .on_click(self.dispatch(SidebarAction::AddBot)),
        );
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
                mounted: wb.bots_mounted,
                progress: wb.bots_progress,
                expanded: wb.bots_expanded,
                on_toggle: Some(self.handler(SidebarAction::ToggleBots)),
                content: bots_body,
            }))
            .child(self.workbench_fold_section(FoldSection {
                id: "kettu-projects-fold",
                title: "项目",
                mounted: wb.projects_mounted,
                progress: wb.projects_progress,
                expanded: wb.projects_expanded,
                on_toggle: Some(self.handler(SidebarAction::ToggleProjects)),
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
                pinned: wb.pinned,
                on_pin,
                on_search,
                on_new,
                drag_state: self.drag_state.clone(),
            })
            .child(nav)
            .child(list);

        // 底部更新卡：真实可用更新数驱动，关闭后由配置记住，不再反复打扰。
        if !wb.update_card_dismissed && wb.update_count > 0 {
            let dismiss = self.dispatch(SidebarAction::DismissUpdates);
            let open_updates = self.dispatch(SidebarAction::OpenUpdates);
            let card = animated_fade(
                transition_id("kettu-update-card", "shown", 0),
                self.motion_enabled,
                v_flex()
                    .id("kettu-update-card")
                    .w_full()
                    .flex_shrink_0()
                    .mx(px(8.))
                    .mb(px(6.))
                    .p(px(10.))
                    .gap(px(8.))
                    .rounded(px(10.))
                    .bg(selection.alpha(0.7))
                    .border_1()
                    .border_color(hairline)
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
                                    .text_sm()
                                    .font_semibold()
                                    .child(format!("{} 个更新", wb.update_count)),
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
                            .text_xs()
                            .text_color(palette.muted_text)
                            .child(wb.update_detail),
                    )
                    .child(
                        Button::new("kettu-update-all")
                            .w_full()
                            .small()
                            .label("全部更新")
                            .on_click(move |event, window, cx| open_updates(event, window, cx)),
                    )
                    .into_any_element(),
            );
            column = column.child(div().w_full().child(card));
        }

        let initial = wb
            .display_name
            .chars()
            .next()
            .map(String::from)
            .unwrap_or_else(|| "星".to_string());
        column = column.child(
            h_flex()
                .id("kettu-sidebar-footer")
                .h(px(36.))
                .w_full()
                .flex_shrink_0()
                .items_center()
                .gap(px(6.))
                .px(px(10.))
                .child(
                    div()
                        .flex_shrink_0()
                        .size(px(22.))
                        .rounded_full()
                        .bg(selection.alpha(0.9))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .font_semibold()
                        .child(initial),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .child(wb.display_name.clone()),
                )
                .child(
                    Button::new("kettu-footer-device")
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::MonitorSmartphone).size_4())
                        .tooltip("本机信息与版本")
                        .on_click(self.dispatch(SidebarAction::OpenUpdates)),
                )
                .child(
                    Button::new("kettu-footer-settings")
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::Settings).size_4())
                        .tooltip("设置")
                        .on_click(self.dispatch(SidebarAction::OpenSettings)),
                ),
        );

        column.into_any_element()
    }

    /// 一行 Kettu 导航：悬停填充与当前高亮填充分层绘制，高亮淡入由 `crate::motion` 驱动。
    #[allow(clippy::too_many_arguments)]
    fn workbench_nav_row(
        &self,
        id: &'static str,
        label: &str,
        icon: IconName,
        active: bool,
        active_fill: Hsla,
        hover_fill: Hsla,
        end: Option<AnyElement>,
        on_click: ClickHandler,
    ) -> AnyElement {
        let mut row = h_flex()
            .id(id)
            .group(id)
            .relative()
            .h(px(30.))
            .w_full()
            .flex_shrink_0()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .rounded(px(7.))
            .cursor_pointer()
            .on_click(move |event, window, cx| on_click(event, window, cx))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(7.))
                    .bg(transparent_black())
                    .group_hover(id, move |style| style.bg(hover_fill)),
            );
        if active {
            row = row.child(animated_fade_overlay(
                transition_id("kettu-nav-active", id, 0),
                self.motion_enabled,
                div().absolute().inset_0().rounded(px(7.)).bg(active_fill),
            ));
        }
        row = row
            .child(Icon::new(icon).size_4().text_color(if active {
                self.palette.text
            } else {
                self.palette.text.alpha(0.88)
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .child(label.to_string()),
            );
        if let Some(end) = end {
            row = row.child(end);
        }
        row.into_any_element()
    }

    /// 可折叠分组（Bot / 项目）：显隐进度来自 `PresenceTransition`，位移与透明度都取 `crate::motion`。
    fn workbench_fold_section(&self, section: FoldSection) -> AnyElement {
        let FoldSection {
            id,
            title,
            mounted,
            progress,
            expanded,
            on_toggle,
            content,
        } = section;
        let chevron = if expanded {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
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
            .text_xs()
            .font_semibold()
            .text_color(self.palette.muted_text)
            .child(Icon::new(chevron).size_3())
            .child(div().child(title.to_string()));
        if let Some(on_toggle) = on_toggle {
            head = head.on_click(move |event, window, cx| on_toggle(event, window, cx));
        }
        let mut section = v_flex().w_full().gap(px(2.)).child(head);
        if mounted {
            section = section.child(
                div()
                    .id(body_id)
                    .w_full()
                    .opacity(presence_opacity(progress))
                    .pt(presence_offset(progress))
                    .overflow_hidden()
                    .child(content),
            );
        }
        section.into_any_element()
    }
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
