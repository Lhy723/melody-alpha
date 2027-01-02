//! 「继续会话」Pickup：Kettu `kettu-pickup`（`new-session.tsx:2829-2900`、
//! `new-session.css:151-260`）。
//!
//! 数据只来自工作台会话树里的真实会话：跨工作区按 `updated_at` 倒序，排除当前
//! 正在看的会话，最多 [`PICKUP_LIMIT`] 条。每行是 Agent 图标 + 标题 + 真实运行
//! 状态 + 项目名，点击恢复该会话。
//!
//! 动效（有限时长、`reduce_motion` 关掉）：
//! - 入场 A1 `ui-as-cmd-in`：120ms 延迟后 320ms `ease_standard` 淡入，自上方 6px 落位；
//! - 折叠 A2：`FoldTransition` 高度 320ms `--ease-fold` + 内容 180ms 透明度。

use std::collections::HashMap;
use std::time::{Duration, Instant};

use agents_db::SessionStatus;
use gpui_kit::assets::IconName;
use gpui_kit::component::{box_shadow, h_flex, v_flex, ActiveTheme as _, Icon, Sizable as _};
use gpui_kit::*;

use super::agent_icon;
#[cfg(test)]
use super::home::HomeState;
use super::store::WorkspaceNode;
use super::view::{probe, probe_dynamic, Palette, WorkbenchView};
use crate::ui::{RADIUS_MD, RADIUS_SM};

/// 行高（Kettu `36px * --ui-scale`）。
pub(super) const PICKUP_ROW_HEIGHT: f32 = 36.0;
/// 行间距（Kettu `gap: calc(2px * --spacing-scale)`）。
pub(super) const PICKUP_ROW_GAP: f32 = 2.0;
/// 标题行高度（「继续会话」+ 收起按钮）。
pub(super) const PICKUP_LABEL_HEIGHT: f32 = 24.0;
/// 列表最多展示的会话数。
pub(super) const PICKUP_LIMIT: usize = 5;
/// A1 入场延迟（Kettu `var(--duration-xs)` = 120ms）。
const PICKUP_ENTER_DELAY: Duration = Duration::from_millis(120);
/// A1 入场起点位移（Kettu `translateY(-6px)`）。
const PICKUP_ENTER_OFFSET: f32 = 6.0;

/// 一条可继续的真实会话（跨工作区）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PickupEntry {
    pub(super) workspace_id: String,
    pub(super) workspace_name: String,
    pub(super) session_id: String,
    pub(super) agent_id: String,
    pub(super) title: String,
    pub(super) updated_at: i64,
    pub(super) status: SessionStatus,
}

/// 从真实会话树收集可继续的会话：排除当前会话与待删会话，按最近活动倒序截断。
///
/// `live_statuses` 是本进程里的实时状态（比落库快照新），缺省回落到会话自身的
/// `status`；`hidden` 用来滤掉撤销窗口内尚未真正删库的会话。没有任何会话时
/// 返回空，调用方据此不渲染 Pickup。
pub(super) fn collect(
    nodes: &[WorkspaceNode],
    active_session: Option<&str>,
    live_statuses: &HashMap<String, SessionStatus>,
    hidden: impl Fn(&str) -> bool,
) -> Vec<PickupEntry> {
    let mut entries: Vec<PickupEntry> = Vec::new();
    for node in nodes {
        for session in &node.sessions {
            if active_session == Some(session.id.as_str()) || hidden(&session.id) {
                continue;
            }
            let status = live_statuses
                .get(&session.id)
                .copied()
                .unwrap_or(session.status);
            entries.push(PickupEntry {
                workspace_id: node.workspace.id.clone(),
                workspace_name: node.workspace.name.clone(),
                session_id: session.id.clone(),
                agent_id: session.agent_id.clone(),
                title: session.title.clone(),
                updated_at: session.updated_at,
                status,
            });
        }
    }
    entries.sort_by(|left, right| {
        right
            .updated_at
            .cmp(&left.updated_at)
            .then_with(|| right.session_id.cmp(&left.session_id))
    });
    entries.truncate(PICKUP_LIMIT);
    entries
}

