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
//! 渲染器本身不持有跨帧状态：输入框 / 下拉框 / 滑块实体、显隐与过渡代次都
//! 由调用方通过 [`PluginViewHost`] 注入（[`PluginViewState`] 是默认实现），
//! 事件回调与主题快照走 [`ViewRenderContext`]，因此同一棵树可以同时被插件
//! 页面与设置页复用。

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap, HashSet},
    ops::Range,
    rc::Rc,
    sync::{LazyLock, Mutex},
    time::Instant,
};

use crate::plugins::drop_target::drop_target_of;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    accordion::Accordion,
    alert::{Alert, AlertVariant},
    avatar::Avatar,
    breadcrumb::{Breadcrumb, BreadcrumbItem as KitBreadcrumbItem},
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputState, Textarea, TextareaState},
    pagination::Pagination,
    progress::Progress,
    searchable_list::{SearchableListItem, SearchableVec},
    select::{Select, SelectState},
    skeleton::Skeleton,
    slider::{Slider, SliderState},
    switch::Switch,
    v_flex, ActiveTheme as _, Disableable as _, Icon, Sizable as _, Size as KitSize,
};
use gpui_kit::prelude::{
    FluentBuilder as _, InteractiveElement as _, StatefulInteractiveElement as _,
};
use gpui_kit::*;
use melody_plugin_api::{
    canvas_click_event, AccordionItem as ApiAccordionItem, BreadcrumbItem as ApiBreadcrumbItem,
    ButtonStyle, ColorToken, ControlSize, DrawCmd, ListItem, Point as ApiPoint, RadiusToken,
    Spacing, StackAlign, StackJustify, TextAlign, TextSize, TextWeight, TransitionKind, TreeNode,
    UiEvent, ViewNode, ViewSelectOption, MAX_AVATAR_SIZE, MAX_GRID_COLUMNS, MAX_LAYOUT_DIMENSION,
};

use crate::motion::{
    animated_enter_directional, animated_fade, presence_offset, presence_opacity, transition_id,
    MotionDirection, PresenceTransition, DURATION_STANDARD,
};
use crate::plugins::mention_input::{MentionEntry, MentionSeed};
use crate::plugins::split_view::{clamp_split_ratio, SplitDrag, SplitRatioEntry};
use crate::plugins::virtual_list::VirtualScrollCache;
use crate::ui::{RADIUS_LG, RADIUS_MD, RADIUS_SM, RADIUS_XS};

/// 画布点击的命中容差（逻辑像素）：细线也要点得中。
pub const CANVAS_HIT_TOLERANCE: f32 = 4.0;
/// Markdown 预览渲染的块数量上限（防止超大文档拖垮布局）。
pub const MAX_MARKDOWN_BLOCKS: usize = 512;
/// Markdown 预览单个代码块的行数上限。
pub const MAX_MARKDOWN_CODE_LINES: usize = 256;
/// 代码块最多渲染的行数（超出部分提示截断）。
pub const MAX_CODE_BLOCK_LINES: usize = 512;
/// 卡片圆角。
pub(crate) const CARD_RADIUS: Pixels = px(RADIUS_LG);
/// 控件圆角。
pub(crate) const CONTROL_RADIUS: Pixels = px(RADIUS_SM);
/// `ViewNode::Page` 兜底渲染时侧栏的固定宽度（真正的插件侧栏由壳层托管）。
const PAGE_SIDEBAR_WIDTH: Pixels = px(240.);
/// Markdown 正文的最大阅读宽度：可读性优先于铺满整块内容区。
const MARKDOWN_READING_WIDTH: Pixels = px(720.);
/// Markdown 正文字号。
const MARKDOWN_BODY_SIZE: f32 = 14.;
/// Markdown 正文行高（相对字号的倍数）。
const MARKDOWN_LINE_HEIGHT: f32 = 1.65;
/// Markdown 标题相对正文的字号比例（对齐 Kettu `--type-ratio-h1/h2/h3`）。
const MARKDOWN_H1_SCALE: f32 = 1.3333;
const MARKDOWN_H2_SCALE: f32 = 1.1;
const MARKDOWN_H3_SCALE: f32 = 1.0;
/// Markdown 行内代码相对正文的字号比例（Kettu `0.8667em`）。
const MARKDOWN_INLINE_CODE_SCALE: f32 = 0.8667;
/// Markdown 代码块字号与行高（Kettu `--text-code` 12px / 20px）。
const MARKDOWN_CODE_SIZE: f32 = 12.;
const MARKDOWN_CODE_LINE_HEIGHT: f32 = 1.7;
/// Markdown 表格与引用块字号（Kettu 13px）。
const MARKDOWN_TABLE_SIZE: f32 = 13.;
const MARKDOWN_BLOCKQUOTE_SIZE: f32 = 13.;
/// Markdown 标题行高（Kettu `--line-height-heading` / `--line-height-tight`）。
const MARKDOWN_HEADING_LINE_HEIGHT: f32 = 1.4;
const MARKDOWN_HEADING_TIGHT_LINE_HEIGHT: f32 = 1.35;
const MARKDOWN_HEADING_3_LINE_HEIGHT: f32 = 1.5;
/// Markdown 语言标签 / 说明文字字号（Kettu caption 11px）。
const MARKDOWN_CAPTION_SIZE: f32 = 11.;
/// 树 / 列表行与壳层原生侧栏一致的紧凑字号。
const SIDEBAR_ROW_TEXT_SIZE: f32 = 13.;
/// 侧栏行的左右内边距。
const SIDEBAR_ROW_PADDING_X: f32 = 8.;
/// 侧栏行的上下内边距。
const SIDEBAR_ROW_PADDING_Y: f32 = 5.;
/// 侧栏行内图标与文字之间的间距。
const SIDEBAR_ROW_GAP: f32 = 6.;
/// 树形每一级的缩进量。
const TREE_INDENT_STEP: f32 = 12.;
/// 叶子节点补齐的展开箭头占位宽度（让文件图标与目录图标纵向对齐）。
const TREE_CHEVRON_WIDTH: f32 = 13.;
/// 树选中行的中性高亮透明度（不再用低对比度的蓝底蓝字）。
const ROW_SELECTED_ALPHA: f32 = 0.10;
/// 树 / 列表行的悬停高亮透明度。
const ROW_HOVER_ALPHA: f32 = 0.05;
/// 模态框遮罩的透明度（叠加在主题前景色上，深浅两套主题都自然）。
const MODAL_SCRIM_ALPHA: f32 = 0.35;
/// 模态框卡片宽度。
const MODAL_CARD_WIDTH: Pixels = px(520.);
/// 工具栏里无标签 `Select` 的紧凑宽度下界。
const SELECT_COMPACT_MIN_WIDTH: Pixels = px(108.);
/// `HStack` 内输入框的最小宽度：窄侧栏里也不允许 placeholder 被挤成竖排。
const INPUT_COMPACT_MIN_WIDTH: Pixels = px(120.);
/// 工具栏里无标签 `Select` 的紧凑宽度上界。
const SELECT_COMPACT_MAX_WIDTH: Pixels = px(220.);
/// 紧凑工具条 `Select` 的宽度上界（`Select.compact`）。
const SELECT_INLINE_MAX_WIDTH: Pixels = px(240.);
/// 表格内部滚动的最大高度（超过后表头固定在顶部、行内滚动）。
const TABLE_MAX_HEIGHT: Pixels = px(320.);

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
    /// 窗口 / 终端底色（终端槽的行底色用它，保证与整窗主题一致）。
    pub background: Hsla,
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
            background: theme.background,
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
// 权限微胶囊（已安装卡片 / 市场列表卡片 / 插件详情页共用）
// ---------------------------------------------------------------------------

/// 高风险权限（写入 / 执行 / 联网）的底色透明度。
const PERMISSION_CHIP_RISKY_ALPHA: f32 = 0.10;
/// 高风险权限的描边透明度。
const PERMISSION_CHIP_RISKY_BORDER_ALPHA: f32 = 0.45;
/// 高风险权限文字的「警示色 → 前景色」混合权重。
///
/// 浅色主题里 `warning` 原色贴在淡黄底上几乎读不出来：往前景色方向混一档，
/// 得到的仍是警示色系、却明显更深（深色主题下则更亮），两套主题都够对比度。
const PERMISSION_CHIP_RISKY_TEXT_MIX: f32 = 0.45;
/// 普通权限的中性底色透明度。
const PERMISSION_CHIP_NEUTRAL_ALPHA: f32 = 0.05;

/// 一个权限微胶囊：高风险权限用警示色轻轻点出，其余保持中性灰。
///
/// 三处界面（已安装卡片、市场列表卡片、插件详情页）共用这一份实现，同一份
/// 权限声明在任何位置的颜色、尺寸、圆角都完全一致；此前各处自己画，列表里
/// 一排权限全被刷成警示黄，读起来像满屏报错。
/// 运行档位的展示名。
pub fn runtime_tier_label(tier: melody_plugin_api::RuntimeTier) -> &'static str {
    match tier {
        melody_plugin_api::RuntimeTier::Wasm => "WASM 沙箱",
        melody_plugin_api::RuntimeTier::Sidecar => "原生可信进程",
    }
}

/// Sidecar 档位的信任提示正文。
pub const SIDECAR_TRUST_TEXT: &str = "原生可信进程，运行于本机用户权限，不受 WASM 权限沙箱限制。下方能力声明是运行提示，不是宿主沙箱的拦截项。";
/// WASM 档位的权限说明。
pub const WASM_SANDBOX_TEXT: &str = "WASM 沙箱内运行：文件、网络与命令权限由宿主逐项拦截。";

/// 运行档位胶囊（列表卡 / 详情页共用）。
pub fn render_runtime_tier_chip(
    tier: melody_plugin_api::RuntimeTier,
    palette: &TokenPalette,
) -> AnyElement {
    let (tone, background) = match tier {
        melody_plugin_api::RuntimeTier::Wasm => (palette.muted, palette.foreground.alpha(0.06)),
        melody_plugin_api::RuntimeTier::Sidecar => (palette.warning, palette.warning.alpha(0.12)),
    };
    div()
        .flex_shrink_0()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(RADIUS_SM))
        .bg(background)
        .text_size(px(11.))
        .text_color(tone)
        .child(runtime_tier_label(tier))
        .into_any_element()
}

/// 运行档位信任提示卡：市场详情页与插件卡片共用同一套文案。
pub fn render_runtime_tier_notice(
    tier: melody_plugin_api::RuntimeTier,
    palette: &TokenPalette,
) -> AnyElement {
    let (tone, title, body) = match tier {
        melody_plugin_api::RuntimeTier::Wasm => {
            (palette.muted, "WASM 沙箱运行档", WASM_SANDBOX_TEXT)
        }
        melody_plugin_api::RuntimeTier::Sidecar => {
            (palette.warning, "原生可信运行档", SIDECAR_TRUST_TEXT)
        }
    };
    h_flex()
        .w_full()
        .items_start()
        .gap(px(6.))
        .p(px(8.))
        .rounded(px(RADIUS_MD))
        .bg(tone.alpha(0.08))
        .border_1()
        .border_color(tone.alpha(0.28))
        .child(
            Icon::new(gpui_kit::assets::IconName::TriangleAlert)
                .with_size(px(13.))
                .text_color(tone),
        )
        .child(
            v_flex()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tone)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(palette.muted)
                        .child(body),
                ),
        )
        .into_any_element()
}

pub fn render_permission_chip(
    label: impl Into<SharedString>,
    risky: bool,
    palette: &TokenPalette,
) -> AnyElement {
    let (background, border, foreground) = if risky {
        (
            palette.warning.alpha(PERMISSION_CHIP_RISKY_ALPHA),
            palette.warning.alpha(PERMISSION_CHIP_RISKY_BORDER_ALPHA),
            // 文字比底色深（浅色主题）/ 浅（深色主题）一档，两种主题都可读。
            palette
                .warning
                .blend(palette.foreground.alpha(PERMISSION_CHIP_RISKY_TEXT_MIX)),
        )
    } else {
        (
            palette.foreground.alpha(PERMISSION_CHIP_NEUTRAL_ALPHA),
            palette.border,
            palette.muted,
        )
    };
    div()
        .px(px(6.))
        .py(px(1.))
        .rounded_full()
        .bg(background)
        .border_1()
        .border_color(border)
        .text_size(px(11.))
        .text_color(foreground)
        .child(label.into())
        .into_any_element()
}

// ---------------------------------------------------------------------------
// 图标名映射
// ---------------------------------------------------------------------------

/// 历史上手写的图标名兼容映射（协议 v2 插件清单里已经在用的写法）。
///
/// 这些名字要么是语义别名（`terminal` / `notebook` 与对应的 Lucide 原始名
/// 不同），要么必须与旧版本行为逐字一致，因此不参与自动反推、直接覆盖。
const LEGACY_ICON_NAMES: &[(&str, IconName)] = &[
    ("book-open", IconName::BookOpen),
    ("book", IconName::Book),
    ("code", IconName::Code),
    ("terminal", IconName::SquareTerminal),
    ("file-text", IconName::FileText),
    ("notebook", IconName::NotebookPen),
    ("bot", IconName::Bot),
    ("scroll-text", IconName::ScrollText),
    ("sparkles", IconName::Sparkles),
    ("database", IconName::Database),
    ("globe", IconName::Globe),
    ("image", IconName::Image),
    ("music", IconName::Music),
    ("settings", IconName::Settings),
    ("search", IconName::Search),
    ("star", IconName::Star),
    ("wrench", IconName::Wrench),
    ("triangle-alert", IconName::TriangleAlert),
    ("circle-check", IconName::CircleCheck),
    ("clock", IconName::Clock),
    ("folder", IconName::Folder),
    ("folder-open", IconName::FolderOpen),
    ("cpu", IconName::Cpu),
    ("layers", IconName::Layers),
    ("bell", IconName::Bell),
    ("palette", IconName::Palette),
    ("user", IconName::User),
    // 当前内置图标集是较早的 Lucide 版本，没有 `history.svg`；Lucide 的
    // `history` 就是「时钟 + 逆时针箭头」，视觉上与 `rotate-ccw-clock` 一致。
    // 用别名兜住，插件写 `history` 不会掉成拼图。
    ("history", IconName::RotateCcwClock),
    // 同版本图标集里只有 `trash` 没有 `trash-2`：语义相同（删除），
    // 别名保证插件写 Lucide 原始名也能命中。
    ("trash-2", IconName::Trash),
    // 数字段与全大写字母段会被 `kebab_case` 拆开（`Grid2x2` → `grid-2x-2`，
    // `ArrowDown01` → `arrow-down-01`，`ArrowDownAZ` → `arrow-down-az`），
    // 反推拼不回 Lucide 原名，逐条登记。
    ("grid-2x2", IconName::Grid2x2),
    ("grid-2x2-check", IconName::Grid2x2Check),
    ("grid-2x2-plus", IconName::Grid2x2Plus),
    ("grid-2x2-x", IconName::Grid2x2X),
    ("grid-3x2", IconName::Grid3x2),
    ("grid-3x3", IconName::Grid3x3),
    ("arrow-down-0-1", IconName::ArrowDown01),
    ("arrow-down-1-0", IconName::ArrowDown10),
    ("arrow-up-0-1", IconName::ArrowUp01),
    ("arrow-up-1-0", IconName::ArrowUp10),
    ("arrow-down-a-z", IconName::ArrowDownAZ),
    ("arrow-down-z-a", IconName::ArrowDownZA),
    ("arrow-up-a-z", IconName::ArrowUpAZ),
    ("arrow-up-z-a", IconName::ArrowUpZA),
];

/// 图标名 → `gpui-kit` 图标。
///
/// 键由 [`IconName::ALL`] 在首次使用时反推（`RefreshCw` → `refresh-cw`），
/// 因此整套 Lucide 目录都能直接命中，插件不再需要宿主逐个白名单登记；
/// [`LEGACY_ICON_NAMES`] 在其上覆盖历史别名。
static ICON_BY_NAME: LazyLock<HashMap<String, IconName>> = LazyLock::new(|| {
    let mut map = HashMap::with_capacity(IconName::ALL.len() + LEGACY_ICON_NAMES.len());
    for icon in IconName::ALL {
        // `IconName` 由构建脚本生成并派生 `Debug`，变体名就是 PascalCase 原名。
        map.entry(kebab_case(&format!("{icon:?}"))).or_insert(*icon);
    }
    for (name, icon) in LEGACY_ICON_NAMES {
        map.insert((*name).to_string(), *icon);
    }
    map
});

/// `PascalCase` 变体名 → Lucide 的 kebab-case 名字（`Trash2` → `trash-2`）。
fn kebab_case(variant: &str) -> String {
    let chars: Vec<char> = variant.chars().collect();
    let mut out = String::with_capacity(variant.len() + 8);
    for (index, ch) in chars.iter().enumerate() {
        let prev = index.checked_sub(1).map(|prev| chars[prev]);
        let next = chars.get(index + 1).copied();
        if ch.is_ascii_uppercase() {
            let boundary = match prev {
                Some(prev) if prev.is_ascii_lowercase() || prev.is_ascii_digit() => true,
                // `AAarrow` 这类连续大写只在「最后一个大写 + 后面小写」处断开。
                Some(prev) if prev.is_ascii_uppercase() => {
                    next.is_some_and(|next| next.is_ascii_lowercase())
                }
                _ => false,
            };
            if boundary {
                out.push('-');
            }
            out.push(ch.to_ascii_lowercase());
        } else if ch.is_ascii_digit() {
            if prev.is_some_and(|prev| !prev.is_ascii_digit()) {
                out.push('-');
            }
            out.push(*ch);
        } else {
            out.push(*ch);
        }
    }
    out
}

/// 未命中图标的告警去重：同一批错误名字只提醒一次，且总量封顶，避免刷屏。
fn warn_unknown_icon(name: &str) {
    static WARNED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);
    const MAX_WARNED: usize = 64;
    let Ok(mut warned) = WARNED.lock() else {
        return;
    };
    if warned.len() >= MAX_WARNED {
        return;
    }
    if warned.insert(name.to_string()) {
        tracing::warn!(
            icon = %name,
            "插件声明的图标名未命中内置 Lucide 目录，回退为拼图图标"
        );
    }
}

/// 把插件清单里的语义图标名映射到 `gpui-kit` 图标。
///
/// 未知名字一律回退到 `Puzzle`：插件写错图标名只会少一点辨识度，不会白屏。
pub fn icon_for_name(name: &str) -> IconName {
    if let Some(icon) = ICON_BY_NAME.get(name) {
        return *icon;
    }
    warn_unknown_icon(name);
    IconName::Puzzle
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
    /// 带行号 / 高亮 / 行选择的代码视图（PL-19）。
    CodeView,
    /// unified diff 视图（PL-19）。
    DiffView,
    /// 终端（`alacritty_terminal` VT 解析，PL-19）。
    Terminal,
}

impl WidgetKind {
    /// 协议里的 `kind` 字符串。
    pub fn id(self) -> &'static str {
        match self {
            Self::MarkdownPreview => "markdown-preview",
            Self::CodeBlock => "code-block",
            Self::CodeView => "code-view",
            Self::DiffView => "diff-view",
            Self::Terminal => "terminal",
        }
    }

    /// 展示名。
    pub fn title(self) -> &'static str {
        match self {
            Self::MarkdownPreview => "Markdown 预览",
            Self::CodeBlock => "代码块",
            Self::CodeView => "代码视图",
            Self::DiffView => "差异视图",
            Self::Terminal => "终端",
        }
    }

    /// 从协议字符串解析。
    pub fn from_id(id: &str) -> Option<Self> {
        [
            Self::MarkdownPreview,
            Self::CodeBlock,
            Self::CodeView,
            Self::DiffView,
            Self::Terminal,
        ]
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
    /// 内置槽：Markdown / 代码块 / 代码视图 / 差异视图 / 终端。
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
            WidgetEntry {
                kind: WidgetKind::CodeView,
                title: WidgetKind::CodeView.title(),
                description: "带行号、轻量高亮与行选择的只读代码视图（选中可加入对话）",
                required_props: &["code"],
                optional_props: &["language", "path", "start_line", "selected"],
            },
            WidgetEntry {
                kind: WidgetKind::DiffView,
                title: WidgetKind::DiffView.title(),
                description: "unified / 左右对照的差异视图，冲突块可逐块裁决",
                required_props: &["diff"],
                optional_props: &["path", "mode"],
            },
            WidgetEntry {
                kind: WidgetKind::Terminal,
                title: WidgetKind::Terminal.title(),
                description: "终端网格（VT 解析旁路进程推流），支持键盘输入与回滚",
                required_props: &["pane_id"],
                optional_props: &["title", "cols", "rows"],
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
    ///
    /// 界面只按 `kind` 查单个组件，整体枚举目前由单测用来钉住内置槽位清单。
    #[cfg_attr(not(test), allow(dead_code))]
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
    /// 代码视图参数。
    CodeView(crate::plugins::widgets::code_view::CodeViewProps),
    /// 差异视图参数。
    DiffView(crate::plugins::widgets::diff_view::DiffViewProps),
    /// 终端参数。
    Terminal(crate::plugins::widgets::terminal::TerminalProps),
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
    /// 字段体积超限。
    #[error("组件 `{kind}` 的字段 `{prop}` 超过 {limit} 字节上限")]
    PropTooLarge {
        /// 组件类型。
        kind: String,
        /// 字段名。
        prop: &'static str,
        /// 上限（字节）。
        limit: usize,
    },
    /// 宿主认识这个组件类型，但注册表里没有（插件停用 / 宿主版本过低）。
    #[error("宿主未启用原生组件 `{kind}`：插件可能已停用，或宿主版本过低")]
    Unregistered {
        /// 组件类型。
        kind: String,
    },
}

/// 按注册表解析并校验 Widget 参数。
pub fn parse_widget_props(
    registry: &WidgetRegistry,
    kind: &str,
    props: &serde_json::Value,
) -> Result<WidgetProps, WidgetError> {
    WidgetKind::from_id(kind).ok_or_else(|| WidgetError::UnknownKind(kind.to_string()))?;
    // 类型认识但注册表里没有：插件停用 / 宿主版本过低，给中文占位。
    let entry = registry
        .get(kind)
        .ok_or_else(|| WidgetError::Unregistered {
            kind: kind.to_string(),
        })?;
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
        WidgetKind::CodeView => {
            crate::plugins::widgets::code_view::parse_props(kind, map).map(WidgetProps::CodeView)
        }
        WidgetKind::DiffView => {
            crate::plugins::widgets::diff_view::parse_props(kind, map).map(WidgetProps::DiffView)
        }
        WidgetKind::Terminal => {
            crate::plugins::widgets::terminal::parse_props(kind, map).map(WidgetProps::Terminal)
        }
    }
}

