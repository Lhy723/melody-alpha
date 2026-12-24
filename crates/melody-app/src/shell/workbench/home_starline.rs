//! Kettu StarLine 在首页问候语旁的有限入场（Kettu `features/github-star/*`，A29）。
//!
//! 本仓库没有 GitHub star 存储，也没有一个值得让用户去点的仓库页，所以这里只复刻
//! Kettu 的**星标图形与一次性爆开**：星标 560ms 过冲弹入（`kstar-pop`），10 个粒子
//! （圆点 + 小星，按 18ms 错峰）向外飞散 680ms（`kstar-fly`），光环 620ms 扩散淡出
//! （`kstar-ring`）。
//!
//! 只在进入一个首页会话（入场代次变化）时播一轮；`reduce_motion == true` 时只渲染
//! 静态星标，不创建任何动画元素，也不请求下一帧。

use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::*;

use super::view::{probe, Palette};
use crate::motion::{
    ease_standard, star_fly_opacity, star_pop_scale, star_ring_sample, transition_id,
    DURATION_STAR_FLY, DURATION_STAR_POP, DURATION_STAR_RING,
};

/// 星标静止尺寸（px）。
const STAR_SIZE: f32 = 14.0;
/// 星标锚点直径（光环按它缩放）。
pub(super) const STARLINE_ANCHOR: f32 = 22.0;
/// 粒子数量（Kettu `PARTICLES.length`）。
pub(super) const STARLINE_PARTICLES: usize = 10;
/// 粒子起始半径（Kettu `translateY(-4px)`，px）。
const PARTICLE_START_RADIUS: f32 = 4.0;
/// 粒子飞散曲线（Kettu `cubic-bezier(0.2, 0.7, 0.3, 1)` 的近似，取 `--ease-standard`）。
fn fly_easing(delta: f32) -> f32 {
    ease_standard(delta)
}

/// 一个粒子的几何（逐项对照 Kettu `PARTICLES` 表）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Particle {
    /// 方向角（度）：0° 朝上，顺时针。
    pub(super) angle_deg: f32,
    /// 终点半径（px）：奇数位 15、偶数位 21。
    pub(super) radius: f32,
    /// 尺寸（px）：每 3 个为 7 / 4 / 5。
    pub(super) size: f32,
    /// 星形粒子（每 3 个一颗星）。
    pub(super) star: bool,
    /// 用强调色（奇数位）。
    pub(super) accent: bool,
    /// 错峰延迟（ms）：`(i % 4) * 18`。
    pub(super) delay_ms: u64,
}

/// 第 `index` 个粒子的参数（与 Kettu `star-button.tsx` 的 `PARTICLES` 一一对应）。
pub(super) fn particle(index: usize) -> Particle {
    let i = index as f32;
    Particle {
        angle_deg: i * 36.0 + if index % 2 == 1 { 10.0 } else { -6.0 },
        radius: if index % 2 == 1 { 15.0 } else { 21.0 },
        size: match index % 3 {
            0 => 7.0,
            1 => 4.0,
            _ => 5.0,
        },
        star: index.is_multiple_of(3),
        accent: index % 2 == 1,
        delay_ms: (index % 4) as u64 * 18,
    }
}

/// 粒子在进度 `travelled`（0 = 起点，1 = 终点）上的绘制偏移 `(dx, dy)`，
/// 以锚点中心为原点；Kettu 的 `rotate(a) translateY(-r)` 即 `(sin a·r, -cos a·r)`。
pub(super) fn particle_offset(particle: &Particle, travelled: f32) -> (f32, f32) {
    let t = travelled.clamp(0.0, 1.0);
    let radius = PARTICLE_START_RADIUS + (particle.radius - PARTICLE_START_RADIUS) * t;
    let rad = particle.angle_deg.to_radians();
    (rad.sin() * radius, -rad.cos() * radius)
}

/// 粒子的尺寸随飞散从 0.5 倍长到 1 倍（Kettu `scale(0.5) → scale(1)`）。
pub(super) fn particle_size(particle: &Particle, travelled: f32) -> f32 {
    particle.size * (0.5 + 0.5 * travelled.clamp(0.0, 1.0))
}

