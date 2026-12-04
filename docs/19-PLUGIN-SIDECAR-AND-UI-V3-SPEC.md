# PL-19 · 插件伴生进程（Sidecar）与 UI V3 规范

> **定位**：在 **WASM 微内核不变**的前提下，给插件系统补三块能力：① 运行形态分级——插件可以选择以**平台原生伴生进程**（sidecar）运行，用 stdin/stdout NDJSON 双向帧与宿主通信；② **增量局部更新**——插件不再只能整树替换，可以按节点 id 提交补丁；③ **UI V3 节点与原生槽**——可拖拽分栏、可关闭标签页、虚拟列表、`@` 提及输入框，以及 `code-view` / `diff-view` / `terminal` 三个宿主原生高阶槽。
>
> **状态**：**协议层已落地，运行时待接入**。`melody-plugin-api` 里的 `RuntimeTier` / `sidecar_entries` / 四项高危权限 / `ViewPatchOp` / `Split` / `Tabs` / `VirtualList` / `MentionInput` / 6 个新事件已经落到代码（`11080be`，PL-19 Phase 1）；sidecar 进程托管、NDJSON 传输、补丁的宿主应用与三个新原生槽**尚未实现**，本文对应章节明确标注「规范 / 待接入」。插件系统母文档见 [`12-PLUGIN-SYSTEM-SPEC.md`](12-PLUGIN-SYSTEM-SPEC.md)，UI V2 见 [`18-PLUGIN-UI-V2-SPEC.md`](18-PLUGIN-UI-V2-SPEC.md)，市场与安装见 [`15-PLUGIN-HUB-AND-MARKETPLACE-SPEC.md`](15-PLUGIN-HUB-AND-MARKETPLACE-SPEC.md) / [`16-MARKETPLACE-INSTALL-SPEC.md`](16-MARKETPLACE-INSTALL-SPEC.md)，开发者上手见 [`PLUGIN-DEVELOPER-GUIDE.md`](PLUGIN-DEVELOPER-GUIDE.md) 第 8 章。

## 0. 本规范与代码现状的边界

先把「已经是什么」和「将要变成什么」分清楚，避免文档与代码打架。

| 能力 | 代码现状（已核对 `11080be` 的源码） | 本文的处理 |
| --- | --- | --- |
| 运行形态 | `melody-plugin-api` 已有 `RuntimeTier::{Wasm, Sidecar}`，清单字段 `runtime_tier`，默认 `Wasm` | 已落地：§1.1 / §1.5 |
| 平台入口 | `PluginManifest.sidecar_entries: BTreeMap<String, String>`（逻辑名 → 包内相对路径），键规则与路径校验已生效 | 已落地：§1.2 / §1.3；**平台选择与回退是规范**（§1.4） |
| sidecar 传输 | **不存在**：`melody-plugin-host` 只有 Wasmtime 路径，没有 spawn / NDJSON / 生命周期托管 | 规范（§1.6 / §6）：按本文实现 |
| 权限 | `PermissionSpec` 已加 `pty` / `background_daemon` / `local_server` / `os_automation` 四个 `bool`（默认关闭）；宿主能力入口未接 | 权限声明已落地（§2）；能力实现待接入 |
| 视图更新 | `melody-plugin-api/src/patch.rs` 已有 `ViewPatchOp` + `apply_patches`（克隆 + 末尾整树 `validate`），并从 SDK 再导出 | 已落地：§3.1–§3.4；**宿主推送 / 合批属规范**（§3.5） |
| `Split` | 已有 `id` / `direction` / `resizable` / `ratio`、`SplitDirection`、`is_interactive()` 为 `resizable`、事件 `SplitResized` | 已落地：§4.1（渲染层待接入） |
| `Tabs` | `Tabs` 本身未变；`TabSpec` 新增 `closable` 与 `dirty`；事件 `TabClosed` | 已落地：§4.2（渲染层待接入） |
| `VirtualList` | 已有 `{ id, stick_to_bottom, children: Vec<ViewNode> }`，子节点 ≤ `MAX_VIRTUAL_LIST_CHILDREN = 2000` | 已落地：§4.3（渲染层待接入） |
| `MentionInput` | 已有 `{ id, value, placeholder, attachments: Vec<String>, suggestions: Vec<SelectOption>, submit_on_enter, busy }`；4 个事件已加 | 已落地：§4.4（渲染层待接入） |
| 原生槽 | `WidgetRegistry`、`WidgetEntry`、`parse_widget_props`、`WidgetError` 已存在；`WidgetKind` 仍只有 `markdown-preview` / `code-block` | 注册表机制不动，三个新槽是规范（§5） |
| 文本节点定位 | `Text` **没有** `id` 字段，`patch.rs` 的 `node_id()` 不含 `Text`——纯文本节点不可被补丁定位 | 如实写入 §3.2（这是最容易踩的坑） |
| 体积与条目上限 | 包 ≤ 32 MiB、解压 ≤ 64 MiB、条目 ≤ 64、入口 ≤ 64 MiB、`settings.json` ≤ 512 KiB、清单 ≤ 256 KiB、`Widget.props` ≤ 64 KiB、视图深度 32 | **沿用**（§6.4） |

> 本文所有新字段一律 `#[serde(default)]` / `skip_serializing_if`：旧插件 JSON 缺字段时落到现有语义，新宿主必须能加载旧插件。

## 1. 插件运行形态分级

### 1.1 两种 tier

```rust
// crates/melody-plugin-api/src/manifest.rs（已落地）
pub enum RuntimeTier {
    #[default]
    Wasm,      // 进程内 WASM 沙箱
    Sidecar,   // 包内原生进程，由宿主拉起并托管生命周期
}

pub struct PluginManifest {
    // …
    #[serde(default)]
    pub runtime_tier: RuntimeTier,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sidecar_entries: BTreeMap<String, String>,
}
```

| 维度 | `Wasm`（默认） | `Sidecar` |
| --- | --- | --- |
| 清单写法 | 省略 `runtime_tier` | `runtime_tier = "sidecar"` |
| 产物 | 一份 `plugin.wasm` 跨 macOS / Windows / Linux | 每个平台一个原生可执行文件 |
| 隔离 | 沙箱内：fuel 配额、2 s 墙钟、256 MiB 线性内存 | 操作系统进程：独立地址空间，权限由 OS + 宿主授权共同约束 |
| 通信 | FFI 信封（`plugin_alloc` / `plugin_render` / `plugin_dispatch`…），`ABI_VERSION = 1` | stdin / stdout NDJSON 帧，`protocol = 1`（与 WASM ABI 独立编号，**待接入**） |
| 能力 | `host:*` 导入模块 | `host:*` 能力经同一通道以控制帧请求（**待接入**） |
| 适合 | 90% 的界面型 / 轻逻辑插件 | 需要本机能力：PTY、文件监听、常驻索引、系统自动化、本地服务 |
| 旧包 | 零改动（不写 `runtime_tier` 即 `wasm`） | 需要重新打包 |

`RuntimeTier` 只决定**宿主怎么启动插件**；`ViewNode` 树、`UiEvent`、权限与校验规则在两种 tier 下完全一致——渲染层不知道也不关心插件跑在哪里。

> 为什么是 `runtime_tier` 而不是 `runtime`：`PluginManifest` 没有 `rename_all`，字段名即 TOML 键名。`runtime` 太容易和「运行时错误 / 运行时长」混淆，落地时选了 `runtime_tier`。**兼容性提示**：写 `runtime = "sidecar"` 不会报错（未知字段被忽略），插件会以 `wasm` 档位加载——这是最隐蔽的配置错误，打包检查清单里要专门核一遍（§7.6）。

### 1.2 `sidecar_entries` 的键规则

```rust
// crates/melody-plugin-api/src/manifest.rs（已落地）
pub const MAX_SIDECAR_KEY_LEN: usize = 64;

/// 逻辑名：`[a-z0-9_-]+`，1..=64 字节，首尾不能是 `-` / `_`。
pub fn is_valid_sidecar_key(key: &str) -> bool;
```

- 键是**逻辑名**，不是路径：长度 1..=64，只含小写字母 / 数字 / `-` / `_`，且**首尾不能是 `-` / `_`**（`worker` 与 `macos-aarch64` 都合法）。规则只保证「非空、不以分隔符开头结尾、能安全拼进日志与文件名」，不承担语义校验。
- 值是**包内相对路径**，与 `entry` 同一套 `is_safe_relative_path` 校验；**无论 `runtime_tier` 是什么都会校验**（声明了就必须是合法路径，写错不会因为「当前是 wasm 档」被放过）。
- 空表不参与序列化：`sidecar_entries = {}` 回写 TOML 时不会凭空多出一段，旧清单往返逐字节稳定。

