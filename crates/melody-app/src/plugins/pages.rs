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
//! - [`PluginSettingsPage`]：「设置 → 插件」下按 `SettingField` 自动生成的专属
//!   设置子页（修改即时原子落盘并推送）。插件本身的启停 / 市场浏览在插件中心
//!   （[`crate::plugins::hub`]）里，已经不再挂在这个设置分组下。

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
    rc::Rc,
    sync::{Arc, LazyLock, Mutex},
    time::Instant,
};

use gpui_kit::component::{
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState, TextareaState},
    select::{SearchableVec, SelectEvent, SelectState},
    slider::{SliderEvent, SliderState, SliderValue},
    switch::Switch,
    tab::{Tab, TabBar},
    v_flex, Icon, Sizable as _,
};
use gpui_kit::prelude::{
    FluentBuilder as _, InteractiveElement as _, StatefulInteractiveElement as _,
};
use gpui_kit::*;
use melody_core::{
    plugin::{DiscoveredPlugin, PluginsSettings},
    NotificationRequest,
};
use melody_plugin_api::{
    PermissionSpec, SettingField, SettingValue, SettingsSchema, SettingsValues, Spacing, TextSize,
    UiEvent, ViewNode, ViewSelectOption,
};

use crate::app_state::AppState;
use crate::motion::{animated_enter_flow, transition_id};
use crate::plugins::manager::{BuiltinDemoBackend, PluginBackend, PluginHost, PluginStatus};
use crate::plugins::mention_input::{detect_mention, MentionEntry, MentionSeed, MentionShared};
use crate::plugins::push_bridge::PushSignal;
use crate::plugins::renderer::{
    palette_from_app, render_view, InputSeed, PluginSelectItem, PluginViewHost, PluginViewState,
    PresenceFrame, SliderSeed, TokenPalette, ViewEventHandler, WidgetRegistry,
};
use crate::services::AppServices;
use melody_plugin_host::{HostActionRequest, PathPickMode};

/// 插件页面的内容内边距。
const PLUGIN_PAGE_PADDING: Pixels = px(24.);
/// 分组之间的垂直间距。
const GROUP_GAP: Pixels = px(16.);

/// 「打开插件页面」回调（参数是插件 id）。
pub type OpenPluginPage = Rc<dyn Fn(&str, &mut Window, &mut App)>;
/// 「打开插件设置子页」回调（参数是插件 id）。
pub type OpenPluginSettings = Rc<dyn Fn(&str, &mut Window, &mut App)>;

// ---------------------------------------------------------------------------
// 纯函数：权限徽章与设置控件分类（可单测）
// ---------------------------------------------------------------------------

/// 权限的语义类别：列表徽章、详情胶囊与市场卡片着色共用这一份分类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionKind {
    /// 读取授权目录。
    FsRead,
    /// 写入授权目录。
    FsWrite,
    /// 键值存储。
    Kv,
    /// 发送通知。
    Notifications,
    /// 执行命令。
    ProcessExec,
    /// 申请伪终端（交互式 shell / REPL）。
    Pty,
    /// 注册开机自启的后台守护进程。
    BackgroundDaemon,
    /// 监听本地端口（HTTP / WebSocket 服务）。
    LocalServer,
    /// 驱动系统自动化（AppleScript / 无障碍接口等）。
    OsAutomation,
    /// 联网。
    Http,
    /// 调用其他插件的能力。
    Bus,
}

impl PermissionKind {
    /// 是否高风险：写入 / 执行 / 四项 V3 高危权限 / 联网会碰到用户数据、
    /// 系统进程、常驻进程、本地端口或外部网络，其余都是纯本地、影响有限的能力。
    pub fn is_risky(self) -> bool {
        matches!(
            self,
            Self::FsWrite
                | Self::ProcessExec
                | Self::Pty
                | Self::BackgroundDaemon
                | Self::LocalServer
                | Self::OsAutomation
                | Self::Http
        )
    }
}

/// 权限声明对应的中文徽章（按固定顺序，未声明的权限不产出）。
///
/// 界面着色需要风险标记，一律走 [`permission_badges_with_risk`]；这里保留纯
/// 文案版本，供只关心「声明了哪些权限」的调用方与单测使用。
#[cfg_attr(not(test), allow(dead_code))]
pub fn permission_badges(permissions: &PermissionSpec) -> Vec<String> {
    permission_badges_with_risk(permissions)
        .into_iter()
        .map(|(label, _)| label)
        .collect()
}

/// 权限声明对应的中文徽章 + 风险标记（写入 / 执行 / 联网算高风险）。
///
/// 文案与顺序和 [`permission_badges`] 完全一致，多带的布尔值只用于着色：
/// 列表卡片与详情页据此把「真正需要留神的权限」轻轻点出来，其余保持中性灰，
/// 不再整排刷成警示色。
pub fn permission_badges_with_risk(permissions: &PermissionSpec) -> Vec<(String, bool)> {
    permission_badges_by_kind(permissions)
        .into_iter()
        .map(|(label, kind)| (label, kind.is_risky()))
        .collect()
}

