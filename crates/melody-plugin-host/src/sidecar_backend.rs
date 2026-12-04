//! 旁路进程（Sidecar）后端：拉起包内原生二进制，用 NDJSON 帧通信。
//!
//! # 传输形状
//!
//! stdin / stdout 各一行一个 JSON（NDJSON）：
//!
//! ```text
//! 宿主 → 插件  start / render / dispatch / settings_changed / stop（都带 request_id）
//!              terminal_input / terminal_resize / shutdown（单向，无应答）
//! 插件 → 宿主  response（回显 request_id，可带 view）
//!              view_replaced / view_patched / terminal_output / notification（主动推流）
//!              log（结构化日志，可缺省）
//! ```
//!
//! stderr 是旁路日志通道：按行读出后写进 `tracing`，永远不参与协议解析。
//!
//! # 线程模型
//!
//! 每个进程两条守护线程：stdout 读线程（阻塞在 `fill_buf` 上，空闲 0% CPU）
//! 与 stderr 读线程。读线程只做「解析 → 入队 → 唤醒」，绝不碰视图树；请求线程
//! 用 `Condvar` 等应答，超时返回 [`PluginHostError::Backend`]，不做轮询。
//!
//! # 进程回收
//!
//! `stop` / `unload` / `Drop` 走同一条阶梯：`stop` 请求 → `shutdown` 帧 →
//! 关 stdin → 等 [`SidecarConfig::stop_grace`] → `kill` + `wait`。stdout 读到
//! EOF 后读线程自然结束，`Drop` 里 join 回收；异常退出只会让**这个**插件报错，
//! 其它插件与宿主不受影响。
//!
//! # 安全
//!
//! 全文件安全 Rust（workspace 禁止 `unsafe`）；spawn 前重新做「非符号链接、
//! 非空、≤ 64 MiB、canonicalize 后仍在包内」的入口校验，Unix 上补 `0o755`
//! （市场安装不还原权限位）。锁中毒一律 `match` 后取回内部值，不 `unwrap`。

use std::{
    collections::{BTreeMap, VecDeque},
    io::{BufRead, BufReader, ErrorKind, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio},
    sync::{Arc, Condvar, Mutex, MutexGuard},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use melody_core::plugin::{CapabilityBus, DiscoveredPlugin};
use melody_plugin_api::{
    PluginManifest, RuntimeTier, SettingsValues, UiEvent, ViewNode, ViewPatchOp,
};
use serde::{Deserialize, Serialize};

use crate::{
    backend::{PluginBackend, PluginPush, WakeCallback},
    error::PluginHostError,
    notifications::{
        PluginNotification, MAX_NOTIFICATION_BODY_LEN, MAX_NOTIFICATION_SUBTITLE_LEN,
        MAX_NOTIFICATION_TITLE_LEN,
    },
};

/// 后端类型标识。
pub const SIDECAR_BACKEND_KIND: &str = "sidecar";
/// 旁路进程协议版本（与 WASM `ABI_VERSION` 独立编号）。
pub const SIDECAR_PROTOCOL_VERSION: u32 = 1;
/// 单帧（一行 NDJSON）字节上限：1 MiB，与 WASM 返回值上限一致。
pub const MAX_SIDECAR_FRAME_BYTES: usize = 1024 * 1024;
/// 待处理推流队列容量：满了丢弃新帧并记错误，绝不阻塞读线程。
pub const MAX_PENDING_PUSHES: usize = 64;
/// 单个终端输出块的字节上限（超出丢弃并记错误）。
pub const MAX_TERMINAL_CHUNK_BYTES: usize = 64 * 1024;
/// 默认请求-响应超时。
pub const DEFAULT_SIDECAR_TIMEOUT: Duration = Duration::from_secs(10);
/// 默认优雅退出等待（关 stdin 之后）。
pub const DEFAULT_STOP_GRACE: Duration = Duration::from_secs(2);
/// `stop` 请求的应答等待上限（尽力而为，超时继续走强杀阶梯）。
const STOP_REQUEST_TIMEOUT: Duration = Duration::from_millis(500);
/// 关闭阶梯里的状态轮询间隔（只在停机路径上使用，空闲路径零轮询）。
const STOP_POLL_INTERVAL: Duration = Duration::from_millis(20);
/// stderr 单行记录上限（超出截断后记日志，避免一行 spam 撑爆终端）。
const MAX_STDERR_LINE_BYTES: usize = 8192;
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
    /// 关 stdin 之后等待进程自行退出的时间。
    pub stop_grace: Duration,
}

