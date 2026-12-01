# Wave 4：系统托盘 + 原生系统通知 + 自动更新 + macOS `.app` 打包脚本

> **目标**：补齐桌面应用最后一块核心拼图——接入复用 GPUI 事件循环的系统托盘与关窗驻留、原生系统通知、可扩展自动更新服务，并提供一键打包签名 `.app` 脚本以完成真机实测。
> **前置条件**：`CP-3` 已由 Tech Lead 验收通过。

## 1. 详细任务拆解

### 1.1 系统托盘与关窗后台驻留（`tray.rs`）
- 引入 [`gpui-tray`](https://github.com/domenkozar/gpui-tray)（确认与当前 `gpui-kit` 所依赖的 GPUI/gpui-pre 版本兼容；若存在版本对齐问题，优先在 `Cargo.toml` 核对版本并在 Checkpoint 中明确说明）。
- 在 `Application` 启动时设置 `QuitMode::Explicit`（确保点击主窗口红色关闭按钮时仅隐藏窗口而不退出进程，参考 [GPUI 后台驻留说明](https://github.com/zed-industries/zed/discussions/40318)）。
- 准备单色 macOS 模板托盘图标（`assets/icons/tray-template.png`，`22×22@1x` / `44×44@2x`），注册托盘菜单：
  - `显示 / 隐藏主窗口`（点击托盘图标默认触发显示并置顶窗口）
  - `快速打开设置`（唤起主窗口并直接路由至设置页）
  - `发送测试通知`（便于快速验证通知链路）
  - `检查更新...`（触发更新检查并跳转到关于页/弹窗提示）
  - `退出 Melody Alpha`（真正调用 `cx.quit()` 退出）
- 在设置页 `常规` 分组增加开关：**“关闭主窗口时最小化到系统托盘”**（绑定 `config.tray.close_to_tray`，默认 `true`）。

### 1.2 原生系统通知（`melody-core/src/notification.rs` + 设置页联动）
- 引入 [`notify-rust`](https://crates.io/crates/notify-rust)，macOS 平台启用现代 `UNUserNotificationCenter` 后端（底层为 [`mac-usernotifications`](https://docs.rs/mac-usernotifications)）。
- 实现 `NotificationService`：
  - **Bundle 运行环境检测**：在 macOS 上发送通知前检测当前进程是否运行在带 `CFBundleIdentifier` 的 `.app` 包中（`mac-usernotifications` 强制要求应用必须打包并至少完成 ad-hoc 代码签名，否则无法正常弹窗或收回调）。
  - **优雅降级**：若用户是在开发期直接 `cargo run` 裸二进制，不要崩溃，记录清晰日志并通过 `gpui-component` 应用内 Toast（`Notification`）提示“当前为裸二进制模式，请通过 `scripts/bundle-macos.sh` 启动以体验系统级通知”。
  - **异步线程安全**：遵循 `mac-usernotifications` 线程模型，不阻塞 GPUI 主线程 `NSRunLoop`。
- 在设置页 `通知` 分组实现：
  - 启用系统通知总开关、静默模式开关、点击通知时唤起主窗口开关。
  - **“发送测试通知”按钮**：点击后发送一条带中文标题与副标题的测试通知，并在界面反馈当前权限与 Bundle 就绪状态。

### 1.3 自动更新服务（`melody-core/src/updater.rs` + 关于页/托盘联动）
- **严禁在 macOS 上使用替换单二进制的 `self_update`**（macOS 是 `.app` 目录包，不能原地替换单个可执行文件，参考 [`self_update` 说明](https://github.com/jaemk/self_update)）。
- 按统一状态机实现 `UpdaterService`：
  - 状态枚举：`UpdateState { Idle, Checking, UpToDate, Available(ReleaseInfo), Downloading { progress: f32 }, ReadyToRestart(ReleaseInfo), Error(String) }`
  - 提供两套可切换后端（通过 Cargo feature 控制）：
    1. **生产后端（二选一，默认推荐按目标平台开启）**：
       - 纯 macOS 路线：封装 Sparkle 的 Rust 绑定（[`sparklers`](https://github.com/slint-ui/sparklers) / [`sparkle-updater`](https://github.com/hankbao/sparkle-updater)），读取 `Info.plist` 中的 `SUFeedURL` 与 `SUPublicEDKey`。
       - 跨平台路线（macOS + Windows）：封装 [`velopack`](https://docs.rs/velopack) Rust SDK（参考 [Velopack Rust 指南](https://docs.velopack.io/getting-started/rust)）。
    2. **本地离线验证后端（`mock-updater` feature，默认开发期可用）**：读取本地/自定义 JSON Appcast 描述文件，完整模拟 `Checking → Available → Downloading (0%→100%) → ReadyToRestart` 全流程，方便在没有公证证书和线上 CDN 时也能完整验收 UI 与状态机。
- 在关于页与设置页 `常规` 中接入：
  - “启动时自动检查更新”开关、更新通道选择（`稳定版 Stable` / `测试版 Beta`）。
  - 点击“检查更新”实时展示进度、发现新版本时的更新日志弹窗（`Dialog`）、下载进度条与“立即重启更新”按钮。

### 1.4 macOS `.app` 打包与本地 ad-hoc 签名脚本（`scripts/bundle-macos.sh`）
编写可执行脚本 `scripts/bundle-macos.sh`，实现一键产出可真机测试的 `.app`：
1. 执行 `cargo build --release -p melody-app`（或支持 `--debug` 快速调试参数）。
2. 组装 `target/bundle/Melody Alpha.app/Contents/{MacOS,Resources}` 目录结构，复制可执行文件与图标资源。
3. 生成规范的 `Info.plist`（包含 `CFBundleIdentifier` 如 `dev.melody.alpha`、`CFBundleName`、`CFBundleShortVersionString`、`NSHighResolutionCapable = true`、`SUFeedURL` 占位键）。
4. 执行 `codesign --force --deep --sign - "target/bundle/Melody Alpha.app"` 完成本地 ad-hoc 签名（满足 `UNUserNotificationCenter` 的签名门槛）。
5. 脚本末尾打印启动命令：`open "target/bundle/Melody Alpha.app"`。

## 2. 本阶段禁止事项

- 禁止在未处理 `QuitMode::Explicit` 的情况下接入托盘（会导致关窗后托盘残留或整个进程直接退出）。
- 禁止在主线程同步阻塞等待网络请求（检查更新/下载安装包必须放在异步后台任务中，通过通道或 GPUI `cx.spawn` 回推状态）。
- 禁止将私钥或真实签名凭证提交到仓库中。

## 3. Checkpoint CP-4（终验收清单）

完成 Wave 4 后，Coding Agent **必须停下**并按标准格式提交最终验收汇报：

1. **工程与全量测试**：
   - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 全通过。
   - 新增至少 3 个单元测试：自动更新状态机合法/非法跃迁、`NotificationService` 降级逻辑、托盘配置持久化。
2. **macOS `.app` 打包与运行验收**：
   - `./scripts/bundle-macos.sh --debug` 成功产出 `Melody Alpha.app` 且 `codesign --verify --deep --strict` 通过。
   - 通过 `open "target/bundle/Melody Alpha.app"` 启动后，检查系统菜单栏出现清晰的模板托盘图标。
3. **托盘 + 通知 + 更新联调验收**：
   - 点击主窗关闭按钮后窗口隐藏但应用仍在托盘常驻；点击托盘图标/菜单可重新唤起窗口或跳转到设置页；点击“退出”彻底结束进程。
   - 在设置页点击“发送测试通知”，macOS 通知中心正常弹出中文系统通知（裸二进制模式下优雅回退到应用内 Toast）。
   - 开启 `mock-updater` 在关于页点击“检查更新”，完整走通检查 → 展示更新日志弹窗 → 下载进度条 → 提示重启安装的交互闭环。
4. **基线性能与卫生**：
   - 汇报 Release 模式下的 `.app` 体积与空闲状态常驻内存占用，确认无主线程卡顿或日志刷屏。
