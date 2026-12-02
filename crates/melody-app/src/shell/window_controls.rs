//! 自绘窗口控制按钮：最小化 / 最大化·还原 / 关闭。
//!
//! macOS 的无边框窗口由系统在**左上角**画红绿灯（见 `main.rs` 的
//! `traffic_light_position`）；Windows 没有等价物，非 macOS 必须传 `None`，
//! 因此**右上角**这三个按钮只能由应用自绘。模块本身跨平台编译（Linux 同样
//! 可用），只有 Windows 会真的把它挂进顶栏（见 [`controls_for_platform`]）——
//! macOS 的布局与像素完全不变。
//!
//! 三条硬约束：
//!
//! 1. 每个按钮都标记 [`WindowControlArea`]，平台层据此把它们算作非客户区
//!    （`HTMINBUTTON` / `HTMAXBUTTON` / `HTCLOSE`）：贴边拖动、双击最大化、
//!    系统菜单等原生行为因此仍然成立；
//! 2. 颜色一律走 `cx.theme()` 语义 Token（关闭键悬停 = `danger` +
//!    `danger_foreground`），模块内不出现任何色值；
//! 3. 点击语义与系统按钮一致：最小化 → 最小化窗口，最大化 → 最大化 / 还原，
//!    关闭 → [`HideOrCloseWindow`]（复用「隐藏到托盘 or 退出」的统一逻辑）。

use gpui_kit::component::{h_flex, tooltip::Tooltip, ActiveTheme as _, Icon, IconName};
use gpui_kit::*;

use crate::shortcuts::HideOrCloseWindow;

/// 单个控制按钮的宽度。
///
/// Windows 11 的标题栏按钮是「贴边、等高、按整倍宽度铺开」的矩形，这里
/// 铺满 38px 顶栏高度，宽度取 46px（与系统标题栏约 46×32 的比例一致）。
pub const WINDOW_CONTROL_BUTTON_WIDTH: Pixels = px(46.);

/// 三个窗口控制按钮。
///
/// 顺序即渲染顺序（最小化 → 最大化·还原 → 关闭），与 Windows 原生标题栏一致。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowControlKind {
    /// 最小化。
    Minimize,
    /// 最大化 / 还原（图标与文案按当前窗口状态切换）。
    Maximize,
    /// 关闭（走 [`HideOrCloseWindow`]）。
    Close,
}

impl WindowControlKind {
    /// 全部按钮，顺序即渲染顺序。
    pub const ALL: [Self; 3] = [Self::Minimize, Self::Maximize, Self::Close];

    /// 稳定 id 片段（元素 id 与测试共用一份）。
    pub fn key(self) -> &'static str {
        match self {
            Self::Minimize => "window-control-minimize",
            Self::Maximize => "window-control-maximize",
            Self::Close => "window-control-close",
        }
    }

    /// 无障碍标签 / Tooltip 文案。
    ///
    /// 最大化按钮随窗口状态在「最大化 / 还原」之间切换：`maximized == true`
    /// 时点它是还原，文案必须跟着变，否则会误导用户。
    pub fn label(self, maximized: bool) -> &'static str {
        match self {
            Self::Minimize => "最小化",
            Self::Maximize if maximized => "向下还原",
            Self::Maximize => "最大化",
            Self::Close => "关闭",
        }
    }

    /// 图标；最大化按钮按当前状态在「最大化 / 还原」之间切换。
    pub fn icon(self, maximized: bool) -> IconName {
        match self {
            Self::Minimize => IconName::WindowMinimize,
            Self::Maximize if maximized => IconName::WindowRestore,
            Self::Maximize => IconName::WindowMaximize,
            Self::Close => IconName::WindowClose,
        }
    }

    /// 交给平台层的非客户区命中区域。
    pub fn area(self) -> WindowControlArea {
        match self {
            Self::Minimize => WindowControlArea::Min,
            Self::Maximize => WindowControlArea::Max,
            Self::Close => WindowControlArea::Close,
        }
    }
}

/// 右上角窗口控制按钮组。
#[derive(IntoElement)]
pub struct WindowControls;

impl RenderOnce for WindowControls {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // 最大化状态每帧读一次：图标与文案都按它切换。
        let maximized = window.is_maximized();

        h_flex()
            .id("melody-window-controls")
            .h_full()
            .flex_shrink_0()
            .items_center()
            .children(
                WindowControlKind::ALL
                    .into_iter()
                    .map(|kind| control_button(kind, maximized, cx)),
            )
    }
}

/// 顶栏要挂的窗口控制按钮。
///
/// 只有 Windows 返回 `Some`：macOS 由系统在左上角画红绿灯，其余桌面环境的
/// 标题栏由窗口管理器提供，都不需要应用自绘。非 Windows 返回 `None`，DOM 里
/// 不会多出任何节点（macOS 视觉零回归）。
///
/// 这里用 `cfg!` 而不是 `#[cfg]`：模块本身保持“全平台编译”，避免出现在
/// 非 Windows 构建里整块代码无人引用而触发 `dead_code`（本工作区把 warning
/// 当错误）。
pub fn controls_for_platform() -> Option<AnyElement> {
    cfg!(target_os = "windows").then(|| WindowControls.into_any_element())
}

