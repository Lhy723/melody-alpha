//! 独立 Side Chat（侧聊）悬浮窗口（对齐 Kettu `side-window.tsx` + `side-window.css`）。
//!
//! 覆盖在工作台主区右下角，绝不挤压主会话布局；运行在完全隔离的临时 ACP 会话里，
//! 支持流式回答、只读步骤摘要、引用片段、FIFO 排队、回答 Agent 切换、独立停止与历史持久化。

use std::collections::HashMap;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    box_shadow,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState},
    v_flex, ActiveTheme as _, Icon, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::side_chat::{SideChatEntry, SideChatQueuedItem, SideChatStatus};

use super::{probe, WorkbenchDrag, WorkbenchView};
use crate::theme_bridge::{CAPTION_FONT_SIZE, SMALL_FONT_SIZE, WEIGHT_MEDIUM, WEIGHT_SEMIBOLD};

/// 工作台持有的 Side Chat UI 状态。
pub(super) struct SideChatUiState {
    /// 浮窗是否打开。
    pub open: bool,
    /// 顶栏「侧聊」历史下拉菜单是否打开（仅在当前会话已有历史记录时使用）。
    pub history_menu_open: bool,
    /// 从历史菜单选中的条目 id（用于在浮窗中高亮定位）。
    pub focused_entry_id: Option<String>,
    /// 浮窗相对右下角锚点的偏移（`(dx, dy)`，向左/向上拖动为正，钳制在视口内）。
    pub offset: (f32, f32),
    /// 进行中的拖拽起点：`(mouse_x, mouse_y, start_dx, start_dy)`。
    pub drag_origin: Option<(f32, f32, f32, f32)>,
    /// 各会话已加载的持久化侧聊记录。
    pub entries: HashMap<String, Vec<SideChatEntry>>,
    /// 各会话已选定的侧聊回答 Agent id。
    pub answer_agents: HashMap<String, String>,
    /// 各会话当前的内存排队列表。
    pub queues: HashMap<String, Vec<SideChatQueuedItem>>,
    /// 待随下一条侧聊提问携带的引用片段。
    pub pending_quote: Option<String>,
    /// 侧聊输入框。
    pub draft: Entity<InputState>,
    /// 已经向引擎请求过加载的会话。
    pub loaded: std::collections::HashSet<String>,
}

impl SideChatUiState {
    /// 构造默认 Side Chat 浮窗状态。
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        let draft =
            cx.new(|cx| InputState::new(window, cx).placeholder("问一个不打断主会话的问题…"));
        Self {
            open: false,
            history_menu_open: false,
            focused_entry_id: None,
            offset: (0.0, 0.0),
            drag_origin: None,
            entries: HashMap::new(),
            answer_agents: HashMap::new(),
            queues: HashMap::new(),
            pending_quote: None,
            draft,
            loaded: std::collections::HashSet::new(),
        }
    }

    /// 某会话当前是否有正在回答的侧聊回合。
    pub fn is_answering(&self, session_id: &str) -> bool {
        self.entries.get(session_id).is_some_and(|list| {
            list.iter()
                .any(|entry| entry.status == SideChatStatus::Answering)
        })
    }
}

fn status_meta(status: SideChatStatus, is_dark: bool) -> (&'static str, Hsla) {
    match status {
        SideChatStatus::Answering => (
            "回答中",
            if is_dark {
                rgb(0x5ea2ff).into()
            } else {
                rgb(0x2563eb).into()
            },
        ),
        SideChatStatus::Answered => (
            "已完成",
            if is_dark {
                rgb(0x4ade80).into()
            } else {
                rgb(0x16a34a).into()
            },
        ),
        SideChatStatus::Failed => (
            "失败",
            if is_dark {
                rgb(0xf87171).into()
            } else {
                rgb(0xdc2626).into()
            },
        ),
        SideChatStatus::Stopped => (
            "已停止",
            if is_dark {
                rgb(0xa1a1aa).into()
            } else {
                rgb(0x71717a).into()
            },
        ),
    }
}

