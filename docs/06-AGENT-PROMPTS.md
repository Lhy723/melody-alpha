# Melody Alpha — Coding Agent 执行 Prompt 集合与纠偏模板

> **历史文档**：文中的 Wave 1–2 Prompt 会要求实现已移除的资料空间 / 工作台演示页；新任务请以 `docs/13` / `docs/15` 的插件宿主规范为准。

> **使用方式**：按顺序每次只复制**一个 Wave 的完整 Prompt** 发给外部 Coding Agent（Claude Code / Codex 等）。Agent 到达对应 Checkpoint 停机并输出验收汇报后，将汇报粘贴给 Tech Lead（我）进行逐行代码检查；若有问题，使用第 6 节的“返工纠偏 Prompt 模板”发回修正；验收通过后再发下一个 Wave。

---

## 1. 通用系统约束（已内嵌在下方各 Wave Prompt 中，也可置顶作为项目 CLAUDE.md / AGENTS.md）

> 你正在开发 `melody-alpha`（位于 `/Users/lhy/Project/Client/melody-alpha`），这是一个基于 Rust + `gpui-kit`（`0.11.x`）的 macOS 桌面应用壳层。
> 必须严格遵守 `docs/00-MASTER-ROADMAP.md` 与 `docs/01-ARCHITECTURE-AND-DESIGN-SPEC.md` 中的所有架构契约、中文默认界面要求和全局红线：
> 1. 优先复用 `gpui-kit` / `gpui-component` 原生组件，禁止手搓已有基础组件。
> 2. 不确定的 `gpui-kit` / `gpui-tray` API 必须先查本地依赖源码或 `cargo doc` 核实，禁止编造方法名。
> 3. UI 回调与配置读写禁止 `.unwrap()` / `.expect()`。
> 4. 严禁越权开发下一 Wave 内容；完成当前 Wave 的 Checkpoint 自检后**立即停止**，按标准格式输出验收汇报，等待 Tech Lead 审查。

---

## 2. Wave 1 执行 Prompt（工程初始化 + 半透明可调宽三段式壳层）

```text
请先完整阅读以下三份文档，不要跳过任何章节：
1. docs/00-MASTER-ROADMAP.md
2. docs/01-ARCHITECTURE-AND-DESIGN-SPEC.md
3. docs/02-WAVE1-SHELL-AND-VIBRANCY.md

你的唯一任务是严格按照 docs/02-WAVE1-SHELL-AND-VIBRANCY.md 完成 Wave 1，并在 Checkpoint CP-1 处停止，绝不提前实现 Wave 2/3/4 的功能。

执行要求：
1. 初始化 Cargo Workspace（melody-core + melody-app），引入 gpui-kit 0.11.x 及核心配置持久化依赖；如有 API 签名不确定，先查阅本地依赖源码确认。
2. 实现 AppConfig 的默认值、原子写盘（tmp + rename）与损坏备份回退，并编写对应单元测试。
3. 搭建三段式窗口壳层：
   - 窗口开启 WindowBackgroundAppearance::Blurred（封装在 apply_window_backdrop 中以便后续开关/降级），顶层使用 gpui_component::Root 包裹。
   - 最左侧固定 52px 半透明 Icon Rail（顶部 38px 避让 macOS 红绿灯）。
   - 中间使用 gpui_component::sidebar + h_resizable 实现半透明可调宽侧边栏（默认 240px，约束 180px–380px，支持 Cmd+B 与顶栏按钮折叠，防抖保存宽度，顶栏空白处可拖动窗口）。
   - 右侧为完全不透明纯白圆角主卡片（rounded 12px，外层 6px 留白，无多余硬分割线），内部放 Wave 1 路由与宽度联调占位视图。
4. 全界面默认简体中文；所有回调与持久化零 unwrap/expect。
5. 完成后依次运行：
   - cargo fmt --check
   - cargo clippy --workspace --all-targets -- -D warnings
   - cargo test --workspace
6. 全部通过后，严格按照 docs/00-MASTER-ROADMAP.md 第 5 节的格式输出《Checkpoint CP-1 验收汇报》，然后立即停止等待 Tech Lead 逐行审查。
```

---

## 3. Wave 2 执行 Prompt（标签页系统 + 自定义可拖拽布局 Dock）

```text
Wave 1（CP-1）已验收通过。请阅读：
1. docs/00-MASTER-ROADMAP.md
2. docs/01-ARCHITECTURE-AND-DESIGN-SPEC.md
3. docs/03-WAVE2-TABS-DOCK-AND-CUSTOM-LAYOUT.md

你的唯一任务是严格按照 docs/03-WAVE2-TABS-DOCK-AND-CUSTOM-LAYOUT.md 完成 Wave 2，并在 Checkpoint CP-2 处停止。

执行要求：
1. 在右侧主卡片中实现“资料空间”主页（home_view.rs）：
   - 顶部大标题 + 圆角搜索框（实时过滤）+ 深色“创建 ⌄”下拉菜单。
   - 左侧使用 gpui_component::tab::Tabs 实现胶囊筛选标签（推荐/页面/幻灯片/电子表格/图像/站点），右侧网格/列表视图切换按钮并持久化。
   - 内置 10–12 条示例条目，列表视图支持悬停圆角高亮、左侧复选框、右侧 ... 操作菜单。
2. 基于 gpui-component 内置 Dock 系统实现“工作台（自定义布局）”视图（dock_workspace.rs）：
   - 注册至少 4 个 PanelView 到 PanelRegistry（资料列表、条目预览、便签、活动日志）。
   - 支持多标签拖拽排序、嵌套分屏、锁定/解锁布局、新增面板与重置默认布局。
   - 实现 Dock 布局 JSON 防抖持久化、启动恢复以及损坏 JSON 安全回退，并补充单元测试。
3. 打通左侧 Icon Rail 路由切换与顶栏 < > 前进/后退历史栈。
4. 禁止破坏 CP-1 已验证的半透明侧栏、圆角主卡片与标题栏拖动体验。
5. 运行 cargo fmt --check、cargo clippy --workspace --all-targets -- -D warnings、cargo test --workspace 全部通过后，按标准格式输出《Checkpoint CP-2 验收汇报》并立即停止。
```

