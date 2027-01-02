//! 设置模式：左侧「设置」侧栏 + 右侧 `SettingPage` 内容卡片。
//!
//! 结构对应 `docs/01-ARCHITECTURE-AND-DESIGN-SPEC.md`：
//!
//! - [`settings_view`]：设置总入口，持有搜索输入框、各设置页的控件状态与写盘逻辑；
//! - [`appearance_page`]：外观面板（颜色模式三连预览卡 / 主题预设 /
//!   强调色 / 前背景色 / 字体 / 高级毛玻璃区）；
//! - [`chat_page`]：「对话」子页（对话宽度、思维链与工具默认展开）；
//! - [`agents_page`]：「Agents」子页（55 个内置预设的真实检测 / 搜索 / 筛选、
//!   默认选择、启用开关与自定义 Agent）；
//! - [`layout_page`]：「布局与标签页」子页；
//! - [`mcp_page`]：「MCP 服务器」子页（stdio / http / sse 服务器的增删改与启停）；
//! - [`shortcuts_page`]：「快捷键」子页（数据来自 [`crate::shortcuts::SHORTCUT_SPECS`]）；
//! - [`workflows_page`]：「工作流」子页（内置模板 / 自定义步骤 / 当前工作流选择）；
//! - [`about_page`]：独立关于页（版本、构建架构、检查更新、复制诊断信息）；
//! - [`config_io_page`]：「配置导入导出」子页（路径 / 访达定位 / 复制 JSON / 校验并导入）；
//! - [`reset_page`]：「重置与清理」子页（分级重置 + 残留备份清理）。
//!
//! 左侧侧栏的搜索框与分组导航由 [`crate::shell::sidebar`] 渲染，本模块只提供
//! 数据（分组、标题、关键词、过滤结果）。

pub mod about_page;
pub mod agents_page;
pub mod appearance_page;
pub mod chat_page;
pub mod config_io_page;
pub mod general_page;
pub mod layout_page;
pub mod mcp_page;
pub mod notification_page;
pub mod reset_page;
pub mod settings_view;
pub mod shortcuts_page;
pub mod workflows_page;

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    box_shadow, h_flex,
    tab::{Tab, TabBar},
    v_flex, ActiveTheme as _, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::AppearanceSettings;

use crate::app_state::AppState;
use crate::plugins::pages::PluginSummary;
use crate::theme_bridge::{
    CAPTION_FONT_SIZE, CODE_LINE_HEIGHT, HEADING_FONT_SIZE, SMALL_FONT_SIZE, TITLE_FONT_SIZE,
    UI_LINE_HEIGHT, WEIGHT_NORMAL, WEIGHT_SEMIBOLD,
};

/// 设置页拖动「侧栏宽度」滑块时的跨视图回调。
///
/// 由 `ShellView` 提供：它会把侧栏的动画状态**立即**落到新宽度（拖动过程不
/// 插值，避免滑块与侧栏脱节），同时写 `AppState`（内部防抖落盘）。
pub type SidebarWidthHandler = Rc<dyn Fn(f32, &mut Window, &mut App)>;

/// 设置页内容列最大宽度（对齐 Kettu `.kettu-settings__body` `max-width: 640px`）。
pub(crate) const SETTINGS_PAGE_MAX_WIDTH: Pixels = px(640.);
/// 设置页左右页边距（对齐 Kettu `padding: 40px 32px 48px`）。
pub(crate) const SETTINGS_PAGE_PADDING_X: Pixels = px(32.);
/// 设置页顶部页边距。
pub(crate) const SETTINGS_PAGE_PADDING_TOP: Pixels = px(32.);
/// 设置页底部页边距。
pub(crate) const SETTINGS_PAGE_PADDING_BOTTOM: Pixels = px(48.);
/// 设置页各分组卡片之间的垂直间距。
pub(crate) const SETTINGS_PAGE_GAP: Pixels = px(20.);
/// 设置页顶部标题区与第一张卡片之间的间距。
pub(crate) const SETTINGS_SECTION_HEADER_BOTTOM: Pixels = px(20.);
/// 设置分组卡片的圆角（对齐 Kettu `--radius-card` = 12px）。
pub(crate) const SETTINGS_GROUP_RADIUS: Pixels = px(12.);

/// 设置分组卡片背景色（对齐 Kettu `--card`）。
pub(crate) fn settings_card_bg(cx: &App) -> Hsla {
    let theme = cx.theme();
    if theme.mode.is_dark() {
        gpui::rgb(0x1c1c1f).into()
    } else {
        theme.background
    }
}

