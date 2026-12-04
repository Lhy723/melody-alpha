//! `code-view` 原生槽：行号 + 轻量高亮 + 行选择的只读代码视图。
//!
//! # props（JSON，缺省字段全部有默认值）
//!
//! ```json
//! {
//!   "code": "fn main() {}\n",     // 必填，字符串，上限 16 KiB（协议文本上限）
//!   "language": "rust",           // 可选，高亮用的语言标签
//!   "path": "src/main.rs",        // 可选，展示 + 回传
//!   "start_line": 1,              // 可选，第一行在文件里的行号（默认 1）
//!   "selected": [3, 5]            // 可选，[from, to]，文件行号闭区间（1 起）
//! }
//! ```
//!
//! `selected` 是「插件声明的选择」：宿主只在声明值变化时重新落位，用户点击
//! 之后以本地选择为准（否则每次重绘都会把用户的选择顶回去）。
//!
//! # 交互
//!
//! - 点击行：选中该行；再点同一行取消选择；
//! - Shift + 点击：以原锚点扩展范围（越界自动裁剪到 `[start_line, 末行]`）；
//! - 选择非空时右上角出现「加入对话」，点击回传
//!   `UiEvent::WidgetEvent { event: "add_to_chat" }`，payload 形状见
//!   [`add_to_chat_payload`]：
//!
//! ```json
//! { "path": "src/main.rs" | null, "from": 3, "to": 5, "language": "rust" | null,
//!   "text": "第 3 行\n第 4 行\n第 5 行" }
//! ```
//!
//! 颜色全部来自 [`TokenPalette`]：关键词 → `accent`、字符串 → `success`、
//! 注释 → `muted`、普通文本 → `foreground`。

use std::{cell::RefCell, ops::Range, rc::Rc};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{h_flex, v_flex, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{mono_font, tint, WidgetRuntime, WIDGET_LINE_HEIGHT};
use crate::plugins::renderer::{
    TokenPalette, ViewRenderContext, WidgetError, WidgetKind, WidgetRuntimeHandle,
};
use melody_plugin_api::{Spacing, UiEvent};

/// 单个代码视图的正文上限（字节）：沿用协议里 `text` 节点的上限（16 KiB）。
pub const MAX_CODE_VIEW_BYTES: usize = melody_plugin_api::MAX_TEXT_LEN;
/// 代码视图的最大可视高度；超过后窗口化渲染。
pub const CODE_VIEW_MAX_HEIGHT: f32 = 440.0;
/// 窗口上下各多渲染几行。
pub const CODE_VIEW_OVERSCAN: usize = 8;
/// 行号列宽度。
pub const GUTTER_WIDTH: f32 = 46.0;

/// `code-view` 的解析结果。
#[derive(Clone, Debug, PartialEq)]
pub struct CodeViewProps {
    /// 代码正文。
    pub code: String,
    /// 语言标签。
    pub language: Option<String>,
    /// 文件路径。
    pub path: Option<String>,
    /// 第一行的文件行号（1 起）。
    pub start_line: u32,
    /// 插件声明的选中范围（文件行号，闭区间）。
    pub selected: Option<(u32, u32)>,
}

impl CodeViewProps {
    /// 代码总行数（空串按 1 行算，行号列不会凭空消失）。
    pub fn line_count(&self) -> usize {
        self.code.lines().count().max(1)
    }

    /// 文件行号范围 `[first, last]`。
    pub fn line_bounds(&self) -> LineBounds {
        let last = self.start_line.saturating_add(self.line_count() as u32 - 1);
        LineBounds {
            first: self.start_line,
            last,
        }
    }
}

/// 行号范围（闭区间，1 起）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineBounds {
    /// 第一行。
    pub first: u32,
    /// 最后一行。
    pub last: u32,
}

impl LineBounds {
    /// 把任意行号裁剪到范围内。
    pub fn clamp(&self, line: u32) -> u32 {
        line.clamp(self.first, self.last.max(self.first))
    }
}

