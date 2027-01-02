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
use std::time::Instant;

use crate::app_state::AppState;
use crate::motion::{ease_out_quint, InterruptibleTransition, DURATION_LG};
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
use crate::settings::reset_page::ResetPage;
use crate::settings::shortcuts_page::ShortcutsPage;
use crate::settings::workflows_page::WorkflowsPage;
use crate::settings::{
    SettingsEntry, SidebarWidthHandler, SETTINGS_PAGE_MAX_WIDTH, SETTINGS_PAGE_PADDING_BOTTOM,
    SETTINGS_PAGE_PADDING_TOP, SETTINGS_PAGE_PADDING_X, SETTINGS_SECTION_HEADER_BOTTOM,
};
use crate::theme_bridge;

/// 设置页容器。
pub struct SettingsView {
    app_state: Entity<AppState>,
    entry: SettingsEntry,
    /// 切换方向（向下 +1.0 / 向上 -1.0，按侧栏顺序）。
    entry_dir: f32,
    /// 待启动入场动画（在 `render` 首帧按 `Instant::now()` 起跑，避免首帧跳变）。
    enter_dirty: bool,
    /// 入场进度（`ease_out_quint` + `DURATION_LG`，对齐 Kettu `--ease: var(--ease-out-quint)`）。
    enter_t: InterruptibleTransition,
    general: Entity<GeneralPage>,
    appearance: Entity<AppearancePage>,
    chat: Entity<ChatPage>,
    agents: Entity<AgentsPage>,
    _agents_observation: Subscription,
    mcp: Entity<McpPage>,
    notifications: Entity<NotificationPage>,
    layout: Entity<LayoutPage>,
    shortcuts: Entity<ShortcutsPage>,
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
        let _agents_observation = cx.observe(&agents, |_, _, cx| cx.notify());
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
            entry_dir: 1.0,
            enter_dirty: false,
            enter_t: InterruptibleTransition::new(1.0, DURATION_LG),
            general,
            appearance,
            chat,
            agents,
            _agents_observation,
            mcp,
            notifications,
            layout,
            shortcuts,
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
        self.entry_dir = if Self::entry_order(&entry) >= Self::entry_order(&self.entry) {
            1.0
        } else {
            -1.0
        };
        self.entry = entry;
        self.enter_dirty = true;
        cx.notify();
    }

    /// 侧栏顺序索引，用于确定子页切换的垂直方向。
    fn entry_order(entry: &SettingsEntry) -> usize {
        match entry {
            SettingsEntry::General => 0,
            SettingsEntry::Appearance => 1,
            SettingsEntry::LayoutAndTabs => 2,
            SettingsEntry::Chat => 3,
            SettingsEntry::Notifications => 4,
            SettingsEntry::Shortcuts => 5,
            SettingsEntry::Agents => 6,
            SettingsEntry::McpServers => 7,
            SettingsEntry::Workflows => 8,
            SettingsEntry::PluginSettings { .. } => 9,
            SettingsEntry::ConfigImportExport => 10,
            SettingsEntry::ResetAndCleanup => 11,
            SettingsEntry::About => 12,
        }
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entry = self.entry.clone();
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let typography = theme_bridge::typography(self.app_state.read(cx).appearance());
        let motion_enabled = crate::motion::motion_enabled(cx);
        let now = Instant::now();
        if self.enter_dirty {
            self.enter_dirty = false;
            if motion_enabled {
                self.enter_t.set_immediate(0.0);
                self.enter_t.retarget(1.0, now, false);
            } else {
                self.enter_t.set_immediate(1.0);
            }
        }
        if self.enter_t.is_running(now) {
            window.request_animation_frame();
        }
        let progress = if motion_enabled {
            self.enter_t.value_at_eased(now, ease_out_quint)
        } else {
            1.0
        };
        let opacity = 0.22 + 0.78 * progress;
        let offset_y = 8.0 * self.entry_dir * (1.0 - progress);
        let hide_header = entry == SettingsEntry::Agents && self.agents.read(cx).in_detail_view();
        let body = self.render_body(cx);

        // 对齐 Kettu `.kettu-settings__body`：全部页面统一 `max-width: 640px`
        // 居中列、左对齐页头与卡片，标题 + 副标题 + 卡片作为整体平滑进入。
        let sheet = v_flex()
            .id(SharedString::from(format!(
                "settings-sheet-{}",
                entry.key()
            )))
            .w_full()
            .max_w(SETTINGS_PAGE_MAX_WIDTH)
            .when(motion_enabled && self.enter_t.is_running(now), |this| {
                this.opacity(opacity).relative().top(px(offset_y))
            })
            .when(!hide_header, |this| {
                this.child(
                    v_flex()
                        .w_full()
                        .flex_shrink_0()
                        .gap(px(4.))
                        .pb(SETTINGS_SECTION_HEADER_BOTTOM)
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
            })
            .child(body);

        v_flex().id("settings-view").size_full().min_h_0().child(
            v_flex()
                .id("settings-content")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .items_center()
                .px(SETTINGS_PAGE_PADDING_X)
                .pt(SETTINGS_PAGE_PADDING_TOP)
                .pb(SETTINGS_PAGE_PADDING_BOTTOM)
                .child(sheet),
        )
    }
}
