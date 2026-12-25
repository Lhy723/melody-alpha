//! 全局 Action 与快捷键的**单一真源**。
//!
//! 设计规范见 `docs/09-NATIVE-EXPERIENCE-SPEC.md` §3.1。这一份静态表
//! [`SHORTCUT_SPECS`] 同时驱动三处，禁止任何一处另写一份：
//!
//! 1. [`register_key_bindings`]：启动时把 keystroke 绑到对应 Action；
//! 2. [`crate::menus`]：原生顶部菜单栏的菜单项与展示键位（AppKit 从
//!    keymap 里反查 Action 的绑定来显示快捷键，因此必须**先**绑键再注册菜单）；
//! 3. [`crate::settings::shortcuts_page`]：设置页的分组列表与键帽徽章。
//!
//! 三条硬约束：
//!
//! - **不抢输入框焦点**：全局快捷键一律带 `cmd-`（非 macOS 为 `ctrl-`）修饰键，
//!   单键与编辑类操作绝不劫持 `Input` 的文本输入；
//! - **零新增依赖**：只用 GPUI 自带的 [`KeyBinding`]；
//! - **纯函数可单测**：[`filter_shortcuts`] 与 [`keycap_labels`] 不读 GPUI 全局态，
//!   因此能在不启动窗口的情况下断言搜索行为与键帽渲染。

use gpui_kit::*;

// 全部应用级 Action。命名空间沿用 `melody`（`main.rs` 里原有 `ToggleSidebar`
// 的绑定搬到了本模块，见 [`register_key_bindings`]）。
gpui_kit::actions!(
    melody,
    [
        OpenCommandPalette,
        OpenSearch,
        OpenSettings,
        NavigateBack,
        NavigateForward,
        ToggleSidebar,
        OpenWorkbench,
        NewWorkbenchSession,
        ToggleWorkbenchTerminal,
        ToggleWorkbenchContextPanel,
        ToggleWorkbenchSplit,
        SaveWorkbenchFile,
        ToggleThemeMode,
        HideOrCloseWindow,
        OpenAbout,
        CheckForUpdates,
        QuitApp,
    ]
);

/// 快捷键所属分组（设置页按此顺序分组展示，侧栏 / 菜单不再各排一遍）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutGroup {
    /// 效率与搜索。
    Efficiency,
    /// 导航。
    Navigation,
    /// 视图与外观。
    ViewAppearance,
    /// 窗口与应用。
    WindowAndApp,
}

impl ShortcutGroup {
    /// 全部分组，顺序即设置页分组顺序。
    pub const ALL: [Self; 4] = [
        Self::Efficiency,
        Self::Navigation,
        Self::ViewAppearance,
        Self::WindowAndApp,
    ];

    /// 中文分组标题。
    pub fn title(self) -> &'static str {
        match self {
            Self::Efficiency => "效率与搜索",
            Self::Navigation => "导航",
            Self::ViewAppearance => "视图与外观",
            Self::WindowAndApp => "窗口与应用",
        }
    }

    /// 分组说明（设置页分组标题下的灰色小字）。
    pub fn description(self) -> &'static str {
        match self {
            Self::Efficiency => "键盘优先的高频入口",
            Self::Navigation => "在设置、插件页面与插件中心之间跳转",
            Self::ViewAppearance => "布局与明暗的即时切换",
            Self::WindowAndApp => "窗口生命周期与应用级动作",
        }
    }

    /// 稳定 id 片段（用作动画 `ElementId` 一环）。
    pub fn key(self) -> &'static str {
        match self {
            Self::Efficiency => "efficiency",
            Self::Navigation => "navigation",
            Self::ViewAppearance => "view",
            Self::WindowAndApp => "window",
        }
    }
}

/// 静态表里的 Action 句柄。
///
/// Rust 的静态表放不下 `Box<dyn Action>`，因此这里用枚举记录“用哪个 Action”，
/// 再由 [`Self::boxed`] / [`Self::binding`] 两处 `match` 落到具体类型。两处
/// `match` 都是 `match self`，新增变体时编译器会强制补齐，不存在漏绑的可能；
/// 而 id / 标题 / 分组 / keystroke 这些**会漂移的信息**仍然只有 [`SHORTCUT_SPECS`] 一份。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutAction {
    /// 打开全局命令面板（N1 声明绑定，N2 挂载弹窗）。
    OpenCommandPalette,
    /// 打开全局消息搜索弹窗。
    OpenSearch,
    /// 打开「设置」。
    OpenSettings,
    /// 导航后退。
    NavigateBack,
    /// 导航前进。
    NavigateForward,
    /// 折叠 / 展开侧边栏。
    ToggleSidebar,
    /// 打开原生工作台。
    OpenWorkbench,
    /// 在当前工作区新建会话。
    NewWorkbenchSession,
    /// 切换贴底终端抽屉。
    ToggleWorkbenchTerminal,
    /// 开关工作台右侧上下文面板。
    ToggleWorkbenchContextPanel,
    /// 展开 / 收起工作台双栏分屏。
    ToggleWorkbenchSplit,
    /// 保存右侧「代码」页当前文件。
    SaveWorkbenchFile,
    /// 在浅色 / 深色模式间快速切换。
    ToggleThemeMode,
    /// 关闭窗口（按托盘配置隐藏到托盘或退出）。
    HideOrCloseWindow,
    /// 打开「设置 → 关于」（供菜单栏使用）。
    OpenAbout,
    /// 后台检查更新并跳转「关于」页。
    CheckForUpdates,
    /// 退出 Melody Alpha。
    QuitApp,
}

