//! 「通知历史」主路由。
//!
//! 数据源是 [`crate::services::NotificationController`] 的内存历史（最新在前，
//! 上限 [`crate::services::NOTIFICATION_HISTORY_LIMIT`] 条）：
//!
//! - 顶部标题栏展示总条数与未读数，右侧是「发送测试通知 / 全部标为已读 /
//!   清空记录」三个操作（没有记录 / 没有未读时各自禁用）；
//! - 胶囊筛选：全部 / 未读 / 系统通知 / 应用内降级；
//! - 列表项展示未读圆点、标题、正文、渠道标签、时间与失败详情，点击单条即
//!   标为已读。
//!
//! 动效（`docs/08-MOTION-SYSTEM-SPEC.md`）：前 8 条用 `staggered_enter` 错峰
//! 淡入，空状态用 `animated_fade`；切换筛选会推进「代次」，因此换筛选才重播，
//! 页面内的普通重绘（窗口失焦、发送进度变化）不会。

use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    tab::{Tab, TabBar},
    v_flex, ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
    Theme,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::NotificationRequest;

use crate::app_state::AppState;
use crate::motion::{animated_fade, staggered_enter, transition_id};
use crate::services::{
    AppServices, NotificationController, NotificationFilter, NotificationRecord,
};
use crate::shell::ShellRoute;

/// 主区左右内边距。
const CONTENT_PADDING_X: Pixels = px(24.);

/// 通知历史视图。
pub struct NotificationsView {
    app_state: Entity<AppState>,
    /// 全局通知控制器（尚未注册服务时为 `None`，页面退化为空状态）。
    controller: Option<Entity<NotificationController>>,
    /// 当前胶囊筛选。
    filter: NotificationFilter,
    /// 列表入场动画的切换代次：只有筛选真的变了才推进。
    generation: u64,
    _subscriptions: Vec<Subscription>,
}

impl NotificationsView {
    /// 构造视图：订阅配置与通知控制器。
    pub fn new(app_state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = vec![cx.observe(&app_state, |_, _, cx| cx.notify())];
        let controller = AppServices::get(cx).map(|services| services.notification.clone());
        if let Some(controller) = controller.as_ref() {
            subscriptions.push(cx.observe(controller, |_, _, cx| cx.notify()));
        }

        Self {
            app_state,
            controller,
            filter: NotificationFilter::All,
            generation: 0,
            _subscriptions: subscriptions,
        }
    }

    /// 切换筛选：只有真的换了筛选才推进代次，避免普通重绘重播入场动画。
    fn set_filter(&mut self, filter: NotificationFilter, cx: &mut Context<Self>) {
        if self.filter == filter {
            return;
        }
        self.filter = filter;
        self.generation = self.generation.wrapping_add(1);
        cx.notify();
    }

    /// 发送一条测试通知（与设置页走同一条链路）。
    fn send_test_notification(&mut self, cx: &mut Context<Self>) {
        let Some(controller) = self.controller.clone() else {
            tracing::warn!("通知控制器尚未注册，无法发送测试通知");
            return;
        };
        let settings = self.app_state.read(cx).notification_settings();
        controller.update(cx, |controller, cx| {
            controller.send(settings, NotificationRequest::test_notification(), true, cx);
        });
    }

    fn mark_all_read(&mut self, cx: &mut Context<Self>) {
        if let Some(controller) = self.controller.as_ref() {
            controller.update(cx, |controller, cx| controller.mark_all_read(cx));
        }
    }

    fn clear_history(&mut self, cx: &mut Context<Self>) {
        if let Some(controller) = self.controller.as_ref() {
            controller.update(cx, |controller, cx| controller.clear_history(cx));
        }
    }

    /// 当前控制器状态的只读快照（渲染期只读一次，避免借用冲突）。
    fn snapshot(&self, cx: &App) -> NotificationSnapshot {
        let Some(controller) = self.controller.as_ref() else {
            return NotificationSnapshot::default();
        };
        let controller = controller.read(cx);
        NotificationSnapshot {
            records: controller.history().to_vec(),
            unread: controller.unread_count(),
            sending: controller.is_sending(),
        }
    }

    /// 胶囊筛选栏。
    fn render_filter_tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        let selected = NotificationFilter::ALL
            .iter()
            .position(|filter| *filter == self.filter)
            .unwrap_or(0);