impl SidecarConfig {
    /// 默认配置。
    pub fn new(config_root: impl Into<PathBuf>) -> Self {
        Self {
            config_root: config_root.into(),
            request_timeout: DEFAULT_SIDECAR_TIMEOUT,
            stop_grace: DEFAULT_STOP_GRACE,
        }
    }

    /// 调整请求超时（测试用）。
    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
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
    package_dir: PathBuf,
    program: PathBuf,
}

/// 宿主发给旁路进程的一帧。
///
/// 用一个「宽结构 + 可选字段」而不是每种请求一个类型：协议是自描述的
/// （`type` 字段决定语义），宽结构让序列化路径只有一条，也方便测试直接核对
/// 原始 JSON。
#[derive(Debug, Default, Serialize)]
struct OutgoingFrame<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    request_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    protocol: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plugin_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plugin_dir: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    config_dir: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    authorized_dirs: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    settings: Option<&'a SettingsValues>,
    #[serde(skip_serializing_if = "Option::is_none")]
    event: Option<&'a UiEvent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pane_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bytes: Option<&'a [u8]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cols: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rows: Option<u16>,
}

/// 一个请求的应答。
#[derive(Debug, Clone)]
struct SidecarResponse {
    request_id: u64,
    ok: bool,
    error: Option<String>,
    view: Option<ViewNode>,
}

/// 旁路进程可能发来的帧。
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum IncomingFrame {
    Response {
        request_id: u64,
        #[serde(default)]
        ok: bool,
        #[serde(default)]
        error: Option<String>,
        #[serde(default)]
        view: Option<ViewNode>,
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
    },
    Log {
        #[serde(default)]
        level: String,
        #[serde(default)]
        message: String,
    },
}

/// 已知的帧类型：未知 `type` 只记日志后丢弃（向前兼容），不当作协议错误。
const KNOWN_FRAME_KINDS: [&str; 6] = [
    "response",
    "view_replaced",
    "view_patched",
    "terminal_output",
    "notification",
    "log",
];

/// 进程读写之间共享的状态。
#[derive(Default)]
struct ChannelState {
    responses: VecDeque<SidecarResponse>,
    /// 只属于本通道（= 本进程 = 本插件）的推流队列。
    ///
    /// 一个 [`Channel`] 在 spawn 时绑定唯一的 `plugin_id`，读线程投递时天然
    /// 按「产生该帧的进程」入队；后端按插件取用时也只碰对应进程的通道，
    /// 因此不同 sidecar 插件的推流永远不会混进同一个队列。
    pushes: VecDeque<PluginPush>,
    closed: Option<String>,
}

/// 读线程与请求线程之间的同步点。
///
/// `Condvar` 让请求线程在「没有应答」时真正睡眠：空闲时整条链路只有两次阻塞
/// 的管道读（stdout / stderr），没有任何定时器。
struct Channel {
    plugin_id: String,
    state: Mutex<ChannelState>,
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

    fn is_closed(&self) -> bool {
        lock(&self.state).closed.is_some()
    }

    /// 记录关闭原因并唤醒所有等待者（首个原因优先，后续只是补充）。
    fn close(&self, reason: String) {
        {
            let mut state = lock(&self.state);
            if state.closed.is_none() {
                state.closed = Some(reason);
            }
        }
        self.ready.notify_all();
    }

    fn deliver_response(&self, response: SidecarResponse) {
        {
            let mut state = lock(&self.state);
            state.responses.push_back(response);
        }
        self.ready.notify_all();
    }

