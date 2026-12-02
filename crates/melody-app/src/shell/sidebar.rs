//! 半透明可调宽侧边栏。
//!
//! 组成：38px 顶栏（折叠 + 前进/后退 + 拖拽区）+ 内容区。壳层只保留两种
//! 模式：设置导航（[`SidebarMode::Settings`]）与插件侧栏
//! （[`SidebarMode::Plugin`]）。早期 Wave 1–2 的「资料空间」假数据侧栏
//! （自定义空间 / 最近 / 回收站 / 自定义布局）已经全部移除。

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Escape, Input, InputState},
    sidebar::{Sidebar, SidebarCollapsible, SidebarGroup, SidebarMenuItem},
    v_flex, Icon, IconName, Sizable as _, StyledExt as _,
};
use gpui_kit::*;

use crate::motion::{animated_fade, transition_id};
use crate::plugins::pages::PluginSummary;
use crate::settings::{SettingsEntry, SettingsSection};
use crate::shell::titlebar::SidebarTitleBar;
use crate::shell::{ClickHandler, SidebarActionHandler};
use crate::theme_bridge::ShellPalette;

/// 侧边栏模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SidebarMode {
    /// 设置导航。
    #[default]
    Settings,
    /// 插件侧栏：内容完全由当前插件提交的 `ViewNode::Page::sidebar` 提供。
    Plugin,
}

impl SidebarMode {
    /// 稳定 id 片段（用作切换动画的 `ElementId` 一环）。
    pub fn key(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::Plugin => "plugin",
        }
    }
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
}

/// 侧边栏内容段落：带标题的设置分组。
type SidebarSection = SidebarGroup<SidebarMenuItem>;

impl RenderOnce for SidebarView {
    fn render(mut self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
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
            SidebarMode::Plugin => {}
        }

        let header: AnyElement = match self.mode {
            SidebarMode::Settings => self.render_settings_header(),
            SidebarMode::Plugin => match plugin_panel.as_ref() {
                Some(panel) => render_plugin_header(panel),
                None => div().into_any_element(),
            },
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
                drag_state: self.drag_state.clone(),
            })
            .child(header)
            .child(div().flex_1().min_h_0().child(body))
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
}
