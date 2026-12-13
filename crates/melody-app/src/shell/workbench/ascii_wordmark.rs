//! 新建对话页的品牌区：`Melody α`（句尾 α 取书写体字形，长尾向右上挑）由等宽字符拼成，循环「字符从左边渗出来 → 停住 → 从左边融掉」。
//!
//! 动画只靠「密度」一个量：每个格子的取字密度 = 字形覆盖率 × 波前进度，
//! 进度是连续插值，字符只会沿密度串逐级变化，不会乱跳。
//!
//! 字形覆盖率用 cosmic-text 离屏栅格化一次（系统字体，含 α 的回退字形），
//! 采样成 [`COLS`]×[`ROWS`] 的密度网格；每帧按网格重建字符画。字形本身交给
//! gpui 的等宽字体排版，ASCII 画只决定「哪个格子放哪个密度的字符」。
//!
//! 换帧由 `window.request_animation_frame()` 跟着屏幕刷新走；离开新建页、
//! 窗口失焦或开启「减少动效」时不再请求。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

use cosmic_text::{Attrs, Buffer, FontSystem, Metrics, Shaping, SwashCache};
use gpui_kit::*;

/// 字符画的格子数：列多行少，等比还原文字本身的比例。
pub const COLS: usize = 104;
pub const ROWS: usize = 13;
/// 单个字符的字号与行高；行高决定整块高度。
pub const CHAR_SIZE: f32 = 8.0;
pub const LINE_HEIGHT: f32 = 9.6;
/// 预留布局尺寸：宽度按等宽字符约 0.5em 估，只用于占位与居中。
pub const ASCII_WIDTH: f32 = 520.0;
pub const ASCII_HEIGHT: f32 = ROWS as f32 * LINE_HEIGHT;
/// 一轮节拍的时长（秒）：扫过写满 → 停住 → 从同一方向融掉。
const ASSEMBLE: f64 = 2.2;
const HOLD: f64 = 3.4;
const DISSOLVE: f64 = 1.8;
const CYCLE: f64 = ASSEMBLE + HOLD + DISSOLVE;
/// 密度渐变串：从左到右越来越实。
const RAMP: [char; 9] = ['·', ':', '-', '=', '+', '*', '#', '%', '@'];

/// 单颗字形的 alpha 位图，坐标已换算到整行像素空间。
struct Blit {
    left: i32,
    top: i32,
    width: usize,
    height: usize,
    alpha: Vec<u8>,
}

/// 覆盖率网格：每格 0..=1。
pub struct Mask {
    cells: Vec<f32>,
    peak: f32,
}

impl Mask {
    fn new(candidates: &[Blit]) -> Self {
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        for blit in candidates {
            min_x = min_x.min(blit.left);
            min_y = min_y.min(blit.top);
            max_x = max_x.max(blit.left + blit.width as i32);
            max_y = max_y.max(blit.top + blit.height as i32);
        }
        if min_x >= max_x || min_y >= max_y {
            return Self {
                cells: vec![0.0; COLS * ROWS],
                peak: 0.0,
            };
        }
        let width = (max_x - min_x) as usize;
        let height = (max_y - min_y) as usize;
        let mut ink = vec![0f32; width * height];
        for blit in candidates {
            for y in 0..blit.height {
                for x in 0..blit.width {
                    let value = f32::from(blit.alpha[y * blit.width + x]) / 255.0;
                    if value <= 0.0 {
                        continue;
                    }
                    let px = (blit.left - min_x) as usize + x;
                    let py = (blit.top - min_y) as usize + y;
                    ink[py * width + px] += value;
                }
            }
        }

        let mut cells = vec![0f32; COLS * ROWS];
        let mut peak = 0f32;
        for row in 0..ROWS {
            for col in 0..COLS {
                let x0 = col * width / COLS;
                let x1 = ((col + 1) * width / COLS).max(x0 + 1);
                let y0 = row * height / ROWS;
                let y1 = ((row + 1) * height / ROWS).max(y0 + 1);
                let mut sum = 0f32;
                let mut count = 0usize;
                for y in y0..y1.min(height) {
                    for x in x0..x1.min(width) {
                        sum += ink[y * width + x].min(1.0);
                        count += 1;
                    }
                }
                let coverage = if count == 0 { 0.0 } else { sum / count as f32 };
                cells[row * COLS + col] = coverage;
                peak = peak.max(coverage);
            }
        }
        Self { cells, peak }
    }

    fn coverage(&self, col: usize, row: usize) -> f32 {
        if self.peak <= 0.0 {
            return 0.0;
        }
        self.cells[row.min(ROWS - 1) * COLS + col.min(COLS - 1)] / self.peak
    }
}

static MASK: OnceLock<Mask> = OnceLock::new();
static WARMED: OnceLock<()> = OnceLock::new();
/// 栅格化失败时置位：别让 paint 一直请求下一帧。
static BUILD_FAILED: AtomicBool = AtomicBool::new(false);

