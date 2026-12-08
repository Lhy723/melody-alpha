//! `terminal` 原生槽：插件推流的 VT 终端。
//!
//! # props（JSON）
//!
//! ```json
//! {
//!   "pane_id": "melody.demo:main",  // 必填，推流给出的 `<plugin_id>:<local>`，原样使用
//!   "title": "构建输出",             // 可选，头部标题
//!   "cols": 80,                     // 可选，首帧尺寸（实测到可视区后自动 resize）
//!   "rows": 24,                     // 可选
//!   "fill": true                    // 可选，撑满父容器（贴底终端抽屉）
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
//! VT 解析、网格渲染与键鼠交互都在 [`crate::terminal_surface`]，与工作台贴底
//! 终端共用同一份实现；本文件只负责插件槽的 props / 推流缓冲适配。

use std::rc::Rc;

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use super::{runtime_unavailable, tint, TerminalOutbound, MONO_CHAR_WIDTH, WIDGET_LINE_HEIGHT};
use crate::plugins::renderer::{TokenPalette, ViewRenderContext, WidgetError, WidgetRuntimeHandle};
use melody_plugin_api::Spacing;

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

    // 取出（必要时创建）面板状态、焦点句柄与量尺寸句柄。
    let (pane, focus, measure, selection) = {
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
            entry.selection,
        )
    };
    let focused = focus.is_focused(window);

    // 消费积压字节。
    let pending = runtime.borrow_mut().take_pending(&props.pane_id);
    if let Some(bytes) = pending {
        if let Ok(mut pane) = pane.try_borrow_mut() {
            pane.feed(&bytes);
        }
    }
    let cursor_visible = runtime.borrow().cursor_visible(focused, ctx.motion_enabled);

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
            runtime.borrow_mut().mark_measure_requested(&key);
            window.request_animation_frame();
        })
    };

    let (cols, rows) = pane
        .try_borrow()
        .map(|pane| (pane.columns(), pane.screen_rows()))
        .unwrap_or((0, 0));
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

    let border = if focused {
        palette.primary
    } else {
        palette.border
    };
    let fills = props.fill || props.height.is_some();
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
    panel
        .child(header)
        .child(TerminalSurface {
            id: SharedString::from(node_id.to_string()),
            pane,
            focus,
            measure,
            selection,
            cursor_visible,
            palette,
            hooks: TerminalHooks {
                input,
                resize,
                selection_start,
                selection_extend,
                selection_end,
            },
            fill: fills,
            max_height: Some(TERMINAL_MAX_HEIGHT),
            measure_fallback: Some(measure_fallback),
        })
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
