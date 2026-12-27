//! 全局命令面板（`⌘K`）。
//!
//! 设计规范见 `docs/09-NATIVE-EXPERIENCE-SPEC.md` §4.2。三块内容各自独立：
//!
//! 1. **命令目录**（[`COMMANDS`]）：分类、中文标题、副标题、英文别名与可选的
//!    快捷键提示（键位来自 [`crate::shortcuts::SHORTCUT_SPECS`]，不另写一份）；
//! 2. **匹配引擎**（[`filter_commands`]）：纯函数，空查询按分类顺序返回全部，
//!    非空查询按「标题前缀 > 标题包含 > 副标题 > 关键字/别名」评分排序；
//! 3. **视图**（[`CommandPalette`]）：`⌘K` 切换、`Esc` / 点遮罩关闭、
//!    `↑`/`↓` 循环移动高亮、`Enter` 执行，动效统一走 [`crate::motion`]。
//!
//! 键盘操作的关键点：`↑`/`↓`/`Enter`/`Esc` 在输入框里有自己的绑定
//! （移动光标、提交、清空），因此这里用 `capture_action` 在**捕获阶段**截获，
//! 只有面板打开时才吃掉这些键，输入框的文本编辑行为不受影响。

use std::{
    borrow::Cow,
    collections::BTreeSet,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui_kit::component::{
    box_shadow, h_flex,
    input::{Enter, Escape, Input, InputEvent, InputState, MoveDown, MoveUp},
    v_flex, ActiveTheme as _, Icon, IconName,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::config::COMMAND_PALETTE_RECENT_MAX;

use crate::app_state::AppState;
use crate::motion::{
    animated_enter_flow, animated_fade_overlay, ease_standard, transition_id, GlideRect,
    GlideTransition, InterruptibleTransition, DURATION_OPEN,
};
use crate::shortcuts::SHORTCUT_SPECS;
use crate::theme_bridge::{
    CAPTION_FONT_SIZE, SMALL_FONT_SIZE, UI_LINE_HEIGHT, WEIGHT_MEDIUM, WEIGHT_NORMAL,
};

/// 面板宽度（规范固定 540px）。
pub const PALETTE_WIDTH: Pixels = px(540.);
/// 面板圆角（与规范一致）。
pub const PALETTE_RADIUS: Pixels = px(12.);
/// 空查询时最近使用分组的标题。
pub const RECENT_SECTION_TITLE: &str = "最近使用";
/// 面板距窗口顶部的距离：居上弹出，视线不用来回跳。
const PALETTE_TOP: Pixels = px(88.);
/// 结果区最大高度。
const RESULTS_MAX_HEIGHT: Pixels = px(340.);
/// 单行高度。
const ROW_HEIGHT: Pixels = px(44.);
/// 命令面板 Scope 分类页签（对齐 Kettu `command-menu.tsx`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaletteScope {
    /// 全部命令。
    #[default]
    All,
    /// 导航与页面。
    Navigation,
    /// 外观与视图。
    Appearance,
    /// 工具与系统。
    Tools,
}

impl PaletteScope {
    const ALL: [Self; 4] = [Self::All, Self::Navigation, Self::Appearance, Self::Tools];

    fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Navigation => "导航",
            Self::Appearance => "外观",
            Self::Tools => "工具",
        }
    }

    fn matches(self, category: CommandCategory) -> bool {
        match self {
            Self::All => true,
            Self::Navigation => {
                matches!(
                    category,
                    CommandCategory::Navigation | CommandCategory::Plugins
                )
            }
            Self::Appearance => category == CommandCategory::AppearanceAndView,
            Self::Tools => category == CommandCategory::ToolsAndSystem,
        }
    }

    fn index(self) -> usize {
        match self {
            Self::All => 0,
            Self::Navigation => 1,
            Self::Appearance => 2,
            Self::Tools => 3,
        }
    }
}

/// 分组标题行固定高度（供高亮滑行层推导纵向坐标）。
const SECTION_HEADER_HEIGHT: Pixels = px(26.);
/// 单个 Scope 页签固定宽度（供选中底块平滑滑行）。
const SCOPE_TAB_WIDTH: f32 = 48.0;
/// 遮罩不透明度（半透明暗色）。
const SCRIM_OPACITY: f32 = 0.3;
/// Kettu 命令面板输入框字号（与搜索弹窗一致）。
const PALETTE_INPUT_FONT_SIZE: f32 = 14.0;
/// Kettu 命令面板输入框行高（`--line-height-ui`）。
const PALETTE_INPUT_LINE_HEIGHT: f32 = PALETTE_INPUT_FONT_SIZE * UI_LINE_HEIGHT;
/// Kettu 命令面板行标题字号（`--text-menu` / `--ui-size`）。
const PALETTE_ROW_FONT_SIZE: f32 = 13.0;
/// Kettu 命令面板行标题行高（`--text-menu--line-height`）。
const PALETTE_ROW_LINE_HEIGHT: f32 = 18.0;
/// Kettu 命令面板副标题字号（`--text-small`）。
const PALETTE_SUBTITLE_FONT_SIZE: f32 = SMALL_FONT_SIZE;
/// Kettu 命令面板副标题行高（`--text-hint--line-height`）。
const PALETTE_SUBTITLE_LINE_HEIGHT: f32 = 18.0;
/// Kettu 命令面板分组标题 / 页脚字号（`--text-caption`）。
const PALETTE_CAPTION_FONT_SIZE: f32 = CAPTION_FONT_SIZE;
/// Kettu 命令面板分组标题 / 页脚行高（`--text-caption--line-height`）。
const PALETTE_CAPTION_LINE_HEIGHT: f32 = 16.0;
/// Kettu 命令面板快捷键提示字号（`--text-key`）。
const PALETTE_KEY_FONT_SIZE: f32 = 12.0;
/// Kettu 命令面板快捷键提示行高（`--text-key--line-height`）。
const PALETTE_KEY_LINE_HEIGHT: f32 = 16.0;

/// 命令分类；顺序即 [`COMMANDS`] 的分组顺序与设置页展示顺序。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CommandCategory {
    /// 导航（页面与设置子页）。
    Navigation,
    /// 插件动态入口（每个已启用插件的页面与设置子页）。
    Plugins,
    /// 外观与视图。
    AppearanceAndView,
    /// 工具与系统。
    ToolsAndSystem,
}

impl CommandCategory {
    /// 全部分类，顺序即命令目录顺序（面板与单测共用）。
    #[cfg(test)]
    pub const ALL: [Self; 4] = [
        Self::Navigation,
        Self::Plugins,
        Self::AppearanceAndView,
        Self::ToolsAndSystem,
    ];

    /// 中文分组标题。
    pub fn title(self) -> &'static str {
        match self {
            Self::Navigation => "导航",
            Self::Plugins => "插件",
            Self::AppearanceAndView => "外观与视图",
            Self::ToolsAndSystem => "工具与系统",
        }
    }

    /// 稳定 id 片段（用作动画 / 元素 id 一环）。
    pub fn key(self) -> &'static str {
        match self {
            Self::Navigation => "navigation",
            Self::Plugins => "plugins",
            Self::AppearanceAndView => "appearance",
            Self::ToolsAndSystem => "tools",
        }
    }
}

/// 命令标识。执行逻辑在 [`crate::shell::ShellView::run_command`]。
///
/// 不是 `Copy`：插件入口要把插件 id 带进执行分支（`OpenPluginPage(String)`），
/// 每次执行克隆一份即可。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CommandId {
    /// 打开「设置 → 常规」。
    OpenSettingsGeneral,
    /// 打开「设置 → 外观」。
    OpenSettingsAppearance,
    /// 打开「设置 → 对话」。
    OpenSettingsChat,
    /// 打开「设置 → Agents」。
    OpenSettingsAgents,
    /// 打开「设置 → MCP 服务器」。
    OpenSettingsMcpServers,
    /// 打开「设置 → 工作流」。
    OpenSettingsWorkflows,
    /// 打开「设置 → 通知」。
    OpenSettingsNotifications,
    /// 打开「设置 → 布局与标签页」。
    OpenSettingsLayout,
    /// 打开「设置 → 快捷键」。
    OpenSettingsShortcuts,
    /// 打开「设置 → 组件预览」（临时展示页）。
    OpenSettingsPreview,
    /// 打开「设置 → 关于」。
    OpenSettingsAbout,
    /// 打开「设置 → 配置导入导出」。
    OpenSettingsConfigIo,
    /// 打开「设置 → 重置与清理」。
    OpenSettingsReset,
    /// 打开原生工作台。
    OpenWorkbench,
    /// 在当前工作区新建一个工作台会话。
    NewWorkbenchSession,
    /// 打开全局消息搜索弹窗。
    OpenSearchMessages,
    /// 打开「总览」页。
    OpenOverview,
    /// 打开「产物」页。
    OpenArtifacts,
    /// 打开「定时任务」页。
    OpenRoutines,
    /// 打开「用量」页。
    OpenUsage,
    /// 打开「Bot」页。
    OpenBot,
    /// 展开 / 收起工作台贴底终端。
    ToggleWorkbenchTerminal,
    /// 开关工作台右侧上下文面板。
    ToggleWorkbenchContextPanel,
    /// 展开 / 收起工作台双栏分屏。
    ToggleWorkbenchSplit,
    /// 打开独立的一级「插件中心」（已安装插件管理 + 插件市场）。
    OpenPluginHub,
    /// 打开某个插件的 Icon Rail 页面。
    OpenPluginPage(String),
    /// 打开某个插件的设置子页。
    OpenPluginSettings {
        /// 插件 id。
        id: String,
        /// 插件展示名。
        name: String,
    },
    /// 折叠 / 展开侧边栏。
    ToggleSidebar,
    /// 切到浅色模式。
    ThemeLight,
    /// 切到深色模式。
    ThemeDark,
    /// 跟随系统外观。
    ThemeSystem,
    /// 开 / 关侧栏毛玻璃。
    ToggleVibrancy,
    /// 开 / 关减弱动态效果。
    ToggleReduceMotion,
    /// 检查更新。
    CheckForUpdates,
    /// 发送一条测试通知。
    SendTestNotification,
    /// 退出 Melody Alpha。
    Quit,
}

