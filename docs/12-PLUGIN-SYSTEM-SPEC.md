# Melody Alpha 插件系统架构规范（WASM 微内核 + 能力总线 + 分层声明式 UI）

> **定位**：将 Melody Alpha 升级为「极简原生壳层 + 高能力可热插拔插件平台」。插件使用 Rust 编写并编译为 `.wasm`（一份产物跨 macOS / Windows 通用），支持独立挂载到左侧 Icon Rail 成为完整应用、统一接入宿主设置中心、通过能力总线互相调用联动（如文档库插件 ↔ AI Agent 插件），并由宿主按分层声明式 UI 协议统一用 `gpui-kit` 渲染，保持 100% 视觉一致性。
> **核心原则**：
> 1. **微内核安全边界**：插件运行在 Wasmtime 沙箱内，任何高权限能力（本地目录读写、文件监听、流式 HTTP、KV 存储、受控命令执行、跨插件调用）均由宿主按 `plugin.toml` 授权并桥接，插件崩溃或超时绝不拖垮宿主。
> 2. **热插拔零重启**：支持运行期扫描 `plugins/` 目录、安装、启用、停用、热重载，Icon Rail 图标、设置子页与 `⌘K` 命令入口实时同步。
> 3. **视觉 100% 同源**：插件不直接碰 GPUI 内部类型，所有颜色只引用语义 Token；同时开放 `WidgetRegistry`（原生高阶组件槽）与 `ViewNode::Canvas`（矢量绘图画布）两个逃生口，兼顾统一画风与高阶自由度。
> 4. **遵守工作区严苛规范**：`unsafe_code = "forbid"`、`unwrap_used = "deny"`、`expect_used = "deny"`，空闲态绝无后台常驻 `.repeat()` 动画，空闲 CPU 维持 `0.0%`。

## 1. 总体分层架构

```text
┌─────────────────────────────────────────────────────────────────────────┐
│                         melody-app（原生 GPUI 宿主）                       │
│  Icon Rail 动态挂载 │ 统一设置中心 │ ⌘K 命令面板 │ 分层声明式 UI 渲染器      │
│  (含 WidgetRegistry 原生高阶组件槽 + ViewNode::Canvas GPU 矢量画布)        │
├─────────────────────────────────────────────────────────────────────────┤
│                       melody-plugin-host（微内核运行时）                   │
│  PluginManager（扫描/热插拔/崩溃隔离） │ CapabilityBus（跨插件能力总线）     │
│  Wasmtime Runtime + Host API 桥接（fs / http / kv / notify / process）    │
├─────────────────────────────────────────────────────────────────────────┤
│                  melody-plugin-api（纯协议 crate，零重依赖）                │
│  PluginManifest │ Permission │ SettingSchema │ CapabilitySpec │ ViewNode │
└─────────────────────────────────────────────────────────────────────────┘
           ▲                                           ▲
           │ 编译为 wasm32-wasip2 / wasm32-unknown      │
┌──────────┴───────────────┐               ┌───────────┴──────────────┐
│  example-notes (.wasm)   │◀── 能力总线 ──▶│ example-assistant (.wasm)│
│  导出 notes.create/search │               │ 发现并调用 notes.* 工具    │
└──────────────────────────┘               └──────────────────────────┘
```

## 2. 核心契约设计（`crates/melody-plugin-api`）

新建独立纯数据 crate `crates/melody-plugin-api`（不依赖 GPUI、不依赖 Wasmtime，同时支持原生宿主和 WASM 插件目标编译）。

### 2.1 插件清单（`plugin.toml` / `PluginManifest`）

每个插件存放在 `<config_root>/plugins/<plugin-id>/` 下，包含 `plugin.toml` 与 `plugin.wasm`：

```toml
id = "melody.notes"
name = "本地文档库"
version = "0.1.0"
description = "类 Obsidian 的本地 Markdown 知识库"
entry = "plugin.wasm"

[navigation]
icon = "book-open"   # 映射到 gpui-kit 语义图标名
label = "文档库"
order = 100

[permissions]
fs_read = true
fs_write = true
http_domains = []
kv = true
notifications = true
process_exec = false
bus_invoke = ["*"]

[[exports]]
method = "notes.search"
title = "搜索文档"
description = "按关键词搜索本地文档库"

[[exports]]
method = "notes.create"
title = "创建文档"
description = "在指定目录创建一篇新 Markdown 文档"
```