**平台键约定（规范）**：键的语义由宿主运行时消费，约定按 `<os>-<arch>` 命名，让宿主能按当前平台选入口：

```toml
[sidecar_entries]
macos-aarch64 = "bin/notes-macos-aarch64"
macos-x86_64 = "bin/notes-macos-x86_64"
windows-x86_64 = "bin/notes-windows-x86_64.exe"
linux-x86_64 = "bin/notes-linux-x86_64"
```

这些键都满足 `[a-z0-9_-]+` 且首尾不是 `-` / `_`（全小写）。`os ∈ {macos, windows, linux}`、`arch ∈ {aarch64, x86_64}`，当前宿主识别 2 × 2 = 4 个键。

> 为什么不把键规则写死成 `<os>-<arch>`：清单校验是**纯格式**校验，不该绑死平台枚举——未来加 `linux-riscv64`、或插件需要 `daemon-index` 这类非平台用途的进程（见 §7.4），都不应该让旧宿主拒绝整份清单。平台选择规则放在运行时，格式规则放在协议层，两者分层。

### 1.3 路径安全校验（已落地）

`sidecar_entries` 的每个值都过 `is_safe_relative_path`：

| 规则 | 依据 |
| --- | --- |
| 非空、≤ 512 字节（`MAX_ENTRY_PATH_LEN`） | `is_safe_relative_path` |
| 无 NUL、无 `\`、不以 `/` 开头 | 同上（反斜杠在 Unix 是普通字符、Windows 是分隔符，跨平台歧义一律拒绝） |
| 按 `/` 分段后每段非空、不等于 `.` / `..`、只含 ASCII 字母数字与 `.` `-` `_` | 同上 |

运行时加载入口时，还要按现有 `entry` 的发现流程再补三步（`crates/melody-core/src/plugin.rs` 已有同样的实现，sidecar 直接复用）：

1. `symlink_metadata` 拒绝符号链接（`PluginError::UnsafeEntry`）；
2. 必须是普通文件、非空、≤ 64 MiB（`MAX_PLUGIN_ENTRY_BYTES`）；
3. 纵深防御：`canonicalize(包目录)` 与 `canonicalize(目标)`，要求 `canonical_target.starts_with(canonical_dir)`（`PluginError::PathTraversal`）。

第 3 步是防「包内软链指向包外」的关键：前两步只看字符串与文件类型，挡不住包内已经存在的 symlink，`canonicalize` 会把它解到真实路径再比对。

> **可执行位（真实约束）**：现有安装引擎解压时「全部条目以普通文件写出，**不还原任何权限位**」（[`16-MARKETPLACE-INSTALL-SPEC.md`](16-MARKETPLACE-INSTALL-SPEC.md) §4.4）。因此 macOS / Linux 上 sidecar 二进制解压后没有 `+x`。宿主必须在 spawn 之前显式 `fs::set_permissions(0o755)`，而不是在打包时「期待 zip 保留权限位」。Windows 按扩展名 `.exe` 识别，不需要位。

### 1.4 平台选择与回退（规范，待接入）

```text
runtime_tier = "sidecar"
      │
      ├─ sidecar_entries 命中 <当前 os>-<当前 arch> → 用该路径
      ├─ 未命中 → 回退 manifest.entry
      └─ entry 也不是可执行文件 → 启动失败 → Faulted（错误里写明缺哪个平台键）
```

- 回退是**有意的降级**：只发布 macOS 版本的插件在 Windows 上会尝试 `entry`，失败后进入 `Faulted` 并在插件中心显示「缺少 windows-x86_64 入口」。
- 回退同样要过 §1.3 的全部校验；`entry` 默认是 `plugin.wasm`，所以一个 sidecar 插件若既没写 `sidecar_entries` 也没改 `entry`，几乎必然启动失败——这是可接受的（错误可诊断），打包检查清单会拦住。
- 不允许「按路径猜平台」：不接受 `bin/notes-macos` 这种约定式命名，只认键。

### 1.5 旧清单的解析行为（已落地）

| 输入 | 行为 |
| --- | --- |
| 完全没有 `runtime_tier` / `sidecar_entries` | `runtime_tier = Wasm`、`sidecar_entries` 为空；回写 TOML 不含 `[sidecar_entries]` |
| `runtime_tier = "wasm"` + 非空 `sidecar_entries` | **合法**：表照常解析与校验，只是不被使用（便于插件同时发布两种形态） |
| 键非法 / 值不是安全相对路径 | 整份清单校验失败（`ManifestError::InvalidSidecarEntry`） |
| 未知的 `runtime_tier` 取值（如 `"native"`） | 反序列化失败（枚举无 `other` 分支）——故意如此，避免拼错的档位被静默当成 `wasm` |

### 1.6 通信形状（规范，待接入）

```text
宿主进程                                     sidecar 子进程
──────────────────────────────────────────────────────────────
stdin   ── NDJSON 帧（init / render / event / settings_changed / resync / shutdown） ──▶
stdout  ◀── NDJSON 帧（ready / view / patch / log / fault） ──
stderr  ◀── 自由文本日志（旁路终端输出，不参与协议解析） ──
```

- **一行一帧**：`\n` 分隔，行内不允许裸换行（JSON 字符串里的换行必须转义）；单帧 ≤ 1 MiB。
- **stdout 只走协议**：插件打印的任何非协议文本都会被视为脏数据帧（宿主记一条错误并丢弃该行）；日志一律走 stderr。
- **旁路终端输出**：stderr 按行收集，写入该插件的运行日志（插件中心「错误详情」可见）。与 WASM 的宿主日志同级，不影响视图。
- **请求-应答**：宿主同一时刻只向插件发一个在途请求（`render` / `event`），帧里带 `seq`；插件的 `view` 帧回显 `seq`，宿主据此丢弃过期应答。
- **推流**：`patch` 帧**不需要**请求即可推送（§3.5），这是 sidecar 相对 WASM 的关键增量——WASM 侧要等下一次 `render` / `dispatch` 才能交付新视图。

帧类型（`protocol = 1` 的最小集）：

| 方向 | `type` | 字段 | 说明 |
| --- | --- | --- | --- |
| 宿主 → 插件 | `init` | `protocol`、`plugin_id`、`plugin_dir`、`config_dir`、`authorized_dirs`、`settings` | 进程启动后第一帧，随后宿主立即发 `render` |
| 宿主 → 插件 | `render` | `seq`、`context` | 首次渲染 / 热重载 |
| 宿主 → 插件 | `event` | `seq`、`event`（`UiEvent` 原样 JSON） | 用户交互回传 |
| 宿主 → 插件 | `settings_changed` | `settings` | 等价 `Plugin::on_settings_changed` |
| 宿主 → 插件 | `resync` | 无 | 补丁丢失 / 非法，要求整树重发 |
| 宿主 → 插件 | `shutdown` | 无 | 优雅退出（§6.1） |
| 插件 → 宿主 | `ready` | `protocol`、`plugin_version` | `init` 之后 5 s 内必须发出，否则启动失败 |
| 插件 → 宿主 | `view` | `seq?`、`revision`、`view` | 整树提交；`revision` 单调递增 |
| 插件 → 宿主 | `patch` | `base_revision`、`revision`、`ops` | 增量补丁（§3） |
| 插件 → 宿主 | `log` | `level`、`message` | 结构化日志（stderr 的补充） |
| 插件 → 宿主 | `fault` | `message` | 插件自认故障：宿主进入 `Faulted`，进程不立刻杀（便于抓日志） |

未知 `type` 记一条日志后丢弃（向前兼容）；非法 JSON、超长行、缺必填字段**不得恢复**，直接进入 `Faulted`（§6.2）。

## 2. 四项高危权限

### 2.1 总表

四项**已落到 `PermissionSpec`**（`#[serde(default)]` 的 `bool`，默认关闭），全部标记**高风险**：插件中心用 danger 色调徽章 + 「高危」字样，与普通权限徽章区分；启用插件时逐项列出并要求确认。

