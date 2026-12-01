//! 主内容区「资料空间」主页（图一还原）。
//!
//! 组成：大标题 + 圆角搜索框 + 深色「创建 ⌄」下拉菜单，胶囊筛选标签
//! （`gpui-component` 0.11 的 `TabBar` + `Tab`，`TabVariant::Pill`），
//! 右侧网格/列表视图切换（状态持久化到 `config.layout.view_mode`），
//! 以及列表/网格两种内容视图。
//!
//! 所有筛选都作用在 [`crate::workspace::library_data`] 的静态示例数据上：
//! 搜索框的每次输入只触发一次 `cx.notify()`，过滤在渲染时完成。

use std::collections::BTreeSet;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    avatar::Avatar,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu, PopupMenuItem},
    tab::{Tab, TabBar},
    v_flex, ActiveTheme as _, Icon, Selectable as _, Sizable as _, StyledExt as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::ContentViewMode;

use crate::app_state::AppState;
use crate::shell::{RouteRequest, ShellRoute};
use crate::theme_bridge::ShellPalette;
use crate::workspace::element_id;
use crate::workspace::library_data::{filter_entries, LibraryCategory, LibraryEntry};

/// 主区左右内边距。
const CONTENT_PADDING_X: Pixels = px(24.);
/// 胶囊搜索框宽度。
const SEARCH_WIDTH: Pixels = px(248.);
/// 胶囊控件统一高度（搜索框与「创建」按钮对齐）。
const PILL_HEIGHT: Pixels = px(32.);
/// 视图切换组的外框高度（与胶囊筛选标签等高）。
const VIEW_TOGGLE_HEIGHT: Pixels = px(26.);
/// 视图切换组内单个图标按钮的尺寸。
const VIEW_TOGGLE_ITEM: Pixels = px(20.);
/// 让任意尺寸的控件变成全圆角胶囊的半径（远大于高度的一半，由渲染器收敛）。
const PILL_RADIUS: Pixels = px(999.);

/// 「资料空间」主页。
pub struct HomeView {
    app_state: Entity<AppState>,
    search: Entity<InputState>,
    category: LibraryCategory,
    selected: BTreeSet<&'static str>,
    on_navigate: RouteRequest,
    _search_observation: Subscription,
    _app_state_observation: Subscription,
}

impl HomeView {
    /// 构造主页视图。
    pub fn new(
        app_state: Entity<AppState>,
        on_navigate: RouteRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索条目、类型或所有者"));
        let search_observation = cx.subscribe(&search, |_, _, _: &InputEvent, cx| cx.notify());
        let app_state_observation = cx.observe(&app_state, |_, _, cx| cx.notify());

        Self {
            app_state,
            search,
            category: LibraryCategory::default(),
            selected: BTreeSet::new(),
            on_navigate,
            _search_observation: search_observation,
            _app_state_observation: app_state_observation,
        }
    }

