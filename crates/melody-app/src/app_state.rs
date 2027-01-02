//! 全局应用状态。
//!
//! `AppState` 是壳层与配置持久化之间的唯一桥接：视图只读它、只把用户操作
//! 交回它，磁盘写入的时机（防抖）也由它统一管理。

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::*;
use melody_core::{
    apply_sidebar_width, clamp_sidebar_width, sanitize_window_bounds, AgentSettings, AppConfig,
    AppearanceSettings, ChatSettings, ConfigError, ConfigStore, DisplayWorkArea, LayoutSettings,
    NotificationSettings, PluginError, PluginsSettings, UpdateChannel, WindowBoundsConfig,
};
use melody_engine::{AgentSummary, AgentUpdate, EngineCmd};

/// 侧边栏宽度写盘防抖时长：拖动结束后静置这么久才落盘。
pub const SAVE_DEBOUNCE: Duration = Duration::from_millis(400);

/// 当前已连接显示器的**可见工作区**快照（逻辑像素，已扣除菜单栏与 Dock）。
///
/// 窗口几何的钳制是 `melody-core` 里的纯函数，这里只负责把平台的
/// `PlatformDisplay` 转成最小的纯数据，绝不在 UI 线程里算几何。
/// 尺寸非法或拿不到显示器时返回空列表，调用方据此退回居中打开。
pub fn display_work_areas(cx: &App) -> Vec<DisplayWorkArea> {
    cx.displays()
        .iter()
        .filter_map(|display| {
            let bounds = display.visible_bounds();
            DisplayWorkArea::new(
                bounds.origin.x.as_f32(),
                bounds.origin.y.as_f32(),
                bounds.size.width.as_f32(),
                bounds.size.height.as_f32(),
            )
        })
        .collect()
}

/// 把持久化的窗口几何转成 GPUI 的 [`WindowBounds`]。
fn window_bounds_from_config(bounds: WindowBoundsConfig) -> WindowBounds {
    let inner = Bounds::new(
        point(px(bounds.x), px(bounds.y)),
        size(px(bounds.width), px(bounds.height)),
    );
    if bounds.maximized {
        WindowBounds::Maximized(inner)
    } else {
        WindowBounds::Windowed(inner)
    }
}

/// 启动时的窗口几何：优先恢复上次退出时的位置与尺寸。
///
/// 恢复前必须经过 [`sanitize_window_bounds`] 的多屏安全钳制：外接屏拔掉、
/// 分辨率变化或配置里的坐标越界时，宁可回到可见区域（或直接居中），
/// 也不能把窗口恢复到屏幕之外。
pub fn initial_window_bounds(
    config: &AppConfig,
    min_size: Size<Pixels>,
    initial_size: Size<Pixels>,
    cx: &App,
) -> WindowBounds {
    let areas = display_work_areas(cx);
    let restored = sanitize_window_bounds(
        config.layout.window_bounds,
        min_size.width.as_f32(),
        min_size.height.as_f32(),
        &areas,
    );

    match restored {
        Some(bounds) => {
            tracing::debug!(
                x = bounds.x,
                y = bounds.y,
                width = bounds.width,
                height = bounds.height,
                maximized = bounds.maximized,
                displays = areas.len(),
                "恢复上次退出时的窗口几何"
            );
            window_bounds_from_config(bounds)
        }
        None => {
            tracing::debug!("没有可恢复的窗口几何，居中打开");
            WindowBounds::centered(None, initial_size, cx)
        }
    }
}

/// 读取当前窗口几何，转成可直接落盘的配置。
///
/// 全屏时保存的是「全屏前的还原尺寸」而不是铺满屏幕后的尺寸，并且不会
/// 把 `fullscreen` 记成最大化——下次启动仍然按窗口模式打开。
pub fn window_bounds_snapshot(window: &Window) -> Option<WindowBoundsConfig> {
    let inner = window.window_bounds().get_bounds();
    let snapshot = WindowBoundsConfig {
        x: inner.origin.x.as_f32(),
        y: inner.origin.y.as_f32(),
        width: inner.size.width.as_f32(),
        height: inner.size.height.as_f32(),
        maximized: window.is_maximized(),
    };
    snapshot.is_valid().then_some(snapshot)
}

