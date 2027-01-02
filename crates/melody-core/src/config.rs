//! `AppConfig` 的默认值、加载与原子持久化。
//!
//! 写盘策略：先写 `config.json.tmp`，`fsync` 后 `rename` 覆盖 `config.json`，
//! 保证崩溃/断电不会留下半截配置。读取时如果 JSON 已损坏，则把损坏文件
//! 重命名为 `config.json.bak` 并回退到默认配置，同时记录 `tracing` 日志。

use std::{collections::BTreeMap, fs, io::ErrorKind, io::Write, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::{
    appearance::AppearanceSettings,
    layout::{clamp_sidebar_width, LayoutSettings},
    plugin::PluginsSettings,
    updater::UpdateChannel,
};

/// 当前配置结构版本。
pub const CONFIG_VERSION: u32 = 1;
/// 配置文件名。
pub const CONFIG_FILE_NAME: &str = "config.json";
/// 原子写盘使用的临时文件名。
pub const CONFIG_TMP_FILE_NAME: &str = "config.json.tmp";
/// 损坏配置的备份文件名。
pub const CONFIG_BACKUP_FILE_NAME: &str = "config.json.bak";

/// 通知设置（`notify-rust` + macOS `UNUserNotificationCenter`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationSettings {
    /// 是否允许发送系统通知（总开关）。
    pub enabled: bool,
    /// 任务/更新完成时是否提示。
    pub notify_on_complete: bool,
    /// 等待权限审批时是否提示。
    pub notify_on_permission: bool,
    /// 等待提问回答时是否提示。
    pub notify_on_question: bool,
    /// 会话或回合出错时是否提示。
    pub notify_on_error: bool,
    /// 子会话（委派）完成或出错时是否提示。
    pub notify_on_sub_sessions: bool,
    /// 是否允许插件发送系统通知。
    pub notify_on_plugins: bool,
    /// 静默模式：不播放提示音。
    pub silent: bool,
    /// 点击通知时是否唤起主窗口。
    pub activate_on_click: bool,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            notify_on_complete: true,
            notify_on_permission: true,
            notify_on_question: true,
            notify_on_error: true,
            notify_on_sub_sessions: false,
            notify_on_plugins: true,
            silent: false,
            activate_on_click: true,
        }
    }
}

/// 对话列默认宽度（「默认」档）：与新建对话页原固定宽度一致。
pub const CHAT_WIDTH_DEFAULT: f32 = 880.0;

/// 对话输入框的发送快捷键。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SendKey {
    /// `Enter` 发送，`Shift+Enter` 换行。
    #[default]
    Enter,
    /// `⌘Enter` / `Ctrl+Enter` 发送，`Enter` 换行。
    ModEnter,
}

impl SendKey {
    /// 全部可选项（顺序即设置页胶囊顺序）。
    pub const ALL: [Self; 2] = [Self::Enter, Self::ModEnter];

    /// 中文标签。
    pub fn title(self) -> &'static str {
        match self {
            Self::Enter => "Enter 发送",
            Self::ModEnter => "⌘Enter 发送",
        }
    }
}

/// 回合运行中按发送键的默认行为。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunningSendMode {
    /// 加入队列，等当前回合结束后自动发送。
    #[default]
    Queue,
    /// 立即插话发送（带附件 / 工作流时仍自动回退排队）。
    Steer,
}

impl RunningSendMode {
    /// 全部可选项（顺序即设置页胶囊顺序）。
    pub const ALL: [Self; 2] = [Self::Queue, Self::Steer];

    /// 中文标签。
    pub fn title(self) -> &'static str {
        match self {
            Self::Queue => "加入队列",
            Self::Steer => "立即插话",
        }
    }
}

/// 模型显示行的可排序片段（对齐 Kettu `model-line.ts`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelLinePart {
    Model,
    Effort,
    Source,
}

impl ModelLinePart {
    /// 默认顺序：模型 → 强度 → 来源。
    pub const ALL: [Self; 3] = [Self::Model, Self::Effort, Self::Source];

    /// 中文标签。
    pub fn label(self) -> &'static str {
        match self {
            Self::Model => "模型",
            Self::Effort => "强度",
            Self::Source => "来源",
        }
    }
}

fn default_model_line_order() -> Vec<ModelLinePart> {
    ModelLinePart::ALL.to_vec()
}

/// 对话中工具调用卡片的默认展开策略（对齐 Kettu `autoExpandTools`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolExpandMode {
    /// 默认全部折叠。
    #[default]
    None,
    /// 仅展开失败的工具调用卡片。
    Failed,
    /// 默认全部展开。
    All,
}

impl ToolExpandMode {
    /// 全部可选项（顺序即设置页分段控件顺序）。
    pub const ALL: [Self; 3] = [Self::None, Self::Failed, Self::All];

    /// 中文标签。
    pub fn title(self) -> &'static str {
        match self {
            Self::None => "无",
            Self::Failed => "失败项",
            Self::All => "全部",
        }
    }

    /// 按当前策略判断指定工具卡片是否应默认展开。
    pub fn should_expand(self, failed: bool) -> bool {
        match self {
            Self::None => false,
            Self::Failed => failed,
            Self::All => true,
        }
    }
}

/// 对话中内联卡片（`ui` / `ui chart` / `ui stats` / `ui points` 围栏块）的显示策略。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplyCardsMode {
    /// 自动将助手回复中的 `ui` 围栏块渲染为内联卡片。
    #[default]
    Auto,
    /// 仅在块首显式包含 `show` / `request` 标记或用户请求时渲染为卡片，否则保留源码块。
    OnRequest,
    /// 关闭内联卡片，按普通代码块展示。
    Off,
}

impl ReplyCardsMode {
    /// 全部可选项（顺序即设置页分段控件顺序）。
    pub const ALL: [Self; 3] = [Self::Auto, Self::OnRequest, Self::Off];

    /// 中文标签。
    pub fn title(self) -> &'static str {
        match self {
            Self::Auto => "自动",
            Self::OnRequest => "要求时",
            Self::Off => "关闭",
        }
    }
}

/// 思考翻译模型与会话标题命名约束的最大字符数。
pub const THINKING_TRANSLATION_MODEL_MAX_CHARS: usize = 128;
pub const SESSION_TITLE_CONSTRAINTS_MAX_CHARS: usize = 240;

/// 对话偏好（宽度档位、发送快捷键、折叠默认值、指示器、卡片、链接预览、轻量任务与看板联动）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChatSettings {
    /// 对话列是否占满主区。
    ///
    /// `false` = 默认档：[`CHAT_WIDTH_DEFAULT`] 像素居中；`true` = 全宽档。
    pub full_width: bool,
    /// 从历史恢复时思维链是否默认展开。
    pub thinking_expanded: bool,
    /// 工具卡片是否默认展开（旧版布尔字段，保留向后兼容；新代码优先读写 `tool_expand`）。
    pub tool_expanded: bool,
    /// 工具卡片默认展开策略（`无 / 失败项 / 全部`；`None` 时按 `tool_expanded` 回退）。
    #[serde(default)]
    pub tool_expand: Option<ToolExpandMode>,
    /// 发送快捷键（`Enter` 或 `⌘Enter`）。
    pub send_key: SendKey,
    /// 运行中再次按发送键的默认行为（排队 / 立即插话）。
    pub running_send: RunningSendMode,
    /// 回合结束后是否自动折叠思考与工具卡片（默认展开偏好开启时保留展开）。
    pub auto_collapse_after_turn: bool,
    /// 新建会话时是否默认展开看板。
    pub new_session_board: bool,
    /// 代码块是否自动换行（关闭时保持横向滚动）。
    pub code_block_wrap: bool,
    /// 超过 20 行的代码块是否默认展开。
    pub code_block_expand: bool,
    /// 打断输出后是否把上一条提示词回填到空输入框。
    pub restore_prompt_on_cancel: bool,
    /// 多题问答卡片中单选后是否自动跳到下一题。
    pub guided_questions: bool,
    /// 底栏是否显示上下文用量指示器。
    pub indicator_context: bool,
    /// 底栏是否显示模型配额指示器。
    pub indicator_quota: bool,
    /// 底栏是否显示缓存命中率指示器。
    pub indicator_cache: bool,
    /// 模型显示行是否包含模型名。
    pub model_line_show_model: bool,
    /// 模型显示行是否包含思考强度。
    pub model_line_show_effort: bool,
    /// 模型显示行是否包含来源/网关。
    pub model_line_show_source: bool,
    /// 来源写法：`false` = 最近一家；`true` = 写全（网关 · 上游）。
    pub model_line_full_source: bool,
    /// 模型显示行的字段顺序（默认 `[Model, Effort, Source]`，支持设置页拖动重排）。
    #[serde(default = "default_model_line_order")]
    pub model_line_order: Vec<ModelLinePart>,
    /// 回合结束后是否在空输入框提示下一条建议消息（按 `Tab` 填入）。
    pub prompt_suggestions: bool,
    /// 用于翻译思考摘要的模型 id（空串表示跟随轻量任务模型 / 环境变量）。
    pub thinking_translation_model: String,
    /// 非当前界面语言的思考完成后是否自动翻译。
    pub auto_translate_thoughts: bool,
    /// 打开大纲时是否对消息生成精简摘要。
    pub outline_summaries: bool,
    /// 对话内 `ui` 围栏卡片显示策略。
    pub reply_cards: ReplyCardsMode,
    /// 回复中的公开网页链接是否自动加载标题与摘要预览卡片。
    pub web_link_previews: bool,
    /// 是否为新会话自动生成标题。
    pub session_titles: bool,
    /// 会话标题命名约束（支持 `{{YYYY}}`、`{{MM}}`、`{{DD}}` 等日期占位符）。
    pub session_title_constraints: String,
    /// 中文界面下是否将上游推送的英文标题自动本地化（不覆盖手动重命名）。
    pub localize_upstream_titles: bool,
}

impl Default for ChatSettings {
    fn default() -> Self {
        Self {
            full_width: false,
            thinking_expanded: false,
            tool_expanded: false,
            tool_expand: None,
            send_key: SendKey::Enter,
            running_send: RunningSendMode::Queue,
            auto_collapse_after_turn: true,
            new_session_board: false,
            code_block_wrap: false,
            code_block_expand: false,
            restore_prompt_on_cancel: false,
            guided_questions: false,
            indicator_context: true,
            indicator_quota: true,
            indicator_cache: false,
            model_line_show_model: true,
            model_line_show_effort: true,
            model_line_show_source: true,
            model_line_full_source: false,
            model_line_order: default_model_line_order(),
            prompt_suggestions: true,
            thinking_translation_model: String::new(),
            auto_translate_thoughts: false,
            outline_summaries: true,
            reply_cards: ReplyCardsMode::Auto,
            web_link_previews: true,
            session_titles: true,
            session_title_constraints: String::new(),
            localize_upstream_titles: true,
        }
    }
}

impl ChatSettings {
    /// 当前生效的工具调用默认展开策略（兼容旧配置 `tool_expanded` 布尔值）。
    pub fn effective_tool_expand(&self) -> ToolExpandMode {
        self.tool_expand.unwrap_or(if self.tool_expanded {
            ToolExpandMode::All
        } else {
            ToolExpandMode::None
        })
    }

    /// 设置工具调用默认展开策略，并同步旧布尔字段。
    pub fn set_tool_expand(&mut self, mode: ToolExpandMode) {
        self.tool_expand = Some(mode);
        self.tool_expanded = mode == ToolExpandMode::All;
    }

    /// 裁剪超长文本字段并确保模型显示行至少保留一项。
    pub fn sanitize(&mut self) {
        self.thinking_translation_model = truncate_chars(
            self.thinking_translation_model.trim(),
            THINKING_TRANSLATION_MODEL_MAX_CHARS,
        );
        self.session_title_constraints = truncate_chars(
            self.session_title_constraints.trim(),
            SESSION_TITLE_CONSTRAINTS_MAX_CHARS,
        );
        if !self.model_line_show_model
            && !self.model_line_show_effort
            && !self.model_line_show_source
        {
            self.model_line_show_model = true;
        }
        let mut deduped = Vec::with_capacity(ModelLinePart::ALL.len());
        for part in self.model_line_order.drain(..) {
            if !deduped.contains(&part) {
                deduped.push(part);
            }
        }
        for part in ModelLinePart::ALL {
            if !deduped.contains(&part) {
                deduped.push(part);
            }
        }
        self.model_line_order = deduped;
    }
}

/// 一个用户添加的自定义 ACP Agent（设置页「Agent」）。
///
/// 只保留接入所需的最小字段；`distribution` / 官网这类预设高级字段留给
/// 内置注册表，自定义入口只需要「一条能拉起 ACP 的命令」。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomAgentConfig {
    /// 稳定 id（写进 `sessions.agent_id`，只允许小写字母/数字与 `._-`）。
    pub id: String,
    /// 展示名。
    pub name: String,
    /// 一句话描述。
    pub description: String,
    /// 可执行文件（命令名或绝对路径）。
    pub command: String,
    /// 启动参数。
    pub args: Vec<String>,
    /// 额外环境变量。
    pub env: BTreeMap<String, String>,
}

/// Agent 管理设置：禁用列表、自定义 Agent 与默认选择。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentSettings {
    /// 不在 Composer / 探测里出现的 Agent id。
    pub disabled: Vec<String>,
    /// 用户自定义 ACP Agent。
    pub custom: Vec<CustomAgentConfig>,
    /// 新建会话的默认 Agent（`None` = 上一次选择 / 自动探测）。
    pub default_agent: Option<String>,
}

impl AgentSettings {
    /// 修正空白与重复项；被禁用的默认 Agent 直接清空。
    pub fn sanitize(&mut self) {
        self.disabled.retain(|id| !id.trim().is_empty());
        self.disabled.sort();
        self.disabled.dedup();

        self.custom.retain_mut(|agent| {
            agent.id = agent.id.trim().to_string();
            agent.name = agent.name.trim().to_string();
            agent.description = agent.description.trim().to_string();
            agent.command = agent.command.trim().to_string();
            agent.args.retain(|arg| !arg.is_empty());
            agent
                .env
                .retain(|key, value| !key.trim().is_empty() && !value.is_empty());
            !agent.id.is_empty() && !agent.name.is_empty() && !agent.command.is_empty()
        });
        let mut seen = std::collections::BTreeSet::new();
        self.custom.retain(|agent| seen.insert(agent.id.clone()));

        self.default_agent = self
            .default_agent
            .take()
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty() && !self.disabled.contains(id));
    }
}

/// MCP Server 的传输方式（stdio / http / sse）。
///
/// 与 ACP `mcpServers` 的联合形态一致：stdio 走本地子进程，http / sse 走远程地址。
/// 反序列化对未知字面量宽容回退到 stdio，避免手改 `config.json` 写错一个词就
/// 让整份配置解析失败、被备份重置。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum McpServerTransport {
    /// 本地子进程。
    #[default]
    Stdio,
    /// 远程 Streamable HTTP。
    Http,
    /// 远程 SSE。
    Sse,
}

impl<'de> Deserialize<'de> for McpServerTransport {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Ok(Self::parse(&raw).unwrap_or_default())
    }
}

impl McpServerTransport {
    /// 配置 / 界面里的字面量。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::Http => "http",
            Self::Sse => "sse",
        }
    }

    /// 从字面量还原（不认识的一律 `None`）。
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "stdio" => Some(Self::Stdio),
            "http" | "streamable-http" | "streamable_http" => Some(Self::Http),
            "sse" => Some(Self::Sse),
            _ => None,
        }
    }

    /// 是否远程（http / sse）。
    pub fn is_remote(self) -> bool {
        !matches!(self, Self::Stdio)
    }
}

/// 用户配置的 MCP Server 数量上限。
pub const MAX_MCP_SERVERS: usize = 64;
/// MCP Server id 最大字符数。
pub const MCP_SERVER_ID_MAX_CHARS: usize = 64;
/// MCP Server 展示名最大字符数。
pub const MCP_SERVER_NAME_MAX_CHARS: usize = 80;
/// stdio 启动命令最大字符数。
pub const MCP_SERVER_COMMAND_MAX_CHARS: usize = 1024;
/// 远程地址最大字符数。
pub const MCP_SERVER_URL_MAX_CHARS: usize = 2048;
/// 单个参数最大字符数。
pub const MCP_SERVER_ARG_MAX_CHARS: usize = 1024;
/// stdio 参数数量上限。
pub const MCP_SERVER_MAX_ARGS: usize = 64;
/// stdio 环境变量数量上限。
pub const MCP_SERVER_MAX_ENV: usize = 64;

/// 一个用户添加的 MCP Server（设置页「MCP 服务器」）。
///
/// 字段对应 ACP `session/new` 的 `mcpServers` 条目：stdio 用 `command` / `args` /
/// `env`，http / sse 用 `url`。`enabled` 为 `false` 的条目保留在配置里但不注入会话。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpServerSettings {
    /// 稳定 id（配置内唯一，例如 `mcp-1`）。
    pub id: String,
    /// 展示名，同时作为 ACP 侧的 server 名称。
    pub name: String,
    /// 传输方式。
    pub transport: McpServerTransport,
    /// 启动命令（仅 stdio）。
    pub command: String,
    /// 命令参数（仅 stdio）。
    pub args: Vec<String>,
    /// 环境变量（仅 stdio）。
    pub env: BTreeMap<String, String>,
    /// 远程地址（仅 http / sse）。
    pub url: String,
    /// 是否注入新会话。
    pub enabled: bool,
}

impl Default for McpServerSettings {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            transport: McpServerTransport::Stdio,
            command: String::new(),
            args: Vec::new(),
            env: BTreeMap::new(),
            url: String::new(),
            enabled: true,
        }
    }
}

