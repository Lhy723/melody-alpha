//! 「MCP 服务器」设置页：用户自建 stdio / http / sse MCP Server 的列表、添加、
//! 编辑、删除与启停。
//!
//! 启用的条目会随 `AppState` 配置落盘，并由工作台推给引擎
//! （`EngineCmd::SetMcpServers`），在新建 ACP 会话时与插件桥 `melody` 一起注入
//! `session/new` 的 `mcpServers`。
//!
//! 页面状态与校验逻辑拆成不依赖 GPUI 的纯数据模型（[`McpServerDraft`]、
//! [`validate_draft`]、[`save_draft`] 等），便于单测覆盖解析与 sanitize 行为。

use std::collections::BTreeMap;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState, Textarea, TextareaState},
    switch::Switch,
    v_flex, ActiveTheme as _, Disableable as _, Icon, Sizable as _,
};
use gpui_kit::*;
use melody_core::config::{
    McpServerSettings, McpServerTransport, MAX_MCP_SERVERS, MCP_SERVER_NAME_MAX_CHARS,
};

use crate::app_state::AppState;
use crate::mcp_probe::{
    McpProbeHub, McpProbeState, ProbeReport, ProbeStatus, DEFAULT_PROBE_TIMEOUT,
};
use crate::motion::{animated_fade, transition_id};
use crate::services::AppServices;
use crate::settings::{
    hint_line, setting_row, settings_group, settings_segmented, SETTINGS_CAPTION_FONT_SIZE,
    SETTINGS_CAPTION_LINE_HEIGHT, SETTINGS_CODE_FONT_SIZE, SETTINGS_CODE_LINE_HEIGHT,
    SETTINGS_HINT_FONT_SIZE, SETTINGS_HINT_LINE_HEIGHT, SETTINGS_PAGE_GAP, SETTINGS_ROW_FONT_SIZE,
    SETTINGS_ROW_LINE_HEIGHT,
};
use crate::theme_bridge::{WEIGHT_MEDIUM, WEIGHT_SEMIBOLD};

/// 插件桥保留的 MCP Server 名称。
pub const RESERVED_MCP_SERVER_NAME: &str = "melody";

/// MCP Server 编辑草稿（纯数据，页面与单测共用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerDraft {
    /// 稳定 id；新建时自动分配，编辑已有条目时保持不变。
    pub id: String,
    /// 展示名（同时作为 ACP 侧 server 名称）。
    pub name: String,
    /// 传输方式。
    pub transport: McpServerTransport,
    /// 启动命令（仅 stdio）。
    pub command: String,
    /// 命令参数文本（仅 stdio，按 shell 规则分词）。
    pub args_text: String,
    /// 环境变量文本（仅 stdio，每行 `KEY=VALUE`）。
    pub env_text: String,
    /// 远程地址（仅 http / sse）。
    pub url: String,
    /// 是否注入新会话。
    pub enabled: bool,
    /// 正在编辑的已有条目 id；新建时为 `None`。
    pub editing: Option<String>,
}

impl McpServerDraft {
    /// 为新建条目生成草稿：自动分配未占用的 `mcp-N` id。
    pub fn new(servers: &[McpServerSettings]) -> Self {
        Self {
            id: next_server_id(servers),
            name: String::new(),
            transport: McpServerTransport::Stdio,
            command: String::new(),
            args_text: String::new(),
            env_text: String::new(),
            url: String::new(),
            enabled: true,
            editing: None,
        }
    }

    /// 从已有条目生成编辑草稿。
    pub fn from_server(server: &McpServerSettings) -> Self {
        Self {
            id: server.id.clone(),
            name: server.name.clone(),
            transport: server.transport,
            command: server.command.clone(),
            args_text: format_args(&server.args),
            env_text: format_env(&server.env),
            url: server.url.clone(),
            enabled: server.enabled,
            editing: Some(server.id.clone()),
        }
    }
}

/// 列表行展示用的摘要（纯数据）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerSummary {
    /// 稳定 id。
    pub id: String,
    /// 展示名。
    pub name: String,
    /// 传输方式。
    pub transport: McpServerTransport,
    /// 启动命令 + 参数，或远程地址。
    pub endpoint: String,
    /// 是否注入新会话。
    pub enabled: bool,
}

/// 把配置列表转成列表行摘要。
pub fn server_summaries(servers: &[McpServerSettings]) -> Vec<McpServerSummary> {
    servers
        .iter()
        .map(|server| McpServerSummary {
            id: server.id.clone(),
            name: server.name.clone(),
            transport: server.transport,
            endpoint: match server.transport {
                McpServerTransport::Stdio => format_command(&server.command, &server.args),
                McpServerTransport::Http | McpServerTransport::Sse => server.url.clone(),
            },
            enabled: server.enabled,
        })
        .collect()
}

/// 分配下一个未占用的 `mcp-N` id。
pub fn next_server_id(servers: &[McpServerSettings]) -> String {
    let mut index = 1usize;
    loop {
        let candidate = format!("mcp-{index}");
        if !servers.iter().any(|server| server.id == candidate) {
            return candidate;
        }
        index += 1;
    }
}

/// 按 shell 规则把一行命令拆成词：空白分词、引号保留空格、反斜杠转义下一个字符。
///
/// 引号未闭合时返回中文错误，避免把半截参数静默塞给 Agent。
pub fn split_command(line: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut has_word = false;
    let mut quote: Option<char> = None;
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        match quote {
            Some(active) => {
                if ch == active {
                    quote = None;
                } else if ch == '\\' && active == '"' {
                    if let Some(next) = chars.next() {
                        word.push(next);
                    } else {
                        return Err("参数里的引号未闭合".to_string());
                    }
                } else {
                    word.push(ch);
                }
            }
            None => match ch {
                '"' | '\'' => {
                    quote = Some(ch);
                    has_word = true;
                }
                '\\' => {
                    if let Some(next) = chars.next() {
                        word.push(next);
                        has_word = true;
                    } else {
                        return Err("参数里的反斜杠未转义完整".to_string());
                    }
                }
                ch if ch.is_whitespace() => {
                    if has_word {
                        words.push(std::mem::take(&mut word));
                        has_word = false;
                    }
                }
                ch => {
                    word.push(ch);
                    has_word = true;
                }
            },
        }
    }
    if quote.is_some() {
        return Err("参数里的引号未闭合".to_string());
    }
    if has_word {
        words.push(word);
    }
    Ok(words)
}

