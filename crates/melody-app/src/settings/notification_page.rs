//! 「通知」设置页：系统通知开关、静默模式与测试通知。
//!
//! 这一页是 Wave 4 通知链路的验收入口：
//!
//! - 顶部状态组显示**平台 / Bundle 就绪 / 权限 / 最近一次投递结果**；
//! - 四个开关直接写回 `config.notifications`；
//! - 「发送测试通知」走 `NotificationController`：打包签名后弹系统通知，
//!   裸 `cargo run` 时优雅降级为应用内 Toast（同时在状态行写明原因）。

use gpui_kit::component::{
    button::Button, h_flex, switch::Switch, v_flex, ActiveTheme as _, Disableable as _, Icon,
    IconName, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::{NotificationOutcome, NotificationRequest, NotificationSettings};

use crate::app_state::AppState;
use crate::motion::{animated_fade, transition_id};
use crate::services::AppServices;
use crate::settings::{
    hint_line, setting_row, settings_card_bg, settings_card_shadow, settings_group,
    status_dot_badge, SETTINGS_CAPTION_FONT_SIZE, SETTINGS_CAPTION_LINE_HEIGHT,
    SETTINGS_GROUP_RADIUS, SETTINGS_HINT_FONT_SIZE, SETTINGS_HINT_LINE_HEIGHT, SETTINGS_PAGE_GAP,
    SETTINGS_ROW_FONT_SIZE, SETTINGS_ROW_LINE_HEIGHT,
};
use crate::theme_bridge::WEIGHT_SEMIBOLD;

/// 「通知」设置页。
pub struct NotificationPage {
    app_state: Entity<AppState>,
    _subscriptions: Vec<Subscription>,
}

impl NotificationPage {
    /// 构造页面：订阅配置与通知控制器。
    pub fn new(app_state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = vec![cx.observe(&app_state, |_, _, cx| cx.notify())];

        if let Some(services) = AppServices::get(cx) {
            let controller = services.notification.clone();
            subscriptions.push(cx.observe(&controller, |_, _, cx| cx.notify()));
        }

        Self {
            app_state,
            _subscriptions: subscriptions,
        }
    }

    /// 更新通知设置。
    fn update_settings(
        &mut self,
        update: impl FnOnce(&mut NotificationSettings),
        cx: &mut Context<Self>,
    ) {
        let mut settings = self.app_state.read(cx).notification_settings();
        update(&mut settings);
        self.app_state.update(cx, |state, cx| {
            state.set_notification_settings(settings, cx)
        });
    }

    /// 发送一条测试通知。
    fn send_test_notification(&mut self, cx: &mut Context<Self>) {
        let settings = self.app_state.read(cx).notification_settings();
        let Some(controller) = AppServices::get(cx).map(|services| services.notification.clone())
        else {
            tracing::warn!("通知控制器尚未注册，无法发送测试通知");
            return;
        };

        controller.update(cx, |controller, cx| {
            controller.send(settings, NotificationRequest::test_notification(), true, cx);
        });
    }

    /// 状态快照：平台 / Bundle / 权限 / 最近一次结果。
    fn status(&self, cx: &App) -> NotificationStatus {
        let Some(controller) = AppServices::get(cx).map(|services| services.notification.read(cx))
        else {
            return NotificationStatus::default();
        };

        NotificationStatus {
            platform: controller.platform().to_string(),
            bundle_ready: controller.bundle_status().bundle_ready,
            bundle_hint: controller.bundle_status().hint,
            bundle_path: controller
                .bundle_status()
                .bundle_path
                .map(|path| path.display().to_string()),
            permission: controller.permission().title(),
            last: controller.last().cloned(),
            sending: controller.is_sending(),
        }
    }
}

/// 通知环境快照。
#[derive(Debug, Clone, Default)]
struct NotificationStatus {
    platform: String,
    bundle_ready: bool,
    bundle_hint: &'static str,
    bundle_path: Option<String>,
    permission: &'static str,
    last: Option<NotificationOutcome>,
    sending: bool,
}

impl Render for NotificationPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.app_state.read(cx).notification_settings();
        let status = self.status(cx);
        let motion_enabled = crate::motion::motion_enabled(cx);
        let theme = cx.theme();
        let success = theme.success;
        let warning = theme.warning;

        let enable_switch = {
            let page = cx.entity().downgrade();
            Switch::new("notifications-enabled")
                .checked(settings.enabled)
                .tooltip("关闭后不再发送任何系统通知，仅保留应用内提示")
                .on_change(move |checked, _, cx| {
                    let checked = *checked;
                    let _ = page.update(cx, |page, cx| {
                        page.update_settings(|settings| settings.enabled = checked, cx)
                    });
                })
        };

        let silent_switch = {
            let page = cx.entity().downgrade();
            Switch::new("notifications-silent")
                .checked(settings.silent)
                .tooltip("静默模式下不播放提示音")
                .on_change(move |checked, _, cx| {
                    let checked = *checked;
                    let _ = page.update(cx, |page, cx| {
                        page.update_settings(|settings| settings.silent = checked, cx)
                    });
                })
        };

        let activate_switch = {
            let page = cx.entity().downgrade();
            Switch::new("notifications-activate-on-click")
                .checked(settings.activate_on_click)
                .tooltip("点击系统通知时把主窗口唤到最前")
                .on_change(move |checked, _, cx| {
                    let checked = *checked;
                    let _ = page.update(cx, |page, cx| {
                        page.update_settings(|s| s.activate_on_click = checked, cx)
                    });
                })
        };

        let on_complete_switch = {
            let page = cx.entity().downgrade();
            Switch::new("notifications-on-complete")
                .checked(settings.notify_on_complete)
                .tooltip("任务或更新完成时发一条通知")
                .on_change(move |checked, _, cx| {
                    let checked = *checked;
                    let _ = page.update(cx, |page, cx| {
                        page.update_settings(|s| s.notify_on_complete = checked, cx)
                    });
                })
        };

        let on_permission_switch = {
            let page = cx.entity().downgrade();
            Switch::new("notifications-on-permission")
                .checked(settings.notify_on_permission)
                .tooltip("窗口在后台且 Agent 请求权限审批时发一条通知")
                .on_change(move |checked, _, cx| {
                    let checked = *checked;
                    let _ = page.update(cx, |page, cx| {
                        page.update_settings(|s| s.notify_on_permission = checked, cx)
                    });
                })
        };

        let on_question_switch = {
            let page = cx.entity().downgrade();
            Switch::new("notifications-on-question")
                .checked(settings.notify_on_question)
                .tooltip("窗口在后台且 Agent 发起提问时发一条通知")
                .on_change(move |checked, _, cx| {
                    let checked = *checked;
                    let _ = page.update(cx, |page, cx| {
                        page.update_settings(|s| s.notify_on_question = checked, cx)
                    });
                })
        };

        let on_error_switch = {
            let page = cx.entity().downgrade();
            Switch::new("notifications-on-error")
                .checked(settings.notify_on_error)
                .tooltip("窗口在后台且会话出错时发一条通知")
                .on_change(move |checked, _, cx| {
                    let checked = *checked;
                    let _ = page.update(cx, |page, cx| {
                        page.update_settings(|s| s.notify_on_error = checked, cx)
                    });
                })
        };

        let on_sub_sessions_switch = {
            let page = cx.entity().downgrade();
            Switch::new("notifications-on-sub-sessions")
                .checked(settings.notify_on_sub_sessions)
                .tooltip("子会话完成或出错时发一条通知")
                .on_change(move |checked, _, cx| {
                    let checked = *checked;
                    let _ = page.update(cx, |page, cx| {
                        page.update_settings(|s| s.notify_on_sub_sessions = checked, cx)
                    });
                })
        };

        let on_plugins_switch = {
            let page = cx.entity().downgrade();
            Switch::new("notifications-on-plugins")
                .checked(settings.notify_on_plugins)
                .tooltip("允许已安装插件发送系统通知")
                .on_change(move |checked, _, cx| {
                    let checked = *checked;
                    let _ = page.update(cx, |page, cx| {
                        page.update_settings(|s| s.notify_on_plugins = checked, cx)
                    });
                })
        };

        let test_button = {
            let page = cx.entity().downgrade();
            Button::new("notifications-send-test")
                .outline()
                .small()
                .label("发送测试通知")
                .icon(Icon::new(IconName::Bell).size_4())
                .loading(status.sending)
                .disabled(status.sending)
                .tooltip("发送一条带中文标题与副标题的测试通知")
                .on_click(move |_, _, cx| {
                    let _ = page.update(cx, |page, cx| page.send_test_notification(cx));
                })
        };

        let bundle_value = if status.bundle_ready {
            status_dot_badge("已就绪（.app Bundle）", success, cx)
        } else {
            status_dot_badge("未就绪（裸二进制）", warning, cx)
        };

        let last_line = status
            .last
            .as_ref()
            .map(|outcome| outcome.summary())
            .unwrap_or_else(|| "尚未发送过测试通知".to_string());
        // 测试通知的反馈：结果文案一变就换一个动画 id，于是「重新发送成功 /
        // 降级 / 失败」都会有一次性 100ms 淡入；文案不变（普通重绘、开关其他
        // 选项）则完全不重播。
        let failure_detail = status
            .last
            .as_ref()
            .and_then(|outcome| outcome.detail.clone());
        let last_result_id = transition_id("notification-last-result", &last_line, 0);

        let bundle_hint = status.bundle_hint;
        let bundle_path = status.bundle_path.clone();
        let platform = status.platform.clone();
        let permission = status.permission;

        let is_dark = theme.mode.is_dark();
        let card_bg = settings_card_bg(cx);
        let card_border = theme.border.alpha(if is_dark { 0.55 } else { 0.62 });
        let muted = theme.muted_foreground;
        let preview_note = bundle_path
            .as_deref()
            .map(|path| format!("仅在 Melody Alpha 不在前台时发系统通知；Bundle：{path}"))
            .unwrap_or_else(|| {
                format!(
                    "仅在 Melody Alpha 不在前台时发系统通知；在前台时于窗口内提示。{bundle_hint}"
                )
            });
        let preview_card = v_flex()
            .w_full()
            .gap(px(8.))
            .child(
                h_flex()
                    .w_full()
                    .p(px(14.))
                    .gap(px(16.))
                    .items_center()
                    .justify_between()
                    .rounded(SETTINGS_GROUP_RADIUS)
                    .bg(if is_dark {
                        gpui::rgb(0x161618).into()
                    } else {
                        theme.muted.alpha(0.32)
                    })
                    .border_1()
                    .border_color(card_border)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .max_w(px(400.))
                            .p(px(10.))
                            .gap(px(10.))
                            .items_center()
                            .rounded(px(10.))
                            .bg(card_bg)
                            .border_1()
                            .border_color(card_border)
                            .shadow(settings_card_shadow(is_dark))
                            .child(
                                div()
                                    .size(px(32.))
                                    .flex_shrink_0()
                                    .rounded(px(8.))
                                    .overflow_hidden()
                                    .child(img("icons/brand/melody-alpha-logo.svg").size_full()),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(1.))
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(8.))
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(SETTINGS_ROW_FONT_SIZE))
                                                    .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                                                    .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                                                    .child("Melody Alpha 需要授权"),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                                                    .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                                                    .text_color(muted)
                                                    .child("现在"),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                            .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                            .text_color(muted)
                                            .child("melody-alpha · 运行 cargo test"),
                                    ),
                            ),
                    )
                    .child(div().flex_shrink_0().child(test_button)),
            )
            .child(
                div()
                    .px(px(2.))
                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                    .text_color(muted)
                    .child(preview_note),
            );

        v_flex()
            .id("notification-page")
            .w_full()
            .gap(SETTINGS_PAGE_GAP)
            .child(preview_card)
            .child(settings_group(
                "提醒我",
                Some("窗口不在前台时按事件发送通知；总开关关闭时全部静音"),
                vec![
                    setting_row(
                        "需要授权",
                        "Agent 正在等你允许某项操作",
                        on_permission_switch.into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "本轮对话已完成",
                        "Agent 已完成，正在等你的下一条消息",
                        on_complete_switch.into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "需要回答提问",
                        "Agent 弹出问题卡片等待你回复",
                        on_question_switch.into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "错误",
                        "会话出错或流连接中断",
                        on_error_switch.into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "子会话",
                        "派出的子会话完成或出错时提醒",
                        on_sub_sessions_switch.into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "插件",
                        "插件发出的通知，标题会注明来源插件",
                        on_plugins_switch.into_any_element(),
                        cx,
                    ),
                ],
                cx,
            ))
            .child(settings_group(
                "系统通知",
                Some("macOS 打包签名后走 UNUserNotificationCenter；裸二进制自动降级为应用内提示"),
                vec![
                    setting_row(
                        "启用系统通知",
                        "总开关；关闭后所有通知只在应用内展示",
                        enable_switch.into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "静默模式",
                        "保留通知横幅但不出提示音",
                        silent_switch.into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "点击通知时唤起主窗口",
                        "点击通知横幅后把 Melody Alpha 带到最前",
                        activate_switch.into_any_element(),
                        cx,
                    ),
                ],
                cx,
            ))
            .child(settings_group(
                "通知权限与环境",
                Some("用于排查「为什么没有弹出通知」"),
                vec![
                    setting_row(
                        "通知后端",
                        "当前平台使用的系统通知实现",
                        div()
                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                            .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                            .child(platform)
                            .into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "Bundle 就绪状态",
                        "UNUserNotificationCenter 强制要求 .app 打包并完成签名",
                        bundle_value,
                        cx,
                    ),
                    setting_row(
                        "权限状态",
                        "首次发送会触发系统授权弹窗",
                        div()
                            .text_size(px(SETTINGS_ROW_FONT_SIZE))
                            .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                            .child(permission)
                            .into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "最近一次结果",
                        "包含是否降级以及降级原因",
                        animated_fade(
                            last_result_id,
                            motion_enabled,
                            div()
                                .text_size(px(SETTINGS_ROW_FONT_SIZE))
                                .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                                .max_w(px(280.))
                                .child(last_line),
                        ),
                        cx,
                    ),
                ],
                cx,
            ))
            .when_some(failure_detail, |this, detail| {
                this.child(animated_fade(
                    transition_id("notification-failure-detail", &detail, 0),
                    motion_enabled,
                    hint_line(format!("投递失败详情：{detail}"), warning),
                ))
            })
    }
}
