//! 三段式壳层的骨架：Icon Rail + 可伸缩侧栏 + 不透明圆角主卡片。
//!
//! 这里只负责“怎么摆”和“怎么分隔”，内容由调用方以 `AnyElement` 传入。
//!
//! 侧栏宽度是**动画中的实时宽度**：展开/收起时由
//! [`crate::motion::InterruptibleTransition`] 每帧插值出 `0 ↔ sidebar_width`
//! 之间的中间值，本组件只按这个宽度摆放并裁切内容，不再自己维护
//! `ResizableState`（那样会把动画中间宽度回写进配置）。

use std::{cell::Cell, rc::Rc};

use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, Icon, IconName, Sizable as _,
};
use gpui_kit::*;

use crate::motion::{animated_fade, transition_id};
use crate::shell::titlebar::{drag_area, TITLEBAR_HEIGHT, TITLEBAR_LEADING_PADDING};
use crate::shell::{ClickHandler, CARD_RADIUS, CONTENT_PADDING};
use crate::theme_bridge::ShellPalette;

/// 侧栏宽度低于这个值时不再渲染侧栏（完全收起）。
const SIDEBAR_VISIBLE_MIN: f32 = 0.5;

/// 右侧主列顶部的窗口带是否常驻。
///
/// Windows 的窗口控制按钮（最小化 / 最大化·还原 / 关闭）就挂在这条带子的
/// 最右侧，必须无论侧栏展开还是折叠都随时可达；macOS 的红绿灯在左上角
/// Icon Rail 顶部，这条带子只在折叠态出现，布局与像素保持零回归。
pub const TITLEBAR_ALWAYS_VISIBLE: bool = cfg!(target_os = "windows");

/// 三段式壳层。
/// 悬停状态变更回调。
pub type HoverHandler = Rc<dyn Fn(bool, &mut Window, &mut App) + 'static>;

#[derive(IntoElement)]
pub struct WorkspaceShell {
    /// 左侧 Icon Rail。
    pub icon_rail: AnyElement,
    /// 中间侧栏（已按动画宽度与透明度包装好）。
    pub sidebar: AnyElement,
    /// 侧栏当前（动画中的）宽度；`0` 表示完全收起。
    pub sidebar_width: Pixels,
    /// 侧栏与主卡片之间的分割条（由 `ShellView` 负责拖拽绑定）。
    pub divider: AnyElement,
    /// 右侧主卡片内容。
    pub card: AnyElement,
    /// 收起进度：`0.0` 完全展开，`1.0` 完全收起。
    ///
    /// 折叠态顶栏的高度与主卡片的呼吸留白都按这个进度插值：收起时卡片是
    /// 「滑下去」、展开时「滑上来」，而不是瞬间跳 38px。结构上只按进度
    /// 判断（`progress > 0` 时仍算折叠态），所以两个方向的动画都不会被打断。
    pub collapse_progress: f32,
    /// 当前路由是否真的拥有侧栏。
    ///
    /// 无侧栏的插件路由会被自动收起；此时顶栏不能出现“展开侧栏”按钮，
    /// 否则用户对着一个没有侧栏的插件点展开只会空转。
    pub can_expand_sidebar: bool,
    /// 折叠态下主卡片左上角的“展开侧栏”入口。
    pub on_expand_sidebar: ClickHandler,
    /// 悬停“展开侧栏”按钮时的回调（用于「悬停显示侧边栏」）。
    pub on_hover_expand_sidebar: Option<HoverHandler>,
    /// 悬停侧边栏槽位时的回调（离开时收起临时浮出的侧边栏）。
    pub on_hover_sidebar: Option<HoverHandler>,
    /// 右上角窗口控制按钮（最小化 / 最大化·还原 / 关闭）。
    ///
    /// 只有 Windows 会传入 `Some`：macOS 由系统在左上角画红绿灯，传入
    /// `None` 时顶栏的子节点与像素完全不变（零回归）。
    pub window_controls: Option<AnyElement>,
    /// 壳层调色板。
    pub palette: ShellPalette,
    /// 是否播放过渡动画（`reduce_motion == true` 时为 `false`）。
    pub motion_enabled: bool,
    /// 跨帧复用的窗口拖动状态（由 `ShellView` 持有）。
    pub drag_state: Rc<Cell<bool>>,
}

