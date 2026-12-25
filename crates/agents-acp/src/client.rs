//! ACP 客户端运行时。
//!
//! 一个 [`AcpClient`] 对应**一个 Agent 子进程 + 一个会话**。它做四件事：
//!
//! 1. **握手**：`initialize`（声明 `fs/*` 与 `terminal/*` 能力）→ `session/new`
//!    或 `session/load` → 可选的 `session/set_model` / `session/set_mode`；
//! 2. **发回合**：`session/prompt` 等响应，`session/cancel` 取消，`steer` 在
//!    回合运行中插话；
//! 3. **收流**：把 `session/update` 通知翻译成 [`SessionEvent`]，把
//!    `session/request_permission` 翻译成需要用户裁决的事件；
//! 4. **答反向请求**：`fs/read_text_file`、`fs/write_text_file`、`terminal/*`
//!    全部经 `MELODY_AUTHORIZED_DIRS` 白名单校验。
//!
//! # 并发模型
//!
//! - 一个读任务（独占 stdout）+ 一个写互斥量（共享 stdin）：不搞双缓冲，
//!   也不允许两个任务同时写半行；
//! - 请求/响应用 `id → oneshot` 表配对；Agent 崩溃时把所有等待者一起拒绝，
//!   不会有「prompt 永远挂着」；
//! - 反向请求在**派生任务**里处理：`terminal/wait_for_exit` 可能挂几分钟，
//!   不能把读循环卡住，否则 `session/cancel` 的响应也读不到；
//! - 客户端句柄计数：所有后台任务只持有 `Weak` 或显式 `AcpClient` 句柄，
//!   最后一个句柄 Drop 时立刻杀进程组 —— 零孤儿。
//!
//! # 取消的强杀
//!
//! `cancel()` 发 `session/cancel` 后启动一个宽限任务：`cancel_grace`（默认 5s）
//! 内回合没结束，就 `killpg` 整组并补一个 `TurnFinished(cancelled)`。这样既给
//! Agent 机会优雅收尾，也不会出现「点了停止但 Agent 继续烧 token」。

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, MutexGuard, RwLock as StdRwLock, Weak};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, oneshot, Mutex};

use crate::error::{AcpError, AcpResult};
use crate::paths::AuthorizedDirs;
use crate::process::AgentProcess;
use crate::protocol::{
    AgentCapabilities, AvailableCommand, ContentBlock, InitializeParams, InitializeResult,
    LoadSessionParams, McpServerConfig, NewSessionParams, PermissionOutcome, PermissionRequest,
    PlanEntry, PromptPart, PromptResponse, QuestionAction, QuestionReply, QuestionRequest,
    SessionEfforts, SessionInfo, SessionModels, SessionModes, StopReason, ToolCall, ToolCallUpdate,
    Usage, ACP_PROTOCOL_VERSION,
};
use crate::registry::AgentPreset;
use crate::rpc::{RpcErrorObject, RpcId, RpcMessage, INTERNAL_ERROR, METHOD_NOT_FOUND};
use crate::terminal::{ExitInfo, TerminalCreateRequest, TerminalManager, DEFAULT_WAIT_TIMEOUT};
use crate::transport::{FrameLine, LineReader, LineWriter};

/// 默认取消宽限期（docs/05：5 秒内没收到 `stopReason=cancelled` 就强杀）。
pub const DEFAULT_CANCEL_GRACE: Duration = Duration::from_secs(5);
/// 默认握手超时。
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(60);
/// 默认事件通道容量。
pub const DEFAULT_EVENT_BUFFER: usize = 1024;
/// 默认 stderr 尾巴行数。
pub const DEFAULT_STDERR_TAIL: usize = 200;

// ── 配置 ───────────────────────────────────────────────────────────────────

/// 审批策略。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PermissionPolicy {
    /// 交给用户裁决（默认）：发 [`SessionEvent::PermissionRequest`]，等
    /// `respond_permission`。
    #[default]
    Ask,
    /// 自动选中指定选项 id（常用于「总是允许」的无人值守任务）。
    AutoSelect(String),
    /// 自动拒绝（无人值守但保守）。
    AutoDeny,
}

/// 会话配置。
#[derive(Clone, Debug)]
pub struct SessionConfig {
    /// 要启动的 Agent 预设。
    pub preset: AgentPreset,
    /// 会话工作目录（会作为 `session/new` 的 `cwd`）。
    pub cwd: PathBuf,
    /// 追加/覆盖的子进程环境变量。
    pub env: BTreeMap<String, String>,
    /// 反向请求的路径白名单。
    pub authorized_dirs: AuthorizedDirs,
    /// 本插件的配置目录（会话目录建在 `<config_dir>/sessions/` 下）。
    pub config_dir: PathBuf,
    /// 传给 Agent 的 MCP server。
    pub mcp_servers: Vec<McpServerConfig>,
    /// 会话级模型（`session/set_model`）。
    pub model: Option<String>,
    /// 会话级模式（`session/set_mode`）。
    pub mode: Option<String>,
    /// 会话级思考强度（`session/set_config_option`）。
    pub effort: Option<String>,
    /// 是否把 cwd 覆盖成 `config_dir/sessions/<id>/`（临时目录隔离）。
    pub isolate_session_dir: bool,
    /// 审批策略。
    pub permission_policy: PermissionPolicy,
    /// 取消宽限期。
    pub cancel_grace: Duration,
    /// 握手超时。
    pub handshake_timeout: Duration,
    /// 单回合超时（`None` = 不超时，靠 cancel 控制）。
    pub turn_timeout: Option<Duration>,
    /// 是否允许并发 prompt（覆盖 Agent 能力声明；`None` = 按声明）。
    pub concurrent_prompt: Option<bool>,
    /// 复用已有会话 id（走 `session/load` 而不是 `session/new`）。
    pub load_session_id: Option<String>,
    /// 事件通道容量。
    pub event_buffer: usize,
    /// stderr 保留行数。
    pub stderr_tail: usize,
    /// `terminal/wait_for_exit` 上限。
    pub terminal_wait_timeout: Duration,
}

impl SessionConfig {
    /// 用预设与工作目录构造。
    ///
    /// 默认白名单的优先级：
    /// 1. `MELODY_AUTHORIZED_DIRS`（宿主 `start` 帧下发的授权目录，serde 之外
    ///    唯一的安全边界真源）；
    /// 2. 没有该变量时退化成 `[cwd]` —— 用户打开的工作区就是他**已经授权**的
    ///    范围，比「默认放行 home」安全，也比「默认拒绝一切」可用。
    pub fn new(preset: AgentPreset, cwd: impl Into<PathBuf>) -> Self {
        let cwd = cwd.into();
        let config_dir = default_config_dir();
        let from_env = AuthorizedDirs::from_env();
        let authorized_dirs = if from_env.is_empty() {
            AuthorizedDirs::new([cwd.clone()])
        } else {
            from_env
        };
        Self {
            preset,
            authorized_dirs,
            cwd,
            env: BTreeMap::new(),
            config_dir,
            mcp_servers: Vec::new(),
            model: None,
            mode: None,
            effort: None,
            isolate_session_dir: false,
            permission_policy: PermissionPolicy::Ask,
            cancel_grace: DEFAULT_CANCEL_GRACE,
            handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
            turn_timeout: None,
            concurrent_prompt: None,
            load_session_id: None,
            event_buffer: DEFAULT_EVENT_BUFFER,
            stderr_tail: DEFAULT_STDERR_TAIL,
            terminal_wait_timeout: DEFAULT_WAIT_TIMEOUT,
        }
    }

    /// 设置白名单。
    pub fn with_authorized_dirs(mut self, dirs: AuthorizedDirs) -> Self {
        self.authorized_dirs = dirs;
        self
    }

    /// 设置配置目录。
    pub fn with_config_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.config_dir = dir.into();
        self
    }

    /// 追加环境变量。
    pub fn with_env(mut self, env: BTreeMap<String, String>) -> Self {
        self.env = env;
        self
    }

    /// 设置 MCP server。
    pub fn with_mcp_servers(mut self, servers: Vec<McpServerConfig>) -> Self {
        self.mcp_servers = servers;
        self
    }

    /// 设置模型。
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    /// 设置模式。
    pub fn with_mode(mut self, mode: impl Into<String>) -> Self {
        self.mode = Some(mode.into());
        self
    }

    /// 设置思考强度。
    pub fn with_effort(mut self, effort: impl Into<String>) -> Self {
        self.effort = Some(effort.into());
        self
    }

    /// 开启/关闭临时目录隔离。
    pub fn with_session_isolation(mut self, enabled: bool) -> Self {
        self.isolate_session_dir = enabled;
        self
    }

    /// 设置审批策略。
    pub fn with_permission_policy(mut self, policy: PermissionPolicy) -> Self {
        self.permission_policy = policy;
        self
    }

    /// 设置取消宽限期。
    pub fn with_cancel_grace(mut self, grace: Duration) -> Self {
        self.cancel_grace = grace;
        self
    }

    /// 设置握手超时。
    pub fn with_handshake_timeout(mut self, timeout: Duration) -> Self {
        self.handshake_timeout = timeout;
        self
    }

    /// 设置单回合超时。
    pub fn with_turn_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.turn_timeout = timeout;
        self
    }

    /// 强制允许/禁止并发 prompt（覆盖 Agent 能力声明）。
    pub fn with_concurrent_prompt(mut self, allowed: Option<bool>) -> Self {
        self.concurrent_prompt = allowed;
        self
    }

    /// 复用已有会话（走 `session/load`）。
    pub fn with_load_session(mut self, session_id: impl Into<String>) -> Self {
        self.load_session_id = Some(session_id.into());
        self
    }

    /// 设置 `terminal/wait_for_exit` 上限。
    pub fn with_terminal_wait_timeout(mut self, timeout: Duration) -> Self {
        self.terminal_wait_timeout = timeout;
        self
    }
}

fn default_config_dir() -> PathBuf {
    if let Some(value) = std::env::var_os("MELODY_CONFIG_DIR") {
        return PathBuf::from(value);
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        return PathBuf::from(home).join(".config").join("melody-agents");
    }
    std::env::temp_dir().join("melody-agents")
}

// ── 事件与结果 ─────────────────────────────────────────────────────────────

