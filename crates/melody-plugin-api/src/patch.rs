//! 视图树的增量更新协议。
//!
//! 插件每帧重新提交整棵树是协议默认路径；当一次变化只涉及局部（追加一行日志、
//! 换一个 Widget 的参数）时，可以用一串 [`ViewPatchOp`] 描述差异，由宿主按
//! 节点 id 就地应用，避免整树重新序列化与重建控件。
//!
//! # 原子性
//!
//! [`apply_patches`] 永远在**克隆**上应用：任何一步失败（节点不存在、类型不
//! 匹配、下标越界、追加超长、末尾整树 [`ViewNode::validate`] 失败）都会直接
//! 返回错误，调用方手里那棵树一个字节都不会变。全部成功后才整体写回。
//!
//! # 定位规则
//!
//! - 只有带 id 的节点可被定位：[`ViewNode::Button`]、`Input`、`Textarea`、
//!   `MentionInput`、`Switch`、`Tabs`、`List`、`Tree`、`Checkbox`、`Select`、
//!   `Slider`、`Breadcrumb`、`Accordion`、`Pagination`、`Modal`、`Widget`、
//!   `Canvas`、`Presence`，以及 `id` 非空的 `Box` / `Split` / `VirtualList`；
//! - 深度优先、先序遍历里的**第一个**同 id 节点生效；视图校验本身保证 id 全局
//!   唯一，因此正常情况下不会有歧义；
//! - 没有 id 的节点（`Text`、`VStack` 等）不可定位，只会得到
//!   [`ViewError::PatchNodeNotFound`]。

use serde::{Deserialize, Serialize};

use crate::view::{ViewError, ViewNode, MAX_TEXT_LEN};

/// 单个增量补丁操作。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ViewPatchOp {
    /// 用新节点替换 id 命中的节点（可以替换根节点）。
    ReplaceNode {
        /// 目标节点 id。
        id: String,
        /// 新节点。
        node: ViewNode,
    },
    /// 在 id 命中的文本节点末尾追加文本。
    ///
    /// 只对「含文本内容」的节点有效，且只追加到**主文本字段**：`Text.content`、
    /// `Button.label`、`Badge.label`、`Alert.title`、`Card.title`、`Empty.title`、
    /// `Progress.label`、`Switch.label`、`Checkbox.label`、`Modal.title`、
    /// `Input.value`、`Textarea.value`、`MentionInput.value`。主字段是可选的
    /// 节点（`Card` / `Progress`）在字段为 `None` 时报类型不匹配，不做隐式回退。
    AppendText {
        /// 目标节点 id。
        id: String,
        /// 追加内容（可空，空串是 no-op）。
        delta: String,
    },
    /// 替换 `Widget` 节点的 props。
    SetWidgetProps {
        /// 目标 `Widget` 节点 id。
        id: String,
        /// 新的 props（必须是 JSON 对象，由末尾整树校验把关）。
        props: serde_json::Value,
    },
    /// 在父容器的指定下标插入子节点。
    ///
    /// 只有多子节点容器支持按下标寻址：`VStack` / `HStack` / `Grid` /
    /// `VirtualList`。`Split` / `Page` 这类固定槽位容器与 `Box` / `Scroll` /
    /// `Card` / `Modal` 等单子节点包装不参与下标寻址（用 `ReplaceNode` 整段
    /// 替换即可）。
    InsertChild {
        /// 父容器 id。
        parent_id: String,
        /// 插入位置（`0..=子节点数`，等于子节点数即追加）。
        index: usize,
        /// 新子节点。
        node: ViewNode,
    },
    /// 删除 id 命中的节点及其子树（不允许删除根节点）。
    RemoveNode {
        /// 目标节点 id。
        id: String,
    },
}

impl ViewPatchOp {
    /// 操作名（与序列化标签一致，用于错误信息）。
    pub fn kind(&self) -> &'static str {
        match self {
            Self::ReplaceNode { .. } => "replace_node",
            Self::AppendText { .. } => "append_text",
            Self::SetWidgetProps { .. } => "set_widget_props",
            Self::InsertChild { .. } => "insert_child",
            Self::RemoveNode { .. } => "remove_node",
        }
    }
}

