//! 半透明可调宽侧边栏。
//!
//! 组成：38px 顶栏（折叠 + 前进/后退 + 拖拽区）+ `gpui_component::sidebar`
//! 的分组导航 + 底部固定操作区。两种模式（工作区 / 设置）共用同一个
//! `Sidebar` 组件，只切换内容分组。

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    sidebar::{
        Sidebar, SidebarCollapsible, SidebarGroup, SidebarItem, SidebarMenu, SidebarMenuItem,
    },
    v_flex, Collapsible, Icon, IconName, Sizable as _, StyledExt as _,
};
use gpui_kit::*;

use crate::shell::titlebar::SidebarTitleBar;
use crate::shell::{ClickHandler, SidebarActionHandler};
use crate::theme_bridge::ShellPalette;

/// 侧边栏模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SidebarMode {
    /// 工作区导航（资料空间/工作台等）。
    #[default]
    Workspace,
    /// 设置导航。
    Settings,
}

/// 工作区主导航项。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WorkspaceNav {
    /// 全部条目。
    #[default]
    All,
    /// 你的条目。
    Yours,
    /// 与你共享。
    Shared,
}

/// 设置分组入口（Wave 3 会挂上真正的设置页）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsEntry {
    /// 个人资料。
    #[default]
    Profile,
    /// 账户。
    Account,
    /// 常规。
    General,
    /// 外观。
    Appearance,
    /// 通知。
    Notifications,
    /// 布局与标签页。
    LayoutAndTabs,
    /// 快捷键。
    Shortcuts,
    /// 关于。
    About,
    /// 数据与隐私。
    DataAndPrivacy,
}

impl SettingsEntry {
    /// 中文标题。
    pub fn title(self) -> &'static str {
        match self {
            Self::Profile => "个人资料",
            Self::Account => "账户",
            Self::General => "常规",
            Self::Appearance => "外观",
            Self::Notifications => "通知",
            Self::LayoutAndTabs => "布局与标签页",
            Self::Shortcuts => "快捷键",
            Self::About => "关于",
            Self::DataAndPrivacy => "数据与隐私",
        }
    }
}

/// 侧边栏触发的操作，由 `ShellView` 统一处理。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarAction {
    /// 折叠/展开侧边栏。
    Toggle,
    /// 选择工作区导航项。
    SelectNav(WorkspaceNav),
    /// 选择设置分组。
    SelectSettings(SettingsEntry),
    /// 顶栏「+」新建（Wave 2 接入）。
    Create,
    /// 顶栏通知入口。
    Notifications,
    /// 顶栏搜索入口。
    Search,
    /// 回收站入口。
    Trash,
    /// 工作区管理。
    ManageWorkspace,
}

/// 侧边栏视图。
#[derive(IntoElement)]
pub struct SidebarView {
    /// 当前模式。
    pub mode: SidebarMode,
    /// 是否折叠（只影响折叠按钮图标）。
    pub collapsed: bool,
    /// 当前工作区导航项。
    pub active_nav: WorkspaceNav,
    /// 当前设置入口。
    pub active_settings: SettingsEntry,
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
        move |event, window, cx| on_action(action, event, window, cx)
    }
}

/// 侧边栏内容段落：要么是裸菜单，要么是带标题的分组。
#[derive(Clone)]
enum SidebarSection {
    Menu(Box<SidebarMenu>),
    Group(SidebarGroup<SidebarMenuItem>),
}

impl Collapsible for SidebarSection {
    fn is_collapsed(&self) -> bool {
        match self {
            Self::Menu(menu) => menu.is_collapsed(),
            Self::Group(group) => group.is_collapsed(),
        }
    }

    fn collapsed(self, collapsed: bool) -> Self {
        match self {
            Self::Menu(menu) => Self::Menu(Box::new(menu.collapsed(collapsed))),
            Self::Group(group) => Self::Group(group.collapsed(collapsed)),
        }
    }
}

impl SidebarItem for SidebarSection {
    fn render(
        self,
        id: impl Into<ElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        match self {
            Self::Menu(menu) => menu.render(id, window, cx).into_any_element(),
            Self::Group(group) => group.render(id, window, cx).into_any_element(),
        }
    }
}

impl RenderOnce for SidebarView {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = self.palette.clone();
        let mut sidebar = Sidebar::new("melody-sidebar")
            .collapsible(SidebarCollapsible::None)
            .w_full()
            // 底色由外层容器统一提供，避免 alpha 叠加两次；侧栏自带的分割线
            // 也一并抹掉，左右层次只靠半透明 to 不透明卡片的自然反差。
            .bg(transparent_black())
            .border_color(transparent_black());

        match self.mode {
            SidebarMode::Workspace => {
                for section in self.workspace_sections() {
                    sidebar = sidebar.child(section);
                }
                sidebar = sidebar.footer(self.render_workspace_footer(window, cx));
            }
            SidebarMode::Settings => {
                for section in self.settings_sections() {
                    sidebar = sidebar.child(section);
                }
            }
        }

        let header = match self.mode {
            SidebarMode::Workspace => self.render_workspace_header(),
            SidebarMode::Settings => self.render_settings_header(),
        };