/// 一次行选择：锚点 + 光标，范围取两者的闭区间。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodeSelection {
    /// 起点（Shift 扩展时保持不变）。
    pub anchor: u32,
    /// 当前行。
    pub cursor: u32,
}

impl CodeSelection {
    /// 单行选择。
    pub fn single(line: u32) -> Self {
        Self {
            anchor: line,
            cursor: line,
        }
    }

    /// 选中范围（闭区间）。
    pub fn range(&self) -> (u32, u32) {
        (self.anchor.min(self.cursor), self.anchor.max(self.cursor))
    }

    /// 某行是否被选中。
    pub fn contains(&self, line: u32) -> bool {
        let (from, to) = self.range();
        line >= from && line <= to
    }
}

/// 点击一行的新选择。
///
/// - 不按 Shift：点击已唯一选中的行 → 取消选择（`None`）；否则变成单行选择；
/// - 按 Shift：有旧选择就保留锚点、移动光标；没有就退化成单行选择；
/// - 两种路径都会把行号裁剪到 [`LineBounds`]。
pub fn apply_line_click(
    current: Option<CodeSelection>,
    line: u32,
    extend: bool,
    bounds: LineBounds,
) -> Option<CodeSelection> {
    let line = bounds.clamp(line);
    if extend {
        return Some(match current {
            Some(selection) => CodeSelection {
                anchor: bounds.clamp(selection.anchor),
                cursor: line,
            },
            None => CodeSelection::single(line),
        });
    }
    match current {
        Some(selection) if selection.range() == (line, line) => None,
        _ => Some(CodeSelection::single(line)),
    }
}

/// 需要挂载的行区间 `[start, end)`（窗口化，复用虚拟列表的思路）。
pub fn visible_rows(
    total_rows: usize,
    viewport_height: f32,
    offset_y: f32,
    overscan: usize,
) -> Range<usize> {
    super::super::virtual_list::visible_range(
        total_rows,
        WIDGET_LINE_HEIGHT,
        viewport_height,
        offset_y,
        overscan,
    )
}

// ---------------------------------------------------------------------------
// 轻量高亮（关键词 / 字符串 / 注释）
// ---------------------------------------------------------------------------

/// 高亮类别。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HighlightToken {
    /// 普通文本。
    Plain,
    /// 关键词。
    Keyword,
    /// 字符串字面量。
    Str,
    /// 注释。
    Comment,
}

/// 一段同色文本。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HighlightSpan {
    /// 文本（已把制表符展开成空格）。
    pub text: String,
    /// 类别。
    pub token: HighlightToken,
}

/// 跨行的块注释状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HighlightState {
    /// 上一行结束时是否还在 `/* ... */` 里。
    pub in_block_comment: bool,
}

/// 关键词表族。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeywordSet {
    /// 不做关键词着色。
    None,
    /// Rust。
    Rust,
    /// JavaScript / TypeScript。
    Js,
    /// Python。
    Python,
    /// Go。
    Go,
    /// C / C++。
    C,
    /// Shell。
    Shell,
}