### 2.2 统一设置 Schema（`SettingField`）

插件通过清单或初始化握手声明设置项，宿主自动渲染并持久化到 `<config_root>/plugins/<id>/settings.json`（沿用原子写盘 `.tmp + fsync + rename`）：

- 支持字段类型：`Bool`（开关）、`Text`（单行输入）、`Secret`（掩码输入，适合 API Key）、`Select { options }`（下拉）、`Path { directory: bool }`（本机文件/目录路径，同时作为 `fs` 授权根目录）、`Number { min, max, step }`（数值滑块）。
- 每次用户在「设置 → 插件 → \<插件名\>」修改字段，宿主原子写盘并立即向插件推送 `on_settings_changed(settings_json)`。

### 2.3 跨插件能力总线（`CapabilityBus`）

- **注册**：插件启停时自动向总线注册/注销其 `exports` 声明的全部方法（格式 `<plugin_id>::<method>`，同时支持短名按唯一性解析）。
- **调用**：`invoke(caller_id, target_plugin, method, params_json) -> Result<String, BusError>`：
  1. 校验调用方 `permissions.bus_invoke` 白名单；
  2. 校验目标插件处于 `Running` 状态；
  3. 强制调用深度上限（`MAX_CALL_DEPTH = 8`）防止 `A → B → A` 无限递归；
  4. 记录结构化 `tracing` 审计日志（调用方、目标、方法、耗时、结果）。
- **工具发现**：提供 `list_capabilities() -> Vec<ExportedCapability>`，AI Agent 类插件可直接拉取全部已启用插件的能力清单，自动转化为大模型可调用工具集。

### 2.4 分层声明式 UI 协议（`ViewNode`）

所有颜色强制使用 `ColorToken`（`Foreground` / `Muted` / `Primary` / `Accent` / `Border` / `Success` / `Warning` / `Danger` / `Surface`），严禁插件传硬编码 Hex 破坏宿主主题一致性：

1. **常规组件（90%）**：
   - 布局：`VStack`、`HStack`、`Split`、`Scroll`、`Card`、`Divider`
   - 展示：`Text`、`Badge`、`Icon`、`Progress`、`Empty`
   - 交互：`Button`、`Input`、`Textarea`、`Switch`、`Tabs`、`List`、`Tree`
2. **原生高阶组件槽（8% — `ViewNode::Widget`）**：
   - `ViewNode::Widget { kind: String, id: String, props: serde_json::Value }`
   - 宿主侧维护 `WidgetRegistry`，首批内置 `markdown-preview`（原生 Markdown 渲染）与 `code-block`（等宽代码块 + 复制按钮），后续可扩展 `markdown-editor` / `chat-stream`。
3. **矢量画布口子（2% — `ViewNode::Canvas`）**：
   - `ViewNode::Canvas { id: String, width: f32, height: f32, commands: Vec<DrawCmd> }`
   - `DrawCmd` 支持 `Line`、`Rect`、`Circle`、`Text`（颜色均为 `ColorToken`）及可选 `hit_id`，宿主用 GPUI `canvas()` 硬件加速绘制并把点击的 `hit_id` 回传为 `UiEvent::CanvasClick`。

## 3. 分阶段落地计划（4 张顺序看板卡）

### Card PL-1：协议底座 `melody-plugin-api`、插件发现与持久化、能力总线
- 新建 `crates/melody-plugin-api`（纯数据协议、TOML 清单解析校验、设置 Schema、能力定义、分层 `ViewNode` / `DrawCmd` / `UiEvent`）。
- 在 `crates/melody-core` 新增 `plugin.rs`：插件目录扫描（`<config_root>/plugins/`）、启用/禁用状态持久化（`AppConfig::plugins` 向后兼容旧配置）、每插件独立 `settings.json` 原子读写、以及纯 Rust 线程安全 `CapabilityBus`（注册/注销/权限校验/防环深度检查/工具发现）。
- 零 WASM 依赖，先用高覆盖率单元测试把全部协议与总线契约钉死。

