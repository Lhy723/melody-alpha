//! 极轻的本地 PTY 管理：`portable-pty` + 一个阻塞读线程。
//!
//! 这一层只负责「起进程、收发字节、收尺寸、收尸」四件事：
//!
//! - **零异步**：不依赖 `tokio`，读线程用 `std::thread` 阻塞读，输出进
//!   [`PtySession::drain_output`] 的 256 KiB 环形回放缓冲（UI 晚一帧接入也能
//!   补到之前的提示符与首屏输出）；
//! - **零协议**：不依赖 `agents-protocol`，调用方拿到的是裸字节，VT 解析交给
//!   `melody-app` 的终端表面；
//! - **不留下孤儿进程**：unix 下 shell 由 `portable-pty` `setsid` 成会话首进程，
//!   回收时 `killpg` 整组；[`Drop`] 走同一条 [`PtySession::kill_and_wait`]。
//!
//! # 用法
//!
//! ```ignore
//! let mut pty = PtySession::spawn(workspace_dir, None, 80, 24)?;
//! pty.write_input(b"ls\r")?;
//! for bytes in pty.drain_output() { term.feed(&bytes); }
//! pty.resize(100, 30)?;
//! pty.kill_and_wait();
//! ```

use std::{
    io::{Read, Write},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};

/// 回放缓冲上限：UI 晚接入时可以补到最近 256 KiB 输出。
pub const REPLAY_LIMIT: usize = 256 * 1024;

/// 关闭时等待读线程的最长时间。
///
/// 读线程持有 `try_clone_reader` 复制出的 fd，仅关主端不保证它立刻醒来；
/// 300ms 足够常规 shell 在 `SIGHUP` 后退出，超时就直接 detach，绝不让 UI
/// 线程在 `join` 上无限阻塞。
const READER_JOIN_TIMEOUT: Duration = Duration::from_millis(300);

/// PTY 启停失败。
#[derive(Debug)]
pub enum PtyError {
    /// `portable-pty` 打开 PTY / 起进程失败。
    Spawn(String),
    /// 写入 / 尺寸调整失败。
    Io(std::io::Error),
}

impl std::fmt::Display for PtyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn(message) => write!(f, "启动终端失败：{message}"),
            Self::Io(error) => write!(f, "终端 IO 失败：{error}"),
        }
    }
}

impl std::error::Error for PtyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Spawn(_) => None,
            Self::Io(error) => Some(error),
        }
    }
}

impl From<std::io::Error> for PtyError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// 读线程与 `drain_output` 共享的输出缓冲。
struct Buffer {
    data: Vec<u8>,
    /// 已经交给 UI 的前缀长度；下次 `drain_output` 从这里开始切。
    consumed: usize,
}

impl Buffer {
    fn new() -> Self {
        Self {
            data: Vec::new(),
            consumed: 0,
        }
    }

    /// 追加输出；超过 [`REPLAY_LIMIT`] 时从最旧的一侧丢弃。
    fn push(&mut self, bytes: &[u8]) {
        self.data.extend_from_slice(bytes);
        let overflow = self.data.len().saturating_sub(REPLAY_LIMIT);
        if overflow > 0 {
            self.data.drain(..overflow);
            self.consumed = self.consumed.saturating_sub(overflow);
        }
    }

    /// 取走自上次以来新增的输出。
    fn take(&mut self) -> Vec<u8> {
        let tail = self.data.split_off(self.consumed);
        self.data.clear();
        self.consumed = 0;
        tail
    }
}

struct Shared {
    buffer: Mutex<Buffer>,
    /// 读线程已到 EOF（shell 退出或 PTY 关闭）。
    eof: AtomicBool,
}

/// 一个本地 PTY 会话。
pub struct PtySession {
    /// 关闭时先 `take()`：主端 fd 一关，阻塞在读线程里的 `read` 立即返回，
    /// 不会再因为从端还开着而无限等 EOF。
    master: Option<Box<dyn MasterPty + Send>>,
    child: Box<dyn Child + Send + Sync>,
    writer: Box<dyn Write + Send>,
    shared: Arc<Shared>,
    reader: Option<JoinHandle<()>>,
    exited: bool,
    exit_code: Option<i32>,
}