// ---------------------------------------------------------------------------
// Markdown 解析（纯函数，可单测）
// ---------------------------------------------------------------------------

/// GFM 表格一列的对齐方式（由分隔行的 `:---` / `:---:` / `---:` 决定）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Align {
    /// 左对齐（默认）。
    Left,
    /// 居中。
    Center,
    /// 右对齐。
    Right,
}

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
    /// 引用块：连续多行 `>` 合并成一个块，渲染为一整条连续竖线。
    Quote(Vec<String>),
    /// `<summary>` 降级出来的次级小标题。
    Summary(String),
    /// 代码围栏。
    CodeFence {
        /// 语言。
        language: Option<String>,
        /// 代码文本。
        code: String,
    },
    /// GFM 表格：表头、各列对齐与数据行（行内单元格数量恒等于表头列数）。
    Table {
        /// 表头单元格。
        header: Vec<String>,
        /// 每一列的对齐方式。
        align: Vec<Align>,
        /// 数据行。
        rows: Vec<Vec<String>>,
    },
    /// 分隔线。
    Rule,
}

/// 行内片段。
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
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

/// 源文本行及其在原文中的字节范围（与 `str::lines()` 的换行语义一致）。
#[derive(Clone, Copy, Debug)]
struct SourceLine<'a> {
    /// 不含行终止符的行文本。
    text: &'a str,
    /// 行首在原文中的字节偏移。
    start: usize,
    /// 下一行行首（含行终止符）的字节偏移。
    next: usize,
}

impl SourceLine<'_> {
    fn range(&self) -> Range<usize> {
        self.start..(self.start + self.text.len())
    }

    /// 行终止符里 `\n` 的字节偏移（没有换行时落在行尾）。
    fn break_offset(&self) -> usize {
        let end = self.start + self.text.len();
        if self.next > end {
            self.next - 1
        } else {
            end
        }
    }
}

fn source_lines(source: &str) -> Vec<SourceLine<'_>> {
    let mut lines = Vec::new();
    let bytes = source.as_bytes();
    let mut cursor = 0usize;
    for line in source.lines() {
        let start = cursor;
        let end = start + line.len();
        let next = if bytes.get(end) == Some(&b'\r') && bytes.get(end + 1) == Some(&b'\n') {
            end + 2
        } else if bytes.get(end) == Some(&b'\n') {
            end + 1
        } else {
            end
        };
        lines.push(SourceLine {
            text: line,
            start,
            next,
        });
        cursor = next;
    }
    lines
}

fn trim_end_range(source: &str, range: Range<usize>) -> Range<usize> {
    let len = source[range.clone()].trim_end().len();
    range.start..(range.start + len)
}

fn trim_start_range(source: &str, range: Range<usize>) -> Range<usize> {
    let slice = &source[range.clone()];
    let start = range.start + (slice.len() - slice.trim_start().len());
    start..range.end
}

fn trim_range(source: &str, range: Range<usize>) -> Range<usize> {
    let slice = &source[range.clone()];
    let trimmed = slice.trim();
    let start = range.start + (slice.len() - slice.trim_start().len());
    start..(start + trimmed.len())
}

fn strip_prefix_range(source: &str, range: Range<usize>, prefix: &str) -> Option<Range<usize>> {
    let slice = &source[range.clone()];
    let rest = slice.strip_prefix(prefix)?;
    Some((range.start + (slice.len() - rest.len()))..range.end)
}

/// 一段渲染文本及其每个字节对应的源 Markdown 字节偏移。
///
/// Markdown 渲染会剥掉标题井号、强调标记、引用前缀等不可见语法；这个映射让
/// 查找命中（按源文本字节偏移给出）能够落到渲染后的可见文本片段上。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct MappedText {
    text: String,
    offsets: Vec<usize>,
}

impl MappedText {
    fn new() -> Self {
        Self::default()
    }

    fn from_slice(source: &str, range: Range<usize>) -> Self {
        let mut mapped = Self::new();
        mapped.push_slice(source, range);
        mapped
    }

    fn push_slice(&mut self, source: &str, range: Range<usize>) {
        let start = range.start.min(source.len());
        let end = range.end.min(source.len()).max(start);
        let mut start = start;
        while start < source.len() && !source.is_char_boundary(start) {
            start += 1;
        }
        let mut end = end.max(start);
        while end < source.len() && !source.is_char_boundary(end) {
            end += 1;
        }
        self.text.push_str(&source[start..end]);
        self.offsets.extend(start..end);
    }

    fn push_char(&mut self, ch: char, source_offset: usize) {
        self.text.push(ch);
        self.offsets
            .extend(std::iter::repeat_n(source_offset, ch.len_utf8()));
    }

    fn push_mapped(&mut self, other: &MappedText) {
        self.text.push_str(&other.text);
        self.offsets.extend_from_slice(&other.offsets);
    }

    fn slice(&self, range: Range<usize>) -> MappedText {
        let start = range.start.min(self.text.len());
        let end = range.end.min(self.text.len()).max(start);
        let mut start = start;
        while start < self.text.len() && !self.text.is_char_boundary(start) {
            start += 1;
        }
        let mut end = end.max(start);
        while end < self.text.len() && !self.text.is_char_boundary(end) {
            end += 1;
        }
        MappedText {
            text: self.text[start..end].to_string(),
            offsets: self.offsets[start..end].to_vec(),
        }
    }

    fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    fn as_str(&self) -> &str {
        &self.text
    }

    fn trimmed(&self) -> MappedText {
        let trimmed = self.text.trim();
        if trimmed.len() == self.text.len() {
            return self.clone();
        }
        let start = self.text.len() - self.text.trim_start().len();
        self.slice(start..(start + trimmed.len()))
    }

    fn strip_prefix(&self, prefix: &str) -> Option<MappedText> {
        let rest = self.text.strip_prefix(prefix)?;
        let start = self.text.len() - rest.len();
        Some(self.slice(start..self.text.len()))
    }
}

/// 带源偏移映射的 Markdown 块。
#[derive(Clone, Debug, PartialEq, Eq)]
enum MappedBlock {
    Heading {
        level: u8,
        text: MappedText,
    },
    Paragraph(MappedText),
    Bullet(MappedText),
    Ordered {
        number: u64,
        text: MappedText,
    },
    Quote(Vec<MappedText>),
    Summary(MappedText),
    CodeFence {
        language: Option<String>,
        code: MappedText,
    },
    Table {
        header: Vec<MappedText>,
        align: Vec<Align>,
        rows: Vec<Vec<MappedText>>,
    },
    Rule,
}

impl MappedBlock {
    #[cfg_attr(not(test), allow(dead_code))]
    fn into_block(self) -> MarkdownBlock {
        match self {
            Self::Heading { level, text } => MarkdownBlock::Heading {
                level,
                text: text.text,
            },
            Self::Paragraph(text) => MarkdownBlock::Paragraph(text.text),
            Self::Bullet(text) => MarkdownBlock::Bullet(text.text),
            Self::Ordered { number, text } => MarkdownBlock::Ordered {
                number,
                text: text.text,
            },
            Self::Quote(lines) => {
                MarkdownBlock::Quote(lines.into_iter().map(|line| line.text).collect())
            }
            Self::Summary(text) => MarkdownBlock::Summary(text.text),
            Self::CodeFence { language, code } => MarkdownBlock::CodeFence {
                language,
                code: code.text,
            },
            Self::Table {
                header,
                align,
                rows,
            } => MarkdownBlock::Table {
                header: header.into_iter().map(|cell| cell.text).collect(),
                align,
                rows: rows
                    .into_iter()
                    .map(|row| row.into_iter().map(|cell| cell.text).collect())
                    .collect(),
            },
            Self::Rule => MarkdownBlock::Rule,
        }
    }
}

/// 带源偏移映射的行内片段。
#[derive(Clone, Debug, PartialEq, Eq)]
struct MappedInlineSpan {
    text: MappedText,
    code: bool,
    bold: bool,
    italic: bool,
}

/// 把 Markdown 源文本解析成块序列。
///
/// 只支持插件界面真正需要的子集（标题、段落、列表、引用、围栏代码、表格、
/// 分隔线），不做 HTML 与链接跳转：插件无法通过 Markdown 注入任意样式或导航。
#[cfg_attr(not(test), allow(dead_code))]
pub fn parse_markdown(source: &str) -> Vec<MarkdownBlock> {
    parse_markdown_mapped(source)
        .into_iter()
        .map(MappedBlock::into_block)
        .collect()
}

fn parse_markdown_mapped(source: &str) -> Vec<MappedBlock> {
    let lines = source_lines(source);
    let mut blocks = Vec::new();
    let mut paragraph: Vec<(MappedText, usize)> = Vec::new();
    // 连续的 `>` 行先攒在这里，遇到别的块再一次性收成一个引用块。
    let mut quote: Vec<MappedText> = Vec::new();
    let mut in_fence = false;
    let mut fence_language: Option<String> = None;
    let mut fence_lines: Vec<(MappedText, usize)> = Vec::new();

    let mut line_index = 0usize;
    while line_index < lines.len() {
        let line = lines[line_index];
        line_index += 1;
        let line_range = line.range();
        let trimmed_range = trim_end_range(source, line_range.clone());
        let trimmed = &source[trimmed_range.clone()];

        if in_fence {
            if trimmed.trim_start().starts_with("```") {
                blocks.push(MappedBlock::CodeFence {
                    language: fence_language.take(),
                    code: join_mapped_lines(&fence_lines, '\n'),
                });
                fence_lines.clear();
                in_fence = false;
            } else {
                fence_lines.push((
                    MappedText::from_slice(source, line_range),
                    line.break_offset(),
                ));
            }
            if blocks.len() >= MAX_MARKDOWN_BLOCKS {
                break;
            }
            continue;
        }

        if trimmed.trim_start().starts_with("```") {
            flush_paragraph(&mut paragraph, &mut blocks);
            flush_quote(&mut quote, &mut blocks);
            in_fence = true;
            let language = trimmed.trim_start().trim_start_matches("```").trim();
            fence_language = (!language.is_empty()).then(|| language.to_string());
            continue;
        }

        if trimmed.trim().is_empty() {
            flush_paragraph(&mut paragraph, &mut blocks);
            flush_quote(&mut quote, &mut blocks);
            continue;
        }

        // GFM 表格：本行以 `|` 开头、下一行是合法分隔行时成表。必须在标题 /
        // 分隔线 / 段落之前判断；只有「下一行确实是分隔行」才起表格，普通段落
        // 里以 `|` 开头的行照旧按段落处理。
        if trimmed.trim_start().starts_with('|') {
            if let Some((table, next_index)) =
                take_markdown_table_mapped(source, &lines, line_index - 1)
            {
                flush_paragraph(&mut paragraph, &mut blocks);
                flush_quote(&mut quote, &mut blocks);
                blocks.push(table);
                line_index = next_index;
                if blocks.len() >= MAX_MARKDOWN_BLOCKS {
                    break;
                }
                continue;
            }
        }

        if let Some(level) = heading_level(trimmed) {
            flush_paragraph(&mut paragraph, &mut blocks);
            flush_quote(&mut quote, &mut blocks);
            blocks.push(MappedBlock::Heading {
                level,
                text: MappedText::from_slice(
                    source,
                    heading_text_range(source, trimmed_range.clone()),
                ),
            });
            continue;
        }

        if trimmed.trim() == "---" || trimmed.trim() == "***" {
            flush_paragraph(&mut paragraph, &mut blocks);
            flush_quote(&mut quote, &mut blocks);
            blocks.push(MappedBlock::Rule);
            continue;
        }

        let stripped_range = trim_start_range(source, trimmed_range.clone());

        // 引用行先剥掉 `>` 标记，再按正文规则做 HTML 降级；连续的引用行
        // 累积到同一个块里，渲染时才会是一条连续竖线而不是断线。
        if let Some(rest_range) = strip_prefix_range(source, stripped_range.clone(), ">") {
            flush_paragraph(&mut paragraph, &mut blocks);
            let rest_range = trim_start_range(source, rest_range);
            if let Some(summary) = summary_text_mapped(source, rest_range.clone()) {
                flush_quote(&mut quote, &mut blocks);
                blocks.push(MappedBlock::Summary(summary));
            } else {
                match strip_embedded_html_mapped(source, rest_range.clone()) {
                    Some(cleaned) if cleaned.is_empty() => {} // 纯 `<details>` 之类的容器标签行
                    Some(cleaned) => quote.push(cleaned),
                    None => quote.push(MappedText::from_slice(source, rest_range)),
                }
            }
            continue;
        }

        if let Some(summary) = summary_text_mapped(source, stripped_range.clone()) {
            flush_paragraph(&mut paragraph, &mut blocks);
            flush_quote(&mut quote, &mut blocks);
            blocks.push(MappedBlock::Summary(summary));
            continue;
        }

        // `<details>` / `<summary>` 等 Markdown 里嵌 HTML 的写法：保留内部文字、
        // 丢掉裸标签，避免把尖括号原文拍在正文上。
        let stripped_mapped = match strip_embedded_html_mapped(source, stripped_range.clone()) {
            Some(cleaned) if cleaned.is_empty() => {
                flush_paragraph(&mut paragraph, &mut blocks);
                flush_quote(&mut quote, &mut blocks);
                continue;
            }
            Some(cleaned) => cleaned,
            None => MappedText::from_slice(source, stripped_range),
        };

        if let Some(rest) = stripped_mapped
            .strip_prefix("- ")
            .or_else(|| stripped_mapped.strip_prefix("* "))
            .or_else(|| stripped_mapped.strip_prefix("+ "))
        {
            flush_paragraph(&mut paragraph, &mut blocks);
            flush_quote(&mut quote, &mut blocks);
            blocks.push(MappedBlock::Bullet(rest.trimmed()));
            continue;
        }

        if let Some((number, rest)) = ordered_item_mapped(&stripped_mapped) {
            flush_paragraph(&mut paragraph, &mut blocks);
            flush_quote(&mut quote, &mut blocks);
            blocks.push(MappedBlock::Ordered { number, text: rest });
            continue;
        }

        flush_quote(&mut quote, &mut blocks);
        paragraph.push((stripped_mapped, line.break_offset()));
        if blocks.len() >= MAX_MARKDOWN_BLOCKS {
            break;
        }
    }

    if in_fence {
        blocks.push(MappedBlock::CodeFence {
            language: fence_language,
            code: join_mapped_lines(&fence_lines, '\n'),
        });
    }
    flush_paragraph(&mut paragraph, &mut blocks);
    flush_quote(&mut quote, &mut blocks);
    blocks.truncate(MAX_MARKDOWN_BLOCKS);
    blocks
}

fn join_mapped_lines(lines: &[(MappedText, usize)], separator: char) -> MappedText {
    let mut out = MappedText::new();
    for (index, (line, _)) in lines.iter().enumerate() {
        if index > 0 {
            out.push_char(separator, lines[index - 1].1);
        }
        out.push_mapped(line);
    }
    out
}

fn flush_quote(quote: &mut Vec<MappedText>, blocks: &mut Vec<MappedBlock>) {
    if quote.is_empty() {
        return;
    }
    blocks.push(MappedBlock::Quote(std::mem::take(quote)));
}

