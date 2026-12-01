//! 壳层：Icon Rail + 半透明可调宽侧边栏 + 不透明圆角主卡片。

pub mod icon_rail;
pub mod sidebar;
pub mod titlebar;
pub mod workspace_shell;

use std::{cell::Cell, rc::Rc};

use gpui_kit::component::ResizableState;
use gpui_kit::*;
use melody_core::{SIDEBAR_WIDTH_MAX, SIDEBAR_WIDTH_MIN};

use crate::app_state::AppState;
use crate::theme_bridge::ShellPalette;
use crate::workspace::home_view::HomeView;

use icon_rail::IconRail;
use sidebar::{SettingsEntry, SidebarAction, SidebarMode, SidebarView, WorkspaceNav};
use workspace_shell::WorkspaceShell;

/// 通用点击回调。
pub type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
/// 路由切换回调。
pub type RouteHandler = Rc<dyn Fn(ShellRoute, &ClickEvent, &mut Window, &mut App)>;
/// 侧边栏动作回调。
pub type SidebarActionHandler = Rc<dyn Fn(SidebarAction, &ClickEvent, &mut Window, &mut App)>;
/// 分割条拖拽结束回调。
pub type ResizeHandler = Rc<dyn Fn(&Entity<ResizableState>, &mut Window, &mut App)>;

/// 主卡片圆角。
pub const CARD_RADIUS: Pixels = px(12.);
/// 主卡片外层的呼吸留白（上/右/下）。
pub const CONTENT_PADDING: Pixels = px(6.);
/// 侧边栏宽度下限。
pub const SIDEBAR_MIN_WIDTH: Pixels = px(SIDEBAR_WIDTH_MIN);
/// 侧边栏宽度上限。
pub const SIDEBAR_MAX_WIDTH: Pixels = px(SIDEBAR_WIDTH_MAX);

/// 壳层路由（Wave 1 只做视觉联调，不含业务内容）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShellRoute {
    /// 资料空间。
    #[default]
    Library,
    /// 工作台（Wave 2 接入 Dock）。
    Workbench,
    /// 通知历史。
    Notifications,
    /// 主题预览。
    ThemePreview,
    /// 设置（Wave 3 接入设置页）。
    Settings,
}

impl ShellRoute {
    /// 全部路由，用于占位视图里的切换测试。
    pub const ALL: [Self; 5] = [
        Self::Library,
        Self::Workbench,
        Self::Notifications,
        Self::ThemePreview,
        Self::Settings,
    ];

    /// 中文标题。
    pub fn title(self) -> &'static str {
        match self {
            Self::Library => "资料空间",
            Self::Workbench => "工作台",
            Self::Notifications => "通知历史",
            Self::ThemePreview => "主题预览",
            Self::Settings => "设置",
        }
    }

    /// 稳定 id 片段。
    pub fn key(self) -> &'static str {
        match self {
            Self::Library => "library",
            Self::Workbench => "workbench",
            Self::Notifications => "notifications",
            Self::ThemePreview => "theme-preview",
            Self::Settings => "settings",
        }
    }

    /// 该路由对应的侧边栏模式。
    pub fn sidebar_mode(self) -> SidebarMode {
        match self {
            Self::Settings => SidebarMode::Settings,
            _ => SidebarMode::Workspace,
        }
    }
}

/// 壳层根视图。
pub struct ShellView {
    app_state: Entity<AppState>,
    route: ShellRoute,
    active_nav: WorkspaceNav,
    active_settings: SettingsEntry,
    resizable_state: Entity<ResizableState>,
    /// 跨帧复用的窗口拖动状态，避免重绘时拖动标志被重置。
    drag_state: Rc<Cell<bool>>,
    focus_handle: FocusHandle,
    _app_state_observation: Subscription,
    _resizable_observation: Subscription,
}

impl ShellView {
    /// 构造壳层视图，并把键盘焦点交给它，保证 `Cmd+B` 立即生效。
    pub fn new(app_state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let resizable_state = cx.new(|_| ResizableState::default());
        let app_state_observation = cx.observe(&app_state, |_, _, cx| cx.notify());
        // 拖拽过程中实时刷新占位视图里的宽度数值。
        let resizable_observation = cx.observe(&resizable_state, |_, _, cx| cx.notify());
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        Self {
            app_state,
            route: ShellRoute::default(),
            active_nav: WorkspaceNav::default(),
            active_settings: SettingsEntry::default(),
            resizable_state,
            drag_state: Rc::new(Cell::new(false)),
            focus_handle,
            _app_state_observation: app_state_observation,
            _resizable_observation: resizable_observation,
        }
    }

