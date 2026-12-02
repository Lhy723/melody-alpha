# Melody Alpha Windows 平台适配与双平台 CI 规范（W1 / W2）

> **定位**：在保持 macOS 现有视觉、动效与 11 MB Release 体积零回归的前提下，补齐 Windows 10/11 原生桌面适配（自绘窗口控制按钮、系统字体映射、资源管理器定位、隐藏控制台黑框）以及双平台 GitHub Actions 自动验证与 Windows 打包脚本。
> **原则**：零新增外部运行时依赖、遵守工作区 strict lints（`unsafe_code = "forbid"`、`unwrap_used = "deny"`、`expect_used = "deny"`）、所有跨平台差异收口在纯函数与 `#[cfg(target_os = ...)]` 边界内并配齐单元测试。

## 1. 现有跨平台基础

经过全仓审计，以下核心链路已经原生支持 Windows，**无需重写**：

- `gpui-kit 0.11`（底层 `gpui-pre` 支持 Windows DirectX 渲染）；
- `crates/melody-core/src/config.rs`（非 macOS 走 `directories::ProjectDirs`）；
- `crates/melody-core/src/notification.rs`（非 macOS 走 `notify-rust` WinRT Toast）；
- `crates/melody-app/src/shortcuts.rs`（已成对定义 `mac_keystroke` 与 `other_keystroke` 及两套键帽）；
- `gpui-tray`（支持 Windows 通知区域托盘）与 `velopack`（支持 Windows 自动更新）。

## 2. Card W1 规格：Windows 壳层适配与跨平台收口

### 2.1 隐藏 Release 控制台黑框与窗口初始化（`crates/melody-app/src/main.rs`）

- 在 `main.rs` 顶部添加：
  ```rust
  #![cfg_attr(
      all(target_os = "windows", not(debug_assertions)),
      windows_subsystem = "windows"
  )]
  ```
  确保双击 Release `melody-app.exe` 不弹出黑色控制台窗口，同时保留 Debug 构建的终端日志输出。
- `open_main_window` 中 `TitlebarOptions::traffic_light_position` 仅在 `#[cfg(target_os = "macos")]` 设置 `Some(...)`，非 macOS 传 `None`。
- `menus::install(cx)` 保持安全调用（macOS 生效；Windows 依赖现代 Win11 风格的 `Ctrl+K` 命令面板与窗口控制栏）。

### 2.2 Windows 自绘右上角窗口控制按钮（`crates/melody-app/src/shell/window_controls.rs`）

macOS 无边框窗口由系统在左上角绘制红绿灯，而 Windows 无边框窗口需要应用自绘右上角「最小化 / 最大化·还原 / 关闭」三个按钮：

- 新建 `crates/melody-app/src/shell/window_controls.rs`，实现 `WindowControls`（纯跨平台编译，但仅在 `#[cfg(target_os = "windows")]` 挂载到顶栏）：
  - **最小化**：标记 `.window_control_area(WindowControlArea::Min)`，点击调用 `window.minimize_window()`；
  - **最大化 / 还原**：标记 `.window_control_area(WindowControlArea::Max)`，点击调用 `window.zoom_window()`；
  - **关闭**：标记 `.window_control_area(WindowControlArea::Close)`，点击触发 `HideOrCloseWindow` Action（复用「关闭窗口最小化到托盘或退出」统一逻辑），悬停背景用 `theme.danger` + 亮色图标；
  - 所有颜色严格走 `cx.theme()` 语义 Token，零硬编码色值。
- **布局接入（`shell/workspace_shell.rs` + `shell/icon_rail.rs`）**：
  - `#[cfg(target_os = "macos")]`：**保持现有布局与像素完全不变，零回归**；
  - `#[cfg(target_os = "windows")]`：
    - `IconRail` 顶部取消 38px 红绿灯大留白，改为紧凑顶部内边距（如 `pt(px(10.))`）；
    - 右侧主列顶部始终提供 `38px` 窗口拖动带（左侧保留折叠态「展开侧栏」按钮，中间为 `drag_area`，最右侧挂载 `WindowControls`），保证无论侧栏展开还是折叠，用户随时可拖动、最小化、最大化与关闭窗口。

