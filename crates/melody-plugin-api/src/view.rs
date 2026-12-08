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
/// 可编辑代码视图的文本长度上限（字符数）。
///
/// 刻意比 [`MAX_TEXT_LEN`]（16 KiB）大一个量级：代码编辑器存在的意义就是编辑
/// 真实文件，`Textarea` 的 16 KiB 上限会把中等规模的源码挡在门外。上限仍然
/// 存在，避免一帧序列化出几百 MB 文本拖垮宿主。
pub const MAX_CODE_EDITOR_LEN: usize = 256 * 1024;
/// 可编辑代码视图的行数上限。
pub const MAX_CODE_EDITOR_ROWS: u32 = 200;
/// 图片节点 `src` 的长度上限。
pub const MAX_IMAGE_SRC_LEN: usize = 1024;
/// 页面级快捷键的数量上限。
pub const MAX_PAGE_SHORTCUTS: usize = 24;
/// 单个右键菜单的条目上限。
pub const MAX_CONTEXT_MENU_ITEMS: usize = 16;
/// 单个树节点行尾操作按钮上限。
pub const MAX_TREE_ACTIONS: usize = 4;
/// 树节点最大嵌套层数。
pub const MAX_TREE_DEPTH: usize = 16;
/// 网格最大列数。
pub const MAX_GRID_COLUMNS: u8 = 6;
/// 网格单层最大子节点数。
pub const MAX_GRID_CHILDREN: usize = 120;
/// 布局尺寸上限（`Box::max_width`、`Skeleton` 宽高等，逻辑像素）。
pub const MAX_LAYOUT_DIMENSION: f32 = 4096.0;
/// 头像最大尺寸（逻辑像素）。
pub const MAX_AVATAR_SIZE: f32 = 128.0;
/// 下拉框最大选项数。
pub const MAX_VIEW_SELECT_OPTIONS: usize = 64;
/// 面包屑最大层级数。
pub const MAX_BREADCRUMB_ITEMS: usize = 16;
/// 表格最大列数。
pub const MAX_TABLE_COLUMNS: usize = 12;
/// 表格最大行数。
pub const MAX_TABLE_ROWS: usize = 200;
/// 表格单元格文本长度上限。
pub const MAX_TABLE_CELL_LEN: usize = 4096;
/// 折叠面板最大条目数。
pub const MAX_ACCORDION_ITEMS: usize = 24;
/// 分页最大页数。
pub const MAX_PAGINATION_PAGES: u32 = 100_000;
/// 虚拟列表最大子节点数。
///
/// 宿主只渲染可视窗口，节点本身仍是协议树的一部分，因此上限取值比普通列表
/// 宽松得多（2000 项 ≈ 一个中等聊天/日志会话），同时保证一次序列化不会失控。
pub const MAX_VIRTUAL_LIST_CHILDREN: usize = 2000;
/// 提及输入框的附件数量上限。
pub const MAX_MENTION_ATTACHMENTS: usize = 16;
/// 提及输入框单条附件标识长度上限（字符数）。
pub const MAX_MENTION_ATTACHMENT_LEN: usize = 512;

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

/// 主轴对齐方式（`justify`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StackJustify {
    /// 起始对齐（默认）。
    #[default]
    Start,
    /// 居中。
    Center,
    /// 末尾对齐。
    End,
    /// 两端对齐，剩余空间均分到间隙（`Spacer` 的常见搭档）。
    Between,
}

/// 分栏方向。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitDirection {
    /// 左右分栏（首侧在左）。
    #[default]
    Horizontal,
    /// 上下分栏（首侧在上）。
    Vertical,
}

/// 圆角刻度（映射到宿主设计系统）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RadiusToken {
    /// 直角。
    None,
    /// 6pt（小圆角，如标签）。
    Sm,
    /// 10pt（默认，如卡片）。
    #[default]
    Md,
    /// 16pt（大圆角，如面板）。
    Lg,
    /// 全圆角（胶囊/圆形底托）。
    Full,
}

impl RadiusToken {
    /// 逻辑像素值。
    pub fn value(self) -> f32 {
        match self {
            Self::None => 0.0,
            Self::Sm => 6.0,
            Self::Md => 10.0,
            Self::Lg => 16.0,
            // 宿主按「不小于半高」处理，因此这里是足够大的哨兵值。
            Self::Full => 999.0,
        }
    }
}

/// 控件尺寸刻度。
///
/// 三个档位的像素值取自宿主 `gpui-component` 按钮的**实际渲染高度**：
/// `Sm` → `Size::Small`（24px）、`Md` → `Size::Medium`（32px）、
/// `Lg` → `Size::Large`（32px，只放大水平内边距与字号）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlSize {
    /// 小（24pt）。
    Sm,
    /// 中（32pt，默认）。
    #[default]
    Md,
    /// 大（32pt；与中档同高，只放大水平内边距）。
    Lg,
}

impl ControlSize {
    /// 控件高度（逻辑像素），与宿主渲染层的实际按钮高度一致。
    pub fn height(self) -> f32 {
        match self {
            Self::Sm => 24.0,
            Self::Md => 32.0,
            // 宿主的 `Size::Large` 按钮与 `Medium` 同高（同为 h_8），只把
            // 水平内边距从 px_2p5 增到 px_3；这里如实反映，不虚构 40。
            Self::Lg => 32.0,
        }
    }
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
    /// 是否显示关闭按钮（点击回传 [`UiEvent::TabClosed`]）。
    #[serde(default)]
    pub closable: bool,
    /// 是否有未保存修改（宿主在标签上画一个小圆点）。
    #[serde(default)]
    pub dirty: bool,
}

/// 下拉框的一个选项。
///
/// 注意：设置 Schema 里也有一个 [`crate::settings::SelectOption`]，两者结构相同
/// 但语义不同（这里是视图节点的选项）；crate 根同时再导出时，本类型以
/// `ViewSelectOption` 别名导出以免命名冲突。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectOption {
    /// 选项值（选项间唯一）。
    pub value: String,
    /// 展示文案。
    pub label: String,
}

/// 面包屑的一级。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BreadcrumbItem {
    /// 层级 id（面包屑内唯一）。
    pub id: String,
    /// 展示文案。
    pub label: String,
}

/// 折叠面板的一个条目。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccordionItem {
    /// 条目 id（面板内唯一）。
    pub id: String,
    /// 标题。
    pub title: String,
    /// 是否展开。
    #[serde(default)]
    pub expanded: bool,
    /// 展开后的内容。
    pub content: Box<ViewNode>,
}

/// 声明式页面过渡方向。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransitionKind {
    /// 原地淡入淡出。
    #[default]
    Fade,
    /// 上浮进入（同级内容替换，如列表分类切换）。
    Up,
    /// 向右推入（进入更深一层）。
    Forward,
    /// 向左回退（返回上一层）。
    Backward,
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
    /// 行内徽标（如未读数、状态）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge: Option<String>,
    /// 行尾操作按钮（最多 [`MAX_TREE_ACTIONS`] 个，`id` 同一节点内唯一）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<TreeAction>,
    /// 节点级右键菜单（最多 [`MAX_CONTEXT_MENU_ITEMS`] 项）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_menu: Vec<ContextMenuItem>,
}

impl TreeNode {
    /// 便捷构造：带图标的树节点。
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        icon: Option<&str>,
        expanded: bool,
        children: Vec<TreeNode>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: icon.map(str::to_string),
            expanded,
            children,
            badge: None,
            actions: Vec::new(),
            context_menu: Vec::new(),
        }
    }

    /// 便捷构造：行内徽标。
    pub fn with_badge(mut self, badge: impl Into<String>) -> Self {
        self.badge = Some(badge.into());
        self
    }

    /// 便捷构造：行尾操作按钮。
    pub fn with_action(mut self, action: TreeAction) -> Self {
        self.actions.push(action);
        self
    }

    /// 便捷构造：节点级右键菜单。
    pub fn with_context_menu(mut self, items: Vec<ContextMenuItem>) -> Self {
        self.context_menu = items;
        self
    }
}

/// `Tree` 行尾的一个操作按钮。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeAction {
    /// 操作 id（同一节点内唯一）。
    pub id: String,
    /// 语义图标名。
    pub icon: String,
    /// 悬停提示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tooltip: Option<String>,
}

impl TreeAction {
    /// 便捷构造。
    pub fn new(id: impl Into<String>, icon: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            icon: icon.into(),
            tooltip: None,
        }
    }

    /// 便捷构造：带提示。
    pub fn with_tooltip(mut self, tooltip: impl Into<String>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }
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

/// 图片的缩放方式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageFit {
    /// 保持比例完整显示（可能留白）。
    #[default]
    Contain,
    /// 保持比例填满（可能裁切）。
    Cover,
    /// 拉伸填满。
    Fill,
}