impl McpServerSettings {
    /// 校验必填字段；返回中文原因，调用方决定是提示用户还是丢弃条目。
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("MCP Server 名称不能为空".to_string());
        }
        match self.transport {
            McpServerTransport::Stdio => {
                if self.command.trim().is_empty() {
                    return Err(format!(
                        "MCP Server `{}` 是 stdio 但缺少 command",
                        self.name
                    ));
                }
            }
            McpServerTransport::Http | McpServerTransport::Sse => {
                let url = self.url.trim();
                if url.is_empty() {
                    return Err(format!(
                        "MCP Server `{}` 是 {} 但缺少 url",
                        self.name,
                        self.transport.as_str()
                    ));
                }
                let lower = url.to_ascii_lowercase();
                if !(lower.starts_with("http://") || lower.starts_with("https://")) {
                    return Err(format!(
                        "MCP Server `{}` 的 url 必须是 http(s) 地址：{url}",
                        self.name
                    ));
                }
            }
        }
        Ok(())
    }

    /// 修正空白 / 越界字段并清掉与当前传输方式无关的字段。
    ///
    /// 返回该条目是否仍然有效（id 非空且通过 [`Self::validate`]）；无效条目由
    /// [`sanitize_mcp_servers`] 丢弃。
    pub fn sanitize(&mut self) -> bool {
        self.id = truncate_chars(self.id.trim(), MCP_SERVER_ID_MAX_CHARS);
        self.name = truncate_chars(self.name.trim(), MCP_SERVER_NAME_MAX_CHARS);
        self.command = truncate_chars(self.command.trim(), MCP_SERVER_COMMAND_MAX_CHARS);
        self.url = truncate_chars(self.url.trim(), MCP_SERVER_URL_MAX_CHARS);
        self.args.retain_mut(|arg| {
            *arg = truncate_chars(arg.trim(), MCP_SERVER_ARG_MAX_CHARS);
            !arg.is_empty()
        });
        self.args.truncate(MCP_SERVER_MAX_ARGS);
        let env = std::mem::take(&mut self.env);
        self.env = env
            .into_iter()
            .filter_map(|(key, value)| {
                let key = key.trim().to_string();
                (!key.is_empty() && !value.trim().is_empty()).then_some((key, value))
            })
            .take(MCP_SERVER_MAX_ENV)
            .collect();
        if self.transport.is_remote() {
            self.command.clear();
            self.args.clear();
            self.env.clear();
        } else {
            self.url.clear();
        }
        !self.id.is_empty() && self.validate().is_ok()
    }
}

/// 清理 MCP Server 列表：丢弃无效条目、按 id 去重（保留第一条）并限制数量。
pub fn sanitize_mcp_servers(servers: &mut Vec<McpServerSettings>) {
    servers.retain_mut(McpServerSettings::sanitize);
    let mut seen = std::collections::BTreeSet::new();
    servers.retain(|server| seen.insert(server.id.clone()));
    servers.truncate(MAX_MCP_SERVERS);
}

/// 自动更新设置（`mock-updater` / `updater-velopack` 后端共用）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdaterSettings {
    /// 启动后是否自动检查更新。
    pub auto_check: bool,
    /// 更新通道标识（`stable` / `beta`）。
    pub channel: String,
}

impl Default for UpdaterSettings {
    fn default() -> Self {
        Self {
            auto_check: true,
            channel: UpdateChannel::Stable.id().to_string(),
        }
    }
}

impl UpdaterSettings {
    /// 通道枚举（无法识别时回退到稳定版）。
    pub fn channel_kind(&self) -> UpdateChannel {
        UpdateChannel::from_id(&self.channel).unwrap_or_default()
    }

    /// 写入通道枚举。
    pub fn set_channel_kind(&mut self, channel: UpdateChannel) {
        self.channel = channel.id().to_string();
    }
}

/// 托盘设置（`gpui-tray`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TraySettings {
    /// 是否显示系统托盘图标。
    pub enabled: bool,
    /// 关闭主窗口时是否最小化到系统托盘（而不是退出应用）。
    pub close_to_tray: bool,
}

impl Default for TraySettings {
    fn default() -> Self {
        Self {
            enabled: true,
            close_to_tray: true,
        }
    }
}

/// 工作台顶栏右侧可开关的快捷按钮（对齐 Kettu `header-tools.tsx` 与 `toolbarHidden` 模式）。
///
/// 「关闭窗格」和「显示侧边面板」属于状态联动按钮：分屏时才出现关闭窗格，
/// 右栏收起时才出现显示侧边面板（展开后移到右栏顶行最右侧），不在此枚举中隐藏。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkbenchHeaderTool {
    /// Swarm 多代理协作消息板按钮（会话存在 Swarm / 委派时条件显示）。
    Swarm,
    /// 看板快捷按钮（打开 / 切到右栏「看板」分页）。
    Board,
    /// 文件快捷按钮（打开 / 切到右栏「文件」分页）。
    Files,
    /// 侧聊快捷按钮（打开 / 切换独立 Side Chat 浮窗与历史菜单）。
    SideChat,
}

impl WorkbenchHeaderTool {
    /// 全部可开关的顶栏按钮（按顶栏展示顺序排列）。
    pub const ALL: [Self; 4] = [Self::Swarm, Self::Board, Self::Files, Self::SideChat];
}

/// 默认隐藏的顶栏右侧按钮：空列表（全部按 Kettu 规则默认开启，其中 Swarm 按会话条件展示）。
pub const DEFAULT_HEADER_TOOLS_HIDDEN: [WorkbenchHeaderTool; 0] = [];

fn default_header_tools_hidden() -> Vec<WorkbenchHeaderTool> {
    Vec::new()
}

/// 原生工作台的窗口形态设置（M1a）。
///
/// 工作区 / 会话实体本身只存 SQLite（`<config_root>/workbench/workbench.db`），
/// 这里只保存「下次启动时恢复到哪一屏、抽屉开着没有、多高」这类纯界面状态，
/// 避免同一份数据出现两个真源。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkbenchSettings {
    /// 上次选中的工作区 id（SQLite 主键）。
    pub active_workspace_id: Option<String>,
    /// 上次选中的会话 id（SQLite 主键）。
    pub active_session_id: Option<String>,
    /// 贴底终端抽屉是否展开。
    pub terminal_open: bool,
    /// 抽屉展开高度（逻辑像素），约束在
    /// [`WORKBENCH_TERMINAL_HEIGHT_MIN`]..=[`WORKBENCH_TERMINAL_HEIGHT_MAX`]。
    pub terminal_height: f32,
    /// 右侧上下文面板是否展开（M1b 起接线）。
    pub context_panel_open: bool,
    /// 右侧 Harness 管理面板是否展开。
    pub harness_panel_open: bool,
    /// 上下文面板宽度，约束在
    /// [`WORKBENCH_CONTEXT_WIDTH_MIN`]..=[`WORKBENCH_CONTEXT_WIDTH_MAX`]。
    pub context_panel_width: f32,
    /// Composer 里选中的 Agent 预设 id（`None` 表示跟随会话已记录的 Agent）。
    pub composer_agent_id: Option<String>,
    /// Composer 里选中的模型 id（`None` 表示跟随 Agent 默认）。
    pub composer_model: Option<String>,
    /// Composer 里选中的模式 id（`None` 表示跟随 Agent 默认）。
    pub composer_mode: Option<String>,
    /// Composer 里选中的思考强度 id（`None` 表示跟随 Agent 默认）。
    pub composer_effort: Option<String>,
    /// 工作台双栏分屏是否打开。
    pub split_open: bool,
    /// 分屏主窗格占比，约束在
    /// [`WORKBENCH_SPLIT_RATIO_MIN`]..=[`WORKBENCH_SPLIT_RATIO_MAX`]。
    pub split_ratio: f32,
    /// 工作台顶栏右侧已隐藏的可选按钮列表（缺省为空，显示看板与文件）。
    #[serde(default = "default_header_tools_hidden")]
    pub header_tools_hidden: Vec<WorkbenchHeaderTool>,
}

/// 终端抽屉高度下限。
pub const WORKBENCH_TERMINAL_HEIGHT_MIN: f32 = 120.0;
/// 终端抽屉高度上限。
pub const WORKBENCH_TERMINAL_HEIGHT_MAX: f32 = 640.0;
/// 终端抽屉默认高度。
pub const WORKBENCH_TERMINAL_HEIGHT_DEFAULT: f32 = 260.0;
/// 上下文面板宽度下限。
pub const WORKBENCH_CONTEXT_WIDTH_MIN: f32 = 240.0;
/// 上下文面板宽度上限。
pub const WORKBENCH_CONTEXT_WIDTH_MAX: f32 = 560.0;
/// 上下文面板默认宽度。
pub const WORKBENCH_CONTEXT_WIDTH_DEFAULT: f32 = 320.0;
/// 分屏主窗格最小占比。
pub const WORKBENCH_SPLIT_RATIO_MIN: f32 = 0.25;
/// 分屏主窗格最大占比。
pub const WORKBENCH_SPLIT_RATIO_MAX: f32 = 0.75;
/// 分屏默认比例：两栏各占一半。
pub const WORKBENCH_SPLIT_RATIO_DEFAULT: f32 = 0.5;

/// 把分屏比例夹到允许范围；非有限值回退到默认比例。
pub fn clamp_split_ratio(ratio: f32) -> f32 {
    if ratio.is_finite() {
        ratio.clamp(WORKBENCH_SPLIT_RATIO_MIN, WORKBENCH_SPLIT_RATIO_MAX)
    } else {
        WORKBENCH_SPLIT_RATIO_DEFAULT
    }
}

impl Default for WorkbenchSettings {
    fn default() -> Self {
        Self {
            active_workspace_id: None,
            active_session_id: None,
            terminal_open: false,
            terminal_height: WORKBENCH_TERMINAL_HEIGHT_DEFAULT,
            context_panel_open: false,
            harness_panel_open: false,
            context_panel_width: WORKBENCH_CONTEXT_WIDTH_DEFAULT,
            composer_agent_id: None,
            composer_model: None,
            composer_mode: None,
            composer_effort: None,
            split_open: false,
            split_ratio: WORKBENCH_SPLIT_RATIO_DEFAULT,
            header_tools_hidden: default_header_tools_hidden(),
        }
    }
}

impl WorkbenchSettings {
    /// 修正越界 / 非法的尺寸字段（NaN 也回退到默认值）。
    pub fn sanitize(&mut self) {
        self.terminal_height = clamp_size(
            self.terminal_height,
            WORKBENCH_TERMINAL_HEIGHT_MIN,
            WORKBENCH_TERMINAL_HEIGHT_MAX,
            WORKBENCH_TERMINAL_HEIGHT_DEFAULT,
        );
        self.context_panel_width = clamp_size(
            self.context_panel_width,
            WORKBENCH_CONTEXT_WIDTH_MIN,
            WORKBENCH_CONTEXT_WIDTH_MAX,
            WORKBENCH_CONTEXT_WIDTH_DEFAULT,
        );
        self.split_ratio = clamp_split_ratio(self.split_ratio);
        let mut deduped = Vec::with_capacity(self.header_tools_hidden.len());
        for tool in self.header_tools_hidden.drain(..) {
            if !deduped.contains(&tool) {
                deduped.push(tool);
            }
        }
        self.header_tools_hidden = deduped;
    }

    /// 顶栏右侧某个可选按钮当前是否显示。
    pub fn header_tool_visible(&self, tool: WorkbenchHeaderTool) -> bool {
        !self.header_tools_hidden.contains(&tool)
    }

    /// 设置顶栏右侧某个可选按钮的显隐状态。
    pub fn set_header_tool_visible(&mut self, tool: WorkbenchHeaderTool, visible: bool) {
        if visible {
            self.header_tools_hidden.retain(|item| *item != tool);
        } else if !self.header_tools_hidden.contains(&tool) {
            self.header_tools_hidden.push(tool);
        }
    }

    /// 重置顶栏右侧按钮显隐到默认集合（与 Kettu 一致）。
    pub fn reset_header_tools(&mut self) {
        self.header_tools_hidden = default_header_tools_hidden();
    }

    /// 当前顶栏右侧按钮显隐是否与默认集合一致（忽略顺序）。
    pub fn header_tools_is_default(&self) -> bool {
        WorkbenchHeaderTool::ALL.iter().all(|tool| {
            self.header_tool_visible(*tool) == !DEFAULT_HEADER_TOOLS_HIDDEN.contains(tool)
        })
    }

    /// 分屏开关与主窗格占比（已钳制）。
    pub fn split(&self) -> (bool, f32) {
        (self.split_open, clamp_split_ratio(self.split_ratio))
    }

    /// 记录分屏开关与比例（比例经 [`clamp_split_ratio`] 钳制）。
    pub fn set_split(&mut self, open: bool, ratio: f32) {
        self.split_open = open;
        self.split_ratio = clamp_split_ratio(ratio);
    }
}

/// 把尺寸字段钳制到给定区间；非有限值回退到默认值。
fn clamp_size(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

/// 新 Bot 的默认 Agent 预设。
///
/// 与 Composer 的兜底一致（`WorkbenchView::composer_agent_id` 在没有任何可用
/// Agent 时同样回退到它），因此即使本机还没装这个 Agent，配置也保持可读。
pub const DEFAULT_BOT_AGENT_PRESET: &str = "claude-code";

/// Bot 开场提示词最大字符数。
pub const BOT_STARTER_PROMPT_MAX_CHARS: usize = 20_000;
/// 侧栏 Bot 分组数量上限。
pub const MAX_BOT_GROUPS: usize = 100;
/// Bot 分组名称最大字符数。
pub const BOT_GROUP_NAME_MAX_CHARS: usize = 100;
/// Bot 分组 id 最大字符数。
pub const BOT_GROUP_ID_MAX_CHARS: usize = 128;

/// 侧栏里的一个 Bot 分组（Kettu `BotGroup`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BotGroup {
    /// 稳定 id（配置内唯一，例如 `group-1`）。
    pub id: String,
    /// 展示名。
    pub name: String,
    /// 是否折叠（组内 Bot 收起，标题仍可见）。
    pub collapsed: bool,
}

/// 内置侧栏导航项 id，顺序即默认展示顺序。
///
/// 使用稳定的字符串 id 落盘（而非索引或本地化文案），因此重排 / 增删内置项
/// 或切换语言都不会让旧配置错位。
pub const SIDEBAR_NAV_IDS: [&str; 6] = [
    "overview",
    "artifacts",
    "routines",
    "marketplace",
    "usage",
    "bot",
];

/// 默认的可见侧栏导航顺序：全部内置项按 [`SIDEBAR_NAV_IDS`] 排列。
pub fn default_sidebar_nav_order() -> Vec<String> {
    SIDEBAR_NAV_IDS.iter().map(|id| (*id).to_string()).collect()
}

/// Kettu 风格工作台侧栏的导航偏好。
///
/// 只存纯界面状态（钉住、折叠区块、更新卡关闭、用户展示名与 Bot 列表）；
/// 工作区 / 会话实体仍归 SQLite 工作台 store，不在这里复制一份。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarNavSettings {
    /// 钉住后折叠按钮不会把已展开的侧栏收起（需先取消钉住）；仍允许展开
    /// 已被折叠的侧栏，避免历史配置留下「钉住 + 折叠」时卡死。
    pub pinned: bool,
    /// 更新提示卡是否已关闭。
    pub update_card_dismissed: bool,
    /// 侧栏底栏显示的本地用户名。
    pub display_name: String,
    /// Bot 分组是否展开。
    pub bots_expanded: bool,
    /// 项目 / 会话分组是否展开。
    pub projects_expanded: bool,
    /// 侧栏里展示的 Bot 名称列表。
    pub bots: Vec<String>,
    /// Bot 名称 → 启动会话时使用的 Agent 预设 id。
    ///
    /// 旧版 `config.json` 没有这个字段：`serde(default)` 先给出空表，
    /// [`Self::sanitize`] 再按名称列表补齐默认预设，因此历史配置可以无损升级。
    #[serde(default)]
    pub bot_agent_presets: BTreeMap<String, String>,
    /// Bot 名称 → 开始会话时自动发送的开场提示词。
    ///
    /// 旧版 `config.json` 没有这个字段：`serde(default)` 先给出空表，
    /// 历史配置可以无损升级；空提示词不落盘。
    #[serde(default)]
    pub bot_starter_prompts: BTreeMap<String, String>,
    /// 侧栏 Bot 分组列表（顺序即展示顺序）。
    ///
    /// 旧版 `config.json` 没有该字段：默认空列表，未分组的 Bot 仍照常显示。
    #[serde(default)]
    pub bot_groups: Vec<BotGroup>,
    /// Bot 名称 → 所属分组 id；缺失表示未分组。
    ///
    /// 删除分组或删除 Bot 时对应条目会被清掉，未知 / 孤儿条目在
    /// [`Self::sanitize`] 中剔除。
    #[serde(default)]
    pub bot_group_members: BTreeMap<String, String>,
    /// 可见的内置导航项 id（按用户配置的展示顺序）。
    ///
    /// 旧版配置没有该字段时回落到默认顺序；未知 / 重复 id 在
    /// [`Self::sanitize`] 中剔除，缺失的已知 id 按默认顺序补齐。
    #[serde(default = "default_sidebar_nav_order")]
    pub nav_order: Vec<String>,
    /// 被隐藏的内置导航项 id；隐藏项优先于 `nav_order`（同 id 不渲染）。
    #[serde(default)]
    pub nav_hidden: Vec<String>,
    /// 侧栏顶栏是否显示后退与前进按钮（默认显示）。
    #[serde(default = "default_true")]
    pub toolbar_show_history: bool,
    /// 侧栏顶栏是否显示窗口置顶按钮（默认显示）。
    #[serde(default = "default_true")]
    pub toolbar_show_pin: bool,
    /// 侧栏顶栏右侧是否显示搜索按钮（默认显示）。
    #[serde(default = "default_true")]
    pub toolbar_show_search: bool,
    /// 侧栏顶栏右侧是否显示新建会话按钮（对齐 Kettu 默认隐藏）。
    #[serde(default)]
    pub toolbar_show_new_session: bool,
    /// 侧栏收起时，悬停展开按钮是否临时浮出显示侧边栏（对齐 Kettu `sidebarHover`）。
    #[serde(default = "default_true")]
    pub sidebar_hover: bool,
    /// 切换会话时是否自动展开所属工作区以跟随当前会话（对齐 Kettu `sidebarAutoFollow`）。
    #[serde(default = "default_true")]
    pub sidebar_auto_follow: bool,
    /// 空闲会话行尾是否显示最近活动时间（对齐 Kettu `sidebarActivityTime`）。
    #[serde(default = "default_true")]
    pub sidebar_activity_time: bool,
}

fn default_true() -> bool {
    true
}

