//! `terminal` 原生槽：`alacritty_terminal` 的 VT 解析器 + 原生网格渲染。
//!
//! # props（JSON）
//!
//! ```json
//! {
//!   "pane_id": "melody.demo:main",  // 必填，推流给出的 `<plugin_id>:<local>`，原样使用
//!   "title": "构建输出",             // 可选，头部标题
//!   "cols": 80,                     // 可选，首帧尺寸（实测到可视区后自动 resize）
//!   "rows": 24                      // 可选
//! }
//! ```
//!
//! # 数据流
//!
//! 页面在渲染前把 `PluginCenter` 里按面板缓冲的 `TerminalOutput` 字节转存到
//! [`super::WidgetRuntime`]；本槽在渲染时把它们喂给 `Term`（VT 解析），再按
//! 可见区读网格。键盘输入 / 尺寸变化只入队，渲染结束后由页面统一调用
//! `send_terminal_input` / `resize_terminal`——渲染期间不碰插件中心。
//!
//! # 尺寸
//!
//! 宿主拿不到等宽字形的 advance，按 [`MONO_CHAR_WIDTH`] × [`WIDGET_LINE_HEIGHT`]
//! 估算行列；可视区尺寸由 `ScrollHandle` 在 prepaint 阶段写入的 bounds 提供
//! （只用来量尺寸，不承载滚动——滚动由 `Term` 的 display_offset 负责）。
//!
//! # 红线
//!
//! 本模块零 `unsafe`；`alacritty_terminal` 依赖内部有 `unsafe`（PTY / 信号
//! 处理等），属于依赖，不在本仓红线内。

use std::{cell::RefCell, ops::RangeInclusive, rc::Rc};

use alacritty_terminal::{
    event::VoidListener,
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point as GridPoint},
    term::{cell::Flags, color::Colors, Term},
    vte::ansi::{Color, NamedColor, Processor},
};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{runtime_unavailable, tint, TerminalOutbound, MONO_CHAR_WIDTH, WIDGET_LINE_HEIGHT};
use crate::plugins::renderer::{TokenPalette, ViewRenderContext, WidgetError, WidgetRuntimeHandle};
use melody_plugin_api::Spacing;

/// 终端可视区最大高度。
pub const TERMINAL_MAX_HEIGHT: f32 = 480.0;
/// 终端内容容器的内边距（四边各 4px，与 `.p(px(4.))` 保持一致）。
pub const TERMINAL_PADDING: f32 = 4.0;
/// 滚动历史行数（每面板）。
pub const TERMINAL_SCROLLBACK: usize = 2000;
/// 单帧最多消费的字节数（宿主每面板缓冲上限就是 256 KiB）。
pub const MAX_FEED_BYTES: usize = 256 * 1024;
/// 列数下限。
pub const MIN_COLUMNS: u16 = 20;
/// 列数上限。
pub const MAX_COLUMNS: u16 = 400;
/// 行数下限。
pub const MIN_ROWS: u16 = 4;
/// 行数上限。
pub const MAX_ROWS: u16 = 200;

/// 由可视区外框（含 [`TERMINAL_PADDING`]）推出终端行列数。
///
/// 量到的是**含内边距**的外框：左右 / 上下各 4px 都不属于文字区域，不扣掉
/// 就会多算一列 / 一行，最右侧字符与最末一行被 `overflow_hidden` 截掉。
fn terminal_grid(outer_width: f32, outer_height: f32) -> (u16, u16) {
    let text_width = (outer_width - TERMINAL_PADDING * 2.).max(0.);
    let text_height = (outer_height - TERMINAL_PADDING * 2.).max(0.);
    let columns = (text_width / MONO_CHAR_WIDTH)
        .floor()
        .clamp(f32::from(MIN_COLUMNS), f32::from(MAX_COLUMNS)) as u16;
    let rows = (text_height / WIDGET_LINE_HEIGHT)
        .floor()
        .clamp(f32::from(MIN_ROWS), f32::from(MAX_ROWS)) as u16;
    (columns, rows)
}

/// 终端的语义色：把 `alacritty` 的 `Color` 归一化成可比较的形式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TermColor {
    /// 默认前景。
    Foreground,
    /// 默认背景。
    Background,
    /// 16 色 / 256 色索引。
    Ansi(u8),
    /// 真彩色。
    Rgb(u8, u8, u8),
}

impl TermColor {
    fn from_alacritty(color: Color) -> Self {
        match color {
            Color::Named(NamedColor::Foreground) => Self::Foreground,
            Color::Named(NamedColor::Background) => Self::Background,
            Color::Named(named) => Self::Ansi(named as u8),
            Color::Indexed(index) => Self::Ansi(index),
            Color::Spec(rgb) => Self::Rgb(rgb.r, rgb.g, rgb.b),
        }
    }
}

/// 一个可见单元格。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalCell {
    /// 字符（宽字符的占位格是空格）。
    pub c: char,
    /// 前景。
    pub fg: TermColor,
    /// 背景。
    pub bg: TermColor,
    /// 加粗。
    pub bold: bool,
    /// 斜体。
    pub italic: bool,
    /// 下划线。
    pub underline: bool,
}

impl TerminalCell {
    /// 空白格。
    pub const fn blank() -> Self {
        Self {
            c: ' ',
            fg: TermColor::Foreground,
            bg: TermColor::Background,
            bold: false,
            italic: false,
            underline: false,
        }
    }
}

/// 网格尺寸。
#[derive(Clone, Copy, Debug)]
struct PaneSize {
    columns: usize,
    screen_lines: usize,
}

impl Dimensions for PaneSize {
    fn total_lines(&self) -> usize {
        self.screen_lines
    }

