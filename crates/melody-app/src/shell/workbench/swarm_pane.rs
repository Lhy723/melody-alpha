//! Swarm 协作消息板右栏面板（对齐 Kettu `swarm-pane.tsx` + `swarm.css`）。
//!
//! - 顶部概览卡：标题、来源（磁盘只读 / 本地消息板）、整体状态与进度计数；
//! - 成员车道（Lanes）：可折叠，Coordinator 固定蓝，Worker 按顺序循环紫 / 绿 / 青 / 粉，
//!   点击已登记 `session_id` 的成员可直接跳到对应子会话；
//! - 共享消息板（Board）：可折叠，支持频道筛选、按 `seq` 升序展示语义徽章、
//!   `@mention` 与 `#seq` 引用标签，并可在底部以 `coordinator` 身份直接发帖。

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState},
    text::TextView,
    v_flex, ActiveTheme as _, Icon, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::swarm::{
    member_color_key, SwarmMemberColorKey, SwarmMemberRole, SwarmMemberState, SwarmPostKind,
    SwarmSnapshot, SwarmSource, SwarmStatus, DEFAULT_SWARM_CHANNEL,
};

use super::{probe, WorkbenchView};
use crate::theme_bridge::{CAPTION_FONT_SIZE, SMALL_FONT_SIZE, WEIGHT_MEDIUM, WEIGHT_SEMIBOLD};

/// 工作台持有的 Swarm 视图状态。
pub(super) struct SwarmUiState {
    /// 各会话最新的完整快照。
    pub snapshots: std::collections::HashMap<String, SwarmSnapshot>,
    /// 成员车道区是否展开。
    pub lanes_open: bool,
    /// 共享消息板区是否展开。
    pub board_open: bool,
    /// 当前筛选频道（`None` = 全部频道）。
    pub active_channel: Option<String>,
    /// 点击 `#seq` 引用徽章后高亮的帖子序号。
    pub highlighted_seq: Option<i64>,
    /// 点击 `@mention` 徽章后高亮的成员名称（小写）。
    pub highlighted_member: Option<String>,
    /// 发帖输入框。
    pub draft: Entity<InputState>,
}

impl SwarmUiState {
    /// 构造默认 Swarm 面板状态。
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        let draft = cx.new(|cx| {
            InputState::new(window, cx).placeholder("以 coordinator 发帖，支持 @成员 #序号 [done]")
        });
        Self {
            snapshots: std::collections::HashMap::new(),
            lanes_open: true,
            board_open: true,
            active_channel: None,
            highlighted_seq: None,
            highlighted_member: None,
            draft,
        }
    }
}

fn color_for_key(key: SwarmMemberColorKey, is_dark: bool) -> Hsla {
    match (key, is_dark) {
        (SwarmMemberColorKey::Blue, true) => rgb(0x5ea2ff).into(),
        (SwarmMemberColorKey::Blue, false) => rgb(0x2563eb).into(),
        (SwarmMemberColorKey::Purple, true) => rgb(0xb794ff).into(),
        (SwarmMemberColorKey::Purple, false) => rgb(0x7c3aed).into(),
        (SwarmMemberColorKey::Green, true) => rgb(0x4ade80).into(),
        (SwarmMemberColorKey::Green, false) => rgb(0x16a34a).into(),
        (SwarmMemberColorKey::Cyan, true) => rgb(0x38bdf8).into(),
        (SwarmMemberColorKey::Cyan, false) => rgb(0x0284c7).into(),
        (SwarmMemberColorKey::Pink, true) => rgb(0xf472b6).into(),
        (SwarmMemberColorKey::Pink, false) => rgb(0xdb2777).into(),
    }
}

fn status_badge_label(status: SwarmStatus) -> &'static str {
    match status {
        SwarmStatus::Active => "运行中",
        SwarmStatus::Idle => "空闲",
        SwarmStatus::Done => "已完成",
    }
}

fn source_label(source: SwarmSource) -> &'static str {
    match source {
        SwarmSource::Disk => "磁盘只读",
        SwarmSource::AcpFallback => "ACP 回退",
        SwarmSource::Local => "本地消息板",
    }
}