/// 受管安装的界面状态（设置页只读）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum AgentInstallState {
    /// 没有进行中的操作。
    #[default]
    Idle,
    /// 正在装。
    Running,
    /// 装好了（版本）。
    Done(String),
    /// 失败原因。
    Failed(String),
}

/// 应用级状态。
pub struct AppState {
    store: ConfigStore,
    config: AppConfig,
    /// 工作台最近一次收到的 Agent 目录快照（设置页只读缓存，不落盘）。
    agent_catalog: Vec<AgentSummary>,
    /// 引擎命令通道的转发闭包；工作台启动引擎后注入。
    engine_commands: Option<Arc<dyn Fn(EngineCmd) + Send + Sync>>,
    /// 每个 Agent 的安装状态（只在内存里）。
    agent_installs: std::collections::HashMap<String, AgentInstallState>,
    /// registry 上可更新的版本（`agent_id` → `latest`，只在内存里）。
    agent_updates: std::collections::HashMap<String, String>,
    /// 操作系统辅助功能「减弱动态效果」状态（只在内存里，不写入用户配置）。
    system_reduce_motion: bool,
    save_generation: u64,
    pending_save: Option<Task<()>>,
}
impl AppState {
    /// 用已加载的配置构造状态。
    pub fn new(store: ConfigStore, config: AppConfig) -> Self {
        tracing::debug!(
            sidebar_width = config.layout.sidebar_width,
            sidebar_collapsed = config.layout.sidebar_collapsed,
            vibrancy = config.appearance.sidebar_vibrancy,
            config_root = %store.root().display(),
            "已载入应用配置"
        );

        Self {
            store,
            config,
            agent_catalog: Vec::new(),
            engine_commands: None,
            agent_installs: std::collections::HashMap::new(),
            agent_updates: std::collections::HashMap::new(),
            system_reduce_motion: false,
            save_generation: 0,
            pending_save: None,
        }
    }

    /// 当前外观设置。
    pub fn appearance(&self) -> &AppearanceSettings {
        &self.config.appearance
    }

    /// 当前配置的完整快照（配置导入导出页序列化用）。
    ///
    /// 磁盘写入仍然是 `AppState` 的唯一职责：页面只拿快照做展示 / 序列化，
    /// 不直接碰 `ConfigStore`。
    pub fn config_snapshot(&self) -> AppConfig {
        self.config.clone()
    }

    /// `config.json` 的完整路径。
    pub fn config_path(&self) -> std::path::PathBuf {
        self.store.config_path()
    }

    /// 配置根目录（清理备份文件时要用）。
    pub fn config_root(&self) -> std::path::PathBuf {
        self.store.root().to_path_buf()
    }

    /// 用一份外部配置整体替换当前配置（导入 / 恢复出厂设置）。
    ///
    /// 先 `normalize()` 钳制越界字段再覆盖内存配置，然后走常规的防抖写盘：
    /// 非法或越界的输入不会原样落盘。主题 / 毛玻璃 / 侧栏等视图侧同步由调用方
    /// 负责（见设置页的 `apply_appearance`）。
    pub fn replace_config(&mut self, mut config: AppConfig, cx: &mut Context<Self>) {
        config.normalize();
        self.config = config;
        crate::motion::sync_reduce_motion(
            cx,
            self.config.appearance.reduce_motion,
            self.system_reduce_motion,
        );
        self.schedule_save(cx);
        cx.notify();
    }

    /// 只重置布局分组（其余分组保持不变）。
    ///
    /// 这里只重置 `LayoutSettings`（侧栏宽度 / 折叠状态等；旧配置里的 Dock 与
    /// 视图模式字段一并回到默认值，但宿主已经不再读取）；视图侧的侧栏同步
    /// 由调用方完成，避免 `AppState` 反向持有壳层实体。
    pub fn reset_layout_settings(&mut self, cx: &mut Context<Self>) {
        self.config.layout = LayoutSettings::default();
        self.schedule_save(cx);
        cx.notify();
    }