| 权限键 | 一句话语义 | 典型用途 | 风险等级 | 授权文案建议（插件中心展示） |
| --- | --- | --- | --- | --- |
| `pty` | 申请伪终端会话，**以你的身份运行任意命令** | 内置终端面板、`git` / `ssh`、REPL | 高 | 「允许《X》在你的电脑上启动终端会话，并以你的用户身份执行任意命令（可读写文件、访问网络）。」 |
| `background_daemon` | 注册开机自启的后台守护进程 | 文件索引守护、实时同步、剪贴板监听 | 高 | 「允许《X》注册开机自启的后台进程，即使你关闭主窗口也会继续运行，直到你在插件中心停用它。」 |
| `local_server` | 在本机监听端口（HTTP / WebSocket 服务） | 本地 API、OAuth 回调、与浏览器扩展 / 移动端通信 | 高 | 「允许《X》在本机开放网络端口，本机上的其他程序与网页可以访问该端口。」 |
| `os_automation` | 通过宿主驱动系统自动化（AppleScript / 无障碍接口） | 控制其他应用、模拟按键、读写剪贴板、读取界面内容 | 高 | 「允许《X》控制其他应用与系统界面：它可以读取屏幕内容并模拟你的操作。」 |

```toml
[permissions]
pty = true
background_daemon = false
local_server = false
os_automation = false
```

### 2.2 `pty`

- **语义**：申请一个 PTY 会话（伪终端主 / 从对），宿主把从端交给子进程（shell 或任意命令），主端的读写由插件经宿主能力完成。会话**继承宿主的用户身份**，等价于用户自己在终端里敲命令。
- **不包含**：不授予文件系统访问（那是 `fs_*`）、不授予后台驻留（那是 `background_daemon`）。但通过终端可以间接做到这两件事，所以**风险按最高档处理**。
- **典型用途**：`terminal` 原生槽（§5.4）、在插件页里跑 `git status`、交互式 REPL。
- **宿主约束（待接入）**：会话数上限 8；每个会话必须绑定一个可见的 `terminal` 槽或被显式关闭；插件停用 / 卸载时回收全部会话（杀进程组）。
- **未授予**：`host:pty` 返回 `permission_denied`；`terminal` 槽降级为「需要终端权限」提示卡。

### 2.3 `background_daemon`

- **语义**：允许注册**开机自启**的后台守护进程（清单里的写法就是这个名字），以及让 sidecar 在插件页面关闭后继续存活、spawn 不随前台请求结束的子进程。没有这个权限时，宿主停止插件会**连同子进程组一并终止**（§6.1）。
- **不包含**：不授予绕过优雅退出的特权；宿主自身的退出流程（§6.1）对任何插件都一样。
- **典型用途**：常驻索引、文件监听、增量同步。
- **宿主约束（待接入）**：同一插件的后台进程数 ≤ 1；后台驻留期间仍受「空闲 0% CPU」约束（§6.5）；「开机自启」由宿主统一注册（launchd / 启动项），插件不得自己写系统自启项。
- **未授予**：后台驻留请求返回 `permission_denied`；sidecar 若在最后一次请求结束后仍拒绝退出，宿主按超时强杀。

### 2.4 `local_server`

- **语义**：允许在本机回环地址（`127.0.0.1` / `::1` / `localhost`）监听端口，并接受来自本机的连接。
- **不包含**：不允许监听 `0.0.0.0` / `::` 等非回环地址（即使声明了权限也拒绝）；不授予对外网访问（那是 `http_domains`）。
- **典型用途**：OAuth 授权码回调、给浏览器扩展提供本地 API、与移动端配对。
- **宿主约束（待接入）**：端口由宿主分配或校验（避免抢占常用端口）；同一插件监听端口数 ≤ 4；插件停用即关闭全部监听。
- **未授予**：监听请求返回 `permission_denied`。

### 2.5 `os_automation`

- **语义**：允许通过宿主驱动系统自动化通道——macOS 的 AppleScript / 辅助功能（AX），Windows 的 PowerShell / UI Automation。这是**能读到其他应用窗口内容**并**替你操作**的能力。
- **不包含**：不授予屏幕录制（系统级 TCC 授权，宿主不代申请）；不授予 root / 管理员提权。
- **典型用途**：一键整理窗口、从其他 App 抓取信息、自动填表。
- **宿主约束（待接入）**：每次调用都要有明确的动作描述（写入插件日志）；macOS 首次使用会触发系统授权弹窗，用户拒绝后插件必须降级而不是重试轰炸。
- **未授予**：自动化调用返回 `permission_denied`。

### 2.6 未授予时的统一规则

1. **能力级拒绝，不是加载级拒绝**：插件照常加载、界面照常渲染；只有调用对应能力时返回 `{"ok":false,"code":"permission_denied"}`。
2. **界面可见**：插件中心列出「未授予：pty / os_automation」；插件页里依赖该能力的功能以禁用态 + 说明呈现（由插件自己处理，宿主不替它隐藏节点）。
3. **撤销即生效**：用户在插件中心关掉某项权限，宿主立即停用对应能力（关闭已有 PTY / 监听端口 / 自动化会话），并让插件重新渲染。
4. **声明 ≠ 授予**：清单里的 `pty = true` 只是「我需要」，是否真的能用取决于用户确认；插件必须在收到 `permission_denied` 时优雅降级，而不是把它当成 bug 重试。

> sidecar 直接在 OS 里跑，宿主无法从系统层面阻止它调用 `std::process::Command`——授权契约仍以用户确认为准，宿主的职责是**声明可见 + 能力闸门 + 运行时检测**（例如没有 `pty` 却渲染 `terminal` 槽时降级并记错误）。这一限制必须写进插件审核与市场描述。

## 3. 增量局部更新协议

### 3.1 五种操作（已落地）

```rust
// crates/melody-plugin-api/src/patch.rs
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ViewPatchOp {
    ReplaceNode { id: String, node: ViewNode },
    AppendText { id: String, delta: String },
    SetWidgetProps { id: String, props: serde_json::Value },
    InsertChild { parent_id: String, index: usize, node: ViewNode },
    RemoveNode { id: String },
}
```

wire 形状（`ops` 数组）：

```json
[
  { "op": "append_text", "id": "notes.log", "delta": "第 42 行\n" },
  { "op": "set_widget_props", "id": "notes.diff", "props": { "old": "…", "new": "…" } },
  { "op": "insert_child", "parent_id": "notes.list", "index": 3,
    "node": { "type": "text", "content": "新行" } },
  { "op": "remove_node", "id": "notes.row.7" },
  { "op": "replace_node", "id": "notes.status",
    "node": { "type": "badge", "label": "完成" } }
]
```

| 操作 | 目标节点 | 前置条件与行为 |
| --- | --- | --- |
| `replace_node` | 任意**带 id** 的节点 | 深度优先先序找到第一个同 id 节点并整段替换。**可以替换根节点**（根有 id 时），替换后根就是新节点 |
| `append_text` | 带 id 且**有主文本字段**的节点 | 追加到主文本字段末尾（见下表）；字段是 `Option` 且为 `None` 时报类型不匹配，**不做隐式回退**；`delta` 可为空串（no-op） |
| `set_widget_props` | `Widget` 节点 | **整块替换** `props`，不做字段合并（合并语义依赖 JSON 深合并规则，容易产生意外）；新 props 由末尾整树校验把关（必须是对象、≤ 64 KiB） |
| `insert_child` | `VStack` / `HStack` / `Grid` / `VirtualList` | `index` 必须 `≤ 子节点数`（等于子节点数即追加）；`VirtualList` 插入后 ≤ 2000 个子节点、`Grid` ≤ 120 |
| `remove_node` | 任意**带 id** 的非根节点 | 连同子树一起移除；**不允许删根**（`PatchCannotRemoveRoot`） |

`insert_child` 不支持 `Split` / `Page`（固定槽位容器）与 `Box` / `Scroll` / `Card` / `Modal`（单子节点包装）——这些用 `replace_node` 整段替换即可，按下标寻址对它们没有语义。

### 3.2 按 id 定位的规则（已落地）