### 2.3 跨平台系统字体与本地化文案

1. **系统字体映射（`theme_bridge.rs` + `melody-core/src/appearance.rs`）**：
   - 抽成纯函数 `resolve_font_family_for_platform(font_family: &str, os: &str) -> SharedString`（便于在 macOS 上同时单测 macOS / Windows / Linux 三种结果）：
     - `SYSTEM_FONT_ID` 或空串：`macos` → `".SystemUIFont"`、`windows` → `"Microsoft YaHei UI"`、其他 → `"Sans"`；
     - `resolve_font_family(font_family)` 转发 `std::env::consts::OS`。
   - 在 `melody-core/src/appearance.rs` 的 `FONT_CHOICES` 中追加 `"Microsoft YaHei UI"` 与 `"Segoe UI"`，保留原有 5 项顺序与 id。
2. **文件管理器定位与平台文案**：
   - `crates/melody-app/src/settings/config_io_page.rs`：
     - 新增纯函数 `explorer_select_arg(path: &Path) -> String`（返回 `/select,<path>`）并补齐 `#[cfg(target_os = "windows")]` 分支调用 `Command::new("explorer").arg(explorer_select_arg(path))`；
     - 按钮与回执文案按平台显示「在访达中显示」/「在资源管理器中显示」。
   - `shell/titlebar.rs`、`shell/workspace_shell.rs` 中侧栏折叠/展开 Tooltip 里的 `(⌘B)` 改为按平台显示（macOS 显示 `(⌘B)`，非 macOS 显示 `(Ctrl+B)`）。

### 2.4 顺手清理上轮验收的两处小细节

- `crates/melody-app/src/shortcuts.rs`：`open-command-palette` 的中文说明去掉过时的 `（弹窗将在后续卡片挂载）`，改为 `"打开全局命令面板"`。
- `crates/melody-app/src/command_palette.rs`：补充 `CommandId::OpenSettingsConfigIo`（「设置：配置导入导出」）与 `CommandId::OpenSettingsReset`（「设置：重置与清理」）两条命令并在 `shell/mod.rs` 接通执行，实现 `⌘K` / `Ctrl+K` 覆盖全部 8 个设置页。

## 3. Card W2 规格：Windows 打包脚本与双平台 GitHub Actions CI

### 3.1 Windows 打包脚本（`scripts/package-windows.ps1`）

新建 PowerShell 打包脚本 `scripts/package-windows.ps1`（兼容 PowerShell 7 / Windows PowerShell 5.1）：

- 支持参数：`-Profile release|debug`（默认 `release`）、`-SkipBuild`；
- 构建 `melody-app.exe`，组装输出目录 `target/bundle/melody-alpha-windows-x86_64/`（含 `melody-app.exe`、`assets/mock-appcast.json` 与简要中文说明 `README-WINDOWS.txt`）；
- 使用 `Compress-Archive` 生成 `target/bundle/melody-alpha-windows-x86_64.zip`；
- 打印 `.exe` 精确字节数、`.zip` 体积与 SHA-256 校验和。

### 3.2 双平台 GitHub Actions CI（`.github/workflows/ci.yml`）

新建 `.github/workflows/ci.yml`，在 `push`（`main`）与 `pull_request` 及手动 `workflow_dispatch` 时自动运行：

- **Job 1：`check-and-test`（matrix：`macos-latest`、`windows-latest`）**：
  - 安装稳定版 Rust（含 `rustfmt`、`clippy`）并启用 `Swatinem/rust-cache`；
  - 执行 `cargo fmt --check`；
  - 执行 `cargo clippy --workspace --all-targets -- -D warnings`；
  - 执行 `cargo test --workspace`。
- **Job 2：`package-macos`（`macos-latest`，依赖 `check-and-test`）**：
  - 执行 `bash -n scripts/bundle-macos.sh scripts/measure-macos-app.sh`；
  - 执行 `./scripts/bundle-macos.sh` 并验证签名与体积。
