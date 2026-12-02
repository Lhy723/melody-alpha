//! 分层声明式 UI 渲染器：把 [`ViewNode`] 树渲染成原生 `gpui-kit` 组件。
//!
//! 三条硬约束：
//!
//! 1. **零硬编码色值**：插件的每个 [`ColorToken`] 都经 [`TokenPalette`] 映射到
//!    `cx.theme()` 的语义色，渲染器里不存在任何 Hex / RGB 字面量（有源码守卫单测）；
//! 2. **协议层校验先行**：[`ViewNode::validate`] 已经在协议 crate 里拒绝过深嵌套、
//!    重复 id、越界数值；渲染器只负责画，遇到未知 Widget 会降级成提示而不是 panic；
//! 3. **两个逃生口**：`ViewNode::Widget` 走宿主原生高阶组件（[`WidgetRegistry`]，
//!    首批 `markdown-preview` / `code-block`），`ViewNode::Canvas` 走 GPUI
//!    `canvas()` 硬件加速矢量绘制，并把命中的 `hit_id` 回传成
//!    [`UiEvent::CanvasClick`]。
//!
//! 渲染器本身无状态：输入框实体、事件回调与主题快照都由调用方通过
//! [`PluginInputHost`] / [`ViewRenderContext`] 注入，因此同一棵树可以同时被插件
//! 页面与设置页复用。

use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState, Textarea, TextareaState},
    progress::Progress,
    switch::Switch,
    tab::{Tab, TabBar},
    v_flex, ActiveTheme as _, Colorize as _, Disableable as _, Icon, Sizable as _,
};
use gpui_kit::prelude::{
    FluentBuilder as _, InteractiveElement as _, StatefulInteractiveElement as _,
};
use gpui_kit::*;
use melody_plugin_api::{
    canvas_click_event, ButtonStyle, ColorToken, DrawCmd, ListItem, Point as ApiPoint, Spacing,
    StackAlign, TextAlign, TextSize, TextWeight, TreeNode, UiEvent, ViewNode,
};

/// 画布点击的命中容差（逻辑像素）：细线也要点得中。
pub const CANVAS_HIT_TOLERANCE: f32 = 4.0;
/// Markdown 预览渲染的块数量上限（防止超大文档拖垮布局）。
pub const MAX_MARKDOWN_BLOCKS: usize = 512;
/// Markdown 预览单个代码块的行数上限。
pub const MAX_MARKDOWN_CODE_LINES: usize = 256;
/// 代码块最多渲染的行数（超出部分提示截断）。
pub const MAX_CODE_BLOCK_LINES: usize = 512;
/// 卡片圆角。
const CARD_RADIUS: Pixels = px(10.);
/// 控件圆角。
const CONTROL_RADIUS: Pixels = px(7.);
/// `ViewNode::Page` 兜底渲染时侧栏的固定宽度（真正的插件侧栏由壳层托管）。
const PAGE_SIDEBAR_WIDTH: Pixels = px(240.);

// ---------------------------------------------------------------------------
// ColorToken → 主题映射
// ---------------------------------------------------------------------------

/// 九个 [`ColorToken`] 到当前主题语义色的映射快照。
///
/// 快照在每次渲染时由 `cx.theme()` 生成，渲染器内部只读这一份，保证同一棵
/// 视图树里的所有颜色都来自同一次主题解析（不会「一半旧主题一半新主题」）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TokenPalette {
    /// 主前景色。
    pub foreground: Hsla,
    /// 次要前景色。
    pub muted: Hsla,
    /// 强调主色。
    pub primary: Hsla,
    /// 次级强调色。
    pub accent: Hsla,
    /// 边框 / 分割线。
    pub border: Hsla,
    /// 成功态。
    pub success: Hsla,
    /// 警告态。
    pub warning: Hsla,
    /// 危险态。
    pub danger: Hsla,
    /// 卡片 / 面板背景。
    pub surface: Hsla,
}

impl TokenPalette {
    /// 从组件库主题生成映射快照。
    pub fn from_theme(theme: &gpui_kit::component::Theme) -> Self {
        Self {
            foreground: theme.foreground,
            muted: theme.muted_foreground,
            primary: theme.primary,
            // `accent` 是强调色的淡色背景，画布填充需要同级别可辨的实色，
            // 因此次级强调映射到主题的信息色（同一套语义色板里唯一的另一抹蓝）。
            accent: theme.info,
            border: theme.border,
            success: theme.success,
            warning: theme.warning,
            danger: theme.danger,
            surface: theme.muted,
        }
    }

    /// 解析一个语义 Token。
    pub fn color(&self, token: ColorToken) -> Hsla {
        match token {
            ColorToken::Foreground => self.foreground,
            ColorToken::Muted => self.muted,
            ColorToken::Primary => self.primary,
            ColorToken::Accent => self.accent,
            ColorToken::Border => self.border,
            ColorToken::Success => self.success,
            ColorToken::Warning => self.warning,
            ColorToken::Danger => self.danger,
            ColorToken::Surface => self.surface,
        }
    }
}

/// [`ColorToken`] 的便捷映射入口。
pub fn token_color(token: ColorToken, palette: &TokenPalette) -> Hsla {
    palette.color(token)
}

// ---------------------------------------------------------------------------
// 图标名映射
// ---------------------------------------------------------------------------

/// 把插件清单里的语义图标名映射到 `gpui-kit` 图标。
///
/// 未知名字一律回退到 `Puzzle`：插件写错图标名只会少一点辨识度，不会白屏。
pub fn icon_for_name(name: &str) -> IconName {
    match name {
        "book-open" => IconName::BookOpen,
        "book" => IconName::Book,
        "code" => IconName::Code,
        "terminal" => IconName::SquareTerminal,
        "file-text" => IconName::FileText,
        "notebook" => IconName::NotebookPen,
        "bot" => IconName::Bot,
        "scroll-text" => IconName::ScrollText,
        "sparkles" => IconName::Sparkles,
        "database" => IconName::Database,
        "globe" => IconName::Globe,
        "image" => IconName::Image,
        "music" => IconName::Music,
        "settings" => IconName::Settings,
        "search" => IconName::Search,
        "star" => IconName::Star,
        "wrench" => IconName::Wrench,
        "triangle-alert" => IconName::TriangleAlert,
        "circle-check" => IconName::CircleCheck,
        "clock" => IconName::Clock,
        "folder" => IconName::Folder,
        "folder-open" => IconName::FolderOpen,
        "cpu" => IconName::Cpu,
        "layers" => IconName::Layers,
        "bell" => IconName::Bell,
        "palette" => IconName::Palette,
        "user" => IconName::User,
        _ => IconName::Puzzle,
    }
}

// ---------------------------------------------------------------------------
// 原生高阶组件槽
// ---------------------------------------------------------------------------

/// 内置高阶组件类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum WidgetKind {
    /// 原生 Markdown 预览。
    MarkdownPreview,
    /// 等宽代码块 + 复制按钮。
    CodeBlock,
}

impl WidgetKind {
    /// 协议里的 `kind` 字符串。
    pub fn id(self) -> &'static str {
        match self {
            Self::MarkdownPreview => "markdown-preview",
            Self::CodeBlock => "code-block",
        }
    }

    /// 展示名。
    pub fn title(self) -> &'static str {
        match self {
            Self::MarkdownPreview => "Markdown 预览",
            Self::CodeBlock => "代码块",
        }
    }

    /// 从协议字符串解析。
    pub fn from_id(id: &str) -> Option<Self> {
        [Self::MarkdownPreview, Self::CodeBlock]
            .into_iter()
            .find(|kind| kind.id() == id)
    }
}

/// 一个高阶组件槽的声明。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WidgetEntry {
    /// 组件类型。
    pub kind: WidgetKind,
    /// 展示名。
    pub title: &'static str,
    /// 一句话说明。
    pub description: &'static str,
    /// 必填 props。
    pub required_props: &'static [&'static str],
    /// 可选 props。
    pub optional_props: &'static [&'static str],
}

/// 宿主原生高阶组件注册表。
///
/// 注册表是「插件可以请求哪些原生组件」的唯一真源：渲染器只认识注册表里的
/// `kind`，插件传未知 `kind` 时降级成一条提示。新增组件（`markdown-editor` /
/// `chat-stream`…）只需在 [`Self::builtin`] 里追加一条声明 + 在
/// [`render_widget`] 里补一个分支。
#[derive(Clone, Debug)]
pub struct WidgetRegistry {
    entries: BTreeMap<&'static str, WidgetEntry>,
}