impl Default for SidebarNavSettings {
    fn default() -> Self {
        Self {
            pinned: false,
            update_card_dismissed: false,
            display_name: "星音".to_string(),
            bots_expanded: true,
            projects_expanded: true,
            bots: Vec::new(),
            bot_agent_presets: BTreeMap::new(),
            bot_starter_prompts: BTreeMap::new(),
            bot_groups: Vec::new(),
            bot_group_members: BTreeMap::new(),
            nav_order: default_sidebar_nav_order(),
            nav_hidden: Vec::new(),
            toolbar_show_history: true,
            toolbar_show_pin: true,
            toolbar_show_search: true,
            toolbar_show_new_session: false,
            sidebar_hover: true,
            sidebar_auto_follow: true,
            sidebar_activity_time: true,
        }
    }
}

impl SidebarNavSettings {
    /// 侧栏顶栏工具条是否处于默认显示状态。
    pub fn toolbar_is_default(&self) -> bool {
        self.toolbar_show_history
            && self.toolbar_show_pin
            && self.toolbar_show_search
            && !self.toolbar_show_new_session
    }

    /// 恢复侧栏顶栏工具条默认显隐。
    pub fn reset_toolbar(&mut self) {
        self.toolbar_show_history = true;
        self.toolbar_show_pin = true;
        self.toolbar_show_search = true;
        self.toolbar_show_new_session = false;
    }
    /// 修正空白与重复项，保证展示名、Bot 列表与 Agent 预设始终可读。
    pub fn sanitize(&mut self) {
        self.display_name = self.display_name.trim().to_string();
        if self.display_name.is_empty() {
            self.display_name = "星音".to_string();
        }
        self.bots.retain_mut(|name| {
            *name = name.trim().to_string();
            !name.is_empty()
        });
        let mut seen = std::collections::BTreeSet::new();
        self.bots.retain(|name| seen.insert(name.clone()));
        self.sanitize_bot_presets();
        self.sanitize_bot_prompts();
        self.sanitize_bot_groups();
        self.sanitize_nav();
    }

    /// 清理导航顺序与隐藏集合：只保留已知内置 id、去重、隐藏项优先，
    /// 并把配置里缺失的已知 id 按默认顺序补到可见列表末尾。
    ///
    /// 因此旧配置（缺字段）会得到完整默认顺序，被隐藏的项也不会因为
    /// 「补齐缺失 id」重新出现。
    fn sanitize_nav(&mut self) {
        let mut hidden: Vec<String> = Vec::new();
        for id in std::mem::take(&mut self.nav_hidden) {
            if SIDEBAR_NAV_IDS.contains(&id.as_str()) && !hidden.iter().any(|item| item == &id) {
                hidden.push(id);
            }
        }
        let mut order: Vec<String> = Vec::new();
        for id in std::mem::take(&mut self.nav_order) {
            if SIDEBAR_NAV_IDS.contains(&id.as_str())
                && !hidden.iter().any(|item| item == &id)
                && !order.iter().any(|item| item == &id)
            {
                order.push(id);
            }
        }
        for id in SIDEBAR_NAV_IDS {
            if !hidden.iter().any(|item| item == id) && !order.iter().any(|item| item == id) {
                order.push(id.to_string());
            }
        }
        self.nav_order = order;
        self.nav_hidden = hidden;
    }

    /// 隐藏或显示一个内置导航项；未知 id 直接忽略。
    ///
    /// 重新显示时按默认顺序插回相对位置（使隐藏再显示尽量回到原位，
    /// 而不是一律沉到底部）；隐藏时同时从可见顺序移除。
    pub fn toggle_nav(&mut self, id: &str) {
        if !SIDEBAR_NAV_IDS.contains(&id) {
            return;
        }
        self.sanitize_nav();
        if self.nav_hidden.iter().any(|item| item == id) {
            self.nav_hidden.retain(|item| item != id);
            if !self.nav_order.iter().any(|item| item == id) {
                let rank = SIDEBAR_NAV_IDS
                    .iter()
                    .position(|item| *item == id)
                    .unwrap_or(usize::MAX);
                let insert_at = self
                    .nav_order
                    .iter()
                    .position(|item| {
                        SIDEBAR_NAV_IDS
                            .iter()
                            .position(|known| known == item)
                            .unwrap_or(usize::MAX)
                            > rank
                    })
                    .unwrap_or(self.nav_order.len());
                self.nav_order.insert(insert_at, id.to_string());
            }
        } else {
            self.nav_order.retain(|item| item != id);
            self.nav_hidden.push(id.to_string());
        }
    }

    /// 在可见顺序中把 `id` 移动 `delta` 个位置（上移为负、下移为正）。
    ///
    /// 未知 / 隐藏项或越界移动返回 `false` 且不修改配置。
    pub fn move_nav(&mut self, id: &str, delta: isize) -> bool {
        self.sanitize_nav();
        let Some(index) = self.nav_order.iter().position(|item| item == id) else {
            return false;
        };
        let target = index as isize + delta;
        if target < 0 || target >= self.nav_order.len() as isize {
            return false;
        }
        let target = target as usize;
        if target == index {
            return false;
        }
        self.nav_order.remove(index);
        self.nav_order.insert(target, id.to_string());
        true
    }

    /// 恢复默认可见顺序并清空隐藏集合。
    pub fn reset_nav(&mut self) {
        self.nav_order = default_sidebar_nav_order();
        self.nav_hidden.clear();
    }

    /// 当前配置里的真实 Bot 名称列表（按侧栏顺序）。
    pub fn bot_names(&self) -> &[String] {
        &self.bots
    }

    /// 配置里是否存在名为 `name` 的 Bot。
    pub fn has_bot(&self, name: &str) -> bool {
        self.bots.iter().any(|bot| bot == name)
    }

    /// 某个 Bot 的 Agent 预设；缺失（旧配置 / 刚新建）时回退到默认预设。
    pub fn bot_agent_preset(&self, name: &str) -> &str {
        self.bot_agent_presets
            .get(name)
            .map(String::as_str)
            .unwrap_or(DEFAULT_BOT_AGENT_PRESET)
    }

    /// 某个 Bot 的开场提示词；未设置时返回空串。
    pub fn bot_starter_prompt(&self, name: &str) -> &str {
        self.bot_starter_prompts
            .get(name)
            .map(String::as_str)
            .unwrap_or("")
    }

    /// 记录某个 Bot 的开场提示词；空白值表示清空。
    ///
    /// 不在名称列表里的 Bot 不会留下孤儿提示词；超长内容按字符截断。
    pub fn set_bot_starter_prompt(&mut self, name: &str, prompt: &str) {
        if !self.bots.iter().any(|bot| bot == name) {
            return;
        }
        let prompt = truncate_chars(prompt.trim(), BOT_STARTER_PROMPT_MAX_CHARS);
        if prompt.is_empty() {
            self.bot_starter_prompts.remove(name);
        } else {
            self.bot_starter_prompts.insert(name.to_string(), prompt);
        }
    }

    /// 记录某个 Bot 的 Agent 预设。
    ///
    /// 空白值按「跟随默认」处理；不在名称列表里的 Bot 不会留下孤儿预设。
    pub fn set_bot_agent_preset(&mut self, name: &str, preset: &str) {
        if !self.bots.iter().any(|bot| bot == name) {
            return;
        }
        let preset = preset.trim();
        let preset = if preset.is_empty() {
            DEFAULT_BOT_AGENT_PRESET
        } else {
            preset
        };
        self.bot_agent_presets
            .insert(name.to_string(), preset.to_string());
    }

    /// 新增一个 Bot：分配第一个未占用的序号，并写入默认 Agent 预设。
    ///
    /// 返回新 Bot 的名称（与侧栏展示一致）。
    pub fn add_bot(&mut self) -> String {
        // 「删掉 Bot 2 再新增」仍能得到 Bot 2，而不是因为 `len + 1` 撞名。
        let mut ordinal = 1usize;
        while self.bots.iter().any(|bot| bot == &format!("Bot {ordinal}")) {
            ordinal += 1;
        }
        let name = format!("Bot {ordinal}");
        self.bots.push(name.clone());
        self.bot_agent_presets
            .insert(name.clone(), DEFAULT_BOT_AGENT_PRESET.to_string());
        name
    }

    /// 删除一个 Bot 及其 Agent 预设、开场提示词与分组归属。
    pub fn remove_bot(&mut self, name: &str) {
        self.bots.retain(|bot| bot != name);
        self.bot_agent_presets.remove(name);
        self.bot_starter_prompts.remove(name);
        self.bot_group_members.remove(name);
    }

    /// 清理 Bot 分组与归属：裁剪 / 截断名称、丢弃空项与重复 id、限制数量，
    /// 并清掉指向未知 Bot 或不存在的分组的归属。
    fn sanitize_bot_groups(&mut self) {
        let mut cleaned = Vec::with_capacity(self.bot_groups.len().min(MAX_BOT_GROUPS));
        let mut seen = std::collections::BTreeSet::new();
        for mut group in std::mem::take(&mut self.bot_groups) {
            group.id = truncate_chars(group.id.trim(), BOT_GROUP_ID_MAX_CHARS);
            group.name = truncate_chars(group.name.trim(), BOT_GROUP_NAME_MAX_CHARS);
            if group.id.is_empty() || group.name.is_empty() || !seen.insert(group.id.clone()) {
                continue;
            }
            cleaned.push(group);
            if cleaned.len() >= MAX_BOT_GROUPS {
                break;
            }
        }
        self.bot_groups = cleaned;
        let bots = &self.bots;
        let groups = &self.bot_groups;
        let members = std::mem::take(&mut self.bot_group_members);
        let mut cleaned_members = BTreeMap::new();
        for (bot, group) in members {
            let bot = bot.trim().to_string();
            let group = group.trim().to_string();
            let valid = !bot.is_empty()
                && bots.iter().any(|item| item == &bot)
                && groups.iter().any(|item| item.id == group);
            if valid {
                cleaned_members.entry(bot).or_insert(group);
            }
        }
        self.bot_group_members = cleaned_members;
    }

    /// 按 id 查找 Bot 分组。
    pub fn bot_group(&self, id: &str) -> Option<&BotGroup> {
        self.bot_groups.iter().find(|group| group.id == id)
    }

    /// 某个 Bot 所属分组的 id；未分组返回 `None`。
    pub fn bot_group_of(&self, bot: &str) -> Option<&str> {
        self.bot_group_members.get(bot).map(String::as_str)
    }

    /// 新建一个 Bot 分组（名称裁剪 / 截断；空名或达到上限返回 `None`）。
    ///
    /// 返回新分组的稳定 id，默认展开。
    pub fn create_bot_group(&mut self, name: &str) -> Option<String> {
        let name = truncate_chars(name.trim(), BOT_GROUP_NAME_MAX_CHARS);
        if name.is_empty() || self.bot_groups.len() >= MAX_BOT_GROUPS {
            return None;
        }
        let mut ordinal = 1usize;
        let id = loop {
            let candidate = format!("group-{ordinal}");
            if !self.bot_groups.iter().any(|group| group.id == candidate) {
                break candidate;
            }
            ordinal += 1;
        };
        self.bot_groups.push(BotGroup {
            id: id.clone(),
            name,
            collapsed: false,
        });
        Some(id)
    }

    /// 重命名一个 Bot 分组；未知 id、空名或名称未变化返回 `false`。
    pub fn rename_bot_group(&mut self, id: &str, name: &str) -> bool {
        let name = truncate_chars(name.trim(), BOT_GROUP_NAME_MAX_CHARS);
        if name.is_empty() {
            return false;
        }
        let Some(group) = self.bot_groups.iter_mut().find(|group| group.id == id) else {
            return false;
        };
        if group.name == name {
            return false;
        }
        group.name = name;
        true
    }

    /// 删除一个 Bot 分组并清掉组内 Bot 的归属（Bot 本身保留为未分组）。
    pub fn delete_bot_group(&mut self, id: &str) -> bool {
        let before = self.bot_groups.len();
        self.bot_groups.retain(|group| group.id != id);
        if self.bot_groups.len() == before {
            return false;
        }
        self.bot_group_members.retain(|_, group| group != id);
        true
    }

    /// 设置某个 Bot 分组的折叠状态；未知 id 返回 `false`。
    pub fn set_bot_group_collapsed(&mut self, id: &str, collapsed: bool) -> bool {
        let Some(group) = self.bot_groups.iter_mut().find(|group| group.id == id) else {
            return false;
        };
        if group.collapsed == collapsed {
            return false;
        }
        group.collapsed = collapsed;
        true
    }

    /// 翻转某个 Bot 分组的折叠状态；未知 id 返回 `false`。
    pub fn toggle_bot_group_collapsed(&mut self, id: &str) -> bool {
        let Some(group) = self.bot_groups.iter_mut().find(|group| group.id == id) else {
            return false;
        };
        group.collapsed = !group.collapsed;
        true
    }

    /// 把某个 Bot 移入分组（`None` 表示移出分组）。
    ///
    /// 未知 Bot / 未知分组或归属未变化时返回 `false`。
    pub fn move_bot_to_group(&mut self, bot: &str, group: Option<&str>) -> bool {
        if !self.bots.iter().any(|item| item == bot) {
            return false;
        }
        match group {
            Some(group_id) => {
                if !self.bot_groups.iter().any(|item| item.id == group_id) {
                    return false;
                }
                if self.bot_group_of(bot) == Some(group_id) {
                    return false;
                }
                self.bot_group_members
                    .insert(bot.to_string(), group_id.to_string());
                true
            }
            None => self.bot_group_members.remove(bot).is_some(),
        }
    }

    /// 清空全部分组与归属（Bot 列表保持不变）。
    pub fn reset_bot_groups(&mut self) {
        self.bot_groups.clear();
        self.bot_group_members.clear();
    }

    /// 预设表与名称列表双向对齐：空白项丢弃、孤儿项清掉、缺省项补默认预设。
    fn sanitize_bot_presets(&mut self) {
        let mut presets = BTreeMap::new();
        for (name, preset) in std::mem::take(&mut self.bot_agent_presets) {
            let name = name.trim().to_string();
            let preset = preset.trim().to_string();
            if !name.is_empty() && !preset.is_empty() {
                presets.insert(name, preset);
            }
        }
        presets.retain(|name, _| self.bots.iter().any(|bot| bot == name));
        for name in &self.bots {
            presets
                .entry(name.clone())
                .or_insert_with(|| DEFAULT_BOT_AGENT_PRESET.to_string());
        }
        self.bot_agent_presets = presets;
    }

    /// 开场提示词表与名称列表对齐：空白项丢弃、孤儿项清掉、超长截断。
    fn sanitize_bot_prompts(&mut self) {
        let mut prompts = BTreeMap::new();
        for (name, prompt) in std::mem::take(&mut self.bot_starter_prompts) {
            let name = name.trim().to_string();
            let prompt = truncate_chars(prompt.trim(), BOT_STARTER_PROMPT_MAX_CHARS);
            if !name.is_empty() && !prompt.is_empty() {
                prompts.insert(name, prompt);
            }
        }
        prompts.retain(|name, _| self.bots.iter().any(|bot| bot == name));
        self.bot_starter_prompts = prompts;
    }
}

/// 本机月度 token 预算的下限（`0` 与负数一律视为未设置）。
pub const MONTHLY_TOKEN_BUDGET_MIN: i64 = 1;
/// 本机月度 token 预算的上限（1 万亿 token）：防止脏数据把百分比算成 0 或溢出。
pub const MONTHLY_TOKEN_BUDGET_MAX: i64 = 1_000_000_000_000;

/// 用量页的本机偏好（目前只有可选的月度 token 预算）。
///
/// 预算只用于用量页的进度环，按 `token_usage` 表的 UTC 自然月合计与本机时间
/// 比较；它只读本地数据，不会拦截任何请求，也不代表任何厂商的配额。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UsageSettings {
    /// 本机月度 token 预算；`None` 表示未设置。
    pub monthly_token_budget: Option<i64>,
}

impl UsageSettings {
    /// 修正越界值：非正数视为未设置，超出上限按上限钳制。
    pub fn sanitize(&mut self) {
        self.monthly_token_budget = self
            .monthly_token_budget
            .filter(|budget| *budget >= MONTHLY_TOKEN_BUDGET_MIN)
            .map(|budget| budget.min(MONTHLY_TOKEN_BUDGET_MAX));
    }

    /// 生效的本机月度 token 预算（未设置 / 非正数均为 `None`）。
    pub fn monthly_budget(&self) -> Option<i64> {
        self.monthly_token_budget
            .filter(|budget| *budget >= MONTHLY_TOKEN_BUDGET_MIN)
            .map(|budget| budget.min(MONTHLY_TOKEN_BUDGET_MAX))
    }

    /// 设置或清除月度预算；非正数按清除处理。
    pub fn set_monthly_budget(&mut self, budget: Option<i64>) {
        self.monthly_token_budget = budget;
        self.sanitize();
    }
}

/// 工作流名称最大字符数。
pub const WORKFLOW_NAME_MAX_CHARS: usize = 80;
/// 工作流描述最大字符数。
pub const WORKFLOW_DESCRIPTION_MAX_CHARS: usize = 2_000;
/// 单个步骤名称最大字符数。
pub const WORKFLOW_STEP_NAME_MAX_CHARS: usize = 80;
/// 单个步骤提示词最大字符数。
pub const WORKFLOW_STEP_PROMPT_MAX_CHARS: usize = 20_000;
/// 单个步骤并行组名最大字符数。
pub const WORKFLOW_STEP_PARALLEL_GROUP_MAX_CHARS: usize = 40;
/// 一个工作流最多包含的步骤数。
pub const MAX_WORKFLOW_STEPS: usize = 30;
/// 配置里最多保存的工作流定义数。
pub const MAX_WORKFLOW_DEFINITIONS: usize = 50;

/// 工作流里的一个步骤：提示词 + 可选 Agent 预设 + 可选人工确认闸门。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkflowStepConfig {
    /// 工作流内唯一 id。
    pub id: String,
    /// 步骤展示名。
    pub name: String,
    /// 发给 Agent 的提示词。
    pub prompt: String,
    /// 可选 Agent 预设 id；`None` 表示跟随 Composer 当前选择。
    pub agent_preset: Option<String>,
    /// 该步回合结束后是否暂停，等用户确认再继续下一步。
    pub approval_gate: bool,
    /// 可选并行组名；连续且同名的非空组步骤并发执行，`None` 表示按顺序执行。
    #[serde(default)]
    pub parallel_group: Option<String>,
}