impl CommandId {
    /// 稳定存储 key（持久化最近使用命令用）。
    ///
    /// 内置命令固定为 kebab-case 英文名；插件命令带插件 id，便于与当前目录
    /// 对上。最近使用列表不展示动态插件命令，见 [`resolve_recent_commands`]。
    pub fn storage_key(&self) -> String {
        match self {
            Self::OpenSettingsGeneral => "open-settings-general".to_string(),
            Self::OpenSettingsAppearance => "open-settings-appearance".to_string(),
            Self::OpenSettingsChat => "open-settings-chat".to_string(),
            Self::OpenSettingsAgents => "open-settings-agents".to_string(),
            Self::OpenSettingsMcpServers => "open-settings-mcp-servers".to_string(),
            Self::OpenSettingsWorkflows => "open-settings-workflows".to_string(),
            Self::OpenSettingsNotifications => "open-settings-notifications".to_string(),
            Self::OpenSettingsLayout => "open-settings-layout".to_string(),
            Self::OpenSettingsShortcuts => "open-settings-shortcuts".to_string(),
            Self::OpenSettingsPreview => "open-settings-preview".to_string(),
            Self::OpenSettingsAbout => "open-settings-about".to_string(),
            Self::OpenSettingsConfigIo => "open-settings-config-io".to_string(),
            Self::OpenSettingsReset => "open-settings-reset".to_string(),
            Self::OpenWorkbench => "open-workbench".to_string(),
            Self::NewWorkbenchSession => "new-workbench-session".to_string(),
            Self::OpenSearchMessages => "open-search-messages".to_string(),
            Self::OpenOverview => "open-overview".to_string(),
            Self::OpenArtifacts => "open-artifacts".to_string(),
            Self::OpenRoutines => "open-routines".to_string(),
            Self::OpenUsage => "open-usage".to_string(),
            Self::OpenBot => "open-bot".to_string(),
            Self::ToggleWorkbenchTerminal => "toggle-workbench-terminal".to_string(),
            Self::ToggleWorkbenchContextPanel => "toggle-workbench-context-panel".to_string(),
            Self::ToggleWorkbenchSplit => "toggle-workbench-split".to_string(),
            Self::OpenPluginHub => "open-plugin-hub".to_string(),
            Self::OpenPluginPage(id) => format!("open-plugin-page:{id}"),
            Self::OpenPluginSettings { id, .. } => format!("open-plugin-settings:{id}"),
            Self::ToggleSidebar => "toggle-sidebar".to_string(),
            Self::ThemeLight => "theme-light".to_string(),
            Self::ThemeDark => "theme-dark".to_string(),
            Self::ThemeSystem => "theme-system".to_string(),
            Self::ToggleVibrancy => "toggle-vibrancy".to_string(),
            Self::ToggleReduceMotion => "toggle-reduce-motion".to_string(),
            Self::CheckForUpdates => "check-for-updates".to_string(),
            Self::SendTestNotification => "send-test-notification".to_string(),
            Self::Quit => "quit".to_string(),
        }
    }

    /// 是否是由插件动态提供的命令（插件停用 / 卸载后会消失）。
    pub fn is_dynamic(&self) -> bool {
        matches!(
            self,
            Self::OpenPluginPage(_) | Self::OpenPluginSettings { .. }
        )
    }
}

/// 一条命令。
///
/// 静态目录用 `Cow::Borrowed`，插件动态命令用 `Cow::Owned`：两者共用同一套
/// 匹配 / 渲染 / 执行管线，`⌘K` 里插件入口与内置页面的行为完全一致。
#[derive(Clone, Debug)]
pub struct CommandItem {
    /// 命令标识。
    pub id: CommandId,
    /// 中文标题（面板主文案，也是搜索权重最高的字段）。
    pub title: Cow<'static, str>,
    /// 中文副标题（灰色小字）。
    pub subtitle: Cow<'static, str>,
    /// 所属分类。
    pub category: CommandCategory,
    /// 搜索关键字 / 英文别名。
    pub keywords: &'static [&'static str],
    /// 可选的快捷键提示：存 [`SHORTCUT_SPECS`] 里的 id，键位由静态表提供。
    pub shortcut: Option<&'static str>,
}

impl CommandItem {
    /// 快捷键展示文案（`⌘B` / `Ctrl+B`）；没有快捷键时为 `None`。
    ///
    /// 拼接规则与侧栏提示同源（[`crate::shortcuts::keycaps_text`]）：macOS 符号直连，
    /// 非 macOS 用 `+` 分隔，避免 Windows 上渲染成 `CtrlB`。
    pub fn shortcut_hint(&self) -> Option<String> {
        let spec_id = self.shortcut?;
        let spec = SHORTCUT_SPECS.iter().find(|spec| spec.id == spec_id)?;
        let text = crate::shortcuts::keycaps_text(&spec.keycaps(), spec.uses_mac_symbols());
        (!text.is_empty()).then_some(text)
    }
}

