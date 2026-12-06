# PL-9 · 插件市场一键安装 / 更新 / 卸载规范

> **定位**：把「插件中心 → 插件市场」从「浏览器打开下载链接」升级为完整的一键安装、更新与卸载闭环，并把官方插件仓库 `Lhy723/melody-alpha-plugins` 的索引 / 打包契约、宿主的下载与解压安全约束固定下来。
>
> **状态**：已落地（后续已随 PL-19 / PL-20 与 `Lhy723/melody-alpha-plugins` PR #3 同步 Sidecar 运行档位、`sidecar_entries`、`readme_url`、11 项权限与分级信任展示）。索引格式与界面交互的母文档仍是 [`15-PLUGIN-HUB-AND-MARKETPLACE-SPEC.md`](15-PLUGIN-HUB-AND-MARKETPLACE-SPEC.md)，插件运行时协议见 [`12-PLUGIN-SYSTEM-SPEC.md`](12-PLUGIN-SYSTEM-SPEC.md)，Sidecar 规范见 [`19-PLUGIN-SIDECAR-AND-UI-V3-SPEC.md`](19-PLUGIN-SIDECAR-AND-UI-V3-SPEC.md)。

## 1. 官方市场源

| 项 | 值 |
| --- | --- |
| 官方索引 | `https://raw.githubusercontent.com/Lhy723/melody-alpha-plugins/main/index.json` |
| 常量 | `melody_core::plugin::DEFAULT_MARKETPLACE_URL` |
| 旧默认源 | `https://raw.githubusercontent.com/Lhy723/melody-plugins/main/index.json`（`LEGACY_DEFAULT_MARKETPLACE_URL`） |
| 迁移规则 | 配置里的 `plugins.marketplace_url` 等于旧默认源（或空串）时，在读取与 `normalize()` 时自动换成新默认源；用户自定义的第三方源原样保留 |
| 允许协议 | `https://`、本机回环 `http://127.0.0.1` / `http://localhost`、`file://`（绝对路径） |
| 拒绝协议 | 任何公网明文 `http://`、`javascript:` 等伪协议、`file://` 相对路径 |

## 2. `Lhy723/melody-alpha-plugins` 索引契约

仓库根目录的 `index.json` 是一份纯数据静态索引（不含任何可执行内容）：

```json
{
  "schema_version": 1,
  "updated_at": "2026-12-03T00:00:00Z",
  "plugins": [
    {
      "id": "melody.notes",
      "name": "本地文档库",
      "version": "1.2.0",
      "author": "Melody",
      "description": "纯本地 Markdown 文档库",
      "icon": "book-open",
      "icon_url": "https://raw.githubusercontent.com/Lhy723/melody-alpha-plugins/main/icons/melody.notes.svg",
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
      "homepage": "https://github.com/Lhy723/melody-alpha-plugins",
      "readme_url": "",
      "download_url": "https://raw.githubusercontent.com/Lhy723/melody-alpha-plugins/main/packages/melody.notes-1.2.0.zip",
      "sha256": "<64 位十六进制>",
      "min_host_version": "0.1.0"
    }
  ]
}
```

字段说明：