/// 在后台线程栅格化一次字形覆盖率；首次绘制时若尚未就绪就先空着。
pub fn warm() {
    if WARMED.set(()).is_ok() {
        std::thread::spawn(|| {
            let mask = std::panic::catch_unwind(build_mask).unwrap_or_else(|_| {
                BUILD_FAILED.store(true, Ordering::Relaxed);
                Mask {
                    cells: Vec::new(),
                    peak: 0.0,
                }
            });
            tracing::debug!(
                peak = mask.peak,
                cells = mask.cells.len(),
                "品牌字标覆盖率网格已生成"
            );
            let _ = MASK.set(mask);
        });
    }
}

/// 句尾的 α：细笔书写体、比正文大一档，尾笔向右上方拖得很长。
const ALPHA_FAMILY: &str = "SignPainter";
const ALPHA_ITALIC: bool = false;
const WORD_SIZE: f32 = 72.0;
const ALPHA_SIZE: f32 = 104.0;
/// 字符画的字体粗细：字重放轻，笔画才细。
const CHAR_WEIGHT: FontWeight = FontWeight::LIGHT;

struct Raster {
    blits: Vec<Blit>,
    width: f32,
    baseline: f32,
}

/// 元素：把覆盖率网格按动画相位画成等宽字符画。
pub struct AsciiWordmark {
    color: Hsla,
    font: Font,
    animate: bool,
    /// 动画起点：新建页可见后的第一帧，由调用方保存并传入。
    epoch: Option<Instant>,
}

impl AsciiWordmark {
    pub fn new(
        color: Hsla,
        family: impl Into<SharedString>,
        animate: bool,
        epoch: Option<Instant>,
    ) -> Self {
        let mut font = font(family);
        font.weight = CHAR_WEIGHT;
        Self {
            color,
            font,
            animate,
            epoch,
        }
    }
}

impl Element for AsciiWordmark {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = relative(1.0).into();
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        // 网格还没栅格化好、或者栅格化失败时，不自转请求下一帧。
        if self.animate && !BUILD_FAILED.load(Ordering::Relaxed) {
            window.request_animation_frame();
        }
        let Some(mask) = MASK.get() else {
            return;
        };
        // 相位从新建页可见的第一帧算起。取墙上时间取模的话，页面出现时
        // 可能正好落在书写中段，看起来像"字已经写了一半"。
        let phase = match (self.animate, self.epoch) {
            (true, Some(epoch)) => epoch.elapsed().as_secs_f64() % CYCLE,
            _ => 0.0,
        };
        let font_size = px(CHAR_SIZE);
        let line_height = px(LINE_HEIGHT);
        for row in 0..ROWS {
            let mut line = String::with_capacity(COLS);
            for col in 0..COLS {
                let glyph = cell_char(col, row, mask.coverage(col, row), phase, self.animate);
                line.push(glyph.unwrap_or(' '));
            }
            let run = TextRun {
                len: line.len(),
                font: self.font.clone(),
                color: self.color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let shaped = window
                .text_system()
                .shape_line(line.into(), font_size, &[run], None);
            let origin = bounds.origin + point(px(0.0), px(row as f32 * LINE_HEIGHT));
            if shaped
                .paint(origin, line_height, TextAlign::Left, None, window, cx)
                .is_err()
            {
                return;
            }
        }
    }
}

/// 3t²−2t³：平滑进出，避免字符密度在阈值边缘猛然跳变。
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 每格在扫过方向上的位置：从左到右为主，行号带来一点斜度。
fn band(col: usize, row: usize) -> f32 {
    0.78 * (col as f32 / (COLS - 1) as f32) + 0.22 * (row as f32 / (ROWS - 1) as f32)
}

/// 某格当前该有多少墨：覆盖率 × 写到这里的进度 × 还没被融掉的部分。
fn ink_level(col: usize, row: usize, coverage: f32, phase: f64, animate: bool) -> f32 {
    if !animate {
        return coverage;
    }
    let sweep = band(col, row);
    // 留出开头 0.35 个跨度：q=0 时最左一格也还没动笔，
    // 页面出现的第一帧必须是整块空白，而不是已经写了左边一条。
    let q = ((phase / ASSEMBLE).min(1.0) as f32 - 0.35) / 0.65;
    let write = smoothstep(sweep - 0.35, sweep - 0.02, q);
    let erase_at = ((phase - (ASSEMBLE + HOLD)) / DISSOLVE).clamp(0.0, 1.0) as f32;
    let erase = smoothstep(sweep, sweep + 0.10, erase_at);
    coverage * write * (1.0 - erase)
}

/// 墨量落到密度串上的字符；空格只在「还没写到」或「已经融掉」时出现。
fn cell_char(col: usize, row: usize, coverage: f32, phase: f64, animate: bool) -> Option<char> {
    let ink = ink_level(col, row, coverage, phase, animate);
    if ink <= 0.03 {
        return None;
    }
    let level = ((ink * 8.0).round() as usize).min(RAMP.len() - 1);
    Some(RAMP[level])
}

