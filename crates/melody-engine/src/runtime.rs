//! 引擎线程与 GPUI 侧句柄。
//!
//! 线程隔离是硬约束：tokio runtime、ACP 子进程、SQLite 连接全部活在后台线程里；
//! GPUI 侧只拿到 [`EngineHandle`]（命令发送端 + 事件接收端），事件由 UI 自己的
//! `cx.spawn` 循环节流消费。

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
};

use tokio::sync::mpsc;

use crate::{
    engine::Engine,
    types::{EngineCmd, EngineEvent},
};

/// 引擎启动参数。
#[derive(Clone, Debug)]
pub struct EngineConfig {
    /// SQLite 数据库文件路径（与 `melody-app` 共用同一个 `agents.db`）。
    pub db_path: PathBuf,
    /// 插件配置目录（ACP 会话目录建在 `<config_dir>/sessions/` 下）。
    pub config_dir: PathBuf,
    /// 额外注册的 Agent 预设（自定义 Agent / 测试用的假 Agent）。
    pub extra_agents: Vec<agents_acp::AgentPreset>,
    /// 已启动的 MCP 桥；`None` 时 ACP 会话不注入 `mcpServers`。
    pub mcp_bridge: Option<Arc<melody_mcp_bridge::McpBridge>>,
    /// 显式指定桥二进制路径（测试用）；`None` 时探测当前可执行文件同目录。
    pub mcp_bridge_command: Option<PathBuf>,
    /// 用户启用的额外 MCP Server（stdio / http / sse），与插件桥一起注入会话。
    pub extra_mcp_servers: Vec<agents_acp::McpServerConfig>,
}

impl EngineConfig {
    /// 用内置预设启动。
    pub fn new(db_path: impl Into<PathBuf>, config_dir: impl Into<PathBuf>) -> Self {
        Self {
            db_path: db_path.into(),
            config_dir: config_dir.into(),
            extra_agents: Vec::new(),
            mcp_bridge: None,
            mcp_bridge_command: None,
            extra_mcp_servers: Vec::new(),
        }
    }

    /// 追加自定义预设。
    pub fn with_agents(mut self, agents: Vec<agents_acp::AgentPreset>) -> Self {
        self.extra_agents = agents;
        self
    }

    /// 接入全局 MCP 桥（ACP 会话自动注入 stdio bridge）。
    pub fn with_mcp_bridge(mut self, bridge: Arc<melody_mcp_bridge::McpBridge>) -> Self {
        self.mcp_bridge = Some(bridge);
        self
    }

    /// 指定桥二进制路径（打包 / 测试）；不调用时自动探测可执行文件同目录。
    pub fn with_mcp_bridge_command(mut self, command: impl Into<PathBuf>) -> Self {
        self.mcp_bridge_command = Some(command.into());
        self
    }

    /// 指定用户启用的额外 MCP Server（与插件桥一起注入 ACP 会话）。
    pub fn with_mcp_servers(mut self, servers: Vec<agents_acp::McpServerConfig>) -> Self {
        self.extra_mcp_servers = servers;
        self
    }
}

/// GPUI 侧持有的引擎句柄。
///
/// `poll` 是非阻塞的：UI 每 16–33ms 拉一次，把这一批事件合并成一次 `cx.notify()`。
pub struct EngineHandle {
    commands: mpsc::UnboundedSender<EngineCmd>,
    events: mpsc::UnboundedReceiver<EngineEvent>,
    thread: Arc<Mutex<Option<thread::JoinHandle<()>>>>,
}

impl EngineHandle {
    /// 发送命令（引擎线程已退出时静默丢弃）。
    pub fn send(&self, command: EngineCmd) {
        let _ = self.commands.send(command);
    }

    /// 命令通道的克隆，给设置页等拿不到句柄的地方用。
    pub fn command_sender(&self) -> mpsc::UnboundedSender<EngineCmd> {
        self.commands.clone()
    }

    /// 取走一条事件。
    pub fn poll(&mut self) -> Option<EngineEvent> {
        self.events.try_recv().ok()
    }

    /// 同步关闭：杀掉全部 ACP 子进程并等待引擎线程退出。
    ///
    /// 可以重复调用（`Drop` 里还会兜一次）；第二次只做一次 `join` 的兜底。
    pub fn shutdown_all(&self) {
        let _ = self.commands.send(EngineCmd::Shutdown);
        let handle = self.thread.lock().ok().and_then(|mut slot| slot.take());
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }
}

impl Drop for EngineHandle {
    fn drop(&mut self) {
        self.shutdown_all();
    }
}

/// 引擎运行时：持有后台线程，`into_handle` 之后由 [`EngineHandle`] 负责清理。
pub struct EngineRuntime {
    handle: EngineHandle,
}

impl EngineRuntime {
    /// 启动后台线程与 tokio runtime。
    pub fn start(config: EngineConfig) -> Self {
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (events, event_rx) = mpsc::unbounded_channel();
        let thread_handle = thread::Builder::new()
            .name("melody-engine".to_string())
            .spawn(move || run_engine(config, command_rx, events))
            .ok();
        Self {
            handle: EngineHandle {
                commands,
                events: event_rx,
                thread: Arc::new(Mutex::new(thread_handle)),
            },
        }
    }

    /// 借用句柄。
    pub fn handle(&self) -> &EngineHandle {
        &self.handle
    }

    /// 取出句柄（UI 侧直接持有它）。
    pub fn into_handle(self) -> EngineHandle {
        self.handle
    }
}

fn run_engine(
    config: EngineConfig,
    commands: mpsc::UnboundedReceiver<EngineCmd>,
    events: mpsc::UnboundedSender<EngineEvent>,
) {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("melody-engine-worker")
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = events.send(EngineEvent::Error {
                session_id: String::new(),
                message: format!("引擎启动失败：{error}"),
            });
            return;
        }
    };
    runtime.block_on(async move {
        match open_db(&config.db_path).await {
            Ok(db) => {
                let (engine, slot_rx, job_rx) = Engine::new(
                    db,
                    config.config_dir,
                    config.extra_agents,
                    events,
                    config.mcp_bridge,
                    config.mcp_bridge_command,
                    config.extra_mcp_servers,
                );
                engine.run(commands, slot_rx, job_rx).await;
            }
            Err(message) => {
                let _ = events.send(EngineEvent::Error {
                    session_id: String::new(),
                    message,
                });
            }
        }
    });
    // runtime 在这里 drop：后台任务被取消，blocking 池等待收尾。
    drop(runtime);
}

async fn open_db(path: &std::path::Path) -> Result<agents_db::Db, String> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("无法创建数据目录 `{}`：{error}", parent.display()))?;
        }
        // 启动期 UI 侧可能同时打开同一个 workbench.db 做只读查询；SQLite 的
        // WAL/迁移在极短时间窗内可能返回 busy。短暂重试几次，避免引擎线程
        // 因一次瞬时锁冲突直接退出、导致 Agent 目录为空。
        let mut last_error = String::new();
        for attempt in 0..5 {
            match agents_db::Db::open(&path).and_then(|db| {
                db.migrate()?;
                Ok(db)
            }) {
                Ok(db) => return Ok(db),
                Err(error) => {
                    last_error = error.to_string();
                    if attempt < 4 {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                }
            }
        }
        Err(last_error)
    })
    .await
    .map_err(|error| format!("数据库初始化失败：{error}"))?
}
