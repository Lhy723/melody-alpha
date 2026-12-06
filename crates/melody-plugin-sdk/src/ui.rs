//! 声明式 UI 的便捷构造器：插件只描述结构与语义，颜色一律走 `ColorToken`。
//!
//! 这些函数是纯语法糖，产物就是 `melody_plugin_api::ViewNode`；需要更细的控制
//! （自定义 `TextStyle`、树形结构、裸 `DrawCmd`）时直接构造 `ViewNode` 即可。

use melody_plugin_api::{
    AccordionItem, BreadcrumbItem, ButtonStyle, ColorToken, ContextMenuItem, ControlSize, DrawCmd,
    ImageFit, ListItem, RadiusToken, ShortcutSpec, Spacing, SplitDirection, StackAlign,
    StackJustify, TabSpec, TextSize, TextStyle, TextWeight, TransitionKind, TreeAction, TreeNode,
    ViewNode, ViewSelectOption,
};

/// 正文文本。
pub fn text(content: impl Into<String>) -> ViewNode {
    ViewNode::text(content)
}

/// 次要说明文本（`muted` + `sm`）。
pub fn muted(content: impl Into<String>) -> ViewNode {
    ViewNode::Text {
        id: None,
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
        id: None,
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
        id: None,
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
        id: None,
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
        justify: StackJustify::Start,
        fill: false,
        children,
    }
}

/// 紧凑纵向堆叠（8pt 间距）。
pub fn vstack_tight(children: Vec<ViewNode>) -> ViewNode {
    ViewNode::VStack {
        gap: Spacing::Sm,
        align: StackAlign::Stretch,
        justify: StackJustify::Start,
        fill: false,
        children,
    }
}

/// 横向堆叠（8pt 间距，居中）。
pub fn hstack(children: Vec<ViewNode>) -> ViewNode {
    ViewNode::HStack {
        gap: Spacing::Sm,
        align: StackAlign::Center,
        justify: StackJustify::Start,
        wrap: false,
        fill: false,
        children,
    }
}

/// 可滚动容器。
pub fn scroll(child: ViewNode) -> ViewNode {
    ViewNode::Scroll {
        fill: false,
        child: Box::new(child),
    }
}

/// 固定分栏（不可拖拽，`ratio` 在 0.05..=0.95）。
pub fn split(direction: SplitDirection, ratio: f32, first: ViewNode, second: ViewNode) -> ViewNode {
    ViewNode::Split {
        id: None,
        direction,
        resizable: false,
        first: Box::new(first),
        second: Box::new(second),
        ratio,
        fill: false,
    }
}