/// 会话事件（daemon 把它们翻译成 `ViewPatchOp`）。
#[derive(Clone, Debug)]
pub enum SessionEvent {
    /// 助手正文增量。
    ContentDelta {
        /// 纯文本。
        text: String,
        /// 原始内容块（图片/资源链接要原样给 UI）。
        raw: ContentBlock,
    },
    /// 助手思考增量。
    ThoughtDelta {
        /// 纯文本。
        text: String,
        /// 原始内容块。
        raw: ContentBlock,
    },
    /// 新的工具调用。
    ToolCall {
        /// 工具调用。
        tool_call: ToolCall,
    },
    /// 工具调用增量。
    ToolCallUpdate {
        /// 增量。
        update: ToolCallUpdate,
    },
    /// 计划更新。
    Plan {
        /// 全部条目。
        entries: Vec<PlanEntry>,
    },
    /// 需要用户审批（用 `respond_permission` 回传）。
    PermissionRequest {
        /// 反向请求 id。
        request_id: RpcId,
        /// 归一化请求。
        request: PermissionRequest,
    },
    /// 需要用户回答结构化提问（用 `respond_question` 回传）。
    QuestionRequest {
        /// 反向请求 id。
        request_id: RpcId,
        /// 归一化表单提问。
        request: QuestionRequest,
    },
    /// 模式变化。
    ModeChanged {
        /// 新模式 id。
        mode_id: String,
    },
    /// 可用命令更新。
    CommandsUpdated {
        /// 命令列表。
        commands: Vec<AvailableCommand>,
    },
    /// 回合结束。
    TurnFinished {
        /// 结束原因。
        stop_reason: StopReason,
        /// 用量。
        usage: Option<Usage>,
    },
    /// 独立用量事件（部分 Agent 会在流里推）。
    Usage {
        /// 用量。
        usage: Usage,
    },
    /// 错误（`fatal = true` 表示会话已不可用）。
    Error {
        /// 人话描述。
        message: String,
        /// 是否致命。
        fatal: bool,
    },
}

/// 一个回合的结果。
#[derive(Clone, Debug)]
pub struct PromptOutcome {
    /// 结束原因。
    pub stop_reason: StopReason,
    /// 用量。
    pub usage: Option<Usage>,
    /// 本回合耗时（毫秒）。
    pub duration_ms: u64,
    /// 原始响应。
    pub response: PromptResponse,
}

/// `steer` 的结果。
///
/// **不允许「假装成功」**：Agent 不支持并发 prompt 时返回 `Queued`，调用方
/// 能明确知道这句话还没送到模型；空闲时返回 `NotRunning`，调用方应改用
/// `prompt`。
#[derive(Clone, Debug, PartialEq)]
pub enum SteerOutcome {
    /// 已作为并发 prompt 发出。
    Delivered {
        /// 该请求的 JSON-RPC id。
        request_id: RpcId,
    },
    /// 已排队，当前回合结束后自动发送。
    Queued {
        /// 队列位置（1 = 下一个发送）。
        position: usize,
    },
    /// 当前没有运行中的回合。
    NotRunning,
}

/// Fork 的实际路径。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForkMethod {
    /// Agent 原生支持 `session/fork`。
    Native,
    /// 复制外部 transcript 后用 `session/load` 恢复。
    LoadedCopy,
    /// 新建会话 + 历史摘要种子（降级）。
    NewSessionWithSeed,
}

impl ForkMethod {
    /// 稳定字符串。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::LoadedCopy => "loaded_copy",
            Self::NewSessionWithSeed => "new_session_with_seed",
        }
    }

    /// 中文展示名。
    pub fn label(self) -> &'static str {
        match self {
            Self::Native => "原生 Fork",
            Self::LoadedCopy => "复制历史后加载",
            Self::NewSessionWithSeed => "新会话 + 摘要种子",
        }
    }
}

/// Fork 参数。
#[derive(Clone, Debug, Default)]
pub struct ForkOptions {
    /// 外部 transcript 路径（降级路径要复制的源文件）。
    pub external_path: Option<PathBuf>,
    /// 新会话的种子提示词（降级路径用）。
    pub seed: Option<String>,
    /// 是否立刻把种子发出去（默认 `false`：把决定权留给调用方）。
    pub auto_seed: bool,
}

/// Fork 结果。
#[derive(Clone, Debug)]
pub struct ForkOutcome {
    /// 新会话 id。
    pub session_id: String,
    /// 实际走的路径。
    pub method: ForkMethod,
    /// 降级路径产出的种子提示词（`LoadedCopy` / `Native` 为 `None`）。
    pub seed_prompt: Option<String>,
}

/// 会话句柄。
///
/// `events` 是**有界**通道（默认 1024）：调用方必须持续消费，否则读循环会在
/// 事件塞满时被背压住，`session/prompt` 的响应也读不出来（表现为回合一直不
/// 结束）。这比「默默丢掉流式内容」更安全 —— 宁可慢，不可少。
pub struct SessionHandle {
    /// 事件流。
    pub events: mpsc::Receiver<SessionEvent>,
    /// 会话 id（握手完成时的快照）。
    pub session_id: String,
}

// ── 内部状态 ───────────────────────────────────────────────────────────────

struct TurnState {
    running: bool,
    epoch: u64,
}

struct Inner {
    writer: Mutex<Option<LineWriter>>,
    pending: StdMutex<HashMap<RpcId, oneshot::Sender<Result<Value, RpcErrorObject>>>>,
    permissions: StdMutex<HashMap<RpcId, oneshot::Sender<PermissionOutcome>>>,
    questions: StdMutex<HashMap<RpcId, oneshot::Sender<QuestionReply>>>,
    next_id: AtomicI64,
    session_id: StdRwLock<String>,
    /// 本次握手是否真的走成了 `session/load`（false = 新建会话）。
    resumed: AtomicBool,
    /// 配置里带了 `load_session_id`（用于区分「本来就没有」与「想续但没续上」）。
    load_requested: AtomicBool,
    capabilities: StdRwLock<AgentCapabilities>,
    initialize: StdRwLock<Option<InitializeResult>>,
    /// `session/new` / `session/load` 里 Agent 自报的可选模型。
    session_models: StdRwLock<Option<SessionModels>>,
    /// 同上，可选模式。
    session_modes: StdRwLock<Option<SessionModes>>,
    /// 同上，可选思考强度。
    session_efforts: StdRwLock<Option<SessionEfforts>>,
    /// pi-acp 在 `session/new` / `session/load` 响应里声明的启动横幅原文
    /// （`_meta.piAcp.startupInfo`）。横幅由 pi-acp 用 `setTimeout(..., 0)` 在响应
    /// 之后推送，可能在首轮 prompt 发出后才到达；按原文精确丢弃一次。
    startup_info: StdMutex<Option<String>>,
    events: mpsc::Sender<SessionEvent>,
    authorized: AuthorizedDirs,
    terminals: TerminalManager,
    process: StdMutex<Option<AgentProcess>>,
    closed: AtomicBool,
    handles: AtomicUsize,
    turn: StdMutex<TurnState>,
    queued: StdMutex<VecDeque<String>>,
    config: SessionConfig,
    session_dir: PathBuf,
    cwd: PathBuf,
    stderr_tail: StdMutex<VecDeque<String>>,
    /// 早期非 JSON-RPC 输出（把交互式 CLI 当 ACP 起时的第一手证据）。
    stdout_noise: StdMutex<VecDeque<String>>,
    /// 子进程退出状态：握手失败时用来回答「它是死了还是只是不说话」。
    exit: StdMutex<Option<ExitRecord>>,
    started_at: Instant,
}

/// 子进程退出现场。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ExitRecord {
    /// 正常退出时的退出码。
    code: Option<i32>,
    /// 被信号杀死时的信号号（Unix）。
    signal: Option<i32>,
}

impl ExitRecord {
    /// 从 `ExitStatus` 读出现场（Windows 没有信号）。
    fn from_status(status: &std::process::ExitStatus) -> Self {
        #[cfg(unix)]
        let signal = std::os::unix::process::ExitStatusExt::signal(status);
        #[cfg(not(unix))]
        let signal = None;
        Self {
            code: status.code(),
            signal,
        }
    }

    /// 给用户看的一句话。
    fn describe(&self) -> String {
        match (self.code, self.signal) {
            (Some(code), _) => format!("退出码 {code}"),
            (None, Some(signal)) => format!("被信号 {signal} 终止"),
            (None, None) => "退出状态未知".to_string(),
        }
    }
}

/// 非 ACP 输出最多留多少行。
const STDOUT_NOISE_TAIL: usize = 24;
/// 单行非 ACP 输出最多留多少字符。
const STDOUT_NOISE_LINE_CHARS: usize = 500;
/// 切换模型 / 模式的请求超时。
pub const SET_OPTION_TIMEOUT: Duration = Duration::from_secs(15);

/// stdout 收到 EOF 后，等子进程真正退出的宽限。
///
/// 管道先关、进程后死是常态；不等这一下，就拿不到「退出码 3」这样的证据。
const EOF_SETTLE_GRACE: Duration = Duration::from_millis(400);

