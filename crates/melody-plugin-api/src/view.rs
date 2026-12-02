//! 分层声明式 UI 协议：插件只描述结构、语义颜色与事件 id，宿主负责渲染。
//!
//! 三类节点覆盖不同自由度：
//! 1. 常规组件（[`ViewNode`] 的布局/展示/交互变体）承担 90% 的界面；
//! 2. [`ViewNode::Widget`] 是宿主原生高阶组件槽（如 Markdown 预览），插件只传
//!    `kind` + `props`；
//! 3. [`ViewNode::Canvas`] 是矢量画布口子，插件提交 [`DrawCmd`] 指令，宿主用
//!    GPU 画布绘制并把命中的 `hit_id` 回传成 [`UiEvent::CanvasClick`]。
//!
//! 颜色一律用 [`ColorToken`]，协议层不存在硬编码 Hex —— 类型系统直接堵死了
//! 「插件写死颜色破坏主题一致性」这条路。

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::event::UiEvent;

/// 视图树最大嵌套层数。
pub const MAX_VIEW_DEPTH: usize = 32;
/// 单个画布允许的绘制指令上限。
pub const MAX_CANVAS_COMMANDS: usize = 4096;
/// 画布宽高上限（逻辑像素）。
pub const MAX_CANVAS_DIMENSION: f32 = 8192.0;
/// 交互节点 id 长度上限。
pub const MAX_NODE_ID_LEN: usize = 128;
/// 普通文本节点内容长度上限。
pub const MAX_TEXT_LEN: usize = 16 * 1024;
/// Widget 的 props 序列化后大小上限。
pub const MAX_WIDGET_PROPS_BYTES: usize = 64 * 1024;
/// 树节点最大嵌套层数。
pub const MAX_TREE_DEPTH: usize = 16;

/// 语义颜色 Token：宿主把它映射到当前主题，插件无法指定具体色值。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorToken {
    /// 主前景色（正文）。
    #[default]
    Foreground,
    /// 次要前景色（说明文字）。
    Muted,
    /// 强调主色（品牌色）。
    Primary,
    /// 次级强调色。
    Accent,
    /// 边框/分割线。
    Border,
    /// 成功态。
    Success,
    /// 警告态。
    Warning,
    /// 危险态。
    Danger,
    /// 卡片/面板背景。
    Surface,
}

impl ColorToken {
    /// 全部 Token，供宿主遍历/测试。
    pub const ALL: [Self; 9] = [
        Self::Foreground,
        Self::Muted,
        Self::Primary,
        Self::Accent,
        Self::Border,
        Self::Success,
        Self::Warning,
        Self::Danger,
        Self::Surface,
    ];

    /// 序列化标识（与 `serde` 一致）。
    pub fn id(self) -> &'static str {
        match self {
            Self::Foreground => "foreground",
            Self::Muted => "muted",
            Self::Primary => "primary",
            Self::Accent => "accent",
            Self::Border => "border",
            Self::Success => "success",
            Self::Warning => "warning",
            Self::Danger => "danger",
            Self::Surface => "surface",
        }
    }

    /// 从标识解析。
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|token| token.id() == id)
    }
}

/// 间距刻度（映射到宿主 4pt 栅格）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Spacing {
    /// 无间距。
    None,
    /// 4pt。
    Xs,
    /// 8pt。
    Sm,
    /// 12pt。
    #[default]
    Md,
    /// 16pt。
    Lg,
    /// 24pt。
    Xl,
}

impl Spacing {
    /// 逻辑像素值。
    pub fn value(self) -> f32 {
        match self {
            Self::None => 0.0,
            Self::Xs => 4.0,
            Self::Sm => 8.0,
            Self::Md => 12.0,
            Self::Lg => 16.0,
            Self::Xl => 24.0,
        }
    }
}

/// 交叉轴对齐方式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StackAlign {
    /// 起始对齐。
    Start,
    /// 居中。
    Center,
    /// 末尾对齐。
    End,
    /// 拉伸填满。
    #[default]
    Stretch,
}

/// 字号刻度。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextSize {
    /// 12pt。
    Sm,
    /// 14pt。
    #[default]
    Base,
    /// 16pt。
    Lg,
    /// 20pt。
    Xl,
    /// 28pt（页面标题）。
    Title,
}

impl TextSize {
    /// 逻辑像素值。
    pub fn value(self) -> f32 {
        match self {
            Self::Sm => 12.0,
            Self::Base => 14.0,
            Self::Lg => 16.0,
            Self::Xl => 20.0,
            Self::Title => 28.0,
        }
    }
}

/// 字重。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextWeight {
    /// 常规。
    #[default]
    Regular,
    /// 中等。
    Medium,
    /// 半粗。
    Semibold,
}

/// 文本对齐。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextAlign {
    /// 起始。
    #[default]
    Start,
    /// 居中。
    Center,
    /// 末尾。
    End,
}

/// 文本样式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextStyle {
    /// 语义颜色。
    pub color: ColorToken,
    /// 字号。
    pub size: TextSize,
    /// 字重。
    pub weight: TextWeight,
    /// 对齐。
    pub align: TextAlign,
    /// 最大行数（`None` 不限制）。
    pub max_lines: Option<u32>,
}

/// 按钮风格。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ButtonStyle {
    /// 次要按钮（默认）。
    #[default]
    Secondary,
    /// 主按钮。
    Primary,
    /// 幽灵按钮。
    Ghost,
    /// 危险操作。
    Danger,
}