    /// 用新的外观设置替换当前值（自动修正越界字段），并安排防抖写盘。
    ///
    /// 返回外观是否真的发生了变化。
    pub fn set_appearance(
        &mut self,
        mut appearance: AppearanceSettings,
        cx: &mut Context<Self>,
    ) -> bool {
        appearance.sanitize();
        if self.config.appearance == appearance {
            return false;
        }
        self.config.appearance = appearance;
        crate::motion::sync_reduce_motion(
            cx,
            self.config.appearance.reduce_motion,
            self.system_reduce_motion,
        );
        self.schedule_save(cx);
        cx.notify();
        true
    }

    /// 用户在应用内「外观 → 减弱动态效果」里保存的开关值。
    pub fn user_reduce_motion(&self) -> bool {
        self.config.appearance.reduce_motion
    }

    /// 操作系统辅助功能「减弱动态效果」的当前探测值（不落盘）。
    pub fn system_reduce_motion(&self) -> bool {
        self.system_reduce_motion
    }

    /// 生效的「减弱动态效果」状态（应用内开关 ∥ 系统辅助功能）。
    pub fn reduce_motion(&self) -> bool {
        self.config.appearance.reduce_motion || self.system_reduce_motion
    }

    /// 同步操作系统「减弱动态效果」探测结果到内存与 GPUI 原生状态。
    pub fn set_system_reduce_motion(&mut self, value: bool, cx: &mut Context<Self>) {
        if self.system_reduce_motion == value {
            return;
        }
        self.system_reduce_motion = value;
        crate::motion::sync_reduce_motion(
            cx,
            self.config.appearance.reduce_motion,
            self.system_reduce_motion,
        );
        cx.notify();
    }

    /// 记录窗口几何并安排防抖写盘。
    ///
    /// 窗口移动 / 缩放的每一帧都会调用这里（[`SAVE_DEBOUNCE`] 静置后才真正
    /// 落盘）。存的就是平台上报的真实几何：亚像素抖动由
    /// [`WindowBoundsConfig::is_close_to`] 过滤，因此拖动过程中不会反复重置
    /// 写盘定时器；非法值（`NaN` / 非正尺寸）直接丢弃，不会污染配置。
    pub fn set_window_bounds(&mut self, bounds: WindowBoundsConfig, cx: &mut Context<Self>) {
        if !bounds.is_valid() {
            return;
        }
        if self
            .config
            .layout
            .window_bounds
            .is_some_and(|existing| existing.is_close_to(&bounds))
        {
            return;
        }

        self.config.layout.window_bounds = Some(bounds);
        tracing::debug!(
            x = bounds.x,
            y = bounds.y,
            width = bounds.width,
            height = bounds.height,
            maximized = bounds.maximized,
            "记录新的窗口几何"
        );
        self.schedule_save(cx);
    }

    /// 开 / 关「减弱动态效果」并安排防抖写盘。
    ///
    /// 这是纯外观字段，但走独立入口而不是让每个调用方先克隆整份
    /// `AppearanceSettings`：开关需要即时生效，也要立刻落盘。
    pub fn set_reduce_motion(&mut self, value: bool, cx: &mut Context<Self>) {
        if self.config.appearance.reduce_motion == value {
            return;
        }
        self.config.appearance.reduce_motion = value;
        crate::motion::sync_reduce_motion(
            cx,
            self.config.appearance.reduce_motion,
            self.system_reduce_motion,
        );
        self.schedule_save(cx);
        cx.notify();
    }

    /// 侧边栏宽度（已钳制）。
    pub fn sidebar_width(&self) -> f32 {
        clamp_sidebar_width(self.config.layout.sidebar_width)
    }

    /// 侧边栏是否折叠。
    pub fn sidebar_collapsed(&self) -> bool {
        self.config.layout.sidebar_collapsed
    }

    /// 记录新的侧边栏宽度并安排防抖写盘。
    ///
    /// 拖拽的每一帧都会调用这里，但只有静置 [`SAVE_DEBOUNCE`] 后才会真正写盘。
    pub fn set_sidebar_width(&mut self, width: f32, cx: &mut Context<Self>) {
        let width = clamp_sidebar_width(width);
        if (self.config.layout.sidebar_width - width).abs() < f32::EPSILON {
            return;
        }
        apply_sidebar_width(&mut self.config, width);
        tracing::debug!(sidebar_width = width, "记录新的侧边栏宽度");
        self.schedule_save(cx);
        // 布局设置页的宽度滑块需要在拖动过程中实时看到侧栏变化。
        cx.notify();
    }