fn member_state_label(state: SwarmMemberState) -> &'static str {
    match state {
        SwarmMemberState::Working => "运行中",
        SwarmMemberState::Waiting => "等待中",
        SwarmMemberState::Stopped => "已停止",
        SwarmMemberState::Killed => "已移除",
    }
}

fn post_kind_meta(kind: SwarmPostKind, is_dark: bool) -> Option<(&'static str, Hsla)> {
    match kind {
        SwarmPostKind::Brief => Some((
            "brief",
            if is_dark {
                rgb(0x5ea2ff).into()
            } else {
                rgb(0x2563eb).into()
            },
        )),
        SwarmPostKind::Done => Some((
            "done",
            if is_dark {
                rgb(0x4ade80).into()
            } else {
                rgb(0x16a34a).into()
            },
        )),
        SwarmPostKind::Stall => Some((
            "stall",
            if is_dark {
                rgb(0xfbbf24).into()
            } else {
                rgb(0xd97706).into()
            },
        )),
        SwarmPostKind::Normal => None,
    }
}

impl WorkbenchView {
    /// 获取当前活跃会话的 Swarm 快照。
    pub(super) fn active_swarm_snapshot(&self) -> Option<&SwarmSnapshot> {
        let sid = self.active_session.as_deref()?;
        self.swarm_ui.snapshots.get(sid)
    }

    /// 触发引擎加载指定会话的 Swarm 快照。
    pub(super) fn request_swarm_load(&self, session_id: &str) {
        if self.engine.borrow().is_none() {
            return;
        }
        let title = self
            .session_by_id(session_id)
            .map(|s| s.title.clone())
            .unwrap_or_default();
        let external = self
            .session_by_id(session_id)
            .and_then(|s| s.external_path.clone());
        if let Some(engine) = self.engine.borrow().as_ref() {
            engine.send(melody_engine::EngineCmd::LoadSwarm {
                session_id: session_id.to_string(),
                external_session_id: external,
                title,
            });
        }
    }