impl Default for WidgetRegistry {
    fn default() -> Self {
        Self::builtin()
    }
}

impl WidgetRegistry {
    /// 首批内置槽：`markdown-preview` 与 `code-block`。
    pub fn builtin() -> Self {
        let entries = [
            WidgetEntry {
                kind: WidgetKind::MarkdownPreview,
                title: WidgetKind::MarkdownPreview.title(),
                description: "宿主原生 Markdown 渲染（标题 / 列表 / 引用 / 代码块）",
                required_props: &["markdown"],
                optional_props: &["wrap"],
            },
            WidgetEntry {
                kind: WidgetKind::CodeBlock,
                title: WidgetKind::CodeBlock.title(),
                description: "等宽代码块，带语言标签与一键复制",
                required_props: &["code"],
                optional_props: &["language", "title"],
            },
        ];
        Self {
            entries: entries
                .into_iter()
                .map(|entry| (entry.kind.id(), entry))
                .collect(),
        }
    }

    /// 按 `kind` 查声明。
    pub fn get(&self, kind: &str) -> Option<&WidgetEntry> {
        self.entries.get(kind)
    }

    /// 全部声明（按 `kind` 排序）。
    pub fn entries(&self) -> impl Iterator<Item = &WidgetEntry> {
        self.entries.values()
    }
}

/// 解析后的 Widget 参数。
#[derive(Clone, Debug, PartialEq)]
pub enum WidgetProps {
    /// Markdown 预览参数。
    MarkdownPreview {
        /// Markdown 源文本。
        markdown: String,
        /// 是否自动换行（`false` 时横向滚动）。
        wrap: bool,
    },
    /// 代码块参数。
    CodeBlock {
        /// 代码文本。
        code: String,
        /// 语言标签。
        language: Option<String>,
    },
}

/// Widget 参数错误。
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum WidgetError {
    /// 未注册的组件类型。
    #[error("宿主不支持的原生组件：`{0}`")]
    UnknownKind(String),
    /// props 不是对象。
    #[error("组件 `{kind}` 的 props 必须是 JSON 对象")]
    NotObject {
        /// 组件类型。
        kind: String,
    },
    /// 缺少必填字段。
    #[error("组件 `{kind}` 缺少必填字段 `{prop}`")]
    MissingProp {
        /// 组件类型。
        kind: String,
        /// 字段名。
        prop: &'static str,
    },
    /// 字段类型非法。
    #[error("组件 `{kind}` 的字段 `{prop}` 类型非法（期望 {expected}）")]
    InvalidProp {
        /// 组件类型。
        kind: String,
        /// 字段名。
        prop: &'static str,
        /// 期望类型。
        expected: &'static str,
    },
}

/// 按注册表解析并校验 Widget 参数。
pub fn parse_widget_props(
    registry: &WidgetRegistry,
    kind: &str,
    props: &serde_json::Value,
) -> Result<WidgetProps, WidgetError> {
    WidgetKind::from_id(kind).ok_or_else(|| WidgetError::UnknownKind(kind.to_string()))?;
    let entry = registry
        .get(kind)
        .ok_or_else(|| WidgetError::UnknownKind(kind.to_string()))?;
    let map = props.as_object().ok_or_else(|| WidgetError::NotObject {
        kind: kind.to_string(),
    })?;
    for required in entry.required_props {
        if !map.contains_key(*required) {
            return Err(WidgetError::MissingProp {
                kind: kind.to_string(),
                prop: required,
            });
        }
    }
    match entry.kind {
        WidgetKind::MarkdownPreview => {
            let markdown = map
                .get("markdown")
                .and_then(|value| value.as_str())
                .ok_or_else(|| WidgetError::InvalidProp {
                    kind: kind.to_string(),
                    prop: "markdown",
                    expected: "字符串",
                })?;
            let wrap = match map.get("wrap") {
                None => true,
                Some(value) => value.as_bool().ok_or_else(|| WidgetError::InvalidProp {
                    kind: kind.to_string(),
                    prop: "wrap",
                    expected: "布尔",
                })?,
            };
            Ok(WidgetProps::MarkdownPreview {
                markdown: markdown.to_string(),
                wrap,
            })
        }
        WidgetKind::CodeBlock => {
            let code = map
                .get("code")
                .and_then(|value| value.as_str())
                .ok_or_else(|| WidgetError::InvalidProp {
                    kind: kind.to_string(),
                    prop: "code",
                    expected: "字符串",
                })?;
            let language = match map.get("language") {
                None => None,
                Some(value) => Some(
                    value
                        .as_str()
                        .ok_or_else(|| WidgetError::InvalidProp {
                            kind: kind.to_string(),
                            prop: "language",
                            expected: "字符串",
                        })?
                        .to_string(),
                ),
            };
            Ok(WidgetProps::CodeBlock {
                code: code.to_string(),
                language,
            })
        }
    }
}

// ---------------------------------------------------------------------------
// Markdown 解析（纯函数，可单测）
// ---------------------------------------------------------------------------

/// Markdown 块级元素。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkdownBlock {
    /// 标题（1..=6）。
    Heading {
        /// 层级。
        level: u8,
        /// 文本。
        text: String,
    },
    /// 段落。
    Paragraph(String),
    /// 无序列表项。
    Bullet(String),
    /// 有序列表项。
    Ordered {
        /// 序号。
        number: u64,
        /// 文本。
        text: String,
    },
    /// 引用块。
    Quote(String),
    /// 代码围栏。
    CodeFence {
        /// 语言。
        language: Option<String>,
        /// 代码文本。
        code: String,
    },
    /// 分隔线。
    Rule,
}

/// 行内片段。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineSpan {
    /// 文本。
    pub text: String,
    /// 行内代码。
    pub code: bool,
    /// 加粗。
    pub bold: bool,
    /// 斜体。
    pub italic: bool,
}

/// 把 Markdown 源文本解析成块序列。
///
/// 只支持插件界面真正需要的子集（标题、段落、列表、引用、围栏代码、分隔线），
/// 不做 HTML 与链接跳转：插件无法通过 Markdown 注入任意样式或导航。
pub fn parse_markdown(source: &str) -> Vec<MarkdownBlock> {
    let mut blocks = Vec::new();
    let mut paragraph: Vec<String> = Vec::new();
    let mut in_fence = false;
    let mut fence_language: Option<String> = None;
    let mut fence_lines: Vec<String> = Vec::new();

    for line in source.lines() {
        let trimmed = line.trim_end();
        if in_fence {
            if trimmed.trim_start().starts_with("```") {
                blocks.push(MarkdownBlock::CodeFence {
                    language: fence_language.take(),
                    code: fence_lines.join("\n"),
                });
                fence_lines.clear();
                in_fence = false;
            } else {
                fence_lines.push(line.to_string());
            }
            if blocks.len() >= MAX_MARKDOWN_BLOCKS {
                break;
            }
            continue;
        }

        if trimmed.trim_start().starts_with("```") {
            flush_paragraph(&mut paragraph, &mut blocks);
            in_fence = true;
            let language = trimmed.trim_start().trim_start_matches("```").trim();
            fence_language = (!language.is_empty()).then(|| language.to_string());
            continue;
        }

        if trimmed.trim().is_empty() {
            flush_paragraph(&mut paragraph, &mut blocks);
            continue;
        }

        if let Some(level) = heading_level(trimmed) {
            flush_paragraph(&mut paragraph, &mut blocks);
            blocks.push(MarkdownBlock::Heading {
                level,
                text: trimmed.trim_start_matches('#').trim().to_string(),
            });
            continue;
        }

        if trimmed.trim() == "---" || trimmed.trim() == "***" {
            flush_paragraph(&mut paragraph, &mut blocks);
            blocks.push(MarkdownBlock::Rule);
            continue;
        }

        let stripped = trimmed.trim_start();
        if let Some(rest) = stripped
            .strip_prefix("- ")
            .or_else(|| stripped.strip_prefix("* "))
            .or_else(|| stripped.strip_prefix("+ "))
        {
            flush_paragraph(&mut paragraph, &mut blocks);
            blocks.push(MarkdownBlock::Bullet(rest.trim().to_string()));
            continue;
        }

        if let Some((number, rest)) = ordered_item(stripped) {
            flush_paragraph(&mut paragraph, &mut blocks);
            blocks.push(MarkdownBlock::Ordered { number, text: rest });
            continue;
        }

        if let Some(rest) = stripped.strip_prefix("> ") {
            flush_paragraph(&mut paragraph, &mut blocks);
            blocks.push(MarkdownBlock::Quote(rest.trim().to_string()));
            continue;
        }

        paragraph.push(stripped.to_string());
        if blocks.len() >= MAX_MARKDOWN_BLOCKS {
            break;
        }
    }

    if in_fence {
        blocks.push(MarkdownBlock::CodeFence {
            language: fence_language,
            code: fence_lines.join("\n"),
        });
    }
    flush_paragraph(&mut paragraph, &mut blocks);
    blocks.truncate(MAX_MARKDOWN_BLOCKS);
    blocks
}