---

## 4. Wave 3 执行 Prompt（设置页 + 简易外观设置 + 关于页）

```text
Wave 2（CP-2）已验收通过。请阅读：
1. docs/00-MASTER-ROADMAP.md
2. docs/01-ARCHITECTURE-AND-DESIGN-SPEC.md
3. docs/04-WAVE3-SETTINGS-APPEARANCE-ABOUT.md

你的唯一任务是严格按照 docs/04-WAVE3-SETTINGS-APPEARANCE-ABOUT.md 完成 Wave 3，并在 Checkpoint CP-3 处停止。

执行要求：
1. 实现设置模式下的双栏联动（settings_view.rs）：
   - 左侧半透明侧栏切换为“设置”标题 + 搜索框（支持关键词过滤、Esc 清空、中文空状态）+ 分组导航。
   - 右侧主卡片使用 gpui_component::setting::{SettingPage, SettingGroup, SettingField} 渲染。
2. 高还原实现“外观”设置页（appearance_page.rs）与 theme_bridge.rs：
   - 通过 SettingFieldElement 自定义渲染“颜色模式”三连微型预览卡片（跟随系统 / 浅色 / 深色）。
   - 实现主题预设下拉（含导入/复制 JSON 按钮）、强调色胶囊下拉、背景/前景色 Hex 选择器（带校验）、字体下拉。
   - 底部左侧“高级 >”折叠区放入“左侧栏半透明毛玻璃开关”与“透明度滑块（55%-95%）”，右侧放“重置为默认设置”。
   - 所有外观修改必须通过 cx.theme() 实时生效且持久化，同时确保左侧侧栏保持半透明而右侧主卡片保持不透明。
3. 实现“布局与标签页”设置子页（layout_page.rs）和“关于”页（about_page.rs，含版本号、架构、复制诊断信息、检查更新占位入口）。
4. 补充 Hex 校验、主题预设切换与重置默认单元测试；确保全项目无硬编码散落色值。
5. 运行 fmt / clippy / test 全通过后，按标准格式输出《Checkpoint CP-3 验收汇报》并立即停止。
```

---

## 5. Wave 4 执行 Prompt（托盘 + 系统通知 + 自动更新 + macOS 打包脚本）

```text
Wave 3（CP-3）已验收通过。请阅读：
1. docs/00-MASTER-ROADMAP.md
2. docs/01-ARCHITECTURE-AND-DESIGN-SPEC.md
3. docs/05-WAVE4-SYSTEM-INTEGRATION.md

你的唯一任务是严格按照 docs/05-WAVE4-SYSTEM-INTEGRATION.md 完成 Wave 4，并在 Checkpoint CP-4 处停止。

执行要求：
1. 系统托盘与后台常驻（tray.rs）：
   - 集成 gpui-tray 复用 GPUI 事件循环，配置 QuitMode::Explicit，实现“关闭主窗口隐藏至托盘驻留”。
   - 准备 macOS 模板托盘图标，注册托盘菜单（显示/隐藏主窗、打开设置、发送测试通知、检查更新、退出），并在设置页常规分组提供“关闭窗口最小化到托盘”开关。
2. 系统通知（melody-core/src/notification.rs + notification_page.rs）：
   - 接入 notify-rust（macOS 启用 UNUserNotificationCenter / mac-usernotifications）。
   - 检测 .app Bundle 环境：打包签名后走原生系统通知，裸 cargo run 模式下优雅降级为应用内 Toast 提示，禁止 panic 或阻塞主线程。
   - 在设置页通知分组联动开关与“发送测试通知”按钮。
3. 自动更新（melody-core/src/updater.rs + about_page.rs）：
   - 实现完整更新状态机（Idle / Checking / UpToDate / Available / Downloading / ReadyToRestart / Error）。
   - 通过 Cargo feature 同时支持生产更新后端（sparklers 或 velopack，请在汇报中明确最终选型与版本）及本地可离线验证的 mock-updater 后端；在关于页与托盘菜单打通交互与更新日志弹窗。
4. 编写 scripts/bundle-macos.sh：一键编译、组装 Melody Alpha.app、生成 Info.plist 并执行 ad-hoc codesign 签名。
5. 补充单元测试并执行全量 fmt / clippy / test 及 ./scripts/bundle-macos.sh --debug 验证，按标准格式输出《Checkpoint CP-4 验收汇报》并停止。
```

---

## 6. Tech Lead 逐行审查后的返工纠偏 Prompt 模板

> 当你把 Agent 的 Checkpoint 汇报发给我检查后，如果我指出了具体问题，把以下模板填入问题列表发回给 Coding Agent：

```text
Checkpoint CP-[X] 未通过 Tech Lead 逐行验收，请仅修复以下问题，不要改动无关文件，也不要提前进入下一 Wave：

需要修正的问题清单：
1. [文件路径:行号] 问题描述与期望修正方式
2. [文件路径:行号] 问题描述与期望修正方式
3. [视觉/交互问题] 具体现象与修复要求

修复完成后，重新执行：
- cargo fmt --check
- cargo clippy --workspace --all-targets -- -D warnings
- cargo test --workspace

仅输出《Checkpoint CP-[X] 复检汇报》（列出每条问题的修复 diff 摘要与最新测试结果），然后停止等待再次验收。
```
