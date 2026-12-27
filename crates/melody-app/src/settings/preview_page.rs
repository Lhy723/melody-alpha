//! 临时「组件预览」设置页（第 2 批）：集中展示侧栏账户菜单、上下文面板、
//! 会话搜索与 Toast、工作流蓝图节点、会话大纲轨与命令面板的 Kettu 对齐效果。

use std::time::Instant;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    box_shadow,
    button::{Button, ButtonVariants as _},
    h_flex,
    popover::Popover,
    v_flex, ActiveTheme as _, Icon, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app_state::AppState;
use crate::motion::{
    ease_standard, presence_offset, presence_opacity, transition_id, InterruptibleTransition,
    PresenceTransition, DURATION_GLIDE, DURATION_OPEN, DURATION_STANDARD,
};
use crate::shell::sidebar::{
    render_account_menu_panel, render_account_trigger_content, AccountMenuProps,
};
use crate::shell::workbench::outline;
use crate::theme_bridge;

/// 上下文面板预览页签。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DemoPaneTab {
    Files,
    Git,
    Preview,
}

/// Toast 演示类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DemoToastKind {
    Success,
    Warning,
    Error,
}

/// 命令面板范围过滤。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DemoCmdScope {
    All,
    Sessions,
    Settings,
}

/// 临时组件展示页（第 2 批）。
pub struct PreviewPage {
    app_state: Entity<AppState>,
    // 1. 侧栏底栏账户行 & 菜单
    account_menu_open: bool,
    account_paid: bool,
    account_menu_presence: PresenceTransition,
    // 2. 上下文面板 Tab + Git + 文件树
    pane_tab: DemoPaneTab,
    pane_tab_indicator: InterruptibleTransition,
    pane_tab_dir: f32,
    pane_tab_seq: u64,
    folder_open: bool,
    folder_presence: PresenceTransition,
    staged: [bool; 3],
    // 3. 会话内搜索条 & 全局 Toast
    find_index: usize,
    find_case: bool,
    find_regex: bool,
    toast_kind: DemoToastKind,
    toast_visible: bool,
    toast_seq: u64,
    toast_presence: PresenceTransition,
    // 4. 工作流蓝图节点 & 人工拍板节点
    wf_selected: usize,
    // 5. 会话大纲轨（Kettu 鱼眼跟随指针）
    outline_active: usize,
    outline_hovered: Option<usize>,
    outline_hover_progress: InterruptibleTransition,
    outline_open: bool,
    // 6. 命令面板（Scope 滑动 + 列表高度 320ms 伸缩 + 药丸 90ms 滑行）
    cmd_scope: DemoCmdScope,
    cmd_scope_indicator: InterruptibleTransition,
    cmd_scope_seq: u64,
    cmd_list_height: InterruptibleTransition,
    cmd_selected: usize,
    cmd_pill_y: InterruptibleTransition,
}

impl PreviewPage {
    /// 创建第 2 批组件预览页。
    pub fn new(app_state: Entity<AppState>, _cx: &mut Context<Self>) -> Self {
        Self {
            app_state,
            account_menu_open: false,
            account_paid: true,
            account_menu_presence: PresenceTransition::new(false, DURATION_STANDARD),
            pane_tab: DemoPaneTab::Git,
            pane_tab_indicator: InterruptibleTransition::new(1.0, DURATION_GLIDE),
            pane_tab_dir: 1.0,
            pane_tab_seq: 0,
            folder_open: true,
            folder_presence: PresenceTransition::new(true, DURATION_OPEN),
            staged: [true, false, false],
            find_index: 2,
            find_case: false,
            find_regex: false,
            toast_kind: DemoToastKind::Success,
            toast_visible: true,
            toast_seq: 0,
            toast_presence: PresenceTransition::new(true, DURATION_STANDARD),
            wf_selected: 1,
            outline_active: 1,
            outline_hovered: None,
            outline_hover_progress: InterruptibleTransition::new(0.0, DURATION_STANDARD),
            outline_open: true,
            cmd_scope: DemoCmdScope::All,
            cmd_scope_indicator: InterruptibleTransition::new(
                0.0,
                std::time::Duration::from_millis(140),
            ),
            cmd_scope_seq: 0,
            cmd_list_height: InterruptibleTransition::new(152.0, DURATION_OPEN),
            cmd_selected: 0,
            cmd_pill_y: InterruptibleTransition::new(0.0, std::time::Duration::from_millis(90)),
        }
    }