fn flush_paragraph(paragraph: &mut Vec<String>, blocks: &mut Vec<MarkdownBlock>) {
    if paragraph.is_empty() {
        return;
    }
    let text = paragraph.join(" ");
    paragraph.clear();
    if !text.trim().is_empty() {
        blocks.push(MarkdownBlock::Paragraph(text));
    }
}

fn heading_level(line: &str) -> Option<u8> {
    let trimmed = line.trim_start();
    let count = trimmed.chars().take_while(|c| *c == '#').count();
    if !(1..=6).contains(&count) {
        return None;
    }
    let rest = trimmed[count..].trim_start();
    if trimmed[count..].is_empty() || rest.is_empty() {
        return None;
    }
    Some(count as u8)
}

fn ordered_item(line: &str) -> Option<(u64, String)> {
    let digits: String = line.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() || digits.len() > 6 {
        return None;
    }
    let rest = line[digits.len()..].strip_prefix(". ")?;
    let number = digits.parse::<u64>().ok()?;
    Some((number, rest.trim().to_string()))
}

/// 把一行 Markdown 文本切分成带样式的行内片段。
///
/// 支持 `**加粗**`、`*斜体*`、`` `代码` `` 三种标记；未闭合的标记按普通文本处理。
// 这里必须在迭代中 `peek()` 判断 `**` 是否闭合，`for ... in chars.by_ref()`
// 会同时持有可变借用，因此保留 `while let`。
#[allow(clippy::while_let_on_iterator)]
pub fn parse_inline(text: &str) -> Vec<InlineSpan> {
    let mut spans = Vec::new();
    let mut buffer = String::new();
    let mut chars = text.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '`' => {
                push_plain(&mut spans, &mut buffer);
                let mut code = String::new();
                let mut closed = false;
                for next in chars.by_ref() {
                    if next == '`' {
                        closed = true;
                        break;
                    }
                    code.push(next);
                }
                if closed {
                    spans.push(InlineSpan {
                        text: code,
                        code: true,
                        bold: false,
                        italic: false,
                    });
                } else {
                    buffer.push('`');
                    buffer.push_str(&code);
                }
            }
            '*' => {
                if chars.peek() == Some(&'*') {
                    chars.next();
                    push_plain(&mut spans, &mut buffer);
                    let mut bold = String::new();
                    let mut closed = false;
                    while let Some(next) = chars.next() {
                        if next == '*' && chars.peek() == Some(&'*') {
                            chars.next();
                            closed = true;
                            break;
                        }
                        bold.push(next);
                    }
                    if closed {
                        spans.push(InlineSpan {
                            text: bold,
                            code: false,
                            bold: true,
                            italic: false,
                        });
                    } else {
                        buffer.push_str("**");
                        buffer.push_str(&bold);
                    }
                } else {
                    push_plain(&mut spans, &mut buffer);
                    let mut italic = String::new();
                    let mut closed = false;
                    while let Some(next) = chars.next() {
                        if next == '*' {
                            closed = true;
                            break;
                        }
                        italic.push(next);
                    }
                    if closed {
                        spans.push(InlineSpan {
                            text: italic,
                            code: false,
                            bold: false,
                            italic: true,
                        });
                    } else {
                        buffer.push('*');
                        buffer.push_str(&italic);
                    }
                }
            }
            other => buffer.push(other),
        }
    }
    push_plain(&mut spans, &mut buffer);
    spans
}

fn push_plain(spans: &mut Vec<InlineSpan>, buffer: &mut String) {
    if buffer.is_empty() {
        return;
    }
    spans.push(InlineSpan {
        text: std::mem::take(buffer),
        code: false,
        bold: false,
        italic: false,
    });
}

// ---------------------------------------------------------------------------
// Canvas 命中测试（纯函数，可单测）
// ---------------------------------------------------------------------------

/// 画布命中测试：返回被点中的 `hit_id`（后画的指令优先，符合遮挡直觉）。
pub fn hit_test(commands: &[DrawCmd], point: ApiPoint) -> Option<String> {
    for command in commands.iter().rev() {
        // 没有 `hit_id` 的指令只是背景装饰，跳过而不是终止整轮命中测试。
        let Some(hit_id) = command.hit_id() else {
            continue;
        };
        if command_contains(command, point) {
            return Some(hit_id.to_string());
        }
    }
    None
}

fn command_contains(command: &DrawCmd, point: ApiPoint) -> bool {
    match command {
        DrawCmd::Rect {
            x,
            y,
            width,
            height,
            ..
        } => point.x >= *x && point.x <= x + width && point.y >= *y && point.y <= y + height,
        DrawCmd::Circle { center, radius, .. } => {
            distance(*center, point) <= radius + CANVAS_HIT_TOLERANCE
        }
        DrawCmd::Line {
            from, to, width, ..
        } => distance_to_segment(point, *from, *to) <= width / 2.0 + CANVAS_HIT_TOLERANCE,
        DrawCmd::Text {
            position,
            text,
            size,
            ..
        } => {
            let width = text.chars().count() as f32 * size * 0.6;
            let height = size * 1.4;
            point.x >= position.x
                && point.x <= position.x + width
                && point.y >= position.y
                && point.y <= position.y + height
        }
    }
}

fn distance(left: ApiPoint, right: ApiPoint) -> f32 {
    ((left.x - right.x).powi(2) + (left.y - right.y).powi(2)).sqrt()
}

fn distance_to_segment(point: ApiPoint, from: ApiPoint, to: ApiPoint) -> f32 {
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    let length_squared = dx * dx + dy * dy;
    if length_squared <= f32::EPSILON {
        return distance(point, from);
    }
    let t = (((point.x - from.x) * dx + (point.y - from.y) * dy) / length_squared).clamp(0.0, 1.0);
    distance(
        point,
        ApiPoint {
            x: from.x + t * dx,
            y: from.y + t * dy,
        },
    )
}

// ---------------------------------------------------------------------------
// 渲染上下文
// ---------------------------------------------------------------------------

/// 输入框的初始参数。
#[derive(Clone, Copy, Debug)]
pub struct InputSeed<'a> {
    /// 当前值（插件的权威值）。
    pub value: &'a str,
    /// 占位文案。
    pub placeholder: Option<&'a str>,
    /// 是否掩码。
    pub secret: bool,
    /// 多行行数（`Some` 表示多行输入框）。
    pub rows: Option<u32>,
}