fn lock<T>(mutex: &StdMutex<T>) -> MutexGuard<'_, T> {
    // 唯一会让 std 锁中毒的情形是持锁线程 panic；本 crate 没有 panic 路径，
    // 但仍要给出确定行为：取回内部数据继续用，绝不 `unwrap`。
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn read<T>(lock: &StdRwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn write<T>(lock: &StdRwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

// ── 客户端 ─────────────────────────────────────────────────────────────────

/// ACP 客户端（可克隆；所有克隆共享同一进程与会话）。
pub struct AcpClient {
    inner: Arc<Inner>,
}

impl AcpClient {
    /// 唯一的构造入口：句柄计数 +1（保证「还有人在用，进程就不能死」）。
    fn from_inner(inner: &Arc<Inner>) -> Self {
        inner.handles.fetch_add(1, Ordering::SeqCst);
        Self {
            inner: Arc::clone(inner),
        }
    }
}

impl Clone for AcpClient {
    fn clone(&self) -> Self {
        // 每个克隆都是一个「活句柄」：只要还有一个，进程就不能被回收。
        Self::from_inner(&self.inner)
    }
}

impl AcpClient {
    /// 启动 Agent 子进程并完成握手。
    ///
    /// 失败时（命令不存在、握手超时、`session/new` 报错）会杀掉刚拉起的进程组，
    /// 不会留下半启动的 Agent。
    pub async fn spawn(config: SessionConfig) -> AcpResult<(Self, SessionHandle)> {
        if config.preset.launch_command().program.trim().is_empty() {
            return Err(AcpError::config("Agent 启动命令为空，无法拉起进程"));
        }
        let (cwd, session_dir) = prepare_session_directory(&config)?;
        std::fs::create_dir_all(&cwd).map_err(|error| AcpError::Config {
            detail: format!("无法创建工作目录 `{}`：{error}", cwd.display()),
        })?;

        let mut command = config.preset.launch_command();
        for (key, value) in &config.env {
            command.env.insert(key.clone(), value.clone());
        }
        let mut process = AgentProcess::spawn(&command, Some(&cwd), &BTreeMap::new())?;
        let (stdout, stdin, stderr) = process.take_stdio()?;

        let reader: Box<dyn AsyncRead + Send + Unpin> = Box::new(stdout);
        let writer: Box<dyn AsyncWrite + Send + Unpin> = Box::new(stdin);
        Self::start(
            config,
            cwd,
            session_dir,
            Some(process),
            reader,
            writer,
            Some(stderr),
        )
        .await
    }

    /// 用给定的读写端启动（测试与嵌入式场景）。
    ///
    /// 不创建子进程，因此「杀进程组」相关逻辑自然禁用；其余行为与 [`spawn`]
    /// 完全一致 —— 单测就是靠这条路径跑内存双工 Mock，不依赖外部可执行文件。
    pub async fn spawn_with_stdio(
        config: SessionConfig,
        reader: Box<dyn AsyncRead + Send + Unpin>,
        writer: Box<dyn AsyncWrite + Send + Unpin>,
    ) -> AcpResult<(Self, SessionHandle)> {
        let (cwd, session_dir) = prepare_session_directory(&config)?;
        Self::start(config, cwd, session_dir, None, reader, writer, None).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn start(
        config: SessionConfig,
        cwd: PathBuf,
        session_dir: PathBuf,
        process: Option<AgentProcess>,
        reader: Box<dyn AsyncRead + Send + Unpin>,
        writer: Box<dyn AsyncWrite + Send + Unpin>,
        stderr: Option<tokio::process::ChildStderr>,
    ) -> AcpResult<(Self, SessionHandle)> {
        let (events_tx, events_rx) = mpsc::channel(config.event_buffer.max(16));
        let terminal_timeout = config.terminal_wait_timeout;
        let stderr_tail = config.stderr_tail;

        let inner = Arc::new(Inner {
            writer: Mutex::new(Some(LineWriter::new(writer))),
            pending: StdMutex::new(HashMap::new()),
            permissions: StdMutex::new(HashMap::new()),
            questions: StdMutex::new(HashMap::new()),
            next_id: AtomicI64::new(1),
            session_id: StdRwLock::new(String::new()),
            resumed: AtomicBool::new(false),
            load_requested: AtomicBool::new(false),
            capabilities: StdRwLock::new(AgentCapabilities::default()),
            initialize: StdRwLock::new(None),
            session_models: StdRwLock::new(None),
            session_modes: StdRwLock::new(None),
            session_efforts: StdRwLock::new(None),
            startup_info: StdMutex::new(None),
            events: events_tx,
            authorized: config.authorized_dirs.clone(),
            terminals: TerminalManager::new(terminal_timeout),
            process: StdMutex::new(process),
            closed: AtomicBool::new(false),
            // 句柄计数从 0 起，`AcpClient::from_inner` 负责 +1；这样任何一个
            // 构造路径都不会漏减。
            handles: AtomicUsize::new(0),
            turn: StdMutex::new(TurnState {
                running: false,
                epoch: 0,
            }),
            queued: StdMutex::new(VecDeque::new()),
            config,
            session_dir,
            cwd,
            stderr_tail: StdMutex::new(VecDeque::with_capacity(stderr_tail.max(1))),
            stdout_noise: StdMutex::new(VecDeque::new()),
            exit: StdMutex::new(None),
            started_at: Instant::now(),
        });

        // stderr 单独抽干：Agent 的诊断信息都在这，不读会把管道写满导致它卡死。
        if let Some(stderr) = stderr {
            let tail = Arc::clone(&inner);
            tokio::spawn(async move {
                drain_stderr(tail, stderr, stderr_tail).await;
            });
        }

        // 读循环只持 Weak：客户端全没了，循环自然退出，Inner 也才能 Drop。
        let reader_task_inner = Arc::downgrade(&inner);
        tokio::spawn(async move {
            reader_loop(reader_task_inner, LineReader::new(reader)).await;
        });

        // 监视子进程退出：stdout 的 EOF 可能被孙进程拖住，但进程死了就是死了。
        // 这里只记现场并立刻结束等待，真正的清理交给 `on_eof`（幂等）。
        let monitor = Arc::downgrade(&inner);
        tokio::spawn(async move {
            monitor_exit(monitor).await;
        });

        let client = Self::from_inner(&inner);

        if let Err(error) = client.handshake().await {
            // 先把现场证据取出来：`close` 之后进程会被回收，退出码与 stderr 就没了。
            // stdout 的 EOF 常常比子进程真正退出早一两拍，等它一小会儿再收尸。
            client.inner.settle_exit(EOF_SETTLE_GRACE).await;
            let error = client.inner.startup_error(error);
            client.inner.close("握手失败").await;
            return Err(error);
        }

        let session_id = read(&client.inner.session_id).clone();
        Ok((
            client,
            SessionHandle {
                events: events_rx,
                session_id,
            },
        ))
    }

    /// `initialize` → `session/new` / `session/load` → 模型/模式。
    async fn handshake(&self) -> AcpResult<()> {
        let params = InitializeParams {
            protocol_version: ACP_PROTOCOL_VERSION,
            client_capabilities: crate::protocol::ClientCapabilities::full(),
        };
        let value = serde_json::to_value(&params)?;
        let result = self
            .inner
            .request_value(
                "initialize",
                value,
                Some(self.inner.config.handshake_timeout),
            )
            .await?;
        let initialize = InitializeResult::from_value(&result)?;
        {
            *write(&self.inner.capabilities) = initialize.agent_capabilities.clone();
            *write(&self.inner.initialize) = Some(initialize);
        }

        let mcp_servers = self.inner.config.mcp_servers.clone();
        let cwd = self.inner.cwd.to_string_lossy().into_owned();
        let requested = self.inner.config.load_session_id.clone();
        self.inner
            .load_requested
            .store(requested.is_some(), Ordering::SeqCst);
        let can_load = read(&self.inner.capabilities).load_session;
        let (session, resumed) = match requested {
            // Agent 没有声明 `loadSession` 时连请求都不发：多数实现会直接回
            // -32601，白白多等一个握手超时。
            Some(session_id) if can_load => {
                match self
                    .load_session(&session_id, &cwd, mcp_servers.clone())
                    .await
                {
                    Ok(session) => (session, true),
                    Err(error) => {
                        // 会话过期 / Agent 重启 / 能力声明不准：退回新会话，
                        // 由 daemon 用 DB 历史做前置上下文（绝不静默丢上下文）。
                        eprintln!("melody.agents：session/load 失败，退回新会话：{error}");
                        (self.new_session(&cwd, mcp_servers.clone()).await?, false)
                    }
                }
            }
            Some(_) => {
                eprintln!("melody.agents：Agent 未声明 loadSession，改用 session/new + 历史种子");
                (self.new_session(&cwd, mcp_servers.clone()).await?, false)
            }
            None => (self.new_session(&cwd, mcp_servers.clone()).await?, false),
        };

        self.inner.resumed.store(resumed, Ordering::SeqCst);
        self.apply_session(&session).await;
        Ok(())
    }

    async fn new_session(
        &self,
        cwd: &str,
        mcp_servers: Vec<McpServerConfig>,
    ) -> AcpResult<SessionInfo> {
        let params = NewSessionParams {
            cwd: cwd.to_string(),
            mcp_servers,
        };
        let value = self
            .inner
            .request_value(
                "session/new",
                serde_json::to_value(&params)?,
                Some(self.inner.config.handshake_timeout),
            )
            .await?;
        self.inner.remember_startup_info(&value);
        SessionInfo::from_value(&value)
    }

    async fn load_session(
        &self,
        session_id: &str,
        cwd: &str,
        mcp_servers: Vec<McpServerConfig>,
    ) -> AcpResult<SessionInfo> {
        let params = LoadSessionParams {
            session_id: session_id.to_string(),
            cwd: cwd.to_string(),
            mcp_servers,
            meta: None,
        };
        let value = self
            .inner
            .request_value(
                "session/load",
                serde_json::to_value(&params)?,
                Some(self.inner.config.handshake_timeout),
            )
            .await?;
        self.inner.remember_startup_info(&value);
        SessionInfo::from_value(&value)
    }

    async fn apply_session(&self, session: &SessionInfo) {
        *write(&self.inner.session_id) = session.session_id.clone();
        *write(&self.inner.session_models) = session.models.clone();
        *write(&self.inner.session_modes) = session.modes.clone();
        *write(&self.inner.session_efforts) = session.efforts.clone();
        if let Some(model) = &self.inner.config.model {
            // 不支持的 Agent 会回 method_not_found，`set_model` 会在有
            // `configOptions` 时降级；仍失败也不算错误，只是没有这个能力。
            let _ = self.set_model(model).await;
        }
        if let Some(mode) = &self.inner.config.mode {
            let _ = self.set_mode(mode).await;
        }
        if let Some(effort) = &self.inner.config.effort {
            let _ = self.set_effort(effort).await;
        }
    }

    /// 当前会话 id。
    pub fn session_id(&self) -> String {
        read(&self.inner.session_id).clone()
    }

    /// 本次握手是否真的恢复了旧会话（`session/load` 成功）。
    pub fn resumed(&self) -> bool {
        self.inner.resumed.load(Ordering::SeqCst)
    }

    /// 配置里是否请求过恢复旧会话（用于区分「新会话」与「续接失败」）。
    pub fn load_requested(&self) -> bool {
        self.inner.load_requested.load(Ordering::SeqCst)
    }

    /// Agent 能力（握手后可用）。
    pub fn agent_capabilities(&self) -> AgentCapabilities {
        read(&self.inner.capabilities).clone()
    }

    /// Agent 自报的可选模型（会话建立前为 `None`）。
    pub fn session_models(&self) -> Option<SessionModels> {
        read(&self.inner.session_models).clone()
    }

    /// Agent 自报的可选模式（会话建立前为 `None`）。
    pub fn session_modes(&self) -> Option<SessionModes> {
        read(&self.inner.session_modes).clone()
    }

    /// Agent 自报的可选思考强度（不支持推理强度调节时为 `None`）。
    pub fn session_efforts(&self) -> Option<SessionEfforts> {
        read(&self.inner.session_efforts).clone()
    }

    /// 实时切换当前会话的模型（ACP `session/set_model`）。
    ///
    /// 成功后就地更新自报的 `current_model_id`：UI 的选中态与 Agent 的真实状态
    /// 不会再各说各话。不支持该方法的 Agent 若在 `configOptions` 里暴露了模型
    /// 配置项（如 `pi-acp`），自动降级为 `session/set_config_option`。
    pub async fn set_model(&self, model_id: &str) -> AcpResult<()> {
        let session_id = self.session_id();
        if session_id.is_empty() {
            return Err(AcpError::SessionClosed);
        }
        let params = json!({ "sessionId": session_id, "modelId": model_id });
        if let Err(error) = self
            .inner
            .request_value("session/set_model", params, Some(SET_OPTION_TIMEOUT))
            .await
        {
            if !error.is_method_not_found() {
                return Err(error);
            }
            let config_id = read(&self.inner.session_models)
                .as_ref()
                .and_then(|models| models.config_option_id.clone());
            let Some(config_id) = config_id else {
                return Err(error);
            };
            self.set_config_option_value(&config_id, model_id).await?;
        }
        if let Some(models) = write(&self.inner.session_models).as_mut() {
            models.current_model_id = model_id.to_string();
        }
        Ok(())
    }

    /// 实时切换当前会话的模式（ACP `session/set_mode`）。
    ///
    /// 语义同 [`Self::set_model`]：-32601 时降级到 `session/set_config_option`。
    pub async fn set_mode(&self, mode_id: &str) -> AcpResult<()> {
        let session_id = self.session_id();
        if session_id.is_empty() {
            return Err(AcpError::SessionClosed);
        }
        let params = json!({ "sessionId": session_id, "modeId": mode_id });
        if let Err(error) = self
            .inner
            .request_value("session/set_mode", params, Some(SET_OPTION_TIMEOUT))
            .await
        {
            if !error.is_method_not_found() {
                return Err(error);
            }
            let config_id = read(&self.inner.session_modes)
                .as_ref()
                .and_then(|modes| modes.config_option_id.clone());
            let Some(config_id) = config_id else {
                return Err(error);
            };
            self.set_config_option_value(&config_id, mode_id).await?;
        }
        if let Some(modes) = write(&self.inner.session_modes).as_mut() {
            modes.current_mode_id = mode_id.to_string();
        }
        Ok(())
    }

    /// 实时切换当前会话的思考强度。
    ///
    /// ACP 没有独立的 `session/set_*` 方法：Agent 在 `configOptions` 里报出
    /// `category = "thought_level"` 的项（如 codex-acp 的 `reasoning_effort`），
    /// 这里直接走 `session/set_config_option`。
    pub async fn set_effort(&self, effort_id: &str) -> AcpResult<()> {
        let config_id = read(&self.inner.session_efforts)
            .as_ref()
            .and_then(|efforts| efforts.config_option_id.clone())
            .ok_or_else(|| {
                AcpError::protocol("该 Agent 没有暴露思考强度配置项（configOptions）")
            })?;
        self.set_config_option_value(&config_id, effort_id).await?;
        if let Some(efforts) = write(&self.inner.session_efforts).as_mut() {
            efforts.current_effort_id = effort_id.to_string();
        }
        Ok(())
    }

    /// 调用 `session/set_config_option`（ACP v1 的通用配置切换）。
    async fn set_config_option_value(&self, config_id: &str, value: &str) -> AcpResult<()> {
        let session_id = self.session_id();
        if session_id.is_empty() {
            return Err(AcpError::SessionClosed);
        }
        let params = json!({
            "sessionId": session_id,
            "configId": config_id,
            "value": value,
        });
        self.inner
            .request_value(
                "session/set_config_option",
                params,
                Some(SET_OPTION_TIMEOUT),
            )
            .await
            .map(|_| ())
    }

    /// 完整握手结果。
    pub fn initialize_result(&self) -> Option<InitializeResult> {
        read(&self.inner.initialize).clone()
    }

    /// 子进程 pid（内存双工模式下为 `None`）。
    pub fn pid(&self) -> Option<u32> {
        lock(&self.inner.process)
            .as_ref()
            .map(AgentProcess::group_id)
    }

    /// 会话是否已关闭。
    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::SeqCst)
    }

    /// Agent 的 stderr 尾巴（诊断用）。
    pub fn stderr_tail(&self) -> Vec<String> {
        lock(&self.inner.stderr_tail).iter().cloned().collect()
    }

    /// 会话目录（`<config_dir>/sessions/<id>/`）。
    pub fn session_dir(&self) -> &Path {
        &self.inner.session_dir
    }

    /// 会话已存活多久（诊断用）。
    pub fn uptime(&self) -> Duration {
        self.inner.started_at.elapsed()
    }

    /// 当前回合是否在运行。
    pub fn is_running(&self) -> bool {
        self.inner.turn_running()
    }

    /// 发一个回合，等它结束。
    ///
    /// 回合结束后会自动把排队的 steer 当作下一个 prompt 发出去（见
    /// [`Inner::schedule_queued_drain`]）。
    pub async fn prompt(&self, parts: Vec<PromptPart>) -> AcpResult<PromptOutcome> {
        if parts.is_empty() {
            return Err(AcpError::config("prompt 不能为空"));
        }
        let epoch = self.inner.begin_turn()?;
        let outcome = self.execute_turn(parts).await;
        self.inner.finish_turn(epoch);
        self.inner.schedule_queued_drain();
        outcome
    }

    /// 回合执行体（不含「占位/收尾/队列调度」，避免 async 递归把 Future 变成
    /// 无限类型 —— 排队的 steer 只能调用它，不能调用 `prompt`）。
    async fn execute_turn(&self, parts: Vec<PromptPart>) -> AcpResult<PromptOutcome> {
        let started = Instant::now();
        let result = self.inner.send_prompt(&parts, None).await;
        match result {
            Ok(response) => {
                let stop_reason = response.stop_reason.clone();
                let usage = response.usage;
                if let Some(usage) = usage {
                    self.inner.emit(SessionEvent::Usage { usage }).await;
                }
                self.inner
                    .emit(SessionEvent::TurnFinished {
                        stop_reason: stop_reason.clone(),
                        usage,
                    })
                    .await;
                Ok(PromptOutcome {
                    stop_reason,
                    usage,
                    duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                    response,
                })
            }
            Err(error) => {
                self.inner
                    .emit(SessionEvent::Error {
                        message: error.to_string(),
                        fatal: error.is_fatal(),
                    })
                    .await;
                Err(error)
            }
        }
    }

    /// 运行中插话。
    pub async fn steer(&self, text: String) -> AcpResult<SteerOutcome> {
        if text.trim().is_empty() {
            return Err(AcpError::config("steer 文本不能为空"));
        }
        if !self.inner.turn_running() {
            return Ok(SteerOutcome::NotRunning);
        }
        if self.inner.allows_concurrent_prompt() {
            let request_id = self
                .inner
                .send_prompt_background(&[PromptPart::Text(text)], Some(json!({ "steer": true })))
                .await?;
            return Ok(SteerOutcome::Delivered { request_id });
        }
        let position = {
            let mut queued = lock(&self.inner.queued);
            queued.push_back(text);
            queued.len()
        };
        Ok(SteerOutcome::Queued { position })
    }

    /// 取消当前回合。宽限期内没结束就杀掉整个进程组。
    pub async fn cancel(&self) -> AcpResult<()> {
        let epoch = self.inner.current_turn_epoch()?;
        let session_id = self.session_id();
        self.inner
            .send_notification("session/cancel", json!({ "sessionId": session_id }))
            .await?;

        let inner = Arc::clone(&self.inner);
        let grace = inner.config.cancel_grace;
        tokio::spawn(async move {
            tokio::time::sleep(grace).await;
            if inner.turn_still_running(epoch) {
                inner
                    .emit(SessionEvent::Error {
                        message: format!(
                            "Agent 在 {} 秒内没有响应取消，已强制结束进程组",
                            grace.as_secs()
                        ),
                        fatal: true,
                    })
                    .await;
                inner.terminate_process();
                // 进程都没了，不会再有响应：把所有等待者放掉，避免 prompt 永久悬挂。
                inner.fail_pending("Agent 已被强制结束，当前回合没有响应");
                lock(&inner.questions).clear();
                inner.finish_turn(epoch);
                inner
                    .emit(SessionEvent::TurnFinished {
                        stop_reason: StopReason::Cancelled,
                        usage: None,
                    })
                    .await;
            }
        });
        Ok(())
    }

    /// 回传审批结果。
    pub async fn respond_permission(&self, request_id: RpcId, option_id: String) -> AcpResult<()> {
        self.respond_permission_outcome(request_id, PermissionOutcome::Selected { option_id })
            .await
    }

    /// 回传审批结论（允许/拒绝/取消）。
    pub async fn respond_permission_outcome(
        &self,
        request_id: RpcId,
        outcome: PermissionOutcome,
    ) -> AcpResult<()> {
        let sender = lock(&self.inner.permissions).remove(&request_id);
        let Some(sender) = sender else {
            return Err(AcpError::protocol(format!(
                "审批请求 {} 不存在（可能已超时或已回传）",
                request_id.display()
            )));
        };
        sender.send(outcome).map_err(|_| {
            AcpError::protocol(format!("审批请求 {} 的等待方已结束", request_id.display()))
        })
    }

    /// 回传结构化提问的答复。
    ///
    /// 只有 `Accept` 会带 `content`；`Decline` / `Cancel` 只回动作。
    pub async fn respond_question(
        &self,
        request_id: RpcId,
        action: QuestionAction,
        content: Option<Map<String, Value>>,
    ) -> AcpResult<()> {
        let sender = lock(&self.inner.questions).remove(&request_id);
        let Some(sender) = sender else {
            return Err(AcpError::protocol(format!(
                "提问请求 {} 不存在（可能已超时或已回传）",
                request_id.display()
            )));
        };
        let reply = QuestionReply { action, content };
        sender.send(reply).map_err(|_| {
            AcpError::protocol(format!("提问请求 {} 的等待方已结束", request_id.display()))
        })
    }

    /// 分叉会话：优先 `session/fork`，不支持则复制 transcript + `session/load`，
    /// 再不行就新会话 + 摘要种子（并把用了哪条路径返回给调用方）。
    pub async fn fork(&self, options: &ForkOptions) -> AcpResult<ForkOutcome> {
        let session_id = self.session_id();
        let params = json!({
            "sessionId": session_id,
            "cwd": self.inner.cwd.to_string_lossy(),
            "mcpServers": self.inner.config.mcp_servers,
        });
        match self
            .inner
            .request_value(
                "session/fork",
                params,
                Some(self.inner.config.handshake_timeout),
            )
            .await
        {
            Ok(value) => {
                let session = SessionInfo::from_value(&value)?;
                self.apply_session(&session).await;
                Ok(ForkOutcome {
                    session_id: session.session_id,
                    method: ForkMethod::Native,
                    seed_prompt: None,
                })
            }
            Err(error) if error.is_method_not_found() => self.fork_fallback(options).await,
            Err(error) => Err(error),
        }
    }

    async fn fork_fallback(&self, options: &ForkOptions) -> AcpResult<ForkOutcome> {
        let new_id = generate_session_id();
        if let Some(source) = &options.external_path {
            if source.is_file() {
                let directory = self.inner.config.config_dir.join("sessions").join(&new_id);
                if let Err(error) = std::fs::create_dir_all(&directory) {
                    return Err(AcpError::Config {
                        detail: format!("无法创建分叉会话目录：{error}"),
                    });
                }
                let extension = source
                    .extension()
                    .map(|value| value.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "jsonl".to_string());
                let copy = directory.join(format!("transcript.{extension}"));
                if let Err(error) = std::fs::copy(source, &copy) {
                    return Err(AcpError::Config {
                        detail: format!("无法复制会话记录：{error}"),
                    });
                }
                let params = LoadSessionParams {
                    session_id: new_id.clone(),
                    cwd: self.inner.cwd.to_string_lossy().into_owned(),
                    mcp_servers: self.inner.config.mcp_servers.clone(),
                    meta: Some(json!({ "externalPath": copy.to_string_lossy() })),
                };
                // 加载失败就继续降级：宁可给摘要，也不要让分叉整个失败。
                if let Ok(value) = self
                    .inner
                    .request_value(
                        "session/load",
                        serde_json::to_value(&params)?,
                        Some(self.inner.config.handshake_timeout),
                    )
                    .await
                {
                    let session = SessionInfo::from_value(&value).unwrap_or_default();
                    let session_id = if session.session_id.is_empty() {
                        new_id.clone()
                    } else {
                        session.session_id.clone()
                    };
                    *write(&self.inner.session_id) = session_id.clone();
                    return Ok(ForkOutcome {
                        session_id,
                        method: ForkMethod::LoadedCopy,
                        seed_prompt: None,
                    });
                }
            }
        }

        // 最后一档：新会话 + 摘要种子。
        let params = NewSessionParams {
            cwd: self.inner.cwd.to_string_lossy().into_owned(),
            mcp_servers: self.inner.config.mcp_servers.clone(),
        };
        let value = self
            .inner
            .request_value(
                "session/new",
                serde_json::to_value(&params)?,
                Some(self.inner.config.handshake_timeout),
            )
            .await?;
        self.inner.remember_startup_info(&value);
        let session = SessionInfo::from_value(&value)?;
        *write(&self.inner.session_id) = session.session_id.clone();
        let seed = options.seed.clone();
        if options.auto_seed {
            if let Some(seed) = &seed {
                let _ = self.prompt(vec![PromptPart::Text(seed.clone())]).await;
            }
        }
        Ok(ForkOutcome {
            session_id: session.session_id,
            method: ForkMethod::NewSessionWithSeed,
            seed_prompt: seed,
        })
    }

    /// 主动关闭会话：杀掉进程组、关闭终端、拒绝所有等待中的请求。
    pub async fn shutdown(&self) -> AcpResult<()> {
        if self.inner.turn_running() {
            let session_id = self.session_id();
            let _ = self
                .inner
                .send_notification("session/cancel", json!({ "sessionId": session_id }))
                .await;
        }
        self.inner.close("客户端关闭会话").await;
        Ok(())
    }
}

impl Drop for AcpClient {
    fn drop(&mut self) {
        // 最后一个句柄消失 → 立刻同步杀进程组（Drop 里不能 await）。
        if self.inner.handles.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.inner.terminate_now();
        }
    }
}