/// 带语义类别的权限徽章（[`permission_badges_with_risk`] 的内部形态）。
fn permission_badges_by_kind(permissions: &PermissionSpec) -> Vec<(String, PermissionKind)> {
    use PermissionKind::{
        BackgroundDaemon, Bus, FsRead, FsWrite, Http, Kv, LocalServer, Notifications, OsAutomation,
        ProcessExec, Pty,
    };

    let mut badges = Vec::new();
    if permissions.fs_read {
        badges.push(("读取文件".to_string(), FsRead));
    }
    if permissions.fs_write {
        badges.push(("写入文件".to_string(), FsWrite));
    }
    if permissions.kv {
        badges.push(("键值存储".to_string(), Kv));
    }
    if permissions.notifications {
        badges.push(("发送通知".to_string(), Notifications));
    }
    if permissions.process_exec {
        badges.push(("执行命令".to_string(), ProcessExec));
    }
    if permissions.pty {
        badges.push(("申请终端".to_string(), Pty));
    }
    if permissions.background_daemon {
        badges.push(("后台常驻".to_string(), BackgroundDaemon));
    }
    if permissions.local_server {
        badges.push(("本地端口".to_string(), LocalServer));
    }
    if permissions.os_automation {
        badges.push(("系统自动化".to_string(), OsAutomation));
    }
    if !permissions.http_domains.is_empty() {
        badges.push((
            format!("网络：{} 个域名", permissions.http_domains.len()),
            Http,
        ));
    }
    if permissions.allows_any_bus_target() {
        badges.push(("调用任意插件".to_string(), Bus));
    } else if !permissions.bus_invoke.is_empty() {
        badges.push((format!("调用 {} 个能力", permissions.bus_invoke.len()), Bus));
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
    /// 语义图标名（`navigation.icon` 原值；也是自定义图标不可用时的回退）。
    pub icon: String,
    /// 已校验的包内自定义图标路径（`.svg` / `.png`）。
    pub custom_icon_path: Option<PathBuf>,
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
    /// 已启动的 MCP 桥；插件启停 / 重载 / 装卸后广播 `tools/list_changed`。
    mcp_bridge: Option<Arc<melody_mcp_bridge::McpBridge>>,
    registry: WidgetRegistry,
    /// 插件 `host:notifications` 的入队缓冲：每帧操作结束后交给
    /// [`crate::services::NotificationController`] 走宿主通知链路。
    plugin_notifications: Arc<melody_plugin_host::QueueNotificationSink>,
    /// 每次启停/重载/重扫都自增：壳层据此重建 Icon Rail 与命令目录。
    revision: u64,
    /// 最近一次操作失败的原因（管理页顶部提示）。
    last_error: Option<String>,
    /// 正在被安装 / 更新替换的插件：临时暂停「按配置自动恢复启用」，
    /// 避免后台下载期间又把旧实例拉起来占住文件句柄（Windows 必需）。
    suspended: BTreeSet<String>,
    /// 渲染线程上的常驻推流任务：`wait` → 合批应用 → `cx.notify()`。
    /// 保存句柄只为「随插件中心一起存活」，Drop 时任务自然取消。
    _push_task: Option<Task<()>>,
    /// 终端字节流的接收缓冲（Transient，按面板 id 索引）。
    terminal_output: BTreeMap<String, Vec<u8>>,
    /// 用户在本次会话里通过原生选择器选过的目录（动态授权只接受这些路径）。
    picked_dirs: BTreeMap<String, BTreeSet<PathBuf>>,
    /// 通知点击请求的插件页跳转（壳层在下一帧渲染时消费）。
    pending_open_plugin: Option<String>,
    /// 插件子窗口记账（句柄 + 内容树 + 用户关闭队列）。
    windows: crate::plugins::window_manager::PluginWindowManager,
    /// 每个子窗口的「用户关闭」观察者。随窗口登记一起释放，否则长会话里
    /// 每次开窗都会在 App 上留一个永不触发的闭包。
    window_closed_subs: BTreeMap<(String, String), Subscription>,
    _app_state_observation: Subscription,
}

impl PluginCenter {
    /// 构造插件中心：装配 WASM + Sidecar 复合后端、扫描目录、按配置恢复启停，
    /// 注册推流唤醒桥并订阅配置变化。
    pub fn new(app_state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let config_root = app_state.read(cx).config_root();
        let plugin_notifications = Arc::new(melody_plugin_host::QueueNotificationSink::default());
        // 复合后端：WASM 与旁路进程按清单里的 `runtime_tier` 路由。Tier 1 插件
        // 继续走原 Wasmtime 后端，行为与 PL-18 完全一致；sidecar 是新增路径。
        let (backend, last_error) = match melody_plugin_host::WasmPluginBackend::new(
            melody_plugin_host::WasmPluginConfig::new(&config_root)
                .with_notifications(plugin_notifications.clone()),
        ) {
            Ok(wasm) => {
                let sidecar = melody_plugin_host::SidecarPluginBackend::new(
                    melody_plugin_host::SidecarConfig::new(&config_root),
                );
                (
                    Box::new(melody_plugin_host::CompositePluginBackend::new(
                        wasm, sidecar,
                    )) as Box<dyn PluginBackend>,
                    None,
                )
            }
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
        host.set_push_notification_sink(plugin_notifications.clone());

        // 唤醒桥：读线程只碰 `PushSignal`（Send + Sync），渲染线程上的任务被
        // `Waker` 唤醒后回到 `PluginCenter` 合批应用补丁。回调里不捕获
        // `AsyncApp`（`AppCell` 不是 `Sync`，捕获了就没法当 `WakeCallback`）。
        let push_signal = Arc::new(PushSignal::new());
        let wake_signal = Arc::clone(&push_signal);
        host.set_wake_callback(Arc::new(move |_plugin_id| {
            wake_signal.notify(_plugin_id);
        }));

        let settings = app_state.read(cx).plugins_settings().clone();
        host.apply_enabled(&settings);
        let observation = cx.observe(&app_state, |this, _, cx| this.sync_from_config(cx));

        // 常驻前台任务：没有推流时停在 `Pending`，零定时器、零轮询。
        let task_signal = Arc::clone(&push_signal);
        let push_task = cx.spawn(async move |this, cx| loop {
            let plugin_id = task_signal.wait().await;
            let alive = this.update(cx, |center, cx| center.handle_push_wakeup(&plugin_id, cx));
            if alive.is_err() {
                break;
            }
        });

        let center = Self {
            host,
            app_state,
            mcp_bridge: None,
            registry: WidgetRegistry::builtin(),
            plugin_notifications,
            revision: 0,
            last_error,
            suspended: BTreeSet::new(),
            _push_task: Some(push_task),
            terminal_output: BTreeMap::new(),
            picked_dirs: BTreeMap::new(),
            pending_open_plugin: None,
            windows: crate::plugins::window_manager::PluginWindowManager::new(),
            window_closed_subs: BTreeMap::new(),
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

    /// 把插件声明的图片 `src` 解析成本地路径。
    ///
    /// 安全边界与 `host:fs` 一致：`plugin:` 只能落在插件包内；`file:` 只能
    /// 落在插件包、配置目录或该插件的授权目录内（`canonicalize` 后再比对，
    /// 包内软链指向包外同样被拒绝）。文件大小超过
    /// [`MAX_PLUGIN_IMAGE_BYTES`] 也拒绝，避免一帧解码几百 MB 的图片。
    pub fn resolve_image_path(&self, plugin_id: &str, src: &str) -> Result<PathBuf, String> {
        const MAX_PLUGIN_IMAGE_BYTES: u64 = 32 * 1024 * 1024;
        let Some((scheme, rest)) = src.split_once(':') else {
            return Err("图片地址必须以 plugin: 或 file: 开头".to_string());
        };
        let plugin = self
            .host
            .plugin(plugin_id)
            .ok_or_else(|| format!("未找到插件 `{plugin_id}`"))?;
        let candidate = match scheme {
            "plugin" => {
                if !melody_plugin_api::is_safe_relative_path(rest) {
                    return Err("图片路径不是安全的包内相对路径".to_string());
                }
                plugin.package_dir.join(rest)
            }
            "file" => PathBuf::from(rest),
            _ => return Err("图片地址必须以 plugin: 或 file: 开头".to_string()),
        };
        let canonical = std::fs::canonicalize(&candidate)
            .map_err(|error| format!("图片不可读：{}：{error}", candidate.display()))?;
        let mut roots: Vec<PathBuf> = Vec::new();
        if let Ok(root) = std::fs::canonicalize(&plugin.package_dir) {
            roots.push(root);
        }
        if let Ok(root) = std::fs::canonicalize(self.host.config_root()) {
            roots.push(root);
        }
        for root in self.host.authorized_roots(plugin_id) {
            if let Ok(root) = std::fs::canonicalize(root) {
                roots.push(root);
            }
        }
        if !roots.iter().any(|root| canonical.starts_with(root)) {
            return Err("图片路径不在插件包或授权目录内".to_string());
        }
        let metadata =
            std::fs::metadata(&canonical).map_err(|error| format!("读取图片信息失败：{error}"))?;
        if !metadata.is_file() {
            return Err("图片路径不是普通文件".to_string());
        }
        if metadata.len() > MAX_PLUGIN_IMAGE_BYTES {
            return Err(format!(
                "图片过大（{} 字节，上限 {MAX_PLUGIN_IMAGE_BYTES}）",
                metadata.len()
            ));
        }
        Ok(canonical)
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

    /// 已启用插件的快照（按用户在 Icon Rail 上自定义的顺序）。
    ///
    /// 排序规则见 [`melody_core::PluginsSettings::sort_rail_plugins`]：
    /// `rail_order` 命中的插件按名次排前面，其余按 `navigation.order` → id。
    /// Icon Rail、`...` 溢出菜单、⌘K 命令目录与启动默认页共用这一份顺序。
    pub fn enabled_summaries(&self, cx: &App) -> Vec<PluginSummary> {
        let settings = self.app_state.read(cx).plugins_settings().clone();
        let enabled: Vec<PluginSummary> = self
            .summaries(cx)
            .into_iter()
            .filter(|summary| summary.enabled)
            .collect();
        settings.sort_rail_plugins(
            enabled,
            |summary| summary.id.as_str(),
            |summary| summary.order,
        )
    }

    /// 启用 / 停用一个插件：先改运行时，再把配置写回 `AppState`（防抖原子落盘）。
    /// 接入宿主的 MCP 桥，并把当前 MCP 禁用列表同步过去。
    pub fn set_mcp_bridge(
        &mut self,
        bridge: Option<Arc<melody_mcp_bridge::McpBridge>>,
        cx: &mut Context<Self>,
    ) {
        if let Some(bridge) = &bridge {
            bridge.set_disabled_plugins(self.app_state.read(cx).mcp_disabled_plugins().to_vec());
        }
        self.mcp_bridge = bridge;
        self.notify_mcp_tools();
    }

    /// 插件当前是否通过 MCP 暴露给 Agent（须同时满足「已启用」与「未被用户关闭」）。
    pub fn is_mcp_exposed(&self, plugin_id: &str, cx: &App) -> bool {
        self.app_state
            .read(cx)
            .plugins_settings()
            .is_enabled(plugin_id)
            && self.app_state.read(cx).is_plugin_mcp_exposed(plugin_id)
    }

    /// 插件中心里的 MCP 开关：写配置并立刻广播 `tools/list_changed`。
    pub fn set_plugin_mcp_exposed(
        &mut self,
        plugin_id: &str,
        exposed: bool,
        cx: &mut Context<Self>,
    ) {
        let changed = self.app_state.update(cx, |state, cx| {
            state.set_plugin_mcp_exposed(plugin_id, exposed, cx)
        });
        if changed {
            if let Some(bridge) = &self.mcp_bridge {
                bridge
                    .set_disabled_plugins(self.app_state.read(cx).mcp_disabled_plugins().to_vec());
            }
            self.notify_mcp_tools();
        }
        cx.notify();
    }

    fn notify_mcp_tools(&self) {
        if let Some(bridge) = &self.mcp_bridge {
            bridge.notify_tools_changed();
        }
    }

    pub fn set_enabled(&mut self, plugin_id: &str, enabled: bool, cx: &mut Context<Self>) {
        self.host.set_enabled(plugin_id, enabled);
        if !enabled {
            // 停用即卸载：终端缓冲与拖拽/滚动缓存都不该跨会话残留，
            // 插件名下所有子窗口必须立刻关闭（不留悬空窗口）。
            self.clear_plugin_push_cache(plugin_id);
            self.close_windows_for(plugin_id, cx);
        }
        if let Err(error) = self.app_state.update(cx, |state, cx| {
            state.set_plugin_enabled(plugin_id, enabled, cx)
        }) {
            tracing::warn!(plugin = %plugin_id, %error, "插件启停状态写入配置失败");
        }
        self.revision = self.revision.wrapping_add(1);
        self.apply_auto_disabled(cx);
        self.notify_mcp_tools();
        self.drain_plugin_notifications(cx);
        cx.notify();
    }

    /// 切换插件在 Icon Rail 上的固定状态（`...` 菜单的图钉）。
    ///
    /// 只写配置；运行时状态与启停无关。返回是否发生了实际变更。
    pub fn set_rail_pinned(
        &mut self,
        plugin_id: &str,
        pinned: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let changed = {
            let settings = self.app_state.read(cx).plugins_settings();
            settings.is_rail_pinned(plugin_id) != pinned
        };
        if !changed {
            return false;
        }
        if let Err(error) = self.app_state.update(cx, |state, cx| {
            state.set_rail_plugin_pinned(plugin_id, pinned, cx)
        }) {
            tracing::warn!(plugin = %plugin_id, %error, "Icon Rail 固定状态写入配置失败");
            return false;
        }
        cx.notify();
        true
    }

    /// 拖拽排序落位：把 `dragged_id` 移到 `target_id` 的前 / 后并持久化。
    ///
    /// 以当前有效（已按用户顺序排好）的已启用插件序列为基准，保证写回的
    /// `rail_order` 既不重复也不缺失。返回是否真的改变了配置。
    pub fn move_rail_plugin(
        &mut self,
        dragged_id: &str,
        target_id: &str,
        insert_after: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let ordered: Vec<String> = self
            .enabled_summaries(cx)
            .into_iter()
            .map(|summary| summary.id)
            .collect();
        let changed = self.app_state.update(cx, |state, cx| {
            state.move_rail_plugin(&ordered, dragged_id, target_id, insert_after, cx)
        });
        if changed {
            cx.notify();
        }
        changed
    }

    /// 热重载一个插件。
    pub fn reload(&mut self, plugin_id: &str, cx: &mut Context<Self>) {
        self.last_error = None;
        self.clear_plugin_push_cache(plugin_id);
        // 重载会销毁旧实例：旧实例开的窗口必须一起走，否则新实例拿到的
        // `window_id` 会撞上一个还活着的旧窗口。
        self.close_windows_for(plugin_id, cx);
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
        self.apply_auto_disabled(cx);
        self.notify_mcp_tools();
        self.drain_plugin_notifications(cx);
        cx.notify();
    }

    /// 重新扫描插件目录，并按当前配置恢复启停。
    pub fn rescan(&mut self, cx: &mut Context<Self>) {
        self.last_error = None;
        // 重扫可能换掉插件目录：所有面板缓冲一律作废，避免旧插件复活后
        // 终端里读到上一次会话的字节；子窗口同理，一律关闭后重新按需打开。
        self.terminal_output.clear();
        let known: Vec<String> = self.windows.plugin_ids();
        for plugin_id in known {
            self.close_windows_for(&plugin_id, cx);
        }
        self.host.rescan();
        let settings = self.effective_plugins_settings(cx);
        self.host.apply_enabled(&settings);
        self.revision = self.revision.wrapping_add(1);
        self.apply_auto_disabled(cx);
        self.notify_mcp_tools();
        self.drain_plugin_notifications(cx);
        cx.notify();
    }

    /// 安装 / 更新前：停用并卸载运行中的 WASM 实例，释放文件句柄。
    ///
    /// 只改运行时、不动 `AppConfig::plugins`：配置里的「已启用」会被
    /// [`Self::suspended`] 暂时压住，装完后
    /// [`Self::finish_marketplace_install`] 重新扫描即可自动恢复。
    pub fn suspend_for_marketplace_install(&mut self, plugin_id: &str, cx: &mut Context<Self>) {
        self.suspended.insert(plugin_id.to_string());
        self.clear_plugin_push_cache(plugin_id);
        self.close_windows_for(plugin_id, cx);
        if self.host.plugin(plugin_id).is_some() {
            self.host.set_enabled(plugin_id, false);
        }
        self.revision = self.revision.wrapping_add(1);
        self.notify_mcp_tools();
        cx.notify();
    }

    /// 安装 / 更新结束（无论成功失败）：解除暂停并按配置恢复启停。
    ///
    /// 成功时新版本立刻生效；失败时旧版本被重新拉起，用户无感。
    pub fn finish_marketplace_install(&mut self, plugin_id: &str, cx: &mut Context<Self>) {
        self.suspended.remove(plugin_id);
        self.rescan(cx);
    }

    /// 卸载插件：停用实例 → 清理配置记录 → 删除目录 → 重新扫描。
    ///
    /// 必须先停用并卸载 WASM 实例（`host.set_enabled(false)` 会 `unload`），
    /// 否则 Windows 上打开的文件句柄会让目录删不掉。
    pub fn uninstall_plugin(
        &mut self,
        plugin_id: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.suspended.insert(plugin_id.to_string());
        self.close_windows_for(plugin_id, cx);
        if self.host.plugin(plugin_id).is_some() {
            self.host.set_enabled(plugin_id, false);
        }

        let mut settings = self.app_state.read(cx).plugins_settings().clone();
        settings.forget_plugin(plugin_id);
        self.app_state
            .update(cx, |state, cx| state.set_plugins_settings(settings, cx));

        let config_root = self.host.config_root().to_path_buf();
        let result = melody_core::uninstall_plugin(&config_root, plugin_id)
            .map(|_| ())
            .map_err(|error| error.to_string());

        self.suspended.remove(plugin_id);
        self.rescan(cx);
        if let Err(error) = &result {
            self.last_error = Some(error.clone());
            cx.notify();
        }
        result
    }

    /// 当前生效的插件配置：剔除正在被安装/更新替换的插件。
    fn effective_plugins_settings(&self, cx: &App) -> PluginsSettings {
        let mut settings = self.app_state.read(cx).plugins_settings().clone();
        if !self.suspended.is_empty() {
            settings.enabled.retain(|id| !self.suspended.contains(id));
        }
        settings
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
        self.apply_auto_disabled(cx);
        self.drain_plugin_notifications(cx);
        cx.notify();
    }

    /// 把来自插件子窗口的 UI 事件转交插件（带窗口上下文）。
    ///
    /// 与 [`Self::dispatch`] 的唯一区别是事件信封里的 `window_id`：插件据此
    /// 知道「哪个窗口里的按钮被点了」，主窗口的事件仍然走 `dispatch`。
    pub fn dispatch_in_window(
        &mut self,
        plugin_id: &str,
        window_id: Option<&str>,
        event: UiEvent,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = self.host.dispatch_in_window(plugin_id, window_id, event) {
            self.last_error = Some(error.to_string());
        }
        self.apply_auto_disabled(cx);
        self.drain_plugin_notifications(cx);
        cx.notify();
    }

    // -----------------------------------------------------------------------
    // 旁路进程推流（PL-19）
    // -----------------------------------------------------------------------

    /// 唤醒桥的回调目标：合批应用一个插件的全部待处理推流。
    ///
    /// 由常驻前台任务在**渲染线程**上调用；`push_bridge` 保证同一插件的连续
    /// 唤醒只排队一次，因此一帧内的多次推流在这里一次处理完。
    pub fn handle_push_wakeup(&mut self, plugin_id: &str, cx: &mut Context<Self>) {
        let pushes = self.host.drain_push_events(plugin_id);
        for push in pushes {
            match push {
                melody_plugin_host::PluginPush::TerminalOutput { pane_id, bytes } => {
                    if bytes.is_empty() {
                        continue;
                    }
                    if !pane_belongs_to(plugin_id, &pane_id) {
                        // 面板 id 不是这个插件报的：拒绝写入，防止跨插件投毒。
                        tracing::warn!(plugin = %plugin_id, %pane_id, "丢弃归属不符的终端推流");
                        continue;
                    }
                    let buffer = self.terminal_output.entry(pane_id).or_default();
                    buffer.extend_from_slice(&bytes);
                    // 终端转录只保留最近 1 MiB：没有终端面板消费时也不无限增长。
                    const MAX_TERMINAL_BACKLOG: usize = 1024 * 1024;
                    if buffer.len() > MAX_TERMINAL_BACKLOG {
                        let overflow = buffer.len() - MAX_TERMINAL_BACKLOG;
                        buffer.drain(..overflow);
                    }
                }
                melody_plugin_host::PluginPush::HostAction(action) => {
                    self.handle_host_action(action, cx);
                }
                melody_plugin_host::PluginPush::Window(request) => {
                    self.handle_window_request(plugin_id, request, cx);
                }
                _ => {}
            }
        }
        self.apply_auto_disabled(cx);
        // 同一次唤醒里可能还夹着 `host:notifications` 的 WASM 侧入队。
        self.drain_plugin_notifications(cx);
        cx.notify();
    }

    // -----------------------------------------------------------------------
    // 插件子窗口（open_window / update_window / close_window）
    // -----------------------------------------------------------------------

    /// 处理一次子窗口请求。
    ///
    /// 校验与真正的窗口操作都在渲染线程上完成（`PluginWindowManager` 是唯一
    /// 持有句柄的地方）。结果经 `respond_host_action` 回填；插件没给
    /// `request_id` 时只记日志。
    fn handle_window_request(
        &mut self,
        plugin_id: &str,
        request: melody_plugin_host::WindowRequest,
        cx: &mut Context<Self>,
    ) {
        let outcome = match &request.action {
            melody_plugin_host::WindowAction::Open(spec) => {
                self.open_plugin_window(plugin_id, spec, cx)
            }
            melody_plugin_host::WindowAction::Update(update) => {
                self.update_plugin_window(plugin_id, update, cx)
            }
            melody_plugin_host::WindowAction::Close(close) => {
                self.close_plugin_window(plugin_id, &close.window_id, cx)
            }
        };
        if let Some(request_id) = request.request_id {
            let (ok, error) = (outcome.is_ok(), outcome.error());
            if let Err(error) = self
                .host
                .respond_host_action(plugin_id, request_id, ok, None, error)
            {
                tracing::warn!(plugin = %plugin_id, %error, "回填窗口请求结果失败");
            }
        } else if let Some(reason) = outcome.error() {
            tracing::warn!(plugin = %plugin_id, %reason, "插件窗口请求被拒绝");
        }
    }

    /// 打开（或聚焦）一个子窗口。
    ///
    /// 同一 `window_id` 已经存在时不再开新窗口：把内容更新进已有窗口并聚焦，
    /// 这既符合「幂等 open」的直觉，也堵住了插件用重复 open 刷屏的路径。
    fn open_plugin_window(
        &mut self,
        plugin_id: &str,
        spec: &melody_plugin_api::WindowSpec,
        cx: &mut Context<Self>,
    ) -> crate::plugins::window_manager::WindowOutcome {
        use crate::plugins::window_manager::WindowOutcome;

        let Ok(spec) = spec.clone().normalized() else {
            return WindowOutcome::Rejected("窗口参数非法".to_string());
        };
        // 重复 open = 聚焦 + 更新，不开第二个窗口。
        if self.windows.contains(plugin_id, &spec.window_id) {
            let outcome = self
                .windows
                .update_view(plugin_id, &spec.window_id, spec.view.clone());
            if outcome.is_ok() {
                if let Some(handle) = self.windows.handle_of(plugin_id, &spec.window_id) {
                    let _ = handle.update(cx, |_, window, _| {
                        window.activate_window();
                        window.refresh();
                    });
                }
                // 窗口根视图订阅了插件中心：通知它才会重绘成新树。
                cx.notify();
            }
            return outcome;
        }
        // 先登记再开窗：开窗失败时把登记回滚，避免留下「有记录没窗口」。
        let registered = self.windows.register(plugin_id, &spec);
        if !registered.is_ok() {
            return registered;
        }
        match self.spawn_plugin_window(plugin_id, &spec, cx) {
            Ok(handle) => {
                self.windows
                    .attach_handle(plugin_id, &spec.window_id, handle);
                WindowOutcome::Opened
            }
            Err(error) => {
                // 开窗失败：回滚登记，避免留下「有记录没窗口」。
                let _ = self.windows.take(plugin_id, &spec.window_id);
                WindowOutcome::Rejected(error)
            }
        }
    }

    /// 更新子窗口内容（整树或补丁）。
    fn update_plugin_window(
        &mut self,
        plugin_id: &str,
        update: &melody_plugin_api::WindowUpdate,
        cx: &mut Context<Self>,
    ) -> crate::plugins::window_manager::WindowOutcome {
        use crate::plugins::window_manager::WindowOutcome;

        if let Err(error) = update.validate() {
            return WindowOutcome::Rejected(error.to_string());
        }
        let outcome = match (&update.view, &update.patches) {
            (Some(view), _) => self
                .windows
                .update_view(plugin_id, &update.window_id, view.clone()),
            (None, Some(patches)) => self
                .windows
                .patch_view(plugin_id, &update.window_id, patches),
            (None, None) => WindowOutcome::Rejected("update_window 缺少内容".to_string()),
        };
        // 内容变了就刷新窗口（句柄失效时静默忽略：窗口可能刚被用户关掉）。
        if outcome.is_ok() {
            if let Some(handle) = self.windows.handle_of(plugin_id, &update.window_id) {
                let _ = handle.update(cx, |_, window, _| window.refresh());
            }
            cx.notify();
        }
        outcome
    }

    /// 关闭一个子窗口（插件主动请求）。
    fn close_plugin_window(
        &mut self,
        plugin_id: &str,
        window_id: &str,
        cx: &mut Context<Self>,
    ) -> crate::plugins::window_manager::WindowOutcome {
        use crate::plugins::window_manager::WindowOutcome;

        self.window_closed_subs
            .remove(&(plugin_id.to_string(), window_id.to_string()));
        let Some((_, handle)) = self.windows.take(plugin_id, window_id) else {
            return WindowOutcome::Rejected(format!("窗口 `{window_id}` 不存在"));
        };
        if let Some(handle) = handle {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
        WindowOutcome::Closed
    }

    /// 真正创建一个 GPUI 窗口并把内容交给 [`PluginWindowView`] 渲染。
    fn spawn_plugin_window(
        &mut self,
        plugin_id: &str,
        spec: &melody_plugin_api::WindowSpec,
        cx: &mut Context<Self>,
    ) -> Result<AnyWindowHandle, String> {
        use melody_plugin_api::{
            MAX_WINDOW_HEIGHT, MAX_WINDOW_WIDTH, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH,
        };

        let width = spec
            .width_or_default()
            .clamp(MIN_WINDOW_WIDTH, MAX_WINDOW_WIDTH);
        let height = spec
            .height_or_default()
            .clamp(MIN_WINDOW_HEIGHT, MAX_WINDOW_HEIGHT);
        // 以主显示器的可见区域中心摆放，多窗口时按已有窗口数错开一点，
        // 避免插件一口气开三个窗口时完全重叠。`register` 已经把这个新窗口
        // 记进表里，因此要减 1 才是「之前已有几个」。
        let offset = (self.windows.count_for(plugin_id).saturating_sub(1) as f32) * 28.0;
        let (origin_x, origin_y) = cx
            .primary_display()
            .map(|display| {
                let bounds = display.visible_bounds();
                let x = bounds.origin.x + (bounds.size.width - px(width)) / 2.0 + px(offset);
                let y = bounds.origin.y + (bounds.size.height - px(height)) / 2.0 + px(offset);
                (x, y)
            })
            .unwrap_or_else(|| (px(120.) + px(offset), px(120.) + px(offset)));

        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(origin_x, origin_y),
                size: size(px(width), px(height)),
            })),
            titlebar: Some(TitlebarOptions {
                title: Some(spec.title.clone().into()),
                appears_transparent: false,
                traffic_light_position: None,
            }),
            focus: true,
            show: true,
            // 置顶浮窗用 `Floating`（在父窗口之上），普通子窗口用 `Normal`。
            kind: if spec.floating {
                WindowKind::Floating
            } else {
                WindowKind::Normal
            },
            is_resizable: true,
            is_minimizable: true,
            window_min_size: Some(size(px(MIN_WINDOW_WIDTH), px(MIN_WINDOW_HEIGHT))),
            window_background: WindowBackgroundAppearance::Opaque,
            ..WindowOptions::default()
        };

        let center = cx.entity();
        let plugin_id_owned = plugin_id.to_string();
        let window_id_owned = spec.window_id.clone();
        let handle = cx
            .open_window(options, move |window, cx| {
                cx.new(|cx| {
                    PluginWindowView::new(
                        plugin_id_owned.clone(),
                        window_id_owned.clone(),
                        center.clone(),
                        window,
                        cx,
                    )
                })
            })
            .map_err(|error| format!("打开插件窗口失败：{error}"))?;

        // 用户点关闭按钮时：登记一条「待通知插件」，并清掉宿主侧句柄。
        // 订阅随窗口登记一起保存，窗口回收时一并释放。
        let closed_center = cx.entity();
        let closed_plugin = plugin_id.to_string();
        let closed_window = spec.window_id.clone();
        let closed_handle = handle.window_id();
        let subscription = cx.on_window_closed(move |cx, closed_id| {
            if closed_id != closed_handle {
                return;
            }
            closed_center.update(cx, |center, _| {
                center.windows.detach_handle(&closed_plugin, &closed_window);
                center
                    .windows
                    .note_user_closed(&closed_plugin, &closed_window);
            });
        });
        self.window_closed_subs.insert(
            (plugin_id.to_string(), spec.window_id.clone()),
            subscription,
        );

        Ok(handle.into())
    }

    /// 把「用户关闭了子窗口」的通知派发给插件，并清掉记账。
    ///
    /// 由壳层每帧调用一次；插件收到 [`UiEvent::WindowClosed`] 后应把该
    /// `window_id` 当成已不存在。
    pub fn flush_closed_windows(&mut self, _cx: &mut Context<Self>) {
        let closed = self.windows.drain_user_closed();
        for (plugin_id, window_id) in closed {
            self.window_closed_subs
                .remove(&(plugin_id.clone(), window_id.clone()));
            self.windows.take(&plugin_id, &window_id);
            if let Err(error) = self.host.dispatch(
                &plugin_id,
                UiEvent::WindowClosed {
                    window_id: window_id.clone(),
                },
            ) {
                tracing::warn!(plugin = %plugin_id, %window_id, %error, "派发窗口关闭事件失败");
            }
        }
    }

    /// 某个插件当前打开的子窗口数（诊断 / 测试）。
    #[allow(dead_code)]
    pub fn window_count_for(&self, plugin_id: &str) -> usize {
        self.windows.count_for(plugin_id)
    }

    /// 关闭某个插件名下的全部子窗口（停用 / 重载 / 卸载 / 故障时调用）。
    ///
    /// 先摘登记再关窗口：即使 `remove_window` 因为窗口已销毁而失败，也不会
    /// 留下「有登记没窗口」的幽灵条目。
    fn close_windows_for(&mut self, plugin_id: &str, cx: &mut Context<Self>) {
        self.window_closed_subs
            .retain(|(owner, _), _| owner != plugin_id);
        // `take_all_for` 会先把该插件推进到下一代并丢弃旧代次的关闭通知，
        // 因此即使用户关窗后、通知还没派发就赶上回收，旧记录也不会射向新实例。
        let windows = self.windows.take_all_for(plugin_id);
        for (window, handle) in windows {
            if let Some(handle) = handle {
                let _ = handle.update(cx, |_, window_ref, _| window_ref.remove_window());
            }
            tracing::debug!(
                plugin = %plugin_id,
                window = %window.window_id,
                "插件停用，已关闭其子窗口"
            );
        }
    }

    /// 执行插件请求的宿主动作（剪贴板 / 原生选择器 / 动态授权目录）。
    fn handle_host_action(&mut self, action: HostActionRequest, cx: &mut Context<Self>) {
        match action {
            HostActionRequest::ClipboardWrite { text, .. } => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            HostActionRequest::PickPath {
                plugin_id,
                request_id,
                mode,
                title,
            } => {
                // 原生面板是 App 级模态：任何入口（插件 `PickPath` / 设置页
                // 选择器）都走同一把进程级锁，已有面板在途时绝不再弹第二个，
                // 否则互相挡在前面，整个 App 看起来像假死。
                let Some(guard) = PathPickGuard::acquire("host-action") else {
                    self.reject_pick_path(&plugin_id, request_id, PICK_PATH_IN_FLIGHT_REASON, cx);
                    return;
                };
                let options = PathPromptOptions {
                    files: mode == PathPickMode::File,
                    directories: mode == PathPickMode::Directory,
                    multiple: false,
                    prompt: title.map(SharedString::from),
                };
                // macOS 把原生面板挂在 App 上：宿主不置前时面板会落到主窗口
                // 后面，用户只看到「点了没反应」。`activate(true)` 把本 App
                // 拉到最前（只是在调用瞬间前移，不抢后续焦点）。
                cx.activate(true);
                let receiver = cx.prompt_for_paths(options);
                let center = cx.weak_entity();
                cx.spawn(async move |_, cx| {
                    // 守卫随任务一起存活到面板返回；任何出口都会清掉在途标记。
                    let _guard = guard;
                    let picked = match receiver.await {
                        Ok(Ok(Some(paths))) => paths.into_iter().next(),
                        Ok(Ok(None)) => None,
                        Ok(Err(error)) => {
                            let _ = center.update(cx, |center, cx| {
                                center.finish_pick_path(
                                    &plugin_id,
                                    request_id,
                                    mode,
                                    None,
                                    Some(error.to_string()),
                                    cx,
                                );
                            });
                            return;
                        }
                        Err(error) => {
                            let _ = center.update(cx, |center, cx| {
                                center.finish_pick_path(
                                    &plugin_id,
                                    request_id,
                                    mode,
                                    None,
                                    Some(error.to_string()),
                                    cx,
                                );
                            });
                            return;
                        }
                    };
                    let _ = center.update(cx, |center, cx| {
                        center.finish_pick_path(&plugin_id, request_id, mode, picked, None, cx);
                    });
                })
                .detach();
            }
            HostActionRequest::AuthorizeDir {
                plugin_id,
                request_id,
                path,
            } => {
                // 只接受「本次会话里用户刚通过原生选择器选过」的目录，并且
                // 用掉即消费：插件不能拿一个历史路径反复扩大授权面。
                let allowed = take_picked_dir(
                    &mut self.picked_dirs,
                    &plugin_id,
                    std::path::Path::new(&path),
                );
                let result = if allowed {
                    self.authorize_picked_dir(&plugin_id, std::path::Path::new(&path), cx)
                } else {
                    Err("只能授权用户刚刚通过原生选择器选定的目录".to_string())
                };
                let (ok, error) = match &result {
                    Ok(()) => (true, None),
                    Err(error) => (false, Some(error.clone())),
                };
                if let Err(error) = self.host.respond_host_action(
                    &plugin_id,
                    request_id,
                    ok,
                    result.is_ok().then_some(path.as_str()),
                    error.as_deref(),
                ) {
                    tracing::warn!(plugin = %plugin_id, %error, "回填授权目录结果失败");
                }
            }
        }
    }

    /// 拒绝一次选择请求（该插件已有面板在途）：立刻回填失败，插件不会一直等。
    fn reject_pick_path(
        &mut self,
        plugin_id: &str,
        request_id: u64,
        reason: &str,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) =
            self.host
                .respond_host_action(plugin_id, request_id, false, None, Some(reason))
        {
            tracing::warn!(plugin = %plugin_id, %error, "回填原生选择器拒绝结果失败");
        }
        cx.notify();
    }

    /// 原生选择器返回：记录用户选过的目录、回填路径，目录型选择直接授权。
    fn finish_pick_path(
        &mut self,
        plugin_id: &str,
        request_id: u64,
        mode: PathPickMode,
        picked: Option<PathBuf>,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let mut error = error;
        let mut path: Option<String> = None;
        if let Some(picked) = picked {
            let text = picked.to_string_lossy().to_string();
            if mode == PathPickMode::Directory {
                if let Err(reason) = self.authorize_picked_dir(plugin_id, &picked, cx) {
                    error = Some(reason);
                } else {
                    let canonical =
                        std::fs::canonicalize(&picked).unwrap_or_else(|_| picked.clone());
                    self.picked_dirs
                        .entry(plugin_id.to_string())
                        .or_default()
                        .insert(canonical);
                    path = Some(text);
                }
            } else {
                path = Some(text);
            }
        } else if error.is_none() {
            error = Some("已取消选择".to_string());
        }
        let ok = path.is_some();
        if let Err(reason) = self.host.respond_host_action(
            plugin_id,
            request_id,
            ok,
            path.as_deref(),
            error.as_deref(),
        ) {
            tracing::warn!(plugin = %plugin_id, %reason, "回填选择器结果失败");
        }
        cx.notify();
    }

    /// 把一个用户已选定的目录加入 `authorized_dirs` 并实时推送给运行中的插件。
    fn authorize_picked_dir(
        &mut self,
        plugin_id: &str,
        path: &std::path::Path,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let canonical = std::fs::canonicalize(path)
            .map_err(|error| format!("目录不可用：{}：{error}", path.display()))?;
        if !canonical.is_dir() {
            return Err("只能授权目录".to_string());
        }
        let mut settings = self.app_state.read(cx).plugins_settings().clone();
        let entry = settings
            .authorized_dirs
            .entry(plugin_id.to_string())
            .or_default();
        if !entry.iter().any(|existing| existing == &canonical) {
            entry.push(canonical);
        }
        self.app_state
            .update(cx, |state, cx| state.set_plugins_settings(settings, cx));
        let synced = self.app_state.read(cx).plugins_settings().clone();
        self.host.sync_authorized_dirs(&synced);
        Ok(())
    }

    /// 连续故障自动停用：把 `enabled = false` 写回配置并提示用户。
    fn apply_auto_disabled(&mut self, cx: &mut Context<Self>) {
        // 单次故障（`Faulted`）与连续故障自动停用一样，都不该留着插件窗口：
        // 窗口内容已经是死的，留着只会让用户对着一个不响应的空壳点。
        let faulted: Vec<String> = self
            .windows
            .plugin_ids()
            .into_iter()
            .filter(|plugin_id| {
                matches!(
                    self.host.status(plugin_id),
                    Some(PluginStatus::Faulted { .. }) | Some(PluginStatus::Disabled)
                )
            })
            .collect();
        for plugin_id in faulted {
            self.close_windows_for(&plugin_id, cx);
        }
        for plugin_id in self.host.take_auto_disabled() {
            self.close_windows_for(&plugin_id, cx);
            self.last_error = Some(format!("插件 `{plugin_id}` 连续故障，已自动停用"));
            if let Err(error) = self.app_state.update(cx, |state, cx| {
                state.set_plugin_enabled(&plugin_id, false, cx)
            }) {
                tracing::warn!(plugin = %plugin_id, %error, "写回自动停用状态失败");
            }
        }
    }

    /// 应用退出：回收全部插件进程（sidecar 进程组不会成为孤儿）。
    pub fn stop_all(&mut self, cx: &mut Context<Self>) {
        self.host.stop_all();
        self.notify_mcp_tools();
        let known: Vec<String> = self.windows.plugin_ids();
        for plugin_id in known {
            self.close_windows_for(&plugin_id, cx);
        }
        self.terminal_output.clear();
        self.picked_dirs.clear();
        cx.notify();
    }

    /// 当前积压的终端字节（只读）。
    #[allow(dead_code)]
    pub fn terminal_output(&self, pane_id: &str) -> &[u8] {
        self.terminal_output
            .get(pane_id)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// 取走某个终端面板的积压字节（终端控件渲染时消费）。
    pub fn drain_terminal_output(&mut self, pane_id: &str) -> Vec<u8> {
        self.terminal_output.remove(pane_id).unwrap_or_default()
    }

    /// 向终端面板写用户输入（转发给旁路进程）。
    ///
    /// 面板 id 必须是 `<plugin_id>:<local>`：不属于该插件时直接拒绝。
    pub fn send_terminal_input(
        &mut self,
        plugin_id: &str,
        pane_id: &str,
        bytes: &[u8],
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if !pane_belongs_to(plugin_id, pane_id) {
            let message = format!("终端面板 `{pane_id}` 不属于插件 `{plugin_id}`，已拒绝");
            self.last_error = Some(message.clone());
            cx.notify();
            return Err(message);
        }
        let result = self
            .host
            .send_terminal_input(plugin_id, pane_id, bytes)
            .map_err(|error| error.to_string());
        if let Err(error) = &result {
            self.last_error = Some(error.clone());
        }
        cx.notify();
        result
    }

    /// 通知终端面板尺寸变化（转发给旁路进程）。
    pub fn resize_terminal(
        &mut self,
        plugin_id: &str,
        pane_id: &str,
        cols: u16,
        rows: u16,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if !pane_belongs_to(plugin_id, pane_id) {
            let message = format!("终端面板 `{pane_id}` 不属于插件 `{plugin_id}`，已拒绝");
            self.last_error = Some(message.clone());
            cx.notify();
            return Err(message);
        }
        let result = self
            .host
            .resize_terminal(plugin_id, pane_id, cols, rows)
            .map_err(|error| error.to_string());
        if let Err(error) = &result {
            self.last_error = Some(error.clone());
        }
        cx.notify();
        result
    }

    /// 清掉某个插件在本地的推流缓存（停用 / 卸载 / 重载时调用）。
    ///
    /// 终端缓冲区按面板 id 前缀归属插件；插件一停，面板就没有消费者了，
    /// 留着只会让旧会话的字节越积越多。后端侧的唤醒回调是全局的，不需要
    /// 按插件清（进程回收后不会再有该插件的唤醒）。
    fn clear_plugin_push_cache(&mut self, plugin_id: &str) {
        let prefix = format!("{plugin_id}:");
        self.terminal_output
            .retain(|pane_id, _| !pane_id.starts_with(&prefix));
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
            .with_silent(item.silent)
            .with_action_id(item.action_id.clone());
            if let Some(subtitle) = item.subtitle {
                request = request.with_subtitle(subtitle);
            }
            let on_click = item.action_id.as_ref().map(|action_id| {
                let (tx, rx) = std::sync::mpsc::channel::<()>();
                let center = cx.weak_entity();
                let plugin_id = item.plugin_id.clone();
                let action_id = action_id.clone();
                // 平台点击回调在后台线程：只投递信号，UI 更新回到渲染线程。
                cx.spawn(async move |_, cx| {
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(600);
                    loop {
                        if rx.try_recv().is_ok() {
                            let _ = center.update(cx, |center, cx| {
                                center.notification_clicked(&plugin_id, &action_id, cx)
                            });
                            break;
                        }
                        if std::time::Instant::now() >= deadline {
                            break;
                        }
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(250))
                            .await;
                    }
                })
                .detach();
                Box::new(move || {
                    let _ = tx.send(());
                }) as Box<dyn FnOnce() + Send>
            });
            notification.update(cx, |controller, cx| {
                controller.send_with_click(settings.clone(), request, false, on_click, cx);
            });
        }
    }

    /// 通知被点击：激活窗口、切到该插件页，并把点击事件派发给插件。
    pub fn notification_clicked(
        &mut self,
        plugin_id: &str,
        action_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.pending_open_plugin = Some(plugin_id.to_string());
        if let Err(error) = self.host.dispatch(
            plugin_id,
            UiEvent::NotificationClicked {
                id: action_id.to_string(),
            },
        ) {
            tracing::warn!(plugin = %plugin_id, %error, "派发通知点击事件失败");
        }
        self.revision = self.revision.wrapping_add(1);
        cx.notify();
    }

    /// 取走「通知点击要打开的插件页」（壳层渲染时消费一次）。
    pub fn take_pending_open_plugin(&mut self) -> Option<String> {
        self.pending_open_plugin.take()
    }

    /// 配置被外部整体替换（导入 / 恢复出厂）后按新配置恢复启停。
    fn sync_from_config(&mut self, cx: &mut Context<Self>) {
        let settings = self.effective_plugins_settings(cx);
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
        custom_icon_path: plugin.custom_icon_path.clone(),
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
    let (sidebar, content, _) = split_page_with_drop_target(view);
    (sidebar, content)
}

/// 同 [`split_page`]，额外返回页面级拖放落点 id。
///
/// 拆分之后 `ViewNode::Page` 的渲染分支不再执行，`drop_target` 只能由调用方
/// 显式挂载。用一个三元组而不是让调用方回头再读一次根视图，是为了让「拆分」
/// 与「落点」在类型上绑在一起：漏处理会是一个显眼的 `_`，而不是一处静默失效。
/// 页面是否要求主内容区撑满视口（`Page.fill_viewport`）。
pub fn page_fill_viewport(view: &ViewNode) -> bool {
    match view {
        ViewNode::Page { fill_viewport, .. } => *fill_viewport,
        _ => false,
    }
}

/// `fill_viewport` 主区外边距；非填充页面返回 0（由旧渲染路径自己加 24px）。
pub fn page_padding(view: &ViewNode) -> f32 {
    match view {
        ViewNode::Page {
            fill_viewport: true,
            padding,
            ..
        } => padding.unwrap_or(0.0).max(0.0),
        _ => 0.0,
    }
}

/// 插件声明的侧栏宽度（`Page.sidebar_width`）。
pub fn page_sidebar_width(view: &ViewNode) -> Option<f32> {
    match view {
        ViewNode::Page { sidebar_width, .. } => *sidebar_width,
        _ => None,
    }
}

pub fn split_page_with_drop_target(
    view: &ViewNode,
) -> (Option<&ViewNode>, &ViewNode, Option<&str>) {
    match view {
        ViewNode::Page {
            sidebar,
            content,
            drop_target,
            ..
        } => (sidebar.as_deref(), content.as_ref(), drop_target.as_deref()),
        other => (None, other, None),
    }
}

/// 插件视图的控件实体缓存。
///
/// 输入框 / 下拉框 / 滑块是 GPUI 的持久实体，不能每帧重建（否则每敲一个
/// 字符就丢焦点）。插件页面与插件侧栏各持一份、互不干扰；插件回传的值是
/// 权威值，渲染时单向同步回实体。
///
/// 生命周期：插件重载 / 重扫 / 停用时经 [`PluginInputCache::clear_view_cache`]
/// 主动清空；页面实体被壳层丢弃时字段随 `Drop` 一并释放。
pub struct PluginInputCache {
    /// 事件回传目标（创建实体时绑定订阅用）。
    center: Entity<PluginCenter>,
    /// 当前插件 id（事件回传与动效状态索引都带上它）。
    plugin_id: String,
    inputs: HashMap<String, Entity<InputState>>,
    /// 输入框当前文本（订阅回调与渲染同步的共享权威值）。
    values: Rc<RefCell<HashMap<String, String>>>,
    textareas: HashMap<String, Entity<TextareaState>>,
    /// 多行输入框当前文本（同上）。
    textarea_values: Rc<RefCell<HashMap<String, String>>>,
    selects: HashMap<String, Entity<SelectState<SearchableVec<PluginSelectItem>>>>,
    /// 下拉框选项签名：选项变化时重建 delegate（选择本身不重建）。
    select_signatures: HashMap<String, String>,
    sliders: HashMap<String, Entity<SliderState>>,
    /// 滑块刻度：`min` / `max` / `step` 变化时重建实体。
    slider_specs: HashMap<String, SliderSeed>,
    /// 提及输入框的实体与候选共享状态（PL-19）。
    mentions: HashMap<String, MentionEntry>,
    /// 显隐 / 过渡 / 分栏 / 虚拟列表的宿主状态（按 `(plugin_id, node_id)` 索引）。
    view_state: PluginViewState,
    subscriptions: Vec<Subscription>,
    /// 待提交的输入事件（本地状态优先 + 去抖，见 [`Self::schedule_input_dispatch`]）。
    pending_inputs: Rc<RefCell<HashMap<String, PendingInput>>>,
    /// 去抖任务句柄：保留引用避免 `Task` 被丢弃即取消；完成的任务在下次入队时清理。
    debounce_tasks: Rc<RefCell<Vec<Task<()>>>>,
}

/// 一条等待提交的输入事件。
#[derive(Clone)]
struct PendingInput {
    /// 单调代次：只有最新一次输入允许提交，旧任务自然作废。
    generation: u64,
    /// 待提交事件。
    event: UiEvent,
}

/// 输入去抖窗口：连续敲键只在停顿后回传一次，失焦 / 回车立即提交。
const INPUT_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(180);

/// 下拉框选项签名：只关心 `value` 与 `label`，用于判断是否需要重建 delegate。
fn select_signature(options: &[ViewSelectOption]) -> String {
    let mut signature = String::new();
    for option in options {
        signature.push_str(&option.value);
        signature.push('\u{1f}');
        signature.push_str(&option.label);
        signature.push('\u{1e}');
    }
    signature
}

/// 两个滑块刻度是否等价（浮点按容差比较）。
fn same_slider_spec(left: &SliderSeed, right: &SliderSeed) -> bool {
    const EPSILON: f32 = 1e-6;
    (left.min - right.min).abs() < EPSILON
        && (left.max - right.max).abs() < EPSILON
        && (left.step - right.step).abs() < EPSILON
}

/// 上一次原生选择器仍打开时的回填原因（插件据此提示用户）。
const PICK_PATH_IN_FLIGHT_REASON: &str = "已有系统文件选择面板打开，请先完成或取消它";

/// 进程级「原生路径选择」锁：同一时刻只允许一个系统面板存在。
///
/// `NSOpenPanel` 是 App modal；连着开第二个会把主窗口压在面板后面，用户只看到
/// 「点了没反应」。插件 `HostAction::PickPath` 与设置页的目录 / 文件选择共用
/// 这一把锁，所以两个入口并发时只有一个真正开面板，另一个立刻得到明确结果。
static PATH_PICK_IN_FLIGHT: LazyLock<Mutex<Option<&'static str>>> =
    LazyLock::new(|| Mutex::new(None));

/// 原生面板在途标记的 RAII 守卫（面板返回、任务被丢弃、插件停用都会 `Drop`）。
///
/// 不清理就会让入口永久停留在「已在途」，之后再也打不开选择器。
pub(crate) struct PathPickGuard {
    owner: &'static str,
}

impl PathPickGuard {
    /// 抢占原生面板；已有面板在途时返回 `None`，调用方必须立刻回传错误或
    /// 忽略本次请求，绝不能叠第二个 `NSOpenPanel`。
    pub(crate) fn acquire(owner: &'static str) -> Option<Self> {
        let mut in_flight = lock_in_flight();
        if in_flight.is_some() {
            return None;
        }
        *in_flight = Some(owner);
        Some(Self { owner })
    }
}

impl Drop for PathPickGuard {
    fn drop(&mut self) {
        let mut in_flight = lock_in_flight();
        // 只清自己那把，避免旧守卫误伤后来者（理论上不该发生，防一手）。
        if *in_flight == Some(self.owner) {
            *in_flight = None;
        }
    }
}

fn lock_in_flight() -> std::sync::MutexGuard<'static, Option<&'static str>> {
    // 锁里只有一个 `Option<&'static str>`，没有可能半更新的状态：中毒后继续用。
    PATH_PICK_IN_FLIGHT
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

/// 消费一个「用户刚选过」的目录：命中则移除并返回 `true`。
///
/// 动态授权（`authorize_dir`）必须经过这道校验：sidecar 是原生进程，能自己
/// 读到任意路径，但宿主不能因此把任意路径写进 `authorized_dirs` 配置。
fn take_picked_dir(
    picked: &mut BTreeMap<String, BTreeSet<PathBuf>>,
    plugin_id: &str,
    path: &std::path::Path,
) -> bool {
    let Ok(canonical) = std::fs::canonicalize(path) else {
        return false;
    };
    picked
        .get_mut(plugin_id)
        .is_some_and(|dirs| dirs.remove(&canonical))
}

/// 安排一次去抖提交：本地状态已更新，停顿 [`INPUT_DEBOUNCE`] 后才回传插件。
///
/// 代次检查保证只有最后一次输入生效；旧任务自然到期后什么也不做，不需要
/// 逐个取消。任务句柄保留在缓存里（`Task` 被丢弃即取消），完成的任务在下次
/// 入队时清理。
fn schedule_input_dispatch(
    center: &Entity<PluginCenter>,
    plugin_id: &str,
    pending: &Rc<RefCell<HashMap<String, PendingInput>>>,
    tasks: &Rc<RefCell<Vec<Task<()>>>>,
    node_id: String,
    event: UiEvent,
    cx: &mut App,
) {
    let generation = pending
        .borrow()
        .get(&node_id)
        .map(|entry| entry.generation)
        .unwrap_or(0)
        .wrapping_add(1);
    pending
        .borrow_mut()
        .insert(node_id.clone(), PendingInput { generation, event });
    let pending = pending.clone();
    let center = center.clone();
    let plugin_id = plugin_id.to_string();
    let task = cx.spawn(async move |cx| {
        cx.background_executor().timer(INPUT_DEBOUNCE).await;
        let event = {
            let mut pending = pending.borrow_mut();
            match pending.get(&node_id) {
                Some(entry) if entry.generation == generation => {
                    pending.remove(&node_id).map(|entry| entry.event)
                }
                _ => None,
            }
        };
        if let Some(event) = event {
            cx.update(|cx| {
                center.update(cx, |center, cx| center.dispatch(&plugin_id, event, cx));
            });
        }
    });
    let mut tasks = tasks.borrow_mut();
    tasks.retain(|task| !task.is_ready());
    tasks.push(task);
}

/// 立即提交（失焦 / 回车）：取消该节点的去抖等待，把最新事件直接交给插件。
fn flush_input_dispatch(
    center: &Entity<PluginCenter>,
    plugin_id: &str,
    pending: &Rc<RefCell<HashMap<String, PendingInput>>>,
    node_id: &str,
    cx: &mut App,
) {
    let event = pending
        .borrow_mut()
        .remove(node_id)
        .map(|entry| entry.event);
    if let Some(event) = event {
        center.update(cx, |center, cx| center.dispatch(plugin_id, event, cx));
    }
}

impl PluginInputCache {
    /// 为某个插件绑定一份空缓存。
    pub fn new(center: Entity<PluginCenter>, plugin_id: impl Into<String>) -> Self {
        Self {
            center,
            plugin_id: plugin_id.into(),
            inputs: HashMap::new(),
            values: Rc::new(RefCell::new(HashMap::new())),
            textareas: HashMap::new(),
            textarea_values: Rc::new(RefCell::new(HashMap::new())),
            selects: HashMap::new(),
            select_signatures: HashMap::new(),
            sliders: HashMap::new(),
            slider_specs: HashMap::new(),
            mentions: HashMap::new(),
            view_state: PluginViewState::new(),
            subscriptions: Vec::new(),
            pending_inputs: Rc::new(RefCell::new(HashMap::new())),
            debounce_tasks: Rc::new(RefCell::new(Vec::new())),
        }
    }

    /// 丢弃整份视图缓存：控件实体、订阅、值缓存与动效状态。
    ///
    /// 这些缓存都按插件节点 id 索引，插件重载 / 重扫 / 停用后旧节点可能
    /// 整批消失；只清动效状态会让 `Input` / `Textarea` / `Select` / `Slider`
    /// 实体一直挂在页面实体上，直到壳层丢弃页面（停用）才释放。页面实体
    /// 销毁时字段随 `Drop` 兜底释放，这里是插件仍在缓存中的主动清理路径。
    pub fn clear_view_cache(&mut self) {
        self.inputs.clear();
        self.values.borrow_mut().clear();
        self.textareas.clear();
        self.textarea_values.borrow_mut().clear();
        self.selects.clear();
        self.select_signatures.clear();
        self.sliders.clear();
        self.slider_specs.clear();
        self.mentions.clear();
        // 订阅回调持有值缓存与插件中心，实体没了就一并丢掉。
        self.subscriptions.clear();
        self.pending_inputs.borrow_mut().clear();
        self.debounce_tasks.borrow_mut().clear();
        self.view_state.clear();
    }

    /// 把图片 `src` 交给插件中心做授权校验并解析成真实路径。
    fn resolve_image(&self, cx: &App, src: &str) -> Result<PathBuf, String> {
        self.center
            .read(cx)
            .resolve_image_path(&self.plugin_id, src)
    }

    fn input_entity(
        &mut self,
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
        let center = self.center.clone();
        let plugin_id = self.plugin_id.clone();
        let event_id = node_id.to_string();
        let values = self.values.clone();
        let pending = self.pending_inputs.clone();
        let tasks = self.debounce_tasks.clone();
        let subscription = cx.subscribe(&entity, move |entity, event: &InputEvent, cx| {
            let value = entity.read(cx).value().to_string();
            values.borrow_mut().insert(event_id.clone(), value.clone());
            match event {
                InputEvent::Change => schedule_input_dispatch(
                    &center,
                    &plugin_id,
                    &pending,
                    &tasks,
                    event_id.clone(),
                    UiEvent::InputChanged {
                        id: event_id.clone(),
                        value,
                    },
                    cx,
                ),
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    flush_input_dispatch(&center, &plugin_id, &pending, &event_id, cx);
                }
                _ => {}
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
        let center = self.center.clone();
        let plugin_id = self.plugin_id.clone();
        let event_id = node_id.to_string();
        let values = self.textarea_values.clone();
        let pending = self.pending_inputs.clone();
        let tasks = self.debounce_tasks.clone();
        let code_editor = seed.code_editor;
        let subscription = cx.subscribe(&entity, move |entity, event: &InputEvent, cx| {
            let value = entity.read(cx).value().to_string();
            values.borrow_mut().insert(event_id.clone(), value.clone());
            let changed = if code_editor {
                UiEvent::CodeEditorChanged {
                    id: event_id.clone(),
                    value,
                }
            } else {
                UiEvent::TextareaChanged {
                    id: event_id.clone(),
                    value,
                }
            };
            match event {
                InputEvent::Change => schedule_input_dispatch(
                    &center,
                    &plugin_id,
                    &pending,
                    &tasks,
                    event_id.clone(),
                    changed,
                    cx,
                ),
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    flush_input_dispatch(&center, &plugin_id, &pending, &event_id, cx);
                }
                _ => {}
            }
        });
        self.subscriptions.push(subscription);
        self.textarea_values
            .borrow_mut()
            .insert(node_id.to_string(), seed.value.to_string());
        self.textareas.insert(node_id.to_string(), entity.clone());
        entity
    }

    fn select_entity(
        &mut self,
        node_id: &str,
        options: &[ViewSelectOption],
        selected: Option<&str>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<SelectState<SearchableVec<PluginSelectItem>>> {
        let signature = select_signature(options);
        if let Some(entity) = self.selects.get(node_id) {
            if self.select_signatures.get(node_id) == Some(&signature) {
                // 选项没变：只在插件改写选中值时单向同步回实体。
                let current = entity.read(cx).selected_value().cloned();
                if current.as_deref() != selected {
                    match selected {
                        Some(selected) => {
                            let value = selected.to_string();
                            entity.update(cx, |state, cx| {
                                state.set_selected_value(&value, window, cx);
                            });
                        }
                        None => {
                            entity
                                .update(cx, |state, cx| state.set_selected_index(None, window, cx));
                        }
                    }
                }
                return entity.clone();
            }
            // 选项变了：原地换 delegate，保留实体与已有的订阅。
            let items = SearchableVec::new(PluginSelectItem::from_options(options));
            entity.update(cx, |state, cx| state.set_items(items, window, cx));
            if let Some(selected) = selected {
                let value = selected.to_string();
                entity.update(cx, |state, cx| state.set_selected_value(&value, window, cx));
            }
            self.select_signatures
                .insert(node_id.to_string(), signature);
            return entity.clone();
        }
        let items = SearchableVec::new(PluginSelectItem::from_options(options));
        let entity = cx.new(|cx| SelectState::new(items, None, window, cx));
        if let Some(selected) = selected {
            let value = selected.to_string();
            entity.update(cx, |state, cx| state.set_selected_value(&value, window, cx));
        }
        let center = self.center.clone();
        let plugin_id = self.plugin_id.clone();
        let event_id = node_id.to_string();
        let subscription = cx.subscribe(
            &entity,
            move |_, event: &SelectEvent<SearchableVec<PluginSelectItem>>, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    center.update(cx, |center, cx| {
                        center.dispatch(
                            &plugin_id,
                            UiEvent::SelectChanged {
                                id: event_id.clone(),
                                value: value.clone(),
                            },
                            cx,
                        );
                    });
                }
            },
        );
        self.subscriptions.push(subscription);
        self.select_signatures
            .insert(node_id.to_string(), signature);
        self.selects.insert(node_id.to_string(), entity.clone());
        entity
    }

    fn slider_entity(
        &mut self,
        node_id: &str,
        seed: SliderSeed,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<SliderState> {
        if let Some(entity) = self.sliders.get(node_id) {
            let same_spec = self
                .slider_specs
                .get(node_id)
                .is_some_and(|spec| same_slider_spec(spec, &seed));
            if same_spec {
                // 插件是权威值：与实体当前值不一致时回写。
                if entity.read(cx).value() != SliderValue::Single(seed.value) {
                    entity.update(cx, |state, cx| state.set_value(seed.value, window, cx));
                }
                return entity.clone();
            }
            // 刻度变了（如插件切换到不同量程）：重建状态并保留订阅。
            entity.update(cx, |state, cx| {
                *state = SliderState::new()
                    .min(seed.min)
                    .max(seed.max)
                    .step(seed.step)
                    .default_value(seed.value);
                cx.notify();
            });
            self.slider_specs.insert(node_id.to_string(), seed);
            return entity.clone();
        }
        let entity = cx.new(|_| {
            SliderState::new()
                .min(seed.min)
                .max(seed.max)
                .step(seed.step)
                .default_value(seed.value)
        });
        let center = self.center.clone();
        let plugin_id = self.plugin_id.clone();
        let event_id = node_id.to_string();
        let subscription = cx.subscribe(&entity, move |_, event: &SliderEvent, cx| {
            // 只回传拖动过程中的连续值；`Release` 与最后一次 `Change` 重复。
            if let SliderEvent::Change(SliderValue::Single(value)) = event {
                center.update(cx, |center, cx| {
                    center.dispatch(
                        &plugin_id,
                        UiEvent::SliderChanged {
                            id: event_id.clone(),
                            value: *value,
                        },
                        cx,
                    );
                });
            }
        });
        self.subscriptions.push(subscription);
        self.slider_specs.insert(node_id.to_string(), seed);
        self.sliders.insert(node_id.to_string(), entity.clone());
        entity
    }

    /// 取得（必要时创建）一个提及输入框的实体与候选共享状态。
    ///
    /// 多行输入框复用 [`TextareaState`]，但事件语义与普通 `Textarea` 不同：
    /// 变化时上报 `MentionQuery`，回车由输入框的 `PressEnter` 事件统一裁决
    /// （候选打开 → `MentionSelected`；否则按插件语义提交）。
    fn mention_entity(
        &mut self,
        node_id: &str,
        seed: MentionSeed<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> MentionEntry {
        if let Some(entry) = self.mentions.get(node_id) {
            // 插件真的换了文本才回写：sidecar 是异步的，拿上一帧的旧值回写
            // 会把用户刚敲的字吞掉。
            let plugin_value_changed = {
                let mut shared = entry.shared.borrow_mut();
                let changed = shared.plugin_value != seed.value;
                if changed {
                    shared.plugin_value = seed.value.to_string();
                    shared.value = seed.value.to_string();
                    shared.highlight = 0;
                    shared.dismissed = None;
                    shared.last_query = None;
                }
                shared.submit_on_enter = seed.submit_on_enter;
                shared.busy = seed.busy;
                changed
            };
            if plugin_value_changed {
                let value = seed.value.to_string();
                entry
                    .entity
                    .update(cx, |state, cx| state.set_value(value, window, cx));
            }
            // 回车语义随时可能被插件翻转（例如从「写作模式」切到「聊天模式」）。
            entry.entity.update(cx, |state, cx| {
                state.set_submit_on_enter(seed.submit_on_enter, cx);
            });
            return entry.clone();
        }

        let placeholder = seed.placeholder.unwrap_or_default().to_string();
        let initial = seed.value.to_string();
        let submit_on_enter = seed.submit_on_enter;
        let entity = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(placeholder)
                .default_value(initial)
                .rows(3)
                // 回车走 `PressEnter` 事件，由订阅统一裁决：候选打开时确认、
                // 插件要求提交时提交；`submit_on_enter = false` 时输入框自己换行。
                .submit_on_enter(submit_on_enter)
        });
        let shared = Rc::new(RefCell::new(MentionShared {
            value: seed.value.to_string(),
            plugin_value: seed.value.to_string(),
            submit_on_enter,
            busy: seed.busy,
            ..MentionShared::default()
        }));

        let center = self.center.clone();
        let plugin_id = self.plugin_id.clone();
        let event_id = node_id.to_string();
        let shared_state = Rc::clone(&shared);
        let subscription =
            cx.subscribe(&entity, move |entity, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    let (value, cursor) = {
                        let state = entity.read(cx);
                        (state.value().to_string(), state.cursor())
                    };
                    let trigger = detect_mention(value.get(..cursor).unwrap_or(value.as_str()));
                    let next_query = trigger
                        .as_ref()
                        .map(|trigger| (trigger.trigger.clone(), trigger.query.clone()));
                    let changed = {
                        let mut shared = shared_state.borrow_mut();
                        shared.value = value;
                        if shared.last_query != next_query {
                            shared.last_query = next_query;
                            shared.highlight = 0;
                            shared.dismissed = None;
                            true
                        } else {
                            false
                        }
                    };
                    if changed {
                        if let Some(trigger) = trigger {
                            center.update(cx, |center, cx| {
                                center.dispatch(
                                    &plugin_id,
                                    UiEvent::MentionQuery {
                                        id: event_id.clone(),
                                        trigger: trigger.trigger,
                                        query: trigger.query,
                                    },
                                    cx,
                                );
                            });
                        }
                    }
                }
                InputEvent::PressEnter { .. } => {
                    let (selected, submitted) = {
                        let shared = shared_state.borrow();
                        if shared.busy {
                            (None, None)
                        } else if shared.open {
                            (
                                shared
                                    .suggestions
                                    .get(shared.highlight)
                                    .map(|option| option.value.clone()),
                                None,
                            )
                        } else if shared.submit_on_enter {
                            (None, Some(shared.value.clone()))
                        } else {
                            (None, None)
                        }
                    };
                    if let Some(value) = selected {
                        center.update(cx, |center, cx| {
                            center.dispatch(
                                &plugin_id,
                                UiEvent::MentionSelected {
                                    id: event_id.clone(),
                                    value,
                                },
                                cx,
                            );
                        });
                    } else if let Some(value) = submitted {
                        center.update(cx, |center, cx| {
                            center.dispatch(
                                &plugin_id,
                                UiEvent::ComposerSubmitted {
                                    id: event_id.clone(),
                                    value,
                                },
                                cx,
                            );
                        });
                    }
                }
                InputEvent::Focus | InputEvent::Blur => {}
            });
        self.subscriptions.push(subscription);
        let entry = MentionEntry {
            entity: entity.clone(),
            shared,
        };
        self.mentions.insert(node_id.to_string(), entry.clone());
        entry
    }
}

