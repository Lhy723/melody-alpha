# Melody Alpha 插件开发手册

> **面向读者**：想给 Melody Alpha 写插件的外部开发者。不需要读宿主源码，也不需要懂 GPUI。
>
> **对应实现**：宿主 ABI `ABI_VERSION = 1`，协议与 SDK 版本 `0.1.0`（仓库 `main` 分支）。
>
> **一句话模型**：默认写一个纯 Rust 的 `.wasm` 沙箱插件，返回一棵声明式视图树，由宿主负责渲染、主题、权限拦截与系统 I/O；需要终端（PTY）、常驻索引、本地端口或系统自动化时，也可声明为 Sidecar 原生可信伴生进程（见第 8 章）。

---

## 目录

1. [架构概览](#1-架构概览)
2. [五分钟快速上手](#2-五分钟快速上手)
3. [`plugin.toml` 清单规范](#3-plugintoml-清单规范)
4. [生命周期与 `Context`](#4-生命周期与-context)
5. [声明式 UI](#5-声明式-ui)
6. [宿主能力 API](#6-宿主能力-api)
7. [打包、发版与上架官方市场](#7-打包发版与上架官方市场)
8. [伴生进程与推流式 UI](#8-伴生进程与推流式-ui)
9. [进阶参考与常见坑](#9-进阶参考与常见坑)

---

## 1. 架构概览

### 1.1 四个 crate 各管什么

| crate | 角色 | 依赖边界 |
| --- | --- | --- |
| `melody-plugin-api` | **纯数据协议**：`plugin.toml` 清单、设置 Schema、权限、`ViewNode` 视图树、`UiEvent`、能力总线类型 | 只有 `serde` / `serde_json` / `toml` / `thiserror`，**零 GPUI、零 Wasmtime** |
| `melody-plugin-sdk` | **插件侧薄封装**：`Plugin` trait、`host::*` 能力封装、`ui::*` 语法糖、`export_plugin!` 导出宏 | 依赖 `melody-plugin-api` + `serde_json` |
| `melody-plugin-host` | **WASM 微内核**：Wasmtime 实例、fuel / 超时 / 内存上限、Host API 桥接、热插拔 | 依赖 `wasmtime`、`melody-plugin-api` 与 `melody-core` 的总线类型 |
| `melody-app` | **壳层与渲染器**：Icon Rail、插件页面、插件中心、主题桥接 | 依赖全部 |

你的插件只需要依赖 `melody-plugin-sdk`。SDK 已经把最常用的协议类型重新导出，一行 `use melody_plugin_sdk::*;` 就够了。

### 1.2 一次调用的完整链路

```text
宿主                                   沙箱内的 plugin.wasm
─────────────────────────────────────────────────────────────
plugin_alloc(len)          →  预留上下文缓冲，返回指针
（写入 JSON 上下文）
plugin_render(ptr, len)    →  Context::parse → 你的 Plugin::render
                           ←  返回 (ptr, len)：序列化后的 ViewNode
（复制返回值）
plugin_dealloc(ptr, len)   →  no-op（缓冲原地复用）
─────────────────────────────────────────────────────────────
渲染线程只消费 ViewNode 纯数据；插件从不接触 GPUI 或窗口句柄。
```

插件调用宿主能力时走反方向：每个能力是一个 WASM 模块（`host:kv` / `host:fs` / `host:http` / `host:notifications` / `host:bus` / `host:settings`），模块里只有一个函数 `call(req_ptr, req_len, out_ptr, out_cap) -> i32`。SDK 的 `host::*` 把这些细节全部包好，你只会看到 `Result<T, HostError>`。

### 1.3 五条设计红线

1. **纯 Rust 编译**：`cargo build --target wasm32-unknown-unknown`，`crate-type = ["cdylib"]`，一份产物同时跑 macOS 与 Windows。
2. **声明式 UI**：插件只描述结构、语义与事件 id，颜色只能来自 `ColorToken`，协议层不存在硬编码色值。
3. **对外零 `unsafe`**：SDK 里唯一一处 `unsafe` 封装在 `ffi.rs`（声明 WASM 导入无法避免），插件代码不需要、也不应该出现 `unsafe`。
4. **零 panic 契约**：SDK 把所有输入（上下文、事件、宿主响应）当作不可信数据，解析失败只降级、不 `unwrap`。你自己的 panic 会被编译成 trap，宿主只把这一个插件标成「异常」，壳层照常运行。
5. **零后台线程**：SDK 不启动线程或计时器。`wasm32-unknown-unknown` 上也没有可用的线程实现——需要「定时」就挂在用户事件或宿主能力上，别起线程。

### 1.4 沙盒的资源边界

| 维度 | 上限 | 超限后果 |
| --- | --- | --- |
| 单次调用指令配额（fuel） | `200_000_000` 条 | trap `OutOfFuel`，插件进入「异常」 |
| 单次调用墙钟预算 | `2 s` | 判定超时，插件进入「异常」 |
| 单实例线性内存 | `256 MiB` | 内存分配失败 / 实例受限 |
| 调用上下文 JSON | `512 KiB` | 调用被拒绝 |
| 插件返回值 | `1 MiB` | 调用被拒绝 |
| 视图树嵌套深度 | `32` 层 | 视图校验失败，插件进入「异常」 |

「异常」（`Faulted`）只影响当前插件：宿主会注销它导出的能力、显示错误占位视图，并在插件中心提供「重新加载」。

### 1.5 插件包的形状

```text
<config_root>/plugins/<plugin-id>/
├── plugin.toml          # 清单：id / 入口 / 权限 / 设置 / 导出能力
├── plugin.wasm          # 你的产物（入口文件名由 entry 指定，默认 plugin.wasm）
├── assets/…             # 可选：自定义图标、模板等资源
└── settings.json        # 宿主写入的用户设置；插件包不要打包它
```

`<config_root>` 的解析顺序（与宿主一致）：

| 优先级 | 来源 |
| --- | --- |
| 1 | 环境变量 `MELODY_CONFIG_DIR` |
| 2 | macOS：`~/Library/Application Support/melody-alpha` |
| 3 | Windows：`%APPDATA%\Melody\melody-alpha\config` |
| 4 | Linux：`~/.config/melody-alpha` |

宿主扫描 `<config_root>/plugins/*/plugin.toml`，**已安装插件默认禁用**，必须由用户在「插件中心 → 已安装」里显式启用。

---

## 2. 五分钟快速上手

目标：写一个带设置项、按钮、`host:kv` 持久化的最小插件，装进本机宿主并看到界面。

### 2.1 目录结构

插件是**独立仓库**，不要放进宿主 workspace（宿主的 `plugins/` 目录是另一回事）：

```text
melody-plugin-hello/
├── Cargo.toml
├── plugin.toml
└── src/
    └── lib.rs
```

### 2.2 `Cargo.toml`

```toml
[package]
name = "melody-plugin-hello"
version = "0.1.0"
edition = "2021"
rust-version = "1.99"
publish = false

[lib]
# 插件产物必须是 cdylib：只有它才会导出 plugin_* 符号与线性内存。
crate-type = ["cdylib"]

[dependencies]
# 宿主仓库尚未发布到 crates.io，直接依赖 git 的 main 分支。
# 需要可复现构建时，把 branch 换成 rev = "<commit>"。
melody-plugin-sdk = { git = "https://github.com/Lhy723/melody-alpha.git", branch = "main" }

# 与宿主插件工作区同一套守卫：插件里不允许 unsafe，也不允许 unwrap/expect。
[lints.rust]
unsafe_code = "forbid"

[lints.clippy]
unwrap_used = "deny"
expect_used = "deny"

# 产物随插件包分发给用户：opt-level "s" 在体积与解析速度之间取平衡。
[profile.release]
opt-level = "s"
lto = true
codegen-units = 1
panic = "abort"
```

### 2.3 `plugin.toml`

```toml
id = "melody.hello"
name = "问候卡片"
version = "0.1.0"
description = "最小可运行的 Melody Alpha 示例插件：问候卡片 + 点击计数"
entry = "plugin.wasm"

[navigation]
icon = "sparkles"
label = "问候"
order = 100

[permissions]
fs_read = false
fs_write = false
http_domains = []
kv = true
notifications = false
process_exec = false
bus_invoke = []

[[settings]]
type = "text"
key = "greeting"
label = "问候语"
description = "显示在卡片标题里的第一个词"
default = "你好"

[[settings]]
type = "text"
key = "name"
label = "称呼"
default = "世界"

[[settings]]
type = "bool"
key = "show_tips"
label = "显示提示卡片"
description = "关掉后主内容区少一张卡片"
default = true
```

### 2.4 `src/lib.rs`

```rust
//! 一个最小但完整的 Melody Alpha 插件：问候卡片 + 点击计数。

use melody_plugin_sdk::{export_plugin, host, ui, ColorToken, Context, Plugin, UiEvent, ViewNode};

/// 插件状态：宿主在 `plugin_start` 时用 `Default` 建立，之后在事件之间保持。
#[derive(Default)]
struct HelloPlugin {
    /// 点击次数（持久化在宿主 `host:kv`）。
    count: u32,
    /// 最近一次操作的反馈文案。
    status: Option<String>,
}

impl Plugin for HelloPlugin {
    fn on_start(&mut self, _context: &Context) {
        // 读取失败（首次运行 / 权限未授予）时保持默认值，不 panic。
        if let Ok(Some(saved)) = host::kv::get("count") {
            self.count = saved.parse().unwrap_or(0);
        }
    }

    fn render(&mut self, context: &Context) -> ViewNode {
        let greeting = context.setting_text("greeting");
        let name = context.setting_text("name");
        let mut content = vec![
            ui::heading(format!("{greeting}，{name}")),
            ui::muted("这是纯 Rust 写的 WASM 插件，界面由声明式 ViewNode 描述。"),
            ui::divider(),
            ui::hstack(vec![
                ui::primary_button("hello.greet", "打个招呼"),
                ui::badge(format!("已点击 {} 次", self.count), ColorToken::Primary),
            ]),
        ];
        if context.setting_bool("show_tips") {
            content.push(ui::card(
                "小提示",
                ui::markdown_preview(
                    "hello.tips",
                    "设置项由 `plugin.toml` 的 `[[settings]]` 声明，宿主会自动渲染设置页。",
                ),
            ));
        }
        if let Some(status) = &self.status {
            content.push(ui::muted(status));
        }
        ui::page(
            Some(ui::vstack(vec![
                ui::section("快速上手"),
                ui::muted("左侧这块区域完全由插件渲染。"),
            ])),
            ui::scroll(ui::vstack(content)),
        )
    }

    fn dispatch(&mut self, context: &Context, event: &UiEvent) -> Option<ViewNode> {
        match event {
            UiEvent::ButtonClick { id } if id == "hello.greet" => {
                self.count = self.count.saturating_add(1);
                // 写失败只降级成提示，不影响界面。
                self.status = Some(match host::kv::set("count", &self.count.to_string()) {
                    Ok(()) => format!("宿主记住了第 {} 次点击", self.count),
                    Err(error) => format!("计数未能保存：{error}"),
                });
                Some(self.render(context))
            }
            _ => None,
        }
    }
}

export_plugin!(HelloPlugin);
```

### 2.5 编译

```bash
# 只需一次：安装 WASM 目标
rustup target add wasm32-unknown-unknown

cargo build --release --target wasm32-unknown-unknown
```

产物路径：`target/wasm32-unknown-unknown/release/melody_plugin_hello.wasm`（crate 名里的 `-` 会变成 `_`）。

插件工作区自己的质量门（与宿主 CI 同一套）：

```bash
cargo fmt --check
cargo clippy --target wasm32-unknown-unknown -- -D warnings
cargo test
```

### 2.6 安装与本地调试

```bash
# macOS（Windows 换成 %APPDATA%\Melody\melody-alpha\config，Linux 换成 ~/.config/melody-alpha）
CONFIG_DIR="$HOME/Library/Application Support/melody-alpha"
mkdir -p "$CONFIG_DIR/plugins/melody.hello"
cp plugin.toml "$CONFIG_DIR/plugins/melody.hello/"
cp target/wasm32-unknown-unknown/release/melody_plugin_hello.wasm \
   "$CONFIG_DIR/plugins/melody.hello/plugin.wasm"
```

然后在宿主里：

1. 打开「插件中心 → 已安装」，点「重新扫描」；
2. 打开卡片的开关启用插件，Icon Rail 顶部就会出现「问候」；
3. 点「打开」进入插件页面；点「设置」跳转到宿主自动生成的设置子页。

**热加载循环**：改代码 → `cargo build --release --target wasm32-unknown-unknown` → 覆盖 `plugin.wasm` → 插件中心点「重新加载」。宿主会停用旧实例、重新读取清单与设置、再启动新实例；`plugin_start` 会重新执行，内存状态归零，但 `settings.json` 与 `host:kv` 数据保留。

> 也可以直接把插件装到 `MELODY_CONFIG_DIR` 指向的临时目录，用 `MELODY_CONFIG_DIR=/tmp/melody-dev` 启动宿主，避免污染日常配置。

### 2.7 自检清单

- [ ] `cargo clippy --target wasm32-unknown-unknown -- -D warnings` 通过（没有 `unwrap` / `expect`）。
- [ ] `plugin.toml` 的 `id` 与目录名一致。
- [ ] `entry` 指向的文件真实存在且非空。
- [ ] 视图里所有交互 id 都是 ASCII、全局唯一。
- [ ] 用到的每个宿主能力都在 `[permissions]` 里声明了。

---

## 3. `plugin.toml` 清单规范

清单是插件与宿主之间**唯一可信的静态契约**：`id` / `entry` 决定文件布局，`permissions` 决定能力边界，`exports` 决定能力总线上的工具，`settings` 决定设置页。任何字段不合法，整个插件包都会被拒绝发现。

### 3.1 顶层字段

| 字段 | 必填 | 默认 | 约束 |
| --- | --- | --- | --- |
| `id` | 是 | — | 插件唯一 id，同时是 `plugins/<id>/` 目录名，规则见 3.2 |
| `name` | 是 | — | 展示名，1–128 字符 |
| `version` | 否 | `0.1.0` | `MAJOR.MINOR[.PATCH]`，见 3.2 |
| `description` | 否 | 空 | 一句话描述，≤ 4096 字符 |
| `entry` | 否 | `plugin.wasm` | 包内安全相对路径，≤ 512 字节；Sidecar 档中作为当前平台未命中 `[sidecar_entries]` 时的回退入口 |
| `runtime_tier` | 否 | `wasm` | 运行时档位：`wasm`（进程内沙箱）或 `sidecar`（包内原生可信伴生进程，见 8.1） |
| `sidecar_entries` | Sidecar 必填（市场） | `{}` | 旁路进程入口表：逻辑名（`[a-z0-9_-]+`，≤ 64 字节，首尾非 `-`/`_`）→ 包内安全相对路径，见 8.1 |
| `navigation` | 是* | — | Icon Rail 挂载信息；省略时 `label` 为空，校验不通过 |
| `permissions` | 否 | 全部关闭 | 权限声明，见 3.4 |
| `exports` | 否 | `[]` | 导出能力（`[[exports]]`），见 3.6 |
| `settings` | 否 | `[]` | 设置项（`[[settings]]`），见 3.5 |

清单文件本身不得超过 **256 KiB**。

### 3.2 `id` 与版本号

`id` 的规则由宿主 `is_valid_plugin_id` 定义（它同时承担路径安全职责，所以不可能包含路径分隔符）：

- 长度 1–64；
- 首尾必须是小写字母或数字；
- 只含小写字母、数字与 `.` `-` `_`；
- 不允许出现 `..`。

官方插件市场比宿主更严格：**长度 3–64，且不允许下划线**。如果你打算上架，直接按市场规则起名，例如 `melody.notes`、`com.example.hello`。

版本号只接受 `MAJOR.MINOR[.PATCH]`：

- 2–3 段，每段 1–6 位纯数字；
- 可带 `-pre` 或 `+build` 后缀；
- 总长 ≤ 64。

会被拒绝的写法：`1`、`1.`、`1.a`、`v1.0`、`1.0.0.0`、空串。

### 3.3 `[navigation]`

```toml
[navigation]
icon = "book-open"
label = "文档库"
order = 100
```

| 字段 | 必填 | 默认 | 约束 |
| --- | --- | --- | --- |
| `icon` | 否 | `puzzle` | 内置语义名，或包内 `.svg` / `.png` 相对路径 |
| `label` | 是 | 空 | 1–64 字符；显示在 Icon Rail 与插件中心 |
| `order` | 否 | `100` | `0..=10_000`，越小越靠上 |

**内置语义图标**：映射到 `gpui-kit` 图标集，只允许小写字母、数字与 `-`，最长 64 字符。宿主 `icon_for_name` 已基于 `IconName::ALL` 自动按 `kebab_case` 映射宿主内置的 Lucide 图标集（随 `gpui-kit` 版本固定，当前 1830 项，例如 `refresh-cw`、`package-plus`、`archive-restore`），并在其上叠加 43 条内置别名（27 条既有历史兼容别名，含 `terminal` → `SquareTerminal`、`notebook` → `NotebookPen` 等；`history` → `RotateCcwClock`、`trash-2` → `Trash`；以及 14 条数字/大写分段补全，如 `grid-2x2`、`grid-3x3`、`arrow-down-0-1`、`arrow-down-a-z` 等）。常用值：`puzzle`、`book-open`、`sparkles`、`code`、`terminal`、`file-text`、`folder`；较新版 Lucide 独有名称或未命中的图标名仍会回退 `puzzle`（`IconName::Puzzle`）并记录去重 warning（进程内去重总量封顶 64，避免刷屏）。

**包内自定义图标**：写以 `.svg` / `.png` 结尾的相对路径，例如 `assets/icon.svg`：

| 约束 | 说明 |
| --- | --- |
| 路径 | 必须通过包内安全相对路径校验（拒绝 `..`、绝对路径、反斜杠、空段） |
| 位置 | 文件必须真实落在插件包目录内，且不是符号链接 |
| 体积 | ≤ 128 KiB |
| 格式 | `.svg` 按主题色单色着色；`.png` 保留原色、等比缩放 |
| 回退 | 文件缺失 / 为空 / 超限 / 越界时只记 warning，自动回退内置图标，**不阻断加载** |

> 注意：路径写法非法（如 `../icon.svg`、`/etc/icon.svg`）会让整份清单校验失败；只有「写法合法但文件有问题」才会静默回退。

### 3.4 `[permissions]`：十一项能力声明

`[permissions]` 对应协议层的 `PermissionSpec`（`crates/melody-plugin-api/src/permission.rs`），共 **11 项**。所有权限**默认关闭**（最小权限原则），插件必须显式声明，用户在启用或安装插件时会在插件中心与市场详情页看到权限徽章。

> **WASM 沙箱拦截 vs Sidecar 能力声明（关键语义区别）**：
> - **WASM 档（`runtime_tier = "wasm"`，默认）**：插件运行在 Wasmtime 沙箱内，宿主在能力入口**逐项拦截**（界面展示 `WASM_SANDBOX_TEXT`：「WASM 沙箱内运行：文件、网络与命令权限由宿主逐项拦截。」）。未声明的权限在调用对应 `host:*` 模块时直接返回 `permission_denied`；目前宿主尚无执行入口的 5 项系统级权限（`process_exec` / `pty` / `background_daemon` / `local_server` / `os_automation`）在 WASM 档请保持 `false`。
> - **Sidecar 档（`runtime_tier = "sidecar"`）**：插件以**原生可信进程**运行在本机用户权限下，**不受 WASM 权限沙箱限制**（界面展示 `SIDECAR_TRUST_TEXT`：「原生可信进程，运行于本机用户权限，不受 WASM 权限沙箱限制。下方能力声明是运行提示，不是宿主沙箱的拦截项。」）。插件中心与市场详情页将权限区改称 **「能力声明（原生进程）」**：这里的 11 项配置用于如实告知用户能力需求，并作为官方市场人工提权审批的依据，而非宿主沙箱拦截项。

| 键 | 类型 | 默认 | 含义 | WASM 档状态 | Sidecar 档语义 |
| --- | --- | --- | --- | --- | --- |
| `fs_read` | bool | `false` | 读取用户授权目录内的文件 | ✅ 宿主 `host:fs` 逐项拦截 | 能力声明（原生进程自行访问） |
| `fs_write` | bool | `false` | 写入用户授权目录内的文件 | ✅ 宿主 `host:fs` 逐项拦截 | 能力声明（高危提示） |
| `http_domains` | string[] | `[]` | HTTP 域名白名单 | ✅ 宿主 `host:http` 逐项拦截；SDK 暂无便捷封装（见 6.7） | 能力声明（高危提示） |
| `kv` | bool | `false` | 按插件隔离的键值存储 | ✅ 宿主 `host:kv` 逐项拦截 | 能力声明 |
| `notifications` | bool | `false` | 发送系统通知 | ✅ 宿主 `host:notifications` 逐项拦截 | 能力声明（通过 `notification` 帧投递） |
| `process_exec` | bool | `false` | 执行受控子进程 | ⚠️ 仅声明与徽章展示，宿主无 `host:process` 入口 | 能力声明（高危提示） |
| `pty` | bool | `false` | 申请伪终端（交互式 shell / REPL） | ⚠️ 仅声明与徽章展示，WASM 沙箱不提供执行入口 | 能力声明（高危提示；配合 `terminal` 原生槽） |
| `background_daemon` | bool | `false` | 注册开机自启的后台守护进程 | ⚠️ 仅声明与徽章展示，WASM 沙箱不提供执行入口 | 能力声明（高危提示） |
| `local_server` | bool | `false` | 监听本地端口（HTTP / WebSocket 服务） | ⚠️ 仅声明与徽章展示，WASM 沙箱不提供执行入口 | 能力声明（高危提示） |
| `os_automation` | bool | `false` | 通过宿主驱动系统自动化（AppleScript / 无障碍接口等） | ⚠️ 仅声明与徽章展示，WASM 沙箱不提供执行入口 | 能力声明（高危提示） |
| `bus_invoke` | string[] | `[]` | 允许通过能力总线调用的其他插件能力 | ✅ 宿主 `host:bus` 逐项拦截 | 能力声明（总线调用白名单） |

`http_domains` 只接受裸域名（可带端口）与 `*.` 前缀通配：

```toml
http_domains = ["api.example.com", "*.example.com", "localhost:8080"]
```

拒绝的写法：`https://example.com`（带协议）、`example.com/path`（带路径）、`bad host.com`（含空格）、`example..com`。数量上限 64。

`bus_invoke` 支持四种写法：

| 写法 | 含义 |
| --- | --- |
| `"*"` | 调用任意插件的任意能力 |
| `"melody.notes"` | 调用该插件的全部能力 |
| `"melody.notes::notes.search"` | 只允许一个具体能力 |
| `"melody.notes::*"` | 显式表达「该插件全部能力」 |

数量上限 64。宿主自身（调用方 `@host`）不受白名单约束。

### 3.5 `[[settings]]`：让宿主替你渲染设置页

每个 `[[settings]]` 项都会出现在「设置 → 插件 → <插件名>」子页里；宿主负责渲染、校验、原子落盘到 `<config_root>/plugins/<id>/settings.json`，并在变更后调用 `Plugin::on_settings_changed` 推送新快照。

六种类型：

| `type` | 字段 | 说明 |
| --- | --- | --- |
| `bool` | `default: bool` | 开关 |
| `text` | `default: string` | 单行文本，≤ 4096 字节 |
| `secret` | `default: string` | 掩码文本（API Key），≤ 8192 字节 |
| `select` | `options: [{ value, label }]`、`default?: string` | 下拉选择；1–64 个选项，`value` 唯一且 ≤ 128 字符；缺省默认取第一个选项 |
| `path` | `directory: bool`、`default: string` | 本机绝对路径；**同时自动成为 `host:fs` 的授权根** |
| `number` | `min`、`max`、`step`、`default?` | 数值滑块；要求有限且 `min < max`、`step > 0`，默认值必须落在区间内 |

公共字段：`key`（必填，小写字母/数字开头，只含 `[a-z0-9._-]`，≤ 64，不允许出现 `..` 且不能以 `.` 结尾）、`label`（必填，≤ 128 字符）、`description`（可选，≤ 1024 字符）。整份清单最多 64 个设置项，`key` 不能重复。

**`path` 是唯一有副作用类型**：

```toml
[[settings]]
type = "path"
key = "root"
label = "文档目录"
directory = true
default = ""
```

- `directory = true` 只能选目录，`false` 可选文件；
- `default` 必须是绝对路径或空串，且不能含 `..`；
- 用户选定后，宿主的 `path_setting_roots` 会把它写进 `AppConfig::plugins.authorized_dirs`，`host:fs` 随之把该目录视为授权根；
- 一个插件可以声明多个 `path` 设置项，对应多个授权根，顺序由宿主决定 —— 所以**不要写死 `root = 0`**，用 `host::fs::root_index`（见 6.2）。

### 3.6 `[[exports]]`：把能力挂到总线上

```toml
[[exports]]
method = "notes.search"
title = "搜索文档"
description = "按关键词搜索文件名与正文内容，返回命中片段"
input_schema = { type = "object", properties = { query = { type = "string" } } }
```

| 字段 | 必填 | 约束 |
| --- | --- | --- |
| `method` | 是 | `<段>(.<段>)*`，每段 1–64、总长 ≤ 128；段内只允许小写字母、数字、`_`、`-`，且不能以 `-` 开头或结尾 |
| `title` | 是 | 1–128 字符，展示给用户与大模型 |
| `description` | 否 | ≤ 4096 字符 |
| `input_schema` | 否 | 必须是 JSON 对象 |

- 最多 256 个导出能力，`method` 不能重复；
- 总线上的全名是 `<plugin_id>::<method>`；
- 旧写法 `[[capabilities]]` 仍然兼容（是 `exports` 的别名），新插件请用 `[[exports]]`。

声明之后，别人就能通过 `host::bus::list_capabilities()` 发现它、用 `host::bus::invoke()` 调用它；调用会落到你的 `Plugin::invoke`。

---

## 4. 生命周期与 `Context`

### 4.1 `Plugin` trait

```rust
pub trait Plugin: 'static {
    fn on_start(&mut self, context: &Context) {}
    fn render(&mut self, context: &Context) -> ViewNode;
    fn dispatch(&mut self, context: &Context, event: &UiEvent) -> Option<ViewNode> { None }
    fn on_settings_changed(&mut self, context: &Context) -> Option<ViewNode> { None }
    fn invoke(&mut self, context: &Context, method: &str, params: &Value)
        -> Result<Value, CapabilityError> { Err(CapabilityError::unknown_method(method)) }
    fn on_stop(&mut self) {}
}
```

| 宿主调用 | trait 方法 | 触发时机 | 返回 |
| --- | --- | --- | --- |
| `plugin_start` | `on_start` | 实例创建后第一次调用；热重载后会重新执行 | 无 |
| `plugin_render` | `render` | 插件启动 / 热重载时（每个实例至少一次） | **必填**的视图树 |
| `plugin_dispatch` | `dispatch` | 用户与你的界面交互 | `Some(新视图)` 立即替换；`None` 表示视图不变 |
| `plugin_settings_changed` | `on_settings_changed` | 宿主**已原子落盘**设置后推送 | 同上 |
| `plugin_invoke` | `invoke` | 宿主或其他插件经能力总线调用 | JSON 或 `CapabilityError` |
| `plugin_stop` | `on_stop` | 停用 / 卸载 / 热重载前 | 无 |

插件类型需要实现 `Default`：它是初始状态，也是热重载后重新 `on_start` 的起点（`Default` 不是 supertrait，但 `export_plugin!` 内部依赖它）。

### 4.2 `Context`

每次调用都带一份 JSON 信封：

```json
{
  "version": 1,
  "plugin_id": "melody.notes",
  "kind": "dispatch",
  "settings": { "root": "/Users/me/notes" },
  "payload": { "event": { "type": "button_click", "id": "notes.create" } }
}
```

`Context` 提供的读取方法：

| 方法 | 返回 | 说明 |
| --- | --- | --- |
| `context.plugin_id` | `String` | 插件 id |
| `context.kind` | `String` | `start` / `render` / `dispatch` / `settings_changed` / `invoke` |
| `context.settings` | `SettingsValues` | 已按 Schema 归一化的设置快照 |
| `context.setting_text(key)` | `String` | `text` / `secret` / `select` / `path`；缺失返回空串 |
| `context.setting_bool(key)` | `bool` | `bool`；缺失返回 `false` |
| `context.setting_number(key)` | `Option<f64>` | `number` |
| `context.event()` | `Option<UiEvent>` | 解析 `dispatch` 事件；非法返回 `None` |
| `context.method()` | `&str` | `invoke` 的方法名 |
| `context.params()` | `&Value` | `invoke` 的参数 |
| `context.caller()` | `&str` | 调用方插件 id；宿主调用时是 `@host` |

`Context::parse` 对缺字段、非法 JSON 一律降级，不会 panic —— 但这也意味着**不要假设设置项一定存在**，缺失时给默认值。

### 4.3 状态与失败隔离

- 状态放在插件结构体里，宿主保证同一实例的调用是串行的；不要用全局可变状态（`thread_local!` 在 WASM 里也只有一个实例，热重载会丢弃）。
- 任何 `panic!` / 越界 / `unwrap` 触发都会变成 trap，插件进入「异常」，UI 显示错误占位，用户可点「重新加载」恢复。
- 能力调用失败（没权限、路径被拒）**不会**让插件进入「异常」：`host::*` 返回 `Err(HostError)`，你自己决定是提示还是降级。
- 视图非法（重复 id、超深、数值越界）会让插件进入「异常」，所以 `ui::*` 之外的直接构造要格外小心。

### 4.4 `invoke` 的跨插件契约

```rust
fn invoke(
    &mut self,
    _context: &Context,
    method: &str,
    params: &serde_json::Value,
) -> Result<serde_json::Value, CapabilityError> {
    match method {
        "hello.echo" => Ok(serde_json::json!({ "echo": params.get("text") })),
        other => Err(CapabilityError::bad_params(format!("不支持 {other}"))),
    }
}
```

约定：

- 成功返回任意 JSON；
- 失败返回 `CapabilityError`，SDK 序列化成 `{"ok":false,"code":"…","error":"…"}`；
- 调用方用 `host::bus::invoke` 时会自动把这个形状提升成 `Err(HostError)`，不需要自己检查 `ok`；
- `method` 必须与 `[[exports]]` 声明一致，否则对方根本无法在总线上发现你。

内置错误构造器：`CapabilityError::new(code, message)`、`unknown_method(method)`、`bad_params(message)`、`from_host(&HostError)`（保留宿主错误码）。

---

## 5. 声明式 UI

### 5.1 布局所有权：`ui::page`

```rust
ui::page(Some(sidebar), content)   // 左侧中间侧栏由插件渲染，右侧主卡片也是你的
ui::page(None, content)            // 宿主隐藏中间侧栏，主内容区铺满 Icon Rail 右侧
```

```text
┌──────┬───────────────────┬──────────────────────────────┐
│ Icon │  插件侧栏          │  主内容区（不透明圆角卡片）    │
│ Rail │  （毛玻璃、可折叠） │                              │
│      │  sidebar           │  content                     │
└──────┴───────────────────┴──────────────────────────────┘
```

规则：

- `Page` **只能作为根节点**出现，侧栏里不能再套 `Page`；
- 侧栏与主内容区**共享同一份节点 id 集合**，跨区域重复 id 会被协议拒绝；
- 侧栏宽度、折叠、毛玻璃由宿主负责，插件不要自己画侧栏背景。

### 5.2 组件速查

`melody_plugin_sdk::ui` 里的便捷构造器（全部返回 `ViewNode`，本质是语法糖）：

| 函数 | 产物 | 说明 |
| --- | --- | --- |
| `ui::text(s)` | `Text` | 正文（`foreground` / `base`） |
| `ui::muted(s)` | `Text` | 次要说明（`muted` / `sm`） |
| `ui::error_text(s)` | `Text` | 错误提示（`danger` / `sm`） |
| `ui::heading(s)` | `Text` | 页面标题（`title` / `semibold`） |
| `ui::section(s)` | `Text` | 章节标题（`lg` / `medium`） |
| `ui::vstack(children)` | `VStack` | 纵向堆叠，间距 12pt，拉伸对齐 |
| `ui::vstack_tight(children)` | `VStack` | 纵向堆叠，间距 8pt |
| `ui::hstack(children)` | `HStack` | 横向堆叠，间距 8pt，居中 |
| `ui::scroll(child)` | `Scroll` | 可滚动容器 |
| `ui::card(title, child)` | `Card` | 带标题卡片 |
| `ui::panel(child)` | `Card` | 无标题卡片 |
| `ui::divider()` | `Divider` | 分割线 |
| `ui::button(id, label)` | `Button` | 次要按钮 |
| `ui::primary_button(id, label)` | `Button` | 主按钮 |
| `ui::ghost_button(id, label)` | `Button` | 幽灵按钮 |
| `ui::input(id, value, label, placeholder)` | `Input` | 单行输入框 |
| `ui::page(sidebar, content)` | `Page` | 页面布局（仅根节点） |
| `ui::page_with_shortcuts(sidebar, shortcuts, content)` | `Page` | 页面布局 + 页面级快捷键（≤ 24 条） |
| `ui::page_with_drops(drop_target, sidebar, content)` | `Page` | 整页接收本地文件拖放（回传 `FilesDropped`） |
| `ui::split(direction, ratio, first, second)` | `Split` | 固定分栏（`ratio` 在 `0.05..=0.95`） |
| `ui::split_resizable(id, direction, ratio, first, second)` | `Split` | 可拖拽分栏（拖完回传 `SplitResized`） |
| `ui::context_menu_box(id, menu, padding, radius, child)` | `Box` | 带右键菜单的容器（≤ 16 项，点击回传 `ContextMenuAction`） |
| `ui::drop_box(id, padding, radius, child)` | `Box` | 接收本地文件拖放的容器（`accept_drops = true`，回传 `FilesDropped`） |
| `ui::code_editor(id, value, language, read_only)` | `CodeEditor` | 可编辑代码视图（默认 `rows = 12`、`line_numbers = true`，上限 256 KiB 字符） |
| `ui::image(src, alt)` | `Image` | 本地图片（`src` 仅接受 `plugin:` / `file:` 前缀） |
| `ui::mention_input(id, value, placeholder, attachments, suggestions, submit_on_enter, busy)` | `MentionInput` | `@` 提及输入框（默认 `accept_drops = true`） |
| `ui::virtual_list(id, stick_to_bottom, children)` | `VirtualList` | 虚拟列表（≤ 2000 个子节点） |
| `ui::tab(id, label, badge)` / `ui::closable_tab(id, label, badge, closable, dirty)` | `TabSpec` | 标签项（支持关闭按钮与未保存圆点） |
| `ui::tabs(id, tabs, selected)` | `Tabs` | 标签页容器 |
| `ui::tree(id, nodes, selected)` | `Tree` | 树；`selected: Option<String>` |
| `ui::tree_node(id, label, icon, expanded, children)` | `TreeNode` | 树节点 |
| `ui::list(id, items)` | `List` | 列表 |
| `ui::item(id, title, subtitle, icon)` | `ListItem` | 列表项 |
| `ui::badge(label, tone)` | `Badge` | 角标 |
| `ui::progress(value, label)` | `Progress` | 进度条（`0.0..=1.0`） |
| `ui::empty(title, description)` | `Empty` | 空状态 |
| `ui::markdown_preview(id, markdown)` | `Widget` | 宿主原生 Markdown 预览 |
| `ui::code_block(id, code, language)` | `Widget` | 宿主原生代码块 |
| `ui::canvas(id, width, height, commands)` | `Canvas` | GPU 矢量画布 |

> 另见 §5.12 的 V2 构造器一览（`spacer` / `grid` / `container` / `clickable_box` / `icon_button` / `checkbox` / `select` / `slider` / `breadcrumb` / `alert` / `avatar` / `skeleton` / `table` / `accordion` / `pagination` / `modal` / `transition` / `presence`），以及 `ViewNode::text_with_id(id, content)`（带可选 `id` 的纯文本节点，可被 `ViewPatchOp` 增量补丁直接定位）。

没有便捷构造器或需要自定义扩展字段（如 `Text.id`、`Page.shortcuts` + `Page.drop_target` 组合、`Box.background` / `border` / `max_width` / `context_menu` / `accept_drops`、`CodeEditor.rows` / `line_numbers`、`Image.width` / `height` / `fit` / `radius`）时，直接构造 `ViewNode`：

```rust
// 可拖拽左右分栏（首侧占比 0.05..=0.95）；不需要自定义时可用 ui::split / ui::split_resizable
ViewNode::Split {
    id: Some("notes.split".into()),
    direction: SplitDirection::Horizontal,
    resizable: true,
    first: Box::new(ui::text("左")),
    second: Box::new(ui::text("右")),
    ratio: 0.32,
}

// 多行输入框（rows 1..=64）
ViewNode::Textarea {
    id: "notes.editor".into(),
    value: self.editor.clone(),
    label: None,
    placeholder: Some("写点什么".into()),
    rows: 12,
}

// 开关
ViewNode::Switch {
    id: "notes.graph".into(),
    label: "显示关联图".into(),
    value: self.show_graph,
    description: None,
}

// 语义图标（size 在 (0, 512] 内）
ViewNode::Icon {
    name: "file-text".into(),
    size: 16.0,
    tone: ColorToken::Muted,
}
```

> `TabSpec`、`SplitDirection`、`ViewSelectOption` 等常用类型已从 `melody_plugin_sdk` 根部直接再导出；如需直接构造 `ShortcutSpec`、`ContextMenuItem` 或 `ImageFit`，额外添加 `melody-plugin-api` 依赖并从 `melody_plugin_api` 导入即可。

### 5.3 事件

宿主只回传「节点 id + 语义值」，不暴露任何 GPUI 类型。下表列出基础与 UI V3 / PL-20 事件（V2 表单/导航事件另见 §5.11）：

| 事件 | 触发节点 / 来源 | 字段 |
| --- | --- | --- |
| `ButtonClick` | `Button` | `id` |
| `InputChanged` | `Input` | `id`、`value`（≤ 1 MiB） |
| `TextareaChanged` | `Textarea` | `id`、`value`（≤ 1 MiB） |
| `SwitchToggled` | `Switch` | `id`、`value` |
| `TabSelected` | `Tabs` | `id`、`tab_id` |
| `TabClosed` | `Tabs`（`closable = true`） | `id`、`tab_id` |
| `ListItemSelected` | `List` | `id`、`item_id` |
| `TreeNodeToggled` | `Tree` | `id`、`node_id`、`expanded` |
| `TreeNodeSelected` | `Tree`（叶子） | `id`、`node_id` |
| `SplitResized` | `Split`（`resizable = true`） | `id`、`ratio: f32`（`0.0..=1.0`） |
| `MentionQuery` | `MentionInput` | `id`、`trigger`（≤ 32 字符）、`query`（≤ 1024 字符） |
| `MentionSelected` | `MentionInput` | `id`、`value`（≤ 1024 字符） |
| `ComposerSubmitted` | `MentionInput` | `id`、`value`（≤ 1 MiB） |
| `ComposerCancelled` | `MentionInput` | `id` |
| `CodeEditorChanged` | `CodeEditor`（去抖 / 失焦） | `id`、`value`（≤ 256 KiB 字符） |
| `CodeEditorSave` | `CodeEditor`（回车 / 保存动作） | `id`、`value`（≤ 256 KiB 字符） |
| `Shortcut` | `Page.shortcuts` | `id`、`key`（如 `cmd+k`） |
| `ContextMenuAction` | `Box.context_menu` | `id`、`item_id` |
| `NotificationClicked` | 系统通知点击（带 `action_id`） | `id`（即通知的 `action_id`） |
| `FilesDropped` | 开启拖放的 `Box` / `Page` / `MentionInput` | `target_id`、`paths`（1–64 条，单条 ≤ 4096 字符） |
| `WindowClosed` | 插件子窗口被用户关闭 | `window_id`（同节点 id 规则，≤ 128 字节） |
| `CanvasClick` | `Canvas` | `id`、`hit_id: Option<String>` |
| `WidgetEvent` | `Widget` | `id`、`kind`（≤ 64 字节）、`event`（≤ 128 字节）、`payload`（≤ 64 KiB） |

**节点 id 规则**（违反会让整个视图校验失败）：

- 非空，≤ 128 字节；
- 只允许 ASCII 字母、数字与 `-` `_` `.` `:`；
- 在同一棵视图树里唯一（侧栏与主内容区共用 id 空间）。

中文标题、文件路径这类内容请放在 `label` / `value` 里，**不要塞进 id**。需要把 id 映射回真实路径时，像示例插件那样在 `render` 里重建一张 `id → 路径` 表。

常见写法：

```rust
fn dispatch(&mut self, context: &Context, event: &UiEvent) -> Option<ViewNode> {
    match event {
        UiEvent::InputChanged { id, value } if id == "notes.query" => {
            self.query = value.clone();
            Some(self.render(context))
        }
        UiEvent::TreeNodeSelected { id, node_id } if id == "notes.tree" => {
            self.selected = Some(node_id.clone());
            Some(self.render(context))
        }
        UiEvent::ButtonClick { id } if id == "notes.save" => {
            self.save(context);
            Some(self.render(context))
        }
        _ => None,
    }
}
```

### 5.4 原生高阶槽（Widget）

Widget 让宿主用自己的原生组件渲染，插件只传 `kind` + `props`：

| `kind` | 必填 props | 可选 props | 说明 |
| --- | --- | --- | --- |
| `markdown-preview` | `markdown: string` | `wrap: bool`（默认 `true`） | 原生 Markdown 预览，支持标题、列表、引用、代码块、链接 |
| `code-block` | `code: string` | `language: string` | 原生代码块，带语言标签与「复制」按钮（点击产生 `event = "copy"` 的 `WidgetEvent`） |

```rust
ui::markdown_preview("notes.preview", &self.preview)
ui::code_block("notes.snippet", "fn main() {}", "rust")
```

`props` 必须是 JSON 对象，序列化后 ≤ 64 KiB；未知 `kind` 会降级成提示，不会 panic。除上述两项外，`WidgetRegistry` 还内置了三个 UI V3 原生槽（`code-view`、`diff-view`、`terminal`），详见 §8.3。注意：`CodeEditor` 与 `Image` 是独立的 `ViewNode` 变体，不属于 `Widget` 原生槽。

### 5.5 Canvas：GPU 矢量画布

```rust
use melody_plugin_sdk::{ui, ColorToken, DrawCmd, Point};

ui::canvas(
    "notes.graph",
    480.0,
    180.0,
    vec![
        DrawCmd::Rect {
            x: 8.0,
            y: 8.0,
            width: 120.0,
            height: 32.0,
            fill: Some(ColorToken::Surface),
            stroke: Some(ColorToken::Border),
            corner_radius: 6.0,
            hit_id: Some("a.md".into()),
        },
        DrawCmd::Text {
            position: Point { x: 16.0, y: 18.0 },
            text: "a.md".into(),
            color: ColorToken::Foreground,
            size: 12.0,
            hit_id: None,
        },
    ],
)
```

| 指令 | 字段 |
| --- | --- |
| `DrawCmd::Line` | `from`、`to`、`color`、`width`、`hit_id?` |
| `DrawCmd::Rect` | `x`、`y`、`width`、`height`、`fill?`、`stroke?`、`corner_radius`、`hit_id?` |
| `DrawCmd::Circle` | `center`、`radius`、`fill?`、`stroke?`、`hit_id?` |
| `DrawCmd::Text` | `position`、`text`、`color`、`size`、`hit_id?` |

约束：宽高必须是有限正数且 ≤ 8192；指令 ≤ 4096 条；带 `hit_id` 的指令被点击时，宿主回传 `UiEvent::CanvasClick { id, hit_id }`。

### 5.6 颜色与排版 Token

**颜色只能来自 `ColorToken`**，协议层没有任何 Hex 字段：

| Token | 语义 |
| --- | --- |
| `Foreground` | 主前景色（正文） |
| `Muted` | 次要前景色（说明文字） |
| `Primary` | 强调主色（品牌色） |
| `Accent` | 次级强调色 |
| `Border` | 边框 / 分割线 |
| `Success` | 成功态 |
| `Warning` | 警告态 |
| `Danger` | 危险态 |
| `Surface` | 卡片 / 面板背景 |

排版刻度：

- `Spacing`：`None=0`、`Xs=4`、`Sm=8`、`Md=12`、`Lg=16`、`Xl=24`（pt）
- `TextSize`：`Sm=12`、`Base=14`、`Lg=16`、`Xl=20`、`Title=28`（pt）
- `TextWeight`：`Regular` / `Medium` / `Semibold`
- `StackAlign`：`Start` / `Center` / `End` / `Stretch`
- `TextAlign`：`Start` / `Center` / `End`

自定义 `TextStyle` 时直接构造：

```rust
ViewNode::Text {
    id: None, // 可选 id；提供后可被 ViewPatchOp 增量补丁直接定位
    content: "自定义样式".into(),
    style: TextStyle {
        color: ColorToken::Accent,
        size: TextSize::Lg,
        weight: TextWeight::Medium,
        max_lines: Some(2),
        ..TextStyle::default()
    },
}
```

### 5.7 协议上限速查

| 项 | 上限 |
| --- | --- |
| 视图树嵌套深度（`MAX_VIEW_DEPTH`） | 32 |
| 单个 `Text` / `Textarea` / `Input` 内容（`MAX_TEXT_LEN`） | 16 KiB 字符 |
| `CodeEditor` 文本长度（`MAX_CODE_EDITOR_LEN`） | 256 KiB 字符 |
| `CodeEditor` 行数（`MAX_CODE_EDITOR_ROWS`） | `1..=200` |
| `Image` `src` / `alt` / 宽高 / 单文件 | `src` ≤ 1024 字符（仅 `plugin:` / `file:`）、`alt` ≤ 256 字符、宽高 `(0, 4096]`、文件 ≤ 32 MiB |
| `Page.shortcuts`（`MAX_PAGE_SHORTCUTS`） | 24 条（`key` ≤ 64 字节、`label` ≤ 64 字符） |
| `Box.context_menu`（`MAX_CONTEXT_MENU_ITEMS`） | 16 项（单项 `label` ≤ 128 字符） |
| `VirtualList` 子节点数（`MAX_VIRTUAL_LIST_CHILDREN`） | 2000 |
| `MentionInput` 附件 / 候选项 | 附件 ≤ 16 条（单条 ≤ 512 字符）、候选项 ≤ 64 个 |
| `FilesDropped` 拖放路径（`MAX_DROPPED_PATHS` / `MAX_DROPPED_PATH_LEN`） | 单次 ≤ 64 条、单条 ≤ 4096 字符 |
| 子窗口数量 / 标题 / 尺寸 | 每插件 ≤ 8 个、标题 ≤ 128 字符、尺寸 `240–3840 × 160–2160`（默认 `720 × 480`） |
| `Card` 标题 | 128 字符 |
| `Button` 文案 | 256 字符 |
| `Badge` 文案 | 128 字符 |
| `Input` / `Textarea` 的 label、placeholder | 256 字符 |
| `Textarea` 行数 | 1–64 |
| `Progress` 值 | `0.0..=1.0` |
| `Icon` 尺寸 | `(0, 512]` |
| 节点 id / 树节点 id / 窗口 id（`MAX_NODE_ID_LEN`） | 128 字节（纯 ASCII `[A-Za-z0-9._:-]`） |
| `Widget` props / `WidgetEvent` payload 序列化后 | 64 KiB |

V2 新增节点（`Grid` / `Box` / `Table` / `Slider` / `Avatar` / `Modal` 等）的完整上限见 [`18-PLUGIN-UI-V2-SPEC.md`](./18-PLUGIN-UI-V2-SPEC.md) §6；Sidecar 帧与推流上限见 [`19-PLUGIN-SIDECAR-AND-UI-V3-SPEC.md`](./19-PLUGIN-SIDECAR-AND-UI-V3-SPEC.md) §7。

### 5.8 V2 布局增强：justify / wrap / Spacer / Grid / Box

V2 给堆叠容器补了主轴分布与换行，并新增三个容器节点。旧字段 `gap` / `align` 不变。

```rust
use melody_plugin_sdk::{ui, RadiusToken, Spacing, StackAlign, StackJustify, ViewNode};

// 左标题、右按钮：Spacer 吃掉中间剩余空间，不用再拿空 Text 撑开
ui::hstack(vec![
    ui::section("最近文档"),
    ui::spacer(),
    ui::icon_button("notes.refresh", "refresh-cw"),
]);

// 需要主轴分布 / 换行时直接构造 ViewNode（justify 默认 Start）
ViewNode::HStack {
    gap: Spacing::Sm,
    align: StackAlign::Center,
    justify: StackJustify::Between,
    wrap: true,
    children: tags,
};

// 等宽网格：columns 1..=6，children ≤120，按行优先填充
ui::grid(3, Spacing::Md, cards);

// 纯样式容器（内边距 + 圆角）；需要背景 / 描边 / 限宽时直接构造 ViewNode::Box
ui::container(Spacing::Md, RadiusToken::Lg, ui::text("内容"));

// 整卡可点击：必须给全局唯一 id，点击回传 UiEvent::BoxClick { id }
ui::clickable_box("notes.card.a", Spacing::Md, RadiusToken::Lg, ui::text("A.md"));
```

| 新增枚举 | 取值 | 用途 |
| --- | --- | --- |
| `StackJustify` | `Start` / `Center` / `End` / `Between` | 堆叠容器主轴分布（默认 `Start`） |
| `RadiusToken` | `None` / `Sm` / `Md` / `Lg` / `Full` | 圆角刻度（0 / 6 / 10 / 16 / 胶囊，默认 `Md`） |
| `ControlSize` | `Sm` / `Md` / `Lg` | 控件高度（24 / 32 / 32px，默认 `Md`；`Lg` 只放大水平内边距，与宿主渲染层一致） |

`Box` 的字段：`id: Option<String>`、`padding`、`radius`、`background`、`border`、`max_width`、`clickable`、`context_menu`、`accept_drops`、`child`。`border` 有值时固定 1px；`max_width` 用来限制表单 / 阅读宽度（≤ 4096）。`clickable = false` 且 `accept_drops = false` 时 `id` 可以省略；一旦开启 `clickable` 或 `accept_drops`，或显式提供 `id`，均参与全局唯一性校验。

### 5.9 V2 业务组件

V2 把常用的表单、数据展示、反馈与浮层收进 gpui-kit，插件只填字段、不写样式。完整字段表与校验规则见 [`18-PLUGIN-UI-V2-SPEC.md`](./18-PLUGIN-UI-V2-SPEC.md) §4，这里只列最常用的写法：

```rust
use melody_plugin_sdk::{ui, ButtonStyle, ColorToken, ControlSize, RadiusToken, ViewNode};

// 按钮扩展：图标 / tooltip / loading / 尺寸 / 纯图标
ui::icon_button("notes.refresh", "refresh-cw");   // Ghost 纯图标；tooltip 建议补
ViewNode::Button {
    id: "notes.save".into(),
    label: "保存".into(),
    style: ButtonStyle::Primary,
    disabled: false,
    icon: Some("save".into()),
    tooltip: None,
    loading: self.saving,              // true：显示 spinner 且点击无效
    size: ControlSize::Lg,
};

// 表单三件套
ui::checkbox("prefs.autosave", "自动保存", self.autosave);
ui::select(
    "prefs.theme",
    Some("跟随系统"),
    vec![
        ui::select_option("system", "跟随系统"),
        ui::select_option("dark", "深色"),
        ui::select_option("light", "浅色"),
    ],
    self.theme.as_deref(),             // 必须命中某个 option.value
);
ui::slider("prefs.zoom", "缩放", self.zoom, 50.0, 200.0, 10.0);

// 数据与导航（Table 只读；要点击行请用 List 或行内 Button）
ui::table(
    vec!["名称", "大小"],
    vec![vec!["A.md", "12 KB"], vec!["B.md", "4 KB"]],
);
ui::pagination("notes.pager", self.page, self.page_count);
ui::breadcrumb("notes.path", vec![
    ui::breadcrumb_item("root", "全部文档"),
    ui::breadcrumb_item("dir", "设计"),
    ui::breadcrumb_item("file", "A.md"),   // 最后一段是当前页，不可点击
]);

// 反馈与占位（Alert 是静态提示，不可关闭）
ui::alert("索引尚未建立", Some("点击刷新开始扫描"), ColorToken::Warning);
ui::avatar("星音", 32.0);
ui::skeleton(None, 12.0, RadiusToken::Sm);   // width = None 时撑满

// 折叠面板与模态浮层
ui::accordion("notes.faq", vec![
    ui::accordion_item("q1", "如何备份？", true, ui::text("复制整个目录即可。")),
    ui::accordion_item("q2", "支持搜索吗？", false, ui::text("支持文件名与正文。")),
]);
ui::modal("notes.confirm", self.confirm_open, "删除文档", ui::vstack(vec![
    ui::text("删除后不可恢复，确定继续？"),
    ui::hstack(vec![
        ui::ghost_button("notes.cancel", "取消"),
        ui::primary_button("notes.confirm.ok", "删除"),
    ]),
]));
```

`ViewSelectOption` / `BreadcrumbItem` / `AccordionItem` 由 SDK 再导出（`use melody_plugin_sdk::ViewSelectOption;`）。`Select.label`、`Box.background` / `border` / `max_width` 没有专用构造器时，直接构造对应 `ViewNode` 即可。

**`Select` 与 `Modal` 用法提示**：

- **`Select` 紧凑布局**：`melody_plugin_sdk::ui::select` 恒生成 `label: None`，因此经 SDK 构造的 `Select` 放进 `HStack` 必然按紧凑工具栏宽度（`108px..=220px`、`flex_shrink_0`）渲染，适合筛选器并排；如需全宽表单下拉，请放进 `VStack` 或显式手写 `ViewNode::Select { label: Some(..), .. }`。
- **`Modal` 同帧单弹窗与 `Esc` 优先序**：整棵视图树（跨 `Page.sidebar` 与 `Page.content` 统一选定）每帧最多挂载一个 `Modal`——即 DFS 最后一个可见且 `open: true` 的 `Modal`（嵌套的 `open: true` `Modal` 停在最外层；关闭的父 `Modal`、不可见 `Presence` 与收起的 `Accordion` 条目内弹窗不参与选择）。壳层 `Esc` 优先关闭 Icon Rail `...` 菜单（菜单展开时不关闭弹窗），命令面板可见时不介入，否则向当前插件页最顶层 `Modal` 派发 `UiEvent::ModalClosed { id }` 并 `stop_propagation`（避免底层输入框同时收到 `Esc`）。详细不变量见 [`18-PLUGIN-UI-V2-SPEC.md`](./18-PLUGIN-UI-V2-SPEC.md#412-modal)。

### 5.10 声明式动效：Transition 与 Presence

插件侧不建线程、不设定时器，只声明「这里要过渡」：

```rust
use melody_plugin_sdk::{ui, TransitionKind};

// key 变化 = 换内容 → 重放进入动效；key 不变零开销
ui::transition(
    format!("page-{}", self.page),
    TransitionKind::Forward,
    self.render_list(),
);

// 双向显隐：visible 翻转即可；退场由宿主播完再卸载
ui::presence("notes.banner", self.show_banner, ui::alert(/* ... */));
```

| 类型 | 语义 |
| --- | --- |
| `TransitionKind::Fade` | 原地淡入淡出（默认） |
| `TransitionKind::Up` | 上浮 6px + 淡入（同级内容替换） |
| `TransitionKind::Forward` | 从右 +12px 推入（进入详情 / 下一页） |
| `TransitionKind::Backward` | 从左 -12px 推入（返回） |

规则：

- `Transition.key` 只要求是合法节点 id（非空、≤128 字节、ASCII 字母数字与 `-` `_` `.` `:`），**不要求唯一**：同一个 key 可以在不同位置复用，它只表达「这一槽位当前是哪一帧」；
- `Presence.id` 必须全局唯一（它是宿主动效缓存的键）；`visible` 默认为 `false`，需要默认显示时显式传 `true`；
- 宿主按 `(插件 id, 节点 id)` 维护 `motion::PresenceTransition`，插件停用 / 卸载 / 热重载时自动清理；
- 全部播完即停帧，空闲 0% CPU；
- 严格遵守「减弱动态效果」：`reduce_motion` 开启时瞬切，插件无需也不能覆盖。

### 5.11 事件回传流程（V2）

```text
插件 render() ──→ ViewNode 树 ──→ 宿主 validate() ──→ 渲染
                                        │
                                     校验失败 → 整页错误，不部分渲染
用户交互 ──→ 宿主构造 UiEvent ──→ UiEvent::validate() ──→ 插件 dispatch()
                                                              │
                                               Some(view) ←──┴──→ None（保持当前视图）
                                                              │
                                                        宿主校验并替换整棵树
```

- 宿主只回传「节点 id + 语义值」，绝不暴露 GPUI 类型；
- `dispatch` 返回 `Some(view)` 才会替换视图，`None` 表示状态未变、保持当前树；
- 事件 id 与视图节点 id 使用同一套规则（非空、≤128 字节、ASCII 字母数字与 `-` `_` `.` `:`）；非法事件会被宿主丢弃并记录错误。

V2 新增事件：

| 事件 | 触发节点 | 字段 |
| --- | --- | --- |
| `BoxClick` | `Box`（`clickable = true`） | `id` |
| `CheckboxChanged` | `Checkbox` | `id`、`checked: bool` |
| `SelectChanged` | `Select` | `id`、`value: String`（选中项的 `value`） |
| `SliderChanged` | `Slider` | `id`、`value: f32` |
| `BreadcrumbClick` | `Breadcrumb` | `id`、`item_id`（末段不触发） |
| `AccordionToggled` | `Accordion` | `id`、`item_id`、`expanded: bool` |
| `PageChanged` | `Pagination` | `id`、`page: u32` |
| `ModalClosed` | `Modal` | `id` |

`Alert`、`Avatar`、`Skeleton`、`Table` 是纯展示节点，不产生事件。

### 5.12 V2 SDK 构造器一览

| 构造器 | 产物 | 说明 |
| --- | --- | --- |
| `ui::spacer()` | `Spacer` | 弹性占位 |
| `ui::grid(columns, gap, children)` | `Grid` | `columns` 1..=6，`children` ≤120 |
| `ui::container(padding, radius, child)` | `Box` | 透明、无描边、不可点击 |
| `ui::clickable_box(id, padding, radius, child)` | `Box` | `clickable = true`，点击发 `BoxClick` |
| `ui::icon_button(id, icon)` | `Button` | Ghost 纯图标（正方形） |
| `ui::checkbox(id, label, checked)` | `Checkbox` | 复选项 |
| `ui::select_option(value, label)` | `ViewSelectOption` | 下拉选项（`value` 组件内唯一） |
| `ui::select(id, placeholder, options, selected)` | `Select` | `selected` 是选项 `value` |
| `ui::slider(id, label, value, min, max, step)` | `Slider` | `min < max`、`step > 0` |
| `ui::breadcrumb_item(id, label)` | `BreadcrumbItem` | 面包屑分段 |
| `ui::breadcrumb(id, items)` | `Breadcrumb` | 1..=16 段 |
| `ui::alert(title, description, tone)` | `Alert` | 静态提示，不可关闭 |
| `ui::avatar(name, size)` | `Avatar` | 首字母头像，`size` ≤128 |
| `ui::skeleton(width, height, radius)` | `Skeleton` | `width: Option<f32>`，`height` 必填 |
| `ui::table(headers, rows)` | `Table` | ≤12 列、≤200 行，只读 |
| `ui::accordion_item(id, title, expanded, content)` | `AccordionItem` | 折叠条目 |
| `ui::accordion(id, items)` | `Accordion` | 1..=24 项 |
| `ui::pagination(id, page, page_count)` | `Pagination` | 1 起页码 |
| `ui::modal(id, open, title, child)` | `Modal` | 模态浮层 |
| `ui::tab(id, label, badge)` | `TabSpec` | 标签页的一项 |
| `ui::tabs(id, tabs, selected)` | `Tabs` | `selected` 是标签 id |
| `ui::transition(key, kind, child)` | `Transition` | `key` 变化时重放进入动效 |
| `ui::presence(id, visible, child)` | `Presence` | 双向显隐 + 退场自动卸载 |

`VStack.justify` / `HStack.justify` / `HStack.wrap` 没有专用构造器：`ui::hstack` 固定 `justify = Start`、`wrap = false`，需要别的组合时直接构造 `ViewNode::HStack { .. }`。

---

## 6. 宿主能力 API

### 6.1 统一信封与错误处理

宿主对每个请求都回一个信封：

```json
{ "ok": true,  "data": { … } }
{ "ok": false, "code": "permission_denied", "error": "插件未声明 `host:fs` 权限" }
```

SDK 已经把信封拆成 `Result<T, HostError>`，你只需要处理 `HostError`：

```rust
use melody_plugin_sdk::{host, CapabilityError};

match host::kv::set("key", "value") {
    Ok(()) => { /* 已落盘 */ }
    Err(error) => {
        // error.code() 可用于分支；error.message() 是给用户看的中文
        let friendly = format!("保存失败：{error}");
        // 在 invoke 里往外抛时保留错误码：
        let _ = CapabilityError::from_host(&error);
    }
}
```

稳定错误码：

| `code` | 含义 |
| --- | --- |
| `permission_denied` | 未声明对应权限 |
| `domain_not_allowed` | 域名不在 `http_domains` 白名单 |
| `no_authorized_root` | 插件没有任何 `path` 授权目录 |
| `unknown_root` | `root` 下标越界 |
| `path_rejected` | 路径穿越 / 符号链接逃逸 / 非法路径 |
| `kv_error` | 键值存储错误（键太长、值太大、条目超限） |
| `bad_request` | 请求 JSON 缺字段或类型不符 |
| `bus_error` | 能力总线错误（目标不存在、白名单拒绝、递归过深） |
| `not_running` | 插件不在运行态 |
| `timeout` | 宿主能力超时 |
| `host_call_failed` | 协议级失败（含非 wasm 目标调用） |
| `bad_envelope` | 宿主返回了无法解析的响应 |

### 6.2 `host::kv`

按插件隔离的键值存储，宿主落盘到 `<config_root>/plugin-data/<id>/kv.json`。

```rust
pub fn get(key: &str) -> Result<Option<String>, HostError>;
pub fn set(key: &str, value: &str) -> Result<(), HostError>;
pub fn remove(key: &str) -> Result<(), HostError>;
```

限制：键 ≤ 128 字节；值 ≤ 256 KiB；每个插件最多 512 个键。

### 6.3 `host::fs`

只允许访问用户授权目录；宿主负责防路径穿越，但你自己也应该先做字面校验，给出更清晰的错误。

```rust
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

pub fn roots() -> Result<Vec<String>, HostError>;
pub fn root_index(configured: &str) -> Result<usize, HostError>;
pub fn list(root: usize, path: &str) -> Result<Vec<Entry>, HostError>;
pub fn read(root: usize, path: &str) -> Result<String, HostError>;
pub fn write(root: usize, path: &str, contents: &str) -> Result<(), HostError>;
pub fn exists(root: usize, path: &str) -> Result<bool, HostError>;
```

**`root_index` 是必须掌握的**：`root` 是宿主授权根数组的下标，而用户可能先后授权过好几个目录。把设置里的目录翻译成下标，换目录后就不会读写到旧根：

```rust
use melody_plugin_sdk::{host, CapabilityError, Context};

fn authorized_root(context: &Context) -> Result<usize, CapabilityError> {
    let configured = context.setting_text("root");
    if configured.trim().is_empty() {
        return Err(CapabilityError::new(
            "no_directory",
            "请先在「设置 → 插件」里选择文档目录",
        ));
    }
    host::fs::root_index(&configured).map_err(|error| CapabilityError::from_host(&error))
}

fn list_markdown(context: &Context) -> Result<Vec<String>, CapabilityError> {
    let root = authorized_root(context)?;
    let entries = host::fs::list(root, "").map_err(|error| CapabilityError::from_host(&error))?;
    Ok(entries
        .into_iter()
        .filter(|entry| !entry.is_dir && entry.name.ends_with(".md"))
        .map(|entry| entry.name)
        .collect())
}
```

限制：单次读取 ≤ 4 MiB；单次写入 ≤ 4 MiB（写入会自动创建父目录）；单次列举 ≤ 2000 条。路径一律是**相对授权根**的 POSIX 路径，不能以 `/` 开头、不能含 `\`、不能出现 `.` / `..` 段。

### 6.4 `host::bus`

```rust
pub struct Capability {
    pub plugin_id: String,
    pub plugin_name: String,
    pub method: String,
    pub qualified_name: String, // "<plugin_id>::<method>"
    pub title: String,
    pub description: String,
    pub allowed: bool,          // 你是否被 bus_invoke 白名单允许调用
}

pub fn list_capabilities() -> Result<Vec<Capability>, HostError>;
pub fn invoke(target: &str, method: &str, params: &Value) -> Result<Value, HostError>;
```

```rust
use melody_plugin_sdk::{host, CapabilityError};
use serde_json::json;

fn search_notes(query: &str) -> Result<serde_json::Value, CapabilityError> {
    let tools = host::bus::list_capabilities().map_err(|e| CapabilityError::from_host(&e))?;
    let Some(tool) = tools
        .iter()
        .find(|tool| tool.qualified_name == "melody.notes::notes.search" && tool.allowed)
    else {
        return Err(CapabilityError::new("tool_missing", "没有可用的 notes.search"));
    };
    host::bus::invoke(&tool.plugin_id, &tool.method, &json!({ "query": query }))
        .map_err(|error| CapabilityError::from_host(&error))
}
```

- 对端返回 `{"ok": false, …}` 时，SDK 会自动转成 `HostError`；
- 对端返回字符串化 JSON 时，SDK 会尽量解析成结构化值，解析失败就原样返回字符串；
- 参数序列化后 ≤ 256 KiB；调用深度 ≤ 8 层（防止插件互相递归）。

### 6.5 `host::settings`

```rust
pub fn get() -> Result<SettingsValues, HostError>;
```

返回与 `Context::settings` 同源的设置快照。通常你不需要它——每次调用都已经带了 `Context`；只有在不方便传 `Context` 的辅助函数里读当前设置时才用。

### 6.6 `host::notifications`

```rust
pub fn send(title: &str, body: &str, silent: bool) -> Result<(), HostError>;
```

限制：标题 ≤ 128 字符；可选副标题 `subtitle` ≤ 128 字符；正文 ≤ 1024 字符；可选动作 id `action_id` ≤ 128 字符（`MAX_NOTIFICATION_ACTION_ID_LEN`）。宿主负责系统权限与展示（macOS `UNUserNotificationCenter` / Windows WinRT Toast），未打包成 `.app` 时会降级成应用内 Toast。

**通知点击动作（`action_id` → `UiEvent::NotificationClicked`）**：

- `host:notifications` 底层协议（以及 Sidecar 的 `notification` 帧）支持附加可选的 `action_id`（非空且 ≤ 128 字符，超出上限或为空串时宿主自动过滤忽略）；
- 带上 `action_id` 后，用户点击系统通知时，宿主会激活主窗口、自动切到该插件页，并派发 `UiEvent::NotificationClicked { id }`（`id` 即 `action_id`）；
- WASM 插件如需携带 `action_id` 或 `subtitle`，可直接通过底层入口 `host::call(Module::Notifications, …)` 发送：

```rust
use melody_plugin_sdk::{host::call, Module};
use serde_json::json;

let _ = call(
    Module::Notifications,
    &json!({
        "op": "send",
        "title": "索引完成",
        "subtitle": "本地文档库",
        "body": "共扫描 128 篇文档，点击查看结果",
        "silent": false,
        "action_id": "notes.open_summary"
    }),
);
```

### 6.7 能力 ↔ 权限 ↔ 实现状态

| 能力 | 需要声明 | 宿主 | SDK |
| --- | --- | --- | --- |
| `host:kv` | `kv = true` | ✅ | ✅ `host::kv` |
| `host:fs` | `fs_read` / `fs_write` | ✅ | ✅ `host::fs` |
| `host:bus` | `bus_invoke = ["melody.notes::*"]` | ✅ | ✅ `host::bus` |
| `host:settings` | 无 | ✅ | ✅ `host::settings` |
| `host:notifications` | `notifications = true` | ✅ | ✅ `host::notifications` |
| `host:http` | `http_domains = ["…"]` | ✅ 异步 request/poll、1 MiB 响应、10 s 超时、16 个并发作业 | ⚠️ 只有 `Module::Http`，没有便捷封装 |

`host:http` 的协议形状（`op = "request"` 返回 `job_id`，`op = "poll"` 查询结果）可以直接用底层入口发起：

```rust
use melody_plugin_sdk::host::call;
use melody_plugin_sdk::Module;
use serde_json::json;

let job = call(Module::Http, &json!({
    "op": "request",
    "request": { "url": "https://api.example.com/v1/ping", "method": "GET" }
}))?;
```

`process_exec` / `pty` / `background_daemon` / `local_server` / `os_automation` 五项系统级权限在 WASM 沙箱内均无执行入口，WASM 插件请保持 `false`；Sidecar 插件按实际需要声明，作为用户信任提示与市场提权审批依据（见 3.4 与 8.1）。

---

## 7. 打包、发版与上架官方市场

### 7.1 产物结构（WASM 档 vs Sidecar 档）

**WASM 档（默认，扁平结构）**：

```text
my-plugin/
├── plugin.toml      # 必须（runtime_tier 缺省为 "wasm"）
├── plugin.wasm      # 入口（名字由 entry 决定，前 4 字节必须为 \0asm）
└── assets/…         # 可选：自定义图标、模板
```

**Sidecar 档（允许 `bin/` 等子目录）**：

```text
my-sidecar-plugin/
├── plugin.toml      # 必须：runtime_tier = "sidecar"，声明非空 [sidecar_entries]
├── bin/
│   ├── worker       # 回退入口（须同时出现在 [sidecar_entries] 中）
│   ├── worker-macos-aarch64
│   └── worker-windows-x86_64.exe
└── assets/…         # 可选：自定义图标、模板
```

**不要打包**：源码、`target/`、`Cargo.lock`、`settings.json`（用户设置由宿主保留，官方市场 CI 会直接拒绝夹带 `settings.json` 的包）。

### 7.2 `.zip` 打包契约

宿主与官方市场均支持扁平包与单层同名目录包两种顶层结构：

**扁平包（推荐）**

```text
melody.notes-1.2.0.zip
├── plugin.toml
├── plugin.wasm          # Sidecar 档替换为 bin/... 原生二进制
└── assets/icon.svg
```

**单层同名目录包**

```text
melody.notes-1.2.0.zip
└── melody.notes/
    ├── plugin.toml
    ├── plugin.wasm      # Sidecar 档替换为 bin/... 原生二进制
    └── assets/icon.svg
```

约束：

| 项 | 限制 |
| --- | --- |
| 压缩包体积 | ≤ 32 MiB |
| 解压后总体积 | ≤ 64 MiB |
| 条目数 | ≤ 64 |
| 顶层结构 | 扁平，或**唯一**一个 `<id>/` 目录（目录名必须等于 `plugin.toml` 的 `id`）；WASM 档要求根目录直接含 `plugin.toml` + 入口 `.wasm`，Sidecar 档允许 `bin/` 等子目录 |
| 路径 | 拒绝绝对路径、`..`、`.`、空段、反斜杠、NUL、`:`、盘符、超过 255 字节的段 |
| 文件类型 | 只允许普通文件与目录；拒绝符号链接与设备文件 |
| 压缩方式 | deflate 或 store，不加密 |
| 入口（WASM 档） | `entry` 必须存在、非空、≤ 64 MiB，前 4 字节为 `\0asm`，且 canonicalize 后仍在包内 |
| 入口（Sidecar 档） | 必须声明非空 `[sidecar_entries]`；**回退入口 `entry` 必须同时出现在 `[sidecar_entries]` 某个值里且真实存在于包内**（否则宿主会在未经索引声明与审批的路径上执行原生代码）；映射里的每个原生二进制均须存在、非空、≤ 64 MiB 且位于包内；解压不还原权限位，宿主在 Unix 上 spawn 前自动补 `0o755` |
| 清单 | 必须存在，`manifest.id` 必须等于索引条目的 `id` |

### 7.3 用官方脚本打包

官方市场仓库 `Lhy723/melody-alpha-plugins` 提供了零依赖打包脚本（同时支持 WASM 扁平目录与 Sidecar 含 `bin/` 子目录的打包）：

```bash
git clone https://github.com/Lhy723/melody-alpha-plugins.git
cd melody-alpha-plugins

python3 scripts/pack_plugin.py path/to/my-plugin \
  --author your-github-name \
  --category productivity \
  --homepage https://github.com/you/my-plugin \
  --icon-url https://raw.githubusercontent.com/you/my-plugin/main/assets/icon.svg \
  --readme-url https://raw.githubusercontent.com/you/my-plugin/main/README.md \
  --download-url https://github.com/you/my-plugin/releases/download/v0.1.0/melody.notes-0.1.0.zip
```

输出与行为：

- 生成 `dist/<id>-<version>.zip`（确定性打包：文件按路径排序、固定时间戳）；
- 打印 64 位小写 SHA-256 与可直接贴进 `index.json` 的完整条目 JSON（含 `runtime_tier`、`sidecar_entries`、11 项 `permissions`、`icon_url`、`readme_url`）；
- WASM 档强制校验扁平结构与 `.wasm` 魔数；Sidecar 档支持 `bin/` 等子目录，若 `[sidecar_entries]` 为空、存在缺失文件或 `entry` 未列入 `[sidecar_entries]`，打包脚本会直接拒绝。

### 7.4 发 GitHub Release

```bash
gh release create v0.1.0 dist/melody.notes-0.1.0.zip \
  --title "melody.notes 0.1.0" \
  --notes "首个版本"
```

资产直链形如：

```text
https://github.com/<owner>/<repo>/releases/download/v0.1.0/melody.notes-0.1.0.zip
```

### 7.5 `index.json` 条目

```json
{
  "id": "melody.notes",
  "name": "本地文档库",
  "version": "1.2.0",
  "author": "your-github-name",
  "description": "纯本地 Markdown 文档库",
  "icon": "book-open",
  "icon_url": "",
  "category": "knowledge",
  "tags": ["markdown", "笔记"],
  "runtime_tier": "wasm",
  "sidecar_entries": {},
  "permissions": {
    "fs_read": true,
    "fs_write": true,
    "http_domains": [],
    "kv": true,
    "notifications": false,
    "process_exec": false,
    "pty": false,
    "background_daemon": false,
    "local_server": false,
    "os_automation": false,
    "bus_invoke": []
  },
  "homepage": "https://github.com/you/my-plugin",
  "readme_url": "",
  "download_url": "https://github.com/you/my-plugin/releases/download/v0.1.0/melody.notes-1.2.0.zip",
  "sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
  "min_host_version": "0.1.0"
}
```

Sidecar 插件条目示例差异：`"runtime_tier": "sidecar"`，`"sidecar_entries": { "worker": "bin/worker", "macos-aarch64": "bin/worker-macos-aarch64", "windows-x86_64": "bin/worker-windows-x86_64.exe" }`（且包内 `plugin.toml` 的 `entry` 必须是其中一个值）。

字段要点：

| 字段 | 必填 | 约束 |
| --- | --- | --- |
| `id` | 是 | 市场规则：3–64，小写字母/数字/`.`/`-`，**不允许下划线**；必须与包内 `plugin.toml` 完全一致 |
| `name` | 是 | 1–128 字符 |
| `version` | 是 | 语义化版本，1–64 字符 |
| `author` | 是 | 1–64 字符 |
| `description` | 是 | 1–200 字符，不能含换行 |
| `icon` | 是 | 语义图标名（同时作为 `icon_url` 不可用时的回退） |
| `icon_url` | 否 | 可选远程图标地址：空串、`https://`、本机回环 `http://127.0.0.1` / `http://localhost` 或 `file://` 绝对路径；宿主加载上限 128 KiB / 8 秒，失败时回退 `icon`；包内自定义图标也可继续写在 `plugin.toml` 的 `navigation.icon` |
| `category` | 是 | 四选一：`knowledge` / `productivity` / `assistant` / `developer` |
| `tags` | 否 | ≤ 32 个，每个 1–32 字符，不能重复 |
| `runtime_tier` | 否 | `wasm`（默认，进程内沙箱）或 `sidecar`（原生可信伴生进程，首次上架或升级须人工审批） |
| `sidecar_entries` | `sidecar` 时必填 | 逻辑名（`[a-z0-9_-]`，1–64 位）→ 包内安全相对路径，最多 16 项；`runtime_tier = "sidecar"` 时必须非空，且 `plugin.toml` 的回退 `entry` 必须是其中某个值；`wasm` 档必须为空对象 `{}` 或省略 |
| `permissions` | 否 | 与宿主 `PermissionSpec` 同构，共 **11 项**（含 `pty`、`background_daemon`、`local_server`、`os_automation`）；缺省字段等价于 `false` / `[]` |
| `homepage` | 否 | 空串或 `https://…`（GitHub 仓库地址同时用于 `readme_url` 缺省时的 README 自动推导） |
| `readme_url` | 否 | 可选 README 原始文件地址，校验规则与 `icon_url` 一致（`https://`、本机回环 `http://` 或 `file://` 绝对路径）；为空时宿主自动从 GitHub `homepage` 推导 `main` / `master` 分支的 `README.md` |
| `download_url` | 安装必填 | `https://` 且以 `.zip` 结尾 |
| `sha256` | 强烈建议 | 64 位小写十六进制；非空时宿主**必须**校验通过才安装 |
| `min_host_version` | 否 | 最低宿主版本（纯数据，当前不强制阻断） |

官方仓库的校验脚本按字段白名单工作，多写未知字段会直接报错。

### 7.6 提 PR、CI 校验与人工提权审批

1. 把条目追加到 `index.json` 的 `plugins` 数组；
2. 更新 `updated_at`（ISO-8601 UTC，如 `2026-12-03T00:00:00Z`）；
3. 本地跑一遍：

```bash
python3 scripts/validate_index.py
python3 scripts/verify_pr_packages.py --base origin/main --report-file pr-review-report.md
```

4. 提 PR。GitHub Actions 会：

- 校验 `index.json` 结构、字段白名单、`icon_url` / `readme_url` 地址规则与 11 项 `permissions` 类型；
- 下载本次新增 / 修改的安装包并核对 SHA-256（字段本身要求 64 位小写十六进制；比较时大小写不敏感）；
- 复核 ZIP 安全闸门（体积、条目数、路径、符号链接、禁止夹带 `settings.json`）；
- **逐项比对索引里声明的 11 项权限、`runtime_tier`、`sidecar_entries` 与包内 `plugin.toml`**，防止「索引隐藏真实权限或档位」；
- 按运行档位校验入口：WASM 档校验入口前 4 字节是 WASM 魔数 `\0asm`；Sidecar 档不强制 `plugin.wasm`，改为校验 `entry` 存在于 `[sidecar_entries]` 且映射中每个原生二进制均存在、非空、≤ 64 MiB 且无路径穿越；
- 把报告写进 Actions Summary 并评论到 PR，高亮高危权限与 Sidecar 档位。

**后续发版自动同步与人工提权审批（`scripts/sync_releases.py`）**：

- 首次上架需提 PR；后续插件仓库发布新 Release 时，官方市场的自动同步工作流会巡检并分流：
  - **安全更新**（11 项权限未扩大且运行档位未升级）：配置 `SYNC_BOT_TOKEN` 时可自动同步，否则创建安全更新 PR；
  - **权限扩大**（任意布尔权限 `false → true`，含 `pty` / `background_daemon` / `local_server` / `os_automation`，或 `http_domains` / `bus_invoke` 新增条目）：**禁止直推 `main`**，强制开启独立提权 PR 等待仓库 Owner 人工 Approve；
  - **Sidecar 提权**（首次声明为 `sidecar`，或从 `wasm` 升级为 `sidecar`）：**即使 11 项权限完全未变，也强制进入人工审批 PR**，标题与正文醒目标注「原生可信进程（Sidecar），不受 WASM 权限沙箱限制，需人工审批」，绝不由机器人自动直推。

校验不通过不会合并。

### 7.7 宿主侧的安装 / 更新 / 卸载

用户点「安装」后，宿主会：

1. 校验 `id`、`download_url` 协议、`sha256` 格式；
2. 下载（30 s 超时，32 MiB 上限，边读边计数）；
3. 校验 SHA-256；
4. 解压到 `<config_root>/plugins/.staging-<id>-<nonce>/`（点开头目录会被扫描器跳过；解压不还原权限位，Sidecar 二进制在 Unix 上由宿主 spawn 前补 `0o755`）；
5. 清单预检：`manifest.id == entry.id`，按 `runtime_tier` 校验入口（WASM 档校验 `entry`；Sidecar 档优先命中当前平台 `<os>-<arch>` 键、未命中回退 `entry`，确认存在、非空、非软链、≤ 64 MiB 且位于包内）；
6. 更新时保留原 `settings.json`；
7. 原子落位：旧目录改名为 `.backup-<id>` → 新目录 rename 就位 → 删除备份；失败自动回滚。

卸载时会先停用插件（WASM 卸载实例、Sidecar 整组回收进程组）、关闭该插件名下全部子窗口、释放文件句柄，再删除目录并清理 `enabled` / `disabled` / `authorized_dirs` 记录。

---

## 8. 伴生进程与推流式 UI

> 本章对应 PL-19，完整契约见 [`19-PLUGIN-SIDECAR-AND-UI-V3-SPEC.md`](./19-PLUGIN-SIDECAR-AND-UI-V3-SPEC.md)。
>
> **状态**：运行时与渲染层**均已落地**（PL-19 / PL-20）。sidecar 进程托管、NDJSON v2、异步 IPC、能力总线桥接、动态授权目录、原生选择器、增量补丁、UI V3 独立节点（`Split` / `Tabs` / `VirtualList` / `MentionInput` / `CodeEditor` / `Image` / `Page.shortcuts` / `Box.context_menu` / 拖放与子窗口）以及 `WidgetRegistry` 原生槽（`code-view` / `diff-view` / `terminal`）都可以直接使用。旧插件不受影响：WASM ABI 1 与既有 `ViewNode` 标签不变。

### 8.1 Sidecar 插件

WASM 够用就别迁：只有**必须碰本机资源**的插件才需要 sidecar（PTY、常驻索引、本机端口、系统自动化）。

> **信任模型**：sidecar 是**原生可信进程**，运行在你的用户权限下，**不受 WASM 权限沙箱限制**。插件中心与市场详情页会如实展示这句话；`[permissions]` 里的声明是运行提示，宿主不会（也无法）拦截原生进程的文件 / 网络 / 进程操作。WASM 档才是逐项拦截的沙箱。

**清单**

```toml
id = "melody.notes"
name = "本地文档库"
version = "1.3.0"
entry = "bin/worker"         # 回退入口：本平台缺 <os>-<arch> 键时启动它；上架官方市场时须同时列入 [sidecar_entries]
runtime_tier = "sidecar"     # 缺省 = "wasm"（写错字段名会被忽略，插件仍按 wasm 加载）

[sidecar_entries]            # 逻辑名 → 包内相对路径；约定用 <os>-<arch> 命名
worker = "bin/worker"
macos-aarch64 = "bin/notes-macos-aarch64"
windows-x86_64 = "bin/notes-windows-x86_64.exe"
```

```text
melody.notes-1.3.0.zip
├── plugin.toml
├── bin/
│   ├── worker                   # 回退入口（须在 [sidecar_entries] 中声明）
│   ├── notes-macos-aarch64
│   └── notes-windows-x86_64.exe
└── assets/icon.svg
```

**规则速记**

- 键是**逻辑名**：1–64 字符，只含小写字母 / 数字 / `-` / `_`，首尾不能是 `-` / `_`（`worker`、`macos-aarch64`、`daemon-index` 都合法）；键或值不合法 → 整份清单校验失败，不会静默忽略；
- 约定按 `<os>-<arch>` 命名（`macos` / `windows` / `linux` × `aarch64` / `x86_64`），宿主据此挑当前平台的入口；本平台没有对应键 → 回退 `entry`；`entry` 也不是可执行文件 → 插件进入「异常」，错误信息会写缺哪个平台键；
- 入口路径走与 `entry` 完全相同的校验：包内安全相对路径 → 非符号链接 → 普通文件 → ≤ 64 MiB → `canonicalize` 后仍在包内；
- 宿主在 spawn 前会显式补 `0o755`（安装引擎不还原 zip 的权限位）；
- 收到 `start` 后**先回应答**，再发 `ready`（推荐；2 s 内没发按协议 v1 兼容继续）：`{"type":"ready","protocol":2,"plugin_version":"1.3.0"}`；
- stdout **只走协议帧**（一行一个 JSON，单帧 ≤ 4 MiB），日志一律 stderr，会出现在插件中心「错误详情」里；
- 收到 `{"type":"shutdown"}` 或 stdin EOF 后应尽快退出；超时由宿主 `kill -TERM/-KILL` **整个进程组**（孙进程一起回收）。

**最小主循环（Rust）**

```rust
use std::io::{BufRead, Write};

fn main() -> std::io::Result<()> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    let mut state = State::default();

    for line in stdin.lock().lines() {
        let frame: serde_json::Value = serde_json::from_str(&line?)?;
        let request_id = frame["request_id"].as_u64().unwrap_or(0);
        match frame["type"].as_str().unwrap_or_default() {
            "start" => {
                state.apply_start(&frame);
                respond(&mut stdout, request_id, Some(r#"{"type":"text","content":"加载中"}"#))?;
                writeln!(stdout, r#"{{"type":"ready","protocol":2,"plugin_version":"1.3.0"}}"#)?;
            }
            "render" => {
                let view = state.render();
                respond(&mut stdout, request_id, Some(&view))?;
            }
            "dispatch" => {
                let view = state.dispatch(&frame["event"]);
                respond(&mut stdout, request_id, view.as_deref())?;
            }
            "settings_changed" => respond(&mut stdout, request_id, None)?,
            "authorized_dirs_changed" => state.update_dirs(&frame),
            "stop" => respond(&mut stdout, request_id, None)?,
            "shutdown" => break,
            other => eprintln!("未知帧类型：{other}"),
        }
        stdout.flush()?;
    }
    Ok(())
}
```

**宿主注入的环境变量**

| 变量 | 说明 |
| --- | --- |
| `MELODY_PLUGIN_ID` | 插件 id |
| `MELODY_CONFIG_DIR` | 配置根绝对路径（不要自己再猜路径） |
| `MELODY_AUTHORIZED_DIRS` | 授权目录，**JSON 字符串数组**（`["/a","/b"]`）；顺序不稳定，别按索引取「第 0 个」 |
| `MELODY_PLUGIN_DIR` | 插件包目录（定位 `assets/`） |
| `MELODY_PROTOCOL_VERSION` | 宿主最高协议版本 `2` |

**四项高危权限**（`PermissionSpec` 字段，默认全关；WASM 档逐项拦截，sidecar 档是能力声明）：

```toml
[permissions]
pty = true               # 开终端：以你的身份执行任意命令
background_daemon = false # 关窗口后仍驻留
local_server = false     # 本机监听端口（仅回环，不允许 0.0.0.0）
os_automation = false    # AppleScript / PowerShell / 辅助功能
```

WASM：未授予时调用对应能力返回 `permission_denied`，插件自行降级；用户在插件中心撤销后立即生效。Sidecar：宿主不拦截，权限即进程本身的用户权限——所以安装前的信任提示必须让用户看清这一点。

**声明导出能力（`[[exports]]`）**

```toml
[[exports]]
method = "notes.search"
title = "检索笔记"
```

宿主把 `bus.invoke` 转成 `{"type":"invoke","request_id":N,"method":"notes.search","caller":"…","depth":1,"params":{…}}`；插件回 `{"type":"response","request_id":N,"ok":true,"result":{…}}`。只有协商到协议 v2 的插件会收到 `invoke`。

### 8.2 增量推流

整树替换对「聊天流 / 日志 / 终端镜像」这类高频小改动太重。V3 允许主动推补丁（`ViewPatchOp`；宿主在渲染线程应用并整树校验）：

```json
{
  "type": "view_patched",
  "ops": [
    { "op": "append_text", "id": "chat.stream", "delta": "\n第 42 行" },
    { "op": "insert_child", "parent_id": "chat.list", "index": 12, "node": { "type": "text", "content": "新消息" } },
    { "op": "remove_node", "id": "chat.row.3" }
  ]
}
```

五种操作：

| `op` | 字段 | 目标 |
| --- | --- | --- |
| `replace_node` | `id`、`node` | 任意带 id 的节点（根有 id 时也能整棵替换） |
| `append_text` | `id`、`delta` | 带 id 且有主文本字段的节点：`Text`、`Button.label`、`Badge.label`、`Alert.title`、`Card.title`、`Empty.title`、`Progress.label`、`Switch.label`、`Checkbox.label`、`Modal.title`、`Input.value`、`Textarea.value`、`MentionInput.value`、`CodeEditor.value` |
| `set_widget_props` | `id`、`props` | `Widget` 节点；**整块替换**，不合并 |
| `insert_child` | `parent_id`、`index`、`node` | `VStack` / `HStack` / `Grid` / `VirtualList`（`index == len` 即追加） |
| `remove_node` | `id` | 任意带 id 的非根节点（连子树一起删） |

几条必须记住的规则：

- **按 id 定位，不认路径**；纯文本想流式追加，给 `Text` 加可选 `id`（旧插件不写时行为不变），或用 `VirtualList` 的 `insert_child`；
- **原子性**：在副本上依次应用，全部成功后对整棵树跑 `validate()`；任一环节失败 → 原树一个字节都不变（`PatchNodeNotFound` / `PatchTypeMismatch` / `PatchIndexOutOfBounds` / `PatchCannotRemoveRoot` / `PatchTextTooLong`）；
- **两条文本上限**：`Text` / `Textarea` 等旧节点仍是 16 KiB 字符；`CodeEditor` 是 256 KiB 字符，超了整批失败而不是静默截断；
- 整树重发用 `{"type":"view_replaced","view":{…}}`；宿主不需要 `resync` 握手。当 `view_replaced` 整树校验失败（传输层未通过 `ViewNode::validate()` 时后端投递宿主内部 `PluginPush::ViewRejected`，或在管理器落库时校验失败）或 `view_patched` 应用失败时，宿主保持插件 `Running`（不置 `Faulted`）并保留上一次有效视图，同时在插件页面顶部展示非破坏性 `Alert::warning`（`插件推来的视图未通过校验，正在显示上一次有效视图：{warning}`），并在下一次有效推流或补丁成功后自动清除。注意：提示中的「正在显示上一次有效视图」仅在插件保持 `Running` 且确有上一次有效视图时语义成立（目前宿主在 `fault` / 停用路径不会主动清理 `view_warning`）。
- 宿主侧是「推流队列 + 唤醒 + 合批」：读线程只把帧塞进有界队列并唤醒渲染线程，渲染线程每帧排空一次、合并连续补丁、只重绘一次；空闲时 0% CPU。

什么时候别用补丁：切页面、换 tab 内容、结构大改——整树一次发完更省心。

### 8.2.1 宿主动作与动态授权

```json
{"type":"pick_path","request_id":7,"mode":"directory","title":"选择文档库"}
{"type":"clipboard_write","text":"要复制的文本"}
{"type":"authorize_dir","request_id":8,"path":"/Users/me/Docs"}
```

- `pick_path`：宿主打开原生选择器，目录选择成功即完成授权，回 `{"type":"host_action_result","request_id":7,"ok":true,"path":"/Users/me/Docs"}`。原生选择器受进程级互斥锁保护（插件 `PickPath` 与设置页路径选择器共用），打开前会调用 `cx.activate(true)` 置前应用窗口；在途拒绝（`error` 为 `"已有系统文件选择面板打开，请先完成或取消它"`）与用户取消（`error` 为 `"已取消选择"`）均返回 `ok: false`，插件侧应按 `error` 字段区分，避免将并发拒绝误判为用户取消；
- 授权目录变化会实时推给运行中的 v2 进程：`{"type":"authorized_dirs_changed","authorized_dirs":[…]}`，**不需要重启插件**；
- `clipboard_write` 由宿主写系统剪贴板，文本上限 64 KiB 字符；
- `notification` 可带 `action_id`：用户点击通知后宿主激活窗口、切到插件页并派发 `UiEvent::NotificationClicked { id }`。

### 8.3 UI V3 组件

UI V3 与 PL-20 补齐了一组**独立 `ViewNode` 节点 / 交互原语**以及三个 **`WidgetRegistry` 原生槽**，全部**向后兼容**（旧 JSON 缺字段落到既有行为）：

**`Split`：可拖拽分栏**

```rust
use melody_plugin_sdk::{ui, SplitDirection};

// 固定比例（不可拖拽）：行为与 V2 一致
ui::split(SplitDirection::Horizontal, 0.3, sidebar, content);

// 可拖拽：id 必填且全局唯一，松手回传 UiEvent::SplitResized
ui::split_resizable(
    "notes.split",
    SplitDirection::Horizontal,          // 或 Vertical（上下分栏）
    0.3,                                 // 0.05..=0.95
    ui::list("notes.docs", self.items()), // 左：文档列表
    self.render_preview(),                // 右：预览
);
```

`SplitResized { id, ratio }` 在**拖拽结束**时回传一次（拖动过程宿主只改本地视觉位置，不发事件）；事件里的 `ratio` 校验范围是 `0.0..=1.0`，但回写时 `ratio` 必须落在 `0.05..=0.95`，否则整树校验失败。`resizable = false` 时不发事件。

**`Tabs`：可关闭 + 未保存标记**（按标签控制，不是整个 `Tabs`）

```rust
// 也可使用便捷构造器：ui::tabs("notes.tabs", vec![ui::closable_tab("a", "A.md", None, true, true)], Some("a"))
ViewNode::Tabs {
    id: "notes.tabs".into(),
    tabs: self.open_docs.iter().map(|doc| TabSpec {
        id: doc.tab_id.clone(),
        label: doc.title.clone(),
        badge: None,
        closable: !doc.pinned,     // V3：这一页显示关闭按钮
        dirty: doc.unsaved,        // V3：这一页画未保存圆点
    }).collect(),
    selected: self.active_tab.clone(),
}
```

收到 `UiEvent::TabClosed { id, tab_id }` 后自己移除标签并决定是否切到相邻页；要「未保存确认」就弹自己的 `Modal`（`dirty = true` 时宿主不会替你弹框）。注意：删到 0 个标签的话，下一帧 `Tabs` 会因为「至少一个标签页」校验失败——记得换成 `Empty` 或至少留一页。

**`VirtualList`：长列表容器**

```rust
// 子节点就是普通 ViewNode；宿主只布局可视区。≤ 2000 个子节点
ui::virtual_list(
    "chat.list",
    true,                 // stick_to_bottom：贴底跟随新内容
    self.messages.iter().map(|m| ui::text(m.render())).collect(),
);
```

用户主动上滚时**停止**贴底（保留阅读位置），滚回底部才恢复——别在用户读历史时把他弹回最新。本版不新增滚动事件；「滚到顶加载更多」用子节点里的按钮或哨兵节点自己处理。

**`MentionInput`：`@` 提及输入框**

```rust
use melody_plugin_sdk::{ui, ViewSelectOption};

ui::mention_input(
    "chat.composer",
    self.draft.clone(),
    Some("输入消息，@ 提及文档"),
    self.attachments.clone(),   // Vec<String>，如 "file:a.md"；≤ 16 条、每条 ≤ 512 字符
    self.mentions.clone(),      // Vec<ViewSelectOption>；≤ 64 项，rules 同 Select.options
    true,                       // submit_on_enter
    self.streaming,             // busy：只读 + 发送键变「停止」
);
```

四个事件与触发时机：

| 事件 | 什么时候来 | 你该做什么 |
| --- | --- | --- |
| `MentionQuery { id, trigger, query }` | 光标前的触发符（默认 `@`）之后，`query` 每次变化（含空串）。`trigger` 是触发字符，`query` ≤ 1024 字符 | 查候选，回写 `suggestions` |
| `MentionSelected { id, value }` | 用户点选 / 回车选中候选；`value` 是候选项的 `SelectOption.value` | 按 `value` 补元数据；宿主已把 label 插进正文 |
| `ComposerSubmitted { id, value }` | Enter（`submit_on_enter`）或点发送；`busy` 时不触发 | 发消息，然后回写 `value: ""` |
| `ComposerCancelled { id }` | 候选未开时按 Esc，或 `busy` 时点「停止」 | 中断请求 / 决定是否清空草稿 |

Esc 是两级的：候选打开时只关候选（不发事件），否则才算取消——用户不会因为想关候选而丢草稿。事件里不带附件列表，提交时以节点当前的 `attachments` 为准。此外 `MentionInput` 默认 `accept_drops = true`（拖入文件回传 `UiEvent::FilesDropped`，见 §8.4；不需要时直接构造 `ViewNode::MentionInput` 并设 `accept_drops: false`）。

**`CodeEditor`：可编辑代码视图**（独立 `ViewNode::CodeEditor` 节点，非 `Widget` 槽）

```rust
// 便捷构造器（默认 rows = 12、line_numbers = true）；需要自定义 rows / line_numbers 时直接构造 ViewNode::CodeEditor
ui::code_editor("notes.code", &self.source, Some("rust"), false);
```

- 文本上限 **`MAX_CODE_EDITOR_LEN = 256 KiB` 字符**（`Textarea` 仍是 16 KiB），可视行数 `rows ∈ 1..=200`（`MAX_CODE_EDITOR_ROWS`），`line_numbers` 默认 `true`；
- `read_only = true` 时复用 `code-view` 渲染（行号 + 轻量高亮）；可编辑时使用等宽多行输入 + 行号槽 + 保存操作；
- 事件：`UiEvent::CodeEditorChanged { id, value }`（去抖 / 失焦回传）与 `UiEvent::CodeEditorSave { id, value }`（回车 / 保存触发）。

**`Image`：本地图片**（独立 `ViewNode::Image` 节点，非 `Widget` 槽）

```rust
// 便捷构造器（fit = Contain、width/height = None）；自定义宽高或缩放方式时直接构造 ViewNode::Image
ui::image("plugin:assets/preview.png", Some("预览图"));
```

- `src`（≤ 1024 字符）仅接受 `plugin:<包内相对路径>` 与 `file:<绝对路径>` 两种前缀；
- `plugin:` 限定在插件包内，`file:` 必须落在插件包、配置目录或该插件授权目录内（`canonicalize` 校验，越界软链拒绝），单文件上限 32 MiB；解析失败显示中文占位卡，绝不读取未授权文件；
- `fit` 支持 `ImageFit::{Contain, Cover, Fill}`，`width` / `height` 上限 4096 逻辑像素，支持可选 `id`（便于 `ViewPatchOp` 定位）。

**`Text.id`、`Page.shortcuts` 与 `Box.context_menu`**

```rust
// 带 id 的纯文本（可被 ViewPatchOp::AppendText / ReplaceNode 直接定位）
ViewNode::text_with_id("log.tail", "等待输出…");

// 页面级快捷键（≤ 24 条，页面获得焦点时生效，触发 UiEvent::Shortcut { id, key }）
// ShortcutSpec / ContextMenuItem 来自 melody_plugin_api
ui::page_with_shortcuts(
    Some(sidebar),
    vec![melody_plugin_api::ShortcutSpec {
        id: "cmd.clear".into(),
        key: "cmd+k".into(),
        label: Some("清屏".into()),
    }],
    content,
);

// 右键菜单容器（≤ 16 项，单项 label ≤ 128 字符，点击回传 UiEvent::ContextMenuAction { id, item_id }）
ui::context_menu_box(
    "log.box",
    vec![melody_plugin_api::ContextMenuItem {
        id: "copy".into(),
        label: "复制".into(),
        disabled: false,
    }],
    Spacing::Md,
    RadiusToken::Md,
    ui::text("右键打开菜单"),
);
```

**三个新原生槽**（`WidgetRegistry`；与 `markdown-preview` / `code-block` 同一套注册表，直接构造 `ViewNode::Widget`）

```rust
use melody_plugin_sdk::ViewNode;

// 代码视图（crates/melody-app/src/plugins/widgets/code_view.rs）：行号 + 轻量高亮 + 行选择「加入对话」
ViewNode::Widget {
    kind: "code-view".into(),
    id: "chat.code".into(),
    props: serde_json::json!({
        "code": snippet,              // 必填，上限 16 KiB（MAX_TEXT_LEN）
        "language": "rust",           // 可选
        "path": "src/main.rs",        // 可选，展示并随事件回传
        "start_line": 120,            // 可选，默认 1
        "selected": [122, 123],       // 可选，[from, to] 文件行号闭区间
    }),
};

// 差异视图（crates/melody-app/src/plugins/widgets/diff_view.rs）：Unified / Side-by-Side，冲突块逐块裁决
ViewNode::Widget {
    kind: "diff-view".into(),
    id: "notes.diff".into(),
    props: serde_json::json!({
        "diff": unified_diff,         // 必填，unified diff 文本（注意 Widget.props 协议上限 64 KiB）
        "path": "src/main.rs",        // 可选，展示用
        "mode": "side_by_side",       // 可选："unified" | "side_by_side"（兼容 "split"）
    }),
};

// 终端（crates/melody-app/src/plugins/widgets/terminal.rs）：alacritty_terminal VT 解析，对接 Sidecar terminal_output 流
ViewNode::Widget {
    kind: "terminal".into(),
    id: "notes.term".into(),
    props: serde_json::json!({
        "pane_id": "melody.demo:main", // 必填，与 Sidecar terminal_output 的 `<plugin_id>:<local>` 一致
        "title": "构建输出",           // 可选，头部标题
        "cols": 80,                    // 可选，20..=400（实测可视区后自动 resize）
        "rows": 24,                    // 可选，4..=200
    }),
};
```

| 槽 | 交互与回传机制 | 负载 / 帧说明 |
| --- | --- | --- |
| `code-view` | `UiEvent::WidgetEvent { event: "add_to_chat", .. }` | `{ path, from, to, language, text }` |
| `diff-view` | `UiEvent::WidgetEvent { event: "resolve_hunk", .. }` | `{ hunk_index, choice }`（`choice` 为 `"ours"` / `"theirs"` / `"both"`，`hunk_index` 从 0 起） |
| `terminal` | Sidecar NDJSON 双向帧（不走 `WidgetEvent`） | 插件推 `terminal_output`（单块 ≤ 64 KiB，宿主转录缓冲 1 MiB）；宿主回发 `terminal_input { pane_id, bytes }` 与 `terminal_resize { pane_id, cols, rows }` |

未注册的 `kind` 仍按现状降级成提示卡；`Widget.props` 与 `WidgetEvent.payload` 序列化上限均为 64 KiB。

### 8.4 接收本地文件拖放

三个节点可以接收系统拖入的文件 / 目录，拖入后宿主回传 `UiEvent::FilesDropped`。

```rust
// 聊天 / 评论输入框：默认就接收（拖文件 = 加附件）
ui::mention_input("composer", value, Some("拖文件进来即可添加附件"), attachments, suggestions, true, false)

// 通用容器：显式开启，id 同时是事件里的 target_id
ui::drop_box("inbox", Spacing::Md, RadiusToken::Lg, ui::text("把文件拖到这里"))

// 整页接收（侧栏 + 主内容区）
ui::page_with_drops("page-drop", Some(sidebar), content)
```

事件处理：

```rust
UiEvent::FilesDropped { target_id, paths } => {
    // paths 已是 canonicalize 后的绝对路径，已去重、已校验存在性
    for path in paths { self.attach(std::path::Path::new(&path)); }
}
```

- `paths` 上限 64 条、单条 4096 **字符**（路径可含中文，按字符而非字节计）；全部无效时宿主不派发事件。
- 拖拽悬停时宿主自动给落点加一层主题色底纹（`.bg(hover_color)`，避免 `border_1` 引起 1px 布局抖动）。
- 旧插件不受影响：`Box.accept_drops` 缺省 `false`、`Page.drop_target` 缺省 `None`。

### 8.5 子窗口与独立浮窗

sidecar 插件可以让宿主开真正的独立窗口（同一棵 `ViewNode` 树，独立 GPUI 窗口）。

```json
{"type":"open_window","request_id":1,"window_id":"preview","title":"预览","width":720,"height":480,"floating":true,"view":{…}}
{"type":"update_window","request_id":2,"window_id":"preview","view":{…}}
{"type":"close_window","request_id":3,"window_id":"preview"}
```

- `window_id` 用节点 id 规则（`[A-Za-z0-9._:-]`，≤128 字节；纯 ASCII，故字节数 == 字符数），插件内唯一；单插件最多 8 个窗口。
- 重复 `open_window` 同一个 `window_id` 是「聚焦 + 更新」，不会弹第二个窗口。
- 尺寸裁剪到 `240–3840 × 160–2160`；缺省 `720 × 480`；`floating: true` 置顶。
- 宿主把判定结果经 `host_action_result` 回填（`ok` / `error`），`request_id` 可省略。
- 窗口内的交互事件派发时带 `window_id`；主窗口不带该键。
- 用户点关闭按钮 → 你收到 `UiEvent::WindowClosed { window_id }`；该 id 之后不再有效。
- 插件停用 / 重载 / 卸载 / 崩溃 / 应用退出时，宿主自动关闭该插件名下所有窗口。

---

## 9. 进阶参考与常见坑

### 9.1 官方示例

| 示例 | 位置 | 演示内容 |
| --- | --- | --- |
| 本地文档库 | 本仓库 `plugins/example-notes` | `fs` 读写、递归目录树、Markdown 预览、`Canvas` 关联图、导出 4 个能力 |
| 联动助手 | 本仓库 `plugins/example-assistant` | `host:bus` 动态发现并调用其他插件的能力 |
| 独立插件仓库 | <https://github.com/Lhy723/melody-plugin-notes> | 单插件独立仓库、GitHub Actions 发版、上架官方市场 |

### 9.2 深入规范

- [`12-PLUGIN-SYSTEM-SPEC.md`](./12-PLUGIN-SYSTEM-SPEC.md) — 微内核架构、协议底座与 SDK 设计
- [`13-PLUGIN-LAYOUT-AND-NOTES-SPEC.md`](./13-PLUGIN-LAYOUT-AND-NOTES-SPEC.md) — `ViewNode::Page` 布局所有权与树/列表选中态
- [`14-PLUGIN-UI-POLISH-SPEC.md`](./14-PLUGIN-UI-POLISH-SPEC.md) — 渲染器视觉规范与控件尺寸
- [`15-PLUGIN-HUB-AND-MARKETPLACE-SPEC.md`](./15-PLUGIN-HUB-AND-MARKETPLACE-SPEC.md) — 插件中心与市场索引协议
- [`16-MARKETPLACE-INSTALL-SPEC.md`](./16-MARKETPLACE-INSTALL-SPEC.md) — 一键安装 / 更新 / 卸载与解压安全
- [`18-PLUGIN-UI-V2-SPEC.md`](./18-PLUGIN-UI-V2-SPEC.md) — 插件 UI 与动效协议 V2：布局原语、业务组件与声明式动效
- [`19-PLUGIN-SIDECAR-AND-UI-V3-SPEC.md`](./19-PLUGIN-SIDECAR-AND-UI-V3-SPEC.md) — 伴生进程、增量推流与 UI V3：运行形态分级、四项高危权限、`ViewPatchOp`、原生槽
- [`../README.md`](../README.md) — 宿主构建、测试与打包命令

### 9.3 常见坑

1. **`render` 里做重 I/O**：`render` 在启动 / 热重载时调用，负责产出初始视图；之后界面由你返回的视图树驱动（事件里返回 `Some(view)` 才替换，`None` 表示保持不变）。磁盘/总线操作放到 `on_start`、`dispatch`、`invoke` 里，`render` 只读状态。
2. **写死 `root = 0`**：用户换授权目录后会读写到旧根，务必用 `host::fs::root_index`。
3. **把中文路径塞进节点 id**：节点 id 只允许 ASCII；用一张 `id → 路径` 映射表，像 `example-notes` 那样。
4. **忘记声明权限**：`host::fs` 没有 `fs_read` / `fs_write` 会返回 `permission_denied`，界面上看起来就是「什么都没发生」。
5. **在 `plugin.toml` 里写 `icon = "assets/icon.svg"` 但没把文件打进包**：图标会静默回退，不报错——发布前用解压后的包目录再检查一次。
6. **版本号不升**：市场按 `plugin.toml` 的 `version` 与索引条目比较，不升版本用户永远看不到「更新」。
7. **用 `unwrap` 读设置**：设置项可能缺失、类型可能被旧配置污染；一律用 `setting_text` / `setting_bool` / `setting_number` 的降级语义。
8. **在插件里起线程或计时器**：`wasm32-unknown-unknown` 没有可用实现，且会破坏「空闲零 CPU」的宿主红线。

---

*本手册与宿主源码同步维护。如果发现示例与 `crates/melody-plugin-sdk` 不一致，以源码为准并提 issue。*