impl KeywordSet {
    fn keywords(self) -> &'static [&'static str] {
        match self {
            Self::None => &[],
            Self::Rust => &[
                "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else",
                "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match",
                "mod", "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct",
                "super", "trait", "true", "type", "unsafe", "use", "where", "while",
            ],
            Self::Js => &[
                "async",
                "await",
                "break",
                "case",
                "catch",
                "class",
                "const",
                "continue",
                "default",
                "delete",
                "do",
                "else",
                "export",
                "extends",
                "false",
                "finally",
                "for",
                "from",
                "function",
                "if",
                "import",
                "in",
                "instanceof",
                "let",
                "new",
                "null",
                "return",
                "static",
                "super",
                "switch",
                "this",
                "throw",
                "true",
                "try",
                "typeof",
                "var",
                "void",
                "while",
                "yield",
            ],
            Self::Python => &[
                "and", "as", "assert", "async", "await", "break", "class", "continue", "def",
                "del", "elif", "else", "except", "False", "finally", "for", "from", "global", "if",
                "import", "in", "is", "lambda", "None", "nonlocal", "not", "or", "pass", "raise",
                "return", "True", "try", "while", "with", "yield",
            ],
            Self::Go => &[
                "break",
                "case",
                "chan",
                "const",
                "continue",
                "default",
                "defer",
                "else",
                "fallthrough",
                "for",
                "func",
                "go",
                "goto",
                "if",
                "import",
                "interface",
                "map",
                "package",
                "range",
                "return",
                "select",
                "struct",
                "switch",
                "type",
                "var",
            ],
            Self::C => &[
                "auto", "break", "case", "char", "const", "continue", "default", "do", "double",
                "else", "enum", "extern", "float", "for", "goto", "if", "inline", "int", "long",
                "register", "return", "short", "signed", "sizeof", "static", "struct", "switch",
                "typedef", "union", "unsigned", "void", "volatile", "while",
            ],
            Self::Shell => &[
                "case", "do", "done", "elif", "else", "esac", "fi", "for", "function", "if", "in",
                "then", "until", "while",
            ],
        }
    }
}

/// 从语言标签推断关键词表族（大小写不敏感，容忍 `rs` / `ts` 之类的短名）。
pub fn keyword_set(language: Option<&str>) -> KeywordSet {
    let Some(language) = language else {
        return KeywordSet::None;
    };
    match language.trim().to_ascii_lowercase().as_str() {
        "rust" | "rs" => KeywordSet::Rust,
        "js" | "jsx" | "javascript" | "ts" | "tsx" | "typescript" => KeywordSet::Js,
        "py" | "python" => KeywordSet::Python,
        "go" | "golang" => KeywordSet::Go,
        "c" | "h" | "cc" | "cpp" | "c++" | "hpp" | "objc" => KeywordSet::C,
        "sh" | "bash" | "zsh" | "shell" => KeywordSet::Shell,
        _ => KeywordSet::None,
    }
}

fn is_keyword(word: &str, set: KeywordSet) -> bool {
    set.keywords().binary_search(&word).is_ok()
}

fn push_span(spans: &mut Vec<HighlightSpan>, text: &str, token: HighlightToken) {
    if text.is_empty() {
        return;
    }
    match spans.last_mut() {
        Some(last) if last.token == token => last.text.push_str(text),
        _ => spans.push(HighlightSpan {
            text: text.to_string(),
            token,
        }),
    }
}