impl ShortcutAction {
    /// 装箱成 GPUI Action（原生菜单栏与测试需要 `Box<dyn Action>`）。
    pub fn boxed(self) -> Box<dyn Action> {
        match self {
            Self::OpenCommandPalette => Box::new(OpenCommandPalette),
            Self::OpenSearch => Box::new(OpenSearch),
            Self::OpenSettings => Box::new(OpenSettings),
            Self::NavigateBack => Box::new(NavigateBack),
            Self::NavigateForward => Box::new(NavigateForward),
            Self::ToggleSidebar => Box::new(ToggleSidebar),
            Self::OpenWorkbench => Box::new(OpenWorkbench),
            Self::NewWorkbenchSession => Box::new(NewWorkbenchSession),
            Self::ToggleWorkbenchTerminal => Box::new(ToggleWorkbenchTerminal),
            Self::ToggleWorkbenchContextPanel => Box::new(ToggleWorkbenchContextPanel),
            Self::ToggleWorkbenchSplit => Box::new(ToggleWorkbenchSplit),
            Self::SaveWorkbenchFile => Box::new(SaveWorkbenchFile),
            Self::ToggleThemeMode => Box::new(ToggleThemeMode),
            Self::HideOrCloseWindow => Box::new(HideOrCloseWindow),
            Self::OpenAbout => Box::new(OpenAbout),
            Self::CheckForUpdates => Box::new(CheckForUpdates),
            Self::QuitApp => Box::new(QuitApp),
        }
    }

    /// 用指定 keystroke 构造 `KeyBinding`（`KeyBinding::new` 只接受具体类型）。
    fn binding(self, keystroke: &'static str) -> KeyBinding {
        match self {
            Self::OpenCommandPalette => KeyBinding::new(keystroke, OpenCommandPalette, None),
            Self::OpenSearch => KeyBinding::new(keystroke, OpenSearch, None),
            Self::OpenSettings => KeyBinding::new(keystroke, OpenSettings, None),
            Self::NavigateBack => KeyBinding::new(keystroke, NavigateBack, None),
            Self::NavigateForward => KeyBinding::new(keystroke, NavigateForward, None),
            Self::ToggleSidebar => KeyBinding::new(keystroke, ToggleSidebar, None),
            Self::OpenWorkbench => KeyBinding::new(keystroke, OpenWorkbench, None),
            Self::NewWorkbenchSession => KeyBinding::new(keystroke, NewWorkbenchSession, None),
            Self::ToggleWorkbenchTerminal => {
                KeyBinding::new(keystroke, ToggleWorkbenchTerminal, None)
            }
            Self::ToggleWorkbenchContextPanel => {
                KeyBinding::new(keystroke, ToggleWorkbenchContextPanel, None)
            }
            Self::ToggleWorkbenchSplit => KeyBinding::new(keystroke, ToggleWorkbenchSplit, None),
            Self::SaveWorkbenchFile => KeyBinding::new(keystroke, SaveWorkbenchFile, None),
            Self::ToggleThemeMode => KeyBinding::new(keystroke, ToggleThemeMode, None),
            Self::HideOrCloseWindow => KeyBinding::new(keystroke, HideOrCloseWindow, None),
            Self::OpenAbout => KeyBinding::new(keystroke, OpenAbout, None),
            Self::CheckForUpdates => KeyBinding::new(keystroke, CheckForUpdates, None),
            Self::QuitApp => KeyBinding::new(keystroke, QuitApp, None),
        }
    }
}

/// 一条快捷键定义。
#[derive(Clone, Copy, Debug)]
pub struct ShortcutSpec {
    /// 稳定 id（也用于搜索命中）。
    pub id: &'static str,
    /// 所属分组。
    pub group: ShortcutGroup,
    /// 中文功能名。
    pub title: &'static str,
    /// 中文说明。
    pub description: &'static str,
    /// macOS 上的 keystroke；`None` 表示没有全局快捷键（仅菜单栏入口）。
    pub mac_keystroke: Option<&'static str>,
    /// 非 macOS 上的 keystroke；与 [`Self::mac_keystroke`] 同为 `Some` 或同为 `None`。
    pub other_keystroke: Option<&'static str>,
    /// 对应的 Action。
    pub action: ShortcutAction,
}