/// 设置分组卡片双层柔影（对齐 Kettu `--card-shadow`）。
pub(crate) fn settings_card_shadow(is_dark: bool) -> Vec<BoxShadow> {
    if is_dark {
        vec![
            box_shadow(0., 2., 6., 0., black().opacity(0.28)),
            box_shadow(0., 1., 2., 0., black().opacity(0.22)),
        ]
    } else {
        vec![
            box_shadow(0., 2., 8., 0., black().opacity(0.05)),
            box_shadow(0., 1., 2., 0., black().opacity(0.04)),
        ]
    }
}

/// Kettu 设置页页面标题字号（`--text-title`）。
pub(crate) const SETTINGS_TITLE_FONT_SIZE: f32 = TITLE_FONT_SIZE;
/// Kettu 设置页页面标题行高（`--line-height-title`）。
pub(crate) const SETTINGS_TITLE_LINE_HEIGHT: f32 = TITLE_FONT_SIZE * 1.2;
/// Kettu 设置页区块标题字号（`--text-heading`）。
pub(crate) const SETTINGS_HEADING_FONT_SIZE: f32 = HEADING_FONT_SIZE;
/// Kettu 设置页区块标题行高（`--line-height-heading`）。
pub(crate) const SETTINGS_HEADING_LINE_HEIGHT: f32 = HEADING_FONT_SIZE * UI_LINE_HEIGHT;
/// Kettu 设置页行标签字号（`--text-row` / `--ui-size`）。
pub(crate) const SETTINGS_ROW_FONT_SIZE: f32 = 13.0;
/// Kettu 设置页行标签行高（`--text-row--line-height`）。
pub(crate) const SETTINGS_ROW_LINE_HEIGHT: f32 = 20.0;
/// Kettu 设置页提示 / 说明字号（`--text-small`）。
pub(crate) const SETTINGS_HINT_FONT_SIZE: f32 = SMALL_FONT_SIZE;
/// Kettu 设置页提示行高（`--text-hint--line-height`）。
pub(crate) const SETTINGS_HINT_LINE_HEIGHT: f32 = 18.0;
/// Kettu 设置页说明 / 徽章字号（`--text-caption`）。
pub(crate) const SETTINGS_CAPTION_FONT_SIZE: f32 = CAPTION_FONT_SIZE;
/// Kettu 设置页说明行高（`--text-caption--line-height`）。
pub(crate) const SETTINGS_CAPTION_LINE_HEIGHT: f32 = 16.0;
/// Kettu 设置页代码 / 命令字号（`--code-size`）。
pub(crate) const SETTINGS_CODE_FONT_SIZE: f32 = 12.0;
/// Kettu 设置页代码 / 命令行高（`--line-height-code`）。
pub(crate) const SETTINGS_CODE_LINE_HEIGHT: f32 = SETTINGS_CODE_FONT_SIZE * CODE_LINE_HEIGHT;

/// 把外观设置写回 [`AppState`]（内部防抖落盘），并立即刷新整套界面。
///
/// 这是设置页所有外观字段的唯一收口：
///
/// - 语义 Token 走 [`crate::theme_bridge::apply_component_theme`]，因此所有视图
///   下一帧就会从 `cx.theme()` 读到新颜色；
/// - 拿到 `Window` 时同步窗口毛玻璃材质（开关「左侧栏半透明毛玻璃」必须立即生效）。
pub(crate) fn apply_appearance(
    app_state: &Entity<AppState>,
    appearance: AppearanceSettings,
    window: Option<&mut Window>,
    cx: &mut App,
) {
    let mut appearance = appearance;
    appearance.sanitize();
    app_state.update(cx, |state, cx| {
        state.set_appearance(appearance.clone(), cx);
    });
    crate::theme_bridge::apply_component_theme(&appearance, cx);
    if let Some(window) = window {
        crate::theme_bridge::apply_window_backdrop(window, &appearance);
    }
}

