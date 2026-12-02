# Melody Alpha 原生桌面体验设计规范（Native Experience）

> **定位**：继 [08-MOTION-SYSTEM-SPEC.md](./08-MOTION-SYSTEM-SPEC.md) 补齐统一动效底座之后，补全 macOS 桌面应用最核心的四块原生体验：**全局快捷键体系（含快捷键设置页）、macOS 原生顶部菜单栏、窗口位置与尺寸持久化、全局命令面板（`⌘K`）**。
> **原则**：零新增外部依赖、所有配置字段向后兼容旧版 `config.json`、纯函数状态/匹配/几何钳制逻辑与 UI 解耦以便单元测试、全部界面动效复用 `crate::motion` 并尊重 `reduce_motion`。

## 1. 现状与目标

当前壳层已经具备三段式毛玻璃布局、Dock 工作台、设置中心、系统托盘、系统通知、自动更新和统一动效底座，但作为日常高频使用的 macOS 桌面应用仍存在四处明显缺口：

1. **快捷键几乎为空**：全仓目前只有 `⌘B` 折叠侧边栏一个快捷键，且 `SettingsEntry::Shortcuts` 仍为占位页。
2. **缺少 macOS 原生顶部菜单栏**：未调用 `cx.set_menus`，左上角系统菜单栏无法触发「设置…」「切换侧边栏」「检查更新」「退出」等标准动作。
3. **窗口位置与尺寸无记忆**：每次启动固定居中 `1280×800`，关闭/重开后不保留用户调好的窗口大小与位置。
4. **缺少键盘优先的全局入口**：切换页面、切换主题/毛玻璃、检查更新、发测试通知都只能靠鼠标逐级点菜单，缺少 `⌘K` 命令面板。

本规范拆分为两张独立看板卡推进：**Card N1（快捷键单一真源 + 原生顶部菜单栏 + 快捷键设置页）** 与 **Card N2（窗口几何持久化 + `⌘K` 全局命令面板）**。

## 2. 工程红线（Hard Constraints）

1. **零新增外部依赖**：只使用现有 `gpui_kit` / `gpui_component` / `melody_core`，不得引入第三方命令面板或快捷键 crate，保住 11 MB 的 Release 产物体积与 `0.0%` 空闲 CPU 基线。
2. **快捷键单一真源**：所有快捷键的 `id`、中文名称、分组、keystroke 字符串与展示键帽集中定义在一份静态表中，同时驱动 `cx.bind_keys`、原生菜单栏与「设置 → 快捷键」页，禁止三处各写一份造成漂移。
3. **不抢输入框焦点**：单键或编辑类操作不得劫持 `Input` 文本输入；全局快捷键统一使用 `cmd-`（非 macOS 用 `ctrl-`）修饰键。
4. **多屏安全钳制**：窗口几何恢复必须校验当前连接的显示器工作区边界；当外接显示器拔出或配置坐标越界时，自动安全回退到可见屏幕内或默认居中，绝不能把窗口恢复到屏幕外。
5. **配置向后兼容**：`LayoutSettings` 新增字段全部带 `#[serde(default)]`，缺失时静默回退默认值；遵守工作区 strict lints（`unsafe_code = "forbid"`、`unwrap_used = "deny"`、`expect_used = "deny"`）。

## 3. Card N1 规格：全局快捷键体系、原生顶部菜单栏与快捷键设置页

### 3.1 统一 Action 与快捷键真源（`crates/melody-app/src/shortcuts.rs`）

新建 `shortcuts.rs`，集中声明所有应用级 Actions 与静态快捷键目录 `SHORTCUT_SPECS`：

