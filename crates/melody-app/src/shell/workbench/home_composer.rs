//! Kettu 风格首页：问候语 + Agent 下拉 + 居中输入卡 + 底栏。
//!
//! 布局参数对齐 Kettu 的 `new-session`：内容列居中、问候语 28–36px（字重 600）、卡片 14px 圆角，
//! 工具行左侧「+ / 权限」，右侧「模型 / 发送」，底栏一行「本机 / 项目 / 分支」
//! 与「对话 / 工作流」段控。动效只用 [`crate::motion`] 的时长与缓动，播完即停。

use std::path::Path;
use std::time::Instant;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    box_shadow,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, Textarea},
    popover::Popover,
    scroll::ScrollableElement as _,
    v_flex, ActiveTheme as _, Icon, Selectable as _, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_engine::AgentSummary;

use crate::motion;
use crate::theme_bridge::{self, Typography, UI_LINE_HEIGHT};

use super::agent_icon;
use super::context_panel::ContextTab;
use super::home::{last_started_at, local_hour_weekday, HomeMode, LEAVING_OFFSET};
use super::home_starline;
use super::view::{
    choice_current, choice_label, is_full_access_look, menu_max_height, mode_choice_label,
    mode_look, mode_look_icon, probe, probe_dynamic, ChoiceMenuSpec, ModelEffortSpec, Palette,
    SendOrigin, WorkbenchView,
};
use super::workspace_hover;

/// 段控每一段的宽度（14px 图标 + 5px 间距 + 2~3 个汉字 + 左右留白）。
const MODE_SEGMENT_WIDTH: f32 = 86.0;
/// 首页输入卡里文本域的高度。
const HOME_FIELD_HEIGHT: f32 = 84.0;

