//! 统一动效底座：时长阶梯、缓动曲线、可打断状态机与入场原语。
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

/// 错峰入场的步长：第 `index` 项比前一项晚这么多入场。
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

/// 第 `index` 项的错峰延迟；超出前 [`STAGGER_LIMIT`] 项时返回 `None`（直接就位）。
///
/// 纯函数，方便单测断言「只有前 8 项被错峰」这条规范。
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

/// 轻量错峰入场：前 [`STAGGER_LIMIT`] 项按 [`STAGGER_STEP`] 依次晚到 18ms 淡入。
///
/// 只动 `opacity`（没有位移），因此不会每帧触发大面积重排；第 9 项起直接以
/// `1.0` 就位，长列表的视觉完成时间不会随条目数线性膨胀。
///
/// 关键点：**动画作用在元素自身**（`with_animation` 是布局透明的包装元素），
/// 不给条目套额外 `div`。列表行与网格卡片的 `flex_1` / `min_w` / `max_w`
/// 全都原样生效，网格不会被挤成单列。
///
/// `enabled == false`（`reduce_motion == true`）或 `index >= STAGGER_LIMIT` 时
/// 零开销直接返回原元素。
pub fn staggered_enter<E>(
    id: impl Into<ElementId>,
    index: usize,
    enabled: bool,
    content: E,
) -> AnyElement
where
    E: IntoElement + Styled + 'static,
{
    if !enabled {
        return content.into_any_element();
    }
    let Some(delay) = stagger_delay(index) else {
        return content.into_any_element();
    };

    let total = delay + DURATION_MICRO;
    let delay_secs = delay.as_secs_f32();
    let fade_secs = DURATION_MICRO.as_secs_f32();
    let total_secs = total.as_secs_f32();

    // 用「线性进度 + 手动相位偏移」拼出延迟：gpui 的 `with_animation` 只有
    // 一个总时长，直接给每项不同时长会让缓动曲线跟着变，视觉上快慢不一。
    // 这里把线性时间换算成「扣掉延迟后的本地进度」再套 `ease_out`，
    // 于是每一项都是同一条 100ms 曲线，只是起跑时刻不同。
    let easing = move |delta: f32| {
        let elapsed = delta.clamp(0.0, 1.0) * total_secs;
        ease_out(((elapsed - delay_secs) / fade_secs).clamp(0.0, 1.0))
    };

    content
        .with_animation(
            id,
            Animation::new(total).with_easing(easing),
            |this, delta| this.opacity(enter_opacity(delta)),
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
/// 尺寸吃掉（变成零高）。这里与 [`staggered_enter`] 一样把动画直接施加在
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
        ease_out, enter_offset, enter_opacity, stagger_delay, transition_id,
        InterruptibleTransition, DURATION_MICRO, DURATION_SPATIAL, DURATION_STANDARD, ENTER_OFFSET,
        STAGGER_LIMIT, STAGGER_STEP,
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
}
