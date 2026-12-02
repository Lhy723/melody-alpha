//! 布局设置：侧边栏宽度/折叠状态、旧演示页遗留字段（仅向后兼容）与窗口几何。
//!
//! PL-8 收口为微内核插件宿主后，`view_mode` / `dock_layout_json` /
//! `layout_locked` / `restore_dock_layout` 已经没有任何宿主视图消费；它们
//! 仍保留在结构体里并带 `#[serde(default)]`，用于无缝载入旧用户的
//! `config.json`（丢弃字段会让整份配置被判损坏）。
//!
//! 窗口几何（[`WindowBoundsConfig`]）的恢复逻辑刻意做成**纯函数**
//! （[`sanitize_window_bounds`]）：多屏钳制必须能在不启动窗口的情况下单测，
//! 否则「拔掉外接屏后窗口恢复到屏幕外」这类缺陷只能靠人肉复现。

use serde::{Deserialize, Serialize};

/// 侧边栏默认宽度（逻辑像素）。
pub const SIDEBAR_WIDTH_DEFAULT: f32 = 240.0;
/// 侧边栏宽度下限。
pub const SIDEBAR_WIDTH_MIN: f32 = 180.0;
/// 侧边栏宽度上限。
pub const SIDEBAR_WIDTH_MAX: f32 = 380.0;
/// 窗口标题栏安全区高度（逻辑像素）。
///
/// 恢复窗口几何时，这一段必须落在某台显示器的工作区内：用户总要有地方
/// 拖得动窗口（macOS 的窗口只能从标题栏拖动）。
pub const WINDOW_TITLEBAR_SAFE_HEIGHT: f32 = 38.0;
/// 标题栏安全区至少要在屏内可见的宽度（逻辑像素）。
///
/// 只要露出这么一截，用户就能把窗口拖回来；比整窗可见宽松得多，因此
/// 「窗口一半在屏幕外」这种刻意摆位不会被强行搬走。
pub const WINDOW_TITLEBAR_MIN_VISIBLE_WIDTH: f32 = 120.0;
/// Dock 布局 JSON 允许的最大长度。
///
/// 一个真实布局（含嵌套分屏与多标签）序列化后在数 KB 量级；超过这个上限
/// 只可能是被写坏的文件或外部注入，一律当作损坏数据处理。
pub const DOCK_LAYOUT_JSON_MAX_LEN: usize = 512 * 1024;

/// 主内容区的展示方式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContentViewMode {
    /// 列表视图。
    #[default]
    List,
    /// 网格视图。
    Grid,
}

/// 持久化的窗口几何（逻辑像素，全局坐标系）。
///
/// 坐标系即 GPUI 的窗口坐标：`x` 向右、`y` 向下，多屏时各显示器的原点可能
/// 为负数。字段名就是 `config.json` 的落盘格式，不要随意改名。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowBoundsConfig {
    /// 窗口左上角 X。
    pub x: f32,
    /// 窗口左上角 Y。
    pub y: f32,
    /// 窗口宽度。
    pub width: f32,
    /// 窗口高度。
    pub height: f32,
    /// 上次退出时是否处于最大化（macOS 的 zoom）状态。
    #[serde(default)]
    pub maximized: bool,
}

impl WindowBoundsConfig {
    /// 几何是否可用：四个数值都必须是有限值，且尺寸为正。
    ///
    /// `NaN` / `Infinity` / 0 / 负数只可能来自被写坏的配置文件或异常的平台
    /// 回调，一律判为不可用（启动时退回居中打开，运行时不写盘）。
    pub fn is_valid(&self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
            && self.width > 0.0
            && self.height > 0.0
    }

    /// 是否与另一份几何「几乎相同」；差异小于半像素时视为没变。
    ///
    /// 拖拽窗口的每一帧回调都会走到这里：像素级抖动不该反复重置写盘防抖。
    pub fn is_close_to(&self, other: &Self) -> bool {
        const EPSILON: f32 = 0.5;
        self.maximized == other.maximized
            && (self.x - other.x).abs() < EPSILON
            && (self.y - other.y).abs() < EPSILON
            && (self.width - other.width).abs() < EPSILON
            && (self.height - other.height).abs() < EPSILON
    }
}