1. **补丁只认 id，不认路径**。路径会随树结构变化而失效，而 id 在 V2 就是全局唯一（`Page` 的侧栏与主内容区共享同一集合），天然是稳定定位符。
2. **可定位的节点**（`node_id()` 的完整清单）：`Button` / `Input` / `Textarea` / `MentionInput` / `Switch` / `Tabs` / `List` / `Tree` / `Checkbox` / `Select` / `Slider` / `Breadcrumb` / `Accordion` / `Pagination` / `Modal` / `Widget` / `Canvas` / `Presence` / `VirtualList`，以及 `id` 非空的 `Box` 与 `Split`。
3. **纯展示节点不可定位**：`Text`、`VStack`、`HStack`、`Card`、`Alert`、`Table`、`Skeleton`、`Avatar` 等没有 id 的节点命中不到，只会得到 `ViewError::PatchNodeNotFound`。
   - **这是最容易踩的坑**：想流式追加一段纯文本，`Text` 没有 id、补不了；可用的落点是「带 id 且有主文本字段」的节点（见 3.3），或者把这段文本放进 `VirtualList` 的 `children` 里用 `insert_child` 追加。
   - 如果确实需要「给纯文本一个补丁锚点」，做法是把它包进带 id 的容器（`Box { id, ... }`）再用 `replace_node` 换整段，而不是给 `Text` 偷偷加 id——协议层不为补丁单独扩 `Text`，避免两套 id 语义。
4. **深度优先、先序遍历的第一个同 id 节点生效**。视图校验本身保证 id 全局唯一，因此正常不会有歧义；一旦有，说明这棵树本来就非法。
5. **一批 ops 串行应用**，后面的 op 能看到前面的结果（先 `insert_child` 再 `replace_node` 命中刚插入的节点是合法的），整批等价于一次小型事务脚本。

### 3.3 `append_text` 的合法目标与上限

主文本字段（`text_field_mut()` 的完整清单）：

| 节点 | 追加到 |
| --- | --- |
| `Text` | ❌ 不可定位（没有 id） |
| `Button` | `label` |
| `Badge` | `label` |
| `Alert` | `title`（不碰 `description`：多文本字段只认主字段，避免同一补丁出现两种解释） |
| `Card` | `title`（`None` 时报类型不匹配） |
| `Empty` | `title` |
| `Progress` | `label`（`None` 时报类型不匹配） |
| `Switch` / `Checkbox` | `label` |
| `Modal` | `title` |
| `Input` / `Textarea` / `MentionInput` | `value` |

上限只有一条，且是**字符数**口径（与 `validate()` 的文本上限一致）：

```text
目标字段当前字符数 + delta 字符数 > MAX_TEXT_LEN（16 Ki 字符）→ PatchTextTooLong，整批失败
```

不存在「单条 delta 上限」或「单批累计上限」：宿主只按最终长度判断。传输层的单帧 ≤ 1 MiB（§1.6）会顺带限制一次能塞多少条 op，但那是帧边界，不是补丁语义。

**超限不让宿主截断**：截断会静默丢数据，而丢日志 / 丢对话内容是用户无法察觉的错误。整批失败 + `resync` 是更诚实的行为。插件侧的正确姿势是「环形缓冲」：追加前先 `remove_node` / `replace_node` 裁掉旧行。

### 3.4 原子性与末尾整树校验（已落地）

```rust
pub fn apply_patches(root: &mut ViewNode, ops: &[ViewPatchOp]) -> Result<(), ViewError> {
    let mut staged = root.clone();          // 1. 只在副本上改
    for op in ops { apply_one(&mut staged, op)?; }   // 2. 任一失败 → 直接返回，root 不变
    staged.validate()?;                      // 3. 末尾整树校验（不是子树）
    *root = staged;                          // 4. 全部成功才整体写回
    Ok(())
}
```

第 3 步不可省：补丁可以拼出「每条单独看合法、合起来非法」的树——重复 id、层数超限、`Widget.props` 不是对象。校验口径与整树提交**完全相同**（同一个 `ViewNode::validate()`），不存在「补丁绕过校验」的后门。

失败一律不动原树，错误类型化：

| `ViewError` | 含义 |
| --- | --- |
| `PatchNodeNotFound(id)` | 节点不存在 **或该节点没有 id** |
| `PatchTypeMismatch { op, node }` | 操作与目标类型不匹配（对 `Tabs` 做 `append_text`、对 `Button` 做 `set_widget_props`…） |
| `PatchIndexOutOfBounds { index, len }` | `insert_child` 的 `index > 子节点数` |
| `PatchCannotRemoveRoot` | `remove_node` 指向根节点 |
| `PatchTextTooLong` | 追加后超过 16 Ki 字符 |
| `DuplicateId` / `Invalid { .. }` / `TooDeep` | 末尾整树校验失败（与整树提交同一套错误） |

### 3.5 宿主何时唤醒重绘（规范，待接入）

```text
sidecar stdout ──▶ 读取线程（按行解析）──▶ 有界队列（容量 64）──▶ wake_callback ──▶ 渲染帧
                                              │
                                    队列满 → 丢 patch + 置 resync 标记（不阻塞插件写入）
```

- **推流队列**：每个 sidecar 一条有界 `mpsc`（容量 64），只存已解析的帧。读取线程**不做**树操作——它不知道当前视图是什么，也不该知道。
- **`wake_callback`**：读取线程投递成功后调用一次唤醒回调（GPUI 的 `cx.notify()` 一类），把「有帧了」交给渲染线程。**没有定时器、没有轮询**：没有帧就没有唤醒，空闲 0% CPU 由此而来。
- **合批应用**：渲染线程每帧开始前把队列**一次排空**，把连续 `patch` 合并成一条 apply 序列，然后统一 apply + `validate` + 重绘。**一帧最多重绘一次**——插件以 1000 帧 / 秒推补丁，界面也只按刷新率重绘。
- **`revision` 必须连续**：`patch.base_revision` 等于宿主当前 `revision` 才应用，否则丢弃并回 `resync`（补丁链断了只能整树重来）；`view` 帧可以随时重置链。
- **背压**：队列满时丢弃新到的 `patch`（保留 `view` / `fault` / `log`）并置 `resync`。宁可让插件下一次整树重发，也不让宿主阻塞在插件写入上。
- **顺序**：同一插件的帧严格保序（单读取线程 + 单队列）；不同插件互不阻塞。
- **空闲判定**：队列空 + 无进行中的动效（`motion::is_running()` 全 false）→ 不请求帧、不设超时，CPU 归零。与 V2 的动效约束是同一条红线。

> 现状：`apply_patches` 只是纯函数，宿主渲染层与 SDK 的 `dispatch` 还只会整树替换。接入时**不要**把 `apply_patches` 放到读取线程里跑（会与渲染线程抢树），正确位置是渲染线程的合批阶段。

### 3.6 与整树提交的关系

| 场景 | 推荐方式 |
| --- | --- |
| 用户点了按钮，界面变了一块 | `dispatch` / `event` 返回整树，或返回 `None` 再推一条 `patch` |
| 高频流（日志 / 聊天 token / 终端镜像） | 推 `patch`，每次只追加 |
| 结构性大改（切页面、换 tab 内容） | 整树 `view`，别用一堆补丁去拼 |
| 补丁失败 / 收到 `resync` | 立刻整树 `view` |

整树提交**永远是兜底路径**，也是唯一能改变根节点形状的方式（根没有 id 时）。

## 4. UI V3 节点

### 4.1 `Split`：可拖拽分栏（已落地）

```rust
pub enum SplitDirection {
    #[default]
    Horizontal,   // 左右分栏（首侧在左）
    Vertical,     // 上下分栏（首侧在上）
}

ViewNode::Split {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<String>,          // resizable = true 时必填、全局唯一
    #[serde(default)]
    direction: SplitDirection,   // 默认 Horizontal
    #[serde(default)]
    resizable: bool,             // 默认 false
    first: Box<ViewNode>,
    second: Box<ViewNode>,
    #[serde(default = "default_split_ratio")]
    ratio: f32,                  // 0.05..=0.95
}
```

| 字段 | 默认 | 规则 |
| --- | --- | --- |
| `id` | `None` | `resizable = true` 时必填（否则宿主无法把拖动结果回报给具体哪一个分栏）；提供即参与全局唯一性校验 |
| `direction` | `Horizontal` | 只影响分隔条方向与拖拽轴；旧插件不传 → 与 V2 完全一致 |
| `resizable` | `false` | `true` 时宿主绘制分隔条 + 命中带，支持拖拽；`is_interactive()` 也据此返回 `true` |
| `ratio` | `0.5` | 首侧占比，`0.05..=0.95`；越界整树校验失败 |

**事件**：`UiEvent::SplitResized { id, ratio: f32 }`。

- 触发时机：**拖拽结束（pointer up）时回传一次**；`ratio` 校验范围是 `0.0..=1.0`（`UiEvent::validate`）；
- 拖拽过程中宿主只更新分隔条的**本地视觉位置**，不重建视图树、不发事件——否则拖一次会打出上百个事件，把增量协议的意义抵消掉；
- 插件收到后应回写一个落在 `0.05..=0.95` 内的 `ratio`（`Split` 的校验比事件更严），下一次渲染以新比例为准；
- `resizable = false` 时不发任何事件，行为与 V2 一致。

