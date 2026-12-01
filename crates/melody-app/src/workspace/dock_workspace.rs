//! 工作台：基于 `gpui_component::dock` 的自定义可拖拽布局。
//!
//! 这里只负责“装配与持久化”：
//!
//! - 通过 [`gpui_kit::base::dock::register_panel`] 把四个内置面板注册进全局
//!   `PanelRegistry`（资料列表 / 条目预览 / 便签 / 活动日志）；
//! - 启动时优先用配置里的 JSON 快照恢复布局，任何失败都只 `tracing::warn!`
//!   并安装默认布局，绝不 panic；
//! - 订阅 `DockEvent::LayoutChanged`，防抖把 `DockArea::dump` 的 JSON 写回配置；
//! - 提供 `+ 添加面板` / `锁定布局` / `重置默认布局` 三个快捷控制。
//!
//! 拖拽重排、拆分成左右/上下分屏、标签切换与缩放全部由 DockArea 自己完成，
//! 本文件不含任何手写的分屏算法。

use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::base::dock::{
    DockArea, DockPlacement, InsertTarget, NodeId, PaneNode, PaneRef, PanelId,
};
use gpui_kit::component::dock::{DockEvent, DockLayout, DockSkin, PanelStyle};
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::{DropdownMenu, PopupMenuItem},
    v_flex, ActiveTheme as _, Icon, Selectable as _, Sizable as _, StyledExt as _,
};
use gpui_kit::*;

use crate::app_state::AppState;
use crate::workspace::dock_layout_store::{self, DOCK_LAYOUT_VERSION};
use crate::workspace::panels::{build_panel_view, register_panels, PanelKind, WorkbenchModel};

/// 布局变更到写盘的防抖时长。
///
/// `DockEvent::LayoutChanged` 在每次结构编辑（拖拽落点、新增面板、关闭标签、
/// 重置）后触发一次，不是每帧触发；这里再做一层防抖，避免连续拖拽时反复
/// 序列化整棵布局树。
pub const DOCK_SAVE_DEBOUNCE: Duration = Duration::from_millis(320);

/// 启动时应该喂给 `resolve_startup_layout` 的快照。
///
/// `restore` 来自 `config.layout.restore_dock_layout`：关闭时即便配置里还留着
/// 上一次的快照也不恢复，行为与「没有快照」完全一致（安装默认布局）。
fn startup_snapshot(restore: bool, saved: Option<&str>) -> Option<&str> {
    if restore {
        saved
    } else {
        None
    }
}

/// 默认布局左栏宽度。
const DEFAULT_LIST_WIDTH: Pixels = px(300.);
/// 默认布局底部标签组高度。
const DEFAULT_BOTTOM_HEIGHT: Pixels = px(208.);

/// 工作台视图。
pub struct DockWorkspace {
    app_state: Entity<AppState>,
    dock_area: Entity<DockArea>,
    model: Entity<WorkbenchModel>,
    save_generation: u64,
    pending_save: Option<Task<()>>,
    _dock_observation: Subscription,
    _app_state_observation: Subscription,
}

