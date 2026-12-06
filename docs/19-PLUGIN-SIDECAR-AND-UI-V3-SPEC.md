# PL-19/PL-20 · 插件伴生进程（Sidecar）与 UI V3 规范

> **定位**：保留 **WASM 微内核**不动，给插件系统补三类能力：① 运行形态分级——插件可以选择以**原生可信伴生进程**（sidecar）运行；② **高价值协议原语**——异步非阻塞 IPC、能力总线桥接、动态授权目录、原生选择器、本地文件拖放与子窗口/独立浮窗；③ **UI V3**——增量补丁、独立 `ViewNode` 节点（`Split` / `Tabs` / `VirtualList` / `MentionInput` / `CodeEditor` / `Image`，以及 `Text.id` / `Page.shortcuts` / `Page.drop_target` / `Box.context_menu` / `Box.accept_drops`），以及 `WidgetRegistry` 宿主原生槽（`markdown-preview` / `code-block` / `code-view` / `diff-view` / `terminal`）。
>
> **状态**：**全部已落地**（`PL-20`）。本文以代码为准：每一节都标注真实类型 / 文件 / 帧名；文档与实现不一致时改文档。插件系统母文档见 [`12-PLUGIN-SYSTEM-SPEC.md`](12-PLUGIN-SYSTEM-SPEC.md)，UI V2 见 [`18-PLUGIN-UI-V2-SPEC.md`](18-PLUGIN-UI-V2-SPEC.md)。

## 0. 能力总表（代码现状）

