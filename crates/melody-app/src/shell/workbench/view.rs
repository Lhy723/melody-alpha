//! 原生工作台：工作区 / 会话树、会话准备视图与贴底终端抽屉。
//!
//! 视觉只使用壳层语义色：左栏与主区之间一条极淡描边，终端抽屉一条
//! `border_t_1`，不嵌套卡片、不加渐变、不写任何调试信息。工作区 / 会话
//! 实体只在渲染时从 SQLite 读取一份快照，交互后立刻重读，避免双源。

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use agents_db::{Delegation, Session, SessionStatus};
use gpui::{uniform_list, ScrollStrategy, StyledText, TextRun, UniformListScrollHandle};
use gpui_kit::assets::IconName;
use gpui_kit::base::{SelectableText, TextSelection, TextView, TextViewStyle};
use gpui_kit::component::{
    box_shadow,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState, Position, Textarea, TextareaState},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem},
    popover::Popover,
    scroll::ScrollableElement as _,
    tooltip::Tooltip,
    v_flex, ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::config::{McpServerSettings, McpServerTransport};
use melody_core::{
    AgentSettings, NotificationRequest, RunningSendMode, SendKey, WorkbenchSettings,
    CHAT_WIDTH_DEFAULT, WORKBENCH_CONTEXT_WIDTH_MAX, WORKBENCH_CONTEXT_WIDTH_MIN,
    WORKBENCH_TERMINAL_HEIGHT_MAX, WORKBENCH_TERMINAL_HEIGHT_MIN,
};
use melody_engine::types::{McpServerConfig, McpTransport, QuestionAction};
use melody_engine::{
    AgentAcpState, AgentSummary, CommandView, CustomAgentSpec, EngineCmd, EngineConfig,
    EngineEvent, EngineHandle, EngineRuntime, GitCmd, GitOutcome, OptionChange, PermissionView,
    PromptResource, RpcId, SessionChoice, SessionKey,
};
use melody_mcp_bridge::{ExposedTool, McpBridge};
use melody_pty::PtySession;

use super::agent_icon;
use super::attachments::{self, AttachedImage};
use super::chat::{
    build_subagent_bar, scrolled_away_from_bottom, Block, ChatDefaults, ChatState,
    SubagentBarInput, SubagentBarModel, SubagentBarRow, SubagentState,
};
use super::context_panel::ContextPanel;
use super::export;
use super::find::{self, FindDirection, FindField, FindOverlay, FindResults};
use super::handoff::{self, ForkPoint, HandoffLine};
use super::home::{HomeState, OptionChip};
use super::import::ImportState;
use super::light_model;
use super::link_preview;
use super::markdown_blocks::{self, MarkdownSegment, ReplyCardSpec};
use super::store::{
    workbench_db_path, ArchivedSession, StoredQueuedPrompt, WorkbenchStore, WorkspaceNode,
};
use super::workflow::WorkflowRunner;
use super::workspace_hover::{
    compact_display_path, compute_git_summary, WorkspaceHoverCard, WorkspaceHoverModel, GIT_TTL,
    HOVER_CLOSE_MS, HOVER_REST_MS,
};
use crate::app_state::AppState;
use crate::plugins::mention_input::detect_mention;
use crate::plugins::pages::PathPickGuard;
use crate::plugins::renderer::{palette_from_app, TokenPalette};
use crate::services::AppServices;
use crate::settings::agents_page::AgentsPage;
use crate::shell::split_pane::SplitToggleHandler;
use crate::shell::workbench::context_panel::ContextTab;
use crate::terminal_surface::{
    TerminalHooks, TerminalInputHook, TerminalPane, TerminalSelection, TerminalSelectionEndHook,
    TerminalSurface,
};
use crate::theme_bridge::{
    Typography, CAPTION_FONT_SIZE, SMALL_FONT_SIZE, SUBHEADING_FONT_SIZE, WEIGHT_MEDIUM,
    WEIGHT_NORMAL, WEIGHT_SEMIBOLD,
};

#[path = "approval.rs"]
mod approval;
#[path = "copy_action.rs"]
pub(super) mod copy_action;
#[path = "outline.rs"]
pub(crate) mod outline;
#[path = "question_card.rs"]
pub(super) mod question_card;
#[path = "selection_quote.rs"]
mod selection_quote;
#[path = "side_chat.rs"]
mod side_chat;
#[path = "swarm_pane.rs"]
mod swarm_pane;

use copy_action::{CopyButtonSpec, CopyOutcome, CopyPhase, CopyTarget};
pub(super) use outline::SendOrigin;
use outline::{HoldState, Outline, SendMenuChoice};
use question_card::QuestionCard;
use selection_quote::{
    quote_for_session, remove_quote_for_session, take_quote_for_session, LinkConfirmState,
    MessageRole, QuoteChip,
};

/// 顶部紧凑栏高度。
/// 顶栏高度（与侧边栏顶栏 `TITLEBAR_HEIGHT = 38px` 齐平，对齐 Kettu `--title-row`）。
const HEADER_HEIGHT: f32 = 38.0;
/// 折叠态终端条高度。
const TERMINAL_BAR_HEIGHT: f32 = 32.0;
/// 内联审批队列的高度上限：再高就在中区内滚动，绝不推走 Composer。
const APPROVALS_MAX_HEIGHT: f32 = 220.0;
/// 抽屉顶部拖拽把手高度。
const TERMINAL_HANDLE_HEIGHT: f32 = 4.0;
/// 终端输出轮询间隔：33ms 约 30fps，肉眼连续且不会空转（无输出时不重绘）。
const PUMP_INTERVAL: Duration = Duration::from_millis(33);
/// 引擎事件轮询间隔：16ms 一轮把流式增量合并成一次重绘。
const ENGINE_POLL_INTERVAL: Duration = Duration::from_millis(16);
/// 空闲时的引擎轮询间隔：没有运行中的回合就不必 60fps 空转，避免空闲 CPU 被
/// 每 16ms 一次的唤醒抬高；有回合时仍回到 [`ENGINE_POLL_INTERVAL`] 保证流式延迟。
const ENGINE_IDLE_POLL_INTERVAL: Duration = Duration::from_millis(250);
/// 工具卡片里入参 / 输出的可见行数（超出折叠，避免一张卡吃掉整屏）。
const TOOL_PREVIEW_LINES: usize = 14;
/// Composer 下拉浮层的高度上限（再高就顶到窗口边缘了）。
const MENU_HEIGHT_MAX: f32 = 340.0;
/// 浮层上限的下限：窗口再矮也留出能看几行的空间。
const MENU_HEIGHT_MIN: f32 = 160.0;
/// 模型多到这个数就在浮层顶部给过滤框（几十个模型靠滚太慢）。
const MODEL_FILTER_THRESHOLD: usize = 8;
/// 模型浮层里过滤框占的高度（含与列表的间距），算列表上限时扣掉。
const MODEL_FILTER_HEIGHT: f32 = 34.0;
/// 右侧 Harness 管理面板宽度。
const HARNESS_PANEL_WIDTH: f32 = 380.0;
/// 删除会话的撤销窗口（对齐 Kettu `archiveWithUndo` 的 6 秒）。
///
/// 窗口内会话仍留在 SQLite 里，侧栏只是隐藏它；点「撤销」直接重读即可原样
/// 恢复，窗口到期或视图销毁时才真正删库。
const DELETE_UNDO_WINDOW: Duration = Duration::from_secs(6);
/// 归档会话的撤销窗口（与 Kettu `archiveWithUndo` 的 6 秒一致）。
///
/// 归档点击即写库（`archived_at`），窗口内点「撤销」清回 NULL；窗口到期
/// 只收起提示条，归档状态保留。
const ARCHIVE_UNDO_WINDOW: Duration = Duration::from_secs(6);
/// 删除行退出：先 150ms 淡出并左移 12px，再用 180ms 收高（Kettu row-exit QUIET）。
const ROW_EXIT_FADE: Duration = Duration::from_millis(150);
/// 行退出第二段：高度收到 0。
const ROW_EXIT_COLLAPSE: Duration = Duration::from_millis(180);
/// 行退出动画总时长：超过后行不再占位（撤销窗口仍继续）。
const ROW_EXIT_TOTAL: Duration = Duration::from_millis(330);
/// 会话行高（px），退出收高与入场落位都按它计算。
const SESSION_ROW_HEIGHT: f32 = 30.0;
/// 行尾三工具（更多 / 置顶 / 归档）的悬停预留宽度：3×24px 按钮 + 2×2px 间距 + 4px 右侧偏移
/// 再留 4px 间隙（Kettu `sidebar.css` 的 `--kettu-row-tools-reserve` 78px）。
const SESSION_TOOLS_RESERVE: f32 = 78.0;
/// Kettu 界面字号（`--ui-size` / `--text-row`）。
const UI_FONT_SIZE: f32 = 13.0;
/// Kettu 行高（`--text-row--line-height`）。
const UI_ROW_LINE_HEIGHT: f32 = 20.0;
/// Kettu 提示行高（`--text-hint--line-height`）。
const HINT_LINE_HEIGHT: f32 = 18.0;
/// Kettu 小号行高（`--text-small--line-height`）。
const SMALL_LINE_HEIGHT: f32 = 16.0;
/// Kettu 说明行高（`--text-caption--line-height`）。
const CAPTION_LINE_HEIGHT: f32 = 16.0;

/// 给布局探针挂上 `debug_selector`（仅测试构建记录边界）。
///
/// `debug_selector` 在 gpui 里只在 `test` / `test-support` 下存在，生产构建
/// 直接原样返回，调用点不必写两套分支。
#[cfg(test)]
pub(super) fn probe<E: InteractiveElement>(el: E, selector: &'static str) -> E {
    el.debug_selector(move || selector.to_string())
}

#[cfg(not(test))]
pub(super) fn probe<E>(el: E, _selector: &'static str) -> E {
    el
}

/// 同 [`probe`]，但选择器在运行期生成（对话流里的块按下标编号）。
#[cfg(test)]
pub(super) fn probe_dynamic<E: InteractiveElement>(
    el: E,
    selector: impl Fn() -> String + 'static,
) -> E {
    el.debug_selector(selector)
}

#[cfg(not(test))]
pub(super) fn probe_dynamic<E>(el: E, _selector: impl Fn() -> String + 'static) -> E {
    el
}

/// 终端抽屉改高 / 右栏改宽的拖拽载荷。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WorkbenchDrag {
    Terminal,
    Panel,
    SideChat,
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

/// 右栏「终端」页用的一行终端状态快照。
pub(super) struct PanelTerminal {
    /// 终端在工作台终端列表里的下标。
    pub index: usize,
    /// 标签标题。
    pub title: String,
    /// PTY 是否仍在运行。
    pub running: bool,
    /// 是否为当前激活终端。
    pub active: bool,
}

/// 侧栏新建 / 切换会话时通知壳层切回工作台路由的回调。
pub type ActivateHandler = Rc<dyn Fn(&mut App)>;

/// 原生工作台根视图。
/// 对话流点击大纲后的平滑滚动状态（对齐 Kettu `use-jump.ts`）。
struct SmoothScrollAnim {
    session_id: String,
    target_block: usize,
    from_y: f32,
    to_y: f32,
    last_set_y: f32,
    started_at: Instant,
    duration: Duration,
}

/// 大纲悬停列表的平滑跟随滚动状态（对齐 Kettu `outline-hover-follow.ts`）。
struct HoverScrollAnim {
    from_y: f32,
    to_y: f32,
    last_set_y: f32,
    started_at: Instant,
    duration: Duration,
}

pub(crate) struct WorkbenchView {
    pub(super) app_state: Entity<AppState>,
    pub(super) store: Option<WorkbenchStore>,
    pub(super) nodes: Vec<WorkspaceNode>,
    pub(super) collapsed: BTreeSet<String>,
    /// 每个工作区下会话列表的折叠滑行状态（Kettu `SidebarFold`）。
    workspace_folds: BTreeMap<String, crate::motion::FoldGlide>,
    pub(super) active_workspace: Option<String>,
    pub(super) active_session: Option<String>,
    /// 未落库的新会话：用户发出第一条消息前不写 SQLite，左栏也就不会堆一串
    /// 空「新会话」。`active_session` 指向它时渲染按普通会话走。
    pub(super) draft_session: Option<Session>,
    pub(super) terminal_drag_origin: Option<(f32, f32)>,
    terminals: Vec<TerminalTab>,
    pub(super) active_terminal: usize,
    /// 底部终端标签条滑行胶囊（对齐 `preview_page.rs` / Kettu `ease_out_quint`）。
    terminal_tab_glide: crate::motion::InterruptibleTransition,
    pub(super) terminal_seq: usize,
    pub(super) pump: Option<Task<()>>,
    pub(super) renaming: Option<String>,
    pub(super) rename_input: Entity<InputState>,
    /// 撤销窗口内待删除的会话：行已隐藏，库里暂留，到期或销毁时才真删。
    pending_deletes: HashMap<String, PendingDelete>,
    /// 撤销窗口内刚归档的会话：库里已写 `archived_at`，行先播退出动画再移除。
    pending_archives: HashMap<String, PendingArchive>,
    /// 归档代次自增计数（防止撤销后再次归档被旧定时器提前收起）。
    archive_seq: u64,
    /// 活动会话中已置顶的 id（工作区内排序由 SQL 完成）。
    pinned_sessions: HashSet<String>,
    /// 已归档会话（侧栏「已归档」区数据源）。
    archived_sessions: Vec<ArchivedSession>,
    /// 侧栏「已归档」区是否展开（默认收起）。
    archived_expanded: bool,
    /// 行返回代次：只在撤销时自增，重读快照不改变已有代次；会话离开树后清理。
    returning_sessions: HashMap<String, u64>,
    /// 行返回代次自增计数。
    return_seq: u64,
    /// 删除代次自增计数（防止撤销后重新删除被旧定时器提前落库）。
    delete_seq: u64,
    pub(super) focus_handle: FocusHandle,
    _rename_subscription: Subscription,
    /// 引擎句柄：`Option` 是为了退出时先 `take` 再同步关闭。
    pub(super) engine: Rc<RefCell<Option<EngineHandle>>>,
    /// 事件消费循环（16ms 一轮，合并成一次重绘）。
    pub(super) engine_pump: Option<Task<()>>,
    /// 是否有运行中 / 等待审批的回合：决定引擎事件泵用 16ms 还是空闲间隔。
    engine_busy: Arc<AtomicBool>,
    /// 内置 Agent 预设与可用状态。
    pub(super) agents: Vec<AgentSummary>,
    /// 切换 Agent 的代次：只用于给胶囊的入场动画换 id。
    ///
    /// 普通重绘（输入、探测结果到达）不改变它，动画就不会重播。
    pub(super) agent_switch_seq: u64,
    /// 上一个选中的 Agent：切走后它的胶囊要收缩回圆形。
    pub(super) previous_agent_id: Option<String>,
    /// 各会话运行状态（侧栏圆点用；比 DB 里的快照更及时）。
    pub(crate) statuses: HashMap<String, SessionStatus>,
    /// 各会话的对话流。
    pub(super) chats: HashMap<String, ChatState>,
    /// 结构化提问卡片的键盘焦点句柄（提问到达后接管焦点）。
    question_focus: FocusHandle,
    /// 提问输入框（按「会话 + 请求 id + 题号」懒创建，切步来回保留文本）。
    question_inputs: HashMap<QuestionInputKey, Entity<InputState>>,
    /// 提问输入框的事件订阅（请求结束或清理时随输入框一起移除）。
    question_input_subs: HashMap<QuestionInputKey, Subscription>,
    /// 提问到达后等待下一次渲染拿到窗口再聚焦卡片。
    question_focus_pending: bool,
    /// 当前是否有提问输入框聚焦（全局数字 / 方向键快捷键让位给输入）。
    question_input_focused: bool,
    /// 窗口是否在前台：只用于完成通知等前台语义；动效不随失焦消失（否则切回重播 with_animation）。
    pub(super) window_active: bool,
    /// Kettu 风格首页：问候语、Chat/Workflow 切换与显隐状态机。
    pub(super) home: HomeState,
    /// 首页首条消息的输入框：占位文案为「描述一个任务...」，与对话区共用工程状态。
    pub(super) home_composer: Entity<TextareaState>,
    _home_composer_subscription: Subscription,
    _activation_subscription: Subscription,
    /// 引擎级错误（启动失败等，不属于某个会话）。
    pub(super) engine_error: Option<String>,
    /// 已经发过历史请求的会话（渲染每帧都会问，去重靠它）。
    pub(super) history_requested: HashSet<String>,
    /// 各会话 Agent 自报的模型 / 模式候选（Composer 的胶囊菜单用）。
    pub(super) options: HashMap<String, SessionOptions>,
    /// 按 `agent_id` 缓存的 ACP 探测结果：发第一条消息前就有模型/模式可选项。
    pub(super) agent_options: HashMap<String, SessionOptions>,
    /// 正在探测的 Agent（下拉里显示「正在加载…」）。
    pub(super) probing_agents: HashSet<String>,
    /// 已经探测过的 Agent（成功或失败都算）。
    ///
    /// 渲染每帧都会问一次「要不要探测」，没有这个记录，一个起不来的 Agent 会
    /// 被每帧重新拉起一个子进程。用户显式点选时才重试。
    pub(super) probe_attempts: HashSet<String>,
    /// 后台探测出来的「真正能说话」的 Agent：用户没显式选过时用它。
    ///
    /// 只活在内存里：这次启动哪个 Agent 打通了，下次不一定，别把结论落盘。
    pub(super) auto_agent_id: Option<String>,
    /// 探测失败原因（下拉里显示原因与安装提示）。
    pub(super) agent_probe_errors: HashMap<String, String>,
    /// Agent 设置：默认选择、禁用列表、自定义 Agent（观察 AppState 后推给引擎）。
    pub(super) agents_settings: AgentSettings,
    _agents_subscription: Subscription,
    /// MCP 服务器配置（观察 AppState 后推给引擎，建会话时注入 ACP）。
    pub(super) mcp_servers: Vec<McpServerSettings>,
    _mcp_servers_subscription: Subscription,
    /// 顶栏右侧已隐藏的可选按钮（观察 AppState 后即时刷新顶栏）。
    header_tools_hidden: Vec<melody_core::WorkbenchHeaderTool>,
    _header_tools_subscription: Subscription,
    /// 当前会话下的委派卡片（key 是委托 id）。
    delegations: HashMap<String, DelegationCard>,
    /// 子会话 id → 委托 id，用于把引擎事件归并到卡片。
    pub(super) delegation_by_child: HashMap<String, String>,
    /// 打开过的子会话（不在侧栏快照里，`active_session` 需要回退到这里）。
    pub(super) child_sessions: HashMap<String, Session>,
    /// 已经读过委托表的主会话。
    pub(super) delegations_loaded: HashSet<String>,
    /// 沉底 Composer 的多行输入。
    pub(super) composer: Entity<TextareaState>,
    /// Composer 是否聚焦（聚焦时描边提亮）。
    pub(super) composer_focused: bool,
    composer_submit_on_enter: bool,
    /// `Enter` 在事件回调里拿不到窗口，先排队到下一次渲染再发送。
    pub(super) pending_send: bool,
    pending_restore_prompt: Option<String>,
    /// MCP 桥：Composer 工具胶囊与工具卡反查共用。
    pub(super) mcp_bridge: Option<Arc<McpBridge>>,
    /// 右侧 Harness 管理面板是否展开。
    pub(super) harness_open: bool,
    /// 右侧「导入会话」面板是否展开。
    pub(super) import_open: bool,
    /// 外部 Agent 会话扫描 / 导入状态。
    pub(super) import_state: ImportState,
    /// 内嵌的 Agent 管理页：与设置页共用同一份配置与安装状态。
    pub(super) harness_page: Entity<AgentsPage>,
    /// 权限/模式浮层是否展开（自定义浮层：向上展开、头部提示、右置勾选与数字快捷键）。
    pub(super) mode_menu_open: bool,
    /// 首页项目选择浮层是否展开（向上展开、带路径提示与「添加本地仓库」）。
    pub(super) workspace_menu_open: bool,
    /// 顶栏会话操作浮层（Kettu `SessionMoreMenu`）是否展开。
    header_menu_open: bool,
    /// 权限/模式浮层的键盘焦点句柄（打开后直接响应 1..9 / Esc / Shift+Tab）。
    mode_menu_focus: FocusHandle,
    /// Composer 模型浮层是否展开（自定义浮层：几十个模型要过滤 + 滚动）。
    pub(super) model_menu_open: bool,
    /// 模型浮层的过滤输入。
    pub(super) model_filter: Entity<InputState>,
    /// 模型列表的虚拟滚动状态（`uniform_list` 只构建可视区行，300+ 模型打开也不卡顿）。
    pub(super) model_menu_scroll: UniformListScrollHandle,
    /// 过滤输入订阅：输入变化要重绘候选列表。
    _model_filter_subscription: Subscription,
    /// 首页 Agent 下拉是否展开。
    pub(super) agent_menu_open: bool,
    /// 首页 Agent 下拉的搜索输入。
    pub(super) agent_filter: Entity<InputState>,
    /// Agent 列表滚动状态（过滤词变化后回到顶部）。
    pub(super) agent_menu_scroll: ScrollHandle,
    /// Agent 过滤输入订阅。
    _agent_filter_subscription: Subscription,
    /// Agent 下拉显隐过渡（有限入场 / 退场，reduce_motion 瞬切）。
    pub(super) agent_menu_presence: crate::motion::PresenceTransition,
    /// Agent 下拉每次打开的代次（列表项错峰入场按它换 id）。
    pub(super) agent_menu_seq: u64,
    /// 键盘 / 悬停选中的候选下标（基于过滤后的列表）。
    pub(super) agent_highlight: usize,
    /// `@` 上下文浮层：当前高亮项。
    pub(super) mention_highlight: usize,
    /// `@` 浮层是否可见。
    pub(super) mention_open: bool,
    /// 用户按 Esc 关闭时的查询串；查询变了才重新弹出。
    pub(super) mention_suppressed: Option<String>,
    /// 当前工作区文件索引缓存（按工作区根目录失效）。
    mention_files: Option<(PathBuf, Vec<MentionFile>)>,
    /// 已附加到本条消息的文件芯片。
    pub(super) attached_files: Vec<AttachedFile>,
    /// 已附加到本条消息的图片（发送时转 `PromptPart::Image`）。
    pub(super) attached_images: Vec<AttachedImage>,
    /// `@` 工作区文件扫描是否在后台进行（按根目录去重）。
    pub(super) mention_scan: Option<PathBuf>,
    /// `@` 浮层里按下的 Enter：等下一次渲染拿到窗口再替换输入框内容。
    pub(super) pending_mention_accept: bool,
    /// 斜杠命令浮层：当前高亮项。
    pub(super) slash_highlight: usize,
    /// 斜杠命令浮层是否可见。
    pub(super) slash_open: bool,
    /// 用户按 Esc 关闭时的查询串；查询变了才重新弹出。
    pub(super) slash_suppressed: Option<String>,
    /// 斜杠命令浮层里按下的 Enter：等下一次渲染拿到窗口再替换输入框内容。
    pub(super) pending_slash_accept: bool,
    _composer_subscription: Subscription,
    /// 会话内查找条是否打开（关闭后渐出期间仍由 `find_presence` 挂载）。
    pub(super) find_open: bool,
    /// 查找输入框。
    pub(super) find_input: Entity<InputState>,
    _find_subscription: Subscription,
    /// 当前查询的实时命中（从对话流正文重算，不落库）。
    pub(super) find_results: FindResults,
    /// 当前激活命中的全局下标（`find_results.matches` 下标）。
    pub(super) find_cursor: Option<usize>,
    /// 查找条显隐过渡（有限入场 / 退场动画，reduce_motion 瞬切）。
    find_presence: crate::motion::PresenceTransition,
    /// 上次计算命中的快照签名（会话、查询、块数、正文总字节），避免每帧重算。
    find_signature: Option<(String, String, usize, usize)>,
    /// 右栏上下文面板状态。
    pub(super) context_panel: ContextPanel,
    /// 右栏是否展开（持久化在 `WorkbenchSettings`）。
    pub(super) context_panel_open: bool,
    /// 右栏悬浮看板开合滑移动效状态机（对齐 Kettu `floating-board-glide.ts`）。
    pub(super) context_panel_glide: crate::motion::FloatingBoardGlide,
    /// 右栏宽度拖拽起点（指针横坐标，起始宽度）。
    pub(super) context_panel_drag_origin: Option<(f32, f32)>,
    /// 排队消息：会话运行中按 Enter 不再丢弃，队首在本轮结束后自动发送。
    pub(super) queued: HashMap<String, VecDeque<QueuedPrompt>>,
    /// 排队消息的自增 id（排队卡片动画 id 与删除按钮共用它）。
    queue_seq: u64,
    /// 队列被暂停的会话（Kettu `queuePaused`）：Stop 或回合出错后不自动开下一轮，
    /// 等用户点「继续发送」；正常回合结束（Status Idle）才自动发送队首。
    queued_paused: HashSet<String>,
    /// 队列已从库恢复 / 已写回过库的会话（渲染每帧会调 `load_active_history`，
    /// 靠它保证每个会话只读一次库）。
    queued_loaded: HashSet<String>,
    /// 从库恢复了未暂停队列、等历史加载完成后再派发的会话。
    ///
    /// 只有历史回填到对话流之后才派发，否则 `History` 事件会用库里的旧历史
    /// 覆盖掉刚发出去的用户消息；暂停的队列永远不会进这个集合。
    queued_dispatch_pending: HashSet<String>,
    /// 正在等待 `SteerOutcome` 的排队消息：会话 id → 排队消息 id。
    ///
    /// 同一会话一次只允许一条在途引导，避免没有请求 id 的结果无法对应。
    pub(super) pending_steer: HashMap<String, u64>,
    /// 正在等待 `ForkOutcome` 的会话（原生分叉进行中，按钮禁用）。
    pub(super) pending_fork: HashSet<String>,
    /// 测试用：记录 [`Self::send_engine`] 发出的命令，便于断言按钮真的下发了引擎命令。
    #[cfg(test)]
    pub(super) sent_commands: Vec<EngineCmd>,
    /// 权限/模式浮层的显隐状态机：关闭时先渐出再卸载。
    mode_menu_presence: crate::motion::PresenceTransition,
    /// 首页项目选择浮层的显隐状态机：关闭时先渐出再卸载。
    pub(super) workspace_menu_presence: crate::motion::PresenceTransition,
    /// 顶栏会话操作浮层的显隐状态机：关闭时先渐出再卸载。
    header_menu_presence: crate::motion::PresenceTransition,
    /// 模型浮层的显隐状态机：关闭时先渐出再卸载（Kettu A9 关闭 260ms）。
    model_menu_presence: crate::motion::PresenceTransition,
    /// 模型列表过滤与图标解析缓存：开关动画每帧直接复用 `Rc`，零重复扫描。
    model_menu_cache: Option<ModelMenuCache>,
    /// 当前工作流运行（顺序执行状态机）；同一时间只跑一条。
    pub(super) workflow_run: Option<WorkflowRunner>,
    /// 会话行悬停工具（重命名 / 删除）的渐显状态机，按会话 id 分开。
    session_tools_hover: HashMap<String, crate::motion::InterruptibleTransition>,
    /// 行尾「更多」菜单打开的会话 id。
    ///
    /// 菜单弹层锚在行外，指针移向菜单项时行收到 hover(false)；期间必须保持
    /// 工具挂载且不降不透明度，否则工具被卸载时 keyed 菜单状态一并丢弃，
    /// 下拉会当场关闭。
    session_menu_open: Option<String>,
    /// 指针当前悬停的会话 id（菜单关闭时据此决定工具是否瞬隐）。
    session_hovered: Option<String>,
    /// 顶栏「在新 Worktree 中新建会话」等待创建结果的目录。
    ///
    /// 只在 `GitOutcome::Worktrees` 到达且目录已真实存在时才开会话，
    /// 避免把先到的 `ListWorktrees` 响应误当成创建完成。
    pending_worktree: Option<PathBuf>,
    /// 紧凑窗格：分屏次窗格隐藏侧栏，不接管全局引擎命令与窗口焦点。
    compact: bool,
    /// 主窗格分屏按钮的选中态（由壳层同步）。
    split_open: bool,
    /// 主窗格顶栏的分屏开关回调。
    split_toggle: Option<SplitToggleHandler>,
    /// 紧凑窗格顶栏的关闭分屏回调。
    split_close: Option<SplitToggleHandler>,
    /// 侧栏新建/切换会话时通知壳层切回工作台路由。
    on_activate: Option<ActivateHandler>,
    /// Swarm 协作消息板状态。
    swarm_ui: swarm_pane::SwarmUiState,
    /// 独立 Side Chat 浮窗状态。
    side_chat_ui: side_chat::SideChatUiState,
    /// 对话流里刚选中的消息文本，等待用户点「引用到输入框」。
    pending_quote_selection: Option<PendingQuoteSelection>,
    /// 消息块左键按下时记录的位置与角色，供对话流容器确认起点。
    selection_press: Option<SelectionPress>,
    /// 对话流里进行中的左键拖动：用于推断选区来源角色与是否跨角色。
    selection_drag: Option<SelectionDrag>,
    /// 待发送的引用芯片（会话 id, 芯片）；发送成功后清空。
    composer_quote: Option<(String, QuoteChip)>,
    /// 「打开外部链接？」确认框状态：确认前链接不会打开。
    link_confirm: Option<LinkConfirmState>,
    /// TextView 链接点击队列：`on_link_click` 回调要求 `Send + Sync`，不能直接
    /// 持有实体弱引用，先入队再由下一次渲染消费成确认框。
    link_clicks: Arc<Mutex<Vec<(String, String)>>>,
    /// 会话大纲面板是否展开（收起后保留「大纲」胶囊，可再次展开）。
    outline_open: bool,
    /// 大纲正文的显隐过渡（有限淡入 / 上滑，reduce_motion 瞬切）。
    outline_presence: crate::motion::PresenceTransition,
    /// 大纲当前激活条目下标（按方位滚动位置计算，点击跳转后即时更新）。
    pub(super) outline_active: usize,
    /// 大纲窄轨鱼眼展开进度（悬停时 0 → 1，对齐 Kettu `outline.css` `--duration-lg`）。
    outline_hover_progress: crate::motion::InterruptibleTransition,
    /// 每条大纲刻线的独立宽度插值（对齐 Kettu `outline.css` `--duration-base` `ease-out-quint`）。
    outline_dash_widths: Vec<crate::motion::InterruptibleTransition>,
    /// 大纲窄轨当前指针悬停的刻线下标。
    outline_hovered: Option<usize>,
    /// 大纲悬停浮层卡是否已展开（对齐 Kettu `message-outline.tsx`：停留 150ms 自动弹出，离开 220ms 收起）。
    outline_hover_card_open: bool,
    /// 大纲悬停浮层卡显隐过渡（150ms 淡入/淡出，reduce_motion 瞬切）。
    outline_hover_card_presence: crate::motion::PresenceTransition,
    /// 大纲悬停列表滚动句柄（跟随窄轨刻线自动滚动）。
    outline_hover_scroll: ScrollHandle,
    /// 大纲悬停列表当前平滑跟随滚动动画。
    outline_hover_scroll_anim: Option<HoverScrollAnim>,
    /// 大纲悬停列表上次对齐的目标下标（区分初次打开与连续跟移）。
    outline_hover_last_synced: Option<usize>,
    /// 大纲悬停列表滑行高亮条的纵向位置（对齐 Kettu `GlideHighlight`）。
    outline_hover_hl_y: crate::motion::InterruptibleTransition,
    /// 大纲悬停列表当前是否由指针在列表行内直接悬停（列表内悬停不抢滚动条）。
    outline_hover_from_list: bool,
    /// 指针是否位于大纲窄轨上。
    outline_on_rail: bool,
    /// 指针是否位于大纲悬停浮层卡上。
    outline_on_card: bool,
    /// 大纲悬停延时开/关计时器代次（新事件立即作废旧计时器）。
    outline_hover_timer_seq: u64,
    /// 点击大纲条目后的主对话区平滑滚动动画。
    jump_scroll: Option<SmoothScrollAnim>,
    /// 首帧布局尚未就绪时已请求过一帧，避免反复调度动画帧。
    outline_pending_layout: bool,
    /// 发送键长按状态机（450ms 打开「立即发送 / 排队」菜单）。
    send_hold: HoldState,
    /// 长按计时器代次：松手、取消或再次按下都会让旧计时器失效。
    send_hold_seq: u64,
    /// 发送菜单的锚点来源（最后一次按下的发送键）。
    send_menu_origin: Option<SendOrigin>,
    /// 发送菜单归属的会话 id：切会话后残余菜单不得误发消息。
    send_menu_session: Option<String>,
    /// 发送菜单的显隐过渡（有限淡入 / 上滑，reduce_motion 瞬切）。
    send_menu_presence: crate::motion::PresenceTransition,
    /// 菜单打开时再次按发送键：这一次点击只用来收起菜单，不得发送。
    send_click_suppressed: bool,
    /// 发送键当前是否悬停：只有真正的悬停离开才取消阈值前的长按计时。
    send_button_hovered: bool,
    /// 项目行悬停卡状态（由壳层根覆盖层渲染）。
    pub(crate) workspace_hover: Entity<WorkspaceHoverCard>,
    /// 长代码块（>20 行）的逐块展开/折叠覆写（key = (session, block, hash)）。
    expanded_long_codes: HashSet<(String, usize, u64)>,
    /// 公开网页链接预览缓存（`None` 表示已尝试抓取但失败/被安全策略拦截）。
    link_previews: HashMap<String, Option<link_preview::LinkPreview>>,
    /// 正在后台抓取的网页链接集合（避免重复请求）。
    link_preview_inflight: HashSet<String>,
    /// 回合结束后由轻量模型生成的「下一条消息建议」（按会话 id 缓存）。
    prompt_suggestion: HashMap<String, String>,
    /// 正在请求「下一条消息建议」的会话集合。
    prompt_suggestion_inflight: HashSet<String>,
    /// 思考过程自动译文缓存（key = (session, block)）。
    thinking_translations: HashMap<(String, usize), String>,
    /// 正在翻译思考过程的 `(session, block)` 集合。
    thinking_translation_inflight: HashSet<(String, usize)>,
    /// 由壳层 `vendor_quotas` 同步的全部配额摘要（按当前会话 Agent/模型匹配后显示）。
    vendor_quota_summaries: Vec<light_model::QuotaChipSummary>,
}

/// 提问输入框的键：会话 + 请求 id + 题号。
///
/// 反向请求 id 由各 Agent 进程各自分配，两个并发会话很容易撞号；只按
/// `(RpcId, step)` 建键会让两个会话共用同一个输入框实体、互相覆盖文本。
type QuestionInputKey = (String, RpcId, usize);

/// 一段刚选中的消息文本（带来源会话与角色）。
struct PendingQuoteSelection {
    session_id: String,
    role: MessageRole,
    text: String,
}

/// 消息块上按下左键时记录的位置与角色；对话流容器在同一个按下事件里
/// 确认位置一致后收成 [`SelectionDrag`]。
#[derive(Clone)]
struct SelectionPress {
    session_id: String,
    role: MessageRole,
    position: Point<Pixels>,
}

/// 一次在对话流里的左键拖动：按起始与经过的消息块推出来源角色。
struct SelectionDrag {
    session_id: String,
    /// 起始块（或从空白处起拖后进入的第一个消息块）的角色。
    first_role: Option<MessageRole>,
    seen_user: bool,
    seen_assistant: bool,
}

impl SelectionDrag {
    fn new(session_id: &str) -> Self {
        Self {
            session_id: session_id.to_string(),
            first_role: None,
            seen_user: false,
            seen_assistant: false,
        }
    }

    fn note_role(&mut self, role: MessageRole) {
        match role {
            MessageRole::User => {
                self.seen_user = true;
                if self.first_role.is_none() {
                    self.first_role = Some(MessageRole::User);
                }
            }
            MessageRole::Assistant => {
                self.seen_assistant = true;
                if self.first_role.is_none() {
                    self.first_role = Some(MessageRole::Assistant);
                }
            }
            MessageRole::Conversation => {}
        }
    }

    /// 选区同时跨用户与助手时标为中性「对话」，否则取唯一角色。
    fn resolved_role(&self) -> MessageRole {
        match (self.seen_user, self.seen_assistant) {
            (true, true) => MessageRole::Conversation,
            (true, false) => MessageRole::User,
            (false, true) => MessageRole::Assistant,
            (false, false) => self.first_role.unwrap_or(MessageRole::Conversation),
        }
    }
}

/// 撤销窗口内待删除的会话快照（行已隐藏，库里暂留）。
struct PendingDelete {
    /// 会话标题（撤销提示条文案用）。
    title: String,
    /// 所属工作区（移除工作区时清掉对应待删记录）。
    workspace_id: String,
    /// 删除时刻（计算退出动画）。
    deleted_at: Instant,
    /// 本次删除的代次：撤销后同一会话再次删除时，旧定时器不会误删新记录。
    token: u64,
}

/// 撤销窗口内刚归档的会话快照（库已写 `archived_at`，行先播退出动画）。
struct PendingArchive {
    /// 会话快照（退出动画渲染用）。
    session: Session,
    /// 所属工作区（卸载工作区时清掉对应归档提示）。
    workspace_id: String,
    /// 会话标题（撤销提示条文案用）。
    title: String,
    /// 归档时刻（计算退出动画与提示条新旧顺序）。
    archived_at: Instant,
    /// 本次归档的代次：撤销后再次归档时，旧定时器不会收起新提示。
    token: u64,
}

/// 一条排队消息：文本 + 发送时一起带走的附件芯片。
#[derive(Clone)]
pub(super) struct QueuedPrompt {
    /// 自增 id（同一条消息在不同帧里保持同一个动画 id）。
    pub(super) id: u64,
    /// 消息正文（已 trim）。
    pub(super) text: String,
    /// 入队时摘下来的文件芯片。
    pub(super) files: Vec<AttachedFile>,
    /// 入队时摘下来的图片芯片。
    pub(super) images: Vec<AttachedImage>,
}

/// 把文件附件编码成落库 JSON；空列表返回 `None`（列留空）。
fn encode_queued_files(files: &[AttachedFile]) -> Option<String> {
    if files.is_empty() {
        return None;
    }
    let items: Vec<serde_json::Value> = files
        .iter()
        .map(|file| {
            serde_json::json!({
                "relative": file.relative.as_str(),
                "uri": file.uri.as_str(),
                "mime": file.mime.as_deref(),
            })
        })
        .collect();
    serde_json::to_string(&items).ok()
}

/// 从落库 JSON 还原文件附件；坏数据逐条跳过，不让整队恢复失败。
fn decode_queued_files(raw: Option<&str>) -> Vec<AttachedFile> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter_map(|item| {
            let relative = item.get("relative")?.as_str()?.to_string();
            let uri = item.get("uri")?.as_str()?.to_string();
            let mime = item
                .get("mime")
                .and_then(|value| value.as_str())
                .map(str::to_string);
            Some(AttachedFile {
                relative,
                uri,
                mime,
            })
        })
        .collect()
}

/// 把图片附件编码成落库 JSON（图片字节走 base64，与发送路径同一套编码）。
fn encode_queued_images(images: &[AttachedImage]) -> Option<String> {
    if images.is_empty() {
        return None;
    }
    let items: Vec<serde_json::Value> = images
        .iter()
        .map(|image| {
            serde_json::json!({
                "name": image.name.as_str(),
                "mime": image.mime.as_str(),
                "data_base64": attachments::base64(&image.data),
            })
        })
        .collect();
    serde_json::to_string(&items).ok()
}

/// 从落库 JSON 还原图片附件；坏数据逐条跳过。
fn decode_queued_images(raw: Option<&str>) -> Vec<AttachedImage> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter_map(|item| {
            let name = item.get("name")?.as_str()?.to_string();
            let mime = item.get("mime")?.as_str()?.to_string();
            let data = decode_base64(item.get("data_base64")?.as_str()?)?;
            Some(AttachedImage { name, mime, data })
        })
        .collect()
}

/// 标准 base64 解码（与 [`attachments::base64`] 互逆）；非法字符或坏长度返回 `None`。
fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for byte in input.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\n' | b'\r' | b' ' => continue,
            _ => return None,
        } as u32;
        buffer = (buffer << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// 排队消息卡片一行的展示数据（渲染时不再借用队列本身）。
struct QueuedRow {
    id: u64,
    text: String,
    attachments: usize,
}

/// 一张委派卡片（子会话聊天记录不在这里）。
struct DelegationCard {
    delegation: Delegation,
}

/// `@` 检索到的一个工作区文件。
#[derive(Clone, Debug)]
pub(super) struct MentionFile {
    relative: String,
    absolute: PathBuf,
    mime: Option<String>,
}

/// 随消息发送的 `@` 文件。
#[derive(Clone, Debug)]
pub(super) struct AttachedFile {
    pub(super) relative: String,
    pub(super) uri: String,
    pub(super) mime: Option<String>,
}

#[derive(Clone)]
pub(super) enum MentionCandidate {
    File(MentionFile),
    Tool(ExposedTool),
}

impl WorkbenchView {
    /// 首页草稿与对话区共用一套输入、@、斜杠、Enter / ⌘Enter 发送逻辑。
    pub(super) fn on_composer_event(&mut self, event: &InputEvent, cx: &mut Context<Self>) {
        match event {
            InputEvent::PressEnter { secondary, shift } => {
                // `@` / `/` 浮层打开时 Enter 先选中候选项，不发送。
                if !*shift && !*secondary && self.slash_open {
                    self.pending_slash_accept = true;
                    cx.notify();
                    return;
                }
                if !*shift && !*secondary && self.mention_open {
                    self.pending_mention_accept = true;
                    cx.notify();
                    return;
                }
                let should_send = match self.app_state.read(cx).chat_settings().send_key {
                    SendKey::Enter => !*shift,
                    SendKey::ModEnter => *secondary,
                };
                if should_send {
                    self.pending_send = true;
                    cx.notify();
                }
            }
            InputEvent::Change => {
                self.refresh_mention_state(cx);
                self.refresh_slash_state(cx);
                cx.notify();
            }
            InputEvent::Focus => {
                self.composer_focused = true;
                cx.notify();
            }
            InputEvent::Blur => {
                self.composer_focused = false;
                cx.notify();
            }
        }
    }

    /// 首页输入框的事件：在共用逻辑之前先记一次「重新获得焦点」。
    ///
    /// 焦点提示脉冲（Kettu A4 `kettu-composer-attention`）只在真正的 Focus 事件上
    /// 推进代次，普通重绘（输入、探测结果到达）不会重播。
    pub(super) fn on_home_composer_event(&mut self, event: &InputEvent, cx: &mut Context<Self>) {
        if matches!(event, InputEvent::Focus) {
            self.home.pulse_focus();
        }
        self.on_composer_event(event, cx);
    }

    /// 查找输入框事件：输入变化实时重算命中，Enter / Shift+Enter 步进。
    fn on_find_input_event(&mut self, event: &InputEvent, cx: &mut Context<Self>) {
        match event {
            InputEvent::Change if self.find_open => {
                self.sync_find_results(cx);
                cx.notify();
            }
            InputEvent::PressEnter { shift, .. } if self.find_open => {
                let direction = if *shift {
                    FindDirection::Previous
                } else {
                    FindDirection::Next
                };
                self.step_find(direction, cx);
            }
            _ => {}
        }
    }

    /// 当前会话是否有待回答的结构化提问。
    fn question_active(&self) -> bool {
        self.active_session.as_deref().is_some_and(|session| {
            self.chats
                .get(session)
                .is_some_and(|chat| chat.question_deck().is_some())
        })
    }

    /// 工作台根级按键捕获（捕获阶段先于输入框，焦点在 Composer 或查找框都生效）：
    /// `Cmd/Ctrl+F` 打开查找、`Cmd/Ctrl+G` / `Shift+Cmd/Ctrl+G` 步进、`Esc` 关闭。
    fn on_workbench_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let modifiers = event.keystroke.modifiers;
        // 待回答的提问卡优先接键盘：数字选项、←/→ 切题、Enter 前进 / 提交、
        // Esc 取消。焦点在 Composer 输入框内时让位给输入，仅拦截
        // Cmd/Ctrl+Enter（前进 / 提交），纯 Esc 仍归 Composer 处理；焦点在
        // 提问输入框内时仅拦截 Cmd/Ctrl+Enter 与纯 Esc（取消），其余组合键
        // （如 Cmd/Ctrl+←/→、Cmd/Ctrl+1）交还输入框处理。查找条打开时也让位。
        if self.question_active() && !self.home_view_active() && !self.find_open {
            let secondary = modifiers.secondary(cx);
            let plain = modifiers.number_of_modifiers() == 0;
            let secondary_enter =
                key == "enter" && secondary && modifiers.number_of_modifiers() == 1;
            let question_key = if self.composer_focused {
                secondary_enter
            } else if self.question_input_focused {
                secondary_enter || (key == "escape" && plain)
            } else {
                plain || secondary_enter
            };
            if question_key && self.handle_question_key(key, window, cx) {
                cx.stop_propagation();
                window.refresh();
                return;
            }
        }
        if key == "escape" && modifiers.number_of_modifiers() == 0 {
            if self.send_hold.is_menu_open() || self.send_hold.is_pressing() {
                self.cancel_send_menu(cx);
                cx.stop_propagation();
                return;
            }
            if self.link_confirm.is_some() {
                self.link_confirm = None;
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.pending_quote_selection.take().is_some() {
                TextSelection::clear(window, cx);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.find_open {
                // 查找条优先：打开查找后按一次 Esc 只关查找，保留 Composer 引用芯片。
                self.close_find(window, cx);
                cx.stop_propagation();
                return;
            }
            // 焦点在消息 TextView 或其他控件上时也保证 Esc 能清掉引用芯片；
            // 输入框里的命令浮层开着时让 `handle_composer_key` 先关浮层。
            if !(self.slash_open || self.mention_open) {
                let session = self.active_session.clone();
                if session
                    .as_deref()
                    .is_some_and(|session| self.clear_composer_quote(session))
                {
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
            }
            return;
        }
        if key == "f" && modifiers.secondary(cx) && modifiers.number_of_modifiers() == 1 {
            if self.open_find(window, cx) {
                cx.stop_propagation();
            }
            return;
        }
        if key == "g"
            && self.find_open
            && modifiers.secondary(cx)
            && (modifiers.number_of_modifiers() == 1
                || (modifiers.shift && modifiers.number_of_modifiers() == 2))
        {
            let direction = if modifiers.shift {
                FindDirection::Previous
            } else {
                FindDirection::Next
            };
            self.step_find(direction, cx);
            cx.stop_propagation();
        }
    }

    /// 在对话路由上打开查找条；已打开时聚焦输入框并全选现有查询。
    ///
    /// 返回 `false` 表示当前不在对话路由（首页 / 没有活动会话）。
    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.active_session.is_none() || self.home_view_active() {
            return false;
        }
        if !self.find_open {
            // 清空输入后再置打开态：Change 回调此时不会触发重算。
            self.find_input
                .update(cx, |state, cx| state.set_value(String::new(), window, cx));
            self.find_open = true;
            self.find_results = FindResults::default();
            self.find_cursor = None;
            self.find_signature = None;
        }
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        self.find_presence
            .set_open(true, Instant::now(), reduce_motion);
        let handle = self.find_input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.find_input
            .update(cx, |state, cx| state.select_all(window, cx));
        self.sync_find_results(cx);
        cx.notify();
        true
    }

    /// 关闭查找条：清空查询与命中，焦点还给 Composer。
    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.find_open {
            return;
        }
        self.reset_find_state(cx);
        self.find_input
            .update(cx, |state, cx| state.set_value(String::new(), window, cx));
        let composer = self.composer.read(cx).focus_handle(cx);
        window.focus(&composer, cx);
        cx.notify();
    }

    /// 立刻收起查找状态（会话切换 / 回到首页时用，不需要窗口）。
    fn reset_find_state(&mut self, cx: &mut Context<Self>) {
        if !self.find_open {
            return;
        }
        self.find_open = false;
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        self.find_presence
            .set_open(false, Instant::now(), reduce_motion);
        self.find_results = FindResults::default();
        self.find_cursor = None;
        self.find_signature = None;
    }

    /// 根据当前查询与对话流重算命中；会话 / 查询 / 正文变化时才重算。
    fn sync_find_results(&mut self, cx: &mut Context<Self>) {
        if !self.find_open {
            if !self.find_results.is_empty()
                || self.find_cursor.is_some()
                || self.find_signature.is_some()
            {
                self.find_results = FindResults::default();
                self.find_cursor = None;
                self.find_signature = None;
            }
            return;
        }
        let Some(session_id) = self.active_session.clone() else {
            self.find_results = FindResults::default();
            self.find_cursor = None;
            self.find_signature = None;
            return;
        };
        let query = self.find_input.read(cx).value().trim().to_string();
        let (block_count, text_bytes) = self
            .chats
            .get(&session_id)
            .map(|chat| {
                let bytes = chat
                    .blocks
                    .iter()
                    .map(|block| match block {
                        Block::User { text, .. } => text.len(),
                        Block::Assistant(assistant) => assistant.text.len(),
                        _ => 0,
                    })
                    .sum();
                (chat.blocks.len(), bytes)
            })
            .unwrap_or((0, 0));
        let signature = (session_id.clone(), query.clone(), block_count, text_bytes);
        if self.find_signature.as_ref() == Some(&signature) {
            return;
        }
        let query_changed = self.find_results.query != query;
        let blocks = self
            .chats
            .get(&session_id)
            .map(|chat| chat.blocks.as_slice())
            .unwrap_or(&[]);
        let results = FindResults::compute(blocks, &query);
        self.find_cursor = if results.is_empty() {
            None
        } else if query_changed {
            Some(0)
        } else {
            Some(self.find_cursor.unwrap_or(0).min(results.total() - 1))
        };
        self.find_results = results;
        self.find_signature = Some(signature);
        if query_changed {
            self.scroll_to_find_cursor();
        }
    }

    /// 步进当前命中并把它所属的块滚进视野。
    fn step_find(&mut self, direction: FindDirection, cx: &mut Context<Self>) {
        if !self.find_open {
            return;
        }
        self.sync_find_results(cx);
        let total = self.find_results.total();
        self.find_cursor = find::step_cursor(total, self.find_cursor, direction);
        self.scroll_to_find_cursor();
        cx.notify();
    }

    /// 把当前命中所在的对话块滚进视野（并暂停自动贴底，避免下一帧被拉回底部）。
    fn scroll_to_find_cursor(&mut self) {
        let Some(session_id) = self.active_session.clone() else {
            return;
        };
        let Some(block) = self.find_results.cursor_block(self.find_cursor) else {
            return;
        };
        if let Some(chat) = self.chats.get_mut(&session_id) {
            chat.stick = false;
            chat.scroll.scroll_to_item(block);
        }
    }

    /// 查找条：紧贴 Composer 上方，含查询输入、真实计数、上一项 / 下一项 / 关闭。
    fn render_find_bar(
        &self,
        weak: &WeakEntity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let now = Instant::now();
        if !self.find_presence.is_mounted(now) {
            return None;
        }
        if self.find_presence.is_running(now) {
            window.request_animation_frame();
        }
        let progress = self.find_presence.progress(now);
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let danger = theme.danger;
        let count_text = if self.find_open {
            self.find_results.count_label(self.find_cursor)
        } else {
            String::new()
        };
        let has_matches = self.find_open && !self.find_results.is_empty();
        let count_color =
            if !count_text.is_empty() && !has_matches && !self.find_results.query.is_empty() {
                danger
            } else {
                muted
            };

        let prev = {
            let weak = weak.clone();
            probe(
                Button::new("wb-find-prev")
                    .ghost()
                    .xsmall()
                    .disabled(!has_matches)
                    .tooltip("上一项 Shift+Enter")
                    .icon(Icon::new(IconName::ArrowUp).with_size(px(12.)))
                    .on_click(move |_, _, cx| {
                        let _ =
                            weak.update(cx, |view, cx| view.step_find(FindDirection::Previous, cx));
                    }),
                "wb-find-prev",
            )
        };
        let next = {
            let weak = weak.clone();
            probe(
                Button::new("wb-find-next")
                    .ghost()
                    .xsmall()
                    .disabled(!has_matches)
                    .tooltip("下一项 Enter")
                    .icon(Icon::new(IconName::ArrowDown).with_size(px(12.)))
                    .on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |view, cx| view.step_find(FindDirection::Next, cx));
                    }),
                "wb-find-next",
            )
        };
        let close = {
            let weak = weak.clone();
            probe(
                Button::new("wb-find-close")
                    .ghost()
                    .xsmall()
                    .tooltip("关闭 Esc")
                    .icon(Icon::new(IconName::X).with_size(px(12.)))
                    .on_click(move |_, window, cx| {
                        let _ = weak.update(cx, |view, cx| view.close_find(window, cx));
                    }),
                "wb-find-close",
            )
        };
        let input = Input::new(&self.find_input)
            .small()
            .w_full()
            .into_any_element();
        let is_dark = theme.mode.is_dark();
        let card_bg: Hsla = if is_dark {
            gpui::rgb(0x1c1c1f).into()
        } else {
            theme.background
        };
        let bar = h_flex()
            .w_full()
            .flex_shrink_0()
            .px(px(18.))
            .pb(px(6.))
            .child(probe(
                h_flex()
                    .id("wb-find-bar")
                    .w_full()
                    .h(px(36.))
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(border.alpha(0.65))
                    .bg(card_bg)
                    .shadow(vec![
                        box_shadow(px(0.), px(4.), px(14.), px(0.), black().opacity(0.08)),
                        box_shadow(px(0.), px(1.), px(3.), px(0.), black().opacity(0.04)),
                    ])
                    .child(
                        Icon::new(IconName::Search)
                            .with_size(px(13.))
                            .text_color(muted),
                    )
                    .child(div().flex_1().min_w_0().child(input))
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(theme.mono_font_family.clone())
                            .text_size(px(11.5))
                            .text_color(count_color)
                            .child(count_text),
                    )
                    .child(prev)
                    .child(next)
                    .child(close),
                "wb-find-bar",
            ))
            .into_any_element();
        if progress >= 0.999 {
            Some(bar)
        } else {
            Some(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .opacity(crate::motion::presence_opacity(progress))
                    .relative()
                    .top(px(4.0 * (1.0 - progress)))
                    .child(bar)
                    .into_any_element(),
            )
        }
    }

    /// 把一个会话导出成 Markdown 文件：读取真实存储历史 + 对话流实时块，
    /// 写到 Downloads（回退配置目录 `exports/`），结果通过应用内 Toast 报告。
    pub(super) fn export_session_markdown(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.session_by_id(session_id).cloned() else {
            export::notify_error(window, cx, "找不到要导出的会话");
            return;
        };
        let config_root = self.app_state.read(cx).config_root();
        let stored = match export::load_stored_messages(&config_root, &session.id) {
            Ok(messages) => messages,
            Err(error) => {
                export::notify_error(window, cx, &error);
                return;
            }
        };
        let identity_model = if self.active_session.as_deref() == Some(session.id.as_str()) {
            self.app_state.read(cx).workbench().composer_model.clone()
        } else {
            None
        };
        let model_id = session
            .model
            .clone()
            .filter(|model| !model.trim().is_empty())
            .or_else(|| identity_model.filter(|model| !model.trim().is_empty()));
        let model = model_id.map(|id| {
            self.options
                .get(&session.id)
                .and_then(|options| options.models.iter().find(|choice| choice.id == id))
                .map(|choice| choice.name.clone())
                .unwrap_or(id)
        });
        let agent = self
            .agents
            .iter()
            .find(|agent| agent.id == session.agent_id)
            .map(|agent| agent.name.clone())
            .unwrap_or_else(|| session.agent_id.clone());
        let project = self
            .nodes
            .iter()
            .find(|node| node.workspace.id == session.workspace_id)
            .map(|node| node.workspace.root_path.clone());
        let blocks = self
            .chats
            .get(&session.id)
            .map(|chat| chat.blocks.as_slice())
            .unwrap_or(&[]);
        let now = export::now_ms();
        let markdown = export::conversation_markdown(
            &export::ExportMeta {
                title: &session.title,
                agent: &agent,
                model: model.as_deref(),
                project: project.as_deref(),
                exported_at_ms: now,
            },
            &stored,
            blocks,
        );
        export::export_to_file(&config_root, &session.title, &markdown, now, window, cx);
    }

    /// 当前空会话的首条消息走首页输入框，已有对话走贴底 Composer。
    pub(super) fn composer_state(&self, _cx: &App) -> Entity<TextareaState> {
        let home = self
            .active_session
            .as_deref()
            .is_some_and(|id| self.is_new_conversation(id));
        if home {
            self.home_composer.clone()
        } else {
            self.composer.clone()
        }
    }

    /// 构造工作台：打开 SQLite、恢复上次选中项，并按需接入启动参数里的仓库。
    pub fn new(
        app_state: Entity<AppState>,
        mcp_bridge: Option<Arc<McpBridge>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(app_state, mcp_bridge, window, cx, false)
    }

    /// 构造分屏里的紧凑工作台：隐藏侧栏、不接管全局引擎命令与窗口焦点，
    /// 拥有独立的会话 / 引擎 / 终端状态。
    pub fn new_compact(
        app_state: Entity<AppState>,
        mcp_bridge: Option<Arc<McpBridge>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(app_state, mcp_bridge, window, cx, true)
    }

    fn build(
        app_state: Entity<AppState>,
        mcp_bridge: Option<Arc<McpBridge>>,
        window: &mut Window,
        cx: &mut Context<Self>,
        compact: bool,
    ) -> Self {
        let (config_root, settings, agents_settings, mcp_servers) = {
            let state = app_state.read(cx);
            (
                state.config_root(),
                state.workbench().clone(),
                state.agents_settings(),
                state.config_snapshot().mcp_servers,
            )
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
        let submit_on_enter = app_state.read(cx).chat_settings().send_key == SendKey::Enter;
        let composer_placeholder = if submit_on_enter {
            "给 Agent 一条指令，Enter 发送，Shift+Enter 换行"
        } else {
            "给 Agent 一条指令，⌘Enter 发送，Enter 换行"
        };
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(composer_placeholder)
                .submit_on_enter(submit_on_enter)
        });
        let home_composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("描述一个任务...")
                .submit_on_enter(submit_on_enter)
        });
        let composer_subscription = cx.subscribe(&composer, |this, _, event: &InputEvent, cx| {
            this.on_composer_event(event, cx);
        });
        let home_composer_subscription =
            cx.subscribe(&home_composer, |this, _, event: &InputEvent, cx| {
                this.on_home_composer_event(event, cx);
            });
        let find_input = cx.new(|cx| InputState::new(window, cx).placeholder("在对话中查找"));
        let find_subscription = cx.subscribe(&find_input, |this, _, event: &InputEvent, cx| {
            this.on_find_input_event(event, cx);
        });
        let engine = Rc::new(RefCell::new(None));
        if store.is_some() {
            let mut engine_config =
                EngineConfig::new(workbench_db_path(&config_root), config_root.clone())
                    .with_agents(agent_presets(&agents_settings))
                    .with_mcp_servers(mcp_server_configs(&mcp_servers));
            if let Some(bridge) = &mcp_bridge {
                engine_config = engine_config.with_mcp_bridge(Arc::clone(bridge));
            }
            let handle = EngineRuntime::start(engine_config).into_handle();
            handle.send(EngineCmd::ListAgents);
            handle.send(EngineCmd::CheckAgentUpdates);
            if !compact {
                let commands = handle.command_sender();
                app_state.update(cx, |state, _| {
                    state.set_engine_commands(Arc::new(move |command| {
                        let _ = commands.send(command);
                    }));
                });
            }
            *engine.borrow_mut() = Some(handle);
        }
        let focus_handle = cx.focus_handle();
        let question_focus = cx.focus_handle();
        if !compact {
            window.focus(&focus_handle, cx);
        }
        let window_active = window.is_window_active();
        let activation_subscription = cx.observe_window_activation(window, |this, window, cx| {
            this.window_active = window.is_window_active();
            cx.notify();
        });
        let model_filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("按名称或 ID 过滤模型"));
        let model_filter_subscription =
            cx.subscribe(&model_filter, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    // 过滤条件变了：回到列表顶部，别让用户停在旧位置。
                    this.model_menu_scroll
                        .scroll_to_item(0, ScrollStrategy::Top);
                    cx.notify();
                }
            });
        let agent_filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("按名称或 ID 搜索 Agent"));
        let agent_filter_subscription =
            cx.subscribe(&agent_filter, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.agent_menu_scroll.set_offset(point(px(0.), px(0.)));
                    this.agent_highlight = 0;
                    cx.notify();
                }
            });
        let agents_subscription = cx.observe(&app_state, |this, state, cx| {
            let next = state.read(cx).agents_settings();
            if next == this.agents_settings {
                return;
            }
            this.agents_settings = next;
            this.apply_agent_settings(cx);
        });
        let mcp_servers_subscription = cx.observe(&app_state, |this, state, cx| {
            let next = state.read(cx).config_snapshot().mcp_servers;
            if next == this.mcp_servers {
                return;
            }
            this.mcp_servers = next;
            this.apply_mcp_servers();
            cx.notify();
        });
        let header_tools_hidden = settings.header_tools_hidden.clone();
        let header_tools_subscription = cx.observe(&app_state, |this, state, cx| {
            let next = &state.read(cx).workbench().header_tools_hidden;
            if *next == this.header_tools_hidden {
                return;
            }
            this.header_tools_hidden = next.clone();
            cx.notify();
        });
        let context_panel = ContextPanel::new(window, cx);
        let harness_page = cx.new(|cx| AgentsPage::new(app_state.clone(), window, cx));
        let workspace_hover = cx.new(|_| WorkspaceHoverCard::default());
        let mut view = Self {
            app_state,
            store,
            nodes: Vec::new(),
            collapsed: BTreeSet::new(),
            workspace_folds: BTreeMap::new(),
            active_workspace: settings.active_workspace_id.clone(),
            active_session: settings.active_session_id.clone(),
            draft_session: None,
            terminal_drag_origin: None,
            terminals: Vec::new(),
            active_terminal: 0,
            terminal_tab_glide: crate::motion::InterruptibleTransition::new(
                0.0,
                crate::motion::DURATION_GLIDE,
            ),
            terminal_seq: 0,
            pump: None,
            renaming: None,
            rename_input,
            pending_deletes: HashMap::new(),
            pending_archives: HashMap::new(),
            archive_seq: 0,
            pinned_sessions: HashSet::new(),
            archived_sessions: Vec::new(),
            archived_expanded: false,
            returning_sessions: HashMap::new(),
            return_seq: 0,
            delete_seq: 0,
            focus_handle,
            _rename_subscription: rename_subscription,
            engine,
            engine_pump: None,
            engine_busy: Arc::new(AtomicBool::new(false)),
            agents: Vec::new(),
            agent_switch_seq: 0,
            previous_agent_id: None,
            statuses: HashMap::new(),
            chats: HashMap::new(),
            question_focus,
            question_inputs: HashMap::new(),
            question_input_subs: HashMap::new(),
            question_focus_pending: false,
            question_input_focused: false,
            window_active,
            home: HomeState::new(),
            home_composer,
            _home_composer_subscription: home_composer_subscription,
            _activation_subscription: activation_subscription,
            engine_error: None,
            history_requested: HashSet::new(),
            options: HashMap::new(),
            agent_options: HashMap::new(),
            probing_agents: HashSet::new(),
            probe_attempts: HashSet::new(),
            auto_agent_id: None,
            agent_probe_errors: HashMap::new(),
            agents_settings,
            _agents_subscription: agents_subscription,
            mcp_servers,
            _mcp_servers_subscription: mcp_servers_subscription,
            header_tools_hidden,
            _header_tools_subscription: header_tools_subscription,
            delegations: HashMap::new(),
            delegation_by_child: HashMap::new(),
            child_sessions: HashMap::new(),
            delegations_loaded: HashSet::new(),
            composer,
            composer_focused: false,
            composer_submit_on_enter: submit_on_enter,
            pending_send: false,
            pending_restore_prompt: None,
            mcp_bridge,
            harness_open: settings.harness_panel_open,
            import_open: false,
            import_state: ImportState::default(),
            harness_page,
            mode_menu_open: false,
            workspace_menu_open: false,
            header_menu_open: false,
            mode_menu_focus: cx.focus_handle(),
            model_menu_open: false,
            model_filter,
            model_menu_scroll: UniformListScrollHandle::new(),
            _model_filter_subscription: model_filter_subscription,
            agent_menu_open: false,
            agent_filter,
            agent_menu_scroll: ScrollHandle::new(),
            _agent_filter_subscription: agent_filter_subscription,
            agent_menu_presence: crate::motion::PresenceTransition::new(
                false,
                crate::motion::DURATION_STANDARD,
            ),
            agent_menu_seq: 0,
            agent_highlight: 0,
            mention_highlight: 0,
            mention_open: false,
            mention_suppressed: None,
            mention_files: None,
            attached_files: Vec::new(),
            attached_images: Vec::new(),
            mention_scan: None,
            pending_mention_accept: false,
            slash_highlight: 0,
            slash_open: false,
            slash_suppressed: None,
            pending_slash_accept: false,
            _composer_subscription: composer_subscription,
            find_open: false,
            find_input,
            _find_subscription: find_subscription,
            find_results: FindResults::default(),
            find_cursor: None,
            find_presence: crate::motion::PresenceTransition::new(
                false,
                crate::motion::DURATION_STANDARD,
            ),
            find_signature: None,
            context_panel,
            context_panel_open: settings.context_panel_open,
            context_panel_glide: crate::motion::FloatingBoardGlide::new(
                settings.context_panel_open,
            ),
            context_panel_drag_origin: None,
            queued: HashMap::new(),
            queue_seq: 0,
            queued_paused: HashSet::new(),
            queued_loaded: HashSet::new(),
            queued_dispatch_pending: HashSet::new(),
            pending_steer: HashMap::new(),
            pending_fork: HashSet::new(),
            #[cfg(test)]
            sent_commands: Vec::new(),
            mode_menu_presence: crate::motion::PresenceTransition::new(
                false,
                crate::motion::DURATION_STANDARD,
            ),
            workspace_menu_presence: crate::motion::PresenceTransition::new(
                false,
                crate::motion::DURATION_STANDARD,
            ),
            header_menu_presence: crate::motion::PresenceTransition::new(
                false,
                crate::motion::DURATION_STANDARD,
            ),
            model_menu_presence: crate::motion::PresenceTransition::new(
                false,
                crate::motion::DURATION_STANDARD,
            ),
            model_menu_cache: None,
            workflow_run: None,
            session_tools_hover: HashMap::new(),
            session_menu_open: None,
            session_hovered: None,
            workspace_hover,
            pending_worktree: None,
            compact,
            split_open: false,
            split_toggle: None,
            split_close: None,
            on_activate: None,
            swarm_ui: swarm_pane::SwarmUiState::new(window, cx),
            side_chat_ui: side_chat::SideChatUiState::new(window, cx),
            pending_quote_selection: None,
            selection_press: None,
            selection_drag: None,
            composer_quote: None,
            link_confirm: None,
            link_clicks: Arc::new(Mutex::new(Vec::new())),
            outline_open: false,
            outline_presence: crate::motion::PresenceTransition::new(
                false,
                crate::motion::DURATION_STANDARD,
            ),
            outline_active: 0,
            outline_hover_progress: crate::motion::InterruptibleTransition::new(
                0.0,
                crate::motion::DURATION_LG,
            ),
            outline_dash_widths: Vec::new(),
            outline_hovered: None,
            outline_hover_card_open: false,
            outline_hover_card_presence: crate::motion::PresenceTransition::new(
                false,
                crate::motion::DURATION_FAST,
            ),
            outline_hover_scroll: ScrollHandle::new(),
            outline_hover_scroll_anim: None,
            outline_hover_last_synced: None,
            outline_hover_hl_y: crate::motion::InterruptibleTransition::new(
                0.0,
                crate::motion::DURATION_FRAME_RISE,
            ),
            outline_hover_from_list: false,
            outline_on_rail: false,
            outline_on_card: false,
            outline_hover_timer_seq: 0,
            jump_scroll: None,
            outline_pending_layout: false,
            send_hold: HoldState::default(),
            send_hold_seq: 0,
            send_menu_origin: None,
            send_menu_session: None,
            send_menu_presence: crate::motion::PresenceTransition::new(
                false,
                crate::motion::DURATION_XS,
            ),
            send_click_suppressed: false,
            send_button_hovered: false,
            expanded_long_codes: HashSet::new(),
            link_previews: HashMap::new(),
            link_preview_inflight: HashSet::new(),
            prompt_suggestion: HashMap::new(),
            prompt_suggestion_inflight: HashSet::new(),
            thinking_translations: HashMap::new(),
            thinking_translation_inflight: HashSet::new(),
            vendor_quota_summaries: Vec::new(),
        };
        view.adopt_startup_workspaces();
        if let Some(store) = view.store.as_ref() {
            match store.prune_empty_sessions() {
                Ok(0) => {}
                Ok(removed) => tracing::debug!(removed, "清理空的新会话行"),
                Err(error) => tracing::warn!(%error, "清理空会话失败"),
            }
            match store.recover_interrupted_delegations() {
                Ok(0) => {}
                Ok(count) => tracing::debug!(count, "把上次未结束的委托标记为中断"),
                Err(error) => tracing::warn!(%error, "恢复委托状态失败"),
            }
        }
        view.reload(cx);
        view.restore_selection();
        if compact {
            // 次窗格从空会话开始：不复制主窗格的选中会话，避免两个引擎同时写同一会话。
            view.active_session = None;
            view.draft_session = None;
        }
        view.ensure_engine_pump(cx);
        view.load_active_history(cx);
        view
    }

    /// 分屏开关回调由壳层注入；主窗格顶栏的按钮触发它。
    pub fn set_split_toggle(&mut self, handler: SplitToggleHandler) {
        self.split_toggle = Some(handler);
    }

    /// 关闭分屏回调由壳层注入；紧凑窗格顶栏的按钮触发它。
    pub fn set_split_close(&mut self, handler: SplitToggleHandler) {
        self.split_close = Some(handler);
    }

    /// 同步主窗格分屏按钮的选中态。
    pub fn set_split_open(&mut self, open: bool) {
        self.split_open = open;
    }

    /// 注入「切回工作台路由」回调：侧栏在任意页面点 `+` 或会话行时都能立刻进入工作台。
    pub fn set_on_activate(&mut self, handler: ActivateHandler) {
        self.on_activate = Some(handler);
    }

    fn notify_activate(&self, cx: &mut Context<Self>) {
        if let Some(handler) = self.on_activate.clone() {
            handler(cx);
        }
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

    /// 是否处于删除撤销窗口内：会话行已隐藏、库行暂留，对 Pickup / 选择 / 派发不可见。
    pub(super) fn is_pending_delete(&self, session_id: &str) -> bool {
        self.pending_deletes.contains_key(session_id)
    }

    /// 撤销窗口内待删会话的 id（总览会话看板读 SQLite 时同步过滤）。
    pub(crate) fn pending_delete_ids(&self) -> Vec<String> {
        self.pending_deletes.keys().cloned().collect()
    }

    /// 重读 SQLite 快照；选中项失效时回落到第一个工作区。
    pub(super) fn reload(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.store.as_ref() else {
            self.nodes.clear();
            self.pinned_sessions.clear();
            self.archived_sessions.clear();
            self.returning_sessions.clear();
            return;
        };
        match store.list() {
            Ok(nodes) => self.nodes = nodes,
            Err(error) => {
                tracing::warn!(%error, "工作台列表读取失败");
                self.nodes.clear();
            }
        }
        self.pinned_sessions = match store.pinned_session_ids() {
            Ok(ids) => ids,
            Err(error) => {
                tracing::warn!(%error, "读取置顶会话失败");
                HashSet::new()
            }
        };
        self.archived_sessions = match store.list_archived() {
            Ok(archived) => archived,
            Err(error) => {
                tracing::warn!(%error, "读取已归档会话失败");
                Vec::new()
            }
        };
        // 只清理已经不在会话树里的返回代次；仍在树里的保持原代次，
        // 避免重读快照把代次从 N 归零、让刚恢复的行又重播一次入场淡入。
        let nodes = &self.nodes;
        self.returning_sessions.retain(|session_id, _| {
            nodes.iter().any(|node| {
                node.sessions
                    .iter()
                    .any(|session| &session.id == session_id)
            })
        });
        self.prune_selection(cx);
    }

    /// 会话是否处于已归档状态（含刚归档、仍在退出动画 / 撤销窗口里的行）。
    fn is_archived_session(&self, session_id: &str) -> bool {
        self.pending_archives.contains_key(session_id)
            || self
                .archived_sessions
                .iter()
                .any(|entry| entry.session.id == session_id)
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
            self.draft_session = None;
        }
        // 草稿会话必须仍然属于当前工作区，否则丢弃。
        self.draft_session = self
            .draft_session
            .take()
            .filter(|draft| Some(&draft.workspace_id) == self.active_workspace.as_ref());
        let in_nodes = |session_id: &str| {
            self.nodes
                .iter()
                .any(|node| node.sessions.iter().any(|session| session.id == session_id))
        };
        match self.active_session.clone() {
            // 草稿还没进 nodes，重读列表（状态事件、发送前的落库）不能把它
            // 当成失效选择清掉。
            Some(id)
                if self
                    .draft_session
                    .as_ref()
                    .is_some_and(|draft| draft.id == id) => {}
            // 待删会话不算有效选择：即使定时器未到，也不能把它当成当前会话。
            Some(id) if self.pending_deletes.contains_key(&id) => {
                self.active_session = None;
            }
            // 已归档会话不在活动树里，不能把旧配置里的 id 重建成草稿继续聊。
            Some(id) if self.is_archived_session(&id) => {
                self.active_session = None;
            }
            Some(id) if in_nodes(&id) => {}
            // 委托子会话不进侧栏快照，但仍在 `child_sessions` 里。
            Some(id) if self.child_sessions.contains_key(&id) => {}
            // 重启 / 重读后找不到的 id 只可能是没落库的草稿：按原 id 重建，
            // 让「新建对话」这一页跨重启留在原地，而不是退回「还没有会话」。
            Some(id) => match self.active_workspace.clone() {
                Some(workspace_id) => {
                    let agent_id = self.composer_agent_id(cx);
                    let mut draft = Session::new(&workspace_id, agent_id, "新会话");
                    draft.id = id;
                    self.activate_draft(draft);
                }
                None => {
                    self.active_session = None;
                }
            },
            None => {}
        }
        self.ensure_draft_session(cx);
        self.persist(cx);
    }

    /// 当前工作区还没有会话时直接开一个草稿：工作区一旦选中，主区就是
    /// 「新建对话」，不再有中间那张「还没有会话」的空页。
    fn ensure_draft_session(&mut self, cx: &App) {
        if self.active_session.is_some() || self.store.is_none() {
            return;
        }
        let Some(workspace_id) = self.active_workspace.clone() else {
            return;
        };
        if !self
            .nodes
            .iter()
            .any(|node| node.workspace.id == workspace_id)
        {
            return;
        }
        let agent_id = self.composer_agent_id(cx);
        self.activate_draft(Session::new(&workspace_id, agent_id, "新会话"));
    }

    /// 把草稿设为当前会话，并标记成已加载的空对话（首帧直接走新建对话页）。
    fn activate_draft(&mut self, draft: Session) {
        let chat = self.chats.entry(draft.id.clone()).or_default();
        chat.loaded = true;
        chat.blocks.clear();
        self.active_session = Some(draft.id.clone());
        self.draft_session = Some(draft);
    }

    /// 把当前选中项 / 抽屉状态写回配置（内部防抖落盘）。
    fn persist(&self, cx: &mut Context<Self>) {
        if self.compact {
            // 次窗格不覆盖主窗格持久化的选中工作区 / 会话。
            return;
        }
        let settings = {
            let mut settings = self.app_state.read(cx).workbench().clone();
            settings.active_workspace_id = self.active_workspace.clone();
            settings.active_session_id = self.active_session.clone();
            settings
        };
        self.app_state
            .update(cx, |state, cx| state.set_workbench(settings, cx));
    }

    /// 抽屉是否展开。
    ///
    /// 没有活跃终端时一律按折叠处理：上次退出时留下的 `terminal_open`
    /// 只是偏好，不应该在启动时撑出一块 260px 的空白。
    fn terminal_open(&self, cx: &App) -> bool {
        self.app_state.read(cx).workbench().terminal_open && !self.terminals.is_empty()
    }

    fn terminal_height(&self, cx: &App) -> f32 {
        self.app_state.read(cx).workbench().terminal_height
    }

    pub(super) fn active_node(&self) -> Option<&WorkspaceNode> {
        let id = self.active_workspace.as_ref()?;
        self.nodes.iter().find(|node| &node.workspace.id == id)
    }

    fn active_session(&self) -> Option<&Session> {
        let session_id = self.active_session.as_ref()?;
        self.session_by_id(session_id)
    }

    /// 按 id 找会话：草稿 / 子会话 / 工作区会话树。
    pub(super) fn session_by_id(&self, session_id: &str) -> Option<&Session> {
        // 待删会话在撤销窗口内仍留在 nodes 里供退出动画渲染，但对选择 / 派发 /
        // 提示等一切「活会话」查询都不可见。
        if self.pending_deletes.contains_key(session_id) {
            return None;
        }
        if let Some(draft) = self.draft_session.as_ref() {
            if draft.id == session_id {
                return Some(draft);
            }
        }
        if let Some(child) = self.child_sessions.get(session_id) {
            return Some(child);
        }
        self.nodes
            .iter()
            .flat_map(|node| node.sessions.iter())
            .find(|session| session.id == session_id)
    }

    pub(super) fn workspace_cwd(&self) -> Option<PathBuf> {
        self.active_node()
            .map(|node| PathBuf::from(&node.workspace.root_path))
    }

    fn select_workspace(&mut self, workspace_id: String, cx: &mut Context<Self>) {
        self.clear_workspace_hover(cx);
        if self.collapsed.contains(&workspace_id) {
            self.collapsed.remove(&workspace_id);
        } else {
            self.collapsed.insert(workspace_id.clone());
        }
        if self.active_workspace.as_deref() != Some(workspace_id.as_str()) {
            self.active_workspace = Some(workspace_id);
            self.active_session = None;
            self.draft_session = None;
            self.ensure_draft_session(cx);
        }
        self.persist(cx);
    }

    /// 项目行悬停进入 / 离开（Kettu `HostHoverCard`：静止 500ms 后浮出，离开延迟收起）。
    pub(crate) fn workspace_row_hover(
        &mut self,
        workspace_id: &str,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        if hovered {
            let (rested, same_model, seq) = self.workspace_hover.update(cx, |state, _| {
                state.hovered = Some(workspace_id.to_string());
                if state.rested {
                    state.card_hovered = false;
                }
                let same_model = state
                    .model
                    .as_ref()
                    .is_some_and(|model| model.workspace_id == workspace_id);
                (state.rested, same_model, state.bump_seq())
            });
            if rested && same_model {
                // 指针回到卡片所属的那一行：只取最新的行 bounds，卡片留在原位。
                return;
            }
            if rested {
                // 卡片正显示着别的项目：直接切过去（Kettu 换行不再等静止）。
                self.open_workspace_hover(workspace_id, false, cx);
                return;
            }
            let weak = cx.weak_entity();
            let workspace_id = workspace_id.to_string();
            cx.spawn(async move |_, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(HOVER_REST_MS))
                    .await;
                let _ = weak.update(cx, |view, cx| {
                    let current = {
                        let state = view.workspace_hover.read(cx);
                        state.seq == seq && state.hovered.as_deref() == Some(workspace_id.as_str())
                    };
                    if current {
                        view.open_workspace_hover(&workspace_id, true, cx);
                    }
                });
            })
            .detach();
        } else {
            let (rested, card_hovered, seq) = self.workspace_hover.update(cx, |state, _| {
                if state.hovered.as_deref() == Some(workspace_id) {
                    state.hovered = None;
                }
                let seq = state.bump_seq();
                (state.rested, state.card_hovered, seq)
            });
            if rested && !card_hovered {
                self.schedule_workspace_hover_close(seq, cx);
            }
        }
    }

    /// 指针停在卡片自身上：保持打开，不启动收起计时。
    pub(crate) fn workspace_card_hover(&mut self, hovered: bool, cx: &mut Context<Self>) {
        let (rested, row_hovered, seq) = self.workspace_hover.update(cx, |state, _| {
            state.card_hovered = hovered;
            let seq = state.bump_seq();
            (state.rested, state.hovered.is_some(), seq)
        });
        if rested && !hovered && !row_hovered {
            self.schedule_workspace_hover_close(seq, cx);
        }
    }

    /// 项目行 bounds 上报（滚动 / 宽度变化 / 布局）。
    pub(crate) fn workspace_row_bounds(
        &mut self,
        workspace_id: &str,
        bounds: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let notify = {
            let state = self.workspace_hover.read(cx);
            let previous = state.row_bounds.get(workspace_id).copied();
            let anchor_changed = state
                .model
                .as_ref()
                .is_some_and(|model| model.workspace_id == workspace_id)
                && state
                    .anchor
                    .is_some_and(|anchor| (anchor.origin.y - bounds.origin.y).as_f32().abs() > 0.5);
            previous.is_none_or(|previous| {
                (previous.origin.y - bounds.origin.y).as_f32().abs() > 0.5
                    || (previous.size.height - bounds.size.height).as_f32().abs() > 0.5
            }) || anchor_changed
        };
        self.workspace_hover.update(cx, |state, _| {
            state.sync_row_bounds(workspace_id, bounds);
        });
        if notify && self.workspace_hover.read(cx).rested {
            cx.notify();
        }
    }

    fn schedule_workspace_hover_close(&mut self, seq: u64, cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(HOVER_CLOSE_MS))
                .await;
            let _ = weak.update(cx, |view, cx| {
                let should_close = {
                    let state = view.workspace_hover.read(cx);
                    state.seq == seq
                        && state.rested
                        && !state.card_hovered
                        && state.hovered.is_none()
                };
                if should_close {
                    view.workspace_hover.update(cx, |state, _| {
                        state.clear();
                    });
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open_workspace_hover(&mut self, workspace_id: &str, grow: bool, cx: &mut Context<Self>) {
        let Some(node) = self
            .nodes
            .iter()
            .find(|node| node.workspace.id == workspace_id)
            .cloned()
        else {
            return;
        };
        let sessions_total = node.sessions.len();
        let sessions_running = node
            .sessions
            .iter()
            .filter(|session| self.session_status(session) == SessionStatus::Running)
            .count();
        let compact_path = compact_display_path(&node.workspace.root_path);
        let root_path = node.workspace.root_path.clone();
        let now = Instant::now();
        let (cached, need_refresh) = {
            let state = self.workspace_hover.read(cx);
            match state.git_cache.get(&root_path) {
                Some((summary, fetched_at)) => {
                    let stale = now.duration_since(*fetched_at) >= GIT_TTL;
                    (Some(*summary), stale)
                }
                None => (None, true),
            }
        };
        self.workspace_hover.update(cx, |state, _| {
            state.rested = true;
            state.card_hovered = false;
            if grow {
                state.open_seq = state.open_seq.wrapping_add(1);
            }
            state.anchor = state.row_bounds.get(workspace_id).copied();
            state.model = Some(WorkspaceHoverModel {
                workspace_id: workspace_id.to_string(),
                name: node.workspace.name.clone(),
                compact_path,
                sessions_total,
                sessions_running,
                git: cached,
            });
        });
        cx.notify();
        if need_refresh {
            let weak = cx.weak_entity();
            let workspace_id = workspace_id.to_string();
            let root_for_cache = root_path.clone();
            cx.spawn(async move |_, cx| {
                let summary = cx
                    .background_executor()
                    .spawn(async move { compute_git_summary(&root_path) })
                    .await;
                let _ = weak.update(cx, |view, cx| {
                    view.apply_workspace_git(workspace_id, root_for_cache, summary, cx);
                });
            })
            .detach();
        }
    }

    fn apply_workspace_git(
        &mut self,
        workspace_id: String,
        root: String,
        summary: super::workspace_hover::GitSummary,
        cx: &mut Context<Self>,
    ) {
        let notify = self.workspace_hover.update(cx, |state, _| {
            state.git_cache.insert(root, (summary, Instant::now()));
            if let Some(model) = state.model.as_mut() {
                if model.workspace_id == workspace_id {
                    model.git = Some(summary);
                    return true;
                }
            }
            false
        });
        if notify {
            cx.notify();
        }
    }

    /// 悬停卡内容量得的自然高度（展开动画与底部 clamp 用）。
    pub(crate) fn set_workspace_hover_card_height(&mut self, height: f32, cx: &mut Context<Self>) {
        let changed = {
            let state = self.workspace_hover.read(cx);
            (state.measured_height - height).abs() > 0.5
        };
        if changed {
            self.workspace_hover.update(cx, |state, _| {
                state.measured_height = height;
            });
            cx.notify();
        }
    }

    /// 切走 / 折叠侧栏 / 收起工作区时清掉项目悬停卡。
    pub(crate) fn clear_workspace_hover(&mut self, cx: &mut Context<Self>) {
        let active = self.workspace_hover.read(cx).is_active();
        if active {
            self.workspace_hover.update(cx, |state, _| {
                state.clear();
            });
            cx.notify();
        }
    }

    pub(crate) fn select_session(
        &mut self,
        workspace_id: &str,
        session_id: &str,
        cx: &mut Context<Self>,
    ) {
        // 撤销窗口内的待删会话与已归档会话都不可选中：行不在活动树里就不能切进去。
        if self.pending_deletes.contains_key(session_id) || self.is_archived_session(session_id) {
            return;
        }
        self.clear_workspace_hover(cx);
        self.reset_find_state(cx);
        self.reset_send_hold(cx);
        self.pending_quote_selection = None;
        self.selection_press = None;
        self.selection_drag = None;
        self.link_confirm = None;
        self.active_workspace = Some(workspace_id.to_string());
        self.active_session = Some(session_id.to_string());
        if self
            .app_state
            .read(cx)
            .config_snapshot()
            .sidebar_nav
            .sidebar_auto_follow
        {
            self.collapsed.remove(workspace_id);
        }
        self.draft_session = None;
        self.persist(cx);
        self.notify_activate(cx);
        // 每个会话各自的历史与流式状态：切过去时按需从库里恢复。
        self.load_active_history(cx);
        self.request_swarm_load(session_id);
        if self.side_chat_ui.open {
            self.ensure_side_chat_loaded(session_id);
        }
        cx.notify();
    }

    fn add_workspace_dir(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        match store.add_workspace(&path) {
            Ok(workspace) => {
                self.collapsed.remove(&workspace.id);
                // 刚添加的项目直接切过去：否则从下拉里添加完还停在旧项目上。
                self.active_workspace = Some(workspace.id.clone());
                self.active_session = None;
                self.reload(cx);
                cx.notify();
            }
            Err(error) => tracing::warn!(%error, path = %path.display(), "添加本地仓库失败"),
        }
    }

    pub(super) fn pick_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    /// 新建对话页的「+」：从原生面板添加附件，走与拖放相同的分类路径。
    pub(super) fn pick_attachments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(guard) = PathPickGuard::acquire("workbench-attach") else {
            return;
        };
        cx.activate(true);
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("附加文件".into()),
        });
        let this = cx.weak_entity();
        cx.spawn_in(window, async move |_, cx| {
            let _guard = guard;
            if let Ok(Ok(Some(paths))) = receiver.await {
                let _ = this.update_in(cx, |view, _window, cx| {
                    let root = view.workspace_cwd();
                    let dropped = attachments::classify(
                        root.as_deref(),
                        crate::plugins::drop_target::normalize_dropped_paths(paths),
                    );
                    view.attached_files.extend(dropped.files);
                    view.attached_images.extend(dropped.images);
                    if let Some(reason) = dropped.rejected.first() {
                        if let Some(session_id) = view.active_session.clone() {
                            view.chats
                                .entry(session_id)
                                .or_default()
                                .notice(reason.clone());
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn remove_workspace(&mut self, workspace_id: &str, cx: &mut Context<Self>) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        // 级联删除会话前先关掉它们各自的 Agent 子进程。
        let mut session_ids: Vec<String> = store
            .list()
            .unwrap_or_default()
            .into_iter()
            .filter(|node| node.workspace.id == workspace_id)
            .flat_map(|node| node.sessions.into_iter().map(|session| session.id))
            .collect();
        session_ids.extend(
            store
                .list_archived()
                .unwrap_or_default()
                .into_iter()
                .filter(|entry| entry.workspace_id == workspace_id)
                .map(|entry| entry.session.id),
        );
        if let Some(handle) = self.engine.borrow().as_ref() {
            for session_id in &session_ids {
                handle.send(EngineCmd::CloseSession {
                    session_id: session_id.clone(),
                });
            }
        }
        match store.remove_workspace(workspace_id) {
            Ok(true) => {
                // 工作区确实删掉了：拥有这些会话的工作流一并取消，待删记录也不该
                // 再占撤销条或让撤销空跑；移除失败（Ok(false)/Err）时保留，行还在、
                // 撤销仍可用。
                for session_id in &session_ids {
                    self.cancel_workflow_for_session(session_id);
                }
                self.pending_deletes
                    .retain(|_, pending| pending.workspace_id != workspace_id);
                self.pending_archives
                    .retain(|_, pending| pending.workspace_id != workspace_id);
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

    pub(super) fn create_session(&mut self, workspace_id: &str, cx: &mut Context<Self>) {
        // 先不落库：用户在这个会话里发出第一条消息时才写 SQLite。
        // 否则每点一次「新会话」左栏就多一行永远为空的会话。
        self.clear_workspace_hover(cx);
        self.reset_find_state(cx);
        self.reset_send_hold(cx);
        let agent_id = self.composer_agent_id(cx);
        let session = Session::new(workspace_id, agent_id, "新会话");
        self.active_workspace = Some(workspace_id.to_string());
        self.active_session = Some(session.id.clone());
        self.collapsed.remove(workspace_id);
        self.draft_session = Some(session.clone());
        // 新会话没有历史：直接标成「已加载的空对话」，首帧就走
        // 新建对话页，不必等一次 `LoadHistory` 往返再闪过去。
        let chat = self.chats.entry(session.id).or_default();
        chat.loaded = true;
        chat.blocks.clear();
        if self.app_state.read(cx).chat_settings().new_session_board {
            self.open_context_tab(ContextTab::Board, cx);
        }
        self.persist(cx);
        self.notify_activate(cx);
        cx.notify();
    }

    /// 把草稿会话落库；失败就留着草稿，下次发送再试。
    pub(super) fn flush_draft_session(&mut self, cx: &mut Context<Self>) {
        let Some(mut session) = self.draft_session.clone() else {
            return;
        };
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let agent_id = self.composer_agent_id(cx);
        if !agent_id.is_empty() && agent_id != "workbench" {
            session.agent_id = agent_id;
        }
        match store.insert_session(&session) {
            Ok(()) => {
                self.draft_session = None;
                self.reload(cx);
            }
            Err(error) => tracing::warn!(%error, "新会话落库失败"),
        }
    }

    pub(crate) fn new_session_in_active_workspace(&mut self, cx: &mut Context<Self>) {
        let Some(workspace_id) = self.active_workspace.clone() else {
            return;
        };
        self.create_session(&workspace_id, cx);
    }

    /// 当前是否有一个真实存在的活动工作区（可以新开会话）。
    pub(crate) fn has_active_workspace(&self) -> bool {
        self.active_node().is_some()
    }

    /// 当前能否真正启动会话：有活动工作区且引擎已接上。
    pub(crate) fn can_launch_session(&self) -> bool {
        self.has_active_workspace() && self.engine.borrow().is_some()
    }

    /// 用指定 Agent 预设新建草稿会话，把提示词填进 Composer 并通过 `send_prompt` 发送。
    ///
    /// 返回 `true` 表示提示词已交给引擎（或提示词为空、只开了新会话）；
    /// 没有活动工作区或引擎不可用时返回 `false`，不假装发送成功。
    pub(crate) fn launch_session_with_agent_and_prompt(
        &mut self,
        agent_preset: &str,
        prompt: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.has_active_workspace() || self.engine.borrow().is_none() {
            return false;
        }
        let mut settings = self.app_state.read(cx).workbench().clone();
        settings.composer_agent_id = Some(agent_preset.to_string());
        self.app_state
            .update(cx, |state, cx| state.set_workbench(settings, cx));
        self.new_session_in_active_workspace(cx);
        let prompt = prompt.trim();
        if prompt.is_empty() {
            cx.notify();
            return true;
        }
        let composer = self.composer_state(cx);
        composer.update(cx, |state, cx| {
            state.set_value(prompt.to_string(), window, cx)
        });
        self.send_prompt(window, cx);
        // 发送后草稿会话已变成 Running，`composer_state` 会切到贴底 Composer；
        // 必须检查发送前捕获的那个输入框，否则贴底草稿会让这里误判为未发送。
        let sent = composer.read(cx).value().is_empty();
        if !sent {
            cx.notify();
        }
        sent
    }

    /// 把错误作为一条轻量通知放进当前对话流（没有会话时落到引擎级错误）。
    fn report_session_error(&mut self, message: &str, cx: &mut Context<Self>) {
        if let Some(session_id) = self.active_session.clone() {
            self.chats
                .entry(session_id)
                .or_default()
                .notice(message.to_string());
        } else {
            self.engine_error = Some(message.to_string());
        }
        cx.notify();
    }

    /// 在第 `block_index` 个消息块处分叉当前会话。
    ///
    /// 历史块带数据库消息 id，按 id 精确截断；实时块按「最后一个已落库历史
    /// 锚点 + 锚点后的实时消息数」截断，被点的实时块还没落库时给出明确提示。
    /// 新会话落在同一工作区并立即打开。
    pub(super) fn fork_session_at_block(&mut self, block_index: usize, cx: &mut Context<Self>) {
        let Some(session_id) = self.active_session.clone() else {
            return;
        };
        if self.store.is_none() {
            self.report_session_error("工作台存储不可用，无法分叉会话", cx);
            return;
        }
        if self
            .draft_session
            .as_ref()
            .is_some_and(|draft| draft.id == session_id)
        {
            self.report_session_error("当前会话尚未保存，先发送一条消息再分叉", cx);
            return;
        }
        let Some(source) = self.session_by_id(&session_id).cloned() else {
            self.report_session_error("找不到当前会话，无法分叉", cx);
            return;
        };
        let Some(chat) = self.chats.get(&session_id) else {
            self.report_session_error("对话流尚未加载，无法分叉", cx);
            return;
        };
        let message_id = chat.message_id_at(block_index).map(str::to_string);
        let (anchor, live) = chat.live_fork_anchor(block_index);
        let config_root = self.app_state.read(cx).config_root();
        let db = match handoff::open_workbench_db(&workbench_db_path(&config_root)) {
            Ok(db) => db,
            Err(error) => {
                self.report_session_error(&format!("打开工作台数据库失败：{error}"), cx);
                return;
            }
        };
        let point = match message_id.as_deref() {
            Some(id) => ForkPoint::MessageId(id),
            None => ForkPoint::LiveAfter {
                anchor: anchor.as_deref(),
                live,
            },
        };
        match handoff::fork_session(&db, &source, point) {
            Ok(fork) => {
                self.reload(cx);
                self.select_session(&fork.workspace_id, &fork.id, cx);
            }
            Err(error) => self.report_session_error(&error, cx),
        }
    }

    /// 原生分叉：让引擎调用 Agent 的 `session/fork`（不支持时由引擎降级并如实回报）。
    ///
    /// 结果通过 [`EngineEvent::ForkOutcome`] 回传；本地数据库分叉
    /// （[`Self::fork_session_at_block`]）保持可用，作为消息级回退入口。
    pub(super) fn fork_session_native(&mut self, cx: &mut Context<Self>) {
        let Some(session_id) = self.active_session.clone() else {
            self.report_session_error("没有可分叉的会话", cx);
            return;
        };
        if self.engine.borrow().is_none() {
            self.report_session_error("引擎不可用，无法原生分叉", cx);
            return;
        }
        if self
            .draft_session
            .as_ref()
            .is_some_and(|draft| draft.id == session_id)
        {
            self.report_session_error("当前会话尚未保存，先发送一条消息再分叉", cx);
            return;
        }
        if self.pending_fork.contains(&session_id) {
            return;
        }
        if self.session_is_running(&session_id) {
            self.report_session_error("当前回合仍在运行，请先停止或等待结束后再分叉", cx);
            return;
        }
        self.pending_fork.insert(session_id.clone());
        self.send_engine(EngineCmd::ForkSession {
            session_id,
            external_path: None,
            seed: None,
            auto_seed: false,
        });
        cx.notify();
    }

    /// 会话是否有回合在跑（等待审批也算占用回合）。
    fn session_is_running(&self, session_id: &str) -> bool {
        self.chats.get(session_id).is_some_and(|chat| {
            matches!(
                chat.status,
                SessionStatus::Running | SessionStatus::WaitingApproval
            )
        }) || self.statuses.get(session_id).is_some_and(|status| {
            matches!(
                status,
                SessionStatus::Running | SessionStatus::WaitingApproval
            )
        })
    }

    /// 向引擎发命令；测试构建里同时记一份，供按钮派发断言。
    pub(super) fn send_engine(&mut self, command: EngineCmd) {
        #[cfg(test)]
        self.sent_commands.push(command.clone());
        if let Some(handle) = self.engine.borrow().as_ref() {
            handle.send(command);
        }
    }

    /// 当前会话里可交给下一个 Agent 的发言（用户 / 助手正文）。
    ///
    /// 从尾部倒着取最近 [`handoff::HANDOFF_MAX_LINES`] 条，长会话里不必先
    /// 克隆整段对话再丢弃。
    fn handoff_lines(&self, session_id: &str) -> Vec<HandoffLine> {
        let Some(chat) = self.chats.get(session_id) else {
            return Vec::new();
        };
        let mut lines: Vec<HandoffLine> = chat
            .blocks
            .iter()
            .rev()
            .filter_map(|block| match block {
                Block::User { text, .. } if !text.trim().is_empty() => Some(HandoffLine {
                    user: true,
                    text: text.clone(),
                }),
                Block::Assistant(assistant) if !assistant.text.trim().is_empty() => {
                    Some(HandoffLine {
                        user: false,
                        text: assistant.text.clone(),
                    })
                }
                _ => None,
            })
            .take(handoff::HANDOFF_MAX_LINES)
            .collect();
        lines.reverse();
        lines
    }

    /// 把当前会话交接给另一个 Agent：新建会话、写入交接上下文并发送。
    ///
    /// 走与 Bot / 定时任务相同的 `launch_session_with_agent_and_prompt` 路径，
    /// 由引擎按新 Agent 预设启动会话；交接提示词包含最近的对话正文。
    pub(super) fn handoff_to_agent(
        &mut self,
        agent_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(session_id) = self.active_session.clone() else {
            self.report_session_error("没有可交接的会话", cx);
            return false;
        };
        let lines = self.handoff_lines(&session_id);
        if lines.is_empty() {
            self.report_session_error("当前会话还没有可交接的内容", cx);
            return false;
        }
        let source_title = self
            .session_by_id(&session_id)
            .map(|session| session.title.clone())
            .unwrap_or_default();
        let prompt = handoff::handoff_prompt(&lines);
        if !self.launch_session_with_agent_and_prompt(&agent_id, &prompt, window, cx) {
            self.report_session_error("无法交接：没有活动工作区或引擎不可用", cx);
            return false;
        }
        if let (Some(store), Some(new_id)) = (self.store.as_ref(), self.active_session.clone()) {
            let title = handoff::handoff_title(&source_title);
            match store.rename_session(&new_id, &title) {
                Ok(true) => self.reload(cx),
                Ok(false) => {}
                Err(error) => tracing::warn!(%error, "重命名交接会话失败"),
            }
        }
        cx.notify();
        true
    }

    /// 在新 Git Worktree 里新建会话：创建 Worktree，成功后在该目录注册工作区并开会话。
    ///
    /// 复用引擎现有的 `GitCmd::CreateWorktree`；结果由 `GitOutcome::Worktrees`
    /// 回来时确认目录已存在再打开（见 [`Self::apply_engine_events`]）。
    pub(super) fn new_session_in_new_worktree(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(root) = self.workspace_cwd() else {
            self.report_session_error("没有活动工作区，无法创建 Worktree", cx);
            return false;
        };
        if self.engine.borrow().is_none() {
            self.report_session_error("引擎不可用，无法创建 Worktree", cx);
            return false;
        }
        if let Some(pending) = self.pending_worktree.as_ref() {
            let name = pending
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| pending.display().to_string());
            self.report_session_error(&format!("正在创建 Worktree {name}，请稍候"), cx);
            return false;
        }
        if !handoff::is_git_workspace(&root) {
            self.report_session_error("当前工作区不是 Git 仓库，无法创建 Worktree", cx);
            return false;
        }
        let mut taken: Vec<String> = Vec::new();
        if let Some(branch) = self
            .context_panel
            .git
            .as_ref()
            .and_then(|git| git.branch.clone())
        {
            taken.push(branch);
        }
        taken.extend(
            self.context_panel
                .branches
                .iter()
                .map(|branch| branch.name.clone()),
        );
        taken.extend(
            self.context_panel
                .worktrees
                .iter()
                .filter_map(|entry| entry.branch.clone()),
        );
        let (branch, path) = handoff::next_worktree_target(&root, &taken);
        self.pending_worktree = Some(path.clone());
        if let Some(handle) = self.engine.borrow().as_ref() {
            handle.send(EngineCmd::Git(GitCmd::CreateWorktree {
                root,
                branch,
                path,
            }));
        }
        cx.notify();
        true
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
        let title = self.rename_input.read(cx).value().trim().to_string();
        if !title.is_empty() {
            if let Some(store) = self.store.as_ref() {
                if let Err(error) = store.rename_session(&session_id, &title) {
                    tracing::warn!(%error, "重命名会话失败");
                }
            }
        }
        // 空标题或写库失败都重读一次，把输入框里的值拉回真实标题。
        self.reload(cx);
        cx.notify();
    }

    /// 删除会话：侧栏行立即退出，库里暂留 [`DELETE_UNDO_WINDOW`] 供撤销，
    /// 窗口到期（或视图销毁）才真正删库。
    fn delete_session(&mut self, session_id: &str, cx: &mut Context<Self>) {
        if self.store.is_none() {
            return;
        }
        // 尚未落库的草稿直接丢弃，不占撤销窗口。
        if self
            .draft_session
            .as_ref()
            .is_some_and(|draft| draft.id == session_id)
        {
            self.draft_session = None;
            self.forget_session(session_id);
            if self.active_session.as_deref() == Some(session_id) {
                self.active_session = None;
            }
            self.reload(cx);
            cx.notify();
            return;
        }
        // 同一会话已在撤销窗口里：忽略重复点击。
        if self.pending_deletes.contains_key(session_id) {
            return;
        }
        let Some(session) = self.session_by_id(session_id).cloned() else {
            return;
        };
        let title = session.title.clone();
        let workspace_id = session.workspace_id.clone();
        self.delete_seq = self.delete_seq.wrapping_add(1);
        let token = self.delete_seq;
        self.pending_deletes.insert(
            session_id.to_string(),
            PendingDelete {
                title,
                workspace_id,
                deleted_at: Instant::now(),
                token,
            },
        );
        // 删除先停掉该会话的 Agent：撤销恢复的是会话记录与历史。
        if let Some(handle) = self.engine.borrow().as_ref() {
            handle.send(EngineCmd::CloseSession {
                session_id: session_id.to_string(),
            });
        }
        // CloseSession 不会补发 TurnFinished/Status，拥有该会话的活动工作流必须一并取消。
        self.cancel_workflow_for_session(session_id);
        if self.active_session.as_deref() == Some(session_id) {
            self.active_session = None;
        }
        self.reload(cx);
        self.schedule_delete_expiry(session_id, token, cx);
        cx.notify();
    }

    /// 撤销当前撤销窗口内的全部删除（单条与连续删除共用一个提示条，
    /// 对齐 Kettu `archive-with-undo.ts` 的 `quickBatch`）。
    fn undo_all_deletes(&mut self, cx: &mut Context<Self>) {
        if self.pending_deletes.is_empty() {
            return;
        }
        let ids: Vec<String> = self
            .pending_deletes
            .drain()
            .map(|(session_id, _)| session_id)
            .collect();
        for session_id in &ids {
            // 引擎槽位已在删除时关闭且不会再补发 Status：恢复后运行态必须归零，
            // 否则界面会永远停在 Running、后续发送只能入队永远发不出去。
            self.reset_session_runtime(session_id);
            self.return_seq = self.return_seq.wrapping_add(1);
            self.returning_sessions
                .insert(session_id.clone(), self.return_seq);
        }
        self.reload(cx);
        cx.notify();
    }

    /// 撤销恢复后的运行态归零：状态回到 Idle，丢弃旧的流式 / 审批 / 排队状态，
    /// 并清掉历史已加载标记，下次选中时从 SQLite 重新加载。
    fn reset_session_runtime(&mut self, session_id: &str) {
        self.cancel_workflow_for_session(session_id);
        self.statuses
            .insert(session_id.to_string(), SessionStatus::Idle);
        self.chats.remove(session_id);
        self.history_requested.remove(session_id);
        self.options.remove(session_id);
        // 撤销恢复：只清内存运行态，库里的排队行保留，重新选中会话时再从库里恢复。
        self.queued.remove(session_id);
        self.queued_paused.remove(session_id);
        self.queued_loaded.remove(session_id);
        self.queued_dispatch_pending.remove(session_id);
        self.pending_steer.remove(session_id);
        self.pending_fork.remove(session_id);
        self.child_sessions.remove(session_id);
        self.delegations_loaded.remove(session_id);
        if self.renaming.as_deref() == Some(session_id) {
            self.renaming = None;
        }
    }

    /// 立即落库删除当前撤销窗口内的全部会话（提示条上的「立即删除」）。
    fn finalize_all_deletes(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<String> = self.pending_deletes.keys().cloned().collect();
        for session_id in ids {
            self.finalize_delete(&session_id, cx);
        }
    }

    /// 取消拥有该会话的活动工作流：关闭引擎槽位不会补发 TurnFinished/Status，
    /// 不取消的话 runner 会停在 Running/AwaitingApproval，阻塞后续工作流启动，
    /// 也让撤销后的发送永远卡在队列里。
    fn cancel_workflow_for_session(&mut self, session_id: &str) {
        let Some(runner) = self.workflow_run.as_mut() else {
            return;
        };
        if runner.owns_session(session_id) && runner.is_active() {
            let targets = runner.running_sessions_excluding(session_id);
            runner.cancel();
            for target in targets {
                self.send_engine(EngineCmd::CancelTurn { session_id: target });
            }
        }
    }

    fn schedule_delete_expiry(&self, session_id: &str, token: u64, cx: &mut Context<Self>) {
        let session_id = session_id.to_string();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DELETE_UNDO_WINDOW).await;
            let _ = this.update(cx, |view, cx| view.expire_delete(&session_id, token, cx));
        })
        .detach();
    }

    /// 撤销窗口到期：只落到同一代次的待删记录，已撤销或已重新删除的不动。
    fn expire_delete(&mut self, session_id: &str, token: u64, cx: &mut Context<Self>) {
        let current = self
            .pending_deletes
            .get(session_id)
            .is_some_and(|pending| pending.token == token);
        if current {
            self.finalize_delete(session_id, cx);
        }
    }

    /// 真正删除一个已过撤销窗口的会话；会话不在待删集合里时为空操作。
    fn finalize_delete(&mut self, session_id: &str, cx: &mut Context<Self>) {
        if self.pending_deletes.remove(session_id).is_none() {
            return;
        }
        // 先让引擎杀掉该会话的 Agent：删库后它再跑就会撞 FK 报错。
        if let Some(handle) = self.engine.borrow().as_ref() {
            handle.send(EngineCmd::CloseSession {
                session_id: session_id.to_string(),
            });
        }
        self.cancel_workflow_for_session(session_id);
        if let Some(store) = self.store.as_ref() {
            match store.delete_session(session_id) {
                Ok(_) => {}
                Err(error) => tracing::warn!(%error, "删除会话失败"),
            }
        }
        self.forget_session(session_id);
        self.reload(cx);
        cx.notify();
    }

    /// 清掉已删除会话的内存状态（对话流、运行态、排队等），并删掉库里该会话的排队行。
    fn forget_session(&mut self, session_id: &str) {
        if let Some(store) = self.store.as_ref() {
            if let Err(error) = store.delete_queued_prompts(session_id) {
                tracing::warn!(%error, "删除会话排队消息失败");
            }
        }
        self.chats.remove(session_id);
        self.statuses.remove(session_id);
        self.history_requested.remove(session_id);
        self.options.remove(session_id);
        self.queued.remove(session_id);
        self.queued_paused.remove(session_id);
        self.queued_loaded.remove(session_id);
        self.queued_dispatch_pending.remove(session_id);
        self.pending_steer.remove(session_id);
        self.pending_fork.remove(session_id);
        self.returning_sessions.remove(session_id);
        self.child_sessions.remove(session_id);
        self.delegations_loaded.remove(session_id);
        self.session_tools_hover.remove(session_id);
        if self.session_menu_open.as_deref() == Some(session_id) {
            self.session_menu_open = None;
        }
        if self.session_hovered.as_deref() == Some(session_id) {
            self.session_hovered = None;
        }
        if self.renaming.as_deref() == Some(session_id) {
            self.renaming = None;
        }
    }

    /// 视图销毁时把还没到期的待删会话落库，保证删除最终生效。
    fn flush_pending_deletes(&mut self) {
        let Some(store) = self.store.as_ref() else {
            self.pending_deletes.clear();
            return;
        };
        for (session_id, _) in self.pending_deletes.drain() {
            if let Err(error) = store.delete_session(&session_id) {
                tracing::warn!(%error, "删除会话失败");
            }
        }
    }

    /// 置顶 / 取消置顶会话：落库后重读快照，置顶行在同工作区排最前。
    fn set_session_pinned(&mut self, session_id: &str, pinned: bool, cx: &mut Context<Self>) {
        let result = self
            .store
            .as_ref()
            .map(|store| store.set_session_pinned(session_id, pinned));
        match result {
            Some(Ok(true)) => {
                self.reload(cx);
                cx.notify();
            }
            Some(Ok(false)) => {}
            Some(Err(error)) => tracing::warn!(%error, "更新会话置顶失败"),
            None => {}
        }
    }

    /// 切换当前会话的置顶状态。
    fn toggle_session_pin(&mut self, session_id: &str, cx: &mut Context<Self>) {
        let pinned = self.pinned_sessions.contains(session_id);
        self.set_session_pinned(session_id, !pinned, cx);
    }

    /// 归档会话：点击即写 `archived_at` 并从活动树移出，行先播退出动画，
    /// 提示条在 [`ARCHIVE_UNDO_WINDOW`] 内可撤销（清回 NULL）；到期保留归档。
    fn archive_session(&mut self, session_id: &str, cx: &mut Context<Self>) {
        if self.store.is_none()
            || self.pending_archives.contains_key(session_id)
            || self.pending_deletes.contains_key(session_id)
            || self.is_archived_session(session_id)
        {
            return;
        }
        if self
            .draft_session
            .as_ref()
            .is_some_and(|draft| draft.id == session_id)
        {
            return;
        }
        let Some(session) = self.session_by_id(session_id).cloned() else {
            return;
        };
        let result = self
            .store
            .as_ref()
            .map(|store| store.archive_session(session_id));
        match result {
            Some(Ok(true)) => {}
            Some(Ok(false)) => return,
            Some(Err(error)) => {
                tracing::warn!(%error, "归档会话失败");
                return;
            }
            None => return,
        }
        self.archive_seq = self.archive_seq.wrapping_add(1);
        let token = self.archive_seq;
        self.pending_archives.insert(
            session_id.to_string(),
            PendingArchive {
                workspace_id: session.workspace_id.clone(),
                title: session.title.clone(),
                session,
                archived_at: Instant::now(),
                token,
            },
        );
        if self.active_session.as_deref() == Some(session_id) {
            self.active_session = None;
        }
        self.reload(cx);
        self.schedule_archive_expiry(session_id, token, cx);
        cx.notify();
    }

    /// 撤销当前撤销窗口内的全部归档（恢复 `archived_at = NULL` 并重读快照）。
    fn undo_all_archives(&mut self, cx: &mut Context<Self>) {
        if self.pending_archives.is_empty() {
            return;
        }
        let ids: Vec<String> = self
            .pending_archives
            .drain()
            .map(|(session_id, _)| session_id)
            .collect();
        let mut restored: Vec<String> = Vec::new();
        if let Some(store) = self.store.as_ref() {
            for session_id in &ids {
                match store.restore_session(session_id) {
                    Ok(true) => restored.push(session_id.clone()),
                    Ok(false) => {}
                    Err(error) => tracing::warn!(%error, "撤销归档失败"),
                }
            }
        }
        for session_id in restored {
            self.return_seq = self.return_seq.wrapping_add(1);
            self.returning_sessions.insert(session_id, self.return_seq);
        }
        self.reload(cx);
        cx.notify();
    }

    /// 收起归档提示条但保留归档（点 X / 窗口到期走这里）。
    fn dismiss_all_archives(&mut self, cx: &mut Context<Self>) {
        if self.pending_archives.is_empty() {
            return;
        }
        self.pending_archives.clear();
        cx.notify();
    }

    fn schedule_archive_expiry(&self, session_id: &str, token: u64, cx: &mut Context<Self>) {
        let session_id = session_id.to_string();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ARCHIVE_UNDO_WINDOW).await;
            let _ = this.update(cx, |view, cx| view.expire_archive(&session_id, token, cx));
        })
        .detach();
    }

    /// 归档提示到期：只收起同一代次的提示，归档状态保留在库里。
    fn expire_archive(&mut self, session_id: &str, token: u64, cx: &mut Context<Self>) {
        let current = self
            .pending_archives
            .get(session_id)
            .is_some_and(|pending| pending.token == token);
        if current {
            self.pending_archives.remove(session_id);
            cx.notify();
        }
    }

    /// 恢复一条已归档会话：清空 `archived_at`、重读快照并播返回入场动画。
    fn restore_archived_session(&mut self, session_id: &str, cx: &mut Context<Self>) {
        let result = self
            .store
            .as_ref()
            .map(|store| store.restore_session(session_id));
        match result {
            Some(Ok(true)) => {
                self.pending_archives.remove(session_id);
                self.return_seq = self.return_seq.wrapping_add(1);
                self.returning_sessions
                    .insert(session_id.to_string(), self.return_seq);
                self.reload(cx);
                cx.notify();
            }
            Some(Ok(false)) => {}
            Some(Err(error)) => tracing::warn!(%error, "恢复归档会话失败"),
            None => {}
        }
    }

    // ===== 引擎：事件泵 / 发送 / 审批 / 历史 =====

    /// 每 16ms 拉一次引擎事件，把这一批合并成一次重绘。
    fn ensure_engine_pump(&mut self, cx: &mut Context<Self>) {
        if self.engine_pump.is_some() {
            return;
        }
        let engine = self.engine.clone();
        let busy = Arc::clone(&self.engine_busy);
        self.engine_pump = Some(cx.spawn(async move |this, cx| loop {
            let batch = {
                let mut guard = engine.borrow_mut();
                let Some(handle) = guard.as_mut() else {
                    break;
                };
                let mut batch = Vec::new();
                while let Some(event) = handle.poll() {
                    batch.push(event);
                }
                batch
            };
            if batch.is_empty() {
                let interval = if busy.load(Ordering::Relaxed) {
                    ENGINE_POLL_INTERVAL
                } else {
                    ENGINE_IDLE_POLL_INTERVAL
                };
                cx.background_executor().timer(interval).await;
                continue;
            }
            if this
                .update(cx, |view, cx| view.apply_engine_events(batch, cx))
                .is_err()
            {
                break;
            }
        }));
    }

    fn apply_engine_events(&mut self, events: Vec<EngineEvent>, cx: &mut Context<Self>) {
        let mut reload = false;
        for event in events {
            match event {
                EngineEvent::AgentInstallStarted { agent_id } => {
                    self.app_state.update(cx, |state, cx| {
                        state.set_agent_install_started(&agent_id, cx);
                    });
                }
                EngineEvent::AgentInstallFinished {
                    agent_id,
                    version,
                    error,
                } => {
                    self.app_state.update(cx, |state, cx| {
                        state.set_agent_install_finished(&agent_id, version, error, cx);
                    });
                    // 装完后重新查一次：新版本可能已经追上 registry。
                    if let Some(handle) = self.engine.borrow().as_ref() {
                        handle.send(EngineCmd::CheckAgentUpdates);
                    }
                }
                EngineEvent::AgentUpdates { updates } => {
                    self.app_state.update(cx, |state, cx| {
                        state.set_agent_updates(updates, cx);
                    });
                }
                EngineEvent::Agents { agents } => {
                    self.app_state.update(cx, |state, cx| {
                        state.set_agent_catalog(agents.clone(), cx);
                    });
                    self.agents = agents;
                    // 引擎重启＝上一轮的探测结论作废：「装了但起不来」多半是登录
                    // 状态变了，值得重新给一次机会。
                    self.agent_probe_errors.clear();
                    self.agent_options.clear();
                    self.probing_agents.clear();
                    self.probe_attempts.clear();
                    self.auto_agent_id = None;
                    // 「就绪」不能只看 `command -v`：把每个已安装的都真起一次，
                    // 谁先握手成功就默认选谁，用户不必对着一个起不来的 Agent 干等。
                    self.probe_all_agents(cx);
                }
                EngineEvent::AgentProbe {
                    agent_id,
                    ready,
                    models,
                    modes,
                    efforts,
                    current_mode,
                    current_effort,
                    error,
                } => {
                    self.probing_agents.remove(&agent_id);
                    if ready {
                        self.agent_probe_errors.remove(&agent_id);
                        self.agent_options.insert(
                            agent_id.clone(),
                            SessionOptions {
                                models: models.clone(),
                                modes: modes.clone(),
                                efforts: efforts.clone(),
                                current_mode,
                                current_effort,
                            },
                        );
                        // 用户没显式选过、当前自动选中的又还没打通：换这个能说话的。
                        let explicit = self
                            .app_state
                            .read(cx)
                            .workbench()
                            .composer_agent_id
                            .clone()
                            .filter(|id| !id.is_empty());
                        let auto_stuck = self
                            .auto_agent_id
                            .as_ref()
                            .is_none_or(|id| self.agent_probe_errors.contains_key(id));
                        if explicit.is_none() && auto_stuck {
                            self.auto_agent_id = Some(agent_id.clone());
                            cx.notify();
                        }
                    } else {
                        self.agent_probe_errors
                            .insert(agent_id.clone(), error.unwrap_or_default());
                        if self.auto_agent_id.as_deref() == Some(agent_id.as_str()) {
                            self.auto_agent_id = None;
                        }
                    }
                    // 目录里的 `acp` 是 `ListAgents` 时的快照，探测完成后必须
                    // 回写，否则设置页永远显示「未探测」。
                    let note = self.agent_probe_errors.get(&agent_id).cloned();
                    if let Some(agent) = self.agents.iter_mut().find(|a| a.id == agent_id) {
                        agent.acp = if ready {
                            AgentAcpState::Ready
                        } else {
                            AgentAcpState::Unavailable
                        };
                        agent.acp_note = note;
                    }
                    let agents = self.agents.clone();
                    self.app_state.update(cx, |state, cx| {
                        state.set_agent_catalog(agents, cx);
                    });
                    // 探测结果改变的是「能不能选」，下拉本身要立刻反映。
                    cx.notify();
                }
                EngineEvent::OptionApplied { session_id, error } => {
                    if let Some(message) = error {
                        self.chats.entry(session_id).or_default().notice(message);
                        reload = true;
                    }
                }
                EngineEvent::Options {
                    session_id,
                    models,
                    modes,
                    efforts,
                    current_mode,
                    current_effort,
                } => {
                    self.options.insert(
                        session_id,
                        SessionOptions {
                            models,
                            modes,
                            efforts,
                            current_mode,
                            current_effort,
                        },
                    );
                }
                EngineEvent::Status {
                    session_id,
                    status,
                    error,
                } => {
                    if status == SessionStatus::Error {
                        self.on_workflow_error(
                            &session_id,
                            error.as_deref().unwrap_or("回合失败"),
                            cx,
                        );
                    }
                    let workflow_active = self
                        .workflow_run
                        .as_ref()
                        .is_some_and(|runner| runner.session_workflow_active(&session_id));
                    let workflow_running = self
                        .workflow_run
                        .as_ref()
                        .is_some_and(|runner| runner.session_step_running(&session_id));
                    // 工作流刚在 TurnFinished 里发出下一步时，同一批里随后的 Status Idle
                    // 不能把刚置的 Running 覆盖回 Idle；等下一步自己的 Status Running 到达。
                    let effective_status = if status == SessionStatus::Idle && workflow_running {
                        SessionStatus::Running
                    } else {
                        status
                    };
                    let child = self.delegation_by_child.get(&session_id).cloned();
                    self.statuses.insert(session_id.clone(), effective_status);
                    let chat = self.chats.entry(session_id.clone()).or_default();
                    chat.status = effective_status;
                    chat.error = error;
                    let waiting_question = !chat.questions.is_empty();
                    if let Some(delegation_id) = child {
                        let message = match effective_status {
                            SessionStatus::Running => "运行中",
                            SessionStatus::WaitingApproval if waiting_question => "等待回答",
                            SessionStatus::WaitingApproval => "等待审批",
                            SessionStatus::Idle => "已暂停",
                            SessionStatus::Error => "出错",
                        };
                        self.set_delegation_message(&delegation_id, message);
                    }
                    // 排队消息的触发点（Kettu `queuePaused` 语义）：引擎在
                    // `TurnFinished` 之后紧跟一条 `Status Idle`，所以自动发送放在
                    // 这里而不是 `TurnFinished`——否则同一批里随后的 `Status Idle`
                    // 会把刚置的 Running 覆盖回 Idle，下一条 Enter 就会走直发路径、
                    // 被引擎以「回合仍在运行」拒掉，留下幻影用户消息。
                    // 出错（失败回合 / 流关闭）时暂停队列，等用户点「继续发送」。
                    // 工作流运行期间由工作流独占会话，排队消息等它结束再发。
                    match effective_status {
                        SessionStatus::Idle => {
                            if !workflow_active && !self.queued_paused.contains(&session_id) {
                                self.dispatch_next_queued(&session_id, cx);
                            }
                        }
                        SessionStatus::Error
                            if self
                                .queued
                                .get(&session_id)
                                .is_some_and(|queue| !queue.is_empty()) =>
                        {
                            self.queued_paused.insert(session_id.clone());
                            self.persist_queued(&session_id);
                        }
                        _ => {}
                    }
                    // 工作流结束后，任何归属会话的 Idle 事件都可以顺带把主会话 /
                    // 已退休并行会话的排队消息派发出去（覆盖乱序完成的收缩场景）。
                    if effective_status == SessionStatus::Idle {
                        self.flush_retired_workflow_queues(None, cx);
                    }
                    reload = true;
                }
                EngineEvent::Ready {
                    session_id,
                    acp_session_id,
                    // 续接降级时引擎自己会发 Notice，这里不再重复提示。
                    resumed: _,
                } => {
                    if let Some(store) = self.store.as_ref() {
                        if let Err(error) = store.set_acp_session(&session_id, &acp_session_id) {
                            tracing::warn!(%error, "记录 Agent 会话 id 失败");
                        }
                    }
                }
                EngineEvent::Delta {
                    session_id,
                    thought,
                    text,
                } => {
                    self.chats
                        .entry(session_id)
                        .or_default()
                        .delta(thought, &text);
                }
                EngineEvent::Tool { session_id, tool } => {
                    let defaults = self.chat_defaults(cx);
                    self.chats
                        .entry(session_id)
                        .or_default()
                        .tool(tool, defaults);
                }
                EngineEvent::Permission {
                    session_id,
                    permission,
                } => {
                    let child = self.delegation_by_child.get(&session_id).cloned();
                    self.statuses
                        .insert(session_id.clone(), SessionStatus::WaitingApproval);
                    let chat = self.chats.entry(session_id.clone()).or_default();
                    chat.status = SessionStatus::WaitingApproval;
                    chat.permission(permission);
                    if let Some(delegation_id) = child {
                        self.set_delegation_message(&delegation_id, "等待审批");
                    }
                    self.notify_session_event(
                        &session_id,
                        "等待权限审批".to_string(),
                        |s| s.notify_on_permission,
                        cx,
                    );
                    reload = true;
                }
                EngineEvent::PermissionResolved {
                    session_id,
                    request_id,
                } => {
                    if let Some(chat) = self.chats.get_mut(&session_id) {
                        chat.permission_resolved(&request_id);
                    }
                }
                EngineEvent::QuestionRequest {
                    session_id,
                    request_id,
                    title,
                    message,
                    questions,
                    queue: _,
                } => {
                    let child = self.delegation_by_child.get(&session_id).cloned();
                    self.statuses
                        .insert(session_id.clone(), SessionStatus::WaitingApproval);
                    let chat = self.chats.entry(session_id.clone()).or_default();
                    chat.status = SessionStatus::WaitingApproval;
                    chat.question(QuestionCard {
                        request_id,
                        title,
                        message,
                        questions,
                    });
                    if let Some(delegation_id) = child {
                        self.set_delegation_message(&delegation_id, "等待回答");
                    }
                    self.notify_session_event(
                        &session_id,
                        "等待回答提问".to_string(),
                        |s| s.notify_on_question,
                        cx,
                    );
                    self.question_focus_pending = true;
                    reload = true;
                }
                EngineEvent::QuestionResolved {
                    session_id,
                    request_id,
                } => {
                    if let Some(chat) = self.chats.get_mut(&session_id) {
                        chat.question_resolved(&request_id);
                    }
                    self.drop_question_inputs(&session_id, &request_id);
                    if self
                        .chats
                        .get(&session_id)
                        .is_none_or(|chat| chat.questions.is_empty())
                    {
                        self.question_focus_pending = false;
                    }
                }
                EngineEvent::TurnFinished {
                    session_id,
                    usage,
                    duration_ms,
                    stop_reason,
                } => {
                    let child = self.delegation_by_child.get(&session_id).cloned();
                    let defaults = self.chat_defaults(cx);
                    if let Some(chat) = self.chats.get_mut(&session_id) {
                        chat.finished(usage, duration_ms, defaults);
                    }
                    self.notify_turn_finished(&session_id, duration_ms, cx);
                    self.on_workflow_turn_finished(&session_id, &stop_reason, cx);
                    self.maybe_spawn_turn_light_tasks(&session_id, cx);
                    if let Some(delegation_id) = child {
                        let parent_sid = self
                            .delegations
                            .get(&delegation_id)
                            .and_then(|c| c.delegation.parent_session_id.clone());
                        let summary = self
                            .chats
                            .get(&session_id)
                            .and_then(ChatState::last_assistant_text);
                        self.finish_delegation(
                            &delegation_id,
                            "done",
                            "已返回结果",
                            summary.as_deref(),
                            None,
                        );
                        if let Some(parent_sid) = parent_sid {
                            self.notify_session_event(
                                &parent_sid,
                                "子会话已完成".to_string(),
                                |s| s.notify_on_sub_sessions,
                                cx,
                            );
                        }
                    }
                }
                EngineEvent::History {
                    session_id,
                    messages,
                } => {
                    let child = self.delegation_by_child.get(&session_id).cloned();
                    let defaults = self.chat_defaults(cx);
                    self.chats
                        .entry(session_id.clone())
                        .or_default()
                        .history(messages, defaults);
                    if let Some(delegation_id) = child {
                        let summary = self
                            .chats
                            .get(&session_id)
                            .and_then(ChatState::last_assistant_text);
                        if let Some(summary) = summary {
                            self.update_delegation_summary(&delegation_id, &summary);
                        }
                    }
                    // 历史已落进对话流：从库里恢复的未暂停队列现在才真正派发。
                    self.maybe_dispatch_restored_queue(&session_id, cx);
                }
                EngineEvent::Mode {
                    session_id,
                    mode_id,
                } => {
                    if let Some(options) = self.options.get_mut(&session_id) {
                        options.current_mode = Some(mode_id.clone());
                    }
                    if let Some(chat) = self.chats.get_mut(&session_id) {
                        chat.mode = Some(mode_id);
                    }
                }
                EngineEvent::Notice {
                    session_id,
                    message,
                } => {
                    if let Some(chat) = self.chats.get_mut(&session_id) {
                        chat.notice(message);
                    }
                }
                EngineEvent::SteerOutcome {
                    session_id,
                    outcome,
                    error,
                } => {
                    let pending_id = self.pending_steer.remove(&session_id);
                    let accepted = error.is_none()
                        && matches!(
                            &outcome,
                            Some(
                                melody_engine::types::SteerResult::Delivered { .. }
                                    | melody_engine::types::SteerResult::Queued { .. }
                            )
                        );
                    let not_running = error.is_none()
                        && matches!(
                            &outcome,
                            Some(melody_engine::types::SteerResult::NotRunning)
                        );
                    let message = if let Some(error) = error {
                        format!("插话失败：{error}")
                    } else {
                        match outcome {
                            Some(melody_engine::types::SteerResult::Delivered { .. }) => {
                                "已插话，Agent 会在当前回合处理".to_string()
                            }
                            Some(melody_engine::types::SteerResult::Queued { position }) => {
                                format!("已排队（第 {position} 位），将在当前回合结束后处理")
                            }
                            Some(melody_engine::types::SteerResult::NotRunning) | None => {
                                "当前没有运行中的回合，未发送插话".to_string()
                            }
                        }
                    };
                    if let Some(chat) = self.chats.get_mut(&session_id) {
                        chat.notice(message);
                    }
                    if accepted {
                        // 引擎已接管这条消息（并发投递或内部排队），从本地队列摘掉，
                        // 避免回合结束后又被普通派发重复发送。
                        if let Some(id) = pending_id {
                            self.remove_queued_entry(&session_id, id);
                        }
                    } else if not_running && !self.queued_paused.contains(&session_id) {
                        // 引擎说没有运行中的回合：保留队列，按原有排队行为在空闲时派发。
                        self.dispatch_next_queued(&session_id, cx);
                    }
                }
                EngineEvent::ForkOutcome {
                    session_id,
                    outcome,
                    error,
                } => {
                    self.pending_fork.remove(&session_id);
                    let message = if let Some(error) = error {
                        format!("分叉失败：{error}（可用消息上的「分叉」复制本地历史）")
                    } else if let Some(result) = outcome {
                        let mut text = format!(
                            "已分叉会话（{}）· 新会话 {}",
                            result.method.label(),
                            result.session_id
                        );
                        if result.seed_prompt.is_some() {
                            text.push_str("；种子提示词未发送");
                        }
                        text
                    } else {
                        "分叉未返回结果".to_string()
                    };
                    if let Some(chat) = self.chats.get_mut(&session_id) {
                        chat.notice(message);
                    }
                }
                EngineEvent::Error {
                    session_id,
                    message,
                } => {
                    if session_id.is_empty() {
                        tracing::warn!(%message, "引擎启动失败");
                        self.engine_error = Some(message);
                    } else {
                        self.on_workflow_error(&session_id, &message, cx);
                        let child = self.delegation_by_child.get(&session_id).cloned();
                        if let Some(chat) = self.chats.get_mut(&session_id) {
                            chat.notice(message.clone());
                        }
                        self.notify_session_event(
                            &session_id,
                            format!("会话出错：{message}"),
                            |s| s.notify_on_error,
                            cx,
                        );
                        // 失败回合 / 流关闭：队列暂停，不往坏掉的会话里自动灌消息。
                        if self
                            .queued
                            .get(&session_id)
                            .is_some_and(|queue| !queue.is_empty())
                        {
                            self.queued_paused.insert(session_id.clone());
                            self.persist_queued(&session_id);
                        }
                        if let Some(delegation_id) = child {
                            let parent_sid = self
                                .delegations
                                .get(&delegation_id)
                                .and_then(|c| c.delegation.parent_session_id.clone());
                            self.finish_delegation(
                                &delegation_id,
                                "failed",
                                "子会话失败",
                                None,
                                Some(message.as_str()),
                            );
                            if let Some(parent_sid) = parent_sid {
                                self.notify_session_event(
                                    &parent_sid,
                                    format!("子会话失败：{message}"),
                                    |s| s.notify_on_sub_sessions,
                                    cx,
                                );
                            }
                        }
                    }
                }
                EngineEvent::Plan {
                    session_id,
                    entries,
                } => {
                    self.chats.entry(session_id).or_default().set_plan(entries);
                }
                EngineEvent::Commands {
                    session_id,
                    commands,
                } => {
                    self.chats
                        .entry(session_id)
                        .or_default()
                        .set_commands(commands);
                    // 命令列表可能是在用户已经敲了 `/` 之后才到的。
                    self.refresh_slash_state(cx);
                }
                EngineEvent::Fs(outcome) => self.apply_fs_outcome(outcome, cx),
                EngineEvent::Git(outcome) => {
                    if matches!(outcome, GitOutcome::Worktrees { .. }) {
                        if let Some(path) = self.pending_worktree.clone() {
                            // 先到的 `ListWorktrees` 响应里目录还不存在，不能当成创建完成。
                            if path.exists() {
                                self.pending_worktree = None;
                                self.open_workspace_session(path, cx);
                            }
                        }
                    }
                    self.apply_git_outcome(outcome, cx);
                }
                EngineEvent::WorkspaceError { action, message } => {
                    if action == "新建 Worktree" {
                        if self.pending_worktree.take().is_some() {
                            self.report_session_error(
                                &format!("新建 Worktree 失败：{message}"),
                                cx,
                            );
                        }
                        self.context_panel.pending_worktree_session = None;
                    }
                    self.apply_workspace_error(&action, &message);
                }
                EngineEvent::SwarmSnapshot {
                    session_id,
                    snapshot,
                } => {
                    if let Some(snap) = snapshot {
                        self.swarm_ui.snapshots.insert(session_id, snap);
                    } else {
                        self.swarm_ui.snapshots.remove(&session_id);
                    }
                }
                EngineEvent::SideChatLoaded {
                    session_id,
                    side_chat,
                    queue,
                } => {
                    if let Some(agent) = side_chat.answer_agent {
                        self.side_chat_ui
                            .answer_agents
                            .insert(session_id.clone(), agent);
                    }
                    self.side_chat_ui
                        .entries
                        .insert(session_id.clone(), side_chat.entries);
                    self.side_chat_ui.queues.insert(session_id, queue);
                }
                EngineEvent::SideChatEntryUpdated { session_id, entry } => {
                    let list = self.side_chat_ui.entries.entry(session_id).or_default();
                    if let Some(existing) = list.iter_mut().find(|item| item.id == entry.id) {
                        *existing = entry;
                    } else {
                        list.push(entry);
                    }
                }
                EngineEvent::SideChatQueueChanged { session_id, queue } => {
                    self.side_chat_ui.queues.insert(session_id, queue);
                }
            }
        }
        let busy = self.statuses.values().any(|status| {
            matches!(
                status,
                SessionStatus::Running | SessionStatus::WaitingApproval
            )
        });
        self.engine_busy.store(busy, Ordering::Relaxed);
        if reload {
            self.reload(cx);
        }
        cx.notify();
    }

    /// Agent 是否在设置里被禁用（禁用项不参与自动探测与「默认 Agent」）。
    fn agent_enabled(&self, id: &str) -> bool {
        !self
            .agents_settings
            .disabled
            .iter()
            .any(|known| known == id)
    }

    /// 可自动选用的 Agent：已安装、未禁用、上次能起来。
    fn usable_agent(&self, id: &str) -> bool {
        self.agent_enabled(id)
            && self
                .agents
                .iter()
                .any(|agent| agent.id == id && agent.installed)
    }

    /// 当前 Composer 选中的 Agent：显式选择 > 设置里的默认 > 探测可用 > 第一个预设。
    pub(super) fn composer_agent_id(&self, cx: &App) -> String {
        let selected = self
            .app_state
            .read(cx)
            .workbench()
            .composer_agent_id
            .clone();
        let default = self.agents_settings.default_agent.clone();
        selected
            .filter(|id| self.usable_agent(id))
            .or_else(|| default.filter(|id| self.usable_agent(id)))
            .or_else(|| {
                self.auto_agent_id
                    .clone()
                    .filter(|id| self.usable_agent(id))
            })
            // 探测还没回来的空窗：至少别选一个「装了但上次起不来」的。
            .or_else(|| {
                self.agents
                    .iter()
                    .find(|agent| {
                        self.agent_enabled(&agent.id)
                            && agent.installed
                            && !self.agent_probe_errors.contains_key(&agent.id)
                    })
                    .map(|agent| agent.id.clone())
            })
            .or_else(|| {
                self.agents
                    .iter()
                    .find(|agent| self.agent_enabled(&agent.id) && agent.installed)
                    .map(|agent| agent.id.clone())
            })
            .or_else(|| self.agents.first().map(|agent| agent.id.clone()))
            .unwrap_or_else(|| "claude-code".to_string())
    }

    /// 设置变化后把自定义 Agent 推给引擎，并让旧探测结论失效。
    fn apply_agent_settings(&mut self, cx: &mut Context<Self>) {
        self.probe_attempts.clear();
        self.agent_probe_errors.clear();
        if let Some(handle) = self.engine.borrow().as_ref() {
            handle.send(EngineCmd::SetAgents {
                agents: agent_presets(&self.agents_settings),
            });
        }
        self.probe_all_agents(cx);
        cx.notify();
    }

    /// MCP 服务器配置变化后推给引擎；下次建会话时按新列表注入。
    fn apply_mcp_servers(&mut self) {
        if let Some(handle) = self.engine.borrow().as_ref() {
            handle.send(EngineCmd::SetMcpServers {
                servers: mcp_server_configs(&self.mcp_servers),
            });
        }
    }

    /// 读某个主会话的委托表，恢复卡片；每个会话只读一次。
    fn load_delegations(&mut self, parent_id: &str) {
        if !self.delegations_loaded.insert(parent_id.to_string()) {
            return;
        }
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let rows = match store.list_delegations(parent_id) {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(%error, "读取委托记录失败");
                return;
            }
        };
        for delegation in rows {
            if let Some(child_id) = delegation.child_session_id.clone() {
                self.delegation_by_child
                    .insert(child_id.clone(), delegation.id.clone());
                if let Ok(Some(child)) = store.get_session(&child_id) {
                    self.child_sessions.entry(child_id).or_insert(child);
                }
            }
            let id = delegation.id.clone();
            self.delegations
                .insert(id.clone(), DelegationCard { delegation });
            self.chats
                .entry(parent_id.to_string())
                .or_default()
                .push_delegation(id);
        }
        if !self.delegations.is_empty() {
            // 卡片状态列由事件推进，这里只负责把已有卡片挂回对话流。
        }
    }

    /// 从 Composer 发起一次委派：新建子会话，把当前输入作为子任务发过去。
    fn start_delegation(
        &mut self,
        target_agent_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = self.composer_state(cx).read(cx).value().trim().to_string();
        if text.is_empty() || self.engine.borrow().is_none() {
            return;
        }
        // 草稿会话还没落库：子会话要挂一个真实存在的父 id。
        if self.draft_session.is_some() {
            self.flush_draft_session(cx);
        }
        let Some(parent) = self.active_session().cloned() else {
            return;
        };
        if parent.parent_session_id.is_some() {
            self.chats
                .entry(parent.id.clone())
                .or_default()
                .notice("委派会话里不能再发起委派".to_string());
            cx.notify();
            return;
        }
        if matches!(
            self.statuses.get(&parent.id),
            Some(SessionStatus::Running | SessionStatus::WaitingApproval)
        ) {
            self.chats
                .entry(parent.id.clone())
                .or_default()
                .notice("当前回合结束后再委派".to_string());
            cx.notify();
            return;
        }
        if !self.usable_agent(&target_agent_id) {
            self.chats
                .entry(parent.id.clone())
                .or_default()
                .notice("这个 Agent 不可用（未安装或被禁用）".to_string());
            cx.notify();
            return;
        }
        let Some(workspace) = self.workspace_cwd() else {
            return;
        };
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let agent_name = self
            .agents
            .iter()
            .find(|agent| agent.id == target_agent_id)
            .map(|agent| agent.name.clone())
            .unwrap_or_else(|| target_agent_id.clone());
        let title = format!("委派 · {agent_name} · {}", truncate_chars(&text, 16));
        let mut child = Session::new(&parent.workspace_id, &target_agent_id, title);
        child.parent_session_id = Some(parent.id.clone());
        if let Err(error) = store.insert_session(&child) {
            tracing::warn!(%error, "创建委派会话失败");
            return;
        }
        let mut delegation = Delegation::new(agents_db::new_id(), &target_agent_id, &text);
        delegation.parent_session_id = Some(parent.id.clone());
        delegation.workspace_id = Some(parent.workspace_id.clone());
        delegation.agent_name = agent_name;
        delegation.child_session_id = Some(child.id.clone());
        delegation.status = "running".to_string();
        delegation.message = Some("已派出".to_string());
        delegation.depth = 1;
        if let Err(error) = store.insert_delegation(&delegation) {
            tracing::warn!(%error, "登记委派失败");
            return;
        }
        let delegation_id = delegation.id.clone();
        self.delegation_by_child
            .insert(child.id.clone(), delegation_id.clone());
        self.child_sessions.insert(child.id.clone(), child.clone());
        self.delegations
            .insert(delegation_id.clone(), DelegationCard { delegation });
        self.chats
            .entry(parent.id.clone())
            .or_default()
            .push_delegation(delegation_id);
        let key = SessionKey {
            session_id: child.id.clone(),
            workspace,
            agent_id: target_agent_id,
            acp_session_id: None,
            model: None,
            mode: None,
            effort: None,
        };
        if let Some(handle) = self.engine.borrow().as_ref() {
            handle.send(EngineCmd::SendPrompt {
                session: key,
                text: text.clone(),
            });
        }
        self.statuses
            .insert(child.id.clone(), SessionStatus::Running);
        self.composer_state(cx)
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.attached_files.clear();
        self.attached_images.clear();
        cx.notify();
    }

    /// 更新一张委派卡片的说明文字。
    fn set_delegation_message(&mut self, id: &str, message: &str) {
        if let Some(card) = self.delegations.get_mut(id) {
            card.delegation.message = Some(message.to_string());
        }
    }

    /// 结果摘要只在为空时写入（历史到达可能晚于回合结束）。
    fn update_delegation_summary(&mut self, id: &str, summary: &str) {
        if let Some(card) = self.delegations.get_mut(id) {
            if card.delegation.result_summary.is_none() {
                card.delegation.result_summary = Some(summary.to_string());
            }
        }
    }

    /// 写卡片与数据库的终态（已终态的行不会被改写）。
    fn finish_delegation(
        &mut self,
        id: &str,
        status: &str,
        message: &str,
        result_summary: Option<&str>,
        error: Option<&str>,
    ) {
        let Some(card) = self.delegations.get_mut(id) else {
            return;
        };
        if card.delegation.terminal() {
            return;
        }
        card.delegation.status = status.to_string();
        card.delegation.message = Some(message.to_string());
        card.delegation.percent = if status == "done" {
            100
        } else {
            card.delegation.percent
        };
        if let Some(summary) = result_summary {
            card.delegation.result_summary = Some(summary.to_string());
        }
        if let Some(error) = error {
            card.delegation.error = Some(error.to_string());
        }
        if let Some(store) = self.store.as_ref() {
            if let Err(error) = store.finish_delegation(id, status, message, result_summary, error)
            {
                tracing::warn!(%error, "写入委派终态失败");
            }
        }
    }

    /// 停止一次仍在运行的委派。
    fn cancel_delegation(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(child) = self
            .delegations
            .get(id)
            .and_then(|card| card.delegation.child_session_id.clone())
        else {
            return;
        };
        if let Some(handle) = self.engine.borrow().as_ref() {
            handle.send(EngineCmd::CancelTurn {
                session_id: child.clone(),
            });
        }
        self.finish_delegation(id, "cancelled", "已停止", None, None);
        cx.notify();
    }

    /// 打开委派子会话（不进侧栏，靠 `child_sessions` 兜底）。
    fn open_delegation(&mut self, id: &str, cx: &mut Context<Self>) {
        self.reveal_delegation(id, cx);
    }

    /// 点击子智能体栏的一行：切到对应子会话；子会话不在内存里时回库补读，
    /// 仍找不到则留在当前会话并给出诚实提示。
    fn reveal_delegation(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(delegation) = self.delegations.get(id).map(|card| card.delegation.clone()) else {
            return;
        };
        let parent_id = self.active_session.clone();
        let note = |view: &mut Self, text: &str, cx: &mut Context<Self>| {
            if let Some(parent) = parent_id.as_deref() {
                view.chats
                    .entry(parent.to_string())
                    .or_default()
                    .set_subagent_note(text.to_string());
            }
            cx.notify();
        };
        let Some(child_id) = delegation.child_session_id.clone() else {
            note(self, "子会话不可用：这条委派没有关联的子会话", cx);
            return;
        };
        if self.session_by_id(&child_id).is_none() {
            let fetched = self
                .store
                .as_ref()
                .map(|store| store.get_session(&child_id));
            match fetched {
                Some(Ok(Some(child))) => {
                    self.child_sessions.insert(child_id.clone(), child);
                }
                Some(Ok(None)) | None => {
                    note(self, "子会话不可用：找不到对应的子会话（可能已被删除）", cx);
                    return;
                }
                Some(Err(error)) => {
                    tracing::warn!(%error, "读取委派子会话失败");
                    note(self, "子会话不可用：读取子会话失败", cx);
                    return;
                }
            }
        }
        let workspace_id = delegation
            .workspace_id
            .clone()
            .or_else(|| {
                self.session_by_id(&child_id)
                    .map(|session| session.workspace_id.clone())
            })
            .or_else(|| self.active_workspace.clone());
        let Some(workspace_id) = workspace_id else {
            note(self, "子会话不可用：缺少工作区信息", cx);
            return;
        };
        if let Some(parent) = parent_id.as_deref() {
            if let Some(chat) = self.chats.get_mut(parent) {
                chat.clear_subagent_note();
            }
        }
        self.select_session(&workspace_id, &child_id, cx);
    }

    /// 当前会话的子智能体栏模型：只收本会话的委托，直接读取内存里的
    /// `delegations`，插入 / 结束事件改写后下一帧即反映。
    fn subagent_bar_model(&self, session_id: &str) -> SubagentBarModel {
        let inputs = self.delegations.values().filter_map(|card| {
            let delegation = &card.delegation;
            (delegation.parent_session_id.as_deref() == Some(session_id)).then(|| {
                let child_title = delegation
                    .child_session_id
                    .as_deref()
                    .and_then(|child_id| self.session_by_id(child_id))
                    .map(|session| session.title.as_str());
                SubagentBarInput {
                    delegation,
                    child_title,
                }
            })
        });
        build_subagent_bar(session_id, inputs)
    }

    /// 暂存一段真实选区文本（空选不覆盖已有暂存）。
    fn set_pending_quote_selection(&mut self, session_id: &str, role: MessageRole, text: &str) {
        let Some(chip) = QuoteChip::new(text, role) else {
            return;
        };
        self.pending_quote_selection = Some(PendingQuoteSelection {
            session_id: session_id.to_string(),
            role,
            text: chip.text().to_string(),
        });
    }

    /// 点击空白 / 取消选区后撤掉待引用条。
    fn clear_pending_quote_selection(&mut self, session_id: &str) {
        if self
            .pending_quote_selection
            .as_ref()
            .is_some_and(|pending| pending.session_id == session_id)
        {
            self.pending_quote_selection = None;
        }
    }

    /// 把焦点还给当前会话的 Composer 输入框（引用 / 移除引用后可直接打字）。
    fn focus_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let composer = self.composer_state(cx);
        let focus = composer.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.composer_focused = true;
    }

    /// 对话流容器收到左键按下：如果同一位置刚有消息块记录起点，就把它收进
    /// 本次拖动；否则视为从空白处开始，起点角色等进入第一个消息块再补。
    fn begin_selection_drag(&mut self, session_id: &str, position: Point<Pixels>) {
        let matched = self
            .selection_press
            .take()
            .filter(|press| press.session_id == session_id && press.position == position);
        let mut drag = SelectionDrag::new(session_id);
        if let Some(press) = matched {
            drag.note_role(press.role);
        }
        self.selection_drag = Some(drag);
    }

    /// 拖动经过消息块时记录其角色（跨角色选区最终标为中性「对话」）。
    fn note_selection_role(&mut self, session_id: &str, role: MessageRole) {
        if let Some(drag) = self.selection_drag.as_mut() {
            if drag.session_id == session_id {
                drag.note_role(role);
            }
        }
    }

    /// 松开左键后结束本次拖动并返回选区来源角色；没有起点信息时中性标注。
    fn finish_selection_drag(&mut self, session_id: &str) -> MessageRole {
        self.selection_press = None;
        self.selection_drag
            .take()
            .filter(|drag| drag.session_id == session_id)
            .map(|drag| drag.resolved_role())
            .unwrap_or(MessageRole::Conversation)
    }

    /// 把暂存的选区收成 Composer 引用芯片，清掉窗口选区并把焦点还给 Composer。
    fn quote_pending_selection(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self.pending_quote_selection.take() else {
            return;
        };
        if pending.session_id != session_id {
            return;
        }
        let Some(chip) = QuoteChip::new(&pending.text, pending.role) else {
            return;
        };
        self.composer_quote = Some((session_id.to_string(), chip));
        TextSelection::clear(window, cx);
        self.focus_composer(window, cx);
        cx.notify();
    }

    /// 关闭待引用条并清掉选区。
    fn dismiss_pending_quote_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_quote_selection = None;
        TextSelection::clear(window, cx);
        cx.notify();
    }

    /// 移除 Composer 的引用芯片（Esc / 关闭按钮），返回是否确实移除了。
    fn clear_composer_quote(&mut self, session_id: &str) -> bool {
        remove_quote_for_session(&mut self.composer_quote, session_id)
    }

    /// 执行一次对话流复制（消息或代码块）：点击时才提取与归一化正文，
    /// 渲染帧只做无分配的「能否复制」检查。
    fn apply_copy_target(
        &mut self,
        session_id: &str,
        target: CopyTarget,
        code: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let payload = {
            let Some(chat) = self.chats.get(session_id) else {
                return;
            };
            match target {
                CopyTarget::UserMessage { block } => match chat.blocks.get(block) {
                    Some(Block::User { text, .. }) => copy_action::message_copy_payload(text),
                    _ => None,
                },
                CopyTarget::AssistantMessage { block } => match chat.blocks.get(block) {
                    Some(Block::Assistant(assistant)) => {
                        copy_action::message_copy_payload(&assistant.text)
                    }
                    _ => None,
                },
                CopyTarget::CodeBlock { .. } => {
                    code.as_deref().and_then(copy_action::code_copy_payload)
                }
                CopyTarget::ToolInput { block } => match chat.blocks.get(block) {
                    Some(Block::Tool { view, .. }) => view
                        .input
                        .as_deref()
                        .and_then(copy_action::tool_copy_payload),
                    _ => None,
                },
                CopyTarget::ToolOutput { block } => match chat.blocks.get(block) {
                    Some(Block::Tool { view, .. }) => view
                        .output
                        .as_deref()
                        .and_then(copy_action::tool_copy_payload),
                    _ => None,
                },
                CopyTarget::ToolContent { block } => match chat.blocks.get(block) {
                    Some(Block::Tool { view, .. }) => copy_action::tool_copy_payload(&view.content),
                    _ => None,
                },
            }
        };
        let outcome = match payload {
            Some(payload) => {
                if payload.truncated {
                    tracing::debug!(
                        chars = payload.text.chars().count(),
                        "复制内容超过长度上限，已截断"
                    );
                }
                copy_action::write_clipboard_checked(cx, &payload.text)
            }
            None => CopyOutcome::Empty,
        };
        let now = Instant::now();
        let Some(chat) = self.chats.get_mut(session_id) else {
            return;
        };
        let (generation, phase) = chat.record_copy(target, outcome, now);
        if phase != CopyPhase::Idle {
            let session = session_id.to_string();
            let duration = copy_action::feedback_duration(phase);
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(duration).await;
                let _ = this.update(cx, |view, cx| {
                    view.expire_copy_feedback(&session, target, generation, cx);
                });
            })
            .detach();
        }
        cx.notify();
    }

    /// 复制反馈到时收起：只清掉同一代次，期间再次复制会重新计时。
    fn expire_copy_feedback(
        &mut self,
        session_id: &str,
        target: CopyTarget,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(chat) = self.chats.get_mut(session_id) else {
            return;
        };
        if chat.expire_copy(target, generation) {
            cx.notify();
        }
    }

    /// 消费 TextView 链接点击队列：下一次渲染时弹出确认框。
    fn drain_link_clicks(&mut self) {
        let clicks = {
            let mut queue = self
                .link_clicks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut *queue)
        };
        for (_, url) in clicks {
            self.link_confirm = Some(LinkConfirmState::new(&url));
        }
    }

    pub(super) fn send_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_send = false;
        // 先记住本条消息来自哪个输入框：草稿会话发出首条消息后 `composer_state`
        // 会切到贴底 Composer，晚了就清错输入框。
        let composer = self.composer_state(cx);
        let raw_text = composer.read(cx).value().trim().to_string();
        if raw_text.is_empty() || self.engine.borrow().is_none() {
            return;
        }
        // 第一条消息这一刻才把草稿会话写进库：左栏此时才需要它。
        self.flush_draft_session(cx);
        let (Some(session), Some(workspace)) =
            (self.active_session().cloned(), self.workspace_cwd())
        else {
            return;
        };
        // 运行中按 Enter 不再丢弃：按「设置 → 对话 → 运行中发送方式」排队或插话。
        // 工作流运行期间同样入队，避免用户消息插进步骤之间。
        let workflow_active = self
            .workflow_run
            .as_ref()
            .is_some_and(|runner| runner.owns_session(&session.id) && runner.is_active());
        let running = workflow_active
            || matches!(
                self.statuses.get(&session.id),
                Some(SessionStatus::Running | SessionStatus::WaitingApproval)
            );
        if running && self.app_state.read(cx).chat_settings().running_send == RunningSendMode::Steer
        {
            self.send_prompt_now(window, cx);
            return;
        }
        // 引用芯片随本条消息一起发送：作为带来源的 Markdown 引用块拼进提示词。
        let pending_quote = take_quote_for_session(&mut self.composer_quote, &session.id);
        let text = match &pending_quote {
            Some(chip) => chip.prompt_text(&raw_text),
            None => raw_text,
        };
        if running {
            let id = self.next_queue_id();
            let files = std::mem::take(&mut self.attached_files);
            let images = std::mem::take(&mut self.attached_images);
            self.queued
                .entry(session.id.clone())
                .or_default()
                .push_back(QueuedPrompt {
                    id,
                    text,
                    files,
                    images,
                });
            self.persist_queued(&session.id);
            composer.update(cx, |state, cx| state.set_value("", window, cx));
            cx.notify();
            return;
        }
        let files = std::mem::take(&mut self.attached_files);
        let images = std::mem::take(&mut self.attached_images);
        if !self.dispatch_prompt(&session, workspace, text, &files, &images, cx) {
            // 引擎没接上：保持原行为，不吞输入也不丢附件 / 引用芯片。
            self.attached_files = files;
            self.attached_images = images;
            if let Some(chip) = pending_quote {
                self.composer_quote = Some((session.id.clone(), chip));
            }
            return;
        }
        composer.update(cx, |state, cx| state.set_value("", window, cx));
    }

    /// 是否有可发送的内容（正文或附件芯片）：空输入时长按发送键不弹菜单。
    fn has_composer_content(&self, cx: &App) -> bool {
        !self.composer_state(cx).read(cx).value().trim().is_empty()
            || !self.attached_files.is_empty()
            || !self.attached_images.is_empty()
    }

    /// 「立即发送」：空闲时按既有规则派发；运行中按既有规则插话（`SteerPrompt`），
    /// 无法插话（带附件 / 工作流 / 上一次引导仍在途）时退回既有排队规则，不丢消息。
    pub(super) fn send_prompt_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_send = false;
        let composer = self.composer_state(cx);
        let raw_text = composer.read(cx).value().trim().to_string();
        if raw_text.is_empty() || self.engine.borrow().is_none() {
            return;
        }
        self.flush_draft_session(cx);
        let (Some(session), Some(workspace)) =
            (self.active_session().cloned(), self.workspace_cwd())
        else {
            return;
        };
        let pending_quote = take_quote_for_session(&mut self.composer_quote, &session.id);
        let text = match &pending_quote {
            Some(chip) => chip.prompt_text(&raw_text),
            None => raw_text,
        };
        let workflow_active = self
            .workflow_run
            .as_ref()
            .is_some_and(|runner| runner.owns_session(&session.id) && runner.is_active());
        let running = workflow_active
            || matches!(
                self.statuses.get(&session.id),
                Some(SessionStatus::Running | SessionStatus::WaitingApproval)
            );
        let files = std::mem::take(&mut self.attached_files);
        let images = std::mem::take(&mut self.attached_images);
        if running {
            let can_steer = !workflow_active
                && files.is_empty()
                && images.is_empty()
                && !self.pending_steer.contains_key(&session.id);
            if can_steer {
                // 复用既有排队引导路径：先入队拿到真实 id，再交给 `steer_queued`。
                // `Delivered/Queued` 会摘掉队列项，`NotRunning` / 错误则保留它，
                // 走既有空闲派发或等回合结束，不会像无 id 直接插话那样丢文本。
                let id = self.next_queue_id();
                self.queued
                    .entry(session.id.clone())
                    .or_default()
                    .push_back(QueuedPrompt {
                        id,
                        text,
                        files: Vec::new(),
                        images: Vec::new(),
                    });
                self.persist_queued(&session.id);
                self.steer_queued(&session.id, id, cx);
                composer.update(cx, |state, cx| state.set_value("", window, cx));
                cx.notify();
                return;
            }
            let id = self.next_queue_id();
            self.queued
                .entry(session.id.clone())
                .or_default()
                .push_back(QueuedPrompt {
                    id,
                    text,
                    files,
                    images,
                });
            self.persist_queued(&session.id);
            composer.update(cx, |state, cx| state.set_value("", window, cx));
            cx.notify();
            return;
        }
        if !self.dispatch_prompt(&session, workspace, text, &files, &images, cx) {
            self.attached_files = files;
            self.attached_images = images;
            if let Some(chip) = pending_quote {
                self.composer_quote = Some((session.id.clone(), chip));
            }
            return;
        }
        composer.update(cx, |state, cx| state.set_value("", window, cx));
    }

    /// 「排队」：即使会话空闲也把当前输入放进既有队列；空闲入队按暂停态处理，
    /// 排队卡片如实说明不会自动发送，点「继续发送」才发出。
    pub(super) fn enqueue_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_send = false;
        let composer = self.composer_state(cx);
        let raw_text = composer.read(cx).value().trim().to_string();
        if raw_text.is_empty() || self.engine.borrow().is_none() {
            return;
        }
        self.flush_draft_session(cx);
        let Some(session) = self.active_session().cloned() else {
            return;
        };
        let pending_quote = take_quote_for_session(&mut self.composer_quote, &session.id);
        let text = match &pending_quote {
            Some(chip) => chip.prompt_text(&raw_text),
            None => raw_text,
        };
        let files = std::mem::take(&mut self.attached_files);
        let images = std::mem::take(&mut self.attached_images);
        let workflow_active = self
            .workflow_run
            .as_ref()
            .is_some_and(|runner| runner.owns_session(&session.id) && runner.is_active());
        let running = workflow_active
            || matches!(
                self.statuses.get(&session.id),
                Some(SessionStatus::Running | SessionStatus::WaitingApproval)
            );
        let id = self.next_queue_id();
        self.queued
            .entry(session.id.clone())
            .or_default()
            .push_back(QueuedPrompt {
                id,
                text,
                files,
                images,
            });
        if !running {
            self.queued_paused.insert(session.id.clone());
        }
        self.persist_queued(&session.id);
        composer.update(cx, |state, cx| state.set_value("", window, cx));
        cx.notify();
    }

    /// 按下发送键：启动 450ms 计时；空输入不弹菜单。
    pub(super) fn begin_send_hold(&mut self, origin: SendOrigin, cx: &mut Context<Self>) {
        if self.send_click_suppressed {
            // 菜单打开时再次按在发送键上：外部按下处理已收起菜单并标记本次点击，
            // 这里不再重新计时，等松手后的点击被 `on_send_click` 吞掉。
            return;
        }
        if !self.has_composer_content(cx) {
            return;
        }
        if self.send_hold.is_menu_open() {
            // 菜单开着时再按一次发送键：只收起菜单，随后的点击不得发送。
            self.cancel_send_menu(cx);
            self.send_click_suppressed = true;
            return;
        }
        self.send_click_suppressed = false;
        self.send_hold.press();
        self.send_hold_seq = self.send_hold_seq.wrapping_add(1);
        let seq = self.send_hold_seq;
        self.send_menu_origin = Some(origin);
        self.send_menu_session = self.active_session.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(outline::HOLD_MS).await;
            let _ = this.update(cx, |view, cx| view.send_hold_elapsed(seq, cx));
        })
        .detach();
        cx.notify();
    }

    fn send_hold_elapsed(&mut self, seq: u64, cx: &mut Context<Self>) {
        if seq != self.send_hold_seq {
            return;
        }
        if self.send_hold.tick(outline::HOLD_MS) {
            cx.notify();
        }
    }

    /// 松手：阈值前是普通点击（随后的 `on_click` 照旧发送），菜单打开时吞掉点击。
    pub(super) fn release_send_hold(&mut self, cx: &mut Context<Self>) {
        match self.send_hold.release() {
            outline::HoldRelease::Click => {
                self.send_hold_seq = self.send_hold_seq.wrapping_add(1);
            }
            outline::HoldRelease::Suppress | outline::HoldRelease::Idle => {}
        }
        cx.notify();
    }

    /// 跟踪发送键的悬停进出：只有从悬停中真正离开才取消阈值前的长按计时，
    /// 忽略首次布局 / 鼠标按下时附带的无悬停通知。
    pub(super) fn set_send_button_hover(&mut self, hovered: bool, cx: &mut Context<Self>) {
        let left = self.send_button_hovered && !hovered;
        self.send_button_hovered = hovered;
        if left {
            self.cancel_send_hold_out(cx);
        }
    }

    /// 指针在阈值前离开发送键 / 松开在按钮外：取消计时，不算点击。
    pub(super) fn cancel_send_hold_out(&mut self, cx: &mut Context<Self>) {
        // 按下被拦下的那一次若没有形成点击，松手在按钮外或指针离开时清掉抑制标记。
        self.send_click_suppressed = false;
        if self.send_hold.is_pressing() {
            self.send_hold.cancel_press();
            self.send_hold_seq = self.send_hold_seq.wrapping_add(1);
            cx.notify();
        }
    }

    /// 发送菜单外部按下：关闭菜单（不触发发送）。若这次按下正落在发送键上，
    /// 记下抑制标记，让随后的 `begin_send_hold` 不再计时、`on_send_click` 吞掉点击。
    pub(super) fn cancel_send_hold_on_outside_press(&mut self, cx: &mut Context<Self>) {
        if self.send_hold.is_menu_open() && self.send_button_hovered {
            self.send_click_suppressed = true;
        }
        self.cancel_send_menu(cx);
    }

    /// 发送键点击：菜单打开时只吞掉这次点击；否则保持既有 `send_prompt` 行为。
    pub(super) fn on_send_click(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.send_click_suppressed {
            self.send_click_suppressed = false;
            return;
        }
        if self.send_hold.is_menu_open() {
            return;
        }
        self.send_hold.cancel();
        self.send_hold_seq = self.send_hold_seq.wrapping_add(1);
        self.send_prompt(window, cx);
    }

    /// 菜单项点击：应用选择并播放有限的退出过渡。
    fn choose_send_menu(
        &mut self,
        choice: SendMenuChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(choice) = self.send_hold.choose(choice) else {
            return;
        };
        self.send_hold_seq = self.send_hold_seq.wrapping_add(1);
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        self.send_menu_presence
            .set_open(false, Instant::now(), reduce_motion);
        let same_session = self.send_menu_session == self.active_session;
        match choice {
            SendMenuChoice::Cancel => {}
            SendMenuChoice::SendNow if same_session => self.send_prompt_now(window, cx),
            SendMenuChoice::Queue if same_session => self.enqueue_prompt(window, cx),
            _ => {}
        }
        cx.notify();
    }

    /// Esc / 切会话：关闭菜单、取消计时，并收起菜单的有限退场过渡。
    fn cancel_send_menu(&mut self, cx: &mut Context<Self>) {
        if !(self.send_hold.is_menu_open() || self.send_hold.is_pressing()) {
            return;
        }
        self.send_hold.cancel();
        self.send_hold_seq = self.send_hold_seq.wrapping_add(1);
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        self.send_menu_presence
            .set_open(false, Instant::now(), reduce_motion);
        cx.notify();
    }

    /// 会话切换时清掉残余长按 / 菜单状态。
    fn reset_send_hold(&mut self, cx: &mut Context<Self>) {
        self.send_click_suppressed = false;
        self.cancel_send_menu(cx);
    }

    /// 展开 / 收起大纲面板：驱动有限显隐过渡，reduce_motion 下瞬切。
    fn toggle_outline(&mut self, cx: &mut Context<Self>) {
        self.outline_open = !self.outline_open;
        self.outline_hover_card_open = false;
        self.outline_hover_scroll_anim = None;
        self.outline_hover_last_synced = None;
        self.outline_hover_from_list = false;
        self.outline_on_rail = false;
        self.outline_on_card = false;
        self.outline_hover_timer_seq = self.outline_hover_timer_seq.wrapping_add(1);
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let now = Instant::now();
        self.outline_hover_card_presence
            .set_open(false, now, reduce_motion);
        self.outline_presence
            .set_open(self.outline_open, now, reduce_motion);
        cx.notify();
    }

    /// 指针停在大纲窄轨上 150ms 后自动弹出悬浮目录卡（对齐 Kettu `LIST_AFTER_MS = 150`）。
    fn schedule_outline_hover_open(&mut self, cx: &mut Context<Self>) {
        self.outline_on_rail = true;
        self.outline_hover_timer_seq = self.outline_hover_timer_seq.wrapping_add(1);
        if self.outline_hover_card_open {
            return;
        }
        let seq = self.outline_hover_timer_seq;
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            let _ = weak.update(cx, |view, cx| {
                if view.outline_hover_timer_seq == seq
                    && !view.outline_open
                    && (view.outline_on_rail || view.outline_on_card)
                {
                    view.outline_hover_card_open = true;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 指针同时离开窄轨与浮层卡 220ms 后收起（对齐 Kettu `LIST_CLOSE_MS = 220`）。
    fn schedule_outline_hover_close(&mut self, cx: &mut Context<Self>) {
        self.outline_hover_timer_seq = self.outline_hover_timer_seq.wrapping_add(1);
        let seq = self.outline_hover_timer_seq;
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(220))
                .await;
            let _ = weak.update(cx, |view, cx| {
                if view.outline_hover_timer_seq == seq
                    && !view.outline_on_rail
                    && !view.outline_on_card
                {
                    let changed =
                        view.outline_hover_card_open || view.outline_hovered.take().is_some();
                    view.outline_hover_card_open = false;
                    view.outline_hover_scroll_anim = None;
                    view.outline_hover_last_synced = None;
                    view.outline_hover_from_list = false;
                    if changed {
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// 点击大纲条目：暂停自动贴底并平滑滚动到目标块（对齐 Kettu `use-jump.ts`），
    /// `reduce_motion` 或首帧未量到位置时瞬跳；用户手动滚轮可立即打断。
    fn jump_to_outline(&mut self, index: usize, block: usize, cx: &mut Context<Self>) {
        let Some(session_id) = self.active_session.clone() else {
            return;
        };
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let Some(chat) = self.chats.get_mut(&session_id) else {
            return;
        };
        if block >= chat.blocks.len() {
            return;
        }
        chat.stick = false;
        chat.unseen = false;
        let from_down = -f32::from(chat.scroll.offset().y);
        let max_down = f32::from(chat.scroll.max_offset().y).max(0.0);
        let viewport_top = f32::from(chat.scroll.bounds().top());
        let smooth_target = if !reduce_motion {
            chat.scroll.bounds_for_item(block).map(|bounds| {
                let delta = (f32::from(bounds.top()) - viewport_top) - 14.0;
                (from_down + delta).clamp(0.0, max_down)
            })
        } else {
            None
        };
        if let Some(to_down) = smooth_target.filter(|to| (to - from_down).abs() >= 1.0) {
            let dist = (to_down - from_down).abs();
            let ms = (260.0 + (dist / 12.0).min(260.0)) as u64;
            self.jump_scroll = Some(SmoothScrollAnim {
                session_id,
                target_block: block,
                from_y: from_down,
                to_y: to_down,
                last_set_y: from_down,
                started_at: Instant::now(),
                duration: Duration::from_millis(ms),
            });
        } else {
            self.jump_scroll = None;
            chat.scroll.scroll_to_top_of_item(block);
        }
        self.outline_active = index;
        self.outline_hover_card_open = false;
        self.outline_hover_scroll_anim = None;
        self.outline_hover_last_synced = None;
        self.outline_hover_from_list = false;
        self.outline_on_rail = false;
        self.outline_on_card = false;
        self.outline_hover_timer_seq = self.outline_hover_timer_seq.wrapping_add(1);
        // 跳转后收起到窄轨，避免展开的浮层卡继续盖住跳到的正文。
        if self.outline_open {
            self.outline_open = false;
            self.outline_presence
                .set_open(false, Instant::now(), reduce_motion);
        }
        cx.notify();
    }

    /// 大纲面板：默认收起为左侧窄轨（不遮挡对话正文），点击展开为紧凑浮层卡；
    /// 条目高亮当前阅读段，点击 / 键盘激活可跳转到对应块。
    fn render_outline_panel(
        &mut self,
        weak: &WeakEntity<Self>,
        outline: &Outline,
        now: Instant,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = Palette::from_app(cx);
        let typography = self.typography(cx);
        let Palette {
            border,
            panel,
            muted,
            foreground,
            hover,
            primary,
            ..
        } = palette;
        let expanded = self.outline_presence.is_mounted(now);
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let tz_offset = super::home::local_utc_offset_seconds();
        let turn_count = outline
            .entries
            .iter()
            .filter(|entry| entry.kind == outline::OutlineKind::Prompt)
            .count();
        let head_label = if turn_count > 0 {
            format!("共 {turn_count} 轮")
        } else {
            format!("共 {} 项", outline.count_label())
        };
        if !expanded {
            let reduce_motion = self.app_state.read(cx).reduce_motion();
            let rail_open = self.outline_hovered.is_some() || self.outline_hover_card_open;
            self.outline_hover_progress.retarget(
                if rail_open { 1.0 } else { 0.0 },
                now,
                reduce_motion,
            );
            self.outline_hover_card_presence.set_open(
                self.outline_hover_card_open,
                now,
                reduce_motion,
            );
            let mut any_running = self.outline_hover_progress.is_running(now)
                || self.outline_hover_card_presence.is_running(now);
            let hover_t = self
                .outline_hover_progress
                .value_at_eased(now, crate::motion::ease_out_quint);
            let dash_pitch = outline::rail_dash_pitch(hover_t);
            if self.outline_dash_widths.len() != outline.entries.len() {
                self.outline_dash_widths = outline
                    .entries
                    .iter()
                    .enumerate()
                    .map(|(index, _)| {
                        let active = index == self.outline_active;
                        let distance = self.outline_hovered.map(|h| h.abs_diff(index));
                        let len = outline::rail_dash_length(rail_open, distance, active);
                        crate::motion::InterruptibleTransition::new(
                            len,
                            crate::motion::DURATION_BASE,
                        )
                    })
                    .collect();
            }
            let weak_rail = weak.clone();
            let weak_open = weak.clone();
            let mut rail = v_flex()
                .id("wb-outline-rail")
                .occlude()
                .w(px(36.))
                .items_start()
                .pl(px(14.))
                .on_hover(move |hovered, _, cx| {
                    let _ = weak_rail.update(cx, |view, cx| {
                        if *hovered {
                            view.schedule_outline_hover_open(cx);
                        } else {
                            view.outline_on_rail = false;
                            view.schedule_outline_hover_close(cx);
                        }
                    });
                })
                .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                    let _ = weak_open.update(cx, |view, cx| view.toggle_outline(cx));
                });
            for (index, entry) in outline.entries.iter().enumerate() {
                let active = index == self.outline_active;
                let distance = self.outline_hovered.map(|h| h.abs_diff(index));
                let target_len = outline::rail_dash_length(rail_open, distance, active);
                let dash_width = match self.outline_dash_widths.get_mut(index) {
                    Some(transition) => {
                        transition.retarget(target_len, now, reduce_motion);
                        any_running |= transition.is_running(now);
                        transition.value_at_eased(now, crate::motion::ease_out_quint)
                    }
                    None => target_len,
                };
                let pointed = distance == Some(0);
                let near = distance.is_some_and(|d| d <= 2);
                let weak_entry = weak.clone();
                let weak_hover = weak.clone();
                let block = entry.block;
                rail = rail.child(probe_dynamic(
                    div()
                        .id(SharedString::from(format!("wb-outline-dash-{index}")))
                        .w(px(24.))
                        .h(px(dash_pitch))
                        .flex()
                        .items_center()
                        .justify_start()
                        .cursor_pointer()
                        .on_hover(move |hovered, _, cx| {
                            // 只在移入新刻度时更新高亮；离开整条窄轨时再由外层容器延时收起，
                            // 避免指针在相邻刻线间移动时整条轨反复塌缩弹开。
                            if *hovered {
                                let _ = weak_hover.update(cx, |view, cx| {
                                    view.outline_hover_from_list = false;
                                    view.schedule_outline_hover_open(cx);
                                    if view.outline_hovered != Some(index) {
                                        view.outline_hovered = Some(index);
                                        cx.notify();
                                    }
                                });
                            }
                        })
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            let _ = weak_entry
                                .update(cx, |view, cx| view.jump_to_outline(index, block, cx));
                        })
                        .child(
                            div()
                                .w(px(dash_width))
                                .h(px(if active || pointed { 2.5 } else { 2. }))
                                .rounded(px(2.))
                                .bg(if pointed {
                                    foreground
                                } else if active {
                                    primary
                                } else if near {
                                    muted
                                } else {
                                    border.alpha(0.85)
                                }),
                        ),
                    move || format!("wb-outline-dash-{index}"),
                ));
            }
            let hover_card = self.outline_hover_card_presence.is_mounted(now).then(|| {
                const ROW_H: f32 = 32.0;
                const LIST_PAD: f32 = 5.0;
                const LIST_MAX_H: f32 = 320.0;
                const ROW_GAP: f32 = 1.0;
                let row_step = ROW_H + ROW_GAP;
                let card_progress = self.outline_hover_card_presence.progress(now);
                let card_opacity = crate::motion::presence_opacity(card_progress);
                let card_bg: Hsla = if cx.theme().mode.is_dark() {
                    gpui::rgb(0x1c1c1f).into()
                } else {
                    panel
                };
                let target_idx = self
                    .outline_hovered
                    .unwrap_or(self.outline_active)
                    .min(outline.entries.len().saturating_sub(1));
                let target_scroll = outline::outline_hover_target_scroll(
                    target_idx,
                    outline.entries.len(),
                    row_step,
                    LIST_PAD,
                    LIST_MAX_H,
                );
                let first_open = self.outline_hover_last_synced.is_none();
                if !self.outline_hover_from_list
                    && self.outline_hover_last_synced != Some(target_idx)
                {
                    if first_open || reduce_motion {
                        self.outline_hover_scroll_anim = None;
                        self.outline_hover_scroll
                            .set_offset(point(px(0.), px(-target_scroll)));
                        self.outline_hover_hl_y
                            .set_immediate(target_idx as f32 * row_step);
                    } else {
                        let cur_down = -f32::from(self.outline_hover_scroll.offset().y);
                        self.outline_hover_scroll_anim = Some(HoverScrollAnim {
                            from_y: cur_down,
                            to_y: target_scroll,
                            last_set_y: cur_down,
                            started_at: now,
                            duration: crate::motion::DURATION_BASE,
                        });
                    }
                    self.outline_hover_last_synced = Some(target_idx);
                }
                if let Some(mut anim) = self.outline_hover_scroll_anim.take() {
                    let cur_down = -f32::from(self.outline_hover_scroll.offset().y);
                    let user_scrolled = (cur_down - anim.last_set_y).abs() > 2.5;
                    if !user_scrolled && !self.outline_hover_from_list {
                        let elapsed = now.saturating_duration_since(anim.started_at);
                        if elapsed >= anim.duration || reduce_motion {
                            self.outline_hover_scroll
                                .set_offset(point(px(0.), px(-anim.to_y)));
                        } else {
                            let t = elapsed.as_secs_f32() / anim.duration.as_secs_f32();
                            let next_down = anim.from_y
                                + (anim.to_y - anim.from_y) * crate::motion::ease_out_quint(t);
                            self.outline_hover_scroll
                                .set_offset(point(px(0.), px(-next_down)));
                            anim.last_set_y = next_down;
                            self.outline_hover_scroll_anim = Some(anim);
                            any_running = true;
                        }
                    }
                }
                self.outline_hover_hl_y
                    .retarget(target_idx as f32 * row_step, now, reduce_motion);
                if self.outline_hover_hl_y.is_running(now) {
                    any_running = true;
                }
                let hl_y = self
                    .outline_hover_hl_y
                    .value_at_eased(now, crate::motion::ease_out_quart);
                let hl_pill = div()
                    .absolute()
                    .top(px(LIST_PAD + hl_y))
                    .left(px(LIST_PAD))
                    .right(px(LIST_PAD))
                    .h(px(ROW_H))
                    .rounded(px(8.))
                    .bg(hover);
                let mut list = v_flex()
                    .id("wb-outline-hover-list")
                    .relative()
                    .w_full()
                    .max_h(px(LIST_MAX_H))
                    .p(px(LIST_PAD))
                    .overflow_y_scroll()
                    .track_scroll(&self.outline_hover_scroll)
                    .gap(px(ROW_GAP))
                    .child(hl_pill);
                for (index, entry) in outline.entries.iter().enumerate() {
                    let active = index == self.outline_active;
                    let pointed = index == target_idx;
                    let weak_entry = weak.clone();
                    let weak_row_hover = weak.clone();
                    let block = entry.block;
                    let (label, indent) = match entry.kind {
                        outline::OutlineKind::Prompt | outline::OutlineKind::KeyBlock => {
                            (entry.label.replace('`', ""), 0.0)
                        }
                        outline::OutlineKind::Heading => (
                            entry.label.replace('`', ""),
                            (entry.level.saturating_sub(1).min(2) as f32) * 10.0,
                        ),
                    };
                    let time_label = entry
                        .created_at
                        .filter(|&at| at > 0)
                        .map(|at| outline::format_outline_time(at, now_ms, tz_offset));
                    list = list.child(probe_dynamic(
                        h_flex()
                            .id(SharedString::from(format!("wb-outline-hover-row-{index}")))
                            .relative()
                            .w_full()
                            .min_w_0()
                            .flex_shrink_0()
                            .h(px(ROW_H))
                            .pl(px(8.0 + indent))
                            .pr(px(8.))
                            .gap(px(8.))
                            .items_center()
                            .justify_start()
                            .rounded(px(8.))
                            .cursor_pointer()
                            .text_color(if active || pointed { foreground } else { muted })
                            .on_hover(move |hovered, _, cx| {
                                if *hovered {
                                    let _ = weak_row_hover.update(cx, |view, cx| {
                                        view.outline_hover_from_list = true;
                                        view.outline_hover_scroll_anim = None;
                                        if view.outline_hovered != Some(index) {
                                            view.outline_hovered = Some(index);
                                            cx.notify();
                                        }
                                    });
                                }
                            })
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                let _ = weak_entry
                                    .update(cx, |view, cx| view.jump_to_outline(index, block, cx));
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .when(active, |el| el.font_weight(FontWeight(WEIGHT_MEDIUM)))
                                    .child(label),
                            )
                            .when_some(time_label, |el, ts| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(11.5))
                                        .text_color(muted.alpha(0.72))
                                        .child(ts),
                                )
                            }),
                        move || format!("wb-outline-hover-entry-{index}"),
                    ));
                }
                let weak_card_hover = weak.clone();
                let slide_x = -6.0 * (1.0 - card_progress);
                div()
                    .id("wb-outline-hover-bridge")
                    .pl(px(4.))
                    .flex_shrink_0()
                    .occlude()
                    .on_hover(move |hovered, _, cx| {
                        let _ = weak_card_hover.update(cx, |view, cx| {
                            view.outline_on_card = *hovered;
                            if *hovered {
                                view.outline_hover_timer_seq =
                                    view.outline_hover_timer_seq.wrapping_add(1);
                            } else {
                                view.outline_hover_from_list = false;
                                view.schedule_outline_hover_close(cx);
                            }
                        });
                    })
                    .child(probe(
                        v_flex()
                            .id("wb-outline-hover-card")
                            .relative()
                            .left(px(slide_x))
                            .w(px(280.))
                            .rounded(px(12.))
                            .border_1()
                            .border_color(border.alpha(0.65))
                            .bg(card_bg)
                            .overflow_hidden()
                            .opacity(card_opacity)
                            .shadow(vec![
                                box_shadow(px(0.), px(8.), px(24.), px(0.), black().opacity(0.18)),
                                box_shadow(px(0.), px(2.), px(6.), px(0.), black().opacity(0.08)),
                            ])
                            .child(
                                // 对齐 Kettu `.ks-outline__head`：28px 顶栏 + 细底线（共 N 轮）。
                                h_flex()
                                    .w_full()
                                    .h(px(28.))
                                    .px(px(13.))
                                    .items_center()
                                    .border_b_1()
                                    .border_color(border.alpha(0.35))
                                    .child(
                                        div()
                                            .text_size(px(typography.caption_size))
                                            .text_color(muted)
                                            .child(head_label),
                                    ),
                            )
                            .child(list),
                        "wb-outline-hover-card",
                    ))
            });
            // 使用 vsync 动画帧调度（严禁在 render 内调 `cx.notify()` 导致死循环重绘）。
            if any_running {
                window.request_animation_frame();
            }
            // 对齐 Kettu `.ks-outline`：绝对定位于对话区最左侧垂直居中，不带多余展开箭头；
            // 悬停 150ms 后在右侧弹出悬浮目录卡，不挤压正文布局。
            return h_flex()
                .id("wb-outline-rail-anchor")
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .items_center()
                .child(probe(rail, "wb-outline"))
                .when_some(hover_card, |this, card| this.child(card))
                .into_any_element();
        }
        let progress = self.outline_presence.progress(now);
        let opacity = crate::motion::presence_opacity(progress);
        let rise = crate::motion::presence_offset(progress);
        let weak_toggle = weak.clone();
        let chevron = if self.outline_open {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        let toggle = probe(
            Button::new("wb-outline-toggle")
                .ghost()
                .compact()
                .small()
                .accessibility_label("收起大纲")
                .icon(Icon::new(chevron).with_size(px(11.)))
                .child(
                    div()
                        .text_size(px(typography.small_size))
                        .child(format!("大纲 · {}", outline.count_label())),
                )
                .on_click(move |_, _, cx| {
                    let _ = weak_toggle.update(cx, |view, cx| view.toggle_outline(cx));
                }),
            "wb-outline-toggle",
        );
        let card_bg: Hsla = if cx.theme().mode.is_dark() {
            gpui::rgb(0x1c1c1f).into()
        } else {
            panel
        };
        let card = v_flex()
            .id("wb-outline-card")
            .w(px(outline::OUTLINE_PANEL_WIDTH))
            .flex_shrink_0()
            .p(px(5.))
            .gap(px(2.))
            .rounded(px(12.))
            .border_1()
            .border_color(border.alpha(0.65))
            .bg(card_bg)
            .shadow(vec![
                box_shadow(px(0.), px(8.), px(24.), px(0.), black().opacity(0.12)),
                box_shadow(px(0.), px(2.), px(6.), px(0.), black().opacity(0.05)),
            ])
            .child(toggle);
        let mut list = v_flex()
            .id("wb-outline-list")
            .w_full()
            .max_h(px(240.))
            .overflow_y_scroll()
            .gap(px(1.))
            .pt(px(2.) + rise)
            .opacity(opacity);
        for (index, entry) in outline.entries.iter().enumerate() {
            let active = index == self.outline_active;
            let weak_entry = weak.clone();
            let block = entry.block;
            let (label, indent) = match entry.kind {
                outline::OutlineKind::Prompt | outline::OutlineKind::KeyBlock => {
                    (entry.label.replace('`', ""), 0.0)
                }
                outline::OutlineKind::Heading => (
                    entry.label.replace('`', ""),
                    (entry.level.saturating_sub(1).min(2) as f32) * 10.0,
                ),
            };
            // 对齐 Kettu `session/outline.css:195-206` `.ks-outline__item`：左对齐省略、当前项墨色中字重。
            let row = probe_dynamic(
                h_flex()
                    .id(SharedString::from(format!("wb-outline-entry-{index}")))
                    .w_full()
                    .min_w_0()
                    .h(px(30.))
                    .pl(px(8.0 + indent))
                    .pr(px(8.))
                    .gap(px(8.))
                    .items_center()
                    .justify_start()
                    .rounded(px(8.))
                    .cursor_pointer()
                    .when(active, |el| el.bg(foreground.alpha(0.075)))
                    .hover(move |style| style.bg(hover).text_color(foreground))
                    .text_color(if active { foreground } else { muted })
                    .on_click(move |_, _, cx| {
                        let _ = weak_entry
                            .update(cx, |view, cx| view.jump_to_outline(index, block, cx));
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .when(active, |el| el.font_weight(FontWeight(WEIGHT_MEDIUM)))
                            .child(label),
                    )
                    .when_some(
                        entry
                            .created_at
                            .filter(|&at| at > 0)
                            .map(|at| outline::format_outline_time(at, now_ms, tz_offset)),
                        |el, ts| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.5))
                                    .text_color(muted.alpha(0.72))
                                    .child(ts),
                            )
                        },
                    ),
                move || format!("wb-outline-entry-{index}"),
            );
            list = list.child(row);
        }
        if let Some(note) = outline.truncation_note() {
            list = list.child(
                div()
                    .px(px(6.))
                    .py(px(2.))
                    .text_size(px(typography.caption_size))
                    .text_color(muted)
                    .child(note),
            );
        }
        let card = card.child(list.into_any_element());
        // 有限宽度过渡：外壳宽度随显隐进度从窄轨展开 / 收起，内部卡片保持固定宽度
        // 并用 `overflow_hidden` 裁切，避免动画期间文字回流；正文留白同步右移。
        probe(
            div()
                .id("wb-outline")
                .absolute()
                .top(px(8.))
                .left(px(outline::OUTLINE_PANEL_LEFT))
                .occlude()
                .w(px(outline::outline_panel_width(progress)))
                .overflow_hidden()
                .opacity(opacity)
                .child(card),
            "wb-outline",
        )
        .into_any_element()
    }

    /// 发送键长按菜单：绝对定位在发送键上方，含「立即发送 / 排队 / 取消」，
    /// 有限淡入上滑，reduce_motion 下瞬切。
    pub(super) fn render_send_menu(
        &mut self,
        weak: &WeakEntity<Self>,
        origin: SendOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let now = Instant::now();
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let open = self.send_hold.is_menu_open()
            && self.send_menu_origin == Some(origin)
            && self.send_menu_session.is_some()
            && self.send_menu_session == self.active_session;
        self.send_menu_presence.set_open(open, now, reduce_motion);
        if self.send_menu_presence.is_running(now) {
            window.request_animation_frame();
        }
        if !self.send_menu_presence.is_mounted(now) {
            return None;
        }
        let progress = self.send_menu_presence.progress(now);
        let opacity = crate::motion::presence_opacity(progress);
        let rise = crate::motion::presence_offset(progress);
        let palette = Palette::from_app(cx);
        let Palette {
            border,
            panel,
            foreground,
            hover,
            ..
        } = palette;
        let item = |weak: &WeakEntity<Self>,
                    choice: SendMenuChoice,
                    selector: &'static str,
                    label: &'static str,
                    icon: IconName|
         -> AnyElement {
            let weak = weak.clone();
            let variant = ButtonCustomVariant::new(cx)
                .foreground(foreground)
                .hover(hover)
                .active(foreground.alpha(0.08));
            probe(
                Button::new(selector)
                    .custom(variant)
                    .small()
                    .w_full()
                    .label(label)
                    .icon(Icon::new(icon).with_size(px(12.)))
                    .on_click(move |_, window, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.choose_send_menu(choice, window, cx);
                        });
                    }),
                selector,
            )
            .into_any_element()
        };
        let weak_out = weak.clone();
        let menu = v_flex()
            .id("wb-send-menu")
            .occlude()
            .on_mouse_down_out(move |_, _, cx| {
                let _ = weak_out.update(cx, |view, cx| view.cancel_send_hold_on_outside_press(cx));
            })
            .absolute()
            .bottom(px(38.) - rise)
            .right_0()
            .w(px(176.))
            .p(px(4.))
            .gap(px(2.))
            .rounded(px(12.))
            .border_1()
            .border_color(border.alpha(0.65))
            .bg(panel)
            .opacity(opacity)
            .child(item(
                weak,
                SendMenuChoice::SendNow,
                "wb-send-menu-now",
                "立即发送",
                IconName::ArrowUp,
            ))
            .child(item(
                weak,
                SendMenuChoice::Queue,
                "wb-send-menu-queue",
                "排队",
                IconName::Clock,
            ))
            .child(div().h(px(1.)).mx(px(6.)).my(px(2.)).bg(border.alpha(0.4)))
            .child(item(
                weak,
                SendMenuChoice::Cancel,
                "wb-send-menu-cancel",
                "取消",
                IconName::X,
            ));
        Some(probe(menu, "wb-send-menu").into_any_element())
    }

    /// 下一条排队消息的 id。
    fn next_queue_id(&mut self) -> u64 {
        self.queue_seq = self.queue_seq.wrapping_add(1);
        self.queue_seq
    }

    /// 为工作流步骤在指定工作区新建一个绑定该 Agent 预设的会话并激活。
    pub(super) fn start_workflow_session(
        &mut self,
        workspace_id: &str,
        preset: &str,
        workflow_name: &str,
        step_name: &str,
        cx: &mut Context<Self>,
    ) -> Result<Session, String> {
        if self.engine.borrow().is_none() {
            return Err("引擎不可用，无法切换工作流会话".to_string());
        }
        let preset = preset.trim();
        let catalog: Vec<String> = self.agents.iter().map(|agent| agent.id.clone()).collect();
        if let Some(message) =
            super::workflow::preset_launch_error(preset, &catalog, &self.agents_settings.disabled)
        {
            return Err(message);
        }
        if self.store.is_none() {
            return Err("工作台存储不可用，无法切换工作流会话".to_string());
        }
        let title = format!("{workflow_name} · {step_name}");
        let session = Session::new(workspace_id, preset, title);
        if let Some(store) = self.store.as_ref() {
            store
                .insert_session(&session)
                .map_err(|error| format!("创建新会话失败：{error}"))?;
        }
        self.reload(cx);
        self.active_workspace = Some(workspace_id.to_string());
        self.active_session = Some(session.id.clone());
        self.draft_session = None;
        self.persist(cx);
        let chat = self.chats.entry(session.id.clone()).or_default();
        chat.loaded = true;
        chat.blocks.clear();
        cx.notify();
        Ok(session)
    }

    /// 把一条消息交给引擎并落到本地对话流；`send_prompt` 与排队派发共用这一份。
    ///
    /// 返回 `false` 表示引擎不在（调用方据此保留输入与附件）。
    fn dispatch_prompt(
        &mut self,
        session: &Session,
        workspace: PathBuf,
        text: String,
        files: &[AttachedFile],
        images: &[AttachedImage],
        cx: &mut Context<Self>,
    ) -> bool {
        self.dispatch_prompt_with_agent(session, workspace, text, files, images, None, false, cx)
    }

    /// 同 [`Self::dispatch_prompt`]，可临时指定 Agent 预设（工作流步骤用，不改 Composer 偏好）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn dispatch_prompt_with_agent(
        &mut self,
        session: &Session,
        workspace: PathBuf,
        text: String,
        files: &[AttachedFile],
        images: &[AttachedImage],
        agent_override: Option<String>,
        skip_home_transition: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.engine.borrow().is_none() {
            return false;
        }
        // 首页草稿的首条消息：先进入 180ms 离开过渡（标题上移淡出、胶囊下移淡出），
        // 过渡结束后再切到对话流；减弱动态效果时直接切走。工作流切换会话后
        // 直接落在对话流，不播首页离开过渡。
        if !skip_home_transition && self.is_new_conversation(&session.id) {
            let reduce_motion = self.app_state.read(cx).reduce_motion();
            self.home
                .begin_leaving(&session.id, Instant::now(), reduce_motion);
        }
        let settings = self.app_state.read(cx).workbench().clone();
        let key = SessionKey {
            session_id: session.id.clone(),
            workspace,
            agent_id: agent_override.unwrap_or_else(|| self.composer_agent_id(cx)),
            acp_session_id: session.acp_session_id.clone(),
            model: settings.composer_model.clone(),
            mode: settings.composer_mode.clone(),
            effort: settings.composer_effort.clone(),
        };
        let resources: Vec<PromptResource> = files
            .iter()
            .map(|file| PromptResource {
                uri: file.uri.clone(),
                name: file.relative.clone(),
                mime_type: file.mime.clone(),
            })
            .collect();
        let attachment_parts = attachments::prompt_parts(files, images);
        let command = if !attachment_parts.is_empty() {
            EngineCmd::SendPromptWithParts {
                session: key,
                text: text.clone(),
                parts: attachment_parts,
            }
        } else if resources.is_empty() {
            EngineCmd::SendPrompt {
                session: key,
                text: text.clone(),
            }
        } else {
            EngineCmd::SendPromptWithResources {
                session: key,
                text: text.clone(),
                resources,
            }
        };
        self.send_engine(command);
        self.prompt_suggestion.remove(&session.id);
        self.maybe_auto_title_session(session, &text, cx);
        let chat = self.chats.entry(session.id.clone()).or_default();
        chat.push_user(text);
        chat.error = None;
        chat.status = SessionStatus::Running;
        self.statuses
            .insert(session.id.clone(), SessionStatus::Running);
        self.engine_busy.store(true, Ordering::Relaxed);
        cx.notify();
        true
    }

    /// 会话的工作区根目录：排队派发时用户可能已经切走，不能再用当前工作区。
    pub(super) fn workspace_path_for(&self, workspace_id: &str) -> Option<PathBuf> {
        self.nodes
            .iter()
            .find(|node| node.workspace.id == workspace_id)
            .map(|node| PathBuf::from(&node.workspace.root_path))
    }

    /// 派发一条排队消息；返回 `false` 表示引擎 / 会话 / 工作区不在，消息没发出去。
    fn dispatch_queued(
        &mut self,
        session_id: &str,
        prompt: QueuedPrompt,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.pending_deletes.contains_key(session_id) {
            return false;
        }
        let session = self
            .nodes
            .iter()
            .flat_map(|node| node.sessions.iter())
            .find(|session| session.id == session_id)
            .cloned()
            .or_else(|| self.child_sessions.get(session_id).cloned())
            .or_else(|| {
                self.draft_session
                    .as_ref()
                    .filter(|session| session.id == session_id)
                    .cloned()
            });
        let Some(session) = session else {
            return false;
        };
        let Some(workspace) = self.workspace_path_for(&session.workspace_id) else {
            return false;
        };
        let QueuedPrompt {
            id: _,
            text,
            files,
            images,
        } = prompt;
        self.dispatch_prompt(&session, workspace, text, &files, &images, cx)
    }

    /// 工作流已进入非活动阶段时，把主会话与当前并行批会话里残留的排队消息派发出去。
    ///
    /// 只在会话空闲且队列未暂停时发送；`skip_session` 用于 TurnFinished 当下跳过
    /// 刚结束的会话（同一批随后的 `Status Idle` 会处理它自己的队列）。
    pub(super) fn flush_retired_workflow_queues(
        &mut self,
        skip_session: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let Some(runner) = self.workflow_run.as_ref() else {
            return;
        };
        if runner.is_active() {
            return;
        }
        let sessions = runner.owned_sessions();
        for session_id in sessions {
            if skip_session == Some(session_id.as_str()) {
                continue;
            }
            if self.queued_paused.contains(&session_id) {
                continue;
            }
            if !self
                .queued
                .get(&session_id)
                .is_some_and(|queue| !queue.is_empty())
            {
                continue;
            }
            if self
                .chats
                .get(&session_id)
                .is_some_and(ChatState::is_running)
            {
                continue;
            }
            self.dispatch_next_queued(&session_id, cx);
        }
    }

    /// 队列未暂停、没有回合在跑、队里还有消息时发送队首（含入队时摘下的附件）。
    ///
    /// 触发点只有两处：正常回合结束的 `Status Idle`，以及用户点「继续发送」。
    pub(super) fn dispatch_next_queued(&mut self, session_id: &str, cx: &mut Context<Self>) {
        if self.queued_paused.contains(session_id) {
            return;
        }
        if self
            .chats
            .get(session_id)
            .is_some_and(ChatState::is_running)
        {
            return;
        }
        let next = self
            .queued
            .get_mut(session_id)
            .and_then(VecDeque::pop_front);
        let Some(prompt) = next else {
            return;
        };
        if self.queued.get(session_id).is_some_and(VecDeque::is_empty) {
            self.queued.remove(session_id);
        }
        if !self.dispatch_queued(session_id, prompt.clone(), cx) {
            // 引擎 / 会话 / 工作区不在：把消息放回队首并重新暂停，不静默丢消息。
            self.queued
                .entry(session_id.to_string())
                .or_default()
                .push_front(prompt);
            self.queued_paused.insert(session_id.to_string());
        }
        // 成功发出（出队并清掉/保留剩余队列）或失败回滚（放回队首并暂停）都写回库，
        // 重启后队列与暂停态和界面一致。
        self.persist_queued(session_id);
    }

    /// 用户点「继续发送」：解除暂停并发送队首；有回合在跑时只解除暂停，
    /// 等它结束的 `Status Idle` 再发。
    pub(super) fn resume_queued(&mut self, session_id: &str, cx: &mut Context<Self>) {
        self.queued_paused.remove(session_id);
        self.persist_queued(session_id);
        self.dispatch_next_queued(session_id, cx);
        cx.notify();
    }

    /// 删掉一条排队消息（排队卡片的 × ）。
    pub(super) fn remove_queued(&mut self, session_id: &str, id: u64, cx: &mut Context<Self>) {
        self.remove_queued_entry(session_id, id);
        cx.notify();
    }

    /// 从本地队列摘掉一条消息；队列空了顺手清掉暂停标记。返回是否真的移除了。
    fn remove_queued_entry(&mut self, session_id: &str, id: u64) -> bool {
        let mut removed = false;
        let mut empty = false;
        if let Some(queue) = self.queued.get_mut(session_id) {
            let before = queue.len();
            queue.retain(|prompt| prompt.id != id);
            removed = queue.len() != before;
            empty = queue.is_empty();
        }
        if empty {
            self.queued.remove(session_id);
            self.queued_paused.remove(session_id);
        }
        if removed {
            self.persist_queued(session_id);
        }
        removed
    }

    /// 运行中插话：把一条排队消息作为 `SteerPrompt` 送进当前回合。
    ///
    /// 结果由 [`EngineEvent::SteerOutcome`] 回传：`Delivered` / `Queued` 时引擎已接管，
    /// 把该条从本地队列摘掉；`NotRunning` / 失败时保留在队列里，继续走原有排队派发。
    /// 带附件的消息不提供引导入口（`SteerPrompt` 只携带文本，避免静默丢附件）。
    pub(super) fn steer_queued(&mut self, session_id: &str, id: u64, cx: &mut Context<Self>) {
        if self.pending_steer.contains_key(session_id) {
            return;
        }
        let Some(prompt) = self
            .queued
            .get(session_id)
            .and_then(|queue| queue.iter().find(|prompt| prompt.id == id))
        else {
            return;
        };
        if !prompt.files.is_empty() || !prompt.images.is_empty() {
            return;
        }
        let text = prompt.text.clone();
        if self.engine.borrow().is_none() {
            return;
        }
        self.pending_steer.insert(session_id.to_string(), id);
        self.send_engine(EngineCmd::SteerPrompt {
            session_id: session_id.to_string(),
            text,
        });
        cx.notify();
    }

    /// 清空某个会话的排队消息（暂停标记与库里的排队行一并清掉）。
    pub(super) fn clear_queued(&mut self, session_id: &str, cx: &mut Context<Self>) {
        let had_paused = self.queued_paused.remove(session_id);
        let had_queue = self.queued.remove(session_id).is_some();
        self.queued_dispatch_pending.remove(session_id);
        self.queued_loaded.insert(session_id.to_string());
        if let Some(store) = self.store.as_ref() {
            if let Err(error) = store.clear_queued_prompts(session_id) {
                tracing::warn!(%error, "清空排队消息失败");
            }
        }
        if had_queue || had_paused {
            cx.notify();
        }
    }

    /// 工作流切换会话时，把旧会话的排队消息整队转到新会话，避免旧会话空闲后
    /// 并发派发、也避免闸门切换后未暂停的队列卡死在旧会话。返回迁移条数；
    /// 旧的暂停态随队列一起保留。
    pub(super) fn transfer_queued_prompts(&mut self, from: &str, to: &str) -> usize {
        if from == to {
            return 0;
        }
        self.restore_queued(from);
        let moved = self.queued.remove(from).unwrap_or_default();
        let was_paused = self.queued_paused.remove(from);
        self.queued_dispatch_pending.remove(from);
        if moved.is_empty() {
            return 0;
        }
        let count = moved.len();
        self.persist_queued(from);
        self.queued.entry(to.to_string()).or_default().extend(moved);
        if was_paused {
            self.queued_paused.insert(to.to_string());
        }
        self.persist_queued(to);
        count
    }

    /// 把某会话的队列（顺序 + 暂停态）整队写回 SQLite；内存是队列顺序的权威。
    ///
    /// 队列为空时写一个空队列，等价于删掉该会话的全部排队行（暂停态随之消失）。
    fn persist_queued(&mut self, session_id: &str) {
        self.queued_loaded.insert(session_id.to_string());
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let prompts: Vec<StoredQueuedPrompt> = self
            .queued
            .get(session_id)
            .map(|queue| {
                queue
                    .iter()
                    .map(|prompt| StoredQueuedPrompt {
                        text: prompt.text.clone(),
                        files_json: encode_queued_files(&prompt.files),
                        images_json: encode_queued_images(&prompt.images),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let paused = !prompts.is_empty() && self.queued_paused.contains(session_id);
        if let Err(error) = store.save_queued_prompts(session_id, &prompts, paused) {
            tracing::warn!(%error, "保存排队消息失败");
        }
    }

    /// 会话打开时从 SQLite 恢复排队消息与暂停态（每个会话只恢复一次）。
    ///
    /// 恢复出来的队列保持库里的顺序与附件；暂停态原样恢复且不会自动发送。
    /// 未暂停的队列只有在会话空闲时才会登记「历史加载后派发」，绝不抢跑。
    fn restore_queued(&mut self, session_id: &str) {
        if self.queued_loaded.contains(session_id) {
            return;
        }
        let snapshot = {
            let Some(store) = self.store.as_ref() else {
                return;
            };
            match store.list_queued_prompts(session_id) {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    tracing::warn!(%error, "读取排队消息失败");
                    return;
                }
            }
        };
        self.queued_loaded.insert(session_id.to_string());
        if snapshot.prompts.is_empty() || self.queued.contains_key(session_id) {
            return;
        }
        let mut queue = VecDeque::with_capacity(snapshot.prompts.len());
        for stored in snapshot.prompts {
            let id = self.next_queue_id();
            queue.push_back(QueuedPrompt {
                id,
                text: stored.text,
                files: decode_queued_files(stored.files_json.as_deref()),
                images: decode_queued_images(stored.images_json.as_deref()),
            });
        }
        self.queued.insert(session_id.to_string(), queue);
        if snapshot.paused {
            self.queued_paused.insert(session_id.to_string());
        } else if self.queue_ready_to_dispatch(session_id) {
            self.queued_dispatch_pending.insert(session_id.to_string());
        }
    }

    /// 队列是否满足自动派发条件：未暂停、会话空闲（没有回合在跑 / 出错）、引擎可用。
    fn queue_ready_to_dispatch(&self, session_id: &str) -> bool {
        !self.queued_paused.contains(session_id)
            && !self.session_is_running(session_id)
            && !matches!(self.statuses.get(session_id), Some(SessionStatus::Error))
            && self.engine.borrow().is_some()
    }

    /// 历史加载完成后，把从库里恢复、等待派发的未暂停队列发出去。
    fn maybe_dispatch_restored_queue(&mut self, session_id: &str, cx: &mut Context<Self>) {
        if !self.queued_dispatch_pending.remove(session_id) {
            return;
        }
        if self.queue_ready_to_dispatch(session_id) {
            self.dispatch_next_queued(session_id, cx);
        }
    }

    fn cancel_turn(&mut self, cx: &mut Context<Self>) {
        let Some(session_id) = self.active_session.clone() else {
            return;
        };
        // 用户 Stop：正在跑的工作流一并取消，后续 TurnFinished 不再推进；
        // 并行组里兄弟步骤的会话也一起取消。
        let mut sibling_cancels: Vec<String> = Vec::new();
        if let Some(runner) = self.workflow_run.as_mut() {
            if runner.owns_session(&session_id) {
                sibling_cancels = runner.running_sessions_excluding(&session_id);
                runner.cancel();
            }
        }
        // Kettu：Stop 之后队列暂停（`queuePaused`），不自动开下一轮，等用户点
        // 「继续发送」。引擎的取消也会发 TurnFinished + Status Idle，靠这个标记
        // 把自动发送拦住。
        if self
            .queued
            .get(&session_id)
            .is_some_and(|queue| !queue.is_empty())
        {
            self.queued_paused.insert(session_id.clone());
            self.persist_queued(&session_id);
        }
        self.send_engine(EngineCmd::CancelTurn {
            session_id: session_id.clone(),
        });
        for target in sibling_cancels {
            self.send_engine(EngineCmd::CancelTurn { session_id: target });
        }
        if self
            .app_state
            .read(cx)
            .chat_settings()
            .restore_prompt_on_cancel
        {
            if let Some(last_prompt) = self.chats.get(&session_id).and_then(|chat| {
                chat.blocks.iter().rev().find_map(|block| match block {
                    Block::User { text, .. } => Some(text.clone()),
                    _ => None,
                })
            }) {
                self.pending_restore_prompt = Some(last_prompt);
            }
        }
        cx.notify();
    }

    fn respond_permission(&mut self, request_id: RpcId, option_id: String, cx: &mut Context<Self>) {
        let Some(session_id) = self.active_session.clone() else {
            return;
        };
        if let Some(handle) = self.engine.borrow().as_ref() {
            handle.send(EngineCmd::RespondPermission {
                session_id: session_id.clone(),
                request_id: request_id.clone(),
                option_id,
            });
        }
        if let Some(chat) = self.chats.get_mut(&session_id) {
            chat.permission_resolved(&request_id);
        }
        cx.notify();
    }

    /// 清掉某个会话里某个提问请求对应的输入框与事件订阅（提交 / 拒绝 / 取消 / 被清理）。
    ///
    /// 只清本会话的键：别的会话即使拿到相同的 Agent 请求 id，也保留自己的输入框。
    fn drop_question_inputs(&mut self, session_id: &str, request_id: &RpcId) {
        self.question_inputs
            .retain(|(sid, req, _), _| sid != session_id || req != request_id);
        self.question_input_subs
            .retain(|(sid, req, _), _| sid != session_id || req != request_id);
        if self.question_inputs.is_empty() {
            self.question_input_focused = false;
        }
    }

    /// 把已创建的提问输入框当前文本同步回草稿（切题 / 提交前调用）。
    fn sync_question_inputs(&mut self, session_id: &str, cx: &mut Context<Self>) {
        let Some(request_id) = self
            .chats
            .get(session_id)
            .and_then(|chat| chat.questions.front())
            .map(|deck| deck.card.request_id.clone())
        else {
            return;
        };
        let mut values: Vec<(usize, String)> = Vec::new();
        for ((sid, req, step), input) in &self.question_inputs {
            if sid == session_id && req == &request_id {
                values.push((*step, input.read(cx).value().to_string()));
            }
        }
        if values.is_empty() {
            return;
        }
        if let Some(chat) = self.chats.get_mut(session_id) {
            if let Some(deck) = chat.question_deck_for_mut(&request_id) {
                for (step, text) in values {
                    deck.set_text_at(step, text);
                }
            }
        }
    }

    /// 选中当前题的一个选项；单选「其他」风格会清掉已输入的文本。
    fn select_question_option(
        &mut self,
        option: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session_id) = self.active_session.clone() else {
            return;
        };
        let mut clear_input = None;
        let mut advance_after_single = false;
        let guided = self.app_state.read(cx).chat_settings().guided_questions;
        if let Some(chat) = self.chats.get_mut(&session_id) {
            if let Some(deck) = chat.question_deck_mut() {
                deck.select(option);
                let question = deck.current_question();
                let single_other =
                    question.is_some_and(|q| !q.multi_select && q.other_value.is_some());
                if single_other {
                    clear_input =
                        Some((session_id.clone(), deck.card.request_id.clone(), deck.step));
                } else if guided && question.is_some_and(|q| !q.multi_select) {
                    advance_after_single = true;
                }
            }
        }
        if let Some(key) = clear_input {
            if let Some(input) = self.question_inputs.get(&key) {
                input.update(cx, |state, cx| state.set_value(String::new(), window, cx));
            }
        }
        if advance_after_single {
            let reduce_motion = self.app_state.read(cx).reduce_motion();
            if let Some(deck) = self
                .chats
                .get_mut(&session_id)
                .and_then(|chat| chat.question_deck_mut())
            {
                let _ = deck.next(Instant::now(), reduce_motion);
            }
        }
        cx.notify();
    }

    /// 前进到下一题；已是最后一题或必答题未答时不动作。
    fn next_question(&mut self, cx: &mut Context<Self>) {
        let Some(session_id) = self.active_session.clone() else {
            return;
        };
        self.sync_question_inputs(&session_id, cx);
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let moved = self
            .chats
            .get_mut(&session_id)
            .and_then(|chat| chat.question_deck_mut())
            .is_some_and(|deck| deck.next(Instant::now(), reduce_motion));
        if moved {
            cx.notify();
        }
    }

    /// 跳到某一步（点击步骤进度条）。
    fn go_to_question_step(&mut self, step: usize, cx: &mut Context<Self>) {
        let Some(session_id) = self.active_session.clone() else {
            return;
        };
        self.sync_question_inputs(&session_id, cx);
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let moved = self
            .chats
            .get_mut(&session_id)
            .and_then(|chat| chat.question_deck_mut())
            .is_some_and(|deck| deck.go_to(step, Instant::now(), reduce_motion));
        if moved {
            cx.notify();
        }
    }

    /// 退回上一题（保留已作答项与文本）。
    fn back_question(&mut self, cx: &mut Context<Self>) {
        let Some(session_id) = self.active_session.clone() else {
            return;
        };
        self.sync_question_inputs(&session_id, cx);
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let moved = self
            .chats
            .get_mut(&session_id)
            .and_then(|chat| chat.question_deck_mut())
            .is_some_and(|deck| deck.back(Instant::now(), reduce_motion));
        if moved {
            cx.notify();
        }
    }

    /// 提交当前提问卡的最终动作：记录聊天摘要、移出待答队列并回写引擎。
    fn submit_question(&mut self, action: QuestionAction, cx: &mut Context<Self>) {
        let Some(session_id) = self.active_session.clone() else {
            return;
        };
        self.sync_question_inputs(&session_id, cx);
        let Some(chat) = self.chats.get_mut(&session_id) else {
            return;
        };
        let Some(deck) = chat.question_deck() else {
            return;
        };
        let request_id = deck.card.request_id.clone();
        let accept_ready = deck.submit_content().is_some();
        let answers = if action == QuestionAction::Accept {
            if !accept_ready {
                return;
            }
            deck.answers()
        } else {
            Vec::new()
        };
        let summary = deck.summary(action);
        chat.question_resolved(&request_id);
        chat.record_question_summary(summary);
        self.drop_question_inputs(&session_id, &request_id);
        self.send_engine(EngineCmd::RespondQuestion {
            session_id: session_id.clone(),
            request_id,
            action,
            answers,
        });
        if self
            .chats
            .get(&session_id)
            .is_none_or(|chat| chat.questions.is_empty())
        {
            self.question_focus_pending = false;
        }
        cx.notify();
    }

    /// 输入框变更 / 回车 / 焦点事件：按会话同步草稿文本，回车前进或提交。
    fn on_question_input_event(
        &mut self,
        key: QuestionInputKey,
        event: &InputEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Focus => {
                self.question_input_focused = true;
                cx.notify();
            }
            InputEvent::Blur => {
                self.question_input_focused = false;
                cx.notify();
            }
            InputEvent::Change => {
                let value = self
                    .question_inputs
                    .get(&key)
                    .map(|input| input.read(cx).value());
                if let Some(value) = value {
                    let (session_id, request_id, step) = &key;
                    if let Some(chat) = self.chats.get_mut(session_id) {
                        if let Some(deck) = chat.question_deck_for_mut(request_id) {
                            deck.set_text_at(*step, value.to_string());
                        }
                    }
                }
                cx.notify();
            }
            InputEvent::PressEnter { shift: false, .. }
                if self.active_session.as_deref() == Some(key.0.as_str()) =>
            {
                self.advance_or_submit_question(cx);
            }
            _ => {}
        }
    }

    /// 当前卡片在最后一题且可提交时提交 Accept，否则前进到下一题。
    fn advance_or_submit_question(&mut self, cx: &mut Context<Self>) {
        let Some(session_id) = self.active_session.clone() else {
            return;
        };
        self.sync_question_inputs(&session_id, cx);
        let Some(deck) = self
            .chats
            .get(&session_id)
            .and_then(|chat| chat.question_deck())
        else {
            return;
        };
        if deck.is_last() {
            if deck.can_submit() {
                self.submit_question(QuestionAction::Accept, cx);
            }
        } else {
            self.next_question(cx);
        }
    }

    /// 提问卡片的全局键盘快捷键（卡片获得焦点时）：数字选项、←/→ 切题、
    /// Enter 前进 / 提交、Esc 取消。焦点在输入框时不抢键，交给输入框自己处理。
    fn handle_question_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(session_id) = self.active_session.clone() else {
            return false;
        };
        let Some(deck) = self
            .chats
            .get(&session_id)
            .and_then(|chat| chat.question_deck())
        else {
            return false;
        };
        let total_steps = deck.total_steps();
        let is_last = deck.is_last();
        let step = deck.step;
        let can_submit = deck.can_submit();
        match key {
            "enter" => {
                match (is_last, can_submit) {
                    (true, true) => self.submit_question(QuestionAction::Accept, cx),
                    (false, _) => self.next_question(cx),
                    (true, false) => {}
                }
                true
            }
            "left" => {
                if step > 0 {
                    self.back_question(cx);
                }
                true
            }
            "right" => {
                if step + 1 < total_steps {
                    self.next_question(cx);
                }
                true
            }
            "escape" => {
                self.submit_question(QuestionAction::Cancel, cx);
                true
            }
            digit if digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit() => {
                let byte = digit.as_bytes()[0];
                if (b'1'..=b'9').contains(&byte) {
                    self.select_question_option((byte - b'1') as usize, window, cx);
                }
                true
            }
            _ => false,
        }
    }

    /// 展开/收起某张工具卡（折叠状态按块下标存在会话里）。
    fn toggle_tool_at(&mut self, index: usize) {
        let Some(session_id) = self.active_session.clone() else {
            return;
        };
        if let Some(chat) = self.chats.get_mut(&session_id) {
            chat.toggle_tool_at(index);
        }
    }

    /// 展开/收起某段思考。
    fn toggle_thinking_at(&mut self, index: usize) {
        let Some(session_id) = self.active_session.clone() else {
            return;
        };
        if let Some(chat) = self.chats.get_mut(&session_id) {
            chat.toggle_thinking_at(index);
        }
    }

    /// 切到某个会话时按需从 `agents-db` 取一次历史。
    ///
    /// 渲染会反复调用，所以按会话去重：请求发出后就不再发，直到历史回来
    /// （`ChatState::history` 把 `loaded` 置位）。
    fn load_active_history(&mut self, cx: &mut Context<Self>) {
        let Some(session_id) = self.active_session.clone() else {
            return;
        };
        self.load_delegations(&session_id);
        // 重启 / 切会话：先恢复该会话上次留下的排队消息（暂停态原样恢复）。
        self.restore_queued(&session_id);
        if self.chats.get(&session_id).is_some_and(|chat| chat.loaded)
            || self.history_requested.contains(&session_id)
        {
            // 历史已在内存：恢复出来的未暂停队列按空闲条件派发；历史请求还在路上时
            // 等 `History` 事件到达后再派发，避免旧历史回填把刚发的用户消息覆盖掉。
            if self.chats.get(&session_id).is_some_and(|chat| chat.loaded) {
                self.maybe_dispatch_restored_queue(&session_id, cx);
            }
            return;
        }
        if let Some(handle) = self.engine.borrow().as_ref() {
            self.history_requested.insert(session_id.clone());
            handle.send(EngineCmd::LoadHistory { session_id });
        }
    }

    pub(super) fn set_composer_pref(
        &mut self,
        cx: &mut Context<Self>,
        update: impl FnOnce(&mut WorkbenchSettings),
    ) {
        let mut settings = self.app_state.read(cx).workbench().clone();
        update(&mut settings);
        self.app_state
            .update(cx, |state, cx| state.set_workbench(settings, cx));
        cx.notify();
    }

    /// 用户显式选了一个 Agent：记住选择，并重新握一次手。
    ///
    /// 之前的失败结论作废（登录状态可能刚变过），下一帧 `ensure_agent_probe`
    /// 会重新探测。
    pub(super) fn choose_composer_agent(&mut self, id: String, cx: &mut Context<Self>) {
        let current = self.composer_agent_id(cx);
        if current != id {
            // 真的换了 Agent 才推进代次：同一目标重复点击不重播动画。
            self.previous_agent_id = Some(current);
            self.agent_switch_seq = self.agent_switch_seq.wrapping_add(1);
        }
        self.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some(id.clone());
        });
        self.probe_attempts.remove(&id);
        self.agent_probe_errors.remove(&id);
        self.ensure_agent_probe(cx);
    }

    /// 后台探测当前选中 Agent 的模型/模式：每个 Agent 只探一次。
    ///
    /// 探测在引擎里跑（`ProbeAgent`），结果按 `agent_id` 缓存；用户在发第一条
    /// 消息前就能点开下拉，而不是等懒启动握手完才有列表。
    pub(super) fn ensure_agent_probe(&mut self, cx: &mut Context<Self>) {
        let agent_id = self.composer_agent_id(cx);
        self.probe_agent(agent_id, cx);
    }

    /// 给「每个已安装的 Agent」各发一次后台探测。
    ///
    /// 探测与启用状态无关：即使 Agent 被禁用，也要探测它的 ACP 状态并展示在
    /// 设置页，用户才知道值不值得重新启用。启用开关只影响「能否被选用」。
    /// 探测本身很轻（起一个子进程握个手就关掉），失败也不会拖住 UI——引擎那边
    /// 有独立超时。
    fn probe_all_agents(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<String> = self
            .agents
            .iter()
            .filter(|agent| agent.installed)
            .map(|agent| agent.id.clone())
            .collect();
        for id in ids {
            self.probe_agent(id, cx);
        }
    }

    fn probe_agent(&mut self, agent_id: String, cx: &mut Context<Self>) {
        if agent_id.is_empty()
            || self.agent_options.contains_key(&agent_id)
            || self.probing_agents.contains(&agent_id)
            || self.probe_attempts.contains(&agent_id)
        {
            return;
        }
        let Some(workspace) = self.workspace_cwd() else {
            return;
        };
        // 先确认引擎还活着再标「探测中」：否则引擎尚未就绪时下拉会永远显示
        // 「正在加载」，用户等到也没结果。
        let engine = self.engine.borrow();
        let Some(handle) = engine.as_ref() else {
            return;
        };
        self.probing_agents.insert(agent_id.clone());
        self.probe_attempts.insert(agent_id.clone());
        handle.send(EngineCmd::ProbeAgent {
            agent_id,
            workspace,
        });
        drop(engine);
        cx.notify();
    }

    /// 把用户的模型 / 模式 / 思考强度选择下发给引擎：已连上的会话立刻切，
    /// 未连上的等握手。
    pub(super) fn apply_session_option(
        &mut self,
        cx: &mut Context<Self>,
        session_id: Option<String>,
        kind: OptionKind,
        change: OptionChange,
    ) {
        let Some(session_id) = session_id else {
            return;
        };
        if let Some(handle) = self.engine.borrow().as_ref() {
            handle.send(EngineCmd::SetSessionOption {
                session_id,
                model: (kind == OptionKind::Model).then(|| change.clone()),
                mode: (kind == OptionKind::Mode).then(|| change.clone()),
                effort: (kind == OptionKind::Effort).then_some(change),
            });
        }
        cx.notify();
    }

    /// Shift+Tab 在权限模式间循环（Kettu `onApprovalCycle`）：按 Agent 顺序切到下一个，
    /// 跳过完全访问模式；当前就在完全访问时下一步会离开它。
    pub(super) fn cycle_composer_mode(&mut self, cx: &mut Context<Self>) -> bool {
        let session_id = self.active_session.clone();
        let settings = self.app_state.read(cx).workbench().clone();
        let selected = self.composer_agent_id(cx);
        let probed = self.agent_options.get(&selected).cloned();
        let session_choices = session_id
            .as_deref()
            .and_then(|id| self.options.get(id).cloned())
            .unwrap_or_default();
        let modes = if session_choices.modes.is_empty() {
            probed
                .as_ref()
                .map(|options| options.modes.clone())
                .unwrap_or_default()
        } else {
            session_choices.modes.clone()
        };
        let current = choice_current(
            settings.composer_mode.as_deref(),
            session_choices.current_mode.as_deref(),
            probed
                .as_ref()
                .and_then(|options| options.current_mode.as_deref()),
        )
        .map(str::to_string);
        let Some(next) = next_mode(&modes, current.as_deref()) else {
            return false;
        };
        self.set_composer_pref(cx, |settings| {
            settings.composer_mode = Some(next.clone());
        });
        self.apply_session_option(cx, session_id, OptionKind::Mode, OptionChange::Set(next));
        self.home.bump_option_morph(OptionChip::Mode);
        cx.notify();
        true
    }

    /// 退出时同步关闭全部 ACP 子进程（幂等：`main.rs` 的退出钩子也会调一次）。
    pub(crate) fn shutdown_engine(&self) {
        if let Some(handle) = self.engine.borrow_mut().take() {
            handle.shutdown_all();
        }
    }

    /// 右栏「终端」页的终端快照（顺序与底部终端标签一致）。
    pub(super) fn panel_terminals(&self) -> Vec<PanelTerminal> {
        self.terminals
            .iter()
            .enumerate()
            .map(|(index, tab)| PanelTerminal {
                index,
                title: tab.title.clone(),
                running: tab.is_running(),
                active: index == self.active_terminal,
            })
            .collect()
    }

    /// 右栏「终端」页点击某行：直接在侧栏切换激活终端，不自动弹开底部抽屉。
    pub(super) fn panel_activate_terminal(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= self.terminals.len() {
            return;
        }
        self.active_terminal = index;
        if let Some(tab) = self.terminals.get(index) {
            window.focus(&tab.focus, cx);
        }
        self.ensure_pump(cx);
        cx.notify();
    }

    /// 右栏「终端」页触发新建终端（留在侧栏内嵌显示，不自动弹开底部抽屉）。
    pub(super) fn panel_new_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.spawn_terminal(false, window, cx);
    }

    /// 新建一个终端并展开底部抽屉；工作目录优先取当前工作区。
    fn new_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.spawn_terminal(true, window, cx);
    }

    /// 供右侧栏「终端」页内嵌渲染当前活跃终端表面（仅在底部抽屉未展开时使用）。
    pub(super) fn render_active_terminal_surface(
        &self,
        weak: &WeakEntity<Self>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.terminals
            .get(self.active_terminal)
            .map(|tab| self.render_terminal_surface(weak, tab, cx))
    }

    /// 创建终端会话并可选展开底部抽屉。
    fn spawn_terminal(&mut self, open_drawer: bool, window: &mut Window, cx: &mut Context<Self>) {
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
        if open_drawer {
            let mut settings = self.app_state.read(cx).workbench().clone();
            settings.terminal_open = true;
            self.app_state
                .update(cx, |state, cx| state.set_workbench(settings, cx));
        }
        self.ensure_pump(cx);
        cx.notify();
    }

    pub(crate) fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.terminal_open(cx);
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

    pub(super) fn close_terminal(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    /// 显式回收全部终端：退出应用时先于配置落盘调用，`Drop` 也走这里。
    pub(crate) fn shutdown_terminals(&mut self) {
        for tab in self.terminals.drain(..) {
            if let Some(mut pty) = tab.pty.borrow_mut().take() {
                pty.kill_and_wait();
            }
        }
        self.active_terminal = 0;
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

    fn begin_terminal_drag(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.terminal_drag_origin = Some((event.position.y.as_f32(), self.terminal_height(cx)));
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
            WorkbenchDrag::Terminal => self.apply_terminal_drag(event, window, cx),
            WorkbenchDrag::Panel => self.apply_panel_drag(event, cx),
            WorkbenchDrag::SideChat => self.apply_side_chat_drag(event, window, cx),
        }
    }

    /// 右栏宽度拖拽：向左拉变宽，范围 240..=560，松手即持久化。
    fn begin_panel_drag(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 注意：不能在此调用 `cx.stop_propagation()`，否则同元素 `.on_drag(...)`
        // 注册的 Bubble 阶段 `MouseDownEvent` 监听器收不到事件，拖拽无法启动。
        self.context_panel_drag_origin =
            Some((event.position.x.as_f32(), self.context_panel_width(cx)));
    }

    fn apply_panel_drag(&mut self, event: &DragMoveEvent<WorkbenchDrag>, cx: &mut Context<Self>) {
        let (start_x, start_width) = match self.context_panel_drag_origin {
            Some(origin) => origin,
            None => {
                let origin = (
                    event.event.position.x.as_f32(),
                    self.context_panel_width(cx),
                );
                self.context_panel_drag_origin = Some(origin);
                origin
            }
        };
        let width = (start_width - (event.event.position.x.as_f32() - start_x))
            .clamp(WORKBENCH_CONTEXT_WIDTH_MIN, WORKBENCH_CONTEXT_WIDTH_MAX);
        if (self.context_panel_width(cx) - width).abs() < 0.5 {
            return;
        }
        self.set_composer_pref(cx, |settings| settings.context_panel_width = width);
    }

    fn end_workbench_drag(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.terminal_drag_origin = None;
        self.context_panel_drag_origin = None;
        self.side_chat_ui.drag_origin = None;
    }

    fn render_workspace_row(
        &self,
        weak: &WeakEntity<Self>,
        node: &WorkspaceNode,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let muted = theme.muted_foreground;
        let workspace_id = node.workspace.id.clone();
        let expanded = !self.collapsed.contains(&workspace_id);
        let selected = self.active_workspace.as_deref() == Some(workspace_id.as_str());
        let name = node.workspace.name.clone();
        // 对齐 Kettu tokens.css:1101-1105 / 1845-1849（中性灰，与会话行完全一致）。
        let row_fg = if is_dark {
            gpui::white().alpha(0.80)
        } else {
            gpui::black().alpha(0.78)
        };
        let active_fg = if is_dark {
            gpui::white().alpha(0.90)
        } else {
            gpui::black().alpha(0.88)
        };
        let hover_bg = if is_dark {
            gpui::white().alpha(0.05)
        } else {
            gpui::black().alpha(0.03)
        };
        let active_bg = if is_dark {
            gpui::white().alpha(0.08)
        } else {
            gpui::black().alpha(0.055)
        };
        let text_color = if selected { active_fg } else { row_fg };

        let select_id = workspace_id.clone();
        let select_weak = weak.clone();
        let hover_weak = weak.clone();
        let hover_workspace = workspace_id.clone();
        let add_session = {
            let weak = weak.clone();
            let workspace_id = workspace_id.clone();
            let probe_id = workspace_id.clone();
            probe_dynamic(
                icon_action(
                    SharedString::from(format!("wb-ws-add-{}", node.workspace.id)),
                    gpui_kit::assets::IconName::Plus,
                    muted,
                )
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    let workspace_id = workspace_id.clone();
                    let _ = weak.update(cx, |view, cx| {
                        view.create_session(&workspace_id, cx);
                        let handle = view.home_composer.read(cx).focus_handle(cx);
                        handle.focus(window, cx);
                    });
                }),
                move || format!("wb-ws-add-{probe_id}"),
            )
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

        let row = h_flex()
            .id(SharedString::from(format!(
                "wb-workspace-{}",
                node.workspace.id
            )))
            .group("wb-workspace")
            .h(px(SESSION_ROW_HEIGHT))
            .w_full()
            .flex_shrink_0()
            .px_2()
            .gap(px(6.))
            .items_center()
            .rounded(px(8.))
            .cursor_pointer()
            .when(selected, |element| element.bg(active_bg))
            .hover(move |style| style.bg(hover_bg))
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                let select_id = select_id.clone();
                let _ = select_weak.update(cx, |view, cx| view.select_workspace(select_id, cx));
            })
            .on_hover(move |hovered, _, cx| {
                let hovered = *hovered;
                let workspace_id = hover_workspace.clone();
                let _ = hover_weak.update(cx, |view, cx| {
                    view.workspace_row_hover(&workspace_id, hovered, cx)
                });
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
                div()
                    .size(px(16.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(gpui_kit::assets::IconName::Folder)
                            .with_size(px(15.))
                            .text_color(if selected { active_fg } else { muted }),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(UI_FONT_SIZE))
                    .line_height(px(UI_ROW_LINE_HEIGHT))
                    .text_color(text_color)
                    .font_weight(FontWeight(WEIGHT_MEDIUM))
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
            );
        let bounds_workspace = workspace_id.clone();
        let bounds_weak = weak.clone();
        let row_probe_id = workspace_id.clone();
        div()
            .w_full()
            .flex_shrink_0()
            .on_children_prepainted(move |bounds, _, cx| {
                let Some(row_bounds) = bounds.first().copied() else {
                    return;
                };
                let _ = bounds_weak.update(cx, |view, cx| {
                    view.workspace_row_bounds(&bounds_workspace, row_bounds, cx)
                });
            })
            .child(probe_dynamic(row, move || {
                format!("wb-workspace-{row_probe_id}")
            }))
            .into_any_element()
    }

    /// 会话的实时状态：内存里的运行态优先于数据库快照。
    fn session_status(&self, session: &Session) -> SessionStatus {
        self.statuses
            .get(&session.id)
            .copied()
            .unwrap_or(session.status)
    }

    fn render_session_row(
        &mut self,
        weak: &WeakEntity<Self>,
        workspace_id: &str,
        session: &Session,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let primary = cx.theme().primary;
        let warning = cx.theme().warning;
        let danger = cx.theme().danger;
        let is_dark = cx.theme().mode.is_dark();
        let status = self.session_status(session);
        let status_dot = match status {
            SessionStatus::Idle => None,
            SessionStatus::Running => Some(primary),
            SessionStatus::WaitingApproval => Some(warning),
            SessionStatus::Error => Some(danger),
        };
        let selected = self.active_session.as_deref() == Some(session.id.as_str());
        // 对齐 Kettu tokens.css:1101-1105 / 1845-1849（中性灰，不用彩色 primary 底）。
        let row_fg = if is_dark {
            gpui::white().alpha(0.80)
        } else {
            gpui::black().alpha(0.78)
        };
        let active_fg = if is_dark {
            gpui::white().alpha(0.90)
        } else {
            gpui::black().alpha(0.88)
        };
        let hover_bg = if is_dark {
            gpui::white().alpha(0.05)
        } else {
            gpui::black().alpha(0.03)
        };
        let active_bg = if is_dark {
            gpui::white().alpha(0.08)
        } else {
            gpui::black().alpha(0.055)
        };
        let text_color = if selected { active_fg } else { row_fg };
        let select_weak = weak.clone();
        let renaming = self.renaming.as_deref() == Some(session.id.as_str());
        let session_id = session.id.clone();
        let workspace = workspace_id.to_string();
        let now = Instant::now();
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let motion_enabled = !reduce_motion;
        let leaving = self.pending_deletes.contains_key(session.id.as_str())
            || self.pending_archives.contains_key(session.id.as_str());
        let pinned = self.pinned_sessions.contains(session.id.as_str());
        // 撤销恢复的行换一个代次，重播一次 180ms 入场淡入；普通行保持 0。
        let row_generation = self
            .returning_sessions
            .get(session.id.as_str())
            .copied()
            .unwrap_or(0);
        let menu_open = self.session_menu_open.as_deref() == Some(session.id.as_str());
        let tools_opacity = {
            let tools = self
                .session_tools_hover
                .entry(session.id.clone())
                .or_insert_with(|| {
                    crate::motion::InterruptibleTransition::new(0.0, crate::motion::DURATION_FAST)
                });
            let opacity = if menu_open { 1.0 } else { tools.value_at(now) };
            if tools.is_running(now) {
                window.request_animation_frame();
            }
            opacity
        };
        // 隐藏态（静止）不占位、按钮不命中：Kettu 工具绝对定位在行尾，只悬停渐显。
        // 菜单打开期间保持挂载（见 `session_menu_open`）。
        let tools_visible = tools_opacity > 0.001 || menu_open;
        let hover_weak = weak.clone();
        let hover_id = session.id.clone();

        let pin_id = session.id.clone();
        let pin_weak = weak.clone();
        let archive_id = session.id.clone();
        let archive_weak = weak.clone();
        let more_id = session.id.clone();
        let more_menu_id = session.id.clone();
        let more_title = session.title.clone();
        let more_weak = weak.clone();
        let menu_open_weak = weak.clone();
        let menu_open_id = session.id.clone();
        // 外层包一层拦下左键冒泡：省略号自身的 mouse-down 已由 Button 处理，
        // 再冒到行上会顺带 select_session（Kettu `themed-row-menu` 同义）。
        // 工具只在可见时挂载（见行尾），隐藏态没有透明 Button/Hitbox，行尾不留死区。
        let more = probe(
            div()
                .id(SharedString::from(format!(
                    "wb-session-more-wrap-{}",
                    session.id
                )))
                .flex()
                .items_center()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    probe_dynamic(
                        Button::new(SharedString::from(format!("wb-session-more-{}", more_id)))
                            .ghost()
                            .xsmall()
                            .size(px(24.))
                            .icon(Icon::new(IconName::Ellipsis).with_size(px(15.)))
                            .tooltip("会话操作"),
                        {
                            let selector_id = session.id.clone();
                            move || format!("wb-session-more-{selector_id}")
                        },
                    )
                    .dropdown_menu(move |menu, _, cx| {
                        let danger = cx.theme().danger;
                        session_menu_items(&more_weak, &more_menu_id, &more_title, pinned, danger)
                            .into_iter()
                            .fold(menu, |menu, item| menu.item(item))
                    })
                    .on_open_change(move |open, _, cx| {
                        let open = *open;
                        let menu_id = menu_open_id.clone();
                        let _ = menu_open_weak.update(cx, |view, cx| {
                            if open {
                                view.session_menu_open = Some(menu_id.clone());
                                if let Some(transition) = view.session_tools_hover.get_mut(&menu_id)
                                {
                                    transition.set_immediate(1.0);
                                }
                            } else if view.session_menu_open.as_deref() == Some(menu_id.as_str()) {
                                view.session_menu_open = None;
                                let still_hovered =
                                    view.session_hovered.as_deref() == Some(menu_id.as_str());
                                if !still_hovered {
                                    if let Some(transition) =
                                        view.session_tools_hover.get_mut(&menu_id)
                                    {
                                        transition.set_immediate(0.0);
                                    }
                                }
                            }
                            cx.notify();
                        });
                    }),
                ),
            "wb-session-more",
        )
        .into_any_element();

        // 悬停置顶：Kettu 行尾三工具（更多 / 置顶 / 归档）里的 `kettu-pin-tool`，夹在中间；
        // 点击直接切换置顶（与菜单「置顶 / 取消置顶」同一入口）。
        let pin_tool = probe(
            div()
                .id(SharedString::from(format!(
                    "wb-session-pin-wrap-{}",
                    session.id
                )))
                .flex()
                .items_center()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    probe_dynamic(
                        Button::new(SharedString::from(format!(
                            "wb-session-pin-toggle-{}",
                            pin_id
                        )))
                        .ghost()
                        .xsmall()
                        .size(px(24.))
                        .icon(
                            Icon::new(if pinned {
                                IconName::PinOff
                            } else {
                                IconName::Pin
                            })
                            .with_size(px(14.)),
                        )
                        .tooltip(if pinned {
                            "取消置顶"
                        } else {
                            "置顶"
                        }),
                        {
                            let selector_id = session.id.clone();
                            move || format!("wb-session-pin-toggle-{selector_id}")
                        },
                    )
                    .on_click(move |_, _, cx| {
                        let _ =
                            pin_weak.update(cx, |view, cx| view.toggle_session_pin(&pin_id, cx));
                    }),
                ),
            "wb-session-pin-tool",
        )
        .into_any_element();

        // 行尾快捷归档：与 Kettu 的 `ui-as-chat-row__archive` 同位，排在省略号之后；
        // 点击直接走 `archive_session`（写 archived_at + 行退出 + 可撤销提示条）。
        let archive = probe(
            div()
                .id(SharedString::from(format!(
                    "wb-session-archive-wrap-{}",
                    session.id
                )))
                .flex()
                .items_center()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    probe_dynamic(
                        Button::new(SharedString::from(format!(
                            "wb-session-archive-{}",
                            archive_id
                        )))
                        .ghost()
                        .xsmall()
                        .size(px(24.))
                        .icon(Icon::new(IconName::Archive).with_size(px(14.)))
                        .tooltip("归档"),
                        {
                            let selector_id = session.id.clone();
                            move || format!("wb-session-archive-{selector_id}")
                        },
                    )
                    .on_click(move |_, _, cx| {
                        let _ = archive_weak
                            .update(cx, |view, cx| view.archive_session(&archive_id, cx));
                    }),
                ),
            "wb-session-archive",
        )
        .into_any_element();

        let body = if renaming {
            Input::new(&self.rename_input).small().into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(UI_FONT_SIZE))
                .line_height(px(UI_ROW_LINE_HEIGHT))
                .text_color(text_color)
                .font_weight(FontWeight(if selected {
                    WEIGHT_MEDIUM
                } else {
                    WEIGHT_NORMAL
                }))
                .child(session.title.clone())
                .into_any_element()
        };

        let select_handler = {
            let workspace = workspace.clone();
            let session_id = session_id.clone();
            move |_: &MouseDownEvent, _: &mut Window, cx: &mut App| {
                if leaving {
                    return;
                }
                let workspace = workspace.clone();
                let session_id = session_id.clone();
                let _ = select_weak.update(cx, |view, cx| {
                    view.select_session(&workspace, &session_id, cx)
                });
            }
        };

        let resolved_agent_id = if session.agent_id.is_empty() || session.agent_id == "workbench" {
            self.composer_agent_id(cx)
        } else {
            session.agent_id.clone()
        };
        let logo = div()
            .size(px(16.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                if resolved_agent_id.is_empty() || resolved_agent_id == "workbench" {
                    Icon::new(IconName::MessageCircle)
                        .with_size(px(14.))
                        .text_color(muted)
                        .into_any_element()
                } else {
                    agent_icon::agent_icon_for_theme(&resolved_agent_id, px(14.), text_color)
                },
            );

        let mut row = h_flex()
            .id(SharedString::from(format!("wb-session-{}", session.id)))
            .relative()
            .h(px(SESSION_ROW_HEIGHT))
            .w_full()
            .flex_shrink_0()
            .pl(px(22.))
            .pr(px(if tools_visible {
                8.0 + SESSION_TOOLS_RESERVE
            } else {
                8.0
            }))
            .gap(px(8.))
            .items_center()
            .rounded(px(8.))
            .cursor_pointer()
            .when(selected && !leaving, |element| element.bg(active_bg))
            .hover(move |style| style.bg(hover_bg))
            .on_hover(move |hovered, _, cx| {
                if leaving {
                    return;
                }
                let hovered = *hovered;
                let hover_id = hover_id.clone();
                let _ = hover_weak.update(cx, |view, cx| {
                    let now = Instant::now();
                    if hovered {
                        view.session_hovered = Some(hover_id.clone());
                    } else if view.session_hovered.as_deref() == Some(hover_id.as_str()) {
                        view.session_hovered = None;
                    }
                    // 菜单打开期间指针会移到弹层上（行收到 hover(false)）：
                    // 不能卸载工具，否则 keyed 菜单状态随卸载丢失、菜单立刻关闭。
                    if view.session_menu_open.as_deref() == Some(hover_id.as_str()) {
                        cx.notify();
                        return;
                    }
                    let reduce_motion = view.app_state.read(cx).reduce_motion();
                    let transition =
                        view.session_tools_hover.entry(hover_id).or_insert_with(|| {
                            crate::motion::InterruptibleTransition::new(
                                0.0,
                                crate::motion::DURATION_FAST,
                            )
                        });
                    // 进入 150ms 渐显；指针离开瞬隐（Kettu 侧栏 `transition: none`）。
                    transition.retarget(
                        if hovered { 1.0 } else { 0.0 },
                        now,
                        reduce_motion || !hovered,
                    );
                    cx.notify();
                });
            })
            .on_mouse_down(MouseButton::Left, select_handler)
            .child(logo);
        if pinned {
            let pin_selector_id = session.id.clone();
            row = row.child(probe_dynamic(
                div().flex_shrink_0().flex().items_center().child(
                    Icon::new(IconName::Pin)
                        .with_size(px(11.))
                        .text_color(muted),
                ),
                move || format!("wb-session-pin-{pin_selector_id}"),
            ));
        }
        let show_activity_time = self
            .app_state
            .read(cx)
            .config_snapshot()
            .sidebar_nav
            .sidebar_activity_time;
        row = row.child(body);
        if let Some(dot_color) = status_dot {
            if !tools_visible {
                row = row.child(
                    div()
                        .flex_shrink_0()
                        .size(px(6.))
                        .rounded(px(999.))
                        .bg(dot_color),
                );
            }
        } else if show_activity_time && !tools_visible && !renaming && session.updated_at > 0 {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            if let Some(label) = compact_relative_time(session.updated_at, now_ms) {
                row = row.child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(11.))
                        .line_height(px(16.))
                        .text_color(muted.alpha(0.75))
                        .child(label),
                );
            }
        }
        if !leaving && tools_visible {
            // Kettu `.ui-as-chat-row__tools`：绝对定位在行尾（right 4px），
            // 静止不挤压标题，悬停时由行的右内边距腾出 78px 预留。
            // 垂直居中按整个行高算：Kettu 的 `top: 3px` 配的是 30px 行 / 24px 按钮，
            // 这里的按钮是 16px，照抄 top 会让三枚图标整体高出约 3px。
            // 隐藏态整棵树不挂载：GPUI 的 disabled Button 仍会吞掉左键（死区），
            // 不能靠 opacity 0 / disabled 隐藏交互元素。
            row = row.child(
                div()
                    .absolute()
                    .top(px(0.))
                    .right(px(4.))
                    .h(px(SESSION_ROW_HEIGHT))
                    .opacity(tools_opacity)
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .child(more)
                    .child(pin_tool)
                    .child(archive),
            );
        }
        let row = probe_dynamic(row, {
            let row_id = session.id.clone();
            move || format!("wb-session-row-{row_id}")
        });

        if leaving {
            // 删除行安静退出（Kettu row-exit QUIET）：150ms 淡出左移 12px，
            // 再用 180ms 收高；reduce_motion 或窗口不在前台时不播动画——前者由
            // 侧栏过滤直接跳过，后者等时间到后随下一次重绘移除。
            if !motion_enabled {
                return row.into_any_element();
            }
            return row
                .with_animation(
                    crate::motion::transition_id(
                        "wb-session-row-exit",
                        &session.id,
                        row_generation,
                    ),
                    Animation::new(ROW_EXIT_TOTAL),
                    |this, delta| {
                        let elapsed = delta * ROW_EXIT_TOTAL.as_secs_f32();
                        let fade = (elapsed / ROW_EXIT_FADE.as_secs_f32()).clamp(0.0, 1.0);
                        let fade = crate::motion::ease_out_quint(fade);
                        let collapse = ((elapsed - ROW_EXIT_FADE.as_secs_f32())
                            / ROW_EXIT_COLLAPSE.as_secs_f32())
                        .clamp(0.0, 1.0);
                        let collapse = crate::motion::ease_standard(collapse);
                        this.opacity(1.0 - fade)
                            .relative()
                            .left(px(-12.0 * fade))
                            .h(px(SESSION_ROW_HEIGHT * (1.0 - collapse)))
                            .min_h_0()
                            .overflow_hidden()
                    },
                )
                .into_any_element();
        }

        // 右键菜单与悬停省略号共用同一组条目。
        let context_weak = weak.clone();
        let context_id = session.id.clone();
        let context_title = session.title.clone();
        let row = row.context_menu(move |menu, _, cx| {
            let danger = cx.theme().danger;
            session_menu_items(&context_weak, &context_id, &context_title, pinned, danger)
                .into_iter()
                .fold(menu, |menu, item| menu.item(item))
        });

        if motion_enabled {
            // 新会话行 / 撤销返回行有限淡入：180ms 从下方 4px 落位，播完即停。
            row.with_animation(
                crate::motion::transition_id("wb-session-row-in", &session.id, row_generation),
                Animation::new(crate::motion::DURATION_BASE).with_easing(crate::motion::ease_out),
                |this, delta| this.opacity(delta).relative().top(px(4.0 * (1.0 - delta))),
            )
            .into_any_element()
        } else {
            row.into_any_element()
        }
    }

    /// 侧栏主体：工作区 / 会话折叠树。
    ///
    /// 外层毛玻璃槽位与宽度由壳层统一提供，这里只铺满它。Kettu 的「项目」分组
    /// 只放项目与会话，不再叠一条「工作台」工具条（壳层顶栏已有新建 / 搜索）。
    pub(super) fn render_sidebar_body(
        &mut self,
        weak: &WeakEntity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.compact {
            // 紧凑窗格隐藏侧栏：分屏次窗格不渲染工作区 / 会话树。
            return div().into_any_element();
        }
        let muted = cx.theme().muted_foreground;
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let nodes = self.nodes.clone();
        let live_ids: HashSet<&str> = nodes
            .iter()
            .flat_map(|node| node.sessions.iter())
            .map(|session| session.id.as_str())
            .collect();
        self.session_tools_hover
            .retain(|id, _| live_ids.contains(id.as_str()));

        let mut tree = v_flex()
            .id("wb-tree")
            .flex_1()
            .min_h_0()
            .w_full()
            .px_2()
            .pb_2()
            .gap(px(2.))
            .overflow_y_scroll();
        let now = Instant::now();
        let live_workspaces: HashSet<&str> = nodes
            .iter()
            .map(|node| node.workspace.id.as_str())
            .collect();
        self.workspace_folds
            .retain(|id, _| live_workspaces.contains(id.as_str()));
        let mut folds_running = false;
        for node in &nodes {
            let expanded = !self.collapsed.contains(&node.workspace.id);
            let glide = self
                .workspace_folds
                .entry(node.workspace.id.clone())
                .or_insert_with(crate::motion::FoldGlide::new);
            glide.sync(expanded, now, reduce_motion);
            folds_running |= glide.is_running(now);
        }
        if folds_running {
            window.request_animation_frame();
        }
        for node in &nodes {
            let workspace_id = node.workspace.id.clone();
            tree = tree.child(self.render_workspace_row(weak, node, cx));
            let expanded = !self.collapsed.contains(&workspace_id);
            let (running, height, opacity) = self
                .workspace_folds
                .get(&workspace_id)
                .map(|g| (g.is_running(now), g.height_at(now), g.content_opacity(now)))
                .unwrap_or((false, 0.0, 0.0));
            if !expanded && !running {
                continue;
            }
            let mut rows = v_flex().w_full().flex_shrink_0().gap(px(2.));
            for session in &node.sessions {
                // 待删会话：退出动画播完（或 reduce_motion 立即）后不再占行。
                if let Some(pending) = self.pending_deletes.get(session.id.as_str()) {
                    if reduce_motion || pending.deleted_at.elapsed() >= ROW_EXIT_TOTAL {
                        continue;
                    }
                }
                rows =
                    rows.child(self.render_session_row(weak, &workspace_id, session, window, cx));
            }
            // 刚归档的行已从库里活动列表移出：退出动画期间继续在原工作区占位。
            let exiting_archives: Vec<Session> = self
                .pending_archives
                .values()
                .filter(|pending| {
                    pending.workspace_id == workspace_id
                        && !(reduce_motion || pending.archived_at.elapsed() >= ROW_EXIT_TOTAL)
                })
                .map(|pending| pending.session.clone())
                .collect();
            for session in exiting_archives {
                rows =
                    rows.child(self.render_session_row(weak, &workspace_id, &session, window, cx));
            }
            // Kettu `SidebarFold`：内容自然高度 320ms 滑行 + 内容 180ms 淡入淡出；
            // 收起动画播完才卸载会话行。
            let measure_id = workspace_id.clone();
            let measure_weak = weak.clone();
            let body = div()
                .w_full()
                .overflow_hidden()
                .opacity(opacity)
                .on_children_prepainted(move |bounds, _, cx| {
                    let Some(child) = bounds.first() else {
                        return;
                    };
                    let measured = child.size.height.as_f32();
                    let _ = measure_weak.update(cx, |view, cx| {
                        if let Some(glide) = view.workspace_folds.get_mut(&measure_id) {
                            if glide.set_measured(measured) {
                                cx.notify();
                            }
                        }
                    });
                });
            let body = if expanded && !running {
                body.child(rows)
            } else {
                body.h(px(height)).child(rows)
            };
            let body = if !expanded {
                body.occlude()
                    .capture_any_mouse_down(|_, _, cx| cx.stop_propagation())
            } else {
                body
            };
            tree = tree.child(body);
        }
        let tree = if nodes.is_empty() {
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
                        .text_size(px(UI_FONT_SIZE))
                        .line_height(px(UI_ROW_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                        .child("还没有工作区"),
                )
                .child(
                    div()
                        .text_size(px(SMALL_FONT_SIZE))
                        .line_height(px(HINT_LINE_HEIGHT))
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

        let import_button = {
            let weak = weak.clone();
            probe(
                Button::new("wb-sidebar-import-sessions")
                    .ghost()
                    .xsmall()
                    .selected(self.import_open)
                    .tooltip("导入外部 Agent 会话")
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .text_color(muted)
                            .child(
                                Icon::new(IconName::Import)
                                    .with_size(px(14.))
                                    .text_color(muted),
                            )
                            .child(
                                div()
                                    .text_size(px(CAPTION_FONT_SIZE))
                                    .line_height(px(CAPTION_LINE_HEIGHT))
                                    .child("导入会话"),
                            ),
                    )
                    .on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |view, cx| view.toggle_import_panel(cx));
                    }),
                "wb-sidebar-import-sessions",
            )
        };
        let sidebar_head = h_flex()
            .w_full()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .px(px(8.))
            .pt(px(2.))
            .pb(px(2.))
            .child(
                div()
                    .text_size(px(SMALL_FONT_SIZE))
                    .line_height(px(HINT_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                    .text_color(muted)
                    .child("会话"),
            )
            .child(import_button);

        let archived_section = self.render_archived_section(weak, cx);
        v_flex()
            .id("wb-sidebar")
            .size_full()
            .min_h_0()
            .text_color(cx.theme().foreground)
            .child(sidebar_head)
            .child(tree)
            .child(archived_section)
            .into_any_element()
    }

    /// 侧栏底部「已归档」区：默认收起，头部显示真实数量；展开后列出已归档会话，
    /// 每行只提供「恢复」动作（归档行不可选中，也不进入活动树 / 首页 Pickup）。
    fn render_archived_section(
        &self,
        weak: &WeakEntity<Self>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;
        let hover = cx.theme().muted.alpha(0.55);
        let count = self.archived_sessions.len();
        let expanded = self.archived_expanded;
        let label_color = if expanded || count > 0 {
            foreground
        } else {
            muted
        };
        let count_color = if count > 0 { muted } else { muted.alpha(0.6) };
        let toggle_weak = weak.clone();
        let toggle = probe(
            h_flex()
                .id("wb-archived-toggle")
                .w_full()
                .h(px(28.))
                .px_2()
                .gap_1()
                .items_center()
                .rounded(px(6.))
                .cursor_pointer()
                .text_color(label_color)
                .hover(move |style| style.bg(hover).text_color(foreground))
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    let _ = toggle_weak.update(cx, |view, cx| {
                        view.archived_expanded = !view.archived_expanded;
                        cx.notify();
                    });
                })
                .child(
                    Icon::new(if expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .with_size(px(12.))
                    .text_color(muted),
                )
                .child(
                    Icon::new(IconName::Archive)
                        .with_size(px(13.))
                        .text_color(muted),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(UI_FONT_SIZE))
                        .line_height(px(UI_ROW_LINE_HEIGHT))
                        .child("已归档"),
                )
                .child(probe_dynamic(
                    div()
                        .flex_shrink_0()
                        .text_size(px(CAPTION_FONT_SIZE))
                        .line_height(px(CAPTION_LINE_HEIGHT))
                        .text_color(count_color)
                        .child(count.to_string()),
                    || "wb-archived-count".to_string(),
                )),
            "wb-archived-toggle",
        );
        let mut section = v_flex()
            .id("wb-archived-section")
            .w_full()
            .flex_shrink_0()
            .px_2()
            .pb_2()
            .gap(px(2.))
            .child(toggle);
        if expanded {
            let mut body = v_flex()
                .id("wb-archived-body")
                .w_full()
                .flex_shrink_0()
                .gap(px(2.))
                .max_h(px(220.))
                .overflow_y_scroll();
            if self.archived_sessions.is_empty() {
                body = body.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_size(px(SMALL_FONT_SIZE))
                        .line_height(px(HINT_LINE_HEIGHT))
                        .text_color(muted)
                        .child("还没有已归档的会话"),
                );
            } else {
                let rows: Vec<AnyElement> = self
                    .archived_sessions
                    .iter()
                    .map(|entry| {
                        let session_id = entry.session.id.clone();
                        let restore_weak = weak.clone();
                        let restore_id = session_id.clone();
                        let restore = probe_dynamic(
                            Button::new(SharedString::from(format!(
                                "wb-archived-restore-btn-{session_id}"
                            )))
                            .ghost()
                            .xsmall()
                            .label("恢复")
                            .tooltip("恢复会话")
                            .on_click(move |_, _, cx| {
                                let id = restore_id.clone();
                                let _ = restore_weak.update(cx, |view, cx| {
                                    view.restore_archived_session(&id, cx);
                                });
                            }),
                            {
                                let id = session_id.clone();
                                move || format!("wb-archived-restore-{id}")
                            },
                        );
                        probe_dynamic(
                            h_flex()
                                .id(SharedString::from(format!(
                                    "wb-archived-row-{}",
                                    entry.session.id
                                )))
                                .w_full()
                                .h(px(SESSION_ROW_HEIGHT))
                                .flex_shrink_0()
                                .items_center()
                                .gap_2()
                                .pl(px(10.))
                                .pr_2()
                                .rounded(px(6.))
                                .child(
                                    Icon::new(IconName::Archive)
                                        .with_size(px(11.))
                                        .text_color(muted),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(UI_FONT_SIZE))
                                        .line_height(px(UI_ROW_LINE_HEIGHT))
                                        .text_color(muted)
                                        .child(entry.session.title.clone()),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .max_w(px(72.))
                                        .truncate()
                                        .text_size(px(SMALL_FONT_SIZE))
                                        .line_height(px(SMALL_LINE_HEIGHT))
                                        .text_color(muted.alpha(0.7))
                                        .child(entry.workspace_name.clone()),
                                )
                                .child(restore),
                            {
                                let id = session_id.clone();
                                move || format!("wb-archived-row-{id}")
                            },
                        )
                        .into_any_element()
                    })
                    .collect();
                body = body.children(rows);
            }
            section = section.child(probe(body, "wb-archived-body"));
        }
        probe(section, "wb-archived-section").into_any_element()
    }

    /// 当前外观解析出的排版快照（Kettu 字号 / 行高 / 字重 token）。
    fn typography(&self, cx: &App) -> Typography {
        crate::theme_bridge::typography(self.app_state.read(cx).appearance())
    }

    fn render_main_header(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;
        let border = cx.theme().border;
        let is_dark = cx.theme().mode.is_dark();
        let typography = self.typography(cx);
        let workspace_name = self.active_node().map(|node| node.workspace.name.clone());
        let session_title = self.active_session().map(|session| session.title.clone());
        let session_agent_id = self
            .active_session()
            .map(|session| {
                if session.agent_id.is_empty() || session.agent_id == "workbench" {
                    self.composer_agent_id(cx)
                } else {
                    session.agent_id.clone()
                }
            })
            .unwrap_or_default();
        // Kettu 顶栏：普通会话不叠状态点、不带 `workspace /` 前缀，
        // 仅保留 `[Agent 图标] [标题] [⌄ 更多菜单]`。
        let header_mark = div()
            .flex_shrink_0()
            .size(px(16.))
            .flex()
            .items_center()
            .justify_center()
            .child(
                if session_agent_id.is_empty() || session_agent_id == "workbench" {
                    Icon::new(IconName::MessageCircle)
                        .with_size(px(15.))
                        .text_color(muted)
                        .into_any_element()
                } else {
                    agent_icon::agent_icon_for_theme(&session_agent_id, px(16.), foreground)
                },
            );
        let weak = cx.entity().downgrade();
        let branch = self
            .context_panel
            .git
            .as_ref()
            .filter(
                |_| match (self.context_panel.git_root.as_deref(), self.workspace_cwd()) {
                    (Some(root), Some(dir)) => std::path::Path::new(root) == dir,
                    _ => false,
                },
            )
            .and_then(|git| git.branch.clone())
            .filter(|branch| !branch.is_empty());
        let branch_badge = branch.map(|branch| {
            // 对齐 Kettu `session/header.css` `.ks-chip`：26px 高、7px 圆角、静息态无底、悬浮淡灰。
            let chip_hover_bg = if is_dark {
                gpui::white().alpha(0.06)
            } else {
                gpui::black().alpha(0.04)
            };
            h_flex()
                .flex_shrink_0()
                .h(px(26.))
                .gap(px(5.))
                .items_center()
                .rounded(px(7.))
                .px(px(7.))
                .text_color(muted)
                .hover(move |style| style.bg(chip_hover_bg).text_color(foreground))
                .child(Icon::new(gpui_kit::assets::IconName::GitBranch).with_size(px(12.)))
                .child(div().text_size(px(typography.caption_size)).child(branch))
                .into_any_element()
        });
        // 对齐 Kettu `header-tools.tsx` + `.kp-bar-tools` / `.kp-tool`：
        // 无分隔线；按设置显隐「Swarm（条件）」「看板」「文件」「侧聊」，分屏时显示「关闭窗格」，
        // 右栏收起时显示「显示侧边面板」（右栏展开后该开关移至右栏顶行最右）。
        // 28×28px、r=8px、16px 图标、gap=2px，共享一张 GlideHighlight 圆角底块平滑滑行。
        let panel_open = self.context_panel_open();
        let active_tab = self.context_panel.tab;
        let show_swarm = !self
            .header_tools_hidden
            .contains(&melody_core::WorkbenchHeaderTool::Swarm)
            && self.active_swarm_snapshot().is_some();
        let show_board = !self
            .header_tools_hidden
            .contains(&melody_core::WorkbenchHeaderTool::Board);
        let show_files = !self
            .header_tools_hidden
            .contains(&melody_core::WorkbenchHeaderTool::Files);
        let show_side_chat = !self
            .header_tools_hidden
            .contains(&melody_core::WorkbenchHeaderTool::SideChat);
        let swarm_dot = self.active_swarm_snapshot().and_then(|snap| {
            if snap
                .posts
                .iter()
                .any(|p| p.kind == melody_core::swarm::SwarmPostKind::Stall)
            {
                Some(if is_dark {
                    rgb(0xfbbf24).into()
                } else {
                    rgb(0xd97706).into()
                })
            } else if snap.status == melody_core::swarm::SwarmStatus::Active {
                Some(cx.theme().primary)
            } else {
                None
            }
        });
        let side_chat_dot = self
            .active_session
            .as_deref()
            .filter(|sid| self.side_chat_ui.is_answering(sid))
            .map(|_| cx.theme().primary);
        let split_toggle = self.split_toggle.clone();
        let split_close = self.split_close.clone();
        let compact = self.compact;

        type ToolClick = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
        type HeaderToolItem = (
            &'static str,
            IconName,
            SharedString,
            bool,
            Option<Hsla>,
            ToolClick,
        );
        let mut header_tools: Vec<HeaderToolItem> = Vec::with_capacity(6);
        if show_swarm {
            let weak = weak.clone();
            header_tools.push((
                "wb-header-swarm",
                IconName::Network,
                "Swarm 协作".into(),
                panel_open && active_tab == ContextTab::Swarm,
                swarm_dot,
                Rc::new(move |_, _, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        view.toggle_context_tab(ContextTab::Swarm, cx)
                    });
                }),
            ));
        }
        if show_board {
            let weak = weak.clone();
            header_tools.push((
                "wb-header-board",
                IconName::LayoutDashboard,
                "看板".into(),
                panel_open && active_tab == ContextTab::Board,
                None,
                Rc::new(move |_, _, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        view.toggle_context_tab(ContextTab::Board, cx)
                    });
                }),
            ));
        }
        if show_files {
            let weak = weak.clone();
            header_tools.push((
                "wb-header-files",
                IconName::Folder,
                "文件".into(),
                panel_open && active_tab == ContextTab::Files,
                None,
                Rc::new(move |_, _, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        view.toggle_context_tab(ContextTab::Files, cx)
                    });
                }),
            ));
        }
        if show_side_chat {
            let weak = weak.clone();
            header_tools.push((
                "wb-header-side-chat",
                IconName::MessageCircle,
                "侧聊".into(),
                self.side_chat_ui.open,
                side_chat_dot,
                Rc::new(move |_, _, cx| {
                    let _ = weak.update(cx, |view, cx| view.toggle_side_chat(cx));
                }),
            ));
        }
        if self.compact || self.split_open {
            header_tools.push((
                "wb-header-split-close",
                IconName::X,
                "关闭窗格".into(),
                false,
                None,
                Rc::new(move |_, window, cx| {
                    if compact {
                        if let Some(handler) = split_close.clone() {
                            handler(window, cx);
                        }
                    } else if let Some(handler) = split_toggle.clone() {
                        handler(window, cx);
                    }
                }),
            ));
        }
        // 对齐 Kettu `header-tools.tsx`：悬浮看板无顶栏关闭键，仅在停靠侧栏展开时隐藏此按钮
        // （停靠侧栏的标签栏最右自带同坐标的关闭键）。
        if !panel_open || active_tab == ContextTab::Board {
            let weak = weak.clone();
            let hint = crate::shortcuts::shortcut_hint("toggle-workbench-context-panel");
            let tooltip: SharedString = if hint.is_empty() {
                "显示侧边面板".into()
            } else {
                format!("显示侧边面板 {hint}").into()
            };
            header_tools.push((
                "wb-header-context-panel",
                IconName::PanelRight,
                tooltip,
                false,
                None,
                Rc::new(move |_, _, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        if view.context_panel_open() && view.context_panel.tab == ContextTab::Board
                        {
                            view.open_context_tab(ContextTab::Files, cx);
                        } else {
                            view.toggle_context_panel(cx);
                        }
                    });
                }),
            ));
        }

        struct HeaderToolsGlideState {
            hovered: Option<usize>,
            over: bool,
            glide: crate::motion::GlideTransition,
        }
        impl HeaderToolsGlideState {
            fn new() -> Self {
                Self {
                    hovered: None,
                    over: false,
                    glide: crate::motion::GlideTransition::with_easing(
                        crate::motion::GlideRect::new(0.0, 0.0, 28.0, 28.0),
                        crate::motion::DURATION_FAST,
                        crate::motion::ease_picker_glide,
                    ),
                }
            }
        }
        let glide_key = if self.compact {
            "wb-header-tools-glide-compact"
        } else {
            "wb-header-tools-glide-main"
        };
        let glide_state = window.use_keyed_state(ElementId::Name(glide_key.into()), cx, |_, _| {
            HeaderToolsGlideState::new()
        });
        const TOOL_SIZE: f32 = 28.0;
        const TOOL_GAP: f32 = 2.0;
        let tool_x = |idx: usize| -> f32 { idx as f32 * (TOOL_SIZE + TOOL_GAP) };
        let now_tools = Instant::now();
        let motion_on = crate::motion::motion_enabled(cx);
        let (glide_rect, glide_opacity, glide_running, hovered_idx) =
            glide_state.update(cx, |state, _| {
                let target = state
                    .hovered
                    .filter(|idx| state.over && *idx < header_tools.len());
                if let Some(idx) = target {
                    let rect =
                        crate::motion::GlideRect::new(tool_x(idx), 0.0, TOOL_SIZE, TOOL_SIZE);
                    state.glide.retarget(rect, true, now_tools, !motion_on);
                } else {
                    let idle = state.glide.rect_at(now_tools);
                    state.glide.retarget(idle, false, now_tools, !motion_on);
                }
                (
                    state.glide.rect_at(now_tools),
                    state.glide.opacity_at(now_tools),
                    state.glide.is_running(now_tools),
                    target,
                )
            });
        if glide_running {
            window.request_animation_frame();
        }
        let hover_fill = if is_dark {
            gpui::white().alpha(0.06)
        } else {
            gpui::black().alpha(0.04)
        };
        let selected_fill = if is_dark {
            gpui::white().alpha(0.08)
        } else {
            gpui::black().alpha(0.055)
        };
        let pane_muted_fg = foreground.alpha(0.52);

        let host_leave = glide_state.clone();
        let mut bar_tools = h_flex()
            .id(if self.compact {
                "wb-header-tools-compact"
            } else {
                "wb-header-tools-main"
            })
            .relative()
            .flex_shrink_0()
            .h(px(TOOL_SIZE))
            .items_center()
            .gap(px(TOOL_GAP))
            .on_hover(move |over, _, cx| {
                host_leave.update(cx, |state, cx| {
                    if state.over != *over {
                        state.over = *over;
                        if !*over {
                            state.hovered = None;
                        }
                        cx.notify();
                    }
                });
            });
        if glide_opacity > 0.004 {
            bar_tools = bar_tools.child(
                div()
                    .absolute()
                    .left(px(glide_rect.x))
                    .top(px(0.))
                    .size(px(TOOL_SIZE))
                    .rounded(px(8.))
                    .bg(hover_fill)
                    .opacity(glide_opacity),
            );
        }
        for (idx, (id, icon, tooltip, pressed, dot_color, on_click)) in
            header_tools.into_iter().enumerate()
        {
            let row_glide = glide_state.clone();
            let fg = if pressed || hovered_idx == Some(idx) {
                foreground
            } else {
                pane_muted_fg
            };
            let btn = div()
                .id(id)
                .relative()
                .flex_shrink_0()
                .size(px(TOOL_SIZE))
                .rounded(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .text_color(fg)
                .when(pressed, |el| el.bg(selected_fill))
                .cursor_pointer()
                .on_hover(move |hovered, _, cx| {
                    if *hovered {
                        row_glide.update(cx, |state, cx| {
                            if state.hovered != Some(idx) || !state.over {
                                state.over = true;
                                state.hovered = Some(idx);
                                cx.notify();
                            }
                        });
                    }
                })
                .on_click(move |ev, window, cx| on_click(ev, window, cx))
                .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                .child(Icon::new(icon).with_size(px(16.)))
                .when_some(dot_color, |el, dot| {
                    el.child(
                        div()
                            .absolute()
                            .top(px(5.))
                            .right(px(5.))
                            .size(px(6.))
                            .rounded(px(999.))
                            .bg(dot),
                    )
                });
            bar_tools = bar_tools.child(probe(btn, id));
        }
        let session_menu = {
            let now = Instant::now();
            let reduce_motion = self.app_state.read(cx).reduce_motion();
            self.header_menu_presence
                .set_open(self.header_menu_open, now, reduce_motion);
            if self.header_menu_presence.is_running(now) {
                window.request_animation_frame();
            }
            let menu_visible = self.header_menu_open || self.header_menu_presence.is_mounted(now);
            let menu_progress = self.header_menu_presence.progress(now);

            let weak = weak.clone();
            let session_id = self.active_session.clone();
            let session_title_for_menu = session_title.clone().unwrap_or_default();
            let import_open = self.import_open;
            let worktree_enabled =
                self.active_workspace.is_some() && self.engine.borrow().is_some();
            let saved = session_id.as_ref().is_some_and(|id| {
                !self
                    .draft_session
                    .as_ref()
                    .is_some_and(|draft| &draft.id == id)
            });
            let engine_ready = self.engine.borrow().is_some();
            let running = session_id
                .as_deref()
                .is_some_and(|id| self.session_is_running(id));
            let fork_pending = session_id
                .as_ref()
                .is_some_and(|id| self.pending_fork.contains(id));
            let fork_enabled = saved && engine_ready && !running && !fork_pending;
            let fork_label = if fork_pending {
                "分叉中…"
            } else {
                "从这里另开会话"
            };
            let menu_agents = self.agents.clone();
            let menu_disabled: HashSet<String> =
                self.agents_settings.disabled.iter().cloned().collect();
            let menu_probe_errors = self.agent_probe_errors.clone();
            let current_agent = self.composer_agent_id(cx);
            let display_agent_id = if session_agent_id.is_empty() || session_agent_id == "workbench"
            {
                current_agent.clone()
            } else {
                session_agent_id.clone()
            };
            let display_agent_name = self
                .agents
                .iter()
                .find(|a| a.id == display_agent_id)
                .map(|a| a.name.clone())
                .unwrap_or_else(|| {
                    if display_agent_id.is_empty() {
                        "Agent".to_string()
                    } else {
                        display_agent_id.clone()
                    }
                });
            let total_tokens: u64 = self
                .active_session
                .as_deref()
                .and_then(|id| self.chats.get(id))
                .map(|chat| {
                    chat.blocks
                        .iter()
                        .filter_map(|b| match b {
                            Block::Assistant(a) => a.usage.as_ref(),
                            _ => None,
                        })
                        .map(|u| u.input_tokens + u.output_tokens + u.cache_read_tokens)
                        .sum()
                })
                .unwrap_or(0);
            let model_sub = {
                let settings = self.app_state.read(cx).workbench();
                let mut parts = Vec::new();
                if let Some(model) = settings.composer_model.as_deref().filter(|m| !m.is_empty()) {
                    parts.push(model.to_string());
                }
                if total_tokens > 0 {
                    parts.push(format!("{} tokens", format_token_compact(total_tokens)));
                }
                parts.join(" · ")
            };
            let has_context = self
                .active_session
                .as_deref()
                .and_then(|session_id| self.chats.get(session_id))
                .is_some_and(|chat| {
                    chat.blocks.iter().any(|block| match block {
                        Block::User { text, .. } => !text.trim().is_empty(),
                        Block::Assistant(assistant) => !assistant.text.trim().is_empty(),
                        _ => false,
                    })
                });
            let can_handoff = has_context && self.active_workspace.is_some();

            let trigger = probe(
                Button::new("wb-header-session-menu")
                    .ghost()
                    .xsmall()
                    .selected(menu_visible)
                    .tooltip("会话操作")
                    .icon(
                        Icon::new(IconName::ChevronDown)
                            .with_size(px(14.))
                            .text_color(if menu_visible { foreground } else { muted }),
                    ),
                "wb-header-session-menu",
            );

            let panel = if menu_visible {
                let popover_bg = if is_dark {
                    cx.theme().popover
                } else {
                    cx.theme().background
                };
                let hover_bg = cx.theme().muted.alpha(if is_dark { 0.36 } else { 0.42 });
                let danger = cx.theme().danger;
                let opacity = crate::motion::presence_opacity(menu_progress);
                let shadow_strength = opacity * opacity * opacity;
                let divider = || div().w_full().h(px(1.)).my(px(4.)).bg(border.alpha(0.55));
                type HeaderMenuAction = Box<
                    dyn FnOnce(&mut WorkbenchView, &mut Window, &mut Context<WorkbenchView>)
                        + 'static,
                >;
                let menu_row = |id: SharedString,
                                icon: IconName,
                                label: SharedString,
                                shortcut: Option<&'static str>,
                                enabled: bool,
                                danger_tone: bool,
                                weak_close: WeakEntity<Self>,
                                action: HeaderMenuAction| {
                    let fg = if !enabled {
                        muted.alpha(0.5)
                    } else if danger_tone {
                        danger
                    } else {
                        foreground
                    };
                    let icon_fg = if !enabled {
                        muted.alpha(0.45)
                    } else if danger_tone {
                        danger
                    } else {
                        muted
                    };
                    let mut row = h_flex()
                        .id(id)
                        .w_full()
                        .h(px(30.))
                        .px(px(8.))
                        .gap(px(8.))
                        .items_center()
                        .rounded(px(7.))
                        .when(enabled, |this| {
                            this.cursor_pointer().hover(move |s| {
                                s.bg(if danger_tone {
                                    danger.alpha(0.10)
                                } else {
                                    hover_bg
                                })
                            })
                        })
                        .child(
                            Icon::new(icon)
                                .with_size(px(14.))
                                .text_color(icon_fg)
                                .flex_shrink_0(),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(13.))
                                .text_color(fg)
                                .child(label),
                        );
                    if let Some(sc) = shortcut {
                        row = row.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.5))
                                .text_color(muted.alpha(0.75))
                                .child(sc),
                        );
                    }
                    if enabled {
                        let action_cell = RefCell::new(Some(action));
                        row = row.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            if let Some(act) = action_cell.borrow_mut().take() {
                                let _ = weak_close.update(cx, |view, cx| {
                                    view.close_header_menu(cx);
                                    act(view, window, cx);
                                });
                            }
                        });
                    }
                    row
                };

                // Header card (matches Kettu `SessionMenuHeader`)
                let head = h_flex()
                    .w_full()
                    .px(px(8.))
                    .pt(px(8.))
                    .pb(px(8.))
                    .gap(px(10.))
                    .items_center()
                    .child(
                        div()
                            .size(px(28.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(if display_agent_id.is_empty() {
                                Icon::new(IconName::Bot)
                                    .with_size(px(22.))
                                    .text_color(foreground)
                                    .into_any_element()
                            } else {
                                agent_icon::agent_icon_for_theme(
                                    &display_agent_id,
                                    px(24.),
                                    foreground,
                                )
                            }),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(foreground)
                                    .child(display_agent_name),
                            )
                            .when(!model_sub.is_empty(), |this| {
                                this.child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.5))
                                        .text_color(muted)
                                        .child(model_sub),
                                )
                            }),
                    );

                let mut list = v_flex().w_full().gap(px(1.));
                if let Some(sid) = session_id.clone() {
                    let sid_rename = sid.clone();
                    let title_rename = session_title_for_menu.clone();
                    list = list.child(menu_row(
                        "wb-hdr-menu-rename".into(),
                        IconName::Pencil,
                        "重命名…".into(),
                        Some("R"),
                        true,
                        false,
                        weak.clone(),
                        Box::new(move |view, window, cx| {
                            view.start_rename(&sid_rename, &title_rename, window, cx);
                        }),
                    ));
                }
                list = list.child(probe(
                    menu_row(
                        "wb-hdr-menu-fork".into(),
                        IconName::Split,
                        fork_label.into(),
                        Some("F"),
                        fork_enabled,
                        false,
                        weak.clone(),
                        Box::new(move |view, _, cx| {
                            view.fork_session_native(cx);
                        }),
                    ),
                    "wb-header-native-fork",
                ));
                list = list.child(probe(
                    menu_row(
                        "wb-hdr-menu-worktree".into(),
                        IconName::GitBranch,
                        "在新 Worktree 中新建会话".into(),
                        None,
                        worktree_enabled,
                        false,
                        weak.clone(),
                        Box::new(move |view, _, cx| {
                            view.new_session_in_new_worktree(cx);
                        }),
                    ),
                    "wb-header-worktree-session",
                ));
                list = list.child(divider());
                {
                    let sid_export = session_id.clone();
                    let has_sid = sid_export.is_some();
                    list = list.child(menu_row(
                        "wb-hdr-menu-export".into(),
                        IconName::FileDown,
                        "导出为 Markdown".into(),
                        None,
                        has_sid,
                        false,
                        weak.clone(),
                        Box::new(move |view, window, cx| {
                            if let Some(sid) = sid_export {
                                view.export_session_markdown(&sid, window, cx);
                            }
                        }),
                    ));
                }
                list = list.child(probe(
                    menu_row(
                        "wb-hdr-menu-import".into(),
                        IconName::Import,
                        if import_open {
                            "关闭导入面板"
                        } else {
                            "导入会话"
                        }
                        .into(),
                        None,
                        true,
                        false,
                        weak.clone(),
                        Box::new(move |view, _, cx| {
                            view.toggle_import_panel(cx);
                        }),
                    ),
                    "wb-header-import-sessions",
                ));
                list = list.child(divider());
                let mut first_delegate = true;
                for agent in menu_agents.iter().filter(|a| a.installed) {
                    let id = agent.id.clone();
                    let enabled = !menu_disabled.contains(&agent.id);
                    let label = agent_menu_label(
                        agent,
                        menu_probe_errors.get(&agent.id).map(String::as_str),
                    );
                    let row = menu_row(
                        SharedString::from(format!("wb-hdr-menu-del-{id}")),
                        IconName::Split,
                        format!("委派给 {label}").into(),
                        None,
                        enabled,
                        false,
                        weak.clone(),
                        Box::new(move |view, window, cx| {
                            view.start_delegation(id, window, cx);
                        }),
                    );
                    if first_delegate {
                        first_delegate = false;
                        list = list.child(probe(
                            probe(row, "wb-header-delegate"),
                            "wb-header-delegate-slot",
                        ));
                    } else {
                        list = list.child(row);
                    }
                }
                if first_delegate {
                    list = list.child(probe(
                        probe(
                            menu_row(
                                "wb-hdr-menu-del-none".into(),
                                IconName::Split,
                                "委派（没有可用的 Agent）".into(),
                                None,
                                false,
                                false,
                                weak.clone(),
                                Box::new(|_, _, _| {}),
                            ),
                            "wb-header-delegate",
                        ),
                        "wb-header-delegate-slot",
                    ));
                }
                let mut first_handoff = true;
                for agent in menu_agents
                    .iter()
                    .filter(|a| a.installed && !menu_disabled.contains(&a.id))
                {
                    let id = agent.id.clone();
                    let is_current = id == current_agent;
                    let label = if is_current {
                        format!("交接给 {}（当前）", agent.name)
                    } else {
                        format!(
                            "交接给 {}",
                            agent_menu_label(
                                agent,
                                menu_probe_errors.get(&agent.id).map(String::as_str),
                            )
                        )
                    };
                    let row = menu_row(
                        SharedString::from(format!("wb-hdr-menu-ho-{id}")),
                        IconName::ArrowRight,
                        label.into(),
                        None,
                        !is_current && can_handoff,
                        false,
                        weak.clone(),
                        Box::new(move |view, window, cx| {
                            view.handoff_to_agent(id, window, cx);
                        }),
                    );
                    if first_handoff {
                        first_handoff = false;
                        list = list.child(probe(row, "wb-header-handoff"));
                    } else {
                        list = list.child(row);
                    }
                }
                if first_handoff {
                    list = list.child(probe(
                        menu_row(
                            "wb-hdr-menu-ho-none".into(),
                            IconName::ArrowRight,
                            "交接（没有可用的 Agent）".into(),
                            None,
                            false,
                            false,
                            weak.clone(),
                            Box::new(|_, _, _| {}),
                        ),
                        "wb-header-handoff",
                    ));
                }
                list = list.child(divider());
                list = list.child(menu_row(
                    "wb-hdr-menu-refresh".into(),
                    IconName::RefreshCw,
                    "刷新".into(),
                    None,
                    true,
                    false,
                    weak.clone(),
                    Box::new(|view, _, cx| {
                        view.reload(cx);
                        cx.notify();
                    }),
                ));
                list = list.child(menu_row(
                    "wb-hdr-menu-harness".into(),
                    IconName::Wrench,
                    if self.harness_open {
                        "关闭 Harness 管理"
                    } else {
                        "Harness 管理"
                    }
                    .into(),
                    None,
                    true,
                    false,
                    weak.clone(),
                    Box::new(|view, _, cx| {
                        view.toggle_harness_panel(cx);
                    }),
                ));
                if let Some(sid) = session_id.clone() {
                    let sid_archive = sid.clone();
                    let sid_delete = sid;
                    list = list.child(divider());
                    list = list.child(menu_row(
                        "wb-hdr-menu-archive".into(),
                        IconName::Archive,
                        "归档".into(),
                        Some("A"),
                        saved,
                        false,
                        weak.clone(),
                        Box::new(move |view, _, cx| {
                            view.archive_session(&sid_archive, cx);
                        }),
                    ));
                    list = list.child(menu_row(
                        "wb-hdr-menu-delete".into(),
                        IconName::Trash,
                        "删除…".into(),
                        Some("⌫"),
                        true,
                        true,
                        weak.clone(),
                        Box::new(move |view, _, cx| {
                            view.delete_session(&sid_delete, cx);
                        }),
                    ));
                }

                Some(
                    v_flex()
                        .id("wb-header-session-panel")
                        .w(px(264.))
                        .p(px(6.))
                        .rounded(px(12.))
                        .bg(popover_bg)
                        .border_1()
                        .border_color(border.alpha(0.65))
                        .shadow(vec![
                            box_shadow(
                                px(0.),
                                px(8.),
                                px(24.),
                                px(0.),
                                gpui::black().alpha(0.14 * shadow_strength),
                            ),
                            box_shadow(
                                px(0.),
                                px(2.),
                                px(6.),
                                px(0.),
                                gpui::black().alpha(0.06 * shadow_strength),
                            ),
                        ])
                        .relative()
                        .top(crate::motion::presence_offset(menu_progress) * -0.5)
                        .opacity(opacity)
                        .child(head)
                        .child(divider())
                        .child(
                            div()
                                .id("wb-header-session-scroll")
                                .w_full()
                                .max_h(px(420.))
                                .overflow_y_scroll()
                                .child(list),
                        ),
                )
            } else {
                None
            };

            let weak_open = weak.clone();
            let mut popover = Popover::new("wb-header-session-popover")
                .anchor(Anchor::TopLeft)
                .offset(px(6.))
                .appearance(false)
                .overlay_closable(true)
                .open(menu_visible)
                .on_open_change(move |open, _, cx| {
                    let open = *open;
                    let _ = weak_open.update(cx, |view, cx| {
                        view.header_menu_open = open;
                        if open {
                            if view.model_menu_open {
                                view.close_model_menu(cx);
                            }
                            if view.mode_menu_open {
                                view.close_mode_menu(cx);
                            }
                            if view.workspace_menu_open {
                                view.close_workspace_menu(cx);
                            }
                        }
                        let reduce_motion = view.app_state.read(cx).reduce_motion();
                        view.header_menu_presence
                            .set_open(open, Instant::now(), reduce_motion);
                        cx.notify();
                    });
                })
                .trigger(trigger);
            if let Some(panel) = panel {
                popover = popover.child(panel);
            }
            popover.into_any_element()
        };
        let title_text = session_title
            .or(workspace_name)
            .unwrap_or_else(|| "工作台".to_string());
        let title_crumb = h_flex()
            .min_w_0()
            .flex_1()
            .gap(px(6.))
            .items_center()
            .child(header_mark)
            .child(
                div()
                    .min_w_0()
                    .max_w(relative(0.85))
                    .truncate()
                    .text_size(px(typography.subheading_size))
                    .line_height(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(foreground)
                    .child(title_text),
            )
            .child(session_menu);
        let has_branch = branch_badge.is_some();
        h_flex()
            .h(px(HEADER_HEIGHT))
            .flex_shrink_0()
            .px(px(14.))
            .gap(px(4.))
            .items_center()
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(6.))
                    .items_center()
                    .child(title_crumb)
                    .children(branch_badge),
            )
            .when(has_branch, |this| {
                this.child(
                    div()
                        .flex_shrink_0()
                        .w(px(1.))
                        .h(px(16.))
                        .mx(px(4.))
                        .bg(border.alpha(0.75)),
                )
            })
            .child(bar_tools)
            .into_any_element()
    }

    /// 顶栏 Harness 按钮：展开 / 收起右侧管理面板，并持久化。
    pub(super) fn toggle_harness_panel(&mut self, cx: &mut Context<Self>) {
        self.harness_open = !self.harness_open;
        let next = self.harness_open;
        self.app_state.update(cx, |state, cx| {
            let mut settings = state.workbench().clone();
            settings.harness_panel_open = next;
            state.set_workbench(settings, cx);
        });
        cx.notify();
    }

    /// 右侧 Harness 管理面板：当前 Harness 选择器 + 内嵌 Agent 管理页。
    fn render_harness_panel(
        &mut self,
        weak: &WeakEntity<Self>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let close = {
            let weak = weak.clone();
            icon_action("wb-harness-close", IconName::PanelRight, muted).on_mouse_down(
                MouseButton::Left,
                move |_, _, cx| {
                    let _ = weak.update(cx, |view, cx| view.toggle_harness_panel(cx));
                },
            )
        };
        let head = h_flex()
            .h(px(32.))
            .w_full()
            .flex_shrink_0()
            .gap_2()
            .items_center()
            .px(px(12.))
            .border_b_1()
            .border_color(border.alpha(0.4))
            .child(Icon::new(IconName::Wrench).size_4().text_color(muted))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Harness"),
            )
            .child(div().flex_1())
            .child(close);
        let selector = self.render_harness_selector(weak, cx);
        let page = self.harness_page.clone().into_any_element();
        probe(
            v_flex()
                .id("wb-harness-panel")
                .h_full()
                .w(px(HARNESS_PANEL_WIDTH))
                .flex_shrink_0()
                .min_w_0()
                .bg(cx.theme().background)
                .border_l_1()
                .border_color(border.alpha(0.35))
                .child(head)
                .child(
                    h_flex()
                        .w_full()
                        .flex_shrink_0()
                        .gap_2()
                        .items_center()
                        .px(px(12.))
                        .py(px(8.))
                        .border_b_1()
                        .border_color(border.alpha(0.3))
                        .child(
                            div()
                                .text_size(px(SMALL_FONT_SIZE))
                                .line_height(px(HINT_LINE_HEIGHT))
                                .text_color(muted)
                                .child("当前 Harness"),
                        )
                        .child(div().flex_1())
                        .child(selector),
                )
                .child(
                    div()
                        .id("wb-harness-body")
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_y_scroll()
                        .px(px(12.))
                        .py(px(12.))
                        .child(page),
                ),
            "wb-harness-panel",
        )
        .into_any_element()
    }

    /// 面板顶部的 Harness 选择器：切换后立刻落配置并重新探测。
    fn render_harness_selector(
        &self,
        weak: &WeakEntity<Self>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let agents = self.agents.clone();
        let selected = self.composer_agent_id(cx);
        let explicit = self
            .app_state
            .read(cx)
            .workbench()
            .composer_agent_id
            .clone();
        let agent_label = agents
            .iter()
            .find(|agent| agent.id == selected)
            .map(|agent| agent.name.clone())
            .unwrap_or_else(|| "自动选择".to_string());
        let probe_errors = self.agent_probe_errors.clone();
        let disabled: HashSet<String> = self.agents_settings.disabled.iter().cloned().collect();
        let weak_menu = weak.clone();
        Button::new("wb-harness-select")
            .ghost()
            .small()
            .max_w(px(240.))
            .label(agent_label)
            .icon(Icon::new(gpui_kit::assets::IconName::Sparkles).size_3())
            .dropdown_caret(true)
            .dropdown_menu(move |menu, window, _| {
                let auto = weak_menu.clone();
                let explicit_now = explicit.clone();
                let menu = menu.item(
                    PopupMenuItem::new("自动选择")
                        .checked(explicit_now.is_none())
                        .on_click(move |_, _, cx| {
                            let _ = auto.update(cx, |view, cx| {
                                view.set_composer_pref(cx, |settings| {
                                    settings.composer_agent_id = None
                                });
                                view.ensure_agent_probe(cx);
                            });
                        }),
                );
                let menu = agents.iter().fold(menu, |menu, agent| {
                    let weak = weak_menu.clone();
                    let id = agent.id.clone();
                    let checked = agent.id == selected;
                    let label =
                        agent_menu_label(agent, probe_errors.get(&agent.id).map(String::as_str));
                    menu.item(
                        PopupMenuItem::new(label)
                            .checked(checked)
                            .disabled(!agent.installed || disabled.contains(&agent.id))
                            .on_click(move |_, _, cx| {
                                let id = id.clone();
                                let _ = weak.update(cx, |view, cx| {
                                    view.choose_composer_agent(id, cx);
                                });
                            }),
                    )
                });
                let note = probe_errors.get(&selected).map(String::as_str).or_else(|| {
                    agents
                        .iter()
                        .find(|agent| agent.id == selected)
                        .and_then(|agent| agent.acp_note.as_deref())
                });
                let menu = match note {
                    Some(note) => menu.separator().item(PopupMenuItem::label(menu_note(note))),
                    None => menu,
                };
                menu.scrollable(true).max_h(menu_max_height(window))
            })
            .into_any_element()
    }

    /// 主区内容 + 可选的右侧 Harness 面板。
    fn wrap_main(
        &mut self,
        content: AnyElement,
        weak: &WeakEntity<Self>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Harness 面板占右侧固定宽度：内容列显式限宽，`size_full()` 的空状态
        // 才不会把面板挤出窗口。
        let content = if self.harness_open || self.import_open {
            v_flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(content)
                .into_any_element()
        } else {
            content
        };
        let mut row = h_flex()
            .size_full()
            .min_h_0()
            .items_stretch()
            .child(content);
        if self.harness_open {
            row = row.child(self.render_harness_panel(weak, cx));
        }
        if self.import_open {
            row = row.child(self.render_import_panel(weak, cx));
        }
        row.into_any_element()
    }

    /// 删除 / 归档后的撤销提示条栈：删除窗口内点「撤销」恢复全部待删会话，
    /// 归档窗口内点「撤销」清回 `archived_at = NULL`；两者共用右下角同一条提示样式。
    fn render_undo_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let delete = self.render_delete_undo_banner(cx);
        let archive = self.render_archive_undo_banner(cx);
        if delete.is_none() && archive.is_none() {
            return None;
        }
        Some(
            v_flex()
                .id("wb-undo-stack")
                .absolute()
                .bottom(px(16.))
                .right(px(16.))
                .items_end()
                .gap_2()
                .children(delete)
                .children(archive)
                .into_any_element(),
        )
    }

    fn render_delete_undo_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.pending_deletes.is_empty() {
            return None;
        }
        let (newest_id, newest) = self
            .pending_deletes
            .iter()
            .max_by_key(|(_, pending)| pending.deleted_at)?;
        let banner_key = format!("{}:{newest_id}", self.pending_deletes.len());
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let background = cx.theme().background;
        let motion = !self.app_state.read(cx).reduce_motion();
        let message = if self.pending_deletes.len() == 1 {
            format!("已删除会话「{}」", newest.title)
        } else {
            format!("已删除 {} 个会话", self.pending_deletes.len())
        };
        let weak_undo = cx.entity().downgrade();
        let weak_dismiss = cx.entity().downgrade();
        let banner = probe(
            h_flex()
                .id("wb-undo-delete")
                .occlude()
                .items_center()
                .gap_2()
                .pl(px(12.))
                .pr(px(8.))
                .py(px(8.))
                .rounded(px(10.))
                .border_1()
                .border_color(border)
                .bg(background)
                .shadow(vec![box_shadow(0., 8., 24., 0., black().opacity(0.18))])
                .child(Icon::new(IconName::Trash).size_3().text_color(muted))
                .child(
                    div()
                        .max_w(px(260.))
                        .truncate()
                        .text_size(px(13.))
                        .child(message),
                )
                .child(probe(
                    Button::new("wb-undo-delete-action")
                        .ghost()
                        .small()
                        .label("撤销")
                        .on_click(move |_, _, cx| {
                            let _ = weak_undo.update(cx, |view, cx| view.undo_all_deletes(cx));
                        }),
                    "wb-undo-delete-action",
                ))
                .child(
                    Button::new("wb-undo-delete-dismiss")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::X).size_3())
                        .tooltip("立即删除")
                        .on_click(move |_, _, cx| {
                            let _ =
                                weak_dismiss.update(cx, |view, cx| view.finalize_all_deletes(cx));
                        }),
                ),
            "wb-undo-delete",
        );
        let banner: AnyElement = if motion {
            banner
                .with_animation(
                    crate::motion::transition_id("wb-undo-delete-banner", &banner_key, 0),
                    Animation::new(crate::motion::DURATION_RISE)
                        .with_easing(crate::motion::ease_out_quint),
                    |this, delta| this.opacity(delta),
                )
                .into_any_element()
        } else {
            banner.into_any_element()
        };
        Some(banner)
    }

    /// 归档会话后的撤销提示条：窗口内点「撤销」把 `archived_at` 清回 NULL，
    /// 到期保留归档；样式与删除提示条一致（Kettu `archiveWithUndo` 的 undo toast）。
    fn render_archive_undo_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.pending_archives.is_empty() {
            return None;
        }
        let (newest_id, newest) = self
            .pending_archives
            .iter()
            .max_by_key(|(_, pending)| pending.archived_at)?;
        let banner_key = format!("{}:{newest_id}", self.pending_archives.len());
        let is_dark = cx.theme().mode.is_dark();
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let background: Hsla = if is_dark {
            gpui::rgb(0x1c1c1f).into()
        } else {
            cx.theme().background
        };
        let motion = !self.app_state.read(cx).reduce_motion();
        let message = if self.pending_archives.len() == 1 {
            format!("已归档会话「{}」", newest.title)
        } else {
            format!("已归档 {} 个会话", self.pending_archives.len())
        };
        let weak_undo = cx.entity().downgrade();
        let weak_dismiss = cx.entity().downgrade();
        let banner = probe(
            h_flex()
                .id("wb-undo-archive")
                .occlude()
                .items_center()
                .gap(px(10.))
                .pl(px(10.))
                .pr(px(8.))
                .py(px(8.))
                .rounded(px(12.))
                .border_1()
                .border_color(border.alpha(0.65))
                .bg(background)
                .shadow(vec![
                    box_shadow(px(0.), px(10.), px(28.), px(0.), black().opacity(0.16)),
                    box_shadow(px(0.), px(2.), px(6.), px(0.), black().opacity(0.06)),
                ])
                .child(
                    div()
                        .flex_shrink_0()
                        .size(px(22.))
                        .rounded(px(6.))
                        .bg(cx.theme().muted.alpha(0.45))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(Icon::new(IconName::Archive).size_3().text_color(muted)),
                )
                .child(
                    div()
                        .max_w(px(260.))
                        .truncate()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(cx.theme().foreground)
                        .child(message),
                )
                .child(probe(
                    Button::new("wb-undo-archive-action")
                        .ghost()
                        .small()
                        .label("撤销")
                        .on_click(move |_, _, cx| {
                            let _ = weak_undo.update(cx, |view, cx| view.undo_all_archives(cx));
                        }),
                    "wb-undo-archive-action",
                ))
                .child(
                    Button::new("wb-undo-archive-dismiss")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::X).size_3())
                        .tooltip("保持归档")
                        .on_click(move |_, _, cx| {
                            let _ =
                                weak_dismiss.update(cx, |view, cx| view.dismiss_all_archives(cx));
                        }),
                ),
            "wb-undo-archive",
        );
        let banner: AnyElement = if motion {
            banner
                .with_animation(
                    crate::motion::transition_id("wb-undo-archive-banner", &banner_key, 0),
                    Animation::new(crate::motion::DURATION_RISE)
                        .with_easing(crate::motion::ease_out_quint),
                    |this, delta| this.opacity(delta),
                )
                .into_any_element()
        } else {
            banner.into_any_element()
        };
        Some(banner)
    }

    /// 「打开外部链接？」确认框：展示真实 URL（截断，悬停显示完整），确认后才打开。
    fn render_link_confirm(
        &mut self,
        weak: &WeakEntity<Self>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let state = self.link_confirm.clone()?;
        let theme = cx.theme();
        let background = theme.background;
        let border = theme.border;
        let muted = theme.muted_foreground;
        let foreground = theme.foreground;
        let danger = theme.danger;
        let success = theme.success;
        let openable = state.is_openable();
        let hover_full = state.hover_full();
        let display = state.display().to_string();
        let raw = state.raw().to_string();
        let open_url = state.url().map(str::to_string);
        let feedback = state.feedback();
        let weak_url = weak.clone();
        let url_row = div()
            .id("wb-link-confirm-url")
            .w_full()
            .min_w_0()
            .truncate()
            .rounded(px(7.))
            .bg(theme.muted.alpha(0.35))
            .px(px(10.))
            .py(px(7.))
            .text_size(px(13.))
            .text_color(if openable { foreground } else { danger })
            .child(display);
        let hover_block = hover_full.then(|| {
            let mut broken = String::with_capacity(raw.len() + 16);
            for ch in raw.chars() {
                broken.push(ch);
                if matches!(ch, '/' | '?' | '&' | '=' | '#' | '_' | '-' | '.') {
                    broken.push('\u{200B}');
                }
            }
            probe(
                div()
                    .id("wb-link-confirm-full")
                    .w_full()
                    .rounded(px(7.))
                    .border_1()
                    .border_color(border)
                    .bg(theme.muted.alpha(0.25))
                    .px(px(10.))
                    .py(px(6.))
                    .text_size(px(11.))
                    .text_color(foreground)
                    .child(broken),
                "wb-link-confirm-full",
            )
        });
        // 悬停绑定在包含完整地址块的容器上：指针从截断行移到完整块时仍算
        // 悬停，完整块不会因行 hover 结束而闪退。
        let url_area = v_flex()
            .id("wb-link-confirm-url-area")
            .w_full()
            .min_w_0()
            .gap(px(6.))
            .on_hover(move |hovered, _, cx| {
                let hovered = *hovered;
                let _ = weak_url.update(cx, |view, cx| {
                    if let Some(state) = view.link_confirm.as_mut() {
                        if state.hover_full() != hovered {
                            state.set_hover_full(hovered);
                            cx.notify();
                        }
                    }
                });
            })
            .child(url_row)
            .when_some(hover_block, |this, block| this.child(block));
        let weak_copy = weak.clone();
        let copy_raw = raw.clone();
        let copy = probe(
            Button::new("wb-link-confirm-copy")
                .ghost()
                .small()
                .label("复制链接")
                .disabled(!openable)
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy_raw.clone()));
                    let _ = weak_copy.update(cx, |view, cx| {
                        if let Some(state) = view.link_confirm.as_mut() {
                            state.mark_copied();
                            cx.notify();
                        }
                    });
                }),
            "wb-link-confirm-copy",
        );
        let weak_cancel = weak.clone();
        let cancel = probe(
            Button::new("wb-link-confirm-cancel")
                .ghost()
                .small()
                .label("取消")
                .on_click(move |_, _, cx| {
                    let _ = weak_cancel.update(cx, |view, cx| {
                        view.link_confirm = None;
                        cx.notify();
                    });
                }),
            "wb-link-confirm-cancel",
        );
        let weak_open = weak.clone();
        let open = open_url.map(|url| {
            probe(
                Button::new("wb-link-confirm-open")
                    .primary()
                    .small()
                    .label("打开")
                    .on_click(move |_, _, cx| {
                        cx.open_url(&url);
                        let _ = weak_open.update(cx, |view, cx| {
                            view.link_confirm = None;
                            cx.notify();
                        });
                    }),
                "wb-link-confirm-open",
            )
        });
        let mut card = v_flex()
            .id("wb-link-confirm")
            .occlude()
            .w(px(440.))
            .max_w(px(520.))
            .gap(px(10.))
            .rounded(px(12.))
            .border_1()
            .border_color(border)
            .bg(background)
            .p(px(16.))
            .shadow(vec![box_shadow(0., 12., 32., 0., black().opacity(0.22))])
            .child(
                div()
                    .text_size(px(15.))
                    .line_height(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(foreground)
                    .child("打开外部链接？"),
            )
            .child(url_area);
        if !openable {
            card = card.child(
                div()
                    .text_size(px(12.))
                    .text_color(danger)
                    .child("仅支持打开 http / https 链接，已阻止该地址。"),
            );
        } else if let Some(feedback) = feedback {
            card = card.child(
                div()
                    .text_size(px(12.))
                    .text_color(success)
                    .child(feedback.to_string()),
            );
        } else {
            card = card.child(div().text_size(px(12.)).text_color(muted).child(
                if state.is_truncated() {
                    "将在系统默认浏览器中打开。悬停地址可查看完整链接。"
                } else {
                    "将在系统默认浏览器中打开。"
                },
            ));
        }
        let mut actions = h_flex()
            .w_full()
            .items_center()
            .gap_2()
            .child(copy)
            .child(div().flex_1());
        actions = match open {
            Some(open) => actions.child(cancel).child(open),
            None => actions.child(cancel),
        };
        card = card.child(actions);
        let card = probe(card, "wb-link-confirm");
        let weak_scrim = weak.clone();
        Some(
            div()
                .id("wb-link-confirm-overlay")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(black().opacity(0.28))
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    let _ = weak_scrim.update(cx, |view, cx| {
                        view.link_confirm = None;
                        cx.notify();
                    });
                })
                .child(
                    div()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(card),
                )
                .into_any_element(),
        )
    }

    fn render_main_body(
        &mut self,
        weak: &WeakEntity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // 把「设置 → 对话 → 发送快捷键」实时同步给两个输入框（无变更时跳过）。
        let submit_on_enter = self.app_state.read(cx).chat_settings().send_key == SendKey::Enter;
        let expected_placeholder = if submit_on_enter {
            "给 Agent 一条指令，Enter 发送，Shift+Enter 换行"
        } else {
            "给 Agent 一条指令，⌘Enter 发送，Enter 换行"
        };
        let composer = self.composer.clone();
        let home_composer = self.home_composer.clone();
        if self.composer_submit_on_enter != submit_on_enter {
            self.composer_submit_on_enter = submit_on_enter;
            cx.defer_in(window, move |_this, window, cx| {
                composer.update(cx, |state, cx| {
                    state.set_submit_on_enter(submit_on_enter, cx);
                    state.set_placeholder(expected_placeholder, window, cx);
                });
                home_composer.update(cx, |state, cx| {
                    state.set_submit_on_enter(submit_on_enter, cx);
                });
            });
        }
        // `Enter` 的发送事件在输入框回调里拿不到窗口：这里补一次。
        // 放到渲染之后再发，避免在渲染中改另一个实体（输入框）的值。
        if self.pending_send {
            self.pending_send = false;
            cx.defer_in(window, |this, window, cx| this.send_prompt(window, cx));
        }
        if let Some(text) = self.pending_restore_prompt.take() {
            let composer = self.composer_state(cx);
            if composer.read(cx).value().trim().is_empty() {
                cx.defer_in(window, move |_this, window, cx| {
                    composer.update(cx, |state, cx| state.set_value(text, window, cx));
                });
            }
        }
        let Some(node) = self.active_node() else {
            let weak = weak.clone();
            let empty = centered_empty(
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
            return self.wrap_main(empty, &weak, cx);
        };
        let workspace_path = node.workspace.root_path.clone();
        let workspace_id = node.workspace.id.clone();
        let Some(session_id) = self.active_session.clone() else {
            let weak = weak.clone();
            let workspace_id = node.workspace.id.clone();
            let empty = centered_empty(
                "还没有会话",
                "为这个工作区新建一个会话，交给本地 Agent 执行。",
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
            return self.wrap_main(empty, &weak, cx);
        };

        self.load_active_history(cx);
        if self.send_menu_session.as_deref() != Some(session_id.as_str())
            && (self.send_hold.is_menu_open() || self.send_hold.is_pressing())
        {
            self.cancel_send_menu(cx);
        }
        // 顶栏分支徽标与面板共用同一份 Git 快照：切到工作区就先拉一次。
        if self.context_panel.root.as_deref() != Some(Path::new(&workspace_path)) {
            self.reset_context_panel(Path::new(&workspace_path), cx);
            self.ensure_context_panel_loaded(cx);
        }
        let now = Instant::now();
        let leaving = self.home.leaving_active_for(&session_id, now);
        if self.home.has_leaving() && !leaving {
            self.home.finish_leaving();
        }
        let new_conversation = self.is_new_conversation(&session_id);
        let show_home = new_conversation || leaving;
        if show_home {
            self.reset_find_state(cx);
        }
        if leaving {
            // 离开过渡按真实时间推进：每帧重绘一次，180ms 后切到对话流。
            window.request_animation_frame();
        }
        let board_now = Instant::now();
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let active_sid = self.active_session().map(|session| session.id.clone());
        let panel_open = self.context_panel_open();
        self.context_panel_glide
            .sync(panel_open, active_sid.as_deref(), board_now, reduce_motion);
        let board_sample = self.context_panel_glide.sample(board_now);
        if board_sample.running {
            window.request_animation_frame();
        }
        let is_floating_board = self.context_panel.tab == ContextTab::Board;
        let target_panel_width = self.context_panel_width(cx);
        // 对齐 Kettu `floating-board-glide.ts`: 对话区宽度在开合第 0 帧一次性落定到目标宽度，
        // 动画期间绝不逐帧修改 layout padding/width，避免长对话反复折行引发上下抖动。
        let board_reserve_w = if is_floating_board && panel_open {
            target_panel_width
        } else {
            0.0
        };
        let max_width = self.chat_max_width(cx);
        let chat = if show_home {
            probe(v_flex().id("wb-chat-new"), "wb-chat-new")
                .flex_1()
                .min_w_0()
                .min_h_0()
                .w_full()
                .child(self.render_home(
                    weak,
                    &session_id,
                    &workspace_id,
                    &workspace_path,
                    window,
                    cx,
                ))
        } else {
            self.sync_find_results(cx);
            let (transcript, outline_panel, left_gutter) = self.render_transcript(
                weak,
                &session_id,
                &workspace_path,
                board_reserve_w,
                window,
                cx,
            );
            // 与 `wb-transcript` 共用同一份 `left_gutter` 与 `pr(18. + board_reserve_w)`，
            // 保证对话框与对话内容左右边缘在任何窗口宽度 / 看板 / 大纲状态下严格对齐。
            let center_slot = |el: AnyElement| -> AnyElement {
                let inner = v_flex()
                    .w_full()
                    .when_some(max_width, |this, max| this.max_w(max).mx_auto())
                    .child(el);
                div()
                    .w_full()
                    .pl(px(left_gutter))
                    .pr(px(18. + board_reserve_w))
                    .child(inner)
                    .into_any_element()
            };
            let questions = self.render_questions(weak, &session_id, window, cx);
            let approvals = self.render_approvals(weak, &session_id, cx);
            let plan = self.render_plan(&session_id, cx);
            let find_bar = self.render_find_bar(weak, window, cx);
            let composer = self.render_composer(weak, &session_id, window, cx);
            let workflow_progress = self.render_workflow_progress(weak, &session_id, cx);
            let subagent_bar = self.render_subagent_bar(weak, &session_id, window, cx);
            // 对话区必须撑满主区：横排行默认 `items_center`，`flex_1` 只作用于主轴
            // （宽度），交叉轴高度会退化成内容高度。100 行 Markdown 表格因此把
            // `wb-chat` 撑到约 2000px，Composer 被推到视口下方裁掉，transcript 的
            // 滚动视口也等于内容高度（`max_offset == 0`，滚轮无效）。
            //
            // `transcript` 保持全宽让唯一滚动条贴在窗口最右侧（悬浮看板卡片右侧），
            // 正文与输入区仅在内层按 `max_width` 居中并预留 `board_reserve_w`。
            let column = v_flex()
                .w_full()
                .flex_1()
                .min_h_0()
                .when_some(workflow_progress, |this, bar| this.child(center_slot(bar)))
                .when_some(subagent_bar, |this, bar| this.child(center_slot(bar)))
                .child(transcript)
                .child(center_slot(questions))
                .child(center_slot(approvals))
                .when_some(plan, |this, plan| this.child(center_slot(plan)))
                .when_some(find_bar, |this, bar| this.child(center_slot(bar)))
                .child(center_slot(composer));
            // 大纲轨道挂在全宽 `wb-chat` 最左侧垂直居中，脱离居中 `max_w` 正文列。
            probe(v_flex().id("wb-chat"), "wb-chat")
                .relative()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .child(column)
                .when_some(outline_panel, |this, panel| this.child(panel))
        }
        .into_any_element();
        // 交叉轴必须拉伸：`h_flex()` 默认 `items_center`，子项没有显式高度时
        // 只按内容测量，长对话会把整行顶出视口。
        let mut row = h_flex()
            .id("wb-main-row")
            .relative()
            .size_full()
            .min_h_0()
            .items_stretch()
            .child(if self.harness_open {
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .child(chat)
                    .into_any_element()
            } else {
                chat
            });
        if board_sample.mounted {
            let gliding = board_sample.running || !panel_open;
            let panel = self.render_context_panel(weak, window, board_sample, cx);
            if is_floating_board {
                // 对齐 Kettu `board.css`: 悬浮看板绝对定位在右侧滚动条内侧，不切分对话滚动视口。
                // 保持外层容器结构恒定，避免动画结束瞬间卸载/重挂子树引起闪烁。
                const BOARD_SCROLLBAR_GUTTER: f32 = 8.0;
                let outer_w = if gliding {
                    target_panel_width * board_sample.wrapper_open
                } else {
                    target_panel_width
                };
                let floating = div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right(px(BOARD_SCROLLBAR_GUTTER))
                    .w(px(outer_w))
                    .when(gliding, |this| this.overflow_hidden())
                    .child(panel)
                    .when(!gliding, |this| {
                        this.child(self.render_context_panel_handle(true, cx))
                    })
                    .into_any_element();
                row = row.child(floating);
            } else {
                // 停靠侧栏同样在第 0 帧落定目标占位宽，动画期间只滑动绝对定位层，零逐帧重排抖动。
                let spacer_w = if panel_open { target_panel_width } else { 0.0 };
                let outer_w = if gliding {
                    target_panel_width * board_sample.wrapper_open
                } else {
                    target_panel_width
                };
                row = row
                    .child(div().h_full().w(px(spacer_w)).flex_shrink_0())
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .right_0()
                            .h_full()
                            .w(px(outer_w))
                            .when(gliding, |this| this.overflow_hidden())
                            .child(panel)
                            .when(!gliding, |this| {
                                this.child(self.render_context_panel_handle(false, cx))
                            }),
                    );
            }
        }
        if self.harness_open {
            row = row.child(self.render_harness_panel(weak, cx));
        }
        if self.import_open {
            row = row.child(self.render_import_panel(weak, cx));
        }
        row.into_any_element()
    }

    /// 对话列的宽度上限：「默认」档 880px 居中，「全宽」档不设上限。
    pub(super) fn chat_max_width(&self, cx: &App) -> Option<Pixels> {
        (!self.app_state.read(cx).chat_settings().full_width).then_some(px(CHAT_WIDTH_DEFAULT))
    }

    /// 设置页「对话」里的折叠默认值。
    fn chat_defaults(&self, cx: &App) -> ChatDefaults {
        let settings = self.app_state.read(cx).chat_settings();
        ChatDefaults {
            thinking_expanded: settings.thinking_expanded,
            tool_expand: settings.effective_tool_expand(),
            auto_collapse_after_turn: settings.auto_collapse_after_turn,
        }
    }

    /// 窗口不在前台时发送一条会话级系统通知（复用总开关、事件开关与静默）。
    fn notify_session_event(
        &self,
        session_id: &str,
        body: String,
        event_enabled: impl FnOnce(&melody_core::NotificationSettings) -> bool,
        cx: &mut Context<Self>,
    ) {
        let settings = self.app_state.read(cx).notification_settings();
        if !settings.enabled || !event_enabled(&settings) || self.window_active {
            return;
        }
        let controller = match cx.try_global::<AppServices>() {
            Some(services) => services.notification.clone(),
            None => return,
        };
        let Some((workspace, title)) = self.nodes.iter().find_map(|node| {
            node.sessions
                .iter()
                .find(|session| {
                    session.id == session_id && !self.pending_deletes.contains_key(&session.id)
                })
                .map(|session| (node.workspace.name.clone(), session.title.clone()))
        }) else {
            return;
        };
        let request = NotificationRequest::new(title, body)
            .with_subtitle(workspace)
            .with_silent(settings.silent);
        let on_click = settings.activate_on_click.then(|| {
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            cx.spawn(async move |_, cx| {
                let deadline = Instant::now() + Duration::from_secs(600);
                loop {
                    if rx.try_recv().is_ok() {
                        cx.update(crate::tray::show_main_window);
                        break;
                    }
                    if Instant::now() >= deadline {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                }
            })
            .detach();
            Box::new(move || {
                let _ = tx.send(());
            }) as Box<dyn FnOnce() + Send>
        });
        controller.update(cx, |controller, cx| {
            controller.send_with_click(settings, request, false, on_click, cx);
        });
    }

    /// 回合结束且窗口不在前台时发一条系统通知。
    fn notify_turn_finished(&self, session_id: &str, duration_ms: u64, cx: &mut Context<Self>) {
        let settings = self.app_state.read(cx).notification_settings();
        if !should_notify_turn_finished(&settings, self.window_active) {
            return;
        }
        self.notify_session_event(
            session_id,
            format!("回合已完成 · {:.1}s", duration_ms as f64 / 1000.0),
            |s| s.notify_on_complete,
            cx,
        );
    }

    /// 首页（Kettu 起始页）是否正在主区显示：空草稿会话才算。
    ///
    /// 顶栏与终端条据此隐藏；会话有内容后 [`Self::is_new_conversation`] 变假，两者
    /// 自动回来，不需要额外的开关状态。
    pub(super) fn home_view_active(&self) -> bool {
        self.active_session.as_deref().is_some_and(|session_id| {
            self.is_new_conversation(session_id)
                || self.home.leaving_active_for(session_id, Instant::now())
        })
    }

    /// 空会话的唯一判据：历史已到、没有消息 / 授权 / 错误，也不在运行。
    /// 刚新建的会话在 `create_session` 里直接置 `loaded = true`，避免等
    /// `LoadHistory` 那几帧先闪一次贴底 Composer。
    pub(super) fn is_new_conversation(&self, session_id: &str) -> bool {
        self.chats.get(session_id).is_some_and(|chat| {
            chat.loaded
                && chat.blocks.is_empty()
                && chat.permissions.is_empty()
                && chat.questions.is_empty()
                && chat.status != SessionStatus::WaitingApproval
                && chat.error.is_none()
                && !chat.is_running()
        })
    }

    /// 右栏左侧拖拽把手：
    /// - 悬浮看板模式对齐 Kettu `.kb-rail-resizer`：顶部短把手（84px），悬停才淡显 3×40px 细条；
    /// - 常规停靠模式：全高 4px 拖拽缘，绝对定位不推挤对话列。
    fn render_context_panel_handle(
        &self,
        floating_board: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if floating_board {
            let grip = cx.theme().muted_foreground;
            return div()
                .id("wb-context-handle")
                .group("wb-board-grip")
                .absolute()
                .top(px(12.))
                .left_0()
                .w(px(12.))
                .h(px(84.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_col_resize()
                .on_mouse_down(MouseButton::Left, cx.listener(Self::begin_panel_drag))
                .on_drag(WorkbenchDrag::Panel, |drag, _, _, cx| cx.new(|_| *drag))
                .child(
                    div()
                        .w(px(3.))
                        .h(px(40.))
                        .rounded(px(2.))
                        .bg(grip.alpha(0.0))
                        .group_hover("wb-board-grip", move |style| style.bg(grip.alpha(0.45))),
                )
                .into_any_element();
        }
        let accent = cx.theme().primary;
        probe(
            div()
                .id("wb-context-handle")
                .group("wb-docked-grip")
                .absolute()
                .left(px(-4.))
                .top_0()
                .bottom_0()
                .w(px(9.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_col_resize()
                .on_mouse_down(MouseButton::Left, cx.listener(Self::begin_panel_drag))
                .on_drag(WorkbenchDrag::Panel, |drag, _, _, cx| cx.new(|_| *drag))
                .child(
                    div()
                        .w(px(2.))
                        .h_full()
                        .bg(accent.alpha(0.0))
                        .group_hover("wb-docked-grip", move |style| style.bg(accent.alpha(0.55))),
                ),
            "wb-context-handle",
        )
        .into_any_element()
    }

    /// 对话流：贴底滚动 + 用户消息 / 助手正文 / 工具卡 / 提示。
    #[allow(clippy::too_many_arguments)]
    fn render_transcript(
        &mut self,
        weak: &WeakEntity<Self>,
        session_id: &str,
        workspace_path: &str,
        board_reserve_w: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (AnyElement, Option<AnyElement>, f32) {
        let palette = palette_from_app(cx);
        let typography = self.typography(cx);
        // 历史还没到（`chats` 里没有这条会话）与历史为空走同一个空态：
        // 否则 `History` 到达前的那几帧会闪成一片纯白。
        if !self
            .chats
            .get(session_id)
            .is_some_and(|chat| !chat.blocks.is_empty())
        {
            let muted = cx.theme().muted_foreground;
            return (
                v_flex()
                    .id("wb-chat-empty")
                    .flex_1()
                    .min_h_0()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .px(px(24.))
                    .child(
                        div()
                            .text_size(px(typography.ui_size))
                            .child("正在载入对话…"),
                    )
                    .child(
                        div()
                            .max_w(px(560.))
                            .truncate()
                            .text_size(px(typography.caption_size))
                            .text_color(muted)
                            .child(workspace_path.to_string()),
                    )
                    .child(
                        div()
                            .text_size(px(typography.caption_size))
                            .text_color(muted)
                            .child("输入一条指令，Agent 会在当前工作区里执行。"),
                    )
                    .into_any_element(),
                None,
                18.0,
            );
        }

        let find_overlay = self.find_open.then_some(FindOverlay {
            results: &self.find_results,
            cursor: self.find_cursor,
        });
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let now = Instant::now();
        let pending_pill = self.pending_quote_selection.as_ref().and_then(|pending| {
            (pending.session_id == session_id)
                .then(|| QuoteChip::new(&pending.text, pending.role))
                .flatten()
        });
        let Some(chat) = self.chats.get_mut(session_id) else {
            return (div().flex_1().min_h_0().into_any_element(), None, 18.0);
        };
        // 贴底策略：内容变高不算用户上滚（max 变了、offset 没变），只有偏移
        // 真的被用户改动超过 1px 才重新判定。向上滚离底部必须暂停贴底，否则
        // 下一帧又被 `scroll_to_bottom` 拉回去，滚轮看起来「纹丝不动」。
        let mut offset = f32::from(chat.scroll.offset().y);
        let max = f32::from(chat.scroll.max_offset().y);
        if let Some(mut anim) = self.jump_scroll.take() {
            let same_session = anim.session_id == session_id;
            let current_down = -offset;
            let user_scrolled = (current_down - anim.last_set_y).abs() > 2.5;
            if same_session && !chat.stick && !user_scrolled {
                let elapsed = now.saturating_duration_since(anim.started_at);
                if elapsed >= anim.duration || reduce_motion {
                    chat.scroll.scroll_to_top_of_item(anim.target_block);
                    offset = f32::from(chat.scroll.offset().y);
                    chat.last_offset = offset;
                } else {
                    let t = elapsed.as_secs_f32() / anim.duration.as_secs_f32();
                    let eased = crate::motion::ease_out_quint(t);
                    let next_down =
                        (anim.from_y + (anim.to_y - anim.from_y) * eased).clamp(0.0, max.max(0.0));
                    chat.scroll.set_offset(point(px(0.), px(-next_down)));
                    offset = -next_down;
                    chat.last_offset = offset;
                    anim.last_set_y = next_down;
                    self.jump_scroll = Some(anim);
                    window.request_animation_frame();
                }
            }
        }
        let at_bottom = max > 0.0 && (max + offset).abs() <= 4.0;
        if (offset - chat.last_offset).abs() > 1.0 {
            chat.stick = at_bottom;
        }
        if chat.stick && max > 0.0 && !at_bottom {
            chat.scroll.scroll_to_bottom();
            chat.last_offset = -max;
        } else {
            chat.last_offset = offset;
        }
        if at_bottom {
            chat.acknowledge_latest();
        }
        // 「跳到最新」：滚离底部超过阈值时出现，贴底时收起；有限淡入 / 上浮，
        // reduce_motion 下瞬切且不再调度帧。
        let away = !chat.stick && scrolled_away_from_bottom(offset, max);
        chat.jump_presence.set_open(away, now, reduce_motion);
        if chat.jump_presence.is_running(now) {
            window.request_animation_frame();
        }
        let jump_visible = chat.jump_presence.is_mounted(now);
        let jump_progress = chat.jump_presence.progress(now);
        let unseen = chat.unseen;
        // 当前时刻的复制反馈快照：过期目标不进入快照，渲染只读这一份。
        let copy_phases = chat.copy_phases(now);

        let chat_settings = self.app_state.read(cx).chat_settings();
        let code_block_wrap = chat_settings.code_block_wrap;
        let mut pending_preview_urls: Vec<String> = Vec::new();
        let mut rows: Vec<AnyElement> = Vec::with_capacity(chat.blocks.len());
        let mut any_disclosure_animating = false;
        for (index, block) in chat.blocks.iter().enumerate() {
            let (tool_mounted, tool_progress) = match block {
                Block::Tool { expanded, .. } => {
                    let presence = chat.tool_presence.entry(index).or_insert_with(|| {
                        crate::motion::PresenceTransition::new(
                            *expanded,
                            crate::motion::DURATION_OPEN,
                        )
                    });
                    presence.set_open(*expanded, now, reduce_motion);
                    if presence.is_running(now) {
                        any_disclosure_animating = true;
                    }
                    (presence.is_mounted(now), presence.progress(now))
                }
                _ => (false, 0.0),
            };
            let (think_mounted, think_progress) = match block {
                Block::Assistant(assistant) if !assistant.thinking.is_empty() => {
                    let presence = chat.thinking_presence.entry(index).or_insert_with(|| {
                        crate::motion::PresenceTransition::new(
                            assistant.thinking_open,
                            crate::motion::DURATION_OPEN,
                        )
                    });
                    presence.set_open(assistant.thinking_open, now, reduce_motion);
                    if presence.is_running(now) {
                        any_disclosure_animating = true;
                    }
                    (presence.is_mounted(now), presence.progress(now))
                }
                _ => (false, 0.0),
            };
            if chat_settings.web_link_previews {
                if let Block::Assistant(assistant) = block {
                    if !assistant.streaming && !assistant.text.is_empty() {
                        for url in link_preview::extract_public_urls(
                            &assistant.text,
                            link_preview::LINK_PREVIEW_MAX_PER_MESSAGE,
                        ) {
                            if !self.link_previews.contains_key(&url)
                                && !self.link_preview_inflight.contains(&url)
                                && !pending_preview_urls.contains(&url)
                            {
                                pending_preview_urls.push(url);
                            }
                        }
                    }
                }
            }
            let thinking_translation = self
                .thinking_translations
                .get(&(session_id.to_string(), index))
                .map(String::as_str);
            rows.push(render_block(
                weak,
                session_id,
                index,
                block,
                tool_mounted,
                tool_progress,
                think_mounted,
                think_progress,
                &palette,
                &self.delegations,
                &self.link_clicks,
                find_overlay.as_ref(),
                &copy_phases,
                reduce_motion,
                code_block_wrap,
                &chat_settings,
                &self.expanded_long_codes,
                &self.link_previews,
                thinking_translation,
                &typography,
                cx,
            ));
        }
        if !pending_preview_urls.is_empty() {
            let weak_fetch = weak.clone();
            let bg = cx.background_executor().clone();
            for url in pending_preview_urls {
                self.link_preview_inflight.insert(url.clone());
                let weak_one = weak_fetch.clone();
                let bg_one = bg.clone();
                let url_bg = url.clone();
                cx.spawn(async move |_this, cx| {
                    let fetched = bg_one
                        .spawn(async move { link_preview::fetch_link_preview(&url_bg) })
                        .await;
                    let _ = weak_one.update(cx, |view, cx| {
                        view.link_preview_inflight.remove(&url);
                        view.link_previews.insert(url, fetched);
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        if any_disclosure_animating {
            window.request_animation_frame();
        }
        let scroll = chat.scroll.clone();
        // 会话大纲：从已加载的对话块提炼用户提示与助手标题 / 关键块；没有条目时如实隐藏。
        let outline =
            outline::build_outline_with_summaries(&chat.blocks, chat_settings.outline_summaries);
        let outline_visible = !outline.is_empty();
        let mut outline_layout_ready = !outline_visible;
        if outline_visible {
            if self.outline_active >= outline.entries.len() {
                self.outline_active = outline.entries.len() - 1;
            }
            let viewport = chat.scroll.bounds();
            if f32::from(viewport.size.height) > 0.0 {
                let mut tops = Vec::with_capacity(outline.entries.len());
                let mut complete = true;
                for entry in &outline.entries {
                    match chat.scroll.bounds_for_item(entry.block) {
                        Some(bounds) => {
                            tops.push((entry.block, f32::from(bounds.top()) + offset));
                        }
                        None => {
                            complete = false;
                            break;
                        }
                    }
                }
                if complete {
                    outline_layout_ready = true;
                    let reading_line = f32::from(viewport.top()) + outline::READING_LINE_OFFSET;
                    if let Some(active) = outline::active_entry(&tops, reading_line, at_bottom) {
                        self.outline_active = active;
                    }
                }
            }
        } else {
            self.outline_active = 0;
        }
        if outline_layout_ready {
            self.outline_pending_layout = false;
        } else if !self.outline_pending_layout {
            self.outline_pending_layout = true;
            window.request_animation_frame();
        }
        self.outline_presence
            .set_open(outline_visible && self.outline_open, now, reduce_motion);
        if self.outline_presence.is_running(now) {
            window.request_animation_frame();
        }
        // 侧栏展开宽度与正文左内边距由同一段有限进度驱动：正文随面板展开右移，
        // 面板不会盖住第一条消息；reduce_motion 下 PresenceTransition 直接落位。
        let outline_progress = self.outline_presence.progress(now);
        let outline_gutter = outline::outline_transcript_gutter(outline_progress);
        let outline_panel =
            outline_visible.then(|| self.render_outline_panel(weak, &outline, now, window, cx));
        let theme = cx.theme();
        let theme_border = theme.border;
        let theme_background = theme.background;
        let theme_foreground = theme.foreground;
        let theme_primary = theme.primary;
        let theme_muted = theme.muted;
        let jump_button = jump_visible.then(|| {
            let weak_jump = weak.clone();
            let session = session_id.to_string();
            let opacity = crate::motion::presence_opacity(jump_progress);
            let rise = crate::motion::presence_offset(jump_progress);
            let shadow_strength = opacity * opacity * opacity;
            let button = probe(
                div()
                    .id("wb-jump-latest")
                    .h(px(34.))
                    .when(unseen, |this| this.px(px(12.)))
                    .when(!unseen, |this| this.w(px(34.)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(6.))
                    .rounded(px(999.))
                    .border_1()
                    .border_color(theme_border.alpha(0.65))
                    .bg(theme_background.alpha(0.96))
                    .shadow(vec![
                        box_shadow(
                            px(0.),
                            px(4.),
                            px(12.),
                            px(0.),
                            gpui::black().alpha(0.10 * shadow_strength),
                        ),
                        box_shadow(
                            px(0.),
                            px(1.),
                            px(2.),
                            px(0.),
                            gpui::black().alpha(0.06 * shadow_strength),
                        ),
                    ])
                    .cursor_pointer()
                    .opacity(opacity)
                    .hover(move |style| style.bg(theme_muted.alpha(0.85)))
                    .on_click(move |_, _, cx| {
                        let session = session.clone();
                        let _ = weak_jump.update(cx, |view, cx| {
                            if let Some(chat) = view.chats.get_mut(&session) {
                                chat.stick = true;
                                chat.unseen = false;
                                chat.scroll.scroll_to_bottom();
                                chat.last_offset = -f32::from(chat.scroll.max_offset().y);
                            }
                            cx.notify();
                        });
                    })
                    .child(
                        Icon::new(IconName::ArrowDown)
                            .with_size(px(15.))
                            .text_color(if unseen {
                                theme_primary
                            } else {
                                theme_foreground
                            }),
                    )
                    .when(unseen, move |this| {
                        this.child(
                            h_flex()
                                .items_center()
                                .gap(px(4.))
                                .child(div().size(px(6.)).rounded_full().bg(theme_primary))
                                .child(
                                    div()
                                        .text_size(px(typography.caption_size))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme_primary)
                                        .child("新消息"),
                                ),
                        )
                    }),
                "wb-jump-latest",
            );
            div()
                .absolute()
                .bottom(px(12.) - rise)
                .left_0()
                .right(px(board_reserve_w))
                .flex()
                .justify_center()
                .child(button)
                .into_any_element()
        });
        let selection_pill = pending_pill.map(|chip| {
            let label = format!("引用 · {}", chip.source().label());
            let preview = chip.preview(72);
            let weak_apply = weak.clone();
            let weak_cancel = weak.clone();
            let session = session_id.to_string();
            probe(
                div()
                    .absolute()
                    .top(px(10.))
                    .left_0()
                    .right(px(board_reserve_w))
                    .flex()
                    .justify_center()
                    .child(
                        h_flex()
                            .id("wb-quote-selection")
                            .items_center()
                            .gap_2()
                            .rounded(px(999.))
                            .border_1()
                            .border_color(theme_border.alpha(0.65))
                            .bg(theme_background)
                            .shadow(vec![
                                box_shadow(px(0.), px(8.), px(24.), px(0.), black().opacity(0.14)),
                                box_shadow(px(0.), px(2.), px(6.), px(0.), black().opacity(0.06)),
                            ])
                            .px(px(10.))
                            .py(px(5.))
                            .child(
                                Icon::new(IconName::MessageCircleReply)
                                    .with_size(px(12.))
                                    .text_color(theme_primary),
                            )
                            .child(
                                div()
                                    .max_w(px(320.))
                                    .truncate()
                                    .text_size(px(typography.caption_size))
                                    .text_color(theme_foreground)
                                    .child(format!("{label} · {preview}")),
                            )
                            .child(probe(
                                Button::new("wb-quote-selection-apply")
                                    .primary()
                                    .xsmall()
                                    .label("引用到输入框")
                                    .on_click(move |_, window, cx| {
                                        let session = session.clone();
                                        let _ = weak_apply.update(cx, |view, cx| {
                                            view.quote_pending_selection(&session, window, cx);
                                        });
                                    }),
                                "wb-quote-selection-apply",
                            ))
                            .child(probe(
                                Button::new("wb-quote-selection-cancel")
                                    .ghost()
                                    .xsmall()
                                    .label("取消")
                                    .on_click(move |_, window, cx| {
                                        let _ = weak_cancel.update(cx, |view, cx| {
                                            view.dismiss_pending_quote_selection(window, cx);
                                        });
                                    }),
                                "wb-quote-selection-cancel",
                            ))
                            .map(|el| {
                                if self.app_state.read(cx).reduce_motion() {
                                    el.into_any_element()
                                } else {
                                    el.with_animation(
                                        crate::motion::transition_id(
                                            "wb-quote-selection-enter",
                                            session_id,
                                            0,
                                        ),
                                        Animation::new(crate::motion::DURATION_OPEN)
                                            .with_easing(crate::motion::ease_standard),
                                        |this, delta| {
                                            this.opacity(delta)
                                                .relative()
                                                .top(px(8.0 * (1.0 - delta)))
                                        },
                                    )
                                    .into_any_element()
                                }
                            }),
                    ),
                "wb-quote-selection",
            )
            .into_any_element()
        });
        let weak_down = weak.clone();
        let session_down = session_id.to_string();
        let weak_up = weak.clone();
        let session_up = session_id.to_string();

        let max_width = self.chat_max_width(cx);
        // 必须保持每个消息块都是 `wb-transcript` 的直接子项，否则大纲
        // `chat.scroll.bounds_for_item(entry.block)` 只能量到外层包装 div。
        let rows: Vec<AnyElement> = match max_width {
            Some(max) => rows
                .into_iter()
                .map(|row| {
                    div()
                        .w_full()
                        .max_w(max)
                        .mx_auto()
                        .child(row)
                        .into_any_element()
                })
                .collect(),
            None => rows,
        };
        // 大纲可见时始终预留左内边距（收起 46px / 展开平滑推至 240px），避免看板打开或窄屏时
        // 对话正文压到大纲窄轨上；同时返回给 `center_slot` 让输入框左缘与正文严格对齐。
        let left_gutter = if outline_visible {
            outline_gutter
        } else {
            18.0
        };
        let right_gutter = 18.0 + board_reserve_w;
        // 双层结构：外层是硬边界（固定剩余高度、裁切一切溢出、挂滚动条），
        // 内层才是滚动流。`relative` + 外层 `overflow_hidden`/`min_h_0` 是硬
        // 约束；内层 `absolute().inset_0()` 让它只跟随视口、不再参与父级内容
        // 测量，`overflow_y_scroll` 才有真实的滚动行程。
        let transcript_element = probe(
            v_flex().id(SharedString::from(format!(
                "wb-transcript-shell-{session_id}"
            ))),
            "wb-transcript-shell",
        )
        .flex_1()
        .min_h_0()
        .w_full()
        .relative()
        .overflow_hidden()
        .vertical_scrollbar(&scroll)
        .child(
            // 绝对定位让滚动内容彻底脱离文档流：内层高度只由外层视口决定，
            // 不再把「内容有多高」反传给 Taffy 的父级测量。否则长表格会把
            // 内层量成 2000px，外层 `flex_1` 跟着拿到 2000px，滚动范围归零。
            probe(
                v_flex().id(SharedString::from(format!("wb-transcript-{session_id}"))),
                "wb-transcript",
            )
            .absolute()
            .inset_0()
            .min_h_0()
            .pl(px(left_gutter))
            .pr(px(right_gutter))
            .py(px(14.))
            .gap(px(10.))
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .on_mouse_down(MouseButton::Left, move |event, _, cx| {
                let session = session_down.clone();
                let position = event.position;
                let _ = weak_down.update(cx, |view, _| {
                    view.begin_selection_drag(&session, position);
                });
            })
            .on_mouse_up(MouseButton::Left, move |_, window, cx| {
                let weak = weak_up.clone();
                let session = session_up.clone();
                window.defer(cx, move |window, cx| {
                    let selected = TextSelection::selected_text(window, cx);
                    let selected = selected.trim().to_string();
                    let _ = weak.update(cx, |view, cx| {
                        let role = view.finish_selection_drag(&session);
                        if selected.is_empty() {
                            if view
                                .pending_quote_selection
                                .as_ref()
                                .is_some_and(|pending| pending.session_id == session)
                            {
                                view.clear_pending_quote_selection(&session);
                                cx.notify();
                            }
                            return;
                        }
                        view.set_pending_quote_selection(&session, role, &selected);
                        cx.notify();
                    });
                });
            })
            .children(rows),
        )
        .when_some(jump_button, |this, button| this.child(button))
        .when_some(selection_pill, |this, pill| this.child(pill))
        .into_any_element();
        (transcript_element, outline_panel, left_gutter)
    }

    /// 结构化提问卡片：一次显示一题，带步进指示、选项 / 其他输入与
    /// 上一步 / 下一步 / 提交 / 拒绝 / 取消。紧贴 Composer 上方，和审批卡
    /// 一样排在对话流与输入框之间；未回答时留在会话状态里跨重绘保留。
    fn render_questions(
        &mut self,
        weak: &WeakEntity<Self>,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(deck) = self
            .chats
            .get(session_id)
            .and_then(|chat| chat.question_deck())
            .cloned()
        else {
            return div().into_any_element();
        };
        // 「还有 N 个」按当前会话的实时队列算（不含正在显示的这张卡）。
        let remaining = self
            .chats
            .get(session_id)
            .map(|chat| chat.questions.len().saturating_sub(1))
            .unwrap_or(0);
        if self.question_focus_pending {
            self.question_focus_pending = false;
            window.focus(&self.question_focus, cx);
        }
        let now = Instant::now();
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let step_visual = deck.step_visual(now, reduce_motion);
        let entrance = deck.entrance_visual(now, reduce_motion);
        if step_visual.running || entrance.running {
            window.request_animation_frame();
        }
        let theme = cx.theme();
        let typography = self.typography(cx);
        let border = theme.border;
        let surface = theme.muted;
        let muted = theme.muted_foreground;
        let foreground = theme.foreground;
        let primary = theme.primary;
        let background = theme.background;
        let warning = theme.warning;
        let card = deck.card.clone();
        let Some(question) = deck.current_question().cloned() else {
            return div().into_any_element();
        };
        let draft = deck.draft().cloned().unwrap_or_default();
        let total = deck.total_steps();
        let step = deck.step;
        let is_first = deck.is_first();
        let is_last = deck.is_last();
        let can_advance = deck.can_advance();
        let can_submit = deck.can_submit();
        let blocker = deck.submit_blocker();
        let step_label = deck.step_label();

        // 当前题的文本输入框（懒创建；按会话 + 请求 + 题号保留，切步来回不丢）。
        let text_input = if question.allows_text {
            let key = (session_id.to_string(), card.request_id.clone(), step);
            if !self.question_inputs.contains_key(&key) {
                let placeholder = if question.options.is_empty() {
                    "输入回答…"
                } else {
                    "其他（可选）"
                };
                let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
                let event_key = key.clone();
                let subscription = cx.subscribe(&input, move |this, _, event: &InputEvent, cx| {
                    this.on_question_input_event(event_key.clone(), event, cx);
                });
                self.question_inputs.insert(key.clone(), input.clone());
                self.question_input_subs.insert(key.clone(), subscription);
            }
            self.question_inputs.get(&key).cloned()
        } else {
            None
        };

        let focus_handle = self.question_focus.clone();
        let header = h_flex()
            .id("wb-question-head")
            .w_full()
            .gap_2()
            .items_center()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                window.focus(&focus_handle, cx);
            })
            .child(
                div()
                    .flex_shrink_0()
                    .size(px(26.))
                    .rounded(px(7.))
                    .bg(surface.alpha(0.45))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(IconName::MessageCircleReply)
                            .with_size(px(14.))
                            .text_color(primary),
                    ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_size(px(typography.subheading_size))
                            .line_height(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(foreground)
                            .child(card.title.clone()),
                    )
                    .when(
                        !card.message.is_empty() && card.message != question.title,
                        |this| {
                            this.child(
                                div()
                                    .w_full()
                                    .text_size(px(typography.small_size))
                                    .text_color(muted)
                                    .child(card.message.clone()),
                            )
                        },
                    ),
            )
            .when(remaining > 0, |this| {
                this.child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(typography.small_size))
                        .text_color(muted)
                        .child(format!("还有 {remaining} 个待回答")),
                )
            })
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .text_size(px(typography.small_size))
                            .text_color(muted)
                            .child(format!("问题 {step_label}")),
                    )
                    .child({
                        let mut bars = h_flex().items_center().gap(px(3.));
                        for index in 0..total {
                            let weak_bar = weak.clone();
                            bars = bars.child(probe(
                                div()
                                    .id(SharedString::from(format!("wb-question-step-{index}")))
                                    .w(px(12.))
                                    .h(px(8.))
                                    .flex()
                                    .items_center()
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        let weak = weak_bar.clone();
                                        let _ = weak.update(cx, |view, cx| {
                                            view.go_to_question_step(index, cx);
                                        });
                                    })
                                    .child(div().w_full().h(px(3.)).rounded_full().bg(
                                        if index <= step {
                                            primary
                                        } else {
                                            border.alpha(0.7)
                                        },
                                    )),
                                "wb-question-step",
                            ));
                        }
                        bars
                    }),
            );

        let mut heading = h_flex().w_full().gap_2().items_center();
        if question.required {
            heading = heading.child(
                div()
                    .flex_shrink_0()
                    .rounded(px(5.))
                    .bg(warning.alpha(0.12))
                    .px(px(6.))
                    .py(px(1.))
                    .text_size(px(typography.caption_size))
                    .text_color(warning)
                    .child("必答"),
            );
        }
        heading = heading.child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(typography.ui_size))
                .text_color(foreground)
                .child(question.title.clone()),
        );
        let mut body = v_flex().w_full().gap_1().child(heading);
        if let Some(description) = question.description.clone() {
            body = body.child(
                div()
                    .w_full()
                    .text_size(px(typography.ui_size))
                    .text_color(muted)
                    .child(description),
            );
        }

        if !question.options.is_empty() {
            let multi = question.multi_select;
            let mut rows: Vec<AnyElement> = Vec::with_capacity(question.options.len());
            for (index, option) in question.options.iter().enumerate() {
                let selected = draft.selected.contains(&index);
                let indicator = if multi {
                    let box_el = div()
                        .flex_shrink_0()
                        .size(px(14.))
                        .rounded(px(3.))
                        .border_1()
                        .border_color(if selected { primary } else { border });
                    if selected {
                        box_el
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(primary)
                            .child(
                                Icon::new(IconName::Check)
                                    .with_size(px(9.))
                                    .text_color(background),
                            )
                    } else {
                        box_el
                    }
                } else {
                    let ring = div()
                        .flex_shrink_0()
                        .size(px(14.))
                        .rounded_full()
                        .border_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .border_color(if selected { primary } else { border });
                    if selected {
                        ring.child(div().size(px(6.)).rounded_full().bg(primary))
                    } else {
                        ring
                    }
                };
                let mut label_col = v_flex().flex_1().min_w_0().gap(px(1.)).child(
                    div()
                        .text_size(px(typography.ui_size))
                        .text_color(foreground)
                        .child(option.label.clone()),
                );
                if let Some(description) = option.description.clone() {
                    label_col = label_col.child(
                        div()
                            .text_size(px(typography.small_size))
                            .text_color(muted)
                            .child(description),
                    );
                }
                let mut row = h_flex()
                    .id(SharedString::from(format!("wb-question-option-{index}")))
                    .w_full()
                    .gap_2()
                    .items_start()
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if selected {
                        foreground.alpha(0.28)
                    } else {
                        border.alpha(0.55)
                    })
                    .bg(if selected {
                        foreground.alpha(0.065)
                    } else {
                        surface.alpha(0.10)
                    })
                    .cursor_pointer()
                    .hover(move |style| style.bg(surface.alpha(0.32)))
                    .child(indicator)
                    .child(label_col);
                if index < 9 {
                    row = row.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(typography.caption_size))
                            .text_color(muted)
                            .child(format!("{}", index + 1)),
                    );
                }
                let weak_option = weak.clone();
                rows.push(
                    probe(
                        row.on_click(move |_, window, cx| {
                            let weak = weak_option.clone();
                            let _ = weak.update(cx, |view, cx| {
                                view.select_question_option(index, window, cx);
                            });
                        }),
                        "wb-question-option",
                    )
                    .into_any_element(),
                );
            }
            body = body.child(
                v_flex()
                    .id("wb-question-options")
                    .w_full()
                    .gap_1()
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    .children(rows),
            );
        }

        let back = {
            let weak_back = weak.clone();
            probe(
                Button::new("wb-question-back")
                    .small()
                    .accessibility_label("上一步")
                    .child(div().text_size(px(typography.ui_size)).child("上一步"))
                    .disabled(is_first)
                    .on_click(move |_, _, cx| {
                        let _ = weak_back.update(cx, |view, cx| view.back_question(cx));
                    }),
                "wb-question-back",
            )
        };
        let decline = {
            let weak_decline = weak.clone();
            probe(
                Button::new("wb-question-decline")
                    .small()
                    .accessibility_label("拒绝")
                    .child(div().text_size(px(typography.ui_size)).child("拒绝"))
                    .on_click(move |_, _, cx| {
                        let _ = weak_decline.update(cx, |view, cx| {
                            view.submit_question(QuestionAction::Decline, cx);
                        });
                    }),
                "wb-question-decline",
            )
        };
        let cancel = {
            let weak_cancel = weak.clone();
            probe(
                Button::new("wb-question-cancel")
                    .small()
                    .accessibility_label("取消")
                    .child(div().text_size(px(typography.ui_size)).child("取消"))
                    .on_click(move |_, _, cx| {
                        let _ = weak_cancel.update(cx, |view, cx| {
                            view.submit_question(QuestionAction::Cancel, cx);
                        });
                    }),
                "wb-question-cancel",
            )
        };
        let primary_button = {
            let weak_primary = weak.clone();
            let label = if is_last { "提交" } else { "下一步" };
            // 最后一题按整张表单是否可提交禁用（必答题补全 + 至少答一题），
            // 不再出现「按钮可点但提交静默无反应」。
            let disabled = if is_last { !can_submit } else { !can_advance };
            probe(
                Button::new("wb-question-next")
                    .primary()
                    .small()
                    .accessibility_label(label)
                    .child(div().text_size(px(typography.ui_size)).child(label))
                    .disabled(disabled)
                    .on_click(move |_, _, cx| {
                        let _ = weak_primary.update(cx, |view, cx| {
                            view.advance_or_submit_question(cx);
                        });
                    }),
                "wb-question-next",
            )
        };

        let q_is_dark = cx.theme().mode.is_dark();
        let q_card_bg: Hsla = if q_is_dark {
            gpui::rgb(0x1c1c1f).into()
        } else {
            cx.theme().background
        };
        let mut card_el = v_flex()
            .id(SharedString::from(format!(
                "wb-question-card-{}",
                card.request_id
            )))
            .track_focus(&self.question_focus)
            .w_full()
            .rounded(px(12.))
            .border_1()
            .border_color(border.alpha(0.65))
            .bg(q_card_bg)
            .shadow(vec![
                box_shadow(px(0.), px(6.), px(18.), px(0.), black().opacity(0.08)),
                box_shadow(px(0.), px(1.), px(3.), px(0.), black().opacity(0.04)),
            ])
            .px(px(14.))
            .py(px(12.))
            .gap(px(10.))
            .opacity(entrance.progress.clamp(0.0, 1.0))
            .relative()
            .top(px(entrance.offset))
            .child(header)
            .child(
                div().w_full().overflow_hidden().child(
                    body.opacity(step_visual.progress.clamp(0.0, 1.0))
                        .relative()
                        .left(px(step_visual.offset)),
                ),
            );
        if let Some(input) = text_input {
            let label = if question.options.is_empty() {
                "你的回答"
            } else {
                "其他"
            };
            card_el = card_el.child(
                v_flex()
                    .w_full()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(typography.small_size))
                            .text_color(muted)
                            .child(label),
                    )
                    .child(probe(
                        div().w_full().child(Input::new(&input).small().w_full()),
                        "wb-question-input",
                    )),
            );
        }
        card_el = card_el.child(
            h_flex()
                .w_full()
                .gap_1()
                .items_center()
                .child(back)
                .child(decline)
                .child(cancel)
                .child(div().flex_1())
                .child({
                    // 必答未补全 / 全空可选题在最后一题给出原因；当前题本身是
                    // 未答必答题时也直接提示，避免按钮置灰却不说为什么。
                    let blocker_hint = blocker
                        .as_deref()
                        .filter(|_| is_last || deck.first_incomplete_required() == Some(step));
                    let (hint, hint_color) = match (is_last, blocker_hint) {
                        (true, Some(reason)) => (format!("{reason} · Esc 取消"), warning),
                        (false, Some(reason)) => (reason.to_string(), warning),
                        (true, None) => ("Enter 提交 · Esc 取消".to_string(), muted),
                        (false, None) => (
                            "1–9 选择 · ←/→ 切换 · Enter 下一步 · Esc 取消".to_string(),
                            muted,
                        ),
                    };
                    div()
                        .text_size(px(typography.small_size))
                        .text_color(hint_color)
                        .child(hint)
                })
                .child(primary_button),
        );
        probe(
            v_flex()
                .id("wb-questions")
                .w_full()
                .flex_shrink_0()
                .px(px(18.))
                .pb(px(6.))
                .gap_2()
                .child(probe(card_el, "wb-question-card")),
            "wb-question-shell",
        )
        .into_any_element()
    }

    /// 内联审批：紧贴 Composer 上方，点击即回写并消失。
    fn render_approvals(
        &mut self,
        weak: &WeakEntity<Self>,
        session_id: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let typography = self.typography(cx);
        let Some(chat) = self.chats.get(session_id) else {
            return div().into_any_element();
        };
        if chat.permissions.is_empty() {
            return div().into_any_element();
        }
        let warning = cx.theme().warning;
        let danger = cx.theme().danger;
        let success = cx.theme().success;
        let primary = cx.theme().primary;
        let muted = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;
        let border = cx.theme().border;
        let is_dark = cx.theme().mode.is_dark();
        let card_bg = if is_dark {
            cx.theme().muted.alpha(0.22)
        } else {
            cx.theme().background
        };
        let surface = cx.theme().muted.alpha(if is_dark { 0.35 } else { 0.45 });
        let mono = cx.theme().mono_font_family.clone();
        let active_agent_id = self
            .active_session()
            .map(|s| s.agent_id.clone())
            .filter(|id| !id.is_empty() && id != "workbench")
            .unwrap_or_else(|| self.composer_agent_id(cx));
        let actor_name = self
            .agents
            .iter()
            .find(|a| a.id == active_agent_id)
            .map(|a| a.name.clone())
            .unwrap_or_else(|| "Agent".to_string());
        let pending: Vec<PermissionView> = chat.permissions.iter().cloned().collect();
        let scroll = chat.approvals_scroll.clone();
        let mut cards: Vec<AnyElement> = Vec::with_capacity(pending.len());
        for permission in pending {
            let risk = permission
                .command
                .as_deref()
                .map(approval::classify_command)
                .filter(|risk| risk.level.is_flagged());
            let tone = match risk.as_ref().map(|risk| risk.level) {
                Some(approval::RiskLevel::Destructive) => danger,
                Some(_) => warning,
                None => primary,
            };
            let is_destructive = matches!(
                risk.as_ref().map(|r| r.level),
                Some(approval::RiskLevel::Destructive)
            );
            let mut body = v_flex().w_full().gap(px(8.));
            let mut has_body = false;
            if let Some(command) = permission.command.clone() {
                has_body = true;
                let mut block = v_flex()
                    .w_full()
                    .gap(px(6.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(border.alpha(0.5))
                    .bg(surface)
                    .px(px(12.))
                    .py(px(9.));
                if let Some(risk) = risk.as_ref() {
                    let mut badges =
                        h_flex()
                            .w_full()
                            .gap_1()
                            .flex_wrap()
                            .items_center()
                            .child(approval_badge(
                                risk.level.label(),
                                Some(IconName::TriangleAlert),
                                tone,
                            ));
                    for flag in &risk.flags {
                        let flag_tone = match flag.level {
                            approval::RiskLevel::Destructive => danger,
                            _ => warning,
                        };
                        badges = badges.child(approval_badge(flag.label, None, flag_tone));
                    }
                    block = block.child(probe(badges, "wb-perm-risk"));
                }
                block = block.child(
                    div()
                        .w_full()
                        .font_family(mono.clone())
                        .text_size(px(typography.small_size))
                        .line_height(relative(typography.code_line_height))
                        .text_color(foreground)
                        .child(command),
                );
                body = body.child(block);
            }
            let chips = approval::path_chips(&permission.paths);
            if !chips.is_empty() {
                has_body = true;
                let mut row = h_flex().w_full().gap_1().flex_wrap();
                for chip in &chips {
                    let mut chip_row = h_flex()
                        .items_center()
                        .gap(px(3.))
                        .rounded(px(5.))
                        .bg(surface)
                        .px(px(6.))
                        .py(px(2.))
                        .child(
                            Icon::new(IconName::File)
                                .with_size(px(10.))
                                .text_color(muted),
                        )
                        .child(
                            div()
                                .text_size(px(typography.small_size))
                                .text_color(foreground)
                                .child(chip.label.clone()),
                        );
                    if !chip.dir.is_empty() {
                        chip_row = chip_row.child(
                            div()
                                .text_size(px(typography.caption_size))
                                .text_color(muted)
                                .child(chip.dir.clone()),
                        );
                    }
                    row = row.child(chip_row);
                }
                body = body.child(probe(row, "wb-perm-chips"));
            }
            for diff in &permission.diffs {
                has_body = true;
                body = body.child(render_diff(
                    diff,
                    &danger,
                    &success,
                    &muted,
                    &primary,
                    &foreground,
                    &mono,
                    &typography,
                ));
            }
            // Kettu `permission-request.tsx` + `requests.css`：
            // 始终白底卡片 + 0.5px 阴影（高风险不改外框描边）；顶部中性 28px 图标块 +
            // 「Actor 请求执行 Action」+ 右侧风险徽标；底栏分隔线 + 幽灵拒绝/始终 + 深墨主钮（高风险变白底红字）。
            let solid_bg: Hsla = if is_dark {
                gpui::rgb(0xededed).into()
            } else {
                gpui::rgb(0x171717).into()
            };
            let solid_fg: Hsla = if is_dark {
                gpui::rgb(0x111113).into()
            } else {
                gpui::white()
            };
            let mut options = h_flex()
                .w_full()
                .px(px(14.))
                .py(px(10.))
                .border_t_1()
                .border_color(border.alpha(0.5))
                .gap(px(6.))
                .items_center()
                .justify_end()
                .flex_wrap();
            if is_destructive {
                options = options.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .text_color(muted)
                        .child("破坏性操作无法始终允许"),
                );
            }
            for option in &permission.options {
                let weak = weak.clone();
                let request_id = permission.request_id.clone();
                let option_id = option.option_id.clone();
                let label = if option.scope.is_empty() {
                    option.name.clone()
                } else {
                    format!("{} · {}", option.name, option.scope)
                };
                let is_always = option.allow && option.scope.contains("始终");
                let keycap = if !option.allow {
                    Some("Esc")
                } else if !is_always {
                    Some(if is_destructive { "⌘↵" } else { "↵" })
                } else {
                    None
                };
                let (btn_bg, btn_fg, btn_hover, kbd_bg, kbd_fg, needs_ring) = if !option.allow {
                    (
                        gpui::transparent_black(),
                        danger,
                        danger.alpha(0.08),
                        muted.alpha(0.16),
                        muted,
                        false,
                    )
                } else if is_always {
                    (
                        gpui::transparent_black(),
                        success,
                        success.alpha(0.08),
                        muted.alpha(0.16),
                        muted,
                        false,
                    )
                } else if is_destructive {
                    (
                        card_bg,
                        danger,
                        danger.alpha(0.08),
                        danger.alpha(0.10),
                        danger,
                        true,
                    )
                } else {
                    (
                        solid_bg,
                        solid_fg,
                        solid_bg.opacity(0.88),
                        solid_fg.alpha(0.16),
                        solid_fg.alpha(0.75),
                        false,
                    )
                };
                let button = probe(
                    h_flex()
                        .id(SharedString::from(format!(
                            "wb-perm-{}-{}",
                            request_id, option_id
                        )))
                        .h(px(28.))
                        .px(px(10.))
                        .gap(px(6.))
                        .items_center()
                        .rounded(px(6.))
                        .bg(btn_bg)
                        .when(needs_ring, |this| {
                            this.border_1().border_color(border.alpha(0.65))
                        })
                        .cursor_pointer()
                        .hover(move |s| s.bg(btn_hover))
                        .on_click(move |_, _, cx| {
                            let request_id = request_id.clone();
                            let option_id = option_id.clone();
                            let _ = weak.update(cx, |view, cx| {
                                view.respond_permission(request_id, option_id, cx)
                            });
                        })
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(btn_fg)
                                .child(label),
                        )
                        .when_some(keycap, |this, sc| {
                            this.child(
                                div()
                                    .px(px(4.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(kbd_bg)
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(kbd_fg)
                                    .child(sc),
                            )
                        }),
                    "wb-perm-option",
                );
                options = options.child(button);
            }
            let queue = permission.queue;
            let target_line = permission.paths.first().cloned().or_else(|| {
                permission
                    .command
                    .as_ref()
                    .map(|c| c.lines().next().unwrap_or(c).to_string())
            });
            cards.push(
                probe(
                    v_flex()
                        .id(SharedString::from(format!(
                            "wb-perm-card-{}",
                            permission.request_id
                        )))
                        .w_full()
                        .rounded(px(12.))
                        .border_1()
                        .border_color(border.alpha(0.65))
                        .bg(card_bg)
                        .shadow(vec![
                            box_shadow(
                                px(0.),
                                px(1.),
                                px(2.),
                                px(0.),
                                gpui::black().alpha(if is_dark { 0.32 } else { 0.05 }),
                            ),
                            box_shadow(
                                px(0.),
                                px(1.),
                                px(1.),
                                px(-1.),
                                gpui::black().alpha(if is_dark { 0.20 } else { 0.08 }),
                            ),
                        ])
                        .flex_shrink_0()
                        .child(
                            h_flex()
                                .w_full()
                                .px(px(16.))
                                .pt(px(14.))
                                .pb(px(12.))
                                .gap(px(10.))
                                .items_start()
                                .child(
                                    div()
                                        .size(px(28.))
                                        .flex_shrink_0()
                                        .rounded(px(7.))
                                        .bg(card_bg)
                                        .border_1()
                                        .border_color(border.alpha(0.65))
                                        .shadow(vec![box_shadow(
                                            px(0.),
                                            px(1.),
                                            px(2.),
                                            px(0.),
                                            gpui::black().alpha(0.05),
                                        )])
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(if active_agent_id.is_empty() {
                                            Icon::new(IconName::Shield)
                                                .with_size(px(15.))
                                                .text_color(muted)
                                                .into_any_element()
                                        } else {
                                            agent_icon::agent_icon_for_theme(
                                                &active_agent_id,
                                                px(16.),
                                                foreground,
                                            )
                                        }),
                                )
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(2.))
                                        .child(
                                            h_flex()
                                                .gap(px(4.))
                                                .items_baseline()
                                                .flex_wrap()
                                                .text_size(px(13.))
                                                .child(
                                                    div()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(foreground)
                                                        .child(actor_name.clone()),
                                                )
                                                .child(div().text_color(muted).child("请求"))
                                                .child(
                                                    div()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(foreground)
                                                        .child(permission.title.clone()),
                                                ),
                                        )
                                        .when_some(target_line, |this, target| {
                                            this.child(
                                                div()
                                                    .truncate()
                                                    .font_family(mono.clone())
                                                    .text_size(px(12.))
                                                    .text_color(muted)
                                                    .child(target),
                                            )
                                        }),
                                )
                                .when_some(risk.as_ref(), |this, r| {
                                    this.child(approval_badge(
                                        r.level.label(),
                                        Some(IconName::TriangleAlert),
                                        tone,
                                    ))
                                })
                                .when(queue > 1, |element| {
                                    element.child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(typography.caption_size))
                                            .text_color(muted)
                                            .child(format!("+{queue}")),
                                    )
                                }),
                        )
                        .when(has_body, |this| {
                            this.child(
                                div()
                                    .w_full()
                                    .border_t_1()
                                    .border_color(border.alpha(0.5))
                                    .px(px(16.))
                                    .py(px(10.))
                                    .child(body),
                            )
                        })
                        .child(options),
                    "wb-perm-card",
                )
                .into_any_element(),
            );
        }
        // 审批卡（尤其是一条请求带几十个 `paths` / diff）同样只能是中区里
        // 可滚动的块，不能让 `flex_shrink_0` 的队列长到推走 Composer。
        v_flex()
            .id("wb-approvals-shell")
            .w_full()
            .max_h(px(APPROVALS_MAX_HEIGHT))
            .flex_shrink_0()
            .relative()
            .overflow_hidden()
            .vertical_scrollbar(&scroll)
            .child(
                v_flex()
                    .id("wb-approvals")
                    .w_full()
                    // 与外层同一个上限：内层自己定高后才是真滚动视口，
                    // 否则内容高度把内层撑到外层的裁切框之外，滑块无行程。
                    .max_h(px(APPROVALS_MAX_HEIGHT))
                    .flex_shrink_0()
                    .px(px(18.))
                    .pb(px(6.))
                    .gap_2()
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .children(cards),
            )
            .into_any_element()
    }

    /// 当前光标前的 `@` 查询。
    pub(super) fn mention_query(&self, cx: &App) -> Option<(String, usize)> {
        let state = self.composer_state(cx).read(cx);
        let text = state.value();
        let cursor = state.cursor().min(text.len());
        let before = &text[..cursor];
        // 同一个识别器也认 `/`（斜杠命令），这里只要 `@`，否则输入 `/`
        // 会弹出文件候选。
        detect_mention(before)
            .filter(|trigger| trigger.trigger == "@")
            .map(|trigger| (trigger.query, trigger.start))
    }

    /// 输入框里正在输入的斜杠命令查询（不含 `/`），以及 `/` 的字节下标。
    pub(super) fn slash_query(&self, cx: &App) -> Option<(String, usize)> {
        let state = self.composer_state(cx).read(cx);
        let text = state.value();
        let cursor = state.cursor().min(text.len());
        slash_trigger(&text[..cursor])
    }

    pub(super) fn slash_candidates(&self, cx: &App) -> Vec<CommandView> {
        let Some((query, _)) = self.slash_query(cx) else {
            return Vec::new();
        };
        let Some(session_id) = self.active_session.as_deref() else {
            return Vec::new();
        };
        let Some(chat) = self.chats.get(session_id) else {
            return Vec::new();
        };
        command_matches(&chat.commands, &query)
    }

    pub(super) fn refresh_slash_state(&mut self, cx: &mut Context<Self>) {
        match self.slash_query(cx) {
            Some((query, _)) => {
                if self.slash_suppressed.as_deref() == Some(query.as_str()) {
                    self.slash_open = false;
                    return;
                }
                let count = self.slash_candidates(cx).len();
                self.slash_open = count > 0;
                self.slash_suppressed = None;
                self.slash_highlight = self.slash_highlight.min(count.saturating_sub(1));
            }
            None => {
                self.slash_open = false;
                self.slash_suppressed = None;
                self.slash_highlight = 0;
            }
        }
    }

    pub(super) fn refresh_mention_state(&mut self, cx: &mut Context<Self>) {
        match self.mention_query(cx) {
            Some((query, _)) => {
                if self.mention_suppressed.as_deref() == Some(query.as_str()) {
                    self.mention_open = false;
                    return;
                }
                let count = self.mention_candidates(cx).len();
                self.mention_open = count > 0;
                self.mention_suppressed = None;
                self.mention_highlight = self.mention_highlight.min(count.saturating_sub(1));
            }
            None => {
                self.mention_open = false;
                self.mention_suppressed = None;
                self.mention_highlight = 0;
            }
        }
    }

    pub(super) fn mention_candidates(&mut self, cx: &mut Context<Self>) -> Vec<MentionCandidate> {
        let Some((query, _)) = self.mention_query(cx) else {
            return Vec::new();
        };
        let query = query.to_ascii_lowercase();
        let mut candidates = Vec::new();
        if let Some(cwd) = self.workspace_cwd() {
            self.ensure_mention_files(&cwd, cx);
            if let Some((_, files)) = &self.mention_files {
                for file in files {
                    if query.is_empty() || file.relative.to_ascii_lowercase().contains(&query) {
                        candidates.push(MentionCandidate::File(file.clone()));
                        if candidates.len() >= 8 {
                            break;
                        }
                    }
                }
            }
        }
        if let Some(bridge) = &self.mcp_bridge {
            let mut tools = 0;
            for tool in bridge.exposed_tools() {
                let haystack = format!("{} {} {}", tool.plugin_name, tool.method, tool.title)
                    .to_ascii_lowercase();
                if !query.is_empty() && !haystack.contains(&query) {
                    continue;
                }
                candidates.push(MentionCandidate::Tool(tool));
                tools += 1;
                if tools >= 5 {
                    break;
                }
            }
        }
        candidates
    }

    fn ensure_mention_files(&mut self, cwd: &Path, cx: &mut Context<Self>) {
        if self
            .mention_files
            .as_ref()
            .is_some_and(|(root, _)| root == cwd)
        {
            return;
        }
        if self.mention_scan.as_deref() == Some(cwd) {
            return;
        }
        self.mention_scan = Some(cwd.to_path_buf());
        let root = cwd.to_path_buf();
        let scan_root = root.clone();
        cx.spawn(async move |this, cx| {
            let files = cx
                .background_executor()
                .spawn(async move { scan_workspace_files(&scan_root) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.mention_scan = None;
                view.mention_files = Some((root, files));
                view.refresh_mention_state(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn accept_mention(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((_, trigger_start)) = self.mention_query(cx) else {
            self.mention_open = false;
            return;
        };
        let candidates = self.mention_candidates(cx);
        let Some(candidate) = candidates.get(index).cloned() else {
            return;
        };
        let insert = match candidate {
            MentionCandidate::File(file) => {
                if !self
                    .attached_files
                    .iter()
                    .any(|attached| attached.relative == file.relative)
                {
                    self.attached_files.push(AttachedFile {
                        uri: file_uri(&file.absolute),
                        relative: file.relative.clone(),
                        mime: file.mime.clone(),
                    });
                }
                format!("@{} ", file.relative)
            }
            MentionCandidate::Tool(tool) => {
                format!("@{}·{} ", tool.plugin_name, tool.method)
            }
        };
        let state = self.composer_state(cx).read(cx);
        let text = state.value().to_string();
        let cursor = state.cursor().min(text.len());
        self.replace_composer_token(trigger_start, cursor, &insert, window, cx);
        self.mention_open = false;
        self.mention_suppressed = None;
        self.mention_highlight = 0;
        self.composer_focused = true;
        cx.notify();
    }

    /// 斜杠命令浮层确认：把 `/query` 换成 `/name `，光标落在参数位。
    pub(super) fn accept_slash(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((_, trigger_start)) = self.slash_query(cx) else {
            self.slash_open = false;
            return;
        };
        let candidates = self.slash_candidates(cx);
        let Some(command) = candidates.get(index).cloned() else {
            return;
        };
        let insert = format!("/{} ", command.name);
        let state = self.composer_state(cx).read(cx);
        let text = state.value().to_string();
        let cursor = state.cursor().min(text.len());
        self.replace_composer_token(trigger_start, cursor, &insert, window, cx);
        self.slash_open = false;
        self.slash_suppressed = None;
        self.slash_highlight = 0;
        self.composer_focused = true;
        cx.notify();
    }

    /// 用 `insert` 替换输入框 `[start, end)`，并把光标放到插入内容之后。
    pub(super) fn replace_composer_token(
        &mut self,
        start: usize,
        end: usize,
        insert: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.composer_state(cx).read(cx);
        let text = state.value().to_string();
        let start = start.min(text.len());
        let end = end.min(text.len());
        let mut next = String::with_capacity(text.len() + insert.len());
        next.push_str(&text[..start]);
        next.push_str(insert);
        next.push_str(&text[end..]);
        let caret = start + insert.len();
        let line = next[..caret].matches('\n').count() as u32;
        let line_start = next[..caret]
            .rfind('\n')
            .map(|index| index + 1)
            .unwrap_or(0);
        let character = next[line_start..caret].chars().count() as u32;
        self.composer_state(cx).update(cx, |state, cx| {
            state.set_value(next, window, cx);
            state.set_cursor_position(Position::new(line, character), window, cx);
        });
    }

    /// Agent 上报的任务计划：贴在 Composer 上方的一张小卡，可折叠。
    ///
    /// 只消费 `EngineEvent::Plan` 的最新快照；会话切走再回来时列表仍在
    /// `ChatState` 里，不会因为重绘丢掉。
    fn render_plan(&self, session_id: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let chat = self.chats.get(session_id)?;
        if chat.plan.is_empty() {
            return None;
        }
        let theme = cx.theme();
        let typography = self.typography(cx);
        let muted = theme.muted_foreground;
        let primary = theme.primary;
        let success = theme.success;
        let border = theme.border;
        let surface = if theme.mode.is_dark() {
            theme.muted.alpha(0.22)
        } else {
            theme.background
        };
        let (done, total) = chat.plan_progress();
        let open = chat.plan_open;
        let entries = chat.plan.clone();
        let session_id = session_id.to_string();

        let weak = cx.entity().downgrade();
        let caret = if open {
            gpui_kit::assets::IconName::ChevronDown
        } else {
            gpui_kit::assets::IconName::ChevronRight
        };
        let mut panel = v_flex()
            .w_full()
            .rounded(px(10.))
            .border_1()
            .border_color(border.alpha(0.6))
            .bg(surface)
            .px(px(12.))
            .py(px(7.))
            .gap_1();
        panel = panel.child(
            h_flex()
                .id("wb-plan-header")
                .w_full()
                .gap_1p5()
                .items_center()
                .child(
                    Icon::new(gpui_kit::assets::IconName::Check)
                        .size_3()
                        .text_color(primary),
                )
                .child(
                    div()
                        .text_size(px(typography.small_size))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(muted)
                        .child("任务计划"),
                )
                .child(
                    div()
                        .text_size(px(typography.small_size))
                        .text_color(muted.alpha(0.75))
                        .child(format!("{done}/{total}")),
                )
                .child(div().flex_1())
                .child(
                    Button::new("wb-plan-toggle")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(caret).size_2())
                        .on_click(move |_, _, cx| {
                            let _ = weak.update(cx, |view, cx| {
                                if let Some(chat) = view.chats.get_mut(&session_id) {
                                    chat.toggle_plan();
                                    cx.notify();
                                }
                            });
                        }),
                ),
        );
        if open {
            let rows = entries
                .iter()
                .enumerate()
                .map(|(index, entry)| {
                    let (icon, color, checked, filled) = match entry.status.as_str() {
                        "completed" => (
                            Some(gpui_kit::assets::IconName::Check),
                            success,
                            true,
                            false,
                        ),
                        "in_progress" => (None, primary, false, true),
                        _ => (None, muted.alpha(0.6), false, false),
                    };
                    let mut row = h_flex().w_full().gap_2().items_center();
                    row = match icon {
                        Some(icon) => row.child(Icon::new(icon).size_2().text_color(color)),
                        None => row.child(
                            div()
                                .size(px(6.))
                                .rounded(px(999.))
                                .border_1()
                                .border_color(color)
                                .when(filled, |style| style.bg(color)),
                        ),
                    };
                    row = row.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(typography.small_size))
                            .text_color(if checked { muted.alpha(0.7) } else { muted })
                            .when(checked, |this| this.line_through())
                            .child(entry.content.clone()),
                    );
                    probe_dynamic(row, move || format!("wb-plan-row-{index}")).into_any_element()
                })
                .collect::<Vec<_>>();
            panel = panel.child(
                v_flex()
                    .id("wb-plan-rows")
                    .w_full()
                    .gap_0p5()
                    .max_h(px(148.))
                    .overflow_y_scroll()
                    .children(rows),
            );
        }
        Some(
            probe(v_flex().id("wb-plan-slot"), "wb-plan-slot")
                .w_full()
                .flex_shrink_0()
                .px(px(18.))
                .pt(px(2.))
                .pb(px(4.))
                .child(probe(panel, "wb-plan"))
                .into_any_element(),
        )
    }

    /// 子智能体栏：当前会话有子委托时显示在对话流上方。
    ///
    /// 头部始终显示数量徽标与折叠开关；展开后列出每行子会话标题、提示词
    /// 预览与真实状态，点击切到对应子会话。列表显隐用有限过渡，
    /// `reduce_motion` 瞬切。
    fn render_subagent_bar(
        &mut self,
        weak: &WeakEntity<Self>,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let model = self.subagent_bar_model(session_id);
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let now = Instant::now();
        if model.is_empty() {
            if let Some(chat) = self.chats.get_mut(session_id) {
                chat.subagent_bar_presence
                    .set_open(false, now, reduce_motion);
                if chat.subagent_bar_presence.is_running(now) {
                    window.request_animation_frame();
                }
            }
            return None;
        }
        let (open, expanded, progress, note) = {
            let chat = self.chats.get_mut(session_id)?;
            chat.subagent_bar_presence
                .set_open(chat.subagent_bar_open, now, reduce_motion);
            if chat.subagent_bar_presence.is_running(now) {
                window.request_animation_frame();
            }
            (
                chat.subagent_bar_open,
                chat.subagent_bar_presence.is_mounted(now),
                chat.subagent_bar_presence.progress(now),
                chat.subagent_note.clone(),
            )
        };
        let theme = cx.theme();
        let typography = self.typography(cx);
        let border = theme.border;
        let surface = theme.muted;
        let foreground = theme.foreground;
        let muted = theme.muted_foreground;
        let warning = theme.warning;
        let primary = theme.primary;
        let active = model.active_count;
        let badge_color = if active > 0 { primary } else { muted };
        let badge_text = model.badge_text();

        let weak_toggle = weak.clone();
        let toggle_session = session_id.to_string();
        let toggle = probe(
            Button::new("wb-subagent-toggle")
                .ghost()
                .xsmall()
                .label(if open { "收起" } else { "展开" })
                .icon(
                    Icon::new(if open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .size_2(),
                )
                .on_click(move |_, _, cx| {
                    let session_id = toggle_session.clone();
                    let _ = weak_toggle.update(cx, |view, cx| {
                        if let Some(chat) = view.chats.get_mut(&session_id) {
                            chat.toggle_subagent_bar();
                        }
                        cx.notify();
                    });
                }),
            "wb-subagent-toggle",
        );

        let header = h_flex()
            .id("wb-subagent-bar-header")
            .w_full()
            .items_center()
            .gap_1p5()
            .child(Icon::new(IconName::Split).size_3().text_color(badge_color))
            .child(
                div()
                    .text_size(px(typography.small_size))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(foreground)
                    .child("子智能体"),
            )
            .child(probe(
                div()
                    .id("wb-subagent-count")
                    .rounded(px(4.))
                    .bg(badge_color.alpha(0.12))
                    .px(px(5.))
                    .py(px(1.))
                    .text_size(px(typography.caption_size))
                    .text_color(badge_color)
                    .child(badge_text),
                "wb-subagent-count",
            ))
            .child(div().flex_1())
            .child(toggle);

        let mut card = v_flex()
            .w_full()
            .rounded(px(10.))
            .border_1()
            .border_color(border.alpha(0.6))
            .bg(if theme.mode.is_dark() {
                surface.alpha(0.22)
            } else {
                theme.background
            })
            .px(px(12.))
            .py(px(7.))
            .gap_1()
            .child(header);
        if let Some(note) = note {
            card = card.child(probe(
                div()
                    .id("wb-subagent-note")
                    .w_full()
                    .text_size(px(typography.small_size))
                    .text_color(warning)
                    .child(note),
                "wb-subagent-note",
            ));
        }
        if expanded {
            let opacity = crate::motion::presence_opacity(progress);
            let rise = crate::motion::presence_offset(progress);
            let mut list = v_flex()
                .id("wb-subagent-bar-list")
                .w_full()
                .gap_0p5()
                .max_h(px(168.))
                .overflow_y_scroll()
                .pt(px(2.) + rise)
                .opacity(opacity);
            for row in &model.rows {
                list = list.child(render_subagent_bar_row(weak, row, &typography, cx));
            }
            card = card.child(list);
        }
        Some(
            probe(v_flex().id("wb-subagent-bar-slot"), "wb-subagent-bar-slot")
                .w_full()
                .flex_shrink_0()
                .px(px(18.))
                .pt(px(2.))
                .pb(px(4.))
                .child(probe(card, "wb-subagent-bar"))
                .into_any_element(),
        )
    }

    /// 沉底一体化 Composer：多行输入 + 紧凑控制条。
    fn render_composer(
        &mut self,
        weak: &WeakEntity<Self>,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let composer = self.render_composer_inner(weak, session_id, window, cx);
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let motion = !reduce_motion;
        let queue = self.render_queued_prompts(weak, session_id, motion, cx);
        match queue {
            Some(queue) => v_flex()
                .w_full()
                .flex_shrink_0()
                .child(queue)
                .child(composer)
                .into_any_element(),
            None => composer,
        }
    }

    /// 排队消息卡片（Kettu `kettu-queue__card`，A16）：贴在 Composer 上方，
    /// 逐条扇出、可单条删除或清空，本轮结束后自动发送。
    pub(super) fn render_queued_prompts(
        &self,
        weak: &WeakEntity<Self>,
        session_id: &str,
        motion: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let queue = self.queued.get(session_id)?;
        if queue.is_empty() {
            return None;
        }
        let rows: Vec<QueuedRow> = queue
            .iter()
            .map(|prompt| QueuedRow {
                id: prompt.id,
                text: prompt.text.clone(),
                attachments: prompt.files.len() + prompt.images.len(),
            })
            .collect();
        let palette = Palette::from_app(cx);
        let typography = self.typography(cx);
        let Palette {
            border,
            surface,
            muted,
            foreground,
            hover,
            primary,
            subtitle,
            ..
        } = palette;

        let paused = self.queued_paused.contains(session_id);
        let engine_ready = self.engine.borrow().is_some();
        let running = self.session_is_running(session_id);
        let pending_steer = self.pending_steer.contains_key(session_id);
        let weak_clear = weak.clone();
        let session = session_id.to_string();
        let clear = Button::new("wb-queue-clear")
            .ghost()
            .xsmall()
            .label("清空")
            .on_click(move |_, _, cx| {
                let session = session.clone();
                let _ = weak_clear.update(cx, |view, cx| view.clear_queued(&session, cx));
            });
        // 暂停态（Stop / 回合出错 / 空闲时选「排队」）：给一个真实的「继续发送」入口，
        // 卡片不再宣称会自动发送，也不会一直卡在等待里。
        let resume = (paused || !running).then(|| {
            let weak_resume = weak.clone();
            let session = session_id.to_string();
            probe(
                Button::new("wb-queue-resume")
                    .ghost()
                    .xsmall()
                    .label("继续发送")
                    .on_click(move |_, _, cx| {
                        let session = session.clone();
                        let _ = weak_resume.update(cx, |view, cx| view.resume_queued(&session, cx));
                    }),
                "wb-queue-resume",
            )
        });
        let hint = if paused {
            if running {
                "已暂停 · 点「继续发送」接着跑"
            } else {
                "已排队 · 点「继续发送」立即发送"
            }
        } else if running {
            "本轮结束后自动发送"
        } else {
            "已排队 · 点「继续发送」立即发送"
        };
        let header = h_flex()
            .w_full()
            .items_center()
            .gap_2()
            .px(px(4.))
            .child(
                div()
                    .text_size(px(typography.small_size))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(muted)
                    .child(format!("排队 · {} 条", rows.len())),
            )
            .child(
                div()
                    .flex_1()
                    .text_size(px(typography.small_size))
                    .text_color(subtitle)
                    .child(hint),
            )
            .when_some(resume, |this, resume| this.child(resume))
            .child(clear);

        let mut cards: Vec<AnyElement> = Vec::with_capacity(rows.len());
        for (index, row) in rows.iter().enumerate() {
            let weak_remove = weak.clone();
            let session = session_id.to_string();
            let id = row.id;
            // 运行中且引擎可用时给「立即引导」：把这条排队消息作为 steer 送进当前回合。
            // 带附件的消息不提供（SteerPrompt 只携带文本，避免静默丢附件）。
            let can_steer =
                engine_ready && running && !paused && !pending_steer && row.attachments == 0;
            let steer = can_steer.then(|| {
                let weak_steer = weak.clone();
                let session = session_id.to_string();
                probe_dynamic(
                    div()
                        .id(SharedString::from(format!("wb-queue-steer-{id}")))
                        .flex_shrink_0()
                        .rounded(px(4.))
                        .px(px(5.))
                        .py(px(1.))
                        .text_size(px(typography.small_size))
                        .text_color(primary)
                        .cursor_pointer()
                        .hover(|style| style.bg(hover))
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            let session = session.clone();
                            let _ = weak_steer.update(cx, |view, cx| {
                                view.steer_queued(&session, id, cx);
                            });
                        })
                        .child("立即引导"),
                    move || format!("wb-queue-steer-{id}"),
                )
            });
            let is_dark = cx.theme().mode.is_dark();
            let queue_card_bg: Hsla = if is_dark {
                gpui::rgb(0x1c1c1f).into()
            } else {
                cx.theme().background
            };
            let queue_border = if is_dark {
                gpui::white().alpha(0.08)
            } else {
                gpui::black().alpha(0.06)
            };
            let _ = (border, surface);
            let remove = probe_dynamic(
                div()
                    .id(SharedString::from(format!("wb-queue-remove-{id}")))
                    .size(px(20.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|style| style.bg(hover))
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        let session = session.clone();
                        let _ = weak_remove.update(cx, |view, cx| {
                            view.remove_queued(&session, id, cx);
                        });
                    })
                    .child(Icon::new(IconName::X).with_size(px(11.)).text_color(muted)),
                move || format!("wb-queue-remove-{id}"),
            );
            let num_badge = div()
                .flex_shrink_0()
                .min_w(px(18.))
                .h(px(18.))
                .px(px(5.))
                .rounded(px(6.))
                .bg(cx.theme().muted.alpha(if is_dark { 0.45 } else { 0.55 }))
                .border_1()
                .border_color(if is_dark {
                    gpui::white().alpha(0.10)
                } else {
                    gpui::black().alpha(0.08)
                })
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.))
                .line_height(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(muted)
                .child((index + 1).to_string());
            let card = probe_dynamic(
                h_flex()
                    .id(SharedString::from(format!("wb-queue-card-{id}")))
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(queue_border)
                    .bg(queue_card_bg)
                    .child(num_badge)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(typography.ui_size))
                            .text_color(foreground)
                            .child(row.text.clone()),
                    )
                    .when(row.attachments > 0, |this| {
                        this.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(typography.caption_size))
                                .text_color(muted)
                                .child(format!("附件 {}", row.attachments)),
                        )
                    })
                    .when_some(steer, |this, steer| this.child(steer))
                    .child(remove),
                move || format!("wb-queue-card-{id}"),
            );
            cards.push(crate::motion::animated_queue_card(
                crate::motion::transition_id("wb-queue-card", &row.id.to_string(), 0),
                index,
                motion,
                card,
            ));
        }

        Some(
            probe(
                v_flex()
                    .id("wb-queue")
                    .w_full()
                    .flex_shrink_0()
                    .gap(px(4.))
                    .px(px(18.))
                    .pb(px(6.))
                    .child(header)
                    .children(cards),
                "wb-queue",
            )
            .into_any_element(),
        )
    }

    /// 对话底部的贴底 Composer：输入、附件、`@` 浮层与菜单逻辑只有这一份；
    /// 首页的居中输入卡另在 `home_composer.rs`，复用同一批渲染助手。
    fn render_composer_inner(
        &mut self,
        weak: &WeakEntity<Self>,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = Palette::from_app(cx);
        let typography = self.typography(cx);
        let (primary, border, surface, panel_bg, primary_fg) = (
            palette.primary,
            palette.border,
            palette.surface,
            palette.panel,
            palette.primary_foreground,
        );
        let is_dark = cx.theme().mode.is_dark();
        let border_color = if is_dark {
            gpui::white().alpha(0.08)
        } else {
            gpui::black().alpha(0.06)
        };
        let card_bg: Hsla = if is_dark {
            gpui::rgb(0x1c1c1f).into()
        } else {
            panel_bg
        };
        let running = self
            .chats
            .get(session_id)
            .is_some_and(|chat| chat.is_running());
        let selected = self.composer_agent_id(cx);
        let settings = self.app_state.read(cx).workbench().clone();
        // 会话自报的列表优先（已经在用的是真实生效的那份）；还没有会话时用
        // 选中 Agent 的探测结果，用户发第一条消息前就能选。
        let probed = self.agent_options.get(&selected).cloned();
        let probing = self.probing_agents.contains(&selected);
        let probe_note = self.agent_probe_errors.get(&selected).cloned();
        let session_choices = self.options.get(session_id).cloned().unwrap_or_default();
        let models = if session_choices.models.is_empty() {
            probed
                .as_ref()
                .map(|options| options.models.clone())
                .unwrap_or_default()
        } else {
            session_choices.models.clone()
        };
        let modes = if session_choices.modes.is_empty() {
            probed
                .as_ref()
                .map(|options| options.modes.clone())
                .unwrap_or_default()
        } else {
            session_choices.modes.clone()
        };
        let efforts = if session_choices.efforts.is_empty() {
            probed
                .as_ref()
                .map(|options| options.efforts.clone())
                .unwrap_or_default()
        } else {
            session_choices.efforts.clone()
        };
        let chat_settings = self.app_state.read(cx).chat_settings();
        let raw_model_label = choice_label(&models, settings.composer_model.as_deref(), "默认模型");
        // 用户没显式选过时，显示 Agent 真正在用的那份，而不是一句「默认模式」：
        // 会话自报的当前值最可信，未建会话时用探测结果兜底。
        let current_mode = choice_current(
            settings.composer_mode.as_deref(),
            session_choices.current_mode.as_deref(),
            probed
                .as_ref()
                .and_then(|options| options.current_mode.as_deref()),
        );
        let current_effort = choice_current(
            settings.composer_effort.as_deref(),
            session_choices.current_effort.as_deref(),
            probed
                .as_ref()
                .and_then(|options| options.current_effort.as_deref()),
        );
        let effort_label_opt = chat_settings
            .model_line_show_effort
            .then(|| current_effort.map(|id| choice_label(&efforts, Some(id), id)))
            .flatten();
        let source_agent_name = self
            .agents
            .iter()
            .find(|agent| agent.id == selected)
            .map(|agent| agent.name.as_str());
        // 不在这里拼 effort：`render_model_menu` 会统一在触发器末尾追加 effort，避免出现两次 `Thinking: high`。
        let model_label = light_model::format_model_line(
            &raw_model_label,
            None,
            source_agent_name,
            None,
            &chat_settings,
        );
        let _ = effort_label_opt;
        let last_usage = self.chats.get(session_id).and_then(|chat| {
            chat.blocks.iter().rev().find_map(|block| match block {
                Block::Assistant(a) => a.usage.as_ref(),
                _ => None,
            })
        });
        let indicator_context = chat_settings
            .indicator_context
            .then(|| last_usage.and_then(light_model::format_context_indicator))
            .flatten();
        let indicator_cache = chat_settings
            .indicator_cache
            .then(|| last_usage.and_then(light_model::format_cache_hit_indicator))
            .flatten();
        let indicator_quota = chat_settings
            .indicator_quota
            .then(|| {
                light_model::match_quota_for_session(
                    &self.vendor_quota_summaries,
                    &selected,
                    settings.composer_model.as_deref(),
                    &raw_model_label,
                )
            })
            .flatten();
        let suggestion_chip_text = if chat_settings.prompt_suggestions
            && !running
            && self.composer_state(cx).read(cx).value().trim().is_empty()
        {
            self.prompt_suggestion.get(session_id).cloned()
        } else {
            None
        };
        let mode_label = mode_choice_label(&modes, current_mode, "默认模式");
        let mode_alert = current_mode.is_some_and(is_full_access_look);

        if self.pending_slash_accept {
            self.pending_slash_accept = false;
            let index = self.slash_highlight;
            self.accept_slash(index, window, cx);
        }
        if self.pending_mention_accept {
            self.pending_mention_accept = false;
            let index = self.mention_highlight;
            self.accept_mention(index, window, cx);
        }
        if self.mention_open {
            match self.mention_query(cx) {
                Some(_) => {}
                None => self.mention_open = false,
            }
        }
        let mention_candidates = if self.mention_open {
            self.mention_candidates(cx)
        } else {
            Vec::new()
        };
        if self.slash_open {
            match self.slash_query(cx) {
                Some(_) => {}
                None => self.slash_open = false,
            }
        }
        let slash_candidates = if self.slash_open {
            self.slash_candidates(cx)
        } else {
            Vec::new()
        };
        let subtitle = palette.subtitle;
        let hover = palette.hover;

        self.ensure_agent_probe(cx);

        let has_content = !self.composer_state(cx).read(cx).value().trim().is_empty()
            || !self.attached_files.is_empty()
            || !self.attached_images.is_empty();
        let (send_bg, send_fg) = if has_content {
            (primary, primary_fg)
        } else {
            (surface.alpha(0.55), subtitle)
        };
        let send_shadow = if has_content {
            vec![
                box_shadow(px(0.), px(2.), px(6.), px(0.), primary.alpha(0.28)),
                box_shadow(px(0.), px(1.), px(2.), px(0.), gpui::black().alpha(0.12)),
            ]
        } else {
            vec![]
        };
        let send_action = {
            let weak_down = weak.clone();
            let weak_up = weak.clone();
            let weak_out = weak.clone();
            let weak_leave = weak.clone();
            let weak_click = weak.clone();
            let button = div()
                .id("wb-composer-send")
                .size(px(30.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(999.))
                .bg(send_bg)
                .shadow(send_shadow)
                .cursor_pointer()
                .hover(|style| style.opacity(0.9))
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    let _ = weak_down.update(cx, |view, cx| {
                        view.begin_send_hold(SendOrigin::Main, cx);
                    });
                })
                .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                    let _ = weak_up.update(cx, |view, cx| view.release_send_hold(cx));
                })
                .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                    let _ = weak_out.update(cx, |view, cx| view.cancel_send_hold_out(cx));
                })
                .on_click(move |_, window, cx| {
                    let _ = weak_click.update(cx, |view, cx| view.on_send_click(window, cx));
                })
                .child(
                    Icon::new(gpui_kit::assets::IconName::ArrowUp)
                        .size_3()
                        .text_color(send_fg),
                );
            probe(
                div()
                    .id("wb-composer-send-slot")
                    .flex_shrink_0()
                    .on_hover(move |hovered, _, cx| {
                        let _ = weak_leave
                            .update(cx, |view, cx| view.set_send_button_hover(*hovered, cx));
                    })
                    .child(button),
                "wb-composer-send",
            )
        };
        let action = if running {
            let weak_stop = weak.clone();
            let stop = probe(
                div()
                    .id("wb-composer-stop")
                    .size(px(30.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(999.))
                    .bg(cx.theme().foreground)
                    .cursor_pointer()
                    .hover(|style| style.opacity(0.88))
                    .on_click(move |_, _, cx| {
                        let _ = weak_stop.update(cx, |view, cx| view.cancel_turn(cx));
                    })
                    .child(
                        Icon::new(gpui_kit::assets::IconName::Square)
                            .with_size(px(11.))
                            .text_color(cx.theme().background),
                    ),
                "wb-composer-stop",
            );
            let mut row = h_flex().items_center().gap_1p5();
            if has_content {
                row = row.child(send_action);
            }
            row.child(stop).into_any_element()
        } else {
            send_action.into_any_element()
        };
        let send_menu = self.render_send_menu(weak, SendOrigin::Main, window, cx);
        let weak_attach = weak.clone();
        let attach = Button::new("wb-composer-attach")
            .ghost()
            .rounded(px(999.))
            .tooltip("附加文件")
            .icon(Icon::new(IconName::Plus).size_3())
            .on_click(move |_, window, cx| {
                let _ = weak_attach.update(cx, |view, cx| view.pick_attachments(window, cx));
            });

        // 新建对话页底栏：附件、模型 / 模式、圆形发送。

        let attachment_chips = self.render_attachment_chips(weak, border, hover, subtitle);
        let quote_chip = quote_for_session(&self.composer_quote, session_id).map(|chip| {
            let label = format!("引用 · {}", chip.source().label());
            let preview = chip.preview(96);
            let weak_remove = weak.clone();
            let session = session_id.to_string();
            probe(
                h_flex()
                    .id("wb-composer-quote")
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(border.alpha(if is_dark { 0.48 } else { 0.56 }))
                    .bg(surface.alpha(if is_dark { 0.36 } else { 0.48 }))
                    .px(px(10.))
                    .py(px(6.))
                    .child(
                        Icon::new(gpui_kit::assets::IconName::MessageSquareQuote)
                            .with_size(px(13.))
                            .text_color(primary),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(typography.caption_size))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(primary)
                            .child(label),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(typography.small_size))
                            .text_color(subtitle)
                            .child(preview),
                    )
                    .child(probe(
                        div()
                            .id("wb-composer-quote-remove")
                            .size(px(16.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.))
                            .cursor_pointer()
                            .hover(move |style| style.bg(hover))
                            .on_click(move |_, window, cx| {
                                let session = session.clone();
                                let _ = weak_remove.update(cx, |view, cx| {
                                    if view.clear_composer_quote(&session) {
                                        view.focus_composer(window, cx);
                                        cx.notify();
                                    }
                                });
                            })
                            .child(
                                Icon::new(IconName::X)
                                    .with_size(px(11.))
                                    .text_color(subtitle),
                            ),
                        "wb-composer-quote-remove",
                    )),
                "wb-composer-quote",
            )
            .into_any_element()
        });
        let mention_popover = self.render_mention_popover(weak, &mention_candidates, &palette);
        let slash_popover = self.render_slash_popover(weak, &slash_candidates, &palette);
        let weak_keys = weak.clone();
        let input = div()
            .relative()
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                let modifiers = event.keystroke.modifiers;
                let shift_tab =
                    key == "tab" && modifiers.shift && modifiers.number_of_modifiers() == 1;
                let plain_tab = key == "tab" && modifiers.number_of_modifiers() == 0;
                if !shift_tab
                    && !plain_tab
                    && (!matches!(key, "escape" | "up" | "down" | "enter")
                        || modifiers.number_of_modifiers() != 0)
                {
                    return;
                }
                let handled = weak_keys
                    .update(cx, |view, cx| {
                        if shift_tab {
                            view.cycle_composer_mode(cx)
                        } else if plain_tab {
                            view.accept_active_prompt_suggestion(window, cx)
                        } else {
                            view.handle_composer_key(key, cx)
                        }
                    })
                    .unwrap_or(false);
                if handled {
                    cx.stop_propagation();
                    window.refresh();
                }
            })
            .child(
                Textarea::new(&self.composer_state(cx))
                    .h(px(52.))
                    .bordered(false)
                    .appearance(false)
                    .font_family(typography.ui_font_family.clone())
                    .text_size(px(typography.thread_prose_size))
                    .line_height(relative(typography.prose_line_height))
                    .accessibility_id("wb-composer-input"),
            )
            .when_some(mention_popover, |this, popover| this.child(popover))
            .when_some(slash_popover, |this, popover| this.child(popover));

        let weak_drop = weak.clone();
        probe(v_flex().id("wb-composer"), "wb-composer")
            .flex_shrink_0()
            .w_full()
            .pt(px(4.))
            .pb(px(12.))
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(hover.alpha(0.6)))
            .on_drop::<ExternalPaths>(move |paths, _, cx| {
                let raw = paths.paths().to_vec();
                let _ = weak_drop.update(cx, |view, cx| {
                    let root = view.workspace_cwd();
                    let dropped = attachments::classify(
                        root.as_deref(),
                        crate::plugins::drop_target::normalize_dropped_paths(raw),
                    );
                    view.attached_files.extend(dropped.files);
                    view.attached_images.extend(dropped.images);
                    if let Some(reason) = dropped.rejected.first() {
                        if let Some(session_id) = view.active_session.clone() {
                            view.chats
                                .entry(session_id)
                                .or_default()
                                .notice(reason.clone());
                        }
                    }
                    cx.notify();
                });
            })
            .child(
                v_flex()
                    .w_full()
                    .rounded(px(16.))
                    .border_1()
                    .border_color(border_color)
                    .bg(card_bg)
                    .shadow(if is_dark {
                        vec![
                            box_shadow(px(0.), px(0.), px(0.), px(0.5), gpui::white().alpha(0.10)),
                            box_shadow(px(0.), px(1.), px(2.), px(0.), gpui::black().alpha(0.40)),
                        ]
                    } else {
                        vec![
                            box_shadow(px(0.), px(0.), px(0.), px(0.5), gpui::black().alpha(0.06)),
                            box_shadow(px(0.), px(1.), px(1.), px(-1.), gpui::black().alpha(0.10)),
                            box_shadow(px(0.), px(1.), px(2.), px(0.), gpui::black().alpha(0.05)),
                        ]
                    })
                    .px(px(14.))
                    .py(px(11.))
                    .gap(px(6.))
                    .when_some(attachment_chips, |this, chips| this.child(chips))
                    .when_some(quote_chip, |this, chip| this.child(chip))
                    .when_some(suggestion_chip_text, |this, text| {
                        let weak_suggest = weak.clone();
                        let sid = session_id.to_string();
                        this.child(
                            h_flex()
                                .id("wb-composer-suggestion")
                                .w_full()
                                .px(px(10.))
                                .py(px(5.))
                                .gap(px(8.))
                                .items_center()
                                .rounded(px(8.))
                                .bg(surface.alpha(0.55))
                                .border_1()
                                .border_color(border.alpha(0.6))
                                .cursor_pointer()
                                .hover(|style| style.bg(hover))
                                .on_click(move |_, window, cx| {
                                    let _ = weak_suggest.update(cx, |view, cx| {
                                        view.fill_prompt_suggestion(&sid, window, cx);
                                    });
                                })
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(CAPTION_FONT_SIZE))
                                        .text_color(subtitle)
                                        .child(format!("建议：{text}")),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(card_bg)
                                        .border_1()
                                        .border_color(border.alpha(0.7))
                                        .text_size(px(11.))
                                        .text_color(subtitle)
                                        .child("Tab 填入"),
                                ),
                        )
                    })
                    .child(input)
                    .child({
                        let effort_spec = (!efforts.is_empty()).then(|| ModelEffortSpec {
                            choices: efforts.clone(),
                            current: current_effort.map(str::to_string),
                        });
                        let model_menu = self.render_model_menu(
                            ChoiceMenuSpec {
                                label: model_label,
                                choices: models,
                                current: settings.composer_model.clone(),
                                session_id: Some(session_id.to_string()),
                                loading: probing,
                                note: probe_note.clone(),
                                alert: false,
                                icon: None,
                            },
                            effort_spec,
                            Anchor::BottomRight,
                            weak,
                            window,
                            cx,
                        );
                        let mode_menu = self.render_mode_menu(
                            ChoiceMenuSpec {
                                label: mode_label,
                                choices: modes,
                                current: current_mode.map(str::to_string),
                                session_id: Some(session_id.to_string()),
                                loading: probing,
                                note: probe_note,
                                alert: mode_alert,
                                icon: Some(mode_look_icon(mode_look(current_mode))),
                            },
                            weak,
                            window,
                            cx,
                        );
                        let indicator_chip = |label: String, color: Hsla| {
                            div()
                                .flex_shrink_0()
                                .px(px(6.))
                                .py(px(2.))
                                .rounded(px(6.))
                                .bg(surface.alpha(0.45))
                                .text_size(px(11.))
                                .text_color(color)
                                .child(label)
                        };
                        h_flex()
                            .w_full()
                            .gap_1()
                            .items_center()
                            .child(attach)
                            .child(mode_menu)
                            .child(div().flex_1())
                            .when_some(indicator_context, |this, text| {
                                this.child(indicator_chip(text, subtitle))
                            })
                            .when_some(indicator_cache, |this, text| {
                                this.child(indicator_chip(text, subtitle))
                            })
                            .when_some(indicator_quota, |this, (label, pct)| {
                                let color = crate::shell::vendor_quota::limit_color(pct, is_dark);
                                this.child(indicator_chip(format!("{label} {pct:.0}%"), color))
                            })
                            .child(model_menu)
                            .child(probe(
                                div()
                                    .flex_shrink_0()
                                    .relative()
                                    .child(action)
                                    .when_some(send_menu, |this, menu| this.child(menu)),
                                "wb-composer-action",
                            ))
                    }),
            )
            .into_any_element()
    }

    /// 收起权限/模式浮层并驱动形态过渡。
    pub(super) fn close_mode_menu(&mut self, cx: &mut Context<Self>) {
        self.mode_menu_open = false;
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        self.mode_menu_presence
            .set_open(false, Instant::now(), reduce_motion);
        cx.notify();
    }

    /// 收起首页项目选择浮层并驱动形态过渡。
    pub(super) fn close_workspace_menu(&mut self, cx: &mut Context<Self>) {
        self.workspace_menu_open = false;
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        self.workspace_menu_presence
            .set_open(false, Instant::now(), reduce_motion);
        cx.notify();
    }

    /// 收起顶栏会话操作浮层并驱动淡出过渡。
    fn close_header_menu(&mut self, cx: &mut Context<Self>) {
        self.header_menu_open = false;
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        self.header_menu_presence
            .set_open(false, Instant::now(), reduce_motion);
        cx.notify();
    }

    /// Composer 权限 / 模式选择器（对齐 Kettu `useModeControl` + `PopMenu`）：
    /// - 胶囊触发器（无下拉箭头，`完全访问` 为红底红字警示态）；
    /// - 向上弹出浮层，固定 `248px` 宽、整卡原子淡入淡出 + 三次方阴影衰减；
    /// - 顶行「权限模式」+ 右侧「⇧ ⇥ 切换模式」提示；
    /// - 左对齐图标列，右侧显示当前激活项 `✓` 或数字快捷键 `1..9`；
    /// - `完全访问` 类模式用分隔线隔开放在底部并以警示红呈现。
    pub(super) fn render_mode_menu(
        &mut self,
        spec: ChoiceMenuSpec,
        weak: &WeakEntity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ChoiceMenuSpec {
            label,
            choices,
            current,
            session_id,
            loading,
            note,
            alert,
            icon,
            ..
        } = spec;
        let session_id = session_id.unwrap_or_default();
        let (muted, foreground, popover_bg, border, hover, danger, radius) = {
            let theme = cx.theme();
            (
                theme.muted_foreground,
                theme.foreground,
                theme.popover,
                theme.border,
                theme.muted.alpha(0.55),
                theme.danger,
                theme.radius_lg,
            )
        };
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let now = Instant::now();
        self.mode_menu_presence
            .set_open(self.mode_menu_open, now, reduce_motion);
        if self.mode_menu_presence.is_running(now) {
            window.request_animation_frame();
        }
        let menu_visible = self.mode_menu_open || self.mode_menu_presence.is_mounted(now);
        let menu_progress = self.mode_menu_presence.progress(now);

        let panel = if menu_visible {
            let mut safe_choices: Vec<&SessionChoice> = Vec::new();
            let mut full_choices: Vec<&SessionChoice> = Vec::new();
            for choice in &choices {
                if mode_look(Some(&choice.id)) == ModeLook::Full {
                    full_choices.push(choice);
                } else {
                    safe_choices.push(choice);
                }
            }
            let can_cycle = choices.len() > 1;
            let mut header = h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .px(px(10.))
                .pt(px(8.))
                .pb(px(6.))
                .child(div().text_size(px(12.)).text_color(muted).child("权限模式"));
            if can_cycle {
                header = header.child(
                    div()
                        .text_size(px(12.))
                        .text_color(muted)
                        .child("⇧ ⇥ 切换模式"),
                );
            }

            let build_row = |index: usize,
                             choice: &SessionChoice,
                             is_full: bool,
                             shortcut: Option<usize>|
             -> AnyElement {
                let weak = weak.clone();
                let session = session_id.clone();
                let value = choice.id.clone();
                let checked = current.as_deref() == Some(choice.id.as_str());
                let icon_name = mode_look_icon(mode_look(Some(&choice.id)));
                let display = mode_option_label(choice);
                let icon_color = if is_full { danger } else { muted };
                let text_color = if is_full { danger } else { foreground };
                let row_hover = if is_full { danger.alpha(0.12) } else { hover };
                let active_bg = if is_full { danger.alpha(0.10) } else { hover };
                let trailing: Option<AnyElement> = if checked {
                    Some(
                        Icon::new(IconName::Check)
                            .with_size(px(14.))
                            .text_color(text_color)
                            .flex_shrink_0()
                            .into_any_element(),
                    )
                } else {
                    shortcut.map(|num| {
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.))
                            .text_color(muted)
                            .child(num.to_string())
                            .into_any_element()
                    })
                };
                h_flex()
                    .id(SharedString::from(format!("wb-mode-row-{index}")))
                    .w_full()
                    .h(px(36.))
                    .px(px(10.))
                    .gap(px(10.))
                    .items_center()
                    .rounded(px(8.))
                    .cursor_pointer()
                    .when(checked, |this| this.bg(active_bg))
                    .hover(move |style| style.bg(row_hover))
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        let value = value.clone();
                        let session = session.clone();
                        let _ = weak.update(cx, |view, cx| {
                            view.set_composer_pref(cx, |settings| {
                                settings.composer_mode = Some(value.clone());
                            });
                            view.apply_session_option(
                                cx,
                                Some(session.clone()),
                                OptionKind::Mode,
                                OptionChange::Set(value.clone()),
                            );
                            view.home.bump_option_morph(OptionChip::Mode);
                            view.close_mode_menu(cx);
                        });
                    })
                    .child(
                        Icon::new(icon_name)
                            .with_size(px(16.))
                            .text_color(icon_color)
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .when(checked || is_full, |this| {
                                this.font_weight(FontWeight::MEDIUM)
                            })
                            .text_color(text_color)
                            .child(display),
                    )
                    .when_some(trailing, |this, el| this.child(el))
                    .into_any_element()
            };

            let mut list = v_flex().w_full().gap(px(2.));
            if loading {
                list = list.child(menu_note_row("正在加载模式列表…", muted));
            } else if choices.is_empty() {
                let text = note
                    .as_deref()
                    .map(menu_note)
                    .unwrap_or_else(|| "该 Agent 使用默认配置，未暴露切换项".to_string());
                list = list.child(menu_note_row(&text, muted));
            } else {
                let mut row_index = 0usize;
                for (i, choice) in safe_choices.iter().enumerate() {
                    let shortcut = (i < 9).then_some(i + 1);
                    list = list.child(build_row(row_index, choice, false, shortcut));
                    row_index += 1;
                }
                if !full_choices.is_empty() {
                    if !safe_choices.is_empty() {
                        list =
                            list.child(div().w_full().h(px(1.)).my(px(4.)).bg(border.alpha(0.55)));
                    }
                    for choice in &full_choices {
                        list = list.child(build_row(row_index, choice, true, None));
                        row_index += 1;
                    }
                }
            }

            let shortcut_targets: Vec<String> =
                safe_choices.iter().take(9).map(|c| c.id.clone()).collect();
            let weak_keys = weak.clone();
            let session_keys = session_id.clone();
            let opacity = crate::motion::presence_opacity(menu_progress);
            let shadow_strength = opacity * opacity * opacity;
            Some(probe(
                v_flex()
                    .id("wb-composer-mode-panel")
                    .track_focus(&self.mode_menu_focus)
                    .w(px(248.))
                    .p(px(6.))
                    .gap(px(2.))
                    .rounded(radius.max(px(12.)))
                    .bg(popover_bg)
                    .border_1()
                    .border_color(border.alpha(0.65))
                    .shadow(vec![
                        box_shadow(
                            px(0.),
                            px(6.),
                            px(20.),
                            px(0.),
                            gpui::black().alpha(0.12 * shadow_strength),
                        ),
                        box_shadow(
                            px(0.),
                            px(1.),
                            px(3.),
                            px(0.),
                            gpui::black().alpha(0.06 * shadow_strength),
                        ),
                    ])
                    .relative()
                    .top(crate::motion::presence_offset(menu_progress))
                    .opacity(opacity)
                    .on_key_down(move |event: &KeyDownEvent, _, cx| {
                        let key = event.keystroke.key.as_str();
                        let modifiers = event.keystroke.modifiers;
                        if key == "escape" && modifiers.number_of_modifiers() == 0 {
                            let _ = weak_keys.update(cx, |view, cx| view.close_mode_menu(cx));
                            cx.stop_propagation();
                            return;
                        }
                        if key == "tab" && modifiers.shift && modifiers.number_of_modifiers() == 1 {
                            let _ = weak_keys.update(cx, |view, cx| {
                                view.cycle_composer_mode(cx);
                            });
                            cx.stop_propagation();
                            return;
                        }
                        if modifiers.number_of_modifiers() == 0 && key.len() == 1 {
                            if let Some(digit) = key.chars().next().and_then(|c| c.to_digit(10)) {
                                if (1..=9).contains(&digit) {
                                    if let Some(value) =
                                        shortcut_targets.get((digit - 1) as usize).cloned()
                                    {
                                        let session = session_keys.clone();
                                        let _ = weak_keys.update(cx, |view, cx| {
                                            view.set_composer_pref(cx, |settings| {
                                                settings.composer_mode = Some(value.clone());
                                            });
                                            view.apply_session_option(
                                                cx,
                                                Some(session.clone()),
                                                OptionKind::Mode,
                                                OptionChange::Set(value.clone()),
                                            );
                                            view.home.bump_option_morph(OptionChip::Mode);
                                            view.close_mode_menu(cx);
                                        });
                                        cx.stop_propagation();
                                    }
                                }
                            }
                        }
                    })
                    .child(header)
                    .child(list),
                "wb-composer-mode-panel",
            ))
        } else {
            None
        };

        let trigger_fg = if alert {
            danger
        } else if menu_visible {
            foreground
        } else {
            muted
        };
        let trigger_button = Button::new("wb-composer-mode-trigger")
            .h(px(28.))
            .min_w_0()
            .max_w(px(180.))
            .rounded(px(999.))
            .small()
            .accessibility_label(label.clone())
            .tooltip(label.clone());
        let trigger_button = if alert {
            trigger_button.custom(
                ButtonCustomVariant::new(cx)
                    .color(danger.alpha(if menu_visible { 0.20 } else { 0.13 }))
                    .foreground(danger)
                    .hover(danger.alpha(0.20))
                    .active(danger.alpha(0.24)),
            )
        } else {
            trigger_button.ghost().selected(menu_visible)
        };
        let trigger = probe(
            trigger_button.child(
                h_flex()
                    .min_w_0()
                    .items_center()
                    .gap(px(6.))
                    .when_some(icon, |this, icon_name| {
                        this.child(
                            Icon::new(icon_name)
                                .with_size(px(15.))
                                .text_color(trigger_fg)
                                .flex_shrink_0(),
                        )
                    })
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .text_color(trigger_fg)
                            .child(label.clone()),
                    ),
            ),
            "wb-composer-mode-trigger",
        );

        let weak_open = weak.clone();
        let mut popover = Popover::new("wb-composer-mode")
            .anchor(Anchor::BottomLeft)
            .offset(px(6.))
            .appearance(false)
            .overlay_closable(true)
            .open(menu_visible)
            .on_open_change(move |open, window, cx| {
                let open = *open;
                let _ = weak_open.update(cx, |view, cx| {
                    view.mode_menu_open = open;
                    if open {
                        if view.model_menu_open {
                            view.close_model_menu(cx);
                        }
                        if view.workspace_menu_open {
                            view.close_workspace_menu(cx);
                        }
                        view.mode_menu_focus.focus(window, cx);
                    }
                    let reduce_motion = view.app_state.read(cx).reduce_motion();
                    view.mode_menu_presence
                        .set_open(open, Instant::now(), reduce_motion);
                    cx.notify();
                });
            })
            .trigger(trigger);
        if let Some(panel) = panel {
            popover = popover.child(panel);
        }
        popover.into_any_element()
    }

    /// 收起模型浮层并驱动形态过渡：关闭时先渐出再卸载，不瞬灭。
    pub(super) fn close_model_menu(&mut self, cx: &mut Context<Self>) {
        self.model_menu_open = false;
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        self.model_menu_presence
            .set_open(false, Instant::now(), reduce_motion);
        cx.notify();
    }

    /// 清空模型过滤框并回到列表顶部：仅在确有过滤词时写输入框，避免打开瞬间的多余重绘。
    pub(super) fn clear_model_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.model_filter.read(cx).value().is_empty() {
            self.model_filter
                .update(cx, |state, cx| state.set_value("", window, cx));
        }
        self.model_menu_scroll
            .scroll_to_item(0, ScrollStrategy::Top);
    }

    /// Composer 的模型选择器：限高浮层 + 滚轮 + 长列表过滤。
    ///
    /// 通用 `PopupMenu` 能滚动但不能按名字过滤，Pi 一次报 30+ 个模型时过滤框
    /// 比翻页直接得多。滚动照搬 `PopupMenu` 的做法：外层 `relative()` 挂滚动条，
    /// 内层才是滚动容器——稳定 `id`、`max_h`、`overflow_y_scroll` 与
    /// `track_scroll`，缺一个滚轮就只滚外面。
    pub(super) fn render_model_menu(
        &mut self,
        spec: ChoiceMenuSpec,
        effort: Option<ModelEffortSpec>,
        anchor: Anchor,
        weak: &WeakEntity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ChoiceMenuSpec {
            label,
            choices: models,
            current,
            session_id,
            loading,
            note,
            ..
        } = spec;
        let session_id = session_id.unwrap_or_default();
        let agent_id = self.composer_agent_id(cx);
        let query = self.model_filter.read(cx).value().to_string();
        let show_filter = models.len() > MODEL_FILTER_THRESHOLD;
        let cap = menu_max_height(window);
        let list_cap = if show_filter {
            (cap - px(MODEL_FILTER_HEIGHT)).max(px(120.))
        } else {
            cap
        };
        let (muted, accent, primary, foreground, background, popover_bg, border, hover, radius) = {
            let theme = cx.theme();
            (
                theme.muted_foreground,
                // 对齐 Kettu `affect/model-picker.css` 浮层选中行中性底色，保留主色勾选标。
                theme.foreground.alpha(0.075),
                theme.primary,
                theme.foreground,
                theme.background,
                theme.popover,
                theme.border,
                theme.muted.alpha(0.45),
                theme.radius_lg,
            )
        };
        let show_effort = self
            .app_state
            .read(cx)
            .chat_settings()
            .model_line_show_effort;
        let effort_trigger_label = effort.as_ref().filter(|_| show_effort).and_then(|spec| {
            let current = spec.current.as_deref()?;
            if current.eq_ignore_ascii_case("default") {
                return None;
            }
            spec.choices
                .iter()
                .find(|choice| choice.id == current)
                .map(|choice| choice.name.clone())
                .or_else(|| Some(current.to_string()))
        });

        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let now = Instant::now();
        self.model_menu_presence
            .set_open(self.model_menu_open, now, reduce_motion);
        if self.model_menu_presence.is_running(now) {
            window.request_animation_frame();
        }
        // 关闭时面板保留到渐出播完（Kettu A9 关闭 260ms 的量级），再卸载。
        let menu_visible = self.model_menu_open || self.model_menu_presence.is_mounted(now);
        let menu_progress = self.model_menu_presence.progress(now);

        let panel = if menu_visible {
            let cache_key = model_menu_cache_key(
                &models,
                &query,
                current.as_deref(),
                loading,
                note.as_deref(),
            );
            let entries = match self.model_menu_cache.as_ref() {
                Some(cache) if cache.key == cache_key => Rc::clone(&cache.entries),
                _ => {
                    let entries = Rc::new(build_model_menu_entries(
                        &models,
                        &query,
                        current.as_deref(),
                        loading,
                        note.as_deref(),
                    ));
                    self.model_menu_cache = Some(ModelMenuCache {
                        key: cache_key,
                        entries: Rc::clone(&entries),
                    });
                    entries
                }
            };
            let row_palette = ModelRowPalette {
                hover,
                accent,
                primary,
                muted,
            };
            let item_count = entries.len();
            let list_h = (px(item_count as f32 * MODEL_ROW_HEIGHT)).min(list_cap);
            let entries_for_list = Rc::clone(&entries);
            let weak_for_list = weak.clone();
            let session_for_list = session_id.clone();
            let agent_for_list = agent_id.clone();

            // 用 `uniform_list` 虚拟化：OpenCode 这类 300+ 模型只构建可视区十几行，
            // 打开/滚动/过滤都保持 O(可见行数)；外层 `relative()` 挂滚动条。
            let list = v_flex()
                .id("wb-model-list-shell")
                .relative()
                .w_full()
                .h(list_h)
                .vertical_scrollbar(&self.model_menu_scroll)
                .child(
                    uniform_list("wb-model-list", item_count, move |range, _, _| {
                        let mut out = Vec::with_capacity(range.len());
                        for index in range {
                            let Some(entry) = entries_for_list.get(index) else {
                                continue;
                            };
                            let row = match entry {
                                ModelListEntry::Default { checked } => {
                                    let weak = weak_for_list.clone();
                                    let session = session_for_list.clone();
                                    let default_icon = (!agent_for_list.is_empty()).then(|| {
                                        agent_icon::agent_icon_for_theme(
                                            &agent_for_list,
                                            px(14.),
                                            foreground,
                                        )
                                    });
                                    model_row(
                                        "wb-model-default",
                                        "默认",
                                        None,
                                        default_icon,
                                        *checked,
                                        row_palette,
                                    )
                                    .h(px(MODEL_ROW_HEIGHT))
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        let session = session.clone();
                                        let _ = weak.update(cx, |view, cx| {
                                            view.set_composer_pref(cx, |settings| {
                                                settings.composer_model = None
                                            });
                                            view.apply_session_option(
                                                cx,
                                                Some(session.clone()),
                                                OptionKind::Model,
                                                OptionChange::Clear,
                                            );
                                            view.home.bump_option_morph(OptionChip::Model);
                                            view.close_model_menu(cx);
                                        });
                                    })
                                    .into_any_element()
                                }
                                ModelListEntry::Note(text) => div()
                                    .h(px(MODEL_ROW_HEIGHT))
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .child(menu_note_row(text, muted))
                                    .into_any_element(),
                                ModelListEntry::Choice {
                                    choice,
                                    checked,
                                    brand_id,
                                } => {
                                    let weak = weak_for_list.clone();
                                    let session = session_for_list.clone();
                                    let value = choice.id.clone();
                                    let meta =
                                        (choice.name != choice.id).then_some(choice.id.as_str());
                                    let icon_target = brand_id.unwrap_or(agent_for_list.as_str());
                                    let row_icon = (!icon_target.is_empty()).then(|| {
                                        agent_icon::agent_icon_for_theme(
                                            icon_target,
                                            px(14.),
                                            foreground,
                                        )
                                    });
                                    model_row(
                                        format!("wb-model-{index}"),
                                        &choice.name,
                                        meta,
                                        row_icon,
                                        *checked,
                                        row_palette,
                                    )
                                    .h(px(MODEL_ROW_HEIGHT))
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        let value = value.clone();
                                        let session = session.clone();
                                        let _ = weak.update(cx, |view, cx| {
                                            view.set_composer_pref(cx, |settings| {
                                                settings.composer_model = Some(value.clone())
                                            });
                                            view.apply_session_option(
                                                cx,
                                                Some(session.clone()),
                                                OptionKind::Model,
                                                OptionChange::Set(value.clone()),
                                            );
                                            view.home.bump_option_morph(OptionChip::Model);
                                            view.close_model_menu(cx);
                                        });
                                    })
                                    .into_any_element()
                                }
                            };
                            out.push(row);
                        }
                        out
                    })
                    .size_full()
                    .track_scroll(&self.model_menu_scroll),
                );

            // 固定宽度 + 整卡原子淡入/淡出 + 三次方阴影衰减：
            // 1) 不在每帧改动布局宽度，避免文字/滚动条/锚点逐帧重排抽搐；
            // 2) `Popover::appearance(false)` 后由本面板自带底色/描边/阴影，
            //    与内容同步淡出，不再出现"白底硬框停住最后闪退"；
            // 3) GPUI 无组合成，阴影透明度取 `progress^3`，避免半透明时阴影透出成灰块。
            let opacity = crate::motion::presence_opacity(menu_progress);
            let shadow_strength = opacity * opacity * opacity;
            let mut panel = v_flex()
                .w(px(300.))
                .gap_1p5()
                .p_2()
                .rounded(radius)
                .bg(popover_bg)
                .border_1()
                .border_color(border.alpha(0.65))
                .shadow(vec![
                    box_shadow(
                        px(0.),
                        px(6.),
                        px(20.),
                        px(0.),
                        gpui::black().alpha(0.10 * shadow_strength),
                    ),
                    box_shadow(
                        px(0.),
                        px(1.),
                        px(3.),
                        px(0.),
                        gpui::black().alpha(0.06 * shadow_strength),
                    ),
                ])
                .relative()
                .top(crate::motion::presence_offset(menu_progress))
                .opacity(opacity);
            if show_filter {
                panel = panel.child(Input::new(&self.model_filter).small().w_full());
            }
            panel = panel.child(list);
            if let Some(effort_spec) = effort.as_ref().filter(|spec| !spec.choices.is_empty()) {
                let current_effort = effort_spec.current.clone();
                let mut buttons: Vec<AnyElement> = Vec::with_capacity(effort_spec.choices.len());
                for (index, choice) in effort_spec.choices.iter().enumerate() {
                    let active = current_effort.as_deref() == Some(choice.id.as_str());
                    let value = choice.id.clone();
                    let weak = weak.clone();
                    let session = session_id.clone();
                    buttons.push(
                        div()
                            .id(SharedString::from(format!("wb-model-effort-{index}")))
                            .flex_1()
                            .min_w_0()
                            .h(px(22.))
                            .px(px(7.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(5.))
                            .cursor_pointer()
                            .text_size(px(12.))
                            .whitespace_nowrap()
                            .when(active, |this| {
                                this.bg(background)
                                    .border_1()
                                    .border_color(border.alpha(0.6))
                                    .text_color(foreground)
                                    .font_weight(FontWeight::MEDIUM)
                            })
                            .when(!active, |this| {
                                this.text_color(muted)
                                    .hover(move |style| style.text_color(foreground))
                            })
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                let value = value.clone();
                                let session = session.clone();
                                let _ = weak.update(cx, |view, cx| {
                                    view.set_composer_pref(cx, |settings| {
                                        settings.composer_effort = Some(value.clone());
                                    });
                                    view.apply_session_option(
                                        cx,
                                        Some(session.clone()),
                                        OptionKind::Effort,
                                        OptionChange::Set(value.clone()),
                                    );
                                    view.home.bump_option_morph(OptionChip::Effort);
                                    cx.notify();
                                });
                            })
                            .child(div().truncate().child(choice.name.clone()))
                            .into_any_element(),
                    );
                }
                let effort_row = probe(
                    h_flex()
                        .id("wb-composer-effort-slot")
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .pt_1p5()
                        .border_t_1()
                        .border_color(border.alpha(0.45))
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(12.))
                                .text_color(muted)
                                .child("思考强度"),
                        )
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .justify_end()
                                .gap(px(2.))
                                .p(px(2.))
                                .rounded(px(7.))
                                .bg(hover)
                                .children(buttons),
                        ),
                    "wb-composer-effort-slot",
                );
                panel = panel.child(effort_row);
            }
            Some(panel)
        } else {
            None
        };

        let parts = split_model_trigger_parts(current.as_deref(), &label);
        let full_label = match effort_trigger_label.as_deref() {
            Some(effort) => format!("{label} · {effort}"),
            None => label.clone(),
        };
        let has_selected_model = current.is_some();
        let name_color = if has_selected_model {
            primary
        } else {
            foreground
        };
        let mut trigger_face = h_flex()
            .min_w_0()
            .overflow_hidden()
            .items_center()
            .gap(px(5.));
        if !agent_id.is_empty() || current.is_some() {
            trigger_face = trigger_face.child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(agent_icon::model_icon_for_theme(
                        current.as_deref(),
                        &label,
                        &agent_id,
                        px(14.),
                        foreground,
                    )),
            );
        }
        if let Some(provider) = parts.provider {
            trigger_face = trigger_face.child(
                div()
                    .flex_shrink_0()
                    .text_size(px(13.))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(muted)
                    .whitespace_nowrap()
                    .child(provider.to_string()),
            );
        }
        trigger_face = trigger_face.child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(name_color)
                .child(parts.name.to_string()),
        );
        if let Some(detail) = parts.detail {
            trigger_face = trigger_face.child(
                div()
                    .flex_shrink_0()
                    .text_size(px(13.))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(muted)
                    .whitespace_nowrap()
                    .child(format!("· {detail}")),
            );
        }
        if let Some(effort_name) = effort_trigger_label {
            trigger_face = trigger_face.child(
                div()
                    .flex_shrink_0()
                    .text_size(px(13.))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(muted)
                    .whitespace_nowrap()
                    .child(effort_name),
            );
        }

        let has_filter = show_filter;
        let weak_open = weak.clone();
        let trigger = Button::new("wb-composer-model-trigger")
            .min_w_0()
            .max_w(px(420.))
            .overflow_hidden()
            .ghost()
            .small()
            .accessibility_label(full_label.clone())
            .tooltip(full_label)
            .child(trigger_face)
            .dropdown_caret(true);
        // 和其他浮层一样锚在按钮上方：Composer 贴底，上方才有空间放列表。
        // 关闭 `Popover` 默认外壳，由 `panel` 自己画底色/描边/阴影并与透明度同步动画。
        let mut popover = Popover::new("wb-composer-model")
            .anchor(anchor)
            .offset(px(6.))
            .appearance(false)
            .overlay_closable(true)
            .open(menu_visible)
            .on_open_change(move |open, window, cx| {
                let open = *open;
                let _ = weak_open.update(cx, |view, cx| {
                    view.model_menu_open = open;
                    let reduce_motion = view.app_state.read(cx).reduce_motion();
                    view.model_menu_presence
                        .set_open(open, Instant::now(), reduce_motion);
                    if open {
                        if view.mode_menu_open {
                            view.close_mode_menu(cx);
                        }
                        if view.workspace_menu_open {
                            view.close_workspace_menu(cx);
                        }
                        view.clear_model_filter(window, cx);
                        if has_filter {
                            // 长列表打开即可输入，不用先摸到输入框。
                            let handle = view.model_filter.read(cx).focus_handle(cx);
                            handle.focus(window, cx);
                        }
                    }
                    cx.notify();
                });
            })
            .trigger(trigger);
        if let Some(panel) = panel {
            popover = popover.child(panel);
        }
        popover.into_any_element()
    }
    fn render_terminal_drawer(
        &mut self,
        weak: &WeakEntity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let accent = cx.theme().primary;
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
                    .child(div().text_size(px(13.)).child("终端"))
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
            return probe(
                h_flex().id("wb-terminal-collapsed"),
                "wb-terminal-collapsed",
            )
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

        const TERM_TAB_W: f32 = 108.0;
        const TERM_TAB_GAP: f32 = 4.0;
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let glide_now = Instant::now();
        self.terminal_tab_glide
            .retarget(self.active_terminal as f32, glide_now, reduce_motion);
        if self.terminal_tab_glide.is_running(glide_now) {
            window.request_animation_frame();
        }
        let tab_pos = self
            .terminal_tab_glide
            .value_at_eased(glide_now, crate::motion::ease_out_quint);
        let pill_bg = cx.theme().foreground.alpha(0.08);
        let active_fg = cx.theme().foreground;
        let mut tabs = h_flex()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .items_center()
            .gap(px(TERM_TAB_GAP))
            .when(!self.terminals.is_empty(), |el| {
                el.child(
                    div()
                        .absolute()
                        .left(px(tab_pos * (TERM_TAB_W + TERM_TAB_GAP)))
                        .w(px(TERM_TAB_W))
                        .h(px(24.))
                        .rounded(px(7.))
                        .bg(pill_bg),
                )
            });
        for (index, tab) in self.terminals.iter().enumerate() {
            let selected = index == self.active_terminal;
            let id = tab.id;
            let weak = weak.clone();
            let title = tab.title.clone();
            tabs = tabs.child(
                div()
                    .id(SharedString::from(format!("wb-terminal-tab-{id}")))
                    .relative()
                    .w(px(TERM_TAB_W))
                    .h(px(24.))
                    .flex_shrink_0()
                    .px(px(9.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .font_weight(if selected {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if selected { active_fg } else { muted })
                    .when(!selected, |element| {
                        element.hover(move |style| style.bg(hover))
                    })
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
                        .text_size(px(13.))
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
                    .text_size(px(13.))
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
                    // 只移动终点，锚点保持 selection_start 写下的位置；否则每
                    // 次 MouseMove 都把锚点重置到当前格，拖选永远只有一格。
                    let anchor = selection
                        .borrow()
                        .map(|(anchor, _)| anchor)
                        .unwrap_or((row, column));
                    *selection.borrow_mut() = Some((anchor, (row, column)));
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

/// 会话行尾的紧凑相对时间（对齐 Kettu `5m` / `2h` / `3d`）。
fn compact_relative_time(updated_at_ms: i64, now_ms: i64) -> Option<String> {
    if updated_at_ms <= 0 || now_ms <= 0 {
        return None;
    }
    let elapsed_secs = ((now_ms - updated_at_ms).max(0)) / 1000;
    let label = if elapsed_secs < 60 {
        "<1m".to_string()
    } else if elapsed_secs < 3600 {
        format!("{}m", elapsed_secs / 60)
    } else if elapsed_secs < 86_400 {
        format!("{}h", elapsed_secs / 3600)
    } else {
        format!("{}d", elapsed_secs / 86_400)
    };
    Some(label)
}

/// 回合结束是否该发系统通知：总开关、完成提示都开，且窗口不在前台。
///
/// `silent` 只决定提示音，不参与是否发送，所以刻意不在这里。
fn should_notify_turn_finished(
    settings: &melody_core::NotificationSettings,
    window_active: bool,
) -> bool {
    settings.enabled && settings.notify_on_complete && !window_active
}

/// 一块对话流内容 → 元素。
///
/// 折叠状态留在 [`ChatState`] 里（按块下标），这里只负责画和把点击转成一次
/// 助手 Markdown 正文的 `TextViewStyle`：正文、链接、代码块按壳层语义色，
/// 行内代码显式用主题 surface 底 + 正文色，避免深色主题下沿用浅色 accent 底
/// 出现白底白字；标题 / 行内代码 / 代码块 / 表格 / 引用块的字号与字重对齐
/// Kettu 排版 token。
fn assistant_markdown_style(
    palette: &TokenPalette,
    is_dark: bool,
    typography: &Typography,
    code_block_wrap: bool,
) -> TextViewStyle {
    let body = typography.thread_prose_size;
    let heading = move |level: u8| match level {
        1 => StyleRefinement::default()
            .text_size(px(body * 1.3333))
            .line_height(relative(1.35))
            .font_weight(FontWeight::BOLD),
        2 => StyleRefinement::default()
            .text_size(px(body * 1.1))
            .line_height(relative(1.4))
            .font_weight(FontWeight::SEMIBOLD),
        _ => StyleRefinement::default()
            .text_size(px(body))
            .line_height(relative(1.5))
            .font_weight(FontWeight::SEMIBOLD),
    };
    TextViewStyle::default()
        .with_foreground(palette.foreground)
        .with_muted_foreground(palette.muted)
        .with_link(palette.primary)
        .with_selection(palette.primary.alpha(0.26))
        .with_border(palette.border)
        .with_code_background(palette.surface.alpha(0.45))
        .with_inline_code(HighlightStyle {
            background_color: Some(palette.surface.alpha(0.75)),
            color: Some(palette.foreground),
            ..Default::default()
        })
        .with_inline_code_style(
            StyleRefinement::default()
                .text_size(px(body * 0.8667))
                .font_family(typography.code_font_family.clone()),
        )
        .with_heading(heading)
        // 对齐 Kettu `--code-block-header-height: 32px`，给右上角语言标签与复制图标留足呼吸空间。
        .with_code_block({
            let mut style = StyleRefinement::default()
                .pt(px(32.))
                .text_size(px(typography.code_size))
                .line_height(relative(typography.code_line_height));
            if code_block_wrap {
                style = style.whitespace_normal();
            }
            style
        })
        .with_table_cell(StyleRefinement::default().text_size(px(13.)))
        .with_table_head(
            StyleRefinement::default()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.muted),
        )
        .with_blockquote_style(StyleRefinement::default().text_size(px(13.)))
        .with_dark(is_dark)
}

/// `update`，所以流式重绘不会丢掉用户展开的那几张卡。
#[allow(clippy::too_many_arguments)]
fn render_block(
    weak: &WeakEntity<WorkbenchView>,
    session_id: &str,
    index: usize,
    block: &Block,
    tool_mounted: bool,
    tool_progress: f32,
    think_mounted: bool,
    think_progress: f32,
    palette: &TokenPalette,
    delegations: &HashMap<String, DelegationCard>,
    link_clicks: &Arc<Mutex<Vec<(String, String)>>>,
    find: Option<&FindOverlay<'_>>,
    copy_phases: &HashMap<CopyTarget, CopyPhase>,
    reduce_motion: bool,
    code_block_wrap: bool,
    chat_settings: &melody_core::ChatSettings,
    expanded_long_codes: &HashSet<(String, usize, u64)>,
    link_previews: &HashMap<String, Option<link_preview::LinkPreview>>,
    thinking_translation: Option<&str>,
    typography: &Typography,
    cx: &mut Context<WorkbenchView>,
) -> AnyElement {
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let mono = theme.mono_font_family.clone();
    let element: AnyElement = match block {
        Block::User { text, .. } => {
            let highlight = find.and_then(|overlay| overlay.highlight(index, FindField::UserText));
            // 对齐 Kettu `session/messages.css` + `tokens.css`：
            // 气泡右对齐贴边（无描边无阴影，`--message-user-fg`），悬浮操作条 `.ks-user__meta`
            // 横排在气泡正下方右对齐（不挤占右侧 `pr(22)`）。
            let is_dark = theme.mode.is_dark();
            let user_fg = if is_dark {
                gpui::white().alpha(0.90)
            } else {
                gpui::black().alpha(0.88)
            };
            let bubble_bg = if is_dark {
                theme.muted.alpha(0.55)
            } else {
                theme.muted.alpha(0.45)
            };
            let body = match highlight {
                Some(highlight) => div()
                    .text_size(px(typography.thread_prose_size))
                    .line_height(relative(typography.prose_user_line_height))
                    .font_family(typography.prose_font_family.clone())
                    .text_color(user_fg)
                    .child(highlighted_styled_text(
                        text,
                        &highlight,
                        typography.prose_font_family.clone(),
                        user_fg,
                        theme.warning.alpha(0.30),
                        theme.warning.alpha(0.75),
                    )),
                None => div()
                    .text_size(px(typography.thread_prose_size))
                    .line_height(relative(typography.prose_user_line_height))
                    .font_family(typography.prose_font_family.clone())
                    .text_color(user_fg)
                    .child(SelectableText::new(
                        SharedString::from(format!(
                            "wb-user-sel-{}-{session_id}-{index}",
                            weak.entity_id().as_u64()
                        )),
                        text.clone(),
                    )),
            };
            let bubble = probe_dynamic(
                v_flex()
                    .max_w(px(680.))
                    .rounded(px(12.))
                    .bg(bubble_bg)
                    .px(px(14.))
                    .py(px(8.))
                    .child(body),
                move || format!("wb-user-bubble-{index}"),
            );
            let weak_fork = weak.clone();
            let target = CopyTarget::UserMessage { block: index };
            let phase = copy_phases.get(&target).copied().unwrap_or(CopyPhase::Idle);
            let weak_copy = weak.clone();
            let session_copy = session_id.to_string();
            let fork_hover = if is_dark {
                gpui::white().alpha(0.06)
            } else {
                gpui::black().alpha(0.04)
            };
            let copy_button = copy_action::copy_button(
                CopyButtonSpec {
                    id: SharedString::from(format!("wb-copy-{index}")),
                    idle_label: "复制消息",
                    phase,
                    show_text: false,
                    show_idle_text: false,
                    enabled: copy_action::has_copyable_text(text),
                    compact: true,
                    icon_size: px(13.),
                    palette,
                    reduce_motion,
                },
                move |_window, cx| {
                    let _ = weak_copy.update(cx, |view, cx| {
                        view.apply_copy_target(&session_copy, target, None, cx);
                    });
                },
            );
            let meta = h_flex()
                .items_center()
                .justify_end()
                .gap(px(2.))
                .min_h(px(22.))
                .opacity(if phase == CopyPhase::Idle { 0. } else { 1. })
                .group_hover("wb-user-msg", |style| style.opacity(1.))
                .child(probe_dynamic(
                    div()
                        .id(SharedString::from(format!("wb-fork-{index}")))
                        .size(px(22.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .text_color(muted)
                        .cursor_pointer()
                        .hover(move |style| style.bg(fork_hover).text_color(theme.foreground))
                        .on_click(move |_, _, cx: &mut App| {
                            let _ = weak_fork.update(cx, |view, cx| {
                                view.fork_session_at_block(index, cx);
                            });
                        })
                        .child(Icon::new(gpui_kit::assets::IconName::Split).with_size(px(13.))),
                    move || format!("wb-fork-{index}"),
                ))
                .child(probe_dynamic(copy_button, move || {
                    format!("wb-copy-{index}")
                }));
            let row = v_flex()
                .group("wb-user-msg")
                .w_full()
                .items_end()
                .gap(px(2.))
                .child(bubble)
                .child(meta);
            probe_dynamic(row, move || format!("wb-user-row-{index}")).into_any_element()
        }
        Block::Assistant(assistant) => {
            let mut column = v_flex().w_full().gap_2().group("wb-assistant-msg");
            if !assistant.thinking.is_empty() {
                let is_dark = theme.mode.is_dark();
                let open = assistant.thinking_open;
                let label = if assistant.streaming {
                    "思考中…".to_string()
                } else {
                    "思考".to_string()
                };
                let time_note = (!assistant.streaming && assistant.duration_ms > 0)
                    .then(|| format!("· {:.1}s", assistant.duration_ms as f64 / 1000.0));
                let weak_toggle = weak.clone();
                let think_hover = theme.muted.alpha(if is_dark { 0.30 } else { 0.36 });
                let card_bg = if is_dark {
                    theme.muted.alpha(0.22)
                } else {
                    theme.background
                };
                let show_card = think_mounted || open;
                let shadow_alpha = think_progress * think_progress * think_progress;
                // Kettu `ThoughtStep`：和 ToolCallCard 共用同一套无卡时间线行 +
                // 旋转前导箭头 + 18px 图标块 + 展开白底阴影卡（无左侧竖线）。
                let mut thinking = v_flex()
                    .mx(px(-10.))
                    .rounded(px(10.))
                    .when(show_card, |this| {
                        this.border_1()
                            .border_color(theme.border.alpha(0.65 * think_progress))
                            .bg(card_bg.alpha(think_progress))
                            .shadow(vec![
                                box_shadow(
                                    px(0.),
                                    px(1.),
                                    px(3.),
                                    px(0.),
                                    gpui::black()
                                        .alpha((if is_dark { 0.25 } else { 0.05 }) * shadow_alpha),
                                ),
                                box_shadow(
                                    px(0.),
                                    px(0.),
                                    px(1.),
                                    px(0.),
                                    gpui::black()
                                        .alpha((if is_dark { 0.18 } else { 0.04 }) * shadow_alpha),
                                ),
                            ])
                    })
                    .child(
                        h_flex()
                            .id(SharedString::from(format!("wb-think-{index}")))
                            .w_full()
                            .min_h(px(30.))
                            .px(px(10.))
                            .py(px(4.))
                            .gap(px(8.))
                            .items_center()
                            .rounded(px(10.))
                            .cursor_pointer()
                            .when(!show_card, |this| {
                                this.hover(move |style| style.bg(think_hover))
                            })
                            .on_click(move |_, _, cx: &mut App| {
                                let _ = weak_toggle.update(cx, |view, cx| {
                                    view.toggle_thinking_at(index);
                                    cx.notify();
                                });
                            })
                            .child(
                                Icon::new(gpui_kit::assets::IconName::ChevronRight)
                                    .with_size(px(12.))
                                    .text_color(muted)
                                    .rotate(percentage(0.25 * think_progress)),
                            )
                            .child(
                                div()
                                    .size(px(18.))
                                    .flex_shrink_0()
                                    .rounded(px(5.))
                                    .bg(card_bg)
                                    .border_1()
                                    .border_color(theme.border.alpha(0.6))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        Icon::new(gpui_kit::assets::IconName::Brain)
                                            .with_size(px(11.))
                                            .text_color(muted),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(typography.ui_size))
                                    .text_color(theme.foreground)
                                    .child(label),
                            )
                            .when_some(time_note, |this, note| {
                                this.child(
                                    div()
                                        .text_size(px(typography.caption_size))
                                        .text_color(muted.alpha(0.75))
                                        .child(note),
                                )
                            }),
                    );
                if think_mounted {
                    let est_h = estimate_text_block_height(&assistant.thinking, 18.0, 20.0, 480.0);
                    let clip = div()
                        .w_full()
                        .overflow_hidden()
                        .when(think_progress < 0.999, |el| {
                            el.max_h(px(est_h * think_progress))
                        })
                        .opacity(crate::motion::presence_opacity(think_progress))
                        .child(
                            div()
                                .w_full()
                                .border_t_1()
                                .border_color(theme.border.alpha(0.5))
                                .px(px(12.))
                                .py(px(10.))
                                .text_size(px(typography.small_size))
                                .line_height(relative(typography.prose_line_height))
                                .text_color(muted)
                                .when_some(thinking_translation, |this, translated| {
                                    this.child(
                                        v_flex()
                                            .gap(px(4.))
                                            .pb(px(8.))
                                            .mb(px(8.))
                                            .border_b_1()
                                            .border_color(theme.border.alpha(0.35))
                                            .child(
                                                div()
                                                    .text_size(px(typography.caption_size))
                                                    .text_color(theme.accent)
                                                    .child("译文"),
                                            )
                                            .child(
                                                div()
                                                    .text_color(theme.foreground.alpha(0.9))
                                                    .child(translated.to_string()),
                                            ),
                                    )
                                })
                                .child(assistant.thinking.clone()),
                        );
                    thinking = thinking.child(clip);
                }
                column = column.child(thinking);
            }
            let assistant_highlight =
                find.and_then(|overlay| overlay.highlight(index, FindField::AssistantText));
            if let Some(highlight) = assistant_highlight {
                let active = highlight.active.is_some();
                column = column.child(probe_dynamic(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .text_size(px(typography.caption_size))
                        .text_color(theme.warning)
                        .child(Icon::new(IconName::Search).with_size(px(11.)))
                        .child(if active {
                            format!("当前匹配 · {} 处", highlight.ranges.len())
                        } else {
                            format!("{} 处匹配", highlight.ranges.len())
                        }),
                    move || format!("wb-find-marker-{index}"),
                ));
                let tint = if active { 0.08 } else { 0.04 };
                let border = if active {
                    theme.warning
                } else {
                    theme.warning.alpha(0.35)
                };
                column = column
                    .pl_3()
                    .border_l_2()
                    .border_color(border)
                    .rounded(px(6.))
                    .bg(theme.warning.alpha(tint));
            }
            if !assistant.text.is_empty() {
                let segments = markdown_blocks::split_markdown_segments(
                    &assistant.text,
                    chat_settings.reply_cards,
                );
                let is_dark = theme.mode.is_dark();
                for (seg_idx, seg) in segments.into_iter().enumerate() {
                    match seg {
                        MarkdownSegment::Markdown(md_chunk) => {
                            let markdown_style = assistant_markdown_style(
                                palette,
                                is_dark,
                                typography,
                                code_block_wrap,
                            );
                            let code_caption_size = typography.caption_size;
                            let code_mono = typography.code_font_family.clone();
                            let clicks = link_clicks.clone();
                            let session = session_id.to_string();
                            let weak_code = weak.clone();
                            let code_phases = copy_phases.clone();
                            let code_session = session_id.to_string();
                            let code_palette = *palette;
                            column = column.child(
                                div()
                                    .w_full()
                                    .text_size(px(typography.thread_prose_size))
                                    .line_height(relative(typography.prose_line_height))
                                    .font_family(typography.prose_font_family.clone())
                                    .child(
                                        TextView::markdown(
                                            SharedString::from(format!(
                                                "wb-md-{}-{session_id}-{index}-{seg_idx}",
                                                weak.entity_id().as_u64()
                                            )),
                                            md_chunk,
                                        )
                                        .w_full()
                                        .style(markdown_style)
                                        .selectable(true)
                                        .code_block_actions(move |code_block, _window, _cx| {
                                            let code = code_block.code();
                                            let key = code_block
                                                .span
                                                .map(|span| span.start as u64)
                                                .unwrap_or_else(|| {
                                                    copy_action::stable_text_key(&code)
                                                });
                                            let target =
                                                CopyTarget::CodeBlock { block: index, key };
                                            let phase = code_phases
                                                .get(&target)
                                                .copied()
                                                .unwrap_or(CopyPhase::Idle);
                                            let weak_click = weak_code.clone();
                                            let session_click = code_session.clone();
                                            let code_click = code.clone();
                                            let button = copy_action::copy_button(
                                                CopyButtonSpec {
                                                    id: SharedString::from(format!(
                                                        "wb-code-copy-{index}-{seg_idx}-{key}"
                                                    )),
                                                    idle_label: "复制代码",
                                                    phase,
                                                    show_text: true,
                                                    show_idle_text: false,
                                                    enabled: copy_action::has_copyable_text(&code),
                                                    compact: true,
                                                    icon_size: px(13.),
                                                    palette: &code_palette,
                                                    reduce_motion,
                                                },
                                                move |_window, cx| {
                                                    let _ = weak_click.update(cx, |view, cx| {
                                                        view.apply_copy_target(
                                                            &session_click,
                                                            target,
                                                            Some(code_click.clone()),
                                                            cx,
                                                        );
                                                    });
                                                },
                                            );
                                            let mut actions =
                                                h_flex().items_center().gap(px(6.)).flex_shrink_0();
                                            if let Some(lang) =
                                                code_block.lang().filter(|lang| !lang.is_empty())
                                            {
                                                actions = actions.child(
                                                    div()
                                                        .font_family(code_mono.clone())
                                                        .text_size(px(code_caption_size))
                                                        .text_color(code_palette.muted)
                                                        .child(lang),
                                                );
                                            }
                                            actions.child(probe_dynamic(button, move || {
                                                format!("wb-code-copy-{index}")
                                            }))
                                        })
                                        .on_link_click(
                                            move |url, event, _, cx| {
                                                let primary = match event {
                                                    ClickEvent::Mouse(click) => {
                                                        click.up.button == MouseButton::Left
                                                    }
                                                    ClickEvent::Keyboard(_) => true,
                                                    ClickEvent::Touch(click) => !click.long_press,
                                                };
                                                if !primary {
                                                    return;
                                                }
                                                let url = url.to_string();
                                                let mut queue =
                                                    clicks.lock().unwrap_or_else(|poisoned| {
                                                        poisoned.into_inner()
                                                    });
                                                queue.push((session.clone(), url));
                                                cx.refresh_windows();
                                            },
                                        ),
                                    ),
                            );
                        }
                        MarkdownSegment::LongCode {
                            lang,
                            code,
                            line_count,
                            key,
                        } => {
                            let override_key = (session_id.to_string(), index, key);
                            let toggled = expanded_long_codes.contains(&override_key);
                            let expanded = chat_settings.code_block_expand ^ toggled;
                            let target = CopyTarget::CodeBlock { block: index, key };
                            let phase =
                                copy_phases.get(&target).copied().unwrap_or(CopyPhase::Idle);
                            column = column.child(render_long_code_card(
                                weak,
                                session_id,
                                index,
                                seg_idx,
                                key,
                                lang.as_deref(),
                                &code,
                                line_count,
                                expanded,
                                code_block_wrap,
                                phase,
                                palette,
                                reduce_motion,
                                typography,
                                theme,
                            ));
                        }
                        MarkdownSegment::ReplyCard(spec) => {
                            column =
                                column.child(render_reply_card(spec, typography, theme, is_dark));
                        }
                    }
                }
                if chat_settings.web_link_previews && !assistant.streaming {
                    let preview_cards: Vec<AnyElement> = link_preview::extract_public_urls(
                        &assistant.text,
                        link_preview::LINK_PREVIEW_MAX_PER_MESSAGE,
                    )
                    .into_iter()
                    .filter_map(|url| {
                        let preview = link_previews.get(&url)?.as_ref()?;
                        Some(render_link_preview_card(
                            preview,
                            session_id,
                            link_clicks,
                            typography,
                            theme,
                            is_dark,
                        ))
                    })
                    .collect();
                    if !preview_cards.is_empty() {
                        column = column.child(
                            v_flex()
                                .w_full()
                                .gap(px(6.))
                                .pt(px(2.))
                                .children(preview_cards),
                        );
                    }
                }
            }
            let usage_text = assistant.usage.as_ref().map(|usage| {
                let mut parts = vec![
                    format!("输入 {}", usage.input_tokens),
                    format!("输出 {}", usage.output_tokens),
                ];
                if usage.cache_read_tokens > 0 {
                    parts.push(format!("缓存读 {}", usage.cache_read_tokens));
                }
                if assistant.duration_ms > 0 {
                    parts.push(format!("{:.1}s", assistant.duration_ms as f64 / 1000.0));
                }
                parts.join(" · ")
            });
            let weak_fork = weak.clone();
            let target = CopyTarget::AssistantMessage { block: index };
            let phase = copy_phases.get(&target).copied().unwrap_or(CopyPhase::Idle);
            let weak_copy = weak.clone();
            let session_copy = session_id.to_string();
            // Kettu `message-actions.tsx`：28×28 纯图标幽灵方块（无文字），
            // 圆角 6px，间距 2px，悬停显示；已复制变绿色勾选。
            let copy_button = copy_action::copy_button(
                CopyButtonSpec {
                    id: SharedString::from(format!("wb-assistant-copy-{index}")),
                    idle_label: "复制回复",
                    phase,
                    show_text: false,
                    show_idle_text: false,
                    enabled: copy_action::has_copyable_text(&assistant.text),
                    compact: false,
                    icon_size: px(15.),
                    palette,
                    reduce_motion,
                },
                move |_window, cx| {
                    let _ = weak_copy.update(cx, |view, cx| {
                        view.apply_copy_target(&session_copy, target, None, cx);
                    });
                },
            );
            let fork_hover = theme.muted.alpha(0.14);
            let actions = h_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .items_center()
                .opacity(if phase == CopyPhase::Idle { 0. } else { 1. })
                .group_hover("wb-assistant-msg", |style| style.opacity(1.))
                .child(probe_dynamic(copy_button, move || {
                    format!("wb-assistant-copy-{index}")
                }))
                .child(probe_dynamic(
                    div()
                        .id(SharedString::from(format!("wb-fork-{index}")))
                        .size(px(28.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .text_color(muted)
                        .cursor_pointer()
                        .hover(move |style| style.bg(fork_hover).text_color(theme.foreground))
                        .on_click(move |_, _, cx: &mut App| {
                            let _ = weak_fork.update(cx, |view, cx| {
                                view.fork_session_at_block(index, cx);
                            });
                        })
                        .child(Icon::new(IconName::Split).with_size(px(15.))),
                    move || format!("wb-fork-{index}"),
                ));
            column = column.child(
                h_flex()
                    .w_full()
                    .min_h(px(28.))
                    .ml(px(-6.))
                    .gap_2()
                    .items_center()
                    .child(actions)
                    .when_some(usage_text, |this, text| {
                        this.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(typography.caption_size))
                                .text_color(muted.alpha(0.75))
                                .child(text),
                        )
                    }),
            );
            probe_dynamic(column, move || format!("wb-assistant-block-{index}")).into_any_element()
        }
        Block::Tool { view, expanded } => {
            let is_failed = view.status == "failed";
            let is_running = view.status != "completed" && !is_failed;
            let is_dark = theme.mode.is_dark();
            let show_card = tool_mounted || *expanded;
            let shadow_alpha = tool_progress * tool_progress * tool_progress;
            let weak_toggle = weak.clone();
            let tool_hover = theme.muted.alpha(if is_dark { 0.30 } else { 0.36 });
            let card_bg = if is_dark {
                theme.muted.alpha(0.22)
            } else {
                theme.background
            };
            // Kettu `.ks-thread .ui-tcc`（`chevron="before"`）：前导箭头旋转 0°→90°，
            // 18px 图标块 + 标题 + 内联 `· 0.7s`；展开态由 `tool_presence` 驱动
            // 卡片描边/阴影淡入与内容区透明位移过渡。
            let mut card = v_flex()
                .id(SharedString::from(format!("wb-tool-{}-{index}", view.id)))
                .mx(px(-10.))
                .rounded(px(10.))
                .when(show_card, |this| {
                    this.border_1()
                        .border_color(theme.border.alpha(0.65 * tool_progress))
                        .bg(card_bg.alpha(tool_progress))
                        .shadow(vec![
                            box_shadow(
                                px(0.),
                                px(1.),
                                px(3.),
                                px(0.),
                                gpui::black()
                                    .alpha((if is_dark { 0.25 } else { 0.05 }) * shadow_alpha),
                            ),
                            box_shadow(
                                px(0.),
                                px(0.),
                                px(1.),
                                px(0.),
                                gpui::black()
                                    .alpha((if is_dark { 0.18 } else { 0.04 }) * shadow_alpha),
                            ),
                        ])
                })
                .child(
                    h_flex()
                        .id(SharedString::from(format!("wb-tool-head-{index}")))
                        .w_full()
                        .min_h(px(30.))
                        .px(px(10.))
                        .py(px(4.))
                        .gap(px(8.))
                        .items_center()
                        .rounded(px(10.))
                        .cursor_pointer()
                        .when(!show_card, |this| {
                            this.hover(move |style| style.bg(tool_hover))
                        })
                        .child(
                            Icon::new(gpui_kit::assets::IconName::ChevronRight)
                                .with_size(px(12.))
                                .text_color(muted)
                                .rotate(percentage(0.25 * tool_progress)),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .size(px(18.))
                                .rounded(px(5.))
                                .bg(card_bg)
                                .border_1()
                                .border_color(theme.border.alpha(0.6))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(tool_icon(&view.kind))
                                        .with_size(px(11.))
                                        .text_color(muted),
                                ),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(typography.ui_size))
                                .text_color(theme.foreground)
                                .child(view.title.clone()),
                        )
                        .when_some(view.plugin_name.clone(), |element, plugin| {
                            // 对齐 Kettu 静默标签：无描边、中性灰底、弱化文字。
                            let chip_bg = theme.muted.alpha(if is_dark { 0.45 } else { 0.55 });
                            element.child(
                                h_flex()
                                    .flex_shrink_0()
                                    .gap_1()
                                    .items_center()
                                    .rounded(px(5.))
                                    .bg(chip_bg)
                                    .px(px(6.))
                                    .py(px(1.))
                                    .child(
                                        div()
                                            .font_family(mono.clone())
                                            .text_size(px(typography.caption_size))
                                            .text_color(muted)
                                            .child(format!("via {plugin}")),
                                    ),
                            )
                        })
                        .when_some(view.tool_name.clone(), |element, tool| {
                            element.child(
                                div()
                                    .flex_shrink_0()
                                    .max_w(px(160.))
                                    .truncate()
                                    .text_size(px(typography.caption_size))
                                    .font_family(mono.clone())
                                    .text_color(muted)
                                    .child(tool),
                            )
                        })
                        .when(is_failed, |element| {
                            element.child(
                                div()
                                    .flex_shrink_0()
                                    .h(px(18.))
                                    .px(px(6.))
                                    .rounded(px(5.))
                                    .bg(theme.danger.alpha(0.10))
                                    .text_size(px(typography.caption_size))
                                    .line_height(px(18.))
                                    .text_color(theme.danger)
                                    .child(match view.duration_ms {
                                        Some(ms) => format!("失败 · {:.1}s", ms as f64 / 1000.0),
                                        None => "失败".to_string(),
                                    }),
                            )
                        })
                        .when(is_running, |element| {
                            element.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(typography.caption_size))
                                    .text_color(theme.primary)
                                    .child("· 运行中…"),
                            )
                        })
                        .when(!is_failed && !is_running, |element| {
                            element.when_some(view.duration_ms, |el, ms| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(typography.caption_size))
                                        .text_color(muted.alpha(0.75))
                                        .child(format!("· {:.1}s", ms as f64 / 1000.0)),
                                )
                            })
                        })
                        .on_click(move |_, _, cx: &mut App| {
                            let _ = weak_toggle.update(cx, |view, cx| {
                                view.toggle_tool_at(index);
                                cx.notify();
                            });
                        }),
                );
            if tool_mounted {
                let section_copy = |key: &'static str,
                                    idle_label: &'static str,
                                    target: CopyTarget,
                                    enabled: bool|
                 -> AnyElement {
                    let phase = copy_phases.get(&target).copied().unwrap_or(CopyPhase::Idle);
                    let weak_copy = weak.clone();
                    let session_copy = session_id.to_string();
                    let id = format!("wb-tool-{key}-copy-{index}");
                    let button = copy_action::copy_button(
                        CopyButtonSpec {
                            id: SharedString::from(id.clone()),
                            idle_label,
                            phase,
                            show_text: true,
                            show_idle_text: true,
                            enabled,
                            compact: false,
                            icon_size: px(12.),
                            palette,
                            reduce_motion,
                        },
                        move |_window, cx| {
                            let _ = weak_copy.update(cx, |view, cx| {
                                view.apply_copy_target(&session_copy, target, None, cx);
                            });
                        },
                    );
                    probe_dynamic(button, move || id.clone()).into_any_element()
                };
                let mut details = v_flex()
                    .w_full()
                    .border_t_1()
                    .border_color(theme.border.alpha(0.5))
                    .px(px(12.))
                    .pt(px(8.))
                    .pb(px(10.))
                    .gap(px(8.));
                for path in &view.locations {
                    let weak_path = weak.clone();
                    let display = path.clone();
                    let target = path.clone();
                    details = details.child(
                        div()
                            .id(SharedString::from(format!(
                                "wb-tool-path-{index}-{display}"
                            )))
                            .w_full()
                            .truncate()
                            .text_size(px(typography.small_size))
                            .text_color(muted)
                            .cursor_pointer()
                            .hover(|style| style.underline())
                            .child(display)
                            .on_click(move |_, _, cx| {
                                let target = target.clone();
                                let _ = weak_path.update(cx, |view, cx| {
                                    let path = if Path::new(&target).is_absolute() {
                                        PathBuf::from(&target)
                                    } else if let Some(root) = view.workspace_cwd() {
                                        root.join(&target)
                                    } else {
                                        PathBuf::from(&target)
                                    };
                                    view.open_file_in_panel(path, cx);
                                });
                            }),
                    );
                }
                if let Some(input) = view.input.as_ref() {
                    let action = section_copy(
                        "input",
                        "复制入参",
                        CopyTarget::ToolInput { block: index },
                        copy_action::has_copyable_text(input),
                    );
                    details = details.child(preview_block(
                        "入参",
                        input,
                        &mono,
                        muted,
                        theme.muted,
                        Some(action),
                        typography,
                    ));
                }
                if let Some(output) = view.output.as_ref() {
                    let action = section_copy(
                        "output",
                        "复制输出",
                        CopyTarget::ToolOutput { block: index },
                        copy_action::has_copyable_text(output),
                    );
                    details = details.child(preview_block(
                        "输出",
                        output,
                        &mono,
                        muted,
                        theme.muted,
                        Some(action),
                        typography,
                    ));
                }
                if !view.content.is_empty() {
                    let action = section_copy(
                        "content",
                        "复制内容",
                        CopyTarget::ToolContent { block: index },
                        copy_action::has_copyable_text(&view.content),
                    );
                    details = details.child(preview_block(
                        "内容",
                        &view.content,
                        &mono,
                        muted,
                        theme.muted,
                        Some(action),
                        typography,
                    ));
                }
                for diff in &view.diffs {
                    details = details.child(render_diff(
                        diff,
                        &theme.danger,
                        &theme.success,
                        &muted,
                        &theme.primary,
                        &theme.foreground,
                        &mono,
                        typography,
                    ));
                }
                let est_h = estimate_tool_details_height(view);
                card = card.child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .when(tool_progress < 0.999, |el| {
                            el.max_h(px(est_h * tool_progress))
                        })
                        .opacity(crate::motion::presence_opacity(tool_progress))
                        .child(details),
                );
            }
            card.into_any_element()
        }
        Block::Delegation { id } => {
            render_delegation_card(weak, id, delegations.get(id), typography, cx)
        }
        Block::Notice { text } => {
            let is_dark = theme.mode.is_dark();
            h_flex()
                .w_full()
                .gap(px(8.))
                .items_start()
                .px(px(12.))
                .py(px(8.))
                .rounded(px(10.))
                .bg(theme.muted.alpha(if is_dark { 0.34 } else { 0.44 }))
                .border_1()
                .border_color(theme.border.alpha(0.48))
                .child(
                    Icon::new(gpui_kit::assets::IconName::Info)
                        .with_size(px(13.))
                        .mt(px(2.))
                        .flex_shrink_0()
                        .text_color(muted),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(typography.small_size))
                        .line_height(px(18.))
                        .text_color(muted)
                        .child(text.clone()),
                )
                .into_any_element()
        }
    };
    let role = match block {
        Block::User { .. } => Some(MessageRole::User),
        Block::Assistant(_) => Some(MessageRole::Assistant),
        _ => None,
    };
    match role {
        Some(role) => with_selection_role(element, weak, session_id, index, role),
        None => element,
    }
}

/// 给消息块挂上左键按下 / 拖动追踪：记录起点与经过的角色，供对话流容器在
/// 松开时确定选区来源（起点优先；同时跨用户与助手时标为中性「对话」）。
///
/// 真正的选区文本在对话流容器的 `on_mouse_up` 里统一读取，因此松开在消息
/// 之间的空隙或容器任意位置也能生成待引用条。
fn with_selection_role(
    element: AnyElement,
    weak: &WeakEntity<WorkbenchView>,
    session_id: &str,
    index: usize,
    role: MessageRole,
) -> AnyElement {
    let weak_down = weak.clone();
    let weak_move = weak.clone();
    let session_down = session_id.to_string();
    let session_move = session_id.to_string();
    div()
        .id(SharedString::from(format!(
            "wb-select-{}-{session_id}-{index}",
            weak.entity_id().as_u64()
        )))
        .w_full()
        .on_mouse_down(MouseButton::Left, move |event, _, cx| {
            let session = session_down.clone();
            let position = event.position;
            let _ = weak_down.update(cx, |view, _| {
                view.selection_press = Some(SelectionPress {
                    session_id: session,
                    role,
                    position,
                });
            });
        })
        .on_mouse_move(move |event, _, cx| {
            if event.pressed_button != Some(MouseButton::Left) {
                return;
            }
            let session = session_move.clone();
            let _ = weak_move.update(cx, |view, _| {
                view.note_selection_role(&session, role);
            });
        })
        .child(element)
        .into_any_element()
}

/// 把一段文本按查找命中切成 `StyledText` 的高亮 run（未命中部分保持原样式）。
fn highlighted_styled_text(
    text: &str,
    highlight: &find::FindHighlight,
    font_family: SharedString,
    color: Hsla,
    inactive_bg: Hsla,
    active_bg: Hsla,
) -> StyledText {
    let run_font = font(font_family);
    let runs: Vec<TextRun> = find::highlight_segments(text, &highlight.ranges, highlight.active)
        .into_iter()
        .map(|segment| TextRun {
            len: segment.text.len(),
            font: run_font.clone(),
            color,
            background_color: match segment.kind {
                Some(find::HighlightKind::Active) => Some(active_bg),
                Some(find::HighlightKind::Inactive) => Some(inactive_bg),
                None => None,
            },
            underline: None,
            strikethrough: None,
        })
        .collect();
    StyledText::new(text.to_string()).with_runs(runs)
}

/// 委派状态 → 语义色（卡片与子智能体栏共用）。
fn subagent_state_color(
    state: SubagentState,
    success: Hsla,
    danger: Hsla,
    warning: Hsla,
    primary: Hsla,
    muted: Hsla,
) -> Hsla {
    match state {
        SubagentState::Done => success,
        SubagentState::Failed => danger,
        SubagentState::Interrupted => warning,
        SubagentState::Running => primary,
        SubagentState::Queued | SubagentState::Cancelled => muted,
    }
}

/// 子智能体栏的一行：状态点 + 标题 / 提示词预览 + 状态标签，点击揭示子会话。
fn render_subagent_bar_row(
    weak: &WeakEntity<WorkbenchView>,
    row: &SubagentBarRow,
    typography: &Typography,
    cx: &mut Context<WorkbenchView>,
) -> AnyElement {
    let theme = cx.theme();
    let accent = subagent_state_color(
        row.state,
        theme.success,
        theme.danger,
        theme.warning,
        theme.primary,
        theme.muted_foreground,
    );
    let foreground = theme.foreground;
    let muted = theme.muted_foreground;
    let hover = theme.muted.alpha(0.45);
    let status_text = match row.message.as_deref() {
        Some(message) if message != row.status_label() => {
            format!("{} · {message}", row.status_label())
        }
        _ => row.status_label().to_string(),
    };
    let weak_row = weak.clone();
    let delegation_id = row.delegation_id.clone();
    let selector = format!("wb-subagent-row-{}", row.delegation_id);
    let row_id = selector.clone();
    let element = h_flex()
        .id(SharedString::from(selector.clone()))
        .w_full()
        .items_center()
        .gap_2()
        .rounded(px(6.))
        .px(px(4.))
        .py(px(3.))
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            let id = delegation_id.clone();
            let _ = weak_row.update(cx, |view, cx| view.reveal_delegation(&id, cx));
        })
        .child(
            div()
                .size(px(6.))
                .rounded(px(999.))
                .flex_shrink_0()
                .bg(accent),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(1.))
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .text_size(px(typography.small_size))
                        .text_color(foreground)
                        .child(row.title.clone()),
                )
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .text_size(px(typography.caption_size))
                        .text_color(muted)
                        .child(row.prompt_preview.clone()),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .rounded(px(999.))
                .bg(accent.alpha(0.12))
                .px(px(7.))
                .py(px(1.))
                .text_size(px(typography.caption_size))
                .text_color(accent)
                .child(status_text),
        );
    probe_dynamic(element, move || row_id.clone()).into_any_element()
}

/// 一张委派卡片：目标 Agent、状态、输入摘要与结果；运行中可停止。
///
/// 卡片本身不持有对话内容，完整记录在子会话里，点「打开」切过去看。
fn render_delegation_card(
    weak: &WeakEntity<WorkbenchView>,
    id: &str,
    card: Option<&DelegationCard>,
    typography: &Typography,
    cx: &mut Context<WorkbenchView>,
) -> AnyElement {
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let Some(card) = card else {
        return div().into_any_element();
    };
    let delegation = &card.delegation;
    let state = SubagentState::from_status(&delegation.status);
    let label = state.label();
    let color = subagent_state_color(
        state,
        theme.success,
        theme.danger,
        theme.warning,
        theme.primary,
        muted,
    );
    let agent_name = if delegation.agent_name.is_empty() {
        delegation.target_agent.clone()
    } else {
        delegation.agent_name.clone()
    };
    let running = state.active();

    let open = {
        let weak = weak.clone();
        let id = id.to_string();
        Button::new(SharedString::from(format!("wb-delegation-open-{id}")))
            .label("打开")
            .ghost()
            .small()
            .on_click(move |_, _, cx| {
                let _ = weak.update(cx, |view, cx| view.open_delegation(&id, cx));
            })
    };
    let stop = running.then(|| {
        let weak = weak.clone();
        let id = id.to_string();
        Button::new(SharedString::from(format!("wb-delegation-stop-{id}")))
            .label("停止")
            .ghost()
            .small()
            .on_click(move |_, _, cx| {
                let _ = weak.update(cx, |view, cx| view.cancel_delegation(&id, cx));
            })
    });

    let is_dark = theme.mode.is_dark();
    let card_bg: Hsla = if is_dark {
        gpui::rgb(0x1c1c1f).into()
    } else {
        theme.background
    };
    let card_border = theme.border.alpha(if is_dark { 0.55 } else { 0.62 });
    let mut body = v_flex()
        .w_full()
        .rounded(px(12.))
        .border_1()
        .border_color(card_border)
        .bg(card_bg)
        .shadow(if is_dark {
            vec![
                box_shadow(px(0.), px(2.), px(6.), px(0.), black().opacity(0.28)),
                box_shadow(px(0.), px(1.), px(2.), px(0.), black().opacity(0.20)),
            ]
        } else {
            vec![
                box_shadow(px(0.), px(2.), px(8.), px(0.), black().opacity(0.05)),
                box_shadow(px(0.), px(1.), px(2.), px(0.), black().opacity(0.04)),
            ]
        })
        .px(px(14.))
        .py(px(12.))
        .gap(px(6.))
        .child(
            h_flex()
                .w_full()
                .gap(px(8.))
                .items_center()
                .child(
                    Icon::new(gpui_kit::assets::IconName::Split)
                        .with_size(px(13.))
                        .text_color(muted),
                )
                .child(
                    div()
                        .text_size(px(typography.small_size))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("委派 · {agent_name}")),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(5.))
                        .child(div().size(px(6.)).rounded_full().bg(color))
                        .child(
                            div()
                                .text_size(px(typography.caption_size))
                                .text_color(muted)
                                .child(label),
                        ),
                )
                .child(div().flex_1())
                .child(open)
                .children(stop),
        )
        .child(
            div()
                .text_size(px(typography.small_size))
                .line_height(relative(1.4))
                .text_color(muted)
                .child(truncate_chars(&delegation.prompt, 160)),
        );
    if let Some(message) = delegation.message.as_ref().filter(|text| !text.is_empty()) {
        body = body.child(
            div()
                .text_size(px(typography.caption_size))
                .text_color(muted)
                .child(message.clone()),
        );
    }
    if let Some(summary) = delegation
        .result_summary
        .as_ref()
        .filter(|text| !text.is_empty())
    {
        body = body.child(
            div()
                .w_full()
                .max_h(px(64.))
                .overflow_hidden()
                .text_size(px(typography.small_size))
                .line_height(relative(1.4))
                .text_color(theme.foreground)
                .child(truncate_chars(summary, 320)),
        );
    }
    if let Some(error) = delegation.error.as_ref().filter(|text| !text.is_empty()) {
        body = body.child(
            div()
                .text_size(px(typography.small_size))
                .text_color(theme.danger)
                .child(truncate_chars(error, 200)),
        );
    }
    body.into_any_element()
}

/// 按字符截断（中文按 1 个字符算），过长补省略号。
/// 光标前文本里的斜杠命令触发：`/query`，返回查询串与 `/` 的字节下标。
fn slash_trigger(text_before_cursor: &str) -> Option<(String, usize)> {
    detect_mention(text_before_cursor)
        .filter(|trigger| trigger.trigger == "/")
        .map(|trigger| (trigger.query, trigger.start))
}

/// 按输入查询过滤 Agent 自报的斜杠命令：前缀优先，无前缀命中再退到包含。
fn command_matches(commands: &[CommandView], query: &str) -> Vec<CommandView> {
    let query = query.to_ascii_lowercase();
    let mut matches = commands
        .iter()
        .filter(|command| command.name.to_ascii_lowercase().starts_with(&query))
        .cloned()
        .collect::<Vec<_>>();
    if matches.is_empty() && !query.is_empty() {
        matches = commands
            .iter()
            .filter(|command| command.name.to_ascii_lowercase().contains(&query))
            .cloned()
            .collect();
    }
    matches.truncate(8);
    matches
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

/// 工具类别 → 图标（`agents_acp::ToolKind::as_str` 的稳定值）。
/// 有界地列出工作区文件：优先 `git ls-files`，非 git 目录做浅扫描。
fn scan_workspace_files(root: &Path) -> Vec<MentionFile> {
    let mut files = Vec::new();
    if let Ok(output) = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .arg("ls-files")
        .arg("-z")
        .output()
    {
        if output.status.success() {
            for raw in output.stdout.split(|byte| *byte == 0) {
                if raw.is_empty() {
                    continue;
                }
                let Ok(relative) = std::str::from_utf8(raw) else {
                    continue;
                };
                let absolute = root.join(relative);
                files.push(MentionFile {
                    relative: relative.replace('\\', "/"),
                    mime: mime_for(&absolute),
                    absolute,
                });
                if files.len() >= 4000 {
                    break;
                }
            }
            files.sort_by(|left, right| left.relative.cmp(&right.relative));
            return files;
        }
    }
    fn walk(root: &Path, dir: &Path, depth: usize, files: &mut Vec<MentionFile>) {
        if depth > 4 || files.len() >= 2000 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            if files.len() >= 2000 {
                return;
            }
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.')
                || matches!(
                    name.as_ref(),
                    "node_modules" | "target" | "dist" | "build" | ".venv"
                )
            {
                continue;
            }
            if path.is_dir() {
                walk(root, &path, depth + 1, files);
            } else if let Ok(relative) = path.strip_prefix(root) {
                files.push(MentionFile {
                    relative: relative.to_string_lossy().replace('\\', "/"),
                    mime: mime_for(&path),
                    absolute: path,
                });
            }
        }
    }
    walk(root, root, 0, &mut files);
    files.sort_by(|left, right| left.relative.cmp(&right.relative));
    files
}

fn mime_for(path: &Path) -> Option<String> {
    let extension = path.extension()?.to_string_lossy().to_ascii_lowercase();
    let mime = match extension.as_str() {
        "rs" => "text/x-rust",
        "md" | "markdown" => "text/markdown",
        "json" => "application/json",
        "toml" => "application/toml",
        "yaml" | "yml" => "application/yaml",
        "js" | "mjs" | "cjs" => "text/javascript",
        "ts" | "tsx" => "text/typescript",
        "jsx" => "text/jsx",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        _ => return None,
    };
    Some(mime.to_string())
}

fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for byte in path.to_string_lossy().bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~') {
            uri.push(byte as char);
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

fn format_token_compact(total: u64) -> String {
    if total >= 100_000_000 {
        format!("{:.1}亿", total as f64 / 100_000_000.0)
    } else if total >= 10_000 {
        format!("{:.1}万", total as f64 / 10_000.0)
    } else if total >= 1_000 {
        format!("{:.1}k", total as f64 / 1_000.0)
    } else {
        total.to_string()
    }
}

fn estimate_text_block_height(text: &str, pad_y: f32, line_h: f32, max_h: f32) -> f32 {
    let lines = text
        .lines()
        .map(|l| (l.chars().count() / 64).max(1))
        .sum::<usize>()
        .max(1);
    (pad_y + lines as f32 * line_h).clamp(44.0, max_h)
}

fn estimate_tool_details_height(view: &melody_engine::ToolCallView) -> f32 {
    let mut h = 24.0;
    h += view.locations.len() as f32 * 22.0;
    if let Some(input) = view.input.as_deref() {
        h += 28.0 + input.lines().count().min(TOOL_PREVIEW_LINES) as f32 * 18.0;
    }
    if let Some(output) = view.output.as_deref() {
        h += 28.0 + output.lines().count().min(TOOL_PREVIEW_LINES) as f32 * 18.0;
    }
    if !view.content.is_empty() {
        h += 28.0 + view.content.lines().count().min(TOOL_PREVIEW_LINES) as f32 * 18.0;
    }
    for diff in &view.diffs {
        let lines = diff.old.lines().count() + diff.new.lines().count();
        h += 32.0 + lines.min(TOOL_PREVIEW_LINES * 2) as f32 * 18.0;
    }
    h.clamp(48.0, 560.0)
}

fn tool_icon(kind: &str) -> gpui_kit::assets::IconName {
    use gpui_kit::assets::IconName;
    match kind {
        "execute" => IconName::Terminal,
        "edit" | "delete" | "move" => IconName::Pencil,
        "search" => IconName::Search,
        "fetch" => IconName::Globe,
        "read" => IconName::FileText,
        "think" => IconName::Brain,
        _ => IconName::Wrench,
    }
}

/// 单侧预览块：标题（可带复制按钮）+ 等宽正文，超过 [`TOOL_PREVIEW_LINES`] 行只留前几行。
fn preview_block(
    label: &str,
    text: &str,
    mono: &SharedString,
    muted: Hsla,
    surface: Hsla,
    action: Option<AnyElement>,
    typography: &Typography,
) -> AnyElement {
    let lines: Vec<&str> = text.lines().collect();
    let shown = lines.len().min(TOOL_PREVIEW_LINES);
    let mut body = String::new();
    for line in lines.iter().take(shown) {
        body.push_str(line);
        body.push('\n');
    }
    if lines.len() > shown {
        body.push_str(&format!("…（还有 {} 行）", lines.len() - shown));
    }
    v_flex()
        .w_full()
        .gap_1()
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_size(px(typography.caption_size))
                        .text_color(muted)
                        .child(label.to_string()),
                )
                .when_some(action, |header, action| header.child(action)),
        )
        .child(
            div()
                .w_full()
                .rounded(px(7.))
                .border_1()
                .border_color(surface.alpha(0.8))
                .bg(surface.alpha(0.32))
                .px(px(10.))
                .py(px(7.))
                .text_size(px(typography.code_size))
                .line_height(relative(typography.code_line_height))
                .font_family(mono.clone())
                .child(body.trim_end().to_string()),
        )
        .into_any_element()
}

/// 审批卡上的风险徽标：图标 + 中文标签，按等级着色。
fn approval_badge(
    label: impl Into<SharedString>,
    icon: Option<IconName>,
    color: Hsla,
) -> AnyElement {
    let label: SharedString = label.into();
    let mut badge = h_flex()
        .items_center()
        .gap(px(4.))
        .rounded(px(6.))
        .bg(color.alpha(0.12))
        .border_1()
        .border_color(color.alpha(0.24))
        .px(px(6.))
        .py(px(1.))
        .text_size(px(crate::theme_bridge::CAPTION_FONT_SIZE))
        .text_color(color);
    if let Some(icon) = icon {
        badge = badge.child(Icon::new(icon).with_size(px(10.)).text_color(color));
    }
    badge.child(label).into_any_element()
}

/// 审批卡的 diff 预览：解析统一 diff 的增删 / 上下文行，按行类型着色并显示增删统计。
#[allow(clippy::too_many_arguments)]
fn render_diff(
    diff: &melody_engine::ToolDiff,
    danger: &Hsla,
    success: &Hsla,
    muted: &Hsla,
    accent: &Hsla,
    foreground: &Hsla,
    mono: &SharedString,
    typography: &Typography,
) -> AnyElement {
    let parsed = approval::parse_diff_cached(&diff.old, &diff.new);
    let mut header = h_flex().w_full().gap_1().items_center().child(
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_size(px(typography.caption_size))
            .text_color(*muted)
            .child(diff.path.clone()),
    );
    if parsed.stats.has_changes() {
        header = header
            .child(
                div()
                    .text_size(px(typography.caption_size))
                    .text_color(*success)
                    .child(format!("+{}", parsed.stats.additions)),
            )
            .child(
                div()
                    .text_size(px(typography.caption_size))
                    .text_color(*danger)
                    .child(format!("−{}", parsed.stats.deletions)),
            );
    }

    let mut rows: Vec<AnyElement> =
        Vec::with_capacity(parsed.lines.len().min(TOOL_PREVIEW_LINES * 2) + 2);
    rows.push(header.into_any_element());
    let mut clipped = 0;
    for line in &parsed.lines {
        if rows.len() > TOOL_PREVIEW_LINES * 2 {
            clipped += 1;
            continue;
        }
        let (color, background) = match line.kind {
            approval::DiffLineKind::Added => (*success, Some(success.alpha(0.12))),
            approval::DiffLineKind::Removed => (*danger, Some(danger.alpha(0.12))),
            approval::DiffLineKind::Hunk => (*accent, None),
            approval::DiffLineKind::Header | approval::DiffLineKind::Meta => (*muted, None),
            approval::DiffLineKind::Context => (*foreground, None),
        };
        let mut row = h_flex()
            .w_full()
            .rounded(px(2.))
            .px(px(2.))
            .text_size(px(typography.code_size))
            .line_height(relative(typography.code_line_height))
            .font_family(mono.clone())
            .text_color(color.alpha(0.95));
        if let Some(background) = background {
            row = row.bg(background);
        }
        rows.push(row.child(line.display_text()).into_any_element());
    }
    if clipped > 0 {
        rows.push(
            div()
                .text_size(px(typography.caption_size))
                .text_color(*muted)
                .child(format!("…（还有 {clipped} 行）"))
                .into_any_element(),
        );
    }
    probe(
        v_flex()
            .w_full()
            .rounded(px(5.))
            .bg(muted.alpha(0.14))
            .px_2()
            .py_1()
            .gap(px(1.))
            .children(rows),
        "wb-perm-diff",
    )
    .into_any_element()
}

/// 一个会话的模型 / 模式 / 思考强度候选。
#[derive(Clone, Default)]
pub(super) struct SessionOptions {
    pub(super) models: Vec<SessionChoice>,
    pub(super) modes: Vec<SessionChoice>,
    pub(super) efforts: Vec<SessionChoice>,
    /// Agent 正在使用的模式 / 思考强度：用户没选时按钮上显示它。
    pub(super) current_mode: Option<String>,
    pub(super) current_effort: Option<String>,
}

/// 选择器同步的是哪一种会话选项（决定回写给引擎的 `OptionChange` 落到哪个槽）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum OptionKind {
    Model,
    Mode,
    Effort,
}

/// Kettu `FULL_ACCESS_MODES`：这些模式从不询问，按钮与菜单项用警示红。
const FULL_ACCESS_MODES: [&str; 7] = [
    "bypassPermissions",
    "agent-full-access",
    "danger-full-access",
    "dangerously-skip-permissions",
    "yolo",
    "full-access",
    "bypass_permissions",
];

/// 模式外观分类（对齐 Kettu `src/renderer/src/features/session/composer/modes.ts`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ModeLook {
    Asks,
    Edits,
    Plan,
    Auto,
    Full,
}

/// 按模式 id 判定外观分类；未知模式按保守的 `Asks` 处理。
pub(super) fn mode_look(id: Option<&str>) -> ModeLook {
    let Some(id) = id else {
        return ModeLook::Asks;
    };
    if is_full_access_look(id) {
        return ModeLook::Full;
    }
    match id {
        "workspace-write" | "acceptEdits" | "accept-edits" | "build" => ModeLook::Edits,
        "plan" => ModeLook::Plan,
        "auto" | "agent" => ModeLook::Auto,
        _ => ModeLook::Asks,
    }
}

/// 模式外观分类 → 图标（对齐 Kettu `MODE_GLYPH`）。
pub(super) fn mode_look_icon(look: ModeLook) -> IconName {
    match look {
        ModeLook::Asks => IconName::Shield,
        ModeLook::Edits => IconName::Pencil,
        ModeLook::Plan => IconName::Eye,
        ModeLook::Auto => IconName::ShieldCheck,
        ModeLook::Full => IconName::TriangleAlert,
    }
}

/// 模式是否属于「完全访问」的警示外观（Kettu `modeLook === 'full'`）。
///
/// `danger-full-access-ask` 仍会询问，但同样放开沙箱，Kettu 也给它警示红。
pub(super) fn is_full_access_look(value: &str) -> bool {
    FULL_ACCESS_MODES.contains(&value) || value == "danger-full-access-ask"
}

/// 已知模式 id → Kettu 风格中文展示名；未知名返回 `None`，由调用方保留原名。
///
/// 仅用于展示：真正保存、下发与比较的仍是原始 id。
pub(super) fn known_mode_name(id: &str) -> Option<&'static str> {
    match id {
        "full-access"
        | "danger-full-access"
        | "bypassPermissions"
        | "bypass_permissions"
        | "agent-full-access"
        | "dangerously-skip-permissions"
        | "yolo" => Some("完全访问"),
        "danger-full-access-ask" => Some("完全访问（按需审批）"),
        "ask" => Some("询问"),
        "default" => Some("默认"),
        "auto" => Some("自动"),
        "acceptEdits" | "accept-edits" => Some("自动接受编辑"),
        "plan" => Some("规划"),
        "read-only" => Some("只读"),
        "workspace-write" => Some("工作区访问"),
        "agent" => Some("自动审查"),
        _ => None,
    }
}

/// 模式候选项的展示名：已知 id 优先用中文映射，否则保留 Agent 自报名字，再退回 id。
pub(super) fn mode_option_label(choice: &SessionChoice) -> String {
    if let Some(label) = known_mode_name(&choice.id) {
        return label.to_string();
    }
    if !choice.name.trim().is_empty() {
        return choice.name.clone();
    }
    choice.id.clone()
}

/// 当前模式按钮上的展示名：已知 id 映射中文，未知 id 用候选项名字，再退回 id。
pub(super) fn mode_choice_label(
    choices: &[SessionChoice],
    current: Option<&str>,
    fallback: &str,
) -> String {
    match current {
        None => fallback.to_string(),
        Some(id) => {
            if let Some(label) = known_mode_name(id) {
                return label.to_string();
            }
            choices
                .iter()
                .find(|choice| choice.id == id)
                .map(mode_option_label)
                .unwrap_or_else(|| id.to_string())
        }
    }
}

/// Shift+Tab 切到的下一个模式：按 Agent 顺序循环，跳过完全访问模式
/// （当前就在完全访问时保留它，下一步会离开它）。只有一个可选模式时不切。
pub(super) fn next_mode(choices: &[SessionChoice], current: Option<&str>) -> Option<String> {
    let enabled: Vec<&SessionChoice> = choices
        .iter()
        .filter(|choice| !is_full_access_look(&choice.id) || Some(choice.id.as_str()) == current)
        .collect();
    if enabled.len() <= 1 {
        return None;
    }
    let at = current
        .and_then(|value| enabled.iter().position(|choice| choice.id == value))
        .map(|index| index as isize)
        .unwrap_or(-1);
    let next_index = (at + 1).rem_euclid(enabled.len() as isize) as usize;
    let next = enabled.get(next_index)?.id.clone();
    (Some(next.as_str()) != current).then_some(next)
}

/// 模型菜单内嵌的思考强度分段选择器数据源（对齐 Kettu `ModelPicker`）。
pub(super) struct ModelEffortSpec {
    /// Agent 自报的思考强度候选。
    pub(super) choices: Vec<SessionChoice>,
    /// 当前生效的思考强度 id（显式选择 > 会话自报 > 探测值）。
    pub(super) current: Option<String>,
}

/// 拆分后的模型触发器文案（对齐 Kettu `kmp-prov` + `ui-mdpc__name` + `ui-mdpc__detail`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ModelTriggerParts<'a> {
    pub(super) provider: Option<&'a str>,
    pub(super) name: &'a str,
    pub(super) detail: Option<&'a str>,
}

/// 把模型展示名拆成「弱化 provider 前缀 + 模型名 + 弱化尾注」。
///
/// 常见格式：
/// - `"magpie / DeepSeek V4.1 Flash · OpenCode Go"` → `("magpie", "DeepSeek V4.1 Flash", "OpenCode Go")`
/// - `"magpie/opencode-go/deepseek-v4.1-flash"` → `("magpie", "opencode-go/deepseek-v4.1-flash", None)`
/// - `id = Some("magpie/deepseek-flash"), label = "DeepSeek Flash"` → `("magpie", "DeepSeek Flash", None)`
pub(super) fn split_model_trigger_parts<'a>(
    id: Option<&'a str>,
    label: &'a str,
) -> ModelTriggerParts<'a> {
    let trimmed = label.trim();
    let (mut provider, rest) = if let Some((left, right)) = trimmed.split_once(" / ") {
        let left = left.trim();
        let right = right.trim();
        if !left.is_empty() && !right.is_empty() {
            (Some(left), right)
        } else {
            (None, trimmed)
        }
    } else if let Some((left, right)) = trimmed.split_once('/') {
        let left = left.trim();
        let right = right.trim();
        if !left.is_empty()
            && !right.is_empty()
            && !left.contains(char::is_whitespace)
            && !right.contains(char::is_whitespace)
        {
            (Some(left), right)
        } else {
            (None, trimmed)
        }
    } else {
        (None, trimmed)
    };

    if provider.is_none() {
        if let Some(raw_id) = id {
            if let Some((left, right)) = raw_id.trim().split_once('/') {
                let left = left.trim();
                let right = right.trim();
                if !left.is_empty() && !right.is_empty() && !left.contains(char::is_whitespace) {
                    provider = Some(left);
                }
            }
        }
    }

    let (name, detail) = if let Some((left, right)) = rest.rsplit_once(" · ") {
        let left = left.trim();
        let right = right.trim();
        if !left.is_empty() && !right.is_empty() {
            (left, Some(right))
        } else {
            (rest, None)
        }
    } else {
        (rest, None)
    };

    ModelTriggerParts {
        provider,
        name,
        detail,
    }
}

/// 选择器胶囊的数据源与状态。
pub(super) struct ChoiceMenuSpec {
    /// 按钮上显示的文字（当前选中项的可读名，未选时是「默认模型 / 默认模式」）。
    pub(super) label: String,
    /// Agent 自报的候选。
    pub(super) choices: Vec<SessionChoice>,
    /// 当前设置里的选择（id）。
    pub(super) current: Option<String>,
    /// 需要同步切换的会话（没有会话时只落设置）。
    pub(super) session_id: Option<String>,
    /// 该 Agent 正在探测：下拉里如实说「正在加载」。
    pub(super) loading: bool,
    /// 探测失败原因：下拉里说清为什么没有可选项。
    pub(super) note: Option<String>,
    /// 当前模式是完全访问：按钮与对应菜单项用警示红（Kettu `tone: 'alert'`）。
    pub(super) alert: bool,
    /// 触发按钮前置语义图标（模式菜单按 `mode_look` 给盾牌 / 铅笔 / 眼睛 / 自动 / 告警图标）。
    pub(super) icon: Option<IconName>,
}

/// 当前选中的可读名：选中的 id 不在候选里（Agent 换过模型表）时退回 id。
/// 用户显式选择 > 会话自报的当前值 > 探测时的当前值。
pub(super) fn choice_current<'a>(
    explicit: Option<&'a str>,
    session: Option<&'a str>,
    probed: Option<&'a str>,
) -> Option<&'a str> {
    explicit.or(session).or(probed)
}

pub(super) fn choice_label(
    choices: &[SessionChoice],
    current: Option<&str>,
    fallback: &str,
) -> String {
    match current {
        None => fallback.to_string(),
        Some(id) => choices
            .iter()
            .find(|choice| choice.id == id)
            .map(|choice| choice.name.clone())
            .unwrap_or_else(|| id.to_string()),
    }
}

/// Agent 下拉里的状态后缀：一眼看出能不能直接聊。
/// 设置里的自定义 Agent → 引擎预设；非法项直接跳过（设置页已经拦过一遍）。
fn agent_presets(settings: &AgentSettings) -> Vec<melody_engine::AgentPreset> {
    settings
        .custom
        .iter()
        .filter_map(|agent| {
            CustomAgentSpec {
                id: agent.id.clone(),
                name: agent.name.clone(),
                description: agent.description.clone(),
                command: agent.command.clone(),
                args: agent.args.clone(),
                env: agent.env.clone(),
                distribution: None,
                website: String::new(),
                docs_url: String::new(),
            }
            .into_preset()
            .ok()
        })
        .collect()
}

/// 设置里的 MCP 服务器 → ACP `mcpServers` 条目；只转换启用的条目。
fn mcp_server_configs(servers: &[McpServerSettings]) -> Vec<McpServerConfig> {
    servers
        .iter()
        .filter(|server| server.enabled)
        .filter_map(|server| match server.transport {
            McpServerTransport::Stdio => {
                let command = server.command.trim();
                if command.is_empty() {
                    return None;
                }
                let mut config =
                    McpServerConfig::new(server.name.clone(), command, server.args.clone());
                for (name, value) in &server.env {
                    config = config.with_env(name.clone(), value.clone());
                }
                Some(config)
            }
            McpServerTransport::Http => {
                McpServerConfig::remote(server.name.clone(), McpTransport::Http, server.url.clone())
            }
            McpServerTransport::Sse => {
                McpServerConfig::remote(server.name.clone(), McpTransport::Sse, server.url.clone())
            }
        })
        .collect()
}

fn agent_menu_label(agent: &AgentSummary, probe_error: Option<&str>) -> String {
    if !agent.installed {
        return format!("{}（未安装）", agent.name);
    }
    // 装好了但真起不来（缺登录、缺配置）：别再标「就绪」骗用户去等。
    if let Some(error) = probe_error {
        let reason = menu_note(error);
        return format!("{} · 启动失败：{reason}", agent.name);
    }
    match agent.acp {
        AgentAcpState::Ready => format!("{} · 就绪", agent.name),
        AgentAcpState::Unavailable => format!("{} · ACP 不可用", agent.name),
        AgentAcpState::Unknown => format!("{} · 待探测", agent.name),
    }
}

/// 菜单里的一行说明：只留第一行、限长，避免撑爆下拉宽度。
pub(super) fn menu_note(note: &str) -> String {
    let line = note.lines().next().unwrap_or(note).trim();
    let mut text: String = line.chars().take(140).collect();
    if text.chars().count() < line.chars().count() {
        text.push('…');
    }
    text
}

/// 下拉浮层的高度上限：不超过视口一半，也不超过 [`MENU_HEIGHT_MAX`]。
///
/// 浮层都锚在 Composer 按钮上方，而 Composer 贴着窗口底边，所以半屏是能给
/// 出的空间；窗口很矮时继续缩，至少留 [`MENU_HEIGHT_MIN`] 能看几行。
pub(super) fn menu_max_height(window: &Window) -> Pixels {
    (window.viewport_size().height * 0.5)
        .min(px(MENU_HEIGHT_MAX))
        .max(px(MENU_HEIGHT_MIN))
}

/// 按名称 / ID 大小写不敏感子串过滤候选；空查询原样返回全部。
pub(super) fn filter_choices<'a>(
    choices: &'a [SessionChoice],
    query: &str,
) -> Vec<&'a SessionChoice> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return choices.iter().collect();
    }
    choices
        .iter()
        .filter(|choice| {
            choice.name.to_lowercase().contains(&needle)
                || choice.id.to_lowercase().contains(&needle)
        })
        .collect()
}

/// 虚拟化模型列表中每一行的固定高度（px）。
const MODEL_ROW_HEIGHT: f32 = 30.0;

enum ModelListEntry {
    Default {
        checked: bool,
    },
    Note(String),
    Choice {
        choice: SessionChoice,
        checked: bool,
        brand_id: Option<&'static str>,
    },
}

struct ModelMenuCache {
    key: u64,
    entries: Rc<Vec<ModelListEntry>>,
}

fn model_menu_cache_key(
    models: &[SessionChoice],
    query: &str,
    current: Option<&str>,
    loading: bool,
    note: Option<&str>,
) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    models.len().hash(&mut hasher);
    for choice in models {
        choice.id.hash(&mut hasher);
        choice.name.hash(&mut hasher);
    }
    query.hash(&mut hasher);
    current.hash(&mut hasher);
    loading.hash(&mut hasher);
    note.hash(&mut hasher);
    hasher.finish()
}

fn build_model_menu_entries(
    models: &[SessionChoice],
    query: &str,
    current: Option<&str>,
    loading: bool,
    note: Option<&str>,
) -> Vec<ModelListEntry> {
    let filtered = filter_choices(models, query);
    let mut entries = Vec::with_capacity(filtered.len() + 2);
    if query.trim().is_empty() {
        entries.push(ModelListEntry::Default {
            checked: current.is_none(),
        });
    }
    if loading {
        entries.push(ModelListEntry::Note("正在加载模型列表…".to_string()));
    } else if models.is_empty() {
        let text = note
            .map(menu_note)
            .unwrap_or_else(|| "该 Agent 使用默认配置，未暴露切换项".to_string());
        entries.push(ModelListEntry::Note(text));
    } else if filtered.is_empty() {
        entries.push(ModelListEntry::Note("没有匹配的模型".to_string()));
    }
    for choice in filtered {
        let checked = current == Some(choice.id.as_str());
        let brand_id = agent_icon::model_brand_id(Some(&choice.id), &choice.name);
        entries.push(ModelListEntry::Choice {
            choice: choice.clone(),
            checked,
            brand_id,
        });
    }
    entries
}

/// 模型浮层里的一行：左勾选、名称、灰色 ID。
#[derive(Clone, Copy)]
pub(super) struct ModelRowPalette {
    pub(super) hover: Hsla,
    pub(super) accent: Hsla,
    pub(super) primary: Hsla,
    pub(super) muted: Hsla,
}

pub(super) fn model_row(
    id: impl Into<ElementId>,
    label: &str,
    meta: Option<&str>,
    icon: Option<AnyElement>,
    checked: bool,
    palette: ModelRowPalette,
) -> Stateful<Div> {
    let ModelRowPalette {
        hover,
        accent,
        primary,
        muted,
    } = palette;
    h_flex()
        .id(id)
        .w_full()
        .gap_2()
        .items_center()
        .rounded(px(7.))
        .px(px(8.))
        .py(px(5.))
        .cursor_pointer()
        .hover(move |this| this.bg(hover))
        .when(checked, |this| this.bg(accent))
        .child(div().w(px(14.)).flex_shrink_0().when(checked, |this| {
            this.child(
                Icon::new(gpui_kit::assets::IconName::Check)
                    .size_3()
                    .text_color(primary),
            )
        }))
        .when_some(icon, |this, icon| {
            this.child(
                div()
                    .w(px(14.))
                    .h(px(14.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon),
            )
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(13.))
                .truncate()
                .child(label.to_string()),
        )
        .when_some(meta, |this, meta| {
            this.child(
                div()
                    .text_size(px(11.))
                    .text_color(muted)
                    .child(meta.to_string()),
            )
        })
}

/// 浮层里只有一行说明时的占位行。
pub(super) fn menu_note_row(text: &str, muted: Hsla) -> AnyElement {
    div()
        .px(px(8.))
        .py(px(6.))
        .text_size(px(12.))
        .text_color(muted)
        .child(text.to_string())
        .into_any_element()
}

/// Composer 与首页浮层共用的一组语义色。
///
/// 浮层、胶囊和段控都从同一份主题取色；打包传引用，省得每个助手摊开一长串颜色参数。
#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub(super) border: Hsla,
    pub(super) surface: Hsla,
    pub(super) muted: Hsla,
    pub(super) foreground: Hsla,
    pub(super) panel: Hsla,
    pub(super) accent: Hsla,
    pub(super) subtitle: Hsla,
    pub(super) hover: Hsla,
    pub(super) primary: Hsla,
    pub(super) primary_foreground: Hsla,
}

impl Palette {
    /// 从当前主题取一份；`hover` / `subtitle` 是 `surface` / `muted` 的派生透明度。
    pub(super) fn from_app(cx: &App) -> Self {
        let theme = cx.theme();
        let surface = theme.muted;
        let muted = theme.muted_foreground;
        Self {
            border: theme.border,
            surface,
            muted,
            foreground: theme.foreground,
            panel: theme.background,
            accent: theme.primary,
            subtitle: muted.alpha(0.72),
            hover: surface.alpha(0.45),
            primary: theme.primary,
            primary_foreground: theme.primary_foreground,
        }
    }
}

impl WorkbenchView {
    /// 已附加文件 / 图片芯片：首页与贴底 Composer 共用。
    pub(super) fn render_attachment_chips(
        &self,
        weak: &WeakEntity<Self>,
        border: Hsla,
        hover: Hsla,
        subtitle: Hsla,
    ) -> Option<AnyElement> {
        if self.attached_files.is_empty() && self.attached_images.is_empty() {
            return None;
        }

        let mut chips = Vec::with_capacity(self.attached_files.len() + self.attached_images.len());
        for (index, file) in self.attached_files.iter().enumerate() {
            let weak = weak.clone();
            let key = file.relative.clone();
            let chip = h_flex()
                .gap(px(5.))
                .h(px(24.))
                .items_center()
                .rounded(px(7.))
                .border_1()
                .border_color(border.alpha(0.45))
                .bg(hover)
                .pl(px(7.))
                .pr(px(3.))
                .child(
                    Icon::new(gpui_kit::assets::IconName::Paperclip)
                        .with_size(px(11.))
                        .text_color(subtitle),
                )
                .child(
                    div()
                        .text_size(px(SMALL_FONT_SIZE))
                        .line_height(px(SMALL_LINE_HEIGHT))
                        .text_color(subtitle)
                        .child(format!("@{}", file.relative)),
                )
                .child(
                    Button::new(format!("wb-attach-remove-{index}"))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(gpui_kit::assets::IconName::X).with_size(px(10.)))
                        .on_click(move |_, _, cx| {
                            let _ = weak.update(cx, |view, cx| {
                                view.attached_files.remove(index);
                                cx.notify();
                            });
                        }),
                )
                .with_animation(
                    SharedString::from(format!("wb-attach-file-enter-{key}")),
                    Animation::new(crate::motion::DURATION_STANDARD)
                        .with_easing(crate::motion::ease_out_quint),
                    |this, delta| this.opacity(delta).relative().top(px(3.0 * (1.0 - delta))),
                );
            chips.push(chip.into_any_element());
        }
        for (index, image) in self.attached_images.iter().enumerate() {
            let weak = weak.clone();
            let key = image.name.clone();
            let chip = h_flex()
                .gap(px(5.))
                .h(px(24.))
                .items_center()
                .rounded(px(7.))
                .border_1()
                .border_color(border.alpha(0.45))
                .bg(hover)
                .pl(px(7.))
                .pr(px(3.))
                .child(
                    Icon::new(gpui_kit::assets::IconName::Image)
                        .with_size(px(12.))
                        .text_color(subtitle),
                )
                .child(
                    div()
                        .text_size(px(SMALL_FONT_SIZE))
                        .line_height(px(SMALL_LINE_HEIGHT))
                        .text_color(subtitle)
                        .child(image.name.clone()),
                )
                .child(
                    Button::new(format!("wb-attach-image-remove-{index}"))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(gpui_kit::assets::IconName::X).with_size(px(10.)))
                        .on_click(move |_, _, cx| {
                            let _ = weak.update(cx, |view, cx| {
                                view.attached_images.remove(index);
                                cx.notify();
                            });
                        }),
                )
                .with_animation(
                    SharedString::from(format!("wb-attach-img-enter-{key}")),
                    Animation::new(crate::motion::DURATION_STANDARD)
                        .with_easing(crate::motion::ease_out_quint),
                    |this, delta| this.opacity(delta).relative().top(px(3.0 * (1.0 - delta))),
                );
            chips.push(chip.into_any_element());
        }
        Some(
            probe(
                h_flex()
                    .id("wb-attachment-chips")
                    .w_full()
                    .gap(px(6.))
                    .flex_wrap()
                    .children(chips),
                "wb-attachment-chips",
            )
            .into_any_element(),
        )
    }

    /// `@` 文件 / 工具浮层：首页与贴底 Composer 共用。
    pub(super) fn render_mention_popover(
        &self,
        weak: &WeakEntity<Self>,
        candidates: &[MentionCandidate],
        palette: &Palette,
    ) -> Option<AnyElement> {
        if candidates.is_empty() {
            return None;
        }
        let Palette {
            hover,
            panel: panel_bg,
            border,
            subtitle,
            foreground,
            ..
        } = *palette;
        let active_bg = foreground.alpha(0.075);

        let rows = candidates
            .iter()
            .enumerate()
            .map(|(index, candidate)| {
                let (title, meta) = match candidate {
                    MentionCandidate::File(file) => {
                        (format!("@{}", file.relative), "工作区文件".to_string())
                    }
                    MentionCandidate::Tool(tool) => (
                        format!("{} · {}", tool.plugin_name, tool.method),
                        tool.title.clone(),
                    ),
                };
                let active = index == self.mention_highlight;
                let weak = weak.clone();
                h_flex()
                    .id(format!("wb-mention-{index}"))
                    .w_full()
                    .gap_2()
                    .items_center()
                    .rounded(px(7.))
                    .px(px(8.))
                    .py(px(6.))
                    .cursor_pointer()
                    .when(active, |this| {
                        this.bg(active_bg).font_weight(FontWeight::MEDIUM)
                    })
                    .hover(move |this| this.bg(hover))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.accept_mention(index, window, cx);
                        });
                    })
                    .child(div().flex_1().text_size(px(13.)).truncate().child(title))
                    .child(div().text_size(px(11.)).text_color(subtitle).child(meta))
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let popover = div()
            .id("wb-mention-popover")
            .absolute()
            .left_0()
            .right_0()
            .bottom_full()
            .mb(px(6.))
            .max_h(px(232.))
            .overflow_y_scroll()
            .rounded(px(12.))
            .border_1()
            .border_color(border.alpha(0.55))
            .bg(panel_bg)
            .shadow(vec![
                box_shadow(px(0.), px(6.), px(20.), px(0.), gpui::black().alpha(0.18)),
                box_shadow(px(0.), px(1.), px(3.), px(0.), gpui::black().alpha(0.10)),
            ])
            .p(px(5.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(rows)
            .with_animation(
                "wb-mention-popover-enter",
                Animation::new(crate::motion::DURATION_STANDARD)
                    .with_easing(crate::motion::ease_out_quint),
                |this, delta| this.opacity(delta).pt(px(5.0 + 4.0 * (1.0 - delta))),
            );
        Some(deferred(popover).into_any_element())
    }

    /// `/` 斜杠命令浮层：首页与贴底 Composer 共用。
    pub(super) fn render_slash_popover(
        &self,
        weak: &WeakEntity<Self>,
        candidates: &[CommandView],
        palette: &Palette,
    ) -> Option<AnyElement> {
        if candidates.is_empty() {
            return None;
        }
        let Palette {
            hover,
            panel: panel_bg,
            border,
            subtitle,
            foreground,
            ..
        } = *palette;
        let active_bg = foreground.alpha(0.075);

        let rows = candidates
            .iter()
            .enumerate()
            .map(|(index, command)| {
                let active = index == self.slash_highlight;
                let weak = weak.clone();
                let hint = command
                    .input_hint
                    .as_deref()
                    .filter(|hint| !hint.is_empty())
                    .map(|hint| hint.to_string());
                let description = command.description.clone();
                h_flex()
                    .id(SharedString::from(format!("wb-slash-{index}")))
                    .w_full()
                    .gap_2()
                    .items_center()
                    .rounded(px(7.))
                    .px(px(8.))
                    .py(px(6.))
                    .cursor_pointer()
                    .when(active, |this| {
                        this.bg(active_bg).font_weight(FontWeight::MEDIUM)
                    })
                    .hover(move |this| this.bg(hover))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.accept_slash(index, window, cx);
                        });
                    })
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(13.))
                            .child(format!("/{}", command.name)),
                    )
                    .when_some(hint, |this, hint| {
                        this.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(12.))
                                .text_color(subtitle.alpha(0.8))
                                .child(hint),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(subtitle)
                            .child(description),
                    )
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        Some(
            deferred(
                probe(
                    div()
                        .id("wb-slash-popover")
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_full()
                        .mb(px(6.))
                        .max_h(px(232.))
                        .overflow_y_scroll()
                        .rounded(px(12.))
                        .border_1()
                        .border_color(border.alpha(0.55))
                        .bg(panel_bg)
                        .shadow(vec![
                            box_shadow(px(0.), px(6.), px(20.), px(0.), gpui::black().alpha(0.18)),
                            box_shadow(px(0.), px(1.), px(3.), px(0.), gpui::black().alpha(0.10)),
                        ])
                        .p(px(5.))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .children(rows),
                    "wb-slash-popover",
                )
                .with_animation(
                    "wb-slash-popover-enter",
                    Animation::new(crate::motion::DURATION_STANDARD)
                        .with_easing(crate::motion::ease_out_quint),
                    |this, delta| this.opacity(delta).pt(px(5.0 + 4.0 * (1.0 - delta))),
                ),
            )
            .into_any_element(),
        )
    }

    /// `@` / `/` 浮层里的 Esc、上下选择与 Enter：两个 Composer 共用。
    pub(super) fn handle_composer_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        match key {
            "escape" => {
                if self.slash_open {
                    let query = self.slash_query(cx).map(|(query, _)| query);
                    self.slash_suppressed = query;
                    self.slash_open = false;
                    cx.notify();
                    true
                } else if self.mention_open {
                    let query = self.mention_query(cx).map(|(query, _)| query);
                    self.mention_suppressed = query;
                    self.mention_open = false;
                    cx.notify();
                    true
                } else {
                    let session = self.active_session.clone();
                    if session
                        .as_deref()
                        .is_some_and(|session| self.clear_composer_quote(session))
                    {
                        cx.notify();
                        true
                    } else {
                        false
                    }
                }
            }
            "up" => {
                if self.slash_open {
                    self.slash_highlight = self.slash_highlight.saturating_sub(1);
                    cx.notify();
                    true
                } else if self.mention_open {
                    self.mention_highlight = self.mention_highlight.saturating_sub(1);
                    cx.notify();
                    true
                } else {
                    false
                }
            }
            "down" => {
                if self.slash_open {
                    let count = self.slash_candidates(cx).len();
                    if count > 0 {
                        self.slash_highlight = (self.slash_highlight + 1).min(count - 1);
                    }
                    cx.notify();
                    true
                } else if self.mention_open {
                    let count = self.mention_candidates(cx).len();
                    if count > 0 {
                        self.mention_highlight = (self.mention_highlight + 1).min(count - 1);
                    }
                    cx.notify();
                    true
                } else {
                    false
                }
            }
            "enter" => false,
            _ => false,
        }
    }

    /// 同步壳层 `vendor_quotas` 全部配额摘要，供底栏「模型配额」指示器按当前会话匹配。
    pub(crate) fn set_vendor_quota_summaries(
        &mut self,
        summaries: Vec<light_model::QuotaChipSummary>,
    ) {
        self.vendor_quota_summaries = summaries;
    }

    /// 切换指定长代码块（>20 行）的展开/折叠覆写。
    fn toggle_long_code(
        &mut self,
        session_id: String,
        block: usize,
        key: u64,
        cx: &mut Context<Self>,
    ) {
        let map_key = (session_id, block, key);
        if !self.expanded_long_codes.remove(&map_key) {
            self.expanded_long_codes.insert(map_key);
        }
        cx.notify();
    }

    /// 空输入框下按 `Tab` 填入下一条建议消息。
    fn accept_active_prompt_suggestion(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(session_id) = self.active_session.clone() else {
            return false;
        };
        if !self.app_state.read(cx).chat_settings().prompt_suggestions {
            return false;
        }
        if !self.composer_state(cx).read(cx).value().trim().is_empty() {
            return false;
        }
        self.fill_prompt_suggestion(&session_id, window, cx)
    }

    fn fill_prompt_suggestion(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(suggestion) = self.prompt_suggestion.remove(session_id) else {
            return false;
        };
        let composer = self.composer_state(cx);
        composer.update(cx, |input, cx| {
            input.set_value(suggestion, window, cx);
        });
        cx.notify();
        true
    }

    /// 首条消息发出时，若会话仍为默认占位标题且启用了自动命名，写入确定性标题。
    fn maybe_auto_title_session(
        &mut self,
        session: &Session,
        prompt: &str,
        cx: &mut Context<Self>,
    ) {
        let settings = self.app_state.read(cx).chat_settings();
        if !settings.session_titles || !light_model::is_placeholder_session_title(&session.title) {
            return;
        }
        let now_days = export::now_ms().div_euclid(86_400_000);
        let ymd = export::civil_from_days(now_days);
        let Some(title) = light_model::derive_session_title(
            prompt,
            &settings.session_title_constraints,
            settings.localize_upstream_titles,
            (ymd.0 as i32, ymd.1, ymd.2),
        ) else {
            return;
        };
        if let Some(store) = self.store.as_ref() {
            if let Ok(true) = store.rename_session(&session.id, &title) {
                self.reload(cx);
            }
        }
    }

    /// 回合结束后按设置派发可选的轻量模型后台任务（建议下一条、思考翻译、上游标题本地化）。
    fn maybe_spawn_turn_light_tasks(&mut self, session_id: &str, cx: &mut Context<Self>) {
        let settings = self.app_state.read(cx).chat_settings();
        // 1) 上游英文标题自动本地化（仅对英文标题且非空有效）。
        if settings.localize_upstream_titles {
            if let Some(session) = self.session_by_id(session_id).cloned() {
                if light_model::looks_mostly_ascii_english(&session.title) {
                    let localized = light_model::localize_english_title(&session.title);
                    if localized != session.title {
                        if let Some(store) = self.store.as_ref() {
                            if let Ok(true) = store.rename_session(&session.id, &localized) {
                                self.reload(cx);
                            }
                        }
                    }
                }
            }
        }
        let Some(cfg) =
            light_model::LightModelConfig::from_env(&settings.thinking_translation_model)
        else {
            return;
        };
        let Some(chat) = self.chats.get(session_id) else {
            return;
        };
        let last_user = chat
            .blocks
            .iter()
            .rev()
            .find_map(|block| match block {
                Block::User { text, .. } => Some(text.clone()),
                _ => None,
            })
            .unwrap_or_default();
        let last_assistant = chat
            .blocks
            .iter()
            .enumerate()
            .rev()
            .find_map(|(idx, block)| match block {
                Block::Assistant(a) => Some((idx, a.text.clone(), a.thinking.clone())),
                _ => None,
            });
        let Some((asst_idx, asst_text, asst_thinking)) = last_assistant else {
            return;
        };
        let bg = cx.background_executor().clone();
        if settings.prompt_suggestions && !self.prompt_suggestion_inflight.contains(session_id) {
            self.prompt_suggestion_inflight
                .insert(session_id.to_string());
            let sid = session_id.to_string();
            let cfg_s = cfg.clone();
            let bg_s = bg.clone();
            cx.spawn(async move |this, cx| {
                let suggested = bg_s
                    .spawn(async move {
                        light_model::suggest_next_prompt(&cfg_s, &last_user, &asst_text)
                    })
                    .await;
                let _ = this.update(cx, |view, cx| {
                    view.prompt_suggestion_inflight.remove(&sid);
                    if let Some(text) = suggested {
                        view.prompt_suggestion.insert(sid, text);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        let think_key = (session_id.to_string(), asst_idx);
        if settings.auto_translate_thoughts
            && !asst_thinking.trim().is_empty()
            && !self.thinking_translations.contains_key(&think_key)
            && !self.thinking_translation_inflight.contains(&think_key)
        {
            self.thinking_translation_inflight.insert(think_key.clone());
            cx.spawn(async move |this, cx| {
                let translated = bg
                    .spawn(async move { light_model::translate_thinking(&cfg, &asst_thinking) })
                    .await;
                let _ = this.update(cx, |view, cx| {
                    view.thinking_translation_inflight.remove(&think_key);
                    if let Some(text) = translated {
                        view.thinking_translations.insert(think_key, text);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }
}

/// 超过 20 行的围栏代码块可折叠卡片（默认预览前 8 行，支持展开全部 / 收起 / 复制）。
#[allow(clippy::too_many_arguments)]
fn render_long_code_card(
    weak: &WeakEntity<WorkbenchView>,
    session_id: &str,
    block_index: usize,
    seg_idx: usize,
    key: u64,
    lang: Option<&str>,
    code: &str,
    line_count: usize,
    expanded: bool,
    wrap: bool,
    copy_phase: CopyPhase,
    palette: &TokenPalette,
    reduce_motion: bool,
    typography: &Typography,
    theme: &gpui_kit::component::Theme,
) -> AnyElement {
    let is_dark = theme.mode.is_dark();
    let card_bg = if is_dark {
        theme.muted.alpha(0.24)
    } else {
        theme.muted.alpha(0.42)
    };
    let weak_toggle = weak.clone();
    let sid_toggle = session_id.to_string();
    let weak_copy = weak.clone();
    let sid_copy = session_id.to_string();
    let code_copy = code.to_string();
    let target = CopyTarget::CodeBlock {
        block: block_index,
        key,
    };
    let display = if expanded {
        code.to_string()
    } else {
        markdown_blocks::preview_code_lines(code, markdown_blocks::LONG_CODE_PREVIEW_LINES)
    };
    let copy_btn = copy_action::copy_button(
        CopyButtonSpec {
            id: SharedString::from(format!("wb-long-copy-{block_index}-{seg_idx}-{key}")),
            idle_label: "复制代码",
            phase: copy_phase,
            show_text: true,
            show_idle_text: false,
            enabled: copy_action::has_copyable_text(code),
            compact: true,
            icon_size: px(13.),
            palette,
            reduce_motion,
        },
        move |_window, cx| {
            let _ = weak_copy.update(cx, |view, cx| {
                view.apply_copy_target(
                    &sid_copy,
                    target,
                    Some(SharedString::from(code_copy.clone())),
                    cx,
                );
            });
        },
    );
    let mut body = div()
        .w_full()
        .px(px(12.))
        .py(px(10.))
        .font_family(typography.code_font_family.clone())
        .text_size(px(typography.code_size))
        .line_height(relative(typography.code_line_height))
        .text_color(theme.foreground)
        .child(display);
    body = if wrap {
        body.whitespace_normal()
    } else {
        body.overflow_x_hidden()
    };
    v_flex()
        .w_full()
        .rounded(px(10.))
        .border_1()
        .border_color(theme.border.alpha(0.65))
        .bg(card_bg)
        .overflow_hidden()
        .child(
            h_flex()
                .w_full()
                .px(px(12.))
                .py(px(6.))
                .gap(px(8.))
                .items_center()
                .border_b_1()
                .border_color(theme.border.alpha(0.45))
                .child(
                    div()
                        .font_family(typography.code_font_family.clone())
                        .text_size(px(typography.caption_size))
                        .text_color(theme.muted_foreground)
                        .child(lang.unwrap_or("text").to_string()),
                )
                .child(
                    div()
                        .text_size(px(typography.caption_size))
                        .text_color(theme.muted_foreground.alpha(0.8))
                        .child(format!("{line_count} 行")),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .id(SharedString::from(format!(
                            "wb-long-toggle-{block_index}-{seg_idx}-{key}"
                        )))
                        .px(px(8.))
                        .py(px(2.))
                        .rounded(px(6.))
                        .text_size(px(typography.caption_size))
                        .text_color(theme.foreground)
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.muted.alpha(0.5)))
                        .on_click(move |_, _, cx| {
                            let _ = weak_toggle.update(cx, |view, cx| {
                                view.toggle_long_code(sid_toggle.clone(), block_index, key, cx);
                            });
                        })
                        .child(if expanded { "收起" } else { "展开全部" }),
                )
                .child(copy_btn),
        )
        .child(body)
        .when(!expanded, |this| {
            let weak_more = weak.clone();
            let sid_more = session_id.to_string();
            this.child(
                div()
                    .id(SharedString::from(format!(
                        "wb-long-more-{block_index}-{seg_idx}-{key}"
                    )))
                    .w_full()
                    .py(px(5.))
                    .border_t_1()
                    .border_color(theme.border.alpha(0.35))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.muted.alpha(0.3)))
                    .text_size(px(typography.caption_size))
                    .text_color(theme.muted_foreground)
                    .on_click(move |_, _, cx| {
                        let _ = weak_more.update(cx, |view, cx| {
                            view.toggle_long_code(sid_more.clone(), block_index, key, cx);
                        });
                    })
                    .child(format!(
                        "展开其余 {} 行",
                        line_count.saturating_sub(markdown_blocks::LONG_CODE_PREVIEW_LINES)
                    )),
            )
        })
        .into_any_element()
}

/// 对话内 `ui` 围栏卡片渲染器（chart / stats / points / table）。
fn render_reply_card(
    spec: ReplyCardSpec,
    typography: &Typography,
    theme: &gpui_kit::component::Theme,
    is_dark: bool,
) -> AnyElement {
    let card_bg = if is_dark {
        gpui::rgb(0x1c1c1f).into()
    } else {
        theme.background
    };
    let mut card = v_flex()
        .w_full()
        .p(px(14.))
        .gap(px(10.))
        .rounded(px(12.))
        .border_1()
        .border_color(theme.border.alpha(if is_dark { 0.6 } else { 0.72 }))
        .bg(card_bg)
        .shadow(vec![box_shadow(
            px(0.),
            px(1.),
            px(3.),
            px(0.),
            gpui::black().alpha(if is_dark { 0.28 } else { 0.05 }),
        )]);

    let add_title = |mut el: Div, title: Option<String>| -> Div {
        if let Some(t) = title {
            el = el.child(
                div()
                    .text_size(px(typography.ui_size))
                    .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                    .text_color(theme.foreground)
                    .child(t),
            );
        }
        el
    };

    match spec {
        ReplyCardSpec::Chart { title, unit, rows } => {
            card = add_title(card, title);
            let max_val = rows
                .iter()
                .map(|(_, v)| v.abs())
                .fold(0.0_f64, f64::max)
                .max(1e-9);
            let unit_suffix = unit.unwrap_or_default();
            for (label, val) in rows {
                let ratio = (val.abs() / max_val).clamp(0.02, 1.0) as f32;
                let value_text = if unit_suffix.is_empty() {
                    format!("{val}")
                } else {
                    format!("{val} {unit_suffix}")
                };
                card = card.child(
                    h_flex()
                        .w_full()
                        .gap(px(10.))
                        .items_center()
                        .child(
                            div()
                                .w(px(110.))
                                .flex_shrink_0()
                                .truncate()
                                .text_size(px(typography.small_size))
                                .text_color(theme.foreground)
                                .child(label),
                        )
                        .child(
                            div()
                                .flex_1()
                                .h(px(10.))
                                .rounded(px(5.))
                                .bg(theme.muted.alpha(0.45))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(relative(ratio))
                                        .rounded(px(5.))
                                        .bg(theme.accent),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(typography.caption_size))
                                .text_color(theme.muted_foreground)
                                .child(value_text),
                        ),
                );
            }
        }
        ReplyCardSpec::Stats { title, items } => {
            card = add_title(card, title);
            card = card.child(
                h_flex()
                    .w_full()
                    .gap(px(10.))
                    .children(items.into_iter().map(|(name, val, delta)| {
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .p(px(10.))
                            .gap(px(2.))
                            .rounded(px(8.))
                            .bg(theme.muted.alpha(if is_dark { 0.25 } else { 0.35 }))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(typography.caption_size))
                                    .text_color(theme.muted_foreground)
                                    .child(name),
                            )
                            .child(
                                div()
                                    .text_size(px(typography.ui_size + 3.0))
                                    .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                                    .text_color(theme.foreground)
                                    .child(val),
                            )
                            .when_some(delta, |el, d| {
                                el.child(
                                    div()
                                        .text_size(px(typography.caption_size))
                                        .text_color(theme.accent)
                                        .child(d),
                                )
                            })
                    })),
            );
        }
        ReplyCardSpec::Points { title, items } => {
            card = add_title(card, title);
            let total = items.len();
            for (idx, (point, why, fig)) in items.into_iter().enumerate() {
                card = card.child(
                    h_flex()
                        .w_full()
                        .gap(px(10.))
                        .items_start()
                        .py(px(4.))
                        .when(idx + 1 < total, |el| {
                            el.border_b_1().border_color(theme.border.alpha(0.35))
                        })
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(1.))
                                .child(
                                    div()
                                        .text_size(px(typography.small_size))
                                        .font_weight(FontWeight(WEIGHT_MEDIUM))
                                        .text_color(theme.foreground)
                                        .child(point),
                                )
                                .when(!why.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .text_size(px(typography.caption_size))
                                            .text_color(theme.muted_foreground)
                                            .child(why),
                                    )
                                }),
                        )
                        .when_some(fig, |el, f| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(typography.caption_size))
                                    .text_color(theme.accent)
                                    .child(f),
                            )
                        }),
                );
            }
        }
        ReplyCardSpec::Table {
            title,
            headers,
            rows,
        } => {
            card = add_title(card, title);
            card = card.child(
                h_flex()
                    .w_full()
                    .pb(px(4.))
                    .border_b_1()
                    .border_color(theme.border.alpha(0.6))
                    .children(headers.into_iter().map(|h| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(typography.caption_size))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                            .text_color(theme.muted_foreground)
                            .child(h)
                    })),
            );
            for row in rows {
                card = card.child(h_flex().w_full().py(px(3.)).children(row.into_iter().map(
                    |cell| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(typography.small_size))
                            .text_color(theme.foreground)
                            .child(cell)
                    },
                )));
            }
        }
    }
    card.into_any_element()
}

/// 公开网页链接预览卡片（点击经既有 `link_clicks` 确认框打开）。
fn render_link_preview_card(
    preview: &link_preview::LinkPreview,
    session_id: &str,
    link_clicks: &Arc<Mutex<Vec<(String, String)>>>,
    typography: &Typography,
    theme: &gpui_kit::component::Theme,
    is_dark: bool,
) -> AnyElement {
    let clicks = link_clicks.clone();
    let session = session_id.to_string();
    let url = preview.url.clone();
    let card_bg = if is_dark {
        gpui::rgb(0x1c1c1f).into()
    } else {
        theme.background
    };
    v_flex()
        .id(SharedString::from(format!(
            "wb-link-preview-{}",
            preview.url
        )))
        .w_full()
        .px(px(12.))
        .py(px(9.))
        .gap(px(2.))
        .rounded(px(10.))
        .border_1()
        .border_color(theme.border.alpha(if is_dark { 0.55 } else { 0.65 }))
        .bg(card_bg)
        .cursor_pointer()
        .hover(|s| s.border_color(theme.accent.alpha(0.6)))
        .on_click(move |_, _, cx| {
            let mut queue = clicks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            queue.push((session.clone(), url.clone()));
            cx.refresh_windows();
        })
        .child(
            div()
                .truncate()
                .text_size(px(typography.caption_size))
                .text_color(theme.muted_foreground)
                .child(preview.host.clone()),
        )
        .child(
            div()
                .truncate()
                .text_size(px(typography.small_size))
                .font_weight(FontWeight(WEIGHT_MEDIUM))
                .text_color(theme.foreground)
                .child(preview.title.clone()),
        )
        .when_some(preview.description.clone(), |el, desc| {
            el.child(
                div()
                    .truncate()
                    .text_size(px(typography.caption_size))
                    .text_color(theme.muted_foreground)
                    .child(desc),
            )
        })
        .into_any_element()
}

impl Drop for WorkbenchView {
    fn drop(&mut self) {
        // 视图先走一步时也要把 Agent 子进程收干净，不留孤儿。
        self.shutdown_engine();
        // 撤销窗口还没到期的删除也要落库，不因关窗而留下「假删除」。
        self.flush_pending_deletes();
        self.shutdown_terminals();
    }
}

impl Render for WorkbenchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();

        self.drain_link_clicks();

        // 首页（空会话草稿）不显示会话顶栏与终端条：Kettu 的起始页是一整块主区。
        // 会话有内容后两者自动回来，不额外存开关状态。紧凑窗格始终保留顶栏，
        // 分屏打开时主窗格也保留顶栏，让关闭分屏按钮在新建对话页也可用。
        let home_active = self.home_view_active();
        let header = (!home_active || self.compact || self.split_open)
            .then(|| self.render_main_header(window, cx));
        let body = self.render_main_body(&weak, window, cx);
        // 对齐 Kettu 方案 B：保留底部停靠终端能力，但未打开时不在底部常驻折叠条，
        // 统一通过顶栏 `>_` 按钮或 `⌘J` 按需唤出。
        let drawer = (!home_active && self.terminal_open(cx))
            .then(|| self.render_terminal_drawer(&weak, window, cx));
        let undo_banner = self.render_undo_banner(cx);
        let link_confirm = self.render_link_confirm(&weak, cx);

        probe(v_flex().id("wb-root"), "wb-root")
            .relative()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(Self::on_workbench_key_down))
            .on_drag_move(cx.listener(Self::on_drag_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::end_workbench_drag))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::end_workbench_drag))
            .when_some(header, |this, header| this.child(header))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(body)
                    .when(self.side_chat_ui.open, |this| {
                        this.child(self.render_side_chat_window(&weak, cx))
                    })
                    .when(self.side_chat_ui.history_menu_open, |this| {
                        this.child(self.render_side_chat_history_menu(&weak, cx))
                    }),
            )
            .when_some(drawer, |this, drawer| this.child(drawer))
            .when_some(undo_banner, |this, banner| this.child(banner))
            .when_some(link_confirm, |this, dialog| this.child(dialog))
    }
}

/// 居中空态：标题 + 一句说明 + 可选主按钮。
pub(super) fn centered_empty(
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
        .child(
            div()
                .text_size(px(SUBHEADING_FONT_SIZE))
                .line_height(px(UI_ROW_LINE_HEIGHT))
                .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                .child(title),
        )
        .child(
            div()
                .max_w(px(360.))
                .text_center()
                .text_size(px(SMALL_FONT_SIZE))
                .line_height(px(HINT_LINE_HEIGHT))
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

/// 一个会话的菜单条目：悬停省略号与右键菜单共用（Kettu `sessionMenuGroups` 的本地子集）。
///
/// 当前工作台真实支持的动作：置顶 / 取消置顶、重命名、导出为 Markdown、归档、删除；
/// 未实现的 fork 等不摆假入口。
fn session_menu_items(
    weak: &WeakEntity<WorkbenchView>,
    session_id: &str,
    title: &str,
    pinned: bool,
    danger: Hsla,
) -> Vec<PopupMenuItem> {
    let pin = {
        let weak = weak.clone();
        let session_id = session_id.to_string();
        PopupMenuItem::new(if pinned { "取消置顶" } else { "置顶" })
            .icon(
                Icon::new(if pinned {
                    IconName::PinOff
                } else {
                    IconName::Pin
                })
                .size_3(),
            )
            .on_click(move |_, _, cx| {
                let session_id = session_id.clone();
                let _ = weak.update(cx, |view, cx| view.toggle_session_pin(&session_id, cx));
            })
    };
    let rename = {
        let weak = weak.clone();
        let session_id = session_id.to_string();
        let title = title.to_string();
        PopupMenuItem::new("重命名")
            .icon(Icon::new(IconName::Pencil).size_3())
            .on_click(move |_, window, cx| {
                let session_id = session_id.clone();
                let title = title.clone();
                let _ = weak.update(cx, |view, cx| {
                    view.start_rename(&session_id, &title, window, cx)
                });
            })
    };
    let export = {
        let weak = weak.clone();
        let session_id = session_id.to_string();
        PopupMenuItem::new("导出为 Markdown")
            .icon(Icon::new(IconName::FileDown).size_3())
            .on_click(move |_, window, cx| {
                let session_id = session_id.clone();
                let _ = weak.update(cx, |view, cx| {
                    view.export_session_markdown(&session_id, window, cx);
                });
            })
    };
    let archive = {
        let weak = weak.clone();
        let session_id = session_id.to_string();
        PopupMenuItem::new("归档")
            .icon(Icon::new(IconName::Archive).size_3())
            .on_click(move |_, _, cx| {
                let session_id = session_id.clone();
                let _ = weak.update(cx, |view, cx| view.archive_session(&session_id, cx));
            })
    };
    let delete = {
        let weak = weak.clone();
        let session_id = session_id.to_string();
        // 图标走菜单的标准图标槽：ElementItem 自绘图标会叠加菜单预留的空占位，整行右移。
        PopupMenuItem::element(move |_, _| div().text_color(danger).child("删除"))
            .icon(Icon::new(IconName::Trash).size_3().text_color(danger))
            .on_click(move |_, _, cx| {
                let session_id = session_id.clone();
                let _ = weak.update(cx, |view, cx| view.delete_session(&session_id, cx));
            })
    };
    let mut items = Vec::with_capacity(7);
    if !title.trim().is_empty() {
        items.push(PopupMenuItem::label(title.to_string()));
        items.push(PopupMenuItem::separator());
    }
    items.push(pin);
    items.push(rename);
    items.push(export);
    items.push(PopupMenuItem::separator());
    items.push(archive);
    items.push(delete);
    items
}

/// 一个紧凑的纯图标动作（20×20，常态半透明，悬停转全亮）。
pub(super) fn icon_action(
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

/// 壳层毛玻璃侧栏槽位里的工作台侧栏。
///
/// 工作区树归 [`WorkbenchView`] 所有（数据库连接与选中态都在那边）；这里
/// 只是一个转发渲染的薄壳，让壳层能把同一份状态放进自己的侧栏槽位，而不是
/// 在主卡片里再画一条侧栏。
pub(crate) struct WorkbenchSidebar {
    workbench: Entity<WorkbenchView>,
    _observation: Subscription,
}

impl WorkbenchSidebar {
    /// 观察工作台实体：工作区 / 会话变化时侧栏跟着重绘。
    pub fn new(workbench: Entity<WorkbenchView>, cx: &mut Context<Self>) -> Self {
        let observation = cx.observe(&workbench, |_, _, cx| cx.notify());
        Self {
            workbench,
            _observation: observation,
        }
    }
}

impl Render for WorkbenchSidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = self.workbench.downgrade();
        let mut body = None;
        self.workbench.update(cx, |view, cx| {
            body = Some(view.render_sidebar_body(&weak, window, cx));
        });
        body.unwrap_or_else(|| div().into_any_element())
    }
}

#[cfg(test)]
#[path = "view_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "view_layout_tests.rs"]
mod layout_tests;