### Card PL-2：宿主集成——动态 Icon Rail、统一插件设置中心与分层声明式 UI 渲染器
- 在 `crates/melody-app` 新建 `plugins/` 模块：
  - `renderer.rs`：将 `ViewNode` 树渲染为原生 `gpui-kit` 组件（100% 走 `cx.theme()` 与 `motion.rs`），实现 `WidgetRegistry`（内置 `markdown-preview` 与 `code-block`）与 `ViewNode::Canvas`；
  - `manager.rs`：宿主侧插件注册表（定义 `PluginBackend` trait，PL-2 先用内置进程内示范后端验证完整 UI / 设置 / 能力总线闭环，PL-3 无缝挂载 Wasmtime 后端）。
- 改造 `ShellRoute` 支持 `ShellRoute::Plugin(String)`：Icon Rail 动态渲染已启用插件图标，`⌘K` 命令面板自动同步插件入口。
- 在「设置」侧栏新增「插件」分组：落地「插件管理」页（展示列表、权限徽章、启用/停用/重载、打开插件目录）+ 动态生成各插件的设置子页（按 `SettingField` 自动渲染并实时落盘）。

### Card PL-3：WASM 微内核运行时（`wasmtime` 热插拔 + Host API 桥接）
- 新建 `crates/melody-plugin-host`（仅宿主依赖 `wasmtime` 稳定版 safe API，严格遵守 `unsafe_code = "forbid"`）：
  - 实现 `WasmPluginBackend`：支持运行期热加载、卸载、重载 `plugin.wasm`；单插件 trap/panic/超时自动转为 `PluginStatus::Faulted` 并在 UI 显示错误与「重新加载」按钮，绝不崩溃宿主。
  - 桥接核心 Host API：`host:kv`、`host:fs`（限定在用户授权目录内，防路径穿越 `..`）、`host:http`（域名白名单校验）、`host:notifications`（复接 `NotificationController`）、`host:bus`（跨插件能力调用）、`host:settings`。
- 更新 `.github/workflows/ci.yml` 的 macOS 体积闸门（实测 `.app` 15,296 KB / 14.9 MB，闸门调整到 **55 MB / 56320 KB**，留足 JIT 代码段与后续插件 SDK 的余量）并复测空闲 CPU 维持 `0.0%`（实测 0.0%，见 `docs/07-RELEASE-PROFILE-ACCEPTANCE.md` §10）。

> **PL-3 交付说明**：`melody-plugin-host` 由 `abi` / `host_api` / `kv` / `http` / `notifications` / `wasm_runtime` / `wasm_backend` 七块组成；`PluginBackend` trait 与 `PluginHostError` / `PluginStatus` 随之下沉到该 crate（`melody-app` 重新导出，调用方路径不变），避免 `melody-app ↔ melody-plugin-host` 的双向依赖。插件 ABI 见 `crates/melody-plugin-host/src/abi.rs` 的模块文档。

### Card PL-4：双示范 Rust `.wasm` 插件端到端联动验证
- 新建 `plugins/example-notes`（Rust → `.wasm`）：管理授权目录下的 Markdown 文档，提供文件列表 + `markdown-preview` 预览 + 新建/搜索界面，向能力总线导出 `notes.list`、`notes.search`、`notes.create`、`notes.read`。
- 新建 `plugins/example-assistant`（Rust → `.wasm`）：带独立 Icon Rail 页面与设置项，通过 `host:bus` 动态拉取工具清单并真实调用 `example-notes` 的 `notes.search` 与 `notes.create`，验证**热插拔 + 统一设置 + 跨插件联动 + 声明式 UI + 矢量画布**完整闭环。

## 4. 验收红线

