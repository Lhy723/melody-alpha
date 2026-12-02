//! 插件相关的宿主视图：插件中心（GPUI 实体）、插件页面、统一的插件设置页。
//!
//! 三块内容分别对应规范里的三条宿主集成：
//!
//! - [`PluginCenter`]：把纯 Rust 的 [`PluginHost`] 包成 GPUI 实体，负责把启停
//!   状态写回 `AppState`（唯一持久化真源）、把 `Path` 设置项同步成 `fs` 授权
//!   目录、以及把 UI 事件转交插件；
//! - [`PluginPageView`]：Icon Rail 右侧的主卡片。插件提交
//!   `ViewNode::Page { sidebar: Some(..), content }` 时只渲染 `content`；
//! - [`PluginSidebarView`]：Icon Rail 右侧的中间侧栏。插件声明侧栏时，壳层
//!   把毛玻璃容器交给插件自己的 `sidebar` 子树，宿主不再注入任何假数据；
//! - [`PluginManagerPage`] / [`PluginSettingsPage`]：「设置 → 插件」下的插件
//!   管理页与按 `SettingField` 自动生成的专属设置子页（修改即时原子落盘并推送）。

use std::{cell::RefCell, collections::HashMap, rc::Rc, sync::Arc};

use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState, TextareaState},
    switch::Switch,
    tab::{Tab, TabBar},
    v_flex, Disableable as _, Icon, Sizable as _,
};
use gpui_kit::prelude::{
    FluentBuilder as _, InteractiveElement as _, StatefulInteractiveElement as _,
};
use gpui_kit::*;
use melody_core::{
    plugin::{DiscoveredPlugin, PluginsSettings, RejectedPlugin},
    NotificationRequest,
};
use melody_plugin_api::{
    PermissionSpec, SettingField, SettingValue, SettingsSchema, SettingsValues, Spacing, TextSize,
    UiEvent, ViewNode,
};

use crate::app_state::AppState;
use crate::motion::{animated_enter_flow, transition_id};
use crate::plugins::manager::{BuiltinDemoBackend, PluginBackend, PluginHost, PluginStatus};
use crate::plugins::renderer::{
    palette_from_app, render_view, InputSeed, PluginInputHost, TokenPalette, ViewEventHandler,
    WidgetRegistry,
};
use crate::services::AppServices;

/// 插件页面的内容内边距。
const PLUGIN_PAGE_PADDING: Pixels = px(24.);
/// 插件管理页卡片之间的间距。
const PLUGIN_CARD_GAP: Pixels = px(10.);
/// 分组之间的垂直间距。
const GROUP_GAP: Pixels = px(16.);

/// 「打开插件页面」回调（参数是插件 id）。
pub type OpenPluginPage = Rc<dyn Fn(&str, &mut Window, &mut App)>;
/// 「打开插件设置子页」回调（参数是插件 id）。
pub type OpenPluginSettings = Rc<dyn Fn(&str, &mut Window, &mut App)>;

// ---------------------------------------------------------------------------
// 纯函数：权限徽章与设置控件分类（可单测）
// ---------------------------------------------------------------------------

/// 权限声明对应的中文徽章（按固定顺序，未声明的权限不产出）。
pub fn permission_badges(permissions: &PermissionSpec) -> Vec<String> {
    let mut badges = Vec::new();
    if permissions.fs_read {
        badges.push("读取文件".to_string());
    }
    if permissions.fs_write {
        badges.push("写入文件".to_string());
    }
    if permissions.kv {
        badges.push("键值存储".to_string());
    }
    if permissions.notifications {
        badges.push("发送通知".to_string());
    }
    if permissions.process_exec {
        badges.push("执行命令".to_string());
    }
    if !permissions.http_domains.is_empty() {
        badges.push(format!("网络：{} 个域名", permissions.http_domains.len()));
    }
    if permissions.allows_any_bus_target() {
        badges.push("调用任意插件".to_string());
    } else if !permissions.bus_invoke.is_empty() {
        badges.push(format!("调用 {} 个能力", permissions.bus_invoke.len()));
    }
    badges
}

/// 文本类输入框的显式宽度。
///
/// 设置行的右列是 `flex_shrink_0`，同一行左侧还有一个 `flex_1` 的标签列：
/// 容器只写 `w_full()` 时宽度会退化成内容宽度（实测约 24px 的小方框），
/// 因此文本类控件必须自带确定宽度，输入内容与 placeholder 才能完整可见。
const TEXT_CONTROL_WIDTH: Pixels = px(260.);
/// `Path` 字段的路径输入框宽度：右侧还要留给「选择目录 / 选择文件」按钮。
const PATH_INPUT_WIDTH: Pixels = px(240.);
/// `Path` 字段（目录）的选择器按钮文案。
const PATH_PICK_DIRECTORY_LABEL: &str = "选择目录…";
/// `Path` 字段（文件）的选择器按钮文案。
const PATH_PICK_FILE_LABEL: &str = "选择文件…";
/// 目录选择面板的标题。
const PATH_PICK_DIRECTORY_PROMPT: &str = "选择文档目录";
/// 文件选择面板的标题。
const PATH_PICK_FILE_PROMPT: &str = "选择文件";

/// 设置项对应的原生控件。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingControl {
    /// 开关。
    Bool,
    /// 单行文本。
    Text,
    /// 掩码文本。
    Secret,
    /// 下拉（用胶囊标签实现）。
    Select,
    /// 本机路径（同时是 `fs` 授权根）。
    Path,
    /// 数值。
    Number,
}

impl SettingControl {
    /// 控件类型名（测试与诊断用）。
    pub fn key(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::Text => "text",
            Self::Secret => "secret",
            Self::Select => "select",
            Self::Path => "path",
            Self::Number => "number",
        }
    }
}

/// 把 [`SettingField`] 映射成宿主控件。
///
/// 这是「设置 Schema → 渲染」的唯一映射点：协议新增字段类型时，编译器会强制
/// 在这里补一个分支，不会出现「协议支持但设置页画不出来」的静默缺口。
pub fn setting_control(field: &SettingField) -> SettingControl {
    match field {
        SettingField::Bool { .. } => SettingControl::Bool,
        SettingField::Text { .. } => SettingControl::Text,
        SettingField::Secret { .. } => SettingControl::Secret,
        SettingField::Select { .. } => SettingControl::Select,
        SettingField::Path { .. } => SettingControl::Path,
        SettingField::Number { .. } => SettingControl::Number,
    }
}

/// 文本类控件（`Text` / `Secret` / `Path`）的显式宽度；其余控件由自身决定宽度。
///
/// 返回 `None` 表示该控件不在这里声明宽度（开关、标签栏、数值输入各自有
/// 自己的尺寸策略）。
pub fn text_control_width(control: SettingControl) -> Option<Pixels> {
    match control {
        SettingControl::Text | SettingControl::Secret => Some(TEXT_CONTROL_WIDTH),
        SettingControl::Path => Some(PATH_INPUT_WIDTH),
        SettingControl::Bool | SettingControl::Select | SettingControl::Number => None,
    }
}

/// `Path` 字段原生选择器的按钮文案；其他字段没有选择器。
pub fn path_picker_label(field: &SettingField) -> Option<&'static str> {
    match field {
        SettingField::Path { directory, .. } => Some(if *directory {
            PATH_PICK_DIRECTORY_LABEL
        } else {
            PATH_PICK_FILE_LABEL
        }),
        _ => None,
    }
}

/// `Path` 字段的系统原生选择面板参数；其他字段返回 `None`。
///
/// `directory == true` 只允许选目录，否则只允许选文件；一律单选。
pub fn path_prompt_options(field: &SettingField) -> Option<PathPromptOptions> {
    let prompt = match field {
        SettingField::Path { directory, .. } => {
            if *directory {
                PATH_PICK_DIRECTORY_PROMPT
            } else {
                PATH_PICK_FILE_PROMPT
            }
        }
        _ => return None,
    };
    let directory = field.path_is_directory();
    Some(PathPromptOptions {
        files: !directory,
        directories: directory,
        multiple: false,
        prompt: Some(SharedString::from(prompt)),
    })
}

/// 渲染预检：Schema 里每个字段都能映射到控件。
///
/// 返回 `Err(字段键)` 表示该字段无法渲染，调用方据此把整页降级成提示，而不是
/// 画出一半再静默丢掉字段。
pub fn check_renderable(schema: &SettingsSchema) -> Result<(), String> {
    for field in schema.fields() {
        if setting_control(field).key().is_empty() {
            return Err(field.key().to_string());
        }
    }
    Ok(())
}