/// 尝试从 `header_index` 起吃掉一整张 GFM 表格（返回表格块与下一行下标）。
///
/// 返回 `None` 表示「下一行不是合法分隔行」，调用方继续按段落等普通块处理；
/// 返回 `Some` 时分隔行与全部数据行都已被消费。单元格数量不足的补齐空串、
/// 多余的丢弃，渲染时列数恒定。
fn take_markdown_table_mapped(
    source: &str,
    lines: &[SourceLine<'_>],
    header_index: usize,
) -> Option<(MappedBlock, usize)> {
    let header_line = lines.get(header_index)?;
    let header = split_table_row_mapped(source, header_line.range());
    let separator_line = lines.get(header_index + 1)?;
    let separator = split_table_row(separator_line.text.trim_end());
    if separator.len() != header.len() || !separator.iter().all(|cell| is_table_separator(cell)) {
        return None;
    }
    let align = separator.iter().map(|cell| table_align(cell)).collect();
    let mut rows = Vec::new();
    let mut next_index = header_index + 2;
    while let Some(next) = lines.get(next_index) {
        let next_trimmed = next.text.trim_end();
        if !next_trimmed.trim_start().starts_with('|') {
            break;
        }
        let mut cells = split_table_row_mapped(source, next.range());
        cells.truncate(header.len());
        cells.resize_with(header.len(), MappedText::new);
        rows.push(cells);
        next_index += 1;
    }
    Some((
        MappedBlock::Table {
            header,
            align,
            rows,
        },
        next_index,
    ))
}

/// 把 `| a | b |` 切成单元格：去首尾竖线，两侧空白裁掉。
fn split_table_row(line: &str) -> Vec<String> {
    let trimmed = line.trim();
    let inner = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    inner
        .split('|')
        .map(|cell| cell.trim().to_string())
        .collect()
}

/// 与 [`split_table_row`] 相同的切片规则，同时保留每个单元格的源偏移映射。
fn split_table_row_mapped(source: &str, range: Range<usize>) -> Vec<MappedText> {
    let trimmed = trim_range(source, range);
    let inner = strip_prefix_range(source, trimmed.clone(), "|").unwrap_or(trimmed);
    let inner = if inner.end > inner.start && source[inner.clone()].ends_with('|') {
        inner.start..(inner.end - 1)
    } else {
        inner
    };
    let inner_slice = &source[inner.clone()];
    let mut cells = Vec::new();
    let mut start = 0usize;
    loop {
        let rest = &inner_slice[start..];
        match rest.find('|') {
            Some(offset) => {
                cells.push(MappedText::from_slice(
                    source,
                    trim_range(
                        source,
                        (inner.start + start)..(inner.start + start + offset),
                    ),
                ));
                start += offset + 1;
            }
            None => {
                cells.push(MappedText::from_slice(
                    source,
                    trim_range(source, (inner.start + start)..inner.end),
                ));
                break;
            }
        }
    }
    cells
}

/// 分隔行单元格：只含 `-`、`:` 与空格，且至少有一个 `-`。
fn is_table_separator(cell: &str) -> bool {
    cell.chars()
        .all(|character| matches!(character, '-' | ':' | ' '))
        && cell.contains('-')
}

/// 由分隔行单元格的冒号位置判定对齐方式。
fn table_align(cell: &str) -> Align {
    let cell = cell.trim();
    match (cell.starts_with(':'), cell.ends_with(':')) {
        (true, true) => Align::Center,
        (false, true) => Align::Right,
        _ => Align::Left,
    }
}

/// Markdown 里可以安全降级的嵌入 HTML 标签名。
const EMBEDDED_HTML_TAGS: [&str; 6] = ["details", "summary", "div", "p", "br", "blockquote"];

/// 一个标签名（忽略 `/` 与属性）是否属于可降级的嵌入 HTML。
fn embedded_html_tag(tag: &str) -> Option<&str> {
    let tag = tag.trim();
    let tag = tag.strip_prefix('/').unwrap_or(tag).trim_start();
    let name = tag
        .split(|character: char| character.is_whitespace() || character == '/')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    EMBEDDED_HTML_TAGS
        .iter()
        .find(|candidate| **candidate == name)
        .copied()
}

fn heading_text_range(source: &str, trimmed_range: Range<usize>) -> Range<usize> {
    let slice = &source[trimmed_range.clone()];
    let after_hashes = slice.trim_start_matches('#');
    let hash_len = slice.len() - after_hashes.len();
    let trimmed = after_hashes.trim();
    let lead = after_hashes.len() - after_hashes.trim_start().len();
    let start = trimmed_range.start + hash_len + lead;
    start..(start + trimmed.len())
}

/// `<summary>标题</summary>` → `标题`（作为柔和的次级小标题）。
fn summary_text_mapped(source: &str, range: Range<usize>) -> Option<MappedText> {
    let slice = &source[range.clone()];
    let leading = slice.len() - slice.trim_start().len();
    let trimmed = slice.trim();
    let mut offset = range.start + leading;
    let rest = trimmed;

    let rest = rest.strip_prefix('<')?;
    offset += 1;
    let rest = match rest.strip_prefix('/') {
        Some(stripped) => {
            offset += 1;
            stripped
        }
        None => rest,
    };
    let rest = rest.strip_prefix("summary")?;
    offset += "summary".len();
    let trimmed_start = rest.trim_start();
    offset += rest.len() - trimmed_start.len();
    let rest = trimmed_start.strip_prefix('>')?;
    offset += 1;
    let before_closing = rest.split("</summary>").next().unwrap_or(rest);
    let text_lead = before_closing.len() - before_closing.trim_start().len();
    let text = before_closing.trim();
    if text.is_empty() {
        return None;
    }
    let text_start = offset + text_lead;
    let after_open = text.trim_start_matches('<');
    let open_trailing = text.len() - after_open.len();
    let without_closing = after_open.trim_end_matches('<');
    let trimmed_text = without_closing.trim();
    let trim_lead = without_closing.len() - without_closing.trim_start().len();
    let start = text_start + open_trailing + trim_lead;
    Some(MappedText::from_slice(
        source,
        start..(start + trimmed_text.len()),
    ))
}

/// 剥掉可降级的嵌入 HTML 标签，保留内部文字。
///
/// 返回 `None` 表示这一行根本没有嵌入标签（调用方原样使用）；返回 `Some` 且
/// 内容为空表示整行只有一个容器标签（如 `<details>`），渲染时直接跳过。
fn strip_embedded_html_mapped(source: &str, range: Range<usize>) -> Option<MappedText> {
    let slice = &source[range.clone()];
    if !slice.contains('<') {
        return None;
    }
    let mut output = MappedText::new();
    let mut rest = slice;
    let mut rest_offset = range.start;
    let mut stripped = false;
    while let Some(start) = rest.find('<') {
        let Some(offset) = rest[start..].find('>') else {
            break;
        };
        let tag = &rest[start + 1..start + offset];
        if embedded_html_tag(tag).is_some() {
            output.push_slice(source, rest_offset..(rest_offset + start));
            stripped = true;
        } else {
            // 不认识的标签原样保留（可能本来就是文档正文要展示的代码片段）。
            output.push_slice(source, rest_offset..(rest_offset + start + offset + 1));
        }
        rest = &rest[start + offset + 1..];
        rest_offset += start + offset + 1;
    }
    output.push_slice(source, rest_offset..(rest_offset + rest.len()));
    stripped.then(|| output.trimmed())
}

fn flush_paragraph(paragraph: &mut Vec<(MappedText, usize)>, blocks: &mut Vec<MappedBlock>) {
    if paragraph.is_empty() {
        return;
    }
    let text = join_mapped_lines(paragraph, ' ');
    paragraph.clear();
    if !text.as_str().trim().is_empty() {
        blocks.push(MappedBlock::Paragraph(text));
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

fn ordered_item_mapped(text: &MappedText) -> Option<(u64, MappedText)> {
    let line = text.as_str();
    let digits: String = line.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() || digits.len() > 6 {
        return None;
    }
    let rest = line[digits.len()..].strip_prefix(". ")?;
    let number = digits.parse::<u64>().ok()?;
    let text_start = digits.len() + 2;
    let rest = text.slice(text_start..(text_start + rest.len())).trimmed();
    Some((number, rest))
}

/// 带源偏移映射的行内解析：与 [`parse_inline`] 同一套 `**加粗**` / `*斜体*` /
/// `` `代码` `` 规则，只是每个可见字符都保留它在源文本里的字节偏移。
// 这里必须在迭代中 `peek()` 判断 `**` 是否闭合，`for ... in chars.by_ref()`
// 会同时持有可变借用，因此保留 `while let`。
#[allow(clippy::while_let_on_iterator)]
fn parse_inline_mapped(text: &MappedText) -> Vec<MappedInlineSpan> {
    let mut spans = Vec::new();
    let mut buffer = MappedText::new();
    let mut chars = text.text.char_indices().peekable();

    while let Some((index, ch)) = chars.next() {
        let source_offset = text.offsets.get(index).copied().unwrap_or(0);
        match ch {
            '`' => {
                push_plain_mapped(&mut spans, &mut buffer);
                let mut code = MappedText::new();
                let mut closed = false;
                for (next_index, next) in chars.by_ref() {
                    if next == '`' {
                        closed = true;
                        break;
                    }
                    let offset = text.offsets.get(next_index).copied().unwrap_or(0);
                    code.push_char(next, offset);
                }
                if closed {
                    spans.push(MappedInlineSpan {
                        text: code,
                        code: true,
                        bold: false,
                        italic: false,
                    });
                } else {
                    buffer.push_char('`', source_offset);
                    buffer.push_mapped(&code);
                }
            }
            '*' => {
                if chars.peek().is_some_and(|(_, next)| *next == '*') {
                    let second_index = chars.next().map_or(index, |(at, _)| at);
                    let second_source = text.offsets.get(second_index).copied().unwrap_or(0);
                    push_plain_mapped(&mut spans, &mut buffer);
                    let mut bold = MappedText::new();
                    let mut closed = false;
                    while let Some((next_index, next)) = chars.next() {
                        if next == '*' && chars.peek().is_some_and(|(_, after)| *after == '*') {
                            chars.next();
                            closed = true;
                            break;
                        }
                        let offset = text.offsets.get(next_index).copied().unwrap_or(0);
                        bold.push_char(next, offset);
                    }
                    if closed {
                        spans.push(MappedInlineSpan {
                            text: bold,
                            code: false,
                            bold: true,
                            italic: false,
                        });
                    } else {
                        buffer.push_char('*', source_offset);
                        buffer.push_char('*', second_source);
                        buffer.push_mapped(&bold);
                    }
                } else {
                    push_plain_mapped(&mut spans, &mut buffer);
                    let mut italic = MappedText::new();
                    let mut closed = false;
                    while let Some((next_index, next)) = chars.next() {
                        if next == '*' {
                            closed = true;
                            break;
                        }
                        let offset = text.offsets.get(next_index).copied().unwrap_or(0);
                        italic.push_char(next, offset);
                    }
                    if closed {
                        spans.push(MappedInlineSpan {
                            text: italic,
                            code: false,
                            bold: false,
                            italic: true,
                        });
                    } else {
                        buffer.push_char('*', source_offset);
                        buffer.push_mapped(&italic);
                    }
                }
            }
            other => buffer.push_char(other, source_offset),
        }
    }
    push_plain_mapped(&mut spans, &mut buffer);
    spans
}

fn push_plain_mapped(spans: &mut Vec<MappedInlineSpan>, buffer: &mut MappedText) {
    if buffer.is_empty() {
        return;
    }
    spans.push(MappedInlineSpan {
        text: std::mem::take(buffer),
        code: false,
        bold: false,
        italic: false,
    });
}

/// 把一行 Markdown 文本切分成带样式的行内片段。
///
/// 支持 `**加粗**`、`*斜体*`、`` `代码` `` 三种标记；未闭合的标记按普通文本处理。
#[cfg_attr(not(test), allow(dead_code))]
pub fn parse_inline(text: &str) -> Vec<InlineSpan> {
    let mapped = MappedText::from_slice(text, 0..text.len());
    parse_inline_mapped(&mapped)
        .into_iter()
        .map(|span| InlineSpan {
            text: span.text.text,
            code: span.code,
            bold: span.bold,
            italic: span.italic,
        })
        .collect()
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
    /// 是否为可编辑代码视图（事件类型与去抖策略不同）。
    pub code_editor: bool,
}

/// 滑块的初始参数（插件提交的权威值 + 刻度）。
#[derive(Clone, Copy, Debug)]
pub struct SliderSeed {
    /// 当前值（插件的权威值）。
    pub value: f32,
    /// 最小值。
    pub min: f32,
    /// 最大值。
    pub max: f32,
    /// 步长。
    pub step: f32,
}

/// 下拉框的一个选项。
///
/// 协议层的 [`ViewSelectOption`] 是纯数据；gpui-kit 的 `Select` 需要一个
/// 实现了 [`SearchableListItem`] 的类型，这里做一层轻量适配（值即协议 `value`）。
#[derive(Clone, Debug, PartialEq)]
pub struct PluginSelectItem {
    /// 选项值。
    pub value: String,
    /// 展示文案。
    pub label: String,
}

impl PluginSelectItem {
    /// 由协议选项批量构造。
    pub fn from_options(options: &[ViewSelectOption]) -> Vec<Self> {
        options
            .iter()
            .map(|option| Self {
                value: option.value.clone(),
                label: option.label.clone(),
            })
            .collect()
    }
}

impl SearchableListItem for PluginSelectItem {
    type Value = String;

    fn title(&self) -> SharedString {
        SharedString::from(self.label.clone())
    }

    fn value(&self) -> &String {
        &self.value
    }
}

/// `Presence` 节点在当前帧的采样结果。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PresenceFrame {
    /// 是否仍需要挂载（渐出未播完前保持 `true`）。
    pub mounted: bool,
    /// 显隐进度（`0.0` 收起，`1.0` 展开）。
    pub progress: f32,
    /// 是否还需要下一帧（播完即为 `false`，空闲零调度）。
    pub running: bool,
}

/// 一个显隐节点的宿主状态。
#[derive(Debug)]
struct PresenceEntry {
    transition: PresenceTransition,
    /// 本帧是否在视图树里出现过（未出现的条目在帧末回收）。
    seen: bool,
}

/// 一个声明式过渡位置的宿主状态。
#[derive(Debug)]
struct TransitionEntry {
    key: String,
    generation: u64,
    seen: bool,
}

/// 宿主托管的插件视图动效状态。
///
/// 插件是**无状态**的：它只提交「`visible` 是什么」「`key` 是什么」，真正的
/// 双向显隐、渐出后卸载与入场代次由宿主记住。缓存按 `(plugin_id, node_id)`
/// 与渲染路径分别索引，视图树里消失的条目在 [`Self::end_view_frame`] 回收，
/// 插件停用 / 卸载时随视图实体一起销毁，不会留下游魂动画。
#[derive(Default)]
pub struct PluginViewState {
    presences: HashMap<String, PresenceEntry>,
    transitions: HashMap<String, TransitionEntry>,
    /// 分栏比例缓存（键 = `plugin_id:split:node_id`）。
    splits: HashMap<String, SplitRatioEntry>,
    /// 当前正在拖拽的分隔条（同一时刻只可能有一个）。
    split_drag: Rc<RefCell<Option<SplitDrag>>>,
    /// `VirtualList` 的滚动句柄（键 = `plugin_id:virtual:node_id`）。
    virtual_scrolls: VirtualScrollCache,
    /// 过渡代次全局自增：只在某个位置的 `key` 真正变化时递增。
    generation: u64,
    /// 三个新原生槽（`code-view` / `diff-view` / `terminal`）的跨帧状态。
    ///
    /// 用 `Rc<RefCell<_>>` 是因为渲染出来的鼠标 / 键盘闭包是 `'static` 的，
    /// 必须和渲染函数共享同一份运行时；帧开始 / 结束时由本结构统一驱动。
    widgets: crate::plugins::widgets::WidgetRuntimeHandle,
}

impl std::fmt::Debug for PluginViewState {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PluginViewState")
            .field("presences", &self.presences.len())
            .field("transitions", &self.transitions.len())
            .field("splits", &self.splits.len())
            .field("virtual_scrolls", &self.virtual_scrolls.len())
            .field("generation", &self.generation)
            .field("widgets", &self.widgets.borrow())
            .finish_non_exhaustive()
    }
}

impl PluginViewState {
    /// 空状态。
    pub fn new() -> Self {
        Self::default()
    }

    /// 清空全部缓存（插件停用 / 卸载 / 重载时调用）。
    pub fn clear(&mut self) {
        self.presences.clear();
        self.transitions.clear();
        self.splits.clear();
        self.virtual_scrolls.clear();
        // 终端 `Term`、行选择、待发送输入一并释放：插件停用后不再有消费者。
        self.widgets.borrow_mut().clear();
        if let Some(drag) = self.split_drag.borrow_mut().take() {
            tracing::debug!(key = %drag.key, "插件停用，丢弃进行中的分栏拖拽");
        }
    }

    /// 标记新一帧开始：所有条目先视为「本帧未出现」。
    pub fn begin_frame(&mut self) {
        self.widgets.borrow_mut().begin_frame();
        for entry in self.presences.values_mut() {
            entry.seen = false;
        }
        for entry in self.transitions.values_mut() {
            entry.seen = false;
        }
        for entry in self.splits.values_mut() {
            entry.seen = false;
        }
        self.virtual_scrolls.begin_frame();
    }

    /// 结算一帧：回收本帧未出现的条目（视图树已变化的节点不再占内存）。
    pub fn end_frame(&mut self) {
        self.presences.retain(|_, entry| entry.seen);
        self.transitions.retain(|_, entry| entry.seen);
        self.splits.retain(|_, entry| entry.seen);
        self.virtual_scrolls.end_frame();
        self.widgets.borrow_mut().end_frame();
    }

    /// 三个新原生槽的共享运行时句柄。
    pub fn widgets(&self) -> crate::plugins::widgets::WidgetRuntimeHandle {
        self.widgets.clone()
    }

    /// 是否有终端面板持有焦点（页面据此决定要不要挂光标闪烁任务）。
    pub fn any_terminal_focused(&self, window: &Window) -> bool {
        self.widgets.borrow().any_terminal_focused(window)
    }

    /// 取（或建）一个分栏节点的比例缓存，并同步插件声明值。
    ///
    /// 返回的条目还带着 `Rc` 把手给鼠标事件闭包用；调用方应在克隆把手后
    /// 尽快结束对 `self` 的借用。
    pub fn split_entry(&mut self, key: &str, declared: f32) -> &mut SplitRatioEntry {
        let entry = self
            .splits
            .entry(key.to_string())
            .or_insert_with(|| SplitRatioEntry::new(clamp_split_ratio(declared)));
        entry.seen = true;
        entry.sync_declared(declared);
        entry
    }

    /// 当前拖拽状态的共享把手（鼠标事件闭包与渲染共用）。
    pub fn split_drag_handle(&self) -> Rc<RefCell<Option<SplitDrag>>> {
        Rc::clone(&self.split_drag)
    }

    /// 取（或建）一个 `VirtualList` 的滚动句柄。
    pub fn virtual_scroll(&mut self, key: &str) -> ScrollHandle {
        self.virtual_scrolls.handle(key)
    }

    /// 已缓存的分栏数（单测 / 诊断用）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn split_count(&self) -> usize {
        self.splits.len()
    }

    /// 采样一个 `Presence` 节点。
    ///
    /// 首次出现时按当前可见性静止落位：已经在页面上的内容不会莫名其妙地
    /// 重新播一遍入场；之后的 `visible` 翻转才驱动渐入 / 渐出。
    pub fn presence_frame(
        &mut self,
        node_id: &str,
        visible: bool,
        motion_enabled: bool,
        now: Instant,
    ) -> PresenceFrame {
        let entry = self
            .presences
            .entry(node_id.to_string())
            .or_insert_with(|| PresenceEntry {
                transition: PresenceTransition::new(visible, DURATION_STANDARD),
                seen: true,
            });
        entry.seen = true;
        entry.transition.set_open(visible, now, !motion_enabled);
        PresenceFrame {
            mounted: entry.transition.is_mounted(now),
            progress: entry.transition.progress(now),
            running: entry.transition.is_running(now),
        }
    }

    /// 取某个渲染路径上 `Transition` 的代次；`key` 变化时自增以重播入场。
    pub fn transition_generation(&mut self, path: &str, key: &str) -> u64 {
        if let Some(entry) = self.transitions.get_mut(path) {
            if entry.key != key {
                self.generation = self.generation.wrapping_add(1);
                entry.key = key.to_string();
                entry.generation = self.generation;
            }
            entry.seen = true;
            entry.generation
        } else {
            self.generation = self.generation.wrapping_add(1);
            let generation = self.generation;
            self.transitions.insert(
                path.to_string(),
                TransitionEntry {
                    key: key.to_string(),
                    generation,
                    seen: true,
                },
            );
            generation
        }
    }

    /// 已缓存的显隐节点数（单测 / 诊断用）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn presence_count(&self) -> usize {
        self.presences.len()
    }

    /// 已缓存的过渡位置数（单测 / 诊断用）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn transition_count(&self) -> usize {
        self.transitions.len()
    }
}

/// 输入框实体与视图动效状态缓存。
///
/// 输入框 / 下拉框 / 滑块是 GPUI 的持久实体，不能每次渲染重建；动效状态也
/// 必须跨帧存活。渲染器通过这个 trait 向宿主索取（并在值被插件改写时同步），
/// 插件页面与插件侧栏各自持有一份缓存，互不干扰。
pub trait PluginViewHost {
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