| 字段 | 必填 | 说明 |
| --- | --- | --- |
| `schema_version` | 否 | 缺省为 1；高于宿主 `MARKETPLACE_SCHEMA_VERSION` 的索引被整体拒绝 |
| `updated_at` | 否 | ISO-8601 字符串，纯展示（官方市场仓库要求 UTC 结尾 `Z` 或 `+00:00`） |
| `plugins` | 是 | 条目数组；`id` 非法或重复的条目在 `MarketplaceIndex::normalize` 里丢弃（保留首个） |
| `id` | 是 | 必须与包内 `plugin.toml` 的 `id` 完全一致，且符合插件 id 规则（宿主允许小写字母 / 数字 / `.` / `-` / `_`；官方市场更严格，3–64 位且不允许下划线） |
| `name` / `description` / `author` / `tags` / `category` | 否 | 展示与检索用；分类中英文都认（官方市场要求四选一：`knowledge` / `productivity` / `assistant` / `developer`） |
| `version` | 是 | 语义化版本；宿主按「点分数字 + `-` 预发布后缀」与本地比较 |
| `icon` | 否 | 与 `navigation.icon` 同一套语义图标名；也是 `icon_url` 不可用时的回退 |
| `icon_url` | 否 | 可选远程图标地址：只允许 `https://`、本机回环 `http://127.0.0.1` / `http://localhost` 或 `file://` 绝对路径；`MarketplaceIndex::normalize` 会清空不合法地址（不丢弃条目）；下载上限 128 KiB、超时 8 秒，失败/加载中回退 `icon` |
| `runtime_tier` | 否 | 运行档位：`wasm`（缺省，WASM 沙箱）或 `sidecar`（原生可信伴生进程）；市场详情页与卡片据此展示分级信任提示 |
| `sidecar_entries` | Sidecar 必填（市场） | 逻辑名（`[a-z0-9_-]`，1–64 位）→ 包内安全相对路径，最多 16 项；官方市场要求 `runtime_tier = "sidecar"` 时非空且与包内 `plugin.toml` 一致，`entry` 回退入口须在其中；`wasm` 档为空或省略 |
| `permissions` | 否 | 与 `PermissionSpec` 同构（V3 共 11 项，含 `pty` / `background_daemon` / `local_server` / `os_automation`），界面复用权限徽章；Sidecar 档改称「能力声明（原生进程）」 |
| `homepage` | 否 | 项目主页，仅作为可点击入口（GitHub 仓库地址同时用于 README 候选推导） |
| `readme_url` | 否 | 仓库 README 原始文件地址；URL 白名单同 `icon_url`；为空时宿主从 GitHub `homepage` 自动推导 `main` / `master` 的 `README.md` |
| `download_url` | 安装必填 | `.zip` 安装包地址；协议白名单同市场源；为空时界面只展示「索引暂未提供安装包」 |
| `sha256` | 强烈建议 | 安装包摘要（64 位十六进制）；非空时**必须**匹配，否则拒绝安装 |
| `min_host_version` | 否 | 宿主最低版本要求（纯数据，当前不强制阻断） |

> **官方市场提权审批规则**：在 `Lhy723/melody-alpha-plugins` 仓库中，除权限扩大（任意布尔权限 `false → true` 或新增 `http_domains` / `bus_invoke`）外，**首次声明 `runtime_tier = "sidecar"` 或从 `wasm` 升级为 `sidecar`** 即使权限字段未变也强制走人工审批 PR，禁止自动同步机器人直推 `main`。

## 3. `.zip` 打包契约

安装包根目录必须包含合法的 `plugin.toml`，`plugin.toml` 声明的入口文件必须存在、非空、位于包内。宿主兼容两种结构：

### 3.1 扁平包（推荐）

```
melody.notes-1.2.0.zip
├── plugin.toml
├── plugin.wasm
└── assets/…
```

### 3.2 单层同名目录包

```
melody.notes-1.2.0.zip
└── melody.notes/
    ├── plugin.toml
    ├── plugin.wasm
    └── assets/…
```

- 顶层只能有一个 `<id>/` 目录，宿主会自动剥离；
- 目录名必须与 `entry.id` 完全一致，否则按「缺少 plugin.toml」拒绝；
- 不允许在根级同时出现 `plugin.toml` 与同名的 `<id>/` 混排结构。

### 3.3 Sidecar 伴生进程包（PL-19 / PL-20）

`runtime_tier = "sidecar"` 的插件包不强制包含 `plugin.wasm`，允许在包内通过 `bin/` 等子目录放置各平台原生二进制，并在 `plugin.toml` 的 `[sidecar_entries]` 中声明映射：

```
melody.agent-1.0.0.zip
├── plugin.toml          # runtime_tier = "sidecar"，声明 [sidecar_entries] 与回退 entry
├── bin/
│   ├── worker           # 例如回退入口（须列入 [sidecar_entries]）
│   ├── worker-macos-aarch64
│   └── worker-windows-x86_64.exe
└── assets/…
```

- 同样兼容扁平包与单层 `<id>/` 包结构；
- 宿主按当前平台 `<os>-<arch>` 优先命中 `sidecar_entries`，未命中时回退 `manifest.entry`；
- 上架官方市场 `Lhy723/melody-alpha-plugins` 时，CI 与打包脚本强制要求 `[sidecar_entries]` 非空、回退 `entry` 必须同时出现在 `[sidecar_entries]` 某个值中，且映射里的每个原生二进制均存在、非空、≤ 64 MiB 且位于包内；
- 解压安全策略故意**不还原 zip 的 Unix 权限位**，宿主 `melody-plugin-host::sidecar_backend` 会在 Unix 上 spawn 旁路二进制前通过 `ensure_executable` 自动补 `0o755`。