/// 终端面板 id 是否属于某个插件（`<plugin_id>:<local>`）。
///
/// 面板 id 由插件自己上报；不校验前缀的话，插件可以拿着别的插件的面板 id
/// 往对方进程里写字节（跨插件越权），或者把推流字节灌进别人的终端。
pub(crate) fn pane_belongs_to(plugin_id: &str, pane_id: &str) -> bool {
    !plugin_id.is_empty()
        && pane_id
            .strip_prefix(plugin_id)
            .is_some_and(|rest| rest.starts_with(':'))
}

/// 终端：把插件中心里按面板缓冲的推流字节转存进槽运行时。
///
/// 只取「已挂载」的面板：还没渲染出来的面板不在这里消费，等它第一帧
/// 挂载之后再取，字节不会丢。
fn pump_widget_terminal_output(
    cache: &mut PluginInputCache,
    center: &Entity<PluginCenter>,
    cx: &mut App,
) {
    let panes = {
        let widgets = cache.view_state.widgets();
        let widgets = widgets.borrow();
        widgets.mounted_panes()
    };
    if panes.is_empty() {
        return;
    }
    for pane_id in panes {
        let bytes = center.update(cx, |center, _| center.drain_terminal_output(&pane_id));
        if !bytes.is_empty() {
            cache
                .view_state
                .widgets()
                .borrow_mut()
                .push_output(&pane_id, &bytes);
        }
    }
}