/// 当前值转成展示文本（密钥永远掩码）。
pub fn setting_display_value(field: &SettingField, value: Option<&SettingValue>) -> String {
    match value {
        None => String::new(),
        Some(SettingValue::Bool(flag)) => (*flag).to_string(),
        Some(SettingValue::Number(number)) => format!("{number}"),
        Some(SettingValue::Text(text)) => {
            if field.is_secret() && !text.is_empty() {
                "••••••".to_string()
            } else {
                text.clone()
            }
        }
    }
}

/// 插件列表项的快照（Icon Rail / 侧栏 / 命令面板共用）。
#[derive(Clone, Debug, PartialEq)]
pub struct PluginSummary {
    /// 插件 id。
    pub id: String,
    /// 展示名。
    pub name: String,
    /// Icon Rail 文案。
    pub label: String,
    /// 语义图标名。
    pub icon: String,
    /// 排序权重。
    pub order: i32,
    /// 是否启用。
    pub enabled: bool,
    /// 是否声明了设置项。
    pub has_settings: bool,
    /// 导出能力数量。
    pub exports: usize,
}

// ---------------------------------------------------------------------------
// 插件中心
// ---------------------------------------------------------------------------

/// 插件中心：宿主与插件之间的 GPUI 门面。
pub struct PluginCenter {
    host: PluginHost,
    app_state: Entity<AppState>,
    registry: WidgetRegistry,
    /// 插件 `host:notifications` 的入队缓冲：每帧操作结束后交给
    /// [`crate::services::NotificationController`] 走宿主通知链路。
    plugin_notifications: Arc<melody_plugin_host::QueueNotificationSink>,
    /// 每次启停/重载/重扫都自增：壳层据此重建 Icon Rail 与命令目录。
    revision: u64,
    /// 最近一次操作失败的原因（管理页顶部提示）。
    last_error: Option<String>,
    _app_state_observation: Subscription,
}

impl PluginCenter {
    /// 构造插件中心：装配 WASM 运行时、扫描目录、按配置恢复启停，并订阅配置变化。
    pub fn new(app_state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let config_root = app_state.read(cx).config_root();
        let plugin_notifications = Arc::new(melody_plugin_host::QueueNotificationSink::default());
        let (backend, last_error) = match melody_plugin_host::WasmPluginBackend::new(
            melody_plugin_host::WasmPluginConfig::new(&config_root)
                .with_notifications(plugin_notifications.clone()),
        ) {
            Ok(backend) => (Box::new(backend) as Box<dyn PluginBackend>, None),
            Err(error) => {
                // 引擎初始化失败（例如内存耗尽）不允许拖垮宿主：降级到进程内示范
                // 后端，并把原因写进管理页提示，用户仍能看到「重新加载」入口。
                tracing::error!(%error, "WASM 运行时初始化失败，插件降级为进程内示范后端");
                (
                    Box::new(BuiltinDemoBackend::default()) as Box<dyn PluginBackend>,
                    Some(format!("WASM 运行时不可用：{error}")),
                )
            }
        };
        let mut host = PluginHost::new(config_root, backend);
        let settings = app_state.read(cx).plugins_settings().clone();
        host.apply_enabled(&settings);
        let observation = cx.observe(&app_state, |this, _, cx| this.sync_from_config(cx));
        let center = Self {
            host,
            app_state,
            registry: WidgetRegistry::builtin(),
            plugin_notifications,
            revision: 0,
            last_error,
            _app_state_observation: observation,
        };
        // 构造期不直接改 `AppState`（此时 `cx.new` 还没返回）：把「Path 设置项
        // → fs 授权目录」的同步推迟一拍，避免在实体创建过程中触发别的实体更新。
        let deferred = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = deferred.update(cx, |center, cx| center.sync_authorized_dirs(cx));
        });
        center
    }

    /// 底层插件管理器（只读）。
    pub fn host(&self) -> &PluginHost {
        &self.host
    }

    /// 原生高阶组件注册表。
    pub fn registry(&self) -> &WidgetRegistry {
        &self.registry
    }

    /// 状态变化代次。
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// 最近一次操作失败的原因。
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// 是否减弱动态效果。
    pub fn reduce_motion(&self, cx: &App) -> bool {
        self.app_state.read(cx).reduce_motion()
    }

    /// 全部插件的快照（按 `navigation.order` 排序，与 Icon Rail 顺序一致）。
    pub fn summaries(&self, cx: &App) -> Vec<PluginSummary> {
        let settings = self.app_state.read(cx).plugins_settings().clone();
        let mut summaries: Vec<PluginSummary> = self
            .host
            .plugins()
            .iter()
            .map(|plugin| summary_of(plugin, &settings))
            .collect();
        summaries.sort_by(|left, right| {
            left.order
                .cmp(&right.order)
                .then_with(|| left.id.cmp(&right.id))
        });
        summaries
    }

    /// 已启用插件的快照。
    pub fn enabled_summaries(&self, cx: &App) -> Vec<PluginSummary> {
        self.summaries(cx)
            .into_iter()
            .filter(|summary| summary.enabled)
            .collect()
    }

    /// 启用 / 停用一个插件：先改运行时，再把配置写回 `AppState`（防抖原子落盘）。
    pub fn set_enabled(&mut self, plugin_id: &str, enabled: bool, cx: &mut Context<Self>) {
        self.host.set_enabled(plugin_id, enabled);
        if let Err(error) = self.app_state.update(cx, |state, cx| {
            state.set_plugin_enabled(plugin_id, enabled, cx)
        }) {
            tracing::warn!(plugin = %plugin_id, %error, "插件启停状态写入配置失败");
        }
        self.revision = self.revision.wrapping_add(1);
        self.drain_plugin_notifications(cx);
        cx.notify();
    }

    /// 热重载一个插件。
    pub fn reload(&mut self, plugin_id: &str, cx: &mut Context<Self>) {
        self.last_error = None;
        if let Err(error) = self.host.reload(plugin_id) {
            self.last_error = Some(error.to_string());
        }
        // 重载会临时启动插件；配置里若仍是禁用，重新落回停用态。
        let enabled = self
            .app_state
            .read(cx)
            .plugins_settings()
            .is_enabled(plugin_id);
        if !enabled {
            self.host.set_enabled(plugin_id, false);
        }
        self.revision = self.revision.wrapping_add(1);
        self.drain_plugin_notifications(cx);
        cx.notify();
    }

    /// 重新扫描插件目录，并按当前配置恢复启停。
    pub fn rescan(&mut self, cx: &mut Context<Self>) {
        self.last_error = None;
        self.host.rescan();
        let settings = self.app_state.read(cx).plugins_settings().clone();
        self.host.apply_enabled(&settings);
        self.revision = self.revision.wrapping_add(1);
        self.drain_plugin_notifications(cx);
        cx.notify();
    }

    /// 修改一个设置项：即时校验、原子落盘、推送插件，并同步 `fs` 授权根目录。
    pub fn update_setting(
        &mut self,
        plugin_id: &str,
        key: &str,
        value: SettingValue,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let result = match self.host.update_setting(plugin_id, key, value) {
            Ok(_) => {
                self.last_error = None;
                self.sync_authorized_dirs(cx);
                Ok(())
            }
            Err(error) => {
                self.last_error = Some(error.to_string());
                Err(error.to_string())
            }
        };
        self.drain_plugin_notifications(cx);
        cx.notify();
        result
    }

    /// 恢复插件设置默认值。
    pub fn reset_settings(
        &mut self,
        plugin_id: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let result = match self.host.reset_settings(plugin_id) {
            Ok(_) => {
                self.last_error = None;
                self.sync_authorized_dirs(cx);
                Ok(())
            }
            Err(error) => {
                self.last_error = Some(error.to_string());
                Err(error.to_string())
            }
        };
        self.drain_plugin_notifications(cx);
        cx.notify();
        result
    }

    /// 把 UI 事件转交插件（插件返回的新视图已经缓存进 `PluginHost`）。
    pub fn dispatch(&mut self, plugin_id: &str, event: UiEvent, cx: &mut Context<Self>) {
        if let Err(error) = self.host.dispatch(plugin_id, event) {
            self.last_error = Some(error.to_string());
        }
        self.drain_plugin_notifications(cx);
        cx.notify();
    }

    /// 打开 `<config_root>/plugins/`。
    pub fn open_plugins_dir(&self, cx: &mut App) {
        let dir = self.host.plugins_dir();
        if let Err(error) = std::fs::create_dir_all(&dir) {
            tracing::warn!(path = %dir.display(), %error, "创建插件目录失败");
        }
        cx.reveal_path(&dir);
    }

    /// 把插件通过 `host:notifications` 入队的通知交给宿主通知链路。
    ///
    /// 插件调用发生在渲染线程，因此这里只做「取走队列 + 交给
    /// [`crate::services::NotificationController`]」：后者自己把阻塞的系统调用
    /// 丢到后台线程，既保序又不掉帧。
    fn drain_plugin_notifications(&mut self, cx: &mut Context<Self>) {
        let queued = self.plugin_notifications.drain();
        if queued.is_empty() {
            return;
        }
        let Some(notification) = AppServices::get(cx).map(|services| services.notification.clone())
        else {
            tracing::debug!(count = queued.len(), "宿主通知服务不可用，丢弃插件通知");
            return;
        };
        let settings = self.app_state.read(cx).notification_settings();
        for item in queued {
            let mut request = NotificationRequest::new(
                item.title,
                format!("{}\n\n—— {}", item.body, item.plugin_name),
            )
            .with_silent(item.silent);
            if let Some(subtitle) = item.subtitle {
                request = request.with_subtitle(subtitle);
            }
            notification.update(cx, |controller, cx| {
                controller.send(settings.clone(), request, false, cx);
            });
        }
    }

    /// 配置被外部整体替换（导入 / 恢复出厂）后按新配置恢复启停。
    fn sync_from_config(&mut self, cx: &mut Context<Self>) {
        let settings = self.app_state.read(cx).plugins_settings().clone();
        let changed = self.host.apply_enabled(&settings);
        if !changed.is_empty() {
            self.revision = self.revision.wrapping_add(1);
        }
        self.drain_plugin_notifications(cx);
        cx.notify();
    }

    /// 把每个插件的 `Path` 设置项同步成 `PluginsSettings::authorized_dirs`。
    fn sync_authorized_dirs(&mut self, cx: &mut Context<Self>) {
        let plugins: Vec<String> = self
            .host
            .plugins()
            .iter()
            .map(|plugin| plugin.id().to_string())
            .collect();
        for plugin_id in plugins {
            let roots = self.host.authorized_roots(&plugin_id);
            if roots.is_empty() {
                continue;
            }
            if let Err(error) = self.app_state.update(cx, |state, cx| {
                state.grant_plugin_dirs(&plugin_id, roots.clone(), cx)
            }) {
                tracing::warn!(plugin = %plugin_id, %error, "同步插件授权目录失败");
            }
        }
        // 运行中的 WASM 插件必须立刻看到新的授权根（`host:fs` 的唯一真源）。
        let settings = self.app_state.read(cx).plugins_settings().clone();
        self.host.sync_authorized_dirs(&settings);
    }
}

