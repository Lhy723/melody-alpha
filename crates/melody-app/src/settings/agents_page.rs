//! 「Agents」设置页：内置预设浏览与真实检测、默认 Agent、启用开关与自定义 Agent。
//!
//! 页面里的「内置预设」部分直接读取 [`agents_acp::registry::AgentRegistry::builtin`]
//! 的 55 个预设，按本机 `PATH` 做真实解析（npx / uvx 检查启动器、binary 检查可执行
//! 文件），支持按名称 / id / 描述搜索与「全部 / 已就绪 / 未找到」筛选；每行展示分发
//! 摘要、解析路径或缺失原因、官网 / 文档复制，展开后给出启动命令、参数与环境变量摘要。
//! 重新检测只在用户点击按钮或重新进入设置页时触发。
//!
//! 默认 Agent、启用开关与自定义 Agent 仍写回 [`AppState`] 的 `config.agents`；
//! 主窗口观察配置变化后把新列表推给引擎（`EngineCmd::SetAgents`），下次探测立即生效。
//! 自定义 Agent 用一个单行输入：`id | 显示名 | 命令 参数…`，解析失败只在输入框下方提示。

use std::path::PathBuf;

use agents_acp::registry::{resolve_program, AgentPreset, AgentRegistry, DistributionKind};
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    clipboard::Clipboard,
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
    switch::Switch,
    v_flex, ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::{AgentSettings, CustomAgentConfig};
use melody_engine::{AgentAcpState, AgentSummary, EngineCmd};

use crate::app_state::{AgentInstallState, AppState};
use crate::motion::{animated_fade, transition_id};
use crate::settings::{
    hint_line, setting_row, settings_card_bg, settings_card_shadow, settings_group,
    settings_segmented, SETTINGS_CAPTION_FONT_SIZE, SETTINGS_CAPTION_LINE_HEIGHT,
    SETTINGS_CODE_FONT_SIZE, SETTINGS_GROUP_RADIUS, SETTINGS_HINT_FONT_SIZE,
    SETTINGS_HINT_LINE_HEIGHT, SETTINGS_PAGE_GAP, SETTINGS_ROW_FONT_SIZE, SETTINGS_ROW_LINE_HEIGHT,
};
use crate::shell::workbench::agent_icon;
use crate::theme_bridge::{HEADING_FONT_SIZE, UI_LINE_HEIGHT, WEIGHT_MEDIUM, WEIGHT_SEMIBOLD};

/// 内置预设目录的筛选条件（对应安装状态筛选胶囊）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CatalogFilter {
    /// 全部预设。
    #[default]
    All,
    /// PATH 解析成功（启动器或程序存在）。
    Ready,
    /// PATH 上没有找到启动器 / 程序。
    Missing,
}

impl CatalogFilter {
    /// 全部筛选项（顺序即胶囊顺序）。
    pub const ALL: [Self; 3] = [Self::All, Self::Ready, Self::Missing];

    /// 中文标签。
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Ready => "已就绪",
            Self::Missing => "未找到",
        }
    }

    /// 稳定 key（动画 id 与测试用）。
    #[cfg(test)]
    pub fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Ready => "ready",
            Self::Missing => "missing",
        }
    }

    /// 在 [`Self::ALL`] 里的下标。
    pub fn index(self) -> usize {
        match self {
            Self::All => 0,
            Self::Ready => 1,
            Self::Missing => 2,
        }
    }

    /// 某条检测结果是否属于该筛选。
    pub fn matches(self, ready: bool) -> bool {
        match self {
            Self::All => true,
            Self::Ready => ready,
            Self::Missing => !ready,
        }
    }
}

/// 内置预设目录的真实计数（来自 PATH 解析结果）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CatalogCounts {
    /// 预设总数。
    pub total: usize,
    /// 已就绪数量。
    pub ready: usize,
    /// 未找到数量。
    pub missing: usize,
}

/// 一条内置预设的检测结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresetReadiness {
    /// PATH 解析是否成功。
    pub ready: bool,
    /// 实际探测的程序名（npx / uvx 或其自身命令）。
    pub program: String,
    /// 解析到的真实路径（未找到时为 `None`）。
    pub resolved_path: Option<String>,
    /// 可读的检测说明（npx/uvx 会说明只代表启动器就绪）。
    pub detail: String,
}

/// 一条内置预设的展示快照。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresetCatalogEntry {
    /// 稳定 id。
    pub id: String,
    /// 展示名。
    pub name: String,
    /// 一句话描述。
    pub description: String,
    /// 分发摘要（`npx · 包名` / `binary · 程序名`）。
    pub distribution_summary: String,
    /// 完整启动命令行（程序 + 参数 + 环境变量名摘要）。
    pub launch_command: String,
    /// 启动参数列表。
    pub launch_args: Vec<String>,
    /// 额外环境变量（按 key 排序）。
    pub env: Vec<(String, String)>,
    /// 官网地址。
    pub website: String,
    /// 文档 / 仓库地址。
    pub docs_url: String,
    /// PATH 检测结果。
    pub readiness: PresetReadiness,
}

impl PresetCatalogEntry {
    /// 是否已就绪。
    pub fn is_ready(&self) -> bool {
        self.readiness.ready
    }

    /// 解析到的程序路径。
    pub fn resolved_path(&self) -> Option<&str> {
        self.readiness.resolved_path.as_deref()
    }

    /// 启动参数摘要。
    pub fn args_summary(&self) -> String {
        if self.launch_args.is_empty() {
            "无额外参数".to_string()
        } else {
            self.launch_args.join(" ")
        }
    }

