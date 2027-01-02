//! 侧边栏顶栏：折叠按钮 + 前进/后退 + 可拖拽窗口的空白区。
//!
//! 顶栏高度固定 38px，与 macOS 红绿灯同处一条水平带；在 macOS 上额外留出
//! 左侧内边距，避免折叠按钮被系统红绿灯覆盖。

use std::{cell::Cell, rc::Rc};

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    h_flex, ActiveTheme as _, Disableable as _, Icon, InteractiveElementExt as _, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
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

/// 窗口拖动区域。
///
/// 只有指针真正拖动时才进入系统移动回路，这样双击仍能识别、按钮点击也不会
/// 被顺带当成拖窗。`drag_state` 必须由调用方（`ShellView`）持有并跨帧复用：
/// 若在 `RenderOnce` 里新建 `Rc<Cell<bool>>`，任何一次重绘都会把它重置，
/// 表现为“偶发拖不动”。同时标记 `WindowControlArea::Drag`，让支持原生标题栏
/// 拖动的平台也能识别该区域。
pub fn drag_area(id: impl Into<ElementId>, drag_state: Rc<Cell<bool>>) -> Stateful<Div> {
    let pressed = drag_state.clone();
    let released = drag_state.clone();
    let dragging = drag_state;

    div()
        .id(id)
        .window_control_area(WindowControlArea::Drag)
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
}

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
    /// 是否显示后退 / 前进按钮。
    pub show_history: bool,
    /// 侧栏是否钉住（决定图钉按钮的选中态）。
    pub pinned: bool,
    /// 钉住 / 取消钉住回调；`None` 时不渲染图钉按钮。
    pub on_pin: Option<ClickHandler>,
    /// 打开全局搜索（命令面板）回调；`None` 时不渲染搜索按钮。
    pub on_search: Option<ClickHandler>,
    /// 新建会话回调；`None` 时不渲染新建按钮。
    pub on_new: Option<ClickHandler>,
    /// 跨帧复用的窗口拖动状态（由 `ShellView` 持有）。
    pub drag_state: Rc<Cell<bool>>,
}

/// 常规标题栏图标按钮尺寸（对齐 Kettu `TITLE_BUTTON` / `.ui-as-icon-btn`：28×28）。
const TITLE_BUTTON_SIZE: Pixels = px(28.);
/// 后退 / 前进 / 置顶按钮宽度（对齐 Kettu `shell.css` `[data-history]` / `[data-pin-window]`：24px）。
const COMPACT_TITLE_BUTTON_WIDTH: Pixels = px(24.);
/// 后退 / 前进尖括号图标尺寸（对齐 Kettu `back-forward.tsx`：19px，平衡 24×24 网格内 50% 高度）。
const HISTORY_ICON_SIZE: Pixels = px(19.);