impl WorkbenchView {
    /// 新建对话页：空会话（草稿、没有消息）时占据整个主区。
    ///
    /// 首条消息仍走 [`WorkbenchView::send_prompt`] 与 ACP 引擎，这里只换外观：
    /// 有内容的会话照旧渲染 `wb-chat` 的对话流、审批、委派与终端抽屉。
    pub(super) fn render_home(
        &mut self,
        weak: &WeakEntity<Self>,
        session_id: &str,
        workspace_id: &str,
        workspace_path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.ensure_agent_probe(cx);
        // 同一份草稿重复渲染不重播入场：代次只在真的换会话时自增。
        self.home.enter(session_id);

        // `@` / `/` 浮层里按下的 Enter：拿得到窗口的这一刻再替换输入。
        if self.pending_slash_accept {
            self.pending_slash_accept = false;
            let index = self.slash_highlight;
            self.accept_slash(index, window, cx);
        }
        if self.pending_mention_accept {
            self.pending_mention_accept = false;
            let index = self.mention_highlight;
            self.accept_mention(index, window, cx);
        }
        if self.mention_open && self.mention_query(cx).is_none() {
            self.mention_open = false;
        }
        let mention_candidates = if self.mention_open {
            self.mention_candidates(cx)
        } else {
            Vec::new()
        };
        if self.slash_open && self.slash_query(cx).is_none() {
            self.slash_open = false;
        }
        let slash_candidates = if self.slash_open {
            self.slash_candidates(cx)
        } else {
            Vec::new()
        };

        let palette = Palette::from_app(cx);
        let Palette {
            border,
            surface,
            muted,
            foreground,
            subtitle,
            hover,
            primary,
            primary_foreground: primary_fg,
            ..
        } = palette;

        let settings = self.app_state.read(cx).workbench().clone();
        let typography = theme_bridge::typography(self.app_state.read(cx).appearance());
        let current_agent = self.composer_agent_id(cx);
        let probed = self.agent_options.get(&current_agent).cloned();
        let probing = self.probing_agents.contains(&current_agent);
        let probe_note = self.agent_probe_errors.get(&current_agent).cloned();
        // 会话自报的列表优先，还没有会话时用探测结果：发第一条消息前就能选。
        let session_choices = self.options.get(session_id).cloned().unwrap_or_default();
        let models = if session_choices.models.is_empty() {
            probed
                .as_ref()
                .map(|options| options.models.clone())
                .unwrap_or_default()
        } else {
            session_choices.models.clone()
        };
        let modes = if session_choices.modes.is_empty() {
            probed
                .as_ref()
                .map(|options| options.modes.clone())
                .unwrap_or_default()
        } else {
            session_choices.modes.clone()
        };
        let efforts = if session_choices.efforts.is_empty() {
            probed
                .as_ref()
                .map(|options| options.efforts.clone())
                .unwrap_or_default()
        } else {
            session_choices.efforts.clone()
        };
        let model_label = choice_label(&models, settings.composer_model.as_deref(), "默认模型");
        let mode_current = choice_current(
            settings.composer_mode.as_deref(),
            session_choices.current_mode.as_deref(),
            probed
                .as_ref()
                .and_then(|options| options.current_mode.as_deref()),
        );
        let effort_current = choice_current(
            settings.composer_effort.as_deref(),
            session_choices.current_effort.as_deref(),
            probed
                .as_ref()
                .and_then(|options| options.current_effort.as_deref()),
        );
        let mode_label = mode_choice_label(&modes, mode_current, "默认模式");
        let mode_alert = mode_current.is_some_and(is_full_access_look);

        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let motion_enabled = !reduce_motion;
        let generation = self.home.generation();
        let now_ms = agents_db::now_ms();
        let last_started = last_started_at(&self.nodes);
        let (hour, weekday) = local_hour_weekday(now_ms);
        let greeting_text = self
            .home
            .greeting_line(now_ms, last_started, hour, weekday)
            .to_string();
        let leaving = self.home.leaving_active_for(session_id, Instant::now());
        let leaving_generation = self.home.leaving_generation();
        // 平台拖拽没有 leave 事件：拖拽已不在窗口里时复位覆盖层。
        if self.home.drop_hover() && !cx.has_active_drag() {
            self.home.set_drop_hover(false);
        }

        // 工具行右侧：模型浮层（长列表带过滤，内嵌思考强度分段）。
        // 不把整棵 Popover 包进 `chip_morph`，否则选中模型关闭浮层时外层淡入动画
        // 会和浮层自身的淡出动画打架导致抽搐。
        let effort_spec = (!efforts.is_empty()).then(|| ModelEffortSpec {
            choices: efforts,
            current: effort_current.map(str::to_string),
        });
        let model_menu = self.render_model_menu(
            ChoiceMenuSpec {
                label: model_label,
                choices: models,
                current: settings.composer_model.clone(),
                session_id: Some(session_id.to_string()),
                loading: probing,
                note: probe_note.clone(),
                alert: false,
                icon: None,
            },
            effort_spec,
            Anchor::BottomRight,
            weak,
            window,
            cx,
        );
        // 权限 / 模式胶囊：向上展开的自定义 Popover，对齐 Kettu `useModeControl`。
        let mode_chip = self.render_mode_menu(
            ChoiceMenuSpec {
                label: mode_label,
                choices: modes,
                current: mode_current.map(str::to_string),
                session_id: Some(session_id.to_string()),
                loading: probing,
                note: probe_note,
                alert: mode_alert,
                icon: Some(mode_look_icon(mode_look(mode_current))),
            },
            weak,
            window,
            cx,
        );

        // Kettu 风格的紧凑 Agent 下拉：触发按钮只显示当前 Agent 图标 + 名称，
        // 点开后可搜索并列出全部已安装 Agent；选中复用 `choose_composer_agent`。
        let now = Instant::now();
        self.agent_menu_presence
            .set_open(self.agent_menu_open, now, reduce_motion);
        if self.agent_menu_presence.is_running(now) {
            window.request_animation_frame();
        }
        let menu_visible = self.agent_menu_open || self.agent_menu_presence.is_mounted(now);
        let menu_progress = self.agent_menu_presence.progress(now);
        let menu_seq = self.agent_menu_seq;
        let agents: Vec<AgentSummary> = self
            .agents
            .iter()
            .filter(|agent| agent.installed)
            .cloned()
            .collect();
        let detected = !self.agents.is_empty();
        let agent_row: AnyElement = if agents.is_empty() {
            probe(
                div()
                    .id("wb-new-agents")
                    .h(px(34.))
                    .px(px(14.))
                    .flex()
                    .items_center()
                    .rounded(px(999.))
                    .border_1()
                    .border_color(border.alpha(0.6))
                    .text_size(px(typography.ui_size))
                    .line_height(px(typography.ui_size * UI_LINE_HEIGHT))
                    .text_color(muted)
                    .child(if detected {
                        "没有可用的 Agent"
                    } else {
                        "正在检测 Agent…"
                    }),
                "wb-new-agents",
            )
            .into_any_element()
        } else {
            let current = agents
                .iter()
                .find(|agent| agent.id == current_agent)
                .unwrap_or(&agents[0]);
            let trigger_icon_id = current.id.clone();
            let trigger_icon = probe_dynamic(
                div()
                    .flex_shrink_0()
                    .child(agent_icon::agent_icon_for_theme(
                        &current.id,
                        px(16.),
                        foreground,
                    )),
                move || format!("wb-new-agent-trigger-icon-{trigger_icon_id}"),
            );
            let trigger = probe(
                Button::new("wb-agent-picker-trigger")
                    .ghost()
                    .h(px(34.))
                    .w(px(196.))
                    .rounded(px(999.))
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_center()
                            .gap(px(6.))
                            .child(trigger_icon)
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(typography.ui_size))
                                    .line_height(px(typography.ui_size * UI_LINE_HEIGHT))
                                    .child(current.name.clone()),
                            )
                            .child(
                                Icon::new(IconName::ChevronDown)
                                    .with_size(px(12.))
                                    .text_color(muted),
                            ),
                    ),
                "wb-new-agents",
            );
            let panel = if menu_visible {
                let query = self.agent_filter.read(cx).value().to_string();
                let filtered = filter_agents(&agents, &query);
                let highlight = self.agent_highlight.min(filtered.len().saturating_sub(1));
                let mut rows: Vec<AnyElement> = Vec::with_capacity(filtered.len().max(1));
                if filtered.is_empty() {
                    rows.push(
                        div()
                            .px(px(10.))
                            .py(px(8.))
                            .text_size(px(typography.small_size))
                            .line_height(px(18.))
                            .text_color(muted)
                            .child("没有匹配的 Agent")
                            .into_any_element(),
                    );
                }
                for (index, agent) in filtered.iter().enumerate() {
                    let selected = agent.id == current_agent;
                    let highlighted = index == highlight;
                    let weak_pick = weak.clone();
                    let weak_hover = weak.clone();
                    let id = agent.id.clone();
                    let icon_id = agent.id.clone();
                    let row_selector_id = agent.id.clone();
                    let icon = probe_dynamic(
                        div()
                            .flex_shrink_0()
                            .child(agent_icon::agent_icon_for_theme(
                                &agent.id,
                                px(16.),
                                foreground,
                            )),
                        move || format!("wb-new-agent-icon-{icon_id}"),
                    );
                    let row = probe_dynamic(
                        div()
                            .id(SharedString::from(format!("wb-new-agent-{}", agent.id)))
                            .h(px(32.))
                            .w_full()
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .rounded(px(8.))
                            .cursor_pointer()
                            .when(highlighted, |this| this.bg(hover))
                            .when(selected, |this| {
                                this.border_1().border_color(border.alpha(0.7))
                            })
                            .hover(|this| this.bg(hover))
                            .on_hover(move |hovered, _, cx| {
                                if *hovered {
                                    let _ = weak_hover.update(cx, |view, cx| {
                                        if view.agent_highlight != index {
                                            view.agent_highlight = index;
                                            cx.notify();
                                        }
                                    });
                                }
                            })
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                let id = id.clone();
                                let _ = weak_pick.update(cx, |view, cx| {
                                    view.choose_composer_agent(id, cx);
                                    view.close_agent_menu(cx);
                                });
                            })
                            .child(icon)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(typography.ui_size))
                                    .line_height(px(typography.ui_size * UI_LINE_HEIGHT))
                                    .text_color(foreground)
                                    .child(agent.name.clone()),
                            )
                            .when(selected, |this| {
                                this.child(
                                    Icon::new(IconName::Check)
                                        .with_size(px(13.))
                                        .text_color(primary),
                                )
                            }),
                        move || format!("wb-new-agent-{row_selector_id}"),
                    )
                    .into_any_element();
                    rows.push(motion::animated_stagger_item(
                        motion::transition_id("wb-agent-row", &agent.id, menu_seq),
                        index,
                        motion_enabled,
                        row,
                    ));
                }
                let list_cap = (menu_max_height(window) - px(44.)).max(px(120.));
                let list = v_flex()
                    .id("wb-agent-list-shell")
                    .relative()
                    .w_full()
                    .vertical_scrollbar(&self.agent_menu_scroll)
                    .child(
                        v_flex()
                            .id("wb-agent-list")
                            .w_full()
                            .max_h(list_cap)
                            .overflow_y_scroll()
                            .track_scroll(&self.agent_menu_scroll)
                            .gap_0p5()
                            .children(rows),
                    );
                let weak_keys = weak.clone();
                let filter_input = Input::new(&self.agent_filter)
                    .small()
                    .text_size(px(typography.ui_size))
                    .w_full();
                Some(
                    v_flex()
                        .w(px(300.))
                        .gap(px(6.))
                        .relative()
                        .top(motion::presence_offset(menu_progress))
                        .opacity(motion::presence_opacity(menu_progress))
                        .capture_key_down(move |event: &KeyDownEvent, _window, cx| {
                            let key = event.keystroke.key.as_str();
                            if !matches!(key, "up" | "down" | "enter" | "escape")
                                || event.keystroke.modifiers.number_of_modifiers() != 0
                            {
                                return;
                            }
                            let handled = weak_keys
                                .update(cx, |view, cx| view.on_agent_menu_key(key, cx))
                                .unwrap_or(false);
                            if handled {
                                cx.stop_propagation();
                            }
                        })
                        .child(filter_input)
                        .child(list),
                )
            } else {
                None
            };
            let weak_open = weak.clone();
            let mut popover = Popover::new("wb-new-agent-picker")
                .anchor(Anchor::TopLeft)
                .offset(px(6.))
                .open(menu_visible)
                .on_open_change(move |open, window, cx| {
                    let open = *open;
                    let _ = weak_open.update(cx, |view, cx| {
                        view.agent_menu_open = open;
                        let reduce_motion = view.app_state.read(cx).reduce_motion();
                        view.agent_menu_presence
                            .set_open(open, Instant::now(), reduce_motion);
                        if open {
                            view.agent_menu_seq = view.agent_menu_seq.wrapping_add(1);
                            view.clear_agent_filter(window, cx);
                            let handle = view.agent_filter.read(cx).focus_handle(cx);
                            handle.focus(window, cx);
                        }
                        cx.notify();
                    });
                })
                .trigger(trigger);
            if let Some(panel) = panel {
                popover = popover.child(panel);
            }
            popover.into_any_element()
        };

        // 附件芯片、`@` 与 `/` 浮层与贴底 Composer 共用同一套渲染。
        let attachment_chips = self.render_attachment_chips(weak, border, hover, subtitle);
        let mention_popover = self.render_mention_popover(weak, &mention_candidates, &palette);
        let slash_popover = self.render_slash_popover(weak, &slash_candidates, &palette);

        let weak_keys = weak.clone();
        let input = div()
            .relative()
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                let modifiers = event.keystroke.modifiers;
                let shift_tab =
                    key == "tab" && modifiers.shift && modifiers.number_of_modifiers() == 1;
                if !shift_tab
                    && (!matches!(key, "escape" | "up" | "down" | "enter")
                        || modifiers.number_of_modifiers() != 0)
                {
                    return;
                }
                let handled = weak_keys
                    .update(cx, |view, cx| {
                        if shift_tab {
                            view.cycle_composer_mode(cx)
                        } else {
                            view.handle_composer_key(key, cx)
                        }
                    })
                    .unwrap_or(false);
                if handled {
                    cx.stop_propagation();
                    window.refresh();
                }
            })
            .child(
                Textarea::new(&self.composer_state(cx))
                    .h(px(HOME_FIELD_HEIGHT))
                    .bordered(false)
                    .appearance(false)
                    .text_size(px(typography.thread_prose_size))
                    .line_height(px(
                        typography.thread_prose_size * typography.prose_line_height
                    ))
                    .accessibility_id("wb-composer-input"),
            )
            .when_some(mention_popover, |this, popover| this.child(popover))
            .when_some(slash_popover, |this, popover| this.child(popover));

        // 工具行：左侧「+ / 权限」，右侧「模型（含思考强度）/ 发送」。
        let weak_attach = weak.clone();
        let attach = Button::new("wb-composer-attach")
            .ghost()
            .rounded(px(999.))
            .tooltip("附加文件")
            .icon(Icon::new(IconName::Plus).size_3())
            .on_click(move |_, window, cx| {
                let _ = weak_attach.update(cx, |view, cx| view.pick_attachments(window, cx));
            });
        let can_send = !self.composer_state(cx).read(cx).value().trim().is_empty()
            || !self.attached_files.is_empty()
            || !self.attached_images.is_empty();
        // 空输入时发送键保持中性灰，有内容才点亮成主色。
        let (send_bg, send_fg) = if can_send {
            (primary, primary_fg)
        } else {
            (surface.alpha(0.9), muted)
        };
        let weak_down = weak.clone();
        let weak_up = weak.clone();
        let weak_out = weak.clone();
        let weak_click = weak.clone();
        let send_button = div()
            .id("wb-composer-send-round")
            .size(px(30.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(999.))
            .bg(send_bg)
            .cursor_pointer()
            .hover(|style| style.opacity(0.9))
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                let _ = weak_down.update(cx, |view, cx| {
                    view.begin_send_hold(SendOrigin::Home, cx);
                });
            })
            .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                let _ = weak_up.update(cx, |view, cx| view.release_send_hold(cx));
            })
            .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                let _ = weak_out.update(cx, |view, cx| view.cancel_send_hold_out(cx));
            })
            .on_click(move |_, window, cx| {
                let _ = weak_click.update(cx, |view, cx| view.on_send_click(window, cx));
            })
            .child(Icon::new(IconName::ArrowUp).size_3().text_color(send_fg));
        let send_menu = self.render_send_menu(weak, SendOrigin::Home, window, cx);
        let weak_leave = weak.clone();
        let send = probe(
            div()
                .id("wb-composer-send-home-slot")
                .flex_shrink_0()
                .relative()
                .on_hover(move |hovered, _, cx| {
                    let _ =
                        weak_leave.update(cx, |view, cx| view.set_send_button_hover(*hovered, cx));
                })
                .child(send_button)
                .when_some(send_menu, |this, menu| this.child(menu)),
            "wb-composer-send-round",
        );
        let toolbar = h_flex()
            .w_full()
            .items_center()
            .gap_1()
            .child(attach)
            .child(mode_chip)
            .child(div().flex_1())
            .child(model_menu)
            .child(send);

        let focused = self.composer_focused;
        let pulse_seq = self.home.focus_pulse_seq();
        let is_dark = cx.theme().mode.is_dark();
        let weak_drop = weak.clone();
        let card = probe(
            v_flex()
                .id("wb-composer")
                .w_full()
                .rounded(px(16.))
                .border_1()
                .border_color(if is_dark {
                    gpui::white().alpha(0.08)
                } else {
                    gpui::black().alpha(0.06)
                })
                .bg(if is_dark {
                    gpui::rgb(0x1c1c1f).into()
                } else {
                    cx.theme().background
                })
                .shadow(if is_dark {
                    vec![
                        box_shadow(px(0.), px(0.), px(0.), px(0.5), gpui::white().alpha(0.10)),
                        box_shadow(px(0.), px(1.), px(2.), px(0.), gpui::black().alpha(0.40)),
                    ]
                } else {
                    vec![
                        box_shadow(px(0.), px(0.), px(0.), px(0.5), gpui::black().alpha(0.06)),
                        box_shadow(px(0.), px(1.), px(1.), px(-1.), gpui::black().alpha(0.10)),
                        box_shadow(px(0.), px(1.), px(2.), px(0.), gpui::black().alpha(0.05)),
                    ]
                })
                .px(px(14.))
                .py(px(12.))
                .gap(px(6.))
                .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(hover.alpha(0.6)))
                .on_drop::<ExternalPaths>(move |paths, _, cx| {
                    let raw = paths.paths().to_vec();
                    let _ = weak_drop.update(cx, |view, cx| {
                        view.attach_dropped_paths(raw, cx);
                    });
                })
                .when_some(attachment_chips, |this, chips| this.child(chips))
                .child(input)
                .child(toolbar),
            "wb-composer",
        );
        // 焦点提示脉冲（A4 `kettu-composer-attention` 650ms）：重新获得焦点时描边
        // 由 0.55 提到 1.0 再回落，播完停在聚焦稳态；普通重绘不重播。
        let card: AnyElement = if motion_enabled && focused && pulse_seq > 0 {
            card.with_animation(
                motion::transition_id("wb-home-attention", "", pulse_seq),
                Animation::new(motion::DURATION_PULSE_ATTENTION).with_easing(motion::ease_standard),
                move |this, delta| {
                    this.border_color(primary.alpha(0.55 + 0.45 * motion::pulse_opacity(delta)))
                },
            )
            .into_any_element()
        } else {
            card.into_any_element()
        };

        // 底栏：本机 / 项目（向上弹出自定义浮层，对齐 Kettu ProjectMenu）/ 分支，右侧「对话 / 工作流」。
        let workspaces: Vec<(String, String, String)> = self
            .nodes
            .iter()
            .map(|node| {
                let name = Path::new(&node.workspace.root_path)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or(&node.workspace.root_path)
                    .to_string();
                let hint = workspace_hover::compact_display_path(&node.workspace.root_path);
                (node.workspace.id.clone(), name, hint)
            })
            .collect();
        let workspace_label = Path::new(workspace_path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(workspace_path)
            .to_string();
        let active_workspace = workspace_id.to_string();
        let ws_now = Instant::now();
        self.workspace_menu_presence
            .set_open(self.workspace_menu_open, ws_now, reduce_motion);
        if self.workspace_menu_presence.is_running(ws_now) {
            window.request_animation_frame();
        }
        let ws_menu_visible =
            self.workspace_menu_open || self.workspace_menu_presence.is_mounted(ws_now);
        let ws_menu_progress = self.workspace_menu_presence.progress(ws_now);
        let popover_bg = cx.theme().popover;
        let popover_radius = cx.theme().radius_lg.max(px(12.));

        let ws_panel = if ws_menu_visible {
            let mut list = v_flex().w_full().gap(px(2.));
            let header = h_flex()
                .w_full()
                .items_center()
                .gap(px(6.))
                .px(px(10.))
                .pt(px(8.))
                .pb(px(5.))
                .child(
                    Icon::new(IconName::Monitor)
                        .with_size(px(13.))
                        .text_color(muted)
                        .flex_shrink_0(),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(muted)
                        .child("本机"),
                );
            for (index, (id, name, hint)) in workspaces.iter().enumerate() {
                let is_active = *id == active_workspace;
                let weak_pick = weak.clone();
                let pick_id = id.clone();
                list = list.child(
                    h_flex()
                        .id(SharedString::from(format!("wb-ws-row-{index}")))
                        .w_full()
                        .h(px(36.))
                        .px(px(10.))
                        .gap(px(8.))
                        .items_center()
                        .rounded(px(8.))
                        .cursor_pointer()
                        .when(is_active, |this| this.bg(hover))
                        .hover(move |style| style.bg(hover))
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            let id = pick_id.clone();
                            let _ = weak_pick.update(cx, |view, cx| {
                                view.close_workspace_menu(cx);
                                view.create_session(&id, cx);
                            });
                        })
                        .child(
                            Icon::new(if is_active {
                                IconName::FolderOpen
                            } else {
                                IconName::Folder
                            })
                            .with_size(px(15.))
                            .text_color(if is_active { foreground } else { muted })
                            .flex_shrink_0(),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(13.))
                                        .when(is_active, |this| {
                                            this.font_weight(FontWeight::MEDIUM)
                                        })
                                        .text_color(foreground)
                                        .child(name.clone()),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.))
                                        .text_color(muted)
                                        .child(hint.clone()),
                                ),
                        )
                        .when(is_active, |this| {
                            this.child(
                                Icon::new(IconName::Check)
                                    .with_size(px(14.))
                                    .text_color(foreground)
                                    .flex_shrink_0(),
                            )
                        }),
                );
            }
            let weak_add = weak.clone();
            let add_row = h_flex()
                .id("wb-ws-add")
                .w_full()
                .h(px(34.))
                .px(px(10.))
                .gap(px(8.))
                .items_center()
                .rounded(px(8.))
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    let _ = weak_add.update(cx, |view, cx| {
                        view.close_workspace_menu(cx);
                        view.pick_workspace(window, cx);
                    });
                })
                .child(
                    Icon::new(IconName::Plus)
                        .with_size(px(14.))
                        .text_color(muted)
                        .flex_shrink_0(),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(foreground)
                        .child("添加本地仓库…"),
                );

            let opacity = motion::presence_opacity(ws_menu_progress);
            let shadow_strength = opacity * opacity * opacity;
            Some(
                v_flex()
                    .id("wb-new-workspace-panel")
                    .w(px(280.))
                    .p(px(6.))
                    .gap(px(2.))
                    .rounded(popover_radius)
                    .bg(popover_bg)
                    .border_1()
                    .border_color(border.alpha(0.65))
                    .shadow(vec![
                        box_shadow(
                            px(0.),
                            px(6.),
                            px(20.),
                            px(0.),
                            gpui::black().alpha(0.12 * shadow_strength),
                        ),
                        box_shadow(
                            px(0.),
                            px(1.),
                            px(3.),
                            px(0.),
                            gpui::black().alpha(0.06 * shadow_strength),
                        ),
                    ])
                    .relative()
                    .top(motion::presence_offset(ws_menu_progress))
                    .opacity(opacity)
                    .child(header)
                    .child(
                        div()
                            .id("wb-new-workspace-scroll")
                            .w_full()
                            .max_h(px(260.))
                            .overflow_y_scroll()
                            .child(list),
                    )
                    .child(div().w_full().h(px(1.)).my(px(4.)).bg(border.alpha(0.55)))
                    .child(add_row),
            )
        } else {
            None
        };

        let ws_fg = if ws_menu_visible { foreground } else { muted };
        let ws_trigger = Button::new("wb-new-workspace")
            .ghost()
            .small()
            .h(px(26.))
            .rounded(px(999.))
            .selected(ws_menu_visible)
            .accessibility_label(workspace_label.clone())
            .tooltip(workspace_hover::compact_display_path(workspace_path))
            .child(
                h_flex()
                    .min_w_0()
                    .items_center()
                    .gap(px(5.))
                    .child(
                        Icon::new(IconName::Folder)
                            .with_size(px(13.))
                            .text_color(ws_fg)
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(typography.ui_size))
                            .line_height(px(typography.ui_size * UI_LINE_HEIGHT))
                            .text_color(ws_fg)
                            .child(workspace_label),
                    )
                    .child(
                        Icon::new(IconName::ChevronDown)
                            .with_size(px(12.))
                            .text_color(ws_fg)
                            .flex_shrink_0(),
                    ),
            );
        let weak_ws_open = weak.clone();
        let mut ws_popover = Popover::new("wb-new-workspace-popover")
            .anchor(Anchor::BottomLeft)
            .offset(px(6.))
            .appearance(false)
            .overlay_closable(true)
            .open(ws_menu_visible)
            .on_open_change(move |open, _, cx| {
                let open = *open;
                let _ = weak_ws_open.update(cx, |view, cx| {
                    view.workspace_menu_open = open;
                    if open {
                        if view.model_menu_open {
                            view.close_model_menu(cx);
                        }
                        if view.mode_menu_open {
                            view.close_mode_menu(cx);
                        }
                    }
                    let reduce_motion = view.app_state.read(cx).reduce_motion();
                    view.workspace_menu_presence
                        .set_open(open, Instant::now(), reduce_motion);
                    cx.notify();
                });
            })
            .trigger(ws_trigger);
        if let Some(panel) = ws_panel {
            ws_popover = ws_popover.child(panel);
        }
        let workspace_menu = ws_popover.into_any_element();
        let branch = self
            .context_panel
            .git
            .as_ref()
            .filter(|_git| self.context_panel.git_root.as_deref() == Some(workspace_path))
            .and_then(|git| git.branch.clone())
            .filter(|branch| !branch.is_empty());
        let weak_branch = weak.clone();
        let branch_button = branch.map(|branch| {
            Button::new("wb-new-branch")
                .ghost()
                .small()
                .h(px(26.))
                .rounded(px(999.))
                .icon(Icon::new(IconName::GitBranch).size_3())
                .accessibility_label(branch.clone())
                .child(
                    div()
                        .min_w_0()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(typography.ui_size))
                        .line_height(px(typography.ui_size * UI_LINE_HEIGHT))
                        .text_color(muted)
                        .child(branch),
                )
                .on_click(move |_, _, cx| {
                    let _ = weak_branch.update(cx, |view, cx| {
                        view.open_context_tab(ContextTab::Git, cx);
                    });
                })
                .into_any_element()
        });
        let host_chip = h_flex()
            .id("wb-new-host")
            .h(px(26.))
            .flex_shrink_0()
            .gap_1p5()
            .items_center()
            .rounded(px(999.))
            .px(px(8.))
            .child(
                Icon::new(IconName::Monitor)
                    .with_size(px(13.))
                    .text_color(muted),
            )
            .child(
                div()
                    .text_size(px(typography.ui_size))
                    .line_height(px(typography.ui_size * UI_LINE_HEIGHT))
                    .text_color(muted)
                    .child("本机"),
            );
        let switch = mode_switch(
            self.home.mode(),
            self.home.mode_seq(),
            cx.theme().background,
            motion_enabled,
            &palette,
            &typography,
            weak,
        );
        let context_row = probe(h_flex().id("wb-new-context"), "wb-new-context")
            .w_full()
            .px(px(6.))
            .items_center()
            .gap_1()
            .child(host_chip)
            .child(workspace_menu)
            .when_some(branch_button, |this, button| this.child(button))
            .child(div().flex_1())
            .child(switch);

        let workflow_mode = self.home.mode() == HomeMode::Workflow;
        // 工作流档位：首页显示蓝图节点图发起卡（选择器 + 节点图 + 开始按钮），
        // 节点错峰入场沿用首页的动效开关与会话代次；对话档位保持原样。
        let workflow_card = workflow_mode
            .then(|| self.render_workflow_card(weak, session_id, motion_enabled, generation, cx));

        let pickup = self.render_home_pickup(weak, window, cx);
        let drop_overlay = self.render_home_drop_overlay(motion_enabled, &palette);

        // 问候语 + StarLine：星标锚在问候语右侧，入场代次变化时播一轮有限爆开。
        // Kettu `--text-greeting`：28–36px，随容器宽度在区间内缩放，字重 600。
        let greeting_size = (window.viewport_size().width.as_f32() * 0.05)
            .clamp(typography.greeting_size_min, typography.greeting_size_max);
        let greeting = probe(
            div()
                .text_size(px(greeting_size))
                .line_height(px(greeting_size * 1.2))
                .font_weight(FontWeight(typography.weight_semibold))
                .text_color(foreground)
                .child(greeting_text),
            "wb-home-greeting",
        );
        let greeting = div().relative().child(greeting).child(
            div().absolute().top(px(4.)).right(px(-28.)).child(
                home_starline::render_home_starline(generation, motion_enabled, &palette),
            ),
        );
        // 离开过渡（Kettu `data-phase="leaving"`）：标题上移淡出、胶囊下移淡出，
        // 180ms 播完即切到对话流；减弱动态效果时根本不进入过渡。
        let greeting: AnyElement = if leaving {
            greeting
                .with_animation(
                    motion::transition_id("wb-home-leaving-title", "", leaving_generation),
                    Animation::new(motion::DURATION_BASE).with_easing(motion::ease_out),
                    move |this, delta| {
                        this.opacity(1.0 - delta)
                            .relative()
                            .top(px(-LEAVING_OFFSET * delta))
                    },
                )
                .into_any_element()
        } else {
            greeting.into_any_element()
        };
        let agent_row: AnyElement = if leaving {
            div()
                .child(agent_row)
                .with_animation(
                    motion::transition_id("wb-home-leaving-chips", "", leaving_generation),
                    Animation::new(motion::DURATION_BASE).with_easing(motion::ease_out),
                    move |this, delta| {
                        this.opacity(1.0 - delta)
                            .relative()
                            .top(px(LEAVING_OFFSET * delta))
                    },
                )
                .into_any_element()
        } else {
            agent_row.into_any_element()
        };

        // 标题 / 胶囊 / 输入卡 / 底栏错峰入场：只动 opacity 与绘制位移，播完即停。
        // 工作流蓝图画在输入卡与底栏之后（Kettu `new-session` 的 A+B 布局），
        // 换档时标题、输入卡与档位段控保持不动，只有蓝图在下方出现 / 收起。
        // 排队卡片（空闲长按选「排队」或运行中入队）：首页也如实展示，点「继续发送」即发出。
        let queued = self.render_queued_prompts(weak, session_id, motion_enabled, cx);
        let mut column = v_flex()
            .flex_shrink_0()
            .w_full()
            .items_center()
            .gap(px(18.))
            .px(px(24.))
            .child(motion::animated_stagger_item(
                motion::transition_id("wb-home-greeting-in", "", generation),
                0,
                motion_enabled,
                greeting,
            ))
            .child(motion::animated_stagger_item(
                motion::transition_id("wb-home-agents-in", "", generation),
                1,
                motion_enabled,
                agent_row,
            ))
            .when_some(queued, |this, queue| this.child(queue))
            .child(motion::animated_stagger_scale_rise(
                motion::transition_id("wb-home-card-in", "", generation),
                2,
                motion_enabled,
                motion::RISE_OFFSET,
                motion::CARD_ENTER_INSET,
                card,
            ))
            .child(motion::animated_stagger_rise(
                motion::transition_id("wb-home-tray-in", "", generation),
                3,
                motion_enabled,
                motion::PRESENCE_OFFSET,
                context_row,
            ))
            .when_some(workflow_card, |this, card| {
                this.child(motion::animated_stagger_scale_rise(
                    motion::transition_id("wb-home-workflow-in", "", generation),
                    4,
                    motion_enabled,
                    motion::RISE_OFFSET,
                    motion::CARD_ENTER_INSET,
                    card,
                ))
            })
            .when_some(pickup, |this, pickup| this.child(pickup));
        if let Some(max_width) = self.chat_max_width(cx) {
            column = column.max_w(max_width);
        }

        let weak_drag = weak.clone();
        let weak_drop_page = weak.clone();
        // Kettu `.ui-as-start.kettu-start`：从固定高度挂下而不是垂直居中，
        // 标题与输入卡在下方内容（Pickup / 工作流卡）变化时保持不动。
        let viewport_height = window.viewport_size().height.as_f32();
        let stage_top = (viewport_height * 0.22 - 8.0).max(56.0);
        let page = probe(
            v_flex()
                .id("wb-home")
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .items_center()
                .justify_start()
                .pt(px(stage_top))
                .pb(px(32.))
                // 工作流蓝图比输入卡高：窗口较矮时整页可滚动，底栏档位仍可触达。
                .when(workflow_mode, |this| this.overflow_y_scroll())
                .child(column)
                .when_some(drop_overlay, |this, overlay| this.child(overlay))
                .drag_over::<ExternalPaths>(move |style, _, _, cx| {
                    let _ = weak_drag.update(cx, |view, cx| {
                        if view.home.set_drop_hover(true) {
                            cx.notify();
                        }
                    });
                    style
                })
                .on_drop::<ExternalPaths>(move |paths, _, cx| {
                    let raw = paths.paths().to_vec();
                    let _ = weak_drop_page.update(cx, |view, cx| {
                        view.attach_dropped_paths(raw, cx);
                    });
                }),
            "wb-home",
        );
        if motion_enabled {
            // 只淡入：入场位移会把居中的列整体下推，测到的边界会抖。
            page.with_animation(
                crate::motion::transition_id("wb-home", session_id, generation),
                Animation::new(crate::motion::DURATION_STANDARD)
                    .with_easing(crate::motion::ease_out),
                |this, delta| this.opacity(crate::motion::enter_opacity(delta)),
            )
            .into_any_element()
        } else {
            page.into_any_element()
        }
    }
}