fn summary_of(plugin: &DiscoveredPlugin, settings: &PluginsSettings) -> PluginSummary {
    PluginSummary {
        id: plugin.id().to_string(),
        name: plugin.manifest.name.clone(),
        label: plugin.manifest.navigation.label.clone(),
        icon: plugin.manifest.navigation.icon.clone(),
        order: plugin.manifest.navigation.order,
        enabled: settings.is_enabled(plugin.id()),
        has_settings: !plugin.manifest.settings.is_empty(),
        exports: plugin.manifest.exports.len(),
    }
}

// ---------------------------------------------------------------------------
// 插件视图拆分与输入框缓存
// ---------------------------------------------------------------------------

/// 把插件提交的根视图拆成 `(侧边栏, 主内容区)`。
///
/// `ViewNode::Page { sidebar, content }` 拆成两部分；其余变体一律视为
/// 「没有侧栏，整块交给主卡片」。壳层据此决定是否渲染中间侧栏（见
/// [`crate::shell::route_has_sidebar`]）。
pub fn split_page(view: &ViewNode) -> (Option<&ViewNode>, &ViewNode) {
    match view {
        ViewNode::Page { sidebar, content } => (sidebar.as_deref(), content.as_ref()),
        other => (None, other),
    }
}

/// 插件视图的输入框实体缓存。
///
/// 输入框是 GPUI 的持久实体，不能每帧重建（否则每敲一个字符就丢焦点）。
/// 插件页面与插件侧栏各持一份、互不干扰；插件回传的值是权威值，渲染时
/// 单向同步回实体。
#[derive(Default)]
pub struct PluginInputCache {
    inputs: HashMap<String, Entity<InputState>>,
    /// 输入框当前文本（订阅回调与渲染同步的共享权威值）。
    values: Rc<RefCell<HashMap<String, String>>>,
    textareas: HashMap<String, Entity<TextareaState>>,
    /// 多行输入框当前文本（同上）。
    textarea_values: Rc<RefCell<HashMap<String, String>>>,
    subscriptions: Vec<Subscription>,
}

impl PluginInputCache {
    /// 空缓存。
    pub fn new() -> Self {
        Self::default()
    }

    fn input_entity(
        &mut self,
        center: &Entity<PluginCenter>,
        plugin_id: &str,
        node_id: &str,
        seed: InputSeed<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<InputState> {
        if let Some(entity) = self.inputs.get(node_id) {
            // 插件是权威值：事件回传后插件可能改写输入框内容，这里单向同步。
            let current = self
                .values
                .borrow()
                .get(node_id)
                .cloned()
                .unwrap_or_default();
            if current != seed.value && !seed.secret {
                self.values
                    .borrow_mut()
                    .insert(node_id.to_string(), seed.value.to_string());
                let value = seed.value.to_string();
                entity.update(cx, |state, cx| state.set_value(value, window, cx));
            }
            return entity.clone();
        }
        let placeholder = seed.placeholder.unwrap_or_default().to_string();
        let initial = seed.value.to_string();
        let secret = seed.secret;
        let entity = cx.new(|cx| {
            let state = InputState::new(window, cx).placeholder(placeholder);
            let state = if secret { state.masked(true) } else { state };
            state.default_value(initial)
        });
        let center = center.clone();
        let plugin_id = plugin_id.to_string();
        let event_id = node_id.to_string();
        let values = self.values.clone();
        let subscription = cx.subscribe(&entity, move |entity, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let value = entity.read(cx).value().to_string();
                values.borrow_mut().insert(event_id.clone(), value.clone());
                center.update(cx, |center, cx| {
                    center.dispatch(
                        &plugin_id,
                        UiEvent::InputChanged {
                            id: event_id.clone(),
                            value,
                        },
                        cx,
                    );
                });
            }
        });
        self.subscriptions.push(subscription);
        self.values
            .borrow_mut()
            .insert(node_id.to_string(), seed.value.to_string());
        self.inputs.insert(node_id.to_string(), entity.clone());
        entity
    }

    fn textarea_entity(
        &mut self,
        center: &Entity<PluginCenter>,
        plugin_id: &str,
        node_id: &str,
        seed: InputSeed<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<TextareaState> {
        if let Some(entity) = self.textareas.get(node_id) {
            // 与单行输入同一套单向同步：插件切换文档 / 丢弃编辑时，
            // 多行输入框必须跟着换内容，而不是继续显示上一份草稿。
            let current = self
                .textarea_values
                .borrow()
                .get(node_id)
                .cloned()
                .unwrap_or_default();
            if current != seed.value {
                self.textarea_values
                    .borrow_mut()
                    .insert(node_id.to_string(), seed.value.to_string());
                let value = seed.value.to_string();
                entity.update(cx, |state, cx| state.set_value(value, window, cx));
            }
            return entity.clone();
        }
        let placeholder = seed.placeholder.unwrap_or_default().to_string();
        let initial = seed.value.to_string();
        let rows = seed.rows.unwrap_or(4) as usize;
        let entity = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(placeholder)
                .default_value(initial)
                .rows(rows)
        });
        let center = center.clone();
        let plugin_id = plugin_id.to_string();
        let event_id = node_id.to_string();
        let values = self.textarea_values.clone();
        let subscription = cx.subscribe(&entity, move |entity, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let value = entity.read(cx).value().to_string();
                values.borrow_mut().insert(event_id.clone(), value.clone());
                center.update(cx, |center, cx| {
                    center.dispatch(
                        &plugin_id,
                        UiEvent::TextareaChanged {
                            id: event_id.clone(),
                            value,
                        },
                        cx,
                    );
                });
            }
        });
        self.subscriptions.push(subscription);
        self.textarea_values
            .borrow_mut()
            .insert(node_id.to_string(), seed.value.to_string());
        self.textareas.insert(node_id.to_string(), entity.clone());
        entity
    }
}

// ---------------------------------------------------------------------------
// 插件页面（主卡片）
// ---------------------------------------------------------------------------

/// 插件页面。
pub struct PluginPageView {
    plugin_id: String,
    center: Entity<PluginCenter>,
    registry: WidgetRegistry,
    cache: PluginInputCache,
    _center_observation: Subscription,
}