/// Tabs 的一个标签页。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TabSpec {
    /// 标签 id。
    pub id: String,
    /// 展示文案。
    pub label: String,
    /// 可选角标。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge: Option<String>,
}

/// List 的一项。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListItem {
    /// 项 id。
    pub id: String,
    /// 主标题。
    pub title: String,
    /// 副标题。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    /// 前置语义图标名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// Tree 的一个节点。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TreeNode {
    /// 节点 id。
    pub id: String,
    /// 展示文案。
    pub label: String,
    /// 语义图标名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// 是否展开。
    #[serde(default)]
    pub expanded: bool,
    /// 子节点。
    #[serde(default)]
    pub children: Vec<TreeNode>,
}

/// 画布上的一个点（逻辑像素）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Point {
    /// X 坐标。
    pub x: f32,
    /// Y 坐标。
    pub y: f32,
}

/// 画布矢量指令。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DrawCmd {
    /// 线段。
    Line {
        /// 起点。
        #[serde(default)]
        from: Point,
        /// 终点。
        #[serde(default)]
        to: Point,
        /// 颜色。
        #[serde(default)]
        color: ColorToken,
        /// 线宽。
        #[serde(default = "default_stroke_width")]
        width: f32,
        /// 可点击命中 id。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hit_id: Option<String>,
    },
    /// 矩形。
    Rect {
        /// 左上角 X。
        #[serde(default)]
        x: f32,
        /// 左上角 Y。
        #[serde(default)]
        y: f32,
        /// 宽。
        #[serde(default)]
        width: f32,
        /// 高。
        #[serde(default)]
        height: f32,
        /// 填充色。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fill: Option<ColorToken>,
        /// 描边色。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stroke: Option<ColorToken>,
        /// 圆角半径。
        #[serde(default)]
        corner_radius: f32,
        /// 可点击命中 id。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hit_id: Option<String>,
    },
    /// 圆。
    Circle {
        /// 圆心。
        #[serde(default)]
        center: Point,
        /// 半径。
        #[serde(default)]
        radius: f32,
        /// 填充色。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fill: Option<ColorToken>,
        /// 描边色。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stroke: Option<ColorToken>,
        /// 可点击命中 id。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hit_id: Option<String>,
    },
    /// 文本。
    Text {
        /// 左上角锚点。
        #[serde(default)]
        position: Point,
        /// 文本内容。
        text: String,
        /// 颜色。
        #[serde(default)]
        color: ColorToken,
        /// 字号。
        #[serde(default = "default_canvas_text_size")]
        size: f32,
        /// 可点击命中 id。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hit_id: Option<String>,
    },
}

fn default_stroke_width() -> f32 {
    1.0
}

fn default_canvas_text_size() -> f32 {
    12.0
}

impl DrawCmd {
    /// 指令类型名。
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Line { .. } => "line",
            Self::Rect { .. } => "rect",
            Self::Circle { .. } => "circle",
            Self::Text { .. } => "text",
        }
    }

    /// 可点击命中 id。
    pub fn hit_id(&self) -> Option<&str> {
        match self {
            Self::Line { hit_id, .. }
            | Self::Rect { hit_id, .. }
            | Self::Circle { hit_id, .. }
            | Self::Text { hit_id, .. } => hit_id.as_deref(),
        }
    }
}