        TabBar::new("notifications-filter-tabs")
            .pill()
            .small()
            .selected_index(selected)
            .children(
                NotificationFilter::ALL
                    .iter()
                    .map(|filter| Tab::new().label(filter.title())),
            )
            .on_click(cx.listener(|this, index: &usize, _, cx| {
                let filter = NotificationFilter::ALL
                    .get(*index)
                    .copied()
                    .unwrap_or_default();
                this.set_filter(filter, cx);
            }))
            .into_any_element()
    }

    /// 单条历史记录。
    fn render_record(
        &self,
        record: &NotificationRecord,
        index: usize,
        motion_enabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let unread = !record.read;
        let id = record.id;
        let controller = self.controller.clone();

        let row = h_flex()
            .id(transition_id(
                "notification-row",
                &record.id.to_string(),
                self.generation,
            ))
            .w_full()
            .items_start()
            .gap(px(10.))
            .px(px(12.))
            .py(px(10.))
            .rounded(px(10.))
            .border_1()
            .border_color(if unread {
                theme.primary.alpha(0.42)
            } else {
                theme.border
            })
            .bg(if unread {
                theme.accent
            } else {
                theme.background
            })
            .when(unread, |this| this.cursor_pointer())
            .on_click(move |_, _, cx| {
                let Some(controller) = controller.clone() else {
                    return;
                };
                controller.update(cx, |controller, cx| controller.mark_read(id, cx));
            })
            .child(
                div()
                    .mt(px(6.))
                    .flex_shrink_0()
                    .size(px(8.))
                    .rounded(px(4.))
                    .bg(if unread { theme.primary } else { theme.border }),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(3.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_sm()
                                    .font_medium()
                                    .text_color(if unread {
                                        theme.foreground
                                    } else {
                                        theme.muted_foreground
                                    })
                                    .child(record.title.clone()),
                            )
                            .child(channel_badge(record, theme)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(if unread {
                                theme.foreground
                            } else {
                                theme.muted_foreground
                            })
                            .child(record.body.clone()),
                    )
                    .when_some(record.detail().map(SharedString::from), |this, detail| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(theme.danger)
                                .child(format!("失败详情：{detail}")),
                        )
                    }),
            )
            .child(
                v_flex()
                    .flex_shrink_0()
                    .items_end()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(record.timestamp_label.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(if unread {
                                theme.primary
                            } else {
                                theme.muted_foreground
                            })
                            .child(if unread { "未读" } else { "已读" }),
                    ),
            );

        staggered_enter(
            transition_id(
                "notification-row-enter",
                &record.id.to_string(),
                self.generation,
            ),
            index,
            motion_enabled,
            row,
        )
    }

    /// 空状态（还没有任何记录 / 当前筛选下没有记录）。
    fn render_empty(&self, total: usize, motion_enabled: bool, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let message = if self.controller.is_none() {
            "通知服务尚未注册，无法读取投递历史"
        } else if total == 0 {
            "还没有通知记录，点右上角「发送测试通知」试试"
        } else {
            "当前筛选下没有通知记录"
        };

        animated_fade(
            transition_id("notifications-empty", self.filter.key(), self.generation),
            motion_enabled,
            v_flex()
                .w_full()
                .items_center()
                .gap(px(8.))
                .py(px(48.))
                .child(
                    Icon::new(IconName::Bell)
                        .size_8()
                        .text_color(theme.muted_foreground),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(message),
                ),
        )
    }
}

/// 通知控制器状态快照。
#[derive(Debug, Clone, Default)]
struct NotificationSnapshot {
    records: Vec<NotificationRecord>,
    unread: usize,
    sending: bool,
}

impl NotificationSnapshot {
    fn filtered(&self, filter: NotificationFilter) -> Vec<&NotificationRecord> {
        // 与单测共用同一条过滤实现，避免页面和测试各写一套。
        crate::services::filter_notification_records(&self.records, filter)
    }
}

/// 投递渠道胶囊标签。
fn channel_badge(record: &NotificationRecord, theme: &Theme) -> AnyElement {
    let (background, foreground) = if record.is_system() {
        (theme.primary.alpha(0.14), theme.primary)
    } else if record.is_in_app() {
        (theme.warning.alpha(0.16), theme.warning)
    } else {
        (theme.muted, theme.muted_foreground)
    };

    div()
        .flex_shrink_0()
        .px(px(7.))
        .py(px(1.))
        .rounded(px(999.))
        .bg(background)
        .text_color(foreground)
        .text_xs()
        .child(record.channel_label())
        .into_any_element()
}