/// 一个设置分组：标题 + 灰色说明 + Kettu 风格圆角卡片内以细分割线隔开的多行设置项。
pub(crate) fn settings_group(
    title: &'static str,
    description: Option<&'static str>,
    rows: Vec<AnyElement>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let is_dark = theme.mode.is_dark();
    let muted_foreground = theme.muted_foreground;
    let border = theme.border;
    let card_bg = settings_card_bg(cx);
    let card_border = border.alpha(if is_dark { 0.55 } else { 0.62 });
    let divider_color = border.alpha(if is_dark { 0.42 } else { 0.48 });
    let row_count = rows.len();

    v_flex()
        .w_full()
        .gap(px(8.))
        .child(
            v_flex()
                .gap(px(2.))
                .px(px(2.))
                .child(
                    div()
                        .text_size(px(SETTINGS_HEADING_FONT_SIZE))
                        .line_height(px(SETTINGS_HEADING_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                        .child(title),
                )
                .when_some(description, |this, description| {
                    this.child(
                        div()
                            .text_size(px(SETTINGS_HINT_FONT_SIZE))
                            .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                            .text_color(muted_foreground)
                            .child(description.to_string()),
                    )
                }),
        )
        .child(
            v_flex()
                .w_full()
                .rounded(SETTINGS_GROUP_RADIUS)
                .bg(card_bg)
                .border_1()
                .border_color(card_border)
                .shadow(settings_card_shadow(is_dark))
                .px(px(16.))
                .children(rows.into_iter().enumerate().map(|(index, row)| {
                    div()
                        .w_full()
                        .min_h(px(40.))
                        .flex()
                        .flex_col()
                        .justify_center()
                        .py(px(11.))
                        .when(index + 1 < row_count, |this| {
                            this.border_b_1().border_color(divider_color)
                        })
                        .child(row)
                })),
        )
        .into_any_element()
}

/// 标准设置行：左列标题 + 灰色说明，右列控件。
pub(crate) fn setting_row(
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    control: AnyElement,
    cx: &App,
) -> AnyElement {
    let muted_foreground = cx.theme().muted_foreground;
    let title: SharedString = title.into();
    let description: SharedString = description.into();

    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap(px(16.))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(SETTINGS_ROW_FONT_SIZE))
                        .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_NORMAL))
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .text_size(px(SETTINGS_HINT_FONT_SIZE))
                        .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                        .text_color(muted_foreground)
                        .child(description.to_string()),
                ),
        )
        .child(div().flex_shrink_0().child(control))
        .into_any_element()
}

/// 控件需要整行展开的设置行（例如颜色模式的三张预览卡）。
pub(crate) fn setting_row_stacked(
    title: &'static str,
    description: &'static str,
    control: AnyElement,
    cx: &App,
) -> AnyElement {
    let muted_foreground = cx.theme().muted_foreground;

    v_flex()
        .w_full()
        .gap(px(8.))
        .child(
            v_flex()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(SETTINGS_ROW_FONT_SIZE))
                        .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_NORMAL))
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .text_size(px(SETTINGS_HINT_FONT_SIZE))
                        .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                        .text_color(muted_foreground)
                        .child(description.to_string()),
                ),
        )
        .child(control)
        .into_any_element()
}

/// 一行中文提示（用于校验错误 / 操作回执）。
pub(crate) fn hint_line(message: impl Into<SharedString>, color: Hsla) -> AnyElement {
    div()
        .text_size(px(SETTINGS_HINT_FONT_SIZE))
        .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
        .text_color(color)
        .child(message.into())
        .into_any_element()
}

/// Kettu / macOS 风格中性分段控制器（浅灰凹槽 + 抬起白底滑块 + 柔影）。
///
/// 直接复用 `gpui-component` 的 `TabBar::segmented()`：
/// - 保留中性灰凹槽 + 白底抬起滑块的 Kettu/macOS 外观（不再用亮蓝胶囊）；
/// - 恢复内置的弹簧滑块平移动画（`spring_move`，中途再点会从当前位置和速度平滑转向）；
/// - 文字保持同一字重避免切换抖动，并原生遵循 `cx.reduce_motion()`。
pub(crate) fn settings_segmented(
    id: &'static str,
    options: Vec<SharedString>,
    selected: usize,
    on_select: impl Fn(usize, &mut Window, &mut App) + 'static,
    _cx: &App,
) -> AnyElement {
    let callback = Rc::new(on_select);
    TabBar::new(id)
        .segmented()
        .small()
        .selected_index(selected)
        .children(options.into_iter().map(|label| Tab::new().label(label)))
        .on_click(move |index: &usize, window, cx| callback(*index, window, cx))
        .into_any_element()
}