// ── Inner 的实现 ───────────────────────────────────────────────────────────

impl Inner {
    /// 把「不知道为什么失败」的握手错误包装成带现场证据的 [`AcpError::Startup`]。
    ///
    /// 只包装超时 / 连接关闭 / 进程早退（以及已经退出的任意错误）：协议错误与
    /// `method_not_found` 本身说明了问题，保持原样，调用方的能力降级判断不受影响。
    /// 等子进程真正退出（最多 `grace`），把退出状态记进现场证据。
    ///
    /// 只用于握手失败的收尾：这里多等几百毫秒能换来「退出码 3 + stderr」而不是
    /// 一句「连接已关闭」。进程还活着（例如真的超时）时到点就返回。
    async fn settle_exit(&self, grace: Duration) {
        if lock(&self.exit).is_some() {
            return;
        }
        let deadline = tokio::time::Instant::now() + grace;
        loop {
            let status = {
                let mut process = lock(&self.process);
                match process.as_mut() {
                    Some(process) => process.try_wait().ok().flatten(),
                    None => return,
                }
            };
            if let Some(status) = status {
                *lock(&self.exit) = Some(ExitRecord::from_status(&status));
                return;
            }
            if tokio::time::Instant::now() >= deadline {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn startup_error(&self, error: AcpError) -> AcpError {
        // 握手阶段的所有失败都算「启动失败」：调用方要的是一段能直接展示的
        // 现场证据，而不是 `TransportClosed` 这种不解释原因的结论。
        if matches!(
            error,
            AcpError::Startup(_) | AcpError::Spawn { .. } | AcpError::Config { .. }
        ) {
            return error;
        }
        let mut exit = *lock(&self.exit);
        if exit.is_none() {
            // 进程可能刚死、监视任务还没轮到 50ms 那一拍：就地收一次尸，
            // 否则用户看到的是「连接关闭」而不是「退出码 3」。
            if let Ok(mut process) = self.process.lock() {
                if let Some(process) = process.as_mut() {
                    if let Ok(Some(status)) = process.try_wait() {
                        let record = ExitRecord::from_status(&status);
                        exit = Some(record);
                        *lock(&self.exit) = Some(record);
                    }
                }
            }
        }
        // `fail_pending` 贴进来的消息已经含 stderr，只用第一行，避免下面重复一遍。
        let reason = match &error {
            AcpError::Rpc { message, .. } if exit.is_some() => {
                message.lines().next().unwrap_or(message).trim().to_string()
            }
            other => other.to_string(),
        };
        AcpError::startup(
            self.config.preset.launch_command().display(),
            reason,
            exit.map(|record| record.describe()),
            self.stderr_lines(),
            self.noise_lines(),
        )
    }

    /// stderr 尾部（原样，空行也留着：很多 CLI 用空行分隔错误块）。
    fn stderr_lines(&self) -> Vec<String> {
        lock(&self.stderr_tail).iter().cloned().collect()
    }

    /// 早期非 JSON-RPC 输出。
    fn noise_lines(&self) -> Vec<String> {
        lock(&self.stdout_noise).iter().cloned().collect()
    }

    /// 记一行「不是 JSON-RPC 帧」的输出，供握手失败时展示。
    fn record_noise(&self, line: &str) -> String {
        let trimmed = line.trim();
        let clipped: String = trimmed.chars().take(STDOUT_NOISE_LINE_CHARS).collect();
        let mut noise = lock(&self.stdout_noise);
        if noise.len() >= STDOUT_NOISE_TAIL {
            noise.pop_front();
        }
        noise.push_back(clipped.clone());
        clipped
    }
    fn next_request_id(&self) -> RpcId {
        RpcId::Number(self.next_id.fetch_add(1, Ordering::SeqCst))
    }

    async fn send_frame(&self, frame: &RpcMessage) -> AcpResult<()> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(AcpError::SessionClosed);
        }
        let line = frame.to_line()?;
        let mut guard = self.writer.lock().await;
        let Some(writer) = guard.as_mut() else {
            return Err(AcpError::SessionClosed);
        };
        writer.write_line(&line).await
    }

    async fn send_notification(&self, method: &str, params: Value) -> AcpResult<()> {
        self.send_frame(&RpcMessage::notification(method, Some(params)))
            .await
    }

    async fn request_value(
        &self,
        method: &'static str,
        params: Value,
        timeout: Option<Duration>,
    ) -> AcpResult<Value> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(AcpError::SessionClosed);
        }
        let id = self.next_request_id();
        let (sender, receiver) = oneshot::channel();
        lock(&self.pending).insert(id.clone(), sender);
        let frame = RpcMessage::request(id.clone(), method, Some(params));
        if let Err(error) = self.send_frame(&frame).await {
            lock(&self.pending).remove(&id);
            return Err(error);
        }

