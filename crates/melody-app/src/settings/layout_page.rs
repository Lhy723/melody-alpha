//! 「布局与标签页」设置页。
//!
//! 包含：
//! - 「侧边栏」分组：拖动滑块实时改变左栏宽度，并交给 `AppState` 防抖落盘。
//! - 「顶栏右侧按钮」分组：对齐 Kettu `ToolbarCard`，支持开关工作台顶栏右上角按钮并一键恢复默认；
//!   「关闭窗格」和「显示侧边面板」按状态联动展示。

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    slider::{Slider, SliderEvent, SliderState, SliderValue},
    switch::Switch,
    v_flex, ActiveTheme as _, Disableable as _, Icon, Sizable as _,
};
use gpui_kit::*;
use melody_core::{WorkbenchHeaderTool, SIDEBAR_WIDTH_MAX, SIDEBAR_WIDTH_MIN};

use crate::app_state::AppState;
use crate::settings::{
    setting_row, settings_group, SidebarWidthHandler, SETTINGS_CAPTION_FONT_SIZE,
    SETTINGS_CAPTION_LINE_HEIGHT, SETTINGS_HINT_FONT_SIZE, SETTINGS_HINT_LINE_HEIGHT,
    SETTINGS_ROW_FONT_SIZE, SETTINGS_ROW_LINE_HEIGHT,
};
use crate::theme_bridge::WEIGHT_MEDIUM;

/// 顶栏可开关按钮的元数据（顺序与顶栏渲染顺序一致）。
struct HeaderToolSpec {
    tool: WorkbenchHeaderTool,
    id: &'static str,
    icon: IconName,
    label: &'static str,
    description: &'static str,
}

const HEADER_TOOL_SPECS: [HeaderToolSpec; 4] = [
    HeaderToolSpec {
        tool: WorkbenchHeaderTool::Swarm,
        id: "layout-header-tool-swarm",
        icon: IconName::Network,
        label: "Swarm 协作",
        description: "会话存在 Swarm 消息板或子代理委派时，在顶栏右上角显示快捷入口",
    },
    HeaderToolSpec {
        tool: WorkbenchHeaderTool::Board,
        id: "layout-header-tool-board",
        icon: IconName::LayoutDashboard,
        label: "看板",
        description: "在顶栏右上角显示「看板」快捷按钮（打开 / 切到右栏看板分页）",
    },
    HeaderToolSpec {
        tool: WorkbenchHeaderTool::Files,
        id: "layout-header-tool-files",
        icon: IconName::Folder,
        label: "文件",
        description: "在顶栏右上角显示「文件」快捷按钮（打开 / 切到右栏文件分页）",
    },
    HeaderToolSpec {
        tool: WorkbenchHeaderTool::SideChat,
        id: "layout-header-tool-side-chat",
        icon: IconName::MessageCircle,
        label: "侧聊",
        description: "在顶栏右上角显示独立 Side Chat 浮窗按钮（不打断主会话）",
    },
];

/// 布局与标签页设置页。
pub struct LayoutPage {
    app_state: Entity<AppState>,
    sidebar_width: Entity<SliderState>,
    set_sidebar_width: SidebarWidthHandler,
    _subscriptions: Vec<Subscription>,
}

impl LayoutPage {
    /// 构造布局页。
    pub fn new(
        app_state: Entity<AppState>,
        set_sidebar_width: SidebarWidthHandler,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let width = app_state.read(cx).sidebar_width();
        let sidebar_width = cx.new(|_| {
            SliderState::new()
                .min(SIDEBAR_WIDTH_MIN)
                .max(SIDEBAR_WIDTH_MAX)
                .step(1.)
                .default_value(width)
        });

        let subscriptions = vec![
            cx.observe_in(&app_state, window, |this, state, window, cx| {
                // 侧栏被直接拖动时，滑块要跟着走。
                let width = state.read(cx).sidebar_width();
                this.sync_width_slider(width, window, cx);
                cx.notify();
            }),
            cx.subscribe_in(
                &sidebar_width,
                window,
                |this, _, event: &SliderEvent, window, cx| {
                    if matches!(event, SliderEvent::Change(_) | SliderEvent::Release(_)) {
                        this.on_width_changed(window, cx);
                    }
                },
            ),
        ];

        Self {
            app_state,
            sidebar_width,
            set_sidebar_width,
            _subscriptions: subscriptions,
        }
    }

    /// 让滑块跟上外部宽度变化（拖动分割条）。
    fn sync_width_slider(&self, width: f32, window: &mut Window, cx: &mut Context<Self>) {
        let current = match self.sidebar_width.read(cx).value() {
            SliderValue::Single(value) => value,
            SliderValue::Range(start, _) => start,
        };
        if (current - width).abs() < 0.5 {
            return;
        }
        self.sidebar_width.update(cx, |slider, cx| {
            slider.set_value(width, window, cx);
        });
    }