    /// 取得（必要时创建）某个节点 id 对应的下拉框实体。
    fn select_entity(
        &mut self,
        node_id: &str,
        options: &[ViewSelectOption],
        selected: Option<&str>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<SelectState<SearchableVec<PluginSelectItem>>>;

    /// 取得（必要时创建）某个节点 id 对应的滑块实体。
    fn slider_entity(
        &mut self,
        node_id: &str,
        seed: SliderSeed,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<SliderState>;

    /// 取得（必要时创建）某个提及输入节点的实体与共享状态（PL-19）。
    fn mention_entity(
        &mut self,
        node_id: &str,
        seed: MentionSeed<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> MentionEntry;

    /// 给视图缓存键加插件作用域（主卡片与侧栏共用同一份缓存时避免串味）。
    ///
    /// 默认恒等；`PluginPageView` / `PluginSidebarView` 覆写成 `plugin_id:key`。
    fn scope_key(&self, key: &str) -> String {
        key.to_string()
    }

    /// 视图级缓存（分栏比例、虚拟列表滚动句柄、显隐动效）。
    ///
    /// 默认返回 `None`：不缓存这些状态的调用方（测试替身 / 设置页预览）走
    /// 无状态渲染路径，不影响任何控件实体。
    fn view_state_mut(&mut self) -> Option<&mut PluginViewState> {
        None
    }

    /// 把协议里的图片 `src` 解析成可读的本地路径。
    ///
    /// 默认拒绝：没有插件目录 / 授权目录上下文的渲染路径（设置页预览、测试
    /// 替身）不该读到用户磁盘上的任意文件。
    fn resolve_image(&mut self, _src: &str, _cx: &App) -> Result<std::path::PathBuf, String> {
        Err("当前渲染上下文不支持图片".to_string())
    }

    /// 三个新原生槽（`code-view` / `diff-view` / `terminal`）的共享运行时。
    ///
    /// 默认返回 `None`：测试替身 / 设置页预览没有跨帧状态，槽会渲染一条
    /// 中文提示而不是假装可交互。
    fn widget_state(&mut self) -> Option<crate::plugins::widgets::WidgetRuntimeHandle> {
        None
    }

    /// 采样一个显隐节点。
    fn presence_frame(
        &mut self,
        node_id: &str,
        visible: bool,
        motion_enabled: bool,
        now: Instant,
    ) -> PresenceFrame;

    /// 取某个渲染路径上过渡节点的代次。
    fn transition_generation(&mut self, path: &str, key: &str) -> u64;

    /// 渲染一帧开始。
    fn begin_view_frame(&mut self);

    /// 渲染一帧结束。
    fn end_view_frame(&mut self);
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
    /// 本帧最顶层 Modal 的选择结果（单弹窗不变量）。
    modal_layer: ModalLayer,
}

/// 同一 `(plugin, window)` 一帧内只允许一个 Modal 生效。
///
/// 插件可能同时把多个 `open: true` 的 `Modal` 留在树里（例如「确认框」与
/// 「详情弹层」都打开）。全部渲染会叠出多层遮罩：最上面那层吃掉所有点击，
/// 关掉它之后下面那层还在，页面看起来彻底点不动。这里按树内顺序挑最后一个
/// （绘制顺序上最顶层）作为唯一生效的 Modal，其余直接不挂载。
#[derive(Default)]
struct ModalLayer {
    topmost: RefCell<Option<String>>,
    /// 是否已由调用方按**整棵树**固定（见 [`pin_topmost_modal`]）。
    pinned: Cell<bool>,
}

impl ModalLayer {
    /// 固定本帧的 topmost：侧栏与主内容区各自 `render_view` 时，两边必须看到
    /// 同一个整树选择结果，既不能各自选出不同的 Modal，也不能被分片覆盖。
    fn pin(&self, topmost: Option<String>) {
        *self.topmost.borrow_mut() = topmost;
        self.pinned.set(true);
    }

    fn select(&self, root: &ViewNode) {
        if self.pinned.get() {
            return;
        }
        *self.topmost.borrow_mut() = topmost_open_modal(root);
    }

    /// 没有记录到任何 Modal 时保持宽松（直接渲染），只在实际选出最顶层后
    /// 才压制其余同帧 Modal。
    fn is_topmost(&self, id: &str) -> bool {
        self.topmost
            .borrow()
            .as_deref()
            .is_none_or(|topmost| topmost == id)
    }
}

/// 深度优先找出树里最后一个可见、且带 `open: true` 的 Modal id。
///
/// Modal id 由协议层保证全局唯一（[`ViewNode::validate`] 的 id 集合），因此
/// 用 id 而不是渲染路径做身份，不受容器包裹层数影响。
/// 宿主层面（Esc 兜底）也用它判断「当前页有没有打开的弹窗」。
///
/// 两条语义与渲染、`Esc` 严格对齐：
/// - **只下钻可见子树**：关闭的 `Modal`、不可见的 `Presence`、收起的
///   `Accordion` 条目里的弹窗根本不会画出来，不能被选成生效 Modal；
/// - **嵌套 open Modal 停在最外层**：内层弹窗画在父弹窗卡片内部，若把内层
///   选成 topmost，父弹窗被压制后子弹窗也就无处可画（整片空白）。这里停在
///   最外层，遮罩、`Esc` 与用户看到的弹窗始终是同一个。
pub fn topmost_open_modal(view: &ViewNode) -> Option<String> {
    let mut topmost = None;
    collect_topmost_modal(view, &mut topmost);
    topmost
}

/// 按整棵树（含 `Page.sidebar`）选出唯一 topmost Modal 并固定到 `ctx`。
///
/// 侧栏与主内容区是两个实体、两次 `render_view`：不固定的话两边各自从自己的
/// 切片里选，就会各挂一层遮罩；固定后两边的渲染结果与 `Esc` 的关闭目标一致。
pub fn pin_topmost_modal(ctx: &ViewRenderContext<'_>, view: &ViewNode) {
    ctx.modal_layer.pin(topmost_open_modal(view));
}

fn collect_topmost_modal(node: &ViewNode, topmost: &mut Option<String>) {
    match node {
        ViewNode::VStack { children, .. }
        | ViewNode::HStack { children, .. }
        | ViewNode::Grid { children, .. }
        | ViewNode::VirtualList { children, .. } => {
            for child in children {
                collect_topmost_modal(child, topmost);
            }
        }
        ViewNode::Box { child, .. }
        | ViewNode::Scroll { child, .. }
        | ViewNode::Card { child, .. }
        | ViewNode::Transition { child, .. } => collect_topmost_modal(child, topmost),
        // 隐去的 `Presence` 只可能处在渐出残留帧，里面的弹窗不可交互。
        ViewNode::Presence { visible, child, .. } => {
            if *visible {
                collect_topmost_modal(child, topmost);
            }
        }
        ViewNode::Modal { id, open, .. } => {
            if *open {
                // 停在最外层：内层弹窗渲染在父弹窗卡片内部，父弹窗一旦被
                // 压制就无处可画，选内层只会让整页空白。
                *topmost = Some(id.clone());
            }
            // 关闭的弹窗不挂载，子树同样不可见，不再下钻。
        }
        ViewNode::Split { first, second, .. } => {
            collect_topmost_modal(first, topmost);
            collect_topmost_modal(second, topmost);
        }
        ViewNode::Page {
            sidebar, content, ..
        } => {
            if let Some(sidebar) = sidebar {
                collect_topmost_modal(sidebar, topmost);
            }
            collect_topmost_modal(content, topmost);
        }
        ViewNode::Accordion { items, .. } => {
            for item in items.iter().filter(|item| item.expanded) {
                collect_topmost_modal(&item.content, topmost);
            }
        }
        _ => {}
    }
}

/// 把一棵 [`ViewNode`] 树渲染成原生元素。
///
/// 调用方必须先做一次 [`ViewNode::validate`]（宿主在插件管理器里已经做过）。
/// 这里同时是「一帧」的边界：[`PluginViewHost::begin_view_frame`] /
/// [`PluginViewHost::end_view_frame`] 负责回收视图树里已消失的动效状态。
pub fn render_view(
    node: &ViewNode,
    ctx: &ViewRenderContext<'_>,
    host: &mut dyn PluginViewHost,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    // 先选出本帧唯一生效的 Modal，再渲染：同帧多个 `open` Modal 只挂载最顶层。
    ctx.modal_layer.select(node);
    host.begin_view_frame();
    let rendered = render_view_at(node, "", ctx, host, window, cx);
    host.end_view_frame();
    rendered
}

/// 递归渲染的路径片段：`Transition` 没有 id，用树内位置作为稳定身份。
pub(crate) fn child_path(path: &str, index: usize) -> String {
    format!("{path}/{index}")
}

/// 批量渲染子节点，并给每个子节点附上它在树里的位置。
fn render_children(
    children: &[ViewNode],
    path: &str,
    ctx: &ViewRenderContext<'_>,
    host: &mut dyn PluginViewHost,
    window: &mut Window,
    cx: &mut App,
) -> Vec<AnyElement> {
    children
        .iter()
        .enumerate()
        .map(|(index, child)| {
            render_view_at(child, &child_path(path, index), ctx, host, window, cx)
        })
        .collect()
}

pub(crate) fn render_view_at(
    node: &ViewNode,
    path: &str,
    ctx: &ViewRenderContext<'_>,
    host: &mut dyn PluginViewHost,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let palette = &ctx.palette;
    match node {
        ViewNode::VStack {
            gap,
            align,
            justify,
            fill,
            children,
        } => {
            let mut stack = v_flex().w_full().gap(px(gap.value()));
            if *fill {
                stack = stack.flex_1().min_h_0().min_w_0();
            }
            stack = apply_align(stack, *align);
            stack = apply_justify(stack, *justify);
            stack
                .children(render_children(children, path, ctx, host, window, cx))
                .into_any_element()
        }
        ViewNode::HStack {
            gap,
            align,
            justify,
            wrap,
            fill,
            children,
        } => {
            let mut stack = h_flex().w_full().gap(px(gap.value()));
            if *fill {
                stack = stack.flex_1().min_h_0().min_w_0();
            }
            stack = apply_align(stack, *align);
            stack = apply_justify(stack, *justify);
            if *wrap {
                stack = stack.flex_wrap();
            }
            stack
                .children(children.iter().enumerate().map(|(index, child)| {
                    let rendered =
                        render_view_at(child, &child_path(path, index), ctx, host, window, cx);
                    // 「输入框 / 文本 + 紧致控件」并排时，前者占满剩余宽度、后者贴右；
                    // 其余控件（Button / Badge / Icon / Switch）保持自然宽度不被拉伸。
                    match child {
                        ViewNode::Input { .. } => div()
                            .flex_1()
                            .min_w_0()
                            .min_w(INPUT_COMPACT_MIN_WIDTH)
                            .child(rendered)
                            .into_any_element(),
                        ViewNode::Text { .. } => {
                            div().flex_1().min_w_0().child(rendered).into_any_element()
                        }
                        // 工具栏里「无标签」的下拉框保持自然宽度：`w_full`
                        // 会让 HStack 里每个 Select 各占一整行，4 个筛选器叠成 4 行。
                        ViewNode::Select {
                            label: None,
                            compact: false,
                            ..
                        } => div()
                            .flex_shrink_0()
                            .min_w(SELECT_COMPACT_MIN_WIDTH)
                            .max_w(SELECT_COMPACT_MAX_WIDTH)
                            .child(rendered)
                            .into_any_element(),
                        _ => rendered,
                    }
                }))
                .into_any_element()
        }
        // 弹性占位：在 `HStack` / `VStack` 里吃掉剩余空间。
        ViewNode::Spacer => div().flex_1().into_any_element(),
        ViewNode::Grid {
            columns,
            gap,
            children,
        } => render_grid(*columns, *gap, children, path, ctx, host, window, cx),
        ViewNode::Box {
            id,
            padding,
            radius,
            background,
            border,
            max_width,
            width,
            max_height,
            fill,
            clickable,
            context_menu,
            accept_drops,
            child,
        } => {
            let mut container = v_flex()
                .w_full()
                .p(px(padding.value()))
                .rounded(radius_value(*radius));
            if *fill {
                container = container.flex_1().min_h_0().min_w_0();
            }
            if let Some(width) = width {
                container = container.w(px(width.clamp(0.0, MAX_LAYOUT_DIMENSION)));
            }
            if let Some(max_height) = max_height {
                container = container.max_h(px(max_height.clamp(0.0, MAX_LAYOUT_DIMENSION)));
            }
            if let Some(background) = background {
                container = container.bg(token_color(*background, palette));
            }
            if let Some(border) = border {
                container = container
                    .border_1()
                    .border_color(token_color(*border, palette));
            }
            if let Some(max_width) = max_width {
                container = container
                    .max_w(px(max_width.clamp(0.0, MAX_LAYOUT_DIMENSION)))
                    .mx_auto();
            }
            let inner = render_view_at(child, &child_path(path, 0), ctx, host, window, cx);
            let element: AnyElement = match (*clickable, id) {
                (true, Some(id)) => {
                    let on_event = ctx.on_event.clone();
                    let event_id = id.clone();
                    let hover_border = palette.foreground.alpha(0.24);
                    container
                        .id(SharedString::from(format!("plugin-box-{id}")))
                        .cursor_pointer()
                        .hover(move |style| style.border_color(hover_border))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            on_event(
                                UiEvent::BoxClick {
                                    id: event_id.clone(),
                                },
                                window,
                                cx,
                            );
                        })
                        .child(inner)
                        .into_any_element()
                }
                _ => container.child(inner).into_any_element(),
            };
            // 拖放接收：容器本身是落点，拖入即回传 `FilesDropped`。
            // 拖放监听必须挂在**具体元素**上（`ContextMenu` 包装层不再接受
            // 监听），因此先挂拖放、再挂右键菜单。
            let element = match (accept_drops, id) {
                (true, Some(id)) => attach_drop_target(element, id, ctx),
                _ => element,
            };
            debug_assert_eq!(
                drop_target_of(node).is_some(),
                *accept_drops && id.is_some(),
                "渲染器与 `drop_target_of` 对 Box 落点的判定必须一致"
            );
            if context_menu.is_empty() {
                element
            } else {
                // 右键菜单必须挂在具体元素上（`ContextMenu<Div>` 不能再追加子节点），
                // 因此把已完成的元素包进一个无样式容器再挂菜单。
                attach_context_menu(
                    div().w_full().child(element),
                    id.clone().unwrap_or_else(|| format!("menu-{path}")),
                    context_menu,
                    ctx,
                )
            }
        }
        ViewNode::Split {
            id,
            direction,
            resizable,
            first,
            second,
            ratio,
            fill,
        } => crate::plugins::split_view::render_split(
            id.as_deref(),
            *direction,
            *resizable,
            first,
            second,
            *ratio,
            *fill,
            path,
            ctx,
            host,
            window,
            cx,
        ),
        // `.id()` 让容器变成有状态的 `Stateful<Div>`，因为 GPUI 只把
        // overflow 滚动方法挂在 `StatefulInteractiveElement` 上。
        // id 必须按树内路径唯一：固定 id 会让同页多个滚动容器共用一份滚动状态。
        ViewNode::Scroll { child, fill } => {
            let mut scroller = div()
                .id(SharedString::from(format!("plugin-scroll-{path}")))
                .w_full();
            if *fill {
                scroller = scroller.flex_1().min_h_0().min_w_0();
            }
            scroller
                .overflow_y_scroll()
                .child(render_view_at(
                    child,
                    &child_path(path, 0),
                    ctx,
                    host,
                    window,
                    cx,
                ))
                .into_any_element()
        }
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
                .child(render_view_at(
                    child,
                    &child_path(path, 0),
                    ctx,
                    host,
                    window,
                    cx,
                ))
                .into_any_element()
        }
        ViewNode::Divider => div()
            .w_full()
            .h(px(1.))
            .bg(palette.border.alpha(0.7))
            .into_any_element(),
        ViewNode::Text { content, style, .. } => {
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
                .px(px(6.))
                .py(px(1.))
                .rounded(px(RADIUS_SM))
                .bg(color.alpha(0.10))
                .border_1()
                .border_color(color.alpha(0.22))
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
            icon,
            tooltip,
            loading,
            size,
        } => {
            // `flex_shrink_0` 防止并排时被挤压缩变形。
            let mut button = Button::new(SharedString::from(format!("plugin-btn-{id}")))
                .flex_shrink_0()
                // 加载态同时禁用点击：避免重复提交。
                .disabled(*disabled || *loading)
                .loading(*loading);
            // 纯图标按钮（`label` 为空）只挂图标；两者都空时协议层已拒绝，
            // 这里兜底成空文案按钮而不是 panic。
            let icon_only = label.is_empty() && icon.is_some();
            if !label.is_empty() {
                button = button.label(label.clone());
            }
            if let Some(icon) = icon {
                button = button.icon(icon_for_name(icon));
            }
            // 纯图标按钮收成紧凑方形胶囊，图标本身居中；tooltip 仍是唯一的
            // 语义说明，悬停即可读出按钮含义。
            if icon_only {
                button = button.compact();
            }
            if let Some(tooltip) = tooltip {
                button = button.tooltip(tooltip.clone());
            }
            // 尺寸档与 `ControlSize::height()` 共用一张映射表：`Sm`=24px、
            // `Md`=32px（默认）、`Lg`=32px（只放大水平内边距）。默认保持
            // `Md` 是有意的视觉对齐（与宿主插件市场按钮一致），不是 V1 的
            // 24px；该差异在 docs/18 里有明确说明。
            let (kit_size, _) = button_size_for(*size);
            button = button.with_size(kit_size);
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
                    code_editor: false,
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
                    code_editor: false,
                },
                window,
                cx,
            );
            let control = div().w_full().child(Textarea::new(&state));
            field_shell(label.as_deref(), None, palette, control.into_any_element())
        }
        ViewNode::CodeEditor {
            id,
            value,
            language,
            read_only,
            rows,
            line_numbers,
        } => render_code_editor(
            id,
            value,
            language.as_deref(),
            *read_only,
            *rows,
            *line_numbers,
            ctx,
            host,
            window,
            cx,
        ),
        ViewNode::Image {
            src,
            alt,
            width,
            height,
            fit,
            radius,
            ..
        } => render_image(
            src,
            alt.as_deref(),
            *width,
            *height,
            *fit,
            *radius,
            ctx,
            host,
            cx,
        ),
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
            crate::plugins::tabs_bar::render_tabs(id, tabs, selected.as_deref(), ctx)
        }
        ViewNode::VirtualList {
            id,
            stick_to_bottom,
            max_height,
            fill,
            children,
        } => crate::plugins::virtual_list::render_virtual_list(
            id,
            *stick_to_bottom,
            *max_height,
            *fill,
            children,
            path,
            ctx,
            host,
            window,
            cx,
        ),
        ViewNode::MentionInput {
            id,
            value,
            placeholder,
            attachments,
            suggestions,
            submit_on_enter,
            busy,
            fused,
            ..
        } => {
            let composer = crate::plugins::mention_input::render_mention_input(
                id,
                value,
                placeholder.as_deref(),
                attachments,
                suggestions,
                *submit_on_enter,
                *busy,
                *fused,
                ctx,
                host,
                window,
                cx,
            );
            // 聊天框拖文件进来 = 添加附件：默认开启，整块输入区都是落点。
            match drop_target_of(node) {
                Some(target) => attach_drop_target(composer, target, ctx),
                None => composer,
            }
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
        ViewNode::Checkbox {
            id,
            label,
            checked,
            disabled,
        } => {
            let on_event = ctx.on_event.clone();
            let event_id = id.clone();
            let checkbox = Checkbox::new(SharedString::from(format!("plugin-checkbox-{id}")))
                .flex_shrink_0()
                .label(label.clone())
                .checked(*checked)
                .disabled(*disabled)
                .on_change(move |checked, window, cx| {
                    on_event(
                        UiEvent::CheckboxChanged {
                            id: event_id.clone(),
                            checked: *checked,
                        },
                        window,
                        cx,
                    );
                });
            // 无文案时贴左显示，避免在 `items_center` 的父容器里被拉成整行。
            div().w_full().child(checkbox).into_any_element()
        }
        ViewNode::Select {
            id,
            label,
            placeholder,
            options,
            selected,
            disabled,
            compact,
            prefix,
        } => {
            let state = host.select_entity(id, options, selected.as_deref(), window, cx);
            let mut select = Select::new(&state);
            if let Some(placeholder) = placeholder {
                select = select.placeholder(placeholder.clone());
            }
            if *disabled {
                select = select.disabled(true);
            }
            if *compact {
                // 紧凑工具条：单行内联前缀 + 固定宽度控件，不套 `field_shell`，
                // 也不 `w_full()`，否则 4 个筛选器会被挤成 4 行。
                let prefix_text = prefix.as_deref().or(label.as_deref());
                let mut row = h_flex().items_center().gap(px(Spacing::Xs.value()));
                if let Some(prefix_text) = prefix_text {
                    row = row.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.))
                            .text_color(palette.muted)
                            .child(prefix_text.to_string()),
                    );
                }
                row.child(
                    div()
                        .flex_shrink_0()
                        .min_w(SELECT_COMPACT_MIN_WIDTH)
                        .max_w(SELECT_INLINE_MAX_WIDTH)
                        .child(select),
                )
                .into_any_element()
            } else {
                let control = div().w_full().child(select);
                field_shell(label.as_deref(), None, palette, control.into_any_element())
            }
        }
        ViewNode::Slider {
            id,
            label,
            value,
            min,
            max,
            step,
        } => {
            let state = host.slider_entity(
                id,
                SliderSeed {
                    value: *value,
                    min: *min,
                    max: *max,
                    step: *step,
                },
                window,
                cx,
            );
            // 当前值用固定最小宽度右对齐，拖动时数字不会带着滑块左右跳。
            let control = h_flex()
                .w_full()
                .items_center()
                .gap(px(Spacing::Sm.value()))
                .child(div().flex_1().min_w_0().child(Slider::new(&state)))
                .child(
                    div()
                        .flex_shrink_0()
                        .min_w(px(40.))
                        .text_size(px(TextSize::Sm.value()))
                        .text_color(palette.muted)
                        .text_align(gpui_kit::TextAlign::Right)
                        .child(slider_text(*value)),
                );
            let label = (!label.is_empty()).then_some(label.as_str());
            field_shell(label, None, palette, control.into_any_element())
        }
        ViewNode::Breadcrumb { id, items } => render_breadcrumb(id, items, ctx),
        ViewNode::Alert {
            title,
            description,
            tone,
        } => render_alert(title, description.as_deref(), *tone, path),
        ViewNode::Avatar { name, size } => div()
            .flex_shrink_0()
            .child(
                Avatar::new()
                    .name(name.clone())
                    .with_size(px(size.clamp(1.0, MAX_AVATAR_SIZE))),
            )
            .into_any_element(),
        ViewNode::Skeleton {
            width,
            height,
            radius,
        } => {
            let height = height.clamp(1.0, MAX_LAYOUT_DIMENSION);
            let skeleton = Skeleton::new().h(px(height)).rounded(radius_value(*radius));
            match width {
                Some(width) => skeleton.w(px(width.clamp(1.0, MAX_LAYOUT_DIMENSION))),
                None => skeleton.w_full(),
            }
            .into_any_element()
        }
        ViewNode::Table { headers, rows } => render_table(headers, rows, path, palette),
        ViewNode::Accordion { id, items } => {
            render_accordion(id, items, path, ctx, host, window, cx)
        }
        ViewNode::Pagination {
            id,
            page,
            page_count,
        } => {
            let on_event = ctx.on_event.clone();
            let event_id = id.clone();
            div()
                .w_full()
                .child(
                    Pagination::new(SharedString::from(format!("plugin-pagination-{id}")))
                        .current_page(*page as usize)
                        .total_pages((*page_count).max(1) as usize)
                        .on_click(move |page: &usize, window, cx| {
                            on_event(
                                UiEvent::PageChanged {
                                    id: event_id.clone(),
                                    page: (*page).min(u32::MAX as usize) as u32,
                                },
                                window,
                                cx,
                            );
                        }),
                )
                .into_any_element()
        }
        ViewNode::Modal {
            id,
            open,
            title,
            child,
        } => {
            if !*open {
                return div().into_any_element();
            }
            // 单弹窗不变量：同帧只画最顶层那个，避免多层遮罩互压后页面点不动。
            if !ctx.modal_layer.is_topmost(id) {
                return div().into_any_element();
            }
            render_modal(id, title, child, path, ctx, host, window, cx)
        }
        ViewNode::Transition { key, kind, child } => {
            let generation = host.transition_generation(path, key);
            let inner = render_view_at(child, &child_path(path, 0), ctx, host, window, cx);
            let element_id = transition_id("plugin-transition", key, generation);
            match motion_direction(*kind) {
                Some(direction) => {
                    animated_enter_directional(element_id, direction, ctx.motion_enabled, inner)
                }
                None => animated_fade(element_id, ctx.motion_enabled, inner),
            }
        }
        ViewNode::Presence { id, visible, child } => {
            let now = Instant::now();
            let frame = host.presence_frame(id, *visible, ctx.motion_enabled, now);
            if frame.running {
                // 只在动画进行中请求下一帧；播完 `running == false`，空闲零调度。
                window.request_animation_frame();
            }
            if !frame.mounted {
                // 渐出播完才卸载：这里返回空元素，子节点不再参与布局。
                return div().into_any_element();
            }
            let inner = render_view_at(child, &child_path(path, 0), ctx, host, window, cx);
            div()
                .opacity(presence_opacity(frame.progress))
                .pt(presence_offset(frame.progress))
                .child(inner)
                .into_any_element()
        }
        // 壳层会把 `Page` 拆成「原生侧栏容器 + 主卡片」；这里是单独渲染
        // （例如设置页预览、测试）时的兜底：有侧栏就左右分栏，否则全宽。
        ViewNode::Page {
            sidebar,
            shortcuts,
            fill_viewport,
            padding,
            sidebar_width,
            content,
            ..
        } => {
            let rendered = match sidebar {
                Some(sidebar) => {
                    let mut row = h_flex()
                        .w_full()
                        .items_stretch()
                        .gap(px(Spacing::Md.value()));
                    if *fill_viewport {
                        row = row.flex_1().min_h_0().min_w_0();
                    }
                    let mut sidebar_box = div().w(px(sidebar_width.map_or(
                        f32::from(PAGE_SIDEBAR_WIDTH),
                        melody_core::clamp_sidebar_width,
                    )));
                    sidebar_box = if *fill_viewport {
                        sidebar_box
                            .flex()
                            .flex_col()
                            .flex_shrink_0()
                            .size_full()
                            .min_h_0()
                            .overflow_hidden()
                    } else {
                        sidebar_box.flex_shrink_0().min_w_0()
                    };
                    row.child(sidebar_box.child(render_view_at(
                        sidebar,
                        &child_path(path, 0),
                        ctx,
                        host,
                        window,
                        cx,
                    )))
                    .child(div().flex_1().min_w_0().child(render_view_at(
                        content,
                        &child_path(path, 1),
                        ctx,
                        host,
                        window,
                        cx,
                    )))
                    .into_any_element()
                }
                None => {
                    let content_element =
                        render_view_at(content, &child_path(path, 0), ctx, host, window, cx);
                    if *fill_viewport {
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .p(px(padding.unwrap_or(0.0)))
                            .child(content_element)
                            .into_any_element()
                    } else {
                        content_element
                    }
                }
            };
            // 页面级拖放：整页（侧栏 + 主内容区）都是落点。
            let rendered = match drop_target_of(node) {
                Some(target) => attach_drop_target(rendered, target, ctx),
                None => rendered,
            };
            attach_page_shortcuts(rendered, shortcuts, ctx, window, cx)
        }
        ViewNode::Widget { kind, id, props } => {
            render_widget(kind, id, props, ctx, host, window, cx)
        }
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

/// 主轴对齐（`justify-content`）。
fn apply_justify(stack: Div, justify: StackJustify) -> Div {
    match justify {
        StackJustify::Start => stack.justify_start(),
        StackJustify::Center => stack.justify_center(),
        StackJustify::End => stack.justify_end(),
        StackJustify::Between => stack.justify_between(),
    }
}

/// 圆角 Token → 逻辑像素。
fn radius_value(radius: RadiusToken) -> Pixels {
    px(radius.value())
}

/// `ControlSize` → gpui-component 按钮的尺寸档与实测高度。
///
/// 高度来自 gpui-component 0.11 `button/button.rs` 的实现：
/// - `Size::Small` → `h_6()` = 24px（纯图标 `size_6()` = 24×24）；
/// - `Size::Medium` → `h_8()` = 32px（纯图标 `size_8()` = 32×32）；
/// - `Size::Large` → 同为 `h_8()` = 32px，只把水平内边距从 `px_2p5` 增到
///   `px_3`（纯图标同样 `size_8()`）。
///
/// 返回的像素值必须与 [`ControlSize::height`] 逐项相等；此外渲染层必须
/// 通过本函数取尺寸档，不能各写一套映射。两条都由
/// `control_size_height_matches_button_render` 单测守卫。
fn button_size_for(size: ControlSize) -> (KitSize, f32) {
    match size {
        ControlSize::Sm => (KitSize::Small, 24.0),
        ControlSize::Md => (KitSize::Medium, 32.0),
        ControlSize::Lg => (KitSize::Large, 32.0),
    }
}

