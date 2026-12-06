//! 插件运行后端的统一抽象（PL-2 定义，PL-3 落地 Wasmtime 实现）。
//!
//! PL-19 起一个后端可能同时托管两类插件：进程内 WASM 与旁路原生进程
//! （sidecar）。sidecar 能在没有请求时主动推流（视图补丁、终端输出、通知），
//! 因此抽象层新增了「推流」与「唤醒」两件与请求-响应正交的事：
//!
//! - [`PluginPush`]：后端攒下的待处理推流，宿主在 UI 帧开始时用
//!   [`PluginBackend::drain_push_events`] **按插件**取走（一个后端可能同时托管
//!   多个 sidecar 进程，推流本身不带 `plugin_id`，归属只能由队列保证）；
//! - [`WakeCallback`]：推流到达时唤醒渲染线程的回调（GPUI 的 `cx.notify()`），
//!   没有推流就没有唤醒——空闲 0% CPU 靠这条约定维持。
//!
//! 四个新方法都有**默认实现**（空操作 / 空列表 / `Ok(())`），进程内 WASM 与
//! 示范后端不需要改一行代码。

use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use melody_core::plugin::{CapabilityBus, DiscoveredPlugin};
use melody_plugin_api::{
    SettingsValues, UiEvent, ViewNode, ViewPatchOp, WindowClose, WindowSpec, WindowUpdate,
};

use crate::error::PluginHostError;

/// 插件主动推给宿主的事件（不需要宿主先发请求）。
///
/// 传输层只负责「按到达顺序排队」，不理解视图语义：补丁的 apply + validate
/// 必须发生在渲染线程，避免读线程与渲染线程抢同一棵树。
#[derive(Debug, Clone, PartialEq)]
pub enum PluginPush {
    /// 整树替换（插件重新提交了完整视图）。
    ViewReplaced(ViewNode),
    /// 增量补丁（宿主按节点 id 应用；失败只丢弃这一帧并保留旧视图，
    /// 不重排、不自动要求整树重发）。
    ViewPatched(Vec<ViewPatchOp>),
    /// 整树视图在传输层就没通过校验（`ViewNode::validate`），被拦下。
    ///
    /// 不是故障：插件仍在运行，宿主保留旧视图，把原因交给 UI 展示，
    /// 避免界面静默锁死在旧树上。
    ViewRejected {
        /// 面向用户的中文原因（含校验错误）。
        reason: String,
    },
    /// 终端字节流（`pane_id` 是宿主可见的全局面板 id）。
    TerminalOutput {
        /// 面板 id（插件 id 前缀已由后端补上）。
        pane_id: String,
        /// 原始字节（UTF-8 / 转义序列原样透传）。
        bytes: Vec<u8>,
    },
    /// 插件请求发一条系统通知。
    Notification(QueuedPluginNotification),
    /// 一次异步请求的结局（启动 / 渲染 / 事件 / 设置变更）。
    ///
    /// 宿主把请求投进后端后立刻返回；结果（成功视图或失败原因）在渲染线程上
    /// 通过这条推流到达，因此 UI 永远不会阻塞在插件 IO 上。
    RequestSettled(PluginRequestOutcome),
    /// 插件 / 传输层故障（`fault` 帧、协议错误、进程退出、请求超时）。
    Fault {
        /// 面向用户的中文原因。
        reason: String,
    },
    /// 插件请求宿主执行一个原生动作（剪贴板 / 文件选择器 / 动态授权目录）。
    HostAction(HostActionRequest),
    /// 插件请求宿主管理一个子窗口（打开 / 更新 / 关闭）。
    ///
    /// 窗口是渲染线程独占的资源（GPUI `Window` 句柄不能跨线程），因此传输层
    /// 只把**已校验的请求**排队，真正的开窗 / 改树 / 关窗由宿主在渲染线程上
    /// 完成。
    Window(WindowRequest),
}