/// 输入框实体缓存。
///
/// 输入框是 GPUI 的持久实体，不能每次渲染重建；渲染器通过这个 trait 向宿主
/// 索取（并在值被插件改写时同步）。插件页面与设置页各自持有一份缓存。
pub trait PluginInputHost {
    /// 取得（必要时创建）某个节点 id 对应的输入框实体。
    fn input_entity(
        &mut self,
        node_id: &str,
        seed: InputSeed<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<InputState>;

    /// 取得（必要时创建）某个节点 id 对应的多行输入框实体。
    fn textarea_entity(
        &mut self,
        node_id: &str,
        seed: InputSeed<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<TextareaState>;
}

/// UI 事件回传闭包（插件页面把 `UiEvent` 转成 `PluginHost::dispatch`）。
pub type ViewEventHandler = Rc<dyn Fn(UiEvent, &mut Window, &mut App)>;

/// 渲染上下文。
pub struct ViewRenderContext<'a> {
    /// 当前主题的语义色快照。
    pub palette: TokenPalette,
    /// 原生高阶组件注册表。
    pub registry: &'a WidgetRegistry,
    /// 是否开启动效（`AppearanceSettings::reduce_motion` 取反）。
    pub motion_enabled: bool,
    /// UI 事件回传（宿主把它转成 `PluginHost::dispatch`）。
    pub on_event: ViewEventHandler,
}

/// 把一棵 [`ViewNode`] 树渲染成原生元素。
///
/// 调用方必须先做一次 [`ViewNode::validate`]（宿主在插件管理器里已经做过）。
pub fn render_view(
    node: &ViewNode,
    ctx: &ViewRenderContext<'_>,
    host: &mut dyn PluginInputHost,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let palette = &ctx.palette;
    match node {
        ViewNode::VStack {
            gap,
            align,
            children,
        } => {
            let mut stack = v_flex().w_full().gap(px(gap.value()));
            stack = apply_align(stack, *align);
            stack
                .children(
                    children
                        .iter()
                        .map(|child| render_view(child, ctx, host, window, cx)),
                )
                .into_any_element()
        }
        ViewNode::HStack {
            gap,
            align,
            children,
        } => {
            let mut stack = h_flex().w_full().gap(px(gap.value()));
            stack = apply_align(stack, *align);
            stack
                .children(
                    children
                        .iter()
                        .map(|child| render_view(child, ctx, host, window, cx)),
                )
                .into_any_element()
        }
        ViewNode::Split {
            first,
            second,
            ratio,
        } => {
            let ratio = ratio.clamp(0.05, 0.95);
            h_flex()
                .w_full()
                .items_stretch()
                .gap(px(Spacing::Md.value()))
                .child(
                    div()
                        .w(relative(ratio))
                        .min_w_0()
                        .child(render_view(first, ctx, host, window, cx)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(render_view(second, ctx, host, window, cx)),
                )
                .into_any_element()
        }
        // `.id()` 让容器变成有状态的 `Stateful<Div>`，因为 GPUI 只把
        // overflow 滚动方法挂在 `StatefulInteractiveElement` 上。
        ViewNode::Scroll { child } => div()
            .id("plugin-scroll")
            .w_full()
            .overflow_y_scroll()
            .child(render_view(child, ctx, host, window, cx))
            .into_any_element(),
        ViewNode::Card { title, child } => {
            let mut container = v_flex()
                .w_full()
                .gap(px(Spacing::Sm.value()))
                .p(px(Spacing::Md.value()))
                .rounded(CARD_RADIUS)
                .bg(palette.surface)
                .border_1()
                .border_color(palette.border);
            if let Some(title) = title {
                container = container.child(
                    div()
                        .text_size(px(TextSize::Sm.value()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.muted)
                        .child(title.clone()),
                );
            }
            container
                .child(render_view(child, ctx, host, window, cx))
                .into_any_element()
        }
        ViewNode::Divider => div()
            .w_full()
            .h(px(1.))
            .bg(palette.border.alpha(0.7))
            .into_any_element(),
        ViewNode::Text { content, style } => {
            let color = palette.color(style.color);
            let mut text = div()
                .w_full()
                .text_size(px(style.size.value()))
                .text_color(color)
                .font_weight(font_weight(style.weight))
                .text_align(text_align(style.align))
                .child(content.clone());
            if let Some(max_lines) = style.max_lines {
                text = text.line_clamp(max_lines as usize);
            }
            text.into_any_element()
        }
        ViewNode::Badge { label, tone } => {
            let color = token_color(*tone, palette);
            div()
                .flex_shrink_0()
                .px(px(7.))
                .py(px(1.))
                .rounded(px(999.))
                .bg(color.alpha(0.12))
                .border_1()
                .border_color(color.alpha(0.35))
                .text_size(px(11.))
                .text_color(color)
                .child(label.clone())
                .into_any_element()
        }
        ViewNode::Icon { name, size, tone } => div()
            .flex_shrink_0()
            .child(
                Icon::new(icon_for_name(name))
                    .with_size(px(*size))
                    .text_color(token_color(*tone, palette)),
            )
            .into_any_element(),
        ViewNode::Progress { value, label } => {
            let mut bar = v_flex().w_full().gap(px(Spacing::Xs.value())).child(
                Progress::new("plugin-progress")
                    .value(value.clamp(0.0, 1.0) * 100.0)
                    .color(palette.primary),
            );
            if let Some(label) = label {
                bar = bar.child(
                    div()
                        .text_size(px(TextSize::Sm.value()))
                        .text_color(palette.muted)
                        .child(label.clone()),
                );
            }
            bar.into_any_element()
        }
        ViewNode::Empty { title, description } => v_flex()
            .w_full()
            .items_center()
            .gap(px(Spacing::Xs.value()))
            .py(px(Spacing::Lg.value()))
            .child(
                Icon::new(IconName::Info)
                    .with_size(px(20.))
                    .text_color(palette.muted),
            )
            .child(
                div()
                    .text_size(px(TextSize::Base.value()))
                    .text_color(palette.foreground)
                    .child(title.clone()),
            )
            .when_some(description.clone(), |this, description| {
                this.child(
                    div()
                        .text_size(px(TextSize::Sm.value()))
                        .text_color(palette.muted)
                        .child(description),
                )
            })
            .into_any_element(),
        ViewNode::Button {
            id,
            label,
            style,
            disabled,
        } => {
            let mut button = Button::new(SharedString::from(format!("plugin-btn-{id}")))
                .label(label.clone())
                .disabled(*disabled);
            button = match style {
                ButtonStyle::Primary => button.primary(),
                ButtonStyle::Secondary => button,
                ButtonStyle::Ghost => button.ghost(),
                ButtonStyle::Danger => button.danger(),
            };
            let on_event = ctx.on_event.clone();
            let event_id = id.clone();
            button
                .on_click(move |_, window, cx| {
                    on_event(
                        UiEvent::ButtonClick {
                            id: event_id.clone(),
                        },
                        window,
                        cx,
                    );
                })
                .into_any_element()
        }
        ViewNode::Input {
            id,
            value,
            label,
            placeholder,
            secret,
        } => {
            // 输入 → 插件的事件由宿主缓存的订阅负责（见 `PluginInputHost`），
            // 渲染器只负责把实体挂上去，避免每帧重建输入框。
            let state = host.input_entity(
                id,
                InputSeed {
                    value,
                    placeholder: placeholder.as_deref(),
                    secret: *secret,
                    rows: None,
                },
                window,
                cx,
            );
            let control = div().w_full().child(Input::new(&state).small());
            field_shell(label.as_deref(), None, palette, control.into_any_element())
        }
        ViewNode::Textarea {
            id,
            value,
            label,
            placeholder,
            rows,
        } => {
            let state = host.textarea_entity(
                id,
                InputSeed {
                    value,
                    placeholder: placeholder.as_deref(),
                    secret: false,
                    rows: Some(*rows),
                },
                window,
                cx,
            );
            let control = div().w_full().child(Textarea::new(&state));
            field_shell(label.as_deref(), None, palette, control.into_any_element())
        }
        ViewNode::Switch {
            id,
            label,
            value,
            description,
        } => {
            let on_event = ctx.on_event.clone();
            let event_id = id.clone();
            let switch = Switch::new(SharedString::from(format!("plugin-switch-{id}")))
                .checked(*value)
                .on_change(move |checked, window, cx| {
                    on_event(
                        UiEvent::SwitchToggled {
                            id: event_id.clone(),
                            value: *checked,
                        },
                        window,
                        cx,
                    );
                });
            field_shell(
                Some(label.as_str()),
                description.as_deref(),
                palette,
                switch.into_any_element(),
            )
        }
        ViewNode::Tabs { id, tabs, selected } => {
            let index = selected
                .as_ref()
                .and_then(|selected| tabs.iter().position(|tab| &tab.id == selected))
                .unwrap_or(0);
            let on_event = ctx.on_event.clone();
            let event_id = id.clone();
            let tabs_source = tabs.clone();
            let bar = TabBar::new(SharedString::from(format!("plugin-tabs-{id}")))
                .pill()
                .selected_index(index)
                .children(tabs.iter().map(|tab| Tab::new().label(tab.label.clone())))
                .on_click(move |index: &usize, window, cx| {
                    if let Some(tab) = tabs_source.get(*index) {
                        on_event(
                            UiEvent::TabSelected {
                                id: event_id.clone(),
                                tab_id: tab.id.clone(),
                            },
                            window,
                            cx,
                        );
                    }
                });
            div().w_full().child(bar).into_any_element()
        }
        ViewNode::List {
            id,
            items,
            selected,
        } => render_list(id, items, selected, ctx),
        ViewNode::Tree {
            id,
            nodes,
            selected,
        } => {
            let mut rows = Vec::new();
            for node in nodes {
                push_tree_rows(node, 0, id, selected.as_deref(), ctx, &mut rows);
            }
            v_flex()
                .w_full()
                .gap(px(2.))
                .children(rows)
                .into_any_element()
        }
        // 壳层会把 `Page` 拆成「原生侧栏容器 + 主卡片」；这里是单独渲染
        // （例如设置页预览、测试）时的兜底：有侧栏就左右分栏，否则全宽。
        ViewNode::Page { sidebar, content } => match sidebar {
            Some(sidebar) => h_flex()
                .w_full()
                .items_stretch()
                .gap(px(Spacing::Md.value()))
                .child(
                    div()
                        .w(PAGE_SIDEBAR_WIDTH)
                        .flex_shrink_0()
                        .min_w_0()
                        .child(render_view(sidebar, ctx, host, window, cx)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(render_view(content, ctx, host, window, cx)),
                )
                .into_any_element(),
            None => render_view(content, ctx, host, window, cx),
        },
        ViewNode::Widget { kind, id, props } => render_widget(kind, id, props, ctx),
        ViewNode::Canvas {
            id,
            width,
            height,
            commands,
        } => render_canvas(id, *width, *height, commands, ctx),
    }
}

fn apply_align(stack: Div, align: StackAlign) -> Div {
    match align {
        StackAlign::Start => stack.items_start(),
        StackAlign::Center => stack.items_center(),
        StackAlign::End => stack.items_end(),
        StackAlign::Stretch => stack.items_stretch(),
    }
}

fn font_weight(weight: TextWeight) -> FontWeight {
    match weight {
        TextWeight::Regular => FontWeight::NORMAL,
        TextWeight::Medium => FontWeight::MEDIUM,
        TextWeight::Semibold => FontWeight::SEMIBOLD,
    }
}

fn text_align(align: TextAlign) -> gpui_kit::TextAlign {
    match align {
        TextAlign::Start => gpui_kit::TextAlign::Left,
        TextAlign::Center => gpui_kit::TextAlign::Center,
        TextAlign::End => gpui_kit::TextAlign::Right,
    }
}

/// 带标签 / 说明的标准字段外壳。
fn field_shell(
    label: Option<&str>,
    description: Option<&str>,
    palette: &TokenPalette,
    control: AnyElement,
) -> AnyElement {
    let mut shell = v_flex().w_full().gap(px(Spacing::Xs.value()));
    if let Some(label) = label {
        shell = shell.child(
            div()
                .text_size(px(TextSize::Sm.value()))
                .text_color(palette.foreground)
                .child(label.to_string()),
        );
    }
    if let Some(description) = description {
        shell = shell.child(
            div()
                .text_size(px(TextSize::Sm.value()))
                .text_color(palette.muted)
                .child(description.to_string()),
        );
    }
    shell.child(control).into_any_element()
}

fn render_list(
    id: &str,
    items: &[ListItem],
    selected: &Option<String>,
    ctx: &ViewRenderContext<'_>,
) -> AnyElement {
    let palette = &ctx.palette;
    if items.is_empty() {
        return v_flex()
            .w_full()
            .items_center()
            .gap(px(Spacing::Xs.value()))
            .py(px(Spacing::Lg.value()))
            .child(
                div()
                    .text_size(px(TextSize::Base.value()))
                    .text_color(palette.foreground)
                    .child("列表为空"),
            )
            .into_any_element();
    }
    let mut rows = Vec::with_capacity(items.len());
    for item in items {
        let active = selected.as_deref() == Some(item.id.as_str());
        let on_event = ctx.on_event.clone();
        let event_id = id.to_string();
        let item_id = item.id.clone();
        let palette = *palette;
        let mut row = h_flex()
            .id(SharedString::from(format!("plugin-list-{id}-{}", item.id)))
            .w_full()
            .items_center()
            .gap(px(Spacing::Sm.value()))
            .px(px(Spacing::Sm.value()))
            .py(px(6.))
            .rounded(CONTROL_RADIUS)
            .cursor_pointer()
            .when(active, |this| this.bg(palette.primary.alpha(0.12)))
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                on_event(
                    UiEvent::ListItemSelected {
                        id: event_id.clone(),
                        item_id: item_id.clone(),
                    },
                    window,
                    cx,
                );
            });
        if let Some(icon) = &item.icon {
            row = row.child(
                Icon::new(icon_for_name(icon))
                    .with_size(px(14.))
                    .text_color(palette.muted),
            );
        }
        row = row.child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_size(px(TextSize::Base.value()))
                        .text_color(palette.foreground)
                        .child(item.title.clone()),
                )
                .when_some(item.subtitle.clone(), |this, subtitle| {
                    this.child(
                        div()
                            .text_size(px(TextSize::Sm.value()))
                            .text_color(palette.muted)
                            .child(subtitle),
                    )
                }),
        );
        rows.push(row.into_any_element());
    }
    v_flex()
        .w_full()
        .gap(px(2.))
        .children(rows)
        .into_any_element()
}