impl WorkbenchView {
    /// 点击顶栏「侧聊」按钮（对齐 Kettu `side-header-menu.tsx`）：
    /// 当前会话无历史记录时直接打开浮窗；已有历史时弹出历史切换菜单。
    pub(super) fn toggle_side_chat(&mut self, cx: &mut Context<Self>) {
        let has_history = self
            .active_session
            .as_deref()
            .and_then(|sid| self.side_chat_ui.entries.get(sid))
            .is_some_and(|list| !list.is_empty());
        if has_history {
            self.side_chat_ui.history_menu_open = !self.side_chat_ui.history_menu_open;
            if let Some(sid) = self.active_session.clone() {
                self.ensure_side_chat_loaded(&sid);
            }
            cx.notify();
            return;
        }
        self.side_chat_ui.history_menu_open = false;
        self.side_chat_ui.open = !self.side_chat_ui.open;
        if self.side_chat_ui.open {
            if let Some(sid) = self.active_session.clone() {
                self.ensure_side_chat_loaded(&sid);
            }
        }
        cx.notify();
    }

    /// 开始拖拽 Side Chat 浮窗顶栏。
    pub(super) fn begin_side_chat_drag(&mut self, event: &MouseDownEvent) {
        self.side_chat_ui.drag_origin = Some((
            event.position.x.as_f32(),
            event.position.y.as_f32(),
            self.side_chat_ui.offset.0,
            self.side_chat_ui.offset.1,
        ));
    }

    /// 更新 Side Chat 浮窗拖拽偏移（钳制在窗口可见区域内）。
    pub(super) fn apply_side_chat_drag(
        &mut self,
        event: &DragMoveEvent<WorkbenchDrag>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some((sx, sy, ox, oy)) = self.side_chat_ui.drag_origin else {
            return;
        };
        let dx = sx - event.event.position.x.as_f32();
        let dy = sy - event.event.position.y.as_f32();
        let vp = window.viewport_size();
        let max_right = (vp.width.as_f32() - 412.0).max(0.0);
        let max_bottom = (vp.height.as_f32() - 320.0).max(0.0);
        let next_x = (ox + dx).clamp(0.0, max_right);
        let next_y = (oy + dy).clamp(0.0, max_bottom);
        if (next_x - self.side_chat_ui.offset.0).abs() < 0.5
            && (next_y - self.side_chat_ui.offset.1).abs() < 0.5
        {
            return;
        }
        self.side_chat_ui.offset = (next_x, next_y);
        cx.notify();
    }

