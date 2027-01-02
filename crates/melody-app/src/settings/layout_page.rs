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
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::config::SidebarNavSettings;
use melody_core::{WorkbenchHeaderTool, SIDEBAR_WIDTH_MAX, SIDEBAR_WIDTH_MIN};

use crate::app_state::AppState;
use crate::settings::{
    setting_row, settings_card_bg, settings_card_shadow, settings_group, SidebarWidthHandler,
    SETTINGS_CAPTION_FONT_SIZE, SETTINGS_CAPTION_LINE_HEIGHT, SETTINGS_GROUP_RADIUS,
    SETTINGS_HINT_FONT_SIZE, SETTINGS_HINT_LINE_HEIGHT, SETTINGS_PAGE_GAP, SETTINGS_ROW_FONT_SIZE,
    SETTINGS_ROW_LINE_HEIGHT,
};
use crate::theme_bridge::{HEADING_FONT_SIZE, UI_LINE_HEIGHT, WEIGHT_NORMAL, WEIGHT_SEMIBOLD};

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

    fn update_sidebar_nav(
        &mut self,
        change: impl FnOnce(&mut SidebarNavSettings),
        cx: &mut Context<Self>,
    ) {
        let mut config = self.app_state.read(cx).config_snapshot();
        change(&mut config.sidebar_nav);
        self.app_state
            .update(cx, |state, cx| state.replace_config(config, cx));
        cx.notify();
    }

    /// 对齐 Kettu `ToolbarCard`：顶部实时宽度预览条 + 左侧 / 右侧分区开关 + 恢复默认。
    fn render_sidebar_toolbar_card(
        &self,
        width: f32,
        nav: &SidebarNavSettings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let muted = theme.muted_foreground;
        let fg = theme.foreground;
        let border = theme.border;
        let card_bg = settings_card_bg(cx);
        let card_border = border.alpha(if is_dark { 0.55 } else { 0.62 });
        let divider_color = border.alpha(if is_dark { 0.42 } else { 0.48 });
        let preview_bg = if is_dark {
            theme.background
        } else {
            theme.muted.alpha(0.35)
        };
        let preview_w = width.clamp(190.0, 340.0);

        let icon_btn = |icon: IconName| {
            div()
                .size(px(22.))
                .rounded(px(crate::ui::RADIUS_SM))
                .flex()
                .items_center()
                .justify_center()
                .text_color(fg.alpha(0.78))
                .child(Icon::new(icon).with_size(px(15.)))
        };

        let preview_bar = h_flex()
            .w(px(preview_w))
            .h(px(40.))
            .flex_shrink_0()
            .px(px(10.))
            .items_center()
            .rounded(px(10.))
            .bg(preview_bg)
            .border_1()
            .border_color(card_border)
            .child(
                h_flex()
                    .items_center()
                    .gap(px(4.))
                    .child(icon_btn(IconName::PanelLeft))
                    .when(nav.toolbar_show_history, |this| {
                        this.child(icon_btn(IconName::ChevronLeft))
                            .child(icon_btn(IconName::ChevronRight))
                    })
                    .when(nav.toolbar_show_pin, |this| {
                        this.child(icon_btn(IconName::Pin))
                    }),
            )
            .child(div().flex_1())
            .child(
                h_flex()
                    .items_center()
                    .gap(px(4.))
                    .when(nav.toolbar_show_search, |this| {
                        this.child(icon_btn(IconName::Search))
                    })
                    .when(nav.toolbar_show_new_session, |this| {
                        this.child(icon_btn(IconName::SquarePen))
                    }),
            );

        let zone_header = |title: &'static str, note: &'static str| {
            h_flex()
                .w_full()
                .min_h(px(30.))
                .px(px(16.))
                .items_center()
                .gap(px(8.))
                .border_t_1()
                .border_color(divider_color)
                .child(
                    div()
                        .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                        .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                        .text_color(muted)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                        .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                        .text_color(muted.alpha(0.78))
                        .child(note),
                )
        };

        let compact_row = |icon: AnyElement, label: &'static str, control: AnyElement| {
            h_flex()
                .w_full()
                .h(px(44.))
                .px(px(16.))
                .items_center()
                .justify_between()
                .gap(px(12.))
                .border_t_1()
                .border_color(divider_color)
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex_shrink_0()
                                .min_w(px(22.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(muted)
                                .child(icon),
                        )
                        .child(
                            div()
                                .text_size(px(SETTINGS_ROW_FONT_SIZE))
                                .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                                .font_weight(FontWeight(WEIGHT_NORMAL))
                                .text_color(fg)
                                .child(label),
                        ),
                )
                .child(div().flex_shrink_0().child(control))
        };

        let page_h = cx.entity().downgrade();
        let history_switch = Switch::new("toolbar-show-history")
            .checked(nav.toolbar_show_history)
            .on_change(move |checked, _, cx| {
                let checked = *checked;
                let _ = page_h.update(cx, |page, cx| {
                    page.update_sidebar_nav(|n| n.toolbar_show_history = checked, cx);
                });
            });

        let page_p = cx.entity().downgrade();
        let pin_switch = Switch::new("toolbar-show-pin")
            .checked(nav.toolbar_show_pin)
            .on_change(move |checked, _, cx| {
                let checked = *checked;
                let _ = page_p.update(cx, |page, cx| {
                    page.update_sidebar_nav(|n| n.toolbar_show_pin = checked, cx);
                });
            });

        let page_s = cx.entity().downgrade();
        let search_switch = Switch::new("toolbar-show-search")
            .checked(nav.toolbar_show_search)
            .on_change(move |checked, _, cx| {
                let checked = *checked;
                let _ = page_s.update(cx, |page, cx| {
                    page.update_sidebar_nav(|n| n.toolbar_show_search = checked, cx);
                });
            });

        let page_n = cx.entity().downgrade();
        let new_switch = Switch::new("toolbar-show-new-session")
            .checked(nav.toolbar_show_new_session)
            .on_change(move |checked, _, cx| {
                let checked = *checked;
                let _ = page_n.update(cx, |page, cx| {
                    page.update_sidebar_nav(|n| n.toolbar_show_new_session = checked, cx);
                });
            });

        let page_r = cx.entity().downgrade();
        let is_default = nav.toolbar_is_default();

        v_flex()
            .w_full()
            .gap(px(8.))
            .child(
                v_flex()
                    .gap(px(2.))
                    .px(px(2.))
                    .child(
                        div()
                            .text_size(px(HEADING_FONT_SIZE))
                            .line_height(px(HEADING_FONT_SIZE * UI_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                            .child("工具栏"),
                    )
                    .child(
                        div()
                            .text_size(px(SETTINGS_HINT_FONT_SIZE))
                            .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                            .text_color(muted)
                            .child("开关控制侧栏顶栏按钮显隐，预览条实时跟随当前侧栏宽度"),
                    ),
            )
            .child(
                v_flex()
                    .w_full()
                    .rounded(SETTINGS_GROUP_RADIUS)
                    .bg(card_bg)
                    .border_1()
                    .border_color(card_border)
                    .shadow(settings_card_shadow(is_dark))
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .w_full()
                            .p(px(16.))
                            .items_center()
                            .gap(px(14.))
                            .child(preview_bar)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                                    .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                                    .text_color(muted)
                                    .child(format!(
                                        "按现在的侧边栏宽度预览（{} px）",
                                        width.round() as i32
                                    )),
                            ),
                    )
                    .child(zone_header("左侧", "跟着红绿灯，收起侧边栏时也显示"))
                    .child(compact_row(
                        Icon::new(IconName::PanelLeft)
                            .with_size(px(15.))
                            .into_any_element(),
                        "侧边栏",
                        div()
                            .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                            .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                            .text_color(muted)
                            .child("始终显示")
                            .into_any_element(),
                    ))
                    .child(compact_row(
                        h_flex()
                            .items_center()
                            .gap(px(0.))
                            .child(Icon::new(IconName::ChevronLeft).with_size(px(12.)))
                            .child(Icon::new(IconName::ChevronRight).with_size(px(12.)))
                            .into_any_element(),
                        "后退与前进",
                        history_switch.into_any_element(),
                    ))
                    .child(compact_row(
                        Icon::new(IconName::Pin)
                            .with_size(px(15.))
                            .into_any_element(),
                        "窗口置顶",
                        pin_switch.into_any_element(),
                    ))
                    .child(zone_header(
                        "右侧",
                        "贴着侧边栏右缘，收起侧边栏时靠到左侧按钮旁",
                    ))
                    .child(compact_row(
                        Icon::new(IconName::Search)
                            .with_size(px(15.))
                            .into_any_element(),
                        "搜索",
                        search_switch.into_any_element(),
                    ))
                    .child(compact_row(
                        Icon::new(IconName::SquarePen)
                            .with_size(px(15.))
                            .into_any_element(),
                        "新建会话",
                        new_switch.into_any_element(),
                    ))
                    .child(
                        h_flex()
                            .w_full()
                            .px(px(16.))
                            .py(px(10.))
                            .items_center()
                            .border_t_1()
                            .border_color(divider_color)
                            .child(
                                Button::new("toolbar-restore-default")
                                    .outline()
                                    .small()
                                    .disabled(is_default)
                                    .label("恢复默认")
                                    .on_click(move |_, _, cx| {
                                        let _ = page_r.update(cx, |page, cx| {
                                            page.update_sidebar_nav(|n| n.reset_toolbar(), cx);
                                        });
                                    }),
                            ),
                    ),
            )
            .into_any_element()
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
                            .size(px(22.))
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
                                    .font_weight(FontWeight(WEIGHT_NORMAL))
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
        let nav_settings = self.app_state.read(cx).config_snapshot().sidebar_nav;
        let toolbar_card = self.render_sidebar_toolbar_card(width, &nav_settings, cx);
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
            .items_center()
            .justify_end()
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

        let hover_switch = {
            let page = cx.entity().downgrade();
            Switch::new("layout-sidebar-hover")
                .checked(nav_settings.sidebar_hover)
                .on_change(move |checked, _, cx| {
                    let checked = *checked;
                    let _ = page.update(cx, |page, cx| {
                        page.update_sidebar_nav(|n| n.sidebar_hover = checked, cx);
                    });
                })
        };
        let auto_follow_switch = {
            let page = cx.entity().downgrade();
            Switch::new("layout-sidebar-auto-follow")
                .checked(nav_settings.sidebar_auto_follow)
                .on_change(move |checked, _, cx| {
                    let checked = *checked;
                    let _ = page.update(cx, |page, cx| {
                        page.update_sidebar_nav(|n| n.sidebar_auto_follow = checked, cx);
                    });
                })
        };
        let activity_time_switch = {
            let page = cx.entity().downgrade();
            Switch::new("layout-sidebar-activity-time")
                .checked(nav_settings.sidebar_activity_time)
                .on_change(move |checked, _, cx| {
                    let checked = *checked;
                    let _ = page.update(cx, |page, cx| {
                        page.update_sidebar_nav(|n| n.sidebar_activity_time = checked, cx);
                    });
                })
        };

        v_flex()
            .id("layout-page")
            .w_full()
            .gap(SETTINGS_PAGE_GAP)
            .child(settings_group(
                "侧边栏",
                Some("拖动下方滑块或侧栏分割条都会同步这一数值"),
                vec![
                    setting_row(
                        "侧栏宽度",
                        "180–380 px；折叠状态由 ⌘B 或侧栏顶栏按钮控制",
                        width_slider,
                        cx,
                    ),
                    setting_row(
                        "悬停显示侧边栏",
                        "侧边栏收起时，鼠标悬停在展开按钮上即临时浮出显示",
                        hover_switch.into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "自动跟随当前会话",
                        "切换会话时自动展开所属工作区以定位当前会话",
                        auto_follow_switch.into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "在会话行显示最近活动时间",
                        "空闲会话行尾显示 <1m、5m、2h 等紧凑相对时间",
                        activity_time_switch.into_any_element(),
                        cx,
                    ),
                ],
                cx,
            ))
            .child(toolbar_card)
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