/// 插件提交给宿主渲染的一棵视图树。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ViewNode {
    /// 纵向堆叠。
    VStack {
        /// 子节点间距。
        #[serde(default)]
        gap: Spacing,
        /// 交叉轴对齐。
        #[serde(default)]
        align: StackAlign,
        /// 子节点。
        #[serde(default)]
        children: Vec<ViewNode>,
    },
    /// 横向堆叠。
    HStack {
        /// 子节点间距。
        #[serde(default)]
        gap: Spacing,
        /// 交叉轴对齐。
        #[serde(default)]
        align: StackAlign,
        /// 子节点。
        #[serde(default)]
        children: Vec<ViewNode>,
    },
    /// 左右分栏。
    Split {
        /// 左/上侧内容。
        first: Box<ViewNode>,
        /// 右/下侧内容。
        second: Box<ViewNode>,
        /// 首侧占比（0.05..=0.95）。
        #[serde(default = "default_split_ratio")]
        ratio: f32,
    },
    /// 可滚动容器。
    Scroll {
        /// 内容。
        child: Box<ViewNode>,
    },
    /// 卡片容器。
    Card {
        /// 可选标题。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// 内容。
        child: Box<ViewNode>,
    },
    /// 分割线。
    Divider,
    /// 文本。
    Text {
        /// 内容。
        content: String,
        /// 样式。
        #[serde(default)]
        style: TextStyle,
    },
    /// 角标。
    Badge {
        /// 文案。
        label: String,
        /// 语义色。
        #[serde(default = "default_primary_token")]
        tone: ColorToken,
    },
    /// 语义图标。
    Icon {
        /// 图标名。
        name: String,
        /// 尺寸。
        #[serde(default = "default_icon_size")]
        size: f32,
        /// 语义色。
        #[serde(default = "default_muted_token")]
        tone: ColorToken,
    },
    /// 进度条。
    Progress {
        /// 进度（0.0..=1.0）。
        value: f32,
        /// 可选说明。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
    /// 空状态。
    Empty {
        /// 标题。
        title: String,
        /// 说明。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    /// 按钮。
    Button {
        /// 事件 id。
        id: String,
        /// 文案。
        label: String,
        /// 风格。
        #[serde(default)]
        style: ButtonStyle,
        /// 是否禁用。
        #[serde(default)]
        disabled: bool,
    },
    /// 单行输入框。
    Input {
        /// 事件 id。
        id: String,
        /// 当前值。
        #[serde(default)]
        value: String,
        /// 标签。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        /// 占位文案。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<String>,
        /// 是否掩码展示。
        #[serde(default)]
        secret: bool,
    },
    /// 多行输入框。
    Textarea {
        /// 事件 id。
        id: String,
        /// 当前值。
        #[serde(default)]
        value: String,
        /// 标签。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        /// 占位文案。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<String>,
        /// 行数。
        #[serde(default = "default_rows")]
        rows: u32,
    },
    /// 开关。
    Switch {
        /// 事件 id。
        id: String,
        /// 标签。
        label: String,
        /// 当前值。
        #[serde(default)]
        value: bool,
        /// 说明。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    /// 标签页。
    Tabs {
        /// 事件 id。
        id: String,
        /// 标签列表。
        tabs: Vec<TabSpec>,
        /// 当前选中标签 id。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected: Option<String>,
    },
    /// 列表。
    List {
        /// 事件 id。
        id: String,
        /// 列表项。
        items: Vec<ListItem>,
        /// 当前选中项 id。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected: Option<String>,
    },
    /// 树。
    Tree {
        /// 事件 id。
        id: String,
        /// 根节点。
        #[serde(default)]
        nodes: Vec<TreeNode>,
        /// 当前选中的节点 id（通常是叶子文件节点）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected: Option<String>,
    },
    /// 页面布局：可选左侧插件侧边栏 + 主内容区。
    ///
    /// 声明了 `sidebar` 时，宿主把 Icon Rail 右侧的中间侧栏整块交给插件渲染；
    /// 不声明时宿主自动隐藏中间侧栏，让 `content` 铺满 Icon Rail 右侧。
    /// 该变体只允许作为根节点出现（不允许「侧栏套侧栏」）。
    Page {
        /// 可选侧边栏内容；为 `None` 时壳层自动隐藏中间侧栏。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sidebar: Option<Box<ViewNode>>,
        /// 主内容区。
        content: Box<ViewNode>,
    },
    /// 宿主原生高阶组件槽。
    Widget {
        /// 组件类型（如 `markdown-preview`）。
        kind: String,
        /// 事件/实例 id。
        id: String,
        /// 组件参数（必须是非空 JSON 对象）。
        #[serde(default)]
        props: serde_json::Value,
    },
    /// GPU 矢量画布。
    Canvas {
        /// 事件 id。
        id: String,
        /// 宽。
        width: f32,
        /// 高。
        height: f32,
        /// 绘制指令。
        #[serde(default)]
        commands: Vec<DrawCmd>,
    },
}

fn default_split_ratio() -> f32 {
    0.5
}

fn default_icon_size() -> f32 {
    16.0
}

fn default_primary_token() -> ColorToken {
    ColorToken::Primary
}

fn default_muted_token() -> ColorToken {
    ColorToken::Muted
}

fn default_rows() -> u32 {
    4
}

impl ViewNode {
    /// 节点类型名。
    pub fn kind(&self) -> &'static str {
        match self {
            Self::VStack { .. } => "v_stack",
            Self::HStack { .. } => "h_stack",
            Self::Split { .. } => "split",
            Self::Scroll { .. } => "scroll",
            Self::Card { .. } => "card",
            Self::Divider => "divider",
            Self::Text { .. } => "text",
            Self::Badge { .. } => "badge",
            Self::Icon { .. } => "icon",
            Self::Progress { .. } => "progress",
            Self::Empty { .. } => "empty",
            Self::Button { .. } => "button",
            Self::Input { .. } => "input",
            Self::Textarea { .. } => "textarea",
            Self::Switch { .. } => "switch",
            Self::Tabs { .. } => "tabs",
            Self::List { .. } => "list",
            Self::Tree { .. } => "tree",
            Self::Page { .. } => "page",
            Self::Widget { .. } => "widget",
            Self::Canvas { .. } => "canvas",
        }
    }

    /// 是否是会向插件回传 [`UiEvent`] 的节点。
    pub fn is_interactive(&self) -> bool {
        matches!(
            self,
            Self::Button { .. }
                | Self::Input { .. }
                | Self::Textarea { .. }
                | Self::Switch { .. }
                | Self::Tabs { .. }
                | Self::List { .. }
                | Self::Tree { .. }
                | Self::Widget { .. }
                | Self::Canvas { .. }
        )
    }

    /// 便捷构造：文本节点。
    pub fn text(content: impl Into<String>) -> Self {
        Self::Text {
            content: content.into(),
            style: TextStyle::default(),
        }
    }

    /// 便捷构造：纵向堆叠。
    pub fn vstack(children: Vec<ViewNode>) -> Self {
        Self::VStack {
            gap: Spacing::Md,
            align: StackAlign::Stretch,
            children,
        }
    }

    /// 便捷构造：按钮。
    pub fn button(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self::Button {
            id: id.into(),
            label: label.into(),
            style: ButtonStyle::Secondary,
            disabled: false,
        }
    }

    /// 校验整棵视图树。
    ///
    /// 宿主在渲染前必须调用一次：拒绝过深层嵌套、非法/重复的交互 id、越界数值、
    /// 超大画布与非法 Widget props，避免插件用坏数据拖垮渲染器。
    pub fn validate(&self) -> Result<(), ViewError> {
        let mut ids = BTreeSet::new();
        self.validate_node(1, false, &mut ids)
    }

    fn validate_node(
        &self,
        depth: usize,
        inside_page: bool,
        ids: &mut BTreeSet<String>,
    ) -> Result<(), ViewError> {
        if depth > MAX_VIEW_DEPTH {
            return Err(ViewError::TooDeep);
        }
        match self {
            Self::VStack { children, .. } | Self::HStack { children, .. } => {
                for child in children {
                    child.validate_node(depth + 1, inside_page, ids)?;
                }
            }
            Self::Split {
                first,
                second,
                ratio,
            } => {
                if !ratio.is_finite() || !(0.05..=0.95).contains(ratio) {
                    return Err(invalid("split", "ratio 必须在 0.05..=0.95"));
                }
                first.validate_node(depth + 1, inside_page, ids)?;
                second.validate_node(depth + 1, inside_page, ids)?;
            }
            Self::Scroll { child } => child.validate_node(depth + 1, inside_page, ids)?,
            Self::Card { title, child } => {
                if let Some(title) = title {
                    check_text("card", title, 128)?;
                }
                child.validate_node(depth + 1, inside_page, ids)?;
            }
            Self::Divider => {}
            Self::Text { content, style } => {
                check_text("text", content, MAX_TEXT_LEN)?;
                if style.max_lines == Some(0) {
                    return Err(invalid("text", "max_lines 不能为 0"));
                }
            }
            Self::Badge { label, .. } => check_text("badge", label, 128)?,
            Self::Icon { name, size, .. } => {
                check_icon("icon", name)?;
                if !size.is_finite() || *size <= 0.0 || *size > 512.0 {
                    return Err(invalid("icon", "size 必须在 (0, 512] 内"));
                }
            }
            Self::Progress { value, label } => {
                if !value.is_finite() || !(0.0..=1.0).contains(value) {
                    return Err(invalid("progress", "value 必须在 0.0..=1.0 内"));
                }
                if let Some(label) = label {
                    check_text("progress", label, 256)?;
                }
            }
            Self::Empty { title, description } => {
                check_text("empty", title, 256)?;
                if let Some(description) = description {
                    check_text("empty", description, MAX_TEXT_LEN)?;
                }
            }
            Self::Button { id, label, .. } => {
                check_id("button", id, ids)?;
                check_text("button", label, 256)?;
            }
            Self::Input {
                id,
                value,
                label,
                placeholder,
                ..
            } => {
                check_id("input", id, ids)?;
                check_text("input", value, MAX_TEXT_LEN)?;
                check_optional_text("input", label.as_deref(), 256)?;
                check_optional_text("input", placeholder.as_deref(), 256)?;
            }
            Self::Textarea {
                id,
                value,
                label,
                placeholder,
                rows,
            } => {
                check_id("textarea", id, ids)?;
                check_text("textarea", value, MAX_TEXT_LEN)?;
                check_optional_text("textarea", label.as_deref(), 256)?;
                check_optional_text("textarea", placeholder.as_deref(), 256)?;
                if !(1..=64).contains(rows) {
                    return Err(invalid("textarea", "rows 必须在 1..=64 内"));
                }
            }
            Self::Switch {
                id,
                label,
                description,
                ..
            } => {
                check_id("switch", id, ids)?;
                check_text("switch", label, 256)?;
                check_optional_text("switch", description.as_deref(), 1024)?;
            }
            Self::Tabs { id, tabs, selected } => {
                check_id("tabs", id, ids)?;
                if tabs.is_empty() {
                    return Err(invalid("tabs", "至少需要一个标签页"));
                }
                let mut tab_ids = BTreeSet::new();
                for tab in tabs {
                    check_id("tabs", &tab.id, &mut tab_ids)?;
                    check_text("tabs", &tab.label, 128)?;
                    if let Some(badge) = &tab.badge {
                        check_text("tabs", badge, 64)?;
                    }
                }
                if let Some(selected) = selected {
                    if !tabs.iter().any(|tab| tab.id == *selected) {
                        return Err(invalid("tabs", "selected 必须是已有标签页 id"));
                    }
                }
            }
            Self::List {
                id,
                items,
                selected,
            } => {
                check_id("list", id, ids)?;
                let mut item_ids = BTreeSet::new();
                for item in items {
                    check_id("list", &item.id, &mut item_ids)?;
                    check_text("list", &item.title, 512)?;
                    if let Some(subtitle) = &item.subtitle {
                        check_text("list", subtitle, MAX_TEXT_LEN)?;
                    }
                    if let Some(icon) = &item.icon {
                        check_icon("list", icon)?;
                    }
                }
                if let Some(selected) = selected {
                    if !items.iter().any(|item| item.id == *selected) {
                        return Err(invalid("list", "selected 必须是已有列表项 id"));
                    }
                }
            }
            Self::Tree {
                id,
                nodes,
                selected,
            } => {
                check_id("tree", id, ids)?;
                let mut node_ids = BTreeSet::new();
                for node in nodes {
                    validate_tree_node(node, 1, &mut node_ids)?;
                }
                if let Some(selected) = selected {
                    if !node_ids.contains(selected) {
                        return Err(invalid("tree", "selected 必须是已有树节点 id"));
                    }
                }
            }
            Self::Page { sidebar, content } => {
                // 「侧栏套侧栏」在视觉上没有意义，只会让插件把布局责任推回宿主，
                // 因此 Page 只允许出现一次（根节点）。
                if inside_page {
                    return Err(invalid("page", "Page 不允许嵌套在另一个 Page 内"));
                }
                // 侧栏与主内容区共享同一份 id 集合：跨区域的重复 id 会让事件
                // 无法判断来源，必须在协议层就拒绝。
                if let Some(sidebar) = sidebar {
                    sidebar.validate_node(depth + 1, true, ids)?;
                }
                content.validate_node(depth + 1, true, ids)?;
            }
            Self::Widget { kind, id, props } => {
                check_id("widget", id, ids)?;
                check_icon("widget", kind)?;
                if !props.is_null() && !props.is_object() {
                    return Err(invalid("widget", "props 必须是 JSON 对象"));
                }
                if let Ok(encoded) = serde_json::to_vec(props) {
                    if encoded.len() > MAX_WIDGET_PROPS_BYTES {
                        return Err(invalid(
                            "widget",
                            format!("props 序列化后超过 {MAX_WIDGET_PROPS_BYTES} 字节"),
                        ));
                    }
                }
            }
            Self::Canvas {
                id,
                width,
                height,
                commands,
            } => {
                check_id("canvas", id, ids)?;
                if !width.is_finite() || !height.is_finite() {
                    return Err(invalid("canvas", "宽高必须是有限数"));
                }
                if *width <= 0.0 || *height <= 0.0 {
                    return Err(invalid("canvas", "宽高必须大于 0"));
                }
                if *width > MAX_CANVAS_DIMENSION || *height > MAX_CANVAS_DIMENSION {
                    return Err(invalid(
                        "canvas",
                        format!("宽高不能超过 {MAX_CANVAS_DIMENSION}"),
                    ));
                }
                if commands.len() > MAX_CANVAS_COMMANDS {
                    return Err(invalid(
                        "canvas",
                        format!("绘制指令超过 {MAX_CANVAS_COMMANDS} 条"),
                    ));
                }
                let mut hit_ids = BTreeSet::new();
                for command in commands {
                    validate_draw_cmd(command, *width, *height, &mut hit_ids)?;
                }
            }
        }
        Ok(())
    }
}

/// 节点 id 是否合法：非空、长度受限、只含 ASCII 字母数字与 `- _ . :`。
pub fn is_valid_node_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_NODE_ID_LEN
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
}

