//! 原生工作台：工作区 / 会话树、会话准备视图与贴底终端抽屉。
//!
//! 视觉只使用壳层语义色：左栏与主区之间一条极淡描边，终端抽屉一条
//! `border_t_1`，不嵌套卡片、不加渐变、不写任何调试信息。工作区 / 会话
//! 实体只在渲染时从 SQLite 读取一份快照，交互后立刻重读，避免双源。

use std::{cell::RefCell, collections::BTreeSet, path::PathBuf, rc::Rc, time::Duration};

use agents_db::{Session, SessionStatus};
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex, ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _,
};

use crate::theme_bridge::ShellPalette;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::{WORKBENCH_TERMINAL_HEIGHT_MAX, WORKBENCH_TERMINAL_HEIGHT_MIN};
use melody_pty::PtySession;

use super::store::{WorkbenchStore, WorkspaceNode};
use crate::app_state::AppState;
use crate::plugins::pages::PathPickGuard;
use crate::terminal_surface::{
    TerminalHooks, TerminalInputHook, TerminalPane, TerminalSelection, TerminalSelectionEndHook,
    TerminalSurface,
};

/// 左栏默认宽度。
const SIDEBAR_WIDTH: f32 = 240.0;
/// 左栏宽度下限。
const SIDEBAR_MIN: f32 = 200.0;
/// 左栏宽度上限。
const SIDEBAR_MAX: f32 = 360.0;
/// 顶部紧凑栏高度。
const HEADER_HEIGHT: f32 = 36.0;
/// 折叠态终端条高度。
const TERMINAL_BAR_HEIGHT: f32 = 32.0;
/// 抽屉顶部拖拽把手高度。
const TERMINAL_HANDLE_HEIGHT: f32 = 4.0;
/// 终端输出轮询间隔：33ms 约 30fps，肉眼连续且不会空转（无输出时不重绘）。
const PUMP_INTERVAL: Duration = Duration::from_millis(33);

/// 分区拖拽载荷：左栏改宽、终端抽屉改高。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum WorkbenchDrag {
    #[default]
    Sidebar,
    Terminal,
}

impl Render for WorkbenchDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size(px(0.))
    }
}

/// 一个终端标签页：VT 状态、PTY 句柄与选区都归它所有。
struct TerminalTab {
    id: usize,
    title: String,
    pane: Rc<RefCell<TerminalPane>>,
    pty: Rc<RefCell<Option<PtySession>>>,
    focus: FocusHandle,
    selection: Rc<RefCell<Option<TerminalSelection>>>,
    /// VT 表面量到的新网格尺寸：由 hooks 写入，输出泵统一落到 PTY。
    ///
    /// `TerminalHooks::resize` 没有窗口 / App 上下文，不能直接回写工作台，
    /// 因此这里只排队，等下一个输出泵周期（或输入）再消费。
    resize_request: Rc<RefCell<Option<(u16, u16)>>>,
}

impl TerminalTab {
    fn is_running(&self) -> bool {
        let mut slot = self.pty.borrow_mut();
        slot.as_mut().is_some_and(|pty| !pty.is_exited())
    }
}

/// 原生工作台根视图。
pub(crate) struct WorkbenchView {
    app_state: Entity<AppState>,
    store: Option<WorkbenchStore>,
    nodes: Vec<WorkspaceNode>,
    collapsed: BTreeSet<String>,
    active_workspace: Option<String>,
    active_session: Option<String>,
    sidebar_width: f32,
    sidebar_drag_origin: Option<(f32, f32)>,
    terminal_drag_origin: Option<(f32, f32)>,
    terminals: Vec<TerminalTab>,
    active_terminal: usize,
    terminal_seq: usize,
    pump: Option<Task<()>>,
    renaming: Option<String>,
    rename_input: Entity<InputState>,
    focus_handle: FocusHandle,
    _rename_subscription: Subscription,
}

