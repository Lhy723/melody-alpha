//! 「对话」设置页。
//!
//! 宽度只有两档（默认 880px 居中 / 铺满主区），两个展开开关决定「从历史恢复」
//! 以及「回合结束后」的折叠默认值。改动即时写 `AppState`（内部防抖落盘），不设
//! 保存按钮。

use gpui_kit::component::{switch::Switch, v_flex};
use gpui_kit::*;
use melody_core::ChatSettings;

use crate::app_state::AppState;
use crate::settings::{setting_row, settings_group, SETTINGS_PAGE_GAP};

/// 对话设置页。
pub struct ChatPage {
    app_state: Entity<AppState>,
    _subscriptions: Vec<Subscription>,
}

impl ChatPage {
    /// 构造对话页。
    pub fn new(app_state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![cx.observe_in(&app_state, window, |_, _, _, cx| cx.notify())];
        Self {
            app_state,
            _subscriptions: subscriptions,
        }
    }

    /// 修改设置并落盘。
    fn update_settings(&mut self, change: impl FnOnce(&mut ChatSettings), cx: &mut Context<Self>) {
        let mut settings = self.app_state.read(cx).chat_settings();
        change(&mut settings);
        self.app_state
            .update(cx, |state, cx| state.set_chat_settings(settings, cx));
    }

    fn render_switch(
        id: &'static str,
        checked: bool,
        tooltip: &'static str,
        change: impl Fn(&mut ChatSettings, bool) + 'static,
        cx: &mut Context<Self>,
    ) -> Switch {
        let page = cx.entity().downgrade();
        Switch::new(id)
            .checked(checked)
            .tooltip(tooltip)
            .on_change(move |checked, _, cx| {
                let checked = *checked;
                let change = &change;
                let _ = page.update(cx, |page, cx| {
                    page.update_settings(|settings| change(settings, checked), cx);
                });
            })
    }
}

impl Render for ChatPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.app_state.read(cx).chat_settings();
        let full_width_switch = Self::render_switch(
            "chat-full-width",
            settings.full_width,
            "开启后对话列铺满主区；关闭时固定 880px 居中",
            |settings, checked| settings.full_width = checked,
            cx,
        );
        let thinking_switch = Self::render_switch(
            "chat-thinking-expanded",
            settings.thinking_expanded,
            "开启后，从历史和回合结束的思考块保持展开",
            |settings, checked| settings.thinking_expanded = checked,
            cx,
        );
        let tool_switch = Self::render_switch(
            "chat-tool-expanded",
            settings.tool_expanded,
            "开启后，工具调用卡片默认显示参数与结果",
            |settings, checked| settings.tool_expanded = checked,
            cx,
        );
        let page = v_flex()
            .id("chat-page")
            .w_full()
            .gap(SETTINGS_PAGE_GAP)
            .child(settings_group(
                "对话区域",
                Some("只改变对话列在窗口里的宽度，不改窗口大小"),
                vec![setting_row(
                    "全宽对话",
                    "关闭时固定 880 px 居中；开启后铺满主区（两侧留 24 px 边距）",
                    full_width_switch.into_any_element(),
                    cx,
                )],
                cx,
            ))
            .child(settings_group(
                "默认展开",
                Some("只影响之后新建的块；手动折叠 / 展开始终优先"),
                vec![
                    setting_row(
                        "思维链展开",
                        "历史里的思考内容默认展开",
                        thinking_switch.into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "工具调用展开",
                        "工具卡片默认展开参数与结果",
                        tool_switch.into_any_element(),
                        cx,
                    ),
                ],
                cx,
            ));
        // 布局测试用：仅在 test 构建记录边界（与工作台的 `probe` 同一做法）。
        #[cfg(test)]
        let page = page.debug_selector(|| "chat-page".to_string());
        page
    }
}