/// 逐行高亮：只认关键词 / 字符串 / 注释三类，跨行状态只有块注释。
///
/// 输入应当是「制表符已展开」的文本（宿主在渲染前替换），返回的 spans 按字节
/// 顺序拼起来恒等于输入行，可以直接喂给 `StyledText::with_runs`。
pub fn highlight_line(
    line: &str,
    set: KeywordSet,
    state: &mut HighlightState,
) -> Vec<HighlightSpan> {
    let mut spans: Vec<HighlightSpan> = Vec::new();
    let mut idx = 0usize;
    let len = line.len();
    while idx < len {
        if state.in_block_comment {
            match line[idx..].find("*/") {
                Some(close) => {
                    push_span(
                        &mut spans,
                        &line[idx..idx + close + 2],
                        HighlightToken::Comment,
                    );
                    idx += close + 2;
                    state.in_block_comment = false;
                }
                None => {
                    push_span(&mut spans, &line[idx..], HighlightToken::Comment);
                    idx = len;
                }
            }
            continue;
        }
        let rest = &line[idx..];
        if rest.starts_with("//") {
            push_span(&mut spans, rest, HighlightToken::Comment);
            break;
        }
        if let Some(after) = rest.strip_prefix("/*") {
            match after.find("*/") {
                Some(close) => {
                    let end = idx + 2 + close + 2;
                    push_span(&mut spans, &line[idx..end], HighlightToken::Comment);
                    idx = end;
                }
                None => {
                    push_span(&mut spans, rest, HighlightToken::Comment);
                    state.in_block_comment = true;
                    break;
                }
            }
            continue;
        }
        let Some(character) = rest.chars().next() else {
            break;
        };
        let width = character.len_utf8();
        if character == '"' || character == '\'' || character == '`' {
            let mut end = idx + width;
            let mut escaped = false;
            let mut closed = false;
            for (offset, current) in line[end..].char_indices() {
                if escaped {
                    escaped = false;
                    continue;
                }
                if current == '\\' {
                    escaped = true;
                    continue;
                }
                if current == character {
                    end = idx + width + offset + current.len_utf8();
                    closed = true;
                    break;
                }
            }
            if !closed {
                end = len;
            }
            push_span(&mut spans, &line[idx..end], HighlightToken::Str);
            idx = end;
            continue;
        }
        if character.is_alphanumeric() || character == '_' {
            // 标识符 / 数字：整段切出来，再按关键词表判定。
            let mut word_end = idx + width;
            for (offset, current) in line[word_end..].char_indices() {
                if current.is_alphanumeric() || current == '_' {
                    word_end = idx + width + offset + current.len_utf8();
                } else {
                    break;
                }
            }
            let word = &line[idx..word_end];
            if is_keyword(word, set) {
                push_span(&mut spans, word, HighlightToken::Keyword);
            } else {
                push_span(&mut spans, word, HighlightToken::Plain);
            }
            idx = word_end;
            continue;
        }
        push_span(&mut spans, &line[idx..idx + width], HighlightToken::Plain);
        idx += width;
    }
    spans
}

/// 高亮类别的语义色。
pub fn token_color(token: HighlightToken, palette: &TokenPalette) -> Hsla {
    match token {
        HighlightToken::Plain => palette.foreground,
        HighlightToken::Keyword => palette.accent,
        HighlightToken::Str => palette.success,
        HighlightToken::Comment => palette.muted,
    }
}

// ---------------------------------------------------------------------------
// 解析 props
// ---------------------------------------------------------------------------

/// 解析 `code-view` 的 props。
pub fn parse_props(
    kind: &str,
    map: &serde_json::Map<String, serde_json::Value>,
) -> Result<CodeViewProps, WidgetError> {
    let code = map
        .get("code")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| WidgetError::InvalidProp {
            kind: kind.to_string(),
            prop: "code",
            expected: "字符串",
        })?;
    if code.len() > MAX_CODE_VIEW_BYTES {
        return Err(WidgetError::PropTooLarge {
            kind: kind.to_string(),
            prop: "code",
            limit: MAX_CODE_VIEW_BYTES,
        });
    }
    let language = optional_string(kind, map, "language")?;
    let path = optional_string(kind, map, "path")?;
    let start_line = match map.get("start_line") {
        None | Some(serde_json::Value::Null) => 1,
        Some(value) => value
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .filter(|value| *value >= 1)
            .ok_or_else(|| WidgetError::InvalidProp {
                kind: kind.to_string(),
                prop: "start_line",
                expected: "从 1 开始的正整数",
            })?,
    };
    let selected = match map.get("selected") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Array(items)) if items.len() == 2 => {
            let from = items
                .first()
                .and_then(serde_json::Value::as_u64)
                .and_then(|value| u32::try_from(value).ok());
            let to = items
                .get(1)
                .and_then(serde_json::Value::as_u64)
                .and_then(|value| u32::try_from(value).ok());
            match (from, to) {
                (Some(from), Some(to)) => Some((from.min(to), from.max(to))),
                _ => {
                    return Err(WidgetError::InvalidProp {
                        kind: kind.to_string(),
                        prop: "selected",
                        expected: "[起始行, 结束行] 两个正整数",
                    });
                }
            }
        }
        Some(_) => {
            return Err(WidgetError::InvalidProp {
                kind: kind.to_string(),
                prop: "selected",
                expected: "[起始行, 结束行] 两个正整数",
            });
        }
    };
    Ok(CodeViewProps {
        code: code.to_string(),
        language,
        path,
        start_line,
        selected,
    })
}