    /// 入队一条推流并唤醒渲染线程；队列满时丢弃新帧并记错误。
    fn deliver_push(&self, push: PluginPush) {
        let accepted = {
            let mut state = lock(&self.state);
            if state.pushes.len() >= MAX_PENDING_PUSHES {
                false
            } else {
                state.pushes.push_back(push);
                true
            }
        };
        if accepted {
            let callback = lock(&self.wake).clone();
            if let Some(callback) = callback {
                callback(&self.plugin_id);
            }
        } else {
            tracing::error!(
                plugin = %self.plugin_id,
                "旁路进程推流队列已满（{MAX_PENDING_PUSHES} 帧），丢弃新帧"
            );
        }
    }

    fn drain_pushes(&self) -> Vec<PluginPush> {
        let mut state = lock(&self.state);
        std::mem::take(&mut state.pushes).into_iter().collect()
    }
}

/// 一个运行中的旁路进程。
struct SidecarProcess {
    plugin_id: String,
    child: Child,
    stdin: Option<ChildStdin>,
    channel: Arc<Channel>,
    reader: Option<JoinHandle<()>>,
    stderr_reader: Option<JoinHandle<()>>,
    next_request_id: u64,
}

impl SidecarProcess {
    /// 拉起进程并启动两条读线程。
    fn spawn(
        plugin_id: &str,
        plugin_name: &str,
        program: &Path,
        package_dir: &Path,
        config: &SidecarConfig,
        authorized: &[PathBuf],
        wake: Option<WakeCallback>,
    ) -> Result<Self, PluginHostError> {
        #[cfg(unix)]
        ensure_executable(program)?;

        let authorized_dirs: Vec<String> = authorized
            .iter()
            .map(|path| path.to_string_lossy().to_string())
            .collect();
        let authorized_json = serde_json::to_string(&authorized_dirs)
            .map_err(|error| PluginHostError::Backend(format!("序列化授权目录失败：{error}")))?;

        let mut child = Command::new(program)
            .current_dir(package_dir)
            .env("MELODY_PLUGIN_ID", plugin_id)
            .env("MELODY_CONFIG_DIR", &config.config_root)
            .env("MELODY_AUTHORIZED_DIRS", authorized_json)
            .env("MELODY_PLUGIN_DIR", package_dir)
            .env(
                "MELODY_PROTOCOL_VERSION",
                SIDECAR_PROTOCOL_VERSION.to_string(),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| {
                PluginHostError::Backend(format!(
                    "启动旁路进程失败：{}：{error}",
                    program.display()
                ))
            })?;

        let Some(stdin) = child.stdin.take() else {
            return Err(abort_child(
                child,
                "启动旁路进程失败：标准输入不可用".to_string(),
            ));
        };
        let Some(stdout) = child.stdout.take() else {
            return Err(abort_child(
                child,
                "启动旁路进程失败：标准输出不可用".to_string(),
            ));
        };
        let Some(stderr) = child.stderr.take() else {
            return Err(abort_child(
                child,
                "启动旁路进程失败：标准错误不可用".to_string(),
            ));
        };

        let channel = Arc::new(Channel::new(plugin_id, wake));
        let reader = match thread::Builder::new()
            .name(format!("sidecar-stdout-{plugin_id}"))
            .spawn({
                let channel = Arc::clone(&channel);
                let plugin_name = plugin_name.to_string();
                move || read_stdout(stdout, channel, &plugin_name)
            }) {
            Ok(handle) => handle,
            Err(error) => {
                return Err(abort_child(
                    child,
                    format!("启动旁路进程读线程失败：{error}"),
                ));
            }
        };
        let stderr_plugin_id = plugin_id.to_string();
        let stderr_reader = match thread::Builder::new()
            .name(format!("sidecar-stderr-{plugin_id}"))
            .spawn(move || read_stderr(stderr, &stderr_plugin_id))
        {
            Ok(handle) => handle,
            Err(error) => {
                // 读线程已经起来了：先杀子进程让管道 EOF，再回收线程，避免泄漏。
                return Err(abort_child_with_reader(
                    child,
                    reader,
                    format!("启动旁路进程日志线程失败：{error}"),
                ));
            }
        };

        Ok(Self {
            plugin_id: plugin_id.to_string(),
            child,
            stdin: Some(stdin),
            channel,
            reader: Some(reader),
            stderr_reader: Some(stderr_reader),
            next_request_id: 0,
        })
    }