/// 一台已连接显示器的可见工作区（逻辑像素，已扣除菜单栏与 Dock）。
///
/// `melody-core` 不依赖 GPUI，因此用这个最小的纯数据快照替代
/// `PlatformDisplay`，让多屏钳制成为可单测的纯函数。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayWorkArea {
    /// 工作区左上角 X。
    pub x: f32,
    /// 工作区左上角 Y。
    pub y: f32,
    /// 工作区宽度。
    pub width: f32,
    /// 工作区高度。
    pub height: f32,
}

impl DisplayWorkArea {
    /// 构造并校验一台显示器的工作区；非法尺寸返回 `None`。
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Option<Self> {
        let valid = x.is_finite()
            && y.is_finite()
            && width.is_finite()
            && height.is_finite()
            && width > 0.0
            && height > 0.0;
        valid.then_some(Self {
            x,
            y,
            width,
            height,
        })
    }

    /// 右边界。
    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    /// 下边界。
    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }
}

/// 布局设置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutSettings {
    /// 侧边栏宽度，默认 [`SIDEBAR_WIDTH_DEFAULT`]，约束在
    /// [`SIDEBAR_WIDTH_MIN`]..=[`SIDEBAR_WIDTH_MAX`]。
    pub sidebar_width: f32,
    /// 侧边栏是否折叠。
    pub sidebar_collapsed: bool,
    /// 旧「资料空间」视图模式。
    ///
    /// PL-8 之后宿主不再读取；结构体级 `#[serde(default)]` 让它随旧配置一起
    /// 静默载入（缺字段时用 `LayoutSettings::default()` 的值）。
    pub view_mode: ContentViewMode,
    /// 旧 DockArea 序列化布局快照（仅向后兼容）。
    pub dock_layout_json: Option<String>,
    /// 旧布局锁定状态（仅向后兼容）。
    pub layout_locked: bool,
    /// 旧「启动时恢复 Dock 分屏布局」开关（仅向后兼容）。
    pub restore_dock_layout: bool,
    /// 上次退出时的窗口几何（缺失时居中打开，见 [`sanitize_window_bounds`]）。
    #[serde(default)]
    pub window_bounds: Option<WindowBoundsConfig>,
}

impl Default for LayoutSettings {
    fn default() -> Self {
        Self {
            sidebar_width: SIDEBAR_WIDTH_DEFAULT,
            sidebar_collapsed: false,
            view_mode: ContentViewMode::List,
            dock_layout_json: None,
            layout_locked: false,
            restore_dock_layout: true,
            window_bounds: None,
        }
    }
}

impl LayoutSettings {
    /// 修正越界或非法的字段。
    pub fn sanitize(&mut self) {
        self.sidebar_width = clamp_sidebar_width(self.sidebar_width);
        self.sanitize_dock_layout_json();
        // 非有限值 / 非正尺寸的窗口几何直接丢弃：下次启动居中打开，
        // 好过让窗口消失在一块不存在的屏幕坐标上。
        if self.window_bounds.is_some_and(|bounds| !bounds.is_valid()) {
            tracing::debug!("窗口几何包含非法数值，已丢弃并回退居中打开");
            self.window_bounds = None;
        }
    }

    /// 丢弃明显非法的 Dock 布局快照。
    ///
    /// 这里只做“成本极低且不可能误判”的粗筛（空白串、超长串）。真正的
    /// schema 校验需要 GPUI 的 `DockAreaState`，放在 `melody-app` 里做，
    /// 失败时回退默认布局。
    fn sanitize_dock_layout_json(&mut self) {
        let Some(json) = self.dock_layout_json.as_ref() else {
            return;
        };
        if json.trim().is_empty() {
            tracing::debug!("Dock 布局快照为空，已清除");
            self.dock_layout_json = None;
        } else if json.len() > DOCK_LAYOUT_JSON_MAX_LEN {
            tracing::warn!(
                len = json.len(),
                max = DOCK_LAYOUT_JSON_MAX_LEN,
                "Dock 布局快照超长，已丢弃并回退默认布局"
            );
            self.dock_layout_json = None;
        }
    }
}

