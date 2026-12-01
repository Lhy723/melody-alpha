# Wave 3：设置页 + 简易外观设置（还原图二）+ 关于页

> **目标**：基于 `gpui-component` 原生设置体系，完整还原图二的中文设置页架构与“外观”面板（含颜色模式三连预览卡、主题预设、强调色、前/背景色、字体、重置默认），并完成布局设置子页与独立关于页。
> **前置条件**：`CP-2` 已由 Tech Lead 验收通过。

## 1. 详细任务拆解

### 1.1 设置页双栏联动框架（`settings_view.rs`）
当主导航切换到“设置”模式时，左侧半透明侧边栏切换为**设置侧栏**（图二样式），右侧圆角主卡片渲染对应的 [`SettingPage`](https://docs.rs/gpui-component/latest/gpui_component/setting/struct.SettingPage.html)：
- **左侧设置侧栏**：
  - 顶部显示“设置”标题与圆角搜索输入框（支持按设置项标题/描述关键词实时过滤，按 `Esc` 清空，无匹配时显示规范中文空状态，参考 [`gpui-kit` Release Notes](https://gpui-kit.com/releases) 中 Settings 交互约定）。
  - 分组导航严格对应中文桌面端信息架构：
    - `应用`：`常规`、`外观`（默认选中）、`通知`、`布局与标签页`、`快捷键`、`关于`
    - `数据与隐私`：`配置导入导出`、`重置与清理`
- **右侧内容卡片**：
  - 使用 `gpui_component::setting::{SettingPage, SettingGroup, SettingField}` 构建标准设置行（左列标题+灰色副标题说明，右列控件），并开启 `resettable(true)` 以便在修改后展示重置交互。

### 1.2 简易外观设置页（`appearance_page.rs`，高还原图二）
在“外观”页的 `视觉风格` 分组内依次实现以下 6 项核心设置（全部实时生效，**无需重启应用**）：

1. **颜色模式（跟随系统 / 浅色 / 深色）**：
   - 使用 [`SettingFieldElement`](https://docs.rs/gpui-component/latest/gpui_component/setting/trait.SettingFieldElement.html) 自定义渲染右侧 3 张微型桌面预览卡片（图二同款）：
     - 卡 1：左浅右深拼色缩略图（跟随系统 `ThemeMode::System`）
     - 卡 2：浅色界面缩略图（浅色 `ThemeMode::Light`）
     - 卡 3：深色界面缩略图（深色 `ThemeMode::Dark`）
   - 选中卡片带强调色高亮边框；选择“跟随系统”时监听操作系统浅/深色变更自动刷新。
2. **主题预设**：
   - 右侧依次为：`导入主题 JSON` 图标按钮、`复制当前主题 JSON` 图标按钮、主题下拉选择器（内置至少 3 套预设：`默认简约`、`深海蓝`、`暖纸米白`）。
3. **强调色**：
   - 胶囊下拉选择器（左侧带实心圆点色标 + 名称，如“默认蓝 / 翡翠绿 / 珊瑚橙 / 紫罗兰 / 石墨灰”），切换后实时更新全局 `primary` / `accent` Token。
4. **背景色与前景色**：
   - 胶囊式色值选择控件（左侧圆形色块预览 + 右侧 `#FFFFFF` / `#1A1C1F` Hex 文本），点击可弹出颜色选择器或直接输入合法 6 位 Hex 值并做校验。
5. **字体**：
   - 下拉选择器（`系统默认`、`PingFang SC`、`SF Pro`、`JetBrains Mono` 等），实时写入 `Theme` 的系统字体配置。
6. **底部高级与重置区**：
   - 左侧可折叠 `高级 >` 区域：放置 **“左侧栏半透明毛玻璃（Vibrancy）”开关** 与 **“侧栏透明度”滑块（`55%–95%`）**，实时调用 Wave 1 的 `apply_window_backdrop` 生效，兼顾低配机或特殊系统版本下的纯色降级需求。
   - 右侧 `重置为默认设置` 按钮：弹窗确认后恢复全部外观默认值并写盘。

### 1.3 主题桥接层（`theme_bridge.rs`）
- 封装 `apply_appearance_to_theme(appearance: &AppearanceSettings, window: &mut Window, cx: &mut App)`：
  - 将 `AppearanceSettings` 映射到 `gpui_component::Theme` / [`ThemeConfig`](https://github.com/longbridge/gpui-kit/releases) 的语义 Token（`background`、`foreground`、`sidebar`、`primary`、`border`、`muted` 等）。
  - 特别注意：**左侧 `sidebar` Token 必须保留 alpha 透明度**（当 `sidebar_vibrancy == true` 时），而右侧主卡片使用的 `background` 必须强制 `alpha = 1.0`，避免误把右侧也变成半透明。

### 1.4 布局与标签页设置页（`layout_page.rs`）与关于页（`about_page.rs`）
- **布局与标签页设置页**：
  - 默认视图模式（列表 / 网格）、默认侧栏宽度滑块、启动时是否恢复上次 Dock 分屏布局、锁定布局开关、一键“重置工作区布局”按钮。
- **关于页（`about_page.rs`）**：
  - 居中展示应用图标、名称（`Melody Alpha`）、当前版本号（读取 `CARGO_PKG_VERSION`）、构建目标架构（如 `aarch64-apple-darwin`）、开源协议与仓库链接。
  - 放置 **“检查更新”按钮与状态文案区**（Wave 3 先绑定 `UpdaterService` 占位状态显示“当前已是最新版本”，Wave 4 接入真实/Mock 更新流）。
  - 放置“复制诊断信息”按钮（一键复制版本、OS、GPUI Kit 版本与当前主题配置摘要，方便排错）。

## 2. 本阶段禁止事项

- 禁止手写硬编码十六进制色值散落在各个视图中；所有视图颜色必须通过 `cx.theme()` 语义 Token 读取（参考 [`gpui-kit` Design Guides](https://github.com/longbridge/gpui-kit/blob/main/skills/gpui-kit-design-guides/references/design-guides.md)）。
- 禁止在用户输入非法 Hex 色值（如 `#GGGGGG`）时 panic；必须提示校验错误并保持上一合法色值。
- 禁止在 Wave 3 提前引入 `gpui-tray` 或 `notify-rust` 平台依赖。

## 3. Checkpoint CP-3（强制停机验收清单）

完成 Wave 3 后，Coding Agent **必须停下**并按标准格式提交汇报：

1. **工程与测试**：
   - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 全通过。
   - 新增至少 3 个单元测试：Hex 色值解析与非法输入拒绝、主题预设切换逻辑、重置默认设置后字段完整性校验。
2. **外观设置视觉与联动**：
   - 颜色模式 3 张微型预览卡片排版工整，点击浅色/深色/跟随系统立即切换整套界面主题，且左侧毛玻璃底色同步适配亮/暗色调。
   - 切换主题预设、强调色、背景/前景色、字体与侧栏透明度滑块均**无重启即时生效**。
   - 点击“重置为默认设置”可恢复初始外观；重启应用后自定义外观完整保留。
3. **设置搜索与关于页**：
   - 设置侧栏搜索框输入“字体”“毛玻璃”等关键词可精准过滤设置项，输入不存在的词显示中文空状态，按 `Esc` 恢复。
   - 关于页正确显示版本号、架构，点击“复制诊断信息”可写入剪贴板。
