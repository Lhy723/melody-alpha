//! 旁路进程（Sidecar）后端：拉起包内原生二进制，用 NDJSON 帧通信。
//!
//! # 传输形状
//!
//! stdin / stdout 各一行一个 JSON（NDJSON）：
//!
//! ```text
//! 宿主 → 插件  start / render / dispatch / settings_changed（带 request_id，等应答）
//!              terminal_input / terminal_resize / shutdown（单向，无应答）
//!              authorized_dirs_changed（协议 ≥ 2，单向）
//!              invoke（协议 ≥ 2，带 request_id，等 result）
//!              host_action_result（原生选择器 / 授权结果回填）
//! 插件 → 宿主  ready（握手：协议版本）
//!              response（回显 request_id；可带 view 或 invoke 的 result）
//!              view_replaced / view_patched / terminal_output / notification
//!              clipboard_write / pick_path / authorize_dir（宿主动作请求）
//!              fault（插件自认故障）
//!              log（结构化日志，可缺省）
//! ```
//!
//! stderr 是旁路日志通道：按行读出后写进 `tracing`，永远不参与协议解析。
//!
//! # 线程模型（PL-20：渲染线程永不阻塞）
//!
//! 每个插件一个 **worker 线程**，独占子进程的 stdin / 生命周期；另有一条
//! stdout 读线程与一条 stderr 读线程。宿主（GPUI 渲染线程）只做两件事：
//! 把请求投进 worker 的命令队列、从推流队列取结果。所有请求-应答的等待都
//! 发生在 worker / 调用方线程上，渲染线程拿到的是 `PluginPush::RequestSettled`。
//!
//! 同步接口（[`PluginBackend::render`] 等）保留给测试与宿主内部工具：它们把
//! 同一个请求以「等应答」模式提交，worker 的读线程解析后经 one-shot 通道回填，
//! 因此不会与异步路径抢同一个队列。
//!
//! # 进程回收
//!
//! Unix 上子进程以 `process_group(0)` 启动，成为独立进程组组长。停机阶梯：
//! `stop` 请求 → `shutdown` 帧 → 关 stdin → 等 [`SidecarConfig::stop_grace`] →
//! `kill -TERM -<pgid>` → `kill -KILL -<pgid>` → `wait`。整个进程组一起回收，
//! ACP / PTY 孙进程不会成为孤儿。Windows 走 `taskkill /T /F`。
//!
//! # 安全
//!
//! 全文件安全 Rust（workspace 禁止 `unsafe`）；spawn 前重新做「非符号链接、
//! 非空、≤ 64 MiB、canonicalize 后仍在包内」的入口校验，Unix 上补 `0o755`
//! （市场安装不还原权限位）。锁中毒一律 `match` 后取回内部值，不 `unwrap`。

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    io::{BufRead, BufReader, ErrorKind, Write},
    path::PathBuf,
    process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio},
    sync::{
        atomic::{AtomicU32, AtomicU64, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender},
        Arc, Condvar, Mutex, MutexGuard,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use melody_core::plugin::{
    BusError, CapabilityBus, CapabilityHandler, CapabilityRequest, DiscoveredPlugin,
};
use melody_plugin_api::{
    PluginManifest, RuntimeTier, SettingsValues, UiEvent, ViewNode, ViewPatchOp,
};
use serde::{Deserialize, Serialize};

use crate::{
    backend::{
        BackendRequestKind, HostActionRequest, PathPickMode, PluginBackend, PluginPush,
        PluginRequestOutcome, WakeCallback, WindowAction, WindowRequest,
    },
    error::PluginHostError,
    notifications::{
        PluginNotification, MAX_NOTIFICATION_BODY_LEN, MAX_NOTIFICATION_SUBTITLE_LEN,
        MAX_NOTIFICATION_TITLE_LEN,
    },
};

/// 后端类型标识。
pub const SIDECAR_BACKEND_KIND: &str = "sidecar";
/// 旁路进程协议版本（与 WASM `ABI_VERSION` 独立编号）。
///
/// - v1：`start` / `render` / `dispatch` / `settings_changed` + `response`；
/// - v2（当前）：新增 `ready` 握手、`invoke`（能力总线）、
///   `authorized_dirs_changed`（动态授权目录）、`pick_path` / `authorize_dir` /
///   `clipboard_write`（宿主动作）、`fault` 与 `notification.action_id`。
///
/// 宿主按 `ready` 帧协商：未发 `ready` 的旧插件按 v1 运行（不发送任何 v2 帧）。
pub const SIDECAR_PROTOCOL_VERSION: u32 = 2;
/// 宿主仍接受的最低协议版本。
pub const SIDECAR_PROTOCOL_MIN: u32 = 1;
/// 单帧（一行 NDJSON）字节上限。
///
/// PL-20 从 1 MiB 提到 4 MiB：可编辑代码视图（256 KiB 字符）与整树补丁都需要
/// 更大的单帧预算；仍然有界，避免插件用一行 JSON 撑爆内存。
pub const MAX_SIDECAR_FRAME_BYTES: usize = 4 * 1024 * 1024;
/// 待处理推流队列容量：满了丢弃新帧并记错误，绝不阻塞读线程。
pub const MAX_PENDING_PUSHES: usize = 256;
/// 单个终端输出块的字节上限（超出丢弃并记错误）。
pub const MAX_TERMINAL_CHUNK_BYTES: usize = 64 * 1024;
/// 默认请求-响应超时。
pub const DEFAULT_SIDECAR_TIMEOUT: Duration = Duration::from_secs(10);
/// 默认 `ready` 握手等待：旧插件不发 `ready` 时按 v1 兼容继续。
pub const DEFAULT_READY_TIMEOUT: Duration = Duration::from_secs(2);
/// 默认优雅退出等待（关 stdin 之后）。
pub const DEFAULT_STOP_GRACE: Duration = Duration::from_secs(2);
/// `stop` 请求的应答等待上限（尽力而为，超时继续走强杀阶梯）。
const STOP_REQUEST_TIMEOUT: Duration = Duration::from_millis(500);
/// 关闭阶梯里的状态轮询间隔（只在停机路径上使用，空闲路径零轮询）。
const STOP_POLL_INTERVAL: Duration = Duration::from_millis(20);
/// stderr 单行记录上限（超出截断后记日志，避免一行 spam 撑爆终端）。
const MAX_STDERR_LINE_BYTES: usize = 8192;
/// worker 空闲时最长阻塞时间（只影响超时检查的粒度，不是轮询）。
const WORKER_IDLE_TICK: Duration = Duration::from_secs(30);
/// 全局终端面板 id 的分隔符：`<plugin_id>:<局部 id>`。
///
/// 插件 id 只含 `[a-z0-9.-]`，不可能包含 `:`，因此拆分无歧义。
const PANE_ID_SEPARATOR: char = ':';

/// 旁路进程后端配置。
#[derive(Debug, Clone)]
pub struct SidecarConfig {
    /// 配置根目录（注入 `MELODY_CONFIG_DIR`，并作为 `stop` 阶梯的基准目录）。
    pub config_root: PathBuf,
    /// 单次请求-响应超时。
    pub request_timeout: Duration,
    /// `ready` 握手等待（超时按 v1 兼容）。
    pub ready_timeout: Duration,
    /// 关 stdin 之后等待进程自行退出的时间。
    pub stop_grace: Duration,
}

impl SidecarConfig {
    /// 默认配置。
    pub fn new(config_root: impl Into<PathBuf>) -> Self {
        Self {
            config_root: config_root.into(),
            request_timeout: DEFAULT_SIDECAR_TIMEOUT,
            ready_timeout: DEFAULT_READY_TIMEOUT,
            stop_grace: DEFAULT_STOP_GRACE,
        }
    }

    /// 调整请求超时（测试用）。
    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// 调整 `ready` 握手等待（测试用）。
    pub fn with_ready_timeout(mut self, timeout: Duration) -> Self {
        self.ready_timeout = timeout;
        self
    }

    /// 调整优雅退出等待（测试用）。
    pub fn with_stop_grace(mut self, grace: Duration) -> Self {
        self.stop_grace = grace;
        self
    }
}

/// 已加载（未必已启动）的旁路插件。
#[derive(Debug, Clone)]
struct LoadedSidecar {
    manifest: PluginManifest,
}

/// 宿主发给旁路进程的一帧（拥有所有字段，便于跨线程入队）。
#[derive(Debug, Clone, Serialize)]
struct OutgoingFrame {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    request_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    protocol: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    min_protocol: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plugin_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plugin_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    config_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    authorized_dirs: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    settings: Option<SettingsValues>,
    #[serde(skip_serializing_if = "Option::is_none")]
    event: Option<UiEvent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pane_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bytes: Option<Vec<u8>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cols: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rows: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    caller: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    depth: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    params: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ok: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    /// 事件来源子窗口（主窗口为 `None`，不序列化）。
    #[serde(skip_serializing_if = "Option::is_none")]
    window_id: Option<String>,
}

impl OutgoingFrame {
    fn new(kind: &'static str) -> Self {
        Self {
            kind,
            request_id: None,
            protocol: None,
            min_protocol: None,
            plugin_id: None,
            plugin_dir: None,
            config_dir: None,
            authorized_dirs: None,
            settings: None,
            event: None,
            pane_id: None,
            bytes: None,
            cols: None,
            rows: None,
            method: None,
            caller: None,
            depth: None,
            params: None,
            ok: None,
            path: None,
            error: None,
            window_id: None,
        }
    }
}

/// 旁路进程可能发来的帧。
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum IncomingFrame {
    Ready {
        #[serde(default)]
        protocol: u32,
        #[serde(default)]
        plugin_version: Option<String>,
    },
    Response {
        request_id: u64,
        #[serde(default)]
        ok: bool,
        #[serde(default)]
        error: Option<String>,
        #[serde(default)]
        view: Option<ViewNode>,
        #[serde(default)]
        result: Option<serde_json::Value>,
    },
    ViewReplaced {
        view: ViewNode,
    },
    ViewPatched {
        ops: Vec<ViewPatchOp>,
    },
    TerminalOutput {
        pane_id: String,
        #[serde(default)]
        bytes: Vec<u8>,
    },
    Notification {
        #[serde(default)]
        title: String,
        #[serde(default)]
        subtitle: Option<String>,
        #[serde(default)]
        body: String,
        #[serde(default)]
        silent: bool,
        #[serde(default)]
        action_id: Option<String>,
    },
    ClipboardWrite {
        #[serde(default)]
        text: String,
    },
    PickPath {
        request_id: u64,
        #[serde(default)]
        mode: String,
        #[serde(default)]
        title: Option<String>,
    },
    AuthorizeDir {
        request_id: u64,
        #[serde(default)]
        path: String,
    },
    /// 插件请求打开（或聚焦并更新）一个子窗口。
    OpenWindow {
        #[serde(default)]
        request_id: Option<u64>,
        #[serde(flatten)]
        spec: melody_plugin_api::WindowSpec,
    },
    /// 插件请求更新一个已存在的子窗口（整树或补丁）。
    UpdateWindow {
        #[serde(default)]
        request_id: Option<u64>,
        #[serde(flatten)]
        update: melody_plugin_api::WindowUpdate,
    },
    /// 插件请求关闭自己的一个子窗口。
    CloseWindow {
        #[serde(default)]
        request_id: Option<u64>,
        #[serde(flatten)]
        close: melody_plugin_api::WindowClose,
    },
    Fault {
        #[serde(default)]
        message: String,
    },
    Log {
        #[serde(default)]
        level: String,
        #[serde(default)]
        message: String,
    },
}

/// 已知的帧类型：未知 `type` 只记日志后丢弃（向前兼容），不当作协议错误。
const KNOWN_FRAME_KINDS: [&str; 14] = [
    "ready",
    "response",
    "view_replaced",
    "view_patched",
    "terminal_output",
    "notification",
    "clipboard_write",
    "pick_path",
    "authorize_dir",
    "open_window",
    "update_window",
    "close_window",
    "fault",
    "log",
];

/// 进程作用域的全部共享状态。
///
/// 代际、推流队列、关闭标记、握手结果与在途请求**放在同一把锁里**：任何
/// 「先检查代际、再改状态」的两步写法都会留下 TOCTOU 窗口——旧读线程在检查
/// 之后、修改之前遇到 `begin_new_process()`，就会把旧帧写进新进程。
/// 因此所有入口都是 `*_for(generation, …)` 形式，在同一临界区内完成
/// 「校验代际 + 消费」，锁外只做唤醒与回填。
#[derive(Default)]
struct ChannelState {
    /// 进程代际：每拉起一个新进程 +1。
    generation: u64,
    /// 只属于当前代际的推流队列。
    pushes: VecDeque<PluginPush>,
    /// 关闭原因（`None` 表示仍然可用）。
    closed: Option<String>,
    /// `ready` 握手结果（`Some(protocol)` 表示当前进程已声明版本）。
    handshake: Option<u32>,
    /// 当前代际的在途请求。
    pending: HashMap<u64, PendingRequest>,
    /// 协商后的协议版本（0 表示尚未握手；旧插件落到 1）。
    negotiated: u32,
}

/// 读线程与宿主线程之间的同步点。
struct Channel {
    plugin_id: String,
    state: Mutex<ChannelState>,
    /// 与 [`Channel::state`] 同一把锁上等待 `ready`。
    ready: Condvar,
    wake: Mutex<Option<WakeCallback>>,
}

impl Channel {
    fn new(plugin_id: &str, wake: Option<WakeCallback>) -> Self {
        Self {
            plugin_id: plugin_id.to_string(),
            state: Mutex::new(ChannelState::default()),
            ready: Condvar::new(),
            wake: Mutex::new(wake),
        }
    }

    fn set_wake(&self, callback: Option<WakeCallback>) {
        let mut slot = lock(&self.wake);
        *slot = callback;
    }

    /// 锁外唤醒渲染线程（`WakeCallback` 可能重入宿主，绝不能持锁调用）。
    fn wake_if(&self, wake: bool) {
        if !wake {
            return;
        }
        let callback = lock(&self.wake).clone();
        if let Some(callback) = callback {
            callback(&self.plugin_id);
        }
    }

    /// 记录关闭原因（首个原因优先）。
    fn close(&self, reason: String) {
        let mut state = lock(&self.state);
        if state.closed.is_none() {
            state.closed = Some(reason);
        }
    }

    /// 代际匹配才入队：校验与入队在同一个临界区完成。
    fn deliver_push_for(&self, generation: u64, push: PluginPush) {
        let mut state = lock(&self.state);
        if state.generation != generation {
            tracing::debug!(
                plugin = %self.plugin_id,
                generation,
                current = state.generation,
                "丢弃上一代进程的迟到推流"
            );
            return;
        }
        let wake = state.push_locked(push, &self.plugin_id);
        drop(state);
        self.wake_if(wake);
    }

    fn drain_pushes(&self) -> Vec<PluginPush> {
        let mut state = lock(&self.state);
        std::mem::take(&mut state.pushes).into_iter().collect()
    }

    /// 开始托管一个新进程：代际 +1，并原子地清空上一代的全部状态。
    ///
    /// 返回新进程的代际，读线程据此丢弃属于旧进程的迟到帧。
    fn begin_new_process(&self, cancel_reason: &str) -> u64 {
        let (generation, cancelled) = {
            let mut state = lock(&self.state);
            let generation = state.generation + 1;
            let cancelled = std::mem::take(&mut state.pending)
                .into_iter()
                .collect::<Vec<(u64, PendingRequest)>>();
            if !state.pushes.is_empty() {
                tracing::debug!(
                    plugin = %self.plugin_id,
                    dropped = state.pushes.len(),
                    generation,
                    "丢弃上一代进程的残留推流"
                );
            }
            let dropped = std::mem::take(&mut state.pushes);
            drop(dropped);
            state.generation = generation;
            state.closed = None;
            state.handshake = None;
            state.negotiated = 0;
            (generation, cancelled)
        };
        // 锁外：唤醒握手等待者、结束旧代际的在途请求。
        self.ready.notify_all();
        for (request_id, request) in cancelled {
            cancel_settled(request_id, request, cancel_reason);
        }
        generation
    }

    /// 当前进程代际。
    fn generation(&self) -> u64 {
        lock(&self.state).generation
    }

    /// 当前协商版本（0 = 未握手）。
    fn negotiated(&self) -> u32 {
        lock(&self.state).negotiated
    }

    /// 代际匹配才记录协商版本。
    fn set_negotiated_for(&self, generation: u64, protocol: u32) {
        let mut state = lock(&self.state);
        if state.generation == generation {
            state.negotiated = protocol;
        }
    }

    /// 代际匹配才报告故障（旧进程退出不能把新进程标成异常）。
    fn fail_for(&self, generation: u64, reason: String) {
        let mut state = lock(&self.state);
        if state.generation != generation {
            tracing::debug!(
                plugin = %self.plugin_id,
                generation,
                %reason,
                "忽略上一代进程的故障"
            );
            return;
        }
        let wake = state.fail_locked(reason);
        drop(state);
        self.wake_if(wake);
    }

    /// 代际匹配才登记在途请求（返回是否登记成功）。
    fn register_for(&self, generation: u64, request_id: u64, pending: PendingRequest) -> bool {
        let mut state = lock(&self.state);
        if state.generation != generation {
            return false;
        }
        state.pending.insert(request_id, pending);
        true
    }

    /// 代际匹配才取走一个在途请求（应答到达时调用）。
    fn take_for(&self, generation: u64, request_id: u64) -> Option<PendingRequest> {
        let mut state = lock(&self.state);
        if state.generation != generation {
            tracing::debug!(
                plugin = %self.plugin_id,
                generation,
                request_id,
                "丢弃上一代进程的迟到应答"
            );
            return None;
        }
        state.pending.remove(&request_id)
    }

    /// 代际匹配才结束全部在途请求（旧进程 EOF 不能清掉新进程的请求表）。
    fn fail_pending_for(&self, generation: u64, reason: &str) {
        let cancelled = {
            let mut state = lock(&self.state);
            if state.generation != generation {
                tracing::debug!(
                    plugin = %self.plugin_id,
                    generation,
                    %reason,
                    "忽略上一代进程的在途请求失败"
                );
                return;
            }
            std::mem::take(&mut state.pending)
                .into_iter()
                .collect::<Vec<(u64, PendingRequest)>>()
        };
        for (request_id, request) in cancelled {
            deliver_settled(
                self,
                generation,
                request_id,
                request,
                false,
                Some(reason.to_string()),
                None,
            );
        }
    }

    /// 到期请求：回填超时错误，不阻塞 worker 的事件循环。
    fn expire(&self) {
        let now = Instant::now();
        let (generation, expired) = {
            let mut state = lock(&self.state);
            let generation = state.generation;
            let ids: Vec<u64> = state
                .pending
                .iter()
                .filter(|(_, request)| request.deadline <= now)
                .map(|(id, _)| *id)
                .collect();
            let expired: Vec<(u64, PendingRequest)> = ids
                .into_iter()
                .filter_map(|id| state.pending.remove(&id).map(|request| (id, request)))
                .collect();
            (generation, expired)
        };
        for (request_id, request) in expired {
            let reason = format!(
                "旁路进程 `{}` 在 {:?} 内没有响应 `{}` 请求",
                self.plugin_id,
                request.deadline.saturating_duration_since(Instant::now()),
                request.kind.as_str()
            );
            tracing::warn!(plugin = %self.plugin_id, request_id, %reason, "旁路请求超时");
            deliver_settled(
                self,
                generation,
                request_id,
                request,
                false,
                Some(reason),
                None,
            );
        }
    }

    fn next_deadline(&self) -> Option<Instant> {
        lock(&self.state)
            .pending
            .values()
            .map(|request| request.deadline)
            .min()
    }

    /// 记录 `ready` 握手版本并唤醒等待者（代际匹配才生效）。
    fn mark_ready_for(&self, generation: u64, protocol: u32) {
        {
            let mut state = lock(&self.state);
            if state.generation != generation {
                tracing::debug!(
                    plugin = %self.plugin_id,
                    generation,
                    "丢弃上一代进程的 ready 帧"
                );
                return;
            }
            if state.handshake.is_none() {
                state.handshake = Some(protocol);
            }
        }
        self.ready.notify_all();
    }

    /// 等待当前代际的 `ready`；超时返回 `None`（旧插件，按 v1 兼容）。
    ///
    /// 代际一旦变化就立刻返回 `None`：旧进程的握手结果与新进程无关。
    fn wait_ready(&self, generation: u64, timeout: Duration) -> Option<u32> {
        let deadline = Instant::now() + timeout;
        let mut state = lock(&self.state);
        loop {
            if state.generation != generation {
                return None;
            }
            if let Some(protocol) = state.handshake {
                return Some(protocol);
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let (guard, _) = match self.ready.wait_timeout(state, deadline - now) {
                Ok(pair) => pair,
                Err(poisoned) => poisoned.into_inner(),
            };
            state = guard;
        }
    }
}

impl ChannelState {
    /// 入队（临界区内）：返回是否需要唤醒渲染线程。
    fn push_locked(&mut self, push: PluginPush, plugin_id: &str) -> bool {
        if self.pushes.len() >= MAX_PENDING_PUSHES {
            tracing::error!(
                plugin = %plugin_id,
                "旁路进程推流队列已满（{MAX_PENDING_PUSHES} 帧），丢弃新帧"
            );
            return false;
        }
        self.pushes.push_back(push);
        true
    }

    /// 标记关闭并推一条故障（临界区内）：返回是否需要唤醒。
    fn fail_locked(&mut self, reason: String) -> bool {
        if self.closed.is_some() {
            return false;
        }
        self.closed = Some(reason.clone());
        self.push_locked(PluginPush::Fault { reason }, "")
    }
}

/// 请求的应答去向：同步等待（one-shot）或异步推流。
enum PendingReply {
    /// 同步请求：把结果回填给调用方线程。
    Sync(SyncSender<Result<Option<ViewNode>, String>>),
    /// 异步请求：结果变成一条 `PluginPush::RequestSettled`。
    Async,
    /// 能力总线调用：只关心 `result` 字段。
    Invoke(SyncSender<Result<String, String>>),
}

/// 一个在途请求。
struct PendingRequest {
    kind: BackendRequestKind,
    deadline: Instant,
    reply: PendingReply,
}

/// worker 与读线程共享的状态。
///
/// 进程作用域的状态（代际、推流、关闭、握手、在途请求）全部由
/// [`Channel::state`] 一把锁保护；这里只保留 worker 自身的诊断字段。
struct WorkerShared {
    plugin_id: String,
    channel: Arc<Channel>,
    pid: AtomicU32,
    /// `request_id` 跨进程重启单调递增：不复号就不会让旧应答命中新请求。
    next_request_id: AtomicU64,
}

impl WorkerShared {
    fn new(plugin_id: &str, wake: Option<WakeCallback>) -> Self {
        Self {
            plugin_id: plugin_id.to_string(),
            channel: Arc::new(Channel::new(plugin_id, wake)),
            pid: AtomicU32::new(0),
            next_request_id: AtomicU64::new(0),
        }
    }

    /// 分配一个全局唯一的 `request_id`（跨重启不回退）。
    fn next_request_id(&self) -> u64 {
        self.next_request_id.fetch_add(1, Ordering::AcqRel) + 1
    }

    fn negotiated(&self) -> u32 {
        self.channel.negotiated()
    }

    /// 开始托管一个新进程：代际 +1，并原子地清空上一代的全部状态。
    fn begin_new_process(&self) -> u64 {
        self.channel
            .begin_new_process("旁路进程已重启，上一代请求作废")
    }

    /// 当前进程代际。
    fn generation(&self) -> u64 {
        self.channel.generation()
    }
}

/// 取消一个请求：同步等待者拿到错误，异步结局**不**推流。
///
/// 异步结局一旦推流，渲染线程会把「上一代进程没答完」误当成新进程的失败。
fn cancel_settled(request_id: u64, request: PendingRequest, reason: &str) {
    let _ = request_id;
    match request.reply {
        PendingReply::Sync(reply) => {
            let _ = reply.send(Err(reason.to_string()));
        }
        PendingReply::Invoke(reply) => {
            let _ = reply.send(Err(reason.to_string()));
        }
        PendingReply::Async => {}
    }
}

/// 把一次请求的结局交给正确的去向（同步回填 / 异步推流）。
fn deliver_settled(
    channel: &Channel,
    generation: u64,
    request_id: u64,
    request: PendingRequest,
    ok: bool,
    error: Option<String>,
    view: Option<ViewNode>,
) {
    match request.reply {
        PendingReply::Sync(reply) => {
            let result = if ok {
                Ok(view)
            } else {
                Err(error.unwrap_or_else(|| "未提供原因".to_string()))
            };
            let _ = reply.send(result);
        }
        PendingReply::Async => {
            // 代际匹配才推：旧代际的结局不得进入新进程的界面。
            channel.deliver_push_for(
                generation,
                PluginPush::RequestSettled(PluginRequestOutcome {
                    request: request.kind,
                    request_id,
                    ok,
                    error,
                    view,
                }),
            );
        }
        PendingReply::Invoke(reply) => {
            let _ = reply.send(Err(error.unwrap_or_else(|| "未提供原因".to_string())));
        }
    }
}

/// 一个运行中的子进程（worker 独占）。
struct RunningProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    reader: Option<JoinHandle<()>>,
}

impl RunningProcess {
    /// 写一帧 NDJSON（单帧上限 [`MAX_SIDECAR_FRAME_BYTES`]）。
    fn send(&mut self, frame: &OutgoingFrame) -> Result<(), String> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err("标准输入已关闭".to_string());
        };
        let mut line =
            serde_json::to_string(frame).map_err(|error| format!("序列化旁路请求失败：{error}"))?;
        if line.len() > MAX_SIDECAR_FRAME_BYTES {
            return Err(format!(
                "旁路请求帧过大（{} 字节，上限 {MAX_SIDECAR_FRAME_BYTES}）",
                line.len()
            ));
        }
        line.push('\n');
        stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.flush())
            .map_err(|error| format!("写入旁路进程失败：{error}"))
    }

    fn close_stdin(&mut self) {
        self.stdin.take();
    }

    /// 停机阶梯：stop 请求 → shutdown → 关 stdin → 有界等待 → 杀进程组。
    fn stop(mut self, config: &SidecarConfig) -> Result<(), String> {
        let _ = self.send(&OutgoingFrame {
            kind: "stop",
            ..OutgoingFrame::new("stop")
        });
        let _ = self.send(&OutgoingFrame::new("shutdown"));
        self.close_stdin();
        let deadline = Instant::now() + config.stop_grace;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        break;
                    }
                    thread::sleep(STOP_POLL_INTERVAL);
                }
                Err(_) => break,
            }
        }
        // 即使直接子进程已经退出，也要回收整个进程组：它可能留下了孙进程
        // （ACP / PTY / 后台索引），这正是孤儿进程的来源。
        terminate_group(self.child.id());
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
        }
        let result = match self.child.wait() {
            Ok(status) => {
                tracing::debug!(exit = %describe_exit(status), "旁路进程已回收");
                Ok(())
            }
            Err(error) => Err(format!("回收旁路进程失败：{error}")),
        };
        if let Some(reader) = self.reader.take() {
            if reader.join().is_err() {
                tracing::error!("旁路进程读线程 panic");
            }
        }
        result
    }
}