/// 底栏右侧的「对话 / 工作流」段控（对齐 Kettu `ModeSwitch` / `ui-segc`）：
/// 14px 语义图标 + 5px 间距、白底微阴影浮起滑块、只有真的切档（`mode_seq > 0`）才滑动。
fn mode_switch(
    mode: HomeMode,
    mode_seq: u64,
    thumb_bg: Hsla,
    motion: bool,
    palette: &Palette,
    typography: &Typography,
    weak: &WeakEntity<WorkbenchView>,
) -> AnyElement {
    let Palette {
        border,
        muted,
        foreground,
        ..
    } = *palette;
    let total = MODE_SEGMENT_WIDTH * 2.0 + 6.0;
    // 滑块静止位置：由档位下标决定。
    let rest = match mode {
        HomeMode::Chat => px(0.),
        HomeMode::Workflow => px(MODE_SEGMENT_WIDTH),
    };
    // 动画起点：从另一档滑过来，仅在真实切换（mode_seq > 0）时播放。
    let from = match mode {
        HomeMode::Chat => px(MODE_SEGMENT_WIDTH),
        HomeMode::Workflow => px(0.),
    };
    let thumb_shadows = vec![
        box_shadow(px(0.), px(0.), px(0.), px(0.5), gpui::black().alpha(0.06)),
        box_shadow(px(0.), px(1.), px(2.), px(0.), gpui::black().alpha(0.06)),
    ];
    let thumb_base = div()
        .absolute()
        .top(px(2.))
        .h(px(22.))
        .w(px(MODE_SEGMENT_WIDTH))
        .rounded(px(999.))
        .bg(thumb_bg)
        .shadow(thumb_shadows);
    let thumb: AnyElement = if motion && mode_seq > 0 {
        thumb_base
            .with_animation(
                crate::motion::transition_id("wb-home-mode-thumb", mode.label(), mode_seq),
                Animation::new(crate::motion::DURATION_STANDARD)
                    .with_easing(crate::motion::ease_out),
                move |this, delta| this.left(px(2.) + from + (rest - from) * delta),
            )
            .into_any_element()
    } else {
        thumb_base.left(px(2.) + rest).into_any_element()
    };
    let segment = |value: HomeMode| -> AnyElement {
        let weak = weak.clone();
        let active = mode == value;
        let label = value.label();
        let (selector, icon_name) = match value {
            HomeMode::Chat => ("wb-home-mode-chat", IconName::MessageCircle),
            HomeMode::Workflow => ("wb-home-mode-workflow", IconName::Workflow),
        };
        let fg = if active { foreground } else { muted };
        probe(
            div().id(SharedString::from(format!("wb-home-mode-{label}"))),
            selector,
        )
        .w(px(MODE_SEGMENT_WIDTH))
        .h(px(22.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(5.))
        .rounded(px(999.))
        .cursor_pointer()
        .text_size(px(typography.small_size))
        .line_height(px(16.))
        .font_weight(FontWeight(typography.weight_medium))
        .text_color(fg)
        .when(!active, |this| {
            this.hover(move |style| style.text_color(foreground))
        })
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            let _ = weak.update(cx, |view, cx| {
                if view.home.select(value) {
                    cx.notify();
                }
            });
        })
        .child(
            Icon::new(icon_name)
                .with_size(px(14.))
                .text_color(fg)
                .flex_shrink_0(),
        )
        .child(label)
        .into_any_element()
    };
    h_flex()
        .id("wb-home-mode")
        .relative()
        .h(px(28.))
        .w(px(total))
        .flex_shrink_0()
        .p(px(2.))
        .rounded(px(999.))
        .bg(muted.alpha(0.10))
        .border_1()
        .border_color(border.alpha(0.45))
        .child(thumb)
        .child(segment(HomeMode::Chat))
        .child(segment(HomeMode::Workflow))
        .into_any_element()
}

