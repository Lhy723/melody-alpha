//! 插件 UI 回传事件。
//!
//! 宿主只把「节点 id + 语义值」回传给插件，不暴露任何 GPUI 类型；插件根据
//! [`UiEvent`] 更新自己的状态并重新提交 [`crate::ViewNode`] 树。

use serde::{Deserialize, Serialize};

use crate::view::MAX_NODE_ID_LEN;

/// Widget 高阶组件的自定义事件负载上限。
pub const MAX_WIDGET_PAYLOAD_BYTES: usize = 64 * 1024;

/// 单次文件拖放允许的路径条数上限。
///
/// 一次拖入几百个文件在 Finder 里只需框选一次，宿主若照单全收，一次事件就能
/// 让插件（以及宿主的路径规范化）处理上万条路径。64 条覆盖「拖几个文件进来」
/// 的真实用法，超出的部分由宿主在渲染层直接丢弃并记日志。
pub const MAX_DROPPED_PATHS: usize = 64;

/// 单条拖放路径的长度上限（字符数）。
///
/// 与 [`crate::view::MAX_IMAGE_SRC_LEN`] 同一量级：正常绝对路径远小于此值，
/// 上限只用来挡住「一条事件塞进 1 MiB 路径」的滥用。
pub const MAX_DROPPED_PATH_LEN: usize = 4096;