### 4.2 `Tabs`：可关闭与未保存标记（已落地）

```rust
ViewNode::Tabs {                     // Tabs 本身没有新字段
    id: String,
    tabs: Vec<TabSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    selected: Option<String>,
}

pub struct TabSpec {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge: Option<String>,
    #[serde(default)]
    pub closable: bool,   // V3：这一页显示关闭按钮
    #[serde(default)]
    pub dirty: bool,      // V3：这一页有未保存修改（宿主画小圆点）
}
```

| 字段 | 默认 | 说明 |
| --- | --- | --- |
| `TabSpec.closable` | `false` | **按标签**控制，不是整个 `Tabs`：同一组里可以只有部分页可关（例如首页固定、草稿页可关） |
| `TabSpec.dirty` | `false` | 为 `true` 时标签文案后显示 6px 圆点，提示未保存 |

规则：

- 点击关闭按钮**只发事件、不自动移除**：标签列表由插件维护（`selected` 必须命中已有标签的校验不变）；
- `dirty = true` 时宿主**不**弹确认：需要确认时插件用自己的 `Modal`（V2 已有），宿主不替它决定交互；
- 关闭按钮的点击**不改变 `selected`**；
- 插件收到 `TabClosed` 后如果删掉了最后一个标签，下一帧的 `Tabs` 会因为「至少一个标签页」而校验失败——自己保证至少留一页，或把整个 `Tabs` 换成 `Empty`。

**事件**：`UiEvent::TabClosed { id, tab_id }`，`tab_id` 是 `TabSpec.id`（合法节点 id）。

### 4.3 `VirtualList`：长列表容器（已落地）

```rust
ViewNode::VirtualList {
    id: String,
    #[serde(default)]
    stick_to_bottom: bool,
    #[serde(default)]
    children: Vec<ViewNode>,   // ≤ MAX_VIRTUAL_LIST_CHILDREN（2000）
}
```

| 字段 | 默认 | 规则 |
| --- | --- | --- |
| `id` | — | 必填、合法、全局唯一（也为后续滚动位置回报等扩展事件留锚点） |
| `stick_to_bottom` | `false` | `true` 且当前视口已在底部时，内容增长后自动贴底 |
| `children` | 空 | ≤ 2000 个子节点；每个子节点正常参与整树校验（id、深度、文本上限一条不少） |

语义：

- **它是容器，不是数据表**：子节点就是 `ViewNode`（一行可以是一个 `Text`、一条 `HStack`、一张卡片）；宿主只对「可视区 + 上下缓冲」建元素，滚动时按索引与实测行高计算偏移。插件的协议不变——仍然声明完整 `children`。
- `stick_to_bottom` 的判定：用户主动上滚 → 解除贴底、保持阅读位置；滚回底部 → 恢复贴底。**不要**在用户读历史时把他弹回最新（这是聊天 / 日志界面的核心体验）。
- 2000 个子节点是「一棵视图树能装多少行」的上限；要展示更多数据请分页（`Pagination`）或自己按窗口切片后重新提交——协议层不为「十万行」背书。

**事件**：本版**不新增**滚动事件。需要「滚到顶加载更多」时，用子节点里的按钮 / 哨兵节点自行处理。

### 4.4 `MentionInput`：`@` 提及输入框（已落地）

```rust
ViewNode::MentionInput {
    id: String,
    #[serde(default)]
    value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    placeholder: Option<String>,
    #[serde(default)]
    attachments: Vec<String>,          // 附件标识，如 "file:a.md" / "image:0"
    #[serde(default)]
    suggestions: Vec<SelectOption>,    // 候选，与 Select 的选项同构
    #[serde(default = "default_true")]
    submit_on_enter: bool,
    #[serde(default)]
    busy: bool,
}
```

| 字段 | 默认 | 规则 |
| --- | --- | --- |
| `value` | 空 | ≤ 16 Ki 字符（`MAX_TEXT_LEN`） |
| `placeholder` | `None` | ≤ 256 字符 |
| `attachments` | 空 | ≤ `MAX_MENTION_ATTACHMENTS = 16` 条；每条非空、≤ `MAX_MENTION_ATTACHMENT_LEN = 512` 字符。**是标识不是展示文案**（宿主不解析语义） |
| `suggestions` | 空 | ≤ 64 项；`value` 非空、≤ 256 字符、组件内唯一；`label` ≤ 256 字符。规则与 `Select.options` 一致（宿主复用同一个下拉弹层） |
| `submit_on_enter` | `true` | `false` 时 Enter 只换行，提交必须点按钮（多行写作场景） |
| `busy` | `false` | `true` 时输入框只读、发送按钮变「停止」、Enter 不提交 |

**四个事件与触发时机**：

| 事件 | 字段 | 精确触发时机 |
| --- | --- | --- |
| `MentionQuery` | `id`、`trigger: String`、`query: String` | 光标前出现触发字符（默认 `@`，可用 `trigger` 表达 `/` 等其他触发符）后，**每次** `query` 文本变化发一次，包含 `query = ""`（刚敲下 `@`）。校验：`trigger` 1..=32 字符、`query` ≤ 1024 字符 |
| `MentionSelected` | `id`、`value: String` | 用户点击候选或 ↑↓ 选中后回车。`value` 是被选中候选项的 `SelectOption.value`（1..=1024 字符）；宿主把该项 label 插入正文并替换 `@query` 片段，`suggestions` 由插件清空 |
| `ComposerSubmitted` | `id`、`value: String` | `submit_on_enter = true` 且候选浮层**未打开**时按 Enter；或点击发送按钮。`value` 是当前正文（含已插入的提及文本），≤ 1 MiB；`busy = true` 时不触发 |
| `ComposerCancelled` | `id` | 候选浮层**未打开**时按 Esc；或 `busy = true` 时点击「停止」按钮。语义是「打断 / 放弃当前输入」，插件决定是否清空正文 |

补充规则：

- Esc 的两级语义：候选打开 → 只关候选（不发事件）；候选未开 → `ComposerCancelled`。用户不会因为「想关掉候选」而丢掉整段草稿；
- 中英文输入法组字期间（composition）不发 `MentionQuery`，上报的是 composition 结束后的文本；
- `MentionInput` 不承担「发送后自动清空」：清空是插件收到 `ComposerSubmitted` 后回写 `value: ""` 的结果；
- 事件里**不带附件列表**：提交时正文与附件都以当前节点状态为准，插件读自己的状态即可（避免「事件里的附件」与「视图里的附件」两份真相）。

### 4.5 新增上限与向后兼容

| 项 | 上限 / 规则 |
| --- | --- |
| `Split.id` | `resizable = true` 时必填、合法、全局唯一；`ratio` 沿用 `0.05..=0.95`；事件 `ratio` 校验 `0.0..=1.0` |
| `TabSpec.closable` / `TabSpec.dirty` | 布尔，无额外校验 |
| `VirtualList.children` | ≤ `MAX_VIRTUAL_LIST_CHILDREN = 2000`；子节点正常参与整树校验 |
| `MentionInput.value` | ≤ 16 Ki 字符；`attachments` ≤ 16（每条 ≤ 512 字符）；`suggestions` ≤ 64 |
| `ViewPatchOp` | 单批条数不设协议上限（由传输层单帧 ≤ 1 MiB 约束）；`append_text` 只受 `MAX_TEXT_LEN` 约束 |

向后兼容：

- `Split` 只加带默认值的字段：旧插件不传 → `direction = Horizontal`、`resizable = false`、`id = None`，渲染与 V2 一致（V2 的 `Split` 就是「左右 + 固定比例」）；
- `TabSpec` 缺 `closable` / `dirty` → 无关闭按钮、无圆点；`Tabs` 本身没有新字段，旧 JSON 逐字节不变；
- `VirtualList` / `MentionInput` 是新变体，旧插件不会提交，宿主不会主动生成；
- `PROTOCOL_VERSION` 仍为 `1`、`ABI_VERSION` 仍为 `1`：这些都是同一 ABI 内的纯扩展。

## 5. WidgetRegistry 原生槽

### 5.1 注册表模型（现状 + 增量）

宿主已有注册表机制，不需要新造：