        let received = match timeout {
            Some(duration) => match tokio::time::timeout(duration, receiver).await {
                Ok(received) => received,
                Err(_) => {
                    lock(&self.pending).remove(&id);
                    return Err(AcpError::Timeout {
                        operation: static_operation(method),
                        seconds: duration.as_secs().max(1),
                    });
                }
            },
            None => receiver.await,
        };
        match received {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => Err(map_rpc_error(method, error)),
            Err(_) => Err(AcpError::TransportClosed),
        }
    }

    /// 发一个后台请求（不等待响应，但消费它以免 pending 泄漏）。
    async fn send_prompt_background(
        self: &Arc<Self>,
        parts: &[PromptPart],
        meta: Option<Value>,
    ) -> AcpResult<RpcId> {
        let mut params = self.prompt_params(parts);
        if let Some(meta) = meta {
            params["_meta"] = meta;
        }
        let id = self.next_request_id();
        let (sender, receiver) = oneshot::channel();
        lock(&self.pending).insert(id.clone(), sender);
        let frame = RpcMessage::request(id.clone(), "session/prompt", Some(params));
        if let Err(error) = self.send_frame(&frame).await {
            lock(&self.pending).remove(&id);
            return Err(error);
        }
        let inner = Arc::clone(self);
        tokio::spawn(async move {
            if let Ok(Err(error)) = receiver.await {
                inner
                    .emit(SessionEvent::Error {
                        message: format!(
                            "运行中插话（steer）失败：[{}] {}",
                            error.code, error.message
                        ),
                        fatal: false,
                    })
                    .await;
            }
        });
        Ok(id)
    }

    fn prompt_params(&self, parts: &[PromptPart]) -> Value {
        let blocks: Vec<Value> = parts
            .iter()
            .map(|part| serde_json::to_value(part.to_content_block()).unwrap_or(Value::Null))
            .collect();
        json!({
            "sessionId": self.session_id(),
            "prompt": blocks,
        })
    }

    fn session_id(&self) -> String {
        read(&self.session_id).clone()
    }

    async fn send_prompt(
        &self,
        parts: &[PromptPart],
        meta: Option<Value>,
    ) -> AcpResult<PromptResponse> {
        let mut params = self.prompt_params(parts);
        if let Some(meta) = meta {
            params["_meta"] = meta;
        }
        let value = self
            .request_value("session/prompt", params, self.config.turn_timeout)
            .await?;
        Ok(PromptResponse::from_value(&value))
    }

    fn begin_turn(&self) -> AcpResult<u64> {
        let mut turn = lock(&self.turn);
        if turn.running {
            return Err(AcpError::TurnInProgress);
        }
        turn.running = true;
        turn.epoch = turn.epoch.wrapping_add(1);
        Ok(turn.epoch)
    }

    /// 在回合仍运行时登记提问等待者；回合一结束就登记失败（返回 false），
    /// 避免「提问请求与回合结束并发」时把 waiter 留到一个再也不会被清理的表里。
    fn register_question(&self, request_id: RpcId, sender: oneshot::Sender<QuestionReply>) -> bool {
        let turn = lock(&self.turn);
        if !turn.running {
            return false;
        }
        lock(&self.questions).insert(request_id, sender);
        true
    }

    fn finish_turn(&self, epoch: u64) {
        let mut turn = lock(&self.turn);
        if turn.epoch == epoch {
            turn.running = false;
            drop(turn);
            // 回合已结束：Agent 不会再等这张表单的答复，清掉等待项让反向请求
            // 处理任务按 Cancel 收尾，不留永久挂起的等待者。
            lock(&self.questions).clear();
        }
    }

    fn turn_running(&self) -> bool {
        lock(&self.turn).running
    }

    /// 记住 pi-acp 在 `session/new` / `session/load` 响应里声明的启动横幅原文。
    fn remember_startup_info(&self, response: &Value) {
        let info = response
            .pointer("/_meta/piAcp/startupInfo")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_string);
        *lock(&self.startup_info) = info;
    }

    /// 正文块与已声明的启动横幅原文完全一致时丢弃一次（只丢一次，避免误伤后续回答）。
    fn consume_startup_info(&self, text: &str) -> bool {
        let mut startup = lock(&self.startup_info);
        if startup.as_deref() == Some(text) {
            *startup = None;
            return true;
        }
        false
    }

    fn current_turn_epoch(&self) -> AcpResult<u64> {
        let turn = lock(&self.turn);
        if !turn.running {
            return Err(AcpError::NotRunning);
        }
        Ok(turn.epoch)
    }

    fn turn_still_running(&self, epoch: u64) -> bool {
        let turn = lock(&self.turn);
        turn.running && turn.epoch == epoch
    }

    fn allows_concurrent_prompt(&self) -> bool {
        self.config
            .concurrent_prompt
            .unwrap_or_else(|| read(&self.capabilities).steer)
    }

    /// 当前回合结束后，把排队的 steer 一条条当作新 prompt 发出去。
    ///
    /// 故意写成**同步**函数：它派生出的任务只调用 `execute_turn`（不调用
    /// `prompt`），从而避免 `prompt → 调度 → prompt` 的 async 递归把 Future
    /// 变成无限类型。
    fn schedule_queued_drain(self: &Arc<Self>) {
        let next = lock(&self.queued).pop_front();
        let Some(text) = next else {
            return;
        };
        let inner = Arc::clone(self);
        // 后台发送：调用方（原 prompt）已经返回，不该再被排队消息拖住。
        // `from_inner` 会把句柄计数 +1，因此这条排队消息发送期间进程不会被
        // 回收；任务结束 Drop 时计数自动减 1。
        tokio::spawn(async move {
            let handle = AcpClient::from_inner(&inner);
            if let Ok(epoch) = handle.inner.begin_turn() {
                let _ = handle.execute_turn(vec![PromptPart::Text(text)]).await;
                handle.inner.finish_turn(epoch);
            }
            // 队列里可能还有下一条。
            handle.inner.schedule_queued_drain();
        });
    }

    async fn emit(&self, event: SessionEvent) {
        // 接收端（daemon）如果已经退出，事件直接丢弃即可 —— 这是正常关闭路径。
        let _ = self.events.send(event).await;
    }

    async fn dispatch(self: &Arc<Self>, frame: RpcMessage) {
        match frame {
            RpcMessage::Response { id, result, error } => {
                let sender = lock(&self.pending).remove(&id);
                let Some(sender) = sender else {
                    // 无人等待的响应（重复响应或已超时）静默丢弃。
                    return;
                };
                let outcome = match (result, error) {
                    (_, Some(error)) => Err(error),
                    (Some(value), None) => Ok(value),
                    (None, None) => Ok(Value::Null),
                };
                let _ = sender.send(outcome);
            }
            RpcMessage::Notification { method, params } => {
                if method == "session/update" {
                    self.handle_session_update(params.unwrap_or(Value::Null))
                        .await;
                }
            }
            RpcMessage::Request { id, method, params } => {
                // 反向请求一律派生任务：terminal/wait_for_exit 可能挂几分钟，
                // 卡在读循环里会让同一时间到达的 cancel 响应读不出去。
                let inner = Arc::clone(self);
                let params = params.unwrap_or(Value::Null);
                tokio::spawn(async move {
                    inner.handle_reverse_request(id, method, params).await;
                });
            }
        }
    }

    async fn handle_session_update(&self, params: Value) {
        let update = params.get("update").cloned().unwrap_or(Value::Null);
        match crate::protocol::SessionUpdate::from_value(&update) {
            crate::protocol::SessionUpdate::AgentMessageChunk { content } => {
                let text = content.text().unwrap_or_default().to_string();
                if text.is_empty() {
                    return;
                }
                // pi-acp 在 `session/new` 响应里声明了启动横幅原文
                // （`_meta.piAcp.startupInfo`），并用 `setTimeout(..., 0)` 在响应
                // 之后推送。首轮 prompt 可能先于横幅帧发出，此时 `turn_running()`
                // 已为 true；按原文精确丢弃一次，不依赖到达时机。
                if self.consume_startup_info(&text) {
                    return;
                }
                // 没有声明原文的 Agent：正式回答只可能落在回合内。pi-acp 0.0.35
                // 在 `session/new` 之后、任何 `session/prompt` 之前会推一条约 5KB
                // 的启动横幅（`pi v1.8.0` + `## Skills` / `## Extensions` 的绝对
                // 路径清单），帧类型仍是 `agent_message_chunk`。它不是回答：这里
                // 直接丢弃，否则会被当成助手正文铺满聊天屏并混进首轮回答。
                if !self.turn_running() {
                    return;
                }
                self.emit(SessionEvent::ContentDelta { text, raw: content })
                    .await;
            }
            crate::protocol::SessionUpdate::AgentThoughtChunk { content } => {
                // 同上：回合外的思考块只是启动期输出，不进聊天流。
                if !self.turn_running() {
                    return;
                }
                let text = content.text().unwrap_or_default().to_string();
                if !text.is_empty() {
                    self.emit(SessionEvent::ThoughtDelta { text, raw: content })
                        .await;
                }
            }
            // 用户输入的本地回显由 UI 自己负责，不重复推。
            crate::protocol::SessionUpdate::UserMessageChunk { .. } => {}
            crate::protocol::SessionUpdate::ToolCall { tool_call } => {
                self.emit(SessionEvent::ToolCall { tool_call }).await;
            }
            crate::protocol::SessionUpdate::ToolCallUpdate { update } => {
                self.emit(SessionEvent::ToolCallUpdate { update }).await;
            }
            crate::protocol::SessionUpdate::Plan { entries } => {
                self.emit(SessionEvent::Plan { entries }).await;
            }
            crate::protocol::SessionUpdate::AvailableCommandsUpdate { commands } => {
                self.emit(SessionEvent::CommandsUpdated { commands }).await;
            }
            crate::protocol::SessionUpdate::CurrentModeUpdate { current_mode_id } => {
                self.emit(SessionEvent::ModeChanged {
                    mode_id: current_mode_id,
                })
                .await;
            }
            crate::protocol::SessionUpdate::ConfigOptionUpdate { raw } => {
                // 部分 Agent 用 config_option_update 传用量。
                if let Some(usage) = raw.get("usage") {
                    self.emit(SessionEvent::Usage {
                        usage: Usage::from_value(usage),
                    })
                    .await;
                }
            }
            crate::protocol::SessionUpdate::Unknown { .. } => {}
        }
    }

    async fn handle_reverse_request(self: &Arc<Self>, id: RpcId, method: String, params: Value) {
        let result = match method.as_str() {
            "session/request_permission" => {
                self.handle_permission_request(id.clone(), params).await
            }
            "elicitation/create" | "elicitation/request" => {
                self.handle_question_request(id.clone(), params).await
            }
            "fs/read_text_file" => self.handle_read_text_file(params).await,
            "fs/write_text_file" => self.handle_write_text_file(params).await,
            "terminal/create" => self.handle_terminal_create(params).await,
            "terminal/output" => self.handle_terminal_output(params).await,
            "terminal/wait_for_exit" => self.handle_terminal_wait(params).await,
            "terminal/kill" => self.handle_terminal_kill(params).await,
            "terminal/release" => self.handle_terminal_release(params).await,
            _ => Err(AcpError::MethodNotFound { method }),
        };

        let response = match result {
            Ok(value) => RpcMessage::success(id, value),
            Err(error) => {
                let code = if error.is_method_not_found() {
                    METHOD_NOT_FOUND
                } else {
                    INTERNAL_ERROR
                };
                RpcMessage::failure(id, RpcErrorObject::new(code, error.to_string()))
            }
        };
        let _ = self.send_frame(&response).await;
    }

    async fn handle_permission_request(
        &self,
        request_id: RpcId,
        params: Value,
    ) -> AcpResult<Value> {
        let request = PermissionRequest::from_params(&params);
        let outcome = match &self.config.permission_policy {
            PermissionPolicy::AutoSelect(option_id) => PermissionOutcome::Selected {
                option_id: option_id.clone(),
            },
            PermissionPolicy::AutoDeny => PermissionOutcome::Cancelled,
            PermissionPolicy::Ask => {
                let (sender, receiver) = oneshot::channel();
                lock(&self.permissions).insert(request_id.clone(), sender);
                self.emit(SessionEvent::PermissionRequest {
                    request_id: request_id.clone(),
                    request,
                })
                .await;
                match self.config.turn_timeout {
                    Some(duration) => match tokio::time::timeout(duration, receiver).await {
                        Ok(Ok(outcome)) => outcome,
                        // 超时或等待方消失：按取消处理，Agent 会自己决定是否中止。
                        _ => PermissionOutcome::Cancelled,
                    },
                    None => match receiver.await {
                        Ok(outcome) => outcome,
                        Err(_) => PermissionOutcome::Cancelled,
                    },
                }
            }
        };
        Ok(json!({ "outcome": outcome.to_value() }))
    }

    /// 处理 `elicitation/create`（`mode: "form"`）结构化提问：解析表单 → 发
    /// [`SessionEvent::QuestionRequest`] → 等 `respond_question`。不认识的表单
    /// （url 模式、非法 schema）按 `decline` 回，避免 Agent 的回合永久挂起。
    async fn handle_question_request(&self, request_id: RpcId, params: Value) -> AcpResult<Value> {
        let Some(request) = QuestionRequest::from_params(&params) else {
            return Ok(QuestionAction::Decline.response(None));
        };
        let (sender, receiver) = oneshot::channel();
        if !self.register_question(request_id.clone(), sender) {
            // 回合已经结束（或还没开始）：Agent 不会再等这张表单。
            return Ok(QuestionAction::Cancel.response(None));
        }
        self.emit(SessionEvent::QuestionRequest {
            request_id: request_id.clone(),
            request,
        })
        .await;
        let reply = match self.config.turn_timeout {
            Some(duration) => match tokio::time::timeout(duration, receiver).await {
                Ok(Ok(reply)) => reply,
                // 超时或等待方消失：按取消处理，并清掉残留的等待项。
                _ => {
                    let _ = lock(&self.questions).remove(&request_id);
                    QuestionReply::from_action(QuestionAction::Cancel)
                }
            },
            None => match receiver.await {
                Ok(reply) => reply,
                Err(_) => QuestionReply::from_action(QuestionAction::Cancel),
            },
        };
        Ok(reply.to_value())
    }

    async fn handle_read_text_file(&self, params: Value) -> AcpResult<Value> {
        let path = params
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| AcpError::protocol("`fs/read_text_file` 缺少 `path`"))?;
        let resolved = self.authorized.resolve_for_read(path)?;
        let content = tokio::fs::read_to_string(&resolved).await?;
        let line = params.get("line").and_then(Value::as_u64);
        let limit = params.get("limit").and_then(Value::as_u64);
        let content = slice_lines(&content, line, limit);
        Ok(json!({ "content": content }))
    }

    async fn handle_write_text_file(&self, params: Value) -> AcpResult<Value> {
        let path = params
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| AcpError::protocol("`fs/write_text_file` 缺少 `path`"))?;
        let content = params
            .get("content")
            .and_then(Value::as_str)
            .ok_or_else(|| AcpError::protocol("`fs/write_text_file` 缺少 `content`"))?;
        let resolved = self.authorized.resolve_for_write(path)?;
        if let Some(parent) = resolved.parent() {
            if !parent.exists() && self.authorized.contains(parent) {
                tokio::fs::create_dir_all(parent).await?;
            }
        }
        tokio::fs::write(&resolved, content).await?;
        Ok(Value::Null)
    }

    async fn handle_terminal_create(&self, params: Value) -> AcpResult<Value> {
        let request = TerminalCreateRequest::from_params(&params)?;
        let terminal_id = self
            .terminals
            .create(request, &self.cwd, &self.authorized)
            .await?;
        Ok(json!({ "terminalId": terminal_id }))
    }

    async fn handle_terminal_output(&self, params: Value) -> AcpResult<Value> {
        let terminal_id = terminal_id_of(&params)?;
        let output = self.terminals.output(&terminal_id).await?;
        let mut value = json!({
            "output": output.output,
            "truncated": output.truncated,
        });
        if let Some(exit) = output.exit_status {
            value["exitStatus"] = exit.to_value();
        }
        Ok(value)
    }

    async fn handle_terminal_wait(&self, params: Value) -> AcpResult<Value> {
        let terminal_id = terminal_id_of(&params)?;
        let exit: ExitInfo = self.terminals.wait_for_exit(&terminal_id).await?;
        Ok(exit.to_value())
    }

    async fn handle_terminal_kill(&self, params: Value) -> AcpResult<Value> {
        let terminal_id = terminal_id_of(&params)?;
        self.terminals.kill(&terminal_id).await?;
        Ok(Value::Null)
    }

    async fn handle_terminal_release(&self, params: Value) -> AcpResult<Value> {
        let terminal_id = terminal_id_of(&params)?;
        self.terminals.release(&terminal_id).await?;
        Ok(Value::Null)
    }

    /// 读端结束（进程退出或管道断开）。
    async fn on_eof(&self, reason: &str) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let tail = {
            let tail = lock(&self.stderr_tail);
            tail.iter().cloned().collect::<Vec<_>>().join("\n")
        };
        let message = if tail.trim().is_empty() {
            reason.to_string()
        } else {
            format!("{reason}\nAgent stderr 末尾：\n{tail}")
        };

        // 1. 所有等待中的请求一起失败，避免 prompt 永远挂着。
        self.fail_pending(&message);
        // 2. 审批等待者也一起放掉（按取消处理）；提问等待者同样放掉。
        lock(&self.permissions).clear();
        lock(&self.questions).clear();
        // 3. 结束回合。
        let was_running = {
            let mut turn = lock(&self.turn);
            let running = turn.running;
            turn.running = false;
            running
        };
        // 4. 终端与进程组。先等它自己退：能拿到真实退出码，别一上来就按信号杀。
        self.settle_exit(EOF_SETTLE_GRACE).await;
        self.terminals.shutdown().await;
        self.terminate_process();
        // 5. 事件。
        if was_running {
            self.emit(SessionEvent::TurnFinished {
                stop_reason: StopReason::Cancelled,
                usage: None,
            })
            .await;
        }
        self.emit(SessionEvent::Error {
            message,
            fatal: true,
        })
        .await;
    }

    /// 把所有等待中的请求一起失败（进程已死/会话已关时的统一出口）。
    fn fail_pending(&self, reason: &str) {
        let pending: Vec<_> = lock(&self.pending)
            .drain()
            .map(|(_, sender)| sender)
            .collect();
        for sender in pending {
            let _ = sender.send(Err(RpcErrorObject::new(INTERNAL_ERROR, reason.to_string())));
        }
    }

    /// 关闭会话（幂等）。
    async fn close(&self, reason: &str) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        {
            let mut guard = self.writer.lock().await;
            if let Some(mut writer) = guard.take() {
                let _ = writer.close().await;
            }
        }
        self.fail_pending(reason);
        lock(&self.permissions).clear();
        lock(&self.questions).clear();
        lock(&self.queued).clear();
        {
            let mut turn = lock(&self.turn);
            turn.running = false;
        }
        self.terminals.shutdown().await;
        self.terminate_process();
    }

    /// 立刻杀进程组（同步，可在 Drop 里调用）。
    fn terminate_now(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.terminate_process();
        // 终端进程也一起收掉：会话没了，它们没有存在的理由。
        self.terminals.terminate_all_now();
    }

    fn terminate_process(&self) {
        if let Some(mut process) = lock(&self.process).take() {
            // 自然退出：趁还没被收走，把退出状态记进现场证据。
            if lock(&self.exit).is_none() {
                if let Ok(Some(status)) = process.try_wait() {
                    *lock(&self.exit) = Some(ExitRecord::from_status(&status));
                }
            }
            process.terminate_group();
        }
    }
}

