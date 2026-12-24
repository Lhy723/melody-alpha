# Melody Alpha

[![CI](https://github.com/Lhy723/melody-alpha/actions/workflows/ci.yml/badge.svg)](https://github.com/Lhy723/melody-alpha/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](./LICENSE)
[![Platform](https://img.shields.io/badge/platform-macOS%20%7C%20Windows-lightgrey.svg)](#快速开始)

基于 **Rust + GPUI Kit (`0.11`)** 构建的本地优先跨平台桌面应用壳层（macOS / Windows），内置 **WASM 沙箱微内核 + Sidecar 原生可信伴生进程** 双运行形态插件平台。

> 仓库：<https://github.com/Lhy723/melody-alpha>　·　CI：[日常双平台工作流](https://github.com/Lhy723/melody-alpha/actions/workflows/ci.yml)（`macos-latest` + `windows-latest`：fmt / clippy / test + 脚本语法守卫）　·　发版：[Release 工作流](https://github.com/Lhy723/melody-alpha/actions/workflows/release.yml)（推 `v*` tag 自动双端打包并发布 GitHub Release）

## 核心特性

- **原生毛玻璃三段式壳层**：固定 `52px` Icon Rail + 可拖拽调宽/折叠的半透明毛玻璃侧边栏 + 不透明圆角主卡片；全窗统一单层蒙层合成，杜绝左右色差断层。
- **Kettu 风格工作台（主页 · 侧栏 · 原生页面）**：草稿会话显示居中起始页（问候语「你好，我是 Melody」、Agent 胶囊行、输入卡、本机 / 工作区 / 分支底栏、「对话 / 工作流」段控）；工作台侧栏改为 Kettu 式主导航（新建会话 / 总览 / 产物 / 定时任务 / 市场 / 用量 / Bot）+ 顶栏工具 + `Bot` / `项目` 可折叠分组 + 真实更新卡与账户行；总览 / 产物 / 定时任务 / 用量 / Bot 为独立原生路由页，市场复用插件中心；首页输入卡与对话页底部输入框都支持文件拖放附件。详见下文「Kettu 风格工作台」与 [`docs/20-KETTU-HOME-PARITY-AUDIT.md`](./docs/20-KETTU-HOME-PARITY-AUDIT.md)。
- **纯微内核插件宿主壳层**：Icon Rail 顶部只展示已启用插件（按 `navigation.order` 排序），底部固定保留「插件中心」与「设置」；启动时优先进入排序第一的已启用插件，没有插件（或当前插件被停用）时自动落到「插件中心」。
- **全套中文设置中心（零占位）**：
  - 10 个设置子页：常规、外观（跟随系统 / 浅色 / 深色 / 3 套预设 / 自定义 Hex / 字体 / 毛玻璃透明度 / 减弱动态效果）、对话、Agent、通知、布局与标签页（侧栏宽度）、快捷键、关于、配置导入导出、重置与清理。
- **原生桌面体验**：
  - `⌘K` / `Ctrl+K` 全局命令面板（24 条内置高频命令，评分模糊搜索，覆盖全部 10 个设置页、插件中心与已启用插件的动态命令）；
  - 15 条单一真源快捷键（13 条带全局键位 + 2 条仅菜单栏），同步驱动按键绑定、macOS 原生顶部菜单栏与快捷键设置页；
  - 多屏安全窗口几何记忆（拔掉外接屏自动拉回主屏可见工作区）；
  - Windows 自绘右上角窗口控制栏（最小化 / 最大化·还原 / 关闭）与 Release 控制台隐藏。
- **统一动效底座（`motion.rs`）**：Kettu 对齐的时长 token（`100 / 120 / 150 / 160 / 180 / 200 / 210 / 220 / 260 / 280 / 300 / 320 ms` 等，另含 `650 / 950 ms` 有限脉冲）与缓动曲线（`ease_standard` / `ease_out_quart` / `ease_out_quint` / `ease_out_expo` / `ease_fold` / `ease_segment` / `ease_picker_glide`）、可打断插值状态机（连按 `⌘B` 无缝反向折返）与 `PresenceTransition` / `GlideTransition` / `FoldTransition` / `ScaleTransition` / 弹层 / 有限脉冲等原语（全部 oneshot 有限时长，播完不再调度），支持一键「减弱动态效果」瞬切。
- **系统集成与极致轻量化**：
  - 系统托盘常驻（`gpui-tray`）、原生系统通知（macOS `UNUserNotificationCenter` / Windows WinRT Toast，未打包时优雅降级为应用内 Toast）、自动更新（`mock-updater` 离线演示 + 可选 `updater-velopack` 生产后端）；
  - Release Profile 深度瘦身（`opt-level = "z"` + `lto = "fat"` + `codegen-units = 1` + `strip = "symbols"`）：macOS `.app` 实测约 **14.9 MB**（含 Wasmtime 微内核），空闲 CPU **0.0%**，冷启动约 **313 ms**。
- **双运行形态插件平台（PL-1 ~ PL-20，已闭环）**：`plugin.toml` 清单 + 分层声明式 UI（`ViewNode`）+ 跨插件能力总线，支持 **WASM 沙箱微内核** 与 **Sidecar 原生可信伴生进程** 两种运行档位（`RuntimeTier::{Wasm, Sidecar}`）：
  - **WASM 沙箱微内核**：插件运行在 `melody-plugin-host` 的 Wasmtime 沙箱内，支持运行期热加载 / 热重载 / 卸载，单插件 trap、panic 或死循环（fuel 耗尽）只让它自己进入 `Faulted`，宿主照常运行；`host:kv` / `host:fs` / `host:http` / `host:notifications` / `host:bus` / `host:settings` 按 11 项 `PermissionSpec` 声明逐项拦截；
  - **Sidecar 原生可信伴生进程**：托管包内原生二进制，经 stdin/stdout NDJSON v2（兼容 v1）通信，每插件独立 worker + 异步非阻塞 IPC（UI 渲染线程永不阻塞），支持 `[[exports]]` 能力总线桥接（`invoke`）、动态授权目录实时推送（`authorized_dirs_changed`）、原生路径选择器 / 剪贴板 / 通知点击动作（`NotificationClicked`）、进程组整组回收与连续 3 次故障自动停用；
  - **UI V2 / V3 与多窗口拖放**：增量补丁（`ViewPatchOp`）、可编辑代码视图（`CodeEditor`，256 KiB 上限、行号）、本地图片（`Image`，`plugin:` / `file:`）、可拖拽分栏（`Split`）、可关闭标签页（`Tabs`）、虚拟列表（`VirtualList`）、提及输入框（`MentionInput`）、页面快捷键（`Page.shortcuts`）、右键菜单（`Box.context_menu`）、本地文件拖放（`accept_drops` / `drop_target`）、子窗口与独立浮窗（`open_window` / `update_window` / `close_window`），以及 `markdown-preview` / `code-block` / `code-view` / `diff-view` / `terminal` 原生高阶槽；
  - **插件中心**（Icon Rail 底部一级页面）：已安装插件的运行档位胶囊与信任提示（`WASM 沙箱` vs `原生可信进程`）、运行态、权限徽章、导出能力与启停 / 重新加载 / 卸载，加「插件市场」分页浏览与插件详情页（README 懒加载）；
  - **官方插件市场**：静态索引 `Lhy723/melody-alpha-plugins`（含 `runtime_tier`、`sidecar_entries`、`icon_url`、`readme_url` 与 11 项权限校验及提权审批），一键安装 / 更新 / 卸载闭环（SHA-256 校验、Zip-Slip / Zip-Bomb 防线、原子落位、更新保留用户设置），安装进度按插件独立轮询；
  - **自定义图标**：插件可在包内放 `.svg` / `.png`（≤ 128 KiB），Icon Rail、插件中心与市场卡片统一渲染，异常时回退内置语义图标；
  - 插件侧可用 `melody-plugin-sdk` 写纯 Rust WASM（`cargo build --target wasm32-unknown-unknown` 一份产物跨 macOS / Windows），或按 NDJSON v2 编写原生 Sidecar 伴生进程，完整教程见 [`docs/PLUGIN-DEVELOPER-GUIDE.md`](./docs/PLUGIN-DEVELOPER-GUIDE.md)；
  - `plugins/` 内含两份示范插件：**本地文档库**（`fs` 读写 + `markdown-preview` 预览 + `ViewNode::Canvas` 关联图，导出 `notes.list/search/create/read`）与**联动助手**（独立 Icon Rail + 设置项，通过 `host:bus` 动态发现并调用文档库的能力），`./scripts/build-example-plugins.sh` 一键构建并安装到 `<config_root>/plugins/`。
- **严格工程纪律**：工作区强制 `unsafe_code = "forbid"`、`unwrap_used = "deny"`、`expect_used = "deny"`，配置写入采用 `.tmp + fsync + rename` 原子落盘，损坏配置自动备份为 `config.json.bak`。

## Kettu 风格工作台（主页 · 侧栏 · 原生页面）

工作台与壳层侧栏提供 Kettu 风格的新建会话主页、导航侧栏与原生页面；逐项对标审计与实现状态见 [`docs/20-KETTU-HOME-PARITY-AUDIT.md`](./docs/20-KETTU-HOME-PARITY-AUDIT.md)。

### 新建会话主页

- **触发条件**：当前会话是空草稿（已加载、无消息块、无待审批、无错误、未在运行）时，主区显示居中起始页而不是对话流；发出的首条消息仍走 `send_prompt` → ACP 引擎，发送那一刻才把草稿会话落库。
- **布局**：居中列——问候语「你好，我是 Melody」（28px / MEDIUM）→ Agent 胶囊行（已安装 Agent 的圆形图标，选中项展开为「图标 + 名字」，切换时宽度 / 底色 / 描边 160ms 插值）→ 输入卡 → 底栏。
- **输入卡**：84px 高输入框（`@` 提及、`/` 命令与 Enter 发送沿用工作台既有键盘处理）、附件芯片行、工具行：`+` 附件、权限 / 模式菜单（Agent 自报的 `mode` 候选）、可选思考强度菜单（仅 Agent 上报 `thought_level` 时出现）、模型菜单（长列表带过滤）、圆形 `↑` 发送（空输入灰色、有内容点亮主色）。
- **底栏**：「本机」胶囊 + 工作区下拉（显示当前工作区，含「添加本地仓库」与工作区切换，切换即新建会话）+ 分支按钮（当前工作区有 Git 分支时显示，点击打开 Git 上下文页）+「对话 / 工作流」段控（滑块 160ms 过渡）。
- **工作流档位**：段控可切到「工作流」，此时只多一行说明「工作流编排即将接入：首条消息仍按对话发起」；首条消息始终按对话交给 ACP 引擎，工作流编排未接入。
- **文件拖放**：文件 / 图片可直接拖到首页输入卡或对话页底部输入框上（悬停高亮），与 `+` 文件选择器共用同一条附件路径——`png` / `jpg` / `jpeg` / `webp` / `gif` 图片（单张 ≤ 4 MiB）发送时内联为 `PromptPart::Image`，其余文件作为 `PromptPart::ResourceLink` 引用（在工作区内时用相对路径）；目录、超限图片或不可读文件会给出中文原因提示。附件以可移除芯片展示，随消息一起发送。

### 侧栏导航与原生页面

- **主导航**：新建会话（显示真实快捷键 `⌘⇧N` / `Ctrl+Shift+N`，打开当前工作区的新草稿会话）、总览、产物、定时任务、市场、用量、Bot；当前路由对应行高亮淡入；「市场」直接进入插件中心。
- **分组**：`Bot` 与 `项目` 两个可折叠分组（展开 / 折叠为 160ms 淡入上浮，播完卸载，`reduce_motion` 瞬切）。`Bot` 分组管理本地 Bot 名称列表（默认 `Bot 1`、`Bot 2` …，删除后新增会复用最小未占用序号）；`项目` 分组复用工作台原生工作区 / 会话树（含其自带的真实空态）。
- **顶栏工具**：折叠 / 展开（`⌘B` / `Ctrl+B`）、后退、前进、图钉（钉住后折叠按钮不收起已展开的侧栏）、搜索（打开 `⌘K` 命令面板）、新建会话。
- **更新卡与账户行**：底部更新卡只在更新器真实处于「可安装 / 待重启」状态时出现，显示 `v<版本> 已可安装`，「全部更新」打开「设置 → 关于」，关闭状态持久化；账户行显示首字母头像、可配置展示名（默认「星音」）、设备 / 版本按钮（打开「设置 → 关于」）与设置按钮。
- **原生页面**（与工作台共用同一条侧栏）：总览（已启用插件数、可用 Agent 数、工作区 / 活跃会话）、产物（空状态）、定时任务（空状态）、用量（本机配置事实）、Bot（本地 Bot 标签增删）。侧栏偏好（钉住、更新卡关闭、展示名、分组展开、Bot 列表）保存在 `config.json` 的 `sidebar_nav`。

### 已知边界

- **工作流**：未接入编排执行；切到「工作流」只显示说明，发送行为与「对话」一致。
- **提示词队列**：引擎（`crates/melody-engine/src/engine.rs`）为每个会话维护真实的先进先出提示词队列——Agent 尚未就绪时提交的提示先入队，握手就绪后按顺序派发，每回合结束后自动取队首开下一回合，启动失败会清空队列；界面在回合运行中按 Enter 直接忽略（不吞输入、不产生幻影用户消息）。没有 Kettu 的排队消息扇出卡片或长按「立即发送 / 排队」菜单。
- **Bot**：目前是 `config.json` → `sidebar_nav.bots` 里的本地配置标签，仅在侧栏 Bot 分组与 Bot 页增删同步，未关联 Agent 预设，也未接入真实 Bot 运行时。
- **用量**：用量页只展示本机配置事实（已启用插件数、可用 Agent 数、侧栏宽度、外观模式、减弱动效开关），不展示 Token 消耗或套餐额度，也不读取本地 `token_usage` 表的数据（`agents-db` 已提供该表的聚合接口，用量页尚未接入）。
- **产物 / 定时任务**：暂无独立数据源，只有说明性空状态与「打开工作台」入口。
- **更新卡**：只反映应用自身更新器状态（单条 `v<版本> 已可安装`），没有多机 / 多插件聚合、详情弹层或撤销。
- **动效接入范围**：`motion.rs` 已提供 Kettu 对齐的时长 / 缓动 token 与 `GlideTransition`、`FoldTransition`、`animated_popover`、`pulse_opacity` 等原语（全部有限时长、`reduce_motion` 瞬切、带单测）；目前界面接入的是首页淡入 / 段控滑块 / Agent 胶囊展开、侧栏高亮与更新卡淡入、分组折叠（160ms 近似）、页面入场。悬停滑行填充、定位 / 焦点脉冲、320ms 高度折叠（`FoldTransition`）、Pickup「继续会话」、StarLine、Composer 菜单 morph 与首页退出过渡尚未接入。

## 目录结构

```text
melody-alpha/
├── crates/
│   ├── melody-plugin-api/  # 插件纯数据协议：清单/设置 Schema/能力契约/声明式 UI（零 GPUI、零 Wasmtime）
│   ├── melody-plugin-sdk/  # 插件侧薄 SDK：Plugin trait、host:* 能力封装、UI 语法糖、WASM 导出宏
│   ├── melody-core/        # 纯 Rust 配置模型、原子持久化、插件发现与能力总线、通知与更新服务
│   ├── melody-plugin-host/ # 双运行形态插件宿主：Wasmtime 沙箱、Sidecar 旁路进程托管（NDJSON v2 / 异步 IPC）、热插拔、Host API 权限桥接
│   └── melody-app/         # GPUI 桌面壳层、主题桥接、动效系统、命令面板、菜单与全部视图
├── plugins/                # 示范插件（独立工作区，只编译到 wasm32-unknown-unknown）
│   ├── example-notes/      # 本地 Markdown 文档库：fs 读写 + 搜索 + 新建 + 原生预览 + 关联画布
│   └── example-assistant/  # 联动助手：host:bus 动态发现并调用文档库的 notes.search / notes.create
├── scripts/
│   ├── build-example-plugins.sh # 构建两份示范插件并安装到 <config_root>/plugins/
│   ├── bundle-macos.sh     # macOS .app 组装 + Info.plist + ad-hoc 签名
│   ├── measure-macos-app.sh# macOS 体积与空闲 phys_footprint / CPU 基线采集
│   └── package-windows.ps1 # Windows x86_64 便携版目录 + .zip 打包与 SHA-256 校验
├── .github/workflows/
│   ├── ci.yml              # 日常 macOS + Windows 双平台检查、单测与脚本语法守卫
│   └── release.yml         # 推 v* tag 自动双端打包并发布 GitHub Release
├── assets/                 # Mock Appcast 等内置演示资源
└── docs/                   # 架构规范、分阶段开发指南与验收报告
```

## 快速开始

### 环境要求

- Rust 工具链：项目通过 [rust-toolchain.toml](./rust-toolchain.toml) 固定为 `1.100.1`（含 `rustfmt`、`clippy`）。
- 平台：macOS 13+ 或 Windows 10/11（MSVC）。

### 本地开发与测试

```bash
# 运行桌面应用（Debug）
cargo run -p melody-app

# 代码格式、静态检查与全量单元测试
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

### 示范插件（独立工作区）

```bash
# 构建两份示范插件（Rust → wasm32-unknown-unknown）并安装到 <config_root>/plugins/
# 可用 --config-dir DIR 指定临时配置目录，--build-only 只构建不安装
./scripts/build-example-plugins.sh

# 插件工作区自己的格式 / 静态检查 / 单测（需 wasm32 目标：rustup target add wasm32-unknown-unknown）
cargo fmt --all --manifest-path plugins/Cargo.toml --check
cargo clippy --all --manifest-path plugins/Cargo.toml --target wasm32-unknown-unknown -- -D warnings
cargo test --manifest-path plugins/Cargo.toml

# 真实 .wasm 端到端（测试进程内会重新构建两份插件）
cargo test -p melody-plugin-host --test example_plugins
```

### 打包与基线复测

**macOS**

```bash
# 构建 Release 并组装、签名 target/bundle/Melody Alpha.app
./scripts/bundle-macos.sh

# 采集产物体积与空闲常驻内存 / CPU 基线
./scripts/measure-macos-app.sh
```

**Windows (PowerShell 5.1 / 7)**

```powershell
# 构建 Release 并生成 target/bundle/melody-alpha-windows-x86_64.zip（便携版）
pwsh -File scripts/package-windows.ps1 -Profile release

# 再用 Inno Setup 6 打出安装包：target/bundle/melody-alpha-<版本>-windows-x86_64-setup.exe
# 版本号可用 /DMyAppVersion=0.1.0 或环境变量 MELODY_ALPHA_VERSION 传入（缺省 0.0.0-dev）
iscc packaging\windows\melody-alpha.iss
```

安装包默认**按当前用户安装**到 `%LOCALAPPDATA%\Programs\Melody Alpha`（不需要管理员权限，向导里可切换为所有用户安装），创建开始菜单快捷方式并在「应用和功能」里登记卸载项；卸载只清理安装目录与快捷方式，`%APPDATA%\Melody\melody-alpha` 下的个人配置保留。

### CI 与发版

- **日常 CI**（[`ci.yml`](./.github/workflows/ci.yml)）：`push` 到 `main` 或任意 `pull_request` 触发，macOS + Windows 双平台跑 `cargo fmt --check`、插件工作区 fmt / clippy / test、`cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo test --workspace`，并附带轻量脚本语法守卫（macOS：`/bin/bash -n` + 禁止裸 `$VAR` 紧跟非 ASCII 字符；Windows：`package-windows.ps1` 的 UTF-8 BOM 与 PowerShell 5.1 语法检查）。纯文档改动（`docs/**`、`README.md`、根目录 `*.md`、`LICENSE`）不触发 CI。
- **手动打包**：`ci.yml` 的 `workflow_dispatch` 提供布尔输入 `run_package`（默认 `false`）；勾选后在双平台检查全绿的前提下额外产出 macOS `.app` 与 Windows `.zip` 的 workflow artifact（只供试跑，不进 Release）。
- **正式发版**（[`release.yml`](./.github/workflows/release.yml)）：推送 `v*` tag 触发，自动完成双端打包并创建 GitHub Release。Release 正文不是 `--generate-notes` 的英文自动摘要，而是由 workflow 生成简体中文的 `target/release-notes.md`：从**上一个 tag** 到**当前 tag** 的提交列表（`--no-merges`，过滤纯文档 / 纯 CI 提交，条目压成单行并截断），逐个资产从各 package job 产出的 `.sha256` 文件直接读取校验和（不重算），外加 macOS / Windows 安装说明；仓库还没有任何 tag 时退化成「最近 50 条提交」并在正文里注明。版本号含 `-`（如 `0.2.0-rc.1`）时自动标记为 pre-release，正文顶部加一行预发布提示。**tag 必须与根 `Cargo.toml` 的 `[workspace.package].version` 严格一致**——例如 `Cargo.toml` 为 `0.1.0` 时只能推 `v0.1.0`，不一致会在 `prepare` 阶段立即失败。Release 资产（每个都附同名 `.sha256`，共 4 个文件 + 4 个校验文件）：
  - `melody-alpha-<version>-macos-arm64.dmg` — 拖入「应用程序」安装（UDZO 镜像，额外做 `hdiutil verify` 与挂载后签名复验）
  - `melody-alpha-<version>-macos-arm64.zip` — `ditto` 打包的 `.app.zip`，与 dmg 内是同一个 ad-hoc 签名 app
  - `melody-alpha-<version>-windows-x86_64-setup.exe` — Inno Setup 安装包（**推荐**）：按用户安装、开始菜单快捷方式、「应用和功能」可卸载，卸载保留个人配置
  - `melody-alpha-<version>-windows-x86_64.zip` — 便携版，解压即用
- macOS 产物是 ad-hoc 签名、未做 Apple 公证，首次打开若被 Gatekeeper 拦截，在「系统设置 → 隐私与安全性」点「仍要打开」（或在终端 `xattr -dr com.apple.quarantine "/Applications/Melody Alpha.app"`）。Windows 产物未做代码签名，SmartScreen 需「更多信息 → 仍要运行」；若提示缺少 `VCRUNTIME140.dll`，安装 Microsoft Visual C++ 2015–2022 可再发行组件。
- 便携 zip 里的 `melody-app.exe` 是单文件程序，**不需要任何同目录文件**：`assets\mock-appcast.json` 只是可选的离线更新样例（缺失时自动回退到编译进程序的副本），`README-WINDOWS.txt` 仅为说明文档。
- `release.yml` 也支持 `workflow_dispatch` 手动试跑：只构建并上传 artifacts（含中文公告 `release-notes`，可先预览排版），不创建正式 Release。

## 常用快捷键

| 功能 | macOS | Windows |
| :--- | :--- | :--- |
| 全局命令面板 | `⌘K` | `Ctrl+K` |
| 新建工作台会话 | `⌘⇧N` | `Ctrl+Shift+N` |
| 折叠 / 展开侧边栏 | `⌘B` | `Ctrl+B` |
| 打开设置 | `⌘,` | `Ctrl+,` |
| 导航后退 / 前进 | `⌘[` / `⌘]` | `Ctrl+[` / `Ctrl+]` |
| 切换浅色 / 深色模式 | `⌘⇧D` | `Ctrl+Shift+D` |
| 关闭窗口（最小化到托盘或退出） | `⌘W` | `Ctrl+W` |

## 架构与演进文档

- [00-MASTER-ROADMAP.md](./docs/00-MASTER-ROADMAP.md) — 总路线图与里程碑
- [01-ARCHITECTURE-AND-DESIGN-SPEC.md](./docs/01-ARCHITECTURE-AND-DESIGN-SPEC.md) — 壳层视觉与架构规范
- [07-RELEASE-PROFILE-ACCEPTANCE.md](./docs/07-RELEASE-PROFILE-ACCEPTANCE.md) — Release 瘦身与内存/CPU 基线报告
- [08-MOTION-SYSTEM-SPEC.md](./docs/08-MOTION-SYSTEM-SPEC.md) — 统一动效系统规范（M1 / M2）
- [09-NATIVE-EXPERIENCE-SPEC.md](./docs/09-NATIVE-EXPERIENCE-SPEC.md) — 原生桌面体验规范（N1 / N2）
- [10-PLACEHOLDER-CLEANUP-SPEC.md](./docs/10-PLACEHOLDER-CLEANUP-SPEC.md) — 占位页清零规范（P1）
- [11-WINDOWS-ADAPTATION-SPEC.md](./docs/11-WINDOWS-ADAPTATION-SPEC.md) — Windows 适配与双平台 CI 规范（W1 / W2）
- [PLUGIN-DEVELOPER-GUIDE.md](./docs/PLUGIN-DEVELOPER-GUIDE.md) — **插件开发手册**：WASM 沙箱与 Sidecar 伴生进程插件开发全指南（快速上手 / 清单与 11 项权限 / UI V1–V3 / 宿主能力 / 拖放与子窗口 / 发版上架）
- [12-PLUGIN-SYSTEM-SPEC.md](./docs/12-PLUGIN-SYSTEM-SPEC.md) — WASM 微内核插件系统架构规范：协议底座、SDK 与运行时（PL-1 ~ PL-4）
- [13-PLUGIN-LAYOUT-AND-NOTES-SPEC.md](./docs/13-PLUGIN-LAYOUT-AND-NOTES-SPEC.md) — 插件独占主区域布局与本地文档库实用化
- [14-PLUGIN-UI-POLISH-SPEC.md](./docs/14-PLUGIN-UI-POLISH-SPEC.md) — 插件渲染器视觉规范与控件精修（PL-6）
- [15-PLUGIN-HUB-AND-MARKETPLACE-SPEC.md](./docs/15-PLUGIN-HUB-AND-MARKETPLACE-SPEC.md) — 插件中心一级页面与市场索引协议（PL-7）
- [16-MARKETPLACE-INSTALL-SPEC.md](./docs/16-MARKETPLACE-INSTALL-SPEC.md) — 一键安装 / 更新 / 卸载与解压安全（PL-9）
- [17-ICON-RAIL-PIN-AND-REORDER-SPEC.md](./docs/17-ICON-RAIL-PIN-AND-REORDER-SPEC.md) — Icon Rail 插件固定 / `...` 溢出菜单 / 拖拽排序（PL-17）
- [18-PLUGIN-UI-V2-SPEC.md](./docs/18-PLUGIN-UI-V2-SPEC.md) — 插件 UI 与动效协议 V2：布局原语 / gpui-kit 业务组件 / 声明式动效（PL-18）
- [19-PLUGIN-SIDECAR-AND-UI-V3-SPEC.md](./docs/19-PLUGIN-SIDECAR-AND-UI-V3-SPEC.md) — 插件伴生进程（Sidecar）与 UI V3 规范：运行形态分级 / 信任模型 / 异步非阻塞 IPC / 能力总线桥接 / 动态授权 / 增量补丁 / UI V3 原语与原生槽 / 文件拖放 / 子窗口与独立浮窗（PL-19 / PL-20）
- [20-KETTU-HOME-PARITY-AUDIT.md](./docs/20-KETTU-HOME-PARITY-AUDIT.md) — Kettu 新建会话主页 / 侧栏对标审计（M1 调研）与实现状态（已合入范围、仍未落地的差距）

## 开源协议

本项目基于 [MIT License](./LICENSE) 发布。