| 能力 | 落地位置 | 说明 |
| --- | --- | --- |
| `RuntimeTier::{Wasm, Sidecar}`、`runtime_tier`、`sidecar_entries` | `melody-plugin-api/src/manifest.rs` | 缺省 `Wasm`；`sidecar_entries` 键规则与路径校验 |
| 平台入口选择与回退 | `melody-core/src/plugin.rs::sidecar_platform_key` | `<os>-<arch>` 命中优先，未命中回退 `entry` |
| sidecar 进程托管 / NDJSON / 生命周期 | `melody-plugin-host/src/sidecar_backend.rs` | 每插件一个 worker 线程 + stdout/stderr 读线程 |
| 异步请求队列（UI 永不阻塞） | `PluginBackend::{start_async, render_async, dispatch_async, settings_changed_async}` | 结果经 `PluginPush::RequestSettled` 回渲染线程 |
| 启动加载占位 | `plugins/manager.rs::starting_view` + `PluginStatus::Starting` | 异步 `start`/`render` 完成后切真实视图 |
| 进程组回收 | `Command::process_group(0)` + `kill -TERM/-KILL -<pgid>` | Unix 整组回收；Windows `taskkill /T /F` |
| `ready` 握手与 v1 兼容 | `SIDECAR_PROTOCOL_VERSION = 2`、`ready_timeout` | 旧插件不发 `ready` 按 v1 继续 |
| 连续 3 次故障自动停用 | `plugins/manager.rs::fault` + `MAX_FAULT_STREAK` | 自动写回 `enabled = false` |
| 退出回收 | `PluginHost::stop_all` + `ShellView::shutdown_plugins` | `on_app_quit` 显式调用 |
| `[[exports]]` 能力桥 | `SidecarCapabilityHandler` | `bus.invoke` → `invoke` 帧 → `response.result` |
| 动态授权目录 | `authorized_dirs_changed` + `PluginCenter::authorize_picked_dir` | 运行中实时推送，无需重启 |
| 原生选择器 | `pick_path` / `authorize_dir` / `host_action_result` | 目录选定即授权，路径回传插件 |
| 剪贴板 | `clipboard_write` → `HostActionRequest::ClipboardWrite` | 宿主写系统剪贴板 |
| 通知点击 | `notification.action_id` + `UiEvent::NotificationClicked` | 激活窗口、切插件页、派发事件 |
| 增量补丁 | `ViewPatchOp` + `apply_patches` | 宿主在渲染线程应用并整树校验 |
| UI V3 独立 `ViewNode`（布局/列表/输入） | `ViewNode::{Split, Tabs, VirtualList, MentionInput}` | 渲染层已接；完整字段、SDK 构造器与事件契约见 [`PLUGIN-DEVELOPER-GUIDE.md`](./PLUGIN-DEVELOPER-GUIDE.md#83-ui-v3-组件) |
| UI V3 独立 `ViewNode`（PL-20 交互/媒体） | `ViewNode::{CodeEditor, Image}`、`Text.id`、`Page.{shortcuts, drop_target}`、`Box.{context_menu, accept_drops}`、`MentionInput.accept_drops` | 独立协议节点（**非** `WidgetRegistry` 原生槽），见 §6.2–§6.6 |
| `WidgetRegistry` 宿主原生槽 | `markdown-preview` / `code-block` / `code-view` / `diff-view` / `terminal` | `crates/melody-app/src/plugins/widgets/`；props 与事件契约见 §6.8 与 [`PLUGIN-DEVELOPER-GUIDE.md`](./PLUGIN-DEVELOPER-GUIDE.md#83-ui-v3-组件) |
| 本地文件拖放 | `Box.accept_drops` / `Page.drop_target` / `MentionInput.accept_drops` + `UiEvent::FilesDropped` | 见 §6.6 |
| 子窗口与独立浮窗 | `open_window` / `update_window` / `close_window` + `UiEvent::WindowClosed` | `melody-plugin-api/src/window.rs` + `plugins/window_manager.rs`，见 §6.7 |

> 所有新增清单字段一律 `#[serde(default)]` / `skip_serializing_if`：旧插件 JSON 缺字段时落到旧语义；新宿主必须能加载旧插件。**上限只增不降**：`MAX_TEXT_LEN` 仍为 16 KiB（旧语义不变），代码视图另给 `MAX_CODE_EDITOR_LEN = 256 KiB`。

## 1. 两种运行档位与信任模型

### 1.1 档位

```rust
// melody-plugin-api/src/manifest.rs
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeTier {
    #[default]
    Wasm,
    Sidecar,
}
```

| 维度 | `Wasm`（默认） | `Sidecar` |
| --- | --- | --- |
| 隔离 | 进程内沙箱：fuel、墙钟预算、256 MiB 线性内存 | **原生进程**：独立地址空间，权限由 OS + 用户授权共同约束 |
| 产物 | 一份 `plugin.wasm` 跨平台 | 每平台一个原生可执行文件 |
| 通信 | FFI 信封（`plugin_render` / `plugin_dispatch`…），`ABI_VERSION = 1` | stdin/stdout NDJSON，协议 v2（兼容 v1） |
| 权限语义 | 宿主**逐项拦截**（`host:fs` / `host:http` / `host:pty`…） | **能力声明**：宿主不提供沙箱拦截，权限即进程本身的用户权限 |
| 适合 | 90% 界面型 / 轻逻辑插件 | PTY、文件监听、常驻索引、本地端口、系统自动化 |

### 1.2 信任模型（owner 已拍板）

- **WASM 档保持严格沙箱**：四项高危权限（`pty` / `background_daemon` / `local_server` / `os_automation`）在 WASM 侧由宿主能力入口逐项拒绝或放行。
- **Sidecar 档明确定位为「原生可信进程」**：安装、插件中心、市场详情页统一展示：

  > 原生可信进程，运行于本机用户权限，不受 WASM 权限沙箱限制。

  权限胶囊在 sidecar 下改称「能力声明（原生进程）」，并附一句：

  > 以下声明由原生进程自行执行，宿主不提供沙箱拦截。

  这是**如实告知**，不是免责声明：宿主没有能力拦截原生进程的 `open()` / `socket()` / `fork()`，把 5 项权限画成「受控沙箱」才是误导。
- 共享文案常量：`plugins/renderer.rs::{SIDECAR_TRUST_TEXT, WASM_SANDBOX_TEXT}`；胶囊与提示卡由 `render_runtime_tier_chip` / `render_runtime_tier_notice` 统一渲染（已安装卡、市场卡、详情页三处共用）。

### 1.3 `sidecar_entries` 与平台键

```toml
runtime_tier = "sidecar"
entry = "plugin.wasm"          # 本平台缺 sidecar 键时的回退入口

[sidecar_entries]
macos-aarch64 = "bin/notes-macos-aarch64"
windows-x86_64 = "bin/notes-windows-x86_64.exe"
```

- 键是**逻辑名**：`[a-z0-9_-]+`，1..=64 字节，首尾不能是 `-` / `_`（`is_valid_sidecar_key`）。
- 值是**包内相对路径**：与 `entry` 同一套 `is_safe_relative_path`（无 NUL / 反斜杠 / 绝对路径 / `..`）。
- 当前识别的平台键：`{macos,windows,linux}-{aarch64,x86_64}`；未命中回退 `entry`，仍失败则 `Faulted` 并写明缺哪个平台键。
- 加载入口时复用 `entry` 的三步校验：拒绝符号链接、必须是普通文件、`canonicalize` 后仍在包内；Unix 上 spawn 前补 `0o755`（市场安装不还原权限位）。

## 2. 传输协议（NDJSON）

### 2.1 帧总表

| 方向 | `type` | 字段 | 说明 |
| --- | --- | --- | --- |
| 宿主 → 插件 | `start` | `request_id`、`protocol`、`min_protocol`、`plugin_id`、`plugin_dir`、`config_dir`、`authorized_dirs`、`settings` | 第一帧，等应答 |
| 宿主 → 插件 | `render` | `request_id`、`settings` | 等应答（可带 `view`） |
| 宿主 → 插件 | `dispatch` | `request_id`、`event`、`settings`、`window_id?` | 等应答（可带 `view`）；`window_id` 标识事件来源子窗口，主窗口省略 |
| 宿主 → 插件 | `settings_changed` | `request_id`、`settings` | 等应答（可带 `view`） |
| 宿主 → 插件 | `stop` | — | 等应答（尽力而为） |
| 宿主 → 插件 | `shutdown` | — | 关 stdin 前的优雅退出信号 |
| 宿主 → 插件 | `terminal_input` | `pane_id`、`bytes` | 单向 |
| 宿主 → 插件 | `terminal_resize` | `pane_id`、`cols`、`rows` | 单向 |
| 宿主 → 插件 | `authorized_dirs_changed` | `authorized_dirs` | **仅 v2**；目录未变化时不发送 |
| 宿主 → 插件 | `invoke` | `request_id`、`method`、`caller`、`depth`、`params` | **仅 v2**；能力总线桥 |
| 宿主 → 插件 | `host_action_result` | `request_id`、`ok`、`path?`、`error?` | 选择器 / 授权 / 窗口结果回填 |
| 插件 → 宿主 | `ready` | `protocol`、`plugin_version?` | 握手；可省略（旧插件） |
| 插件 → 宿主 | `response` | `request_id`、`ok`、`error?`、`view?`、`result?` | 回显请求 |
| 插件 → 宿主 | `view_replaced` | `view` | 主动推整树 |
| 插件 → 宿主 | `view_patched` | `ops` | 主动推补丁 |
| 插件 → 宿主 | `terminal_output` | `pane_id`、`bytes` | 单向 |
| 插件 → 宿主 | `notification` | `title`、`subtitle?`、`body`、`silent`、`action_id?` | 通知 |
| 插件 → 宿主 | `clipboard_write` | `text` | 宿主动作 |
| 插件 → 宿主 | `pick_path` | `request_id`、`mode`（`file` / `directory`）、`title?` | 原生选择器 |
| 插件 → 宿主 | `authorize_dir` | `request_id`、`path` | 动态授权请求 |
| 插件 → 宿主 | `open_window` | `request_id?`、`window_id`、`title?`、`width?`、`height?`、`floating?`、`view` | 打开（或聚焦并更新）子窗口 |
| 插件 → 宿主 | `update_window` | `request_id?`、`window_id`、`view?` 或 `patches?` | 更新子窗口内容（整树或补丁，二选一） |
| 插件 → 宿主 | `close_window` | `request_id?`、`window_id` | 插件主动关闭子窗口 |
| 插件 → 宿主 | `fault` | `message` | 插件自认故障（不立刻杀进程） |
| 插件 → 宿主 | `log` | `level`、`message` | 结构化日志（stderr 的补充） |

- **一行一帧**：`\n` 分隔；单帧上限 `MAX_SIDECAR_FRAME_BYTES = 4 MiB`（PL-20 从 1 MiB 提高，容纳 256 KiB 代码视图与整树补丁）。
- **stdout 只走协议**：非 JSON / 超长行 / 非法字段视为协议错误，进入 `Faulted`；stderr 是旁路日志。
- 未知 `type`：记日志后丢弃（向前兼容），不判死刑。
- `response.view` 只用于 `render` / `dispatch` / `settings_changed`；`invoke` 用 `response.result`（任意 JSON）。

### 2.2 `ready` 握手与版本协商

```text
host: start(protocol=2, min_protocol=1)
plugin: response(ok) → ready(protocol=2 | 1 | 省略)
```

- 插件在 `start` 应答后 **`ready_timeout`（默认 2 s）** 内发 `ready`；超时按 **v1 兼容**继续（记一条 info 日志）。
- 协商结果：`protocol ∈ [1, 2]` 接受；超出范围 → 启动失败并回收进程。
- **v2-only 帧只在协商到 2 时发送**：`authorized_dirs_changed` / `invoke`。这样旧 sidecar 不会收到它不认识的帧。
- **协商状态属于单个进程，不属于插件**：worker 线程按插件长期存活，重启只换进程；每次 spawn 前 `begin_new_process` 清空 `ready` 握手、`negotiated`、整个推流队列与全部在途请求。否则 v2 重载为 v1 会继续按 v2 发帧，v1 升级到 v2 则永远停在 v1。重启前还会注销上一次注册的能力，避免 v1 进程背后挂着已死的 handler。
- **进程代际（generation）**：每次 spawn 递增一个代际号，读线程按自己 spawn 时的代际投递。旧进程的迟到帧（视图、补丁、终端字节、通知、宿主动作、故障）与 EOF 一律丢弃，不会写进新进程的界面或请求表。旧代际的在途请求在切换时即被取消：同步等待者收到「进程已重启」，异步结局**不**推流——否则它们会在新进程启动后经 `expire()` 推一条失败结局，把新进程误标成 `Faulted`。
- **代际与状态在同一把锁内**：代际、推流队列、关闭标记、`ready` 握手与在途请求都放在 `Channel.state` 这一个 `Mutex` 里，所有入口是 `*_for(generation, …)` 形式，在同一临界区完成「校验代际 + 消费」。锁外只做唤醒与同步回填，因此不存在「检查代际 → 释放锁 → 改状态」的 TOCTOU 窗口。
- **失败结局用「这次尝试的代际」**：`spawn_process` 的第一件事就是切代，因此它失败时返回 `StartFailure { error, generation }`，把**本次尝试实际使用的代际**一起交回；异步启动失败按该代际投递 `RequestSettled(Start, ok=false)`。用调用前的旧代际投递会被代际校验静默丢弃，宿主会永远停在 `Starting`，也不会计入故障计数。
- **没有无代际的投递入口**：`deliver_push` / `fail` 这类「读取当前代际」的版本已删除，编译期就不可能从读线程漏掉代际参数。`dispatch_line` 也不做前置预检——代际校验只发生在各分支自己的临界区内，避免「预检通过、消费时已切代」。`fault` 帧走 `fail_for`：代际不匹配时既不投递也不关闭通道。
- **`request_id` 跨重启单调递增**：编号由 worker 的原子计数器分配，重启不归零。即使某条旧应答迟到，它的编号也不可能命中新进程的请求——这是代际判定之外的第二道保险。
- `negotiated_protocol(plugin_id)` 暴露给诊断 / 测试。

### 2.3 线程模型（UI 永不阻塞）

```text
GPUI 渲染线程 ── 投递命令 ──▶ worker 线程（每插件一个）
      ▲                         │  独占 stdin / 子进程 / 停机阶梯
      │                         ├─ stdout 读线程（阻塞读、解析、回填应答/入推流）
      └── 推流 + WakeCallback ──┘
```

- `PluginBackend::{start_async, render_async, dispatch_async, settings_changed_async}` 只把请求投进 `mpsc` 队列，投递即返回；结局是 `PluginPush::RequestSettled { request, request_id, ok, error, view }`。
- 宿主在**渲染线程**上 `drain_push_events(plugin_id)`：
  - `Start` 成功 → 立刻投递 `render_async`；`Render` 成功且带视图 → `Running`；失败 → `Faulted`。
  - `view_replaced` 在传输层未通过 `ViewNode::validate()` 时，后端不判进程死刑，而是投递宿主内部 `PluginPush::ViewRejected { reason }`；管理器对 `ViewRejected`、`ViewReplaced` 校验失败与 `ViewPatched` 应用失败统一保持插件 `Running`、保留上一次有效视图，并在插件页面顶部展示非破坏性 `Alert::warning`，下一次有效推流或补丁成功后自动消除（详见 §6.1）。
  - `Fault` → `Faulted`（不自动重启，用户可「重新加载」）。
- 同步接口（`start` / `render` / `dispatch` / `settings_changed`）保留给测试与内部工具：同一请求以「等应答」模式提交，经 one-shot 通道回填，不与异步路径抢队列。
- worker 事件循环用 `recv_timeout(next_deadline)`：空闲时阻塞在命令队列上，无推流、无定时器轮询；只有存在在途请求时才按最近超时醒来。

### 2.4 插件启动的视觉反馈

- sidecar 启用时先把状态置为 `PluginStatus::Starting`，视图换成 `starting_view`（骨架屏 + 「正在启动《X》…」）。
- `RequestSettled(Start)` 成功后才投递首帧 `render`；渲染完成切真实视图。整个过程中主线程不做任何阻塞 IO。

## 3. 生命周期硬化

### 3.1 进程组

- Unix：spawn 前 `Command::process_group(0)`（`std::os::unix::process::CommandExt`，安全 API），子进程成为独立进程组组长。
- 停机阶梯：
  1. `stop`（等 500 ms，尽力而为）
  2. `shutdown` 帧
  3. 关 stdin（插件读到 EOF 应自行退出）
  4. 等 `stop_grace`（默认 2 s）
  5. `kill -TERM -<pgid>` → 100 ms → `kill -KILL -<pgid>`
  6. `wait` + join 读线程
- **即使直接子进程已退出，也照样回收整个进程组**：ACP / PTY / 后台索引的孙进程不会成为孤儿（回归测试见 §9）。
- Windows：`taskkill /PID <pid> /T /F`。
- 全文件安全 Rust：不给 `kill` / `killpg` 引入 `unsafe`，通过系统命令实现；`Drop for RunningProcess` / `Drop for SidecarPluginBackend` 是第二道兜底。

### 3.2 连续故障自动停用

- `MAX_FAULT_STREAK = 3`：同一插件连续 3 次进入 `Faulted`（启动失败 / 请求失败 / `fault` 帧 / 协议错误）后：
  - 后端 `stop` + `unload`，注销能力；
  - 状态回落 `Disabled`；
  - 插件 id 进入 `auto_disabled`，UI 取走后把 `enabled = false` 写回配置并提示「连续故障，已自动停用」。
- 成功渲染首帧后计数清零；用户手动重新启用会重新计数。

### 3.3 应用退出

- `ShellView::shutdown_plugins` 在 `cx.on_app_quit` 中调用 `PluginHost::stop_all`：
  - 所有 sidecar worker 走停机阶梯、进程组整组回收；
  - 所有能力总线条目注销；
  - 运行时状态回落 `Disabled`。
- 退出流程先回收插件、再落盘配置。

## 4. 能力总线桥接（`[[exports]]`）

```toml
[[exports]]
method = "notes.search"
title = "检索笔记"
description = "按关键词检索本地笔记"
```

- sidecar 插件声明 `[[exports]]` 后，宿主在 **`ready` 协商到 v2** 时把它注册进 `CapabilityBus`。
- 调用链：

```text
A 插件 / 宿主  bus.invoke(caller, "notes.search", params)
      → SidecarCapabilityHandler::invoke
      → worker: {"type":"invoke","request_id":N,"method":"notes.search","caller":"…","depth":1,"params":{…}}
      → 插件: {"type":"response","request_id":N,"ok":true,"result":{…}}
      → handler 返回 result（JSON 字符串）
```

- 超时：`request_timeout`（默认 10 s）；超时返回 `BusError::HandlerFailed`，不拖垮宿主。
- v1 旧插件不注册能力（避免向旧进程发送未知帧）。
- 停用 / 卸载 / 自动停用时一律 `unregister_plugin`。

## 5. 动态授权目录与宿主动作

### 5.1 动态授权目录

- 唯一真源仍是 `PluginsSettings::authorized_dirs`（`AppConfig::plugins`）。
- 用户通过原生选择器选目录后：
  1. `PluginCenter::authorize_picked_dir` 规范化路径、追加进配置；
  2. `PluginHost::sync_authorized_dirs` → 后端 `set_authorized_dirs`；
  3. 运行中的 v2 sidecar 收到 `{"type":"authorized_dirs_changed","authorized_dirs":[…]}`，无需重启。
- 目录未变化的插件不推送（避免每次同步制造无意义帧）。
- 旧插件（v1）只在下一次启动时通过 `MELODY_AUTHORIZED_DIRS` 看到新目录。

### 5.2 原生选择器

```text
插件 → {"type":"pick_path","request_id":7,"mode":"directory","title":"选择文档库"}
宿主 → 打开原生面板（选中即可；取消也回填）
宿主 → {"type":"host_action_result","request_id":7,"ok":true,"path":"/Users/me/Docs"}
```

- `mode = "file" | "directory"`；`title` 可选。
- 原生选择器受进程级互斥锁保护（`PATH_PICK_IN_FLIGHT` / `PathPickGuard`，插件 `PickPath` 与设置页路径选择器共用），唤起前执行 `cx.activate(true)` 置前应用窗口，避免系统面板落到主窗口后面表现为无响应。
- 在途拒绝与用户取消均返回 `host_action_result`（`ok: false`）：已有系统选择器在途时不会叠弹第二个系统面板，立即回填 `error: "已有系统文件选择面板打开，请先完成或取消它"`；用户取消面板时回填 `error: "已取消选择"`。插件侧需按 `error` 字段区分两种情况，避免将可重试的并发拒绝误判为用户取消。
- 设置页并发触发路径选择时，宿主当前采取「记录 `tracing::warn!` 并忽略本次触发」的静默防重保护（无额外弹窗或 Toast）。
- 目录选择成功后**同一次操作完成授权**（用户点选即授权），随后回填路径。
- `authorize_dir` 只接受「本次会话里用户刚选过的目录」，防止插件凭空扩大授权面。
- 插件侧读取结果：同一条 NDJSON 流里的 `host_action_result`（按 `request_id` 匹配）。

### 5.3 剪贴板与通知

- `{"type":"clipboard_write","text":"…"}` → 宿主 `cx.write_to_clipboard`，无需插件调用 `pbcopy`。文本上限 64 KiB 字符。
- `notification.action_id`（≤128 字符）：
  - 系统通知附带「打开」动作；
  - 用户点击后宿主 `activate` 窗口、切到该插件页、派发 `UiEvent::NotificationClicked { id }`；
  - 平台不支持动作时退化为普通通知（不阻塞投递）。

## 6. UI 协议原语（PL-20）

### 6.1 增量补丁

`ViewPatchOp`：`replace_node` / `append_text` / `set_widget_props` / `insert_child` / `remove_node`。

- `apply_patches` 在**克隆**上应用，末尾整树 `validate`；任何一步失败原树不变。
- **推流校验失败可见化**：sidecar 推来的 `view_replaced` 未通过 `ViewNode::validate()` 时，后端在传输层投递宿主内部 `PluginPush::ViewRejected { reason }`（非故障）；与 `view_patched` 应用失败一致，宿主保持插件 `Running`、保留上一次有效视图，并在插件页面顶部展示非破坏性 `Alert::warning`（`插件推来的视图未通过校验，正在显示上一次有效视图：{warning}`），下一次有效推流或补丁成功后自动消除。
- 可定位节点新增：**带 `id` 的 `Text`**、`CodeEditor`、`Image`。`Text` 不写 `id` 时行为与旧版完全一致。
- `AppendText` 的主文本字段新增 `CodeEditor.value`。

### 6.2 可编辑代码视图

```json
{"type":"code_editor","id":"editor","value":"…","language":"rust","read_only":false,"rows":20,"line_numbers":true}
```

- 文本上限 `MAX_CODE_EDITOR_LEN = 256 KiB` 字符（`Textarea` 仍是 16 KiB）；`rows ∈ 1..=200`。
- 只读时复用 `code-view`（行号 + 高亮）；可编辑时用等宽多行输入框 + 行号槽 + 保存按钮。
- 事件：
  - `UiEvent::CodeEditorChanged { id, value }`：去抖 180 ms / 失焦提交；
  - `UiEvent::CodeEditorSave { id, value }`：点「保存」时读取输入框当前值。

### 6.3 图片

```json
{"type":"image","id":"thumb","src":"plugin:thumbs/a.png","alt":"封面","width":320,"height":180,"fit":"cover","radius":"sm"}
```

- `src` 仅接受 `plugin:<包内相对路径>` 与 `file:<绝对路径>`。
- `plugin:` 走包目录；`file:` 必须落在插件包、配置目录或该插件的授权目录内（`canonicalize` 后比对，包内软链指向包外同样拒绝）；单文件上限 32 MiB。
- 解析失败渲染一张占位卡（写出中文原因），绝不读取未授权文件。

### 6.4 页面快捷键与右键菜单

```json
{"type":"page","shortcuts":[{"id":"clear","key":"cmd+k","label":"清屏"}],"content":{"type":"text","content":"…"}}
```

```json
{"type":"box","id":"log","context_menu":[{"id":"copy","label":"复制"}],"child":{…}}
```

- 快捷键：`Page.shortcuts`（≤24 条），写法 `cmd+k` / `ctrl+shift+p` / `alt+enter`；`cmd` 与 `ctrl` 跨平台等价；重复 id / 重复键 / 非法键在协议层拒绝。触发 → `UiEvent::Shortcut { id, key }`。
- 右键菜单：`Box.context_menu`（≤16 项，单项 label ≤128 字符），点击 → `UiEvent::ContextMenuAction { id, item_id }`。

### 6.5 文本流式更新

- `Text.id` 可选；提供后可被 `AppendText` / `ReplaceNode` 直接定位，流式日志不必整树克隆重发。
- 终端转录缓冲：宿主侧 1 MiB 环形上限；单块 ≤64 KiB。

### 6.6 本地文件拖放（`accept_drops` / `drop_target`）

插件可以让控件接收系统拖入的文件 / 目录。**默认全部关闭**，旧插件 JSON 缺字段时行为与之前完全一致。

| 节点 | 字段 | 默认 | 语义 |
| --- | --- | --- | --- |
| `Box` | `accept_drops: bool` | `false` | 容器是落点；`accept_drops = true` 时 `id` 必填 |
| `Page` | `drop_target: Option<String>` | `None` | 整页（侧栏 + 主内容区）是落点；`id` 与节点共享 id 空间 |
| `MentionInput` | `accept_drops: bool` | **`true`** | 聊天框拖文件 = 添加附件 |

```json
{"type":"box","id":"inbox","accept_drops":true,"padding":"md","child":{"type":"text","content":"把文件拖到这里"}}
```

事件：

```json
{"type":"files_dropped","target_id":"inbox","paths":["/Users/me/notes/a.md","/Users/me/assets"]}
```

- `target_id` = 接收节点的 `id`（`Page` 用 `drop_target`）。
- `paths` 由宿主规范化：`canonicalize` 后的绝对路径、去重、校验存在性、丢弃过长项；上限 `MAX_DROPPED_PATHS = 64` 条、每条 `MAX_DROPPED_PATH_LEN = 4096` 字符（路径可以含中文，因此按**字符**计，不是字节）。全部无效时**不派发**事件。
- 协议层校验：`Box` 的 `accept_drops = true` 而没有 `id` → 拒绝；`Page.drop_target` 与树内节点重名 → 拒绝（事件来源无法区分）。
- 拖拽悬停时宿主给落点加一层主题色底纹（`.bg(hover_color)`，避免 `border_1` 引起 1px 布局抖动；使用语义色，无硬编码色值）。
- **不做额外授权**：sidecar 是原生进程，本来就能读任意路径；宿主只如实转达「用户明确拖进来的东西」。WASM 插件读文件仍受 `host:fs` 与授权目录约束。

### 6.7 子窗口与独立浮窗（`open_window` / `update_window` / `close_window`）

插件可以要求宿主开**真正独立的原生窗口**，内容仍是同一棵 `ViewNode` 树。

```json
{"type":"open_window","request_id":11,"window_id":"preview","title":"预览","width":720,"height":480,"floating":true,"view":{…}}
{"type":"update_window","request_id":12,"window_id":"preview","patches":[{"op":"append_text","id":"log","delta":"…"}]}
{"type":"close_window","request_id":13,"window_id":"preview"}
```

规则：

- `window_id` 与节点 id 同一套规则（`[A-Za-z0-9._:-]`，≤128 字节；字符集为纯 ASCII，故字节数 == 字符数），**插件内唯一**。
- 单插件同时最多 **`MAX_PLUGIN_WINDOWS = 8`** 个子窗口；第 9 个 `open_window` 被拒绝。
- 尺寸裁剪到 `[240, 3840] × [160, 2160]`；非有限数（NaN / ∞）直接拒绝；缺省 `720 × 480`。
- `floating: true` → `WindowKind::Floating`（在父窗口之上），否则 `WindowKind::Normal`。
- **重复 `open_window` 同一个 `window_id` 不会弹第二个窗口**：宿主聚焦已有窗口并把它更新成新视图。
- `update_window` 必须给 `view` 或 `patches` 之一（同时给时以 `view` 为准）；补丁在克隆上应用并整树校验，失败时该窗口内容一个字节都不变。
- `title` 缺省 / 全空白时落到「插件窗口」，上限 128 字符。

应答与回填：

- 三个帧都接受可选 `request_id`。宿主把**渲染线程上的判定结果**（数量上限、窗口是否存在、视图是否合法）经 `host_action_result` 回填：`{"type":"host_action_result","request_id":11,"ok":true}` 或 `{"ok":false,"error":"…"}`。没有 `request_id` 时宿主只记日志。
- 判定必须发生在渲染线程：传输层只排队，窗口句柄只能在持有 GPUI `Window` 的地方操作。

事件上下文：

- 子窗口内的交互事件派发时带 `window_id`：`{"type":"dispatch","request_id":…,"event":{…},"settings":{…},"window_id":"preview"}`。主窗口**不出现该键**（旧插件按原样解析）。
- 用户点关闭按钮 → 宿主派发 `UiEvent::WindowClosed { window_id }`（`{"type":"window_closed","window_id":"preview"}`）。插件应把它当成「该 `window_id` 已不存在」。

生命周期：

- 插件停用、热重载、卸载、连续故障自动停用、`rescan`、应用退出（`stop_all`）都会**自动关闭该插件名下全部子窗口**，不留悬空句柄。
- 窗口登记先摘除再关窗：即使 `remove_window` 因窗口已销毁而失败，也不会留下「有登记没窗口」的幽灵条目。
- 每个子窗口有独立的控件缓存与动效状态（缓存键含 `window_id`），同一插件的两个窗口不会互相顶掉输入框焦点。

### 6.8 UI V3 既有节点与原生槽契约索引

为避免重复维护两份详细字段表，UI V3 其余**独立 `ViewNode` 节点**与 **`WidgetRegistry` 原生槽**的完整示例与事件说明统一收口在 [`PLUGIN-DEVELOPER-GUIDE.md` §8.3](./PLUGIN-DEVELOPER-GUIDE.md#83-ui-v3-组件)，此处列出类型与源码真源对照：

| 类别 | 名称 | 关键字段 / props | 回传事件 / 通信渠道 | 源码位置 |
| --- | --- | --- | --- | --- |
| `ViewNode` 节点 | `Split` | `id?`、`direction`（`horizontal`/`vertical`）、`resizable`、`ratio`（`0.05..=0.95`）、`first`、`second` | `UiEvent::SplitResized { id, ratio }` | `melody-plugin-api/src/view.rs`、`plugins/split_view.rs` |
| `ViewNode` 节点 | `Tabs` | `id`、`tabs: Vec<TabSpec>`（含 `closable`、`dirty`）、`selected?` | `UiEvent::TabSelected`、`UiEvent::TabClosed { id, tab_id }` | `melody-plugin-api/src/view.rs`、`plugins/tabs_bar.rs` |
| `ViewNode` 节点 | `VirtualList` | `id`、`stick_to_bottom`、`children`（≤2000） | 无独立滚动事件（子节点事件照常派发） | `melody-plugin-api/src/view.rs`、`plugins/virtual_list.rs` |
| `ViewNode` 节点 | `MentionInput` | `id`、`value`、`placeholder?`、`attachments`（≤16，单条 ≤512 字符）、`suggestions`（≤64）、`submit_on_enter`、`busy`、`accept_drops`（默认 `true`） | `MentionQuery` / `MentionSelected` / `ComposerSubmitted` / `ComposerCancelled` / `FilesDropped` | `melody-plugin-api/src/view.rs`、`plugins/mention_input.rs` |
| `WidgetRegistry` 槽 | `code-view` | `code`（必填，≤16 KiB）、`language?`、`path?`、`start_line?`（默认 1）、`selected?: [from, to]` | `UiEvent::WidgetEvent { event: "add_to_chat", payload: { path, from, to, language, text } }` | `plugins/widgets/code_view.rs` |
| `WidgetRegistry` 槽 | `diff-view` | `diff`（必填，unified diff 文本；协议 `Widget.props` 上限 64 KiB）、`path?`、`mode?: "unified" \| "side_by_side"` | `UiEvent::WidgetEvent { event: "resolve_hunk", payload: { hunk_index, choice } }` | `plugins/widgets/diff_view.rs` |
| `WidgetRegistry` 槽 | `terminal` | `pane_id`（必填，`<plugin_id>:<local>`）、`title?`、`cols?`（20..=400）、`rows?`（4..=200） | 经 Sidecar NDJSON `terminal_output` / `terminal_input` / `terminal_resize` 双向直连（不走 `WidgetEvent`） | `plugins/widgets/terminal.rs` |

> **边界提示**：`CodeEditor` 与 `Image` 是独立 `ViewNode` 变体（§6.2 / §6.3），不是 `WidgetRegistry` 原生槽；只有 `markdown-preview`、`code-block`、`code-view`、`diff-view`、`terminal` 五者注册在 `WidgetRegistry` 中。

## 7. 上限总表

| 项目 | 上限 | 变化 |
| --- | --- | --- |
| 包 / 解压 / 条目 / 入口 | 32 MiB / 64 MiB / 64 / 64 MiB | 沿用 |
| 清单 / settings.json / Widget.props | 256 KiB / 512 KiB / 64 KiB | 沿用 |
| `Text` / `Textarea` 文本 | 16 KiB 字符 | 沿用 |
| 代码视图文本 | 256 KiB 字符 | 新增 |
| 视图深度 / 树深度 | 32 / 16 | 沿用 |
| sidecar 单帧 | **4 MiB** | 1 MiB → 4 MiB |
| 推流队列 | **256 帧** | 64 → 256 |
| 终端单块 / 宿主转录缓冲 | 64 KiB / **1 MiB** | 缓冲 256 KiB → 1 MiB |
| 通知 title / subtitle / body / action_id | 128 / 128 / 1024 / 128 字符 | 沿用 + action_id |
| 剪贴板文本 | 64 KiB 字符 | 新增 |
| 页面快捷键 / 右键菜单 | 24 / 16 项 | 新增 |
| 拖放路径条数 / 单条长度 | **64 条 / 4096 字符** | 新增 |
| 子窗口数（每插件） | **8** | 新增 |
| 子窗口标题 | 128 字符 | 新增 |
| 子窗口尺寸 | 240–3840 × 160–2160 | 新增 |

## 8. 兼容性

- **WASM ABI 1 不变**：`melody-plugin-notes` 等旧插件的 `ViewNode` serde 标签、`Path` 设置隐式授权根、`PermissionSpec` 既有字段全部保持。
- **sidecar 协议**：宿主最高 v2、最低 v1；未发 `ready` 的旧插件按 v1 运行，收不到任何 v2-only 帧。
- **新节点 / 新字段**全部可选：`Text.id`、`Page.shortcuts`、`Box.context_menu`、`Image`、`CodeEditor` 之外的旧树逐字节可往返。
- **拖放与子窗口**：`Box.accept_drops` / `Page.drop_target` 缺省关闭，`MentionInput.accept_drops` 缺省开启（聊天框的既有语义就是「加附件」）；三个窗口帧只在插件主动发送时才有行为，`dispatch` 的 `window_id` 主窗口省略。旧插件与旧宿主互相加载都不需要改动。
- **上限只增不降**：任何旧输入在新版本里的可接受范围不小于旧版本。
- 市场索引 `runtime_tier` 缺省 `wasm`：旧索引无需改动；详情页在缺省时按 WASM 沙箱展示。

## 9. 测试地图

| 行为 | 测试 |
| --- | --- |
| sidecar 握手 / 渲染 / 推流 / 终端 / 停机 | `melody-plugin-host/tests/sidecar_backend.rs::sidecar_lifecycle_handshake_render_pushes_and_terminal` |
| 异步请求投递即返回 + 推流结局 | `async_requests_settle_through_push_events` |
| `ready` 协商 v2 / v1 回落 | `ready_handshake_negotiates_v2_and_legacy_falls_back_to_v1` |
| 重启后重新协商（v2→v1→v2，含能力注销与重注册） | `protocol_negotiation_is_reset_on_every_restart` |
| 重启时旧代际 pending / 推流不污染新进程 | `restart_isolates_previous_generation_pending_and_pushes`、`generation_tests::*` |
| 代际校验与消费原子（TOCTOU） | `generation_tests::stale_generation_cannot_take_new_generation_pending`、`stale_generation_host_action_and_fault_do_not_reach_new_generation`、`request_ids_stay_monotonic_across_restarts` |
| `dispatch_line` 的 HostAction / Fault 分支带代际 | `generation_tests::dispatch_line_drops_stale_host_action_and_fault_frames` |
| 异步启动失败按新代际交付（不会卡在 Starting） | `async_start_failure_settles_with_the_new_generation`、`repeated_async_start_failures_are_observable_by_the_host` |
| 动态授权目录实时推送（且不发给 v1） | `authorized_dirs_change_reaches_running_v2_sidecar` |
| `[[exports]]` → `invoke` → `result` | `sidecar_exports_bridge_bus_invoke` |
| 进程组整组回收 | `stop_reclaims_the_whole_process_group`（Unix） |
| `pick_path` / `clipboard_write` 往返 | `host_actions_round_trip_to_the_plugin` |
| 推流按插件隔离 | `two_sidecars_pushing_at_once_keep_their_own_queues` |
| 连续 3 次故障自动停用 | `melody-app/plugins/manager.rs::three_consecutive_faults_auto_disable_the_plugin` |
| 新节点校验 / 补丁定位 / 文本上限 | `melody-plugin-api` 的 `pl20_validation` / `pl20_tests` |
