# Melody Alpha 现有占位页清零设计规范（Placeholder Cleanup / P1）

> **部分过时**：文中「通知历史」与「主题预览画廊」两个主路由已在 PL-8 移除，对应的视图/数据模型一并删除；「配置导入导出」与「重置与清理」设置页仍然有效。

> **定位**：把当前壳层中剩余的 4 个占位页面全部做实（**通知历史**、**主题预览画廊**、**配置导入导出**、**重置与清理**），消除壳层中所有「将在后续 Wave 开放」的占位文案。
> **原则**：零新增外部依赖、零硬编码色值、所有反馈与空状态复用 `crate::motion`（尊重 `reduce_motion`）、遵守工作区 strict lints（`unsafe_code = "forbid"`、`unwrap_used = "deny"`、`expect_used = "deny"`）。

## 1. 接入位置说明

本卡在 N1 / N2 之后按顺序执行，主要涉及以下入口注册：

- `crates/melody-app/src/shell/mod.rs`：新增 `notifications_view` / `theme_preview_view` 字段初始化并在 `render_card` 中替换对应占位分支；
- `crates/melody-app/src/settings/mod.rs`：更新 `ConfigImportExport` 与 `ResetAndCleanup` 的 `is_implemented()` 返回值及模块声明；
- `crates/melody-app/src/settings/settings_view.rs`：挂载 `ConfigIoPage` 与 `ResetPage` 两个子页实体。

## 2. 四个占位页详细规格

### 2.1 通知历史主路由（`ShellRoute::Notifications`）

1. **历史记录状态（`crates/melody-app/src/services.rs`）**：
   - 在 `NotificationController` 中新增内存历史记录 `history: Vec<NotificationRecord>`（按最新在前存储，上限 `100` 条，超出裁剪最旧记录）：
     ```rust
     #[derive(Debug, Clone, PartialEq, Eq)]
     pub struct NotificationRecord {
         pub id: u64,
         pub title: String,
         pub body: String,
         pub timestamp_label: String,
         pub outcome: NotificationOutcome,
         pub read: bool,
     }
     ```
   - 每次 `NotificationController::finish` 完成投递时自动记录一条未读 `NotificationRecord`（记录原始请求的 `title` / `body`、`outcome` 以及本地时分秒标签）。
   - 暴露方法：`history(&self) -> &[NotificationRecord]`、`unread_count(&self) -> usize`、`mark_read(&mut self, id: u64, cx)`、`mark_all_read(&mut self, cx)`、`clear_history(&mut self, cx)`。
   - 提供纯函数筛选器 `filter_notification_records(records, filter)`（全部 / 未读 / 系统通知 / 应用内降级），便于单测。
2. **视图实现（`crates/melody-app/src/workspace/notifications_view.rs`）**：
   - 顶部标题栏：「通知历史」+ 副标题（总条数与未读数）+ 右侧操作按钮组（「发送测试通知」「全部标为已读」「清空记录」，空列表时后两者禁用）。
   - 胶囊筛选栏（`TabBar::pill`）：全部 / 未读 / 系统通知 / 应用内降级。
   - 列表项：展示未读圆点、标题、正文、投递渠道标签（系统通知 / 应用内降级）、时间与失败详情；点击单条即标为已读。
   - 动效：列表前 8 项用 `motion::staggered_enter`，空状态用 `motion::animated_fade`，切换筛选用 `generation` 防普通重绘重播。

### 2.2 主题预览画廊主路由（`ShellRoute::ThemePreview`）

- 新建 `crates/melody-app/src/workspace/theme_preview_view.rs`，作为当前主题系统的实时可视化验证台：
  1. **顶部快捷切换条**：颜色模式分段按钮（跟随系统 / 浅色 / 深色）、内置主题预设按钮（默认简约 / 深海蓝 / 暖纸米白）、毛玻璃开关——全部走 `settings::apply_appearance` 统一生效并落盘。
  2. **语义色板总览**：卡片网格展示当前主题的 6 个核心语义 Token（主背景 `background`、侧栏 `sidebar`、次级浮起 `muted`、边框 `border`、强调色 `primary`、主文字 `foreground`）及其实际 Hex 色值与对比度状态。
  3. **组件实时画廊**：在当前主题下同屏呈现 Primary / Outline / Ghost / 禁用按钮、胶囊标签、输入框、开关、进度条、选中态与 hover 列表行示例，方便调色后一眼核对视觉一致性。
  4. **严格约束**：视图层零字面色值，全部从 `cx.theme()` 与 `ShellPalette` 读取。

### 2.3 「设置 → 配置导入导出」页（`SettingsEntry::ConfigImportExport`）