impl PtySession {
    /// 在 `cwd` 启动 `shell`（`None` 时取 `$SHELL` / 平台默认 shell）。
    ///
    /// `cols` / `rows` 会钳制到至少 1；首个 `PtySize` 在起进程前就位，shell
    /// 的 `$COLUMNS` / `$LINES` 一启动就是正确值。
    pub fn spawn(
        cwd: impl AsRef<Path>,
        shell: Option<&str>,
        cols: u16,
        rows: u16,
    ) -> Result<Self, PtyError> {
        let pair = native_pty_system()
            .openpty(size(cols, rows))
            .map_err(|error| PtyError::Spawn(error.to_string()))?;

        let shell = shell
            .map(str::to_owned)
            .or_else(|| std::env::var("SHELL").ok())
            .unwrap_or_else(default_shell);
        let mut command = CommandBuilder::new(&shell);
        command.cwd(cwd.as_ref());
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        #[cfg(windows)]
        command.args(["-NoLogo"]);

        let child = pair
            .slave
            .spawn_command(command)
            .map_err(|error| PtyError::Spawn(error.to_string()))?;
        // 必须尽早丢掉从端：否则即使 shell 退出，读端也等不到 EOF。
        drop(pair.slave);

        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|error| PtyError::Spawn(error.to_string()))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|error| PtyError::Spawn(error.to_string()))?;

        let shared = Arc::new(Shared {
            buffer: Mutex::new(Buffer::new()),
            eof: AtomicBool::new(false),
        });
        let reader_shared = Arc::clone(&shared);
        let read_thread = thread::Builder::new()
            .name("melody-pty-reader".to_owned())
            .spawn(move || read_loop(reader, &reader_shared))
            .map_err(|error| PtyError::Spawn(error.to_string()))?;

        Ok(Self {
            master: Some(pair.master),
            child,
            writer,
            shared,
            reader: Some(read_thread),
            exited: false,
            exit_code: None,
        })
    }

    /// 把键盘字节写进 PTY。
    ///
    /// shell 已退出时写端通常返回 `EIO`；把这种错误当作「终端已结束」，
    /// 调用方可以忽略并继续渲染最后一帧。
    pub fn write_input(&mut self, bytes: &[u8]) -> Result<(), PtyError> {
        if bytes.is_empty() {
            return Ok(());
        }
        self.writer.write_all(bytes)?;
        self.writer.flush()?;
        Ok(())
    }

    /// 调整 PTY 尺寸（UI prepaint 实测后调用）。
    pub fn resize(&mut self, cols: u16, rows: u16) -> Result<(), PtyError> {
        let Some(master) = self.master.as_ref() else {
            return Err(PtyError::Io(std::io::Error::other("终端已关闭")));
        };
        master
            .resize(size(cols, rows))
            .map_err(|error| PtyError::Spawn(error.to_string()))
    }

    /// 取走自上次以来新增的输出。
    pub fn drain_output(&mut self) -> Vec<u8> {
        let Ok(mut buffer) = self.shared.buffer.lock() else {
            return Vec::new();
        };
        buffer.take()
    }

    /// 回放最近的输出（不消费）。
    ///
    /// 用于 UI 切回已存在的终端时补历史；日常渲染用 [`Self::drain_output`]。
    pub fn replay_output(&self) -> Vec<u8> {
        self.shared
            .buffer
            .lock()
            .map(|buffer| buffer.data.clone())
            .unwrap_or_default()
    }

    /// 子进程是否已退出。
    ///
    /// 每次调用都会 `try_wait`；退出码会被记下，供 [`Self::exit_code`] 读取。
    pub fn is_exited(&mut self) -> bool {
        if self.exited {
            return true;
        }
        match self.child.try_wait() {
            Ok(Some(status)) => {
                self.exited = true;
                self.exit_code = i32::try_from(status.exit_code()).ok();
                true
            }
            Ok(None) => false,
            // 回收失败（`ECHILD` 等）说明进程已不属于我们，按已退出处理。
            Err(_) => {
                self.exited = true;
                true
            }
        }
    }

    /// 已退出时的退出码；仍在运行或没有退出码时为 `None`。
    pub fn exit_code(&self) -> Option<i32> {
        self.exit_code
    }

    /// 读线程是否已经看到 EOF。
    pub fn is_eof(&self) -> bool {
        self.shared.eof.load(Ordering::Relaxed)
    }

    /// 终止整个进程组并回收子进程；可重复调用。
    ///
    /// unix 下先 `SIGHUP` 前台作业组（`tcgetpgrp` 读到的组可能已不是 shell
    /// 自己）与 shell 会话组，再 `kill` 兜底。随后立刻丢掉主端：读线程阻塞
    /// 在 `read` 上时，主端 fd 一关就会返回，不必等从端 EOF。读线程回收
    /// 只等 [`READER_JOIN_TIMEOUT`]：UI 线程调用本方法时绝不能被 `join`
    /// 无限拖住，超时就把句柄 detach，线程会在 fd 出错后自行退出。
    pub fn kill_and_wait(&mut self) {
        if self.exited {
            self.reap(READER_JOIN_TIMEOUT);
            return;
        }
        #[cfg(unix)]
        {
            use nix::{
                sys::signal::{killpg, Signal},
                unistd::Pid,
            };
            // 交互式 shell 会把前台作业放进自己的进程组；关主端前读一次。
            let foreground = self
                .master
                .as_ref()
                .and_then(|master| master.process_group_leader());
            if let Some(pid) = foreground {
                let _ = killpg(Pid::from_raw(pid), Signal::SIGHUP);
            }
            if let Some(pid) = self.child.process_id() {
                // shell 是 `setsid` 出来的会话首进程，pgid == pid。
                let _ = killpg(Pid::from_raw(pid as i32), Signal::SIGHUP);
            }
        }
        let _ = self.child.kill();
        // 先 release 主端：阻塞读立即返回，不会为了等 EOF 无限挂着。
        self.master.take();
        self.reap(READER_JOIN_TIMEOUT);
    }

    fn reap(&mut self, timeout: Duration) {
        if let Ok(status) = self.child.wait() {
            self.exit_code
                .get_or_insert_with(|| i32::try_from(status.exit_code()).unwrap_or_default());
        }
        self.exited = true;
        let Some(handle) = self.reader.take() else {
            return;
        };
        let deadline = Instant::now() + timeout;
        while !handle.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        if handle.is_finished() {
            let _ = handle.join();
        }
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        self.kill_and_wait();
    }
}