    fn screen_lines(&self) -> usize {
        self.screen_lines
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

/// 一个终端面板的 VT 状态。
pub struct TerminalPane {
    term: Term<VoidListener>,
    processor: Processor,
    cols: u16,
    rows: u16,
}

impl std::fmt::Debug for TerminalPane {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TerminalPane")
            .field("cols", &self.cols)
            .field("rows", &self.rows)
            .finish_non_exhaustive()
    }
}

impl TerminalPane {
    /// 按给定行列建一个空终端。
    pub fn new(cols: u16, rows: u16) -> Self {
        let cols = cols.clamp(MIN_COLUMNS, MAX_COLUMNS);
        let rows = rows.clamp(MIN_ROWS, MAX_ROWS);
        let size = PaneSize {
            columns: usize::from(cols),
            screen_lines: usize::from(rows),
        };
        let config = alacritty_terminal::term::Config {
            scrolling_history: TERMINAL_SCROLLBACK,
            ..Default::default()
        };
        Self {
            term: Term::new(config, &size, VoidListener),
            processor: Processor::new(),
            cols,
            rows,
        }
    }

    /// 清空内容并换成新的行列（面板换 id 时用）。
    pub fn reset(&mut self, cols: u16, rows: u16) {
        *self = Self::new(cols, rows);
    }

    /// 喂一段字节给 VT 解析器（单次最多 [`MAX_FEED_BYTES`]）。
    pub fn feed(&mut self, bytes: &[u8]) {
        let len = bytes.len().min(MAX_FEED_BYTES);
        if len == 0 {
            return;
        }
        self.processor.advance(&mut self.term, &bytes[..len]);
    }

    /// 改变尺寸（不变则什么都不做）。
    pub fn resize(&mut self, cols: u16, rows: u16) {
        let cols = cols.clamp(MIN_COLUMNS, MAX_COLUMNS);
        let rows = rows.clamp(MIN_ROWS, MAX_ROWS);
        if cols == self.cols && rows == self.rows {
            return;
        }
        self.term.resize(PaneSize {
            columns: usize::from(cols),
            screen_lines: usize::from(rows),
        });
        self.cols = cols;
        self.rows = rows;
    }

    /// 当前列数。
    pub fn columns(&self) -> u16 {
        self.cols
    }

    /// 当前行数。
    pub fn screen_rows(&self) -> u16 {
        self.rows
    }

    /// 滚动（正数向上翻历史，负数回到底部）。
    pub fn scroll(&mut self, lines: i32) {
        self.term.scroll_display(Scroll::Delta(lines));
    }

    /// 翻页（`PageUp` 向上）。
    pub fn scroll_page(&mut self, up: bool) {
        self.term
            .scroll_display(if up { Scroll::PageUp } else { Scroll::PageDown });
    }

    /// 回到最底部。
    pub fn scroll_to_bottom(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    /// 当前向上翻了多少行。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    /// 光标键模式（DECCKM）。
    pub fn app_cursor(&self) -> bool {
        self.term
            .mode()
            .contains(alacritty_terminal::term::TermMode::APP_CURSOR)
    }

    /// 可见区快照（行 × 列）。滚动位置由 `display_offset` 决定。
    pub fn snapshot(&self) -> Vec<Vec<TerminalCell>> {
        let grid = self.term.grid();
        let offset = grid.display_offset() as i32;
        let mut rows = Vec::with_capacity(usize::from(self.rows));
        for row in 0..usize::from(self.rows) {
            let line = Line(row as i32 - offset);
            let mut cells = Vec::with_capacity(usize::from(self.cols));
            for column in 0..usize::from(self.cols) {
                let cell = &grid[GridPoint::new(line, Column(column))];
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER)
                    || cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    cells.push(TerminalCell::blank());
                    continue;
                }
                let mut fg = TermColor::from_alacritty(cell.fg);
                let mut bg = TermColor::from_alacritty(cell.bg);
                if cell.flags.contains(Flags::INVERSE) {
                    std::mem::swap(&mut fg, &mut bg);
                }
                cells.push(TerminalCell {
                    c: if cell.c == '\0' { ' ' } else { cell.c },
                    fg,
                    bg,
                    bold: cell.flags.contains(Flags::BOLD),
                    italic: cell.flags.contains(Flags::ITALIC),
                    underline: cell.flags.contains(Flags::ALL_UNDERLINES),
                });
            }
            rows.push(cells);
        }
        rows
    }

    /// 可见区文本（测试用：去掉每行尾部空白）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn screen_text(&self) -> Vec<String> {
        self.snapshot()
            .into_iter()
            .map(|row| {
                let mut line: String = row.into_iter().map(|cell| cell.c).collect();
                while line.ends_with(' ') {
                    line.pop();
                }
                line
            })
            .collect()
    }

    /// 光标位置 `(row, column)`：只在可见区内返回。
    pub fn cursor(&self) -> Option<(usize, usize)> {
        let content = self.term.renderable_content();
        let row = content.cursor.point.line.0 + content.display_offset as i32;
        let column = content.cursor.point.column.0;
        if row < 0 || column >= usize::from(self.cols) {
            return None;
        }
        let row = row as usize;
        if row >= usize::from(self.rows) {
            return None;
        }
        Some((row, column))
    }

    /// 终端调色板（插件可以覆盖 16 色）。
    fn colors(&self) -> &Colors {
        self.term.renderable_content().colors
    }
}

// ---------------------------------------------------------------------------
// 颜色解析
// ---------------------------------------------------------------------------

fn hsla_from_components(red: u8, green: u8, blue: u8) -> Hsla {
    Hsla::from(Rgba {
        r: f32::from(red) / 255.,
        g: f32::from(green) / 255.,
        b: f32::from(blue) / 255.,
        a: 1.,
    })
}