- 每张卡完成后独立 commit，零 `unsafe`、零 `unwrap`/`expect`；
- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 全绿；
- `CapabilityBus`、权限路径防穿越、`SettingField` 校验、`ViewNode` 序列化、WASM 崩溃隔离均有自动化单测；
- 空闲态 CPU 保持 `0.0%`，macOS / Windows 双平台 CI 持续通过。

## 5. 首批看板任务 Prompt（PL-1 & PL-2，可先排队自动运行）

### 看板卡 PL-1（先执行）

```markdown
插件系统（PL-1）：建立 melody-plugin-api 协议底座、插件发现持久化与跨插件能力总线

请严格按 `docs/12-PLUGIN-SYSTEM-SPEC.md` 的 Card PL-1 规范执行，完成后独立 commit：

1. 新建工作区 crate `crates/melody-plugin-api`（纯数据协议，不依赖 gpui / wasmtime），定义并导出：`PluginManifest`（含 `plugin.toml` 解析与合法性校验）、`NavigationSpec`、`PermissionSpec`、`SettingField` / `SettingValue`、`CapabilitySpec`、`ColorToken`、`ViewNode`（含常规组件、`Widget` 高阶槽与 `Canvas` 矢量指令 `DrawCmd`）与 `UiEvent`。
2. 在 `crates/melody-core` 新增 `plugin.rs`：
   - 扫描 `<config_root>/plugins/` 发现合法插件包（`plugin.toml` + 入口文件校验）；
   - 在 `AppConfig` 新增 `plugins: PluginsSettings`（记录启用/禁用列表与用户授权目录，`#[serde(default)]` 向后兼容旧配置）；
   - 提供每插件独立的 `<config_root>/plugins/<id>/settings.json` 原子读写与默认值合并；
   - 实现线程安全 `CapabilityBus`：支持注册/注销能力、权限白名单校验、调用深度上限（防递归死循环 `MAX_CALL_DEPTH = 8`）与 `list_capabilities()` 工具发现。
3. 遵守工作区 strict lints（零 `unsafe` / `unwrap` / `expect`），补齐协议序列化、权限与路径防穿越、总线防环与设置持久化单元测试，跑通 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。
```

### 看板卡 PL-2（紧跟 PL-1 执行）

```markdown
插件系统（PL-2）：宿主集成动态 Icon Rail、统一插件设置中心与分层声明式 UI 渲染引擎

请在 PL-1 基础上严格按 `docs/12-PLUGIN-SYSTEM-SPEC.md` 的 Card PL-2 规范执行，完成后独立 commit：

1. 在 `crates/melody-app/src/plugins/` 下实现：
   - `renderer.rs`：将 `melody_plugin_api::ViewNode` 树渲染为原生 `gpui-kit` 组件（全部颜色从 `ColorToken` 映射到 `cx.theme()`，零硬编码色值，复用 `motion.rs`），实现 `WidgetRegistry`（首批内置 `markdown-preview` 与 `code-block` 两个高阶原生槽）以及 `ViewNode::Canvas` GPU 矢量指令渲染与点击命中回传；
   - `manager.rs`：定义 `PluginBackend` trait 与宿主插件管理器（管理加载/启用/停用/重载、设置变更推送、事件分发与 `CapabilityBus` 联动），内置一个轻量示范后端用于验证全链路（PL-3 再接入 Wasmtime 后端）。
2. 改造 `ShellRoute` 支持 `ShellRoute::Plugin(String)`：左侧 Icon Rail 动态挂载已启用插件入口，`⌘K` 命令面板自动同步插件页面与命令。
3. 在「设置」侧栏新增「插件」分组：落地「插件管理」页（展示已发现插件、权限声明徽章、启用/停用/重载开关、打开插件目录）以及按各插件 `SettingField` 自动生成的专属设置子页（修改即时原子落盘并推送插件）。
4. 补齐 `ColorToken` 映射、设置 Schema 渲染校验与路由集成单元测试，跑通 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。
```

### 看板卡 PL-3（紧跟 PL-2 执行）

```markdown
插件系统（PL-3）：实现 Wasmtime 微内核热插拔运行时与 Host 能力桥接