impl ShortcutSpec {
    /// 当前平台的 keystroke 字符串（如 `cmd-b`）。
    pub fn keystroke(&self) -> Option<&'static str> {
        if cfg!(target_os = "macos") {
            self.mac_keystroke
        } else {
            self.other_keystroke
        }
    }

    /// 当前平台的 keystroke 是否使用 macOS 修饰符符号。
    pub fn uses_mac_symbols(&self) -> bool {
        cfg!(target_os = "macos")
    }

    /// 当前平台的键帽徽章文案（`⌘` / `B`，非 macOS 为 `Ctrl` / `B`）。
    ///
    /// 无快捷键时返回空列表，调用方据此显示「仅菜单栏」。
    pub fn keycaps(&self) -> Vec<String> {
        match self.keystroke() {
            Some(keystroke) => keycap_labels(keystroke, self.uses_mac_symbols()),
            None => Vec::new(),
        }
    }

    /// 当前平台的 `KeyBinding`；无快捷键时为 `None`。
    pub fn key_binding(&self) -> Option<KeyBinding> {
        Some(self.action.binding(self.keystroke()?))
    }

    /// 是否是「仅菜单栏、没有全局快捷键」的条目。
    pub fn is_menu_only(&self) -> bool {
        self.keystroke().is_none()
    }

    /// 是否命中搜索串。
    ///
    /// 匹配字段：功能名、分组名、说明、稳定 id、两个平台的 keystroke，以及
    /// 渲染出来的键帽（这样搜 `⌘` 也能命中）。大小写不敏感；查询按空格分词，
    /// 每个词都必须命中（`"cmd b"` 与 `"cmd-b"` 等价）。
    pub fn matches_query(&self, query: &str) -> bool {
        let terms = search_terms(query);
        if terms.is_empty() {
            return true;
        }

        let mac_keycaps = self
            .mac_keystroke
            .map(|keystroke| keycaps_text(&keycap_labels(keystroke, true), true))
            .unwrap_or_default();
        let other_keycaps = self
            .other_keystroke
            .map(|keystroke| keycaps_text(&keycap_labels(keystroke, false), false))
            .unwrap_or_default();
        let haystack = format!(
            "{id}\n{title}\n{description}\n{group}\n{mac}\n{other}\n{mac_keycaps}\n{other_keycaps}",
            id = self.id,
            title = self.title,
            description = self.description,
            group = self.group.title(),
            mac = self.mac_keystroke.unwrap_or_default(),
            other = self.other_keystroke.unwrap_or_default(),
        )
        .to_lowercase();

        terms.iter().all(|term| haystack.contains(term))
    }
}