/// 命令目录：顺序 = 面板默认顺序 = 分类顺序，**不要**在视图里另排一遍。
pub static COMMANDS: [CommandItem; 34] = [
    CommandItem {
        id: CommandId::OpenWorkbench,
        title: Cow::Borrowed("工作台"),
        subtitle: Cow::Borrowed("工作区、会话与贴底终端"),
        category: CommandCategory::Navigation,
        keywords: &[
            "workbench",
            "工作台",
            "工作区",
            "会话",
            "workspace",
            "terminal",
        ],
        shortcut: Some("open-workbench"),
    },
    CommandItem {
        id: CommandId::NewWorkbenchSession,
        title: Cow::Borrowed("新建工作台会话"),
        subtitle: Cow::Borrowed("在当前工作区下新建一个会话"),
        category: CommandCategory::Navigation,
        keywords: &["workbench", "session", "工作台", "会话", "新建"],
        shortcut: Some("new-workbench-session"),
    },
    CommandItem {
        id: CommandId::OpenSearchMessages,
        title: Cow::Borrowed("搜索消息"),
        subtitle: Cow::Borrowed("在所有会话的消息正文中全文检索"),
        category: CommandCategory::Navigation,
        keywords: &[
            "search", "messages", "find", "搜索", "消息", "全文", "检索", "查找",
        ],
        shortcut: Some("open-message-search"),
    },
    CommandItem {
        id: CommandId::OpenOverview,
        title: Cow::Borrowed("总览"),
        subtitle: Cow::Borrowed("本机工作台与扩展的运行状态"),
        category: CommandCategory::Navigation,
        keywords: &[
            "overview",
            "dashboard",
            "总览",
            "概览",
            "状态",
            "看板",
            "会话",
        ],
        shortcut: None,
    },
    CommandItem {
        id: CommandId::OpenArtifacts,
        title: Cow::Borrowed("产物"),
        subtitle: Cow::Borrowed("当前活动工作区里最近修改的文件"),
        category: CommandCategory::Navigation,
        keywords: &[
            "artifacts",
            "files",
            "产物",
            "文件",
            "工作区",
            "最近修改",
            "预览",
        ],
        shortcut: None,
    },
    CommandItem {
        id: CommandId::OpenRoutines,
        title: Cow::Borrowed("定时任务"),
        subtitle: Cow::Borrowed("本地保存的循环 / 每日任务与到期自动执行"),
        category: CommandCategory::Navigation,
        keywords: &[
            "routines",
            "schedule",
            "scheduled",
            "定时任务",
            "定时",
            "循环",
            "每日",
            "自动化",
            "计划",
        ],
        shortcut: None,
    },
    CommandItem {
        id: CommandId::OpenUsage,
        title: Cow::Borrowed("用量"),
        subtitle: Cow::Borrowed("本地 token 用量统计与模型榜单"),
        category: CommandCategory::Navigation,
        keywords: &[
            "usage", "tokens", "token", "用量", "统计", "模型", "榜单", "消耗",
        ],
        shortcut: None,
    },
    CommandItem {
        id: CommandId::OpenBot,
        title: Cow::Borrowed("Bot 快捷启动"),
        subtitle: Cow::Borrowed("绑定 Agent 与开场提示词的快捷启动器"),
        category: CommandCategory::Navigation,
        keywords: &[
            "bot",
            "bots",
            "机器人",
            "快捷启动",
            "预设",
            "提示词",
            "会话",
        ],
        shortcut: None,
    },
    CommandItem {
        id: CommandId::OpenSettingsGeneral,
        title: Cow::Borrowed("设置：常规"),
        subtitle: Cow::Borrowed("启动行为、托盘与更新通道"),
        category: CommandCategory::Navigation,
        keywords: &["settings", "general", "偏好", "托盘"],
        shortcut: Some("open-settings"),
    },
    CommandItem {
        id: CommandId::OpenSettingsAppearance,
        title: Cow::Borrowed("设置：外观"),
        subtitle: Cow::Borrowed("颜色模式、主题预设、字体与侧栏透明度"),
        category: CommandCategory::Navigation,
        keywords: &["appearance", "颜色", "主题", "字体", "毛玻璃"],
        shortcut: None,
    },
    CommandItem {
        id: CommandId::OpenSettingsChat,
        title: Cow::Borrowed("设置：对话"),
        subtitle: Cow::Borrowed("对话宽度与思考 / 工具默认展开"),
        category: CommandCategory::Navigation,
        keywords: &["chat", "对话", "宽度", "思维链", "工具", "展开"],
        shortcut: None,
    },
    CommandItem {
        id: CommandId::OpenSettingsAgents,
        title: Cow::Borrowed("设置：Agents"),
        subtitle: Cow::Borrowed("浏览内置预设、检测本机安装与自定义 Agent"),
        category: CommandCategory::Navigation,
        keywords: &[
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
        shortcut: None,
    },
    CommandItem {
        id: CommandId::OpenSettingsMcpServers,
        title: Cow::Borrowed("设置：MCP 服务器"),
        subtitle: Cow::Borrowed("配置注入会话的 stdio / http / sse MCP 服务器"),
        category: CommandCategory::Navigation,
        keywords: &[
            "mcp",
            "mcp server",
            "mcp 服务器",
            "服务器",
            "stdio",
            "http",
            "sse",
            "工具",
            "tool",
            "模型上下文",
        ],
        shortcut: None,
    },
    CommandItem {
        id: CommandId::OpenSettingsWorkflows,
        title: Cow::Borrowed("设置：工作流"),
        subtitle: Cow::Borrowed("内置模板、自定义步骤与当前工作流"),
        category: CommandCategory::Navigation,
        keywords: &[
            "workflow",
            "workflows",
            "工作流",
            "模板",
            "步骤",
            "提示词",
            "预设",
            "自动化",
        ],
        shortcut: None,
    },
    CommandItem {
        id: CommandId::OpenSettingsNotifications,
        title: Cow::Borrowed("设置：通知"),
        subtitle: Cow::Borrowed("系统通知开关、静默与测试通知"),
        category: CommandCategory::Navigation,
        keywords: &["notifications", "通知", "提示音", "权限"],
        shortcut: None,
    },
    CommandItem {
        id: CommandId::OpenSettingsLayout,
        title: Cow::Borrowed("设置：布局与标签页"),
        subtitle: Cow::Borrowed("侧栏宽度与折叠状态"),
        category: CommandCategory::Navigation,
        keywords: &["layout", "布局", "侧栏", "侧边栏", "宽度", "折叠"],
        shortcut: None,
    },
    CommandItem {
        id: CommandId::OpenSettingsShortcuts,
        title: Cow::Borrowed("设置：快捷键"),
        subtitle: Cow::Borrowed("查看全部全局快捷键与键位"),
        category: CommandCategory::Navigation,
        keywords: &["shortcuts", "keyboard", "快捷键", "键盘", "键位", "cmd"],
        shortcut: None,
    },
    CommandItem {
        id: CommandId::OpenSettingsPreview,
        title: Cow::Borrowed("设置：组件预览"),
        subtitle: Cow::Borrowed("临时展示组件状态与过渡动效"),
        category: CommandCategory::Navigation,
        keywords: &["preview", "showcase", "组件", "预览", "动效"],
        shortcut: None,
    },
    CommandItem {
        id: CommandId::OpenSettingsAbout,
        title: Cow::Borrowed("设置：关于"),
        subtitle: Cow::Borrowed("版本信息、诊断与更新"),
        category: CommandCategory::Navigation,
        keywords: &["about", "关于", "版本", "检查更新", "诊断"],
        shortcut: None,
    },
    CommandItem {
        id: CommandId::OpenSettingsConfigIo,
        title: Cow::Borrowed("设置：配置导入导出"),
        subtitle: Cow::Borrowed("定位 config.json、导出备份与粘贴导入"),
        category: CommandCategory::Navigation,
        keywords: &["config", "import", "export", "配置", "导入", "导出", "备份"],
        shortcut: None,
    },
    CommandItem {
        id: CommandId::OpenSettingsReset,
        title: Cow::Borrowed("设置：重置与清理"),
        subtitle: Cow::Borrowed("恢复默认设置、清理本地缓存与诊断日志"),
        category: CommandCategory::Navigation,
        keywords: &[
            "reset",
            "cleanup",
            "重置",
            "清理",
            "恢复默认",
            "缓存",
            "日志",
        ],
        shortcut: None,
    },
    CommandItem {
        id: CommandId::OpenPluginHub,
        title: Cow::Borrowed("插件中心"),
        subtitle: Cow::Borrowed("管理已安装插件与浏览插件市场"),
        category: CommandCategory::Navigation,
        keywords: &[
            "plugin",
            "plugins",
            "插件",
            "扩展",
            "市场",
            "marketplace",
            "wasm",
            "权限",
        ],
        shortcut: None,
    },
    CommandItem {
        id: CommandId::ToggleWorkbenchTerminal,
        title: Cow::Borrowed("工作台终端"),
        subtitle: Cow::Borrowed("展开 / 收起贴底终端"),
        category: CommandCategory::AppearanceAndView,
        keywords: &["workbench", "terminal", "工作台", "终端", "shell", "pty"],
        shortcut: Some("toggle-workbench-terminal"),
    },
    CommandItem {
        id: CommandId::ToggleWorkbenchContextPanel,
        title: Cow::Borrowed("上下文面板"),
        subtitle: Cow::Borrowed("展开 / 收起文件、代码与 Git 面板"),
        category: CommandCategory::AppearanceAndView,
        keywords: &[
            "workbench",
            "context",
            "panel",
            "files",
            "git",
            "工作台",
            "上下文",
            "面板",
        ],
        shortcut: Some("toggle-workbench-context-panel"),
    },
    CommandItem {
        id: CommandId::ToggleWorkbenchSplit,
        title: Cow::Borrowed("切换分屏"),
        subtitle: Cow::Borrowed("展开 / 收起工作台双栏分屏"),
        category: CommandCategory::AppearanceAndView,
        keywords: &[
            "workbench",
            "split",
            "pane",
            "双栏",
            "分屏",
            "窗格",
            "工作台",
            "切换",
        ],
        shortcut: Some("toggle-workbench-split"),
    },
    CommandItem {
        id: CommandId::ToggleSidebar,
        title: Cow::Borrowed("折叠 / 展开侧边栏"),
        subtitle: Cow::Borrowed("给主内容区腾出更多空间"),
        category: CommandCategory::AppearanceAndView,
        keywords: &["sidebar", "侧栏", "侧边栏", "折叠", "展开"],
        shortcut: Some("toggle-sidebar"),
    },
    CommandItem {
        id: CommandId::ThemeLight,
        title: Cow::Borrowed("切换到浅色模式"),
        subtitle: Cow::Borrowed("固定使用浅色外观"),
        category: CommandCategory::AppearanceAndView,
        keywords: &["light", "浅色", "明亮", "主题", "外观"],
        shortcut: None,
    },
    CommandItem {
        id: CommandId::ThemeDark,
        title: Cow::Borrowed("切换到深色模式"),
        subtitle: Cow::Borrowed("固定使用深色外观"),
        category: CommandCategory::AppearanceAndView,
        keywords: &["dark", "深色", "暗色", "夜间", "主题"],
        shortcut: Some("toggle-theme-mode"),
    },
    CommandItem {
        id: CommandId::ThemeSystem,
        title: Cow::Borrowed("跟随系统外观"),
        subtitle: Cow::Borrowed("随 macOS 明暗自动切换"),
        category: CommandCategory::AppearanceAndView,
        keywords: &["system", "跟随系统", "自动", "主题"],
        shortcut: None,
    },
    CommandItem {
        id: CommandId::ToggleVibrancy,
        title: Cow::Borrowed("开关侧栏毛玻璃"),
        subtitle: Cow::Borrowed("切换侧边栏半透明模糊效果"),
        category: CommandCategory::AppearanceAndView,
        keywords: &["vibrancy", "blur", "毛玻璃", "透明", "模糊"],
        shortcut: None,
    },
    CommandItem {
        id: CommandId::ToggleReduceMotion,
        title: Cow::Borrowed("开关减弱动态效果"),
        subtitle: Cow::Borrowed("关闭全部过渡动画，改为即时切换"),
        category: CommandCategory::AppearanceAndView,
        keywords: &["motion", "reduce", "动效", "动画", "无障碍"],
        shortcut: None,
    },
    CommandItem {
        id: CommandId::CheckForUpdates,
        title: Cow::Borrowed("检查更新"),
        subtitle: Cow::Borrowed("后台检查新版本并跳到关于页"),
        category: CommandCategory::ToolsAndSystem,
        keywords: &["update", "upgrade", "更新", "升级"],
        shortcut: None,
    },
    CommandItem {
        id: CommandId::SendTestNotification,
        title: Cow::Borrowed("发送测试通知"),
        subtitle: Cow::Borrowed("验证系统通知链路是否可用"),
        category: CommandCategory::ToolsAndSystem,
        keywords: &["notification", "test", "通知", "测试"],
        shortcut: None,
    },
    CommandItem {
        id: CommandId::Quit,
        title: Cow::Borrowed("退出 Melody Alpha"),
        subtitle: Cow::Borrowed("同步保存配置后退出应用"),
        category: CommandCategory::ToolsAndSystem,
        keywords: &["quit", "exit", "退出", "关闭"],
        shortcut: Some("quit-app"),
    },
];

/// 匹配得分档位：标题前缀 > 标题包含 > 副标题 > 关键字 / 别名。
const SCORE_TITLE_PREFIX: u32 = 100;
const SCORE_TITLE_CONTAINS: u32 = 70;
const SCORE_SUBTITLE_CONTAINS: u32 = 40;
const SCORE_KEYWORD_CONTAINS: u32 = 20;

/// 模糊搜索：返回命中命令在 `commands` 里的下标，按得分从高到低排列。
///
/// - 空查询（或纯空白）按原顺序返回全部命令——目录本身就是分类顺序；
/// - 非空查询先按空白分词，**每个词都必须命中**（AND 语义）；
/// - 每个词的得分取「命中字段」的档位，总分相加；
/// - 同分时保持目录顺序（稳定排序），因此各组内仍是人工排好的顺序。
pub fn filter_commands(query: &str, commands: &[CommandItem]) -> Vec<usize> {
    let terms = query_terms(query);
    if terms.is_empty() {
        return (0..commands.len()).collect();
    }

    let mut scored: Vec<(usize, u32)> = commands
        .iter()
        .enumerate()
        .filter_map(|(index, command)| command_score(command, &terms).map(|score| (index, score)))
        .collect();
    // `sort_by` 是稳定排序：同分时保留目录顺序（分类顺序）。
    scored.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    scored.into_iter().map(|(index, _)| index).collect()
}

/// 单条命令的匹配得分；任一词完全没命中时返回 `None`。
fn command_score(command: &CommandItem, terms: &[String]) -> Option<u32> {
    let title = command.title.to_lowercase();
    let subtitle = command.subtitle.to_lowercase();
    let keywords: Vec<String> = command
        .keywords
        .iter()
        .map(|keyword| keyword.to_lowercase())
        .collect();

    let mut total = 0;
    for term in terms {
        let score = if title.starts_with(term.as_str()) {
            SCORE_TITLE_PREFIX
        } else if title.contains(term.as_str()) {
            SCORE_TITLE_CONTAINS
        } else if subtitle.contains(term.as_str()) {
            SCORE_SUBTITLE_CONTAINS
        } else if keywords
            .iter()
            .any(|keyword| keyword.contains(term.as_str()))
        {
            SCORE_KEYWORD_CONTAINS
        } else {
            return None;
        };
        total += score;
    }
    Some(total)
}

/// 查询串分词：小写、按空白切分、丢弃空串。
fn query_terms(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .map(|term| term.to_lowercase())
        .filter(|term| !term.is_empty())
        .collect()
}

/// 高亮项移动一步（`delta` 为 `±1` 时循环，列表为空时恒为 0）。
///
/// 纯函数：`↑` / `↓` 的循环语义可以直接单测，不必启动窗口。
pub fn step_highlight(current: usize, delta: isize, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    let len = len as isize;
    let next = (current as isize + delta).rem_euclid(len);
    next as usize
}

/// 把高亮下标夹进当前命中列表范围。
///
/// 查询变化会让命中数瞬间变小（22 条 → 1 条），此时旧高亮可能已经越界；
/// 渲染与执行都先过一遍这个纯函数，越界时自然落到最后一条，不会出现
/// 「列表空着但按 `Enter` 什么都不发生」。
pub fn clamp_highlight(highlighted: usize, len: usize) -> Option<usize> {
    (len > 0).then(|| highlighted.min(len - 1))
}

/// 结果区里的一行：分组标题或命令。
///
/// 最近使用与分类分组共用一份模型：键盘高亮、滚动定位、鼠标点击都以
/// [`PaletteRow::Command`] 的先后序号为准。
#[derive(Clone, Debug)]
pub enum PaletteRow {
    /// 「最近使用」分组标题（仅空查询且最近列表非空时出现）。
    RecentHeader,
    /// 分类标题。
    CategoryHeader(CommandCategory),
    /// 一条命令。
    Command(CommandItem),
}

/// 把持久化的最近使用命令 id 解析成当前目录里的命令行。
///
/// - 按存储顺序（最新在前）返回，重复 id 只保留第一条；
/// - 未知 id（旧版本删掉的命令 / 脏数据）与插件动态命令一律跳过，不伪造行；
/// - 最多返回 [`COMMAND_PALETTE_RECENT_MAX`] 条。
pub fn resolve_recent_commands(recent_ids: &[String], catalog: &[CommandItem]) -> Vec<CommandItem> {
    let mut resolved = Vec::new();
    let mut seen = BTreeSet::new();
    for raw in recent_ids {
        let key = raw.trim();
        if key.is_empty() || !seen.insert(key.to_string()) {
            continue;
        }
        let Some(command) = catalog
            .iter()
            .find(|command| !command.id.is_dynamic() && command.id.storage_key() == key)
        else {
            continue;
        };
        resolved.push(command.clone());
        if resolved.len() >= COMMAND_PALETTE_RECENT_MAX {
            break;
        }
    }
    resolved
}

/// 构建结果区要显示的行。
///
/// - 空查询：先按存储顺序插入「最近使用」分组与可解析的内置命令，再按分类
///   顺序列出目录里其余命令（最近使用过的不会在下方重复出现）；
/// - 非空查询：只显示 [`filter_commands`] 命中的命令，按分类分组；最近使用
///   不影响过滤结果。
pub fn build_rows(query: &str, recent_ids: &[String], catalog: &[CommandItem]) -> Vec<PaletteRow> {
    let mut rows = Vec::new();
    let empty_query = query_terms(query).is_empty();

    if empty_query {
        let recent = resolve_recent_commands(recent_ids, catalog);
        if !recent.is_empty() {
            rows.push(PaletteRow::RecentHeader);
            for command in recent {
                rows.push(PaletteRow::Command(command));
            }
        }
    }

    let recent_keys: BTreeSet<String> = rows
        .iter()
        .filter_map(|row| match row {
            PaletteRow::Command(command) => Some(command.id.storage_key()),
            _ => None,
        })
        .collect();
    let matched: Vec<&CommandItem> = if empty_query {
        catalog
            .iter()
            .filter(|command| !recent_keys.contains(&command.id.storage_key()))
            .collect()
    } else {
        filter_commands(query, catalog)
            .into_iter()
            .filter_map(|index| catalog.get(index))
            .collect()
    };

    let mut previous = None;
    for command in matched {
        if previous != Some(command.category) {
            rows.push(PaletteRow::CategoryHeader(command.category));
            previous = Some(command.category);
        }
        rows.push(PaletteRow::Command(command.clone()));
    }
    rows
}

/// 按顺序取出结果区里的命令行（高亮与执行都以这个顺序为准）。
pub fn row_commands(rows: &[PaletteRow]) -> Vec<CommandItem> {
    rows.iter()
        .filter_map(|row| match row {
            PaletteRow::Command(command) => Some(command.clone()),
            _ => None,
        })
        .collect()
}

/// 结果区里的命令条数。
pub fn row_command_count(rows: &[PaletteRow]) -> usize {
    rows.iter()
        .filter(|row| matches!(row, PaletteRow::Command(_)))
        .count()
}

/// 命令在结果区摊平后的真实行号（`ScrollHandle::scroll_to_item` 用）。
///
/// 行里包含「最近使用」标题、分类标题与命令行，因此命令行下标与容器子元素
/// 下标不一致；这里显式数一遍，键盘翻到列表顶部 / 底部时高亮项才能滚进视野。
/// 越界时返回最后一行。
pub fn rendered_row_index(rows: &[PaletteRow], command_index: usize) -> usize {
    let mut seen = 0usize;
    for (row_index, row) in rows.iter().enumerate() {
        if matches!(row, PaletteRow::Command(_)) {
            if seen == command_index {
                return row_index;
            }
            seen += 1;
        }
    }
    rows.len().saturating_sub(1)
}

/// 执行命令的回调（由 `ShellView` 提供，避免面板直接依赖路由 / 服务层）。
pub type CommandRunner = Rc<dyn Fn(CommandId, &mut Window, &mut App)>;
/// 插件动态命令来源（每次打开面板都读插件中心的当前快照）。
///
/// 面板只拿到一个「返回命令列表」的闭包，因此不依赖插件实体，也不会因为
/// 插件启停而持有过期快照。
pub type PluginCommandSource = Rc<dyn Fn(&App) -> Vec<CommandItem>>;
/// 面板关闭后的收尾回调（把键盘焦点还给壳层）。
pub type PaletteDismissed = Rc<dyn Fn(&mut Window, &mut App)>;

/// 全局命令面板。
pub struct CommandPalette {
    app_state: Entity<AppState>,
    /// 插件动态命令来源。
    plugin_commands: PluginCommandSource,
    /// 是否可见：`ShellView` 只在可见时把它挂到覆盖层上。
    visible: bool,
    /// 每次打开自增：入场动画 id 带它，关掉再开必须重播。
    generation: u64,
    query: Entity<InputState>,
    /// 当前高亮项在**命中列表**中的下标（不是命令目录下标）。
    highlighted: usize,
    /// 当前 Scope 分类筛选（全部 / 导航 / 外观 / 工具）。
    scope: PaletteScope,
    /// Scope 选中底块滑行（140ms）。
    scope_indicator: InterruptibleTransition,
    /// Scope 切换代次（驱动列表内容淡入）。
    scope_seq: u64,
    /// 结果区外框高度过渡（320ms `DURATION_OPEN`）。
    list_height: InterruptibleTransition,
    /// 高亮行滑行填充（对齐 Kettu `glide-fill`：90ms ease-out）。
    selection_glide: GlideTransition,
    /// 上一次渲染的面板代次（打开时瞬移到首行，不从上次位置飞过来）。
    glide_generation: u64,
    /// 结果区滚动句柄（键盘翻页时把高亮行滚进视野）。
    scroll: ScrollHandle,
    on_run: CommandRunner,
    on_dismissed: PaletteDismissed,
    _query_observation: Subscription,
}

impl CommandPalette {
    /// 构造面板（默认关闭）。
    pub fn new(
        app_state: Entity<AppState>,
        plugin_commands: PluginCommandSource,
        on_run: CommandRunner,
        on_dismissed: PaletteDismissed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("搜索命令、页面或设置项"));
        // 输入即过滤：查询一变就把高亮拉回第一条，避免高亮停在越界位置。
        let query_observation = cx.subscribe(&query, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.highlighted = 0;
                cx.notify();
            }
        });

        Self {
            app_state,
            plugin_commands,
            visible: false,
            generation: 0,
            query,
            highlighted: 0,
            scope: PaletteScope::All,
            scope_indicator: InterruptibleTransition::new(0.0, Duration::from_millis(140)),
            scope_seq: 0,
            list_height: InterruptibleTransition::new(RESULTS_MAX_HEIGHT.as_f32(), DURATION_OPEN),
            selection_glide: GlideTransition::new(
                GlideRect::new(0., 0., 0., 44.),
                Duration::from_millis(90),
            ),
            glide_generation: 0,
            scroll: ScrollHandle::new(),
            on_run,
            on_dismissed,
            _query_observation: query_observation,
        }
    }

    /// 面板是否正在显示。
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// 打开面板：清空上次的查询、高亮回到第一条，并把焦点交给输入框。
    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.visible = true;
        self.generation = self.generation.wrapping_add(1);
        self.highlighted = 0;
        self.scope = PaletteScope::All;
        self.scope_indicator.set_immediate(0.0);
        self.list_height.set_immediate(RESULTS_MAX_HEIGHT.as_f32());
        self.scroll.set_offset(point(px(0.), px(0.)));
        let query = self.query.clone();
        query.update(cx, |input, cx| input.clean(window, cx));
        self.query.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    /// 关闭面板（焦点由调用方收回壳层）。
    pub fn close(&mut self, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        self.visible = false;
        cx.notify();
    }

    /// `⌘K`：呼出 / 收起。
    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.visible {
            self.close(cx);
        } else {
            self.open(window, cx);
        }
    }

    /// 当前查询串。
    fn query_text(&self, cx: &App) -> String {
        self.query.read(cx).value().to_string()
    }

    /// 当前完整命令目录（静态目录 + 插件动态入口）。
    pub fn catalog(&self, cx: &App) -> Vec<CommandItem> {
        let mut catalog: Vec<CommandItem> = COMMANDS.to_vec();
        catalog.extend((self.plugin_commands)(cx));
        catalog
    }

    /// 持久化的最近使用命令 id（最新在前）。
    fn recent_ids(&self, cx: &App) -> Vec<String> {
        self.app_state
            .read(cx)
            .config_snapshot()
            .command_palette
            .recent_command_ids
    }

    /// 当前查询与 Scope 下结果区要显示的行（空查询含「最近使用」分组）。
    pub fn rows(&self, cx: &App) -> Vec<PaletteRow> {
        let catalog = self.catalog(cx);
        let scoped: Vec<CommandItem> = catalog
            .into_iter()
            .filter(|item| self.scope.matches(item.category))
            .collect();
        build_rows(&self.query_text(cx), &self.recent_ids(cx), &scoped)
    }

    fn render_scopes(
        &mut self,
        motion_enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let now = Instant::now();
        self.scope_indicator
            .retarget(self.scope.index() as f32, now, !motion_enabled);
        if self.scope_indicator.is_running(now) {
            window.request_animation_frame();
        }
        let pos = self.scope_indicator.value_at(now);
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let chip_bg = if is_dark {
            gpui::white().alpha(0.10)
        } else {
            gpui::black().alpha(0.06)
        };
        let mut bar = h_flex().relative().items_center().child(
            div()
                .absolute()
                .left(px(pos * SCOPE_TAB_WIDTH))
                .top_0()
                .w(px(SCOPE_TAB_WIDTH))
                .h(px(26.))
                .rounded(px(7.))
                .bg(chip_bg),
        );
        for scope in PaletteScope::ALL {
            let active = self.scope == scope;
            bar = bar.child(
                div()
                    .id(SharedString::from(format!(
                        "command-palette-scope-{}",
                        scope.index()
                    )))
                    .w(px(SCOPE_TAB_WIDTH))
                    .h(px(26.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .font_weight(FontWeight(if active {
                        WEIGHT_MEDIUM
                    } else {
                        WEIGHT_NORMAL
                    }))
                    .text_color(if active {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .hover(|s| s.text_color(theme.foreground))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                            if this.scope != scope {
                                this.scope = scope;
                                this.highlighted = 0;
                                this.scope_seq = this.scope_seq.wrapping_add(1);
                                this.scroll.set_offset(point(px(0.), px(0.)));
                                cx.notify();
                            }
                        }),
                    )
                    .child(scope.label()),
            );
        }
        h_flex()
            .w_full()
            .px(px(8.))
            .py(px(6.))
            .border_b_1()
            .border_color(theme.border.alpha(0.5))
            .child(bar)
            .into_any_element()
    }

    /// 命中的命令（空查询时最近使用在前，其余保持 [`filter_commands`] 的顺序）。
    pub fn matched_commands(&self, cx: &App) -> Vec<CommandItem> {
        row_commands(&self.rows(cx))
    }

    /// 移动高亮（`↑` / `↓` 循环），并把目标行滚进视野。
    fn move_highlight(&mut self, delta: isize, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        let len = row_command_count(&rows);
        self.highlighted = step_highlight(self.highlighted, delta, len);
        if len > 0 {
            self.scroll
                .scroll_to_item(rendered_row_index(&rows, self.highlighted));
        }
        cx.notify();
    }

    /// 执行第 `index` 条命中项（键盘 `Enter` 与鼠标点击共用）。
    fn run_at(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let matched = self.matched_commands(cx);
        let Some(index) = clamp_highlight(index, matched.len()) else {
            return;
        };
        let Some(command) = matched.get(index).cloned() else {
            return;
        };
        self.highlighted = index;
        self.visible = false;
        cx.notify();
        tracing::debug!(command = ?command.id, "执行命令面板命令");
        let on_run = self.on_run.clone();
        // 推迟到本次更新结束：命令处理器会导航 / 写配置 / 调托盘，直接在当前
        // `Entity::update` 里做会触发 GPUI 的重入保护。
        let command_id = command.id.clone();
        cx.defer_in(window, move |_, window, cx| on_run(command_id, window, cx));
    }

    /// 关闭面板并把焦点还给壳层。
    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close(cx);
        let on_dismissed = self.on_dismissed.clone();
        on_dismissed(window, cx);
    }

    fn on_move_down(&mut self, _: &MoveDown, _window: &mut Window, cx: &mut Context<Self>) {
        self.move_highlight(1, cx);
        cx.stop_propagation();
    }

    fn on_move_up(&mut self, _: &MoveUp, _window: &mut Window, cx: &mut Context<Self>) {
        self.move_highlight(-1, cx);
        cx.stop_propagation();
    }

    fn on_escape(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss(window, cx);
        cx.stop_propagation();
    }

    fn on_enter(&mut self, _: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.highlighted;
        self.run_at(index, window, cx);
        cx.stop_propagation();
    }

    /// 遮罩 / 空白处点击关闭。面板本体自己 `stop_propagation`，不会误触。
    fn on_scrim_click(&mut self, _: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss(window, cx);
    }

    /// 一条命令。`index` 是高亮列表下标，鼠标点击时先落到高亮再执行。
    fn render_row(
        &self,
        index: usize,
        selected: bool,
        use_glide_layer: bool,
        command: &CommandItem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let title_color = theme.foreground;
        let muted = theme.muted_foreground;
        let mono = theme.mono_font_family.clone();
        let shortcut = command.shortcut_hint();
        let category = command.category.title();
        let selected_bg = theme.muted.alpha(if is_dark { 0.42 } else { 0.55 });
        let hover_bg = theme.muted.alpha(if is_dark { 0.24 } else { 0.30 });

        h_flex()
            .id(("command-palette-row", index))
            .w_full()
            .h(ROW_HEIGHT)
            .flex_shrink_0()
            .items_center()
            .gap(px(10.))
            .px(px(10.))
            .rounded(px(8.))
            .cursor_pointer()
            .when(selected && !use_glide_layer, |this| this.bg(selected_bg))
            .when(!selected, |this| this.hover(move |s| s.bg(hover_bg)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    this.run_at(index, window, cx);
                }),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_size(px(PALETTE_ROW_FONT_SIZE))
                            .line_height(px(PALETTE_ROW_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                            .text_color(title_color)
                            .child(command.title.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(PALETTE_SUBTITLE_FONT_SIZE))
                            .line_height(px(PALETTE_SUBTITLE_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_NORMAL))
                            .text_color(muted)
                            .child(command.subtitle.clone()),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(PALETTE_CAPTION_FONT_SIZE))
                    .line_height(px(PALETTE_CAPTION_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                    .text_color(muted.opacity(0.8))
                    .child(category),
            )
            .when_some(shortcut, |this, hint| {
                this.child(
                    div()
                        .flex_shrink_0()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(5.))
                        .border_1()
                        .border_color(theme.border)
                        .font_family(mono.clone())
                        .text_size(px(PALETTE_KEY_FONT_SIZE))
                        .line_height(px(PALETTE_KEY_LINE_HEIGHT))
                        .text_color(muted)
                        .child(hint),
                )
            })
            .into_any_element()
    }

    /// 分组标题（列表内的小灰字，不参与高亮）。
    fn render_section_header(id: ElementId, title: &'static str, cx: &App) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        div()
            .id(id)
            .w_full()
            .h(SECTION_HEADER_HEIGHT)
            .flex_shrink_0()
            .flex()
            .items_end()
            .px(px(14.))
            .pb(px(2.))
            .text_size(px(PALETTE_CAPTION_FONT_SIZE))
            .line_height(px(PALETTE_CAPTION_LINE_HEIGHT))
            .font_weight(FontWeight(WEIGHT_MEDIUM))
            .text_color(muted)
            .child(title)
            .into_any_element()
    }

    /// 分类标题。
    fn render_category_header(category: CommandCategory, cx: &App) -> AnyElement {
        Self::render_section_header(
            crate::ui::element_id("command-palette-category", category.key()),
            category.title(),
            cx,
        )
    }

    /// 「最近使用」分组标题。
    fn render_recent_header(cx: &App) -> AnyElement {
        Self::render_section_header(
            crate::ui::element_id("command-palette-section", "recent"),
            RECENT_SECTION_TITLE,
            cx,
        )
    }

    /// 结果区（分组标题 + 滑行高亮层 + 命令行；无结果时显示中文空状态）。
    fn render_results(
        &mut self,
        rows: &[PaletteRow],
        command_count: usize,
        motion_enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let selected_bg = theme.muted.alpha(if is_dark { 0.42 } else { 0.55 });

        if command_count == 0 {
            let query = self.query_text(cx);
            return v_flex()
                .w_full()
                .items_center()
                .gap(px(4.))
                .py(px(36.))
                .child(
                    Icon::new(IconName::Info)
                        .size_6()
                        .text_color(theme.muted_foreground),
                )
                .child(
                    div()
                        .text_size(px(PALETTE_ROW_FONT_SIZE))
                        .line_height(px(PALETTE_ROW_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_MEDIUM))
                        .text_color(theme.muted_foreground)
                        .child(format!("没有匹配「{}」的命令", query.trim())),
                )
                .child(
                    div()
                        .text_size(px(PALETTE_SUBTITLE_FONT_SIZE))
                        .line_height(px(PALETTE_SUBTITLE_LINE_HEIGHT))
                        .text_color(theme.muted_foreground)
                        .child(
                            "试试「插件中心」「深色」「快捷键」或英文别名（plugin / theme / quit）。",
                        ),
                )
                .into_any_element();
        }

        let highlighted = clamp_highlight(self.highlighted, command_count);
        let mut target_y = None;
        let mut cursor_y = 0.0f32;
        let mut scan_idx = 0usize;
        for row in rows {
            match row {
                PaletteRow::RecentHeader | PaletteRow::CategoryHeader(_) => {
                    cursor_y += SECTION_HEADER_HEIGHT.as_f32();
                }
                PaletteRow::Command(_) => {
                    if Some(scan_idx) == highlighted {
                        target_y = Some(cursor_y);
                    }
                    cursor_y += ROW_HEIGHT.as_f32();
                    scan_idx += 1;
                }
            }
        }
        let now = Instant::now();
        let fresh_open = self.glide_generation != self.generation;
        self.glide_generation = self.generation;
        let rect = GlideRect::new(0.0, target_y.unwrap_or(0.0), 0.0, ROW_HEIGHT.as_f32());
        self.selection_glide
            .retarget(rect, target_y.is_some(), now, !motion_enabled || fresh_open);
        let target_h = (cursor_y + 12.0).clamp(44.0, RESULTS_MAX_HEIGHT.as_f32());
        self.list_height
            .retarget(target_h, now, !motion_enabled || fresh_open);
        if self.selection_glide.is_running(now) || self.list_height.is_running(now) {
            window.request_animation_frame();
        }
        let anim_list_h = self.list_height.value_at(now);
        let glide_rect = self.selection_glide.rect_at(now);
        let glide_opacity = self.selection_glide.opacity_at(now);
        let use_glide_layer = glide_opacity > 0.001 && target_y.is_some();

        let mut elements: Vec<AnyElement> = Vec::with_capacity(rows.len());
        let mut command_index = 0usize;
        for row in rows {
            match row {
                PaletteRow::RecentHeader => elements.push(Self::render_recent_header(cx)),
                PaletteRow::CategoryHeader(category) => {
                    elements.push(Self::render_category_header(*category, cx));
                }
                PaletteRow::Command(command) => {
                    elements.push(self.render_row(
                        command_index,
                        Some(command_index) == highlighted,
                        use_glide_layer,
                        command,
                        cx,
                    ));
                    command_index += 1;
                }
            }
        }

        let inner = v_flex()
            .relative()
            .w_full()
            .when(use_glide_layer, |this| {
                this.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(glide_rect.y))
                        .h(px(glide_rect.height))
                        .rounded(px(8.))
                        .bg(selected_bg)
                        .opacity(glide_opacity),
                )
            })
            .children(elements);

        let inner_el = if motion_enabled {
            inner
                .with_animation(
                    transition_id("command-palette-scope-rows", "", self.scope_seq),
                    Animation::new(Duration::from_millis(140)).with_easing(ease_standard),
                    |this, delta| this.opacity(0.3 + 0.7 * delta),
                )
                .into_any_element()
        } else {
            inner.into_any_element()
        };

        v_flex()
            .id("command-palette-results")
            .w_full()
            .h(px(anim_list_h))
            .max_h(RESULTS_MAX_HEIGHT)
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px(px(6.))
            .py(px(6.))
            .child(inner_el)
            .into_any_element()
    }

    /// 底部操作提示。
    fn render_footer(&self, count: usize, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;

        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .px(px(14.))
            .py(px(8.))
            .border_t_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_size(px(PALETTE_CAPTION_FONT_SIZE))
                    .line_height(px(PALETTE_CAPTION_LINE_HEIGHT))
                    .text_color(muted)
                    .child("↑↓ 选择 · ↩ 执行 · esc 关闭"),
            )
            .child(
                div()
                    .text_size(px(PALETTE_CAPTION_FONT_SIZE))
                    .line_height(px(PALETTE_CAPTION_LINE_HEIGHT))
                    .text_color(muted)
                    .child(format!("{count} 条命令")),
            )
            .into_any_element()
    }
}

