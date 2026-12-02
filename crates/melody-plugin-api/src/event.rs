//! 插件 UI 回传事件。
//!
//! 宿主只把「节点 id + 语义值」回传给插件，不暴露任何 GPUI 类型；插件根据
//! [`UiEvent`] 更新自己的状态并重新提交 [`crate::ViewNode`] 树。

use serde::{Deserialize, Serialize};

use crate::view::MAX_NODE_ID_LEN;

/// Widget 高阶组件的自定义事件负载上限。
pub const MAX_WIDGET_PAYLOAD_BYTES: usize = 64 * 1024;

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
    /// 画布点击；`hit_id` 为被点中的指令 `hit_id`，点空白处为 `None`。
    CanvasClick {
        /// 画布节点 id。
        id: String,
        /// 命中的命中区 id。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hit_id: Option<String>,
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
            | Self::CanvasClick { id, .. }
            | Self::WidgetEvent { id, .. } => id,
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
            Self::CanvasClick { .. } => "canvas_click",
            Self::WidgetEvent { .. } => "widget_event",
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
}
