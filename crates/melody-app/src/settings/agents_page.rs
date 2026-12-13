//! 「Agent」设置页：默认 Agent、启用开关与自定义 Agent。
//!
//! 全部写回 [`AppState`] 的 `config.agents`；主窗口观察配置变化后把新列表
//! 推给引擎（`EngineCmd::SetAgents`），下次探测立即生效。
//!
//! 自定义 Agent 用一个单行输入：`id | 显示名 | 命令 参数…`。解析失败只在
//! 输入框下方提示，不改配置。

use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
    switch::Switch,
    v_flex, ActiveTheme as _, Disableable as _, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::{AgentSettings, CustomAgentConfig};
use melody_engine::{AgentAcpState, AgentSummary, EngineCmd};

use crate::app_state::{AgentInstallState, AppState};
use crate::settings::{hint_line, setting_row, settings_group};

/// 「Agent」设置页。
pub struct AgentsPage {
    app_state: Entity<AppState>,
    custom_input: Entity<InputState>,
    error: Option<String>,
    _app_state_observation: Subscription,
    _custom_input_subscription: Subscription,
}

impl AgentsPage {
    /// 构造页面并订阅配置变化。
    pub fn new(app_state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let custom_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("id | 显示名 | 命令 参数…"));
        let custom_input_subscription =
            cx.subscribe_in(&custom_input, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
        let app_state_observation = cx.observe(&app_state, |_, _, cx| cx.notify());
        Self {
            app_state,
            custom_input,
            error: None,
            _app_state_observation: app_state_observation,
            _custom_input_subscription: custom_input_subscription,
        }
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
                    .child(div().text_sm().child(agent.name.clone()))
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
                            element.child(div().text_xs().text_color(muted).child(label))
                        },
                    )
                    .child(div().text_xs().text_color(acp_color).child(acp_label))
                    .when(!agent.installed, |element| {
                        element.child(div().text_xs().text_color(warning).child("未安装"))
                    }),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(format!("{} · {}", agent.id, agent.description)),
            );

        if let AgentInstallState::Failed(message) =
            self.app_state.read(cx).agent_install_state(&agent.id)
        {
            lines = lines.child(
                div()
                    .text_xs()
                    .text_color(danger)
                    .child(format!("安装失败：{}", truncate_text(&message, 160))),
            );
        }
        if let Some(note) = &agent.acp_note {
            lines = lines.child(
                div()
                    .text_xs()
                    .text_color(danger)
                    .child(truncate_text(note, 160)),
            );
        }
        if !agent.installed {
            if let Some(hint) = &agent.install_hint {
                lines = lines.child(
                    div()
                        .text_xs()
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
            lines = lines.child(div().text_xs().text_color(muted).child(text));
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
                    .child(div().text_sm().child(agent.name.clone()))
                    .child(div().text_xs().text_color(muted).child(format!(
                        "{} · {}",
                        agent.id,
                        command_line(agent)
                    ))),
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
        let muted = cx.theme().muted_foreground;
        let error_color = cx.theme().danger;

        let mut rows = Vec::new();
        for agent in &agents {
            rows.push(self.render_agent_row(agent, &settings, cx));
        }
        if agents.is_empty() {
            rows.push(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("还没有探测到 Agent。打开主窗口后会自动探测本机已安装的 CLI。")
                    .into_any_element(),
            );
        }

        let default_menu = self.render_default_menu(&settings, cx);

        let mut custom_cards: Vec<AnyElement> = Vec::new();
        for agent in &settings.custom {
            custom_cards.push(self.render_custom_card(agent, cx));
        }
        if custom_cards.is_empty() {
            custom_cards.push(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("没有自定义 Agent。")
                    .into_any_element(),
            );
        }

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

        let page = v_flex()
            .id("agents-page")
            .w_full()
            .gap(px(16.))
            .child(settings_group(
                "Agent",
                Some("默认选择与启用开关；ACP 探测对所有已安装 Agent 生效"),
                vec![
                    setting_row(
                        "默认 Agent",
                        "自动选择会优先用上次使用的 Agent，其次用第一个可用项",
                        default_menu,
                        cx,
                    ),
                    setting_row(
                        "本机 Agent",
                        "关闭开关后不能在会话里选用；探测与状态始终展示",
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(format!("{} 项", agents.len()))
                            .into_any_element(),
                        cx,
                    ),
                ],
                cx,
            ))
            .child(settings_group("已探测", None, rows, cx))
            .child(settings_group(
                "自定义 Agent",
                Some("按「id | 显示名 | 命令 参数…」添加；命令在会话工作区里执行"),
                vec![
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
                ],
                cx,
            ))
            .child(settings_group("已添加", None, custom_cards, cx));
        // 布局测试用：仅在 test 构建记录边界（与工作台探针同一做法）。
        #[cfg(test)]
        let page = page.debug_selector(|| "agents-page".to_string());
        page
    }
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

    use super::{command_line, parse_custom_agent};
    use melody_core::{AgentSettings, CustomAgentConfig};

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
}