// ── 读循环与 stderr ────────────────────────────────────────────────────────

/// 每 50ms 看一眼子进程还在不在；退出就记现场并立刻结束等待。
///
/// 只持 `Weak`：客户端全没了任务自己结束，绝不延长 `Inner` 的生命。
async fn monitor_exit(inner: Weak<Inner>) {
    loop {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let Some(inner) = inner.upgrade() else {
            return;
        };
        let status = {
            let mut process = lock(&inner.process);
            let Some(process) = process.as_mut() else {
                // 进程已被 `close` / `shutdown` 收走：这不是异常退出。
                return;
            };
            match process.try_wait() {
                Ok(status) => status,
                Err(_) => return,
            }
        };
        let Some(status) = status else {
            continue;
        };
        let record = ExitRecord::from_status(&status);
        *lock(&inner.exit) = Some(record);
        inner
            .on_eof(&format!("Agent 进程已退出（{}）", record.describe()))
            .await;
        return;
    }
}

async fn reader_loop(inner: Weak<Inner>, mut reader: LineReader) {
    loop {
        match reader.read_line().await {
            Ok(FrameLine::Line(line)) => {
                let Some(inner) = inner.upgrade() else {
                    return;
                };
                match RpcMessage::parse_line(&line) {
                    Ok(frame) => inner.dispatch(frame).await,
                    Err(error) => {
                        let noise = inner.record_noise(&line);
                        inner
                            .emit(SessionEvent::Error {
                                message: format!("收到非法 JSON-RPC 帧：{error}（原文：{noise}）"),
                                fatal: false,
                            })
                            .await;
                    }
                }
            }
            Ok(FrameLine::Eof) => {
                if let Some(inner) = inner.upgrade() {
                    inner.on_eof("Agent 关闭了 stdout（进程已退出）").await;
                }
                return;
            }
            Err(error) => {
                if let Some(inner) = inner.upgrade() {
                    inner.on_eof(&format!("读取 Agent 输出失败：{error}")).await;
                }
                return;
            }
        }
    }
}

