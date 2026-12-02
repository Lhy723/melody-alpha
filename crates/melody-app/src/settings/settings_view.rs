//! 设置总入口：右侧圆角主卡片里的设置内容。
//!
//! 页面切换由左侧设置侧栏驱动（见 [`crate::shell::sidebar`]）：
//! `ShellView` 收到 [`crate::settings::SettingsEntry`] 后调用
//! [`SettingsView::set_entry`]，这里只负责渲染当前页。
//!
//! - 全部 8 个入口均已落地：常规（[`super::general_page`]）、外观
//!   （[`super::appearance_page`]）、通知（[`super::notification_page`]）、
//!   布局与标签页（[`super::layout_page`]）、快捷键（[`super::shortcuts_page`]）、
//!   关于（[`super::about_page`]）、配置导入导出（[`super::config_io_page`]）、
//!   重置与清理（[`super::reset_page`]）。

use gpui_kit::component::{v_flex, ActiveTheme as _, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use std::{collections::HashMap, rc::Rc};

use crate::app_state::AppState;
use crate::motion::{animated_enter_flow, transition_id};
use crate::plugins::pages::{OpenPluginPage, PluginCenter, PluginManagerPage, PluginSettingsPage};
use crate::settings::about_page::AboutPage;
use crate::settings::appearance_page::AppearancePage;
use crate::settings::config_io_page::ConfigIoPage;
use crate::settings::general_page::GeneralPage;
use crate::settings::layout_page::LayoutPage;
use crate::settings::notification_page::NotificationPage;
use crate::settings::reset_page::ResetPage;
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
    plugins: Entity<PluginManagerPage>,
    /// 按插件 id 缓存的设置子页（首次进入时创建）。
    plugin_settings: HashMap<String, Entity<PluginSettingsPage>>,
    plugin_center: Entity<PluginCenter>,
    config_io: Entity<ConfigIoPage>,
    reset: Entity<ResetPage>,
}

impl SettingsView {
    /// 构造已落地页，并默认停在「外观」。
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        app_state: Entity<AppState>,
        plugin_center: Entity<PluginCenter>,
        on_open_plugin_page: OpenPluginPage,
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
        // 布局页与重置页共用同一对壳层回调，都是 `Rc`，克隆后各持一份。
        let layout_reset = reset_workspace_layout.clone();
        let layout_sidebar_width = set_sidebar_width.clone();
        let layout = {
            let app_state = app_state.clone();
            cx.new(|cx| {
                LayoutPage::new(
                    app_state,
                    layout_reset,
                    lock_layout,
                    layout_sidebar_width,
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
        let config_io = {
            let app_state = app_state.clone();
            cx.new(|cx| ConfigIoPage::new(app_state, window, cx))
        };
        let reset = {
            let app_state = app_state.clone();
            cx.new(|cx| ResetPage::new(app_state, reset_workspace_layout, set_sidebar_width, cx))
        };
        // 插件管理页：打开插件页面跳回 Icon Rail，打开设置子页由本视图自己切页。
        let settings_center = plugin_center.clone();
        let plugins = {
            let center = plugin_center.clone();
            let on_open_page = on_open_plugin_page.clone();
            let on_open_settings: crate::plugins::pages::OpenPluginSettings = {
                let view = cx.weak_entity();
                Rc::new(move |plugin_id, _window, cx| {
                    let _ = view.update(cx, |view: &mut SettingsView, cx| {
                        view.open_plugin_settings(plugin_id, cx);
                    });
                })
            };
            cx.new(move |cx| PluginManagerPage::new(center, on_open_page, on_open_settings, cx))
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
            plugins,
            plugin_settings: HashMap::new(),
            plugin_center: settings_center,
            config_io,
            reset,
        }
    }

    /// 切到某个插件的设置子页（不存在时先创建）。
    fn open_plugin_settings(&mut self, plugin_id: &str, cx: &mut Context<Self>) {
        let Some(page) = self.plugin_settings_page(plugin_id, cx) else {
            return;
        };
        let name = self
            .plugin_center
            .read(cx)
            .host()
            .plugin(plugin_id)
            .map(|plugin| plugin.manifest.name.clone())
            .unwrap_or_else(|| plugin_id.to_string());
        self.entry = SettingsEntry::PluginSettings {
            id: plugin_id.to_string(),
            name,
        };
        let _ = page;
        self.generation = self.generation.wrapping_add(1);
        cx.notify();
    }

    fn plugin_settings_page(
        &mut self,
        plugin_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<Entity<PluginSettingsPage>> {
        if let Some(page) = self.plugin_settings.get(plugin_id) {
            return Some(page.clone());
        }
        self.plugin_center.read(cx).host().plugin(plugin_id)?;
        let center = self.plugin_center.clone();
        let page = cx.new(|cx| PluginSettingsPage::new(plugin_id.to_string(), center, cx));
        self.plugin_settings
            .insert(plugin_id.to_string(), page.clone());
        Some(page)
    }

    /// 当前设置入口（侧栏高亮与标题都以它为准，避免壳层再存一份）。
    pub fn entry(&self) -> &SettingsEntry {
        &self.entry
    }

    /// 切换设置页。
    pub fn set_entry(&mut self, entry: SettingsEntry, cx: &mut Context<Self>) {
        if let SettingsEntry::PluginSettings { id, .. } = &entry {
            let _ = self.plugin_settings_page(id, cx);
        }
        if self.entry == entry {
            return;
        }
        self.entry = entry;
        self.generation = self.generation.wrapping_add(1);
        cx.notify();
    }

    /// 当前页的内容。
    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        match &self.entry {
            SettingsEntry::General => self.general.clone().into_any_element(),
            SettingsEntry::Appearance => self.appearance.clone().into_any_element(),
            SettingsEntry::Notifications => self.notifications.clone().into_any_element(),
            SettingsEntry::LayoutAndTabs => self.layout.clone().into_any_element(),
            SettingsEntry::Shortcuts => self.shortcuts.clone().into_any_element(),
            SettingsEntry::About => self.about.clone().into_any_element(),
            SettingsEntry::Plugins => self.plugins.clone().into_any_element(),
            SettingsEntry::PluginSettings { id, .. } => self
                .plugin_settings
                .get(id)
                .map(|page| page.clone().into_any_element())
                .unwrap_or_else(|| {
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .child("插件设置页不可用")
                        .into_any_element()
                }),
            SettingsEntry::ConfigImportExport => self.config_io.clone().into_any_element(),
            SettingsEntry::ResetAndCleanup => self.reset.clone().into_any_element(),
        }
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entry = self.entry.clone();
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        // 关于页自己居中排版，其余页左对齐。
        let centered = entry == SettingsEntry::About;
        let motion_enabled = !self.app_state.read(cx).reduce_motion();

        // 子页切换的入场动画：id = 子页 key + 切换代次。
        let body = animated_enter_flow(
            transition_id("settings-body", &entry.key(), self.generation),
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