/// 终端：把渲染期间入队的键盘输入 / 尺寸变化转交给插件中心。
///
/// 用 `defer_in` 放到本帧渲染之后执行：渲染期间不跨实体 `update`。
fn flush_widget_terminal_outbox<T: 'static>(
    cache: &mut PluginInputCache,
    center: &Entity<PluginCenter>,
    plugin_id: &str,
    window: &mut Window,
    cx: &mut Context<T>,
) {
    let outbox = cache.view_state.widgets().borrow_mut().take_outbox();
    if outbox.is_empty() {
        return;
    }
    let center = center.clone();
    let plugin_id = plugin_id.to_string();
    cx.defer_in(window, move |_this, _window, cx| {
        for item in outbox {
            match item {
                crate::plugins::widgets::TerminalOutbound::Input { pane_id, bytes } => {
                    center.update(cx, |center, cx| {
                        if let Err(error) =
                            center.send_terminal_input(&plugin_id, &pane_id, &bytes, cx)
                        {
                            tracing::warn!(
                                plugin = %plugin_id,
                                %pane_id,
                                %error,
                                "终端输入回传失败"
                            );
                        }
                    });
                }
                crate::plugins::widgets::TerminalOutbound::Resize {
                    pane_id,
                    cols,
                    rows,
                } => {
                    center.update(cx, |center, cx| {
                        if let Err(error) =
                            center.resize_terminal(&plugin_id, &pane_id, cols, rows, cx)
                        {
                            tracing::warn!(
                                plugin = %plugin_id,
                                %pane_id,
                                %error,
                                "终端尺寸同步失败"
                            );
                        }
                    });
                }
            }
        }
    });
}