impl PluginPageView {
    /// 构造插件页面并订阅插件中心。
    pub fn new(
        plugin_id: impl Into<String>,
        center: Entity<PluginCenter>,
        cx: &mut Context<Self>,
    ) -> Self {
        let registry = center.read(cx).registry().clone();
        let observation = cx.observe(&center, |_, _, cx| cx.notify());
        Self {
            plugin_id: plugin_id.into(),
            center,
            registry,
            cache: PluginInputCache::new(),
            _center_observation: observation,
        }
    }

    /// 事件回传闭包。
    fn emitter(&self) -> ViewEventHandler {
        let center = self.center.clone();
        let plugin_id = self.plugin_id.clone();
        Rc::new(move |event, _window, cx| {
            center.update(cx, |center, cx| center.dispatch(&plugin_id, event, cx));
        })
    }
}

impl PluginInputHost for PluginPageView {
    fn input_entity(
        &mut self,
        node_id: &str,
        seed: InputSeed<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<InputState> {
        self.cache
            .input_entity(&self.center, &self.plugin_id, node_id, seed, window, cx)
    }

    fn textarea_entity(
        &mut self,
        node_id: &str,
        seed: InputSeed<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<TextareaState> {
        self.cache
            .textarea_entity(&self.center, &self.plugin_id, node_id, seed, window, cx)
    }
}

impl Render for PluginPageView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (name, version, status, view, revision, motion_enabled) = {
            let center = self.center.read(cx);
            let plugin = center.host().plugin(&self.plugin_id);
            let name = plugin
                .map(|plugin| plugin.manifest.name.clone())
                .unwrap_or_else(|| self.plugin_id.clone());
            let version = plugin
                .map(|plugin| plugin.manifest.version.clone())
                .unwrap_or_default();
            let status = center
                .host()
                .status(&self.plugin_id)
                .cloned()
                .unwrap_or(PluginStatus::Disabled);
            let view = center.host().view(&self.plugin_id).cloned();
            (
                name,
                version,
                status,
                view,
                center.revision(),
                !center.reduce_motion(cx),
            )
        };
        let palette = palette_from_app(cx);
        // 注册表很小（首批两个槽），复制一份让 `ctx` 与 `&mut self`（输入框缓存）
        // 不再互相借用。
        let registry = self.registry.clone();
        let ctx = crate::plugins::renderer::context_for(
            palette,
            &registry,
            motion_enabled,
            self.emitter(),
        );
        // 插件声明了侧栏时，插件名与重载 / 设置按钮已经由原生侧栏顶栏承载，
        // 主卡片不再重复画一遍标题（否则就是「双重标题」）。
        let has_sidebar = view
            .as_ref()
            .map(|view| split_page(view).0.is_some())
            .unwrap_or(false);
        let content_view = view
            .as_ref()
            .map(|view| split_page(view).1.clone())
            .unwrap_or_else(|| ViewNode::text("插件尚未产生视图"));
        let body = render_view(&content_view, &ctx, self, window, cx);
        let body = animated_enter_flow(
            transition_id("plugin-page", &self.plugin_id, revision),
            motion_enabled,
            body,
        );

        let center = self.center.clone();
        let plugin_id = self.plugin_id.clone();
        let mut page = v_flex().id("plugin-page").size_full().min_h_0();
        if !has_sidebar {
            let header = h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(Spacing::Md.value()))
                .child(
                    h_flex()
                        .items_center()
                        .gap(px(Spacing::Sm.value()))
                        .child(
                            Icon::new(gpui_kit::assets::IconName::Puzzle)
                                .with_size(px(18.))
                                .text_color(palette.primary),
                        )
                        .child(
                            div()
                                .text_size(px(20.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.foreground)
                                .child(name),
                        )
                        .child(status_badge(&status, &palette))
                        .child(
                            div()
                                .text_size(px(TextSize::Sm.value()))
                                .text_color(palette.muted)
                                .child(format!("v{version}")),
                        ),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap(px(Spacing::Xs.value()))
                        .child(
                            Button::new("plugin-page-reload")
                                .ghost()
                                .small()
                                .label("重新加载")
                                .on_click({
                                    let center = center.clone();
                                    let plugin_id = plugin_id.clone();
                                    move |_, _, cx| {
                                        center.update(cx, |center, cx| {
                                            center.reload(&plugin_id, cx);
                                        });
                                    }
                                }),
                        )
                        .child(
                            Button::new("plugin-page-dir")
                                .ghost()
                                .small()
                                .label("打开插件目录")
                                .on_click({
                                    let center = center.clone();
                                    move |_, _, cx| {
                                        center.update(cx, |center, cx| {
                                            center.open_plugins_dir(cx);
                                        });
                                    }
                                }),
                        ),
                );
            page = page.child(
                v_flex()
                    .w_full()
                    .flex_shrink_0()
                    .gap(px(Spacing::Sm.value()))
                    .px(PLUGIN_PAGE_PADDING)
                    .pt(px(20.))
                    .pb(px(14.))
                    .child(header),
            );
        }
        page.child(
            div()
                .id("plugin-page-content")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(PLUGIN_PAGE_PADDING)
                .pt(if has_sidebar { px(20.) } else { px(0.) })
                .pb(px(28.))
                .child(body),
        )
    }
}

// ---------------------------------------------------------------------------
// 插件侧栏（Icon Rail 右侧中间侧栏的插件内容）
// ---------------------------------------------------------------------------

/// 插件侧栏视图。
///
/// 壳层保留原生毛玻璃侧栏容器（`SidebarTitleBar` 折叠 / 前进后退 / 分割条），
/// 只把内容换成插件自己的 `sidebar` 子树。输入框缓存独立于主卡片，避免
/// 搜索框每帧重建丢焦点。
pub struct PluginSidebarView {
    plugin_id: String,
    center: Entity<PluginCenter>,
    registry: WidgetRegistry,
    cache: PluginInputCache,
    _center_observation: Subscription,
}

impl PluginSidebarView {
    /// 构造插件侧栏并订阅插件中心。
    pub fn new(
        plugin_id: impl Into<String>,
        center: Entity<PluginCenter>,
        cx: &mut Context<Self>,
    ) -> Self {
        let registry = center.read(cx).registry().clone();
        let observation = cx.observe(&center, |_, _, cx| cx.notify());
        Self {
            plugin_id: plugin_id.into(),
            center,
            registry,
            cache: PluginInputCache::new(),
            _center_observation: observation,
        }
    }

    /// 事件回传闭包。
    fn emitter(&self) -> ViewEventHandler {
        let center = self.center.clone();
        let plugin_id = self.plugin_id.clone();
        Rc::new(move |event, _window, cx| {
            center.update(cx, |center, cx| center.dispatch(&plugin_id, event, cx));
        })
    }
}

impl PluginInputHost for PluginSidebarView {
    fn input_entity(
        &mut self,
        node_id: &str,
        seed: InputSeed<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<InputState> {
        self.cache
            .input_entity(&self.center, &self.plugin_id, node_id, seed, window, cx)
    }

    fn textarea_entity(
        &mut self,
        node_id: &str,
        seed: InputSeed<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<TextareaState> {
        self.cache
            .textarea_entity(&self.center, &self.plugin_id, node_id, seed, window, cx)
    }
}

impl Render for PluginSidebarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (view, revision, motion_enabled) = {
            let center = self.center.read(cx);
            (
                center.host().view(&self.plugin_id).cloned(),
                center.revision(),
                !center.reduce_motion(cx),
            )
        };
        let palette = palette_from_app(cx);
        let registry = self.registry.clone();
        let ctx = crate::plugins::renderer::context_for(
            palette,
            &registry,
            motion_enabled,
            self.emitter(),
        );
        let sidebar_view = view.as_ref().and_then(|view| split_page(view).0.cloned());
        let body = match sidebar_view {
            Some(sidebar) => render_view(&sidebar, &ctx, self, window, cx),
            None => div()
                .w_full()
                .text_size(px(TextSize::Sm.value()))
                .text_color(palette.muted)
                .child("插件没有提供侧边栏")
                .into_any_element(),
        };
        let body = animated_enter_flow(
            transition_id("plugin-sidebar", &self.plugin_id, revision),
            motion_enabled,
            body,
        );

        div()
            .id("plugin-sidebar-body")
            .size_full()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(12.))
            .pb(px(12.))
            .child(body)
    }
}

// ---------------------------------------------------------------------------
// 插件管理页（设置 → 插件）
// ---------------------------------------------------------------------------

/// 「插件管理」页。
pub struct PluginManagerPage {
    center: Entity<PluginCenter>,
    on_open_page: OpenPluginPage,
    on_open_settings: OpenPluginSettings,
    _center_observation: Subscription,
}