fn check_id(node: &'static str, id: &str, ids: &mut BTreeSet<String>) -> Result<(), ViewError> {
    if !is_valid_node_id(id) {
        return Err(invalid(node, format!("节点 id 非法：`{id}`")));
    }
    if !ids.insert(id.to_string()) {
        return Err(ViewError::DuplicateId(id.to_string()));
    }
    Ok(())
}

fn check_text(node: &'static str, text: &str, max_len: usize) -> Result<(), ViewError> {
    if text.chars().count() > max_len {
        return Err(invalid(node, format!("文本超过 {max_len} 字符上限")));
    }
    Ok(())
}

fn check_optional_text(
    node: &'static str,
    text: Option<&str>,
    max_len: usize,
) -> Result<(), ViewError> {
    match text {
        Some(text) => check_text(node, text, max_len),
        None => Ok(()),
    }
}

fn check_icon(node: &'static str, name: &str) -> Result<(), ViewError> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(invalid(node, format!("图标名非法：`{name}`")));
    }
    Ok(())
}

fn validate_tree_node(
    node: &TreeNode,
    depth: usize,
    ids: &mut BTreeSet<String>,
) -> Result<(), ViewError> {
    if depth > MAX_TREE_DEPTH {
        return Err(invalid("tree", "树节点嵌套过深"));
    }
    check_id("tree", &node.id, ids)?;
    check_text("tree", &node.label, 256)?;
    if let Some(icon) = &node.icon {
        check_icon("tree", icon)?;
    }
    for child in &node.children {
        validate_tree_node(child, depth + 1, ids)?;
    }
    Ok(())
}

