//! 系统能力（通知 / 更新）的 GPUI 侧胶水层。
//!
//! 这里把 `melody-core` 里同步、阻塞的服务包成「后台线程执行 + 前台回推状态」的
//! GPUI Entity，满足 Wave 4 的硬性约束：**绝不在渲染线程同步等待网络或系统调用**。
//!
//! - [`UpdateController`]：自动更新状态机的 UI 侧驱动（检查 / 下载进度 / 重启）；
//! - [`NotificationController`]：系统通知发送与降级（裸二进制 → 应用内 Toast），
//!   同时保留最近 100 条投递历史（通知历史页的数据源）；
//! - [`AppServices`]：进程级 `Global`，托盘菜单与各设置页共享同一份实例。

use std::{
    cell::{Cell, RefCell},
    sync::{
        mpsc::{self, TryRecvError},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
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

/// 后台任务结果轮询间隔（不阻塞渲染线程，只是轻量定时器）。
const POLL_INTERVAL: Duration = Duration::from_millis(30);

/// 通知历史最多保留的条数（最新在前，超出后裁掉最旧的一条）。
pub const NOTIFICATION_HISTORY_LIMIT: usize = 100;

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

/// 一条通知投递历史。
///
/// 只存在于内存：这里记录的是「本次运行期间真正尝试过的投递」，包含原始请求
/// 文案、投递渠道、时间与失败详情，供通知历史页回看。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationRecord {
    /// 单调递增的内部 id（单条已读 / 选中态用）。
    pub id: u64,
    /// 原始请求标题。
    pub title: String,
    /// 原始请求正文。
    pub body: String,
    /// 本地时分秒标签（`HH:MM:SS`）。
    pub timestamp_label: String,
    /// 完整投递结果（渠道 / 权限 / Bundle / 失败详情）。
    pub outcome: NotificationOutcome,
    /// 是否已读。
    pub read: bool,
}

impl NotificationRecord {
    /// 渠道标签（`系统通知` / `应用内降级` / `已跳过`）。
    pub fn channel_label(&self) -> &'static str {
        match self.outcome.delivery {
            NotificationDelivery::System => "系统通知",
            NotificationDelivery::InApp(_) => "应用内降级",
            NotificationDelivery::Skipped(_) => "已跳过",
        }
    }

    /// 是否通过系统通知中心投递。
    pub fn is_system(&self) -> bool {
        self.outcome.delivery.is_system()
    }

    /// 是否降级为应用内提示。
    pub fn is_in_app(&self) -> bool {
        matches!(self.outcome.delivery, NotificationDelivery::InApp(_))
    }

    /// 失败详情（无失败时为 `None`）。
    pub fn detail(&self) -> Option<&str> {
        self.outcome.detail.as_deref()
    }
}

/// 通知历史的胶囊筛选。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NotificationFilter {
    /// 全部记录。
    #[default]
    All,
    /// 仅未读。
    Unread,
    /// 仅系统通知。
    System,
    /// 仅应用内降级。
    InApp,
}

impl NotificationFilter {
    /// 全部筛选项（胶囊顺序即这个顺序）。
    pub const ALL: [Self; 4] = [Self::All, Self::Unread, Self::System, Self::InApp];

    /// 中文标题。
    pub fn title(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Unread => "未读",
            Self::System => "系统通知",
            Self::InApp => "应用内降级",
        }
    }

    /// 稳定 id 片段。
    pub fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Unread => "unread",
            Self::System => "system",
            Self::InApp => "in-app",
        }
    }

    /// 单条记录是否命中该筛选。
    pub fn matches(self, record: &NotificationRecord) -> bool {
        match self {
            Self::All => true,
            Self::Unread => !record.read,
            Self::System => record.is_system(),
            Self::InApp => record.is_in_app(),
        }
    }
}

/// 按筛选条件过滤历史记录（纯函数，单测直接覆盖）。
pub fn filter_notification_records(
    records: &[NotificationRecord],
    filter: NotificationFilter,
) -> Vec<&NotificationRecord> {
    records
        .iter()
        .filter(|record| filter.matches(record))
        .collect()
}

/// 通知历史的内存存储（最新在前，固定上限）。
///
/// 抽成独立状态机而不是直接写在 [`NotificationController`] 里：所有上限裁剪、
/// 未读计数与已读标记都能脱离 GPUI `Context` 单测。
#[derive(Debug, Default)]
struct NotificationHistory {
    records: Vec<NotificationRecord>,
    next_id: u64,
}

