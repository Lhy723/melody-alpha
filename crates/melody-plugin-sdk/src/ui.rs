//! 声明式 UI 的便捷构造器：插件只描述结构与语义，颜色一律走 `ColorToken`。
//!
//! 这些函数是纯语法糖，产物就是 `melody_plugin_api::ViewNode`；需要更细的控制
//! （自定义 `TextStyle`、树形结构、裸 `DrawCmd`）时直接构造 `ViewNode` 即可。

use melody_plugin_api::{
    ButtonStyle, ColorToken, DrawCmd, ListItem, Spacing, StackAlign, TextSize, TextStyle,
    TextWeight, TreeNode, ViewNode,
};

/// 正文文本。
pub fn text(content: impl Into<String>) -> ViewNode {
    ViewNode::text(content)
}

/// 次要说明文本（`muted` + `sm`）。
pub fn muted(content: impl Into<String>) -> ViewNode {
    ViewNode::Text {
        content: content.into(),
        style: TextStyle {
            color: ColorToken::Muted,
            size: TextSize::Sm,
            ..TextStyle::default()
        },
    }
}

/// 错误 / 失败提示（`danger`）。
pub fn error_text(content: impl Into<String>) -> ViewNode {
    ViewNode::Text {
        content: content.into(),
        style: TextStyle {
            color: ColorToken::Danger,
            size: TextSize::Sm,
            ..TextStyle::default()
        },
    }
}

/// 页面标题。
pub fn heading(content: impl Into<String>) -> ViewNode {
    ViewNode::Text {
        content: content.into(),
        style: TextStyle {
            size: TextSize::Title,
            weight: TextWeight::Semibold,
            ..TextStyle::default()
        },
    }
}

/// 章节标题（`lg` + 中等字重）。
pub fn section(content: impl Into<String>) -> ViewNode {
    ViewNode::Text {
        content: content.into(),
        style: TextStyle {
            size: TextSize::Lg,
            weight: TextWeight::Medium,
            ..TextStyle::default()
        },
    }
}

/// 纵向堆叠（12pt 间距）。
pub fn vstack(children: Vec<ViewNode>) -> ViewNode {
    ViewNode::VStack {
        gap: Spacing::Md,
        align: StackAlign::Stretch,
        children,
    }
}

/// 紧凑纵向堆叠（8pt 间距）。
pub fn vstack_tight(children: Vec<ViewNode>) -> ViewNode {
    ViewNode::VStack {
        gap: Spacing::Sm,
        align: StackAlign::Stretch,
        children,
    }
}

/// 横向堆叠（8pt 间距，居中）。
pub fn hstack(children: Vec<ViewNode>) -> ViewNode {
    ViewNode::HStack {
        gap: Spacing::Sm,
        align: StackAlign::Center,
        children,
    }
}

/// 可滚动容器。
pub fn scroll(child: ViewNode) -> ViewNode {
    ViewNode::Scroll {
        child: Box::new(child),
    }
}

/// 带标题的卡片。
pub fn card(title: impl Into<String>, child: ViewNode) -> ViewNode {
    ViewNode::Card {
        title: Some(title.into()),
        child: Box::new(child),
    }
}

/// 无标题卡片。
pub fn panel(child: ViewNode) -> ViewNode {
    ViewNode::Card {
        title: None,
        child: Box::new(child),
    }
}

/// 分割线。
pub fn divider() -> ViewNode {
    ViewNode::Divider
}

/// 次要按钮。
pub fn button(id: impl Into<String>, label: impl Into<String>) -> ViewNode {
    ViewNode::button(id, label)
}

/// 主按钮。
pub fn primary_button(id: impl Into<String>, label: impl Into<String>) -> ViewNode {
    ViewNode::Button {
        id: id.into(),
        label: label.into(),
        style: ButtonStyle::Primary,
        disabled: false,
    }
}

/// 幽灵按钮（弱化视觉权重）。
pub fn ghost_button(id: impl Into<String>, label: impl Into<String>) -> ViewNode {
    ViewNode::Button {
        id: id.into(),
        label: label.into(),
        style: ButtonStyle::Ghost,
        disabled: false,
    }
}

/// 单行输入框。
pub fn input(
    id: impl Into<String>,
    value: impl Into<String>,
    label: Option<&str>,
    placeholder: Option<&str>,
) -> ViewNode {
    ViewNode::Input {
        id: id.into(),
        value: value.into(),
        label: label.map(str::to_string),
        placeholder: placeholder.map(str::to_string),
        secret: false,
    }
}

/// 页面布局：可选左侧插件侧边栏 + 主内容区。
///
/// 传 `Some(sidebar)` 时宿主把 Icon Rail 右侧的中间侧栏整块交给插件渲染；
/// 传 `None` 时宿主自动隐藏中间侧栏，让主内容区铺满 Icon Rail 右侧。
pub fn page(sidebar: Option<ViewNode>, content: ViewNode) -> ViewNode {
    ViewNode::Page {
        sidebar: sidebar.map(Box::new),
        content: Box::new(content),
    }
}

/// 树（可携带选中节点 id）。
pub fn tree(id: impl Into<String>, nodes: Vec<TreeNode>, selected: Option<String>) -> ViewNode {
    ViewNode::Tree {
        id: id.into(),
        nodes,
        selected,
    }
}