/// 把终端颜色解析成 GPUI 颜色。
///
/// - 真彩色直接用；
/// - 256 色里 `16..=231` 是 6×6×6 色立方，`232..=255` 是灰阶，按标准算法算；
/// - `0..=15` 映射到 [`TokenPalette`] 的语义色（不引入字面色值，主题换肤时
///   终端也跟着换）。
pub fn resolve_color(color: TermColor, colors: &Colors, palette: &TokenPalette) -> Hsla {
    let named = |index: u8| -> Hsla {
        match index {
            0 => palette.background,
            1 | 9 => palette.danger,
            2 | 10 => palette.success,
            3 | 11 => palette.warning,
            4 | 12 => palette.primary,
            5 | 13 => palette.accent,
            6 | 14 => palette.accent,
            7 => palette.foreground,
            8 => palette.muted,
            _ => palette.foreground,
        }
    };
    match color {
        TermColor::Foreground => palette.foreground,
        TermColor::Background => palette.background,
        TermColor::Rgb(r, g, b) => hsla_from_components(r, g, b),
        TermColor::Ansi(index) if index >= 16 => {
            let (r, g, b) = indexed_components(index);
            hsla_from_components(r, g, b)
        }
        TermColor::Ansi(index) => {
            let named_color = match index {
                0 => NamedColor::Black,
                1 => NamedColor::Red,
                2 => NamedColor::Green,
                3 => NamedColor::Yellow,
                4 => NamedColor::Blue,
                5 => NamedColor::Magenta,
                6 => NamedColor::Cyan,
                7 => NamedColor::White,
                8 => NamedColor::BrightBlack,
                9 => NamedColor::BrightRed,
                10 => NamedColor::BrightGreen,
                11 => NamedColor::BrightYellow,
                12 => NamedColor::BrightBlue,
                13 => NamedColor::BrightMagenta,
                14 => NamedColor::BrightCyan,
                _ => NamedColor::BrightWhite,
            };
            match colors[named_color] {
                Some(rgb) => hsla_from_components(rgb.r, rgb.g, rgb.b),
                None => named(index),
            }
        }
    }
}

/// 标准 256 色表里 `16..=255` 的 RGB（纯算法，不含任何字面色值）。
pub fn indexed_components(index: u8) -> (u8, u8, u8) {
    if index >= 232 {
        // 24 级灰阶：8 + 10 * (index - 232)。
        let level = 8u16 + 10u16 * u16::from(index - 232);
        let level = level.min(255) as u8;
        return (level, level, level);
    }
    if index >= 16 {
        let value = u16::from(index - 16);
        let steps = [0u16, 95, 135, 175, 215, 255];
        let r = steps[(value / 36) as usize % 6];
        let g = steps[((value / 6) % 6) as usize];
        let b = steps[(value % 6) as usize];
        return (r as u8, g as u8, b as u8);
    }
    // 0..16 由调用方走语义色；这里给一个安全的兜底。
    (0, 0, 0)
}

// ---------------------------------------------------------------------------
// 键盘编码
// ---------------------------------------------------------------------------

/// 归一化后的按键（把 gpui 的 `Keystroke` 摘出来，便于单测）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalKey {
    /// gpui 的 key（`a` / `enter` / `up` …）。
    pub key: String,
    /// 可打印字符（`key_char`）。
    pub text: Option<String>,
    /// Ctrl。
    pub ctrl: bool,
    /// Alt / Option。
    pub alt: bool,
    /// Shift。
    pub shift: bool,
}

impl TerminalKey {
    /// 从 gpui 的按键事件构造。
    pub fn from_keystroke(keystroke: &Keystroke) -> Self {
        Self {
            key: keystroke.key.clone(),
            text: keystroke.key_char.clone(),
            ctrl: keystroke.modifiers.control,
            alt: keystroke.modifiers.alt,
            shift: keystroke.modifiers.shift,
        }
    }

    /// 单测 / 复用的构造入口。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new(
        key: impl Into<String>,
        text: Option<&str>,
        ctrl: bool,
        alt: bool,
        shift: bool,
    ) -> Self {
        Self {
            key: key.into(),
            text: text.map(str::to_string),
            ctrl,
            alt,
            shift,
        }
    }
}

const ESC: u8 = 27;
const DEL: u8 = 127;

/// 把一个按键编码成终端字节。
///
/// 返回 `None` 表示这个按键不产生输入（纯修饰键 / 未识别的功能键）。
pub fn encode_key(key: &TerminalKey, app_cursor: bool) -> Option<Vec<u8>> {
    let name = key.key.as_str();
    // Ctrl + 字母 / 符号：映射到 C0 控制码（^A = 1 … ^_ = 31）。
    if key.ctrl && !key.alt {
        if let Some(control) = control_byte(&key.key) {
            return Some(vec![control]);
        }
    }
    let cursor = |suffix: u8| -> Vec<u8> {
        let mut bytes = if app_cursor {
            b"\x1bO".to_vec()
        } else {
            b"\x1b[".to_vec()
        };
        bytes.push(suffix);
        bytes
    };
    let sequence = match name {
        "enter" | "return" => Some(b"\r".to_vec()),
        "tab" => Some(if key.shift {
            b"\x1b[Z".to_vec()
        } else {
            b"\t".to_vec()
        }),
        "backspace" => Some(vec![DEL]),
        "escape" => Some(vec![ESC]),
        "space" => Some(vec![b' ']),
        "up" => Some(cursor(b'A')),
        "down" => Some(cursor(b'B')),
        "right" => Some(cursor(b'C')),
        "left" => Some(cursor(b'D')),
        "home" => Some(cursor(b'H')),
        "end" => Some(cursor(b'F')),
        "pageup" => Some(b"\x1b[5~".to_vec()),
        "pagedown" => Some(b"\x1b[6~".to_vec()),
        "insert" => Some(b"\x1b[2~".to_vec()),
        "delete" => Some(b"\x1b[3~".to_vec()),
        "f1" => Some(b"\x1bOP".to_vec()),
        "f2" => Some(b"\x1bOQ".to_vec()),
        "f3" => Some(b"\x1bOR".to_vec()),
        "f4" => Some(b"\x1bOS".to_vec()),
        "f5" => Some(b"\x1b[15~".to_vec()),
        "f6" => Some(b"\x1b[17~".to_vec()),
        "f7" => Some(b"\x1b[18~".to_vec()),
        "f8" => Some(b"\x1b[19~".to_vec()),
        "f9" => Some(b"\x1b[20~".to_vec()),
        "f10" => Some(b"\x1b[21~".to_vec()),
        "f11" => Some(b"\x1b[23~".to_vec()),
        "f12" => Some(b"\x1b[24~".to_vec()),
        _ => None,
    };
    if let Some(bytes) = sequence {
        return Some(bytes);
    }
    // 可打印字符：Alt 前缀 ESC。
    let printable = key
        .text
        .as_deref()
        .filter(|text| !text.is_empty())
        .or_else(|| {
            let mut chars = key.key.chars();
            match (chars.next(), chars.next()) {
                (Some(_), None) => Some(key.key.as_str()),
                _ => None,
            }
        })?;
    let mut bytes = Vec::with_capacity(printable.len() + 1);
    if key.alt {
        bytes.push(ESC);
    }
    bytes.extend_from_slice(printable.as_bytes());
    Some(bytes)
}

