//! 统一动效底座：时长阶梯、缓动曲线、可打断状态机、双向显隐与方向性入场原语。
//!
//! 设计规范见 `docs/08-MOTION-SYSTEM-SPEC.md`（含 Kettu 动效对照表）。这里的原则与
//! [`crate::theme_bridge`] 管理颜色完全一致：所有时长、缓动与可打断插值
//! 只在这一处定义，业务视图**禁止**散落硬编码时长和临时补间逻辑。
//!
//! 三条硬约束：
//!
//! 1. **零额外依赖**：只用 `gpui` 原生 [`AnimationExt`] 与
//!    `gpui_component::animation` 的缓动函数，不引入第三方动画 crate；
//! 2. **有限时长**：所有动画播完即停止调度重绘，绝不出现 `.repeat()`，
//!    空闲 CPU 必须维持 `0.0%`（见 `docs/07-RELEASE-PROFILE-ACCEPTANCE.md`）；
//! 3. **可一键关闭**：`AppearanceSettings::reduce_motion == true` 时全部原语
//!    直接返回未包装的元素，切换瞬时完成。
//!
//! 普通重绘不会重播入场动画：动画的 [`ElementId`] 必须由
//! [`transition_id`] 用「目标键 + 切换代次」拼出来，代次只在真正切换目标时
//! 自增，页面内的搜索输入、勾选、失焦重绘都不会改变它。

// 动效原语库供后续视图接入；在接线完成前允许尚未被业务视图引用的原语，
// 避免 `cargo clippy -- -D warnings` 的 dead_code 误报。
#![allow(dead_code)]

use std::time::{Duration, Instant};

use gpui_kit::component::animation::{cubic_bezier, ease_out_cubic};
use gpui_kit::*;

/// 全局动效查询入口（唯一真源）：直接读取 GPUI 原生的 `cx.reduce_motion()`。
///
/// 由 [`sync_reduce_motion`] 统一将「应用内开关 ∥ 系统辅助功能减弱动态效果」写入
/// GPUI 原生状态，因此 `gpui-component` 内置组件与本应用所有叶子控件自动共享同一份
/// 权威状态，不再需要逐层透传 `motion_enabled: bool`。
pub fn is_reduced_motion(cx: &App) -> bool {
    cx.reduce_motion()
}

/// 全局「是否播放动效」查询入口（`!cx.reduce_motion()`）。
pub fn motion_enabled(cx: &App) -> bool {
    !is_reduced_motion(cx)
}

/// 将「应用内开关」与「系统辅助功能状态」合并同步到 GPUI 原生 `cx.reduce_motion()`。
///
/// 仅在最终状态发生变化时写入并触发窗口重绘，避免无意义的重复刷新。
pub fn sync_reduce_motion(cx: &mut App, user_reduce_motion: bool, system_reduce_motion: bool) {
    let reduced = user_reduce_motion || system_reduce_motion;
    if cx.reduce_motion() != reduced {
        cx.set_reduce_motion(reduced);
        cx.refresh_windows();
    }
}