// ---------------------------------------------------------------------------
// 插件子窗口
// ---------------------------------------------------------------------------

/// 插件子窗口的根视图。
///
/// 与 [`PluginPageView`] 共用同一套渲染器、控件缓存与事件回传路径，区别只有
/// 两点：内容取自窗口自己的 `window_id`（不是插件的页面视图），以及所有回传
/// 事件都带上窗口上下文（[`PluginCenter::dispatch_in_window`]）。
///
/// 窗口内容是**快照式**的：插件通过 `update_window` 推新树，宿主在这里读到
/// 最新一份再渲染；没有推流时窗口停在自己的状态上，零轮询。
pub struct PluginWindowView {
    plugin_id: String,
    window_id: String,
    center: Entity<PluginCenter>,
    registry: WidgetRegistry,
    cache: PluginInputCache,
    /// 上一次渲染时的插件中心代次（启停 / 重载 / 重扫会 bump）。
    last_revision: u64,
    _center_observation: Subscription,
}

impl PluginWindowView {
    /// 构造子窗口根视图。
    pub fn new(
        plugin_id: impl Into<String>,
        window_id: impl Into<String>,
        center: Entity<PluginCenter>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let registry = center.read(cx).registry().clone();
        let observation = cx.observe(&center, |_, _, cx| cx.notify());
        let plugin_id = plugin_id.into();
        Self {
            cache: PluginInputCache::new(center.clone(), plugin_id.clone()),
            plugin_id,
            window_id: window_id.into(),
            center,
            registry,
            last_revision: 0,
            _center_observation: observation,
        }
    }