    /// 环境变量摘要（`KEY=VALUE`，多行用 ` · ` 连接）。
    pub fn env_summary(&self) -> String {
        if self.env.is_empty() {
            return "无额外环境变量".to_string();
        }
        self.env
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

/// 分发摘要：npx / uvx 展示包名与锁定版本，binary 展示程序名。
pub fn distribution_summary(preset: &AgentPreset) -> String {
    let suffix = preset
        .distribution
        .version
        .as_deref()
        .map(|version| format!("@{version}"))
        .unwrap_or_default();
    match preset.distribution.kind {
        DistributionKind::Npx => format!("npx · {}{suffix}", preset.distribution.package),
        DistributionKind::Uvx => format!("uvx · {}{suffix}", preset.distribution.package),
        DistributionKind::Binary => format!("binary · {}", preset.distribution.package),
    }
}

/// 评估一条预设，并用注入的探测函数解析程序，避免单测依赖本机 PATH。
///
/// 语义与 [`AgentPreset::is_installed`] 和首次引导里的检测保持一致：
/// - 有显式 `command` 的预设探测该命令；
/// - 没有显式命令的 `npx` / `uvx` 预设只检查启动器在不在，说明里明确写「首次运行会下载包」；
/// - `binary` 预设探测分发包名（即程序名）。
pub fn evaluate_preset_entry(
    preset: &AgentPreset,
    probe: &mut impl FnMut(&str) -> Option<PathBuf>,
) -> PresetCatalogEntry {
    let has_explicit_command = !preset.command.trim().is_empty();
    let readiness = match preset.distribution.kind {
        DistributionKind::Npx | DistributionKind::Uvx if !has_explicit_command => {
            let launcher = if preset.distribution.kind == DistributionKind::Npx {
                "npx"
            } else {
                "uvx"
            };
            match probe(launcher) {
                Some(path) => PresetReadiness {
                    ready: true,
                    program: launcher.to_string(),
                    resolved_path: Some(path.display().to_string()),
                    detail: format!(
                        "{launcher} 启动器已就绪（首次运行会下载包 {}）",
                        preset.distribution.package
                    ),
                },
                None => PresetReadiness {
                    ready: false,
                    program: launcher.to_string(),
                    resolved_path: None,
                    detail: format!("未在 PATH 找到启动器 {launcher}"),
                },
            }
        }
        _ => {
            let program = preset.program_name().to_string();
            match probe(&program) {
                Some(path) => {
                    let resolved = path.display().to_string();
                    PresetReadiness {
                        ready: true,
                        program,
                        resolved_path: Some(resolved.clone()),
                        detail: resolved,
                    }
                }
                None => PresetReadiness {
                    ready: false,
                    program: program.clone(),
                    resolved_path: None,
                    detail: format!("未在 PATH 找到命令 {program}"),
                },
            }
        }
    };
    let launch = preset.launch_command();
    PresetCatalogEntry {
        id: preset.id.clone(),
        name: preset.name.clone(),
        description: preset.description.clone(),
        distribution_summary: distribution_summary(preset),
        launch_command: launch.display(),
        launch_args: launch.args.clone(),
        env: launch.env.into_iter().collect(),
        website: preset.website.clone(),
        docs_url: preset.docs_url.clone(),
        readiness,
    }
}

/// 评估整个注册表（保持注册顺序）。
pub fn evaluate_preset_catalog(
    registry: &AgentRegistry,
    mut probe: impl FnMut(&str) -> Option<PathBuf>,
) -> Vec<PresetCatalogEntry> {
    registry
        .list()
        .iter()
        .map(|preset| evaluate_preset_entry(preset, &mut probe))
        .collect()
}

/// 用内置注册表 + 真实 PATH 解析生成完整目录（55 条）。
pub fn detect_builtin_agents() -> Vec<PresetCatalogEntry> {
    evaluate_preset_catalog(&AgentRegistry::builtin(), resolve_program)
}

/// 统计真实检测结果。
pub fn catalog_counts(entries: &[PresetCatalogEntry]) -> CatalogCounts {
    let mut counts = CatalogCounts {
        total: entries.len(),
        ready: 0,
        missing: 0,
    };
    for entry in entries {
        if entry.is_ready() {
            counts.ready += 1;
        } else {
            counts.missing += 1;
        }
    }
    counts
}

/// 筛选项胶囊文案（带真实计数）。
pub fn filter_chip_label(filter: CatalogFilter, counts: CatalogCounts) -> String {
    match filter {
        CatalogFilter::All => format!("{} {}", filter.label(), counts.total),
        CatalogFilter::Ready => format!("{} {}", filter.label(), counts.ready),
        CatalogFilter::Missing => format!("{} {}", filter.label(), counts.missing),
    }
}

/// 按搜索词与状态筛选预设。
///
/// 搜索大小写不敏感，空白分词后每个词都必须在名称、id 或描述之一里命中。
pub fn filter_catalog<'a>(
    entries: &'a [PresetCatalogEntry],
    query: &str,
    filter: CatalogFilter,
) -> Vec<&'a PresetCatalogEntry> {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(|term| term.to_lowercase())
        .filter(|term| !term.is_empty())
        .collect();
    entries
        .iter()
        .filter(|entry| {
            if !filter.matches(entry.is_ready()) {
                return false;
            }
            if terms.is_empty() {
                return true;
            }
            let name = entry.name.to_lowercase();
            let id = entry.id.to_lowercase();
            let description = entry.description.to_lowercase();
            terms
                .iter()
                .all(|term| name.contains(term) || id.contains(term) || description.contains(term))
        })
        .collect()
}

/// 「Agents」设置页。
pub struct AgentsPage {
    app_state: Entity<AppState>,
    custom_input: Entity<InputState>,
    search: Entity<InputState>,
    filter: CatalogFilter,
    catalog: Vec<PresetCatalogEntry>,
    expanded: Option<String>,
    show_all_presets: bool,
    add_custom_open: bool,
    refresh_count: u64,
    detecting: bool,
    _detect_task: Option<Task<()>>,
    error: Option<String>,
    _app_state_observation: Subscription,
    _custom_input_subscription: Subscription,
    _search_subscription: Subscription,
}

impl AgentsPage {
    /// 构造页面并订阅配置 / 搜索输入变化；首次构造即做一次真实 PATH 检测。
    pub fn new(app_state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let custom_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("id | 显示名 | 命令 参数…"));
        let custom_input_subscription =
            cx.subscribe_in(&custom_input, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索 Agent 名称、id 或描述"));
        let search_subscription =
            cx.subscribe_in(&search, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
        let app_state_observation = cx.observe(&app_state, |_, _, cx| cx.notify());
        Self {
            app_state,
            custom_input,
            search,
            filter: CatalogFilter::All,
            catalog: detect_builtin_agents(),
            expanded: None,
            show_all_presets: false,
            add_custom_open: false,
            refresh_count: 0,
            detecting: false,
            _detect_task: None,
            error: None,
            _app_state_observation: app_state_observation,
            _custom_input_subscription: custom_input_subscription,
            _search_subscription: search_subscription,
        }
    }

    /// 当前是否处于某个智能体的详情子页（供外层 `SettingsView` 隐藏顶层标题）。
    pub fn in_detail_view(&self) -> bool {
        self.expanded.is_some()
    }

    /// 当前搜索串。
    fn query(&self, cx: &App) -> String {
        self.search.read(cx).value().to_string()
    }

    /// 切换状态筛选；筛选结果列表的入场动画 key 会随 filter 变化重播。
    fn set_filter(&mut self, filter: CatalogFilter, cx: &mut Context<Self>) {
        if self.filter == filter {
            return;
        }
        self.filter = filter;
        cx.notify();
    }

    /// 重新做一次真实 PATH 检测（后台线程执行，避免阻塞打开设置页的首帧动画）。
    pub fn refresh_detection(&mut self, cx: &mut Context<Self>) {
        if self.detecting {
            return;
        }
        self.detecting = true;
        cx.notify();
        let bg = cx.background_executor().clone();
        let task = cx.spawn(async move |this, cx| {
            let catalog = bg.spawn(async move { detect_builtin_agents() }).await;
            let _ = this.update(cx, |page, cx| {
                page.catalog = catalog;
                page.detecting = false;
                page._detect_task = None;
                page.refresh_count = page.refresh_count.wrapping_add(1);
                cx.notify();
            });
        });
        self._detect_task = Some(task);
    }

    fn settings(&self, cx: &App) -> AgentSettings {
        self.app_state.read(cx).agents_settings()
    }

    fn update_settings(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut AgentSettings)) {
        let mut settings = self.settings(cx);
        change(&mut settings);
        self.app_state
            .update(cx, |state, cx| state.set_agents_settings(settings, cx));
    }

    /// 启用 / 禁用一个 Agent：只影响能否在会话里选用，探测始终进行。
    fn toggle_agent(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) {
        let id = id.to_string();
        self.update_settings(cx, move |settings| {
            settings.disabled.retain(|known| known != &id);
            if !enabled {
                settings.disabled.push(id.clone());
                if settings.default_agent.as_deref() == Some(id.as_str()) {
                    settings.default_agent = None;
                }
            }
        });
    }

    fn set_default_agent(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        self.update_settings(cx, move |settings| settings.default_agent = id);
        self.error = None;
    }

