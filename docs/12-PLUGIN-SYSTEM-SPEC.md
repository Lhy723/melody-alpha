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
icon = "book-open"   # 映射到 gpui-kit 语义图标名；也可写包内相对路径（见 2.2）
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

#### 自定义图标（`navigation.icon`）

`navigation.icon` 有两种写法，保持向后兼容：

- **内置语义名**（默认）：如 `book-open`、`puzzle`，映射到 gpui-kit 图标集；只允许小写字母、数字与 `-`，最长 64 字符。
- **包内相对路径**：以 `.svg` / `.png` 结尾，如 `assets/icon.svg`、`icon.png`。路径必须通过 `is_safe_relative_path`（拒绝 `..`、绝对路径、反斜杠与空段），并满足：

| 约束 | 说明 |
| --- | --- |
| 位置 | 文件真实落在插件包目录内；拒绝符号链接，以及「包内目录是符号链接、指向包外」 |
| 体积 | ≤ 128 KiB（`MAX_PLUGIN_ICON_BYTES`） |
| 格式 | `.svg`（单色，按主题色着色）或 `.png`（保留原色，等比缩放到图标尺寸） |
| 回退 | 文件缺失 / 为空 / 超限 / 越界时只记录 warning，自动回退 `navigation.icon` 的原值对应的内置图标，**不阻断插件加载** |

清单层校验只拦截明显非法的路径写法（`../icon.svg`、`/etc/icon.svg`、`assets\icon.svg` 会让整个插件包被拒绝）；文件系统层的异常（缺失、符号链接、超限、越界）一律降级为内置图标。Icon Rail、插件中心「已安装」卡片与市场卡片统一走 `plugins/icon_asset.rs` 的同一个渲染入口。

### 2.2 统一设置 Schema（`SettingField`）

插件通过清单或初始化握手声明设置项，宿主自动渲染并持久化到 `<config_root>/plugins/<id>/settings.json`（沿用原子写盘 `.tmp + fsync + rename`）：

- 支持字段类型：`Bool`（开关）、`Text`（单行输入）、`Secret`（掩码输入，适合 API Key）、`Select { options }`（下拉）、`Path { directory: bool }`（本机文件/目录路径，同时作为 `fs` 授权根目录）、`Number { min, max, step }`（数值滑块）。
- 每次用户在「设置 → 插件 → \<插件名\>」修改字段，宿主原子写盘并立即向插件推送 `on_settings_changed(settings_json)`。
- `Path` 字段额外渲染系统原生选择器（`cx.prompt_for_paths`）：`directory = true` 时为「选择目录…」，否则为「选择文件…」；选中后回填输入框、原子落盘并同步刷新 `authorized_dirs`，同时保留手动粘贴/编辑与「清空」入口。
- 文本类控件（`Text` / `Secret` / `Path`）在设置行的 `flex_shrink_0` 右列里必须带显式宽度（`Text`/`Secret` 260px、路径输入框 240px），否则会被左侧 `flex_1` 标签列压扁成小方框；单元测试守住了这条约束。
- 设置卡片内各行之间用 `border_b_1` 分隔（最后一行不画），与其它设置页的 `settings_group` 视觉一致。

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
   - 页面级布局：`Page { sidebar: Option<Box<ViewNode>>, content: Box<ViewNode> }` —— 声明侧栏时壳层把 Icon Rail 右侧的中间侧栏整块交给插件渲染（保留原生毛玻璃容器 / 折叠 / 分割条），不声明时自动隐藏中间侧栏让 `content` 全宽铺满；`Page` 不允许嵌套 `Page`，侧栏与主内容区共享同一份交互 id 空间（见 `docs/13`）。
   - 展示：`Text`、`Badge`、`Icon`、`Progress`、`Empty`
   - 交互：`Button`、`Input`、`Textarea`、`Switch`、`Tabs`、`List`、`Tree`
     - `Tree` 带可选 `selected`（必须是树内已有节点 id）：目录节点点击回传 `TreeNodeToggled`，叶子节点点击回传 `TreeNodeSelected`（选中态用 `primary.alpha(0.12)` 高亮，零硬编码色值）。