/// 把侧边栏宽度限制在合法区间内；非有限值回退默认宽度。
pub fn clamp_sidebar_width(width: f32) -> f32 {
    if width.is_finite() {
        width.clamp(SIDEBAR_WIDTH_MIN, SIDEBAR_WIDTH_MAX)
    } else {
        SIDEBAR_WIDTH_DEFAULT
    }
}

/// 启动时把持久化的窗口几何钳制成**一定可见**的几何。
///
/// 纯函数：不读 GPUI 全局态，显示器工作区由调用方以
/// [`DisplayWorkArea`] 快照传入，因此多屏场景可以在单测里精确构造。
///
/// 规则（顺序有意义）：
///
/// 1. `saved` 为 `None`、含 `NaN`/`Infinity` 或非正尺寸 → `None`（调用方居中打开）；
/// 2. 取与窗口矩形重叠面积最大的显示器作为「所在屏」；一台都不相交（例如
///    外接屏已拔掉）时退回列表第一台（主屏）；
/// 3. `width` / `height` 钳制在 `[min, 所在屏工作区尺寸]`；
/// 4. 标题栏安全区（顶部 [`WINDOW_TITLEBAR_SAFE_HEIGHT`]，且至少露出
///    [`WINDOW_TITLEBAR_MIN_VISIBLE_WIDTH`] 宽度）若不在任何显示器工作区内，
///    把窗口整体平移回所在屏的工作区里。
///
/// 第 4 步只在「真的够不着」时才搬运，因此有意把窗口一半拖到屏幕外的摆位
/// 不会被强行归位。
pub fn sanitize_window_bounds(
    saved: Option<WindowBoundsConfig>,
    min_width: f32,
    min_height: f32,
    displays: &[DisplayWorkArea],
) -> Option<WindowBoundsConfig> {
    let saved = saved?;
    if !saved.is_valid() || displays.is_empty() {
        return None;
    }

    // 1) 窗口当前落在哪台显示器上：按重叠面积取最大者，全都不相交则回主屏。
    let target = displays
        .iter()
        .map(|area| (*area, overlap_area(&saved, area)))
        .filter(|(_, overlap)| *overlap > 0.0)
        .max_by(|left, right| left.1.total_cmp(&right.1))
        .map(|(area, _)| area)
        .unwrap_or(displays[0]);

    // 2) 尺寸既不能小于窗口最小尺寸，也不能超出所在屏；屏比最小尺寸还小
    //    （异常的显示器上报）时以屏幕为准，否则窗口会大到完全不可用。
    let width = saved.width.clamp(min_width.min(target.width), target.width);
    let height = saved
        .height
        .clamp(min_height.min(target.height), target.height);

    // 3) 标题栏安全区够得着就原样恢复（保留用户刻意摆出的「半出屏」位置）。
    let mut bounds = WindowBoundsConfig {
        x: saved.x,
        y: saved.y,
        width,
        height,
        maximized: saved.maximized,
    };
    if !titlebar_safe_zone_visible(&bounds, displays) {
        bounds.x = clamp_axis(bounds.x, target.x, target.right() - width);
        bounds.y = clamp_axis(bounds.y, target.y, target.bottom() - height);
    }
    // 4) 极端情况兜底（工作区尺寸 < 最小窗口尺寸时上面的区间可能仍然无解）：
    //    直接贴住工作区左上角，标题栏一定会露出来。
    if !titlebar_safe_zone_visible(&bounds, displays) {
        bounds.x = target.x;
        bounds.y = target.y;
    }

    Some(bounds)
}

/// 标题栏安全区是否在任一显示器工作区内。
fn titlebar_safe_zone_visible(bounds: &WindowBoundsConfig, displays: &[DisplayWorkArea]) -> bool {
    let band = bounds.height.min(WINDOW_TITLEBAR_SAFE_HEIGHT);
    let required_width = WINDOW_TITLEBAR_MIN_VISIBLE_WIDTH.min(bounds.width);

    displays.iter().any(|area| {
        let horizontal = overlap_length(bounds.x, bounds.x + bounds.width, area.x, area.right());
        let vertical = overlap_length(bounds.y, bounds.y + band, area.y, area.bottom());
        horizontal >= required_width && vertical >= band - 0.5
    })
}