/// 解析参数文本（空文本 = 无参数）。
pub fn parse_args(text: &str) -> Result<Vec<String>, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    split_command(trimmed)
}

/// 解析环境变量文本：每行 `KEY=VALUE`，空行与 `#` 注释忽略。
pub fn parse_env(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut env = BTreeMap::new();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!("第 {} 行环境变量缺少 `=`：{line}", index + 1));
        };
        let key = key.trim();
        if key.is_empty() {
            return Err(format!("第 {} 行环境变量缺少名称", index + 1));
        }
        env.insert(key.to_string(), value.trim().to_string());
    }
    Ok(env)
}

/// 把参数列表格式化成可再次解析的一行文本。
pub fn format_args(args: &[String]) -> String {
    args.iter()
        .map(|arg| quote_word(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

/// 把环境变量格式化成每行 `KEY=VALUE` 的文本。
pub fn format_env(env: &BTreeMap<String, String>) -> String {
    env.iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 列表里展示的命令行（可读优先，不做过度转义）。
fn format_command(command: &str, args: &[String]) -> String {
    if args.is_empty() {
        command.to_string()
    } else {
        format!("{command} {}", args.join(" "))
    }
}

/// 需要时给参数加引号，保证 [`format_args`] → [`parse_args`] 往返一致。
fn quote_word(word: &str) -> String {
    if !word.is_empty()
        && word
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || "_./:@=+-".contains(ch))
    {
        return word.to_string();
    }
    let mut quoted = String::with_capacity(word.len() + 2);
    quoted.push('"');
    for ch in word.chars() {
        match ch {
            '"' | '\\' => {
                quoted.push('\\');
                quoted.push(ch);
            }
            _ => quoted.push(ch),
        }
    }
    quoted.push('"');
    quoted
}

/// 校验草稿并转成可落盘的 [`McpServerSettings`]；失败返回中文原因。
pub fn validate_draft(
    draft: &McpServerDraft,
    servers: &[McpServerSettings],
) -> Result<McpServerSettings, String> {
    let name = draft.name.trim().to_string();
    if name.is_empty() {
        return Err("MCP Server 名称不能为空".to_string());
    }
    if name.chars().count() > MCP_SERVER_NAME_MAX_CHARS {
        return Err(format!(
            "MCP Server 名称最多 {MCP_SERVER_NAME_MAX_CHARS} 个字符"
        ));
    }
    if name == RESERVED_MCP_SERVER_NAME {
        return Err(format!(
            "名称 `{RESERVED_MCP_SERVER_NAME}` 保留给插件桥，请换一个名称"
        ));
    }
    let editing = draft.editing.as_deref();
    if let Some(existing) = editing {
        if !servers.iter().any(|server| server.id == existing) {
            return Err(format!("MCP Server `{existing}` 不存在"));
        }
    }
    let id = editing.map(str::to_string).unwrap_or_else(|| {
        let trimmed = draft.id.trim();
        if trimmed.is_empty() {
            next_server_id(servers)
        } else {
            trimmed.to_string()
        }
    });
    if servers
        .iter()
        .any(|server| server.id == id && editing != Some(server.id.as_str()))
    {
        return Err(format!("id `{id}` 已被其他 MCP Server 使用"));
    }
    if servers
        .iter()
        .any(|server| server.name == name && editing != Some(server.id.as_str()))
    {
        return Err(format!("名称 `{name}` 已被其他 MCP Server 使用"));
    }

    let mut server = McpServerSettings {
        id,
        name,
        transport: draft.transport,
        command: String::new(),
        args: Vec::new(),
        env: BTreeMap::new(),
        url: String::new(),
        enabled: draft.enabled,
    };
    match draft.transport {
        McpServerTransport::Stdio => {
            let command = draft.command.trim().to_string();
            if command.is_empty() {
                return Err("stdio 服务器必须填写启动命令".to_string());
            }
            server.command = command;
            server.args = parse_args(&draft.args_text)?;
            server.env = parse_env(&draft.env_text)?;
        }
        McpServerTransport::Http | McpServerTransport::Sse => {
            let url = draft.url.trim().to_string();
            if url.is_empty() {
                return Err(format!("{} 服务器必须填写 url", draft.transport.as_str()));
            }
            server.url = url;
        }
    }
    server.validate()?;
    Ok(server)
}

/// 保存草稿到配置列表；返回是否真的发生了变化。
pub fn save_draft(
    servers: &mut Vec<McpServerSettings>,
    draft: &McpServerDraft,
) -> Result<bool, String> {
    let server = validate_draft(draft, servers)?;
    match draft.editing.as_deref() {
        Some(existing) => {
            let Some(slot) = servers.iter_mut().find(|item| item.id == existing) else {
                return Err(format!("MCP Server `{existing}` 不存在"));
            };
            if *slot == server {
                return Ok(false);
            }
            *slot = server;
            Ok(true)
        }
        None => {
            if servers.len() >= MAX_MCP_SERVERS {
                return Err(format!("最多 {MAX_MCP_SERVERS} 个 MCP Server"));
            }
            servers.push(server);
            Ok(true)
        }
    }
}

/// 删除指定 id 的条目；返回是否真的删除了。
pub fn delete_server(servers: &mut Vec<McpServerSettings>, id: &str) -> Result<bool, String> {
    let Some(index) = servers.iter().position(|server| server.id == id) else {
        return Err(format!("MCP Server `{id}` 不存在"));
    };
    servers.remove(index);
    Ok(true)
}

/// 启用 / 禁用指定 id 的条目；返回是否真的发生了变化。
pub fn toggle_server(
    servers: &mut [McpServerSettings],
    id: &str,
    enabled: bool,
) -> Result<bool, String> {
    let Some(server) = servers.iter_mut().find(|server| server.id == id) else {
        return Err(format!("MCP Server `{id}` 不存在"));
    };
    if server.enabled == enabled {
        return Ok(false);
    }
    server.enabled = enabled;
    Ok(true)
}

/// 编辑器里的输入控件集合。
struct McpEditorInputs {
    id: String,
    editing: Option<String>,
    name: Entity<InputState>,
    transport: McpServerTransport,
    command: Entity<InputState>,
    args: Entity<TextareaState>,
    env: Entity<TextareaState>,
    url: Entity<InputState>,
    enabled: bool,
}

/// 「MCP 服务器」设置页。
pub struct McpPage {
    app_state: Entity<AppState>,
    editor: Option<McpEditorInputs>,
    error: Option<SharedString>,
    notice: Option<SharedString>,
    /// 壳层持有的探测状态中心（首次渲染 / 点击时惰性解析）。
    probe_hub: Option<Entity<McpProbeHub>>,
    /// 观察探测状态中心：后台结果到达时重绘本页。
    _probe_subscription: Option<Subscription>,
    /// 编辑器草稿校验失败时的提示（测试连接按钮单独一行）。
    editor_probe_error: Option<SharedString>,
    _app_state_observation: Subscription,
}

impl McpPage {
    /// 构造页面并订阅配置变化。
    pub fn new(app_state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let app_state_observation = cx.observe(&app_state, |_, _, cx| cx.notify());
        Self {
            app_state,
            editor: None,
            error: None,
            notice: None,
            probe_hub: None,
            _probe_subscription: None,
            editor_probe_error: None,
            _app_state_observation: app_state_observation,
        }
    }

    fn settings(&self, cx: &App) -> Vec<McpServerSettings> {
        self.app_state.read(cx).config_snapshot().mcp_servers
    }

    /// 取得壳层的探测状态中心并订阅它；壳层尚未注册时退回页面私有实例。
    fn probe_hub(&mut self, cx: &mut Context<Self>) -> Entity<McpProbeHub> {
        if let Some(hub) = &self.probe_hub {
            return hub.clone();
        }
        let hub = AppServices::get(cx)
            .and_then(|services| services.shell_entity())
            .map(|shell| shell.read(cx).mcp_probe_hub())
            .unwrap_or_else(|| cx.new(|_| McpProbeHub::new()));
        self._probe_subscription = Some(cx.observe(&hub, |_, _, cx| cx.notify()));
        self.probe_hub = Some(hub.clone());
        hub
    }

    fn probe_state(&self, id: &str, cx: &App) -> Option<McpProbeState> {
        self.probe_hub
            .as_ref()
            .and_then(|hub| hub.read(cx).state(id).cloned())
    }

    fn start_probe(&mut self, server: McpServerSettings, cx: &mut Context<Self>) {
        let hub = self.probe_hub(cx);
        hub.update(cx, |hub, cx| {
            hub.start(server, DEFAULT_PROBE_TIMEOUT, cx);
        });
        cx.notify();
    }

    fn start_probe_keyed(
        &mut self,
        key: String,
        server: McpServerSettings,
        cx: &mut Context<Self>,
    ) {
        let hub = self.probe_hub(cx);
        hub.update(cx, |hub, cx| {
            hub.start_keyed(key, server, DEFAULT_PROBE_TIMEOUT, cx);
        });
        cx.notify();
    }

    /// 列表行「测试连接」：使用已保存的服务器配置。
    fn test_server(&mut self, id: &str, cx: &mut Context<Self>) {
        let servers = self.settings(cx);
        let Some(server) = servers.into_iter().find(|server| server.id == id) else {
            self.error = Some(SharedString::from(format!("MCP Server `{id}` 不存在")));
            self.notice = None;
            cx.notify();
            return;
        };
        self.start_probe(server, cx);
    }

    /// 编辑器「测试连接」：先按当前草稿校验，再探测（无需先保存）。
    fn test_editor(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.draft_from_inputs(cx) else {
            return;
        };
        let servers = self.settings(cx);
        let key = editor_probe_key(&draft.id);
        match validate_draft(&draft, &servers) {
            Ok(server) => {
                self.editor_probe_error = None;
                self.start_probe_keyed(key, server, cx);
            }
            Err(message) => {
                self.editor_probe_error = Some(SharedString::from(message));
                self.clear_probe(&key, cx);
                cx.notify();
            }
        }
    }

    fn clear_probe(&mut self, id: &str, cx: &mut App) {
        if let Some(hub) = &self.probe_hub {
            hub.update(cx, |hub, _| hub.clear(id));
        }
    }

    fn open_editor(&mut self, draft: McpServerDraft, window: &mut Window, cx: &mut Context<Self>) {
        let McpServerDraft {
            id,
            name,
            transport,
            command,
            args_text,
            env_text,
            url,
            enabled,
            editing,
        } = draft;
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("展示名，例如 Files")
                .default_value(name)
        });
        let command = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("启动命令，例如 npx")
                .default_value(command)
        });
        let args = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx).placeholder(
                "参数（按 shell 规则分词，例如 -y @modelcontextprotocol/server-filesystem）",
            );
            if !args_text.is_empty() {
                state.set_value(args_text, window, cx);
            }
            state
        });
        let env = cx.new(|cx| {
            let mut state =
                TextareaState::new(window, cx).placeholder("环境变量，每行 KEY=VALUE（可选）");
            if !env_text.is_empty() {
                state.set_value(env_text, window, cx);
            }
            state
        });
        let url = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("远程地址，例如 https://example.com/mcp")
                .default_value(url)
        });
        self.editor = Some(McpEditorInputs {
            id,
            editing,
            name,
            transport,
            command,
            args,
            env,
            url,
            enabled,
        });
        self.error = None;
        self.notice = None;
        self.editor_probe_error = None;
        if let Some(editor) = self.editor.as_ref() {
            let key = editor_probe_key(&editor.id);
            if let Some(hub) = &self.probe_hub {
                hub.update(cx, |hub, _| hub.clear(&key));
            }
        }
        cx.notify();
    }

    fn draft_from_inputs(&self, cx: &App) -> Option<McpServerDraft> {
        let editor = self.editor.as_ref()?;
        Some(McpServerDraft {
            id: editor.id.clone(),
            name: editor.name.read(cx).value().to_string(),
            transport: editor.transport,
            command: editor.command.read(cx).value().to_string(),
            args_text: editor.args.read(cx).value().to_string(),
            env_text: editor.env.read(cx).value().to_string(),
            url: editor.url.read(cx).value().to_string(),
            enabled: editor.enabled,
            editing: editor.editing.clone(),
        })
    }

    fn start_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let servers = self.settings(cx);
        let draft = McpServerDraft::new(&servers);
        self.open_editor(draft, window, cx);
    }

    fn start_edit(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let servers = self.settings(cx);
        let Some(server) = servers.iter().find(|server| server.id == id) else {
            self.error = Some(SharedString::from(format!("MCP Server `{id}` 不存在")));
            self.notice = None;
            cx.notify();
            return;
        };
        let draft = McpServerDraft::from_server(server);
        self.open_editor(draft, window, cx);
    }

    fn cancel_editor(&mut self, cx: &mut Context<Self>) {
        if let Some(editor) = self.editor.take() {
            self.clear_probe(&editor_probe_key(&editor.id), cx);
        }
        self.error = None;
        self.notice = None;
        self.editor_probe_error = None;
        cx.notify();
    }

    fn save_editor(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.draft_from_inputs(cx) else {
            return;
        };
        let mut config = self.app_state.read(cx).config_snapshot();
        let clear_id = draft.editing.clone().unwrap_or_else(|| draft.id.clone());
        let clear_editor_key = editor_probe_key(&draft.id);
        match save_draft(&mut config.mcp_servers, &draft) {
            Ok(changed) => {
                if changed {
                    self.app_state
                        .update(cx, |state, cx| state.replace_config(config, cx));
                    self.clear_probe(&clear_id, cx);
                }
                self.clear_probe(&clear_editor_key, cx);
                self.editor = None;
                self.error = None;
                self.editor_probe_error = None;
                self.notice = Some(SharedString::from(if draft.editing.is_some() {
                    "已保存 MCP Server"
                } else {
                    "已添加 MCP Server"
                }));
            }
            Err(message) => {
                self.error = Some(SharedString::from(message));
                self.notice = None;
            }
        }
        cx.notify();
    }

    fn delete(&mut self, id: &str, cx: &mut Context<Self>) {
        let mut config = self.app_state.read(cx).config_snapshot();
        match delete_server(&mut config.mcp_servers, id) {
            Ok(true) => {
                self.app_state
                    .update(cx, |state, cx| state.replace_config(config, cx));
                if self
                    .editor
                    .as_ref()
                    .is_some_and(|editor| editor.editing.as_deref() == Some(id))
                {
                    self.editor = None;
                    self.clear_probe(&editor_probe_key(id), cx);
                }
                self.clear_probe(id, cx);
                self.error = None;
                self.notice = Some(SharedString::from("已删除 MCP Server"));
            }
            Ok(false) => {
                self.error = None;
                self.notice = None;
            }
            Err(message) => {
                self.error = Some(SharedString::from(message));
                self.notice = None;
            }
        }
        cx.notify();
    }

    fn toggle(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) {
        let mut config = self.app_state.read(cx).config_snapshot();
        match toggle_server(&mut config.mcp_servers, id, enabled) {
            Ok(true) => {
                self.app_state
                    .update(cx, |state, cx| state.replace_config(config, cx));
                self.error = None;
                self.notice = Some(SharedString::from(if enabled {
                    "已启用 MCP Server，新会话生效"
                } else {
                    "已停用 MCP Server，新会话生效"
                }));
            }
            Ok(false) => {
                self.error = None;
            }
            Err(message) => {
                self.error = Some(SharedString::from(message));
                self.notice = None;
            }
        }
        cx.notify();
    }

    fn set_transport(&mut self, transport: McpServerTransport, cx: &mut Context<Self>) {
        if let Some(editor) = self.editor.as_mut() {
            editor.transport = transport;
            self.error = None;
            cx.notify();
        }
    }

    fn set_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if let Some(editor) = self.editor.as_mut() {
            editor.enabled = enabled;
            cx.notify();
        }
    }

    fn render_server_row(
        &self,
        summary: &McpServerSummary,
        motion_enabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let danger = theme.danger;
        let success = theme.success;

        let probe = self.probe_state(&summary.id, cx);
        let running = matches!(probe, Some(McpProbeState::Running));

        let toggle = {
            let id = summary.id.clone();
            let page = cx.entity().downgrade();
            Switch::new(SharedString::from(format!("mcp-enabled-{}", summary.id)))
                .checked(summary.enabled)
                .tooltip("关闭后保留配置，但不会注入新会话")
                .on_change(move |checked, _, cx| {
                    let checked = *checked;
                    let id = id.clone();
                    let _ = page.update(cx, |page, cx| page.toggle(&id, checked, cx));
                })
        };
        let test = {
            let id = summary.id.clone();
            let page = cx.entity().downgrade();
            Button::new(SharedString::from(format!("mcp-test-{}", summary.id)))
                .label(if running {
                    "测试中…"
                } else {
                    "测试连接"
                })
                .tooltip("测试连接：stdio 启动服务器，http / SSE 连接远程地址并请求 initialize 与 tools/list")
                .small()
                .disabled(running)
                .on_click(move |_, _, cx| {
                    let id = id.clone();
                    let _ = page.update(cx, |page, cx| page.test_server(&id, cx));
                })
        };
        let edit = {
            let id = summary.id.clone();
            let page = cx.entity().downgrade();
            Button::new(SharedString::from(format!("mcp-edit-{}", summary.id)))
                .label("编辑")
                .small()
                .on_click(move |_, window, cx| {
                    let id = id.clone();
                    let _ = page.update(cx, |page, cx| page.start_edit(&id, window, cx));
                })
        };
        let delete = {
            let id = summary.id.clone();
            let page = cx.entity().downgrade();
            Button::new(SharedString::from(format!("mcp-delete-{}", summary.id)))
                .label("删除")
                .ghost()
                .small()
                .text_color(danger)
                .on_click(move |_, _, cx| {
                    let id = id.clone();
                    let _ = page.update(cx, |page, cx| page.delete(&id, cx));
                })
        };

        let mono = theme.mono_font_family.clone();
        let mut badges = h_flex().gap(px(8.)).items_center().child(
            div()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(crate::ui::RADIUS_SM))
                .bg(theme
                    .muted
                    .alpha(if theme.mode.is_dark() { 0.45 } else { 0.55 }))
                .font_family(mono)
                .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                .font_weight(FontWeight(WEIGHT_MEDIUM))
                .text_color(muted)
                .child(summary.transport.as_str()),
        );
        // 对齐 Kettu `.ui-ss-badge[data-tone='ok']`：6px 圆点 + 文本，无多余描边胶囊。
        let (dot_color, status_label, status_text_color) = if summary.enabled {
            (success, "已启用", theme.foreground)
        } else {
            (muted, "已停用", muted)
        };
        badges = badges.child(
            h_flex()
                .items_center()
                .gap(px(5.))
                .child(div().size(px(6.)).rounded_full().bg(dot_color))
                .child(
                    div()
                        .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                        .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_MEDIUM))
                        .text_color(status_text_color)
                        .child(status_label),
                ),
        );

        let info = v_flex()
            .flex_1()
            .min_w_0()
            .gap(px(2.))
            .child(
                h_flex()
                    .gap(px(8.))
                    .items_center()
                    .child(
                        div()
                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                            .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                            .child(summary.name.clone()),
                    )
                    .child(badges),
            )
            .child(
                div()
                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                    .text_color(muted)
                    .child(format!("{} · {}", summary.endpoint, summary.id)),
            );

        let top = h_flex()
            .w_full()
            .gap(px(12.))
            .items_center()
            .child(
                div()
                    .size(px(20.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(IconName::Wrench).size_4().text_color(muted)),
            )
            .child(info)
            .child(toggle)
            .child(test)
            .child(edit)
            .child(delete);
        // 已在 settings_group 卡片内：对齐 Kettu bot-mcp-tools.tsx，去掉多余的嵌套卡片描边。
        let _ = border;
        let mut card = v_flex().w_full().gap(px(8.)).child(top);
        if let Some(state) = probe {
            card = card.child(self.render_probe_state(&summary.id, &state, motion_enabled, cx));
        }
        card.into_any_element()
    }

    /// 渲染单个服务器的探测状态：运行中 / 成功（含工具列表）/ 失败。
    fn render_probe_state(
        &self,
        id: &str,
        state: &McpProbeState,
        motion_enabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let success = theme.success;
        let danger = theme.danger;
        let mono = theme.mono_font_family.clone();

        match state {
            McpProbeState::Running => {
                let running = h_flex()
                    .w_full()
                    .gap(px(6.))
                    .items_center()
                    .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(muted))
                    .child(
                        div()
                            .text_size(px(SETTINGS_HINT_FONT_SIZE))
                            .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                            .text_color(muted)
                            .child("测试中…正在连接服务器并请求 tools/list"),
                    );
                animated_fade(
                    transition_id("mcp-probe", &format!("{id}:running"), 0),
                    motion_enabled,
                    running,
                )
            }
            McpProbeState::Finished(report) => {
                let status_key = probe_status_key(report);
                let key = format!(
                    "{id}:{status_key}:{}:{}:{}",
                    report.elapsed_ms,
                    report.total_tools,
                    report.tools.len()
                );
                let mut content = v_flex().w_full().gap(px(6.));
                let (color, text) = match report.status {
                    ProbeStatus::Connected => (
                        success,
                        format!("{} · 耗时 {} ms", report.status_text(), report.elapsed_ms),
                    ),
                    ProbeStatus::Failed => (
                        danger,
                        format!("{} · 耗时 {} ms", report.status_text(), report.elapsed_ms),
                    ),
                };
                content = content.child(
                    div()
                        .text_size(px(SETTINGS_HINT_FONT_SIZE))
                        .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                        .text_color(color)
                        .child(text),
                );
                if report.is_connected() {
                    if let Some(protocol) = report
                        .protocol_version
                        .as_deref()
                        .filter(|protocol| !protocol.is_empty())
                    {
                        content = content.child(
                            div()
                                .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                .text_color(muted)
                                .child(format!("协议版本：{protocol}")),
                        );
                    }
                    if report.tools.is_empty() {
                        content = content.child(
                            div()
                                .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                .text_color(muted)
                                .child("服务器没有声明任何工具"),
                        );
                    } else {
                        let mut list = v_flex()
                            .w_full()
                            .gap(px(4.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(border)
                            .px(px(8.))
                            .py(px(6.));
                        for tool in &report.tools {
                            let mut row = h_flex().w_full().gap(px(8.)).items_start().child(
                                div()
                                    .flex_shrink_0()
                                    .font_family(mono.clone())
                                    .text_size(px(SETTINGS_CODE_FONT_SIZE))
                                    .line_height(px(SETTINGS_CODE_LINE_HEIGHT))
                                    .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                                    .child(tool.name.clone()),
                            );
                            if !tool.description.is_empty() {
                                row = row.child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                        .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                        .text_color(muted)
                                        .child(tool.description.clone()),
                                );
                            }
                            list = list.child(row);
                        }
                        content = content.child(list);
                        let list_truncated =
                            report.has_more_tools || report.tools.len() < report.total_tools;
                        if list_truncated {
                            let note = if report.has_more_tools
                                && report.tools.len() < report.total_tools
                            {
                                format!(
                                    "已获取 {} 个工具，服务器还有更多分页未拉取（仅展示前 {} 个）",
                                    report.total_tools,
                                    report.tools.len()
                                )
                            } else if report.has_more_tools {
                                format!(
                                    "已获取 {} 个工具，服务器还有更多分页未拉取",
                                    report.total_tools
                                )
                            } else {
                                format!(
                                    "共 {} 个工具，仅展示前 {} 个",
                                    report.total_tools,
                                    report.tools.len()
                                )
                            };
                            content = content.child(
                                div()
                                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                    .text_color(muted)
                                    .child(note),
                            );
                        } else if report.tool_text_truncated {
                            content = content.child(
                                div()
                                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                    .text_color(muted)
                                    .child("部分工具名称或描述已截断"),
                            );
                        }
                    }
                }
                animated_fade(transition_id("mcp-probe", &key, 0), motion_enabled, content)
            }
        }
    }

    fn render_editor(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let editor = self.editor.as_ref()?;
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let danger = theme.danger;
        let mono = theme.mono_font_family.clone();
        let motion_enabled = crate::motion::motion_enabled(cx);
        let editor_key = editor_probe_key(&editor.id);
        let running = self
            .probe_hub
            .as_ref()
            .is_some_and(|hub| hub.read(cx).is_running(&editor_key));
        let editor_probe = self.probe_state(&editor_key, cx);

        let title = if editor.editing.is_some() {
            format!("编辑 MCP Server · {}", editor.id)
        } else {
            format!("新建 MCP Server · {}", editor.id)
        };

        let transports = [
            McpServerTransport::Stdio,
            McpServerTransport::Http,
            McpServerTransport::Sse,
        ];
        let selected = transports
            .iter()
            .position(|candidate| *candidate == editor.transport)
            .unwrap_or(0);
        let transport_options = transports
            .iter()
            .map(|transport| SharedString::from(transport.as_str()))
            .collect();
        let page_t = cx.entity().downgrade();
        let transport_tabs = settings_segmented(
            "mcp-editor-transport",
            transport_options,
            selected,
            move |index, _, cx| {
                let transport = transports.get(index).copied().unwrap_or_default();
                let _ = page_t.update(cx, |this, cx| this.set_transport(transport, cx));
            },
            cx,
        );

        let enabled_switch = {
            let page = cx.entity().downgrade();
            Switch::new("mcp-editor-enabled")
                .checked(editor.enabled)
                .on_change(move |checked, _, cx| {
                    let checked = *checked;
                    let _ = page.update(cx, |page, cx| page.set_enabled(checked, cx));
                })
        };

        let mut content = v_flex()
            .w_full()
            .gap(px(10.))
            .child(
                div()
                    .text_size(px(SETTINGS_ROW_FONT_SIZE))
                    .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                    .child(title),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(SETTINGS_HINT_FONT_SIZE))
                            .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                            .text_color(muted)
                            .child("名称"),
                    )
                    .child(Input::new(&editor.name).small()),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(SETTINGS_HINT_FONT_SIZE))
                            .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                            .text_color(muted)
                            .child("传输方式"),
                    )
                    .child(transport_tabs),
            );

        match editor.transport {
            McpServerTransport::Stdio => {
                content = content
                    .child(
                        v_flex()
                            .w_full()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                    .text_color(muted)
                                    .child("启动命令"),
                            )
                            .child(Input::new(&editor.command).small()),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                    .text_color(muted)
                                    .child("参数"),
                            )
                            .child(
                                Textarea::new(&editor.args)
                                    .h(px(72.))
                                    .w_full()
                                    .font_family(mono.clone())
                                    .text_size(px(SETTINGS_CODE_FONT_SIZE))
                                    .line_height(px(SETTINGS_CODE_LINE_HEIGHT)),
                            ),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                    .text_color(muted)
                                    .child("环境变量（每行 KEY=VALUE）"),
                            )
                            .child(
                                Textarea::new(&editor.env)
                                    .h(px(72.))
                                    .w_full()
                                    .font_family(mono)
                                    .text_size(px(SETTINGS_CODE_FONT_SIZE))
                                    .line_height(px(SETTINGS_CODE_LINE_HEIGHT)),
                            ),
                    );
            }
            McpServerTransport::Http | McpServerTransport::Sse => {
                content = content.child(
                    v_flex()
                        .w_full()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                .text_color(muted)
                                .child("远程地址"),
                        )
                        .child(Input::new(&editor.url).small()),
                );
                if editor.transport == McpServerTransport::Sse {
                    content = content.child(hint_line(
                        "旧版 HTTP+SSE：测试连接会先打开 SSE 事件流等待 endpoint 事件，再通过 POST 发送 initialize 与 tools/list",
                        muted,
                    ));
                }
            }
        }

        if let Some(error) = self.editor_probe_error.clone() {
            content = content.child(hint_line(error, danger));
        }
        if let Some(state) = editor_probe {
            content =
                content.child(self.render_probe_state(&editor_key, &state, motion_enabled, cx));
        }

        content = content.child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    h_flex()
                        .gap(px(8.))
                        .items_center()
                        .child(
                            div()
                                .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                .text_color(muted)
                                .child("启用"),
                        )
                        .child(enabled_switch),
                )
                .child(
                    h_flex()
                        .gap(px(8.))
                        .items_center()
                        .child({
                            let page = cx.entity().downgrade();
                            Button::new("mcp-editor-test")
                                .label(if running {
                                    "测试中…"
                                } else {
                                    "测试连接"
                                })
                                .tooltip("按当前草稿校验并测试连接（无需先保存）")
                                .small()
                                .disabled(running)
                                .on_click(move |_, _, cx| {
                                    let _ = page.update(cx, |page, cx| page.test_editor(cx));
                                })
                        })
                        .child({
                            let page = cx.entity().downgrade();
                            Button::new("mcp-editor-cancel")
                                .label("取消")
                                .ghost()
                                .small()
                                .on_click(move |_, _, cx| {
                                    let _ = page.update(cx, |page, cx| page.cancel_editor(cx));
                                })
                        })
                        .child({
                            let page = cx.entity().downgrade();
                            Button::new("mcp-editor-save")
                                .label("保存")
                                .primary()
                                .small()
                                .on_click(move |_, _, cx| {
                                    let _ = page.update(cx, |page, cx| page.save_editor(cx));
                                })
                        }),
                ),
        );

        Some(content.into_any_element())
    }
}

