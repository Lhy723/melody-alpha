//! 侧边栏顶栏：折叠按钮 + 前进/后退 + 可拖拽窗口的空白区。
//!
//! 顶栏高度固定 38px，与 macOS 红绿灯同处一条水平带；在 macOS 上额外留出
//! 左侧内边距，避免折叠按钮被系统红绿灯覆盖。

use std::{cell::Cell, rc::Rc};

use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex, Disableable as _, Icon, IconName, InteractiveElementExt as _, Sizable as _,
};
use gpui_kit::*;

use crate::shell::ClickHandler;

/// 顶栏高度，与 Icon Rail 顶部红绿灯安全区一致。
pub const TITLEBAR_HEIGHT: Pixels = px(38.);

/// macOS 上顶栏内容需要让开红绿灯的额外左内边距。
///
/// 红绿灯位于窗口左上角（见 `main.rs` 的 `traffic_light_position`），
/// 大约占据 `0..76px`，侧边栏从 `52px` 开始，因此这里再让开一段距离。
#[cfg(target_os = "macos")]
pub const TITLEBAR_LEADING_PADDING: Pixels = px(28.);
/// 非 macOS 平台不需要避让红绿灯。
#[cfg(not(target_os = "macos"))]
pub const TITLEBAR_LEADING_PADDING: Pixels = px(8.);

/// 侧栏顶栏。
#[derive(IntoElement)]
pub struct SidebarTitleBar {
    /// 侧边栏当前是否折叠。
    pub collapsed: bool,
    /// 主文字颜色。
    pub text: Hsla,
    /// 折叠/展开回调。
    pub on_toggle: ClickHandler,
    /// 后退回调；Wave 1 尚未接入导航历史，传入 `None` 时按钮禁用。
    pub on_back: Option<ClickHandler>,
    /// 前进回调；同上。
    pub on_forward: Option<ClickHandler>,
}

impl RenderOnce for SidebarTitleBar {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let toggle_icon = if self.collapsed {
            IconName::PanelLeftOpen
        } else {
            IconName::PanelLeftClose
        };
        let toggle_tooltip = if self.collapsed {
            "展开侧边栏 (⌘B)"
        } else {
            "折叠侧边栏 (⌘B)"
        };

        let back_button = history_button(
            "sidebar-history-back",
            IconName::ChevronLeft,
            "后退（暂无历史记录）",
            self.on_back,
        );
        let forward_button = history_button(
            "sidebar-history-forward",
            IconName::ChevronRight,
            "前进（暂无历史记录）",
            self.on_forward,
        );

        // 只有真正发生拖动时才进入系统移动回路，这样双击仍然能被识别。
        let should_move = Rc::new(Cell::new(false));

        h_flex()
            .id("sidebar-titlebar")
            .h(TITLEBAR_HEIGHT)
            .flex_shrink_0()
            .items_center()
            .gap(px(2.))
            .pl(TITLEBAR_LEADING_PADDING)
            .pr(px(8.))
            .text_color(self.text)
            .child(
                Button::new("sidebar-toggle")
                    .ghost()
                    .small()
                    .icon(Icon::new(toggle_icon).size_4())
                    .tooltip(toggle_tooltip)
                    .on_click(move |event, window, cx| (self.on_toggle)(event, window, cx)),
            )
            // 顶栏空白处：按住拖动整个窗口，双击执行系统标题栏双击行为。
            .child({
                let dragging = should_move.clone();
                let pressed = should_move.clone();
                let released = should_move.clone();

                div()
                    .id("sidebar-titlebar-drag")
                    .flex_1()
                    .h_full()
                    .on_mouse_down(MouseButton::Left, move |_, window, _| {
                        // 控件已经处理过这次按下（例如按钮）时不要顺手拖窗口。
                        pressed.set(!window.default_prevented());
                    })
                    .on_mouse_up(MouseButton::Left, move |_, _, _| released.set(false))
                    .on_mouse_move(move |event: &MouseMoveEvent, window, cx| {
                        if event.pressed_button != Some(MouseButton::Left) {
                            dragging.set(false);
                            return;
                        }
                        if dragging.replace(false) {
                            cx.stop_active_drag(window);
                            window.start_window_move();
                        }
                    })
                    .on_double_click(|_, window, _| window.titlebar_double_click())
            })
            .child(back_button)
            .child(forward_button)
    }
}

fn history_button(
    id: &'static str,
    icon: IconName,
    tooltip: &'static str,
    handler: Option<ClickHandler>,
) -> Button {
    let mut button = Button::new(id)
        .ghost()
        .small()
        .icon(Icon::new(icon).size_4())
        .tooltip(tooltip);

    match handler {
        Some(handler) => {
            button = button.on_click(move |event, window, cx| handler(event, window, cx));
        }
        None => {
            button = button.disabled(true);
        }
    }

    button
}