impl WorkbenchView {
    /// 构造工作台：打开 SQLite、恢复上次选中项，并按需接入启动参数里的仓库。
    pub fn new(app_state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (config_root, settings) = {
            let state = app_state.read(cx);
            (state.config_root(), state.workbench().clone())
        };
        let store = match WorkbenchStore::open(&config_root) {
            Ok(store) => Some(store),
            Err(error) => {
                tracing::warn!(%error, "工作台数据库不可用，工作区列表暂时为空");
                None
            }
        };
        let rename_input = cx.new(|cx| InputState::new(window, cx).placeholder("会话名称"));
        let rename_subscription = cx.subscribe(&rename_input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.commit_rename(cx);
            }
        });
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        let mut view = Self {
            app_state,
            store,
            nodes: Vec::new(),
            collapsed: BTreeSet::new(),
            active_workspace: settings.active_workspace_id.clone(),
            active_session: settings.active_session_id.clone(),
            sidebar_width: SIDEBAR_WIDTH,
            sidebar_drag_origin: None,
            terminal_drag_origin: None,
            terminals: Vec::new(),
            active_terminal: 0,
            terminal_seq: 0,
            pump: None,
            renaming: None,
            rename_input,
            focus_handle,
            _rename_subscription: rename_subscription,
        };
        view.adopt_startup_workspaces();
        view.reload(cx);
        view.restore_selection();
        view
    }

    /// 环境变量 / 启动参数里的仓库：`MELODY_WORKSPACE`、`--workspace <dir>`。
    ///
    /// 首帧前就落库，因此工作区列表第一次渲染即可见，不需要用户再点一次。
    fn adopt_startup_workspaces(&self) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Some(path) = std::env::var_os("MELODY_WORKSPACE") {
            if !path.is_empty() {
                candidates.push(PathBuf::from(path));
            }
        }
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            if let Some(path) = arg.strip_prefix("--workspace=") {
                candidates.push(PathBuf::from(path));
            } else if arg == "--workspace" {
                if let Some(path) = args.next() {
                    candidates.push(PathBuf::from(path));
                }
            }
        }
        for path in candidates {
            if !path.is_dir() {
                continue;
            }
            if let Err(error) = store.add_workspace(&path) {
                tracing::warn!(%error, path = %path.display(), "启动仓库无法写入工作台");
            }
        }
    }

    /// 重读 SQLite 快照；选中项失效时回落到第一个工作区。
    fn reload(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.store.as_ref() else {
            self.nodes.clear();
            return;
        };
        match store.list() {
            Ok(nodes) => self.nodes = nodes,
            Err(error) => {
                tracing::warn!(%error, "工作台列表读取失败");
                self.nodes.clear();
            }
        }
        self.prune_selection(cx);
    }

    /// 恢复上次选中项；没有有效选择时默认选中第一个工作区（会话留给用户新建）。
    fn restore_selection(&mut self) {
        if self
            .active_workspace
            .as_ref()
            .is_some_and(|id| self.nodes.iter().any(|node| &node.workspace.id == id))
        {
            return;
        }
        self.active_workspace = self.nodes.first().map(|node| node.workspace.id.clone());
        self.active_session = None;
    }

    fn prune_selection(&mut self, cx: &mut Context<Self>) {
        let workspace_valid = self
            .active_workspace
            .as_ref()
            .is_some_and(|id| self.nodes.iter().any(|node| &node.workspace.id == id));
        if !workspace_valid {
            self.active_workspace = self.nodes.first().map(|node| node.workspace.id.clone());
            self.active_session = None;
        }
        let session_valid = self.active_session.as_ref().is_some_and(|session_id| {
            self.nodes.iter().any(|node| {
                node.sessions
                    .iter()
                    .any(|session| &session.id == session_id)
            })
        });
        if !session_valid {
            self.active_session = None;
        }
        self.persist(cx);
    }

    /// 把当前选中项 / 抽屉状态写回配置（内部防抖落盘）。
    fn persist(&self, cx: &mut Context<Self>) {
        let settings = {
            let mut settings = self.app_state.read(cx).workbench().clone();
            settings.active_workspace_id = self.active_workspace.clone();
            settings.active_session_id = self.active_session.clone();
            settings
        };
        self.app_state
            .update(cx, |state, cx| state.set_workbench(settings, cx));
    }

    fn terminal_open(&self, cx: &App) -> bool {
        self.app_state.read(cx).workbench().terminal_open
    }

    fn terminal_height(&self, cx: &App) -> f32 {
        self.app_state.read(cx).workbench().terminal_height
    }

    fn active_node(&self) -> Option<&WorkspaceNode> {
        let id = self.active_workspace.as_ref()?;
        self.nodes.iter().find(|node| &node.workspace.id == id)
    }

    fn active_session(&self) -> Option<&Session> {
        let session_id = self.active_session.as_ref()?;
        self.nodes
            .iter()
            .flat_map(|node| node.sessions.iter())
            .find(|session| &session.id == session_id)
    }

    fn workspace_cwd(&self) -> Option<PathBuf> {
        self.active_node()
            .map(|node| PathBuf::from(&node.workspace.root_path))
    }

    fn select_workspace(&mut self, workspace_id: String, cx: &mut Context<Self>) {
        if self.collapsed.contains(&workspace_id) {
            self.collapsed.remove(&workspace_id);
        } else {
            self.collapsed.insert(workspace_id.clone());
        }
        if self.active_workspace.as_deref() != Some(workspace_id.as_str()) {
            self.active_workspace = Some(workspace_id);
            self.active_session = None;
        }
        self.persist(cx);
    }

    fn select_session(&mut self, workspace_id: &str, session_id: &str, cx: &mut Context<Self>) {
        self.active_workspace = Some(workspace_id.to_string());
        self.active_session = Some(session_id.to_string());
        self.persist(cx);
        cx.notify();
    }

    fn add_workspace_dir(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        match store.add_workspace(&path) {
            Ok(workspace) => {
                self.collapsed.remove(&workspace.id);
                if self.active_workspace.is_none() {
                    self.active_workspace = Some(workspace.id.clone());
                }
                self.reload(cx);
                cx.notify();
            }
            Err(error) => tracing::warn!(%error, path = %path.display(), "添加本地仓库失败"),
        }
    }

    fn pick_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(guard) = PathPickGuard::acquire("workbench") else {
            return;
        };
        // macOS 把原生面板挂在 App 上：不置前时面板会落到主窗口后面。
        cx.activate(true);
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("添加本地仓库".into()),
        });
        let this = cx.weak_entity();
        cx.spawn_in(window, async move |_, cx| {
            let _guard = guard;
            if let Ok(Ok(Some(paths))) = receiver.await {
                if let Some(path) = paths.into_iter().next() {
                    let _ = this.update_in(cx, |view, _window, cx| {
                        view.add_workspace_dir(path, cx);
                    });
                }
            }
        })
        .detach();
    }

    fn remove_workspace(&mut self, workspace_id: &str, cx: &mut Context<Self>) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        match store.remove_workspace(workspace_id) {
            Ok(true) => {
                if self.active_workspace.as_deref() == Some(workspace_id) {
                    self.active_workspace = None;
                    self.active_session = None;
                }
                self.reload(cx);
                cx.notify();
            }
            Ok(false) => {}
            Err(error) => tracing::warn!(%error, "移除工作区失败"),
        }
    }

    fn create_session(&mut self, workspace_id: &str, cx: &mut Context<Self>) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        match store.create_session(workspace_id) {
            Ok(session) => {
                self.active_workspace = Some(workspace_id.to_string());
                self.active_session = Some(session.id.clone());
                self.collapsed.remove(workspace_id);
                self.reload(cx);
                self.persist(cx);
                cx.notify();
            }
            Err(error) => tracing::warn!(%error, "新建会话失败"),
        }
    }

    pub(crate) fn new_session_in_active_workspace(&mut self, cx: &mut Context<Self>) {
        let Some(workspace_id) = self.active_workspace.clone() else {
            return;
        };
        self.create_session(&workspace_id, cx);
    }

    fn start_rename(
        &mut self,
        session_id: &str,
        title: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.renaming = Some(session_id.to_string());
        let value = title.to_string();
        self.rename_input
            .update(cx, |input, cx| input.set_value(value, window, cx));
        let focus = self.rename_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    fn commit_rename(&mut self, cx: &mut Context<Self>) {
        let Some(session_id) = self.renaming.take() else {
            return;
        };
        let title = self.rename_input.read(cx).value().to_string();
        if let Some(store) = self.store.as_ref() {
            if let Err(error) = store.rename_session(&session_id, &title) {
                tracing::warn!(%error, "重命名会话失败");
            }
        }
        self.reload(cx);
        cx.notify();
    }

    fn delete_session(&mut self, session_id: &str, cx: &mut Context<Self>) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        match store.delete_session(session_id) {
            Ok(_) => {
                if self.active_session.as_deref() == Some(session_id) {
                    self.active_session = None;
                }
                self.reload(cx);
                cx.notify();
            }
            Err(error) => tracing::warn!(%error, "删除会话失败"),
        }
    }

    /// 新建一个终端并展开抽屉；工作目录优先取当前工作区。
    fn new_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal_seq += 1;
        let id = self.terminal_seq;
        let cwd = self
            .workspace_cwd()
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("."));
        let pane = Rc::new(RefCell::new(TerminalPane::new(80, 24)));
        let pty = match PtySession::spawn(&cwd, None, 80, 24) {
            Ok(pty) => Some(pty),
            Err(error) => {
                tracing::warn!(%error, cwd = %cwd.display(), "终端启动失败");
                None
            }
        };
        let focus = cx.focus_handle();
        let surface_focus = focus.clone();
        self.terminals.push(TerminalTab {
            id,
            title: format!("终端 {id}"),
            pane,
            pty: Rc::new(RefCell::new(pty)),
            focus,
            selection: Rc::new(RefCell::new(None)),
            resize_request: Rc::new(RefCell::new(None)),
        });
        self.active_terminal = self.terminals.len() - 1;
        window.focus(&surface_focus, cx);
        let mut settings = self.app_state.read(cx).workbench().clone();
        settings.terminal_open = true;
        self.app_state
            .update(cx, |state, cx| state.set_workbench(settings, cx));
        self.ensure_pump(cx);
        cx.notify();
    }

    pub(crate) fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.app_state.read(cx).workbench().terminal_open;
        if open {
            let mut settings = self.app_state.read(cx).workbench().clone();
            settings.terminal_open = false;
            self.app_state
                .update(cx, |state, cx| state.set_workbench(settings, cx));
            // 终端被移出树后焦点会悬空；收回到工作台根，⌘J 仍能再次展开。
            window.focus(&self.focus_handle, cx);
            cx.notify();
        } else if self.terminals.is_empty() {
            self.new_terminal(window, cx);
        } else {
            let mut settings = self.app_state.read(cx).workbench().clone();
            settings.terminal_open = true;
            self.app_state
                .update(cx, |state, cx| state.set_workbench(settings, cx));
            if let Some(tab) = self.terminals.get(self.active_terminal) {
                window.focus(&tab.focus, cx);
            }
            self.ensure_pump(cx);
            cx.notify();
        }
    }

    fn close_terminal(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.terminals.len() {
            return;
        }
        // 丢弃 PTY 即触发 Drop 里的进程组终止。
        self.terminals.remove(index);
        if self.terminals.is_empty() {
            self.active_terminal = 0;
            let mut settings = self.app_state.read(cx).workbench().clone();
            settings.terminal_open = false;
            self.app_state
                .update(cx, |state, cx| state.set_workbench(settings, cx));
        } else if self.active_terminal >= self.terminals.len() {
            self.active_terminal = self.terminals.len() - 1;
        }
        if let Some(tab) = self.terminals.get(self.active_terminal) {
            window.focus(&tab.focus, cx);
        } else {
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    fn clear_terminal(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(tab) = self.terminals.get(index) {
            let mut pane = tab.pane.borrow_mut();
            let cols = pane.columns();
            let rows = pane.screen_rows();
            pane.reset(cols, rows);
            *tab.selection.borrow_mut() = None;
            cx.notify();
        }
    }

    fn write_terminal(&mut self, id: usize, bytes: &[u8]) -> bool {
        let Some(tab) = self.terminals.iter().find(|tab| tab.id == id) else {
            return false;
        };
        let mut slot = tab.pty.borrow_mut();
        match slot.as_mut() {
            Some(pty) => pty.write_input(bytes).is_ok(),
            None => false,
        }
    }

    fn apply_resize(&self, tab: &TerminalTab) {
        let Some((cols, rows)) = tab.resize_request.borrow_mut().take() else {
            return;
        };
        if let Some(pty) = tab.pty.borrow_mut().as_mut() {
            let _ = pty.resize(cols, rows);
        }
    }

    /// 保证只有一个后台输出泵在跑；上一轮因全部退出而结束后可以重新拉起。
    fn ensure_pump(&mut self, cx: &mut Context<Self>) {
        if self.pump.as_ref().is_some_and(|task| !task.is_ready()) {
            return;
        }
        if !self.terminals.iter().any(TerminalTab::is_running) {
            return;
        }
        self.pump = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(PUMP_INTERVAL).await;
            let keep = this.update(cx, |view, cx| view.pump_terminals(cx));
            if !matches!(keep, Ok(true)) {
                break;
            }
        }));
    }

    /// 把后台读线程缓冲的字节喂给 VT；全部退出后停掉轮询。
    fn pump_terminals(&mut self, cx: &mut Context<Self>) -> bool {
        let mut any_output = false;
        let mut any_running = false;
        for tab in &self.terminals {
            self.apply_resize(tab);
            let mut slot = tab.pty.borrow_mut();
            if let Some(pty) = slot.as_mut() {
                let bytes = pty.drain_output();
                if !bytes.is_empty() {
                    tab.pane.borrow_mut().feed(&bytes);
                    any_output = true;
                }
                if !pty.is_exited() {
                    any_running = true;
                }
            }
        }
        if any_output {
            cx.notify();
        }
        any_running
    }

    fn begin_sidebar_drag(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.sidebar_drag_origin = Some((event.position.x.as_f32(), self.sidebar_width));
    }

    fn begin_terminal_drag(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.terminal_drag_origin = Some((event.position.y.as_f32(), self.terminal_height(cx)));
    }

    fn apply_sidebar_drag(&mut self, event: &DragMoveEvent<WorkbenchDrag>, cx: &mut Context<Self>) {
        let Some((start_x, start_width)) = self.sidebar_drag_origin else {
            return;
        };
        let width = (start_width + (event.event.position.x.as_f32() - start_x))
            .clamp(SIDEBAR_MIN, SIDEBAR_MAX);
        if (self.sidebar_width - width).abs() < 0.5 {
            return;
        }
        self.sidebar_width = width;
        cx.notify();
    }

    fn apply_terminal_drag(
        &mut self,
        event: &DragMoveEvent<WorkbenchDrag>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((start_y, start_height)) = self.terminal_drag_origin else {
            return;
        };
        let max = (window.viewport_size().height.as_f32() * 0.6)
            .clamp(WORKBENCH_TERMINAL_HEIGHT_MIN, WORKBENCH_TERMINAL_HEIGHT_MAX);
        let height = (start_height - (event.event.position.y.as_f32() - start_y))
            .clamp(WORKBENCH_TERMINAL_HEIGHT_MIN, max);
        let current = self.terminal_height(cx);
        if (current - height).abs() < 0.5 {
            return;
        }
        let mut settings = self.app_state.read(cx).workbench().clone();
        settings.terminal_height = height;
        self.app_state
            .update(cx, |state, cx| state.set_workbench(settings, cx));
        cx.notify();
    }
}