impl RenderOnce for WorkspaceShell {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let sidebar_visible = self.sidebar_width.as_f32() > SIDEBAR_VISIBLE_MIN;

        // 动画中的宽度直接作为固定宽度使用：`flex_shrink_0` + `overflow_hidden`
        // 让侧栏像抽屉一样被裁切，内部布局始终按完整宽度排，避免每帧重排。
        let mut row = h_flex()
            .id("melody-shell-row")
            .size_full()
            .child(self.icon_rail);
        if sidebar_visible {
            let mut slot = div()
                .id("melody-sidebar-slot")
                .w(self.sidebar_width)
                .h_full()
                .flex_shrink_0()
                .overflow_hidden();
            if let Some(on_hover) = self.on_hover_sidebar.clone() {
                slot = slot.on_hover(move |hovered, window, cx| on_hover(*hovered, window, cx));
            }
            row = row.child(slot.child(self.sidebar));
            row = row.child(self.divider);
        }

        let expand_control = self.can_expand_sidebar.then(|| {
            (
                self.on_expand_sidebar.clone(),
                self.on_hover_expand_sidebar.clone(),
            )
        });
        row.child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(Self::main_card_area(
                    self.card,
                    self.palette.clone(),
                    self.collapse_progress,
                    self.motion_enabled,
                    self.drag_state.clone(),
                    // 无侧栏的插件路由没有可展开的东西：不传回调即不出现按钮。
                    expand_control,
                    self.window_controls,
                )),
        )
    }
}