/// 插件界面产生的交互事件。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiEvent {
    /// 按钮点击。
    ButtonClick {
        /// 节点 id。
        id: String,
    },
    /// 单行输入变化。
    InputChanged {
        /// 节点 id。
        id: String,
        /// 新值。
        value: String,
    },
    /// 多行输入变化。
    TextareaChanged {
        /// 节点 id。
        id: String,
        /// 新值。
        value: String,
    },
    /// 开关切换。
    SwitchToggled {
        /// 节点 id。
        id: String,
        /// 新值。
        value: bool,
    },
    /// 标签页切换。
    TabSelected {
        /// 节点 id。
        id: String,
        /// 被选中的标签 id。
        tab_id: String,
    },
    /// 列表项选中。
    ListItemSelected {
        /// 节点 id。
        id: String,
        /// 被选中的列表项 id。
        item_id: String,
    },
    /// 树节点展开/收起。
    TreeNodeToggled {
        /// 节点 id。
        id: String,
        /// 树节点 id。
        node_id: String,
        /// 是否展开。
        expanded: bool,
    },
    /// 树节点被点击选中（通常为叶子文件节点）。
    TreeNodeSelected {
        /// 节点 id。
        id: String,
        /// 被选中的树节点 id。
        node_id: String,
    },
    /// 树节点行尾操作按钮被点击（不会同时触发 `TreeNodeSelected`）。
    TreeNodeAction {
        /// 树节点 id。
        id: String,
        /// 被操作的树节点 id。
        node_id: String,
        /// 行尾操作按钮 id。
        action_id: String,
    },
    /// 树节点右键菜单项被点击。
    TreeNodeContextMenu {
        /// 树节点 id。
        id: String,
        /// 被右键的树节点 id。
        node_id: String,
        /// 菜单项 id。
        action_id: String,
    },
    /// 复选框切换。
    CheckboxChanged {
        /// 节点 id。
        id: String,
        /// 新值。
        checked: bool,
    },
    /// 下拉选择变化。
    SelectChanged {
        /// 节点 id。
        id: String,
        /// 被选中的选项 `value`。
        value: String,
    },
    /// 滑块拖动。
    SliderChanged {
        /// 节点 id。
        id: String,
        /// 新值。
        value: f32,
    },
    /// 面包屑层级点击。
    BreadcrumbClick {
        /// 节点 id。
        id: String,
        /// 被点击的层级 id。
        item_id: String,
    },
    /// 折叠面板展开/收起。
    AccordionToggled {
        /// 节点 id。
        id: String,
        /// 条目 id。
        item_id: String,
        /// 是否展开。
        expanded: bool,
    },
    /// 分页切换。
    PageChanged {
        /// 节点 id。
        id: String,
        /// 新页码（从 1 开始）。
        page: u32,
    },
    /// 模态框关闭请求。
    ModalClosed {
        /// 节点 id。
        id: String,
    },
    /// 可点击容器点击。
    BoxClick {
        /// 节点 id。
        id: String,
    },
    /// 分栏拖拽结束（`ratio` 为拖拽后的首侧占比，0..=1）。
    SplitResized {
        /// 分栏节点 id。
        id: String,
        /// 新占比。
        ratio: f32,
    },
    /// 标签页关闭按钮点击。
    TabClosed {
        /// 节点 id。
        id: String,
        /// 被关闭的标签 id。
        tab_id: String,
    },
    /// 提及输入框的候选查询（`trigger` 为触发字符，如 `@` / `/`）。
    MentionQuery {
        /// 节点 id。
        id: String,
        /// 触发字符。
        trigger: String,
        /// 触发字符后的查询串。
        query: String,
    },
    /// 提及候选项被选中。
    MentionSelected {
        /// 节点 id。
        id: String,
        /// 被选中的候选项 `value`。
        value: String,
    },
    /// 提及输入框提交。
    ComposerSubmitted {
        /// 节点 id。
        id: String,
        /// 提交时的文本。
        value: String,
    },
    /// 提及输入框取消（如 Esc）或清空。
    ComposerCancelled {
        /// 节点 id。
        id: String,
    },
    /// 画布点击；`hit_id` 为被点中的指令 `hit_id`，点空白处为 `None`。
    CanvasClick {
        /// 画布节点 id。
        id: String,
        /// 命中的命中区 id。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hit_id: Option<String>,
    },
    /// 可编辑代码视图的内容变化（失焦 / 去抖后回传）。
    CodeEditorChanged {
        /// 节点 id。
        id: String,
        /// 新文本。
        value: String,
    },
    /// 可编辑代码视图的保存请求（回车 / `Cmd+S`）。
    CodeEditorSave {
        /// 节点 id。
        id: String,
        /// 当前文本。
        value: String,
    },
    /// 页面级快捷键触发。
    Shortcut {
        /// 快捷键声明里的 id。
        id: String,
        /// 实际按键组合（与声明一致，便于插件区分）。
        key: String,
    },
    /// 右键菜单项被点击。
    ContextMenuAction {
        /// 挂载菜单的容器 id。
        id: String,
        /// 被点击的菜单项 id。
        item_id: String,
    },
    /// 系统通知被点击（`id` 为通知声明里的 `action_id`）。
    NotificationClicked {
        /// 通知动作 id。
        id: String,
    },
    /// 原生高阶组件的自定义事件（如代码块「复制」按钮）。
    WidgetEvent {
        /// 节点 id。
        id: String,
        /// 组件类型。
        kind: String,
        /// 事件名。
        event: String,
        /// 事件负载。
        #[serde(default)]
        payload: serde_json::Value,
    },
    /// 用户把本地文件 / 目录拖进了开启了 `accept_drops` 的控件。
    ///
    /// `target_id` 是接收拖放的节点 id（`Box` / `Page` / `MentionInput` 的
    /// `id`）；`paths` 是宿主规范化后的绝对路径，已去重、已校验存在性。
    /// 只有显式开启 `accept_drops` 的节点才会收到该事件。
    FilesDropped {
        /// 接收拖放的节点 id。
        target_id: String,
        /// 规范化后的绝对路径（已去重，最多 [`MAX_DROPPED_PATHS`] 条）。
        paths: Vec<String>,
    },
    /// 用户关闭了插件的某个子窗口。
    ///
    /// 插件通过 `open_window` 帧打开的窗口被用户点关闭按钮关闭后，宿主回传
    /// 该事件；插件应把它当成「这个 `window_id` 已经不存在」，后续对它的
    /// `update_window` / `close_window` 都会被宿主拒绝。
    WindowClosed {
        /// 被关闭的子窗口 id（与 `open_window` 帧里的 `window_id` 一致）。
        window_id: String,
    },
}

