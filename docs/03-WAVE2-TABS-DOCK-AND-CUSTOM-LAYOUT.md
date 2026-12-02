# Wave 2：标签页系统 + 自定义可拖拽布局（Dock）+ 工作区骨架

> **历史文档（Wave 2）**：本文的胶囊 Tabs、列表/网格视图与 Dock 工作台已在 PL-8 随演示页一并移除；当前壳层只保留插件页面、插件中心与设置。

> **目标**：在右侧圆角主卡片内实现两套互补的标签与布局能力——既完整还原图一的“胶囊筛选 Tabs + 列表/网格双视图”，又集成 `gpui-component` 原生 Dock 系统实现可拖拽多标签、嵌套分屏与布局持久化。
> **前置条件**：`CP-1` 已由 Tech Lead 验收通过。

## 1. 详细任务拆解

### 1.1 图一主工作区视图（资料空间模式）
在 `crates/melody-app/src/workspace/home_view.rs` 实现高还原度工作区主页：
- **顶部操作栏**：
  - 左侧：当前分类大标题（如“全部”）。
  - 右侧：圆角搜索输入框（使用 `gpui_component::input::Input`，支持实时按标题过滤下方条目）+ 深色主按钮“创建 ⌄”（点击弹出 `DropdownMenu`，包含“新建页面 / 新建幻灯片 / 新建电子表格 / 新建自定义工作台标签”）。
- **胶囊筛选标签栏**：
  - 左侧使用 [`gpui_component::tab::Tabs`](https://gpui-kit.com/component/tabs)（Pill 样式），提供中文分类标签：`推荐`、`页面`、`幻灯片`、`电子表格`、`图像`、`站点`。
  - 右侧放置视图模式切换按钮组（网格图标 / 列表图标），状态绑定并持久化到 `config.layout.view_mode`。
- **内容展示区（Mock 演示数据）**：
  - 准备 10–12 条覆盖不同类型（文档、压缩包、SVG、幻灯片）的内置示例条目，用于验证筛选、搜索与排序交互。
  - **列表视图**：每行含文件类型图标、标题、相对时间、所有者头像与名称；鼠标悬停整行呈圆角浅灰高亮，左侧出现多选框，右侧出现 `...` 更多操作菜单（预览 / 重命名占位 / 删除到回收站）。
  - **网格视图**：自适应多列卡片布局，展示缩略图占位与标题信息。

### 1.2 自定义可拖拽布局与多标签工作台（Dock 系统）
在 `crates/melody-app/src/workspace/dock_workspace.rs` 基于 `gpui-component` 内置 [Dock 系统](https://www.reddit.com/r/longbridge/comments/1xmg235/we_opensourced_gpuicomponent_a_desktop_ui/) 实现可自由定制的多标签/分屏工作区：
- **面板注册表（`PanelRegistry`）**：
  - 定义至少 4 种实现 `PanelView` trait 的内置面板：`WorkspaceListPanel`（资料列表）、`DetailPreviewPanel`（条目预览）、`QuickNotesPanel`（便签面板）、`ActivityLogPanel`（系统活动与状态日志）。
  - 将所有面板类型注册到全局 `PanelRegistry`，支持按类型名反序列化恢复（参考 [`gpui-component` Dock 架构](https://github.com/Kuddev/gpui-component/blob/main/CLAUDE.md)）。
- **DockArea 交互能力**：
  - 支持顶部多标签切换、拖拽标签重排、拖出形成左右/上下嵌套分屏（`DockItem::Split` / `DockItem::Tabs`）、面板缩放与最大化（Zoom）。
  - 在工作台顶部工具条提供 3 个快捷控制按钮：
    - `+ 添加面板`（下拉选择任一已注册面板插入当前激活标签组）
    - `锁定/解锁布局`（绑定 `config.layout.layout_locked`，锁定后禁止误拖）
    - `重置默认布局`（一键恢复标准两栏/三栏预设）
- **布局持久化与容错**：
  - 监听 Dock 布局变更事件，将 `DockArea` 序列化为 JSON 字符串防抖写入 `config.layout.dock_layout_json`。
  - 启动时尝试反序列化恢复；若 `dock_layout_json` 为空、版本不兼容或包含未知面板 ID，自动捕获错误、记录 `tracing::warn!` 并无感回退到默认布局，**绝不 panic**。

### 1.3 导航联动（Icon Rail + Sidebar + 主卡片）
- 点击最左 Icon Rail 的“资料空间”切换到图一主视图；点击“工作台（自定义布局）”切换到 `DockArea` 视图；点击“设置”切换到设置视图（Wave 3 填充完整内容）。
- 侧边栏顶部的 `<` `>` 前进/后退按钮接入轻量导航历史栈（`Vec<AppRoute>` + 游标），支持在资料空间、工作台、设置页之间前进与后退。

## 2. 本阶段禁止事项

- 禁止自己手写拖拽分屏算法，必须使用 `gpui-component` 内置的 `DockArea` / `PanelView` / `PanelRegistry`。
- 禁止在主列表中使用裸 `for` 循环一次性渲染上千条未虚拟化节点（示例数据较少时可正常渲染，但需预留 `VirtualList` 迁移接口注释）。
- 禁止破坏 Wave 1 已验证的半透明侧边栏和右侧圆角白底卡片外观。

## 3. Checkpoint CP-2（强制停机验收清单）

完成 Wave 2 后，Coding Agent **必须停下**并按标准格式提交汇报：

1. **工程与测试**：
   - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 全通过。
   - 新增至少 2 个单元测试：验证布局 JSON 正常序列化/反序列化往返，以及传入损坏 JSON 时安全回退默认布局。
2. **图一工作区还原度**：
   - 胶囊 `Tabs` 切换能正确过滤下方条目；搜索框输入关键词可实时筛选；网格/列表模式切换生效且重启后保留。
   - 列表行悬停高亮、复选框与 `...` 下拉菜单交互流畅，无错位或多余分割线。
3. **自定义布局（Dock）验收**：
   - 可在工作台内新增面板、拖拽标签排序、拖成左右/上下分屏。
   - 开启“锁定布局”后无法拖动面板；点击“重置默认布局”立即还原。
   - 修改分屏结构后关闭并重启应用，布局与上次关闭前完全一致。
4. **导航历史**：
   - 顶栏 `<` `>` 按钮在“资料空间 ↔ 工作台 ↔ 设置”之间切换正确，无历史时按钮呈禁用态。