```rust
// crates/melody-app/src/plugins/renderer.rs（现状）
pub struct WidgetEntry {
    pub kind: WidgetKind,
    pub title: &'static str,
    pub description: &'static str,
    pub required_props: &'static [&'static str],
    pub optional_props: &'static [&'static str],
}
pub struct WidgetRegistry { entries: BTreeMap<&'static str, WidgetEntry> }
pub fn parse_widget_props(registry: &WidgetRegistry, kind: &str, props: &Value) -> Result<WidgetProps, WidgetError>;
```

现状只有 `markdown-preview` / `code-block` 两个槽；`parse_widget_props` 已经做了「kind 未注册 / props 不是对象 / 缺必填字段 / 字段类型非法」四类校验（`WidgetError`），未知 `kind` 降级成提示卡、不 panic。V3 的增量是：

1. `WidgetKind` 追加 `CodeView` / `DiffView` / `Terminal` 三个变体（2 → 5），`builtin()` 追加三条 `WidgetEntry`；
2. `WidgetProps` 追加三个分支，`parse_widget_props` 追加三条解析；
3. **新增「事件白名单」**：现状 `WidgetEvent` 的 `event` 只校验长度（1..=128），没有 per-kind 白名单。V3 给每个槽声明它会产生哪些 `event`，宿主只转发白名单内的事件，其余记错误丢弃（防止插件把 `WidgetEvent` 当成任意回传通道）。

注册表仍然是**宿主内置白名单**：插件不能注册新 `kind`，只能使用已登记的槽。

通用约束（三个新槽都适用）：`props` 必须是 JSON 对象且序列化 ≤ `MAX_WIDGET_PROPS_BYTES = 64 KiB`；`id` 全局唯一；`props` 里不出现任何颜色 / 字体字段（视觉一律由宿主决定）。

> SDK 目前没有 `ui::widget(..)` 这类通用构造器：直接用 `ViewNode::Widget { kind, id, props }`。

### 5.2 `code-view`

比 `code-block` 强的只读代码视图：行号、语法高亮、行选中、「加入对话」。

**props**

```json
{
  "code": "fn main() {\n    println!(\"hi\");\n}\n",
  "language": "rust",
  "filename": "src/main.rs",
  "start_line": 1,
  "highlight_lines": [3, 4],
  "wrap": false
}
```

| 字段 | 必填 | 类型 | 规则 |
| --- | --- | --- | --- |
| `code` | 是 | string | 受 64 KiB props 上限约束（含其他字段）——**超长代码不能塞进 Widget**，请分页或改用插件自己的 `Canvas` / `Text` |
| `language` | 否 | string | 语法高亮语言名；未识别时按纯文本渲染（不报错） |
| `filename` | 否 | string | 显示在右上角，≤ 256 字符 |
| `start_line` | 否 | u32 | 行号起始值，默认 `1`；用于展示代码片段在原文件中的位置 |
| `highlight_lines` | 否 | u32[] | 需要高亮的行号（绝对值），≤ 256 项 |
| `wrap` | 否 | bool | 默认 `false`（横向滚动） |

**视觉**：左侧 40px 行号槽（`muted`，右对齐）、等宽字体、`Surface` 底、`Sm` 圆角；鼠标拖选多行时行号槽同步高亮，选中后右上角出现「加入对话」与「复制」两个按钮。

**事件**（`WidgetEvent { id, kind: "code-view", event, payload }`）

| `event` | `payload` | 触发 |
| --- | --- | --- |
| `add_to_chat` | `{ "start_line": u32, "end_line": u32, "text": String, "truncated": bool }` | 选中 ≥ 1 行后点「加入对话」。`text` 是选中行原文，≤ 16 KiB；超长截断并置 `truncated = true`（这里**允许**截断：它是引用而非数据源，且用户看得见标记） |
| `copy` | `{ "start_line": u32, "end_line": u32 }` | 点「复制」（选中行或全文）；宿主自己写剪贴板，不经过插件 |

### 5.3 `diff-view`

统一 / 并排两种布局的 diff，带冲突块三选一。

**props**

```json
{
  "old": "line1\nline2\n",
  "new": "line1\nline2 changed\n",
  "filename": "src/lib.rs",
  "layout": "unified",
  "conflicts": [
    { "id": "h1", "ours": "…", "theirs": "…", "base": "…" }
  ]
}
```

| 字段 | 必填 | 类型 | 规则 |
| --- | --- | --- | --- |
| `old` / `new` | 是 | string | 两侧文本；合计仍受 64 KiB props 上限约束 |
| `filename` | 否 | string | ≤ 256 字符 |
| `layout` | 否 | `"unified"` \| `"side_by_side"` | 默认 `unified`；`side_by_side` 在窄窗口（< 720px）自动退回 unified |
| `conflicts` | 否 | object[] | ≤ 32 个冲突块；`id` 合法且组件内唯一；`base` 可选 |

**视觉**：新增行 `success` 8% 底 + 左侧 2px `success` 条，删除行 `danger` 8% 底 + 左侧 2px `danger` 条；冲突块用 `warning` 边框包裹，右侧固定三个按钮「保留我方 / 保留对方 / 两者都保留」。

**事件**（`kind = "diff-view"`）

| `event` | `payload` | 触发 |
| --- | --- | --- |
| `resolve_hunk` | `{ "hunk_id": String, "choice": "ours" \| "theirs" \| "both" }` | 点冲突块的三选一按钮。只在 `conflicts` 里声明过的 hunk 上出现按钮；宿主**不**自行改写 `old` / `new`，由插件收到事件后重新提交 props |

### 5.4 `terminal`

宿主直连 PTY 的原生终端面板。

**props**

```json
{ "session_id": "notes:term:1", "cols": 120, "rows": 32, "title": "zsh", "read_only": false }
```

| 字段 | 必填 | 类型 | 规则 |
| --- | --- | --- | --- |
| `session_id` | 是 | string | 由 `host:pty` 创建时返回；宿主按它找会话。≤ 128 字符、字符集同节点 id |
| `cols` / `rows` | 否 | u32 | 初始尺寸，`1..=512`；默认 `80 × 24`；实际单元格尺寸由宿主按字体度量计算 |
| `title` | 否 | string | 面板标题，≤ 128 字符 |
| `read_only` | 否 | bool | 默认 `false`；`true` 时不接受键盘输入（用于展示构建日志） |

**字节流走向（关键设计）**：

```text
插件 ── host:pty 创建会话 ──▶ 宿主持有 PTY 主端
                                  │
                      宿主 ⇄ PTY 直连（读写 + 渲染）
                                  │
插件 ◀── WidgetEvent(input / resize) ── 仅镜像，不参与渲染
```

- **输出方向**：宿主直接从 PTY 主端读字节并渲染进终端面板，**不经过视图树、也不经过插件**。终端输出再快也不会产生 `patch` 帧，插件侧「空闲 0% CPU」不受影响；
- **输入方向**：键盘输入由宿主直接写入 PTY（按键延迟不受插件调度影响）；同时按帧合批回传 `input` 事件，供插件做镜像 / 审计 / 记录；
- **resize**：面板尺寸变化时宿主调整 PTY 窗口大小，并回传 `resize`；插件可转发给 `host:pty`（幂等）或忽略。

**事件**（`kind = "terminal"`）

| `event` | `payload` | 触发 |
| --- | --- | --- |
| `input` | `{ "data": String }` | 键盘 / 粘贴产生的原始字节，**base64 编码**，每帧最多一条、单条 ≤ 8 KiB 原始字节。`read_only = true` 时不产生 |
| `resize` | `{ "cols": u32, "rows": u32 }` | 面板尺寸变化导致行列数改变时（去抖 100 ms 后回传一次），`1..=512` |

**前置条件**：`[permissions] pty = true`，且 `session_id` 对应的会话存在。缺权限 → 槽降级为「需要终端权限」提示卡；会话不存在 / 已结束 → 显示「会话已结束」，插件可重新渲染新会话。

### 5.5 事件契约汇总

| 槽 | `kind` | 事件（白名单） | 备注 |
| --- | --- | --- | --- |
| Markdown 预览 | `markdown-preview` | — | 现状 |
| 代码块 | `code-block` | `copy` | 现状 |
| 代码视图 | `code-view` | `add_to_chat`、`copy` | 新增 |
| 差异视图 | `diff-view` | `resolve_hunk` | 新增 |
| 终端 | `terminal` | `input`、`resize` | 新增；需要 `pty` |