    /// 滑块变化：实时同步侧栏宽度，并把宽度写回 `AppState`（内部防抖落盘）。
    fn on_width_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let width = match self.sidebar_width.read(cx).value() {
            SliderValue::Single(value) => value,
            SliderValue::Range(start, _) => start,
        };
        // 先让壳层把侧栏拉到新宽度（拖动过程不插值，滑块与侧栏必须同步）；
        // 随后写 `AppState`（防抖落盘 + notify）。
        (self.set_sidebar_width)(width, window, cx);
        self.app_state
            .update(cx, |state, cx| state.set_sidebar_width(width, cx));
    }

    fn set_header_tool_visible(
        &mut self,
        tool: WorkbenchHeaderTool,
        visible: bool,
        cx: &mut Context<Self>,
    ) {
        self.app_state.update(cx, |state, cx| {
            let mut next = state.workbench().clone();
            next.set_header_tool_visible(tool, visible);
            state.set_workbench(next, cx);
        });
        cx.notify();
    }

    fn reset_header_tools(&mut self, cx: &mut Context<Self>) {
        self.app_state.update(cx, |state, cx| {
            let mut next = state.workbench().clone();
            next.reset_header_tools();
            state.set_workbench(next, cx);
        });
        cx.notify();
    }

    /// 侧栏宽度滑块 + 数值。
    fn render_width_slider(&self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;

        h_flex()
            .w(px(260.))
            .items_center()
            .gap(px(10.))
            .child(Slider::new(&self.sidebar_width).flex_1())
            .child(
                div()
                    .w(px(56.))
                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                    .text_color(muted)
                    .child(format!("{} px", width.round() as i32)),
            )
            .into_any_element()
    }

    /// 带图标的顶栏按钮配置行（对齐 Kettu `ToolbarItemLine` / `alwaysShown`）。
    fn header_tool_row(
        icon: IconName,
        label: &'static str,
        description: &'static str,
        control: AnyElement,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;

        h_flex()
            .w_full()
            .min_h(px(56.))
            .px(px(16.))
            .py(px(12.))
            .items_center()
            .justify_between()
            .gap(px(16.))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .size(px(24.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(muted)
                            .child(Icon::new(icon).with_size(px(16.))),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(SETTINGS_ROW_FONT_SIZE))
                                    .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                                    .text_color(fg)
                                    .child(label),
                            )
                            .child(
                                div()
                                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                                    .text_color(muted)
                                    .child(description),
                            ),
                    ),
            )
            .child(div().flex_shrink_0().child(control))
            .into_any_element()
    }
}

impl Render for LayoutPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = self.app_state.read(cx).sidebar_width();
        let width_slider = self.render_width_slider(width, cx);
        let workbench = self.app_state.read(cx).workbench().clone();
        let is_default = workbench.header_tools_is_default();
        let muted = cx.theme().muted_foreground;

        let mut tool_rows: Vec<AnyElement> = HEADER_TOOL_SPECS
            .iter()
            .map(|spec| {
                let checked = workbench.header_tool_visible(spec.tool);
                let tool = spec.tool;
                let page = cx.entity().downgrade();
                let control = Switch::new(spec.id)
                    .checked(checked)
                    .on_change(move |value, _, cx| {
                        let value = *value;
                        let _ = page.update(cx, |page, cx| {
                            page.set_header_tool_visible(tool, value, cx);
                        });
                    })
                    .into_any_element();
                Self::header_tool_row(spec.icon, spec.label, spec.description, control, cx)
            })
            .collect();

        for (icon, label, desc) in [
            (
                IconName::X,
                "关闭窗格",
                "仅在打开双栏分屏时显示，用于关闭当前分屏窗格",
            ),
            (
                IconName::PanelRight,
                "显示侧边面板",
                "仅在右栏收起时显示；展开后移至右栏顶行最右侧",
            ),
        ] {
            let badge = div()
                .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                .text_color(muted)
                .child("按状态显示")
                .into_any_element();
            tool_rows.push(Self::header_tool_row(icon, label, desc, badge, cx));
        }

        let page = cx.entity().downgrade();
        let restore_row = h_flex()
            .w_full()
            .px(px(16.))
            .py(px(10.))
            .items_center()
            .child(
                Button::new("layout-header-tools-restore")
                    .small()
                    .ghost()
                    .disabled(is_default)
                    .label("恢复默认")
                    .on_click(move |_, _, cx| {
                        let _ = page.update(cx, |page, cx| page.reset_header_tools(cx));
                    }),
            )
            .into_any_element();
        tool_rows.push(restore_row);

        v_flex()
            .id("layout-page")
            .w_full()
            .gap(px(16.))
            .child(settings_group(
                "侧边栏",
                Some("拖动下方滑块或侧栏分割条都会同步这一数值"),
                vec![setting_row(
                    "侧栏宽度",
                    "180–380 px；折叠状态由 ⌘B 或侧栏顶栏按钮控制",
                    width_slider,
                    cx,
                )],
                cx,
            ))
            .child(settings_group(
                "顶栏右侧按钮",
                Some(
                    "控制工作台顶栏右上角显示的快捷按钮；默认与 Kettu 一致，Swarm 仅在会话存在协作/委派时出现",
                ),
                tool_rows,
                cx,
            ))
    }
}