/// 插件发起的一次子窗口请求。
///
/// 传输层只做反序列化与排队：窗口数量上限、窗口是否存在、渲染树是否合法都
/// 由**渲染线程**判定（那是唯一持有窗口句柄的地方）。判定结果经
/// [`PluginBackend::respond_host_action`] 回填，`request_id` 为 `None` 时插件
/// 明确表示「不需要应答」，宿主只记日志。
#[derive(Debug, Clone, PartialEq)]
pub struct WindowRequest {
    /// 插件给的请求 id（回填 `host_action_result` 时原样带回）。
    pub request_id: Option<u64>,
    /// 具体动作。
    pub action: WindowAction,
}

/// 子窗口请求的具体动作。
#[derive(Debug, Clone, PartialEq)]
pub enum WindowAction {
    /// 打开子窗口；`window_id` 已存在时宿主应聚焦并更新它，而不是再开一个。
    Open(WindowSpec),
    /// 更新已存在的子窗口。
    Update(WindowUpdate),
    /// 关闭子窗口。
    Close(WindowClose),
}

/// 异步请求的种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendRequestKind {
    /// 启动。
    Start,
    /// 整树渲染。
    Render,
    /// UI 事件分发。
    Dispatch,
    /// 设置变更。
    SettingsChanged,
    /// 跨插件能力调用（`invoke`）。
    Invoke,
}

impl BackendRequestKind {
    /// 稳定标识（日志 / 错误信息用）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Render => "render",
            Self::Dispatch => "dispatch",
            Self::SettingsChanged => "settings_changed",
            Self::Invoke => "invoke",
        }
    }
}

/// 一次异步请求的结局。
#[derive(Debug, Clone, PartialEq)]
pub struct PluginRequestOutcome {
    /// 请求种类。
    pub request: BackendRequestKind,
    /// 请求 id（后端内部单调递增；诊断用）。
    pub request_id: u64,
    /// 是否成功。
    pub ok: bool,
    /// 失败原因（`ok == false` 时必填）。
    pub error: Option<String>,
    /// 成功时的视图（`render` 必有；`dispatch` / `settings_changed` 可无）。
    pub view: Option<ViewNode>,
}

/// 原生选择器的选择模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathPickMode {
    /// 选择文件。
    File,
    /// 选择目录。
    Directory,
}

/// 插件请求宿主执行的原生动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostActionRequest {
    /// 写入系统剪贴板。
    ClipboardWrite {
        /// 发起插件 id。
        plugin_id: String,
        /// 文本内容（已按上限截断）。
        text: String,
    },
    /// 打开原生文件 / 目录选择器，结果通过 `host_action_result` 帧回填。
    PickPath {
        /// 发起插件 id。
        plugin_id: String,
        /// 请求 id（回填时原样带回）。
        request_id: u64,
        /// 选择模式。
        mode: PathPickMode,
        /// 面板标题（可选）。
        title: Option<String>,
    },
    /// 把用户刚刚选定的目录动态加入授权目录。
    AuthorizeDir {
        /// 发起插件 id。
        plugin_id: String,
        /// 请求 id（回填时原样带回）。
        request_id: u64,
        /// 目录绝对路径。
        path: String,
    },
}

/// 通知队列里的条目。
///
/// 与 `host:notifications` 共用同一结构，避免 sidecar 与 WASM 两条链路出现
/// 两套通知模型；`plugin_id` / `plugin_name` 由宿主按清单填写，插件无法冒充。
pub type QueuedPluginNotification = crate::notifications::PluginNotification;

/// 推流到达时唤醒宿主渲染线程的回调。
///
/// 参数是被唤醒的插件 id：一个后端可能托管多个插件，宿主据此决定重绘范围。
/// 回调由宿主注入（GPUI 侧通常是 `cx.notify()`），后端只在**确实入队了新推流**
/// 后调用一次，不做定时器、不做轮询。
pub type WakeCallback = Arc<dyn Fn(&str) + Send + Sync>;