impl DockWorkspace {
    /// 构造工作台：注册面板、恢复或安装默认布局、接上持久化。
    pub fn new(app_state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = cx.new(|_| WorkbenchModel::new());
        register_panels(cx, &model);

        let (dock_area, skin) = DockSkin::dock_area(
            "melody-workbench-dock",
            Some(DOCK_LAYOUT_VERSION),
            window,
            cx,
        );
        // 单面板也画完整标签栏：多标签切换是本阶段要验收的能力之一。
        skin.set_panel_style(PanelStyle::TabBar, cx);
        skin.set_close_button_visible(true, cx);
        skin.set_split_divider_line_visible(true, cx);

        let restore_saved = app_state.read(cx).restore_dock_layout();
        let saved = app_state.read(cx).dock_layout_json().map(str::to_string);
        let snapshot = startup_snapshot(restore_saved, saved.as_deref());
        if !restore_saved && saved.is_some() {
            tracing::debug!("已关闭「启动时恢复上次分屏布局」，本次使用默认布局");
        }
        match dock_layout_store::resolve_startup_layout(snapshot) {
            Ok(state) => {
                let loaded = dock_area.update(cx, |area, cx| area.load(state, window, cx));
                match loaded {
                    Ok(()) => tracing::debug!("已从配置恢复 Dock 布局"),
                    Err(error) => tracing::warn!(%error, "Dock 布局恢复失败，安装默认布局"),
                }
            }
            Err(error) => {
                tracing::warn!(%error, "没有可用的 Dock 布局快照，安装默认布局");
            }
        }

        let mut workspace = Self {
            app_state: app_state.clone(),
            dock_area: dock_area.clone(),
            model,
            save_generation: 0,
            pending_save: None,
            _dock_observation: cx.subscribe(&dock_area, |this, _, event, cx| {
                if matches!(event, DockEvent::LayoutChanged) {
                    this.schedule_save(cx);
                }
            }),
            _app_state_observation: cx.observe(&app_state, |_, _, cx| cx.notify()),
        };

        // 快照为空、未知面板或结构不合法时，`load` 之后中心区可能是空的。
        let center_empty = workspace
            .dock_area
            .read(cx)
            .is_empty(DockPlacement::Center, cx);
        if center_empty {
            workspace.install_default_layout(window, cx);
        }

        let locked = app_state.read(cx).layout_locked();
        workspace
            .dock_area
            .update(cx, |area, cx| area.set_locked(locked, window, cx));

        workspace
    }

    /// 立即把当前布局写入内存配置（退出前调用），并取消待执行的防抖任务。
    pub fn flush_layout(&mut self, cx: &mut App) {
        self.save_generation = self.save_generation.wrapping_add(1);
        self.pending_save = None;

        let json = self.dump_json(cx);
        self.app_state
            .update(cx, |state, cx| state.set_dock_layout_json(json, cx));
    }

    /// 把当前布局序列化成 JSON；失败只记录日志并返回 `None`。
    fn dump_json(&self, cx: &App) -> Option<String> {
        let state = self.dock_area.read(cx).dump(cx);
        match dock_layout_store::encode(&state) {
            Ok(json) => Some(json),
            Err(error) => {
                tracing::warn!(%error, "Dock 布局序列化失败，本次不写入配置");
                None
            }
        }
    }

    /// 防抖保存：新一轮编辑会取消上一轮尚未触发的任务。
    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        self.save_generation = self.save_generation.wrapping_add(1);
        let generation = self.save_generation;