/// 一条持久化的工作流定义。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkflowDefinition {
    /// 稳定 id。
    pub id: String,
    /// 展示名。
    pub name: String,
    /// 一句话说明。
    pub description: String,
    /// 按执行顺序排列的步骤。
    pub steps: Vec<WorkflowStepConfig>,
}

impl WorkflowDefinition {
    /// 步骤数。
    pub fn step_count(&self) -> usize {
        self.steps.len()
    }

    /// 有效人工确认次数：同一个连续并行组只共用一次确认，顺序步骤各算一次。
    pub fn approval_gate_count(&self) -> usize {
        effective_approval_gate_count(&self.steps)
    }
}

fn parallel_group_name(step: &WorkflowStepConfig) -> Option<&str> {
    step.parallel_group
        .as_deref()
        .map(str::trim)
        .filter(|group| !group.is_empty())
}

/// 有效人工确认次数：连续同组的并行步骤在整组结束后共用一次确认，
/// 顺序步骤仍按步计数。
pub fn effective_approval_gate_count(steps: &[WorkflowStepConfig]) -> usize {
    let mut count = 0;
    let mut index = 0;
    while index < steps.len() {
        if let Some(group) = parallel_group_name(&steps[index]) {
            let mut end = index + 1;
            while end < steps.len() && parallel_group_name(&steps[end]) == Some(group) {
                end += 1;
            }
            if end - index >= 2 {
                if steps[index..end].iter().any(|step| step.approval_gate) {
                    count += 1;
                }
                index = end;
                continue;
            }
        }
        if steps[index].approval_gate {
            count += 1;
        }
        index += 1;
    }
    count
}

/// 同一个连续并行组里只保留最后一个 `approval_gate`（与运行期闸门位置一致），
/// 避免多个闸门被折叠成一次确认时配置与统计各说各话。
fn normalize_parallel_group_gates(steps: &mut [WorkflowStepConfig]) {
    let mut index = 0;
    while index < steps.len() {
        let Some(group) = parallel_group_name(&steps[index]).map(str::to_string) else {
            index += 1;
            continue;
        };
        let mut end = index + 1;
        while end < steps.len() && parallel_group_name(&steps[end]) == Some(group.as_str()) {
            end += 1;
        }
        if end - index >= 2 {
            if let Some(keep) = (index..end).rev().find(|&step| steps[step].approval_gate) {
                for (step_index, step) in steps.iter_mut().enumerate().take(end).skip(index) {
                    if step_index != keep {
                        step.approval_gate = false;
                    }
                }
            }
            index = end;
        } else {
            index += 1;
        }
    }
}

/// 内置工作流模板：首次启动或配置缺失时自动补齐。
pub fn builtin_workflows() -> Vec<WorkflowDefinition> {
    vec![
        WorkflowDefinition {
            id: "builtin-plan-build-review".to_string(),
            name: "方案 → 实现 → 审查".to_string(),
            description: "先拆解需求并确认方案，再实现改动，最后审查与验证。".to_string(),
            steps: vec![
                WorkflowStepConfig {
                    id: "plan".to_string(),
                    name: "需求拆解".to_string(),
                    prompt: "阅读当前项目，把需求拆解成可执行的任务清单，列出涉及的文件、改动点与风险。先不要修改代码。".to_string(),
                    agent_preset: None,
                    approval_gate: true,
                    parallel_group: None,
                },
                WorkflowStepConfig {
                    id: "implement".to_string(),
                    name: "实现改动".to_string(),
                    prompt: "按上一步的任务清单实现改动，保持现有代码风格与结构，完成后说明修改了哪些文件。".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: None,
                },
                WorkflowStepConfig {
                    id: "review".to_string(),
                    name: "审查验证".to_string(),
                    prompt: "审查刚才的改动，检查边界条件与潜在回归，运行相关测试并汇报结果。".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: None,
                },
            ],
        },
        WorkflowDefinition {
            id: "builtin-bugfix".to_string(),
            name: "缺陷定位与修复".to_string(),
            description: "复现并定位问题，修复后等待确认再验证。".to_string(),
            steps: vec![
                WorkflowStepConfig {
                    id: "reproduce".to_string(),
                    name: "复现定位".to_string(),
                    prompt: "复现问题并定位根因，说明触发条件与相关代码位置。先不要修改代码。".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: None,
                },
                WorkflowStepConfig {
                    id: "fix".to_string(),
                    name: "修复并验证".to_string(),
                    prompt: "根据定位结果修复缺陷，补充或更新测试，并运行相关测试确认通过。".to_string(),
                    agent_preset: None,
                    approval_gate: true,
                    parallel_group: None,
                },
            ],
        },
        WorkflowDefinition {
            id: "builtin-docs-sync".to_string(),
            name: "文档同步".to_string(),
            description: "盘点实现与文档的差异，确认后更新文档。".to_string(),
            steps: vec![
                WorkflowStepConfig {
                    id: "audit".to_string(),
                    name: "盘点差异".to_string(),
                    prompt: "对照当前实现盘点文档中过时或缺失的内容，列出需要更新的位置与建议。先不要修改文件。".to_string(),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: None,
                },
                WorkflowStepConfig {
                    id: "update".to_string(),
                    name: "更新文档".to_string(),
                    prompt: "按盘点结果更新相关文档，保持原有语气与格式，完成后列出修改的文件。".to_string(),
                    agent_preset: None,
                    approval_gate: true,
                    parallel_group: None,
                },
            ],
        },
    ]
}

/// 工作流设置：持久化的定义列表与上次选中的工作流。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkflowSettings {
    /// 用户可编辑的工作流定义（内置模板会自动补齐）。
    pub definitions: Vec<WorkflowDefinition>,
    /// 上次选中的工作流 id。
    pub selected_id: Option<String>,
}

impl Default for WorkflowSettings {
    fn default() -> Self {
        let definitions = builtin_workflows();
        let selected_id = definitions.first().map(|definition| definition.id.clone());
        Self {
            definitions,
            selected_id,
        }
    }
}

impl WorkflowSettings {
    /// 按 id 查找工作流定义。
    pub fn definition(&self, id: &str) -> Option<&WorkflowDefinition> {
        self.definitions
            .iter()
            .find(|definition| definition.id == id)
    }

    /// 当前选中的工作流；选中项失效时回退到第一条。
    pub fn selected(&self) -> Option<&WorkflowDefinition> {
        self.selected_id
            .as_deref()
            .and_then(|id| self.definition(id))
            .or_else(|| self.definitions.first())
    }

    /// 选中一条存在的工作流；真的变化时返回 `true`。
    pub fn select(&mut self, id: &str) -> bool {
        if !self
            .definitions
            .iter()
            .any(|definition| definition.id == id)
        {
            return false;
        }
        if self.selected_id.as_deref() == Some(id) {
            return false;
        }
        self.selected_id = Some(id.to_string());
        true
    }

    /// 新增或覆盖一条工作流定义（按 id 匹配），随后重新 sanitize。
    pub fn upsert(&mut self, definition: WorkflowDefinition) {
        if let Some(existing) = self
            .definitions
            .iter_mut()
            .find(|item| item.id == definition.id)
        {
            *existing = definition;
        } else {
            self.definitions.push(definition);
        }
        self.sanitize();
    }

    /// 把一条内置模板恢复为出厂内容；非内置 id 返回 `false`。
    ///
    /// 返回值表示内容是否真的发生变化（已被改过或缺失时为 `true`）。
    pub fn restore_builtin(&mut self, id: &str) -> bool {
        let Some(template) = builtin_workflows()
            .into_iter()
            .find(|definition| definition.id == id)
        else {
            return false;
        };
        let changed = self.definition(id) != Some(&template);
        if let Some(existing) = self
            .definitions
            .iter_mut()
            .find(|definition| definition.id == id)
        {
            *existing = template;
        } else {
            self.definitions.push(template);
        }
        self.sanitize();
        changed
    }

    /// 删除一条自定义工作流；内置模板不可删除。
    pub fn remove(&mut self, id: &str) -> bool {
        if is_builtin_workflow(id) {
            return false;
        }
        let before = self.definitions.len();
        self.definitions.retain(|definition| definition.id != id);
        let removed = self.definitions.len() != before;
        if removed {
            self.sanitize();
        }
        removed
    }

    /// 修正空白、重复项与越界长度，并补齐缺失的内置模板。
    pub fn sanitize(&mut self) {
        let mut cleaned: Vec<WorkflowDefinition> = Vec::new();
        let mut seen_ids = std::collections::BTreeSet::new();
        for definition in std::mem::take(&mut self.definitions) {
            let mut definition = definition;
            definition.id = definition.id.trim().to_string();
            definition.name = truncate_chars(definition.name.trim(), WORKFLOW_NAME_MAX_CHARS);
            definition.description = truncate_chars(
                definition.description.trim(),
                WORKFLOW_DESCRIPTION_MAX_CHARS,
            );
            if definition.id.is_empty() || definition.name.is_empty() {
                continue;
            }
            if !seen_ids.insert(definition.id.clone()) {
                continue;
            }
            let mut seen_steps = std::collections::BTreeSet::new();
            let mut steps = Vec::new();
            for (index, step) in definition.steps.into_iter().enumerate() {
                let mut step = step;
                step.id = step.id.trim().to_string();
                if step.id.is_empty() {
                    step.id = format!("step-{}", index + 1);
                }
                if !seen_steps.insert(step.id.clone()) {
                    let mut suffix = 2usize;
                    while !seen_steps.insert(format!("{}-{suffix}", step.id)) {
                        suffix += 1;
                    }
                    step.id = format!("{}-{suffix}", step.id);
                }
                step.name = truncate_chars(step.name.trim(), WORKFLOW_STEP_NAME_MAX_CHARS);
                if step.name.is_empty() {
                    step.name = format!("步骤 {}", index + 1);
                }
                step.prompt = truncate_chars(step.prompt.trim(), WORKFLOW_STEP_PROMPT_MAX_CHARS);
                if step.prompt.is_empty() {
                    continue;
                }
                step.agent_preset = step
                    .agent_preset
                    .take()
                    .map(|preset| preset.trim().to_string())
                    .filter(|preset| !preset.is_empty());
                step.parallel_group = step
                    .parallel_group
                    .take()
                    .map(|group| {
                        truncate_chars(group.trim(), WORKFLOW_STEP_PARALLEL_GROUP_MAX_CHARS)
                    })
                    .filter(|group| !group.is_empty());
                steps.push(step);
                if steps.len() >= MAX_WORKFLOW_STEPS {
                    break;
                }
            }
            if steps.is_empty() {
                continue;
            }
            normalize_parallel_group_gates(&mut steps);
            definition.steps = steps;
            cleaned.push(definition);
            if cleaned.len() >= MAX_WORKFLOW_DEFINITIONS {
                break;
            }
        }
        for builtin in builtin_workflows() {
            if cleaned.len() >= MAX_WORKFLOW_DEFINITIONS {
                break;
            }
            if !cleaned.iter().any(|definition| definition.id == builtin.id) {
                cleaned.push(builtin);
            }
        }
        self.definitions = cleaned;
        let selected_valid = self.selected_id.as_deref().is_some_and(|id| {
            self.definitions
                .iter()
                .any(|definition| definition.id == id)
        });
        if !selected_valid {
            self.selected_id = self
                .definitions
                .first()
                .map(|definition| definition.id.clone());
        }
    }
}

/// 是否是内置工作流模板 id。
pub fn is_builtin_workflow(id: &str) -> bool {
    builtin_workflows()
        .iter()
        .any(|definition| definition.id == id)
}

/// 按字符数截断，避免切到多字节字符中间。
fn truncate_chars(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    value.chars().take(max_chars).collect()
}

/// 命令面板最近使用命令的数量上限。
pub const COMMAND_PALETTE_RECENT_MAX: usize = 8;
/// 命令面板最近使用命令 id 的最大字符数。
pub const COMMAND_PALETTE_RECENT_ID_MAX_CHARS: usize = 128;

/// 命令面板设置：最近使用过的命令 id（最新在前，有上限）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CommandPaletteSettings {
    /// 最近使用过的命令 id，最新在前；最多 [`COMMAND_PALETTE_RECENT_MAX`] 条。
    pub recent_command_ids: Vec<String>,
}

impl CommandPaletteSettings {
    /// 修正空白 / 重复 / 超长 / 超限项：保留最靠前的条目。
    pub fn sanitize(&mut self) {
        let mut seen = std::collections::BTreeSet::new();
        let mut cleaned = Vec::with_capacity(
            self.recent_command_ids
                .len()
                .min(COMMAND_PALETTE_RECENT_MAX),
        );
        for id in std::mem::take(&mut self.recent_command_ids) {
            let trimmed = id.trim();
            if trimmed.is_empty()
                || trimmed.chars().count() > COMMAND_PALETTE_RECENT_ID_MAX_CHARS
                || !seen.insert(trimmed.to_string())
            {
                continue;
            }
            cleaned.push(trimmed.to_string());
            if cleaned.len() >= COMMAND_PALETTE_RECENT_MAX {
                break;
            }
        }
        self.recent_command_ids = cleaned;
    }

    /// 记录一条刚执行的命令：去重后放到最前，超过上限截掉最旧的。
    ///
    /// 返回列表是否真的发生变化（已经在最前且合法时返回 `false`）。
    pub fn record_recent(&mut self, command_id: &str) -> bool {
        let trimmed = command_id.trim();
        if trimmed.is_empty() || trimmed.chars().count() > COMMAND_PALETTE_RECENT_ID_MAX_CHARS {
            return false;
        }
        let before = self.recent_command_ids.clone();
        self.recent_command_ids.retain(|id| id != trimmed);
        self.recent_command_ids.insert(0, trimmed.to_string());
        self.sanitize();
        self.recent_command_ids != before
    }

    /// 最近使用列表（最新在前）。
    pub fn recent(&self) -> &[String] {
        &self.recent_command_ids
    }
}

/// 首次运行引导（onboarding）状态。
///
/// 三种取值语义：
///
/// - `Some(false)`：全新安装（[`OnboardingSettings::default`]），首次启动展示引导；
/// - `Some(true)`：用户已经完成或跳过引导；
/// - `None`：旧版 `config.json` 里没有这个字段（或手写成 `null`）。此时按
///   **已完成** 处理（[`Self::is_completed`]），避免老用户升级后被首次引导
///   拦住；加载后的 [`Self::sanitize`] 会把它归一成 `Some(true)`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnboardingSettings {
    /// 开始使用引导是否已经结束（完成或跳过）。
    #[serde(default = "legacy_onboarding_completed")]
    pub completed: Option<bool>,
}

/// 旧配置缺少 `onboarding.completed` 时返回 `None`，由 [`OnboardingSettings`]
/// 按「已完成」对待；全新配置走 `Default`（`Some(false)`）。
fn legacy_onboarding_completed() -> Option<bool> {
    None
}

impl Default for OnboardingSettings {
    fn default() -> Self {
        Self {
            completed: Some(false),
        }
    }
}

impl OnboardingSettings {
    /// 是否已完成（或跳过）引导；`None`（旧配置）视为已完成。
    pub fn is_completed(&self) -> bool {
        self.completed.unwrap_or(true)
    }

    /// 是否应该展示引导（只有明确写着 `false` 时才展示）。
    pub fn should_show(&self) -> bool {
        !self.is_completed()
    }

    /// 标记引导已完成（「完成」动作）。
    pub fn mark_completed(&mut self) {
        self.completed = Some(true);
    }

    /// 标记引导已跳过；跳过同样写完成标记，之后不再自动弹出。
    pub fn mark_skipped(&mut self) {
        self.completed = Some(true);
    }

    /// 重新打开引导（调试 / 将来「重新查看引导」入口用）。
    pub fn reset(&mut self) {
        self.completed = Some(false);
    }

    /// 把旧配置遗留的 `None` 归一为显式 `Some(true)`（已完成），
    /// 全新安装的 `Some(false)` 与已完成的 `Some(true)` 保持不变。
    pub fn sanitize(&mut self) {
        if self.completed.is_none() {
            self.completed = Some(true);
        }
    }
}

/// 旧版 `config.json` 缺少整个 `onboarding` 字段时按「已完成」处理，
/// 而不是取 `AppConfig::default()` 里的全新安装状态。
fn legacy_onboarding_settings() -> OnboardingSettings {
    OnboardingSettings { completed: None }
}

/// 应用全部配置的聚合根。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// 配置结构版本。
    pub version: u32,
    /// 外观设置。
    pub appearance: AppearanceSettings,
    /// 布局设置。
    pub layout: LayoutSettings,
    /// 通知设置。
    pub notifications: NotificationSettings,
    /// 对话偏好（宽度 / 默认展开）。
    #[serde(default)]
    pub chat: ChatSettings,
    /// Agent 管理（禁用列表 / 自定义 Agent / 默认选择）。
    #[serde(default)]
    pub agents: AgentSettings,
    /// 自动更新设置。
    pub updater: UpdaterSettings,
    /// 托盘设置。
    pub tray: TraySettings,
    /// 插件系统设置（启用/禁用、用户授权目录）。
    ///
    /// `#[serde(default)]` 保证旧版 `config.json` 没有该字段时也能正常载入。
    #[serde(default)]
    pub plugins: PluginsSettings,
    /// 原生工作台的界面形态（选中项 / 终端抽屉 / 上下文面板）。
    #[serde(default)]
    pub workbench: WorkbenchSettings,
    /// Kettu 风格工作台侧栏的导航偏好（钉住 / 折叠 / 更新卡 / Bot 列表）。
    #[serde(default)]
    pub sidebar_nav: SidebarNavSettings,
    /// 不通过 MCP 暴露给 Agent 的插件 id；空表示已启用插件全部自动暴露。
    #[serde(default)]
    pub mcp_disabled_plugins: Vec<String>,
    /// 用户配置的 MCP Server（stdio / http / sse）；启用的条目会注入 ACP 会话。
    #[serde(default)]
    pub mcp_servers: Vec<McpServerSettings>,
    /// 工作流定义与上次选中项（内置模板 + 用户可编辑步骤）。
    #[serde(default)]
    pub workflows: WorkflowSettings,
    /// 用量页的本机偏好（可选的月度 token 预算）。
    #[serde(default)]
    pub usage: UsageSettings,
    /// 系统级偏好（开机自启、防休眠、全局热键与 Computer Use 预备开关）。
    #[serde(default)]
    pub system: crate::system::SystemSettings,
    /// 命令面板设置（最近使用过的命令 id）。
    #[serde(default)]
    pub command_palette: CommandPaletteSettings,
    /// 首次运行引导状态（全新安装未完成，旧配置视为已完成）。
    #[serde(default = "legacy_onboarding_settings")]
    pub onboarding: OnboardingSettings,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            appearance: AppearanceSettings::default(),
            layout: LayoutSettings::default(),
            notifications: NotificationSettings::default(),
            chat: ChatSettings::default(),
            agents: AgentSettings::default(),
            updater: UpdaterSettings::default(),
            tray: TraySettings::default(),
            plugins: PluginsSettings::default(),
            workbench: WorkbenchSettings::default(),
            sidebar_nav: SidebarNavSettings::default(),
            mcp_disabled_plugins: Vec::new(),
            mcp_servers: Vec::new(),
            workflows: WorkflowSettings::default(),
            usage: UsageSettings::default(),
            command_palette: CommandPaletteSettings::default(),
            onboarding: OnboardingSettings::default(),
            system: crate::system::SystemSettings::default(),
        }
    }
}