fn push_tree_rows(
    node: &TreeNode,
    depth: usize,
    tree_id: &str,
    selected: Option<&str>,
    ctx: &ViewRenderContext<'_>,
    rows: &mut Vec<AnyElement>,
) {
    let palette = &ctx.palette;
    let on_event = ctx.on_event.clone();
    let event_id = tree_id.to_string();
    let node_id = node.id.clone();
    let expanded = node.expanded;
    let has_children = !node.children.is_empty();
    let active = selected == Some(node.id.as_str());

    let mut row = h_flex()
        .id(SharedString::from(format!(
            "plugin-tree-{tree_id}-{}",
            node.id
        )))
        .w_full()
        .items_center()
        .gap(px(Spacing::Xs.value()))
        .pl(px(Spacing::Sm.value() + depth as f32 * Spacing::Md.value()))
        .py(px(4.))
        .rounded(CONTROL_RADIUS)
        // 与 `List` 完全一致的高亮态：主题强调色淡底 + 主题正文色，零硬编码。
        .when(active, |this| this.bg(palette.primary.alpha(0.12)));
    if has_children {
        row = row
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                on_event(
                    UiEvent::TreeNodeToggled {
                        id: event_id.clone(),
                        node_id: node_id.clone(),
                        expanded: !expanded,
                    },
                    window,
                    cx,
                );
            });
    } else {
        // 叶子节点（文件）：点击是「选中打开」，不是展开/收起。
        row = row
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                on_event(
                    UiEvent::TreeNodeSelected {
                        id: event_id.clone(),
                        node_id: node_id.clone(),
                    },
                    window,
                    cx,
                );
            });
    }
    if has_children {
        row = row.child(
            Icon::new(if node.expanded {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            .with_size(px(13.))
            .text_color(palette.muted),
        );
    }
    if let Some(icon) = &node.icon {
        row = row.child(
            Icon::new(icon_for_name(icon))
                .with_size(px(14.))
                .text_color(if active {
                    palette.primary
                } else {
                    palette.muted
                }),
        );
    }
    row = row.child(
        div()
            .min_w_0()
            .text_size(px(TextSize::Base.value()))
            .text_color(if active {
                palette.primary
            } else {
                palette.foreground
            })
            .child(node.label.clone()),
    );
    rows.push(row.into_any_element());

    if node.expanded {
        for child in &node.children {
            push_tree_rows(child, depth + 1, tree_id, selected, ctx, rows);
        }
    }
}

// ---------------------------------------------------------------------------
// Widget / Canvas 渲染
// ---------------------------------------------------------------------------

fn render_widget(
    kind: &str,
    id: &str,
    props: &serde_json::Value,
    ctx: &ViewRenderContext<'_>,
) -> AnyElement {
    match parse_widget_props(ctx.registry, kind, props) {
        Ok(WidgetProps::MarkdownPreview { markdown, wrap }) => {
            render_markdown(&markdown, wrap, ctx)
        }
        Ok(WidgetProps::CodeBlock { code, language }) => {
            render_code_block(id, &code, language.as_deref(), ctx)
        }
        Err(error) => {
            tracing::warn!(kind = %kind, %error, "插件请求了无法渲染的原生组件");
            let palette = &ctx.palette;
            v_flex()
                .w_full()
                .gap(px(Spacing::Xs.value()))
                .p(px(Spacing::Sm.value()))
                .rounded(CONTROL_RADIUS)
                .border_1()
                .border_color(palette.warning.alpha(0.4))
                .bg(palette.warning.alpha(0.08))
                .child(
                    div()
                        .text_size(px(TextSize::Sm.value()))
                        .text_color(palette.warning)
                        .child(error.to_string()),
                )
                .into_any_element()
        }
    }
}

fn render_markdown(markdown: &str, wrap: bool, ctx: &ViewRenderContext<'_>) -> AnyElement {
    let palette = &ctx.palette;
    let blocks = parse_markdown(markdown);
    if blocks.is_empty() {
        return div()
            .text_size(px(TextSize::Sm.value()))
            .text_color(palette.muted)
            .child("（空文档）")
            .into_any_element();
    }
    let mut children: Vec<AnyElement> = Vec::with_capacity(blocks.len());
    for block in blocks {
        children.push(match block {
            MarkdownBlock::Heading { level, text } => {
                let size = match level {
                    1 => 22.0,
                    2 => 18.0,
                    3 => 16.0,
                    _ => 14.0,
                };
                div()
                    .w_full()
                    .text_size(px(size))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.foreground)
                    .child(text)
                    .into_any_element()
            }
            MarkdownBlock::Paragraph(text) => inline_line(&text, palette),
            MarkdownBlock::Bullet(text) => h_flex()
                .w_full()
                .gap(px(Spacing::Xs.value()))
                .items_start()
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(palette.muted)
                        .child("•"),
                )
                .child(inline_line(&text, palette))
                .into_any_element(),
            MarkdownBlock::Ordered { number, text } => h_flex()
                .w_full()
                .gap(px(Spacing::Xs.value()))
                .items_start()
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(palette.muted)
                        .child(format!("{number}.")),
                )
                .child(inline_line(&text, palette))
                .into_any_element(),
            MarkdownBlock::Quote(text) => h_flex()
                .w_full()
                .gap(px(Spacing::Sm.value()))
                .items_start()
                .child(div().w(px(2.)).h_full().bg(palette.border))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(TextSize::Sm.value()))
                        .text_color(palette.muted)
                        .child(text),
                )
                .into_any_element(),
            MarkdownBlock::CodeFence { language, code } => {
                let code = truncate_lines(&code, MAX_MARKDOWN_CODE_LINES);
                render_code_body(&code, language.as_deref(), palette, None)
            }
            MarkdownBlock::Rule => div()
                .w_full()
                .h(px(1.))
                .bg(palette.border)
                .into_any_element(),
        });
    }

    let body = v_flex()
        .w_full()
        .gap(px(Spacing::Sm.value()))
        .children(children);
    if wrap {
        body.into_any_element()
    } else {
        div()
            .id("plugin-markdown-scroll")
            .w_full()
            .overflow_x_scroll()
            .child(body)
            .into_any_element()
    }
}

