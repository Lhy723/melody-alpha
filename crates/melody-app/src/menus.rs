//! macOS 原生顶部菜单栏。
//!
//! 设计规范见 `docs/09-NATIVE-EXPERIENCE-SPEC.md` §3.2。这里只做一件事：把
//! [`crate::shortcuts::SHORTCUT_SPECS`] 声明过的 Action 摆进系统菜单栏，让
//! 「Melody Alpha / 文件 / 视图」三组标准菜单与快捷键走**同一套**处理逻辑。
//!
//! 三条关键约定：
//!
//! 1. **菜单项从静态表取 Action**：全部菜单项都经 [`item`] 用
//!    [`ShortcutAction`] 构造，不在本文件里另起一套 Action，键位自然跟
//!    `SHORTCUT_SPECS` 一致；
//! 2. **菜单项不写快捷键文本**：AppKit 会从 keymap 里反查该 Action 的绑定
//!    来显示右侧快捷键，因此 [`install`] 必须在
//!    [`crate::shortcuts::register_key_bindings`] 之后调用，否则菜单里一片空白；
//! 3. **单测双向覆盖**：菜单里用到的每个 Action 都在静态表里，静态表里每个
//!    Action 也都能在菜单里点到——两边永远不会脱节。

use gpui_kit::*;

use crate::shortcuts::ShortcutAction;

/// 应用菜单名（macOS 会把首项渲染成粗体的应用菜单）。
pub const APP_MENU: &str = "Melody Alpha";
/// 「文件」菜单名。
pub const FILE_MENU: &str = "文件";
/// 「视图」菜单名。
pub const VIEW_MENU: &str = "视图";

/// 启动阶段注册原生菜单栏（替换平台默认菜单）。
///
/// 必须在快捷键绑定之后调用，见模块文档。
pub fn install(cx: &mut App) {
    let menus = build_app_menus();
    // 菜单名 + 条目数是排错时的第一手信息（“菜单没出来” 与 “菜单少了一项”
    // 是两类完全不同的问题）。
    let summary: Vec<String> = menus
        .iter()
        .map(|menu| format!("{}({})", menu.name, menu.items.len()))
        .collect();

    cx.set_menus(menus);

    // `get_menus` 回来的是平台真正接管后的菜单栏，用来自检 AppKit 是否收下。
    let registered = cx.get_menus().map(|menus| menus.len()).unwrap_or(0);
    tracing::debug!(menu_bar = ?summary, registered, "已注册原生顶部菜单栏");
}

/// 构造一个绑定到 [`ShortcutAction`] 的菜单项。
///
/// `MenuItem::action` 只接受具体 Action 类型，而静态表里存的是
/// [`ShortcutAction`] 句柄，因此这里直接展开 `MenuItem::Action`（字段是
/// 公开的）并复用 [`ShortcutAction::boxed`]。
fn item(title: impl Into<SharedString>, action: ShortcutAction) -> MenuItem {
    MenuItem::Action {
        name: title.into(),
        action: action.boxed(),
        os_action: None,
        checked: false,
        disabled: false,
    }
}

/// 构造完整的顶部菜单栏。
///
/// 纯函数：不读 GPUI 全局态，因此可以直接单测菜单结构与 Action 覆盖度。
pub fn build_app_menus() -> Vec<Menu> {
    use ShortcutAction as A;

    vec![
        // macOS 的应用菜单：关于 / 设置 / 检查更新 / 退出。
        Menu::new(APP_MENU).items([
            item(format!("关于 {APP_MENU}"), A::OpenAbout),
            MenuItem::separator(),
            item("设置…", A::OpenSettings),
            item("检查更新…", A::CheckForUpdates),
            MenuItem::separator(),
            item(format!("退出 {APP_MENU}"), A::QuitApp),
        ]),
        Menu::new(FILE_MENU).items([item("关闭窗口", A::HideOrCloseWindow)]),
        Menu::new(VIEW_MENU).items([
            item("工作台", A::OpenWorkbench),
            item("新建工作台会话", A::NewWorkbenchSession),
            item("工作台终端", A::ToggleWorkbenchTerminal),
            item("上下文面板", A::ToggleWorkbenchContextPanel),
            item("切换分屏", A::ToggleWorkbenchSplit),
            item("保存工作台文件", A::SaveWorkbenchFile),
            MenuItem::separator(),
            item("切换侧边栏", A::ToggleSidebar),
            item("命令面板…", A::OpenCommandPalette),
            item("搜索消息…", A::OpenSearch),
            MenuItem::separator(),
            item("后退", A::NavigateBack),
            item("前进", A::NavigateForward),
            MenuItem::separator(),
            item("切换深浅色", A::ToggleThemeMode),
        ]),
    ]
}