impl NotificationHistory {
    fn push(
        &mut self,
        request: &NotificationRequest,
        outcome: &NotificationOutcome,
        timestamp_label: String,
    ) {
        self.next_id = self.next_id.wrapping_add(1);
        self.records.insert(
            0,
            NotificationRecord {
                id: self.next_id,
                title: request.title.clone(),
                body: request.body.clone(),
                timestamp_label,
                outcome: outcome.clone(),
                read: false,
            },
        );
        self.records.truncate(NOTIFICATION_HISTORY_LIMIT);
    }

    fn records(&self) -> &[NotificationRecord] {
        &self.records
    }

    fn unread_count(&self) -> usize {
        self.records.iter().filter(|record| !record.read).count()
    }

    fn mark_read(&mut self, id: u64) -> bool {
        let Some(record) = self.records.iter_mut().find(|record| record.id == id) else {
            return false;
        };
        if record.read {
            return false;
        }
        record.read = true;
        true
    }

    fn mark_all_read(&mut self) -> bool {
        let mut changed = false;
        for record in self.records.iter_mut().filter(|record| !record.read) {
            record.read = true;
            changed = true;
        }
        changed
    }

    fn clear(&mut self) -> bool {
        if self.records.is_empty() {
            return false;
        }
        self.records.clear();
        true
    }
}

/// 系统通知控制器（UI 侧）。
pub struct NotificationController {
    service: Arc<NotificationService>,
    last: Option<NotificationOutcome>,
    sending: bool,
    task: Option<Task<()>>,
    history: NotificationHistory,
    /// 正在后台投递的那条请求：`finish` 时用它补全历史记录。
    pending_request: Option<NotificationRequest>,
}

impl Default for NotificationController {
    fn default() -> Self {
        Self::new()
    }
}