fn inline_line(text: &str, palette: &TokenPalette) -> AnyElement {
    let spans = parse_inline(text);
    let mono = "monospace";
    h_flex()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(px(1.))
        .children(spans.into_iter().map(|span| {
            let mut element = div()
                .text_size(px(13.))
                .text_color(palette.foreground)
                .child(span.text);
            if span.bold {
                element = element.font_weight(FontWeight::SEMIBOLD);
            }
            if span.italic {
                element = element.italic();
            }
            if span.code {
                element = element
                    .px(px(3.))
                    .rounded(px(4.))
                    .bg(palette.surface)
                    .font_family(mono);
            }
            element.into_any_element()
        }))
        .into_any_element()
}

fn truncate_lines(code: &str, max_lines: usize) -> String {
    let truncated = code.lines().count() > max_lines;
    let mut output = code
        .lines()
        .take(max_lines)
        .collect::<Vec<&str>>()
        .join("\n");
    if truncated {
        output.push_str("\n…（已截断）");
    }
    output
}

fn render_code_block(
    id: &str,
    code: &str,
    language: Option<&str>,
    ctx: &ViewRenderContext<'_>,
) -> AnyElement {
    let on_event = ctx.on_event.clone();
    let event_id = id.to_string();
    let kind = WidgetKind::CodeBlock.id().to_string();
    let copy_text = code.to_string();
    let language_owned = language.map(str::to_string);
    let palette = ctx.palette;
    let header = h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap(px(Spacing::Xs.value()))
        .px(px(Spacing::Sm.value()))
        .py(px(4.))
        .child(
            div()
                .text_size(px(11.))
                .text_color(palette.muted)
                .child(language_owned.clone().unwrap_or_else(|| "text".to_string())),
        )
        .child(
            Button::new(SharedString::from(format!("plugin-copy-{id}")))
                .ghost()
                .small()
                .label("复制")
                .on_click({
                    let copy_text = copy_text.clone();
                    let on_event = on_event.clone();
                    let event_id = event_id.clone();
                    let kind = kind.clone();
                    move |_, window, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                        on_event(
                            UiEvent::WidgetEvent {
                                id: event_id.clone(),
                                kind: kind.clone(),
                                event: "copy".to_string(),
                                payload: serde_json::json!({ "bytes": copy_text.len() }),
                            },
                            window,
                            cx,
                        );
                    }
                }),
        );

    let body = v_flex().w_full().gap(px(2.)).child(header).child(
        div()
            .id("plugin-code-scroll")
            .w_full()
            .overflow_x_scroll()
            .p(px(Spacing::Sm.value()))
            .rounded(px(6.))
            .bg(palette.surface.mix(palette.border, 0.85))
            .child(
                div()
                    .font_family("monospace")
                    .text_size(px(12.))
                    .text_color(palette.foreground)
                    .child(truncate_lines(code, MAX_CODE_BLOCK_LINES)),
            ),
    );

    body.rounded(CONTROL_RADIUS)
        .border_1()
        .border_color(palette.border)
        .into_any_element()
}

fn render_code_body(
    code: &str,
    language: Option<&str>,
    palette: &TokenPalette,
    title: Option<&str>,
) -> AnyElement {
    let mut body = v_flex().w_full().gap(px(2.)).p(px(Spacing::Sm.value()));
    if let Some(label) = title.or(language) {
        body = body.child(
            div()
                .text_size(px(11.))
                .text_color(palette.muted)
                .child(label.to_string()),
        );
    }
    body.child(
        div()
            .id("plugin-code-body-scroll")
            .w_full()
            .overflow_x_scroll()
            .font_family("monospace")
            .text_size(px(12.))
            .text_color(palette.foreground)
            .child(code.to_string()),
    )
    .rounded(px(6.))
    .bg(palette.surface.mix(palette.border, 0.85))
    .into_any_element()
}