| 分组 | Action | macOS 快捷键 | 非 macOS | 中文说明 |
| :--- | :--- | :--- | :--- | :--- |
| 效率与搜索 | `OpenCommandPalette` | `⌘K` (`cmd-k`) | `ctrl-k` | 打开全局命令面板（N1 声明绑定，N2 挂载弹窗） |
| 效率与搜索 | `FocusSearch` | `⌘F` (`cmd-f`) | `ctrl-f` | 聚焦资料空间搜索框 |
| 导航 | `SwitchToLibrary` | `⌘1` (`cmd-1`) | `ctrl-1` | 切换到「资料空间」 |
| 导航 | `SwitchToWorkbench` | `⌘2` (`cmd-2`) | `ctrl-2` | 切换到「工作台」 |
| 导航 | `SwitchToNotifications` | `⌘3` (`cmd-3`) | `ctrl-3` | 切换到「通知历史」 |
| 导航 | `SwitchToThemePreview` | `⌘4` (`cmd-4`) | `ctrl-4` | 切换到「主题预览」 |
| 导航 | `OpenSettings` | `⌘,` (`cmd-,`) | `ctrl-,` | 打开「设置」 |
| 导航 | `NavigateBack` | `⌘[` (`cmd-[`) | `ctrl-[` | 导航后退 |
| 导航 | `NavigateForward` | `⌘]` (`cmd-]`) | `ctrl-]` | 导航前进 |
| 视图与外观 | `ToggleSidebar` | `⌘B` (`cmd-b`) | `ctrl-b` | 折叠 / 展开侧边栏 |
| 视图与外观 | `ToggleThemeMode` | `⌘⇧D` (`cmd-shift-d`) | `ctrl-shift-d` | 在浅色 / 深色模式间快速切换 |
| 窗口与应用 | `HideOrCloseWindow` | `⌘W` (`cmd-w`) | `ctrl-w` | 关闭窗口（按托盘配置隐藏到托盘或退出） |
| 窗口与应用 | `OpenAbout` | — | — | 打开「设置 → 关于」（供菜单栏使用） |
| 窗口与应用 | `CheckForUpdates` | — | — | 后台检查更新并跳转「关于」页 |
| 窗口与应用 | `QuitApp` | `⌘Q` (`cmd-q`) | `ctrl-q` | 退出 Melody Alpha（触发同步落盘后退出） |

关键要求：

- 提供 `register_key_bindings(cx: &mut App)` 从 `SHORTCUT_SPECS` 生成全部 `KeyBinding`，替换 `main.rs` 中原有的单行 `ToggleSidebar` 绑定。
- 在 `ShellView` 上统一注册 `.on_action(...)` 处理导航、视图、搜索、深浅色切换；在全局 `cx.on_action(...)` 注册 `QuitApp`、`OpenSettings`、`OpenAbout`、`CheckForUpdates`、`HideOrCloseWindow`，确保即使窗口处于失焦/菜单栏触发态也能正确响应。
- `ToggleThemeMode` 行为：当前实际渲染为深色时切到 `ThemeMode::Light`，浅色时切到 `ThemeMode::Dark`，走 `settings::apply_appearance` 统一写盘并刷新主题。
- 提供纯函数 `filter_shortcuts(query: &str)`（按名称、分组、快捷键文本大小写不敏感匹配），供快捷键设置页与单元测试复用。

### 3.2 macOS 原生顶部菜单栏（`crates/melody-app/src/menus.rs`）

新建 `menus.rs`，在启动阶段调用 `cx.set_menus(build_app_menus())` 注册标准桌面应用菜单：

- **Melody Alpha**：关于 Melody Alpha / 分隔线 / 设置… (`⌘,`) / 检查更新… / 分隔线 / 退出 Melody Alpha (`⌘Q`)
- **文件**：切换到工作台 (`⌘2`) / 分隔线 / 关闭窗口 (`⌘W`)
- **视图**：切换侧边栏 (`⌘B`) / 命令面板… (`⌘K`) / 聚焦搜索 (`⌘F`) / 分隔线 / 资料空间 (`⌘1`) / 工作台 (`⌘2`) / 通知历史 (`⌘3`) / 主题预览 (`⌘4`) / 分隔线 / 后退 (`⌘[`) / 前进 (`⌘]`) / 分隔线 / 切换深浅色 (`⌘⇧D`)

所有菜单项绑定到 `shortcuts.rs` 中对应的 Action，确保系统菜单栏自动展示对应快捷键并触发同一套处理逻辑。

### 3.3 「设置 → 快捷键」页落地（`crates/melody-app/src/settings/shortcuts_page.rs`）