impl WorkbenchView {
    fn on_drag_move(
        &mut self,
        event: &DragMoveEvent<WorkbenchDrag>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.drag(cx) {
            WorkbenchDrag::Sidebar => self.apply_sidebar_drag(event, cx),
            WorkbenchDrag::Terminal => self.apply_terminal_drag(event, window, cx),
        }
    }

    fn render_sidebar_header(&self, weak: &WeakEntity<Self>, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let add = {
            let weak = weak.clone();
            icon_action(
                ("wb-add-repo", 0usize),
                gpui_kit::assets::IconName::Plus,
                muted,
            )
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                let _ = weak.update(cx, |view, cx| view.pick_workspace(window, cx));
            })
        };
        let refresh = {
            let weak = weak.clone();
            icon_action(
                ("wb-refresh", 0usize),
                gpui_kit::assets::IconName::RefreshCw,
                muted,
            )
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                cx.stop_propagation();
                let _ = weak.update(cx, |view, cx| {
                    view.reload(cx);
                    cx.notify();
                });
            })
        };
        h_flex()
            .h(px(HEADER_HEIGHT))
            .flex_shrink_0()
            .px_3()
            .gap_2()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .font_semibold()
                    .child("工作台"),
            )
            .child(add)
            .child(refresh)
            .into_any_element()
    }

    fn render_workspace_row(
        &self,
        weak: &WeakEntity<Self>,
        node: &WorkspaceNode,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let accent = cx.theme().accent;
        let workspace_id = node.workspace.id.clone();
        let expanded = !self.collapsed.contains(&workspace_id);
        let selected = self.active_workspace.as_deref() == Some(workspace_id.as_str());
        let name = node.workspace.name.clone();
        let hover = cx.theme().muted.alpha(0.55);

        let select_id = workspace_id.clone();
        let select_weak = weak.clone();
        let add_session = {
            let weak = weak.clone();
            let workspace_id = workspace_id.clone();
            icon_action(
                SharedString::from(format!("wb-ws-add-{}", node.workspace.id)),
                gpui_kit::assets::IconName::Plus,
                muted,
            )
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                cx.stop_propagation();
                let workspace_id = workspace_id.clone();
                let _ = weak.update(cx, |view, cx| view.create_session(&workspace_id, cx));
            })
            .into_any_element()
        };
        let remove = {
            let weak = weak.clone();
            let workspace_id = workspace_id.clone();
            icon_action(
                SharedString::from(format!("wb-ws-remove-{}", node.workspace.id)),
                gpui_kit::assets::IconName::Trash,
                muted,
            )
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                cx.stop_propagation();
                let workspace_id = workspace_id.clone();
                let _ = weak.update(cx, |view, cx| view.remove_workspace(&workspace_id, cx));
            })
            .into_any_element()
        };

        h_flex()
            .id(SharedString::from(format!(
                "wb-workspace-{}",
                node.workspace.id
            )))
            .group("wb-workspace")
            .h(px(30.))
            .w_full()
            .flex_shrink_0()
            .px_2()
            .gap_1()
            .items_center()
            .rounded(px(6.))
            .cursor_pointer()
            .when(selected, |element| element.bg(accent.alpha(0.10)))
            .hover(move |style| style.bg(hover))
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                let select_id = select_id.clone();
                let _ = select_weak.update(cx, |view, cx| view.select_workspace(select_id, cx));
            })
            .child(
                Icon::new(if expanded {
                    gpui_kit::assets::IconName::ChevronDown
                } else {
                    gpui_kit::assets::IconName::ChevronRight
                })
                .with_size(px(12.))
                .text_color(muted),
            )
            .child(
                Icon::new(gpui_kit::assets::IconName::Folder)
                    .with_size(px(13.))
                    .text_color(muted),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .child(name),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .opacity(0.0)
                    .group_hover("wb-workspace", |style| style.opacity(1.0))
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(add_session)
                    .child(remove),
            )
            .into_any_element()
    }

    fn render_session_row(
        &self,
        weak: &WeakEntity<Self>,
        workspace_id: &str,
        session: &Session,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let accent = cx.theme().accent;
        let danger = cx.theme().danger;
        let dot = match session.status {
            SessionStatus::Idle => muted,
            SessionStatus::Running | SessionStatus::WaitingApproval => accent,
            SessionStatus::Error => danger,
        };
        let selected = self.active_session.as_deref() == Some(session.id.as_str());
        let hover = cx.theme().muted.alpha(0.55);
        let select_weak = weak.clone();
        let renaming = self.renaming.as_deref() == Some(session.id.as_str());
        let session_id = session.id.clone();
        let workspace = workspace_id.to_string();

        let rename = {
            let weak = weak.clone();
            let session_id = session_id.clone();
            let title = session.title.clone();
            icon_action(
                SharedString::from(format!("wb-session-rename-{}", session.id)),
                gpui_kit::assets::IconName::Pencil,
                muted,
            )
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                let session_id = session_id.clone();
                let title = title.clone();
                let _ = weak.update(cx, |view, cx| {
                    view.start_rename(&session_id, &title, window, cx)
                });
            })
            .into_any_element()
        };
        let delete = {
            let weak = weak.clone();
            let session_id = session_id.clone();
            icon_action(
                SharedString::from(format!("wb-session-delete-{}", session.id)),
                gpui_kit::assets::IconName::Trash,
                muted,
            )
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                cx.stop_propagation();
                let session_id = session_id.clone();
                let _ = weak.update(cx, |view, cx| view.delete_session(&session_id, cx));
            })
            .into_any_element()
        };

        let body = if renaming {
            Input::new(&self.rename_input).small().into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(12.))
                .child(session.title.clone())
                .into_any_element()
        };

        h_flex()
            .id(SharedString::from(format!("wb-session-{}", session.id)))
            .group("wb-session")
            .h(px(28.))
            .w_full()
            .flex_shrink_0()
            .pl(px(22.))
            .pr_2()
            .gap_2()
            .items_center()
            .rounded(px(6.))
            .cursor_pointer()
            .when(selected, |element| element.bg(accent.alpha(0.10)))
            .hover(move |style| style.bg(hover))
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                let workspace = workspace.clone();
                let session_id = session_id.clone();
                let _ = select_weak.update(cx, |view, cx| {
                    view.select_session(&workspace, &session_id, cx)
                });
            })
            .child(div().flex_shrink_0().size(px(6.)).rounded(px(999.)).bg(dot))
            .child(body)
            .child(
                div()
                    .flex_shrink_0()
                    .opacity(0.0)
                    .group_hover("wb-session", |style| style.opacity(1.0))
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(rename)
                    .child(delete),
            )
            .into_any_element()
    }

    fn render_sidebar(&self, weak: &WeakEntity<Self>, cx: &mut Context<Self>) -> AnyElement {
        let appearance = self.app_state.read(cx).appearance().clone();
        let palette = ShellPalette::new(cx, &appearance);
        let muted = cx.theme().muted_foreground;

        let header = self.render_sidebar_header(weak, cx);
        let mut tree = v_flex()
            .id("wb-tree")
            .flex_1()
            .min_h_0()
            .w_full()
            .px_2()
            .pb_2()
            .gap(px(2.))
            .overflow_y_scroll();
        for node in &self.nodes {
            tree = tree.child(self.render_workspace_row(weak, node, cx));
            if self.collapsed.contains(&node.workspace.id) {
                continue;
            }
            for session in &node.sessions {
                tree = tree.child(self.render_session_row(weak, &node.workspace.id, session, cx));
            }
        }
        let tree = if self.nodes.is_empty() {
            let weak = weak.clone();
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .px_4()
                .child(
                    Icon::new(gpui_kit::assets::IconName::FolderOpen)
                        .with_size(px(22.))
                        .text_color(muted),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .font_semibold()
                        .child("还没有工作区"),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(muted)
                        .text_center()
                        .child("添加一个本地仓库，开始你的第一个会话。"),
                )
                .child(
                    Button::new("wb-empty-add")
                        .primary()
                        .small()
                        .label("添加本地仓库")
                        .icon(Icon::new(gpui_kit::assets::IconName::Plus).size_4())
                        .on_click(move |_, window, cx| {
                            let _ = weak.update(cx, |view, cx| view.pick_workspace(window, cx));
                        }),
                )
                .into_any_element()
        } else {
            tree.into_any_element()
        };

        v_flex()
            .w(px(self.sidebar_width))
            .h_full()
            .flex_shrink_0()
            .min_h_0()
            .bg(palette.sidebar_bg)
            .border_r_1()
            .border_color(cx.theme().border.alpha(0.45))
            .child(header)
            .child(tree)
            .into_any_element()
    }

    fn render_main_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let title = match (self.active_node(), self.active_session()) {
            (Some(node), Some(session)) => format!("{} / {}", node.workspace.name, session.title),
            (Some(node), None) => node.workspace.name.clone(),
            _ => "工作台".to_string(),
        };
        let weak = cx.entity().downgrade();
        let new_session = {
            let weak = weak.clone();
            Button::new("wb-header-new-session")
                .ghost()
                .small()
                .disabled(self.active_workspace.is_none())
                .tooltip("新建会话")
                .icon(Icon::new(gpui_kit::assets::IconName::Plus).size_4())
                .on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |view, cx| view.new_session_in_active_workspace(cx));
                })
        };
        let terminal = {
            let weak = weak.clone();
            Button::new("wb-header-terminal")
                .ghost()
                .small()
                .tooltip("终端 ⌘J")
                .icon(Icon::new(gpui_kit::assets::IconName::Terminal).size_4())
                .on_click(move |_, window, cx| {
                    let _ = weak.update(cx, |view, cx| view.toggle_terminal(window, cx));
                })
        };
        h_flex()
            .h(px(HEADER_HEIGHT))
            .flex_shrink_0()
            .px_3()
            .gap_2()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(muted)
                    .child(title),
            )
            .child(new_session)
            .child(terminal)
            .into_any_element()
    }

    fn render_main_body(&self, weak: &WeakEntity<Self>, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let Some(node) = self.active_node() else {
            let weak = weak.clone();
            return centered_empty(
                "工作台",
                "先添加一个本地仓库，工作区与会话都会出现在左侧。",
                Some((
                    "wb-body-add",
                    "添加本地仓库",
                    gpui_kit::assets::IconName::Plus,
                    {
                        let weak = weak.clone();
                        move |window: &mut Window, cx: &mut App| {
                            let _ = weak.update(cx, |view, cx| view.pick_workspace(window, cx));
                        }
                    },
                )),
                cx,
            );
        };

        let Some(session) = self.active_session() else {
            let weak = weak.clone();
            let workspace_id = node.workspace.id.clone();
            return centered_empty(
                "还没有会话",
                "为这个工作区新建一个会话，准备接入流式对话。",
                Some((
                    "wb-body-new",
                    "新建会话",
                    gpui_kit::assets::IconName::Plus,
                    {
                        let weak = weak.clone();
                        move |_window: &mut Window, cx: &mut App| {
                            let workspace_id = workspace_id.clone();
                            let _ =
                                weak.update(cx, |view, cx| view.create_session(&workspace_id, cx));
                        }
                    },
                )),
                cx,
            );
        };

        let workspace_path = node.workspace.root_path.clone();
        let session_title = session.title.clone();
        let weak = weak.clone();
        v_flex()
            .id("wb-session-body")
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .px_6()
            .child(
                div()
                    .text_size(px(16.))
                    .font_semibold()
                    .text_center()
                    .child(session_title),
            )
            .child(
                div()
                    .max_w(px(520.))
                    .truncate()
                    .text_size(px(11.))
                    .text_color(muted)
                    .child(workspace_path),
            )
            .child(
                Button::new("wb-open-terminal")
                    .small()
                    .label("打开底部终端")
                    .icon(Icon::new(gpui_kit::assets::IconName::Terminal).size_4())
                    .on_click(move |_, window, cx| {
                        let _ = weak.update(cx, |view, cx| view.toggle_terminal(window, cx));
                    }),
            )
            .into_any_element()
    }

    fn render_terminal_drawer(
        &self,
        weak: &WeakEntity<Self>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let accent = cx.theme().accent;
        let border = cx.theme().border.alpha(0.5);
        let hover = cx.theme().muted.alpha(0.45);
        if !self.terminal_open(cx) {
            let open_bar = {
                let weak = weak.clone();
                h_flex()
                    .id("wb-terminal-bar")
                    .flex_1()
                    .h_full()
                    .px_3()
                    .gap_2()
                    .items_center()
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        let _ = weak.update(cx, |view, cx| view.toggle_terminal(window, cx));
                    })
                    .child(
                        Icon::new(gpui_kit::assets::IconName::Terminal)
                            .with_size(px(13.))
                            .text_color(muted),
                    )
                    .child(div().text_size(px(12.)).child("终端"))
            };
            let new_terminal = {
                let weak = weak.clone();
                Button::new("wb-terminal-bar-new")
                    .ghost()
                    .small()
                    .label("新建终端")
                    .icon(Icon::new(gpui_kit::assets::IconName::Plus).size_4())
                    .on_click(move |_, window, cx| {
                        let _ = weak.update(cx, |view, cx| view.new_terminal(window, cx));
                    })
            };
            return h_flex()
                .id("wb-terminal-collapsed")
                .h(px(TERMINAL_BAR_HEIGHT))
                .flex_shrink_0()
                .w_full()
                .border_t_1()
                .border_color(border)
                .child(open_bar)
                .child(div().pr_2().child(new_terminal))
                .into_any_element();
        }

        let handle = {
            div()
                .id("wb-terminal-handle")
                .h(px(TERMINAL_HANDLE_HEIGHT))
                .w_full()
                .flex_shrink_0()
                .cursor_row_resize()
                .hover(|style| style.bg(accent.alpha(0.45)))
                .on_mouse_down(MouseButton::Left, cx.listener(Self::begin_terminal_drag))
                .on_drag(WorkbenchDrag::Terminal, |drag, _, _, cx| cx.new(|_| *drag))
        };

        let mut tabs = h_flex().flex_1().min_w_0().h_full().items_center().gap_1();
        for (index, tab) in self.terminals.iter().enumerate() {
            let selected = index == self.active_terminal;
            let id = tab.id;
            let weak = weak.clone();
            let title = tab.title.clone();
            tabs = tabs.child(
                div()
                    .id(SharedString::from(format!("wb-terminal-tab-{id}")))
                    .h(px(22.))
                    .max_w(px(160.))
                    .flex_shrink_0()
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .text_size(px(11.))
                    .when(selected, |element| element.bg(accent.alpha(0.16)))
                    .hover(move |style| style.bg(hover))
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.active_terminal = index;
                            cx.notify();
                        });
                    })
                    .child(div().min_w_0().truncate().child(title)),
            );
        }

        let actions = {
            let weak = weak.clone();
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap_1()
                .child({
                    let weak = weak.clone();
                    Button::new("wb-terminal-new")
                        .ghost()
                        .small()
                        .tooltip("新建终端")
                        .icon(Icon::new(gpui_kit::assets::IconName::Plus).size_4())
                        .on_click(move |_, window, cx| {
                            let _ = weak.update(cx, |view, cx| view.new_terminal(window, cx));
                        })
                })
                .child({
                    let weak = weak.clone();
                    Button::new("wb-terminal-clear")
                        .ghost()
                        .small()
                        .tooltip("清屏")
                        .icon(Icon::new(gpui_kit::assets::IconName::Eraser).size_4())
                        .on_click(move |_, _, cx| {
                            let _ = weak.update(cx, |view, cx| {
                                view.clear_terminal(view.active_terminal, cx);
                            });
                        })
                })
                .child({
                    let weak = weak.clone();
                    Button::new("wb-terminal-close")
                        .ghost()
                        .small()
                        .tooltip("关闭当前终端")
                        .icon(Icon::new(gpui_kit::assets::IconName::X).size_4())
                        .on_click(move |_, window, cx| {
                            let _ = weak.update(cx, |view, cx| {
                                view.close_terminal(view.active_terminal, window, cx);
                            });
                        })
                })
                .child({
                    let weak = weak.clone();
                    Button::new("wb-terminal-collapse")
                        .ghost()
                        .small()
                        .tooltip("收起终端")
                        .icon(Icon::new(gpui_kit::assets::IconName::PanelBottomClose).size_4())
                        .on_click(move |_, window, cx| {
                            let _ = weak.update(cx, |view, cx| view.toggle_terminal(window, cx));
                        })
                })
        };

        let tab_bar = h_flex()
            .id("wb-terminal-tabs")
            .h(px(TERMINAL_BAR_HEIGHT))
            .flex_shrink_0()
            .w_full()
            .px_2()
            .gap_2()
            .items_center()
            .child(tabs)
            .child(actions);

        let surface = self
            .terminals
            .get(self.active_terminal)
            .map(|tab| self.render_terminal_surface(weak, tab, cx))
            .unwrap_or_else(|| self.render_terminal_empty(weak, cx));

        v_flex()
            .id("wb-terminal-drawer")
            .h(px(self.terminal_height(cx)))
            .flex_shrink_0()
            .w_full()
            .min_h_0()
            .border_t_1()
            .border_color(border)
            .child(handle)
            .child(tab_bar)
            .child(div().flex_1().min_h_0().w_full().child(surface))
            .into_any_element()
    }

    /// 抽屉展开但没有终端：克制的空态，只给一个新建入口。
    fn render_terminal_empty(&self, weak: &WeakEntity<Self>, cx: &mut Context<Self>) -> AnyElement {
        if self.nodes.is_empty() {
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(cx.theme().muted_foreground)
                        .child("先在左栏添加本地仓库"),
                )
                .into_any_element();
        }
        let weak = weak.clone();
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(cx.theme().muted_foreground)
                    .child("还没有终端"),
            )
            .child(
                Button::new("wb-terminal-empty-new")
                    .small()
                    .label("新建终端")
                    .icon(Icon::new(gpui_kit::assets::IconName::Plus).size_4())
                    .on_click(move |_, window, cx| {
                        let _ = weak.update(cx, |view, cx| view.new_terminal(window, cx));
                    }),
            )
            .into_any_element()
    }

    fn render_terminal_surface(
        &self,
        weak: &WeakEntity<Self>,
        tab: &TerminalTab,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = weak.clone();
        let tab_id = tab.id;
        let input: TerminalInputHook = {
            let view = view.clone();
            Rc::new(move |bytes, _window, cx| {
                let _ = view.update(cx, |view, _cx| {
                    view.write_terminal(tab_id, &bytes);
                });
            })
        };
        let resize: Rc<dyn Fn(u16, u16)> = {
            let request = tab.resize_request.clone();
            Rc::new(move |cols, rows| {
                *request.borrow_mut() = Some((cols, rows));
            })
        };
        let selection_start = {
            let selection = tab.selection.clone();
            let view = view.clone();
            Rc::new(
                move |row: usize, column: usize, _window: &mut Window, cx: &mut App| {
                    *selection.borrow_mut() = Some(((row, column), (row, column)));
                    let _ = view.update(cx, |_view, cx| cx.notify());
                },
            )
        };
        let selection_extend = {
            let selection = tab.selection.clone();
            let view = view.clone();
            Rc::new(
                move |row: usize, column: usize, _window: &mut Window, cx: &mut App| {
                    // 单击 = 清空旧选区并锚定新起点；拖拽再由 selection_extend 拉开。
                    *selection.borrow_mut() = Some(((row, column), (row, column)));
                    let _ = view.update(cx, |_view, cx| cx.notify());
                },
            )
        };
        let selection_end: TerminalSelectionEndHook = {
            let selection = tab.selection.clone();
            let pane = tab.pane.clone();
            Rc::new(move |_window: &mut Window, cx: &mut App| {
                let Some((start, end)) = *selection.borrow() else {
                    return;
                };
                let text = selection_text(&pane.borrow().screen_text(), start, end);
                if !text.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            })
        };
        let selection = *tab.selection.borrow();
        TerminalSurface {
            id: SharedString::from(format!("wb-terminal-{}", tab.id)),
            pane: tab.pane.clone(),
            focus: tab.focus.clone(),
            measure: ScrollHandle::new(),
            selection,
            cursor_visible: true,
            palette: crate::plugins::renderer::palette_from_app(cx),
            hooks: TerminalHooks {
                input,
                resize,
                selection_start,
                selection_extend,
                selection_end,
            },
            fill: true,
            max_height: None,
            measure_fallback: None,
        }
        .into_any_element()
    }
}