impl NotificationController {
    /// 使用当前平台后端构造控制器。
    pub fn new() -> Self {
        // 预热本地时区偏移探测：第一次投递时就不用再拉起子进程。
        let _ = local_utc_offset_seconds();
        Self {
            service: Arc::new(NotificationService::new()),
            last: None,
            sending: false,
            task: None,
            history: NotificationHistory::default(),
            pending_request: None,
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

    /// 通知历史（最新在前，最多 [`NOTIFICATION_HISTORY_LIMIT`] 条）。
    pub fn history(&self) -> &[NotificationRecord] {
        self.history.records()
    }

    /// 未读条数。
    pub fn unread_count(&self) -> usize {
        self.history.unread_count()
    }

    /// 把单条标为已读（记录不存在时静默忽略）。
    pub fn mark_read(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.history.mark_read(id) {
            cx.notify();
        }
    }

    /// 全部标为已读。
    pub fn mark_all_read(&mut self, cx: &mut Context<Self>) {
        if self.history.mark_all_read() {
            cx.notify();
        }
    }

    /// 清空历史记录。
    pub fn clear_history(&mut self, cx: &mut Context<Self>) {
        if self.history.clear() {
            cx.notify();
        }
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
        if self.sending {
            return;
        }
        self.sending = true;
        // 历史记录要用原始请求文案：后台只回传 `NotificationOutcome`。
        self.pending_request = Some(request.clone());
        cx.notify();

        let service = self.service.clone();
        let (sender, receiver) = mpsc::channel::<NotificationOutcome>();
        cx.background_executor()
            .spawn(async move {
                if request_permission {
                    let permission = service.request_permission();
                    tracing::debug!(?permission, "系统通知权限状态");
                }
                let outcome = service.send(&settings, &request);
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

        if let Some(request) = self.pending_request.take() {
            let label = timestamp_label(SystemTime::now());
            self.history.push(&request, &outcome, label);
        }

        self.last = Some(outcome);
        cx.notify();
    }
}

/// 本地时区偏移（秒）；进程内只探测一次，失败退化为 UTC。
///
/// 本工程约束「零新增外部依赖」，因此不走任何时间库：`date +%z` 是唯一
/// 无需 unsafe 与第三方 crate 的本地偏移来源。探测在控制器构造时预热，
/// 投递完成时只做一次查表。
fn local_utc_offset_seconds() -> i64 {
    static OFFSET: OnceLock<i64> = OnceLock::new();
    *OFFSET.get_or_init(|| {
        let output = std::process::Command::new("date").arg("+%z").output();
        match output {
            Ok(output) if output.status.success() => {
                parse_utc_offset(&String::from_utf8_lossy(&output.stdout))
            }
            _ => 0,
        }
    })
}

/// 解析 `date +%z` 的输出（`+0800` / `-0700`）；非法输入返回 0（UTC）。
fn parse_utc_offset(text: &str) -> i64 {
    let bytes = text.trim().as_bytes();
    if bytes.len() < 5 {
        return 0;
    }
    let sign = match bytes[0] {
        b'+' => 1,
        b'-' => -1,
        _ => return 0,
    };
    let digits = &bytes[1..5];
    if !digits.iter().all(u8::is_ascii_digit) {
        return 0;
    }
    let hours = i64::from(digits[0] - b'0') * 10 + i64::from(digits[1] - b'0');
    let minutes = i64::from(digits[2] - b'0') * 10 + i64::from(digits[3] - b'0');
    sign * (hours * 3600 + minutes * 60)
}

/// 把「Unix 秒 + 本地偏移」格式化为 `HH:MM:SS`（跨日按 24 小时回绕）。
fn format_clock(seconds_since_epoch: i64, offset_seconds: i64) -> String {
    let local = seconds_since_epoch
        .saturating_add(offset_seconds)
        .rem_euclid(86_400);
    format!(
        "{:02}:{:02}:{:02}",
        local / 3600,
        (local % 3600) / 60,
        local % 60
    )
}

/// 一条历史记录的时间标签。
fn timestamp_label(now: SystemTime) -> String {
    let seconds = match now.duration_since(UNIX_EPOCH) {
        Ok(elapsed) => i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX),
        Err(_) => 0,
    };
    format_clock(seconds, local_utc_offset_seconds())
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

// 说明：逐项导入，避免 `use super::*` 把 gpui 的 `test` 属性宏带进来，
// 遮蔽标准库的 `#[test]`。
#[cfg(test)]
mod tests {
    use super::{
        filter_notification_records, format_clock, parse_utc_offset, NotificationFilter,
        NotificationHistory, NotificationRecord, NOTIFICATION_HISTORY_LIMIT,
    };
    use melody_core::{
        BundleStatus, FallbackReason, NotificationDelivery, NotificationOutcome,
        NotificationPermission, NotificationRequest,
    };

    const TEST_BUNDLE: BundleStatus = BundleStatus {
        platform: "test",
        requires_bundle: false,
        bundle_ready: true,
        bundle_path: None,
        hint: "测试后端",
    };

    fn outcome(delivery: NotificationDelivery, detail: Option<&str>) -> NotificationOutcome {
        NotificationOutcome {
            delivery,
            bundle: TEST_BUNDLE,
            permission: NotificationPermission::Granted,
            detail: detail.map(str::to_string),
        }
    }

    fn request(index: usize) -> NotificationRequest {
        NotificationRequest::new(format!("标题 {index}"), format!("正文 {index}"))
    }

    /// 按投递渠道构造一条历史记录（不经过 GPUI）。
    fn push(
        history: &mut NotificationHistory,
        index: usize,
        delivery: NotificationDelivery,
    ) -> u64 {
        history.push(
            &request(index),
            &outcome(delivery, None),
            format!("12:00:{:02}", index % 60),
        );
        history
            .records()
            .first()
            .map(|record| record.id)
            .unwrap_or_default()
    }

    #[test]
    fn history_keeps_newest_first_and_trims_beyond_the_limit() {
        let mut history = NotificationHistory::default();
        let total = NOTIFICATION_HISTORY_LIMIT + 12;
        let mut last_id = 0;
        for index in 0..total {
            last_id = push(&mut history, index, NotificationDelivery::System);
        }

        assert_eq!(
            history.records().len(),
            NOTIFICATION_HISTORY_LIMIT,
            "历史记录必须截断到上限"
        );
        let Some(newest) = history.records().first() else {
            panic!("必须还有记录");
        };
        assert_eq!(
            newest.title,
            format!("标题 {}", total - 1),
            "最新一条必须排在最前"
        );
        assert_eq!(newest.id, last_id, "id 必须单调递增");
        let Some(oldest) = history.records().last() else {
            panic!("必须还有记录");
        };
        assert_eq!(
            oldest.title,
            format!("标题 {}", total - NOTIFICATION_HISTORY_LIMIT),
            "裁掉的必须是最旧的记录"
        );
    }

    #[test]
    fn unread_count_tracks_single_and_bulk_read() {
        let mut history = NotificationHistory::default();
        let first = push(&mut history, 0, NotificationDelivery::System);
        let second = push(
            &mut history,
            1,
            NotificationDelivery::InApp(FallbackReason::NotBundled),
        );
        push(&mut history, 2, NotificationDelivery::System);

        assert_eq!(history.unread_count(), 3);

        assert!(history.mark_read(first), "首次标记必须真的改变状态");
        assert!(!history.mark_read(first), "重复标记不应重复触发重绘");
        assert_eq!(history.unread_count(), 2);

        assert!(history.mark_all_read());
        assert_eq!(history.unread_count(), 0);
        assert!(!history.mark_all_read(), "全部已读后再标记不应产生变化");
        assert!(!history.mark_read(9999), "未知 id 必须安全忽略");

        assert_eq!(second, first + 1, "id 必须连续递增");
        assert!(history.records()[1].read);
        assert!(history.records()[2].read);
    }

    #[test]
    fn clear_history_empties_the_buffer_and_reports_changes() {
        let mut history = NotificationHistory::default();
        push(&mut history, 0, NotificationDelivery::System);
        assert!(history.unread_count() > 0);

        assert!(history.clear());
        assert!(history.records().is_empty());
        assert_eq!(history.unread_count(), 0);
        assert!(!history.clear(), "空列表再清空不应产生变化");
    }

    #[test]
    fn filters_split_records_by_read_state_and_channel() {
        let mut history = NotificationHistory::default();
        let system_read = push(&mut history, 0, NotificationDelivery::System);
        push(
            &mut history,
            1,
            NotificationDelivery::InApp(FallbackReason::NotBundled),
        );
        push(
            &mut history,
            2,
            NotificationDelivery::InApp(FallbackReason::PermissionDenied),
        );
        push(
            &mut history,
            3,
            NotificationDelivery::Skipped(FallbackReason::Disabled),
        );
        assert!(history.mark_read(system_read));

        let records: Vec<NotificationRecord> = history.records().to_vec();
        let count = |filter| filter_notification_records(&records, filter).len();

        assert_eq!(count(NotificationFilter::All), 4, "全部筛选不过滤任何记录");
        assert_eq!(count(NotificationFilter::Unread), 3, "只有 1 条已读");
        assert_eq!(
            count(NotificationFilter::System),
            1,
            "只有 1 条走了系统通知"
        );
        assert_eq!(count(NotificationFilter::InApp), 2, "2 条降级为应用内提示");
        // 筛选结果保持「最新在前」的原顺序。
        assert!(
            filter_notification_records(&records, NotificationFilter::System)[0].read,
            "筛选结果必须沿用原始顺序（同一条已读系统通知）"
        );

        // 渠道标签与失败详情都能从记录直接取到。
        let detail = NotificationRecord {
            outcome: outcome(
                NotificationDelivery::InApp(FallbackReason::DeliveryFailed),
                Some("超时"),
            ),
            ..records[0].clone()
        };
        assert_eq!(detail.channel_label(), "应用内降级");
        assert_eq!(detail.detail(), Some("超时"));
        assert!(detail.is_in_app() && !detail.is_system());
    }

    #[test]
    fn clock_labels_use_the_local_offset_and_wrap_around_midnight() {
        assert_eq!(format_clock(0, 0), "00:00:00");
        assert_eq!(format_clock(3_661, 0), "01:01:01");
        // 东八区：UTC 00:00:00 即本地 08:00:00。
        assert_eq!(format_clock(0, 8 * 3600), "08:00:00");
        // 西五区：UTC 02:00:00 落到前一天 21:00:00，必须回绕而不是负数。
        assert_eq!(format_clock(7_200, -5 * 3600), "21:00:00");
        // 跨日：本地多出来的一整天必须折回 24 小时内。
        assert_eq!(format_clock(86_400 * 3 + 5, 0), "00:00:05");
    }

    #[test]
    fn utc_offset_parser_accepts_the_date_output_and_rejects_garbage() {
        assert_eq!(parse_utc_offset("+0800\n"), 8 * 3600);
        assert_eq!(parse_utc_offset("-0530"), -(5 * 3600 + 30 * 60));
        assert_eq!(parse_utc_offset("+0000"), 0);
        assert_eq!(parse_utc_offset(""), 0);
        assert_eq!(parse_utc_offset("UTC"), 0);
        assert_eq!(parse_utc_offset("+08"), 0);
        assert_eq!(parse_utc_offset("+ab00"), 0);
        assert_eq!(parse_utc_offset("08:00"), 0);
    }
}