impl Render for CommandPalette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let motion_enabled = !self.app_state.read(cx).reduce_motion();
        let generation = self.generation;
        let theme = cx.theme();
        let rows = self.rows(cx);
        let count = row_command_count(&rows);

        // ── 遮罩：半透明暗色，点击关闭，走 `motion::animated_fade_overlay` ──
        let scrim = animated_fade_overlay(
            transition_id("command-palette", "scrim", generation),
            motion_enabled,
            div()
                .id("command-palette-scrim")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .bg(black().opacity(SCRIM_OPACITY)),
        );

        // ── 面板：宽 540 / 圆角 12 / 居上弹出，走 `motion::animated_enter_flow` ──
        let panel_bg: Hsla = if theme.mode.is_dark() {
            gpui::rgb(0x1c1c1f).into()
        } else {
            theme.background
        };
        let panel = v_flex()
            .id("command-palette-panel")
            .w(PALETTE_WIDTH)
            .rounded(PALETTE_RADIUS)
            .bg(panel_bg)
            .border_1()
            .border_color(theme.border.alpha(0.65))
            .shadow(vec![
                box_shadow(0., 18., 48., 0., black().opacity(0.22)),
                box_shadow(0., 3., 10., 0., black().opacity(0.08)),
            ])
            .overflow_hidden()
            // 点击面板内部不关闭；只阻断冒泡，不影响行自己的点击。
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            // `↑`/`↓`/`Enter`/`Esc` 在捕获阶段截获：输入框里这些键有自己的
            // 绑定（移动光标 / 提交 / 清空），捕获阶段先拿到才不会打架。
            .capture_action(cx.listener(Self::on_move_down))
            .capture_action(cx.listener(Self::on_move_up))
            .capture_action(cx.listener(Self::on_escape))
            .capture_action(cx.listener(Self::on_enter))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .px(px(14.))
                    .py(px(12.))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        Icon::new(IconName::Search)
                            .size_4()
                            .text_color(theme.muted_foreground),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.query)
                                .appearance(false)
                                .bordered(false)
                                .text_size(px(PALETTE_INPUT_FONT_SIZE))
                                .line_height(px(PALETTE_INPUT_LINE_HEIGHT)),
                        ),
                    ),
            )
            .child(self.render_scopes(motion_enabled, window, cx))
            .child(self.render_results(&rows, count, motion_enabled, window, cx))
            .child(self.render_footer(count, cx));

        let panel = animated_enter_flow(
            transition_id("command-palette", "panel", generation),
            motion_enabled,
            div().w_full().flex().justify_center().child(panel),
        );

        div()
            .id("command-palette-overlay")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .pt(PALETTE_TOP)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_scrim_click))
            .child(scrim)
            .child(panel)
    }
}

