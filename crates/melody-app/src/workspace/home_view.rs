//! 主内容区「资料空间」主页（图一还原）。
//!
//! 组成：大标题 + 圆角搜索框 + 深色「创建 ⌄」下拉菜单，胶囊筛选标签
//! （`gpui-component` 0.11 的 `TabBar` + `Tab`，`TabVariant::Pill`），
//! 右侧网格/列表视图切换（状态持久化到 `config.layout.view_mode`），
//! 以及列表/网格两种内容视图。
//!
//! 所有筛选都作用在 [`crate::workspace::library_data`] 的静态示例数据上：
//! 搜索框的每次输入只触发一次 `cx.notify()`，过滤在渲染时完成。
//!
//! 动效接入（`docs/08-MOTION-SYSTEM-SPEC.md` Card M2）：
//!
//! - 分类筛选切换与列表 ↔ 网格切换：内容区整体 `animated_enter_flow`；
//! - 列表行 / 网格卡片前 8 项 `staggered_enter` 轻量错峰淡入；
//! - 搜索空状态 `animated_fade` 浮现。
//!
//! 所有入场 id 都由 [`crate::motion::transition_id`] 用「分类 + 视图模式 + 切换
//! 代次」拼成，代次只在真正切换分类 / 视图模式时自增。因此输入搜索词、勾选
//! 复选框、窗口失焦重绘都拿到同一个 id，**不会**重播整块列表的入场动画。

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
use crate::motion::{animated_enter_flow, animated_fade, staggered_enter, transition_id};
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
    /// 内容区入场动画的切换代次：只有分类筛选或视图模式真正变化时才自增。
    ///
    /// 搜索输入、勾选复选框、窗口失焦等普通重绘不会改变它，因此不会重播
    /// 入场动画（参 `docs/08-MOTION-SYSTEM-SPEC.md` 红线 6）。
    generation: u64,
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
            generation: 0,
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
        self.generation = self.generation.wrapping_add(1);
        cx.notify();
    }

    fn set_view_mode(&mut self, mode: ContentViewMode, cx: &mut Context<Self>) {
        // 已经是该模式时不动代次：重复点击当前视图不应该重播入场动画。
        if self.app_state.read(cx).view_mode() == mode {
            return;
        }
        self.app_state
            .update(cx, |state, cx| state.set_view_mode(mode, cx));
        self.generation = self.generation.wrapping_add(1);
    }

    /// 内容区入场动画的 `ElementId` 键。
    ///
    /// 见 [`content_key`]：分类 + 视图模式任一变化都会换一个 id，配合代次
    /// 确保「换内容才重播」。
    fn content_key(&self, view_mode: ContentViewMode) -> String {
        content_key(self.category, view_mode)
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
    ///
    /// `index` 是当前筛选结果里的下标：前 8 行按 18ms 错峰淡入，第 9 行起直接就位。
    fn render_row(
        &self,
        entry: &'static LibraryEntry,
        index: usize,
        motion_enabled: bool,
        palette: &ShellPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let checked = self.selected.contains(entry.id);

        let shell_for_check = cx.entity().downgrade();
        let on_navigate = self.on_navigate.clone();
        let entry_id: &'static str = entry.id;

        let row = h_flex()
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
            );

        // 动画作用在行元素自身（布局透明），不给列表塞额外的包裹层级。
        staggered_enter(
            transition_id("library-row-enter", entry.id, self.generation),
            index,
            motion_enabled,
            row,
        )
    }

    /// 网格视图的一张卡片。
    ///
    /// 同 [`Self::render_row`]：前 8 张按 18ms 错峰淡入，`flex_1` / `min_w` /
    /// `max_w` 全部原样保留，网格不会被撑成单列。
    fn render_card(
        &self,
        entry: &'static LibraryEntry,
        index: usize,
        motion_enabled: bool,
        palette: &ShellPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();

        let card = v_flex()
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
            );

        staggered_enter(
            transition_id("library-card-enter", entry.id, self.generation),
            index,
            motion_enabled,
            card,
        )
    }
}

/// 视图模式的稳定键片段（用于入场动画的 `ElementId`）。
fn view_mode_key(mode: ContentViewMode) -> &'static str {
    match mode {
        ContentViewMode::List => "list",
        ContentViewMode::Grid => "grid",
    }
}

