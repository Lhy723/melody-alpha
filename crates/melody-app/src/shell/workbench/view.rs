//! 原生工作台：工作区 / 会话树、会话准备视图与贴底终端抽屉。
//!
//! 视觉只使用壳层语义色：左栏与主区之间一条极淡描边，终端抽屉一条
//! `border_t_1`，不嵌套卡片、不加渐变、不写任何调试信息。工作区 / 会话
//! 实体只在渲染时从 SQLite 读取一份快照，交互后立刻重读，避免双源。

use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use agents_db::{Delegation, Session, SessionStatus};
use gpui::{StyledText, TextRun};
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
    v_flex, ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::config::{McpServerSettings, McpServerTransport};
use melody_core::{
    AgentSettings, NotificationRequest, WorkbenchSettings, CHAT_WIDTH_DEFAULT,
    WORKBENCH_CONTEXT_WIDTH_MAX, WORKBENCH_CONTEXT_WIDTH_MIN, WORKBENCH_TERMINAL_HEIGHT_MAX,
    WORKBENCH_TERMINAL_HEIGHT_MIN,
};
use melody_engine::types::{McpServerConfig, McpTransport, QuestionAction};
use melody_engine::{
    AgentAcpState, AgentSummary, CommandView, CustomAgentSpec, EngineCmd, EngineConfig,
    EngineEvent, EngineHandle, EngineRuntime, GitCmd, GitOutcome, OptionChange, PermissionView,
    PromptResource, RpcId, SessionChoice, SessionKey,
};
use melody_mcp_bridge::{ExposedTool, McpBridge};
use melody_pty::PtySession;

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
use super::store::{
    workbench_db_path, ArchivedSession, StoredQueuedPrompt, WorkbenchStore, WorkspaceNode,
};
use super::workflow::WorkflowRunner;
use crate::app_state::AppState;
use crate::plugins::mention_input::detect_mention;
use crate::plugins::pages::PathPickGuard;
use crate::plugins::renderer::{palette_from_app, TokenPalette};
use crate::services::AppServices;
use crate::settings::agents_page::AgentsPage;
use crate::shell::split_pane::SplitToggleHandler;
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
mod outline;
#[path = "question_card.rs"]
pub(super) mod question_card;
#[path = "selection_quote.rs"]
mod selection_quote;

use copy_action::{CopyButtonSpec, CopyOutcome, CopyPhase, CopyTarget};
pub(super) use outline::SendOrigin;
use outline::{HoldState, Outline, SendMenuChoice};
use question_card::QuestionCard;
use selection_quote::{
    quote_for_session, remove_quote_for_session, take_quote_for_session, LinkConfirmState,
    MessageRole, QuoteChip,
};

/// 顶部紧凑栏高度。
const HEADER_HEIGHT: f32 = 36.0;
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
const SESSION_ROW_HEIGHT: f32 = 28.0;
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

/// 原生工作台根视图。
pub(crate) struct WorkbenchView {
    pub(super) app_state: Entity<AppState>,
    pub(super) store: Option<WorkbenchStore>,
    pub(super) nodes: Vec<WorkspaceNode>,
    pub(super) collapsed: BTreeSet<String>,
    pub(super) active_workspace: Option<String>,
    pub(super) active_session: Option<String>,
    /// 未落库的新会话：用户发出第一条消息前不写 SQLite，左栏也就不会堆一串
    /// 空「新会话」。`active_session` 指向它时渲染按普通会话走。
    pub(super) draft_session: Option<Session>,
    pub(super) terminal_drag_origin: Option<(f32, f32)>,
    terminals: Vec<TerminalTab>,
    pub(super) active_terminal: usize,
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
    /// 窗口是否在前台：动效只在可见时走，失焦就停帧。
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
    /// `Enter` 在事件回调里拿不到窗口，先排队到下一次渲染再发送。
    pub(super) pending_send: bool,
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
    /// Composer 模型浮层是否展开（自定义浮层：几十个模型要过滤 + 滚动）。
    pub(super) model_menu_open: bool,
    /// 模型浮层的过滤输入。
    pub(super) model_filter: Entity<InputState>,
    /// 模型列表的滚动状态（换过滤词后回到顶部）。
    pub(super) model_menu_scroll: ScrollHandle,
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
    /// 模型浮层的显隐状态机：关闭时先渐出再卸载（Kettu A9 关闭 260ms）。
    model_menu_presence: crate::motion::PresenceTransition,
    /// 模型浮层每次打开的代次：菜单项错峰入场与面板形态过渡按它换 id。
    model_menu_seq: u64,
    /// 当前工作流运行（顺序执行状态机）；同一时间只跑一条。
    pub(super) workflow_run: Option<WorkflowRunner>,
    /// 会话行悬停工具（重命名 / 删除）的渐显状态机，按会话 id 分开。
    session_tools_hover: HashMap<String, crate::motion::InterruptibleTransition>,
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
    /// 首页草稿与对话区共用一套输入、@、斜杠、Enter 发送逻辑。
    pub(super) fn on_composer_event(&mut self, event: &InputEvent, cx: &mut Context<Self>) {
        match event {
            InputEvent::PressEnter { shift: false, .. } => {
                // `@` / `/` 浮层打开时 Enter 先选中候选项，不发送。
                if self.slash_open {
                    self.pending_slash_accept = true;
                } else if self.mention_open {
                    self.pending_mention_accept = true;
                } else {
                    self.pending_send = true;
                }
                cx.notify();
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
            _ => {}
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
        let surface = theme.muted;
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
        let bar = h_flex()
            .w_full()
            .flex_shrink_0()
            .px(px(18.))
            .pb(px(6.))
            .child(probe(
                h_flex()
                    .id("wb-find-bar")
                    .w_full()
                    .h(px(34.))
                    .items_center()
                    .gap_2()
                    .px(px(10.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(border.alpha(0.8))
                    .bg(surface.alpha(0.35))
                    .child(
                        Icon::new(IconName::Search)
                            .with_size(px(12.))
                            .text_color(muted),
                    )
                    .child(div().flex_1().min_w_0().child(input))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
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
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("给 Agent 一条指令，Enter 发送，Shift+Enter 换行")
                .submit_on_enter(true)
        });
        let home_composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("描述一个任务...")
                .submit_on_enter(true)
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
                    this.model_menu_scroll.set_offset(point(px(0.), px(0.)));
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
        let context_panel = ContextPanel::new(window, cx);
        let harness_page = cx.new(|cx| AgentsPage::new(app_state.clone(), window, cx));
        let mut view = Self {
            app_state,
            store,
            nodes: Vec::new(),
            collapsed: BTreeSet::new(),
            active_workspace: settings.active_workspace_id.clone(),
            active_session: settings.active_session_id.clone(),
            draft_session: None,
            terminal_drag_origin: None,
            terminals: Vec::new(),
            active_terminal: 0,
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
            delegations: HashMap::new(),
            delegation_by_child: HashMap::new(),
            child_sessions: HashMap::new(),
            delegations_loaded: HashSet::new(),
            composer,
            composer_focused: false,
            pending_send: false,
            mcp_bridge,
            harness_open: settings.harness_panel_open,
            import_open: false,
            import_state: ImportState::default(),
            harness_page,
            model_menu_open: false,
            model_filter,
            model_menu_scroll: ScrollHandle::new(),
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
            model_menu_presence: crate::motion::PresenceTransition::new(
                false,
                crate::motion::DURATION_STANDARD,
            ),
            model_menu_seq: 0,
            workflow_run: None,
            session_tools_hover: HashMap::new(),
            pending_worktree: None,
            compact,
            split_open: false,
            split_toggle: None,
            split_close: None,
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
                    let mut draft = Session::new(&workspace_id, "workbench", "新会话");
                    draft.id = id;
                    self.activate_draft(draft);
                }
                None => {
                    self.active_session = None;
                }
            },
            None => {}
        }
        self.ensure_draft_session();
        self.persist(cx);
    }

    /// 当前工作区还没有会话时直接开一个草稿：工作区一旦选中，主区就是
    /// 「新建对话」，不再有中间那张「还没有会话」的空页。
    fn ensure_draft_session(&mut self) {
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
        self.activate_draft(Session::new(&workspace_id, "workbench", "新会话"));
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

    fn active_node(&self) -> Option<&WorkspaceNode> {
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
        if self.collapsed.contains(&workspace_id) {
            self.collapsed.remove(&workspace_id);
        } else {
            self.collapsed.insert(workspace_id.clone());
        }
        if self.active_workspace.as_deref() != Some(workspace_id.as_str()) {
            self.active_workspace = Some(workspace_id);
            self.active_session = None;
            self.draft_session = None;
            self.ensure_draft_session();
        }
        self.persist(cx);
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
        self.reset_find_state(cx);
        self.reset_send_hold(cx);
        self.pending_quote_selection = None;
        self.selection_press = None;
        self.selection_drag = None;
        self.link_confirm = None;
        self.active_workspace = Some(workspace_id.to_string());
        self.active_session = Some(session_id.to_string());
        self.draft_session = None;
        self.persist(cx);
        // 每个会话各自的历史与流式状态：切过去时按需从库里恢复。
        self.load_active_history(cx);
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
        self.reset_find_state(cx);
        self.reset_send_hold(cx);
        let session = Session::new(workspace_id, "workbench", "新会话");
        self.active_workspace = Some(workspace_id.to_string());
        self.active_session = Some(session.id.clone());
        self.collapsed.remove(workspace_id);
        self.draft_session = Some(session.clone());
        // 新会话没有历史：直接标成「已加载的空对话」，首帧就走
        // 新建对话页，不必等一次 `LoadHistory` 往返再闪过去。
        let chat = self.chats.entry(session.id).or_default();
        chat.loaded = true;
        chat.blocks.clear();
        self.persist(cx);
        cx.notify();
    }

    /// 把草稿会话落库；失败就留着草稿，下次发送再试。
    pub(super) fn flush_draft_session(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.draft_session.clone() else {
            return;
        };
        let Some(store) = self.store.as_ref() else {
            return;
        };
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
                    let chat = self.chats.entry(session_id).or_default();
                    chat.status = SessionStatus::WaitingApproval;
                    chat.permission(permission);
                    if let Some(delegation_id) = child {
                        self.set_delegation_message(&delegation_id, "等待审批");
                    }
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
                    let chat = self.chats.entry(session_id).or_default();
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
                    if let Some(delegation_id) = child {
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
                            self.finish_delegation(
                                &delegation_id,
                                "failed",
                                "子会话失败",
                                None,
                                Some(message.as_str()),
                            );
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
        // 引用芯片随本条消息一起发送：作为带来源的 Markdown 引用块拼进提示词。
        let pending_quote = take_quote_for_session(&mut self.composer_quote, &session.id);
        let text = match &pending_quote {
            Some(chip) => chip.prompt_text(&raw_text),
            None => raw_text,
        };
        // 运行中按 Enter 不再丢弃：与 Kettu 一样入队（排队卡片扇出，本轮结束后
        // 自动发送），附件芯片跟着这条消息一起排队，不会被下一条消息串走。
        // 工作流运行期间同样入队，避免用户消息插进步骤之间。
        let workflow_active = self
            .workflow_run
            .as_ref()
            .is_some_and(|runner| runner.owns_session(&session.id) && runner.is_active());
        if workflow_active
            || matches!(
                self.statuses.get(&session.id),
                Some(SessionStatus::Running | SessionStatus::WaitingApproval)
            )
        {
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
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        self.outline_presence
            .set_open(self.outline_open, Instant::now(), reduce_motion);
        cx.notify();
    }

    /// 点击大纲条目：暂停自动贴底并把目标块滚到顶部，同时即时高亮该条目。
    fn jump_to_outline(&mut self, index: usize, block: usize, cx: &mut Context<Self>) {
        let Some(session_id) = self.active_session.clone() else {
            return;
        };
        let Some(chat) = self.chats.get_mut(&session_id) else {
            return;
        };
        if block >= chat.blocks.len() {
            return;
        }
        chat.stick = false;
        chat.unseen = false;
        chat.scroll.scroll_to_top_of_item(block);
        self.outline_active = index;
        // 跳转后收起到窄轨，避免展开的浮层卡继续盖住跳到的正文。
        if self.outline_open {
            self.outline_open = false;
            let reduce_motion = self.app_state.read(cx).reduce_motion();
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
        if !expanded {
            let weak_toggle = weak.clone();
            let mut rail = v_flex()
                .id("wb-outline-rail")
                .absolute()
                .top(px(12.))
                .left(px(outline::OUTLINE_PANEL_LEFT))
                .occlude()
                .w(px(outline::OUTLINE_RAIL_WIDTH))
                .items_center()
                .gap(px(1.))
                .child(probe(
                    Button::new("wb-outline-toggle")
                        .ghost()
                        .compact()
                        .small()
                        .accessibility_label("展开大纲")
                        .tooltip("展开大纲")
                        .icon(Icon::new(IconName::ChevronRight).with_size(px(11.)))
                        .on_click(move |_, _, cx| {
                            let _ = weak_toggle.update(cx, |view, cx| view.toggle_outline(cx));
                        }),
                    "wb-outline-toggle",
                ));
            for (index, entry) in outline.entries.iter().enumerate() {
                let active = index == self.outline_active;
                let weak_entry = weak.clone();
                let block = entry.block;
                let dash_width = if active { 14. } else { 8. };
                rail = rail.child(probe_dynamic(
                    div()
                        .id(SharedString::from(format!("wb-outline-dash-{index}")))
                        .w(px(22.))
                        .h(px(5.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            let _ = weak_entry
                                .update(cx, |view, cx| view.jump_to_outline(index, block, cx));
                        })
                        .child(
                            div()
                                .w(px(dash_width))
                                .h(px(2.))
                                .rounded(px(1.))
                                .bg(if active { primary } else { border }),
                        ),
                    move || format!("wb-outline-dash-{index}"),
                ));
            }
            return probe(rail, "wb-outline").into_any_element();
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
        let card = v_flex()
            .id("wb-outline-card")
            .w(px(outline::OUTLINE_PANEL_WIDTH))
            .flex_shrink_0()
            .p(px(3.))
            .gap(px(1.))
            .rounded(px(10.))
            .border_1()
            .border_color(border.alpha(0.6))
            .bg(panel.alpha(0.94))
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
            let label = match entry.kind {
                outline::OutlineKind::Prompt | outline::OutlineKind::KeyBlock => {
                    entry.label.clone()
                }
                outline::OutlineKind::Heading => {
                    format!(
                        "{} {}",
                        "#".repeat(entry.level.min(3) as usize),
                        entry.label
                    )
                }
            };
            let variant = ButtonCustomVariant::new(cx)
                .foreground(if active { primary } else { foreground })
                .hover(hover)
                .active(primary.alpha(0.20));
            let variant = if active {
                variant.color(primary.alpha(0.75))
            } else {
                variant
            };
            let row = probe_dynamic(
                Button::new(SharedString::from(format!("wb-outline-entry-{index}")))
                    .custom(variant)
                    .small()
                    .w_full()
                    .accessibility_label(label.clone())
                    .child(div().text_size(px(typography.small_size)).child(label))
                    .on_click(move |_, _, cx| {
                        let _ = weak_entry
                            .update(cx, |view, cx| view.jump_to_outline(index, block, cx));
                    }),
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
            primary,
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
                .active(primary.alpha(0.18));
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
        self.send_engine(EngineCmd::CancelTurn { session_id });
        for target in sibling_cancels {
            self.send_engine(EngineCmd::CancelTurn { session_id: target });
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
        if let Some(chat) = self.chats.get_mut(&session_id) {
            if let Some(deck) = chat.question_deck_mut() {
                deck.select(option);
                let question = deck.current_question();
                let single_other =
                    question.is_some_and(|q| !q.multi_select && q.other_value.is_some());
                if single_other {
                    clear_input =
                        Some((session_id.clone(), deck.card.request_id.clone(), deck.step));
                }
            }
        }
        if let Some(key) = clear_input {
            if let Some(input) = self.question_inputs.get(&key) {
                input.update(cx, |state, cx| state.set_value(String::new(), window, cx));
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

    /// 右栏「终端」页点击某行：切换激活终端并展开底部抽屉。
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
        let mut settings = self.app_state.read(cx).workbench().clone();
        if !settings.terminal_open {
            settings.terminal_open = true;
            self.app_state
                .update(cx, |state, cx| state.set_workbench(settings, cx));
        }
        if let Some(tab) = self.terminals.get(index) {
            window.focus(&tab.focus, cx);
        }
        self.ensure_pump(cx);
        cx.notify();
    }

    /// 右栏「终端」页触发新建终端。
    pub(super) fn panel_new_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.new_terminal(window, cx);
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
        }
    }

    /// 右栏宽度拖拽：向左拉变宽，范围 240..=560，松手即持久化。
    fn begin_panel_drag(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.context_panel_drag_origin =
            Some((event.position.x.as_f32(), self.context_panel_width(cx)));
    }

    fn apply_panel_drag(&mut self, event: &DragMoveEvent<WorkbenchDrag>, cx: &mut Context<Self>) {
        let Some((start_x, start_width)) = self.context_panel_drag_origin else {
            return;
        };
        let width = (start_width - (event.event.position.x.as_f32() - start_x))
            .clamp(WORKBENCH_CONTEXT_WIDTH_MIN, WORKBENCH_CONTEXT_WIDTH_MAX);
        if (self.context_panel_width(cx) - width).abs() < 0.5 {
            return;
        }
        self.set_composer_pref(cx, |settings| settings.context_panel_width = width);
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
                    .text_size(px(UI_FONT_SIZE))
                    .line_height(px(UI_ROW_LINE_HEIGHT))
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
            )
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
        let accent = cx.theme().accent;
        let warning = cx.theme().warning;
        let danger = cx.theme().danger;
        let dot = match self.session_status(session) {
            SessionStatus::Idle => muted,
            SessionStatus::Running => accent,
            SessionStatus::WaitingApproval => warning,
            SessionStatus::Error => danger,
        };
        let selected = self.active_session.as_deref() == Some(session.id.as_str());
        let hover = cx.theme().muted.alpha(0.55);
        let select_weak = weak.clone();
        let renaming = self.renaming.as_deref() == Some(session.id.as_str());
        let session_id = session.id.clone();
        let workspace = workspace_id.to_string();
        let now = Instant::now();
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let motion_enabled = !reduce_motion && self.window_active;
        let leaving = self.pending_deletes.contains_key(session.id.as_str())
            || self.pending_archives.contains_key(session.id.as_str());
        let pinned = self.pinned_sessions.contains(session.id.as_str());
        // 撤销恢复的行换一个代次，重播一次 180ms 入场淡入；普通行保持 0。
        let row_generation = self
            .returning_sessions
            .get(session.id.as_str())
            .copied()
            .unwrap_or(0);
        let tools_opacity = {
            let tools = self
                .session_tools_hover
                .entry(session.id.clone())
                .or_insert_with(|| {
                    crate::motion::InterruptibleTransition::new(0.0, crate::motion::DURATION_FAST)
                });
            let opacity = tools.value_at(now);
            if tools.is_running(now) {
                window.request_animation_frame();
            }
            opacity
        };
        let hover_weak = weak.clone();
        let hover_id = session.id.clone();

        let more_id = session.id.clone();
        let more_menu_id = session.id.clone();
        let more_title = session.title.clone();
        let more_weak = weak.clone();
        // 外层包一层拦下左键冒泡：省略号自身的 mouse-down 已由 Button 处理，
        // 再冒到行上会顺带 select_session（Kettu `themed-row-menu` 同义）。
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
                            .icon(Icon::new(IconName::Ellipsis).size_3())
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
                    }),
                ),
            "wb-session-more",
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

        let mut row = h_flex()
            .id(SharedString::from(format!("wb-session-{}", session.id)))
            .h(px(SESSION_ROW_HEIGHT))
            .w_full()
            .flex_shrink_0()
            .pl(px(22.))
            .pr_2()
            .gap_2()
            .items_center()
            .rounded(px(6.))
            .cursor_pointer()
            .when(selected && !leaving, |element| {
                element.bg(accent.alpha(0.10))
            })
            .hover(move |style| style.bg(hover))
            .on_hover(move |hovered, _, cx| {
                if leaving {
                    return;
                }
                let hover_id = hover_id.clone();
                let _ = hover_weak.update(cx, |view, cx| {
                    let now = Instant::now();
                    let reduce_motion = view.app_state.read(cx).reduce_motion();
                    let transition =
                        view.session_tools_hover.entry(hover_id).or_insert_with(|| {
                            crate::motion::InterruptibleTransition::new(
                                0.0,
                                crate::motion::DURATION_FAST,
                            )
                        });
                    transition.retarget(if *hovered { 1.0 } else { 0.0 }, now, reduce_motion);
                    cx.notify();
                });
            })
            .on_mouse_down(MouseButton::Left, select_handler)
            .child(div().flex_shrink_0().size(px(6.)).rounded(px(999.)).bg(dot));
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
        row = row.child(body);
        if !leaving {
            row = row.child(
                div()
                    .flex_shrink_0()
                    .opacity(tools_opacity)
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(more),
            );
        }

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
        for node in &nodes {
            tree = tree.child(self.render_workspace_row(weak, node, cx));
            if self.collapsed.contains(&node.workspace.id) {
                continue;
            }
            for session in &node.sessions {
                // 待删会话：退出动画播完（或 reduce_motion 立即）后不再占行。
                if let Some(pending) = self.pending_deletes.get(session.id.as_str()) {
                    if reduce_motion || pending.deleted_at.elapsed() >= ROW_EXIT_TOTAL {
                        continue;
                    }
                }
                tree = tree.child(self.render_session_row(
                    weak,
                    &node.workspace.id,
                    session,
                    window,
                    cx,
                ));
            }
            // 刚归档的行已从库里活动列表移出：退出动画期间继续在原工作区占位。
            let exiting_archives: Vec<Session> = self
                .pending_archives
                .values()
                .filter(|pending| {
                    pending.workspace_id == node.workspace.id
                        && !(reduce_motion || pending.archived_at.elapsed() >= ROW_EXIT_TOTAL)
                })
                .map(|pending| pending.session.clone())
                .collect();
            for session in exiting_archives {
                tree = tree.child(self.render_session_row(
                    weak,
                    &node.workspace.id,
                    &session,
                    window,
                    cx,
                ));
            }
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
                    .small()
                    .selected(self.import_open)
                    .tooltip("导入外部 Agent 会话")
                    .label("导入会话")
                    .icon(Icon::new(IconName::Import).size_3())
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
            .pt(px(6.))
            .pb(px(4.))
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
        let hover = cx.theme().muted.alpha(0.55);
        let count = self.archived_sessions.len();
        let expanded = self.archived_expanded;
        let toggle_weak = weak.clone();
        let toggle = probe(
            h_flex()
                .id("wb-archived-toggle")
                .w_full()
                .h(px(30.))
                .px_2()
                .gap_1()
                .items_center()
                .rounded(px(6.))
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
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
                        .text_color(muted)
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

    fn render_main_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;
        let typography = self.typography(cx);
        let title = match (self.active_node(), self.active_session()) {
            (Some(node), Some(session)) => format!("{} / {}", node.workspace.name, session.title),
            (Some(node), None) => node.workspace.name.clone(),
            _ => "工作台".to_string(),
        };
        let status = self
            .active_session()
            .map(|session| self.session_status(session))
            .unwrap_or(SessionStatus::Idle);
        let dot = match status {
            SessionStatus::Idle => muted,
            SessionStatus::Running => cx.theme().accent,
            SessionStatus::WaitingApproval => cx.theme().warning,
            SessionStatus::Error => cx.theme().danger,
        };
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
            h_flex()
                .flex_shrink_0()
                .gap_1()
                .items_center()
                .rounded(px(999.))
                .border_1()
                .border_color(muted.alpha(0.35))
                .px(px(6.))
                .py(px(1.))
                .child(Icon::new(gpui_kit::assets::IconName::GitBranch).size_3())
                .child(
                    div()
                        .text_size(px(typography.caption_size))
                        .text_color(muted)
                        .child(branch),
                )
                .into_any_element()
        });
        let new_session = {
            let weak = weak.clone();
            probe(
                Button::new("wb-header-new-session")
                    .ghost()
                    .small()
                    .disabled(self.active_workspace.is_none())
                    .tooltip("新建会话")
                    .icon(Icon::new(gpui_kit::assets::IconName::Plus).size(px(16.)))
                    .on_click(move |_, _, cx| {
                        let _ =
                            weak.update(cx, |view, cx| view.new_session_in_active_workspace(cx));
                    }),
                "wb-header-new-session",
            )
        };
        let terminal = {
            let weak = weak.clone();
            probe(
                Button::new("wb-header-terminal")
                    .ghost()
                    .small()
                    .tooltip("终端 ⌘J")
                    .icon(Icon::new(gpui_kit::assets::IconName::Terminal).size_4())
                    .on_click(move |_, window, cx| {
                        let _ = weak.update(cx, |view, cx| view.toggle_terminal(window, cx));
                    }),
                "wb-header-terminal",
            )
        };
        let context_toggle = {
            let weak = weak.clone();
            probe(
                Button::new("wb-header-context-panel")
                    .ghost()
                    .small()
                    .tooltip("上下文面板 ⌘⌥B")
                    .icon(Icon::new(gpui_kit::assets::IconName::PanelRight).size_4())
                    .on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |view, cx| view.toggle_context_panel(cx));
                    }),
                "wb-header-context-panel",
            )
        };
        let refresh = {
            let weak = weak.clone();
            probe(
                Button::new("wb-refresh")
                    .ghost()
                    .small()
                    .tooltip("刷新")
                    .icon(Icon::new(gpui_kit::assets::IconName::RefreshCw).size_4())
                    .on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.reload(cx);
                            cx.notify();
                        });
                    }),
                "wb-refresh",
            )
        };
        let harness = {
            let weak = weak.clone();
            probe(
                Button::new("wb-harness-toggle")
                    .ghost()
                    .small()
                    .selected(self.harness_open)
                    .tooltip("Harness 管理")
                    .icon(Icon::new(gpui_kit::assets::IconName::Wrench).size_4())
                    .on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |view, cx| view.toggle_harness_panel(cx));
                    }),
                "wb-harness-toggle",
            )
        };
        let split_control = self.render_split_control();
        let session_menu = {
            let weak = weak.clone();
            let session_id = self.active_session.clone();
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
                "原生分叉"
            };
            let menu_agents = self.agents.clone();
            let menu_disabled: HashSet<String> =
                self.agents_settings.disabled.iter().cloned().collect();
            let menu_probe_errors = self.agent_probe_errors.clone();
            let current_agent = self.composer_agent_id(cx);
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
            probe(
                Button::new("wb-header-session-menu")
                    .ghost()
                    .small()
                    .tooltip("会话操作")
                    .icon(Icon::new(IconName::Ellipsis).with_size(px(16.))),
                "wb-header-session-menu",
            )
            .dropdown_menu(move |menu, window, _| {
                let menu = menu.max_h(menu_max_height(window)).scrollable(true);
                let export = {
                    let weak_export = weak.clone();
                    let session_id_export = session_id.clone();
                    PopupMenuItem::new("导出为 Markdown")
                        .icon(Icon::new(IconName::FileDown).with_size(px(12.)))
                        .disabled(session_id_export.is_none())
                        .on_click(move |_, window, cx| {
                            let Some(session_id) = session_id_export.clone() else {
                                return;
                            };
                            let _ = weak_export.update(cx, |view, cx| {
                                view.export_session_markdown(&session_id, window, cx);
                            });
                        })
                };
                let import = {
                    let weak_import = weak.clone();
                    PopupMenuItem::element(move |_, _| {
                        probe(h_flex().gap_1().items_center(), "wb-header-import-sessions")
                            .child(Icon::new(IconName::Import).with_size(px(13.)))
                            .child("导入")
                            .into_any_element()
                    })
                    .checked(import_open)
                    .on_click(move |_, _, cx| {
                        let _ = weak_import.update(cx, |view, cx| view.toggle_import_panel(cx));
                    })
                };
                let worktree = {
                    let weak_worktree = weak.clone();
                    PopupMenuItem::element(move |_, _| {
                        probe(
                            h_flex().gap_1().items_center(),
                            "wb-header-worktree-session",
                        )
                        .child(Icon::new(IconName::GitBranch).with_size(px(13.)))
                        .child("在新 Worktree 中新建会话")
                        .into_any_element()
                    })
                    .disabled(!worktree_enabled)
                    .on_click(move |_, _, cx| {
                        let _ = weak_worktree
                            .update(cx, |view, cx| view.new_session_in_new_worktree(cx));
                    })
                };
                let native_fork = {
                    let weak_fork = weak.clone();
                    PopupMenuItem::element(move |_, _| {
                        probe(h_flex().gap_1().items_center(), "wb-header-native-fork")
                            .child(Icon::new(IconName::Split).with_size(px(13.)))
                            .child(fork_label)
                            .into_any_element()
                    })
                    .disabled(!fork_enabled)
                    .on_click(move |_, _, cx| {
                        let _ = weak_fork.update(cx, |view, cx| view.fork_session_native(cx));
                    })
                };
                let mut menu = menu
                    .item(export)
                    .separator()
                    .item(import)
                    .item(worktree)
                    .item(native_fork)
                    .separator();
                // 委派：列出已安装的 Agent，直接开始子会话（原顶栏委派下拉并入菜单）。
                let mut first_delegate = true;
                for agent in menu_agents.iter().filter(|agent| agent.installed) {
                    let weak_delegate = weak.clone();
                    let id = agent.id.clone();
                    let probe_this = first_delegate;
                    first_delegate = false;
                    let enabled = !menu_disabled.contains(&agent.id);
                    let label = agent_menu_label(
                        agent,
                        menu_probe_errors.get(&agent.id).map(String::as_str),
                    );
                    let text = format!("委派给 {label}");
                    menu = menu.item(
                        PopupMenuItem::element(move |_, _| {
                            let row = h_flex()
                                .gap_1()
                                .items_center()
                                .child(Icon::new(IconName::Split).with_size(px(13.)))
                                .child(text.clone());
                            if probe_this {
                                let slot = probe(
                                    h_flex().gap_1().items_center(),
                                    "wb-header-delegate-slot",
                                )
                                .child(Icon::new(IconName::Split).with_size(px(13.)))
                                .child(
                                    probe(div().flex().items_center(), "wb-header-delegate")
                                        .child(text.clone()),
                                );
                                slot.into_any_element()
                            } else {
                                row.into_any_element()
                            }
                        })
                        .disabled(!enabled)
                        .on_click(move |_, window, cx| {
                            let id = id.clone();
                            let _ = weak_delegate
                                .update(cx, |view, cx| view.start_delegation(id, window, cx));
                        }),
                    );
                }
                if first_delegate {
                    menu = menu.item(
                        PopupMenuItem::element(move |_, _| {
                            probe(h_flex().gap_1().items_center(), "wb-header-delegate-slot")
                                .child(Icon::new(IconName::Split).with_size(px(13.)))
                                .child(
                                    probe(div().flex().items_center(), "wb-header-delegate")
                                        .child("委派（没有可用的 Agent）"),
                                )
                                .into_any_element()
                        })
                        .disabled(true),
                    );
                }
                menu = menu.separator();
                // 交接：同样把原顶栏下拉展开为菜单项，保留当前 Agent 的禁用标记。
                let mut first_handoff = true;
                for agent in menu_agents
                    .iter()
                    .filter(|agent| agent.installed && !menu_disabled.contains(&agent.id))
                {
                    let weak_handoff = weak.clone();
                    let id = agent.id.clone();
                    let probe_this = first_handoff;
                    first_handoff = false;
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
                    menu = menu.item(
                        PopupMenuItem::element(move |_, _| {
                            let row = h_flex()
                                .gap_1()
                                .items_center()
                                .child(Icon::new(IconName::Split).with_size(px(13.)))
                                .child(label.clone());
                            if probe_this {
                                probe(row, "wb-header-handoff").into_any_element()
                            } else {
                                row.into_any_element()
                            }
                        })
                        .disabled(is_current || !can_handoff)
                        .on_click(move |_, window, cx| {
                            let id = id.clone();
                            let _ = weak_handoff
                                .update(cx, |view, cx| view.handoff_to_agent(id, window, cx));
                        }),
                    );
                }
                if first_handoff {
                    menu = menu.item(
                        PopupMenuItem::element(move |_, _| {
                            probe(h_flex().gap_1().items_center(), "wb-header-handoff")
                                .child(Icon::new(IconName::Split).with_size(px(13.)))
                                .child("交接（没有可用的 Agent）")
                                .into_any_element()
                        })
                        .disabled(true),
                    );
                }
                menu
            })
            .into_any_element()
        };
        h_flex()
            .h(px(HEADER_HEIGHT))
            .flex_shrink_0()
            .px(px(14.))
            .gap_2()
            .items_center()
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .items_center()
                    .child(div().flex_shrink_0().size(px(6.)).rounded(px(999.)).bg(dot))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(typography.subheading_size))
                            .line_height(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(foreground)
                            .child(title),
                    )
                    .children(branch_badge),
            )
            .child(new_session)
            .child(refresh)
            .child(harness)
            .child(context_toggle)
            .child(split_control)
            .child(terminal)
            .child(session_menu)
            .into_any_element()
    }

    /// 顶栏分屏控制：主窗格是分屏开关，紧凑窗格是关闭分屏。
    ///
    /// 回调直接以 `&mut App` 调用，不再包一层 `weak.update`：壳层的处理器会
    /// 更新同一个 `WorkbenchView`（同步分屏选中态 / 释放次窗格），嵌套租借会 panic。
    fn render_split_control(&self) -> AnyElement {
        if self.compact {
            let close = self.split_close.clone();
            return probe(
                Button::new("wb-header-split-close")
                    .ghost()
                    .small()
                    .tooltip("关闭分屏")
                    .icon(Icon::new(IconName::X).size_4())
                    .on_click(move |_, window, cx| {
                        if let Some(handler) = close.clone() {
                            handler(window, cx);
                        }
                    }),
                "wb-header-split-close",
            )
            .into_any_element();
        }
        let open = self.split_open;
        let toggle = self.split_toggle.clone();
        let hint = crate::shortcuts::shortcut_hint("toggle-workbench-split");
        let tooltip = if open {
            format!("关闭分屏 {hint}")
        } else {
            format!("分屏 {hint}")
        };
        probe(
            Button::new("wb-header-split")
                .ghost()
                .small()
                .selected(open)
                .tooltip(tooltip)
                .icon(Icon::new(IconName::Split).size_4())
                .on_click(move |_, window, cx| {
                    if let Some(handler) = toggle.clone() {
                        handler(window, cx);
                    }
                }),
            "wb-header-split",
        )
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
        let motion = !self.app_state.read(cx).reduce_motion() && self.window_active;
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
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let background = cx.theme().background;
        let motion = !self.app_state.read(cx).reduce_motion() && self.window_active;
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
                .gap_2()
                .pl(px(12.))
                .pr(px(8.))
                .py(px(8.))
                .rounded(px(10.))
                .border_1()
                .border_color(border)
                .bg(background)
                .shadow(vec![box_shadow(0., 8., 24., 0., black().opacity(0.18))])
                .child(Icon::new(IconName::Archive).size_3().text_color(muted))
                .child(
                    div()
                        .max_w(px(260.))
                        .truncate()
                        .text_size(px(13.))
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
        // `Enter` 的发送事件在输入框回调里拿不到窗口：这里补一次。
        // 放到渲染之后再发，避免在渲染中改另一个实体（输入框）的值。
        if self.pending_send {
            self.pending_send = false;
            cx.defer_in(window, |this, window, cx| this.send_prompt(window, cx));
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
            let transcript = self.render_transcript(weak, &session_id, &workspace_path, window, cx);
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
            let column = v_flex()
                .w_full()
                .flex_1()
                .min_h_0()
                .when_some(workflow_progress, |this, bar| this.child(bar))
                .when_some(subagent_bar, |this, bar| this.child(bar))
                .child(transcript)
                .child(questions)
                .child(approvals)
                .when_some(plan, |this, plan| this.child(plan))
                .when_some(find_bar, |this, bar| this.child(bar))
                .child(composer);
            let column = match self.chat_max_width(cx) {
                Some(max_width) => column.max_w(max_width).mx_auto(),
                None => column,
            };
            probe(v_flex().id("wb-chat"), "wb-chat")
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .child(column)
        }
        .into_any_element();
        // 交叉轴必须拉伸：`h_flex()` 默认 `items_center`，子项没有显式高度时
        // 只按内容测量，长对话会把整行顶出视口。
        let mut row = h_flex()
            .id("wb-main-row")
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
        if self.context_panel_open() {
            row = row.child(self.render_context_panel_handle(weak, cx));
            row = row.child(self.render_context_panel(weak, window, cx));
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
            tool_expanded: settings.tool_expanded,
        }
    }

    /// 回合结束且窗口不在前台时发一条系统通知。
    ///
    /// 只负责「通知设置」里已有的开关：前台不打扰、总开关、完成提示、静默。
    /// 会话标题取不到（例如已删除的工作区）时静默跳过，不补占位文案。
    fn notify_turn_finished(&self, session_id: &str, duration_ms: u64, cx: &mut Context<Self>) {
        let settings = self.app_state.read(cx).notification_settings();
        if !should_notify_turn_finished(&settings, self.window_active) {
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
        let request = NotificationRequest::new(
            title,
            format!("回合已完成 · {:.1}s", duration_ms as f64 / 1000.0),
        )
        .with_subtitle(workspace)
        .with_silent(settings.silent);
        // 「点击通知唤起主窗口」：平台点击回调在后台线程，只投递信号，
        // 唤起窗口回到渲染线程做（与插件通知同一套降级思路）。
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

    /// 右栏左侧 4px 拖拽把手。
    fn render_context_panel_handle(
        &self,
        _weak: &WeakEntity<Self>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let accent = cx.theme().primary;
        div()
            .id("wb-context-handle")
            .w(px(4.))
            .h_full()
            .flex_shrink_0()
            .cursor_col_resize()
            .hover(|style| style.bg(accent.alpha(0.45)))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::begin_panel_drag))
            .on_drag(WorkbenchDrag::Panel, |drag, _, _, cx| cx.new(|_| *drag))
            .into_any_element()
    }

    /// 对话流：贴底滚动 + 用户消息 / 助手正文 / 工具卡 / 提示。
    #[allow(clippy::too_many_arguments)]
    fn render_transcript(
        &mut self,
        weak: &WeakEntity<Self>,
        session_id: &str,
        workspace_path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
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
            return v_flex()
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
                .into_any_element();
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
            return div().flex_1().min_h_0().into_any_element();
        };
        // 贴底策略：内容变高不算用户上滚（max 变了、offset 没变），只有偏移
        // 真的被用户改动超过 1px 才重新判定。向上滚离底部必须暂停贴底，否则
        // 下一帧又被 `scroll_to_bottom` 拉回去，滚轮看起来「纹丝不动」。
        let offset = f32::from(chat.scroll.offset().y);
        let max = f32::from(chat.scroll.max_offset().y);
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

        let mut rows: Vec<AnyElement> = Vec::with_capacity(chat.blocks.len());
        for (index, block) in chat.blocks.iter().enumerate() {
            rows.push(render_block(
                weak,
                session_id,
                index,
                block,
                &palette,
                &self.delegations,
                &self.link_clicks,
                find_overlay.as_ref(),
                &copy_phases,
                reduce_motion,
                &typography,
                cx,
            ));
        }
        let scroll = chat.scroll.clone();
        // 会话大纲：从已加载的对话块提炼用户提示与助手标题 / 关键块；没有条目时如实隐藏。
        let outline = outline::build_outline(&chat.blocks);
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
            outline_visible.then(|| self.render_outline_panel(weak, &outline, now, cx));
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
            probe(
                div()
                    .id("wb-jump-latest")
                    .absolute()
                    .bottom(px(14.) - rise)
                    .right(px(22.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(999.))
                    .border_1()
                    .border_color(theme_border.alpha(0.7))
                    .bg(theme_background.alpha(0.94))
                    .px(px(11.))
                    .py(px(5.))
                    .cursor_pointer()
                    .opacity(opacity)
                    .hover(move |style| style.bg(theme_muted.alpha(0.9)))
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
                            .with_size(px(12.))
                            .text_color(theme_foreground),
                    )
                    .child(
                        div()
                            .text_size(px(typography.caption_size))
                            .text_color(theme_foreground)
                            .child("跳到最新"),
                    )
                    .when(unseen, move |this| {
                        this.child(
                            h_flex()
                                .items_center()
                                .gap(px(3.))
                                .child(div().size(px(6.)).rounded_full().bg(theme_primary))
                                .child(
                                    div()
                                        .text_size(px(typography.caption_size))
                                        .text_color(theme_primary)
                                        .child("新消息"),
                                ),
                        )
                    }),
                "wb-jump-latest",
            )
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
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        h_flex()
                            .id("wb-quote-selection")
                            .items_center()
                            .gap_2()
                            .rounded(px(999.))
                            .border_1()
                            .border_color(theme_border.alpha(0.7))
                            .bg(theme_background.alpha(0.96))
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
                            )),
                    ),
                "wb-quote-selection",
            )
            .into_any_element()
        });
        let weak_down = weak.clone();
        let session_down = session_id.to_string();
        let weak_up = weak.clone();
        let session_up = session_id.to_string();

        // 双层结构：外层是硬边界（固定剩余高度、裁切一切溢出、挂滚动条），
        // 内层才是滚动流。`relative` + 外层 `overflow_hidden`/`min_h_0` 是硬
        // 约束；内层 `absolute().inset_0()` 让它只跟随视口、不再参与父级内容
        // 测量，`overflow_y_scroll` 才有真实的滚动行程。
        probe(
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
            .px(px(18.))
            // 大纲轨道 / 展开侧栏占左侧一条固定车道：正文左内边距按同一进度预留，
            // 展开时消息右移让位，收起后回到窄轨留白，始终不压住正文与选区拖动。
            .when(outline_visible, |this| this.pl(px(outline_gutter)))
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
        .when_some(outline_panel, |this, panel| this.child(panel))
        .when_some(selection_pill, |this, pill| this.child(pill))
        .into_any_element()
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
        let accent = theme.accent;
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
                Icon::new(IconName::MessageCircleReply)
                    .with_size(px(14.))
                    .text_color(primary),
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
                    .rounded(px(4.))
                    .bg(primary.alpha(0.14))
                    .px(px(5.))
                    .py(px(1.))
                    .text_size(px(typography.caption_size))
                    .text_color(primary)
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
                    .px_2()
                    .py(px(6.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if selected {
                        primary.alpha(0.55)
                    } else {
                        border.alpha(0.55)
                    })
                    .bg(if selected {
                        primary.alpha(0.10)
                    } else {
                        surface.alpha(0.12)
                    })
                    .cursor_pointer()
                    .hover(move |style| style.bg(surface.alpha(0.35)))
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

        let mut card_el = v_flex()
            .id(SharedString::from(format!(
                "wb-question-card-{}",
                card.request_id
            )))
            .track_focus(&self.question_focus)
            .w_full()
            .rounded(px(10.))
            .border_1()
            .border_color(accent.alpha(0.35))
            .bg(surface.alpha(0.28))
            .px_3()
            .py_2()
            .gap_2()
            .opacity((entrance.progress * step_visual.progress).clamp(0.0, 1.0))
            .relative()
            .left(px(step_visual.offset))
            .top(px(entrance.offset))
            .child(header)
            .child(body);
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
        let muted = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;
        let accent = cx.theme().accent;
        let surface = cx.theme().muted.alpha(0.45);
        let mono = cx.theme().mono_font_family.clone();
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
                _ => warning,
            };
            let mut body = v_flex().w_full().gap_2();
            if let Some(command) = permission.command.clone() {
                let mut block = v_flex()
                    .w_full()
                    .gap_1()
                    .rounded(px(5.))
                    .bg(surface)
                    .px_2()
                    .py_1();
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
                        .child(command),
                );
                body = body.child(block);
            }
            let chips = approval::path_chips(&permission.paths);
            if !chips.is_empty() {
                let mut row = h_flex().w_full().gap_1().flex_wrap();
                for chip in &chips {
                    let mut chip_row = h_flex()
                        .items_center()
                        .gap(px(3.))
                        .rounded(px(4.))
                        .bg(muted.alpha(0.16))
                        .px(px(5.))
                        .py(px(1.))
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
                body = body.child(render_diff(
                    diff,
                    &danger,
                    &success,
                    &muted,
                    &accent,
                    &foreground,
                    &mono,
                    &typography,
                ));
            }
            let mut options = h_flex().w_full().gap_1().flex_wrap();
            for option in &permission.options {
                let weak = weak.clone();
                let request_id = permission.request_id.clone();
                let option_id = option.option_id.clone();
                // 作用域标签由引擎归一化（本次 / 本会话 / 始终），空串表示不标。
                let label = if option.scope.is_empty() {
                    option.name.clone()
                } else {
                    format!("{} · {}", option.name, option.scope)
                };
                let button = Button::new(SharedString::from(format!(
                    "wb-perm-{}-{}",
                    request_id, option_id
                )))
                .small()
                .accessibility_label(label.clone())
                .child(div().text_size(px(typography.ui_size)).child(label));
                let button = if option.allow {
                    button.primary()
                } else {
                    button
                };
                options = options.child(button.on_click(move |_, _, cx| {
                    let request_id = request_id.clone();
                    let option_id = option_id.clone();
                    let _ = weak.update(cx, |view, cx| {
                        view.respond_permission(request_id, option_id, cx)
                    });
                }));
            }
            let queue = permission.queue;
            cards.push(
                probe(
                    v_flex()
                        .id(SharedString::from(format!(
                            "wb-perm-card-{}",
                            permission.request_id
                        )))
                        .w_full()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(tone.alpha(0.45))
                        .bg(tone.alpha(0.07))
                        .px_3()
                        .py_2()
                        .gap_2()
                        .child(
                            h_flex()
                                .w_full()
                                .gap_2()
                                .items_center()
                                .child(
                                    Icon::new(gpui_kit::assets::IconName::Shield)
                                        .with_size(px(13.))
                                        .text_color(tone),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(typography.subheading_size))
                                        .line_height(px(20.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(permission.title.clone()),
                                )
                                .when(queue > 1, |element| {
                                    element.child(
                                        div()
                                            .text_size(px(typography.small_size))
                                            .text_color(muted)
                                            .child(format!("还有 {queue} 个待审批")),
                                    )
                                }),
                        )
                        .child(body)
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
        let accent = theme.accent;
        let success = theme.success;
        let border = theme.border;
        let surface = theme.muted;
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
            .rounded(px(9.))
            .border_1()
            .border_color(border.alpha(0.55))
            .bg(surface.alpha(0.28))
            .px(px(10.))
            .py(px(6.))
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
                        .text_color(accent),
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
                        "in_progress" => (None, accent, false, true),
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
            .rounded(px(9.))
            .border_1()
            .border_color(border.alpha(0.55))
            .bg(surface.alpha(0.28))
            .px(px(10.))
            .py(px(6.))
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
        let motion = !reduce_motion && self.window_active;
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
            let remove = probe_dynamic(
                div()
                    .id(SharedString::from(format!("wb-queue-remove-{id}")))
                    .size(px(18.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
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
            let card = probe_dynamic(
                h_flex()
                    .id(SharedString::from(format!("wb-queue-card-{id}")))
                    .w_full()
                    .items_center()
                    .gap_2()
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(border.alpha(0.5))
                    .bg(surface.alpha(0.35))
                    .child(
                        Icon::new(IconName::Clock)
                            .with_size(px(12.))
                            .text_color(primary.alpha(0.8)),
                    )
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
        let (primary, border, surface) = (palette.primary, palette.border, palette.surface);
        let border_color = if self.composer_focused {
            primary.alpha(0.55)
        } else {
            border.alpha(0.6)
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
        let model_label = choice_label(&models, settings.composer_model.as_deref(), "默认模型");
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
        let mode_label = mode_choice_label(&modes, current_mode, "默认模式");
        let effort_label = choice_label(&efforts, current_effort, "思考强度");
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
        let send_action = {
            let weak_down = weak.clone();
            let weak_up = weak.clone();
            let weak_out = weak.clone();
            let weak_leave = weak.clone();
            let weak_click = weak.clone();
            let button = Button::new("wb-composer-send")
                .primary()
                .small()
                .accessibility_label("发送")
                .child(div().text_size(px(typography.ui_size)).child("发送"))
                .icon(Icon::new(gpui_kit::assets::IconName::ArrowUp).size_3())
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
                });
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
                Button::new("wb-composer-stop")
                    .danger()
                    .small()
                    .accessibility_label("停止")
                    .child(div().text_size(px(typography.ui_size)).child("停止"))
                    .icon(Icon::new(gpui_kit::assets::IconName::Square).size_3())
                    .on_click(move |_, _, cx| {
                        let _ = weak_stop.update(cx, |view, cx| view.cancel_turn(cx));
                    }),
                "wb-composer-stop",
            );
            let mut row = h_flex().items_center().gap_1();
            if has_content {
                row = row.child(send_action);
            }
            row.child(stop).into_any_element()
        } else {
            send_action.into_any_element()
        };
        let send_menu = self.render_send_menu(weak, SendOrigin::Main, window, cx);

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
                    .gap_1p5()
                    .rounded(px(6.))
                    .border_l_2()
                    .border_color(primary.alpha(0.75))
                    .bg(primary.alpha(0.07))
                    .px(px(8.))
                    .py(px(4.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(typography.caption_size))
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
                if !shift_tab
                    && (!matches!(key, "escape" | "up" | "down" | "enter")
                        || modifiers.number_of_modifiers() != 0)
                {
                    return;
                }
                let handled = weak_keys
                    .update(cx, |view, cx| {
                        if shift_tab {
                            view.cycle_composer_mode(cx)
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
            .px(px(18.))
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
                    .rounded(px(10.))
                    .border_1()
                    .border_color(border_color)
                    .bg(surface.alpha(0.30))
                    .px(px(10.))
                    .py(px(8.))
                    .gap_1()
                    .when_some(attachment_chips, |this, chips| this.child(chips))
                    .when_some(quote_chip, |this, chip| this.child(chip))
                    .child(input)
                    .child({
                        let effort_menu = (!efforts.is_empty()).then(|| {
                            probe(
                                div().id("wb-composer-effort-slot").flex_shrink_0(),
                                "wb-composer-effort-slot",
                            )
                            .child(choice_menu(
                                "wb-composer-effort",
                                ChoiceMenuSpec {
                                    label: effort_label.clone(),
                                    choices: efforts.clone(),
                                    current: settings.composer_effort.clone(),
                                    session_id: Some(session_id.to_string()),
                                    kind: OptionKind::Effort,
                                    loading: probing,
                                    note: probe_note.clone(),
                                    alert: false,
                                },
                                weak.clone(),
                                |settings, value| settings.composer_effort = value,
                                cx,
                            ))
                            .into_any_element()
                        });
                        let model_menu = self.render_model_menu(
                            ChoiceMenuSpec {
                                label: model_label,
                                choices: models,
                                current: settings.composer_model.clone(),
                                session_id: Some(session_id.to_string()),
                                kind: OptionKind::Model,
                                loading: probing,
                                note: probe_note.clone(),
                                alert: false,
                            },
                            weak,
                            window,
                            cx,
                        );
                        h_flex()
                            .w_full()
                            .gap_1()
                            .items_center()
                            .child(model_menu)
                            .when_some(effort_menu, |this, effort| this.child(effort))
                            .child(choice_menu(
                                "wb-composer-mode",
                                ChoiceMenuSpec {
                                    label: mode_label,
                                    choices: modes,
                                    current: settings.composer_mode.clone(),
                                    session_id: Some(session_id.to_string()),
                                    kind: OptionKind::Mode,
                                    loading: probing,
                                    note: probe_note,
                                    alert: mode_alert,
                                },
                                weak.clone(),
                                |settings, value| settings.composer_mode = value,
                                cx,
                            ))
                            .child(div().flex_1())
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

    /// 收起模型浮层并驱动形态过渡：关闭时先渐出再卸载，不瞬灭。
    fn close_model_menu(&mut self, cx: &mut Context<Self>) {
        self.model_menu_open = false;
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        self.model_menu_presence
            .set_open(false, Instant::now(), reduce_motion);
        cx.notify();
    }

    /// 清空模型过滤框并回到列表顶部：重新打开或选完一项都从干净的列表开始。
    pub(super) fn clear_model_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.model_filter
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.model_menu_scroll.set_offset(point(px(0.), px(0.)));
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
        let query = self.model_filter.read(cx).value().to_string();
        let show_filter = models.len() > MODEL_FILTER_THRESHOLD;
        let cap = menu_max_height(window);
        let list_cap = if show_filter {
            (cap - px(MODEL_FILTER_HEIGHT)).max(px(120.))
        } else {
            cap
        };
        let (muted, accent, hover) = {
            let theme = cx.theme();
            (
                theme.muted_foreground,
                theme.accent,
                theme.muted.alpha(0.45),
            )
        };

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
        let menu_motion = !reduce_motion && self.window_active;
        let menu_seq = self.model_menu_seq;

        let panel = if menu_visible {
            let filtered = filter_choices(&models, &query);
            let mut rows: Vec<AnyElement> = Vec::with_capacity(filtered.len() + 2);
            if query.trim().is_empty() {
                let weak = weak.clone();
                let session = session_id.clone();
                rows.push(
                    model_row(
                        "wb-model-default",
                        "默认",
                        None,
                        current.is_none(),
                        hover,
                        accent,
                        muted,
                    )
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        let session = session.clone();
                        let _ = weak.update(cx, |view, cx| {
                            view.clear_model_filter(window, cx);
                            view.set_composer_pref(cx, |settings| settings.composer_model = None);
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
                    .into_any_element(),
                );
            }
            if loading {
                rows.push(menu_note_row("正在加载模型列表…", muted));
            } else if models.is_empty() {
                let text = note
                    .as_deref()
                    .map(menu_note)
                    .unwrap_or_else(|| "该 Agent 使用默认配置，未暴露切换项".to_string());
                rows.push(menu_note_row(&text, muted));
            } else if filtered.is_empty() {
                rows.push(menu_note_row("没有匹配的模型", muted));
            }
            for (index, choice) in filtered.iter().enumerate() {
                let weak = weak.clone();
                let session = session_id.clone();
                let value = choice.id.clone();
                let checked = current.as_deref() == Some(choice.id.as_str());
                let meta = (choice.name != choice.id).then_some(choice.id.as_str());
                rows.push(
                    model_row(
                        format!("wb-model-{index}"),
                        &choice.name,
                        meta,
                        checked,
                        hover,
                        accent,
                        muted,
                    )
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        let value = value.clone();
                        let session = session.clone();
                        let _ = weak.update(cx, |view, cx| {
                            view.clear_model_filter(window, cx);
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
                    .into_any_element(),
                );
            }

            // 菜单项错峰入场（A9）：代次只在打开时推进，普通重绘不重播。
            let rows: Vec<AnyElement> = rows
                .into_iter()
                .enumerate()
                .map(|(index, row)| {
                    crate::motion::animated_stagger_item(
                        crate::motion::transition_id("wb-model-row", &index.to_string(), menu_seq),
                        index,
                        menu_motion,
                        row,
                    )
                })
                .collect();

            // 滚轮要真的滚列表：外层 `relative()` 只挂滚动条，内层才是滚动容器
            // （`max_h` + `overflow_y_scroll` + `track_scroll` 一个都不能少）。
            let list = v_flex()
                .id("wb-model-list-shell")
                .relative()
                .w_full()
                .vertical_scrollbar(&self.model_menu_scroll)
                .child(
                    v_flex()
                        .id("wb-model-list")
                        .w_full()
                        .max_h(list_cap)
                        .overflow_y_scroll()
                        .track_scroll(&self.model_menu_scroll)
                        .gap_0p5()
                        .children(rows),
                );

            // 面板形态过渡（A9 `clip-path` 展开的近似）：淡入 + 自锚点上方 6px 落位。
            // 宽度同时自 94% 展开（近似 `scale(0.94) → 1`）：只作用于这一个小面板。
            let mut panel = v_flex()
                .w(px(280. * (0.94 + 0.06 * menu_progress)))
                .gap_1p5()
                .relative()
                .top(crate::motion::presence_offset(menu_progress))
                .opacity(crate::motion::presence_opacity(menu_progress));
            if show_filter {
                panel = panel.child(Input::new(&self.model_filter).small().w_full());
            }
            Some(panel.child(list))
        } else {
            None
        };

        let has_filter = show_filter;
        let weak_open = weak.clone();
        let trigger = Button::new("wb-composer-model-trigger")
            .max_w(px(260.))
            .ghost()
            .small()
            .accessibility_label(label.clone())
            .child(div().text_size(px(13.)).child(label))
            .dropdown_caret(true);
        // 和其他浮层一样锚在按钮上方：Composer 贴底，上方才有空间放列表。
        let mut popover = Popover::new("wb-composer-model")
            .anchor(Anchor::BottomLeft)
            .offset(px(6.))
            .open(menu_visible)
            .on_open_change(move |open, window, cx| {
                let open = *open;
                let _ = weak_open.update(cx, |view, cx| {
                    view.model_menu_open = open;
                    let reduce_motion = view.app_state.read(cx).reduce_motion();
                    view.model_menu_presence
                        .set_open(open, Instant::now(), reduce_motion);
                    if open {
                        view.model_menu_seq = view.model_menu_seq.wrapping_add(1);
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
                    .text_size(px(12.))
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
        // 代码块右上角常驻语言与复制按钮，顶部留出与默认语言标签一致的空间。
        .with_code_block(
            StyleRefinement::default()
                .pt(px(28.))
                .text_size(px(typography.code_size))
                .line_height(relative(typography.code_line_height)),
        )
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
    palette: &TokenPalette,
    delegations: &HashMap<String, DelegationCard>,
    link_clicks: &Arc<Mutex<Vec<(String, String)>>>,
    find: Option<&FindOverlay<'_>>,
    copy_phases: &HashMap<CopyTarget, CopyPhase>,
    reduce_motion: bool,
    typography: &Typography,
    cx: &mut Context<WorkbenchView>,
) -> AnyElement {
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let mono = theme.mono_font_family.clone();
    let element: AnyElement = match block {
        Block::User { text, .. } => {
            let highlight = find.and_then(|overlay| overlay.highlight(index, FindField::UserText));
            let body = match highlight {
                Some(highlight) => div()
                    .text_size(px(typography.thread_prose_size))
                    .line_height(relative(typography.prose_user_line_height))
                    .font_family(typography.prose_font_family.clone())
                    .child(highlighted_styled_text(
                        text,
                        &highlight,
                        typography.prose_font_family.clone(),
                        theme.foreground,
                        theme.warning.alpha(0.30),
                        theme.warning.alpha(0.75),
                    )),
                None => div()
                    .text_size(px(typography.thread_prose_size))
                    .line_height(relative(typography.prose_user_line_height))
                    .font_family(typography.prose_font_family.clone())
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
                    .max_w(px(600.))
                    .rounded(px(9.))
                    .bg(theme.muted.alpha(0.40))
                    .px_3()
                    .py_2()
                    .child(body),
                move || format!("wb-user-bubble-{index}"),
            );
            let weak_fork = weak.clone();
            let target = CopyTarget::UserMessage { block: index };
            let phase = copy_phases.get(&target).copied().unwrap_or(CopyPhase::Idle);
            let weak_copy = weak.clone();
            let session_copy = session_id.to_string();
            let copy_button = copy_action::copy_button(
                CopyButtonSpec {
                    id: SharedString::from(format!("wb-copy-{index}")),
                    idle_label: "复制消息",
                    phase,
                    show_text: false,
                    show_idle_text: false,
                    enabled: copy_action::has_copyable_text(text),
                    compact: true,
                    icon_size: px(12.),
                    palette,
                    reduce_motion,
                },
                move |_window, cx| {
                    let _ = weak_copy.update(cx, |view, cx| {
                        view.apply_copy_target(&session_copy, target, None, cx);
                    });
                },
            )
            .absolute()
            .right(px(0.))
            .bottom(px(6.))
            .opacity(if phase == CopyPhase::Idle { 0. } else { 1. })
            .group_hover("wb-user-msg", |style| style.opacity(1.));
            let mut row = h_flex()
                .group("wb-user-msg")
                .relative()
                .w_full()
                .justify_end()
                // 右侧留一条窄槽给悬浮出现的复制 / 分叉图标：贴边、不压正文。
                .pr(px(16.))
                .child(bubble)
                .child(probe_dynamic(copy_button, move || {
                    format!("wb-copy-{index}")
                }));
            row = row.child(probe_dynamic(
                div()
                    .id(SharedString::from(format!("wb-fork-{index}")))
                    .absolute()
                    .right(px(0.))
                    .bottom(px(24.))
                    .text_size(px(12.))
                    .text_color(muted)
                    .cursor_pointer()
                    .opacity(0.)
                    .group_hover("wb-user-msg", |style| style.opacity(1.))
                    .hover(|style| style.text_color(theme.foreground))
                    .on_click(move |_, _, cx: &mut App| {
                        let _ = weak_fork.update(cx, |view, cx| {
                            view.fork_session_at_block(index, cx);
                        });
                    })
                    .child(gpui_kit::assets::IconName::Split),
                move || format!("wb-fork-{index}"),
            ));
            probe_dynamic(row, move || format!("wb-user-row-{index}")).into_any_element()
        }
        Block::Assistant(assistant) => {
            let mut column = v_flex().w_full().gap_2().group("wb-assistant-msg");
            if !assistant.thinking.is_empty() {
                let open = assistant.thinking_open;
                let caret = if open {
                    gpui_kit::assets::IconName::ChevronDown
                } else {
                    gpui_kit::assets::IconName::ChevronRight
                };
                let label = if assistant.streaming {
                    "思考中…".to_string()
                } else if assistant.duration_ms > 0 {
                    format!("思考 · {:.1}s", assistant.duration_ms as f64 / 1000.0)
                } else {
                    "思考".to_string()
                };
                let weak_toggle = weak.clone();
                let mut thinking = v_flex().w_full().gap_1().child(
                    h_flex()
                        .id(SharedString::from(format!("wb-think-{index}")))
                        .w_full()
                        .gap_1()
                        .items_center()
                        .cursor_pointer()
                        .text_size(px(typography.caption_size))
                        .text_color(muted)
                        .on_click(move |_, _, cx: &mut App| {
                            let _ = weak_toggle.update(cx, |view, cx| {
                                view.toggle_thinking_at(index);
                                cx.notify();
                            });
                        })
                        .child(Icon::new(caret).with_size(px(11.)).text_color(muted))
                        .child(label),
                );
                if open {
                    thinking = thinking.child(
                        div()
                            .w_full()
                            .pl_4()
                            .text_size(px(typography.small_size))
                            .line_height(relative(typography.prose_line_height))
                            .text_color(muted)
                            .child(assistant.thinking.clone()),
                    );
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
                // 助手正文走 GPUI 的 TextView：Markdown 链接真实可点（经
                // `on_link_click` 进确认框，绝不直接打开），正文与用户消息一样
                // 参与窗口级文本选区，供「引用到输入框」读取真实选中文本。
                let markdown_style =
                    assistant_markdown_style(palette, theme.mode.is_dark(), typography);
                let code_caption_size = typography.caption_size;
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
                                    "wb-md-{}-{session_id}-{index}",
                                    weak.entity_id().as_u64()
                                )),
                                assistant.text.clone(),
                            )
                            .w_full()
                            .style(markdown_style)
                            .selectable(true)
                            .code_block_actions(move |code_block, _window, _cx| {
                                let code = code_block.code();
                                let key = code_block
                                    .span
                                    .map(|span| span.start as u64)
                                    .unwrap_or_else(|| copy_action::stable_text_key(&code));
                                let target = CopyTarget::CodeBlock { block: index, key };
                                let phase =
                                    code_phases.get(&target).copied().unwrap_or(CopyPhase::Idle);
                                let weak_click = weak_code.clone();
                                let session_click = code_session.clone();
                                let code_click = code.clone();
                                let button = copy_action::copy_button(
                                    CopyButtonSpec {
                                        id: SharedString::from(format!(
                                            "wb-code-copy-{index}-{key}"
                                        )),
                                        idle_label: "复制代码",
                                        phase,
                                        show_text: true,
                                        show_idle_text: true,
                                        enabled: copy_action::has_copyable_text(&code),
                                        compact: false,
                                        icon_size: px(12.),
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
                                            .text_size(px(code_caption_size))
                                            .text_color(code_palette.muted)
                                            .child(lang),
                                    );
                                }
                                actions.child(probe_dynamic(button, move || {
                                    format!("wb-code-copy-{index}")
                                }))
                            })
                            .on_link_click(move |url, event, _, cx| {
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
                                let mut queue = clicks
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                queue.push((session.clone(), url));
                                cx.refresh_windows();
                            }),
                        ),
                );
            }
            if let Some(usage) = assistant.usage.as_ref() {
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
                column = column.child(
                    div()
                        .text_size(px(typography.caption_size))
                        .text_color(muted)
                        .child(parts.join(" · ")),
                );
            }
            let weak_fork = weak.clone();
            let target = CopyTarget::AssistantMessage { block: index };
            let phase = copy_phases.get(&target).copied().unwrap_or(CopyPhase::Idle);
            let weak_copy = weak.clone();
            let session_copy = session_id.to_string();
            let copy_button = copy_action::copy_button(
                CopyButtonSpec {
                    id: SharedString::from(format!("wb-assistant-copy-{index}")),
                    idle_label: "复制回复",
                    phase,
                    show_text: true,
                    show_idle_text: true,
                    enabled: copy_action::has_copyable_text(&assistant.text),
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
            )
            .opacity(if phase == CopyPhase::Idle { 0. } else { 1. })
            .group_hover("wb-assistant-msg", |style| style.opacity(1.));
            column = column.child(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    .items_center()
                    .child(probe_dynamic(copy_button, move || {
                        format!("wb-assistant-copy-{index}")
                    }))
                    .child(probe_dynamic(
                        div()
                            .id(SharedString::from(format!("wb-fork-{index}")))
                            .text_size(px(typography.caption_size))
                            .text_color(muted)
                            .cursor_pointer()
                            .opacity(0.)
                            .group_hover("wb-assistant-msg", |style| style.opacity(1.))
                            .hover(|style| style.text_color(theme.foreground))
                            .on_click(move |_, _, cx: &mut App| {
                                let _ = weak_fork.update(cx, |view, cx| {
                                    view.fork_session_at_block(index, cx);
                                });
                            })
                            .child("分叉"),
                        move || format!("wb-fork-{index}"),
                    )),
            );
            probe_dynamic(column, move || format!("wb-assistant-block-{index}")).into_any_element()
        }
        Block::Tool { view, expanded } => {
            let status_color = match view.status.as_str() {
                "completed" => theme.success,
                "failed" => theme.danger,
                _ => theme.primary,
            };
            let caret = if *expanded {
                gpui_kit::assets::IconName::ChevronDown
            } else {
                gpui_kit::assets::IconName::ChevronRight
            };
            let weak_toggle = weak.clone();
            let mut card = v_flex()
                .id(SharedString::from(format!("wb-tool-{}-{index}", view.id)))
                .w_full()
                .rounded(px(8.))
                .border_1()
                .border_color(theme.border.alpha(0.7))
                .bg(theme.muted.alpha(0.18))
                .px_2()
                .py_1()
                .gap_1()
                .child(
                    h_flex()
                        .id(SharedString::from(format!("wb-tool-head-{index}")))
                        .w_full()
                        .gap_2()
                        .items_center()
                        .cursor_pointer()
                        .on_click(move |_, _, cx: &mut App| {
                            let _ = weak_toggle.update(cx, |view, cx| {
                                view.toggle_tool_at(index);
                                cx.notify();
                            });
                        })
                        .child(
                            Icon::new(tool_icon(&view.kind))
                                .with_size(px(12.))
                                .text_color(muted),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(typography.ui_size))
                                .font_weight(FontWeight::MEDIUM)
                                .child(view.title.clone()),
                        )
                        .when_some(view.plugin_name.clone(), |element, plugin| {
                            element.child(
                                h_flex()
                                    .flex_shrink_0()
                                    .gap_1()
                                    .items_center()
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(theme.primary.alpha(0.25))
                                    .bg(theme.primary.alpha(0.08))
                                    .px(px(5.))
                                    .py(px(1.))
                                    .child(
                                        div()
                                            .text_size(px(typography.caption_size))
                                            .text_color(theme.primary)
                                            .child(format!("via {plugin}")),
                                    ),
                            )
                        })
                        .when_some(view.tool_name.clone(), |element, tool| {
                            element.child(
                                div()
                                    .flex_shrink_0()
                                    .max_w(px(180.))
                                    .truncate()
                                    .text_size(px(typography.caption_size))
                                    .font_family(mono.clone())
                                    .text_color(muted)
                                    .child(tool),
                            )
                        })
                        .when_some(view.duration_ms, |element, ms| {
                            element.child(
                                div()
                                    .text_size(px(typography.caption_size))
                                    .text_color(muted)
                                    .child(format!("{:.1}s", ms as f64 / 1000.0)),
                            )
                        })
                        .child(div().size(px(6.)).rounded_full().bg(status_color))
                        .child(Icon::new(caret).with_size(px(11.)).text_color(muted)),
                );
            if *expanded {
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
                let mut details = v_flex().w_full().gap_1();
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
                        &theme.accent,
                        &theme.foreground,
                        &mono,
                        typography,
                    ));
                }
                card = card.child(details);
            }
            card.into_any_element()
        }
        Block::Delegation { id } => {
            render_delegation_card(weak, id, delegations.get(id), typography, cx)
        }
        Block::Notice { text } => h_flex()
            .w_full()
            .gap_1()
            .items_start()
            .child(
                Icon::new(gpui_kit::assets::IconName::Info)
                    .with_size(px(11.))
                    .text_color(muted),
            )
            .child(
                div()
                    .flex_1()
                    .text_size(px(typography.small_size))
                    .text_color(muted)
                    .child(text.clone()),
            )
            .into_any_element(),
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
                .size(px(7.))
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
                .rounded(px(4.))
                .bg(accent.alpha(0.12))
                .px(px(5.))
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

    let mut body = v_flex()
        .w_full()
        .rounded(px(9.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.muted.alpha(0.25))
        .px_3()
        .py_2()
        .gap_1()
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .items_center()
                .child(
                    Icon::new(gpui_kit::assets::IconName::Split)
                        .with_size(px(11.))
                        .text_color(muted),
                )
                .child(
                    div()
                        .text_size(px(typography.small_size))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("委派 · {agent_name}")),
                )
                .child(
                    div()
                        .rounded(px(4.))
                        .bg(color.alpha(0.12))
                        .px(px(5.))
                        .py(px(1.))
                        .text_size(px(typography.caption_size))
                        .text_color(color)
                        .child(label),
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
                .rounded(px(5.))
                .bg(surface.alpha(0.35))
                .px_2()
                .py_1()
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
        .gap(px(3.))
        .rounded(px(4.))
        .bg(color.alpha(0.16))
        .border_1()
        .border_color(color.alpha(0.35))
        .px(px(5.))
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

/// 下拉选项类别 → 首页胶囊的形态代次槽位。
pub(super) fn option_chip(kind: OptionKind) -> OptionChip {
    match kind {
        OptionKind::Model => OptionChip::Model,
        OptionKind::Mode => OptionChip::Mode,
        OptionKind::Effort => OptionChip::Effort,
    }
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
    /// 这是模型 / 模式 / 思考强度选择器。
    pub(super) kind: OptionKind,
    /// 该 Agent 正在探测：下拉里如实说「正在加载」。
    pub(super) loading: bool,
    /// 探测失败原因：下拉里说清为什么没有可选项。
    pub(super) note: Option<String>,
    /// 当前模式是完全访问：按钮与对应菜单项用警示红（Kettu `tone: 'alert'`）。
    pub(super) alert: bool,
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

/// Composer 控制条上的选择器胶囊：点开列出 Agent 自报的候选。
///
/// 选中即落设置，并立刻把 `session/set_model` / `session/set_mode` 下发给
/// 当前会话（会话还没握手时引擎会把它记在槽里，首轮握手后应用）。
/// 空列表不是自说自话的空白下拉：正在探测就说「正在加载」，协议不暴露切换项
/// 就说清「使用默认配置」，点开永远有反馈。
pub(super) fn choice_menu(
    id: &'static str,
    spec: ChoiceMenuSpec,
    weak: WeakEntity<WorkbenchView>,
    apply: fn(&mut WorkbenchSettings, Option<String>),
    cx: &App,
) -> AnyElement {
    let session = spec.session_id.clone();
    let kind = spec.kind;
    let danger = cx.theme().danger;
    let loading_label = match kind {
        OptionKind::Model => "正在加载模型列表…",
        OptionKind::Mode => "正在加载模式列表…",
        OptionKind::Effort => "正在加载思考强度列表…",
    };
    let button = Button::new(id).small();
    let button = if spec.alert {
        // 完全访问：按钮文字与图标用警示红，悬停铺一层淡红（Kettu `data-tone="alert"`）。
        button.custom(
            ButtonCustomVariant::new(cx)
                .foreground(danger)
                .hover(danger.alpha(0.08))
                .active(danger.alpha(0.14)),
        )
    } else {
        button.ghost()
    };
    button
        // 底栏宽度有限：长模型 / 长模式名在按钮上截断，把位置留给发送键。
        .max_w(px(match kind {
            OptionKind::Model => 260.0,
            OptionKind::Mode => 180.0,
            OptionKind::Effort => 120.0,
        }))
        .accessibility_label(spec.label.clone())
        .child(div().text_size(px(13.)).child(spec.label))
        .dropdown_caret(true)
        .dropdown_menu(move |menu, window, _| {
            let menu = menu.item(
                PopupMenuItem::new("默认")
                    .checked(spec.current.is_none())
                    .on_click({
                        let weak = weak.clone();
                        let session = session.clone();
                        move |_, _, cx| {
                            let session = session.clone();
                            let _ = weak.update(cx, |view, cx| {
                                view.set_composer_pref(cx, |settings| apply(settings, None));
                                view.apply_session_option(
                                    cx,
                                    session.clone(),
                                    kind,
                                    OptionChange::Clear,
                                );
                                view.home.bump_option_morph(option_chip(kind));
                                cx.notify();
                            });
                        }
                    }),
            );
            let menu = if spec.loading {
                menu.item(PopupMenuItem::label(loading_label))
            } else if spec.choices.is_empty() {
                let note = spec
                    .note
                    .as_deref()
                    .map(menu_note)
                    .unwrap_or_else(|| "该 Agent 使用默认配置，未暴露切换项".to_string());
                menu.item(PopupMenuItem::label(note))
            } else {
                spec.choices.iter().fold(menu, |menu, choice| {
                    let weak = weak.clone();
                    let session = session.clone();
                    let value = choice.id.clone();
                    let checked = spec.current.as_deref() == Some(choice.id.as_str());
                    let display = if kind == OptionKind::Mode {
                        mode_option_label(choice)
                    } else {
                        choice.name.clone()
                    };
                    let item = if kind == OptionKind::Mode && is_full_access_look(&choice.id) {
                        let name = display.clone();
                        PopupMenuItem::element(move |_, _| {
                            h_flex()
                                .gap_1()
                                .items_center()
                                .text_color(danger)
                                .child(
                                    Icon::new(IconName::TriangleAlert)
                                        .size_3()
                                        .text_color(danger),
                                )
                                .child(name.clone())
                        })
                    } else {
                        PopupMenuItem::new(display)
                    };
                    menu.item(item.checked(checked).on_click(move |_, _, cx| {
                        let value = value.clone();
                        let session = session.clone();
                        let _ = weak.update(cx, |view, cx| {
                            view.set_composer_pref(cx, |settings| {
                                apply(settings, Some(value.clone()))
                            });
                            view.apply_session_option(
                                cx,
                                session.clone(),
                                kind,
                                OptionChange::Set(value.clone()),
                            );
                            view.home.bump_option_morph(option_chip(kind));
                            cx.notify();
                        });
                    }))
                })
            };
            // 限高 + 菜单自身滚动：模式列表再长也不会撑出窗口。
            menu.scrollable(true).max_h(menu_max_height(window))
        })
        .into_any_element()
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

/// 模型浮层里的一行：左勾选、名称、灰色 ID。
pub(super) fn model_row(
    id: impl Into<ElementId>,
    label: &str,
    meta: Option<&str>,
    checked: bool,
    hover: Hsla,
    accent: Hsla,
    muted: Hsla,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .w_full()
        .gap_2()
        .items_center()
        .rounded(px(5.))
        .px(px(8.))
        .py(px(5.))
        .cursor_pointer()
        .hover(move |this| this.bg(hover))
        .when(checked, |this| this.bg(accent.alpha(0.10)))
        .child(div().w(px(14.)).flex_shrink_0().when(checked, |this| {
            this.child(
                Icon::new(gpui_kit::assets::IconName::Check)
                    .size_3()
                    .text_color(accent),
            )
        }))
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
            accent: theme.accent,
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
            chips.push(
                h_flex()
                    .gap_1()
                    .items_center()
                    .rounded(px(5.))
                    .border_1()
                    .border_color(border.alpha(0.55))
                    .bg(hover)
                    .px(px(6.))
                    .py(px(2.))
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
                            .icon(Icon::new(gpui_kit::assets::IconName::X).size_2())
                            .on_click(move |_, _, cx| {
                                let _ = weak.update(cx, |view, cx| {
                                    view.attached_files.remove(index);
                                    cx.notify();
                                });
                            }),
                    )
                    .into_any_element(),
            );
        }
        for (index, image) in self.attached_images.iter().enumerate() {
            let weak = weak.clone();
            chips.push(
                h_flex()
                    .gap_1()
                    .items_center()
                    .rounded(px(5.))
                    .border_1()
                    .border_color(border.alpha(0.55))
                    .bg(hover)
                    .px(px(6.))
                    .py(px(2.))
                    .child(Icon::new(gpui_kit::assets::IconName::Image).size_2())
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
                            .icon(Icon::new(gpui_kit::assets::IconName::X).size_2())
                            .on_click(move |_, _, cx| {
                                let _ = weak.update(cx, |view, cx| {
                                    view.attached_images.remove(index);
                                    cx.notify();
                                });
                            }),
                    )
                    .into_any_element(),
            );
        }
        Some(
            probe(
                h_flex()
                    .id("wb-attachment-chips")
                    .w_full()
                    .gap_2()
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
            accent,
            subtitle,
            ..
        } = *palette;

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
                    .rounded(px(5.))
                    .px(px(8.))
                    .py(px(5.))
                    .when(active, |this| this.bg(accent.alpha(0.10)))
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
        Some(
            deferred(
                div()
                    .id("wb-mention-popover")
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_full()
                    .mb(px(6.))
                    .max_h(px(220.))
                    .overflow_y_scroll()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(border.alpha(0.7))
                    .bg(panel_bg)
                    .p_1()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .children(rows),
            )
            .into_any_element(),
        )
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
            accent,
            subtitle,
            ..
        } = *palette;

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
                    .rounded(px(5.))
                    .px(px(8.))
                    .py(px(5.))
                    .when(active, |this| this.bg(accent.alpha(0.10)))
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
            deferred(probe(
                div()
                    .id("wb-slash-popover")
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_full()
                    .mb(px(6.))
                    .max_h(px(220.))
                    .overflow_y_scroll()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(border.alpha(0.7))
                    .bg(panel_bg)
                    .p_1()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .children(rows),
                "wb-slash-popover",
            ))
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

        if !cx.has_active_drag() {
            self.terminal_drag_origin = None;
            self.context_panel_drag_origin = None;
        }
        self.drain_link_clicks();

        // 首页（空会话草稿）不显示会话顶栏与终端条：Kettu 的起始页是一整块主区。
        // 会话有内容后两者自动回来，不额外存开关状态。紧凑窗格始终保留顶栏，
        // 分屏打开时主窗格也保留顶栏，让关闭分屏按钮在新建对话页也可用。
        let home_active = self.home_view_active();
        let header =
            (!home_active || self.compact || self.split_open).then(|| self.render_main_header(cx));
        let body = self.render_main_body(&weak, window, cx);
        let drawer = (!home_active).then(|| self.render_terminal_drawer(&weak, cx));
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
            .when_some(header, |this, header| this.child(header))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(body),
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
        PopupMenuItem::element(move |_, _| {
            h_flex()
                .items_center()
                .gap_1()
                .text_color(danger)
                .child(Icon::new(IconName::Trash).size_3().text_color(danger))
                .child("删除")
        })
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
mod tests {
    use super::{command_matches, filter_choices, selection_text, slash_trigger};
    use melody_core::NotificationSettings;

    fn choice(id: &str, name: &str) -> melody_engine::SessionChoice {
        melody_engine::SessionChoice {
            id: id.to_string(),
            name: name.to_string(),
        }
    }

    #[test]
    fn filter_choices_matches_name_or_id_case_insensitively() {
        let choices = vec![
            choice("claude-sonnet-4", "Claude Sonnet 4"),
            choice("gpt-5.1", "GPT-5.1"),
            choice("qwen3-coder", "Qwen3 Coder"),
        ];
        assert_eq!(filter_choices(&choices, "").len(), 3);
        assert_eq!(filter_choices(&choices, "   ").len(), 3);
        assert_eq!(filter_choices(&choices, "SONNET").len(), 1);
        assert_eq!(filter_choices(&choices, "gpt").len(), 1);
        // ID 里有、展示名里没有的片段也能命中。
        assert_eq!(filter_choices(&choices, "coder").len(), 1);
        assert_eq!(filter_choices(&choices, "5.1").len(), 1);
        assert!(filter_choices(&choices, "no-such-model").is_empty());
    }

    #[test]
    fn completion_notification_gates_on_settings_and_focus() {
        let mut settings = NotificationSettings {
            enabled: true,
            notify_on_complete: false,
            silent: false,
            activate_on_click: true,
        };
        // 完成提示关着：后台也不发。
        assert!(!super::should_notify_turn_finished(&settings, false));
        settings.notify_on_complete = true;
        assert!(super::should_notify_turn_finished(&settings, false));
        // 窗口在前台：不打扰。
        assert!(!super::should_notify_turn_finished(&settings, true));
        // 总开关关掉：前台后台都不发。
        settings.enabled = false;
        assert!(!super::should_notify_turn_finished(&settings, false));
        // 静默只影响提示音，仍然发送。
        settings.enabled = true;
        settings.silent = true;
        assert!(super::should_notify_turn_finished(&settings, false));
    }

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

    #[test]
    fn selection_drag_role_follows_anchor_and_marks_mixed_as_conversation() {
        use super::selection_quote::MessageRole;
        use super::SelectionDrag;

        let mut drag = SelectionDrag::new("s1");
        drag.note_role(MessageRole::Assistant);
        assert_eq!(drag.resolved_role(), MessageRole::Assistant, "起点即助手");
        drag.note_role(MessageRole::Assistant);
        assert_eq!(drag.resolved_role(), MessageRole::Assistant);
        drag.note_role(MessageRole::User);
        assert_eq!(
            drag.resolved_role(),
            MessageRole::Conversation,
            "跨用户与助手的选区标为中性「对话」"
        );

        let mut from_gap = SelectionDrag::new("s1");
        assert_eq!(
            from_gap.resolved_role(),
            MessageRole::Conversation,
            "没有起点消息信息时中性标注"
        );
        from_gap.note_role(MessageRole::User);
        assert_eq!(
            from_gap.resolved_role(),
            MessageRole::User,
            "从空白处起拖取进入的第一个消息块角色"
        );
    }

    #[test]
    fn slash_trigger_only_fires_for_command_position() {
        assert_eq!(slash_trigger("/rev"), Some(("rev".to_string(), 0)));
        assert_eq!(slash_trigger("请跑 /rev"), Some(("rev".to_string(), 7)));
        assert_eq!(slash_trigger("/"), Some((String::new(), 0)));
        // 命令后已输入参数：候选收起，不再抢 Enter。
        assert_eq!(slash_trigger("/rev src/lib.rs"), None);
        assert_eq!(slash_trigger("a/rev"), None);
        assert_eq!(slash_trigger("@rev"), None);
        assert_eq!(slash_trigger("第一行\n/rev"), Some(("rev".to_string(), 10)));
    }

    #[test]
    fn command_matches_prefers_prefix_then_contains() {
        let command = |name: &str| melody_engine::CommandView {
            name: name.to_string(),
            description: String::new(),
            input_hint: None,
        };
        let commands = vec![
            command("review"),
            command("init"),
            command("code-review"),
            command("help"),
        ];
        assert_eq!(command_matches(&commands, "").len(), 4);
        assert_eq!(
            command_matches(&commands, "REV")
                .iter()
                .map(|command| command.name.as_str())
                .collect::<Vec<_>>(),
            vec!["review"]
        );
        // 前缀没有命中时才退到包含匹配。
        assert_eq!(
            command_matches(&commands, "view")
                .iter()
                .map(|command| command.name.as_str())
                .collect::<Vec<_>>(),
            vec!["review", "code-review"]
        );
        assert!(command_matches(&commands, "missing").is_empty());
    }
}

#[cfg(test)]
mod layout_tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::selection_quote::MessageRole as QuoteRole;
    use super::{
        assistant_markdown_style, choice_current, is_full_access_look, mode_choice_label,
        mode_option_label, next_mode, outline, AttachedFile, CopyPhase, CopyTarget, QueuedPrompt,
        SessionOptions, TerminalTab, WorkbenchSidebar, WorkbenchView, ARCHIVE_UNDO_WINDOW,
        DELETE_UNDO_WINDOW, HEADER_HEIGHT, TERMINAL_BAR_HEIGHT,
    };
    use crate::app_state::AppState;
    use crate::shell::routines_scheduler;
    use crate::shell::workbench::chat::{AssistantBlock, Block, ChatDefaults, ChatState};
    use crate::shell::workbench::context_panel::ContextTab;
    use crate::shell::workbench::handoff;
    use crate::shell::workbench::home::{HomeMode, HOME_GREETING};
    use crate::shell::workbench::home_composer;
    use crate::shell::workbench::home_pickup;
    use crate::shell::workbench::store::{workbench_db_path, WorkbenchStore, WorkspaceNode};
    use crate::shell::workbench::workflow::{WorkflowRunPhase, WorkflowStepState};
    use crate::terminal_surface::TerminalPane;
    use agents_db::{
        Delegation, Message, MessageRepo, MessageRole, Session, SessionStatus, Workspace,
    };
    use gpui_kit::base::TextViewStyle;
    use gpui_kit::component::Root;
    use gpui_kit::{
        point, px, size, AppContext as _, Entity, Focusable as _, Modifiers, MouseButton, Pixels,
        ScrollDelta, ScrollEvent, ScrollSource, TestAppContext, TouchPhase, VisualTestContext,
    };
    use melody_core::routines::{Routine, RoutineList, RoutineSchedule};
    use melody_core::{AppConfig, ConfigStore, CustomAgentConfig};
    use melody_engine::types::{ForkMethod, ForkResult, SteerResult, ToolCallView};
    use melody_engine::{
        AgentAcpState, AgentDistribution, AgentSummary, EngineCmd, EngineEvent, GitOutcome, RpcId,
        SessionChoice,
    };
    use std::cell::{Cell, RefCell};
    use std::path::Path;
    use std::rc::Rc;
    use std::time::Instant;

    const WINDOW_W: f32 = 1450.0;
    const WINDOW_H: f32 = 843.0;

    fn long_markdown_table(rows: usize) -> String {
        let mut text = String::from("| 序号 | 名称 | 说明 |\n| --- | --- | --- |\n");
        for index in 0..rows {
            text.push_str(&format!(
                "| {index} | 第 {index} 行 | 这是一段足够长的说明文字，用来把表格撑到远超一屏的高度 |\n"
            ));
        }
        text
    }

    /// 配置根目录指向一个普通文件之下：`WorkbenchStore::open` 必然失败，
    /// 于是 store/engine 都是 None，测试不碰真实数据库、也不拉引擎子进程。
    fn blocked_config_store(dir: &Path) -> ConfigStore {
        let blocker = dir.join("blocker");
        std::fs::write(&blocker, b"not a directory").expect("写占位文件");
        ConfigStore::new(blocker.join("config"))
    }

    /// 建一个只含一条用户消息的工作台视图（供复制按钮布局 / 反馈几何测试复用）。
    fn copy_fixture(
        cx: &mut TestAppContext,
        reduce_motion: bool,
        user_text: String,
    ) -> (
        Entity<WorkbenchView>,
        &mut VisualTestContext,
        String,
        tempfile::TempDir,
    ) {
        let dir = tempfile::tempdir().expect("临时目录");
        let mut config = AppConfig::default();
        config.appearance.reduce_motion = reduce_motion;
        let app_state =
            cx.update(|cx| cx.new(|_| AppState::new(blocked_config_store(dir.path()), config)));
        let (view, window_cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        window_cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let root = dir.path().join("tst");
        std::fs::create_dir_all(&root).expect("工作区目录");
        let workspace = Workspace::new("tst", root.to_string_lossy().to_string());
        let session = Session::new(&workspace.id, "workbench", "新会话");
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        let mut chat = ChatState::new();
        chat.loaded = true;
        chat.push_user(user_text);
        view.update(window_cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![session],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.chats.insert(session_id.clone(), chat);
            cx.notify();
        });
        window_cx.run_until_parked();
        window_cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        (view, window_cx, session_id, dir)
    }

    fn scroll_state(
        cx: &mut VisualTestContext,
        view: &Entity<WorkbenchView>,
        session: &str,
    ) -> (Pixels, Pixels) {
        cx.update(|_, cx| {
            let view = view.read(cx);
            let chat = view.chats.get(session).expect("会话已注入");
            (chat.scroll.offset().y, chat.scroll.max_offset().y)
        })
    }

    #[gpui_kit::test]
    fn long_markdown_table_keeps_composer_visible_and_scrollable(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = Workspace::new("tst", workspace_root.to_string_lossy().to_string());
        let session = Session::new(&workspace.id, "workbench", "新会话");
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        let mut chat = ChatState::new();
        chat.blocks.push(Block::Assistant(AssistantBlock {
            text: long_markdown_table(100),
            thinking: String::new(),
            thinking_open: false,
            streaming: false,
            usage: None,
            duration_ms: 0,
            message_id: None,
        }));
        chat.loaded = true;
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![session],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.chats.insert(session_id.clone(), chat);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        let root = cx.debug_bounds("wb-root").expect("wb-root");
        let chat_box = cx.debug_bounds("wb-chat").expect("wb-chat");
        let transcript = cx.debug_bounds("wb-transcript").expect("wb-transcript");
        for selector in [
            "wb-header-new-session",
            "wb-refresh",
            "wb-harness-toggle",
            "wb-header-context-panel",
            "wb-header-split",
            "wb-header-terminal",
            "wb-header-session-menu",
        ] {
            assert!(
                cx.debug_bounds(selector).is_some(),
                "紧凑顶栏应保留可见按钮 {selector}"
            );
        }
        for selector in [
            "wb-header-delegate-slot",
            "wb-header-handoff",
            "wb-header-native-fork",
            "wb-header-worktree-session",
            "wb-header-import-sessions",
        ] {
            assert!(
                cx.debug_bounds(selector).is_none(),
                "次要会话动作 {selector} 应收进「会话操作」菜单"
            );
        }
        open_session_menu(cx);
        let delegate = cx
            .debug_bounds("wb-header-delegate-slot")
            .expect("委派项应在「会话操作」菜单里");
        assert!(delegate.size.width > px(0.0), "委派键宽度为 0");
        for selector in [
            "wb-header-handoff",
            "wb-header-native-fork",
            "wb-header-worktree-session",
            "wb-header-import-sessions",
        ] {
            assert!(
                cx.debug_bounds(selector).is_some(),
                "「会话操作」菜单应包含 {selector}"
            );
        }
        let composer = cx.debug_bounds("wb-composer").expect("wb-composer");
        let terminal = cx
            .debug_bounds("wb-terminal-collapsed")
            .expect("终端折叠条");

        assert!(root.size.height >= px(WINDOW_H - 1.0) && root.size.height <= px(WINDOW_H + 1.0));
        // 关键回归 1：对话区被限高在窗口内，而不是被长表格撑成 2000px。
        assert!(
            chat_box.size.height <= px(WINDOW_H - HEADER_HEIGHT - TERMINAL_BAR_HEIGHT + 1.0),
            "wb-chat 高度 {} 超过窗口 {} 减去顶栏/终端条后的高度",
            chat_box.size.height,
            WINDOW_H
        );
        assert!(chat_box.bottom() <= px(WINDOW_H));
        // 对话区必须占满「顶栏之下、终端条之上」，不能缩成内容高度。
        assert!(
            chat_box.size.height >= px(WINDOW_H - HEADER_HEIGHT - TERMINAL_BAR_HEIGHT - 1.0),
            "wb-chat 高度 {} 没有占满主区 {}",
            chat_box.size.height,
            WINDOW_H - HEADER_HEIGHT - TERMINAL_BAR_HEIGHT
        );
        // 关键回归 2：Composer 完整可见，且紧贴终端折叠条上方。
        assert!(
            composer.top() > transcript.top()
                && composer.bottom() <= px(WINDOW_H - TERMINAL_BAR_HEIGHT + 1.0),
            "composer {:?} 被挤出视口（窗口高 {WINDOW_H}）",
            composer
        );
        assert!(
            (composer.bottom() - terminal.top()).abs() <= px(1.0),
            "composer 底边 {:?} 未贴住终端条顶边 {:?}",
            composer.bottom(),
            terminal.top()
        );
        assert!(
            (terminal.bottom() - px(WINDOW_H)).abs() <= px(1.0),
            "终端折叠条 {:?} 不在窗口底边",
            terminal
        );
        // 关键回归 3：transcript 是真正的滚动视口。
        let (offset, max) = scroll_state(cx, &view, &session_id);
        assert!(
            max > transcript.size.height,
            "transcript 视口 {} 没有滚动范围（max_offset {max}）",
            transcript.size.height
        );
        assert!(
            max + offset <= px(4.0),
            "首帧应贴底：offset {offset} / max {max}"
        );

        // 关键回归 4：滚轮向上真的改变偏移，且不会被贴底逻辑抢回。
        let wheel_at = point(transcript.center().x, transcript.center().y);
        cx.simulate_event(ScrollEvent {
            position: wheel_at,
            delta: ScrollDelta::Pixels(point(px(0.0), px(180.0))),
            modifiers: Default::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let (offset_up, _) = scroll_state(cx, &view, &session_id);
        assert!(
            offset_up > offset + px(100.0),
            "向上滚后偏移 {offset_up} 没有离开底部（原 {offset}）"
        );
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let (offset_hold, _) = scroll_state(cx, &view, &session_id);
        assert!(
            (offset_hold - offset_up).abs() <= px(1.0),
            "向上滚后又被自动拉回：{offset_up} → {offset_hold}"
        );

        // 滚轮向下回到最底：偏移被夹到底部，可滚到最后一行。
        cx.simulate_event(ScrollEvent {
            position: wheel_at,
            delta: ScrollDelta::Pixels(point(px(0.0), px(-(f32::from(max) + 500.0)))),
            modifiers: Default::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let (offset_bottom, max_bottom) = scroll_state(cx, &view, &session_id);
        assert!(
            max_bottom + offset_bottom <= px(4.0),
            "向下滚到底失败：offset {offset_bottom} / max {max_bottom}"
        );

        // 右栏打开时依然严格限高、Composer 依然可见可滚。
        view.update(cx, |view, cx| {
            view.context_panel_open = true;
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let chat_with_panel = cx.debug_bounds("wb-chat").expect("wb-chat");
        let composer_with_panel = cx.debug_bounds("wb-composer").expect("wb-composer");
        assert!(
            chat_with_panel.size.height <= px(WINDOW_H - HEADER_HEIGHT - TERMINAL_BAR_HEIGHT + 1.0)
        );
        assert!(
            composer_with_panel.bottom() <= px(WINDOW_H - TERMINAL_BAR_HEIGHT + 1.0),
            "右栏打开后 composer 被挤出视口：{:?}",
            composer_with_panel
        );
        let (_, max_with_panel) = scroll_state(cx, &view, &session_id);
        assert!(max_with_panel > px(0.0));
    }

    /// 会话底栏最坏情况：长模型名 + 长模式名 + 插件入口都在时，发送键仍要
    /// 留在输入框里，不能被挤出右边缘。
    #[gpui_kit::test]
    fn session_footer_keeps_send_button_inside_composer(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let root = dir.path().join("tst");
        std::fs::create_dir_all(&root).expect("工作区目录");
        let workspace = Workspace::new("tst", root.to_string_lossy().to_string());
        let session = Session::new(&workspace.id, "workbench", "新会话");
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        let long_model = "magpie/opencode-go/deepseek-v4.1-flash";
        let agent = AgentSummary {
            id: "claude-code".to_string(),
            name: "Claude Code".to_string(),
            description: String::new(),
            installed: true,
            version: None,
            managed_version: None,
            acp: AgentAcpState::Ready,
            acp_note: None,
            install_hint: None,
            distribution: None,
        };
        let mut chat = ChatState::new();
        chat.loaded = true;
        chat.push_user("你好".to_string());
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![session],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.agents = vec![agent];
            view.options.insert(
                session_id.clone(),
                SessionOptions {
                    models: vec![SessionChoice {
                        id: long_model.to_string(),
                        name: long_model.to_string(),
                    }],
                    modes: vec![SessionChoice {
                        id: "plan".to_string(),
                        name: "Plan Mode With A Long Name".to_string(),
                    }],
                    efforts: vec![SessionChoice {
                        id: "max".to_string(),
                        name: "Max".to_string(),
                    }],
                    current_mode: Some("plan".to_string()),
                    current_effort: Some("max".to_string()),
                },
            );
            view.chats.insert(session_id.clone(), chat);
            view.set_composer_pref(cx, |settings| {
                settings.composer_model = Some(long_model.to_string())
            });
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        let composer = cx.debug_bounds("wb-composer").expect("wb-composer");
        let send = cx.debug_bounds("wb-composer-action").expect("发送键应存在");
        assert!(send.size.width > px(0.0), "发送键宽度为 0");
        assert!(
            send.right() <= composer.right() + px(1.0),
            "发送键被挤出输入框：send {send:?} composer {composer:?}"
        );
    }

    #[gpui_kit::test]
    fn copy_action_never_overlaps_the_user_bubble(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let root = dir.path().join("tst");
        std::fs::create_dir_all(&root).expect("工作区目录");
        let workspace = Workspace::new("tst", root.to_string_lossy().to_string());
        let session = Session::new(&workspace.id, "workbench", "新会话");
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        let mut chat = ChatState::new();
        chat.loaded = true;
        chat.push_user("你好".to_string());
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![session],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.chats.insert(session_id, chat);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        let row = cx.debug_bounds("wb-user-row-0").expect("wb-user-row-0");
        let bubble = cx
            .debug_bounds("wb-user-bubble-0")
            .expect("wb-user-bubble-0");
        let copy = cx.debug_bounds("wb-copy-0").expect("wb-copy-0");
        assert!(copy.size.width > px(0.0), "复制图标宽度为 0");
        assert!(
            copy.right() <= row.right() + px(1.0),
            "复制图标超出右边界：copy {copy:?} row {row:?}"
        );
        assert!(
            copy.left() >= bubble.right(),
            "复制图标压到消息内容：copy {copy:?} bubble {bubble:?}"
        );
    }

    #[gpui_kit::test]
    fn copy_actions_copy_message_and_code_block_with_copied_feedback(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let root = dir.path().join("tst");
        std::fs::create_dir_all(&root).expect("工作区目录");
        let workspace = Workspace::new("tst", root.to_string_lossy().to_string());
        let session = Session::new(&workspace.id, "workbench", "新会话");
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        let assistant_markdown =
            "回答如下：\n\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\n";
        let mut chat = ChatState::new();
        chat.loaded = true;
        chat.push_user("  你好，世界  \n".to_string());
        chat.delta(false, assistant_markdown);
        chat.finished(
            melody_engine::TurnUsage::default(),
            0,
            ChatDefaults::default(),
        );
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![session],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.chats.insert(session_id.clone(), chat);
            cx.notify();
        });
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        draw(cx);
        draw(cx);

        let clipboard = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        };
        let phase = |cx: &mut VisualTestContext, target: CopyTarget| {
            view.read_with(cx, |view, _| {
                view.chats
                    .get(&session_id)
                    .and_then(|chat| chat.copy_phases(Instant::now()).get(&target).copied())
            })
        };

        // 用户消息：复制真实原文（去掉首尾空白），并显示短时反馈。
        let copy = cx.debug_bounds("wb-copy-0").expect("用户消息复制按钮");
        cx.simulate_click(copy.center(), Modifiers::default());
        draw(cx);
        assert_eq!(
            clipboard(cx).as_deref(),
            Some("你好，世界"),
            "复制用户消息应写入去掉首尾空白的原文"
        );
        let user_target = CopyTarget::UserMessage { block: 0 };
        assert_eq!(phase(cx, user_target), Some(CopyPhase::Copied));
        assert!(
            cx.debug_bounds("wb-copy-feedback-0").is_none(),
            "紧凑用户消息只切换勾选图标与 aria/tooltip，不渲染悬浮文字"
        );

        // 助手回复：复制完整 Markdown 正文。
        let assistant_copy = cx
            .debug_bounds("wb-assistant-copy-1")
            .expect("助手回复复制按钮");
        cx.simulate_click(assistant_copy.center(), Modifiers::default());
        draw(cx);
        assert_eq!(
            clipboard(cx).as_deref(),
            Some(assistant_markdown.trim()),
            "复制助手回复应写入完整 Markdown 正文"
        );
        let assistant_target = CopyTarget::AssistantMessage { block: 1 };
        assert_eq!(phase(cx, assistant_target), Some(CopyPhase::Copied));

        // 围栏代码块：复制真实代码文本（不含围栏与语言行）。
        let code_copy = cx
            .debug_bounds("wb-code-copy-1")
            .expect("代码块复制按钮应渲染");
        assert!(code_copy.size.width > px(0.) && code_copy.size.height > px(0.));
        cx.simulate_click(code_copy.center(), Modifiers::default());
        draw(cx);
        assert_eq!(
            clipboard(cx).as_deref(),
            Some("fn main() {\n    println!(\"hi\");\n}"),
            "复制代码块应写入围栏内的真实代码文本"
        );
        let code_copied = view.read_with(cx, |view, _| {
            view.chats.get(&session_id).is_some_and(|chat| {
                chat.copy_phases(Instant::now())
                    .iter()
                    .any(|(target, phase)| {
                        matches!(target, CopyTarget::CodeBlock { block: 1, .. })
                            && *phase == CopyPhase::Copied
                    })
            })
        });
        assert!(code_copied, "代码块复制后应记录已复制反馈");

        // 有限反馈：1.5 秒后自动回到空闲并收起提示。
        cx.executor().advance_clock(
            super::copy_action::COPY_FEEDBACK_DURATION + std::time::Duration::from_millis(50),
        );
        cx.run_until_parked();
        draw(cx);
        let remaining = view.read_with(cx, |view, _| {
            view.chats
                .get(&session_id)
                .map(|chat| chat.copy_phases(Instant::now()).len())
                .unwrap_or(0)
        });
        assert_eq!(remaining, 0, "1.5 秒后复制反馈应全部收起");
        assert!(
            cx.debug_bounds("wb-copy-feedback-0").is_none(),
            "复制反馈结束后用户消息不残留任何浮层"
        );
    }

    /// 建一个展开的工具卡片：入参 / 输出 / 内容按需提供，供工具卡复制测试复用。
    fn tool_copy_fixture(
        cx: &mut TestAppContext,
        reduce_motion: bool,
        input: Option<String>,
        output: Option<String>,
        content: String,
    ) -> (
        Entity<WorkbenchView>,
        &mut VisualTestContext,
        String,
        tempfile::TempDir,
    ) {
        let dir = tempfile::tempdir().expect("临时目录");
        let mut config = AppConfig::default();
        config.appearance.reduce_motion = reduce_motion;
        let app_state =
            cx.update(|cx| cx.new(|_| AppState::new(blocked_config_store(dir.path()), config)));
        let (view, window_cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        window_cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let root = dir.path().join("tst");
        std::fs::create_dir_all(&root).expect("工作区目录");
        let workspace = Workspace::new("tst", root.to_string_lossy().to_string());
        let session = Session::new(&workspace.id, "workbench", "新会话");
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        let mut chat = ChatState::new();
        chat.loaded = true;
        chat.blocks.push(Block::Tool {
            view: ToolCallView {
                id: "tool-copy".to_string(),
                tool_name: Some("bash".to_string()),
                plugin_name: None,
                title: "运行命令".to_string(),
                kind: "execute".to_string(),
                status: "completed".to_string(),
                content,
                input,
                output,
                diffs: Vec::new(),
                locations: vec!["src/main.rs".to_string()],
                duration_ms: Some(12),
            },
            expanded: true,
        });
        view.update(window_cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![session],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.chats.insert(session_id.clone(), chat);
            cx.notify();
        });
        window_cx.run_until_parked();
        window_cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        (view, window_cx, session_id, dir)
    }

    /// 工具卡片的入参 / 输出 / 内容都能复制真实文本，并走同一套 1.5 秒短时反馈；
    /// 默认动效与 `reduce_motion` 下都必须成立。
    #[gpui_kit::test]
    fn tool_copy_actions_copy_input_output_and_content_with_feedback(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let input = "  {\n  \"command\": \"ls -la\"\n}\n".to_string();
        let output = "\n第一行\n  第二行\n".to_string();
        let content = "  结果正文  \n".to_string();
        for reduce_motion in [false, true] {
            let (view, cx, session_id, _dir) = tool_copy_fixture(
                cx,
                reduce_motion,
                Some(input.clone()),
                Some(output.clone()),
                content.clone(),
            );
            let draw = |cx: &mut VisualTestContext| {
                cx.run_until_parked();
                cx.update(|window, cx| {
                    let _ = window.draw(cx);
                });
            };
            draw(cx);
            draw(cx);

            let clipboard = |cx: &mut VisualTestContext| {
                cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
            };
            let phase = |cx: &mut VisualTestContext, target: CopyTarget| {
                view.read_with(cx, |view, _| {
                    view.chats
                        .get(&session_id)
                        .and_then(|chat| chat.copy_phases(Instant::now()).get(&target).copied())
                })
            };

            let input_copy = cx
                .debug_bounds("wb-tool-input-copy-0")
                .expect("入参复制按钮应渲染");
            assert!(input_copy.size.width > px(0.) && input_copy.size.height > px(0.));
            cx.simulate_click(input_copy.center(), Modifiers::default());
            draw(cx);
            assert_eq!(
                clipboard(cx).as_deref(),
                Some("{\n  \"command\": \"ls -la\"\n}"),
                "reduce_motion={reduce_motion} 复制入参应写入完整入参并去掉首尾空白"
            );
            let input_target = CopyTarget::ToolInput { block: 0 };
            assert_eq!(phase(cx, input_target), Some(CopyPhase::Copied));

            let output_copy = cx
                .debug_bounds("wb-tool-output-copy-0")
                .expect("输出复制按钮应渲染");
            assert!(output_copy.size.width > px(0.) && output_copy.size.height > px(0.));
            cx.simulate_click(output_copy.center(), Modifiers::default());
            draw(cx);
            assert_eq!(
                clipboard(cx).as_deref(),
                Some("第一行\n  第二行"),
                "reduce_motion={reduce_motion} 复制输出应保留内部换行与缩进"
            );
            let output_target = CopyTarget::ToolOutput { block: 0 };
            assert_eq!(phase(cx, output_target), Some(CopyPhase::Copied));

            let content_copy = cx
                .debug_bounds("wb-tool-content-copy-0")
                .expect("内容复制按钮应渲染");
            assert!(content_copy.size.width > px(0.) && content_copy.size.height > px(0.));
            cx.simulate_click(content_copy.center(), Modifiers::default());
            draw(cx);
            assert_eq!(
                clipboard(cx).as_deref(),
                Some("结果正文"),
                "reduce_motion={reduce_motion} 复制内容应写入去掉首尾空白的内容"
            );
            let content_target = CopyTarget::ToolContent { block: 0 };
            assert_eq!(phase(cx, content_target), Some(CopyPhase::Copied));

            cx.executor().advance_clock(
                super::copy_action::COPY_FEEDBACK_DURATION + std::time::Duration::from_millis(50),
            );
            cx.run_until_parked();
            draw(cx);
            let remaining = view.read_with(cx, |view, _| {
                view.chats
                    .get(&session_id)
                    .map(|chat| chat.copy_phases(Instant::now()).len())
                    .unwrap_or(0)
            });
            assert_eq!(
                remaining, 0,
                "reduce_motion={reduce_motion} 1.5 秒后工具卡复制反馈应收起"
            );
        }
    }

    /// 没有输出时不渲染复制按钮；空白入参 / 内容显示禁用按钮且点击不假装成功。
    #[gpui_kit::test]
    fn tool_copy_buttons_hide_missing_sections_and_disable_blank_ones(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (view, cx, session_id, _dir) = tool_copy_fixture(
            cx,
            false,
            Some(" \n\t ".to_string()),
            None,
            "   ".to_string(),
        );
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        draw(cx);
        draw(cx);

        let input_copy = cx
            .debug_bounds("wb-tool-input-copy-0")
            .expect("空入参仍诚实展示禁用按钮");
        assert!(
            cx.debug_bounds("wb-tool-output-copy-0").is_none(),
            "没有输出时不应渲染输出复制按钮"
        );
        let content_copy = cx
            .debug_bounds("wb-tool-content-copy-0")
            .expect("空白内容仍诚实展示禁用按钮");
        let before = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        cx.simulate_click(input_copy.center(), Modifiers::default());
        cx.simulate_click(content_copy.center(), Modifiers::default());
        draw(cx);
        assert_eq!(
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
            before,
            "空白入参 / 内容不得改写剪贴板"
        );
        let phases = view.read_with(cx, |view, _| {
            view.chats
                .get(&session_id)
                .map(|chat| chat.copy_phases(Instant::now()).len())
                .unwrap_or(0)
        });
        assert_eq!(phases, 0, "空白内容不假装复制成功");
    }

    /// 用户消息复制按钮与反馈在默认动效与 `reduce_motion` 下都必须留在
    /// 右侧窄槽里，不得压到消息气泡或越出行边界。
    #[gpui_kit::test]
    fn user_copy_feedback_stays_clear_of_bubble_in_both_motion_modes(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        for reduce_motion in [false, true] {
            let (view, cx, session_id, _dir) =
                copy_fixture(cx, reduce_motion, "你好，世界".to_string());
            let draw = |cx: &mut VisualTestContext| {
                cx.run_until_parked();
                cx.update(|window, cx| {
                    let _ = window.draw(cx);
                });
            };
            draw(cx);
            draw(cx);

            let row = cx.debug_bounds("wb-user-row-0").expect("wb-user-row-0");
            let bubble = cx
                .debug_bounds("wb-user-bubble-0")
                .expect("wb-user-bubble-0");
            let copy = cx.debug_bounds("wb-copy-0").expect("wb-copy-0");
            assert!(copy.size.width > px(0.) && copy.size.height > px(0.));
            assert!(
                copy.left() >= bubble.right(),
                "reduce_motion={reduce_motion} 复制按钮压到消息：copy {copy:?} bubble {bubble:?}"
            );
            assert!(
                copy.right() <= row.right() + px(1.),
                "reduce_motion={reduce_motion} 复制按钮越出右边界：copy {copy:?} row {row:?}"
            );
            assert!(
                copy.top() >= row.top() - px(1.) && copy.bottom() <= row.bottom() + px(1.),
                "reduce_motion={reduce_motion} 复制按钮越出纵向行边界：copy {copy:?} row {row:?}"
            );

            cx.simulate_click(copy.center(), Modifiers::default());
            draw(cx);

            let copied_row = cx.debug_bounds("wb-user-row-0").expect("wb-user-row-0");
            let copied_bubble = cx
                .debug_bounds("wb-user-bubble-0")
                .expect("wb-user-bubble-0");
            let copied_copy = cx.debug_bounds("wb-copy-0").expect("wb-copy-0");
            assert!(
                copied_copy.left() >= copied_bubble.right(),
                "reduce_motion={reduce_motion} 已复制状态压到消息：copy {copied_copy:?} bubble {copied_bubble:?}"
            );
            assert!(
                copied_copy.right() <= copied_row.right() + px(1.)
                    && copied_copy.top() >= copied_row.top() - px(1.)
                    && copied_copy.bottom() <= copied_row.bottom() + px(1.),
                "reduce_motion={reduce_motion} 已复制状态越出行边界：copy {copied_copy:?} row {copied_row:?}"
            );
            assert!(
                cx.debug_bounds("wb-copy-feedback-0").is_none(),
                "reduce_motion={reduce_motion} 紧凑用户消息不渲染悬浮文字 pill"
            );
            assert!(
                cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
                    .as_deref()
                    == Some("你好，世界")
            );
            let phase = view.read_with(cx, |view, _| {
                view.chats.get(&session_id).and_then(|chat| {
                    chat.copy_phases(Instant::now())
                        .get(&CopyTarget::UserMessage { block: 0 })
                        .copied()
                })
            });
            assert_eq!(phase, Some(CopyPhase::Copied));
        }
    }

    #[test]
    fn choice_default_prefers_explicit_then_session_then_probe() {
        assert_eq!(
            choice_current(Some("explicit"), Some("session"), Some("probe")),
            Some("explicit")
        );
        assert_eq!(
            choice_current(None, Some("session"), Some("probe")),
            Some("session")
        );
        assert_eq!(choice_current(None, None, Some("probe")), Some("probe"));
        assert_eq!(choice_current(None, None, None), None);
    }

    /// 空会话走中央新建对话页：Agent 下拉、大输入框、工作区/分支行依次排开，
    /// 输入框居中且不再贴底；有内容的会话仍走 `wb-chat`。
    /// 切换 Agent 触发按钮宽度保持稳定，选中项立即更新；下拉展开后列出全部已安装
    /// Agent，图标保持 16px 不被压缩。
    #[gpui_kit::test]
    fn switching_agent_animates_pill_width(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = Workspace::new("tst", workspace_root.to_string_lossy().to_string());
        let session = Session::new(&workspace.id, "workbench", "新会话");
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        let agent = |id: &str, name: &str| AgentSummary {
            id: id.to_string(),
            name: name.to_string(),
            description: String::new(),
            installed: true,
            version: None,
            managed_version: None,
            acp: AgentAcpState::Ready,
            acp_note: None,
            install_hint: None,
            distribution: None,
        };
        let mut chat = ChatState::new();
        chat.loaded = true;
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![session],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.agents = vec![agent("pi", "Claude Code"), agent("codex", "Codex CLI")];
            view.chats.insert(session_id.clone(), chat);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        let before = cx
            .debug_bounds("wb-new-agents")
            .expect("Agent 下拉触发按钮");
        assert!(
            before.size.width > px(100.0) && before.size.width < px(400.0),
            "Agent 下拉宽度 {} 异常",
            before.size.width
        );
        assert!(
            cx.debug_bounds("wb-new-agent-trigger-icon-pi").is_some(),
            "触发按钮应显示当前 Agent 图标"
        );
        assert!(
            cx.debug_bounds("wb-new-agent-trigger-icon-codex").is_none(),
            "未选中的 Agent 图标不应挤在触发行里"
        );

        view.update(cx, |view, cx| {
            view.choose_composer_agent("codex".to_string(), cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        let (seq, previous) = view.read_with(cx, |view, _| {
            (view.agent_switch_seq, view.previous_agent_id.clone())
        });
        let after = cx
            .debug_bounds("wb-new-agents")
            .expect("Agent 下拉触发按钮");
        assert_eq!(seq, 1, "切换应推进动画代次");
        assert_eq!(previous.as_deref(), Some("pi"));
        assert!(
            (after.size.width - before.size.width).abs() <= px(1.0),
            "紧凑触发按钮宽度应保持稳定：{} → {}",
            before.size.width,
            after.size.width
        );
        assert!(
            cx.debug_bounds("wb-new-agent-trigger-icon-codex").is_some(),
            "触发按钮应换成新选中的 Agent 图标"
        );
        assert!(
            cx.debug_bounds("wb-new-agent-trigger-icon-pi").is_none(),
            "旧 Agent 图标不应留在触发行"
        );

        // 重复点同一个不重播。
        view.update(cx, |view, cx| {
            view.choose_composer_agent("codex".to_string(), cx);
        });
        assert_eq!(view.read_with(cx, |view, _| view.agent_switch_seq), 1);

        // 点开下拉：全部已安装 Agent 都列在弹出列表里，图标完整 16px。
        let trigger = cx
            .debug_bounds("wb-new-agents")
            .expect("Agent 下拉触发按钮");
        cx.simulate_click(trigger.center(), Modifiers::default());
        cx.run_until_parked();
        for _ in 0..2 {
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        }
        assert!(
            view.read_with(cx, |view, _| view.agent_menu_open),
            "点击触发按钮应展开 Agent 下拉"
        );
        assert!(
            cx.debug_bounds("wb-new-agent-pi").is_some()
                && cx.debug_bounds("wb-new-agent-codex").is_some(),
            "下拉应列出全部已安装 Agent"
        );
        let pi_icon = cx.debug_bounds("wb-new-agent-icon-pi").expect("pi 图标");
        let codex_icon = cx
            .debug_bounds("wb-new-agent-icon-codex")
            .expect("codex 图标");
        assert_eq!(pi_icon.size.width, px(16.0), "pi 图标被压缩");
        assert_eq!(codex_icon.size.width, px(16.0), "codex 图标被压缩");
    }

    /// 首页 Agent 下拉：搜索过滤、上下键高亮与回车选择，Esc 收起；
    /// 选择复用 `choose_composer_agent` 并更新设置。
    #[gpui_kit::test]
    fn home_agent_dropdown_filters_and_selects_with_keyboard(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            let mut config = AppConfig::default();
            config.appearance.reduce_motion = true;
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), config))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = Workspace::new("tst", workspace_root.to_string_lossy().to_string());
        let session = Session::new(&workspace.id, "workbench", "新会话");
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        let agent = |id: &str, name: &str| AgentSummary {
            id: id.to_string(),
            name: name.to_string(),
            description: String::new(),
            installed: true,
            version: None,
            managed_version: None,
            acp: AgentAcpState::Ready,
            acp_note: None,
            install_hint: None,
            distribution: None,
        };
        let mut chat = ChatState::new();
        chat.loaded = true;
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![session],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.agents = vec![
                agent("pi", "Claude Code"),
                agent("codex", "Codex CLI"),
                agent("gemini", "Gemini CLI"),
            ];
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("pi".to_string())
            });
            view.chats.insert(session_id.clone(), chat);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        let trigger = cx
            .debug_bounds("wb-new-agents")
            .expect("Agent 下拉触发按钮");
        cx.simulate_click(trigger.center(), Modifiers::default());
        cx.run_until_parked();
        for _ in 0..2 {
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        }
        assert!(view.read_with(cx, |view, _| view.agent_menu_open));

        // 上下键在候选间循环：初始高亮 0，按下移到 1，再按回 0。
        view.update(cx, |view, cx| {
            assert!(view.on_agent_menu_key("down", cx));
        });
        assert_eq!(view.read_with(cx, |view, _| view.agent_highlight), 1);
        view.update(cx, |view, cx| {
            assert!(view.on_agent_menu_key("up", cx));
        });
        assert_eq!(view.read_with(cx, |view, _| view.agent_highlight), 0);

        // 输入搜索词过滤：只剩匹配「codex」的 Codex CLI（Claude Code 不匹配）。
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.agent_filter.update(cx, |state, cx| {
                    state.set_value("codex", window, cx);
                });
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(cx.debug_bounds("wb-new-agent-codex").is_some());
        assert!(cx.debug_bounds("wb-new-agent-pi").is_none());
        assert!(cx.debug_bounds("wb-new-agent-gemini").is_none());

        // 回车选择过滤后的唯一候选：更新 agent 设置并收起。
        view.update(cx, |view, cx| {
            assert!(view.on_agent_menu_key("enter", cx));
        });
        assert!(!view.read_with(cx, |view, _| view.agent_menu_open));
        assert_eq!(
            view.read_with(cx, |view, cx| view.composer_agent_id(cx)),
            "codex"
        );

        // 重新打开后 Esc 收起。
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let trigger = cx
            .debug_bounds("wb-new-agents")
            .expect("Agent 下拉触发按钮");
        cx.simulate_click(trigger.center(), Modifiers::default());
        cx.run_until_parked();
        for _ in 0..2 {
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        }
        assert!(view.read_with(cx, |view, _| view.agent_menu_open));
        view.update(cx, |view, cx| {
            assert!(view.on_agent_menu_key("escape", cx));
        });
        assert!(!view.read_with(cx, |view, _| view.agent_menu_open));

        // 纯过滤函数：按名称 / ID 忽略大小写匹配，空查询返回全部。
        let agents = view.read_with(cx, |view, _| view.agents.clone());
        assert_eq!(home_composer::filter_agents(&agents, "").len(), 3);
        assert_eq!(
            home_composer::filter_agents(&agents, "GEMINI")
                .iter()
                .map(|agent| agent.id.as_str())
                .collect::<Vec<_>>(),
            vec!["gemini"]
        );
        assert!(home_composer::filter_agents(&agents, "missing").is_empty());
    }

    #[gpui_kit::test]
    fn blank_session_renders_centered_hero(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = Workspace::new("tst", workspace_root.to_string_lossy().to_string());
        let session = Session::new(&workspace.id, "workbench", "新会话");
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        let mut chat = ChatState::new();
        chat.loaded = true;
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![session],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.agents = vec![
                AgentSummary {
                    id: "pi".to_string(),
                    name: "Claude Code".to_string(),
                    description: String::new(),
                    installed: true,
                    version: None,
                    managed_version: None,
                    acp: AgentAcpState::Ready,
                    acp_note: None,
                    install_hint: None,
                    distribution: None,
                },
                AgentSummary {
                    id: "codex".to_string(),
                    name: "Codex CLI".to_string(),
                    description: String::new(),
                    installed: false,
                    version: None,
                    managed_version: None,
                    acp: AgentAcpState::Ready,
                    acp_note: None,
                    install_hint: None,
                    distribution: None,
                },
            ];
            view.chats.insert(session_id.clone(), chat);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        assert!(
            cx.debug_bounds("wb-chat").is_none(),
            "空会话不应再渲染贴底对话区"
        );
        let hero = cx.debug_bounds("wb-chat-new").expect("新建对话页");
        let agents = cx.debug_bounds("wb-new-agents").expect("Agent 行");
        let composer = cx.debug_bounds("wb-composer").expect("wb-composer");
        let context = cx.debug_bounds("wb-new-context").expect("工作区行");

        assert!(
            agents.bottom() <= composer.top() && composer.bottom() <= context.top(),
            "三段顺序错乱：agents {agents:?} composer {composer:?} context {context:?}"
        );
        assert!(
            hero.top() <= agents.top() && context.bottom() <= hero.bottom() + px(1.0),
            "新建对话页内容超出可视区：hero {hero:?} context {context:?}"
        );
        // 输入卡明显高于贴底 Composer（52px 输入 + 30px 底栏）。
        assert!(
            composer.size.height > px(120.0),
            "大输入框高度只有 {}",
            composer.size.height
        );
        assert!(
            (composer.center().x - px(WINDOW_W / 2.0)).abs() <= px(1.0),
            "输入框没有水平居中：{:?}",
            composer
        );
        assert!(
            composer.size.width <= px(880.0) && composer.size.width >= px(800.0),
            "输入框宽度 {} 不在 880 上限内",
            composer.size.width
        );
        // 选中 Agent 带文字、未选中的只有图标：胶囊行必须真的撑开，
        // 且整行仍收在 680 的列宽内。
        assert!(
            agents.size.width > px(100.0) && agents.size.width <= px(880.0),
            "Agent 胶囊行宽度 {} 异常",
            agents.size.width
        );
        // 未安装的 Agent 不进下拉列表；展开后只有已安装的 pi。
        let trigger = cx
            .debug_bounds("wb-new-agents")
            .expect("Agent 下拉触发按钮");
        cx.simulate_click(trigger.center(), Modifiers::default());
        cx.run_until_parked();
        for _ in 0..2 {
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        }
        assert!(
            cx.debug_bounds("wb-new-agent-pi").is_some(),
            "已安装的 Agent 应出现在下拉列表"
        );
        assert!(
            cx.debug_bounds("wb-new-agent-codex").is_none(),
            "未安装的 Agent 不该出现"
        );
    }

    /// 思考强度选择器只在 Agent 自报 `thought_level` 时出现；不支持时
    /// 不能给用户一个永远空着的下拉。
    #[gpui_kit::test]
    fn effort_picker_appears_only_when_agent_reports_it(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            let store = view.store.as_ref().expect("测试用 store 应已打开");
            store.add_workspace(&workspace_root).expect("添加工作区")
        });
        view.update(cx, |view, cx| {
            view.reload(cx);
            // 显式选择只在 Agent 已安装时才生效；这个用例不拉引擎，只验证渲染。
            view.agents = vec![AgentSummary {
                id: "codex".to_string(),
                name: "Codex CLI".to_string(),
                description: String::new(),
                installed: true,
                version: None,
                managed_version: None,
                acp: AgentAcpState::Ready,
                acp_note: None,
                install_hint: None,
                distribution: None,
            }];
            view.create_session(&workspace.id, cx);
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("codex".to_string())
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("wb-composer-effort-slot").is_none(),
            "Agent 没报思考强度时不该出现选择器"
        );

        view.update(cx, |view, cx| {
            view.agent_options.insert(
                "codex".to_string(),
                SessionOptions {
                    models: Vec::new(),
                    modes: Vec::new(),
                    current_mode: None,
                    current_effort: None,
                    efforts: vec![
                        SessionChoice {
                            id: "low".to_string(),
                            name: "Low".to_string(),
                        },
                        SessionChoice {
                            id: "high".to_string(),
                            name: "High".to_string(),
                        },
                    ],
                },
            );
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("wb-composer-effort-slot").is_some(),
            "Agent 报了 thought_level 后应出现思考强度选择器"
        );
    }

    /// 新建会话的第一帧就是新建对话页：`create_session` 直接把空对话标成
    /// 已加载，不等 `LoadHistory` 那一趟往返。
    #[gpui_kit::test]
    fn create_session_shows_hero_on_first_frame(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            let store = view.store.as_ref().expect("测试用 store 应已打开");
            store.add_workspace(&workspace_root).expect("添加工作区")
        });
        let session_id = view.update(cx, |view, cx| {
            view.reload(cx);
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("新会话已是当前会话")
        });
        // 草稿会话只是在内存里：左栏列表和 SQLite 都不该出现空会话。
        let node = view.update(cx, |view, _| {
            view.store.as_ref().expect("store").list().expect("列表")[0].clone()
        });
        assert!(
            node.sessions.is_empty(),
            "没发消息的新会话不该落库：{:?}",
            node.sessions.iter().map(|s| &s.id).collect::<Vec<_>>()
        );
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        cx.update(|_, cx| {
            let chat = view.read(cx).chats.get(&session_id).expect("会话已入表");
            assert!(chat.loaded && chat.blocks.is_empty(), "新会话应是空对话");
        });
        assert!(
            cx.debug_bounds("wb-chat-new").is_some(),
            "新建会话首帧没有走新建对话页"
        );
        assert!(cx.debug_bounds("wb-chat").is_none());
        assert!(cx.debug_bounds("wb-composer").is_some());

        // 第一次发送（这里直接触发落库步骤）才写进库，且 id 保持同一份。
        view.update(cx, |view, cx| view.flush_draft_session(cx));
        let node = view.update(cx, |view, _| {
            view.store.as_ref().expect("store").list().expect("列表")[0].clone()
        });
        assert_eq!(node.sessions.len(), 1, "发送后会话应落库");
        assert_eq!(node.sessions[0].id, session_id, "落库沿用草稿 id");
    }

    /// 侧栏顶部的新建会话入口：没有选中工作区时什么都不做；
    /// 选中后得到一个不落库的草稿。
    #[gpui_kit::test]
    fn new_session_action_starts_a_draft(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        // 没有工作区时点了也不该凭空造会话。
        view.update(cx, |view, cx| view.new_session_in_active_workspace(cx));
        view.update(cx, |view, _| assert!(view.active_session.is_none()));

        view.update(cx, |view, cx| {
            view.reload(cx);
            view.select_workspace(workspace.id.clone(), cx);
        });
        view.update(cx, |view, cx| view.new_session_in_active_workspace(cx));
        // 引擎状态事件会顺手重读列表；草稿不在 nodes 里，不能被当成失效选择删掉。
        view.update(cx, |view, cx| view.reload(cx));
        view.update(cx, |view, _| {
            assert!(
                view.draft_session.is_some() && view.active_session.is_some(),
                "重读列表不该清掉草稿会话"
            );
        });
        let node = view.update(cx, |view, _| {
            view.store.as_ref().expect("store").list().expect("列表")[0].clone()
        });
        assert!(node.sessions.is_empty(), "草稿会话不该落库");
        view.update(cx, |view, _| {
            assert!(view.active_session.is_some(), "点新建后应有当前会话");
            assert!(view.draft_session.is_some(), "当前会话应是草稿");
        });
    }

    /// Bot / 定时任务共用的启动入口：设置 Agent 预设、新建草稿、填 Composer 并发送。
    #[gpui_kit::test]
    fn launch_session_with_agent_and_prompt_sets_preset_and_sends(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) = cx
            .add_window_view(|window, cx| WorkbenchView::new(app_state.clone(), None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        // 没有活动工作区：不创建会话，也不假装发送成功。
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                assert!(!view.launch_session_with_agent_and_prompt(
                    "bot-test-agent",
                    "开场提示词",
                    window,
                    cx,
                ));
                assert!(view.active_session.is_none());
            });
        });

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        view.update(cx, |view, cx| {
            view.reload(cx);
            view.select_workspace(workspace.id.clone(), cx);
        });

        let launched = cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.launch_session_with_agent_and_prompt(
                    "bot-test-agent",
                    "  整理今天的改动  ",
                    window,
                    cx,
                )
            })
        });
        assert!(launched, "有工作区时应成功启动并发送");

        let session_id = view
            .read_with(cx, |view, _| view.active_session.clone())
            .expect("启动后应有活动会话");
        view.read_with(cx, |view, cx| {
            let chat = view.chats.get(&session_id).expect("会话已入表");
            assert!(
                chat.blocks.iter().any(
                    |block| matches!(block, Block::User { text, .. } if text == "整理今天的改动")
                ),
                "开场提示词应进入对话流"
            );
            assert_eq!(chat.status, SessionStatus::Running);
            assert!(
                view.composer_state(cx).read(cx).value().is_empty(),
                "发送后 Composer 应清空"
            );
        });
        assert_eq!(
            app_state.read_with(cx, |state, _| {
                state.workbench().composer_agent_id.clone()
            }),
            Some("bot-test-agent".to_string()),
            "应把 Bot 的 Agent 预设写进 Composer 偏好"
        );
        let node = view.update(cx, |view, _| {
            view.store.as_ref().expect("store").list().expect("列表")[0].clone()
        });
        assert_eq!(node.sessions.len(), 1, "发送后草稿会话应落库");
    }

    /// 回归：贴底 Composer 里已有未发送草稿时，启动 Bot / 定时任务提示词仍应
    /// 判定为已发送，并让调度器记录 `last_run_ms`（否则任务每 30 秒重复触发）。
    #[gpui_kit::test]
    fn launch_with_draft_in_bottom_composer_reports_sent_and_records_run(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        view.update(cx, |view, cx| {
            view.reload(cx);
            view.select_workspace(workspace.id.clone(), cx);
        });

        // 贴底 Composer 里留一段未发送草稿：旧实现发送后重新取 composer_state
        // 会拿到它，误判为「提示词没发出去」。
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.composer.update(cx, |state, cx| {
                    state.set_value("未发送的草稿".to_string(), window, cx);
                });
            });
        });

        let now_ms = 1_767_225_600_000;
        let routine = Routine {
            id: "r-regression".to_string(),
            name: "回归".to_string(),
            prompt: "整理今天的改动".to_string(),
            schedule: RoutineSchedule::Every { minutes: 5 },
            enabled: true,
            last_run_ms: None,
            created_at_ms: now_ms - 10 * 60_000,
            updated_at_ms: now_ms - 10 * 60_000,
            ..Routine::default()
        };
        let mut list = RoutineList {
            routines: vec![routine],
            ..RoutineList::default()
        };
        let due = list.due_routines(now_ms);
        assert_eq!(due.len(), 1, "回归任务应到期");

        let recorded = cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                routines_scheduler::record_launched(&mut list, &due, now_ms, |routine| {
                    view.launch_session_with_agent_and_prompt(
                        &routine.agent_preset,
                        &routine.prompt,
                        window,
                        cx,
                    )
                })
            })
        });
        assert!(recorded, "提示词已发送时应记录 last_run_ms");
        assert_eq!(
            list.get("r-regression")
                .and_then(|routine| routine.last_run_ms),
            Some(now_ms),
            "成功启动后应写入 last_run_ms，避免 30 秒后重复触发"
        );

        let session_id = view
            .read_with(cx, |view, _| view.active_session.clone())
            .expect("启动后应有活动会话");
        view.read_with(cx, |view, cx| {
            let chat = view.chats.get(&session_id).expect("会话已入表");
            assert!(
                chat.blocks.iter().any(
                    |block| matches!(block, Block::User { text, .. } if text == "整理今天的改动")
                ),
                "定时任务提示词应进入对话流"
            );
            assert_eq!(
                view.composer.read(cx).value().to_string(),
                "未发送的草稿",
                "贴底 Composer 的草稿不应被定时任务清掉"
            );
        });
    }

    /// 重启后配置里记着的草稿 id 不在库里：按原 id 重建草稿，页面保持
    /// 新建对话，而不是退回「还没有会话」。
    #[gpui_kit::test]
    fn remembers_draft_session_across_restart(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        view.update(cx, |view, cx| {
            // 造一个「上次退出时选中的是草稿」的状态：库里没有这一行。
            view.active_workspace = Some(workspace.id.clone());
            view.active_session = Some("draft-from-last-run".to_string());
            view.draft_session = None;
            view.reload(cx);
        });
        view.update(cx, |view, _| {
            let draft = view.draft_session.as_ref().expect("草稿应按原 id 重建");
            assert_eq!(draft.id, "draft-from-last-run");
            assert_eq!(view.active_session.as_deref(), Some(draft.id.as_str()));
            assert!(view.chats[&draft.id].loaded, "重建的草稿应直接走新建对话页");
        });
        let node = view.update(cx, |view, _| {
            view.store.as_ref().expect("store").list().expect("列表")[0].clone()
        });
        assert!(node.sessions.is_empty(), "重建草稿不该写库");
    }

    /// 配置里没记任何会话（旧版本清空过 / 首次进入空工作区）：直接进
    /// 新建对话页，而不是「还没有会话」的空页。
    #[gpui_kit::test]
    fn empty_workspace_opens_on_new_conversation(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("cicada");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        view.update(cx, |view, cx| {
            view.active_workspace = Some(workspace.id.clone());
            view.active_session = None;
            view.draft_session = None;
            view.reload(cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        view.update(cx, |view, _| {
            assert!(view.draft_session.is_some(), "空工作区应自动开草稿");
        });
        assert!(
            cx.debug_bounds("wb-chat-new").is_some(),
            "空工作区的主区应直接是新建对话页"
        );
        assert!(
            cx.debug_bounds("wb-body-new").is_none(),
            "不该再出现空会话页"
        );
    }

    #[gpui_kit::test]
    fn chat_width_modes_switch_between_fixed_and_full(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) = cx
            .add_window_view(|window, cx| WorkbenchView::new(app_state.clone(), None, window, cx));
        cx.simulate_resize(size(px(1200.), px(900.)));

        let workspace_root = dir.path().join("narrow");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = Workspace::new("narrow", workspace_root.to_string_lossy().to_string());
        let session = Session::new(&workspace.id, "workbench", "窄列");
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        let mut chat = ChatState::new();
        chat.blocks.push(Block::User {
            text: "你好".to_string(),
            message_id: None,
        });
        chat.loaded = true;
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![session],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.chats.insert(session_id, chat);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        let chat_box = cx.debug_bounds("wb-chat").expect("wb-chat");
        let composer = cx.debug_bounds("wb-composer").expect("wb-composer");
        // 默认档：固定 880px，居中（左右留白差值不超过 1px）。
        assert!(
            composer.size.width <= px(881.),
            "默认档对话列宽 {} 超过 880",
            composer.size.width
        );
        let left_gap = composer.left() - chat_box.left();
        let right_gap = chat_box.right() - composer.right();
        assert!(
            (left_gap - right_gap).abs() <= px(1.),
            "默认档对话列未居中：左 {left_gap:?} / 右 {right_gap:?}"
        );

        // 全宽档：铺满主区。
        app_state.update(cx, |state, cx| {
            state.set_chat_settings(
                melody_core::ChatSettings {
                    full_width: true,
                    thinking_expanded: false,
                    tool_expanded: false,
                },
                cx,
            );
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let chat_box = cx.debug_bounds("wb-chat").expect("wb-chat");
        let composer = cx.debug_bounds("wb-composer").expect("wb-composer");
        assert!(
            composer.size.width > px(881.),
            "全宽档仍被限制在 {}",
            composer.size.width
        );
        assert!(
            (composer.size.width - chat_box.size.width).abs() <= px(2.),
            "全宽档没有铺满主区：列 {:?} / 主区 {:?}",
            composer.size.width,
            chat_box.size.width
        );
    }

    #[gpui_kit::test]
    fn agents_settings_page_renders_custom_agents(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let store = ConfigStore::new(dir.path().join("config"));
        let mut config = AppConfig::default();
        config.agents.custom.push(CustomAgentConfig {
            id: "my-agent".to_string(),
            name: "我的 Agent".to_string(),
            description: "测试用".to_string(),
            command: "my-agent".to_string(),
            args: vec!["--acp".to_string()],
            env: Default::default(),
        });
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(store, config)));
        cx.update(|cx| {
            app_state.update(cx, |state, cx| {
                state.set_agent_catalog(
                    vec![AgentSummary {
                        id: "claude-code".to_string(),
                        name: "Claude Code".to_string(),
                        description: "内置 ACP Agent".to_string(),
                        installed: true,
                        version: Some("1.2.3".to_string()),
                        managed_version: None,
                        acp: AgentAcpState::Unavailable,
                        acp_note: Some("握手超时：缺少适配器".to_string()),
                        install_hint: Some("npx: @zed-industries/claude-code-acp".to_string()),
                        distribution: Some(AgentDistribution {
                            kind: "npx".to_string(),
                            package: "@zed-industries/claude-code-acp".to_string(),
                            pinned_version: None,
                        }),
                    }],
                    cx,
                );
            });
        });
        let (_page, cx) = cx.add_window_view(|window, cx| {
            crate::settings::agents_page::AgentsPage::new(app_state, window, cx)
        });
        cx.simulate_resize(size(px(900.), px(700.)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        let page = cx.debug_bounds("agents-page").expect("Agent 页根节点缺失");
        assert!(
            page.size.width > px(600.) && page.size.height > px(100.),
            "Agent 页没有铺开：{:?}",
            page.size
        );
    }

    /// 探测结果必须回写 Agent 目录：设置页读的是 `AppState` 的目录快照，
    /// 只更新下拉选项会让状态永远停在「ACP 未探测」。
    #[gpui_kit::test]
    fn probe_results_reach_the_agent_catalog(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) = cx
            .add_window_view(|window, cx| WorkbenchView::new(app_state.clone(), None, window, cx));

        let agent = AgentSummary {
            id: "claude-code".to_string(),
            name: "Claude Code".to_string(),
            description: String::new(),
            installed: true,
            version: None,
            managed_version: None,
            acp: AgentAcpState::Unknown,
            acp_note: None,
            install_hint: None,
            distribution: None,
        };
        view.update(cx, |view, cx| {
            view.agents = vec![agent.clone()];
            view.apply_engine_events(
                vec![EngineEvent::AgentProbe {
                    agent_id: "claude-code".to_string(),
                    ready: true,
                    models: Vec::new(),
                    modes: Vec::new(),
                    efforts: Vec::new(),
                    current_mode: None,
                    current_effort: None,
                    error: None,
                }],
                cx,
            );
        });
        let catalog = cx.update(|_, cx| app_state.read(cx).agent_catalog().to_vec());
        assert_eq!(catalog[0].acp, AgentAcpState::Ready);
        assert_eq!(catalog[0].acp_note, None);

        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![EngineEvent::AgentProbe {
                    agent_id: "claude-code".to_string(),
                    ready: false,
                    models: Vec::new(),
                    modes: Vec::new(),
                    efforts: Vec::new(),
                    current_mode: None,
                    current_effort: None,
                    error: Some("握手超时".to_string()),
                }],
                cx,
            );
        });
        let catalog = cx.update(|_, cx| app_state.read(cx).agent_catalog().to_vec());
        assert_eq!(catalog[0].acp, AgentAcpState::Unavailable);
        assert_eq!(catalog[0].acp_note.as_deref(), Some("握手超时"));
    }

    #[gpui_kit::test]
    fn plan_panel_and_slash_commands_render_and_accept(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let root = dir.path().join("tst");
        std::fs::create_dir_all(&root).expect("工作区目录");
        let workspace = Workspace::new("tst", root.to_string_lossy().to_string());
        let session = Session::new(&workspace.id, "workbench", "新会话");
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        let mut chat = ChatState::new();
        chat.loaded = true;
        chat.push_user("你好".to_string());
        chat.set_plan(vec![
            melody_engine::PlanEntryView {
                content: "读代码".to_string(),
                status: "completed".to_string(),
            },
            melody_engine::PlanEntryView {
                content: "改代码".to_string(),
                status: "in_progress".to_string(),
            },
        ]);
        chat.set_commands(vec![
            melody_engine::CommandView {
                name: "review".to_string(),
                description: "审查当前改动".to_string(),
                input_hint: Some("[paths]".to_string()),
            },
            melody_engine::CommandView {
                name: "init".to_string(),
                description: "初始化项目".to_string(),
                input_hint: None,
            },
        ]);
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![session],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.chats.insert(session_id.clone(), chat);
            cx.notify();
        });
        // 输入 `/re`：命令浮层应出现。
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.composer.update(cx, |state, cx| {
                    state.set_value("/re".to_string(), window, cx);
                    state.set_cursor_position(
                        gpui_kit::component::input::Position::new(0, 3),
                        window,
                        cx,
                    );
                });
                view.refresh_slash_state(cx);
                assert!(view.slash_open, "查询 `/re` 后浮层状态未打开");
                assert_eq!(view.slash_candidates(cx).len(), 1, "命令候选数量不对");
                cx.notify();
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        assert!(cx.debug_bounds("wb-plan-slot").is_some(), "计划面板未渲染");
        assert!(cx.debug_bounds("wb-plan-row-0").is_some(), "计划条目未渲染");
        assert!(
            cx.debug_bounds("wb-slash-popover").is_some(),
            "斜杠命令浮层未渲染"
        );

        // 回车确认第一项：输入框换成 `/review `。
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.accept_slash(0, window, cx));
        });
        let value = view.update(cx, |view, cx| view.composer.read(cx).value().to_string());
        assert_eq!(value, "/review ");
        let slash_open = cx.update(|_, cx| view.read(cx).slash_open);
        assert!(!slash_open);

        // 折叠计划：条目从布局里消失，标题仍在。
        view.update(cx, |view, cx| {
            if let Some(chat) = view.chats.get_mut(&session_id) {
                chat.toggle_plan();
            }
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(cx.debug_bounds("wb-plan").is_some(), "折叠后标题应保留");
        assert!(
            cx.debug_bounds("wb-plan-row-0").is_none(),
            "折叠后不应再布局计划条目"
        );
    }

    #[gpui_kit::test]
    fn harness_button_opens_right_panel_and_composer_drops_agent_picker(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let root = dir.path().join("tst");
        std::fs::create_dir_all(&root).expect("工作区目录");
        let workspace = Workspace::new("tst", root.to_string_lossy().to_string());
        let session = Session::new(&workspace.id, "workbench", "新会话");
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        let mut chat = ChatState::new();
        chat.loaded = true;
        chat.push_user("你好".to_string());
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![session],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.chats.insert(session_id, chat);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        // 左下角的插件入口与 Agent 选择器已经移除。
        assert!(cx.debug_bounds("wb-composer-mcp-trigger").is_none());
        assert!(cx.debug_bounds("wb-composer-agent").is_none());

        view.update(cx, |view, cx| view.toggle_harness_panel(cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        let panel = cx
            .debug_bounds("wb-harness-panel")
            .expect("Harness 面板未打开");
        assert!(
            (panel.size.width - px(380.0)).abs() <= px(1.0),
            "Harness 面板宽度 {} 不是 380",
            panel.size.width
        );
        assert!(
            (panel.right() - px(WINDOW_W)).abs() <= px(1.0),
            "Harness 面板没有贴住右边缘：{panel:?}"
        );
        assert!(
            cx.debug_bounds("agents-page").is_some(),
            "Harness 面板里没有 Agent 管理页"
        );
        let composer = cx.debug_bounds("wb-composer").expect("Composer 应保留");
        assert!(
            composer.right() <= panel.left() + px(1.0),
            "Composer 与 Harness 面板重叠：composer {composer:?} panel {panel:?}"
        );
    }

    #[gpui_kit::test]
    fn harness_panel_opens_without_workspace(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));
        view.update(cx, |view, cx| view.toggle_harness_panel(cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        let panel = cx
            .debug_bounds("wb-harness-panel")
            .expect("Harness 面板未打开");
        assert!(
            (panel.right() - px(WINDOW_W)).abs() <= px(1.0),
            "没有工作区时 Harness 面板被挤出窗口：{panel:?}"
        );
    }

    /// 顶栏重新提供 Harness 开关与刷新按钮：移除侧栏工具条后仍能从顶栏打开面板。
    #[gpui_kit::test]
    fn header_exposes_harness_toggle_and_refresh(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        assert!(
            cx.debug_bounds("wb-refresh").is_some(),
            "顶栏应有手动刷新按钮"
        );
        let harness = cx
            .debug_bounds("wb-harness-toggle")
            .expect("顶栏应有 Harness 开关");
        cx.simulate_click(harness.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            view.read_with(cx, |view, _| view.harness_open),
            "点击顶栏 Harness 开关应打开面板"
        );
        assert!(
            cx.debug_bounds("wb-harness-panel").is_some(),
            "点击顶栏 Harness 开关后应渲染面板"
        );
    }

    #[gpui_kit::test]
    fn chat_settings_page_renders_width_and_toggles(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let store = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(store, AppConfig::default())));
        let (_page, cx) = cx.add_window_view(|window, cx| {
            crate::settings::chat_page::ChatPage::new(app_state, window, cx)
        });
        cx.simulate_resize(size(px(900.), px(700.)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        let page = cx.debug_bounds("chat-page").expect("对话页根节点缺失");
        assert!(
            page.size.width > px(600.) && page.size.height > px(100.),
            "对话页没有铺开：{:?}",
            page.size
        );
    }
    /// Kettu 首页的问候语与档位段控：默认显示「对话」，切到「工作流」出现说明，
    /// 切回「对话」说明消失。
    #[gpui_kit::test]
    fn home_greeting_and_mode_toggle(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = Workspace::new("tst", workspace_root.to_string_lossy().to_string());
        let session = Session::new(&workspace.id, "workbench", "新会话");
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        let mut chat = ChatState::new();
        chat.loaded = true;
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![session],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.chats.insert(session_id, chat);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        assert_eq!(HOME_GREETING, "你好，我是 Melody");
        let greeting = cx.debug_bounds("wb-home-greeting").expect("问候语未渲染");
        assert!(greeting.size.width > px(0.), "问候语宽度为 0");
        let chat_segment = cx.debug_bounds("wb-home-mode-chat").expect("对话段");
        let workflow_segment = cx.debug_bounds("wb-home-mode-workflow").expect("工作流段");
        assert!(
            chat_segment.center().x < workflow_segment.center().x,
            "段控顺序应为 对话 → 工作流"
        );
        assert!(
            cx.debug_bounds("wb-workflow-card").is_none(),
            "对话档不该出现工作流发起卡"
        );

        cx.simulate_click(workflow_segment.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert_eq!(
            view.read_with(cx, |view, _| view.home.mode()),
            HomeMode::Workflow
        );
        assert!(
            cx.debug_bounds("wb-workflow-card").is_some(),
            "切到工作流后应出现真实发起卡"
        );
        assert!(
            cx.debug_bounds("wb-workflow-picker").is_some(),
            "发起卡应带工作流选择器"
        );
        assert!(
            cx.debug_bounds("wb-workflow-step-0").is_some(),
            "发起卡应列出步骤蓝图"
        );
        assert!(
            cx.debug_bounds("wb-workflow-start").is_some(),
            "发起卡应带开始按钮"
        );

        let chat_segment = cx.debug_bounds("wb-home-mode-chat").expect("对话段");
        cx.simulate_click(chat_segment.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert_eq!(
            view.read_with(cx, |view, _| view.home.mode()),
            HomeMode::Chat
        );
        assert!(
            cx.debug_bounds("wb-workflow-card").is_none(),
            "切回对话后发起卡应消失"
        );
    }

    /// 首页草稿输入的首条消息：send_prompt 清空首页输入、把用户消息推进对话流，
    /// 并把草稿会话落库。引擎侧用一个不存在的 Agent，避免测试真的拉起子进程。
    #[gpui_kit::test]
    fn home_first_prompt_is_cleared_and_sent_through_send_prompt(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let session_id = view.update(cx, |view, cx| {
            view.reload(cx);
            view.agents = vec![AgentSummary {
                id: "home-handoff-test-agent".to_string(),
                name: "Home Handoff Test".to_string(),
                description: String::new(),
                installed: true,
                version: None,
                managed_version: None,
                acp: AgentAcpState::Ready,
                acp_note: None,
                install_hint: None,
                distribution: None,
            }];
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("home-handoff-test-agent".to_string())
            });
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("草稿会话已是当前会话")
        });

        // 草稿会话的输入走首页的 home_composer。
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.home_composer.update(cx, |state, cx| {
                    state.set_value("帮我整理首页测试".to_string(), window, cx);
                });
            });
        });
        let draft_text = view.read_with(cx, |view, cx| {
            view.composer_state(cx).read(cx).value().to_string()
        });
        assert_eq!(draft_text, "帮我整理首页测试");

        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.send_prompt(window, cx));
        });

        let home_value = view.read_with(cx, |view, cx| {
            view.home_composer.read(cx).value().to_string()
        });
        assert!(
            home_value.is_empty(),
            "发送后首页输入应清空，实际 {home_value:?}"
        );
        view.update(cx, |view, _| {
            let chat = view.chats.get(&session_id).expect("会话已入表");
            assert!(
                chat.blocks.iter().any(
                    |block| matches!(block, Block::User { text, .. } if text == "帮我整理首页测试")
                ),
                "首条消息没有进入对话流"
            );
            assert_eq!(chat.status, SessionStatus::Running);
        });
        let node = view.update(cx, |view, _| {
            view.store.as_ref().expect("store").list().expect("列表")[0].clone()
        });
        assert_eq!(node.sessions.len(), 1, "首条消息后草稿应落库");
        assert_eq!(node.sessions[0].id, session_id, "落库沿用草稿 id");
    }

    /// 运行中按 Enter 不再丢弃：第二条消息入队（含文本与空附件），输入清空、
    /// 不产生幻影用户消息，本轮结束由 `TurnFinished` 派发。
    #[gpui_kit::test]
    fn send_prompt_while_running_enqueues_instead_of_dropping(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let session_id = view.update(cx, |view, cx| {
            view.reload(cx);
            // 不存在的 Agent：引擎侧不会真的拉起子进程。
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("queue-test-agent".to_string())
            });
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("草稿会话已是当前会话")
        });

        // 第一条：首页输入框发送 → 会话 Running。
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.home_composer.update(cx, |state, cx| {
                    state.set_value("第一条".to_string(), window, cx);
                });
                view.send_prompt(window, cx);
            });
        });
        assert_eq!(
            view.read_with(cx, |view, _| view.statuses.get(&session_id).copied()),
            Some(SessionStatus::Running)
        );

        // 第二条：运行中再发 → 入队，输入清空，对话流不新增用户消息。
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.composer.update(cx, |state, cx| {
                    state.set_value("第二条".to_string(), window, cx);
                });
                view.send_prompt(window, cx);
            });
        });
        let queued_len = view.read_with(cx, |view, _| {
            view.queued
                .get(&session_id)
                .map(std::collections::VecDeque::len)
                .unwrap_or(0)
        });
        assert_eq!(queued_len, 1, "运行中第二条应入队");
        let queued_text = view.read_with(cx, |view, _| {
            view.queued
                .get(&session_id)
                .and_then(|queue| queue.front())
                .map(|prompt| prompt.text.clone())
        });
        assert_eq!(queued_text.as_deref(), Some("第二条"));
        let composer_text =
            view.read_with(cx, |view, cx| view.composer.read(cx).value().to_string());
        assert!(
            composer_text.is_empty(),
            "入队后输入应清空：{composer_text:?}"
        );
        let blocks = view.read_with(cx, |view, _| view.chats[&session_id].blocks.len());
        assert_eq!(blocks, 1, "入队不得产生幻影用户消息");
    }

    /// 动效开启 + 窗口在前台时渲染首页：StarLine 的零延迟粒子不能产生零时长动画
    /// （gpui-pre 的 `elapsed / duration` 会算出 NaN 并触发 `debug_assert`）。
    #[gpui_kit::test]
    fn home_renders_with_motion_enabled_and_active_window(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));
        // 激活测试窗口：动效只在窗口前台时走（`motion_enabled = !reduce_motion && window_active`）。
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        assert!(
            view.read_with(cx, |view, _| view.window_active),
            "测试窗口应已激活"
        );
        assert!(
            !view.read_with(cx, |view, cx| view.app_state.read(cx).reduce_motion()),
            "默认不减弱动效"
        );

        let (workspace, draft, _older, _newer, _sibling) = home_session_fixture(&dir);
        let workspace_id = workspace.id.clone();
        let mut chat = ChatState::new();
        chat.loaded = true;
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![draft.clone()],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(draft.id.clone());
            view.chats.insert(draft.id.clone(), chat);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(cx.debug_bounds("wb-starline").is_some(), "StarLine 应渲染");
        assert!(cx.debug_bounds("wb-home-greeting").is_some());

        // 每换一个首页草稿会话都会推进入场代次，动画 id 重新起跑：多画几轮覆盖
        // 「首帧 elapsed == 0」的零时长路径。
        for index in 0..8 {
            let session_id = format!("motion-draft-{index}");
            let mut chat = ChatState::new();
            chat.loaded = true;
            let sid = session_id.clone();
            view.update(cx, |view, cx| {
                view.active_session = Some(sid.clone());
                view.chats.insert(sid, chat);
                cx.notify();
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            assert!(
                cx.debug_bounds("wb-starline").is_some(),
                "第 {index} 轮 StarLine 应渲染"
            );
        }
    }

    /// 排队消息的触发点（Kettu `queuePaused` 语义）：
    /// - 正常回合结束：引擎同一批里的 `TurnFinished` + `Status Idle` 之后自动发队首，
    ///   状态保持 Running（不被随后的 `Status Idle` 覆盖回 Idle）；
    /// - 失败回合（`Error` + `Status Error`）：暂停队列，不自动发，点「继续发送」才发；
    /// - 用户 Stop（`cancel_turn`）后引擎的 `TurnFinished` + `Status Idle` 也不自动开下一轮。
    #[gpui_kit::test]
    fn queued_prompt_dispatches_on_status_idle_and_pauses_on_error(cx: &mut TestAppContext) {
        use melody_engine::TurnUsage;

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let session_id = view.update(cx, |view, cx| {
            view.reload(cx);
            // 不存在的 Agent：引擎侧不会真的拉起子进程。
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("queue-test-agent".to_string())
            });
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("草稿会话已是当前会话")
        });
        let queued_len = |cx: &mut VisualTestContext, session_id: &str| -> usize {
            view.read_with(cx, |view, _| {
                view.queued
                    .get(session_id)
                    .map(std::collections::VecDeque::len)
                    .unwrap_or(0)
            })
        };
        let user_blocks = |cx: &mut VisualTestContext, session_id: &str, text: &str| -> usize {
            view.read_with(cx, |view, _| {
                view.chats[session_id]
                    .blocks
                    .iter()
                    .filter(|block| matches!(block, Block::User { text: t, .. } if t == text))
                    .count()
            })
        };

        // 第一条直发 → Running；第二条运行中入队。
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.home_composer.update(cx, |state, cx| {
                    state.set_value("第一条".to_string(), window, cx);
                });
                view.send_prompt(window, cx);
            });
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.composer.update(cx, |state, cx| {
                    state.set_value("第二条".to_string(), window, cx);
                });
                view.send_prompt(window, cx);
            });
        });
        assert_eq!(queued_len(cx, &session_id), 1);

        // 引擎同一批：TurnFinished 紧跟 Status Idle → 队首自动发出，状态保持 Running。
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: sid.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: sid.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        assert_eq!(queued_len(cx, &session_id), 0, "队首应已发出");
        assert_eq!(
            view.read_with(cx, |view, _| view.statuses.get(&session_id).copied()),
            Some(SessionStatus::Running),
            "Status Idle 不得把刚置的 Running 覆盖回 Idle"
        );
        assert_eq!(user_blocks(cx, &session_id, "第二条"), 1);

        // 第三条入队后失败回合（Error + Status Error）→ 暂停，不自动发。
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.composer.update(cx, |state, cx| {
                    state.set_value("第三条".to_string(), window, cx);
                });
                view.send_prompt(window, cx);
            });
        });
        assert_eq!(queued_len(cx, &session_id), 1);
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::Error {
                        session_id: sid.clone(),
                        message: "boom".to_string(),
                    },
                    EngineEvent::Status {
                        session_id: sid.clone(),
                        status: SessionStatus::Error,
                        error: Some("boom".to_string()),
                    },
                ],
                cx,
            );
        });
        assert_eq!(queued_len(cx, &session_id), 1, "失败回合不得自动发送队首");
        assert!(
            view.read_with(cx, |view, _| view.queued_paused.contains(&session_id)),
            "失败回合应暂停队列"
        );
        assert_eq!(
            view.read_with(cx, |view, _| view.statuses.get(&session_id).copied()),
            Some(SessionStatus::Error)
        );

        // 点「继续发送」：解除暂停并发出队首。
        view.update(cx, |view, cx| view.resume_queued(&session_id, cx));
        assert_eq!(queued_len(cx, &session_id), 0, "继续发送后队首应发出");
        assert_eq!(
            view.read_with(cx, |view, _| view.statuses.get(&session_id).copied()),
            Some(SessionStatus::Running)
        );
        assert_eq!(user_blocks(cx, &session_id, "第三条"), 1);

        // 第四条入队后用户 Stop：引擎的 TurnFinished + Status Idle 不得自动开下一轮。
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.composer.update(cx, |state, cx| {
                    state.set_value("第四条".to_string(), window, cx);
                });
                view.send_prompt(window, cx);
            });
        });
        assert_eq!(queued_len(cx, &session_id), 1);
        view.update(cx, |view, cx| view.cancel_turn(cx));
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: sid.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "cancelled".to_string(),
                        duration_ms: 5,
                    },
                    EngineEvent::Status {
                        session_id: sid.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        assert_eq!(queued_len(cx, &session_id), 1, "Stop 后不得自动发送队首");
        assert!(
            view.read_with(cx, |view, _| view.queued_paused.contains(&session_id)),
            "Stop 后队列应暂停"
        );
    }

    /// 排队附件的落库编码 / 还原（文件与图片都走 JSON，图片字节走 base64）。
    #[test]
    fn queued_attachment_json_roundtrips_files_and_images() {
        use super::{
            decode_base64, decode_queued_files, decode_queued_images, encode_queued_files,
            encode_queued_images, AttachedImage,
        };

        let files = vec![AttachedFile {
            relative: "src/main.rs".to_string(),
            uri: "file:///tmp/src/main.rs".to_string(),
            mime: Some("text/x-rust".to_string()),
        }];
        let raw = encode_queued_files(&files).expect("文件附件应能编码");
        let decoded = decode_queued_files(Some(&raw));
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].relative, "src/main.rs");
        assert_eq!(decoded[0].uri, "file:///tmp/src/main.rs");
        assert_eq!(decoded[0].mime.as_deref(), Some("text/x-rust"));
        assert_eq!(encode_queued_files(&[]), None);

        let images = vec![AttachedImage {
            name: "shot.png".to_string(),
            mime: "image/png".to_string(),
            data: vec![0, 1, 2, 127, 128, 255, 64],
        }];
        let raw = encode_queued_images(&images).expect("图片附件应能编码");
        let decoded = decode_queued_images(Some(&raw));
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].name, "shot.png");
        assert_eq!(decoded[0].mime, "image/png");
        assert_eq!(decoded[0].data, images[0].data);
        assert_eq!(encode_queued_images(&[]), None);

        assert_eq!(decode_base64("Zm9v"), Some(b"foo".to_vec()));
        assert_eq!(decode_base64("!!!"), None);
        assert!(decode_queued_files(Some("not json")).is_empty());
        assert!(decode_queued_images(Some("not json")).is_empty());
    }

    /// 排队消息持久化：重启恢复顺序 / 附件 / 暂停态，暂停队列不自动发；
    /// 未暂停队列在历史加载后且空闲时才派发；删除会话级联清掉排队行。
    #[gpui_kit::test]
    fn queued_prompt_persists_restores_and_skips_paused_auto_dispatch(cx: &mut TestAppContext) {
        use crate::shell::workbench::store::StoredQueuedPrompt;

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("store")
                .add_workspace(&workspace_root)
                .expect("工作区")
        });
        let session_id = view.update(cx, |view, cx| {
            let session = view
                .store
                .as_ref()
                .expect("store")
                .create_session(&workspace.id)
                .expect("会话");
            view.reload(cx);
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("queue-test-agent".to_string())
            });
            view.select_session(&workspace.id, &session.id, cx);
            session.id
        });
        cx.run_until_parked();
        assert!(
            view.read_with(cx, |view, _| view.engine.borrow().is_some()),
            "真实配置目录应带引擎"
        );

        let saved = vec![
            StoredQueuedPrompt {
                text: "排队一".to_string(),
                files_json: Some(
                    r#"[{"relative":"src/lib.rs","uri":"file:///src/lib.rs","mime":"text/x-rust"}]"#
                        .to_string(),
                ),
                images_json: None,
            },
            StoredQueuedPrompt {
                text: "排队二".to_string(),
                files_json: None,
                images_json: None,
            },
        ];

        // 模拟上次退出时留下的「已暂停」队列。
        view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("store")
                .save_queued_prompts(&session_id, &saved, true)
                .expect("写库");
        });
        // 模拟重启后的空内存状态，再从库里恢复。
        view.update(cx, |view, cx| {
            view.queued.clear();
            view.queued_paused.clear();
            view.queued_loaded.clear();
            view.queued_dispatch_pending.clear();
            view.statuses.clear();
            view.chats.clear();
            view.history_requested.clear();
            view.sent_commands.clear();
            view.restore_queued(&session_id);
            let queue = view.queued.get(&session_id).expect("恢复队列");
            let texts: Vec<&str> = queue.iter().map(|prompt| prompt.text.as_str()).collect();
            assert_eq!(texts, ["排队一", "排队二"], "恢复顺序应与保存一致");
            assert_eq!(queue[0].files.len(), 1, "文件附件应还原");
            assert_eq!(queue[0].files[0].relative, "src/lib.rs");
            assert_eq!(queue[0].files[0].mime.as_deref(), Some("text/x-rust"));
            assert!(view.queued_paused.contains(&session_id), "暂停态应恢复");
            assert!(
                !view.queued_dispatch_pending.contains(&session_id),
                "暂停队列不得登记自动派发"
            );
            cx.notify();
        });

        // 历史回填完成后也不得自动发暂停队列。
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![EngineEvent::History {
                    session_id: sid.clone(),
                    messages: Vec::new(),
                }],
                cx,
            );
        });
        assert_eq!(
            view.read_with(cx, |view, _| {
                view.queued
                    .get(&session_id)
                    .map(std::collections::VecDeque::len)
                    .unwrap_or(0)
            }),
            2,
            "暂停队列在恢复后不得自动发送，应原样保留"
        );
        assert_eq!(
            view.read_with(cx, |view, _| {
                view.chats
                    .get(&session_id)
                    .map(|chat| {
                        chat.blocks
                            .iter()
                            .filter(|block| {
                                matches!(block, Block::User { text, .. } if text == "排队一")
                            })
                            .count()
                    })
                    .unwrap_or(0)
            }),
            0,
            "暂停队列不得往对话流里自动发消息"
        );

        // 用户点「继续发送」：解除暂停并发出队首，库里同步删掉已发的一条。
        view.update(cx, |view, cx| view.resume_queued(&session_id, cx));
        assert_eq!(
            view.read_with(cx, |view, _| view.statuses.get(&session_id).copied()),
            Some(SessionStatus::Running)
        );
        let remaining = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("store")
                .list_queued_prompts(&session_id)
                .expect("读库")
        });
        assert_eq!(remaining.prompts.len(), 1, "已发队首应从库里移除");
        assert_eq!(remaining.prompts[0].text, "排队二");
        assert!(!remaining.paused);

        // 运行中再入队一条：入队路径也应写回库。
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.composer.update(cx, |state, cx| {
                    state.set_value("排队三".to_string(), window, cx);
                });
                view.send_prompt(window, cx);
            });
        });
        let persisted = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("store")
                .list_queued_prompts(&session_id)
                .expect("读库")
        });
        let texts: Vec<&str> = persisted
            .prompts
            .iter()
            .map(|prompt| prompt.text.as_str())
            .collect();
        assert_eq!(texts, ["排队二", "排队三"], "入队后整队顺序应写回");

        // 未暂停队列恢复：历史加载完成后、会话空闲才自动发队首。
        view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("store")
                .save_queued_prompts(&session_id, &saved, false)
                .expect("写库");
            view.queued.clear();
            view.queued_paused.clear();
            view.queued_loaded.clear();
            view.queued_dispatch_pending.clear();
            view.statuses.clear();
            view.chats.clear();
            view.history_requested.clear();
            view.sent_commands.clear();
            view.restore_queued(&session_id);
            assert!(!view.queued_paused.contains(&session_id));
            assert!(
                view.queued_dispatch_pending.contains(&session_id),
                "未暂停且空闲的队列应等历史加载后派发"
            );
        });
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![EngineEvent::History {
                    session_id: sid.clone(),
                    messages: Vec::new(),
                }],
                cx,
            );
        });
        assert_eq!(
            view.read_with(cx, |view, _| {
                view.chats
                    .get(&session_id)
                    .map(|chat| {
                        chat.blocks
                            .iter()
                            .filter(|block| {
                                matches!(block, Block::User { text, .. } if text == "排队一")
                            })
                            .count()
                    })
                    .unwrap_or(0)
            }),
            1,
            "未暂停队列在历史加载后应自动发出队首"
        );
        let after_dispatch = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("store")
                .list_queued_prompts(&session_id)
                .expect("读库")
        });
        let remaining: Vec<&str> = after_dispatch
            .prompts
            .iter()
            .map(|prompt| prompt.text.as_str())
            .collect();
        assert_eq!(remaining, ["排队二"], "自动发出的队首应从库里移除");

        // 删除会话：级联删掉剩余排队行，内存缓存也清干净。
        view.update(cx, |view, cx| view.delete_session(&session_id, cx));
        view.update(cx, |view, cx| view.finalize_delete(&session_id, cx));
        assert!(view.read_with(cx, |view, _| !view.queued.contains_key(&session_id)));
        let left = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("store")
                .list_queued_prompts(&session_id)
                .expect("读库")
        });
        assert!(left.prompts.is_empty(), "删会话必须级联清掉排队消息");
    }

    /// 工作流发起卡：首页 Workflow 档位渲染选择器 / 步骤蓝图 / 人工确认徽标 / 开始按钮；
    /// 启动后按步骤顺序发提示词，遇闸门暂停，确认后继续，最后完成。
    #[gpui_kit::test]
    fn workflow_launch_card_starts_and_advances_through_approval_gate(cx: &mut TestAppContext) {
        use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
        use melody_engine::TurnUsage;

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let session_id = view.update(cx, |view, cx| {
            view.reload(cx);
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("workflow-test-agent".to_string())
            });
            view.home.select(HomeMode::Workflow);
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("草稿会话已是当前会话")
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        assert!(
            cx.debug_bounds("wb-workflow-card").is_some(),
            "工作流发起卡应渲染"
        );
        assert!(
            cx.debug_bounds("wb-workflow-picker").is_some(),
            "应有工作流选择器"
        );
        assert!(
            cx.debug_bounds("wb-workflow-step-0").is_some(),
            "应列出步骤蓝图"
        );
        assert!(
            cx.debug_bounds("wb-workflow-gate-0").is_some(),
            "内置模板第一步带人工确认闸门"
        );
        assert!(
            cx.debug_bounds("wb-workflow-start").is_some(),
            "应有开始按钮"
        );

        let workflow = WorkflowDefinition {
            id: "test-flow".to_string(),
            name: "测试流程".to_string(),
            description: "三步测试".to_string(),
            steps: vec![
                WorkflowStepConfig {
                    id: "a".to_string(),
                    name: "第一步".to_string(),
                    prompt: "执行 a".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: None,
                },
                WorkflowStepConfig {
                    id: "b".to_string(),
                    name: "第二步".to_string(),
                    prompt: "执行 b".to_string(),
                    agent_preset: None,
                    approval_gate: true,
                    parallel_group: None,
                },
                WorkflowStepConfig {
                    id: "c".to_string(),
                    name: "第三步".to_string(),
                    prompt: "执行 c".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: None,
                },
            ],
        };
        let started = view.update(cx, |view, cx| {
            view.start_workflow_run(&workflow, &session_id, cx)
        });
        assert!(started, "工作流应启动");
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行状态机已建立");
            assert_eq!(run.current_index(), 0);
            assert_eq!(run.total(), 3);
            assert!(run.is_running());
            let chat = view.chats.get(&session_id).expect("会话已入表");
            assert!(
                chat.blocks
                    .iter()
                    .any(|block| matches!(block, Block::User { text, .. } if text == "执行 a")),
                "第一步提示词应进入对话流"
            );
            assert_eq!(chat.status, SessionStatus::Running);
        });
        let node = view.update(cx, |view, _| {
            view.store.as_ref().expect("store").list().expect("列表")[0].clone()
        });
        assert_eq!(node.sessions.len(), 1, "启动工作流后草稿会话应落库");

        // 第一步结束（无闸门）→ 自动发第二步；同一批 Status Idle 不得把 Running 覆盖回 Idle。
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: sid.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: sid.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行中");
            assert_eq!(run.current_index(), 1);
            assert!(run.is_running());
            assert_eq!(
                run.step_state(0),
                crate::shell::workbench::workflow::WorkflowStepState::Done
            );
            assert_eq!(
                run.step_state(1),
                crate::shell::workbench::workflow::WorkflowStepState::Running
            );
            let chat = view.chats.get(&session_id).expect("会话");
            assert!(chat
                .blocks
                .iter()
                .any(|block| matches!(block, Block::User { text, .. } if text == "执行 b")));
            assert_eq!(chat.status, SessionStatus::Running);
            assert_eq!(
                view.statuses.get(&session_id).copied(),
                Some(SessionStatus::Running)
            );
        });

        // 第二步带闸门：回合结束停在等待确认，不自动发第三步。
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: sid.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: sid.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行中");
            assert_eq!(run.current_index(), 1);
            assert_eq!(
                run.phase(),
                &crate::shell::workbench::workflow::WorkflowRunPhase::AwaitingApproval
            );
            let chat = view.chats.get(&session_id).expect("会话");
            assert!(
                !chat
                    .blocks
                    .iter()
                    .any(|block| matches!(block, Block::User { text, .. } if text == "执行 c")),
                "闸门未确认前不得发下一步"
            );
            assert_eq!(chat.status, SessionStatus::Idle);
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("wb-workflow-progress").is_some(),
            "运行中对话区应显示工作流进度条"
        );
        assert!(
            cx.debug_bounds("wb-workflow-continue").is_some(),
            "闸门应提供继续按钮"
        );
        assert!(
            cx.debug_bounds("wb-workflow-stop").is_some(),
            "运行中应提供停止按钮"
        );

        // 确认闸门 → 发第三步。
        view.update(cx, |view, cx| view.continue_workflow(cx));
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行中");
            assert_eq!(run.current_index(), 2);
            assert!(run.is_running());
            let chat = view.chats.get(&session_id).expect("会话");
            assert!(chat
                .blocks
                .iter()
                .any(|block| matches!(block, Block::User { text, .. } if text == "执行 c")));
            assert_eq!(chat.status, SessionStatus::Running);
        });

        // 第三步结束 → 完成。
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: sid.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: sid.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行记录保留");
            assert_eq!(
                run.phase(),
                &crate::shell::workbench::workflow::WorkflowRunPhase::Completed
            );
            assert!(!run.is_active());
        });
        view.update(cx, |view, cx| view.dismiss_workflow(cx));
        assert!(view.read_with(cx, |view, _| view.workflow_run.is_none()));
    }

    /// 工作流停止：取消当前回合、不再推进；引擎报错则标记失败。
    #[gpui_kit::test]
    fn workflow_stop_cancels_and_engine_error_marks_failed(cx: &mut TestAppContext) {
        use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
        use melody_engine::TurnUsage;

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let session_id = view.update(cx, |view, cx| {
            view.reload(cx);
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("workflow-test-agent".to_string())
            });
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("草稿会话已是当前会话")
        });

        let workflow = WorkflowDefinition {
            id: "stop-flow".to_string(),
            name: "停止测试".to_string(),
            description: String::new(),
            steps: vec![
                WorkflowStepConfig {
                    id: "a".to_string(),
                    name: "第一步".to_string(),
                    prompt: "执行 a".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: None,
                },
                WorkflowStepConfig {
                    id: "b".to_string(),
                    name: "第二步".to_string(),
                    prompt: "执行 b".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: None,
                },
            ],
        };
        assert!(view.update(cx, |view, cx| view.start_workflow_run(
            &workflow,
            &session_id,
            cx
        )));
        view.update(cx, |view, cx| view.stop_workflow(cx));
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行记录保留");
            assert_eq!(
                run.phase(),
                &crate::shell::workbench::workflow::WorkflowRunPhase::Cancelled
            );
        });
        // 引擎随后的 TurnFinished(cancelled) + Status Idle 不得推进到第二步。
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: sid.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "cancelled".to_string(),
                        duration_ms: 5,
                    },
                    EngineEvent::Status {
                        session_id: sid.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行记录保留");
            assert_eq!(
                run.phase(),
                &crate::shell::workbench::workflow::WorkflowRunPhase::Cancelled
            );
            let chat = view.chats.get(&session_id).expect("会话");
            assert!(
                !chat
                    .blocks
                    .iter()
                    .any(|block| matches!(block, Block::User { text, .. } if text == "执行 b")),
                "停止后不得再发下一步"
            );
        });

        // 重新开始一条，引擎报错 → 失败并停在当前步。
        view.update(cx, |view, cx| view.dismiss_workflow(cx));
        assert!(view.update(cx, |view, cx| view.start_workflow_run(
            &workflow,
            &session_id,
            cx
        )));
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::Error {
                        session_id: sid.clone(),
                        message: "boom".to_string(),
                    },
                    EngineEvent::Status {
                        session_id: sid.clone(),
                        status: SessionStatus::Error,
                        error: Some("boom".to_string()),
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行记录保留");
            assert_eq!(
                run.phase(),
                &crate::shell::workbench::workflow::WorkflowRunPhase::Failed("boom".to_string())
            );
            assert_eq!(
                run.step_state(0),
                crate::shell::workbench::workflow::WorkflowStepState::Failed
            );
        });
    }

    fn last_sent_prompt(view: &WorkbenchView, session_id: &str) -> Option<(String, String)> {
        view.sent_commands
            .iter()
            .rev()
            .find_map(|command| match command {
                EngineCmd::SendPrompt { session, text } if session.session_id == session_id => {
                    Some((session.agent_id.clone(), text.clone()))
                }
                _ => None,
            })
    }

    fn user_text_present(view: &WorkbenchView, session_id: &str, text: &str) -> bool {
        view.chats.get(session_id).is_some_and(|chat| {
            chat.blocks.iter().any(|block| {
                matches!(
                    block,
                    Block::User { text: block_text, .. } if block_text == text
                )
            })
        })
    }

    /// 步骤预设与当前会话不同：推进到该步时在同一工作区新开会话，并把上一步
    /// 最终回复摘要作为交接上下文带过去；同预设 / 未设预设的后续步骤沿用新会话。
    #[gpui_kit::test]
    fn workflow_switches_session_on_step_preset_with_handoff_and_keeps_gate(
        cx: &mut TestAppContext,
    ) {
        use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
        use melody_engine::TurnUsage;

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let session_id = view.update(cx, |view, cx| {
            view.reload(cx);
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("workflow-test-agent".to_string())
            });
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("草稿会话已是当前会话")
        });

        let workflow = WorkflowDefinition {
            id: "switch-flow".to_string(),
            name: "切换流程".to_string(),
            description: String::new(),
            steps: vec![
                WorkflowStepConfig {
                    id: "plan".to_string(),
                    name: "拆解".to_string(),
                    prompt: "执行 plan".to_string(),
                    agent_preset: None,
                    approval_gate: true,
                    parallel_group: None,
                },
                WorkflowStepConfig {
                    id: "build".to_string(),
                    name: "实现".to_string(),
                    prompt: "执行 build".to_string(),
                    agent_preset: Some("workflow-switch-agent".to_string()),
                    approval_gate: true,
                    parallel_group: None,
                },
                WorkflowStepConfig {
                    id: "review".to_string(),
                    name: "审查".to_string(),
                    prompt: "执行 review".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: None,
                },
            ],
        };
        assert!(view.update(cx, |view, cx| view.start_workflow_run(
            &workflow,
            &session_id,
            cx
        )));
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行中");
            assert_eq!(run.session_id(), session_id, "第一步沿用起始会话");
            assert_eq!(run.session_preset(), Some("claude-code"));
            assert_eq!(
                last_sent_prompt(view, &session_id),
                Some(("claude-code".to_string(), "执行 plan".to_string())),
                "未设预设的第一步应下发当前会话的有效预设"
            );
            let chat = view.chats.get(&session_id).expect("会话");
            assert!(chat
                .blocks
                .iter()
                .any(|block| matches!(block, Block::User { text, .. } if text == "执行 plan")));
            // 第一步的最终回复将作为交接摘要。
            let chat = view.chats.get_mut(&session_id).expect("会话");
            chat.blocks.push(Block::Assistant(AssistantBlock {
                text: "第一步结论：拆成 3 项".to_string(),
                thinking: String::new(),
                thinking_open: false,
                streaming: false,
                usage: None,
                duration_ms: 0,
                message_id: None,
            }));
        });

        // 闸门步骤结束：暂停，不切换会话、不发下一步。
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: sid.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: sid.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行中");
            assert_eq!(
                run.phase(),
                &crate::shell::workbench::workflow::WorkflowRunPhase::AwaitingApproval
            );
            assert_eq!(run.session_id(), session_id);
            assert_eq!(run.session_preset(), Some("claude-code"));
        });

        // 确认闸门 → 第二步换了预设：新建会话并切过去，带交接摘要。
        view.update(cx, |view, cx| view.continue_workflow(cx));
        let (new_session_id, sessions) = view.update(cx, |view, _| {
            let new_id = view.active_session.clone().expect("活动会话");
            let sessions = view.store.as_ref().expect("store").list().expect("列表")[0]
                .sessions
                .clone();
            (new_id, sessions)
        });
        assert_ne!(new_session_id, session_id, "切换后活动会话应变为新会话");
        assert_eq!(sessions.len(), 2, "同一工作区下应新增一个会话");
        let switched = sessions
            .iter()
            .find(|session| session.id == new_session_id)
            .expect("新会话已落库");
        assert_eq!(switched.workspace_id, workspace.id);
        assert_eq!(switched.agent_id, "workflow-switch-agent");
        assert!(
            switched.title.contains("切换流程") && switched.title.contains("实现"),
            "新会话标题应标明工作流与步骤：{}",
            switched.title
        );
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行中");
            assert_eq!(run.session_id(), new_session_id);
            assert_eq!(run.session_preset(), Some("workflow-switch-agent"));
            assert_eq!(
                run.step_state(0),
                crate::shell::workbench::workflow::WorkflowStepState::Done
            );
            assert_eq!(
                run.step_state(1),
                crate::shell::workbench::workflow::WorkflowStepState::Running
            );
            let sent = last_sent_prompt(view, &new_session_id).expect("新会话应收到 SendPrompt");
            assert_eq!(sent.0, "workflow-switch-agent");
            assert!(sent.1.contains("执行 build"), "{}", sent.1);
            let chat = view.chats.get(&new_session_id).expect("新会话对话流");
            let user_text = chat
                .blocks
                .iter()
                .find_map(|block| match block {
                    Block::User { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .expect("新会话应收到交接后的步骤提示词");
            assert!(user_text.contains("【工作流交接】"), "{user_text}");
            assert!(user_text.contains("第一步结论：拆成 3 项"), "{user_text}");
            assert!(user_text.contains("不是完整上下文"), "{user_text}");
            assert!(user_text.contains("执行 build"), "{user_text}");
            assert_eq!(chat.status, SessionStatus::Running);
            let old_chat = view.chats.get(&session_id).expect("旧会话对话流");
            assert!(
                old_chat.blocks.iter().any(|block| matches!(
                    block,
                    Block::Notice { text } if text.contains("已切换到新会话")
                )),
                "旧会话应如实提示工作流已切到新会话"
            );
        });

        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("wb-workflow-progress").is_some(),
            "新会话上应继续显示工作流进度卡"
        );
        assert!(
            cx.debug_bounds("wb-workflow-switch-1").is_some(),
            "进度蓝图应标出新会话步骤"
        );
        assert!(
            cx.debug_bounds("wb-workflow-switch-0").is_none(),
            "沿用会话的步骤不应标新会话"
        );

        // 换会话后的第二步自带闸门：回合结束应停在新会话的等待确认态。
        let sid = new_session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: sid.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: sid.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行中");
            assert_eq!(
                run.phase(),
                &crate::shell::workbench::workflow::WorkflowRunPhase::AwaitingApproval
            );
            assert_eq!(run.session_id(), new_session_id);
            assert_eq!(
                run.step_state(1),
                crate::shell::workbench::workflow::WorkflowStepState::AwaitingApproval
            );
            let chat = view.chats.get(&new_session_id).expect("新会话");
            assert!(
                !chat.blocks.iter().any(
                    |block| matches!(block, Block::User { text, .. } if text == "执行 review")
                ),
                "新会话里的闸门确认前不得发下一步"
            );
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("wb-workflow-continue").is_some(),
            "换会话后的闸门仍应提供继续按钮"
        );
        view.update(cx, |view, cx| view.continue_workflow(cx));

        // 第三步未指定预设：沿用第二步的新会话，不再新建会话，提示词不加交接头。
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行中");
            assert_eq!(run.session_id(), new_session_id);
            assert_eq!(run.current_index(), 2);
            assert!(run.is_running());
            let sessions = view.store.as_ref().expect("store").list().expect("列表")[0]
                .sessions
                .len();
            assert_eq!(sessions, 2, "未指定预设的步骤复用当前会话");
            let chat = view.chats.get(&new_session_id).expect("新会话");
            let last_user = chat.blocks.iter().rev().find_map(|block| match block {
                Block::User { text, .. } => Some(text.as_str()),
                _ => None,
            });
            assert_eq!(last_user, Some("执行 review"));
            assert_eq!(chat.status, SessionStatus::Running);
            assert_eq!(
                last_sent_prompt(view, &new_session_id),
                Some((
                    "workflow-switch-agent".to_string(),
                    "执行 review".to_string()
                )),
                "未设预设的后续步骤必须用当前会话预设，而不是 Composer 的 Agent"
            );
        });

        let sid = new_session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: sid.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: sid.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行记录保留");
            assert_eq!(
                run.phase(),
                &crate::shell::workbench::workflow::WorkflowRunPhase::Completed
            );
        });
    }

    /// 第一步就指定了与起始会话不同的预设：启动时直接在新会话里跑，空草稿不落库。
    #[gpui_kit::test]
    fn workflow_first_step_preset_switches_from_draft_without_leaving_empty_session(
        cx: &mut TestAppContext,
    ) {
        use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
        use melody_engine::TurnUsage;

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let draft_id = view.update(cx, |view, cx| {
            view.reload(cx);
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("草稿会话")
        });
        let workflow = WorkflowDefinition {
            id: "first-switch".to_string(),
            name: "首步切换".to_string(),
            description: String::new(),
            steps: vec![
                WorkflowStepConfig {
                    id: "a".to_string(),
                    name: "第一步".to_string(),
                    prompt: "执行 a".to_string(),
                    agent_preset: Some("first-step-agent".to_string()),
                    approval_gate: false,
                    parallel_group: None,
                },
                WorkflowStepConfig {
                    id: "b".to_string(),
                    name: "第二步".to_string(),
                    prompt: "执行 b".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: None,
                },
            ],
        };
        assert!(view.update(cx, |view, cx| view
            .start_workflow_run(&workflow, &draft_id, cx)));
        view.update(cx, |view, _| {
            let active = view.active_session.clone().expect("活动会话");
            assert_ne!(active, draft_id);
            let run = view.workflow_run.as_ref().expect("运行中");
            assert_eq!(run.session_id(), active);
            assert_eq!(run.session_preset(), Some("first-step-agent"));
            let sessions = view.store.as_ref().expect("store").list().expect("列表")[0]
                .sessions
                .clone();
            assert_eq!(sessions.len(), 1, "被替换的空草稿不应落库");
            assert_eq!(sessions[0].id, active);
            assert_eq!(sessions[0].agent_id, "first-step-agent");
            let chat = view.chats.get(&active).expect("新会话");
            let user_text = chat
                .blocks
                .iter()
                .find_map(|block| match block {
                    Block::User { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .expect("新会话应收到第一步提示词");
            assert_eq!(user_text, "执行 a", "第一步没有上一步可交接");
        });

        let active = view.read_with(cx, |view, _| view.active_session.clone().expect("活动会话"));
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: active.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: active.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行中");
            assert_eq!(run.session_id(), active, "未指定预设的第二步沿用新会话");
            let sessions = view.store.as_ref().expect("store").list().expect("列表")[0]
                .sessions
                .len();
            assert_eq!(sessions, 1);
        });
    }

    /// 交接摘要只取刚结束的步骤：上一步只有工具调用时，不得把更早步骤的助手回复当摘要。
    #[gpui_kit::test]
    fn workflow_handoff_ignores_earlier_assistant_text_when_previous_step_is_tool_only(
        cx: &mut TestAppContext,
    ) {
        use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
        use melody_engine::{ToolCallView, TurnUsage};

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let session_id = view.update(cx, |view, cx| {
            view.reload(cx);
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("草稿会话")
        });
        let workflow = WorkflowDefinition {
            id: "tool-only-handoff".to_string(),
            name: "工具步骤交接".to_string(),
            description: String::new(),
            steps: vec![
                WorkflowStepConfig {
                    id: "a".to_string(),
                    name: "第一步".to_string(),
                    prompt: "执行 a".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: None,
                },
                WorkflowStepConfig {
                    id: "b".to_string(),
                    name: "工具步骤".to_string(),
                    prompt: "执行 b".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: None,
                },
                WorkflowStepConfig {
                    id: "c".to_string(),
                    name: "切换步骤".to_string(),
                    prompt: "执行 c".to_string(),
                    agent_preset: Some("workflow-switch-agent".to_string()),
                    approval_gate: false,
                    parallel_group: None,
                },
            ],
        };
        assert!(view.update(cx, |view, cx| view.start_workflow_run(
            &workflow,
            &session_id,
            cx
        )));
        view.update(cx, |view, _| {
            let chat = view.chats.get_mut(&session_id).expect("会话");
            chat.blocks.push(Block::Assistant(AssistantBlock {
                text: "更早步骤的结论".to_string(),
                thinking: String::new(),
                thinking_open: false,
                streaming: false,
                usage: None,
                duration_ms: 0,
                message_id: None,
            }));
        });
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: sid.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: sid.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        // 第二步只有工具调用，没有助手正文。
        view.update(cx, |view, _| {
            let chat = view.chats.get_mut(&session_id).expect("会话");
            chat.blocks.push(Block::Tool {
                view: ToolCallView {
                    id: "tool-1".to_string(),
                    tool_name: Some("bash".to_string()),
                    plugin_name: None,
                    title: "运行测试".to_string(),
                    kind: "execute".to_string(),
                    status: "completed".to_string(),
                    content: "ok".to_string(),
                    input: None,
                    output: None,
                    diffs: Vec::new(),
                    locations: Vec::new(),
                    duration_ms: Some(1),
                },
                expanded: false,
            });
        });
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: sid.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: sid.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            let new_id = view.active_session.clone().expect("活动会话");
            assert_ne!(new_id, session_id, "第三步应切换到新会话");
            let chat = view.chats.get(&new_id).expect("新会话对话流");
            let user_text = chat
                .blocks
                .iter()
                .find_map(|block| match block {
                    Block::User { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .expect("新会话应收到第三步提示词");
            assert!(
                user_text.contains("没有可用的文字回复摘要"),
                "工具步骤没有助手正文时必须如实说明没有摘要：{user_text}"
            );
            assert!(
                !user_text.contains("更早步骤的结论"),
                "不得把更早步骤的助手回复冒充为上一步摘要：{user_text}"
            );
            assert!(user_text.contains("执行 c"), "{user_text}");
        });
    }

    /// 步骤预设缺失 / 启动失败：标记运行失败并给出清晰中文错误，不切走会话。
    #[gpui_kit::test]
    fn workflow_switch_failures_mark_run_failed_with_clear_error(cx: &mut TestAppContext) {
        use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
        use melody_engine::TurnUsage;

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let session_id = view.update(cx, |view, cx| {
            view.reload(cx);
            view.agents = vec![
                AgentSummary {
                    id: "claude-code".to_string(),
                    name: "Claude Code".to_string(),
                    description: String::new(),
                    installed: true,
                    version: None,
                    managed_version: None,
                    acp: AgentAcpState::Ready,
                    acp_note: None,
                    install_hint: None,
                    distribution: None,
                },
                AgentSummary {
                    id: "codex".to_string(),
                    name: "Codex".to_string(),
                    description: String::new(),
                    installed: true,
                    version: None,
                    managed_version: None,
                    acp: AgentAcpState::Ready,
                    acp_note: None,
                    install_hint: None,
                    distribution: None,
                },
            ];
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("claude-code".to_string())
            });
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("草稿会话")
        });

        let missing_preset = WorkflowDefinition {
            id: "missing-preset".to_string(),
            name: "缺失预设".to_string(),
            description: String::new(),
            steps: vec![
                WorkflowStepConfig {
                    id: "a".to_string(),
                    name: "第一步".to_string(),
                    prompt: "执行 a".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: None,
                },
                WorkflowStepConfig {
                    id: "b".to_string(),
                    name: "第二步".to_string(),
                    prompt: "执行 b".to_string(),
                    agent_preset: Some("ghost-agent".to_string()),
                    approval_gate: false,
                    parallel_group: None,
                },
            ],
        };
        assert!(view.update(cx, |view, cx| view.start_workflow_run(
            &missing_preset,
            &session_id,
            cx
        )));
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: sid.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: sid.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行记录保留");
            match run.phase() {
                crate::shell::workbench::workflow::WorkflowRunPhase::Failed(message) => {
                    assert!(message.contains("ghost-agent"), "{message}");
                    assert!(message.contains("找不到"), "{message}");
                }
                other => panic!("缺失预设应把工作流标记为失败，实际：{other:?}"),
            }
            assert_eq!(run.session_id(), session_id, "失败时不切换会话");
            assert_eq!(
                run.session_preset(),
                Some("claude-code"),
                "切换失败后进度卡当前 Agent 仍应是原会话预设，而不是未启动的 ghost-agent"
            );
            assert_eq!(
                run.step_state(1),
                crate::shell::workbench::workflow::WorkflowStepState::Failed
            );
            assert_eq!(
                view.active_session.as_deref(),
                Some(session_id.as_str()),
                "缺失预设不应把用户切去别的会话"
            );
            let sessions = view.store.as_ref().expect("store").list().expect("列表")[0]
                .sessions
                .len();
            assert_eq!(sessions, 1, "失败时不应留下半成品新会话");
            let chat = view.chats.get(&session_id).expect("会话");
            assert!(
                !chat
                    .blocks
                    .iter()
                    .any(|block| matches!(block, Block::User { text, .. } if text == "执行 b")),
                "缺失预设的步骤提示词不得发出"
            );
        });

        // 草稿上第一步就切换失败：保留原草稿会话，不把用户留在不存在的会话里。
        let draft_id = view.update(cx, |view, cx| {
            view.dismiss_workflow(cx);
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("新草稿会话")
        });
        let first_step_missing = WorkflowDefinition {
            id: "first-step-missing".to_string(),
            name: "首步缺失".to_string(),
            description: String::new(),
            steps: vec![WorkflowStepConfig {
                id: "a".to_string(),
                name: "第一步".to_string(),
                prompt: "执行 a".to_string(),
                agent_preset: Some("ghost-agent".to_string()),
                approval_gate: false,
                parallel_group: None,
            }],
        };
        assert!(view.update(cx, |view, cx| view.start_workflow_run(
            &first_step_missing,
            &draft_id,
            cx
        )));
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行记录保留");
            match run.phase() {
                crate::shell::workbench::workflow::WorkflowRunPhase::Failed(message) => {
                    assert!(message.contains("ghost-agent"), "{message}");
                }
                other => panic!("首步缺失预设应标记失败，实际：{other:?}"),
            }
            assert_eq!(view.active_session.as_deref(), Some(draft_id.as_str()));
            assert_eq!(
                run.session_preset(),
                Some("claude-code"),
                "首步切换失败时当前预设保持原值"
            );
            assert!(
                view.draft_session
                    .as_ref()
                    .is_some_and(|draft| draft.id == draft_id),
                "切换失败时草稿会话必须保留"
            );
            let sessions = view.store.as_ref().expect("store").list().expect("列表")[0]
                .sessions
                .len();
            assert_eq!(sessions, 1, "失败时不应落库新会话");
        });

        // 启动新会话失败（引擎不可用）：同样标记失败且不切走会话。
        view.update(cx, |view, cx| {
            view.dismiss_workflow(cx);
            view.select_session(&workspace.id, &session_id, cx);
        });
        let gated = WorkflowDefinition {
            id: "store-failure".to_string(),
            name: "启动失败".to_string(),
            description: String::new(),
            steps: vec![
                WorkflowStepConfig {
                    id: "a".to_string(),
                    name: "第一步".to_string(),
                    prompt: "执行 a".to_string(),
                    agent_preset: None,
                    approval_gate: true,
                    parallel_group: None,
                },
                WorkflowStepConfig {
                    id: "b".to_string(),
                    name: "第二步".to_string(),
                    prompt: "执行 b".to_string(),
                    agent_preset: Some("codex".to_string()),
                    approval_gate: false,
                    parallel_group: None,
                },
            ],
        };
        assert!(view.update(cx, |view, cx| view.start_workflow_run(
            &gated,
            &session_id,
            cx
        )));
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: sid.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: sid.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        // 确认前引擎掉线：切换新会话失败，工作流标记失败并保留原会话。
        let engine_handle = view.update(cx, |view, _| view.engine.borrow_mut().take());
        assert!(engine_handle.is_some(), "测试用引擎句柄存在");
        view.update(cx, |view, cx| view.continue_workflow(cx));
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行记录保留");
            match run.phase() {
                crate::shell::workbench::workflow::WorkflowRunPhase::Failed(message) => {
                    assert!(message.contains("引擎不可用"), "{message}");
                }
                other => panic!("启动新会话失败应标记失败，实际：{other:?}"),
            }
            assert_eq!(view.active_session.as_deref(), Some(session_id.as_str()));
            assert_eq!(
                run.session_preset(),
                Some("claude-code"),
                "启动新会话失败后当前预设保持原会话预设"
            );
        });
        drop(engine_handle);
    }

    /// 非闸门切换：旧会话的排队消息整队转到新会话，旧会话不会在 Status Idle 时并发发出。
    #[gpui_kit::test]
    fn workflow_non_gated_switch_transfers_old_session_queue_to_new_session(
        cx: &mut TestAppContext,
    ) {
        use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
        use melody_engine::TurnUsage;

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let session_id = view.update(cx, |view, cx| {
            view.reload(cx);
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("草稿会话")
        });
        let workflow = WorkflowDefinition {
            id: "queue-switch".to_string(),
            name: "队列切换".to_string(),
            description: String::new(),
            steps: vec![
                WorkflowStepConfig {
                    id: "a".to_string(),
                    name: "第一步".to_string(),
                    prompt: "执行 a".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: None,
                },
                WorkflowStepConfig {
                    id: "b".to_string(),
                    name: "切换步骤".to_string(),
                    prompt: "执行 b".to_string(),
                    agent_preset: Some("queue-switch-agent".to_string()),
                    approval_gate: false,
                    parallel_group: None,
                },
                WorkflowStepConfig {
                    id: "c".to_string(),
                    name: "最后一步".to_string(),
                    prompt: "执行 c".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: None,
                },
            ],
        };
        assert!(view.update(cx, |view, cx| view.start_workflow_run(
            &workflow,
            &session_id,
            cx
        )));
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.composer.update(cx, |state, cx| {
                    state.set_value("排队消息".to_string(), window, cx)
                });
                view.send_prompt(window, cx);
            });
        });
        view.update(cx, |view, _| {
            assert_eq!(
                view.queued
                    .get(&session_id)
                    .map(|queue| queue.iter().map(|p| p.text.as_str()).collect::<Vec<_>>()),
                Some(vec!["排队消息"]),
                "运行中的用户消息先入旧会话队列"
            );
        });

        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: sid.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: sid.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        let new_session_id =
            view.read_with(cx, |view, _| view.active_session.clone().expect("活动会话"));
        assert_ne!(new_session_id, session_id, "非闸门切换应进入新会话");
        view.update(cx, |view, _| {
            assert!(
                view.queued
                    .get(&session_id)
                    .is_none_or(|queue| queue.is_empty()),
                "旧会话队列应已清空"
            );
            let moved = view.queued.get(&new_session_id).expect("新会话应接手队列");
            assert_eq!(moved.len(), 1);
            assert_eq!(moved[0].text, "排队消息");
            assert!(
                !user_text_present(view, &session_id, "排队消息"),
                "旧会话不得并发收到排队消息"
            );
            assert!(
                !user_text_present(view, &new_session_id, "排队消息"),
                "新会话正在跑工作流步骤，排队消息不得插进步骤之间"
            );
            assert!(
                !view.sent_commands.iter().any(|command| matches!(
                    command,
                    EngineCmd::SendPrompt { text, .. } if text == "排队消息"
                )),
                "切换瞬间不得把队列消息发出去"
            );
        });
        let stored_old = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("store")
                .list_queued_prompts(&session_id)
                .expect("读旧队列")
        });
        assert!(stored_old.prompts.is_empty(), "旧会话落库队列应清空");
        let stored_new = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("store")
                .list_queued_prompts(&new_session_id)
                .expect("读新队列")
        });
        assert_eq!(stored_new.prompts.len(), 1);
        assert_eq!(stored_new.prompts[0].text, "排队消息");

        // 第二步结束 → 第三步沿用新会话且仍在运行：队列继续等待，不插进步骤之间。
        let sid = new_session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: sid.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: sid.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行中");
            assert_eq!(run.current_index(), 2);
            assert_eq!(
                view.queued
                    .get(&new_session_id)
                    .map(|queue| queue.len())
                    .unwrap_or(0),
                1,
                "工作流运行期间队列继续留到结束后"
            );
            assert!(
                !view.sent_commands.iter().any(|command| matches!(
                    command,
                    EngineCmd::SendPrompt { text, .. } if text == "排队消息"
                )),
                "步骤之间不得插队派发"
            );
        });

        // 最后一步结束 → 工作流完成，队列消息在新会话里正常派发。
        let sid = new_session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: sid.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: sid.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            assert_eq!(
                last_sent_prompt(view, &new_session_id).map(|(_, text)| text),
                Some("排队消息".to_string()),
                "工作流完成后排队消息应在接手它的新会话发出"
            );
            assert!(user_text_present(view, &new_session_id, "排队消息"));
            assert!(!user_text_present(view, &session_id, "排队消息"));
        });
    }

    /// 闸门切换：等待确认期间排队的消息随切换转到新会话，不留在旧会话无人接手。
    #[gpui_kit::test]
    fn workflow_gated_switch_transfers_queued_prompts_in_order(cx: &mut TestAppContext) {
        use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
        use melody_engine::TurnUsage;

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let session_id = view.update(cx, |view, cx| {
            view.reload(cx);
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("草稿会话")
        });
        let workflow = WorkflowDefinition {
            id: "gated-queue-switch".to_string(),
            name: "闸门队列切换".to_string(),
            description: String::new(),
            steps: vec![
                WorkflowStepConfig {
                    id: "a".to_string(),
                    name: "第一步".to_string(),
                    prompt: "执行 a".to_string(),
                    agent_preset: None,
                    approval_gate: true,
                    parallel_group: None,
                },
                WorkflowStepConfig {
                    id: "b".to_string(),
                    name: "切换步骤".to_string(),
                    prompt: "执行 b".to_string(),
                    agent_preset: Some("queue-gate-agent".to_string()),
                    approval_gate: false,
                    parallel_group: None,
                },
            ],
        };
        assert!(view.update(cx, |view, cx| view.start_workflow_run(
            &workflow,
            &session_id,
            cx
        )));
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.composer.update(cx, |state, cx| {
                    state.set_value("闸门排队一".to_string(), window, cx)
                });
                view.send_prompt(window, cx);
            });
        });
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: sid.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: sid.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            assert_eq!(
                view.workflow_run.as_ref().expect("运行中").phase(),
                &crate::shell::workbench::workflow::WorkflowRunPhase::AwaitingApproval
            );
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.composer.update(cx, |state, cx| {
                    state.set_value("闸门排队二".to_string(), window, cx)
                });
                view.send_prompt(window, cx);
            });
        });
        view.update(cx, |view, _| {
            assert_eq!(
                view.queued
                    .get(&session_id)
                    .map(|queue| queue.iter().map(|p| p.text.as_str()).collect::<Vec<_>>()),
                Some(vec!["闸门排队一", "闸门排队二"]),
                "闸门等待期间的排队消息留在旧会话"
            );
        });

        view.update(cx, |view, cx| view.continue_workflow(cx));
        let new_session_id =
            view.read_with(cx, |view, _| view.active_session.clone().expect("活动会话"));
        assert_ne!(new_session_id, session_id);
        view.update(cx, |view, _| {
            assert!(
                view.queued
                    .get(&session_id)
                    .is_none_or(|queue| queue.is_empty()),
                "旧会话队列应随切换清空"
            );
            let moved = view.queued.get(&new_session_id).expect("新会话接手队列");
            assert_eq!(
                moved.iter().map(|p| p.text.as_str()).collect::<Vec<_>>(),
                vec!["闸门排队一", "闸门排队二"],
                "排队顺序必须保留"
            );
            assert!(
                !view.sent_commands.iter().any(|command| matches!(
                    command,
                    EngineCmd::SendPrompt { text, .. }
                        if text == "闸门排队一" || text == "闸门排队二"
                )),
                "闸门切换后不得立即派发排队消息"
            );
            assert!(!user_text_present(view, &session_id, "闸门排队一"));
            assert!(!user_text_present(view, &new_session_id, "闸门排队一"));
        });
        let stored_old = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("store")
                .list_queued_prompts(&session_id)
                .expect("读旧队列")
        });
        assert!(stored_old.prompts.is_empty());
        let stored_new = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("store")
                .list_queued_prompts(&new_session_id)
                .expect("读新队列")
        });
        assert_eq!(
            stored_new
                .prompts
                .iter()
                .map(|prompt| prompt.text.as_str())
                .collect::<Vec<_>>(),
            vec!["闸门排队一", "闸门排队二"]
        );
    }

    fn sent_prompt(view: &WorkbenchView, needle: &str) -> Option<(String, String, String)> {
        view.sent_commands
            .iter()
            .rev()
            .find_map(|command| match command {
                EngineCmd::SendPrompt { session, text } if text.contains(needle) => Some((
                    session.session_id.clone(),
                    session.agent_id.clone(),
                    text.clone(),
                )),
                _ => None,
            })
    }

    /// 并行组：前一步结束后，组内两步各自新开独立会话并发派发，都带上一步交接摘要；
    /// 两步都完成才结束整条工作流。
    #[gpui_kit::test]
    fn workflow_parallel_group_runs_separate_sessions_concurrently_with_handoff(
        cx: &mut TestAppContext,
    ) {
        use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
        use melody_engine::TurnUsage;

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let session_id = view.update(cx, |view, cx| {
            view.reload(cx);
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("workflow-test-agent".to_string())
            });
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("草稿会话已是当前会话")
        });

        let workflow = WorkflowDefinition {
            id: "parallel-flow".to_string(),
            name: "并行流程".to_string(),
            description: String::new(),
            steps: vec![
                WorkflowStepConfig {
                    id: "plan".to_string(),
                    name: "拆解".to_string(),
                    prompt: "执行 a".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: None,
                },
                WorkflowStepConfig {
                    id: "front".to_string(),
                    name: "并行一".to_string(),
                    prompt: "执行 b".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: Some("g".to_string()),
                },
                WorkflowStepConfig {
                    id: "back".to_string(),
                    name: "并行二".to_string(),
                    prompt: "执行 c".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: Some("g".to_string()),
                },
            ],
        };
        assert!(view.update(cx, |view, cx| view.start_workflow_run(
            &workflow,
            &session_id,
            cx
        )));
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行中");
            assert_eq!(run.session_id(), session_id, "第一步沿用起始会话");
            assert_eq!(run.step_state(0), WorkflowStepState::Running);
            assert_eq!(run.step_state(1), WorkflowStepState::Pending);
            let chat = view.chats.get_mut(&session_id).expect("会话");
            chat.blocks.push(Block::Assistant(AssistantBlock {
                text: "拆解结论：两项并行".to_string(),
                thinking: String::new(),
                thinking_open: false,
                streaming: false,
                usage: None,
                duration_ms: 0,
                message_id: None,
            }));
        });

        // 第一步结束 → 并行组两步同时派发。
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: sid.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: sid.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });

        let (a_session, b_session) = view.update(cx, |view, _| {
            let prompt_a = sent_prompt(view, "执行 b").expect("并行一应收到展开后的提示词");
            let prompt_b = sent_prompt(view, "执行 c").expect("并行二应收到展开后的提示词");
            assert_ne!(prompt_a.0, session_id, "并行步骤必须使用新会话");
            assert_ne!(prompt_b.0, session_id, "并行步骤必须使用新会话");
            assert_ne!(prompt_a.0, prompt_b.0, "同预设的并行步骤也必须各自独立会话");
            assert_eq!(prompt_a.1, "claude-code");
            assert_eq!(prompt_b.1, "claude-code");
            for (text, step_prompt) in [(&prompt_a.2, "执行 b"), (&prompt_b.2, "执行 c")] {
                assert!(text.contains("【工作流交接】"), "{text}");
                assert!(text.contains("拆解结论：两项并行"), "{text}");
                assert!(text.contains("不是完整上下文"), "{text}");
                assert!(text.contains(step_prompt), "{text}");
            }
            let sessions = view.store.as_ref().expect("store").list().expect("列表")[0]
                .sessions
                .clone();
            assert_eq!(sessions.len(), 3, "起始会话 + 两个并行新会话");
            for new_id in [&prompt_a.0, &prompt_b.0] {
                let session = sessions
                    .iter()
                    .find(|session| &session.id == new_id)
                    .expect("新会话已落库");
                assert_eq!(session.workspace_id, workspace.id);
                assert_eq!(session.agent_id, "claude-code");
            }
            assert_eq!(
                view.active_session.as_deref(),
                Some(prompt_b.0.as_str()),
                "组内最后一步的会话成为活动会话"
            );
            let run = view.workflow_run.as_ref().expect("运行中");
            assert!(run.is_running());
            assert_eq!(run.step_state(0), WorkflowStepState::Done);
            assert_eq!(run.step_state(1), WorkflowStepState::Running);
            assert_eq!(run.step_state(2), WorkflowStepState::Running);
            assert_eq!(run.session_id(), prompt_b.0);
            assert_eq!(run.session_preset(), Some("claude-code"));
            assert!(run.progress_label().contains("并行组「g」"));
            assert_eq!(
                view.statuses.get(&prompt_a.0).copied(),
                Some(SessionStatus::Running)
            );
            assert_eq!(
                view.statuses.get(&prompt_b.0).copied(),
                Some(SessionStatus::Running)
            );
            (prompt_a.0, prompt_b.0)
        });

        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("wb-workflow-progress").is_some(),
            "并行会话上应显示工作流进度卡"
        );
        assert!(
            cx.debug_bounds("wb-workflow-parallel-1").is_some(),
            "蓝图应渲染并行组容器"
        );
        assert!(
            cx.debug_bounds("wb-workflow-switch-1").is_some()
                && cx.debug_bounds("wb-workflow-switch-2").is_some(),
            "并行步骤应各自标出独立会话"
        );

        // 只有一步结束：继续等另一步，不提前完成。
        let first = a_session.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: first.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: first.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行中");
            assert!(run.is_running());
            assert_eq!(run.step_state(0), WorkflowStepState::Done);
            assert_eq!(run.step_state(1), WorkflowStepState::Done);
            assert_eq!(run.step_state(2), WorkflowStepState::Running);
            assert_eq!(
                view.statuses.get(&a_session).copied(),
                Some(SessionStatus::Idle),
                "已完成的并行会话应回到 Idle，不能被误标为运行中"
            );
        });

        // 最后一步结束 → 整组完成，工作流完成。
        let second = b_session.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: second.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: second.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行记录保留");
            assert_eq!(run.phase(), &WorkflowRunPhase::Completed);
            assert_eq!(run.step_state(0), WorkflowStepState::Done);
            assert_eq!(run.step_state(1), WorkflowStepState::Done);
            assert_eq!(run.step_state(2), WorkflowStepState::Done);
        });
    }

    /// 并行组带人工确认闸门：整组全部完成后才等待确认，确认后从组内最后一步会话继续。
    #[gpui_kit::test]
    fn workflow_parallel_group_gate_waits_for_all_then_continues_on_last_session(
        cx: &mut TestAppContext,
    ) {
        use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
        use melody_engine::TurnUsage;

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let draft_id = view.update(cx, |view, cx| {
            view.reload(cx);
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("workflow-test-agent".to_string())
            });
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("草稿会话")
        });

        let workflow = WorkflowDefinition {
            id: "parallel-gate".to_string(),
            name: "并行闸门".to_string(),
            description: String::new(),
            steps: vec![
                WorkflowStepConfig {
                    id: "a".to_string(),
                    name: "并行一".to_string(),
                    prompt: "执行 a".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: Some("g".to_string()),
                },
                WorkflowStepConfig {
                    id: "b".to_string(),
                    name: "并行二".to_string(),
                    prompt: "执行 b".to_string(),
                    agent_preset: None,
                    approval_gate: true,
                    parallel_group: Some("g".to_string()),
                },
                WorkflowStepConfig {
                    id: "c".to_string(),
                    name: "后续".to_string(),
                    prompt: "执行 c".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: None,
                },
            ],
        };
        assert!(view.update(cx, |view, cx| view
            .start_workflow_run(&workflow, &draft_id, cx)));

        let (a_session, b_session) = view.update(cx, |view, _| {
            let prompt_a = sent_prompt(view, "执行 a").expect("并行一应已派发");
            let prompt_b = sent_prompt(view, "执行 b").expect("并行二应已派发");
            assert_ne!(prompt_a.0, prompt_b.0, "并行步骤各自独立会话");
            assert!(
                !prompt_a.2.contains("【工作流交接】") && !prompt_b.2.contains("【工作流交接】"),
                "第一组没有上一步可交接"
            );
            let sessions = view.store.as_ref().expect("store").list().expect("列表")[0]
                .sessions
                .clone();
            assert_eq!(
                sessions.len(),
                2,
                "空草稿被两个并行新会话替换，不应落库空会话"
            );
            assert!(!view.chats.contains_key(&draft_id), "空草稿对话流应被清理");
            assert_eq!(
                view.active_session.as_deref(),
                Some(prompt_b.0.as_str()),
                "组内最后一步的会话成为活动会话"
            );
            let run = view.workflow_run.as_ref().expect("运行中");
            assert_eq!(run.step_state(0), WorkflowStepState::Running);
            assert_eq!(run.step_state(1), WorkflowStepState::Running);
            assert_eq!(run.step_state(2), WorkflowStepState::Pending);
            (prompt_a.0, prompt_b.0)
        });

        // 第一步完成：还没到闸门。
        let first = a_session.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: first.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: first.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行中");
            assert!(run.is_running(), "组内还有步骤在跑，不能提前进闸门");
            assert_eq!(run.step_state(0), WorkflowStepState::Done);
            assert_eq!(run.step_state(1), WorkflowStepState::Running);
            assert!(sent_prompt(view, "执行 c").is_none());
        });

        // 第二步完成：整个并行组结束，闸门等待确认。
        let second = b_session.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: second.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: second.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行中");
            assert_eq!(run.phase(), &WorkflowRunPhase::AwaitingApproval);
            assert_eq!(run.step_state(0), WorkflowStepState::Done);
            assert_eq!(run.step_state(1), WorkflowStepState::AwaitingApproval);
            assert_eq!(run.step_state(2), WorkflowStepState::Pending);
            assert_eq!(run.session_id(), b_session);
            assert!(run.progress_label().contains("等待确认"));
            assert!(
                sent_prompt(view, "执行 c").is_none(),
                "闸门未确认不得派发后续步骤"
            );
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(cx.debug_bounds("wb-workflow-continue").is_some());

        // 闸门等待期间在主会话发送后续消息：进入队列，不插进后续步骤。
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.composer.update(cx, |state, cx| {
                    state.set_value("闸门排队".to_string(), window, cx)
                });
                view.send_prompt(window, cx);
            });
        });
        view.update(cx, |view, _| {
            assert_eq!(
                view.queued
                    .get(&b_session)
                    .map(|queue| queue.iter().map(|p| p.text.as_str()).collect::<Vec<_>>()),
                Some(vec!["闸门排队"]),
                "闸门等待期间主会话的后续消息应进入队列"
            );
            assert!(sent_prompt(view, "闸门排队").is_none());
        });

        // 确认闸门 → 后续顺序步骤沿用组内最后一步会话，不新开会话。
        view.update(cx, |view, cx| view.continue_workflow(cx));
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行中");
            assert!(run.is_running());
            assert_eq!(run.step_state(0), WorkflowStepState::Done);
            assert_eq!(run.step_state(1), WorkflowStepState::Done);
            assert_eq!(run.step_state(2), WorkflowStepState::Running);
            assert_eq!(run.session_id(), b_session);
            let sessions = view.store.as_ref().expect("store").list().expect("列表")[0]
                .sessions
                .len();
            assert_eq!(sessions, 2, "后续顺序步骤复用组内最后一步会话");
            assert_eq!(
                last_sent_prompt(view, &b_session),
                Some(("claude-code".to_string(), "执行 c".to_string()))
            );
            assert_eq!(
                last_sent_prompt(view, &a_session),
                Some(("claude-code".to_string(), "执行 a".to_string())),
                "后续步骤不应发到非主并行会话"
            );
            assert!(
                sent_prompt(view, "闸门排队").is_none(),
                "后续步骤运行中不得派发排队消息"
            );
        });

        let second = b_session.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: second.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: second.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行记录保留");
            assert_eq!(run.phase(), &WorkflowRunPhase::Completed);
            assert_eq!(run.step_state(2), WorkflowStepState::Done);
            assert_eq!(
                last_sent_prompt(view, &b_session),
                Some(("claude-code".to_string(), "闸门排队".to_string())),
                "工作流结束后主会话里的排队消息应被派发"
            );
            assert!(user_text_present(view, &b_session, "闸门排队"));
        });
    }

    /// 并行组派发中某一步会话启动失败：记录失败步骤、取消已发送步骤、不再派发剩余组内步骤。
    #[gpui_kit::test]
    fn workflow_parallel_failure_stops_remaining_steps_without_dispatch(cx: &mut TestAppContext) {
        use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
        use melody_engine::TurnUsage;

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let draft_id = view.update(cx, |view, cx| {
            view.reload(cx);
            view.agents = vec![AgentSummary {
                id: "claude-code".to_string(),
                name: "Claude Code".to_string(),
                description: String::new(),
                installed: true,
                version: None,
                managed_version: None,
                acp: AgentAcpState::Ready,
                acp_note: None,
                install_hint: None,
                distribution: None,
            }];
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("claude-code".to_string())
            });
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("草稿会话")
        });

        let workflow = WorkflowDefinition {
            id: "parallel-fail".to_string(),
            name: "并行失败".to_string(),
            description: String::new(),
            steps: vec![
                WorkflowStepConfig {
                    id: "a".to_string(),
                    name: "第一步".to_string(),
                    prompt: "执行 a".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: Some("g".to_string()),
                },
                WorkflowStepConfig {
                    id: "b".to_string(),
                    name: "第二步".to_string(),
                    prompt: "执行 b".to_string(),
                    agent_preset: Some("ghost-agent".to_string()),
                    approval_gate: false,
                    parallel_group: Some("g".to_string()),
                },
                WorkflowStepConfig {
                    id: "c".to_string(),
                    name: "第三步".to_string(),
                    prompt: "执行 c".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: Some("g".to_string()),
                },
            ],
        };
        assert!(view.update(cx, |view, cx| view
            .start_workflow_run(&workflow, &draft_id, cx)));

        let a_session = view.update(cx, |view, _| {
            let prompt_a = sent_prompt(view, "执行 a").expect("第一步应已派发");
            assert!(
                sent_prompt(view, "执行 b").is_none(),
                "预设缺失的第二步不得派发"
            );
            assert!(
                sent_prompt(view, "执行 c").is_none(),
                "失败后不得继续派发剩余组内步骤"
            );
            assert!(
                view.sent_commands.iter().any(|command| matches!(
                    command,
                    EngineCmd::CancelTurn { session_id } if session_id == &prompt_a.0
                )),
                "已发送的并行步骤回合应被取消"
            );
            let sessions = view.store.as_ref().expect("store").list().expect("列表")[0]
                .sessions
                .clone();
            assert_eq!(sessions.len(), 1, "失败步骤与剩余步骤都不应创建会话");
            assert!(
                view.chats
                    .values()
                    .all(|chat| !chat.blocks.iter().any(|block| matches!(
                        block,
                        Block::User { text, .. } if text.contains("执行 b") || text.contains("执行 c")
                    ))),
                "未派发的步骤不得出现在任何对话流里"
            );
            let run = view.workflow_run.as_ref().expect("运行记录保留");
            assert_eq!(run.failed_step(), Some(1));
            assert_eq!(run.step_state(0), WorkflowStepState::Cancelled);
            assert_eq!(run.step_state(1), WorkflowStepState::Failed);
            assert_eq!(run.step_state(2), WorkflowStepState::Pending);
            match run.phase() {
                WorkflowRunPhase::Failed(message) => {
                    assert!(message.contains("步骤「第二步」失败"), "{message}");
                    assert!(message.contains("ghost-agent"), "{message}");
                    assert!(message.contains("找不到"), "{message}");
                }
                other => panic!("应标记失败，实际：{other:?}"),
            }
            assert_eq!(
                view.active_session.as_deref(),
                Some(prompt_a.0.as_str()),
                "已派发的并行会话应保留为活动会话"
            );
            prompt_a.0
        });

        // 已取消步骤随后的 TurnFinished 不得再推进或改写失败状态。
        let sid = a_session.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: sid.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "cancelled".to_string(),
                        duration_ms: 5,
                    },
                    EngineEvent::Status {
                        session_id: sid.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行记录保留");
            match run.phase() {
                WorkflowRunPhase::Failed(message) => assert!(message.contains("ghost-agent")),
                other => panic!("失败状态应保持，实际：{other:?}"),
            }
            assert_eq!(run.step_state(2), WorkflowStepState::Pending);
        });
    }

    /// 并行组运行时某一步引擎报错：标记具体失败步骤、取消兄弟步骤、后续步骤不再派发。
    #[gpui_kit::test]
    fn workflow_parallel_runtime_error_cancels_siblings_and_fails_run(cx: &mut TestAppContext) {
        use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
        use melody_engine::TurnUsage;

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let draft_id = view.update(cx, |view, cx| {
            view.reload(cx);
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("workflow-test-agent".to_string())
            });
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("草稿会话")
        });
        let workflow = WorkflowDefinition {
            id: "parallel-error".to_string(),
            name: "并行报错".to_string(),
            description: String::new(),
            steps: vec![
                WorkflowStepConfig {
                    id: "a".to_string(),
                    name: "第一步".to_string(),
                    prompt: "执行 a".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: Some("g".to_string()),
                },
                WorkflowStepConfig {
                    id: "b".to_string(),
                    name: "第二步".to_string(),
                    prompt: "执行 b".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: Some("g".to_string()),
                },
                WorkflowStepConfig {
                    id: "c".to_string(),
                    name: "后续".to_string(),
                    prompt: "执行 c".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: None,
                },
            ],
        };
        assert!(view.update(cx, |view, cx| view
            .start_workflow_run(&workflow, &draft_id, cx)));
        let (a_session, b_session) = view.update(cx, |view, _| {
            let a = sent_prompt(view, "执行 a").expect("第一步已派发");
            let b = sent_prompt(view, "执行 b").expect("第二步已派发");
            assert_ne!(a.0, b.0);
            (a.0, b.0)
        });

        let first = a_session.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::Error {
                        session_id: first.clone(),
                        message: "boom".to_string(),
                    },
                    EngineEvent::Status {
                        session_id: first.clone(),
                        status: SessionStatus::Error,
                        error: Some("boom".to_string()),
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行记录保留");
            assert_eq!(run.failed_step(), Some(0));
            assert_eq!(run.step_state(0), WorkflowStepState::Failed);
            assert_eq!(run.step_state(1), WorkflowStepState::Cancelled);
            assert_eq!(run.step_state(2), WorkflowStepState::Pending);
            match run.phase() {
                WorkflowRunPhase::Failed(message) => {
                    assert!(message.contains("步骤「第一步」失败"), "{message}");
                    assert!(message.contains("boom"), "{message}");
                }
                other => panic!("应失败，实际：{other:?}"),
            }
            assert!(
                view.sent_commands.iter().any(|command| matches!(
                    command,
                    EngineCmd::CancelTurn { session_id } if session_id == &b_session
                )),
                "仍在运行的兄弟并行步骤应收到 CancelTurn"
            );
            assert!(
                sent_prompt(view, "执行 c").is_none(),
                "失败后不得派发后续步骤"
            );
        });

        let second = b_session.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![EngineEvent::TurnFinished {
                    session_id: second.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "cancelled".to_string(),
                    duration_ms: 5,
                }],
                cx,
            );
        });
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行记录保留");
            assert!(matches!(run.phase(), WorkflowRunPhase::Failed(_)));
            assert_eq!(run.step_state(2), WorkflowStepState::Pending);
        });
    }

    /// 并行组乱序完成：主会话先结束、兄弟后结束并让工作流完成时，主会话里排队的
    /// 后续消息必须在工作流结束后被派发，且不能被随后的 Status Idle 覆盖回 Idle。
    #[gpui_kit::test]
    fn workflow_parallel_out_of_order_completion_dispatches_queued_prompt_on_primary(
        cx: &mut TestAppContext,
    ) {
        use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
        use melody_engine::TurnUsage;

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let draft_id = view.update(cx, |view, cx| {
            view.reload(cx);
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("workflow-test-agent".to_string())
            });
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("草稿会话")
        });
        let workflow = WorkflowDefinition {
            id: "parallel-out-of-order".to_string(),
            name: "并行乱序".to_string(),
            description: String::new(),
            steps: vec![
                WorkflowStepConfig {
                    id: "a".to_string(),
                    name: "并行一".to_string(),
                    prompt: "执行 a".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: Some("g".to_string()),
                },
                WorkflowStepConfig {
                    id: "b".to_string(),
                    name: "并行二".to_string(),
                    prompt: "执行 b".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: Some("g".to_string()),
                },
            ],
        };
        assert!(view.update(cx, |view, cx| view
            .start_workflow_run(&workflow, &draft_id, cx)));
        let (a_session, b_session) = view.update(cx, |view, _| {
            let a = sent_prompt(view, "执行 a").expect("并行一已派发");
            let b = sent_prompt(view, "执行 b").expect("并行二已派发");
            assert_ne!(a.0, b.0);
            assert_eq!(
                view.active_session.as_deref(),
                Some(b.0.as_str()),
                "组内最后一步会话是主会话"
            );
            (a.0, b.0)
        });

        // 向主会话排队一条后续消息（此刻主会话仍在运行）。
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.composer.update(cx, |state, cx| {
                    state.set_value("后续消息".to_string(), window, cx)
                });
                view.send_prompt(window, cx);
            });
        });
        view.update(cx, |view, _| {
            assert_eq!(
                view.queued
                    .get(&b_session)
                    .map(|queue| queue.iter().map(|p| p.text.as_str()).collect::<Vec<_>>()),
                Some(vec!["后续消息"])
            );
            assert!(sent_prompt(view, "后续消息").is_none());
        });

        // 主会话先完成（乱序：兄弟步骤仍在跑）。
        let primary = b_session.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: primary.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: primary.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行中");
            assert!(run.is_running(), "兄弟步骤仍在运行");
            assert_eq!(run.step_state(0), WorkflowStepState::Running);
            assert_eq!(run.step_state(1), WorkflowStepState::Done);
            assert!(
                sent_prompt(view, "后续消息").is_none(),
                "工作流仍活动时不得派发主会话队列"
            );
            assert!(view.queued.get(&b_session).is_some_and(|q| q.len() == 1));
        });

        // 兄弟步骤最后完成 → 工作流 Completed，主会话队列必须被派发。
        let sibling = a_session.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: sibling.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: sibling.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行记录保留");
            assert_eq!(run.phase(), &WorkflowRunPhase::Completed);
            assert_eq!(run.step_state(0), WorkflowStepState::Done);
            assert_eq!(run.step_state(1), WorkflowStepState::Done);
            assert_eq!(
                last_sent_prompt(view, &b_session),
                Some(("claude-code".to_string(), "后续消息".to_string())),
                "乱序完成后主会话里的排队消息应被派发"
            );
            assert!(user_text_present(view, &b_session, "后续消息"));
            assert!(view.queued.get(&b_session).is_none_or(|q| q.is_empty()));
            assert_eq!(
                view.chats.get(&b_session).expect("主会话").status,
                SessionStatus::Running,
                "刚派发的排队消息不能被同批 Status Idle 覆盖回 Idle"
            );
        });
    }

    /// 非主并行会话运行中「立即发送」不得插话，必须排队；而不再运行的并行会话在
    /// 工作流仍活动时发送普通消息也仍按工作流归属排队，待整组结束后按顺序派发。
    #[gpui_kit::test]
    fn workflow_parallel_non_primary_session_blocks_steer_and_queues(cx: &mut TestAppContext) {
        use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
        use melody_engine::TurnUsage;

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let draft_id = view.update(cx, |view, cx| {
            view.reload(cx);
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("workflow-test-agent".to_string())
            });
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("草稿会话")
        });
        let workflow = WorkflowDefinition {
            id: "parallel-non-primary".to_string(),
            name: "并行非主".to_string(),
            description: String::new(),
            steps: vec![
                WorkflowStepConfig {
                    id: "a".to_string(),
                    name: "并行一".to_string(),
                    prompt: "执行 a".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: Some("g".to_string()),
                },
                WorkflowStepConfig {
                    id: "b".to_string(),
                    name: "并行二".to_string(),
                    prompt: "执行 b".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: Some("g".to_string()),
                },
            ],
        };
        assert!(view.update(cx, |view, cx| view
            .start_workflow_run(&workflow, &draft_id, cx)));
        let (a_session, b_session) = view.update(cx, |view, _| {
            let a = sent_prompt(view, "执行 a").expect("并行一已派发");
            let b = sent_prompt(view, "执行 b").expect("并行二已派发");
            (a.0, b.0)
        });

        // 切到非主并行会话并「立即发送」：必须退回归队，不得下发 SteerPrompt。
        view.update(cx, |view, cx| {
            view.select_session(&workspace.id, &a_session, cx);
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.composer.update(cx, |state, cx| {
                    state.set_value("非主插话".to_string(), window, cx)
                });
                view.send_prompt_now(window, cx);
            });
        });
        view.update(cx, |view, _| {
            assert_eq!(view.active_session.as_deref(), Some(a_session.as_str()));
            assert_eq!(
                view.queued
                    .get(&a_session)
                    .map(|queue| queue.iter().map(|p| p.text.as_str()).collect::<Vec<_>>()),
                Some(vec!["非主插话"]),
                "非主并行会话运行中「立即发送」应排队"
            );
            assert!(
                !view
                    .sent_commands
                    .iter()
                    .any(|command| matches!(command, EngineCmd::SteerPrompt { .. })),
                "工作流并行步骤进行中不得向非主会话插话"
            );
            assert!(!user_text_present(view, &a_session, "非主插话"));
        });

        // 非主会话先结束：它的队列转交给主会话，工作流继续等活动中的兄弟。
        let first = a_session.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: first.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: first.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            assert_eq!(
                view.queued
                    .get(&b_session)
                    .map(|queue| queue.iter().map(|p| p.text.as_str()).collect::<Vec<_>>()),
                Some(vec!["非主插话"]),
                "已结束的非主并行会话队列应转交主会话"
            );
            assert!(view.queued.get(&a_session).is_none_or(|q| q.is_empty()));
            assert!(sent_prompt(view, "非主插话").is_none());
        });

        // 已结束的非主会话状态为 Idle，但工作流仍活动：普通发送也必须排队而不是直发。
        view.update(cx, |view, cx| {
            view.select_session(&workspace.id, &a_session, cx);
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.composer.update(cx, |state, cx| {
                    state.set_value("完成后消息".to_string(), window, cx)
                });
                view.send_prompt(window, cx);
            });
        });
        view.update(cx, |view, _| {
            assert_eq!(
                view.queued
                    .get(&a_session)
                    .map(|queue| queue.iter().map(|p| p.text.as_str()).collect::<Vec<_>>()),
                Some(vec!["完成后消息"]),
                "工作流活动期间非主并行会话的普通发送也应排队"
            );
            assert!(sent_prompt(view, "完成后消息").is_none());
            assert!(!user_text_present(view, &a_session, "完成后消息"));
        });

        // 主会话最后完成 → 工作流 Completed，两条排队消息按顺序依次派发。
        let second = b_session.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: second.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: second.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            assert_eq!(
                last_sent_prompt(view, &b_session),
                Some(("claude-code".to_string(), "非主插话".to_string())),
                "工作流结束后应先派发最早排队的消息"
            );
            assert_eq!(
                view.queued
                    .get(&b_session)
                    .map(|queue| queue.iter().map(|p| p.text.as_str()).collect::<Vec<_>>()),
                Some(vec!["完成后消息"]),
                "第二条排队消息等第一条回合结束再发"
            );
        });

        // 第一条排队消息回合结束：第二条按顺序派发。
        let second = b_session.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: second.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: second.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            assert_eq!(
                last_sent_prompt(view, &b_session),
                Some(("claude-code".to_string(), "完成后消息".to_string()))
            );
            assert!(user_text_present(view, &b_session, "非主插话"));
            assert!(user_text_present(view, &b_session, "完成后消息"));
        });
    }

    /// 并行组闸门等待期间往非主会话排队的消息：确认闸门推进到后续步骤前必须归并到
    /// 主会话，并在工作流结束后从延续会话派发出去。
    #[gpui_kit::test]
    fn workflow_parallel_gate_continue_transfers_non_primary_queued_prompt_to_continuation(
        cx: &mut TestAppContext,
    ) {
        use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
        use melody_engine::TurnUsage;

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let draft_id = view.update(cx, |view, cx| {
            view.reload(cx);
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("workflow-test-agent".to_string())
            });
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("草稿会话")
        });
        let workflow = WorkflowDefinition {
            id: "parallel-gate-queue".to_string(),
            name: "并行闸门队列".to_string(),
            description: String::new(),
            steps: vec![
                WorkflowStepConfig {
                    id: "a".to_string(),
                    name: "并行一".to_string(),
                    prompt: "执行 a".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: Some("g".to_string()),
                },
                WorkflowStepConfig {
                    id: "b".to_string(),
                    name: "并行二".to_string(),
                    prompt: "执行 b".to_string(),
                    agent_preset: None,
                    approval_gate: true,
                    parallel_group: Some("g".to_string()),
                },
                WorkflowStepConfig {
                    id: "c".to_string(),
                    name: "后续".to_string(),
                    prompt: "执行 c".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: None,
                },
            ],
        };
        assert!(view.update(cx, |view, cx| view
            .start_workflow_run(&workflow, &draft_id, cx)));
        let (a_session, b_session) = view.update(cx, |view, _| {
            let a = sent_prompt(view, "执行 a").expect("并行一已派发");
            let b = sent_prompt(view, "执行 b").expect("并行二已派发");
            (a.0, b.0)
        });

        // 两步都结束 → 整组完成，停在闸门。
        let first = a_session.clone();
        let second = b_session.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: first.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: first.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                    EngineEvent::TurnFinished {
                        session_id: second.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: second.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            assert_eq!(
                view.workflow_run.as_ref().expect("运行中").phase(),
                &WorkflowRunPhase::AwaitingApproval
            );
        });

        // 闸门期间切到非主并行会话排队（状态为 Idle，但因工作流仍活动而排队）。
        view.update(cx, |view, cx| {
            view.select_session(&workspace.id, &a_session, cx);
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.composer.update(cx, |state, cx| {
                    state.set_value("闸门非主排队".to_string(), window, cx)
                });
                view.send_prompt(window, cx);
            });
        });
        view.update(cx, |view, _| {
            assert_eq!(view.active_session.as_deref(), Some(a_session.as_str()));
            assert_eq!(
                view.queued
                    .get(&a_session)
                    .map(|queue| queue.iter().map(|p| p.text.as_str()).collect::<Vec<_>>()),
                Some(vec!["闸门非主排队"]),
                "闸门期间非主并行会话的后续消息应排队"
            );
            assert!(sent_prompt(view, "闸门非主排队").is_none());
        });

        // 确认闸门：推进前把非主会话队列归并到主会话，再派发后续步骤。
        view.update(cx, |view, cx| view.continue_workflow(cx));
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行中");
            assert!(run.is_running());
            assert_eq!(run.step_state(2), WorkflowStepState::Running);
            assert_eq!(run.session_id(), b_session);
            assert!(
                view.queued.get(&a_session).is_none_or(|q| q.is_empty()),
                "非主并行会话队列应已归并"
            );
            assert_eq!(
                view.queued
                    .get(&b_session)
                    .map(|queue| queue.iter().map(|p| p.text.as_str()).collect::<Vec<_>>()),
                Some(vec!["闸门非主排队"]),
                "队列应归并到延续会话"
            );
            assert_eq!(
                last_sent_prompt(view, &b_session),
                Some(("claude-code".to_string(), "执行 c".to_string())),
                "先派发后续步骤，排队消息不得插进步骤之间"
            );
            assert!(sent_prompt(view, "闸门非主排队").is_none());
        });

        // 后续步骤结束 → 工作流 Completed，排队消息在延续会话派发。
        let second = b_session.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: second.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: second.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行记录保留");
            assert_eq!(run.phase(), &WorkflowRunPhase::Completed);
            assert_eq!(
                last_sent_prompt(view, &b_session),
                Some(("claude-code".to_string(), "闸门非主排队".to_string())),
                "归并到延续会话的排队消息应在工作流结束后派发"
            );
            assert!(user_text_present(view, &b_session, "闸门非主排队"));
            assert!(view.queued.get(&b_session).is_none_or(|q| q.is_empty()));
        });
    }

    /// 在并行组闸门等待时停止工作流：空闲会话里已排队的后续消息应立即派发。
    #[gpui_kit::test]
    fn workflow_stop_at_gate_flushes_queued_prompt(cx: &mut TestAppContext) {
        use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
        use melody_engine::TurnUsage;

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let draft_id = view.update(cx, |view, cx| {
            view.reload(cx);
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("workflow-test-agent".to_string())
            });
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("草稿会话")
        });
        let workflow = WorkflowDefinition {
            id: "parallel-gate-stop".to_string(),
            name: "并行闸门停止".to_string(),
            description: String::new(),
            steps: vec![
                WorkflowStepConfig {
                    id: "a".to_string(),
                    name: "并行一".to_string(),
                    prompt: "执行 a".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: Some("g".to_string()),
                },
                WorkflowStepConfig {
                    id: "b".to_string(),
                    name: "并行二".to_string(),
                    prompt: "执行 b".to_string(),
                    agent_preset: None,
                    approval_gate: true,
                    parallel_group: Some("g".to_string()),
                },
            ],
        };
        assert!(view.update(cx, |view, cx| view
            .start_workflow_run(&workflow, &draft_id, cx)));
        let (a_session, b_session) = view.update(cx, |view, _| {
            let a = sent_prompt(view, "执行 a").expect("并行一已派发");
            let b = sent_prompt(view, "执行 b").expect("并行二已派发");
            (a.0, b.0)
        });

        let first = a_session.clone();
        let second = b_session.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![
                    EngineEvent::TurnFinished {
                        session_id: first.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: first.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                    EngineEvent::TurnFinished {
                        session_id: second.clone(),
                        usage: TurnUsage::default(),
                        stop_reason: "end_turn".to_string(),
                        duration_ms: 10,
                    },
                    EngineEvent::Status {
                        session_id: second.clone(),
                        status: SessionStatus::Idle,
                        error: None,
                    },
                ],
                cx,
            );
        });
        view.update(cx, |view, _| {
            assert_eq!(
                view.workflow_run.as_ref().expect("运行中").phase(),
                &WorkflowRunPhase::AwaitingApproval
            );
        });

        // 闸门等待期间在主会话排队一条消息。
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.composer.update(cx, |state, cx| {
                    state.set_value("停止前排队".to_string(), window, cx)
                });
                view.send_prompt(window, cx);
            });
        });
        view.update(cx, |view, _| {
            assert_eq!(
                view.queued
                    .get(&b_session)
                    .map(|queue| queue.iter().map(|p| p.text.as_str()).collect::<Vec<_>>()),
                Some(vec!["停止前排队"])
            );
            assert!(sent_prompt(view, "停止前排队").is_none());
        });

        view.update(cx, |view, cx| view.stop_workflow(cx));
        view.update(cx, |view, _| {
            let run = view.workflow_run.as_ref().expect("运行记录保留");
            assert_eq!(run.phase(), &WorkflowRunPhase::Cancelled);
            assert_eq!(
                last_sent_prompt(view, &b_session),
                Some(("claude-code".to_string(), "停止前排队".to_string())),
                "闸门停止后空闲会话的排队消息应被派发"
            );
            assert!(user_text_present(view, &b_session, "停止前排队"));
            assert!(view.queued.get(&b_session).is_none_or(|q| q.is_empty()));
        });
    }

    /// 首页草稿会话的夹具：已加载、没有任何消息，`render_home` 接管主区。
    fn home_session_fixture(
        dir: &tempfile::TempDir,
    ) -> (Workspace, Session, Session, Session, Session) {
        let root = dir.path().join("tst");
        std::fs::create_dir_all(&root).expect("工作区目录");
        let workspace = Workspace::new("tst", root.to_string_lossy().to_string());
        let draft = Session::new(&workspace.id, "claude-code", "新会话");
        let mut older = Session::new(&workspace.id, "claude-code", "旧会话");
        older.updated_at = 10;
        let mut newer = Session::new(&workspace.id, "claude-code", "新会话");
        newer.updated_at = 30;
        let mut sibling = Session::new("other-ws", "codex", "隔壁项目");
        sibling.updated_at = 20;
        (workspace, draft, older, newer, sibling)
    }

    /// 首页（空草稿会话）隐藏会话顶栏与终端条；会话有消息后两者恢复。
    #[gpui_kit::test]
    fn home_hides_session_header_and_terminal_drawer_until_messages_exist(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let (workspace, draft, _older, _newer, _sibling) = home_session_fixture(&dir);
        let workspace_id = workspace.id.clone();
        let session_id = draft.id.clone();
        let mut chat = ChatState::new();
        chat.loaded = true;
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![draft],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.chats.insert(session_id.clone(), chat);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        assert!(cx.debug_bounds("wb-home").is_some(), "空草稿会话应渲染首页");
        let greeting = cx.debug_bounds("wb-home-greeting").expect("问候语");
        let starline = cx.debug_bounds("wb-starline").expect("StarLine 星标");
        assert!(
            starline.size.width > px(0.0) && starline.center().x > greeting.right(),
            "StarLine 应贴在问候语右侧：starline {starline:?} greeting {greeting:?}"
        );
        assert!(
            cx.debug_bounds("wb-header-session-menu").is_none(),
            "首页不应显示会话顶栏"
        );
        assert!(
            cx.debug_bounds("wb-terminal-collapsed").is_none(),
            "首页不应显示终端条"
        );

        // 会话有第一条消息后：首页退出，顶栏与终端条回来。
        view.update(cx, |view, cx| {
            let chat = view.chats.get_mut(&session_id).expect("会话已注入");
            chat.push_user("你好".to_string());
            view.statuses
                .insert(session_id.clone(), SessionStatus::Running);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(cx.debug_bounds("wb-home").is_none(), "有消息后不再渲染首页");
        assert!(
            cx.debug_bounds("wb-header-session-menu").is_some(),
            "有消息后会话顶栏应恢复"
        );
        open_session_menu(cx);
        assert!(
            cx.debug_bounds("wb-header-delegate-slot").is_some(),
            "有消息后会话顶栏的委派入口应在会话操作菜单里恢复"
        );
        assert!(
            cx.debug_bounds("wb-terminal-collapsed").is_some(),
            "有消息后终端条应恢复"
        );
    }

    /// 「继续会话」Pickup：只列真实可继续会话（排除当前草稿），点击折叠按钮后
    /// 高度收起到 0 并卸载行，再点展开恢复。
    #[gpui_kit::test]
    fn home_pickup_lists_real_sessions_and_folds_to_zero(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let (workspace, draft, older, newer, sibling) = home_session_fixture(&dir);
        let workspace_id = workspace.id.clone();
        let session_id = draft.id.clone();
        let resumed_id = newer.id.clone();
        let mut other_ws = Workspace::new(
            "other-ws",
            dir.path().join("other-ws").to_string_lossy().to_string(),
        );
        other_ws.updated_at = 20;
        let mut chat = ChatState::new();
        chat.loaded = true;
        view.update(cx, |view, cx| {
            view.nodes = vec![
                WorkspaceNode {
                    workspace,
                    sessions: vec![draft, older, newer],
                },
                WorkspaceNode {
                    workspace: other_ws,
                    sessions: vec![sibling],
                },
            ];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.chats.insert(session_id.clone(), chat);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        let section = cx.debug_bounds("wb-pickup").expect("Pickup 应渲染");
        assert!(section.size.width > px(0.0) && section.size.height > px(0.0));
        // 三个真实会话（两个本工作区 + 一个隔壁）都在，当前草稿不在。
        let row0 = cx.debug_bounds("wb-pickup-row-0").expect("第一行");
        let row1 = cx.debug_bounds("wb-pickup-row-1").expect("第二行");
        let row2 = cx.debug_bounds("wb-pickup-row-2").expect("第三行");
        assert!(
            cx.debug_bounds("wb-pickup-row-3").is_none(),
            "草稿不该列进 Pickup（共 4 个会话，只有 3 个真实可继续）"
        );
        assert!(
            row0.top() < row1.top() && row1.top() < row2.top(),
            "按最近活动倒序"
        );
        assert_eq!(
            view.read_with(cx, |view, _| view.nodes.len()),
            2,
            "跨工作区收集"
        );

        let expanded = cx.debug_bounds("wb-pickup-body").expect("Pickup 主体");
        // 主体只含行列表：3 行 = 3*36 + 2*2 = 112px，不含标题行（24px）。
        assert!(
            (expanded.size.height - px(112.0)).abs() <= px(1.0),
            "展开态高度应只按行算（112px）：{:?}",
            expanded.size
        );

        // 点折叠：立刻进入折叠态（仍在播高度动画），播完高度归零并卸载行。
        let toggle = cx.debug_bounds("wb-pickup-toggle").expect("折叠按钮");
        cx.simulate_click(toggle.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            view.read_with(cx, |view, _| view.home.pickup_collapsed()),
            "点击后应进入折叠态"
        );
        // 折叠动画 320ms：等它播完（状态机读 std::time::Instant）。
        std::thread::sleep(std::time::Duration::from_millis(360));
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let folded = cx
            .debug_bounds("wb-pickup-body")
            .expect("折叠后主体容器仍在");
        assert!(
            folded.size.height <= px(1.0),
            "折叠到位后高度应归零：{:?}",
            folded.size
        );
        assert!(
            cx.debug_bounds("wb-pickup-row-0").is_none(),
            "折叠到位后行应卸载"
        );

        // 再点展开：动画播完回到原高度，行重新出现。
        let toggle = cx.debug_bounds("wb-pickup-toggle").expect("折叠按钮");
        cx.simulate_click(toggle.center(), Modifiers::default());
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(360));
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(!view.read_with(cx, |view, _| view.home.pickup_collapsed()));
        let expanded = cx.debug_bounds("wb-pickup-body").expect("展开后主体");
        assert!(
            expanded.size.height > px(60.0),
            "展开后高度应恢复：{:?}",
            expanded.size
        );
        assert!(
            cx.debug_bounds("wb-pickup-row-0").is_some(),
            "展开后行应回来"
        );

        // 点第一行（最近活动的真实会话）即恢复该会话：切出首页。
        let row0 = cx.debug_bounds("wb-pickup-row-0").expect("第一行");
        cx.simulate_click(row0.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert_eq!(
            view.read_with(cx, |view, _| view.active_session.clone()),
            Some(resumed_id),
            "点击 Pickup 行应切到该会话"
        );
        assert!(cx.debug_bounds("wb-home").is_none(), "恢复会话后应离开首页");
    }

    /// 首页文件拖拽：拖入时覆盖层出现，落下后消失，且附件走既有附件链路。
    #[gpui_kit::test]
    fn home_drop_overlay_appears_on_drag_and_attaches_dropped_files(cx: &mut TestAppContext) {
        use gpui_kit::{ExternalPaths, FileDropEvent};

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let (workspace, draft, _older, _newer, _sibling) = home_session_fixture(&dir);
        let workspace_id = workspace.id.clone();
        let session_id = draft.id.clone();
        let mut chat = ChatState::new();
        chat.loaded = true;
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![draft],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.chats.insert(session_id.clone(), chat);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("wb-home-drop").is_none(),
            "没有拖拽时不显示覆盖层"
        );

        let page = cx.debug_bounds("wb-home").expect("首页");
        let drop_at = page.center();
        // 平台拖入：文件拖拽被窗口转成内部拖拽，`drag_over` 样式求值时挂起覆盖层。
        cx.simulate_event(FileDropEvent::Entered {
            position: drop_at,
            paths: ExternalPaths::default(),
        });
        cx.run_until_parked();
        for _ in 0..2 {
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        }
        assert!(
            view.read_with(cx, |view, _| view.home.drop_hover()),
            "拖入文件后应标记悬停"
        );
        assert!(
            cx.debug_bounds("wb-home-drop").is_some(),
            "拖入文件后应出现覆盖层"
        );

        // 落下（平台提交）：覆盖层消失，`on_drop` 走既有附件链路（空路径不附加）。
        cx.simulate_event(FileDropEvent::Submit { position: drop_at });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            !view.read_with(cx, |view, _| view.home.drop_hover()),
            "落下后悬停复位"
        );
        assert!(
            cx.debug_bounds("wb-home-drop").is_none(),
            "落下后覆盖层消失"
        );

        // 真实文件走同一条附加路径：落到 attached_files，输入卡出现芯片。
        let notes = dir.path().join("notes.md");
        std::fs::write(&notes, b"# notes").expect("写临时文件");
        let added = view.update(cx, |view, cx| view.attach_dropped_paths(vec![notes], cx));
        assert_eq!(added, 1);
        assert_eq!(
            view.read_with(cx, |view, _| view.attached_files.len()),
            1,
            "文件应附加到本条消息"
        );
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let chips = cx
            .debug_bounds("wb-attachment-chips")
            .expect("附加成功后输入卡应出现文件芯片");
        let card = cx.debug_bounds("wb-composer").expect("Composer");
        assert!(
            chips.size.height > px(0.0)
                && chips.top() >= card.top()
                && chips.bottom() <= card.bottom(),
            "文件芯片应落在首页输入卡内：chips {chips:?} card {card:?}"
        );
    }

    /// 排队消息卡片：贴在 Composer 上方扇出，可单条删除。
    #[gpui_kit::test]
    fn queued_prompt_card_renders_above_composer_and_removes(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let root = dir.path().join("tst");
        std::fs::create_dir_all(&root).expect("工作区目录");
        let workspace = Workspace::new("tst", root.to_string_lossy().to_string());
        let session = Session::new(&workspace.id, "claude-code", "会话");
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        let mut chat = ChatState::new();
        chat.loaded = true;
        chat.push_user("正在跑".to_string());
        chat.status = SessionStatus::Running;
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![session],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.chats.insert(session_id.clone(), chat);
            view.statuses
                .insert(session_id.clone(), SessionStatus::Running);
            view.queued.insert(
                session_id.clone(),
                std::collections::VecDeque::from([QueuedPrompt {
                    id: 7,
                    text: "下一条".to_string(),
                    files: Vec::new(),
                    images: Vec::new(),
                }]),
            );
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        let queue = cx.debug_bounds("wb-queue").expect("排队区应渲染");
        let card = cx.debug_bounds("wb-queue-card-7").expect("排队卡片");
        let composer = cx.debug_bounds("wb-composer").expect("Composer");
        assert!(queue.size.height > px(0.0));
        assert!(
            card.bottom() <= composer.top() + px(1.0),
            "排队卡片应在 Composer 上方：card {:?} composer {:?}",
            card,
            composer
        );

        // 暂停态（Stop / 回合出错后）：头部出现「继续发送」入口。
        view.update(cx, |view, cx| {
            view.queued_paused.insert(session_id.clone());
            cx.notify();
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("wb-queue-resume").is_some(),
            "暂停态应出现继续发送按钮"
        );

        let remove = cx.debug_bounds("wb-queue-remove-7").expect("删除按钮");
        cx.simulate_click(remove.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            view.read_with(cx, |view, _| !view.queued.contains_key(&session_id)),
            "删除后队列应清空并移除空条目"
        );
        assert!(
            view.read_with(cx, |view, _| !view.queued_paused.contains(&session_id)),
            "队列清空后暂停标记一并清掉"
        );
        assert!(
            cx.debug_bounds("wb-queue").is_none(),
            "队列空了后排队长不渲染"
        );
    }

    /// 排队卡片的「立即引导」：点击下发 SteerPrompt；Delivered/Queued 摘掉本地队列，
    /// NotRunning/失败保留队列走原有派发，并如实提示结果。
    #[gpui_kit::test]
    fn queued_prompt_steer_button_dispatches_and_handles_outcomes(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let root = dir.path().join("tst");
        std::fs::create_dir_all(&root).expect("工作区目录");
        let (workspace, session) = view.update(cx, |view, _| {
            let store = view.store.as_ref().expect("测试用 store 应已打开");
            let workspace = store.add_workspace(&root).expect("添加工作区");
            let session = store.create_session(&workspace.id).expect("创建会话");
            (workspace, session)
        });
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        let mut chat = ChatState::new();
        chat.loaded = true;
        chat.push_user("正在跑".to_string());
        chat.status = SessionStatus::Running;
        view.update(cx, |view, cx| {
            view.reload(cx);
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.chats.insert(session_id.clone(), chat);
            view.statuses
                .insert(session_id.clone(), SessionStatus::Running);
            view.queued.insert(
                session_id.clone(),
                std::collections::VecDeque::from([QueuedPrompt {
                    id: 7,
                    text: "插话内容".to_string(),
                    files: Vec::new(),
                    images: Vec::new(),
                }]),
            );
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        let steer = cx.debug_bounds("wb-queue-steer-7").expect("立即引导按钮");
        cx.simulate_click(steer.center(), Modifiers::default());
        assert!(
            view.read_with(cx, |view, _| view.sent_commands.iter().any(
                |command| matches!(
                    command,
                    EngineCmd::SteerPrompt { session_id: sid, text }
                        if sid == &session_id && text == "插话内容"
                )
            )),
            "点击立即引导应下发 SteerPrompt"
        );
        assert_eq!(
            view.read_with(cx, |view, _| view.pending_steer.get(&session_id).copied()),
            Some(7),
            "等待结果期间记录在途引导"
        );

        let notices = |cx: &mut VisualTestContext, session_id: &str| -> Vec<String> {
            view.read_with(cx, |view, _| {
                view.chats[session_id]
                    .blocks
                    .iter()
                    .filter_map(|block| match block {
                        Block::Notice { text } => Some(text.clone()),
                        _ => None,
                    })
                    .collect()
            })
        };
        let queued_ids = |cx: &mut VisualTestContext, session_id: &str| -> Vec<u64> {
            view.read_with(cx, |view, _| {
                view.queued
                    .get(session_id)
                    .map(|queue| queue.iter().map(|prompt| prompt.id).collect())
                    .unwrap_or_default()
            })
        };

        // Delivered：引擎已接管，本地队列摘掉。
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![EngineEvent::SteerOutcome {
                    session_id: sid.clone(),
                    outcome: Some(SteerResult::Delivered {
                        request_id: RpcId::Number(1),
                    }),
                    error: None,
                }],
                cx,
            );
        });
        assert!(
            queued_ids(cx, &session_id).is_empty(),
            "Delivered 后应摘掉排队项"
        );
        assert!(view.read_with(cx, |view, _| view.pending_steer.is_empty()));
        assert!(notices(cx, &session_id)
            .iter()
            .any(|text| text.contains("已插话")));

        // Queued：引擎内部排队，本地同样摘掉，避免回合结束后重复发送。
        view.update(cx, |view, cx| {
            view.queued.insert(
                session_id.clone(),
                std::collections::VecDeque::from([QueuedPrompt {
                    id: 8,
                    text: "第二条插话".to_string(),
                    files: Vec::new(),
                    images: Vec::new(),
                }]),
            );
            cx.notify();
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let steer = cx.debug_bounds("wb-queue-steer-8").expect("立即引导按钮");
        cx.simulate_click(steer.center(), Modifiers::default());
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![EngineEvent::SteerOutcome {
                    session_id: sid.clone(),
                    outcome: Some(SteerResult::Queued { position: 2 }),
                    error: None,
                }],
                cx,
            );
        });
        assert!(
            queued_ids(cx, &session_id).is_empty(),
            "Queued 后应摘掉排队项"
        );
        assert!(notices(cx, &session_id)
            .iter()
            .any(|text| text.contains("第 2 位")));

        // NotRunning：保留队列，走原有排队行为，并如实提示未发送。
        view.update(cx, |view, cx| {
            view.queued.insert(
                session_id.clone(),
                std::collections::VecDeque::from([QueuedPrompt {
                    id: 9,
                    text: "第三条插话".to_string(),
                    files: Vec::new(),
                    images: Vec::new(),
                }]),
            );
            cx.notify();
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let steer = cx.debug_bounds("wb-queue-steer-9").expect("立即引导按钮");
        cx.simulate_click(steer.center(), Modifiers::default());
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![EngineEvent::SteerOutcome {
                    session_id: sid.clone(),
                    outcome: Some(SteerResult::NotRunning),
                    error: None,
                }],
                cx,
            );
        });
        assert_eq!(
            queued_ids(cx, &session_id),
            vec![9],
            "NotRunning 时保留排队项"
        );
        assert!(notices(cx, &session_id)
            .iter()
            .any(|text| text.contains("没有运行中的回合")));

        // 失败：保留队列，提示失败原因。
        view.update(cx, |view, cx| {
            view.queued.insert(
                session_id.clone(),
                std::collections::VecDeque::from([QueuedPrompt {
                    id: 10,
                    text: "第四条插话".to_string(),
                    files: Vec::new(),
                    images: Vec::new(),
                }]),
            );
            cx.notify();
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let steer = cx.debug_bounds("wb-queue-steer-10").expect("立即引导按钮");
        cx.simulate_click(steer.center(), Modifiers::default());
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![EngineEvent::SteerOutcome {
                    session_id: sid.clone(),
                    outcome: None,
                    error: Some("boom".to_string()),
                }],
                cx,
            );
        });
        assert_eq!(queued_ids(cx, &session_id), vec![10], "失败时保留排队项");
        assert!(notices(cx, &session_id)
            .iter()
            .any(|text| text.contains("插话失败：boom")));

        // 带附件的排队消息不提供引导入口（SteerPrompt 只携带文本）。
        view.update(cx, |view, cx| {
            view.queued.insert(
                session_id.clone(),
                std::collections::VecDeque::from([QueuedPrompt {
                    id: 11,
                    text: "带附件".to_string(),
                    files: vec![AttachedFile {
                        relative: "a.txt".to_string(),
                        uri: "file:///a.txt".to_string(),
                        mime: None,
                    }],
                    images: Vec::new(),
                }]),
            );
            cx.notify();
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("wb-queue-steer-11").is_none(),
            "带附件的排队消息不显示立即引导"
        );
    }

    /// 顶栏「原生分叉」：点击下发 ForkSession；ForkOutcome 如实提示路径 / 错误，
    /// 运行中拒绝并提示；本地消息分叉仍保留为回退。
    #[gpui_kit::test]
    fn native_fork_button_dispatches_and_surfaces_outcome(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let root = dir.path().join("tst");
        std::fs::create_dir_all(&root).expect("工作区目录");
        let (workspace, session) = view.update(cx, |view, _| {
            let store = view.store.as_ref().expect("测试用 store 应已打开");
            let workspace = store.add_workspace(&root).expect("添加工作区");
            let session = store.create_session(&workspace.id).expect("创建会话");
            (workspace, session)
        });
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        let mut chat = ChatState::new();
        chat.loaded = true;
        chat.push_user("已有内容".to_string());
        view.update(cx, |view, cx| {
            view.reload(cx);
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.chats.insert(session_id.clone(), chat);
            view.statuses
                .insert(session_id.clone(), SessionStatus::Idle);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        open_session_menu(cx);
        let fork = cx
            .debug_bounds("wb-header-native-fork")
            .expect("原生分叉项应在会话操作菜单里");
        cx.simulate_click(fork.center(), Modifiers::default());
        assert!(
            view.read_with(cx, |view, _| view.sent_commands.iter().any(
                |command| matches!(
                    command,
                    EngineCmd::ForkSession {
                        session_id: sid,
                        external_path: None,
                        seed: None,
                        auto_seed: false,
                    } if sid == &session_id
                )
            )),
            "点击原生分叉应下发 ForkSession"
        );
        assert!(view.read_with(cx, |view, _| view.pending_fork.contains(&session_id)));

        let notices = |cx: &mut VisualTestContext, session_id: &str| -> Vec<String> {
            view.read_with(cx, |view, _| {
                view.chats[session_id]
                    .blocks
                    .iter()
                    .filter_map(|block| match block {
                        Block::Notice { text } => Some(text.clone()),
                        _ => None,
                    })
                    .collect()
            })
        };

        // 原生路径成功：如实提示方法与新会话 id。
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![EngineEvent::ForkOutcome {
                    session_id: sid.clone(),
                    outcome: Some(ForkResult {
                        session_id: "agent-fork-1".to_string(),
                        method: ForkMethod::Native,
                        seed_prompt: None,
                    }),
                    error: None,
                }],
                cx,
            );
        });
        assert!(view.read_with(cx, |view, _| view.pending_fork.is_empty()));
        assert!(notices(cx, &session_id)
            .iter()
            .any(|text| text.contains("原生 Fork") && text.contains("agent-fork-1")));

        // 降级路径：如实提示方法，种子未发送也要说明。
        view.update(cx, |view, cx| view.fork_session_native(cx));
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![EngineEvent::ForkOutcome {
                    session_id: sid.clone(),
                    outcome: Some(ForkResult {
                        session_id: "agent-fork-2".to_string(),
                        method: ForkMethod::NewSessionWithSeed,
                        seed_prompt: Some("seed".to_string()),
                    }),
                    error: None,
                }],
                cx,
            );
        });
        assert!(notices(cx, &session_id).iter().any(|text| {
            text.contains("新会话 + 摘要种子") && text.contains("种子提示词未发送")
        }));

        // 失败：提示原因并指向本地消息分叉回退。
        view.update(cx, |view, cx| view.fork_session_native(cx));
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![EngineEvent::ForkOutcome {
                    session_id: sid.clone(),
                    outcome: None,
                    error: Some("boom".to_string()),
                }],
                cx,
            );
        });
        assert!(notices(cx, &session_id)
            .iter()
            .any(|text| text.contains("分叉失败：boom") && text.contains("复制本地历史")));

        // 运行中：不发 ForkSession，提示先停止或等待结束。
        view.update(cx, |view, cx| {
            view.sent_commands.clear();
            view.chats.get_mut(&session_id).expect("chat").status = SessionStatus::Running;
            view.statuses
                .insert(session_id.clone(), SessionStatus::Running);
            view.fork_session_native(cx);
        });
        assert!(
            view.read_with(cx, |view, _| view.sent_commands.is_empty()),
            "运行中不得下发 ForkSession"
        );
        assert!(notices(cx, &session_id)
            .iter()
            .any(|text| text.contains("当前回合仍在运行")));
    }

    #[test]
    fn full_access_modes_are_alert_and_skipped_by_shift_tab() {
        let choice = |id: &str, name: &str| SessionChoice {
            id: id.to_string(),
            name: name.to_string(),
        };
        assert!(is_full_access_look("full-access"));
        assert!(is_full_access_look("danger-full-access"));
        assert!(is_full_access_look("bypassPermissions"));
        assert!(is_full_access_look("danger-full-access-ask"));
        assert!(!is_full_access_look("ask"));
        assert!(!is_full_access_look("auto"));

        let choices = vec![
            choice("ask", "询问"),
            choice("auto", "自动"),
            choice("full-access", "完全访问"),
        ];
        assert_eq!(
            next_mode(&choices, Some("ask")).as_deref(),
            Some("auto"),
            "从询问切到自动，跳过完全访问"
        );
        assert_eq!(
            next_mode(&choices, Some("auto")).as_deref(),
            Some("ask"),
            "从自动回到询问，跳过完全访问"
        );
        assert_eq!(
            next_mode(&choices, Some("full-access")).as_deref(),
            Some("ask"),
            "当前在完全访问时下一步离开它"
        );
        assert_eq!(
            next_mode(&choices, None).as_deref(),
            Some("ask"),
            "未选模式时从第一个非完全访问开始"
        );
        assert_eq!(
            next_mode(&[choice("ask", "询问")], Some("ask")),
            None,
            "只有一个可选模式时不循环"
        );
    }

    /// 模式展示名：已知 id 映射 Kettu 风格中文，未知 id 保留自报名或原始 id；
    /// 原始 id 仍用于完全访问判定与 Shift+Tab 循环。
    #[test]
    fn mode_labels_map_known_ids_to_chinese_and_preserve_unknown() {
        let label = |id: &str| mode_choice_label(&[], Some(id), "默认模式");
        for id in [
            "full-access",
            "danger-full-access",
            "bypassPermissions",
            "agent-full-access",
            "dangerously-skip-permissions",
            "yolo",
        ] {
            assert_eq!(label(id), "完全访问", "{id} 应显示为完全访问");
            assert!(is_full_access_look(id), "{id} 仍应保留警示外观");
        }
        assert_eq!(label("danger-full-access-ask"), "完全访问（按需审批）");
        assert_eq!(label("ask"), "询问");
        assert_eq!(label("auto"), "自动");
        assert_eq!(label("acceptEdits"), "自动接受编辑");
        assert_eq!(label("accept-edits"), "自动接受编辑");
        assert_eq!(label("plan"), "规划");
        assert_eq!(label("read-only"), "只读");
        assert_eq!(label("workspace-write"), "工作区访问");
        assert_eq!(label("default"), "默认");

        // 未知 id 保留 Agent 自报名字，再退回原始 id；缺省仍是「默认模式」。
        let custom = SessionChoice {
            id: "custom-mode".to_string(),
            name: "自定义模式".to_string(),
        };
        assert_eq!(
            mode_choice_label(
                std::slice::from_ref(&custom),
                Some("custom-mode"),
                "默认模式"
            ),
            "自定义模式"
        );
        assert_eq!(
            mode_choice_label(&[custom], Some("unknown-mode"), "默认模式"),
            "unknown-mode"
        );
        assert_eq!(mode_choice_label(&[], None, "默认模式"), "默认模式");
        // 已知 id 即使 Agent 自报英文名也显示中文，但原始 id 保持不变。
        let bypass = SessionChoice {
            id: "bypassPermissions".to_string(),
            name: "Bypass permissions".to_string(),
        };
        assert_eq!(mode_option_label(&bypass), "完全访问");
        assert_eq!(bypass.id, "bypassPermissions");
        assert!(is_full_access_look(&bypass.id));
    }

    /// 助手 Markdown 行内代码：深色主题下必须使用主题 surface 底 + 正文色，
    /// 不能沿用 `TextViewStyle::default()` 的浅色 accent 底（白底白字）；
    /// 代码块样式保持原有设定。
    #[test]
    fn assistant_markdown_inline_code_uses_theme_surface_and_foreground() {
        let palette = crate::plugins::renderer::TokenPalette {
            foreground: gpui_kit::hsla(0.0, 0.0, 0.96, 1.0),
            muted: gpui_kit::hsla(0.0, 0.0, 0.62, 1.0),
            primary: gpui_kit::hsla(0.58, 0.7, 0.62, 1.0),
            accent: gpui_kit::hsla(0.58, 0.7, 0.62, 1.0),
            border: gpui_kit::hsla(0.0, 0.0, 0.28, 1.0),
            success: gpui_kit::hsla(0.35, 0.6, 0.55, 1.0),
            warning: gpui_kit::hsla(0.12, 0.8, 0.6, 1.0),
            danger: gpui_kit::hsla(0.0, 0.7, 0.6, 1.0),
            surface: gpui_kit::hsla(0.0, 0.0, 0.20, 1.0),
            background: gpui_kit::hsla(0.0, 0.0, 0.12, 1.0),
        };
        let typography = crate::theme_bridge::typography(
            &melody_core::appearance::AppearanceSettings::default(),
        );
        let style = assistant_markdown_style(&palette, true, &typography);
        let inline = style.inline_code();
        assert_eq!(
            inline.background_color,
            Some(palette.surface.alpha(0.75)),
            "行内代码底色应改用主题 surface"
        );
        assert_eq!(
            inline.color,
            Some(palette.foreground),
            "行内代码文字应使用正文色"
        );
        assert_ne!(
            inline.background_color,
            TextViewStyle::default().inline_code().background_color,
            "不能再沿用默认浅色 accent 底"
        );
        assert_eq!(
            style.code_background(),
            palette.surface.alpha(0.45),
            "代码块底色保持原设定"
        );
        assert_eq!(
            style.code_block().padding.top,
            Some(gpui_kit::px(28.).into()),
            "代码块顶部留给语言标签的空间保持不变"
        );
        assert!(style.is_dark());
    }

    /// 助手 Markdown 排版对齐 Kettu：标题比例 / 字重、行内代码 0.8667em、
    /// 代码块 12px/1.7、表格与引用块 13px。
    #[test]
    fn assistant_markdown_style_matches_kettu_typography() {
        let palette = crate::plugins::renderer::TokenPalette {
            foreground: gpui_kit::hsla(0.0, 0.0, 0.96, 1.0),
            muted: gpui_kit::hsla(0.0, 0.0, 0.62, 1.0),
            primary: gpui_kit::hsla(0.58, 0.7, 0.62, 1.0),
            accent: gpui_kit::hsla(0.58, 0.7, 0.62, 1.0),
            border: gpui_kit::hsla(0.0, 0.0, 0.28, 1.0),
            success: gpui_kit::hsla(0.35, 0.6, 0.55, 1.0),
            warning: gpui_kit::hsla(0.12, 0.8, 0.6, 1.0),
            danger: gpui_kit::hsla(0.0, 0.7, 0.6, 1.0),
            surface: gpui_kit::hsla(0.0, 0.0, 0.20, 1.0),
            background: gpui_kit::hsla(0.0, 0.0, 0.12, 1.0),
        };
        let typography = crate::theme_bridge::typography(
            &melody_core::appearance::AppearanceSettings::default(),
        );
        let style = assistant_markdown_style(&palette, true, &typography);
        let body = typography.thread_prose_size;
        assert_eq!(body, 14.0);
        assert_eq!(
            style.heading(1).text.font_size,
            Some(px(body * 1.3333).into())
        );
        assert_eq!(
            style.heading(1).text.font_weight,
            Some(gpui_kit::FontWeight::BOLD)
        );
        assert_eq!(style.heading(2).text.font_size, Some(px(body * 1.1).into()));
        assert_eq!(
            style.heading(2).text.font_weight,
            Some(gpui_kit::FontWeight::SEMIBOLD)
        );
        assert_eq!(style.heading(3).text.font_size, Some(px(body).into()));
        assert_eq!(
            style.heading(3).text.font_weight,
            Some(gpui_kit::FontWeight::SEMIBOLD)
        );
        assert_eq!(
            style.inline_code_style().text.font_size,
            Some(px(body * 0.8667).into())
        );
        assert_eq!(
            style.code_block().text.font_size,
            Some(px(typography.code_size).into())
        );
        assert_eq!(
            style.code_block().text.line_height,
            Some(gpui_kit::relative(typography.code_line_height))
        );
        assert_eq!(style.table_cell().text.font_size, Some(px(13.).into()));
        assert_eq!(style.table_head().text.font_size, Some(px(13.).into()));
        assert_eq!(
            style.table_head().text.font_weight,
            Some(gpui_kit::FontWeight::MEDIUM)
        );
        assert_eq!(
            style.blockquote_style().text.font_size,
            Some(px(13.).into())
        );
    }

    /// 首页离开过渡：首条消息发出后的 180ms 内仍渲染首页（标题 / 胶囊淡出），
    /// 过渡结束后切到对话流；减弱动态效果时不进入过渡。
    #[gpui_kit::test]
    fn home_leaving_transition_holds_home_then_switches_to_chat(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let (workspace, draft, _older, _newer, _sibling) = home_session_fixture(&dir);
        let workspace_id = workspace.id.clone();
        let session_id = draft.id.clone();
        let mut chat = ChatState::new();
        chat.loaded = true;
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![draft],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.chats.insert(session_id.clone(), chat);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(cx.debug_bounds("wb-home").is_some(), "先进入首页");

        // 模拟首条消息已落到对话流，并开始离开过渡。
        view.update(cx, |view, cx| {
            let chat = view.chats.get_mut(&session_id).expect("会话已注入");
            chat.push_user("你好".to_string());
            view.statuses
                .insert(session_id.clone(), SessionStatus::Running);
            view.home.begin_leaving(&session_id, Instant::now(), false);
            cx.notify();
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("wb-home").is_some(),
            "离开过渡期间首页仍在，标题与胶囊淡出"
        );
        assert!(
            cx.debug_bounds("wb-home-greeting").is_some(),
            "离开过渡期间问候语仍挂载"
        );

        std::thread::sleep(std::time::Duration::from_millis(200));
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(cx.debug_bounds("wb-home").is_none(), "180ms 后应切到对话流");
        assert!(cx.debug_bounds("wb-chat").is_some(), "过渡结束后渲染对话流");
    }

    fn agent_summary(id: &str, name: &str) -> AgentSummary {
        AgentSummary {
            id: id.to_string(),
            name: name.to_string(),
            description: String::new(),
            installed: true,
            version: None,
            managed_version: None,
            acp: AgentAcpState::Ready,
            acp_note: None,
            install_hint: None,
            distribution: None,
        }
    }

    fn run_git(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .status()
            .expect("运行 git");
        assert!(status.success(), "git {args:?} 失败");
    }

    fn init_git_repo(dir: &Path) {
        std::fs::create_dir_all(dir).expect("仓库目录");
        run_git(dir, &["init", "-q"]);
        run_git(dir, &["config", "user.email", "test@example.com"]);
        run_git(dir, &["config", "user.name", "Test"]);
        std::fs::write(dir.join("README.md"), "hello\n").expect("写文件");
        run_git(dir, &["add", "."]);
        run_git(dir, &["commit", "-q", "-m", "init"]);
    }

    /// 消息行上的分叉：按消息 id 截断复制到同工作区的新会话并立即打开。
    #[gpui_kit::test]
    fn fork_session_at_message_copies_history_and_opens_new_session(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config_root = dir.path().join("config");
        let config = ConfigStore::new(config_root.clone());
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("repo");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("store")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let source = Session::new(&workspace.id, "claude-code", "原会话");
        let db = handoff::open_workbench_db(&workbench_db_path(&config_root)).expect("打开数据库");
        agents_db::SessionRepo::new(db.clone())
            .insert(&source)
            .expect("写入会话");
        let mut first = Message::new(&source.id, MessageRole::User, "第一条");
        first.created_at = 1;
        let mut second = Message::new(&source.id, MessageRole::Assistant, "第二条");
        second.created_at = 2;
        let mut third = Message::new(&source.id, MessageRole::User, "第三条");
        third.created_at = 3;
        let third_id = third.id.clone();
        MessageRepo::new(db.clone())
            .insert_many(&[first.clone(), second.clone(), third])
            .expect("写入消息");

        let source_id = source.id.clone();
        let workspace_id = workspace.id.clone();
        view.update(cx, |view, cx| {
            view.reload(cx);
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(source_id.clone());
            view.draft_session = None;
            let mut chat = ChatState::new();
            chat.loaded = true;
            chat.blocks.push(Block::User {
                text: "第一条".to_string(),
                message_id: Some(first.id.clone()),
            });
            chat.blocks.push(Block::Assistant(AssistantBlock {
                text: "第二条".to_string(),
                thinking: String::new(),
                thinking_open: false,
                streaming: false,
                usage: None,
                duration_ms: 0,
                message_id: Some(second.id.clone()),
            }));
            chat.blocks.push(Block::User {
                text: "第三条".to_string(),
                message_id: Some(third_id),
            });
            view.chats.insert(source_id.clone(), chat);
            view.fork_session_at_block(1, cx);
        });

        let fork_id = view
            .read_with(cx, |view, _| view.active_session.clone())
            .expect("分叉后应有活动会话");
        assert_ne!(fork_id, source_id, "分叉应打开新会话");
        let nodes = view.update(cx, |view, _| {
            view.store.as_ref().expect("store").list().expect("列表")
        });
        let sessions = &nodes[0].sessions;
        assert_eq!(sessions.len(), 2, "同工作区应多出一个分叉会话");
        let fork = sessions
            .iter()
            .find(|session| session.id == fork_id)
            .expect("分叉会话已落库");
        assert_eq!(fork.title, "原会话 · 分叉");
        assert_eq!(fork.workspace_id, workspace.id);
        assert!(fork.parent_session_id.is_none(), "分叉不能写成委托子会话");

        let copied = MessageRepo::new(db.clone())
            .list_page(&fork_id, 0, 10)
            .expect("读取分叉消息");
        assert_eq!(copied.len(), 2, "只复制到被点的那条消息为止");
        assert_eq!(copied[0].content_md, "第一条");
        assert_eq!(copied[1].content_md, "第二条");
        let original = MessageRepo::new(db)
            .list_page(&source_id, 0, 10)
            .expect("读取原消息");
        assert_eq!(original.len(), 3, "原会话消息保持不变");
    }

    /// 被点的实时块还没落库（流式中的助手回复）：给出「尚未保存」提示，
    /// 不静默少复制消息，也不新建空壳会话。
    #[gpui_kit::test]
    fn fork_session_reports_unpersisted_live_block(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config_root = dir.path().join("config");
        let config = ConfigStore::new(config_root.clone());
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("repo");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("store")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let source = Session::new(&workspace.id, "claude-code", "原会话");
        let db = handoff::open_workbench_db(&workbench_db_path(&config_root)).expect("打开数据库");
        agents_db::SessionRepo::new(db.clone())
            .insert(&source)
            .expect("写入会话");
        let mut first = Message::new(&source.id, MessageRole::User, "第一条");
        first.created_at = 1;
        let mut second = Message::new(&source.id, MessageRole::Assistant, "第二条");
        second.created_at = 2;
        MessageRepo::new(db.clone())
            .insert_many(&[first.clone(), second.clone()])
            .expect("写入消息");

        let source_id = source.id.clone();
        let workspace_id = workspace.id.clone();
        view.update(cx, |view, cx| {
            view.reload(cx);
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(source_id.clone());
            view.draft_session = None;
            let mut chat = ChatState::new();
            chat.loaded = true;
            chat.blocks.push(Block::User {
                text: "第一条".to_string(),
                message_id: Some(first.id.clone()),
            });
            chat.blocks.push(Block::Assistant(AssistantBlock {
                text: "第二条".to_string(),
                thinking: String::new(),
                thinking_open: false,
                streaming: false,
                usage: None,
                duration_ms: 0,
                message_id: Some(second.id.clone()),
            }));
            chat.blocks.push(Block::Assistant(AssistantBlock {
                text: "流式中的回复".to_string(),
                thinking: String::new(),
                thinking_open: false,
                streaming: true,
                usage: None,
                duration_ms: 0,
                message_id: None,
            }));
            view.chats.insert(source_id.clone(), chat);
            view.fork_session_at_block(2, cx);
        });

        assert_eq!(
            view.read_with(cx, |view, _| view.active_session.clone()),
            Some(source_id.clone()),
            "未落库时不应切换会话"
        );
        let nodes = view.update(cx, |view, _| {
            view.store.as_ref().expect("store").list().expect("列表")
        });
        assert_eq!(nodes[0].sessions.len(), 1, "失败时不能留下空壳会话");
        view.read_with(cx, |view, _| {
            let chat = view.chats.get(&source_id).expect("会话");
            assert!(
                chat.blocks.iter().any(|block| matches!(
                    block,
                    Block::Notice { text } if text.contains("尚未保存")
                )),
                "应提示这条消息尚未保存"
            );
        });
    }

    /// 超过 500 条消息的会话：实时块分叉取最近 500 条历史 + 实时消息，
    /// 不能退化成最老的 500 条。
    #[gpui_kit::test]
    fn fork_session_long_session_uses_recent_tail(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config_root = dir.path().join("config");
        let config = ConfigStore::new(config_root.clone());
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("repo");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("store")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let source = Session::new(&workspace.id, "claude-code", "超长会话");
        let db = handoff::open_workbench_db(&workbench_db_path(&config_root)).expect("打开数据库");
        agents_db::SessionRepo::new(db.clone())
            .insert(&source)
            .expect("写入会话");
        let repo = MessageRepo::new(db.clone());
        let mut seeded = Vec::with_capacity(601);
        for index in 1..=600 {
            let mut message = Message::new(
                &source.id,
                if index % 2 == 0 {
                    MessageRole::Assistant
                } else {
                    MessageRole::User
                },
                format!("第 {index} 条"),
            );
            message.created_at = index;
            seeded.push(message);
        }
        let mut live = Message::new(&source.id, MessageRole::User, "第 601 条");
        live.created_at = 601;
        seeded.push(live);
        repo.insert_many(&seeded).expect("写入消息");

        let source_id = source.id.clone();
        let workspace_id = workspace.id.clone();
        view.update(cx, |view, cx| {
            view.reload(cx);
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(source_id.clone());
            view.draft_session = None;
            let mut chat = ChatState::new();
            chat.loaded = true;
            // 视图只加载最近 500 条历史（第 101..600 条），再追加一条实时块。
            for message in &seeded[100..600] {
                chat.blocks.push(Block::User {
                    text: message.content_md.clone(),
                    message_id: Some(message.id.clone()),
                });
            }
            chat.blocks.push(Block::User {
                text: "第 601 条".to_string(),
                message_id: None,
            });
            view.chats.insert(source_id.clone(), chat);
            view.fork_session_at_block(500, cx);
        });

        let fork_id = view
            .read_with(cx, |view, _| view.active_session.clone())
            .expect("分叉后应有活动会话");
        assert_ne!(fork_id, source_id);
        assert_eq!(
            repo.count(&fork_id).expect("统计分叉消息"),
            501,
            "应复制最近 500 条历史 + 1 条实时消息"
        );
        let first_page = repo.list_page(&fork_id, 0, 500).expect("第一页");
        assert_eq!(
            first_page[0].content_md, "第 101 条",
            "不能复制最老的 500 条"
        );
        assert_eq!(first_page[499].content_md, "第 600 条");
        let last_page = repo.list_page(&fork_id, 500, 500).expect("第二页");
        assert_eq!(last_page.len(), 1);
        assert_eq!(last_page[0].content_md, "第 601 条");
    }

    /// 存储不可用时，分叉给出明确提示而不是静默失败。
    #[gpui_kit::test]
    fn fork_session_reports_error_when_store_unavailable(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        let workspace = Workspace::new("tst", "/tmp/tst");
        let session = Session::new(&workspace.id, "workbench", "原会话");
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        let mut chat = ChatState::new();
        chat.loaded = true;
        chat.push_user("你好".to_string());
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![session],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.chats.insert(session_id.clone(), chat);
            view.fork_session_at_block(0, cx);
        });
        view.read_with(cx, |view, _| {
            let chat = view.chats.get(&session_id).expect("会话");
            assert!(
                chat.blocks.iter().any(|block| matches!(
                    block,
                    Block::Notice { text } if text.contains("存储不可用")
                )),
                "存储不可用时应给出明确提示"
            );
        });
    }

    /// 交接：选另一个 Agent 预设，新建会话并把当前对话上下文作为提示词发送。
    #[gpui_kit::test]
    fn handoff_to_agent_creates_session_with_context_prompt(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("repo");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("store")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let source = Session::new(&workspace.id, "agent-a", "原会话");
        let source_id = source.id.clone();
        let workspace_id = workspace.id.clone();
        view.update(cx, |view, cx| {
            view.store
                .as_ref()
                .expect("store")
                .insert_session(&source)
                .expect("写入会话");
            view.reload(cx);
            view.agents = vec![
                agent_summary("agent-a", "Agent A"),
                agent_summary("agent-b", "Agent B"),
            ];
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("agent-a".to_string())
            });
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(source_id.clone());
            view.draft_session = None;
            let mut chat = ChatState::new();
            chat.loaded = true;
            chat.push_user("帮我修登录".to_string());
            chat.blocks.push(Block::Assistant(AssistantBlock {
                text: "登录走 OAuth".to_string(),
                thinking: String::new(),
                thinking_open: false,
                streaming: false,
                usage: None,
                duration_ms: 0,
                message_id: None,
            }));
            view.chats.insert(source_id.clone(), chat);
        });

        let handed = cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.handoff_to_agent("agent-b".to_string(), window, cx)
            })
        });
        assert!(handed, "有对话内容时应成功交接");
        let new_id = view
            .read_with(cx, |view, _| view.active_session.clone())
            .expect("交接后应有活动会话");
        assert_ne!(new_id, source_id, "交接应打开新会话");
        view.read_with(cx, |view, cx| {
            let chat = view.chats.get(&new_id).expect("新会话入表");
            let prompt = chat
                .blocks
                .iter()
                .find_map(|block| match block {
                    Block::User { text, .. } => Some(text.clone()),
                    _ => None,
                })
                .expect("交接提示词应进入对话流");
            assert!(prompt.contains("你正在接手另一个 Agent 的会话"));
            assert!(prompt.contains("帮我修登录"));
            assert!(prompt.contains("登录走 OAuth"));
            assert_eq!(chat.status, SessionStatus::Running);
            assert_eq!(
                view.composer_agent_id(cx),
                "agent-b",
                "新会话应使用目标 Agent"
            );
        });
        let nodes = view.update(cx, |view, _| {
            view.store.as_ref().expect("store").list().expect("列表")
        });
        let sessions = &nodes[0].sessions;
        assert_eq!(sessions.len(), 2, "交接后应多出一个会话");
        let created = sessions
            .iter()
            .find(|session| session.id == new_id)
            .expect("交接会话已落库");
        assert_eq!(created.title, "原会话 · 交接");
    }

    /// 空对话没有可交接的内容：不新建会话，给出提示。
    #[gpui_kit::test]
    fn handoff_without_conversation_reports_error(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        let workspace_root = dir.path().join("repo");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("store")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let session = Session::new(&workspace.id, "agent-a", "空会话");
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        view.update(cx, |view, cx| {
            view.reload(cx);
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.draft_session = None;
            let mut chat = ChatState::new();
            chat.loaded = true;
            view.chats.insert(session_id.clone(), chat);
        });
        let handed = cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.handoff_to_agent("agent-b".to_string(), window, cx)
            })
        });
        assert!(!handed, "空对话不应交接");
        assert_eq!(
            view.read_with(cx, |view, _| view.active_session.clone()),
            Some(session_id.clone())
        );
        view.read_with(cx, |view, _| {
            let chat = view.chats.get(&session_id).expect("会话");
            assert!(chat.blocks.iter().any(|block| matches!(
                block,
                Block::Notice { text } if text.contains("还没有可交接的内容")
            )));
        });
    }

    /// 非 Git 工作区：拒绝创建 Worktree 并说明原因。
    #[gpui_kit::test]
    fn new_session_in_new_worktree_rejects_non_git_workspace(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        let plain_root = dir.path().join("plain");
        std::fs::create_dir_all(&plain_root).expect("普通目录");
        let plain = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("store")
                .add_workspace(&plain_root)
                .expect("添加工作区")
        });
        view.update(cx, |view, cx| {
            view.reload(cx);
            view.active_workspace = Some(plain.id.clone());
            view.active_session = None;
            view.draft_session = None;
            view.ensure_draft_session();
            assert!(!view.new_session_in_new_worktree(cx));
            assert!(view.pending_worktree.is_none());
        });
        let session_id = view
            .read_with(cx, |view, _| view.active_session.clone())
            .expect("草稿会话");
        view.read_with(cx, |view, _| {
            let chat = view.chats.get(&session_id).expect("会话");
            assert!(chat.blocks.iter().any(|block| matches!(
                block,
                Block::Notice { text } if text.contains("不是 Git 仓库")
            )));
        });
    }

    /// 先到的 Worktrees 列表（目录还不存在）不算创建完成；失败时清掉等待状态。
    #[gpui_kit::test]
    fn worktree_result_waits_for_directory_and_clears_on_error(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        let workspace = Workspace::new("repo", "/tmp/repo");
        let session = Session::new(&workspace.id, "workbench", "原会话");
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        let missing = dir.path().join("repo-worktree-1");
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![session],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            let mut chat = ChatState::new();
            chat.loaded = true;
            chat.push_user("你好".to_string());
            view.chats.insert(session_id.clone(), chat);
            view.pending_worktree = Some(missing.clone());
            view.apply_engine_events(
                vec![EngineEvent::Git(GitOutcome::Worktrees {
                    root: "/tmp/repo".to_string(),
                    entries: Vec::new(),
                })],
                cx,
            );
        });
        assert_eq!(
            view.read_with(cx, |view, _| view.pending_worktree.clone()),
            Some(missing),
            "目录还没出现时不能把列表响应当成创建完成"
        );
        assert_eq!(view.read_with(cx, |view, _| view.nodes.len()), 1);

        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![EngineEvent::WorkspaceError {
                    action: "新建 Worktree".to_string(),
                    message: "分支已存在".to_string(),
                }],
                cx,
            );
        });
        assert!(view.read_with(cx, |view, _| view.pending_worktree.is_none()));
        view.read_with(cx, |view, _| {
            let chat = view.chats.get(&session_id).expect("会话");
            assert!(chat.blocks.iter().any(|block| matches!(
                block,
                Block::Notice { text } if text.contains("新建 Worktree 失败")
            )));
        });
    }

    /// 端到端：真实 Git 仓库里点「新 Worktree 会话」，引擎建好 Worktree 后
    /// 自动注册工作区并在该目录开会话。
    #[gpui_kit::test]
    fn new_session_in_new_worktree_creates_worktree_and_session(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let repo_root = dir.path().join("repo");
        init_git_repo(&repo_root);
        let repo = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("store")
                .add_workspace(&repo_root)
                .expect("添加工作区")
        });
        view.update(cx, |view, cx| {
            view.reload(cx);
            view.active_workspace = Some(repo.id.clone());
            view.active_session = None;
            view.draft_session = None;
            view.ensure_draft_session();
            assert!(view.new_session_in_new_worktree(cx));
        });
        let target = view
            .read_with(cx, |view, _| view.pending_worktree.clone())
            .expect("应记录待创建的 Worktree 目录");
        assert_eq!(target, dir.path().join("repo-worktree-1"));
        // 创建结果回来前重复点击：不重复发命令，保留原目标。
        view.update(cx, |view, cx| {
            assert!(!view.new_session_in_new_worktree(cx));
        });
        assert_eq!(
            view.read_with(cx, |view, _| view.pending_worktree.clone()),
            Some(target.clone()),
            "重复点击不应改掉待创建目标"
        );

        let mut created = false;
        for _ in 0..80 {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(300));
            cx.run_until_parked();
            if view.read_with(cx, |view, _| view.nodes.len()) >= 2 {
                created = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(created, "引擎应在超时前建好 Worktree 并注册工作区");
        assert!(target.join(".git").exists(), "Worktree 目录应真实存在");
        assert!(view.read_with(cx, |view, _| view.pending_worktree.is_none()));

        let nodes = view.read_with(cx, |view, _| view.nodes.clone());
        let worktree_node = nodes
            .iter()
            .find(|node| node.workspace.root_path == target.to_string_lossy())
            .expect("Worktree 应注册为独立工作区");
        assert_eq!(
            view.read_with(cx, |view, _| view.active_workspace.clone()),
            Some(worktree_node.workspace.id.clone())
        );
        let active_session = view
            .read_with(cx, |view, _| view.active_session.clone())
            .expect("应在 Worktree 里开新会话");
        assert!(
            view.read_with(cx, |view, _| {
                view.draft_session
                    .as_ref()
                    .is_some_and(|draft| draft.id == active_session)
            }),
            "新会话应是 Worktree 工作区里的草稿"
        );
    }

    #[test]
    fn mcp_server_configs_maps_enabled_stdio_and_remote_servers() {
        use super::mcp_server_configs;
        use melody_core::config::{McpServerSettings, McpServerTransport};
        use melody_engine::types::McpTransport;

        let servers = vec![
            McpServerSettings {
                id: "mcp-1".to_string(),
                name: "Files".to_string(),
                transport: McpServerTransport::Stdio,
                command: " npx ".to_string(),
                args: vec!["-y".to_string(), "server".to_string()],
                env: std::collections::BTreeMap::from([("TOKEN".to_string(), "abc".to_string())]),
                url: String::new(),
                enabled: true,
            },
            McpServerSettings {
                id: "mcp-2".to_string(),
                name: "Docs".to_string(),
                transport: McpServerTransport::Http,
                command: String::new(),
                args: Vec::new(),
                env: std::collections::BTreeMap::new(),
                url: "https://docs.example.com/mcp".to_string(),
                enabled: true,
            },
            McpServerSettings {
                id: "mcp-3".to_string(),
                name: "Off".to_string(),
                transport: McpServerTransport::Sse,
                command: String::new(),
                args: Vec::new(),
                env: std::collections::BTreeMap::new(),
                url: "https://off.example.com/sse".to_string(),
                enabled: false,
            },
            McpServerSettings {
                id: "mcp-4".to_string(),
                name: "Broken".to_string(),
                transport: McpServerTransport::Stdio,
                command: "   ".to_string(),
                args: Vec::new(),
                env: std::collections::BTreeMap::new(),
                url: String::new(),
                enabled: true,
            },
        ];
        let configs = mcp_server_configs(&servers);
        assert_eq!(configs.len(), 2);
        assert_eq!(configs[0].name, "Files");
        assert_eq!(configs[0].command.as_deref(), Some("npx"));
        assert_eq!(
            configs[0].args,
            vec!["-y".to_string(), "server".to_string()]
        );
        assert_eq!(configs[0].env.len(), 1);
        assert_eq!(configs[0].env[0].name, "TOKEN");
        assert_eq!(configs[0].env[0].value, "abc");
        assert_eq!(configs[1].name, "Docs");
        assert_eq!(configs[1].transport, McpTransport::Http);
        assert_eq!(
            configs[1].url.as_deref(),
            Some("https://docs.example.com/mcp")
        );
    }

    /// 顶栏「导入会话」入口打开右侧面板；扫描结果渲染成列表行与导入按钮。
    #[gpui_kit::test]
    fn import_panel_opens_from_header_and_lists_transcripts(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        open_session_menu(cx);
        let header_button = cx
            .debug_bounds("wb-header-import-sessions")
            .expect("会话操作菜单应有导入会话入口");
        // 预置 scanning，避免测试真的扫描本机 home。
        view.update(cx, |view, _| view.import_state.scanning = true);
        cx.simulate_click(header_button.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            view.read_with(cx, |view, _| view.import_open),
            "点击导入会话应打开面板"
        );
        let panel = cx.debug_bounds("wb-import-panel").expect("导入面板未打开");
        assert!(
            (panel.right() - px(WINDOW_W)).abs() <= px(1.0),
            "导入面板被挤出窗口：{panel:?}"
        );

        view.update(cx, |view, cx| {
            view.import_state.scanning = false;
            view.import_state.loaded = true;
            view.import_state.transcripts = vec![agents_acp::ImportedTranscript {
                agent_id: "claude-code".to_string(),
                source_path: std::path::PathBuf::from("/tmp/external/session.jsonl"),
                title: "外部会话".to_string(),
                updated_at: Some(agents_db::now_ms()),
                messages: vec![agents_acp::TranscriptMessage::text(
                    agents_acp::TranscriptRole::User,
                    "你好",
                )],
                native_session_id: None,
            }];
            view.import_state
                .agent_names
                .insert("claude-code".to_string(), "Claude Code".to_string());
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("wb-import-row-0").is_some(),
            "扫描结果应渲染成列表行"
        );
        assert!(
            cx.debug_bounds("wb-import-confirm").is_some(),
            "面板底部应有导入按钮"
        );
    }

    #[gpui_kit::test]
    fn primary_header_exposes_split_toggle_and_invokes_handler(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));
        let clicked = Rc::new(Cell::new(false));
        let flag = Rc::clone(&clicked);
        view.update(cx, |view, _| {
            view.set_split_toggle(Rc::new(move |_, _| flag.set(true)));
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("wb-header-split-close").is_none(),
            "主窗格不应出现关闭分屏按钮"
        );
        let toggle = cx
            .debug_bounds("wb-header-split")
            .expect("主窗格顶栏应有分屏开关");
        cx.simulate_click(toggle.center(), Modifiers::default());
        assert!(clicked.get(), "点击分屏开关应触发壳层回调");
    }

    /// 回归：壳层处理器会更新同一个 `WorkbenchView`（同步分屏选中态）。
    /// 按钮的 `on_click` 不能再包一层 `weak.update`，否则嵌套租借会 panic。
    #[gpui_kit::test]
    fn primary_split_toggle_handler_can_update_the_same_view(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));
        let target = view.clone();
        view.update(cx, |view, _| {
            view.set_split_toggle(Rc::new(move |_window, cx| {
                target.update(cx, |view, cx| {
                    view.set_split_open(true);
                    cx.notify();
                });
            }));
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let toggle = cx
            .debug_bounds("wb-header-split")
            .expect("主窗格顶栏应有分屏开关");
        cx.simulate_click(toggle.center(), Modifiers::default());
        assert!(
            view.read_with(cx, |view, _| view.split_open),
            "分屏开关回调应能更新同一个 WorkbenchView"
        );
    }

    #[gpui_kit::test]
    fn compact_workbench_hides_sidebar_and_closes_split(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, view_cx) = cx
            .add_window_view(|window, cx| WorkbenchView::new_compact(app_state, None, window, cx));
        view_cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));
        let target = view.clone();
        view.update(view_cx, |view, _| {
            view.set_split_close(Rc::new(move |_window, cx| {
                target.update(cx, |view, cx| {
                    view.set_split_open(true);
                    cx.notify();
                });
            }));
        });
        view_cx.run_until_parked();
        view_cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            view_cx.debug_bounds("wb-header-split").is_none(),
            "紧凑窗格不应出现分屏开关"
        );
        let close = view_cx
            .debug_bounds("wb-header-split-close")
            .expect("紧凑窗格顶栏应有闭合分屏按钮");
        view_cx.simulate_click(close.center(), Modifiers::default());
        assert!(
            view.read_with(view_cx, |view, _| view.split_open),
            "关闭分屏回调应能更新同一个 WorkbenchView"
        );

        // 紧凑窗格的侧栏体不渲染工作区 / 会话树。
        let (_sidebar, sidebar_cx) =
            cx.add_window_view(|_, cx| WorkbenchSidebar::new(view.clone(), cx));
        sidebar_cx.simulate_resize(size(px(240.0), px(720.0)));
        sidebar_cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            sidebar_cx.debug_bounds("wb-sidebar").is_none(),
            "紧凑窗格不应渲染侧栏"
        );
    }

    /// 审批卡：危险命令显示风险徽标，路径显示为文件标签，diff 显示增删统计与彩色行。
    #[gpui_kit::test]
    fn approval_card_shows_risk_badge_chips_and_diff(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = Workspace::new("tst", workspace_root.to_string_lossy().to_string());
        let session = Session::new(&workspace.id, "workbench", "审批测试");
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        let mut chat = ChatState::new();
        chat.loaded = true;
        chat.permission(melody_engine::PermissionView {
            request_id: melody_engine::RpcId::Number(1),
            title: "执行命令".to_string(),
            kind: "execute".to_string(),
            command: Some("sudo rm -rf build".to_string()),
            paths: vec![
                "src/main.rs".to_string(),
                "/Users/me/project/lib/view.rs".to_string(),
            ],
            diffs: vec![melody_engine::ToolDiff {
                path: "src/main.rs".to_string(),
                old: "let a = 1;\nlet b = 2;\n".to_string(),
                new: "let a = 1;\nlet b = 3;\nlet c = 4;\n".to_string(),
            }],
            options: vec![melody_engine::PermissionOptionView {
                option_id: "allow".to_string(),
                name: "允许".to_string(),
                scope: "本次".to_string(),
                allow: true,
            }],
            queue: 1,
        });
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![session],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.chats.insert(session_id.clone(), chat);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        let card = cx.debug_bounds("wb-perm-card").expect("审批卡");
        let risk = cx.debug_bounds("wb-perm-risk").expect("风险徽标");
        let chips = cx.debug_bounds("wb-perm-chips").expect("路径标签");
        let diff = cx.debug_bounds("wb-perm-diff").expect("彩色 diff");
        assert!(card.size.width > px(0.0) && card.size.height > px(0.0));
        assert!(risk.top() >= card.top() && risk.bottom() <= card.bottom());
        assert!(chips.top() >= risk.bottom());
        assert!(diff.top() >= chips.bottom());
        assert!(
            diff.bottom() <= card.bottom(),
            "diff 不应溢出审批卡：{diff:?} / {card:?}"
        );
    }

    /// 结构化提问卡：一次显示一题、未回答时跨重绘保留，提交后记录回答摘要并
    /// 发 RespondQuestion。
    #[gpui_kit::test]
    fn question_card_renders_steps_and_records_answers(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = Workspace::new("tst", workspace_root.to_string_lossy().to_string());
        let session = Session::new(&workspace.id, "workbench", "提问测试");
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        let questions = agents_acp::protocol::parse_question_form(&serde_json::json!({
            "type": "object",
            "required": ["q1"],
            "properties": {
                "q1": {
                    "type": "string",
                    "title": "部署环境",
                    "oneOf": [
                        { "const": "staging", "title": "预发" },
                        { "const": "prod", "title": "生产", "description": "线上环境" }
                    ]
                }
            }
        }))
        .expect("schema 应解析成功");
        view.update(cx, |view, cx| {
            let mut chat = ChatState::new();
            chat.loaded = true;
            view.chats.insert(session_id.clone(), chat);
            view.apply_engine_events(
                vec![EngineEvent::QuestionRequest {
                    session_id: session_id.clone(),
                    request_id: RpcId::Number(7),
                    title: "部署前确认".to_string(),
                    message: "部署前确认".to_string(),
                    questions,
                    queue: 1,
                }],
                cx,
            );
            // 测试没有真实 store：reload 会清空节点，重新灌回快照。
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![session],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        let card = cx.debug_bounds("wb-question-card").expect("提问卡");
        let option = cx.debug_bounds("wb-question-option").expect("选项");
        let next = cx.debug_bounds("wb-question-next").expect("下一步按钮");
        let back = cx.debug_bounds("wb-question-back").expect("上一步按钮");
        assert!(card.size.width > px(0.0) && card.size.height > px(0.0));
        assert!(option.top() >= card.top() && option.bottom() <= card.bottom());
        assert!(next.bottom() <= card.bottom() && back.bottom() <= card.bottom());

        // 未回答的提问卡跨重绘保留在会话状态里。
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let pending = view.read_with(cx, |view, _| {
            view.chats
                .get(&session_id)
                .map(|chat| chat.questions.len())
                .unwrap_or(0)
        });
        assert_eq!(pending, 1, "未回答的提问卡应跨重绘保留");

        // 选中第二项后提交：记录摘要并发 RespondQuestion。
        view.update(cx, |view, cx| {
            if let Some(chat) = view.chats.get_mut(&session_id) {
                if let Some(deck) = chat.question_deck_mut() {
                    deck.select(1);
                }
            }
            view.submit_question(melody_engine::types::QuestionAction::Accept, cx);
        });
        let (pending, notices, command) = view.read_with(cx, |view, _| {
            let chat = view.chats.get(&session_id).expect("会话状态");
            let notices = chat
                .blocks
                .iter()
                .filter_map(|block| match block {
                    Block::Notice { text } => Some(text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            let command = view
                .sent_commands
                .iter()
                .rev()
                .find_map(|command| match command {
                    EngineCmd::RespondQuestion {
                        request_id,
                        action,
                        answers,
                        ..
                    } => Some((request_id.clone(), *action, answers.clone())),
                    _ => None,
                });
            (chat.questions.len(), notices, command)
        });
        assert_eq!(pending, 0, "提交后移出待答队列");
        assert!(
            notices.iter().any(|text| text.contains("已提交提问")),
            "聊天流里应记录回答摘要：{notices:?}"
        );
        let (request_id, action, answers) = command.expect("应下发 RespondQuestion");
        assert_eq!(request_id, RpcId::Number(7));
        assert_eq!(action, melody_engine::types::QuestionAction::Accept);
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0].choices, vec![1]);
    }

    /// 两个并发会话拿到同一个 Agent 请求 id：提问输入框与草稿必须按会话隔离，
    /// 清掉一个请求的输入框不影响另一个会话的同 id 请求。
    #[gpui_kit::test]
    fn question_inputs_are_scoped_by_session_for_same_request_id(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = Workspace::new("tst", workspace_root.to_string_lossy().to_string());
        let session_a = Session::new(&workspace.id, "workbench", "会话 A");
        let session_b = Session::new(&workspace.id, "workbench", "会话 B");
        let workspace_id = workspace.id.clone();
        let id_a = session_a.id.clone();
        let id_b = session_b.id.clone();
        let questions = agents_acp::protocol::parse_question_form(&serde_json::json!({
            "type": "object",
            "properties": {
                "note": { "type": "string", "title": "备注" }
            }
        }))
        .expect("schema 应解析成功");
        let make_chat = || {
            let mut chat = ChatState::new();
            chat.loaded = true;
            chat.question(super::question_card::QuestionCard {
                request_id: RpcId::Number(7),
                title: "同一请求 id".to_string(),
                message: "同一请求 id".to_string(),
                questions: questions.clone(),
            });
            chat
        };
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![session_a, session_b],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(id_a.clone());
            view.chats.insert(id_a.clone(), make_chat());
            view.chats.insert(id_b.clone(), make_chat());
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        // 切到会话 B 再渲染一次：两个会话各自创建自己的输入框。
        view.update(cx, |view, _| {
            view.active_session = Some(id_b.clone());
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        let key_a = (id_a.clone(), RpcId::Number(7), 0);
        let key_b = (id_b.clone(), RpcId::Number(7), 0);
        let (entity_a, entity_b) = view.read_with(cx, |view, _| {
            assert_eq!(view.question_inputs.len(), 2, "两个会话各有一个输入框");
            let a = view
                .question_inputs
                .get(&key_a)
                .expect("会话 A 输入框")
                .clone();
            let b = view
                .question_inputs
                .get(&key_b)
                .expect("会话 B 输入框")
                .clone();
            assert_ne!(a.entity_id(), b.entity_id(), "同请求 id 不得共用输入框实体");
            (a, b)
        });

        // 在会话 A 的输入框里输入文本（set_value 本身不发 Change，这里手动
        // 触发它绑定的 Change 回调）：只更新会话 A 的草稿，不串到会话 B。
        cx.update(|window, cx| {
            entity_a.update(cx, |state, cx| {
                state.set_value("A 的备注".to_string(), window, cx);
            });
        });
        view.update(cx, |view, cx| {
            view.on_question_input_event(
                key_a.clone(),
                &gpui_kit::component::input::InputEvent::Change,
                cx,
            );
        });
        let (text_a, text_b) = view.read_with(cx, |view, _| {
            let read = |id: &str| {
                view.chats
                    .get(id)
                    .and_then(|chat| chat.question_deck())
                    .and_then(|deck| deck.draft())
                    .map(|draft| draft.text.clone())
                    .unwrap_or_default()
            };
            (read(&id_a), read(&id_b))
        });
        assert_eq!(text_a, "A 的备注");
        assert_eq!(text_b, "", "会话 B 的草稿不得被串写");

        // 会话 B 输入自己的文本：两边互不影响。
        cx.update(|window, cx| {
            entity_b.update(cx, |state, cx| {
                state.set_value("B 的备注".to_string(), window, cx);
            });
        });
        view.update(cx, |view, cx| {
            view.on_question_input_event(
                key_b.clone(),
                &gpui_kit::component::input::InputEvent::Change,
                cx,
            );
        });
        let (text_a, text_b) = view.read_with(cx, |view, _| {
            let read = |id: &str| {
                view.chats
                    .get(id)
                    .and_then(|chat| chat.question_deck())
                    .and_then(|deck| deck.draft())
                    .map(|draft| draft.text.clone())
                    .unwrap_or_default()
            };
            (read(&id_a), read(&id_b))
        });
        assert_eq!(text_a, "A 的备注");
        assert_eq!(text_b, "B 的备注");

        // 只清会话 A 的输入框：会话 B 的同 id 输入框仍保留。
        view.update(cx, |view, _| {
            view.drop_question_inputs(&id_a, &RpcId::Number(7));
        });
        view.read_with(cx, |view, _| {
            assert!(!view.question_inputs.contains_key(&key_a));
            assert!(view.question_inputs.contains_key(&key_b));
        });
    }

    /// 提问输入框聚焦时：普通按键照常输入，只有 Cmd/Ctrl+Enter（前进 / 提交）
    /// 与纯 Esc（取消）交给提问卡；Cmd/Ctrl+←/→/1 等组合键交还输入框，
    /// 不得切题、回退或选中选项；Composer 聚焦时纯 Esc 归 Composer，不取消提问卡。
    #[gpui_kit::test]
    fn question_input_lets_modified_keys_through_and_submits_with_secondary_enter(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));
        cx.update(|window, _| window.activate_window());

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = Workspace::new("tst", workspace_root.to_string_lossy().to_string());
        let session = Session::new(&workspace.id, "workbench", "键盘测试");
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        let questions = agents_acp::protocol::parse_question_form(&serde_json::json!({
            "type": "object",
            "required": ["env"],
            "properties": {
                "env": {
                    "type": "string",
                    "title": "部署环境",
                    "oneOf": [
                        { "const": "staging", "title": "预发" },
                        { "const": "prod", "title": "生产" },
                        { "const": "other", "title": "其他" }
                    ]
                },
                "env_other": { "type": "string", "title": "其他环境" },
                "note": { "type": "string", "title": "备注" }
            }
        }))
        .expect("schema 应解析成功");
        assert_eq!(questions.len(), 2);
        view.update(cx, |view, cx| {
            let mut chat = ChatState::new();
            chat.loaded = true;
            view.chats.insert(session_id.clone(), chat);
            view.apply_engine_events(
                vec![EngineEvent::QuestionRequest {
                    session_id: session_id.clone(),
                    request_id: RpcId::Number(9),
                    title: "部署前确认".to_string(),
                    message: "部署前确认".to_string(),
                    questions,
                    queue: 1,
                }],
                cx,
            );
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![session],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.run_until_parked();

        let focus_question_input = |cx: &mut VisualTestContext| {
            let input = cx.debug_bounds("wb-question-input").expect("提问输入框");
            cx.simulate_click(input.center(), Modifiers::default());
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        let focus_composer = |cx: &mut VisualTestContext| {
            let focus = view.read_with(cx, |view, cx| {
                view.composer_state(cx).read(cx).focus_handle(cx)
            });
            cx.update(|window, cx| window.focus(&focus, cx));
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        let deck_state = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| {
                let deck = view
                    .chats
                    .get(&session_id)
                    .and_then(|chat| chat.question_deck())
                    .expect("提问卡");
                (
                    deck.step,
                    deck.draft()
                        .map(|draft| draft.selected.clone())
                        .unwrap_or_default(),
                    deck.draft()
                        .map(|draft| draft.text.clone())
                        .unwrap_or_default(),
                )
            })
        };
        let input_value = |cx: &mut VisualTestContext, step: usize, request: i64| {
            view.read_with(cx, |view, cx| {
                view.question_inputs
                    .get(&(session_id.clone(), RpcId::Number(request), step))
                    .expect("提问输入框")
                    .read(cx)
                    .value()
            })
        };

        // 焦点进入第 0 题的「其他」输入框。
        focus_question_input(cx);
        view.read_with(cx, |view, _| {
            assert!(view.question_input_focused, "输入框应获得焦点");
            assert!(!view.composer_focused);
        });

        // Cmd/Ctrl+1 不得选中选项。
        cx.simulate_keystrokes("secondary-1");
        cx.run_until_parked();
        assert!(deck_state(cx).1.is_empty(), "Cmd/Ctrl+1 不应选中选项");

        // 普通输入正常进入输入框，并同步到当前题草稿。
        cx.simulate_input("staging");
        cx.run_until_parked();
        assert_eq!(input_value(cx, 0, 9), "staging");
        let (step, selected, text) = deck_state(cx);
        assert_eq!(step, 0, "纯文本输入不应切题");
        assert!(selected.is_empty(), "纯文本回答不得顺带勾选选项");
        assert_eq!(text, "staging");

        // 已答必答题后 Cmd/Ctrl+→ 仍不得切题。
        cx.simulate_keystrokes("secondary-right");
        cx.run_until_parked();
        assert_eq!(deck_state(cx).0, 0, "Cmd/Ctrl+→ 不应切换问题");

        // 纯 Enter 交给输入框：同步文本后前进到下一题（非最后一题）。
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(deck_state(cx).0, 1, "输入框 Enter 应前进到第 2 题");
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        // 第 1 题（备注自由文本）：Cmd/Ctrl+← 不得回到上一题。
        focus_question_input(cx);
        cx.simulate_keystrokes("secondary-left");
        cx.run_until_parked();
        assert_eq!(deck_state(cx).0, 1, "Cmd/Ctrl+← 不应回退问题");

        cx.simulate_input("done");
        cx.run_until_parked();
        assert_eq!(input_value(cx, 1, 9), "done");
        assert_eq!(deck_state(cx).2, "done");

        // Cmd/Ctrl+Enter 在最后一题提交整张表单。
        cx.simulate_keystrokes("secondary-enter");
        cx.run_until_parked();
        let (pending, notices, command) = view.read_with(cx, |view, _| {
            let chat = view.chats.get(&session_id).expect("会话状态");
            let notices = chat
                .blocks
                .iter()
                .filter_map(|block| match block {
                    Block::Notice { text } => Some(text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            let command = view
                .sent_commands
                .iter()
                .rev()
                .find_map(|command| match command {
                    EngineCmd::RespondQuestion {
                        request_id,
                        action,
                        answers,
                        ..
                    } => Some((request_id.clone(), *action, answers.clone())),
                    _ => None,
                });
            (chat.questions.len(), notices, command)
        });
        assert_eq!(pending, 0, "Cmd/Ctrl+Enter 提交后应移出待答队列");
        assert!(
            notices.iter().any(|text| text.contains("已提交提问")),
            "应记录回答摘要：{notices:?}"
        );
        let (request_id, action, answers) = command.expect("应下发 RespondQuestion");
        assert_eq!(request_id, RpcId::Number(9));
        assert_eq!(action, melody_engine::types::QuestionAction::Accept);
        assert_eq!(answers.len(), 2);
        assert_eq!(answers[0].text, "staging");
        assert_eq!(answers[1].text, "done");

        // 纯 Esc 在输入框聚焦时按提问卡语义取消。
        let cancel_questions = agents_acp::protocol::parse_question_form(&serde_json::json!({
            "type": "object",
            "properties": {
                "reason": { "type": "string", "title": "原因" }
            }
        }))
        .expect("schema 应解析成功");
        view.update(cx, |view, cx| {
            if let Some(chat) = view.chats.get_mut(&session_id) {
                chat.question(super::question_card::QuestionCard {
                    request_id: RpcId::Number(10),
                    title: "取消确认".to_string(),
                    message: "取消确认".to_string(),
                    questions: cancel_questions,
                });
            }
            view.question_focus_pending = true;
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        // Composer 聚焦时纯 Esc 属于 Composer（关浮层 / 清引用 / 取消长按），
        // 不得取消待答提问卡。
        focus_composer(cx);
        view.read_with(cx, |view, _| {
            assert!(view.composer_focused, "Composer 应获得焦点");
            assert!(!view.question_input_focused, "提问输入框应已失焦");
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let chat = view.chats.get(&session_id).expect("会话状态");
            assert_eq!(
                chat.questions.len(),
                1,
                "Composer 聚焦时 Esc 不应取消待答提问卡"
            );
            assert!(
                !view.sent_commands.iter().any(|command| matches!(
                    command,
                    EngineCmd::RespondQuestion { request_id, .. }
                        if request_id == &RpcId::Number(10)
                )),
                "Composer 聚焦时 Esc 不应下发提问答复"
            );
        });

        // 焦点回到提问输入框后，纯 Esc 才按提问卡语义取消。
        focus_question_input(cx);
        view.read_with(cx, |view, _| {
            assert!(view.question_input_focused, "提问输入框应获得焦点");
            assert!(!view.composer_focused);
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        let (pending, notices, command) = view.read_with(cx, |view, _| {
            let chat = view.chats.get(&session_id).expect("会话状态");
            let notices = chat
                .blocks
                .iter()
                .filter_map(|block| match block {
                    Block::Notice { text } => Some(text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            let command = view
                .sent_commands
                .iter()
                .rev()
                .find_map(|command| match command {
                    EngineCmd::RespondQuestion {
                        request_id,
                        action,
                        answers,
                        ..
                    } if request_id == &RpcId::Number(10) => Some((*action, answers.clone())),
                    _ => None,
                });
            (chat.questions.len(), notices, command)
        });
        assert_eq!(pending, 0, "Esc 应取消并移出提问卡");
        assert!(
            notices.iter().any(|text| text.contains("已取消提问")),
            "应记录取消摘要：{notices:?}"
        );
        let (action, answers) = command.expect("应下发取消答复");
        assert_eq!(action, melody_engine::types::QuestionAction::Cancel);
        assert!(answers.is_empty());
    }

    /// 建一个带真实内存库（`WorkbenchStore::open_in_memory`）的工作台视图：
    /// 不拉引擎子进程，但重命名 / 删除都真正落到仓储层。
    fn memory_store_view_with_titles<'a>(
        cx: &'a mut TestAppContext,
        workspace_root: &str,
        titles: &[&str],
    ) -> (
        Entity<WorkbenchView>,
        &'a mut VisualTestContext,
        Vec<String>,
        tempfile::TempDir,
    ) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, view_cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        view_cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let store = WorkbenchStore::open_in_memory().expect("内存库");
        let workspace = store
            .add_workspace(Path::new(workspace_root))
            .expect("工作区");
        let mut session_ids = Vec::with_capacity(titles.len());
        for title in titles {
            let session = store.create_session(&workspace.id).expect("会话");
            if *title != "新会话" {
                store.rename_session(&session.id, title).expect("写入标题");
            }
            session_ids.push(session.id);
        }
        view_cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.store = Some(store);
                view.reload(cx);
            });
        });
        (view, view_cx, session_ids, dir)
    }

    fn leak_selector(selector: String) -> &'static str {
        Box::leak(selector.into_boxed_str())
    }

    fn memory_store_view<'a>(
        cx: &'a mut TestAppContext,
        workspace_root: &str,
        title: &str,
    ) -> (
        Entity<WorkbenchView>,
        &'a mut VisualTestContext,
        String,
        tempfile::TempDir,
    ) {
        let (view, view_cx, mut ids, dir) =
            memory_store_view_with_titles(cx, workspace_root, &[title]);
        (view, view_cx, ids.remove(0), dir)
    }

    /// 行内重命名必须经 `WorkbenchStore::rename_session` 持久化，空白标题不覆盖。
    #[gpui_kit::test]
    fn session_rename_persists_in_store_and_ignores_blank(cx: &mut TestAppContext) {
        let (view, view_cx, session_id, _dir) =
            memory_store_view(cx, "/tmp/melody-m37-rename", "旧标题");
        view_cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.start_rename(&session_id, "旧标题", window, cx);
                view.rename_input.update(cx, |input, cx| {
                    input.set_value("修复登录崩溃", window, cx);
                });
                view.commit_rename(cx);
            });
        });
        assert_eq!(
            view.read_with(view_cx, |view, _| {
                view.session_by_id(&session_id)
                    .map(|session| session.title.clone())
            }),
            Some("修复登录崩溃".to_string()),
            "重命名后侧栏快照应更新"
        );
        assert_eq!(
            view.read_with(view_cx, |view, _| {
                view.store
                    .as_ref()
                    .and_then(|store| store.get_session(&session_id).ok().flatten())
                    .map(|session| session.title)
            }),
            Some("修复登录崩溃".to_string()),
            "重命名必须持久化到 WorkbenchStore"
        );

        // 空白标题等于取消：不能把已有标题清空。
        view_cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.start_rename(&session_id, "修复登录崩溃", window, cx);
                view.rename_input
                    .update(cx, |input, cx| input.set_value("   ", window, cx));
                view.commit_rename(cx);
            });
        });
        assert_eq!(
            view.read_with(view_cx, |view, _| {
                view.store
                    .as_ref()
                    .and_then(|store| store.get_session(&session_id).ok().flatten())
                    .map(|session| session.title)
            }),
            Some("修复登录崩溃".to_string()),
            "空白标题不得覆盖已有标题"
        );
    }

    /// 删除先隐藏行并出现撤销条；点「撤销」恢复会话且不删库。
    #[gpui_kit::test]
    fn delete_session_can_be_undone_before_window_expires(cx: &mut TestAppContext) {
        let (view, view_cx, session_id, _dir) =
            memory_store_view(cx, "/tmp/melody-m37-undo", "待删除会话");
        view_cx.update(|_, cx| {
            view.update(cx, |view, cx| view.delete_session(&session_id, cx));
        });
        assert!(
            view.read_with(view_cx, |view, _| view
                .pending_deletes
                .contains_key(&session_id)),
            "删除应先进入撤销窗口"
        );
        assert!(
            view.read_with(view_cx, |view, _| view
                .store
                .as_ref()
                .and_then(|store| store.get_session(&session_id).ok().flatten())
                .is_some()),
            "撤销窗口内会话应仍在库里"
        );

        view_cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let undo = view_cx
            .debug_bounds("wb-undo-delete-action")
            .expect("删除后应出现撤销按钮");
        view_cx.simulate_click(undo.center(), Modifiers::default());

        assert!(
            view.read_with(view_cx, |view, _| view.pending_deletes.is_empty()),
            "撤销后待删集合应清空"
        );
        assert!(
            view.read_with(view_cx, |view, _| view
                .returning_sessions
                .contains_key(&session_id)),
            "撤销恢复的会话应标记返回动画代次"
        );
        assert!(
            view.read_with(view_cx, |view, _| view
                .nodes
                .iter()
                .flat_map(|node| node.sessions.iter())
                .any(|session| session.id == session_id)),
            "撤销后侧栏应恢复该会话"
        );
        view_cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            view_cx.debug_bounds("wb-undo-delete").is_none(),
            "撤销后提示条应消失"
        );
        assert!(
            view.read_with(view_cx, |view, _| view
                .store
                .as_ref()
                .and_then(|store| store.get_session(&session_id).ok().flatten())
                .is_some()),
            "撤销后会话必须仍在库里"
        );
    }

    /// 撤销窗口到期后，定时器把会话真正删库并清掉提示条。
    #[gpui_kit::test]
    fn delete_session_persists_after_undo_window_expires(cx: &mut TestAppContext) {
        let (view, view_cx, session_id, _dir) =
            memory_store_view(cx, "/tmp/melody-m37-expire", "到期删除");
        view_cx.update(|_, cx| {
            view.update(cx, |view, cx| view.delete_session(&session_id, cx));
        });
        assert!(
            view.read_with(view_cx, |view, _| view
                .pending_deletes
                .contains_key(&session_id)),
            "删除应先进入撤销窗口"
        );

        view_cx
            .executor()
            .advance_clock(DELETE_UNDO_WINDOW + std::time::Duration::from_millis(50));
        view_cx.run_until_parked();

        assert!(
            view.read_with(view_cx, |view, _| view.pending_deletes.is_empty()),
            "窗口到期后待删集合应清空"
        );
        assert!(
            view.read_with(view_cx, |view, _| view
                .store
                .as_ref()
                .and_then(|store| store.get_session(&session_id).ok().flatten())
                .is_none()),
            "窗口到期后会话应真正删库"
        );
        assert!(
            view.read_with(view_cx, |view, _| !view
                .nodes
                .iter()
                .flat_map(|node| node.sessions.iter())
                .any(|session| session.id == session_id)),
            "到期后侧栏快照不再包含该会话"
        );
        view_cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            view_cx.debug_bounds("wb-undo-delete").is_none(),
            "到期后提示条应消失"
        );
    }

    /// 删除当前会话后：待删会话不得进入首页「继续会话」Pickup，也不可被选中。
    #[gpui_kit::test]
    fn delete_active_session_is_hidden_from_pickup_and_not_selectable(cx: &mut TestAppContext) {
        let (view, view_cx, ids, _dir) =
            memory_store_view_with_titles(cx, "/tmp/melody-m37-pickup", &["待删会话", "保留会话"]);
        let (doomed, kept) = (ids[0].clone(), ids[1].clone());
        let workspace_id = view.read_with(view_cx, |view, _| view.nodes[0].workspace.id.clone());
        view_cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.chats.entry(doomed.clone()).or_default().loaded = true;
                view.active_workspace = Some(workspace_id.clone());
                view.active_session = Some(doomed.clone());
                cx.notify();
            });
        });
        view_cx.update(|_, cx| {
            view.update(cx, |view, cx| view.delete_session(&doomed, cx));
        });
        assert!(view.read_with(view_cx, |view, _| view
            .pending_deletes
            .contains_key(&doomed)));

        // collect 过滤掉待删会话，其它会话仍在。
        let pickup = view.read_with(view_cx, |view, _| {
            home_pickup::collect(
                &view.nodes,
                view.active_session.as_deref(),
                &view.statuses,
                |id| view.pending_deletes.contains_key(id),
            )
        });
        assert!(
            pickup.iter().all(|entry| entry.session_id != doomed),
            "待删会话不得进入 Pickup"
        );
        assert!(
            pickup.iter().any(|entry| entry.session_id == kept),
            "未删除的会话仍应在 Pickup 里"
        );

        // 首页实际渲染：只剩保留会话一行。
        view_cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            view_cx.debug_bounds("wb-pickup").is_some(),
            "保留会话应渲染 Pickup"
        );
        assert!(
            view_cx.debug_bounds("wb-pickup-row-1").is_none(),
            "待删会话不得占 Pickup 行"
        );

        // 待删会话不可选中，活会话查询也不可见。
        let active_before = view.read_with(view_cx, |view, _| view.active_session.clone());
        view_cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.select_session(&workspace_id, &doomed, cx)
            });
        });
        assert_eq!(
            view.read_with(view_cx, |view, _| view.active_session.clone()),
            active_before,
            "select_session 不得切进待删会话"
        );
        assert!(
            view.read_with(view_cx, |view, _| view.session_by_id(&doomed).is_none()),
            "待删会话对活会话查询不可见"
        );
    }

    /// 连续删除共用一条撤销提示，点「撤销」一次恢复全部待删会话。
    #[gpui_kit::test]
    fn multi_delete_uses_one_undo_banner_and_restores_all(cx: &mut TestAppContext) {
        let (view, view_cx, ids, _dir) =
            memory_store_view_with_titles(cx, "/tmp/melody-m37-multi", &["会话甲", "会话乙"]);
        let (first, second) = (ids[0].clone(), ids[1].clone());
        view_cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.delete_session(&first, cx);
                view.delete_session(&second, cx);
            });
        });
        assert_eq!(
            view.read_with(view_cx, |view, _| view.pending_deletes.len()),
            2,
            "两条删除都应在撤销窗口内"
        );
        view_cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let undo = view_cx
            .debug_bounds("wb-undo-delete-action")
            .expect("多条删除共用一条撤销提示条");
        view_cx.simulate_click(undo.center(), Modifiers::default());
        assert!(
            view.read_with(view_cx, |view, _| view.pending_deletes.is_empty()),
            "点一次撤销应恢复全部待删会话"
        );
        for id in [first, second] {
            assert!(
                view.read_with(view_cx, |view, _| view
                    .nodes
                    .iter()
                    .flat_map(|node| node.sessions.iter())
                    .any(|session| session.id == id)),
                "撤销后侧栏应恢复 {id}"
            );
            assert!(
                view.read_with(view_cx, |view, _| view
                    .store
                    .as_ref()
                    .and_then(|store| store.get_session(&id).ok().flatten())
                    .is_some()),
                "撤销后库里应保留 {id}"
            );
        }
        view_cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            view_cx.debug_bounds("wb-undo-delete").is_none(),
            "撤销后提示条应消失"
        );
    }

    /// 置顶落库并在同工作区内排最前；侧栏渲染置顶标记，刷新后仍保持。
    #[gpui_kit::test]
    fn pin_persists_sorts_first_and_renders_marker(cx: &mut TestAppContext) {
        let (view, target, before_first, _dir) = {
            let (view, view_cx, ids, dir) =
                memory_store_view_with_titles(cx, "/tmp/melody-m59-pin", &["会话甲", "会话乙"]);
            let before_first =
                view.read_with(view_cx, |view, _| view.nodes[0].sessions[0].id.clone());
            let target = ids
                .iter()
                .find(|id| **id != before_first)
                .cloned()
                .expect("应有未置顶的目标会话");

            view_cx.update(|_, cx| {
                view.update(cx, |view, cx| view.toggle_session_pin(&target, cx));
            });
            assert!(
                view.read_with(view_cx, |view, _| view.pinned_sessions.contains(&target)),
                "置顶后快照应记录置顶 id"
            );
            assert_eq!(
                view.read_with(view_cx, |view, _| view.nodes[0].sessions[0].id.clone()),
                target,
                "置顶会话必须排在同工作区最前"
            );
            let activity = view.read_with(view_cx, |view, _| {
                view.store
                    .as_ref()
                    .and_then(|store| store.session_activity(&target).ok().flatten())
            });
            assert!(
                activity.and_then(|entry| entry.pinned_at).is_some(),
                "置顶必须持久化到数据库"
            );

            // 重读快照后仍保持置顶顺序。
            view_cx.update(|_, cx| {
                view.update(cx, |view, cx| view.reload(cx));
            });
            assert_eq!(
                view.read_with(view_cx, |view, _| view.nodes[0].sessions[0].id.clone()),
                target
            );
            (view, target, before_first, dir)
        };

        let (_sidebar, sidebar_cx) =
            cx.add_window_view(|_, cx| WorkbenchSidebar::new(view.clone(), cx));
        sidebar_cx.simulate_resize(size(px(240.0), px(720.0)));
        sidebar_cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            sidebar_cx
                .debug_bounds(leak_selector(format!("wb-session-pin-{target}")))
                .is_some(),
            "置顶行应渲染小标记"
        );

        // 取消置顶：持久化清除并恢复最近活动排序。
        sidebar_cx.update(|_, cx| {
            view.update(cx, |view, cx| view.toggle_session_pin(&target, cx));
        });
        let pinned = sidebar_cx.update(|_, cx| view.read(cx).pinned_sessions.contains(&target));
        assert!(!pinned, "取消置顶后快照应移除置顶 id");
        let activity = sidebar_cx.update(|_, cx| {
            view.read(cx)
                .store
                .as_ref()
                .and_then(|store| store.session_activity(&target).ok().flatten())
        });
        assert_eq!(activity.and_then(|entry| entry.pinned_at), None);
        let first = sidebar_cx.update(|_, cx| view.read(cx).nodes[0].sessions[0].id.clone());
        assert_eq!(first, before_first, "取消置顶后回到原来的最近活动排序");
    }

    /// 归档立即移出活动树并写库，出现归档撤销条；点「撤销」清回 NULL 并恢复会话。
    #[gpui_kit::test]
    fn archive_hides_row_and_undo_restores(cx: &mut TestAppContext) {
        let (view, view_cx, ids, _dir) = memory_store_view_with_titles(
            cx,
            "/tmp/melody-m59-archive-undo",
            &["要归档的会话", "保留会话"],
        );
        let archived = ids[0].clone();
        let workspace_id = view.read_with(view_cx, |view, _| view.nodes[0].workspace.id.clone());
        view_cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.chats.entry(archived.clone()).or_default().loaded = true;
                view.active_workspace = Some(workspace_id.clone());
                view.active_session = Some(archived.clone());
                view.archive_session(&archived, cx);
            });
        });

        assert!(view.read_with(view_cx, |view, _| view
            .pending_archives
            .contains_key(&archived)));
        assert_ne!(
            view.read_with(view_cx, |view, _| view.active_session.clone()),
            Some(archived.clone()),
            "归档当前会话后不能继续选中它"
        );
        let activity = view.read_with(view_cx, |view, _| {
            view.store
                .as_ref()
                .and_then(|store| store.session_activity(&archived).ok().flatten())
        });
        assert!(
            activity.and_then(|entry| entry.archived_at).is_some(),
            "归档应立即写入 archived_at"
        );
        assert!(
            view.read_with(view_cx, |view, _| view
                .nodes
                .iter()
                .flat_map(|node| node.sessions.iter())
                .all(|session| session.id != archived)),
            "归档会话必须从活动树移除"
        );
        assert!(
            view.read_with(view_cx, |view, _| view
                .archived_sessions
                .iter()
                .any(|entry| entry.session.id == archived)),
            "已归档列表应包含该会话"
        );

        // 归档会话不可选中。
        let active_before = view.read_with(view_cx, |view, _| view.active_session.clone());
        view_cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.select_session(&workspace_id, &archived, cx)
            });
        });
        assert_eq!(
            view.read_with(view_cx, |view, _| view.active_session.clone()),
            active_before,
            "归档会话不得被选中"
        );

        view_cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let undo = view_cx
            .debug_bounds("wb-undo-archive-action")
            .expect("归档后应出现撤销按钮");
        view_cx.simulate_click(undo.center(), Modifiers::default());

        assert!(
            view.read_with(view_cx, |view, _| view.pending_archives.is_empty()),
            "撤销后归档窗口应清空"
        );
        assert!(
            view.read_with(view_cx, |view, _| view
                .returning_sessions
                .contains_key(&archived)),
            "撤销恢复的会话应标记返回动画代次"
        );
        let activity = view.read_with(view_cx, |view, _| {
            view.store
                .as_ref()
                .and_then(|store| store.session_activity(&archived).ok().flatten())
        });
        assert_eq!(
            activity.and_then(|entry| entry.archived_at),
            None,
            "撤销恢复必须清空 archived_at"
        );
        assert!(
            view.read_with(view_cx, |view, _| view
                .nodes
                .iter()
                .flat_map(|node| node.sessions.iter())
                .any(|session| session.id == archived)),
            "撤销后会话应回到活动树"
        );
        assert!(view.read_with(view_cx, |view, _| view.archived_sessions.is_empty()));
        view_cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            view_cx.debug_bounds("wb-undo-archive").is_none(),
            "撤销后归档提示条应消失"
        );
    }

    /// 归档撤销窗口到期：只收起提示条，归档状态保留在库里与已归档列表。
    #[gpui_kit::test]
    fn archive_expiry_keeps_session_archived(cx: &mut TestAppContext) {
        let (view, view_cx, session_id, _dir) =
            memory_store_view(cx, "/tmp/melody-m59-archive-expire", "到期归档");
        view_cx.update(|_, cx| {
            view.update(cx, |view, cx| view.archive_session(&session_id, cx));
        });
        assert!(view.read_with(view_cx, |view, _| view
            .pending_archives
            .contains_key(&session_id)));

        view_cx
            .executor()
            .advance_clock(ARCHIVE_UNDO_WINDOW + std::time::Duration::from_millis(50));
        view_cx.run_until_parked();

        assert!(
            view.read_with(view_cx, |view, _| view.pending_archives.is_empty()),
            "窗口到期后归档提示应清空"
        );
        let activity = view.read_with(view_cx, |view, _| {
            view.store
                .as_ref()
                .and_then(|store| store.session_activity(&session_id).ok().flatten())
        });
        assert!(
            activity.and_then(|entry| entry.archived_at).is_some(),
            "窗口到期必须保留归档状态"
        );
        assert!(view.read_with(view_cx, |view, _| view
            .archived_sessions
            .iter()
            .any(|entry| entry.session.id == session_id)));
        assert!(
            view.read_with(view_cx, |view, _| view
                .nodes
                .iter()
                .flat_map(|node| node.sessions.iter())
                .all(|session| session.id != session_id)),
            "到期后会话仍在活动树之外"
        );
        view_cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            view_cx.debug_bounds("wb-undo-archive").is_none(),
            "到期后归档提示条应消失"
        );
    }

    /// 侧栏「已归档」区默认收起、显示真实数量；展开后归档行不可选中，「恢复」带
    /// 会话回到活动树并清空归档时间戳。
    #[gpui_kit::test]
    fn archived_section_lists_and_restores_sessions(cx: &mut TestAppContext) {
        let (view, archived, kept, _dir) = {
            let (view, view_cx, ids, dir) = memory_store_view_with_titles(
                cx,
                "/tmp/melody-m59-archived-list",
                &["已归档会话", "活动会话"],
            );
            let archived = ids[0].clone();
            let kept = ids[1].clone();
            view_cx.update(|_, cx| {
                view.update(cx, |view, cx| {
                    view.archive_session(&archived, cx);
                    view.dismiss_all_archives(cx);
                });
            });
            assert_eq!(
                view.read_with(view_cx, |view, _| view.archived_sessions.len()),
                1
            );
            (view, archived, kept, dir)
        };

        let (_sidebar, sidebar_cx) =
            cx.add_window_view(|_, cx| WorkbenchSidebar::new(view.clone(), cx));
        sidebar_cx.simulate_resize(size(px(240.0), px(720.0)));
        sidebar_cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            sidebar_cx.debug_bounds("wb-archived-section").is_some(),
            "侧栏应渲染已归档入口"
        );
        assert!(
            sidebar_cx.debug_bounds("wb-archived-count").is_some(),
            "已归档入口应显示真实数量"
        );
        assert!(
            sidebar_cx.debug_bounds("wb-archived-body").is_none(),
            "已归档区默认收起"
        );

        let toggle = sidebar_cx
            .debug_bounds("wb-archived-toggle")
            .expect("已归档折叠按钮");
        sidebar_cx.simulate_click(toggle.center(), Modifiers::default());
        sidebar_cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            sidebar_cx.debug_bounds("wb-archived-body").is_some(),
            "展开后应显示已归档列表"
        );
        let row = sidebar_cx
            .debug_bounds(leak_selector(format!("wb-archived-row-{archived}")))
            .expect("已归档行应渲染");
        let restore = sidebar_cx
            .debug_bounds(leak_selector(format!("wb-archived-restore-{archived}")))
            .expect("已归档行应有恢复按钮");

        // 点已归档行本身不可选中会话。
        let active_before = sidebar_cx.update(|_, cx| view.read(cx).active_session.clone());
        sidebar_cx.simulate_click(
            point(row.left() + px(24.), row.center().y),
            Modifiers::default(),
        );
        let active_after = sidebar_cx.update(|_, cx| view.read(cx).active_session.clone());
        assert_eq!(active_after, active_before, "已归档行不可选中");

        sidebar_cx.simulate_click(restore.center(), Modifiers::default());
        let archived_empty = sidebar_cx.update(|_, cx| view.read(cx).archived_sessions.is_empty());
        assert!(archived_empty, "恢复后已归档列表应清空");
        let in_active_tree = sidebar_cx.update(|_, cx| {
            view.read(cx)
                .nodes
                .iter()
                .flat_map(|node| node.sessions.iter())
                .any(|session| session.id == archived)
        });
        assert!(in_active_tree, "恢复后会话应回到活动树");
        let kept_still_active = sidebar_cx.update(|_, cx| {
            view.read(cx)
                .nodes
                .iter()
                .flat_map(|node| node.sessions.iter())
                .any(|session| session.id == kept)
        });
        assert!(kept_still_active, "其他活动会话不受影响");
        let activity = sidebar_cx.update(|_, cx| {
            view.read(cx)
                .store
                .as_ref()
                .and_then(|store| store.session_activity(&archived).ok().flatten())
        });
        assert_eq!(
            activity.and_then(|entry| entry.archived_at),
            None,
            "恢复必须清空 archived_at"
        );
        sidebar_cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            sidebar_cx.debug_bounds("wb-archived-body").is_some(),
            "恢复后已归档区保持展开并显示空态"
        );
        assert!(
            sidebar_cx
                .debug_bounds(leak_selector(format!("wb-archived-row-{archived}")))
                .is_none(),
            "恢复后归档行应从已归档列表消失"
        );
    }

    /// 按会话行省略号只应打开菜单，不得通过冒泡触发选中会话。
    #[gpui_kit::test]
    fn ellipsis_press_does_not_select_session(cx: &mut TestAppContext) {
        let (view, session_id, active_before, _dir) = {
            let (view, view_cx, session_id, dir) =
                memory_store_view(cx, "/tmp/melody-m37-ellipsis", "菜单会话");
            let active_before = view.read_with(view_cx, |view, _| view.active_session.clone());
            (view, session_id, active_before, dir)
        };
        let (_sidebar, sidebar_cx) =
            cx.add_window_view(|_, cx| WorkbenchSidebar::new(view.clone(), cx));
        sidebar_cx.simulate_resize(size(px(240.0), px(720.0)));
        sidebar_cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let more = sidebar_cx
            .debug_bounds("wb-session-more")
            .expect("会话行省略号应渲染");
        sidebar_cx.simulate_mouse_down(more.center(), MouseButton::Left, Modifiers::default());
        let active_after = sidebar_cx.update(|_, cx| view.read(cx).active_session.clone());
        assert_eq!(active_after, active_before, "按省略号不得冒泡触发选中会话");
        assert_ne!(active_after.as_deref(), Some(session_id.as_str()));
    }

    /// 删除运行中的会话再撤销：运行态归零、旧流式/审批态丢弃，后续发送直接派发。
    #[gpui_kit::test]
    fn undo_delete_of_running_session_resets_runtime_state(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let session_id = view.update(cx, |view, cx| {
            view.reload(cx);
            // 不存在的 Agent：引擎侧不会真的拉起子进程。
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("queue-test-agent".to_string())
            });
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("草稿会话已是当前会话")
        });

        // 第一条消息：草稿落库并进入 Running。
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.home_composer.update(cx, |state, cx| {
                    state.set_value("第一条".to_string(), window, cx);
                });
                view.send_prompt(window, cx);
            });
        });
        assert_eq!(
            view.read_with(cx, |view, _| view.statuses.get(&session_id).copied()),
            Some(SessionStatus::Running)
        );
        assert!(
            view.read_with(cx, |view, _| view
                .nodes
                .iter()
                .flat_map(|node| node.sessions.iter())
                .any(|session| session.id == session_id)),
            "发送后会话应已落库进侧栏树"
        );

        // 删除运行中的会话 → 撤销。
        view.update(cx, |view, cx| view.delete_session(&session_id, cx));
        assert!(view.read_with(cx, |view, _| view.pending_deletes.contains_key(&session_id)));
        view.update(cx, |view, cx| view.undo_all_deletes(cx));
        assert_eq!(
            view.read_with(cx, |view, _| view.statuses.get(&session_id).copied()),
            Some(SessionStatus::Idle),
            "撤销后运行态必须归零，不能永远停在 Running"
        );
        assert!(
            view.read_with(cx, |view, _| !view.chats.contains_key(&session_id)),
            "旧的流式 / 审批态应丢弃，待选中时重载历史"
        );
        assert!(
            view.read_with(cx, |view, _| !view.history_requested.contains(&session_id)),
            "历史加载标记应清掉，下次选中重新请求"
        );

        // 选中恢复的会话再发送：应直接派发，而不是因陈旧 Running 入队。
        view.update(cx, |view, cx| {
            view.select_session(&workspace.id, &session_id, cx)
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.composer.update(cx, |state, cx| {
                    state.set_value("第二条".to_string(), window, cx);
                });
                view.send_prompt(window, cx);
            });
        });
        assert_eq!(
            view.read_with(cx, |view, _| {
                view.queued
                    .get(&session_id)
                    .map(|queue| queue.len())
                    .unwrap_or(0)
            }),
            0,
            "撤销后发送不得被陈旧 Running 状态卡进队列"
        );
        assert_eq!(
            view.read_with(cx, |view, _| view.statuses.get(&session_id).copied()),
            Some(SessionStatus::Running),
            "发送应直接进入新一轮 Running"
        );
    }

    /// 右栏新增的产物 / 看板 / 终端分页：真实扫描、快速切换会话、终端列表与展开抽屉。
    #[gpui_kit::test]
    fn context_panel_artifacts_board_and_terminal_tabs_work(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let root = dir.path().join("ws");
        std::fs::create_dir_all(root.join("src")).expect("工作区目录");
        std::fs::write(root.join("README.md"), "hello").expect("写 README");
        std::fs::write(root.join("src/main.rs"), "fn main() {}").expect("写 main");
        let workspace = Workspace::new("ws", root.to_string_lossy().to_string());
        let workspace_id = workspace.id.clone();
        let mut current = Session::new(&workspace_id, "workbench", "当前会话");
        current.updated_at = 200;
        let current_id = current.id.clone();
        let mut other = Session::new(&workspace_id, "workbench", "另一个会话");
        other.updated_at = 100;
        let other_id = other.id.clone();
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![current, other],
            }];
            view.active_workspace = Some(workspace_id.clone());
            view.active_session = Some(current_id.clone());
            view.open_context_tab(ContextTab::Files, cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        // 1) 「产物」页：点分页切过去，等真实扫描结果渲成文件行，点击在「代码」页打开。
        let artifacts_tab = cx
            .debug_bounds("wb-context-tab-artifacts")
            .expect("应渲染产物分页");
        cx.simulate_click(artifacts_tab.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            view.read_with(cx, |view, _| view.context_panel.tab
                == ContextTab::Artifacts),
            "点击产物分页应切换当前分页"
        );
        let mut scanned = false;
        for _ in 0..100 {
            cx.run_until_parked();
            if view.read_with(cx, |view, _| {
                !view.context_panel.artifacts_loading && !view.context_panel.artifacts.is_empty()
            }) {
                scanned = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(scanned, "产物页应完成真实工作区扫描");
        assert_eq!(
            view.read_with(cx, |view, _| view.context_panel.artifacts.len()),
            2
        );
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let artifact = cx
            .debug_bounds("wb-context-artifact-0")
            .expect("应渲染产物文件行");
        cx.simulate_click(artifact.center(), Modifiers::default());
        cx.run_until_parked();
        assert!(
            view.read_with(cx, |view, _| view.context_panel.tab == ContextTab::Code),
            "点击产物应在代码页打开文件"
        );

        // 2) 「看板」页：列出会话与实时状态，点击快速切换当前会话。
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let board_tab = cx
            .debug_bounds("wb-context-tab-board")
            .expect("应渲染看板分页");
        cx.simulate_click(board_tab.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(view.read_with(cx, |view, _| view.context_panel.tab == ContextTab::Board));
        let other_row = cx
            .debug_bounds("wb-context-board-row-1")
            .expect("看板应列出其他会话");
        cx.simulate_click(other_row.center(), Modifiers::default());
        cx.run_until_parked();
        assert_eq!(
            view.read_with(cx, |view, _| view.active_session.clone()),
            Some(other_id.clone()),
            "点击看板行应快速切换会话"
        );
        assert_eq!(
            view.read_with(cx, |view, _| view.active_workspace.clone()),
            Some(workspace_id.clone())
        );

        // 3) 「终端」页：列出已有终端，点击行切换激活终端并展开底部抽屉。
        view.update(cx, |view, cx| {
            for (id, title) in [(1usize, "终端 1"), (2, "终端 2")] {
                view.terminals.push(TerminalTab {
                    id,
                    title: title.to_string(),
                    pane: Rc::new(RefCell::new(TerminalPane::new(80, 24))),
                    pty: Rc::new(RefCell::new(None)),
                    focus: cx.focus_handle(),
                    selection: Rc::new(RefCell::new(None)),
                    resize_request: Rc::new(RefCell::new(None)),
                });
            }
            view.active_terminal = 0;
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let terminal_tab = cx
            .debug_bounds("wb-context-tab-terminal")
            .expect("应渲染终端分页");
        cx.simulate_click(terminal_tab.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(view.read_with(cx, |view, _| view.context_panel.tab == ContextTab::Terminal));
        assert!(
            cx.debug_bounds("wb-context-terminal-new").is_some(),
            "终端页应有新建终端入口"
        );
        let second = cx
            .debug_bounds("wb-context-terminal-row-1")
            .expect("终端页应列出已有终端");
        cx.simulate_click(second.center(), Modifiers::default());
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |view, _| view.active_terminal), 1);
        assert!(
            view.read_with(cx, |view, cx| {
                view.app_state.read(cx).workbench().terminal_open
            }),
            "点击终端行应展开底部终端抽屉"
        );
    }

    /// 删除拥有活动工作流的会话：runner 必须取消，不再卡住后续工作流启动。
    #[gpui_kit::test]
    fn deleting_session_cancels_owned_workflow_runner(cx: &mut TestAppContext) {
        use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let session_id = view.update(cx, |view, cx| {
            view.reload(cx);
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("workflow-test-agent".to_string())
            });
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("草稿会话已是当前会话")
        });
        let workflow = WorkflowDefinition {
            id: "delete-flow".to_string(),
            name: "删除取消".to_string(),
            description: "验证删除会话取消工作流".to_string(),
            steps: vec![WorkflowStepConfig {
                id: "a".to_string(),
                name: "第一步".to_string(),
                prompt: "执行 a".to_string(),
                agent_preset: None,
                approval_gate: true,
                parallel_group: None,
            }],
        };
        assert!(
            view.update(cx, |view, cx| view.start_workflow_run(
                &workflow,
                &session_id,
                cx
            )),
            "工作流应能启动"
        );
        assert!(view
            .read_with(cx, |view, _| view.workflow_run.as_ref().is_some_and(
                |run| run.is_active() && run.session_id() == session_id
            )));

        // 删除拥有该工作流的会话：CloseSession 不补发 TurnFinished/Status，
        // runner 不能停在 Running/AwaitingApproval。
        view.update(cx, |view, cx| view.delete_session(&session_id, cx));
        assert!(
            view.read_with(cx, |view, _| view
                .workflow_run
                .as_ref()
                .is_none_or(|run| !run.is_active())),
            "删除会话必须取消其活动工作流"
        );

        // 撤销恢复后，新工作流应能重新启动（不会被陈旧 is_active 挡住）。
        view.update(cx, |view, cx| view.undo_all_deletes(cx));
        assert!(
            view.update(cx, |view, cx| view.start_workflow_run(
                &workflow,
                &session_id,
                cx
            )),
            "撤销后应能再次启动工作流"
        );
    }

    #[gpui_kit::test]
    fn cmd_f_opens_find_bar_and_steps_matches_without_motion(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let mut config = AppConfig::default();
        config.appearance.reduce_motion = true;
        let app_state =
            cx.update(|cx| cx.new(|_| AppState::new(blocked_config_store(dir.path()), config)));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("find-workspace");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = Workspace::new("find", workspace_root.to_string_lossy().to_string());
        let session = Session::new(&workspace.id, "workbench", "查找测试");
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        let mut chat = ChatState::new();
        chat.blocks.push(Block::User {
            text: "Apple pie".to_string(),
            message_id: None,
        });
        chat.blocks.push(Block::Assistant(AssistantBlock {
            text: "Another apple here".to_string(),
            thinking: String::new(),
            thinking_open: false,
            streaming: false,
            usage: None,
            duration_ms: 0,
            message_id: None,
        }));
        chat.loaded = true;
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![session],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.chats.insert(session_id.clone(), chat);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        cx.simulate_keystrokes("secondary-f");
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            view.read_with(cx, |view, _| view.find_open),
            "Cmd/Ctrl+F 应打开查找条"
        );
        assert!(
            cx.debug_bounds("wb-find-bar").is_some(),
            "查找条应显示在 Composer 上方"
        );

        cx.simulate_input("apple");
        cx.run_until_parked();
        let state = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let view = view.read(cx);
                (
                    view.find_results.total(),
                    view.find_cursor,
                    view.find_results.query.clone(),
                )
            })
        };
        assert_eq!(state(cx), (2, Some(0), "apple".to_string()));
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("wb-find-marker-1").is_some(),
            "命中的助手块应保留 Markdown 并显示查找标记"
        );
        assert!(
            cx.debug_bounds("wb-find-marker-0").is_none(),
            "用户块用行内高亮，不显示助手块标记"
        );
        // Enter 前进到第二个命中，再 Enter 回绕到第一个。
        cx.simulate_keystrokes("enter");
        assert_eq!(state(cx).1, Some(1));
        cx.simulate_keystrokes("enter");
        assert_eq!(state(cx).1, Some(0));
        // Shift+Enter 反向回绕，Cmd/Ctrl+G 双向步进。
        cx.simulate_keystrokes("shift-enter");
        assert_eq!(state(cx).1, Some(1));
        cx.simulate_keystrokes("secondary-g");
        assert_eq!(state(cx).1, Some(0));
        cx.simulate_keystrokes("secondary-shift-g");
        assert_eq!(state(cx).1, Some(1));

        // Esc 关闭并清空查询与命中；reduce_motion 下立即卸载。
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(!view.read_with(cx, |view, _| view.find_open));
        assert_eq!(state(cx), (0, None, String::new()));
        assert!(
            cx.debug_bounds("wb-find-bar").is_none(),
            "关闭后查找条应卸载"
        );
        assert!(
            cx.debug_bounds("wb-find-marker-1").is_none(),
            "关闭后助手块查找标记一并移除"
        );
    }

    /// 构造一个静态会话（blocked store，不碰数据库与引擎），供交互 UI 测试使用。
    fn static_session_view<'a>(
        cx: &'a mut TestAppContext,
        dir: &tempfile::TempDir,
        title: &str,
        chat: ChatState,
    ) -> (Entity<WorkbenchView>, &'a mut VisualTestContext, String) {
        cx.update(gpui_kit::init);
        let mut config = AppConfig::default();
        config.appearance.reduce_motion = true;
        let app_state =
            cx.update(|cx| cx.new(|_| AppState::new(blocked_config_store(dir.path()), config)));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));
        let workspace_root = dir.path().join("interaction-workspace");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = Workspace::new("interaction", workspace_root.to_string_lossy().to_string());
        let session = Session::new(&workspace.id, "workbench", title);
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![session],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.chats.insert(session_id.clone(), chat);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        (view, cx, session_id)
    }

    /// 点开顶栏「会话操作」溢出菜单并重绘一帧，供测试断言收进菜单的动作。
    fn open_session_menu(cx: &mut VisualTestContext) {
        let menu = cx
            .debug_bounds("wb-header-session-menu")
            .expect("顶栏应有会话操作菜单按钮");
        cx.simulate_click(menu.center(), Modifiers::default());
        cx.run_until_parked();
        for _ in 0..2 {
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        }
    }

    #[gpui_kit::test]
    fn jump_to_latest_floats_when_scrolled_away_and_returns_to_bottom(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("临时目录");
        let mut chat = ChatState::new();
        for index in 0..40 {
            chat.blocks.push(Block::User {
                text: format!("第 {index} 条消息"),
                message_id: None,
            });
        }
        chat.loaded = true;
        let (view, cx, session_id) = static_session_view(cx, &dir, "跳转测试", chat);
        let transcript = cx.debug_bounds("wb-transcript").expect("wb-transcript");
        assert!(
            cx.debug_bounds("wb-jump-latest").is_none(),
            "贴底时不显示跳到最新"
        );

        cx.simulate_event(ScrollEvent {
            position: point(transcript.center().x, transcript.center().y),
            delta: ScrollDelta::Pixels(point(px(0.0), px(240.0))),
            modifiers: Default::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let jump = cx
            .debug_bounds("wb-jump-latest")
            .expect("滚离底部后应显示跳到最新按钮");
        assert!(
            !view.read_with(cx, |view, _| view.chats[&session_id].stick),
            "向上滚动应暂停贴底"
        );

        view.update(cx, |view, cx| {
            view.chats
                .get_mut(&session_id)
                .expect("会话")
                .delta(false, "滚走后的新消息");
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            view.read_with(cx, |view, _| view.chats[&session_id].unseen),
            "滚离底部时新内容应标记新消息"
        );
        assert!(
            cx.debug_bounds("wb-jump-latest").is_some(),
            "新消息到达后按钮仍在"
        );

        cx.simulate_click(jump.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let (offset, max) = scroll_state(cx, &view, &session_id);
        assert!(
            max > px(0.0) && (max + offset).abs() <= px(4.0),
            "点击跳到最新后应回到底部：offset {offset} / max {max}"
        );
        view.read_with(cx, |view, _| {
            let chat = &view.chats[&session_id];
            assert!(chat.stick, "点击后恢复贴底");
            assert!(!chat.unseen, "点击后清掉新消息指示");
        });
    }

    #[gpui_kit::test]
    fn selection_quote_pill_adds_chip_and_esc_removes_it(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("临时目录");
        let mut chat = ChatState::new();
        chat.blocks.push(Block::Assistant(AssistantBlock {
            text: "这是助手回复里的真实原文".to_string(),
            thinking: String::new(),
            thinking_open: false,
            streaming: false,
            usage: None,
            duration_ms: 0,
            message_id: None,
        }));
        chat.loaded = true;
        let (view, cx, session_id) = static_session_view(cx, &dir, "引用测试", chat);

        view.update(cx, |view, cx| {
            view.set_pending_quote_selection(
                &session_id,
                QuoteRole::Assistant,
                "  这是助手回复里的真实原文  ",
            );
            cx.notify();
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.debug_bounds("wb-quote-selection")
            .expect("选中消息文本后应出现待引用条");
        let apply = cx
            .debug_bounds("wb-quote-selection-apply")
            .expect("待引用条应有引用按钮");
        cx.simulate_click(apply.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let chip = view
            .read_with(cx, |view, _| view.composer_quote.clone())
            .expect("点击引用后应生成芯片");
        assert_eq!(chip.0, session_id);
        assert_eq!(chip.1.text(), "这是助手回复里的真实原文");
        assert!(
            cx.debug_bounds("wb-quote-selection").is_none(),
            "引用后待引用条应收起"
        );
        assert!(
            cx.debug_bounds("wb-composer-quote").is_some(),
            "Composer 输入框上方应显示可移除的引用芯片"
        );
        let composer_focus = view.read_with(cx, |view, cx| {
            view.composer_state(cx).read(cx).focus_handle(cx)
        });
        assert_eq!(
            cx.update(|window, cx| window.focused(cx)),
            Some(composer_focus),
            "引用后焦点应回到 Composer 输入框"
        );

        // 真实按键派发（不是直接调 handle_composer_key）：焦点在输入框时 Esc 清芯片。
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            view.read_with(cx, |view, _| view.composer_quote.is_none()),
            "真实 Esc 应清除引用芯片"
        );
        assert!(cx.debug_bounds("wb-composer-quote").is_none());

        // 芯片上的 × 同样能移除芯片并把焦点还给输入框。
        view.update(cx, |view, cx| {
            view.composer_quote = Some((
                session_id.clone(),
                super::selection_quote::QuoteChip::new("助手原话", QuoteRole::Assistant)
                    .expect("芯片"),
            ));
            cx.notify();
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let remove = cx
            .debug_bounds("wb-composer-quote-remove")
            .expect("引用芯片应带移除按钮");
        cx.simulate_click(remove.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(view.read_with(cx, |view, _| view.composer_quote.is_none()));
        assert!(cx.debug_bounds("wb-composer-quote").is_none());
    }

    #[gpui_kit::test]
    fn find_escape_keeps_quote_chip_open(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("临时目录");
        let mut chat = ChatState::new();
        chat.blocks.push(Block::Assistant(AssistantBlock {
            text: "Apple pie 与被引用的原文".to_string(),
            thinking: String::new(),
            thinking_open: false,
            streaming: false,
            usage: None,
            duration_ms: 0,
            message_id: None,
        }));
        chat.loaded = true;
        let (view, cx, session_id) = static_session_view(cx, &dir, "查找与引用", chat);
        view.update(cx, |view, cx| {
            view.composer_quote = Some((
                session_id.clone(),
                super::selection_quote::QuoteChip::new("被引用的原文", QuoteRole::Assistant)
                    .expect("芯片"),
            ));
            cx.notify();
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(cx.debug_bounds("wb-composer-quote").is_some());

        // 打开查找条后按一次 Esc：只关闭查找条，引用芯片保留。
        cx.simulate_keystrokes("secondary-f");
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            view.read_with(cx, |view, _| view.find_open),
            "Cmd/Ctrl+F 应打开查找条"
        );
        assert!(cx.debug_bounds("wb-find-bar").is_some());
        assert!(view.read_with(cx, |view, _| view.composer_quote.is_some()));

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            !view.read_with(cx, |view, _| view.find_open),
            "一次 Esc 应关闭查找条"
        );
        assert!(cx.debug_bounds("wb-find-bar").is_none());
        assert!(
            view.read_with(cx, |view, _| view.composer_quote.is_some()),
            "关闭查找条不应顺带清掉引用芯片"
        );
        assert!(cx.debug_bounds("wb-composer-quote").is_some());

        // 再按一次 Esc 才清掉引用芯片。
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(view.read_with(cx, |view, _| view.composer_quote.is_none()));
    }

    #[gpui_kit::test]
    fn rendered_selection_quotes_from_anchor_and_focuses_composer(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let mut config = AppConfig::default();
        config.appearance.reduce_motion = true;
        let app_state =
            cx.update(|cx| cx.new(|_| AppState::new(blocked_config_store(dir.path()), config)));
        let slot: Rc<RefCell<Option<Entity<WorkbenchView>>>> = Rc::new(RefCell::new(None));
        let build_slot = slot.clone();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|cx| WorkbenchView::new(app_state, None, window, cx));
            *build_slot.borrow_mut() = Some(view.clone());
            Root::new(view, window, cx)
        });
        let view = slot.borrow().clone().expect("工作台实体已创建");
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("selection-workspace");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = Workspace::new("selection", workspace_root.to_string_lossy().to_string());
        let session = Session::new(&workspace.id, "workbench", "选区测试");
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        let mut chat = ChatState::new();
        chat.blocks.push(Block::Assistant(AssistantBlock {
            text: "这是一段可以被鼠标拖选的助手回复正文，用来验证真实选区引用。".to_string(),
            thinking: String::new(),
            thinking_open: false,
            streaming: false,
            usage: None,
            duration_ms: 0,
            message_id: None,
        }));
        chat.loaded = true;
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![session],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.chats.insert(session_id.clone(), chat);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        let block = cx.debug_bounds("wb-assistant-block-0").expect("助手消息块");
        let start = point(block.left() + px(8.), block.top() + px(10.));
        let inside_end = point(block.left() + px(260.), block.top() + px(10.));
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(inside_end, Some(MouseButton::Left), Modifiers::default());
        cx.simulate_mouse_up(inside_end, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let pending = view
            .read_with(cx, |view, _| {
                view.pending_quote_selection
                    .as_ref()
                    .map(|pending| (pending.role, pending.text.clone()))
            })
            .expect("真实拖选后应出现待引用选区");
        assert_eq!(pending.0, QuoteRole::Assistant, "起点在助手消息块");
        assert!(
            pending.1.chars().count() > 2,
            "应读取真实渲染选区文本：{:?}",
            pending.1
        );

        let composer_focus = view.read_with(cx, |view, cx| {
            view.composer_state(cx).read(cx).focus_handle(cx)
        });
        let text_focus = cx.update(|window, cx| window.focused(cx));
        assert_ne!(
            text_focus,
            Some(composer_focus.clone()),
            "选中消息文本后焦点应在消息 TextView 上"
        );
        let apply = cx
            .debug_bounds("wb-quote-selection-apply")
            .expect("待引用条应有引用按钮");
        cx.simulate_click(apply.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert_eq!(
            cx.update(|window, cx| window.focused(cx)),
            Some(composer_focus.clone()),
            "点引用后焦点应回到 Composer 输入框"
        );
        assert!(view.read_with(cx, |view, _| view.composer_quote.is_some()));

        // 焦点在消息 TextView 上时，真实 Esc 也要清掉引用芯片（根捕获兜底）。
        view.update(cx, |view, cx| {
            view.composer_quote = Some((
                session_id.clone(),
                super::selection_quote::QuoteChip::new("助手原话", QuoteRole::Assistant)
                    .expect("芯片"),
            ));
            cx.notify();
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.simulate_click(start, Modifiers::default());
        cx.run_until_parked();
        assert_ne!(
            cx.update(|window, cx| window.focused(cx)),
            Some(composer_focus),
            "单击消息文本后焦点应在消息 TextView 上"
        );
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            view.read_with(cx, |view, _| view.composer_quote.is_none()),
            "焦点在消息 TextView 上时 Esc 也应清除引用芯片"
        );

        // 从消息文本拖到消息块外的对话流空白处松手：仍应生成待引用条且角色取自起点。
        let gap_end = point(start.x + px(140.), block.bottom() + px(30.));
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(gap_end, Some(MouseButton::Left), Modifiers::default());
        cx.simulate_mouse_up(gap_end, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let pending = view
            .read_with(cx, |view, _| {
                view.pending_quote_selection
                    .as_ref()
                    .map(|pending| (pending.role, pending.text.clone()))
            })
            .expect("在消息块外松手也应保留待引用条");
        assert_eq!(pending.0, QuoteRole::Assistant, "角色取锚点所在的助手块");
        assert!(!pending.1.is_empty());
    }

    #[gpui_kit::test]
    fn sending_with_quote_chip_injects_context_and_clears_chip(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("quote-send");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = view.update(cx, |view, _| {
            view.store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区")
        });
        let session_id = view.update(cx, |view, cx| {
            view.reload(cx);
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("quote-test-agent".to_string())
            });
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("草稿会话已是当前会话")
        });

        // 第一条让会话进入 Running；第二条走排队路径，验证真实引用上下文随消息发送。
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.home_composer.update(cx, |state, cx| {
                    state.set_value("第一条".to_string(), window, cx);
                });
                view.send_prompt(window, cx);
            });
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.composer_quote = Some((
                    session_id.clone(),
                    super::selection_quote::QuoteChip::new("助手原话", QuoteRole::Assistant)
                        .expect("芯片"),
                ));
                view.composer.update(cx, |state, cx| {
                    state.set_value("请解释这段".to_string(), window, cx);
                });
                view.send_prompt(window, cx);
            });
        });
        let (queued, chip) = view.read_with(cx, |view, _| {
            (
                view.queued
                    .get(&session_id)
                    .and_then(|queue| queue.front())
                    .map(|prompt| prompt.text.clone()),
                view.composer_quote.clone(),
            )
        });
        let queued = queued.expect("引用消息应入队");
        assert!(
            queued.contains("> 引用自助手消息："),
            "应带来源标注：{queued}"
        );
        assert!(queued.contains("> 助手原话"));
        assert!(queued.ends_with("\n\n请解释这段"));
        assert!(chip.is_none(), "发送成功后应清空引用芯片");
    }

    #[gpui_kit::test]
    fn link_click_opens_confirm_dialog_and_esc_cancels(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("临时目录");
        let mut chat = ChatState::new();
        chat.blocks.push(Block::Assistant(AssistantBlock {
            text: "参考 [示例](https://example.com/path)".to_string(),
            thinking: String::new(),
            thinking_open: false,
            streaming: false,
            usage: None,
            duration_ms: 0,
            message_id: None,
        }));
        chat.loaded = true;
        let (view, cx, session_id) = static_session_view(cx, &dir, "链接测试", chat);

        let long_url = format!("https://example.com/{}", "a".repeat(120));
        view.update(cx, |view, cx| {
            view.link_clicks
                .lock()
                .expect("链接队列")
                .push((session_id.clone(), long_url.clone()));
            cx.notify();
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.debug_bounds("wb-link-confirm")
            .expect("点击链接后应弹出确认框");
        cx.debug_bounds("wb-link-confirm-open")
            .expect("http(s) 链接应提供打开按钮");
        cx.debug_bounds("wb-link-confirm-copy")
            .expect("确认框应提供复制链接");
        assert!(view.read_with(cx, |view, _| {
            view.link_confirm
                .as_ref()
                .is_some_and(|state| state.url() == Some(long_url.as_str()) && state.is_truncated())
        }));

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            view.read_with(cx, |view, _| view.link_confirm.is_none()),
            "Esc 应关闭确认框"
        );
        assert!(cx.debug_bounds("wb-link-confirm").is_none());

        view.update(cx, |view, cx| {
            view.link_clicks
                .lock()
                .expect("链接队列")
                .push((session_id.clone(), "javascript:alert(1)".to_string()));
            cx.notify();
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.debug_bounds("wb-link-confirm")
            .expect("不支持的协议也给出说明");
        assert!(
            cx.debug_bounds("wb-link-confirm-open").is_none(),
            "不支持的协议不提供打开按钮"
        );
    }

    /// 会话大纲：真实条目（用户首行 + 助手标题）、折叠与点击跳转；无消息时如实隐藏。
    #[gpui_kit::test]
    fn session_outline_lists_prompts_and_headings_collapses_and_jumps(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("临时目录");
        let mut chat = ChatState::new();
        for index in 0..15 {
            chat.blocks.push(Block::User {
                text: format!("用户提示 {index}\n第二行不进标题"),
                message_id: None,
            });
            chat.blocks.push(Block::Assistant(AssistantBlock {
                text: format!(
                    "## 小节 {index}\n{}",
                    "这是一段用来撑高对话流的说明文字。".repeat(3)
                ),
                thinking: String::new(),
                thinking_open: false,
                streaming: false,
                usage: None,
                duration_ms: 0,
                message_id: None,
            }));
        }
        chat.loaded = true;
        let (view, cx, session_id) = static_session_view(cx, &dir, "大纲测试", chat);

        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let panel = cx
            .debug_bounds("wb-outline")
            .expect("有消息时应渲染大纲窄轨");
        let transcript = cx.debug_bounds("wb-transcript").expect("对话流");
        let collapsed_row0 = cx.debug_bounds("wb-user-row-0").expect("首条消息行");
        assert!(
            panel.left() >= transcript.left() && panel.top() >= transcript.top(),
            "大纲面板应在对话区内"
        );
        assert!(
            panel.right() <= transcript.left() + px(40.),
            "收起的窄轨应停在左侧留白里，不压住正文"
        );
        assert!(
            panel.right() <= collapsed_row0.left(),
            "收起的窄轨不得压住首条消息：panel {panel:?} row {collapsed_row0:?}"
        );
        assert!(
            cx.debug_bounds("wb-outline-entry-0").is_none(),
            "默认收起时不展开条目列表"
        );
        assert!(
            cx.debug_bounds("wb-outline-dash-29").is_some(),
            "收起的窄轨应逐条画出可点击的短条"
        );
        assert_eq!(
            view.read_with(cx, |view, _| view.outline_active),
            29,
            "贴底时激活最后一段"
        );

        // 展开：列表列出用户提示与助手 Markdown 标题。
        let toggle = cx.debug_bounds("wb-outline-toggle").expect("展开按钮");
        cx.simulate_click(toggle.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(view.read_with(cx, |view, _| view.outline_open));
        assert!(
            !view.read_with(cx, |view, _| view
                .outline_presence
                .is_running(Instant::now())),
            "reduce_motion 下大纲展开应瞬切，不留下动画帧"
        );
        assert!(
            cx.debug_bounds("wb-outline-entry-0").is_some(),
            "应列出用户提示条目"
        );
        assert!(
            cx.debug_bounds("wb-outline-entry-1").is_some(),
            "应列出助手 Markdown 标题条目"
        );
        let expanded_panel = cx.debug_bounds("wb-outline").expect("展开的大纲侧栏");
        let expanded_row0 = cx
            .debug_bounds("wb-user-row-0")
            .expect("展开后的首条消息行");
        assert!(
            (expanded_panel.size.width - px(outline::OUTLINE_PANEL_WIDTH)).abs() <= px(1.0),
            "展开侧栏宽度应达到固定侧栏宽度：{:?}",
            expanded_panel
        );
        assert!(
            expanded_panel.right() <= expanded_row0.left(),
            "展开侧栏不得压住首条消息：panel {expanded_panel:?} row {expanded_row0:?}"
        );
        assert!(
            expanded_row0.left() > collapsed_row0.left() + px(100.),
            "展开大纲时正文应右移让位：collapsed {collapsed_row0:?} expanded {expanded_row0:?}"
        );

        // 折叠后列表收起，标题按钮与窄轨仍在。
        let toggle = cx.debug_bounds("wb-outline-toggle").expect("折叠按钮");
        cx.simulate_click(toggle.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(!view.read_with(cx, |view, _| view.outline_open));
        assert!(
            cx.debug_bounds("wb-outline-entry-0").is_none(),
            "折叠后条目应收起"
        );
        assert!(
            cx.debug_bounds("wb-outline-toggle").is_some(),
            "折叠后仍保留展开按钮"
        );
        assert!(
            cx.debug_bounds("wb-outline-dash-0").is_some(),
            "折叠后回到窄轨"
        );
        let folded_row0 = cx
            .debug_bounds("wb-user-row-0")
            .expect("折叠后的首条消息行");
        let folded_panel = cx.debug_bounds("wb-outline").expect("折叠后的窄轨");
        assert!(
            folded_panel.right() <= folded_row0.left(),
            "折叠后窄轨仍不压住首条消息"
        );
        assert!(
            (folded_row0.left() - collapsed_row0.left()).abs() <= px(1.0),
            "折叠后正文回到窄轨留白：{:?} vs {:?}",
            collapsed_row0,
            folded_row0
        );

        // 再次展开并点击首条：滚到顶部并高亮首条。
        let toggle = cx.debug_bounds("wb-outline-toggle").expect("展开按钮");
        cx.simulate_click(toggle.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let entry0 = cx.debug_bounds("wb-outline-entry-0").expect("首条条目");
        cx.simulate_click(entry0.center(), Modifiers::default());
        cx.run_until_parked();
        for _ in 0..3 {
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        }
        let (offset, max) = scroll_state(cx, &view, &session_id);
        assert!(max > px(0.0), "长对话应有滚动行程");
        assert!(
            f32::from(offset) > f32::from(-max) + 100.0,
            "点击大纲首条应把对话流滚离底部：offset {offset} / max {max}"
        );
        view.read_with(cx, |view, _| {
            assert!(!view.chats[&session_id].stick, "跳转后暂停自动贴底");
            assert_eq!(view.outline_active, 0, "点击后激活首条");
            assert!(!view.outline_open, "跳转后收起到窄轨");
        });
        assert!(
            cx.debug_bounds("wb-outline-entry-0").is_none(),
            "跳转后大纲卡应收起"
        );
        assert!(
            cx.debug_bounds("wb-outline-dash-0").is_some(),
            "跳转后窄轨仍显示当前段"
        );
    }

    /// 默认动效下大纲侧栏有有限的宽度过渡（先处于动画中，播完后达到完整宽度）；
    /// reduce_motion 下瞬切（由主用例断言不调度帧）。
    #[gpui_kit::test]
    fn outline_expansion_has_finite_width_transition(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let app_state = cx.update(|cx| {
            cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
        });
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));
        let workspace_root = dir.path().join("outline-motion");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let workspace = Workspace::new(
            "outline-motion",
            workspace_root.to_string_lossy().to_string(),
        );
        let session = Session::new(&workspace.id, "workbench", "大纲动效");
        let session_id = session.id.clone();
        let workspace_id = workspace.id.clone();
        let mut chat = ChatState::new();
        chat.blocks.push(Block::User {
            text: "第一条消息".to_string(),
            message_id: None,
        });
        chat.blocks.push(Block::Assistant(AssistantBlock {
            text: "## 小节\n这是一段用来撑高对话流的说明文字。".repeat(3),
            thinking: String::new(),
            thinking_open: false,
            streaming: false,
            usage: None,
            duration_ms: 0,
            message_id: None,
        }));
        chat.loaded = true;
        view.update(cx, |view, cx| {
            view.nodes = vec![WorkspaceNode {
                workspace,
                sessions: vec![session],
            }];
            view.active_workspace = Some(workspace_id);
            view.active_session = Some(session_id.clone());
            view.chats.insert(session_id.clone(), chat);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        let toggle = cx.debug_bounds("wb-outline-toggle").expect("展开按钮");
        // 以点击时刻采样：并行测试负载下 `run_until_parked` 可能晚于 160ms 过渡结束，
        // 用点击前的时间戳仍能验证「默认动效启动了有限过渡」而非瞬切。
        let clicked_at = Instant::now();
        cx.simulate_click(toggle.center(), Modifiers::default());
        cx.run_until_parked();
        assert!(view.read_with(cx, |view, _| view.outline_open));
        assert!(
            view.read_with(cx, |view, _| view.outline_presence.is_running(clicked_at)),
            "默认动效下展开应启动有限宽度过渡"
        );

        // 过渡播放完成后达到固定侧栏宽度，正文已右移让位。
        std::thread::sleep(std::time::Duration::from_millis(220));
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            !view.read_with(cx, |view, _| view
                .outline_presence
                .is_running(Instant::now())),
            "有限过渡播完应停止调度，不常驻动画"
        );
        let panel = cx.debug_bounds("wb-outline").expect("展开侧栏");
        let row0 = cx.debug_bounds("wb-user-row-0").expect("首条消息行");
        assert!(
            (panel.size.width - px(outline::OUTLINE_PANEL_WIDTH)).abs() <= px(1.0),
            "过渡结束宽度应落在固定侧栏宽度：{:?}",
            panel
        );
        assert!(
            panel.right() <= row0.left(),
            "过渡完成后侧栏仍不压住正文：panel {panel:?} row {row0:?}"
        );
    }

    #[gpui_kit::test]
    fn session_outline_hides_when_there_are_no_messages(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("临时目录");
        let mut chat = ChatState::new();
        chat.loaded = true;
        chat.blocks.push(Block::Notice {
            text: "系统提示".to_string(),
        });
        let (_view, cx, _session_id) = static_session_view(cx, &dir, "空大纲", chat);
        assert!(
            cx.debug_bounds("wb-outline").is_none(),
            "没有可列消息时不渲染大纲"
        );
    }

    /// 发送键长按：阈值前松手照旧直发；450ms 到点打开「立即发送 / 排队 / 取消」菜单，
    /// 松手不发送；空闲选「排队」进入既有队列并以暂停态的诚实卡片展示。
    #[gpui_kit::test]
    fn send_long_press_menu_plain_click_queue_and_steer(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let mut app_config = AppConfig::default();
        app_config.appearance.reduce_motion = true;
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, app_config)));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let session_id = view.update(cx, |view, cx| {
            let workspace = view
                .store
                .as_ref()
                .expect("测试用 store 应已打开")
                .add_workspace(&workspace_root)
                .expect("添加工作区");
            let session = view
                .store
                .as_ref()
                .expect("store")
                .create_session(&workspace.id)
                .expect("创建会话");
            view.reload(cx);
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("outline-send-test-agent".to_string())
            });
            view.active_workspace = Some(workspace.id.clone());
            view.active_session = Some(session.id.clone());
            let mut chat = ChatState::new();
            chat.loaded = true;
            chat.push_user("已有消息".to_string());
            chat.status = SessionStatus::Idle;
            view.chats.insert(session.id.clone(), chat);
            view.statuses
                .insert(session.id.clone(), SessionStatus::Idle);
            view.queued_loaded.insert(session.id.clone());
            cx.notify();
            session.id
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            view.read_with(cx, |view, _| view.engine.borrow().is_some()),
            "真实配置目录应带引擎"
        );

        let user_count = |cx: &mut VisualTestContext, session_id: &str| -> usize {
            view.read_with(cx, |view, _| {
                view.chats[session_id]
                    .blocks
                    .iter()
                    .filter(|block| matches!(block, Block::User { .. }))
                    .count()
            })
        };
        let queued_len = |cx: &mut VisualTestContext, session_id: &str| -> usize {
            view.read_with(cx, |view, _| {
                view.queued
                    .get(session_id)
                    .map(std::collections::VecDeque::len)
                    .unwrap_or(0)
            })
        };
        let composer_text = |cx: &mut VisualTestContext| -> String {
            view.read_with(cx, |view, cx| view.composer.read(cx).value().to_string())
        };
        let set_composer = |cx: &mut VisualTestContext, text: &str| {
            cx.update(|window, cx| {
                view.update(cx, |view, cx| {
                    view.composer.update(cx, |state, cx| {
                        state.set_value(text.to_string(), window, cx)
                    });
                });
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        let hold_ms = super::outline::HOLD_MS;

        // 1. 普通点击：阈值前松手照旧立即发送。
        set_composer(cx, "直接发送");
        let send = cx.debug_bounds("wb-composer-send").expect("发送键");
        cx.simulate_click(send.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert_eq!(user_count(cx, &session_id), 2, "普通点击应立即派发");
        assert_eq!(composer_text(cx), "");
        assert_eq!(
            view.read_with(cx, |view, _| view.statuses.get(&session_id).copied()),
            Some(SessionStatus::Running)
        );

        // 让引擎对首条消息的状态事件先落地，避免人工切回空闲后被迟到的状态重绘打断长按。
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(300));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        // 2. 空闲时按住发送键：450ms 到点才弹菜单，松手不发送。
        view.update(cx, |view, cx| {
            view.statuses
                .insert(session_id.clone(), SessionStatus::Idle);
            view.chats.get_mut(&session_id).expect("会话").status = SessionStatus::Idle;
            cx.notify();
        });
        set_composer(cx, "排队消息");
        let send = cx.debug_bounds("wb-composer-send").expect("发送键");
        cx.simulate_mouse_move(send.center(), None, Modifiers::default());
        cx.run_until_parked();
        cx.simulate_mouse_down(send.center(), MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("wb-send-menu").is_none(),
            "未到 450ms 不得打开菜单"
        );
        cx.executor()
            .advance_clock(hold_ms - std::time::Duration::from_millis(100));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("wb-send-menu").is_none(),
            "阈值前不得打开菜单"
        );
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(160));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("wb-send-menu").is_some(),
            "按住 450ms 应打开发送菜单"
        );
        assert!(
            cx.debug_bounds("wb-send-menu-now").is_some()
                && cx.debug_bounds("wb-send-menu-queue").is_some()
                && cx.debug_bounds("wb-send-menu-cancel").is_some(),
            "菜单应含立即发送 / 排队 / 取消"
        );
        assert_eq!(user_count(cx, &session_id), 2, "打开菜单不得直接发送");
        assert_eq!(composer_text(cx), "排队消息");
        let menu_queue = cx.debug_bounds("wb-send-menu-queue").expect("排队项");

        // 在菜单打开时松手：点击被吞掉，菜单与输入保持原样。
        cx.simulate_mouse_up(send.center(), MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert_eq!(user_count(cx, &session_id), 2, "长按后的松手不得发送");
        assert_eq!(composer_text(cx), "排队消息");
        assert!(cx.debug_bounds("wb-send-menu").is_some());

        // 3. 选「排队」：空闲也入队、清空输入、展示诚实的暂停态排队卡片。
        view.update(cx, |view, cx| {
            view.statuses
                .insert(session_id.clone(), SessionStatus::Idle);
            view.chats.get_mut(&session_id).expect("会话").status = SessionStatus::Idle;
            cx.notify();
        });
        cx.simulate_click(menu_queue.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert_eq!(queued_len(cx, &session_id), 1, "空闲选排队应进入队列");
        assert_eq!(composer_text(cx), "");
        view.read_with(cx, |view, _| {
            let queue = view.queued.get(&session_id).expect("队列");
            assert_eq!(queue[0].text, "排队消息");
            assert!(
                view.queued_paused.contains(&session_id),
                "空闲排队不应声称本轮结束后自动发送"
            );
        });
        assert_eq!(user_count(cx, &session_id), 2, "排队不得立即派发");
        assert!(
            cx.debug_bounds("wb-queue-card-1").is_some(),
            "应展示排队卡片"
        );
        assert!(
            cx.debug_bounds("wb-queue-resume").is_some(),
            "空闲排队卡片应提供「继续发送」"
        );
        assert!(
            cx.debug_bounds("wb-send-menu").is_none(),
            "选完菜单项应关闭菜单"
        );

        // 点「继续发送」：队首发出并进入 Running。
        let resume = cx.debug_bounds("wb-queue-resume").expect("继续发送");
        cx.simulate_click(resume.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert_eq!(queued_len(cx, &session_id), 0);
        assert_eq!(user_count(cx, &session_id), 3);
        assert_eq!(
            view.read_with(cx, |view, _| view.statuses.get(&session_id).copied()),
            Some(SessionStatus::Running)
        );

        // 4. 运行中长按选「立即发送」：按既有规则下发 SteerPrompt，不产生幻影用户消息。
        set_composer(cx, "立即插话");
        let send = cx
            .debug_bounds("wb-composer-send")
            .expect("运行中有内容时仍应提供发送键");
        cx.simulate_mouse_move(send.center(), None, Modifiers::default());
        cx.run_until_parked();
        cx.simulate_mouse_down(send.center(), MouseButton::Left, Modifiers::default());
        cx.executor()
            .advance_clock(hold_ms + std::time::Duration::from_millis(20));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let menu_now = cx.debug_bounds("wb-send-menu-now").expect("立即发送项");
        cx.simulate_click(menu_now.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            view.read_with(cx, |view, _| view.sent_commands.iter().any(|command| {
                matches!(
                    command,
                    EngineCmd::SteerPrompt { session_id: sid, text }
                        if sid == &session_id && text == "立即插话"
                )
            })),
            "运行中立即发送应下发 SteerPrompt"
        );
        assert_eq!(composer_text(cx), "");
        assert_eq!(user_count(cx, &session_id), 3, "插话不新增幻影用户消息");
        let steer_id = view
            .read_with(cx, |view, _| view.pending_steer.get(&session_id).copied())
            .expect("应记录在途插话");
        assert!(steer_id > 0, "直接插话应复用真实排队 id，便于失败回退");
        view.read_with(cx, |view, _| {
            let queued = view.queued.get(&session_id).expect("插话期间保留队列项");
            assert_eq!(queued.len(), 1);
            assert_eq!(queued[0].id, steer_id);
            assert_eq!(queued[0].text, "立即插话");
        });

        // 4b. NotRunning：队列项保留并按既有规则在空闲时回退派发，文本不丢。
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.statuses
                .insert(session_id.clone(), SessionStatus::Idle);
            view.chats.get_mut(&session_id).expect("会话").status = SessionStatus::Idle;
            cx.notify();
        });
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![EngineEvent::SteerOutcome {
                    session_id: sid.clone(),
                    outcome: Some(SteerResult::NotRunning),
                    error: None,
                }],
                cx,
            );
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert_eq!(
            queued_len(cx, &session_id),
            0,
            "NotRunning 后队列项应被回退派发"
        );
        assert_eq!(user_count(cx, &session_id), 4, "回退派发应把用户消息发出去");
        assert!(
            view.read_with(cx, |view, _| {
                view.chats[&session_id]
                    .blocks
                    .iter()
                    .any(|block| matches!(block, Block::User { text, .. } if text == "立即插话"))
            }),
            "NotRunning 回退应把插话文本以普通用户消息派发"
        );

        // 4c. 错误结果：不静默丢弃，队列项保留并如实提示失败原因。
        set_composer(cx, "错误插话");
        let send = cx
            .debug_bounds("wb-composer-send")
            .expect("运行中有内容时仍应提供发送键");
        cx.simulate_mouse_move(send.center(), None, Modifiers::default());
        cx.run_until_parked();
        cx.simulate_mouse_down(send.center(), MouseButton::Left, Modifiers::default());
        cx.executor()
            .advance_clock(hold_ms + std::time::Duration::from_millis(20));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let menu_now = cx.debug_bounds("wb-send-menu-now").expect("立即发送项");
        cx.simulate_click(menu_now.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let error_steer_id = view
            .read_with(cx, |view, _| view.pending_steer.get(&session_id).copied())
            .expect("错误路径前应有在途插话");
        assert!(error_steer_id > steer_id);
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![EngineEvent::SteerOutcome {
                    session_id: sid,
                    outcome: None,
                    error: Some("boom".to_string()),
                }],
                cx,
            );
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        view.read_with(cx, |view, _| {
            assert!(!view.pending_steer.contains_key(&session_id));
            let texts: Vec<&str> = view
                .queued
                .get(&session_id)
                .map(|queue| queue.iter().map(|prompt| prompt.text.as_str()).collect())
                .unwrap_or_default();
            assert_eq!(texts, vec!["错误插话"], "错误结果应保留排队项，不丢文本");
            assert!(
                view.chats[&session_id].blocks.iter().any(|block| matches!(
                    block,
                    Block::Notice { text } if text.contains("插话失败：boom")
                )),
                "错误结果应留下如实提示"
            );
        });
    }

    /// 首页输入卡同样支持长按菜单：空闲选「排队」进入既有队列并在首页展示诚实卡片。
    #[gpui_kit::test]
    fn home_send_long_press_queues_idle_prompt_with_honest_card(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let mut app_config = AppConfig::default();
        app_config.appearance.reduce_motion = true;
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, app_config)));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let session_id = view.update(cx, |view, cx| {
            let workspace = view
                .store
                .as_ref()
                .expect("store")
                .add_workspace(&workspace_root)
                .expect("工作区");
            view.reload(cx);
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("outline-home-test-agent".to_string())
            });
            view.create_session(&workspace.id, cx);
            view.active_session.clone().expect("草稿会话")
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.home_composer.update(cx, |state, cx| {
                    state.set_value("首页排队消息".to_string(), window, cx);
                });
            });
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let send = cx
            .debug_bounds("wb-composer-send-round")
            .expect("首页圆形发送键");
        cx.simulate_mouse_down(send.center(), MouseButton::Left, Modifiers::default());
        cx.executor()
            .advance_clock(super::outline::HOLD_MS + std::time::Duration::from_millis(20));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let queue_item = cx
            .debug_bounds("wb-send-menu-queue")
            .expect("首页长按应打开发送菜单");
        cx.simulate_click(queue_item.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        view.read_with(cx, |view, cx| {
            let queue = view.queued.get(&session_id).expect("首页排队应进入队列");
            assert_eq!(queue.len(), 1);
            assert_eq!(queue[0].text, "首页排队消息");
            assert!(view.queued_paused.contains(&session_id));
            assert!(
                view.home_composer.read(cx).value().is_empty(),
                "排队后首页输入应清空"
            );
            assert!(
                view.chats
                    .get(&session_id)
                    .is_none_or(|chat| chat.blocks.is_empty()),
                "排队不得立即生成用户消息"
            );
        });
        assert!(
            cx.debug_bounds("wb-queue").is_some(),
            "首页也应如实展示排队卡片"
        );
        assert!(cx.debug_bounds("wb-queue-resume").is_some());
    }

    /// 发送菜单：外部按下关闭菜单；按住期间指针离开发送键会取消计时，不弹菜单。
    #[gpui_kit::test]
    fn send_menu_dismisses_on_outside_press_and_cancels_hold_on_leave(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config = ConfigStore::new(dir.path().join("config"));
        let mut app_config = AppConfig::default();
        app_config.appearance.reduce_motion = true;
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, app_config)));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let workspace_root = dir.path().join("tst");
        std::fs::create_dir_all(&workspace_root).expect("工作区目录");
        let session_id = view.update(cx, |view, cx| {
            let workspace = view
                .store
                .as_ref()
                .expect("store")
                .add_workspace(&workspace_root)
                .expect("工作区");
            let session = view
                .store
                .as_ref()
                .expect("store")
                .create_session(&workspace.id)
                .expect("会话");
            view.reload(cx);
            view.set_composer_pref(cx, |settings| {
                settings.composer_agent_id = Some("outline-dismiss-test-agent".to_string())
            });
            view.active_workspace = Some(workspace.id.clone());
            view.active_session = Some(session.id.clone());
            let mut chat = ChatState::new();
            chat.loaded = true;
            chat.push_user("已有消息".to_string());
            chat.status = SessionStatus::Idle;
            view.chats.insert(session.id.clone(), chat);
            view.statuses
                .insert(session.id.clone(), SessionStatus::Idle);
            view.queued_loaded.insert(session.id.clone());
            cx.notify();
            session.id
        });
        cx.run_until_parked();
        let hold_ms = super::outline::HOLD_MS;
        let user_count = |cx: &mut VisualTestContext, session_id: &str| -> usize {
            view.read_with(cx, |view, _| {
                view.chats[session_id]
                    .blocks
                    .iter()
                    .filter(|block| matches!(block, Block::User { .. }))
                    .count()
            })
        };

        // 1. 外部按下关闭菜单：输入、队列与消息都保持原样。
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.composer.update(cx, |state, cx| {
                    state.set_value("保持输入".to_string(), window, cx);
                });
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let send = cx.debug_bounds("wb-composer-send").expect("发送键");
        cx.simulate_mouse_move(send.center(), None, Modifiers::default());
        cx.simulate_mouse_down(send.center(), MouseButton::Left, Modifiers::default());
        cx.executor()
            .advance_clock(hold_ms + std::time::Duration::from_millis(20));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(cx.debug_bounds("wb-send-menu").is_some(), "长按应打开菜单");
        cx.simulate_mouse_up(send.center(), MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(cx.debug_bounds("wb-send-menu").is_some(), "松手不关菜单");

        // 1a. 菜单打开时再次按发送键：只收起菜单，吞掉这次点击且不重新计时。
        cx.simulate_mouse_move(send.center(), None, Modifiers::default());
        cx.run_until_parked();
        cx.simulate_click(send.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("wb-send-menu").is_none(),
            "再按发送键应只收起菜单"
        );
        cx.executor()
            .advance_clock(hold_ms + std::time::Duration::from_millis(50));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("wb-send-menu").is_none(),
            "拦下的这次按下不得重新开始长按计时"
        );
        view.read_with(cx, |view, cx| {
            assert!(!view.send_hold.is_menu_open());
            assert!(!view.send_hold.is_pressing());
            assert!(!view.send_click_suppressed, "抑制标记应被这次点击消费");
            assert_eq!(view.composer.read(cx).value(), "保持输入");
            assert!(view
                .queued
                .get(&session_id)
                .is_none_or(|queue| queue.is_empty()));
        });
        assert_eq!(user_count(cx, &session_id), 1, "再按发送键不得发送消息");

        // 1b. 重开菜单后点击菜单外区域：关闭菜单，输入、队列与消息都保持原样。
        let send = cx.debug_bounds("wb-composer-send").expect("发送键");
        cx.simulate_mouse_move(send.center(), None, Modifiers::default());
        cx.run_until_parked();
        cx.simulate_mouse_down(send.center(), MouseButton::Left, Modifiers::default());
        cx.executor()
            .advance_clock(hold_ms + std::time::Duration::from_millis(20));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(cx.debug_bounds("wb-send-menu").is_some(), "重开菜单");
        cx.simulate_mouse_up(send.center(), MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let transcript = cx.debug_bounds("wb-transcript").expect("对话流");
        let outside = point(transcript.center().x, transcript.top() + px(120.));
        cx.simulate_mouse_move(outside, None, Modifiers::default());
        cx.run_until_parked();
        cx.simulate_click(outside, Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("wb-send-menu").is_none(),
            "外部按下应关闭发送菜单"
        );
        view.read_with(cx, |view, cx| {
            assert!(!view.send_hold.is_menu_open());
            assert_eq!(view.composer.read(cx).value(), "保持输入");
            assert!(view
                .queued
                .get(&session_id)
                .is_none_or(|queue| queue.is_empty()));
        });
        assert_eq!(user_count(cx, &session_id), 1, "外部点击不得发送消息");

        // 2. 按住期间指针离开发送键：计时取消，超过 450ms 也不弹菜单、不发送。
        let send = cx.debug_bounds("wb-composer-send").expect("发送键");
        cx.simulate_mouse_move(send.center(), None, Modifiers::default());
        cx.run_until_parked();
        cx.simulate_mouse_down(send.center(), MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        assert!(
            view.read_with(cx, |view, _| view.send_hold.is_pressing()),
            "按下后应进入计时态"
        );
        let transcript = cx.debug_bounds("wb-transcript").expect("对话流");
        let away = point(transcript.center().x, transcript.top() + px(120.));
        cx.simulate_mouse_move(away, Some(MouseButton::Left), Modifiers::default());
        cx.run_until_parked();
        assert!(
            !view.read_with(cx, |view, _| view.send_hold.is_pressing()),
            "指针离开发送键应取消长按计时"
        );
        cx.executor()
            .advance_clock(hold_ms + std::time::Duration::from_millis(50));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("wb-send-menu").is_none(),
            "离开发送键后不得弹出菜单"
        );
        cx.simulate_mouse_up(away, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        view.read_with(cx, |view, cx| {
            assert_eq!(view.composer.read(cx).value(), "保持输入");
        });
        assert_eq!(user_count(cx, &session_id), 1, "离开后松手不得发送");

        // 3. 抑制只作用于那一次再按：之后的普通点击仍照旧立即发送。
        let send = cx.debug_bounds("wb-composer-send").expect("发送键");
        cx.simulate_mouse_move(send.center(), None, Modifiers::default());
        cx.run_until_parked();
        cx.simulate_click(send.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert_eq!(user_count(cx, &session_id), 2, "后续普通点击应立即发送");
        view.read_with(cx, |view, cx| {
            assert_eq!(view.composer.read(cx).value(), "");
        });
    }

    /// 子智能体栏：真实委托表行驱动头部计数 + 行状态；引擎事件推进状态；
    /// 折叠 / 展开瞬时（reduce_motion）；缺失子会话给诚实提示；点击切到子会话。
    #[gpui_kit::test]
    fn subagent_bar_lists_real_delegations_updates_and_reveals_child(cx: &mut TestAppContext) {
        use melody_engine::TurnUsage;

        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let mut config = AppConfig::default();
        config.appearance.reduce_motion = true;
        let app_state =
            cx.update(|cx| cx.new(|_| AppState::new(blocked_config_store(dir.path()), config)));
        let (view, cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

        let store = WorkbenchStore::open_in_memory().expect("内存库");
        let workspace = store
            .add_workspace(Path::new("/tmp/melody-m63-subagent"))
            .expect("工作区");
        let parent = store.create_session(&workspace.id).expect("父会话");
        store
            .rename_session(&parent.id, "父会话")
            .expect("父会话标题");
        let child = Session::new(&workspace.id, "codex", "委派子会话");
        store.insert_session(&child).expect("子会话");
        let mut running = Delegation::new("del-1", "codex", "检查登录流程的并发问题");
        running.parent_session_id = Some(parent.id.clone());
        running.workspace_id = Some(workspace.id.clone());
        running.agent_name = "Codex CLI".to_string();
        running.child_session_id = Some(child.id.clone());
        running.status = "running".to_string();
        running.message = Some("已派出".to_string());
        running.created_at = 10;
        running.updated_at = 10;
        store.insert_delegation(&running).expect("登记委托");

        let mut missing = Delegation::new("del-ghost", "codex", "找不到子会话的任务");
        missing.parent_session_id = Some(parent.id.clone());
        missing.workspace_id = Some(workspace.id.clone());
        missing.agent_name = "Codex CLI".to_string();
        missing.child_session_id = Some("missing-child".to_string());
        missing.status = "failed".to_string();
        missing.message = Some("子会话失败".to_string());
        missing.created_at = 20;
        missing.updated_at = 20;
        store
            .insert_delegation(&missing)
            .expect("登记缺失子会话委托");

        let parent_id = parent.id.clone();
        let workspace_id = workspace.id.clone();
        view.update(cx, |view, cx| {
            view.store = Some(store);
            view.active_workspace = Some(workspace_id.clone());
            view.active_session = Some(parent_id.clone());
            view.reload(cx);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });

        let bar = cx
            .debug_bounds("wb-subagent-bar")
            .expect("有子委托时应渲染子智能体栏");
        let transcript = cx.debug_bounds("wb-transcript").expect("对话流");
        assert!(
            bar.bottom() <= transcript.top() + px(1.0),
            "子智能体栏应在对话流上方：bar {bar:?} transcript {transcript:?}"
        );
        assert!(
            cx.debug_bounds("wb-subagent-count").is_some(),
            "应显示数量徽标"
        );
        assert!(cx.debug_bounds("wb-subagent-row-del-1").is_some());
        assert!(cx.debug_bounds("wb-subagent-row-del-ghost").is_some());

        view.read_with(cx, |view, _| {
            let model = view.subagent_bar_model(&parent_id);
            assert_eq!(model.rows.len(), 2, "两行真实委托，不重复");
            assert_eq!(model.active_count, 1);
            assert_eq!(model.badge_text(), "1 运行中");
            let running = model
                .rows
                .iter()
                .find(|row| row.delegation_id == "del-1")
                .expect("运行中的行");
            assert_eq!(running.title, "委派子会话");
            assert_eq!(running.prompt_preview, "检查登录流程的并发问题");
            assert_eq!(running.status_label(), "运行中");
            let ghost = model
                .rows
                .iter()
                .find(|row| row.delegation_id == "del-ghost")
                .expect("失败的行");
            assert_eq!(ghost.status_label(), "失败");
            assert_eq!(model.rows[0].delegation_id, "del-1", "进行中的排前面");
        });

        // 引擎回合结束事件经现有处理器把真实委托写为终态，下一帧状态与计数即时更新。
        let child_id = child.id.clone();
        view.update(cx, |view, cx| {
            view.apply_engine_events(
                vec![EngineEvent::TurnFinished {
                    session_id: child_id.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 12,
                }],
                cx,
            );
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        view.read_with(cx, |view, _| {
            let model = view.subagent_bar_model(&parent_id);
            assert_eq!(model.active_count, 0, "回合结束后不再计入运行中");
            assert_eq!(model.badge_text(), "2 个");
            let running = model
                .rows
                .iter()
                .find(|row| row.delegation_id == "del-1")
                .expect("已完成的行仍在");
            assert_eq!(running.status_label(), "已完成");
            let persisted = view
                .store
                .as_ref()
                .expect("内存库仍在")
                .list_delegations(&parent_id)
                .expect("读回委托")
                .into_iter()
                .find(|delegation| delegation.id == "del-1")
                .expect("持久化的委托行");
            assert_eq!(persisted.status, "done", "终态写回储存");
        });

        // 折叠：reduce_motion 下瞬切，列表行卸载但头部计数徽标保留。
        let toggle = cx.debug_bounds("wb-subagent-toggle").expect("折叠开关");
        cx.simulate_click(toggle.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("wb-subagent-bar").is_some(),
            "折叠后头部仍在"
        );
        assert!(
            cx.debug_bounds("wb-subagent-row-del-1").is_none(),
            "折叠后列表行卸载"
        );
        let toggle = cx.debug_bounds("wb-subagent-toggle").expect("展开开关");
        cx.simulate_click(toggle.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("wb-subagent-row-del-1").is_some(),
            "展开后列表恢复"
        );

        // 点击缺失子会话：留在原会话并给出诚实提示。
        let ghost_row = cx
            .debug_bounds("wb-subagent-row-del-ghost")
            .expect("缺失子会话行");
        cx.simulate_click(ghost_row.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("wb-subagent-note").is_some(),
            "缺失子会话应显示不可用提示"
        );
        view.read_with(cx, |view, _| {
            assert_eq!(view.active_session.as_deref(), Some(parent_id.as_str()));
            let note = view.chats[&parent_id]
                .subagent_note
                .as_deref()
                .expect("诚实提示");
            assert!(note.contains("子会话不可用"), "提示文案：{note}");
        });

        // 点击真实子会话：切到子会话并清掉提示，子会话没有子委托时栏隐藏。
        let row = cx
            .debug_bounds("wb-subagent-row-del-1")
            .expect("真实子会话行");
        cx.simulate_click(row.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        view.read_with(cx, |view, _| {
            assert_eq!(view.active_session.as_deref(), Some(child_id.as_str()));
            assert_eq!(
                view.active_workspace.as_deref(),
                Some(workspace_id.as_str()),
                "切到子会话仍留在父会话的工作区"
            );
            assert!(view.child_sessions.contains_key(&child_id));
            assert!(
                view.chats[&parent_id].subagent_note.is_none(),
                "成功揭示后清掉提示"
            );
        });
        assert!(
            cx.debug_bounds("wb-subagent-bar").is_none(),
            "子会话没有子委托时不渲染子智能体栏"
        );
    }
}