// 说明：逐个导入，避免 `use super::*` 把 gpui 的 `test` 属性宏带进来。
#[cfg(test)]
mod tests {
    use std::{borrow::Cow, collections::BTreeSet};

    use melody_core::config::{CommandPaletteSettings, COMMAND_PALETTE_RECENT_MAX};

    use super::{
        build_rows, clamp_highlight, filter_commands, rendered_row_index, resolve_recent_commands,
        row_command_count, row_commands, step_highlight, CommandCategory, CommandId, CommandItem,
        PaletteRow, COMMANDS, PALETTE_RADIUS, PALETTE_WIDTH, RECENT_SECTION_TITLE,
    };
    use crate::settings::SettingsEntry;

    fn index_of(id: CommandId) -> usize {
        COMMANDS
            .iter()
            .position(|command| command.id == id)
            .unwrap_or_else(|| panic!("命令目录里缺少 {id:?}"))
    }

    fn command_ids(rows: &[PaletteRow]) -> Vec<CommandId> {
        row_commands(rows)
            .into_iter()
            .map(|command| command.id)
            .collect()
    }

    #[test]
    fn catalog_is_grouped_and_has_no_duplicate_ids() {
        let mut ids = BTreeSet::new();
        let mut titles = BTreeSet::new();
        let mut previous: Option<CommandCategory> = None;
        let mut seen_categories = BTreeSet::new();

        for command in COMMANDS.iter() {
            assert!(
                ids.insert(command.id.clone()),
                "命令 id 重复：{:?}",
                command.id
            );
            assert!(
                titles.insert(command.title.clone()),
                "命令标题重复：{}",
                command.title
            );
            assert!(!command.title.trim().is_empty());
            assert!(
                !command.title.is_ascii(),
                "{} 的标题必须是中文",
                command.title
            );
            assert!(
                !command.subtitle.is_ascii(),
                "{} 的副标题必须是中文",
                command.subtitle
            );
            assert!(
                !command.keywords.is_empty(),
                "{} 缺少搜索别名",
                command.title
            );

            // 分类必须是连续段，且顺序与 `CommandCategory::ALL` 一致。
            if previous != Some(command.category) {
                assert!(
                    !seen_categories.contains(&command.category),
                    "分类 {} 出现了两段",
                    command.category.title()
                );
                seen_categories.insert(command.category);
                previous = Some(command.category);
            }
        }

        // 插件分类是动态追加的，静态目录只覆盖其余三类。
        assert_eq!(seen_categories.len(), CommandCategory::ALL.len() - 1);
        assert!(!seen_categories.contains(&CommandCategory::Plugins));
        for category in CommandCategory::ALL {
            assert!(!category.title().is_empty());
            assert!(!category.key().is_empty());
        }
    }