    /// 设置侧边栏折叠状态并安排防抖写盘。
    pub fn set_sidebar_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        if self.config.layout.sidebar_collapsed == collapsed {
            return;
        }
        self.config.layout.sidebar_collapsed = collapsed;
        self.schedule_save(cx);
    }

    /// 切换侧边栏折叠状态。
    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        let collapsed = !self.config.layout.sidebar_collapsed;
        self.set_sidebar_collapsed(collapsed, cx);
    }

    /// 立即把配置写入磁盘（退出前或需要确定性落盘时使用）。
    pub fn save_now(&self) -> Result<(), ConfigError> {
        self.store.save(&self.config)
    }

    /// 原生工作台的窗口形态设置（选中项 / 抽屉）。
    pub fn workbench(&self) -> &melody_core::WorkbenchSettings {
        &self.config.workbench
    }

    /// 用一份新的工作台设置替换当前值并安排防抖写盘（自动 `normalize`）。
    pub fn set_workbench(
        &mut self,
        mut settings: melody_core::WorkbenchSettings,
        cx: &mut Context<Self>,
    ) {
        settings.sanitize();
        if self.config.workbench == settings {
            return;
        }
        self.config.workbench = settings;
        cx.notify();
        self.schedule_save(cx);
    }

    /// 通知设置（快照；发送通知前取一次，避免在后台线程里碰 GPUI 状态）。
    pub fn notification_settings(&self) -> NotificationSettings {
        self.config.notifications.clone()
    }

    /// 插件系统的启用/禁用与授权目录快照。
    ///
    /// 插件运行时（`plugins::manager::PluginHost`）只是这份配置的投影：
    /// 磁盘写盘仍然只有 `AppState` 一条路（防抖 + 原子写），避免两处各自落盘。
    pub fn plugins_settings(&self) -> &PluginsSettings {
        &self.config.plugins
    }

    /// 用一份新的插件设置替换当前值并安排防抖写盘（自动 `normalize`）。
    pub fn set_plugins_settings(&mut self, mut settings: PluginsSettings, cx: &mut Context<Self>) {
        settings.normalize();
        if self.config.plugins == settings {
            return;
        }
        self.config.plugins = settings;
        self.schedule_save(cx);
        cx.notify();
    }

    /// 启用 / 禁用一个插件并安排防抖写盘。
    pub fn set_plugin_enabled(
        &mut self,
        plugin_id: &str,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), PluginError> {
        let mut settings = self.config.plugins.clone();
        settings.set_enabled(plugin_id, enabled)?;
        self.set_plugins_settings(settings, cx);
        Ok(())
    }

    /// 不暴露给 Agent 的插件 id。
    pub fn mcp_disabled_plugins(&self) -> &[String] {
        &self.config.mcp_disabled_plugins
    }

    /// 某个插件是否允许通过 MCP 暴露给 Agent。
    pub fn is_plugin_mcp_exposed(&self, plugin_id: &str) -> bool {
        !self
            .config
            .mcp_disabled_plugins
            .iter()
            .any(|disabled| disabled == plugin_id)
    }

    /// 切换插件的 MCP 暴露状态并安排防抖写盘；返回是否发生变化。
    pub fn set_plugin_mcp_exposed(
        &mut self,
        plugin_id: &str,
        exposed: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let disabled = &mut self.config.mcp_disabled_plugins;
        let was_disabled = disabled.iter().any(|id| id == plugin_id);
        if exposed == !was_disabled {
            return false;
        }
        if exposed {
            disabled.retain(|id| id != plugin_id);
        } else if !was_disabled {
            disabled.push(plugin_id.to_string());
        }
        disabled.sort();
        disabled.dedup();
        self.schedule_save(cx);
        cx.notify();
        true
    }

    /// 切换插件在 Icon Rail 上的固定状态并安排防抖写盘。
    pub fn set_rail_plugin_pinned(
        &mut self,
        plugin_id: &str,
        pinned: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), PluginError> {
        let mut settings = self.config.plugins.clone();
        if settings.is_rail_pinned(plugin_id) == pinned {
            return Ok(());
        }
        settings.set_rail_pinned(plugin_id, pinned)?;
        self.set_plugins_settings(settings, cx);
        Ok(())
    }

    /// 把 `dragged_id` 移到 `target_id` 前 / 后并持久化完整展示顺序。
    ///
    /// `ordered_enabled_ids` 是当前有效的已启用插件序列（已按用户顺序排好）。
    /// 返回 `false` 表示无效目标或顺序未变化，配置未被触碰。
    pub fn move_rail_plugin(
        &mut self,
        ordered_enabled_ids: &[String],
        dragged_id: &str,
        target_id: &str,
        insert_after: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut settings = self.config.plugins.clone();
        if !settings.move_rail_plugin(ordered_enabled_ids, dragged_id, target_id, insert_after) {
            return false;
        }
        self.set_plugins_settings(settings, cx);
        true
    }

    /// 把插件当前 `Path` 设置项同步为 `fs` 授权根目录。
    pub fn grant_plugin_dirs(
        &mut self,
        plugin_id: &str,
        dirs: Vec<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) -> Result<(), PluginError> {
        let mut settings = self.config.plugins.clone();
        for dir in dirs {
            settings.grant_dir(plugin_id, &dir)?;
        }
        self.set_plugins_settings(settings, cx);
        Ok(())
    }

    /// 更新通知设置并安排防抖写盘。
    pub fn set_notification_settings(
        &mut self,
        settings: NotificationSettings,
        cx: &mut Context<Self>,
    ) {
        if self.config.notifications == settings {
            return;
        }
        self.config.notifications = settings;
        self.schedule_save(cx);
        cx.notify();
    }

    /// 对话偏好快照（宽度 / 默认展开）。
    pub fn chat_settings(&self) -> ChatSettings {
        self.config.chat.clone()
    }

    /// 更新对话偏好并安排防抖写盘。
    pub fn set_chat_settings(&mut self, settings: ChatSettings, cx: &mut Context<Self>) {
        if self.config.chat == settings {
            return;
        }
        self.config.chat = settings;
        self.schedule_save(cx);
        cx.notify();
    }

    /// Agent 管理设置快照（禁用 / 自定义 / 默认）。
    pub fn agents_settings(&self) -> AgentSettings {
        self.config.agents.clone()
    }

    /// 更新 Agent 管理设置并安排防抖写盘。
    pub fn set_agents_settings(&mut self, mut settings: AgentSettings, cx: &mut Context<Self>) {
        settings.sanitize();
        if self.config.agents == settings {
            return;
        }
        self.config.agents = settings;
        self.schedule_save(cx);
        cx.notify();
    }

    /// 最近一次探测到的 Agent 目录（设置页展示安装状态用）。
    pub fn agent_catalog(&self) -> &[AgentSummary] {
        &self.agent_catalog
    }

    /// 注入引擎命令转发（工作台拿到句柄后调用一次）。
    pub fn set_engine_commands(&mut self, send: Arc<dyn Fn(EngineCmd) + Send + Sync>) {
        self.engine_commands = Some(send);
    }

    /// 向引擎发一条命令；引擎尚未启动时静默丢弃。
    pub fn send_engine_command(&self, command: EngineCmd) {
        if let Some(send) = &self.engine_commands {
            send(command);
        }
    }

    /// 某个 Agent 的安装状态。
    pub fn agent_install_state(&self, agent_id: &str) -> AgentInstallState {
        self.agent_installs
            .get(agent_id)
            .cloned()
            .unwrap_or_default()
    }

    /// 某个 Agent 可更新的最新版本；没有更新（或还没查）时返回 `None`。
    pub fn agent_update(&self, agent_id: &str) -> Option<&str> {
        self.agent_updates.get(agent_id).map(String::as_str)
    }

    /// 引擎查询完 registry 后整体替换更新表。
    pub fn set_agent_updates(&mut self, updates: Vec<AgentUpdate>, cx: &mut Context<Self>) {
        self.agent_updates = updates
            .into_iter()
            .map(|update| (update.agent_id, update.latest))
            .collect();
        cx.notify();
    }

    /// 安装开始。
    pub fn set_agent_install_started(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        self.agent_installs
            .insert(agent_id.to_string(), AgentInstallState::Running);
        cx.notify();
    }

    /// 安装结束（`error` 为空表示成功）。
    pub fn set_agent_install_finished(
        &mut self,
        agent_id: &str,
        version: Option<String>,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let state = match error {
            Some(error) => AgentInstallState::Failed(error),
            None => AgentInstallState::Done(version.unwrap_or_default()),
        };
        self.agent_installs.insert(agent_id.to_string(), state);
        cx.notify();
    }

    /// 工作台收到 `Agents` 事件后回填目录缓存。
    pub fn set_agent_catalog(&mut self, agents: Vec<AgentSummary>, cx: &mut Context<Self>) {
        if self.agent_catalog == agents {
            return;
        }
        self.agent_catalog = agents;
        cx.notify();
    }

    /// 「启动时自动检查更新」开关。
    pub fn auto_check_updates(&self) -> bool {
        self.config.updater.auto_check
    }

    /// 更新「启动时自动检查更新」开关。
    pub fn set_auto_check_updates(&mut self, auto_check: bool, cx: &mut Context<Self>) {
        if self.config.updater.auto_check == auto_check {
            return;
        }
        self.config.updater.auto_check = auto_check;
        self.schedule_save(cx);
    }

    /// 更新通道。
    pub fn update_channel(&self) -> UpdateChannel {
        self.config.updater.channel_kind()
    }

    /// 切换更新通道（会安排写盘，调用方另外驱动 `UpdateController`）。
    pub fn set_update_channel(&mut self, channel: UpdateChannel, cx: &mut Context<Self>) {
        if self.config.updater.channel_kind() == channel {
            return;
        }
        self.config.updater.set_channel_kind(channel);
        self.schedule_save(cx);
        cx.notify();
    }

    /// 是否显示系统托盘图标。
    pub fn tray_enabled(&self) -> bool {
        self.config.tray.enabled
    }

    /// 切换「显示系统托盘图标」。（图标显隐由调用方同步到 `gpui-tray`。）
    pub fn set_tray_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.config.tray.enabled == enabled {
            return;
        }
        self.config.tray.enabled = enabled;
        self.schedule_save(cx);
        cx.notify();
    }

    /// 关闭主窗口时是否最小化到系统托盘。
    pub fn close_to_tray(&self) -> bool {
        self.config.tray.close_to_tray
    }

    /// 切换「关闭主窗口时最小化到系统托盘」。
    pub fn set_close_to_tray(&mut self, close_to_tray: bool, cx: &mut Context<Self>) {
        if self.config.tray.close_to_tray == close_to_tray {
            return;
        }
        self.config.tray.close_to_tray = close_to_tray;
        self.schedule_save(cx);
        cx.notify();
    }

    /// 系统级偏好快照（开机自启、防休眠、全局热键与 Computer Use 预备开关）。
    pub fn system_settings(&self) -> melody_core::SystemSettings {
        self.config.system.clone()
    }

    /// 更新系统级偏好并防抖写盘。
    pub fn set_system_settings(
        &mut self,
        mut system: melody_core::SystemSettings,
        cx: &mut Context<Self>,
    ) {
        system.sanitize();
        if self.config.system == system {
            return;
        }
        self.config.system = system;
        self.schedule_save(cx);
        cx.notify();
    }

    /// 安排一次防抖写盘：新一轮操作会取消上一轮尚未触发的任务。
    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        self.save_generation = self.save_generation.wrapping_add(1);
        let generation = self.save_generation;
        let store = self.store.clone();

        self.pending_save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DEBOUNCE).await;

            let config = this
                .update(cx, |state, _| {
                    if state.save_generation == generation {
                        Some(state.config.clone())
                    } else {
                        None
                    }
                })
                .ok()
                .flatten();

            let Some(config) = config else {
                return;
            };

            // 真正的磁盘 I/O 放在后台线程，避免阻塞渲染线程。
            cx.background_executor()
                .spawn(async move {
                    if let Err(error) = store.save(&config) {
                        tracing::warn!(%error, "保存配置失败，内存中的设置仍然有效");
                    }
                })
                .detach();
        }));
    }
}

