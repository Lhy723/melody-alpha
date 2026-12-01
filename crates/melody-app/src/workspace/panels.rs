//! 工作台（Dock）的四个内置面板与它们共享的模型。
//!
//! 每个面板都实现两层 trait：
//!
//! - `gpui_kit::base::dock::Panel`：行为（类型名、可关闭、可见性、生命周期）；
//! - `gpui_kit::component::dock::Panel`：外观（标签标题、菜单、内边距）。
//!
//! 面板之间通过 [`WorkbenchModel`] 共享“当前选中条目 / 便签 / 活动日志”，
//! 这样点击资料列表就能在预览面板里看到对应条目，并在活动日志里留下痕迹。

use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::base::dock::{
    register_panel, Panel as BasePanel, PanelEvent, PanelId, PanelView as BasePanelView,
};
use gpui_kit::component::dock::{panel_handle, Panel};
use gpui_kit::component::{
    button::Button,
    h_flex,
    input::{Textarea, TextareaState},
    v_flex, ActiveTheme as _, Icon, Sizable as _, StyledExt as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::workspace::element_id;

use crate::workspace::dock_layout_store::{
    PANEL_ACTIVITY_LOG, PANEL_DETAIL_PREVIEW, PANEL_LIBRARY_LIST, PANEL_QUICK_NOTES,
};
use crate::workspace::library_data::{filter_entries, find_entry, LibraryCategory, LibraryEntry};

/// 工作台面板类型，用于“添加面板”菜单。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelKind {
    /// 资料列表。
    LibraryList,
    /// 条目预览。
    DetailPreview,
    /// 便签。
    QuickNotes,
    /// 活动日志。
    ActivityLog,
}

impl PanelKind {
    /// 全部面板类型（菜单顺序）。
    pub const ALL: [Self; 4] = [
        Self::LibraryList,
        Self::DetailPreview,
        Self::QuickNotes,
        Self::ActivityLog,
    ];

    /// 菜单与标签上的中文名。
    pub fn label(self) -> &'static str {
        match self {
            Self::LibraryList => "资料列表",
            Self::DetailPreview => "条目预览",
            Self::QuickNotes => "便签",
            Self::ActivityLog => "活动日志",
        }
    }

    /// 菜单图标。
    pub fn icon(self) -> IconName {
        match self {
            Self::LibraryList => IconName::LayoutList,
            Self::DetailPreview => IconName::Eye,
            Self::QuickNotes => IconName::StickyNote,
            Self::ActivityLog => IconName::Logs,
        }
    }

    /// 写入布局 JSON 的稳定类型名。
    pub fn panel_name(self) -> &'static str {
        match self {
            Self::LibraryList => PANEL_LIBRARY_LIST,
            Self::DetailPreview => PANEL_DETAIL_PREVIEW,
            Self::QuickNotes => PANEL_QUICK_NOTES,
            Self::ActivityLog => PANEL_ACTIVITY_LOG,
        }
    }
}

/// 一条活动日志。
#[derive(Clone, Debug)]
pub struct ActivityItem {
    /// 时间戳文案（示例数据，不引入时间库）。
    pub time: SharedString,
    /// 事件描述。
    pub message: SharedString,
}

/// 工作台面板共享的模型。
pub struct WorkbenchModel {
    /// 当前选中的示例条目 id。
    selected: Option<&'static str>,
    /// 已保存的便签。
    notes: Vec<SharedString>,
    /// 活动日志（新条目在最前）。
    activity: Vec<ActivityItem>,
    /// 最近一次被激活（显示中）的面板，`+ 添加面板` 会插入它所在的标签组。
    active_panel: Option<PanelId>,
}

impl WorkbenchModel {
    /// 带示例数据的初始模型。
    pub fn new() -> Self {
        Self {
            selected: Some("roadmap-2026"),
            notes: vec![
                "锁定布局后再演示拖拽，可以验证锁定确实生效。".into(),
                "重置默认布局 = 两栏主区 + 底部标签组。".into(),
            ],
            activity: vec![
                ActivityItem {
                    time: "启动时".into(),
                    message: "已载入工作台布局（资料列表 / 条目预览 / 便签 / 活动日志）".into(),
                },
                ActivityItem {
                    time: "启动时".into(),
                    message: "Dock 布局持久化已就绪，编辑布局后会自动保存".into(),
                },
            ],
            active_panel: None,
        }
    }