/// Ctrl 组合对应的 C0 字节。
fn control_byte(key: &str) -> Option<u8> {
    let mut chars = key.chars();
    let character = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    let character = character.to_ascii_lowercase();
    let code = match character {
        'a'..='z' => character as u8 - b'a' + 1,
        '[' => 27,
        '\\' => 28,
        ']' => 29,
        '^' => 30,
        '_' => 31,
        ' ' => 0,
        _ => return None,
    };
    Some(code)
}

// ---------------------------------------------------------------------------
// 命中测试（鼠标 → 单元格）
// ---------------------------------------------------------------------------

/// 把窗口坐标换算成 `(row, column)`；越界裁剪到网格内，拿到 `None` 表示可视区
/// 还没测出来（首帧）。
pub fn hit_test(
    position: Point<Pixels>,
    bounds: Bounds<Pixels>,
    columns: u16,
    rows: u16,
) -> Option<(usize, usize)> {
    let width = f32::from(bounds.size.width);
    let height = f32::from(bounds.size.height);
    if width <= 0. || height <= 0. || columns == 0 || rows == 0 {
        return None;
    }
    // 文字区从内边距之后开始：窗口坐标必须同步扣掉 `TERMINAL_PADDING`，
    // 否则点击整体偏移半格（行 / 列都会多算）。
    let x = f32::from(position.x) - f32::from(bounds.origin.x) - TERMINAL_PADDING;
    let y = f32::from(position.y) - f32::from(bounds.origin.y) - TERMINAL_PADDING;
    let column = (x / MONO_CHAR_WIDTH).floor();
    let row = (y / WIDGET_LINE_HEIGHT).floor();
    let column = column.clamp(0., f32::from(columns.saturating_sub(1))) as usize;
    let row = row.clamp(0., f32::from(rows.saturating_sub(1))) as usize;
    Some((row, column))
}

// ---------------------------------------------------------------------------
// 解析 props
// ---------------------------------------------------------------------------

/// `terminal` 的解析结果。
#[derive(Clone, Debug, PartialEq)]
pub struct TerminalProps {
    /// 面板 id（推流原样给出）。
    pub pane_id: String,
    /// 标题。
    pub title: Option<String>,
    /// 首帧列数。
    pub cols: u16,
    /// 首帧行数。
    pub rows: u16,
    /// 固定像素高度；`None` 时沿用 480px 上限。
    pub height: Option<f32>,
    /// 填满父容器（`.flex_1().min_h_0()`），用于贴底终端抽屉。
    pub fill: bool,
}

/// 解析 props。
pub fn parse_props(
    kind: &str,
    map: &serde_json::Map<String, serde_json::Value>,
) -> Result<TerminalProps, WidgetError> {
    let pane_id = map
        .get("pane_id")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| WidgetError::InvalidProp {
            kind: kind.to_string(),
            prop: "pane_id",
            expected: "非空字符串（推流给出的 `<plugin_id>:<local>`）",
        })?;
    let title = match map.get("title") {
        None | Some(serde_json::Value::Null) => None,
        Some(value) => Some(
            value
                .as_str()
                .ok_or_else(|| WidgetError::InvalidProp {
                    kind: kind.to_string(),
                    prop: "title",
                    expected: "字符串",
                })?
                .to_string(),
        ),
    };
    let dimension = |prop: &'static str, default: u16| -> Result<u16, WidgetError> {
        match map.get(prop) {
            None | Some(serde_json::Value::Null) => Ok(default),
            Some(value) => {
                let number = value
                    .as_u64()
                    .and_then(|value| u16::try_from(value).ok())
                    .ok_or_else(|| WidgetError::InvalidProp {
                        kind: kind.to_string(),
                        prop,
                        expected: "正整数",
                    })?;
                Ok(number.clamp(1, 1000))
            }
        }
    };
    let height = match map.get("height") {
        None | Some(serde_json::Value::Null) => None,
        Some(value) => {
            let number = value
                .as_f64()
                .filter(|value| value.is_finite() && *value > 0.0)
                .ok_or_else(|| WidgetError::InvalidProp {
                    kind: kind.to_string(),
                    prop: "height",
                    expected: "正数（逻辑像素）",
                })?;
            Some((number as f32).clamp(1.0, 4096.0))
        }
    };
    let fill = match map.get("fill") {
        None | Some(serde_json::Value::Null) => false,
        Some(value) => value.as_bool().ok_or_else(|| WidgetError::InvalidProp {
            kind: kind.to_string(),
            prop: "fill",
            expected: "布尔值",
        })?,
    };
    Ok(TerminalProps {
        pane_id: pane_id.to_string(),
        title,
        cols: dimension("cols", 80)?,
        rows: dimension("rows", 24)?,
        height,
        fill,
    })
}

// ---------------------------------------------------------------------------
// 渲染
// ---------------------------------------------------------------------------

/// 一行的连续同色文本。
struct Run {
    text: String,
    fg: TermColor,
    bg: TermColor,
    bold: bool,
    italic: bool,
    underline: bool,
    /// 这一段的单元格是否在选区内（用语义「选中色」覆盖底色）。
    selected: bool,
    /// 这一段的单元格是否是光标格（用主色画块、底色写字）。
    cursor: bool,
}

