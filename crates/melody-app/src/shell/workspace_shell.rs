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

/// 三段式壳层。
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
    /// 折叠态下主卡片左上角的“展开侧栏”入口。
    pub on_expand_sidebar: ClickHandler,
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
            row = row.child(
                div()
                    .id("melody-sidebar-slot")
                    .w(self.sidebar_width)
                    .h_full()
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(self.sidebar),
            );
            row = row.child(self.divider);
        }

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
                    self.on_expand_sidebar.clone(),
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
        on_expand_sidebar: ClickHandler,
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

        // 只要还「看起来折叠着」（进度 > 0）就保留顶栏占位，展开动画跑到
        // 0px 时才真正卸载：两个方向的过渡都不会有 38px 的瞬时跳动。
        if progress > f32::EPSILON {
            // 拖动带在卡片上方：0..38px 是纯窗口 chrome，卡片从 38px 开始。
            // 顶栏只在折叠态存在，高度跟着收起进度从 0 长到 38px，内容再用
            // [`animated_fade`] 轻柔浮现；`reduce_motion` 打开时原语直接返回
            // 原元素，零额外开销。
            let titlebar = h_flex()
                .h(TITLEBAR_HEIGHT * progress)
                .w_full()
                .flex_shrink_0()
                .overflow_hidden()
                .items_center()
                // 与侧栏顶栏同一套 macOS 红绿灯避让量（约 0..76px），
                // 否则红绿灯会压住展开按钮。
                .pl(TITLEBAR_LEADING_PADDING)
                .child(
                    // 展开按钮归属侧栏（Sidebar）域，动效上跟随顶栏整体淡入。
                    Button::new("main-card-expand-sidebar")
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::PanelLeftOpen).size_4())
                        .tooltip("展开侧边栏 (⌘B)")
                        .on_click(move |event, window, cx| on_expand_sidebar(event, window, cx)),
                )
                .child(
                    drag_area("melody-collapsed-window-drag", drag_state)
                        .flex_1()
                        .h_full(),
                );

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