- 将 `SettingsEntry::Shortcuts` 在 `settings/mod.rs` 中的 `is_implemented()` 改为 `true`，并在 `SettingsView` 中挂载 `ShortcutsPage`。
- 页面结构遵循既有 `settings_group` / `setting_row` 风格：
  - 顶部带圆角搜索框（可按功能名或键位如 `cmd` / `B` / `侧边栏` 实时过滤，`Esc` 清空）；
  - 按分组展示全部快捷键，右侧用等宽键帽徽章（如 `⌘` `B`）呈现；
  - 搜索无结果时显示中文空状态，并通过 `motion::animated_fade` 淡入。

## 4. Card N2 规格：窗口几何状态持久化与全局命令面板（`⌘K`）

### 4.1 窗口位置与尺寸持久化（`crates/melody-core/src/layout.rs` + `app_state.rs` + `main.rs`）

1. **配置模型（`melody-core/src/layout.rs`）**：
   - 新增结构体 `WindowBoundsConfig`：
     ```rust
     #[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
     pub struct WindowBoundsConfig {
         pub x: f32,
         pub y: f32,
         pub width: f32,
         pub height: f32,
         #[serde(default)]
         pub maximized: bool,
     }
     ```
   - 在 `LayoutSettings` 中新增 `pub window_bounds: Option<WindowBoundsConfig>`（默认 `None`，带 `#[serde(default)]`）。
   - 提供纯函数几何校验与多屏安全钳制 `sanitize_window_bounds(saved, min_size, displays) -> Option<WindowBoundsConfig>`：
     - 过滤 NaN / Infinity / 非正尺寸；
     - 将 `width` / `height` 钳制在 `[min_width, display.width]` 与 `[min_height, display.height]`；
     - 检查窗口标题栏安全区（顶部 `38px` 且至少 `120px` 宽度）是否落在任一已连接显示器工作区内；若全部落在屏外（例如拔掉外接屏），自动平移回主显示器可见工作区或返回 `None` 居中打开。
2. **持久化时机（`app_state.rs` + `main.rs`）**：
   - 窗口创建时（`open_main_window`）读取已保存的 `window_bounds`，经 `sanitize_window_bounds` 与 `cx.displays()` 校验后决定 `WindowBounds::Windowed(...)` / `Maximized(...)` 或回退 `WindowBounds::centered(...)`。
   - 监听窗口 bounds 变化（`window.observe_window_bounds`），写入 `AppState::set_window_bounds`（复用 400ms 防抖写盘，拖拽缩放期间不频繁刷盘）；退出前 `save_now()` 同步落盘。

### 4.2 全局命令面板（`⌘K`，`crates/melody-app/src/command_palette.rs`）

1. **命令目录与匹配引擎（纯函数可单测）**：
   - 定义 `CommandId`、`CommandCategory`（导航 / 外观与视图 / 工具与系统）与 `CommandItem`（id、中文标题、副标题、分类、搜索关键词/英文别名、可选快捷键提示）。
   - 提供纯函数 `filter_commands(query: &str, commands: &[CommandItem]) -> Vec<usize>`：
     - 空查询按分类顺序返回全部命令；
     - 非空查询按标题前缀 > 标题包含 > 关键词/别名包含评分排序，支持大小写不敏感与空格分词。
   - 覆盖命令至少包含：
     - 导航：资料空间 / 工作台 / 通知历史 / 主题预览 / 设置（常规 / 外观 / 通知 / 布局与标签页 / 快捷键 / 关于）
     - 外观与视图：折叠或展开侧边栏 / 切换浅色·深色·跟随系统 / 开关毛玻璃 / 开关减弱动态效果 / 切换列表·网格视图
     - 工具与系统：检查更新 / 发送测试通知 / 重置工作区布局 / 退出 Melody Alpha
2. **交互与视觉**：
   - 按 `⌘K`（或点击菜单栏「视图 → 命令面板…」）在窗口顶层居上弹出居中命令面板（宽 `540px`，圆角 `12px`，带半透明暗色遮罩），自动聚焦输入框；再按 `⌘K`、`Esc` 或点击遮罩关闭。
   - 键盘完整支持：`↑` / `↓` 循环移动高亮项、`Enter` 执行高亮命令并关闭面板。
   - 进场动效统一走 `crate::motion`（面板使用 `animated_enter_flow` / 遮罩使用 `animated_fade`），尊重 `reduce_motion`，播完即停，不产生空闲 CPU。

