# Melody Alpha — 架构与视觉设计规范

本文档定义 `melody-alpha` 的 Cargo Workspace 结构、对照参考截图的布局规格，以及跨 Wave 复用的核心数据结构与服务接口。

## 1. Cargo Workspace 目录规划

采用 **核心状态与平台服务（`melody-core`）** 和 **GPUI 表现层（`melody-app`）** 分离的两层结构，避免业务逻辑、配置持久化与 UI 视图深度耦合：

```text
melody-alpha/
├── Cargo.toml                         # Workspace root，统一管理依赖版本与 lints
├── docs/                              # Agent 开发指导文档与 Prompt
├── scripts/
│   └── bundle-macos.sh                # Wave 4：构建 .app Bundle + Info.plist + ad-hoc 签名
├── assets/
│   ├── icons/                         # 应用图标、托盘模板图标（macOS Template PNG）
│   └── themes/                        # 内置主题预设 JSON（默认、深邃蓝、暖纸等）
└── crates/
    ├── melody-core/                   # 纯 Rust 核心层（不依赖 GPUI 视图）
    │   ├── Cargo.toml
    │   └── src/
    │       ├── lib.rs
    │       ├── config.rs              # AppConfig 读写、原子保存、损坏回退
    │       ├── appearance.rs          # ThemeMode / AppearanceSettings / 预设主题
    │       ├── layout.rs              # SidebarState / Dock 布局快照抽象
    │       ├── notification.rs        # NotificationService trait + notify-rust 实现
    │       └── updater.rs             # UpdaterService trait + 状态机 + Sparkle/Velopack/Mock 适配
    └── melody-app/                    # GPUI + gpui-kit 桌面壳层
        ├── Cargo.toml
        └── src/
            ├── main.rs                # Application 启动、QuitMode、Window 创建、Root 包装
            ├── app_state.rs           # 全局 GPUI Global / Entity 状态桥接
            ├── theme_bridge.rs        # AppearanceSettings -> gpui_component::Theme 实时同步
            ├── shell/
            │   ├── mod.rs
            │   ├── titlebar.rs        # 融合红绿灯的自定义顶栏（折叠/前进/后退）
            │   ├── icon_rail.rs       # 最左侧固定窄图标栏（52px）
            │   ├── sidebar.rs         # 半透明可调宽侧边栏（工作区模式 / 设置模式）
            │   └── workspace_shell.rs # h_resizable 组合左栏 + 右侧圆角白底主卡片
            ├── workspace/
            │   ├── mod.rs
            │   ├── home_view.rs       # 图一主内容区（搜索、创建按钮、胶囊 Tabs、列表/网格切换）
            │   └── dock_workspace.rs  # Wave 2：DockArea 自定义分屏与多标签工作区
            ├── settings/
            │   ├── mod.rs
            │   ├── settings_view.rs   # Wave 3：SettingPage 总入口与搜索过滤
            │   ├── appearance_page.rs # 图二同款外观设置（颜色模式三连预览卡/主题/色值/字体）
            │   ├── notification_page.rs # 通知开关与测试推送
            │   ├── layout_page.rs     # 布局定制、毛玻璃开关、重置默认布局
            │   └── about_page.rs      # 关于页（版本、环境信息、检查更新、协议）
            └── tray.rs                # Wave 4：gpui-tray 菜单注册与窗口显隐联动
```

## 2. 视觉布局规格（对照参考截图）

整体采用 macOS 现代桌面应用常见的 **“半透明左铬 + 内嵌圆角不透明主面板”** 架构：

### 2.1 三段式主窗口结构