impl PluginManagerPage {
    /// 构造插件管理页。
    pub fn new(
        center: Entity<PluginCenter>,
        on_open_page: OpenPluginPage,
        on_open_settings: OpenPluginSettings,
        cx: &mut Context<Self>,
    ) -> Self {
        let observation = cx.observe(&center, |_, _, cx| cx.notify());
        Self {
            center,
            on_open_page,
            on_open_settings,
            _center_observation: observation,
        }
    }

    fn render_plugin_card(
        &self,
        plugin: &DiscoveredPlugin,
        enabled: bool,
        palette: &TokenPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (status, capabilities, settings_count) = {
            let center = self.center.read(cx);
            (
                center
                    .host()
                    .status(plugin.id())
                    .cloned()
                    .unwrap_or(PluginStatus::Disabled),
                center.host().capabilities(plugin.id()).len(),
                center
                    .host()
                    .settings_schema(plugin.id())
                    .map(|schema| schema.fields().len())
                    .unwrap_or(0),
            )
        };
        let plugin_id = plugin.id().to_string();
        let badges = permission_badges(&plugin.manifest.permissions);
        let control = self.center.clone();

        let mut card = v_flex()
            .w_full()
            .gap(px(Spacing::Sm.value()))
            .p(px(Spacing::Md.value()))
            .rounded(px(10.))
            .bg(palette.surface)
            .border_1()
            .border_color(palette.border)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(Spacing::Sm.value()))
                    .child(
                        h_flex()
                            .min_w_0()
                            .items_center()
                            .gap(px(Spacing::Xs.value()))
                            .child(
                                Icon::new(gpui_kit::assets::IconName::Puzzle)
                                    .with_size(px(16.))
                                    .text_color(palette.primary),
                            )
                            .child(
                                div()
                                    .text_size(px(TextSize::Base.value()))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.foreground)
                                    .child(plugin.manifest.name.clone()),
                            )
                            .child(status_badge(&status, palette))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(palette.muted)
                                    .child(format!("v{}", plugin.manifest.version)),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(Spacing::Xs.value()))
                            .child(
                                Button::new(SharedString::from(format!(
                                    "plugin-open-{}",
                                    plugin.id()
                                )))
                                .ghost()
                                .small()
                                .label("打开")
                                .when(!enabled, |this| this.disabled(true))
                                .on_click({
                                    let on_open_page = self.on_open_page.clone();
                                    let plugin_id = plugin_id.clone();
                                    move |_, window, cx| on_open_page(&plugin_id, window, cx)
                                }),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "plugin-settings-{}",
                                    plugin.id()
                                )))
                                .ghost()
                                .small()
                                .label("设置")
                                .when(settings_count == 0, |this| this.disabled(true))
                                .on_click({
                                    let on_open_settings = self.on_open_settings.clone();
                                    let plugin_id = plugin_id.clone();
                                    move |_, window, cx| on_open_settings(&plugin_id, window, cx)
                                }),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "plugin-reload-{}",
                                    plugin.id()
                                )))
                                .ghost()
                                .small()
                                .label("重新加载")
                                .on_click({
                                    let control = control.clone();
                                    let plugin_id = plugin_id.clone();
                                    move |_, _, cx| {
                                        control.update(cx, |center, cx| {
                                            center.reload(&plugin_id, cx);
                                        });
                                    }
                                }),
                            )
                            .child(
                                Switch::new(SharedString::from(format!(
                                    "plugin-toggle-{}",
                                    plugin.id()
                                )))
                                .checked(enabled)
                                .on_change({
                                    let control = control.clone();
                                    move |checked, _, cx| {
                                        control.update(cx, |center, cx| {
                                            center.set_enabled(&plugin_id, *checked, cx);
                                        });
                                    }
                                }),
                            ),
                    ),
            );
        if !plugin.manifest.description.is_empty() {
            card = card.child(
                div()
                    .text_size(px(TextSize::Sm.value()))
                    .text_color(palette.muted)
                    .child(plugin.manifest.description.clone()),
            );
        }
        card = card.child(
            div()
                .text_size(px(11.))
                .text_color(palette.muted)
                .child(format!(
                    "{} · {} 项设置 · {} 项能力 · 包目录 {}",
                    plugin.id(),
                    settings_count,
                    capabilities,
                    plugin.package_dir.display()
                )),
        );
        if !badges.is_empty() {
            card = card.child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .gap(px(Spacing::Xs.value()))
                    .children(badges.into_iter().map(|badge| {
                        div()
                            .px(px(6.))
                            .py(px(1.))
                            .rounded(px(999.))
                            .bg(palette.warning.alpha(0.10))
                            .border_1()
                            .border_color(palette.warning.alpha(0.30))
                            .text_size(px(11.))
                            .text_color(palette.warning)
                            .child(badge)
                    })),
            );
        }
        if let Some(reason) = status.fault_reason() {
            card = card.child(
                div()
                    .text_size(px(11.))
                    .text_color(palette.danger)
                    .child(format!("错误：{reason}")),
            );
        }
        if settings_count > 0 {
            card = card.child(
                v_flex()
                    .gap(px(2.))
                    .children(plugin.manifest.settings.iter().map(|field| {
                        div()
                            .text_size(px(11.))
                            .text_color(palette.muted)
                            .child(format!("{} · {}", field.label(), field.key()))
                    })),
            );
        }
        card.into_any_element()
    }

    fn render_rejected(&self, rejected: &[RejectedPlugin], palette: &TokenPalette) -> AnyElement {
        v_flex()
            .w_full()
            .gap(px(Spacing::Xs.value()))
            .children(rejected.iter().map(|rejected| {
                v_flex()
                    .w_full()
                    .gap(px(1.))
                    .p(px(Spacing::Sm.value()))
                    .rounded(px(8.))
                    .bg(palette.danger.alpha(0.06))
                    .border_1()
                    .border_color(palette.danger.alpha(0.25))
                    .child(
                        div()
                            .text_size(px(TextSize::Sm.value()))
                            .text_color(palette.danger)
                            .child(format!("{}：{}", rejected.dir_name, rejected.reason)),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(palette.muted)
                            .child(rejected.package_dir.display().to_string()),
                    )
                    .into_any_element()
            }))
            .into_any_element()
    }
}

impl Render for PluginManagerPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette_from_app(cx);
        let (plugins, enabled, rejected, last_error) = {
            let center = self.center.read(cx);
            let enabled: Vec<String> = center
                .enabled_summaries(cx)
                .into_iter()
                .map(|summary| summary.id)
                .collect();
            (
                center.host().plugins().to_vec(),
                enabled,
                center.host().rejected().to_vec(),
                center.last_error().map(str::to_string),
            )
        };
        let center = self.center.clone();

        let mut content = v_flex()
            .w_full()
            .gap(GROUP_GAP)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(Spacing::Sm.value()))
                    .child(
                        div()
                            .text_size(px(TextSize::Sm.value()))
                            .text_color(palette.muted)
                            .child({
                                let center = self.center.read(cx);
                                let slots = center
                                    .registry()
                                    .entries()
                                    .map(|entry| entry.title)
                                    .collect::<Vec<_>>()
                                    .join(" / ");
                                format!(
                                    "已发现 {} 个插件（运行中 {}，共 {} 项能力）· 后端 {} · 原生组件槽：{} · 根目录 {}",
                                    plugins.len(),
                                    center.host().running_count(),
                                    center.host().bus().list_capabilities().len(),
                                    center.host().backend_kind(),
                                    slots,
                                    center.host().config_root().display()
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(Spacing::Xs.value()))
                            .child(
                                Button::new("plugin-manager-rescan")
                                    .outline()
                                    .small()
                                    .label("重新扫描")
                                    .on_click({
                                        let center = center.clone();
                                        move |_, _, cx| {
                                            center.update(cx, |center, cx| center.rescan(cx));
                                        }
                                    }),
                            )
                            .child(
                                Button::new("plugin-manager-dir")
                                    .outline()
                                    .small()
                                    .label("打开插件目录")
                                    .on_click({
                                        let center = center.clone();
                                        move |_, _, cx| {
                                            center.update(cx, |center, cx| {
                                                center.open_plugins_dir(cx);
                                            });
                                        }
                                    }),
                            ),
                    ),
            )
            .when_some(last_error, |this, error| {
                this.child(
                    div()
                        .w_full()
                        .text_size(px(TextSize::Sm.value()))
                        .text_color(palette.danger)
                        .child(error),
                )
            });

        if plugins.is_empty() {
            content = content.child(
                v_flex()
                    .w_full()
                    .items_center()
                    .gap(px(Spacing::Xs.value()))
                    .py(px(Spacing::Xl.value()))
                    .child(
                        Icon::new(gpui_kit::assets::IconName::Puzzle)
                            .with_size(px(22.))
                            .text_color(palette.muted),
                    )
                    .child(
                        div()
                            .text_size(px(TextSize::Base.value()))
                            .text_color(palette.foreground)
                            .child("还没有安装插件"),
                    )
                    .child(
                        div()
                            .text_size(px(TextSize::Sm.value()))
                            .text_color(palette.muted)
                            .child("把包含 plugin.toml 的插件目录放进插件目录后点「重新扫描」"),
                    ),
            );
        } else {
            content = content.child(
                v_flex().w_full().gap(PLUGIN_CARD_GAP).children(
                    plugins
                        .iter()
                        .map(|plugin| {
                            let is_enabled = enabled.iter().any(|id| id == plugin.id());
                            self.render_plugin_card(plugin, is_enabled, &palette, cx)
                        })
                        .collect::<Vec<_>>(),
                ),
            );
        }

        if !rejected.is_empty() {
            content = content.child(
                v_flex()
                    .w_full()
                    .gap(px(Spacing::Xs.value()))
                    .child(
                        div()
                            .text_size(px(TextSize::Sm.value()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.foreground)
                            .child("未通过校验的目录"),
                    )
                    .child(self.render_rejected(&rejected, &palette)),
            );
        }

        content.into_any_element()
    }
}