/// 插件运行后端。
///
/// 生命周期：`load` → `start` →（`render` / `dispatch` / `settings_changed`）*
/// → `stop` → `unload`。`reload` 由宿主管理器组合 `stop` + `load` + `start`。
///
/// 实现约定：
/// - `start` 失败、`render`/`dispatch`/`settings_changed` 返回错误，都只意味着
///   **这个插件**坏了，宿主会把状态置为 `Faulted` 并把错误文本展示给用户；
/// - 后端不得 panic、不得 `unwrap`，任何异常都要转成 [`PluginHostError`]；
/// - `dispatch` / `settings_changed` 返回 `Ok(None)` 表示视图不变。
pub trait PluginBackend {
    /// 后端类型标识（`builtin` / `wasm`），只用于日志与诊断。
    fn kind(&self) -> &'static str;

    /// 加载插件资源（不注册能力总线）。
    fn load(
        &mut self,
        plugin: &DiscoveredPlugin,
        settings: &SettingsValues,
    ) -> Result<(), PluginHostError>;

    /// 卸载插件资源；插件不存在时视为成功。
    fn unload(&mut self, plugin_id: &str) -> Result<(), PluginHostError>;

    /// 启动插件：注册能力总线并产出首帧视图所需的状态。
    ///
    /// `bus` 是 `Arc`：WASM 后端需要把它交给 `host:bus` 桥接与能力处理器。
    fn start(
        &mut self,
        plugin: &DiscoveredPlugin,
        settings: &SettingsValues,
        bus: &Arc<CapabilityBus>,
    ) -> Result<(), PluginHostError>;

    /// 停用插件：注销能力总线。插件不存在时视为成功。
    fn stop(&mut self, plugin_id: &str, bus: &Arc<CapabilityBus>) -> Result<(), PluginHostError>;

    /// 渲染当前视图。
    fn render(
        &mut self,
        plugin_id: &str,
        settings: &SettingsValues,
    ) -> Result<ViewNode, PluginHostError>;

    /// 分发一个 UI 事件；返回新的视图树（`None` 表示视图不变）。
    fn dispatch(
        &mut self,
        plugin_id: &str,
        event: &UiEvent,
        settings: &SettingsValues,
    ) -> Result<Option<ViewNode>, PluginHostError>;

    /// 分发一个来自插件子窗口的 UI 事件。
    ///
    /// `window_id` 是事件来源窗口（`None` = 主窗口）。默认实现直接转给
    /// [`PluginBackend::dispatch`]：进程内后端只有一个窗口，忽略上下文即可；
    /// sidecar 后端把它写进 `dispatch` 帧，插件据此区分「哪个窗口发来的」。
    fn dispatch_in_window(
        &mut self,
        plugin_id: &str,
        window_id: Option<&str>,
        event: &UiEvent,
        settings: &SettingsValues,
    ) -> Result<Option<ViewNode>, PluginHostError> {
        let _ = window_id;
        self.dispatch(plugin_id, event, settings)
    }

    /// 设置变更推送；返回新的视图树（`None` 表示视图不变）。
    fn settings_changed(
        &mut self,
        plugin_id: &str,
        settings: &SettingsValues,
    ) -> Result<Option<ViewNode>, PluginHostError>;

    /// 同步用户授权目录（`PluginsSettings::authorized_dirs` 的唯一真源快照）。
    ///
    /// 进程内示范后端不需要它；WASM 后端的 `host:fs` 只在这些目录内工作，
    /// 因此每次启停同步都必须刷新一次。默认实现是空操作。
    fn set_authorized_dirs(&mut self, _dirs: &BTreeMap<String, Vec<PathBuf>>) {}

    /// 注入「有推流到达」的唤醒回调。
    ///
    /// 只有能主动推流的后端（sidecar）需要它；默认实现是空操作，进程内 WASM
    /// 后端的视图变化全部由请求返回，不产生推流。
    fn set_wake_callback(&mut self, _callback: WakeCallback) {}

    /// 取走某个插件全部待处理推流（保持到达顺序）。
    ///
    /// 宿主应在每个 UI 帧开始时按唤醒来源的插件调用一次。
    /// [`PluginPush`] 本身不带 `plugin_id`，因此归属由后端队列保证：sidecar
    /// 后端为每个进程（= 每个插件）维护独立队列，这里只会取到 `plugin_id`
    /// 自己的帧，绝不把别的插件的推流混进来。
    ///
    /// 默认实现返回空列表（进程内 WASM / 示范后端不产生推流）。
    fn drain_push_events(&mut self, _plugin_id: &str) -> Vec<PluginPush> {
        Vec::new()
    }