    /// 渲染顶栏「侧聊」历史切换下拉浮层（对齐 Kettu `SideHeaderMenuBody`）。
    pub(super) fn render_side_chat_history_menu(
        &self,
        weak: &WeakEntity<Self>,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let border = theme.border;
        let bg = if is_dark {
            theme.popover
        } else {
            theme.background
        };
        let hover_bg = if is_dark {
            gpui::white().alpha(0.07)
        } else {
            gpui::black().alpha(0.045)
        };
        let sid = self.active_session.clone();
        let entries = sid
            .as_deref()
            .and_then(|s| self.side_chat_ui.entries.get(s))
            .cloned()
            .unwrap_or_default();
        let weak_open = weak.clone();
        let weak_clear = weak.clone();
        let clear_sid = sid.clone();

        let mut list = v_flex()
            .w_full()
            .gap(px(2.))
            .child(
                h_flex()
                    .id("wb-side-chat-menu-open")
                    .w_full()
                    .h(px(30.))
                    .px(px(8.))
                    .gap(px(8.))
                    .items_center()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(move |_, _, cx| {
                        let _ = weak_open.update(cx, |view, cx| {
                            view.side_chat_ui.history_menu_open = false;
                            view.side_chat_ui.focused_entry_id = None;
                            view.side_chat_ui.open = true;
                            cx.notify();
                        });
                    })
                    .child(
                        Icon::new(IconName::Plus)
                            .with_size(px(13.))
                            .text_color(muted),
                    )
                    .child(
                        div()
                            .text_size(px(SMALL_FONT_SIZE))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                            .text_color(fg)
                            .child("打开侧聊 / 新提问"),
                    ),
            )
            .child(div().w_full().h(px(1.)).my(px(3.)).bg(border.alpha(0.45)));

        for (idx, entry) in entries.iter().rev().take(8).enumerate() {
            let (_, st_color) = status_meta(entry.status, is_dark);
            let entry_id = entry.id.clone();
            let weak_item = weak.clone();
            list = list.child(
                h_flex()
                    .id(("wb-side-chat-menu-item", idx))
                    .w_full()
                    .h(px(30.))
                    .px(px(8.))
                    .gap(px(7.))
                    .items_center()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(move |_, _, cx| {
                        let eid = entry_id.clone();
                        let _ = weak_item.update(cx, |view, cx| {
                            view.side_chat_ui.history_menu_open = false;
                            view.side_chat_ui.focused_entry_id = Some(eid);
                            view.side_chat_ui.open = true;
                            cx.notify();
                        });
                    })
                    .child(div().size(px(6.)).rounded(px(999.)).bg(st_color))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(SMALL_FONT_SIZE))
                            .text_color(fg)
                            .child(entry.question.clone()),
                    ),
            );
        }

        if let Some(csid) = clear_sid {
            list = list
                .child(div().w_full().h(px(1.)).my(px(3.)).bg(border.alpha(0.45)))
                .child(
                    h_flex()
                        .id("wb-side-chat-menu-clear")
                        .w_full()
                        .h(px(28.))
                        .px(px(8.))
                        .gap(px(8.))
                        .items_center()
                        .rounded(px(7.))
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(move |_, _, cx| {
                            let s = csid.clone();
                            let _ = weak_clear.update(cx, |view, cx| {
                                if let Some(engine) = view.engine.borrow().as_ref() {
                                    engine.send(melody_engine::EngineCmd::ClearSideChat {
                                        session_id: s.clone(),
                                    });
                                }
                                view.side_chat_ui.entries.remove(&s);
                                view.side_chat_ui.queues.remove(&s);
                                view.side_chat_ui.history_menu_open = false;
                                view.side_chat_ui.focused_entry_id = None;
                                cx.notify();
                            });
                        })
                        .child(
                            Icon::new(IconName::Trash)
                                .with_size(px(13.))
                                .text_color(theme.danger),
                        )
                        .child(
                            div()
                                .text_size(px(SMALL_FONT_SIZE))
                                .text_color(theme.danger)
                                .child("清空侧聊历史"),
                        ),
                );
        }

        probe(
            v_flex()
                .id("wb-side-chat-menu")
                .absolute()
                .top(px(8.))
                .right(px(16.))
                .w(px(260.))
                .p(px(6.))
                .rounded(px(12.))
                .bg(bg)
                .border_1()
                .border_color(border.alpha(0.65))
                .shadow(vec![
                    box_shadow(
                        px(0.),
                        px(10.),
                        px(28.),
                        px(0.),
                        gpui::black().alpha(if is_dark { 0.42 } else { 0.14 }),
                    ),
                    box_shadow(
                        px(0.),
                        px(2.),
                        px(6.),
                        px(0.),
                        gpui::black().alpha(if is_dark { 0.24 } else { 0.06 }),
                    ),
                ])
                .child(list),
            "wb-side-chat-menu",
        )
        .into_any_element()
    }

    /// 确保已向引擎请求加载指定会话的 Side Chat 记录。
    pub(super) fn ensure_side_chat_loaded(&mut self, session_id: &str) {
        if !self.side_chat_ui.loaded.insert(session_id.to_string()) {
            return;
        }
        if let Some(engine) = self.engine.borrow().as_ref() {
            engine.send(melody_engine::EngineCmd::LoadSideChat {
                session_id: session_id.to_string(),
            });
        }
    }

    /// 解析当前会话侧聊应使用的 Agent id（优先侧聊覆盖，其次主会话 / Composer 当前 Agent）。
    fn resolve_side_chat_agent(&self, session_id: &str, cx: &App) -> String {
        if let Some(picked) = self.side_chat_ui.answer_agents.get(session_id) {
            if !picked.trim().is_empty() {
                return picked.clone();
            }
        }
        if let Some(session) = self.session_by_id(session_id) {
            if !session.agent_id.trim().is_empty() && session.agent_id != "workbench" {
                return session.agent_id.clone();
            }
        }
        self.composer_agent_id(cx)
    }

    /// 循环切换当前会话的侧聊回答 Agent。
    fn cycle_side_chat_agent(&mut self, cx: &mut Context<Self>) {
        let Some(session_id) = self.active_session.clone() else {
            return;
        };
        let enabled: Vec<String> = self
            .agents
            .iter()
            .filter(|a| !self.agents_settings.disabled.contains(&a.id))
            .map(|a| a.id.clone())
            .collect();
        if enabled.is_empty() {
            return;
        }
        let current = self.resolve_side_chat_agent(&session_id, cx);
        let next_idx = enabled
            .iter()
            .position(|id| id == &current)
            .map(|idx| (idx + 1) % enabled.len())
            .unwrap_or(0);
        let next_agent = enabled[next_idx].clone();
        self.side_chat_ui
            .answer_agents
            .insert(session_id.clone(), next_agent.clone());
        if let Some(engine) = self.engine.borrow().as_ref() {
            engine.send(melody_engine::EngineCmd::SetSideChatAgent {
                session_id,
                agent_id: Some(next_agent),
            });
        }
        cx.notify();
    }

    /// 发送一条独立 Side Chat 提问（回答进行中时引擎自动入队）。
    pub(super) fn submit_side_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session_id) = self.active_session.clone() else {
            return;
        };
        let question = self.side_chat_ui.draft.read(cx).value().to_string();
        let trimmed = question.trim();
        let quote = self.side_chat_ui.pending_quote.take();
        if trimmed.is_empty() && quote.is_none() {
            return;
        }
        let workspace = self
            .workspace_cwd()
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        let agent_id = self.resolve_side_chat_agent(&session_id, cx);
        if let Some(engine) = self.engine.borrow().as_ref() {
            engine.send(melody_engine::EngineCmd::AskSideChat {
                session_id,
                workspace,
                agent_id,
                model: None,
                effort: None,
                question: trimmed.to_string(),
                quote,
            });
            self.side_chat_ui.draft.update(cx, |input, cx| {
                input.set_value("", window, cx);
            });
            cx.notify();
        }
    }

    /// 渲染覆盖在右下角的独立 Side Chat 浮窗（对齐 Kettu `.ks-side-window`）。
    pub(super) fn render_side_chat_window(&self, weak: &WeakEntity<Self>, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let border = theme.border;
        let bg = if is_dark {
            theme.popover
        } else {
            theme.background
        };
        let bubble_bg = if is_dark {
            gpui::white().alpha(0.06)
        } else {
            gpui::black().alpha(0.045)
        };
        let subtle_bg = if is_dark {
            gpui::white().alpha(0.03)
        } else {
            gpui::black().alpha(0.025)
        };

        let session_id = self.active_session.clone();
        let entries = session_id
            .as_deref()
            .and_then(|sid| self.side_chat_ui.entries.get(sid))
            .cloned()
            .unwrap_or_default();
        let queue = session_id
            .as_deref()
            .and_then(|sid| self.side_chat_ui.queues.get(sid))
            .cloned()
            .unwrap_or_default();
        let answering = session_id
            .as_deref()
            .is_some_and(|sid| self.side_chat_ui.is_answering(sid));
        let agent_label = session_id
            .as_deref()
            .map(|sid| self.resolve_side_chat_agent(sid, cx))
            .and_then(|id| {
                self.agents
                    .iter()
                    .find(|a| a.id == id)
                    .map(|a| a.name.clone())
                    .or(Some(id))
            })
            .unwrap_or_else(|| "Agent".to_string());

        let weak_close = weak.clone();
        let weak_clear = weak.clone();
        let weak_agent = weak.clone();
        let clear_sid = session_id.clone();

        let weak_drag = weak.clone();
        let head = h_flex()
            .id("wb-side-chat-head")
            .w_full()
            .h(px(40.))
            .flex_shrink_0()
            .px(px(12.))
            .gap(px(6.))
            .items_center()
            .cursor_grab()
            .border_b_1()
            .border_color(border.alpha(0.45))
            .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
                let _ = weak_drag.update(cx, |view, cx| {
                    if ev.click_count >= 2 {
                        view.side_chat_ui.offset = (0.0, 0.0);
                        view.side_chat_ui.drag_origin = None;
                        cx.notify();
                    } else {
                        view.begin_side_chat_drag(ev);
                    }
                });
            })
            .on_drag(WorkbenchDrag::SideChat, |_, _, _, cx| {
                cx.new(|_| WorkbenchDrag::SideChat)
            })
            .child(
                Icon::new(IconName::MessageCircle)
                    .with_size(px(15.))
                    .text_color(fg.alpha(0.85)),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                    .text_color(fg)
                    .child("侧聊"),
            )
            .child(
                div()
                    .px(px(6.))
                    .h(px(18.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .bg(subtle_bg)
                    .text_size(px(10.5))
                    .text_color(muted)
                    .child("隔离只读"),
            )
            .child(div().flex_1())
            .child(
                Button::new("wb-side-chat-agent")
                    .xsmall()
                    .ghost()
                    .tooltip("点击切换回答 Agent")
                    .label(agent_label)
                    .on_click(move |_, _, cx| {
                        let _ = weak_agent.update(cx, |view, cx| view.cycle_side_chat_agent(cx));
                    }),
            )
            .when(!entries.is_empty(), |el| {
                el.child(
                    Button::new("wb-side-chat-clear")
                        .xsmall()
                        .ghost()
                        .tooltip("清空侧聊历史")
                        .icon(Icon::new(IconName::Trash).with_size(px(13.)))
                        .on_click(move |_, _, cx| {
                            if let Some(sid) = clear_sid.clone() {
                                let _ = weak_clear.update(cx, |view, cx| {
                                    if let Some(engine) = view.engine.borrow().as_ref() {
                                        engine.send(melody_engine::EngineCmd::ClearSideChat {
                                            session_id: sid.clone(),
                                        });
                                    }
                                    view.side_chat_ui.entries.remove(&sid);
                                    view.side_chat_ui.queues.remove(&sid);
                                    cx.notify();
                                });
                            }
                        }),
                )
            })
            .child(
                Button::new("wb-side-chat-close")
                    .xsmall()
                    .ghost()
                    .tooltip("关闭侧聊")
                    .icon(Icon::new(IconName::X).with_size(px(14.)))
                    .on_click(move |_, _, cx| {
                        let _ = weak_close.update(cx, |view, cx| {
                            view.side_chat_ui.open = false;
                            cx.notify();
                        });
                    }),
            );

        let mut thread = v_flex()
            .id("wb-side-chat-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(12.))
            .py(px(10.))
            .gap(px(10.));

        if entries.is_empty() {
            thread = thread.child(
                v_flex()
                    .w_full()
                    .py(px(28.))
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Icon::new(IconName::MessageCircle)
                            .with_size(px(20.))
                            .text_color(muted.alpha(0.55)),
                    )
                    .child(
                        div()
                            .text_size(px(SMALL_FONT_SIZE))
                            .text_color(muted)
                            .child("在会话旁边快速提问，不打断主线程"),
                    )
                    .child(
                        div()
                            .text_size(px(CAPTION_FONT_SIZE))
                            .text_color(muted.alpha(0.75))
                            .child("自动附带主会话只读上下文，不注入 MCP / 写入工具"),
                    ),
            );
        } else {
            for (idx, entry) in entries.iter().enumerate() {
                let (st_label, st_color) = status_meta(entry.status, is_dark);
                let mut item = v_flex()
                    .id(("wb-side-chat-entry", idx))
                    .w_full()
                    .gap(px(6.));

                // 用户提问气泡（靠右）。
                let mut q_box = v_flex()
                    .max_w(relative(0.88))
                    .px(px(10.))
                    .py(px(7.))
                    .gap(px(4.))
                    .rounded(px(12.))
                    .bg(bubble_bg);
                if let Some(quote) = entry.quote.as_deref().filter(|s| !s.trim().is_empty()) {
                    q_box = q_box.child(
                        div()
                            .pl(px(7.))
                            .border_l_2()
                            .border_color(border)
                            .text_size(px(CAPTION_FONT_SIZE))
                            .text_color(muted)
                            .child(quote.to_string()),
                    );
                }
                q_box = q_box.child(
                    div()
                        .text_size(px(SMALL_FONT_SIZE))
                        .text_color(fg)
                        .child(entry.question.clone()),
                );
                item = item.child(h_flex().w_full().justify_end().child(q_box));

                // 回答卡。
                let is_focused = self
                    .side_chat_ui
                    .focused_entry_id
                    .as_deref()
                    .is_some_and(|fid| fid == entry.id);
                let mut a_box = v_flex()
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .gap(px(4.))
                    .rounded(px(10.))
                    .bg(if is_focused {
                        theme.primary.alpha(if is_dark { 0.14 } else { 0.08 })
                    } else {
                        subtle_bg
                    })
                    .border_1()
                    .border_color(if is_focused {
                        theme.primary.alpha(0.55)
                    } else {
                        border.alpha(0.32)
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(px(6.))
                            .child(div().size(px(6.)).rounded(px(999.)).bg(st_color))
                            .child(
                                div()
                                    .text_size(px(CAPTION_FONT_SIZE))
                                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                                    .text_color(st_color)
                                    .child(st_label),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(muted.alpha(0.8))
                                    .child(entry.agent_id.clone()),
                            )
                            .when_some(
                                entry.saw.as_ref().and_then(|s| s.copy.as_ref()),
                                |el, copy| {
                                    el.child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(muted.alpha(0.65))
                                            .child(format!("· 参考 {} 条", copy.turns)),
                                    )
                                },
                            ),
                    );
                if !entry.steps.is_empty() {
                    let steps_text = entry
                        .steps
                        .iter()
                        .map(|s| format!("• {}", s.title))
                        .collect::<Vec<_>>()
                        .join("\n");
                    a_box =
                        a_box.child(div().text_size(px(11.)).text_color(muted).child(steps_text));
                }
                if !entry.answer.is_empty() {
                    a_box = a_box.child(
                        div()
                            .text_size(px(SMALL_FONT_SIZE))
                            .line_height(px(19.))
                            .text_color(fg.alpha(0.92))
                            .child(entry.answer.clone()),
                    );
                }
                if let Some(err) = entry.error.as_deref() {
                    a_box = a_box.child(
                        div()
                            .text_size(px(CAPTION_FONT_SIZE))
                            .text_color(theme.danger)
                            .child(err.to_string()),
                    );
                }
                item = item.child(a_box);
                thread = thread.child(item);
            }
        }

        // 队列条。
        let queue_bar = if !queue.is_empty() {
            let mut bar = v_flex()
                .w_full()
                .flex_shrink_0()
                .px(px(10.))
                .py(px(6.))
                .gap(px(4.))
                .border_t_1()
                .border_color(border.alpha(0.35))
                .bg(subtle_bg);
            for (qi, item) in queue.iter().enumerate() {
                let sid_rm = session_id.clone();
                let item_id = item.id.clone();
                let weak_rm = weak.clone();
                bar = bar.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(CAPTION_FONT_SIZE))
                                .text_color(muted)
                                .child(format!("排队 #{}: {}", qi + 1, item.question)),
                        )
                        .child(
                            Button::new(("wb-side-chat-qrm", qi))
                                .xsmall()
                                .ghost()
                                .icon(Icon::new(IconName::X).with_size(px(11.)))
                                .on_click(move |_, _, cx| {
                                    if let Some(sid) = sid_rm.clone() {
                                        let id_rm = item_id.clone();
                                        let _ = weak_rm.update(cx, |view, _| {
                                            if let Some(engine) = view.engine.borrow().as_ref() {
                                                engine.send(
                                                    melody_engine::EngineCmd::RemoveSideChatQueueItem {
                                                        session_id: sid,
                                                        item_id: id_rm,
                                                    },
                                                );
                                            }
                                        });
                                    }
                                }),
                        ),
                );
            }
            Some(bar)
        } else {
            None
        };

        let weak_send = weak.clone();
        let weak_stop = weak.clone();
        let stop_sid = session_id.clone();
        let composer = h_flex()
            .w_full()
            .flex_shrink_0()
            .px(px(10.))
            .py(px(8.))
            .gap(px(6.))
            .items_center()
            .border_t_1()
            .border_color(border.alpha(0.45))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.side_chat_ui.draft)),
            )
            .when(answering, |el| {
                el.child(
                    Button::new("wb-side-chat-stop")
                        .small()
                        .ghost()
                        .tooltip("停止当前侧聊（不影响主会话）")
                        .icon(Icon::new(IconName::Square).with_size(px(13.)))
                        .on_click(move |_, _, cx| {
                            if let Some(sid) = stop_sid.clone() {
                                let _ = weak_stop.update(cx, |view, _| {
                                    if let Some(engine) = view.engine.borrow().as_ref() {
                                        engine.send(melody_engine::EngineCmd::StopSideChat {
                                            session_id: sid,
                                        });
                                    }
                                });
                            }
                        }),
                )
            })
            .child(
                Button::new("wb-side-chat-send")
                    .small()
                    .ghost()
                    .tooltip(if answering {
                        "加入侧聊队列"
                    } else {
                        "发送侧聊问题"
                    })
                    .icon(Icon::new(IconName::ArrowUp).with_size(px(14.)))
                    .on_click(move |_, window, cx| {
                        let _ = weak_send.update(cx, |view, cx| {
                            view.submit_side_chat(window, cx);
                        });
                    }),
            );

        let (off_x, off_y) = self.side_chat_ui.offset;
        probe(
            v_flex()
                .id("wb-side-chat-window")
                .absolute()
                .right(px(16. + off_x))
                .bottom(px(16. + off_y))
                .w(px(380.))
                .max_h(px(480.))
                .min_h(px(260.))
                .rounded(px(16.))
                .bg(bg)
                .border_1()
                .border_color(border.alpha(0.75))
                .shadow(vec![
                    box_shadow(
                        px(0.),
                        px(16.),
                        px(40.),
                        px(0.),
                        gpui::black().alpha(if is_dark { 0.45 } else { 0.16 }),
                    ),
                    box_shadow(
                        px(0.),
                        px(4.),
                        px(12.),
                        px(0.),
                        gpui::black().alpha(if is_dark { 0.3 } else { 0.08 }),
                    ),
                ])
                .overflow_hidden()
                .child(head)
                .child(thread)
                .children(queue_bar)
                .child(composer),
            "wb-side-chat-window",
        )
        .into_any_element()
    }
}
