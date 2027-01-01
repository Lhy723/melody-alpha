//! 会话槽（slot）与事件循环。
//!
//! 每个 melody 会话一个槽：懒启动一个 ACP 子进程、一条事件泵、一个当前回合。
//! 所有 ACP 交互都在这里串行化（一个槽同一时刻只有一个回合在跑），槽与槽之间
//! 完全并行 —— 会话 1 跑 Claude Code 时，会话 2 的 Codex 不受影响。

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use agents_acp::protocol::{question_answer_content, Question, QuestionAction, QuestionAnswer};
use agents_acp::{
    AcpClient, AgentPreset, AgentRegistry, McpServerConfig, PlanStatus, PromptOutcome, PromptPart,
    RpcId, SessionConfig, SessionEvent, SessionHandle, ToolCallUpdate,
};
use agents_db::{Db, Message, MessageRole, SessionStatus};
use melody_mcp_bridge::McpBridge;
use tokio::{
    sync::{
        mpsc::{self, UnboundedReceiver, UnboundedSender},
        oneshot,
    },
    task::JoinHandle,
};

use crate::{
    git, store,
    types::{
        apply_tool_update, permission_view, tool_view, AgentAcpState, AgentDistribution,
        AgentSummary, AgentUpdate, CommandView, EngineCmd, EngineEvent, ForkResult, OptionChange,
        PlanEntryView, PromptResource, SessionChoice, SessionKey, SteerResult, StoredMessage,
        ToolCallView, TurnUsage, WorkspaceCmd,
    },
    workspace,
};

/// 一次读回多少条历史消息。
const HISTORY_LIMIT: i64 = 500;
/// ACP 握手（含 `session/load`）超时。
const START_TIMEOUT: Duration = Duration::from_secs(60);
/// 握手内部用的超时：比 [`START_TIMEOUT`] 短，好让 ACP 层带着 stderr 与退出码
/// 先失败，而不是由引擎甩出一句没有证据的「启动超时」。
const START_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(45);
/// 探测一个 Agent 的模型/模式列表的超时（用户正等着下拉出选项，不能太久）。
const PROBE_TIMEOUT: Duration = Duration::from_secs(45);
/// 退出时给 ACP 子进程的优雅关闭时间，超时直接杀进程组。
const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);
/// 插件桥注入 ACP 会话时使用的 server 名称（保留名，用户条目同名会被跳过）。
const BRIDGE_MCP_SERVER_NAME: &str = "melody";

/// 握手成功后的槽载荷（`SlotEvent::Ready` 的内容）。
pub(crate) struct ReadyPayload {
    pub session_id: String,
    pub client: AcpClient,
    pub acp_session_id: String,
    pub resumed: bool,
    /// 本次握手是否请求了 `session/load`（与 `resumed` 区分「本就没想续」）。
    pub requested_resume: bool,
    pub models: Vec<SessionChoice>,
    pub modes: Vec<SessionChoice>,
    pub efforts: Vec<SessionChoice>,
    /// 握手完成时 Agent 自报的当前模式 / 思考强度。
    pub current_mode: Option<String>,
    pub current_effort: Option<String>,
    /// 建会话时真正写进 `SessionConfig` 的模型/模式/思考强度。
    ///
    /// 握手窗口里用户可能又改了一次；`on_ready` 拿它和槽里的当前值比对，
    /// 不一致就补发 `session/set_*`，否则 UI 显示新值、Agent 还在跑旧值。
    pub started_model: Option<String>,
    pub started_mode: Option<String>,
    pub started_effort: Option<String>,
    pub stream: JoinHandle<()>,
    pub flush: UnboundedSender<oneshot::Sender<()>>,
}

/// 槽内部事件（子任务 → 事件循环）。
pub(crate) enum SlotEvent {
    /// 装箱：这个载荷比其它变体大一个数量级。
    Ready(Box<ReadyPayload>),
    StartFailed {
        session_id: String,
        message: String,
    },
    Stream {
        session_id: String,
        /// 事件本身比别的变体大一个数量级，装箱避免整个枚举被撑大。
        event: Box<SessionEvent>,
    },
    StreamClosed {
        session_id: String,
    },
    PromptDone {
        session_id: String,
        outcome: PromptOutcome,
    },
    PromptFailed {
        session_id: String,
        message: String,
    },
    History {
        session_id: String,
        messages: Vec<StoredMessage>,
    },
    StoreFailed {
        session_id: String,
        message: String,
    },
    /// Agent 探测结束（就绪状态 + 自报的模型/模式）。
    Probe {
        agent_id: String,
        ready: bool,
        models: Vec<SessionChoice>,
        modes: Vec<SessionChoice>,
        efforts: Vec<SessionChoice>,
        current_mode: Option<String>,
        current_effort: Option<String>,
        error: Option<String>,
    },
    /// 运行中会话的模型/模式/思考强度切换结果。
    OptionApplied {
        session_id: String,
        error: Option<String>,
    },
    /// 运行中插话的结果。
    SteerDone {
        session_id: String,
        outcome: Result<SteerResult, String>,
    },
    /// 分叉会话的结果。
    ForkDone {
        session_id: String,
        outcome: Result<ForkResult, String>,
    },
    /// 某会话的独立 Side Chat 回合结束（用于驱动队列继续出队）。
    SideChatFinished {
        session_id: String,
    },
}

/// 一次 Agent 探测的结果（按 `agent_id` 缓存，下拉状态与模型列表复用）。
#[derive(Clone, Default)]
pub(crate) struct ProbeSnapshot {
    /// 握手与建会话是否成功。
    pub ready: bool,
    /// 失败原因（带命令、stderr 摘要与建议）。
    pub error: Option<String>,
}

pub(crate) struct Engine {
    db: Db,
    config_dir: PathBuf,
    registry: AgentRegistry,
    /// 调用方注册的预设（优先于内置；同 id 覆写）。
    extra_agents: Vec<AgentPreset>,
    events: UnboundedSender<EngineEvent>,
    slot_tx: UnboundedSender<SlotEvent>,
    /// 工作区（文件 / Git）阻塞任务的结果回填通道。
    job_tx: UnboundedSender<EngineEvent>,
    slots: HashMap<String, Slot>,
    /// 按 `agent_id` 缓存的 ACP 探测结果。
    probes: HashMap<String, ProbeSnapshot>,
    /// 正在探测的 `agent_id`（避免每次重绘都重开一个子进程）。
    probing: HashSet<String>,
    mcp_bridge: Option<Arc<McpBridge>>,
    /// 测试 / 打包时显式指定的桥二进制；`None` 时探测当前可执行文件同目录。
    mcp_bridge_command: Option<PathBuf>,
    /// 用户启用的额外 MCP Server（stdio / http / sse），每次建会话时与桥一起注入。
    extra_mcp_servers: Vec<McpServerConfig>,
    /// 独立 Side Chat 每会话 FIFO 排队器。
    side_chat_queue: melody_core::side_chat::SideChatQueue,
    /// 正在运行的 Side Chat 取消句柄（与主会话 `slots` 完全隔离）。
    side_chat_cancels: HashMap<String, oneshot::Sender<()>>,
    /// 正在运行或有排队项的 Side Chat 上下文（用于自动出队）。
    side_chat_contexts: HashMap<String, (PathBuf, String)>,
    /// 各会话的 Swarm 磁盘只读文件监听取消句柄。
    swarm_watchers: HashMap<String, oneshot::Sender<()>>,
}

impl Engine {
    pub(crate) fn new(
        db: Db,
        config_dir: PathBuf,
        extra_agents: Vec<AgentPreset>,
        events: UnboundedSender<EngineEvent>,
        mcp_bridge: Option<Arc<McpBridge>>,
        mcp_bridge_command: Option<PathBuf>,
        extra_mcp_servers: Vec<McpServerConfig>,
    ) -> (
        Self,
        UnboundedReceiver<SlotEvent>,
        UnboundedReceiver<EngineEvent>,
    ) {
        let (slot_tx, slot_rx) = mpsc::unbounded_channel();
        let (job_tx, job_rx) = mpsc::unbounded_channel();
        let _ = agents_db::SideChatRepo::new(db.clone()).recover_interrupted();
        let engine = Self {
            db,
            config_dir,
            registry: AgentRegistry::builtin(),
            extra_agents,
            events,
            slot_tx,
            job_tx,
            slots: HashMap::new(),
            probes: HashMap::new(),
            probing: HashSet::new(),
            mcp_bridge,
            mcp_bridge_command,
            extra_mcp_servers: sanitize_extra_mcp_servers(extra_mcp_servers),
            side_chat_queue: melody_core::side_chat::SideChatQueue::default(),
            side_chat_cancels: HashMap::new(),
            side_chat_contexts: HashMap::new(),
            swarm_watchers: HashMap::new(),
        };
        (engine, slot_rx, job_rx)
    }

    pub(crate) async fn run(
        mut self,
        mut commands: UnboundedReceiver<EngineCmd>,
        mut slot_events: UnboundedReceiver<SlotEvent>,
        mut job_events: UnboundedReceiver<EngineEvent>,
    ) {
        loop {
            tokio::select! {
                command = commands.recv() => match command {
                    None | Some(EngineCmd::Shutdown) => break,
                    Some(command) => self.handle_command(command),
                },
                Some(event) = slot_events.recv() => self.handle_slot_event(event),
                Some(event) = job_events.recv() => {
                    let _ = self.events.send(event);
                }
            }
        }
        self.shutdown_all().await;
    }

    // ── 命令 ──────────────────────────────────────────────────────────────

    fn handle_command(&mut self, command: EngineCmd) {
        match command {
            EngineCmd::ListAgents => self.list_agents(),
            EngineCmd::InstallAgent { agent_id, version } => self.install_agent(&agent_id, version),
            EngineCmd::UninstallAgent { agent_id } => self.uninstall_agent(&agent_id),
            EngineCmd::CheckAgentUpdates => self.check_agent_updates(),
            EngineCmd::SetAgents { agents } => {
                self.extra_agents = agents;
                self.list_agents();
            }
            EngineCmd::SetMcpServers { servers } => {
                self.extra_mcp_servers = sanitize_extra_mcp_servers(servers);
            }
            EngineCmd::ProbeAgent {
                agent_id,
                workspace,
            } => self.probe_agent(agent_id, workspace),
            EngineCmd::SetSessionOption {
                session_id,
                model,
                mode,
                effort,
            } => self.set_session_option(&session_id, model, mode, effort),
            EngineCmd::SendPrompt { session, text } => self.send_prompt(session, text),
            EngineCmd::SendPromptWithResources {
                session,
                text,
                resources,
            } => self.send_prompt_with_resources(session, text, resources),
            EngineCmd::SendPromptWithParts {
                session,
                text,
                parts,
            } => self.send_prompt_with_parts(session, text, parts),
            EngineCmd::Workspace(command) => self.spawn_workspace(command),
            EngineCmd::Git(command) => self.spawn_git(command),
            EngineCmd::CancelTurn { session_id } => self.cancel_turn(&session_id),
            EngineCmd::SteerPrompt { session_id, text } => self.steer_prompt(&session_id, text),
            EngineCmd::ForkSession {
                session_id,
                external_path,
                seed,
                auto_seed,
            } => self.fork_session(&session_id, external_path, seed, auto_seed),
            EngineCmd::CloseSession { session_id } => self.close_session(&session_id),
            EngineCmd::RespondPermission {
                session_id,
                request_id,
                option_id,
            } => self.respond_permission(&session_id, request_id, option_id),
            EngineCmd::RespondQuestion {
                session_id,
                request_id,
                action,
                answers,
            } => self.respond_question(&session_id, request_id, action, answers),
            EngineCmd::LoadHistory { session_id } => self.load_history(session_id),
            EngineCmd::LoadSwarm {
                session_id,
                external_session_id,
                title,
            } => self.load_swarm(session_id, external_session_id, title),
            EngineCmd::PostSwarmMessage {
                session_id,
                agent,
                text,
                channel,
                kind,
            } => self.post_swarm_message(session_id, agent, text, channel, kind),
            EngineCmd::LoadSideChat { session_id } => self.load_side_chat(session_id),
            EngineCmd::AskSideChat {
                session_id,
                workspace,
                agent_id,
                model,
                effort,
                question,
                quote,
            } => self.ask_side_chat(
                session_id, workspace, agent_id, model, effort, question, quote,
            ),
            EngineCmd::StopSideChat { session_id } => self.stop_side_chat(&session_id),
            EngineCmd::SetSideChatAgent {
                session_id,
                agent_id,
            } => self.set_side_chat_agent(session_id, agent_id),
            EngineCmd::RemoveSideChatQueueItem {
                session_id,
                item_id,
            } => {
                let (_, queue) = self.side_chat_queue.remove(&session_id, &item_id);
                let _ = self
                    .events
                    .send(EngineEvent::SideChatQueueChanged { session_id, queue });
            }
            EngineCmd::ClearSideChatQueue { session_id } => {
                self.side_chat_queue.clear(&session_id);
                let _ = self.events.send(EngineEvent::SideChatQueueChanged {
                    session_id,
                    queue: Vec::new(),
                });
            }
            EngineCmd::ClearSideChat { session_id } => self.clear_side_chat(session_id),
            EngineCmd::Shutdown => {}
        }
    }