/// 可拖拽分栏：拖拽结束回传 `UiEvent::SplitResized`。
///
/// `id` 是拖拽事件的来源节点 id（必须全局唯一）。
pub fn split_resizable(
    id: impl Into<String>,
    direction: SplitDirection,
    ratio: f32,
    first: ViewNode,
    second: ViewNode,
) -> ViewNode {
    ViewNode::Split {
        id: Some(id.into()),
        direction,
        resizable: true,
        first: Box::new(first),
        second: Box::new(second),
        ratio,
        fill: false,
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

/// 撑满视口的页面（固定顶栏 + 插件内部滚动 + 贴底状态条）。
///
/// `padding` 是主内容区外边距（0 表示贴边）；`sidebar_width` 建议 180..=480。
pub fn page_fill(
    sidebar: Option<ViewNode>,
    content: ViewNode,
    padding: f32,
    sidebar_width: Option<f32>,
) -> ViewNode {
    ViewNode::Page {
        shortcuts: Vec::new(),
        sidebar: sidebar.map(Box::new),
        drop_target: None,
        fill_viewport: true,
        padding: Some(padding),
        sidebar_width,
        content: Box::new(content),
    }
}

/// 给可填充节点打上 `fill = true`（VStack / HStack / Box / Scroll / Split / VirtualList）。
pub fn fill(mut node: ViewNode) -> ViewNode {
    match &mut node {
        ViewNode::VStack { fill, .. }
        | ViewNode::HStack { fill, .. }
        | ViewNode::Box { fill, .. }
        | ViewNode::Scroll { fill, .. }
        | ViewNode::Split { fill, .. }
        | ViewNode::VirtualList { fill, .. } => *fill = true,
        _ => {}
    }
    node
}

/// 撑满剩余高度的纵向堆叠。
pub fn vstack_fill(children: Vec<ViewNode>) -> ViewNode {
    fill(vstack(children))
}

/// 撑满剩余宽高的横向堆叠。
pub fn hstack_fill(children: Vec<ViewNode>) -> ViewNode {
    fill(hstack(children))
}

/// 撑满剩余高度的滚动容器（插件自己管滚动）。
pub fn scroll_fill(child: ViewNode) -> ViewNode {
    fill(scroll(child))
}

/// 撑满剩余空间的分栏。
pub fn split_fill(
    direction: SplitDirection,
    ratio: f32,
    first: ViewNode,
    second: ViewNode,
) -> ViewNode {
    fill(split(direction, ratio, first, second))
}

/// 紧凑工具条下拉：单行内联前缀 + 固定宽度，可直接放进 `hstack`。
pub fn select_compact(
    id: impl Into<String>,
    prefix: Option<&str>,
    placeholder: Option<&str>,
    options: Vec<ViewSelectOption>,
    selected: Option<&str>,
) -> ViewNode {
    ViewNode::Select {
        id: id.into(),
        label: None,
        placeholder: placeholder.map(str::to_string),
        options,
        selected: selected.map(str::to_string),
        disabled: false,
        compact: true,
        prefix: prefix.map(str::to_string),
    }
}

/// 主按钮。
pub fn primary_button(id: impl Into<String>, label: impl Into<String>) -> ViewNode {
    ViewNode::Button {
        id: id.into(),
        label: label.into(),
        style: ButtonStyle::Primary,
        disabled: false,
        icon: None,
        tooltip: None,
        loading: false,
        size: ControlSize::Md,
    }
}

/// 幽灵按钮（弱化视觉权重）。
pub fn ghost_button(id: impl Into<String>, label: impl Into<String>) -> ViewNode {
    ViewNode::Button {
        id: id.into(),
        label: label.into(),
        style: ButtonStyle::Ghost,
        disabled: false,
        icon: None,
        tooltip: None,
        loading: false,
        size: ControlSize::Md,
    }
}

/// 纯图标按钮（幽灵风格；`tooltip` 建议由宿主补足）。
pub fn icon_button(id: impl Into<String>, icon: impl Into<String>) -> ViewNode {
    ViewNode::Button {
        id: id.into(),
        label: String::new(),
        style: ButtonStyle::Ghost,
        disabled: false,
        icon: Some(icon.into()),
        tooltip: None,
        loading: false,
        size: ControlSize::Md,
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

/// 提及输入框（聊天 / 评论输入框）。
///
/// 宿主负责输入法、光标与候选弹层；事件为 `UiEvent::MentionQuery` /
/// `MentionSelected` / `ComposerSubmitted` / `ComposerCancelled`。
///
/// `attachments` 是附件标识（如 `file:a.md`），`suggestions` 是当前候选；
/// `submit_on_enter` 为 `false` 时回车换行而不是提交。
pub fn mention_input(
    id: impl Into<String>,
    value: impl Into<String>,
    placeholder: Option<&str>,
    attachments: Vec<String>,
    suggestions: Vec<ViewSelectOption>,
    submit_on_enter: bool,
    busy: bool,
) -> ViewNode {
    mention_input_with_fused(
        id,
        value,
        placeholder,
        attachments,
        suggestions,
        submit_on_enter,
        busy,
        false,
    )
}

/// 一体化 Composer 的提及输入框：不画外层背景与边框，由调用方用 `Box`
/// 把输入框和底部工具条包成同一张卡片（见 `ViewNode::MentionInput.fused`）。
#[allow(clippy::too_many_arguments)]
pub fn mention_input_fused(
    id: impl Into<String>,
    value: impl Into<String>,
    placeholder: Option<&str>,
    attachments: Vec<String>,
    suggestions: Vec<ViewSelectOption>,
    submit_on_enter: bool,
    busy: bool,
) -> ViewNode {
    mention_input_with_fused(
        id,
        value,
        placeholder,
        attachments,
        suggestions,
        submit_on_enter,
        busy,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn mention_input_with_fused(
    id: impl Into<String>,
    value: impl Into<String>,
    placeholder: Option<&str>,
    attachments: Vec<String>,
    suggestions: Vec<ViewSelectOption>,
    submit_on_enter: bool,
    busy: bool,
    fused: bool,
) -> ViewNode {
    ViewNode::MentionInput {
        id: id.into(),
        value: value.into(),
        placeholder: placeholder.map(str::to_string),
        attachments,
        suggestions,
        submit_on_enter,
        busy,
        fused,
        accept_drops: true,
    }
}

/// 页面布局：可选左侧插件侧边栏 + 主内容区。
///
/// 传 `Some(sidebar)` 时宿主把 Icon Rail 右侧的中间侧栏整块交给插件渲染；
/// 传 `None` 时宿主自动隐藏中间侧栏，让主内容区铺满 Icon Rail 右侧。
pub fn page(sidebar: Option<ViewNode>, content: ViewNode) -> ViewNode {
    ViewNode::Page {
        shortcuts: Vec::new(),
        sidebar: sidebar.map(Box::new),
        drop_target: None,
        fill_viewport: false,
        padding: None,
        sidebar_width: None,
        content: Box::new(content),
    }
}

/// 页面布局 + 页面级快捷键。
pub fn page_with_shortcuts(
    sidebar: Option<ViewNode>,
    shortcuts: Vec<ShortcutSpec>,
    content: ViewNode,
) -> ViewNode {
    ViewNode::Page {
        shortcuts,
        sidebar: sidebar.map(Box::new),
        drop_target: None,
        fill_viewport: false,
        padding: None,
        sidebar_width: None,
        content: Box::new(content),
    }
}

/// 带右键菜单的容器。
pub fn context_menu_box(
    id: impl Into<String>,
    menu: Vec<ContextMenuItem>,
    padding: Spacing,
    radius: RadiusToken,
    child: ViewNode,
) -> ViewNode {
    ViewNode::Box {
        context_menu: menu,
        id: Some(id.into()),
        padding,
        radius,
        background: None,
        border: None,
        max_width: None,
        width: None,
        max_height: None,
        fill: false,
        clickable: false,
        accept_drops: false,
        child: Box::new(child),
    }
}

/// 可编辑代码视图（带行号 / 高亮，文本上限 256 KiB 字符）。
pub fn code_editor(
    id: impl Into<String>,
    value: impl Into<String>,
    language: Option<&str>,
    read_only: bool,
) -> ViewNode {
    ViewNode::CodeEditor {
        id: id.into(),
        value: value.into(),
        language: language.map(str::to_string),
        read_only,
        rows: 12,
        line_numbers: true,
    }
}

/// 图片（`src` 只接受 `plugin:` / `file:` 前缀）。
pub fn image(src: impl Into<String>, alt: Option<&str>) -> ViewNode {
    ViewNode::Image {
        id: None,
        src: src.into(),
        alt: alt.map(str::to_string),
        width: None,
        height: None,
        fit: ImageFit::Contain,
        radius: RadiusToken::default(),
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
        badge: None,
        actions: Vec::new(),
        context_menu: Vec::new(),
        expanded,
        children,
    }
}

/// 树节点行尾操作按钮。
pub fn tree_action(id: impl Into<String>, icon: impl Into<String>) -> TreeAction {
    TreeAction::new(id, icon)
}

/// 给树节点加行内徽标（可继续链式调用其他构造糖）。
pub fn tree_node_with_badge(mut node: TreeNode, badge: impl Into<String>) -> TreeNode {
    node.badge = Some(badge.into());
    node
}

/// 给树节点挂行尾操作按钮（最多 4 个，由协议层校验）。
pub fn tree_node_with_actions(mut node: TreeNode, actions: Vec<TreeAction>) -> TreeNode {
    node.actions = actions;
    node
}

/// 给树节点挂节点级右键菜单。
pub fn tree_node_with_context_menu(mut node: TreeNode, items: Vec<ContextMenuItem>) -> TreeNode {
    node.context_menu = items;
    node
}

/// 列表。
pub fn list(id: impl Into<String>, items: Vec<ListItem>) -> ViewNode {
    ViewNode::List {
        id: id.into(),
        items,
        selected: None,
    }
}

/// 虚拟列表：宿主只挂载可视窗口内的子节点，适合聊天记录 / 日志等长列表。
///
/// `stick_to_bottom` 为真时，追加内容后宿主自动滚到底部。
pub fn virtual_list(
    id: impl Into<String>,
    stick_to_bottom: bool,
    children: Vec<ViewNode>,
) -> ViewNode {
    ViewNode::VirtualList {
        id: id.into(),
        stick_to_bottom,
        max_height: None,
        fill: false,
        children,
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

/// 弹性占位：在 `HStack` / `VStack` 里吃掉剩余空间。
pub fn spacer() -> ViewNode {
    ViewNode::Spacer
}

/// 等宽多列网格（`columns` 必须在 1..=6）。
pub fn grid(columns: u8, gap: Spacing, children: Vec<ViewNode>) -> ViewNode {
    ViewNode::Grid {
        columns,
        gap,
        children,
    }
}

/// 通用容器：内边距 + 圆角。
///
/// 需要背景色 / 描边 / 最大宽度时直接构造 [`ViewNode::Box`]。
pub fn container(padding: Spacing, radius: RadiusToken, child: ViewNode) -> ViewNode {
    ViewNode::Box {
        context_menu: Vec::new(),
        id: None,
        padding,
        radius,
        background: None,
        border: None,
        max_width: None,
        width: None,
        max_height: None,
        fill: false,
        clickable: false,
        accept_drops: false,
        child: Box::new(child),
    }
}

/// 整卡可点击的容器（点击回传 `UiEvent::BoxClick`）。
pub fn clickable_box(
    id: impl Into<String>,
    padding: Spacing,
    radius: RadiusToken,
    child: ViewNode,
) -> ViewNode {
    ViewNode::Box {
        context_menu: Vec::new(),
        id: Some(id.into()),
        padding,
        radius,
        background: None,
        border: None,
        max_width: None,
        width: None,
        max_height: None,
        fill: false,
        clickable: true,
        accept_drops: false,
        child: Box::new(child),
    }
}

/// 接收文件拖放的容器（拖入回传 `UiEvent::FilesDropped`）。
///
/// `id` 同时是拖放事件的 `target_id`，因此必须全局唯一。
pub fn drop_box(
    id: impl Into<String>,
    padding: Spacing,
    radius: RadiusToken,
    child: ViewNode,
) -> ViewNode {
    ViewNode::Box {
        context_menu: Vec::new(),
        id: Some(id.into()),
        padding,
        radius,
        background: None,
        border: None,
        max_width: None,
        width: None,
        max_height: None,
        fill: false,
        clickable: false,
        accept_drops: true,
        child: Box::new(child),
    }
}

/// 接收整页文件拖放的页面布局（拖入回传 `UiEvent::FilesDropped`）。
pub fn page_with_drops(
    drop_target: impl Into<String>,
    sidebar: Option<ViewNode>,
    content: ViewNode,
) -> ViewNode {
    ViewNode::Page {
        shortcuts: Vec::new(),
        sidebar: sidebar.map(Box::new),
        drop_target: Some(drop_target.into()),
        fill_viewport: false,
        padding: None,
        sidebar_width: None,
        content: Box::new(content),
    }
}

/// 复选框。
pub fn checkbox(id: impl Into<String>, label: impl Into<String>, checked: bool) -> ViewNode {
    ViewNode::Checkbox {
        id: id.into(),
        label: label.into(),
        checked,
        disabled: false,
    }
}

/// 下拉框的一个选项。
pub fn select_option(value: impl Into<String>, label: impl Into<String>) -> ViewSelectOption {
    ViewSelectOption {
        value: value.into(),
        label: label.into(),
    }
}

/// 下拉选择（`selected` 必须在 `options` 的 `value` 里）。
pub fn select(
    id: impl Into<String>,
    placeholder: Option<&str>,
    options: Vec<ViewSelectOption>,
    selected: Option<&str>,
) -> ViewNode {
    ViewNode::Select {
        id: id.into(),
        label: None,
        placeholder: placeholder.map(str::to_string),
        options,
        selected: selected.map(str::to_string),
        disabled: false,
        compact: false,
        prefix: None,
    }
}

/// 滑块（`min < max`、`step > 0`，`value` 在 `[min, max]` 内）。
pub fn slider(
    id: impl Into<String>,
    label: impl Into<String>,
    value: f32,
    min: f32,
    max: f32,
    step: f32,
) -> ViewNode {
    ViewNode::Slider {
        id: id.into(),
        label: label.into(),
        value,
        min,
        max,
        step,
    }
}

/// 面包屑的一级。
pub fn breadcrumb_item(id: impl Into<String>, label: impl Into<String>) -> BreadcrumbItem {
    BreadcrumbItem {
        id: id.into(),
        label: label.into(),
    }
}

/// 面包屑导航。
pub fn breadcrumb(id: impl Into<String>, items: Vec<BreadcrumbItem>) -> ViewNode {
    ViewNode::Breadcrumb {
        id: id.into(),
        items,
    }
}

/// 提示条。
pub fn alert(title: impl Into<String>, description: Option<&str>, tone: ColorToken) -> ViewNode {
    ViewNode::Alert {
        title: title.into(),
        description: description.map(str::to_string),
        tone,
    }
}

/// 头像（宿主用姓名首字母渲染）。
pub fn avatar(name: impl Into<String>, size: f32) -> ViewNode {
    ViewNode::Avatar {
        name: name.into(),
        size,
    }
}

/// 骨架屏占位。
pub fn skeleton(width: Option<f32>, height: f32, radius: RadiusToken) -> ViewNode {
    ViewNode::Skeleton {
        width,
        height,
        radius,
    }
}

/// 表格（每行列数必须与表头一致，最多 12 列 / 200 行）。
pub fn table(headers: Vec<impl Into<String>>, rows: Vec<Vec<impl Into<String>>>) -> ViewNode {
    ViewNode::Table {
        headers: headers.into_iter().map(Into::into).collect(),
        rows: rows
            .into_iter()
            .map(|row| row.into_iter().map(Into::into).collect())
            .collect(),
    }
}

/// 折叠面板的一个条目。
pub fn accordion_item(
    id: impl Into<String>,
    title: impl Into<String>,
    expanded: bool,
    content: ViewNode,
) -> AccordionItem {
    AccordionItem {
        id: id.into(),
        title: title.into(),
        expanded,
        content: Box::new(content),
    }
}

/// 折叠面板。
pub fn accordion(id: impl Into<String>, items: Vec<AccordionItem>) -> ViewNode {
    ViewNode::Accordion {
        id: id.into(),
        items,
    }
}

/// 分页器（页码从 1 开始）。
pub fn pagination(id: impl Into<String>, page: u32, page_count: u32) -> ViewNode {
    ViewNode::Pagination {
        id: id.into(),
        page,
        page_count,
    }
}

/// 模态框。
pub fn modal(
    id: impl Into<String>,
    open: bool,
    title: impl Into<String>,
    child: ViewNode,
) -> ViewNode {
    ViewNode::Modal {
        id: id.into(),
        open,
        title: title.into(),
        child: Box::new(child),
    }
}

/// 标签页的一个标签。
pub fn tab(id: impl Into<String>, label: impl Into<String>, badge: Option<&str>) -> TabSpec {
    TabSpec {
        id: id.into(),
        label: label.into(),
        badge: badge.map(str::to_string),
        closable: false,
        dirty: false,
    }
}

/// 可关闭 / 带脏标记的标签页。
pub fn closable_tab(
    id: impl Into<String>,
    label: impl Into<String>,
    badge: Option<&str>,
    closable: bool,
    dirty: bool,
) -> TabSpec {
    TabSpec {
        id: id.into(),
        label: label.into(),
        badge: badge.map(str::to_string),
        closable,
        dirty,
    }
}

/// 标签页（`selected` 必须是已有标签 id）。
pub fn tabs(id: impl Into<String>, tabs: Vec<TabSpec>, selected: Option<&str>) -> ViewNode {
    ViewNode::Tabs {
        id: id.into(),
        tabs,
        selected: selected.map(str::to_string),
    }
}

/// 声明式过渡：`key` 变化时宿主按 `kind` 播放对应方向的动画。
pub fn transition(key: impl Into<String>, kind: TransitionKind, child: ViewNode) -> ViewNode {
    ViewNode::Transition {
        key: key.into(),
        kind,
        child: Box::new(child),
    }
}

/// 双向显隐容器：`visible` 翻转时宿主渐入/渐出，退场播完自动卸载。
pub fn presence(id: impl Into<String>, visible: bool, child: ViewNode) -> ViewNode {
    ViewNode::Presence {
        id: id.into(),
        visible,
        child: Box::new(child),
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
            ViewNode::Grid { children, .. } => {
                for child in children {
                    collect_ids(child, ids);
                }
            }
            ViewNode::VirtualList { id, children, .. } => {
                ids.push(id.clone());
                for child in children {
                    collect_ids(child, ids);
                }
            }
            ViewNode::Split {
                id, first, second, ..
            } => {
                if let Some(id) = id {
                    ids.push(id.clone());
                }
                collect_ids(first, ids);
                collect_ids(second, ids);
            }
            ViewNode::Scroll { child, .. } | ViewNode::Card { child, .. } => {
                collect_ids(child, ids)
            }
            ViewNode::Box { id, child, .. } => {
                if let Some(id) = id {
                    ids.push(id.clone());
                }
                collect_ids(child, ids);
            }
            ViewNode::Transition { child, .. } => collect_ids(child, ids),
            ViewNode::Presence { id, child, .. } | ViewNode::Modal { id, child, .. } => {
                ids.push(id.clone());
                collect_ids(child, ids);
            }
            ViewNode::Accordion { id, items } => {
                ids.push(id.clone());
                for item in items {
                    collect_ids(&item.content, ids);
                }
            }
            ViewNode::Page {
                sidebar, content, ..
            } => {
                if let Some(sidebar) = sidebar {
                    collect_ids(sidebar, ids);
                }
                collect_ids(content, ids);
            }
            ViewNode::Button { id, .. }
            | ViewNode::Input { id, .. }
            | ViewNode::Textarea { id, .. }
            | ViewNode::MentionInput { id, .. }
            | ViewNode::Switch { id, .. }
            | ViewNode::Checkbox { id, .. }
            | ViewNode::Select { id, .. }
            | ViewNode::Slider { id, .. }
            | ViewNode::Breadcrumb { id, .. }
            | ViewNode::Tabs { id, .. }
            | ViewNode::List { id, .. }
            | ViewNode::Tree { id, .. }
            | ViewNode::Pagination { id, .. }
            | ViewNode::Widget { id, .. }
            | ViewNode::Canvas { id, .. } => ids.push(id.clone()),
            _ => {}
        }
    }

    #[test]
    fn v2_helpers_produce_a_valid_view_tree() -> Result<(), melody_plugin_api::ViewError> {
        let view = vstack(vec![
            hstack(vec![
                heading("插件详情"),
                spacer(),
                icon_button("refresh", "refresh-cw"),
            ]),
            breadcrumb(
                "crumbs",
                vec![
                    breadcrumb_item("market", "插件市场"),
                    breadcrumb_item("current", "笔记"),
                ],
            ),
            grid(
                3,
                Spacing::Sm,
                vec![
                    container(Spacing::Lg, RadiusToken::Lg, text("卡片")),
                    clickable_box("tile", Spacing::Sm, RadiusToken::Full, text("底托")),
                    skeleton(Some(120.0), 12.0, RadiusToken::Sm),
                ],
            ),
            alert("提示", Some("保存成功"), ColorToken::Success),
            hstack(vec![
                avatar("星音", 32.0),
                checkbox("opt", "启用", true),
                select(
                    "mode",
                    Some("请选择"),
                    vec![select_option("a", "A"), select_option("b", "B")],
                    Some("a"),
                ),
            ]),
            slider("level", "级别", 4.0, 0.0, 10.0, 0.5),
            table(vec!["名称", "数量"], vec![vec!["a", "1"], vec!["b", "2"]]),
            accordion(
                "faq",
                vec![accordion_item("q1", "问题", true, text("答案"))],
            ),
            tabs(
                "tabs",
                vec![tab("all", "全部", None), tab("new", "新建", Some("3"))],
                Some("all"),
            ),
            pagination("pages", 2, 5),
            modal("confirm", true, "确认", text("正文")),
            transition("detail-a", TransitionKind::Forward, text("详情")),
            presence("toast", true, text("已保存")),
        ]);
        view.validate()?;
        assert_eq!(view.kind(), "v_stack");

        let ids = leftmost_ids(&view);
        for expected in [
            "refresh", "crumbs", "tile", "opt", "mode", "level", "faq", "tabs", "pages", "confirm",
            "toast",
        ] {
            assert!(ids.contains(&expected.to_string()), "缺少 id：{expected}");
        }
        Ok(())
    }

    #[test]
    fn v2_helpers_fill_fields_as_documented() {
        assert_eq!(spacer().kind(), "spacer");

        match grid(2, Spacing::Sm, vec![text("a")]) {
            ViewNode::Grid {
                columns,
                gap,
                children,
            } => {
                assert_eq!(columns, 2);
                assert_eq!(gap, Spacing::Sm);
                assert_eq!(children.len(), 1);
            }
            other => panic!("期望 grid，得到 {}", other.kind()),
        }

        match clickable_box("tile", Spacing::Sm, RadiusToken::Full, text("底托")) {
            ViewNode::Box {
                id,
                padding,
                radius,
                background,
                border,
                max_width,
                clickable,
                ..
            } => {
                assert_eq!(id.as_deref(), Some("tile"));
                assert_eq!(padding, Spacing::Sm);
                assert_eq!(radius, RadiusToken::Full);
                assert!(clickable);
                assert!(background.is_none());
                assert!(border.is_none());
                assert!(max_width.is_none());
            }
            other => panic!("期望 box，得到 {}", other.kind()),
        }

        match container(Spacing::Lg, RadiusToken::Lg, text("内容")) {
            ViewNode::Box {
                id,
                clickable,
                padding,
                radius,
                ..
            } => {
                assert!(id.is_none());
                assert!(!clickable);
                assert_eq!(padding, Spacing::Lg);
                assert_eq!(radius, RadiusToken::Lg);
            }
            other => panic!("期望 box，得到 {}", other.kind()),
        }

        match icon_button("refresh", "refresh-cw") {
            ViewNode::Button {
                label,
                icon,
                style,
                size,
                ..
            } => {
                assert!(label.is_empty());
                assert_eq!(icon.as_deref(), Some("refresh-cw"));
                assert_eq!(style, ButtonStyle::Ghost);
                assert_eq!(size, ControlSize::Md);
            }
            other => panic!("期望 button，得到 {}", other.kind()),
        }

        match checkbox("opt", "启用", true) {
            ViewNode::Checkbox {
                checked,
                label,
                disabled,
                ..
            } => {
                assert!(checked);
                assert_eq!(label, "启用");
                assert!(!disabled);
            }
            other => panic!("期望 checkbox，得到 {}", other.kind()),
        }

        assert_eq!(
            select_option("a", "A"),
            ViewSelectOption {
                value: "a".to_string(),
                label: "A".to_string(),
            }
        );
        match select("mode", None, vec![select_option("a", "A")], Some("a")) {
            ViewNode::Select {
                selected,
                options,
                placeholder,
                ..
            } => {
                assert_eq!(selected.as_deref(), Some("a"));
                assert_eq!(options.len(), 1);
                assert!(placeholder.is_none());
            }
            other => panic!("期望 select，得到 {}", other.kind()),
        }

        match slider("level", "级别", 4.0, 0.0, 10.0, 0.5) {
            ViewNode::Slider {
                value,
                min,
                max,
                step,
                label,
                ..
            } => {
                assert_eq!(value, 4.0);
                assert_eq!(min, 0.0);
                assert_eq!(max, 10.0);
                assert_eq!(step, 0.5);
                assert_eq!(label, "级别");
            }
            other => panic!("期望 slider，得到 {}", other.kind()),
        }

        assert_eq!(
            breadcrumb_item("home", "首页"),
            BreadcrumbItem {
                id: "home".to_string(),
                label: "首页".to_string(),
            }
        );

        match alert("提示", None, ColorToken::Warning) {
            ViewNode::Alert {
                tone, description, ..
            } => {
                assert_eq!(tone, ColorToken::Warning);
                assert!(description.is_none());
            }
            other => panic!("期望 alert，得到 {}", other.kind()),
        }

        match avatar("星音", 40.0) {
            ViewNode::Avatar { name, size } => {
                assert_eq!(name, "星音");
                assert_eq!(size, 40.0);
            }
            other => panic!("期望 avatar，得到 {}", other.kind()),
        }

        match skeleton(Some(64.0), 8.0, RadiusToken::Full) {
            ViewNode::Skeleton {
                width,
                height,
                radius,
            } => {
                assert_eq!(width, Some(64.0));
                assert_eq!(height, 8.0);
                assert_eq!(radius, RadiusToken::Full);
            }
            other => panic!("期望 skeleton，得到 {}", other.kind()),
        }

        match table(vec!["A", "B"], vec![vec!["1", "2"]]) {
            ViewNode::Table { headers, rows } => {
                assert_eq!(headers, ["A".to_string(), "B".to_string()]);
                assert_eq!(rows, vec![vec!["1".to_string(), "2".to_string()]]);
            }
            other => panic!("期望 table，得到 {}", other.kind()),
        }

        assert_eq!(
            accordion_item("q1", "问题", false, text("答案")),
            AccordionItem {
                id: "q1".to_string(),
                title: "问题".to_string(),
                expanded: false,
                content: Box::new(text("答案")),
            }
        );

        assert_eq!(
            tab("new", "新建", Some("3")),
            TabSpec {
                id: "new".to_string(),
                label: "新建".to_string(),
                badge: Some("3".to_string()),
                closable: false,
                dirty: false,
            }
        );

        assert_eq!(
            closable_tab("draft", "草稿", None, true, true),
            TabSpec {
                id: "draft".to_string(),
                label: "草稿".to_string(),
                badge: None,
                closable: true,
                dirty: true,
            }
        );

        match pagination("pages", 2, 5) {
            ViewNode::Pagination {
                page, page_count, ..
            } => {
                assert_eq!(page, 2);
                assert_eq!(page_count, 5);
            }
            other => panic!("期望 pagination，得到 {}", other.kind()),
        }

        match modal("confirm", false, "确认", text("正文")) {
            ViewNode::Modal {
                id, open, title, ..
            } => {
                assert_eq!(id, "confirm");
                assert!(!open);
                assert_eq!(title, "确认");
            }
            other => panic!("期望 modal，得到 {}", other.kind()),
        }

        match transition("detail-a", TransitionKind::Backward, text("详情")) {
            ViewNode::Transition { key, kind, .. } => {
                assert_eq!(key, "detail-a");
                assert_eq!(kind, TransitionKind::Backward);
            }
            other => panic!("期望 transition，得到 {}", other.kind()),
        }

        match presence("toast", false, text("提示")) {
            ViewNode::Presence { id, visible, .. } => {
                assert_eq!(id, "toast");
                assert!(!visible);
            }
            other => panic!("期望 presence，得到 {}", other.kind()),
        }
    }

    #[test]
    fn v3_helpers_produce_a_valid_view_tree() -> Result<(), melody_plugin_api::ViewError> {
        let view = vstack(vec![
            split_resizable(
                "main-split",
                SplitDirection::Horizontal,
                0.35,
                vstack(vec![tree(
                    "files",
                    vec![tree_node("a.md", "a.md", Some("file-text"), false, vec![])],
                    None,
                )]),
                virtual_list(
                    "chat",
                    true,
                    vec![
                        text("第一条"),
                        mention_input(
                            "composer",
                            String::new(),
                            Some("说点什么"),
                            vec!["file:a.md".to_string()],
                            vec![select_option("user:1", "星音")],
                            true,
                            false,
                        ),
                    ],
                ),
            ),
            split(SplitDirection::Vertical, 0.5, text("上"), text("下")),
            tabs(
                "docs",
                vec![
                    closable_tab("a.md", "a.md", None, true, false),
                    closable_tab("b.md", "b.md", Some("2"), true, true),
                ],
                Some("a.md"),
            ),
        ]);
        view.validate()?;

        let ids = leftmost_ids(&view);
        for expected in ["main-split", "files", "chat", "composer", "docs"] {
            assert!(ids.contains(&expected.to_string()), "缺少 id：{expected}");
        }
        Ok(())
    }

    #[test]
    fn v3_helpers_fill_fields_as_documented() {
        match split_resizable("split", SplitDirection::Vertical, 0.4, text("a"), text("b")) {
            ViewNode::Split {
                id,
                direction,
                resizable,
                ratio,
                ..
            } => {
                assert_eq!(id.as_deref(), Some("split"));
                assert_eq!(direction, SplitDirection::Vertical);
                assert!(resizable);
                assert_eq!(ratio, 0.4);
            }
            other => panic!("期望 split，得到 {}", other.kind()),
        }
        match split(SplitDirection::Horizontal, 0.5, text("a"), text("b")) {
            ViewNode::Split { id, resizable, .. } => {
                assert!(id.is_none());
                assert!(!resizable);
            }
            other => panic!("期望 split，得到 {}", other.kind()),
        }

        match virtual_list("chat", true, vec![text("x")]) {
            ViewNode::VirtualList {
                id,
                stick_to_bottom,
                children,
                ..
            } => {
                assert_eq!(id, "chat");
                assert!(stick_to_bottom);
                assert_eq!(children.len(), 1);
            }
            other => panic!("期望 virtual_list，得到 {}", other.kind()),
        }

        match mention_input(
            "composer",
            "hi",
            None,
            Vec::new(),
            vec![select_option("user:1", "星音")],
            false,
            true,
        ) {
            ViewNode::MentionInput {
                id,
                value,
                placeholder,
                attachments,
                suggestions,
                submit_on_enter,
                busy,
                fused: _,
                accept_drops,
            } => {
                assert!(accept_drops, "MentionInput 默认接收文件拖放");
                assert_eq!(id, "composer");
                assert_eq!(value, "hi");
                assert!(placeholder.is_none());
                assert!(attachments.is_empty());
                assert_eq!(suggestions.len(), 1);
                assert!(!submit_on_enter);
                assert!(busy);
            }
            other => panic!("期望 mention_input，得到 {}", other.kind()),
        }
    }
    #[test]
    fn ide_layout_sugar_sets_the_new_fields() {
        match page_fill(None, text("正文"), 12.0, Some(280.0)) {
            ViewNode::Page {
                fill_viewport,
                padding,
                sidebar_width,
                ..
            } => {
                assert!(fill_viewport);
                assert_eq!(padding, Some(12.0));
                assert_eq!(sidebar_width, Some(280.0));
            }
            other => panic!("期望 page，得到 {}", other.kind()),
        }

        for node in [
            vstack_fill(vec![text("a")]),
            hstack_fill(vec![text("a")]),
            scroll_fill(text("a")),
            split_fill(SplitDirection::Horizontal, 0.5, text("a"), text("b")),
        ] {
            let filled = match &node {
                ViewNode::VStack { fill, .. }
                | ViewNode::HStack { fill, .. }
                | ViewNode::Scroll { fill, .. }
                | ViewNode::Split { fill, .. } => *fill,
                other => panic!("不可填充节点：{}", other.kind()),
            };
            assert!(filled, "{} 必须带 fill", node.kind());
            node.validate()
                .unwrap_or_else(|error| panic!("填充节点必须合法：{error}"));
        }

        match select_compact(
            "sort",
            Some("排序"),
            None,
            vec![select_option("asc", "升序")],
            None,
        ) {
            ViewNode::Select {
                compact, prefix, ..
            } => {
                assert!(compact);
                assert_eq!(prefix.as_deref(), Some("排序"));
            }
            other => panic!("期望 select，得到 {}", other.kind()),
        }

        let icon_only = icon_button("refresh", "refresh-cw");
        icon_only
            .validate()
            .unwrap_or_else(|error| panic!("纯图标按钮必须合法：{error}"));

        let node = tree_node("dir", "目录", None, false, Vec::new());
        assert!(node.badge.is_none());
        assert!(node.actions.is_empty());
        assert!(node.context_menu.is_empty());

        match mention_input_fused(
            "composer",
            "",
            Some("输入消息"),
            Vec::new(),
            Vec::new(),
            true,
            false,
        ) {
            ViewNode::MentionInput { fused, .. } => assert!(fused),
            other => panic!("期望 mention_input，得到 {}", other.kind()),
        }

        let decorated = tree_node_with_context_menu(
            tree_node_with_actions(
                tree_node_with_badge(
                    tree_node("dir", "目录", Some("folder"), true, Vec::new()),
                    "3",
                ),
                vec![tree_action("pin", "pin")],
            ),
            vec![ContextMenuItem {
                id: "rename".to_string(),
                label: "重命名".to_string(),
                disabled: false,
            }],
        );
        assert_eq!(decorated.badge.as_deref(), Some("3"));
        assert_eq!(decorated.actions.len(), 1);
        assert_eq!(decorated.context_menu.len(), 1);
        tree("tree", vec![decorated], None)
            .validate()
            .unwrap_or_else(|error| panic!("树节点构造糖必须产出合法节点：{error}"));
    }
}
