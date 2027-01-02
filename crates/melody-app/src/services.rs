//! 系统能力（通知 / 更新）的 GPUI 侧胶水层。
//!
//! 这里把 `melody-core` 里同步、阻塞的服务包成「后台线程执行 + 前台回推状态」的
//! GPUI Entity，满足 Wave 4 的硬性约束：**绝不在渲染线程同步等待网络或系统调用**。
//!
//! - [`UpdateController`]：自动更新状态机的 UI 侧驱动（检查 / 下载进度 / 重启）；
//! - [`NotificationController`]：系统通知发送与降级（裸二进制 → 应用内 Toast）；
//! - [`AppServices`]：进程级 `Global`，托盘菜单与各设置页共享同一份实例。

use std::{
    cell::{Cell, RefCell},
    sync::{
        mpsc::{self, TryRecvError},
        Arc, Mutex,
    },
    time::Duration,
};

use gpui_kit::component::{
    notification::{Notification, NotificationType},
    WindowExt as _,
};
use gpui_kit::*;
use melody_core::{
    create_updater, BundleStatus, NotificationDelivery, NotificationOutcome,
    NotificationPermission, NotificationRequest, NotificationService, NotificationSettings,
    ReleaseInfo, UpdateChannel, UpdateState, UpdaterService, UpdaterSettings,
};

use crate::shell::ShellView;
use crate::system_ops::{GlobalHotkeyService, SleepGuard};

/// 后台任务结果轮询间隔（不阻塞渲染线程，只是轻量定时器）。
const POLL_INTERVAL: Duration = Duration::from_millis(30);

/// 后台检查结果。
type CheckResult = Result<(UpdateState, Option<ReleaseInfo>), String>;

/// 下载过程中后台线程回推的消息。
enum DownloadMessage {
    /// 进度（0.0..=1.0）。
    Progress(f32),
    /// 结束（成功或失败）。状态体积较大，装箱避免枚举膨胀。
    Finished {
        state: Box<UpdateState>,
        release: Option<Box<ReleaseInfo>>,
    },
}

/// 自动更新控制器（UI 侧）。
pub struct UpdateController {
    updater: Arc<Mutex<Box<dyn UpdaterService>>>,
    backend: &'static str,
    state: UpdateState,
    release: Option<ReleaseInfo>,
    notice: Option<SharedString>,
    task: Option<Task<()>>,
}

impl UpdateController {
    /// 按配置创建控制器（后端由 melody-core 的 feature / `MELODY_UPDATER` 决定）。
    pub fn new(channel: UpdateChannel) -> Self {
        let updater = create_updater(&UpdaterSettings {
            auto_check: true,
            channel: channel.id().to_string(),
        });
        let backend = updater.backend_name();
        let mut controller = Self {
            updater: Arc::new(Mutex::new(updater)),
            backend,
            state: UpdateState::initial(),
            release: None,
            notice: None,
            task: None,
        };
        controller.release = controller
            .with_service(|service| service.release().cloned())
            .flatten();
        controller
    }

    /// 在锁保护下访问后端；锁中毒时记录日志并返回 `None`。
    fn with_service<R>(&self, access: impl FnOnce(&mut Box<dyn UpdaterService>) -> R) -> Option<R> {
        match self.updater.lock() {
            Ok(mut service) => Some(access(&mut service)),
            Err(error) => {
                tracing::error!(%error, "更新服务锁已中毒");
                None
            }
        }
    }