    fn list_agents(&self) {
        let presets = self.all_presets();
        let probes = self.probes.clone();
        let root = self.install_root();
        let events = self.events.clone();
        tokio::spawn(async move {
            let agents = tokio::task::spawn_blocking(move || {
                presets
                    .iter()
                    .map(|preset| summary_of(preset, probes.get(&preset.id), &root))
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default();
            let _ = events.send(EngineEvent::Agents { agents });
        });
    }

    /// 自定义预设优先，内置追加在后面（同 id 时自定义覆盖）。
    fn all_presets(&self) -> Vec<AgentPreset> {
        let mut presets = self.extra_agents.clone();
        presets.extend(self.registry.list().iter().cloned());
        presets
    }

    /// 受管安装根目录：`<config_dir>/agents`。
    fn install_root(&self) -> PathBuf {
        self.config_dir.join("agents")
    }

    /// 把注册表 pin 的 npx，包装进应用私有前缀。
    /// 查询各 npx 包的最新版本；只有确实比当前版本新时才发事件。
    ///
    /// 网络查询放后台线程（`npm view`，每个包一个线程），失败静默：拿不到
    /// registry 信息时界面只是不显示「更新」，不影响安装/启动。
    fn check_agent_updates(&self) {
        let root = self.install_root();
        let targets: Vec<(String, String, String)> = self
            .all_presets()
            .into_iter()
            .filter(|preset| preset.distribution.kind == agents_acp::DistributionKind::Npx)
            .filter_map(|preset| {
                let package = preset.distribution.package.clone();
                if package.trim().is_empty() {
                    return None;
                }
                let current = preset
                    .managed_version(&root)
                    .or_else(|| preset.distribution.version.clone())?;
                Some((preset.id.clone(), package, current))
            })
            .collect();
        let events = self.events.clone();
        tokio::spawn(async move {
            let updates = tokio::task::spawn_blocking(move || {
                let handles: Vec<_> = targets
                    .into_iter()
                    .map(|(agent_id, package, current)| {
                        std::thread::spawn(move || {
                            npm_latest(&package)
                                .filter(|latest| agents_acp::version_is_newer(latest, &current))
                                .map(|latest| AgentUpdate { agent_id, latest })
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .filter_map(|handle| handle.join().ok().flatten())
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default();
            let _ = events.send(EngineEvent::AgentUpdates { updates });
        });
    }

    fn install_agent(&self, agent_id: &str, version: Option<String>) {
        let Some(preset) = self.preset(agent_id) else {
            let _ = self.events.send(EngineEvent::AgentInstallFinished {
                agent_id: agent_id.to_string(),
                version: None,
                error: Some("找不到该 Agent 预设".to_string()),
            });
            return;
        };
        let version = version.or_else(|| preset.distribution.version.clone());
        let Some(version) = version else {
            let _ = self.events.send(EngineEvent::AgentInstallFinished {
                agent_id: agent_id.to_string(),
                version: None,
                error: Some("该 Agent 没有固定版本，暂不支持受管安装".to_string()),
            });
            return;
        };
        let Some(bin) = preset.distribution.bin.clone() else {
            let _ = self.events.send(EngineEvent::AgentInstallFinished {
                agent_id: agent_id.to_string(),
                version: None,
                error: Some("注册表没有声明可执行文件名".to_string()),
            });
            return;
        };
        // 受管目录按版本分家：装新版本不覆盖旧版本。
        let root = self.install_root();
        let Some(dir) = preset.managed_install_dir_for(&root, &version) else {
            let _ = self.events.send(EngineEvent::AgentInstallFinished {
                agent_id: agent_id.to_string(),
                version: None,
                error: Some("该 Agent 不是可受管安装的 npx 预设".to_string()),
            });
            return;
        };
        let package = preset.distribution.package.clone();
        let presets = self.all_presets();
        let probes = self.probes.clone();
        let events = self.events.clone();
        let id = agent_id.to_string();
        let _ = events.send(EngineEvent::AgentInstallStarted {
            agent_id: id.clone(),
        });
        tokio::spawn(async move {
            let result = tokio::task::spawn_blocking({
                let dir = dir.clone();
                let package = package.clone();
                let version = version.clone();
                move || {
                    agents_acp::install::npm_install(&dir, &package, &version)?;
                    agents_acp::install::installed_bin(&dir, &bin)
                        .map(|_| ())
                        .ok_or_else(|| format!("安装完成但找不到可执行文件 `{bin}`"))
                }
            })
            .await
            .unwrap_or_else(|error| Err(format!("安装任务失败：{error}")));
            let error = result.err();
            let _ = events.send(EngineEvent::AgentInstallFinished {
                agent_id: id,
                version: error.is_none().then_some(version),
                error,
            });
            let agents = tokio::task::spawn_blocking(move || {
                presets
                    .iter()
                    .map(|preset| summary_of(preset, probes.get(&preset.id), &root))
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default();
            let _ = events.send(EngineEvent::Agents { agents });
        });
    }

    fn uninstall_agent(&self, agent_id: &str) {
        match agents_acp::install::remove_agent(&self.install_root(), agent_id) {
            Ok(()) => {
                let _ = self.events.send(EngineEvent::AgentInstallFinished {
                    agent_id: agent_id.to_string(),
                    version: None,
                    error: None,
                });
                self.list_agents();
            }
            Err(error) => {
                let _ = self.events.send(EngineEvent::AgentInstallFinished {
                    agent_id: agent_id.to_string(),
                    version: None,
                    error: Some(format!("删除安装目录失败：{error}")),
                });
            }
        }
    }

    /// 后台探测一个 Agent 的 ACP 就绪状态与可选模型/模式。
    ///
    /// 结果按 `agent_id` 缓存：Composer 在用户发第一条消息前就能列出模型与模式，
    /// 同一 Agent 不会因为重绘而反复拉起子进程。
    fn probe_agent(&mut self, agent_id: String, workspace: PathBuf) {
        if !self.probing.insert(agent_id.clone()) {
            return;
        }
        let Some(preset) = self
            .preset(&agent_id)
            .map(|preset| preset.with_managed_launch(&self.install_root()))
        else {
            self.probing.remove(&agent_id);
            let _ = self.events.send(EngineEvent::AgentProbe {
                agent_id,
                ready: false,
                models: Vec::new(),
                modes: Vec::new(),
                efforts: Vec::new(),
                current_mode: None,
                current_effort: None,
                error: Some("找不到该 Agent 预设".to_string()),
            });
            return;
        };
        let tx = self.slot_tx.clone();
        let config_dir = self.config_dir.clone();
        tokio::spawn(async move {
            let config = SessionConfig::new(preset, workspace)
                .with_config_dir(config_dir)
                .with_handshake_timeout(PROBE_TIMEOUT);
            let outcome = tokio::time::timeout(
                PROBE_TIMEOUT + Duration::from_secs(10),
                AcpClient::spawn(config),
            )
            .await;
            let (ready, models, modes, efforts, current_mode, current_effort, error) = match outcome
            {
                Ok(Ok((client, _handle))) => {
                    let models = client
                        .session_models()
                        .map(|models| {
                            choices(models.available.into_iter().map(|m| (m.model_id, m.name)))
                        })
                        .unwrap_or_default();
                    let modes = client
                        .session_modes()
                        .map(|modes| choices(modes.available.into_iter().map(|m| (m.id, m.name))))
                        .unwrap_or_default();
                    let efforts = client
                        .session_efforts()
                        .map(|efforts| {
                            choices(efforts.available.into_iter().map(|e| (e.id, e.name)))
                        })
                        .unwrap_or_default();
                    let current_mode = client
                        .session_modes()
                        .map(|modes| modes.current_mode_id)
                        .filter(|id| !id.is_empty());
                    let current_effort = client
                        .session_efforts()
                        .map(|efforts| efforts.current_effort_id)
                        .filter(|id| !id.is_empty());
                    let _ = client.shutdown().await;
                    (
                        true,
                        models,
                        modes,
                        efforts,
                        current_mode,
                        current_effort,
                        None,
                    )
                }
                Ok(Err(error)) => (
                    false,
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    None,
                    None,
                    Some(error.to_string()),
                ),
                Err(_) => (
                    false,
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    None,
                    None,
                    Some(format!(
                        "探测超时（{}s）：该 Agent 没有在期限内完成 ACP 握手。",
                        PROBE_TIMEOUT.as_secs()
                    )),
                ),
            };
            let _ = tx.send(SlotEvent::Probe {
                agent_id,
                ready,
                models,
                modes,
                efforts,
                current_mode,
                current_effort,
                error,
            });
        });
    }

    /// 切换会话的模型 / 模式：已连上的会话立即下发，未连上的记进槽里等握手应用。
    fn set_session_option(
        &mut self,
        session_id: &str,
        model: Option<OptionChange>,
        mode: Option<OptionChange>,
        effort: Option<OptionChange>,
    ) {
        let Some(slot) = self.slots.get_mut(session_id) else {
            let _ = self.events.send(EngineEvent::OptionApplied {
                session_id: session_id.to_string(),
                error: None,
            });
            return;
        };
        // 分叉进行中不向同一个客户端并发下发 set_*：等用户分叉结束后再改。
        if slot.fork_pending {
            let _ = self.events.send(EngineEvent::OptionApplied {
                session_id: session_id.to_string(),
                error: Some("会话正在分叉，请稍候。".to_string()),
            });
            return;
        }
        let mut set_model = None;
        match model {
            Some(OptionChange::Set(id)) => {
                slot.key.model = Some(id.clone());
                set_model = Some(id);
            }
            Some(OptionChange::Clear) => slot.key.model = None,
            None => {}
        }
        let mut set_mode = None;
        match mode {
            Some(OptionChange::Set(id)) => {
                slot.key.mode = Some(id.clone());
                set_mode = Some(id);
            }
            Some(OptionChange::Clear) => slot.key.mode = None,
            None => {}
        }
        let mut set_effort = None;
        match effort {
            Some(OptionChange::Set(id)) => {
                slot.key.effort = Some(id.clone());
                set_effort = Some(id);
            }
            Some(OptionChange::Clear) => slot.key.effort = None,
            None => {}
        }
        let applied_session = session_id.to_string();
        // 还没建立 ACP 连接：值已经记进槽里，首轮握手会按它应用。
        let Some(client) = slot.client.clone() else {
            let _ = self.events.send(EngineEvent::OptionApplied {
                session_id: applied_session,
                error: None,
            });
            return;
        };
        if set_model.is_none() && set_mode.is_none() && set_effort.is_none() {
            let _ = self.events.send(EngineEvent::OptionApplied {
                session_id: applied_session,
                error: None,
            });
            return;
        }
        let tx = self.slot_tx.clone();
        tokio::spawn(async move {
            let error = apply_session_options(&client, set_model, set_mode, set_effort).await;
            let _ = tx.send(SlotEvent::OptionApplied {
                session_id: applied_session,
                error,
            });
        });
    }

    fn send_prompt(&mut self, key: SessionKey, text: String) {
        self.queue_prompt(key, text, Vec::new(), Vec::new());
    }

    fn send_prompt_with_resources(
        &mut self,
        key: SessionKey,
        text: String,
        resources: Vec<PromptResource>,
    ) {
        self.queue_prompt(key, text, resources, Vec::new());
    }

    fn send_prompt_with_parts(
        &mut self,
        key: SessionKey,
        text: String,
        parts: Vec<agents_acp::PromptPart>,
    ) {
        self.queue_prompt(key, text, Vec::new(), parts);
    }

    /// 用户输入的公共入队路径：资源链接与自定义 `PromptPart` 可以同时存在。
    fn queue_prompt(
        &mut self,
        key: SessionKey,
        text: String,
        resources: Vec<PromptResource>,
        parts: Vec<agents_acp::PromptPart>,
    ) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        let session_id = key.session_id.clone();
        let slot = self
            .slots
            .entry(session_id.clone())
            .or_insert_with(|| Slot::new(key));
        if slot.turn.is_some() {
            let _ = self.events.send(EngineEvent::Notice {
                session_id,
                message: "当前回合仍在运行，请先停止或等待结束。".to_string(),
            });
            return;
        }
        slot.pending_prompts.push_back(PendingPrompt {
            text,
            resources,
            parts,
        });
        // 分叉进行中不启动新回合，也不下发新 prompt；等 ForkDone 后再泵出去。
        if slot.fork_pending {
            return;
        }
        self.ensure_started(&session_id);
        self.pump(&session_id);
    }

    /// 工作区文件命令：一律丢进 `spawn_blocking`，结果回到 `job_tx`。
    fn spawn_workspace(&self, command: WorkspaceCmd) {
        self.spawn_job("工作区操作", move || {
            workspace::run(command)
                .map(EngineEvent::Fs)
                .map_err(|error| (error.action, error.message))
        });
    }

    fn spawn_git(&self, command: crate::types::GitCmd) {
        self.spawn_job("Git 操作", move || {
            git::run(command)
                .map(EngineEvent::Git)
                .map_err(|error| (error.action, error.message))
        });
    }

    fn spawn_job<F>(&self, label: &'static str, job: F)
    where
        F: FnOnce() -> Result<EngineEvent, (String, String)> + Send + 'static,
    {
        let tx = self.job_tx.clone();
        tokio::spawn(async move {
            let event = match tokio::task::spawn_blocking(job).await {
                Ok(Ok(event)) => event,
                Ok(Err((action, message))) => EngineEvent::WorkspaceError { action, message },
                Err(error) => EngineEvent::WorkspaceError {
                    action: label.to_string(),
                    message: format!("后台任务失败：{error}"),
                },
            };
            let _ = tx.send(event);
        });
    }

    fn cancel_turn(&mut self, session_id: &str) {
        let Some(client) = self
            .slots
            .get(session_id)
            .and_then(|slot| slot.client.clone())
        else {
            return;
        };
        tokio::spawn(async move {
            let _ = client.cancel().await;
        });
    }

    /// 运行中插话：后台调用 ACP 的 `steer`，结果回到 `slot_tx`。
    fn steer_prompt(&mut self, session_id: &str, text: String) {
        if text.trim().is_empty() {
            let _ = self.events.send(EngineEvent::SteerOutcome {
                session_id: session_id.to_string(),
                outcome: None,
                error: Some("插话文本不能为空".to_string()),
            });
            return;
        }
        if self
            .slots
            .get(session_id)
            .is_some_and(|slot| slot.fork_pending)
        {
            let _ = self.events.send(EngineEvent::SteerOutcome {
                session_id: session_id.to_string(),
                outcome: None,
                error: Some("会话正在分叉，请稍候。".to_string()),
            });
            return;
        }
        let Some(client) = self
            .slots
            .get(session_id)
            .and_then(|slot| slot.client.clone())
        else {
            let _ = self.events.send(EngineEvent::SteerOutcome {
                session_id: session_id.to_string(),
                outcome: Some(SteerResult::NotRunning),
                error: None,
            });
            return;
        };
        let tx = self.slot_tx.clone();
        let sid = session_id.to_string();
        tokio::spawn(async move {
            let outcome = client
                .steer(text)
                .await
                .map(SteerResult::from)
                .map_err(|error| error.to_string());
            let _ = tx.send(SlotEvent::SteerDone {
                session_id: sid,
                outcome,
            });
        });
    }

    /// 分叉会话：后台调用 ACP 的 `fork`，结果回到 `slot_tx`。
    ///
    /// 只在会话空闲且已连上 ACP 时允许：分叉会改写客户端的会话 id，运行中
    /// 分叉会把当前回合的流式事件混到新会话上。
    fn fork_session(
        &mut self,
        session_id: &str,
        external_path: Option<PathBuf>,
        seed: Option<String>,
        auto_seed: bool,
    ) {
        let Some(slot) = self.slots.get(session_id) else {
            self.emit_fork_error(session_id, "会话尚未启动，无法分叉。".to_string());
            return;
        };
        if slot.fork_pending {
            self.emit_fork_error(session_id, "会话正在分叉，请稍候。".to_string());
            return;
        }
        if slot.starting {
            self.emit_fork_error(session_id, "会话仍在启动中，请稍后再分叉。".to_string());
            return;
        }
        if slot.turn.is_some() {
            self.emit_fork_error(
                session_id,
                "当前回合仍在运行，请先停止或等待结束后再分叉。".to_string(),
            );
            return;
        }
        let Some(client) = slot.client.clone() else {
            self.emit_fork_error(session_id, "会话尚未启动，无法分叉。".to_string());
            return;
        };
        // 先占位再 spawn：await 期间槽仍可被其它命令看到，没有这个标记
        // prompt 会和 session/fork 并发，第二次 ForkSession 也会插进来。
        if let Some(slot) = self.slots.get_mut(session_id) {
            slot.fork_pending = true;
        }
        let options = agents_acp::ForkOptions {
            external_path,
            seed,
            auto_seed,
        };
        let tx = self.slot_tx.clone();
        let sid = session_id.to_string();
        tokio::spawn(async move {
            let outcome = client
                .fork(&options)
                .await
                .map(ForkResult::from)
                .map_err(|error| error.to_string());
            let _ = tx.send(SlotEvent::ForkDone {
                session_id: sid,
                outcome,
            });
        });
    }

    fn emit_fork_error(&self, session_id: &str, message: String) {
        let _ = self.events.send(EngineEvent::ForkOutcome {
            session_id: session_id.to_string(),
            outcome: None,
            error: Some(message),
        });
    }

    /// 摘掉槽里的 ACP 客户端（分叉后源会话用）。
    ///
    /// `AcpClient::fork` 会把客户端切到新会话；源会话必须丢掉这个客户端，
    /// 下一次发消息时按槽里原来的 `acp_session_id` 重新 `session/load`。
    fn detach_client(&mut self, session_id: &str) {
        if let Some(bridge) = &self.mcp_bridge {
            bridge.revoke_session_token(session_id);
        }
        let Some(slot) = self.slots.get_mut(session_id) else {
            return;
        };
        if let Some(stream) = slot.stream_task.take() {
            stream.abort();
        }
        slot.flush = None;
        slot.starting = false;
        slot.options_pending = false;
        slot.fork_pending = false;
        slot.status = SessionStatus::Idle;
        if let Some(client) = slot.client.take() {
            tokio::spawn(async move {
                let _ = tokio::time::timeout(SHUTDOWN_GRACE, client.shutdown()).await;
            });
        }
    }

    /// 分叉结束后再处理分叉期间积压的 prompt。
    fn resume_pending(&mut self, session_id: &str) {
        let ready = self
            .slots
            .get(session_id)
            .is_some_and(|slot| !slot.fork_pending && !slot.pending_prompts.is_empty());
        if !ready {
            return;
        }
        self.ensure_started(session_id);
        self.pump(session_id);
    }

    /// 关闭并丢弃一个会话槽。
    ///
    /// 先摘槽再收尾：之后到达的槽事件因为找不到槽会被丢弃，被删会话不会再
    /// 往数据库写；子进程先 `cancel` 再 `shutdown`（内含进程组强杀），保证
    /// 不会留下继续跑的 Agent。
    fn close_session(&mut self, session_id: &str) {
        if let Some(bridge) = &self.mcp_bridge {
            bridge.revoke_session_token(session_id);
        }
        let Some(mut slot) = self.slots.remove(session_id) else {
            return;
        };
        // 会话关闭时把未回答的提问逐个通知界面收起（客户端 `shutdown` 也会
        // 清掉等待中的反向请求）。
        let pending_questions: Vec<RpcId> = slot
            .questions
            .drain(..)
            .map(|question| question.request_id)
            .collect();
        slot.fork_pending = false;
        if let Some(stream) = slot.stream_task {
            stream.abort();
        }
        if let Some(client) = slot.client {
            tokio::spawn(async move {
                let _ = tokio::time::timeout(SHUTDOWN_GRACE, client.cancel()).await;
                let _ = tokio::time::timeout(SHUTDOWN_GRACE, client.shutdown()).await;
            });
        }
        for request_id in pending_questions {
            let _ = self.events.send(EngineEvent::QuestionResolved {
                session_id: session_id.to_string(),
                request_id,
            });
        }
    }

    fn respond_permission(&mut self, session_id: &str, request_id: RpcId, option_id: String) {
        let mut out = Vec::new();
        let mut client = None;
        if let Some(slot) = self.slots.get_mut(session_id) {
            let Some(position) = slot
                .permissions
                .iter()
                .position(|permission| permission.request_id == request_id)
            else {
                return;
            };
            slot.permissions.remove(position);
            let running = slot.turn.is_some();
            slot.status = if running {
                SessionStatus::Running
            } else {
                SessionStatus::Idle
            };
            client = slot.client.clone();
            out.push(EngineEvent::PermissionResolved {
                session_id: session_id.to_string(),
                request_id: request_id.clone(),
            });
            out.push(EngineEvent::Status {
                session_id: session_id.to_string(),
                status: slot.status,
                error: None,
            });
        }
        self.emit_all(out);
        if let Some(client) = client {
            let tx = self.slot_tx.clone();
            let sid = session_id.to_string();
            tokio::spawn(async move {
                if let Err(error) = client.respond_permission(request_id, option_id).await {
                    let _ = tx.send(SlotEvent::StoreFailed {
                        session_id: sid,
                        message: format!("审批回写失败：{error}"),
                    });
                }
            });
        }
    }

    fn respond_question(
        &mut self,
        session_id: &str,
        request_id: RpcId,
        action: QuestionAction,
        answers: Vec<QuestionAnswer>,
    ) {
        let mut out = Vec::new();
        let mut client = None;
        let mut reply = None;
        if let Some(slot) = self.slots.get_mut(session_id) {
            let Some(position) = slot
                .questions
                .iter()
                .position(|question| question.request_id == request_id)
            else {
                return;
            };
            let Some(pending) = slot.questions.remove(position) else {
                return;
            };
            let (action, content) = match action {
                QuestionAction::Accept => {
                    match question_answer_content(&pending.questions, &answers) {
                        Some(content) => (QuestionAction::Accept, Some(content)),
                        // 必答题未答（界面已拦截，这里兜底）：按拒绝回，避免发出非法 content。
                        None => (QuestionAction::Decline, None),
                    }
                }
                other => (other, None),
            };
            let running = slot.turn.is_some();
            slot.status = if running {
                SessionStatus::Running
            } else {
                SessionStatus::Idle
            };
            client = slot.client.clone();
            out.push(EngineEvent::QuestionResolved {
                session_id: session_id.to_string(),
                request_id: request_id.clone(),
            });
            out.push(EngineEvent::Status {
                session_id: session_id.to_string(),
                status: slot.status,
                error: None,
            });
            reply = Some((action, content));
        }
        self.emit_all(out);
        if let (Some(client), Some((action, content))) = (client, reply) {
            let tx = self.slot_tx.clone();
            let sid = session_id.to_string();
            tokio::spawn(async move {
                if let Err(error) = client.respond_question(request_id, action, content).await {
                    let _ = tx.send(SlotEvent::StoreFailed {
                        session_id: sid,
                        message: format!("提问回写失败：{error}"),
                    });
                }
            });
        }
    }

    fn load_history(&self, session_id: String) {
        let db = self.db.clone();
        let tx = self.slot_tx.clone();
        tokio::spawn(async move {
            match store::history(db, &session_id, HISTORY_LIMIT).await {
                Ok(messages) => {
                    let _ = tx.send(SlotEvent::History {
                        session_id,
                        messages,
                    });
                }
                Err(message) => {
                    let _ = tx.send(SlotEvent::StoreFailed {
                        session_id,
                        message,
                    });
                }
            }
        });
    }

    // ── 懒启动 ────────────────────────────────────────────────────────────

    fn ensure_started(&mut self, session_id: &str) {
        let Some(slot) = self.slots.get(session_id) else {
            return;
        };
        if slot.client.is_some() || slot.starting {
            return;
        }
        let key = slot.key.clone();
        // 优先用槽里记住的 id：本运行内新建的会话握手后会回写这里，Agent 进程
        // 退出重启时才能真正走 `session/load` 续接上下文。
        let resume = slot
            .acp_session_id
            .clone()
            .or_else(|| key.acp_session_id.clone());
        let Some(preset) = self
            .preset(&key.agent_id)
            .map(|preset| preset.with_managed_launch(&self.install_root()))
        else {
            self.fail(
                session_id,
                format!("找不到 Agent「{}」，请检查预设或安装状态。", key.agent_id),
            );
            return;
        };
        if let Some(slot) = self.slots.get_mut(session_id) {
            slot.starting = true;
            slot.status = SessionStatus::Running;
        }
        let mut config = SessionConfig::new(preset, key.workspace.clone())
            .with_config_dir(self.config_dir.clone())
            .with_handshake_timeout(START_HANDSHAKE_TIMEOUT);
        if let Some(acp_session_id) = resume.clone() {
            config = config.with_load_session(acp_session_id);
        }
        if let Some(model) = key.model.clone() {
            config = config.with_model(model);
        }
        if let Some(mode) = key.mode.clone() {
            config = config.with_mode(mode);
        }
        if let Some(effort) = key.effort.clone() {
            config = config.with_effort(effort);
        }
        let tx = self.slot_tx.clone();
        let sid = session_id.to_string();
        let _ = self.events.send(EngineEvent::Status {
            session_id: sid.clone(),
            status: SessionStatus::Running,
            error: None,
        });
        let requested_resume = resume.is_some();
        let started_model = key.model.clone();
        let started_mode = key.mode.clone();
        let started_effort = key.effort.clone();
        // 桥就绪且同目录有转发二进制时，为本次 ACP 会话签发专用 token，并把
        // stdio MCP server 注入 session/new / session/load。
        let bridge_target = self.mcp_bridge.clone().zip(
            self.mcp_bridge_command
                .clone()
                .or_else(default_bridge_command),
        );
        let session_token = bridge_target.as_ref().map(|(bridge, _)| {
            let token = bridge.issue_session_token(&key.session_id);
            (Arc::clone(bridge), token)
        });
        let bridge_server = bridge_target
            .as_ref()
            .filter(|_| session_token.is_some())
            .and_then(|(_, command)| {
                session_token.as_ref().map(|(_, token)| {
                    McpServerConfig::new(
                        BRIDGE_MCP_SERVER_NAME,
                        command.to_string_lossy().to_string(),
                        Vec::new(),
                    )
                    .with_env("MELODY_MCP_ENDPOINT", bridge_endpoint(&self.mcp_bridge))
                    .with_env("MELODY_MCP_TOKEN", token.clone())
                    .with_env("MELODY_MCP_SESSION", key.session_id.clone())
                })
            });
        let mcp_servers = session_mcp_servers(&self.extra_mcp_servers, bridge_server);
        if !mcp_servers.is_empty() {
            config = config.with_mcp_servers(mcp_servers);
        }
        let issued_token = session_token;
        tokio::spawn(async move {
            match tokio::time::timeout(START_TIMEOUT, AcpClient::spawn(config)).await {
                Ok(Ok((client, handle))) => {
                    let resumed = client.resumed();
                    let acp_session_id = client.session_id();
                    let models = client
                        .session_models()
                        .map(|models| {
                            choices(models.available.into_iter().map(|m| (m.model_id, m.name)))
                        })
                        .unwrap_or_default();
                    let modes = client
                        .session_modes()
                        .map(|modes| choices(modes.available.into_iter().map(|m| (m.id, m.name))))
                        .unwrap_or_default();
                    let efforts = client
                        .session_efforts()
                        .map(|efforts| {
                            choices(efforts.available.into_iter().map(|e| (e.id, e.name)))
                        })
                        .unwrap_or_default();
                    let current_mode = client
                        .session_modes()
                        .map(|modes| modes.current_mode_id)
                        .filter(|id| !id.is_empty());
                    let current_effort = client
                        .session_efforts()
                        .map(|efforts| efforts.current_effort_id)
                        .filter(|id| !id.is_empty());
                    let (stream, flush) = spawn_stream(sid.clone(), handle, tx.clone());
                    let _ = tx.send(SlotEvent::Ready(Box::new(ReadyPayload {
                        session_id: sid,
                        client,
                        acp_session_id,
                        resumed,
                        requested_resume,
                        models,
                        modes,
                        efforts,
                        current_mode,
                        current_effort,
                        started_model,
                        started_mode,
                        started_effort,
                        stream,
                        flush,
                    })));
                }
                Ok(Err(error)) => {
                    if let Some((bridge, _)) = &issued_token {
                        bridge.revoke_session_token(&sid);
                    }
                    let _ = tx.send(SlotEvent::StartFailed {
                        session_id: sid,
                        message: format!("Agent 启动失败：{error}"),
                    });
                }
                Err(_) => {
                    if let Some((bridge, _)) = &issued_token {
                        bridge.revoke_session_token(&sid);
                    }
                    let _ = tx.send(SlotEvent::StartFailed {
                        session_id: sid,
                        message: "Agent 启动超时（60s）".to_string(),
                    });
                }
            }
        });
    }

    fn load_swarm(
        &mut self,
        session_id: String,
        external_session_id: Option<String>,
        title: String,
    ) {
        if let Some(old) = self.swarm_watchers.remove(&session_id) {
            let _ = old.send(());
        }
        let db = self.db.clone();
        let events = self.events.clone();
        if let Some((snap, (home, app_dir, ext))) =
            crate::swarm::resolve_disk_swarm(&session_id, external_session_id.as_deref())
        {
            if let Some(cancel) = crate::swarm::spawn_swarm_watcher(
                db.clone(),
                session_id.clone(),
                ext,
                home,
                app_dir,
                Some(&snap),
                events.clone(),
            ) {
                self.swarm_watchers.insert(session_id.clone(), cancel);
            }
            let db_bg = db.clone();
            let sid_bg = session_id.clone();
            let snap_bg = snap.clone();
            tokio::spawn(async move {
                let sid_ev = sid_bg.clone();
                let snap_ev = snap_bg.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    crate::swarm::persist_swarm_snapshot(&db_bg, &sid_bg, &snap_bg);
                })
                .await;
                let _ = events.send(EngineEvent::SwarmSnapshot {
                    session_id: sid_ev,
                    snapshot: Some(snap_ev),
                });
            });
            return;
        }
        tokio::spawn(async move {
            let snapshot = tokio::task::spawn_blocking(move || {
                crate::swarm::resolve_swarm_snapshot(
                    &db,
                    &session_id,
                    external_session_id.as_deref(),
                    &title,
                )
                .map(|s| (session_id, s))
                .ok_or(())
            })
            .await;
            if let Ok(Ok((sid, snap))) = snapshot {
                let _ = events.send(EngineEvent::SwarmSnapshot {
                    session_id: sid,
                    snapshot: Some(snap),
                });
            }
        });
    }

    fn post_swarm_message(
        &self,
        session_id: String,
        agent: String,
        text: String,
        channel: String,
        kind: Option<String>,
    ) {
        let db = self.db.clone();
        let events = self.events.clone();
        tokio::spawn(async move {
            let result = tokio::task::spawn_blocking({
                let sid = session_id.clone();
                move || {
                    crate::swarm::append_local_swarm_post(
                        &db,
                        &sid,
                        &agent,
                        &text,
                        &channel,
                        kind.as_deref(),
                    )
                }
            })
            .await;
            match result {
                Ok(Ok(snap)) => {
                    let _ = events.send(EngineEvent::SwarmSnapshot {
                        session_id,
                        snapshot: Some(snap),
                    });
                }
                Ok(Err(message)) => {
                    let _ = events.send(EngineEvent::Notice {
                        session_id,
                        message,
                    });
                }
                Err(_) => {}
            }
        });
    }

    fn load_side_chat(&self, session_id: String) {
        let db = self.db.clone();
        let events = self.events.clone();
        let queue = self.side_chat_queue.list(&session_id);
        tokio::spawn(async move {
            let sid = session_id.clone();
            if let Ok(side_chat) = tokio::task::spawn_blocking(move || {
                crate::side_chat::load_stored_side_chat(&db, &sid)
            })
            .await
            {
                let _ = events.send(EngineEvent::SideChatLoaded {
                    session_id,
                    side_chat,
                    queue,
                });
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn ask_side_chat(
        &mut self,
        session_id: String,
        workspace: PathBuf,
        agent_id: String,
        model: Option<String>,
        effort: Option<String>,
        question: String,
        quote: Option<String>,
    ) {
        let trimmed = question.trim();
        if trimmed.is_empty() && quote.as_deref().is_none_or(|q| q.trim().is_empty()) {
            return;
        }
        self.side_chat_contexts
            .insert(session_id.clone(), (workspace.clone(), agent_id.clone()));

        if self.side_chat_cancels.contains_key(&session_id) {
            let item = melody_core::side_chat::SideChatQueuedItem {
                id: format!("scq-{}", agents_db::now_ms()),
                question: trimmed.to_string(),
                quote,
                agent_id: Some(agent_id),
                model,
                queued_at: agents_db::now_ms(),
            };
            match self.side_chat_queue.enqueue(&session_id, item) {
                Ok(queue) => {
                    let _ = self
                        .events
                        .send(EngineEvent::SideChatQueueChanged { session_id, queue });
                }
                Err(err) => {
                    let _ = self.events.send(EngineEvent::Notice {
                        session_id,
                        message: err.to_string(),
                    });
                }
            }
            return;
        }

        self.start_side_chat_turn(
            session_id,
            workspace,
            agent_id,
            model,
            effort,
            trimmed.to_string(),
            quote,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn start_side_chat_turn(
        &mut self,
        session_id: String,
        workspace: PathBuf,
        agent_id: String,
        model: Option<String>,
        effort: Option<String>,
        question: String,
        quote: Option<String>,
    ) {
        let Some(preset) = self.preset(&agent_id) else {
            let _ = self.events.send(EngineEvent::Notice {
                session_id,
                message: format!("找不到侧聊 Agent「{agent_id}」"),
            });
            return;
        };
        let (cancel_tx, cancel_rx) = oneshot::channel();
        self.side_chat_cancels.insert(session_id.clone(), cancel_tx);

        let now = agents_db::now_ms();
        let entry = melody_core::side_chat::SideChatEntry {
            id: format!("sc-{now}-{}", session_id.len()),
            session_id: session_id.clone(),
            question,
            quote,
            agent_id,
            model,
            answered_model: None,
            effort,
            route: melody_core::side_chat::SideChatRoute::Hidden,
            status: melody_core::side_chat::SideChatStatus::Answering,
            answer: String::new(),
            steps: Vec::new(),
            steers: Vec::new(),
            saw: None,
            error: None,
            asked_at: now,
            answered_at: None,
        };
        let db = self.db.clone();
        let config_dir = self.config_dir.clone();
        let events = self.events.clone();
        let slot_tx = self.slot_tx.clone();
        let sid_done = session_id.clone();

        tokio::spawn(async move {
            let history_entries = tokio::task::spawn_blocking({
                let db = db.clone();
                let sid = entry.session_id.clone();
                move || crate::side_chat::load_stored_side_chat(&db, &sid).entries
            })
            .await
            .unwrap_or_default();

            let _ = crate::side_chat::run_side_chat_turn(crate::side_chat::SideChatRunRequest {
                db,
                config_dir,
                preset,
                workspace,
                entry,
                history_entries,
                events,
                cancel_rx,
            })
            .await;

            let _ = slot_tx.send(SlotEvent::SideChatFinished {
                session_id: sid_done,
            });
        });
    }

    fn drain_side_chat_queue(&mut self, session_id: &str) {
        if self.side_chat_cancels.contains_key(session_id) {
            return;
        }
        let (next, queue) = self.side_chat_queue.shift(session_id);
        let Some(item) = next else {
            return;
        };
        let _ = self.events.send(EngineEvent::SideChatQueueChanged {
            session_id: session_id.to_string(),
            queue,
        });
        let Some((workspace, fallback_agent)) = self.side_chat_contexts.get(session_id).cloned()
        else {
            return;
        };
        let agent_id = item.agent_id.unwrap_or(fallback_agent);
        self.start_side_chat_turn(
            session_id.to_string(),
            workspace,
            agent_id,
            item.model,
            None,
            item.question,
            item.quote,
        );
    }

    fn stop_side_chat(&mut self, session_id: &str) {
        if let Some(cancel) = self.side_chat_cancels.remove(session_id) {
            let _ = cancel.send(());
        }
    }

    fn set_side_chat_agent(&self, session_id: String, agent_id: Option<String>) {
        let db = self.db.clone();
        tokio::spawn(async move {
            let _ = tokio::task::spawn_blocking(move || {
                agents_db::SideChatRepo::new(db).set_answer_agent(&session_id, agent_id.as_deref())
            })
            .await;
        });
    }

    fn clear_side_chat(&mut self, session_id: String) {
        self.stop_side_chat(&session_id);
        self.side_chat_queue.clear(&session_id);
        let db = self.db.clone();
        let events = self.events.clone();
        let sid = session_id.clone();
        tokio::spawn(async move {
            let _ = tokio::task::spawn_blocking(move || {
                agents_db::SideChatRepo::new(db).clear_session(&sid)
            })
            .await;
            let _ = events.send(EngineEvent::SideChatLoaded {
                session_id,
                side_chat: melody_core::side_chat::StoredSideChat::default(),
                queue: Vec::new(),
            });
        });
    }

    fn preset(&self, agent_id: &str) -> Option<AgentPreset> {
        if let Some(preset) = self
            .extra_agents
            .iter()
            .find(|preset| preset.id.eq_ignore_ascii_case(agent_id))
        {
            return Some(preset.clone());
        }
        self.registry.resolve(agent_id).cloned()
    }

    // ── 回合 ──────────────────────────────────────────────────────────────

    fn pump(&mut self, session_id: &str) {
        if self
            .slots
            .get(session_id)
            .is_some_and(|slot| slot.fork_pending)
        {
            return;
        }
        let mut out = Vec::new();
        let mut user_text = None;
        if let Some(slot) = self.slots.get_mut(session_id) {
            if slot.turn.is_some() || slot.options_pending {
                return;
            }
            let Some(client) = slot.client.clone() else {
                return;
            };
            let Some(pending) = slot.pending_prompts.pop_front() else {
                return;
            };
            let text = pending.text;
            let mut parts = vec![PromptPart::text(&text)];
            parts.extend(
                pending
                    .resources
                    .into_iter()
                    .map(|resource| PromptPart::ResourceLink {
                        uri: resource.uri,
                        name: Some(resource.name),
                        mime_type: resource.mime_type,
                    }),
            );
            parts.extend(pending.parts);
            slot.turn = Some(Turn::new());
            slot.status = SessionStatus::Running;
            out.push(EngineEvent::Status {
                session_id: session_id.to_string(),
                status: SessionStatus::Running,
                error: None,
            });
            user_text = Some(text.clone());
            let tx = self.slot_tx.clone();
            let sid = session_id.to_string();
            let flush = slot.flush.clone();
            tokio::spawn(async move {
                let result = client.prompt(parts).await;
                flush_stream(flush).await;
                match result {
                    Ok(outcome) => {
                        let _ = tx.send(SlotEvent::PromptDone {
                            session_id: sid,
                            outcome,
                        });
                    }
                    Err(error) => {
                        let _ = tx.send(SlotEvent::PromptFailed {
                            session_id: sid,
                            message: format!("回合失败：{error}"),
                        });
                    }
                }
            });
        }
        if let Some(text) = user_text {
            let db = self.db.clone();
            let tx = self.slot_tx.clone();
            let sid = session_id.to_string();
            tokio::spawn(async move {
                if let Err(message) = store::insert_user(db, &sid, &text).await {
                    let _ = tx.send(SlotEvent::StoreFailed {
                        session_id: sid,
                        message: format!("用户消息落库失败：{message}"),
                    });
                }
            });
        }
        self.emit_all(out);
    }

    fn on_ready(&mut self, ready: ReadyPayload) {
        let ReadyPayload {
            session_id,
            client,
            acp_session_id,
            resumed,
            requested_resume,
            models,
            modes,
            efforts,
            current_mode,
            current_effort,
            started_model,
            started_mode,
            started_effort,
            stream,
            flush,
        } = ready;
        let mut out = Vec::new();
        if let Some(slot) = self.slots.get_mut(&session_id) {
            slot.starting = false;
            slot.stream_task = Some(stream);
            slot.flush = Some(flush);
            slot.acp_session_id = Some(acp_session_id.clone());
            // 回写进 key：本运行内新建的会话此后重启也走 `session/load`。
            slot.key.acp_session_id = Some(acp_session_id.clone());
            // 握手期间改过模型/模式：配置里带的是启动快照，需要补发一次。
            let late_model = (slot.key.model != started_model)
                .then(|| slot.key.model.clone())
                .flatten();
            let late_mode = (slot.key.mode != started_mode)
                .then(|| slot.key.mode.clone())
                .flatten();
            let late_effort = (slot.key.effort != started_effort)
                .then(|| slot.key.effort.clone())
                .flatten();
            if late_model.is_some() || late_mode.is_some() || late_effort.is_some() {
                slot.options_pending = true;
                let client = client.clone();
                let tx = self.slot_tx.clone();
                let applied_session = session_id.clone();
                tokio::spawn(async move {
                    let error =
                        apply_session_options(&client, late_model, late_mode, late_effort).await;
                    let _ = tx.send(SlotEvent::OptionApplied {
                        session_id: applied_session,
                        error,
                    });
                });
            }
            slot.client = Some(client);
            out.push(EngineEvent::Ready {
                session_id: session_id.clone(),
                acp_session_id: acp_session_id.clone(),
                resumed,
            });
            if !models.is_empty() || !modes.is_empty() || !efforts.is_empty() {
                out.push(EngineEvent::Options {
                    session_id: session_id.clone(),
                    models,
                    modes,
                    efforts,
                    current_mode,
                    current_effort,
                });
            }
            out.push(EngineEvent::Status {
                session_id: session_id.clone(),
                status: slot.status,
                error: None,
            });
        } else {
            return;
        }
        if requested_resume && !resumed {
            // 透明降级：ACP 侧上下文重建，但本地历史一条不丢。
            out.push(EngineEvent::Notice {
                session_id: session_id.clone(),
                message: "Agent 会话上下文已重建，本地历史消息仍完整保留。".to_string(),
            });
        }
        let db = self.db.clone();
        let sid = session_id.clone();
        tokio::spawn(async move {
            let _ = store::set_acp_session(db, &sid, &acp_session_id).await;
        });
        self.emit_all(out);
        self.pump(&session_id);
    }

    fn on_stream(&mut self, session_id: &str, event: SessionEvent) {
        let mut out = Vec::new();
        let now = Instant::now();
        let bridge = self.mcp_bridge.clone();
        if let Some(slot) = self.slots.get_mut(session_id) {
            match event {
                SessionEvent::ContentDelta { text, .. } => {
                    // 没有活跃回合时到达的正文不是回答：pi-acp 在 `session/new`
                    // 之后、用户发消息之前会推一条启动横幅
                    // （`pi v1.8.0` + 已加载的 `## Skills` / `## Extensions`
                    // 绝对路径清单，实测约 5KB）。把它当聊天消息铺屏或落库都会
                    // 污染空会话，直接丢弃；真实回答一定落在 `pump` 建立的回合里。
                    if let Some(turn) = slot.turn.as_mut() {
                        turn.text.push_str(&text);
                        out.push(EngineEvent::Delta {
                            session_id: session_id.to_string(),
                            thought: false,
                            text,
                        });
                    }
                }
                SessionEvent::ThoughtDelta { text, .. } => {
                    if let Some(turn) = slot.turn.as_mut() {
                        turn.thought.push_str(&text);
                        out.push(EngineEvent::Delta {
                            session_id: session_id.to_string(),
                            thought: true,
                            text,
                        });
                    }
                }
                SessionEvent::ToolCall { tool_call } => {
                    if let Some(turn) = slot.turn.as_mut() {
                        let mut view = tool_view(&tool_call);
                        annotate_plugin(&bridge, &mut view);
                        let view = turn.upsert_tool(view, now);
                        out.push(EngineEvent::Tool {
                            session_id: session_id.to_string(),
                            tool: view,
                        });
                    }
                }
                SessionEvent::ToolCallUpdate { update } => {
                    if let Some(turn) = slot.turn.as_mut() {
                        if let Some(mut view) = turn.apply_update(&update, now) {
                            annotate_plugin(&bridge, &mut view);
                            out.push(EngineEvent::Tool {
                                session_id: session_id.to_string(),
                                tool: view,
                            });
                        }
                    }
                }
                SessionEvent::Plan { entries } => {
                    if let Some(turn) = slot.turn.as_mut() {
                        turn.plan = entries.iter().map(plan_entry).collect();
                        out.push(EngineEvent::Plan {
                            session_id: session_id.to_string(),
                            entries: turn.plan.clone(),
                        });
                    }
                }
                SessionEvent::PermissionRequest {
                    request_id,
                    request,
                } => {
                    let queue = slot.permissions.len() + 1;
                    let permission = permission_view(request_id, &request, queue);
                    slot.permissions.push_back(permission.clone());
                    slot.status = SessionStatus::WaitingApproval;
                    out.push(EngineEvent::Permission {
                        session_id: session_id.to_string(),
                        permission,
                    });
                    out.push(EngineEvent::Status {
                        session_id: session_id.to_string(),
                        status: SessionStatus::WaitingApproval,
                        error: None,
                    });
                }
                SessionEvent::QuestionRequest {
                    request_id,
                    request,
                } => {
                    let queue = slot.questions.len() + 1;
                    let title = request.title();
                    let message = request.message.clone();
                    let questions = request.questions.clone();
                    slot.questions.push_back(QuestionPending {
                        request_id: request_id.clone(),
                        questions: questions.clone(),
                    });
                    slot.status = SessionStatus::WaitingApproval;
                    out.push(EngineEvent::QuestionRequest {
                        session_id: session_id.to_string(),
                        request_id,
                        title,
                        message,
                        questions,
                        queue,
                    });
                    out.push(EngineEvent::Status {
                        session_id: session_id.to_string(),
                        status: SessionStatus::WaitingApproval,
                        error: None,
                    });
                }
                SessionEvent::ModeChanged { mode_id } => {
                    if let Some(turn) = slot.turn.as_mut() {
                        turn.mode = Some(mode_id.clone());
                    }
                    out.push(EngineEvent::Mode {
                        session_id: session_id.to_string(),
                        mode_id,
                    });
                }
                SessionEvent::CommandsUpdated { commands } => {
                    out.push(EngineEvent::Commands {
                        session_id: session_id.to_string(),
                        commands: commands
                            .iter()
                            .map(|command| CommandView {
                                name: command.name.clone(),
                                description: command.description.clone(),
                                input_hint: command.input_hint.clone(),
                            })
                            .collect(),
                    });
                }
                SessionEvent::TurnFinished { stop_reason, usage } => {
                    if let Some(turn) = slot.turn.as_mut() {
                        turn.stop_reason = stop_reason.as_str().to_string();
                        if let Some(usage) = usage {
                            turn.usage = TurnUsage::from(usage);
                        }
                    }
                }
                SessionEvent::Usage { usage } => {
                    if let Some(turn) = slot.turn.as_mut() {
                        turn.usage = TurnUsage::from(usage);
                    }
                }
                SessionEvent::Error { message, fatal } => {
                    if fatal {
                        slot.status = SessionStatus::Error;
                    }
                    out.push(EngineEvent::Error {
                        session_id: session_id.to_string(),
                        message,
                    });
                    if fatal {
                        out.push(EngineEvent::Status {
                            session_id: session_id.to_string(),
                            status: SessionStatus::Error,
                            error: None,
                        });
                    }
                }
            }
        }
        self.emit_all(out);
    }

    fn on_prompt_done(&mut self, session_id: &str, outcome: PromptOutcome) {
        let mut out = Vec::new();
        let mut stored = None;
        if let Some(slot) = self.slots.get_mut(session_id) {
            let Some(mut turn) = slot.turn.take() else {
                return;
            };
            turn.finish(&outcome);
            let usage = turn.usage.clone();
            let stop_reason = turn.stop_reason.clone();
            let duration_ms = turn.duration_ms;
            stored = Some(turn.into_message(session_id));
            drain_permissions(slot, session_id, &mut out);
            drain_questions(slot, session_id, &mut out);
            slot.status = SessionStatus::Idle;
            out.push(EngineEvent::TurnFinished {
                session_id: session_id.to_string(),
                usage,
                stop_reason,
                duration_ms,
            });
            out.push(EngineEvent::Status {
                session_id: session_id.to_string(),
                status: SessionStatus::Idle,
                error: None,
            });
        }
        if let Some(message) = stored {
            self.persist_assistant(session_id, message);
        }
        self.emit_all(out);
        self.pump(session_id);
    }

    fn on_stream_closed(&mut self, session_id: &str) {
        let mut out = Vec::new();
        let mut stored = None;
        if let Some(slot) = self.slots.get_mut(session_id) {
            slot.client = None;
            slot.starting = false;
            slot.flush = None;
            drain_permissions(slot, session_id, &mut out);
            drain_questions(slot, session_id, &mut out);
            if slot.status != SessionStatus::Error {
                slot.status = SessionStatus::Idle;
            }
            if let Some(mut turn) = slot.turn.take() {
                turn.stop_reason = "error".to_string();
                stored = Some(turn.into_message(session_id));
                out.push(EngineEvent::Error {
                    session_id: session_id.to_string(),
                    message: "Agent 进程已退出，本回合中断。".to_string(),
                });
            }
            out.push(EngineEvent::Status {
                session_id: session_id.to_string(),
                status: slot.status,
                error: None,
            });
        }
        if let Some(message) = stored {
            self.persist_assistant(session_id, message);
        }
        self.emit_all(out);
    }

    fn on_prompt_failed(&mut self, session_id: &str, message: String) {
        let mut out = Vec::new();
        let mut stored = None;
        if let Some(slot) = self.slots.get_mut(session_id) {
            drain_permissions(slot, session_id, &mut out);
            drain_questions(slot, session_id, &mut out);
            slot.status = SessionStatus::Error;
            // 回合失败多半意味着子进程已经没了：摘掉死掉的 client，下一条
            // 消息重新握手（并走 `session/load` 续接），而不是继续往一个
            // 关掉的会话里写。
            if let Some(stream) = slot.stream_task.take() {
                stream.abort();
            }
            slot.client = None;
            slot.flush = None;
            if let Some(mut turn) = slot.turn.take() {
                turn.stop_reason = "error".to_string();
                stored = Some(turn.into_message(session_id));
            }
            out.push(EngineEvent::Error {
                session_id: session_id.to_string(),
                message: message.clone(),
            });
            out.push(EngineEvent::Status {
                session_id: session_id.to_string(),
                status: SessionStatus::Error,
                error: Some(message),
            });
        }
        if let Some(message) = stored {
            self.persist_assistant(session_id, message);
        }
        self.emit_all(out);
        self.pump(session_id);
    }

    fn fail(&mut self, session_id: &str, message: String) {
        if let Some(bridge) = &self.mcp_bridge {
            bridge.revoke_session_token(session_id);
        }
        if let Some(slot) = self.slots.get_mut(session_id) {
            slot.starting = false;
            slot.status = SessionStatus::Error;
            slot.pending_prompts.clear();
        }
        let _ = self.events.send(EngineEvent::Error {
            session_id: session_id.to_string(),
            message: message.clone(),
        });
        let _ = self.events.send(EngineEvent::Status {
            session_id: session_id.to_string(),
            status: SessionStatus::Error,
            error: Some(message),
        });
    }

    fn persist_assistant(&self, session_id: &str, message: Message) {
        let db = self.db.clone();
        let tx = self.slot_tx.clone();
        let sid = session_id.to_string();
        tokio::spawn(async move {
            if let Err(message) = store::insert_assistant(db, message).await {
                let _ = tx.send(SlotEvent::StoreFailed {
                    session_id: sid,
                    message: format!("助手消息落库失败：{message}"),
                });
            }
        });
    }

    // ── 事件派发 ──────────────────────────────────────────────────────────

    fn handle_slot_event(&mut self, event: SlotEvent) {
        match event {
            SlotEvent::Ready(ready) => self.on_ready(*ready),
            SlotEvent::StartFailed {
                session_id,
                message,
            } => self.fail(&session_id, message),
            SlotEvent::Stream { session_id, event } => self.on_stream(&session_id, *event),
            SlotEvent::StreamClosed { session_id } => self.on_stream_closed(&session_id),
            SlotEvent::PromptDone {
                session_id,
                outcome,
            } => self.on_prompt_done(&session_id, outcome),
            SlotEvent::PromptFailed {
                session_id,
                message,
            } => self.on_prompt_failed(&session_id, message),
            SlotEvent::History {
                session_id,
                messages,
            } => {
                let _ = self.events.send(EngineEvent::History {
                    session_id,
                    messages,
                });
            }
            SlotEvent::StoreFailed {
                session_id,
                message,
            } => {
                let _ = self.events.send(EngineEvent::Notice {
                    session_id,
                    message,
                });
            }
            SlotEvent::Probe {
                agent_id,
                ready,
                models,
                modes,
                efforts,
                current_mode,
                current_effort,
                error,
            } => {
                self.probing.remove(&agent_id);
                self.probes.insert(
                    agent_id.clone(),
                    ProbeSnapshot {
                        ready,
                        error: error.clone(),
                    },
                );
                let _ = self.events.send(EngineEvent::AgentProbe {
                    agent_id,
                    ready,
                    models,
                    modes,
                    efforts,
                    current_mode,
                    current_effort,
                    error,
                });
            }
            SlotEvent::OptionApplied { session_id, error } => {
                if let Some(slot) = self.slots.get_mut(&session_id) {
                    slot.options_pending = false;
                }
                let _ = self.events.send(EngineEvent::OptionApplied {
                    session_id: session_id.clone(),
                    error,
                });
                // 补发期间积压的 prompt 在这里才真正下发。
                self.pump(&session_id);
            }
            SlotEvent::SteerDone {
                session_id,
                outcome,
            } => {
                let (outcome, error) = match outcome {
                    Ok(outcome) => (Some(outcome), None),
                    Err(error) => (None, Some(error)),
                };
                let _ = self.events.send(EngineEvent::SteerOutcome {
                    session_id,
                    outcome,
                    error,
                });
            }
            SlotEvent::SideChatFinished { session_id } => {
                self.side_chat_cancels.remove(&session_id);
                self.drain_side_chat_queue(&session_id);
            }
            SlotEvent::ForkDone {
                session_id,
                outcome,
            } => {
                if let Some(slot) = self.slots.get_mut(&session_id) {
                    slot.fork_pending = false;
                }
                match outcome {
                    Ok(result) => {
                        // 源会话的客户端已被切到分叉会话，摘掉它，下一次发消息
                        // 按原 acp_session_id 重新续接。
                        self.detach_client(&session_id);
                        let _ = self.events.send(EngineEvent::ForkOutcome {
                            session_id: session_id.clone(),
                            outcome: Some(result),
                            error: None,
                        });
                    }
                    Err(error) => {
                        let _ = self.events.send(EngineEvent::ForkOutcome {
                            session_id: session_id.clone(),
                            outcome: None,
                            error: Some(error),
                        });
                    }
                }
                // 分叉期间积压的消息现在才真正下发。
                self.resume_pending(&session_id);
            }
        }
    }

    fn emit_all(&self, events: Vec<EngineEvent>) {
        for event in events {
            let _ = self.events.send(event);
        }
    }

    // ── 退出 ──────────────────────────────────────────────────────────────

    async fn shutdown_all(&mut self) {
        for (_, cancel) in std::mem::take(&mut self.swarm_watchers) {
            let _ = cancel.send(());
        }
        for (_, cancel) in std::mem::take(&mut self.side_chat_cancels) {
            let _ = cancel.send(());
        }
        let slots = std::mem::take(&mut self.slots);
        for (session_id, mut slot) in slots {
            if let Some(bridge) = &self.mcp_bridge {
                bridge.revoke_session_token(&session_id);
            }
            if let Some(stream) = slot.stream_task.take() {
                stream.abort();
            }
            if let Some(client) = slot.client.take() {
                // `shutdown` 先发 cancel，再关闭 stdin；无论如何，最后一个句柄
                // drop 时 `AcpClient` 会同步杀掉整个进程组 —— 零孤儿。
                let _ = tokio::time::timeout(SHUTDOWN_GRACE, client.shutdown()).await;
            }
            let _ = self.events.send(EngineEvent::Status {
                session_id,
                status: SessionStatus::Idle,
                error: None,
            });
        }
    }
}

/// 用桥的反查表给 MCP 工具卡补上「via 插件」标记。
fn annotate_plugin(bridge: &Option<Arc<McpBridge>>, view: &mut ToolCallView) {
    let Some(bridge) = bridge else {
        return;
    };
    let candidate = view.tool_name.as_deref().unwrap_or(view.title.as_str());
    if let Some(lookup) = bridge.lookup_tool(candidate) {
        view.plugin_name = Some(lookup.plugin_name);
    }
}

/// 桥二进制默认与当前可执行文件同目录（dev 的 `target/debug`、bundle 的
/// `Contents/MacOS` 都成立）。
fn default_bridge_command() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let candidate = exe.parent()?.join(bridge_binary_name());
    candidate.is_file().then_some(candidate)
}

fn bridge_binary_name() -> &'static str {
    if cfg!(windows) {
        "melody-mcp-bridge.exe"
    } else {
        "melody-mcp-bridge"
    }
}

fn bridge_endpoint(bridge: &Option<Arc<McpBridge>>) -> String {
    bridge
        .as_ref()
        .map(|bridge| bridge.endpoint().to_string())
        .unwrap_or_default()
}

/// 过滤用户 MCP Server：跳过保留名 `melody`、校验失败与重名条目（保留第一条）。
fn sanitize_extra_mcp_servers(servers: Vec<McpServerConfig>) -> Vec<McpServerConfig> {
    let mut seen = HashSet::new();
    servers
        .into_iter()
        .filter(|server| {
            server.name != BRIDGE_MCP_SERVER_NAME
                && server.validate().is_ok()
                && seen.insert(server.name.clone())
        })
        .collect()
}

/// 组装本次 ACP 会话的 `mcpServers`：用户启用的服务器在前，插件桥固定追加在后。
fn session_mcp_servers(
    extra: &[McpServerConfig],
    bridge: Option<McpServerConfig>,
) -> Vec<McpServerConfig> {
    let mut servers = sanitize_extra_mcp_servers(extra.to_vec());
    if let Some(bridge) = bridge {
        servers.push(bridge);
    }
    servers
}

/// 转发 ACP 事件；同时接受「冲刷」请求。
///
/// 回合结束的响应和通知走的是两条路：通知先进事件通道，响应直接唤醒
/// `prompt()`。响应回来时通道里可能还压着最后几条通知，所以发 `TurnFinished`
/// 之前先让这里把通道排空并回执，界面上就不会出现「回合已结束但工具卡还在转」。
fn spawn_stream(
    session_id: String,
    mut handle: SessionHandle,
    tx: UnboundedSender<SlotEvent>,
) -> (JoinHandle<()>, UnboundedSender<oneshot::Sender<()>>) {
    let (flush_tx, mut flush_rx) = mpsc::unbounded_channel::<oneshot::Sender<()>>();
    let task = tokio::spawn(async move {
        let forward = |event: SessionEvent| {
            tx.send(SlotEvent::Stream {
                session_id: session_id.clone(),
                event: Box::new(event),
            })
            .is_ok()
        };
        loop {
            tokio::select! {
                biased;
                request = flush_rx.recv() => {
                    if let Some(ack) = request {
                        while let Ok(event) = handle.events.try_recv() {
                            if !forward(event) {
                                let _ = ack.send(());
                                return;
                            }
                        }
                        let _ = ack.send(());
                    }
                }
                event = handle.events.recv() => {
                    match event {
                        Some(event) => {
                            if !forward(event) {
                                return;
                            }
                        }
                        None => break,
                    }
                }
            }
        }
        let _ = tx.send(SlotEvent::StreamClosed { session_id });
    });
    (task, flush_tx)
}

/// 让事件泵把已到达的通知转发完再继续（回合终态必须排在最后）。
async fn flush_stream(flush: Option<UnboundedSender<oneshot::Sender<()>>>) {
    let Some(flush) = flush else {
        return;
    };
    let (ack_tx, ack_rx) = oneshot::channel();
    if flush.send(ack_tx).is_err() {
        return;
    }
    // 泵已经没了就没什么可等的；正常情况回执是立刻的。
    let _ = tokio::time::timeout(Duration::from_secs(2), ack_rx).await;
}

/// `(id, name)` → 展示用的可选项，丢掉空 id。
fn choices(items: impl Iterator<Item = (String, String)>) -> Vec<SessionChoice> {
    items
        .filter(|(id, _)| !id.is_empty())
        .map(|(id, name)| SessionChoice {
            name: if name.is_empty() { id.clone() } else { name },
            id,
        })
        .collect()
}

fn summary_of(preset: &AgentPreset, probe: Option<&ProbeSnapshot>, root: &Path) -> AgentSummary {
    let managed = preset.managed_version(root);
    let installed = managed.is_some() || preset.is_installed();
    let acp = match probe {
        Some(probe) if probe.ready => AgentAcpState::Ready,
        Some(_) => AgentAcpState::Unavailable,
        None => AgentAcpState::Unknown,
    };
    AgentSummary {
        id: preset.id.clone(),
        name: preset.name.clone(),
        description: preset.description.clone(),
        installed,
        version: if installed && managed.is_none() {
            preset.detect_version(Duration::from_secs(3))
        } else {
            None
        },
        managed_version: managed,
        acp,
        acp_note: probe.and_then(|probe| probe.error.clone()),
        install_hint: Some(preset.install_hint()),
        distribution: Some(AgentDistribution {
            kind: preset.distribution.kind.as_str().to_string(),
            package: preset.distribution.package.clone(),
            pinned_version: preset.distribution.version.clone(),
        }),
    }
}

/// 把切换失败翻译成用户能照着做的提示。
/// 把模型/模式/思考强度下发到已就绪的 ACP 会话，多个失败合并成一句给 UI。
async fn apply_session_options(
    client: &AcpClient,
    model: Option<String>,
    mode: Option<String>,
    effort: Option<String>,
) -> Option<String> {
    let mut errors = Vec::new();
    if let Some(model) = model {
        if let Err(error) = client.set_model(&model).await {
            errors.push(option_error("模型", &error));
        }
    }
    if let Some(mode) = mode {
        if let Err(error) = client.set_mode(&mode).await {
            errors.push(option_error("模式", &error));
        }
    }
    if let Some(effort) = effort {
        if let Err(error) = client.set_effort(&effort).await {
            errors.push(option_error("思考强度", &error));
        }
    }
    (!errors.is_empty()).then(|| errors.join("；"))
}

fn option_error(label: &str, error: &agents_acp::AcpError) -> String {
    if error.is_method_not_found() {
        format!("该 Agent 没有暴露{label}切换接口，选择已保存；它仍按自己的默认{label}运行。")
    } else {
        format!("切换{label}失败：{error}")
    }
}

fn plan_entry(entry: &agents_acp::PlanEntry) -> PlanEntryView {
    PlanEntryView {
        content: entry.content.clone(),
        status: match &entry.status {
            PlanStatus::Completed => "completed",
            PlanStatus::InProgress => "in_progress",
            PlanStatus::Pending | PlanStatus::Unknown(_) => "pending",
        }
        .to_string(),
    }
}

// ── 会话槽 ─────────────────────────────────────────────────────────────────

/// 清空待审批队列，并逐个通知界面移除残留审批卡。
fn drain_permissions(slot: &mut Slot, session_id: &str, out: &mut Vec<EngineEvent>) {
    for permission in slot.permissions.drain(..) {
        out.push(EngineEvent::PermissionResolved {
            session_id: session_id.to_string(),
            request_id: permission.request_id,
        });
    }
}

/// 清空待回答提问队列，并逐个通知界面收起残留提问卡。
fn drain_questions(slot: &mut Slot, session_id: &str, out: &mut Vec<EngineEvent>) {
    for question in slot.questions.drain(..) {
        out.push(EngineEvent::QuestionResolved {
            session_id: session_id.to_string(),
            request_id: question.request_id,
        });
    }
}

struct PendingPrompt {
    text: String,
    resources: Vec<PromptResource>,
    parts: Vec<PromptPart>,
}

struct QuestionPending {
    request_id: RpcId,
    questions: Vec<Question>,
}

struct Slot {
    key: SessionKey,
    client: Option<AcpClient>,
    starting: bool,
    status: SessionStatus,
    acp_session_id: Option<String>,
    turn: Option<Turn>,
    permissions: VecDeque<crate::types::PermissionView>,
    questions: VecDeque<QuestionPending>,
    /// 握手完成前积压的用户输入（通常只有一条）。
    pending_prompts: VecDeque<PendingPrompt>,
    /// 分叉请求已发出但还没收到结果：期间不允许并发分叉、新 prompt 或 steer。
    fork_pending: bool,
    stream_task: Option<JoinHandle<()>>,
    /// 事件泵的冲刷请求：回合结束时先让它把已到达的通知转发完，再发 `TurnFinished`。
    flush: Option<UnboundedSender<oneshot::Sender<()>>>,
    /// 握手期间改过模型/模式，正在向刚就绪的 Agent 补发。
    ///
    /// 补发完成前不允许出队 prompt：ACP 的连接是串行请求，先发的 prompt 会让
    /// 补发排在它后面，用户看到的就是「设了但第一轮没生效」。
    options_pending: bool,
}

impl Slot {
    fn new(key: SessionKey) -> Self {
        Self {
            key,
            client: None,
            starting: false,
            status: SessionStatus::Idle,
            acp_session_id: None,
            turn: None,
            permissions: VecDeque::new(),
            questions: VecDeque::new(),
            pending_prompts: VecDeque::new(),
            fork_pending: false,
            stream_task: None,
            flush: None,
            options_pending: false,
        }
    }
}

struct ToolEntry {
    view: ToolCallView,
    started: Instant,
}

/// 当前回合的累积状态（流式正文、思考、工具、计划、用量）。
struct Turn {
    text: String,
    thought: String,
    tools: Vec<ToolEntry>,
    plan: Vec<PlanEntryView>,
    mode: Option<String>,
    usage: TurnUsage,
    stop_reason: String,
    started: Instant,
    duration_ms: u64,
}

impl Turn {
    fn new() -> Self {
        Self {
            text: String::new(),
            thought: String::new(),
            tools: Vec::new(),
            plan: Vec::new(),
            mode: None,
            usage: TurnUsage::default(),
            stop_reason: String::new(),
            started: Instant::now(),
            duration_ms: 0,
        }
    }

    fn upsert_tool(&mut self, view: ToolCallView, now: Instant) -> ToolCallView {
        if let Some(entry) = self.tools.iter_mut().find(|entry| entry.view.id == view.id) {
            entry.view = view;
            return entry.view.clone();
        }
        self.tools.push(ToolEntry { view, started: now });
        self.tools
            .last()
            .map(|entry| entry.view.clone())
            .unwrap_or_default()
    }

    fn apply_update(&mut self, update: &ToolCallUpdate, now: Instant) -> Option<ToolCallView> {
        let entry = self
            .tools
            .iter_mut()
            .find(|entry| entry.view.id == update.tool_call_id)?;
        if !apply_tool_update(&mut entry.view, update) {
            return None;
        }
        if entry.view.is_terminal() && entry.view.duration_ms.is_none() {
            entry.view.duration_ms =
                Some(now.saturating_duration_since(entry.started).as_millis() as u64);
        }
        Some(entry.view.clone())
    }

    fn finish(&mut self, outcome: &PromptOutcome) {
        self.stop_reason = outcome.stop_reason.as_str().to_string();
        if let Some(usage) = outcome.usage {
            self.usage = TurnUsage::from(usage);
        }
        // 引擎自计时兜底：agent 没报时长时用回合起点算。
        self.duration_ms = if outcome.duration_ms > 0 {
            outcome.duration_ms
        } else {
            self.started.elapsed().as_millis() as u64
        };
    }

    fn into_message(self, session_id: &str) -> Message {
        let mut message = Message::new(session_id, MessageRole::Assistant, self.text);
        if !self.thought.trim().is_empty() {
            message.thinking_md = Some(self.thought);
        }
        let tools: Vec<ToolCallView> = self.tools.into_iter().map(|entry| entry.view).collect();
        if !tools.is_empty() {
            if let Ok(json) = serde_json::to_string(&tools) {
                message.tool_calls_json = Some(json);
            }
        }
        message.input_tokens = self.usage.input_tokens as i64;
        message.output_tokens = self.usage.output_tokens as i64;
        message.cache_read_tokens = self.usage.cache_read_tokens as i64;
        message
    }
}

/// 查询 npm 包的最新版本；失败或输出不可信时返回 `None`。
fn npm_latest(package: &str) -> Option<String> {
    let output = std::process::Command::new("npm")
        .args([
            "view",
            package,
            "version",
            "--fetch-retries=0",
            "--fetch-timeout=15000",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if version.is_empty() || version.contains(char::is_whitespace) {
        return None;
    }
    Some(version)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::*;
    use agents_acp::McpTransport;

    fn stdio(name: &str, command: &str) -> McpServerConfig {
        McpServerConfig::new(name, command, Vec::new())
    }

    #[test]
    fn session_mcp_servers_keeps_user_servers_and_appends_bridge() {
        let extra = vec![
            stdio("files", "npx"),
            McpServerConfig::remote("docs", McpTransport::Http, "https://docs.example.com/mcp")
                .expect("远程条目应可构造"),
        ];
        let bridge = stdio(BRIDGE_MCP_SERVER_NAME, "/usr/bin/melody-mcp-bridge");
        let servers = session_mcp_servers(&extra, Some(bridge));
        let names: Vec<&str> = servers.iter().map(|server| server.name.as_str()).collect();
        assert_eq!(names, vec!["files", "docs", "melody"]);
        assert_eq!(servers[0].command.as_deref(), Some("npx"));
        assert_eq!(
            servers[1].url.as_deref(),
            Some("https://docs.example.com/mcp")
        );
        assert_eq!(
            servers[2].command.as_deref(),
            Some("/usr/bin/melody-mcp-bridge")
        );
    }

    #[test]
    fn session_mcp_servers_works_without_bridge_and_skips_reserved_or_invalid() {
        let extra = vec![
            stdio("melody", "spoof"),
            stdio("broken", ""),
            stdio("files", "npx"),
            stdio("files", "duplicate"),
        ];
        let servers = session_mcp_servers(&extra, None);
        let names: Vec<&str> = servers.iter().map(|server| server.name.as_str()).collect();
        assert_eq!(names, vec!["files"]);
        assert_eq!(servers[0].command.as_deref(), Some("npx"));
        assert!(session_mcp_servers(&[], None).is_empty());
    }

    #[test]
    fn engine_set_mcp_servers_replaces_and_filters() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("agents.db")).unwrap();
        db.migrate().unwrap();
        let (events, _events_rx) = mpsc::unbounded_channel();
        let (mut engine, _slot_rx, _job_rx) = Engine::new(
            db,
            dir.path().to_path_buf(),
            Vec::new(),
            events,
            None,
            None,
            vec![stdio("initial", "npx")],
        );
        assert_eq!(engine.extra_mcp_servers.len(), 1);
        engine.handle_command(EngineCmd::SetMcpServers {
            servers: vec![
                stdio("melody", "spoof"),
                stdio("broken", ""),
                stdio("files", "npx"),
            ],
        });
        let names: Vec<&str> = engine
            .extra_mcp_servers
            .iter()
            .map(|server| server.name.as_str())
            .collect();
        assert_eq!(names, vec!["files"]);
    }

    #[test]
    fn drain_questions_resolves_pending_requests() {
        let mut slot = Slot::new(SessionKey {
            session_id: "s1".to_string(),
            workspace: PathBuf::new(),
            agent_id: "fake".to_string(),
            acp_session_id: None,
            model: None,
            mode: None,
            effort: None,
        });
        slot.questions.push_back(QuestionPending {
            request_id: RpcId::Number(3),
            questions: Vec::new(),
        });
        let mut out = Vec::new();
        drain_questions(&mut slot, "s1", &mut out);
        assert_eq!(out.len(), 1);
        assert!(matches!(
            &out[0],
            EngineEvent::QuestionResolved { session_id, request_id }
                if session_id == "s1" && request_id == &RpcId::Number(3)
        ));
        assert!(slot.questions.is_empty());
    }

    /// 假 ACP Agent：收到 prompt 后发 `elicitation/create`（form 表单），
    /// 把客户端回来的 result 追加写到 `FAKE_QUESTION_ECHO`，再回 `end_turn`。
    const FAKE_QUESTION_AGENT: &str = r##"
import json, os, sys

sys.stdin.reconfigure(encoding="utf-8")
sys.stdout.reconfigure(encoding="utf-8")

echo_path = os.environ["FAKE_QUESTION_ECHO"]
session_id = "question-session"
seq = 0
pending = {}

def send(frame):
    sys.stdout.write(json.dumps(frame, ensure_ascii=False) + "\n")
    sys.stdout.flush()

def reply(rid, result):
    send({"jsonrpc": "2.0", "id": rid, "result": result})

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    try:
        frame = json.loads(raw)
    except Exception:
        continue
    method = frame.get("method")
    if not method:
        rid = frame.get("id")
        if rid in pending:
            prompt_id = pending.pop(rid)
            with open(echo_path, "a", encoding="utf-8") as fh:
                fh.write(json.dumps({"requestId": rid, "result": frame.get("result")}, ensure_ascii=False) + "\n")
            reply(prompt_id, {"stopReason": "end_turn", "usage": {"inputTokens": 11, "outputTokens": 22}})
        continue
    if method == "initialize":
        reply(frame.get("id"), {
            "protocolVersion": 1,
            "agentCapabilities": {"loadSession": True, "promptCapabilities": {"image": False, "audio": False, "embeddedContext": False}},
            "agentInfo": {"name": "question-agent", "version": "0.0.1"}
        })
    elif method == "session/new":
        reply(frame.get("id"), {
            "sessionId": session_id,
            "models": {"currentModelId": "fake-model", "availableModels": [{"modelId": "fake-model", "name": "Fake"}]},
            "modes": {"currentModeId": "default", "availableModes": [{"id": "default", "name": "Default"}]}
        })
    elif method == "session/load":
        session_id = frame.get("params", {}).get("sessionId", session_id)
        reply(frame.get("id"), {"sessionId": session_id})
    elif method == "session/prompt":
        seq += 1
        rid = 9000 + seq
        pending[rid] = frame.get("id")
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "先确认一下。"}}}})
        send({"jsonrpc": "2.0", "id": rid, "method": "elicitation/create", "params": {
            "mode": "form",
            "sessionId": session_id,
            "toolCallId": "tool-ask",
            "message": "部署前确认",
            "requestedSchema": {
                "type": "object",
                "required": ["q1"],
                "properties": {
                    "q1": {"type": "string", "title": "环境", "oneOf": [{"const": "staging", "title": "预发", "description": "预发环境"}, {"const": "prod", "title": "生产"}]},
                    "q2": {"type": "array", "title": "检查项", "items": {"anyOf": [{"const": "tests", "title": "测试"}, {"const": "lint", "title": "Lint"}]}},
                    "q3": {"type": "string", "title": "备注"}
                }
            }
        }})
"##;

    fn drive_events(
        engine: &mut crate::runtime::EngineHandle,
        deadline: Instant,
        mut done: impl FnMut(&[EngineEvent]) -> bool,
    ) -> Vec<EngineEvent> {
        let mut events = Vec::new();
        while Instant::now() < deadline {
            while let Some(event) = engine.poll() {
                events.push(event);
            }
            if done(&events) {
                return events;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("等待引擎事件超时，已收到 {} 条", events.len());
    }

    fn echo_results(path: &std::path::Path) -> Vec<serde_json::Value> {
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    #[test]
    fn engine_question_roundtrip_echoes_answers_and_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("agents.db");
        let config_dir = dir.path().join("config");
        let workspace_dir = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace_dir).unwrap();
        let echo_path = dir.path().join("echo.jsonl");
        let script_path = dir.path().join("fake_question_agent.py");
        std::fs::write(&script_path, FAKE_QUESTION_AGENT).unwrap();

        let db = Db::open(&db_path).unwrap();
        db.migrate().unwrap();
        let workspace = agents_db::Workspace::new("melody", workspace_dir.to_string_lossy());
        agents_db::WorkspaceRepo::new(db.clone())
            .insert(&workspace)
            .unwrap();
        let session = agents_db::Session::new(&workspace.id, "question", "提问测试");
        agents_db::SessionRepo::new(db.clone())
            .insert(&session)
            .unwrap();

        let python = if std::process::Command::new("python3")
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success())
        {
            "python3"
        } else {
            "python"
        };
        let preset = agents_acp::AgentPreset {
            id: "question".to_string(),
            name: "Question Agent".to_string(),
            description: "测试用提问 Agent".to_string(),
            command: python.to_string(),
            args: vec![script_path.to_string_lossy().to_string()],
            env: [
                (
                    "FAKE_QUESTION_ECHO".to_string(),
                    echo_path.to_string_lossy().to_string(),
                ),
                ("PYTHONUTF8".to_string(), "1".to_string()),
                ("PYTHONIOENCODING".to_string(), "utf-8".to_string()),
            ]
            .into_iter()
            .collect(),
            distribution: agents_acp::Distribution::binary(python),
            website: String::new(),
            docs_url: String::new(),
        };
        let mut engine = crate::runtime::EngineRuntime::start(
            crate::runtime::EngineConfig::new(db_path, config_dir).with_agents(vec![preset]),
        )
        .into_handle();
        let key = SessionKey {
            session_id: session.id.clone(),
            workspace: workspace_dir,
            agent_id: "question".to_string(),
            acp_session_id: None,
            model: None,
            mode: None,
            effort: None,
        };

        // 第 1 轮：三题（单选 / 多选 / 自由文本），全部回答后 Accept。
        let deadline = Instant::now() + Duration::from_secs(20);
        engine.send(EngineCmd::SendPrompt {
            session: key.clone(),
            text: "部署".to_string(),
        });
        let events = drive_events(&mut engine, deadline, |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::QuestionRequest { .. }))
        });
        let (request_id, title, message, questions, queue) = events
            .iter()
            .find_map(|event| match event {
                EngineEvent::QuestionRequest {
                    request_id,
                    title,
                    message,
                    questions,
                    queue,
                    ..
                } => Some((
                    request_id.clone(),
                    title.clone(),
                    message.clone(),
                    questions.clone(),
                    *queue,
                )),
                _ => None,
            })
            .unwrap();
        assert_eq!(title, "部署前确认");
        assert_eq!(message, "部署前确认");
        assert_eq!(queue, 1);
        assert_eq!(questions.len(), 3);
        assert_eq!(questions[0].title, "环境");
        assert_eq!(questions[0].options[0].value, "staging");
        assert_eq!(
            questions[0].options[0].description.as_deref(),
            Some("预发环境")
        );
        assert!(questions[1].multi_select);
        assert_eq!(questions[1].options.len(), 2);
        assert!(questions[2].options.is_empty() && questions[2].allows_text);
        assert!(events.iter().any(|event| matches!(
            event,
            EngineEvent::Status {
                status: SessionStatus::WaitingApproval,
                ..
            }
        )));

        engine.send(EngineCmd::RespondQuestion {
            session_id: session.id.clone(),
            request_id: request_id.clone(),
            action: QuestionAction::Accept,
            answers: vec![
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
            ],
        });
        let events = drive_events(&mut engine, deadline, |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::TurnFinished { .. }))
        });
        assert!(events.iter().any(|event| matches!(
            event,
            EngineEvent::QuestionResolved { request_id: id, .. } if id == &request_id
        )));
        let echoed = echo_results(&echo_path);
        assert_eq!(echoed.len(), 1, "Accept 应回写一次响应");
        assert_eq!(echoed[0]["requestId"], 9001);
        assert_eq!(echoed[0]["result"]["action"], "accept");
        assert_eq!(echoed[0]["result"]["content"]["q1"], "prod");
        assert_eq!(
            echoed[0]["result"]["content"]["q2"],
            serde_json::json!(["tests", "lint"])
        );
        assert_eq!(echoed[0]["result"]["content"]["q3"], "尽快");

        // 第 2 / 3 轮：Decline 与 Cancel 只回动作，不带 content。
        for (action, expected) in [
            (QuestionAction::Decline, "decline"),
            (QuestionAction::Cancel, "cancel"),
        ] {
            engine.send(EngineCmd::SendPrompt {
                session: key.clone(),
                text: format!("{expected} 轮"),
            });
            let events = drive_events(&mut engine, deadline, |events| {
                events
                    .iter()
                    .any(|event| matches!(event, EngineEvent::QuestionRequest { .. }))
            });
            let request_id = events
                .iter()
                .find_map(|event| match event {
                    EngineEvent::QuestionRequest { request_id, .. } => Some(request_id.clone()),
                    _ => None,
                })
                .unwrap();
            engine.send(EngineCmd::RespondQuestion {
                session_id: session.id.clone(),
                request_id,
                action,
                answers: Vec::new(),
            });
            drive_events(&mut engine, deadline, |events| {
                events
                    .iter()
                    .any(|event| matches!(event, EngineEvent::TurnFinished { .. }))
            });
            let echoed = echo_results(&echo_path);
            let last = echoed.last().unwrap();
            assert_eq!(last["result"]["action"], expected);
            assert!(last["result"].get("content").is_none());
        }
        assert_eq!(echo_results(&echo_path).len(), 3);

        // 第 4 轮：必答题未答却发 Accept：引擎兜底按 decline 回，不发非法 content。
        engine.send(EngineCmd::SendPrompt {
            session: key.clone(),
            text: "空答轮".to_string(),
        });
        let events = drive_events(&mut engine, deadline, |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::QuestionRequest { .. }))
        });
        let request_id = events
            .iter()
            .find_map(|event| match event {
                EngineEvent::QuestionRequest { request_id, .. } => Some(request_id.clone()),
                _ => None,
            })
            .unwrap();
        engine.send(EngineCmd::RespondQuestion {
            session_id: session.id.clone(),
            request_id,
            action: QuestionAction::Accept,
            answers: Vec::new(),
        });
        drive_events(&mut engine, deadline, |events| {
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::TurnFinished { .. }))
        });
        let echoed = echo_results(&echo_path);
        let last = echoed.last().unwrap();
        assert_eq!(last["result"]["action"], "decline");
    }
}