async fn drain_stderr(inner: Arc<Inner>, stderr: tokio::process::ChildStderr, limit: usize) {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let mut lines = BufReader::new(stderr).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let mut tail = lock(&inner.stderr_tail);
        tail.push_back(line);
        while tail.len() > limit.max(1) {
            tail.pop_front();
        }
    }
}

// ── 辅助函数 ───────────────────────────────────────────────────────────────

fn prepare_session_directory(config: &SessionConfig) -> AcpResult<(PathBuf, PathBuf)> {
    let session_id = generate_session_id();
    let session_dir = config.config_dir.join("sessions").join(&session_id);
    std::fs::create_dir_all(&session_dir).map_err(|error| AcpError::Config {
        detail: format!("无法创建会话目录 `{}`：{error}", session_dir.display()),
    })?;
    let cwd = if config.isolate_session_dir {
        session_dir.clone()
    } else {
        config.cwd.clone()
    };
    Ok((cwd, session_dir))
}

/// 生成会话目录名（不引入 uuid 依赖：时间 + 计数器已经足够避免碰撞）。
fn generate_session_id() -> String {
    use std::sync::atomic::AtomicU64;
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("sess-{millis:x}-{counter:x}")
}

fn terminal_id_of(params: &Value) -> AcpResult<String> {
    params
        .get("terminalId")
        .or_else(|| params.get("terminal_id"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| AcpError::protocol("终端反向请求缺少 `terminalId`"))
}

fn static_operation(method: &str) -> &'static str {
    match method {
        "initialize" => "initialize 握手",
        "session/new" => "session/new",
        "session/load" => "session/load",
        "session/fork" => "session/fork",
        "session/prompt" => "session/prompt",
        "session/set_model" => "session/set_model",
        "session/set_mode" => "session/set_mode",
        _ => "Agent 响应",
    }
}

fn map_rpc_error(method: &str, error: RpcErrorObject) -> AcpError {
    if error.is_method_not_found() {
        return AcpError::MethodNotFound {
            method: method.to_string(),
        };
    }
    AcpError::Rpc {
        method: method.to_string(),
        code: error.code,
        message: error.message,
        data: error.data,
    }
}