/// Kettu `.ui-ss-badge[data-tone='ok']` 圆点状态指示（无胶囊底，6px 语义色圆点 + 正文）。
pub(crate) fn status_dot_badge(
    label: impl Into<SharedString>,
    dot_color: Hsla,
    cx: &App,
) -> AnyElement {
    let text_color = cx.theme().foreground;
    h_flex()
        .items_center()
        .gap(px(6.))
        .child(
            div()
                .size(px(6.))
                .flex_shrink_0()
                .rounded_full()
                .bg(dot_color),
        )
        .child(
            div()
                .text_size(px(SETTINGS_ROW_FONT_SIZE))
                .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                .text_color(text_color)
                .child(label.into()),
        )
        .into_any_element()
}

/// 设置侧栏的分组（对齐 Kettu：客户端偏好 / 智能体与扩展 / 插件 / 数据与关于）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsSection {
    /// 偏好设置：界面与日常交互偏好。
    Preferences,
    /// Agent 与扩展：智能体、MCP 与工作流编排。
    AgentsAndExtensions,
    /// 插件（只有已安装且声明了设置项的插件才有子页；插件本身的管理与市场
    /// 浏览已经搬到独立的一级「插件中心」页面）。
    Plugins,
    /// 数据与关于：配置导入导出、重置清理与版本信息。
    DataAndAbout,
}

impl SettingsSection {
    /// 分组标题（供无障碍标签与单测使用）。
    pub fn title(self) -> &'static str {
        match self {
            Self::Preferences => "偏好设置",
            Self::AgentsAndExtensions => "Agent 与扩展",
            Self::Plugins => "插件",
            Self::DataAndAbout => "数据与关于",
        }
    }

    /// 该分组下的入口，顺序即侧栏顺序。
    ///
    /// 插件分组是**纯动态**的：没有任何插件声明设置项时返回空列表，侧栏会
    /// 自动隐藏整个分组（见 [`crate::shell::sidebar`] 的 `filtered_settings`）。
    /// 插件启停不影响设置入口：禁用后仍可以先改配置再启用。
    pub fn entries(self, plugins: &[PluginSummary]) -> Vec<SettingsEntry> {
        match self {
            Self::Preferences => vec![
                SettingsEntry::General,
                SettingsEntry::Appearance,
                SettingsEntry::LayoutAndTabs,
                SettingsEntry::Chat,
                SettingsEntry::Notifications,
                SettingsEntry::Shortcuts,
            ],
            Self::AgentsAndExtensions => vec![
                SettingsEntry::Agents,
                SettingsEntry::McpServers,
                SettingsEntry::Workflows,
            ],
            Self::Plugins => plugins
                .iter()
                .filter(|plugin| plugin.has_settings)
                .map(|plugin| SettingsEntry::PluginSettings {
                    id: plugin.id.clone(),
                    name: plugin.name.clone(),
                })
                .collect(),
            Self::DataAndAbout => vec![
                SettingsEntry::ConfigImportExport,
                SettingsEntry::ResetAndCleanup,
                SettingsEntry::About,
            ],
        }
    }

    /// 全部分组（侧栏渲染顺序）。
    pub const ALL: [Self; 4] = [
        Self::Preferences,
        Self::AgentsAndExtensions,
        Self::Plugins,
        Self::DataAndAbout,
    ];
}

/// 设置侧栏的全部入口。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SettingsEntry {
    /// 常规。
    General,
    /// 外观（默认选中）。
    #[default]
    Appearance,
    /// 对话（宽度 / 默认展开）。
    Chat,
    /// Agent（默认选择、禁用与自定义）。
    Agents,
    /// MCP 服务器（stdio / http / sse 的增删改与启停）。
    McpServers,
    /// 工作流（内置模板、自定义步骤与当前选择）。
    Workflows,
    /// 通知（Wave 4 接入系统通知）。
    Notifications,
    /// 布局与标签页。
    LayoutAndTabs,
    /// 快捷键。
    Shortcuts,
    /// 关于。
    About,
    /// 某个插件的专属设置子页（参数是插件 id 与展示名）。
    PluginSettings {
        /// 插件 id。
        id: String,
        /// 插件展示名（页面标题与侧栏文案）。
        name: String,
    },
    /// 配置导入导出。
    ConfigImportExport,
    /// 重置与清理。
    ResetAndCleanup,
}