    /// 后端名称（`mock-updater` / `velopack` / `placeholder`）。
    pub fn backend_name(&self) -> &'static str {
        self.backend
    }

    /// 当前状态。
    pub fn state(&self) -> &UpdateState {
        &self.state
    }

    /// 当前可用版本。
    pub fn release(&self) -> Option<&ReleaseInfo> {
        self.release.as_ref()
    }

    /// 最近一次操作回执。
    pub fn notice(&self) -> Option<&SharedString> {
        self.notice.as_ref()
    }

    /// 当前通道。
    pub fn channel(&self) -> UpdateChannel {
        self.with_service(|service| service.channel())
            .unwrap_or_default()
    }

    /// 切换通道：后端复位到 `Idle`，UI 同步清空版本信息。
    pub fn set_channel(&mut self, channel: UpdateChannel, cx: &mut Context<Self>) {
        if self.channel() == channel {
            return;
        }
        self.with_service(|service| service.set_channel(channel));
        self.state = UpdateState::Idle;
        self.release = None;
        self.notice = Some(SharedString::from(format!(
            "已切换到{}，下次检查将读取该通道",
            channel.title()
        )));
        self.publish_status_line(cx);
        crate::tray::refresh_menu(cx);
        cx.notify();
    }

    /// 把最新状态文案写进 [`AppServices::update_status`]，供托盘菜单读取。
    ///
    /// 菜单构建器运行在 `gpui-tray` 的动作分发里，此时 [`UpdateController`] 正被
    /// 可变借用，**不能再 `read` 这个 Entity**（会 panic「already being updated」），
    /// 因此状态行必须走这份旁路缓存。
    fn publish_status_line(&self, cx: &mut Context<Self>) {
        if let Some(services) = cx.try_global::<AppServices>() {
            services.update_status.replace(SharedString::from(format!(
                "更新：{}",
                self.state.message()
            )));
        }
    }

    /// 应用一次状态跃迁（非法跃迁只记日志）。
    fn apply_state(&mut self, next: UpdateState, cx: &mut Context<Self>) {
        if !self.state.can_transition_to(&next) {
            tracing::warn!(from = ?self.state, to = ?next, "UI 更新状态机的非法跃迁已被忽略");
            return;
        }
        tracing::debug!(state = %next.message(), "更新状态变更");
        self.state = next;

        // 托盘菜单里的「更新：…」状态行需要跟着变；下载进度是高频帧，跳过。
        if !matches!(self.state, UpdateState::Downloading { .. }) {
            self.publish_status_line(cx);
            crate::tray::refresh_menu(cx);
        }
        cx.notify();
    }

    /// 触发一次检查（后台线程执行，前台轮询回推）。
    pub fn check(&mut self, cx: &mut Context<Self>) {
        if self.state.is_busy() {
            return;
        }
        self.notice = None;
        self.apply_state(UpdateState::Checking, cx);

        let updater = self.updater.clone();
        let (sender, receiver) = mpsc::channel::<CheckResult>();
        cx.background_executor()
            .spawn(async move {
                let result = match updater.lock() {
                    Ok(mut service) => {
                        let state = service.check_for_updates();
                        let release = service.release().cloned();
                        Ok((state, release))
                    }
                    Err(_) => Err("更新服务内部状态异常，请重启应用".to_string()),
                };
                let _ = sender.send(result);
            })
            .detach();

        self.task = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(POLL_INTERVAL).await;
            match receiver.try_recv() {
                Ok(result) => {
                    let _ = this.update(cx, |this, cx| this.finish_check(result, cx));
                    break;
                }
                Err(TryRecvError::Empty) => continue,
                Err(TryRecvError::Disconnected) => {
                    let _ = this.update(cx, |this, cx| {
                        this.apply_state(
                            UpdateState::Error("更新检查任务意外退出".to_string()),
                            cx,
                        );
                    });
                    break;
                }
            }
        }));
    }

    fn finish_check(&mut self, result: CheckResult, cx: &mut Context<Self>) {
        match result {
            Ok((state, release)) => {
                self.release = release;
                let toast = state.toast_message();
                self.apply_state(state, cx);
                if let Some(message) = toast {
                    self.notice = Some(SharedString::from(message));
                }
            }
            Err(message) => {
                self.notice = Some(SharedString::from(message.clone()));
                self.apply_state(UpdateState::Error(message), cx);
            }
        }
    }

    /// 下载并准备安装包（后台线程下载，进度经通道回推）。
    pub fn download(&mut self, cx: &mut Context<Self>) {
        if self.state.is_busy() {
            return;
        }
        if !matches!(self.state, UpdateState::Available(_)) {
            self.notice = Some(SharedString::from("请先检查更新，发现新版本后才能下载"));
            cx.notify();
            return;
        }

        self.notice = None;
        self.apply_state(UpdateState::Downloading { progress: 0.0 }, cx);

        let updater = self.updater.clone();
        let (sender, receiver) = mpsc::channel::<DownloadMessage>();
        cx.background_executor()
            .spawn(async move {
                let outcome = match updater.lock() {
                    Ok(mut service) => {
                        let progress_sender = sender.clone();
                        let state = service.download_and_prepare(&mut |progress| {
                            let _ = progress_sender.send(DownloadMessage::Progress(progress));
                        });
                        let release = service.release().cloned();
                        Ok((state, release))
                    }
                    Err(_) => Err("更新服务内部状态异常，请重启应用".to_string()),
                };

                let message = match outcome {
                    Ok((state, release)) => DownloadMessage::Finished {
                        state: Box::new(state),
                        release: release.map(Box::new),
                    },
                    Err(message) => DownloadMessage::Finished {
                        state: Box::new(UpdateState::Error(message)),
                        release: None,
                    },
                };
                let _ = sender.send(message);
            })
            .detach();

        self.task = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(POLL_INTERVAL).await;
            loop {
                match receiver.try_recv() {
                    Ok(DownloadMessage::Progress(progress)) => {
                        let _ = this.update(cx, |this, cx| {
                            this.apply_state(UpdateState::Downloading { progress }, cx);
                        });
                    }
                    Ok(DownloadMessage::Finished { state, release }) => {
                        let _ = this.update(cx, |this, cx| {
                            this.release = release.map(|release| *release);
                            let state = *state;
                            let toast = state.toast_message();
                            this.apply_state(state, cx);
                            if let Some(message) = toast {
                                this.notice = Some(SharedString::from(message));
                            }
                        });
                        return;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        let _ = this.update(cx, |this, cx| {
                            this.apply_state(
                                UpdateState::Error("下载任务意外退出".to_string()),
                                cx,
                            );
                        });
                        return;
                    }
                }
            }
        }));
    }

    /// 重启并安装（Mock 后端只模拟，不会真的重启进程）。
    pub fn restart_to_install(&mut self, cx: &mut Context<Self>) {
        if self.state.is_busy() {
            return;
        }
        if !matches!(self.state, UpdateState::ReadyToRestart(_)) {
            self.notice = Some(SharedString::from("当前没有已下载完成的更新包"));
            cx.notify();
            return;
        }

        let updater = self.updater.clone();
        let backend = self.backend;
        let (sender, receiver) = mpsc::channel::<CheckResult>();
        cx.background_executor()
            .spawn(async move {
                let result = match updater.lock() {
                    Ok(mut service) => {
                        let state = service.restart_to_install();
                        let release = service.release().cloned();
                        Ok((state, release))
                    }
                    Err(_) => Err("更新服务内部状态异常，请重启应用".to_string()),
                };
                let _ = sender.send(result);
            })
            .detach();

        self.task = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(POLL_INTERVAL).await;
            match receiver.try_recv() {
                Ok(result) => {
                    let _ = this.update(cx, |this, cx| {
                        this.finish_check(result, cx);
                        this.notice = Some(SharedString::from(if backend == "mock-updater" {
                            "已模拟完成更新（Mock 后端不会重启应用）"
                        } else {
                            "已交给更新代理，应用即将重启"
                        }));
                        cx.notify();
                    });
                    break;
                }
                Err(TryRecvError::Empty) => continue,
                Err(TryRecvError::Disconnected) => break,
            }
        }));
    }
}