/// 按名称 / ID 大小写不敏感子串过滤已安装的 Agent；空查询原样返回全部。
pub(super) fn filter_agents<'a>(agents: &'a [AgentSummary], query: &str) -> Vec<&'a AgentSummary> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return agents.iter().collect();
    }
    agents
        .iter()
        .filter(|agent| {
            agent.name.to_lowercase().contains(&needle) || agent.id.to_lowercase().contains(&needle)
        })
        .collect()
}

impl WorkbenchView {
    /// 收起 Agent 下拉并驱动有限的退场过渡。
    pub(super) fn close_agent_menu(&mut self, cx: &mut Context<Self>) {
        self.agent_menu_open = false;
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        self.agent_menu_presence
            .set_open(false, Instant::now(), reduce_motion);
        cx.notify();
    }

    /// 清空 Agent 搜索框并回到列表顶部。
    pub(super) fn clear_agent_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.agent_filter
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.agent_menu_scroll.set_offset(point(px(0.), px(0.)));
        self.agent_highlight = 0;
    }

    /// Agent 下拉的键盘操作：上下移动高亮、回车选择、Esc 收起。
    pub(super) fn on_agent_menu_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        if !self.agent_menu_open {
            return false;
        }
        match key {
            "escape" => {
                self.close_agent_menu(cx);
                true
            }
            "up" | "down" => {
                let query = self.agent_filter.read(cx).value().to_string();
                let agents: Vec<AgentSummary> = self
                    .agents
                    .iter()
                    .filter(|agent| agent.installed)
                    .cloned()
                    .collect();
                let len = filter_agents(&agents, &query).len();
                if len == 0 {
                    return false;
                }
                let current = self.agent_highlight.min(len - 1);
                let next = if key == "up" {
                    if current == 0 {
                        len - 1
                    } else {
                        current - 1
                    }
                } else if current + 1 >= len {
                    0
                } else {
                    current + 1
                };
                self.agent_highlight = next;
                self.agent_menu_scroll.scroll_to_item(next);
                cx.notify();
                true
            }
            "enter" => {
                let query = self.agent_filter.read(cx).value().to_string();
                let agents: Vec<AgentSummary> = self
                    .agents
                    .iter()
                    .filter(|agent| agent.installed)
                    .cloned()
                    .collect();
                let filtered = filter_agents(&agents, &query);
                let Some(agent) =
                    filtered.get(self.agent_highlight.min(filtered.len().saturating_sub(1)))
                else {
                    return false;
                };
                let id = agent.id.clone();
                self.choose_composer_agent(id, cx);
                self.close_agent_menu(cx);
                true
            }
            _ => false,
        }
    }
}