打包建议：

- 只打包运行所需文件，压缩包 ≤ 32 MiB，解压后 ≤ 64 MiB，条目 ≤ 64 个；
- 使用 deflate 或 store 压缩，不加密；
- 发布时在 `index.json` 里填写包的 SHA-256（`shasum -a 256 <zip>`）；
- 不要打包 `settings.json`：用户设置由宿主保留，包内的同名文件只作为首次安装的默认文件。

## 4. 宿主安装引擎

实现位置：`crates/melody-core/src/marketplace_install.rs`。

- `install_marketplace_plugin(config_root, entry)`：同步入口，**必须在后台线程调用**；
- `spawn_marketplace_install(config_root, entry)`：非阻塞入口，专用后台线程 + `mpsc` 回传结果；
- `uninstall_plugin(config_root, plugin_id)`：同步删除入口。

### 4.1 参数与协议校验

1. `entry.id` 必须是合法插件 id；
2. `entry.download_url` 必须通过 `validate_marketplace_url`（`https://`、本机回环 `http://`、`file://` 绝对路径）；
3. `entry.sha256` 非空时必须是恰好 64 位十六进制字符，否则直接拒绝（不发起下载）。

### 4.2 下载与体积闸门

| 约束 | 值 |
| --- | --- |
| 下载超时 | 30 秒（`MARKETPLACE_DOWNLOAD_TIMEOUT`，覆盖连接 + 读取） |
| 归档大小上限 | 32 MiB（`MAX_PLUGIN_ARCHIVE_BYTES`，`file://` 与 HTTP 都校验） |
| 响应体读取 | `ureq` 以「上限 + 1」字节读取，超限立即中断，不把整块 body 读进内存 |

### 4.3 SHA-256 校验

- 对下载字节计算 SHA-256，与 `entry.sha256` 做**大小写不敏感**比对；
- 不匹配返回「插件安装包 SHA-256 不匹配：期望 …，实际 …」，正式插件目录保持原样。

### 4.4 安全解压（Zip-Slip / Zip-Bomb 防线）

- 解压到 `<config_root>/plugins/.staging-<id>-<nonce>/`：点开头目录会被 `scan_plugins` 静默跳过，不会被误当成插件包，也不出现在「未通过校验」列表；
- 单包最多 64 个条目，解压总字节上限 64 MiB；先按 ZIP 头部声明的 `size` 预检，再在写入时按实际解压字节二次计数（防伪造头部）；
- 逐条校验条目名：拒绝绝对路径、`..` / `.` 段、空段、反斜杠、NUL、`:`（NTFS 数据流）、盘符与超过 255 字节的段；
- 拒绝符号链接与设备文件（`unix_mode` 文件类型位只允许普通文件 / 目录 / 未设置）；
- 拒绝重复路径条目；
- 兼容扁平包与单层同名目录包；剥离后根级必须有 `plugin.toml`；
- 写入前再次确认目标路径落在暂存目录内；全部条目以普通文件写出，不还原任何权限位（Sidecar 二进制在 Unix 上由 `melody-plugin-host` 于 spawn 前显式补 `0o755`）。

### 4.5 清单预检与用户设置保留

- 解析包内 `plugin.toml`，要求 `manifest.id == entry.id`；
- 按 `manifest.runtime_tier` 选出待校验入口（`select_entry_relative`）：WASM 档只校验 `manifest.entry`；Sidecar 档优先命中 `manifest.sidecar_entries` 中当前平台的 `<os>-<arch>` 键，未命中时回退 `manifest.entry`（这样只带 `bin/` 原生二进制的 Sidecar 包不会被误判为缺少 `plugin.wasm`）；
- 选中的入口路径必须通过 `is_safe_relative_path`，入口文件必须存在、非符号链接、普通文件、非空、≤ 64 MiB（`MAX_PLUGIN_ENTRY_BYTES`），且 canonicalize 后仍位于暂存目录内（WASM 档沿用 `UnsafeEntry` / `MissingEntry` / `EntryTooLarge`，Sidecar 档统一报 `MarketplaceInstallError::SidecarEntry`）；
- 更新时若 `<config_root>/plugins/<id>/settings.json` 存在（普通文件、≤ 512 KiB），先复制到暂存目录，再替换目录，确保用户设置不被新包覆盖。