- 在 `crates/melody-app/src/app_state.rs` 补充只读/整体替换能力：
  - `config_snapshot(&self) -> AppConfig`、`config_path(&self) -> PathBuf`、`config_root(&self) -> PathBuf`；
  - `replace_config(&mut self, mut config: AppConfig, cx: &mut Context<Self>)`（调用 `config.normalize()` 后覆盖内存配置并立即防抖落盘 + `cx.notify()`）。
- 新建 `crates/melody-app/src/settings/config_io_page.rs`：
  1. **配置文件信息组**：显示 `config.json` 完整路径、配置版本号，以及「复制路径」按钮（`Clipboard`）与「在访达中显示」按钮（macOS 用 `Command::new("open").arg("-R").arg(&path)` 在后台线程拉起，不阻塞 UI，失败给出提示）。
  2. **导出配置**：提供「复制完整配置 JSON」按钮（`Clipboard`，序列化当前 `AppConfig` 美化 JSON）。
  3. **导入配置**：提供文本框与「校验并导入」按钮；使用纯函数 `parse_and_normalize_config(json: &str) -> Result<AppConfig, String>` 先校验，非法 JSON 只显示中文错误提示（`motion::animated_fade`）绝不破坏现有配置；校验通过后覆盖配置、立刻同步主题与窗口毛玻璃并显示成功提示。

### 2.4 「设置 → 重置与清理」页（`SettingsEntry::ResetAndCleanup`）

- 新建 `crates/melody-app/src/settings/reset_page.rs`：
  1. **分级重置组**（每项操作前必须经 `window.open_alert_dialog` 二次确认）：
     - **仅重置外观**：恢复 `AppearanceSettings::default()`，同步刷新主题与窗口毛玻璃；
     - **仅重置布局与工作台**：恢复 `LayoutSettings::default()`，同步重置侧栏宽度与 Dock 布局；
     - **恢复全部出厂设置**：恢复 `AppConfig::default()`，同步刷新主题、毛玻璃、侧栏宽度与 Dock 布局并写盘。
  2. **备份与清理组**：
     - 检测配置目录下的损坏备份文件 `config.json.bak`（`melody_core::CONFIG_BACKUP_FILE_NAME`）；
     - 存在时展示文件体积并提供「清理损坏备份」按钮，不存在时显示「没有需要清理的残留备份」且按钮禁用；
     - 操作回执统一使用 `motion::animated_fade`。

## 3. 验收标准

- **零残留占位页**：`SettingsEntry::ConfigImportExport`、`SettingsEntry::ResetAndCleanup` 的 `is_implemented()` 返回 `true`；`ShellRoute::Notifications` 与 `ShellRoute::ThemePreview` 不再走 `card_placeholder`。
- **单元测试**：
  - `NotificationController` 历史记录上限裁剪（>100 条）、未读计数、单条/全部已读、清空、按渠道/未读过滤单测；
  - `parse_and_normalize_config` 合法导入、越界字段自动钳制、损坏 JSON 拒绝单测；
  - 备份文件检测与清理纯函数单测（基于 `tempfile::TempDir`，不碰真实用户目录）。
- **静态质量**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 全部零警告零失败。

## 4. 看板任务 Prompt（可直接复制使用）

```markdown
请严格按 `docs/10-PLACEHOLDER-CLEANUP-SPEC.md` 清零现有 4 个占位页，完成后独立 commit：

1. **通知历史（`ShellRoute::Notifications`）**：在 `services.rs` 的 `NotificationController` 增加上限 100 条的通知历史记录（含未读数、标为已读、清空与筛选）；新建 `workspace/notifications_view.rs` 落地通知历史页（支持发送测试通知、全部已读、清空、胶囊筛选，复用 `motion::staggered_enter` 与 `animated_fade`）。
2. **主题预览画廊（`ShellRoute::ThemePreview`）**：新建 `workspace/theme_preview_view.rs`，提供顶部快捷切换（明暗模式 / 预设 / 毛玻璃）、语义色板总览与常用组件实时画廊，零硬编码色值。
3. **配置导入导出（`SettingsEntry::ConfigImportExport`）**：在 `app_state.rs` 暴露配置路径/快照与 `replace_config`，新建 `settings/config_io_page.rs` 支持查看/复制路径、在访达中显示、复制完整配置 JSON、校验并导入完整配置 JSON（非法输入不破坏现有配置）。
4. **重置与清理（`SettingsEntry::ResetAndCleanup`）**：新建 `settings/reset_page.rs` 支持带确认弹窗的分级重置（仅外观 / 仅布局 / 恢复全部出厂设置）与 `config.json.bak` 残留备份检测清理。
5. 零新增外部依赖，补齐历史过滤、配置导入校验与备份清理单元测试，跑通 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。
```