    fn add_custom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.custom_input.read(cx).value().to_string();
        match parse_custom_agent(&raw, &self.settings(cx)) {
            Ok(agent) => {
                self.update_settings(cx, move |settings| settings.custom.push(agent));
                self.custom_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                self.error = None;
            }
            Err(error) => {
                self.error = Some(error);
            }
        }
    }

    /// 安装某个 Agent 的固定版本（受管安装）。
    fn install_agent(&mut self, id: &str, version: Option<String>, cx: &mut Context<Self>) {
        let id = id.to_string();
        self.app_state.update(cx, |state, cx| {
            state.send_engine_command(EngineCmd::InstallAgent {
                agent_id: id.clone(),
                version,
            });
            state.set_agent_install_started(&id, cx);
        });
    }

    /// 卸载某个 Agent 的受管安装。
    fn uninstall_agent(&mut self, id: &str, cx: &mut Context<Self>) {
        let id = id.to_string();
        self.app_state.update(cx, |state, cx| {
            state.send_engine_command(EngineCmd::UninstallAgent {
                agent_id: id.clone(),
            });
            state.set_agent_install_started(&id, cx);
        });
    }

    fn remove_custom(&mut self, id: &str, cx: &mut Context<Self>) {
        let id = id.to_string();
        self.update_settings(cx, move |settings| {
            settings.custom.retain(|agent| agent.id != id);
        });
    }

    /// 默认 Agent 选择菜单（`None` = 自动选择）。
    fn render_default_menu(&self, settings: &AgentSettings, cx: &mut Context<Self>) -> AnyElement {
        let agents = self.app_state.read(cx).agent_catalog().to_vec();
        let label = match settings.default_agent.as_deref() {
            Some(id) => agents
                .iter()
                .find(|agent| agent.id == id)
                .map(|agent| agent.name.clone())
                .unwrap_or_else(|| id.to_string()),
            None => "自动选择".to_string(),
        };
        let current = settings.default_agent.clone();
        let choices: Vec<(String, String)> = agents
            .iter()
            .map(|agent| (agent.id.clone(), agent.name.clone()))
            .collect();
        let page = cx.entity().downgrade();
        Button::new("agents-default")
            .label(format!("默认：{label}"))
            .small()
            .dropdown_menu(move |menu, _, _| {
                let auto = page.clone();
                let mut menu = menu.item(
                    PopupMenuItem::new("自动选择")
                        .checked(current.is_none())
                        .on_click(move |_, _, cx| {
                            let _ = auto.update(cx, |page, cx| page.set_default_agent(None, cx));
                        }),
                );
                for (id, name) in &choices {
                    let checked = current.as_deref() == Some(id.as_str());
                    let id = id.clone();
                    let page = page.clone();
                    menu = menu.item(PopupMenuItem::new(name.clone()).checked(checked).on_click(
                        move |_, _, cx| {
                            let id = id.clone();
                            let _ =
                                page.update(cx, |page, cx| page.set_default_agent(Some(id), cx));
                        },
                    ));
                }
                menu
            })
            .into_any_element()
    }

    /// 一行 Agent：名称 + 版本 + ACP 状态 + 分发方式 / 安装提示。
    fn render_agent_row(
        &mut self,
        agent: &AgentSummary,
        settings: &AgentSettings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let success = cx.theme().success;
        let danger = cx.theme().danger;
        let warning = cx.theme().warning;
        let border = cx.theme().border;
        let (acp_label, acp_color) = match agent.acp {
            AgentAcpState::Ready => ("ACP 就绪", success),
            AgentAcpState::Unavailable => ("ACP 不可用", danger),
            AgentAcpState::Unknown => ("ACP 未探测", muted),
        };
        let adapter = agent
            .distribution
            .as_ref()
            .is_some_and(|distribution| distribution.kind == "npx");
        let launcher = agent
            .distribution
            .as_ref()
            .is_some_and(|distribution| distribution.kind == "npx" || distribution.kind == "uvx");

        let mut lines = v_flex()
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
                            .child(agent.name.clone()),
                    )
                    .when_some(
                        agent
                            .managed_version
                            .clone()
                            .or_else(|| agent.version.clone()),
                        |element, version| {
                            let label = if agent.managed_version.is_some() {
                                if adapter {
                                    format!("受管适配器 v{version}")
                                } else {
                                    format!("受管 v{version}")
                                }
                            } else if adapter {
                                // npx 包是 ACP 适配器，不是 Claude Code / Codex 本体
                                format!("适配器 v{version}")
                            } else if launcher {
                                format!("启动器 v{version}")
                            } else {
                                format!("v{version}")
                            };
                            element.child(
                                div()
                                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                    .text_color(muted)
                                    .child(label),
                            )
                        },
                    )
                    .child(
                        div()
                            .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                            .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                            .text_color(acp_color)
                            .child(acp_label),
                    )
                    .when(!agent.installed, |element| {
                        element.child(
                            div()
                                .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                                .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                                .font_weight(FontWeight(WEIGHT_MEDIUM))
                                .text_color(warning)
                                .child("未安装"),
                        )
                    }),
            )
            .child(
                div()
                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                    .text_color(muted)
                    .child(format!("{} · {}", agent.id, agent.description)),
            );

        if let AgentInstallState::Failed(message) =
            self.app_state.read(cx).agent_install_state(&agent.id)
        {
            lines = lines.child(
                div()
                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                    .text_color(danger)
                    .child(format!("安装失败：{}", truncate_text(&message, 160))),
            );
        }
        if let Some(note) = &agent.acp_note {
            lines = lines.child(
                div()
                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                    .text_color(danger)
                    .child(truncate_text(note, 160)),
            );
        }
        if !agent.installed {
            if let Some(hint) = &agent.install_hint {
                lines = lines.child(
                    div()
                        .text_size(px(SETTINGS_HINT_FONT_SIZE))
                        .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                        .text_color(warning)
                        .child(format!("安装：{}", truncate_text(hint, 160))),
                );
            }
        } else if let Some(distribution) = &agent.distribution {
            let text = match (
                distribution.kind.as_str(),
                distribution.pinned_version.as_deref(),
            ) {
                ("npx", Some(version)) => format!(
                    "分发：npx · ACP 适配器 {}@{version}（受管安装默认此版本，可更新）",
                    distribution.package
                ),
                ("uvx", Some(version)) => format!(
                    "分发：uvx · {}@{version}（受管安装固定此版本）",
                    distribution.package
                ),
                ("npx" | "uvx", None) => format!(
                    "分发：{} · {}（未锁版本，可能命中启动器缓存）",
                    distribution.kind, distribution.package
                ),
                _ => format!("分发：{} · {}", distribution.kind, distribution.package),
            };
            lines = lines.child(
                div()
                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                    .text_color(muted)
                    .child(text),
            );
        }

        h_flex()
            .w_full()
            .gap(px(12.))
            .items_center()
            .rounded(px(8.))
            .border_1()
            .border_color(border)
            .px(px(12.))
            .py(px(8.))
            .child(lines)
            .child(self.render_install_button(agent, cx))
            .child(self.render_switch(agent, settings, cx))
            .into_any_element()
    }

    /// 受管安装按钮：npx + 固定版本的 Agent 可以装进应用私有前缀，
    /// 装好后启动不再经过 npx；registry 有新版本时按钮变成「更新到」。
    fn render_install_button(&self, agent: &AgentSummary, cx: &mut Context<Self>) -> AnyElement {
        let id = agent.id.clone();
        let page = cx.entity().downgrade();
        let state = self.app_state.read(cx).agent_install_state(&id);
        let pinned = agent
            .distribution
            .as_ref()
            .and_then(|distribution| distribution.pinned_version.clone());
        let installable = pinned.is_some()
            && agent
                .distribution
                .as_ref()
                .is_some_and(|distribution| distribution.kind == "npx");
        let managed = agent.managed_version.is_some();
        let latest = self
            .app_state
            .read(cx)
            .agent_update(&id)
            .map(str::to_string);
        match state {
            AgentInstallState::Running => Button::new(gpui_kit::SharedString::from(format!(
                "agents-installing-{id}"
            )))
            .label(if managed && latest.is_some() {
                "更新中…"
            } else if managed {
                "卸载中…"
            } else {
                "安装中…"
            })
            .loading(true)
            .small()
            .disabled(true)
            .into_any_element(),
            AgentInstallState::Failed(_) if managed => {
                let target = id.clone();
                Button::new(gpui_kit::SharedString::from(format!("agents-retry-{id}")))
                    .label("重试卸载")
                    .small()
                    .on_click(move |_, _, cx| {
                        let target = target.clone();
                        let _ = page.update(cx, |page, cx| {
                            page.uninstall_agent(&target, cx);
                        });
                    })
                    .into_any_element()
            }
            AgentInstallState::Failed(_) => {
                let target = id.clone();
                Button::new(gpui_kit::SharedString::from(format!("agents-retry-{id}")))
                    .label("重试")
                    .small()
                    .on_click(move |_, _, cx| {
                        let target = target.clone();
                        let _ = page.update(cx, |page, cx| {
                            page.install_agent(&target, None, cx);
                        });
                    })
                    .into_any_element()
            }
            _ if managed => {
                let uninstall_page = page.clone();
                let uninstall_target = id.clone();
                let uninstall = Button::new(gpui_kit::SharedString::from(format!(
                    "agents-uninstall-{id}"
                )))
                .label("卸载")
                .small()
                .ghost()
                .on_click(move |_, _, cx| {
                    let target = uninstall_target.clone();
                    let _ = uninstall_page.update(cx, |page, cx| page.uninstall_agent(&target, cx));
                })
                .into_any_element();
                match latest {
                    Some(latest) => {
                        let target = id.clone();
                        let version = latest.clone();
                        h_flex()
                            .gap(px(8.))
                            .items_center()
                            .child(
                                Button::new(gpui_kit::SharedString::from(format!(
                                    "agents-update-{id}"
                                )))
                                .label(format!("更新到 v{latest}"))
                                .tooltip("装进新版本目录；启动自动使用最高版本，旧版本保留可回滚")
                                .small()
                                .on_click(move |_, _, cx| {
                                    let target = target.clone();
                                    let version = version.clone();
                                    let _ = page.update(cx, |page, cx| {
                                        page.install_agent(&target, Some(version), cx);
                                    });
                                })
                                .into_any_element(),
                            )
                            .child(uninstall)
                            .into_any_element()
                    }
                    None => uninstall,
                }
            }
            _ if installable => {
                let version = latest.clone().or(pinned.clone()).unwrap_or_default();
                let target = id.clone();
                let version_for_click = version.clone();
                Button::new(gpui_kit::SharedString::from(format!("agents-install-{id}")))
                    .label(format!("受管安装适配器 v{version}"))
                    .tooltip("装进应用私有目录后直接启动，不再经过 npx；有新版本时可直接更新")
                    .small()
                    .on_click(move |_, _, cx| {
                        let target = target.clone();
                        let version = version_for_click.clone();
                        let _ = page.update(cx, |page, cx| {
                            page.install_agent(&target, Some(version), cx);
                        });
                    })
                    .into_any_element()
            }
            _ => div().into_any_element(),
        }
    }

    fn render_switch(
        &self,
        agent: &AgentSummary,
        settings: &AgentSettings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let enabled = !settings.disabled.iter().any(|id| id == &agent.id);
        let installed = agent.installed;
        let id = agent.id.clone();
        let page = cx.entity().downgrade();
        Switch::new(SharedString::from(format!("agents-enabled-{}", agent.id)))
            // 未安装时不存在「启用」：视觉上保持关闭，装好后按配置显示。
            .checked(installed && enabled)
            .disabled(!installed)
            .tooltip(if installed {
                "关闭后不能在会话里选用、也不参与自动选择；ACP 探测与状态展示不受影响"
            } else {
                "未安装：装好后才能启用"
            })
            .on_change(move |checked, _, cx| {
                let checked = *checked;
                let id = id.clone();
                let _ = page.update(cx, |page, cx| page.toggle_agent(&id, checked, cx));
            })
            .into_any_element()
    }

    /// Kettu 风格紧凑列表行：品牌图标 + 名称 + 单行摘要 + 右侧状态与 `>`。
    fn render_compact_preset_row(
        &self,
        entry: &PresetCatalogEntry,
        agent: Option<&AgentSummary>,
        settings: &AgentSettings,
        is_last: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let success = theme.success;
        let border = theme.border;
        let hover_bg = theme.muted.alpha(if is_dark { 0.30 } else { 0.42 });

        let is_ready = entry.is_ready();
        let is_enabled = !settings.disabled.contains(&entry.id);
        let is_default = settings.default_agent.as_deref() == Some(entry.id.as_str());

        let subtitle = if !is_ready {
            "未安装".to_string()
        } else if !is_enabled {
            "已禁用".to_string()
        } else if let Some(agent) = agent {
            let mut parts = Vec::new();
            if let Some(ver) = version_label(agent) {
                parts.push(ver);
            }
            match agent.acp {
                AgentAcpState::Ready => parts.push("ACP 就绪".to_string()),
                AgentAcpState::Unavailable => parts.push("ACP 不可用".to_string()),
                AgentAcpState::Unknown => {}
            }
            if is_default {
                parts.push("默认".to_string());
            }
            if parts.is_empty() {
                "已就绪".to_string()
            } else {
                parts.join(" · ")
            }
        } else if is_default {
            "已就绪 · 默认".to_string()
        } else {
            "已就绪".to_string()
        };

        let page_click = cx.entity().downgrade();
        let click_id = entry.id.clone();
        h_flex()
            .id(SharedString::from(format!("agents-row-{}", entry.id)))
            .w_full()
            .min_h(px(58.))
            .px(px(16.))
            .py(px(10.))
            .gap(px(12.))
            .items_center()
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .when(!is_last, |this| {
                this.border_b_1()
                    .border_color(border.alpha(if is_dark { 0.42 } else { 0.48 }))
            })
            .on_click(move |_, _, cx| {
                let id = click_id.clone();
                let _ = page_click.update(cx, |page, cx| {
                    page.expanded = Some(id);
                    cx.notify();
                });
            })
            .child(
                div()
                    .w(px(28.))
                    .h(px(28.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(agent_icon::agent_icon_for_theme(&entry.id, px(26.), fg)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                            .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                            .text_color(fg)
                            .child(entry.name.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(SETTINGS_HINT_FONT_SIZE))
                            .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                            .text_color(muted)
                            .child(subtitle),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(10.))
                    .child(if is_ready && is_enabled {
                        h_flex()
                            .items_center()
                            .gap(px(6.))
                            .child(div().size(px(6.)).rounded_full().bg(success))
                            .child(
                                div()
                                    .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                                    .text_color(muted)
                                    .child("已就绪"),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                            .text_color(muted.alpha(0.75))
                            .child("—")
                            .into_any_element()
                    })
                    .child(
                        Icon::new(IconName::ChevronRight)
                            .with_size(px(14.))
                            .text_color(muted.alpha(0.65)),
                    ),
            )
            .into_any_element()
    }

    /// 选中某个智能体后的详情子页（对齐 Kettu `agent-page.tsx` + `agent-page-groups.tsx` 多卡结构，仅展示真实数据）。
    fn render_preset_detail_page(
        &self,
        entry: &PresetCatalogEntry,
        agent: Option<&AgentSummary>,
        settings: &AgentSettings,
        motion_enabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let border = theme.border;
        let success = theme.success;
        let warning = theme.warning;
        let danger = theme.danger;
        let mono = theme.mono_font_family.clone();

        let is_ready = entry.is_ready();
        let is_enabled = !settings.disabled.contains(&entry.id);
        let is_default = settings.default_agent.as_deref() == Some(entry.id.as_str());
        let status_color = if is_ready { success } else { muted };
        let status_label = if is_ready { "就绪" } else { "未找到" };

        let page_back = cx.entity().downgrade();
        let back_link = h_flex()
            .id("agents-detail-back")
            .gap(px(4.))
            .items_center()
            .cursor_pointer()
            .text_size(px(SETTINGS_ROW_FONT_SIZE))
            .text_color(muted)
            .hover(move |s| s.text_color(fg))
            .on_click(move |_, _, cx| {
                let _ = page_back.update(cx, |page, cx| {
                    page.expanded = None;
                    cx.notify();
                });
            })
            .child(Icon::new(IconName::ChevronLeft).with_size(px(14.)))
            .child("智能体");

        // 顶部状态副行：绿点 + 就绪 · 运行于 {分发/版本}
        let mut meta_parts = vec![status_label.to_string()];
        if let Some(agent) = agent {
            if let Some(ver) = version_label(agent) {
                meta_parts.push(format!("运行于 {} {}", entry.name, ver));
            }
        }
        if !entry.distribution_summary.is_empty() {
            meta_parts.push(entry.distribution_summary.clone());
        }
        let hero_meta = meta_parts.join(" · ");

        // 无外框 Hero 头：42px 品牌图标 + 22px 粗体标题 + 状态行（与 Kettu 一致）
        let hero = h_flex()
            .w_full()
            .items_center()
            .gap(px(14.))
            .pt(px(2.))
            .pb(px(4.))
            .child(
                div()
                    .w(px(42.))
                    .h(px(42.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(agent_icon::agent_icon_for_theme(&entry.id, px(40.), fg)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(22.))
                                    .line_height(px(26.))
                                    .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                                    .text_color(fg)
                                    .child(entry.name.clone()),
                            )
                            .when(is_default, |this| {
                                this.child(
                                    div()
                                        .px(px(7.))
                                        .py(px(1.))
                                        .rounded(px(6.))
                                        .bg(theme.muted.alpha(if is_dark { 0.45 } else { 0.65 }))
                                        .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                                        .text_color(muted)
                                        .child("默认"),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .size(px(7.))
                                    .flex_shrink_0()
                                    .rounded_full()
                                    .bg(status_color),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                    .text_color(muted)
                                    .child(hero_meta),
                            ),
                    ),
            );

        // 卡片 1：启用开关（对齐 Kettu `EnableGroup`）
        let enable_control: AnyElement = if let Some(agent) = agent {
            self.render_switch(agent, settings, cx)
        } else {
            let page_sw = cx.entity().downgrade();
            let sw_id = entry.id.clone();
            Switch::new(SharedString::from(format!(
                "agents-detail-enable-{}",
                entry.id
            )))
            .checked(is_enabled)
            .on_change(move |checked, _, cx| {
                let checked = *checked;
                let id = sw_id.clone();
                let _ = page_sw.update(cx, |page, cx| page.toggle_agent(&id, checked, cx));
            })
            .into_any_element()
        };
        let enable_card = v_flex()
            .w_full()
            .rounded(SETTINGS_GROUP_RADIUS)
            .bg(settings_card_bg(cx))
            .border_1()
            .border_color(border.alpha(if is_dark { 0.55 } else { 0.62 }))
            .shadow(settings_card_shadow(is_dark))
            .px(px(16.))
            .py(px(12.))
            .child(setting_row(
                "启用",
                if is_enabled {
                    "可以在新会话和定时任务里选它。"
                } else {
                    "已禁用，新会话里不会列出它。"
                },
                enable_control,
                cx,
            ));

        // 卡片 2：运行与适配器（对齐 Kettu `RunGroup`）
        let page_def = cx.entity().downgrade();
        let def_id = entry.id.clone();
        let default_btn = Button::new("agents-detail-default")
            .outline()
            .small()
            .label(if is_default {
                "取消默认"
            } else {
                "设为默认"
            })
            .on_click(move |_, _, cx| {
                let next = (!is_default).then(|| def_id.clone());
                let _ = page_def.update(cx, |page, cx| page.set_default_agent(next, cx));
            });

        let mut run_rows: Vec<AnyElement> = vec![setting_row(
            "默认智能体",
            "新建会话时优先选用这个智能体",
            default_btn.into_any_element(),
            cx,
        )];

        if let Some(agent) = agent {
            let adapter_desc = match self.app_state.read(cx).agent_install_state(&agent.id) {
                AgentInstallState::Failed(msg) => format!("安装失败：{}", truncate_text(&msg, 120)),
                _ => version_label(agent)
                    .or_else(|| agent.install_hint.as_deref().map(|s| truncate_text(s, 120)))
                    .unwrap_or_else(|| entry.distribution_summary.clone()),
            };
            run_rows.push(setting_row(
                "受管适配器",
                adapter_desc,
                self.render_install_button(agent, cx),
                cx,
            ));

            let (acp_label, acp_color) = match agent.acp {
                AgentAcpState::Ready => ("已就绪", success),
                AgentAcpState::Unavailable => ("不可用", danger),
                AgentAcpState::Unknown => ("未探测", muted),
            };
            let acp_desc = agent
                .acp_note
                .as_deref()
                .map(|s| truncate_text(s, 120))
                .unwrap_or_else(|| "通过 ACP 协议握手与建立会话的状态".to_string());
            run_rows.push(setting_row(
                "ACP 状态",
                acp_desc,
                h_flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().size(px(6.)).rounded_full().bg(acp_color))
                    .child(
                        div()
                            .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                            .text_color(if agent.acp == AgentAcpState::Ready {
                                fg
                            } else {
                                acp_color
                            })
                            .child(acp_label),
                    )
                    .into_any_element(),
                cx,
            ));
        }

        if let Some(path) = entry.resolved_path() {
            run_rows.push(setting_row(
                "启动程序",
                entry.readiness.detail.clone(),
                div()
                    .max_w(px(280.))
                    .truncate()
                    .font_family(mono.clone())
                    .text_size(px(SETTINGS_CODE_FONT_SIZE))
                    .text_color(muted)
                    .child(path.to_string())
                    .into_any_element(),
                cx,
            ));
        } else {
            run_rows.push(setting_row(
                "启动程序",
                entry.readiness.detail.clone(),
                div()
                    .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                    .text_color(warning)
                    .child("未检测到")
                    .into_any_element(),
                cx,
            ));
        }

        // 卡片 3：启动与连接（对齐 Kettu `FilesAndServersGroup`）
        let mono_val = |val: String| {
            div()
                .max_w(px(320.))
                .truncate()
                .font_family(mono.clone())
                .text_size(px(SETTINGS_CODE_FONT_SIZE))
                .text_color(muted)
                .child(val)
                .into_any_element()
        };
        let connect_rows: Vec<AnyElement> = vec![
            setting_row(
                "标识 ID",
                entry.description.clone(),
                mono_val(entry.id.clone()),
                cx,
            ),
            setting_row(
                "启动命令",
                "按预设在会话工作区里执行",
                mono_val(entry.launch_command.clone()),
                cx,
            ),
            setting_row(
                "启动参数",
                "传递给启动程序的默认参数",
                mono_val(entry.args_summary()),
                cx,
            ),
            setting_row(
                "环境变量",
                "额外注入的环境变量",
                mono_val(entry.env_summary()),
                cx,
            ),
            Self::render_link_line(
                "官网",
                &entry.website,
                SharedString::from(format!("agents-website-{}", entry.id)),
                muted,
            ),
            Self::render_link_line(
                "文档",
                &entry.docs_url,
                SharedString::from(format!("agents-docs-{}", entry.id)),
                muted,
            ),
        ];

        animated_fade(
            transition_id("agents-detail-view", &entry.id, self.refresh_count),
            motion_enabled,
            v_flex()
                .w_full()
                .gap(SETTINGS_PAGE_GAP)
                .child(h_flex().w_full().child(back_link))
                .child(hero)
                .child(enable_card)
                .child(settings_group("运行与适配器", None, run_rows, cx))
                .child(settings_group("启动与连接", None, connect_rows, cx)),
        )
    }

    /// 一行链接文案 + 复制按钮（地址为空时如实显示「未提供」）。
    fn render_link_line(
        label: &'static str,
        url: &str,
        id: SharedString,
        muted: Hsla,
    ) -> AnyElement {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return div()
                .text_size(px(SETTINGS_HINT_FONT_SIZE))
                .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                .text_color(muted)
                .child(format!("{label}：未提供"))
                .into_any_element();
        }
        h_flex()
            .w_full()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                    .text_color(muted)
                    .child(format!("{label}：{trimmed}")),
            )
            .child(
                Clipboard::new(id)
                    .value(trimmed.to_string())
                    .tooltip(format!("复制{label}链接"))
                    .accessibility_label(format!("复制{label}链接"))
                    .small(),
            )
            .into_any_element()
    }

    fn render_custom_card(
        &mut self,
        agent: &CustomAgentConfig,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let id = agent.id.clone();
        let page = cx.entity().downgrade();
        h_flex()
            .w_full()
            .gap(px(12.))
            .items_center()
            .rounded(px(8.))
            .border_1()
            .border_color(cx.theme().border)
            .px(px(12.))
            .py(px(8.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                            .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                            .child(agent.name.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(SETTINGS_HINT_FONT_SIZE))
                            .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                            .text_color(muted)
                            .child(format!("{} · {}", agent.id, command_line(agent))),
                    ),
            )
            .child(
                Button::new(SharedString::from(format!("agents-remove-{}", agent.id)))
                    .label("删除")
                    .ghost()
                    .small()
                    .tooltip("从设置里移除这个自定义 Agent")
                    .on_click(move |_, _, cx| {
                        let id = id.clone();
                        let _ = page.update(cx, |page, cx| page.remove_custom(&id, cx));
                    })
                    .text_color(danger)
                    .into_any_element(),
            )
            .into_any_element()
    }
}

impl Render for AgentsPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.settings(cx);
        let agents = self.app_state.read(cx).agent_catalog().to_vec();
        let (is_dark, border, muted, error_color, accent_color) = {
            let theme = cx.theme();
            (
                theme.mode.is_dark(),
                theme.border,
                theme.muted_foreground,
                theme.danger,
                theme.accent,
            )
        };
        let motion_enabled = crate::motion::motion_enabled(cx);

        // 若用户点进了某个智能体的详情，直接展示简洁详情页（无多余列表干扰）。
        if let Some(selected_id) = self.expanded.clone() {
            if let Some(entry) = self.catalog.iter().find(|e| e.id == selected_id) {
                let summary = agents.iter().find(|agent| agent.id == entry.id);
                let detail =
                    self.render_preset_detail_page(entry, summary, &settings, motion_enabled, cx);
                let page = v_flex().id("agents-page").w_full().child(detail);
                #[cfg(test)]
                let page = page.debug_selector(|| "agents-page".to_string());
                return page;
            }
            self.expanded = None;
        }

        let counts = catalog_counts(&self.catalog);
        let query = self.query(cx);

        // 主卡片：Kettu 风格干净的「这台电脑上的 · N」已就绪列表。
        let ready_entries: Vec<&PresetCatalogEntry> =
            self.catalog.iter().filter(|e| e.is_ready()).collect();
        let ready_len = ready_entries.len();
        let ready_rows: Vec<AnyElement> = ready_entries
            .iter()
            .enumerate()
            .map(|(idx, entry)| {
                let summary = agents.iter().find(|agent| agent.id == entry.id);
                self.render_compact_preset_row(entry, summary, &settings, idx + 1 == ready_len, cx)
            })
            .collect();

        let add_toggle_page = cx.entity().downgrade();
        let add_pill = div()
            .id("agents-open-add")
            .h(px(30.))
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(5.))
            .rounded(px(8.))
            .bg(accent_color.alpha(if is_dark { 0.18 } else { 0.10 }))
            .text_size(px(SETTINGS_HINT_FONT_SIZE))
            .font_weight(FontWeight(WEIGHT_MEDIUM))
            .text_color(accent_color)
            .cursor_pointer()
            .hover(move |s| s.bg(accent_color.alpha(if is_dark { 0.26 } else { 0.16 })))
            .on_click(move |_, _, cx| {
                let _ = add_toggle_page.update(cx, |page, cx| {
                    page.add_custom_open = !page.add_custom_open;
                    cx.notify();
                });
            })
            .child(Icon::new(IconName::Plus).with_size(px(13.)))
            .child("添加智能体");

        let main_card = if ready_rows.is_empty() {
            v_flex()
                .w_full()
                .rounded(SETTINGS_GROUP_RADIUS)
                .border_1()
                .border_color(border.alpha(if is_dark { 0.52 } else { 0.60 }))
                .bg(settings_card_bg(cx))
                .shadow(settings_card_shadow(is_dark))
                .p(px(18.))
                .child(
                    div()
                        .text_size(px(SETTINGS_HINT_FONT_SIZE))
                        .text_color(muted)
                        .child("暂未在 PATH 上检测到已安装的内置 Agent，可展开下方全部预设或添加自定义智能体。"),
                )
                .into_any_element()
        } else {
            v_flex()
                .w_full()
                .rounded(SETTINGS_GROUP_RADIUS)
                .border_1()
                .border_color(border.alpha(if is_dark { 0.52 } else { 0.60 }))
                .bg(settings_card_bg(cx))
                .shadow(settings_card_shadow(is_dark))
                .overflow_hidden()
                .children(ready_rows)
                .into_any_element()
        };

        let main_section = v_flex()
            .w_full()
            .gap(px(10.))
            .child(
                h_flex()
                    .w_full()
                    .items_end()
                    .justify_between()
                    .gap(px(12.))
                    .px(px(2.))
                    .child(
                        v_flex()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(HEADING_FONT_SIZE))
                                    .line_height(px(HEADING_FONT_SIZE * UI_LINE_HEIGHT))
                                    .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                                    .child(format!("这台电脑上的 · {}", counts.ready)),
                            )
                            .child(
                                div()
                                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                    .text_color(muted)
                                    .child("点一个智能体，管理它的状态、版本和配置。"),
                            ),
                    )
                    .child(add_pill),
            )
            .child(main_card);

        let default_menu = self.render_default_menu(&settings, cx);
        let add_button = {
            let page = cx.entity().downgrade();
            Button::new("agents-add")
                .label("添加")
                .primary()
                .small()
                .on_click(move |_, window, cx| {
                    let _ = page.update(cx, |page, cx| page.add_custom(window, cx));
                })
        };

        let refresh_button = {
            let page = cx.entity().downgrade();
            Button::new("agents-refresh-detection")
                .label(if self.detecting {
                    "检测中…"
                } else {
                    "重新检测"
                })
                .outline()
                .small()
                .loading(self.detecting)
                .disabled(self.detecting)
                .icon(Icon::new(IconName::RefreshCw).size_4())
                .tooltip("重新在 PATH 上解析所有内置预设的启动程序")
                .on_click(move |_, _, cx| {
                    let _ = page.update(cx, |page, cx| page.refresh_detection(cx));
                })
                .into_any_element()
        };

        let mut page = v_flex()
            .id("agents-page")
            .w_full()
            .gap(SETTINGS_PAGE_GAP)
            .child(main_section);

        if self.add_custom_open || !settings.custom.is_empty() {
            let mut custom_rows: Vec<AnyElement> = vec![
                h_flex()
                    .w_full()
                    .gap(px(8.))
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.custom_input).small().cleanable(true)),
                    )
                    .child(add_button)
                    .into_any_element(),
                match &self.error {
                    Some(error) => hint_line(error.clone(), error_color),
                    None => hint_line("示例：my-agent | 我的 Agent | my-agent --acp", muted),
                },
            ];
            for agent in &settings.custom {
                custom_rows.push(self.render_custom_card(agent, cx));
            }
            page = page.child(settings_group(
                "自定义智能体",
                Some("按「id | 显示名 | 命令 参数…」添加；命令在会话工作区里执行"),
                custom_rows,
                cx,
            ));
        }

        // 「其他 Agent」只显示不在内置预设里的探测结果。
        let catalog_ids: Vec<String> = self.catalog.iter().map(|entry| entry.id.clone()).collect();
        let other_agents: Vec<AgentSummary> = agents
            .iter()
            .filter(|agent| !catalog_ids.contains(&agent.id))
            .cloned()
            .collect();
        if !other_agents.is_empty() {
            let other_rows: Vec<AnyElement> = other_agents
                .iter()
                .map(|agent| self.render_agent_row(agent, &settings, cx))
                .collect();
            page = page.child(settings_group(
                "其他 Agent",
                Some("不在内置预设中的探测结果（自定义或外部预设）"),
                other_rows,
                cx,
            ));
        }

        // 底部安静入口：默认 Agent + 重新检测 + 展开全部内置预设（55）
        let toggle_all_page = cx.entity().downgrade();
        let show_all = self.show_all_presets;
        let footer_controls = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("agents-toggle-all")
                            .px(px(10.))
                            .py(px(5.))
                            .rounded(px(8.))
                            .text_size(px(SETTINGS_HINT_FONT_SIZE))
                            .text_color(muted)
                            .cursor_pointer()
                            .hover(|s| s.bg(border.alpha(0.35)))
                            .on_click(move |_, _, cx| {
                                let _ = toggle_all_page.update(cx, |page, cx| {
                                    page.show_all_presets = !page.show_all_presets;
                                    cx.notify();
                                });
                            })
                            .child(if show_all {
                                format!("收起全部内置预设（{}）", counts.total)
                            } else {
                                format!(
                                    "查看全部内置预设（{} · 未找到 {}）",
                                    counts.total, counts.missing
                                )
                            }),
                    )
                    .child(refresh_button),
            )
            .child(default_menu);

        page = page.child(footer_controls);

        if show_all {
            let filtered = filter_catalog(&self.catalog, &query, self.filter);
            let filter_options = CatalogFilter::ALL
                .iter()
                .map(|filter| SharedString::from(filter_chip_label(*filter, counts)))
                .collect();
            let page_f = cx.entity().downgrade();
            let filter_tabs = settings_segmented(
                "agents-catalog-filter",
                filter_options,
                self.filter.index(),
                move |index, _, cx| {
                    if let Some(filter) = CatalogFilter::ALL.get(index).copied() {
                        let _ = page_f.update(cx, |this, cx| this.set_filter(filter, cx));
                    }
                },
                cx,
            );
            let catalog_len = filtered.len();
            let all_rows: Vec<AnyElement> = filtered
                .iter()
                .enumerate()
                .map(|(idx, entry)| {
                    let summary = agents.iter().find(|agent| agent.id == entry.id);
                    self.render_compact_preset_row(
                        entry,
                        summary,
                        &settings,
                        idx + 1 == catalog_len,
                        cx,
                    )
                })
                .collect();
            let all_card = if all_rows.is_empty() {
                div()
                    .w_full()
                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                    .text_color(muted)
                    .child("没有匹配的内置 Agent 预设。")
                    .into_any_element()
            } else {
                v_flex()
                    .w_full()
                    .rounded(SETTINGS_GROUP_RADIUS)
                    .border_1()
                    .border_color(border.alpha(if is_dark { 0.52 } else { 0.60 }))
                    .bg(settings_card_bg(cx))
                    .shadow(settings_card_shadow(is_dark))
                    .overflow_hidden()
                    .children(all_rows)
                    .into_any_element()
            };
            page = page.child(
                v_flex()
                    .w_full()
                    .gap(px(10.))
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(px(10.))
                            .child(
                                div().flex_1().min_w_0().child(
                                    Input::new(&self.search)
                                        .small()
                                        .cleanable(true)
                                        .prefix(Icon::new(IconName::Search).size_4()),
                                ),
                            )
                            .child(filter_tabs),
                    )
                    .child(all_card),
            );
        }

        #[cfg(test)]
        let page = page.debug_selector(|| "agents-page".to_string());
        page
    }
}