fn render_canvas(
    id: &str,
    width: f32,
    height: f32,
    commands: &[DrawCmd],
    ctx: &ViewRenderContext<'_>,
) -> AnyElement {
    let palette = ctx.palette;
    let scene = commands.to_vec();
    let bounds_store: Rc<RefCell<Option<Bounds<Pixels>>>> = Rc::new(RefCell::new(None));
    let store = bounds_store.clone();

    let drawing = canvas(
        move |bounds, _window, _cx| {
            *store.borrow_mut() = Some(bounds);
        },
        move |bounds, (), window, _cx| {
            paint_canvas_commands(&scene, bounds, palette, window);
        },
    )
    .w(px(width))
    .h(px(height));

    let on_event = ctx.on_event.clone();
    let canvas_id = id.to_string();
    let hits = commands.to_vec();
    let store = bounds_store;

    let mut layer = div()
        .id(SharedString::from(format!("plugin-canvas-{id}")))
        .relative()
        .w(px(width))
        .h(px(height))
        .rounded(px(6.))
        .overflow_hidden()
        .child(drawing)
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            let origin = store
                .borrow()
                .as_ref()
                .map(|bounds| bounds.origin)
                .unwrap_or_else(|| point(px(0.), px(0.)));
            let local = ApiPoint {
                x: event.position.x.as_f32() - origin.x.as_f32(),
                y: event.position.y.as_f32() - origin.y.as_f32(),
            };
            let hit = hit_test(&hits, local);
            on_event(canvas_click_event(canvas_id.clone(), hit), window, cx);
        });

    // 文本指令用绝对定位的原生文本叠在画布之上（GPUI 画布只负责矢量图元）。
    for (index, command) in commands.iter().enumerate() {
        if let DrawCmd::Text {
            position,
            text,
            color,
            size,
            ..
        } = command
        {
            layer = layer.child(
                div()
                    .id(("plugin-canvas-text", index))
                    .absolute()
                    .left(px(position.x))
                    .top(px(position.y))
                    .text_size(px(*size))
                    .text_color(palette.color(*color))
                    .child(text.clone()),
            );
        }
    }

    // 画布进场用统一动效原语（只淡入，不做位移动画，避免 GPU 图元抖动）。
    crate::motion::animated_fade_overlay(
        SharedString::from(format!("plugin-canvas-enter-{id}")),
        ctx.motion_enabled,
        layer,
    )
}

fn paint_canvas_commands(
    commands: &[DrawCmd],
    bounds: Bounds<Pixels>,
    palette: TokenPalette,
    window: &mut Window,
) {
    let origin = bounds.origin;
    for command in commands {
        let color = |token: ColorToken| palette.color(token);
        match command {
            DrawCmd::Rect {
                x,
                y,
                width,
                height,
                fill,
                stroke,
                corner_radius,
                ..
            } => {
                let rect = Bounds::new(
                    point(origin.x + px(*x), origin.y + px(*y)),
                    size(px(*width), px(*height)),
                );
                let background = fill.map(color).unwrap_or_else(transparent_black);
                let (border_widths, border_color) = match stroke {
                    Some(stroke) => (Edges::all(px(1.)), color(*stroke)),
                    None => (Edges::all(px(0.)), transparent_black()),
                };
                window.paint_quad(quad(
                    rect,
                    px(*corner_radius),
                    background,
                    border_widths,
                    border_color,
                    BorderStyle::default(),
                ));
            }
            DrawCmd::Circle {
                center,
                radius,
                fill,
                stroke,
                ..
            } => {
                let rect = Bounds::new(
                    point(
                        origin.x + px(center.x - radius),
                        origin.y + px(center.y - radius),
                    ),
                    size(px(radius * 2.0), px(radius * 2.0)),
                );
                let background = fill.map(color).unwrap_or_else(transparent_black);
                let (border_widths, border_color) = match stroke {
                    Some(stroke) => (Edges::all(px(1.)), color(*stroke)),
                    None => (Edges::all(px(0.)), transparent_black()),
                };
                window.paint_quad(quad(
                    rect,
                    px(*radius),
                    background,
                    border_widths,
                    border_color,
                    BorderStyle::default(),
                ));
            }
            DrawCmd::Line {
                from,
                to,
                color: token,
                width,
                ..
            } => {
                let mut builder = PathBuilder::stroke(px(*width));
                builder.move_to(point(origin.x + px(from.x), origin.y + px(from.y)));
                builder.line_to(point(origin.x + px(to.x), origin.y + px(to.y)));
                match builder.build() {
                    Ok(path) => window.paint_path(path, color(*token)),
                    Err(error) => {
                        tracing::debug!(%error, "画布线段路径构建失败，已跳过");
                    }
                }
            }
            DrawCmd::Text { .. } => {}
        }
    }
}

/// 用当前主题的 [`TokenPalette`] 构造渲染上下文。
pub fn context_for<'a>(
    palette: TokenPalette,
    registry: &'a WidgetRegistry,
    motion_enabled: bool,
    on_event: ViewEventHandler,
) -> ViewRenderContext<'a> {
    ViewRenderContext {
        palette,
        registry,
        motion_enabled,
        on_event,
    }
}

/// 便捷：从 `App` 直接取主题快照。
pub fn palette_from_app(cx: &App) -> TokenPalette {
    TokenPalette::from_theme(cx.theme())
}

#[cfg(test)]
mod tests {
    use super::{
        hit_test, icon_for_name, parse_inline, parse_markdown, parse_widget_props, token_color,
        InlineSpan, MarkdownBlock, TokenPalette, WidgetError, WidgetKind, WidgetProps,
        WidgetRegistry,
    };
    use gpui_kit::assets::IconName;
    use melody_plugin_api::{ColorToken, DrawCmd, Point};

    fn distinct_palette() -> TokenPalette {
        // 九个互不相同的色相：断言「每个 Token 落在自己的槽位」时不会误判。
        TokenPalette {
            foreground: gpui_kit::hsla(0.0, 0.5, 0.5, 1.0),
            muted: gpui_kit::hsla(0.1, 0.5, 0.5, 1.0),
            primary: gpui_kit::hsla(0.2, 0.5, 0.5, 1.0),
            accent: gpui_kit::hsla(0.3, 0.5, 0.5, 1.0),
            border: gpui_kit::hsla(0.4, 0.5, 0.5, 1.0),
            success: gpui_kit::hsla(0.5, 0.5, 0.5, 1.0),
            warning: gpui_kit::hsla(0.6, 0.5, 0.5, 1.0),
            danger: gpui_kit::hsla(0.7, 0.5, 0.5, 1.0),
            surface: gpui_kit::hsla(0.8, 0.5, 0.5, 1.0),
        }
    }

    #[test]
    fn every_color_token_maps_to_its_own_semantic_slot() {
        let palette = distinct_palette();
        let expected = [
            (ColorToken::Foreground, palette.foreground),
            (ColorToken::Muted, palette.muted),
            (ColorToken::Primary, palette.primary),
            (ColorToken::Accent, palette.accent),
            (ColorToken::Border, palette.border),
            (ColorToken::Success, palette.success),
            (ColorToken::Warning, palette.warning),
            (ColorToken::Danger, palette.danger),
            (ColorToken::Surface, palette.surface),
        ];
        assert_eq!(expected.len(), ColorToken::ALL.len());
        for (token, color) in expected {
            assert_eq!(
                token_color(token, &palette),
                color,
                "Token 映射错误：{token:?}"
            );
        }
        // 九个 Token 必须映射到九个不同槽位（防止复制粘贴漏改）。
        let colors: Vec<gpui_kit::Hsla> = ColorToken::ALL
            .iter()
            .map(|token| token_color(*token, &palette))
            .collect();
        for (left_index, left) in colors.iter().enumerate() {
            for (right_index, right) in colors.iter().enumerate() {
                if left_index != right_index {
                    assert_ne!(left, right, "Token 槽位重复：{left_index} / {right_index}");
                }
            }
        }
    }

    #[test]
    fn renderer_has_no_hard_coded_colors() {
        // 硬约束：颜色只允许来自 ColorToken → 主题映射。源码里出现 Hex / 主题
        // 之外的色值构造时，主题一致性立刻被破坏，这里直接拦下。
        let sources = [include_str!("renderer.rs"), include_str!("pages.rs")];
        for source in sources {
            let production = source.split("#[cfg(test)]").next().unwrap_or(source);
            for forbidden in [
                "0x", "hsla(", "rgb(", "rgba(", "#fff", "#FFF", "#000", "#000000", "#ffffff",
            ] {
                assert!(
                    !production.contains(forbidden),
                    "渲染层不能出现硬编码色值：{forbidden}"
                );
            }
        }
    }

    #[test]
    fn widget_registry_ships_markdown_and_code_block() {
        let registry = WidgetRegistry::builtin();
        assert_eq!(registry.entries().count(), 2);
        assert!(registry.get("markdown-preview").is_some());
        assert!(registry.get("code-block").is_some());
        assert!(registry.get("markdown-editor").is_none());

        let markdown = registry
            .get("markdown-preview")
            .unwrap_or_else(|| panic!("必须内置 markdown-preview"));
        assert_eq!(markdown.kind, WidgetKind::MarkdownPreview);
        assert!(markdown.required_props.contains(&"markdown"));
        assert_eq!(
            WidgetKind::from_id("code-block"),
            Some(WidgetKind::CodeBlock)
        );
        assert_eq!(WidgetKind::from_id("nope"), None);
    }