### 4.6 原子落位与回滚

1. 目标目录不存在 → 暂存目录直接 `rename` 为 `<config_root>/plugins/<id>`；
2. 目标目录已存在 → 先 `rename` 为 `.backup-<id>`，再把暂存目录 `rename` 为目标；
3. 第二步失败 → 把 `.backup-<id>` 回滚回原目录，返回中文错误，暂存目录由外层清理；
4. 成功 → 删除 `.backup-<id>`（删除失败只记日志，不影响安装结果）；
5. 任何失败路径都不会留下半成品，旧版本要么原样保留、要么被完整回滚。

### 4.7 卸载

- `uninstall_plugin` 只接受合法插件 id；
- 目标必须是 `<config_root>/plugins/` 的**直接子目录**，符号链接与越界真实路径一律拒绝；
- 宿主调用顺序（`PluginCenter::uninstall_plugin`）：
  1. `host.set_enabled(id, false)`：停用并 `unload` 运行中的插件实例（WASM 卸载实例、Sidecar 走停机阶梯整组回收进程组），关闭该插件名下全部子窗口，释放文件句柄（Windows 必需）；
  2. 从 `PluginsSettings` 清除该插件的 `enabled` / `disabled` / `authorized_dirs` 记录并落盘；
  3. `melody_core::uninstall_plugin(config_root, id)` 删除目录；
  4. `rescan` 刷新列表与 Icon Rail。

## 5. 界面闭环（`crates/melody-app/src/plugins/hub.rs`）

- **信任提示先行（分级信任模型）**：市场列表卡、市场详情页与已安装卡片共用 `render_runtime_tier_chip` / `render_runtime_tier_notice`（`WASM_SANDBOX_TEXT` / `SIDECAR_TRUST_TEXT`）；Sidecar 条目在详情页将权限区标注为「能力声明（原生进程）」并提示「以下声明由原生进程自行执行，宿主不提供沙箱拦截。」；
- **未安装** 且有 `download_url` → 「安装」；
- **可更新** 且有 `download_url` → 「更新」；
- 执行期间按钮禁用并显示「安装中… / 更新中…」；安装任务按插件 id 独立轮询，互不阻塞；
- 安装 / 更新前 `PluginCenter::suspend_for_marketplace_install` 先卸载运行中的实例，并在下载期间暂停「按配置自动恢复启用」，避免重新占住文件句柄；
- 结束后统一 `PluginCenter::finish_marketplace_install` → `rescan`：成功即新版本生效（原启用状态自动恢复），失败自动把旧版本拉回来；
- 回执：成功显示「安装 / 更新「id」vX 成功（已替换旧版本）（已保留原设置）」，失败显示明确中文原因；
- **已安装卡片**新增「卸载」：第一次点击切换为「确认卸载 / 取消」，第二次才执行，防止误删；
- 渲染层**绝不**直接调用阻塞的 `install_marketplace_plugin` / `load_marketplace_index`：源码守卫单测会拦下。

## 6. 验收与单测

```bash
cargo fmt --all --check
cargo fmt --all --manifest-path plugins/Cargo.toml --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test --manifest-path plugins/Cargo.toml
./scripts/bundle-macos.sh
codesign --verify --deep --strict "target/bundle/Melody Alpha.app"
```

`melody-core::marketplace_install` 单测覆盖：

- 默认市场源为 `Lhy723/melody-alpha-plugins`，旧默认源在读取 / `normalize` / JSON 反序列化时自动迁移；
- 扁平包与单层同名目录包分别通过 `file://` 与本机回环 HTTP 安装成功；
- 更新已有插件时保留原 `settings.json`，并替换入口文件与版本号；
- SHA-256 不匹配、Zip-Slip（`../evil`）、包内 `manifest.id` 不匹配、条目超限、非法 id / 非法 SHA / 非法协议均被拒绝，且失败后原目录、入口与设置完好；
- `uninstall_plugin` 删除目录、拒绝重复卸载、拒绝非法 id 与符号链接目录；
- `spawn_marketplace_install` 通过 channel 回传结果；
- SHA-256 实现与已知向量（`abc`）一致。

界面侧源码守卫：

- `hub.rs` 生产代码包含 `spawn_marketplace_install`，不包含阻塞的 `install_marketplace_plugin(`；
- `renderer_has_no_hard_coded_colors` 继续覆盖 `hub.rs`（零硬编码色值）。