    /// 由侧边栏「搜索」入口触发：切到资料空间后把焦点交给搜索框。
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |state, cx| state.focus(window, cx));
    }

    fn set_category(&mut self, category: LibraryCategory, cx: &mut Context<Self>) {
        if self.category == category {
            return;
        }
        self.category = category;
        cx.notify();
    }

    fn set_view_mode(&mut self, mode: ContentViewMode, cx: &mut Context<Self>) {
        self.app_state
            .update(cx, |state, cx| state.set_view_mode(mode, cx));
    }

    fn toggle_selection(&mut self, id: &'static str, checked: bool, cx: &mut Context<Self>) {
        if checked {
            self.selected.insert(id);
        } else {
            self.selected.remove(id);
        }
        cx.notify();
    }

    /// 深色「创建 ⌄」胶囊按钮。
    fn render_create_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        // 浅色主题用近黑的主按钮，深色主题回落到强调色，两种模式都保持“深色主按钮”的视觉层级。
        let (bg, fg, hover_bg, active_bg) = if theme.mode.is_dark() {
            (
                theme.primary,
                theme.primary_foreground,
                theme.primary_hover,
                theme.primary_active,
            )
        } else {
            (
                theme.foreground,
                theme.background,
                theme.foreground.opacity(0.88),
                theme.foreground.opacity(0.78),
            )
        };
        // 用自定义变体接管 hover/active 底色：`Button` 内部已经注册过 hover 样式，
        // 外面再调一次 `.hover()` 会触发 GPUI 的 “hover style already set” 断言。
        let variant = ButtonCustomVariant::new(cx)
            .color(transparent_black())
            .foreground(fg)
            .hover(hover_bg)
            .active(active_bg);
        let on_navigate = self.on_navigate.clone();

        Button::new("library-create")
            .custom(variant)
            .small()
            .label("创建")
            .dropdown_caret(true)
            .h(PILL_HEIGHT)
            .px(px(14.))
            .font_medium()
            // 全圆角胶囊：与左侧搜索框同为 32px 高，视觉上成组。
            .rounded(PILL_RADIUS)
            .bg(bg)
            .text_color(fg)
            .dropdown_menu(move |menu, _, _| {
                let menu = menu
                    .item(PopupMenuItem::new("新建页面").on_click(|_, _, _| {
                        tracing::debug!("新建页面：Wave 3 接入真实数据源");
                    }))
                    .item(PopupMenuItem::new("新建幻灯片").on_click(|_, _, _| {
                        tracing::debug!("新建幻灯片：Wave 3 接入真实数据源");
                    }))
                    .item(PopupMenuItem::new("新建电子表格").on_click(|_, _, _| {
                        tracing::debug!("新建电子表格：Wave 3 接入真实数据源");
                    }))
                    .separator();

                let on_navigate = on_navigate.clone();
                menu.item(
                    PopupMenuItem::new("新建自定义工作台标签")
                        .icon(Icon::new(IconName::LayoutDashboard))
                        .on_click(move |_, window, cx| {
                            on_navigate(ShellRoute::Workbench, window, cx);
                        }),
                )
            })
    }

    /// 紧凑圆角切换组里的单个视图模式按钮。
    fn render_view_mode_button(
        &self,
        id: &'static str,
        mode: ContentViewMode,
        icon: IconName,
        tooltip: &'static str,
        current: ContentViewMode,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let selected = current == mode;
        // 选中段要比底槽“浮起来”：浅色用主卡片白比浅灰底槽亮一档，深色则
        // 反过来需要比底槽再亮一档（直接用 background 会比底槽更暗，像凹陷）。
        let selected_bg = if theme.mode.is_dark() {
            theme.secondary_active
        } else {
            theme.background
        };
        let shell = cx.entity().downgrade();
        Button::new(id)
            .ghost()
            .xsmall()
            .size(VIEW_TOGGLE_ITEM)
            .rounded(PILL_RADIUS)
            .selected(selected)
            .icon(Icon::new(icon).size_4())
            .tooltip(tooltip)
            // 选中段比底槽浮起（深色用更亮的中性灰，浅色用主卡片白），
            // 未选中段融入切换组底色。
            .when(selected, |this| {
                this.bg(selected_bg)
                    .text_color(theme.foreground)
                    .border_1()
                    .border_color(theme.border)
            })
            .when(!selected, |this| this.text_color(theme.muted_foreground))
            .on_click(move |_, _, cx| {
                let _ = shell.update(cx, |view, cx| view.set_view_mode(mode, cx));
            })
    }

    /// 网格 / 列表的紧凑圆角切换组（外层胶囊底槽 + 内层浮动胶囊段）。
    fn render_view_mode_group(
        &self,
        current: ContentViewMode,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        h_flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(2.))
            .h(VIEW_TOGGLE_HEIGHT)
            .p(px(2.))
            .rounded(PILL_RADIUS)
            .bg(theme.muted)
            .child(self.render_view_mode_button(
                "library-view-grid",
                ContentViewMode::Grid,
                IconName::LayoutGrid,
                "网格视图",
                current,
                cx,
            ))
            .child(self.render_view_mode_button(
                "library-view-list",
                ContentViewMode::List,
                IconName::LayoutList,
                "列表视图",
                current,
                cx,
            ))
    }

    /// 列表视图的一行。
    fn render_row(
        &self,
        entry: &'static LibraryEntry,
        palette: &ShellPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let checked = self.selected.contains(entry.id);

        let shell_for_check = cx.entity().downgrade();
        let on_navigate = self.on_navigate.clone();
        let entry_id: &'static str = entry.id;

        h_flex()
            .id(element_id("library-row", entry.id))
            .group("library-row")
            .w_full()
            .items_center()
            .gap(px(10.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .when(checked, |this| this.bg(theme.accent))
            .hover(|this| this.bg(theme.list_hover))
            // 左侧复选框：悬停整行时浮现，勾选后常驻。
            .child(
                div()
                    .w(px(16.))
                    .flex_shrink_0()
                    .opacity(if checked { 1.0 } else { 0.0 })
                    .group_hover("library-row", |style| style.opacity(1.0))
                    .child(
                        Checkbox::new(element_id("library-check", entry.id))
                            .checked(checked)
                            .on_change(move |checked, _, cx| {
                                let _ = shell_for_check.update(cx, |view, cx| {
                                    view.toggle_selection(entry_id, *checked, cx)
                                });
                            }),
                    ),
            )
            .child(entry_icon(entry, cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(
                        h_flex()
                            .gap(px(4.))
                            .child(div().text_sm().truncate().child(entry.title))
                            .when(entry.starred, |this| {
                                this.child(
                                    Icon::new(IconName::StarFill)
                                        .size_3()
                                        .text_color(theme.primary),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.muted_text)
                            .truncate()
                            .child(format!(
                                "{} · {} · {}",
                                entry.kind.label(),
                                entry.meta,
                                entry.updated
                            )),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(6.))
                    .child(Avatar::new().xsmall().name(entry.owner))
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.muted_text)
                            .child(entry.owner),
                    ),
            )
            // 右侧 `...` 更多操作菜单。
            .child(
                Button::new(element_id("library-more", entry.id))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Ellipsis).size_4())
                    .tooltip("更多操作")
                    .dropdown_menu(move |menu, _, _| {
                        let on_navigate = on_navigate.clone();
                        menu.item(
                            PopupMenuItem::new("预览")
                                .icon(Icon::new(IconName::Eye))
                                .on_click(move |_, window, cx| {
                                    on_navigate(ShellRoute::Workbench, window, cx);
                                }),
                        )
                        .item(
                            PopupMenuItem::new("重命名")
                                .icon(Icon::new(IconName::PenLine))
                                .on_click(move |_, _, _| {
                                    tracing::debug!(
                                        id = entry_id,
                                        "重命名为占位操作，Wave 3 接入真实数据源"
                                    );
                                }),
                        )
                        .separator()
                        .item(
                            PopupMenuItem::new("删除到回收站")
                                .icon(Icon::new(IconName::Delete))
                                .on_click(move |_, _, _| {
                                    tracing::debug!(
                                        id = entry_id,
                                        "删除到回收站为占位操作，Wave 3 接入真实数据源"
                                    );
                                }),
                        )
                    }),
            )
            .into_any_element()
    }

    /// 网格视图的一张卡片。
    fn render_card(
        &self,
        entry: &'static LibraryEntry,
        palette: &ShellPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();

        v_flex()
            .id(element_id("library-card", entry.id))
            .flex_1()
            .min_w(px(172.))
            .max_w(px(320.))
            .gap(px(8.))
            .p(px(10.))
            .rounded(px(10.))
            .border_1()
            .border_color(palette.card_border)
            .bg(palette.card_bg)
            .hover(|this| this.border_color(theme.border).bg(theme.list_hover))
            .child(
                h_flex()
                    .w_full()
                    .h(px(84.))
                    .items_center()
                    .justify_center()
                    .rounded(px(8.))
                    .bg(palette.surface)
                    .child(
                        Icon::new(entry.kind.icon())
                            .size_8()
                            .text_color(palette.muted_text),
                    ),
            )
            .child(
                h_flex()
                    .gap(px(4.))
                    .child(div().text_sm().truncate().child(entry.title))
                    .when(entry.starred, |this| {
                        this.child(
                            Icon::new(IconName::StarFill)
                                .size_3()
                                .text_color(theme.primary),
                        )
                    }),
            )
            .child(
                h_flex()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.muted_text)
                            .child(format!("{} · {}", entry.kind.label(), entry.updated)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.muted_text)
                            .child(entry.meta),
                    ),
            )
            .into_any_element()
    }
}