所有事件都走既有的 `UiEvent::WidgetEvent { id, kind, event, payload }`，`payload` ≤ 64 KiB（`MAX_WIDGET_PAYLOAD_BYTES`）；白名单外的事件被丢弃并记一条插件错误。

## 6. 安全与边界

> 本节整体是**规范（待接入）**：sidecar 运行时尚未实现，下面的数值是接入时必须满足的验收口径。

### 6.1 进程生命周期

```text
spawn（设 0o755、注入环境变量）
   │
   ├─ 5 s 内未收到 ready ──────────────▶ 启动失败 → Faulted
   │
   ├─ init → render → …正常交互…
   │
   └─ 停止（用户停用 / 卸载 / 宿主退出 / 热重载）
          │
          1. 发 {"type":"shutdown"}
          2. 关闭 stdin（插件读到 EOF 应自然退出）
          3. 等 ≤ 2 s
          4. 未退出 → SIGTERM（Windows: 无优雅信号，直接 TerminateProcess）
          5. 再等 ≤ 2 s → SIGKILL
          6. 无 background_daemon 权限时，连同其子进程组一并终止
```

| 项 | 值 |
| --- | --- |
| `ready` 超时 | 5 s |
| 优雅退出期 | 2 s（关 stdin 之后） |
| 强杀等待 | 2 s（SIGTERM 之后） |
| 自动重启 | **不自动重启**：避免崩溃循环 |
| 连续故障 | 同一插件累计 3 次 `Faulted` → 停用并提示用户手动重载 |

- 宿主退出时对**所有** sidecar 走同一条停止流程；没有 `background_daemon` 的插件不允许留下孤儿进程。
- 插件主动 `exit(0)` 视为「已停止」，不产生错误；`exit(non-zero)` 视为故障。
- 热重载 = 先按上面停旧进程，再 spawn 新进程；旧进程的 PTY 会话、监听端口、动效缓存全部回收。

### 6.2 异常退出隔离

| 触发 | 判定 | 后果 |
| --- | --- | --- |
| 进程非 0 退出 / 被信号杀死 | 故障 | 该插件 `Faulted` |
| stdout 出现非法 JSON / 超长行 / 缺必填字段 | 协议错误 | `Faulted`（帧边界已不可信，无法继续） |
| stdout 出现非 JSON 文本 | 脏帧 | 记错误、丢弃该行，**不** `Faulted`（容错一格） |
| `fault` 帧 | 插件自认故障 | `Faulted`，进程保留到下次交互前再停（便于抓日志） |
| `view` / `patch` 校验失败 | 视图错误 | 丢弃该帧 + `resync`，**不** `Faulted`（插件可能只是算错了） |
| `ready` 超时 | 启动失败 | `Faulted` |
| 单帧 > 1 MiB | 协议错误 | `Faulted` |

`Faulted` 与 WASM 的 trap 走**同一条处理路径**：注销该插件导出的能力、插件页展示中文错误占位视图、插件中心显示原因与「重新加载」，壳层与其它插件不受影响。这正是「微内核」的意义：坏插件只坏掉自己。

### 6.3 权限闸门

| 权限 | 未授予时 |
| --- | --- |
| `pty` | 创建会话返回 `permission_denied`；`terminal` 槽降级为提示卡 |
| `background_daemon` | 拒绝后台驻留 / 开机自启；宿主停止插件时连带终止子进程组 |
| `local_server` | 拒绝 `bind` / `listen`；只允许发起出站请求（受 `http_domains` 约束） |
| `os_automation` | 拒绝 AppleScript / PowerShell / AX 调用 |

- 权限判定在**宿主侧**，不依赖插件自觉；WASM 走 `host:*` 导入的权限检查，sidecar 走控制帧的 `permission_denied` 应答 + 运行时检测。
- 权限变更（授予 / 撤销）立即生效，不需要重启宿主。
- 插件声明了权限但用户未授予时，插件中心同时显示「已声明」与「未授予」两种状态，避免用户以为权限已开。

### 6.4 体积与条目上限（沿用 V2）

| 项 | 上限 | 来源 |
| --- | --- | --- |
| 安装包 `.zip` | 32 MiB | `MAX_PLUGIN_ARCHIVE_BYTES` |
| 解压后总字节 | 64 MiB | 安装引擎 |
| 包内条目数 | 64 | `MAX_PLUGIN_ARCHIVE_ENTRIES` |
| 单个入口（`.wasm` 或 sidecar 二进制） | 64 MiB | `MAX_PLUGIN_ENTRY_BYTES` |
| `plugin.toml` | 256 KiB | `MAX_MANIFEST_BYTES` |
| `settings.json` | 512 KiB | `MAX_PLUGIN_SETTINGS_BYTES` |
| `Widget.props` | 64 KiB | `MAX_WIDGET_PROPS_BYTES` |
| 视图树深度 | 32 | `MAX_VIEW_DEPTH` |
| `VirtualList` 子节点 | 2000 | `MAX_VIRTUAL_LIST_CHILDREN` |
| NDJSON 单帧 | 1 MiB | 本规范（与 WASM 返回值上限一致） |

> sidecar 会同时占「条目数」与「体积」：三个平台的二进制很容易把 32 MiB 的包撑满。打包建议是 `strip` + LTO 后仍超限时按平台拆包（每个平台一份 zip），宿主按 `sidecar_entries` 选择下载——按平台拆包需要市场索引新增 `platform` 字段，属后续工作，不在本规范内。

### 6.5 空闲 0% CPU

三条硬约束（与 V2 动效红线同源）：

1. **无轮询**：宿主与 sidecar 之间只有「有帧就唤醒」，不存在「每 N ms 问一次」的循环。
2. **无自转**：插件侧也不允许定时器空转（sidecar 里 `sleep` 轮询同样违反约束，插件中心会把 CPU 超阈值的插件标黄）。
3. **有帧才重绘**：一帧最多一次重绘；队列空 + 无动效 → 不请求帧。

## 7. 迁移

### 7.1 旧 WASM 插件不改一行

- 不写 `runtime_tier` → 默认 `Wasm`，发现流程、加载方式、FFI 信封与今天完全一致；
- `Split` / `TabSpec` 只加带默认值的字段，旧 JSON 反序列化结果与 V2 相同；
- `ViewPatchOp` 是**可选**路径：插件不发补丁，宿主永远走整树替换；
- `ABI_VERSION` 与 `PROTOCOL_VERSION` 仍是 `1`，不要求重新编译；
- 新增的四项权限默认 `false`，旧清单缺字段即等价关闭。

### 7.2 升级为 Sidecar 的步骤

1. **判断是否需要**：只有「必须碰本机资源」的插件才值得迁（PTY、常驻、监听、自动化）。纯界面插件留在 WASM 更省体积、更安全。
2. **加清单字段**：`runtime_tier = "sidecar"` + `[sidecar_entries]`（§7.3）。
3. **实现主循环**：读 stdin 行 → 解析帧 → 处理 → 写 stdout 行；日志走 stderr（§7.4 给了骨架）。
4. **声明权限**：真需要 `pty` / `background_daemon` / `local_server` / `os_automation` 才写，市场审核会逐项对照。
5. **按平台构建并打包**：`plugin.toml` + `bin/<platform>` + 可选资源；不要打包 `settings.json`（宿主保留用户设置）。
6. **本地联调**：把包放到 `<config_root>/plugins/<id>/`，插件中心启用，确认 `ready` → `view` 链路；stderr 日志在插件中心可见。

### 7.3 清单示例与目录结构

```toml
id = "melody.notes"
name = "本地文档库"
version = "1.3.0"
entry = "plugin.wasm"            # 回退入口；本平台缺 sidecar 键时使用
runtime_tier = "sidecar"

[sidecar_entries]
macos-aarch64 = "bin/notes-macos-aarch64"
macos-x86_64 = "bin/notes-macos-x86_64"
windows-x86_64 = "bin/notes-windows-x86_64.exe"
linux-x86_64 = "bin/notes-linux-x86_64"

[navigation]
icon = "book-open"
label = "文档库"
order = 100

[permissions]
fs_read = true
fs_write = true
kv = true
pty = true
background_daemon = false
local_server = false
os_automation = false

[[exports]]
method = "notes.search"
title = "搜索文档"
```

```text
melody.notes-1.3.0.zip
├── plugin.toml
├── plugin.wasm                  # 可选：WASM 回退入口（sidecar 模式下不加载）
├── bin/
│   ├── notes-macos-aarch64
│   ├── notes-macos-x86_64
│   ├── notes-windows-x86_64.exe
│   └── notes-linux-x86_64
└── assets/
    └── icon.svg
```