/// 问候语旁的 StarLine：静态星标，`motion == true` 时附带一轮爆开。
pub(super) fn render_home_starline(generation: u64, motion: bool, palette: &Palette) -> AnyElement {
    let Palette {
        primary, accent, ..
    } = *palette;
    let center = STARLINE_ANCHOR / 2.0;

    let mut anchor = probe(
        div()
            .id("wb-starline")
            .relative()
            .flex_shrink_0()
            .size(px(STARLINE_ANCHOR))
            .flex()
            .items_center()
            .justify_center(),
        "wb-starline",
    );

    if motion {
        // 光环：22px × (0.3 → 2.1)，透明度 0.6 → 0。
        anchor = anchor.child(
            div()
                .absolute()
                .rounded(px(999.))
                .border_1()
                .border_color(primary)
                .with_animation(
                    transition_id("wb-starline-ring", "", generation),
                    Animation::new(DURATION_STAR_RING).with_easing(ease_standard),
                    move |this, delta| {
                        let (scale, opacity) = star_ring_sample(delta);
                        let size = px(STARLINE_ANCHOR * scale);
                        this.left(px(center - size.as_f32() / 2.0))
                            .top(px(center - size.as_f32() / 2.0))
                            .w(size)
                            .h(size)
                            .opacity(opacity)
                    },
                ),
        );

        for index in 0..STARLINE_PARTICLES {
            let p = particle(index);
            let color = if p.accent { accent } else { primary };
            let delay = Duration::from_millis(p.delay_ms);
            // Kettu 的 `--d: (i % 4) * 18ms` 对第 0/4/8 个粒子是 0ms：GPUI 的动画
            // 进度是 `elapsed / duration`，零时长会算出 0/0 = NaN 并触发 gpui-pre
            // 的 `debug_assert!(delta.is_finite())`。零延迟就不压等待段，直接播飞散。
            let has_delay = !delay.is_zero();
            let mut animations = Vec::with_capacity(2);
            if has_delay {
                animations.push(Animation::new(delay));
            }
            animations.push(Animation::new(DURATION_STAR_FLY).with_easing(fly_easing));
            let id = transition_id("wb-starline-particle", &index.to_string(), generation);
            let flash: AnyElement = if p.star {
                Icon::new(IconName::Star)
                    .absolute()
                    .text_color(color)
                    .with_animations(id, animations, move |this, animation_ix, delta| {
                        let (dx, dy, size, opacity) =
                            particle_frame(&p, has_delay, animation_ix, delta);
                        this.left(px(center + dx - size.as_f32() / 2.0))
                            .top(px(center + dy - size.as_f32() / 2.0))
                            .w(size)
                            .h(size)
                            .opacity(opacity)
                    })
                    .into_any_element()
            } else {
                div()
                    .absolute()
                    .rounded(px(999.))
                    .bg(color)
                    .with_animations(id, animations, move |this, animation_ix, delta| {
                        let (dx, dy, size, opacity) =
                            particle_frame(&p, has_delay, animation_ix, delta);
                        this.left(px(center + dx - size.as_f32() / 2.0))
                            .top(px(center + dy - size.as_f32() / 2.0))
                            .w(size)
                            .h(size)
                            .opacity(opacity)
                    })
                    .into_any_element()
            };
            anchor = anchor.child(flash);
        }
    }

    let star: AnyElement = if motion {
        // `kstar-pop`：小图标，通过尺寸实现 0.6 → 1.4 → 0.92 → 1.0 的过冲弹入。
        Icon::new(IconName::Star)
            .text_color(primary)
            .with_animation(
                transition_id("wb-starline-star", "", generation),
                Animation::new(DURATION_STAR_POP),
                |this, delta| {
                    let size = px(STAR_SIZE * star_pop_scale(delta));
                    this.w(size).h(size)
                },
            )
            .into_any_element()
    } else {
        Icon::new(IconName::Star)
            .with_size(px(STAR_SIZE))
            .text_color(primary)
            .into_any_element()
    };

    div().child(anchor.child(star)).into_any_element()
}