    fn send_frame<T: Serialize>(&mut self, frame: &T) -> Result<(), PluginHostError> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(PluginHostError::Backend(format!(
                "旁路进程 `{}` 的标准输入已关闭",
                self.plugin_id
            )));
        };
        let mut line = serde_json::to_string(frame)
            .map_err(|error| PluginHostError::Backend(format!("序列化旁路请求失败：{error}")))?;
        line.push('\n');
        stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.flush())
            .map_err(|error| {
                PluginHostError::Backend(format!("写入旁路进程 `{}` 失败：{error}", self.plugin_id))
            })
    }

    /// 发一个带 `request_id` 的请求并等待对应应答。
    fn request(
        &mut self,
        mut frame: OutgoingFrame<'_>,
        timeout: Duration,
    ) -> Result<SidecarResponse, PluginHostError> {
        self.next_request_id = self.next_request_id.saturating_add(1);
        let request_id = self.next_request_id;
        frame.request_id = Some(request_id);
        let kind = frame.kind;

        if self.channel.is_closed() {
            if let Some(detail) = self.exit_detail() {
                return Err(PluginHostError::Backend(detail));
            }
        }
        self.send_frame(&frame)?;
        self.wait_response(request_id, kind, timeout)
    }

    fn wait_response(
        &mut self,
        request_id: u64,
        kind: &str,
        timeout: Duration,
    ) -> Result<SidecarResponse, PluginHostError> {
        let channel = Arc::clone(&self.channel);
        let deadline = Instant::now() + timeout;
        let mut state = lock(&channel.state);
        loop {
            if let Some(index) = state
                .responses
                .iter()
                .position(|response| response.request_id == request_id)
            {
                if let Some(response) = state.responses.remove(index) {
                    return Ok(response);
                }
            }
            // 后续请求的应答都回来了，说明这一条的应答被插件丢了：别再等满超时。
            if state
                .responses
                .iter()
                .any(|response| response.request_id > request_id)
            {
                return Err(PluginHostError::Backend(format!(
                    "旁路进程 `{}` 丢失了 `{kind}` 请求的应答",
                    self.plugin_id
                )));
            }
            if let Some(reason) = state.closed.clone() {
                drop(state);
                let detail = self.exit_detail().unwrap_or(reason);
                return Err(PluginHostError::Backend(detail));
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(PluginHostError::Backend(format!(
                    "旁路进程 `{}` 在 {timeout:?} 内没有响应 `{kind}` 请求",
                    self.plugin_id
                )));
            }
            let (guard, _) = match channel.ready.wait_timeout(state, deadline - now) {
                Ok(pair) => pair,
                Err(poisoned) => poisoned.into_inner(),
            };
            state = guard;
        }
    }

    /// 查询进程退出状态（`None` 表示仍在运行）。
    fn exit_detail(&mut self) -> Option<String> {
        match self.child.try_wait() {
            Ok(Some(status)) => Some(format!(
                "旁路进程 `{}` 已退出（{}）",
                self.plugin_id,
                describe_exit(status)
            )),
            Ok(None) => None,
            Err(error) => Some(format!(
                "无法获取旁路进程 `{}` 的退出状态：{error}",
                self.plugin_id
            )),
        }
    }

    fn close_stdin(&mut self) {
        // `ChildStdin` 的 `Drop` 会关闭管道：插件读到 EOF 就该自行退出。
        self.stdin.take();
    }

    fn send_terminal_input(&mut self, pane_id: &str, bytes: &[u8]) -> Result<(), PluginHostError> {
        self.send_frame(&OutgoingFrame {
            kind: "terminal_input",
            pane_id: Some(pane_id),
            bytes: Some(bytes),
            ..OutgoingFrame::default()
        })
    }

    fn resize_terminal(
        &mut self,
        pane_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<(), PluginHostError> {
        self.send_frame(&OutgoingFrame {
            kind: "terminal_resize",
            pane_id: Some(pane_id),
            cols: Some(cols),
            rows: Some(rows),
            ..OutgoingFrame::default()
        })
    }

    fn join_readers(&mut self) {
        if let Some(handle) = self.reader.take() {
            if handle.join().is_err() {
                tracing::error!(plugin = %self.plugin_id, "旁路进程读线程 panic");
            }
        }
        if let Some(handle) = self.stderr_reader.take() {
            if handle.join().is_err() {
                tracing::error!(plugin = %self.plugin_id, "旁路进程日志线程 panic");
            }
        }
    }
}