/// Pickup 主体（`wb-pickup-body`，只含行列表、不含标题行）的展开态高度。
///
/// 标题行是主体之外的兄弟节点，不能算进折叠高度：`rows` 行 + 行间 `rows - 1` 个
/// 间距，空列表为 0。Kettu 的 `grid-template-rows: 1fr → 0fr` 折的是整个
/// `.kettu-pickup`（含标题），这里标题保持可见、只折行列表，所以高度只按行算。
pub(super) fn expanded_height(rows: usize) -> f32 {
    if rows == 0 {
        return 0.0;
    }
    rows as f32 * (PICKUP_ROW_HEIGHT + PICKUP_ROW_GAP) - PICKUP_ROW_GAP
}

/// 真实运行状态的中文标签（Kettu `PickupStatus`）。
fn status_label(status: SessionStatus) -> &'static str {
    match status {
        SessionStatus::Idle => "空闲",
        SessionStatus::Running => "运行中",
        SessionStatus::WaitingApproval => "等待审批",
        SessionStatus::Error => "失败",
    }
}

/// 状态点的颜色：等待 / 运行用强调色，失败用危险色，空闲用弱化色。
fn status_color(status: SessionStatus, palette: &Palette, danger: Hsla) -> Hsla {
    match status {
        SessionStatus::Idle => palette.muted,
        SessionStatus::Running => palette.primary,
        SessionStatus::WaitingApproval => palette.accent,
        SessionStatus::Error => danger,
    }
}

/// Kettu `longAgo` 风格的简洁相对时间（用于空闲会话，避免「● 空闲」噪音）。
fn format_relative_ago(updated_at_ms: i64, now_ms: i64) -> Option<String> {
    if updated_at_ms <= 0 || now_ms <= 0 {
        return None;
    }
    let diff_secs = (now_ms.saturating_sub(updated_at_ms)) / 1000;
    if diff_secs < 60 {
        return Some("刚刚".to_string());
    }
    let mins = diff_secs / 60;
    if mins < 60 {
        return Some(format!("{mins} 分钟前"));
    }
    let hours = mins / 60;
    if hours < 24 {
        return Some(format!("{hours} 小时前"));
    }
    let days = hours / 24;
    if days < 30 {
        return Some(format!("{days} 天前"));
    }
    let months = days / 30;
    if months < 12 {
        return Some(format!("{months} 个月前"));
    }
    Some(format!("{} 年前", months / 12))
}