- 保持 `plugin.wasm` 是可选的「降级入口」：某些平台没有二进制时，回退到 WASM 版本仍然可用（功能可裁剪）。不想维护双形态就去掉 `entry` 对应的文件，让缺键直接暴露成 `Faulted`。
- `bin/` 只是习惯用名，`sidecar_entries` 里的值才是唯一定义。

### 7.4 入口二进制约定

| 项 | 约定 |
| --- | --- |
| 文件类型 | 原生可执行文件（Mach-O / PE / ELF）。**不接受脚本**（`.sh` / `.py` / `.js`）：脚本依赖用户环境里的解释器，版本不可控 |
| 启动方式 | 宿主以「无参数」方式直接 `exec`，工作目录 = 插件包目录 |
| 可执行位 | macOS / Linux 由宿主在 spawn 前显式设 `0o755`（安装引擎不还原权限位）；Windows 按 `.exe` |
| 标准流 | stdin / stdout 只走 NDJSON；日志一律 stderr |
| 退出 | `0` = 正常；非 `0` = 故障；收到 `shutdown` 后应尽快自行退出 |
| 单实例 | 同一键同时只允许一个进程；`background_daemon` 也只允许一个后台守护 |
| 体积 | ≤ 64 MiB（`MAX_PLUGIN_ENTRY_BYTES`） |

> `sidecar_entries` 支持多个逻辑名（`worker-http` / `daemon-index`），但本版只规定「一个主进程 + 可选后台守护」的形态；多进程编排（依赖顺序、端口协商）留给后续规范，别在这一版里自创。

最小主循环（Rust）：

```rust
use std::io::{BufRead, Write};

fn main() -> std::io::Result<()> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    let mut state = State::default();

    writeln!(stdout, r#"{{"type":"ready","protocol":1,"plugin_version":"1.3.0"}}"#)?;
    stdout.flush()?;

    for line in stdin.lock().lines() {
        let line = line?;
        let frame: serde_json::Value = match serde_json::from_str(&line) {
            Ok(frame) => frame,
            Err(error) => {
                eprintln!("非法帧：{error}");        // stderr = 日志旁路
                continue;
            }
        };
        match frame["type"].as_str().unwrap_or_default() {
            "init" => state.apply_init(&frame),
            "render" => {
                let view = state.render();
                writeln!(stdout, r#"{{"type":"view","seq":{},"revision":0,"view":{}}}"#,
                    frame["seq"], view)?;
            }
            "event" => {
                if let Some(view) = state.dispatch(&frame["event"]) {
                    writeln!(stdout, r#"{{"type":"view","revision":{},"view":{}}}"#,
                        state.revision, view)?;
                }
            }
            "shutdown" => break,
            other => eprintln!("未知帧类型：{other}"),
        }
        stdout.flush()?;
    }
    Ok(())
}
```

> `state.revision` 每次产出新状态加一；`view` / `patch` 都带它，宿主据此判断补丁链是否连续。

### 7.5 环境变量

宿主 spawn sidecar 时注入（已落地：`crates/melody-plugin-host/src/sidecar_backend.rs` 的 `SidecarProcess::spawn`）：

| 变量 | 值 | 说明 |
| --- | --- | --- |
| `MELODY_PLUGIN_ID` | `melody.notes` | 插件 id（与清单一致） |
| `MELODY_CONFIG_DIR` | `<config_root>` 绝对路径 | 与宿主相同的配置根；可用于读取 `settings.json`（宿主仍会通过 `init.settings` 推送快照） |
| `MELODY_AUTHORIZED_DIRS` | 授权目录绝对路径的 **JSON 数组**（如 `["/a","/b"]`；无授权目录时是 `[]`） | 宿主用 `serde_json::to_string(&authorized_dirs)` 序列化后注入，**不是**平台路径分隔符拼接。**顺序不稳定**，不要按索引假设「第 0 个是文档根」 |
| `MELODY_PLUGIN_DIR` | 插件包目录绝对路径 | 定位 `assets/` 等自带资源 |
| `MELODY_PROTOCOL_VERSION` | `1` | 与 `init.protocol` 冗余，便于插件在读到 `init` 之前就拒绝不兼容宿主 |

- 三个必填变量（`MELODY_PLUGIN_ID` / `MELODY_CONFIG_DIR` / `MELODY_AUTHORIZED_DIRS`）一定会被注入（没有授权目录时 `MELODY_AUTHORIZED_DIRS` 是 `[]`），插件不需要判 `Option`；
- **授权目录列表在 spawn 时一次性注入**：运行中修改授权目录（用户增删目录 / 撤权）不会推送给已启动的 sidecar，必须重启插件（或等宿主热重载）才会生效；插件不能假设环境变量会随授权变化实时更新；
- 不要在 sidecar 里重新实现「配置根发现」：以变量为准，否则会与宿主读到不同的目录；
- 未经声明的环境变量不作承诺。

### 7.6 迁移检查清单

- [ ] 写的是 `runtime_tier = "sidecar"`（不是 `runtime`，拼错会被静默忽略）；
- [ ] `sidecar_entries` 的键满足 `[a-z0-9_-]+`（首尾不是 `-` / `_`）、≤ 64 字符，且至少覆盖你要发布的平台（建议 `<os>-<arch>`）；
- [ ] 每个值都通过包内相对路径校验，文件真实存在、非符号链接、≤ 64 MiB；
- [ ] 二进制在 `strip` 后仍能跑，且不依赖当前工作目录；
- [ ] `ready` 在 5 s 内发出；`shutdown` 后 2 s 内退出；
- [ ] 所有日志走 stderr，stdout 只有协议帧；
- [ ] 只在真正需要时声明 §2 的四项权限（市场审核会逐项对照）；
- [ ] 本地用 `<config_root>/plugins/<id>/` 跑通「启用 → 渲染 → 交互 → 停用」，确认插件中心错误详情里没有脏帧；
- [ ] 版本号已升（否则市场不显示「更新」）；
- [ ] `index.json` 的 `sha256` 与新包一致。

## 8. 实现分工与验收

| 层 | 范围 | 状态 | 验收 |
| --- | --- | --- | --- |
| 协议层 | `RuntimeTier` / `runtime_tier` / `sidecar_entries` / 四项权限 / `ViewPatchOp` + `apply_patches` / `Split` / `TabSpec` / `VirtualList` / `MentionInput` / 6 个新事件 | ✅ 已落地 | `cargo test -p melody-plugin-api`：旧清单原样解析、sidecar 键与路径拒绝用例、补丁原子性与类型不匹配 |
| SDK | `ui::split` / `ui::split_resizable` / `ui::virtual_list` / `ui::mention_input`、新类型再导出 | ✅ 已落地 | 构造器产物与手写 `ViewNode` 等值 |
| 传输层 | 新 sidecar 模块：spawn、NDJSON 读写、`ready` 超时、停止阶梯、`0o755`、环境变量注入 | ⬜ 待接入 | echo sidecar 集成测试：启动 / 渲染 / 补丁 / 优雅退出 / 强杀 / 非法帧 → `Faulted` |
| 视图应用 | 宿主渲染层接 `apply_patches`（合批 + `validate` + 单次重绘）、`revision` 链与 `resync` | ⬜ 待接入 | 队列满丢帧、乱序 `base_revision`、补丁失败回退整树 |
| 渲染 | `Split` 拖拽、`TabSpec.closable` / `dirty`、`VirtualList` 虚拟化、`MentionInput`、三个新 `WidgetKind` 与 `WidgetProps` 分支、事件白名单 | ⬜ 待接入 | 源码守卫（无硬编码色值、动效走 `motion` 原语）+ 交互测试；空闲帧计数为 0 |
| 权限与界面 | 插件中心：高危徽章、逐项授权确认、运行形态说明、撤销即生效 | ⬜ 待接入 | 手动验收 + 单测（徽章文案、未授予时的禁用态） |
| 文档 | 本文件、`PLUGIN-DEVELOPER-GUIDE.md` 第 8 章、README 索引 | ✅ 本次 | 与协议层字段名逐项对照，无「文档有、代码无」的悬空 API |

统一验证命令：

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo fmt --all --manifest-path plugins/Cargo.toml --check
cargo clippy --all --manifest-path plugins/Cargo.toml --target wasm32-unknown-unknown -- -D warnings
cargo test --manifest-path plugins/Cargo.toml
```