impl Drop for SidecarProcess {
    fn drop(&mut self) {
        // 兜底：无论从哪条路径离开（含未 `stop` 就 `unload` / 后端整体析构），
        // 都不允许留下孤儿进程。正常路径已经在 `stop_process` 里回收过了，
        // 这里再 `try_wait`/`kill`/`wait` 一次是幂等的。
        self.close_stdin();
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            if let Err(error) = self.child.kill() {
                tracing::warn!(plugin = %self.plugin_id, %error, "兜底强杀旁路进程失败");
            }
        }
        if let Err(error) = self.child.wait() {
            tracing::warn!(plugin = %self.plugin_id, %error, "兜底回收旁路进程失败");
        }
        self.join_readers();
    }
}

/// 旁路进程后端。
pub struct SidecarPluginBackend {
    config: SidecarConfig,
    loaded: BTreeMap<String, LoadedSidecar>,
    processes: BTreeMap<String, SidecarProcess>,
    authorized: BTreeMap<String, Vec<PathBuf>>,
    wake: Option<WakeCallback>,
}

impl std::fmt::Debug for SidecarPluginBackend {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SidecarPluginBackend")
            .field("config", &self.config)
            .field("loaded", &self.loaded.keys().collect::<Vec<_>>())
            .field("running", &self.processes.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl SidecarPluginBackend {
    /// 创建后端。
    pub fn new(config: SidecarConfig) -> Self {
        Self {
            config,
            loaded: BTreeMap::new(),
            processes: BTreeMap::new(),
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
        self.processes.contains_key(plugin_id)
    }

    /// 活进程的操作系统进程号（诊断 / 测试用）。
    pub fn process_id(&self, plugin_id: &str) -> Option<u32> {
        self.processes
            .get(plugin_id)
            .map(|process| process.child.id())
    }

    fn process(&mut self, plugin_id: &str) -> Result<&mut SidecarProcess, PluginHostError> {
        self.processes
            .get_mut(plugin_id)
            .ok_or_else(|| PluginHostError::NotRunning(plugin_id.to_string()))
    }

    /// 停止并回收一个进程（幂等；不依赖能力总线）。
    fn stop_process(&mut self, plugin_id: &str) -> Result<(), PluginHostError> {
        let Some(mut process) = self.processes.remove(plugin_id) else {
            return Ok(());
        };
        // 1. 尽力发 `stop` 请求（插件可据此落盘状态）；超时/失败都不影响后续。
        let _ = process.request(
            OutgoingFrame {
                kind: "stop",
                ..OutgoingFrame::default()
            },
            STOP_REQUEST_TIMEOUT,
        );
        // 2. `shutdown` 帧 + 关 stdin：正常实现读到 EOF 应自行退出。
        let _ = process.send_frame(&serde_json::json!({ "type": "shutdown" }));
        process.close_stdin();
        // 3. 有界等待：只在停机路径上轮询，空闲路径零轮询。
        let deadline = Instant::now() + self.config.stop_grace;
        loop {
            match process.child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        break;
                    }
                    thread::sleep(STOP_POLL_INTERVAL);
                }
                Err(error) => {
                    tracing::warn!(plugin = %plugin_id, %error, "查询旁路进程状态失败");
                    break;
                }
            }
        }
        // 4. 仍未退出就强杀，然后 `wait` 回收（`Drop` 里还有一道兜底）。
        if !matches!(process.child.try_wait(), Ok(Some(_))) {
            if let Err(error) = process.child.kill() {
                tracing::warn!(plugin = %plugin_id, %error, "强杀旁路进程失败");
            }
        }
        match process.child.wait() {
            Ok(status) => tracing::debug!(
                plugin = %plugin_id,
                exit = %describe_exit(status),
                "旁路进程已回收"
            ),
            Err(error) => tracing::warn!(plugin = %plugin_id, %error, "回收旁路进程失败"),
        }
        // 5. 等两条读线程结束（进程已死，管道 EOF 后它们会自行退出）。
        process.join_readers();
        Ok(())
    }