impl Drop for RunningProcess {
    fn drop(&mut self) {
        // 兜底：无论从哪条路径离开，都不允许留下孤儿进程组。
        self.close_stdin();
        terminate_group(self.child.id());
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

/// worker 命令。
enum WorkerCommand {
    Start {
        plugin: DiscoveredPlugin,
        settings: SettingsValues,
        authorized: Vec<String>,
        bus: Option<Arc<CapabilityBus>>,
        reply: Option<SyncSender<Result<(), String>>>,
    },
    Request {
        kind: BackendRequestKind,
        frame: OutgoingFrame,
        reply: Option<SyncSender<Result<Option<ViewNode>, String>>>,
    },
    TerminalInput {
        pane_id: String,
        bytes: Vec<u8>,
    },
    TerminalResize {
        pane_id: String,
        cols: u16,
        rows: u16,
    },
    AuthorizedDirs {
        dirs: Vec<String>,
    },
    HostActionResult {
        request_id: u64,
        ok: bool,
        path: Option<String>,
        error: Option<String>,
    },
    Invoke {
        method: String,
        params_json: String,
        caller: String,
        depth: usize,
        reply: SyncSender<Result<String, String>>,
    },
    Stop {
        reply: SyncSender<()>,
    },
}

/// 后端持有的 worker 句柄。
struct SidecarHandle {
    commands: Sender<WorkerCommand>,
    shared: Arc<WorkerShared>,
}

/// 旁路进程后端。
pub struct SidecarPluginBackend {
    config: SidecarConfig,
    loaded: BTreeMap<String, LoadedSidecar>,
    workers: BTreeMap<String, SidecarHandle>,
    authorized: BTreeMap<String, Vec<PathBuf>>,
    wake: Option<WakeCallback>,
}

impl std::fmt::Debug for SidecarPluginBackend {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SidecarPluginBackend")
            .field("config", &self.config)
            .field("loaded", &self.loaded.keys().collect::<Vec<_>>())
            .field("running", &self.workers.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl SidecarPluginBackend {
    /// 创建后端。
    pub fn new(config: SidecarConfig) -> Self {
        Self {
            config,
            loaded: BTreeMap::new(),
            workers: BTreeMap::new(),
            authorized: BTreeMap::new(),
            wake: None,
        }
    }

    /// 已加载的插件 id（含未启动）。
    pub fn loaded_plugins(&self) -> Vec<&str> {
        self.loaded.keys().map(String::as_str).collect()
    }

    /// 插件当前是否有活进程。
    pub fn is_running(&self, plugin_id: &str) -> bool {
        self.workers.contains_key(plugin_id)
    }

    /// 活进程的操作系统进程号（诊断 / 测试用）。
    pub fn process_id(&self, plugin_id: &str) -> Option<u32> {
        self.workers
            .get(plugin_id)
            .map(|handle| handle.shared.pid.load(Ordering::Relaxed))
            .filter(|pid| *pid != 0)
    }

    /// 协商后的协议版本（`None` 表示未运行 / 未握手）。
    pub fn negotiated_protocol(&self, plugin_id: &str) -> Option<u32> {
        self.workers.get(plugin_id).and_then(|handle| {
            let version = handle.shared.negotiated();
            (version != 0).then_some(version)
        })
    }

    /// 把宿主动作的结果回填给插件（原生选择器 / 动态授权目录）。
    pub fn respond_host_action(
        &mut self,
        plugin_id: &str,
        request_id: u64,
        ok: bool,
        path: Option<&str>,
        error: Option<&str>,
    ) -> Result<(), PluginHostError> {
        let handle = self
            .workers
            .get(plugin_id)
            .ok_or_else(|| PluginHostError::NotRunning(plugin_id.to_string()))?;
        handle
            .commands
            .send(WorkerCommand::HostActionResult {
                request_id,
                ok,
                path: path.map(str::to_string),
                error: error.map(str::to_string),
            })
            .map_err(|_| {
                PluginHostError::Backend(format!("旁路进程 `{plugin_id}` 的 worker 已退出"))
            })
    }

    /// 确保 worker 可用（已存在或成功新建）；返回是否可用。
    fn ensure_worker(&mut self, plugin_id: &str, plugin_name: &str) -> bool {
        if self.workers.contains_key(plugin_id) {
            return true;
        }
        let (commands, receiver) = mpsc::channel();
        let shared = Arc::new(WorkerShared::new(plugin_id, self.wake.clone()));
        let worker_commands = commands.clone();
        let worker_shared = Arc::clone(&shared);
        let config = self.config.clone();
        let name = plugin_name.to_string();
        let spawned = thread::Builder::new()
            .name(format!("sidecar-worker-{plugin_id}"))
            .spawn(move || run_worker(receiver, worker_commands, worker_shared, config, name));
        if let Err(error) = spawned {
            tracing::error!(plugin = %plugin_id, %error, "启动旁路进程 worker 线程失败");
            return false;
        }
        self.workers
            .insert(plugin_id.to_string(), SidecarHandle { commands, shared });
        true
    }

    fn start_inner(
        &mut self,
        plugin: &DiscoveredPlugin,
        settings: &SettingsValues,
        bus: &Arc<CapabilityBus>,
        async_mode: bool,
    ) -> Result<(), PluginHostError> {
        let plugin_id = plugin.id().to_string();
        if !self.loaded.contains_key(&plugin_id) {
            self.load(plugin, settings)?;
        }
        let Some(loaded) = self.loaded.get(&plugin_id).cloned() else {
            return Err(PluginHostError::Backend(format!(
                "插件 `{plugin_id}` 尚未加载，无法启动旁路进程"
            )));
        };
        // worker 按插件长期存活，重启只换进程：`WorkerCommand::Start` 内部会
        // 回收旧进程并重置协议协商状态。这里不销毁 worker，避免每次重启都
        // 新建线程、也避免把「同一 worker 先后托管多个进程」的状态复用问题
        // 藏到线程重建里。
        let plugin_name = loaded.manifest.name.clone();
        if !self.ensure_worker(&plugin_id, &plugin_name) {
            return Err(PluginHostError::Backend(format!(
                "无法为插件 `{plugin_id}` 启动旁路 worker"
            )));
        }
        let authorized: Vec<String> = self
            .authorized
            .get(&plugin_id)
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|path| path.to_string_lossy().to_string())
            .collect();
        let handle = self.workers.get(&plugin_id).ok_or_else(|| {
            PluginHostError::Backend(format!("旁路 worker 未创建：`{plugin_id}`"))
        })?;
        let (reply, receiver) = if async_mode {
            (None, None)
        } else {
            let (tx, rx) = mpsc::sync_channel(1);
            (Some(tx), Some(rx))
        };
        handle
            .commands
            .send(WorkerCommand::Start {
                plugin: plugin.clone(),
                settings: settings.clone(),
                authorized,
                bus: Some(Arc::clone(bus)),
                reply,
            })
            .map_err(|_| {
                PluginHostError::Backend(format!("旁路进程 `{plugin_id}` 的 worker 已退出"))
            })?;
        match receiver {
            None => Ok(()),
            Some(receiver) => match receiver.recv_timeout(
                self.config.request_timeout + self.config.ready_timeout + Duration::from_secs(2),
            ) {
                Ok(Ok(())) => Ok(()),
                Ok(Err(error)) => Err(PluginHostError::Backend(error)),
                Err(_) => Err(PluginHostError::Backend(format!(
                    "旁路进程 `{plugin_id}` 启动超时"
                ))),
            },
        }
    }

    /// 提交一个请求；`reply` 为 `None` 时结果走推流队列。
    fn submit(
        &mut self,
        plugin_id: &str,
        kind: BackendRequestKind,
        frame: OutgoingFrame,
        reply: Option<SyncSender<Result<Option<ViewNode>, String>>>,
    ) -> Result<(), PluginHostError> {
        let handle = self
            .workers
            .get(plugin_id)
            .ok_or_else(|| PluginHostError::NotRunning(plugin_id.to_string()))?;
        handle
            .commands
            .send(WorkerCommand::Request { kind, frame, reply })
            .map_err(|_| {
                PluginHostError::Backend(format!("旁路进程 `{plugin_id}` 的 worker 已退出"))
            })
    }

    /// 停止并回收一个进程（幂等）。
    fn stop_process(
        &mut self,
        plugin_id: &str,
        bus: &Arc<CapabilityBus>,
    ) -> Result<(), PluginHostError> {
        if let Err(error) = bus.unregister_plugin(plugin_id) {
            tracing::warn!(plugin = %plugin_id, %error, "注销旁路能力失败");
        }
        let Some(handle) = self.workers.remove(plugin_id) else {
            return Ok(());
        };
        let (reply, receiver) = mpsc::sync_channel(1);
        if handle.commands.send(WorkerCommand::Stop { reply }).is_err() {
            return Ok(());
        }
        match receiver
            .recv_timeout(self.config.stop_grace + STOP_REQUEST_TIMEOUT + Duration::from_secs(3))
        {
            Ok(()) => Ok(()),
            Err(_) => {
                tracing::warn!(plugin = %plugin_id, "等待旁路进程停机超时");
                Ok(())
            }
        }
    }
}

impl PluginBackend for SidecarPluginBackend {
    fn kind(&self) -> &'static str {
        SIDECAR_BACKEND_KIND
    }

    fn load(
        &mut self,
        plugin: &DiscoveredPlugin,
        _settings: &SettingsValues,
    ) -> Result<(), PluginHostError> {
        if plugin.manifest.runtime_tier != RuntimeTier::Sidecar {
            return Err(PluginHostError::Backend(format!(
                "插件 `{}` 的清单不是旁路进程档位（runtime_tier = wasm），不能交给 sidecar 后端",
                plugin.id()
            )));
        }
        // 发现期已经校验过入口；这里再校验一次，覆盖「加载后被热替换」的窗口。
        verify_program(plugin)?;
        self.loaded.insert(
            plugin.id().to_string(),
            LoadedSidecar {
                manifest: plugin.manifest.clone(),
            },
        );
        Ok(())
    }

    fn unload(&mut self, plugin_id: &str) -> Result<(), PluginHostError> {
        if let Some(handle) = self.workers.remove(plugin_id) {
            let (reply, receiver) = mpsc::sync_channel(1);
            let _ = handle.commands.send(WorkerCommand::Stop { reply });
            let _ = receiver.recv_timeout(
                self.config.stop_grace + STOP_REQUEST_TIMEOUT + Duration::from_secs(3),
            );
        }
        self.loaded.remove(plugin_id);
        Ok(())
    }

    fn start(
        &mut self,
        plugin: &DiscoveredPlugin,
        settings: &SettingsValues,
        bus: &Arc<CapabilityBus>,
    ) -> Result<(), PluginHostError> {
        self.start_inner(plugin, settings, bus, false)
    }

    fn stop(&mut self, plugin_id: &str, bus: &Arc<CapabilityBus>) -> Result<(), PluginHostError> {
        self.stop_process(plugin_id, bus)
    }

    fn render(
        &mut self,
        plugin_id: &str,
        settings: &SettingsValues,
    ) -> Result<ViewNode, PluginHostError> {
        let (tx, rx) = mpsc::sync_channel(1);
        let frame = OutgoingFrame {
            settings: Some(settings.clone()),
            ..OutgoingFrame::new("render")
        };
        self.submit(plugin_id, BackendRequestKind::Render, frame, Some(tx))?;
        match rx.recv_timeout(self.config.request_timeout + Duration::from_secs(1)) {
            Ok(Ok(Some(view))) => Ok(view),
            Ok(Ok(None)) => Err(PluginHostError::Backend(format!(
                "旁路进程 `{plugin_id}` 的 render 应答缺少 view 字段"
            ))),
            Ok(Err(error)) => Err(PluginHostError::Backend(error)),
            Err(_) => Err(PluginHostError::Backend(format!(
                "旁路进程 `{plugin_id}` 的 render 请求超时"
            ))),
        }
    }

    fn dispatch(
        &mut self,
        plugin_id: &str,
        event: &UiEvent,
        settings: &SettingsValues,
    ) -> Result<Option<ViewNode>, PluginHostError> {
        self.dispatch_in_window(plugin_id, None, event, settings)
    }

    fn dispatch_in_window(
        &mut self,
        plugin_id: &str,
        window_id: Option<&str>,
        event: &UiEvent,
        settings: &SettingsValues,
    ) -> Result<Option<ViewNode>, PluginHostError> {
        let (tx, rx) = mpsc::sync_channel(1);
        let frame = OutgoingFrame {
            event: Some(event.clone()),
            settings: Some(settings.clone()),
            window_id: window_id.map(str::to_string),
            ..OutgoingFrame::new("dispatch")
        };
        self.submit(plugin_id, BackendRequestKind::Dispatch, frame, Some(tx))?;
        match rx.recv_timeout(self.config.request_timeout + Duration::from_secs(1)) {
            Ok(Ok(view)) => Ok(view),
            Ok(Err(error)) => Err(PluginHostError::Backend(error)),
            Err(_) => Err(PluginHostError::Backend(format!(
                "旁路进程 `{plugin_id}` 的 dispatch 请求超时"
            ))),
        }
    }

    fn settings_changed(
        &mut self,
        plugin_id: &str,
        settings: &SettingsValues,
    ) -> Result<Option<ViewNode>, PluginHostError> {
        let (tx, rx) = mpsc::sync_channel(1);
        let frame = OutgoingFrame {
            settings: Some(settings.clone()),
            ..OutgoingFrame::new("settings_changed")
        };
        self.submit(
            plugin_id,
            BackendRequestKind::SettingsChanged,
            frame,
            Some(tx),
        )?;
        match rx.recv_timeout(self.config.request_timeout + Duration::from_secs(1)) {
            Ok(Ok(view)) => Ok(view),
            Ok(Err(error)) => Err(PluginHostError::Backend(error)),
            Err(_) => Err(PluginHostError::Backend(format!(
                "旁路进程 `{plugin_id}` 的 settings_changed 请求超时"
            ))),
        }
    }

    fn set_authorized_dirs(&mut self, dirs: &BTreeMap<String, Vec<PathBuf>>) {
        let previous = std::mem::replace(&mut self.authorized, dirs.clone());
        for (plugin_id, handle) in &self.workers {
            // 没有变化的插件不推送：避免每次同步都制造一帧无意义的 v2 消息。
            if previous.get(plugin_id) == dirs.get(plugin_id) {
                continue;
            }
            let dirs: Vec<String> = dirs
                .get(plugin_id)
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|path| path.to_string_lossy().to_string())
                .collect();
            let _ = handle.commands.send(WorkerCommand::AuthorizedDirs { dirs });
        }
    }

    fn set_wake_callback(&mut self, callback: WakeCallback) {
        self.wake = Some(Arc::clone(&callback));
        for handle in self.workers.values() {
            handle.shared.channel.set_wake(Some(Arc::clone(&callback)));
        }
    }

    fn drain_push_events(&mut self, plugin_id: &str) -> Vec<PluginPush> {
        match self.workers.get(plugin_id) {
            Some(handle) => handle.shared.channel.drain_pushes(),
            None => Vec::new(),
        }
    }

    fn send_terminal_input(&mut self, pane_id: &str, bytes: &[u8]) -> Result<(), PluginHostError> {
        let (plugin_id, local) = split_pane_id(pane_id)?;
        let handle = self
            .workers
            .get(plugin_id)
            .ok_or_else(|| PluginHostError::NotRunning(plugin_id.to_string()))?;
        handle
            .commands
            .send(WorkerCommand::TerminalInput {
                pane_id: local.to_string(),
                bytes: bytes.to_vec(),
            })
            .map_err(|_| PluginHostError::Backend("旁路 worker 已退出".to_string()))
    }

    fn resize_terminal(
        &mut self,
        pane_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<(), PluginHostError> {
        let (plugin_id, local) = split_pane_id(pane_id)?;
        let handle = self
            .workers
            .get(plugin_id)
            .ok_or_else(|| PluginHostError::NotRunning(plugin_id.to_string()))?;
        handle
            .commands
            .send(WorkerCommand::TerminalResize {
                pane_id: local.to_string(),
                cols,
                rows,
            })
            .map_err(|_| PluginHostError::Backend("旁路 worker 已退出".to_string()))
    }

    fn supports_async_requests(&self) -> bool {
        true
    }

    fn start_async(
        &mut self,
        plugin: &DiscoveredPlugin,
        settings: &SettingsValues,
        bus: &Arc<CapabilityBus>,
    ) -> Result<(), PluginHostError> {
        self.start_inner(plugin, settings, bus, true)
    }

    fn render_async(
        &mut self,
        plugin_id: &str,
        settings: &SettingsValues,
    ) -> Result<(), PluginHostError> {
        let frame = OutgoingFrame {
            settings: Some(settings.clone()),
            ..OutgoingFrame::new("render")
        };
        self.submit(plugin_id, BackendRequestKind::Render, frame, None)
    }

    fn dispatch_async(
        &mut self,
        plugin_id: &str,
        event: &UiEvent,
        settings: &SettingsValues,
    ) -> Result<(), PluginHostError> {
        self.dispatch_in_window_async(plugin_id, None, event, settings)
    }

    fn dispatch_in_window_async(
        &mut self,
        plugin_id: &str,
        window_id: Option<&str>,
        event: &UiEvent,
        settings: &SettingsValues,
    ) -> Result<(), PluginHostError> {
        let frame = OutgoingFrame {
            event: Some(event.clone()),
            settings: Some(settings.clone()),
            window_id: window_id.map(str::to_string),
            ..OutgoingFrame::new("dispatch")
        };
        self.submit(plugin_id, BackendRequestKind::Dispatch, frame, None)
    }

    fn settings_changed_async(
        &mut self,
        plugin_id: &str,
        settings: &SettingsValues,
    ) -> Result<(), PluginHostError> {
        let frame = OutgoingFrame {
            settings: Some(settings.clone()),
            ..OutgoingFrame::new("settings_changed")
        };
        self.submit(plugin_id, BackendRequestKind::SettingsChanged, frame, None)
    }

    fn respond_host_action(
        &mut self,
        plugin_id: &str,
        request_id: u64,
        ok: bool,
        path: Option<&str>,
        error: Option<&str>,
    ) -> Result<(), PluginHostError> {
        SidecarPluginBackend::respond_host_action(self, plugin_id, request_id, ok, path, error)
    }

    fn stop_all(&mut self) {
        let ids: Vec<String> = self.workers.keys().cloned().collect();
        for plugin_id in ids {
            if let Some(handle) = self.workers.remove(&plugin_id) {
                let (reply, receiver) = mpsc::sync_channel(1);
                let _ = handle.commands.send(WorkerCommand::Stop { reply });
                let _ = receiver.recv_timeout(
                    self.config.stop_grace + STOP_REQUEST_TIMEOUT + Duration::from_secs(3),
                );
            }
        }
    }
}

impl Drop for SidecarPluginBackend {
    fn drop(&mut self) {
        self.stop_all();
    }
}

// ---------------------------------------------------------------------------
// worker 线程
// ---------------------------------------------------------------------------

/// worker 主循环：独占子进程，串行处理命令；空闲时阻塞在命令队列上。
fn run_worker(
    receiver: Receiver<WorkerCommand>,
    commands: Sender<WorkerCommand>,
    shared: Arc<WorkerShared>,
    config: SidecarConfig,
    plugin_name: String,
) {
    let mut process: Option<RunningProcess> = None;
    loop {
        let timeout = match shared.channel.next_deadline() {
            Some(deadline) => deadline.saturating_duration_since(Instant::now()),
            None => WORKER_IDLE_TICK,
        };
        match receiver.recv_timeout(timeout.max(Duration::from_millis(1))) {
            Ok(command) => {
                let stop = matches!(&command, WorkerCommand::Stop { .. });
                if let Err(error) = handle_command(
                    command,
                    &mut process,
                    &shared,
                    &commands,
                    &config,
                    &plugin_name,
                ) {
                    tracing::error!(plugin = %shared.plugin_id, %error, "旁路 worker 处理命令失败");
                    shared.channel.fail_for(shared.generation(), error);
                }
                if stop {
                    // 后端已经移除了 worker 句柄；这里必须退出循环，否则本线程
                    // 会一直持有 sender 并永久阻塞在命令队列上（每轮启停泄漏一个）。
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => shared.channel.expire(),
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    if let Some(process) = process.take() {
        if let Err(error) = process.stop(&config) {
            tracing::warn!(plugin = %shared.plugin_id, %error, "worker 退出时回收旁路进程失败");
        }
    }
    shared.channel.close("旁路 worker 已退出".to_string());
}

#[allow(clippy::too_many_arguments)]
fn handle_command(
    command: WorkerCommand,
    process: &mut Option<RunningProcess>,
    shared: &Arc<WorkerShared>,
    commands: &Sender<WorkerCommand>,
    config: &SidecarConfig,
    plugin_name: &str,
) -> Result<(), String> {
    // 本代进程的代际：所有代际感知的登记 / 投递都带上它，避免与
    // `begin_new_process()` 的切换交错。
    let generation = shared.generation();
    match command {
        WorkerCommand::Start {
            plugin,
            settings,
            authorized,
            bus,
            reply,
        } => {
            if let Some(running) = process.take() {
                let _ = running.stop(config);
            }
            // 重启前先注销上一次进程注册的能力：新进程若是 v1（或不导出能力），
            // 旧 handler 指向的是已经死掉的进程，留在总线里只会让调用全部超时。
            if let Some(bus) = bus.as_ref() {
                if let Err(error) = bus.unregister_plugin(&shared.plugin_id) {
                    tracing::warn!(plugin = %shared.plugin_id, %error, "重启前注销旁路能力失败");
                }
            }
            match spawn_process(&plugin, &settings, &authorized, config, shared, plugin_name) {
                Ok((running, protocol, generation)) => {
                    *process = Some(running);
                    shared.channel.set_negotiated_for(generation, protocol);
                    if protocol >= 2 {
                        register_capabilities(shared, commands, &plugin, bus.as_ref(), config);
                    }
                    match reply {
                        Some(reply) => {
                            let _ = reply.send(Ok(()));
                        }
                        None => {
                            // 异步启动：结局走推流，渲染线程据此决定是否投递首帧渲染。
                            shared.channel.deliver_push_for(
                                generation,
                                PluginPush::RequestSettled(PluginRequestOutcome {
                                    request: BackendRequestKind::Start,
                                    request_id: 0,
                                    ok: true,
                                    error: None,
                                    view: None,
                                }),
                            );
                        }
                    }
                }
                Err(StartFailure {
                    error,
                    generation: failed_generation,
                }) => {
                    // 用**这次尝试的代际**投递：`spawn_process` 内部已经切代，
                    // 用入口处捕获的旧代际会被代际校验静默丢弃，宿主就会一直
                    // 停在 `Starting`。只交付一条失败结局：再发 `Fault` 会让
                    // 一次启动失败被计成两次故障。
                    match reply {
                        Some(reply) => {
                            let _ = reply.send(Err(error));
                        }
                        None => {
                            shared.channel.deliver_push_for(
                                failed_generation,
                                PluginPush::RequestSettled(PluginRequestOutcome {
                                    request: BackendRequestKind::Start,
                                    request_id: 0,
                                    ok: false,
                                    error: Some(error),
                                    view: None,
                                }),
                            );
                        }
                    }
                }
            }
        }
        WorkerCommand::Request {
            kind,
            mut frame,
            reply,
        } => {
            let Some(running) = process.as_mut() else {
                let error = format!("旁路进程 `{}` 未运行", shared.plugin_id);
                if let Some(reply) = reply {
                    let _ = reply.send(Err(error.clone()));
                } else {
                    shared.channel.deliver_push_for(
                        generation,
                        PluginPush::RequestSettled(PluginRequestOutcome {
                            request: kind,
                            request_id: 0,
                            ok: false,
                            error: Some(error),
                            view: None,
                        }),
                    );
                }
                return Ok(());
            };
            let request_id = shared.next_request_id();
            frame.request_id = Some(request_id);
            let pending_reply = match reply {
                Some(reply) => PendingReply::Sync(reply),
                None => PendingReply::Async,
            };
            // 先登记再写入：插件可能在 `write` 返回后的下一纳秒就回帧，读线程
            // 若在登记之前看到 response，会把它当作过期应答丢掉。
            if !shared.channel.register_for(
                generation,
                request_id,
                PendingRequest {
                    kind,
                    deadline: Instant::now() + config.request_timeout,
                    reply: pending_reply,
                },
            ) {
                let error = "旁路进程已重启，请求未发送".to_string();
                shared.channel.fail_pending_for(generation, &error);
                return Ok(());
            }
            if let Err(error) = running.send(&frame) {
                // 发送失败：立刻取回刚登记的请求，避免超时路径误报陈旧请求。
                if let Some(pending) = shared.channel.take_for(generation, request_id) {
                    deliver_settled(
                        &shared.channel,
                        generation,
                        request_id,
                        pending,
                        false,
                        Some(error),
                        None,
                    );
                }
                return Ok(());
            }
        }
        WorkerCommand::TerminalInput { pane_id, bytes } => {
            if let Some(running) = process.as_mut() {
                running.send(&OutgoingFrame {
                    pane_id: Some(pane_id),
                    bytes: Some(bytes),
                    ..OutgoingFrame::new("terminal_input")
                })?;
            }
        }
        WorkerCommand::TerminalResize {
            pane_id,
            cols,
            rows,
        } => {
            if let Some(running) = process.as_mut() {
                running.send(&OutgoingFrame {
                    pane_id: Some(pane_id),
                    cols: Some(cols),
                    rows: Some(rows),
                    ..OutgoingFrame::new("terminal_resize")
                })?;
            }
        }
        WorkerCommand::AuthorizedDirs { dirs } => {
            // 旧插件（v1）不理解这一帧：只在协商到 v2 之后发送。
            if shared.negotiated() >= 2 {
                if let Some(running) = process.as_mut() {
                    running.send(&OutgoingFrame {
                        authorized_dirs: Some(dirs),
                        ..OutgoingFrame::new("authorized_dirs_changed")
                    })?;
                }
            }
        }
        WorkerCommand::HostActionResult {
            request_id,
            ok,
            path,
            error,
        } => {
            if let Some(running) = process.as_mut() {
                running.send(&OutgoingFrame {
                    request_id: Some(request_id),
                    ok: Some(ok),
                    path,
                    error,
                    ..OutgoingFrame::new("host_action_result")
                })?;
            }
        }
        WorkerCommand::Invoke {
            method,
            params_json,
            caller,
            depth,
            reply,
        } => {
            let Some(running) = process.as_mut() else {
                let _ = reply.send(Err("旁路进程未运行".to_string()));
                return Ok(());
            };
            if shared.negotiated() < 2 {
                let _ = reply.send(Err(
                    "旁路进程协议版本过低（< 2），不支持能力调用".to_string()
                ));
                return Ok(());
            }
            let request_id = shared.next_request_id();
            let params = serde_json::from_str::<serde_json::Value>(&params_json)
                .unwrap_or(serde_json::Value::String(params_json));
            // 与普通请求同一套顺序：先登记，再写入。
            if !shared.channel.register_for(
                generation,
                request_id,
                PendingRequest {
                    kind: BackendRequestKind::Invoke,
                    deadline: Instant::now() + config.request_timeout,
                    reply: PendingReply::Invoke(reply),
                },
            ) {
                return Ok(());
            }
            if let Err(error) = running.send(&OutgoingFrame {
                request_id: Some(request_id),
                method: Some(method),
                caller: Some(caller),
                depth: Some(depth),
                params: Some(params),
                ..OutgoingFrame::new("invoke")
            }) {
                if let Some(pending) = shared.channel.take_for(generation, request_id) {
                    cancel_settled(request_id, pending, &error);
                }
            }
        }
        WorkerCommand::Stop { reply } => {
            if let Some(running) = process.take() {
                if let Err(error) = running.stop(config) {
                    tracing::warn!(plugin = %shared.plugin_id, %error, "回收旁路进程失败");
                }
            }
            shared.pid.store(0, Ordering::Relaxed);
            shared
                .channel
                .fail_pending_for(shared.generation(), "旁路进程已停止");
            let _ = reply.send(());
        }
    }
    Ok(())
}

/// 一次启动尝试的失败：带上**这次尝试实际使用的代际**。
///
/// 启动失败必须按新代际交付结局：`spawn_process` 第一件事就是
/// `begin_new_process()`，用调用前的旧代际投递会被代际校验静默丢弃，
/// 宿主于是永远停在 `Starting`。
struct StartFailure {
    error: String,
    generation: u64,
}

impl From<(String, u64)> for StartFailure {
    fn from((error, generation): (String, u64)) -> Self {
        Self { error, generation }
    }
}

/// 拉起进程、发送 `start` 帧并完成 `ready` 握手。
fn spawn_process(
    plugin: &DiscoveredPlugin,
    settings: &SettingsValues,
    authorized: &[String],
    config: &SidecarConfig,
    shared: &Arc<WorkerShared>,
    plugin_name: &str,
) -> Result<(RunningProcess, u32, u64), StartFailure> {
    // 先清掉上一个进程的协商结果、通道状态与在途请求，再拉起新进程：
    // `ready` 帧只写一次，若沿用旧值，重启后的协议版本就永远停在上一次协商
    // 的结果上；旧请求留在表里则会在新进程运行后推一条失败结局。
    let generation = shared.begin_new_process();
    let Some(loaded_program) = verify_program(plugin).ok() else {
        return Err(StartFailure {
            error: format!("旁路入口校验失败：{}", plugin.entry_path.display()),
            generation,
        });
    };
    #[cfg(unix)]
    ensure_executable(&loaded_program).map_err(|error| StartFailure {
        error: error.to_string(),
        generation,
    })?;

    let plugin_id = plugin.id().to_string();
    let package_dir = plugin.package_dir.clone();
    let authorized_json = serde_json::to_string(authorized).map_err(|error| StartFailure {
        error: format!("序列化授权目录失败：{error}"),
        generation,
    })?;

    let mut command = Command::new(&loaded_program);
    command
        .current_dir(&package_dir)
        .env("MELODY_PLUGIN_ID", &plugin_id)
        .env("MELODY_CONFIG_DIR", &config.config_root)
        .env("MELODY_AUTHORIZED_DIRS", authorized_json)
        .env("MELODY_PLUGIN_DIR", &package_dir)
        .env(
            "MELODY_PROTOCOL_VERSION",
            SIDECAR_PROTOCOL_VERSION.to_string(),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Unix：独立进程组，停机时整组回收（ACP / PTY 孙进程不会成孤儿）。
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }

    let mut child = command.spawn().map_err(|error| StartFailure {
        error: format!("启动旁路进程失败：{}：{error}", loaded_program.display()),
        generation,
    })?;
    shared.pid.store(child.id(), Ordering::Relaxed);
    let Some(stdin) = child.stdin.take() else {
        return Err(StartFailure {
            error: abort_child(child, "启动旁路进程失败：标准输入不可用".to_string()),
            generation,
        });
    };
    let Some(stdout) = child.stdout.take() else {
        return Err(StartFailure {
            error: abort_child(child, "启动旁路进程失败：标准输出不可用".to_string()),
            generation,
        });
    };
    let Some(stderr) = child.stderr.take() else {
        return Err(StartFailure {
            error: abort_child(child, "启动旁路进程失败：标准错误不可用".to_string()),
            generation,
        });
    };

    let reader = {
        let shared = Arc::clone(shared);
        let name = plugin_name.to_string();
        match thread::Builder::new()
            .name(format!("sidecar-stdout-{plugin_id}"))
            .spawn(move || read_stdout(stdout, shared, &name, generation))
        {
            Ok(handle) => handle,
            Err(error) => {
                return Err(StartFailure {
                    error: abort_child(child, format!("启动旁路进程读线程失败：{error}")),
                    generation,
                })
            }
        }
    };
    let stderr_plugin_id = plugin_id.clone();
    if let Err(error) = thread::Builder::new()
        .name(format!("sidecar-stderr-{plugin_id}"))
        .spawn(move || read_stderr(stderr, &stderr_plugin_id))
    {
        let mut process = RunningProcess {
            child,
            stdin: Some(stdin),
            reader: Some(reader),
        };
        process.close_stdin();
        terminate_process_group(&mut process.child);
        return Err(StartFailure {
            error: format!("启动旁路进程日志线程失败：{error}"),
            generation,
        });
    }

    let mut process = RunningProcess {
        child,
        stdin: Some(stdin),
        reader: Some(reader),
    };
    // 先注册 pending 再发送：插件可能在 `write` 返回后的下一纳秒就回帧，
    // 读线程若在注册之前看到 response，会把它当作过期应答丢掉。
    // request_id 跨进程重启单调递增，旧进程的应答不可能命中新进程的请求。
    let start_request_id = shared.next_request_id();
    let (tx, rx) = mpsc::sync_channel(1);
    if !shared.channel.register_for(
        generation,
        start_request_id,
        PendingRequest {
            kind: BackendRequestKind::Start,
            deadline: Instant::now() + config.request_timeout,
            reply: PendingReply::Sync(tx),
        },
    ) {
        return Err(StartFailure {
            error: "旁路进程代际已切换，放弃启动".to_string(),
            generation,
        });
    }
    let start_frame = OutgoingFrame {
        request_id: Some(start_request_id),
        protocol: Some(SIDECAR_PROTOCOL_VERSION),
        min_protocol: Some(SIDECAR_PROTOCOL_MIN),
        plugin_id: Some(plugin_id.clone()),
        plugin_dir: Some(package_dir.to_string_lossy().to_string()),
        config_dir: Some(config.config_root.to_string_lossy().to_string()),
        authorized_dirs: Some(authorized.to_vec()),
        settings: Some(settings.clone()),
        ..OutgoingFrame::new("start")
    };
    if let Err(error) = process.send(&start_frame) {
        // 发送失败：清理刚注册的 pending，避免超时路径误报一条陈旧请求。
        shared.channel.take_for(generation, start_request_id);
        return Err(StartFailure { error, generation });
    }
    match rx.recv_timeout(config.request_timeout) {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => return Err(StartFailure { error, generation }),
        Err(_) => {
            return Err(StartFailure {
                error: format!(
                    "旁路进程 `{plugin_id}` 在 {:?} 内没有响应 start 请求",
                    config.request_timeout
                ),
                generation,
            })
        }
    }
    // `ready` 握手：旧插件不发 `ready`，超时后按 v1 兼容继续。
    let protocol = match shared.channel.wait_ready(generation, config.ready_timeout) {
        Some(protocol) => {
            if !(SIDECAR_PROTOCOL_MIN..=SIDECAR_PROTOCOL_VERSION).contains(&protocol) {
                return Err(StartFailure {
                    error: format!(
                        "旁路进程 `{plugin_id}` 的协议版本 {protocol} 不在支持范围 \
                         {}..={SIDECAR_PROTOCOL_VERSION} 内",
                        SIDECAR_PROTOCOL_MIN
                    ),
                    generation,
                });
            }
            protocol
        }
        None => {
            tracing::info!(
                plugin = %plugin_id,
                "旁路进程未发送 ready 帧，按协议 v1 兼容运行"
            );
            1
        }
    };
    tracing::info!(plugin = %plugin_id, protocol, generation, "旁路进程已就绪");
    Ok((process, protocol, generation))
}

/// 把清单里的 `[[exports]]` 注册到能力总线：`invoke` 转成 NDJSON 帧。
fn register_capabilities(
    shared: &Arc<WorkerShared>,
    commands: &Sender<WorkerCommand>,
    plugin: &DiscoveredPlugin,
    bus: Option<&Arc<CapabilityBus>>,
    config: &SidecarConfig,
) {
    let Some(bus) = bus else {
        return;
    };
    if plugin.manifest.exports.is_empty() {
        return;
    }
    let handler = Arc::new(SidecarCapabilityHandler {
        plugin_id: shared.plugin_id.clone(),
        commands: commands.clone(),
        timeout: config.request_timeout,
    });
    if let Err(error) = bus.register_plugin(&plugin.manifest, handler) {
        tracing::warn!(plugin = %shared.plugin_id, %error, "旁路能力注册失败");
    }
}

/// 把能力总线调用转发给旁路进程。
struct SidecarCapabilityHandler {
    plugin_id: String,
    commands: Sender<WorkerCommand>,
    timeout: Duration,
}

impl CapabilityHandler for SidecarCapabilityHandler {
    fn invoke(&self, request: &CapabilityRequest<'_>) -> Result<String, BusError> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.commands
            .send(WorkerCommand::Invoke {
                method: request.method.to_string(),
                params_json: request.params_json.to_string(),
                caller: request.caller_id.to_string(),
                depth: request.depth,
                reply: tx,
            })
            .map_err(|_| {
                BusError::HandlerFailed(format!("旁路进程 `{}` 的 worker 已退出", self.plugin_id))
            })?;
        match rx.recv_timeout(self.timeout) {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(error)) => Err(BusError::HandlerFailed(error)),
            Err(_) => Err(BusError::HandlerFailed(format!(
                "旁路进程 `{}` 的能力调用超时（{:?}）",
                self.plugin_id, self.timeout
            ))),
        }
    }
}

// ---------------------------------------------------------------------------
// 读线程
// ---------------------------------------------------------------------------

/// stdout 读线程：阻塞按行读，解析后入队 / 回填应答。
fn read_stdout(stdout: ChildStdout, shared: Arc<WorkerShared>, plugin_name: &str, generation: u64) {
    let mut reader = BufReader::new(stdout);
    loop {
        match read_frame_line(&mut reader, MAX_SIDECAR_FRAME_BYTES) {
            Ok(None) => {
                let reason = format!(
                    "旁路进程 `{}` 已关闭标准输出（进程退出或主动关闭）",
                    shared.plugin_id
                );
                shared.channel.fail_pending_for(generation, &reason);
                shared.channel.fail_for(generation, reason);
                return;
            }
            Ok(Some(line)) => {
                if line.trim().is_empty() {
                    continue;
                }
                if !dispatch_line(&line, &shared, plugin_name, generation) {
                    return;
                }
            }
            Err(error) => {
                let reason = format!(
                    "读取旁路进程 `{}` 的标准输出失败：{error}",
                    shared.plugin_id
                );
                shared.channel.fail_pending_for(generation, &reason);
                shared.channel.fail_for(generation, reason);
                return;
            }
        }
    }
}

/// 解析一行并投递；返回 `false` 表示协议错误，读线程必须停下。
fn dispatch_line(
    line: &str,
    shared: &Arc<WorkerShared>,
    plugin_name: &str,
    generation: u64,
) -> bool {
    let value: serde_json::Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(error) => {
            let reason = format!(
                "旁路进程 `{}` 输出了非法 JSON（帧边界已不可信）：{error}",
                shared.plugin_id
            );
            shared.channel.fail_pending_for(generation, &reason);
            shared.channel.fail_for(generation, reason);
            return false;
        }
    };
    // 刻意**不**在这里做「先检查代际」的预检：预检与后续消费之间存在
    // TOCTOU 窗口。代际校验全部下沉到每个分支的 `*_for(generation, …)`，
    // 在各自临界区内与消费一起完成。
    let kind = value
        .get("type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    if !KNOWN_FRAME_KINDS.contains(&kind.as_str()) {
        tracing::warn!(plugin = %shared.plugin_id, frame = %kind, "忽略未知的旁路帧类型");
        return true;
    }
    let Ok(frame) = serde_json::from_value::<IncomingFrame>(value) else {
        let reason = format!("旁路进程 `{}` 的 `{kind}` 帧字段非法", shared.plugin_id);
        shared.channel.fail_pending_for(generation, &reason);
        shared.channel.fail_for(generation, reason);
        return false;
    };

    match frame {
        IncomingFrame::Ready {
            protocol,
            plugin_version,
        } => {
            tracing::info!(
                plugin = %shared.plugin_id,
                protocol,
                version = plugin_version.as_deref().unwrap_or("-"),
                "旁路进程 ready"
            );
            shared.channel.mark_ready_for(generation, protocol);
        }
        IncomingFrame::Response {
            request_id,
            ok,
            error,
            view,
            result,
        } => {
            let Some(pending) = shared.channel.take_for(generation, request_id) else {
                tracing::warn!(
                    plugin = %shared.plugin_id,
                    request_id,
                    "收到没有对应在途请求的应答，已忽略"
                );
                return true;
            };
            if let PendingReply::Invoke(reply) = pending.reply {
                let outcome = if ok {
                    Ok(result
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "null".to_string()))
                } else {
                    Err(error.unwrap_or_else(|| "未提供原因".to_string()))
                };
                let _ = reply.send(outcome);
            } else {
                deliver_settled(
                    &shared.channel,
                    generation,
                    request_id,
                    pending,
                    ok,
                    error,
                    view,
                );
            }
        }
        IncomingFrame::ViewReplaced { view } => match view.validate() {
            Ok(()) => shared
                .channel
                .deliver_push_for(generation, PluginPush::ViewReplaced(view)),
            Err(error) => {
                // 视图错误只丢这一帧（不重排、不自动重推），不判进程死刑；
                // 但要把原因推给宿主 UI，否则界面会静默停在旧树上。
                tracing::error!(plugin = %shared.plugin_id, %error, "旁路进程推送的视图非法，已丢弃");
                shared.channel.deliver_push_for(
                    generation,
                    PluginPush::ViewRejected {
                        reason: error.to_string(),
                    },
                );
            }
        },
        IncomingFrame::ViewPatched { ops } => {
            shared
                .channel
                .deliver_push_for(generation, PluginPush::ViewPatched(ops));
        }
        IncomingFrame::TerminalOutput { pane_id, bytes } => {
            if bytes.len() > MAX_TERMINAL_CHUNK_BYTES {
                tracing::error!(
                    plugin = %shared.plugin_id,
                    size = bytes.len(),
                    limit = MAX_TERMINAL_CHUNK_BYTES,
                    "旁路进程终端输出块过大，已丢弃"
                );
                return true;
            }
            shared.channel.deliver_push_for(
                generation,
                PluginPush::TerminalOutput {
                    pane_id: qualify_pane_id(&shared.plugin_id, &pane_id),
                    bytes,
                },
            );
        }
        IncomingFrame::Notification {
            title,
            subtitle,
            body,
            silent,
            action_id,
        } => {
            shared.channel.deliver_push_for(
                generation,
                PluginPush::Notification(PluginNotification {
                    plugin_id: shared.plugin_id.clone(),
                    plugin_name: plugin_name.to_string(),
                    title: truncate_chars(&title, MAX_NOTIFICATION_TITLE_LEN),
                    subtitle: subtitle
                        .map(|text| truncate_chars(&text, MAX_NOTIFICATION_SUBTITLE_LEN)),
                    body: truncate_chars(&body, MAX_NOTIFICATION_BODY_LEN),
                    silent,
                    action_id: action_id.map(|id| {
                        truncate_chars(&id, crate::notifications::MAX_NOTIFICATION_ACTION_ID_LEN)
                    }),
                }),
            );
        }
        IncomingFrame::ClipboardWrite { text } => {
            shared.channel.deliver_push_for(
                generation,
                PluginPush::HostAction(HostActionRequest::ClipboardWrite {
                    plugin_id: shared.plugin_id.clone(),
                    text: truncate_chars(&text, crate::notifications::MAX_CLIPBOARD_TEXT_LEN),
                }),
            );
        }
        IncomingFrame::PickPath {
            request_id,
            mode,
            title,
        } => {
            let mode = match mode.as_str() {
                "directory" => PathPickMode::Directory,
                _ => PathPickMode::File,
            };
            shared.channel.deliver_push_for(
                generation,
                PluginPush::HostAction(HostActionRequest::PickPath {
                    plugin_id: shared.plugin_id.clone(),
                    request_id,
                    mode,
                    title: title.map(|text| truncate_chars(&text, 128)),
                }),
            );
        }
        IncomingFrame::AuthorizeDir { request_id, path } => {
            shared.channel.deliver_push_for(
                generation,
                PluginPush::HostAction(HostActionRequest::AuthorizeDir {
                    plugin_id: shared.plugin_id.clone(),
                    request_id,
                    path,
                }),
            );
        }
        // 窗口请求只在读线程上**入队**，不做语义判定：窗口数量上限、id 是否
        // 已存在、渲染树是否合法，都要在持有窗口句柄的渲染线程上判断（那是
        // 唯一能真正开窗 / 改树的地方）。判定结果由渲染线程经
        // `respond_host_action` 回填，插件拿到 `ok=false` 与原因。
        IncomingFrame::OpenWindow { request_id, spec } => {
            shared.channel.deliver_push_for(
                generation,
                PluginPush::Window(WindowRequest {
                    request_id,
                    action: WindowAction::Open(spec),
                }),
            );
        }
        IncomingFrame::UpdateWindow { request_id, update } => {
            shared.channel.deliver_push_for(
                generation,
                PluginPush::Window(WindowRequest {
                    request_id,
                    action: WindowAction::Update(update),
                }),
            );
        }
        IncomingFrame::CloseWindow { request_id, close } => {
            shared.channel.deliver_push_for(
                generation,
                PluginPush::Window(WindowRequest {
                    request_id,
                    action: WindowAction::Close(close),
                }),
            );
        }
        IncomingFrame::Fault { message } => {
            let reason = format!(
                "旁路进程 `{}` 报告故障：{}",
                shared.plugin_id,
                if message.is_empty() {
                    "未提供原因"
                } else {
                    &message
                }
            );
            // 用 `fail_for` 而不是入队一条普通故障：它同时把通道标记为关闭，
            // 且代际不匹配时两件事都不做（旧进程的 fault 不能关闭新代状态）。
            shared.channel.fail_for(generation, reason);
        }
        IncomingFrame::Log { level, message } => {
            log_from_plugin(&shared.plugin_id, &level, &message);
        }
    }
    true
}

/// stderr 读线程：旁路日志，不参与协议。
fn read_stderr(stderr: std::process::ChildStderr, plugin_id: &str) {
    let mut reader = BufReader::new(stderr);
    loop {
        match read_frame_line(&mut reader, MAX_STDERR_LINE_BYTES) {
            Ok(None) => return,
            Ok(Some(line)) => {
                let line = line.trim_end();
                if !line.is_empty() {
                    tracing::warn!(plugin = %plugin_id, "旁路进程 stderr：{line}");
                }
            }
            Err(error) if error.kind() == ErrorKind::InvalidData => {
                tracing::warn!(
                    plugin = %plugin_id,
                    limit = MAX_STDERR_LINE_BYTES,
                    "旁路进程 stderr 有一行无法解析（超长或非 UTF-8），已跳过"
                );
            }
            Err(_) => return,
        }
    }
}

fn log_from_plugin(plugin_id: &str, level: &str, message: &str) {
    match level {
        "error" | "fault" => tracing::error!(plugin = %plugin_id, "旁路进程日志：{message}"),
        "warn" | "warning" => tracing::warn!(plugin = %plugin_id, "旁路进程日志：{message}"),
        "debug" => tracing::debug!(plugin = %plugin_id, "旁路进程日志：{message}"),
        "trace" => tracing::trace!(plugin = %plugin_id, "旁路进程日志：{message}"),
        _ => tracing::info!(plugin = %plugin_id, "旁路进程日志：{message}"),
    }
}

/// 有界按行读取：超过 `limit` 字节返回 `InvalidData`，绝不无限分配。
fn read_frame_line(reader: &mut impl BufRead, limit: usize) -> std::io::Result<Option<String>> {
    let mut buffer: Vec<u8> = Vec::new();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if buffer.is_empty() {
                return Ok(None);
            }
            break;
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let take = match newline {
            Some(index) => index + 1,
            None => available.len(),
        };
        if buffer.len() + take > limit {
            // 丢弃这一行剩余部分，避免把超长行一直留在管道里。
            reader.consume(take);
            return Err(std::io::Error::new(
                ErrorKind::InvalidData,
                format!("单帧超过 {limit} 字节上限"),
            ));
        }
        buffer.extend_from_slice(&available[..take]);
        reader.consume(take);
        if newline.is_some() {
            break;
        }
    }
    while buffer
        .last()
        .is_some_and(|byte| matches!(*byte, b'\n' | b'\r'))
    {
        buffer.pop();
    }
    String::from_utf8(buffer)
        .map(Some)
        .map_err(|_| std::io::Error::new(ErrorKind::InvalidData, "帧不是合法 UTF-8"))
}

// ---------------------------------------------------------------------------
// 辅助
// ---------------------------------------------------------------------------

/// 取锁：中毒时取回内部值（一次 panic 不应让整个插件永久不可用）。
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// spawn 失败时回收 Child，避免泄漏。
fn abort_child(mut child: Child, message: String) -> String {
    terminate_process_group(&mut child);
    let _ = child.wait();
    message
}

/// 终止整个进程组（Unix）/ 进程树（Windows）。
///
/// 不引入 `unsafe`：Unix 上调用系统 `kill` 命令给负 pid（进程组）发信号，
/// Windows 上调用 `taskkill /T /F`。先 TERM 再 KILL，给插件一次清理机会。
fn terminate_process_group(child: &mut Child) {
    terminate_group(child.id());
    // 兜底：进程组命令失败时至少杀掉直接子进程。
    let _ = child.kill();
}

/// 只终止进程组 / 进程树，不碰直接子进程的句柄（它可能已经被 `wait` 回收）。
fn terminate_group(pid: u32) {
    #[cfg(unix)]
    {
        let group = format!("-{pid}");
        let _ = Command::new("kill")
            .args(["-TERM", group.as_str()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        thread::sleep(Duration::from_millis(100));
        let _ = Command::new("kill")
            .args(["-KILL", group.as_str()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// 退出状态的中文描述。
fn describe_exit(status: ExitStatus) -> String {
    match (status.success(), status.code()) {
        (true, Some(code)) => format!("退出码 {code}"),
        (false, Some(code)) => format!("异常退出码 {code}"),
        (_, None) => "被信号终止".to_string(),
    }
}

/// 把局部面板 id 变成全局 id：`<plugin_id>:<local>`。
fn qualify_pane_id(plugin_id: &str, pane_id: &str) -> String {
    format!("{plugin_id}{PANE_ID_SEPARATOR}{pane_id}")
}

/// 拆分全局面板 id；缺插件前缀时报中文错误。
fn split_pane_id(pane_id: &str) -> Result<(&str, &str), PluginHostError> {
    match pane_id.split_once(PANE_ID_SEPARATOR) {
        Some((plugin_id, local)) if !plugin_id.is_empty() && !local.is_empty() => {
            Ok((plugin_id, local))
        }
        _ => Err(PluginHostError::Backend(format!(
            "终端面板 id 缺少插件前缀（应为 `<plugin_id>:<局部 id>`）：`{pane_id}`"
        ))),
    }
}

/// 按字符数截断（通知字段有长度上限，超长不应导致整帧被拒）。
fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    text.chars().take(limit).collect()
}

/// 校验旁路入口的真实文件（发现期已经查过一遍，这里是热替换后的纵深防御）。
fn verify_program(plugin: &DiscoveredPlugin) -> Result<PathBuf, PluginHostError> {
    let path = plugin.entry_path.clone();
    let metadata = std::fs::symlink_metadata(&path).map_err(|error| {
        PluginHostError::Backend(format!("读取旁路入口失败：{}：{error}", path.display()))
    })?;
    if metadata.file_type().is_symlink() {
        return Err(PluginHostError::Backend(format!(
            "旁路入口不能是符号链接：{}",
            path.display()
        )));
    }
    if !metadata.is_file() {
        return Err(PluginHostError::Backend(format!(
            "旁路入口不是普通文件：{}",
            path.display()
        )));
    }
    let size = metadata.len();
    if size == 0 {
        return Err(PluginHostError::Backend(format!(
            "旁路入口为空：{}",
            path.display()
        )));
    }
    if size > melody_core::MAX_PLUGIN_ENTRY_BYTES {
        return Err(PluginHostError::Backend(format!(
            "旁路入口过大：{}（{size} 字节，上限 {}）",
            path.display(),
            melody_core::MAX_PLUGIN_ENTRY_BYTES
        )));
    }
    let canonical = std::fs::canonicalize(&path).map_err(|error| {
        PluginHostError::Backend(format!("解析旁路入口路径失败：{}：{error}", path.display()))
    })?;
    let canonical_dir = std::fs::canonicalize(&plugin.package_dir).map_err(|error| {
        PluginHostError::Backend(format!(
            "解析插件目录失败：{}：{error}",
            plugin.package_dir.display()
        ))
    })?;
    if !canonical.starts_with(&canonical_dir) {
        return Err(PluginHostError::Backend(format!(
            "旁路入口越出插件包：{}",
            canonical.display()
        )));
    }
    Ok(canonical)
}

/// Unix 上补可执行位（市场安装解压不还原权限位，spawn 前必须显式设置）。
#[cfg(unix)]
fn ensure_executable(path: &std::path::Path) -> Result<(), PluginHostError> {
    use std::os::unix::fs::PermissionsExt;

    let metadata = std::fs::metadata(path).map_err(|error| {
        PluginHostError::Backend(format!("读取旁路入口权限失败：{}：{error}", path.display()))
    })?;
    let mut permissions = metadata.permissions();
    if permissions.mode() & 0o111 != 0 {
        return Ok(());
    }
    permissions.set_mode(permissions.mode() | 0o755);
    std::fs::set_permissions(path, permissions).map_err(|error| {
        PluginHostError::Backend(format!(
            "设置旁路入口可执行位失败：{}：{error}",
            path.display()
        ))
    })
}

#[cfg(test)]
mod generation_tests {
    use super::*;

    fn shared() -> WorkerShared {
        WorkerShared::new("melody.test.gen", None)
    }

    /// 重启时旧代际的在途请求必须立刻作废：同步等待者收到取消结果，
    /// 异步结局不再推流（否则会把新进程标成故障）。
    #[test]
    fn begin_new_process_cancels_pending_of_the_previous_generation() {
        let shared = shared();
        let (sync_tx, sync_rx) = mpsc::sync_channel(1);
        let stale_generation = shared.generation();
        assert!(shared.channel.register_for(
            stale_generation,
            1,
            PendingRequest {
                kind: BackendRequestKind::Render,
                deadline: Instant::now() + Duration::from_secs(60),
                reply: PendingReply::Sync(sync_tx),
            },
        ));
        assert!(shared.channel.register_for(
            stale_generation,
            2,
            PendingRequest {
                kind: BackendRequestKind::Dispatch,
                deadline: Instant::now() + Duration::from_secs(60),
                reply: PendingReply::Async,
            },
        ));

        let generation = shared.begin_new_process();

        assert_eq!(generation, stale_generation + 1);
        assert!(
            lock(&shared.channel.state).pending.is_empty(),
            "旧代际请求必须全部移除"
        );
        match sync_rx.try_recv() {
            Ok(Err(reason)) => assert!(reason.contains("重启"), "取消原因应说明重启：{reason}"),
            Ok(Ok(_)) => panic!("旧代际的同步请求必须失败，不能返回视图"),
            Err(error) => panic!("旧代际的同步等待者必须立刻收到取消结果：{error}"),
        }
        assert!(
            shared.channel.drain_pushes().is_empty(),
            "旧代际的异步结局不得推给新进程"
        );
    }

    /// 旧代际的推流（视图 / 终端 / 故障）一律丢弃，新代际正常入队。
    #[test]
    fn stale_generation_pushes_are_dropped() {
        let shared = shared();
        let stale = shared.generation();
        let current = shared.begin_new_process();

        shared
            .channel
            .deliver_push_for(stale, PluginPush::ViewReplaced(ViewNode::text("旧视图")));
        shared.channel.deliver_push_for(
            stale,
            PluginPush::TerminalOutput {
                pane_id: "melody.test.gen:pane".to_string(),
                bytes: b"stale".to_vec(),
            },
        );
        shared.channel.deliver_push_for(
            stale,
            PluginPush::Fault {
                reason: "旧进程退出".to_string(),
            },
        );
        assert!(
            shared.channel.drain_pushes().is_empty(),
            "旧代际的推流一条都不能进新进程队列"
        );

        shared
            .channel
            .deliver_push_for(current, PluginPush::ViewReplaced(ViewNode::text("新视图")));
        let pushes = shared.channel.drain_pushes();
        assert_eq!(pushes.len(), 1);
        assert!(
            matches!(&pushes[0], PluginPush::ViewReplaced(view) if view == &ViewNode::text("新视图"))
        );
    }

    /// 重启前已经入队的推流（读线程在代际切换的瞬间写进队列）也必须清空：
    /// 新进程的界面不能显示上一代的视图或终端字节。
    #[test]
    fn queued_pushes_from_before_the_restart_are_cleared() {
        let shared = shared();
        let current = shared.generation();
        shared
            .channel
            .deliver_push_for(current, PluginPush::ViewReplaced(ViewNode::text("旧视图")));
        shared.channel.deliver_push_for(
            current,
            PluginPush::TerminalOutput {
                pane_id: "melody.test.gen:pane".to_string(),
                bytes: b"stale".to_vec(),
            },
        );
        assert_eq!(shared.channel.drain_pushes().len(), 2, "前提：队列里有两帧");

        let current = shared.generation();
        shared
            .channel
            .deliver_push_for(current, PluginPush::ViewReplaced(ViewNode::text("旧视图")));
        shared.channel.deliver_push_for(
            current,
            PluginPush::TerminalOutput {
                pane_id: "melody.test.gen:pane".to_string(),
                bytes: b"stale".to_vec(),
            },
        );
        shared.begin_new_process();
        assert!(
            shared.channel.drain_pushes().is_empty(),
            "重启必须清空上一代已经入队的推流"
        );
    }

    /// TOCTOU 回归：旧代际的应答不能取走新代际同号 pending。
    ///
    /// 旧实现先 `generation()` 预检、再进锁 `take`，两步之间若发生
    /// `begin_new_process()`，旧读线程就会拿走新进程的请求（`start` 每代都从
    /// 同号开始，命中概率最高）。现在校验与消费在同一临界区完成。
    #[test]
    fn stale_generation_cannot_take_new_generation_pending() {
        let shared = shared();
        let stale = shared.generation();
        let current = shared.begin_new_process();

        // 新代际登记一个请求，编号与旧代际可能复用的编号完全相同。
        let (tx, rx) = mpsc::sync_channel(1);
        assert!(shared.channel.register_for(
            current,
            1,
            PendingRequest {
                kind: BackendRequestKind::Render,
                deadline: Instant::now() + Duration::from_secs(60),
                reply: PendingReply::Sync(tx),
            },
        ));

        // 旧代际读线程拿着旧代际号来取同一个编号：必须取不到。
        assert!(
            shared.channel.take_for(stale, 1).is_none(),
            "旧代际不得取走新代际的 pending"
        );
        // 新代际自己仍然取得到，说明请求没被误消费。
        assert!(
            shared.channel.take_for(current, 1).is_some(),
            "新代际必须仍持有自己的 pending"
        );
        drop(rx);
    }

    /// TOCTOU 回归：旧代际的 host-action / fault 帧不能进入新代际队列。
    #[test]
    fn stale_generation_host_action_and_fault_do_not_reach_new_generation() {
        let shared = shared();
        let stale = shared.generation();
        let current = shared.begin_new_process();

        for push in [
            PluginPush::HostAction(HostActionRequest::ClipboardWrite {
                plugin_id: "melody.test.gen".to_string(),
                text: "旧进程".to_string(),
            }),
            PluginPush::HostAction(HostActionRequest::PickPath {
                plugin_id: "melody.test.gen".to_string(),
                request_id: 1,
                mode: PathPickMode::Directory,
                title: None,
            }),
            PluginPush::Fault {
                reason: "旧进程故障".to_string(),
            },
        ] {
            shared.channel.deliver_push_for(stale, push);
        }
        shared
            .channel
            .fail_for(stale, "旧进程标准输出关闭".to_string());

        assert!(
            shared.channel.drain_pushes().is_empty(),
            "旧代际的宿主动作与故障都不能进入新代际队列"
        );
        assert!(
            lock(&shared.channel.state).closed.is_none(),
            "旧代际的故障不能关闭新代际"
        );

        // 新代际的同类帧正常入队。
        shared.channel.deliver_push_for(
            current,
            PluginPush::HostAction(HostActionRequest::ClipboardWrite {
                plugin_id: "melody.test.gen".to_string(),
                text: "新进程".to_string(),
            }),
        );
        assert_eq!(shared.channel.drain_pushes().len(), 1);
    }

    /// `request_id` 跨进程重启单调递增：不复号，旧应答就不可能命中新请求。
    #[test]
    fn request_ids_stay_monotonic_across_restarts() {
        let shared = shared();
        let first: Vec<u64> = (0..3).map(|_| shared.next_request_id()).collect();
        shared.begin_new_process();
        let second: Vec<u64> = (0..3).map(|_| shared.next_request_id()).collect();
        shared.begin_new_process();
        let third = shared.next_request_id();

        assert_eq!(first, vec![1, 2, 3]);
        assert_eq!(second, vec![4, 5, 6], "重启后不得从 1 重新编号");
        assert_eq!(third, 7);
    }

    /// 非法整树视图：不投递 `ViewReplaced`，但必须投递一条 `ViewRejected`，
    /// 让宿主 UI 能把「插件在推坏视图、界面停在旧树」显示出来。
    #[test]
    fn dispatch_line_forwards_invalid_view_as_rejected_push() {
        let shared = Arc::new(shared());
        let generation = shared.generation();

        let dup_button = |label: &str| ViewNode::Button {
            id: "dup".to_string(),
            label: label.to_string(),
            style: melody_plugin_api::ButtonStyle::Primary,
            disabled: false,
            icon: None,
            tooltip: None,
            loading: false,
            size: Default::default(),
        };
        let invalid = ViewNode::VStack {
            gap: melody_plugin_api::Spacing::Sm,
            align: melody_plugin_api::StackAlign::Start,
            justify: melody_plugin_api::StackJustify::Start,
            fill: false,
            children: vec![dup_button("A"), dup_button("B")],
        };
        let line = serde_json::json!({ "type": "view_replaced", "view": invalid }).to_string();
        assert!(
            dispatch_line(&line, &shared, "测试插件", generation),
            "非法视图是应用层错误，不该判成协议错误"
        );

        let pushes = shared.channel.drain_pushes();
        match pushes.as_slice() {
            [PluginPush::ViewRejected { reason }] => {
                assert!(
                    reason.contains("dup"),
                    "拒绝原因要带上校验错误，实际是：{reason}"
                );
            }
            other => panic!("应只投递一条 ViewRejected，实际是 {other:?}"),
        }

        // 合法视图照旧投递 `ViewReplaced`，不产生拒绝提示。
        let valid =
            serde_json::json!({ "type": "view_replaced", "view": ViewNode::text("合法视图") })
                .to_string();
        assert!(dispatch_line(&valid, &shared, "测试插件", generation));
        assert!(matches!(
            shared.channel.drain_pushes().as_slice(),
            [PluginPush::ViewReplaced(_)]
        ));
    }

    /// 走真实 `dispatch_line`：旧代际读线程送来的宿主动作与故障帧一条都不能
    /// 落到新代际队列里，旧 `fault` 也不能关闭新代际。
    ///
    /// 这一条与 `stale_generation_host_action_and_fault_do_not_reach_new_generation`
    /// 互补：后者直接调 `deliver_push_for`，只覆盖投递函数本身；这里覆盖
    /// `dispatch_line` 的四个分支是否真的带上了读线程的代际。
    #[test]
    fn dispatch_line_drops_stale_host_action_and_fault_frames() {
        let shared = Arc::new(shared());
        let stale = shared.generation();
        shared.begin_new_process();

        let frames = [
            r#"{"type":"clipboard_write","text":"旧进程"}"#,
            r#"{"type":"pick_path","request_id":7,"mode":"directory","title":"旧"}"#,
            r#"{"type":"authorize_dir","request_id":8,"path":"/tmp/old"}"#,
            r#"{"type":"fault","message":"旧进程故障"}"#,
        ];
        for line in frames {
            assert!(
                dispatch_line(line, &shared, "测试插件", stale),
                "旧代际的帧应被静默丢弃而不是判成协议错误：{line}"
            );
        }
        assert!(
            shared.channel.drain_pushes().is_empty(),
            "旧代际的宿主动作与故障都不能进入新代际队列"
        );
        assert!(
            lock(&shared.channel.state).closed.is_none(),
            "旧代际的 fault 不能关闭新代际"
        );

        // 同一个通道、同样的帧，用当前代际就必须全部生效。
        let current = shared.generation();
        for line in &frames[..3] {
            assert!(dispatch_line(line, &shared, "测试插件", current));
        }
        let pushes = shared.channel.drain_pushes();
        assert_eq!(pushes.len(), 3, "当前代际的宿主动作必须入队：{pushes:?}");
        assert!(matches!(
            &pushes[0],
            PluginPush::HostAction(HostActionRequest::ClipboardWrite { text, .. }) if text == "旧进程"
        ));
        assert!(matches!(
            &pushes[1],
            PluginPush::HostAction(HostActionRequest::PickPath { request_id: 7, .. })
        ));
        assert!(matches!(
            &pushes[2],
            PluginPush::HostAction(HostActionRequest::AuthorizeDir { request_id: 8, .. })
        ));

        assert!(dispatch_line(frames[3], &shared, "测试插件", current));
        let fault = shared.channel.drain_pushes();
        assert!(
            matches!(&fault[0], PluginPush::Fault { reason } if reason.contains("旧进程故障")),
            "当前代际的 fault 必须入队：{fault:?}"
        );
        assert!(
            lock(&shared.channel.state).closed.is_some(),
            "当前代际的 fault 必须关闭通道"
        );
    }

    /// 三个窗口帧都要进推流队列，且带上插件给的 `request_id`。
    #[test]
    fn window_frames_queue_with_their_request_ids() {
        let shared = Arc::new(shared());
        let generation = shared.generation();

        let frames = [
            r#"{"type":"open_window","request_id":1,"window_id":"preview","title":"预览","width":600,"height":400,"floating":true,"view":{"type":"text","content":"内容"}}"#,
            r#"{"type":"update_window","request_id":2,"window_id":"preview","view":{"type":"text","content":"新"}}"#,
            r#"{"type":"close_window","request_id":3,"window_id":"preview"}"#,
        ];
        for line in frames {
            assert!(
                dispatch_line(line, &shared, "测试插件", generation),
                "合法窗口帧不能被判成协议错误：{line}"
            );
        }

        let pushes = shared.channel.drain_pushes();
        assert_eq!(pushes.len(), 3, "三个窗口帧都必须入队：{pushes:?}");
        match &pushes[0] {
            PluginPush::Window(WindowRequest {
                request_id: Some(1),
                action: WindowAction::Open(spec),
            }) => {
                assert_eq!(spec.window_id, "preview");
                assert_eq!(spec.title, "预览");
                assert!(spec.floating);
                assert_eq!(spec.width, Some(600.0));
            }
            other => panic!("期望 open_window，得到 {other:?}"),
        }
        match &pushes[1] {
            PluginPush::Window(WindowRequest {
                request_id: Some(2),
                action: WindowAction::Update(update),
            }) => {
                assert_eq!(update.window_id, "preview");
                assert!(update.view.is_some());
            }
            other => panic!("期望 update_window，得到 {other:?}"),
        }
        match &pushes[2] {
            PluginPush::Window(WindowRequest {
                request_id: Some(3),
                action: WindowAction::Close(close),
            }) => assert_eq!(close.window_id, "preview"),
            other => panic!("期望 close_window，得到 {other:?}"),
        }
    }

    /// `request_id` 可以省略：插件明确表示「不需要应答」。
    #[test]
    fn window_frames_without_request_id_still_queue() {
        let shared = Arc::new(shared());
        let generation = shared.generation();
        assert!(dispatch_line(
            r#"{"type":"close_window","window_id":"preview"}"#,
            &shared,
            "测试插件",
            generation
        ));
        let pushes = shared.channel.drain_pushes();
        assert!(matches!(
            &pushes[0],
            PluginPush::Window(WindowRequest {
                request_id: None,
                ..
            })
        ));
    }

    /// 旧代际的窗口帧不能进入新代际队列。
    #[test]
    fn stale_generation_window_frames_are_dropped() {
        let shared = Arc::new(shared());
        let stale = shared.generation();
        shared.begin_new_process();
        assert!(dispatch_line(
            r#"{"type":"open_window","request_id":9,"window_id":"ghost","view":{"type":"text","content":"x"}}"#,
            &shared,
            "测试插件",
            stale
        ));
        assert!(
            shared.channel.drain_pushes().is_empty(),
            "旧代际的 open_window 不能落到新代际"
        );
    }

    /// 旧代际的 `fail` 不能把新进程标成故障。
    #[test]
    fn stale_generation_fault_does_not_close_the_new_process() {
        let shared = shared();
        let stale = shared.generation();
        shared.begin_new_process();

        shared
            .channel
            .fail_for(stale, "旧进程标准输出关闭".to_string());
        assert!(
            shared.channel.drain_pushes().is_empty(),
            "旧代际的故障不得推流"
        );
        assert!(
            lock(&shared.channel.state).closed.is_none(),
            "新进程不能被旧代际的故障关闭"
        );
    }
}