    #[test]
    fn catalog_covers_the_spec_high_frequency_commands() {
        for required in [
            CommandId::OpenSettingsGeneral,
            CommandId::OpenSettingsAppearance,
            CommandId::OpenSettingsChat,
            CommandId::OpenSettingsAgents,
            CommandId::OpenSettingsMcpServers,
            CommandId::OpenSettingsWorkflows,
            CommandId::OpenSettingsNotifications,
            CommandId::OpenSettingsLayout,
            CommandId::OpenSettingsShortcuts,
            CommandId::OpenSettingsPreview,
            CommandId::OpenSettingsAbout,
            CommandId::OpenSettingsConfigIo,
            CommandId::OpenSettingsReset,
            CommandId::OpenPluginHub,
            CommandId::OpenWorkbench,
            CommandId::NewWorkbenchSession,
            CommandId::OpenSearchMessages,
            CommandId::OpenOverview,
            CommandId::OpenArtifacts,
            CommandId::OpenRoutines,
            CommandId::OpenUsage,
            CommandId::OpenBot,
            CommandId::ToggleWorkbenchTerminal,
            CommandId::ToggleWorkbenchContextPanel,
            CommandId::ToggleWorkbenchSplit,
            CommandId::ToggleSidebar,
            CommandId::ThemeLight,
            CommandId::ThemeDark,
            CommandId::ThemeSystem,
            CommandId::ToggleVibrancy,
            CommandId::ToggleReduceMotion,
            CommandId::CheckForUpdates,
            CommandId::SendTestNotification,
            CommandId::Quit,
        ] {
            assert!(COMMANDS.iter().any(|command| command.id == required));
        }
        assert_eq!(COMMANDS.len(), 34);
    }

    #[test]
    fn search_messages_command_is_searchable_and_has_shortcut() {
        let command = &COMMANDS[index_of(CommandId::OpenSearchMessages)];
        assert_eq!(command.title, "搜索消息");
        assert_eq!(command.category, CommandCategory::Navigation);
        assert_eq!(command.shortcut, Some("open-message-search"));
        assert!(command.shortcut_hint().is_some());
        assert_eq!(
            filter_commands("搜索消息", &COMMANDS).first().copied(),
            Some(index_of(CommandId::OpenSearchMessages))
        );
        assert!(filter_commands("全文检索", &COMMANDS)
            .contains(&index_of(CommandId::OpenSearchMessages)));
        assert!(filter_commands("messages", &COMMANDS)
            .contains(&index_of(CommandId::OpenSearchMessages)));
    }

    #[test]
    fn catalog_covers_every_settings_page() {
        // `⌘K` / `Ctrl+K` 必须能直接跳到全部 12 个设置页（侧栏分组里的每一项）。
        // 期望值逐一列出、并与 `SettingsEntry::ALL` 对账：新增设置页而忘了
        // 补命令时，这里会先失败。
        let expected = [
            (SettingsEntry::General, "设置：常规"),
            (SettingsEntry::Appearance, "设置：外观"),
            (SettingsEntry::Chat, "设置：对话"),
            (SettingsEntry::Agents, "设置：Agents"),
            (SettingsEntry::McpServers, "设置：MCP 服务器"),
            (SettingsEntry::Workflows, "设置：工作流"),
            (SettingsEntry::Notifications, "设置：通知"),
            (SettingsEntry::LayoutAndTabs, "设置：布局与标签页"),
            (SettingsEntry::Shortcuts, "设置：快捷键"),
            (SettingsEntry::Preview, "设置：组件预览"),
            (SettingsEntry::About, "设置：关于"),
            (SettingsEntry::ConfigImportExport, "设置：配置导入导出"),
            (SettingsEntry::ResetAndCleanup, "设置：重置与清理"),
        ];
        assert_eq!(expected.len(), SettingsEntry::ALL.len());
        for entry in SettingsEntry::ALL {
            assert!(
                expected.iter().any(|(expected, _)| *expected == entry),
                "测试表漏了设置页：{}（{}）",
                entry.title(),
                entry.key()
            );
        }

        for (entry, title) in expected {
            let matches: Vec<CommandItem> = filter_commands(title, &COMMANDS)
                .into_iter()
                .filter_map(|index| COMMANDS.get(index).cloned())
                .collect();
            assert!(
                matches
                    .first()
                    .is_some_and(|command| command.title == title),
                "命令面板缺少「{title}」（设置页：{}）",
                entry.title()
            );
        }
        // Agents 设置命令：标题、关键词与搜索排序（与设置页标题对账）。
        let agents = &COMMANDS[index_of(CommandId::OpenSettingsAgents)];
        assert_eq!(agents.title, "设置：Agents");
        assert_eq!(agents.subtitle, "浏览内置预设、检测本机安装与自定义 Agent");
        assert_eq!(agents.category, CommandCategory::Navigation);
        for keyword in [
            "agent",
            "agents",
            "预设",
            "检测",
            "已就绪",
            "未找到",
            "官网",
        ] {
            assert!(
                agents.keywords.contains(&keyword),
                "Agents 设置命令缺少关键词：{keyword}"
            );
        }
        assert_eq!(
            filter_commands("设置：Agents", &COMMANDS).first().copied(),
            Some(index_of(CommandId::OpenSettingsAgents))
        );
        assert!(
            filter_commands("agents", &COMMANDS).contains(&index_of(CommandId::OpenSettingsAgents))
        );

        // 工作流页与 MCP 服务器页已列入 `SettingsEntry::ALL`，这里再核对
        // 工作流命令的文案、关键词与搜索排序。
        let workflows = &COMMANDS[index_of(CommandId::OpenSettingsWorkflows)];
        assert_eq!(workflows.title, "设置：工作流");
        assert_eq!(workflows.subtitle, "内置模板、自定义步骤与当前工作流");
        assert_eq!(workflows.category, CommandCategory::Navigation);
        for keyword in ["workflow", "工作流", "模板", "步骤"] {
            assert!(
                workflows.keywords.contains(&keyword),
                "工作流设置命令缺少关键词：{keyword}"
            );
        }
        assert_eq!(
            filter_commands("设置：工作流", &COMMANDS).first().copied(),
            Some(index_of(CommandId::OpenSettingsWorkflows))
        );
        assert!(filter_commands("工作流", &COMMANDS)
            .contains(&index_of(CommandId::OpenSettingsWorkflows)));

        // MCP 服务器命令：文案、关键词与搜索排序。
        let mcp = &COMMANDS[index_of(CommandId::OpenSettingsMcpServers)];
        assert_eq!(mcp.title, "设置：MCP 服务器");
        assert_eq!(mcp.subtitle, "配置注入会话的 stdio / http / sse MCP 服务器");
        assert_eq!(mcp.category, CommandCategory::Navigation);
        for keyword in ["mcp", "mcp server", "stdio", "sse", "服务器"] {
            assert!(
                mcp.keywords.contains(&keyword),
                "MCP 服务器设置命令缺少关键词：{keyword}"
            );
        }
        assert_eq!(
            filter_commands("设置：MCP 服务器", &COMMANDS)
                .first()
                .copied(),
            Some(index_of(CommandId::OpenSettingsMcpServers))
        );
        assert!(filter_commands("mcp", &COMMANDS)
            .contains(&index_of(CommandId::OpenSettingsMcpServers)));

        // 两条新增命令的 id 必须真的接通（执行逻辑在 `shell/mod.rs`）。
        assert_eq!(
            COMMANDS[index_of(CommandId::OpenSettingsConfigIo)].title,
            "设置：配置导入导出"
        );
        assert_eq!(
            COMMANDS[index_of(CommandId::OpenSettingsReset)].title,
            "设置：重置与清理"
        );
        // 插件中心已经从「设置」里解耦成独立一级页面：命令文案与关键词同步。
        let hub = &COMMANDS[index_of(CommandId::OpenPluginHub)];
        assert_eq!(hub.title, "插件中心");
        assert_eq!(hub.subtitle, "管理已安装插件与浏览插件市场");
        for keyword in ["plugin", "插件", "市场", "marketplace"] {
            assert!(
                hub.keywords.contains(&keyword),
                "插件中心命令缺少关键词：{keyword}"
            );
        }
        assert!(filter_commands("市场", &COMMANDS).contains(&index_of(CommandId::OpenPluginHub)));
    }