/// 滑块当前值的展示文案：最多两位小数，避免长浮点刷屏。
fn slider_text(value: f32) -> String {
    let rounded = (value * 100.0).round() / 100.0;
    format!("{rounded}")
}

/// 网格需要渲染的单元数：不足一行时补齐到整行。
///
/// 补位是关键：最后一行若只放实际子节点，`flex_1` 会把它们拉伸成整行宽度，
/// 与上一行的列宽对不齐。纯函数，方便单测。
fn grid_slots(child_count: usize, columns: usize) -> usize {
    let columns = columns.max(1);
    if child_count == 0 {
        return 0;
    }
    child_count.div_ceil(columns) * columns
}

/// `TransitionKind` → 宿主方向性入场原语（`None` 表示原地淡入）。
fn motion_direction(kind: TransitionKind) -> Option<MotionDirection> {
    match kind {
        TransitionKind::Fade => None,
        TransitionKind::Up => Some(MotionDirection::Up),
        TransitionKind::Forward => Some(MotionDirection::Forward),
        TransitionKind::Backward => Some(MotionDirection::Backward),
    }
}

/// `ColorToken` → 原生 `Alert` 的语义变体。
///
/// `Alert` 只提供 info / success / warning / error 四档；其余强调色按 info
/// 呈现，颜色仍全部来自主题，不存在插件自定义色值。
fn alert_variant(tone: ColorToken) -> AlertVariant {
    match tone {
        ColorToken::Success => AlertVariant::Success,
        ColorToken::Warning => AlertVariant::Warning,
        ColorToken::Danger => AlertVariant::Error,
        _ => AlertVariant::Info,
    }
}

/// 等宽多列网格：按行铺开，最后一行用空占位补齐，列宽严格对齐。
#[allow(clippy::too_many_arguments)]
fn render_grid(
    columns: u8,
    gap: Spacing,
    children: &[ViewNode],
    path: &str,
    ctx: &ViewRenderContext<'_>,
    host: &mut dyn PluginViewHost,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let columns = (columns as usize).clamp(1, MAX_GRID_COLUMNS as usize);
    let slots = grid_slots(children.len(), columns);
    let gap = px(gap.value());
    let mut rows = Vec::with_capacity(slots / columns);
    for row_index in 0..slots / columns {
        let mut row = h_flex().w_full().items_stretch().gap(gap);
        for column in 0..columns {
            let index = row_index * columns + column;
            let cell = match children.get(index) {
                Some(child) => {
                    render_view_at(child, &child_path(path, index), ctx, host, window, cx)
                }
                // 补位单元：只为撑住列宽，不产生任何内容。
                None => div().into_any_element(),
            };
            row = row.child(div().flex_1().min_w_0().child(cell));
        }
        rows.push(row.into_any_element());
    }
    v_flex().w_full().gap(gap).children(rows).into_any_element()
}

/// 面包屑：末级是当前页（不可点），其余层级点击回传 `BreadcrumbClick`。
fn render_breadcrumb(
    id: &str,
    items: &[ApiBreadcrumbItem],
    ctx: &ViewRenderContext<'_>,
) -> AnyElement {
    let last = items.len().saturating_sub(1);
    let mut crumb = Breadcrumb::new();
    for (index, item) in items.iter().enumerate() {
        let mut entry = KitBreadcrumbItem::new(item.label.clone());
        if index == last {
            entry = entry.disabled(true);
        } else {
            let on_event = ctx.on_event.clone();
            let event_id = id.to_string();
            let item_id = item.id.clone();
            entry = entry.on_click(move |_: &ClickEvent, window, cx| {
                on_event(
                    UiEvent::BreadcrumbClick {
                        id: event_id.clone(),
                        item_id: item_id.clone(),
                    },
                    window,
                    cx,
                );
            });
        }
        crumb = crumb.child(entry);
    }
    div().w_full().child(crumb).into_any_element()
}

/// 提示条：颜色走主题语义变体，文案标题 + 说明两行。
fn render_alert(
    title: &str,
    description: Option<&str>,
    tone: ColorToken,
    path: &str,
) -> AnyElement {
    let id = SharedString::from(format!("plugin-alert-{path}"));
    // 有说明时标题在上、说明在下；只有一行时直接用标题当正文，避免空行。
    let (message, heading) = match description {
        Some(description) => (description.to_string(), Some(title.to_string())),
        None => (title.to_string(), None),
    };
    let mut alert = match alert_variant(tone) {
        AlertVariant::Success => Alert::success(id, message),
        AlertVariant::Warning => Alert::warning(id, message),
        AlertVariant::Error => Alert::error(id, message),
        _ => Alert::info(id, message),
    };
    if let Some(heading) = heading {
        alert = alert.title(heading);
    }
    alert.w_full().into_any_element()
}

/// 表格：表头 + 数据行，列宽等分，行数多时在内部滚动。
fn render_table(
    headers: &[String],
    rows: &[Vec<String>],
    path: &str,
    palette: &TokenPalette,
) -> AnyElement {
    if headers.is_empty() {
        return div()
            .w_full()
            .text_size(px(TextSize::Sm.value()))
            .text_color(palette.muted)
            .child("表格没有表头")
            .into_any_element();
    }
    let columns = headers.len();
    let cell_text = |text: &str, color: Hsla, weight: FontWeight| {
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_size(px(TextSize::Sm.value()))
            .font_weight(weight)
            .text_color(color)
            .child(text.to_string())
            .into_any_element()
    };

    let mut header = h_flex()
        .w_full()
        .items_center()
        .gap(px(Spacing::Sm.value()))
        .px(px(Spacing::Sm.value()))
        .py(px(Spacing::Xs.value()))
        .bg(palette.foreground.alpha(0.025))
        .border_b_1()
        .border_color(palette.border);
    for title in headers {
        header = header.child(cell_text(title, palette.muted, FontWeight::SEMIBOLD));
    }

    let hover_bg = palette.foreground.alpha(0.04);
    let mut body = v_flex().w_full();
    for (index, row) in rows.iter().enumerate() {
        let mut line = h_flex()
            .w_full()
            .items_center()
            .gap(px(Spacing::Sm.value()))
            .px(px(Spacing::Sm.value()))
            .py(px(Spacing::Xs.value()))
            .hover(move |s| s.bg(hover_bg));
        if index > 0 {
            line = line.border_t_1().border_color(palette.border.alpha(0.6));
        }
        for column in 0..columns {
            // 协议层保证每行列数一致；这里再兜一层，缺列按空串渲染。
            let text = row.get(column).map(String::as_str).unwrap_or_default();
            line = line.child(cell_text(text, palette.foreground, FontWeight::NORMAL));
        }
        body = body.child(line);
    }

    v_flex()
        .id(SharedString::from(format!("plugin-table-{path}")))
        .w_full()
        .rounded(CONTROL_RADIUS)
        .border_1()
        .border_color(palette.border)
        .max_h(TABLE_MAX_HEIGHT)
        .overflow_y_scroll()
        .child(header)
        .child(body)
        .into_any_element()
}

/// 折叠面板：受控展开态，点击标题回传 `AccordionToggled`。
#[allow(clippy::too_many_arguments)]
fn render_accordion(
    id: &str,
    items: &[ApiAccordionItem],
    path: &str,
    ctx: &ViewRenderContext<'_>,
    host: &mut dyn PluginViewHost,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let mut accordion = Accordion::new(SharedString::from(format!("plugin-accordion-{id}")));
    for (index, entry) in items.iter().enumerate() {
        let content = render_view_at(
            &entry.content,
            &child_path(path, index),
            ctx,
            host,
            window,
            cx,
        );
        let title = entry.title.clone();
        let expanded = entry.expanded;
        accordion = accordion.item(move |item| {
            item.title(title)
                .open(expanded)
                .child(div().w_full().child(content))
        });
    }
    // `on_toggle_click` 回传的是「结算后的展开集合」；与插件提交的旧状态逐项
    // 比对，只把真正翻转的条目回传出去（避免同一事件重复派发）。
    let on_event = ctx.on_event.clone();
    let event_id = id.to_string();
    let snapshot: Vec<(String, bool)> = items
        .iter()
        .map(|entry| (entry.id.clone(), entry.expanded))
        .collect();
    accordion = accordion.on_toggle_click(move |open: &[usize], window, cx| {
        for (index, (item_id, was_open)) in snapshot.iter().enumerate() {
            let is_open = open.contains(&index);
            if is_open != *was_open {
                on_event(
                    UiEvent::AccordionToggled {
                        id: event_id.clone(),
                        item_id: item_id.clone(),
                        expanded: is_open,
                    },
                    window,
                    cx,
                );
            }
        }
    });
    div().w_full().child(accordion).into_any_element()
}

/// 模态框：窗口级半透明遮罩 + 居中卡片，点遮罩回传 `ModalClosed`。
///
/// 用 `anchored()`（窗口坐标）而不是 `absolute()`：插件视图可能嵌在滚动容器
/// 深处，`absolute` 只会盖住最近的定位父级；`deferred` 再把它抬到同层最后
/// 绘制，保证遮罩压住整页内容。
#[allow(clippy::too_many_arguments)]
fn render_modal(
    id: &str,
    title: &str,
    child: &ViewNode,
    path: &str,
    ctx: &ViewRenderContext<'_>,
    host: &mut dyn PluginViewHost,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let palette = ctx.palette;
    // 遮罩必须正好铺满窗口的**客户区**：带客户装饰（无边框窗的阴影内边距）
    // 时直接用 `viewport_size()` 会多算一圈，卡片随之偏心 / 溢出窗口。
    let inset = window.client_inset().unwrap_or(px(0.));
    let viewport = window.viewport_size();
    let layer_width = (viewport.width - inset * 2.).max(px(0.));
    let layer_height = (viewport.height - inset * 2.).max(px(0.));
    let body = render_view_at(child, &child_path(path, 0), ctx, host, window, cx);

    let close_event = ctx.on_event.clone();
    let close_id = id.to_string();
    let close_button_event = ctx.on_event.clone();
    let close_button_id = id.to_string();

    let card = v_flex()
        .id(SharedString::from(format!("plugin-modal-card-{id}")))
        .w(MODAL_CARD_WIDTH)
        .max_w(relative(0.9))
        .max_h(relative(0.9))
        .overflow_y_scroll()
        .gap(px(Spacing::Md.value()))
        .p(px(Spacing::Lg.value()))
        .rounded(CARD_RADIUS)
        .bg(palette.surface)
        .border_1()
        .border_color(palette.border)
        .occlude()
        // 卡片内部点击不能穿透到遮罩，否则点内容也会关窗。
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(Spacing::Sm.value()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(TextSize::Lg.value()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.foreground)
                        .child(title.to_string()),
                )
                .child(
                    Button::new(SharedString::from(format!("plugin-modal-close-{id}")))
                        .ghost()
                        .small()
                        .icon(IconName::X)
                        .tooltip("关闭")
                        .on_click(move |_, window, cx| {
                            close_button_event(
                                UiEvent::ModalClosed {
                                    id: close_button_id.clone(),
                                },
                                window,
                                cx,
                            );
                        }),
                ),
        )
        .child(body);

    deferred(
        anchored()
            .position(point(inset, inset))
            .snap_to_window()
            .child(
                div()
                    .occlude()
                    .w(layer_width)
                    .h(layer_height)
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(palette.foreground.alpha(MODAL_SCRIM_ALPHA))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        close_event(
                            UiEvent::ModalClosed {
                                id: close_id.clone(),
                            },
                            window,
                            cx,
                        );
                    })
                    .child(card),
            ),
    )
    .into_any_element()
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
            .gap(px(SIDEBAR_ROW_GAP))
            .px(px(SIDEBAR_ROW_PADDING_X))
            .py(px(SIDEBAR_ROW_PADDING_Y))
            .rounded(CONTROL_RADIUS)
            .cursor_pointer()
            // 克制的中性高亮：与壳层原生侧栏一致，深色主题下也不会蓝底蓝字。
            .when(active, |this| {
                this.bg(palette.foreground.alpha(ROW_SELECTED_ALPHA))
            })
            .when(!active, |this| {
                this.hover(move |this| this.bg(palette.foreground.alpha(ROW_HOVER_ALPHA)))
            })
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
                    .with_size(px(SIDEBAR_ROW_TEXT_SIZE))
                    .text_color(if active {
                        palette.foreground
                    } else {
                        palette.muted
                    }),
            );
        }
        row = row.child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_size(px(SIDEBAR_ROW_TEXT_SIZE))
                        .font_weight(if active {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if active {
                            palette.foreground
                        } else {
                            palette.foreground.alpha(0.85)
                        })
                        .child(item.title.clone()),
                )
                .when_some(item.subtitle.clone(), |this, subtitle| {
                    this.child(
                        div()
                            .truncate()
                            .text_size(px(11.))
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
        .gap(px(SIDEBAR_ROW_GAP))
        .pl(px(SIDEBAR_ROW_PADDING_X + depth as f32 * TREE_INDENT_STEP))
        .pr(px(SIDEBAR_ROW_PADDING_X))
        .py(px(SIDEBAR_ROW_PADDING_Y))
        .rounded(CONTROL_RADIUS)
        // 与 `List` 完全一致的中性高亮：主题前景色淡底 + 深色字，零硬编码。
        .when(active, |this| {
            this.bg(palette.foreground.alpha(ROW_SELECTED_ALPHA))
        })
        .when(!active, |this| {
            this.hover(move |this| this.bg(palette.foreground.alpha(ROW_HOVER_ALPHA)))
        });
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
            .with_size(px(TREE_CHEVRON_WIDTH))
            .text_color(if active {
                palette.foreground
            } else {
                palette.muted
            }),
        );
    } else {
        // 叶子节点左侧补齐一个与展开箭头等宽的占位，让同级文件图标与
        // 文件夹图标纵向严格对齐。
        row = row.child(
            div()
                .flex_shrink_0()
                .w(px(TREE_CHEVRON_WIDTH))
                .h(px(TREE_CHEVRON_WIDTH)),
        );
    }
    if let Some(icon) = &node.icon {
        row = row.child(
            Icon::new(icon_for_name(icon))
                .with_size(px(SIDEBAR_ROW_TEXT_SIZE))
                .text_color(if active {
                    palette.foreground
                } else {
                    palette.muted
                }),
        );
    }
    row = row.child(
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_size(px(SIDEBAR_ROW_TEXT_SIZE))
            .font_weight(if active {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .text_color(if active {
                palette.foreground
            } else {
                palette.foreground.alpha(0.85)
            })
            .child(node.label.clone()),
    );
    if let Some(badge) = &node.badge {
        row = row.child(
            div()
                .flex_shrink_0()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(RADIUS_SM))
                .bg(palette.foreground.alpha(0.06))
                .text_size(px(12.))
                .text_color(palette.muted)
                .child(badge.clone()),
        );
    }
    for action in &node.actions {
        let on_event = ctx.on_event.clone();
        let event_tree = tree_id.to_string();
        let event_node = node.id.clone();
        let action_id = action.id.clone();
        let mut button = div()
            .id(SharedString::from(format!(
                "plugin-tree-action-{tree_id}-{}-{}",
                node.id, action.id
            )))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .w(px(16.))
            .h(px(16.))
            .rounded(px(RADIUS_XS))
            .cursor_pointer()
            .hover(move |style| style.bg(palette.foreground.alpha(0.10)))
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                // 行尾按钮是行点击的兄弟动作：必须阻断冒泡，
                // 绝不能再派发 `TreeNodeSelected`。
                cx.stop_propagation();
                on_event(
                    UiEvent::TreeNodeAction {
                        id: event_tree.clone(),
                        node_id: event_node.clone(),
                        action_id: action_id.clone(),
                    },
                    window,
                    cx,
                );
            })
            .child(
                Icon::new(icon_for_name(&action.icon))
                    .with_size(px(16.))
                    .text_color(palette.muted),
            );
        if let Some(tooltip) = &action.tooltip {
            let tooltip = tooltip.clone();
            button = button.tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
            });
        }
        row = row.child(button);
    }
    let row = if node.context_menu.is_empty() {
        row.into_any_element()
    } else {
        let on_event = ctx.on_event.clone();
        let event_tree = tree_id.to_string();
        let event_node = node.id.clone();
        attach_context_menu_with(
            div().w_full().child(row),
            &node.context_menu,
            Rc::new(move |action_id: String, window, cx| {
                on_event(
                    UiEvent::TreeNodeContextMenu {
                        id: event_tree.clone(),
                        node_id: event_node.clone(),
                        action_id,
                    },
                    window,
                    cx,
                );
            }),
        )
    };
    rows.push(row);

    if node.expanded {
        for child in &node.children {
            push_tree_rows(child, depth + 1, tree_id, selected, ctx, rows);
        }
    }
}

// ---------------------------------------------------------------------------
// PL-20 原语：可编辑代码视图 / 图片 / 快捷键 / 右键菜单
// ---------------------------------------------------------------------------

/// 给容器挂上插件声明的右键菜单。
fn attach_context_menu(
    container: Div,
    node_id: String,
    items: &[melody_plugin_api::ContextMenuItem],
    ctx: &ViewRenderContext<'_>,
) -> AnyElement {
    let on_event = ctx.on_event.clone();
    attach_context_menu_with(
        container,
        items,
        Rc::new(move |item_id: String, window, cx| {
            on_event(
                UiEvent::ContextMenuAction {
                    id: node_id.clone(),
                    item_id,
                },
                window,
                cx,
            );
        }),
    )
}

/// 右键菜单项点击回调：`(item_id, window, cx)`。
type ContextMenuItemHandler = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// 右键菜单的通用挂载：`on_item` 决定菜单项点击后派发哪一种事件。
fn attach_context_menu_with(
    container: Div,
    items: &[melody_plugin_api::ContextMenuItem],
    on_item: ContextMenuItemHandler,
) -> AnyElement {
    use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};

    let items: Vec<melody_plugin_api::ContextMenuItem> = items.to_vec();
    container
        .context_menu(move |mut menu, _window, _cx| {
            for item in &items {
                let on_item = on_item.clone();
                let item_id = item.id.clone();
                let label: SharedString = item.label.clone().into();
                menu = menu.item(PopupMenuItem::Item {
                    icon: None,
                    label,
                    disabled: item.disabled,
                    checked: false,
                    is_link: false,
                    action: None,
                    handler: Some(Rc::new(move |_event, window, cx| {
                        on_item(item_id.clone(), window, cx);
                    })),
                });
            }
            menu
        })
        .into_any_element()
}

/// 给一个元素挂上文件拖放接收。
///
/// GPUI 把平台拖入的路径包成 [`ExternalPaths`] 放进内部拖拽，元素用
/// `.on_drop::<ExternalPaths>()` 就能拿到它。这里把原始路径交给
/// [`crate::plugins::drop_target`] 规范化（canonicalize / 去重 / 校验存在性 /
/// 上限），再派发 [`UiEvent::FilesDropped`]。
///
/// 拖拽悬停时给一层主题色底纹，让用户看得出「这里能放」。刻意不用描边：
/// `border_1` 会挤掉 1px 内容宽度，拖拽掠过时整块内容会抖一下。样式只引用
/// `TokenPalette` 的语义色，渲染器里没有硬编码色值。
pub(crate) fn attach_drop_target(
    element: AnyElement,
    target_id: &str,
    ctx: &ViewRenderContext<'_>,
) -> AnyElement {
    drop_target_shell(div().w_full(), element, target_id, ctx)
}

/// 页面级拖放的包装层：调用方指定外层容器的尺寸约束。
///
/// 主卡片的内容区是 `flex_1().min_h_0()` 的滚动容器——外面再套一个
/// `w_full()` 的普通 div 会把它挤成自适应高度，页面就不再撑满窗口。因此这
/// 里把外层 div 交给调用方构造，落点逻辑只负责挂监听。
pub(crate) fn drop_target_shell(
    shell: Div,
    child: AnyElement,
    target_id: &str,
    ctx: &ViewRenderContext<'_>,
) -> AnyElement {
    let on_event = ctx.on_event.clone();
    let drop_id = target_id.to_string();
    let hover_color = ctx.palette.primary.alpha(0.12);
    shell
        .id(SharedString::from(format!("plugin-drop-{target_id}")))
        .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(hover_color))
        .on_drop::<ExternalPaths>(move |paths, window, cx| {
            let Some(event) = crate::plugins::drop_target::files_dropped_event(
                &drop_id,
                paths.paths().iter().cloned(),
            ) else {
                tracing::debug!(target = %drop_id, "拖入的路径全部无效，不派发事件");
                return;
            };
            on_event(event, window, cx);
        })
        .child(child)
        .into_any_element()
}

/// 把按键事件规范化成协议写法（`cmd+k` / `ctrl+shift+p`）。
fn normalized_keystroke(keystroke: &Keystroke) -> String {
    let modifiers = &keystroke.modifiers;
    let mut parts: Vec<&str> = Vec::new();
    if modifiers.platform {
        parts.push("cmd");
    }
    if modifiers.control {
        parts.push("ctrl");
    }
    if modifiers.alt {
        parts.push("alt");
    }
    if modifiers.shift {
        parts.push("shift");
    }
    parts.push(keystroke.key.as_str());
    parts.join("+").to_ascii_lowercase()
}

/// 页面级快捷键：页面根元素获得焦点时匹配并回传 `UiEvent::Shortcut`。
fn attach_page_shortcuts(
    rendered: AnyElement,
    shortcuts: &[melody_plugin_api::ShortcutSpec],
    ctx: &ViewRenderContext<'_>,
    _window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    if shortcuts.is_empty() {
        return rendered;
    }
    let declared: Vec<(String, String)> = shortcuts
        .iter()
        .map(|shortcut| (shortcut.id.clone(), shortcut.key.to_ascii_lowercase()))
        .collect();
    let on_event = ctx.on_event.clone();
    let focus = cx.focus_handle();
    div()
        .size_full()
        .track_focus(&focus)
        .tab_stop(true)
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            let pressed = normalized_keystroke(&event.keystroke);
            if let Some((id, key)) = declared.iter().find(|(_, key)| key_matches(key, &pressed)) {
                on_event(
                    UiEvent::Shortcut {
                        id: id.clone(),
                        key: key.clone(),
                    },
                    window,
                    cx,
                );
            }
        })
        .child(rendered)
        .into_any_element()
}