/// 单个控制按钮。
///
/// 悬停 / 按下底色全部来自主题 Token：普通按钮跟侧栏的次级浮起色，
/// 关闭键用 `danger`（红底 + 亮色图标），与 Windows 原生一致。
fn control_button(kind: WindowControlKind, maximized: bool, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (hover_bg, hover_fg, active_bg) = if kind == WindowControlKind::Close {
        (theme.danger, theme.danger_foreground, theme.danger_active)
    } else {
        (
            theme.secondary_hover,
            theme.foreground,
            theme.secondary_active,
        )
    };

    let label = kind.label(maximized);

    div()
        .id(kind.key())
        .flex()
        .w(WINDOW_CONTROL_BUTTON_WIDTH)
        .h_full()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .text_color(theme.foreground)
        .window_control_area(kind.area())
        .hover(move |style| style.bg(hover_bg).text_color(hover_fg))
        .active(move |style| style.bg(active_bg).text_color(hover_fg))
        .role(Role::Button)
        .aria_label(label)
        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
        .on_click(move |_, window, cx| match kind {
            WindowControlKind::Minimize => window.minimize_window(),
            // `zoom_window()` 在 Windows 上只会最大化；「还原」由平台层在
            // `HTMAXBUTTON` 的 mouseup 上按当前状态原生化（`SW_NORMAL`），
            // 因此最大化状态下这里不再重复干预，避免把刚点开的窗口再顶一次。
            WindowControlKind::Maximize => {
                if !window.is_maximized() {
                    window.zoom_window();
                }
            }
            // 关闭键复用「关闭窗口最小化到托盘 / 退出」的统一判定：直接改动
            // 窗口与托盘会与当前事件更新重入，推迟一拍再派发 Action。
            WindowControlKind::Close => cx.defer(|cx| cx.dispatch_action(&HideOrCloseWindow)),
        })
        .child(Icon::new(kind.icon(maximized)).size_4())
        .into_any_element()
}

// 说明：逐个导入，避免 `use super::*` 把 gpui 的 `test` 属性宏带进来。
#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{WindowControlKind, WINDOW_CONTROL_BUTTON_WIDTH};
    use gpui_kit::component::IconName;

    #[test]
    fn every_control_has_a_distinct_key_area_and_label() {
        let mut keys = BTreeSet::new();
        let mut labels = BTreeSet::new();

        for kind in WindowControlKind::ALL {
            assert!(keys.insert(kind.key()), "控制按钮 id 重复：{}", kind.key());
            assert!(
                !kind.label(false).trim().is_empty(),
                "{} 缺少中文标签",
                kind.key()
            );
            assert!(
                labels.insert(kind.label(false)),
                "控制按钮标签重复：{}",
                kind.label(false)
            );
        }

        // 顺序必须与 Windows 原生标题栏一致：最小化 → 最大化 → 关闭。
        assert_eq!(
            WindowControlKind::ALL,
            [
                WindowControlKind::Minimize,
                WindowControlKind::Maximize,
                WindowControlKind::Close
            ]
        );
        assert_eq!(keys.len(), WindowControlKind::ALL.len());
        assert!(WINDOW_CONTROL_BUTTON_WIDTH.as_f32() > 0.);
    }

    #[test]
    fn maximize_button_switches_between_maximize_and_restore() {
        // 图标与文案都必须跟着窗口状态切换，否则最大化后点「最大化」等于
        // 什么都没发生，用户只能去双击标题栏。
        assert_eq!(WindowControlKind::Maximize.label(false), "最大化");
        assert_eq!(WindowControlKind::Maximize.label(true), "向下还原");
        // 另外两个按钮与状态无关。
        for maximized in [false, true] {
            assert_eq!(WindowControlKind::Minimize.label(maximized), "最小化");
            assert_eq!(WindowControlKind::Close.label(maximized), "关闭");
            assert!(matches!(
                WindowControlKind::Minimize.icon(maximized),
                IconName::WindowMinimize
            ));
            assert!(matches!(
                WindowControlKind::Close.icon(maximized),
                IconName::WindowClose
            ));
        }
        assert!(matches!(
            WindowControlKind::Maximize.icon(true),
            IconName::WindowRestore
        ));
        assert!(matches!(
            WindowControlKind::Maximize.icon(false),
            IconName::WindowMaximize
        ));
    }

    #[test]
    fn controls_take_every_color_from_the_theme() {
        // 零硬编码色值：整个渲染路径只允许读 `cx.theme()` 的语义 Token。
        let source = include_str!("window_controls.rs");
        let production = source.split("#[cfg(test)]").next().unwrap_or_default();
        assert!(!production.is_empty(), "找不到渲染实现，守卫失效");
        for forbidden in ["hsla(", "rgba(", "rgb(", "black()", "white()"] {
            assert!(
                !production.contains(forbidden),
                "窗口控制按钮里不能出现硬编码色值：{forbidden}"
            );
        }
        // 颜色必须真的来自 `cx.theme()`。
        assert!(
            production.contains("cx.theme()"),
            "窗口控制按钮的颜色必须来自组件主题"
        );
    }
}