impl WorkbenchView {
    /// 首页下方「继续会话」Pickup：没有可继续的真实会话时返回 `None`。
    pub(super) fn render_home_pickup(
        &mut self,
        weak: &WeakEntity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let entries = collect(
            &self.nodes,
            self.active_session.as_deref(),
            &self.statuses,
            |session_id| self.is_pending_delete(session_id),
        );
        self.home
            .sync_pickup_rows(entries.len(), expanded_height(entries.len()));
        if entries.is_empty() {
            return None;
        }

        let palette = Palette::from_app(cx);
        let Palette {
            muted,
            foreground,
            hover,
            subtitle,
            ..
        } = palette;
        let danger = cx.theme().danger;
        let now_ms = agents_db::now_ms();
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let motion = !reduce_motion;
        let collapsed = self.home.pickup_collapsed();
        let generation = self.home.generation();
        let now = Instant::now();
        let (height, content_opacity, mounted) = self.home.pickup_fold(now);
        if self.home.pickup_fold_running(now) {
            window.request_animation_frame();
        }

        // 标题行：无边框直接浮在画布上，左侧「继续会话」，右侧收起/展开箭头。
        let weak_toggle = weak.clone();
        let toggle = probe_dynamic(
            div()
                .id("wb-pickup-toggle")
                .size(px(22.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(RADIUS_SM))
                .cursor_pointer()
                .hover(|style| style.bg(hover))
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    let _ = weak_toggle.update(cx, |view, cx| {
                        let reduce_motion = view.app_state.read(cx).reduce_motion();
                        view.home.toggle_pickup(Instant::now(), reduce_motion);
                        cx.notify();
                    });
                })
                .child(
                    Icon::new(if collapsed {
                        IconName::ChevronRight
                    } else {
                        IconName::ChevronDown
                    })
                    .with_size(px(12.))
                    .text_color(muted),
                ),
            || "wb-pickup-toggle".to_string(),
        );
        let header = h_flex()
            .w_full()
            .h(px(PICKUP_LABEL_HEIGHT))
            .items_center()
            .justify_between()
            .px(px(10.))
            .pb(px(4.))
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(subtitle)
                    .child("继续会话"),
            )
            .child(toggle);

        let mut rows: Vec<AnyElement> = Vec::with_capacity(entries.len());
        if mounted {
            for (index, entry) in entries.iter().enumerate() {
                let weak = weak.clone();
                let workspace_id = entry.workspace_id.clone();
                let session_id = entry.session_id.clone();
                let status = entry.status;
                let dot = status_color(status, &palette, danger);
                let row_icon: AnyElement =
                    if entry.agent_id.is_empty() || entry.agent_id == "workbench" {
                        div()
                            .size(px(16.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::MessageCircle)
                                    .with_size(px(14.))
                                    .text_color(muted),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .size(px(16.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(agent_icon::agent_icon_for_theme(
                                &entry.agent_id,
                                px(16.),
                                foreground,
                            ))
                            .into_any_element()
                    };
                let status_node: AnyElement =
                    match status {
                        SessionStatus::Idle => div()
                            .flex_shrink_0()
                            .text_size(px(12.))
                            .text_color(muted)
                            .child(
                                format_relative_ago(entry.updated_at, now_ms)
                                    .unwrap_or_else(|| status_label(status).to_string()),
                            )
                            .into_any_element(),
                        SessionStatus::Running => h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(6.))
                            .child(div().size(px(6.)).rounded_full().bg(dot))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(muted)
                                    .child(status_label(status)),
                            )
                            .into_any_element(),
                        SessionStatus::WaitingApproval => h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(6.))
                            .child(div().size(px(7.)).rounded_full().bg(dot).shadow(vec![
                                box_shadow(px(0.), px(0.), px(0.), px(3.), dot.alpha(0.22)),
                            ]))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(palette.primary)
                                    .child(status_label(status)),
                            )
                            .into_any_element(),
                        SessionStatus::Error => div()
                            .flex_shrink_0()
                            .text_size(px(12.))
                            .text_color(danger)
                            .child(status_label(status))
                            .into_any_element(),
                    };
                let row = probe_dynamic(
                    h_flex()
                        .id(SharedString::from(format!(
                            "wb-pickup-row-{}",
                            entry.session_id
                        )))
                        .w_full()
                        .h(px(PICKUP_ROW_HEIGHT))
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(10.))
                        .px(px(10.))
                        .rounded(px(RADIUS_MD))
                        .cursor_pointer()
                        .hover(|style| style.bg(hover))
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            let workspace_id = workspace_id.clone();
                            let session_id = session_id.clone();
                            let _ = weak.update(cx, |view, cx| {
                                view.select_session(&workspace_id, &session_id, cx);
                            });
                        })
                        .child(row_icon)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(13.))
                                .text_color(foreground)
                                .child(entry.title.clone()),
                        )
                        .child(status_node)
                        .child(
                            div()
                                .flex_shrink_0()
                                .w(px(96.))
                                .truncate()
                                .text_right()
                                .text_size(px(12.))
                                .text_color(subtitle)
                                .child(entry.workspace_name.clone()),
                        ),
                    move || format!("wb-pickup-row-{index}"),
                );
                rows.push(row.into_any_element());
            }
        }

        // 折叠容器：高度由 `FoldTransition` 插值，内容透明度按 180ms 节奏同步。
        let body = probe(
            div()
                .id("wb-pickup-body")
                .w_full()
                .h(px(height))
                .overflow_hidden()
                .opacity(content_opacity),
            "wb-pickup-body",
        )
        .child(v_flex().w_full().gap(px(PICKUP_ROW_GAP)).children(rows));

        let section = probe(
            v_flex()
                .id("wb-pickup")
                .w_full()
                .mt(px(28.))
                .child(header)
                .child(body),
            "wb-pickup",
        );

        let key = format!("{}-{generation}", entries.len());
        if motion {
            // A1：延迟 120ms 后 320ms 淡入，自上方 6px 落位（只动绘制属性）。
            Some(
                section
                    .with_animations(
                        crate::motion::transition_id("wb-pickup-in", &key, generation),
                        vec![
                            Animation::new(PICKUP_ENTER_DELAY),
                            Animation::new(crate::motion::DURATION_OPEN)
                                .with_easing(crate::motion::ease_standard),
                        ],
                        |this, animation_ix, delta| {
                            if animation_ix == 0 {
                                this.opacity(0.0).relative().top(px(-PICKUP_ENTER_OFFSET))
                            } else {
                                this.opacity(crate::motion::enter_opacity(delta))
                                    .relative()
                                    .top(px(-PICKUP_ENTER_OFFSET * (1.0 - delta)))
                            }
                        },
                    )
                    .into_any_element(),
            )
        } else {
            Some(section.into_any_element())
        }
    }
}