// 说明：这里逐个导入，避免 `use super::*` 把 gpui 的 `test` 属性宏带进来，
// 遮蔽标准库的 `#[test]`。
#[cfg(test)]
mod tests {
    use super::{apply_sidebar_width, AppState};
    use melody_core::{
        AppConfig, ConfigStore, WindowBoundsConfig, SIDEBAR_WIDTH_DEFAULT, SIDEBAR_WIDTH_MAX,
        SIDEBAR_WIDTH_MIN,
    };

    fn temp_store(name: &str) -> ConfigStore {
        ConfigStore::new(std::env::temp_dir().join(format!("melody-alpha-test-{name}")))
    }

    #[test]
    fn width_and_collapsed_state_are_exposed_as_read_only_snapshots() {
        let state = AppState::new(temp_store("app-state"), AppConfig::default());

        assert!((state.sidebar_width() - SIDEBAR_WIDTH_DEFAULT).abs() < f32::EPSILON);
        assert!(!state.sidebar_collapsed());
        assert!(state.appearance().sidebar_vibrancy);
        assert!(!state.reduce_motion(), "默认必须播放动效");
    }

    #[test]
    fn out_of_range_width_is_clamped_before_persisting() {
        let mut config = AppConfig::default();
        apply_sidebar_width(&mut config, 10_000.0);
        assert!((config.layout.sidebar_width - SIDEBAR_WIDTH_MAX).abs() < f32::EPSILON);
        apply_sidebar_width(&mut config, 1.0);
        assert!((config.layout.sidebar_width - SIDEBAR_WIDTH_MIN).abs() < f32::EPSILON);
    }

