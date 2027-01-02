//! 视图层共用的设计 Token 与基础容器原语。

use gpui_kit::component::{box_shadow, Theme as ComponentTheme};
use gpui_kit::*;

use crate::theme_bridge::{surface_elevated, CAPTION_FONT_SIZE};

/// 极小圆角（微章、行内标签、快捷键帽等）。
#[cfg_attr(not(test), allow(dead_code))]
pub const RADIUS_XS: f32 = 4.0;
/// 小圆角（紧凑按钮、输入微件、图标槽等）。
#[cfg_attr(not(test), allow(dead_code))]
pub const RADIUS_SM: f32 = 6.0;
/// 中圆角（列表项、次级容器、工具栏控件等）。
#[cfg_attr(not(test), allow(dead_code))]
pub const RADIUS_MD: f32 = 8.0;
/// 大圆角（卡片、浮层面板、弹层菜单等）。
#[cfg_attr(not(test), allow(dead_code))]
pub const RADIUS_LG: f32 = 12.0;
/// 卡片/主容器圆角（大号展示卡、模态框等）。
#[cfg_attr(not(test), allow(dead_code))]
pub const RADIUS_CARD: f32 = 14.0;

/// 轻柔阴影：用于按钮悬停、轻度浮起的微件。
#[cfg_attr(not(test), allow(dead_code))]
pub fn elevation_subtle(is_dark: bool) -> Vec<BoxShadow> {
    if is_dark {
        vec![box_shadow(0., 1., 3., 0., black().opacity(0.22))]
    } else {
        vec![box_shadow(0., 1., 2., 0., black().opacity(0.05))]
    }
}

/// 卡片阴影：双层柔影，用于分组卡片与设置块。
#[cfg_attr(not(test), allow(dead_code))]
pub fn elevation_card(is_dark: bool) -> Vec<BoxShadow> {
    if is_dark {
        vec![
            box_shadow(0., 2., 6., 0., black().opacity(0.28)),
            box_shadow(0., 1., 2., 0., black().opacity(0.22)),
        ]
    } else {
        vec![
            box_shadow(0., 2., 8., 0., black().opacity(0.05)),
            box_shadow(0., 1., 2., 0., black().opacity(0.04)),
        ]
    }
}

/// 浮层阴影：用于弹层、下拉面板、悬浮工具条。
#[cfg_attr(not(test), allow(dead_code))]
pub fn elevation_popover(is_dark: bool) -> Vec<BoxShadow> {
    if is_dark {
        vec![
            box_shadow(0., 8., 24., 0., black().opacity(0.36)),
            box_shadow(0., 2., 6., 0., black().opacity(0.24)),
        ]
    } else {
        vec![
            box_shadow(0., 8., 24., 0., black().opacity(0.10)),
            box_shadow(0., 2., 6., 0., black().opacity(0.05)),
        ]
    }
}

/// 模态阴影：用于命令面板、搜索对话框等顶层遮罩窗口。
#[cfg_attr(not(test), allow(dead_code))]
pub fn elevation_modal(is_dark: bool) -> Vec<BoxShadow> {
    if is_dark {
        vec![
            box_shadow(0., 18., 48., 0., black().opacity(0.42)),
            box_shadow(0., 3., 10., 0., black().opacity(0.26)),
        ]
    } else {
        vec![
            box_shadow(0., 18., 48., 0., black().opacity(0.18)),
            box_shadow(0., 3., 10., 0., black().opacity(0.08)),
        ]
    }
}

/// 浮层面板基础容器：统一抬升底色、描边透明度、大圆角与浮层阴影。
#[cfg_attr(not(test), allow(dead_code))]
pub fn floating_panel(id: impl Into<ElementId>, theme: &ComponentTheme) -> Stateful<Div> {
    let is_dark = theme.mode.is_dark();
    let border_alpha = if is_dark { 0.72 } else { 0.85 };
    div()
        .id(id)
        .bg(surface_elevated(theme))
        .border_1()
        .border_color(theme.border.alpha(border_alpha))
        .rounded(px(RADIUS_LG))
        .shadow(elevation_popover(is_dark))
}