/// 声明键与按下键是否匹配：`cmd` 在非 macOS 上等价 `ctrl`，其余逐项相等。
fn key_matches(declared: &str, pressed: &str) -> bool {
    let normalize = |raw: &str| {
        let mut parts: Vec<String> = raw
            .split('+')
            .map(|part| match part {
                "command" => "cmd".to_string(),
                "control" => "ctrl".to_string(),
                "option" => "alt".to_string(),
                other => other.to_ascii_lowercase(),
            })
            .collect();
        parts.sort();
        parts.join("+")
    };
    if normalize(declared) == normalize(pressed) {
        return true;
    }
    // `cmd` / `ctrl` 跨平台等价：把两边的主修饰键统一成 `primary` 再比一次。
    let unify = |raw: &str| {
        let normalized = normalize(raw);
        normalized
            .split('+')
            .map(|part| {
                if part == "cmd" || part == "ctrl" {
                    "primary"
                } else {
                    part
                }
            })
            .collect::<Vec<_>>()
            .join("+")
    };
    unify(declared) == unify(pressed)
}

/// 渲染可编辑代码视图：只读时复用 `code-view`（行号 + 高亮），可编辑时用
/// 等宽多行输入框 + 行号槽 + 保存按钮。
#[allow(clippy::too_many_arguments)]
fn render_code_editor(
    id: &str,
    value: &str,
    language: Option<&str>,
    read_only: bool,
    rows: u32,
    line_numbers: bool,
    ctx: &ViewRenderContext<'_>,
    host: &mut dyn PluginViewHost,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let palette = ctx.palette;
    if read_only {
        let props = crate::plugins::widgets::code_view::CodeViewProps {
            code: value.to_string(),
            language: language.map(str::to_string),
            path: None,
            start_line: 1,
            selected: None,
        };
        let runtime = host.widget_state();
        return div()
            .w_full()
            .rounded(CONTROL_RADIUS)
            .border_1()
            .border_color(palette.border)
            .overflow_hidden()
            .child(crate::plugins::widgets::code_view::render(
                &props,
                id,
                ctx,
                runtime.as_ref(),
            ))
            .into_any_element();
    }

    let state = host.textarea_entity(
        &format!("code-editor:{id}"),
        InputSeed {
            value,
            placeholder: None,
            secret: false,
            rows: Some(rows),
            code_editor: true,
        },
        window,
        cx,
    );
    let line_count = value.lines().count().max(1);
    let mut gutter = v_flex().flex_shrink_0().py(px(8.)).px(px(6.)).gap(px(0.));
    if line_numbers {
        for line in 1..=line_count.min(rows as usize).max(1) {
            gutter = gutter.child(
                div()
                    .text_size(px(11.))
                    .line_height(px(18.))
                    .text_color(palette.muted.alpha(0.7))
                    .child(format!("{line}")),
            );
        }
    }
    let on_event = ctx.on_event.clone();
    let event_id = id.to_string();
    let save_state = state.clone();
    let save = Button::new(SharedString::from(format!("code-editor-save-{id}")))
        .ghost()
        .small()
        .label("保存")
        .on_click(move |_, window, cx| {
            // 点击时读取实体当前值：按钮闭包捕获的 `value` 是上一帧的快照。
            let value = save_state.read(cx).value().to_string();
            on_event(
                UiEvent::CodeEditorSave {
                    id: event_id.clone(),
                    value,
                },
                window,
                cx,
            );
        });
    v_flex()
        .w_full()
        .gap(px(4.))
        .rounded(CONTROL_RADIUS)
        .border_1()
        .border_color(palette.border)
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .px(px(8.))
                .py(px(4.))
                .border_b_1()
                .border_color(palette.border)
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(palette.muted)
                        .child(format!(
                            "{} · {line_count} 行",
                            language.unwrap_or("纯文本")
                        )),
                )
                .child(save),
        )
        .child(
            h_flex()
                .w_full()
                .items_start()
                .child(div().bg(palette.surface).child(gutter))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family("Menlo")
                        .child(Textarea::new(&state)),
                ),
        )
        .into_any_element()
}

/// 渲染图片节点：`plugin:` 走包目录，`file:` 由宿主按授权目录校验。
#[allow(clippy::too_many_arguments)]
fn render_image(
    src: &str,
    alt: Option<&str>,
    width: Option<f32>,
    height: Option<f32>,
    fit: melody_plugin_api::ImageFit,
    radius: RadiusToken,
    ctx: &ViewRenderContext<'_>,
    host: &mut dyn PluginViewHost,
    cx: &App,
) -> AnyElement {
    let palette = ctx.palette;
    match host.resolve_image(src, cx) {
        Ok(path) => {
            let object_fit = match fit {
                melody_plugin_api::ImageFit::Contain => ObjectFit::Contain,
                melody_plugin_api::ImageFit::Cover => ObjectFit::Cover,
                melody_plugin_api::ImageFit::Fill => ObjectFit::Fill,
            };
            let mut image = img(path)
                .object_fit(object_fit)
                .rounded(radius_value(radius));
            if let Some(width) = width {
                image = image.w(px(width.clamp(1.0, MAX_LAYOUT_DIMENSION)));
            } else {
                image = image.w_full();
            }
            if let Some(height) = height {
                image = image.h(px(height.clamp(1.0, MAX_LAYOUT_DIMENSION)));
            }
            image.into_any_element()
        }
        Err(reason) => v_flex()
            .w_full()
            .gap(px(2.))
            .p(px(Spacing::Sm.value()))
            .rounded(CONTROL_RADIUS)
            .border_1()
            .border_color(palette.border)
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(palette.muted)
                    .child(alt.unwrap_or("图片").to_string()),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(palette.danger)
                    .child(reason),
            )
            .into_any_element(),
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
    host: &mut dyn PluginViewHost,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    match parse_widget_props(ctx.registry, kind, props) {
        Ok(WidgetProps::MarkdownPreview { markdown, wrap }) => {
            render_markdown(&markdown, wrap, ctx)
        }
        Ok(WidgetProps::CodeBlock { code, language }) => {
            render_code_block(id, &code, language.as_deref(), ctx)
        }
        Ok(WidgetProps::CodeView(code)) => {
            let runtime = host.widget_state();
            crate::plugins::widgets::code_view::render(&code, id, ctx, runtime.as_ref())
        }
        Ok(WidgetProps::DiffView(diff)) => {
            let runtime = host.widget_state();
            crate::plugins::widgets::diff_view::render(&diff, id, ctx, runtime.as_ref())
        }
        Ok(WidgetProps::Terminal(term)) => {
            let runtime = host.widget_state();
            crate::plugins::widgets::terminal::render(&term, id, ctx, runtime.as_ref(), window, cx)
        }
        Err(error) => {
            tracing::warn!(kind = %kind, %error, "插件请求了无法渲染的原生组件");
            render_widget_placeholder(error.to_string(), &ctx.palette)
        }
    }
}

/// 原生组件的错误 / 未注册占位（中文提示，语义色）。
pub fn render_widget_placeholder(message: String, palette: &TokenPalette) -> AnyElement {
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
                .child(message),
        )
        .into_any_element()
}

/// 三个新槽共用的跨帧运行时句柄（页面缓存 ↔ 渲染器共享）。
pub type WidgetRuntimeHandle = Rc<RefCell<crate::plugins::widgets::WidgetRuntime>>;

/// Markdown 查找高亮的两档底色（由调用方按当前主题传入）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MarkdownHighlightStyle {
    /// 普通命中的底色。
    pub inactive_bg: Hsla,
    /// 当前激活命中的底色。
    pub active_bg: Hsla,
}

/// 传给只读 Markdown 渲染器的查找高亮参数。
#[derive(Clone, Copy, Debug)]
pub(crate) struct MarkdownFindHighlight<'a> {
    /// 源 Markdown 文本中的命中字节范围（按文档顺序、互不重叠）。
    pub ranges: &'a [Range<usize>],
    /// 当前激活命中在 `ranges` 中的下标。
    pub active: Option<usize>,
    /// 两档底色。
    pub style: MarkdownHighlightStyle,
}

/// 渲染文本上的命中类别。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MarkdownMatchKind {
    /// 普通命中。
    Inactive,
    /// 当前激活命中。
    Active,
}

fn match_kind_at(
    source_offset: usize,
    ranges: &[Range<usize>],
    active: Option<usize>,
) -> Option<MarkdownMatchKind> {
    if ranges.is_empty() {
        return None;
    }
    let index = ranges.partition_point(|range| range.start <= source_offset);
    let candidate = index.checked_sub(1)?;
    let range = &ranges[candidate];
    if source_offset < range.start || source_offset >= range.end {
        return None;
    }
    Some(if Some(candidate) == active {
        MarkdownMatchKind::Active
    } else {
        MarkdownMatchKind::Inactive
    })
}

/// 按源命中范围把映射文本切成首尾相接的显示字节片段（覆盖整段文本）。
fn highlight_segments_mapped(
    text: &MappedText,
    ranges: &[Range<usize>],
    active: Option<usize>,
) -> Vec<(Range<usize>, Option<MarkdownMatchKind>)> {
    let mut segments: Vec<(Range<usize>, Option<MarkdownMatchKind>)> = Vec::new();
    let mut cursor = 0usize;
    for ch in text.text.chars() {
        let start = cursor;
        cursor += ch.len_utf8();
        let source_offset = text.offsets.get(start).copied().unwrap_or(usize::MAX);
        let kind = match_kind_at(source_offset, ranges, active);
        if let Some((last_range, last_kind)) = segments.last_mut() {
            if *last_kind == kind && last_range.end == start {
                last_range.end = cursor;
                continue;
            }
        }
        segments.push((start..cursor, kind));
    }
    segments
}

/// 把映射文本的命中片段转成 `StyledText` 的高亮 run（按源偏移映射到显示字节）。
fn highlight_styles(
    text: &MappedText,
    highlight: &MarkdownFindHighlight<'_>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    highlight_segments_mapped(text, highlight.ranges, highlight.active)
        .into_iter()
        .filter_map(|(range, kind)| {
            let kind = kind?;
            let background = match kind {
                MarkdownMatchKind::Active => highlight.style.active_bg,
                MarkdownMatchKind::Inactive => highlight.style.inactive_bg,
            };
            Some((
                range,
                HighlightStyle {
                    background_color: Some(background),
                    ..Default::default()
                },
            ))
        })
        .collect()
}

/// 渲染一段纯文本（标题 / 摘要 / 代码围栏 / 行内片段）：有命中时走
/// `StyledText` 高亮 run，否则保持原样直接把字符串交给父容器。
fn highlighted_plain_text(
    text: &MappedText,
    highlight: Option<&MarkdownFindHighlight<'_>>,
) -> AnyElement {
    if let Some(highlight) = highlight {
        let styles = highlight_styles(text, highlight);
        if !styles.is_empty() {
            return StyledText::new(text.as_str().to_string())
                .with_highlights(styles)
                .into_any_element();
        }
    }
    text.as_str().to_string().into_any_element()
}

fn render_markdown(markdown: &str, wrap: bool, ctx: &ViewRenderContext<'_>) -> AnyElement {
    render_markdown_blocks(markdown, wrap, &ctx.palette, None)
}

/// 只读 Markdown 的轻量入口（插件详情页渲染 README）。
///
/// 复用 [`render_markdown`] 的同一套排版，只是不需要构造完整的
/// [`ViewRenderContext`]（README 是宿主自己拉取的纯文本，没有插件 UI 事件）。
pub(crate) fn render_markdown_readonly(markdown: &str, palette: &TokenPalette) -> AnyElement {
    render_markdown_blocks(markdown, true, palette, None)
}

/// 带查找高亮的只读 Markdown（产物预览用）：把源文本字节范围的命中映射到
/// 渲染后的行内片段，普通命中与当前命中用两档底色区分。
pub(crate) fn render_markdown_readonly_highlighted(
    markdown: &str,
    palette: &TokenPalette,
    highlight: Option<&MarkdownFindHighlight<'_>>,
) -> AnyElement {
    render_markdown_blocks(markdown, true, palette, highlight)
}

fn render_markdown_blocks(
    markdown: &str,
    wrap: bool,
    palette: &TokenPalette,
    highlight: Option<&MarkdownFindHighlight<'_>>,
) -> AnyElement {
    let blocks = parse_markdown_mapped(markdown);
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
            MappedBlock::Heading { level, text } => {
                // 标题拉出上下呼吸间距：H1 居首收紧，H2/H3 靠上留白与前文分层。
                // 字号比例与字重对齐 Kettu：H1 1.3333em 粗体，H2 1.1em / H3 1em 半粗。
                let (size, padding_top, padding_bottom, weight, line_height, color) = match level {
                    1 => (
                        MARKDOWN_BODY_SIZE * MARKDOWN_H1_SCALE,
                        4.0,
                        4.0,
                        FontWeight::BOLD,
                        MARKDOWN_HEADING_TIGHT_LINE_HEIGHT,
                        palette.foreground,
                    ),
                    2 => (
                        MARKDOWN_BODY_SIZE * MARKDOWN_H2_SCALE,
                        12.0,
                        2.0,
                        FontWeight::SEMIBOLD,
                        MARKDOWN_HEADING_LINE_HEIGHT,
                        palette.foreground,
                    ),
                    3 => (
                        MARKDOWN_BODY_SIZE * MARKDOWN_H3_SCALE,
                        8.0,
                        0.0,
                        FontWeight::SEMIBOLD,
                        MARKDOWN_HEADING_3_LINE_HEIGHT,
                        palette.foreground,
                    ),
                    _ => (
                        MARKDOWN_BODY_SIZE,
                        8.0,
                        0.0,
                        FontWeight::SEMIBOLD,
                        MARKDOWN_HEADING_3_LINE_HEIGHT,
                        palette.muted,
                    ),
                };
                div()
                    .w_full()
                    .text_size(px(size))
                    .line_height(relative(line_height))
                    .font_weight(weight)
                    .text_color(color)
                    .pt(px(padding_top))
                    .pb(px(padding_bottom))
                    .child(highlighted_plain_text(&text, highlight))
                    .into_any_element()
            }
            MappedBlock::Summary(text) => div()
                .w_full()
                .text_size(px(MARKDOWN_TABLE_SIZE))
                .line_height(relative(1.4))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.muted)
                .pt(px(4.))
                .pb(px(2.))
                .child(highlighted_plain_text(&text, highlight))
                .into_any_element(),
            MappedBlock::Paragraph(text) => inline_line_aligned(
                &text,
                palette,
                None,
                highlight,
                MARKDOWN_BODY_SIZE,
                palette.foreground,
            ),
            MappedBlock::Bullet(text) => h_flex()
                .w_full()
                .items_start()
                .gap(px(8.))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(MARKDOWN_BODY_SIZE))
                        .line_height(relative(MARKDOWN_LINE_HEIGHT))
                        .text_color(palette.muted)
                        .child("•"),
                )
                .child(div().flex_1().min_w_0().child(inline_line_aligned(
                    &text,
                    palette,
                    None,
                    highlight,
                    MARKDOWN_BODY_SIZE,
                    palette.foreground,
                )))
                .into_any_element(),
            MappedBlock::Ordered { number, text } => h_flex()
                .w_full()
                .items_start()
                .gap(px(8.))
                .child(
                    div()
                        .flex_shrink_0()
                        .min_w(px(16.))
                        .text_size(px(MARKDOWN_BODY_SIZE))
                        .line_height(relative(MARKDOWN_LINE_HEIGHT))
                        .text_color(palette.muted)
                        .child(format!("{number}.")),
                )
                .child(div().flex_1().min_w_0().child(inline_line_aligned(
                    &text,
                    palette,
                    None,
                    highlight,
                    MARKDOWN_BODY_SIZE,
                    palette.foreground,
                )))
                .into_any_element(),
            // 一整条连续引用块：左侧一条不断开的竖线 + 整块浅底，不再每行一根断竖线。
            MappedBlock::Quote(lines) => h_flex()
                .w_full()
                .items_stretch()
                .gap(px(10.))
                .child(
                    div()
                        .flex_shrink_0()
                        .w(px(2.))
                        .rounded(px(1.))
                        .bg(palette.border),
                )
                .child(
                    v_flex().flex_1().min_w_0().gap(px(2.)).py(px(2.)).child(
                        v_flex()
                            .w_full()
                            .gap(px(2.))
                            .px(px(10.))
                            .py(px(6.))
                            .rounded(px(RADIUS_SM))
                            .bg(palette.foreground.alpha(0.04))
                            .children(
                                lines
                                    .iter()
                                    .map(|line| {
                                        inline_line_aligned(
                                            line,
                                            palette,
                                            None,
                                            highlight,
                                            MARKDOWN_BLOCKQUOTE_SIZE,
                                            palette.muted,
                                        )
                                    })
                                    .collect::<Vec<_>>(),
                            ),
                    ),
                )
                .into_any_element(),
            MappedBlock::CodeFence { language, code } => {
                let code = truncate_mapped_lines(&code, MAX_MARKDOWN_CODE_LINES);
                render_code_body(&code, language.as_deref(), palette, None, highlight)
            }
            MappedBlock::Table {
                header,
                align,
                rows,
            } => render_markdown_table(&header, &align, &rows, palette, highlight),
            MappedBlock::Rule => div()
                .w_full()
                .h(px(1.))
                .bg(palette.border)
                .into_any_element(),
        });
    }

    // 块与块之间 10px 呼吸间距，正文限定在舒适阅读宽内。
    let body = v_flex()
        .w_full()
        .max_w(MARKDOWN_READING_WIDTH)
        .gap(px(10.))
        .text_size(px(MARKDOWN_BODY_SIZE))
        .line_height(relative(MARKDOWN_LINE_HEIGHT))
        .children(children);
    if wrap {
        // 只读详情（README / 说明卡）：正文贴左铺满容器。
        //
        // 以前这里外面还套了一层 `justify_center`，720px 的阅读列被推到卡片
        // 正中，左边空出一大截，看起来就像整篇 README 缩进错位。
        div().w_full().child(body).into_any_element()
    } else {
        // 嵌入式预览保留居中的阅读列，超宽内容横向滚动。
        div()
            .id("plugin-markdown-scroll")
            .w_full()
            .overflow_x_scroll()
            .child(h_flex().w_full().justify_center().child(body))
            .into_any_element()
    }
}

/// 表格单元格的横向内边距。
const TABLE_CELL_PADDING_X: Pixels = px(8.);
/// 表格单元格的纵向内边距。
const TABLE_CELL_PADDING_Y: Pixels = px(5.);
/// 表头行底色透明度（用前景色淡化出来，明暗两套主题都成立）。
const TABLE_HEADER_ALPHA: f32 = 0.04;

/// GFM 表格：圆角边框 + 淡底表头 + 行间 1px 分割线。
///
/// 单元格一律 `flex_1` + `min_w_0`：长文本在格内折行，不会把整张表撑出阅读
/// 列；对齐只作用于格内文本，列宽仍然均分。颜色全部来自 [`TokenPalette`]。
fn render_markdown_table(
    header: &[MappedText],
    align: &[Align],
    rows: &[Vec<MappedText>],
    palette: &TokenPalette,
    highlight: Option<&MarkdownFindHighlight<'_>>,
) -> AnyElement {
    let columns = header.len();
    // 一行单元格：格内文本走行内解析，`**加粗**` / `` `代码` `` 照样生效。
    let row_cells = |cells: &[MappedText], is_header: bool| {
        h_flex()
            .w_full()
            .items_stretch()
            .children((0..columns).map(move |column| {
                let empty = MappedText::new();
                let text = cells.get(column).unwrap_or(&empty);
                let mut cell = v_flex()
                    .flex_1()
                    .min_w_0()
                    .px(TABLE_CELL_PADDING_X)
                    .py(TABLE_CELL_PADDING_Y)
                    .child(inline_line_aligned(
                        text,
                        palette,
                        align.get(column),
                        highlight,
                        MARKDOWN_TABLE_SIZE,
                        if is_header {
                            palette.muted
                        } else {
                            palette.foreground
                        },
                    ));
                if is_header {
                    cell = cell.font_weight(FontWeight::MEDIUM);
                }
                cell.into_any_element()
            }))
            .into_any_element()
    };

    let header_row = div()
        .w_full()
        .bg(palette.foreground.alpha(TABLE_HEADER_ALPHA))
        .child(row_cells(header, true));

    let hairline = palette.border.alpha(0.52);
    let body = v_flex().w_full().children(rows.iter().map(|cells| {
        v_flex()
            .w_full()
            .child(div().w_full().h(px(1.)).bg(hairline))
            .child(row_cells(cells, false))
            .into_any_element()
    }));

    v_flex()
        .w_full()
        .overflow_hidden()
        .rounded(px(RADIUS_MD))
        .border_1()
        .border_color(palette.border.alpha(0.58))
        .child(header_row)
        .child(body)
        .into_any_element()
}