/// 页面级快捷键声明。
///
/// 快捷键只在插件页面获得焦点时生效，触发后回传 [`UiEvent::Shortcut`]。
/// `key` 采用宿主统一写法：`cmd+k` / `ctrl+shift+p` / `alt+enter`（`cmd` 在
/// Windows / Linux 上映射为 `ctrl`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShortcutSpec {
    /// 事件 id（页面内唯一，回传事件时原样带回）。
    pub id: String,
    /// 按键组合。
    pub key: String,
    /// 可选的展示文案（右键菜单 / 提示里使用）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// 右键菜单的一项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextMenuItem {
    /// 条目 id（菜单内唯一）。
    pub id: String,
    /// 展示文案。
    pub label: String,
    /// 是否禁用。
    #[serde(default)]
    pub disabled: bool,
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
        /// 主轴对齐。
        #[serde(default)]
        justify: StackJustify,
        /// 子节点。
        #[serde(default)]
        children: Vec<ViewNode>,
        /// 是否撑满父容器剩余空间（`flex: 1` + `min-height/width: 0`）。
        #[serde(default, skip_serializing_if = "is_false")]
        fill: bool,
    },
    /// 横向堆叠。
    HStack {
        /// 子节点间距。
        #[serde(default)]
        gap: Spacing,
        /// 交叉轴对齐。
        #[serde(default)]
        align: StackAlign,
        /// 主轴对齐。
        #[serde(default)]
        justify: StackJustify,
        /// 空间不足时是否自动换行（标签组等场景）。
        #[serde(default)]
        wrap: bool,
        /// 子节点。
        #[serde(default)]
        children: Vec<ViewNode>,
        /// 是否撑满父容器剩余空间（`flex: 1` + `min-height/width: 0`）。
        #[serde(default, skip_serializing_if = "is_false")]
        fill: bool,
    },
    /// 弹性占位：在 `HStack` / `VStack` 里吃掉剩余空间。
    Spacer,
    /// 等宽多列网格。
    Grid {
        /// 列数（1..=[`MAX_GRID_COLUMNS`]）。
        columns: u8,
        /// 行列间距。
        #[serde(default)]
        gap: Spacing,
        /// 子节点（按行优先排列）。
        #[serde(default)]
        children: Vec<ViewNode>,
    },
    /// 通用容器：内边距、圆角、背景、描边、最大宽度与整卡点击。
    Box {
        /// 点击事件 id；`clickable == true` 时必填且全局唯一。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        /// 内边距。
        #[serde(default)]
        padding: Spacing,
        /// 圆角。
        #[serde(default)]
        radius: RadiusToken,
        /// 背景色（`None` 为透明）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        background: Option<ColorToken>,
        /// 描边色（`None` 为无描边）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        border: Option<ColorToken>,
        /// 最大宽度（用于居中限宽阅读栏）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_width: Option<f32>,
        /// 固定宽度（逻辑像素）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<f32>,
        /// 最大高度（逻辑像素）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_height: Option<f32>,
        /// 是否撑满父容器剩余空间（`flex: 1` + `min-height/width: 0`）。
        #[serde(default, skip_serializing_if = "is_false")]
        fill: bool,
        /// 整卡是否可点击（点击回传 [`UiEvent::BoxClick`]）。
        #[serde(default)]
        clickable: bool,
        /// 右键菜单项（非空时宿主在容器上挂上下文菜单，点击回传
        /// [`UiEvent::ContextMenuAction`]）。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        context_menu: Vec<ContextMenuItem>,
        /// 是否接收本地文件 / 目录拖放。
        ///
        /// 开启后宿主把拖入的路径规范化、去重、校验存在性，再回传
        /// [`UiEvent::FilesDropped`]（`target_id` = 本容器的 `id`，因此
        /// `accept_drops == true` 时 `id` 必填）。默认 `false`：旧插件 JSON
        /// 没有这个键，行为与之前完全一致。
        #[serde(default)]
        accept_drops: bool,
        /// 内容。
        child: Box<ViewNode>,
    },
    /// 左右/上下分栏。
    Split {
        /// 拖拽事件 id；`resizable == true` 时必填且全局唯一。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        /// 分栏方向。
        #[serde(default)]
        direction: SplitDirection,
        /// 是否允许用户拖拽分隔条（拖动结束回传 [`UiEvent::SplitResized`]）。
        #[serde(default)]
        resizable: bool,
        /// 左/上侧内容。
        first: Box<ViewNode>,
        /// 右/下侧内容。
        second: Box<ViewNode>,
        /// 首侧占比（0.05..=0.95）。
        #[serde(default = "default_split_ratio")]
        ratio: f32,
        /// 是否撑满父容器剩余空间（`flex: 1` + `min-height/width: 0`）。
        #[serde(default, skip_serializing_if = "is_false")]
        fill: bool,
    },
    /// 可滚动容器。
    Scroll {
        /// 内容。
        child: Box<ViewNode>,
        /// 是否撑满父容器剩余空间（`flex: 1` + `min-height/width: 0`）。
        #[serde(default, skip_serializing_if = "is_false")]
        fill: bool,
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
    ///
    /// 可选 `id` 让纯文本节点也能被 [`crate::ViewPatchOp`] 直接定位（追加
    /// 流式输出时不必整树重发）；旧插件不写 `id` 时行为与之前完全一致。
    Text {
        /// 可选节点 id（提供后参与全局唯一性校验，可被补丁定位）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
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
        /// 文案（纯图标按钮可为空，但 `label` 与 `icon` 不能同时为空）。
        #[serde(default)]
        label: String,
        /// 风格。
        #[serde(default)]
        style: ButtonStyle,
        /// 是否禁用。
        #[serde(default)]
        disabled: bool,
        /// 前置语义图标名。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<String>,
        /// 悬停提示文案（纯图标按钮应提供）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tooltip: Option<String>,
        /// 是否显示加载态（宿主禁用点击并播放指示器）。
        #[serde(default)]
        loading: bool,
        /// 尺寸刻度。
        #[serde(default)]
        size: ControlSize,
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
    /// 可编辑代码视图：带行号 / 高亮的代码编辑器。
    ///
    /// 与 [`Self::Textarea`] 的区别：文本上限是
    /// [`MAX_CODE_EDITOR_LEN`]（256 KiB 字符）而不是 16 KiB，宿主用等宽字体 +
    /// 行号槽渲染，并在失焦 / 回车 / 保存快捷键时回传
    /// [`UiEvent::CodeEditorChanged`] / [`UiEvent::CodeEditorSave`]。
    /// `read_only` 为真时退化为带行号的高亮代码视图。
    CodeEditor {
        /// 事件 id。
        id: String,
        /// 当前文本。
        #[serde(default)]
        value: String,
        /// 语言标识（`rust` / `json` / `markdown` …；未知语言按纯文本渲染）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        language: Option<String>,
        /// 是否只读。
        #[serde(default)]
        read_only: bool,
        /// 可视行数（1..=[`MAX_CODE_EDITOR_ROWS`]）。
        #[serde(default = "default_rows")]
        rows: u32,
        /// 是否显示行号（默认显示）。
        #[serde(default = "default_true")]
        line_numbers: bool,
    },
    /// 图片：展示包内 / 授权目录内的本地图片（Office、PDF 缩略图、浏览器截图）。
    ///
    /// `src` 只接受 `plugin:<包内相对路径>` 与 `file:<绝对路径>` 两种前缀；
    /// 后者必须落在该插件的授权目录（或包目录 / 配置目录）内，否则宿主渲染
    /// 一张「图片被拒绝」的占位卡而不是读文件。
    Image {
        /// 可选节点 id。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        /// 图片来源（`plugin:` / `file:`）。
        src: String,
        /// 替代文本。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alt: Option<String>,
        /// 宽度（逻辑像素，`None` 表示撑满可用宽度）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<f32>,
        /// 高度（逻辑像素，`None` 表示按图片比例）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<f32>,
        /// 缩放方式。
        #[serde(default)]
        fit: ImageFit,
        /// 圆角。
        #[serde(default)]
        radius: RadiusToken,
    },
    /// 提及输入框：聊天/评论输入框，支持 `@` 触发候选与附件。
    ///
    /// 宿主负责输入法、光标与候选弹层；插件只描述当前值、候选与忙碌态。
    MentionInput {
        /// 事件 id。
        id: String,
        /// 当前文本。
        #[serde(default)]
        value: String,
        /// 占位文案。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<String>,
        /// 附件标识列表（如 `file:a.md` / `image:0`，不超过
        /// [`MAX_MENTION_ATTACHMENTS`] 条，每条不超过
        /// [`MAX_MENTION_ATTACHMENT_LEN`] 字符）。
        #[serde(default)]
        attachments: Vec<String>,
        /// 候选列表（规则与 `Select` 的选项一致：`value` 非空且唯一）。
        #[serde(default)]
        suggestions: Vec<SelectOption>,
        /// 回车是否直接提交（默认 `true`；`false` 时回车换行）。
        #[serde(default = "default_true")]
        submit_on_enter: bool,
        /// 是否处于提交中（宿主禁用输入并显示指示器）。
        #[serde(default)]
        busy: bool,
        /// 融合模式：不画外层背景与边框（只保留内边距），由插件用 `Box`
        /// 把输入框与底部工具条合成一张 Composer 卡片。
        #[serde(default, skip_serializing_if = "is_false")]
        fused: bool,
        /// 是否接收本地文件 / 目录拖放。
        ///
        /// `MentionInput` 是聊天 / 评论输入框，拖文件进来即「添加附件」是最自然
        /// 的语义，因此默认 `true`；宿主回传 [`UiEvent::FilesDropped`]
        /// （`target_id` = 本输入框的 `id`）。显式 `false` 可关掉。
        #[serde(default = "default_true")]
        accept_drops: bool,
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
    /// 复选框。
    Checkbox {
        /// 事件 id。
        id: String,
        /// 文案。
        #[serde(default)]
        label: String,
        /// 当前是否勾选。
        #[serde(default)]
        checked: bool,
        /// 是否禁用。
        #[serde(default)]
        disabled: bool,
    },
    /// 下拉选择。
    Select {
        /// 事件 id。
        id: String,
        /// 标签。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        /// 占位文案。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<String>,
        /// 选项列表（至少一项，`value` 唯一）。
        #[serde(default)]
        options: Vec<SelectOption>,
        /// 当前选中的选项 `value`。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected: Option<String>,
        /// 是否禁用。
        #[serde(default)]
        disabled: bool,
        /// 紧凑单行模式（不套垂直字段壳、不占满整行，可并排多个筛选器）。
        #[serde(default, skip_serializing_if = "is_false")]
        compact: bool,
        /// 紧凑模式下左侧的内联前缀（12px muted）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prefix: Option<String>,
    },
    Slider {
        /// 事件 id。
        id: String,
        /// 标签。
        #[serde(default)]
        label: String,
        /// 当前值（必须在 `[min, max]` 内）。
        value: f32,
        /// 最小值。
        min: f32,
        /// 最大值。
        max: f32,
        /// 步长（大于 0）。
        step: f32,
    },
    /// 面包屑导航。
    Breadcrumb {
        /// 事件 id。
        id: String,
        /// 层级列表（至少一级）。
        #[serde(default)]
        items: Vec<BreadcrumbItem>,
    },
    /// 提示条。
    Alert {
        /// 标题。
        title: String,
        /// 说明。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// 语义色（通常为 `success` / `warning` / `danger` / `primary`）。
        #[serde(default = "default_primary_token")]
        tone: ColorToken,
    },
    /// 头像（无图片时宿主用姓名首字母渲染）。
    Avatar {
        /// 姓名。
        name: String,
        /// 直径（逻辑像素，`(0, MAX_AVATAR_SIZE]`）。
        #[serde(default = "default_avatar_size")]
        size: f32,
    },
    /// 骨架屏占位。
    Skeleton {
        /// 宽度（`None` 表示撑满可用宽度）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<f32>,
        /// 高度。
        height: f32,
        /// 圆角。
        #[serde(default)]
        radius: RadiusToken,
    },
    /// 表格。
    Table {
        /// 表头（1..=[`MAX_TABLE_COLUMNS`] 列）。
        #[serde(default)]
        headers: Vec<String>,
        /// 数据行（每行列数必须与表头一致）。
        #[serde(default)]
        rows: Vec<Vec<String>>,
    },
    /// 虚拟列表：宿主只挂载可视窗口内的子节点，适合聊天记录/日志等长列表。
    ///
    /// 子节点仍是普通视图节点；`stick_to_bottom` 为真时宿主在追加内容后自动
    /// 滚到底部（聊天场景）。
    VirtualList {
        /// 事件 id（用于滚动位置回报等扩展事件）。
        id: String,
        /// 是否保持贴底。
        #[serde(default)]
        stick_to_bottom: bool,
        /// 子节点（按顺序排列）。
        #[serde(default)]
        children: Vec<ViewNode>,
        /// 最大高度（逻辑像素）；缺省沿用宿主 480px 上限。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_height: Option<f32>,
        /// 是否撑满父容器剩余空间（开启后移除固定高度上限，改为 `flex: 1`）。
        #[serde(default, skip_serializing_if = "is_false")]
        fill: bool,
    },
    /// 折叠面板。
    Accordion {
        /// 事件 id。
        id: String,
        /// 条目列表（至少一条）。
        #[serde(default)]
        items: Vec<AccordionItem>,
    },
    /// 分页器。
    Pagination {
        /// 事件 id。
        id: String,
        /// 当前页（从 1 开始）。
        page: u32,
        /// 总页数（至少 1）。
        page_count: u32,
    },
    /// 模态框。
    Modal {
        /// 事件 id（关闭时回传 [`UiEvent::ModalClosed`]）。
        id: String,
        /// 是否打开。
        #[serde(default)]
        open: bool,
        /// 标题。
        title: String,
        /// 内容。
        child: Box<ViewNode>,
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
        /// 页面级快捷键（页面获得焦点时生效）。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        shortcuts: Vec<ShortcutSpec>,
        /// 页面级拖放接收 id。
        ///
        /// 为 `Some(id)` 时整页（侧栏 + 主内容区）接收本地文件拖放，宿主回传
        /// [`UiEvent::FilesDropped`]（`target_id` = 该 id）。`id` 与节点 id 同一
        /// 套规则且必须全局唯一；`None`（旧插件 JSON 缺这个键）表示整页不接收。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        drop_target: Option<String>,
        /// 是否让主内容区撑满视口（宿主不再强加 24px 边距与整页滚动）。
        #[serde(default, skip_serializing_if = "is_false")]
        fill_viewport: bool,
        /// `fill_viewport == true` 时主内容区外边距（逻辑像素，默认 0）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        padding: Option<f32>,
        /// 自定义插件侧栏宽度（180..=380，缺省沿用宿主宽度）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sidebar_width: Option<f32>,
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
    /// 声明式过渡：`key` 变化时宿主按 `kind` 播放对应方向的过渡。
    ///
    /// 宿主只负责「上一帧 → 当前帧」的动画，不改变布局语义；同一位置反复使用
    /// 不同 `key` 即可表达页内钻取/返回。
    Transition {
        /// 过渡键（合法非空；变化即触发过渡）。
        key: String,
        /// 过渡方向。
        #[serde(default)]
        kind: TransitionKind,
        /// 内容。
        child: Box<ViewNode>,
    },
    /// 双向显隐容器：`visible` 翻转时宿主播放渐入/渐出，渐出播完自动卸载。
    Presence {
        /// 事件/实例 id（全局唯一）。
        id: String,
        /// 是否可见。
        #[serde(default)]
        visible: bool,
        /// 内容。
        child: Box<ViewNode>,
    },
}

fn default_split_ratio() -> f32 {
    0.5
}

fn default_true() -> bool {
    true
}

/// serde 跳过 `false`（`skip_serializing_if`）：旧插件 JSON 与新版序列化保持
/// 逐字节兼容，缺省布尔字段不会凭空多出一个键。
pub(crate) fn is_false(value: &bool) -> bool {
    !*value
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

fn default_avatar_size() -> f32 {
    32.0
}

impl ViewNode {
    /// 节点类型名。
    pub fn kind(&self) -> &'static str {
        match self {
            Self::VStack { .. } => "v_stack",
            Self::HStack { .. } => "h_stack",
            Self::Spacer => "spacer",
            Self::Grid { .. } => "grid",
            Self::Box { .. } => "box",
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
            Self::MentionInput { .. } => "mention_input",
            Self::Switch { .. } => "switch",
            Self::Tabs { .. } => "tabs",
            Self::List { .. } => "list",
            Self::Tree { .. } => "tree",
            Self::Checkbox { .. } => "checkbox",
            Self::Select { .. } => "select",
            Self::Slider { .. } => "slider",
            Self::Breadcrumb { .. } => "breadcrumb",
            Self::Alert { .. } => "alert",
            Self::Avatar { .. } => "avatar",
            Self::Skeleton { .. } => "skeleton",
            Self::Table { .. } => "table",
            Self::VirtualList { .. } => "virtual_list",
            Self::Accordion { .. } => "accordion",
            Self::Pagination { .. } => "pagination",
            Self::Modal { .. } => "modal",
            Self::Page { .. } => "page",
            Self::Widget { .. } => "widget",
            Self::Canvas { .. } => "canvas",
            Self::Transition { .. } => "transition",
            Self::Presence { .. } => "presence",
            Self::CodeEditor { .. } => "code_editor",
            Self::Image { .. } => "image",
        }
    }

    /// 是否是会向插件回传 [`UiEvent`] 的节点。
    pub fn is_interactive(&self) -> bool {
        match self {
            Self::Button { .. }
            | Self::Input { .. }
            | Self::Textarea { .. }
            | Self::CodeEditor { .. }
            | Self::MentionInput { .. }
            | Self::Switch { .. }
            | Self::Checkbox { .. }
            | Self::Select { .. }
            | Self::Slider { .. }
            | Self::Breadcrumb { .. }
            | Self::Accordion { .. }
            | Self::Pagination { .. }
            | Self::Modal { .. }
            | Self::Tabs { .. }
            | Self::List { .. }
            | Self::Tree { .. }
            | Self::Widget { .. }
            | Self::Canvas { .. } => true,
            Self::Box { clickable, .. } => *clickable,
            // 只有可拖拽的分栏才会把 `SplitResized` 回传插件。
            Self::Split { resizable, .. } => *resizable,
            _ => false,
        }
    }

    /// 便捷构造：文本节点。
    pub fn text(content: impl Into<String>) -> Self {
        Self::Text {
            id: None,
            content: content.into(),
            style: TextStyle::default(),
        }
    }

    /// 便捷构造：带 id 的文本节点（可被增量补丁定位）。
    pub fn text_with_id(id: impl Into<String>, content: impl Into<String>) -> Self {
        Self::Text {
            id: Some(id.into()),
            content: content.into(),
            style: TextStyle::default(),
        }
    }

    /// 便捷构造：纵向堆叠。
    pub fn vstack(children: Vec<ViewNode>) -> Self {
        Self::VStack {
            gap: Spacing::Md,
            align: StackAlign::Stretch,
            justify: StackJustify::Start,
            fill: false,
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
            icon: None,
            tooltip: None,
            loading: false,
            size: ControlSize::Md,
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
            Self::Spacer => {}
            Self::Grid {
                columns, children, ..
            } => {
                if *columns == 0 || *columns > MAX_GRID_COLUMNS {
                    return Err(invalid(
                        "grid",
                        format!("columns 必须在 1..={MAX_GRID_COLUMNS} 内"),
                    ));
                }
                if children.len() > MAX_GRID_CHILDREN {
                    return Err(invalid(
                        "grid",
                        format!("子节点超过 {MAX_GRID_CHILDREN} 个"),
                    ));
                }
                for child in children {
                    child.validate_node(depth + 1, inside_page, ids)?;
                }
            }
            Self::Box {
                id,
                max_width,
                width,
                max_height,
                clickable,
                context_menu,
                accept_drops,
                child,
                ..
            } => {
                if context_menu.len() > MAX_CONTEXT_MENU_ITEMS {
                    return Err(invalid(
                        "box",
                        format!("右键菜单超过 {MAX_CONTEXT_MENU_ITEMS} 项"),
                    ));
                }
                let mut menu_ids = BTreeSet::new();
                for item in context_menu {
                    check_id("box", &item.id, &mut menu_ids)?;
                    check_text("box", &item.label, 128)?;
                }
                match id {
                    Some(id) => check_id("box", id, ids)?,
                    None => {
                        if *clickable {
                            return Err(invalid("box", "可点击容器必须提供 id"));
                        }
                        // 拖放事件靠节点 id 定位接收方，没有 id 就无从回传。
                        if *accept_drops {
                            return Err(invalid("box", "接收拖放的容器必须提供 id"));
                        }
                    }
                }
                if let Some(max_width) = max_width {
                    if !max_width.is_finite()
                        || *max_width <= 0.0
                        || *max_width > MAX_LAYOUT_DIMENSION
                    {
                        return Err(invalid(
                            "box",
                            format!("max_width 必须在 (0, {MAX_LAYOUT_DIMENSION}] 内"),
                        ));
                    }
                }
                for (name, value) in [("width", width), ("max_height", max_height)] {
                    if let Some(value) = value {
                        if !value.is_finite() || *value <= 0.0 || *value > MAX_LAYOUT_DIMENSION {
                            return Err(invalid(
                                "box",
                                format!("{name} 必须在 (0, {MAX_LAYOUT_DIMENSION}] 内"),
                            ));
                        }
                    }
                }
                child.validate_node(depth + 1, inside_page, ids)?;
            }
            Self::Split {
                id,
                resizable,
                first,
                second,
                ratio,
                ..
            } => {
                if !ratio.is_finite() || !(0.05..=0.95).contains(ratio) {
                    return Err(invalid("split", "ratio 必须在 0.05..=0.95"));
                }
                // 不可拖拽的分栏不需要 id；可拖拽时必须能定位到唯一节点，
                // 否则宿主无法把拖动结果回报给具体哪一个分栏。
                match id {
                    Some(id) => check_id("split", id, ids)?,
                    None => {
                        if *resizable {
                            return Err(invalid("split", "可拖拽分栏必须提供 id"));
                        }
                    }
                }
                first.validate_node(depth + 1, inside_page, ids)?;
                second.validate_node(depth + 1, inside_page, ids)?;
            }
            Self::Scroll { child, .. } => child.validate_node(depth + 1, inside_page, ids)?,
            Self::Card { title, child } => {
                if let Some(title) = title {
                    check_text("card", title, 128)?;
                }
                child.validate_node(depth + 1, inside_page, ids)?;
            }
            Self::Divider => {}
            Self::Text { id, content, style } => {
                if let Some(id) = id {
                    check_id("text", id, ids)?;
                }
                check_text("text", content, MAX_TEXT_LEN)?;
                if style.max_lines == Some(0) {
                    return Err(invalid("text", "max_lines 不能为 0"));
                }
            }
            Self::CodeEditor {
                id,
                value,
                language,
                rows,
                ..
            } => {
                check_id("code_editor", id, ids)?;
                check_text("code_editor", value, MAX_CODE_EDITOR_LEN)?;
                if let Some(language) = language {
                    if language.is_empty()
                        || language.len() > 32
                        || !language
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+'))
                    {
                        return Err(invalid("code_editor", "language 标识非法"));
                    }
                }
                if !(1..=MAX_CODE_EDITOR_ROWS).contains(rows) {
                    return Err(invalid(
                        "code_editor",
                        format!("rows 必须在 1..={MAX_CODE_EDITOR_ROWS} 内"),
                    ));
                }
            }
            Self::Image {
                id,
                src,
                alt,
                width,
                height,
                ..
            } => {
                if let Some(id) = id {
                    check_id("image", id, ids)?;
                }
                check_image_src(src)?;
                check_optional_text("image", alt.as_deref(), 256)?;
                for (name, dimension) in [("width", width), ("height", height)] {
                    if let Some(dimension) = dimension {
                        if !dimension.is_finite()
                            || *dimension <= 0.0
                            || *dimension > MAX_LAYOUT_DIMENSION
                        {
                            return Err(invalid(
                                "image",
                                format!("{name} 必须在 (0, {MAX_LAYOUT_DIMENSION}] 内"),
                            ));
                        }
                    }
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
            Self::Button {
                id,
                label,
                icon,
                tooltip,
                ..
            } => {
                check_id("button", id, ids)?;
                check_text("button", label, 256)?;
                // 纯图标按钮是合法的（label 为空）；两者都空则什么也点不出来。
                let has_label = !label.trim().is_empty();
                match icon {
                    Some(icon) => check_icon("button", icon)?,
                    None => {
                        if !has_label {
                            return Err(invalid("button", "label 与 icon 不能同时为空"));
                        }
                    }
                }
                check_optional_text("button", tooltip.as_deref(), 256)?;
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
            Self::MentionInput {
                id,
                value,
                placeholder,
                attachments,
                suggestions,
                ..
            } => {
                check_id("mention_input", id, ids)?;
                check_text("mention_input", value, MAX_TEXT_LEN)?;
                check_optional_text("mention_input", placeholder.as_deref(), 256)?;
                if attachments.len() > MAX_MENTION_ATTACHMENTS {
                    return Err(invalid(
                        "mention_input",
                        format!("附件超过 {MAX_MENTION_ATTACHMENTS} 条"),
                    ));
                }
                for attachment in attachments {
                    if attachment.is_empty()
                        || attachment.chars().count() > MAX_MENTION_ATTACHMENT_LEN
                    {
                        return Err(invalid(
                            "mention_input",
                            format!("附件标识必须非空且不超过 {MAX_MENTION_ATTACHMENT_LEN} 字符"),
                        ));
                    }
                }
                // 候选项与 `Select` 的 `options` 同一套规则：宿主复用同一个
                // 下拉弹层渲染两边，规则分叉只会制造「一边能渲染、一边报错」。
                if suggestions.len() > MAX_VIEW_SELECT_OPTIONS {
                    return Err(invalid(
                        "mention_input",
                        format!("候选项超过 {MAX_VIEW_SELECT_OPTIONS} 个"),
                    ));
                }
                let mut values = BTreeSet::new();
                for option in suggestions {
                    check_text("mention_input", &option.label, 256)?;
                    if option.value.is_empty() || option.value.chars().count() > 256 {
                        return Err(invalid(
                            "mention_input",
                            "候选项 value 必须非空且不超过 256 字符",
                        ));
                    }
                    if !values.insert(option.value.as_str()) {
                        return Err(invalid(
                            "mention_input",
                            format!("候选项 value 重复：`{}`", option.value),
                        ));
                    }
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
            Self::Checkbox { id, label, .. } => {
                check_id("checkbox", id, ids)?;
                check_text("checkbox", label, 256)?;
            }
            Self::Select {
                id,
                label,
                placeholder,
                options,
                selected,
                prefix,
                ..
            } => {
                check_id("select", id, ids)?;
                check_optional_text("select", label.as_deref(), 256)?;
                check_optional_text("select", placeholder.as_deref(), 256)?;
                check_optional_text("select", prefix.as_deref(), 64)?;
                if options.is_empty() {
                    return Err(invalid("select", "至少需要一个选项"));
                }
                if options.len() > MAX_VIEW_SELECT_OPTIONS {
                    return Err(invalid(
                        "select",
                        format!("选项超过 {MAX_VIEW_SELECT_OPTIONS} 个"),
                    ));
                }
                let mut values = BTreeSet::new();
                for option in options {
                    check_text("select", &option.label, 256)?;
                    if option.value.is_empty() || option.value.chars().count() > 256 {
                        return Err(invalid("select", "选项 value 必须非空且不超过 256 字符"));
                    }
                    if !values.insert(option.value.as_str()) {
                        return Err(invalid(
                            "select",
                            format!("选项 value 重复：`{}`", option.value),
                        ));
                    }
                }
                if let Some(selected) = selected {
                    if !values.contains(selected.as_str()) {
                        return Err(invalid("select", "selected 必须是已有选项 value"));
                    }
                }
            }
            Self::Slider {
                id,
                label,
                value,
                min,
                max,
                step,
            } => {
                check_id("slider", id, ids)?;
                check_text("slider", label, 256)?;
                for (name, number) in [("value", value), ("min", min), ("max", max), ("step", step)]
                {
                    if !number.is_finite() {
                        return Err(invalid("slider", format!("{name} 必须是有限数")));
                    }
                }
                if min >= max {
                    return Err(invalid("slider", "min 必须小于 max"));
                }
                if *step <= 0.0 {
                    return Err(invalid("slider", "step 必须大于 0"));
                }
                if value < min || value > max {
                    return Err(invalid("slider", "value 必须在 [min, max] 内"));
                }
            }
            Self::Breadcrumb { id, items } => {
                check_id("breadcrumb", id, ids)?;
                if items.is_empty() {
                    return Err(invalid("breadcrumb", "至少需要一级面包屑"));
                }
                if items.len() > MAX_BREADCRUMB_ITEMS {
                    return Err(invalid(
                        "breadcrumb",
                        format!("层级超过 {MAX_BREADCRUMB_ITEMS} 级"),
                    ));
                }
                let mut item_ids = BTreeSet::new();
                for item in items {
                    check_id("breadcrumb", &item.id, &mut item_ids)?;
                    check_text("breadcrumb", &item.label, 128)?;
                }
            }
            Self::Alert {
                title, description, ..
            } => {
                check_text("alert", title, 256)?;
                check_optional_text("alert", description.as_deref(), MAX_TEXT_LEN)?;
            }
            Self::Avatar { name, size } => {
                check_text("avatar", name, 128)?;
                if !size.is_finite() || *size <= 0.0 || *size > MAX_AVATAR_SIZE {
                    return Err(invalid(
                        "avatar",
                        format!("size 必须在 (0, {MAX_AVATAR_SIZE}] 内"),
                    ));
                }
            }
            Self::Skeleton { width, height, .. } => {
                if let Some(width) = width {
                    if !width.is_finite() || *width <= 0.0 || *width > MAX_LAYOUT_DIMENSION {
                        return Err(invalid(
                            "skeleton",
                            format!("width 必须在 (0, {MAX_LAYOUT_DIMENSION}] 内"),
                        ));
                    }
                }
                if !height.is_finite() || *height <= 0.0 || *height > MAX_LAYOUT_DIMENSION {
                    return Err(invalid(
                        "skeleton",
                        format!("height 必须在 (0, {MAX_LAYOUT_DIMENSION}] 内"),
                    ));
                }
            }
            Self::Table { headers, rows } => {
                if headers.is_empty() || headers.len() > MAX_TABLE_COLUMNS {
                    return Err(invalid(
                        "table",
                        format!("表头必须在 1..={MAX_TABLE_COLUMNS} 列内"),
                    ));
                }
                if rows.len() > MAX_TABLE_ROWS {
                    return Err(invalid("table", format!("行数超过 {MAX_TABLE_ROWS}")));
                }
                for header in headers {
                    check_text("table", header, 256)?;
                }
                for row in rows {
                    if row.len() != headers.len() {
                        return Err(invalid(
                            "table",
                            format!("每行列数必须与表头一致（{} 列）", headers.len()),
                        ));
                    }
                    for cell in row {
                        check_text("table", cell, MAX_TABLE_CELL_LEN)?;
                    }
                }
            }
            Self::VirtualList {
                id,
                children,
                max_height,
                ..
            } => {
                check_id("virtual_list", id, ids)?;
                if let Some(max_height) = max_height {
                    if !max_height.is_finite()
                        || *max_height <= 0.0
                        || *max_height > MAX_LAYOUT_DIMENSION
                    {
                        return Err(invalid(
                            "virtual_list",
                            format!("max_height 必须在 (0, {MAX_LAYOUT_DIMENSION}] 内"),
                        ));
                    }
                }
                if children.len() > MAX_VIRTUAL_LIST_CHILDREN {
                    return Err(invalid(
                        "virtual_list",
                        format!("子节点超过 {MAX_VIRTUAL_LIST_CHILDREN} 个"),
                    ));
                }
                for child in children {
                    child.validate_node(depth + 1, inside_page, ids)?;
                }
            }
            Self::Accordion { id, items } => {
                check_id("accordion", id, ids)?;
                if items.is_empty() {
                    return Err(invalid("accordion", "至少需要一个折叠条目"));
                }
                if items.len() > MAX_ACCORDION_ITEMS {
                    return Err(invalid(
                        "accordion",
                        format!("条目超过 {MAX_ACCORDION_ITEMS} 个"),
                    ));
                }
                let mut item_ids = BTreeSet::new();
                for item in items {
                    check_id("accordion", &item.id, &mut item_ids)?;
                    check_text("accordion", &item.title, 256)?;
                    item.content.validate_node(depth + 1, inside_page, ids)?;
                }
            }
            Self::Pagination {
                id,
                page,
                page_count,
            } => {
                check_id("pagination", id, ids)?;
                if *page_count == 0 || *page_count > MAX_PAGINATION_PAGES {
                    return Err(invalid(
                        "pagination",
                        format!("page_count 必须在 1..={MAX_PAGINATION_PAGES} 内"),
                    ));
                }
                if *page == 0 || *page > *page_count {
                    return Err(invalid("pagination", "page 必须在 1..=page_count 内"));
                }
            }
            Self::Modal {
                id, title, child, ..
            } => {
                check_id("modal", id, ids)?;
                check_text("modal", title, 256)?;
                child.validate_node(depth + 1, inside_page, ids)?;
            }
            Self::Page {
                sidebar,
                shortcuts,
                drop_target,
                fill_viewport: _,
                padding,
                sidebar_width,
                content,
            } => {
                // 「侧栏套侧栏」在视觉上没有意义，只会让插件把布局责任推回宿主，
                // 因此 Page 只允许出现一次（根节点）。
                if inside_page {
                    return Err(invalid("page", "Page 不允许嵌套在另一个 Page 内"));
                }
                if shortcuts.len() > MAX_PAGE_SHORTCUTS {
                    return Err(invalid(
                        "page",
                        format!("快捷键超过 {MAX_PAGE_SHORTCUTS} 条"),
                    ));
                }
                let mut shortcut_ids = BTreeSet::new();
                let mut shortcut_keys = BTreeSet::new();
                for shortcut in shortcuts {
                    check_id("page", &shortcut.id, &mut shortcut_ids)?;
                    if !is_valid_shortcut_key(&shortcut.key) {
                        return Err(invalid("page", format!("快捷键非法：`{}`", shortcut.key)));
                    }
                    if !shortcut_keys.insert(shortcut.key.to_ascii_lowercase()) {
                        return Err(invalid("page", format!("快捷键重复：`{}`", shortcut.key)));
                    }
                    check_optional_text("page", shortcut.label.as_deref(), 64)?;
                }
                // 拖放接收 id 与节点 id 同一套规则，且占用同一份 id 空间：
                // 页面级拖放目标若与树内节点重名，事件来源就无法区分。
                if let Some(drop_target) = drop_target {
                    check_id("page", drop_target, ids)?;
                }
                if let Some(padding) = padding {
                    if !padding.is_finite() || *padding < 0.0 || *padding > MAX_LAYOUT_DIMENSION {
                        return Err(invalid(
                            "page",
                            format!("padding 必须在 [0, {MAX_LAYOUT_DIMENSION}] 内"),
                        ));
                    }
                }
                if let Some(sidebar_width) = sidebar_width {
                    if !sidebar_width.is_finite() || !(180.0..=380.0).contains(sidebar_width) {
                        return Err(invalid("page", "sidebar_width 必须在 180..=380 内"));
                    }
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
            Self::Transition { key, child, .. } => {
                // key 只表达「同一位置的哪一帧」,不参与事件路由，因此只校验格式、
                // 不占用全局 id 集合；同一棵树里复用同一个 key 是合法的。
                if !is_valid_node_id(key) {
                    return Err(invalid("transition", format!("过渡 key 非法：`{key}`")));
                }
                child.validate_node(depth + 1, inside_page, ids)?;
            }
            Self::Presence { id, child, .. } => {
                check_id("presence", id, ids)?;
                child.validate_node(depth + 1, inside_page, ids)?;
            }
        }
        Ok(())
    }
}

/// 节点 id 是否合法：非空、长度受限、只含 ASCII 字母数字与 `- _ . :`。
///
/// 长度按**字节**计（[`MAX_NODE_ID_LEN`]）。字符集限定为 ASCII，因此字节数
/// 与字符数恒等——这条不变量是「同一份 id 规则可以被窗口 id、拖放
/// `target_id` 共用」的前提。非 ASCII 字符（如中文路径）不属于 id，只出现在
/// 拖放 `paths` 这类自由文本字段里，那些字段按字符计。
pub fn is_valid_node_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_NODE_ID_LEN
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
}

/// 快捷键写法是否合法：`cmd+k` / `ctrl+shift+p` / `alt+enter`。
///
/// 只校验形状（修饰键 + 一个主键），不枚举按键：宿主把无法映射的组合静默
/// 跳过即可，协议层不该因为新增一个键名就拒绝整棵树。
pub fn is_valid_shortcut_key(key: &str) -> bool {
    if key.is_empty() || key.len() > 64 {
        return false;
    }
    let mut parts = key.split('+');
    let Some(main) = parts.next_back() else {
        return false;
    };
    if main.is_empty() || !main.chars().all(|c| c.is_ascii_alphanumeric()) {
        return false;
    }
    let mut seen = BTreeSet::new();
    for modifier in parts {
        let modifier = modifier.to_ascii_lowercase();
        if !matches!(
            modifier.as_str(),
            "cmd" | "command" | "ctrl" | "control" | "alt" | "option" | "shift" | "super"
        ) {
            return false;
        }
        if !seen.insert(modifier) {
            return false;
        }
    }
    true
}

/// 图片 `src` 的形状校验：只允许 `plugin:` 与 `file:` 两种前缀。
///
/// 这里**不做**文件系统判断（协议 crate 不碰 IO）：`file:` 的真实性由宿主在
/// 渲染时按授权目录解析，解析失败渲染占位卡。
fn check_image_src(src: &str) -> Result<(), ViewError> {
    if src.is_empty() || src.len() > MAX_IMAGE_SRC_LEN {
        return Err(invalid("image", "src 长度非法"));
    }
    if src.chars().any(|c| c == '\0' || c == '\n' || c == '\r') {
        return Err(invalid("image", "src 含非法字符"));
    }
    let Some((scheme, rest)) = src.split_once(':') else {
        return Err(invalid("image", "src 必须以 plugin: 或 file: 开头"));
    };
    if !matches!(scheme, "plugin" | "file") || rest.is_empty() {
        return Err(invalid("image", "src 必须以 plugin: 或 file: 开头"));
    }
    Ok(())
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
    check_optional_text("tree", node.badge.as_deref(), 64)?;
    if node.actions.len() > MAX_TREE_ACTIONS {
        return Err(invalid(
            "tree",
            format!("行尾操作超过 {MAX_TREE_ACTIONS} 个"),
        ));
    }
    let mut action_ids = BTreeSet::new();
    for action in &node.actions {
        if action.id.trim().is_empty() || !action_ids.insert(action.id.as_str()) {
            return Err(invalid(
                "tree",
                format!("行尾操作 id 非法或重复：`{}`", action.id),
            ));
        }
        check_icon("tree", &action.icon)?;
        check_optional_text("tree", action.tooltip.as_deref(), 64)?;
    }
    if node.context_menu.len() > MAX_CONTEXT_MENU_ITEMS {
        return Err(invalid(
            "tree",
            format!("节点右键菜单超过 {MAX_CONTEXT_MENU_ITEMS} 项"),
        ));
    }
    let mut menu_ids = BTreeSet::new();
    for item in &node.context_menu {
        check_id("tree", &item.id, &mut menu_ids)?;
        check_text("tree", &item.label, 128)?;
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
    /// 增量补丁引用的节点不存在（或该节点没有 id，无法定位）。
    #[error("补丁引用的节点不存在或没有 id：`{0}`")]
    PatchNodeNotFound(String),
    /// 增量补丁与目标节点类型不匹配。
    #[error("补丁 `{op}` 不能作用于 {node} 节点")]
    PatchTypeMismatch {
        /// 操作名（`replace_node` / `append_text` / …）。
        op: &'static str,
        /// 目标节点类型。
        node: &'static str,
    },
    /// 增量补丁的插入下标越界。
    #[error("补丁插入下标越界：{index}（当前子节点数 {len}）")]
    PatchIndexOutOfBounds {
        /// 请求的下标。
        index: usize,
        /// 当前子节点数。
        len: usize,
    },
    /// 增量补丁试图删除根节点。
    #[error("补丁不允许删除根节点")]
    PatchCannotRemoveRoot,
    /// 增量补丁追加文本后超过上限。
    #[error("追加文本后超过 {MAX_TEXT_LEN} 字符上限")]
    PatchTextTooLong,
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
            justify: StackJustify::Start,
            fill: false,
            children: vec![
                ViewNode::HStack {
                    gap: Spacing::Sm,
                    align: StackAlign::Center,
                    justify: StackJustify::Between,
                    wrap: true,
                    fill: false,
                    children: vec![
                        ViewNode::Icon {
                            name: "book-open".to_string(),
                            size: 18.0,
                            tone: ColorToken::Primary,
                        },
                        ViewNode::Text {
                            id: None,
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
                        justify: StackJustify::Start,
                        fill: false,
                        children: vec![
                            ViewNode::Button {
                                id: "create".to_string(),
                                label: "新建文档".to_string(),
                                style: ButtonStyle::Primary,
                                disabled: false,
                                icon: Some("plus".to_string()),
                                tooltip: None,
                                loading: false,
                                size: ControlSize::Md,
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
            justify: StackJustify::Start,
            fill: false,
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
                id: None,
                direction: SplitDirection::Horizontal,
                resizable: false,
                first: Box::new(ViewNode::text("a")),
                second: Box::new(ViewNode::text("b")),
                fill: false,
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
                fill: false,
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
                closable: false,
                dirty: false,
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
                badge: None,
                actions: Vec::new(),
                context_menu: Vec::new(),
                children: vec![TreeNode {
                    id: "root".to_string(),
                    label: "重复".to_string(),
                    icon: None,
                    expanded: false,
                    badge: None,
                    actions: Vec::new(),
                    context_menu: Vec::new(),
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
            badge: None,
            actions: Vec::new(),
            context_menu: Vec::new(),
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
            shortcuts: Vec::new(),
            sidebar: Some(Box::new(ViewNode::vstack(vec![ViewNode::button(
                "search", "搜索",
            )]))),
            drop_target: None,
            fill_viewport: false,
            padding: None,
            sidebar_width: None,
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
            shortcuts: Vec::new(),
            sidebar: None,
            drop_target: None,
            fill_viewport: false,
            padding: None,
            sidebar_width: None,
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
            shortcuts: Vec::new(),
            sidebar: Some(Box::new(ViewNode::button("same", "A"))),
            drop_target: None,
            fill_viewport: false,
            padding: None,
            sidebar_width: None,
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
            shortcuts: Vec::new(),
            drop_target: None,
            fill_viewport: false,
            padding: None,
            sidebar_width: None,
            sidebar: Some(Box::new(ViewNode::Page {
                shortcuts: Vec::new(),
                sidebar: None,
                drop_target: None,
                fill_viewport: false,
                padding: None,
                sidebar_width: None,
                content: Box::new(ViewNode::text("内层")),
            })),
            content: Box::new(ViewNode::text("外层")),
        };
        assert!(nested.validate().is_err());

        // 深层嵌套（藏在 Card 里）同样被拒绝。
        let deep = ViewNode::Page {
            shortcuts: Vec::new(),
            sidebar: None,
            drop_target: None,
            fill_viewport: false,
            padding: None,
            sidebar_width: None,
            content: Box::new(ViewNode::Card {
                title: None,
                child: Box::new(ViewNode::Page {
                    shortcuts: Vec::new(),
                    sidebar: None,
                    drop_target: None,
                    fill_viewport: false,
                    padding: None,
                    sidebar_width: None,
                    content: Box::new(ViewNode::text("内层")),
                }),
            }),
        };
        assert!(deep.validate().is_err());
    }

    #[test]
    fn drop_fields_default_off_and_roundtrip() -> Result<(), serde_json::Error> {
        // 旧 JSON（没有 accept_drops / drop_target 键）必须落到旧语义。
        let legacy: ViewNode = serde_json::from_str(
            r#"{"type":"box","padding":"md","child":{"type":"text","content":"x"}}"#,
        )?;
        let ViewNode::Box {
            accept_drops, id, ..
        } = &legacy
        else {
            panic!("必须是 box");
        };
        assert!(!accept_drops, "旧 JSON 缺 accept_drops 时默认不接收拖放");
        assert!(id.is_none());
        legacy
            .validate()
            .unwrap_or_else(|error| panic!("旧 JSON 必须仍然合法：{error}"));

        // 页面：没有 drop_target 时整页不接收。
        let page: ViewNode =
            serde_json::from_str(r#"{"type":"page","content":{"type":"text","content":"x"}}"#)?;
        let ViewNode::Page { drop_target, .. } = &page else {
            panic!("必须是 page");
        };
        assert!(drop_target.is_none());
        page.validate()
            .unwrap_or_else(|error| panic!("旧 page 必须合法：{error}"));

        // MentionInput：缺字段时默认接收（聊天框拖文件 = 加附件）。
        let mention: ViewNode =
            serde_json::from_str(r#"{"type":"mention_input","id":"composer","value":""}"#)?;
        let ViewNode::MentionInput { accept_drops, .. } = &mention else {
            panic!("必须是 mention_input");
        };
        assert!(*accept_drops, "MentionInput 默认接收拖放");
        mention
            .validate()
            .unwrap_or_else(|error| panic!("mention_input 必须合法：{error}"));
        Ok(())
    }

    #[test]
    fn drop_targets_need_ids_and_share_the_id_space() {
        // 无 id 的容器不能接收拖放：事件没有接收方。
        let anonymous = ViewNode::Box {
            context_menu: Vec::new(),
            id: None,
            padding: Spacing::Sm,
            radius: Default::default(),
            background: None,
            border: None,
            max_width: None,
            width: None,
            max_height: None,
            fill: false,
            clickable: false,
            accept_drops: true,
            child: Box::new(ViewNode::text("内容")),
        };
        let error = anonymous
            .validate()
            .err()
            .unwrap_or_else(|| panic!("必须被拒绝"));
        assert!(
            error.to_string().contains("必须提供 id"),
            "错误信息应指向缺失的 id：{error}"
        );

        let named = ViewNode::Box {
            context_menu: Vec::new(),
            id: Some("drop".to_string()),
            padding: Spacing::Sm,
            radius: Default::default(),
            background: None,
            border: None,
            max_width: None,
            width: None,
            max_height: None,
            fill: false,
            clickable: false,
            accept_drops: true,
            child: Box::new(ViewNode::text("内容")),
        };
        named
            .validate()
            .unwrap_or_else(|error| panic!("有 id 的拖放容器必须合法：{error}"));

        // 页面级 drop_target 与树内节点重名 → 拒绝（事件来源无法区分）。
        let clash = ViewNode::Page {
            sidebar: None,
            shortcuts: Vec::new(),
            drop_target: Some("dup".to_string()),
            fill_viewport: false,
            padding: None,
            sidebar_width: None,
            content: Box::new(ViewNode::Box {
                context_menu: Vec::new(),
                id: Some("dup".to_string()),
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
            }),
        };
        assert!(clash.validate().is_err(), "重名必须被拒绝");

        // 非法 drop_target（含空格）→ 拒绝。
        let bad = ViewNode::Page {
            sidebar: None,
            shortcuts: Vec::new(),
            drop_target: Some("has space".to_string()),
            fill_viewport: false,
            padding: None,
            sidebar_width: None,
            content: Box::new(ViewNode::text("内容")),
        };
        assert!(bad.validate().is_err());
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

    fn v2_layout_nodes() -> Vec<ViewNode> {
        vec![
            ViewNode::VStack {
                gap: Spacing::Lg,
                align: StackAlign::Center,
                justify: StackJustify::Between,
                fill: false,
                children: vec![
                    ViewNode::Spacer,
                    ViewNode::Grid {
                        columns: 3,
                        gap: Spacing::Sm,
                        children: vec![ViewNode::text("a"), ViewNode::text("b")],
                    },
                    ViewNode::Box {
                        context_menu: Vec::new(),
                        id: Some("hero".to_string()),
                        padding: Spacing::Lg,
                        radius: RadiusToken::Lg,
                        background: Some(ColorToken::Surface),
                        border: Some(ColorToken::Border),
                        max_width: Some(720.0),
                        width: None,
                        max_height: None,
                        fill: false,
                        clickable: true,
                        accept_drops: false,
                        child: Box::new(ViewNode::text("内容")),
                    },
                ],
            },
            ViewNode::HStack {
                gap: Spacing::Xs,
                align: StackAlign::Center,
                justify: StackJustify::End,
                wrap: true,
                fill: false,
                children: vec![
                    ViewNode::Badge {
                        label: "标签".to_string(),
                        tone: ColorToken::Accent,
                    },
                    ViewNode::Spacer,
                ],
            },
        ]
    }

    fn v2_component_nodes() -> Vec<ViewNode> {
        vec![
            ViewNode::Checkbox {
                id: "opt".to_string(),
                label: "启用".to_string(),
                checked: true,
                disabled: false,
            },
            ViewNode::Select {
                id: "mode".to_string(),
                label: Some("模式".to_string()),
                placeholder: Some("请选择".to_string()),
                options: vec![
                    SelectOption {
                        value: "a".to_string(),
                        label: "A".to_string(),
                    },
                    SelectOption {
                        value: "b".to_string(),
                        label: "B".to_string(),
                    },
                ],
                selected: Some("b".to_string()),
                compact: false,
                prefix: None,
                disabled: false,
            },
            ViewNode::Slider {
                id: "level".to_string(),
                label: "级别".to_string(),
                value: 3.0,
                min: 0.0,
                max: 10.0,
                step: 0.5,
            },
            ViewNode::Breadcrumb {
                id: "crumbs".to_string(),
                items: vec![
                    BreadcrumbItem {
                        id: "home".to_string(),
                        label: "首页".to_string(),
                    },
                    BreadcrumbItem {
                        id: "docs".to_string(),
                        label: "文档".to_string(),
                    },
                ],
            },
            ViewNode::Alert {
                title: "注意".to_string(),
                description: Some("保存前请检查".to_string()),
                tone: ColorToken::Warning,
            },
            ViewNode::Avatar {
                name: "星音".to_string(),
                size: 40.0,
            },
            ViewNode::Skeleton {
                width: None,
                height: 16.0,
                radius: RadiusToken::Sm,
            },
            ViewNode::Table {
                headers: vec!["名称".to_string(), "数量".to_string()],
                rows: vec![
                    vec!["a".to_string(), "1".to_string()],
                    vec!["b".to_string(), "2".to_string()],
                ],
            },
            ViewNode::Accordion {
                id: "faq".to_string(),
                items: vec![AccordionItem {
                    id: "q1".to_string(),
                    title: "问题".to_string(),
                    expanded: true,
                    content: Box::new(ViewNode::text("答案")),
                }],
            },
            ViewNode::Pagination {
                id: "pages".to_string(),
                page: 2,
                page_count: 5,
            },
            ViewNode::Modal {
                id: "confirm".to_string(),
                open: true,
                title: "确认".to_string(),
                child: Box::new(ViewNode::text("正文")),
            },
            ViewNode::Transition {
                key: "detail-a".to_string(),
                kind: TransitionKind::Forward,
                child: Box::new(ViewNode::text("详情")),
            },
            ViewNode::Presence {
                id: "toast".to_string(),
                visible: true,
                child: Box::new(ViewNode::text("已保存")),
            },
        ]
    }

    #[test]
    fn v2_nodes_roundtrip_and_validate() -> Result<(), Box<dyn std::error::Error>> {
        let mut nodes = v2_layout_nodes();
        nodes.extend(v2_component_nodes());
        for node in nodes {
            node.validate()?;
            let json = serde_json::to_string(&node)?;
            let decoded: ViewNode = serde_json::from_str(&json)?;
            assert_eq!(decoded, node);
            assert!(json.contains("\"type\""));
            assert!(!node.kind().is_empty());
        }
        Ok(())
    }

    #[test]
    fn v2_kind_names_are_stable() {
        let names: Vec<&str> = v2_component_nodes().iter().map(ViewNode::kind).collect();
        assert_eq!(
            names,
            [
                "checkbox",
                "select",
                "slider",
                "breadcrumb",
                "alert",
                "avatar",
                "skeleton",
                "table",
                "accordion",
                "pagination",
                "modal",
                "transition",
                "presence",
            ]
        );
        assert_eq!(v2_layout_nodes()[0].kind(), "v_stack");
    }

    #[test]
    fn legacy_v1_json_without_new_fields_still_deserializes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let legacy = r#"{
            "type": "v_stack",
            "gap": "lg",
            "align": "stretch",
            "children": [
                {"type": "h_stack", "gap": "sm", "align": "center", "children": []},
                {"type": "button", "id": "go", "label": "开始", "style": "primary", "disabled": false}
            ]
        }"#;
        let node: ViewNode = serde_json::from_str(legacy)?;
        node.validate()?;
        let ViewNode::VStack {
            justify, children, ..
        } = &node
        else {
            panic!("旧 JSON 必须反序列化成 v_stack");
        };
        assert_eq!(*justify, StackJustify::Start);
        let ViewNode::HStack { justify, wrap, .. } = &children[0] else {
            panic!("第二个子节点必须是 h_stack");
        };
        assert_eq!(*justify, StackJustify::Start);
        assert!(!*wrap);
        let ViewNode::Button {
            icon,
            tooltip,
            loading,
            size,
            ..
        } = &children[1]
        else {
            panic!("第三个子节点必须是 button");
        };
        assert!(icon.is_none());
        assert!(tooltip.is_none());
        assert!(!*loading);
        assert_eq!(*size, ControlSize::Md);
        Ok(())
    }

    #[test]
    fn button_allows_icon_only_but_rejects_empty_label_and_icon() {
        let icon_only = ViewNode::Button {
            id: "refresh".to_string(),
            label: String::new(),
            style: ButtonStyle::Ghost,
            disabled: false,
            icon: Some("refresh-cw".to_string()),
            tooltip: Some("刷新".to_string()),
            loading: false,
            size: ControlSize::Sm,
        };
        icon_only
            .validate()
            .unwrap_or_else(|error| panic!("纯图标按钮必须合法：{error}"));

        let empty = ViewNode::Button {
            id: "empty".to_string(),
            label: "   ".to_string(),
            style: ButtonStyle::Secondary,
            disabled: false,
            icon: None,
            tooltip: None,
            loading: false,
            size: ControlSize::Md,
        };
        assert!(empty.validate().is_err());

        let bad_icon = ViewNode::Button {
            id: "bad".to_string(),
            label: "坏".to_string(),
            style: ButtonStyle::Secondary,
            disabled: false,
            icon: Some("Refresh CW".to_string()),
            tooltip: None,
            loading: false,
            size: ControlSize::Md,
        };
        assert!(bad_icon.validate().is_err());

        let long_tooltip = ViewNode::Button {
            id: "long".to_string(),
            label: "长".to_string(),
            style: ButtonStyle::Secondary,
            disabled: false,
            icon: None,
            tooltip: Some("提".repeat(257)),
            loading: false,
            size: ControlSize::Md,
        };
        assert!(long_tooltip.validate().is_err());
    }

    #[test]
    fn clickable_box_requires_a_unique_id() {
        let boxed = |id: Option<&str>, clickable: bool| ViewNode::Box {
            context_menu: Vec::new(),
            id: id.map(str::to_string),
            padding: Spacing::Sm,
            radius: RadiusToken::Md,
            background: Some(ColorToken::Primary),
            border: None,
            max_width: None,
            width: None,
            max_height: None,
            fill: false,
            clickable,
            accept_drops: false,
            child: Box::new(ViewNode::text("底托")),
        };

        assert!(boxed(None, true).validate().is_err());
        assert!(boxed(None, false).validate().is_ok());
        assert!(boxed(Some("tile"), false).validate().is_ok());

        let duplicate = ViewNode::vstack(vec![
            boxed(Some("tile"), true),
            ViewNode::button("tile", "同 id 按钮"),
        ]);
        assert!(matches!(
            duplicate.validate(),
            Err(ViewError::DuplicateId(id)) if id == "tile"
        ));
    }

    #[test]
    fn layout_bounds_are_enforced() {
        let grid = |columns: u8| ViewNode::Grid {
            columns,
            gap: Spacing::Sm,
            children: vec![ViewNode::text("x")],
        };
        for columns in [0, MAX_GRID_COLUMNS + 1] {
            assert!(grid(columns).validate().is_err(), "columns={columns}");
        }
        assert!(grid(1).validate().is_ok());
        assert!(grid(MAX_GRID_COLUMNS).validate().is_ok());

        let crowded = ViewNode::Grid {
            columns: 2,
            gap: Spacing::Sm,
            children: (0..=MAX_GRID_CHILDREN)
                .map(|index| ViewNode::text(format!("{index}")))
                .collect(),
        };
        assert!(crowded.validate().is_err());

        let sized = |max_width: Option<f32>| ViewNode::Box {
            context_menu: Vec::new(),
            id: None,
            padding: Spacing::None,
            radius: RadiusToken::None,
            background: None,
            border: None,
            max_width,
            width: None,
            max_height: None,
            fill: false,
            clickable: false,
            accept_drops: false,
            child: Box::new(ViewNode::text("栏")),
        };
        for max_width in [Some(0.0), Some(-8.0), Some(f32::NAN), Some(f32::INFINITY)] {
            assert!(sized(max_width).validate().is_err(), "{max_width:?}");
        }
        assert!(sized(Some(MAX_LAYOUT_DIMENSION + 1.0)).validate().is_err());
        assert!(sized(Some(MAX_LAYOUT_DIMENSION)).validate().is_ok());
        assert!(sized(None).validate().is_ok());
    }

    #[test]
    fn form_component_bounds_are_enforced() {
        let checkbox = |id: &str| ViewNode::Checkbox {
            id: id.to_string(),
            label: "选项".to_string(),
            checked: false,
            disabled: false,
        };
        assert!(checkbox("bad id").validate().is_err());

        let select = |options: Vec<SelectOption>, selected: Option<&str>| ViewNode::Select {
            id: "mode".to_string(),
            label: None,
            placeholder: None,
            options,
            selected: selected.map(str::to_string),
            compact: false,
            prefix: None,
            disabled: false,
        };
        let option = |value: &str| SelectOption {
            value: value.to_string(),
            label: value.to_uppercase(),
        };
        assert!(select(Vec::new(), None).validate().is_err());
        assert!(select(vec![option("a")], Some("missing"))
            .validate()
            .is_err());
        assert!(select(vec![option("a"), option("a")], None)
            .validate()
            .is_err());
        assert!(select(vec![option("a")], Some("a")).validate().is_ok());
        let too_many = (0..=MAX_VIEW_SELECT_OPTIONS)
            .map(|index| option(&format!("v{index}")))
            .collect();
        assert!(select(too_many, None).validate().is_err());

        let slider = |value: f32, min: f32, max: f32, step: f32| ViewNode::Slider {
            id: "level".to_string(),
            label: "级别".to_string(),
            value,
            min,
            max,
            step,
        };
        assert!(slider(5.0, 0.0, 10.0, 1.0).validate().is_ok());
        assert!(slider(f32::NAN, 0.0, 10.0, 1.0).validate().is_err());
        assert!(slider(5.0, 10.0, 10.0, 1.0).validate().is_err());
        assert!(slider(5.0, 0.0, 10.0, 0.0).validate().is_err());
        assert!(slider(11.0, 0.0, 10.0, 1.0).validate().is_err());
        assert!(slider(-1.0, 0.0, 10.0, 1.0).validate().is_err());
    }

    #[test]
    fn navigation_component_bounds_are_enforced() {
        let crumb = |items: Vec<BreadcrumbItem>| ViewNode::Breadcrumb {
            id: "crumbs".to_string(),
            items,
        };
        let item = |id: &str| BreadcrumbItem {
            id: id.to_string(),
            label: id.to_string(),
        };
        assert!(crumb(Vec::new()).validate().is_err());
        assert!(crumb(vec![item("a"), item("a")]).validate().is_err());
        assert!(crumb(vec![item("a"), item("b")]).validate().is_ok());
        let too_many: Vec<BreadcrumbItem> = (0..=MAX_BREADCRUMB_ITEMS)
            .map(|index| item(&format!("c{index}")))
            .collect();
        assert!(crumb(too_many).validate().is_err());

        let pagination = |page: u32, page_count: u32| ViewNode::Pagination {
            id: "pages".to_string(),
            page,
            page_count,
        };
        assert!(pagination(1, 1).validate().is_ok());
        assert!(pagination(0, 1).validate().is_err());
        assert!(pagination(1, 0).validate().is_err());
        assert!(pagination(6, 5).validate().is_err());
        assert!(pagination(1, MAX_PAGINATION_PAGES + 1).validate().is_err());

        let accordion = |items: Vec<AccordionItem>| ViewNode::Accordion {
            id: "faq".to_string(),
            items,
        };
        let entry = |id: &str| AccordionItem {
            id: id.to_string(),
            title: id.to_string(),
            expanded: false,
            content: Box::new(ViewNode::text("内容")),
        };
        assert!(accordion(Vec::new()).validate().is_err());
        assert!(accordion(vec![entry("a"), entry("a")]).validate().is_err());
        assert!(accordion(vec![entry("a"), entry("b")]).validate().is_ok());
        let too_many: Vec<AccordionItem> = (0..=MAX_ACCORDION_ITEMS)
            .map(|index| entry(&format!("i{index}")))
            .collect();
        assert!(accordion(too_many).validate().is_err());
    }

    #[test]
    fn display_component_bounds_are_enforced() {
        let avatar = |size: f32| ViewNode::Avatar {
            name: "星音".to_string(),
            size,
        };
        assert!(avatar(32.0).validate().is_ok());
        assert!(avatar(0.0).validate().is_err());
        assert!(avatar(MAX_AVATAR_SIZE + 1.0).validate().is_err());

        let skeleton = |width: Option<f32>, height: f32| ViewNode::Skeleton {
            width,
            height,
            radius: RadiusToken::Sm,
        };
        assert!(skeleton(None, 12.0).validate().is_ok());
        assert!(skeleton(Some(120.0), 12.0).validate().is_ok());
        assert!(skeleton(Some(0.0), 12.0).validate().is_err());
        assert!(skeleton(None, 0.0).validate().is_err());
        assert!(skeleton(None, MAX_LAYOUT_DIMENSION + 1.0)
            .validate()
            .is_err());

        let table =
            |headers: Vec<String>, rows: Vec<Vec<String>>| ViewNode::Table { headers, rows };
        assert!(table(Vec::new(), Vec::new()).validate().is_err());
        assert!(table(vec!["A".to_string()], vec![vec!["1".to_string()]])
            .validate()
            .is_ok());
        assert!(table(
            vec!["A".to_string()],
            vec![vec!["1".to_string(), "2".to_string()]]
        )
        .validate()
        .is_err());
        let too_wide: Vec<String> = (0..=MAX_TABLE_COLUMNS)
            .map(|index| format!("H{index}"))
            .collect();
        assert!(table(too_wide.clone(), Vec::new()).validate().is_err());
        let too_tall: Vec<Vec<String>> = (0..=MAX_TABLE_ROWS)
            .map(|index| vec![format!("{index}")])
            .collect();
        assert!(table(vec!["A".to_string()], too_tall).validate().is_err());
    }

    #[test]
    fn motion_and_modal_nodes_are_validated() {
        let transition = |key: &str| ViewNode::Transition {
            key: key.to_string(),
            kind: TransitionKind::Fade,
            child: Box::new(ViewNode::text("内容")),
        };
        assert!(transition("detail-a").validate().is_ok());
        assert!(transition("").validate().is_err());
        assert!(transition("bad key").validate().is_err());
        assert!(transition(&"k".repeat(MAX_NODE_ID_LEN + 1))
            .validate()
            .is_err());

        let presence = |id: &str, visible: bool| ViewNode::Presence {
            id: id.to_string(),
            visible,
            child: Box::new(ViewNode::text("提示")),
        };
        assert!(presence("toast", true).validate().is_ok());
        assert!(presence("bad id", true).validate().is_err());
        let duplicate = ViewNode::vstack(vec![presence("toast", true), presence("toast", false)]);
        assert!(matches!(
            duplicate.validate(),
            Err(ViewError::DuplicateId(id)) if id == "toast"
        ));

        let modal = |id: &str, title: &str| ViewNode::Modal {
            id: id.to_string(),
            open: true,
            title: title.to_string(),
            child: Box::new(ViewNode::text("正文")),
        };
        assert!(modal("confirm", "确认").validate().is_ok());
        assert!(modal("bad id", "确认").validate().is_err());
        assert!(modal("confirm", &"标".repeat(257)).validate().is_err());
    }

    #[test]
    fn interactivity_reflects_node_semantics() {
        let boxed = |clickable: bool| ViewNode::Box {
            context_menu: Vec::new(),
            id: clickable.then(|| "tile".to_string()),
            padding: Spacing::Sm,
            radius: RadiusToken::Md,
            background: None,
            border: None,
            max_width: None,
            width: None,
            max_height: None,
            fill: false,
            clickable,
            accept_drops: false,
            child: Box::new(ViewNode::text("内容")),
        };
        assert!(boxed(true).is_interactive());
        assert!(!boxed(false).is_interactive());
        assert!(!ViewNode::Spacer.is_interactive());
        assert!(ViewNode::Checkbox {
            id: "c".to_string(),
            label: "选项".to_string(),
            checked: false,
            disabled: false,
        }
        .is_interactive());
        assert!(!ViewNode::Alert {
            title: "提示".to_string(),
            description: None,
            tone: ColorToken::Primary,
        }
        .is_interactive());
        assert!(ViewNode::Pagination {
            id: "p".to_string(),
            page: 1,
            page_count: 2,
        }
        .is_interactive());
    }

    #[test]
    fn radius_and_control_size_scale_is_stable() {
        assert_eq!(RadiusToken::None.value(), 0.0);
        assert!(RadiusToken::Sm.value() < RadiusToken::Md.value());
        assert!(RadiusToken::Md.value() < RadiusToken::Lg.value());
        assert!(RadiusToken::Full.value() >= MAX_AVATAR_SIZE);
        // 与宿主 gpui-component 按钮的实际高度一致：Small=24、Medium=32、
        // Large=32（只放大内边距）。`melody-app` 侧有逐项对齐测试。
        assert_eq!(ControlSize::Sm.height(), 24.0);
        assert_eq!(ControlSize::Md.height(), 32.0);
        assert_eq!(ControlSize::Lg.height(), 32.0);
        assert!(ControlSize::Sm.height() < ControlSize::Md.height());
        for radius in [
            RadiusToken::None,
            RadiusToken::Sm,
            RadiusToken::Md,
            RadiusToken::Lg,
            RadiusToken::Full,
        ] {
            let json = serde_json::to_string(&radius).unwrap_or_default();
            let decoded: RadiusToken = serde_json::from_str(&json).unwrap_or_default();
            assert_eq!(decoded, radius);
        }
        for size in [ControlSize::Sm, ControlSize::Md, ControlSize::Lg] {
            let json = serde_json::to_string(&size).unwrap_or_default();
            let decoded: ControlSize = serde_json::from_str(&json).unwrap_or_default();
            assert_eq!(decoded, size);
        }
    }

    fn v3_nodes() -> Vec<ViewNode> {
        vec![
            ViewNode::Split {
                id: Some("main-split".to_string()),
                direction: SplitDirection::Vertical,
                resizable: true,
                first: Box::new(ViewNode::text("上")),
                second: Box::new(ViewNode::text("下")),
                fill: false,
                ratio: 0.6,
            },
            ViewNode::Tabs {
                id: "tabs".to_string(),
                tabs: vec![
                    TabSpec {
                        id: "a".to_string(),
                        label: "A".to_string(),
                        badge: None,
                        closable: true,
                        dirty: false,
                    },
                    TabSpec {
                        id: "b".to_string(),
                        label: "B".to_string(),
                        badge: Some("2".to_string()),
                        closable: false,
                        dirty: true,
                    },
                ],
                selected: Some("a".to_string()),
            },
            ViewNode::VirtualList {
                id: "messages".to_string(),
                stick_to_bottom: true,
                max_height: None,
                fill: false,
                children: vec![ViewNode::text("第一条"), ViewNode::text("第二条")],
            },
            ViewNode::MentionInput {
                id: "composer".to_string(),
                value: "hi @".to_string(),
                placeholder: Some("说点什么".to_string()),
                attachments: vec!["file:a.md".to_string(), "image:0".to_string()],
                suggestions: vec![
                    SelectOption {
                        value: "user:1".to_string(),
                        label: "星音".to_string(),
                    },
                    SelectOption {
                        value: "file:a.md".to_string(),
                        label: "a.md".to_string(),
                    },
                ],
                submit_on_enter: false,
                busy: true,
                fused: false,
                accept_drops: true,
            },
        ]
    }

    #[test]
    fn v3_nodes_roundtrip_and_validate() -> Result<(), Box<dyn std::error::Error>> {
        for node in v3_nodes() {
            node.validate()?;
            let json = serde_json::to_string(&node)?;
            let decoded: ViewNode = serde_json::from_str(&json)?;
            assert_eq!(decoded, node);
        }
        let names: Vec<&str> = v3_nodes().iter().map(ViewNode::kind).collect();
        assert_eq!(names, ["split", "tabs", "virtual_list", "mention_input"]);
        Ok(())
    }

    #[test]
    fn v3_defaults_and_legacy_json_still_deserialize() -> Result<(), Box<dyn std::error::Error>> {
        // 旧版 Split / TabSpec / Tabs JSON 里没有新字段，必须照旧解析。
        let legacy_split = r#"{
            "type": "split",
            "ratio": 0.3,
            "first": {"type": "text", "content": "a"},
            "second": {"type": "text", "content": "b"}
        }"#;
        let split: ViewNode = serde_json::from_str(legacy_split)?;
        split.validate()?;
        let ViewNode::Split {
            id,
            direction,
            resizable,
            ratio,
            ..
        } = &split
        else {
            panic!("旧 JSON 必须反序列化成 split");
        };
        assert!(id.is_none());
        assert_eq!(*direction, SplitDirection::Horizontal);
        assert!(!*resizable);
        assert_eq!(*ratio, 0.3);
        assert!(!split.is_interactive(), "不可拖拽的旧分栏不产生事件");

        let legacy_tabs = r#"{
            "type": "tabs",
            "id": "tabs",
            "tabs": [{"id": "a", "label": "A"}],
            "selected": "a"
        }"#;
        let tabs: ViewNode = serde_json::from_str(legacy_tabs)?;
        tabs.validate()?;
        let ViewNode::Tabs { tabs, .. } = &tabs else {
            panic!("旧 JSON 必须反序列化成 tabs");
        };
        assert!(!tabs[0].closable);
        assert!(!tabs[0].dirty);

        // 缺省值也要在序列化里省略（不污染旧宿主的 diff）。
        let json = serde_json::to_string(&split)?;
        assert!(!json.contains("\"id\""), "None 不应序列化出 id");
        assert!(!json.contains("\"resizable\"") || json.contains("\"resizable\":false"));
        Ok(())
    }

    #[test]
    fn split_resizable_requires_a_unique_id() {
        let split = |id: Option<&str>, resizable: bool, ratio: f32| ViewNode::Split {
            id: id.map(str::to_string),
            direction: SplitDirection::Horizontal,
            resizable,
            first: Box::new(ViewNode::text("左")),
            second: Box::new(ViewNode::text("右")),
            ratio,
            fill: false,
        };
        assert!(split(None, false, 0.5).validate().is_ok());
        assert!(split(Some("split"), false, 0.5).validate().is_ok());
        assert!(split(None, true, 0.5).validate().is_err());
        assert!(split(Some("split"), true, 0.5).validate().is_ok());
        assert!(split(Some("bad id"), true, 0.5).validate().is_err());
        // 可拖拽时 id 参与全局唯一性校验。
        let duplicate = ViewNode::vstack(vec![
            split(Some("split"), true, 0.5),
            ViewNode::button("split", "同名按钮"),
        ]);
        assert!(matches!(
            duplicate.validate(),
            Err(ViewError::DuplicateId(id)) if id == "split"
        ));
        for ratio in [0.0, 0.01, 0.96, 1.0, f32::NAN] {
            assert!(split(Some("split"), true, ratio).validate().is_err());
        }
        assert!(split(Some("split"), true, 0.05).validate().is_ok());
        assert!(split(Some("split"), true, 0.95).validate().is_ok());
    }

    #[test]
    fn virtual_list_and_mention_input_bounds_are_enforced() {
        let list = |count: usize| ViewNode::VirtualList {
            id: "messages".to_string(),
            stick_to_bottom: true,
            max_height: None,
            fill: false,
            children: (0..count)
                .map(|index| ViewNode::text(format!("{index}")))
                .collect(),
        };
        assert!(list(0).validate().is_ok());
        assert!(list(MAX_VIRTUAL_LIST_CHILDREN).validate().is_ok());
        assert!(list(MAX_VIRTUAL_LIST_CHILDREN + 1).validate().is_err());
        let duplicate_child = ViewNode::VirtualList {
            id: "messages".to_string(),
            stick_to_bottom: false,
            max_height: None,
            fill: false,
            children: vec![ViewNode::button("same", "A"), ViewNode::button("same", "B")],
        };
        assert!(matches!(
            duplicate_child.validate(),
            Err(ViewError::DuplicateId(_))
        ));

        let mention =
            |attachments: Vec<String>, suggestions: Vec<SelectOption>| ViewNode::MentionInput {
                id: "composer".to_string(),
                value: String::new(),
                placeholder: None,
                attachments,
                suggestions,
                submit_on_enter: true,
                busy: false,
                fused: false,
                accept_drops: true,
            };
        assert!(mention(Vec::new(), Vec::new()).validate().is_ok());
        assert!(mention(vec!["file:a.md".to_string()], Vec::new())
            .validate()
            .is_ok());
        assert!(mention(vec![String::new()], Vec::new()).validate().is_err());
        assert!(
            mention(vec!["x".repeat(MAX_MENTION_ATTACHMENT_LEN + 1)], Vec::new())
                .validate()
                .is_err()
        );
        let too_many: Vec<String> = (0..=MAX_MENTION_ATTACHMENTS)
            .map(|index| format!("file:{index}.md"))
            .collect();
        assert!(mention(too_many, Vec::new()).validate().is_err());

        let option = |value: &str| SelectOption {
            value: value.to_string(),
            label: value.to_uppercase(),
        };
        assert!(mention(Vec::new(), vec![option("user:1")])
            .validate()
            .is_ok());
        assert!(
            mention(Vec::new(), vec![option("user:1"), option("user:1")])
                .validate()
                .is_err()
        );
        assert!(mention(
            Vec::new(),
            vec![SelectOption {
                value: String::new(),
                label: "空".to_string(),
            }]
        )
        .validate()
        .is_err());
        let too_many_options: Vec<SelectOption> = (0..=MAX_VIEW_SELECT_OPTIONS)
            .map(|index| option(&format!("v{index}")))
            .collect();
        assert!(mention(Vec::new(), too_many_options).validate().is_err());

        // `submit_on_enter` 缺省为 true；显式 false 往返后不丢失。
        let defaulted: ViewNode =
            serde_json::from_str(r#"{"type":"mention_input","id":"composer","value":"hi"}"#)
                .unwrap_or_else(|error| panic!("旧 JSON 必须可解析：{error}"));
        let ViewNode::MentionInput {
            submit_on_enter,
            busy,
            attachments,
            ..
        } = &defaulted
        else {
            panic!("必须是 mention_input");
        };
        assert!(*submit_on_enter);
        assert!(!*busy);
        assert!(attachments.is_empty());
    }

    #[test]
    fn split_direction_and_tab_extension_roundtrip() -> Result<(), serde_json::Error> {
        for direction in [SplitDirection::Horizontal, SplitDirection::Vertical] {
            let json = serde_json::to_string(&direction)?;
            let decoded: SplitDirection = serde_json::from_str(&json)?;
            assert_eq!(decoded, direction);
        }
        assert_eq!(
            serde_json::to_string(&SplitDirection::Vertical)?,
            "\"vertical\""
        );

        let spec = TabSpec {
            id: "a".to_string(),
            label: "A".to_string(),
            badge: None,
            closable: true,
            dirty: true,
        };
        let json = serde_json::to_string(&spec)?;
        assert!(json.contains("\"closable\":true"));
        assert!(json.contains("\"dirty\":true"));
        assert_eq!(serde_json::from_str::<TabSpec>(&json)?, spec);

        let legacy: TabSpec = serde_json::from_str(r#"{"id":"a","label":"A"}"#)?;
        assert!(!legacy.closable);
        assert!(!legacy.dirty);
        Ok(())
    }
}

#[cfg(test)]
mod pl20_validation {
    use super::*;

    fn assert_invalid(node: ViewNode, needle: &str) {
        match node.validate() {
            Ok(()) => panic!("必须拒绝：{needle}"),
            Err(error) => {
                let text = error.to_string();
                assert!(text.contains(needle), "错误信息应包含 `{needle}`：{text}");
            }
        }
    }

    #[test]
    fn image_sources_are_restricted_to_two_schemes() {
        assert!(ViewNode::Image {
            id: None,
            src: "plugin:thumbs/a.png".to_string(),
            alt: None,
            width: Some(320.0),
            height: None,
            fit: ImageFit::Cover,
            radius: RadiusToken::Sm,
        }
        .validate()
        .is_ok());
        assert!(ViewNode::Image {
            id: None,
            src: "file:/tmp/a.png".to_string(),
            alt: Some("缩略图".to_string()),
            width: None,
            height: None,
            fit: ImageFit::Contain,
            radius: RadiusToken::Sm,
        }
        .validate()
        .is_ok());
        assert_invalid(
            ViewNode::Image {
                id: None,
                src: "https://example.com/a.png".to_string(),
                alt: None,
                width: None,
                height: None,
                fit: ImageFit::Contain,
                radius: RadiusToken::Sm,
            },
            "plugin: 或 file:",
        );
        assert_invalid(
            ViewNode::Image {
                id: None,
                src: "plugin:../escape.png".to_string(),
                alt: None,
                width: Some(0.0),
                height: None,
                fit: ImageFit::Contain,
                radius: RadiusToken::Sm,
            },
            "width",
        );
    }

    #[test]
    fn page_shortcuts_are_validated() {
        let page = |shortcuts: Vec<ShortcutSpec>| ViewNode::Page {
            sidebar: None,
            shortcuts,
            drop_target: None,
            fill_viewport: false,
            padding: None,
            sidebar_width: None,
            content: Box::new(ViewNode::text("正文")),
        };
        assert!(page(vec![ShortcutSpec {
            id: "clear".to_string(),
            key: "cmd+k".to_string(),
            label: Some("清屏".to_string()),
        }])
        .validate()
        .is_ok());
        assert_invalid(
            page(vec![ShortcutSpec {
                id: "clear".to_string(),
                key: "cmd+".to_string(),
                label: None,
            }]),
            "快捷键非法",
        );
        assert_invalid(
            page(vec![
                ShortcutSpec {
                    id: "a".to_string(),
                    key: "cmd+k".to_string(),
                    label: None,
                },
                ShortcutSpec {
                    id: "b".to_string(),
                    key: "CMD+K".to_string(),
                    label: None,
                },
            ]),
            "快捷键重复",
        );
    }

    #[test]
    fn context_menu_items_are_validated() {
        let boxed = |items: Vec<ContextMenuItem>| ViewNode::Box {
            id: Some("panel".to_string()),
            padding: Spacing::Sm,
            radius: RadiusToken::Sm,
            background: None,
            border: None,
            max_width: None,
            width: None,
            max_height: None,
            fill: false,
            clickable: false,
            context_menu: items,
            accept_drops: false,
            child: Box::new(ViewNode::text("内容")),
        };
        assert!(boxed(vec![ContextMenuItem {
            id: "copy".to_string(),
            label: "复制".to_string(),
            disabled: false,
        }])
        .validate()
        .is_ok());
        assert_invalid(
            boxed(vec![
                ContextMenuItem {
                    id: "copy".to_string(),
                    label: "复制".to_string(),
                    disabled: false,
                };
                MAX_CONTEXT_MENU_ITEMS + 1
            ]),
            "右键菜单超过",
        );
    }

    #[test]
    fn code_editor_limit_is_larger_than_textarea() {
        let value = "a".repeat(MAX_TEXT_LEN + 1);
        assert!(ViewNode::CodeEditor {
            id: "editor".to_string(),
            value: value.clone(),
            language: Some("rust".to_string()),
            read_only: false,
            rows: 20,
            line_numbers: true,
        }
        .validate()
        .is_ok());
        assert!(ViewNode::CodeEditor {
            id: "editor".to_string(),
            value: "a".repeat(MAX_CODE_EDITOR_LEN + 1),
            language: None,
            read_only: false,
            rows: 20,
            line_numbers: true,
        }
        .validate()
        .is_err());
        assert_invalid(
            ViewNode::CodeEditor {
                id: "editor".to_string(),
                value,
                language: None,
                read_only: false,
                rows: 0,
                line_numbers: true,
            },
            "rows",
        );
    }
    #[test]
    fn ide_layout_fields_roundtrip_and_validate() -> Result<(), serde_json::Error> {
        let page = ViewNode::Page {
            shortcuts: Vec::new(),
            sidebar: Some(Box::new(ViewNode::Scroll {
                fill: false,
                child: Box::new(ViewNode::text("树")),
            })),
            drop_target: None,
            fill_viewport: true,
            padding: Some(12.0),
            sidebar_width: Some(280.0),
            content: Box::new(ViewNode::VStack {
                gap: Spacing::Md,
                align: StackAlign::Stretch,
                justify: StackJustify::Start,
                fill: true,
                children: vec![ViewNode::text("正文")],
            }),
        };
        page.validate()
            .unwrap_or_else(|error| panic!("填充页面必须合法：{error}"));
        let json = serde_json::to_string(&page)?;
        assert!(json.contains("\"fill_viewport\":true"));
        assert_eq!(serde_json::from_str::<ViewNode>(&json)?, page);

        let mut widest = page.clone();
        if let ViewNode::Page { sidebar_width, .. } = &mut widest {
            *sidebar_width = Some(380.0);
        }
        widest
            .validate()
            .unwrap_or_else(|error| panic!("380px 侧栏应合法：{error}"));
        let mut too_wide = page.clone();
        if let ViewNode::Page { sidebar_width, .. } = &mut too_wide {
            *sidebar_width = Some(381.0);
        }
        assert!(too_wide.validate().is_err());
        let mut negative_padding = page.clone();
        if let ViewNode::Page { padding, .. } = &mut negative_padding {
            *padding = Some(-1.0);
        }
        assert!(negative_padding.validate().is_err());

        let zero_box = ViewNode::Box {
            id: None,
            padding: Spacing::None,
            radius: RadiusToken::None,
            background: None,
            border: None,
            max_width: None,
            width: Some(0.0),
            max_height: None,
            fill: false,
            clickable: false,
            context_menu: Vec::new(),
            accept_drops: false,
            child: Box::new(ViewNode::text("x")),
        };
        assert!(zero_box.validate().is_err());
        let zero_virtual = ViewNode::VirtualList {
            id: "log".to_string(),
            stick_to_bottom: false,
            max_height: Some(0.0),
            fill: false,
            children: vec![ViewNode::text("x")],
        };
        assert!(zero_virtual.validate().is_err());
        Ok(())
    }

    #[test]
    fn legacy_json_without_new_layout_fields_still_decodes() {
        let scroll: ViewNode =
            serde_json::from_str(r#"{"type":"scroll","child":{"type":"text","content":"x"}}"#)
                .unwrap_or_else(|error| panic!("旧 Scroll JSON 必须继续可读：{error}"));
        assert_eq!(
            scroll,
            ViewNode::Scroll {
                fill: false,
                child: Box::new(ViewNode::text("x")),
            }
        );

        let page: ViewNode =
            serde_json::from_str(r#"{"type":"page","content":{"type":"text","content":"x"}}"#)
                .unwrap_or_else(|error| panic!("旧 Page JSON 必须继续可读：{error}"));
        match page {
            ViewNode::Page {
                fill_viewport,
                padding,
                sidebar_width,
                sidebar,
                drop_target,
                ..
            } => {
                assert!(!fill_viewport);
                assert!(padding.is_none());
                assert!(sidebar_width.is_none());
                assert!(sidebar.is_none());
                assert!(drop_target.is_none());
            }
            other => panic!("期望 page，得到 {}", other.kind()),
        }

        let select: ViewNode = serde_json::from_str(
            r#"{"type":"select","id":"sort","options":[{"value":"asc","label":"升序"}]}"#,
        )
        .unwrap_or_else(|error| panic!("旧 Select JSON 必须继续可读：{error}"));
        match select {
            ViewNode::Select {
                compact, prefix, ..
            } => {
                assert!(!compact);
                assert!(prefix.is_none());
            }
            other => panic!("期望 select，得到 {}", other.kind()),
        }
    }

    #[test]
    fn tree_badges_actions_and_context_menu_validate() {
        let menu = vec![ContextMenuItem {
            id: "archive".to_string(),
            label: "归档".to_string(),
            disabled: false,
        }];
        let mut node = TreeNode {
            id: "dir".to_string(),
            label: "目录".to_string(),
            icon: None,
            badge: Some("12".to_string()),
            actions: vec![TreeAction {
                id: "pin".to_string(),
                icon: "pin".to_string(),
                tooltip: Some("置顶".to_string()),
            }],
            context_menu: menu,
            expanded: false,
            children: Vec::new(),
        };
        let tree = ViewNode::Tree {
            id: "tree".to_string(),
            nodes: vec![node.clone()],
            selected: None,
        };
        tree.validate()
            .unwrap_or_else(|error| panic!("徽标 + 行尾操作 + 节点菜单必须合法：{error}"));

        node.actions.push(TreeAction {
            id: "pin".to_string(),
            icon: "pin".to_string(),
            tooltip: None,
        });
        let duplicate = ViewNode::Tree {
            id: "tree".to_string(),
            nodes: vec![node.clone()],
            selected: None,
        };
        assert!(duplicate.validate().is_err(), "同一节点 action id 必须唯一");

        node.actions = vec![TreeAction {
            id: "pin".to_string(),
            icon: String::new(),
            tooltip: None,
        }];
        let empty_icon = ViewNode::Tree {
            id: "tree".to_string(),
            nodes: vec![node],
            selected: None,
        };
        assert!(empty_icon.validate().is_err(), "action icon 不能为空");
    }
}