    #[test]
    fn widget_props_are_validated_against_the_registry() {
        let registry = WidgetRegistry::builtin();
        let ok = parse_widget_props(
            &registry,
            "markdown-preview",
            &serde_json::json!({ "markdown": "# 标题", "wrap": false }),
        );
        assert_eq!(
            ok,
            Ok(WidgetProps::MarkdownPreview {
                markdown: "# 标题".to_string(),
                wrap: false,
            })
        );
        // wrap 缺省为 true。
        assert_eq!(
            parse_widget_props(
                &registry,
                "markdown-preview",
                &serde_json::json!({ "markdown": "x" })
            ),
            Ok(WidgetProps::MarkdownPreview {
                markdown: "x".to_string(),
                wrap: true,
            })
        );
        assert!(matches!(
            parse_widget_props(&registry, "unknown", &serde_json::json!({})),
            Err(WidgetError::UnknownKind(_))
        ));
        assert!(matches!(
            parse_widget_props(&registry, "markdown-preview", &serde_json::json!([1])),
            Err(WidgetError::NotObject { .. })
        ));
        assert!(matches!(
            parse_widget_props(&registry, "markdown-preview", &serde_json::json!({})),
            Err(WidgetError::MissingProp { .. })
        ));
        assert!(matches!(
            parse_widget_props(
                &registry,
                "markdown-preview",
                &serde_json::json!({ "markdown": 1 })
            ),
            Err(WidgetError::InvalidProp { .. })
        ));
        assert!(matches!(
            parse_widget_props(&registry, "code-block", &serde_json::json!({ "code": 1 })),
            Err(WidgetError::InvalidProp { .. })
        ));
        assert_eq!(
            parse_widget_props(
                &registry,
                "code-block",
                &serde_json::json!({ "code": "let x = 1;", "language": "rust" })
            ),
            Ok(WidgetProps::CodeBlock {
                code: "let x = 1;".to_string(),
                language: Some("rust".to_string()),
            })
        );
    }

    #[test]
    fn markdown_parser_covers_headings_lists_quotes_and_fences() {
        let blocks = parse_markdown(
            "# 标题\n\n正文 **加粗**\n\n- 一\n- 二\n\n1. 有序\n\n> 引用\n\n```rust\nfn main() {}\n```\n\n---\n",
        );
        assert_eq!(
            blocks,
            vec![
                MarkdownBlock::Heading {
                    level: 1,
                    text: "标题".to_string()
                },
                MarkdownBlock::Paragraph("正文 **加粗**".to_string()),
                MarkdownBlock::Bullet("一".to_string()),
                MarkdownBlock::Bullet("二".to_string()),
                MarkdownBlock::Ordered {
                    number: 1,
                    text: "有序".to_string()
                },
                MarkdownBlock::Quote("引用".to_string()),
                MarkdownBlock::CodeFence {
                    language: Some("rust".to_string()),
                    code: "fn main() {}".to_string()
                },
                MarkdownBlock::Rule,
            ]
        );
        // 未闭合围栏也要收成一个块，不能丢内容。
        assert_eq!(
            parse_markdown("```\nunclosed"),
            vec![MarkdownBlock::CodeFence {
                language: None,
                code: "unclosed".to_string()
            }]
        );
    }

    #[test]
    fn inline_parser_marks_bold_italic_and_code() {
        assert_eq!(
            parse_inline("前 **粗** 后 `码` 和 *斜*"),
            vec![
                InlineSpan {
                    text: "前 ".to_string(),
                    code: false,
                    bold: false,
                    italic: false
                },
                InlineSpan {
                    text: "粗".to_string(),
                    code: false,
                    bold: true,
                    italic: false
                },
                InlineSpan {
                    text: " 后 ".to_string(),
                    code: false,
                    bold: false,
                    italic: false
                },
                InlineSpan {
                    text: "码".to_string(),
                    code: true,
                    bold: false,
                    italic: false
                },
                InlineSpan {
                    text: " 和 ".to_string(),
                    code: false,
                    bold: false,
                    italic: false
                },
                InlineSpan {
                    text: "斜".to_string(),
                    code: false,
                    bold: false,
                    italic: true
                },
            ]
        );
        // 未闭合标记按普通文本处理。
        assert_eq!(
            parse_inline("**未闭合"),
            vec![InlineSpan {
                text: "**未闭合".to_string(),
                code: false,
                bold: false,
                italic: false
            }]
        );
    }

    fn rect(hit: Option<&str>) -> DrawCmd {
        DrawCmd::Rect {
            x: 10.0,
            y: 10.0,
            width: 40.0,
            height: 40.0,
            fill: None,
            stroke: None,
            corner_radius: 0.0,
            hit_id: hit.map(str::to_string),
        }
    }

    #[test]
    fn canvas_hit_test_skips_background_commands_without_hit_ids() {
        // 回归：命中测试必须跳过没有 `hit_id` 的装饰指令，而不是提前返回 None。
        let commands = vec![
            DrawCmd::Rect {
                x: 0.0,
                y: 0.0,
                width: 200.0,
                height: 200.0,
                fill: Some(ColorToken::Surface),
                stroke: None,
                corner_radius: 0.0,
                hit_id: None,
            },
            rect(Some("under")),
        ];
        assert_eq!(
            hit_test(&commands, Point { x: 20.0, y: 20.0 }),
            Some("under".to_string())
        );
        // 点到背景但没点到任何交互指令：返回 None。
        assert_eq!(hit_test(&commands, Point { x: 180.0, y: 180.0 }), None);
    }

    #[test]
    fn canvas_hit_test_prefers_topmost_and_respects_shapes() {
        let commands = vec![
            rect(Some("under")),
            DrawCmd::Circle {
                center: Point { x: 30.0, y: 30.0 },
                radius: 5.0,
                fill: None,
                stroke: None,
                hit_id: Some("dot".to_string()),
            },
        ];
        // 圆心在矩形内：后画的圆优先。
        assert_eq!(
            hit_test(&commands, Point { x: 30.0, y: 30.0 }),
            Some("dot".to_string())
        );
        // 矩形内但圆外：命中矩形。
        assert_eq!(
            hit_test(&commands, Point { x: 12.0, y: 12.0 }),
            Some("under".to_string())
        );
        // 完全在外：无命中。
        assert_eq!(hit_test(&commands, Point { x: 100.0, y: 100.0 }), None);
    }

    #[test]
    fn canvas_line_hit_test_uses_stroke_tolerance() {
        let commands = vec![DrawCmd::Line {
            from: Point { x: 0.0, y: 0.0 },
            to: Point { x: 100.0, y: 0.0 },
            color: ColorToken::Primary,
            width: 2.0,
            hit_id: Some("line".to_string()),
        }];
        assert_eq!(
            hit_test(&commands, Point { x: 50.0, y: 1.0 }),
            Some("line".to_string())
        );
        assert_eq!(hit_test(&commands, Point { x: 50.0, y: 20.0 }), None);
        assert_eq!(
            hit_test(&commands, Point { x: -20.0, y: 50.0 }),
            None,
            "线段的延长线上不算命中"
        );
    }

    #[test]
    fn canvas_text_hit_box_covers_the_text_extent() {
        let commands = vec![DrawCmd::Text {
            position: Point { x: 10.0, y: 20.0 },
            text: "abcd".to_string(),
            color: ColorToken::Muted,
            size: 10.0,
            hit_id: Some("label".to_string()),
        }];
        assert_eq!(
            hit_test(&commands, Point { x: 15.0, y: 25.0 }),
            Some("label".to_string())
        );
        assert_eq!(hit_test(&commands, Point { x: 200.0, y: 25.0 }), None);
    }

    #[test]
    fn icon_names_fall_back_to_puzzle() {
        assert_eq!(icon_for_name("book-open"), IconName::BookOpen);
        assert_eq!(icon_for_name("puzzle"), IconName::Puzzle);
        assert_eq!(icon_for_name("not-a-real-icon"), IconName::Puzzle);
    }
}