fn version_label(agent: &AgentSummary) -> Option<String> {
    let adapter = agent
        .distribution
        .as_ref()
        .is_some_and(|distribution| distribution.kind == "npx");
    let launcher = agent
        .distribution
        .as_ref()
        .is_some_and(|distribution| distribution.kind == "npx" || distribution.kind == "uvx");
    agent
        .managed_version
        .clone()
        .or_else(|| agent.version.clone())
        .map(|version| {
            if agent.managed_version.is_some() {
                if adapter {
                    format!("受管适配器 v{version}")
                } else {
                    format!("受管 v{version}")
                }
            } else if adapter {
                // npx 包是 ACP 适配器，不是 Claude Code / Codex 本体
                format!("适配器 v{version}")
            } else if launcher {
                format!("启动器 v{version}")
            } else {
                format!("v{version}")
            }
        })
}

/// 一条自定义 Agent 的命令行（含参数）。
/// 按字符截断，避免长 stderr 把一行撑爆。
fn truncate_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut truncated: String = text.chars().take(max_chars).collect();
    truncated.push('…');
    truncated
}

pub fn command_line(agent: &CustomAgentConfig) -> String {
    let mut parts = Vec::with_capacity(agent.args.len() + 1);
    if !agent.command.is_empty() {
        parts.push(agent.command.clone());
    }
    parts.extend(agent.args.iter().cloned());
    parts.join(" ")
}