// 说明：逐个导入，避免 `use super::*` 把 gpui 的 `test` 属性宏带进来。
#[cfg(test)]
mod tests {
    use std::any::TypeId;
    use std::collections::BTreeSet;

    use gpui_kit::{Menu, MenuItem};

    use super::{build_app_menus, APP_MENU, FILE_MENU, VIEW_MENU};
    use crate::shortcuts::SHORTCUT_SPECS;

    /// 一层菜单里的全部 Action 类型（递归进子菜单）。
    fn action_types(menu: &Menu, out: &mut Vec<TypeId>) {
        for item in &menu.items {
            match item {
                MenuItem::Action { action, .. } => out.push(action.as_any().type_id()),
                MenuItem::Submenu(submenu) => action_types(submenu, out),
                MenuItem::Separator | MenuItem::SystemMenu(_) => {}
            }
        }
    }

    #[test]
    fn menu_bar_has_the_three_standard_menus() {
        let menus = build_app_menus();
        let names: Vec<&str> = menus.iter().map(|menu| menu.name.as_ref()).collect();
        assert_eq!(names, vec![APP_MENU, FILE_MENU, VIEW_MENU]);

        // 每个菜单都必须有内容，且分隔线不能连续出现。
        for menu in &menus {
            assert!(!menu.items.is_empty(), "{} 菜单是空的", menu.name);
            let mut previous_separator = false;
            for item in &menu.items {
                let separator = matches!(item, MenuItem::Separator);
                assert!(
                    !(separator && previous_separator),
                    "{} 菜单出现连续分隔线",
                    menu.name
                );
                previous_separator = separator;
            }
        }
    }

    #[test]
    fn menu_items_use_catalog_titles() {
        let menus = build_app_menus();
        let titles: Vec<String> = menus
            .iter()
            .flat_map(|menu| {
                menu.items.iter().filter_map(|item| match item {
                    MenuItem::Action { name, .. } => Some(name.to_string()),
                    _ => None,
                })
            })
            .collect();

        for expected in [
            "设置…",
            "检查更新…",
            "关闭窗口",
            "切换侧边栏",
            "命令面板…",
            "搜索消息…",
            "切换深浅色",
        ] {
            assert!(
                titles.iter().any(|title| title == expected),
                "菜单缺少「{expected}」"
            );
        }
        assert!(titles.contains(&format!("关于 {APP_MENU}")));
        assert!(titles.contains(&format!("退出 {APP_MENU}")));
    }

    #[test]
    fn menus_only_use_catalog_actions() {
        // 菜单栏不得引入 SHORTCUT_SPECS 之外的 Action：否则菜单项没有键位、
        // 没有设置页条目，也不会有处理器，点击即静默失败。
        let catalog: BTreeSet<TypeId> = SHORTCUT_SPECS
            .iter()
            .map(|spec| spec.action.boxed().as_any().type_id())
            .collect();

        let menus = build_app_menus();
        let mut used = Vec::new();
        for menu in &menus {
            action_types(menu, &mut used);
        }

        assert!(!used.is_empty(), "菜单栏没有任何 Action");
        for action_type in used {
            assert!(
                catalog.contains(&action_type),
                "菜单栏使用了 SHORTCUT_SPECS 之外的 Action"
            );
        }
    }

    #[test]
    fn every_catalog_action_appears_in_the_menu_bar() {
        // 反向覆盖：静态表里的每个 Action 都必须能在菜单栏里点到，
        // 这样「设置页列出的快捷键」与「菜单栏能做的操作」永远不会脱节。
        let menus = build_app_menus();
        let mut used = BTreeSet::new();
        for menu in &menus {
            let mut types = Vec::new();
            action_types(menu, &mut types);
            used.extend(types);
        }

        for spec in SHORTCUT_SPECS.iter() {
            assert!(
                used.contains(&spec.action.boxed().as_any().type_id()),
                "{}（{}）没有出现在菜单栏里",
                spec.title,
                spec.id
            );
        }
        assert_eq!(
            used.len(),
            SHORTCUT_SPECS.len(),
            "菜单栏应恰好覆盖整张静态表"
        );
    }
}