impl SettingsEntry {
    /// 静态入口（不含插件动态子页；单测用来校验分组与标题的完整性）。
    ///
    /// 顺序与侧栏分组一致：偏好设置 6 项 + Agent 与扩展 3 项 + 数据与关于 3 项，
    /// 共 12 个带命令面板入口的设置页。
    #[cfg(test)]
    pub const ALL: [Self; 12] = [
        Self::General,
        Self::Appearance,
        Self::LayoutAndTabs,
        Self::Chat,
        Self::Notifications,
        Self::Shortcuts,
        Self::Agents,
        Self::McpServers,
        Self::Workflows,
        Self::ConfigImportExport,
        Self::ResetAndCleanup,
        Self::About,
    ];

    /// 侧栏导航图标（映射到 Hugeicons，对齐 Kettu 设置侧栏）。
    pub fn icon(&self) -> IconName {
        match self {
            Self::General => IconName::Settings,
            Self::Appearance => IconName::Palette,
            Self::Chat => IconName::MessageCircle,
            Self::Agents => IconName::Sparkles,
            Self::McpServers => IconName::Network,
            Self::Workflows => IconName::Workflow,
            Self::Notifications => IconName::Bell,
            Self::LayoutAndTabs => IconName::PanelLeft,
            Self::Shortcuts => IconName::Keyboard,
            Self::About => IconName::Info,
            Self::PluginSettings { .. } => IconName::Puzzle,
            Self::ConfigImportExport => IconName::ArrowUpDown,
            Self::ResetAndCleanup => IconName::RotateCcw,
        }
    }

    /// 中文标题。
    pub fn title(&self) -> String {
        match self {
            Self::General => "常规".to_string(),
            Self::Appearance => "外观".to_string(),
            Self::Chat => "对话".to_string(),
            Self::Agents => "Agents".to_string(),
            Self::McpServers => "MCP 服务器".to_string(),
            Self::Workflows => "工作流".to_string(),
            Self::Notifications => "通知".to_string(),
            Self::LayoutAndTabs => "布局与标签页".to_string(),
            Self::Shortcuts => "快捷键".to_string(),
            Self::About => "关于".to_string(),
            Self::PluginSettings { name, .. } => name.clone(),
            Self::ConfigImportExport => "配置导入导出".to_string(),
            Self::ResetAndCleanup => "重置与清理".to_string(),
        }
    }

    /// 卡片顶部的副标题说明。
    pub fn page_description(&self) -> String {
        match self {
            Self::General => "启动自启、防休眠、全局热键、窗口与系统权限".to_string(),
            Self::Appearance => "颜色、动态效果、字体与菜单栏图标".to_string(),
            Self::Chat => "发送快捷键、对话宽度、看板联动与消息显示".to_string(),
            Self::Agents => "浏览内置 Agent 预设、检测本机安装、默认选择与自定义 Agent".to_string(),
            Self::McpServers => "配置注入会话的 stdio / http / sse MCP 服务器".to_string(),
            Self::Workflows => "内置模板、自定义步骤与当前工作流".to_string(),
            Self::Notifications => "系统通知、免打扰时段与提示音".to_string(),
            Self::LayoutAndTabs => "侧栏宽度与折叠状态".to_string(),
            Self::Shortcuts => "查看全局快捷键与键位".to_string(),
            Self::About => "版本信息、诊断与更新".to_string(),
            Self::PluginSettings { .. } => "由插件清单声明，改动即时落盘并推送给插件".to_string(),
            Self::ConfigImportExport => "导入或导出当前配置".to_string(),
            Self::ResetAndCleanup => "恢复出厂设置与清理缓存".to_string(),
        }
    }