    #[test]
    fn catalog_covers_every_kettu_page() {
        let expected = [
            (CommandId::OpenOverview, "总览"),
            (CommandId::OpenArtifacts, "产物"),
            (CommandId::OpenRoutines, "定时任务"),
            (CommandId::OpenUsage, "用量"),
            (CommandId::OpenBot, "Bot 快捷启动"),
        ];
        for (id, title) in expected {
            let command = &COMMANDS[index_of(id.clone())];
            assert_eq!(command.title, title);
            assert_eq!(command.category, CommandCategory::Navigation);
            assert!(!command.title.is_ascii(), "{title} 的标题必须含中文");
            assert!(!command.subtitle.is_ascii(), "{title} 的副标题必须含中文");
            assert!(!command.keywords.is_empty(), "{title} 缺少搜索别名");
            assert_eq!(
                filter_commands(title, &COMMANDS).first().copied(),
                Some(index_of(id)),
                "按标题「{title}」搜索必须把该页面排在第一位"
            );
        }
        // 英文别名与中文关键词都能命中对应页面。
        assert_eq!(
            filter_commands("overview", &COMMANDS).first().copied(),
            Some(index_of(CommandId::OpenOverview))
        );
        assert_eq!(
            filter_commands("artifacts", &COMMANDS).first().copied(),
            Some(index_of(CommandId::OpenArtifacts))
        );
        assert_eq!(
            filter_commands("routines", &COMMANDS).first().copied(),
            Some(index_of(CommandId::OpenRoutines))
        );
        assert_eq!(
            filter_commands("usage", &COMMANDS).first().copied(),
            Some(index_of(CommandId::OpenUsage))
        );
        assert_eq!(
            filter_commands("bot", &COMMANDS).first().copied(),
            Some(index_of(CommandId::OpenBot))
        );
        assert!(filter_commands("定时任务", &COMMANDS).contains(&index_of(CommandId::OpenRoutines)));
        assert!(filter_commands("用量", &COMMANDS).contains(&index_of(CommandId::OpenUsage)));
    }

    #[test]
    fn shortcut_hints_come_from_the_single_shortcut_table() {
        let sidebar = &COMMANDS[index_of(CommandId::ToggleSidebar)];
        let hint = sidebar
            .shortcut_hint()
            .unwrap_or_else(|| panic!("侧边栏命令必须带快捷键提示"));
        assert!(!hint.is_empty());
        if cfg!(target_os = "macos") {
            assert!(hint.starts_with('⌘'), "macOS 键位必须以 ⌘ 起头：{hint}");
            assert!(!hint.contains('+'), "macOS 键位不用 + 分隔：{hint}");
        } else {
            assert!(
                hint.starts_with("Ctrl"),
                "非 macOS 键位必须以 Ctrl 起头：{hint}"
            );
            assert!(hint.contains("Ctrl+"), "非 macOS 键位必须用 + 分隔：{hint}");
        }
        // 无快捷键的命令不显示提示。
        assert_eq!(
            COMMANDS[index_of(CommandId::OpenSettingsAppearance)].shortcut_hint(),
            None
        );
        // 提示的 id 必须真的存在于静态表里（拼错时这里会失败）。
        for command in COMMANDS.iter() {
            if let Some(spec_id) = command.shortcut {
                assert!(
                    crate::shortcuts::SHORTCUT_SPECS
                        .iter()
                        .any(|spec| spec.id == spec_id),
                    "{} 引用了不存在的快捷键 {spec_id}",
                    command.title
                );
                assert!(command.shortcut_hint().is_some());
            }
        }
    }