fn status_badge(status: &PluginStatus, palette: &TokenPalette) -> AnyElement {
    let color = match status {
        PluginStatus::Disabled => palette.muted,
        PluginStatus::Running => palette.success,
        PluginStatus::Faulted { .. } => palette.danger,
    };
    div()
        .id(SharedString::from(format!(
            "plugin-status-{}",
            status.key()
        )))
        .flex_shrink_0()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(999.))
        .bg(color.alpha(0.12))
        .border_1()
        .border_color(color.alpha(0.35))
        .text_size(px(11.))
        .text_color(color)
        .child(status.label())
        .into_any_element()
}

// ---------------------------------------------------------------------------
// 插件专属设置子页
// ---------------------------------------------------------------------------

/// 按插件 `SettingField` 自动生成的设置页。
pub struct PluginSettingsPage {
    plugin_id: String,
    center: Entity<PluginCenter>,
    inputs: HashMap<String, Entity<InputState>>,
    /// 输入框当前文本（订阅回调与渲染同步的共享权威值）。
    values: Rc<RefCell<HashMap<String, String>>>,
    subscriptions: Vec<Subscription>,
    _center_observation: Subscription,
}

impl PluginSettingsPage {
    /// 构造某个插件的设置页。
    pub fn new(
        plugin_id: impl Into<String>,
        center: Entity<PluginCenter>,
        cx: &mut Context<Self>,
    ) -> Self {
        let observation = cx.observe(&center, |_, _, cx| cx.notify());
        Self {
            plugin_id: plugin_id.into(),
            center,
            inputs: HashMap::new(),
            values: Rc::new(RefCell::new(HashMap::new())),
            subscriptions: Vec::new(),
            _center_observation: observation,
        }
    }