/// 窗口矩形与显示器工作区的重叠面积（无重叠时为 0）。
fn overlap_area(bounds: &WindowBoundsConfig, area: &DisplayWorkArea) -> f32 {
    let width = overlap_length(bounds.x, bounds.x + bounds.width, area.x, area.right());
    let height = overlap_length(bounds.y, bounds.y + bounds.height, area.y, area.bottom());
    width * height
}

/// 两条线段的公共长度（无交集时为 0）。
fn overlap_length(start: f32, end: f32, other_start: f32, other_end: f32) -> f32 {
    (end.min(other_end) - start.max(other_start)).max(0.0)
}

/// 把 `value` 夹在 `[low, high]` 内；`high < low`（屏幕比窗口还小）时回退 `low`。
fn clamp_axis(value: f32, low: f32, high: f32) -> f32 {
    if high <= low {
        low
    } else {
        value.clamp(low, high)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 主屏：1440×900，原点 `(0, 0)`，扣掉菜单栏与 Dock 后的可见工作区。
    fn primary() -> DisplayWorkArea {
        DisplayWorkArea::new(0.0, 25.0, 1440.0, 850.0).unwrap_or(DisplayWorkArea {
            x: 0.0,
            y: 0.0,
            width: 1440.0,
            height: 900.0,
        })
    }

    /// 外接屏：挂在主屏左侧，原点为负。
    fn external() -> DisplayWorkArea {
        DisplayWorkArea::new(-1920.0, 0.0, 1920.0, 1080.0).unwrap_or(DisplayWorkArea {
            x: -1920.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
        })
    }

    fn bounds(x: f32, y: f32, width: f32, height: f32) -> WindowBoundsConfig {
        WindowBoundsConfig {
            x,
            y,
            width,
            height,
            maximized: false,
        }
    }

    #[test]
    fn default_width_is_240() {
        assert!((LayoutSettings::default().sidebar_width - 240.0).abs() < f32::EPSILON);
    }

    #[test]
    fn default_layout_has_no_saved_window_bounds() {
        assert_eq!(LayoutSettings::default().window_bounds, None);
    }

    #[test]
    fn dock_layout_snapshot_is_dropped_when_blank_or_oversized() {
        let mut settings = LayoutSettings {
            dock_layout_json: Some("   \n".to_string()),
            ..LayoutSettings::default()
        };

        settings.sanitize();
        assert_eq!(settings.dock_layout_json, None);

        settings.dock_layout_json = Some("{\"center\":{}}".to_string());
        settings.sanitize();
        assert_eq!(
            settings.dock_layout_json.as_deref(),
            Some("{\"center\":{}}"),
            "合法快照必须原样保留"
        );

        settings.dock_layout_json = Some("x".repeat(DOCK_LAYOUT_JSON_MAX_LEN + 1));
        settings.sanitize();
        assert_eq!(settings.dock_layout_json, None);
    }

    #[test]
    fn clamp_keeps_width_inside_range() {
        assert!((clamp_sidebar_width(100.0) - SIDEBAR_WIDTH_MIN).abs() < f32::EPSILON);
        assert!((clamp_sidebar_width(999.0) - SIDEBAR_WIDTH_MAX).abs() < f32::EPSILON);
        assert!((clamp_sidebar_width(260.0) - 260.0).abs() < f32::EPSILON);
        assert!((clamp_sidebar_width(f32::NAN) - SIDEBAR_WIDTH_DEFAULT).abs() < f32::EPSILON);
    }

    #[test]
    fn window_bounds_roundtrip_through_json() {
        let settings = LayoutSettings {
            window_bounds: Some(WindowBoundsConfig {
                x: -320.0,
                y: 64.0,
                width: 1200.0,
                height: 780.0,
                maximized: true,
            }),
            ..LayoutSettings::default()
        };

        let json = serde_json::to_string(&settings)
            .unwrap_or_else(|error| panic!("序列化必须成功：{error}"));
        let decoded: LayoutSettings =
            serde_json::from_str(&json).unwrap_or_else(|error| panic!("反序列化必须成功：{error}"));
        assert_eq!(decoded.window_bounds, settings.window_bounds);
        assert!(json.contains("\"window_bounds\""));

        // `maximized` 缺失时回退 false（旧版只写了四个坐标字段）。
        let partial: LayoutSettings =
            serde_json::from_str(r#"{"window_bounds":{"x":10,"y":20,"width":800,"height":600}}"#)
                .unwrap_or_else(|error| panic!("缺少 maximized 必须兼容：{error}"));
        let bounds = partial
            .window_bounds
            .unwrap_or_else(|| panic!("坐标必须保留"));
        assert_eq!((bounds.x, bounds.y), (10.0, 20.0));
        assert!(!bounds.maximized);
    }

    #[test]
    fn legacy_config_without_window_bounds_still_loads() {
        // 旧版 `config.json` 里完全没有这个字段：必须静默回退 `None`。
        let legacy: LayoutSettings =
            serde_json::from_str(r#"{"sidebar_width":300.0,"sidebar_collapsed":true}"#)
                .unwrap_or_else(|error| panic!("旧配置必须能解析：{error}"));
        assert!((legacy.sidebar_width - 300.0).abs() < f32::EPSILON);
        assert!(legacy.sidebar_collapsed);
        assert_eq!(legacy.window_bounds, None);
    }

    #[test]
    fn legacy_demo_fields_still_parse_for_backward_compatibility() {
        // PL-8 已移除资料空间 / 工作台等演示页，但旧用户的 `config.json` 里
        // 仍然会带着这些字段。`#[serde(default)]` 必须让它们静默载入，
        // 而不是把整份配置判为损坏。
        let legacy: LayoutSettings = serde_json::from_str(
            r#"{
                "sidebar_width": 260.0,
                "sidebar_collapsed": false,
                "view_mode": "Grid",
                "dock_layout_json": "{\"center\":{}}",
                "layout_locked": true,
                "restore_dock_layout": false
            }"#,
        )
        .unwrap_or_else(|error| panic!("旧配置必须能解析：{error}"));

        assert!((legacy.sidebar_width - 260.0).abs() < f32::EPSILON);
        assert_eq!(legacy.view_mode, ContentViewMode::Grid);
        assert_eq!(legacy.dock_layout_json.as_deref(), Some("{\"center\":{}}"));
        assert!(legacy.layout_locked);
        assert!(!legacy.restore_dock_layout);

        // 缺字段同样不报错：全部回退默认值。
        let minimal: LayoutSettings = serde_json::from_str(r#"{"sidebar_width":300.0}"#)
            .unwrap_or_else(|error| panic!("缺字段必须兼容：{error}"));
        assert_eq!(minimal.view_mode, ContentViewMode::List);
        assert_eq!(minimal.dock_layout_json, None);
        assert!(!minimal.layout_locked);
        assert!(minimal.restore_dock_layout);
    }

    #[test]
    fn invalid_window_bounds_are_dropped_on_load() {
        // NaN / Infinity / 非正尺寸：解析能过（serde_json 允许 `null` 与有限数字，
        // 这里用 `1e40` 制造 `Infinity`），但 `sanitize` 必须把它们丢掉。
        for json in [
            r#"{"window_bounds":{"x":null,"y":0,"width":100,"height":100}}"#,
            r#"{"window_bounds":{"x":0,"y":0,"width":0,"height":100}}"#,
            r#"{"window_bounds":{"x":0,"y":0,"width":100,"height":-5}}"#,
            r#"{"window_bounds":{"x":1e40,"y":0,"width":100,"height":100}}"#,
        ] {
            // `null` 字段直接解析失败也算「丢弃」，与回落默认值等价。
            let mut settings: LayoutSettings = serde_json::from_str(json).unwrap_or_default();
            settings.sanitize();
            assert_eq!(settings.window_bounds, None, "非法几何必须被丢弃：{json}");
        }

        // 合法几何在 sanitize 后必须原样保留。
        let mut settings = LayoutSettings {
            window_bounds: Some(bounds(100.0, 100.0, 1000.0, 700.0)),
            ..LayoutSettings::default()
        };
        settings.sanitize();
        assert_eq!(
            settings.window_bounds,
            Some(bounds(100.0, 100.0, 1000.0, 700.0))
        );
    }

    #[test]
    fn nan_and_negative_sizes_are_rejected_by_is_valid() {
        assert!(bounds(0.0, 0.0, 800.0, 600.0).is_valid());
        assert!(!bounds(f32::NAN, 0.0, 800.0, 600.0).is_valid());
        assert!(!bounds(0.0, f32::INFINITY, 800.0, 600.0).is_valid());
        assert!(!bounds(0.0, 0.0, 0.0, 600.0).is_valid());
        assert!(!bounds(0.0, 0.0, 800.0, -1.0).is_valid());
    }

    #[test]
    fn sanitize_keeps_a_normal_restore_untouched() {
        let saved = bounds(200.0, 120.0, 1000.0, 700.0);
        let sanitized = sanitize_window_bounds(Some(saved), 960.0, 640.0, &[primary()])
            .unwrap_or_else(|| panic!("正常几何必须恢复"));
        assert_eq!(sanitized, saved);
    }

    #[test]
    fn sanitize_allows_a_deliberately_half_offscreen_window() {
        // 标题栏安全区仍然够得着（露出 300px 且完整 38px 高）时不搬运。
        let saved = bounds(-300.0, 100.0, 1200.0, 700.0);
        let sanitized = sanitize_window_bounds(Some(saved), 960.0, 640.0, &[primary()])
            .unwrap_or_else(|| panic!("必须恢复"));
        assert_eq!(sanitized, saved);
    }

    #[test]
    fn sanitize_clamps_oversized_window_to_the_display() {
        let saved = bounds(0.0, 25.0, 4000.0, 3000.0);
        let sanitized = sanitize_window_bounds(Some(saved), 960.0, 640.0, &[primary()])
            .unwrap_or_else(|| panic!("必须恢复"));
        assert!((sanitized.width - 1440.0).abs() < f32::EPSILON);
        assert!((sanitized.height - 850.0).abs() < f32::EPSILON);
        // 位置不变（标题栏一开始就在屏内）。
        assert!((sanitized.x - 0.0).abs() < f32::EPSILON);
        assert!((sanitized.y - 25.0).abs() < f32::EPSILON);
    }

    #[test]
    fn sanitize_clamps_undersized_window_up_to_the_minimum() {
        let saved = bounds(100.0, 100.0, 320.0, 240.0);
        let sanitized = sanitize_window_bounds(Some(saved), 960.0, 640.0, &[primary()])
            .unwrap_or_else(|| panic!("必须恢复"));
        assert!((sanitized.width - 960.0).abs() < f32::EPSILON);
        assert!((sanitized.height - 640.0).abs() < f32::EPSILON);
        assert!((sanitized.x - 100.0).abs() < f32::EPSILON);
        assert!((sanitized.y - 100.0).abs() < f32::EPSILON);
    }

    #[test]
    fn sanitize_pulls_back_bounds_from_a_removed_external_display() {
        // 上次在外接屏（原点 -1920）上，本次只剩主屏：必须拉回主屏可见区。
        let saved = bounds(-1600.0, 200.0, 1200.0, 800.0);
        let sanitized = sanitize_window_bounds(Some(saved), 960.0, 640.0, &[primary()])
            .unwrap_or_else(|| panic!("必须回退到主屏而不是丢配置"));
        let area = primary();
        assert!(sanitized.x >= area.x, "必须回到主屏右侧：{sanitized:?}");
        assert!(
            sanitized.x + sanitized.width <= area.right(),
            "右边界不能越过主屏：{sanitized:?}"
        );
        assert!(sanitized.y >= area.y);
        assert!(sanitized.y + sanitized.height <= area.bottom());
        assert_eq!((sanitized.width, sanitized.height), (1200.0, 800.0));
        // 平移而不是缩小。
        assert!(titlebar_safe_zone_visible(&sanitized, &[area]));
    }

    #[test]
    fn sanitize_keeps_a_window_on_a_still_connected_secondary_display() {
        // 外接屏还在：窗口在负坐标上必须原样恢复，不能强行搬回主屏。
        let saved = bounds(-1800.0, 60.0, 1200.0, 800.0);
        let sanitized = sanitize_window_bounds(Some(saved), 960.0, 640.0, &[primary(), external()])
            .unwrap_or_else(|| panic!("必须恢复"));
        assert_eq!(sanitized, saved);
        // 尺寸上限来自「所在屏」（外接屏 1920 宽），不是主屏。
        let huge = bounds(-1900.0, 0.0, 4000.0, 3000.0);
        let sanitized = sanitize_window_bounds(Some(huge), 960.0, 640.0, &[primary(), external()])
            .unwrap_or_else(|| panic!("必须恢复"));
        assert!((sanitized.width - 1920.0).abs() < f32::EPSILON);
        assert!((sanitized.height - 1080.0).abs() < f32::EPSILON);
    }

    #[test]
    fn sanitize_falls_back_when_there_is_no_display_information() {
        // 启动早期拿不到显示器列表时不要猜坐标：返回 None 让调用方居中打开。
        assert_eq!(
            sanitize_window_bounds(Some(bounds(10.0, 10.0, 800.0, 600.0)), 960.0, 640.0, &[]),
            None
        );
        assert_eq!(
            sanitize_window_bounds(None, 960.0, 640.0, &[primary()]),
            None
        );
    }

    #[test]
    fn sanitize_preserves_the_maximized_flag() {
        let saved = WindowBoundsConfig {
            maximized: true,
            ..bounds(200.0, 100.0, 1000.0, 700.0)
        };
        let sanitized = sanitize_window_bounds(Some(saved), 960.0, 640.0, &[primary()])
            .unwrap_or_else(|| panic!("必须恢复"));
        assert!(sanitized.maximized);
    }

    #[test]
    fn sanitize_pulls_a_titlebar_that_is_above_the_work_area_down() {
        // 菜单栏下方的负 Y（例如上次显示器布局不同）：标题栏被切掉一半，
        // 必须整体下移到工作区内。
        let saved = bounds(100.0, -20.0, 1200.0, 800.0);
        let sanitized = sanitize_window_bounds(Some(saved), 960.0, 640.0, &[primary()])
            .unwrap_or_else(|| panic!("必须恢复"));
        assert!(sanitized.y >= primary().y);
        assert!(titlebar_safe_zone_visible(&sanitized, &[primary()]));
    }

    #[test]
    fn near_identical_bounds_are_treated_as_unchanged() {
        let saved = bounds(100.0, 100.0, 1000.0, 700.0);
        let same = bounds(100.2, 99.8, 1000.3, 699.7);
        assert!(saved.is_close_to(&same), "亚像素抖动不该触发写盘");
        assert!(!saved.is_close_to(&bounds(101.0, 100.0, 1000.0, 700.0)));
        assert!(!saved.is_close_to(&bounds(100.0, 100.0, 1000.0, 700.0).maximized_copy()));
    }

    #[test]
    fn display_work_area_rejects_non_finite_values() {
        assert_eq!(DisplayWorkArea::new(0.0, 0.0, 0.0, 100.0), None);
        assert_eq!(DisplayWorkArea::new(f32::NAN, 0.0, 100.0, 100.0), None);
        assert_eq!(DisplayWorkArea::new(0.0, 0.0, f32::INFINITY, 100.0), None);
        let area = DisplayWorkArea::new(-1920.0, 0.0, 1920.0, 1080.0)
            .unwrap_or_else(|| panic!("合法工作区"));
        assert!((area.right() - 0.0).abs() < f32::EPSILON);
        assert!((area.bottom() - 1080.0).abs() < f32::EPSILON);
    }

    /// 测试辅助：把同一份几何标记为最大化。
    trait MaximizedCopy {
        fn maximized_copy(self) -> Self;
    }

    impl MaximizedCopy for WindowBoundsConfig {
        fn maximized_copy(mut self) -> Self {
            self.maximized = true;
            self
        }
    }
}