fn validate_draw_cmd(
    command: &DrawCmd,
    canvas_width: f32,
    canvas_height: f32,
    hit_ids: &mut BTreeSet<String>,
) -> Result<(), ViewError> {
    let node = "canvas";
    let mut check_hit = |hit_id: Option<&str>| -> Result<(), ViewError> {
        if let Some(hit_id) = hit_id {
            if !is_valid_node_id(hit_id) {
                return Err(invalid(node, format!("hit_id 非法：`{hit_id}`")));
            }
            if !hit_ids.insert(hit_id.to_string()) {
                return Err(invalid(node, format!("hit_id 重复：`{hit_id}`")));
            }
        }
        Ok(())
    };

    match command {
        DrawCmd::Line {
            from,
            to,
            width,
            hit_id,
            ..
        } => {
            check_point(node, *from, canvas_width, canvas_height)?;
            check_point(node, *to, canvas_width, canvas_height)?;
            if !width.is_finite() || *width <= 0.0 || *width > 64.0 {
                return Err(invalid(node, "线宽必须在 (0, 64] 内"));
            }
            check_hit(hit_id.as_deref())?;
        }
        DrawCmd::Rect {
            x,
            y,
            width,
            height,
            corner_radius,
            hit_id,
            ..
        } => {
            check_point(node, Point { x: *x, y: *y }, canvas_width, canvas_height)?;
            if !width.is_finite() || *width < 0.0 || *width > canvas_width {
                return Err(invalid(node, "矩形宽非法"));
            }
            if !height.is_finite() || *height < 0.0 || *height > canvas_height {
                return Err(invalid(node, "矩形高非法"));
            }
            if !corner_radius.is_finite() || *corner_radius < 0.0 {
                return Err(invalid(node, "圆角半径非法"));
            }
            check_hit(hit_id.as_deref())?;
        }
        DrawCmd::Circle {
            center,
            radius,
            hit_id,
            ..
        } => {
            check_point(node, *center, canvas_width, canvas_height)?;
            if !radius.is_finite() || *radius <= 0.0 || *radius > canvas_width.max(canvas_height) {
                return Err(invalid(node, "圆半径非法"));
            }
            check_hit(hit_id.as_deref())?;
        }
        DrawCmd::Text {
            position,
            text,
            size,
            hit_id,
            ..
        } => {
            check_point(node, *position, canvas_width, canvas_height)?;
            check_text(node, text, MAX_TEXT_LEN)?;
            if !size.is_finite() || *size <= 0.0 || *size > 256.0 {
                return Err(invalid(node, "画布文本字号必须在 (0, 256] 内"));
            }
            check_hit(hit_id.as_deref())?;
        }
    }
    Ok(())
}