impl AppConfig {
    /// 修正所有越界字段；加载与保存前都会调用。
    pub fn normalize(&mut self) {
        if self.version == 0 {
            self.version = CONFIG_VERSION;
        }
        self.appearance.sanitize();
        self.layout.sanitize();
        self.chat.sanitize();
        self.plugins.normalize();
        self.agents.sanitize();
        self.workbench.sanitize();
        self.sidebar_nav.sanitize();
        self.workflows.sanitize();
        self.usage.sanitize();
        self.command_palette.sanitize();
        self.onboarding.sanitize();
        self.system.sanitize();
        self.mcp_disabled_plugins
            .retain(|plugin_id| !plugin_id.trim().is_empty());
        self.mcp_disabled_plugins.sort();
        self.mcp_disabled_plugins.dedup();
        sanitize_mcp_servers(&mut self.mcp_servers);
        // 未知通道一律回退到稳定版，避免更新服务读到脏数据。
        if UpdateChannel::from_id(&self.updater.channel).is_none() {
            self.updater.channel = UpdateChannel::Stable.id().to_string();
        }
    }

    /// 启用的 MCP Server（注入 ACP 会话的候选）。
    pub fn enabled_mcp_servers(&self) -> impl Iterator<Item = &McpServerSettings> {
        self.mcp_servers.iter().filter(|server| server.enabled)
    }
}

/// 配置读写错误。
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// 无法确定平台配置目录。
    #[error("无法确定应用配置目录")]
    NoConfigDirectory,
    /// 读取配置失败。
    #[error("读取配置失败：{path}")]
    Read {
        /// 出错的路径。
        path: PathBuf,
        /// 底层 I/O 错误。
        #[source]
        source: std::io::Error,
    },
    /// 写入配置失败。
    #[error("写入配置失败：{path}")]
    Write {
        /// 出错的路径。
        path: PathBuf,
        /// 底层 I/O 错误。
        #[source]
        source: std::io::Error,
    },
    /// JSON 解析失败。
    #[error("解析配置失败：{path}")]
    Parse {
        /// 出错的路径。
        path: PathBuf,
        /// 底层 JSON 错误。
        #[source]
        source: serde_json::Error,
    },
    /// JSON 序列化失败。
    #[error("序列化配置失败")]
    Serialize(#[source] serde_json::Error),
}

/// 配置文件的读写入口。
#[derive(Debug, Clone)]
pub struct ConfigStore {
    root: PathBuf,
}

impl ConfigStore {
    /// 以给定目录作为配置根目录。
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// 按平台规范定位配置目录。
    ///
    /// macOS 与设计规范保持一致：`~/Library/Application Support/melody-alpha`；
    /// 其他平台使用 `directories` 的 `ProjectDirs`。
    pub fn for_platform() -> Result<Self, ConfigError> {
        // 开发/排查时可用环境变量覆盖配置目录，避免污染真实用户配置。
        if let Some(root) = std::env::var_os("MELODY_CONFIG_DIR") {
            if !root.is_empty() {
                return Ok(Self::new(root));
            }
        }

        #[cfg(target_os = "macos")]
        {
            use directories::BaseDirs;

            let base = BaseDirs::new().ok_or(ConfigError::NoConfigDirectory)?;
            Ok(Self::new(base.data_dir().join("melody-alpha")))
        }

        #[cfg(not(target_os = "macos"))]
        {
            use directories::ProjectDirs;

            let dirs = ProjectDirs::from("com", "Melody", "melody-alpha")
                .ok_or(ConfigError::NoConfigDirectory)?;
            Ok(Self::new(dirs.config_dir().to_path_buf()))
        }
    }

    /// 配置根目录。
    pub fn root(&self) -> &std::path::Path {
        &self.root
    }

    /// `config.json` 的完整路径。
    pub fn config_path(&self) -> PathBuf {
        self.root.join(CONFIG_FILE_NAME)
    }

    /// 读取配置；任何失败都降级为默认值并记录日志，绝不 panic。
    pub fn load(&self) -> AppConfig {
        match self.read() {
            Ok(mut config) => {
                config.normalize();
                config
            }
            Err(error) => {
                tracing::warn!(%error, "配置加载失败，已回退默认配置");
                let mut config = AppConfig::default();
                config.normalize();
                config
            }
        }
    }

    /// 读取配置，把失败原因交给调用方（便于测试与诊断）。
    ///
    /// - 文件不存在：返回默认配置；
    /// - JSON 损坏：备份为 `config.json.bak` 后返回 [`ConfigError::Parse`]；
    /// - 其他 I/O 错误：返回 [`ConfigError::Read`]。
    pub fn read(&self) -> Result<AppConfig, ConfigError> {
        let path = self.config_path();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(AppConfig::default()),
            Err(source) => return Err(ConfigError::Read { path, source }),
        };

        match serde_json::from_str::<AppConfig>(&text) {
            Ok(mut config) => {
                config.normalize();
                Ok(config)
            }
            Err(source) => {
                self.backup_corrupted(&path);
                Err(ConfigError::Parse { path, source })
            }
        }
    }

    /// 原子写入配置：`.tmp` + `fsync` + `rename`。
    pub fn save(&self, config: &AppConfig) -> Result<(), ConfigError> {
        fs::create_dir_all(&self.root).map_err(|source| ConfigError::Write {
            path: self.root.clone(),
            source,
        })?;

        let mut normalized = config.clone();
        normalized.normalize();

        let mut json = serde_json::to_vec_pretty(&normalized).map_err(ConfigError::Serialize)?;
        json.push(b'\n');

        let path = self.config_path();
        let tmp_path = self.root.join(CONFIG_TMP_FILE_NAME);

        let write_result = (|| -> std::io::Result<()> {
            let mut file = fs::File::create(&tmp_path)?;
            file.write_all(&json)?;
            file.sync_all()?;
            Ok(())
        })();

        if let Err(source) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(ConfigError::Write {
                path: tmp_path,
                source,
            });
        }

        if let Err(source) = fs::rename(&tmp_path, &path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(ConfigError::Write { path, source });
        }

        tracing::debug!(path = %path.display(), "配置已原子写入");
        Ok(())
    }

    /// 把损坏的配置移入 `.bak`，失败只记录日志。
    fn backup_corrupted(&self, path: &std::path::Path) {
        let backup = self.root.join(CONFIG_BACKUP_FILE_NAME);
        match fs::rename(path, &backup) {
            Ok(()) => tracing::warn!(
                backup = %backup.display(),
                "配置文件损坏，已备份并回退默认配置"
            ),
            Err(error) => tracing::error!(
                %error,
                backup = %backup.display(),
                "配置文件损坏，但备份失败"
            ),
        }
    }
}