    /// 把应答翻译成 `Ok(view?)`。
    fn accept_response(
        plugin_id: &str,
        kind: &str,
        response: SidecarResponse,
    ) -> Result<Option<ViewNode>, PluginHostError> {
        if response.ok {
            return Ok(response.view);
        }
        let reason = response.error.unwrap_or_else(|| "未提供原因".to_string());
        Err(PluginHostError::Backend(format!(
            "旁路进程 `{plugin_id}` 拒绝了 `{kind}` 请求：{reason}"
        )))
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
        let program = verify_program(plugin)?;
        self.loaded.insert(
            plugin.id().to_string(),
            LoadedSidecar {
                manifest: plugin.manifest.clone(),
                package_dir: plugin.package_dir.clone(),
                program,
            },
        );
        Ok(())
    }

    fn unload(&mut self, plugin_id: &str) -> Result<(), PluginHostError> {
        let result = self.stop_process(plugin_id);
        self.loaded.remove(plugin_id);
        result
    }

    fn start(
        &mut self,
        plugin: &DiscoveredPlugin,
        settings: &SettingsValues,
        bus: &Arc<CapabilityBus>,
    ) -> Result<(), PluginHostError> {
        // 旁路进程的能力导出目前还没有进程内桥接：装不了 handler 就不要假装注册了。
        // 能力桥接（把 `invoke` 转成 NDJSON 帧）留待后续，见 docs/19 §1.6。
        let _ = bus;
        let plugin_id = plugin.id().to_string();
        if self.processes.contains_key(&plugin_id) {
            self.stop_process(&plugin_id)?;
        }
        if !self.loaded.contains_key(&plugin_id) {
            self.load(plugin, settings)?;
        }
        let Some(loaded) = self.loaded.get(&plugin_id) else {
            return Err(PluginHostError::Backend(format!(
                "插件 `{plugin_id}` 尚未加载，无法启动旁路进程"
            )));
        };
        let authorized = self.authorized.get(&plugin_id).cloned().unwrap_or_default();
        let plugin_dir = loaded.package_dir.to_string_lossy().to_string();
        let config_dir = self.config.config_root.to_string_lossy().to_string();

        let mut process = SidecarProcess::spawn(
            &plugin_id,
            &loaded.manifest.name,
            &loaded.program,
            &loaded.package_dir,
            &self.config,
            &authorized,
            self.wake.clone(),
        )?;
        let authorized_strings: Vec<String> = authorized
            .iter()
            .map(|path| path.to_string_lossy().to_string())
            .collect();
        let frame = OutgoingFrame {
            kind: "start",
            protocol: Some(SIDECAR_PROTOCOL_VERSION),
            plugin_id: Some(&plugin_id),
            plugin_dir: Some(&plugin_dir),
            config_dir: Some(&config_dir),
            authorized_dirs: Some(&authorized_strings),
            settings: Some(settings),
            ..OutgoingFrame::default()
        };
        let response = process.request(frame, self.config.request_timeout)?;
        Self::accept_response(&plugin_id, "start", response)?;
        // 失败时 `process` 会在 `?` 处 drop，`Drop` 负责 kill + wait。
        self.processes.insert(plugin_id, process);
        Ok(())
    }

    fn stop(&mut self, plugin_id: &str, _bus: &Arc<CapabilityBus>) -> Result<(), PluginHostError> {
        self.stop_process(plugin_id)
    }

