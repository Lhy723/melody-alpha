//! 原生终端表面：`alacritty_terminal` 的 VT 解析器 + 网格渲染 + 键鼠交互。
//!
//! 插件 `terminal` 槽与工作台贴底终端共用这一份实现。宿主持有字节来源
//! （插件推流 / 本地 PTY），表面只消费已经喂进 [`TerminalPane`] 的状态，
//! 并把键盘输入与尺寸变化通过 [`TerminalHooks`] 交回宿主。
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
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::plugins::renderer::TokenPalette;
use crate::plugins::widgets::{tint, MONO_CHAR_WIDTH, WIDGET_LINE_HEIGHT};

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
/// 等宽字符宽度相对字号的估算比例（与旧常量 `7.5 / 12.5` 一致）。
pub const MONO_CHAR_WIDTH_RATIO: f32 = 0.6;
/// 终端行高相对字号的比例（Kettu code line-height 1.7）。
pub const TERMINAL_LINE_HEIGHT_RATIO: f32 = 1.7;
/// 终端字号兜底值（与默认终端字号一致）。
pub const TERMINAL_FONT_SIZE_DEFAULT: f32 = 12.0;

/// 由终端字号推出 `(字符宽度, 行高)`；非法字号回退默认值。
pub fn terminal_metrics(font_size: f32) -> (f32, f32) {
    let size = if font_size.is_finite() && font_size > 0.0 {
        font_size
    } else {
        TERMINAL_FONT_SIZE_DEFAULT
    };
    (
        size * MONO_CHAR_WIDTH_RATIO,
        size * TERMINAL_LINE_HEIGHT_RATIO,
    )
}

/// 由可视区外框（含 [`TERMINAL_PADDING`]）与显式字符宽度 / 行高推出终端行列数。
pub fn terminal_grid_with_metrics(
    outer_width: f32,
    outer_height: f32,
    char_width: f32,
    line_height: f32,
) -> (u16, u16) {
    let text_width = (outer_width - TERMINAL_PADDING * 2.).max(0.);
    let text_height = (outer_height - TERMINAL_PADDING * 2.).max(0.);
    let char_width = if char_width.is_finite() && char_width > 0.0 {
        char_width
    } else {
        MONO_CHAR_WIDTH
    };
    let line_height = if line_height.is_finite() && line_height > 0.0 {
        line_height
    } else {
        WIDGET_LINE_HEIGHT
    };
    let columns = (text_width / char_width)
        .floor()
        .clamp(f32::from(MIN_COLUMNS), f32::from(MAX_COLUMNS)) as u16;
    let rows = (text_height / line_height)
        .floor()
        .clamp(f32::from(MIN_ROWS), f32::from(MAX_ROWS)) as u16;
    (columns, rows)
}

/// 由可视区外框与终端字号推出终端行列数。
pub fn terminal_grid_for(outer_width: f32, outer_height: f32, font_size: f32) -> (u16, u16) {
    let (char_width, line_height) = terminal_metrics(font_size);
    terminal_grid_with_metrics(outer_width, outer_height, char_width, line_height)
}