impl UiEvent {
    /// 事件来源节点 id。
    pub fn node_id(&self) -> &str {
        match self {
            Self::ButtonClick { id }
            | Self::InputChanged { id, .. }
            | Self::TextareaChanged { id, .. }
            | Self::SwitchToggled { id, .. }
            | Self::TabSelected { id, .. }
            | Self::ListItemSelected { id, .. }
            | Self::TreeNodeToggled { id, .. }
            | Self::TreeNodeSelected { id, .. }
            | Self::TreeNodeAction { id, .. }
            | Self::TreeNodeContextMenu { id, .. }
            | Self::CheckboxChanged { id, .. }
            | Self::SelectChanged { id, .. }
            | Self::SliderChanged { id, .. }
            | Self::BreadcrumbClick { id, .. }
            | Self::AccordionToggled { id, .. }
            | Self::PageChanged { id, .. }
            | Self::ModalClosed { id }
            | Self::BoxClick { id }
            | Self::SplitResized { id, .. }
            | Self::TabClosed { id, .. }
            | Self::MentionQuery { id, .. }
            | Self::MentionSelected { id, .. }
            | Self::ComposerSubmitted { id, .. }
            | Self::ComposerCancelled { id }
            | Self::CodeEditorChanged { id, .. }
            | Self::CodeEditorSave { id, .. }
            | Self::Shortcut { id, .. }
            | Self::ContextMenuAction { id, .. }
            | Self::NotificationClicked { id }
            | Self::CanvasClick { id, .. }
            | Self::WidgetEvent { id, .. } => id,
            // 子窗口事件没有节点 id：窗口 id 就是它的稳定身份，宿主与插件
            // 都用它定位「哪一个窗口」。
            Self::FilesDropped { target_id, .. } => target_id,
            Self::WindowClosed { window_id } => window_id,
        }
    }