2. **原生高阶组件槽（8% — `ViewNode::Widget`）**：
   - `ViewNode::Widget { kind: String, id: String, props: serde_json::Value }`
   - 宿主侧维护 `WidgetRegistry`，首批内置 `markdown-preview`（原生 Markdown 渲染）与 `code-block`（等宽代码块 + 复制按钮），后续可扩展 `markdown-editor` / `chat-stream`。
3. **矢量画布口子（2% — `ViewNode::Canvas`）**：
   - `ViewNode::Canvas { id: String, width: f32, height: f32, commands: Vec<DrawCmd> }`
   - `DrawCmd` 支持 `Line`、`Rect`、`Circle`、`Text`（颜色均为 `ColorToken`）及可选 `hit_id`，宿主用 GPUI `canvas()` 硬件加速绘制并把点击的 `hit_id` 回传为 `UiEvent::CanvasClick`。

## 3. 分阶段落地计划（4 张顺序看板卡）

> PL-5 ~ PL-7 的界面与架构演进分别见 `docs/13-PLUGIN-LAYOUT-AND-NOTES-SPEC.md`、`docs/14-PLUGIN-UI-POLISH-SPEC.md`、`docs/15-PLUGIN-HUB-AND-MARKETPLACE-SPEC.md`。其中 PL-7 把插件管理从「设置」解耦为独立的一级「插件中心」页面，并定义了插件市场静态索引协议。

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

> **PL-4 交付说明**：插件侧薄封装落在 `crates/melody-plugin-sdk`（见 §6），示范插件在独立的 `plugins/` 工作区（根 `Cargo.toml` 用 `exclude = ["plugins"]` 隔离，只编译到 `wasm32-unknown-unknown`），一键构建/安装脚本为 `scripts/build-example-plugins.sh`，端到端测试为 `crates/melody-plugin-host/tests/example_plugins.rs`（在测试里真实构建两份 `.wasm` 再走完整生命周期）。

## 4. 验收红线

- 每张卡完成后独立 commit，零 `unsafe`、零 `unwrap`/`expect`；
  - 唯一例外（PL-4）：`crates/melody-plugin-sdk` 的 `src/ffi.rs` —— Rust 没有任何安全的 `extern "C"` 调用方式，WASM 插件要调宿主能力就绕不开它。该 crate 因此不继承 workspace 的 `forbid(unsafe_code)`，改为 crate 级 `deny` + 仅 `ffi` 模块内 `allow`，并把全部导入调用收敛在单个 `call_raw` 里；其余所有 crate 仍是 workspace 级 `forbid`。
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

## 6. 插件 SDK（`crates/melody-plugin-sdk`）与示范插件落位

### 6.1 为什么需要 SDK

`melody-plugin-api` 是协议，`melody-plugin-host` 是宿主运行时；插件作者还差一层「把 trait 实现粘成 8 个 WASM 导出」的胶水。SDK 就是这层胶水，且只依赖 `melody-plugin-api` + `serde` / `serde_json`：

```rust
use melody_plugin_sdk::{export_plugin, ui, Context, Plugin, ViewNode};

#[derive(Default)]
struct Hello;

impl Plugin for Hello {
    fn render(&mut self, context: &Context) -> ViewNode {
        ui::vstack(vec![ui::heading("你好"), ui::muted(context.setting_text("name"))])
    }
}

export_plugin!(Hello);
```

| 模块 | 职责 |
| --- | --- |
| `plugin` | `Plugin` trait（`on_start` / `render` / `dispatch` / `on_settings_changed` / `invoke` / `on_stop`）与 `CapabilityError` |
| `context` | 解析宿主调用信封（`settings` / `payload.event` / `method` / `params` / `caller`） |
| `host` | `host:kv` / `host:fs` / `host:bus` / `host:settings` / `host:notifications` 的安全封装（信封拆包 + 缓冲区扩容重试 + `code` 透传） |
| `entry` | 线性内存缓冲（in/out 各一块，原地复用、零泄漏）、插件状态槽、8 个导出的实现 |
| `ui` | `ViewNode` 语法糖（`vstack` / `card` / `input` / `list` / `tree` / `page` / `markdown_preview` / `canvas` …），颜色一律 `ColorToken` |
| `ffi` | 唯一的 `unsafe` 世界边界：`host:*` 导入声明 |