    /// 当前选中的条目。
    pub fn selected(&self) -> Option<&'static LibraryEntry> {
        self.selected.and_then(find_entry)
    }

    /// 最近一次被激活（显示中）的面板，`+ 添加面板` 的插入目标由它解析。
    pub fn active_panel(&self) -> Option<PanelId> {
        self.active_panel
    }

    /// 记录最近一次被激活的面板。
    pub fn set_active_panel(&mut self, panel: Option<PanelId>) {
        if panel.is_some() {
            self.active_panel = panel;
        }
    }

    /// 已保存的便签。
    pub fn notes(&self) -> &[SharedString] {
        &self.notes
    }

    /// 活动日志（新条目在前）。
    pub fn activity(&self) -> &[ActivityItem] {
        &self.activity
    }

    /// 选中一个条目，并记一条活动日志。
    pub fn select(&mut self, id: &'static str, cx: &mut Context<Self>) {
        if self.selected == Some(id) {
            return;
        }
        self.selected = Some(id);
        let title = find_entry(id)
            .map(|entry| entry.title)
            .unwrap_or("未知条目");
        self.push_activity(format!("选中条目：{title}"), cx);
    }

    /// 追加一条便签。
    pub fn add_note(&mut self, note: SharedString, cx: &mut Context<Self>) {
        let text = note.trim().to_string();
        if text.is_empty() {
            return;
        }
        self.notes.insert(0, text.clone().into());
        self.push_activity(format!("新增便签：{text}"), cx);
    }

    /// 追加一条活动日志。
    pub fn push_activity(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.activity.insert(
            0,
            ActivityItem {
                time: "刚刚".into(),
                message: message.into(),
            },
        );
        // 只保留最近若干条，避免长时间使用后无限增长。
        self.activity.truncate(40);
        cx.notify();
    }
}

impl Default for WorkbenchModel {
    fn default() -> Self {
        Self::new()
    }
}

/// 四个面板共用的 trait 样板：行为层、外观标签、事件与焦点。
macro_rules! panel_impls {
    ($panel:ident, $kind:expr) => {
        impl BasePanel for $panel {
            fn panel_name(&self) -> &'static str {
                $kind.panel_name()
            }

            /// 成为显示中的标签时，把自己登记为“当前激活面板”。
            ///
            /// 这里只记 `PanelId`，不去读 `TabGroup` 实体：激活通知可能发生在
            /// 标签组自身的更新过程中，跨界读实体在 GPUI 里会触发借用冲突。
            /// 「面板 → 所在标签组」的解析放在 `add_panel` 里用布局树完成。
            fn set_active(&mut self, active: bool, _window: &mut Window, cx: &mut Context<Self>) {
                if !active {
                    return;
                }
                let panel = PanelId::from(cx.entity().entity_id());
                self.model
                    .update(cx, |model, _| model.set_active_panel(Some(panel)));
            }
        }

        impl Panel for $panel {
            fn tab_name(&self, _: &App) -> Option<SharedString> {
                Some(SharedString::from($kind.label()))
            }

            /// 面板内容自带内边距，不再让标签组再垫一层。
            fn inner_padding(&self, _: &App) -> bool {
                false
            }

            fn title(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
                h_flex()
                    .gap(px(6.))
                    .child(Icon::new($kind.icon()).size_3p5())
                    .child(div().text_sm().child($kind.label()))
            }
        }

        impl EventEmitter<PanelEvent> for $panel {}

        impl Focusable for $panel {
            fn focus_handle(&self, _: &App) -> FocusHandle {
                self.focus_handle.clone()
            }
        }
    };
}

/// 空态占位。
fn empty_hint(text: &'static str, cx: &App) -> AnyElement {
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .child(
            Icon::new(IconName::Inbox)
                .size_6()
                .text_color(cx.theme().muted_foreground),
        )
        .child(
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(text),
        )
        .into_any_element()
}

// ---------------------------------------------------------------------------
// 资料列表
// ---------------------------------------------------------------------------

/// 面板：资料列表（点击可在预览面板查看）。
pub struct WorkspaceListPanel {
    model: Entity<WorkbenchModel>,
    focus_handle: FocusHandle,
    _model_observation: Subscription,
}

panel_impls!(WorkspaceListPanel, PanelKind::LibraryList);

impl WorkspaceListPanel {
    /// 构造面板。
    pub fn new(model: Entity<WorkbenchModel>, cx: &mut Context<Self>) -> Self {
        let observation = cx.observe(&model, |_, _, cx| cx.notify());
        Self {
            model,
            focus_handle: cx.focus_handle(),
            _model_observation: observation,
        }
    }
}