    fn render(
        &mut self,
        plugin_id: &str,
        settings: &SettingsValues,
    ) -> Result<ViewNode, PluginHostError> {
        let timeout = self.config.request_timeout;
        let frame = OutgoingFrame {
            kind: "render",
            settings: Some(settings),
            ..OutgoingFrame::default()
        };
        let response = self.process(plugin_id)?.request(frame, timeout)?;
        match Self::accept_response(plugin_id, "render", response)? {
            Some(view) => Ok(view),
            None => Err(PluginHostError::Backend(format!(
                "旁路进程 `{plugin_id}` 的 render 应答缺少 view 字段"
            ))),
        }
    }

    fn dispatch(
        &mut self,
        plugin_id: &str,
        event: &UiEvent,
        settings: &SettingsValues,
    ) -> Result<Option<ViewNode>, PluginHostError> {
        let timeout = self.config.request_timeout;
        let frame = OutgoingFrame {
            kind: "dispatch",
            event: Some(event),
            settings: Some(settings),
            ..OutgoingFrame::default()
        };
        let response = self.process(plugin_id)?.request(frame, timeout)?;
        Self::accept_response(plugin_id, "dispatch", response)
    }

    fn settings_changed(
        &mut self,
        plugin_id: &str,
        settings: &SettingsValues,
    ) -> Result<Option<ViewNode>, PluginHostError> {
        let timeout = self.config.request_timeout;
        let frame = OutgoingFrame {
            kind: "settings_changed",
            settings: Some(settings),
            ..OutgoingFrame::default()
        };
        let response = self.process(plugin_id)?.request(frame, timeout)?;
        Self::accept_response(plugin_id, "settings_changed", response)
    }

    fn set_authorized_dirs(&mut self, dirs: &BTreeMap<String, Vec<PathBuf>>) {
        // 环境变量只能在 spawn 时注入：已经在跑的进程要等下一次启动（热重载 /
        // 重新启用）才会看到新的授权目录。这与 WASM 侧「随时同步」的语义不同，
        // 但插件进程本来就无法改自己继承的环境，属于操作系统层面的硬约束。
        self.authorized = dirs.clone();
    }

    fn set_wake_callback(&mut self, callback: WakeCallback) {
        self.wake = Some(Arc::clone(&callback));
        // 已经在跑的进程也要换成新回调，否则热重载前起的插件永远叫不醒 UI。
        for process in self.processes.values() {
            process.channel.set_wake(Some(Arc::clone(&callback)));
        }
    }

    fn drain_push_events(&mut self, plugin_id: &str) -> Vec<PluginPush> {
        // 每个插件一个进程、一个 `Channel`，队列本身就是按插件隔离的；
        // 只取请求方自己的通道，绝不合并其它进程的帧。插件没在跑时没有队列，
        // 返回空列表（推流只属于活着的进程）。
        match self.processes.get_mut(plugin_id) {
            Some(process) => process.channel.drain_pushes(),
            None => Vec::new(),
        }
    }

    fn send_terminal_input(&mut self, pane_id: &str, bytes: &[u8]) -> Result<(), PluginHostError> {
        let (plugin_id, local) = split_pane_id(pane_id)?;
        self.process(plugin_id)?.send_terminal_input(local, bytes)
    }