1. **窗口底层（Window Root）**：
   - 窗口启动时设置 `window_background: WindowBackgroundAppearance::Blurred`（参考 [GPUI Blurred 说明](https://github.com/yicheng47/runner/issues/557)）。
   - 顶层视图必须由 `gpui_component::Root` 包裹，以承载 `Dialog`、`Sheet`、`Notification`、`Popover` 等全局浮层（参考 [`gpui_component` 文档](https://docs.rs/gpui-component)）。
   - 窗口外框整体内边距极小（右侧主卡片距窗口上/右/下边缘保留 `6px–8px` 呼吸留白，使左侧毛玻璃区域自然延伸到顶栏）。

2. **区域 A：最左侧 Icon Rail（固定宽度 `52px`）**：
   - 背景完全透明或叠加极低不透明度底色（浅色约 `rgba(255, 255, 255, 0.25)`，深色约 `rgba(24, 24, 27, 0.35)`），透出底层桌面模糊。
   - **顶部安全区**：高度 `38px`，为 macOS 原生红绿灯（Traffic Lights）留出空间，禁止在该区域放置可点击图标。
   - **中部图标组**：垂直排列主要导航入口（首页/资料空间、工作台 Dock、扩展工具等），选中态使用圆角浅灰/强调色胶囊高亮，支持小红点/蓝点未读角标。
   - **底部固定区**：状态指示/关于入口图标 + 圆形用户头像（点击可快速跳转设置或弹出菜单）。

3. **区域 B：半透明可调宽 Sidebar（默认 `240px`，范围 `180px–380px`，支持折叠）**：
   - 与 Icon Rail 之间使用极淡的 1px 竖线或仅靠背景层级区分。
   - **顶栏区域（高度 `38px`，可拖拽移动窗口）**：左侧放置“侧边栏折叠/展开”图标按钮，右侧放置 `<` `>` 历史前进/后退图标按钮。
   - **工作区模式（图一）**：
     - 标题行：左侧大字标题（如“资料空间”），右侧快捷图标按钮（`+` 新建、铃铛通知、放大镜搜索）。
     - 主导航组：全部、你的条目、与你共享（选中项为圆角浅色高亮条）。
     - 分组列表：自定义空间列表 + “最近”文件列表（超长文件名尾部截断，支持“展开显示”）。
     - 底部固定区：回收站入口 + 圆角描边操作按钮（如“工作区管理”或“自定义布局”）。
   - **设置模式（图二）**：
     - 顶栏下方显示“设置”大标题 + 圆角搜索输入框（支持按设置项关键词实时过滤）。
     - 分组导航：个人资料、账户、应用（常规、外观、通知、布局与标签页、快捷键、关于）、数据与隐私。

4. **区域 C：右侧主内容卡片（`flex_1`，圆角 `12px–14px`）**：
   - **关键视觉要求**：背景必须为**完全不透明**（浅色默认 `#FFFFFF`，暗色跟随当前主题 `background`），带极细外描边（`1px` 低对比度边框）与轻微阴影，与左侧半透明毛玻璃形成清晰的“悬浮白纸卡片”层次。
   - **主工作区模式（图一）**：
     - 顶部工具条：左侧大标题（如“全部”），右侧圆角搜索框 + 深色主按钮（“创建 ⌄” 下拉菜单）。
     - 次级工具条：左侧水平胶囊筛选 [`Tabs`](https://gpui-kit.com/component/tabs)（推荐 / 页面 / 幻灯片 / 电子表格 / 图像 / 站点 / 自定义分屏），右侧视图模式切换（网格 / 列表图标按钮）。
     - 内容区：支持列表视图（悬停整行浅灰圆角高亮 + 左侧复选框 + 右侧 `...` 菜单）与网格视图；切换到“工作台 / 自定义分屏”时渲染 `DockArea`。
   - **设置模式（图二）**：
     - 顶部标题 + 副标题说明（如“外观 / 选择应用中显示的颜色和字体”）。
     - 内容区使用 [`SettingPage`](https://docs.rs/gpui-component/latest/gpui_component/setting/struct.SettingPage.html) 分组渲染，每项左文（标题 + 灰色说明）右控（预览卡片 / 下拉框 / 颜色胶囊 / 开关）。
     - 底部操作行：左侧“高级 >”折叠区，右侧“重置为默认设置”。

## 3. 核心数据结构与接口契约（`melody-core`）

所有配置项统一汇聚在 `AppConfig`，持久化路径遵循平台规范（macOS 为 `~/Library/Application Support/melody-alpha/config.json`，使用 `directories` crate 获取），写入必须采用 **临时文件 + `rename` 原子替换**，防止崩溃写坏配置。

```rust
// crates/melody-core/src/config.rs（契约参考，实现时可按需补充字段）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub version: u32,
    pub appearance: AppearanceSettings,
    pub layout: LayoutSettings,
    pub notifications: NotificationSettings,
    pub updater: UpdaterSettings,
    pub tray: TraySettings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceSettings {
    pub mode: ThemeMode,
    pub preset: String,              // 例如 "default" | "ocean" | "warm-paper"
    pub accent_hex: String,          // 强调色，例如 "#2563EB"
    pub background_hex: Option<String>, // 主卡片背景色的「自定义覆盖」；None = 跟随预设按明暗解析
    pub foreground_hex: Option<String>, // 主文字颜色的「自定义覆盖」；None = 跟随预设按明暗解析
    pub font_family: String,         // "system" 或具体字体名
    pub sidebar_vibrancy: bool,      // 是否开启左侧半透明毛玻璃（提供纯色降级开关）
    pub sidebar_opacity: f32,        // 0.55..=0.95，控制毛玻璃透底程度
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutSettings {
    pub sidebar_width: f32,          // 默认 240.0，约束 180.0..=380.0
    pub sidebar_collapsed: bool,
    pub view_mode: ContentViewMode,  // List | Grid
    pub dock_layout_json: Option<String>, // DockArea 序列化布局快照
    pub layout_locked: bool,
}
```

## 4. 服务抽象接口（Wave 4 接入）

在 `melody-core` 中先定义 trait，UI 层只依赖 trait，确保开发期与单元测试可以无副作用运行：

- `NotificationService`：`request_permission()`、`send(title, body, subtitle)`、`is_bundle_ready() -> bool`
- `UpdaterService`：`check_for_updates()`、`download_and_prepare()`、`restart_to_install()`、`state() -> UpdateState`
- `TrayBridge`：定义枚举 `TrayAction { ToggleMainWindow, OpenSettings, CheckUpdates, QuitApp }`，由 `melody-app` 在主线程中通过 GPUI Action 响应。