    /// 搜索关键词（含该页设置项的标题与常见叫法）。
    pub fn keywords(&self) -> &'static [&'static str] {
        match self {
            Self::General => &[
                "常规",
                "开机自启",
                "自启",
                "启动",
                "防休眠",
                "休眠",
                "电源",
                "全局热键",
                "热键",
                "快捷键",
                "唤醒",
                "窗口",
                "置顶",
                "关闭窗口",
                "最小化",
                "驻留",
                "托盘",
                "权限",
                "辅助功能",
                "屏幕录制",
                "完全磁盘访问",
                "Computer Use",
            ],
            Self::Appearance => &[
                "颜色",
                "模式",
                "浅色",
                "深色",
                "跟随系统",
                "主题",
                "预设",
                "强调色",
                "背景色",
                "前景色",
                "动态效果",
                "减弱动态效果",
                "动画",
                "字体",
                "菜单栏",
                "托盘",
                "毛玻璃",
                "侧栏",
                "侧边栏",
                "透明度",
                "外观",
                "vibrancy",
            ],
            Self::Chat => &[
                "对话",
                "发送",
                "发送键",
                "enter",
                "换行",
                "排队",
                "插话",
                "宽度",
                "看板",
                "会话",
                "思维链",
                "思考",
                "工具",
                "展开",
                "折叠",
                "自动折叠",
                "指示器",
                "配额",
                "上下文",
                "缓存命中率",
                "模型显示",
                "来源写法",
                "建议",
                "翻译",
                "大纲",
                "卡片",
                "图表",
                "链接预览",
                "长代码",
                "标题",
                "命名",
                "代码块",
                "transcript",
                "composer",
            ],
            Self::Agents => &[
                "agent",
                "agents",
                "智能体",
                "预设",
                "内置",
                "检测",
                "已就绪",
                "未找到",
                "安装",
                "官网",
                "文档",
                "默认",
                "自定义",
                "命令",
                "探测",
                "禁用",
            ],
            Self::McpServers => &[
                "mcp",
                "mcp server",
                "mcp 服务器",
                "服务器",
                "stdio",
                "http",
                "sse",
                "工具",
                "tool",
                "插件桥",
            ],
            Self::Workflows => &[
                "工作流",
                "workflow",
                "模板",
                "步骤",
                "提示词",
                "agent",
                "预设",
                "确认",
                "闸门",
                "自动化",
            ],
            Self::Notifications => &[
                "通知",
                "系统通知",
                "提醒",
                "静默",
                "免打扰",
                "提示音",
                "权限",
                "审批",
                "提问",
                "出错",
                "错误",
                "插件通知",
                "测试通知",
                "横幅",
                "打包",
                "Bundle",
            ],
            Self::LayoutAndTabs => &[
                "布局",
                "侧栏宽度",
                "侧边栏",
                "折叠",
                "展开",
                "顶栏",
                "右上角",
                "工具栏",
                "按钮",
                "Swarm",
                "协作",
                "看板",
                "文件",
                "侧聊",
                "关闭窗格",
                "侧边面板",
            ],
            Self::Shortcuts => &[
                "快捷键",
                "键盘",
                "组合键",
                "绑定",
                "键位",
                "cmd",
                "⌘",
                "菜单栏",
            ],
            Self::About => &[
                "关于",
                "版本",
                "架构",
                "更新",
                "自动检查更新",
                "更新通道",
                "稳定版",
                "测试版",
                "诊断",
                "协议",
                "仓库",
            ],
            Self::PluginSettings { .. } => &["插件", "plugin", "设置", "配置", "参数"],
            Self::ConfigImportExport => &["配置", "导入", "导出", "备份", "JSON"],
            Self::ResetAndCleanup => &["重置", "清理", "缓存", "恢复默认", "出厂"],
        }
    }

    /// 所属分组（与 [`SettingsSection::entries`] 互为镜像，单测用来交叉校验）。
    #[cfg(test)]
    pub fn section(&self) -> SettingsSection {
        match self {
            Self::General
            | Self::Appearance
            | Self::LayoutAndTabs
            | Self::Chat
            | Self::Notifications
            | Self::Shortcuts => SettingsSection::Preferences,
            Self::Agents | Self::McpServers | Self::Workflows => {
                SettingsSection::AgentsAndExtensions
            }
            Self::PluginSettings { .. } => SettingsSection::Plugins,
            Self::ConfigImportExport | Self::ResetAndCleanup | Self::About => {
                SettingsSection::DataAndAbout
            }
        }
    }

    /// 稳定 id 片段。
    pub fn key(&self) -> String {
        match self {
            Self::General => "general".to_string(),
            Self::Appearance => "appearance".to_string(),
            Self::Chat => "chat".to_string(),
            Self::Agents => "agents".to_string(),
            Self::McpServers => "mcp-servers".to_string(),
            Self::Workflows => "workflows".to_string(),
            Self::Notifications => "notifications".to_string(),
            Self::LayoutAndTabs => "layout-tabs".to_string(),
            Self::Shortcuts => "shortcuts".to_string(),
            Self::About => "about".to_string(),
            Self::PluginSettings { id, .. } => format!("plugin-settings-{id}"),
            Self::ConfigImportExport => "config-io".to_string(),
            Self::ResetAndCleanup => "reset-cleanup".to_string(),
        }
    }

    /// 该页是否命中搜索关键词。
    pub fn matches_query(&self, query: &str) -> bool {
        settings_query_matches(query, &self.title(), self.keywords().iter().copied())
    }
}