/// 解析 `id | 显示名 | 命令 参数…`。
///
/// id 只允许小写字母、数字、`-`、`_`；id 与命令都不能和现有自定义项重复。
pub fn parse_custom_agent(
    raw: &str,
    settings: &AgentSettings,
) -> Result<CustomAgentConfig, String> {
    let mut parts = raw.split('|').map(str::trim);
    let id = parts.next().unwrap_or_default();
    let name = parts.next().unwrap_or_default();
    let command = parts.next().unwrap_or_default();
    if parts.next().is_some() {
        return Err("格式是「id | 显示名 | 命令」，只能有两个 |".to_string());
    }
    if id.is_empty() || name.is_empty() || command.is_empty() {
        return Err("id、显示名、命令都不能为空".to_string());
    }
    if id.len() > 64
        || !id
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_')
    {
        return Err("id 只能用小写字母、数字、- 和 _（最长 64）".to_string());
    }
    if settings.custom.iter().any(|agent| agent.id == id) {
        return Err(format!("自定义 Agent `{id}` 已存在"));
    }
    let mut words = command.split_whitespace();
    let Some(program) = words.next() else {
        return Err("命令不能为空".to_string());
    };
    Ok(CustomAgentConfig {
        id: id.to_string(),
        name: name.to_string(),
        description: String::new(),
        command: program.to_string(),
        args: words.map(str::to_string).collect(),
        env: Default::default(),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use std::collections::BTreeSet;
    use std::path::PathBuf;

    use agents_acp::registry::AgentRegistry;
    use melody_core::{AgentSettings, CustomAgentConfig};

    use super::{
        catalog_counts, command_line, detect_builtin_agents, evaluate_preset_catalog,
        filter_catalog, filter_chip_label, parse_custom_agent, CatalogCounts, CatalogFilter,
    };

    fn settings_with(agent: CustomAgentConfig) -> AgentSettings {
        AgentSettings {
            custom: vec![agent],
            ..AgentSettings::default()
        }
    }

    #[test]
    fn parses_id_name_and_arguments() {
        let agent = parse_custom_agent(
            "my-agent | 我的 Agent | my-agent --acp --port 1",
            &AgentSettings::default(),
        )
        .expect("应当解析成功");
        assert_eq!(agent.id, "my-agent");
        assert_eq!(agent.name, "我的 Agent");
        assert_eq!(agent.command, "my-agent");
        assert_eq!(agent.args, ["--acp", "--port", "1"]);
    }

    #[test]
    fn rejects_bad_input_without_touching_settings() {
        assert!(parse_custom_agent("", &AgentSettings::default()).is_err());
        assert!(parse_custom_agent("Bad Id | x | y", &AgentSettings::default()).is_err());
        assert!(parse_custom_agent("a | b", &AgentSettings::default()).is_err());
        assert!(parse_custom_agent("a | b | c | d", &AgentSettings::default()).is_err());
        assert!(parse_custom_agent("a |  | cmd", &AgentSettings::default()).is_err());
        let existing = settings_with(CustomAgentConfig {
            id: "a".to_string(),
            name: "A".to_string(),
            command: "cmd".to_string(),
            ..CustomAgentConfig::default()
        });
        let error = parse_custom_agent("a | 重复 | cmd", &existing).unwrap_err();
        assert!(error.contains("已存在"));
    }

    #[test]
    fn command_line_flattens_program_and_args() {
        let agent = CustomAgentConfig {
            command: "agent".to_string(),
            args: vec!["--acp".to_string(), "--verbose".to_string()],
            ..CustomAgentConfig::default()
        };
        assert_eq!(command_line(&agent), "agent --acp --verbose");
    }

    #[test]
    fn builtin_catalog_lists_every_preset_with_metadata() {
        let registry = AgentRegistry::builtin();
        let entries = evaluate_preset_catalog(&registry, |_| None);
        assert_eq!(registry.len(), 55);
        assert_eq!(entries.len(), 55);
        let ids: BTreeSet<&str> = entries.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids.len(), entries.len(), "内置预设 id 不能重复");
        for entry in &entries {
            assert!(!entry.id.is_empty());
            assert!(!entry.name.is_empty());
            assert!(!entry.description.is_empty());
            assert!(!entry.distribution_summary.is_empty());
            assert!(!entry.launch_command.is_empty());
            assert!(entry.resolved_path().is_none(), "全部缺失时不能伪造路径");
        }
        assert_eq!(
            catalog_counts(&entries),
            CatalogCounts {
                total: 55,
                ready: 0,
                missing: 55,
            }
        );

        let claude = entries
            .iter()
            .find(|entry| entry.id == "claude-code")
            .expect("claude-code 预设");
        assert!(claude.distribution_summary.contains("npx"));
        assert!(claude
            .distribution_summary
            .contains("@agentclientprotocol/claude-agent-acp"));
        assert!(!claude.website.is_empty());
        assert!(!claude.docs_url.is_empty());
        assert!(claude
            .launch_args
            .iter()
            .any(|arg| arg.starts_with("@agentclientprotocol/claude-agent-acp")));

        let gemini = entries
            .iter()
            .find(|entry| entry.id == "gemini")
            .expect("gemini 预设");
        assert!(gemini.distribution_summary.contains("binary"));
        assert!(gemini.distribution_summary.contains("gemini"));
    }

    #[test]
    fn detection_distinguishes_real_resolution_from_missing() {
        let registry = AgentRegistry::builtin();
        let npx_path = PathBuf::from("/opt/homebrew/bin/npx");
        let opencode_path = PathBuf::from("/opt/homebrew/bin/opencode");
        let entries = evaluate_preset_catalog(&registry, |program| match program {
            "npx" => Some(npx_path.clone()),
            "opencode" => Some(opencode_path.clone()),
            _ => None,
        });

        let claude = entries
            .iter()
            .find(|entry| entry.id == "claude-code")
            .expect("claude-code 预设");
        assert!(claude.is_ready());
        assert_eq!(claude.resolved_path(), Some("/opt/homebrew/bin/npx"));
        assert!(claude.readiness.detail.contains("首次运行会下载包"));
        assert!(claude
            .readiness
            .detail
            .contains("@agentclientprotocol/claude-agent-acp"));

        let opencode = entries
            .iter()
            .find(|entry| entry.id == "opencode")
            .expect("opencode 预设");
        assert!(opencode.is_ready());
        assert_eq!(opencode.resolved_path(), Some("/opt/homebrew/bin/opencode"));

        let gemini = entries
            .iter()
            .find(|entry| entry.id == "gemini")
            .expect("gemini 预设");
        assert!(!gemini.is_ready());
        assert!(gemini.resolved_path().is_none());
        assert!(gemini.readiness.detail.contains("gemini"));

        let counts = catalog_counts(&entries);
        assert_eq!(counts.total, 55);
        assert_eq!(counts.ready + counts.missing, counts.total);
        assert!(counts.ready > 0);
        assert_eq!(counts.missing, counts.total - counts.ready);

        let all_ready = evaluate_preset_catalog(&registry, |program| {
            Some(PathBuf::from(format!("/bin/{program}")))
        });
        assert_eq!(
            catalog_counts(&all_ready),
            CatalogCounts {
                total: 55,
                ready: 55,
                missing: 0,
            }
        );
    }

    #[test]
    fn live_detection_returns_one_entry_per_builtin_preset() {
        let entries = detect_builtin_agents();
        assert_eq!(entries.len(), 55);
        for entry in &entries {
            assert_eq!(
                entry.is_ready(),
                entry.resolved_path().is_some(),
                "{} 的就绪状态与路径必须一致",
                entry.id
            );
        }
        let counts = catalog_counts(&entries);
        assert_eq!(counts.total, 55);
        assert_eq!(counts.ready + counts.missing, 55);
    }

    #[test]
    fn catalog_filter_chips_use_real_counts() {
        let registry = AgentRegistry::builtin();
        let npx_path = PathBuf::from("/usr/local/bin/npx");
        let entries = evaluate_preset_catalog(&registry, |program| {
            (program == "npx").then(|| npx_path.clone())
        });
        let counts = catalog_counts(&entries);
        assert_eq!(counts.total, 55);
        assert_eq!(counts.ready + counts.missing, 55);
        assert!(counts.ready > 0);
        assert_eq!(
            CatalogFilter::ALL
                .iter()
                .map(|filter| filter.label())
                .collect::<Vec<_>>(),
            vec!["全部", "已就绪", "未找到"]
        );
        assert_eq!(
            filter_chip_label(CatalogFilter::All, counts),
            format!("全部 {}", counts.total)
        );
        assert_eq!(
            filter_chip_label(CatalogFilter::Ready, counts),
            format!("已就绪 {}", counts.ready)
        );
        assert_eq!(
            filter_chip_label(CatalogFilter::Missing, counts),
            format!("未找到 {}", counts.missing)
        );
        assert_eq!(
            filter_catalog(&entries, "", CatalogFilter::All).len(),
            counts.total
        );
        assert_eq!(
            filter_catalog(&entries, "", CatalogFilter::Ready).len(),
            counts.ready
        );
        assert_eq!(
            filter_catalog(&entries, "", CatalogFilter::Missing).len(),
            counts.missing
        );
        for filter in CatalogFilter::ALL {
            assert_eq!(CatalogFilter::ALL[filter.index()], filter);
            assert_eq!(filter.key(), filter.key().to_lowercase());
        }
    }

    #[test]
    fn catalog_search_matches_name_id_and_description_case_insensitively() {
        let entries = evaluate_preset_catalog(&AgentRegistry::builtin(), |_| None);
        let ids = |query: &str, filter: CatalogFilter| -> Vec<String> {
            filter_catalog(&entries, query, filter)
                .into_iter()
                .map(|entry| entry.id.clone())
                .collect()
        };
        assert!(ids("CLAUDE", CatalogFilter::All).contains(&"claude-code".to_string()));
        assert!(ids("Claude Code", CatalogFilter::All).contains(&"claude-code".to_string()));
        assert!(ids("anthropic", CatalogFilter::All).contains(&"claude-code".to_string()));
        assert!(ids("opencode", CatalogFilter::All).contains(&"opencode".to_string()));
        assert!(ids("  claude-code  ", CatalogFilter::All).contains(&"claude-code".to_string()));
        assert!(ids("zzzz-不存在", CatalogFilter::All).is_empty());
        assert!(ids("openai codex", CatalogFilter::All).contains(&"codex".to_string()));
        assert!(ids("claude zzzzz", CatalogFilter::All).is_empty());

        let ready = evaluate_preset_catalog(&AgentRegistry::builtin(), |program| {
            (program == "npx").then(|| PathBuf::from("/bin/npx"))
        });
        let ready_ids = |query: &str, filter: CatalogFilter| -> Vec<String> {
            filter_catalog(&ready, query, filter)
                .into_iter()
                .map(|entry| entry.id.clone())
                .collect()
        };
        assert!(ready_ids("codex", CatalogFilter::Ready).contains(&"codex".to_string()));
        assert!(ready_ids("gemini", CatalogFilter::Ready).is_empty());
        assert!(ready_ids("gemini", CatalogFilter::Missing).contains(&"gemini".to_string()));
        assert!(
            ids("", CatalogFilter::Ready).is_empty(),
            "全部缺失时已就绪为空"
        );
    }

    #[test]
    fn launch_details_include_args_and_env_summary() {
        let entries = evaluate_preset_catalog(&AgentRegistry::builtin(), |_| None);
        let gemini = entries
            .iter()
            .find(|entry| entry.id == "gemini")
            .expect("gemini 预设");
        assert!(gemini
            .launch_args
            .contains(&"--experimental-acp".to_string()));
        assert!(gemini.args_summary().contains("--experimental-acp"));
        assert_eq!(gemini.env_summary(), "无额外环境变量");
        assert!(gemini.launch_command.contains("gemini"));

        let deveco = entries
            .iter()
            .find(|entry| entry.id == "deveco")
            .expect("deveco 预设");
        assert!(deveco.env_summary().contains("DEVECO_DISABLE_AUTOUPDATE=1"));
        assert!(deveco.launch_command.contains("DEVECO_DISABLE_AUTOUPDATE"));
    }
}