    /// 供 `main.rs` 在窗口创建后聚焦壳层。
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.app_state
            .update(cx, |state, cx| state.toggle_sidebar(cx));
    }

    fn handle_sidebar_action(
        &mut self,
        action: SidebarAction,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            SidebarAction::Toggle => self.toggle_sidebar(cx),
            SidebarAction::SelectNav(nav) => {
                self.active_nav = nav;
                cx.notify();
            }
            SidebarAction::SelectSettings(entry) => {
                self.active_settings = entry;
                self.route = ShellRoute::Settings;
                cx.notify();
            }
            SidebarAction::Notifications => {
                self.route = ShellRoute::Notifications;
                cx.notify();
            }
            SidebarAction::Create | SidebarAction::Search | SidebarAction::ManageWorkspace => {
                // Wave 2 / Wave 3 接入前先停留在当前路由，不做假动作。
                tracing::debug!(?action, "该侧边栏操作将在后续 Wave 接入");
            }
            SidebarAction::Trash => {
                tracing::debug!("回收站将在 Wave 2 接入");
            }
        }
    }

    fn on_toggle_sidebar_action(
        &mut self,
        _: &crate::ToggleSidebar,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_sidebar(cx);
    }

    /// 从 `ResizableState` 读取当前（可能是拖拽中的）侧边栏宽度。
    fn live_sidebar_width(&self, cx: &App, fallback: Pixels) -> Pixels {
        self.resizable_state
            .read(cx)
            .sizes()
            .first()
            .copied()
            .filter(|width| *width >= SIDEBAR_MIN_WIDTH)
            .unwrap_or(fallback)
    }
}

impl Render for ShellView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (appearance, collapsed, configured_width) = {
            let state = self.app_state.read(cx);
            (
                state.appearance().clone(),
                state.sidebar_collapsed(),
                px(state.sidebar_width()),
            )
        };

        let palette = ShellPalette::new(cx, &appearance);
        // 开启毛玻璃时根容器保持透明，让窗口底层材质透出来；关闭毛玻璃时
        // 必须自己涂一层不透明底色，否则 macOS 会把窗口画成黑色。
        let root_bg = if appearance.sidebar_vibrancy {
            transparent_black()
        } else {
            palette.card_bg
        };
        let live_width = if collapsed {
            configured_width
        } else {
            self.live_sidebar_width(cx, configured_width)
        };

        let shell = cx.entity().downgrade();

        let on_switch_route: RouteHandler = {
            let shell = shell.clone();
            Rc::new(
                move |route: ShellRoute, _: &ClickEvent, _: &mut Window, cx: &mut App| {
                    let _ = shell.update(cx, |this, cx| {
                        this.route = route;
                        cx.notify();
                    });
                },
            )
        };

        let on_toggle_sidebar = {
            let shell = shell.clone();
            Rc::new(move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                let _ = shell.update(cx, |this, cx| this.toggle_sidebar(cx));
            })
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

        let on_resize = {
            let shell = shell.clone();
            Rc::new(
                move |state: &Entity<ResizableState>, _: &mut Window, cx: &mut App| {
                    let width = state
                        .read(cx)
                        .sizes()
                        .first()
                        .copied()
                        .map(|width| width.as_f32());

                    let Some(width) = width else {
                        return;
                    };

                    // 折叠时分割面板宽度会变成 0；只有展开状态且宽度落在
                    // 合法区间内时才回写，避免用 0/钳制值覆盖用户已保存宽度。
                    if width < SIDEBAR_MIN_WIDTH.as_f32() {
                        return;
                    }

                    let _ = shell.update(cx, |this, cx| {
                        if this.app_state.read(cx).sidebar_collapsed() {
                            return;
                        }
                        this.app_state
                            .update(cx, |app_state, cx| app_state.set_sidebar_width(width, cx));
                    });
                },
            )
        };

        let rail_select = on_switch_route.clone();

        div()
            .id("melody-shell-root")
            .size_full()
            .role(Role::Group)
            .bg(root_bg)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_toggle_sidebar_action))
            .child(WorkspaceShell {
                icon_rail: IconRail {
                    active: self.route,
                    palette: palette.clone(),
                    on_select: Rc::new(move |route, event, window, cx| {
                        rail_select(route, event, window, cx)
                    }),
                    drag_state: self.drag_state.clone(),
                }
                .into_any_element(),
                sidebar: SidebarView {
                    mode: self.route.sidebar_mode(),
                    collapsed,
                    active_nav: self.active_nav,
                    active_settings: self.active_settings,
                    palette: palette.clone(),
                    on_action: on_sidebar_action,
                    drag_state: self.drag_state.clone(),
                }
                .into_any_element(),
                card: HomeView {
                    route: self.route,
                    sidebar_width: live_width,
                    sidebar_collapsed: collapsed,
                    palette: palette.clone(),
                    on_switch_route,
                    on_toggle_sidebar,
                }
                .into_any_element(),
                sidebar_collapsed: collapsed,
                sidebar_width: configured_width,
                resizable_state: self.resizable_state.clone(),
                on_resize,
                palette,
                drag_state: self.drag_state.clone(),
            })
    }
}
