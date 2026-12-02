//! 设置总入口：右侧圆角主卡片里的设置内容。
//!
//! 页面切换由左侧设置侧栏驱动（见 [`crate::shell::sidebar`]）：
//! `ShellView` 收到 [`crate::settings::SettingsEntry`] 后调用
//! [`SettingsView::set_entry`]，这里只负责渲染当前页。
//!
//! - 已落地页：常规（[`super::general_page`]）、外观
//!   （[`super::appearance_page`]）、通知（[`super::notification_page`]）、
//!   布局与标签页（[`super::layout_page`]）、快捷键（[`super::shortcuts_page`]）、
//!   关于（[`super::about_page`]）；
//! - 未落地页：显示 [`SettingsEntry::placeholder_hint`] 的中文占位说明，
//!   不提前实现后续 Wave 的功能。

use gpui_kit::component::{v_flex, ActiveTheme as _, Icon, IconName, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app_state::AppState;
use crate::motion::{animated_enter_flow, transition_id};
use crate::settings::about_page::AboutPage;
use crate::settings::appearance_page::AppearancePage;
use crate::settings::general_page::GeneralPage;
use crate::settings::layout_page::LayoutPage;
use crate::settings::notification_page::NotificationPage;
use crate::settings::shortcuts_page::ShortcutsPage;
use crate::settings::{
    LayoutLockHandler, SettingsEntry, SidebarWidthHandler, WorkspaceLayoutResetHandler,
};

/// 主卡片内的左右内边距。
const PAGE_PADDING_X: Pixels = px(24.);

/// 设置页容器。
pub struct SettingsView {
    app_state: Entity<AppState>,
    entry: SettingsEntry,
    /// 子页切换代次：入场动画的 `ElementId` 一环。
    ///
    /// 只有真的换了子页才自增，因此同一页里的输入、勾选、窗口失焦
    /// 都不会让入场动画重播。
    generation: u64,
    general: Entity<GeneralPage>,
    appearance: Entity<AppearancePage>,
    notifications: Entity<NotificationPage>,
    layout: Entity<LayoutPage>,
    shortcuts: Entity<ShortcutsPage>,
    about: Entity<AboutPage>,
}

impl SettingsView {
    /// 构造已落地页，并默认停在「外观」。
    pub fn new(
        app_state: Entity<AppState>,
        reset_workspace_layout: WorkspaceLayoutResetHandler,
        lock_layout: LayoutLockHandler,
        set_sidebar_width: SidebarWidthHandler,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let general = {
            let app_state = app_state.clone();
            cx.new(|cx| GeneralPage::new(app_state, cx))
        };
        let appearance = {
            let app_state = app_state.clone();
            cx.new(|cx| AppearancePage::new(app_state, window, cx))
        };
        let notifications = {
            let app_state = app_state.clone();
            cx.new(|cx| NotificationPage::new(app_state, cx))
        };
        let layout = {
            let app_state = app_state.clone();
            cx.new(|cx| {
                LayoutPage::new(
                    app_state,
                    reset_workspace_layout,
                    lock_layout,
                    set_sidebar_width,
                    window,
                    cx,
                )
            })
        };
        let shortcuts = {
            let app_state = app_state.clone();
            cx.new(|cx| ShortcutsPage::new(app_state, window, cx))
        };
        let about = {
            let app_state = app_state.clone();
            cx.new(|cx| AboutPage::new(app_state, cx))
        };

        Self {
            app_state,
            entry: SettingsEntry::default(),
            generation: 0,
            general,
            appearance,
            notifications,
            layout,
            shortcuts,
            about,
        }
    }

    /// 切换设置页。
    pub fn set_entry(&mut self, entry: SettingsEntry, cx: &mut Context<Self>) {
        if self.entry == entry {
            return;
        }
        self.entry = entry;
        self.generation = self.generation.wrapping_add(1);
        cx.notify();
    }

    /// 尚未落地页面的中文占位内容。
    fn render_placeholder(&self, entry: SettingsEntry, cx: &App) -> AnyElement {
        let theme = cx.theme();

        v_flex()
            .id(crate::workspace::element_id(
                "settings-placeholder",
                entry.key(),
            ))
            .w_full()
            .items_center()
            .gap(px(8.))
            .py(px(48.))
            .child(
                Icon::new(IconName::Info)
                    .size_8()
                    .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(entry.placeholder_hint()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("已开放：常规、外观、通知、布局与标签页、快捷键、关于。"),
            )
            .into_any_element()
    }

    /// 当前页的内容。
    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.entry.is_implemented() {
            return self.render_placeholder(self.entry, cx);
        }
        match self.entry {
            SettingsEntry::General => self.general.clone().into_any_element(),
            SettingsEntry::Appearance => self.appearance.clone().into_any_element(),
            SettingsEntry::Notifications => self.notifications.clone().into_any_element(),
            SettingsEntry::LayoutAndTabs => self.layout.clone().into_any_element(),
            SettingsEntry::Shortcuts => self.shortcuts.clone().into_any_element(),
            SettingsEntry::About => self.about.clone().into_any_element(),
            other => self.render_placeholder(other, cx),
        }
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entry = self.entry;
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        // 关于页自己居中排版，其余页左对齐。
        let centered = entry == SettingsEntry::About;
        let motion_enabled = !self.app_state.read(cx).reduce_motion();

        // 子页切换的入场动画：id = 子页 key + 切换代次。
        let body = animated_enter_flow(
            transition_id("settings-body", entry.key(), self.generation),
            motion_enabled,
            self.render_body(cx),
        );

        v_flex()
            .id("settings-view")
            .size_full()
            .min_h_0()
            .child(
                v_flex()
                    .w_full()
                    .flex_shrink_0()
                    .gap(px(3.))
                    .px(PAGE_PADDING_X)
                    .pt(px(20.))
                    .pb(px(14.))
                    .when(centered, |this| this.items_center())
                    .child(
                        div()
                            .text_size(px(24.))
                            .font_semibold()
                            .child(entry.title()),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .child(entry.page_description()),
                    ),
            )
            .child(
                v_flex()
                    .id("settings-content")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(PAGE_PADDING_X)
                    .pb(px(28.))
                    .when(centered, |this| this.items_center())
                    .child(body),
            )
    }
}