/// 全局快捷键静态表——**唯一真源**。
///
/// 顺序 = 设置页顺序：先分组（[`ShortcutGroup::ALL`]），组内保持本表顺序。
pub static SHORTCUT_SPECS: [ShortcutSpec; 17] = [
    ShortcutSpec {
        id: "open-command-palette",
        group: ShortcutGroup::Efficiency,
        title: "命令面板",
        description: "打开全局命令面板",
        mac_keystroke: Some("cmd-k"),
        other_keystroke: Some("ctrl-k"),
        action: ShortcutAction::OpenCommandPalette,
    },
    ShortcutSpec {
        id: "open-message-search",
        group: ShortcutGroup::Efficiency,
        title: "搜索消息",
        description: "在所有会话的消息正文中全文检索",
        mac_keystroke: Some("cmd-shift-f"),
        other_keystroke: Some("ctrl-shift-f"),
        action: ShortcutAction::OpenSearch,
    },
    ShortcutSpec {
        id: "open-workbench",
        group: ShortcutGroup::Navigation,
        title: "工作台",
        description: "回到原生工作台",
        mac_keystroke: Some("cmd-shift-w"),
        other_keystroke: Some("ctrl-shift-w"),
        action: ShortcutAction::OpenWorkbench,
    },
    ShortcutSpec {
        id: "new-workbench-session",
        group: ShortcutGroup::Navigation,
        title: "新建工作台会话",
        description: "在当前工作区下新建一个会话",
        mac_keystroke: Some("cmd-shift-n"),
        other_keystroke: Some("ctrl-shift-n"),
        action: ShortcutAction::NewWorkbenchSession,
    },
    ShortcutSpec {
        id: "open-settings",
        group: ShortcutGroup::Navigation,
        title: "设置",
        description: "打开「设置」",
        mac_keystroke: Some("cmd-,"),
        other_keystroke: Some("ctrl-,"),
        action: ShortcutAction::OpenSettings,
    },
    ShortcutSpec {
        id: "navigate-back",
        group: ShortcutGroup::Navigation,
        title: "后退",
        description: "导航后退",
        mac_keystroke: Some("cmd-["),
        other_keystroke: Some("ctrl-["),
        action: ShortcutAction::NavigateBack,
    },
    ShortcutSpec {
        id: "navigate-forward",
        group: ShortcutGroup::Navigation,
        title: "前进",
        description: "导航前进",
        mac_keystroke: Some("cmd-]"),
        other_keystroke: Some("ctrl-]"),
        action: ShortcutAction::NavigateForward,
    },
    ShortcutSpec {
        id: "toggle-sidebar",
        group: ShortcutGroup::ViewAppearance,
        title: "切换侧边栏",
        description: "折叠 / 展开侧边栏",
        mac_keystroke: Some("cmd-b"),
        other_keystroke: Some("ctrl-b"),
        action: ShortcutAction::ToggleSidebar,
    },
    ShortcutSpec {
        id: "toggle-workbench-terminal",
        group: ShortcutGroup::ViewAppearance,
        title: "工作台终端",
        description: "展开 / 收起贴底终端抽屉",
        mac_keystroke: Some("cmd-j"),
        other_keystroke: Some("ctrl-j"),
        action: ShortcutAction::ToggleWorkbenchTerminal,
    },
    ShortcutSpec {
        id: "toggle-workbench-context-panel",
        group: ShortcutGroup::ViewAppearance,
        title: "上下文面板",
        description: "展开 / 收起工作台右侧文件、代码与 Git 面板",
        mac_keystroke: Some("cmd-alt-b"),
        other_keystroke: Some("ctrl-alt-b"),
        action: ShortcutAction::ToggleWorkbenchContextPanel,
    },
    ShortcutSpec {
        id: "toggle-workbench-split",
        group: ShortcutGroup::ViewAppearance,
        title: "切换分屏",
        description: "展开 / 收起工作台双栏分屏",
        mac_keystroke: Some("cmd-\\"),
        other_keystroke: Some("ctrl-\\"),
        action: ShortcutAction::ToggleWorkbenchSplit,
    },
    ShortcutSpec {
        id: "save-workbench-file",
        group: ShortcutGroup::ViewAppearance,
        title: "保存工作台文件",
        description: "保存右侧「代码」页正在编辑的文件",
        mac_keystroke: Some("cmd-s"),
        other_keystroke: Some("ctrl-s"),
        action: ShortcutAction::SaveWorkbenchFile,
    },
    ShortcutSpec {
        id: "toggle-theme-mode",
        group: ShortcutGroup::ViewAppearance,
        title: "切换深浅色",
        description: "在浅色 / 深色模式间快速切换",
        mac_keystroke: Some("cmd-shift-d"),
        other_keystroke: Some("ctrl-shift-d"),
        action: ShortcutAction::ToggleThemeMode,
    },
    ShortcutSpec {
        id: "hide-or-close-window",
        group: ShortcutGroup::WindowAndApp,
        title: "关闭窗口",
        description: "关闭窗口（按托盘配置隐藏到托盘或退出）",
        mac_keystroke: Some("cmd-w"),
        other_keystroke: Some("ctrl-w"),
        action: ShortcutAction::HideOrCloseWindow,
    },
    ShortcutSpec {
        id: "open-about",
        group: ShortcutGroup::WindowAndApp,
        title: "关于 Melody Alpha",
        description: "打开「设置 → 关于」（供菜单栏使用）",
        mac_keystroke: None,
        other_keystroke: None,
        action: ShortcutAction::OpenAbout,
    },
    ShortcutSpec {
        id: "check-for-updates",
        group: ShortcutGroup::WindowAndApp,
        title: "检查更新",
        description: "后台检查更新并跳转「关于」页",
        mac_keystroke: None,
        other_keystroke: None,
        action: ShortcutAction::CheckForUpdates,
    },
    ShortcutSpec {
        id: "quit-app",
        group: ShortcutGroup::WindowAndApp,
        title: "退出 Melody Alpha",
        description: "退出 Melody Alpha（触发同步落盘后退出）",
        mac_keystroke: Some("cmd-q"),
        other_keystroke: Some("ctrl-q"),
        action: ShortcutAction::QuitApp,
    },
];

/// 注册全部全局快捷键（替换 `main.rs` 里原先单行 `Cmd+B` 的绑定）。
///
/// 必须在 `cx.set_menus` **之前**调用：AppKit 是从 keymap 里反查 Action 的
/// 绑定来决定菜单项右侧展示的快捷键的。
pub fn register_key_bindings(cx: &mut App) {
    let bindings: Vec<KeyBinding> = SHORTCUT_SPECS
        .iter()
        .filter_map(ShortcutSpec::key_binding)
        .collect();
    tracing::debug!(count = bindings.len(), "注册全局快捷键");
    cx.bind_keys(bindings);
}

/// 按功能名 / 分组名 / 键位过滤快捷键（纯函数，设置页与单测共用）。
///
/// 空查询返回全部条目（保持 [`SHORTCUT_SPECS`] 顺序）。
pub fn filter_shortcuts(query: &str) -> Vec<&'static ShortcutSpec> {
    SHORTCUT_SPECS
        .iter()
        .filter(|spec| spec.matches_query(query))
        .collect()
}