fn build_runs(
    row: &[TerminalCell],
    selection: Option<RangeInclusive<usize>>,
    cursor: Option<usize>,
    cursor_visible: bool,
) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    let last_content = row
        .iter()
        .rposition(|cell| cell.c != ' ' || cell.bg != TermColor::Background)
        .unwrap_or(0);
    let last = last_content.max(
        selection
            .as_ref()
            .map(|range| *range.end())
            .unwrap_or(0)
            .min(row.len().saturating_sub(1)),
    );
    for (index, cell) in row.iter().enumerate().take(last + 1) {
        let selected = selection
            .as_ref()
            .is_some_and(|range| range.contains(&index));
        let is_cursor = cursor_visible && cursor == Some(index);
        let same = runs.last().is_some_and(|run| {
            run.fg == cell.fg
                && run.bg == cell.bg
                && run.bold == cell.bold
                && run.italic == cell.italic
                && run.underline == cell.underline
                && run.selected == selected
                && run.cursor == is_cursor
        });
        if same {
            if let Some(run) = runs.last_mut() {
                run.text.push(cell.c);
            }
        } else {
            runs.push(Run {
                text: cell.c.to_string(),
                fg: cell.fg,
                bg: cell.bg,
                bold: cell.bold,
                italic: cell.italic,
                underline: cell.underline,
                selected,
                cursor: is_cursor,
            });
        }
    }
    if runs.is_empty() {
        runs.push(Run {
            text: " ".to_string(),
            fg: TermColor::Foreground,
            bg: TermColor::Background,
            bold: false,
            italic: false,
            underline: false,
            selected: false,
            cursor: false,
        });
    }
    runs
}

/// 选区在某一行的列区间（`None` = 该行没有选中）。
pub fn selection_columns(
    selection: Option<((usize, usize), (usize, usize))>,
    row: usize,
    columns: usize,
) -> Option<RangeInclusive<usize>> {
    let ((start_row, start_col), (end_row, end_col)) = selection?;
    if columns == 0 || row < start_row || row > end_row {
        return None;
    }
    if start_row == end_row {
        let from = start_col.min(end_col).min(columns - 1);
        let to = start_col.max(end_col).min(columns - 1);
        return Some(from..=to);
    }
    if row == start_row {
        return Some(start_col.min(columns - 1)..=columns - 1);
    }
    if row == end_row {
        return Some(0..=end_col.min(columns - 1));
    }
    Some(0..=columns - 1)
}

fn resolve_run_color(
    color: TermColor,
    pane: &Rc<RefCell<TerminalPane>>,
    palette: &TokenPalette,
) -> Hsla {
    match pane.try_borrow() {
        Ok(pane) => resolve_color(color, pane.colors(), palette),
        Err(_) => match color {
            TermColor::Background => palette.background,
            _ => palette.foreground,
        },
    }
}

/// 终端选区的底色（语义「选中色」：主色铺一层低透明度）。
pub(crate) fn selection_tint(palette: &TokenPalette) -> Hsla {
    tint(palette.primary, 0.28)
}