/// 按顺序应用一组补丁，成功后整树校验一次。
///
/// 失败时 `root` 保持原样（见模块文档的「原子性」）。
pub fn apply_patches(root: &mut ViewNode, ops: &[ViewPatchOp]) -> Result<(), ViewError> {
    let mut staged = root.clone();
    for op in ops {
        apply_one(&mut staged, op)?;
    }
    // 补丁可能拼出「单独看合法、合起来非法」的树（重复 id、层数超限等），
    // 因此收尾必须跑一次与整树提交完全相同的校验。
    staged.validate()?;
    *root = staged;
    Ok(())
}

fn apply_one(root: &mut ViewNode, op: &ViewPatchOp) -> Result<(), ViewError> {
    match op {
        ViewPatchOp::ReplaceNode { id, node } => {
            let target = find_node_mut(root, id)?;
            *target = node.clone();
        }
        ViewPatchOp::AppendText { id, delta } => {
            let target = find_node_mut(root, id)?;
            let kind = target.kind();
            let Some(text) = text_field_mut(target) else {
                return Err(ViewError::PatchTypeMismatch {
                    op: op.kind(),
                    node: kind,
                });
            };
            // 用字符数而不是字节数：与 `validate()` 的文本上限同一口径。
            if text.chars().count() + delta.chars().count() > MAX_TEXT_LEN {
                return Err(ViewError::PatchTextTooLong);
            }
            text.push_str(delta);
        }
        ViewPatchOp::SetWidgetProps { id, props } => {
            let target = find_node_mut(root, id)?;
            let kind = target.kind();
            let ViewNode::Widget { props: slot, .. } = target else {
                return Err(ViewError::PatchTypeMismatch {
                    op: op.kind(),
                    node: kind,
                });
            };
            slot.clone_from(props);
        }
        ViewPatchOp::InsertChild {
            parent_id,
            index,
            node,
        } => {
            let parent = find_node_mut(root, parent_id)?;
            let kind = parent.kind();
            let Some(children) = children_mut(parent) else {
                return Err(ViewError::PatchTypeMismatch {
                    op: op.kind(),
                    node: kind,
                });
            };
            if *index > children.len() {
                return Err(ViewError::PatchIndexOutOfBounds {
                    index: *index,
                    len: children.len(),
                });
            }
            children.insert(*index, node.clone());
        }
        ViewPatchOp::RemoveNode { id } => {
            if node_id(root) == Some(id.as_str()) {
                return Err(ViewError::PatchCannotRemoveRoot);
            }
            if !remove_child(root, id) {
                return Err(ViewError::PatchNodeNotFound(id.clone()));
            }
        }
    }
    Ok(())
}

/// 按 id 查找可变节点（深度优先、先序）。
fn find_node_mut<'a>(node: &'a mut ViewNode, id: &str) -> Result<&'a mut ViewNode, ViewError> {
    find_node_inner(node, id).ok_or_else(|| ViewError::PatchNodeNotFound(id.to_string()))
}

fn find_node_inner<'a>(node: &'a mut ViewNode, id: &str) -> Option<&'a mut ViewNode> {
    if node_id(node) == Some(id) {
        return Some(node);
    }
    match node {
        ViewNode::VStack { children, .. }
        | ViewNode::HStack { children, .. }
        | ViewNode::Grid { children, .. }
        | ViewNode::VirtualList { children, .. } => find_in_children(children, id),
        ViewNode::Split { first, second, .. } => {
            if let Some(found) = find_node_inner(first, id) {
                return Some(found);
            }
            find_node_inner(second, id)
        }
        ViewNode::Scroll { child, .. }
        | ViewNode::Card { child, .. }
        | ViewNode::Box { child, .. }
        | ViewNode::Modal { child, .. }
        | ViewNode::Transition { child, .. }
        | ViewNode::Presence { child, .. } => find_node_inner(child, id),
        ViewNode::Accordion { items, .. } => items
            .iter_mut()
            .find_map(|item| find_node_inner(&mut item.content, id)),
        ViewNode::Page {
            sidebar, content, ..
        } => {
            if let Some(sidebar) = sidebar.as_deref_mut() {
                if let Some(found) = find_node_inner(sidebar, id) {
                    return Some(found);
                }
            }
            find_node_inner(content, id)
        }
        _ => None,
    }
}