/// 某个快捷键 id 的键帽文案（如 `⌘\` / `Ctrl+\`）；不存在或无键位时为空串。
///
/// 视图里的 Tooltip / 副标题统一走这里，键位只在 [`SHORTCUT_SPECS`] 维护一份。
pub fn shortcut_hint(id: &str) -> String {
    SHORTCUT_SPECS
        .iter()
        .find(|spec| spec.id == id)
        .map(|spec| keycaps_text(&spec.keycaps(), spec.uses_mac_symbols()))
        .unwrap_or_default()
}

/// 侧栏「折叠 / 展开」提示里的键位括号：macOS `(⌘B)`，非 macOS `(Ctrl+B)`。
///
/// 键位仍然只有 [`SHORTCUT_SPECS`] 一份（通过 [`ShortcutSpec::keycaps`] 渲染），
/// 侧栏顶栏与折叠态顶栏的 Tooltip 只拼前缀文案，不另写一份快捷键。
pub fn sidebar_toggle_hint() -> String {
    let hint = SHORTCUT_SPECS
        .iter()
        .find(|spec| spec.id == "toggle-sidebar")
        .map(|spec| keycaps_text(&spec.keycaps(), spec.uses_mac_symbols()))
        .unwrap_or_default();
    if hint.is_empty() {
        String::new()
    } else {
        format!("({hint})")
    }
}

/// 侧栏折叠 / 展开按钮的 Tooltip 文案（按平台显示键位）。
pub fn sidebar_toggle_tooltip(collapsed: bool) -> String {
    let action = if collapsed {
        "展开侧边栏"
    } else {
        "折叠侧边栏"
    };
    let hint = sidebar_toggle_hint();
    if hint.is_empty() {
        action.to_string()
    } else {
        format!("{action} {hint}")
    }
}

/// 把键帽列表拼成一行展示文案。
///
/// 两个平台的连接符不同，不能简单 `join("")`：
///
/// - macOS 的修饰键是单字符符号，键盘上也没有 `+` 的习惯，直接相连（`⌘⇧D`）；
/// - 非 macOS 的修饰键是单词（`Ctrl` / `Shift` / `Alt`），只能以 `+` 连接，
///   否则会渲染出键盘上并不存在的 `CtrlB`、`CtrlShiftD`。
///
/// `macos` 由调用方显式传入（平台真源始终是 [`ShortcutSpec::uses_mac_symbols`]），
/// 这样两套写法都能在单测里直接断言。
pub fn keycaps_text(keycaps: &[String], macos: bool) -> String {
    if macos {
        keycaps.concat()
    } else {
        keycaps.join("+")
    }
}

/// 把 keystroke 字符串拆成键帽文案。
///
/// `keycap_labels("cmd-shift-d", true)` → `["⌘", "⇧", "D"]`；
/// 非 macOS 用词组（`"Ctrl"` / `"Shift"`），因为键盘上印的是这些词。
/// 纯函数：不读平台状态，`macos` 由调用方显式传入，便于单测覆盖两套写法。
pub fn keycap_labels(keystroke: &str, macos: bool) -> Vec<String> {
    let mut labels: Vec<String> = Vec::new();
    let mut tokens = keystroke
        .split('-')
        .filter(|token| !token.is_empty())
        .peekable();

    while let Some(token) = tokens.next() {
        let is_key = tokens.peek().is_none();
        if !is_key {
            labels.push(modifier_label(token, macos));
            continue;
        }
        labels.push(key_label(token, macos));
    }

    labels
}

/// 修饰键的键帽文案。
fn modifier_label(token: &str, macos: bool) -> String {
    match (token, macos) {
        ("cmd", true) | ("secondary", true) => "⌘".to_string(),
        ("shift", true) => "⇧".to_string(),
        ("alt", true) | ("option", true) => "⌥".to_string(),
        ("ctrl", true) | ("control", true) => "⌃".to_string(),
        ("cmd", false) | ("secondary", false) => "Cmd".to_string(),
        ("shift", false) => "Shift".to_string(),
        ("alt", false) | ("option", false) => "Alt".to_string(),
        ("ctrl", false) | ("control", false) => "Ctrl".to_string(),
        _ => token.to_string(),
    }
}

/// 主键的键帽文案：单字符大写（`b` → `B`），其余原样。
fn key_label(token: &str, macos: bool) -> String {
    let mut chars = token.chars();
    match (chars.next(), chars.next()) {
        (Some(single), None) => {
            // macOS 的 `,` / `/` 等标点直接原样，字母数字统一大写。
            if single.is_alphanumeric() {
                single.to_uppercase().to_string()
            } else {
                single.to_string()
            }
        }
        _ => {
            let mut label = token.to_string();
            if macos && label == "enter" {
                label = "↩".to_string();
            }
            label
        }
    }
}

