//! `ViewNode::Tabs` 的渲染（PL-19 / UI V3）。
//!
//! V2 直接复用 `gpui-component` 的 `TabBar`；V3 的 `TabSpec` 新增了
//! `closable` / `dirty` 两个**按标签**的字段，而 `TabBar` 的标签只接受一段
//! 文案，塞不进「未保存圆点 + 关闭按钮」。因此这里改成自绘的标签条：
//!
//! - 结构、间距、圆角与 V2 的 pill 标签条保持一致，主题色全部走 `TokenPalette`；
//! - `dirty` 在标签文案后画一个 6px 圆点；
//! - `closable` 在最右侧渲染一个关闭图标：常态半透明、悬停标签时变清晰；
//!   点击只回传 [`UiEvent::TabClosed`]，**不**改变选中项（`cx.stop_propagation`
//!   阻止冒泡到标签的选中处理），标签列表仍由插件维护；
//! - 未声明 `closable` / `dirty` 的旧插件看到的外观与 V2 一致。

use gpui_kit::assets::IconName;
use gpui_kit::component::{h_flex, Icon, Sizable as _};
use gpui_kit::*;
use melody_plugin_api::{TabSpec, UiEvent};

use super::renderer::ViewRenderContext;
use crate::theme_bridge::{CAPTION_FONT_SIZE, WEIGHT_MEDIUM, WEIGHT_NORMAL};
use crate::ui::RADIUS_SM;

/// Kettu 插件标签字号（`--ui-size`）。
const TAB_FONT_SIZE: f32 = 13.0;
/// Kettu 插件标签行高（`--text-control--line-height`）。
const TAB_LINE_HEIGHT: f32 = 18.0;
/// Kettu 徽标行高（`--text-caption--line-height`）。
const CAPTION_LINE_HEIGHT: f32 = 16.0;

/// 自绘标签条：一行 pill 标签，支持按标签关闭与未保存圆点。
pub(crate) fn render_tabs(
    id: &str,
    tabs: &[TabSpec],
    selected: Option<&str>,
    ctx: &ViewRenderContext<'_>,
) -> AnyElement {
    let palette = &ctx.palette;
    let active_index = selected
        .and_then(|selected| tabs.iter().position(|tab| tab.id == selected))
        .unwrap_or(0);

    let mut strip = h_flex()
        .w_full()
        .items_center()
        .flex_wrap()
        .gap(px(2.))
        .pb(px(4.))
        .border_b_1()
        .border_color(palette.border.alpha(0.6));

    for (index, tab) in tabs.iter().enumerate() {
        let active = index == active_index;
        let group = format!("plugin-tab-{id}-{}", tab.id);
        let on_event = ctx.on_event.clone();
        let event_id = id.to_string();
        let tab_id = tab.id.clone();

        let mut item = h_flex()
            .id(SharedString::from(format!(
                "plugin-tab-item-{id}-{}",
                tab.id
            )))
            .flex_shrink_0()
            .items_center()
            .gap(px(4.))
            .px(px(10.))
            .py(px(4.))
            .rounded(px(RADIUS_SM))
            .cursor_pointer()
            .group(group.clone())
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                on_event(
                    UiEvent::TabSelected {
                        id: event_id.clone(),
                        tab_id: tab_id.clone(),
                    },
                    window,
                    cx,
                );
            });

        if active {
            item = item
                .bg(palette.foreground.alpha(0.08))
                .text_color(palette.foreground)
                .font_weight(FontWeight(WEIGHT_MEDIUM));
        } else {
            let hover_foreground = palette.foreground.alpha(0.05);
            item = item
                .text_color(palette.muted)
                .font_weight(FontWeight(WEIGHT_NORMAL))
                .hover(move |style| style.bg(hover_foreground));
        }

        item = item.child(
            div()
                .flex_shrink_0()
                .text_size(px(TAB_FONT_SIZE))
                .line_height(px(TAB_LINE_HEIGHT))
                .child(tab.label.clone()),
        );

        if let Some(badge) = &tab.badge {
            item = item.child(
                div()
                    .flex_shrink_0()
                    .px(px(6.))
                    .py(px(0.))
                    .rounded(px(RADIUS_SM))
                    .bg(palette.foreground.alpha(0.065))
                    .text_size(px(CAPTION_FONT_SIZE))
                    .line_height(px(CAPTION_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                    .text_color(palette.foreground)
                    .child(badge.clone()),
            );
        }

        if tab.dirty {
            item = item.child(
                div()
                    .flex_shrink_0()
                    .size(px(6.))
                    .rounded_full()
                    .bg(palette.warning),
            );
        }

        if tab.closable {
            let on_event = ctx.on_event.clone();
            let event_id = id.to_string();
            let tab_id = tab.id.clone();
            let hover_foreground = palette.foreground.alpha(0.08);
            let close = div()
                .id(SharedString::from(format!(
                    "plugin-tab-close-{id}-{}",
                    tab.id
                )))
                .flex_shrink_0()
                .size(px(16.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                // 常态半透明，悬停整个标签时变清晰：关闭按钮不抢标签文案的注意力。
                .opacity(0.45)
                .group_hover(group.clone(), |style| style.opacity(1.0))
                .cursor_pointer()
                .hover(move |style| style.bg(hover_foreground))
                .child(
                    Icon::new(IconName::X)
                        .with_size(px(11.))
                        .text_color(palette.muted),
                )
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    // 关闭只发事件，不改变选中项：阻止冒泡到标签的选中处理。
                    cx.stop_propagation();
                    on_event(
                        UiEvent::TabClosed {
                            id: event_id.clone(),
                            tab_id: tab_id.clone(),
                        },
                        window,
                        cx,
                    );
                });
            item = item.child(close);
        }

        strip = strip.child(item);
    }

    div().w_full().child(strip).into_any_element()
}