    /// 事件回传闭包：带上窗口上下文。
    fn emitter(&self) -> ViewEventHandler {
        let center = self.center.clone();
        let plugin_id = self.plugin_id.clone();
        let window_id = self.window_id.clone();
        Rc::new(move |event, _window, cx| {
            center.update(cx, |center, cx| {
                center.dispatch_in_window(&plugin_id, Some(&window_id), event, cx)
            });
        })
    }
}

impl PluginViewHost for PluginWindowView {
    fn input_entity(
        &mut self,
        node_id: &str,
        seed: InputSeed<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<InputState> {
        self.cache.input_entity(node_id, seed, window, cx)
    }

    fn textarea_entity(
        &mut self,
        node_id: &str,
        seed: InputSeed<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<TextareaState> {
        self.cache.textarea_entity(node_id, seed, window, cx)
    }

    fn select_entity(
        &mut self,
        node_id: &str,
        options: &[ViewSelectOption],
        selected: Option<&str>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<SelectState<SearchableVec<PluginSelectItem>>> {
        self.cache
            .select_entity(node_id, options, selected, window, cx)
    }

    fn slider_entity(
        &mut self,
        node_id: &str,
        seed: SliderSeed,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<SliderState> {
        self.cache.slider_entity(node_id, seed, window, cx)
    }

    fn mention_entity(
        &mut self,
        node_id: &str,
        seed: MentionSeed<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> MentionEntry {
        self.cache.mention_entity(node_id, seed, window, cx)
    }

    fn scope_key(&self, key: &str) -> String {
        // 同一插件的多个窗口各自独立缓存：`window_id` 进键，输入框不串味。
        format!("{}:{}:{key}", self.plugin_id, self.window_id)
    }

    fn view_state_mut(&mut self) -> Option<&mut PluginViewState> {
        Some(&mut self.cache.view_state)
    }

    fn resolve_image(&mut self, src: &str, cx: &App) -> Result<PathBuf, String> {
        self.cache.resolve_image(cx, src)
    }

    fn widget_state(&mut self) -> Option<crate::plugins::widgets::WidgetRuntimeHandle> {
        Some(self.cache.view_state.widgets())
    }

    fn presence_frame(
        &mut self,
        node_id: &str,
        visible: bool,
        motion_enabled: bool,
        now: Instant,
    ) -> PresenceFrame {
        let key = format!("{}:{}:{node_id}", self.plugin_id, self.window_id);
        self.cache
            .view_state
            .presence_frame(&key, visible, motion_enabled, now)
    }

    fn transition_generation(&mut self, path: &str, key: &str) -> u64 {
        let scoped = format!("{}:{}:{path}", self.plugin_id, self.window_id);
        self.cache.view_state.transition_generation(&scoped, key)
    }

    fn begin_view_frame(&mut self) {
        self.cache.view_state.begin_frame();
    }

    fn end_view_frame(&mut self) {
        self.cache.view_state.end_frame();
    }
}

impl Render for PluginWindowView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (view, revision, motion_enabled) = {
            let center = self.center.read(cx);
            let view = center
                .windows
                .get(&self.plugin_id, &self.window_id)
                .map(|window| window.view.clone());
            (view, center.revision(), !center.reduce_motion(cx))
        };
        if revision != self.last_revision {
            self.cache.clear_view_cache();
            self.last_revision = revision;
        }
        let palette = palette_from_app(cx);
        // 窗口登记已被回收（插件停用 / 崩溃 / 被宿主关掉）：显示占位而不是
        // 空白。真正的窗口关闭由 `PluginCenter` 负责，这里不重复 `remove_window`。
        let Some(view) = view else {
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .child(
                    gpui_kit::component::label::Label::new("窗口已关闭").text_color(palette.muted),
                )
                .into_any_element();
        };
        let registry = self.registry.clone();
        let ctx = crate::plugins::renderer::context_for(
            palette,
            &registry,
            motion_enabled,
            self.emitter(),
        );
        // 原生选择器 / 设置页都按整份视图选唯一顶层弹窗；这个窗口只渲染其中
        // 一份子树时也要沿用同一选择结果，保持「渲染 = Esc」。
        crate::plugins::renderer::pin_topmost_modal(&ctx, &view);
        v_flex()
            .size_full()
            .p(px(16.))
            .bg(palette.surface)
            .child(render_view(&view, &ctx, self, window, cx))
            .into_any_element()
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
    /// 上一次渲染时的插件中心代次（启停 / 重载 / 重扫会 bump）。
    last_revision: u64,
    /// 终端光标闪烁任务：只在「终端有焦点且开启动效」时挂一个自终止循环。
    blink_task: Option<Task<()>>,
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
        let plugin_id = plugin_id.into();
        Self {
            cache: PluginInputCache::new(center.clone(), plugin_id.clone()),
            plugin_id,
            center,
            registry,
            last_revision: 0,
            blink_task: None,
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

    /// 插件启停 / 重载 / 重扫后清空整份视图缓存。
    ///
    /// 这些操作都会 bump 插件中心代次：旧视图里的显隐进度与过渡代次已经
    /// 没有意义（留着会续上半截「游魂动画」）；旧控件实体也不该继续留在
    /// 缓存里——插件重载后节点 id 可能整批消失，实体与订阅会一直泄漏到
    /// 页面实体销毁为止。下一次渲染会按新视图重建控件。
    fn sync_revision(&mut self, revision: u64) {
        if revision != self.last_revision {
            self.cache.clear_view_cache();
            self.last_revision = revision;
        }
    }

    /// 终端：把插件中心里按面板缓冲的推流字节转存进槽运行时。
    fn pump_terminal_output(&mut self, cx: &mut App) {
        pump_widget_terminal_output(&mut self.cache, &self.center, cx);
    }

    /// 终端：把渲染期间入队的键盘输入 / 尺寸变化转交给插件中心。
    fn flush_terminal_outbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        flush_widget_terminal_outbox(&mut self.cache, &self.center, &self.plugin_id, window, cx);
    }

    /// 终端：光标闪烁。
    ///
    /// 只在「有终端焦点 + 未开启 reduce_motion」时挂一个 520ms 的自终止循环；
    /// 焦点离开或视图卸载后循环自己退出。
    fn ensure_terminal_blink(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self
            .blink_task
            .as_ref()
            .is_some_and(|task| !task.is_ready())
        {
            return;
        }
        let motion_enabled = !self.center.read(cx).reduce_motion(cx);
        if !motion_enabled || !self.cache.view_state.any_terminal_focused(window) {
            return;
        }
        let widgets = self.cache.view_state.widgets();
        self.blink_task = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(520))
                .await;
            let widgets = widgets.clone();
            let keep = this.update_in(cx, |view, window, cx| {
                widgets.borrow_mut().toggle_blink();
                cx.notify();
                view.cache.view_state.any_terminal_focused(window)
            });
            if !matches!(keep, Ok(true)) {
                break;
            }
        }));
    }
}