/// 只读探测操作系统「减弱动态效果」辅助功能状态（零 `unsafe`，供后台线程调用）。
///
/// macOS 通过 `defaults read com.apple.universalaccess reduceMotion` 读取系统偏好
/// （`1` 为开启；键不存在或读取失败视为 `false`）。
pub fn read_system_reduce_motion() -> bool {
    #[cfg(target_os = "macos")]
    {
        let Ok(output) = std::process::Command::new("/usr/bin/defaults")
            .args(["read", "com.apple.universalaccess", "reduceMotion"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
        else {
            return false;
        };
        if !output.status.success() {
            return false;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        parse_macos_reduce_motion(&text)
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// 解析 macOS `defaults read com.apple.universalaccess reduceMotion` 输出。
#[cfg(any(target_os = "macos", test))]
pub fn parse_macos_reduce_motion(raw: &str) -> bool {
    matches!(raw.trim(), "1" | "true" | "YES" | "yes")
}

/// 控件微反馈时长（激活指示、反馈横幅、空状态浮现、轻量淡入）。
pub const DURATION_MICRO: Duration = Duration::from_millis(100);
/// Kettu `--duration-xs` = 120ms（行尾工具、菜单项淡出、按钮微反馈）。
pub const DURATION_XS: Duration = Duration::from_millis(120);
/// Kettu `--duration-fast` = 150ms（悬停底色、轻淡出）。
pub const DURATION_FAST: Duration = Duration::from_millis(150);
/// 内容区切换时长（主路由、设置子页、侧栏模式、列表 ↔ 网格）。
pub const DURATION_STANDARD: Duration = Duration::from_millis(160);
/// Kettu `--duration-base` = 180ms（共享滑行填充、队列卡片、拾取卡折叠）。
pub const DURATION_BASE: Duration = Duration::from_millis(180);
/// Kettu `--duration-frame-rise` = 200ms（侧栏 peek、底栏上浮、分段滑块）。
pub const DURATION_FRAME_RISE: Duration = Duration::from_millis(200);
/// 空间结构变化时长（侧边栏展开/收起、折叠态顶栏衔接）。
pub const DURATION_SPATIAL: Duration = Duration::from_millis(210);
/// 淡入上浮时长（Kettu `--duration-slow` = 220ms，设置正文与列表行入场）。
pub const DURATION_RISE: Duration = Duration::from_millis(220);
/// Kettu `--duration-lg` = 260ms（下拉菜单形态过渡）。
pub const DURATION_LG: Duration = Duration::from_millis(260);
/// Kettu `--duration-present-step` / `--duration-open` = 280–320ms（滑块与分组折叠）。
pub const DURATION_THUMB: Duration = Duration::from_millis(280);
pub const DURATION_OPEN: Duration = Duration::from_millis(320);
/// 共享悬停填充 / 面板滑入时长（Kettu `--duration-base` = 180ms）。
pub const DURATION_GLIDE: Duration = DURATION_BASE;
/// 选中态图标弹入时长（Kettu `--duration-morph` = 300ms）。
pub const DURATION_POP: Duration = Duration::from_millis(300);
/// 按下即时反馈时长（Kettu `--duration-instant` 60ms / `--duration-xs` 120ms 的折中）。
pub const DURATION_PRESS: Duration = Duration::from_millis(100);
/// Kettu `kettu-composer-attention` 焦点环脉冲时长（650ms，有限一轮）。
pub const DURATION_PULSE_ATTENTION: Duration = Duration::from_millis(650);
/// Kettu `kettu-reveal-pulse` 定位脉冲时长（950ms，有限一轮）。
pub const DURATION_PULSE_REVEAL: Duration = Duration::from_millis(950);

/// 入场动画的轻量垂直位移（起点的下沉量，单位 px）。
///
/// 只动 `opacity` 与几像素的位移，避免大面积 Taffy 重排。
pub const ENTER_OFFSET: f32 = 6.0;

/// 显隐状态机「已经收起到位」的最小进度阈值。
///
/// 渐出到 `<= 0.001` 视为完全不可见，可以卸载节点；再小的残值继续渲染只会
/// 白白占用布局与重绘预算。
pub const PRESENCE_EPSILON: f32 = 0.001;

/// 显隐收起 / 展开的轻量位移（px）。
///
/// 面板出现时从下方 6px 处上浮归位，收起时反向；和 [`ENTER_OFFSET`] 保持
/// 同一节奏，避免「淡入上浮、淡出直接消失」的手感割裂。
pub const PRESENCE_OFFSET: f32 = 6.0;

/// 方向性页面切换的水平位移（px）。
///
/// 只作用于 `opacity` 与视觉偏移，不参与布局；12px 足以让「钻取 / 返回」
/// 有方向感，又不会让文字在动画期间明显横向晃动。
pub const DIRECTION_OFFSET: f32 = 12.0;

/// Kettu `.ui-as-rise` / `.kettu-settings__body` 的垂直上浮位移（px）。
pub const RISE_OFFSET: f32 = 8.0;

/// Kettu `.kettu-peek-in` 侧栏浮层的左侧滑入位移（px）。
pub const PEEK_OFFSET: f32 = 8.0;

/// Kettu `.kp-glide-overlay-in` 覆盖面板的右侧推入位移（px）。
pub const OVERLAY_OFFSET: f32 = 16.0;

/// Kettu `:active { scale: 0.9 }` 的按压缩放比例。
pub const PRESS_SCALE: f32 = 0.9;

/// Kettu `kettu-picker-pop` 的起始缩放比例。
pub const POP_SCALE_FROM: f32 = 0.88;

/// Kettu `kettu-picker-pop` 的过冲峰值比例。
pub const POP_SCALE_OVERSHOOT: f32 = 1.04;

/// Kettu `kettu-picker-pop` 过冲峰值出现的进度（60%）。
pub const POP_OVERSHOOT_AT: f32 = 0.6;

/// 错峰入场的步长：第 `index` 项比前一项晚这么多入场。
///
/// Kettu 的 `.ui-as-rise` 用 35ms、`--stagger-frame-rise` 用 12ms；
/// 这里取 18ms，配合前 8 项上限把总时长压在 260ms 以内。
pub const STAGGER_STEP: Duration = Duration::from_millis(18);

/// 施加错峰的最大条目数（第 9 项起直接就位，不做动画）。
///
/// 与 [`STAGGER_STEP`] 一起决定总视觉完成时间：`(8 - 1) * 18ms + 100ms = 226ms`，
/// 落在规范的 260ms 以内，轻快不拖沓。
pub const STAGGER_LIMIT: usize = 8;

/// 统一缓动曲线：快出慢收，适合所有入场与空间过渡。
pub fn ease_out(delta: f32) -> f32 {
    ease_out_cubic(delta)
}

/// Kettu `--ease-standard`（`cubic-bezier(0.2, 0.8, 0.2, 1)`），通用过渡。
pub fn ease_standard(delta: f32) -> f32 {
    cubic_bezier(0.2, 0.8, 0.2, 1.0)(delta)
}

/// Kettu `--ease-out-quart`（`cubic-bezier(0.165, 0.84, 0.44, 1)`）。
pub fn ease_out_quart(delta: f32) -> f32 {
    cubic_bezier(0.165, 0.84, 0.44, 1.0)(delta)
}

/// Kettu `--ease-out-quint`（`cubic-bezier(0.22, 1, 0.36, 1)`），用于淡入上浮。
pub fn ease_out_quint(delta: f32) -> f32 {
    cubic_bezier(0.22, 1.0, 0.36, 1.0)(delta)
}

/// Kettu `--ease-out-expo`（`cubic-bezier(0.16, 1, 0.3, 1)`），用于共享填充滑动。
pub fn ease_out_expo(delta: f32) -> f32 {
    cubic_bezier(0.16, 1.0, 0.3, 1.0)(delta)
}

/// Kettu `--ease-fold`（`cubic-bezier(0.32, 0.72, 0, 1)`），用于折叠列表收放。
pub fn ease_fold(delta: f32) -> f32 {
    cubic_bezier(0.32, 0.72, 0.0, 1.0)(delta)
}

/// Kettu `--ui-segc-ease`（`cubic-bezier(0.25, 0.9, 0.3, 1)`），分段控件滑块。
pub fn ease_segment(delta: f32) -> f32 {
    cubic_bezier(0.25, 0.9, 0.3, 1.0)(delta)
}

/// Kettu `--kettu-picker-glide`（`cubic-bezier(0.25, 1, 0.3, 1)`），菜单填充与选中轨。
pub fn ease_picker_glide(delta: f32) -> f32 {
    cubic_bezier(0.25, 1.0, 0.3, 1.0)(delta)
}

/// CSS `ease` 关键字（`cubic-bezier(0.25, 0.1, 0.25, 1)`）：折叠区内容透明度的
/// `transition: opacity 180ms ease`（Kettu `affect/sidebar.css`）。
pub fn ease_css(delta: f32) -> f32 {
    cubic_bezier(0.25, 0.1, 0.25, 1.0)(delta)
}

/// 第 `index` 项的错峰延迟；超出前 [`STAGGER_LIMIT`] 项时返回 `None`（直接就位）。
pub fn stagger_delay(index: usize) -> Option<Duration> {
    (index < STAGGER_LIMIT).then(|| STAGGER_STEP.saturating_mul(index as u32))
}

/// 入场透明度：`0.0 → 1.0`（入参是已经缓动过的进度）。
pub fn enter_opacity(delta: f32) -> f32 {
    delta.clamp(0.0, 1.0)
}

/// 入场垂直位移：`ENTER_OFFSET → 0`（入参是已经缓动过的进度）。
pub fn enter_offset(delta: f32) -> Pixels {
    px(ENTER_OFFSET * (1.0 - delta.clamp(0.0, 1.0)))
}

/// 由「目标键 + 切换代次」拼出稳定的动画 [`ElementId`]。
///
/// 代次只在真正切换目标（换路由、换设置子页、切换侧栏模式）时自增，
/// 因此同一页面内的普通重绘（输入搜索词、勾选、窗口失焦）拿到的是同一个
/// id，动画不会重播；而一旦换了目标，新 id 会让入场重新起跑。
pub fn transition_id(prefix: &str, key: &str, generation: u64) -> ElementId {
    ElementId::Name(SharedString::from(format!("{prefix}:{key}:{generation}")))
}

/// 可打断的纯函数插值状态机（不依赖 `Window` / `App`，可直接单测）。
///
/// 时间驱动的 `0 → 1` 动画在被打断时会从 0 重新起跑，视觉上先跳回去再走。
/// 这里记录的是「值」而不是进度：每次 [`Self::retarget`] 都先按当前时刻采样
/// 出真实值作为新的起点，因此连按 `Cmd+B` 能从当前进度无缝反向折返。
///
/// 只负责算值，不负责请求重绘；调用方每帧用 [`Self::is_running`] 判断是否
/// 还需要下一帧，播放结束即返回 `false`，保证零残留 CPU。
#[derive(Debug, Clone, PartialEq)]
pub struct InterruptibleTransition {
    from: f32,
    to: f32,
    started_at: Option<Instant>,
    duration: Duration,
}

impl InterruptibleTransition {
    /// 以静止态创建：初始值即目标值。
    pub fn new(initial: f32, duration: Duration) -> Self {
        Self {
            from: initial,
            to: initial,
            started_at: None,
            duration,
        }
    }

    /// 立即落位（初始化或 `reduce_motion == true` 时使用），不产生动画。
    pub fn set_immediate(&mut self, value: f32) {
        self.from = value;
        self.to = value;
        self.started_at = None;
    }

    /// 切换到新目标。
    ///
    /// - 目标未变：完全忽略（每帧重复调用也不会重播）；
    /// - `reduce_motion == true`：瞬间到位；
    /// - 正在途中：以当前采样值作为新起点重新起跑，实现无缝反向；
    /// - 已静止：从当前值正常起跑。
    pub fn retarget(&mut self, next_target: f32, now: Instant, reduce_motion: bool) {
        if self.to == next_target {
            return;
        }
        if reduce_motion || self.duration.is_zero() {
            self.set_immediate(next_target);
            return;
        }
        self.from = self.value_at(now);
        self.to = next_target;
        self.started_at = Some(now);
    }

    /// 按 `ease_out_cubic` 采样当前值；超过时长自动收敛到目标值。
    pub fn value_at(&self, now: Instant) -> f32 {
        self.value_at_eased(now, ease_out)
    }

    /// 按自定义缓动曲线采样当前值；超过时长自动收敛到目标值。
    pub fn value_at_eased(&self, now: Instant, ease: impl Fn(f32) -> f32) -> f32 {
        let Some(started_at) = self.started_at else {
            return self.to;
        };
        if self.duration.is_zero() {
            return self.to;
        }
        let elapsed = now.saturating_duration_since(started_at);
        if elapsed >= self.duration() {
            return self.to;
        }
        let progress = elapsed.as_secs_f32() / self.duration().as_secs_f32();
        self.from + (self.to - self.from) * ease(progress)
    }

    /// 是否仍需请求下一帧重绘；超时即返回 `false`（零残留调度）。
    pub fn is_running(&self, now: Instant) -> bool {
        let Some(started_at) = self.started_at else {
            return false;
        };
        if self.duration().is_zero() {
            return false;
        }
        now.saturating_duration_since(started_at) < self.duration()
    }

    /// 当前目标值。
    pub fn target(&self) -> f32 {
        self.to
    }

    /// 起始值（供测试断言「折返起点 = 打断瞬间的采样值」）。
    #[cfg(test)]
    pub fn origin(&self) -> f32 {
        self.from
    }

    /// 动画时长。
    pub fn duration(&self) -> Duration {
        self.duration
    }
}

/// 双向显隐状态机：`0.0`（完全收起）`↔ 1.0`（完全展开）。
///
/// [`InterruptibleTransition`] 只回答「当前值是多少」；本类型额外记住
/// 「面板是否应该打开」，从而补齐三件显隐场景必须有、普通入场包装却做不到
/// 的事：
///
/// 1. **渐出**：关闭时进度从 `1 → 0`，而不是瞬间消失；
/// 2. **延迟卸载**：渐出播完（进度 `<=` [`PRESENCE_EPSILON`]）之前
///    [`Self::is_mounted`] 保持 `true`，节点继续渲染；
/// 3. **中途折返**：关闭途中再次打开，从当前采样值无缝反向，不闪跳。
///
/// 典型用法（视图持有 `source_presence: PresenceTransition`）：
///
/// ```ignore
/// self.source_presence.set_open(self.source_expanded, now, !motion_enabled);
/// if self.source_presence.is_running(now) {
///     window.request_animation_frame();
/// }
/// if self.source_presence.is_mounted(now) {
///     let progress = self.source_presence.progress(now);
///     panel
///         .opacity(presence_opacity(progress))
///         .pt(presence_offset(progress))
/// }
/// ```
///
/// `reduce_motion == true` 时显隐瞬时完成，不留下任何待调度帧；播完后
/// [`Self::is_running`] 返回 `false`，空闲 CPU 回到 `0.0%`。
#[derive(Debug, Clone, PartialEq)]
pub struct PresenceTransition {
    transition: InterruptibleTransition,
    open: bool,
}

impl PresenceTransition {
    /// 以静止态创建：`initially_open` 决定初始进度是 `1.0` 还是 `0.0`。
    pub fn new(initially_open: bool, duration: Duration) -> Self {
        let value = if initially_open { 1.0 } else { 0.0 };
        Self {
            transition: InterruptibleTransition::new(value, duration),
            open: initially_open,
        }
    }

    /// 设置目标显隐状态；每帧重复调用是安全的（目标没变时内部直接返回）。
    ///
    /// - 打开：进度 `0 → 1`；
    /// - 关闭：进度 `1 → 0`，渐出播完前 [`Self::is_mounted`] 仍为 `true`；
    /// - 途中反向：以当前采样值为新起点无缝折返；
    /// - `reduce_motion == true`：瞬切到目标值并停止调度。
    pub fn set_open(&mut self, open: bool, now: Instant, reduce_motion: bool) {
        self.open = open;
        let target = if open { 1.0 } else { 0.0 };
        if reduce_motion {
            self.transition.set_immediate(target);
            return;
        }
        if self.transition.target() == target {
            return;
        }
        self.transition.retarget(target, now, false);
    }

    /// 是否需要保持挂载：打开中，或渐出尚未结束（进度 > [`PRESENCE_EPSILON`]）。
    ///
    /// 返回 `false` 时调用方应卸载节点；此时 [`Self::is_running`] 也必然为
    /// `false`，不会再有下一帧。
    pub fn is_mounted(&self, now: Instant) -> bool {
        self.open || self.transition.value_at(now) > PRESENCE_EPSILON
    }

    /// 是否仍需请求下一帧重绘；播完即返回 `false`（零残留调度）。
    pub fn is_running(&self, now: Instant) -> bool {
        self.transition.is_running(now)
    }

    /// 当前显隐进度（`0.0..=1.0`），用于驱动透明度与收起位移。
    pub fn progress(&self, now: Instant) -> f32 {
        self.transition.value_at(now).clamp(0.0, 1.0)
    }
}

/// 显隐透明度：进度即透明度，越界输入夹紧。
///
/// 与 [`presence_offset`] 成对使用，保证渐入与渐出走同一条曲线。
pub fn presence_opacity(progress: f32) -> f32 {
    progress.clamp(0.0, 1.0)
}

/// 显隐收起位移：展开时 `PRESENCE_OFFSET → 0`，收起时反向，越界输入夹紧。
pub fn presence_offset(progress: f32) -> Pixels {
    px(PRESENCE_OFFSET * (1.0 - progress.clamp(0.0, 1.0)))
}

/// 标准入场包装：`opacity: 0 → 1` 叠加 6px 下沉归位。
///
/// 用于占满父容器的主内容（主路由卡片、侧栏模式切换）。`enabled == false`
/// 时零开销直接返回原元素。
pub fn animated_enter(
    id: impl Into<ElementId>,
    enabled: bool,
    content: impl IntoElement + 'static,
) -> AnyElement {
    enter_wrapper(div().size_full(), id, enabled, content)
}

/// 自然高度的标准入场包装：语义同 [`animated_enter`]，只是不强制 `size_full`。
///
/// 用于滚动容器里的内容（设置子页），否则 `height: 100%` 会把长页面的
/// 高度锁死在可视区，滚动条直接失效。
pub fn animated_enter_flow(
    id: impl Into<ElementId>,
    enabled: bool,
    content: impl IntoElement + 'static,
) -> AnyElement {
    enter_wrapper(div().w_full(), id, enabled, content)
}

/// 与 [`animated_enter_flow`] 相同，但包装层自身参与 flex 布局并撑满剩余高度。
///
/// `fill_viewport` 插件页面的高度链必须一路是 flex；普通 block 包装层会把
/// 子节点的 `flex_1` 截断，导致页面只按内容高度渲染。
pub fn animated_enter_flow_fill(
    id: impl Into<ElementId>,
    enabled: bool,
    content: impl IntoElement + 'static,
) -> AnyElement {
    enter_wrapper(
        div().w_full().flex().flex_col().flex_1().min_h_0(),
        id,
        enabled,
        content,
    )
}

/// 页面层级切换的方向（只影响入场起点，不影响布局）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionDirection {
    /// 同级切换：轻量上浮 6px + 淡入（标签页、分类、设置子页）。
    Up,
    /// 向下钻取：自右侧 12px 推入 + 淡入（列表 → 详情）。
    Forward,
    /// 返回上一级：自左侧 12px 回退 + 淡入（详情 → 列表）。
    Backward,
    /// 侧栏浮层 peek：自左侧 8px 滑入 + 淡入（Kettu `kettu-peek-in`）。
    Left,
    /// 覆盖面板：自右侧 16px 推入 + 淡入（Kettu `kp-glide-overlay-in`）。
    Right,
}

/// 方向性入场的水平起点（px）。
///
/// `Forward` 从 `+12px` 推入，`Backward` 从 `-12px` 回退，`Left` 从 `-8px` 滑入，
/// `Right` 从 `+16px` 推入，`Up` 不做水平位移（垂直方向复用 [`enter_offset`]）。
/// 纯函数，方便单测方向语义。
pub fn directional_offset(direction: MotionDirection, delta: f32) -> Pixels {
    let remaining = 1.0 - delta.clamp(0.0, 1.0);
    match direction {
        MotionDirection::Up => px(0.0),
        MotionDirection::Forward => px(DIRECTION_OFFSET * remaining),
        MotionDirection::Backward => px(-DIRECTION_OFFSET * remaining),
        MotionDirection::Left => px(-PEEK_OFFSET * remaining),
        MotionDirection::Right => px(OVERLAY_OFFSET * remaining),
    }
}

/// 方向性入场包装：自然流式高度，适用于滚动内容区。
///
/// 与 [`animated_enter_flow`] 一样只动 `opacity` 与轻量位移，但多了层级
/// 方向感：`Forward` 向右推入、`Backward` 向左回退。水平位移用
/// `relative + left` 实现，只改变绘制偏移、不触发布局重排。
///
/// `reduce_motion == true` 时零开销直接返回原元素。
pub fn animated_enter_directional(
    id: impl Into<ElementId>,
    direction: MotionDirection,
    enabled: bool,
    content: impl IntoElement + 'static,
) -> AnyElement {
    if !enabled {
        return content.into_any_element();
    }
    div()
        .w_full()
        .child(content)
        .with_animation(
            id,
            Animation::new(DURATION_STANDARD).with_easing(ease_out_cubic),
            move |this, delta| {
                let this = this.opacity(enter_opacity(delta));
                match direction {
                    MotionDirection::Up => this.pt(enter_offset(delta)),
                    MotionDirection::Forward
                    | MotionDirection::Backward
                    | MotionDirection::Left
                    | MotionDirection::Right => {
                        this.relative().left(directional_offset(direction, delta))
                    }
                }
            },
        )
        .into_any_element()
}

/// 轻量淡入原语：只动 `opacity`，零布局抖动。
///
/// 用于折叠态 38px 顶栏、反馈横幅、空状态这类「出现即完成」的元素。
/// 包装层**不施加任何尺寸约束**：需要满宽的内容自己写 `.w_full()`，
/// 需要贴合内容的反馈文案（设置行的右侧控件）就不会被撑成整行。
pub fn animated_fade(
    id: impl Into<ElementId>,
    enabled: bool,
    content: impl IntoElement + 'static,
) -> AnyElement {
    if !enabled {
        return content.into_any_element();
    }
    div()
        .child(content)
        .with_animation(
            id,
            Animation::new(DURATION_MICRO).with_easing(ease_out_cubic),
            |this, delta| this.opacity(enter_opacity(delta)),
        )
        .into_any_element()
}

/// 覆盖层淡入：曲线与时长同 [`animated_fade`]，但动画作用于**元素自身**。
///
/// [`animated_fade`] 多包一层零高度的 `div`，只适合放在正常流里的内容；
/// 命令面板的遮罩用 `absolute + inset 0` 铺满窗口，额外的包装盒会把百分百
/// 尺寸吃掉（变成零高）。这里把动画直接施加在
/// 调用方给的元素上，`absolute` / `size_full` 等布局属性全部原样生效。
pub fn animated_fade_overlay<E>(id: impl Into<ElementId>, enabled: bool, content: E) -> AnyElement
where
    E: IntoElement + Styled + 'static,
{
    if !enabled {
        return content.into_any_element();
    }
    content
        .with_animation(
            id,
            Animation::new(DURATION_MICRO).with_easing(ease_out_cubic),
            |this, delta| this.opacity(enter_opacity(delta)),
        )
        .into_any_element()
}

fn enter_wrapper(
    wrapper: Div,
    id: impl Into<ElementId>,
    enabled: bool,
    content: impl IntoElement + 'static,
) -> AnyElement {
    if !enabled {
        return content.into_any_element();
    }
    wrapper
        .child(content)
        .with_animation(
            id,
            Animation::new(DURATION_STANDARD).with_easing(ease_out_cubic),
            |this, delta| this.opacity(enter_opacity(delta)).pt(enter_offset(delta)),
        )
        .into_any_element()
}

// ── Kettu 动效家族原语 ──────────────────────────────────────────────────────
// 对照 /tmp/kettu-ref/src/renderer/src/styles/affect/ 与 features/sidebar/sidebar-glide.ts。
// 全部基于 with_animation / with_animations 的有限 oneshot 动画或纯函数状态机，
// 不使用 .repeat()，enable == false（reduce_motion）时直接返回原元素。

/// 淡入上浮的垂直位移：`distance → 0`，越界输入夹紧。
///
/// Kettu `.ui-as-rise` 走 8px、`kettu-settings-body-in` 走 4px；
/// 由调用方传入距离，统一走 [`ease_out_quint`] 与 `opacity: 0 → 1`。
pub fn fade_slide_offset(distance: f32, delta: f32) -> Pixels {
    px(distance * (1.0 - delta.clamp(0.0, 1.0)))
}

/// Kettu 风格淡入上浮：`DURATION_RISE` (220ms) + `ease_out_quint` + `distance` 上浮
/// （Kettu `.ui-as-rise` 为 [`RISE_OFFSET`] 8px，设置正文为 4px）。
///
/// 用 `relative + top` 只改绘制偏移，不改变布局；`enabled == false` 时零开销返回原元素。
pub fn animated_fade_slide(
    id: impl Into<ElementId>,
    enabled: bool,
    distance: f32,
    content: impl IntoElement + 'static,
) -> AnyElement {
    if !enabled {
        return content.into_any_element();
    }
    div()
        .child(content)
        .with_animation(
            id,
            Animation::new(DURATION_RISE).with_easing(ease_out_quint),
            move |this, delta| {
                this.relative()
                    .top(fade_slide_offset(distance, delta))
                    .opacity(enter_opacity(delta))
            },
        )
        .into_any_element()
}

/// 按压缩放采样：`pressed == true` 时 `1.0 → PRESS_SCALE`，否则反向回到 `1.0`。
pub fn press_scale(pressed: bool, delta: f32) -> f32 {
    let t = delta.clamp(0.0, 1.0);
    let eased = ease_out(t);
    if pressed {
        1.0 - (1.0 - PRESS_SCALE) * eased
    } else {
        PRESS_SCALE + (1.0 - PRESS_SCALE) * eased
    }
}

/// Kettu `kettu-picker-pop` 的过冲缩放：`0.88 → 1.04`（60% 处）`→ 1.0`。
///
/// 入参是线性进度（不预施缓动），两端与越界输入均夹紧，保证有限且不发散。
pub fn pop_scale(delta: f32) -> f32 {
    let t = delta.clamp(0.0, 1.0);
    if t <= POP_OVERSHOOT_AT {
        let rise = ease_out(t / POP_OVERSHOOT_AT);
        POP_SCALE_FROM + (POP_SCALE_OVERSHOOT - POP_SCALE_FROM) * rise
    } else {
        let settle = ease_out((t - POP_OVERSHOOT_AT) / (1.0 - POP_OVERSHOOT_AT));
        POP_SCALE_OVERSHOOT + (1.0 - POP_SCALE_OVERSHOOT) * settle
    }
}

/// 可打断的按压缩放状态机（快速连按从当前采样值无缝折返）。
///
/// 复用 [`InterruptibleTransition`] 的「插值当前值」语义：按下/松开的中间
/// 状态不会跳回 1.0 或 [`PRESS_SCALE`]，播完后 [`Self::is_running`] 返回
/// `false`，不产生残留重绘。
#[derive(Debug, Clone, PartialEq)]
pub struct ScaleTransition {
    transition: InterruptibleTransition,
}

impl ScaleTransition {
    /// 以静止态创建（通常为 `1.0`）。
    pub fn new(scale: f32) -> Self {
        Self {
            transition: InterruptibleTransition::new(scale, DURATION_PRESS),
        }
    }

    /// 设定按压目标；`reduce_motion == true` 时瞬间落位。
    pub fn set_pressed(&mut self, pressed: bool, now: Instant, reduce_motion: bool) {
        let target = if pressed { PRESS_SCALE } else { 1.0 };
        self.transition.retarget(target, now, reduce_motion);
    }

    /// 当前缩放值，用于驱动视图自己的尺寸或视觉比例。
    pub fn scale_at(&self, now: Instant) -> f32 {
        self.transition.value_at(now)
    }

    /// 是否仍需请求下一帧重绘。
    pub fn is_running(&self, now: Instant) -> bool {
        self.transition.is_running(now)
    }
}

/// 按压反馈原语（Kettu `:active { scale: 0.9 }`）：作用于已知基础尺寸的元素。
///
/// `key` 与 `pressed` 一起构成动画 id，按压/松开各播一次有限动画；同一状态下
/// 的普通重绘不会重播。如果需要在快速连按时无缝折返，改用 [`ScaleTransition`]。
/// 本 GPUI 版本没有通用 `transform: scale`，因此缩放通过尺寸实现，仅建议用于
/// 图标块这类小控件，避免大面积 Taffy 重排。
pub fn animated_press<E>(
    key: &str,
    pressed: bool,
    enabled: bool,
    base_size: Pixels,
    content: E,
) -> AnyElement
where
    E: IntoElement + Styled + 'static,
{
    if !enabled {
        return content.into_any_element();
    }
    let id = transition_id("press", key, u64::from(pressed));
    content
        .w(base_size)
        .h(base_size)
        .with_animation(
            id,
            Animation::new(DURATION_PRESS).with_easing(ease_out_cubic),
            move |this, delta| {
                let scale = press_scale(pressed, delta);
                let size = px(base_size.as_f32() * scale);
                this.w(size).h(size)
            },
        )
        .into_any_element()
}

/// 选中态弹入原语（Kettu `kettu-picker-pop` / `ui-as-pop`）：淡入 + 过冲缩放。
///
/// 与 [`animated_press`] 一样作用于已知基础尺寸的小控件；`id` 应由
/// [`transition_id`] 在真正切换选中项时换代次，避免普通重绘重播。
pub fn animated_scale_pop<E>(
    id: impl Into<ElementId>,
    enabled: bool,
    base_size: Pixels,
    content: E,
) -> AnyElement
where
    E: IntoElement + Styled + 'static,
{
    if !enabled {
        return content.into_any_element();
    }
    content
        .w(base_size)
        .h(base_size)
        .with_animation(id, Animation::new(DURATION_POP), move |this, delta| {
            let scale = pop_scale(delta);
            let size = px(base_size.as_f32() * scale);
            this.w(size).h(size).opacity(enter_opacity(delta))
        })
        .into_any_element()
}

/// 单项错峰入场：前 [`STAGGER_LIMIT`] 项按 [`stagger_delay`] 延后 `DURATION_MICRO` 淡入，
/// 超出上限的条目直接就位。
///
/// GPUI 的 `with_animations` 会按顺序播完一组 oneshot 动画；这里用一段「等待期」
/// （只保持 `opacity: 0`、不请求超出一次的重绘）接一段 100ms 淡入实现相位偏移，
/// 既无定时器也不常驻调度。包装层不施加尺寸约束，保留条目原有布局属性。
pub fn animated_stagger_item(
    id: impl Into<ElementId>,
    index: usize,
    enabled: bool,
    content: impl IntoElement + 'static,
) -> AnyElement {
    let Some(delay) = stagger_delay(index).filter(|_| enabled) else {
        return content.into_any_element();
    };
    let has_delay = !delay.is_zero();
    let mut animations = Vec::with_capacity(2);
    if has_delay {
        animations.push(Animation::new(delay));
    }
    animations.push(Animation::new(DURATION_MICRO).with_easing(ease_out_cubic));
    div()
        .child(content)
        .with_animations(id, animations, move |this, animation_ix, delta| {
            if has_delay && animation_ix == 0 {
                this.opacity(0.0)
            } else {
                this.opacity(enter_opacity(delta))
            }
        })
        .into_any_element()
}

/// 列表错峰入场包装：按 `prefix + generation` 为每一项分配稳定 id，
/// 普通重绘不会重播；`enabled == false` 时逐项零开销直接返回。
pub fn staggered_enter<I>(prefix: &str, generation: u64, enabled: bool, items: I) -> AnyElement
where
    I: IntoIterator,
    I::Item: IntoElement + 'static,
{
    div()
        .w_full()
        .flex()
        .flex_col()
        .children(items.into_iter().enumerate().map(|(index, item)| {
            animated_stagger_item(
                transition_id(prefix, &index.to_string(), generation),
                index,
                enabled,
                item,
            )
        }))
        .into_any_element()
}

/// 共享悬停填充 / 面板滑入的几何盒子（纯 `f32`，不依赖 `Window` / `App`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlideRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl GlideRect {
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// 在两个几何盒之间插值（`delta` 是已经缓动过的进度，越界夹紧）。
pub fn glide_rect(from: GlideRect, to: GlideRect, delta: f32) -> GlideRect {
    let t = delta.clamp(0.0, 1.0);
    let mix = |a: f32, b: f32| a + (b - a) * t;
    GlideRect::new(
        mix(from.x, to.x),
        mix(from.y, to.y),
        mix(from.width, to.width),
        mix(from.height, to.height),
    )
}

/// 共享填充的透明度插值（越界夹紧）。
pub fn glide_opacity(from: f32, to: f32, delta: f32) -> f32 {
    from + (to - from) * delta.clamp(0.0, 1.0)
}

/// 侧栏共享悬停填充的可打断几何状态机（Kettu `sidebar-glide.ts` + `.kettu-glide-fill`）。
///
/// 一个填充层在行与行之间滑行，同时插值 `x / y / width / height` 与 `opacity`；
/// 指针中途移到另一行时以当前采样几何为新起点，不闪跳。消失时只淡出透明度、
/// 几何停在最后位置（与 Kettu 的 `fadeOut` 行为一致）。播完 [`Self::is_running`]
/// 返回 `false`，`reduce_motion == true` 时直接落位。
#[derive(Debug, Clone)]
pub struct GlideTransition {
    from: GlideRect,
    to: GlideRect,
    from_opacity: f32,
    to_opacity: f32,
    started_at: Option<Instant>,
    duration: Duration,
    easing: fn(f32) -> f32,
}

impl PartialEq for GlideTransition {
    fn eq(&self, other: &Self) -> bool {
        self.from == other.from
            && self.to == other.to
            && self.from_opacity == other.from_opacity
            && self.to_opacity == other.to_opacity
            && self.started_at == other.started_at
            && self.duration == other.duration
    }
}

impl GlideTransition {
    /// 以不可见的静止填充创建，`idle` 是隐藏时的停靠几何，默认走 [`ease_out_expo`]。
    pub fn new(idle: GlideRect, duration: Duration) -> Self {
        Self::with_easing(idle, duration, ease_out_expo)
    }

    /// 同 [`Self::new`]，但指定 Kettu 曲线（如分段滑块的 [`ease_segment`]、
    /// 菜单填充的 [`ease_picker_glide`]）。
    pub fn with_easing(idle: GlideRect, duration: Duration, easing: fn(f32) -> f32) -> Self {
        Self {
            from: idle,
            to: idle,
            from_opacity: 0.0,
            to_opacity: 0.0,
            started_at: None,
            duration,
            easing,
        }
    }

    /// 切换到目标行；`visible == false` 时保持当前几何只把透明度渐隐到 0。
    ///
    /// 每帧重复调用安全：目标未变时不重播；`reduce_motion == true` 时瞬切并停帧。
    pub fn retarget(&mut self, rect: GlideRect, visible: bool, now: Instant, reduce_motion: bool) {
        let target_opacity = if visible { 1.0 } else { 0.0 };
        if self.to == rect && (self.to_opacity - target_opacity).abs() < f32::EPSILON {
            return;
        }
        if reduce_motion || self.duration.is_zero() {
            self.from = rect;
            self.to = rect;
            self.from_opacity = target_opacity;
            self.to_opacity = target_opacity;
            self.started_at = None;
            return;
        }
        self.from = self.rect_at(now);
        self.from_opacity = self.opacity_at(now);
        self.to = rect;
        self.to_opacity = target_opacity;
        self.started_at = Some(now);
    }

    fn progress(&self, now: Instant) -> f32 {
        let Some(started_at) = self.started_at else {
            return 1.0;
        };
        if self.duration.is_zero() {
            return 1.0;
        }
        let elapsed = now.saturating_duration_since(started_at);
        if elapsed >= self.duration {
            return 1.0;
        }
        (self.easing)(elapsed.as_secs_f32() / self.duration.as_secs_f32())
    }

    /// 当前几何，供 `left / top / w / h` 采样。
    pub fn rect_at(&self, now: Instant) -> GlideRect {
        glide_rect(self.from, self.to, self.progress(now))
    }

    /// 当前透明度，供 `opacity` 采样。
    pub fn opacity_at(&self, now: Instant) -> f32 {
        glide_opacity(self.from_opacity, self.to_opacity, self.progress(now))
    }

    /// 目标是否可见（决定是否渲染填充节点）。
    pub fn is_visible(&self) -> bool {
        self.to_opacity > 0.0
    }

    /// 是否仍需请求下一帧重绘；超时即返回 `false`（零残留调度）。
    pub fn is_running(&self, now: Instant) -> bool {
        let Some(started_at) = self.started_at else {
            return false;
        };
        !self.duration.is_zero() && now.saturating_duration_since(started_at) < self.duration
    }
}

/// 滑入的水平偏移：`from_x → 0`，越界输入夹紧。
pub fn glide_slide_offset(from_x: f32, delta: f32) -> Pixels {
    px(from_x * (1.0 - delta.clamp(0.0, 1.0)))
}

/// 一次性横向滑入 + 淡入（Kettu `kp-glide-overlay-in` / `kettu-arrive-side`）。
///
/// 与 [`animated_fade_slide`] 不同，这里走 `DURATION_GLIDE` + `ease_out_expo` 且
/// 水平位移用 `relative + left`，不改布局；包装层不施加尺寸约束。
pub fn animated_glide(
    id: impl Into<ElementId>,
    enabled: bool,
    from_x: f32,
    content: impl IntoElement + 'static,
) -> AnyElement {
    if !enabled {
        return content.into_any_element();
    }
    div()
        .child(content)
        .with_animation(
            id,
            Animation::new(DURATION_GLIDE).with_easing(ease_out_expo),
            move |this, delta| {
                this.relative()
                    .left(glide_slide_offset(from_x, delta))
                    .opacity(enter_opacity(delta))
            },
        )
        .into_any_element()
}

/// 排队消息卡片扇出的起始下沉量（Kettu A16，px）。
pub const QUEUE_FANOUT_OFFSET: f32 = 10.0;

/// 排队消息卡片扇出的水平「由窄到宽」起始内缩（近似 `scale(0.96) → 1`，px）。
pub const QUEUE_FANOUT_INSET: f32 = 12.0;

/// 首页 Composer 卡入场时的水平内缩（近似 Kettu 卡片的 `scale(0.98) → 1`，px）。
///
/// GPUI 没有通用 `transform: scale`：只在入场这一轮把卡片左右各收 `inset`，播完
/// 精确回到 0（布局宽度恢复 `w_full`）。
pub const CARD_ENTER_INSET: f32 = 10.0;

/// 排队消息卡片之间的错峰步长（Kettu A16 子项 `+90ms`）。
pub const QUEUE_CARD_STAGGER: Duration = Duration::from_millis(90);

/// 排队消息卡片入场时长（Kettu A16 几何 340ms，只动 `opacity` 与绘制位移）。
pub const DURATION_QUEUE_FANOUT: Duration = Duration::from_millis(340);

/// 全宽错峰入场 + 垂直上浮：`w_full` 容器内的块级子项（首页 Composer 卡、底栏）
/// 需要占满列宽，[`animated_stagger_item`] 的普通包装盒会让他们退化成内容宽度。
///
/// 只动 `opacity` 与 `relative + top`（不改布局），走 `DURATION_RISE` +
/// [`ease_out_quint`]，延迟仍按 [`stagger_delay`] 步进；`enabled == false` 时
/// 零开销返回原元素。
pub fn animated_stagger_rise(
    id: impl Into<ElementId>,
    index: usize,
    enabled: bool,
    distance: f32,
    content: impl IntoElement + 'static,
) -> AnyElement {
    let Some(delay) = stagger_delay(index).filter(|_| enabled) else {
        return content.into_any_element();
    };
    let has_delay = !delay.is_zero();
    let mut animations = Vec::with_capacity(2);
    if has_delay {
        animations.push(Animation::new(delay));
    }
    animations.push(Animation::new(DURATION_RISE).with_easing(ease_out_quint));
    div()
        .w_full()
        .flex()
        .flex_col()
        .child(content)
        .with_animations(id, animations, move |this, animation_ix, delta| {
            if has_delay && animation_ix == 0 {
                this.opacity(0.0).relative().top(px(distance))
            } else {
                this.opacity(enter_opacity(delta))
                    .relative()
                    .top(fade_slide_offset(distance, delta))
            }
        })
        .into_any_element()
}

/// 同 [`animated_stagger_rise`]，入场同时用左右内缩 `inset` 近似 `scale(0.98) → 1`。
///
/// 只用于页面级的少数大块（首页 Composer 卡）：一轮错峰入场里宽度由窄到满，播完
/// 回到满宽，普通重绘不再改变布局。
///
/// 包装层用 `self_stretch` 而不是 `w_full`：父列是 `items_center`，`w_full` 加
/// 水平外边距只会溢出父容器而不是收窄（Taffy 里 `width: 100%` 不扣 margin）；
/// `align-self: stretch` 的宽度是「容器宽 − 左右 margin」，`mx(inset)` 才真的
/// 把卡片收窄。
pub fn animated_stagger_scale_rise(
    id: impl Into<ElementId>,
    index: usize,
    enabled: bool,
    distance: f32,
    inset: f32,
    content: impl IntoElement + 'static,
) -> AnyElement {
    let Some(delay) = stagger_delay(index).filter(|_| enabled) else {
        return content.into_any_element();
    };
    let has_delay = !delay.is_zero();
    let mut animations = Vec::with_capacity(2);
    if has_delay {
        animations.push(Animation::new(delay));
    }
    animations.push(Animation::new(DURATION_RISE).with_easing(ease_out_quint));
    div()
        .self_stretch()
        .flex()
        .flex_col()
        .child(content)
        .with_animations(id, animations, move |this, animation_ix, delta| {
            if has_delay && animation_ix == 0 {
                this.opacity(0.0).relative().top(px(distance)).mx(px(inset))
            } else {
                this.opacity(enter_opacity(delta))
                    .relative()
                    .top(fade_slide_offset(distance, delta))
                    .mx(px(inset * (1.0 - delta.clamp(0.0, 1.0))))
            }
        })
        .into_any_element()
}

/// 排队消息卡片扇出入场（Kettu A16）：按 [`QUEUE_CARD_STAGGER`] 错峰，从
/// [`QUEUE_FANOUT_OFFSET`] 上浮归位，时长 [`DURATION_QUEUE_FANOUT`] + `ease_out_quint`。
///
/// 只动 `opacity` 与 `relative + top`；`index` 超出 4 张起直接就位（扇太多会乱）。
pub fn animated_queue_card(
    id: impl Into<ElementId>,
    index: usize,
    enabled: bool,
    content: impl IntoElement + 'static,
) -> AnyElement {
    if !enabled || index >= 4 {
        return content.into_any_element();
    }
    let delay = QUEUE_CARD_STAGGER.saturating_mul(index as u32);
    let has_delay = !delay.is_zero();
    let mut animations = Vec::with_capacity(2);
    if has_delay {
        animations.push(Animation::new(delay));
    }
    animations.push(Animation::new(DURATION_QUEUE_FANOUT).with_easing(ease_out_quint));
    div()
        .child(content)
        .with_animations(id, animations, move |this, animation_ix, delta| {
            if has_delay && animation_ix == 0 {
                this.opacity(0.0)
                    .relative()
                    .top(px(QUEUE_FANOUT_OFFSET))
                    .mx(px(QUEUE_FANOUT_INSET))
            } else {
                this.opacity(enter_opacity(delta))
                    .relative()
                    .top(fade_slide_offset(QUEUE_FANOUT_OFFSET, delta))
                    .mx(px(QUEUE_FANOUT_INSET * (1.0 - delta.clamp(0.0, 1.0))))
            }
        })
        .into_any_element()
}

/// Kettu A29 StarLine 的星标弹入时长（`kstar-pop` 560ms）。
pub const DURATION_STAR_POP: Duration = Duration::from_millis(560);
/// Kettu A29 StarLine 的粒子飞散时长（`kstar-fly` 680ms）。
pub const DURATION_STAR_FLY: Duration = Duration::from_millis(680);
/// Kettu A29 StarLine 的光环扩散时长（`kstar-ring` 620ms）。
pub const DURATION_STAR_RING: Duration = Duration::from_millis(620);

/// Kettu `kstar-pop` 关键帧：`0.6 (0%) → 1.4 (38%) → 0.92 (70%) → 1.0 (100%)`。
///
/// 入参是线性进度，越界夹紧；只用于小图标（通过尺寸实现缩放），最终收敛到 `1.0`。
pub fn star_pop_scale(delta: f32) -> f32 {
    let t = delta.clamp(0.0, 1.0);
    let seg = |from: f32, to: f32, a: f32, b: f32| {
        let local = ((t - from) / (to - from)).clamp(0.0, 1.0);
        a + (b - a) * ease_out_quint(local)
    };
    if t < 0.38 {
        seg(0.0, 0.38, 0.6, 1.4)
    } else if t < 0.70 {
        seg(0.38, 0.70, 1.4, 0.92)
    } else {
        seg(0.70, 1.0, 0.92, 1.0)
    }
}

/// Kettu `kstar-fly` 的透明度：前 65% 保持 `1.0`，尾段淡出到 `0.0`。
pub fn star_fly_opacity(delta: f32) -> f32 {
    let t = delta.clamp(0.0, 1.0);
    if t <= 0.65 {
        1.0
    } else {
        (1.0 - (t - 0.65) / 0.35).clamp(0.0, 1.0)
    }
}

/// Kettu `kstar-ring` 的光环：`0.3 → 2.1` 扩散且 `0.6 → 0.0` 淡出。
///
/// 返回 `(scale, opacity)`，入参为线性进度，有限一轮后停在 `(2.1, 0.0)`。
pub fn star_ring_sample(delta: f32) -> (f32, f32) {
    let t = ease_standard(delta.clamp(0.0, 1.0));
    (0.3 + (2.1 - 0.3) * t, 0.6 * (1.0 - t))
}

/// 将 [`PresenceTransition::progress`] 应用到元素：进度即透明度，并附带对称的 6px 位移。
///
/// 与 [`PresenceTransition`] 搭配使用，让「渐出播完再卸载」的面板无需在视图里
/// 重复写 `presence_opacity` / `presence_offset`；包装层不施加尺寸约束。
pub fn animated_presence(progress: f32, content: impl IntoElement + 'static) -> AnyElement {
    div()
        .child(content)
        .opacity(presence_opacity(progress))
        .pt(presence_offset(progress))
        .into_any_element()
}

/// Kettu `ui-as-popover`（A27）的垂直偏移：`from_y → 0`，越界夹紧。
pub fn popover_offset(from_y: f32, delta: f32) -> Pixels {
    px(from_y * (1.0 - delta.clamp(0.0, 1.0)))
}

/// 弹层 / 菜单入场：`DURATION_RISE` (220ms) + `ease_out_quint` + `opacity` 与 ±4px 落位。
///
/// 对应 Kettu `ui-as-popover`（`scale(0.96)` + `translateY(±4px)` 的 GPUI 近似）；
/// 包装层不施加尺寸约束，`enabled == false` 时零开销返回原元素。
pub fn animated_popover(
    id: impl Into<ElementId>,
    enabled: bool,
    from_y: f32,
    content: impl IntoElement + 'static,
) -> AnyElement {
    if !enabled {
        return content.into_any_element();
    }
    div()
        .child(content)
        .with_animation(
            id,
            Animation::new(DURATION_RISE).with_easing(ease_out_quint),
            move |this, delta| {
                this.relative()
                    .top(popover_offset(from_y, delta))
                    .opacity(enter_opacity(delta))
            },
        )
        .into_any_element()
}

/// Kettu `kettu-reveal-pulse`（A20）的有限脉冲透明度：`0 → 1 (18%) → 0.9 (42%) → 0`。
///
/// 入参为线性进度；仅播放一轮，结束后停在 `0.0`，不调度任何常驻重绘。
pub fn pulse_opacity(delta: f32) -> f32 {
    let t = delta.clamp(0.0, 1.0);
    if t <= 0.18 {
        ease_out(t / 0.18)
    } else if t <= 0.42 {
        1.0 - 0.1 * ease_out((t - 0.18) / 0.24)
    } else {
        0.9 * (1.0 - ease_out((t - 0.42) / 0.58))
    }
}

/// 有限焦点 / 定位脉冲（Kettu `kettu-reveal-pulse` 950ms、`kettu-composer-attention` 650ms）。
///
/// 用 `transition_id("pulse", key, generation)` 指定 id，只在真正需要提示时换代次；
/// 动画播完即停止重绘，状态点等常驻指示改用静态样式，严禁 `.repeat()`。
pub fn animated_attention_pulse(
    id: impl Into<ElementId>,
    enabled: bool,
    duration: Duration,
    content: impl IntoElement + 'static,
) -> AnyElement {
    if !enabled {
        return content.into_any_element();
    }
    div()
        .child(content)
        .with_animation(id, Animation::new(duration), |this, delta| {
            this.opacity(pulse_opacity(delta))
        })
        .into_any_element()
}

/// 分组折叠的高度插值（`delta` 是已经缓动过的进度，越界夹紧）。
pub fn fold_height(from: f32, to: f32, delta: f32) -> f32 {
    from + (to - from) * delta.clamp(0.0, 1.0)
}

/// 分组折叠的内容透明度：Kettu `glideFold`（A19）几何 320ms、内容 180ms。
///
/// `glideFold`（`fold-glide.ts`）的 `from`/`to` 是切换瞬间采样到的当前透明度
/// （0..=1）；透明度在切换瞬间立即起步，走 [`DURATION_BASE`] + CSS [`ease_css`]
/// （Kettu `transition: height 320ms --ease-fold, opacity 180ms ease`），展开与
/// 收起同曲线。中途折返时 `from` 是折返瞬间的当前值，因此不会跳变。
pub fn fold_content_opacity(from: f32, to: f32, delta: f32) -> f32 {
    let t = ease_css(delta.clamp(0.0, 1.0));
    (from + (to - from) * t).clamp(0.0, 1.0)
}

/// 侧栏分组折叠的可打断状态机（Kettu `fold-glide.ts` + `sidebar.css` 的
/// `[data-folding='glide']`）。
///
/// 高度走 [`DURATION_OPEN`] 320ms + [`ease_fold`]，内容透明度走 [`DURATION_BASE`]
/// 180ms + CSS `ease`，两者在切换瞬间同时起步；快速连点箭头时从当前采样到的
/// 高度与透明度折返（Kettu `foldMidway`），`reduce_motion == true` 时瞬切且
/// `is_running == false`。高度仅建议用于侧栏局部折叠区，避免每帧触发整窗 Taffy 重排。
#[derive(Debug, Clone, PartialEq)]
pub struct FoldTransition {
    from_height: f32,
    to_height: f32,
    expanded_height: f32,
    from_opacity: f32,
    to_opacity: f32,
    started_at: Option<Instant>,
    duration: Duration,
}

impl FoldTransition {
    pub fn new(expanded_height: f32, initially_collapsed: bool) -> Self {
        let (height, opacity) = if initially_collapsed {
            (0.0, 0.0)
        } else {
            (expanded_height, 1.0)
        };
        Self {
            from_height: height,
            to_height: height,
            expanded_height,
            from_opacity: opacity,
            to_opacity: opacity,
            started_at: None,
            duration: DURATION_OPEN,
        }
    }

    /// 切换折叠目标；每帧重复调用安全，`reduce_motion == true` 时瞬切。
    pub fn set_collapsed(&mut self, collapsed: bool, now: Instant, reduce_motion: bool) {
        let target = if collapsed { 0.0 } else { self.expanded_height };
        if (self.to_height - target).abs() < f32::EPSILON {
            return;
        }
        let target_opacity = if collapsed { 0.0 } else { 1.0 };
        if reduce_motion || self.duration.is_zero() {
            self.from_height = target;
            self.to_height = target;
            self.from_opacity = target_opacity;
            self.to_opacity = target_opacity;
            self.started_at = None;
            return;
        }
        // 折返时同时接住当前高度与当前透明度（Kettu `foldMidway`）。
        self.from_height = self.height_at(now);
        self.from_opacity = self.content_opacity(now);
        self.to_height = target;
        self.to_opacity = target_opacity;
        self.started_at = Some(now);
    }

    fn height_progress(&self, now: Instant) -> f32 {
        let Some(started_at) = self.started_at else {
            return 1.0;
        };
        if self.duration.is_zero() {
            return 1.0;
        }
        let elapsed = now.saturating_duration_since(started_at);
        if elapsed >= self.duration {
            return 1.0;
        }
        ease_fold(elapsed.as_secs_f32() / self.duration.as_secs_f32())
    }

    /// 透明度时间进度（线性，0..=1，[`DURATION_BASE`] 走完，早于高度）。
    fn opacity_progress(&self, now: Instant) -> f32 {
        let Some(started_at) = self.started_at else {
            return 1.0;
        };
        let elapsed = now.saturating_duration_since(started_at);
        (elapsed.as_secs_f32() / DURATION_BASE.as_secs_f32()).clamp(0.0, 1.0)
    }

    /// 当前高度，供折叠区 `h(px(...))` 或 `overflow_hidden` 采样。
    pub fn height_at(&self, now: Instant) -> f32 {
        fold_height(self.from_height, self.to_height, self.height_progress(now))
    }

    /// 当前内容透明度：切换瞬间起步，180ms CSS `ease`，从当前值走向目标值。
    pub fn content_opacity(&self, now: Instant) -> f32 {
        fold_content_opacity(
            self.from_opacity,
            self.to_opacity,
            self.opacity_progress(now),
        )
    }

    /// 是否仍需请求下一帧重绘；播完即返回 `false`。
    pub fn is_running(&self, now: Instant) -> bool {
        let Some(started_at) = self.started_at else {
            return false;
        };
        !self.duration.is_zero() && now.saturating_duration_since(started_at) < self.duration
    }
}

/// 一个可折叠列表的 A19 高度滑行状态（Kettu `fold-glide.ts`：320ms 高度 + 180ms 内容透明度）。
///
/// 展开高度来自 `on_children_prepainted` 量到的内容自然高度：内容高度变化且
/// 当前静止时重建状态机，避免用旧高度把内容裁掉；`reduce_motion` 时瞬切。
/// 侧栏 Bot/项目分组与工作台项目下的会话列表共用这一状态机。
#[derive(Debug, Clone)]
pub struct FoldGlide {
    transition: FoldTransition,
    /// 构建 `transition` 时使用的展开高度（px）。
    height: f32,
    /// 最近一次量到的内容自然高度（px）。
    measured: f32,
    /// 是否经历过收起态：区分「启动就展开」与「启动收起、首次展开」。
    was_collapsed: bool,
}

impl FoldGlide {
    pub fn new() -> Self {
        Self {
            transition: FoldTransition::new(0.0, true),
            height: 0.0,
            measured: 0.0,
            was_collapsed: false,
        }
    }

    /// 每帧推进：内容高度变化且当前静止时重建状态机，再按展开态切换目标。
    ///
    /// 启动就展开的分组首帧量到高度时直接落位（不该在启动时播展开动画）；
    /// 启动收起的分组首次展开时高度是展开后才量到的，此时重建为收起态再展开，
    /// 让它走 0 → 实测高度的 320ms 滑行（Kettu `SidebarFold` 的 `none → full`）。
    pub fn sync(&mut self, expanded: bool, now: Instant, reduce_motion: bool) {
        let height_changed = (self.measured - self.height).abs() > 0.5;
        if !self.transition.is_running(now) && height_changed {
            let glide_open = expanded && self.height <= 0.5 && self.was_collapsed;
            self.transition = FoldTransition::new(self.measured, !expanded || glide_open);
            self.height = self.measured;
        }
        if !expanded {
            self.was_collapsed = true;
        }
        self.transition.set_collapsed(!expanded, now, reduce_motion);
    }

    /// 记录内容的自然高度；变化超过半像素返回 `true`。
    pub fn set_measured(&mut self, height: f32) -> bool {
        let changed = (self.measured - height).abs() > 0.5;
        if changed {
            self.measured = height;
        }
        changed
    }

    pub fn height_at(&self, now: Instant) -> f32 {
        self.transition.height_at(now)
    }

    pub fn content_opacity(&self, now: Instant) -> f32 {
        self.transition.content_opacity(now)
    }

    pub fn is_running(&self, now: Instant) -> bool {
        self.transition.is_running(now)
    }
}

/// Kettu `floating-board-glide.ts`: 悬浮看板开合滑移动效总时长（420ms）。
pub const FLOATING_BOARD_GLIDE_MS: Duration = Duration::from_millis(420);
/// Kettu `floating-board-glide.ts`: 单张悬浮卡片滑行时长（300ms = `--duration-morph`）。
pub const FLOATING_CARD_GLIDE_MS: Duration = Duration::from_millis(300);
/// Kettu `board.css` `kb-board-rail-fade-in`: 单张卡片入场淡入时长（220ms = `--duration-slow`）。
pub const FLOATING_CARD_FADE_IN_MS: Duration = Duration::from_millis(220);
/// Kettu `floating-board-glide.ts`: 卡片间最大交错步长（35ms）。
pub const FLOATING_CARD_STAGGER_MS: Duration = Duration::from_millis(35);
/// 悬浮看板卡片数量（项目 / Git / 终端）。
pub const FLOATING_BOARD_CARD_COUNT: usize = 3;

/// Kettu `FLOATING_BOARD_CLOSE_EASING`: `cubic-bezier(0.32, 0, 0.24, 1)`。
pub fn ease_board_close(delta: f32) -> f32 {
    cubic_bezier(0.32, 0.0, 0.24, 1.0)(delta)
}

/// Kettu `kb-board-rail-fade-in` 关键帧映射：`0% → 0`, `30% → 0.35`, `100% → 1`（`--ease-standard`）。
pub fn board_card_fade_in(progress: f32) -> f32 {
    let e = ease_standard(progress.clamp(0.0, 1.0));
    if e <= 0.3 {
        (e / 0.3) * 0.35
    } else {
        0.35 + ((e - 0.3) / 0.7) * 0.65
    }
}

/// Kettu `kb-board-rail-fade-out` 关键帧映射：`0% → 1`, `28% → 0.88`, `100% → 0`（`ease_board_close`）。
pub fn board_card_fade_out(progress: f32) -> f32 {
    let e = ease_board_close(progress.clamp(0.0, 1.0));
    if e <= 0.28 {
        1.0 - (e / 0.28) * 0.12
    } else {
        0.88 * (1.0 - (e - 0.28) / 0.72)
    }
}

/// Kettu `cardStaggerStepMs`: 按总时长预算限制卡片交错步长。
pub fn floating_card_stagger_ms(card_count: usize) -> f32 {
    if card_count <= 1 {
        return 0.0;
    }
    let total = FLOATING_BOARD_GLIDE_MS.as_secs_f32() * 1000.0;
    let card = FLOATING_CARD_GLIDE_MS.as_secs_f32() * 1000.0;
    let max_step = FLOATING_CARD_STAGGER_MS.as_secs_f32() * 1000.0;
    ((total - card).max(0.0) / (card_count - 1) as f32).min(max_step)
}

/// 悬浮看板单帧采样结果：外框宽度比例 + 三张卡片独立位移与不透明度。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FloatingBoardSample {
    /// 语义打开状态。
    pub open: bool,
    /// 各卡片位置（`0.0` = 右侧收起，`1.0` = 落位展开）。
    pub card_pos: [f32; FLOATING_BOARD_CARD_COUNT],
    /// 各卡片不透明度（`0.0..=1.0`）。
    pub card_opacity: [f32; FLOATING_BOARD_CARD_COUNT],
    /// 外层裁切容器宽度比例（取三卡最大值，保证领先卡不被左裁、退场卡不早断）。
    pub wrapper_open: f32,
    /// 是否仍在播动画（需要下一帧 `request_animation_frame`）。
    pub running: bool,
    /// 是否保持挂载（关闭滑出结束前为 `true`）。
    pub mounted: bool,
}

/// Kettu `FloatingBoardRail` 纯函数可打断滑移状态机（无 `Window`/`App` 依赖）。
#[derive(Debug, Clone)]
pub struct FloatingBoardGlide {
    open: bool,
    session_key: Option<String>,
    started_at: Option<Instant>,
    from_pos: [f32; FLOATING_BOARD_CARD_COUNT],
    from_op: [f32; FLOATING_BOARD_CARD_COUNT],
    /// 关闭时记录每张卡实际使用的延迟（已淡出的卡不再占位延迟）。
    close_delays_ms: [f32; FLOATING_BOARD_CARD_COUNT],
}

impl FloatingBoardGlide {
    /// 与首帧状态对齐初始化（避免启动时无端播放展开动画）。
    pub fn new(initial_open: bool) -> Self {
        let v = if initial_open { 1.0 } else { 0.0 };
        Self {
            open: initial_open,
            session_key: None,
            started_at: None,
            from_pos: [v; FLOATING_BOARD_CARD_COUNT],
            from_op: [v; FLOATING_BOARD_CARD_COUNT],
            close_delays_ms: [0.0; FLOATING_BOARD_CARD_COUNT],
        }
    }

    fn snap(&mut self, open: bool, session_key: Option<&str>) {
        let v = if open { 1.0 } else { 0.0 };
        self.open = open;
        self.session_key = session_key.map(str::to_string);
        self.started_at = None;
        self.from_pos = [v; FLOATING_BOARD_CARD_COUNT];
        self.from_op = [v; FLOATING_BOARD_CARD_COUNT];
        self.close_delays_ms = [0.0; FLOATING_BOARD_CARD_COUNT];
    }

    /// 同步语义打开状态与当前会话：
    /// - 首次绑定或切换会话时直接落位（对齐 Kettu `nextFloatingBoardGlideState`）；
    /// - `reduce_motion == true` 时瞬切；
    /// - 途中切换时采样当前三卡位置/透明度无缝反向折返。
    pub fn sync(
        &mut self,
        open: bool,
        session_key: Option<&str>,
        now: Instant,
        reduce_motion: bool,
    ) {
        if self.session_key.is_none() && self.started_at.is_none() && open == self.open {
            self.session_key = session_key.map(str::to_string);
            return;
        }
        if self.session_key.as_deref() != session_key {
            self.snap(open, session_key);
            return;
        }
        if open == self.open {
            return;
        }
        if reduce_motion {
            self.snap(open, session_key);
            return;
        }
        let current = self.sample(now);
        self.from_pos = current.card_pos;
        self.from_op = current.card_opacity;
        if !open {
            let step_ms = floating_card_stagger_ms(FLOATING_BOARD_CARD_COUNT);
            let mut visible_following = 0usize;
            for i in (0..FLOATING_BOARD_CARD_COUNT).rev() {
                if self.from_op[i] > 0.02 {
                    self.close_delays_ms[i] = visible_following as f32 * step_ms;
                    visible_following += 1;
                } else {
                    self.close_delays_ms[i] = 0.0;
                }
            }
        }
        self.open = open;
        self.started_at = Some(now);
    }

    /// 采样 `now` 时刻的外框与三张卡片插值状态。
    pub fn sample(&self, now: Instant) -> FloatingBoardSample {
        let Some(started_at) = self.started_at else {
            let v = if self.open { 1.0 } else { 0.0 };
            return FloatingBoardSample {
                open: self.open,
                card_pos: [v; FLOATING_BOARD_CARD_COUNT],
                card_opacity: [v; FLOATING_BOARD_CARD_COUNT],
                wrapper_open: v,
                running: false,
                mounted: self.open,
            };
        };
        let elapsed_ms = now.saturating_duration_since(started_at).as_secs_f32() * 1000.0;
        let step_ms = floating_card_stagger_ms(FLOATING_BOARD_CARD_COUNT);
        let card_ms = FLOATING_CARD_GLIDE_MS.as_secs_f32() * 1000.0;
        let fade_in_ms = FLOATING_CARD_FADE_IN_MS.as_secs_f32() * 1000.0;
        let mut card_pos = [0.0; FLOATING_BOARD_CARD_COUNT];
        let mut card_opacity = [0.0; FLOATING_BOARD_CARD_COUNT];
        let mut max_end_ms = 0.0_f32;
        for i in 0..FLOATING_BOARD_CARD_COUNT {
            let delay_ms = if self.open {
                i as f32 * step_ms
            } else {
                self.close_delays_ms[i]
            };
            max_end_ms = max_end_ms.max(delay_ms + card_ms);
            let local_ms = (elapsed_ms - delay_ms).max(0.0);
            let u = (local_ms / card_ms).clamp(0.0, 1.0);
            if self.open {
                let e_pos = ease_out_quint(u);
                card_pos[i] = self.from_pos[i] + (1.0 - self.from_pos[i]) * e_pos;
                let u_op = (local_ms / fade_in_ms).clamp(0.0, 1.0);
                let k = board_card_fade_in(u_op);
                card_opacity[i] = self.from_op[i] + (1.0 - self.from_op[i]) * k;
            } else {
                let e_pos = ease_board_close(u);
                card_pos[i] = self.from_pos[i] * (1.0 - e_pos);
                let k = board_card_fade_out(u);
                card_opacity[i] = self.from_op[i] * k;
            }
        }
        let running = elapsed_ms < max_end_ms;
        if !running {
            let v = if self.open { 1.0 } else { 0.0 };
            card_pos = [v; FLOATING_BOARD_CARD_COUNT];
            card_opacity = [v; FLOATING_BOARD_CARD_COUNT];
        }
        let wrapper_open = card_pos.into_iter().fold(0.0_f32, f32::max);
        let mounted = self.open || running || wrapper_open > PRESENCE_EPSILON;
        FloatingBoardSample {
            open: self.open,
            card_pos,
            card_opacity,
            wrapper_open,
            running,
            mounted,
        }
    }
}

#[cfg(test)]
mod tests {
    // 说明：这里逐个导入，避免 `use super::*` 把 gpui 的 `test` 属性宏带进来，
    // 遮蔽标准库的 `#[test]`（会报「recursion limit reached」）。
    use std::time::{Duration, Instant};

    use super::{
        directional_offset, ease_css, ease_fold, ease_out, ease_out_expo, ease_out_quart,
        ease_out_quint, ease_picker_glide, ease_segment, ease_standard, enter_offset,
        enter_opacity, fade_slide_offset, fold_content_opacity, fold_height, glide_opacity,
        glide_rect, glide_slide_offset, pop_scale, popover_offset, presence_offset,
        presence_opacity, press_scale, pulse_opacity, stagger_delay, star_fly_opacity,
        star_pop_scale, star_ring_sample, transition_id, FoldTransition, GlideRect,
        GlideTransition, InterruptibleTransition, MotionDirection, PresenceTransition,
        ScaleTransition, CARD_ENTER_INSET, DIRECTION_OFFSET, DURATION_BASE, DURATION_FAST,
        DURATION_FRAME_RISE, DURATION_GLIDE, DURATION_LG, DURATION_MICRO, DURATION_OPEN,
        DURATION_POP, DURATION_PRESS, DURATION_PULSE_ATTENTION, DURATION_PULSE_REVEAL,
        DURATION_RISE, DURATION_SPATIAL, DURATION_STANDARD, DURATION_STAR_FLY, DURATION_STAR_POP,
        DURATION_STAR_RING, DURATION_THUMB, DURATION_XS, ENTER_OFFSET, OVERLAY_OFFSET, PEEK_OFFSET,
        POP_OVERSHOOT_AT, POP_SCALE_FROM, POP_SCALE_OVERSHOOT, PRESENCE_OFFSET, PRESS_SCALE,
        QUEUE_CARD_STAGGER, QUEUE_FANOUT_INSET, QUEUE_FANOUT_OFFSET, RISE_OFFSET, STAGGER_LIMIT,
        STAGGER_STEP,
    };

    /// 采样步长（16ms ≈ 60fps）。
    fn step(millis: u64) -> Duration {
        Duration::from_millis(millis)
    }

    #[test]
    fn duration_tokens_match_the_spec_ladder() {
        assert_eq!(DURATION_MICRO, Duration::from_millis(100));
        assert_eq!(DURATION_STANDARD, Duration::from_millis(160));
        assert_eq!(DURATION_SPATIAL, Duration::from_millis(210));
        assert!(DURATION_MICRO < DURATION_STANDARD);
        assert!(DURATION_STANDARD < DURATION_SPATIAL);
    }

    #[test]
    fn fresh_transition_is_at_rest_at_its_initial_value() {
        let now = Instant::now();
        let transition = InterruptibleTransition::new(240.0, DURATION_SPATIAL);

        assert!((transition.value_at(now) - 240.0).abs() < f32::EPSILON);
        assert!((transition.target() - 240.0).abs() < f32::EPSILON);
        assert!(!transition.is_running(now), "初始静止态不得请求重绘");
        assert!(!transition.is_running(now + step(1000)));
    }

    #[test]
    fn forward_transition_starts_at_origin_and_lands_exactly_on_target() {
        let start = Instant::now();
        let mut transition = InterruptibleTransition::new(0.0, DURATION_SPATIAL);
        transition.retarget(240.0, start, false);

        // 起点就是原值，中途单调递增，结束时精确落在目标上。
        assert!((transition.value_at(start) - 0.0).abs() < 0.01);
        assert!(transition.is_running(start));

        let middle = transition.value_at(start + step(100));
        assert!(middle > 0.0 && middle < 240.0, "中途值越界：{middle}");

        let quarter = transition.value_at(start + step(52));
        let three_quarters = transition.value_at(start + step(157));
        assert!(quarter < three_quarters, "动画必须单调递增");
        // ease_out_cubic 是「快出慢收」：前半程走过的比例明显大于一半。
        assert!(middle > 120.0, "缓动曲线必须先快后慢，实际 {middle}");

        assert!((transition.value_at(start + DURATION_SPATIAL) - 240.0).abs() < f32::EPSILON);
        assert!(
            (transition.value_at(start + step(1000)) - 240.0).abs() < f32::EPSILON,
            "超时后必须收敛到目标，不能残留过冲"
        );
        assert!(
            !transition.is_running(start + DURATION_SPATIAL),
            "播完必须停止请求重绘"
        );
    }

    #[test]
    fn reverse_transition_walks_back_to_zero() {
        let start = Instant::now();
        let mut transition = InterruptibleTransition::new(240.0, DURATION_SPATIAL);
        transition.retarget(0.0, start, false);

        assert!((transition.value_at(start) - 240.0).abs() < 0.01);
        let middle = transition.value_at(start + step(100));
        assert!(middle > 0.0 && middle < 240.0);
        assert!(middle < 120.0, "收起同样先快后慢，实际 {middle}");
        assert!((transition.value_at(start + DURATION_SPATIAL) - 0.0).abs() < f32::EPSILON);
        assert!(!transition.is_running(start + DURATION_SPATIAL));
    }

    #[test]
    fn interrupting_midway_reverses_seamlessly_from_the_sampled_value() {
        // 展开到一半时立刻按 Cmd+B 收起：必须从当前进度折返，不能跳回 0 或 240。
        let start = Instant::now();
        let mut transition = InterruptibleTransition::new(0.0, DURATION_SPATIAL);
        transition.retarget(240.0, start, false);

        let interrupt_at = start + step(80);
        let sampled = transition.value_at(interrupt_at);
        transition.retarget(0.0, interrupt_at, false);

        assert!(
            (transition.origin() - sampled).abs() < f32::EPSILON,
            "折返的起点必须等于打断瞬间的采样值"
        );
        assert!(
            (transition.value_at(interrupt_at) - sampled).abs() < f32::EPSILON,
            "折返瞬间不能跳变"
        );
        assert!((transition.target() - 0.0).abs() < f32::EPSILON);
        assert!(transition.is_running(interrupt_at));

        // 折返后先继续向上（惯性）再回落？不——这里是最短路径折返：
        // 新起点 = 采样值，所以从打断那一刻起只会朝新目标单调回落。
        let just_after = transition.value_at(interrupt_at + step(16));
        assert!(just_after <= sampled + 1e-4, "折返后应立即朝新目标回落");
        assert!(
            (transition.value_at(interrupt_at + DURATION_SPATIAL) - 0.0).abs() < f32::EPSILON,
            "折返后必须准确收敛到新目标"
        );
    }

    #[test]
    fn ten_rapid_toggles_land_exactly_on_the_saved_width() {
        // 连续快速按 Cmd+B 十次：交替折返后最终宽度必须精确等于目标，
        // 且中途不会累加漂移（每次折返都以采样值为新起点）。
        let width = 240.0_f32;
        let mut now = Instant::now();
        let mut transition = InterruptibleTransition::new(width, DURATION_SPATIAL);

        let mut collapsed = false;
        for _ in 0..10 {
            collapsed = !collapsed;
            let target = if collapsed { 0.0 } else { width };
            transition.retarget(target, now, false);
            // 每 40ms 再按一次，永远在动画途中打断。
            now += step(40);
            let sampled = transition.value_at(now);
            assert!(
                (0.0..=width).contains(&sampled),
                "中途宽度必须落在 0..=sidebar_width 之间：{sampled}"
            );
        }

        // 最后一次是「展开」，让它跑完。
        assert!(!collapsed);
        assert!((transition.value_at(now + DURATION_SPATIAL) - width).abs() < f32::EPSILON);
        assert!(!transition.is_running(now + DURATION_SPATIAL));
    }

    #[test]
    fn retargeting_to_the_same_value_is_a_no_op() {
        let start = Instant::now();
        let mut transition = InterruptibleTransition::new(240.0, DURATION_SPATIAL);
        transition.retarget(0.0, start, false);

        let halfway = start + step(100);
        let sampled = transition.value_at(halfway);

        // 每帧都会调用一次 retarget，目标没变时绝不能重播或改起点。
        transition.retarget(0.0, halfway, false);
        assert!((transition.value_at(halfway) - sampled).abs() < f32::EPSILON);
        assert!(!transition.is_running(start + DURATION_SPATIAL));
    }

    #[test]
    fn reduce_motion_snaps_immediately_and_never_runs() {
        let now = Instant::now();
        let mut transition = InterruptibleTransition::new(240.0, DURATION_SPATIAL);
        transition.retarget(0.0, now, true);

        assert!((transition.value_at(now) - 0.0).abs() < f32::EPSILON);
        assert!(!transition.is_running(now), "减弱动态效果时不得请求重绘");

        // 途中打开「减弱动态效果」也必须立刻落位。
        let mut transition = InterruptibleTransition::new(0.0, DURATION_SPATIAL);
        transition.retarget(240.0, now, false);
        assert!(transition.is_running(now));
        transition.retarget(0.0, now + step(16), true);
        assert!((transition.value_at(now + step(16)) - 0.0).abs() < f32::EPSILON);
        assert!(!transition.is_running(now + step(16)));
    }

    #[test]
    fn zero_duration_transitions_are_finished_on_the_first_frame() {
        let now = Instant::now();
        let mut transition = InterruptibleTransition::new(0.0, Duration::ZERO);
        transition.retarget(120.0, now, false);

        assert!((transition.value_at(now) - 120.0).abs() < f32::EPSILON);
        assert!(!transition.is_running(now));
    }

    #[test]
    fn set_immediate_cancels_a_running_transition() {
        let start = Instant::now();
        let mut transition = InterruptibleTransition::new(0.0, DURATION_SPATIAL);
        transition.retarget(240.0, start, false);
        assert!(transition.is_running(start));

        transition.set_immediate(180.0);
        assert!((transition.value_at(start) - 180.0).abs() < f32::EPSILON);
        assert!((transition.target() - 180.0).abs() < f32::EPSILON);
        assert!(!transition.is_running(start), "立即落位后不得继续调度重绘");
    }

    #[test]
    fn entering_primitives_map_progress_to_opacity_and_offset() {
        // 透明度：0 → 1，越界输入被夹紧。
        assert!((enter_opacity(0.0) - 0.0).abs() < f32::EPSILON);
        assert!((enter_opacity(0.5) - 0.5).abs() < f32::EPSILON);
        assert!((enter_opacity(1.0) - 1.0).abs() < f32::EPSILON);
        assert!((enter_opacity(-1.0) - 0.0).abs() < f32::EPSILON);
        assert!((enter_opacity(2.0) - 1.0).abs() < f32::EPSILON);

        // 位移：6px → 0，同样夹紧。
        assert!((enter_offset(0.0).as_f32() - ENTER_OFFSET).abs() < f32::EPSILON);
        assert!(enter_offset(0.5).as_f32() < ENTER_OFFSET);
        assert!(enter_offset(0.5).as_f32() > 0.0);
        assert!((enter_offset(1.0).as_f32() - 0.0).abs() < f32::EPSILON);
        assert!((enter_offset(3.0).as_f32() - 0.0).abs() < f32::EPSILON);

        // 缓动：端点为 0 / 1，且中点明显快于线性（先快后慢）。
        assert!((ease_out(0.0) - 0.0).abs() < f32::EPSILON);
        assert!((ease_out(1.0) - 1.0).abs() < f32::EPSILON);
        assert!(ease_out(0.5) > 0.5);
    }

    #[test]
    fn stagger_delays_cover_only_the_first_eight_items() {
        assert_eq!(STAGGER_STEP, Duration::from_millis(18));
        assert_eq!(STAGGER_LIMIT, 8);

        // 前 8 项：0/18/36/…/126ms，严格递增。
        for index in 0..STAGGER_LIMIT {
            let delay = stagger_delay(index).unwrap_or_else(|| panic!("第 {index} 项应被错峰"));
            assert_eq!(delay, STAGGER_STEP * index as u32);
            if index > 0 {
                let previous = stagger_delay(index - 1).unwrap_or_default();
                assert_eq!(delay - previous, STAGGER_STEP, "错峰步长必须恒为 18ms");
            }
        }

        // 第 9 项起直接就位，总时长不会随条目数线性膨胀。
        assert_eq!(stagger_delay(STAGGER_LIMIT), None);
        assert_eq!(stagger_delay(STAGGER_LIMIT + 1), None);
        assert_eq!(stagger_delay(4096), None);
    }

    #[test]
    fn staggered_enter_finishes_inside_the_260ms_budget() {
        // 可视完成时间 = 最后一项的延迟 + 单条淡入时长，规范要求 ≤ 260ms。
        let last = stagger_delay(STAGGER_LIMIT - 1).unwrap_or_default();
        let total = last + DURATION_MICRO;

        assert_eq!(last, Duration::from_millis(126));
        assert_eq!(total, Duration::from_millis(226));
        assert!(
            total <= Duration::from_millis(260),
            "错峰总时长 {total:?} 超出 260ms 预算"
        );
    }

    #[test]
    fn staggered_enter_reproduces_the_per_item_delay_curve() {
        // 与 `staggered_enter` 内部一致的采样：每一项都是同一条 100ms
        // ease_out 曲线，只是起跑时刻后移 `index * 18ms`。
        let fade = DURATION_MICRO.as_secs_f32();
        let sample = |index: usize, elapsed: Duration| -> f32 {
            let delay = stagger_delay(index).unwrap_or_default().as_secs_f32();
            let local = ((elapsed.as_secs_f32() - delay) / fade).clamp(0.0, 1.0);
            ease_out(local)
        };

        // 延迟窗口内保持完全透明：第 3 项（54ms）在 0/36/53ms 都还没开始。
        assert_eq!(sample(3, Duration::ZERO), 0.0);
        assert_eq!(sample(3, Duration::from_millis(36)), 0.0);
        assert!(sample(3, Duration::from_millis(53)) < 0.01);
        // 过了延迟立刻起跑，并在 100ms 后精确就位。
        assert!(sample(3, Duration::from_millis(54)) < 0.01);
        assert!(sample(3, Duration::from_millis(104)) > 0.0);
        assert!(sample(3, Duration::from_millis(130)) > 0.9);
        assert!((sample(3, Duration::from_millis(154)) - 1.0).abs() < f32::EPSILON);

        // 同一条曲线：越靠后的条目就位越晚（前 8 项内严格单调）。
        let at = Duration::from_millis(60);
        let early = sample(0, at);
        let middle = sample(2, at);
        let late = sample(5, at);
        assert!(early > middle, "第 1 项必须先就位：{early} vs {middle}");
        assert!(middle > late, "第 3 项必须先于第 6 项：{middle} vs {late}");
    }

    #[test]
    fn transition_ids_are_distinct_per_target_and_generation() {
        // 同一目标 + 同一代次 ⇒ 同一个 id（普通重绘不会重播）；
        // 换目标或换代次 ⇒ 新 id（入场重新起跑）。
        let base = transition_id("route-card", "library", 3);
        assert_eq!(base, transition_id("route-card", "library", 3));
        assert_ne!(base, transition_id("route-card", "workbench", 3));
        assert_ne!(base, transition_id("route-card", "library", 4));
        assert_ne!(base, transition_id("settings-body", "library", 3));
    }

    #[test]
    fn presence_starts_at_its_declared_state() {
        let now = Instant::now();

        let open = PresenceTransition::new(true, DURATION_STANDARD);
        assert!(open.is_mounted(now), "初始展开必须挂载");
        assert!((open.progress(now) - 1.0).abs() < f32::EPSILON);
        assert!(!open.is_running(now), "初始静止态不得请求重绘");

        let closed = PresenceTransition::new(false, DURATION_STANDARD);
        assert!(!closed.is_mounted(now), "初始收起不得空挂节点");
        assert!((closed.progress(now) - 0.0).abs() < f32::EPSILON);
        assert!(!closed.is_running(now));
    }

    #[test]
    fn presence_opens_from_zero_to_one_and_stays_mounted() {
        let start = Instant::now();
        let mut presence = PresenceTransition::new(false, DURATION_STANDARD);
        presence.set_open(true, start, false);

        // 打开的那一帧就要挂载：否则进度从 0 起跑时根本没有节点可画。
        assert!(presence.is_mounted(start));
        assert!(presence.is_running(start));
        assert!((presence.progress(start) - 0.0).abs() < 0.01);

        let middle = presence.progress(start + step(60));
        assert!(middle > 0.0 && middle < 1.0, "中途进度越界：{middle}");
        // 与 InterruptibleTransition 同一条 ease_out 曲线：前半程先快后慢。
        assert!(middle > 0.5, "缓动曲线必须先快后慢，实际 {middle}");

        assert!((presence.progress(start + DURATION_STANDARD) - 1.0).abs() < f32::EPSILON);
        assert!(presence.is_mounted(start + step(1000)));
        assert!(!presence.is_running(start + DURATION_STANDARD));
    }

    #[test]
    fn presence_keeps_mounted_until_fade_out_finishes() {
        let start = Instant::now();
        let mut presence = PresenceTransition::new(true, DURATION_STANDARD);
        presence.set_open(false, start, false);

        // 关闭瞬间仍在挂载：渐出过程中面板必须继续渲染。
        assert!(presence.is_mounted(start), "渐出未播完前不得卸载");
        assert!(presence.is_running(start));
        let middle = presence.progress(start + step(60));
        assert!(middle > 0.0 && middle < 1.0, "中途进度越界：{middle}");

        let finished = start + DURATION_STANDARD;
        assert!((presence.progress(finished) - 0.0).abs() < f32::EPSILON);
        assert!(!presence.is_mounted(finished), "渐出播完必须卸载");
        assert!(!presence.is_running(finished), "卸载后不得再请求重绘");
    }

    #[test]
    fn presence_reverses_midflight_from_the_sampled_progress() {
        let start = Instant::now();
        let mut presence = PresenceTransition::new(true, DURATION_STANDARD);
        presence.set_open(false, start, false);

        // 渐出到一半再次点开：必须从当前采样值折返，不能跳回 0 或 1。
        let interrupt_at = start + step(60);
        let sampled = presence.progress(interrupt_at);
        presence.set_open(true, interrupt_at, false);

        assert!(
            (presence.progress(interrupt_at) - sampled).abs() < f32::EPSILON,
            "折返瞬间不得跳变"
        );
        assert!(presence.is_running(interrupt_at));
        assert!(presence.is_mounted(interrupt_at));
        assert!(
            (presence.progress(interrupt_at + DURATION_STANDARD) - 1.0).abs() < f32::EPSILON,
            "折返后必须准确收敛到展开态"
        );
    }

    #[test]
    fn presence_closing_during_opening_returns_to_unmounted() {
        // 打开到一半立刻关闭：从采样值回落，播完后卸载。
        let start = Instant::now();
        let mut presence = PresenceTransition::new(false, DURATION_STANDARD);
        presence.set_open(true, start, false);

        let interrupt_at = start + step(50);
        let sampled = presence.progress(interrupt_at);
        presence.set_open(false, interrupt_at, false);
        assert!((presence.progress(interrupt_at) - sampled).abs() < f32::EPSILON);

        let finished = interrupt_at + DURATION_STANDARD;
        assert!((presence.progress(finished) - 0.0).abs() < f32::EPSILON);
        assert!(!presence.is_mounted(finished));
        assert!(!presence.is_running(finished));
    }

    #[test]
    fn presence_repeating_the_same_target_does_not_replay() {
        let start = Instant::now();
        let mut presence = PresenceTransition::new(false, DURATION_STANDARD);
        presence.set_open(true, start, false);

        // 每帧都会调用 set_open：目标没变时绝不能重播或改起点。
        let halfway = start + step(60);
        let sampled = presence.progress(halfway);
        presence.set_open(true, halfway, false);
        assert!((presence.progress(halfway) - sampled).abs() < f32::EPSILON);
        assert!(!presence.is_running(start + DURATION_STANDARD));
    }

    #[test]
    fn presence_reduce_motion_snaps_without_scheduling() {
        let now = Instant::now();

        let mut presence = PresenceTransition::new(false, DURATION_STANDARD);
        presence.set_open(true, now, true);
        assert!((presence.progress(now) - 1.0).abs() < f32::EPSILON);
        assert!(presence.is_mounted(now));
        assert!(!presence.is_running(now), "减弱动态效果时不得请求重绘");

        let mut presence = PresenceTransition::new(true, DURATION_STANDARD);
        presence.set_open(false, now, true);
        assert!((presence.progress(now) - 0.0).abs() < f32::EPSILON);
        assert!(!presence.is_mounted(now), "瞬切收起必须立即卸载");
        assert!(!presence.is_running(now));

        // 渐出途中打开「减弱动态效果」：立即落到目标并停止调度。
        let mut presence = PresenceTransition::new(true, DURATION_STANDARD);
        presence.set_open(false, now, false);
        assert!(presence.is_running(now));
        presence.set_open(false, now + step(16), true);
        assert!((presence.progress(now + step(16)) - 0.0).abs() < f32::EPSILON);
        assert!(!presence.is_mounted(now + step(16)));
        assert!(!presence.is_running(now + step(16)));
    }

    #[test]
    fn presence_helpers_map_progress_to_opacity_and_offset() {
        // 透明度：进度即透明度，越界输入被夹紧。
        assert!((presence_opacity(0.0) - 0.0).abs() < f32::EPSILON);
        assert!((presence_opacity(0.5) - 0.5).abs() < f32::EPSILON);
        assert!((presence_opacity(1.0) - 1.0).abs() < f32::EPSILON);
        assert!((presence_opacity(-1.0) - 0.0).abs() < f32::EPSILON);
        assert!((presence_opacity(2.0) - 1.0).abs() < f32::EPSILON);

        // 位移：6px → 0，渐入与渐出共用同一条曲线（对称）。
        assert_eq!(PRESENCE_OFFSET, 6.0);
        assert!((presence_offset(0.0).as_f32() - PRESENCE_OFFSET).abs() < f32::EPSILON);
        assert!((presence_offset(0.5).as_f32() - PRESENCE_OFFSET / 2.0).abs() < f32::EPSILON);
        assert!(presence_offset(1.0).as_f32().abs() < f32::EPSILON);
        assert!((presence_offset(-3.0).as_f32() - PRESENCE_OFFSET).abs() < f32::EPSILON);
        assert!(presence_offset(3.0).as_f32().abs() < f32::EPSILON);
    }

    #[test]
    fn directional_offsets_encode_layer_direction() {
        assert_eq!(DIRECTION_OFFSET, 12.0);

        // Up 只做垂直上浮（复用 enter_offset），没有水平位移。
        assert!(directional_offset(MotionDirection::Up, 0.0).as_f32().abs() < f32::EPSILON);
        assert!(directional_offset(MotionDirection::Up, 0.5).as_f32().abs() < f32::EPSILON);

        // Forward 自右侧推入：+12 → +6 → 0。
        assert!(
            (directional_offset(MotionDirection::Forward, 0.0).as_f32() - DIRECTION_OFFSET).abs()
                < f32::EPSILON
        );
        assert!(
            (directional_offset(MotionDirection::Forward, 0.5).as_f32() - DIRECTION_OFFSET / 2.0)
                .abs()
                < f32::EPSILON
        );
        assert!(
            directional_offset(MotionDirection::Forward, 1.0)
                .as_f32()
                .abs()
                < f32::EPSILON
        );

        // Backward 自左侧回退：-12 → -6 → 0。
        assert!(
            (directional_offset(MotionDirection::Backward, 0.0).as_f32() + DIRECTION_OFFSET).abs()
                < f32::EPSILON
        );
        assert!(
            directional_offset(MotionDirection::Backward, 1.0)
                .as_f32()
                .abs()
                < f32::EPSILON
        );

        // 越界输入夹紧，不能把内容推飞。
        assert!(
            directional_offset(MotionDirection::Forward, 2.0)
                .as_f32()
                .abs()
                < f32::EPSILON
        );
        assert!(
            (directional_offset(MotionDirection::Forward, -1.0).as_f32() - DIRECTION_OFFSET).abs()
                < f32::EPSILON
        );

        // Kettu peek-in：自左侧 8px 滑入；覆盖面板：自右侧 16px 推入。
        assert_eq!(PEEK_OFFSET, 8.0);
        assert_eq!(OVERLAY_OFFSET, 16.0);
        assert!(
            (directional_offset(MotionDirection::Left, 0.0).as_f32() + PEEK_OFFSET).abs()
                < f32::EPSILON
        );
        assert!(
            directional_offset(MotionDirection::Left, 1.0)
                .as_f32()
                .abs()
                < f32::EPSILON
        );
        assert!(
            (directional_offset(MotionDirection::Right, 0.0).as_f32() - OVERLAY_OFFSET).abs()
                < f32::EPSILON
        );
        assert!(
            (directional_offset(MotionDirection::Right, 0.5).as_f32() - OVERLAY_OFFSET / 2.0).abs()
                < f32::EPSILON
        );
        assert!(
            directional_offset(MotionDirection::Right, 1.0)
                .as_f32()
                .abs()
                < f32::EPSILON
        );
    }

    #[test]
    fn kettu_duration_and_easing_tokens_match_the_reference() {
        assert_eq!(DURATION_RISE, Duration::from_millis(220));
        assert_eq!(DURATION_GLIDE, Duration::from_millis(180));
        assert_eq!(DURATION_POP, Duration::from_millis(300));
        assert_eq!(DURATION_PRESS, Duration::from_millis(100));
        assert_eq!(RISE_OFFSET, 8.0);
        assert_eq!(PRESS_SCALE, 0.9);
        assert_eq!(POP_SCALE_FROM, 0.88);
        assert_eq!(POP_SCALE_OVERSHOOT, 1.04);
        assert_eq!(POP_OVERSHOOT_AT, 0.6);
        assert!(DURATION_PRESS <= DURATION_MICRO);
        assert!(DURATION_STANDARD <= DURATION_RISE);
        assert!(DURATION_GLIDE <= DURATION_SPATIAL);

        for curve in [ease_out_quint, ease_out_expo, ease_fold] {
            assert!(curve(0.0).abs() < f32::EPSILON);
            assert!((curve(1.0) - 1.0).abs() < f32::EPSILON);
            assert!(curve(0.5) > 0.5, "Kettu 缓动必须先快后慢");
            assert!((curve(-1.0) - 0.0).abs() < f32::EPSILON);
            assert!((curve(3.0) - 1.0).abs() < f32::EPSILON);
        }
        // `--ease-out-expo` 比 `--ease-out-quint` 更急，折叠曲线更柔和。
        assert!(ease_out_expo(0.5) > ease_out_quint(0.5));
        assert!(ease_out_quint(0.5) > ease_fold(0.5));
    }

    #[test]
    fn fade_slide_and_glide_offsets_interpolate_and_clamp() {
        assert_eq!(RISE_OFFSET, 8.0);
        assert!((fade_slide_offset(RISE_OFFSET, 0.0).as_f32() - RISE_OFFSET).abs() < f32::EPSILON);
        assert!(
            (fade_slide_offset(RISE_OFFSET, 0.5).as_f32() - RISE_OFFSET / 2.0).abs() < f32::EPSILON
        );
        assert!(fade_slide_offset(RISE_OFFSET, 1.0).as_f32().abs() < f32::EPSILON);
        assert!(fade_slide_offset(RISE_OFFSET, 2.0).as_f32().abs() < f32::EPSILON);
        assert!((fade_slide_offset(RISE_OFFSET, -1.0).as_f32() - RISE_OFFSET).abs() < f32::EPSILON);

        assert!((glide_slide_offset(-16.0, 0.0).as_f32() + 16.0).abs() < f32::EPSILON);
        assert!((glide_slide_offset(-16.0, 0.5).as_f32() + 8.0).abs() < f32::EPSILON);
        assert!(glide_slide_offset(-16.0, 1.0).as_f32().abs() < f32::EPSILON);
        assert!((glide_slide_offset(-16.0, -2.0).as_f32() + 16.0).abs() < f32::EPSILON);
        assert!(glide_slide_offset(-16.0, 3.0).as_f32().abs() < f32::EPSILON);
    }

    #[test]
    fn press_scale_reaches_the_active_scale_and_returns_to_one() {
        assert!((press_scale(true, 0.0) - 1.0).abs() < f32::EPSILON);
        assert!((press_scale(true, 1.0) - PRESS_SCALE).abs() < f32::EPSILON);
        assert!((press_scale(false, 0.0) - PRESS_SCALE).abs() < f32::EPSILON);
        assert!((press_scale(false, 1.0) - 1.0).abs() < f32::EPSILON);

        let mid_press = press_scale(true, 0.5);
        assert!(mid_press < 1.0 && mid_press > PRESS_SCALE);
        assert!(mid_press < (1.0 + PRESS_SCALE) / 2.0, "按压同样先快后慢");
        assert!((press_scale(true, -1.0) - 1.0).abs() < f32::EPSILON);
        assert!((press_scale(false, 2.0) - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn pop_scale_follows_kettu_anticipation_and_settle() {
        assert!((pop_scale(0.0) - POP_SCALE_FROM).abs() < f32::EPSILON);
        assert!((pop_scale(POP_OVERSHOOT_AT) - POP_SCALE_OVERSHOOT).abs() < 1e-4);
        assert!((pop_scale(1.0) - 1.0).abs() < f32::EPSILON);

        // 前半段升到过冲峰值，后半段回落到 1；始终不会发散。
        let rising = pop_scale(0.3);
        assert!(rising > POP_SCALE_FROM && rising < POP_SCALE_OVERSHOOT);
        let settling = pop_scale(0.8);
        assert!(settling > 1.0 && settling < POP_SCALE_OVERSHOOT);
        assert!((pop_scale(-2.0) - POP_SCALE_FROM).abs() < f32::EPSILON);
        assert!((pop_scale(4.0) - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn scale_transition_interrupts_seamlessly_and_honors_reduce_motion() {
        let start = Instant::now();
        let mut scale = ScaleTransition::new(1.0);
        assert!(!scale.is_running(start));
        assert!((scale.scale_at(start) - 1.0).abs() < f32::EPSILON);

        scale.set_pressed(true, start, false);
        let interrupt_at = start + step(40);
        let sampled = scale.scale_at(interrupt_at);
        assert!(sampled < 1.0 && sampled > PRESS_SCALE);

        // 松手打断：从当前采样值无缝回升，并在 100ms 后精确回到 1.0。
        scale.set_pressed(false, interrupt_at, false);
        assert!((scale.scale_at(interrupt_at) - sampled).abs() < f32::EPSILON);
        assert!(scale.is_running(interrupt_at));
        let after = scale.scale_at(interrupt_at + step(20));
        assert!(after > sampled && after <= 1.0);
        assert!((scale.scale_at(interrupt_at + DURATION_PRESS) - 1.0).abs() < f32::EPSILON);
        assert!(!scale.is_running(interrupt_at + DURATION_PRESS));

        scale.set_pressed(true, interrupt_at + DURATION_PRESS, true);
        assert!((scale.scale_at(interrupt_at + DURATION_PRESS) - PRESS_SCALE).abs() < f32::EPSILON);
        assert!(!scale.is_running(interrupt_at + DURATION_PRESS));
    }

    #[test]
    fn stagger_phase_animation_stays_within_the_budget() {
        // 前 8 项各有延迟，第 9 项起无包装；最后一项在 226ms 内就位。
        for index in 0..STAGGER_LIMIT {
            assert!(stagger_delay(index).is_some());
        }
        assert_eq!(stagger_delay(STAGGER_LIMIT), None);
        let last_delay = stagger_delay(STAGGER_LIMIT - 1).unwrap_or_default();
        assert_eq!(last_delay + DURATION_MICRO, Duration::from_millis(226));
        assert!(last_delay + DURATION_MICRO <= Duration::from_millis(260));
    }

    #[test]
    fn glide_rect_and_opacity_interpolate_all_four_edges() {
        let from = GlideRect::new(0.0, 10.0, 40.0, 20.0);
        let to = GlideRect::new(100.0, 30.0, 80.0, 36.0);
        assert_eq!(glide_rect(from, to, 0.0), from);
        assert_eq!(glide_rect(from, to, 1.0), to);
        assert_eq!(
            glide_rect(from, to, 0.5),
            GlideRect::new(50.0, 20.0, 60.0, 28.0)
        );
        assert_eq!(glide_rect(from, to, -1.0), from);
        assert_eq!(glide_rect(from, to, 9.0), to);
        assert!((glide_opacity(0.0, 1.0, 0.25) - 0.25).abs() < f32::EPSILON);
        assert!((glide_opacity(1.0, 0.0, 2.0) - 0.0).abs() < f32::EPSILON);
    }

    #[test]
    fn glide_transition_moves_between_rows_and_fades_out_at_the_last_position() {
        let start = Instant::now();
        let row_a = GlideRect::new(0.0, 0.0, 200.0, 32.0);
        let row_b = GlideRect::new(0.0, 36.0, 200.0, 32.0);
        let mut glide = GlideTransition::new(row_a, DURATION_GLIDE);
        assert!(!glide.is_visible());
        assert!(!glide.is_running(start));

        glide.retarget(row_a, true, start, false);
        assert!(glide.is_visible());
        assert!(glide.is_running(start));
        assert!((glide.opacity_at(start) - 0.0).abs() < f32::EPSILON);
        let mid = glide.opacity_at(start + step(60));
        assert!(mid > 0.0 && mid < 1.0);
        assert_eq!(glide.rect_at(start + DURATION_GLIDE), row_a);
        assert!(!glide.is_running(start + DURATION_GLIDE));

        // 指针移到下一行：从当前几何无缝滑向新行。
        let move_at = start + DURATION_GLIDE;
        glide.retarget(row_b, true, move_at, false);
        let halfway = glide.rect_at(move_at + step(40));
        assert!(halfway.y > row_a.y && halfway.y < row_b.y);
        assert!((glide.opacity_at(move_at + step(40)) - 1.0).abs() < f32::EPSILON);

        // 离开列表：只淡出透明度，几何停在 row_b（Kettu fadeOut 语义）。
        let leave_at = move_at + DURATION_GLIDE;
        glide.retarget(row_b, false, leave_at, false);
        assert_eq!(glide.rect_at(leave_at + step(40)), row_b);
        let fading = glide.opacity_at(leave_at + step(40));
        assert!(fading > 0.0 && fading < 1.0);
        assert!((glide.opacity_at(leave_at + DURATION_GLIDE) - 0.0).abs() < f32::EPSILON);
        assert!(!glide.is_visible());
        assert!(!glide.is_running(leave_at + DURATION_GLIDE));
    }

    #[test]
    fn glide_transition_reverses_midflight_and_snaps_on_reduce_motion() {
        let start = Instant::now();
        let row_a = GlideRect::new(0.0, 0.0, 200.0, 32.0);
        let row_b = GlideRect::new(0.0, 36.0, 200.0, 32.0);
        let mut glide = GlideTransition::new(row_a, DURATION_GLIDE);
        glide.retarget(row_a, true, start, false);

        // 指针先移到 row_b，再在途中折返到 row_a。
        let switch_at = start + DURATION_GLIDE;
        glide.retarget(row_b, true, switch_at, false);
        let interrupt_at = switch_at + step(30);
        let sampled = glide.rect_at(interrupt_at);
        assert!(sampled.y > row_a.y && sampled.y < row_b.y);

        // 途中折返：不能跳回 row_a 或跳到 row_b。
        glide.retarget(row_a, true, interrupt_at, false);
        assert_eq!(glide.rect_at(interrupt_at), sampled);
        assert_eq!(glide.rect_at(interrupt_at + DURATION_GLIDE), row_a);
        assert!(!glide.is_running(interrupt_at + DURATION_GLIDE));

        // 重复目标不重播。
        glide.retarget(row_a, true, interrupt_at + DURATION_GLIDE, false);
        assert!(!glide.is_running(interrupt_at + DURATION_GLIDE));

        // reduce_motion：瞬移到目标且立即停帧。
        glide.retarget(row_b, true, interrupt_at + DURATION_GLIDE, true);
        assert_eq!(glide.rect_at(interrupt_at + DURATION_GLIDE), row_b);
        assert!((glide.opacity_at(interrupt_at + DURATION_GLIDE) - 1.0).abs() < f32::EPSILON);
        assert!(!glide.is_running(interrupt_at + DURATION_GLIDE));
    }

    #[test]
    fn kettu_extended_duration_tokens_and_easing_curves_match_the_reference() {
        assert_eq!(DURATION_XS, Duration::from_millis(120));
        assert_eq!(DURATION_FAST, Duration::from_millis(150));
        assert_eq!(DURATION_BASE, Duration::from_millis(180));
        assert_eq!(DURATION_FRAME_RISE, Duration::from_millis(200));
        assert_eq!(DURATION_LG, Duration::from_millis(260));
        assert_eq!(DURATION_THUMB, Duration::from_millis(280));
        assert_eq!(DURATION_OPEN, Duration::from_millis(320));
        assert_eq!(DURATION_PULSE_ATTENTION, Duration::from_millis(650));
        assert_eq!(DURATION_PULSE_REVEAL, Duration::from_millis(950));
        assert!(DURATION_XS < DURATION_FAST);
        assert!(DURATION_FAST < DURATION_BASE);
        assert!(DURATION_BASE < DURATION_FRAME_RISE);
        assert!(DURATION_LG < DURATION_THUMB);
        assert!(DURATION_THUMB < DURATION_OPEN);

        for curve in [
            ease_standard,
            ease_out_quart,
            ease_out_quint,
            ease_out_expo,
            ease_fold,
            ease_segment,
            ease_picker_glide,
            ease_css,
        ] {
            assert!(curve(0.0).abs() < 1e-4);
            assert!((curve(1.0) - 1.0).abs() < 1e-4);
            assert!(curve(0.5) > 0.5, "Kettu 缓动必须先快后慢");
            assert!(curve(-1.0).abs() < 1e-4);
            assert!((curve(3.0) - 1.0).abs() < 1e-4);
        }
        // 更陡的曲线在同一进度上走得更远。
        assert!(ease_out_expo(0.3) > ease_standard(0.3));
    }

    #[test]
    fn popover_offset_and_pulse_opacity_are_bounded() {
        assert_eq!(popover_offset(4.0, 0.0).as_f32(), 4.0);
        assert_eq!(popover_offset(4.0, 0.5).as_f32(), 2.0);
        assert_eq!(popover_offset(4.0, 1.0).as_f32(), 0.0);
        assert_eq!(popover_offset(4.0, -1.0).as_f32(), 4.0);
        assert_eq!(popover_offset(4.0, 3.0).as_f32(), 0.0);

        // Kettu `kettu-reveal-pulse`：0 → 1（18%）→ 0.9（42%）→ 0。
        assert!(pulse_opacity(0.0).abs() < f32::EPSILON);
        assert!((pulse_opacity(0.18) - 1.0).abs() < 1e-4);
        assert!((pulse_opacity(0.42) - 0.9).abs() < 1e-4);
        assert!(pulse_opacity(1.0).abs() < f32::EPSILON);
        assert!(pulse_opacity(-1.0).abs() < f32::EPSILON);
        assert!(pulse_opacity(2.0).abs() < f32::EPSILON);
        assert!(pulse_opacity(0.1) > 0.0 && pulse_opacity(0.1) <= 1.0);
        assert!(pulse_opacity(0.7) > 0.0 && pulse_opacity(0.7) < 0.9);
        // 有限一轮：结尾收敛到 0，不残留可见度。
        assert!(pulse_opacity(0.99) < 0.01);
    }

    #[test]
    fn fold_helpers_and_transition_interpolate_and_reverse() {
        assert_eq!(fold_height(0.0, 120.0, 0.0), 0.0);
        assert_eq!(fold_height(0.0, 120.0, 0.5), 60.0);
        assert_eq!(fold_height(0.0, 120.0, 1.0), 120.0);
        assert_eq!(fold_height(0.0, 120.0, 2.0), 120.0);

        // 透明度在切换瞬间起步，180ms 内走 CSS ease；展开与收起是同一曲线的对称补。
        assert!(fold_content_opacity(0.0, 1.0, 0.0).abs() < f32::EPSILON);
        assert!((fold_content_opacity(0.0, 1.0, 1.0) - 1.0).abs() < 1e-4);
        assert!((fold_content_opacity(1.0, 0.0, 0.0) - 1.0).abs() < f32::EPSILON);
        assert!(fold_content_opacity(1.0, 0.0, 1.0).abs() < 1e-4);
        let half = fold_content_opacity(0.0, 1.0, 0.5);
        assert!(half > 0.0 && half < 1.0);
        assert!((fold_content_opacity(1.0, 0.0, 0.5) - (1.0 - half)).abs() < 1e-5);

        let start = Instant::now();
        let mut fold = FoldTransition::new(120.0, true);
        assert!((fold.height_at(start) - 0.0).abs() < f32::EPSILON);
        assert!(fold.content_opacity(start).abs() < f32::EPSILON);
        assert!(!fold.is_running(start));

        // 展开：透明度在切换瞬间就开始淡入（180ms 到位），高度 320ms 滑行。
        fold.set_collapsed(false, start, false);
        assert!(fold.is_running(start));
        assert!(fold.content_opacity(start + step(90)) > 0.0);
        assert!((fold.content_opacity(start + DURATION_BASE) - 1.0).abs() < 1e-4);
        assert!(
            fold.is_running(start + DURATION_BASE),
            "透明度到位时高度仍在滑行"
        );
        let mid = fold.height_at(start + step(160));
        assert!(mid > 0.0 && mid < 120.0, "中途高度越界：{mid}");
        assert!((fold.height_at(start + DURATION_OPEN) - 120.0).abs() < f32::EPSILON);
        assert!(!fold.is_running(start + DURATION_OPEN));

        // 重复目标不重播。
        fold.set_collapsed(false, start + DURATION_OPEN, false);
        assert!(!fold.is_running(start + DURATION_OPEN));

        // 收起：透明度立刻开始淡出，不是推迟到最后 180ms。
        let collapse = start + DURATION_OPEN;
        fold.set_collapsed(true, collapse, false);
        assert!((fold.content_opacity(collapse) - 1.0).abs() < 1e-4);
        let fade90 = fold.content_opacity(collapse + step(90));
        assert!(
            fade90 > 0.0 && fade90 < 1.0,
            "收起起跑后透明度应已下降：{fade90}"
        );
        assert!(fold.content_opacity(collapse + DURATION_BASE).abs() < 1e-4);

        // 收起途中折返：高度与透明度都从当前采样接住，不跳变。
        let interrupt = collapse + step(90);
        let sampled_height = fold.height_at(interrupt);
        let sampled_opacity = fold.content_opacity(interrupt);
        assert!(sampled_opacity > 0.0 && sampled_opacity < 1.0);
        fold.set_collapsed(false, interrupt, false);
        assert!((fold.height_at(interrupt) - sampled_height).abs() < f32::EPSILON);
        assert!((fold.content_opacity(interrupt) - sampled_opacity).abs() < f32::EPSILON);
        assert!(fold.content_opacity(interrupt + step(16)) > sampled_opacity);
        assert!((fold.content_opacity(interrupt + DURATION_BASE) - 1.0).abs() < 1e-4);
        assert!((fold.height_at(interrupt + DURATION_OPEN) - 120.0).abs() < f32::EPSILON);

        // 展开途中再折返收起：透明度同样连续，落到 0。
        let again = interrupt + step(80);
        let turned = fold.content_opacity(again);
        assert!(turned > 0.0 && turned < 1.0);
        fold.set_collapsed(true, again, false);
        assert!((fold.content_opacity(again) - turned).abs() < f32::EPSILON);
        assert!(fold.content_opacity(again + step(80)) < turned);
        assert!(fold.content_opacity(again + DURATION_BASE).abs() < 1e-4);
        assert!(fold.height_at(again + DURATION_OPEN).abs() < f32::EPSILON);
        assert!(fold.content_opacity(again + DURATION_OPEN).abs() < f32::EPSILON);
        assert!(!fold.is_running(again + DURATION_OPEN));

        // reduce_motion：瞬切并停止调度。
        fold.set_collapsed(false, again + DURATION_OPEN, true);
        assert!((fold.height_at(again + DURATION_OPEN) - 120.0).abs() < f32::EPSILON);
        assert!((fold.content_opacity(again + DURATION_OPEN) - 1.0).abs() < f32::EPSILON);
        assert!(!fold.is_running(again + DURATION_OPEN));
    }

    #[test]
    fn starline_burst_samples_are_finite_and_bounded() {
        // kstar-pop：0.6 → 1.4（38%）→ 0.92（70%）→ 1.0，过冲峰值在 38% 附近。
        assert!((star_pop_scale(0.0) - 0.6).abs() < 1e-4);
        assert!((star_pop_scale(0.38) - 1.4).abs() < 1e-4);
        assert!((star_pop_scale(0.70) - 0.92).abs() < 1e-4);
        assert!((star_pop_scale(1.0) - 1.0).abs() < f32::EPSILON);
        assert!((star_pop_scale(-1.0) - 0.6).abs() < 1e-4);
        assert!((star_pop_scale(4.0) - 1.0).abs() < f32::EPSILON);
        for step in 0..=20 {
            let value = star_pop_scale(step as f32 / 20.0);
            assert!(
                (0.6 - 1e-4..=1.4 + 1e-4).contains(&value),
                "pop 越界：{value}"
            );
        }

        // kstar-fly：前 65% 保持可见，尾段淡出到 0。
        assert_eq!(star_fly_opacity(0.0), 1.0);
        assert_eq!(star_fly_opacity(0.65), 1.0);
        assert!(star_fly_opacity(0.8) > 0.0 && star_fly_opacity(0.8) < 1.0);
        assert!(star_fly_opacity(1.0).abs() < f32::EPSILON);
        assert_eq!(star_fly_opacity(-1.0), 1.0);
        assert!(star_fly_opacity(9.0).abs() < f32::EPSILON);

        // kstar-ring：0.3 → 2.1 扩散，0.6 → 0 淡出。
        let (scale, opacity) = star_ring_sample(0.0);
        assert!((scale - 0.3).abs() < 1e-4);
        assert!((opacity - 0.6).abs() < 1e-4);
        let (scale, opacity) = star_ring_sample(1.0);
        assert!((scale - 2.1).abs() < 1e-4);
        assert!(opacity.abs() < f32::EPSILON);
        let (mid_scale, mid_opacity) = star_ring_sample(0.5);
        assert!(mid_scale > 0.3 && mid_scale < 2.1);
        assert!(mid_opacity > 0.0 && mid_opacity < 0.6);
    }

    #[test]
    fn queue_fanout_and_menu_morph_tokens_match_kettu() {
        assert_eq!(QUEUE_CARD_STAGGER, Duration::from_millis(90));
        assert_eq!(QUEUE_FANOUT_OFFSET, 10.0);
        assert_eq!(QUEUE_FANOUT_INSET, 12.0);
        assert_eq!(CARD_ENTER_INSET, 10.0);
        assert_eq!(DURATION_STAR_POP, Duration::from_millis(560));
        assert_eq!(DURATION_STAR_FLY, Duration::from_millis(680));
        assert_eq!(DURATION_STAR_RING, Duration::from_millis(620));
        assert!(DURATION_STAR_POP < DURATION_STAR_FLY);
        assert!(DURATION_OPEN >= DURATION_LG);
    }

    #[test]
    fn parses_macos_reduce_motion_flag() {
        use super::parse_macos_reduce_motion;
        assert!(parse_macos_reduce_motion("1\n"));
        assert!(parse_macos_reduce_motion("true"));
        assert!(parse_macos_reduce_motion("YES"));
        assert!(!parse_macos_reduce_motion("0\n"));
        assert!(!parse_macos_reduce_motion("false"));
        assert!(!parse_macos_reduce_motion(""));
        assert!(!parse_macos_reduce_motion("unknown"));
    }

    #[test]
    fn floating_board_glide_staggers_open_close_and_reverses_smoothly() {
        use super::{
            FloatingBoardGlide, FLOATING_BOARD_GLIDE_MS, FLOATING_CARD_GLIDE_MS,
            FLOATING_CARD_STAGGER_MS,
        };
        assert_eq!(FLOATING_BOARD_GLIDE_MS, Duration::from_millis(420));
        assert_eq!(FLOATING_CARD_GLIDE_MS, Duration::from_millis(300));
        assert_eq!(FLOATING_CARD_STAGGER_MS, Duration::from_millis(35));

        let t0 = Instant::now();
        let mut glide = FloatingBoardGlide::new(false);
        glide.sync(false, Some("s1"), t0, false);
        assert!(!glide.sample(t0).mounted);

        // 打开：自上而下交错（0 / 35 / 70ms）。
        glide.sync(true, Some("s1"), t0, false);
        let mid_open = glide.sample(t0 + Duration::from_millis(100));
        assert!(mid_open.running && mid_open.mounted);
        assert!(mid_open.card_pos[0] > mid_open.card_pos[1]);
        assert!(mid_open.card_pos[1] > mid_open.card_pos[2]);
        assert!((mid_open.wrapper_open - mid_open.card_pos[0]).abs() < 1e-5);

        // 途中反向关闭：从当前采样值无缝折返，自下而上退场（终端先动、项目最后）。
        let t_rev = t0 + Duration::from_millis(120);
        let before_rev = glide.sample(t_rev);
        glide.sync(false, Some("s1"), t_rev, false);
        let after_rev = glide.sample(t_rev);
        for i in 0..3 {
            assert!((after_rev.card_pos[i] - before_rev.card_pos[i]).abs() < 1e-4);
            assert!((after_rev.card_opacity[i] - before_rev.card_opacity[i]).abs() < 1e-4);
        }
        let end_close = glide.sample(t_rev + FLOATING_BOARD_GLIDE_MS);
        assert!(!end_close.running && !end_close.mounted);
        assert_eq!(end_close.card_pos, [0.0, 0.0, 0.0]);

        // 完全展开后关闭：自下而上交错退场。
        let t2 = t_rev + FLOATING_BOARD_GLIDE_MS;
        glide.sync(true, Some("s1"), t2, false);
        let t_open_done = t2 + FLOATING_BOARD_GLIDE_MS;
        assert!(!glide.sample(t_open_done).running);
        glide.sync(false, Some("s1"), t_open_done, false);
        let mid_close = glide.sample(t_open_done + Duration::from_millis(100));
        assert!(mid_close.running && mid_close.mounted);
        assert!(mid_close.card_pos[0] > mid_close.card_pos[1]);
        assert!(mid_close.card_pos[1] > mid_close.card_pos[2]);

        // 切换会话跳过滑移，直接落位。
        glide.sync(
            false,
            Some("s2"),
            t_open_done + Duration::from_millis(100),
            false,
        );
        let switched = glide.sample(t_open_done + Duration::from_millis(100));
        assert!(!switched.running && !switched.mounted);

        // reduce_motion 下瞬切，不调度动画帧。
        glide.sync(
            true,
            Some("s2"),
            t_open_done + Duration::from_millis(200),
            true,
        );
        let reduced = glide.sample(t_open_done + Duration::from_millis(200));
        assert!(!reduced.running && reduced.mounted);
        assert_eq!(reduced.card_pos, [1.0, 1.0, 1.0]);
    }
}