/// `line`（1-based）+ `limit` 行切片。
fn slice_lines(content: &str, line: Option<u64>, limit: Option<u64>) -> String {
    if line.is_none() && limit.is_none() {
        return content.to_string();
    }
    let start = line.unwrap_or(1).max(1);
    let skip = usize::try_from(start - 1).unwrap_or(0);
    let take = limit
        .map(|limit| usize::try_from(limit).unwrap_or(usize::MAX))
        .unwrap_or(usize::MAX);
    content
        .lines()
        .skip(skip)
        .take(take)
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::*;
    use crate::protocol::QuestionAnswer;
    use std::collections::BTreeMap;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    fn test_config(dir: &Path) -> SessionConfig {
        let preset = crate::registry::AgentPreset {
            id: "mock".to_string(),
            name: "Mock".to_string(),
            description: "测试".to_string(),
            command: "mock".to_string(),
            args: Vec::new(),
            env: BTreeMap::new(),
            distribution: crate::registry::Distribution::binary("mock"),
            website: String::new(),
            docs_url: String::new(),
        };
        SessionConfig::new(preset, dir)
            .with_config_dir(dir.join("config"))
            .with_authorized_dirs(crate::paths::AuthorizedDirs::new([dir]))
    }

    async fn write_frame(out: &mut tokio::io::DuplexStream, frame: Value) {
        let line = serde_json::to_string(&frame).unwrap();
        out.write_all(line.as_bytes()).await.unwrap();
        out.write_all(b"\n").await.unwrap();
        out.flush().await.unwrap();
    }

    /// 内存假 Agent：收到 prompt 就发 `elicitation/create`（三题：单选 / 多选 /
    /// 自由文本），把客户端回来的 `result` 收进 `observed`，再回 `end_turn`。
    async fn mock_question_agent(
        reader: tokio::io::DuplexStream,
        mut writer: tokio::io::DuplexStream,
        observed: Arc<StdMutex<Vec<Value>>>,
    ) {
        let mut lines = BufReader::new(reader).lines();
        let mut prompt_id: Option<Value> = None;
        let mut question_seq = 0i64;
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(frame) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let method = frame
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let id = frame.get("id").cloned();
            if method.is_empty() {
                observed
                    .lock()
                    .unwrap()
                    .push(frame.get("result").cloned().unwrap_or(Value::Null));
                if let Some(prompt) = prompt_id.take() {
                    write_frame(
                        &mut writer,
                        json!({
                            "jsonrpc": "2.0",
                            "id": prompt,
                            "result": { "stopReason": "end_turn" }
                        }),
                    )
                    .await;
                }
                continue;
            }
            match method.as_str() {
                "initialize" => {
                    write_frame(
                        &mut writer,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": 1,
                                "agentCapabilities": { "loadSession": false }
                            }
                        }),
                    )
                    .await;
                }
                "session/new" => {
                    write_frame(
                        &mut writer,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "sessionId": "mock-question-session" }
                        }),
                    )
                    .await;
                }
                "session/prompt" => {
                    prompt_id = id;
                    question_seq += 1;
                    write_frame(
                        &mut writer,
                        json!({
                            "jsonrpc": "2.0",
                            "id": 70 + question_seq,
                            "method": "elicitation/create",
                            "params": {
                                "mode": "form",
                                "sessionId": "mock-question-session",
                                "message": "请确认",
                                "requestedSchema": {
                                    "type": "object",
                                    "required": ["q1"],
                                    "properties": {
                                        "q1": {
                                            "type": "string",
                                            "title": "环境",
                                            "oneOf": [
                                                { "const": "staging", "title": "预发" },
                                                { "const": "prod", "title": "生产", "description": "线上" }
                                            ]
                                        },
                                        "q2": {
                                            "type": "array",
                                            "title": "检查项",
                                            "items": {
                                                "anyOf": [
                                                    { "const": "tests", "title": "测试" },
                                                    { "const": "lint", "title": "Lint" }
                                                ]
                                            }
                                        },
                                        "q3": { "type": "string", "title": "备注" }
                                    }
                                }
                            }
                        }),
                    )
                    .await;
                }
                _ => {
                    if let Some(id) = id {
                        write_frame(
                            &mut writer,
                            json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                        )
                        .await;
                    }
                }
            }
        }
    }

    async fn wait_question(handle: &mut SessionHandle) -> (RpcId, QuestionRequest) {
        loop {
            let event = tokio::time::timeout(Duration::from_secs(3), handle.events.recv())
                .await
                .expect("等待提问事件超时")
                .expect("事件通道关闭");
            if let SessionEvent::QuestionRequest {
                request_id,
                request,
            } = event
            {
                return (request_id, request);
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn question_requests_roundtrip_accept_decline_and_cancel() {
        let dir = std::env::temp_dir().join(format!("agents-acp-question-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (client_w, agent_r) = tokio::io::duplex(64 * 1024);
        let (agent_w, client_r) = tokio::io::duplex(64 * 1024);
        let observed: Arc<StdMutex<Vec<Value>>> = Arc::new(StdMutex::new(Vec::new()));
        let agent = {
            let observed = Arc::clone(&observed);
            tokio::spawn(mock_question_agent(agent_r, agent_w, observed))
        };
        let (client, mut handle) =
            AcpClient::spawn_with_stdio(test_config(&dir), Box::new(client_r), Box::new(client_w))
                .await
                .unwrap();

        // 1. Accept：三题映射成 content。
        let worker = client.clone();
        let turn = tokio::spawn(async move { worker.prompt(vec![PromptPart::text("问")]).await });
        let (request_id, request) = wait_question(&mut handle).await;
        assert_eq!(request.message, "请确认");
        assert_eq!(request.title(), "请确认");
        assert_eq!(request.questions.len(), 3);
        assert_eq!(request.questions[0].options[0].value, "staging");
        assert_eq!(
            request.questions[0].options[1].description.as_deref(),
            Some("线上")
        );
        assert!(request.questions[1].multi_select);
        assert!(request.questions[2].options.is_empty() && request.questions[2].allows_text);
        let content = request
            .answer_content(&[
                QuestionAnswer {
                    question: 0,
                    choices: vec![1],
                    text: String::new(),
                },
                QuestionAnswer {
                    question: 1,
                    choices: vec![0, 1],
                    text: String::new(),
                },
                QuestionAnswer {
                    question: 2,
                    choices: Vec::new(),
                    text: "尽快".to_string(),
                },
            ])
            .expect("全部必答已答");
        client
            .respond_question(request_id, QuestionAction::Accept, Some(content))
            .await
            .unwrap();
        let outcome = tokio::time::timeout(Duration::from_secs(3), turn)
            .await
            .expect("等待回合结束超时")
            .unwrap()
            .unwrap();
        assert_eq!(outcome.stop_reason, StopReason::EndTurn);

        // 2. Decline / 3. Cancel：只回动作。
        for (action, expected) in [
            (QuestionAction::Decline, "decline"),
            (QuestionAction::Cancel, "cancel"),
        ] {
            let worker = client.clone();
            let turn =
                tokio::spawn(async move { worker.prompt(vec![PromptPart::text("再问")]).await });
            let (request_id, _request) = wait_question(&mut handle).await;
            client
                .respond_question(request_id, action, None)
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(3), turn)
                .await
                .expect("等待回合结束超时")
                .unwrap()
                .unwrap();
            let observed = observed.lock().unwrap();
            let last = observed.last().unwrap();
            assert_eq!(last["action"], expected);
            assert!(last.get("content").is_none());
        }

        {
            let observed = observed.lock().unwrap();
            assert_eq!(observed.len(), 3);
            assert_eq!(observed[0]["action"], "accept");
            assert_eq!(observed[0]["content"]["q1"], "prod");
            assert_eq!(observed[0]["content"]["q2"], json!(["tests", "lint"]));
            assert_eq!(observed[0]["content"]["q3"], "尽快");
        }

        // 不存在的请求 id 明确报错。
        let error = client
            .respond_question(RpcId::Number(999), QuestionAction::Cancel, None)
            .await;
        assert!(error.is_err(), "不存在的提问请求应报错");

        drop(client);
        let _ = agent.await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回合结束时清掉还在等待的提问 waiter：之后迟到的答复按不存在报错。
    #[tokio::test(flavor = "multi_thread")]
    async fn finish_turn_clears_pending_question_waiters() {
        let dir =
            std::env::temp_dir().join(format!("agents-acp-question-finish-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (client_w, agent_r) = tokio::io::duplex(64 * 1024);
        let (agent_w, client_r) = tokio::io::duplex(64 * 1024);
        let agent = tokio::spawn(async move {
            let mut lines = BufReader::new(agent_r).lines();
            let mut writer = agent_w;
            while let Ok(Some(line)) = lines.next_line().await {
                let frame: Value = serde_json::from_str(&line).unwrap();
                let method = frame
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let id = frame.get("id").cloned();
                match method.as_str() {
                    "initialize" => {
                        write_frame(
                            &mut writer,
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "protocolVersion": 1, "agentCapabilities": {} }
                            }),
                        )
                        .await;
                    }
                    "session/new" => {
                        write_frame(
                            &mut writer,
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "sessionId": "mock-finish-session" }
                            }),
                        )
                        .await;
                    }
                    "session/prompt" => {
                        // 先发提问请求，随即结束回合（Agent 不再等这张表单）。
                        write_frame(
                            &mut writer,
                            json!({
                                "jsonrpc": "2.0",
                                "id": 91,
                                "method": "elicitation/create",
                                "params": {
                                    "mode": "form",
                                    "message": "来不及回答",
                                    "requestedSchema": {
                                        "type": "object",
                                        "properties": {
                                            "q1": { "type": "string", "title": "备注" }
                                        }
                                    }
                                }
                            }),
                        )
                        .await;
                        write_frame(
                            &mut writer,
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "stopReason": "end_turn" }
                            }),
                        )
                        .await;
                    }
                    _ => {}
                }
            }
        });
        let (client, mut handle) =
            AcpClient::spawn_with_stdio(test_config(&dir), Box::new(client_r), Box::new(client_w))
                .await
                .unwrap();
        let outcome = tokio::time::timeout(
            Duration::from_secs(3),
            client.prompt(vec![PromptPart::text("问")]),
        )
        .await
        .expect("回合应正常结束")
        .unwrap();
        assert_eq!(outcome.stop_reason, StopReason::EndTurn);
        let request_id = loop {
            match handle.events.try_recv() {
                Ok(SessionEvent::QuestionRequest { request_id, .. }) => break request_id,
                Ok(_) => continue,
                Err(_) => break RpcId::Number(91),
            }
        };
        // 回合结束后 waiter 已清：迟到的答复必须报错，不会挂在无人接收的通道上。
        let error = client
            .respond_question(request_id, QuestionAction::Cancel, None)
            .await;
        assert!(error.is_err(), "回合结束后提问 waiter 应已清理");
        drop(client);
        let _ = agent.await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn unknown_form_elicitation_is_declined_without_hanging() {
        let dir = std::env::temp_dir().join(format!(
            "agents-acp-question-unknown-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (client_w, agent_r) = tokio::io::duplex(64 * 1024);
        let (agent_w, client_r) = tokio::io::duplex(64 * 1024);
        let observed: Arc<StdMutex<Vec<Value>>> = Arc::new(StdMutex::new(Vec::new()));
        let observed_agent = Arc::clone(&observed);
        let agent = tokio::spawn(async move {
            let mut lines = BufReader::new(agent_r).lines();
            let mut writer = agent_w;
            let mut prompt_id: Option<Value> = None;
            while let Ok(Some(line)) = lines.next_line().await {
                let frame: Value = serde_json::from_str(&line).unwrap();
                let method = frame
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let id = frame.get("id").cloned();
                if method.is_empty() {
                    observed_agent
                        .lock()
                        .unwrap()
                        .push(frame.get("result").cloned().unwrap_or(Value::Null));
                    if let Some(prompt) = prompt_id.take() {
                        write_frame(
                            &mut writer,
                            json!({
                                "jsonrpc": "2.0",
                                "id": prompt,
                                "result": { "stopReason": "end_turn" }
                            }),
                        )
                        .await;
                    }
                    continue;
                }
                match method.as_str() {
                    "initialize" => {
                        write_frame(
                            &mut writer,
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "protocolVersion": 1, "agentCapabilities": {} }
                            }),
                        )
                        .await;
                    }
                    "session/new" => {
                        write_frame(
                            &mut writer,
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "sessionId": "mock-session" }
                            }),
                        )
                        .await;
                    }
                    "session/prompt" => {
                        prompt_id = id;
                        write_frame(
                            &mut writer,
                            json!({
                                "jsonrpc": "2.0",
                                "id": 88,
                                "method": "elicitation/create",
                                "params": {
                                    "mode": "form",
                                    "message": "打开页面",
                                    "requestedSchema": { "type": "object", "properties": {} }
                                }
                            }),
                        )
                        .await;
                    }
                    _ => {}
                }
            }
        });
        let (client, mut handle) =
            AcpClient::spawn_with_stdio(test_config(&dir), Box::new(client_r), Box::new(client_w))
                .await
                .unwrap();
        let outcome = tokio::time::timeout(
            Duration::from_secs(3),
            client.prompt(vec![PromptPart::text("问")]),
        )
        .await
        .expect("未知表单不应挂起回合")
        .unwrap();
        assert_eq!(outcome.stop_reason, StopReason::EndTurn);
        assert!(
            !matches!(
                handle.events.try_recv(),
                Ok(SessionEvent::QuestionRequest { .. })
            ),
            "不认识的表单不应发提问事件"
        );
        {
            let observed = observed.lock().unwrap();
            assert_eq!(observed[0], json!({ "action": "decline" }));
        }
        drop(client);
        let _ = agent.await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}