/// 内容区入场动画的键：分类 + 视图模式。
///
/// 纯函数，方便单测断言「换分类 / 换视图模式才换键」；**不含搜索词**，
/// 否则每敲一个字都会重播整块内容的入场动画。
fn content_key(category: LibraryCategory, view_mode: ContentViewMode) -> String {
    format!("{}-{}", category.index(), view_mode_key(view_mode))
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
        // 「减弱动态效果」是全局总开关：关掉时下面所有原语都零开销直返原元素。
        let motion_enabled = !self.app_state.read(cx).reduce_motion();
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
            // 空状态用轻量淡入：只动 opacity，不推挤上方搜索框与筛选栏。
            // id 只带代次（不带搜索词），因此同一分类下继续打字不会重播。
            animated_fade(
                transition_id("library-empty", "empty", self.generation),
                motion_enabled,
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
                    ),
            )
        } else {
            match view_mode {
                ContentViewMode::List => v_flex()
                    .w_full()
                    .gap(px(1.))
                    .children(entries.into_iter().enumerate().map(|(index, entry)| {
                        self.render_row(entry, index, motion_enabled, &palette, cx)
                    }))
                    .into_any_element(),
                ContentViewMode::Grid => h_flex()
                    .w_full()
                    .flex_wrap()
                    .gap(px(12.))
                    .children(entries.into_iter().enumerate().map(|(index, entry)| {
                        self.render_card(entry, index, motion_enabled, &palette, cx)
                    }))
                    .into_any_element(),
            }
        };

        // 分类筛选 / 列表 ↔ 网格切换时整块内容区轻量入场（DURATION_STANDARD）。
        // 用 `_flow` 变体而不是 `animated_enter`：内容在滚动容器里，不能被
        // `size_full` 锁死成视口高度，否则长列表滚不动。
        let content_key = self.content_key(view_mode);
        let content = animated_enter_flow(
            transition_id("library-content", &content_key, self.generation),
            motion_enabled,
            content,
        );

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

/// 说明：逐个导入，避免 `use super::*` 把 gpui 的 `test` 属性宏带进来。
#[cfg(test)]
mod tests {
    use super::{content_key, view_mode_key};
    use crate::workspace::library_data::LibraryCategory;
    use melody_core::ContentViewMode;

    /// 本文件源码：用于源码守卫断言（与 `shell/mod.rs` 的守卫测试同一手法）。
    const SOURCE: &str = include_str!("home_view.rs");

    /// 守卫只看测试模块之前的源码，否则断言会匹配到自身的字符串字面量。
    fn production_source() -> &'static str {
        SOURCE.split("#[cfg(test)]").next().unwrap_or(SOURCE)
    }

    #[test]
    fn view_mode_keys_are_stable_and_distinct() {
        assert_eq!(view_mode_key(ContentViewMode::List), "list");
        assert_eq!(view_mode_key(ContentViewMode::Grid), "grid");
        assert_ne!(
            content_key(LibraryCategory::Recommended, ContentViewMode::List),
            content_key(LibraryCategory::Recommended, ContentViewMode::Grid),
            "列表 ↔ 网格切换必须换键，否则视图模式切换没有过渡"
        );
        assert_ne!(
            content_key(LibraryCategory::Pages, ContentViewMode::List),
            content_key(LibraryCategory::Slides, ContentViewMode::List),
            "分类筛选切换必须换键"
        );
        assert_eq!(
            content_key(LibraryCategory::Slides, ContentViewMode::Grid),
            content_key(LibraryCategory::Slides, ContentViewMode::Grid),
            "同一分类 + 同一视图模式必须给出同一个键（普通重绘不换键）"
        );
    }

    #[test]
    fn entrance_ids_are_scoped_by_generation_and_never_by_the_query() {
        // 入场 id 必须是「目标键（条目 id / 分类+视图模式 / 空状态）+ 切换代次」。
        // 一旦把搜索词拼进 id，敲键盘就会重播整块列表的入场动画。
        let pieces = production_source()
            .split("transition_id(")
            .skip(1)
            .collect::<Vec<_>>();
        assert_eq!(
            pieces.len(),
            4,
            "首页应接入行 / 卡片 / 空状态 / 内容区四处入场动画"
        );

        for piece in pieces {
            let window = piece.chars().take(160).collect::<String>();
            assert!(
                window.contains("self.generation"),
                "入场 id 必须带切换代次：{window}"
            );
            assert!(
                !window.contains("query"),
                "入场 id 绝不能带搜索词，否则打字会重播动画：{window}"
            );
        }
    }

    #[test]
    fn generation_only_advances_on_real_category_or_view_mode_switches() {
        // 代次自增只能出现在 `set_category` 与 `set_view_mode` 两个收口里：
        // 搜索输入、勾选复选框等路径一律不得推进代次。
        assert_eq!(
            production_source().matches("wrapping_add(1)").count(),
            2,
            "只允许分类筛选与视图模式切换推进代次"
        );
        assert!(production_source().contains("fn set_category("));
        assert!(production_source().contains("fn set_view_mode("));
    }

    #[test]
    fn rows_and_cards_are_staggered_instead_of_wrapped_in_extra_layout() {
        // 错峰必须作用在行 / 卡片元素自身（`staggered_enter` 内部用
        // `with_animation` 的布局透明包装），并且前 8 项之后直接就位。
        let pieces = production_source()
            .split("staggered_enter(")
            .skip(1)
            .collect::<Vec<_>>();
        assert_eq!(pieces.len(), 2, "列表行与网格卡片各一处错峰入口");

        for piece in pieces {
            let window = piece.chars().take(200).collect::<String>();
            assert!(window.contains("index"), "错峰必须传条目下标：{window}");
            assert!(
                window.contains("motion_enabled"),
                "错峰必须尊重「减弱动态效果」开关：{window}"
            );
        }
    }
}