    /// 事件类型名（与序列化标签一致）。
    pub fn kind(&self) -> &'static str {
        match self {
            Self::ButtonClick { .. } => "button_click",
            Self::InputChanged { .. } => "input_changed",
            Self::TextareaChanged { .. } => "textarea_changed",
            Self::SwitchToggled { .. } => "switch_toggled",
            Self::TabSelected { .. } => "tab_selected",
            Self::ListItemSelected { .. } => "list_item_selected",
            Self::TreeNodeToggled { .. } => "tree_node_toggled",
            Self::TreeNodeSelected { .. } => "tree_node_selected",
            Self::TreeNodeAction { .. } => "tree_node_action",
            Self::TreeNodeContextMenu { .. } => "tree_node_context_menu",
            Self::CheckboxChanged { .. } => "checkbox_changed",
            Self::SelectChanged { .. } => "select_changed",
            Self::SliderChanged { .. } => "slider_changed",
            Self::BreadcrumbClick { .. } => "breadcrumb_click",
            Self::AccordionToggled { .. } => "accordion_toggled",
            Self::PageChanged { .. } => "page_changed",
            Self::ModalClosed { .. } => "modal_closed",
            Self::BoxClick { .. } => "box_click",
            Self::SplitResized { .. } => "split_resized",
            Self::TabClosed { .. } => "tab_closed",
            Self::MentionQuery { .. } => "mention_query",
            Self::MentionSelected { .. } => "mention_selected",
            Self::ComposerSubmitted { .. } => "composer_submitted",
            Self::ComposerCancelled { .. } => "composer_cancelled",
            Self::CanvasClick { .. } => "canvas_click",
            Self::CodeEditorChanged { .. } => "code_editor_changed",
            Self::CodeEditorSave { .. } => "code_editor_save",
            Self::Shortcut { .. } => "shortcut",
            Self::ContextMenuAction { .. } => "context_menu_action",
            Self::NotificationClicked { .. } => "notification_clicked",
            Self::WidgetEvent { .. } => "widget_event",
            Self::FilesDropped { .. } => "files_dropped",
            Self::WindowClosed { .. } => "window_closed",
        }
    }

    /// 校验事件数据（宿主在转交插件前调用）。
    pub fn validate(&self) -> Result<(), UiEventError> {
        validate_id(self.node_id())?;
        match self {
            Self::ButtonClick { .. } | Self::CanvasClick { .. } => {}
            Self::InputChanged { value, .. } | Self::TextareaChanged { value, .. } => {
                if value.len() > 1024 * 1024 {
                    return Err(UiEventError::PayloadTooLarge);
                }
            }
            Self::SwitchToggled { .. } => {}
            Self::TabSelected { tab_id, .. } => validate_id(tab_id)?,
            Self::ListItemSelected { item_id, .. } => validate_id(item_id)?,
            Self::TreeNodeToggled { node_id, .. } | Self::TreeNodeSelected { node_id, .. } => {
                validate_id(node_id)?
            }
            Self::TreeNodeAction {
                node_id, action_id, ..
            }
            | Self::TreeNodeContextMenu {
                node_id, action_id, ..
            } => {
                validate_id(node_id)?;
                validate_id(action_id)?;
            }
            Self::CheckboxChanged { .. } => {}
            Self::SelectChanged { value, .. } => {
                if value.chars().count() > 1024 {
                    return Err(UiEventError::InvalidField("value"));
                }
            }
            Self::SliderChanged { value, .. } => {
                if !value.is_finite() {
                    return Err(UiEventError::InvalidField("value"));
                }
            }
            Self::BreadcrumbClick { item_id, .. } => validate_id(item_id)?,
            Self::AccordionToggled { item_id, .. } => validate_id(item_id)?,
            Self::PageChanged { page, .. } => {
                if *page == 0 {
                    return Err(UiEventError::InvalidField("page"));
                }
            }
            Self::ModalClosed { .. } | Self::BoxClick { .. } | Self::ComposerCancelled { .. } => {}
            Self::SplitResized { ratio, .. } => {
                if !ratio.is_finite() || !(0.0..=1.0).contains(ratio) {
                    return Err(UiEventError::InvalidField("ratio"));
                }
            }
            Self::TabClosed { tab_id, .. } => validate_id(tab_id)?,
            Self::MentionQuery { trigger, query, .. } => {
                if trigger.is_empty() || trigger.chars().count() > 32 {
                    return Err(UiEventError::InvalidField("trigger"));
                }
                if query.chars().count() > 1024 {
                    return Err(UiEventError::InvalidField("query"));
                }
            }
            Self::MentionSelected { value, .. } => {
                if value.is_empty() || value.chars().count() > 1024 {
                    return Err(UiEventError::InvalidField("value"));
                }
            }
            Self::ComposerSubmitted { value, .. } => {
                // 与 `InputChanged` 同一上限：一次提交最多 1 MiB 文本。
                if value.len() > 1024 * 1024 {
                    return Err(UiEventError::PayloadTooLarge);
                }
            }
            Self::CodeEditorChanged { value, .. } | Self::CodeEditorSave { value, .. } => {
                if value.chars().count() > crate::view::MAX_CODE_EDITOR_LEN {
                    return Err(UiEventError::PayloadTooLarge);
                }
            }
            Self::Shortcut { key, .. } => {
                if !crate::view::is_valid_shortcut_key(key) {
                    return Err(UiEventError::InvalidField("key"));
                }
            }
            Self::ContextMenuAction { item_id, .. } => validate_id(item_id)?,
            Self::NotificationClicked { .. } => {}
            Self::WidgetEvent {
                kind,
                event,
                payload,
                ..
            } => {
                if kind.is_empty() || kind.len() > 64 {
                    return Err(UiEventError::InvalidField("kind"));
                }
                if event.is_empty() || event.len() > 128 {
                    return Err(UiEventError::InvalidField("event"));
                }
                if let Ok(encoded) = serde_json::to_vec(payload) {
                    if encoded.len() > MAX_WIDGET_PAYLOAD_BYTES {
                        return Err(UiEventError::PayloadTooLarge);
                    }
                }
            }
            Self::FilesDropped { paths, .. } => {
                if paths.is_empty() {
                    return Err(UiEventError::InvalidField("paths"));
                }
                if paths.len() > MAX_DROPPED_PATHS {
                    return Err(UiEventError::PayloadTooLarge);
                }
                for path in paths {
                    if path.is_empty() || path.chars().count() > MAX_DROPPED_PATH_LEN {
                        return Err(UiEventError::InvalidField("paths"));
                    }
                }
            }
            Self::WindowClosed { window_id } => {
                // 窗口 id 与节点 id 同一套规则：`[A-Za-z0-9._:-]`，≤ 128 字节
                // （字符集为纯 ASCII，字节数 == 字符数）。
                if !crate::view::is_valid_node_id(window_id) {
                    return Err(UiEventError::InvalidField("window_id"));
                }
            }
        }
        if let Self::CanvasClick {
            hit_id: Some(hit_id),
            ..
        } = self
        {
            validate_id(hit_id)?;
        }
        Ok(())
    }
}

fn validate_id(id: &str) -> Result<(), UiEventError> {
    if id.is_empty() || id.len() > MAX_NODE_ID_LEN {
        return Err(UiEventError::InvalidField("id"));
    }
    Ok(())
}