    /// 取得（必要时创建）一个文本输入框；`on_change` 负责把值写回插件。
    fn text_input(
        &mut self,
        key: &str,
        value: &str,
        secret: bool,
        placeholder: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<InputState> {
        if let Some(entity) = self.inputs.get(key) {
            let current = self.values.borrow().get(key).cloned().unwrap_or_default();
            // 输入框仍聚焦时不回写：手动输入路径的中间态会被 Schema 拒绝，
            // 若这时候拿旧值覆盖输入框，用户会看到字符被“吃掉”。
            let focused = entity.read(cx).focus_handle(cx).is_focused(window);
            if current != value && !secret && !focused {
                self.values
                    .borrow_mut()
                    .insert(key.to_string(), value.to_string());
                let value = value.to_string();
                entity.update(cx, |state, cx| state.set_value(value, window, cx));
            }
            return entity.clone();
        }
        let initial = value.to_string();
        let placeholder = placeholder.to_string();
        let entity = cx.new(|cx| {
            let state = InputState::new(window, cx).placeholder(placeholder);
            let state = if secret { state.masked(true) } else { state };
            state.default_value(initial)
        });
        let field_key = key.to_string();
        let values = self.values.clone();
        let center = self.center.clone();
        let plugin_id = self.plugin_id.clone();
        let subscription = cx.subscribe(&entity, move |entity, event: &InputEvent, cx| {
            if !matches!(event, InputEvent::Change) {
                return;
            }
            let value = entity.read(cx).value().to_string();
            values.borrow_mut().insert(field_key.clone(), value.clone());
            center.update(cx, |center, cx| {
                if let Err(error) =
                    center.update_setting(&plugin_id, &field_key, SettingValue::Text(value), cx)
                {
                    tracing::warn!(plugin = %plugin_id, key = %field_key, %error, "插件设置写入失败");
                }
            });
        });
        self.subscriptions.push(subscription);
        self.values
            .borrow_mut()
            .insert(key.to_string(), value.to_string());
        self.inputs.insert(key.to_string(), entity.clone());
        entity
    }

    /// 取得（必要时创建）一个数值输入框（回车 / 输入即校验写盘）。
    fn number_input(
        &mut self,
        key: &str,
        value: f64,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<InputState> {
        let text = format!("{value}");
        if let Some(entity) = self.inputs.get(key) {
            let current = self.values.borrow().get(key).cloned().unwrap_or_default();
            if current != text {
                self.values
                    .borrow_mut()
                    .insert(key.to_string(), text.clone());
                entity.update(cx, |state, cx| state.set_value(text.clone(), window, cx));
            }
            return entity.clone();
        }
        let initial = text.clone();
        let entity = cx.new(|cx| InputState::new(window, cx).default_value(initial.clone()));
        let field_key = key.to_string();
        let values = self.values.clone();
        let center = self.center.clone();
        let plugin_id = self.plugin_id.clone();
        let subscription = cx.subscribe(&entity, move |entity, event: &InputEvent, cx| {
            if !matches!(event, InputEvent::Change) {
                return;
            }
            let value = entity.read(cx).value().to_string();
            values.borrow_mut().insert(field_key.clone(), value.clone());
            let Ok(number) = value.trim().parse::<f64>() else {
                return;
            };
            if !number.is_finite() {
                return;
            }
            center.update(cx, |center, cx| {
                if let Err(error) = center.update_setting(
                    &plugin_id,
                    &field_key,
                    SettingValue::Number(number),
                    cx,
                ) {
                    tracing::warn!(plugin = %plugin_id, key = %field_key, %error, "插件设置写入失败");
                }
            });
        });
        self.subscriptions.push(subscription);
        self.values.borrow_mut().insert(key.to_string(), text);
        self.inputs.insert(key.to_string(), entity.clone());
        entity
    }

    fn render_field(
        &mut self,
        field: &SettingField,
        values: &SettingsValues,
        palette: &TokenPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let value = values.get(field.key()).cloned();
        let label = field.label().to_string();
        let description = field.description().map(str::to_string);
        let control = setting_control(field);

        let body = match control {
            SettingControl::Bool => {
                let checked = value
                    .as_ref()
                    .and_then(SettingValue::as_bool)
                    .unwrap_or(false);
                let key = field.key().to_string();
                let owner = self.center.clone();
                let plugin_id = self.plugin_id.clone();
                Switch::new(SharedString::from(format!("plugin-field-{key}")))
                    .checked(checked)
                    .on_change(move |checked, _, cx| {
                        owner.update(cx, |center, cx| {
                            let _ = center.update_setting(
                                &plugin_id,
                                &key,
                                SettingValue::Bool(*checked),
                                cx,
                            );
                        });
                    })
                    .into_any_element()
            }
            SettingControl::Text | SettingControl::Secret => {
                let secret = control == SettingControl::Secret;
                let text = value
                    .as_ref()
                    .and_then(SettingValue::as_text)
                    .unwrap_or_default()
                    .to_string();
                let width = text_control_width(control).unwrap_or(TEXT_CONTROL_WIDTH);
                let entity = self.text_input(field.key(), &text, secret, "未设置", window, cx);
                Input::new(&entity).small().w(width).into_any_element()
            }
            SettingControl::Path => {
                let directory = field.path_is_directory();
                let text = value
                    .as_ref()
                    .and_then(SettingValue::as_text)
                    .unwrap_or_default()
                    .to_string();
                let has_value = !text.trim().is_empty();
                let placeholder = if directory {
                    "点「选择目录…」或粘贴绝对路径"
                } else {
                    "点「选择文件…」或粘贴绝对路径"
                };
                let entity = self.text_input(field.key(), &text, false, placeholder, window, cx);
                let key = field.key().to_string();
                let width = text_control_width(SettingControl::Path).unwrap_or(PATH_INPUT_WIDTH);

                // 原生选择器：选中后回填输入框并立即落盘（`update_setting`
                // 内部会同步 `authorized_dirs`，插件随即看到新的授权根）。
                let picker = {
                    let center = self.center.clone();
                    let plugin_id = self.plugin_id.clone();
                    let values = self.values.clone();
                    let input = entity.clone();
                    let field_key = key.clone();
                    let options = path_prompt_options(field);
                    let label = path_picker_label(field).unwrap_or(PATH_PICK_FILE_LABEL);
                    Button::new(SharedString::from(format!("plugin-field-pick-{key}")))
                        .outline()
                        .small()
                        .label(label)
                        .on_click(move |_, window, cx| {
                            let Some(options) = options.clone() else {
                                return;
                            };
                            let receiver = cx.prompt_for_paths(options);
                            let center = center.clone();
                            let plugin_id = plugin_id.clone();
                            let values = values.clone();
                            let input = input.clone();
                            let field_key = field_key.clone();
                            window
                                .spawn(cx, async move |cx| {
                                    let Ok(Ok(Some(paths))) = receiver.await else {
                                        return;
                                    };
                                    let Some(path) = paths.into_iter().next() else {
                                        return;
                                    };
                                    let path_text = path.to_string_lossy().to_string();
                                    let values_key = field_key.clone();
                                    let write_key = field_key.clone();
                                    let written = path_text.clone();
                                    let result = cx.update(|window, cx| {
                                        values.borrow_mut().insert(values_key, path_text.clone());
                                        input.update(cx, |state, cx| {
                                            state.set_value(path_text, window, cx);
                                        });
                                        center.update(cx, |center, cx| {
                                            if let Err(error) = center.update_setting(
                                                &plugin_id,
                                                &write_key,
                                                SettingValue::Text(written),
                                                cx,
                                            ) {
                                                tracing::warn!(
                                                    plugin = %plugin_id,
                                                    key = %write_key,
                                                    %error,
                                                    "插件设置写入失败"
                                                );
                                            }
                                        });
                                    });
                                    if let Err(error) = result {
                                        tracing::warn!(
                                            plugin = %plugin_id,
                                            %error,
                                            "插件路径选择回调失败"
                                        );
                                    }
                                })
                                .detach();
                        })
                };

                // 「清空」：写回空串（空串在 Schema 里表示「未设置」）。
                let clear = {
                    let center = self.center.clone();
                    let plugin_id = self.plugin_id.clone();
                    let values = self.values.clone();
                    let input = entity.clone();
                    let field_key = key.clone();
                    Button::new(SharedString::from(format!("plugin-field-clear-{key}")))
                        .ghost()
                        .small()
                        .label("清空")
                        .on_click(move |_, window, cx| {
                            values.borrow_mut().insert(field_key.clone(), String::new());
                            input.update(cx, |state, cx| {
                                state.set_value(String::new(), window, cx);
                            });
                            center.update(cx, |center, cx| {
                                if let Err(error) = center.update_setting(
                                    &plugin_id,
                                    &field_key,
                                    SettingValue::Text(String::new()),
                                    cx,
                                ) {
                                    tracing::warn!(
                                        plugin = %plugin_id,
                                        key = %field_key,
                                        %error,
                                        "插件设置写入失败"
                                    );
                                }
                            });
                        })
                };

                h_flex()
                    .items_center()
                    .gap(px(Spacing::Xs.value()))
                    .child(div().w(width).child(Input::new(&entity).small().w_full()))
                    .child(picker)
                    .when(has_value, |this| this.child(clear))
                    .into_any_element()
            }
            SettingControl::Select => {
                let options = field.options().to_vec();
                let selected = value
                    .as_ref()
                    .and_then(SettingValue::as_text)
                    .map(str::to_string)
                    .unwrap_or_default();
                let index = options
                    .iter()
                    .position(|option| option.value == selected)
                    .unwrap_or(0);
                let key = field.key().to_string();
                let owner = self.center.clone();
                let plugin_id = self.plugin_id.clone();
                let values_source = options.clone();
                TabBar::new(SharedString::from(format!("plugin-field-tabs-{key}")))
                    .pill()
                    .small()
                    .selected_index(index)
                    .children(
                        options
                            .into_iter()
                            .map(|option| Tab::new().label(option.label)),
                    )
                    .on_click(move |index: &usize, _, cx| {
                        if let Some(option) = values_source.get(*index) {
                            owner.update(cx, |center, cx| {
                                let _ = center.update_setting(
                                    &plugin_id,
                                    &key,
                                    SettingValue::Text(option.value.clone()),
                                    cx,
                                );
                            });
                        }
                    })
                    .into_any_element()
            }
            SettingControl::Number => {
                let (min, max, step) = field.number_range().unwrap_or((0.0, 1.0, 1.0));
                let current = value
                    .as_ref()
                    .and_then(SettingValue::as_number)
                    .unwrap_or(min);
                let entity = self.number_input(field.key(), current, window, cx);
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(Spacing::Xs.value()))
                    .child(div().w(px(140.)).child(Input::new(&entity).small()))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(palette.muted)
                            .child(format!("范围 {min}–{max}，步进 {step}")),
                    )
                    .into_any_element()
            }
        };

        let mut row = v_flex().w_full().gap(px(Spacing::Xs.value())).child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(Spacing::Md.value()))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(
                            div()
                                .text_size(px(TextSize::Sm.value()))
                                .text_color(palette.foreground)
                                .child(label),
                        )
                        .when_some(description, |this, description| {
                            this.child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(palette.muted)
                                    .child(description),
                            )
                        }),
                )
                .child(div().flex_shrink_0().child(body)),
        );
        if control == SettingControl::Path {
            row = row.child(
                div()
                    .text_size(px(11.))
                    .text_color(palette.muted)
                    .child(format!(
                        "当前值：{}",
                        setting_display_value(field, value.as_ref())
                    )),
            );
        }
        row.into_any_element()
    }
}

impl Render for PluginSettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette_from_app(cx);
        let (name, fields, values, schema_error) = {
            let center = self.center.read(cx);
            let plugin = center.host().plugin(&self.plugin_id);
            let name = plugin
                .map(|plugin| plugin.manifest.name.clone())
                .unwrap_or_else(|| self.plugin_id.clone());
            let fields: Vec<SettingField> = plugin
                .map(|plugin| plugin.manifest.settings.clone())
                .unwrap_or_default();
            let values = center
                .host()
                .settings(&self.plugin_id)
                .cloned()
                .unwrap_or_default();
            let schema_error = plugin
                .and_then(|plugin| plugin.manifest.settings_schema().ok())
                .and_then(|schema| check_renderable(&schema).err());
            (name, fields, values, schema_error)
        };

        let mut content = v_flex().w_full().gap(GROUP_GAP).child(
            div()
                .w_full()
                .text_size(px(TextSize::Sm.value()))
                .text_color(palette.muted)
                .child(format!(
                    "{}（{}）的设置由插件清单声明，改动即时原子落盘并推送给插件。",
                    name, self.plugin_id
                )),
        );

        if let Some(key) = schema_error {
            content = content.child(
                div()
                    .w_full()
                    .text_size(px(TextSize::Sm.value()))
                    .text_color(palette.danger)
                    .child(format!("设置项 `{key}` 无法渲染，请升级宿主或插件")),
            );
        }

        if fields.is_empty() {
            content = content.child(
                v_flex()
                    .w_full()
                    .items_center()
                    .gap(px(Spacing::Xs.value()))
                    .py(px(Spacing::Xl.value()))
                    .child(
                        div()
                            .text_size(px(TextSize::Base.value()))
                            .text_color(palette.foreground)
                            .child("该插件没有声明设置项"),
                    )
                    .child(
                        div()
                            .text_size(px(TextSize::Sm.value()))
                            .text_color(palette.muted)
                            .child("在 plugin.toml 的 [[settings]] 里声明后会自动出现在这里"),
                    ),
            );
        } else {
            let rows: Vec<AnyElement> = fields
                .iter()
                .map(|field| self.render_field(field, &values, &palette, window, cx))
                .collect();
            let row_count = rows.len();
            let border = palette.border;
            content = content.child(
                v_flex()
                    .w_full()
                    .rounded(px(10.))
                    .bg(palette.surface)
                    .border_1()
                    .border_color(palette.border)
                    .px(px(14.))
                    .children(rows.into_iter().enumerate().map(move |(index, row)| {
                        // 行间分隔线与 `settings_group` 一致：最后一行不画。
                        div()
                            .w_full()
                            .py(px(10.))
                            .when(index + 1 < row_count, |this| {
                                this.border_b_1().border_color(border)
                            })
                            .child(row)
                    })),
            );
            let center = self.center.clone();
            let plugin_id = self.plugin_id.clone();
            content = content.child(
                h_flex().w_full().justify_end().child(
                    Button::new("plugin-settings-reset")
                        .outline()
                        .small()
                        .label("恢复默认值")
                        .on_click(move |_, _, cx| {
                            center.update(cx, |center, cx| {
                                let _ = center.reset_settings(&plugin_id, cx);
                            });
                        }),
                ),
            );
        }

        content.into_any_element()
    }
}