/// 卡片表面基础容器：统一抬升底色、描边透明度、大圆角与卡片阴影。
#[cfg_attr(not(test), allow(dead_code))]
pub fn card_surface(theme: &ComponentTheme) -> Div {
    let is_dark = theme.mode.is_dark();
    let border_alpha = if is_dark { 0.72 } else { 0.85 };
    div()
        .bg(surface_elevated(theme))
        .border_1()
        .border_color(theme.border.alpha(border_alpha))
        .rounded(px(RADIUS_LG))
        .shadow(elevation_card(is_dark))
}

/// 胶囊标签徽章：统一全圆角、11px 说明字号与紧凑内边距。
#[cfg_attr(not(test), allow(dead_code))]
pub fn pill_badge(label: impl Into<SharedString>, fg: Hsla, bg: Hsla) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .rounded_full()
        .px(px(7.0))
        .py(px(1.5))
        .bg(bg)
        .text_color(fg)
        .text_size(px(CAPTION_FONT_SIZE))
        .line_height(relative(1.25))
        .child(label.into())
}

/// 由「前缀 + 条目 id」构造稳定的元素 id。
///
/// `ElementId` 只对 `(&'static str, usize/u64/EntityId)` 有直接实现，两个
/// `&'static str` 组成的元组不行，这里统一收敛成 `前缀:关键值` 的形式。
pub fn element_id(prefix: &'static str, key: &'static str) -> ElementId {
    ElementId::Name(SharedString::from(format!("{prefix}:{key}")))
}

#[cfg(test)]
mod tests {
    use super::{
        card_surface, element_id, elevation_card, elevation_modal, elevation_popover,
        elevation_subtle, floating_panel, pill_badge, RADIUS_CARD, RADIUS_LG, RADIUS_MD, RADIUS_SM,
        RADIUS_XS,
    };
    use gpui_kit::component::{Theme as ComponentTheme, ThemeMode as ComponentThemeMode};
    use gpui_kit::{hsla, ElementId, Pixels, SharedString};

    #[test]
    fn radius_tokens_are_strictly_ascending() {
        const {
            assert!(RADIUS_XS > 0.0);
            assert!(RADIUS_XS < RADIUS_SM);
            assert!(RADIUS_SM < RADIUS_MD);
            assert!(RADIUS_MD < RADIUS_LG);
            assert!(RADIUS_LG < RADIUS_CARD);
        }
    }

    #[test]
    fn elevation_shadows_scale_and_darken_in_dark_mode() {
        for is_dark in [false, true] {
            let subtle = elevation_subtle(is_dark);
            let card = elevation_card(is_dark);
            let popover = elevation_popover(is_dark);
            let modal = elevation_modal(is_dark);

            assert_eq!(subtle.len(), 1);
            assert_eq!(card.len(), 2);
            assert_eq!(popover.len(), 2);
            assert_eq!(modal.len(), 2);

            assert!(subtle[0].blur_radius < card[0].blur_radius);
            assert!(card[0].blur_radius < popover[0].blur_radius);
            assert!(popover[0].blur_radius < modal[0].blur_radius);

            assert!(subtle[0].offset.y < card[0].offset.y);
            assert!(card[0].offset.y < popover[0].offset.y);
            assert!(popover[0].offset.y < modal[0].offset.y);

            for layer in [&subtle, &card, &popover, &modal] {
                for shadow in layer {
                    assert!(shadow.blur_radius > Pixels::ZERO);
                    assert!(shadow.color.a > 0.0 && shadow.color.a <= 1.0);
                }
            }
        }

        // 深色模式需要更强的阴影透明度以保持层次感。
        assert!(elevation_subtle(true)[0].color.a > elevation_subtle(false)[0].color.a);
        assert!(elevation_card(true)[0].color.a > elevation_card(false)[0].color.a);
        assert!(elevation_popover(true)[0].color.a > elevation_popover(false)[0].color.a);
        assert!(elevation_modal(true)[0].color.a > elevation_modal(false)[0].color.a);
    }

    #[test]
    fn element_id_and_container_primitives_construct_cleanly() {
        assert_eq!(
            element_id("settings", "appearance"),
            ElementId::Name(SharedString::from("settings:appearance"))
        );

        let mut theme = ComponentTheme::default();
        for mode in [ComponentThemeMode::Light, ComponentThemeMode::Dark] {
            theme.mode = mode;
            let _panel = floating_panel("test-panel", &theme);
            let _card = card_surface(&theme);
        }

        let _badge = pill_badge(
            "运行中",
            hsla(0.38, 0.7, 0.4, 1.0),
            hsla(0.38, 0.7, 0.4, 0.12),
        );
    }
}
