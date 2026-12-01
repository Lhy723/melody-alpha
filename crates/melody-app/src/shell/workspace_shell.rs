//! 三段式壳层的骨架：Icon Rail + `h_resizable`（半透明侧栏 / 不透明圆角主卡片）。
//!
//! 这里只负责“怎么摆”和“怎么分隔”，内容由调用方以 `AnyElement` 传入。

use std::{cell::Cell, rc::Rc};

use gpui_kit::base::{ResizeHandleContext, ResizeHandleState};
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex, h_resizable, resizable_panel, v_flex, ActiveTheme as _, Icon, IconName, ResizableState,
    Sizable as _,
};
use gpui_kit::*;

use crate::shell::titlebar::{drag_area, TITLEBAR_HEIGHT, TITLEBAR_LEADING_PADDING};
use crate::shell::{
    ClickHandler, ResizeHandler, CARD_RADIUS, CONTENT_PADDING, SIDEBAR_MAX_WIDTH, SIDEBAR_MIN_WIDTH,
};
use crate::theme_bridge::ShellPalette;

/// 三段式壳层。
#[derive(IntoElement)]
pub struct WorkspaceShell {
    /// 左侧 Icon Rail。
    pub icon_rail: AnyElement,
    /// 中间侧边栏（半透明）。
    pub sidebar: AnyElement,
    /// 右侧主卡片内容。
    pub card: AnyElement,
    /// 侧边栏是否折叠。
    pub sidebar_collapsed: bool,
    /// 侧边栏初始宽度。
    pub sidebar_width: Pixels,
    /// 与 `h_resizable` 共享的分割状态。
    pub resizable_state: Entity<ResizableState>,
    /// 拖拽结束后的回调（用于防抖持久化宽度）。
    pub on_resize: ResizeHandler,
    /// 折叠态下主卡片左上角的“展开侧栏”入口。
    pub on_expand_sidebar: ClickHandler,
    /// 壳层调色板。
    pub palette: ShellPalette,
    /// 跨帧复用的窗口拖动状态（由 `ShellView` 持有）。
    pub drag_state: Rc<Cell<bool>>,
}

impl RenderOnce for WorkspaceShell {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let on_resize = self.on_resize.clone();

        h_flex()
            .id("melody-workspace-shell")
            .size_full()
            .child(self.icon_rail)
            .child(
                div().flex_1().min_w_0().h_full().child(
                    h_resizable("melody-shell-split")
                        .with_state(&self.resizable_state)
                        // 常态不画线，悬停/拖拽时才浮出一道极淡的高亮竖线，
                        // 避免侧栏与主卡片之间出现生硬黑线。
                        .with_handle_appearance(Rc::new(render_divider))
                        .child(
                            resizable_panel()
                                .size(self.sidebar_width)
                                .size_range(SIDEBAR_MIN_WIDTH..SIDEBAR_MAX_WIDTH)
                                .fixed()
                                .visible(!self.sidebar_collapsed)
                                .child(self.sidebar),
                        )
                        .child(resizable_panel().child(Self::main_card_area(
                            self.card,
                            self.palette.clone(),
                            self.sidebar_collapsed,
                            self.drag_state.clone(),
                            self.on_expand_sidebar.clone(),
                        )))
                        .on_resize(move |state, window, cx| on_resize(state, window, cx)),
                ),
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
        sidebar_collapsed: bool,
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

        let body = div()
            .flex_1()
            .min_h_0()
            .pr(CONTENT_PADDING)
            .pb(CONTENT_PADDING)
            .child(card);

        // 折叠态左边没有侧栏，卡片直接贴在 Icon Rail 上：卡片自己的 1px
        // 描边就成了把左侧玻璃和右侧区域劈开的中缝。补上与另外三边一致
        // 的 6px 呼吸留白，卡片真正“浮”在连续玻璃上，中缝自然消失。
        let body = if sidebar_collapsed {
            body.pl(CONTENT_PADDING)
        } else {
            body.pt(CONTENT_PADDING)
        };

        let column = v_flex().id("melody-main-column").size_full();

        if sidebar_collapsed {
            // 拖动带在卡片上方：0..38px 是纯窗口 chrome，卡片从 38px 开始。
            column
                .child(
                    h_flex()
                        .h(TITLEBAR_HEIGHT)
                        .w_full()
                        .flex_shrink_0()
                        .items_center()
                        // 与侧栏顶栏同一套 macOS 红绿灯避让量（约 0..76px），
                        // 否则红绿灯会压住展开按钮。
                        .pl(TITLEBAR_LEADING_PADDING)
                        .child(
                            Button::new("main-card-expand-sidebar")
                                .ghost()
                                .small()
                                .icon(Icon::new(IconName::PanelLeftOpen).size_4())
                                .tooltip("展开侧边栏 (⌘B)")
                                .on_click(move |event, window, cx| {
                                    on_expand_sidebar(event, window, cx)
                                }),
                        )
                        .child(
                            drag_area("melody-collapsed-window-drag", drag_state)
                                .flex_1()
                                .h_full(),
                        ),
                )
                .child(body)
        } else {
            column.child(body)
        }
    }
}

/// 极克制的分割线：闲置时也返回占位元素。
///
/// gpui-component 在渲染器返回 `None` 时会回退到内置分割线（常态可见），
/// 因此闲置态必须返回一个 1px 透明元素，才能真正做到“常态无硬分割线”。
fn render_divider(
    handle: &ResizeHandleContext,
    _window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let color = match handle.state() {
        ResizeHandleState::Idle => transparent_black(),
        ResizeHandleState::Hovered => cx.theme().border.alpha(0.55),
        ResizeHandleState::Pressed | ResizeHandleState::Dragging => cx.theme().accent.alpha(0.55),
    };

    Some(div().w(px(1.)).h_full().bg(color).into_any_element())
}