impl RenderOnce for SidebarTitleBar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        // 对齐 Kettu `SidebarToggle`：折叠与展开统一使用无箭头的 `SidebarLeftIcon`（`PanelLeft`）。
        let toggle_icon = IconName::PanelLeft;
        // 键位按平台显示：macOS `(⌘B)`，Windows / Linux `(Ctrl+B)`；
        // 键位本身仍然只有 `shortcuts::SHORTCUT_SPECS` 一份。
        let toggle_tooltip = crate::shortcuts::sidebar_toggle_tooltip(self.collapsed);

        let back_button = history_button(
            "sidebar-history-back",
            IconName::ChevronLeft,
            "后退",
            "后退（暂无历史记录）",
            self.on_back,
        );
        let forward_button = history_button(
            "sidebar-history-forward",
            IconName::ChevronRight,
            "前进",
            "前进（暂无历史记录）",
            self.on_forward,
        );

        let pin_button = self.on_pin.map(|handler| {
            let accent = cx.theme().accent;
            let button = if self.pinned {
                // 对齐 Kettu `shell.css` `[data-pin-window][aria-pressed='true']`：
                // 置顶激活态使用强调色浅底 + 强调色描边 + 强调色图标。
                let variant = ButtonCustomVariant::new(cx)
                    .color(accent.alpha(0.12))
                    .foreground(accent)
                    .hover(accent.alpha(0.16))
                    .active(accent.alpha(0.20));
                Button::new("sidebar-pin")
                    .custom(variant)
                    .border_1()
                    .border_color(accent.alpha(0.30))
            } else {
                Button::new("sidebar-pin").ghost()
            };
            button
                .small()
                .w(COMPACT_TITLE_BUTTON_WIDTH)
                .h(TITLE_BUTTON_SIZE)
                .ml(px(2.))
                .icon(Icon::new(IconName::Pin).size_4())
                .tooltip(if self.pinned {
                    "取消置顶窗口"
                } else {
                    "置顶窗口"
                })
                .on_click(move |event, window, cx| handler(event, window, cx))
        });
        let search_button = self.on_search.map(|handler| {
            Button::new("sidebar-search")
                .ghost()
                .small()
                .size(TITLE_BUTTON_SIZE)
                .icon(Icon::new(IconName::Search).size_4())
                .tooltip(shortcut_tooltip("搜索", "open-command-palette"))
                .on_click(move |event, window, cx| handler(event, window, cx))
        });
        let new_button = self.on_new.map(|handler| {
            Button::new("sidebar-new")
                .ghost()
                .small()
                .size(TITLE_BUTTON_SIZE)
                .icon(Icon::new(IconName::SquarePen).size_4())
                .tooltip(shortcut_tooltip("新建会话", "new-workbench-session"))
                .on_click(move |event, window, cx| handler(event, window, cx))
        });

        let has_right_actions = search_button.is_some() || new_button.is_some();
        let right_actions = has_right_actions.then(|| {
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(2.))
                .when_some(search_button, |this, button| this.child(button))
                .when_some(new_button, |this, button| this.child(button))
        });

        // 对齐 Kettu `DEFAULT_TOOLBAR_LEFT` / `DEFAULT_TOOLBAR_RIGHT`：
        // 左组：[折叠, <, >, 置顶]；右组：[搜索（新建会话默认隐藏）]。
        h_flex()
            .id("sidebar-titlebar")
            .h(TITLEBAR_HEIGHT)
            .flex_shrink_0()
            .items_center()
            .gap_0()
            .pl(TITLEBAR_LEADING_PADDING)
            .pr(px(8.))
            .text_color(self.text)
            .child(
                Button::new("sidebar-toggle")
                    .ghost()
                    .small()
                    .size(TITLE_BUTTON_SIZE)
                    .mr(px(2.))
                    .icon(Icon::new(toggle_icon).size_4())
                    .tooltip(toggle_tooltip)
                    .on_click(move |event, window, cx| (self.on_toggle)(event, window, cx)),
            )
            .when(self.show_history, |this| {
                this.child(back_button).child(forward_button)
            })
            .when_some(pin_button, |this, button| this.child(button))
            // 顶栏空白处：按住拖动整个窗口，双击执行系统标题栏双击行为。
            .child(
                drag_area("sidebar-titlebar-drag", self.drag_state.clone())
                    .flex_1()
                    .h_full(),
            )
            .when_some(right_actions, |this, group| this.child(group))
    }
}

/// 按 `SHORTCUT_SPECS` 拼「动作（键位）」Tooltip；macOS 用符号、其他平台用
/// 单词修饰键（Windows 显示 `Ctrl+K` / `Ctrl+Shift+N`），键位只有一份真源。
fn shortcut_tooltip(label: &str, spec_id: &str) -> String {
    let hint = crate::shortcuts::SHORTCUT_SPECS
        .iter()
        .find(|spec| spec.id == spec_id)
        .map(|spec| crate::shortcuts::keycaps_text(&spec.keycaps(), spec.uses_mac_symbols()))
        .unwrap_or_default();
    if hint.is_empty() {
        label.to_string()
    } else {
        format!("{label}（{hint}）")
    }
}

fn history_button(
    id: &'static str,
    icon: IconName,
    tooltip: &'static str,
    disabled_tooltip: &'static str,
    handler: Option<ClickHandler>,
) -> Button {
    let mut button = Button::new(id)
        .ghost()
        .small()
        .w(COMPACT_TITLE_BUTTON_WIDTH)
        .h(TITLE_BUTTON_SIZE)
        .icon(Icon::new(icon).with_size(HISTORY_ICON_SIZE));

    match handler {
        Some(handler) => {
            button = button
                .tooltip(tooltip)
                .on_click(move |event, window, cx| handler(event, window, cx));
        }
        None => {
            button = button.tooltip(disabled_tooltip).disabled(true);
        }
    }

    button
}