/// 系统通知控制器（UI 侧）。
pub struct NotificationController {
    service: Arc<NotificationService>,
    last: Option<NotificationOutcome>,
    sending: bool,
    task: Option<Task<()>>,
}

impl Default for NotificationController {
    fn default() -> Self {
        Self::new()
    }
}

impl NotificationController {
    /// 使用当前平台后端构造控制器。
    pub fn new() -> Self {
        Self {
            service: Arc::new(NotificationService::new()),
            last: None,
            sending: false,
            task: None,
        }
    }

    /// 平台后端名称。
    pub fn platform(&self) -> &'static str {
        self.service.platform()
    }

    /// Bundle 就绪状态。
    pub fn bundle_status(&self) -> BundleStatus {
        self.service.bundle_status()
    }

    /// 最近一次已知权限。
    pub fn permission(&self) -> NotificationPermission {
        self.service.permission()
    }

    /// 最近一次发送结果。
    pub fn last(&self) -> Option<&NotificationOutcome> {
        self.last.as_ref()
    }

    /// 是否正在发送。
    pub fn is_sending(&self) -> bool {
        self.sending
    }

    /// 发送一条通知（后台线程执行；需要时先请求系统权限）。
    ///
    /// 降级到应用内时会在当前活动窗口弹出 `gpui-component` Toast，
    /// 并在 [`Self::last`] 上留下完整的环境快照供设置页展示。
    pub fn send(
        &mut self,
        settings: NotificationSettings,
        request: NotificationRequest,
        request_permission: bool,
        cx: &mut Context<Self>,
    ) {
        self.send_with_click(settings, request, request_permission, None, cx);
    }

    /// 发送通知，并在用户点击时执行 `on_click`（在后台线程调用）。
    pub fn send_with_click(
        &mut self,
        settings: NotificationSettings,
        request: NotificationRequest,
        request_permission: bool,
        on_click: Option<Box<dyn FnOnce() + Send>>,
        cx: &mut Context<Self>,
    ) {
        if self.sending {
            return;
        }
        self.sending = true;
        cx.notify();

        let service = self.service.clone();
        let (sender, receiver) = mpsc::channel::<NotificationOutcome>();
        cx.background_executor()
            .spawn(async move {
                if request_permission {
                    let permission = service.request_permission();
                    tracing::debug!(?permission, "系统通知权限状态");
                }
                let outcome = service.send_with_click(&settings, &request, on_click);
                let _ = sender.send(outcome);
            })
            .detach();

        self.task = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(POLL_INTERVAL).await;
            match receiver.try_recv() {
                Ok(outcome) => {
                    let _ = this.update(cx, |this, cx| this.finish(outcome, cx));
                    break;
                }
                Err(TryRecvError::Empty) => continue,
                Err(TryRecvError::Disconnected) => {
                    let _ = this.update(cx, |this, cx| {
                        this.sending = false;
                        cx.notify();
                    });
                    break;
                }
            }
        }));
    }

    fn finish(&mut self, outcome: NotificationOutcome, cx: &mut Context<Self>) {
        self.sending = false;

        if let NotificationDelivery::InApp(reason) = outcome.delivery {
            push_in_app_toast(reason.hint(), cx);
        }

        self.last = Some(outcome);
        cx.notify();
    }
}