impl Render for WorkbenchView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let divider_color = cx.theme().border.alpha(0.45);
        let hover_color = cx.theme().accent.alpha(0.5);

        if !cx.has_active_drag() {
            self.sidebar_drag_origin = None;
            self.terminal_drag_origin = None;
        }

        let sidebar = self.render_sidebar(&weak, cx);
        let header = self.render_main_header(cx);
        let body = self.render_main_body(&weak, cx);
        let drawer = self.render_terminal_drawer(&weak, cx);

        // 1px 视觉线 + 7px 命中带：只改宽会把留白撑开，因此命中区绝对定位居中。
        let sidebar_divider = div()
            .id("wb-sidebar-divider")
            .group("wb-sidebar-divider")
            .relative()
            .w(px(7.))
            .h_full()
            .flex_shrink_0()
            .cursor_col_resize()
            .child(
                div()
                    .absolute()
                    .left(px(3.))
                    .top_0()
                    .w(px(1.))
                    .h_full()
                    .bg(divider_color)
                    .group_hover("wb-sidebar-divider", move |style| style.bg(hover_color)),
            )
            .on_mouse_down(MouseButton::Left, cx.listener(Self::begin_sidebar_drag))
            .on_drag(WorkbenchDrag::Sidebar, |drag, _, _, cx| cx.new(|_| *drag));

        v_flex()
            .id("wb-root")
            .size_full()
            .min_h_0()
            .track_focus(&self.focus_handle)
            .on_drag_move(cx.listener(Self::on_drag_move))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(sidebar)
                    .child(sidebar_divider)
                    .child(
                        v_flex()
                            .id("wb-main")
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .h_full()
                            .child(header)
                            .child(div().flex_1().min_h_0().w_full().child(body))
                            .child(drawer),
                    ),
            )
    }
}