impl Render for McpPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _ = self.probe_hub(cx);
        let servers = self.settings(cx);
        let summaries = server_summaries(&servers);
        let motion_enabled = crate::motion::motion_enabled(cx);
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let danger = theme.danger;
        let success = theme.success;

        let new_button = {
            let page = cx.entity().downgrade();
            Button::new("mcp-new")
                .label("添加服务器")
                .primary()
                .small()
                .on_click(move |_, window, cx| {
                    let _ = page.update(cx, |page, cx| page.start_new(window, cx));
                })
        };

        let mut top_rows = vec![
            setting_row(
                "已配置",
                "启用的服务器会注入每个新会话；插件桥 `melody` 由引擎自动追加",
                div()
                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                    .text_color(muted)
                    .child(format!("{} 项", summaries.len()))
                    .into_any_element(),
                cx,
            ),
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(
                    div()
                        .text_size(px(SETTINGS_HINT_FONT_SIZE))
                        .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                        .text_color(muted)
                        .child(
                            "支持本地 stdio 与远程 http / SSE，均可测试连接；改动保存后对新会话生效",
                        ),
                )
                .child(new_button)
                .into_any_element(),
        ];
        if let Some(error) = self.error.clone() {
            top_rows.push(hint_line(error, danger));
        }
        if let Some(notice) = self.notice.clone() {
            top_rows.push(hint_line(notice, success));
        }

        let mut list_rows: Vec<AnyElement> = summaries
            .iter()
            .map(|summary| self.render_server_row(summary, motion_enabled, cx))
            .collect();
        if list_rows.is_empty() {
            list_rows.push(
                div()
                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                    .text_color(muted)
                    .child("还没有 MCP Server。点击「添加服务器」配置本地 stdio 或远程 http / SSE 服务器。")
                    .into_any_element(),
            );
        }

        let mut page = v_flex()
            .id("mcp-page")
            .w_full()
            .gap(SETTINGS_PAGE_GAP)
            .child(settings_group(
                "MCP 服务器",
                Some("配置保存在 config.json；启用的条目随 ACP session/new 注入 Agent"),
                top_rows,
                cx,
            ))
            .child(settings_group("全部服务器", None, list_rows, cx));

        if let Some(editor) = self.render_editor(cx) {
            page = page.child(settings_group("MCP Server 编辑器", None, vec![editor], cx));
        }

        #[cfg(test)]
        let page = page.debug_selector(|| "mcp-page".to_string());
        page
    }
}