请在 PL-2 基础上严格按 `docs/12-PLUGIN-SYSTEM-SPEC.md` 的 Card PL-3 规范执行，完成后独立 commit：

1. 新建工作区 crate `crates/melody-plugin-host`（仅宿主依赖 `wasmtime` 稳定版 safe API，严格遵守 `unsafe_code = "forbid"`、`unwrap_used = "deny"`、`expect_used = "deny"`）。
2. 实现 `WasmPluginBackend`（对接 PL-2 定义的 `PluginBackend` trait）：
   - 支持运行期从磁盘热加载、卸载、热重载 `plugin.wasm`；
   - 启用指令配额 / 超时控制（fuel 或 epoch interruption），单个插件 trap、panic 或超时自动转为 `PluginStatus::Faulted` 并在 UI 显示错误原因与「重新加载」按钮，绝不拖垮宿主。
3. 桥接核心 Host API（全部走 `PermissionSpec` 权限校验）：
   - `host:kv`（按插件 id 隔离的键值持久化存储）；
   - `host:fs`（限定在 `PluginsSettings::authorized_dirs` 内，强制走 `melody_core::plugin::resolve_authorized_path` 防路径穿越与 symlink 逃逸）；
   - `host:http`（校验 `permissions.http_domains` 域名白名单，后台异步执行不阻塞渲染线程）；
   - `host:notifications`（复接宿主通知链路）；
   - `host:bus`（接通 `CapabilityBus::invoke` 与 `list_capabilities`）；
   - `host:settings`（读取当前插件设置快照）。
4. 在 `melody-app` 插件管理器中挂载 `WasmPluginBackend`，并同步更新 `.github/workflows/ci.yml` 的 macOS 体积闸门（引入 `wasmtime` 后允许 `.app` 体积上限调整至 `55 MB` / `56320 KB`）。
5. 补齐 WASM 沙箱加载、trap/超时隔离、Host 权限拦截与热重载单元测试（可用最小 WAT/WASM 测试模块），跑通 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`，并用 `./scripts/bundle-macos.sh` 与 `./scripts/measure-macos-app.sh` 复测确认空闲 CPU 维持 0.0%。
```

### 看板卡 PL-4（紧跟 PL-3 执行）

```markdown
插件系统（PL-4）：实现双示范 Rust WASM 插件（本地文档库 + 联动助手）端到端闭环

请在 PL-3 基础上严格按 `docs/12-PLUGIN-SYSTEM-SPEC.md` 的 Card PL-4 规范执行，完成后独立 commit：

1. 新建轻量插件 SDK 或公共辅助模块（复用 `melody-plugin-api`），便于 Rust 插件编译到 `wasm32` 目标并清晰导出渲染、事件、设置变更与能力调用入口。
2. 新建示范插件 1：`plugins/example-notes`（纯 Rust 编译为 `.wasm` + `plugin.toml`）：
   - 声明 `Path` 目录设置项与 `fs_read` / `fs_write` / `kv` 权限；
   - 通过声明式 UI 展示授权目录下的 Markdown 文件列表、搜索框、新建文档表单与原生 `markdown-preview` 高阶槽预览，并提供文档关联关系的小型 `ViewNode::Canvas` 预览；
   - 向能力总线导出 `notes.list`、`notes.search`、`notes.create`、`notes.read`。
3. 新建示范插件 2：`plugins/example-assistant`（纯 Rust 编译为 `.wasm` + `plugin.toml`）：
   - 拥有独立 Icon Rail 入口与设置项（如模型名称、`Secret` API Key、默认保存前缀）；
   - 通过 `host:bus` 动态发现 `list_capabilities()` 并真实调用 `example-notes` 的 `notes.search` 与 `notes.create`，验证跨插件联动。
4. 提供一键构建并安装示范插件到 `<config_root>/plugins/` 的脚本（如 `scripts/build-example-plugins.sh`）及端到端集成测试（在临时目录编译/加载两份真实 `.wasm`，验证设置变更、UI 渲染、热重载与 `example-assistant -> example-notes` 跨插件调用全绿）。
5. 跑通 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`，确保 macOS / Windows CI 全绿。
```