/// 由可视区外框（含 [`TERMINAL_PADDING`]）推出终端行列数。
///
/// 量到的是**含内边距**的外框：左右 / 上下各 4px 都不属于文字区域，不扣掉
/// 就会多算一列 / 一行，最右侧字符与最末一行被 `overflow_hidden` 截掉。
#[cfg_attr(not(test), allow(dead_code))]
pub fn terminal_grid(outer_width: f32, outer_height: f32) -> (u16, u16) {
    terminal_grid_with_metrics(
        outer_width,
        outer_height,
        MONO_CHAR_WIDTH,
        WIDGET_LINE_HEIGHT,
    )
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
#[cfg_attr(not(test), allow(dead_code))]
pub fn hit_test(
    position: Point<Pixels>,
    bounds: Bounds<Pixels>,
    columns: u16,
    rows: u16,
) -> Option<(usize, usize)> {
    hit_test_with_metrics(
        position,
        bounds,
        columns,
        rows,
        MONO_CHAR_WIDTH,
        WIDGET_LINE_HEIGHT,
    )
}

/// 按显式字符宽度 / 行高做命中测试（终端表面按当前字号计算）。
pub fn hit_test_with_metrics(
    position: Point<Pixels>,
    bounds: Bounds<Pixels>,
    columns: u16,
    rows: u16,
    char_width: f32,
    line_height: f32,
) -> Option<(usize, usize)> {
    let width = f32::from(bounds.size.width);
    let height = f32::from(bounds.size.height);
    if width <= 0. || height <= 0. || columns == 0 || rows == 0 {
        return None;
    }
    let char_width = if char_width.is_finite() && char_width > 0.0 {
        char_width
    } else {
        MONO_CHAR_WIDTH
    };
    let line_height = if line_height.is_finite() && line_height > 0.0 {
        line_height
    } else {
        WIDGET_LINE_HEIGHT
    };
    // 文字区从内边距之后开始：窗口坐标必须同步扣掉 `TERMINAL_PADDING`，
    // 否则点击整体偏移半格（行 / 列都会多算）。
    let x = f32::from(position.x) - f32::from(bounds.origin.x) - TERMINAL_PADDING;
    let y = f32::from(position.y) - f32::from(bounds.origin.y) - TERMINAL_PADDING;
    let column = (x / char_width).floor();
    let row = (y / line_height).floor();
    let column = column.clamp(0., f32::from(columns.saturating_sub(1))) as usize;
    let row = row.clamp(0., f32::from(rows.saturating_sub(1))) as usize;
    Some((row, column))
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

// ---------------------------------------------------------------------------
// 共享终端表面
// ---------------------------------------------------------------------------

/// 键盘输入回调（写 PTY 或发给插件远端）。
pub type TerminalInputHook = Rc<dyn Fn(Vec<u8>, &mut Window, &mut App)>;
/// 实测网格尺寸回调（resize PTY / 通知插件远端）。
pub type TerminalResizeHook = Rc<dyn Fn(u16, u16)>;
/// 选区起点 / 终点回调（单元格行列）。
pub type TerminalSelectionHook = Rc<dyn Fn(usize, usize, &mut Window, &mut App)>;
/// 选区结束（复制 / 记录）回调。
pub type TerminalSelectionEndHook = Rc<dyn Fn(&mut Window, &mut App)>;
/// 单元格选区：`((起点行, 起点列), (终点行, 终点列))`。
pub type TerminalSelection = ((usize, usize), (usize, usize));
/// 首帧量不到尺寸时的补帧钩子（宿主自行防重入）。
pub type TerminalMeasureFallback = Rc<dyn Fn(&mut Window)>;

/// 宿主侧回调：表面把输入 / 尺寸 / 选区变化交回宿主。
pub struct TerminalHooks {
    /// 键盘编码后的字节（写 PTY 或发给插件远端）。
    pub input: TerminalInputHook,
    /// 实测行列变化（resize PTY / 通知插件远端）。表面已经同步过本地 VT 网格。
    pub resize: TerminalResizeHook,
    /// 按下左键并命中单元格。
    pub selection_start: TerminalSelectionHook,
    /// 左键拖动到新单元格。
    pub selection_extend: TerminalSelectionHook,
    /// 左键松开。
    pub selection_end: TerminalSelectionEndHook,
}

/// 一个可复用的原生终端表面。
///
/// 只画网格与处理键鼠；外层标题栏 / Tab / 边框由调用方决定。`fill` 为真时
/// 吃掉父容器全部剩余高度（贴底抽屉），否则按 `max_height` 封顶。
#[derive(IntoElement)]
pub struct TerminalSurface {
    /// 元素 id 前缀（同一页面内唯一）。
    pub id: SharedString,
    /// VT 状态（宿主已喂过字节）。
    pub pane: Rc<RefCell<TerminalPane>>,
    /// 焦点句柄。
    pub focus: FocusHandle,
    /// 量尺寸用的滚动句柄（不承载滚动，滚动由 VT 的 display offset 负责）。
    pub measure: ScrollHandle,
    /// 当前选区（可选）。
    pub selection: Option<((usize, usize), (usize, usize))>,
    /// 光标是否可见（宿主控制闪烁 / 失焦隐藏）。
    pub cursor_visible: bool,
    /// 主题语义色。
    pub palette: TokenPalette,
    /// 宿主回调。
    pub hooks: TerminalHooks,
    /// 撑满父容器剩余高度。
    pub fill: bool,
    /// 不撑满时的最大高度。
    pub max_height: Option<f32>,
    /// 首帧量不到尺寸时的补帧钩子（宿主自行防重入；`None` 表示不补帧）。
    pub measure_fallback: Option<TerminalMeasureFallback>,
}

impl RenderOnce for TerminalSurface {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            pane,
            focus,
            measure,
            selection,
            cursor_visible,
            palette,
            hooks,
            fill,
            max_height,
            measure_fallback,
        } = self;

        // 终端字体 / 字号来自外观设置（由 theme_bridge 写入全局态）；尚未应用
        // 外观时回退到组件库主题的等宽字体与字号。
        let terminal_typography = cx
            .try_global::<crate::theme_bridge::TerminalTypography>()
            .cloned();
        let font_family = terminal_typography
            .as_ref()
            .map(|typography| typography.font_family.clone())
            .unwrap_or_else(|| cx.theme().mono_font_family.clone());
        let font_size = terminal_typography
            .as_ref()
            .map(|typography| typography.font_size)
            .unwrap_or_else(|| f32::from(cx.theme().mono_font_size));
        let (char_width, line_height) = terminal_metrics(font_size);

        // 1) 量尺寸 → 同步本地 VT 网格 → 通知宿主 resize（PTY / 远端）。
        //    首帧量不到时请求下一帧再量一次，零尺寸容器不会把重绘打成死循环。
        let measured = measure.bounds();
        let width = f32::from(measured.size.width);
        let height = f32::from(measured.size.height);
        if width > 0. && height > 0. {
            let (cols, rows) = terminal_grid_for(width, height, font_size);
            let current = {
                let pane = pane.borrow();
                (pane.columns(), pane.screen_rows())
            };
            if (cols, rows) != current {
                if let Ok(mut pane) = pane.try_borrow_mut() {
                    pane.resize(cols, rows);
                }
                (hooks.resize)(cols, rows);
            }
        } else if let Some(fallback) = measure_fallback {
            // 首帧还没量到尺寸：宿主只补一次帧，避免零尺寸容器把重绘打成死循环。
            fallback(window);
        }

        let focused = focus.is_focused(window);
        let (cols, cursor, snapshot) = {
            let pane = pane.borrow();
            (pane.columns(), pane.cursor(), pane.snapshot())
        };

        // 2) 铺行：每行若干同色 run（元素数量 = 行数 × 换色次数）。
        let mut grid = v_flex()
            .w_full()
            .min_h_0()
            .font_family(font_family)
            .text_size(px(font_size));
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
            let mut line = h_flex().w_full().h(px(line_height)).items_center();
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

        // 3) 交互：点击聚焦 / 拖选 / 滚轮 / 键盘。
        let focus_down = focus.clone();
        let measure_down = measure.clone();
        let pane_down = pane.clone();
        let start = hooks.selection_start.clone();
        let on_down = move |event: &MouseDownEvent, window: &mut Window, cx: &mut App| {
            window.focus(&focus_down, cx);
            let (columns, rows) = pane_down
                .try_borrow()
                .map(|pane| (pane.columns(), pane.screen_rows()))
                .unwrap_or((0, 0));
            if let Some((row, column)) = hit_test_with_metrics(
                event.position,
                measure_down.bounds(),
                columns,
                rows,
                char_width,
                line_height,
            ) {
                (start)(row, column, window, cx);
            }
            window.refresh();
        };
        let measure_move = measure.clone();
        let pane_move = pane.clone();
        let extend = hooks.selection_extend.clone();
        let on_move = move |event: &MouseMoveEvent, window: &mut Window, cx: &mut App| {
            if event.pressed_button != Some(MouseButton::Left) {
                return;
            }
            let (columns, rows) = pane_move
                .try_borrow()
                .map(|pane| (pane.columns(), pane.screen_rows()))
                .unwrap_or((0, 0));
            if let Some((row, column)) = hit_test_with_metrics(
                event.position,
                measure_move.bounds(),
                columns,
                rows,
                char_width,
                line_height,
            ) {
                (extend)(row, column, window, cx);
                window.refresh();
            }
        };
        let end = hooks.selection_end.clone();
        let on_up = move |_event: &MouseUpEvent, window: &mut Window, cx: &mut App| {
            (end)(window, cx);
            window.refresh();
        };
        let pane_wheel = pane.clone();
        let on_wheel = move |event: &ScrollEvent, window: &mut Window, cx: &mut App| {
            let lines = match event.delta {
                ScrollDelta::Lines(point) => point.y.round() as i32,
                ScrollDelta::Pixels(point) => (f32::from(point.y) / line_height).round() as i32,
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
        let pane_keys = pane.clone();
        let input = hooks.input.clone();
        let on_key = move |event: &KeyDownEvent, window: &mut Window, cx: &mut App| {
            let key_name = event.keystroke.key.as_str();
            // Shift+PageUp / PageDown：翻历史（终端自己的滚动，不发给宿主）。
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
            // 一开始输入就跳回底部（跟真实终端一致）。
            if let Ok(mut pane) = pane_keys.try_borrow_mut() {
                pane.scroll_to_bottom();
            }
            (input)(bytes, window, cx);
            window.refresh();
            cx.stop_propagation();
        };

        let mut scroll = div()
            .id(SharedString::from(format!("terminal-scroll-{id}")))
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
        if fill {
            // 固定高度 / 填满时滚动区吃掉标题之外的全部高度。
            scroll = scroll.flex_1().min_h_0();
        } else {
            scroll = scroll.max_h(px(max_height.unwrap_or(TERMINAL_MAX_HEIGHT)));
        }
        scroll.child(grid)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        hit_test_with_metrics, terminal_grid_for, terminal_grid_with_metrics, terminal_metrics,
        TERMINAL_FONT_SIZE_DEFAULT, TERMINAL_PADDING,
    };
    use gpui_kit::{point, px, size, Bounds};

    #[test]
    fn terminal_metrics_scale_with_font_size_and_fall_back() {
        let (char_width, line_height) = terminal_metrics(12.0);
        assert!((char_width - 7.2).abs() < 1e-4);
        assert!((line_height - 20.4).abs() < 1e-4);
        let (big_char, big_line) = terminal_metrics(20.0);
        assert!(big_char > char_width);
        assert!(big_line > line_height);
        assert_eq!(
            terminal_metrics(0.0),
            terminal_metrics(TERMINAL_FONT_SIZE_DEFAULT)
        );
        assert_eq!(
            terminal_metrics(f32::NAN),
            terminal_metrics(TERMINAL_FONT_SIZE_DEFAULT)
        );
    }

    #[test]
    fn terminal_grid_for_uses_the_font_size_metrics() {
        let (char_width, line_height) = terminal_metrics(12.0);
        let (columns, rows) = terminal_grid_for(
            char_width * 80. + TERMINAL_PADDING * 2.,
            line_height * 24. + TERMINAL_PADDING * 2.,
            12.0,
        );
        assert_eq!((columns, rows), (80, 24));
        // 字号变大后同样的外框只能容纳更少的行列。
        let (big_columns, big_rows) = terminal_grid_for(
            char_width * 80. + TERMINAL_PADDING * 2.,
            line_height * 24. + TERMINAL_PADDING * 2.,
            20.0,
        );
        assert!(big_columns < 80);
        assert!(big_rows < 24);
        // 非法字号回退默认值，不 panic。
        let (default_char, default_line) = terminal_metrics(TERMINAL_FONT_SIZE_DEFAULT);
        assert_eq!(
            terminal_grid_for(100.0, 100.0, f32::NAN),
            terminal_grid_with_metrics(100.0, 100.0, default_char, default_line)
        );
    }

    #[test]
    fn hit_test_with_metrics_maps_window_coordinates_to_cells() {
        let (char_width, line_height) = terminal_metrics(12.0);
        let bounds = Bounds {
            origin: point(px(10.), px(20.)),
            size: size(px(400.), px(300.)),
        };
        let position = point(
            px(10. + TERMINAL_PADDING + char_width * 3. + 1.),
            px(20. + TERMINAL_PADDING + line_height * 2. + 1.),
        );
        assert_eq!(
            hit_test_with_metrics(position, bounds, 40, 10, char_width, line_height),
            Some((2, 3))
        );
        let outside = point(px(-100.), px(-100.));
        assert_eq!(
            hit_test_with_metrics(outside, bounds, 40, 10, char_width, line_height),
            Some((0, 0))
        );
    }
}