fn rasterize(
    text: &str,
    size: f32,
    family: Option<(&str, bool)>,
    font_system: &mut FontSystem,
    swash: &mut SwashCache,
) -> Raster {
    let mut buffer = Buffer::new(font_system, Metrics::new(size, size * 1.25));
    buffer.set_size(Some(size * 16.0), Some(size * 2.4));
    match family {
        Some((name, italic)) => {
            let mut attrs = Attrs::new();
            attrs.family = cosmic_text::Family::Name(name);
            if italic {
                attrs.style = cosmic_text::Style::Italic;
            }
            buffer.set_text(text, &attrs, Shaping::Advanced, None);
        }
        None => buffer.set_text(text, &Attrs::new(), Shaping::Advanced, None),
    }
    buffer.shape_until_scroll(font_system, false);

    let mut raster = Raster {
        blits: Vec::new(),
        width: 0.0,
        baseline: 0.0,
    };
    for run in buffer.layout_runs() {
        raster.width = raster.width.max(run.line_w);
        raster.baseline = raster.baseline.max(run.line_y);
        for glyph in run.glyphs {
            let physical = glyph.physical((0.0, 0.0), 1.0);
            let Some(image) = swash.get_image(font_system, physical.cache_key) else {
                continue;
            };
            let placement = image.placement;
            if placement.width == 0 || placement.height == 0 {
                continue;
            }
            raster.blits.push(Blit {
                left: physical.x + placement.left,
                top: run.line_y as i32 + physical.y - placement.top,
                width: placement.width as usize,
                height: placement.height as usize,
                alpha: image.data.clone(),
            });
        }
    }
    raster
}

fn build_mask() -> Mask {
    build_mask_with(ALPHA_FAMILY, ALPHA_ITALIC, ALPHA_SIZE)
}

fn build_mask_with(alpha_family: &str, alpha_italic: bool, alpha_size: f32) -> Mask {
    let mut font_system = FontSystem::new();
    let mut swash = SwashCache::new();
    let word = rasterize("Melody", WORD_SIZE, None, &mut font_system, &mut swash);
    let alpha = rasterize(
        "α",
        alpha_size,
        Some((alpha_family, alpha_italic)),
        &mut font_system,
        &mut swash,
    );
    // α 和单词共用一条基线：字号不同，靠各自 layout 的 line_y 对齐。
    let dx = word.width + WORD_SIZE * 0.06;
    let dy = word.baseline - alpha.baseline;
    let mut blits = word.blits;
    for mut blit in alpha.blits {
        blit.left += dx.round() as i32;
        blit.top += dy.round() as i32;
        blits.push(blit);
    }
    Mask::new(&blits)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use super::{cell_char, ink_level, COLS, RAMP, ROWS};

    /// 稳定期的字符密度必须随覆盖率单调上升，否则拿不到「字」的形状。
    #[test]
    fn dense_cells_get_denser_glyphs() {
        let light = cell_char(0, 0, 0.25, 3.0, false).expect("稀疏格也要有字符");
        let heavy = cell_char(0, 0, 0.95, 3.0, false).expect("稠密格必须有字符");
        let index = |c: char| RAMP.iter().position(|r| *r == c).expect("必须取自密度串");
        assert!(index(heavy) > index(light));
    }

    /// 书写阶段墨量只能涨不能跌：不能出现「字符闪一下又变稀」。
    #[test]
    fn write_in_is_monotonic() {
        for (col, row) in [(0usize, 0usize), (COLS / 2, ROWS / 2), (COLS - 1, ROWS - 1)] {
            let mut previous = 0.0f32;
            for step in 0..=220 {
                let t = f64::from(step) / 100.0; // 0..2.2s，正好是书写段
                let ink = ink_level(col, row, 0.9, t, true);
                assert!(ink + 1e-6 >= previous, "col={col} row={row} t={t} 墨量回退");
                previous = ink;
            }
        }
    }

    /// 第一帧必须整块空白：页面刚出现时不能已经有字。
    #[test]
    fn first_frame_is_blank() {
        for col in [0, COLS / 2, COLS - 1] {
            for row in [0, ROWS / 2, ROWS - 1] {
                assert!(
                    cell_char(col, row, 1.0, 0.0, true).is_none(),
                    "col={col} row={row} 首帧不该有字符"
                );
            }
        }
    }

    /// 书写刚开始时靠后的格子必须还空着，字才是「扫过去」写出来的。
    #[test]
    fn assemble_phase_keeps_trailing_cells_hidden() {
        assert!(cell_char(COLS - 1, ROWS - 1, 0.9, 0.0, true).is_none());
        assert!(cell_char(0, 0, 0.0, 3.0, true).is_none());
    }
}