## 5. 验收标准

- **静态质量**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 零警告零失败。
- **Card N1 单测**：
  - `SHORTCUT_SPECS` 唯一性校验（无重复 id、无重复非空 keystroke、中文标题非空）；
  - `filter_shortcuts` 按功能名、分组名、按键字符过滤的边界用例；
  - `SettingsEntry::Shortcuts.is_implemented() == true` 且搜索关键词命中。
- **Card N2 单测**：
  - `WindowBoundsConfig` 序列化往返、旧版缺少 `window_bounds` 字段兼容、NaN/负尺寸丢弃；
  - `sanitize_window_bounds` 多屏场景（正常恢复、超大尺寸钳制、外接屏拔出后坐标落屏外自动拉回主屏）；
  - `filter_commands` 排序优先级、空格分词、空结果、大小写不敏感测试。
- **性能与打包基线**：复测 `./scripts/bundle-macos.sh` 与 `./scripts/measure-macos-app.sh`，空闲 CPU 维持 `0.0%`，`.app` 体积保持在 `11–12 MB` 量级。

## 6. 看板任务 Prompt（可直接复制使用）

### 看板卡 N1 Prompt（先发这张）

```markdown
请严格按 `docs/09-NATIVE-EXPERIENCE-SPEC.md` 的 Card N1 规范执行：

1. 新建 `crates/melody-app/src/shortcuts.rs`，集中声明全局 Actions（`OpenCommandPalette`、`FocusSearch`、`SwitchToLibrary`、`SwitchToWorkbench`、`SwitchToNotifications`、`SwitchToThemePreview`、`OpenSettings`、`NavigateBack`、`NavigateForward`、`ToggleSidebar`、`ToggleThemeMode`、`HideOrCloseWindow`、`OpenAbout`、`CheckForUpdates`、`QuitApp`）与唯一真源静态表 `SHORTCUT_SPECS`，提供 `register_key_bindings(cx)` 与纯函数 `filter_shortcuts(query)`，并在 `main.rs` 与 `shell/mod.rs` 接通全部 Action 处理器。
2. 新建 `crates/melody-app/src/menus.rs`，在启动时调用 `cx.set_menus` 注册标准 macOS 顶部应用菜单栏（Melody Alpha / 文件 / 视图），菜单项统一绑定 `shortcuts.rs` 中的 Action。
3. 新建 `crates/melody-app/src/settings/shortcuts_page.rs`，将 `SettingsEntry::Shortcuts` 落地为可搜索的分组快捷键列表页（等宽键帽徽章 + `motion::animated_fade` 空状态），更新 `SettingsEntry::is_implemented()` 与 `SettingsView`。
4. 零新增外部依赖，补齐快捷键唯一性与过滤单测，跑通 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。
```

### 看板卡 N2 Prompt（待 N1 验收通过后再发）

```markdown
请在 N1 基础上严格按 `docs/09-NATIVE-EXPERIENCE-SPEC.md` 的 Card N2 规范执行：

1. 在 `crates/melody-core/src/layout.rs` 新增 `WindowBoundsConfig` 与 `LayoutSettings::window_bounds: Option<WindowBoundsConfig>`（向后兼容旧配置），实现纯函数多屏安全钳制 `sanitize_window_bounds` 及完整单元测试；在 `app_state.rs` 与 `main.rs` 接入启动恢复窗口几何信息与 `observe_window_bounds` 防抖持久化。
2. 新建 `crates/melody-app/src/command_palette.rs`，实现全局命令面板（`⌘K` 呼出/切换、`Esc` 或点遮罩关闭、`↑`/`↓`/`Enter` 键盘操作、纯函数评分模糊搜索 `filter_commands`、导航/外观与视图/工具与系统三大分组高频命令），动效统一复用 `crate::motion` 并尊重 `reduce_motion`，在 `shell/mod.rs` 接通 `OpenCommandPalette` Action。
3. 零新增外部依赖，补齐窗口边界钳制与命令匹配单测，跑通 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`，并用 `./scripts/bundle-macos.sh` 与 `./scripts/measure-macos-app.sh` 复测确认空闲 CPU 维持 0.0%。
```