impl Render for NotificationsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let snapshot = self.snapshot(cx);
        let motion_enabled = !self.app_state.read(cx).reduce_motion();
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let total = snapshot.records.len();
        let filtered = snapshot.filtered(self.filter);

        let subtitle = format!("{total} 条记录 · {} 条未读", snapshot.unread);

        let test_button = {
            let view = cx.entity().downgrade();
            Button::new("notifications-send-test")
                .primary()
                .small()
                .label("发送测试通知")
                .icon(Icon::new(IconName::Bell).size_4())
                .loading(snapshot.sending)
                .disabled(snapshot.sending || self.controller.is_none())
                .tooltip("发送一条本地测试通知，结果会写入这份历史")
                .on_click(move |_, _, cx| {
                    let _ = view.update(cx, |view, cx| view.send_test_notification(cx));
                })
        };

        let mark_all_button = {
            let view = cx.entity().downgrade();
            Button::new("notifications-mark-all-read")
                .outline()
                .small()
                .label("全部标为已读")
                .disabled(snapshot.unread == 0)
                .tooltip("把所有未读记录标为已读")
                .on_click(move |_, _, cx| {
                    let _ = view.update(cx, |view, cx| view.mark_all_read(cx));
                })
        };

        let clear_button = {
            let view = cx.entity().downgrade();
            Button::new("notifications-clear")
                .outline()
                .small()
                .label("清空记录")
                .disabled(total == 0)
                .tooltip("清空本次运行期间的投递历史（不影响配置）")
                .on_click(move |_, _, cx| {
                    let _ = view.update(cx, |view, cx| view.clear_history(cx));
                })
        };

        let rows: Vec<AnyElement> = if filtered.is_empty() {
            vec![self.render_empty(total, motion_enabled, cx)]
        } else {
            filtered
                .iter()
                .enumerate()
                .map(|(index, record)| self.render_record(record, index, motion_enabled, cx))
                .collect()
        };

        v_flex()
            .id("notifications-view")
            .size_full()
            .min_h_0()
            .child(
                h_flex()
                    .w_full()
                    .flex_shrink_0()
                    .items_start()
                    .justify_between()
                    .gap(px(16.))
                    .px(CONTENT_PADDING_X)
                    .pt(px(20.))
                    .pb(px(12.))
                    .child(
                        v_flex()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(24.))
                                    .font_semibold()
                                    .child(ShellRoute::Notifications.title()),
                            )
                            .child(div().text_sm().text_color(muted).child(subtitle)),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(8.))
                            .child(mark_all_button)
                            .child(clear_button)
                            .child(test_button),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .flex_shrink_0()
                    .px(CONTENT_PADDING_X)
                    .pb(px(10.))
                    .child(self.render_filter_tabs(cx)),
            )
            .child(
                v_flex()
                    .id("notifications-content")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(CONTENT_PADDING_X)
                    .pb(px(24.))
                    .gap(px(8.))
                    .children(rows),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::NotificationSnapshot;
    use crate::services::{NotificationFilter, NotificationRecord};
    use melody_core::{
        BundleStatus, NotificationDelivery, NotificationOutcome, NotificationPermission,
    };

    const TEST_BUNDLE: BundleStatus = BundleStatus {
        platform: "test",
        requires_bundle: false,
        bundle_ready: true,
        bundle_path: None,
        hint: "测试后端",
    };

    fn record(id: u64, delivery: NotificationDelivery, read: bool) -> NotificationRecord {
        NotificationRecord {
            id,
            title: format!("通知 {id}"),
            body: "正文".to_string(),
            timestamp_label: "12:00:00".to_string(),
            outcome: NotificationOutcome {
                delivery,
                bundle: TEST_BUNDLE,
                permission: NotificationPermission::Granted,
                detail: None,
            },
            read,
        }
    }

    fn snapshot() -> NotificationSnapshot {
        NotificationSnapshot {
            records: vec![
                record(3, NotificationDelivery::System, false),
                record(
                    2,
                    NotificationDelivery::InApp(melody_core::FallbackReason::NotBundled),
                    true,
                ),
                record(1, NotificationDelivery::System, true),
            ],
            unread: 1,
            sending: false,
        }
    }

    #[test]
    fn snapshot_filters_keep_the_newest_first_order() {
        let snapshot = snapshot();
        let ids = |filter| {
            snapshot
                .filtered(filter)
                .iter()
                .map(|record| record.id)
                .collect::<Vec<_>>()
        };

        assert_eq!(ids(NotificationFilter::All), vec![3, 2, 1]);
        assert_eq!(ids(NotificationFilter::Unread), vec![3]);
        assert_eq!(ids(NotificationFilter::System), vec![3, 1]);
        assert_eq!(ids(NotificationFilter::InApp), vec![2]);
    }
}