    /// 向终端面板写用户输入。
    ///
    /// `pane_id` 是宿主可见的全局面板 id（`<plugin_id>:<局部 id>`）。默认实现
    /// 直接成功：没有终端能力的后端应当把输入交给宿主原生终端处理。
    fn send_terminal_input(
        &mut self,
        _pane_id: &str,
        _bytes: &[u8],
    ) -> Result<(), PluginHostError> {
        Ok(())
    }

    /// 通知终端面板尺寸变化（`cols` × `rows`）。
    ///
    /// 默认实现直接成功（理由同 [`Self::send_terminal_input`]）。
    fn resize_terminal(
        &mut self,
        _pane_id: &str,
        _cols: u16,
        _rows: u16,
    ) -> Result<(), PluginHostError> {
        Ok(())
    }

    /// 后端是否支持异步请求（请求入队即返回，结果走推流）。
    ///
    /// 只有 sidecar 后端返回 `true`：WASM 调用在进程内执行、天然有 fuel 与
    /// 墙钟预算，宿主继续走同步路径；sidecar 是真实 IO，必须异步。
    fn supports_async_requests(&self) -> bool {
        false
    }

    /// 异步启动：投递请求后立刻返回，结局是
    /// [`PluginPush::RequestSettled`]（`Start`）。
    fn start_async(
        &mut self,
        _plugin: &DiscoveredPlugin,
        _settings: &SettingsValues,
        _bus: &Arc<CapabilityBus>,
    ) -> Result<(), PluginHostError> {
        Err(PluginHostError::Backend("该后端不支持异步启动".to_string()))
    }

    /// 异步渲染：结局是 [`PluginPush::RequestSettled`]（`Render`，带整树）。
    fn render_async(
        &mut self,
        _plugin_id: &str,
        _settings: &SettingsValues,
    ) -> Result<(), PluginHostError> {
        Err(PluginHostError::Backend("该后端不支持异步渲染".to_string()))
    }

    /// 异步事件分发：结局是 [`PluginPush::RequestSettled`]（`Dispatch`）。
    fn dispatch_async(
        &mut self,
        _plugin_id: &str,
        _event: &UiEvent,
        _settings: &SettingsValues,
    ) -> Result<(), PluginHostError> {
        Err(PluginHostError::Backend(
            "该后端不支持异步事件分发".to_string(),
        ))
    }

    /// 异步分发一个来自插件子窗口的事件（`window_id` = `None` 表示主窗口）。
    ///
    /// 默认实现忽略窗口上下文，转给 [`PluginBackend::dispatch_async`]。
    fn dispatch_in_window_async(
        &mut self,
        plugin_id: &str,
        window_id: Option<&str>,
        event: &UiEvent,
        settings: &SettingsValues,
    ) -> Result<(), PluginHostError> {
        let _ = window_id;
        self.dispatch_async(plugin_id, event, settings)
    }

    /// 异步设置变更：结局是 [`PluginPush::RequestSettled`]（`SettingsChanged`）。
    fn settings_changed_async(
        &mut self,
        _plugin_id: &str,
        _settings: &SettingsValues,
    ) -> Result<(), PluginHostError> {
        Err(PluginHostError::Backend(
            "该后端不支持异步设置推送".to_string(),
        ))
    }

    /// 回填宿主动作结果（原生选择器 / 动态授权目录）。
    fn respond_host_action(
        &mut self,
        _plugin_id: &str,
        _request_id: u64,
        _ok: bool,
        _path: Option<&str>,
        _error: Option<&str>,
    ) -> Result<(), PluginHostError> {
        Err(PluginHostError::Backend(
            "该后端不支持宿主动作回填".to_string(),
        ))
    }

    /// 回收全部运行中的插件（应用退出时调用）。
    fn stop_all(&mut self) {}
}