/// 与 [`parse_inline`] 同一条行内解析，额外允许指定横向对齐（表格单元格用）
/// 与查找高亮。
fn inline_line_aligned(
    text: &MappedText,
    palette: &TokenPalette,
    align: Option<&Align>,
    highlight: Option<&MarkdownFindHighlight<'_>>,
    size: f32,
    color: Hsla,
) -> AnyElement {
    let spans = parse_inline_mapped(text);
    let mono = "monospace";
    let mut row = h_flex().w_full().flex_wrap().items_center().gap(px(1.));
    row = match align {
        Some(Align::Center) => row.justify_center(),
        Some(Align::Right) => row.justify_end(),
        _ => row,
    };
    row.children(spans.into_iter().map(|span| {
        let mut element = div()
            .text_size(px(size))
            .line_height(px(size * MARKDOWN_LINE_HEIGHT))
            .text_color(color);
        if span.bold {
            element = element.font_weight(FontWeight::SEMIBOLD);
        }
        if span.italic {
            element = element.italic();
        }
        if span.code {
            element = element
                .px(px(3.))
                .rounded(px(RADIUS_XS))
                .bg(palette.surface)
                .font_family(mono)
                .text_size(px(size * MARKDOWN_INLINE_CODE_SCALE));
        }
        element
            .child(highlighted_plain_text(&span.text, highlight))
            .into_any_element()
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

/// 与 [`truncate_lines`] 同语义，同时保留每个可见字节的源偏移映射。
fn truncate_mapped_lines(code: &MappedText, max_lines: usize) -> MappedText {
    if code.text.lines().count() <= max_lines {
        return code.clone();
    }
    let mut out = MappedText::new();
    let mut display_start = 0usize;
    for (taken, raw_line) in code.text.split_inclusive('\n').enumerate() {
        if taken >= max_lines {
            break;
        }
        let line_body = if let Some(stripped) = raw_line.strip_suffix("\r\n") {
            stripped
        } else if let Some(stripped) = raw_line.strip_suffix('\n') {
            stripped
        } else {
            raw_line
        };
        if taken > 0 {
            out.push_char(
                '\n',
                code.offsets
                    .get(display_start.saturating_sub(1))
                    .copied()
                    .unwrap_or(0),
            );
        }
        out.push_mapped(&code.slice(display_start..(display_start + line_body.len())));
        display_start += raw_line.len();
    }
    let marker_offset = code.offsets.last().copied().unwrap_or(0);
    out.push_char('\n', marker_offset);
    for ch in "…（已截断）".chars() {
        out.push_char(ch, usize::MAX);
    }
    out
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
        .h(px(32.))
        .items_center()
        .justify_between()
        .gap(px(Spacing::Xs.value()))
        .px(px(12.))
        .border_b_1()
        .border_color(palette.border.alpha(0.45))
        .child(
            div()
                .font_family("monospace")
                .text_size(px(MARKDOWN_CAPTION_SIZE))
                .text_color(palette.muted)
                .child(language_owned.clone().unwrap_or_else(|| "text".to_string())),
        )
        .child(
            Button::new(SharedString::from(format!("plugin-copy-{id}")))
                .ghost()
                .xsmall()
                .tooltip("复制代码")
                .icon(Icon::new(IconName::Copy).with_size(px(12.)))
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

    let body = v_flex().w_full().child(header).child(
        div()
            .id("plugin-code-scroll")
            .w_full()
            .overflow_x_scroll()
            .px(px(12.))
            .py(px(10.))
            .child(
                div()
                    .font_family("monospace")
                    .text_size(px(MARKDOWN_CODE_SIZE))
                    .line_height(relative(MARKDOWN_CODE_LINE_HEIGHT))
                    .text_color(palette.foreground)
                    .child(truncate_lines(code, MAX_CODE_BLOCK_LINES)),
            ),
    );

    body.overflow_hidden()
        .rounded(px(RADIUS_MD))
        .bg(palette.surface.alpha(0.55))
        .border_1()
        .border_color(palette.border.alpha(0.55))
        .into_any_element()
}

fn render_code_body(
    code: &MappedText,
    language: Option<&str>,
    palette: &TokenPalette,
    title: Option<&str>,
    highlight: Option<&MarkdownFindHighlight<'_>>,
) -> AnyElement {
    let mut body = v_flex().w_full();
    if let Some(label) = title.or(language) {
        body = body.child(
            h_flex()
                .w_full()
                .h(px(32.))
                .px(px(12.))
                .items_center()
                .border_b_1()
                .border_color(palette.border.alpha(0.45))
                .child(
                    div()
                        .font_family("monospace")
                        .text_size(px(MARKDOWN_CAPTION_SIZE))
                        .text_color(palette.muted)
                        .child(label.to_string()),
                ),
        );
    }
    body.child(
        div()
            .id("plugin-code-body-scroll")
            .w_full()
            .overflow_x_scroll()
            .px(px(12.))
            .py(px(10.))
            .font_family("monospace")
            .text_size(px(MARKDOWN_CODE_SIZE))
            .line_height(relative(MARKDOWN_CODE_LINE_HEIGHT))
            .text_color(palette.foreground)
            .child(highlighted_plain_text(code, highlight)),
    )
    .overflow_hidden()
    .rounded(px(RADIUS_MD))
    .bg(palette.surface.alpha(0.55))
    .border_1()
    .border_color(palette.border.alpha(0.55))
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
        .rounded(px(RADIUS_SM))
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
    // 外层水平居中：固定宽度画布不再在大卡片里偏左空出一大片。
    crate::motion::animated_fade_overlay(
        SharedString::from(format!("plugin-canvas-enter-{id}")),
        ctx.motion_enabled,
        h_flex().w_full().justify_center().child(layer),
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
        modal_layer: ModalLayer::default(),
    }
}

/// 便捷：从 `App` 直接取主题快照。
pub fn palette_from_app(cx: &App) -> TokenPalette {
    TokenPalette::from_theme(cx.theme())
}

#[cfg(test)]
mod tests {
    use super::{
        alert_variant, button_size_for, grid_slots, highlight_segments_mapped, highlight_styles,
        hit_test, icon_for_name, kebab_case, motion_direction, parse_inline, parse_inline_mapped,
        parse_markdown, parse_markdown_mapped, parse_widget_props, token_color, topmost_open_modal,
        truncate_mapped_lines, Align, InlineSpan, MappedBlock, MappedText, MarkdownBlock,
        MarkdownFindHighlight, MarkdownHighlightStyle, MarkdownMatchKind, ModalLayer,
        PluginViewState, SplitDrag, TokenPalette, WidgetError, WidgetKind, WidgetProps,
        WidgetRegistry, MAX_MARKDOWN_CODE_LINES,
    };
    use gpui_kit::assets::IconName;
    use gpui_kit::component::alert::AlertVariant;
    use gpui_kit::component::Size as KitSize;
    use melody_plugin_api::{
        AccordionItem, ColorToken, ControlSize, DrawCmd, Point, SplitDirection, TransitionKind,
        ViewNode,
    };
    use std::ops::Range;
    use std::time::{Duration, Instant};

    use crate::motion::MotionDirection;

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
            background: gpui_kit::hsla(0.9, 0.5, 0.5, 1.0),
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
    fn view_state_recycles_split_ratios_and_virtual_scroll_handles_per_frame() {
        // 分栏比例与虚拟列表滚动句柄都按「本帧是否出现」回收：视图树里消失
        // 的节点不该永远占着缓存（插件重载 / 切页时尤其明显）。
        let mut state = PluginViewState::default();
        state.begin_frame();
        {
            let entry = state.split_entry("melody.demo:split:main", 0.5);
            entry.ratio_handle().set(0.72);
        }
        let _scroll = state.virtual_scroll("melody.demo:virtual:log");
        state.end_frame();
        assert_eq!(state.split_count(), 1);
        assert_eq!(state.virtual_scrolls.len(), 1);

        // 下一帧什么都不访问：帧末全部回收。
        state.begin_frame();
        state.end_frame();
        assert_eq!(state.split_count(), 0);
        assert_eq!(state.virtual_scrolls.len(), 0);

        // `clear` 同时丢弃进行中的拖拽，避免插件停用后还残留半截状态。
        state.begin_frame();
        let handle = state
            .split_entry("melody.demo:split:main", 0.5)
            .ratio_handle();
        handle.set(0.4);
        *state.split_drag_handle().borrow_mut() = Some(SplitDrag {
            key: "melody.demo:split:main".to_string(),
            start_ratio: 0.5,
            start_position: 0.0,
            current_position: 12.0,
            horizontal: true,
        });
        state.clear();
        assert!(state.split_drag_handle().borrow().is_none());
        assert_eq!(state.split_count(), 0);
    }

    #[test]
    fn renderer_has_no_hard_coded_colors() {
        // 硬约束：颜色只允许来自 ColorToken → 主题映射。源码里出现 Hex / 主题
        // 之外的色值构造时，主题一致性立刻被破坏，这里直接拦下。
        let sources = [
            include_str!("renderer.rs"),
            include_str!("pages.rs"),
            // 示范后端的视图构造：虽然是数据，但同样不能写死色值。
            include_str!("manager.rs"),
            include_str!("hub.rs"),
            include_str!("install_queue.rs"),
            include_str!("icon_asset.rs"),
            include_str!("market_detail.rs"),
            // PL-19 的新渲染面：分栏 / 标签条 / 虚拟列表 / 提及输入。
            include_str!("split_view.rs"),
            include_str!("tabs_bar.rs"),
            include_str!("virtual_list.rs"),
            include_str!("mention_input.rs"),
            // PL-19 三个新原生槽：代码视图 / 差异视图 / 终端。
            include_str!("widgets/mod.rs"),
            include_str!("widgets/code_view.rs"),
            include_str!("widgets/diff_view.rs"),
            include_str!("widgets/terminal.rs"),
            // Icon Rail 的 `...` 浮层菜单：与插件渲染层同一套颜色纪律。
            include_str!("../shell/rail_menu.rs"),
        ];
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
        assert_eq!(registry.entries().count(), 5);
        assert!(registry.get("markdown-preview").is_some());
        assert!(registry.get("code-block").is_some());
        // PL-19 的三个新槽。
        for (kind, required) in [
            ("code-view", "code"),
            ("diff-view", "diff"),
            ("terminal", "pane_id"),
        ] {
            let entry = registry
                .get(kind)
                .unwrap_or_else(|| panic!("必须内置 {kind}"));
            assert_eq!(entry.kind.id(), kind);
            assert!(entry.required_props.contains(&required));
        }
        assert!(registry.get("markdown-editor").is_none());
        assert_eq!(WidgetKind::from_id("code-view"), Some(WidgetKind::CodeView));
        assert_eq!(WidgetKind::from_id("diff-view"), Some(WidgetKind::DiffView));
        assert_eq!(WidgetKind::from_id("terminal"), Some(WidgetKind::Terminal));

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
        // 三个新槽：缺必填字段 / 类型错误的错误分类与占位文案。
        assert!(matches!(
            parse_widget_props(&registry, "code-view", &serde_json::json!({})),
            Err(WidgetError::MissingProp { .. })
        ));
        assert!(matches!(
            parse_widget_props(
                &registry,
                "code-view",
                &serde_json::json!({ "code": "x", "selected": [1] })
            ),
            Err(WidgetError::InvalidProp {
                prop: "selected",
                ..
            })
        ));
        assert!(matches!(
            parse_widget_props(
                &registry,
                "diff-view",
                &serde_json::json!({ "diff": "x", "mode": "triple" })
            ),
            Err(WidgetError::InvalidProp { prop: "mode", .. })
        ));
        assert!(matches!(
            parse_widget_props(&registry, "terminal", &serde_json::json!({ "pane_id": "" })),
            Err(WidgetError::InvalidProp {
                prop: "pane_id",
                ..
            })
        ));
        // 类型认识但注册表里没有 → 中文「未启用」占位。
        let empty = WidgetRegistry {
            entries: Default::default(),
        };
        let unregistered =
            parse_widget_props(&empty, "terminal", &serde_json::json!({ "pane_id": "a:b" }));
        match unregistered {
            Err(error @ WidgetError::Unregistered { .. }) => {
                assert!(error.to_string().contains("宿主未启用原生组件"));
            }
            other => panic!("必须报 Unregistered，实际：{other:?}"),
        }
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
                MarkdownBlock::Quote(vec!["引用".to_string()]),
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
    fn markdown_parser_merges_consecutive_quote_lines() {
        // 回归：连续 `>` 行必须收成同一个引用块（一整条连续竖线），
        // GitHub Callout 与引用内的空行也不能把它切断。
        let blocks =
            parse_markdown("> [!TIP]\n> 第一行\n>\n> 第二行\n\n正文\n\n> 另一个引用\n> 第二行\n");
        assert_eq!(
            blocks,
            vec![
                MarkdownBlock::Quote(vec![
                    "[!TIP]".to_string(),
                    "第一行".to_string(),
                    String::new(),
                    "第二行".to_string(),
                ]),
                MarkdownBlock::Paragraph("正文".to_string()),
                MarkdownBlock::Quote(vec!["另一个引用".to_string(), "第二行".to_string()]),
            ]
        );
        // 单个引用行仍是一个只有一个元素的引用块。
        assert_eq!(
            parse_markdown("> 只有一行"),
            vec![MarkdownBlock::Quote(vec!["只有一行".to_string()])]
        );
    }

    #[test]
    fn markdown_parser_degrades_embedded_html_instead_of_leaking_tags() {
        let blocks = parse_markdown(
            "<details>\n<summary>展开看细节</summary>\n\n正文 **加粗**\n\n</details>\n",
        );
        assert_eq!(
            blocks,
            vec![
                MarkdownBlock::Summary("展开看细节".to_string()),
                MarkdownBlock::Paragraph("正文 **加粗**".to_string()),
            ]
        );
        // 任何块都不能把裸尖括号拍在正文里。
        let rendered = format!(
            "{:?}",
            parse_markdown("<details>\n<summary>标题</summary>\n</details>")
        );
        assert!(!rendered.contains('<'), "泄漏了裸标签：{rendered}");
        // 行内嵌的容器标签只剥标签、保留文字。
        assert_eq!(
            parse_markdown("<div>一段话</div>"),
            vec![MarkdownBlock::Paragraph("一段话".to_string())]
        );
        // `<br>` 之类的行内标签同样不会出现在正文里。
        assert_eq!(
            parse_markdown("上一行<br>下一行"),
            vec![MarkdownBlock::Paragraph("上一行下一行".to_string())]
        );
        // 引用块里的 `<summary>` 也降级成小标题。
        assert_eq!(
            parse_markdown("> <summary>引用里的标题</summary>"),
            vec![MarkdownBlock::Summary("引用里的标题".to_string())]
        );
    }

    #[test]
    fn markdown_parser_reads_gfm_tables() {
        let blocks = parse_markdown(
            "| 权限 | 说明 |\n| --- | --- |\n| 读取 | 读授权目录 |\n| 写入 | 写授权目录 |\n",
        );
        assert_eq!(
            blocks,
            vec![MarkdownBlock::Table {
                header: vec!["权限".to_string(), "说明".to_string()],
                align: vec![Align::Left, Align::Left],
                rows: vec![
                    vec!["读取".to_string(), "读授权目录".to_string()],
                    vec!["写入".to_string(), "写授权目录".to_string()],
                ],
            }]
        );
        // 表格之后紧跟的普通段落照旧解析，不会被吃进表格。
        assert_eq!(
            parse_markdown("| a |\n| --- |\n| 1 |\n\n正文"),
            vec![
                MarkdownBlock::Table {
                    header: vec!["a".to_string()],
                    align: vec![Align::Left],
                    rows: vec![vec!["1".to_string()]],
                },
                MarkdownBlock::Paragraph("正文".to_string()),
            ]
        );
    }

    #[test]
    fn markdown_table_reads_column_alignment_markers() {
        let blocks = parse_markdown("| 左 | 中 | 右 |\n| :--- | :---: | ---: |\n| 1 | 2 | 3 |\n");
        assert_eq!(
            blocks,
            vec![MarkdownBlock::Table {
                header: vec!["左".to_string(), "中".to_string(), "右".to_string()],
                align: vec![Align::Left, Align::Center, Align::Right],
                rows: vec![vec!["1".to_string(), "2".to_string(), "3".to_string()]],
            }]
        );
    }

    #[test]
    fn markdown_table_pads_and_truncates_ragged_rows() {
        // 数据行少一格补空、多一格丢弃：渲染时列数恒定，不会被撑歪。
        assert_eq!(
            parse_markdown("| a | b |\n| --- | --- |\n| 只有一列 |\n| 一 | 二 | 多余的第三列 |\n"),
            vec![MarkdownBlock::Table {
                header: vec!["a".to_string(), "b".to_string()],
                align: vec![Align::Left, Align::Left],
                rows: vec![
                    vec!["只有一列".to_string(), String::new()],
                    vec!["一".to_string(), "二".to_string()],
                ],
            }]
        );
    }

    #[test]
    fn pipe_starting_paragraphs_are_not_mistaken_for_tables() {
        // 下一行不是分隔行（或列数对不上）时，以 `|` 开头的行仍是普通段落。
        assert_eq!(
            parse_markdown("| 这只是一句话\n| 后面还有一行"),
            vec![MarkdownBlock::Paragraph(
                "| 这只是一句话 | 后面还有一行".to_string()
            )]
        );
        assert_eq!(
            parse_markdown("| 单列 |\n| --- | --- |\n正文"),
            vec![MarkdownBlock::Paragraph(
                "| 单列 | | --- | --- | 正文".to_string()
            ),]
        );
        // 分隔行里没有 `-` 也不算表格。
        assert_eq!(
            parse_markdown("| a |\n| : |\n"),
            vec![MarkdownBlock::Paragraph("| a | | : |".to_string())]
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

    #[test]
    fn legacy_icon_aliases_stay_compatible() {
        // 历史白名单里的名字必须逐个保持不变（含两个语义别名）。
        let legacy = [
            ("book-open", IconName::BookOpen),
            ("book", IconName::Book),
            ("code", IconName::Code),
            ("terminal", IconName::SquareTerminal),
            ("file-text", IconName::FileText),
            ("notebook", IconName::NotebookPen),
            ("bot", IconName::Bot),
            ("scroll-text", IconName::ScrollText),
            ("sparkles", IconName::Sparkles),
            ("database", IconName::Database),
            ("globe", IconName::Globe),
            ("image", IconName::Image),
            ("music", IconName::Music),
            ("settings", IconName::Settings),
            ("search", IconName::Search),
            ("star", IconName::Star),
            ("wrench", IconName::Wrench),
            ("triangle-alert", IconName::TriangleAlert),
            ("circle-check", IconName::CircleCheck),
            ("clock", IconName::Clock),
            ("folder", IconName::Folder),
            ("folder-open", IconName::FolderOpen),
            ("cpu", IconName::Cpu),
            ("layers", IconName::Layers),
            ("bell", IconName::Bell),
            ("palette", IconName::Palette),
            ("user", IconName::User),
        ];
        for (name, expected) in legacy {
            assert_eq!(icon_for_name(name), expected, "{name} 必须保持历史映射");
        }
    }

    #[test]
    fn lucide_names_resolve_without_puzzle_fallback() {
        let lucide = [
            "plus",
            "x",
            "send",
            "save",
            "refresh-cw",
            "rotate-ccw",
            "eraser",
            "history",
            "download",
            "message-square",
            "package-plus",
            "layout-dashboard",
            "archive-restore",
            "trash-2",
            "git-branch",
            "terminal",
            "notebook",
        ];
        for name in lucide {
            assert_ne!(
                icon_for_name(name),
                IconName::Puzzle,
                "{name} 必须命中真实 Lucide 图标"
            );
        }
    }

    #[test]
    fn every_generated_icon_name_resolves() {
        assert!(!IconName::ALL.is_empty());
        for icon in IconName::ALL {
            // `puzzle` 本身就是兜底图标，命中的就是它。
            if *icon == IconName::Puzzle {
                continue;
            }
            let name = kebab_case(&format!("{icon:?}"));
            assert_ne!(
                icon_for_name(&name),
                IconName::Puzzle,
                "{name}（来自 {icon:?}）必须命中图标"
            );
        }
    }

    #[test]
    fn kebab_case_splits_camel_and_digit_boundaries() {
        assert_eq!(kebab_case("RefreshCw"), "refresh-cw");
        assert_eq!(kebab_case("RotateCcw"), "rotate-ccw");
        assert_eq!(kebab_case("Trash2"), "trash-2");
        assert_eq!(kebab_case("PackagePlus"), "package-plus");
        assert_eq!(kebab_case("X"), "x");
        assert_eq!(kebab_case("UserRoundCheck"), "user-round-check");
    }

    #[test]
    fn only_topmost_open_modal_is_selected() {
        let modal = |id: &str, open: bool| ViewNode::Modal {
            id: id.to_string(),
            open,
            title: id.to_string(),
            child: Box::new(ViewNode::text("正文")),
        };
        let tree = ViewNode::vstack(vec![
            modal("first", true),
            ViewNode::Card {
                title: None,
                child: Box::new(ViewNode::Split {
                    id: None,
                    direction: SplitDirection::Vertical,
                    resizable: false,
                    first: Box::new(modal("second", true)),
                    second: Box::new(modal("nested-closing", false)),
                    fill: false,
                    ratio: 0.5,
                }),
            },
            // 关闭的 Modal 不算最顶层。
            modal("closed", false),
        ]);

        let layer = ModalLayer::default();
        layer.select(&tree);
        assert!(!layer.is_topmost("first"), "先出现的弹窗必须被压制");
        assert!(layer.is_topmost("second"), "最后一个 open Modal 才生效");
        assert!(
            !layer.is_topmost("closed"),
            "未打开的 Modal 不参与最顶层选择"
        );

        let empty = ViewNode::vstack(vec![ViewNode::text("无弹窗")]);
        let layer = ModalLayer::default();
        layer.select(&empty);
        assert!(layer.is_topmost("anything"), "无弹窗时保持宽松");
    }

    #[test]
    fn nested_open_modal_keeps_the_outermost_dialog_visible() {
        let modal = |id: &str, open: bool, child: ViewNode| ViewNode::Modal {
            id: id.to_string(),
            open,
            title: id.to_string(),
            child: Box::new(child),
        };
        // 内层弹窗渲染在父弹窗卡片内部：若把内层选成 topmost，父弹窗会被
        // 压制，整棵子树无处可画（整页空白）。选择必须停在最外层。
        let tree = ViewNode::vstack(vec![modal(
            "outer",
            true,
            modal("inner", true, ViewNode::text("内层正文")),
        )]);

        assert_eq!(topmost_open_modal(&tree).as_deref(), Some("outer"));
        let layer = ModalLayer::default();
        layer.select(&tree);
        assert!(layer.is_topmost("outer"), "父弹窗必须仍然渲染");
        assert!(!layer.is_topmost("inner"), "内层弹窗不能顶掉承载它的父弹窗");
    }

    #[test]
    fn closed_parent_modal_hides_its_child_modal() {
        let modal = |id: &str, open: bool, child: ViewNode| ViewNode::Modal {
            id: id.to_string(),
            open,
            title: id.to_string(),
            child: Box::new(child),
        };
        // 关闭的父弹窗整棵子树都不挂载：里面的 open 子弹窗不该被选中，
        // 更不能顶掉页面上真正可见的弹窗。
        let tree = ViewNode::vstack(vec![
            ViewNode::Card {
                title: None,
                child: Box::new(modal(
                    "parent",
                    false,
                    modal("child", true, ViewNode::text("内层正文")),
                )),
            },
            modal("visible", true, ViewNode::text("页面正文")),
        ]);
        assert_eq!(topmost_open_modal(&tree).as_deref(), Some("visible"));
        let layer = ModalLayer::default();
        layer.select(&tree);
        assert!(
            !layer.is_topmost("child"),
            "关闭父弹窗里的子弹窗不可见，不能成为顶层弹窗"
        );
        assert!(layer.is_topmost("visible"));
    }

    #[test]
    fn unmounted_subtrees_do_not_supply_the_topmost_modal() {
        let modal = |id: &str| ViewNode::Modal {
            id: id.to_string(),
            open: true,
            title: id.to_string(),
            child: Box::new(ViewNode::text("正文")),
        };
        let tree = ViewNode::vstack(vec![
            // 渐出 / 已卸载的 Presence：内容不在树上。
            ViewNode::Presence {
                id: "hidden".to_string(),
                visible: false,
                child: Box::new(modal("presence-hidden")),
            },
            ViewNode::Accordion {
                id: "accordion".to_string(),
                items: vec![
                    AccordionItem {
                        id: "collapsed".to_string(),
                        title: "折叠".to_string(),
                        expanded: false,
                        content: Box::new(modal("accordion-collapsed")),
                    },
                    AccordionItem {
                        id: "expanded".to_string(),
                        title: "展开".to_string(),
                        expanded: true,
                        content: Box::new(modal("accordion-expanded")),
                    },
                ],
            },
        ]);

        assert_eq!(
            topmost_open_modal(&tree).as_deref(),
            Some("accordion-expanded"),
            "只有真正可见的子树参与最顶层选择"
        );
        let layer = ModalLayer::default();
        layer.select(&tree);
        assert!(!layer.is_topmost("presence-hidden"));
        assert!(!layer.is_topmost("accordion-collapsed"));
        assert!(layer.is_topmost("accordion-expanded"));
    }

    #[test]
    fn sidebar_and_content_share_one_pinned_topmost_modal() {
        let modal = |id: &str| ViewNode::Modal {
            id: id.to_string(),
            open: true,
            title: id.to_string(),
            child: Box::new(ViewNode::text("正文")),
        };
        // `Page` 被拆成侧栏与主内容两次渲染；整份视图里 content 的弹窗更靠后。
        let page = ViewNode::Page {
            sidebar: Some(Box::new(ViewNode::vstack(vec![modal("sidebar")]))),
            shortcuts: Vec::new(),
            drop_target: None,
            fill_viewport: false,
            padding: None,
            sidebar_width: None,
            content: Box::new(ViewNode::vstack(vec![modal("content")])),
        };
        let layer = ModalLayer::default();
        layer.pin(topmost_open_modal(&page));

        // 主卡片那一次 `render_view` 只看到 content 子树，不能再自己重选。
        layer.select(&ViewNode::vstack(vec![modal("content")]));
        assert!(layer.is_topmost("content"), "页面级选择结果必须胜出");
        // 侧栏那一次 `render_view` 只看到 sidebar 子树。
        layer.select(&ViewNode::vstack(vec![modal("sidebar")]));
        assert!(
            !layer.is_topmost("sidebar"),
            "侧栏不能自己另开一个弹窗（否则出现两个遮罩）"
        );
    }

    #[test]
    fn digit_heavy_lucide_names_resolve_through_aliases() {
        // `kebab_case` 会把 `Grid2x2` 拆成 `grid-2x-2`、`ArrowDown01` 拆成
        // `arrow-down-01`，这些 Lucide 原名只能靠别名表补回。
        let pairs = [
            ("grid-2x2", "Grid2x2"),
            ("grid-2x2-check", "Grid2x2Check"),
            ("grid-2x2-plus", "Grid2x2Plus"),
            ("grid-2x2-x", "Grid2x2X"),
            ("grid-3x2", "Grid3x2"),
            ("grid-3x3", "Grid3x3"),
            ("arrow-down-0-1", "ArrowDown01"),
            ("arrow-down-1-0", "ArrowDown10"),
            ("arrow-up-0-1", "ArrowUp01"),
            ("arrow-up-1-0", "ArrowUp10"),
            ("arrow-down-a-z", "ArrowDownAZ"),
            ("arrow-down-z-a", "ArrowDownZA"),
            ("arrow-up-a-z", "ArrowUpAZ"),
            ("arrow-up-z-a", "ArrowUpZA"),
        ];
        for (name, variant) in pairs {
            let icon = IconName::ALL
                .iter()
                .find(|icon| format!("{icon:?}") == variant)
                .copied()
                .unwrap_or_else(|| panic!("图标目录里没有 {variant}"));
            assert_ne!(
                kebab_case(&format!("{icon:?}")),
                name,
                "{name} 本来拼不回来，必须靠别名表"
            );
            assert_eq!(icon_for_name(name), icon, "{name} 必须命中 {variant}");
        }
    }

    #[test]
    fn presence_keeps_mounted_through_fade_out_then_recycles() {
        let mut state = PluginViewState::new();
        let start = Instant::now();

        // 首次出现：按当前可见性静止落位，不播入场。
        state.begin_frame();
        let visible = state.presence_frame("plugin-node:panel", true, true, start);
        assert!(visible.mounted);
        assert!(!visible.running, "静止态不应请求动画帧");
        assert_eq!(visible.progress, 1.0);
        state.end_frame();
        assert_eq!(state.presence_count(), 1);

        // 翻成不可见：立刻开始渐出，渐出期间必须保持挂载。
        state.begin_frame();
        let closing = state.presence_frame("plugin-node:panel", false, true, start);
        assert!(closing.mounted, "渐出未播完不能卸载");
        assert!(closing.running, "渐出进行中必须请求下一帧");

        // 中途采样：透明度介于 0 与 1 之间。
        let middle = start + Duration::from_millis(80);
        state.begin_frame();
        let midway = state.presence_frame("plugin-node:panel", false, true, middle);
        assert!(midway.mounted);
        assert!(
            midway.progress > 0.0 && midway.progress < 1.0,
            "中途进度应在 (0, 1) 之间，实际 {}",
            midway.progress
        );

        // 播完：卸载且不再请求帧（空闲零 CPU）。
        let finished = start + Duration::from_millis(400);
        state.begin_frame();
        let settled = state.presence_frame("plugin-node:panel", false, true, finished);
        assert!(!settled.mounted, "渐出播完必须卸载");
        assert!(!settled.running, "播完不应再请求帧");
        assert_eq!(settled.progress, 0.0);
        state.end_frame();
        assert_eq!(state.presence_count(), 1, "节点还在树里，状态先保留");

        // 节点从视图树里消失：下一帧结算时回收。
        state.begin_frame();
        state.end_frame();
        assert_eq!(state.presence_count(), 0, "消失节点的状态必须回收");
    }

    #[test]
    fn presence_reverses_without_jumping_when_reopened_midway() {
        let mut state = PluginViewState::new();
        let start = Instant::now();
        state.begin_frame();
        let _ = state.presence_frame("n", true, true, start);
        state.end_frame();

        // 开始渐出，80ms 后又被要求可见：从当前进度折返，不闪回 1.0。
        state.begin_frame();
        let _ = state.presence_frame("n", false, true, start);
        state.end_frame();
        let middle = start + Duration::from_millis(80);
        state.begin_frame();
        let reopened = state.presence_frame("n", true, true, middle);
        assert!(reopened.progress < 1.0, "折返必须从采样值起跑");
        assert!(reopened.mounted);
        state.end_frame();
    }

    #[test]
    fn presence_reduce_motion_switches_instantly() {
        let mut state = PluginViewState::new();
        let now = Instant::now();
        state.begin_frame();
        let _ = state.presence_frame("n", true, false, now);
        state.end_frame();

        state.begin_frame();
        let closed = state.presence_frame("n", false, false, now);
        assert!(!closed.mounted, "reduce_motion 下必须瞬切卸载");
        assert!(!closed.running, "reduce_motion 下不请求任何帧");
        state.end_frame();
    }

    #[test]
    fn transition_generation_only_bumps_when_the_key_changes() {
        let mut state = PluginViewState::new();
        let first = state.transition_generation("/0", "page-a");
        state.begin_frame();
        let again = state.transition_generation("/0", "page-a");
        assert_eq!(first, again, "同一个 key 不能重播入场");
        state.end_frame();

        // key 变化 → 代次自增，入场重新起跑。
        state.begin_frame();
        let next = state.transition_generation("/0", "page-b");
        assert_ne!(next, first, "key 变化必须换 ElementId 以重播动画");
        state.end_frame();
        assert_eq!(state.transition_count(), 1);

        // 位置从视图树消失 → 回收；再出现时是新的代次。
        state.begin_frame();
        state.end_frame();
        assert_eq!(state.transition_count(), 0);
        let reborn = state.transition_generation("/0", "page-b");
        assert_ne!(reborn, next);
    }

    #[test]
    fn view_state_clears_on_plugin_teardown() {
        let mut state = PluginViewState::new();
        let now = Instant::now();
        state.begin_frame();
        let _ = state.presence_frame("a", true, true, now);
        let _ = state.transition_generation("/0", "k");
        state.end_frame();
        assert_eq!(state.presence_count(), 1);
        assert_eq!(state.transition_count(), 1);

        state.clear();
        assert_eq!(state.presence_count(), 0, "停用/卸载后不能留下游魂状态");
        assert_eq!(state.transition_count(), 0);

        // 清理后重新出现：按初始可见性落位，不续用旧进度。
        state.begin_frame();
        let fresh = state.presence_frame("a", false, true, now);
        assert!(!fresh.mounted);
        assert!(!fresh.running);
        state.end_frame();
    }

    #[test]
    fn transition_kind_maps_to_motion_primitives() {
        assert_eq!(motion_direction(TransitionKind::Fade), None);
        assert_eq!(
            motion_direction(TransitionKind::Up),
            Some(MotionDirection::Up)
        );
        assert_eq!(
            motion_direction(TransitionKind::Forward),
            Some(MotionDirection::Forward)
        );
        assert_eq!(
            motion_direction(TransitionKind::Backward),
            Some(MotionDirection::Backward)
        );
    }

    #[test]
    fn grid_slots_pad_incomplete_rows() {
        // 列数必须是整数倍，最后一行才不会被 flex 拉伸错位。
        assert_eq!(grid_slots(0, 3), 0);
        assert_eq!(grid_slots(1, 3), 3);
        assert_eq!(grid_slots(3, 3), 3);
        assert_eq!(grid_slots(4, 3), 6);
        assert_eq!(grid_slots(7, 2), 8);
        // 列数为 0 时按 1 列兜底（协议层会拒绝，这里防御性处理）。
        assert_eq!(grid_slots(5, 0), 5);
    }

    #[test]
    fn alert_tone_maps_to_semantic_variants() {
        assert_eq!(alert_variant(ColorToken::Success), AlertVariant::Success);
        assert_eq!(alert_variant(ColorToken::Warning), AlertVariant::Warning);
        assert_eq!(alert_variant(ColorToken::Danger), AlertVariant::Error);
        // 其余强调色统一按 info 呈现，颜色依旧来自主题。
        for tone in [
            ColorToken::Foreground,
            ColorToken::Muted,
            ColorToken::Primary,
            ColorToken::Accent,
            ColorToken::Border,
            ColorToken::Surface,
        ] {
            assert_eq!(alert_variant(tone), AlertVariant::Info);
        }
    }

    #[test]
    fn control_size_height_matches_button_render() {
        // 契约（docs/18 §3.1）：`ControlSize::height()` 必须等于渲染层实际
        // 使用的 gpui 尺寸档与高度。gpui-component 0.11 的按钮实测值：
        // Small = 24px、Medium = 32px、Large = 32px（只放大内边距）。
        for (size, expected_kit, expected_px) in [
            (ControlSize::Sm, KitSize::Small, 24.0),
            (ControlSize::Md, KitSize::Medium, 32.0),
            (ControlSize::Lg, KitSize::Large, 32.0),
        ] {
            let (kit, rendered_px) = button_size_for(size);
            assert_eq!(kit, expected_kit, "{size:?} 的 gpui 尺寸档漂移");
            assert_eq!(rendered_px, expected_px, "{size:?} 的实测高度漂移");
            assert_eq!(
                size.height(),
                rendered_px,
                "{size:?} 的 height() 与渲染层映射不一致"
            );
        }

        // 渲染按钮必须走这张表，不能退回各写一套 `.small()` / `.large()`。
        let production = include_str!("renderer.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap_or_default();
        let button_arm = production
            .split("ViewNode::Button {")
            .nth(1)
            .and_then(|rest| rest.split("ViewNode::Input {").next())
            .unwrap_or_default();
        assert!(
            button_arm.contains("button_size_for(*size)"),
            "Button 渲染必须使用统一的 ControlSize 映射表"
        );
        assert!(
            button_arm.contains(".with_size(kit_size)"),
            "Button 渲染必须应用映射表给出的尺寸档"
        );
    }

    fn visible_mapped_texts(block: &MappedBlock) -> Vec<MappedText> {
        let mut out = Vec::new();
        let mut push_inline = |text: &MappedText| {
            for span in parse_inline_mapped(text) {
                out.push(span.text);
            }
        };
        match block {
            MappedBlock::Heading { text, .. } | MappedBlock::Summary(text) => {
                out.push(text.clone());
            }
            MappedBlock::Paragraph(text) | MappedBlock::Bullet(text) => push_inline(text),
            MappedBlock::Ordered { text, .. } => push_inline(text),
            MappedBlock::Quote(lines) => {
                for line in lines {
                    push_inline(line);
                }
            }
            MappedBlock::CodeFence { code, .. } => {
                out.push(truncate_mapped_lines(code, MAX_MARKDOWN_CODE_LINES));
            }
            MappedBlock::Table { header, rows, .. } => {
                for cell in header {
                    push_inline(cell);
                }
                for row in rows {
                    for cell in row {
                        push_inline(cell);
                    }
                }
            }
            MappedBlock::Rule => {}
        }
        out
    }

    fn highlighted_markdown_segments(
        markdown: &str,
        ranges: &[Range<usize>],
        active: Option<usize>,
    ) -> Vec<(String, Option<MarkdownMatchKind>)> {
        let mut segments = Vec::new();
        for block in parse_markdown_mapped(markdown) {
            for text in visible_mapped_texts(&block) {
                for (range, kind) in highlight_segments_mapped(&text, ranges, active) {
                    segments.push((text.text[range].to_string(), kind));
                }
            }
        }
        segments
    }

    fn range_of(source: &str, needle: &str) -> Range<usize> {
        let start = source
            .find(needle)
            .unwrap_or_else(|| panic!("测试文本必须包含命中词：{needle}"));
        start..(start + needle.len())
    }

    #[test]
    fn markdown_highlight_maps_plain_text_matches_active_and_normal() {
        let source = "hello world";
        let range = range_of(source, "world");
        assert_eq!(
            highlighted_markdown_segments(source, std::slice::from_ref(&range), Some(0)),
            vec![
                ("hello ".to_string(), None),
                ("world".to_string(), Some(MarkdownMatchKind::Active)),
            ]
        );
        assert_eq!(
            highlighted_markdown_segments(source, std::slice::from_ref(&range), None),
            vec![
                ("hello ".to_string(), None),
                ("world".to_string(), Some(MarkdownMatchKind::Inactive)),
            ]
        );
    }

    #[test]
    fn markdown_highlight_maps_heading_emphasis_and_multiline_offsets() {
        let source = "# Title here\n\nSome **bold** text\nand next line";
        let title = range_of(source, "Title");
        assert_eq!(
            highlighted_markdown_segments(source, &[title], Some(0)),
            vec![
                ("Title".to_string(), Some(MarkdownMatchKind::Active)),
                (" here".to_string(), None),
                ("Some ".to_string(), None),
                ("bold".to_string(), None),
                (" text and next line".to_string(), None),
            ]
        );

        // 强调标记不显示也不高亮；命中 `bold` 或连标记一起命中都只高亮可见文字。
        let bold = range_of(source, "bold");
        let expected_bold = vec![
            ("Title here".to_string(), None),
            ("Some ".to_string(), None),
            ("bold".to_string(), Some(MarkdownMatchKind::Active)),
            (" text and next line".to_string(), None),
        ];
        assert_eq!(
            highlighted_markdown_segments(source, &[bold], Some(0)),
            expected_bold
        );
        let with_markers = range_of(source, "**bold**");
        assert_eq!(
            highlighted_markdown_segments(source, &[with_markers], Some(0)),
            expected_bold
        );

        // 跨行命中：段落合并时插入的空格映射到原文换行字节，仍落在高亮里。
        let text_start = source
            .find("text")
            .unwrap_or_else(|| panic!("测试文本必须包含 text"));
        let next_start = source
            .find("next")
            .unwrap_or_else(|| panic!("测试文本必须包含 next"));
        let multiline = text_start..(next_start + 4);
        assert_eq!(
            highlighted_markdown_segments(source, &[multiline], Some(0)),
            vec![
                ("Title here".to_string(), None),
                ("Some ".to_string(), None),
                ("bold".to_string(), None),
                (" ".to_string(), None),
                ("text and next".to_string(), Some(MarkdownMatchKind::Active)),
                (" line".to_string(), None),
            ]
        );
    }

    #[test]
    fn markdown_highlight_distinguishes_active_and_normal_styles() {
        let source = "alpha beta alpha";
        let ranges = vec![range_of(source, "alpha"), {
            let start = source
                .rfind("alpha")
                .unwrap_or_else(|| panic!("测试文本必须包含第二个 alpha"));
            start..(start + 5)
        }];
        assert_eq!(
            highlighted_markdown_segments(source, &ranges, Some(1)),
            vec![
                ("alpha".to_string(), Some(MarkdownMatchKind::Inactive)),
                (" beta ".to_string(), None),
                ("alpha".to_string(), Some(MarkdownMatchKind::Active)),
            ]
        );

        let inactive_bg = gpui_kit::hsla(0.15, 0.8, 0.5, 0.4);
        let active_bg = gpui_kit::hsla(0.05, 0.9, 0.5, 0.6);
        let mapped = MappedText::from_slice(source, 0..source.len());
        let highlight = MarkdownFindHighlight {
            ranges: &ranges,
            active: Some(1),
            style: MarkdownHighlightStyle {
                inactive_bg,
                active_bg,
            },
        };
        let styles = highlight_styles(&mapped, &highlight);
        assert_eq!(styles.len(), 2);
        assert_eq!(styles[0].0, ranges[0]);
        assert_eq!(styles[0].1.background_color, Some(inactive_bg));
        assert_eq!(styles[1].0, ranges[1]);
        assert_eq!(styles[1].1.background_color, Some(active_bg));
    }

    #[test]
    fn markdown_highlight_without_matches_keeps_plain_rendering() {
        let source = "plain **bold** and *italic* and `code`";
        assert_eq!(
            highlighted_markdown_segments(source, &[], None),
            vec![
                ("plain ".to_string(), None),
                ("bold".to_string(), None),
                (" and ".to_string(), None),
                ("italic".to_string(), None),
                (" and ".to_string(), None),
                ("code".to_string(), None),
            ]
        );
        let mapped = MappedText::from_slice(source, 0..source.len());
        let highlight = MarkdownFindHighlight {
            ranges: &[],
            active: None,
            style: MarkdownHighlightStyle {
                inactive_bg: gpui_kit::hsla(0.15, 0.8, 0.5, 0.4),
                active_bg: gpui_kit::hsla(0.05, 0.9, 0.5, 0.6),
            },
        };
        assert!(highlight_styles(&mapped, &highlight).is_empty());
        // 纯解析路径输出保持不变（映射解析转换回 MarkdownBlock 与旧测试一致）。
        assert_eq!(
            parse_markdown("前 **粗** 后"),
            vec![MarkdownBlock::Paragraph("前 **粗** 后".to_string())]
        );
    }

    #[test]
    fn markdown_highlight_ignores_out_of_range_ranges() {
        let source = "中文 test";
        let beyond = source.len() + 10;
        let empty = 3..3;
        assert_eq!(
            highlighted_markdown_segments(source, &[empty, beyond..(beyond + 10)], Some(0),),
            vec![(source.to_string(), None)]
        );
        // 落在多字节字符中间的范围不切开字符、不产生高亮。
        let mid_char = 1..2;
        assert_eq!(
            highlighted_markdown_segments(source, std::slice::from_ref(&mid_char), Some(0)),
            vec![(source.to_string(), None)]
        );
        let test = range_of(source, "test");
        assert_eq!(
            highlighted_markdown_segments(source, std::slice::from_ref(&test), Some(0)),
            vec![
                ("中文 ".to_string(), None),
                ("test".to_string(), Some(MarkdownMatchKind::Active)),
            ]
        );
    }

    #[test]
    fn markdown_highlight_maps_quotes_lists_tables_and_code_fences() {
        let source = "> quote hit\n\n- list hit\n\n1. ordered hit\n\n| A | B |\n| --- | --- |\n| row hit | end |\n\n```rust\nlet hit = 1;\n```";
        let quote = range_of(source, "quote hit");
        let segments = highlighted_markdown_segments(source, &[quote], Some(0));
        assert!(segments.contains(&("quote hit".to_string(), Some(MarkdownMatchKind::Active))));

        let list = range_of(source, "list hit");
        let segments = highlighted_markdown_segments(source, &[list], Some(0));
        assert!(segments.contains(&("list hit".to_string(), Some(MarkdownMatchKind::Active))));

        let ordered = range_of(source, "ordered hit");
        let segments = highlighted_markdown_segments(source, &[ordered], Some(0));
        assert!(segments.contains(&("ordered hit".to_string(), Some(MarkdownMatchKind::Active))));

        let row = range_of(source, "row hit");
        let segments = highlighted_markdown_segments(source, &[row], Some(0));
        assert!(segments.contains(&("row hit".to_string(), Some(MarkdownMatchKind::Active))));

        let code = range_of(source, "hit = 1");
        let segments = highlighted_markdown_segments(source, &[code], Some(0));
        assert!(segments.contains(&("hit = 1".to_string(), Some(MarkdownMatchKind::Active))));
    }
}