impl WorkspaceShell {
    /// 右侧主卡片区域。
    ///
    /// 折叠态会先让出一条 38px 高的窗口拖动 / 红绿灯避让带，主卡片从 38px 开始，
    /// macOS 红绿灯（约 `0..72px × 13..25px`）便不会再压住卡片左上角；
    /// 同时把“展开侧栏”按钮放在这条带子的最左侧，保证折叠后仍能一键展开。
    /// 折叠态左边没有侧栏，所以左侧也补上 `CONTENT_PADDING` 的留白，
    /// 卡片才不会贴着 Icon Rail 形成一道竖向中缝。
    fn main_card_area(
        card: AnyElement,
        palette: ShellPalette,
        collapse_progress: f32,
        motion_enabled: bool,
        drag_state: Rc<Cell<bool>>,
        expand_control: Option<(ClickHandler, Option<HoverHandler>)>,
        window_controls: Option<AnyElement>,
    ) -> impl IntoElement {
        let card = v_flex()
            .id("melody-main-card")
            .size_full()
            .rounded(CARD_RADIUS)
            .bg(palette.card_bg)
            .border_1()
            .border_color(palette.card_border)
            .shadow(vec![palette.card_shadow])
            .overflow_hidden()
            .text_color(palette.text)
            .child(card);

        // 折叠态左边没有侧栏，卡片直接贴在 Icon Rail 上：卡片自己的 1px
        // 描边就成了把左侧玻璃和右侧区域劈开的中缝。补上与另外三边一致
        // 的 6px 呼吸留白，卡片真正“浮”在连续玻璃上，中缝自然消失。
        //
        // 两端的留白按收起进度互换（左 6px ↔ 上 6px），而不是二选一：
        // 折叠动画途中就不会出现 6px 的瞬时跳变。
        let progress = collapse_progress.clamp(0.0, 1.0);
        let body = div()
            .flex_1()
            .min_h_0()
            .pr(CONTENT_PADDING)
            .pb(CONTENT_PADDING)
            .pl(CONTENT_PADDING * progress)
            .pt(CONTENT_PADDING * (1.0 - progress))
            .child(card);

        let column = v_flex().id("melody-main-column").size_full();

        // 顶栏是否常驻：Windows 的窗口控制按钮就在这条带子的最右侧，必须
        // 无论侧栏展开 / 折叠都随时可达；macOS 的红绿灯在 Icon Rail 顶部，
        // 这条带子只在折叠态才需要（行为与像素与之前完全一致）。
        if TITLEBAR_ALWAYS_VISIBLE || progress > f32::EPSILON {
            // 常驻顶栏（Windows）高度恒为 38px，否则按收起进度长出来。
            let height_scale = if TITLEBAR_ALWAYS_VISIBLE {
                1.0
            } else {
                progress
            };

            // 拖动带在卡片上方：0..38px 是纯窗口 chrome，卡片从 38px 开始。
            // 顶栏在折叠态存在时高度跟着收起进度从 0 长到 38px，内容再用
            // [`animated_fade`] 轻柔浮现；`reduce_motion` 打开时原语直接返回
            // 原元素，零额外开销。
            let mut titlebar = h_flex()
                .h(TITLEBAR_HEIGHT * height_scale)
                .w_full()
                .flex_shrink_0()
                .overflow_hidden()
                .items_center()
                // 与侧栏顶栏同一套 macOS 红绿灯避让量（约 0..76px），
                // 否则红绿灯会压住展开按钮。
                .pl(TITLEBAR_LEADING_PADDING);

            // 展开按钮只在真的收起、且当前路由真有侧栏时出现：Windows 上
            // 顶栏常驻，侧栏展开时它是无效入口；无侧栏的插件更是无处可展开。
            if let Some((on_expand_sidebar, on_hover_expand_sidebar)) =
                expand_control.filter(|_| progress > f32::EPSILON)
            {
                // 展开按钮归属侧栏（Sidebar）域，动效上跟随顶栏整体淡入。
                let mut expand_wrap = div().id("main-card-expand-wrap");
                if let Some(on_hover) = on_hover_expand_sidebar {
                    expand_wrap = expand_wrap
                        .on_hover(move |hovered, window, cx| on_hover(*hovered, window, cx));
                }
                titlebar = titlebar.child(
                    expand_wrap.child(
                        Button::new("main-card-expand-sidebar")
                            .ghost()
                            .small()
                            .size(px(28.))
                            .icon(Icon::new(IconName::PanelLeft).size_4())
                            .tooltip(crate::shortcuts::sidebar_toggle_tooltip(true))
                            .on_click(move |event, window, cx| {
                                on_expand_sidebar(event, window, cx)
                            }),
                    ),
                );
            }

            titlebar = titlebar.child(
                drag_area("melody-collapsed-window-drag", drag_state)
                    .flex_1()
                    .h_full(),
            );

            // Windows：右上角窗口控制按钮紧贴窗口右边缘（系统标题栏位置）。
            // macOS：`window_controls` 恒为 `None`，不会多出任何子节点。
            let titlebar = titlebar.children(window_controls);

            column
                .child(animated_fade(
                    transition_id("shell-titlebar", "collapsed", 0),
                    motion_enabled,
                    titlebar,
                ))
                .child(body)
        } else {
            column.child(body)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::TITLEBAR_ALWAYS_VISIBLE;
    use crate::shell::icon_rail::TRAFFIC_LIGHT_SAFE_HEIGHT;

    #[test]
    fn top_band_is_permanent_only_where_the_system_has_no_traffic_lights() {
        // Windows 的窗口按钮挂在这条带子的最右侧，必须常驻；其余平台只在
        // 折叠态出现（macOS 的红绿灯在 Icon Rail 顶部，主卡片不能被整体
        // 压低 38px）。
        assert_eq!(TITLEBAR_ALWAYS_VISIBLE, cfg!(target_os = "windows"));

        if cfg!(target_os = "macos") {
            assert_eq!(
                TRAFFIC_LIGHT_SAFE_HEIGHT.as_f32(),
                38.0,
                "macOS 必须保留 38px 红绿灯安全区"
            );
        }
        if cfg!(target_os = "windows") {
            assert_eq!(
                TRAFFIC_LIGHT_SAFE_HEIGHT.as_f32(),
                10.0,
                "Windows 没有左上角红绿灯，Icon Rail 顶部只留紧凑拖动留白"
            );
        }
    }
}