impl Render for WorkspaceListPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let selected = self.model.read(cx).selected().map(|entry| entry.id);
        let entries = filter_entries(LibraryCategory::Recommended, "");

        let rows = entries.into_iter().map(|entry| {
            let is_selected = selected == Some(entry.id);
            let model = self.model.clone();

            h_flex()
                .id(element_id("workbench-list-row", entry.id))
                .w_full()
                .items_center()
                .gap(px(8.))
                .px(px(8.))
                .py(px(6.))
                .rounded(theme.radius)
                .cursor_pointer()
                .when(is_selected, |this| this.bg(theme.accent))
                .hover(|this| this.bg(theme.list_hover))
                .child(
                    Icon::new(entry.kind.icon())
                        .size_4()
                        .text_color(theme.muted_foreground),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().truncate().child(entry.title))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(format!("{} · {}", entry.kind.label(), entry.updated)),
                        ),
                )
                .on_click(move |_, _, cx| {
                    model.update(cx, |model, cx| model.select(entry.id, cx));
                })
        });

        v_flex()
            .id("workbench-list-panel")
            .size_full()
            .min_h_0()
            .gap(px(2.))
            .p(px(6.))
            // 底部 Dock 或小分屏下条目超出高度时可滚动。
            .overflow_y_scroll()
            .children(rows)
    }
}

// ---------------------------------------------------------------------------
// 条目预览
// ---------------------------------------------------------------------------

/// 面板：条目预览（跟随资料列表的选中项）。
pub struct DetailPreviewPanel {
    model: Entity<WorkbenchModel>,
    focus_handle: FocusHandle,
    _model_observation: Subscription,
}

panel_impls!(DetailPreviewPanel, PanelKind::DetailPreview);

impl DetailPreviewPanel {
    /// 构造面板。
    pub fn new(model: Entity<WorkbenchModel>, cx: &mut Context<Self>) -> Self {
        let observation = cx.observe(&model, |_, _, cx| cx.notify());
        Self {
            model,
            focus_handle: cx.focus_handle(),
            _model_observation: observation,
        }
    }
}

impl Render for DetailPreviewPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let selected = self.model.read(cx).selected();
        let Some(entry) = selected else {
            return empty_hint("在资料列表里选择一个条目即可预览", cx).into_any_element();
        };

        let meta = [
            ("类型", entry.kind.label()),
            ("所有者", entry.owner),
            ("更新", entry.updated),
            ("信息", entry.meta),
        ];

        v_flex()
            .id("workbench-preview-panel")
            .size_full()
            .min_h_0()
            .gap(px(14.))
            .p(px(16.))
            // 窄小分屏里预览内容可滚动，不被裁切。
            .overflow_y_scroll()
            .child(
                v_flex()
                    .gap(px(6.))
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .items_center()
                            .child(
                                Icon::new(entry.kind.icon())
                                    .size_5()
                                    .text_color(theme.muted_foreground),
                            )
                            .child(div().text_lg().font_semibold().child(entry.title)),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(entry.summary),
                    ),
            )
            .child(
                v_flex()
                    .gap(px(6.))
                    .children(meta.into_iter().map(|(label, value)| {
                        h_flex()
                            .justify_between()
                            .gap(px(12.))
                            .px(px(10.))
                            .py(px(6.))
                            .rounded(theme.radius)
                            .bg(theme.muted)
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(label),
                            )
                            .child(div().text_xs().child(value))
                    })),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("提示：拖拽标签到面板边缘，即可拆成左右或上下分屏。"),
            )
            .into_any_element()
    }
}

// ---------------------------------------------------------------------------
// 便签
// ---------------------------------------------------------------------------

/// 面板：便签（输入框 + 已保存列表）。
pub struct QuickNotesPanel {
    model: Entity<WorkbenchModel>,
    focus_handle: FocusHandle,
    input: Entity<TextareaState>,
    _model_observation: Subscription,
}

panel_impls!(QuickNotesPanel, PanelKind::QuickNotes);

impl QuickNotesPanel {
    /// 构造面板。
    pub fn new(model: Entity<WorkbenchModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextareaState::new(window, cx).placeholder("写一条临时便签…"));
        let observation = cx.observe(&model, |_, _, cx| cx.notify());
        Self {
            model,
            focus_handle: cx.focus_handle(),
            input,
            _model_observation: observation,
        }
    }

    /// 把输入框内容保存为便签。
    fn save_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value();
        if text.trim().is_empty() {
            return;
        }
        self.model.update(cx, |model, cx| model.add_note(text, cx));
        self.input
            .update(cx, |state, cx| state.set_value("", window, cx));
    }
}