/// 发送一条测试通知。
///
/// 托盘菜单、设置页「发送测试通知」与启动自检（`MELODY_SEND_TEST_NOTIFICATION=1`）
/// 共用这一条路径，保证行为完全一致。
pub fn send_test_notification(cx: &mut App) {
    let Some(services) = cx.try_global::<AppServices>() else {
        return;
    };
    let controller = services.notification.clone();
    let settings = services
        .shell_entity()
        .map(|shell| shell.read(cx).notification_settings(cx))
        .unwrap_or_default();

    controller.update(cx, |controller, cx| {
        controller.send(settings, NotificationRequest::test_notification(), true, cx);
    });
}

/// 在当前活动窗口弹一条应用内 Toast（系统通知不可用时的降级路径）。
pub fn push_in_app_toast(message: &str, cx: &mut App) {
    let Some(handle) = cx.active_window() else {
        tracing::info!(message, "当前没有活动窗口，应用内提示写入日志");
        return;
    };

    let message = message.to_string();
    if let Err(error) = handle.update(cx, |_, window, cx| {
        window.push_notification(
            Notification::new()
                .with_type(NotificationType::Info)
                .title("系统通知不可用")
                .message(message)
                .autohide(true),
            cx,
        );
    }) {
        tracing::warn!(%error, "应用内 Toast 推送失败");
    }
}

/// 进程级共享服务。
pub struct AppServices {
    /// 更新控制器。
    pub updater: Entity<UpdateController>,
    /// 通知控制器。
    pub notification: Entity<NotificationController>,
    /// 托盘图标句柄（`None` 表示托盘创建失败，功能降级但不影响主窗口）。
    pub tray: RefCell<Option<gpui_tray::Tray>>,
    /// 主窗口句柄（用于托盘菜单唤起窗口）。
    pub main_window: Cell<Option<AnyWindowHandle>>,
    /// 托盘是否处于「已隐藏」状态。
    pub window_hidden: Cell<bool>,
    /// 更新状态行缓存（托盘菜单读它，避免在菜单构建期 read 正在被更新的 Entity）。
    pub update_status: RefCell<SharedString>,
    /// 壳层视图弱引用（托盘菜单需要它来跳转设置页）。
    pub shell: RefCell<Option<WeakEntity<ShellView>>>,
    /// 防休眠守卫（`caffeinate -i -w <pid>` / `systemd-inhibit`）。
    pub sleep_guard: RefCell<SleepGuard>,
    /// 全局热键服务（`global-hotkey`）。
    pub global_hotkey: std::rc::Rc<RefCell<GlobalHotkeyService>>,
}

impl Global for AppServices {}

impl AppServices {
    /// 取全局服务；尚未注册时返回 `None`。
    pub fn get(cx: &App) -> Option<&Self> {
        cx.try_global::<AppServices>()
    }

    /// 取当前 Shell 实体。
    pub fn shell_entity(&self) -> Option<Entity<ShellView>> {
        self.shell.borrow().clone()?.upgrade()
    }
}
