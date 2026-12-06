# Melody Alpha

[![CI](https://github.com/Lhy723/melody-alpha/actions/workflows/ci.yml/badge.svg)](https://github.com/Lhy723/melody-alpha/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](./LICENSE)
[![Platform](https://img.shields.io/badge/platform-macOS%20%7C%20Windows-lightgrey.svg)](#快速开始)

基于 **Rust + GPUI Kit (`0.11`)** 构建的本地优先跨平台桌面应用壳层（macOS / Windows），内置 **WASM 沙箱微内核 + Sidecar 原生可信伴生进程** 双运行形态插件平台。

> 仓库：<https://github.com/Lhy723/melody-alpha>　·　CI：[日常双平台工作流](https://github.com/Lhy723/melody-alpha/actions/workflows/ci.yml)（`macos-latest` + `windows-latest`：fmt / clippy / test + 脚本语法守卫）　·　发版：[Release 工作流](https://github.com/Lhy723/melody-alpha/actions/workflows/release.yml)（推 `v*` tag 自动双端打包并发布 GitHub Release）

## 核心特性

- **原生毛玻璃三段式壳层**：固定 `52px` Icon Rail + 可拖拽调宽/折叠的半透明毛玻璃侧边栏 + 不透明圆角主卡片；全窗统一单层蒙层合成，杜绝左右色差断层。
- **纯微内核插件宿主壳层**：Icon Rail 顶部只展示已启用插件（按 `navigation.order` 排序），底部固定保留「插件中心」与「设置」；启动时优先进入排序第一的已启用插件，没有插件（或当前插件被停用）时自动落到「插件中心」。
- **全套中文设置中心（零占位）**：
  - 8 个设置子页：常规、外观（跟随系统 / 浅色 / 深色 / 3 套预设 / 自定义 Hex / 字体 / 毛玻璃透明度 / 减弱动态效果）、通知、布局与标签页（侧栏宽度）、快捷键、关于、配置导入导出、重置与清理。
- **原生桌面体验**：
  - `⌘K` / `Ctrl+K` 全局命令面板（18 条高频命令，评分模糊搜索，覆盖全部 8 个设置页、插件中心与已启用插件的动态命令）；
  - 10 条单一真源全局快捷键，同步驱动按键绑定、macOS 原生顶部菜单栏与快捷键设置页；
  - 多屏安全窗口几何记忆（拔掉外接屏自动拉回主屏可见工作区）；
  - Windows 自绘右上角窗口控制栏（最小化 / 最大化·还原 / 关闭）与 Release 控制台隐藏。
- **统一动效底座（`motion.rs`）**：时长阶梯（`100 / 160 / 210 ms`）、可打断插值状态机（连按 `⌘B` 无缝反向折返），支持一键「减弱动态效果」。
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

## 开源协议

本项目基于 [MIT License](./LICENSE) 发布。