    fn section_card(
        title: &'static str,
        note: &'static str,
        controls: impl IntoElement,
        body: impl IntoElement,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        v_flex()
            .w_full()
            .gap(px(10.))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        v_flex()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(theme.muted_foreground)
                                    .child(note),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap(px(4.))
                            .items_center()
                            .child(controls),
                    ),
            )
            .child(
                v_flex()
                    .w_full()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme.border.alpha(if is_dark { 0.6 } else { 0.55 }))
                    .bg(if is_dark {
                        theme.background.alpha(0.6)
                    } else {
                        theme.background
                    })
                    .p(px(18.))
                    .gap(px(12.))
                    .child(body),
            )
            .into_any_element()
    }

    fn pill_toggle(
        id: impl Into<ElementId>,
        label: &'static str,
        active: bool,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let weak = cx.entity().downgrade();
        let bg = if active {
            theme.primary.alpha(0.12)
        } else {
            theme.muted.alpha(0.32)
        };
        let fg = if active {
            theme.primary
        } else {
            theme.muted_foreground
        };
        let hover_bg = theme.muted.alpha(0.55);
        div()
            .id(id)
            .h(px(24.))
            .px(px(9.))
            .rounded(px(999.))
            .bg(bg)
            .border_1()
            .border_color(if active {
                theme.primary.alpha(0.35)
            } else {
                theme.border.alpha(0.45)
            })
            .flex()
            .items_center()
            .cursor_pointer()
            .hover(move |style| style.bg(if active { bg } else { hover_bg }))
            .text_size(px(12.))
            .font_weight(if active {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .text_color(fg)
            .on_click(move |_, _, cx| {
                let _ = weak.update(cx, |this, cx| {
                    on_click(this, cx);
                    cx.notify();
                });
            })
            .child(label)
            .into_any_element()
    }

    /// 1. 侧栏底栏账户行 & AccountMenu 弹出卡（直接复用 `shell/sidebar.rs` 的真实渲染函数）
    fn render_account_demo(
        &mut self,
        now: Instant,
        reduce_motion: bool,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.account_menu_presence
            .set_open(self.account_menu_open, now, reduce_motion);
        if self.account_menu_presence.is_running(now) {
            window.request_animation_frame();
        }
        let visible = self.account_menu_open || self.account_menu_presence.is_mounted(now);
        let progress = self.account_menu_presence.progress(now);

        let theme = cx.theme();
        let weak_menu = cx.entity().downgrade();
        let hover_fill = theme.muted.alpha(0.35);
        let display_name = self
            .app_state
            .read(cx)
            .config_snapshot()
            .sidebar_nav
            .display_name
            .clone();
        let display_name = if display_name.trim().is_empty() {
            "星音".to_string()
        } else {
            display_name
        };

        let trigger = Button::new("pv-account-trigger")
            .ghost()
            .flex_1()
            .min_w_0()
            .h(px(30.))
            .px(px(6.))
            .rounded(px(7.))
            .when(visible, |el| el.bg(hover_fill))
            .child(render_account_trigger_content(
                &display_name,
                theme.muted.alpha(0.75),
                theme.foreground,
            ));

        let mut popover = Popover::new("pv-account-popover")
            .anchor(Anchor::BottomLeft)
            .offset(px(6.))
            .appearance(false)
            .overlay_closable(true)
            .open(visible)
            .on_open_change(move |open, _, cx| {
                let open = *open;
                let _ = weak_menu.update(cx, |this, cx| {
                    this.account_menu_open = open;
                    let rm = this.app_state.read(cx).reduce_motion();
                    this.account_menu_presence
                        .set_open(open, Instant::now(), rm);
                    cx.notify();
                });
            })
            .trigger(trigger);

        if visible {
            let version_label = format!("v{}", env!("CARGO_PKG_VERSION"));
            let badge = if self.account_paid {
                Some(("Pro", true))
            } else {
                Some(("本地", false))
            };
            let host_subtitle = if cfg!(target_os = "macos") {
                "这台 Mac · 本地模式"
            } else {
                "这台电脑 · 本地模式"
            };
            let panel = render_account_menu_panel(
                AccountMenuProps {
                    id_prefix: "pv-account-menu",
                    display_name: &display_name,
                    subtitle: host_subtitle,
                    badge,
                    version: &version_label,
                    progress,
                    on_usage: None,
                    on_updates: None,
                    on_shortcuts: None,
                    on_settings: None,
                },
                theme,
            );
            popover = popover.child(panel);
        }

        let footer_preview = h_flex()
            .w(px(236.))
            .h(px(46.))
            .px(px(7.))
            .pt(px(2.))
            .pb(px(10.))
            .gap(px(4.))
            .items_center()
            .rounded(px(8.))
            .bg(theme.sidebar)
            .border_1()
            .border_color(theme.border.alpha(0.45))
            .child(div().flex_1().min_w_0().child(popover))
            .child(
                Button::new("pv-footer-device")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::MonitorSmartphone).size_4())
                    .tooltip("本机信息与版本"),
            )
            .child(
                Button::new("pv-footer-settings")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::Settings).size_4())
                    .tooltip("设置"),
            );

        let controls = h_flex().gap(px(4.)).child(Self::pill_toggle(
            "pv-acc-plan",
            if self.account_paid {
                "Pro 标签"
            } else {
                "本地标签"
            },
            self.account_paid,
            |this, _| this.account_paid = !this.account_paid,
            cx,
        ));

        Self::section_card(
            "1. 侧栏账户行与菜单 AccountMenu（与真实侧栏同源）",
            "直接复用 sidebar.rs 的触发行与弹出卡：无边框透明触发行 + 独立工具按钮 + 260px 分组弹出卡",
            controls,
            h_flex().w_full().child(footer_preview),
            cx,
        )
    }

    /// 2. 上下文面板 Tab 栏、Git 变更行与文件树（`panes.css`）
    fn render_context_panel_demo(
        &mut self,
        now: Instant,
        reduce_motion: bool,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.folder_presence
            .set_open(self.folder_open, now, reduce_motion);
        if self.folder_presence.is_running(now) {
            window.request_animation_frame();
        }
        let folder_mounted = self.folder_presence.is_mounted(now);
        let folder_progress = self.folder_presence.progress(now);

        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let weak = cx.entity().downgrade();
        let hover_bg = theme.muted.alpha(if is_dark { 0.30 } else { 0.38 });

        let tab_idx = |t: DemoPaneTab| match t {
            DemoPaneTab::Files => 0usize,
            DemoPaneTab::Git => 1,
            DemoPaneTab::Preview => 2,
        };
        let active_idx = tab_idx(self.pane_tab);
        self.pane_tab_indicator
            .retarget(active_idx as f32, now, reduce_motion);
        if self.pane_tab_indicator.is_running(now) {
            window.request_animation_frame();
        }
        let indicator_pos = self.pane_tab_indicator.value_at(now);
        const PANE_TAB_W: f32 = 58.0;
        let pane_tab_dir = self.pane_tab_dir;
        let pane_tab_seq = self.pane_tab_seq;

        let tab_btn = |id: &'static str, label: &'static str, tab: DemoPaneTab, _icon: IconName| {
            let active = self.pane_tab == tab;
            let weak_t = cx.entity().downgrade();
            div()
                .id(id)
                .relative()
                .w(px(PANE_TAB_W))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(12.5))
                .font_weight(if active {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if active {
                    theme.foreground
                } else {
                    theme.muted_foreground.alpha(0.82)
                })
                .hover(move |s| s.text_color(theme.foreground))
                .on_click(move |_, _, cx| {
                    let _ = weak_t.update(cx, |this, cx| {
                        if this.pane_tab != tab {
                            let old = match this.pane_tab {
                                DemoPaneTab::Files => 0,
                                DemoPaneTab::Git => 1,
                                DemoPaneTab::Preview => 2,
                            };
                            let new = match tab {
                                DemoPaneTab::Files => 0,
                                DemoPaneTab::Git => 1,
                                DemoPaneTab::Preview => 2,
                            };
                            this.pane_tab_dir = if new >= old { 1.0 } else { -1.0 };
                            this.pane_tab = tab;
                            this.pane_tab_seq = this.pane_tab_seq.wrapping_add(1);
                            cx.notify();
                        }
                    });
                })
                .child(label)
        };

        let tab_indicator = div()
            .absolute()
            .left(px(indicator_pos * PANE_TAB_W + 8.0))
            .bottom(px(0.))
            .w(px(PANE_TAB_W - 16.0))
            .h(px(2.))
            .rounded_t(px(2.))
            .bg(theme.primary);

        let header = h_flex()
            .w_full()
            .h(px(36.))
            .px(px(8.))
            .border_b_1()
            .border_color(theme.border.alpha(0.55))
            .items_center()
            .bg(theme.muted.alpha(if is_dark { 0.2 } else { 0.25 }))
            .child(
                h_flex()
                    .relative()
                    .h_full()
                    .child(tab_btn(
                        "pv-pane-files",
                        "文件",
                        DemoPaneTab::Files,
                        IconName::Folder,
                    ))
                    .child(tab_btn(
                        "pv-pane-git",
                        "Git · 3",
                        DemoPaneTab::Git,
                        IconName::GitBranch,
                    ))
                    .child(tab_btn(
                        "pv-pane-prev",
                        "预览",
                        DemoPaneTab::Preview,
                        IconName::Eye,
                    ))
                    .child(tab_indicator),
            )
            .child(div().flex_1())
            .child(
                Button::new("pv-pane-max")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Maximize2),
            )
            .child(
                Button::new("pv-pane-close")
                    .ghost()
                    .xsmall()
                    .icon(IconName::X),
            );

        let git_rows = [
            (
                "M",
                "view.rs",
                "crates/melody-app/src/shell/workbench",
                "+128 −42",
                theme.warning,
            ),
            (
                "A",
                "preview_page.rs",
                "crates/melody-app/src/settings",
                "+640",
                theme.success,
            ),
            (
                "D",
                "legacy_chip.rs",
                "crates/melody-app/src/shell",
                "−84",
                theme.danger,
            ),
        ];
        let body: AnyElement = match self.pane_tab {
            DemoPaneTab::Git => {
                let mut list = v_flex().w_full().p(px(8.)).gap(px(2.));
                for (i, (code, name, dir, stat, tone)) in git_rows.iter().enumerate() {
                    let is_staged = self.staged[i];
                    let weak_s = cx.entity().downgrade();
                    list = list.child(
                        h_flex()
                            .id(SharedString::from(format!("pv-git-{i}")))
                            .w_full()
                            .h(px(32.))
                            .px(px(8.))
                            .gap(px(8.))
                            .items_center()
                            .rounded(px(7.))
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(move |_, _, cx| {
                                let _ = weak_s.update(cx, |this, cx| {
                                    this.staged[i] = !this.staged[i];
                                    cx.notify();
                                });
                            })
                            .child(
                                div()
                                    .size(px(14.))
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(if is_staged {
                                        theme.primary
                                    } else {
                                        theme.border
                                    })
                                    .bg(if is_staged {
                                        theme.primary
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(is_staged, |el| {
                                        el.child(
                                            Icon::new(IconName::Check)
                                                .with_size(px(10.))
                                                .text_color(theme.primary_foreground),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .w(px(14.))
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(*tone)
                                    .child(*code),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child(*name),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(theme.muted_foreground.alpha(0.75))
                                    .child(*dir),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_size(px(11.5))
                                    .text_color(theme.muted_foreground)
                                    .child(*stat),
                            ),
                    );
                }
                list.into_any_element()
            }
            DemoPaneTab::Files => v_flex()
                .w_full()
                .p(px(8.))
                .gap(px(1.))
                .child(
                    h_flex()
                        .id("pv-tree-folder")
                        .h(px(28.))
                        .px(px(6.))
                        .gap(px(6.))
                        .items_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(move |_, _, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.folder_open = !this.folder_open;
                                cx.notify();
                            });
                        })
                        .child(
                            Icon::new(IconName::ChevronRight)
                                .with_size(px(12.))
                                .text_color(theme.muted_foreground)
                                .rotate(percentage(0.25 * folder_progress)),
                        )
                        .child(
                            Icon::new(IconName::Folder)
                                .with_size(px(13.))
                                .text_color(theme.muted_foreground),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(theme.foreground)
                                .child("workbench"),
                        ),
                )
                .when(folder_mounted, |this| {
                    this.child(
                        div()
                            .w_full()
                            .overflow_hidden()
                            .h(px(84. * folder_progress))
                            .opacity(presence_opacity(folder_progress))
                            .child(
                                v_flex()
                                    .w_full()
                                    .pl(px(22.))
                                    .gap(px(1.))
                                    .child(
                                        h_flex()
                                            .h(px(27.))
                                            .px(px(6.))
                                            .gap(px(6.))
                                            .items_center()
                                            .rounded(px(6.))
                                            .hover(move |s| s.bg(hover_bg))
                                            .child(
                                                Icon::new(IconName::FileText)
                                                    .with_size(px(12.5))
                                                    .text_color(theme.muted_foreground),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.5))
                                                    .text_color(theme.foreground)
                                                    .child("view.rs"),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .h(px(27.))
                                            .px(px(6.))
                                            .gap(px(6.))
                                            .items_center()
                                            .rounded(px(6.))
                                            .hover(move |s| s.bg(hover_bg))
                                            .child(
                                                Icon::new(IconName::FileText)
                                                    .with_size(px(12.5))
                                                    .text_color(theme.muted_foreground),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.5))
                                                    .text_color(theme.foreground)
                                                    .child("home_composer.rs"),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .h(px(27.))
                                            .px(px(6.))
                                            .gap(px(6.))
                                            .items_center()
                                            .rounded(px(6.))
                                            .hover(move |s| s.bg(hover_bg))
                                            .child(
                                                Icon::new(IconName::FileText)
                                                    .with_size(px(12.5))
                                                    .text_color(theme.muted_foreground),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.5))
                                                    .text_color(theme.foreground)
                                                    .child("workspace_hover.rs"),
                                            ),
                                    ),
                            ),
                    )
                })
                .into_any_element(),
            DemoPaneTab::Preview => div()
                .w_full()
                .p(px(18.))
                .text_size(px(12.5))
                .text_color(theme.muted_foreground)
                .child("Markdown / HTML / 图片预览占位区域")
                .into_any_element(),
        };

        let body_animated = if reduce_motion {
            body
        } else {
            div()
                .w_full()
                .child(body)
                .with_animation(
                    transition_id("pv-pane-body", "", pane_tab_seq),
                    Animation::new(DURATION_STANDARD).with_easing(ease_standard),
                    move |this, delta| {
                        this.opacity(0.25 + 0.75 * delta)
                            .relative()
                            .left(px(12.0 * pane_tab_dir * (1.0 - delta)))
                    },
                )
                .into_any_element()
        };
        let sheet = v_flex()
            .w_full()
            .rounded(px(10.))
            .border_1()
            .border_color(theme.border.alpha(0.6))
            .overflow_hidden()
            .child(header)
            .child(body_animated);

        Self::section_card(
            "2. 上下文面板 Tab 栏、Git 变更与文件树",
            "切到「文件」可体验高度裁切折叠动画；Git 行点击切换暂存态",
            div(),
            sheet,
            cx,
        )
    }

    /// 3. 会话内搜索条 FindBar & 全局通知 Toaster
    fn render_find_and_toast_demo(
        &mut self,
        now: Instant,
        reduce_motion: bool,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.toast_presence
            .set_open(self.toast_visible, now, reduce_motion);
        if self.toast_presence.is_running(now) {
            window.request_animation_frame();
        }
        let toast_mounted = self.toast_presence.is_mounted(now);
        let toast_progress = self.toast_presence.progress(now);

        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let weak_prev = cx.entity().downgrade();
        let weak_next = cx.entity().downgrade();
        let weak_case = cx.entity().downgrade();
        let weak_regex = cx.entity().downgrade();
        let weak_close_toast = cx.entity().downgrade();

        let toggle_chip = |id: &'static str, label: &'static str, on: bool| {
            div()
                .id(id)
                .h(px(22.))
                .px(px(6.))
                .rounded(px(5.))
                .flex()
                .items_center()
                .cursor_pointer()
                .bg(if on {
                    theme.primary.alpha(0.14)
                } else {
                    gpui::transparent_black()
                })
                .text_size(px(11.5))
                .font_family(theme.mono_font_family.clone())
                .text_color(if on {
                    theme.primary
                } else {
                    theme.muted_foreground
                })
                .child(label)
        };

        let find_bar = h_flex()
            .w_full()
            .max_w(px(420.))
            .h(px(36.))
            .px(px(10.))
            .gap(px(6.))
            .items_center()
            .rounded(px(10.))
            .border_1()
            .border_color(theme.border.alpha(0.65))
            .bg(if is_dark {
                gpui::rgb(0x1c1c1f).into()
            } else {
                theme.background
            })
            .shadow(vec![box_shadow(
                px(0.),
                px(4.),
                px(14.),
                px(0.),
                gpui::black().alpha(if is_dark { 0.35 } else { 0.08 }),
            )])
            .child(
                Icon::new(IconName::Search)
                    .with_size(px(13.))
                    .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .flex_1()
                    .text_size(px(13.))
                    .text_color(theme.foreground)
                    .child("ToolCallCard"),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(theme.muted_foreground)
                    .child(format!("{} / 5", self.find_index)),
            )
            .child(
                toggle_chip("pv-find-case", "Aa", self.find_case).on_click(move |_, _, cx| {
                    let _ = weak_case.update(cx, |this, cx| {
                        this.find_case = !this.find_case;
                        cx.notify();
                    });
                }),
            )
            .child(
                toggle_chip("pv-find-regex", ".*", self.find_regex).on_click(move |_, _, cx| {
                    let _ = weak_regex.update(cx, |this, cx| {
                        this.find_regex = !this.find_regex;
                        cx.notify();
                    });
                }),
            )
            .child(div().w(px(1.)).h(px(14.)).bg(theme.border.alpha(0.55)))
            .child(
                Button::new("pv-find-prev")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ChevronUp)
                    .on_click(move |_, _, cx| {
                        let _ = weak_prev.update(cx, |this, cx| {
                            this.find_index = if this.find_index <= 1 {
                                5
                            } else {
                                this.find_index - 1
                            };
                            cx.notify();
                        });
                    }),
            )
            .child(
                Button::new("pv-find-next")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ChevronDown)
                    .on_click(move |_, _, cx| {
                        let _ = weak_next.update(cx, |this, cx| {
                            this.find_index = if this.find_index >= 5 {
                                1
                            } else {
                                this.find_index + 1
                            };
                            cx.notify();
                        });
                    }),
            );

        let (t_icon, t_color, t_title, t_desc) = match self.toast_kind {
            DemoToastKind::Success => (
                IconName::CircleCheck,
                theme.success,
                "已保存配置",
                "工作台偏好已同步写入本地 config.json",
            ),
            DemoToastKind::Warning => (
                IconName::TriangleAlert,
                theme.warning,
                "检测到未提交改动",
                "切换分支前建议先提交当前更改",
            ),
            DemoToastKind::Error => (
                IconName::CircleX,
                theme.danger,
                "复制失败",
                "剪贴板回读不一致，请重试",
            ),
        };

        let toast_el = toast_mounted.then(|| {
            let op = presence_opacity(toast_progress);
            let sh = op * op * op;
            h_flex()
                .w(px(360.))
                .px(px(12.))
                .py(px(10.))
                .gap(px(10.))
                .items_start()
                .rounded(px(12.))
                .border_1()
                .border_color(theme.border.alpha(0.65))
                .bg(if is_dark {
                    gpui::rgb(0x1c1c1f).into()
                } else {
                    theme.background
                })
                .shadow(vec![
                    box_shadow(
                        px(0.),
                        px(6.),
                        px(18.),
                        px(0.),
                        gpui::black().alpha(0.10 * sh),
                    ),
                    box_shadow(
                        px(0.),
                        px(1.),
                        px(3.),
                        px(0.),
                        gpui::black().alpha(0.06 * sh),
                    ),
                ])
                .opacity(op)
                .relative()
                .top(presence_offset(toast_progress))
                .child(
                    Icon::new(t_icon)
                        .with_size(px(16.))
                        .text_color(t_color)
                        .flex_shrink_0(),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child(t_title),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme.muted_foreground)
                                .child(t_desc),
                        ),
                )
                .child(
                    Button::new("pv-toast-undo")
                        .ghost()
                        .xsmall()
                        .label("撤销")
                        .on_click(move |_, _, cx| {
                            let _ = weak_close_toast.update(cx, |this, cx| {
                                this.toast_visible = false;
                                cx.notify();
                            });
                        }),
                )
                .with_animation(
                    transition_id("pv-toast-swap", "", self.toast_seq),
                    Animation::new(DURATION_STANDARD).with_easing(ease_standard),
                    move |el, d| el.opacity(op * (0.4 + 0.6 * d)),
                )
        });

        let controls = h_flex()
            .gap(px(4.))
            .child(Self::pill_toggle(
                "pv-t-ok",
                "成功",
                self.toast_visible && self.toast_kind == DemoToastKind::Success,
                |this, _| {
                    this.toast_kind = DemoToastKind::Success;
                    this.toast_visible = true;
                    this.toast_seq = this.toast_seq.wrapping_add(1);
                },
                cx,
            ))
            .child(Self::pill_toggle(
                "pv-t-warn",
                "警告",
                self.toast_visible && self.toast_kind == DemoToastKind::Warning,
                |this, _| {
                    this.toast_kind = DemoToastKind::Warning;
                    this.toast_visible = true;
                    this.toast_seq = this.toast_seq.wrapping_add(1);
                },
                cx,
            ))
            .child(Self::pill_toggle(
                "pv-t-err",
                "错误",
                self.toast_visible && self.toast_kind == DemoToastKind::Error,
                |this, _| {
                    this.toast_kind = DemoToastKind::Error;
                    this.toast_visible = true;
                    this.toast_seq = this.toast_seq.wrapping_add(1);
                },
                cx,
            ));

        Self::section_card(
            "3. 会话搜索条 FindBar 与通知 Toaster",
            "搜索条支持前后跳转与正则/大小写开关；Toast 切换带淡入位移反馈",
            controls,
            v_flex()
                .w_full()
                .gap(px(14.))
                .child(find_bar)
                .child(div().w_full().min_h(px(62.)).children(toast_el)),
            cx,
        )
    }

    /// 4. 工作流精工蓝图节点（Kettu `workflow-start.css`：P1 双段卡 + H1 人工拍板虚线框）
    fn render_workflow_demo(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let card_bg: Hsla = if is_dark {
            gpui::rgb(0x1c1c1f).into()
        } else {
            theme.background
        };

        let step_card = |idx: usize,
                         num: &'static str,
                         title: &'static str,
                         spec: &'static str,
                         human: bool| {
            let selected = self.wf_selected == idx;
            let weak_s = cx.entity().downgrade();
            v_flex()
                .id(SharedString::from(format!("pv-wf-{idx}")))
                .w(px(196.))
                .rounded(px(12.))
                .overflow_hidden()
                .cursor_pointer()
                .bg(card_bg)
                .border_1()
                .when(human, |el| el.border_dashed())
                .border_color(if selected {
                    theme.primary
                } else if human {
                    theme.foreground.alpha(0.28)
                } else {
                    theme.border.alpha(0.65)
                })
                .shadow(vec![box_shadow(
                    px(0.),
                    px(if selected { 4. } else { 1. }),
                    px(if selected { 12. } else { 3. }),
                    px(0.),
                    if selected {
                        theme.primary.alpha(0.18)
                    } else {
                        gpui::black().alpha(if is_dark { 0.3 } else { 0.06 })
                    },
                )])
                .on_click(move |_, _, cx| {
                    let _ = weak_s.update(cx, |this, cx| {
                        this.wf_selected = idx;
                        cx.notify();
                    });
                })
                .child(
                    h_flex()
                        .h(px(38.))
                        .px(px(10.))
                        .gap(px(7.))
                        .items_center()
                        .child(
                            div()
                                .size(px(19.))
                                .flex_shrink_0()
                                .rounded(px(999.))
                                .bg(if human {
                                    theme.foreground
                                } else {
                                    theme.muted.alpha(0.45)
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(10.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if human {
                                    theme.background
                                } else {
                                    theme.muted_foreground
                                })
                                .child(num),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child(title),
                        )
                        .when(human, |el| {
                            el.child(
                                div()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(px(999.))
                                    .bg(theme.foreground.alpha(0.07))
                                    .text_size(px(10.5))
                                    .text_color(theme.muted_foreground)
                                    .child("拍板"),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .h(px(28.))
                        .px(px(10.))
                        .items_center()
                        .border_t_1()
                        .when(human, |el| el.border_dashed())
                        .border_color(theme.border.alpha(0.55))
                        .bg(if human {
                            gpui::transparent_black()
                        } else {
                            theme.muted.alpha(if is_dark { 0.25 } else { 0.22 })
                        })
                        .text_size(px(11.5))
                        .text_color(theme.muted_foreground)
                        .child(spec),
                )
        };

        let arrow = || {
            Icon::new(IconName::ArrowRight)
                .with_size(px(14.))
                .text_color(theme.muted_foreground.alpha(0.6))
                .flex_shrink_0()
        };

        let canvas = h_flex()
            .w_full()
            .p(px(18.))
            .gap(px(10.))
            .items_center()
            .justify_center()
            .rounded(px(12.))
            .border_1()
            .border_color(theme.border.alpha(0.55))
            .bg(theme.muted.alpha(if is_dark { 0.16 } else { 0.20 }))
            .child(step_card(0, "1", "调研需求", "OpenCode · Flash", false))
            .child(arrow())
            .child(step_card(1, "2", "人工确认方案", "等待审批后继续", true))
            .child(arrow())
            .child(step_card(
                2,
                "3",
                "实现与单测",
                "Claude Code · Sonnet",
                false,
            ));

        Self::section_card(
            "4. 工作流蓝图节点 WorkflowNode（点击切换选中）",
            "对齐 workflow-start.css：双段执行卡（标题 + 浅灰规格槽）与 H1 虚线人工拍板节点",
            div(),
            canvas,
            cx,
        )
    }

    /// 5. 会话大纲轨 Outline（Kettu 鱼眼跟随鼠标）& 命令面板 CommandMenu（Scope 滑动 + 列表高度伸缩 + 药丸滑行）
    fn render_outline_and_command_demo(
        &mut self,
        now: Instant,
        reduce_motion: bool,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let rail_open = self.outline_hovered.is_some();
        self.outline_hover_progress
            .retarget(if rail_open { 1.0 } else { 0.0 }, now, reduce_motion);
        if self.outline_hover_progress.is_running(now) {
            window.request_animation_frame();
        }
        let hover_t = self.outline_hover_progress.value_at(now);
        let dash_pitch = outline::rail_dash_pitch(hover_t);

        let scope_idx = |s: DemoCmdScope| match s {
            DemoCmdScope::All => 0usize,
            DemoCmdScope::Sessions => 1,
            DemoCmdScope::Settings => 2,
        };
        let active_scope_idx = scope_idx(self.cmd_scope);
        self.cmd_scope_indicator
            .retarget(active_scope_idx as f32, now, reduce_motion);
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let weak_out_toggle = cx.entity().downgrade();
        let weak_rail = cx.entity().downgrade();
        let hover_bg = theme.muted.alpha(if is_dark { 0.36 } else { 0.42 });

        let items = [
            "请你了解这个项目",
            "对齐模型选择器与权限胶囊",
            "搭建组件预览页",
            "逐项对齐会话页与动效",
        ];
        let mut rail = v_flex()
            .id("pv-outline-rail")
            .py(px(6.))
            .w(px(28.))
            .items_start()
            .on_hover(move |hovered, _, cx| {
                if !*hovered {
                    let _ = weak_rail.update(cx, |this, cx| {
                        if this.outline_hovered.take().is_some() {
                            cx.notify();
                        }
                    });
                }
            });
        let mut pop = v_flex()
            .flex_1()
            .p(px(5.))
            .gap(px(2.))
            .rounded(px(12.))
            .border_1()
            .border_color(theme.border.alpha(0.65))
            .bg(if is_dark {
                gpui::rgb(0x1c1c1f).into()
            } else {
                theme.background
            })
            .shadow(vec![
                box_shadow(px(0.), px(8.), px(24.), px(0.), gpui::black().alpha(0.12)),
                box_shadow(px(0.), px(2.), px(6.), px(0.), gpui::black().alpha(0.05)),
            ]);
        for (i, text) in items.iter().enumerate() {
            let active = self.outline_active == i;
            let distance = self.outline_hovered.map(|h| h.abs_diff(i));
            let target_len = outline::rail_dash_length(rail_open, distance, active);
            let rest_len = outline::rail_dash_length(false, None, active);
            let dash_w = rest_len + (target_len - rest_len) * hover_t;
            let pointed = distance == Some(0);
            let near = distance.is_some_and(|d| d <= 2);
            let weak_i = cx.entity().downgrade();
            let weak_h = cx.entity().downgrade();
            let weak_p = cx.entity().downgrade();
            rail = rail.child(
                div()
                    .id(SharedString::from(format!("pv-tick-{i}")))
                    .w(px(26.))
                    .h(px(dash_pitch))
                    .flex()
                    .items_center()
                    .justify_start()
                    .cursor_pointer()
                    .on_hover(move |hovered, _, cx| {
                        let _ = weak_h.update(cx, |this, cx| {
                            if *hovered {
                                if this.outline_hovered != Some(i) {
                                    this.outline_hovered = Some(i);
                                    cx.notify();
                                }
                            } else if this.outline_hovered == Some(i) {
                                this.outline_hovered = None;
                                cx.notify();
                            }
                        });
                    })
                    .on_click(move |_, _, cx| {
                        let _ = weak_i.update(cx, |this, cx| {
                            this.outline_active = i;
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .w(px(dash_w))
                            .h(px(if active || pointed { 2.5 } else { 2. }))
                            .rounded(px(2.))
                            .bg(if pointed {
                                theme.foreground
                            } else if active {
                                theme.primary
                            } else if near {
                                theme.muted_foreground
                            } else {
                                theme.border.alpha(0.85)
                            }),
                    ),
            );
            pop = pop.child(
                div()
                    .id(SharedString::from(format!("pv-out-{i}")))
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .bg(if active || pointed {
                        theme.primary.alpha(if active { 0.12 } else { 0.08 })
                    } else {
                        gpui::transparent_black()
                    })
                    .hover(move |s| {
                        s.bg(if active {
                            theme.primary.alpha(0.16)
                        } else {
                            hover_bg
                        })
                    })
                    .text_size(px(12.5))
                    .text_color(if active || pointed {
                        theme.primary
                    } else {
                        theme.foreground
                    })
                    .on_click(move |_, _, cx| {
                        let _ = weak_p.update(cx, |this, cx| {
                            this.outline_active = i;
                            cx.notify();
                        });
                    })
                    .child(*text),
            );
        }

        const SCOPE_W: f32 = 48.0;
        let scope_pos = self.cmd_scope_indicator.value_at(now);
        let scope_tab = |id: &'static str, label: &'static str, scope: DemoCmdScope| {
            let active = self.cmd_scope == scope;
            let weak_c = cx.entity().downgrade();
            div()
                .id(id)
                .w(px(SCOPE_W))
                .h(px(26.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(12.))
                .font_weight(if active {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if active {
                    theme.foreground
                } else {
                    theme.muted_foreground
                })
                .hover(move |s| s.text_color(theme.foreground))
                .on_click(move |_, _, cx| {
                    let _ = weak_c.update(cx, |this, cx| {
                        if this.cmd_scope != scope {
                            this.cmd_scope = scope;
                            this.cmd_selected = 0;
                            this.cmd_scope_seq = this.cmd_scope_seq.wrapping_add(1);
                            cx.notify();
                        }
                    });
                })
                .child(label)
        };

        let all_cmds: &[(IconName, &str, &str, &str, DemoCmdScope)] = &[
            (
                IconName::MessageCircle,
                "新建会话",
                "melody-alpha",
                "⌘N",
                DemoCmdScope::Sessions,
            ),
            (
                IconName::Search,
                "搜索消息",
                "跨全部项目",
                "⌘⇧F",
                DemoCmdScope::Sessions,
            ),
            (
                IconName::Settings,
                "设置：组件预览",
                "当前页面",
                "",
                DemoCmdScope::Settings,
            ),
            (
                IconName::Terminal,
                "切换终端抽屉",
                "工作台",
                "⌘J",
                DemoCmdScope::Settings,
            ),
        ];
        let filtered: Vec<_> = all_cmds
            .iter()
            .filter(|(_, _, _, _, s)| self.cmd_scope == DemoCmdScope::All || *s == self.cmd_scope)
            .collect();
        const CMD_ROW_H: f32 = 34.0;
        const CMD_ROW_GAP: f32 = 1.0;
        const CMD_PAD: f32 = 6.0;
        let target_list_h = filtered.len() as f32 * CMD_ROW_H
            + filtered.len().saturating_sub(1) as f32 * CMD_ROW_GAP
            + CMD_PAD * 2.0;
        let target_pill_y = self.cmd_selected as f32 * (CMD_ROW_H + CMD_ROW_GAP);
        self.cmd_list_height
            .retarget(target_list_h, now, reduce_motion);
        self.cmd_pill_y.retarget(target_pill_y, now, reduce_motion);
        if self.cmd_scope_indicator.is_running(now)
            || self.cmd_list_height.is_running(now)
            || self.cmd_pill_y.is_running(now)
        {
            window.request_animation_frame();
        }
        let anim_list_h = self.cmd_list_height.value_at(now);
        let anim_pill_y = self.cmd_pill_y.value_at(now);

        let mut cmd_rows = v_flex().relative().w_full().gap(px(CMD_ROW_GAP)).child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(anim_pill_y))
                .h(px(CMD_ROW_H))
                .rounded(px(7.))
                .bg(hover_bg),
        );
        for (idx, (icon, title, sub, sc, _)) in filtered.iter().enumerate() {
            let weak_row = cx.entity().downgrade();
            cmd_rows = cmd_rows.child(
                h_flex()
                    .id(SharedString::from(format!("pv-cmd-{idx}")))
                    .w_full()
                    .h(px(CMD_ROW_H))
                    .px(px(8.))
                    .gap(px(8.))
                    .items_center()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg.alpha(0.45)))
                    .on_click(move |_, _, cx| {
                        let _ = weak_row.update(cx, |this, cx| {
                            this.cmd_selected = idx;
                            cx.notify();
                        });
                    })
                    .child(
                        Icon::new(*icon)
                            .with_size(px(14.))
                            .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(theme.foreground)
                            .child(*title),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(11.5))
                            .text_color(theme.muted_foreground.alpha(0.75))
                            .child(*sub),
                    )
                    .when(!sc.is_empty(), |el| {
                        el.child(
                            div()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(theme.muted.alpha(0.35))
                                .text_size(px(10.5))
                                .text_color(theme.muted_foreground)
                                .child(*sc),
                        )
                    }),
            );
        }
        let cmd_rows_el = if reduce_motion {
            cmd_rows.into_any_element()
        } else {
            cmd_rows
                .with_animation(
                    transition_id("pv-cmd-scope-rows", "", self.cmd_scope_seq),
                    Animation::new(std::time::Duration::from_millis(140))
                        .with_easing(ease_standard),
                    |this, delta| this.opacity(0.3 + 0.7 * delta),
                )
                .into_any_element()
        };
        let cmd_list = div()
            .w_full()
            .h(px(anim_list_h))
            .overflow_hidden()
            .p(px(CMD_PAD))
            .child(cmd_rows_el);

        let cmd_card = v_flex()
            .w_full()
            .max_w(px(540.))
            .rounded(px(12.))
            .border_1()
            .border_color(theme.border.alpha(0.65))
            .bg(if is_dark {
                gpui::rgb(0x1c1c1f).into()
            } else {
                theme.background
            })
            .shadow(vec![
                box_shadow(
                    px(0.),
                    px(18.),
                    px(48.),
                    px(0.),
                    gpui::black().alpha(if is_dark { 0.42 } else { 0.16 }),
                ),
                box_shadow(
                    px(0.),
                    px(3.),
                    px(10.),
                    px(0.),
                    gpui::black().alpha(if is_dark { 0.2 } else { 0.06 }),
                ),
            ])
            .overflow_hidden()
            .child(
                h_flex()
                    .h(px(40.))
                    .px(px(12.))
                    .gap(px(8.))
                    .items_center()
                    .border_b_1()
                    .border_color(theme.border.alpha(0.5))
                    .child(
                        Icon::new(IconName::Search)
                            .with_size(px(14.))
                            .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(13.5))
                            .text_color(theme.muted_foreground)
                            .child("输入命令、会话或设置…"),
                    ),
            )
            .child(
                h_flex()
                    .px(px(8.))
                    .py(px(6.))
                    .border_b_1()
                    .border_color(theme.border.alpha(0.45))
                    .child(
                        h_flex()
                            .relative()
                            .child(
                                div()
                                    .absolute()
                                    .left(px(scope_pos * SCOPE_W))
                                    .top_0()
                                    .w(px(SCOPE_W))
                                    .h(px(26.))
                                    .rounded(px(6.))
                                    .bg(theme.muted.alpha(0.55)),
                            )
                            .child(scope_tab("pv-cs-all", "全部", DemoCmdScope::All))
                            .child(scope_tab("pv-cs-ses", "会话", DemoCmdScope::Sessions))
                            .child(scope_tab("pv-cs-set", "设置", DemoCmdScope::Settings)),
                    ),
            )
            .child(cmd_list);

        let controls = h_flex().gap(px(4.)).child(Self::pill_toggle(
            "pv-out-toggle",
            if self.outline_open {
                "收起大纲"
            } else {
                "展开大纲"
            },
            self.outline_open,
            |this, _| this.outline_open = !this.outline_open,
            cx,
        ));
        let _ = weak_out_toggle;

        Self::section_card(
            "5. 会话大纲轨 Outline 与命令面板 CommandMenu",
            "左侧窄轨刻线（当前主色 16px）+ 展开浮层（primary 12% 淡底）+ 540px 命令面板",
            controls,
            v_flex()
                .w_full()
                .gap(px(14.))
                .child(
                    h_flex()
                        .w_full()
                        .gap(px(10.))
                        .items_start()
                        .child(rail)
                        .when(self.outline_open, |el| el.child(pop)),
                )
                .child(cmd_card),
            cx,
        )
    }
}

impl Render for PreviewPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let typography = theme_bridge::typography(self.app_state.read(cx).appearance());

        v_flex()
            .id("settings-preview-page")
            .w_full()
            .max_w(px(780.))
            .gap(px(22.))
            .child(
                div()
                    .w_full()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(cx.theme().primary.alpha(0.08))
                    .border_1()
                    .border_color(cx.theme().primary.alpha(0.25))
                    .text_size(px(typography.small_size))
                    .text_color(cx.theme().foreground)
                    .child("临时预览页（第 2 批）：侧栏账户菜单、上下文面板、搜索条与 Toast、工作流蓝图节点、会话大纲轨与命令面板。"),
            )
            .child(self.render_account_demo(now, reduce_motion, window, cx))
            .child(self.render_context_panel_demo(now, reduce_motion, window, cx))
            .child(self.render_find_and_toast_demo(now, reduce_motion, window, cx))
            .child(self.render_workflow_demo(cx))
            .child(self.render_outline_and_command_demo(now, reduce_motion, window, cx))
    }
}