        self.pending_save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DOCK_SAVE_DEBOUNCE).await;

            let json = this
                .update(cx, |workspace, cx| {
                    if workspace.save_generation != generation {
                        return None;
                    }
                    workspace.dump_json(cx)
                })
                .ok()
                .flatten();

            let Some(json) = json else {
                return;
            };

            let _ = this.update(cx, |workspace, cx| {
                let app_state = workspace.app_state.clone();
                app_state.update(cx, |state, cx| {
                    state.set_dock_layout_json(Some(json), cx);
                });
            });
        }));
    }

    /// 安装（或重置为）默认布局：左栏资料列表 + 右侧条目预览 + 底部标签组。
    fn install_default_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        tracing::debug!("安装默认 Dock 布局：两栏主区 + 底部标签组");
        let list = build_panel_view(PanelKind::LibraryList, &self.model, window, cx);
        let preview = build_panel_view(PanelKind::DetailPreview, &self.model, window, cx);
        let notes = build_panel_view(PanelKind::QuickNotes, &self.model, window, cx);
        let log = build_panel_view(PanelKind::ActivityLog, &self.model, window, cx);

        self.dock_area.update(cx, |area, cx| {
            // 重置必须彻底：先把四周 dock 全部移除，再装默认的两栏主区 + 底部标签组。
            for placement in [
                DockPlacement::Left,
                DockPlacement::Right,
                DockPlacement::Bottom,
            ] {
                area.remove_dock(placement, window, cx);
            }
            area.set_center(
                DockLayout::h_split()
                    .child(
                        DockLayout::tabs().panel_view(list, cx),
                        Some(DEFAULT_LIST_WIDTH),
                    )
                    .child(DockLayout::tabs().panel_view(preview, cx), None),
                window,
                cx,
            );
            area.set_dock(
                DockPlacement::Bottom,
                DockLayout::tabs().panel_view(notes, cx).panel_view(log, cx),
                window,
                cx,
            );
            area.set_dock_size(DockPlacement::Bottom, DEFAULT_BOTTOM_HEIGHT, window, cx);
        });
    }

    /// `+ 添加面板`：把任一已注册面板插入当前激活的标签组。
    ///
    /// `DockArea::add_panel_view` 的语义是“并入目标区域的第一个标签组”，
    /// 所以先并进中心区，再用 `move_panel` 搬到当前激活面板所在的标签组；
    /// 目标节点已经不存在时 `move_panel` 会安全地什么都不做。
    fn add_panel(&mut self, kind: PanelKind, window: &mut Window, cx: &mut Context<Self>) {
        let handle = build_panel_view(kind, &self.model, window, cx);
        let panel_id = handle.panel_id(cx);
        let target = self
            .model
            .read(cx)
            .active_panel()
            .and_then(|active| self.group_node_of(active, cx));

        self.dock_area.update(cx, |area, cx| {
            area.add_panel_view(handle, DockPlacement::Center, None, window, cx);
            if let Some(node) = target {
                area.move_panel(
                    panel_id,
                    InsertTarget::Tabs {
                        node,
                        ix: None,
                        activate: true,
                    },
                    window,
                    cx,
                );
            }
        });
        self.model.update(cx, |model, cx| {
            model.push_activity(format!("新增面板：{}", kind.label()), cx)
        });
    }

    /// 在四个区域的布局树里找到承载 `panel` 的标签组节点。
    fn group_node_of(&self, panel: PanelId, cx: &App) -> Option<NodeId> {
        let area = self.dock_area.read(cx);
        [
            DockPlacement::Center,
            DockPlacement::Left,
            DockPlacement::Right,
            DockPlacement::Bottom,
        ]
        .into_iter()
        .filter_map(|placement| area.layout(placement))
        .find_map(|tree| find_tabs_containing(tree.root(), panel))
    }

    /// 锁定/解锁布局。
    fn toggle_lock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let locked = !self.app_state.read(cx).layout_locked();
        self.set_layout_locked(locked, window, cx);
    }

    /// 显式设置锁定状态（设置页「锁定布局」开关的转发目标）。
    pub fn set_layout_locked(&mut self, locked: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.app_state.read(cx).layout_locked() == locked {
            return;
        }
        self.app_state
            .update(cx, |state, cx| state.set_layout_locked(locked, cx));
        self.dock_area
            .update(cx, |area, cx| area.set_locked(locked, window, cx));
        self.model.update(cx, |model, cx| {
            model.push_activity(
                if locked {
                    "已锁定布局，拖拽被禁用"
                } else {
                    "已解锁布局，可以拖拽重排"
                },
                cx,
            )
        });
        cx.notify();
    }

    /// 重置为默认布局。
    pub fn reset_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.install_default_layout(window, cx);
        self.model
            .update(cx, |model, cx| model.push_activity("已重置为默认布局", cx));
        cx.notify();
    }

    /// 顶部工具条。
    fn render_toolbar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let locked = self.app_state.read(cx).layout_locked();
        let shell = cx.entity().downgrade();

        let add_menu = {
            let shell = shell.clone();
            Button::new("workbench-add-panel")
                .outline()
                .small()
                .label("添加面板")
                .icon(Icon::new(IconName::Plus).size_4())
                .dropdown_menu(move |menu, _, _| {
                    PanelKind::ALL.iter().fold(menu, |menu, kind| {
                        let kind = *kind;
                        let shell = shell.clone();
                        menu.item(
                            PopupMenuItem::new(kind.label())
                                .icon(Icon::new(kind.icon()))
                                .on_click(move |_, window, cx| {
                                    let _ = shell.update(cx, |workspace, cx| {
                                        workspace.add_panel(kind, window, cx)
                                    });
                                }),
                        )
                    })
                })
        };

        let lock_button = {
            let shell = shell.clone();
            let mut button = Button::new("workbench-toggle-lock")
                .outline()
                .small()
                .selected(locked)
                .label(if locked { "已锁定" } else { "锁定布局" })
                .icon(
                    Icon::new(if locked {
                        IconName::Lock
                    } else {
                        IconName::LockOpen
                    })
                    .size_4(),
                )
                .tooltip(if locked {
                    "解锁后可继续拖拽面板"
                } else {
                    "锁定后禁止拖拽与重排"
                });
            button = button.on_click(move |_, window, cx| {
                let _ = shell.update(cx, |workspace, cx| workspace.toggle_lock(window, cx));
            });
            button
        };

        let reset_button = {
            let shell = shell.clone();
            Button::new("workbench-reset-layout")
                .ghost()
                .small()
                .label("重置默认布局")
                .icon(Icon::new(IconName::RotateCcw).size_4())
                .tooltip("恢复两栏主区 + 底部标签组")
                .on_click(move |_, window, cx| {
                    let _ = shell.update(cx, |workspace, cx| workspace.reset_layout(window, cx));
                })
        };

        h_flex()
            .w_full()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .px(px(20.))
            .pt(px(16.))
            .pb(px(10.))
            .child(
                v_flex()
                    .gap(px(2.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Icon::new(IconName::LayoutDashboard)
                                    .size_5()
                                    .text_color(theme.foreground),
                            )
                            .child(div().text_size(px(20.)).font_semibold().child("工作台")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("自定义布局 · 拖拽标签可重排，拖到边缘可分屏"),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(6.))
                    .child(add_menu)
                    .child(lock_button)
                    .child(reset_button),
            )
            .into_any_element()
    }
}