    #[test]
    fn config_paths_and_snapshot_come_from_the_store() {
        // 配置导入导出页只读这两个入口：路径必须来自 `ConfigStore`，快照必须
        // 是当前内存配置的副本（改快照不能回写到 `AppState`）。
        let store = temp_store("app-state-config-io");
        let mut config = AppConfig::default();
        config.layout.sidebar_width = 300.0;
        let state = AppState::new(store.clone(), config);

        assert_eq!(state.config_path(), store.config_path());
        assert_eq!(state.config_root(), store.root().to_path_buf());
        assert!(
            (state.config_snapshot().layout.sidebar_width - 300.0).abs() < f32::EPSILON,
            "快照必须反映当前配置"
        );

        let mut snapshot = state.config_snapshot();
        snapshot.layout.sidebar_width = 200.0;
        assert!(
            (state.config_snapshot().layout.sidebar_width - 300.0).abs() < f32::EPSILON,
            "快照必须是副本，修改它不能影响 AppState"
        );
    }

    #[test]
    fn saved_window_bounds_survive_a_reload() {
        // 落盘再读回：位置 / 尺寸 / 最大化标记一项都不能丢。
        let store = temp_store("app-state-bounds");
        let mut config = AppConfig::default();
        config.layout.window_bounds = Some(WindowBoundsConfig {
            x: 240.0,
            y: 120.0,
            width: 1024.0,
            height: 720.0,
            maximized: false,
        });
        store
            .save(&config)
            .unwrap_or_else(|error| panic!("临时目录必须可写：{error}"));

        let loaded = store.load();
        assert_eq!(
            loaded.layout.window_bounds,
            Some(WindowBoundsConfig {
                x: 240.0,
                y: 120.0,
                width: 1024.0,
                height: 720.0,
                maximized: false,
            })
        );
    }

    #[test]
    fn system_reduce_motion_overrides_effective_flag_without_mutating_user_config() {
        let mut state = AppState::new(temp_store("app-state-reduce-motion"), AppConfig::default());
        assert!(!state.user_reduce_motion());
        assert!(!state.system_reduce_motion());
        assert!(!state.reduce_motion());

        state.system_reduce_motion = true;
        assert!(
            state.reduce_motion(),
            "系统开启减弱动态效果时，生效值必须为 true"
        );
        assert!(
            !state.user_reduce_motion(),
            "系统状态不得反向改写用户配置开关"
        );
        assert!(!state.config_snapshot().appearance.reduce_motion);
    }
}