**内存约定**：宿主每次调用的顺序是 `plugin_alloc(len)` → 写上下文 → `plugin_*` → 读返回值 → `plugin_dealloc`。SDK 用两块 `Vec<u8>` 承接，`plugin_alloc` 按需扩容并返回裸指针，`plugin_dealloc` 是 no-op（下次原地复用），因此长时间运行的界面不会泄漏线性内存。

**节点 id 约束**：`ViewNode` 的交互 id / 列表项 id / 画布 `hit_id` / 树节点 id 只能是 ASCII（`[A-Za-z0-9-_.:]`），而文件名可以含中文与空格 —— 插件必须在渲染时建立「节点 id → 业务 id」映射，事件回来时再翻译。两个示范插件都按这个模式实现（`graph-{index}` / `hit-{index}`；文档库的树节点用「路径的稳定 FNV-1a 哈希」作 id，增删文件后展开态与选中态不会串位）。

### 6.2 示范插件

| 目录 | 插件 id | 权限 | 导出能力 |
| --- | --- | --- | --- |
| `plugins/example-notes` | `melody.notes` | `fs_read` / `fs_write` / `kv` | `notes.list` / `notes.search` / `notes.create` / `notes.read` |
| `plugins/example-assistant` | `melody.assistant` | `bus_invoke = ["melody.notes"]` | `assistant.tools` / `assistant.compose` |

- `melody.notes`：`Path` 设置项（同时是 `fs` 授权根）+ 模板 + 关联图开关；UI 用 `ui::page(Some(sidebar), content)` 独占 Icon Rail 右侧：左侧插件侧栏是「搜索框 + 新建表单 + 递归文件夹树（最多 8 层、跳过隐藏目录、最多 200 篇 `.md`）」，右侧主内容是「相对路径 + 原生 `markdown-preview` 预览 / `Textarea` 编辑保存 + `ViewNode::Canvas` 关联图（`[[wiki-link]]`）」。所有 I/O 走 `host:fs`，`fs` 的 `root` 下标通过 `host::fs::root_index(配置目录)` 解析，避免用户换目录后读写到旧的授权根；`read` / `write` 允许安全的相对子路径，继续拒绝 `..`、前导 `/`、`\` 与隐藏段。
- `melody.assistant`：独立 Icon Rail 入口（`sparkles`）、模型名 / `Secret` API Key / 保存前缀三个设置项；每次渲染都调 `host:bus` 的 `list_capabilities()` 展示工具清单，「搜索文档」「保存为文档」按 `method` 动态挑出目标插件 id 再 `invoke`，用返回的 `score` 画命中强度柱状图。`assistant.compose` 还能被宿主或第三方插件调用，形成 `宿主 → assistant → notes` 三段链路。

### 6.3 构建与验收

```bash
# 一键构建并安装到 <config_root>/plugins/（macOS 默认 ~/Library/Application Support/melody-alpha）
./scripts/build-example-plugins.sh
./scripts/build-example-plugins.sh --config-dir /tmp/melody-dev --build-only

# 构件级别的检查（plugins/ 是独立工作区）
cargo fmt --all --manifest-path plugins/Cargo.toml --check
cargo clippy --all --manifest-path plugins/Cargo.toml --target wasm32-unknown-unknown -- -D warnings
cargo test --manifest-path plugins/Cargo.toml            # 插件内部逻辑单测（宿主目标）
cargo test -p melody-plugin-host --test example_plugins  # 真实 .wasm 端到端
```

`example_plugins` 的三条测试分别覆盖：

1. `notes_plugin_renders_events_and_capabilities_from_real_wasm`：列表 / 搜索 / 新建表单 / `markdown-preview`（内容来自磁盘）/ 关联画布（`[[wiki-link]]` 连线、`hit_id` 回传后打开对应文档）/ 四个能力在总线上真实可调用；
2. `settings_change_and_hot_reload_keep_the_plugin_alive`：设置变更（换授权目录）立即反映到视图、`stop → load → start` 热重载后能力重新注册、`kv` 里的「上次打开文档」在重启后恢复；
3. `assistant_discovers_and_calls_notes_through_the_capability_bus`：动态工具发现 → `notes.search` → `notes.create`（断言磁盘上真实出现文件）→ `宿主 → assistant.compose → notes.create` 三段链路。