/// 树节点。
///
/// `expanded` 只对含子节点的目录生效；叶子节点（`children` 为空）被点击时
/// 宿主会回传 [`melody_plugin_api::UiEvent::TreeNodeSelected`]。
pub fn tree_node(
    id: impl Into<String>,
    label: impl Into<String>,
    icon: Option<&str>,
    expanded: bool,
    children: Vec<TreeNode>,
) -> TreeNode {
    TreeNode {
        id: id.into(),
        label: label.into(),
        icon: icon.map(str::to_string),
        expanded,
        children,
    }
}

/// 列表。
pub fn list(id: impl Into<String>, items: Vec<ListItem>) -> ViewNode {
    ViewNode::List {
        id: id.into(),
        items,
        selected: None,
    }
}

/// 列表项。
pub fn item(
    id: impl Into<String>,
    title: impl Into<String>,
    subtitle: Option<&str>,
    icon: Option<&str>,
) -> ListItem {
    ListItem {
        id: id.into(),
        title: title.into(),
        subtitle: subtitle.map(str::to_string),
        icon: icon.map(str::to_string),
    }
}

/// 角标。
pub fn badge(label: impl Into<String>, tone: ColorToken) -> ViewNode {
    ViewNode::Badge {
        label: label.into(),
        tone,
    }
}

/// 原生 Markdown 预览（宿主 `markdown-preview` 高阶槽）。
pub fn markdown_preview(id: impl Into<String>, markdown: impl Into<String>) -> ViewNode {
    ViewNode::Widget {
        kind: "markdown-preview".to_string(),
        id: id.into(),
        props: serde_json::json!({ "markdown": markdown.into(), "wrap": true }),
    }
}

/// 原生代码块（宿主 `code-block` 高阶槽）。
pub fn code_block(
    id: impl Into<String>,
    code: impl Into<String>,
    language: impl Into<String>,
) -> ViewNode {
    ViewNode::Widget {
        kind: "code-block".to_string(),
        id: id.into(),
        props: serde_json::json!({ "code": code.into(), "language": language.into() }),
    }
}

/// GPU 矢量画布。
pub fn canvas(id: impl Into<String>, width: f32, height: f32, commands: Vec<DrawCmd>) -> ViewNode {
    ViewNode::Canvas {
        id: id.into(),
        width,
        height,
        commands,
    }
}

/// 空状态。
pub fn empty(title: impl Into<String>, description: Option<&str>) -> ViewNode {
    ViewNode::Empty {
        title: title.into(),
        description: description.map(str::to_string),
    }
}

/// 进度条。
pub fn progress(value: f32, label: Option<&str>) -> ViewNode {
    ViewNode::Progress {
        value,
        label: label.map(str::to_string),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers_produce_a_valid_view_tree() -> Result<(), melody_plugin_api::ViewError> {
        let view = vstack(vec![
            heading("本地文档库"),
            hstack(vec![
                input("q", "", Some("搜索"), Some("文件名或内容")),
                primary_button("go", "搜索"),
            ]),
            card(
                "文档",
                list("docs", vec![item("a.md", "a.md", None, Some("file"))]),
            ),
            markdown_preview("preview", "# hello"),
            canvas(
                "graph",
                320.0,
                160.0,
                vec![DrawCmd::Rect {
                    x: 8.0,
                    y: 8.0,
                    width: 80.0,
                    height: 32.0,
                    fill: Some(ColorToken::Surface),
                    stroke: Some(ColorToken::Border),
                    corner_radius: 6.0,
                    hit_id: Some("a.md".to_string()),
                }],
            ),
            empty("还没有文档", Some("新建一篇开始吧")),
            divider(),
            badge("4 篇", ColorToken::Primary),
            error_text("失败"),
            muted("提示"),
            section("分组"),
            vstack_tight(vec![progress(0.5, Some("一半"))]),
            scroll(panel(text("滚动内容"))),
            ghost_button("more", "更多"),
            code_block("code", "fn main() {}", "rust"),
        ]);
        view.validate()?;
        assert!(leftmost_ids(&view).contains(&"q".to_string()));

        let page = page(
            Some(vstack(vec![tree(
                "tree",
                vec![tree_node(
                    "d",
                    "目录",
                    Some("folder"),
                    true,
                    vec![tree_node("f", "a.md", Some("file-text"), false, vec![])],
                )],
                Some("f".to_string()),
            )])),
            text("正文"),
        );
        page.validate()?;
        assert_eq!(page.kind(), "page");
        Ok(())
    }

    fn leftmost_ids(view: &ViewNode) -> Vec<String> {
        let mut ids = Vec::new();
        collect_ids(view, &mut ids);
        ids
    }

    fn collect_ids(view: &ViewNode, ids: &mut Vec<String>) {
        match view {
            ViewNode::VStack { children, .. } | ViewNode::HStack { children, .. } => {
                for child in children {
                    collect_ids(child, ids);
                }
            }
            ViewNode::Split { first, second, .. } => {
                collect_ids(first, ids);
                collect_ids(second, ids);
            }
            ViewNode::Scroll { child } | ViewNode::Card { child, .. } => collect_ids(child, ids),
            ViewNode::Page { sidebar, content } => {
                if let Some(sidebar) = sidebar {
                    collect_ids(sidebar, ids);
                }
                collect_ids(content, ids);
            }
            ViewNode::Button { id, .. }
            | ViewNode::Input { id, .. }
            | ViewNode::Textarea { id, .. }
            | ViewNode::Switch { id, .. }
            | ViewNode::Tabs { id, .. }
            | ViewNode::List { id, .. }
            | ViewNode::Tree { id, .. }
            | ViewNode::Widget { id, .. }
            | ViewNode::Canvas { id, .. } => ids.push(id.clone()),
            _ => {}
        }
    }
}