        v_flex()
            .id("melody-sidebar-column")
            .size_full()
            .bg(palette.sidebar_bg)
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
            .child(div().flex_1().min_h_0().child(sidebar.into_any_element()))
    }
}

impl SidebarView {
    /// 工作区顶栏：大标题 + 新建/通知/搜索。
    fn render_workspace_header(&self) -> AnyElement {
        let icon_button = |id: &'static str, icon: IconName, tooltip: &'static str, action| {
            Button::new(id)
                .ghost()
                .small()
                .icon(Icon::new(icon).size_4())
                .tooltip(tooltip)
                .on_click(self.dispatch(action))
        };

        h_flex()
            .w_full()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .px(px(14.))
            .pt(px(2.))
            .pb(px(8.))
            .child(div().text_size(px(20.)).font_semibold().child("资料空间"))
            .child(
                h_flex()
                    .gap(px(2.))
                    .child(icon_button(
                        "sidebar-create",
                        IconName::Plus,
                        "新建（打开资料空间）",
                        SidebarAction::Create,
                    ))
                    .child(icon_button(
                        "sidebar-notifications",
                        IconName::Bell,
                        "通知",
                        SidebarAction::Notifications,
                    ))
                    .child(icon_button(
                        "sidebar-search",
                        IconName::Search,
                        "搜索资料空间",
                        SidebarAction::Search,
                    )),
            )
            .into_any_element()
    }

    /// 设置顶栏：大标题 + 说明。
    fn render_settings_header(&self) -> AnyElement {
        v_flex()
            .w_full()
            .flex_shrink_0()
            .gap(px(2.))
            .px(px(14.))
            .pt(px(2.))
            .pb(px(8.))
            .child(div().text_size(px(20.)).font_semibold().child("设置"))
            .child(
                div()
                    .text_xs()
                    .text_color(self.palette.muted_text)
                    .child("管理账号、外观与数据"),
            )
            .into_any_element()
    }

    fn workspace_sections(&self) -> Vec<SidebarSection> {
        let nav_labels = [
            (WorkspaceNav::All, "全部"),
            (WorkspaceNav::Yours, "你的条目"),
            (WorkspaceNav::Shared, "与你共享"),
        ];

        let nav_menu = nav_labels
            .iter()
            .fold(SidebarMenu::new(), |menu, (nav, label)| {
                let nav = *nav;
                menu.child(
                    SidebarMenuItem::new(*label)
                        .active(self.active_nav == nav)
                        .on_click(self.dispatch(SidebarAction::SelectNav(nav))),
                )
            });

        let spaces = SidebarGroup::new("自定义空间").children([
            SidebarMenuItem::new("产品设计"),
            SidebarMenuItem::new("工程笔记"),
            SidebarMenuItem::new("灵感收集"),
        ]);

        let recents = SidebarGroup::new("最近").children([
            SidebarMenuItem::new("路线图 2026.md"),
            SidebarMenuItem::new("壳层视觉规范.sketch"),
            SidebarMenuItem::new("Wave 1 验收清单.md"),
        ]);

        vec![
            SidebarSection::Menu(Box::new(nav_menu)),
            SidebarSection::Group(spaces),
            SidebarSection::Group(recents),
        ]
    }

    fn settings_sections(&self) -> Vec<SidebarSection> {
        let group = |label: &'static str, entries: &[SettingsEntry]| {
            SidebarGroup::new(label).children(entries.iter().map(|entry| {
                SidebarMenuItem::new(entry.title())
                    .active(self.active_settings == *entry)
                    .on_click(self.dispatch(SidebarAction::SelectSettings(*entry)))
            }))
        };

        vec![
            SidebarSection::Group(group(
                "账户",
                &[SettingsEntry::Profile, SettingsEntry::Account],
            )),
            SidebarSection::Group(group(
                "应用",
                &[
                    SettingsEntry::General,
                    SettingsEntry::Appearance,
                    SettingsEntry::Notifications,
                    SettingsEntry::LayoutAndTabs,
                    SettingsEntry::Shortcuts,
                    SettingsEntry::About,
                ],
            )),
            SidebarSection::Group(group("数据与隐私", &[SettingsEntry::DataAndPrivacy])),
        ]
    }

    /// 底部固定区：回收站 + 工作区管理。
    fn render_workspace_footer(&self, window: &mut Window, cx: &mut App) -> AnyElement {
        let trash_menu = SidebarMenu::new().child(
            SidebarMenuItem::new("回收站（后续接入）")
                .icon(Icon::new(IconName::Delete).size_4())
                .on_click(self.dispatch(SidebarAction::Trash)),
        );

        v_flex()
            .w_full()
            .gap(px(6.))
            .child(
                trash_menu
                    .render("sidebar-trash", window, cx)
                    .into_any_element(),
            )
            .child(
                Button::new("sidebar-manage-workspace")
                    .outline()
                    .small()
                    .label("自定义布局")
                    .icon(Icon::new(IconName::LayoutDashboard).size_4())
                    .w_full()
                    .on_click(self.dispatch(SidebarAction::ManageWorkspace)),
            )
            .into_any_element()
    }
}
