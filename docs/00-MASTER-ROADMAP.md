# Melody Alpha — GPUI 桌面应用壳层 Agent 开发总纲与路线图

> **定位**：本文档是 `melody-alpha` 桌面端壳层的总控规范，面向外部 Coding Agent（如 Claude Code、Codex）与 Tech Lead（人工/AI 逐行验收者）协作开发。
> **核心原则**：先把壳层布局、半透明侧边栏、可调宽、标签页、自定义布局、设置/外观/关于页、系统通知、托盘和自动更新做成高完成度底座，**暂不耦合具体业务功能**。

## 1. 技术栈与版本基线

- **语言与构建**：Rust（Cargo Workspace，严格开启 `clippy` 与 `fmt` 检查）
- **UI 框架与组件库**：[`gpui-kit`](https://github.com/longbridge/gpui-kit)（`0.11.x`，统一重导出 GPUI、`gpui_kit::component`、`gpui_kit::base`、`gpui_kit::assets`；参考 [Release Notes](https://gpui-kit.com/releases) 与 [Design Guides](https://github.com/longbridge/gpui-kit/blob/main/skills/gpui-kit-design-guides/references/design-guides.md)）
- **核心内置组件优先清单**：
  - 侧边栏导航：[`gpui_component::sidebar`](https://docs.rs/gpui-component/latest/gpui_component/sidebar/index.html)
  - 可调宽分割：[`Resizable` / `h_resizable` / `ResizablePanelGroup`](https://gpui-kit.com/component/resizable)
  - 标签页：[`Tabs`](https://gpui-kit.com/component/tabs)
  - 自定义拖拽分栏与布局持久化：[`gpui-component` Dock 系统](https://www.reddit.com/r/longbridge/comments/1xmg235/we_opensourced_gpuicomponent_a_desktop_ui/)（`DockArea`、`DockItem`、`PanelView`、`PanelRegistry`）
  - 设置页：[`gpui_component::setting`](https://docs.rs/gpui-component/latest/gpui_component/setting/struct.SettingPage.html)（`SettingPage`、`SettingGroup`、`SettingField`、`SettingFieldElement`）
  - 主题与外观：[`Theme` / `ThemeConfig`](https://github.com/longbridge/gpui-kit/releases)
- **系统原生能力扩展**：
  - 系统托盘：[`gpui-tray`](https://github.com/domenkozar/gpui-tray)（复用 GPUI 主事件循环，配合 `QuitMode::Explicit`）
  - 系统通知：[`notify-rust`](https://crates.io/crates/notify-rust)（macOS 现代后端基于 [`mac-usernotifications`](https://docs.rs/mac-usernotifications) 封装 `UNUserNotificationCenter`）
  - 自动更新：纯 macOS 优先 [`sparklers`](https://github.com/slint-ui/sparklers)（Sparkle 绑定），跨平台优先 [`velopack`](https://docs.rs/velopack)
- **默认语言**：**简体中文**为默认界面语言（所有按钮、菜单、空状态、错误提示与配置项均提供规范中文文案）。

## 2. 文档体系索引

| 文档 | 内容范围 | 何时必读 |
| :--- | :--- | :--- |
| [00-MASTER-ROADMAP.md](./00-MASTER-ROADMAP.md) | 总纲、技术栈基线、全局红线、Checkpoint 验收协议 | 所有 Wave 开始前 |
| [01-ARCHITECTURE-AND-DESIGN-SPEC.md](./01-ARCHITECTURE-AND-DESIGN-SPEC.md) | Workspace 架构、三段式视觉规格、核心数据结构与 Trait | 所有 Wave 开始前 |
| [02-WAVE1-SHELL-AND-VIBRANCY.md](./02-WAVE1-SHELL-AND-VIBRANCY.md) | Wave 1：工程骨架、窗口毛玻璃、标题栏融合、可调宽半透明侧栏、圆角主卡片 | 执行 Wave 1 时 |
| [03-WAVE2-TABS-DOCK-AND-CUSTOM-LAYOUT.md](./03-WAVE2-TABS-DOCK-AND-CUSTOM-LAYOUT.md) | Wave 2：胶囊筛选 Tabs、Dock 多标签/分屏、布局持久化与重置 | 执行 Wave 2 时 |
| [04-WAVE3-SETTINGS-APPEARANCE-ABOUT.md](./04-WAVE3-SETTINGS-APPEARANCE-ABOUT.md) | Wave 3：设置页、图二同款外观面板（颜色模式卡片/主题/色值/字体）、关于页 | 执行 Wave 3 时 |
| [05-WAVE4-SYSTEM-INTEGRATION.md](./05-WAVE4-SYSTEM-INTEGRATION.md) | Wave 4：托盘驻留、系统通知、自动更新服务与 macOS `.app` 打包签名脚本 | 执行 Wave 4 时 |
| [06-AGENT-PROMPTS.md](./06-AGENT-PROMPTS.md) | 可直接复制给 Coding Agent 的完整 Prompt 集合与返工纠偏模板 | 派发任务与纠偏时 |
| [07-RELEASE-PROFILE-ACCEPTANCE.md](./07-RELEASE-PROFILE-ACCEPTANCE.md) | Release profile 瘦身、feature 审计、`.app` 体积与空闲内存基线与复测方法 | 发布验收、动 `Cargo.toml` profile/feature 时 |

## 3. 分阶段推进与强制检查点（Gate）

开发严格分为 4 个 Wave。**每个 Wave 末尾设有硬性检查点（Checkpoint），Coding Agent 必须在到达检查点后停下，提交自检报告并等待 Tech Lead 逐行审查通过后，才能进入下一个 Wave。**

1. **Wave 1 → `CP-1`（视觉壳层与半透明调宽验收）**：验证三段式布局、左侧毛玻璃透底、右侧纯白圆角主卡片、红绿灯安全区、拖拽调宽与宽度持久化。
2. **Wave 2 → `CP-2`（标签页与自定义布局验收）**：验证筛选 `Tabs`、Dock 拖拽分栏/多标签、布局 JSON 保存与重启恢复、损坏配置回退。
3. **Wave 3 → `CP-3`（设置、外观与关于页验收）**：验证设置搜索与分组切换、浅色/深色/跟随系统三连预览卡、主题/强调色/背景/前景/字体实时生效、重置默认与关于页。
4. **Wave 4 → `CP-4`（原生系统能力与打包终验收）**：验证 `.app` Bundle 打包签名、托盘常驻与菜单联动、系统通知弹窗、自动更新状态机（含本地 Mock Feed 测试）以及全量 lint/test。

## 4. 全局工程红线（Hard Guardrails）

Coding Agent 在任何 Wave 中违反以下任意一条，Checkpoint 直接判定不通过并打回重写：

1. **优先复用 `gpui-kit` 内置组件**：凡是 `gpui-component` 已提供的组件（`Sidebar`、`Resizable`、`Tabs`、`DockArea`、`SettingPage`、`Button`、`Input`、`Select`、`Dialog`、`DropdownMenu`），禁止自己从零手搓 `div()` 模拟交互。
2. **禁止越权推进**：每次只允许完成当前指定 Wave 的范围，禁止提前写下一个 Wave 的半成品代码或“顺手重构”未涉及模块。
3. **禁止在 UI 回调与持久化路径中使用 `.unwrap()` / `.expect()`**：所有文件读写、JSON 反序列化、系统 API 调用必须返回 `Result` 并在失败时记录 `tracing` 日志 + 优雅降级。
4. **禁止在侧边栏与主卡片之间出现多余硬分割线**：视觉边界依靠左侧半透明背景与右侧不透明圆角卡片的自然反差（以及极浅边框）形成，保持界面清爽。
5. **严禁无文档凭空编造 API**：遇到 `gpui-kit` 0.11 或 `gpui-tray` 的 API 签名不确定时，必须先查阅本地 `cargo doc` 或依赖源码验证后再编写，禁止靠猜测拼凑方法名。
6. **编译与静态检查零警告**：每个 Checkpoint 提交前必须保证 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 全部通过。

## 5. Checkpoint 标准汇报协议（供 Tech Lead 逐行审查）

每个 Wave 结束后，Coding Agent 必须按以下格式输出汇报（不要省略命令输出）：

```markdown
## Checkpoint CP-X 验收汇报

### 1. 本次变更清单（按文件）
- `path/to/file.rs`: 简述职责与核心改动（标注行数范围）

### 2. 自动检查结果
- `cargo fmt --check`: PASS / FAIL
- `cargo clippy --workspace --all-targets -- -D warnings`: PASS / FAIL
- `cargo test --workspace`: PASS（通过 X 项）/ FAIL

### 3. 逐项验收自查（对照 Wave 文档 Checkpoint 列表）
- [x] 条目 1：验证方式与现象
- [ ] 条目 2：未完成原因或已知限制

### 4. 关键代码片段 / 风险提示
- 列出任何使用 `unsafe`、平台条件编译 `#[cfg(target_os = "macos")]`、降级逻辑或与设计稿有微小偏差的地方。
```