/// 条目类型图标块（列表视图左侧）。
fn entry_icon(entry: &LibraryEntry, cx: &App) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .flex_shrink_0()
        .size(px(30.))
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .bg(theme.muted)
        .child(
            Icon::new(entry.kind.icon())
                .size_4()
                .text_color(theme.muted_foreground),
        )
        .into_any_element()
}

impl Render for HomeView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let appearance = self.app_state.read(cx).appearance().clone();
        let palette = ShellPalette::new(cx, &appearance);
        let view_mode = self.app_state.read(cx).view_mode();
        let query = self.search.read(cx).value().to_string();
        let entries = filter_entries(self.category, &query);

        let selected_count = self.selected.len();
        let subtitle = if query.trim().is_empty() {
            format!("{} 个条目 · 已选中 {selected_count} 个", entries.len())
        } else {
            format!("搜索「{}」匹配 {} 个条目", query.trim(), entries.len())
        };

        let tabs = LibraryCategory::ALL
            .iter()
            .map(|category| Tab::new().label(category.label()));

        let content: AnyElement = if entries.is_empty() {
            v_flex()
                .w_full()
                .py(px(56.))
                .items_center()
                .gap(px(8.))
                .child(
                    Icon::new(IconName::SearchX)
                        .size_8()
                        .text_color(palette.muted_text),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(palette.muted_text)
                        .child("没有匹配的条目，试试换个关键词或分类"),
                )
                .into_any_element()
        } else {
            match view_mode {
                ContentViewMode::List => v_flex()
                    .w_full()
                    .gap(px(1.))
                    .children(
                        entries
                            .into_iter()
                            .map(|entry| self.render_row(entry, &palette, cx)),
                    )
                    .into_any_element(),
                ContentViewMode::Grid => h_flex()
                    .w_full()
                    .flex_wrap()
                    .gap(px(12.))
                    .children(
                        entries
                            .into_iter()
                            .map(|entry| self.render_card(entry, &palette, cx)),
                    )
                    .into_any_element(),
            }
        };

        v_flex()
            .id("library-home")
            .size_full()
            .min_h_0()
            // 顶部操作栏
            .child(
                h_flex()
                    .w_full()
                    .flex_shrink_0()
                    .items_start()
                    .justify_between()
                    .gap(px(16.))
                    .pl(CONTENT_PADDING_X)
                    .pr(CONTENT_PADDING_X)
                    .pt(px(20.))
                    .pb(px(14.))
                    .child(
                        v_flex()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(24.))
                                    .font_semibold()
                                    .child(self.category.heading()),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(palette.muted_text)
                                    .child(subtitle),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div().w(SEARCH_WIDTH).child(
                                    Input::new(&self.search)
                                        .small()
                                        .h(PILL_HEIGHT)
                                        .rounded(PILL_RADIUS)
                                        .bg(palette.surface)
                                        .cleanable(true)
                                        .prefix(Icon::new(IconName::Search).size_4()),
                                ),
                            )
                            .child(self.render_create_button(cx)),
                    ),
            )
            // 胶囊筛选标签 + 视图模式切换
            .child(
                h_flex()
                    .w_full()
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .pl(CONTENT_PADDING_X)
                    .pr(CONTENT_PADDING_X)
                    .pb(px(10.))
                    .child(
                        h_flex().min_w_0().flex_1().child(
                            TabBar::new("library-filter-tabs")
                                .pill()
                                .small()
                                .selected_index(self.category.index())
                                .children(tabs)
                                .on_click(cx.listener(|this, index: &usize, _, cx| {
                                    let category = LibraryCategory::ALL
                                        .get(*index)
                                        .copied()
                                        .unwrap_or_default();
                                    this.set_category(category, cx);
                                })),
                        ),
                    )
                    .child(self.render_view_mode_group(view_mode, cx)),
            )
            // 内容区
            .child(
                v_flex()
                    .id("library-content")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pl(CONTENT_PADDING_X)
                    .pr(CONTENT_PADDING_X)
                    .pb(px(20.))
                    .child(content),
            )
    }
}