/// 渲染 `terminal`。
pub fn render(
    props: &TerminalProps,
    node_id: &str,
    ctx: &ViewRenderContext<'_>,
    runtime: Option<&WidgetRuntimeHandle>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let Some(runtime) = runtime else {
        return runtime_unavailable(&ctx.palette);
    };
    let palette = ctx.palette;
    let key = format!("terminal:{node_id}");

    // 1) 取出（必要时创建）面板状态、焦点句柄与量尺寸句柄。
    let (pane, focus, measure, bounds_cell, selection) = {
        let mut runtime = runtime.borrow_mut();
        let entry = runtime.terminal_entry(
            &key,
            &props.pane_id,
            props.cols.max(1),
            props.rows.max(1),
            cx.focus_handle(),
        );
        (
            entry.pane.clone(),
            entry.focus.clone(),
            entry.measure.clone(),
            entry.bounds.clone(),
            entry.selection,
        )
    };
    let focused = focus.is_focused(window);

    // 2) 消费积压字节。
    let pending = runtime.borrow_mut().take_pending(&props.pane_id);
    if let Some(bytes) = pending {
        if let Ok(mut pane) = pane.try_borrow_mut() {
            pane.feed(&bytes);
        }
    }

    // 3) 量尺寸 → resize（首帧量不到时请求下一帧再量一次）。
    let measured = measure.bounds();
    let width = f32::from(measured.size.width);
    let height = f32::from(measured.size.height);
    if width > 0. && height > 0. {
        *bounds_cell.borrow_mut() = Some(measured);
        let (cols, rows) = terminal_grid(width, height);
        let current = {
            let pane = pane.borrow();
            (pane.columns(), pane.screen_rows())
        };
        if (cols, rows) != current {
            if let Ok(mut pane) = pane.try_borrow_mut() {
                pane.resize(cols, rows);
            }
            runtime
                .borrow_mut()
                .push_outbound(TerminalOutbound::Resize {
                    pane_id: props.pane_id.clone(),
                    cols,
                    rows,
                });
        }
    } else if !runtime.borrow().measure_requested(&key) {
        // 首帧还没量到尺寸：只请求一次补帧，避免零尺寸容器把重绘打成死循环。
        runtime.borrow_mut().mark_measure_requested(&key);
        window.request_animation_frame();
    }

    // 4) 读网格。
    let (rows, cols, cursor, snapshot) = {
        let pane = pane.borrow();
        (
            pane.screen_rows(),
            pane.columns(),
            pane.cursor(),
            pane.snapshot(),
        )
    };
    let cursor_visible = runtime.borrow().cursor_visible(focused, ctx.motion_enabled);

    // 5) 铺行：每行是若干同色 run（元素数量 = 行数 × 换色次数）。
    let mut grid = v_flex()
        .w_full()
        .min_h_0()
        .font_family("monospace")
        .text_size(px(12.));
    for (index, row) in snapshot.iter().enumerate() {
        let columns_selected = selection_columns(selection, index, usize::from(cols));
        let cursor_column = if focused {
            cursor
                .filter(|(row, _)| *row == index)
                .map(|(_, column)| column)
        } else {
            None
        };
        let runs = build_runs(row, columns_selected, cursor_column, cursor_visible);
        let mut line = h_flex().w_full().h(px(WIDGET_LINE_HEIGHT)).items_center();
        for run in runs {
            // 光标块用主色；选区用「选中色」（主色铺一层低透明度）；
            // 其余格子按 VT 颜色解析。
            let (fg, bg) = if run.cursor {
                (palette.background, palette.primary)
            } else if run.selected {
                (
                    resolve_run_color(run.fg, &pane, &palette),
                    selection_tint(&palette),
                )
            } else {
                (
                    resolve_run_color(run.fg, &pane, &palette),
                    resolve_run_color(run.bg, &pane, &palette),
                )
            };
            let mut cell = div()
                .h_full()
                .flex()
                .items_center()
                .text_color(fg)
                .when(run.bold, |element| element.font_weight(FontWeight::BOLD))
                .when(run.italic, |element| element.italic())
                .when(run.underline, |element| element.underline())
                .child(run.text);
            if run.selected || run.cursor || run.bg != TermColor::Background {
                cell = cell.bg(bg);
            }
            line = line.child(cell);
        }
        grid = grid.child(line);
    }

    let header = h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap(px(Spacing::Xs.value()))
        .px(px(Spacing::Sm.value()))
        .py(px(3.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_size(px(11.))
                .text_color(palette.muted)
                .child(props.title.clone().unwrap_or_else(|| props.pane_id.clone())),
        )
        .child(
            div()
                .text_size(px(10.))
                .text_color(if focused {
                    palette.primary
                } else {
                    palette.muted
                })
                .child(if focused {
                    "已聚焦 · Ctrl+C 发送中断".to_string()
                } else {
                    format!("{cols}×{rows} · 点击聚焦")
                }),
        );

    // 6) 交互：点击聚焦 / 拖选 / 滚轮 / 键盘。
    let runtime_down = runtime.clone();
    let focus_down = focus.clone();
    let pane_down = pane.clone();
    let key_down = key.clone();
    let bounds_down = bounds_cell.clone();
    let on_down = move |event: &MouseDownEvent, window: &mut Window, cx: &mut App| {
        window.focus(&focus_down, cx);
        let bounds = *bounds_down.borrow();
        if let Some(bounds) = bounds {
            let (columns, rows) = pane_down
                .try_borrow()
                .map(|pane| (pane.columns(), pane.screen_rows()))
                .unwrap_or((0, 0));
            if let Some((row, column)) = hit_test(event.position, bounds, columns, rows) {
                runtime_down
                    .borrow_mut()
                    .begin_selection(&key_down, row, column);
            }
        }
        window.refresh();
    };
    let runtime_move = runtime.clone();
    let pane_move = pane.clone();
    let key_move = key.clone();
    let bounds_move = bounds_cell.clone();
    let on_move = move |event: &MouseMoveEvent, window: &mut Window, _cx: &mut App| {
        if event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let bounds = *bounds_move.borrow();
        let Some(bounds) = bounds else {
            return;
        };
        let (columns, rows) = pane_move
            .try_borrow()
            .map(|pane| (pane.columns(), pane.screen_rows()))
            .unwrap_or((0, 0));
        if let Some((row, column)) = hit_test(event.position, bounds, columns, rows) {
            runtime_move
                .borrow_mut()
                .extend_selection(&key_move, row, column);
            window.refresh();
        }
    };
    let runtime_up = runtime.clone();
    let key_up = key.clone();
    let on_up = move |_event: &MouseUpEvent, window: &mut Window, _cx: &mut App| {
        runtime_up.borrow_mut().end_selection(&key_up);
        window.refresh();
    };
    let pane_wheel = pane.clone();
    let on_wheel = move |event: &ScrollEvent, window: &mut Window, cx: &mut App| {
        let lines = match event.delta {
            ScrollDelta::Lines(point) => point.y.round() as i32,
            ScrollDelta::Pixels(point) => (f32::from(point.y) / WIDGET_LINE_HEIGHT).round() as i32,
        };
        if lines == 0 {
            return;
        }
        if let Ok(mut pane) = pane_wheel.try_borrow_mut() {
            pane.scroll(lines);
        }
        // 滚轮只滚终端（不同时把外层页面滚走）。
        cx.stop_propagation();
        window.refresh();
    };
    let runtime_keys = runtime.clone();
    let pane_keys = pane.clone();
    let pane_id_keys = props.pane_id.clone();
    let on_key = move |event: &KeyDownEvent, window: &mut Window, cx: &mut App| {
        let key_name = event.keystroke.key.as_str();
        // Shift+PageUp / PageDown：翻历史（终端自己的滚动，不发给远端）。
        if event.keystroke.modifiers.shift && (key_name == "pageup" || key_name == "pagedown") {
            if let Ok(mut pane) = pane_keys.try_borrow_mut() {
                pane.scroll_page(key_name == "pageup");
            }
            window.refresh();
            cx.stop_propagation();
            return;
        }
        if event.keystroke.modifiers.platform {
            // 平台快捷键（⌘Q / ⌘W …）不拦截，交给宿主。
            return;
        }
        let app_cursor = pane_keys
            .try_borrow()
            .map(|pane| pane.app_cursor())
            .unwrap_or(false);
        let key = TerminalKey::from_keystroke(&event.keystroke);
        let Some(bytes) = encode_key(&key, app_cursor) else {
            return;
        };
        runtime_keys
            .borrow_mut()
            .push_outbound(TerminalOutbound::Input {
                pane_id: pane_id_keys.clone(),
                bytes,
            });
        // 一开始输入就跳回底部（跟真实终端一致）。
        if let Ok(mut pane) = pane_keys.try_borrow_mut() {
            pane.scroll_to_bottom();
        }
        window.refresh();
        cx.stop_propagation();
    };

    let border = if focused {
        palette.primary
    } else {
        palette.border
    };
    let mut panel = v_flex()
        .id(SharedString::from(format!("terminal-{node_id}")))
        .w_full()
        .min_w_0()
        .rounded(px(6.))
        .border_1()
        .border_color(border)
        .bg(palette.background);
    if props.fill {
        panel = panel.flex_1().min_h_0();
    } else if let Some(height) = props.height {
        panel = panel.h(px(height));
    }
    let mut scroll = div()
        .id(SharedString::from(format!("terminal-scroll-{node_id}")))
        .w_full()
        .overflow_hidden()
        .track_scroll(&measure)
        .track_focus(&focus)
        .on_mouse_down(MouseButton::Left, on_down)
        .on_mouse_move(on_move)
        .on_mouse_up(MouseButton::Left, on_up)
        .on_scroll(on_wheel)
        .on_key_down(on_key)
        .p(px(TERMINAL_PADDING));
    if props.fill || props.height.is_some() {
        // 固定高度 / 填满时滚动区吃掉标题之外的全部高度。
        scroll = scroll.flex_1().min_h_0();
    } else {
        scroll = scroll.max_h(px(TERMINAL_MAX_HEIGHT));
    }
    panel
        .child(header)
        .child(scroll.child(grid))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{
        encode_key, hit_test, indexed_components, parse_props, resolve_color, selection_columns,
        terminal_grid, TermColor, TerminalKey, TerminalPane, MONO_CHAR_WIDTH, TERMINAL_PADDING,
        WIDGET_LINE_HEIGHT,
    };
    use crate::plugins::renderer::TokenPalette;

    fn palette() -> TokenPalette {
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
            background: gpui_kit::hsla(0.9, 0.5, 0.5, 1.0),
        }
    }

    #[test]
    fn terminal_grid_subtracts_padding_on_both_axes() {
        // 外框含四边 4px 内边距；列数与行数都必须按文字区算，否则最右侧字符
        // 与最末一行会被 `overflow_hidden` 截掉。
        let (columns, rows) = terminal_grid(
            MONO_CHAR_WIDTH * 80. + TERMINAL_PADDING * 2.,
            WIDGET_LINE_HEIGHT * 24. + TERMINAL_PADDING * 2.,
        );
        assert_eq!(columns, 80);
        assert_eq!(rows, 24);
        // 同样的外框如果忘了扣内边距，会各自多出一列 / 一行。
        assert_ne!(
            terminal_grid(MONO_CHAR_WIDTH * 80., WIDGET_LINE_HEIGHT * 24.).0,
            80
        );
    }

    #[test]
    fn feeds_plain_text_into_the_grid() {
        let mut pane = TerminalPane::new(20, 4);
        pane.feed(b"hello\r\nworld");
        let lines = pane.screen_text();
        assert_eq!(lines[0], "hello");
        assert_eq!(lines[1], "world");
        // 光标停在第 1 行第 5 列。
        assert_eq!(pane.cursor(), Some((1, 5)));
        assert_eq!(pane.snapshot().len(), 4);
        assert_eq!(pane.snapshot()[0].len(), 20);
    }

    #[test]
    fn decodes_sgr_colors_and_reset() {
        let mut pane = TerminalPane::new(20, 4);
        pane.feed(b"\x1b[31mred\x1b[0mplain");
        let snapshot = pane.snapshot();
        assert_eq!(snapshot[0][0].c, 'r');
        assert_eq!(snapshot[0][0].fg, TermColor::Ansi(1));
        // reset 之后回到默认前景。
        assert_eq!(snapshot[0][3].fg, TermColor::Foreground);
        assert_eq!(snapshot[0][3].c, 'p');
    }

    #[test]
    fn scrollback_offsets_the_visible_window() {
        let mut pane = TerminalPane::new(20, 4);
        for index in 0..12 {
            pane.feed(format!("l{index}\r\n").as_bytes());
        }
        assert_eq!(pane.display_offset(), 0);
        let bottom = pane.screen_text();
        pane.scroll(2);
        assert_eq!(pane.display_offset(), 2);
        let scrolled = pane.screen_text();
        assert_ne!(bottom, scrolled);
        pane.scroll_to_bottom();
        assert_eq!(pane.display_offset(), 0);
        assert_eq!(pane.screen_text(), bottom);
    }

    #[test]
    fn resize_changes_the_grid_shape() {
        let mut pane = TerminalPane::new(20, 4);
        pane.resize(30, 6);
        assert_eq!(pane.columns(), 30);
        assert_eq!(pane.screen_rows(), 6);
        assert_eq!(pane.snapshot().len(), 6);
        assert_eq!(pane.snapshot()[0].len(), 30);
        // 尺寸不变时什么都不做。
        pane.resize(30, 6);
        assert_eq!(pane.columns(), 30);
    }

    #[test]
    fn ctrl_letters_become_control_bytes() {
        let key = TerminalKey::new("c", Some("c"), true, false, false);
        assert_eq!(encode_key(&key, false), Some(vec![3]));
        let bracket = TerminalKey::new("[", Some("["), true, false, false);
        assert_eq!(encode_key(&bracket, false), Some(vec![27]));
        // Ctrl 不区分大小写。
        let upper = TerminalKey::new("C", Some("C"), true, false, false);
        assert_eq!(encode_key(&upper, false), Some(vec![3]));
    }

    #[test]
    fn special_keys_follow_the_expected_sequences() {
        let enter = TerminalKey::new("enter", Some("\r"), false, false, false);
        assert_eq!(encode_key(&enter, false), Some(vec![13]));
        let tab = TerminalKey::new("tab", Some("\t"), false, false, false);
        assert_eq!(encode_key(&tab, false), Some(vec![9]));
        let shift_tab = TerminalKey::new("tab", None, false, false, true);
        assert_eq!(encode_key(&shift_tab, false), Some(b"\x1b[Z".to_vec()));
        let backspace = TerminalKey::new("backspace", None, false, false, false);
        assert_eq!(encode_key(&backspace, false), Some(vec![127]));
        let escape = TerminalKey::new("escape", None, false, false, false);
        assert_eq!(encode_key(&escape, false), Some(vec![27]));
    }

    #[test]
    fn arrow_keys_honor_application_cursor_mode() {
        let up = TerminalKey::new("up", None, false, false, false);
        assert_eq!(encode_key(&up, false), Some(b"\x1b[A".to_vec()));
        assert_eq!(encode_key(&up, true), Some(b"\x1bOA".to_vec()));
        let delete = TerminalKey::new("delete", None, false, false, false);
        assert_eq!(encode_key(&delete, false), Some(b"\x1b[3~".to_vec()));
        let page_up = TerminalKey::new("pageup", None, false, false, false);
        assert_eq!(encode_key(&page_up, false), Some(b"\x1b[5~".to_vec()));
    }

    #[test]
    fn plain_and_alt_characters_are_utf8() {
        let letter = TerminalKey::new("a", Some("a"), false, false, false);
        assert_eq!(encode_key(&letter, false), Some(vec![b'a']));
        let alt = TerminalKey::new("b", Some("b"), false, true, false);
        assert_eq!(encode_key(&alt, false), Some(vec![27, b'b']));
        let chinese = TerminalKey::new("中", Some("中"), false, false, false);
        assert_eq!(encode_key(&chinese, false), Some("中".as_bytes().to_vec()));
        // 纯修饰键不产生输入。
        let shift = TerminalKey::new("shift", None, false, false, true);
        assert_eq!(encode_key(&shift, false), None);
    }

    #[test]
    fn hit_test_maps_window_coordinates_to_cells() {
        let bounds = gpui_kit::Bounds {
            origin: gpui_kit::point(gpui_kit::px(10.), gpui_kit::px(20.)),
            size: gpui_kit::size(gpui_kit::px(100.), gpui_kit::px(100.)),
        };
        let position = gpui_kit::point(
            gpui_kit::px(10. + TERMINAL_PADDING + super::MONO_CHAR_WIDTH * 3. + 1.),
            gpui_kit::px(20. + TERMINAL_PADDING + super::WIDGET_LINE_HEIGHT * 2. + 1.),
        );
        assert_eq!(hit_test(position, bounds, 12, 5), Some((2, 3)));
        // 越界坐标裁剪到网格内。
        let outside = gpui_kit::point(gpui_kit::px(-100.), gpui_kit::px(-100.));
        assert_eq!(hit_test(outside, bounds, 12, 5), Some((0, 0)));
        // 还没量到尺寸 → None。
        let zero = gpui_kit::Bounds {
            origin: gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(0.)),
            size: gpui_kit::size(gpui_kit::px(0.), gpui_kit::px(0.)),
        };
        assert_eq!(hit_test(position, zero, 12, 5), None);
    }

    #[test]
    fn indexed_palette_matches_the_standard_cube() {
        assert_eq!(indexed_components(16), (0, 0, 0));
        assert_eq!(indexed_components(21), (0, 0, 255));
        assert_eq!(indexed_components(196), (255, 0, 0));
        assert_eq!(indexed_components(231), (255, 255, 255));
        assert_eq!(indexed_components(232), (8, 8, 8));
        assert_eq!(indexed_components(255), (238, 238, 238));
    }

    #[test]
    fn semantic_colors_come_from_the_palette() {
        let palette = palette();
        let colors = alacritty_terminal::term::color::Colors::default();
        assert_eq!(
            resolve_color(TermColor::Foreground, &colors, &palette),
            palette.foreground
        );
        assert_eq!(
            resolve_color(TermColor::Background, &colors, &palette),
            palette.background
        );
        assert_eq!(
            resolve_color(TermColor::Ansi(1), &colors, &palette),
            palette.danger
        );
        // 真彩色直接透传：纯红。
        let red = resolve_color(TermColor::Rgb(255, 0, 0), &colors, &palette);
        assert!((red.h - 0.).abs() < 0.01);
        assert!(red.s > 0.9);
    }

    #[test]
    fn selection_columns_cover_the_dragged_range() {
        // 单行选区：只覆盖拖过的列。
        let selection = Some(((1, 2), (1, 5)));
        assert_eq!(selection_columns(selection, 1, 20), Some(2..=5));
        assert_eq!(selection_columns(selection, 0, 20), None);
        // 跨行选区：首行到行尾、中间整行、末行从 0 开始。
        let selection = Some(((1, 4), (3, 2)));
        assert_eq!(selection_columns(selection, 1, 10), Some(4..=9));
        assert_eq!(selection_columns(selection, 2, 10), Some(0..=9));
        assert_eq!(selection_columns(selection, 3, 10), Some(0..=2));
        assert_eq!(selection_columns(selection, 4, 10), None);
    }
    #[test]
    fn parse_props_supports_height_and_fill() {
        let map = serde_json::json!({
            "pane_id": "melody.notes:log",
            "cols": 100,
            "rows": 30,
            "height": 320.0,
            "fill": true,
        });
        fn object(value: &serde_json::Value) -> &serde_json::Map<String, serde_json::Value> {
            value
                .as_object()
                .unwrap_or_else(|| panic!("props 必须是对象"))
        }
        let props = parse_props("terminal", object(&map))
            .unwrap_or_else(|error| panic!("height/fill 必须可解析：{error}"));
        assert_eq!(props.height, Some(320.0));
        assert!(props.fill);

        let defaults = serde_json::json!({ "pane_id": "a:b" });
        let props = parse_props("terminal", object(&defaults))
            .unwrap_or_else(|error| panic!("旧 props 必须继续可解析：{error}"));
        assert_eq!(props.height, None);
        assert!(!props.fill);

        let invalid = serde_json::json!({ "pane_id": "a:b", "fill": "yes" });
        assert!(parse_props("terminal", object(&invalid)).is_err());
    }
}