- **Job 3：`package-windows`（`windows-latest`，依赖 `check-and-test`）**：
  - 执行 `pwsh -File scripts/package-windows.ps1`；
  - 使用 `actions/upload-artifact@v4` 上传 `target/bundle/melody-alpha-windows-x86_64.zip` 供在 Windows 真机下载实测。

## 4. 验收标准

- **Card W1**：
  - 单元测试覆盖：三平台字体映射（`macos` / `windows` / `linux`）、`explorer_select_arg` 路径构造、`CommandPalette` 覆盖全部 8 个设置页、`shortcuts.rs` 无过时占位描述。
  - macOS 上 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 全绿，macOS 界面零回归。
- **Card W2**：
  - `.github/workflows/ci.yml` 语法合法、覆盖 `macos-latest` 与 `windows-latest` 双平台检查与打包；
  - `scripts/package-windows.ps1` 结构完整、错误处理严格（`$ErrorActionPreference = "Stop"`）；
  - 本机 macOS 打包 `./scripts/bundle-macos.sh` 通过且空闲 CPU 仍为 `0.0%`。

## 5. 看板任务 Prompt（可直接复制使用）

### 看板卡 W1 Prompt（先发这张）

```markdown
请严格按 `docs/11-WINDOWS-ADAPTATION-SPEC.md` 的 Card W1 规范完成 Windows 壳层适配与跨平台收口，完成后独立 commit：

1. 在 `crates/melody-app/src/main.rs` 添加 Release 隐藏 Windows 控制台属性（`windows_subsystem = "windows"`），并将 `traffic_light_position` 仅限定在 `#[cfg(target_os = "macos")]`。
2. 新建 `crates/melody-app/src/shell/window_controls.rs` 实现 Windows 自绘右上角窗口控制按钮（最小化 / 最大化还原 / 关闭，绑定 `WindowControlArea::Min/Max/Close`，零硬编码色值）；在 `#[cfg(target_os = "windows")]` 下挂载到右侧顶栏并收掉 `IconRail` 顶部 38px 红绿灯留白；macOS 保持 100% 视觉零回归。
3. 在 `theme_bridge.rs` 抽纯函数 `resolve_font_family_for_platform` 适配 Windows 默认字体（`Microsoft YaHei UI`），在 `melody-core/src/appearance.rs` 补充 Windows 常见字体选项；在 `config_io_page.rs` 补齐 Windows `explorer /select,<path>` 定位与按平台文案；把侧栏折叠提示的 `(⌘B)` 改为按平台显示。
4. 顺手修复两处小瑕疵：`shortcuts.rs` 去掉 `open-command-palette` 过时的「后续挂载」描述；`command_palette.rs` 与 `shell/mod.rs` 补齐「设置：配置导入导出」与「设置：重置与清理」两条命令。
5. 零新增外部依赖，补齐跨平台字体、Windows 资源管理器参数与命令面板新增命令单元测试，跑通 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。
```

### 看板卡 W2 Prompt（紧跟 W1 后排队执行）

```markdown
请在 W1 基础上严格按 `docs/11-WINDOWS-ADAPTATION-SPEC.md` 的 Card W2 规范完成 Windows 打包脚本与双平台 CI，完成后独立 commit：

1. 新建 `scripts/package-windows.ps1`（支持 `-Profile release|debug` 与 `-SkipBuild`），构建 `melody-app.exe`、组装 `target/bundle/melody-alpha-windows-x86_64/`（含 `mock-appcast.json` 与 `README-WINDOWS.txt`）、压缩为 `.zip` 并打印体积与 SHA-256。
2. 新建 `.github/workflows/ci.yml`，配置 `macos-latest` 与 `windows-latest` 双平台矩阵跑 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`，并分别执行 `./scripts/bundle-macos.sh` 与 `scripts/package-windows.ps1`（上传 Windows `.zip` Artifact）。
3. 校验 YAML 合法性与本机 `cargo test --workspace`、`./scripts/bundle-macos.sh` 通过。
```