/// 把宽度写回配置前统一钳制，避免 UI 与持久化出现两套约束。
pub fn apply_sidebar_width(config: &mut AppConfig, width: f32) {
    config.layout.sidebar_width = clamp_sidebar_width(width);
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;
    use crate::layout::{SIDEBAR_WIDTH_MAX, SIDEBAR_WIDTH_MIN};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn default_config_matches_contract() {
        let config = AppConfig::default();
        assert_eq!(config.version, CONFIG_VERSION);
        assert_eq!(config.appearance, AppearanceSettings::default());
        assert_eq!(config.layout, LayoutSettings::default());
        assert_eq!(config.layout.sidebar_width, 240.0);
        assert!(!config.layout.sidebar_collapsed);
        assert!(config.appearance.sidebar_vibrancy);
    }

    #[test]
    fn chat_settings_default_two_width_modes_and_partial_json() -> TestResult {
        let chat = ChatSettings::default();
        assert!(!chat.full_width, "默认档：固定 880px 居中");
        assert!(!chat.thinking_expanded);
        assert!(!chat.tool_expanded);

        // 旧版 config.json 没有 `chat` 字段：整体默认值，不报错。
        let loaded: AppConfig = serde_json::from_str("{}")?;
        assert_eq!(loaded.chat, ChatSettings::default());

        // 只写了部分字段时，其余字段取默认值。
        let loaded: AppConfig =
            serde_json::from_str(r#"{"chat":{"full_width":true,"thinking_expanded":true}}"#)?;
        assert!(loaded.chat.full_width);
        assert!(loaded.chat.thinking_expanded);
        assert!(!loaded.chat.tool_expanded);
        assert!(loaded.chat.indicator_context);
        assert!(loaded.chat.indicator_quota);
        assert!(!loaded.chat.indicator_cache);
        assert!(loaded.chat.model_line_show_model);
        assert!(loaded.chat.model_line_show_effort);
        assert!(loaded.chat.model_line_show_source);
        assert!(!loaded.chat.model_line_full_source);
        assert!(loaded.chat.prompt_suggestions);
        assert!(loaded.chat.thinking_translation_model.is_empty());
        assert!(!loaded.chat.auto_translate_thoughts);
        assert!(loaded.chat.outline_summaries);
        assert_eq!(loaded.chat.reply_cards, ReplyCardsMode::Auto);
        assert!(loaded.chat.web_link_previews);
        assert!(!loaded.chat.code_block_expand);
        assert!(loaded.chat.session_titles);
        assert!(loaded.chat.session_title_constraints.is_empty());
        assert!(loaded.chat.localize_upstream_titles);

        let mut dirty = ChatSettings {
            model_line_show_model: false,
            model_line_show_effort: false,
            model_line_show_source: false,
            thinking_translation_model: format!("  {}  ", "m".repeat(200)),
            session_title_constraints: format!("  {}  ", "约".repeat(300)),
            ..ChatSettings::default()
        };
        dirty.sanitize();
        assert!(dirty.model_line_show_model, "模型行至少保留模型名");
        assert_eq!(
            dirty.thinking_translation_model.chars().count(),
            THINKING_TRANSLATION_MODEL_MAX_CHARS
        );
        assert_eq!(
            dirty.session_title_constraints.chars().count(),
            SESSION_TITLE_CONSTRAINTS_MAX_CHARS
        );
        Ok(())
    }

    #[test]
    fn missing_file_loads_defaults() -> TestResult {
        let dir = TempDir::new()?;
        let store = ConfigStore::new(dir.path());
        assert_eq!(store.read()?, AppConfig::default());
        assert_eq!(store.load(), AppConfig::default());
        Ok(())
    }

    #[test]
    fn save_then_load_roundtrips_and_leaves_no_tmp() -> TestResult {
        let dir = TempDir::new()?;
        let store = ConfigStore::new(dir.path());

        let mut config = AppConfig::default();
        config.layout.sidebar_width = 312.0;
        config.layout.sidebar_collapsed = true;
        config.appearance.sidebar_opacity = 0.6;
        config.appearance.mode = crate::appearance::ThemeMode::Dark;

        store.save(&config)?;

        assert!(store.config_path().exists());
        assert!(!dir.path().join(CONFIG_TMP_FILE_NAME).exists());

        let loaded = store.read()?;
        assert!((loaded.layout.sidebar_width - 312.0).abs() < f32::EPSILON);
        assert!(loaded.layout.sidebar_collapsed);
        assert!((loaded.appearance.sidebar_opacity - 0.6).abs() < f32::EPSILON);
        assert_eq!(loaded.appearance.mode, crate::appearance::ThemeMode::Dark);
        Ok(())
    }

    #[test]
    fn corrupted_json_is_backed_up_and_falls_back_to_defaults() -> TestResult {
        let dir = TempDir::new()?;
        let store = ConfigStore::new(dir.path());
        let damaged = "{ \"layout\": { \"sidebar_width\": ";
        fs::write(store.config_path(), damaged)?;

        let loaded = store.load();
        assert_eq!(loaded, AppConfig::default());

        let backup = dir.path().join(CONFIG_BACKUP_FILE_NAME);
        assert!(backup.exists(), "损坏的配置必须备份为 config.json.bak");
        assert_eq!(fs::read_to_string(backup)?, damaged);
        assert!(!store.config_path().exists());
        Ok(())
    }

    #[test]
    fn out_of_range_values_are_clamped_on_load() -> TestResult {
        let dir = TempDir::new()?;
        let store = ConfigStore::new(dir.path());
        fs::write(
            store.config_path(),
            br#"{"version":1,"layout":{"sidebar_width":9999.0},"appearance":{"sidebar_opacity":0.1}}"#,
        )?;

        let loaded = store.read()?;
        assert!((loaded.layout.sidebar_width - SIDEBAR_WIDTH_MAX).abs() < f32::EPSILON);
        assert!(loaded.appearance.sidebar_opacity >= 0.55);

        let mut narrow = AppConfig::default();
        apply_sidebar_width(&mut narrow, 10.0);
        assert!((narrow.layout.sidebar_width - SIDEBAR_WIDTH_MIN).abs() < f32::EPSILON);
        Ok(())
    }

    #[test]
    fn legacy_hardcoded_light_colors_follow_the_preset_after_load() -> TestResult {
        // 旧版配置把浅色硬编码成普通字符串（#FFFFFF/#1A1C1F），载入后必须归一为
        // 「未自定义」，否则在深色系统下会变成深色侧栏 + 白底黑字的混血。
        let dir = TempDir::new()?;
        let store = ConfigStore::new(dir.path());
        fs::write(
            store.config_path(),
            br##"{"version":1,"appearance":{"mode":"System","preset":"default","background_hex":"#FFFFFF","foreground_hex":"#1A1C1F"}}"##,
        )?;

        let loaded = store.read()?;
        assert_eq!(loaded.appearance.background_hex, None);
        assert_eq!(loaded.appearance.foreground_hex, None);
        let preset = crate::appearance::default_preset();
        assert_eq!(loaded.appearance.background(false), preset.light.background);
        assert_eq!(loaded.appearance.background(true), preset.dark.background);
        assert_eq!(loaded.appearance.foreground(false), preset.light.foreground);
        assert_eq!(loaded.appearance.foreground(true), preset.dark.foreground);
        assert_eq!(loaded.appearance, AppearanceSettings::default());
        Ok(())
    }

    #[test]
    fn partial_json_keeps_other_defaults() -> TestResult {
        let dir = TempDir::new()?;
        let store = ConfigStore::new(dir.path());
        fs::write(
            store.config_path(),
            br#"{"layout":{"sidebar_width":300.0}}"#,
        )?;

        let loaded = store.read()?;
        assert!((loaded.layout.sidebar_width - 300.0).abs() < f32::EPSILON);
        assert_eq!(loaded.appearance, AppearanceSettings::default());
        assert_eq!(loaded.notifications, NotificationSettings::default());
        Ok(())
    }

    #[test]
    fn tray_settings_default_to_close_to_tray_and_persist() -> TestResult {
        let dir = TempDir::new()?;
        let store = ConfigStore::new(dir.path());

        let defaults = AppConfig::default();
        assert!(defaults.tray.enabled, "默认显示托盘图标");
        assert!(defaults.tray.close_to_tray, "默认关窗最小化到托盘");

        let mut config = AppConfig::default();
        config.tray.enabled = false;
        config.tray.close_to_tray = false;
        store.save(&config)?;

        let loaded = store.read()?;
        assert!(!loaded.tray.enabled);
        assert!(!loaded.tray.close_to_tray, "关窗最小化开关必须持久化");

        // 旧版配置文件里没有 tray.close_to_tray，必须回退到默认 true。
        fs::write(store.config_path(), br#"{"tray":{"enabled":false}}"#)?;
        let legacy = store.read()?;
        assert!(!legacy.tray.enabled);
        assert!(legacy.tray.close_to_tray);
        Ok(())
    }

    #[test]
    fn workbench_settings_clamp_and_roundtrip() -> TestResult {
        // 默认值就是设计稿里的 260px / 320px，抽屉默认收起。
        let defaults = WorkbenchSettings::default();
        assert_eq!(defaults.terminal_height, 260.0);
        assert_eq!(defaults.context_panel_width, 320.0);
        assert!(!defaults.terminal_open);
        assert!(!defaults.context_panel_open);
        assert!(!defaults.harness_panel_open);

        let dir = TempDir::new()?;
        let store = ConfigStore::new(dir.path());
        let mut config = AppConfig::default();
        config.workbench.active_workspace_id = Some("ws-1".to_string());
        config.workbench.active_session_id = Some("sess-1".to_string());
        config.workbench.terminal_open = true;
        config.workbench.terminal_height = 9_999.0;
        config.workbench.context_panel_width = 1.0;
        store.save(&config)?;

        let loaded = store.read()?;
        assert_eq!(
            loaded.workbench.terminal_height,
            WORKBENCH_TERMINAL_HEIGHT_MAX
        );
        assert_eq!(
            loaded.workbench.context_panel_width,
            WORKBENCH_CONTEXT_WIDTH_MIN
        );
        assert_eq!(
            loaded.workbench.active_workspace_id.as_deref(),
            Some("ws-1")
        );
        assert_eq!(
            loaded.workbench.active_session_id.as_deref(),
            Some("sess-1")
        );
        assert!(loaded.workbench.terminal_open);

        // Composer 偏好（Agent / 模型 / 模式）必须随配置一起往返。
        assert_eq!(loaded.workbench.composer_agent_id, None);
        config.workbench.composer_agent_id = Some("claude-code".to_string());
        config.workbench.composer_model = Some("sonnet".to_string());
        config.workbench.composer_mode = Some("plan".to_string());
        config.workbench.composer_effort = Some("high".to_string());
        store.save(&config)?;
        let loaded = store.read()?;
        assert_eq!(
            loaded.workbench.composer_agent_id.as_deref(),
            Some("claude-code")
        );
        assert_eq!(loaded.workbench.composer_model.as_deref(), Some("sonnet"));
        assert_eq!(loaded.workbench.composer_mode.as_deref(), Some("plan"));
        assert_eq!(loaded.workbench.composer_effort.as_deref(), Some("high"));

        // NaN 不能把 `clamp` 变成 NaN，必须回退到默认值。
        let mut broken = WorkbenchSettings {
            terminal_height: f32::NAN,
            context_panel_width: f32::INFINITY,
            ..WorkbenchSettings::default()
        };
        broken.sanitize();
        assert_eq!(broken.terminal_height, WORKBENCH_TERMINAL_HEIGHT_DEFAULT);
        assert_eq!(broken.context_panel_width, WORKBENCH_CONTEXT_WIDTH_DEFAULT);

        // 旧配置没有 workbench 字段时整套回退默认值。
        fs::write(store.config_path(), br#"{"layout":{"sidebar_width":240}}"#)?;
        let legacy = store.read()?;
        assert_eq!(legacy.workbench, WorkbenchSettings::default());
        Ok(())
    }

    #[test]
    fn usage_settings_budget_sanitizes_and_roundtrips() -> TestResult {
        // 默认未设置预算；旧版 config.json 没有 `usage` 字段时同样为未设置。
        let defaults = UsageSettings::default();
        assert_eq!(defaults.monthly_token_budget, None);
        assert_eq!(defaults.monthly_budget(), None);
        let loaded: AppConfig = serde_json::from_str("{}")?;
        assert_eq!(loaded.usage, UsageSettings::default());

        // 非正数一律视为未设置（不留 0 或负数）。
        let mut zero = UsageSettings {
            monthly_token_budget: Some(0),
        };
        zero.sanitize();
        assert_eq!(zero.monthly_token_budget, None);
        zero.set_monthly_budget(Some(-5));
        assert_eq!(zero.monthly_token_budget, None);

        // 超上限按上限钳制，设置后可以读取。
        zero.set_monthly_budget(Some(i64::MAX));
        assert_eq!(zero.monthly_token_budget, Some(MONTHLY_TOKEN_BUDGET_MAX));
        assert_eq!(zero.monthly_budget(), Some(MONTHLY_TOKEN_BUDGET_MAX));

        // 落盘 → 读回：合法预算原样保留，越界预算被 normalize 钳制。
        let dir = TempDir::new()?;
        let store = ConfigStore::new(dir.path());
        let mut config = AppConfig::default();
        config.usage.monthly_token_budget = Some(5_000_000);
        store.save(&config)?;
        let loaded = store.read()?;
        assert_eq!(loaded.usage.monthly_budget(), Some(5_000_000));

        fs::write(
            store.config_path(),
            br#"{"usage":{"monthly_token_budget":-12}}"#,
        )?;
        let loaded = store.read()?;
        assert_eq!(loaded.usage.monthly_token_budget, None);

        fs::write(
            store.config_path(),
            br#"{"usage":{"monthly_token_budget":999999999999999999}}"#,
        )?;
        let loaded = store.read()?;
        assert_eq!(
            loaded.usage.monthly_token_budget,
            Some(MONTHLY_TOKEN_BUDGET_MAX)
        );
        Ok(())
    }

    #[test]
    fn unknown_update_channel_is_normalized_to_stable() -> TestResult {
        let dir = TempDir::new()?;
        let store = ConfigStore::new(dir.path());
        fs::write(
            store.config_path(),
            br#"{"updater":{"auto_check":false,"channel":"nightly"}}"#,
        )?;

        let loaded = store.read()?;
        assert!(!loaded.updater.auto_check);
        assert_eq!(loaded.updater.channel, "stable");
        assert_eq!(loaded.updater.channel_kind(), crate::UpdateChannel::Stable);
        Ok(())
    }

    #[test]
    fn sidebar_nav_bots_migrate_agent_presets_backward_compatibly() -> TestResult {
        let dir = TempDir::new()?;
        let store = ConfigStore::new(dir.path());

        // 旧版只写 Bot 名称列表：没有预设字段也必须能载入，并补上默认预设。
        fs::write(
            store.config_path(),
            br#"{"sidebar_nav":{"bots":["Bot 1","  Bot 2  ","Bot 1",""]}}"#,
        )?;
        let loaded = store.read()?;
        assert_eq!(
            loaded.sidebar_nav.bots,
            vec!["Bot 1".to_string(), "Bot 2".to_string()]
        );
        assert_eq!(
            loaded.sidebar_nav.bot_agent_preset("Bot 1"),
            DEFAULT_BOT_AGENT_PRESET
        );
        assert_eq!(
            loaded
                .sidebar_nav
                .bot_agent_presets
                .get("Bot 2")
                .map(String::as_str),
            Some(DEFAULT_BOT_AGENT_PRESET)
        );

        // 已不存在的 Bot / 空白键的预设是脏数据，normalize 时清掉。
        fs::write(
            store.config_path(),
            br#"{"sidebar_nav":{"bots":["Bot 1"],"bot_agent_presets":{"Bot 1":"codex","Ghost":"gemini","":"opus"}}}"#,
        )?;
        let loaded = store.read()?;
        assert_eq!(loaded.sidebar_nav.bot_agent_preset("Bot 1"), "codex");
        assert_eq!(loaded.sidebar_nav.bot_agent_presets.len(), 1);

        // 新增 Bot 分配第一个空闲序号并带默认预设；删除会连带清掉预设。
        let mut nav = SidebarNavSettings::default();
        assert_eq!(nav.add_bot(), "Bot 1");
        assert_eq!(nav.add_bot(), "Bot 2");
        assert_eq!(
            nav.bot_agent_preset("Bot 2"),
            DEFAULT_BOT_AGENT_PRESET,
            "新增 Bot 必须带一个可用的默认 Agent 预设"
        );
        nav.set_bot_agent_preset("Bot 2", "codex");
        assert_eq!(nav.bot_agent_preset("Bot 2"), "codex");
        nav.remove_bot("Bot 1");
        assert_eq!(nav.add_bot(), "Bot 1");
        assert_eq!(
            nav.bots,
            vec!["Bot 2".to_string(), "Bot 1".to_string()],
            "侧栏名称列表保持原顺序，空出来的序号可以被复用"
        );

        // 空白预设按「跟随默认」处理；不在列表里的 Bot 不接受预设写入。
        nav.set_bot_agent_preset("Bot 2", "   ");
        assert_eq!(nav.bot_agent_preset("Bot 2"), DEFAULT_BOT_AGENT_PRESET);
        nav.set_bot_agent_preset("Ghost", "codex");
        assert!(!nav.bot_agent_presets.contains_key("Ghost"));

        // 保存后再读回：Agent 预设随配置一起持久化，侧栏名称列表保持原样。
        let mut config = AppConfig::default();
        config.sidebar_nav.bots = vec!["Bot 1".to_string()];
        config.sidebar_nav.set_bot_agent_preset("Bot 1", "codex");
        store.save(&config)?;
        let loaded = store.read()?;
        assert_eq!(loaded.sidebar_nav.bots, vec!["Bot 1".to_string()]);
        assert_eq!(loaded.sidebar_nav.bot_agent_preset("Bot 1"), "codex");
        Ok(())
    }

    #[test]
    fn sidebar_nav_bot_starter_prompts_migrate_and_sanitize() -> TestResult {
        let dir = TempDir::new()?;
        let store = ConfigStore::new(dir.path());

        // 旧版只写 Bot 名称列表：没有开场提示词字段也必须能载入，默认空串。
        fs::write(
            store.config_path(),
            br#"{"sidebar_nav":{"bots":["Bot 1","Bot 2"]}}"#,
        )?;
        let loaded = store.read()?;
        assert_eq!(loaded.sidebar_nav.bot_starter_prompt("Bot 1"), "");
        assert!(loaded.sidebar_nav.bot_starter_prompts.is_empty());

        // 脏数据：首尾空白、孤儿 Bot、空提示词、超长内容都要被清理。
        let long = "长".repeat(BOT_STARTER_PROMPT_MAX_CHARS + 10);
        fs::write(
            store.config_path(),
            format!(
                r#"{{"sidebar_nav":{{"bots":["Bot 1"],"bot_starter_prompts":{{" Bot 1 ":"{long}","Ghost":"幽灵","Bot 2":"   "}}}}}}"#
            ),
        )?;
        let loaded = store.read()?;
        assert_eq!(loaded.sidebar_nav.bot_starter_prompts.len(), 1);
        assert_eq!(
            loaded
                .sidebar_nav
                .bot_starter_prompt("Bot 1")
                .chars()
                .count(),
            BOT_STARTER_PROMPT_MAX_CHARS
        );

        // 写入 / 清空 / 孤儿忽略 / 删除 Bot 连带清理。
        let mut nav = SidebarNavSettings::default();
        nav.add_bot();
        nav.set_bot_starter_prompt("Bot 1", "  先读 README 再总结  ");
        assert_eq!(nav.bot_starter_prompt("Bot 1"), "先读 README 再总结");
        nav.set_bot_starter_prompt("Ghost", "不该留下");
        assert!(!nav.bot_starter_prompts.contains_key("Ghost"));
        nav.set_bot_starter_prompt("Bot 1", "   ");
        assert_eq!(nav.bot_starter_prompt("Bot 1"), "");
        assert!(nav.bot_starter_prompts.is_empty());

        nav.set_bot_starter_prompt("Bot 1", "开场白");
        nav.remove_bot("Bot 1");
        assert!(nav.bot_starter_prompts.is_empty());

        // 保存后再读回：开场提示词随配置一起持久化。
        let mut config = AppConfig::default();
        config.sidebar_nav.bots = vec!["Bot 1".to_string()];
        config
            .sidebar_nav
            .set_bot_starter_prompt("Bot 1", "总结今天");
        store.save(&config)?;
        let loaded = store.read()?;
        assert_eq!(loaded.sidebar_nav.bot_starter_prompt("Bot 1"), "总结今天");
        Ok(())
    }

    #[test]
    fn sidebar_nav_order_defaults_and_sanitizes_dirty_configs() -> TestResult {
        let default = SidebarNavSettings::default();
        assert_eq!(
            default.nav_order,
            SIDEBAR_NAV_IDS
                .iter()
                .map(|id| id.to_string())
                .collect::<Vec<_>>()
        );
        assert!(default.nav_hidden.is_empty());

        // 旧配置既没有 nav_order 也没有 nav_hidden：回落到完整默认顺序。
        let mut legacy: AppConfig = serde_json::from_str(r#"{"sidebar_nav":{"bots":["Bot 1"]}}"#)?;
        legacy.normalize();
        assert_eq!(legacy.sidebar_nav.nav_order, default.nav_order);
        assert!(legacy.sidebar_nav.nav_hidden.is_empty());

        // 未知 id、重复项被忽略；隐藏项不会出现在可见顺序里；缺失的内置项补齐。
        let mut config: AppConfig = serde_json::from_str(
            r#"{"sidebar_nav":{
                "nav_order":["usage","ghost","overview","usage","artifacts"],
                "nav_hidden":["artifacts","ghost","artifacts","bot"]
            }}"#,
        )?;
        config.normalize();
        assert_eq!(
            config.sidebar_nav.nav_order,
            vec![
                "usage".to_string(),
                "overview".to_string(),
                "routines".to_string(),
                "marketplace".to_string(),
            ]
        );
        assert_eq!(
            config.sidebar_nav.nav_hidden,
            vec!["artifacts".to_string(), "bot".to_string()]
        );

        // 全部隐藏：可见顺序为空，但不能再被「补齐缺失项」复活。
        let mut all_hidden: AppConfig = serde_json::from_str(
            r#"{"sidebar_nav":{"nav_order":[],"nav_hidden":["overview","artifacts","routines","marketplace","usage","bot"]}}"#,
        )?;
        all_hidden.normalize();
        assert!(all_hidden.sidebar_nav.nav_order.is_empty());
        assert_eq!(
            all_hidden.sidebar_nav.nav_hidden.len(),
            SIDEBAR_NAV_IDS.len()
        );
        Ok(())
    }

    #[test]
    fn sidebar_nav_toggle_move_and_reset_helpers() {
        let mut nav = SidebarNavSettings::default();

        // 隐藏：从可见顺序移除并记入隐藏集合；未知 id 不产生任何变化。
        nav.toggle_nav("artifacts");
        assert_eq!(
            nav.nav_order,
            vec!["overview", "routines", "marketplace", "usage", "bot"]
        );
        assert_eq!(nav.nav_hidden, vec!["artifacts"]);
        let untouched = nav.clone();
        nav.toggle_nav("ghost");
        assert_eq!(nav, untouched);

        // 重新显示：按默认顺序的相对位置插回，而不是沉到底部。
        nav.toggle_nav("artifacts");
        assert_eq!(nav.nav_order, default_sidebar_nav_order());
        assert!(nav.nav_hidden.is_empty());

        // 隐藏项不参与重排（直接返回 false）。
        nav.toggle_nav("bot");
        assert!(!nav.move_nav("bot", -1));
        assert!(!nav.move_nav("ghost", 1));

        // 上移 / 下移 / 越界 / 大步长。
        let mut nav = SidebarNavSettings::default();
        assert!(nav.move_nav("bot", -1));
        assert_eq!(
            nav.nav_order,
            vec![
                "overview",
                "artifacts",
                "routines",
                "marketplace",
                "bot",
                "usage"
            ]
        );
        assert!(!nav.move_nav("overview", -1), "首项不能再上移");
        assert!(!nav.move_nav("usage", 1), "末项不能再下移");
        assert!(!nav.move_nav("overview", 0), "零位移不算变化");
        assert!(nav.move_nav("overview", 2));
        assert_eq!(
            nav.nav_order,
            vec![
                "artifacts",
                "routines",
                "overview",
                "marketplace",
                "bot",
                "usage"
            ]
        );
        assert!(!nav.move_nav("overview", 99));

        // 恢复默认：顺序与隐藏集合一起复位。
        nav.toggle_nav("usage");
        nav.reset_nav();
        assert_eq!(nav.nav_order, default_sidebar_nav_order());
        assert!(nav.nav_hidden.is_empty());
    }

    #[test]
    fn sidebar_nav_order_roundtrips_through_config_store() -> TestResult {
        let dir = TempDir::new()?;
        let store = ConfigStore::new(dir.path());

        let mut config = AppConfig::default();
        config.sidebar_nav.move_nav("usage", -1);
        config.sidebar_nav.move_nav("overview", 2);
        config.sidebar_nav.toggle_nav("bot");
        let expected_order = config.sidebar_nav.nav_order.clone();
        store.save(&config)?;

        let loaded = store.read()?;
        assert_eq!(loaded.sidebar_nav.nav_order, expected_order);
        assert_eq!(loaded.sidebar_nav.nav_hidden, vec!["bot".to_string()]);

        // 纯 serde 往返同样保持顺序与隐藏集合。
        let raw = serde_json::to_string(&config)?;
        let mut roundtripped: AppConfig = serde_json::from_str(&raw)?;
        roundtripped.normalize();
        assert_eq!(roundtripped.sidebar_nav.nav_order, expected_order);
        assert_eq!(roundtripped.sidebar_nav.nav_hidden, vec!["bot".to_string()]);
        Ok(())
    }

    #[test]
    fn workflow_settings_default_to_builtin_templates() {
        let workflows = WorkflowSettings::default();
        assert_eq!(workflows.definitions, builtin_workflows());
        assert!(!workflows.definitions.is_empty());
        assert_eq!(
            workflows.selected_id.as_deref(),
            workflows.definitions.first().map(|d| d.id.as_str())
        );
        let Some(selected) = workflows.selected() else {
            panic!("默认选中第一条内置模板");
        };
        assert!(selected.step_count() >= 2);
        assert!(selected.approval_gate_count() >= 1);
        assert!(selected.steps.iter().all(|step| !step.prompt.is_empty()));
    }

    #[test]
    fn workflow_settings_sanitize_trims_dedupes_and_restores_builtins() -> TestResult {
        let mut workflows = WorkflowSettings {
            definitions: vec![
                WorkflowDefinition {
                    id: "  custom  ".to_string(),
                    name: "  自定义流程  ".to_string(),
                    description: "  说明  ".to_string(),
                    steps: vec![
                        WorkflowStepConfig {
                            id: "  ".to_string(),
                            name: "  ".to_string(),
                            prompt: "  第一步  ".to_string(),
                            agent_preset: Some("  codex  ".to_string()),
                            approval_gate: true,
                            parallel_group: None,
                        },
                        WorkflowStepConfig {
                            id: "step-1".to_string(),
                            name: "重复 id".to_string(),
                            prompt: "第二步".to_string(),
                            agent_preset: Some("   ".to_string()),
                            approval_gate: false,
                            parallel_group: None,
                        },
                        WorkflowStepConfig {
                            id: "empty".to_string(),
                            name: "空提示".to_string(),
                            prompt: "   ".to_string(),
                            agent_preset: None,
                            approval_gate: false,
                            parallel_group: None,
                        },
                    ],
                },
                WorkflowDefinition {
                    id: "custom".to_string(),
                    name: "重复定义".to_string(),
                    description: String::new(),
                    steps: vec![WorkflowStepConfig {
                        id: "a".to_string(),
                        name: "A".to_string(),
                        prompt: "A".to_string(),
                        agent_preset: None,
                        approval_gate: false,
                        parallel_group: None,
                    }],
                },
                WorkflowDefinition {
                    id: "no-steps".to_string(),
                    name: "没有步骤".to_string(),
                    description: String::new(),
                    steps: Vec::new(),
                },
            ],
            selected_id: Some("missing".to_string()),
        };
        workflows.sanitize();

        let Some(custom) = workflows.definition("custom") else {
            panic!("自定义流程保留");
        };
        assert_eq!(custom.name, "自定义流程");
        assert_eq!(custom.description, "说明");
        assert_eq!(custom.steps.len(), 2, "空提示步骤应被丢弃");
        assert_eq!(custom.steps[0].id, "step-1");
        assert_eq!(custom.steps[0].name, "步骤 1");
        assert_eq!(custom.steps[0].agent_preset.as_deref(), Some("codex"));
        assert!(custom.steps[0].approval_gate);
        assert_ne!(custom.steps[1].id, "step-1", "重复步骤 id 应去重");
        assert_eq!(custom.steps[1].agent_preset, None);
        assert!(workflows.definition("no-steps").is_none());
        assert_eq!(
            workflows
                .definitions
                .iter()
                .filter(|d| d.id == "custom")
                .count(),
            1
        );
        for builtin in builtin_workflows() {
            assert!(
                workflows.definition(&builtin.id).is_some(),
                "缺失的内置模板 {} 应自动补齐",
                builtin.id
            );
        }
        assert_eq!(
            workflows.selected_id.as_deref(),
            workflows.definitions.first().map(|d| d.id.as_str()),
            "失效的选中项回退到第一条"
        );
        Ok(())
    }

    #[test]
    fn workflow_settings_upsert_select_remove_and_persist() -> TestResult {
        let dir = TempDir::new()?;
        let store = ConfigStore::new(dir.path());
        let mut config = AppConfig::default();
        let builtin_id = config.workflows.definitions[0].id.clone();
        let second_builtin = config.workflows.definitions[1].id.clone();
        assert!(!config.workflows.remove(&builtin_id), "内置模板不可删除");
        assert!(config.workflows.select(&second_builtin));
        assert!(
            !config.workflows.select(&second_builtin),
            "重复选同一条不变化"
        );

        let custom = WorkflowDefinition {
            id: "custom-flow".to_string(),
            name: "自定义".to_string(),
            description: "测试".to_string(),
            steps: vec![WorkflowStepConfig {
                id: "only".to_string(),
                name: "唯一一步".to_string(),
                prompt: "做一件事".to_string(),
                agent_preset: Some("claude-code".to_string()),
                approval_gate: true,
                parallel_group: None,
            }],
        };
        config.workflows.upsert(custom.clone());
        assert!(config.workflows.select("custom-flow"));
        assert!(!config.workflows.select("missing"));
        store.save(&config)?;

        let loaded = store.read()?;
        let Some(saved) = loaded.workflows.definition("custom-flow") else {
            panic!("自定义工作流应持久化");
        };
        assert_eq!(saved, &custom);
        assert_eq!(loaded.workflows.selected_id.as_deref(), Some("custom-flow"));
        assert!(loaded.workflows.definition(&builtin_id).is_some());

        // 旧配置没有 workflows 字段：回退到内置模板。
        fs::write(store.config_path(), br#"{"layout":{"sidebar_width":240}}"#)?;
        let legacy = store.read()?;
        assert_eq!(legacy.workflows, WorkflowSettings::default());
        Ok(())
    }

    #[test]
    fn workflow_settings_restore_builtin_restores_template() {
        let mut workflows = WorkflowSettings::default();
        let Some(template) = builtin_workflows().into_iter().next() else {
            panic!("至少有一个内置模板");
        };
        let mut edited = template.clone();
        edited.name = "被改过的名字".to_string();
        edited.steps[0].prompt = "被改过的提示词".to_string();
        workflows.upsert(edited);
        assert_ne!(workflows.definition(&template.id), Some(&template));
        assert!(workflows.restore_builtin(&template.id));
        assert_eq!(workflows.definition(&template.id), Some(&template));
        assert!(
            !workflows.restore_builtin(&template.id),
            "已是默认内容时不变化"
        );

        // 缺失的内置模板也能恢复回来。
        workflows.definitions.retain(|d| d.id != template.id);
        assert!(workflows.restore_builtin(&template.id));
        assert_eq!(workflows.definition(&template.id), Some(&template));

        // 非内置 id 不受影响。
        assert!(!workflows.restore_builtin("custom-flow"));
        assert!(workflows.definition("custom-flow").is_none());
    }

    #[test]
    fn workflow_settings_truncate_overlong_text() {
        let mut workflows = WorkflowSettings {
            definitions: vec![WorkflowDefinition {
                id: "long".to_string(),
                name: "名".repeat(WORKFLOW_NAME_MAX_CHARS + 10),
                description: "描".repeat(WORKFLOW_DESCRIPTION_MAX_CHARS + 10),
                steps: vec![WorkflowStepConfig {
                    id: "s".to_string(),
                    name: "步".repeat(WORKFLOW_STEP_NAME_MAX_CHARS + 10),
                    prompt: "提".repeat(WORKFLOW_STEP_PROMPT_MAX_CHARS + 10),
                    agent_preset: None,
                    approval_gate: false,
                    parallel_group: None,
                }],
            }],
            selected_id: None,
        };
        workflows.sanitize();
        let Some(definition) = workflows.definition("long") else {
            panic!("定义保留");
        };
        assert_eq!(definition.name.chars().count(), WORKFLOW_NAME_MAX_CHARS);
        assert_eq!(
            definition.description.chars().count(),
            WORKFLOW_DESCRIPTION_MAX_CHARS
        );
        assert_eq!(
            definition.steps[0].name.chars().count(),
            WORKFLOW_STEP_NAME_MAX_CHARS
        );
        assert_eq!(
            definition.steps[0].prompt.chars().count(),
            WORKFLOW_STEP_PROMPT_MAX_CHARS
        );
    }

    #[test]
    fn workflow_step_parallel_group_defaults_sanitizes_and_caps() -> TestResult {
        // 旧配置没有 parallel_group 字段：反序列化为 None，保持顺序执行。
        let legacy: WorkflowStepConfig = serde_json::from_str(
            r#"{"id":"a","name":"第一步","prompt":"做事","approval_gate":false}"#,
        )?;
        assert_eq!(legacy.parallel_group, None);

        let mut workflows = WorkflowSettings {
            definitions: vec![WorkflowDefinition {
                id: "parallel".to_string(),
                name: "并行".to_string(),
                description: String::new(),
                steps: vec![
                    WorkflowStepConfig {
                        id: "a".to_string(),
                        name: "A".to_string(),
                        prompt: "A".to_string(),
                        agent_preset: None,
                        approval_gate: false,
                        parallel_group: Some("  前端  ".to_string()),
                    },
                    WorkflowStepConfig {
                        id: "b".to_string(),
                        name: "B".to_string(),
                        prompt: "B".to_string(),
                        agent_preset: None,
                        approval_gate: false,
                        parallel_group: Some("   ".to_string()),
                    },
                    WorkflowStepConfig {
                        id: "c".to_string(),
                        name: "C".to_string(),
                        prompt: "C".to_string(),
                        agent_preset: None,
                        approval_gate: false,
                        parallel_group: Some(
                            "组".repeat(WORKFLOW_STEP_PARALLEL_GROUP_MAX_CHARS + 8),
                        ),
                    },
                ],
            }],
            selected_id: None,
        };
        workflows.sanitize();
        let Some(definition) = workflows.definition("parallel") else {
            panic!("定义保留");
        };
        assert_eq!(definition.steps[0].parallel_group.as_deref(), Some("前端"));
        assert_eq!(
            definition.steps[1].parallel_group, None,
            "空白组名归一为 None"
        );
        assert_eq!(
            definition.steps[2]
                .parallel_group
                .as_deref()
                .map(|group| group.chars().count()),
            Some(WORKFLOW_STEP_PARALLEL_GROUP_MAX_CHARS),
            "超长组名按字符数截断"
        );
        Ok(())
    }

    #[test]
    fn parallel_group_keeps_one_gate_and_counts_effective_confirmations() {
        let gated = |id: &str, group: Option<&str>, gate: bool| WorkflowStepConfig {
            id: id.to_string(),
            name: id.to_string(),
            prompt: id.to_string(),
            agent_preset: None,
            approval_gate: gate,
            parallel_group: group.map(str::to_string),
        };
        // 顺序两步各自带闸门 → 2 次有效确认。
        assert_eq!(
            effective_approval_gate_count(&[gated("a", None, true), gated("b", None, true),]),
            2
        );
        // 同一连续并行组两步都带闸门 → 整组共用 1 次有效确认。
        let mut steps = vec![
            gated("a", Some("g"), true),
            gated("b", Some("g"), true),
            gated("c", Some("g"), false),
            gated("d", None, true),
        ];
        assert_eq!(effective_approval_gate_count(&steps), 2);
        normalize_parallel_group_gates(&mut steps);
        assert!(!steps[0].approval_gate, "同组较早闸门归一化清除");
        assert!(steps[1].approval_gate, "同组保留最后一个闸门");
        assert!(!steps[2].approval_gate);
        assert!(steps[3].approval_gate, "顺序步骤闸门不受影响");
        assert_eq!(effective_approval_gate_count(&steps), 2);

        // sanitize 端同样收敛非法配置。
        let mut workflows = WorkflowSettings {
            definitions: vec![WorkflowDefinition {
                id: "multi-gate".to_string(),
                name: "多闸门".to_string(),
                description: String::new(),
                steps: vec![gated("a", Some("g"), true), gated("b", Some("g"), true)],
            }],
            selected_id: None,
        };
        workflows.sanitize();
        let Some(saved) = workflows.definition("multi-gate") else {
            panic!("定义保留");
        };
        assert_eq!(
            saved.steps.iter().filter(|step| step.approval_gate).count(),
            1
        );
        assert!(saved.steps[1].approval_gate);
        assert_eq!(saved.approval_gate_count(), 1);
    }

    #[test]
    fn mcp_server_settings_defaults_and_partial_json() -> TestResult {
        let config = AppConfig::default();
        assert!(config.mcp_servers.is_empty());

        // 旧版 config.json 没有 `mcp_servers` 字段：整体默认空列表。
        let loaded: AppConfig = serde_json::from_str("{}")?;
        assert!(loaded.mcp_servers.is_empty());

        // 只写部分字段：transport 默认 stdio、enabled 默认 true、其余为空。
        let loaded: AppConfig = serde_json::from_str(
            r#"{"mcp_servers":[{"id":"mcp-1","name":"files","command":"npx"}]}"#,
        )?;
        let server = &loaded.mcp_servers[0];
        assert_eq!(server.name, "files");
        assert_eq!(server.transport, McpServerTransport::Stdio);
        assert!(server.enabled);
        assert!(server.args.is_empty());
        assert!(server.env.is_empty());
        assert!(server.url.is_empty());

        // 未知 transport 宽容回退到 stdio，不让整份配置解析失败。
        let loaded: AppConfig = serde_json::from_str(
            r#"{"mcp_servers":[{"id":"mcp-1","name":"files","transport":"websocket","command":"npx"}]}"#,
        )?;
        assert_eq!(loaded.mcp_servers[0].transport, McpServerTransport::Stdio);
        assert_eq!(
            McpServerTransport::parse("streamable-http"),
            Some(McpServerTransport::Http)
        );
        assert_eq!(
            McpServerTransport::parse("SSE"),
            Some(McpServerTransport::Sse)
        );
        assert_eq!(McpServerTransport::parse("websocket"), None);
        Ok(())
    }

    #[test]
    fn mcp_server_settings_validate_and_sanitize() {
        let mut stdio = McpServerSettings {
            id: "  mcp-1  ".to_string(),
            name: "  Files  ".to_string(),
            transport: McpServerTransport::Stdio,
            command: "  npx  ".to_string(),
            args: vec![
                "  -y  ".to_string(),
                "   ".to_string(),
                "server".to_string(),
            ],
            env: BTreeMap::from([
                ("  TOKEN  ".to_string(), "  secret  ".to_string()),
                ("EMPTY".to_string(), "   ".to_string()),
                ("   ".to_string(), "x".to_string()),
            ]),
            url: "https://should-be-cleared.test/mcp".to_string(),
            enabled: true,
        };
        assert!(stdio.sanitize());
        assert_eq!(stdio.id, "mcp-1");
        assert_eq!(stdio.name, "Files");
        assert_eq!(stdio.command, "npx");
        assert_eq!(stdio.args, vec!["-y".to_string(), "server".to_string()]);
        assert_eq!(stdio.env.len(), 1);
        assert_eq!(
            stdio.env.get("TOKEN").map(String::as_str),
            Some("  secret  ")
        );
        assert!(stdio.url.is_empty(), "stdio 条目不应保留 url");

        let mut remote = McpServerSettings {
            id: "mcp-2".to_string(),
            name: "Docs".to_string(),
            transport: McpServerTransport::Http,
            command: "npx".to_string(),
            args: vec!["--stdio".to_string()],
            env: BTreeMap::from([("A".to_string(), "B".to_string())]),
            url: "  https://docs.example.com/mcp  ".to_string(),
            enabled: false,
        };
        assert!(remote.sanitize());
        assert_eq!(remote.url, "https://docs.example.com/mcp");
        assert!(remote.command.is_empty(), "远程条目不应保留 command");
        assert!(remote.args.is_empty());
        assert!(remote.env.is_empty());
        assert!(!remote.enabled);

        // 校验给出中文原因。
        let missing_command = McpServerSettings {
            id: "x".to_string(),
            name: "X".to_string(),
            ..McpServerSettings::default()
        };
        assert!(missing_command
            .validate()
            .is_err_and(|reason| reason.contains("缺少 command")));
        let bad_url = McpServerSettings {
            id: "y".to_string(),
            name: "Y".to_string(),
            transport: McpServerTransport::Sse,
            url: "ftp://example.com".to_string(),
            ..McpServerSettings::default()
        };
        assert!(bad_url
            .validate()
            .is_err_and(|reason| reason.contains("http(s)")));
        let empty_name = McpServerSettings {
            id: "z".to_string(),
            name: "   ".to_string(),
            command: "npx".to_string(),
            ..McpServerSettings::default()
        };
        assert!(empty_name.validate().is_err());
    }

    #[test]
    fn sanitize_mcp_servers_drops_invalid_dedupes_and_caps() {
        let mut servers = vec![
            McpServerSettings {
                id: "dup".to_string(),
                name: "First".to_string(),
                command: "npx".to_string(),
                ..McpServerSettings::default()
            },
            McpServerSettings {
                id: "dup".to_string(),
                name: "Second".to_string(),
                command: "npx".to_string(),
                ..McpServerSettings::default()
            },
            McpServerSettings {
                id: "".to_string(),
                name: "No id".to_string(),
                command: "npx".to_string(),
                ..McpServerSettings::default()
            },
            McpServerSettings {
                id: "no-command".to_string(),
                name: "Broken".to_string(),
                ..McpServerSettings::default()
            },
            McpServerSettings {
                id: "remote".to_string(),
                name: "Remote".to_string(),
                transport: McpServerTransport::Http,
                url: "https://example.com/mcp".to_string(),
                ..McpServerSettings::default()
            },
        ];
        sanitize_mcp_servers(&mut servers);
        let ids: Vec<&str> = servers.iter().map(|server| server.id.as_str()).collect();
        assert_eq!(ids, vec!["dup", "remote"]);
        assert_eq!(servers[0].name, "First", "重复 id 保留第一条");

        let mut many: Vec<McpServerSettings> = (0..MAX_MCP_SERVERS + 5)
            .map(|index| McpServerSettings {
                id: format!("mcp-{index}"),
                name: format!("Server {index}"),
                command: "npx".to_string(),
                ..McpServerSettings::default()
            })
            .collect();
        sanitize_mcp_servers(&mut many);
        assert_eq!(many.len(), MAX_MCP_SERVERS);

        let config = AppConfig {
            mcp_servers: vec![
                McpServerSettings {
                    id: "on".to_string(),
                    name: "On".to_string(),
                    command: "npx".to_string(),
                    enabled: true,
                    ..McpServerSettings::default()
                },
                McpServerSettings {
                    id: "off".to_string(),
                    name: "Off".to_string(),
                    command: "npx".to_string(),
                    enabled: false,
                    ..McpServerSettings::default()
                },
            ],
            ..AppConfig::default()
        };
        let enabled: Vec<&str> = config
            .enabled_mcp_servers()
            .map(|server| server.id.as_str())
            .collect();
        assert_eq!(enabled, vec!["on"]);
    }

    #[test]
    fn mcp_servers_roundtrip_through_config_file() -> TestResult {
        let dir = TempDir::new()?;
        let store = ConfigStore::new(dir.path());
        let config = AppConfig {
            mcp_servers: vec![
                McpServerSettings {
                    id: "mcp-1".to_string(),
                    name: "Files".to_string(),
                    transport: McpServerTransport::Stdio,
                    command: "npx".to_string(),
                    args: vec![
                        "-y".to_string(),
                        "@modelcontextprotocol/server-filesystem".to_string(),
                    ],
                    env: BTreeMap::from([("ROOT".to_string(), "/tmp".to_string())]),
                    url: String::new(),
                    enabled: true,
                },
                McpServerSettings {
                    id: "mcp-2".to_string(),
                    name: "Docs".to_string(),
                    transport: McpServerTransport::Sse,
                    command: String::new(),
                    args: Vec::new(),
                    env: BTreeMap::new(),
                    url: "https://docs.example.com/sse".to_string(),
                    enabled: false,
                },
            ],
            ..AppConfig::default()
        };
        store.save(&config)?;
        let loaded = store.read()?;
        assert_eq!(loaded.mcp_servers, config.mcp_servers);
        Ok(())
    }

    #[test]
    fn command_palette_recent_ids_sanitize_dedupe_and_roundtrip() -> TestResult {
        let defaults = AppConfig::default();
        assert!(defaults.command_palette.recent().is_empty());

        // 旧版 config.json 没有 `command_palette` 字段：整体默认空列表。
        let loaded: AppConfig = serde_json::from_str("{}")?;
        assert_eq!(loaded.command_palette, CommandPaletteSettings::default());

        // 空白 / 重复 / 超长 / 超限项在 sanitize 时清理，保留最靠前的条目。
        let mut settings = CommandPaletteSettings {
            recent_command_ids: vec![
                "  theme-dark  ".to_string(),
                String::new(),
                "theme-dark".to_string(),
                "open-settings-general".to_string(),
                "长".repeat(COMMAND_PALETTE_RECENT_ID_MAX_CHARS + 1),
                "  ".to_string(),
            ],
        };
        settings.sanitize();
        assert_eq!(
            settings.recent_command_ids,
            vec![
                "theme-dark".to_string(),
                "open-settings-general".to_string()
            ]
        );

        let mut many = CommandPaletteSettings {
            recent_command_ids: (0..COMMAND_PALETTE_RECENT_MAX + 4)
                .map(|index| format!("command-{index}"))
                .collect(),
        };
        many.sanitize();
        assert_eq!(many.recent_command_ids.len(), COMMAND_PALETTE_RECENT_MAX);
        assert_eq!(many.recent_command_ids[0], "command-0");
        let expected_last = format!("command-{}", COMMAND_PALETTE_RECENT_MAX - 1);
        assert_eq!(
            many.recent_command_ids.last().map(String::as_str),
            Some(expected_last.as_str())
        );

        // `record_recent`：最新在前、去重、有上限，已经在最前时返回 `false`。
        let mut recent = CommandPaletteSettings::default();
        assert!(recent.record_recent("  quit  "));
        assert!(!recent.record_recent("quit"), "已在最前且无变化");
        assert!(recent.record_recent("theme-dark"));
        assert!(recent.record_recent("quit"), "重复项应移到最前");
        assert_eq!(
            recent.recent(),
            &["quit".to_string(), "theme-dark".to_string()]
        );
        assert!(!recent.record_recent("   "));
        assert!(!recent.record_recent(&"长".repeat(COMMAND_PALETTE_RECENT_ID_MAX_CHARS + 1)));
        assert_eq!(
            recent.recent(),
            &["quit".to_string(), "theme-dark".to_string()],
            "无效输入不应改变列表"
        );
        for index in 0..COMMAND_PALETTE_RECENT_MAX + 3 {
            recent.record_recent(&format!("command-{index}"));
        }
        assert_eq!(recent.recent().len(), COMMAND_PALETTE_RECENT_MAX);
        assert_eq!(
            recent.recent()[0],
            format!("command-{}", COMMAND_PALETTE_RECENT_MAX + 2)
        );
        assert_eq!(
            recent.recent().last().map(String::as_str),
            Some("command-3"),
            "超过上限时截掉最旧的条目"
        );

        // 落盘 → 读回：脏数据在加载时清洗，合法列表原样往返。
        let dir = TempDir::new()?;
        let store = ConfigStore::new(dir.path());
        fs::write(
            store.config_path(),
            br#"{"command_palette":{"recent_command_ids":[" theme-dark ","theme-dark","","open-settings-general","open-settings-general"]}}"#,
        )?;
        let loaded = store.read()?;
        assert_eq!(
            loaded.command_palette.recent_command_ids,
            vec![
                "theme-dark".to_string(),
                "open-settings-general".to_string()
            ]
        );

        let mut config = AppConfig::default();
        config.command_palette.record_recent("theme-dark");
        config.command_palette.record_recent("toggle-sidebar");
        store.save(&config)?;
        let loaded = store.read()?;
        assert_eq!(
            loaded.command_palette.recent_command_ids,
            vec!["toggle-sidebar".to_string(), "theme-dark".to_string()]
        );
        Ok(())
    }

    #[test]
    fn split_pane_settings_default_clamp_and_roundtrip() -> TestResult {
        // 默认关闭、比例 0.5；旧版 config.json 没有字段时同样取默认值。
        let defaults = WorkbenchSettings::default();
        assert!(!defaults.split_open);
        assert!((defaults.split_ratio - WORKBENCH_SPLIT_RATIO_DEFAULT).abs() < f32::EPSILON);
        assert_eq!(defaults.split(), (false, WORKBENCH_SPLIT_RATIO_DEFAULT));
        let legacy: AppConfig = serde_json::from_str("{}")?;
        assert_eq!(
            legacy.workbench.split(),
            (false, WORKBENCH_SPLIT_RATIO_DEFAULT)
        );

        // 越界 / 非有限比例一律钳制到协议范围或回退默认值。
        for (input, expected) in [
            (-1.0, WORKBENCH_SPLIT_RATIO_MIN),
            (0.0, WORKBENCH_SPLIT_RATIO_MIN),
            (0.6, 0.6),
            (2.0, WORKBENCH_SPLIT_RATIO_MAX),
            (f32::NAN, WORKBENCH_SPLIT_RATIO_DEFAULT),
            (f32::INFINITY, WORKBENCH_SPLIT_RATIO_DEFAULT),
        ] {
            assert!(
                (clamp_split_ratio(input) - expected).abs() < f32::EPSILON,
                "{input}"
            );
        }
        let mut settings = WorkbenchSettings {
            split_open: true,
            split_ratio: 9.0,
            ..WorkbenchSettings::default()
        };
        settings.sanitize();
        assert!((settings.split_ratio - WORKBENCH_SPLIT_RATIO_MAX).abs() < f32::EPSILON);
        assert_eq!(settings.split(), (true, WORKBENCH_SPLIT_RATIO_MAX));

        // 写盘 → 读回：开关与合法比例原样保留，越界比例被 normalize 钳制。
        let dir = TempDir::new()?;
        let store = ConfigStore::new(dir.path());
        let mut config = AppConfig::default();
        config.workbench.set_split(true, 0.62);
        assert_eq!(config.workbench.split(), (true, 0.62));
        store.save(&config)?;
        let loaded = store.read()?;
        assert_eq!(loaded.workbench.split(), (true, 0.62));

        fs::write(
            store.config_path(),
            br#"{"workbench":{"split_open":true,"split_ratio":0.01}}"#,
        )?;
        let loaded = store.read()?;
        assert_eq!(loaded.workbench.split(), (true, WORKBENCH_SPLIT_RATIO_MIN));

        // 关闭分屏时保留上次比例，只把开关置回 false。
        config.workbench.set_split(false, 0.62);
        store.save(&config)?;
        let loaded = store.read()?;
        assert_eq!(loaded.workbench.split(), (false, 0.62));
        Ok(())
    }

    #[test]
    fn onboarding_defaults_fresh_and_back_compat_legacy_configs() -> TestResult {
        // 全新安装：默认配置明确要求展示首次引导。
        let fresh = AppConfig::default();
        assert_eq!(fresh.onboarding.completed, Some(false));
        assert!(!fresh.onboarding.is_completed());
        assert!(fresh.onboarding.should_show());

        // 旧版 config.json 没有 onboarding 字段：读出来视为已完成，不被引导拦住。
        let loaded: AppConfig = serde_json::from_str("{}")?;
        assert_eq!(loaded.onboarding.completed, None);
        assert!(loaded.onboarding.is_completed());
        assert!(!loaded.onboarding.should_show());

        let dir = TempDir::new()?;
        let store = ConfigStore::new(dir.path());
        fs::write(store.config_path(), br#"{"layout":{"sidebar_width":240}}"#)?;
        let legacy = store.read()?;
        assert!(legacy.onboarding.is_completed());
        assert!(!legacy.onboarding.should_show());
        assert_eq!(
            legacy.onboarding.completed,
            Some(true),
            "旧配置加载后应归一为显式已完成"
        );

        // 显式写 false 才展示；显式写 true / null 都按已完成处理。
        fs::write(
            store.config_path(),
            br#"{"onboarding":{"completed":false}}"#,
        )?;
        let showing = store.read()?;
        assert!(showing.onboarding.should_show());
        assert_eq!(showing.onboarding.completed, Some(false));

        fs::write(store.config_path(), br#"{"onboarding":{"completed":true}}"#)?;
        assert!(!store.read()?.onboarding.should_show());

        fs::write(store.config_path(), br#"{"onboarding":{"completed":null}}"#)?;
        let nulled = store.read()?;
        assert!(!nulled.onboarding.should_show());
        assert_eq!(nulled.onboarding.completed, Some(true));

        // 部分对象（空 onboarding）同样落到旧配置语义，不把用户困在引导里。
        fs::write(store.config_path(), br#"{"onboarding":{}}"#)?;
        assert!(!store.read()?.onboarding.should_show());
        Ok(())
    }

    #[test]
    fn onboarding_completed_and_skipped_helpers_persist() -> TestResult {
        let mut settings = OnboardingSettings::default();
        assert!(settings.should_show());
        settings.mark_completed();
        assert_eq!(settings.completed, Some(true));
        assert!(settings.is_completed());

        let mut skipped = OnboardingSettings::default();
        skipped.mark_skipped();
        assert_eq!(skipped.completed, Some(true), "跳过与完成同样结束引导");
        assert!(!skipped.should_show());

        skipped.reset();
        assert!(skipped.should_show());

        // 落盘 → 读回：未完成保持未完成，完成后不再弹出。
        let dir = TempDir::new()?;
        let store = ConfigStore::new(dir.path());
        let mut config = AppConfig::default();
        store.save(&config)?;
        let loaded = store.read()?;
        assert!(
            loaded.onboarding.should_show(),
            "全新安装落盘后仍应展示首次引导"
        );

        config.onboarding.mark_skipped();
        store.save(&config)?;
        let loaded = store.read()?;
        assert_eq!(loaded.onboarding.completed, Some(true));
        assert!(!loaded.onboarding.should_show());
        Ok(())
    }

    #[test]
    fn sidebar_nav_bot_groups_sanitize_and_roundtrip() -> TestResult {
        let dir = TempDir::new()?;
        let store = ConfigStore::new(dir.path());

        // 旧版配置没有 bot_groups / bot_group_members：空分组、Bot 照常可读。
        fs::write(
            store.config_path(),
            br#"{"sidebar_nav":{"bots":["Bot 1"]}}"#,
        )?;
        let loaded = store.read()?;
        assert!(loaded.sidebar_nav.bot_groups.is_empty());
        assert!(loaded.sidebar_nav.bot_group_members.is_empty());

        // 脏数据：名称裁剪 / 截断、空项与重复 id 丢弃、数量封顶；孤儿归属清掉。
        let long_name = "组".repeat(BOT_GROUP_NAME_MAX_CHARS + 10);
        let mut dirty: AppConfig = serde_json::from_str(&format!(
            r#"{{"sidebar_nav":{{
                "bots":["Bot 1","Bot 2"],
                "bot_groups":[
                    {{"id":" g1 ","name":"  研究  ","collapsed":true}},
                    {{"id":"g1","name":"重复"}},
                    {{"id":"","name":"无 id"}},
                    {{"id":"g2","name":"   "}},
                    {{"id":"g3","name":"{long_name}"}}
                ],
                "bot_group_members":{{
                    "Bot 1":"g1","Bot 2":"ghost","Ghost":"g1","Bot 1 ":"g3"
                }}
            }}}}"#
        ))?;
        dirty.normalize();
        let nav = &dirty.sidebar_nav;
        assert_eq!(nav.bot_groups.len(), 2, "重复 id / 空 id / 空名应被丢弃");
        assert_eq!(nav.bot_groups[0].id, "g1");
        assert_eq!(nav.bot_groups[0].name, "研究");
        assert!(nav.bot_groups[0].collapsed);
        assert_eq!(
            nav.bot_groups[1].name.chars().count(),
            BOT_GROUP_NAME_MAX_CHARS,
            "超长名称按字符截断"
        );
        assert_eq!(nav.bot_group_of("Bot 1"), Some("g1"));
        assert!(nav.bot_group_of("Bot 2").is_none(), "未知分组归属丢弃");
        assert_eq!(
            nav.bot_group_members.len(),
            1,
            "未知 Bot 与仅空白差异的重复键不产生孤儿"
        );

        let mut many: SidebarNavSettings = SidebarNavSettings::default();
        for index in 0..MAX_BOT_GROUPS + 5 {
            many.bot_groups.push(BotGroup {
                id: format!("g-{index}"),
                name: format!("组 {index}"),
                collapsed: false,
            });
        }
        many.sanitize();
        assert_eq!(many.bot_groups.len(), MAX_BOT_GROUPS);

        // 新建 / 重命名 / 折叠 / 移入移出 / 删除清理 / 路由往返。
        let mut config = AppConfig::default();
        let nav = &mut config.sidebar_nav;
        nav.add_bot();
        nav.add_bot();
        let Some(first) = nav.create_bot_group("  研究  ") else {
            panic!("新建分组");
        };
        assert_eq!(nav.bot_group(&first).map(|g| g.name.as_str()), Some("研究"));
        assert!(nav.create_bot_group("   ").is_none(), "空名不创建");
        let Some(second) = nav.create_bot_group("工作") else {
            panic!("第二个分组");
        };
        assert_ne!(first, second);
        assert!(nav.move_bot_to_group("Bot 1", Some(&first)));
        assert!(
            !nav.move_bot_to_group("Bot 1", Some(&first)),
            "重复移入无变化"
        );
        assert!(
            !nav.move_bot_to_group("Bot 1", Some("ghost")),
            "未知分组不写入"
        );
        assert!(
            !nav.move_bot_to_group("Ghost", Some(&first)),
            "未知 Bot 不写入"
        );
        assert!(nav.rename_bot_group(&first, "  深度研究  "));
        assert_eq!(
            nav.bot_group(&first).map(|g| g.name.as_str()),
            Some("深度研究")
        );
        assert!(!nav.rename_bot_group(&first, "  "), "空名不重命名");
        assert!(!nav.rename_bot_group("ghost", "x"));
        assert!(nav.toggle_bot_group_collapsed(&second));
        assert!(nav.bot_group(&second).is_some_and(|g| g.collapsed));
        assert!(nav.set_bot_group_collapsed(&second, false));
        assert!(!nav.set_bot_group_collapsed(&second, false));
        assert!(nav.move_bot_to_group("Bot 2", Some(&second)));

        store.save(&config)?;
        let loaded = store.read()?;
        assert_eq!(loaded.sidebar_nav.bot_groups, config.sidebar_nav.bot_groups);
        assert_eq!(
            loaded.sidebar_nav.bot_group_of("Bot 1"),
            Some(first.as_str())
        );
        assert_eq!(
            loaded.sidebar_nav.bot_group_of("Bot 2"),
            Some(second.as_str())
        );

        // 删除分组只清归属，Bot 本身保留并回到未分组。
        let nav = &mut config.sidebar_nav;
        assert!(nav.delete_bot_group(&first));
        assert!(!nav.delete_bot_group(&first), "重复删除无变化");
        assert_eq!(nav.bots.len(), 2);
        assert!(nav.bot_group_of("Bot 1").is_none());
        assert_eq!(nav.bot_group_of("Bot 2"), Some(second.as_str()));

        // 删除 Bot 连带清掉它的分组归属。
        nav.move_bot_to_group("Bot 1", Some(&second));
        nav.remove_bot("Bot 1");
        assert!(nav.bot_group_of("Bot 1").is_none());
        nav.remove_bot("Bot 2");
        assert!(nav.bot_group_members.is_empty());

        // 移出分组 + 重置清空全部结构与归属。
        let mut nav = SidebarNavSettings::default();
        nav.add_bot();
        let Some(group) = nav.create_bot_group("A") else {
            panic!("分组");
        };
        assert!(nav.move_bot_to_group("Bot 1", Some(&group)));
        assert!(nav.move_bot_to_group("Bot 1", None));
        assert!(!nav.move_bot_to_group("Bot 1", None), "已未分组时无变化");
        nav.move_bot_to_group("Bot 1", Some(&group));
        nav.reset_bot_groups();
        assert!(nav.bot_groups.is_empty());
        assert!(nav.bot_group_members.is_empty());
        assert_eq!(nav.bots, vec!["Bot 1".to_string()], "重置只清分组");
        Ok(())
    }

    #[test]
    fn sidebar_nav_bot_groups_members_roundtrip_through_config_file() -> TestResult {
        let dir = TempDir::new()?;
        let store = ConfigStore::new(dir.path());
        let mut config = AppConfig::default();
        config.sidebar_nav.add_bot();
        config.sidebar_nav.add_bot();
        let Some(id) = config.sidebar_nav.create_bot_group("设计") else {
            panic!("分组");
        };
        config.sidebar_nav.move_bot_to_group("Bot 2", Some(&id));
        store.save(&config)?;

        let loaded = store.read()?;
        assert_eq!(loaded.sidebar_nav.bot_groups.len(), 1);
        assert_eq!(loaded.sidebar_nav.bot_groups[0].name, "设计");
        assert!(!loaded.sidebar_nav.bot_groups[0].collapsed);
        assert_eq!(loaded.sidebar_nav.bot_group_of("Bot 2"), Some(id.as_str()));
        assert!(loaded.sidebar_nav.bot_group_of("Bot 1").is_none());
        Ok(())
    }

    #[test]
    fn workbench_header_tools_default_toggle_sanitize_and_roundtrip() -> TestResult {
        let mut settings = WorkbenchSettings::default();
        assert!(settings.header_tools_is_default());
        assert!(settings.header_tool_visible(WorkbenchHeaderTool::Board));
        assert!(settings.header_tool_visible(WorkbenchHeaderTool::Files));

        settings.set_header_tool_visible(WorkbenchHeaderTool::Board, false);
        settings.set_header_tool_visible(WorkbenchHeaderTool::Board, false);
        assert!(!settings.header_tool_visible(WorkbenchHeaderTool::Board));
        assert!(!settings.header_tools_is_default());

        settings
            .header_tools_hidden
            .push(WorkbenchHeaderTool::Board);
        settings.sanitize();
        assert_eq!(
            settings.header_tools_hidden,
            vec![WorkbenchHeaderTool::Board]
        );

        let dir = TempDir::new()?;
        let store = ConfigStore::new(dir.path());
        let config = AppConfig {
            workbench: settings,
            ..AppConfig::default()
        };
        store.save(&config)?;
        let loaded = store.read()?;
        assert!(!loaded
            .workbench
            .header_tool_visible(WorkbenchHeaderTool::Board));
        assert!(loaded
            .workbench
            .header_tool_visible(WorkbenchHeaderTool::Files));

        let mut reset = loaded.workbench;
        reset.reset_header_tools();
        assert!(reset.header_tools_is_default());
        Ok(())
    }
}