    #[test]
    fn empty_query_returns_the_catalog_in_category_order() {
        assert_eq!(
            filter_commands("", &COMMANDS),
            (0..COMMANDS.len()).collect::<Vec<_>>()
        );
        assert_eq!(
            filter_commands("   \t ", &COMMANDS),
            (0..COMMANDS.len()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn title_prefix_beats_contains_which_beats_keywords() {
        // 「插件中心」标题前缀命中且只有它一条。
        let matched = filter_commands("插件", &COMMANDS);
        assert_eq!(
            matched.first().copied(),
            Some(index_of(CommandId::OpenPluginHub)),
            "标题前缀必须排在关键字命中之前"
        );
        assert_eq!(matched.len(), 1, "「插件」现在只能命中插件中心");

        // 三个配色命令与「设置：外观」只有关键字「主题」命中。
        let themed = filter_commands("主题", &COMMANDS);
        for id in [
            CommandId::ThemeLight,
            CommandId::ThemeDark,
            CommandId::ThemeSystem,
            CommandId::OpenSettingsAppearance,
        ] {
            let index = index_of(id.clone());
            assert!(themed.contains(&index), "{id:?} 应被关键字命中");
        }

        // 标题包含（70）> 关键字（20）：「检查更新」标题含「更新」，
        // 「设置：关于」只在别名里写了「检查更新」。
        let updates = filter_commands("更新", &COMMANDS);
        let check = index_of(CommandId::CheckForUpdates);
        let about = index_of(CommandId::OpenSettingsAbout);
        let check_position = updates.iter().position(|index| *index == check);
        let about_position = updates.iter().position(|index| *index == about);
        assert!(
            check_position < about_position,
            "标题包含必须排在关键字命中之前：{updates:?}"
        );
    }

    #[test]
    fn all_settings_commands_rank_by_prefix_before_others() {
        let matched = filter_commands("设置", &COMMANDS);
        let settings_ids = [
            CommandId::OpenSettingsGeneral,
            CommandId::OpenSettingsAppearance,
            CommandId::OpenSettingsChat,
            CommandId::OpenSettingsAgents,
            CommandId::OpenSettingsMcpServers,
            CommandId::OpenSettingsWorkflows,
            CommandId::OpenSettingsNotifications,
            CommandId::OpenSettingsLayout,
            CommandId::OpenSettingsShortcuts,
            CommandId::OpenSettingsPreview,
            CommandId::OpenSettingsAbout,
            CommandId::OpenSettingsConfigIo,
            CommandId::OpenSettingsReset,
        ];
        // 前十二项按目录顺序就是十二个设置页（同分 → 稳定排序保持目录顺序）。
        let expected: Vec<usize> = settings_ids.iter().map(|id| index_of(id.clone())).collect();
        assert_eq!(&matched[..expected.len()], expected.as_slice());
    }

    #[test]
    fn multiple_terms_are_anded_and_split_on_whitespace() {
        let matched = filter_commands("设置 快捷键", &COMMANDS);
        assert_eq!(
            matched,
            vec![index_of(CommandId::OpenSettingsShortcuts)],
            "两个词都必须在同一条命令里命中"
        );
        // 「设置：外观」确实带「毛玻璃」别名，所以这两个词必须能一起命中。
        assert_eq!(
            filter_commands("设置 毛玻璃", &COMMANDS),
            vec![index_of(CommandId::OpenSettingsAppearance)]
        );
        // 两边各命中一半、但没有任何一条命令同时命中 → 空结果。
        assert!(filter_commands("设置 网格", &COMMANDS).is_empty());
        // 多余的空白不影响分词。
        assert_eq!(
            filter_commands("  设置   快捷键  ", &COMMANDS),
            vec![index_of(CommandId::OpenSettingsShortcuts)]
        );
    }

    #[test]
    fn matching_is_case_insensitive() {
        assert_eq!(
            filter_commands("PLUGIN", &COMMANDS),
            filter_commands("plugin", &COMMANDS)
        );
        assert_eq!(
            filter_commands("Sidebar", &COMMANDS),
            filter_commands("sidebar", &COMMANDS)
        );
        assert!(!filter_commands("PLUGIN", &COMMANDS).is_empty());
        assert_eq!(
            filter_commands("QUIT", &COMMANDS),
            vec![index_of(CommandId::Quit)]
        );
    }

    #[test]
    fn unmatched_query_returns_nothing() {
        assert!(filter_commands("zzzz", &COMMANDS).is_empty());
        assert!(filter_commands("不存在的命令", &COMMANDS).is_empty());
        assert!(filter_commands("grid zzzz", &COMMANDS).is_empty());
    }

    #[test]
    fn results_are_unique_and_within_bounds() {
        for query in ["", "a", "设置", "通知", "cmd", "插件 设置"] {
            let matched = filter_commands(query, &COMMANDS);
            let unique: BTreeSet<usize> = matched.iter().copied().collect();
            assert_eq!(unique.len(), matched.len(), "查询 {query} 出现重复结果");
            assert!(matched.iter().all(|index| *index < COMMANDS.len()));
        }
    }

    #[test]
    fn highlight_steps_wrap_around_both_ends() {
        assert_eq!(step_highlight(0, 1, 3), 1);
        assert_eq!(step_highlight(2, 1, 3), 0, "到底部必须回卷到第一条");
        assert_eq!(step_highlight(0, -1, 3), 2, "到顶部必须回卷到最后一条");
        assert_eq!(step_highlight(1, -1, 3), 0);
        assert_eq!(step_highlight(0, 1, 0), 0, "空列表不能越界");
        assert_eq!(step_highlight(0, -1, 0), 0);
        // 大幅移动也只落在范围内。
        assert_eq!(step_highlight(1, 10, 4), 3);
        assert_eq!(step_highlight(1, -10, 4), 3);
    }

    #[test]
    fn highlight_is_clamped_when_the_result_set_shrinks() {
        // 24 条时高亮在 5，查询缩小到 1 条：夹到 0，按 Enter 仍然有东西可执行。
        assert_eq!(clamp_highlight(0, 18), Some(0));
        assert_eq!(clamp_highlight(5, 2), Some(1));
        assert_eq!(clamp_highlight(usize::MAX, 1), Some(0));
        assert_eq!(clamp_highlight(3, 0), None, "空结果没有可执行的命令");
    }

    #[test]
    fn rendered_row_index_accounts_for_category_headers_and_recent_section() {
        let rows = build_rows("", &[], &COMMANDS);
        // 目录从「导航」开始：第一行前有一条分类标题。
        assert_eq!(rendered_row_index(&rows, 0), 1);
        // 导航段有 20 条（工作台 + 新建会话 + 5 个 Kettu 页面 + 12 个设置页
        // + 插件中心）：外观与视图的第一条前再插一条标题。
        let appearance = index_of(CommandId::ToggleWorkbenchTerminal);
        assert_eq!(rendered_row_index(&rows, appearance), appearance + 2);
        assert_eq!(rendered_row_index(&rows, appearance + 1), appearance + 3);
        // 工具与系统段：前两段 + 三条标题的偏移。
        let tools = index_of(CommandId::CheckForUpdates);
        assert_eq!(rendered_row_index(&rows, tools), tools + 3);
        assert_eq!(rendered_row_index(&rows, tools + 1), tools + 4);
        // 过滤到只剩一个分类时只有一条标题。
        let subset = build_rows("quit", &[], &COMMANDS);
        assert_eq!(row_commands(&subset).len(), 1);
        assert_eq!(rendered_row_index(&subset, 0), 1);

        // 有最近使用时，最近命令紧跟「最近使用」标题，下方的分类标题继续计入偏移。
        let rows = build_rows("", &[CommandId::ToggleSidebar.storage_key()], &COMMANDS);
        assert!(matches!(rows.first(), Some(PaletteRow::RecentHeader)));
        assert_eq!(
            rendered_row_index(&rows, 0),
            1,
            "第一条最近命令在标题下一行"
        );
        assert!(matches!(
            rows.get(2),
            Some(PaletteRow::CategoryHeader(CommandCategory::Navigation))
        ));
        assert_eq!(
            rendered_row_index(&rows, 1),
            3,
            "最近段之后是分类标题与其余命令"
        );
        assert_eq!(
            rendered_row_index(&rows, rows.len()),
            rows.len() - 1,
            "越界时落到最后一行"
        );
    }

    #[test]
    fn layout_tokens_match_the_spec() {
        assert!((PALETTE_WIDTH.as_f32() - 540.0).abs() < f32::EPSILON);
        assert!((PALETTE_RADIUS.as_f32() - 12.0).abs() < f32::EPSILON);
        assert_eq!(RECENT_SECTION_TITLE, "最近使用");
    }

    #[test]
    fn storage_keys_are_unique_and_ascii() {
        let mut keys = BTreeSet::new();
        for command in COMMANDS.iter() {
            let key = command.id.storage_key();
            assert!(!key.is_empty(), "{:?} 缺少存储 key", command.id);
            assert!(key.is_ascii(), "存储 key 必须是 ASCII：{key}");
            assert!(keys.insert(key.clone()), "存储 key 重复：{key}");
        }
        let plugin_page = CommandId::OpenPluginPage("melody.notes".to_string());
        let plugin_settings = CommandId::OpenPluginSettings {
            id: "melody.notes".to_string(),
            name: "文档库".to_string(),
        };
        assert!(plugin_page.is_dynamic());
        assert!(plugin_settings.is_dynamic());
        assert_ne!(plugin_page.storage_key(), plugin_settings.storage_key());
        for command in COMMANDS.iter() {
            assert!(!command.id.is_dynamic(), "{} 是内置命令", command.title);
        }
    }

    #[test]
    fn recent_ids_resolve_unknown_and_plugin_ids_are_skipped() {
        let mut catalog = COMMANDS.to_vec();
        catalog.push(CommandItem {
            id: CommandId::OpenPluginPage("melody.notes".to_string()),
            title: Cow::Borrowed("插件：文档库"),
            subtitle: Cow::Borrowed("打开插件页面"),
            category: CommandCategory::Plugins,
            keywords: &["plugin", "插件"],
            shortcut: None,
        });
        catalog.push(CommandItem {
            id: CommandId::OpenPluginSettings {
                id: "melody.notes".to_string(),
                name: "文档库".to_string(),
            },
            title: Cow::Borrowed("设置：插件 · 文档库"),
            subtitle: Cow::Borrowed("插件设置"),
            category: CommandCategory::Plugins,
            keywords: &["plugin", "插件", "设置"],
            shortcut: None,
        });

        let recent_ids = vec![
            "  toggle-sidebar  ".to_string(),
            "missing-command".to_string(),
            "open-plugin-page:melody.notes".to_string(),
            "open-plugin-settings:melody.notes".to_string(),
            "theme-dark".to_string(),
            "toggle-sidebar".to_string(),
            String::new(),
        ];
        let resolved = resolve_recent_commands(&recent_ids, &catalog);
        let ids: Vec<CommandId> = resolved.iter().map(|command| command.id.clone()).collect();
        assert_eq!(ids, vec![CommandId::ToggleSidebar, CommandId::ThemeDark]);

        // 全是未知 / 插件 id 时不出现空的「最近使用」分组，完整目录照常显示。
        let rows = build_rows(
            "",
            &[
                "missing-command".to_string(),
                "open-plugin-page:melody.notes".to_string(),
                "open-plugin-settings:melody.notes".to_string(),
            ],
            &catalog,
        );
        assert!(rows
            .iter()
            .all(|row| !matches!(row, PaletteRow::RecentHeader)));
        assert_eq!(row_commands(&rows).len(), catalog.len());
        assert!(rows
            .iter()
            .any(|row| matches!(row, PaletteRow::CategoryHeader(CommandCategory::Plugins))));

        // 防御性上限：即使外部传入超长列表也只解析前 8 条合法命令。
        let many: Vec<String> = COMMANDS
            .iter()
            .take(COMMAND_PALETTE_RECENT_MAX + 3)
            .map(|command| command.id.storage_key())
            .collect();
        assert_eq!(
            resolve_recent_commands(&many, &COMMANDS).len(),
            COMMAND_PALETTE_RECENT_MAX
        );
    }

    #[test]
    fn empty_query_shows_recent_section_above_full_list_without_duplicates() {
        let recent_ids = vec![
            CommandId::ToggleSidebar.storage_key(),
            CommandId::ThemeDark.storage_key(),
        ];
        let rows = build_rows("", &recent_ids, &COMMANDS);
        assert!(matches!(rows.first(), Some(PaletteRow::RecentHeader)));
        assert!(matches!(
            rows.get(1),
            Some(PaletteRow::Command(command)) if command.id == CommandId::ToggleSidebar
        ));
        assert!(matches!(
            rows.get(2),
            Some(PaletteRow::Command(command)) if command.id == CommandId::ThemeDark
        ));

        let ids = command_ids(&rows);
        assert_eq!(ids[0], CommandId::ToggleSidebar);
        assert_eq!(ids[1], CommandId::ThemeDark);
        assert_eq!(ids.len(), COMMANDS.len(), "最近使用命令不在下方重复出现");
        let unique: BTreeSet<CommandId> = ids.iter().cloned().collect();
        assert_eq!(unique.len(), ids.len(), "组合列表里不能有重复命令");

        // 下方仍是按分类排序的完整剩余目录（跳过最近使用过的两条）。
        let expected_rest: Vec<CommandId> = COMMANDS
            .iter()
            .filter(|command| {
                command.id != CommandId::ToggleSidebar && command.id != CommandId::ThemeDark
            })
            .map(|command| command.id.clone())
            .collect();
        assert_eq!(&ids[2..], expected_rest.as_slice());
        for category in [
            CommandCategory::Navigation,
            CommandCategory::AppearanceAndView,
            CommandCategory::ToolsAndSystem,
        ] {
            assert_eq!(
                rows.iter()
                    .filter(
                        |row| matches!(row, PaletteRow::CategoryHeader(seen) if *seen == category)
                    )
                    .count(),
                1,
                "{} 分组标题应保留在完整列表里",
                category.title()
            );
        }

        // 键盘导航覆盖整个组合列表（最近使用 + 剩余目录）。
        let count = row_command_count(&rows);
        assert_eq!(count, COMMANDS.len());
        assert_eq!(step_highlight(count - 1, 1, count), 0);
        assert_eq!(step_highlight(0, -1, count), count - 1);
        assert_eq!(clamp_highlight(count + 5, count), Some(count - 1));
    }

    #[test]
    fn empty_query_omits_category_headers_fully_covered_by_recent() {
        let tools_ids: Vec<String> = COMMANDS
            .iter()
            .filter(|command| command.category == CommandCategory::ToolsAndSystem)
            .map(|command| command.id.storage_key())
            .collect();
        assert!(!tools_ids.is_empty());
        assert!(tools_ids.len() <= COMMAND_PALETTE_RECENT_MAX);

        let rows = build_rows("", &tools_ids, &COMMANDS);
        assert!(matches!(rows.first(), Some(PaletteRow::RecentHeader)));
        assert!(!rows.iter().any(|row| matches!(
            row,
            PaletteRow::CategoryHeader(CommandCategory::ToolsAndSystem)
        )));
        assert!(rows
            .iter()
            .any(|row| matches!(row, PaletteRow::CategoryHeader(CommandCategory::Navigation))));
        assert!(rows.iter().any(|row| matches!(
            row,
            PaletteRow::CategoryHeader(CommandCategory::AppearanceAndView)
        )));
        assert_eq!(row_command_count(&rows), COMMANDS.len());
    }

    #[test]
    fn invoking_a_command_moves_it_to_front_of_recent() {
        let mut settings = CommandPaletteSettings::default();
        assert!(settings.record_recent(&CommandId::ThemeDark.storage_key()));
        assert!(settings.record_recent(&CommandId::ToggleSidebar.storage_key()));
        assert!(settings.record_recent(&CommandId::OpenSettingsGeneral.storage_key()));

        let rows = build_rows("", settings.recent(), &COMMANDS);
        assert_eq!(
            &command_ids(&rows)[..3],
            &[
                CommandId::OpenSettingsGeneral,
                CommandId::ToggleSidebar,
                CommandId::ThemeDark
            ]
        );

        // 再次执行较早用过的命令：移到最前，列表去重且总条数不变。
        assert!(settings.record_recent(&CommandId::ThemeDark.storage_key()));
        let rows = build_rows("", settings.recent(), &COMMANDS);
        let ids = command_ids(&rows);
        assert_eq!(
            &ids[..3],
            &[
                CommandId::ThemeDark,
                CommandId::OpenSettingsGeneral,
                CommandId::ToggleSidebar
            ]
        );
        assert_eq!(ids.len(), COMMANDS.len());
        assert_eq!(settings.recent().len(), 3);
    }

    #[test]
    fn non_empty_query_filters_normally_without_recent_section() {
        let recent_ids = vec![
            CommandId::Quit.storage_key(),
            CommandId::ThemeDark.storage_key(),
        ];
        let rows = build_rows("主题", &recent_ids, &COMMANDS);
        assert!(rows
            .iter()
            .all(|row| !matches!(row, PaletteRow::RecentHeader)));
        let expected: Vec<CommandId> = filter_commands("主题", &COMMANDS)
            .into_iter()
            .filter_map(|index| COMMANDS.get(index))
            .map(|command| command.id.clone())
            .collect();
        assert_eq!(command_ids(&rows), expected);
        assert!(!command_ids(&rows).contains(&CommandId::Quit));

        // 搜索命中最近使用过的命令时，结果按过滤顺序显示，不额外插入最近分组。
        let rows = build_rows("quit", &recent_ids, &COMMANDS);
        assert!(rows
            .iter()
            .all(|row| !matches!(row, PaletteRow::RecentHeader)));
        assert_eq!(command_ids(&rows).first().cloned(), Some(CommandId::Quit));

        // 纯空白查询等同于空查询：仍然展示最近使用。
        let rows = build_rows("   \t ", &recent_ids, &COMMANDS);
        assert!(matches!(rows.first(), Some(PaletteRow::RecentHeader)));
        assert_eq!(command_ids(&rows).first().cloned(), Some(CommandId::Quit));
    }
}
