//! 统一动效底座：时长阶梯、缓动曲线、可打断状态机、双向显隐与方向性入场原语。
//!
//! 设计规范见 `docs/08-MOTION-SYSTEM-SPEC.md`。这里的原则与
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

use std::time::{Duration, Instant};

use gpui_kit::component::animation::ease_out_cubic;
use gpui_kit::*;

/// 控件微反馈时长（激活指示、反馈横幅、空状态浮现、轻量淡入）。
pub const DURATION_MICRO: Duration = Duration::from_millis(100);
/// 内容区切换时长（主路由、设置子页、侧栏模式、列表 ↔ 网格）。
pub const DURATION_STANDARD: Duration = Duration::from_millis(160);
/// 空间结构变化时长（侧边栏展开/收起、折叠态顶栏衔接）。
pub const DURATION_SPATIAL: Duration = Duration::from_millis(210);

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

/// 错峰入场的步长：第 `index` 项比前一项晚这么多入场。
///
/// 宿主壳层目前不再有列表页，这里保留纯函数与预算断言，供未来视图复用。
#[cfg(test)]
pub const STAGGER_STEP: Duration = Duration::from_millis(18);

/// 施加错峰的最大条目数（第 9 项起直接就位，不做动画）。
///
/// 与 [`STAGGER_STEP`] 一起决定总视觉完成时间：`(8 - 1) * 18ms + 100ms = 226ms`，
/// 落在规范的 260ms 以内，轻快不拖沓。
#[cfg(test)]
pub const STAGGER_LIMIT: usize = 8;

/// 统一缓动曲线：快出慢收，适合所有入场与空间过渡。
pub fn ease_out(delta: f32) -> f32 {
    ease_out_cubic(delta)
}

/// 第 `index` 项的错峰延迟；超出前 [`STAGGER_LIMIT`] 项时返回 `None`（直接就位）。
///
/// 纯函数，方便单测断言「只有前 8 项被错峰」这条规范。
#[cfg(test)]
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
        self.from + (self.to - self.from) * ease_out(progress)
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
}

/// 方向性入场的水平起点（px）。
///
/// `Forward` 从 `+12px` 推入，`Backward` 从 `-12px` 回退，`Up` 不做水平
/// 位移（垂直方向复用 [`enter_offset`]）。纯函数，方便单测方向语义。
pub fn directional_offset(direction: MotionDirection, delta: f32) -> Pixels {
    let remaining = 1.0 - delta.clamp(0.0, 1.0);
    match direction {
        MotionDirection::Up => px(0.0),
        MotionDirection::Forward => px(DIRECTION_OFFSET * remaining),
        MotionDirection::Backward => px(-DIRECTION_OFFSET * remaining),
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
                    MotionDirection::Forward | MotionDirection::Backward => {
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

#[cfg(test)]
mod tests {
    // 说明：这里逐个导入，避免 `use super::*` 把 gpui 的 `test` 属性宏带进来，
    // 遮蔽标准库的 `#[test]`（会报「recursion limit reached」）。
    use std::time::{Duration, Instant};

    use super::{
        directional_offset, ease_out, enter_offset, enter_opacity, presence_offset,
        presence_opacity, stagger_delay, transition_id, InterruptibleTransition, MotionDirection,
        PresenceTransition, DIRECTION_OFFSET, DURATION_MICRO, DURATION_SPATIAL, DURATION_STANDARD,
        ENTER_OFFSET, PRESENCE_OFFSET, STAGGER_LIMIT, STAGGER_STEP,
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
    }
}