fn optional_string(
    kind: &str,
    map: &serde_json::Map<String, serde_json::Value>,
    prop: &'static str,
) -> Result<Option<String>, WidgetError> {
    match map.get(prop) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(value) => value
            .as_str()
            .map(|value| Some(value.to_string()))
            .ok_or_else(|| WidgetError::InvalidProp {
                kind: kind.to_string(),
                prop,
                expected: "字符串",
            }),
    }
}

/// 「加入对话」的 payload。
pub fn add_to_chat_payload(props: &CodeViewProps, selection: CodeSelection) -> serde_json::Value {
    let (from, to) = selection.range();
    let text = props
        .code
        .lines()
        .enumerate()
        .filter(|(index, _)| {
            let line = props.start_line.saturating_add(*index as u32);
            line >= from && line <= to
        })
        .map(|(_, line)| line)
        .collect::<Vec<&str>>()
        .join("\n");
    serde_json::json!({
        "path": props.path,
        "from": from,
        "to": to,
        "language": props.language,
        "text": text,
    })
}

// ---------------------------------------------------------------------------
// 渲染
// ---------------------------------------------------------------------------

/// 渲染 `code-view`。
pub fn render(
    props: &CodeViewProps,
    node_id: &str,
    ctx: &ViewRenderContext<'_>,
    runtime: Option<&WidgetRuntimeHandle>,
) -> AnyElement {
    // 没有宿主运行时（设置页预览 / 测试替身）时用一份临时状态渲染：
    // 点击选择不会跨帧保留，但排版、高亮与「加入对话」仍然可用。
    let fallback;
    let runtime = match runtime {
        Some(runtime) => runtime,
        None => {
            fallback = Rc::new(RefCell::new(WidgetRuntime::new()));
            &fallback
        }
    };
    let palette = ctx.palette;
    let key = format!("code:{node_id}");
    let bounds = props.line_bounds();
    let (selection, scroll) = {
        let mut runtime = runtime.borrow_mut();
        let entry = runtime.code_entry(&key);
        if entry.declared != props.selected {
            entry.declared = props.selected;
            entry.selection = props.selected.map(|(from, to)| CodeSelection {
                anchor: bounds.clamp(from),
                cursor: bounds.clamp(to),
            });
        }
        (entry.selection, entry.scroll.clone())
    };

    let total = props.line_count();
    let viewport = {
        let height = f32::from(scroll.bounds().size.height);
        if height > 0. {
            height
        } else {
            CODE_VIEW_MAX_HEIGHT
        }
    };
    let offset_y = f32::from(scroll.offset().y);
    let window = visible_rows(total, viewport, offset_y, CODE_VIEW_OVERSCAN);
    let set = keyword_set(props.language.as_deref());
    let lines: Vec<&str> = props.code.lines().collect();

    let mut rows: Vec<AnyElement> = Vec::with_capacity(window.len());
    if window.start > 0 {
        rows.push(
            div()
                .h(px(window.start as f32 * WIDGET_LINE_HEIGHT))
                .w_full()
                .into_any_element(),
        );
    }
    let mut state = HighlightState::default();
    // 窗口化只渲染可视区，但块注释状态需要从第 0 行推进到窗口起点。
    let mut index = 0usize;
    while index < window.start && index < lines.len() {
        highlight_line(&lines[index].replace('\t', "    "), set, &mut state);
        index += 1;
    }
    for index in window.clone() {
        let Some(line) = lines.get(index) else {
            continue;
        };
        let line_no = props.start_line.saturating_add(index as u32);
        let selected = selection.is_some_and(|selection| selection.contains(line_no));
        let expanded = line.replace('\t', "    ");
        let spans = highlight_line(&expanded, set, &mut state);
        let runs: Vec<TextRun> = spans
            .iter()
            .map(|span| TextRun {
                len: span.text.len(),
                font: mono_font(),
                color: token_color(span.token, &palette),
                background_color: None,
                underline: None,
                strikethrough: None,
            })
            .collect();
        let text = StyledText::new(expanded.clone()).with_runs(runs);
        let runtime_for_click = runtime.clone();
        let key_for_click = key.clone();
        let extend_bounds = bounds;
        rows.push(
            h_flex()
                .id(SharedString::from(format!("code-{node_id}-{index}")))
                .w_full()
                .h(px(WIDGET_LINE_HEIGHT))
                .items_start()
                .cursor_pointer()
                .when(selected, |element| element.bg(tint(palette.primary, 0.10)))
                .hover(|style| style.bg(tint(palette.foreground, 0.04)))
                .on_mouse_down(
                    MouseButton::Left,
                    move |event: &MouseDownEvent, window, _cx| {
                        let mut runtime = runtime_for_click.borrow_mut();
                        let entry = runtime.code_entry(&key_for_click);
                        entry.selection = apply_line_click(
                            entry.selection,
                            line_no,
                            event.modifiers.shift,
                            extend_bounds,
                        );
                        drop(runtime);
                        window.refresh();
                    },
                )
                .child(
                    div()
                        .w(px(GUTTER_WIDTH))
                        .flex_shrink_0()
                        .pr(px(Spacing::Sm.value()))
                        .text_right()
                        .text_size(px(11.))
                        .font_family("monospace")
                        .text_color(if selected {
                            palette.primary
                        } else {
                            palette.muted
                        })
                        .child(format!("{line_no}")),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_size(px(12.))
                        .text_color(palette.foreground)
                        .child(text),
                )
                .into_any_element(),
        );
    }
    if window.end < total {
        rows.push(
            div()
                .h(px((total - window.end) as f32 * WIDGET_LINE_HEIGHT))
                .w_full()
                .into_any_element(),
        );
    }

    let header = h_flex()
        .w_full()
        .items_center()
        .gap(px(Spacing::Xs.value()))
        .px(px(Spacing::Sm.value()))
        .py(px(4.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_size(px(11.))
                .text_color(palette.muted)
                .child(match (props.path.as_deref(), props.language.as_deref()) {
                    (Some(path), Some(language)) => format!("{path} · {language}"),
                    (Some(path), None) => path.to_string(),
                    (None, Some(language)) => language.to_string(),
                    (None, None) => format!("{total} 行"),
                }),
        )
        .when_some(selection, |element, selection| {
            let payload = add_to_chat_payload(props, selection);
            let on_event = ctx.on_event.clone();
            let event_id = node_id.to_string();
            element.child(
                Button::new(SharedString::from(format!("code-add-{node_id}")))
                    .ghost()
                    .small()
                    .label("加入对话")
                    .tooltip("把选中的代码行发给对话")
                    .on_click(move |_, window, cx| {
                        on_event(
                            UiEvent::WidgetEvent {
                                id: event_id.clone(),
                                kind: WidgetKind::CodeView.id().to_string(),
                                event: "add_to_chat".to_string(),
                                payload: payload.clone(),
                            },
                            window,
                            cx,
                        );
                    }),
            )
        });

    v_flex()
        .w_full()
        .min_w_0()
        .rounded(px(6.))
        .border_1()
        .border_color(palette.border)
        .bg(tint(palette.surface, 0.6))
        .child(header)
        .child(
            div()
                .id(SharedString::from(format!("code-scroll-{node_id}")))
                .w_full()
                .max_h(px(CODE_VIEW_MAX_HEIGHT))
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .child(v_flex().w_full().children(rows)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{
        add_to_chat_payload, apply_line_click, highlight_line, keyword_set, parse_props,
        visible_rows, CodeSelection, CodeViewProps, HighlightState, HighlightToken, KeywordSet,
        LineBounds,
    };

    fn bounds() -> LineBounds {
        LineBounds { first: 1, last: 10 }
    }

    #[test]
    fn clicking_a_line_toggles_single_selection() {
        let selection = apply_line_click(None, 5, false, bounds());
        assert_eq!(selection, Some(CodeSelection::single(5)));
        // 再点同一行 → 取消选择。
        assert_eq!(apply_line_click(selection, 5, false, bounds()), None);
        // 点别的行 → 换成新的单行选择。
        assert_eq!(
            apply_line_click(selection, 7, false, bounds()),
            Some(CodeSelection::single(7))
        );
    }

    #[test]
    fn shift_click_extends_from_the_original_anchor() {
        let selection = Some(CodeSelection::single(5));
        let extended = apply_line_click(selection, 8, true, bounds());
        assert_eq!(
            extended,
            Some(CodeSelection {
                anchor: 5,
                cursor: 8
            })
        );
        // 继续 Shift 点击另一侧：锚点不动，只移动光标。
        let flipped = apply_line_click(extended, 2, true, bounds());
        assert_eq!(
            flipped,
            Some(CodeSelection {
                anchor: 5,
                cursor: 2
            })
        );
        // 没有旧选择时 Shift 点击退化成单行。
        assert_eq!(
            apply_line_click(None, 4, true, bounds()),
            Some(CodeSelection::single(4))
        );
    }

    #[test]
    fn selection_is_clipped_to_the_file_range() {
        // 点击越界行 → 裁剪到首 / 末行。
        assert_eq!(
            apply_line_click(None, 0, false, bounds()),
            Some(CodeSelection::single(1))
        );
        assert_eq!(
            apply_line_click(None, 99, false, bounds()),
            Some(CodeSelection::single(10))
        );
        // Shift 扩展的端点也要裁剪。
        let selection = Some(CodeSelection {
            anchor: 2,
            cursor: 3,
        });
        assert_eq!(
            apply_line_click(selection, 99, true, bounds()),
            Some(CodeSelection {
                anchor: 2,
                cursor: 10
            })
        );
        // 锚点本身越界（插件声明的脏值）同样会被夹回来。
        let dirty = Some(CodeSelection {
            anchor: 0,
            cursor: 3,
        });
        assert_eq!(
            apply_line_click(dirty, 6, true, bounds()),
            Some(CodeSelection {
                anchor: 1,
                cursor: 6
            })
        );
    }

    #[test]
    fn selection_range_is_inclusive_and_ordered() {
        let selection = CodeSelection {
            anchor: 8,
            cursor: 3,
        };
        assert_eq!(selection.range(), (3, 8));
        assert!(selection.contains(5));
        assert!(!selection.contains(2));
        assert!(selection.contains(8));
    }

    #[test]
    fn highlighter_splits_keywords_strings_and_comments() {
        let mut state = HighlightState::default();
        let line = "let x = \"hi\"; // note";
        let spans = highlight_line(line, KeywordSet::Rust, &mut state);
        // 拼回去必须等于原行（StyledText::with_runs 的硬要求）。
        let joined: String = spans.iter().map(|span| span.text.as_str()).collect();
        assert_eq!(joined, line);
        assert!(spans
            .iter()
            .any(|span| span.token == HighlightToken::Keyword && span.text == "let"));
        assert!(spans
            .iter()
            .any(|span| span.token == HighlightToken::Str && span.text == "\"hi\""));
        assert!(spans
            .iter()
            .any(|span| span.token == HighlightToken::Comment && span.text == "// note"));
    }

    #[test]
    fn block_comments_continue_across_lines() {
        let mut state = HighlightState::default();
        let first = highlight_line("/* 开头", KeywordSet::Rust, &mut state);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].token, HighlightToken::Comment);
        assert!(state.in_block_comment);
        let second = highlight_line("结束 */ fn main", KeywordSet::Rust, &mut state);
        let joined: String = second.iter().map(|span| span.text.as_str()).collect();
        assert_eq!(joined, "结束 */ fn main");
        assert_eq!(second[0].token, HighlightToken::Comment);
        assert!(!state.in_block_comment);
        assert!(second
            .iter()
            .any(|span| span.token == HighlightToken::Keyword && span.text == "fn"));
    }

    #[test]
    fn unterminated_strings_do_not_eat_the_next_line() {
        let mut state = HighlightState::default();
        let spans = highlight_line("\"abc", KeywordSet::None, &mut state);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].token, HighlightToken::Str);
        assert_eq!(spans[0].text, "\"abc");
        assert!(!state.in_block_comment);
    }

    #[test]
    fn language_tags_map_to_keyword_sets() {
        assert_eq!(keyword_set(Some("rs")), KeywordSet::Rust);
        assert_eq!(keyword_set(Some("TypeScript")), KeywordSet::Js);
        assert_eq!(keyword_set(Some("py")), KeywordSet::Python);
        assert_eq!(keyword_set(Some("bash")), KeywordSet::Shell);
        assert_eq!(keyword_set(None), KeywordSet::None);
    }

    #[test]
    fn visible_rows_windows_and_overscans() {
        // 40 行 × 18px，视口 180px（10 行），向下滚 90px（5 行）。
        let window = visible_rows(40, 180., -90., 2);
        assert_eq!(window.start, 3);
        assert_eq!(window.end, 17);
        // 空内容 / 非法视口不会越界。
        assert_eq!(visible_rows(0, 180., 0., 2), 0..0);
    }

    #[test]
    fn add_to_chat_payload_carries_path_and_lines() {
        let props = CodeViewProps {
            code: "line1\nline2\nline3\nline4".to_string(),
            language: Some("rust".to_string()),
            path: Some("src/main.rs".to_string()),
            start_line: 1,
            selected: None,
        };
        let payload = add_to_chat_payload(
            &props,
            CodeSelection {
                anchor: 2,
                cursor: 3,
            },
        );
        assert_eq!(payload["path"], "src/main.rs");
        assert_eq!(payload["from"], 2);
        assert_eq!(payload["to"], 3);
        assert_eq!(payload["text"], "line2\nline3");
    }

    #[test]
    fn props_defaults_and_validation() {
        let map = serde_json::Map::new();
        let props = parse_props("code-view", &{
            let mut map = map.clone();
            map.insert("code".to_string(), serde_json::json!("fn main() {}"));
            map
        });
        let props = match props {
            Ok(props) => props,
            Err(error) => panic!("必须解析成功：{error}"),
        };
        assert_eq!(props.start_line, 1);
        assert_eq!(props.language, None);
        assert_eq!(props.selected, None);
        assert_eq!(props.line_count(), 1);
        assert_eq!(props.line_bounds(), LineBounds { first: 1, last: 1 });
        // selected 会排成升序。
        let mut with_selected = map;
        with_selected.insert("code".to_string(), serde_json::json!("a\nb\nc"));
        with_selected.insert("selected".to_string(), serde_json::json!([3, 2]));
        let props = match parse_props("code-view", &with_selected) {
            Ok(props) => props,
            Err(error) => panic!("必须解析成功：{error}"),
        };
        assert_eq!(props.selected, Some((2, 3)));
        // 非法 selected / start_line 直接报错。
        assert!(parse_props("code-view", &{
            let mut map = serde_json::Map::new();
            map.insert("code".to_string(), serde_json::json!("x"));
            map.insert("start_line".to_string(), serde_json::json!(0));
            map
        })
        .is_err());
    }
}