/// 搜索串分词：小写、按空白切分、丢弃空串。
fn search_terms(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .map(|term| term.to_lowercase())
        .filter(|term| !term.is_empty())
        .collect()
}

// 说明：逐个导入，避免 `use super::*` 把 gpui 的 `test` 属性宏带进来。
#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{
        filter_shortcuts, keycap_labels, keycaps_text, search_terms, sidebar_toggle_hint,
        sidebar_toggle_tooltip, ShortcutGroup, ShortcutSpec, SHORTCUT_SPECS,
    };

    #[test]
    fn descriptions_describe_shipped_behaviour_only() {
        // 命令面板已在 N2 挂载完成，说明里再写「后续卡片挂载」会误导用户。
        for spec in SHORTCUT_SPECS.iter() {
            for stale in ["后续", "待接入", "尚未", "TODO", "占位", "暂不"] {
                assert!(
                    !spec.description.contains(stale),
                    "{} 的说明里还有过时的占位描述（{stale}）：{}",
                    spec.id,
                    spec.description
                );
            }
        }
        let palette = SHORTCUT_SPECS
            .iter()
            .find(|spec| spec.id == "open-command-palette")
            .unwrap_or_else(|| panic!("快捷键表缺少命令面板条目"));
        assert_eq!(palette.description, "打开全局命令面板");
    }

    #[test]
    fn keycaps_join_with_the_platform_separator() {
        // macOS 用符号直接相连，非 macOS 用单词加 `+`（Windows 上 `CtrlB` 是错的）。
        let mac = keycap_labels("cmd-shift-d", true);
        assert_eq!(keycaps_text(&mac, true), "⌘⇧D");

        let other = keycap_labels("ctrl-shift-d", false);
        assert_eq!(keycaps_text(&other, false), "Ctrl+Shift+D");
        assert_eq!(
            keycaps_text(&keycap_labels("ctrl-b", false), false),
            "Ctrl+B"
        );
        assert_eq!(
            keycaps_text(&keycap_labels("ctrl-,", false), false),
            "Ctrl+,"
        );

        // 空列表拼出空串，调用方据此隐藏键位提示。
        assert!(keycaps_text(&[], true).is_empty());
        assert!(keycaps_text(&[], false).is_empty());

        // 两个平台的真实键帽都不允许拼出 "CtrlB" 这种连写。
        for spec in SHORTCUT_SPECS.iter() {
            let text = keycaps_text(
                &keycap_labels(spec.other_keystroke.unwrap_or(""), false),
                false,
            );
            assert!(!text.contains("CtrlCtrl"), "{} 拼出了重复的 Ctrl", spec.id);
            if !text.is_empty() && text.matches("Ctrl").count() > 1 {
                panic!("{} 拼出了多个 Ctrl：{text}", spec.id);
            }
        }
    }

    #[test]
    fn sidebar_hint_follows_the_platform_keycaps() {
        // 侧栏折叠提示的键位与快捷键表同源：macOS `(⌘B)`，非 macOS `(Ctrl+B)`。
        let hint = sidebar_toggle_hint();
        if cfg!(target_os = "macos") {
            assert_eq!(hint, "(⌘B)");
        } else {
            assert_eq!(hint, "(Ctrl+B)");
        }

        assert_eq!(sidebar_toggle_tooltip(true), format!("展开侧边栏 {hint}"));
        assert_eq!(sidebar_toggle_tooltip(false), format!("折叠侧边栏 {hint}"));
        // 不得再出现写死的 macOS 键位符号（Windows 上那是错误的提示）。
        if !cfg!(target_os = "macos") {
            assert!(!sidebar_toggle_tooltip(false).contains('⌘'));
        }
    }

    #[test]
    fn shortcut_hint_follows_the_platform_keycaps() {
        let hint = super::shortcut_hint("toggle-workbench-split");
        if cfg!(target_os = "macos") {
            assert_eq!(hint, "⌘\\");
        } else {
            assert_eq!(hint, "Ctrl+\\");
        }
        assert!(super::shortcut_hint("missing-spec").is_empty());
    }

    #[test]
    fn every_spec_has_a_unique_id() {
        let mut ids = BTreeSet::new();
        for spec in SHORTCUT_SPECS.iter() {
            assert!(ids.insert(spec.id), "快捷键 id 重复：{}", spec.id);
        }
        assert_eq!(ids.len(), SHORTCUT_SPECS.len());
    }

    #[test]
    fn every_spec_has_chinese_title_and_description() {
        for spec in SHORTCUT_SPECS.iter() {
            assert!(!spec.title.trim().is_empty(), "{} 缺少中文名称", spec.id);
            assert!(
                !spec.description.trim().is_empty(),
                "{} 缺少中文说明",
                spec.id
            );
            // 名称与说明都必须是中文（至少含一个非 ASCII 字符），避免悄悄退回英文。
            assert!(
                !spec.title.is_ascii(),
                "{} 的标题不是中文：{}",
                spec.id,
                spec.title
            );
            assert!(
                !spec.description.is_ascii(),
                "{} 的说明不是中文：{}",
                spec.id,
                spec.description
            );
        }
    }

    #[test]
    fn keystrokes_are_unique_on_both_platforms() {
        let mut mac = BTreeSet::new();
        let mut other = BTreeSet::new();

        for spec in SHORTCUT_SPECS.iter() {
            match spec.mac_keystroke {
                Some(keystroke) => {
                    assert!(
                        !keystroke.trim().is_empty(),
                        "{} 的 macOS 键位为空",
                        spec.id
                    );
                    assert!(
                        mac.insert(keystroke),
                        "macOS 键位重复：{keystroke}（{}）",
                        spec.id
                    );
                }
                None => assert!(
                    spec.other_keystroke.is_none(),
                    "{} 只有非 macOS 键位，两个平台必须成对出现",
                    spec.id
                ),
            }
            if let Some(keystroke) = spec.other_keystroke {
                assert!(
                    !keystroke.trim().is_empty(),
                    "{} 的非 macOS 键位为空",
                    spec.id
                );
                assert!(
                    other.insert(keystroke),
                    "非 macOS 键位重复：{keystroke}（{}）",
                    spec.id
                );
            }
        }

        assert_eq!(mac.len(), other.len(), "两个平台的绑定数量必须一致");
        // 15 条带键位，只有「关于」「检查更新」是纯菜单项。
        let with_shortcut = SHORTCUT_SPECS.iter().filter(|s| !s.is_menu_only()).count();
        assert_eq!(with_shortcut, 15);
        assert_eq!(mac.len(), with_shortcut);
    }

    #[test]
    fn every_keystroke_is_parseable_and_uses_a_command_modifier() {
        // 全局快捷键必须带 cmd-/ctrl- 修饰键，否则会劫持 Input 的文本输入。
        for spec in SHORTCUT_SPECS.iter() {
            if spec.is_menu_only() {
                continue;
            }
            // 构造成功即说明 keystroke 可解析（`KeyBinding::new` 解析失败会 panic）。
            assert!(
                spec.key_binding().is_some(),
                "{} 的键位无法构造 KeyBinding",
                spec.id
            );
            let keystroke = spec.keystroke().unwrap_or_default();
            let modifier_prefix = if cfg!(target_os = "macos") {
                "cmd-"
            } else {
                "ctrl-"
            };
            assert!(
                keystroke.starts_with(modifier_prefix),
                "{} 的键位 {keystroke} 必须使用 {modifier_prefix} 修饰键",
                spec.id
            );
        }
    }

    #[test]
    fn table_covers_every_group_in_order() {
        let mut seen = BTreeSet::new();
        let mut previous_group = None;

        for spec in SHORTCUT_SPECS.iter() {
            // 分组必须是连续段：同组条目不能被别的组隔开。
            if previous_group != Some(spec.group) {
                assert!(
                    !seen.contains(spec.group.key()),
                    "分组 {} 出现了两段",
                    spec.group.title()
                );
                seen.insert(spec.group.key());
                previous_group = Some(spec.group);
            }
        }

        assert_eq!(seen.len(), ShortcutGroup::ALL.len());
        for group in ShortcutGroup::ALL {
            assert!(
                seen.contains(group.key()),
                "分组 {} 没有任何快捷键",
                group.title()
            );
            assert!(!group.description().trim().is_empty());
        }
    }

    #[test]
    fn filter_shortcuts_matches_feature_group_and_key() {
        let all = filter_shortcuts("");
        assert_eq!(all.len(), SHORTCUT_SPECS.len());
        assert_eq!(filter_shortcuts("   ").len(), SHORTCUT_SPECS.len());

        // 功能名。
        let sidebar = filter_shortcuts("侧边栏");
        assert_eq!(sidebar.len(), 1);
        assert_eq!(sidebar[0].id, "toggle-sidebar");

        // 分组名：设置 + 后退/前进。
        let navigation: BTreeSet<&str> = filter_shortcuts("导航")
            .iter()
            .map(|spec| spec.id)
            .collect();
        assert!(navigation.contains("open-settings"));
        assert!(navigation.contains("navigate-back"));
        assert!(!navigation.contains("toggle-sidebar"));

        // 原始键位字符串（大小写不敏感）。
        assert_eq!(filter_shortcuts("cmd-b").len(), 1);
        assert_eq!(filter_shortcuts("CMD-B")[0].id, "toggle-sidebar");
        // 分词：多词查询按「全部命中」处理。
        let shift_theme: BTreeSet<&str> = filter_shortcuts("cmd shift")
            .iter()
            .map(|spec| spec.id)
            .collect();
        assert_eq!(
            shift_theme,
            BTreeSet::from([
                "new-workbench-session",
                "open-message-search",
                "open-workbench",
                "toggle-theme-mode"
            ])
        );
        // `cmd` 命中所有带键位的条目。
        assert_eq!(filter_shortcuts("cmd").len(), 15);
        // 键帽符号也能搜。
        assert_eq!(filter_shortcuts("⌘").len(), 15);
        assert!(filter_shortcuts("⇧")
            .iter()
            .any(|spec| spec.id == "toggle-theme-mode"));
        assert!(filter_shortcuts("⌘⇧F")
            .iter()
            .any(|spec| spec.id == "open-message-search"));

        // 单个按键字符。
        assert!(filter_shortcuts("[")
            .iter()
            .any(|spec| spec.id == "navigate-back"));
        assert!(filter_shortcuts("Q")
            .iter()
            .any(|spec| spec.id == "quit-app"));

        // 无结果与纯菜单项。
        assert!(filter_shortcuts("不存在的功能").is_empty());
        assert!(filter_shortcuts("zzzz").is_empty());
        let menu_only: BTreeSet<&str> = filter_shortcuts("菜单栏")
            .iter()
            .map(|spec| spec.id)
            .collect();
        assert_eq!(menu_only, BTreeSet::from(["open-about"]));
        // 没有快捷键的条目也能靠功能名搜到。
        assert!(filter_shortcuts("检查更新")
            .iter()
            .any(|spec| spec.id == "check-for-updates"));
    }

    #[test]
    fn filter_shortcuts_supports_multiple_terms_as_and() {
        // 两个词都必须命中：`命令 面板` 命中命令面板，`命令 侧边栏` 什么也不命中。
        let matched = filter_shortcuts("命令 面板");
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].id, "open-command-palette");
        assert!(filter_shortcuts("命令 侧边栏").is_empty());
    }

    #[test]
    fn search_terms_drop_blanks() {
        assert_eq!(search_terms("  Cmd   B "), vec!["cmd", "b"]);
        assert!(search_terms("   ").is_empty());
    }

    #[test]
    fn keycap_labels_render_both_platforms() {
        assert_eq!(keycap_labels("cmd-k", true), vec!["⌘", "K"]);
        assert_eq!(keycap_labels("cmd-shift-d", true), vec!["⌘", "⇧", "D"]);
        assert_eq!(keycap_labels("cmd-,", true), vec!["⌘", ","]);
        assert_eq!(keycap_labels("cmd-[", true), vec!["⌘", "["]);
        assert_eq!(keycap_labels("cmd-1", true), vec!["⌘", "1"]);

        assert_eq!(keycap_labels("ctrl-k", false), vec!["Ctrl", "K"]);
        assert_eq!(
            keycap_labels("ctrl-shift-d", false),
            vec!["Ctrl", "Shift", "D"]
        );
        // 空串与多余分隔符不能产生空键帽。
        assert!(keycap_labels("", true).is_empty());
        assert_eq!(keycap_labels("cmd--b", true), vec!["⌘", "B"]);
    }

    #[test]
    fn keycaps_follow_the_platform_keystroke() {
        for spec in SHORTCUT_SPECS.iter() {
            let keycaps = spec.keycaps();
            if spec.is_menu_only() {
                assert!(keycaps.is_empty(), "{} 不应有键帽", spec.id);
                continue;
            }
            assert!(!keycaps.is_empty(), "{} 缺少键帽", spec.id);
            // 最后一位是主键，前面全是修饰键。
            assert!(keycaps.len() >= 2, "{} 的键帽缺少修饰键", spec.id);
            if cfg!(target_os = "macos") {
                assert!(keycaps[0].starts_with('⌘'), "{} 必须以 ⌘ 起头", spec.id);
            } else {
                assert_eq!(keycaps[0], "Ctrl", "{} 必须以 Ctrl 起头", spec.id);
            }
        }
    }

    #[test]
    fn every_non_mac_spec_joins_its_keycaps_with_plus() {
        // 回归守线：曾经一律 `join("")`，在 Windows 上渲染出 `CtrlB` / `CtrlShiftD`。
        for spec in SHORTCUT_SPECS.iter() {
            let Some(keystroke) = spec.other_keystroke else {
                continue;
            };
            let labels = keycap_labels(keystroke, false);
            let text = keycaps_text(&labels, false);
            assert_eq!(
                text.split('+').count(),
                labels.len(),
                "{} 的键帽没有用 + 逐个分隔：{text}",
                spec.id
            );
        }
    }

    #[test]
    fn specs_are_copyable_so_views_never_clone_the_table() {
        // 表项是 `Copy` 的纯数据：设置页拿到的是 `&'static ShortcutSpec`，
        // 不需要克隆字符串，也不会在视图里维护第二份目录。
        let spec: ShortcutSpec = SHORTCUT_SPECS[0];
        let copy = spec;
        assert_eq!(copy.id, spec.id);
        assert_eq!(copy.action, spec.action);
    }
}