/// 关键词匹配：大小写不敏感，任一字段包含查询串即命中。
///
/// 空查询永远命中，这样清空搜索框就能恢复完整列表。
pub fn settings_query_matches<'a>(
    query: &str,
    primary: &str,
    extra: impl IntoIterator<Item = &'a str>,
) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    if primary.to_lowercase().contains(&query) {
        return true;
    }
    extra
        .into_iter()
        .any(|candidate| candidate.to_lowercase().contains(&query))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{settings_query_matches, SettingsEntry, SettingsSection};
    use crate::plugins::pages::PluginSummary;

    fn plugin_summaries() -> Vec<PluginSummary> {
        vec![
            PluginSummary {
                id: "melody.notes".to_string(),
                name: "本地文档库".to_string(),
                label: "文档库".to_string(),
                icon: "book-open".to_string(),
                custom_icon_path: None,
                order: 100,
                enabled: true,
                has_settings: true,
                exports: 4,
            },
            PluginSummary {
                id: "melody.plain".to_string(),
                name: "无设置插件".to_string(),
                label: "无设置".to_string(),
                icon: "puzzle".to_string(),
                custom_icon_path: None,
                order: 200,
                enabled: false,
                has_settings: false,
                exports: 0,
            },
        ]
    }

    /// 全部静态设置页（`ALL` 已包含工作流页与 MCP 服务器页）。
    fn all_static_entries() -> Vec<SettingsEntry> {
        SettingsEntry::ALL.to_vec()
    }

    #[test]
    fn every_entry_has_unique_title_and_key() {
        let mut titles = BTreeSet::new();
        let mut keys = BTreeSet::new();
        for entry in all_static_entries() {
            assert!(titles.insert(entry.title()), "标题重复：{}", entry.title());
            assert!(keys.insert(entry.key()), "key 重复：{}", entry.key());
        }
        assert_eq!(titles.len(), all_static_entries().len());
        assert_eq!(SettingsEntry::default(), SettingsEntry::Appearance);
    }

    #[test]
    fn sections_cover_every_entry_exactly_once() {
        let plugins = plugin_summaries();
        let mut seen = BTreeSet::new();
        for section in SettingsSection::ALL {
            for entry in section.entries(&plugins) {
                assert!(seen.insert(entry.key()), "重复分组：{}", entry.key());
                assert_eq!(entry.section(), section);
            }
        }
        assert_eq!(
            seen.len(),
            all_static_entries().len() + 1,
            "插件子页是动态多出来的一条（静态页已全部登记在 all_static_entries）"
        );
        assert!(
            seen.contains("workflows"),
            "工作流设置页必须出现在侧栏分组里"
        );
        // 插件管理页本身已经不是设置入口：它迁到了独立的一级插件中心。
        assert!(!seen.iter().any(|key| key == "plugins"));
    }

    #[test]
    fn mcp_servers_entry_is_listed_and_searchable() {
        let entries = SettingsSection::AgentsAndExtensions.entries(&[]);
        assert!(entries.contains(&SettingsEntry::McpServers));
        let entry = SettingsEntry::McpServers;
        assert_eq!(entry.title(), "MCP 服务器");
        assert_eq!(entry.key(), "mcp-servers");
        assert!(!entry.page_description().is_empty());
        assert!(entry.matches_query("mcp"));
        assert!(entry.matches_query("stdio"));
        assert!(entry.matches_query("sse"));
        assert!(entry.matches_query("服务器"));
        assert!(!entry.matches_query("毛玻璃"));
    }

    #[test]
    fn agents_entry_is_listed_searchable_and_matches_command_palette() {
        let entries = SettingsSection::AgentsAndExtensions.entries(&[]);
        assert!(
            entries.contains(&SettingsEntry::Agents),
            "Agents 设置页必须出现在「Agent 与扩展」分组里"
        );
        let entry = SettingsEntry::Agents;
        assert_eq!(entry.title(), "Agents");
        assert_eq!(entry.key(), "agents");
        assert!(!entry.page_description().is_empty());
        for query in [
            "agents",
            "agent",
            "智能体",
            "预设",
            "检测",
            "已就绪",
            "未找到",
            "官网",
        ] {
            assert!(entry.matches_query(query), "Agents 页应命中 {query}");
        }
        assert!(!entry.matches_query("毛玻璃"));
        assert_eq!(SettingsEntry::ALL[6], SettingsEntry::Agents);

        let Some(command) = crate::command_palette::COMMANDS
            .iter()
            .find(|command| command.id == crate::command_palette::CommandId::OpenSettingsAgents)
        else {
            panic!("命令面板缺少 OpenSettingsAgents");
        };
        assert_eq!(command.title, "设置：Agents");
        assert_eq!(
            command.category,
            crate::command_palette::CommandCategory::Navigation
        );
        let Some(position) = crate::command_palette::COMMANDS.iter().position(|command| {
            command.id == crate::command_palette::CommandId::OpenSettingsAgents
        }) else {
            panic!("命令面板缺少 OpenSettingsAgents");
        };
        assert_eq!(
            crate::command_palette::filter_commands(
                "设置：Agents",
                &crate::command_palette::COMMANDS
            )
            .first()
            .copied(),
            Some(position)
        );
    }

    #[test]
    fn workflows_entry_is_listed_and_searchable() {
        let entries = SettingsSection::AgentsAndExtensions.entries(&[]);
        assert!(entries.contains(&SettingsEntry::Workflows));
        let entry = SettingsEntry::Workflows;
        assert_eq!(entry.title(), "工作流");
        assert_eq!(entry.key(), "workflows");
        assert!(!entry.page_description().is_empty());
        assert!(entry.matches_query("工作流"));
        assert!(entry.matches_query("workflow"));
        assert!(entry.matches_query("步骤"));
        assert!(entry.matches_query("提示词"));
        assert!(!entry.matches_query("毛玻璃"));
    }

    #[test]
    fn plugin_group_only_lists_plugins_with_declared_settings() {
        let plugins = plugin_summaries();
        let entries = SettingsSection::Plugins.entries(&plugins);
        // 插件分组是纯动态的：没有「插件管理」这条固定入口，只有声明了设置项
        // 的插件才生成子页。
        assert!(
            !entries.iter().any(|entry| entry.key() == "plugins"),
            "插件管理页已迁到独立插件中心，设置分组里不允许再出现它"
        );
        assert_eq!(
            entries,
            vec![SettingsEntry::PluginSettings {
                id: "melody.notes".to_string(),
                name: "本地文档库".to_string(),
            }]
        );
        // 禁用状态的插件也要有设置入口（用户可以先改配置再启用）。
        assert!(entries
            .iter()
            .any(|entry| entry.key() == "plugin-settings-melody.notes"));
        assert!(
            SettingsEntry::PluginSettings {
                id: "melody.notes".to_string(),
                name: "本地文档库".to_string(),
            }
            .matches_query("本地文档库"),
            "插件子页必须能被插件名搜索到"
        );
        // 没有任何插件声明设置项时，整个分组为空（侧栏据此隐藏分组标题）。
        let no_settings: Vec<PluginSummary> = plugins
            .into_iter()
            .filter(|plugin| !plugin.has_settings)
            .collect();
        assert!(SettingsSection::Plugins.entries(&no_settings).is_empty());
        assert!(SettingsSection::Plugins.entries(&[]).is_empty());
    }

    #[test]
    fn search_keywords_filter_entries() {
        assert!(SettingsEntry::Appearance.matches_query("字体"));
        assert!(SettingsEntry::Appearance.matches_query("毛玻璃"));
        assert!(SettingsEntry::LayoutAndTabs.matches_query("侧栏宽度"));
        assert!(SettingsEntry::Shortcuts.matches_query("快捷键"));
        assert!(SettingsEntry::Shortcuts.matches_query("cmd"));
        assert!(SettingsEntry::Shortcuts.matches_query("⌘"));
        assert!(!SettingsEntry::About.matches_query("毛玻璃"));
        assert!(SettingsEntry::Appearance.matches_query("   "));
        assert!(!settings_query_matches("不存在", "外观", ["字体"]));
    }

    #[test]
    fn no_entry_is_left_as_a_placeholder() {
        for entry in all_static_entries() {
            assert!(!entry.title().is_empty());
            assert!(!entry.page_description().is_empty());
        }

        let sources = [
            include_str!("mod.rs"),
            include_str!("settings_view.rs"),
            include_str!("config_io_page.rs"),
            include_str!("reset_page.rs"),
            include_str!("../shell/mod.rs"),
        ];
        for source in sources {
            let production = source.split("#[cfg(test)]").next().unwrap_or(source);
            for placeholder in ["后续 Wave 开放", "将在 Wave", "尚未实现", "尚未落地"]
            {
                assert!(
                    !production.contains(placeholder),
                    "占位文案清零后不能残留：{placeholder}"
                );
            }
        }
    }
}