/// 事件校验错误。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UiEventError {
    /// 字段非法。
    #[error("事件字段非法：{0}")]
    InvalidField(&'static str),
    /// 负载过大。
    #[error("事件负载超过 {MAX_WIDGET_PAYLOAD_BYTES} 字节")]
    PayloadTooLarge,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_events() -> Vec<UiEvent> {
        vec![
            UiEvent::ButtonClick {
                id: "btn".to_string(),
            },
            UiEvent::InputChanged {
                id: "input".to_string(),
                value: "hello".to_string(),
            },
            UiEvent::TextareaChanged {
                id: "area".to_string(),
                value: "line\nline".to_string(),
            },
            UiEvent::SwitchToggled {
                id: "switch".to_string(),
                value: true,
            },
            UiEvent::TabSelected {
                id: "tabs".to_string(),
                tab_id: "a".to_string(),
            },
            UiEvent::ListItemSelected {
                id: "list".to_string(),
                item_id: "1".to_string(),
            },
            UiEvent::TreeNodeToggled {
                id: "tree".to_string(),
                node_id: "root".to_string(),
                expanded: false,
            },
            UiEvent::TreeNodeSelected {
                id: "tree".to_string(),
                node_id: "file".to_string(),
            },
            UiEvent::TreeNodeAction {
                id: "tree".to_string(),
                node_id: "file".to_string(),
                action_id: "pin".to_string(),
            },
            UiEvent::TreeNodeContextMenu {
                id: "tree".to_string(),
                node_id: "file".to_string(),
                action_id: "archive".to_string(),
            },
            UiEvent::CheckboxChanged {
                id: "opt".to_string(),
                checked: true,
            },
            UiEvent::SelectChanged {
                id: "mode".to_string(),
                value: "b".to_string(),
            },
            UiEvent::SliderChanged {
                id: "level".to_string(),
                value: 3.5,
            },
            UiEvent::BreadcrumbClick {
                id: "crumbs".to_string(),
                item_id: "docs".to_string(),
            },
            UiEvent::AccordionToggled {
                id: "faq".to_string(),
                item_id: "q1".to_string(),
                expanded: true,
            },
            UiEvent::PageChanged {
                id: "pages".to_string(),
                page: 2,
            },
            UiEvent::ModalClosed {
                id: "confirm".to_string(),
            },
            UiEvent::BoxClick {
                id: "tile".to_string(),
            },
            UiEvent::SplitResized {
                id: "main-split".to_string(),
                ratio: 0.35,
            },
            UiEvent::TabClosed {
                id: "tabs".to_string(),
                tab_id: "a".to_string(),
            },
            UiEvent::MentionQuery {
                id: "composer".to_string(),
                trigger: "@".to_string(),
                query: "星".to_string(),
            },
            UiEvent::MentionSelected {
                id: "composer".to_string(),
                value: "user:1".to_string(),
            },
            UiEvent::ComposerSubmitted {
                id: "composer".to_string(),
                value: "你好 @星音".to_string(),
            },
            UiEvent::ComposerCancelled {
                id: "composer".to_string(),
            },
            UiEvent::CanvasClick {
                id: "canvas".to_string(),
                hit_id: Some("bar".to_string()),
            },
            UiEvent::WidgetEvent {
                id: "widget".to_string(),
                kind: "code-block".to_string(),
                event: "copy".to_string(),
                payload: serde_json::json!({ "language": "rust" }),
            },
            UiEvent::FilesDropped {
                target_id: "composer".to_string(),
                paths: vec!["/tmp/a.md".to_string(), "/tmp/b".to_string()],
            },
            UiEvent::WindowClosed {
                window_id: "preview".to_string(),
            },
        ]
    }

    #[test]
    fn every_event_roundtrips_and_validates() -> Result<(), Box<dyn std::error::Error>> {
        for event in all_events() {
            event.validate()?;
            let json = serde_json::to_string(&event)?;
            let decoded: UiEvent = serde_json::from_str(&json)?;
            assert_eq!(decoded, event);
            assert!(json.contains("\"type\""));
            assert!(!event.node_id().is_empty());
            assert!(!event.kind().is_empty());
        }
        Ok(())
    }

    #[test]
    fn invalid_ids_and_payloads_are_rejected() {
        assert!(UiEvent::ButtonClick { id: String::new() }
            .validate()
            .is_err());
        assert!(UiEvent::TabSelected {
            id: "tabs".to_string(),
            tab_id: String::new(),
        }
        .validate()
        .is_err());
        assert!(UiEvent::WidgetEvent {
            id: "w".to_string(),
            kind: String::new(),
            event: "copy".to_string(),
            payload: serde_json::Value::Null,
        }
        .validate()
        .is_err());
        assert!(UiEvent::WidgetEvent {
            id: "w".to_string(),
            kind: "code-block".to_string(),
            event: String::new(),
            payload: serde_json::Value::Null,
        }
        .validate()
        .is_err());
    }

    #[test]
    fn v2_events_validate_their_payloads() {
        assert!(UiEvent::SliderChanged {
            id: "level".to_string(),
            value: f32::NAN,
        }
        .validate()
        .is_err());
        assert!(UiEvent::PageChanged {
            id: "pages".to_string(),
            page: 0,
        }
        .validate()
        .is_err());
        assert!(UiEvent::BreadcrumbClick {
            id: "crumbs".to_string(),
            item_id: String::new(),
        }
        .validate()
        .is_err());
        assert!(UiEvent::AccordionToggled {
            id: "faq".to_string(),
            item_id: String::new(),
            expanded: false,
        }
        .validate()
        .is_err());
        assert!(UiEvent::CheckboxChanged {
            id: String::new(),
            checked: false,
        }
        .validate()
        .is_err());
        assert!(UiEvent::SelectChanged {
            id: "mode".to_string(),
            value: "x".repeat(1025),
        }
        .validate()
        .is_err());
        assert!(UiEvent::ModalClosed {
            id: "confirm".to_string(),
        }
        .validate()
        .is_ok());
        assert!(UiEvent::BoxClick {
            id: "tile".to_string(),
        }
        .validate()
        .is_ok());
    }

    #[test]
    fn v3_events_validate_their_payloads() {
        assert!(UiEvent::SplitResized {
            id: "split".to_string(),
            ratio: 0.0,
        }
        .validate()
        .is_ok());
        assert!(UiEvent::SplitResized {
            id: "split".to_string(),
            ratio: 1.0,
        }
        .validate()
        .is_ok());
        for ratio in [1.5, -0.1, f32::NAN, f32::INFINITY] {
            assert!(UiEvent::SplitResized {
                id: "split".to_string(),
                ratio,
            }
            .validate()
            .is_err());
        }

        assert!(UiEvent::TabClosed {
            id: "tabs".to_string(),
            tab_id: String::new(),
        }
        .validate()
        .is_err());
        assert!(UiEvent::TabClosed {
            id: "tabs".to_string(),
            tab_id: "a".to_string(),
        }
        .validate()
        .is_ok());

        assert!(UiEvent::MentionQuery {
            id: "composer".to_string(),
            trigger: String::new(),
            query: String::new(),
        }
        .validate()
        .is_err());
        assert!(UiEvent::MentionQuery {
            id: "composer".to_string(),
            trigger: "t".repeat(33),
            query: String::new(),
        }
        .validate()
        .is_err());
        assert!(UiEvent::MentionQuery {
            id: "composer".to_string(),
            trigger: "@".to_string(),
            query: "q".repeat(1025),
        }
        .validate()
        .is_err());
        assert!(UiEvent::MentionQuery {
            id: "composer".to_string(),
            trigger: "@".to_string(),
            query: "星".to_string(),
        }
        .validate()
        .is_ok());

        assert!(UiEvent::MentionSelected {
            id: "composer".to_string(),
            value: String::new(),
        }
        .validate()
        .is_err());
        assert!(UiEvent::MentionSelected {
            id: "composer".to_string(),
            value: "v".repeat(1025),
        }
        .validate()
        .is_err());

        assert!(UiEvent::ComposerSubmitted {
            id: "composer".to_string(),
            value: "x".repeat(1024 * 1024 + 1),
        }
        .validate()
        .is_err());
        assert!(
            UiEvent::ComposerSubmitted {
                id: "composer".to_string(),
                value: String::new(),
            }
            .validate()
            .is_ok(),
            "空文本提交是合法的（列表会忽略）"
        );

        assert!(UiEvent::ComposerCancelled { id: String::new() }
            .validate()
            .is_err());
        assert!(UiEvent::ComposerCancelled {
            id: "composer".to_string(),
        }
        .validate()
        .is_ok());
    }

    #[test]
    fn v3_event_kinds_are_stable() {
        let kinds = [
            UiEvent::SplitResized {
                id: "a".to_string(),
                ratio: 0.5,
            }
            .kind(),
            UiEvent::TabClosed {
                id: "a".to_string(),
                tab_id: "b".to_string(),
            }
            .kind(),
            UiEvent::MentionQuery {
                id: "a".to_string(),
                trigger: "@".to_string(),
                query: String::new(),
            }
            .kind(),
            UiEvent::MentionSelected {
                id: "a".to_string(),
                value: "v".to_string(),
            }
            .kind(),
            UiEvent::ComposerSubmitted {
                id: "a".to_string(),
                value: String::new(),
            }
            .kind(),
            UiEvent::ComposerCancelled {
                id: "a".to_string(),
            }
            .kind(),
        ];
        assert_eq!(
            kinds,
            [
                "split_resized",
                "tab_closed",
                "mention_query",
                "mention_selected",
                "composer_submitted",
                "composer_cancelled",
            ]
        );
    }

    #[test]
    fn v2_event_kinds_are_stable() {
        let kinds = [
            UiEvent::CheckboxChanged {
                id: "a".to_string(),
                checked: false,
            }
            .kind(),
            UiEvent::SelectChanged {
                id: "a".to_string(),
                value: "v".to_string(),
            }
            .kind(),
            UiEvent::SliderChanged {
                id: "a".to_string(),
                value: 1.0,
            }
            .kind(),
            UiEvent::BreadcrumbClick {
                id: "a".to_string(),
                item_id: "b".to_string(),
            }
            .kind(),
            UiEvent::AccordionToggled {
                id: "a".to_string(),
                item_id: "b".to_string(),
                expanded: false,
            }
            .kind(),
            UiEvent::PageChanged {
                id: "a".to_string(),
                page: 2,
            }
            .kind(),
            UiEvent::ModalClosed {
                id: "a".to_string(),
            }
            .kind(),
            UiEvent::BoxClick {
                id: "a".to_string(),
            }
            .kind(),
        ];
        assert_eq!(
            kinds,
            [
                "checkbox_changed",
                "select_changed",
                "slider_changed",
                "breadcrumb_click",
                "accordion_toggled",
                "page_changed",
                "modal_closed",
                "box_click",
            ]
        );
    }

    #[test]
    fn files_dropped_roundtrips_and_is_bounded() -> Result<(), Box<dyn std::error::Error>> {
        let event = UiEvent::FilesDropped {
            target_id: "composer".to_string(),
            paths: vec!["/tmp/a.md".to_string()],
        };
        event.validate()?;
        let json = serde_json::to_string(&event)?;
        assert!(json.contains("\"type\":\"files_dropped\""));
        assert_eq!(serde_json::from_str::<UiEvent>(&json)?, event);

        assert!(UiEvent::FilesDropped {
            target_id: "composer".to_string(),
            paths: Vec::new(),
        }
        .validate()
        .is_err());
        assert!(UiEvent::FilesDropped {
            target_id: "composer".to_string(),
            paths: vec![String::new()],
        }
        .validate()
        .is_err());
        assert!(UiEvent::FilesDropped {
            target_id: "composer".to_string(),
            paths: vec!["x".repeat(MAX_DROPPED_PATH_LEN + 1)],
        }
        .validate()
        .is_err());
        let too_many: Vec<String> = (0..=MAX_DROPPED_PATHS)
            .map(|i| format!("/tmp/{i}"))
            .collect();
        assert!(UiEvent::FilesDropped {
            target_id: "composer".to_string(),
            paths: too_many,
        }
        .validate()
        .is_err());
        let exactly: Vec<String> = (0..MAX_DROPPED_PATHS)
            .map(|i| format!("/tmp/{i}"))
            .collect();
        UiEvent::FilesDropped {
            target_id: "composer".to_string(),
            paths: exactly,
        }
        .validate()?;
        Ok(())
    }

    #[test]
    fn window_closed_requires_a_valid_window_id() -> Result<(), Box<dyn std::error::Error>> {
        let event = UiEvent::WindowClosed {
            window_id: "preview".to_string(),
        };
        event.validate()?;
        assert_eq!(event.kind(), "window_closed");
        assert_eq!(event.node_id(), "preview");
        let json = serde_json::to_string(&event)?;
        assert!(json.contains("\"type\":\"window_closed\""));
        assert_eq!(serde_json::from_str::<UiEvent>(&json)?, event);

        for bad in ["", "has space", "路径"] {
            assert!(UiEvent::WindowClosed {
                window_id: bad.to_string(),
            }
            .validate()
            .is_err());
        }
        Ok(())
    }
}
