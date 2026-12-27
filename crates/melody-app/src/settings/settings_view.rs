//! 设置总入口：右侧圆角主卡片里的设置内容。
//!
//! 页面切换由左侧设置侧栏驱动（见 [`crate::shell::sidebar`]）：
//! `ShellView` 收到 [`crate::settings::SettingsEntry`] 后调用
//! [`SettingsView::set_entry`]，这里只负责渲染当前页。
//!
//! - 全部静态入口均已落地：常规（[`super::general_page`]）、外观
//!   （[`super::appearance_page`]）、对话（[`super::chat_page`]）、Agents（[`super::agents_page`]）、
//!   通知（[`super::notification_page`]）、布局与标签页（[`super::layout_page`]）、
//!   MCP 服务器（[`super::mcp_page`]）、
//!   快捷键（[`super::shortcuts_page`]）、工作流（[`super::workflows_page`]）、
//!   关于（[`super::about_page`]）、配置导入导出（[`super::config_io_page`]）、
//!   重置与清理（[`super::reset_page`]）；
//! - 插件分组只剩「按 `SettingField` 自动生成的插件子页」：插件本身的启停与
//!   市场浏览在独立的一级「插件中心」（[`crate::shell::ShellRoute::PluginHub`]）。

use gpui_kit::component::{v_flex, ActiveTheme as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use std::collections::HashMap;

use crate::app_state::AppState;
use crate::motion::{animated_enter_flow, transition_id};
use crate::plugins::pages::{PluginCenter, PluginSettingsPage};
use crate::settings::about_page::AboutPage;
use crate::settings::agents_page::AgentsPage;
use crate::settings::appearance_page::AppearancePage;
use crate::settings::chat_page::ChatPage;
use crate::settings::config_io_page::ConfigIoPage;
use crate::settings::general_page::GeneralPage;
use crate::settings::layout_page::LayoutPage;
use crate::settings::mcp_page::McpPage;
use crate::settings::notification_page::NotificationPage;
use crate::settings::preview_page::PreviewPage;
use crate::settings::reset_page::ResetPage;
use crate::settings::shortcuts_page::ShortcutsPage;
use crate::settings::workflows_page::WorkflowsPage;
use crate::settings::{SettingsEntry, SidebarWidthHandler};
use crate::theme_bridge;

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
    chat: Entity<ChatPage>,
    agents: Entity<AgentsPage>,
    mcp: Entity<McpPage>,
    notifications: Entity<NotificationPage>,
    layout: Entity<LayoutPage>,
    shortcuts: Entity<ShortcutsPage>,
    preview: Entity<PreviewPage>,
    workflows: Entity<WorkflowsPage>,
    about: Entity<AboutPage>,
    /// 按插件 id 缓存的设置子页（首次进入时创建）。
    plugin_settings: HashMap<String, Entity<PluginSettingsPage>>,
    plugin_center: Entity<PluginCenter>,
    config_io: Entity<ConfigIoPage>,
    reset: Entity<ResetPage>,
}

impl SettingsView {
    /// 构造已落地页，并默认停在「外观」。
    pub fn new(
        app_state: Entity<AppState>,
        plugin_center: Entity<PluginCenter>,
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
        let chat = {
            let app_state = app_state.clone();
            cx.new(|cx| ChatPage::new(app_state, window, cx))
        };
        let agents = {
            let app_state = app_state.clone();
            cx.new(|cx| AgentsPage::new(app_state, window, cx))
        };
        let mcp = {
            let app_state = app_state.clone();
            cx.new(|cx| McpPage::new(app_state, cx))
        };
        let notifications = {
            let app_state = app_state.clone();
            cx.new(|cx| NotificationPage::new(app_state, cx))
        };
        // 布局页与重置页共用同一条侧栏宽度回调，都是 `Rc`，克隆后各持一份。
        let layout_sidebar_width = set_sidebar_width.clone();
        let layout = {
            let app_state = app_state.clone();
            cx.new(|cx| LayoutPage::new(app_state, layout_sidebar_width, window, cx))
        };
        let shortcuts = {
            let app_state = app_state.clone();
            cx.new(|cx| ShortcutsPage::new(app_state, window, cx))
        };
        let preview = {
            let app_state = app_state.clone();
            cx.new(|cx| PreviewPage::new(app_state, cx))
        };
        let workflows = {
            let app_state = app_state.clone();
            cx.new(|cx| WorkflowsPage::new(app_state, cx))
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
            cx.new(|cx| ResetPage::new(app_state, set_sidebar_width, cx))
        };
        Self {
            app_state,
            entry: SettingsEntry::default(),
            generation: 0,
            general,
            appearance,
            chat,
            agents,
            mcp,
            notifications,
            layout,
            shortcuts,
            preview,
            workflows,
            about,
            plugin_settings: HashMap::new(),
            plugin_center,
            config_io,
            reset,
        }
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
    ///
    /// 进入「Agents」时主动做一次真实 PATH 检测：侧栏点击、命令面板与外部入口
    /// 都走这里，用户看到的始终是本机当前状态。
    pub fn set_entry(&mut self, entry: SettingsEntry, cx: &mut Context<Self>) {
        if let SettingsEntry::PluginSettings { id, .. } = &entry {
            let _ = self.plugin_settings_page(id, cx);
        }
        if entry == SettingsEntry::Agents {
            self.agents
                .update(cx, |page, cx| page.refresh_detection(cx));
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
            SettingsEntry::Chat => self.chat.clone().into_any_element(),
            SettingsEntry::Agents => self.agents.clone().into_any_element(),
            SettingsEntry::McpServers => self.mcp.clone().into_any_element(),
            SettingsEntry::Workflows => self.workflows.clone().into_any_element(),
            SettingsEntry::Notifications => self.notifications.clone().into_any_element(),
            SettingsEntry::LayoutAndTabs => self.layout.clone().into_any_element(),
            SettingsEntry::Shortcuts => self.shortcuts.clone().into_any_element(),
            SettingsEntry::Preview => self.preview.clone().into_any_element(),
            SettingsEntry::About => self.about.clone().into_any_element(),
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
        let typography = theme_bridge::typography(self.app_state.read(cx).appearance());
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
                            .text_size(px(typography.title_size))
                            .line_height(px(typography.title_size * 1.2))
                            .font_weight(FontWeight(typography.weight_semibold))
                            .child(entry.title()),
                    )
                    .child(
                        div()
                            .text_size(px(typography.small_size))
                            .line_height(px(18.))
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