/// 折叠状态机是否收起到位：`HomeState` 与 `expanded_height` 的纯函数入口。
///
/// 供 `home_pickup` 自己的单测验证「空列表不渲染、行数 → 高度」的映射。
#[cfg(test)]
pub(super) fn pickup_visible(entries: &[PickupEntry], home: &HomeState, now: Instant) -> bool {
    !entries.is_empty() && home.pickup_fold(now).2
}

#[cfg(test)]
mod tests {
    use super::{
        collect, expanded_height, format_relative_ago, pickup_visible, status_label, PickupEntry,
        PICKUP_LABEL_HEIGHT, PICKUP_LIMIT, PICKUP_ROW_GAP, PICKUP_ROW_HEIGHT,
    };
    use crate::shell::workbench::home::HomeState;
    use crate::shell::workbench::store::WorkspaceNode;
    use agents_db::{Session, SessionStatus, Workspace};
    use std::collections::HashMap;
    use std::time::Instant;

    fn node(name: &str, sessions: Vec<Session>) -> WorkspaceNode {
        WorkspaceNode {
            workspace: Workspace::new(name, format!("/tmp/{name}")),
            sessions,
        }
    }

    fn session(title: &str, updated_at: i64) -> Session {
        let mut session = Session::new("ws", "claude-code", title);
        session.updated_at = updated_at;
        session
    }

    #[test]
    fn collect_skips_active_session_and_sorts_by_recent_activity() {
        let mut older = session("旧的", 10);
        older.id = "s-old".to_string();
        let mut newer = session("新的", 30);
        newer.id = "s-new".to_string();
        let mut active = session("当前草稿", 99);
        active.id = "s-active".to_string();
        let nodes = vec![
            node("alpha", vec![older, active]),
            node("beta", vec![newer]),
        ];

        let entries = collect(&nodes, Some("s-active"), &HashMap::new(), |_| false);
        assert_eq!(entries.len(), 2, "当前会话不列进 Pickup");
        assert_eq!(entries[0].session_id, "s-new", "最近活动的排前面");
        assert_eq!(entries[0].workspace_name, "beta");
        assert_eq!(entries[1].session_id, "s-old");
        assert_eq!(entries[1].workspace_name, "alpha");
    }

    #[test]
    fn collect_skips_pending_deleted_sessions() {
        let mut doomed = session("待删", 30);
        doomed.id = "s-doomed".to_string();
        let mut kept = session("保留", 10);
        kept.id = "s-kept".to_string();
        let nodes = vec![node("alpha", vec![doomed, kept])];

        let entries = collect(&nodes, None, &HashMap::new(), |id| id == "s-doomed");
        assert_eq!(entries.len(), 1, "撤销窗口内的会话不得进入 Pickup");
        assert_eq!(entries[0].session_id, "s-kept");
    }