    fn resize_terminal(
        &mut self,
        pane_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<(), PluginHostError> {
        let (plugin_id, local) = split_pane_id(pane_id)?;
        self.process(plugin_id)?.resize_terminal(local, cols, rows)
    }
}

impl Drop for SidecarPluginBackend {
    fn drop(&mut self) {
        let plugin_ids: Vec<String> = self.processes.keys().cloned().collect();
        for plugin_id in plugin_ids {
            if let Err(error) = self.stop_process(&plugin_id) {
                tracing::warn!(plugin = %plugin_id, %error, "后端析构时停止旁路进程失败");
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 读线程
// ---------------------------------------------------------------------------

/// stdout 读线程：阻塞按行读，解析后入队 + 唤醒。
fn read_stdout(stdout: ChildStdout, channel: Arc<Channel>, plugin_name: &str) {
    let mut reader = BufReader::new(stdout);
    loop {
        match read_frame_line(&mut reader, MAX_SIDECAR_FRAME_BYTES) {
            Ok(None) => {
                channel.close(format!(
                    "旁路进程 `{}` 已关闭标准输出（进程退出或主动关闭）",
                    channel.plugin_id
                ));
                return;
            }
            Ok(Some(line)) => {
                if line.trim().is_empty() {
                    continue;
                }
                if !dispatch_line(&line, &channel, plugin_name) {
                    return;
                }
            }
            Err(error) => {
                channel.close(format!(
                    "读取旁路进程 `{}` 的标准输出失败：{error}",
                    channel.plugin_id
                ));
                return;
            }
        }
    }
}

/// 解析一行并投递；返回 `false` 表示协议错误，读线程必须停下。
fn dispatch_line(line: &str, channel: &Channel, plugin_name: &str) -> bool {
    let value: serde_json::Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(error) => {
            channel.close(format!(
                "旁路进程 `{}` 输出了非法 JSON（帧边界已不可信）：{error}",
                channel.plugin_id
            ));
            return false;
        }
    };
    let kind = value
        .get("type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    if !KNOWN_FRAME_KINDS.contains(&kind.as_str()) {
        tracing::warn!(plugin = %channel.plugin_id, frame = %kind, "忽略未知的旁路帧类型");
        return true;
    }
    let Ok(frame) = serde_json::from_value::<IncomingFrame>(value) else {
        channel.close(format!(
            "旁路进程 `{}` 的 `{kind}` 帧字段非法",
            channel.plugin_id
        ));
        return false;
    };

    match frame {
        IncomingFrame::Response {
            request_id,
            ok,
            error,
            view,
        } => channel.deliver_response(SidecarResponse {
            request_id,
            ok,
            error,
            view,
        }),
        IncomingFrame::ViewReplaced { view } => match view.validate() {
            Ok(()) => channel.deliver_push(PluginPush::ViewReplaced(view)),
            Err(error) => {
                // 视图错误只丢这一帧（不重排、不自动重推），不判进程死刑。
                tracing::error!(plugin = %channel.plugin_id, %error, "旁路进程推送的视图非法，已丢弃");
            }
        },
        IncomingFrame::ViewPatched { ops } => {
            channel.deliver_push(PluginPush::ViewPatched(ops));
        }
        IncomingFrame::TerminalOutput { pane_id, bytes } => {
            if bytes.len() > MAX_TERMINAL_CHUNK_BYTES {
                tracing::error!(
                    plugin = %channel.plugin_id,
                    size = bytes.len(),
                    limit = MAX_TERMINAL_CHUNK_BYTES,
                    "旁路进程终端输出块过大，已丢弃"
                );
                return true;
            }
            channel.deliver_push(PluginPush::TerminalOutput {
                pane_id: qualify_pane_id(&channel.plugin_id, &pane_id),
                bytes,
            });
        }
        IncomingFrame::Notification {
            title,
            subtitle,
            body,
            silent,
        } => {
            channel.deliver_push(PluginPush::Notification(PluginNotification {
                plugin_id: channel.plugin_id.clone(),
                plugin_name: plugin_name.to_string(),
                title: truncate_chars(&title, MAX_NOTIFICATION_TITLE_LEN),
                subtitle: subtitle.map(|text| truncate_chars(&text, MAX_NOTIFICATION_SUBTITLE_LEN)),
                body: truncate_chars(&body, MAX_NOTIFICATION_BODY_LEN),
                silent,
            }));
        }
        IncomingFrame::Log { level, message } => {
            log_from_plugin(&channel.plugin_id, &level, &message);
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
fn abort_child(mut child: Child, message: String) -> PluginHostError {
    if let Err(error) = child.kill() {
        tracing::warn!(%error, "中止旁路进程失败");
    }
    if let Err(error) = child.wait() {
        tracing::warn!(%error, "回收失败的旁路进程失败");
    }
    PluginHostError::Backend(message)
}

/// spawn 读到一半失败：杀进程 + 回收已经起来的读线程。
fn abort_child_with_reader(
    child: Child,
    reader: JoinHandle<()>,
    message: String,
) -> PluginHostError {
    let error = abort_child(child, message);
    if reader.join().is_err() {
        tracing::error!("旁路进程读线程 panic");
    }
    error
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
fn ensure_executable(path: &Path) -> Result<(), PluginHostError> {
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