fn find_in_children<'a>(children: &'a mut [ViewNode], id: &str) -> Option<&'a mut ViewNode> {
    children
        .iter_mut()
        .find_map(|child| find_node_inner(child, id))
}

/// 可按下标插入子节点的容器。
fn children_mut(node: &mut ViewNode) -> Option<&mut Vec<ViewNode>> {
    match node {
        ViewNode::VStack { children, .. }
        | ViewNode::HStack { children, .. }
        | ViewNode::Grid { children, .. }
        | ViewNode::VirtualList { children, .. } => Some(children),
        _ => None,
    }
}

/// 在子树里删除 id 命中的直接或间接子节点；返回是否删掉了东西。
fn remove_child(node: &mut ViewNode, id: &str) -> bool {
    match node {
        ViewNode::VStack { children, .. }
        | ViewNode::HStack { children, .. }
        | ViewNode::Grid { children, .. }
        | ViewNode::VirtualList { children, .. } => remove_from_children(children, id),
        ViewNode::Split { first, second, .. } => {
            remove_child(first, id) || remove_child(second, id)
        }
        ViewNode::Scroll { child, .. }
        | ViewNode::Card { child, .. }
        | ViewNode::Box { child, .. }
        | ViewNode::Modal { child, .. }
        | ViewNode::Transition { child, .. }
        | ViewNode::Presence { child, .. } => remove_child(child, id),
        ViewNode::Accordion { items, .. } => items
            .iter_mut()
            .any(|item| remove_child(&mut item.content, id)),
        ViewNode::Page {
            sidebar, content, ..
        } => {
            sidebar
                .as_deref_mut()
                .is_some_and(|sidebar| remove_child(sidebar, id))
                || remove_child(content, id)
        }
        _ => false,
    }
}

fn remove_from_children(children: &mut Vec<ViewNode>, id: &str) -> bool {
    if let Some(position) = children.iter().position(|child| node_id(child) == Some(id)) {
        children.remove(position);
        return true;
    }
    children.iter_mut().any(|child| remove_child(child, id))
}

/// 节点的 id（无 id 的节点返回 `None`）。
fn node_id(node: &ViewNode) -> Option<&str> {
    match node {
        ViewNode::Box { id, .. }
        | ViewNode::Split { id, .. }
        | ViewNode::Text { id, .. }
        | ViewNode::Image { id, .. } => id.as_deref(),
        ViewNode::VirtualList { id, .. }
        | ViewNode::Button { id, .. }
        | ViewNode::Input { id, .. }
        | ViewNode::Textarea { id, .. }
        | ViewNode::MentionInput { id, .. }
        | ViewNode::Switch { id, .. }
        | ViewNode::Tabs { id, .. }
        | ViewNode::List { id, .. }
        | ViewNode::Tree { id, .. }
        | ViewNode::Checkbox { id, .. }
        | ViewNode::Select { id, .. }
        | ViewNode::Slider { id, .. }
        | ViewNode::Breadcrumb { id, .. }
        | ViewNode::Accordion { id, .. }
        | ViewNode::Pagination { id, .. }
        | ViewNode::Modal { id, .. }
        | ViewNode::Widget { id, .. }
        | ViewNode::Canvas { id, .. }
        | ViewNode::CodeEditor { id, .. }
        | ViewNode::Presence { id, .. } => Some(id),
        _ => None,
    }
}