    #[test]
    fn collect_prefers_live_status_and_caps_the_list() {
        let sessions: Vec<Session> = (0..8)
            .map(|index| {
                let mut s = session(&format!("会话 {index}"), index as i64);
                s.id = format!("s-{index}");
                s
            })
            .collect();
        let nodes = vec![node("alpha", sessions)];
        let mut live = HashMap::new();
        live.insert("s-7".to_string(), SessionStatus::Running);

        let entries = collect(&nodes, None, &live, |_| false);
        assert_eq!(entries.len(), PICKUP_LIMIT, "超出上限应截断");
        assert_eq!(entries[0].session_id, "s-7");
        assert_eq!(entries[0].status, SessionStatus::Running, "实时状态优先");
        // 未被实时状态覆盖的会话回落到落库状态（新建默认 Idle）。
        assert_eq!(entries[1].status, SessionStatus::Idle);
    }

    #[test]
    fn collect_returns_empty_without_real_sessions() {
        let nodes = vec![node("alpha", Vec::new())];
        assert!(collect(&nodes, None, &HashMap::new(), |_| false).is_empty());
        assert!(collect(&[], None, &HashMap::new(), |_| false).is_empty());
    }

    #[test]
    fn expanded_height_covers_rows_only_and_is_zero_for_empty() {
        assert_eq!(expanded_height(0), 0.0);
        // 主体只含行列表：1 行 = 行高，不含标题行。
        assert!((expanded_height(1) - PICKUP_ROW_HEIGHT).abs() < 0.01);
        assert!(
            expanded_height(1) < PICKUP_LABEL_HEIGHT + PICKUP_ROW_HEIGHT,
            "标题行高度不能算进主体"
        );
        // N 行 = N*行高 + (N-1) 个行间距。
        assert!((expanded_height(2) - (2.0 * PICKUP_ROW_HEIGHT + PICKUP_ROW_GAP)).abs() < 0.01);
        assert!(
            (expanded_height(3) - (3.0 * PICKUP_ROW_HEIGHT + 2.0 * PICKUP_ROW_GAP)).abs() < 0.01
        );
        let two = expanded_height(2);
        let three = expanded_height(3);
        assert!((three - two - (PICKUP_ROW_HEIGHT + PICKUP_ROW_GAP)).abs() < 0.01);
    }

    #[test]
    fn format_relative_ago_uses_compact_chinese_units() {
        let now = 1_000_000_000_i64;
        assert_eq!(format_relative_ago(0, now), None);
        assert_eq!(
            format_relative_ago(now - 20_000, now).as_deref(),
            Some("刚刚")
        );
        assert_eq!(
            format_relative_ago(now - 5 * 60_000, now).as_deref(),
            Some("5 分钟前")
        );
        assert_eq!(
            format_relative_ago(now - 3 * 3_600_000, now).as_deref(),
            Some("3 小时前")
        );
        assert_eq!(
            format_relative_ago(now - 2 * 86_400_000, now).as_deref(),
            Some("2 天前")
        );
    }

    #[test]
    fn status_labels_cover_every_state() {
        assert_eq!(status_label(SessionStatus::Idle), "空闲");
        assert_eq!(status_label(SessionStatus::Running), "运行中");
        assert_eq!(status_label(SessionStatus::WaitingApproval), "等待审批");
        assert_eq!(status_label(SessionStatus::Error), "失败");
    }

    #[test]
    fn pickup_visibility_follows_rows_and_fold_state() {
        let now = Instant::now();
        let home = HomeState::new();
        let entry = PickupEntry {
            workspace_id: "ws".to_string(),
            workspace_name: "alpha".to_string(),
            session_id: "s".to_string(),
            agent_id: "claude-code".to_string(),
            title: "继续".to_string(),
            updated_at: 1,
            status: SessionStatus::Idle,
        };
        assert!(!pickup_visible(&[], &home, now), "没有真实会话时不显示");
        assert!(pickup_visible(std::slice::from_ref(&entry), &home, now));

        let mut home = HomeState::new();
        home.sync_pickup_rows(1, expanded_height(1));
        home.toggle_pickup(now, true);
        assert!(!pickup_visible(std::slice::from_ref(&entry), &home, now));
    }
}