impl std::fmt::Debug for PtySession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PtySession")
            .field("pid", &self.child.process_id())
            .field("exited", &self.exited)
            .field("exit_code", &self.exit_code)
            .finish_non_exhaustive()
    }
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        rows: rows.max(1),
        cols: cols.max(1),
        pixel_width: 0,
        pixel_height: 0,
    }
}

fn read_loop(mut reader: Box<dyn Read + Send>, shared: &Shared) {
    let mut chunk = [0_u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                if let Ok(mut buffer) = shared.buffer.lock() {
                    buffer.push(&chunk[..count]);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            // 关闭 PTY 后的 `EIO` 是正常的收尾路径。
            Err(_) => break,
        }
    }
    shared.eof.store(true, Ordering::Relaxed);
}

#[cfg(unix)]
fn default_shell() -> String {
    "/bin/sh".to_owned()
}

#[cfg(windows)]
fn default_shell() -> String {
    "powershell.exe".to_owned()
}

#[cfg(all(test, unix))]
mod tests {
    use std::{thread, time::Duration};

    use super::*;

    fn ok<T, E: std::fmt::Debug>(result: Result<T, E>) -> T {
        match result {
            Ok(value) => value,
            Err(error) => panic!("{error:?}"),
        }
    }

    fn some<T>(value: Option<T>) -> T {
        match value {
            Some(value) => value,
            None => panic!("unexpected None"),
        }
    }

    fn wait_for_output(pty: &mut PtySession, needle: &str) -> String {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut seen = String::new();
        while std::time::Instant::now() < deadline {
            let bytes = pty.drain_output();
            seen.push_str(&String::from_utf8_lossy(&bytes));
            if seen.contains(needle) {
                return seen;
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("未在超时内看到输出 {needle:?}，已收到：{seen:?}");
    }

    #[cfg(unix)]
    #[test]
    fn echoes_command_and_reports_exit() {
        let mut pty = ok(PtySession::spawn("/", Some("/bin/sh"), 80, 24));
        ok(pty.write_input(b"echo melody-pty-ready\r"));
        wait_for_output(&mut pty, "melody-pty-ready");
        ok(pty.write_input(b"exit\r"));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline && !pty.is_exited() {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(pty.is_exited(), "shell 应在 exit 后退出");
        assert_eq!(pty.exit_code(), Some(0));
        pty.kill_and_wait();
    }

    #[cfg(unix)]
    #[test]
    fn resize_is_visible_to_the_shell() {
        let mut pty = ok(PtySession::spawn("/", Some("/bin/sh"), 80, 24));
        ok(pty.resize(120, 40));
        ok(pty.write_input(b"stty size\r"));
        let seen = wait_for_output(&mut pty, "40 120");
        assert!(seen.contains("40 120"), "stty 应读到新的行列：{seen:?}");
        pty.kill_and_wait();
    }

    #[cfg(unix)]
    #[test]
    fn drop_terminates_the_child_process() {
        let mut pty = ok(PtySession::spawn("/", Some("/bin/sh"), 80, 24));
        let pid = some(pty.child.process_id()) as i32;
        ok(pty.write_input(b"sleep 30\r"));
        // 给 shell 一点时间把 sleep 起起来，再整组回收。
        thread::sleep(Duration::from_millis(150));
        drop(pty);
        let pid = nix::unistd::Pid::from_raw(pid);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            match nix::sys::signal::kill(pid, None) {
                Ok(()) => thread::sleep(Duration::from_millis(20)),
                Err(_) => return,
            }
        }
        panic!("shell 进程仍在：{pid:?}");
    }

    #[cfg(unix)]
    #[test]
    fn shutdown_is_bounded_with_a_foreground_job() {
        let mut pty = ok(PtySession::spawn("/", Some("/bin/sh"), 80, 24));
        ok(pty.write_input(b"sleep 30\r"));
        thread::sleep(Duration::from_millis(150));
        // 前台作业让读端一直有打开中的从端；关闭仍必须在一个很短的上限内返回。
        let started = Instant::now();
        pty.kill_and_wait();
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "关闭耗时过长：{:?}",
            started.elapsed()
        );
        // 重复关闭保持幂等。
        pty.kill_and_wait();
    }
}