/// 节点的主文本字段（`AppendText` 的合法目标）。
///
/// 「主字段」是节点上承担主要语义的那一个字符串；多文本字段的节点（如同时有
/// `title` 与 `description` 的 `Alert`）只认主字段，避免同一个补丁在两种解释
/// 下产生不同结果。
fn text_field_mut(node: &mut ViewNode) -> Option<&mut String> {
    match node {
        ViewNode::Text { content, .. } => Some(content),
        ViewNode::Button { label, .. } => Some(label),
        ViewNode::Badge { label, .. } => Some(label),
        ViewNode::Alert { title, .. } => Some(title),
        ViewNode::Card { title, .. } => title.as_mut(),
        ViewNode::Empty { title, .. } => Some(title),
        ViewNode::Progress { label, .. } => label.as_mut(),
        ViewNode::Switch { label, .. } => Some(label),
        ViewNode::Checkbox { label, .. } => Some(label),
        ViewNode::Modal { title, .. } => Some(title),
        ViewNode::Input { value, .. } => Some(value),
        ViewNode::Textarea { value, .. } => Some(value),
        ViewNode::MentionInput { value, .. } => Some(value),
        ViewNode::CodeEditor { value, .. } => Some(value),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::{SelectOption, Spacing, StackAlign, StackJustify, TabSpec, TextStyle};

    /// 断言补丁必须失败并取回错误；workspace 关闭了 `unwrap_used`，测试里
    /// 统一走这个显式分支而不是 `unwrap_err()`。
    fn failure(result: Result<(), ViewError>) -> ViewError {
        match result {
            Ok(()) => panic!("补丁必须失败，但返回了 Ok"),
            Err(error) => error,
        }
    }

    /// 一棵覆盖「文本 / 按钮 / Widget / 嵌套列表」的树，根节点没有 id。
    fn base_tree() -> ViewNode {
        ViewNode::vstack(vec![
            ViewNode::Text {
                id: None,
                content: "标题".to_string(),
                style: TextStyle::default(),
            },
            ViewNode::button("go", "开始"),
            ViewNode::Widget {
                kind: "markdown-preview".to_string(),
                id: "preview".to_string(),
                props: serde_json::json!({ "markdown": "# 旧" }),
            },
            ViewNode::Card {
                title: Some("面板".to_string()),
                child: Box::new(ViewNode::VStack {
                    gap: Spacing::Sm,
                    align: StackAlign::Stretch,
                    justify: StackJustify::Start,
                    fill: false,
                    children: vec![ViewNode::Checkbox {
                        id: "opt".to_string(),
                        label: "启用".to_string(),
                        checked: false,
                        disabled: false,
                    }],
                }),
            },
        ])
    }

    fn root_children(tree: &ViewNode) -> &[ViewNode] {
        let ViewNode::VStack { children, .. } = tree else {
            panic!("根节点必须是 v_stack，实际是 {}", tree.kind());
        };
        children
    }

    #[test]
    fn replace_node_swaps_a_subtree() {
        let mut tree = base_tree();
        apply_patches(
            &mut tree,
            &[ViewPatchOp::ReplaceNode {
                id: "go".to_string(),
                node: ViewNode::text("已替换"),
            }],
        )
        .unwrap_or_else(|error| panic!("替换必须成功：{error}"));

        assert!(matches!(
            &root_children(&tree)[1],
            ViewNode::Text { content, .. } if content == "已替换"
        ));
    }

    #[test]
    fn replace_node_can_replace_the_root() {
        let mut tree = ViewNode::VirtualList {
            id: "messages".to_string(),
            stick_to_bottom: false,
            max_height: None,
            fill: false,
            children: vec![ViewNode::text("一")],
        };
        apply_patches(
            &mut tree,
            &[ViewPatchOp::ReplaceNode {
                id: "messages".to_string(),
                node: ViewNode::text("整棵树被换掉"),
            }],
        )
        .unwrap_or_else(|error| panic!("替换根节点必须成功：{error}"));
        assert_eq!(tree, ViewNode::text("整棵树被换掉"));
    }

    #[test]
    fn append_text_extends_the_primary_text_field() {
        let mut tree = base_tree();
        apply_patches(
            &mut tree,
            &[
                ViewPatchOp::AppendText {
                    id: "go".to_string(),
                    delta: "！".to_string(),
                },
                ViewPatchOp::AppendText {
                    id: "opt".to_string(),
                    delta: "（已选）".to_string(),
                },
            ],
        )
        .unwrap_or_else(|error| panic!("追加必须成功：{error}"));

        assert!(matches!(
            &root_children(&tree)[1],
            ViewNode::Button { label, .. } if label == "开始！"
        ));
        assert!(
            format!("{tree:?}").contains("启用（已选）"),
            "嵌套的复选框文案必须被追加"
        );
    }

    #[test]
    fn append_text_rejects_non_text_nodes_and_unknown_ids() {
        let mut tree = base_tree();
        let before = tree.clone();

        let error = failure(apply_patches(
            &mut tree,
            &[ViewPatchOp::AppendText {
                id: "missing".to_string(),
                delta: "x".to_string(),
            }],
        ));
        assert!(matches!(error, ViewError::PatchNodeNotFound(id) if id == "missing"));

        // Widget 没有文本字段。
        let error = failure(apply_patches(
            &mut tree,
            &[ViewPatchOp::AppendText {
                id: "preview".to_string(),
                delta: "x".to_string(),
            }],
        ));
        assert!(matches!(
            error,
            ViewError::PatchTypeMismatch {
                op: "append_text",
                node: "widget"
            }
        ));
        assert_eq!(tree, before, "失败的追加不允许改动原树");
    }

    #[test]
    fn append_text_respects_the_character_limit() {
        let mut node = ViewNode::Textarea {
            id: "area".to_string(),
            value: "a".repeat(MAX_TEXT_LEN - 1),
            label: None,
            placeholder: None,
            rows: 4,
        };
        apply_patches(
            &mut node,
            &[ViewPatchOp::AppendText {
                id: "area".to_string(),
                delta: "b".to_string(),
            }],
        )
        .unwrap_or_else(|error| panic!("恰好到上限必须成功：{error}"));

        let before = node.clone();
        let error = failure(apply_patches(
            &mut node,
            &[ViewPatchOp::AppendText {
                id: "area".to_string(),
                delta: "c".to_string(),
            }],
        ));
        assert!(matches!(error, ViewError::PatchTextTooLong));
        assert_eq!(node, before);
    }

    #[test]
    fn append_text_with_empty_delta_is_a_no_op() {
        let mut node = ViewNode::button("go", "开始");
        apply_patches(
            &mut node,
            &[ViewPatchOp::AppendText {
                id: "go".to_string(),
                delta: String::new(),
            }],
        )
        .unwrap_or_else(|error| panic!("空追加必须成功：{error}"));
        assert_eq!(node, ViewNode::button("go", "开始"));
    }

    #[test]
    fn set_widget_props_only_touches_widgets() {
        let mut tree = base_tree();
        apply_patches(
            &mut tree,
            &[ViewPatchOp::SetWidgetProps {
                id: "preview".to_string(),
                props: serde_json::json!({ "markdown": "# 新" }),
            }],
        )
        .unwrap_or_else(|error| panic!("设置 props 必须成功：{error}"));

        let ViewNode::Widget { props, .. } = &root_children(&tree)[2] else {
            panic!("第三个子节点必须是 widget");
        };
        assert_eq!(props["markdown"], "# 新");

        let error = failure(apply_patches(
            &mut tree,
            &[ViewPatchOp::SetWidgetProps {
                id: "go".to_string(),
                props: serde_json::json!({}),
            }],
        ));
        assert!(matches!(
            error,
            ViewError::PatchTypeMismatch {
                op: "set_widget_props",
                node: "button"
            }
        ));
    }

    #[test]
    fn insert_child_checks_index_and_container() {
        let mut list = ViewNode::VirtualList {
            id: "messages".to_string(),
            stick_to_bottom: true,
            max_height: None,
            fill: false,
            children: vec![ViewNode::text("a")],
        };
        let error = failure(apply_patches(
            &mut list,
            &[ViewPatchOp::InsertChild {
                parent_id: "messages".to_string(),
                index: 2,
                node: ViewNode::text("c"),
            }],
        ));
        assert!(matches!(
            error,
            ViewError::PatchIndexOutOfBounds { index: 2, len: 1 }
        ));

        apply_patches(
            &mut list,
            &[ViewPatchOp::InsertChild {
                parent_id: "messages".to_string(),
                index: 1,
                node: ViewNode::text("b"),
            }],
        )
        .unwrap_or_else(|error| panic!("合法下标必须成功：{error}"));
        let ViewNode::VirtualList { children, .. } = &list else {
            panic!("必须是 virtual_list");
        };
        assert_eq!(children.len(), 2);
        assert!(matches!(&children[1], ViewNode::Text { content, .. } if content == "b"));

        // Box 是单子节点包装，不支持按下标插入。
        let mut wrapped = ViewNode::Box {
            context_menu: Vec::new(),
            id: Some("panel".to_string()),
            padding: Spacing::Sm,
            radius: Default::default(),
            background: None,
            border: None,
            max_width: None,
            width: None,
            max_height: None,
            fill: false,
            clickable: false,
            accept_drops: false,
            child: Box::new(ViewNode::text("内容")),
        };
        let error = failure(apply_patches(
            &mut wrapped,
            &[ViewPatchOp::InsertChild {
                parent_id: "panel".to_string(),
                index: 0,
                node: ViewNode::text("x"),
            }],
        ));
        assert!(matches!(
            error,
            ViewError::PatchTypeMismatch {
                op: "insert_child",
                node: "box"
            }
        ));

        // 追加到末尾（index == len）是合法的。
        apply_patches(
            &mut list,
            &[ViewPatchOp::InsertChild {
                parent_id: "messages".to_string(),
                index: 2,
                node: ViewNode::text("c"),
            }],
        )
        .unwrap_or_else(|error| panic!("末尾追加必须成功：{error}"));
    }

    #[test]
    fn insert_child_requires_an_addressable_parent() {
        // 根 VStack 没有 id：任何补丁都无法把它当作父容器。
        let mut tree = ViewNode::VStack {
            gap: Spacing::Sm,
            align: StackAlign::Stretch,
            justify: StackJustify::Start,
            fill: false,
            children: vec![ViewNode::text("a")],
        };
        let before = tree.clone();
        let error = failure(apply_patches(
            &mut tree,
            &[ViewPatchOp::InsertChild {
                parent_id: "any".to_string(),
                index: 0,
                node: ViewNode::text("b"),
            }],
        ));
        assert!(matches!(error, ViewError::PatchNodeNotFound(_)));
        assert_eq!(tree, before);
    }

    #[test]
    fn remove_node_deletes_subtrees_but_not_the_root() {
        let mut tree = base_tree();
        apply_patches(
            &mut tree,
            &[ViewPatchOp::RemoveNode {
                id: "opt".to_string(),
            }],
        )
        .unwrap_or_else(|error| panic!("删除嵌套节点必须成功：{error}"));
        assert!(!format!("{tree:?}").contains("opt"));

        let error = failure(apply_patches(
            &mut tree,
            &[ViewPatchOp::RemoveNode {
                id: "opt".to_string(),
            }],
        ));
        assert!(matches!(error, ViewError::PatchNodeNotFound(id) if id == "opt"));

        // 有 id 的根节点删除自己必须被拒绝。
        let mut list = ViewNode::VirtualList {
            id: "messages".to_string(),
            stick_to_bottom: false,
            max_height: None,
            fill: false,
            children: vec![ViewNode::button("a", "A")],
        };
        let error = failure(apply_patches(
            &mut list,
            &[ViewPatchOp::RemoveNode {
                id: "messages".to_string(),
            }],
        ));
        assert!(matches!(error, ViewError::PatchCannotRemoveRoot));

        apply_patches(
            &mut list,
            &[ViewPatchOp::RemoveNode {
                id: "a".to_string(),
            }],
        )
        .unwrap_or_else(|error| panic!("删除子节点必须成功：{error}"));
        let ViewNode::VirtualList { children, .. } = &list else {
            panic!("必须是 virtual_list");
        };
        assert!(children.is_empty());
    }

    #[test]
    fn a_failed_batch_leaves_the_tree_untouched() {
        let original = base_tree();
        let mut tree = original.clone();
        // 第一个补丁成功、第二个失败：整批回滚。
        let error = failure(apply_patches(
            &mut tree,
            &[
                ViewPatchOp::ReplaceNode {
                    id: "go".to_string(),
                    node: ViewNode::text("临时"),
                },
                ViewPatchOp::RemoveNode {
                    id: "not-there".to_string(),
                },
            ],
        ));
        assert!(matches!(error, ViewError::PatchNodeNotFound(id) if id == "not-there"));
        assert_eq!(tree, original, "失败批次不允许改动原树");
    }

    #[test]
    fn final_validation_rejects_invalid_trees() {
        // 每个补丁单独看都合法，但插进来制造了重复 id。
        let mut list = ViewNode::VirtualList {
            id: "messages".to_string(),
            stick_to_bottom: false,
            max_height: None,
            fill: false,
            children: vec![ViewNode::button("dup", "A")],
        };
        let before = list.clone();
        let error = failure(apply_patches(
            &mut list,
            &[ViewPatchOp::InsertChild {
                parent_id: "messages".to_string(),
                index: 1,
                node: ViewNode::button("dup", "B"),
            }],
        ));
        assert!(matches!(error, ViewError::DuplicateId(id) if id == "dup"));
        assert_eq!(list, before, "校验失败同样不允许改动原树");

        // Widget props 非对象：单步补丁合法，整树校验拒绝。
        let mut tree = base_tree();
        let before = tree.clone();
        let error = failure(apply_patches(
            &mut tree,
            &[ViewPatchOp::SetWidgetProps {
                id: "preview".to_string(),
                props: serde_json::json!([1, 2, 3]),
            }],
        ));
        assert!(matches!(error, ViewError::Invalid { node: "widget", .. }));
        assert_eq!(tree, before);
    }

    #[test]
    fn patch_ops_roundtrip_through_json() -> Result<(), Box<dyn std::error::Error>> {
        let ops = vec![
            ViewPatchOp::ReplaceNode {
                id: "a".to_string(),
                node: ViewNode::text("x"),
            },
            ViewPatchOp::AppendText {
                id: "a".to_string(),
                delta: "y".to_string(),
            },
            ViewPatchOp::SetWidgetProps {
                id: "w".to_string(),
                props: serde_json::json!({ "k": 1 }),
            },
            ViewPatchOp::InsertChild {
                parent_id: "p".to_string(),
                index: 2,
                node: ViewNode::button("b", "B"),
            },
            ViewPatchOp::RemoveNode {
                id: "c".to_string(),
            },
        ];
        for op in ops {
            let json = serde_json::to_string(&op)?;
            assert!(json.contains("\"op\""));
            let decoded: ViewPatchOp = serde_json::from_str(&json)?;
            assert_eq!(decoded, op);
            assert!(!op.kind().is_empty());
        }
        assert_eq!(
            ViewPatchOp::RemoveNode {
                id: "c".to_string()
            }
            .kind(),
            "remove_node"
        );
        // 未知操作必须被拒绝。
        assert!(serde_json::from_str::<ViewPatchOp>(r#"{"op":"explode","id":"a"}"#).is_err());
        Ok(())
    }

    #[test]
    fn tabbed_and_mention_nodes_are_addressable() {
        let mut tree = ViewNode::VStack {
            gap: Spacing::Sm,
            align: StackAlign::Stretch,
            justify: StackJustify::Start,
            fill: false,
            children: vec![
                ViewNode::Tabs {
                    id: "tabs".to_string(),
                    tabs: vec![TabSpec {
                        id: "a".to_string(),
                        label: "A".to_string(),
                        badge: None,
                        closable: true,
                        dirty: false,
                    }],
                    selected: Some("a".to_string()),
                },
                ViewNode::MentionInput {
                    id: "composer".to_string(),
                    value: "hi".to_string(),
                    placeholder: None,
                    attachments: Vec::new(),
                    suggestions: vec![SelectOption {
                        value: "user:1".to_string(),
                        label: "星音".to_string(),
                    }],
                    submit_on_enter: true,
                    busy: false,
                    fused: false,
                    accept_drops: true,
                },
            ],
        };
        apply_patches(
            &mut tree,
            &[ViewPatchOp::AppendText {
                id: "composer".to_string(),
                delta: "@".to_string(),
            }],
        )
        .unwrap_or_else(|error| panic!("mention_input 必须可追加：{error}"));
        assert!(matches!(
            &root_children(&tree)[1],
            ViewNode::MentionInput { value, .. } if value == "hi@"
        ));

        // Tabs 不是文本节点。
        let error = failure(apply_patches(
            &mut tree,
            &[ViewPatchOp::AppendText {
                id: "tabs".to_string(),
                delta: "x".to_string(),
            }],
        ));
        assert!(matches!(
            error,
            ViewError::PatchTypeMismatch {
                op: "append_text",
                node: "tabs"
            }
        ));
    }

    #[test]
    fn empty_op_list_is_accepted() {
        let mut tree = base_tree();
        let before = tree.clone();
        apply_patches(&mut tree, &[]).unwrap_or_else(|error| panic!("空补丁必须成功：{error}"));
        assert_eq!(tree, before);
    }
}

#[cfg(test)]
mod pl20_tests {
    use super::*;
    use crate::view::TextStyle;

    /// 带 id 的 `Text` 可以被补丁直接定位（流式文本不必整树重发）。
    #[test]
    fn text_with_id_is_addressable() {
        let mut tree = ViewNode::vstack(vec![ViewNode::Text {
            id: Some("stream".to_string()),
            content: "第一行".to_string(),
            style: TextStyle::default(),
        }]);
        apply_patches(
            &mut tree,
            &[ViewPatchOp::AppendText {
                id: "stream".to_string(),
                delta: "\n第二行".to_string(),
            }],
        )
        .unwrap_or_else(|error| panic!("追加必须成功：{error}"));
        assert!(matches!(
            &tree,
            ViewNode::VStack { children, .. }
                if matches!(&children[0], ViewNode::Text { content, .. } if content.ends_with("第二行"))
        ));

        let error = apply_patches(
            &mut tree,
            &[ViewPatchOp::ReplaceNode {
                id: "stream".to_string(),
                node: ViewNode::text("替换"),
            }],
        );
        assert!(error.is_ok(), "带 id 的 Text 必须可整体替换");
    }

    /// 可编辑代码视图可被 `AppendText` 定位，且不受 16 KiB 文本上限约束。
    #[test]
    fn code_editor_is_addressable_and_has_a_larger_limit() {
        let mut node = ViewNode::CodeEditor {
            id: "editor".to_string(),
            value: "fn main() {}".to_string(),
            language: Some("rust".to_string()),
            read_only: false,
            rows: 20,
            line_numbers: true,
        };
        apply_patches(
            &mut node,
            &[ViewPatchOp::AppendText {
                id: "editor".to_string(),
                delta: "\n// 注释".to_string(),
            }],
        )
        .unwrap_or_else(|error| panic!("代码视图必须可追加：{error}"));
        assert!(matches!(&node, ViewNode::CodeEditor { value, .. } if value.contains("// 注释")));

        // 16 KiB 文本对 `Textarea` 是上限，对代码视图不是。
        let big = "x".repeat(crate::view::MAX_TEXT_LEN + 1024);
        assert!(ViewNode::Textarea {
            id: "area".to_string(),
            value: big.clone(),
            label: None,
            placeholder: None,
            rows: 4,
        }
        .validate()
        .is_err());
        assert!(ViewNode::CodeEditor {
            id: "editor".to_string(),
            value: big,
            language: None,
            read_only: false,
            rows: 20,
            line_numbers: true,
        }
        .validate()
        .is_ok());
    }

    /// 新节点的 `id` 参与全局唯一性校验：重复 id 必须在协议层拒绝。
    #[test]
    fn new_node_ids_take_part_in_global_uniqueness() {
        let tree = ViewNode::vstack(vec![
            ViewNode::Text {
                id: Some("dup".to_string()),
                content: "a".to_string(),
                style: TextStyle::default(),
            },
            ViewNode::Image {
                id: Some("dup".to_string()),
                src: "plugin:thumb.png".to_string(),
                alt: None,
                width: None,
                height: None,
                fit: crate::view::ImageFit::Contain,
                radius: Default::default(),
            },
        ]);
        assert!(tree.validate().is_err());
    }
}