fn check_point(
    node: &'static str,
    point: Point,
    canvas_width: f32,
    canvas_height: f32,
) -> Result<(), ViewError> {
    if !point.x.is_finite() || !point.y.is_finite() {
        return Err(invalid(node, "坐标必须是有限数"));
    }
    if point.x < 0.0 || point.x > canvas_width || point.y < 0.0 || point.y > canvas_height {
        return Err(invalid(node, "坐标超出画布范围"));
    }
    Ok(())
}

fn invalid(node: &'static str, reason: impl Into<String>) -> ViewError {
    ViewError::Invalid {
        node,
        reason: reason.into(),
    }
}

/// 视图协议错误。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ViewError {
    /// 嵌套过深。
    #[error("视图嵌套超过 {MAX_VIEW_DEPTH} 层")]
    TooDeep,
    /// 节点数据非法。
    #[error("{node}：{reason}")]
    Invalid {
        /// 节点类型。
        node: &'static str,
        /// 原因。
        reason: String,
    },
    /// 交互 id 重复。
    #[error("视图节点 id 重复：`{0}`")]
    DuplicateId(String),
}

/// 画布点击的便捷构造。
pub fn canvas_click_event(canvas_id: impl Into<String>, hit_id: Option<String>) -> UiEvent {
    UiEvent::CanvasClick {
        id: canvas_id.into(),
        hit_id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dashboard() -> ViewNode {
        ViewNode::VStack {
            gap: Spacing::Lg,
            align: StackAlign::Stretch,
            children: vec![
                ViewNode::HStack {
                    gap: Spacing::Sm,
                    align: StackAlign::Center,
                    children: vec![
                        ViewNode::Icon {
                            name: "book-open".to_string(),
                            size: 18.0,
                            tone: ColorToken::Primary,
                        },
                        ViewNode::Text {
                            content: "本地文档库".to_string(),
                            style: TextStyle {
                                color: ColorToken::Foreground,
                                size: TextSize::Title,
                                weight: TextWeight::Semibold,
                                align: TextAlign::Start,
                                max_lines: Some(1),
                            },
                        },
                        ViewNode::Badge {
                            label: "12 篇".to_string(),
                            tone: ColorToken::Success,
                        },
                    ],
                },
                ViewNode::Divider,
                ViewNode::Card {
                    title: Some("快捷操作".to_string()),
                    child: Box::new(ViewNode::VStack {
                        gap: Spacing::Sm,
                        align: StackAlign::Start,
                        children: vec![
                            ViewNode::Button {
                                id: "create".to_string(),
                                label: "新建文档".to_string(),
                                style: ButtonStyle::Primary,
                                disabled: false,
                            },
                            ViewNode::Input {
                                id: "search".to_string(),
                                value: String::new(),
                                label: Some("搜索".to_string()),
                                placeholder: Some("输入关键词".to_string()),
                                secret: false,
                            },
                        ],
                    }),
                },
                ViewNode::Canvas {
                    id: "chart".to_string(),
                    width: 320.0,
                    height: 120.0,
                    commands: vec![
                        DrawCmd::Line {
                            from: Point { x: 0.0, y: 100.0 },
                            to: Point { x: 320.0, y: 20.0 },
                            color: ColorToken::Primary,
                            width: 1.5,
                            hit_id: None,
                        },
                        DrawCmd::Rect {
                            x: 10.0,
                            y: 10.0,
                            width: 60.0,
                            height: 40.0,
                            fill: Some(ColorToken::Surface),
                            stroke: Some(ColorToken::Border),
                            corner_radius: 6.0,
                            hit_id: Some("bar-1".to_string()),
                        },
                        DrawCmd::Circle {
                            center: Point { x: 200.0, y: 60.0 },
                            radius: 12.0,
                            fill: Some(ColorToken::Accent),
                            stroke: None,
                            hit_id: None,
                        },
                        DrawCmd::Text {
                            position: Point { x: 10.0, y: 90.0 },
                            text: "Q1".to_string(),
                            color: ColorToken::Muted,
                            size: 11.0,
                            hit_id: None,
                        },
                    ],
                },
            ],
        }
    }

    #[test]
    fn full_view_tree_roundtrips_and_validates() -> Result<(), Box<dyn std::error::Error>> {
        let tree = dashboard();
        tree.validate()?;

        let json = serde_json::to_string_pretty(&tree)?;
        let decoded: ViewNode = serde_json::from_str(&json)?;
        assert_eq!(decoded, tree);
        assert!(json.contains("\"type\": \"v_stack\""));
        assert!(json.contains("\"type\": \"canvas\""));
        assert!(json.contains("\"type\": \"line\""));
        assert_eq!(tree.kind(), "v_stack");
        Ok(())
    }

    #[test]
    fn every_color_token_roundtrips() -> Result<(), serde_json::Error> {
        for token in ColorToken::ALL {
            let json = serde_json::to_string(&token)?;
            let decoded: ColorToken = serde_json::from_str(&json)?;
            assert_eq!(decoded, token);
            assert_eq!(ColorToken::from_id(token.id()), Some(token));
        }
        assert_eq!(ColorToken::from_id("neon"), None);
        assert!(serde_json::from_str::<ColorToken>("\"#FF0000\"").is_err());
        Ok(())
    }

    #[test]
    fn widget_slot_roundtrips() -> Result<(), serde_json::Error> {
        let node = ViewNode::Widget {
            kind: "markdown-preview".to_string(),
            id: "preview".to_string(),
            props: serde_json::json!({ "markdown": "# 标题", "wrap": true }),
        };
        node.validate()
            .unwrap_or_else(|_| panic!("Widget 必须合法"));
        let json = serde_json::to_string(&node)?;
        let decoded: ViewNode = serde_json::from_str(&json)?;
        assert_eq!(decoded, node);
        Ok(())
    }

    #[test]
    fn duplicate_ids_and_duplicate_hit_ids_are_rejected() {
        let duplicate = ViewNode::VStack {
            gap: Spacing::Sm,
            align: StackAlign::Stretch,
            children: vec![ViewNode::button("same", "A"), ViewNode::button("same", "B")],
        };
        assert!(matches!(
            duplicate.validate(),
            Err(ViewError::DuplicateId(_))
        ));

        let duplicate = ViewNode::Canvas {
            id: "c".to_string(),
            width: 100.0,
            height: 100.0,
            commands: vec![
                DrawCmd::Circle {
                    center: Point { x: 10.0, y: 10.0 },
                    radius: 4.0,
                    fill: None,
                    stroke: Some(ColorToken::Border),
                    hit_id: Some("hit".to_string()),
                },
                DrawCmd::Circle {
                    center: Point { x: 20.0, y: 20.0 },
                    radius: 4.0,
                    fill: None,
                    stroke: Some(ColorToken::Border),
                    hit_id: Some("hit".to_string()),
                },
            ],
        };
        assert!(duplicate.validate().is_err());
    }

    #[test]
    fn invalid_values_are_rejected() {
        for node in [
            ViewNode::Progress {
                value: 1.5,
                label: None,
            },
            ViewNode::Progress {
                value: f32::NAN,
                label: None,
            },
            ViewNode::Split {
                first: Box::new(ViewNode::text("a")),
                second: Box::new(ViewNode::text("b")),
                ratio: 0.01,
            },
            ViewNode::Input {
                id: "bad id".to_string(),
                value: String::new(),
                label: None,
                placeholder: None,
                secret: false,
            },
            ViewNode::Textarea {
                id: "area".to_string(),
                value: String::new(),
                label: None,
                placeholder: None,
                rows: 0,
            },
            ViewNode::Icon {
                name: "Book Open".to_string(),
                size: 16.0,
                tone: ColorToken::Muted,
            },
            ViewNode::Widget {
                kind: "markdown-preview".to_string(),
                id: "w".to_string(),
                props: serde_json::json!([1, 2, 3]),
            },
            ViewNode::Canvas {
                id: "c".to_string(),
                width: 0.0,
                height: 100.0,
                commands: Vec::new(),
            },
            ViewNode::Canvas {
                id: "c".to_string(),
                width: 100.0,
                height: 100.0,
                commands: vec![DrawCmd::Circle {
                    center: Point { x: 500.0, y: 50.0 },
                    radius: 4.0,
                    fill: None,
                    stroke: None,
                    hit_id: None,
                }],
            },
        ] {
            assert!(
                node.validate().is_err(),
                "非法节点必须被拒绝：{}",
                node.kind()
            );
        }
    }

    #[test]
    fn depth_limit_is_enforced() {
        let mut node = ViewNode::text("leaf");
        for _ in 0..MAX_VIEW_DEPTH {
            node = ViewNode::Scroll {
                child: Box::new(node),
            };
        }
        assert!(matches!(node.validate(), Err(ViewError::TooDeep)));
    }

    #[test]
    fn tabs_list_and_tree_validate_selection_and_children() {
        let tabs = ViewNode::Tabs {
            id: "tabs".to_string(),
            tabs: vec![TabSpec {
                id: "a".to_string(),
                label: "A".to_string(),
                badge: None,
            }],
            selected: Some("b".to_string()),
        };
        assert!(tabs.validate().is_err());

        let list = ViewNode::List {
            id: "list".to_string(),
            items: vec![ListItem {
                id: "1".to_string(),
                title: "一".to_string(),
                subtitle: None,
                icon: None,
            }],
            selected: Some("2".to_string()),
        };
        assert!(list.validate().is_err());

        let tree = ViewNode::Tree {
            id: "tree".to_string(),
            nodes: vec![TreeNode {
                id: "root".to_string(),
                label: "根".to_string(),
                icon: None,
                expanded: true,
                children: vec![TreeNode {
                    id: "root".to_string(),
                    label: "重复".to_string(),
                    icon: None,
                    expanded: false,
                    children: Vec::new(),
                }],
            }],
            selected: None,
        };
        assert!(tree.validate().is_err());
    }

    fn tree_node(id: &str, label: &str, children: Vec<TreeNode>) -> TreeNode {
        TreeNode {
            id: id.to_string(),
            label: label.to_string(),
            icon: None,
            expanded: true,
            children,
        }
    }

    #[test]
    fn tree_selection_must_hit_an_existing_node() -> Result<(), serde_json::Error> {
        let nodes = vec![tree_node(
            "dir",
            "目录",
            vec![tree_node("file", "a.md", Vec::new())],
        )];
        let selected = ViewNode::Tree {
            id: "tree".to_string(),
            nodes: nodes.clone(),
            selected: Some("file".to_string()),
        };
        selected
            .validate()
            .unwrap_or_else(|error| panic!("叶子节点选中必须合法：{error}"));
        // 序列化往返：`selected` 为 `None` 时不出现在 JSON 里（向后兼容）。
        let json = serde_json::to_string(&selected)?;
        assert!(json.contains("\"selected\":\"file\""));
        let decoded: ViewNode = serde_json::from_str(&json)?;
        assert_eq!(decoded, selected);

        let missing = ViewNode::Tree {
            id: "tree".to_string(),
            nodes,
            selected: Some("nope".to_string()),
        };
        assert!(missing.validate().is_err());

        let absent = ViewNode::Tree {
            id: "tree".to_string(),
            nodes: Vec::new(),
            selected: None,
        };
        let json = serde_json::to_string(&absent)?;
        assert!(!json.contains("selected"), "None 不应序列化出 selected");
        assert_eq!(serde_json::from_str::<ViewNode>(&json)?, absent);
        Ok(())
    }

    #[test]
    fn page_roundtrips_and_shares_the_id_space() -> Result<(), serde_json::Error> {
        let page = ViewNode::Page {
            sidebar: Some(Box::new(ViewNode::vstack(vec![ViewNode::button(
                "search", "搜索",
            )]))),
            content: Box::new(ViewNode::vstack(vec![ViewNode::text("正文")])),
        };
        page.validate()
            .unwrap_or_else(|error| panic!("Page 必须合法：{error}"));
        let json = serde_json::to_string(&page)?;
        assert!(json.contains("\"type\":\"page\""));
        assert_eq!(serde_json::from_str::<ViewNode>(&json)?, page);
        assert_eq!(page.kind(), "page");

        // 无侧栏的 Page 也必须合法（壳层据此自动全宽）。
        let full_width = ViewNode::Page {
            sidebar: None,
            content: Box::new(ViewNode::text("全宽")),
        };
        full_width
            .validate()
            .unwrap_or_else(|error| panic!("无侧栏 Page 必须合法：{error}"));
        let json = serde_json::to_string(&full_width)?;
        assert!(!json.contains("sidebar"), "None 不应序列化出 sidebar");
        Ok(())
    }

    #[test]
    fn page_rejects_duplicate_ids_across_sidebar_and_content() {
        let duplicate = ViewNode::Page {
            sidebar: Some(Box::new(ViewNode::button("same", "A"))),
            content: Box::new(ViewNode::button("same", "B")),
        };
        assert!(matches!(
            duplicate.validate(),
            Err(ViewError::DuplicateId(_))
        ));
    }

    #[test]
    fn page_cannot_be_nested_inside_another_page() {
        let nested = ViewNode::Page {
            sidebar: Some(Box::new(ViewNode::Page {
                sidebar: None,
                content: Box::new(ViewNode::text("内层")),
            })),
            content: Box::new(ViewNode::text("外层")),
        };
        assert!(nested.validate().is_err());

        // 深层嵌套（藏在 Card 里）同样被拒绝。
        let deep = ViewNode::Page {
            sidebar: None,
            content: Box::new(ViewNode::Card {
                title: None,
                child: Box::new(ViewNode::Page {
                    sidebar: None,
                    content: Box::new(ViewNode::text("内层")),
                }),
            }),
        };
        assert!(deep.validate().is_err());
    }

    #[test]
    fn canvas_hit_id_becomes_click_event() -> Result<(), serde_json::Error> {
        let event = canvas_click_event("chart", Some("bar-1".to_string()));
        assert_eq!(
            event,
            UiEvent::CanvasClick {
                id: "chart".to_string(),
                hit_id: Some("bar-1".to_string()),
            }
        );
        let json = serde_json::to_string(&event)?;
        let decoded: UiEvent = serde_json::from_str(&json)?;
        assert_eq!(decoded, event);
        Ok(())
    }

    #[test]
    fn view_node_requires_kind_tag() {
        let err = serde_json::from_str::<ViewNode>(r#"{"content":"x"}"#);
        assert!(err.is_err());
        let err = serde_json::from_str::<ViewNode>(r#"{"kind":"unknown_node"}"#);
        assert!(err.is_err());
    }
}