    /// 以 `coordinator` 身份向当前会话的 Swarm 消息板发帖。
    pub(super) fn submit_swarm_post(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session_id) = self.active_session.clone() else {
            return;
        };
        let text = self.swarm_ui.draft.read(cx).value().to_string();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        let channel = self
            .swarm_ui
            .active_channel
            .clone()
            .unwrap_or_else(|| DEFAULT_SWARM_CHANNEL.to_string());
        if let Some(engine) = self.engine.borrow().as_ref() {
            engine.send(melody_engine::EngineCmd::PostSwarmMessage {
                session_id,
                agent: "coordinator".to_string(),
                text: trimmed.to_string(),
                channel,
                kind: None,
            });
            self.swarm_ui.draft.update(cx, |input, cx| {
                input.set_value("", window, cx);
            });
            cx.notify();
        }
    }

    /// 渲染右栏「Swarm」协作消息板分页。
    pub(in crate::shell::workbench) fn render_swarm_tab(
        &self,
        weak: &WeakEntity<Self>,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let border = theme.border;
        let surface = if is_dark {
            gpui::white().alpha(0.03)
        } else {
            gpui::black().alpha(0.025)
        };
        let hover_bg = if is_dark {
            gpui::white().alpha(0.06)
        } else {
            gpui::black().alpha(0.04)
        };

        let Some(snap) = self.active_swarm_snapshot().cloned() else {
            return v_flex()
                .id("wb-swarm-empty")
                .size_full()
                .items_center()
                .justify_center()
                .px(px(20.))
                .gap(px(10.))
                .child(
                    Icon::new(IconName::Network)
                        .with_size(px(22.))
                        .text_color(muted.alpha(0.65)),
                )
                .child(
                    div()
                        .text_size(px(SMALL_FONT_SIZE))
                        .text_color(muted)
                        .child("当前会话暂无 Swarm 协作或子代理委派"),
                )
                .child(self.render_swarm_composer(weak, border, is_dark))
                .into_any_element();
        };

        // 成员配色映射（Coordinator 固定蓝色，Worker 按加入顺序循环）。
        let mut color_map = std::collections::HashMap::new();
        let mut worker_idx = 0usize;
        for m in &snap.members {
            let key = member_color_key(m.role, worker_idx);
            if m.role != SwarmMemberRole::Coordinator {
                worker_idx += 1;
            }
            color_map.insert(m.name.clone(), color_for_key(key, is_dark));
        }

        let status_color = match snap.status {
            SwarmStatus::Active => {
                if is_dark {
                    rgb(0x5ea2ff).into()
                } else {
                    rgb(0x2563eb).into()
                }
            }
            SwarmStatus::Done => {
                if is_dark {
                    rgb(0x4ade80).into()
                } else {
                    rgb(0x16a34a).into()
                }
            }
            SwarmStatus::Idle => muted,
        };

        let header = v_flex()
            .w_full()
            .p(px(10.))
            .gap(px(4.))
            .rounded(px(10.))
            .bg(surface)
            .border_1()
            .border_color(border.alpha(0.45))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                            .text_color(fg)
                            .child(snap.title.clone()),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(5.))
                            .px(px(7.))
                            .h(px(20.))
                            .rounded(px(999.))
                            .bg(status_color.alpha(0.14))
                            .child(div().size(px(6.)).rounded(px(999.)).bg(status_color))
                            .child(
                                div()
                                    .text_size(px(CAPTION_FONT_SIZE))
                                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                                    .text_color(status_color)
                                    .child(status_badge_label(snap.status)),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(CAPTION_FONT_SIZE))
                    .text_color(muted)
                    .child(source_label(snap.source))
                    .child("·")
                    .child(format!(
                        "{} 成员",
                        snap.members
                            .iter()
                            .filter(|m| m.state != SwarmMemberState::Killed)
                            .count()
                    ))
                    .child("·")
                    .child(format!("{} 条帖子", snap.posts.len()))
                    .when(snap.overview.total_count > 0, |el| {
                        el.child("·").child(format!(
                            "进度 {}/{}",
                            snap.overview.done_count, snap.overview.total_count
                        ))
                    }),
            )
            .when_some(snap.overview.goal.clone(), |el, goal| {
                el.child(
                    div()
                        .pt(px(2.))
                        .text_size(px(CAPTION_FONT_SIZE))
                        .text_color(muted)
                        .child(goal),
                )
            });

        // 成员车道折叠栏。
        let lanes_open = self.swarm_ui.lanes_open;
        let weak_lanes = weak.clone();
        let lanes_toggle = h_flex()
            .id("wb-swarm-lanes-toggle")
            .w_full()
            .h(px(28.))
            .px(px(8.))
            .gap(px(6.))
            .items_center()
            .rounded(px(7.))
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_click(move |_, _, cx| {
                let _ = weak_lanes.update(cx, |view, cx| {
                    view.swarm_ui.lanes_open = !view.swarm_ui.lanes_open;
                    cx.notify();
                });
            })
            .child(
                Icon::new(if lanes_open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .with_size(px(13.))
                .text_color(muted),
            )
            .child(
                div()
                    .text_size(px(SMALL_FONT_SIZE))
                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                    .text_color(fg)
                    .child("成员车道"),
            )
            .child(
                div()
                    .text_size(px(CAPTION_FONT_SIZE))
                    .text_color(muted)
                    .child(format!("{}", snap.members.len())),
            );

        let mut lanes_section = v_flex().w_full().gap(px(4.)).child(lanes_toggle);
        if lanes_open {
            for (idx, member) in snap.members.iter().enumerate() {
                let dot = color_map.get(&member.name).copied().unwrap_or(muted);
                let target_session = member.session_id.clone();
                let weak_jump = weak.clone();
                let state_fg = if member.state == SwarmMemberState::Working {
                    dot
                } else if member.state == SwarmMemberState::Killed {
                    muted.alpha(0.5)
                } else {
                    muted
                };
                let is_highlighted_member = self
                    .swarm_ui
                    .highlighted_member
                    .as_deref()
                    .is_some_and(|h| h.eq_ignore_ascii_case(&member.name));
                let mut row = h_flex()
                    .id(("wb-swarm-member", idx))
                    .w_full()
                    .px(px(8.))
                    .py(px(6.))
                    .gap(px(8.))
                    .items_start()
                    .rounded(px(8.))
                    .bg(if is_highlighted_member {
                        dot.alpha(if is_dark { 0.16 } else { 0.10 })
                    } else {
                        surface
                    })
                    .when(is_highlighted_member, |el| {
                        el.border_1().border_color(dot.alpha(0.55))
                    })
                    .when(target_session.is_some(), |el| {
                        el.cursor_pointer().hover(move |s| s.bg(hover_bg)).on_click(
                            move |_, _, cx| {
                                if let Some(sid) = target_session.clone() {
                                    let _ = weak_jump.update(cx, |view, cx| {
                                        let ws_id = view
                                            .session_by_id(&sid)
                                            .map(|s| s.workspace_id.clone())
                                            .or_else(|| view.active_workspace.clone());
                                        if let Some(ws_id) = ws_id {
                                            view.select_session(&ws_id, &sid, cx);
                                        }
                                    });
                                }
                            },
                        )
                    })
                    .child(div().mt(px(5.)).size(px(7.)).rounded(px(999.)).bg(dot))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(SMALL_FONT_SIZE))
                                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                                            .text_color(fg)
                                            .child(member.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(CAPTION_FONT_SIZE))
                                            .text_color(state_fg)
                                            .child(member_state_label(member.state)),
                                    ),
                            )
                            .when_some(member.summary.clone(), |el, summary| {
                                el.child(
                                    div()
                                        .truncate()
                                        .text_size(px(CAPTION_FONT_SIZE))
                                        .text_color(muted)
                                        .child(summary),
                                )
                            }),
                    );
                if member.workspace_mode != melody_core::swarm::SwarmWorkspaceMode::Inherit {
                    row = row.child(
                        div()
                            .flex_shrink_0()
                            .px(px(5.))
                            .py(px(1.))
                            .rounded(px(5.))
                            .bg(hover_bg)
                            .text_size(px(10.5))
                            .text_color(muted)
                            .child(member.workspace_mode.as_str()),
                    );
                }
                lanes_section = lanes_section.child(row);
            }
        }

        // 共享消息板折叠栏。
        let board_open = self.swarm_ui.board_open;
        let weak_board = weak.clone();
        let board_toggle = h_flex()
            .id("wb-swarm-board-toggle")
            .w_full()
            .h(px(28.))
            .px(px(8.))
            .gap(px(6.))
            .items_center()
            .rounded(px(7.))
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_click(move |_, _, cx| {
                let _ = weak_board.update(cx, |view, cx| {
                    view.swarm_ui.board_open = !view.swarm_ui.board_open;
                    cx.notify();
                });
            })
            .child(
                Icon::new(if board_open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .with_size(px(13.))
                .text_color(muted),
            )
            .child(
                div()
                    .text_size(px(SMALL_FONT_SIZE))
                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                    .text_color(fg)
                    .child("共享消息板"),
            )
            .child(
                div()
                    .text_size(px(CAPTION_FONT_SIZE))
                    .text_color(muted)
                    .child(format!("{}", snap.posts.len())),
            );

        let mut board_section = v_flex().w_full().gap(px(6.)).child(board_toggle);
        if board_open {
            // 频道过滤条。
            if snap.channels.len() > 1 {
                let mut ch_row = h_flex().w_full().gap(px(4.)).flex_wrap();
                let all_active = self.swarm_ui.active_channel.is_none();
                let weak_all = weak.clone();
                ch_row = ch_row.child(
                    div()
                        .id("wb-swarm-ch-all")
                        .px(px(8.))
                        .h(px(22.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .text_size(px(CAPTION_FONT_SIZE))
                        .bg(if all_active {
                            hover_bg
                        } else {
                            transparent_black()
                        })
                        .text_color(if all_active { fg } else { muted })
                        .on_click(move |_, _, cx| {
                            let _ = weak_all.update(cx, |view, cx| {
                                view.swarm_ui.active_channel = None;
                                cx.notify();
                            });
                        })
                        .child("全部"),
                );
                for (i, ch) in snap.channels.iter().enumerate() {
                    let active = self.swarm_ui.active_channel.as_deref() == Some(ch.as_str());
                    let ch_val = ch.clone();
                    let weak_ch = weak.clone();
                    ch_row = ch_row.child(
                        div()
                            .id(("wb-swarm-ch", i))
                            .px(px(8.))
                            .h(px(22.))
                            .rounded(px(6.))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .text_size(px(CAPTION_FONT_SIZE))
                            .bg(if active {
                                hover_bg
                            } else {
                                transparent_black()
                            })
                            .text_color(if active { fg } else { muted })
                            .on_click(move |_, _, cx| {
                                let _ = weak_ch.update(cx, |view, cx| {
                                    view.swarm_ui.active_channel = Some(ch_val.clone());
                                    cx.notify();
                                });
                            })
                            .child(format!("#{ch}")),
                    );
                }
                board_section = board_section.child(ch_row);
            }

            let filtered: Vec<_> = snap
                .posts
                .iter()
                .filter(|p| {
                    self.swarm_ui
                        .active_channel
                        .as_deref()
                        .is_none_or(|ch| p.channel == ch)
                })
                .collect();

            if filtered.is_empty() {
                board_section = board_section.child(
                    div()
                        .py(px(12.))
                        .text_size(px(CAPTION_FONT_SIZE))
                        .text_color(muted)
                        .child("该频道暂无消息"),
                );
            } else {
                for post in filtered {
                    let dot = color_map.get(&post.agent).copied().unwrap_or(muted);
                    let kind_meta = post_kind_meta(post.kind, is_dark);
                    let post_highlighted = self.swarm_ui.highlighted_seq == Some(post.seq);
                    let accent = theme.primary;
                    let mut refs_row = h_flex().w_full().gap(px(5.)).flex_wrap().pt(px(2.));
                    let has_links = !post.mentions.is_empty() || !post.refs.is_empty();
                    for (mi, mention) in post.mentions.iter().enumerate() {
                        let target = mention.clone();
                        let weak_m = weak.clone();
                        let m_color = color_map
                            .iter()
                            .find(|(name, _)| name.eq_ignore_ascii_case(&target))
                            .map(|(_, c)| *c)
                            .unwrap_or(accent);
                        refs_row = refs_row.child(
                            div()
                                .id((
                                    SharedString::from(format!(
                                        "wb-swarm-mention-{}-{mi}",
                                        post.seq
                                    )),
                                    mi,
                                ))
                                .px(px(6.))
                                .h(px(18.))
                                .rounded(px(5.))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .bg(m_color.alpha(0.12))
                                .text_size(px(10.5))
                                .text_color(m_color)
                                .hover(move |s| s.bg(m_color.alpha(0.22)))
                                .on_click(move |_, _, cx| {
                                    let t = target.clone();
                                    let _ = weak_m.update(cx, |view, cx| {
                                        view.swarm_ui.lanes_open = true;
                                        if view
                                            .swarm_ui
                                            .highlighted_member
                                            .as_deref()
                                            .is_some_and(|h| h.eq_ignore_ascii_case(&t))
                                        {
                                            view.swarm_ui.highlighted_member = None;
                                        } else {
                                            view.swarm_ui.highlighted_member = Some(t);
                                        }
                                        cx.notify();
                                    });
                                })
                                .child(format!("@{mention}")),
                        );
                    }
                    for (ri, rseq) in post.refs.iter().enumerate() {
                        let target_seq = *rseq;
                        let weak_r = weak.clone();
                        refs_row = refs_row.child(
                            div()
                                .id((
                                    SharedString::from(format!("wb-swarm-ref-{}-{ri}", post.seq)),
                                    ri,
                                ))
                                .px(px(6.))
                                .h(px(18.))
                                .rounded(px(5.))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .bg(hover_bg)
                                .text_size(px(10.5))
                                .text_color(fg.alpha(0.82))
                                .hover(move |s| s.bg(accent.alpha(0.16)).text_color(accent))
                                .on_click(move |_, _, cx| {
                                    let _ = weak_r.update(cx, |view, cx| {
                                        view.swarm_ui.board_open = true;
                                        view.swarm_ui.active_channel = None;
                                        if view.swarm_ui.highlighted_seq == Some(target_seq) {
                                            view.swarm_ui.highlighted_seq = None;
                                        } else {
                                            view.swarm_ui.highlighted_seq = Some(target_seq);
                                        }
                                        cx.notify();
                                    });
                                })
                                .child(format!("#{rseq}")),
                        );
                    }
                    let card = v_flex()
                        .id(("wb-swarm-post", post.seq as usize))
                        .w_full()
                        .p(px(9.))
                        .gap(px(4.))
                        .rounded(px(9.))
                        .bg(if post_highlighted {
                            accent.alpha(if is_dark { 0.14 } else { 0.08 })
                        } else {
                            surface
                        })
                        .border_1()
                        .border_color(if post_highlighted {
                            accent.alpha(0.6)
                        } else {
                            border.alpha(0.35)
                        })
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .gap(px(6.))
                                .child(div().size(px(6.)).rounded(px(999.)).bg(dot))
                                .child(
                                    div()
                                        .text_size(px(CAPTION_FONT_SIZE))
                                        .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                                        .text_color(fg)
                                        .child(post.agent.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(CAPTION_FONT_SIZE))
                                        .text_color(muted)
                                        .child(format!("#{}", post.seq)),
                                )
                                .when_some(kind_meta, |el, (label, c)| {
                                    el.child(
                                        div()
                                            .px(px(5.))
                                            .h(px(16.))
                                            .rounded(px(4.))
                                            .flex()
                                            .items_center()
                                            .bg(c.alpha(0.14))
                                            .text_size(px(10.))
                                            .text_color(c)
                                            .child(label),
                                    )
                                })
                                .child(div().flex_1())
                                .when(!post.time.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(muted.alpha(0.75))
                                            .child(post.time.clone()),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .w_full()
                                .text_size(px(SMALL_FONT_SIZE))
                                .line_height(px(18.))
                                .text_color(fg.alpha(0.92))
                                .child(
                                    TextView::markdown(
                                        SharedString::from(format!(
                                            "wb-swarm-md-{}-{}",
                                            snap.swarm_id, post.seq
                                        )),
                                        post.text.clone(),
                                    )
                                    .w_full()
                                    .selectable(true),
                                ),
                        )
                        .when(has_links, |el| el.child(refs_row));
                    board_section = board_section.child(card);
                }
            }
        }

        probe(
            v_flex()
                .id("wb-swarm-pane")
                .size_full()
                .min_h_0()
                .child(
                    v_flex()
                        .id("wb-swarm-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px(px(12.))
                        .py(px(10.))
                        .gap(px(10.))
                        .child(header)
                        .child(lanes_section)
                        .child(board_section),
                )
                .child(self.render_swarm_composer(weak, border, is_dark)),
            "wb-swarm-pane",
        )
        .into_any_element()
    }

    fn render_swarm_composer(
        &self,
        weak: &WeakEntity<Self>,
        border: Hsla,
        is_dark: bool,
    ) -> AnyElement {
        let weak_send = weak.clone();
        h_flex()
            .w_full()
            .flex_shrink_0()
            .px(px(10.))
            .py(px(8.))
            .gap(px(6.))
            .items_center()
            .border_t_1()
            .border_color(border.alpha(0.4))
            .bg(if is_dark {
                gpui::black().alpha(0.12)
            } else {
                gpui::black().alpha(0.02)
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.swarm_ui.draft)),
            )
            .child(
                Button::new("wb-swarm-send")
                    .small()
                    .ghost()
                    .tooltip("发帖到当前频道")
                    .icon(Icon::new(IconName::ArrowUp).with_size(px(14.)))
                    .on_click(move |_, window, cx| {
                        let _ = weak_send.update(cx, |view, cx| {
                            view.submit_swarm_post(window, cx);
                        });
                    }),
            )
            .into_any_element()
    }
}