/// 居中空态：标题 + 一句说明 + 可选主按钮。
fn centered_empty(
    title: &'static str,
    description: &'static str,
    action: Option<(
        &'static str,
        &'static str,
        gpui_kit::assets::IconName,
        impl Fn(&mut Window, &mut App) + 'static,
    )>,
    cx: &mut App,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let mut body = v_flex()
        .id("wb-empty")
        .size_full()
        .items_center()
        .justify_center()
        .gap_3()
        .px_6()
        .child(div().text_size(px(15.)).font_semibold().child(title))
        .child(
            div()
                .max_w(px(360.))
                .text_center()
                .text_size(px(11.))
                .text_color(muted)
                .child(description),
        );
    if let Some((id, label, icon, handler)) = action {
        body = body.child(
            Button::new(id)
                .primary()
                .small()
                .label(label)
                .icon(Icon::new(icon).size_4())
                .on_click(move |_, window, cx| handler(window, cx)),
        );
    }
    body.into_any_element()
}

/// 一个紧凑的纯图标动作（20×20，常态半透明，悬停转全亮）。
fn icon_action(
    id: impl Into<ElementId>,
    icon: gpui_kit::assets::IconName,
    color: Hsla,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex_shrink_0()
        .size(px(20.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .cursor_pointer()
        .opacity(0.55)
        .hover(|style| style.opacity(1.0).bg(color.alpha(0.10)))
        .child(Icon::new(icon).with_size(px(12.)).text_color(color))
}

/// 选区文本：按行拼接，行内按列截取，右侧空白裁掉。
fn selection_text(
    lines: &[String],
    (start_row, start_column): (usize, usize),
    (end_row, end_column): (usize, usize),
) -> String {
    let ((first_row, first_column), (last_row, last_column)) =
        if (start_row, start_column) <= (end_row, end_column) {
            ((start_row, start_column), (end_row, end_column))
        } else {
            ((end_row, end_column), (start_row, start_column))
        };
    let mut selected = Vec::new();
    let last = last_row.min(lines.len().saturating_sub(1));
    for (row, line) in lines.iter().enumerate().take(last + 1).skip(first_row) {
        let chars: Vec<char> = line.chars().collect();
        let from = if row == first_row {
            first_column.min(chars.len())
        } else {
            0
        };
        let to = if row == last_row {
            (last_column + 1).min(chars.len())
        } else {
            chars.len()
        };
        let text: String = chars[from.min(to)..to.max(from)].iter().collect();
        selected.push(text.trim_end().to_string());
    }
    selected.join("\n")
}

#[cfg(test)]
mod tests {
    use super::selection_text;

    #[test]
    fn selection_text_spans_rows_and_trims_trailing_space() {
        let lines = vec![
            "  hello world  ".to_string(),
            "second".to_string(),
            "third line".to_string(),
        ];
        assert_eq!(
            selection_text(&lines, (0, 2), (2, 4)),
            "hello world\nsecond\nthird"
        );
        assert_eq!(selection_text(&lines, (1, 2), (1, 10)), "cond");
        // 反向拖拽（右下 → 左上）与正向一致。
        assert_eq!(selection_text(&lines, (1, 10), (1, 2)), "cond");
    }
}