// ---------------------------------------------------------------------------
// 单元测试：权限徽章 / 设置控件映射 / Schema 预检
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::{
        check_renderable, path_picker_label, path_prompt_options, permission_badges,
        setting_control, setting_display_value, text_control_width, SettingControl,
    };
    use gpui_kit::px;
    use melody_plugin_api::{
        PermissionSpec, SelectOption, SettingField, SettingValue, SettingsSchema, SettingsValues,
    };

    fn all_fields() -> Vec<SettingField> {
        vec![
            SettingField::Bool {
                key: "enabled".to_string(),
                label: "启用".to_string(),
                description: None,
                default: true,
            },
            SettingField::Text {
                key: "title".to_string(),
                label: "标题".to_string(),
                description: Some("窗口标题".to_string()),
                default: "未命名".to_string(),
            },
            SettingField::Secret {
                key: "api-key".to_string(),
                label: "API Key".to_string(),
                description: None,
                default: String::new(),
            },
            SettingField::Select {
                key: "mode".to_string(),
                label: "模式".to_string(),
                description: None,
                options: vec![
                    SelectOption::new("fast", "快速"),
                    SelectOption::new("thorough", "彻底"),
                ],
                default: None,
            },
            SettingField::Path {
                key: "vault".to_string(),
                label: "文档目录".to_string(),
                description: None,
                directory: true,
                default: String::new(),
            },
            SettingField::Number {
                key: "limit".to_string(),
                label: "上限".to_string(),
                description: None,
                min: 1.0,
                max: 100.0,
                step: 1.0,
                default: None,
            },
        ]
    }

    #[test]
    fn every_setting_field_maps_to_a_native_control() {
        let fields = all_fields();
        let controls: Vec<SettingControl> = fields.iter().map(setting_control).collect();
        assert_eq!(
            controls,
            vec![
                SettingControl::Bool,
                SettingControl::Text,
                SettingControl::Secret,
                SettingControl::Select,
                SettingControl::Path,
                SettingControl::Number,
            ]
        );
        // 六个控件类型名互不重复（防止新增类型时复制粘贴漏改）。
        let keys: std::collections::BTreeSet<&str> =
            controls.iter().map(|control| control.key()).collect();
        assert_eq!(keys.len(), controls.len());

        let schema = SettingsSchema::new(fields).unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(check_renderable(&schema), Ok(()));
    }

    #[test]
    fn setting_display_value_masks_secrets_and_formats_scalars() {
        let secret = SettingField::Secret {
            key: "token".to_string(),
            label: "Token".to_string(),
            description: None,
            default: String::new(),
        };
        assert_eq!(
            setting_display_value(&secret, Some(&SettingValue::Text("abcd".to_string()))),
            "••••••"
        );
        assert_eq!(setting_display_value(&secret, None), "");
        assert_eq!(
            setting_display_value(&secret, Some(&SettingValue::Bool(true))),
            "true"
        );
        assert_eq!(
            setting_display_value(&secret, Some(&SettingValue::Number(3.5))),
            "3.5"
        );
        // 空密钥不做掩码（否则用户以为存了东西）。
        assert_eq!(
            setting_display_value(&secret, Some(&SettingValue::Text(String::new()))),
            ""
        );
    }

    #[test]
    fn path_setting_values_survive_schema_merge() {
        // 设置页写入的 Path 值必须能通过 Schema 校验并被保留（它是 fs 授权根）。
        let schema = SettingsSchema::new(vec![SettingField::Path {
            key: "vault".to_string(),
            label: "文档目录".to_string(),
            description: None,
            directory: true,
            default: String::new(),
        }])
        .unwrap_or_else(|error| panic!("{error}"));
        let mut saved = SettingsValues::new();
        saved.insert(
            "vault",
            SettingValue::Text("/Users/example/Documents".to_string()),
        );
        assert_eq!(
            schema
                .merge(&saved)
                .get("vault")
                .and_then(SettingValue::as_text),
            Some("/Users/example/Documents")
        );
        // 相对路径不是合法授权根，会被 Schema 拒绝并回退默认值。
        let mut invalid = SettingsValues::new();
        invalid.insert("vault", SettingValue::Text("../escape".to_string()));
        assert_eq!(
            schema
                .merge(&invalid)
                .get("vault")
                .and_then(SettingValue::as_text),
            Some("")
        );
    }

    #[test]
    fn text_secret_and_path_controls_declare_explicit_width() {
        // 回归：这三个控件在 `flex_shrink_0` 的行尾，只写 `w_full()` 会被左侧
        // `flex_1` 标签列压扁成约 24px。任何“去掉显式宽度”的改动都必须让它失败。
        for control in [
            SettingControl::Text,
            SettingControl::Secret,
            SettingControl::Path,
        ] {
            let width = text_control_width(control);
            let width = width.unwrap_or_else(|| panic!("{} 缺少显式宽度", control.key()));
            assert!(
                width >= px(200.),
                "{} 的宽度 {width:?} 太窄，输入框会被压扁",
                control.key()
            );
        }
        // 开关 / 标签栏 / 数值输入由组件自身决定宽度。
        for control in [
            SettingControl::Bool,
            SettingControl::Select,
            SettingControl::Number,
        ] {
            assert_eq!(text_control_width(control), None);
        }
    }

    #[test]
    fn path_fields_expose_native_picker_options() {
        let directory = SettingField::Path {
            key: "vault".to_string(),
            label: "文档目录".to_string(),
            description: None,
            directory: true,
            default: String::new(),
        };
        assert_eq!(path_picker_label(&directory), Some("选择目录…"));
        let options = path_prompt_options(&directory);
        let options = options.unwrap_or_else(|| panic!("目录字段必须提供原生选择器"));
        assert!(options.directories, "目录字段必须允许选目录");
        assert!(!options.files, "目录字段不应允许选文件");
        assert!(!options.multiple, "路径设置一律单选");
        assert!(options.prompt.is_some(), "选择面板必须有标题");

        let file = SettingField::Path {
            key: "template".to_string(),
            label: "新建文档模板".to_string(),
            description: None,
            directory: false,
            default: String::new(),
        };
        assert_eq!(path_picker_label(&file), Some("选择文件…"));
        let options = path_prompt_options(&file);
        let options = options.unwrap_or_else(|| panic!("文件字段必须提供原生选择器"));
        assert!(options.files, "文件字段必须允许选文件");
        assert!(!options.directories, "文件字段不应允许选目录");
        assert!(!options.multiple, "路径设置一律单选");

        // 非 Path 字段不能被画上选择器按钮（否则会多出一个无效入口）。
        for field in all_fields()
            .iter()
            .filter(|field| setting_control(field) != SettingControl::Path)
        {
            assert_eq!(
                path_picker_label(field),
                None,
                "{} 不应有选择器",
                field.key()
            );
            assert!(path_prompt_options(field).is_none());
        }
    }

    #[test]
    fn permission_badges_cover_every_declared_permission() {
        let permissions = PermissionSpec {
            fs_read: true,
            fs_write: true,
            http_domains: vec!["example.com".to_string(), "*.api.example.com".to_string()],
            kv: true,
            notifications: true,
            process_exec: true,
            bus_invoke: vec!["*".to_string()],
        };
        assert_eq!(
            permission_badges(&permissions),
            vec![
                "读取文件",
                "写入文件",
                "键值存储",
                "发送通知",
                "执行命令",
                "网络：2 个域名",
                "调用任意插件",
            ]
        );
        // 默认权限（全拒绝）不产出任何徽章。
        assert!(permission_badges(&PermissionSpec::default()).is_empty());

        let scoped = PermissionSpec {
            bus_invoke: vec!["melody.notes::notes.search".to_string()],
            ..PermissionSpec::default()
        };
        assert_eq!(permission_badges(&scoped), vec!["调用 1 个能力"]);
    }
}