impl PluginViewHost for PluginPageView {
    fn input_entity(
        &mut self,
        node_id: &str,
        seed: InputSeed<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<InputState> {
        self.cache.input_entity(node_id, seed, window, cx)
    }

    fn textarea_entity(
        &mut self,
        node_id: &str,
        seed: InputSeed<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<TextareaState> {
        self.cache.textarea_entity(node_id, seed, window, cx)
    }

    fn select_entity(
        &mut self,
        node_id: &str,
        options: &[ViewSelectOption],
        selected: Option<&str>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<SelectState<SearchableVec<PluginSelectItem>>> {
        self.cache
            .select_entity(node_id, options, selected, window, cx)
    }

    fn slider_entity(
        &mut self,
        node_id: &str,
        seed: SliderSeed,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<SliderState> {
        self.cache.slider_entity(node_id, seed, window, cx)
    }

    fn mention_entity(
        &mut self,
        node_id: &str,
        seed: MentionSeed<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> MentionEntry {
        self.cache.mention_entity(node_id, seed, window, cx)
    }

    fn scope_key(&self, key: &str) -> String {
        format!("{}:{key}", self.plugin_id)
    }

    fn view_state_mut(&mut self) -> Option<&mut PluginViewState> {
        Some(&mut self.cache.view_state)
    }

    fn resolve_image(&mut self, src: &str, cx: &App) -> Result<PathBuf, String> {
        self.cache.resolve_image(cx, src)
    }

    fn widget_state(&mut self) -> Option<crate::plugins::widgets::WidgetRuntimeHandle> {
        Some(self.cache.view_state.widgets())
    }

    fn presence_frame(
        &mut self,
        node_id: &str,
        visible: bool,
        motion_enabled: bool,
        now: Instant,
    ) -> PresenceFrame {
        // 按 `(plugin_id, node_id)` 索引：同一插件的主卡片与侧栏共用 id 空间，
        // 跨插件更不会互相顶掉动画状态。
        let key = format!("{}:{node_id}", self.plugin_id);
        self.cache
            .view_state
            .presence_frame(&key, visible, motion_enabled, now)
    }

    fn transition_generation(&mut self, path: &str, key: &str) -> u64 {
        let scoped = format!("{}:{path}", self.plugin_id);
        self.cache.view_state.transition_generation(&scoped, key)
    }

    fn begin_view_frame(&mut self) {
        self.cache.view_state.begin_frame();
    }

    fn end_view_frame(&mut self) {
        self.cache.view_state.end_frame();
    }
}

impl Render for PluginPageView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (name, version, status, view, view_warning, revision, motion_enabled) = {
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
            // 最近一次被拒绝的推流（校验没通过）：页面顶部给一条非破坏提示，
            // 否则界面会静默停在旧树，用户和开发者都看不出插件在发坏视图。
            let view_warning = center
                .host()
                .view_warning(&self.plugin_id)
                .map(str::to_string);
            (
                name,
                version,
                status,
                view,
                view_warning,
                center.revision(),
                !center.reduce_motion(cx),
            )
        };
        // 启停 / 重载 / 重扫 bump 代次 → 清空整份视图缓存；后端暂时给不出
        // 视图时也顺手清掉，避免重新启用后旧控件实体与动画进度被继续使用。
        self.sync_revision(revision);
        if view.is_none() {
            self.cache.clear_view_cache();
        }
        // 终端推流：渲染前把积压字节交给槽运行时（已挂载的面板才消费）。
        self.pump_terminal_output(cx);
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
        // 侧栏与主内容分别渲染、共用同一份 `ViewNode`：顶层弹窗必须按整棵
        // 视图选一次（与 Esc 的 `topmost_open_modal` 对齐），否则两半各自选出
        // 一个弹窗，会出现「两个遮罩」或「按 Esc 关掉的不是屏幕上那个」。
        if let Some(view) = view.as_ref() {
            crate::plugins::renderer::pin_topmost_modal(&ctx, view);
        }
        // 插件声明了侧栏时，插件名与重载 / 设置按钮已经由原生侧栏顶栏承载，
        // 主卡片不再重复画一遍标题（否则就是「双重标题」）。
        let has_sidebar = view
            .as_ref()
            .map(|view| split_page(view).0.is_some())
            .unwrap_or(false);
        // `Page` 在三处入口被拆开渲染（主卡片 / 侧栏 / 子窗口），拆分后通用的
        // `ViewNode::Page` 分支不可达；页面级 `drop_target` 由拆分函数一并带回。
        let (content_view, page_drop_target) = match view.as_ref() {
            Some(view) => {
                let (_, content, drop_target) = split_page_with_drop_target(view);
                (content.clone(), drop_target.map(str::to_string))
            }
            None => (ViewNode::text("插件尚未产生视图"), None),
        };
        let body = render_view(&content_view, &ctx, self, window, cx);
        // 终端：键盘输入 / 尺寸变化在渲染结束后回传，光标闪烁只在有焦点时挂任务。
        self.flush_terminal_outbox(window, cx);
        self.ensure_terminal_blink(window, cx);
        let fill_viewport = view.as_ref().is_some_and(page_fill_viewport);
        let body = if fill_viewport {
            crate::motion::animated_enter_flow_fill(
                transition_id("plugin-page", &self.plugin_id, revision),
                motion_enabled,
                body,
            )
        } else {
            animated_enter_flow(
                transition_id("plugin-page", &self.plugin_id, revision),
                motion_enabled,
                body,
            )
        };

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
                        .child(status_badge(&status, &palette, cx))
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
        // 视图校验失败提示：保留旧树的同时把原因摆到页面顶部，非破坏、可自行
        // 消失（下一次成功推流会清掉记录）。
        if let Some(warning) = view_warning {
            page = page.child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .px(PLUGIN_PAGE_PADDING)
                    .pt(if has_sidebar { px(20.) } else { px(12.) })
                    .child(
                        Alert::warning(
                            "plugin-view-warning",
                            format!("插件推来的视图未通过校验，正在显示上一次有效视图：{warning}"),
                        )
                        .w_full(),
                    ),
            );
        }
        // `fill_viewport` 页面自己管理滚动（固定顶栏 + 滚动区 + 贴底状态条），
        // 宿主只给一块撑满的 flex 容器；旧页面保持原来的滚动 + 24px 内边距。
        let padding = view.as_ref().map(page_padding).unwrap_or(0.0);
        let content = if fill_viewport {
            div()
                .id("plugin-page-content")
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .p(px(padding))
                .child(body)
                .into_any_element()
        } else {
            div()
                .id("plugin-page-content")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(PLUGIN_PAGE_PADDING)
                .pt(if has_sidebar { px(20.) } else { px(0.) })
                .pb(px(28.))
                .child(body)
                .into_any_element()
        };
        // 落点挂在**内容容器**而不是内容本身：容器含有内边距，拖到 padding 上
        // 同样应当算作「拖进页面」。包装层复制同样的 flex 尺寸约束，布局不变。
        let content = match page_drop_target {
            Some(target) => crate::plugins::renderer::drop_target_shell(
                if fill_viewport {
                    div().flex().flex_col().flex_1().min_h_0().w_full()
                } else {
                    div().flex_1().min_h_0().w_full()
                },
                content,
                &target,
                &ctx,
            ),
            None => content,
        };
        page.child(content)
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
    /// 上一次渲染时的插件中心代次（启停 / 重载 / 重扫会 bump）。
    last_revision: u64,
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
        let plugin_id = plugin_id.into();
        Self {
            cache: PluginInputCache::new(center.clone(), plugin_id.clone()),
            plugin_id,
            center,
            registry,
            last_revision: 0,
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

impl PluginSidebarView {
    /// 插件启停 / 重载 / 重扫后清空整份视图缓存（同主卡片）。
    fn sync_revision(&mut self, revision: u64) {
        if revision != self.last_revision {
            self.cache.clear_view_cache();
            self.last_revision = revision;
        }
    }

    /// 终端：把插件中心里按面板缓冲的推流字节转存进槽运行时。
    fn pump_terminal_output(&mut self, cx: &mut App) {
        pump_widget_terminal_output(&mut self.cache, &self.center, cx);
    }

    /// 终端：把渲染期间入队的键盘输入 / 尺寸变化转交给插件中心。
    fn flush_terminal_outbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        flush_widget_terminal_outbox(&mut self.cache, &self.center, &self.plugin_id, window, cx);
    }
}

impl PluginViewHost for PluginSidebarView {
    fn input_entity(
        &mut self,
        node_id: &str,
        seed: InputSeed<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<InputState> {
        self.cache.input_entity(node_id, seed, window, cx)
    }

    fn textarea_entity(
        &mut self,
        node_id: &str,
        seed: InputSeed<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<TextareaState> {
        self.cache.textarea_entity(node_id, seed, window, cx)
    }

    fn select_entity(
        &mut self,
        node_id: &str,
        options: &[ViewSelectOption],
        selected: Option<&str>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<SelectState<SearchableVec<PluginSelectItem>>> {
        self.cache
            .select_entity(node_id, options, selected, window, cx)
    }

    fn slider_entity(
        &mut self,
        node_id: &str,
        seed: SliderSeed,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<SliderState> {
        self.cache.slider_entity(node_id, seed, window, cx)
    }

    fn mention_entity(
        &mut self,
        node_id: &str,
        seed: MentionSeed<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> MentionEntry {
        self.cache.mention_entity(node_id, seed, window, cx)
    }

    fn scope_key(&self, key: &str) -> String {
        format!("{}:{key}", self.plugin_id)
    }

    fn view_state_mut(&mut self) -> Option<&mut PluginViewState> {
        Some(&mut self.cache.view_state)
    }

    fn resolve_image(&mut self, src: &str, cx: &App) -> Result<PathBuf, String> {
        self.cache.resolve_image(cx, src)
    }

    fn widget_state(&mut self) -> Option<crate::plugins::widgets::WidgetRuntimeHandle> {
        Some(self.cache.view_state.widgets())
    }

    fn presence_frame(
        &mut self,
        node_id: &str,
        visible: bool,
        motion_enabled: bool,
        now: Instant,
    ) -> PresenceFrame {
        let key = format!("{}:{node_id}", self.plugin_id);
        self.cache
            .view_state
            .presence_frame(&key, visible, motion_enabled, now)
    }

    fn transition_generation(&mut self, path: &str, key: &str) -> u64 {
        let scoped = format!("{}:{path}", self.plugin_id);
        self.cache.view_state.transition_generation(&scoped, key)
    }

    fn begin_view_frame(&mut self) {
        self.cache.view_state.begin_frame();
    }

    fn end_view_frame(&mut self) {
        self.cache.view_state.end_frame();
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
        if let Some(view) = view.as_ref() {
            crate::plugins::renderer::pin_topmost_modal(&ctx, view);
        }
        let (sidebar_view, page_drop_target) = match view.as_ref() {
            Some(view) => {
                let (sidebar, _, drop_target) = split_page_with_drop_target(view);
                (sidebar.cloned(), drop_target.map(str::to_string))
            }
            None => (None, None),
        };
        self.sync_revision(revision);
        if sidebar_view.is_none() {
            // 插件没有侧栏（或视图整体消失）时不会走 `render_view`，显隐缓存
            // 也就没有「本帧结算」的机会；控件实体同样没有继续保留的意义，
            // 这里整份清掉防止残留。
            self.cache.clear_view_cache();
        }
        // 侧栏也可能挂终端槽：推流与回传走同一套运行时（光标闪烁只在主卡片）。
        self.pump_terminal_output(cx);
        let fill_viewport = view.as_ref().is_some_and(page_fill_viewport);
        let body = match sidebar_view {
            Some(sidebar) => render_view(&sidebar, &ctx, self, window, cx),
            None => div()
                .w_full()
                .text_size(px(TextSize::Sm.value()))
                .text_color(palette.muted)
                .child("插件没有提供侧边栏")
                .into_any_element(),
        };
        self.flush_terminal_outbox(window, cx);
        let body = if fill_viewport {
            crate::motion::animated_enter_flow_fill(
                transition_id("plugin-sidebar", &self.plugin_id, revision),
                motion_enabled,
                body,
            )
        } else {
            animated_enter_flow(
                transition_id("plugin-sidebar", &self.plugin_id, revision),
                motion_enabled,
                body,
            )
        };
        // 页面级拖放要求「整页（侧栏 + 主内容区）都是落点」：侧栏是独立视图，
        // 必须自己再挂一次同一个 `drop_target`，否则拖到侧栏上什么也不发生。
        let body = match page_drop_target {
            Some(target) => crate::plugins::renderer::drop_target_shell(
                if fill_viewport {
                    div().flex().flex_col().flex_1().min_h_0().w_full()
                } else {
                    div().w_full()
                },
                body,
                &target,
                &ctx,
            ),
            None => body,
        };

        if fill_viewport {
            // 插件内部用 `Scroll { fill: true }` 自己管滚动：固定顶栏 +
            // 滚动会话树 + 贴底状态条，宿主不能再套一层滚动。
            div()
                .id("plugin-sidebar-body")
                .flex()
                .flex_col()
                .size_full()
                .min_h_0()
                .overflow_hidden()
                .child(body)
        } else {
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
}

// ---------------------------------------------------------------------------
// 运行态徽章（插件页面与插件中心共用）
// ---------------------------------------------------------------------------

pub(crate) fn status_badge(status: &PluginStatus, palette: &TokenPalette, cx: &App) -> AnyElement {
    let motion_enabled = crate::motion::motion_enabled(cx);
    let (dot_color, text_color) = match status {
        PluginStatus::Disabled => (palette.muted.alpha(0.65), palette.muted),
        PluginStatus::Starting => (palette.warning, palette.warning),
        PluginStatus::Running => (palette.success, palette.muted),
        PluginStatus::Faulted { .. } => (palette.danger, palette.danger),
    };
    // 对齐 Kettu `plugin-state.css` `.k-plug-state`：6px 圆点 + 纯文字状态，不再画彩色边框胶囊。
    let badge = h_flex()
        .id(SharedString::from(format!(
            "plugin-status-{}",
            status.key()
        )))
        .flex_shrink_0()
        .items_center()
        .gap(px(6.))
        .text_size(px(12.))
        .text_color(text_color)
        .child(
            div()
                .size(px(6.))
                .flex_shrink_0()
                .rounded_full()
                .bg(dot_color),
        )
        .child(status.label());
    if motion_enabled {
        badge
            .with_animation(
                transition_id("plugin-status-fade", status.key(), 0),
                Animation::new(crate::motion::DURATION_FAST)
                    .with_easing(crate::motion::ease_standard),
                |el, delta| el.opacity(0.45 + 0.55 * delta),
            )
            .into_any_element()
    } else {
        badge.into_any_element()
    }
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
                            // 与插件 `HostAction::PickPath` 共用同一把进程级锁：
                            // 两个入口并发时只能有一个真正开出 `NSOpenPanel`。
                            let Some(guard) = PathPickGuard::acquire("settings") else {
                                tracing::warn!(
                                    plugin = %plugin_id,
                                    "已有原生路径选择面板在途，忽略本次设置页选择"
                                );
                                return;
                            };
                            cx.activate(true);
                            let receiver = cx.prompt_for_paths(options);
                            let center = center.clone();
                            let plugin_id = plugin_id.clone();
                            let values = values.clone();
                            let input = input.clone();
                            let field_key = field_key.clone();
                            window
                                .spawn(cx, async move |cx| {
                                    // 守卫随任务存活到面板返回；任务被丢弃也会释放锁。
                                    let _guard = guard;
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
            let border = palette.border.alpha(0.65);
            content = content.child(
                v_flex()
                    .w_full()
                    .rounded(px(12.))
                    .bg(palette.surface)
                    .border_1()
                    .border_color(border)
                    .shadow(vec![
                        gpui_kit::component::box_shadow(
                            px(0.),
                            px(1.),
                            px(2.),
                            px(0.),
                            gpui::black().alpha(0.04),
                        ),
                        gpui_kit::component::box_shadow(
                            px(0.),
                            px(4.),
                            px(12.),
                            px(0.),
                            gpui::black().alpha(0.03),
                        ),
                    ])
                    .px(px(14.))
                    .children(rows.into_iter().enumerate().map(move |(index, row)| {
                        // 行间分隔线与 `settings_group` 一致：最后一行不画。
                        div()
                            .w_full()
                            .py(px(10.))
                            .when(index + 1 < row_count, |this| {
                                this.border_b_1().border_color(border.alpha(0.75))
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
        check_renderable, page_fill_viewport, page_padding, page_sidebar_width, pane_belongs_to,
        path_picker_label, path_prompt_options, permission_badges, permission_badges_with_risk,
        setting_control, setting_display_value, take_picked_dir, text_control_width, PathPickGuard,
        PermissionKind, SettingControl, PICK_PATH_IN_FLIGHT_REASON,
    };
    use gpui_kit::px;
    use melody_plugin_api::{
        PermissionSpec, SelectOption, SettingField, SettingValue, SettingsSchema, SettingsValues,
        ViewNode,
    };
    use std::collections::BTreeMap;

    #[test]
    fn path_pick_lock_is_process_wide_and_released_on_drop() {
        // 插件 HostAction 与设置页共用同一把锁：第二个入口必须被拒绝，
        // 否则会同时开出两个 `NSOpenPanel`，App 表现为假死。
        let first = PathPickGuard::acquire("host-action");
        assert!(first.is_some(), "首个请求应当拿到原生面板锁");
        assert!(
            PathPickGuard::acquire("settings").is_none(),
            "面板在途时第二个入口必须被拒绝"
        );
        drop(first);
        let after = PathPickGuard::acquire("settings");
        assert!(after.is_some(), "守卫 Drop 后必须释放锁");
        drop(after);
        assert!(!PICK_PATH_IN_FLIGHT_REASON.is_empty());
    }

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
        let absolute_path = if cfg!(windows) {
            r"C:\Users\example\Documents"
        } else {
            "/Users/example/Documents"
        };
        let mut saved = SettingsValues::new();
        saved.insert("vault", SettingValue::Text(absolute_path.to_string()));
        assert_eq!(
            schema
                .merge(&saved)
                .get("vault")
                .and_then(SettingValue::as_text),
            Some(absolute_path)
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
            pty: false,
            background_daemon: false,
            local_server: false,
            os_automation: false,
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

    #[test]
    fn permission_badges_only_flag_write_exec_and_network_as_risky() {
        // 风险规则：只有写入 / 执行 / 联网算高风险，其余（读取、键值存储、
        // 通知、能力调用）保持中性，列表卡片因此不会整排刷成警示色。
        let permissions = PermissionSpec {
            fs_read: true,
            fs_write: true,
            http_domains: vec!["example.com".to_string()],
            kv: true,
            notifications: true,
            process_exec: true,
            bus_invoke: vec!["*".to_string()],
            pty: false,
            background_daemon: false,
            local_server: false,
            os_automation: false,
        };
        let badges = permission_badges_with_risk(&permissions);
        let risky: Vec<(&str, bool)> = badges
            .iter()
            .map(|(label, risky)| (label.as_str(), *risky))
            .collect();
        assert_eq!(
            risky,
            vec![
                ("读取文件", false),
                ("写入文件", true),
                ("键值存储", false),
                ("发送通知", false),
                ("执行命令", true),
                ("网络：1 个域名", true),
                ("调用任意插件", false),
            ]
        );

        // 文案薄壳与带风险版本一一对应（顺序与条数完全一致）。
        assert_eq!(
            permission_badges(&permissions),
            permission_badges_with_risk(&permissions)
                .into_iter()
                .map(|(label, _)| label)
                .collect::<Vec<_>>()
        );

        for kind in [
            PermissionKind::FsWrite,
            PermissionKind::ProcessExec,
            PermissionKind::Http,
        ] {
            assert!(kind.is_risky(), "{kind:?} 应为高风险权限");
        }
        for kind in [
            PermissionKind::FsRead,
            PermissionKind::Kv,
            PermissionKind::Notifications,
            PermissionKind::Bus,
        ] {
            assert!(!kind.is_risky(), "{kind:?} 不应算高风险权限");
        }
    }

    #[test]
    fn v3_permissions_are_all_high_risk_badges() {
        // PL-19 的四个新权限（终端 / 后台常驻 / 本地端口 / 系统自动化）在协议层
        // 默认关闭；一旦声明，它们在列表卡片、详情页与安装确认处都必须是
        // 「高风险」徽章，不能被静默漏掉。
        let permissions = PermissionSpec {
            pty: true,
            background_daemon: true,
            local_server: true,
            os_automation: true,
            ..PermissionSpec::default()
        };
        assert_eq!(
            permission_badges(&permissions),
            vec!["申请终端", "后台常驻", "本地端口", "系统自动化"]
        );
        assert_eq!(
            permission_badges_with_risk(&permissions),
            vec![
                ("申请终端".to_string(), true),
                ("后台常驻".to_string(), true),
                ("本地端口".to_string(), true),
                ("系统自动化".to_string(), true),
            ]
        );
        for kind in [
            PermissionKind::Pty,
            PermissionKind::BackgroundDaemon,
            PermissionKind::LocalServer,
            PermissionKind::OsAutomation,
        ] {
            assert!(kind.is_risky(), "{kind:?} 必须算高风险权限");
        }
        // 与旧权限的组合顺序稳定：执行命令之后、联网之前。
        let combined = PermissionSpec {
            process_exec: true,
            pty: true,
            background_daemon: true,
            local_server: true,
            os_automation: true,
            http_domains: vec!["example.com".to_string()],
            ..PermissionSpec::default()
        };
        assert_eq!(
            permission_badges(&combined),
            vec![
                "执行命令",
                "申请终端",
                "后台常驻",
                "本地端口",
                "系统自动化",
                "网络：1 个域名",
            ]
        );
    }

    #[test]
    fn plugin_view_cache_is_dropped_on_revision_change_and_view_loss() {
        // 复核回归：`sync_revision` 曾经只清动效状态，`Select` / `Slider` /
        // `Input` 实体在插件重载后一直挂在页面实体上（长生命周期泄漏）。
        // 这里守卫清理入口本身，以及四条必经路径：主卡片 / 侧栏的 revision
        // 变化，以及两者「视图消失」的分支。
        let production = include_str!("pages.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap_or_default();

        let clear_impl = production
            .split("pub fn clear_view_cache")
            .nth(1)
            .and_then(|rest| rest.split("fn input_entity").next())
            .unwrap_or_default();
        for field in [
            "self.inputs.clear()",
            "self.values.borrow_mut().clear()",
            "self.textareas.clear()",
            "self.textarea_values.borrow_mut().clear()",
            "self.selects.clear()",
            "self.select_signatures.clear()",
            "self.sliders.clear()",
            "self.slider_specs.clear()",
            "self.mentions.clear()",
            "self.subscriptions.clear()",
            "self.view_state.clear()",
        ] {
            assert!(clear_impl.contains(field), "清理入口遗漏 {field}");
        }

        // 主卡片与侧栏的 revision 变化都必须走同一个清理入口。
        let sync_bodies: Vec<&str> = production.split("fn sync_revision").skip(1).collect();
        assert_eq!(sync_bodies.len(), 2, "主卡片与侧栏都必须有 sync_revision");
        for body in sync_bodies {
            assert!(
                body.contains("self.cache.clear_view_cache()"),
                "revision 变化必须清空控件实体缓存"
            );
        }

        // 视图消失的分支同样不能只清动效：取标记后的片段检查调用了入口。
        for marker in ["if view.is_none() {", "if sidebar_view.is_none() {"] {
            let branch = production.split(marker).nth(1).unwrap_or_default();
            let head: String = branch.chars().take(400).collect();
            assert!(
                head.contains("self.cache.clear_view_cache()"),
                "{marker} 分支必须清空控件实体缓存"
            );
        }

        // 不允许退回「只清动效状态」的半套清理。
        assert!(
            !production.contains("self.cache.view_state.clear()"),
            "清理必须走 clear_view_cache()，不能只清动效状态"
        );
    }

    #[test]
    fn authorize_dir_only_accepts_directories_the_user_picked() {
        let dir = tempfile::tempdir().unwrap_or_else(|error| panic!("{error}"));
        let path = dir.path().to_path_buf();
        let canonical = std::fs::canonicalize(&path).unwrap_or_else(|error| panic!("{error}"));
        let mut picked = BTreeMap::new();

        assert!(
            !take_picked_dir(&mut picked, "melody.demo", &path),
            "没有选择记录的目录必须拒绝"
        );
        picked
            .entry("melody.demo".to_string())
            .or_default()
            .insert(canonical);
        assert!(
            take_picked_dir(&mut picked, "melody.demo", &path),
            "用户刚选过的目录必须放行"
        );
        assert!(
            !take_picked_dir(&mut picked, "melody.demo", &path),
            "授权必须一次消费，不能反复复用"
        );
        assert!(
            !take_picked_dir(&mut picked, "other.plugin", &path),
            "选择记录按插件隔离"
        );
    }

    /// Terra 阻塞项 2 的回归：`Page` 被拆成侧栏 + 内容区之后，页面级
    /// `drop_target` 必须仍然可以从根视图读到——主卡片、侧栏、子窗口三处
    /// 渲染点都靠它挂拖放监听。
    /// Terra 阻塞项 2 的回归：`Page` 被拆成侧栏 + 内容区后，页面级
    /// `drop_target` 必须随拆分一起交出来——主卡片与侧栏两处渲染点都靠它挂
    /// 拖放监听，否则页面级拖放只在子窗口里生效。
    #[test]
    fn split_page_surfaces_the_page_drop_target() {
        use super::split_page_with_drop_target;
        use melody_plugin_api::ViewNode;

        let page = ViewNode::Page {
            sidebar: Some(Box::new(ViewNode::text("侧栏"))),
            shortcuts: Vec::new(),
            drop_target: Some("page-drop".to_string()),
            fill_viewport: false,
            padding: None,
            sidebar_width: None,
            content: Box::new(ViewNode::text("正文")),
        };
        let (sidebar, content, drop_target) = split_page_with_drop_target(&page);
        assert!(sidebar.is_some(), "侧栏必须被拆出来");
        assert!(matches!(content, ViewNode::Text { .. }));
        assert_eq!(drop_target, Some("page-drop"), "拆分必须同时交回页面级落点");
        page.validate()
            .unwrap_or_else(|error| panic!("带 drop_target 的 Page 必须合法：{error}"));

        // 没有 drop_target 的页面拆出来仍然没有落点。
        let plain = ViewNode::Page {
            sidebar: Some(Box::new(ViewNode::text("侧栏"))),
            shortcuts: Vec::new(),
            drop_target: None,
            fill_viewport: false,
            padding: None,
            sidebar_width: None,
            content: Box::new(ViewNode::text("正文")),
        };
        assert_eq!(split_page_with_drop_target(&plain).2, None);

        // 非 Page 根节点：没有侧栏、整块就是内容、没有页面级落点。
        let plain_node = ViewNode::text("x");
        let (sidebar, content, drop_target) = split_page_with_drop_target(&plain_node);
        assert!(sidebar.is_none());
        assert!(matches!(content, ViewNode::Text { .. }));
        assert_eq!(drop_target, None);

        // `split_page` 只取前两项，行为不变（壳层判断「有没有侧栏」仍用它）。
        let (sidebar, _) = super::split_page(&page);
        assert!(sidebar.is_some());

        // 三处渲染点必须读到**同一个**落点：主卡片与侧栏走 `split_page_with_drop_target`，
        // 子窗口把整棵 Page 交给通用渲染分支（`drop_target_of`）。两者都从
        // `Page.drop_target` 取值，不能有一处掉队。
        assert_eq!(
            crate::plugins::drop_target::drop_target_of(&page),
            split_page_with_drop_target(&page).2,
            "拆分路径与通用路径必须给出同一个页面级落点"
        );
    }

    #[test]
    fn page_fill_accessors_keep_old_pages_unchanged() {
        let page = ViewNode::Page {
            shortcuts: Vec::new(),
            sidebar: None,
            drop_target: None,
            fill_viewport: true,
            padding: Some(16.0),
            sidebar_width: Some(300.0),
            content: Box::new(ViewNode::text("正文")),
        };
        assert!(page_fill_viewport(&page));
        assert_eq!(page_padding(&page), 16.0);
        assert_eq!(page_sidebar_width(&page), Some(300.0));

        let legacy = ViewNode::Page {
            shortcuts: Vec::new(),
            sidebar: None,
            drop_target: None,
            fill_viewport: false,
            padding: None,
            sidebar_width: None,
            content: Box::new(ViewNode::text("旧页面")),
        };
        assert!(!page_fill_viewport(&legacy));
        assert_eq!(page_padding(&legacy), 0.0);
        assert_eq!(page_sidebar_width(&legacy), None);
        // 非 Page 根节点一律按旧全宽路径处理。
        let text = ViewNode::text("x");
        assert!(!page_fill_viewport(&text));
        assert_eq!(page_sidebar_width(&text), None);
    }

    #[test]
    fn terminal_pane_ids_must_belong_to_the_plugin() {
        assert!(pane_belongs_to("melody.demo", "melody.demo:main"));
        assert!(pane_belongs_to("melody.demo", "melody.demo:"));
        // 前缀相同但不是同一个插件（缺冒号 / 多一层名字）都要拒绝。
        assert!(!pane_belongs_to("melody.demo", "melody.demo2:main"));
        assert!(!pane_belongs_to("melody.demo", "melody.demox"));
        assert!(!pane_belongs_to("melody.demo", "other:main"));
        assert!(!pane_belongs_to("", "melody.demo:main"));
    }
}