/// 每一帧的粒子几何：有延迟段（`has_delay && animation_ix == 0`）时停在起点且
/// 完全透明，飞散段按缓动进度采样位置、尺寸与透明度。
///
/// `has_delay == false`（Kettu 里 `--d: 0ms` 的粒子）时 `animation_ix == 0` 就是
/// 飞散动画本身，不能当成等待段。
fn particle_frame(
    p: &Particle,
    has_delay: bool,
    animation_ix: usize,
    delta: f32,
) -> (f32, f32, Pixels, f32) {
    if has_delay && animation_ix == 0 {
        // 等待帧保持非零尺寸：SVG 图标在 0px 尺寸下会被 gpui 的 svg_renderer 拒绝
        // （"can't render at a zero size"），靠透明度 0 隐藏即可。
        let (dx, dy) = particle_offset(p, 0.0);
        (dx, dy, px(particle_size(p, 0.0)), 0.0)
    } else {
        let travelled = fly_easing(delta);
        let (dx, dy) = particle_offset(p, travelled);
        let size = px(particle_size(p, travelled));
        (dx, dy, size, star_fly_opacity(delta))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        particle, particle_frame, particle_offset, particle_size, Particle, STARLINE_ANCHOR,
        STARLINE_PARTICLES,
    };

    #[test]
    fn particle_table_matches_kettu() {
        assert_eq!(STARLINE_PARTICLES, 10);
        assert_eq!(STARLINE_ANCHOR, 22.0);

        let first = particle(0);
        assert_eq!(
            first,
            Particle {
                angle_deg: -6.0,
                radius: 21.0,
                size: 7.0,
                star: true,
                accent: false,
                delay_ms: 0,
            }
        );
        let second = particle(1);
        assert_eq!(
            second,
            Particle {
                angle_deg: 46.0,
                radius: 15.0,
                size: 4.0,
                star: false,
                accent: true,
                delay_ms: 18,
            }
        );
        let third = particle(2);
        assert_eq!(third.size, 5.0);
        assert_eq!(third.delay_ms, 36);
        assert_eq!(particle(3).delay_ms, 54);
        assert_eq!(particle(4).delay_ms, 0, "延迟按 4 项循环");
        // 每 3 个一颗星，奇数位用强调色。
        for index in 0..STARLINE_PARTICLES {
            let p = particle(index);
            assert_eq!(p.star, index % 3 == 0, "第 {index} 项星形判定");
            assert_eq!(p.accent, index % 2 == 1, "第 {index} 项配色判定");
            assert!(p.radius == 15.0 || p.radius == 21.0);
        }
    }

    #[test]
    fn particle_offsets_fly_outward_from_the_anchor() {
        let up = Particle {
            angle_deg: 0.0,
            radius: 21.0,
            size: 5.0,
            star: false,
            accent: false,
            delay_ms: 0,
        };
        // 0° 朝上：起点在 −4px，终点在 −21px，水平不偏移。
        let (dx, dy) = particle_offset(&up, 0.0);
        assert!(dx.abs() < 1e-4);
        assert!((dy + 4.0).abs() < 1e-4);
        let (dx, dy) = particle_offset(&up, 1.0);
        assert!(dx.abs() < 1e-4);
        assert!((dy + 21.0).abs() < 1e-4);

        // 90° 朝右：终点 (+21, 0)。
        let right = Particle {
            angle_deg: 90.0,
            ..up
        };
        let (dx, dy) = particle_offset(&right, 1.0);
        assert!((dx - 21.0).abs() < 1e-4);
        assert!(dy.abs() < 1e-4);

        // 越界进度夹紧，粒子不会飞出表外。
        assert_eq!(particle_offset(&up, 3.0), particle_offset(&up, 1.0));
        assert_eq!(particle_offset(&up, -2.0), particle_offset(&up, 0.0));

        // 尺寸 0.5 → 1 倍。
        let p = particle(0);
        assert!((particle_size(&p, 0.0) - 3.5).abs() < 1e-4);
        assert!((particle_size(&p, 1.0) - 7.0).abs() < 1e-4);
        assert!((particle_size(&p, 2.0) - 7.0).abs() < 1e-4);
    }

    #[test]
    fn zero_delay_particles_skip_the_wait_frame() {
        // 第 0/4/8 个粒子延迟 0ms：没有等待段，`animation_ix == 0` 直接是飞散帧。
        let p = particle(0);
        assert_eq!(p.delay_ms, 0);
        let (_, _, size, opacity) = particle_frame(&p, false, 0, 0.0);
        assert!(
            (size.as_f32() - 3.5).abs() < 1e-4,
            "零延迟首帧应是 0.5 倍尺寸"
        );
        assert!((opacity - 1.0).abs() < f32::EPSILON, "零延迟首帧应可见");

        // 有延迟的粒子：等待段停在起点、完全透明；第二段才是飞散。
        let delayed = particle(1);
        assert!(delayed.delay_ms > 0);
        let (_, _, size, opacity) = particle_frame(&delayed, true, 0, 0.5);
        assert!(
            (size.as_f32() - delayed.size * 0.5).abs() < 1e-4,
            "等待段保持非零起始尺寸，避免 SVG 零尺寸渲染报错"
        );
        assert!(opacity.abs() < f32::EPSILON, "等待段完全透明");
        let (_, _, size, opacity) = particle_frame(&delayed, true, 1, 0.0);
        assert!((size.as_f32() - delayed.size * 0.5).abs() < 1e-4);
        assert!((opacity - 1.0).abs() < f32::EPSILON);
    }
}