impl Render for QuickNotesPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let notes = self.model.read(cx).notes().to_vec();
        let panel = cx.entity().downgrade();

        v_flex()
            .id("workbench-notes-panel")
            .size_full()
            .min_h_0()
            .gap(px(8.))
            .p(px(10.))
            .child(
                h_flex()
                    .gap(px(6.))
                    .items_end()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Textarea::new(&self.input).h(px(62.))),
                    )
                    .child(
                        Button::new("quick-notes-save")
                            .small()
                            .label("保存")
                            .on_click(move |_, window, cx| {
                                let _ = panel.update(cx, |panel, cx| panel.save_note(window, cx));
                            }),
                    ),
            )
            .child(
                v_flex()
                    .id("workbench-notes-list")
                    .flex_1()
                    .min_h_0()
                    .gap(px(6.))
                    .overflow_y_scroll()
                    .children(notes.into_iter().enumerate().map(|(index, note)| {
                        h_flex()
                            .id(("quick-note", index))
                            .w_full()
                            .items_start()
                            .gap(px(6.))
                            .px(px(8.))
                            .py(px(6.))
                            .rounded(theme.radius)
                            .bg(theme.muted)
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("{}", index + 1)),
                            )
                            .child(div().flex_1().min_w_0().text_sm().child(note))
                    })),
            )
            .into_any_element()
    }
}

// ---------------------------------------------------------------------------
// 活动日志
// ---------------------------------------------------------------------------

/// 面板：活动日志。
pub struct ActivityLogPanel {
    model: Entity<WorkbenchModel>,
    focus_handle: FocusHandle,
    _model_observation: Subscription,
}

panel_impls!(ActivityLogPanel, PanelKind::ActivityLog);

impl ActivityLogPanel {
    /// 构造面板。
    pub fn new(model: Entity<WorkbenchModel>, cx: &mut Context<Self>) -> Self {
        let observation = cx.observe(&model, |_, _, cx| cx.notify());
        Self {
            model,
            focus_handle: cx.focus_handle(),
            _model_observation: observation,
        }
    }
}

impl Render for ActivityLogPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let activity = self.model.read(cx).activity().to_vec();

        if activity.is_empty() {
            return empty_hint("暂无活动记录", cx).into_any_element();
        }

        v_flex()
            .id("workbench-activity-panel")
            .size_full()
            .min_h_0()
            .gap(px(4.))
            .p(px(10.))
            // 日志会持续增长，必须可滚动。
            .overflow_y_scroll()
            .children(activity.into_iter().enumerate().map(|(index, item)| {
                h_flex()
                    .id(("activity-item", index))
                    .w_full()
                    .items_start()
                    .gap(px(8.))
                    .px(px(6.))
                    .py(px(4.))
                    .rounded(theme.radius)
                    .hover(|this| this.bg(theme.muted))
                    .child(
                        div()
                            .w(px(44.))
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(item.time.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .child(item.message.clone()),
                    )
            }))
            .into_any_element()
    }
}

/// 按类型构造面板句柄，供默认布局、`+ 添加面板` 与 `PanelRegistry` 复用。
pub fn build_panel_view(
    kind: PanelKind,
    model: &Entity<WorkbenchModel>,
    window: &mut Window,
    cx: &mut App,
) -> Arc<dyn BasePanelView> {
    match kind {
        PanelKind::LibraryList => {
            panel_handle(cx.new(|cx| WorkspaceListPanel::new(model.clone(), cx)))
        }
        PanelKind::DetailPreview => {
            panel_handle(cx.new(|cx| DetailPreviewPanel::new(model.clone(), cx)))
        }
        PanelKind::QuickNotes => {
            panel_handle(cx.new(|cx| QuickNotesPanel::new(model.clone(), window, cx)))
        }
        PanelKind::ActivityLog => {
            panel_handle(cx.new(|cx| ActivityLogPanel::new(model.clone(), cx)))
        }
    }
}

/// 把四个内置面板注册进全局 `PanelRegistry`，供布局 JSON 恢复时按类型名重建。
///
/// 重复注册只是替换同名的构建器，因此可以在每次构造工作台时安全调用。
pub fn register_panels(cx: &mut App, model: &Entity<WorkbenchModel>) {
    for kind in PanelKind::ALL {
        let model = model.clone();
        register_panel(cx, kind.panel_name(), move |_context, window, cx| {
            build_panel_view(kind, &model, window, cx)
        });
    }
}