/// 深度优先找到包含 `panel` 的标签组节点。
fn find_tabs_containing(node: &PaneNode, panel: PanelId) -> Option<NodeId> {
    match node.kind() {
        PaneRef::Tabs { panels, .. } => panels.contains(&panel).then(|| node.id()),
        PaneRef::Split { children, .. } => children
            .iter()
            .find_map(|child| find_tabs_containing(child, panel)),
    }
}

impl Render for DockWorkspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let toolbar = self.render_toolbar(cx);

        v_flex()
            .id("workbench-workspace")
            .size_full()
            .min_h_0()
            .child(toolbar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(self.dock_area.clone()),
            )
    }
}

// 逐个导入，避免把 gpui 的 `test` 属性宏带进测试模块。
#[cfg(test)]
mod tests {
    use super::startup_snapshot;
    use crate::workspace::dock_layout_store::{self, DockLayoutError};

    /// 关闭「启动时恢复上次分屏布局」后，即使配置里仍有快照也必须走默认布局。
    #[test]
    fn disabling_restore_ignores_the_saved_snapshot() {
        let saved = r#"{"version":1,"center":null}"#;

        // 关闭开关：快照被丢弃，最终与“没有快照”走同一条默认布局分支。
        let snapshot = startup_snapshot(false, Some(saved));
        assert_eq!(snapshot, None);
        assert!(matches!(
            dock_layout_store::resolve_startup_layout(snapshot),
            Err(DockLayoutError::Empty)
        ));

        // 打开开关：行为保持现状，快照会被送去解析（这份 JSON 不合法，
        // 因此报的是解析错误而不是 Empty，说明“确实尝试恢复了”）。
        let snapshot = startup_snapshot(true, Some(saved));
        assert_eq!(snapshot, Some(saved));
        assert!(!matches!(
            dock_layout_store::resolve_startup_layout(snapshot),
            Err(DockLayoutError::Empty)
        ));

        // 没有快照时两种开关设置都不会 panic。
        assert_eq!(startup_snapshot(false, None), None);
        assert_eq!(startup_snapshot(true, None), None);
        assert!(matches!(
            dock_layout_store::resolve_startup_layout(startup_snapshot(true, None)),
            Err(DockLayoutError::Empty)
        ));
    }
}