/// 编辑器草稿的探测键：与已保存服务器的行键隔离，避免互相覆盖结果。
fn editor_probe_key(id: &str) -> String {
    format!("editor:{id}")
}

fn probe_status_key(report: &ProbeReport) -> &'static str {
    match report.status {
        ProbeStatus::Connected => "connected",
        ProbeStatus::Failed => "failed",
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::{
        delete_server, format_args, format_env, next_server_id, parse_args, parse_env, save_draft,
        server_summaries, split_command, toggle_server, validate_draft, McpServerDraft,
        RESERVED_MCP_SERVER_NAME,
    };
    use melody_core::config::{
        McpServerSettings, McpServerTransport, MAX_MCP_SERVERS, MCP_SERVER_NAME_MAX_CHARS,
    };

    fn stdio_server(id: &str, name: &str) -> McpServerSettings {
        McpServerSettings {
            id: id.to_string(),
            name: name.to_string(),
            transport: McpServerTransport::Stdio,
            command: "npx".to_string(),
            args: vec!["-y".to_string(), "server".to_string()],
            env: std::collections::BTreeMap::from([("TOKEN".to_string(), "abc".to_string())]),
            url: String::new(),
            enabled: true,
        }
    }

    #[test]
    fn split_command_handles_quotes_escapes_and_errors() {
        assert_eq!(
            split_command(r#"-y "my server" 'a b' c\ d"#).unwrap(),
            vec!["-y", "my server", "a b", "c d"]
        );
        assert_eq!(split_command("   ").unwrap(), Vec::<String>::new());
        assert!(split_command(r#""unterminated"#).is_err());
        assert!(split_command("trailing\\").is_err());
        assert!(parse_args("").unwrap().is_empty());
    }

    #[test]
    fn args_roundtrip_through_format_and_parse() {
        let args = vec![
            "-y".to_string(),
            "@modelcontextprotocol/server-filesystem".to_string(),
            "/tmp/my folder".to_string(),
            "quote\"inside".to_string(),
        ];
        let text = format_args(&args);
        assert_eq!(parse_args(&text).unwrap(), args);
    }

    #[test]
    fn parse_env_accepts_comments_and_reports_bad_lines() {
        let env = parse_env("# comment\n\nTOKEN = abc \nROOT=/tmp\n").unwrap();
        assert_eq!(env.get("TOKEN").map(String::as_str), Some("abc"));
        assert_eq!(env.get("ROOT").map(String::as_str), Some("/tmp"));
        assert_eq!(env.len(), 2);

        let error = parse_env("TOKEN=abc\nBROKEN\n").unwrap_err();
        assert!(error.contains("第 2 行"), "错误应指出行号：{error}");
        assert!(parse_env("=value\n").is_err());

        let text = format_env(&env);
        assert_eq!(parse_env(&text).unwrap(), env);
    }

    #[test]
    fn validate_draft_checks_required_fields_and_uniqueness() {
        let servers = vec![stdio_server("mcp-1", "Files")];

        let mut draft = McpServerDraft::new(&servers);
        assert_eq!(draft.id, "mcp-2");
        draft.name = "   ".to_string();
        assert!(validate_draft(&draft, &servers)
            .unwrap_err()
            .contains("名称不能为空"));

        draft.name = RESERVED_MCP_SERVER_NAME.to_string();
        assert!(validate_draft(&draft, &servers)
            .unwrap_err()
            .contains("保留"));

        draft.name = "Files".to_string();
        assert!(validate_draft(&draft, &servers)
            .unwrap_err()
            .contains("已被其他 MCP Server 使用"));

        draft.name = "Docs".to_string();
        draft.command = "   ".to_string();
        assert!(validate_draft(&draft, &servers)
            .unwrap_err()
            .contains("启动命令"));

        draft.command = "npx".to_string();
        draft.args_text = "\"unclosed".to_string();
        assert!(validate_draft(&draft, &servers)
            .unwrap_err()
            .contains("引号未闭合"));

        draft.args_text = "-y server".to_string();
        draft.env_text = "BROKEN".to_string();
        assert!(validate_draft(&draft, &servers)
            .unwrap_err()
            .contains("缺少 `=`"));

        draft.env_text = "TOKEN=abc".to_string();
        let server = validate_draft(&draft, &servers).unwrap();
        assert_eq!(server.id, "mcp-2");
        assert_eq!(server.name, "Docs");
        assert_eq!(server.args, vec!["-y", "server"]);
        assert_eq!(server.env.get("TOKEN").map(String::as_str), Some("abc"));

        draft.transport = McpServerTransport::Http;
        draft.url = "ftp://example.com".to_string();
        assert!(validate_draft(&draft, &servers)
            .unwrap_err()
            .contains("http(s)"));

        draft.url = "https://docs.example.com/mcp".to_string();
        let remote = validate_draft(&draft, &servers).unwrap();
        assert_eq!(remote.transport, McpServerTransport::Http);
        assert_eq!(remote.url, "https://docs.example.com/mcp");
        assert!(remote.command.is_empty());
        assert!(remote.args.is_empty());
        assert!(remote.env.is_empty());

        draft.name = "x".repeat(MCP_SERVER_NAME_MAX_CHARS + 1);
        assert!(validate_draft(&draft, &servers)
            .unwrap_err()
            .contains("最多"));
    }

    #[test]
    fn save_edit_delete_and_toggle_flow() {
        let mut servers = Vec::new();
        let mut draft = McpServerDraft::new(&servers);
        draft.name = "Files".to_string();
        draft.command = "npx".to_string();
        draft.args_text = "-y server".to_string();
        assert!(save_draft(&mut servers, &draft).unwrap());
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].id, "mcp-1");

        // 原样保存不产生变化。
        let unchanged = McpServerDraft::from_server(&servers[0]);
        assert!(!save_draft(&mut servers, &unchanged).unwrap());

        // 编辑已有条目：id 保持不变，字段更新。
        let mut edit = McpServerDraft::from_server(&servers[0]);
        edit.name = "Files 2".to_string();
        edit.enabled = false;
        assert!(save_draft(&mut servers, &edit).unwrap());
        assert_eq!(servers[0].id, "mcp-1");
        assert_eq!(servers[0].name, "Files 2");
        assert!(!servers[0].enabled);

        // 启停。
        assert!(toggle_server(&mut servers, "mcp-1", true).unwrap());
        assert!(servers[0].enabled);
        assert!(!toggle_server(&mut servers, "mcp-1", true).unwrap());
        assert!(toggle_server(&mut servers, "missing", true)
            .unwrap_err()
            .contains("不存在"));

        // 删除。
        assert!(delete_server(&mut servers, "mcp-1").unwrap());
        assert!(servers.is_empty());
        assert!(delete_server(&mut servers, "mcp-1")
            .unwrap_err()
            .contains("不存在"));
    }

    #[test]
    fn save_draft_enforces_server_cap_and_next_id_reuses_gaps() {
        let mut servers: Vec<McpServerSettings> = (1..=MAX_MCP_SERVERS)
            .map(|index| stdio_server(&format!("mcp-{index}"), &format!("Server {index}")))
            .collect();
        let mut draft = McpServerDraft::new(&servers);
        draft.name = "Extra".to_string();
        draft.command = "npx".to_string();
        assert!(save_draft(&mut servers, &draft)
            .unwrap_err()
            .contains("最多"));

        servers.remove(0);
        assert_eq!(next_server_id(&servers), "mcp-1");
        assert!(save_draft(&mut servers, &draft).unwrap());
        assert_eq!(servers.len(), MAX_MCP_SERVERS);
    }

    #[test]
    fn summaries_describe_stdio_and_remote_endpoints() {
        let servers = vec![
            stdio_server("mcp-1", "Files"),
            McpServerSettings {
                id: "mcp-2".to_string(),
                name: "Docs".to_string(),
                transport: McpServerTransport::Sse,
                command: String::new(),
                args: Vec::new(),
                env: std::collections::BTreeMap::new(),
                url: "https://docs.example.com/sse".to_string(),
                enabled: false,
            },
        ];
        let summaries = server_summaries(&servers);
        assert_eq!(summaries.len(), 2);
        assert_eq!(summaries[0].endpoint, "npx -y server");
        assert_eq!(summaries[0].transport, McpServerTransport::Stdio);
        assert!(summaries[0].enabled);
        assert_eq!(summaries[1].endpoint, "https://docs.example.com/sse");
        assert_eq!(summaries[1].transport, McpServerTransport::Sse);
        assert!(!summaries[1].enabled);
    }
}
