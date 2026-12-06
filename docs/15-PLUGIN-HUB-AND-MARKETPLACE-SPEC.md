# PL-7 · 插件中心一级页面与插件市场索引架构

> **定位**：把插件管理从「设置」里解耦出来，成为 Icon Rail 底部系统区的独立一级页面；同时把「插件市场」定义成一份**面向未来官方 GitHub 仓库的纯数据静态索引**，宿主只负责拉取、解析、对比安装态。
>
> **状态**：已落地（对应看板卡 PL-7，后续已随 PL-19 / PL-20 扩展分级信任模型、`runtime_tier`、`sidecar_entries`、`readme_url` 与 11 项权限声明）。本文件是插件中心与市场协议的单一事实来源；插件协议本身仍见 `docs/12-PLUGIN-SYSTEM-SPEC.md`，渲染器排版见 `docs/14-PLUGIN-UI-POLISH-SPEC.md`，Sidecar 信任与 UI V3 见 `docs/19-PLUGIN-SIDECAR-AND-UI-V3-SPEC.md`。

## 1. Icon Rail 上下分区

```
┌──────────┐ 38px 窗 chrome（macOS 红绿灯安全区）
│ 🧩 插件 A   │  ← 顶部工作区（flex_1）：只放已启用插件
│ 🧩 插件 B   │     （navigation.order 排序；没有启用插件时留白）
│            │
│ ─────────  │
│ 🧩 插件中心 │  ← 底部系统区（贴底固定）
│ ⚙ 设置     │
│ ─────────  │  ← 1px 细分割线
│ ✅ 本地就绪 │
│ (头像)     │
└──────────┘
```

- `IconRail` 拆成 `top_entries` / `bottom_entries`，分区规则由纯函数 `shell::is_system_rail_route` 定义：`PluginHub` 与 `Settings` 属于系统区，`ShellRoute::Plugin(_)` 属于顶部区。
- `ShellRoute::BUILTIN` 只包含 `[PluginHub, Settings]`；顶部区不再有任何内置演示页。
- 启动默认路由由纯函数 `shell::start_route_for(&[PluginSummary])` 决定：排序第一的已启用插件，否则插件中心；当前浏览的插件被停用时通过 `shell::fallback_route_for` 回退到插件中心，并清理历史栈里的失效插件页。
- `ShellRoute::PluginHub`（`title() = "插件中心"`、`key() = "plugin-hub"`）没有中间侧栏：`route_has_sidebar` 返回 `false`，因此复用 `effective_collapsed` 让主卡片自动全宽铺满 Icon Rail 右侧，**且绝不写回** `AppState::sidebar_collapsed`（用户偏好原样保留）。
- 组装入口是 `shell::rail_entries_for(&[PluginSummary])`，纯函数、可单测：顶部区就是已启用插件，插件再多也不会把系统区挤走。

## 2. 从「设置」解耦插件管理

- `SettingsEntry::Plugins`（旧「插件管理」页）已删除，`SettingsView` 不再持有 `PluginManagerPage`。
- `SettingsSection::Plugins` 只剩**动态子页**：已安装且 `plugin.toml` 声明了 `[[settings]]` 的插件才会生成 `SettingsEntry::PluginSettings { id, name }`；一组都没有时该分组整体隐藏（侧栏 `filtered_settings` 丢弃空分组）。
- 插件中心卡片上的「设置」按钮 → `ShellView::open_settings_entry(SettingsEntry::PluginSettings { id, name })`，直接跳到设置页里该插件的配置子页。
- `⌘K`：`OpenSettingsPlugins` 换成 `OpenPluginHub`（标题「插件中心」、副标题「管理已安装插件与浏览插件市场」、关键词 `plugin` / `插件` / `市场` / `marketplace`）。

## 3. 插件市场静态索引协议

索引是一份静态 JSON，由官方插件仓库 `Lhy723/melody-alpha-plugins` 托管：`https://raw.githubusercontent.com/Lhy723/melody-alpha-plugins/main/index.json`（仓库尚未上线时 `404` 由界面优雅降级）。旧默认源 `Lhy723/melody-plugins` 会在配置读取 / 归一化时自动迁移到新地址，用户自定义的第三方源不受影响。

```json
{
  "schema_version": 1,
  "updated_at": "2026-01-01T00:00:00Z",
  "plugins": [
    {
      "id": "melody.notes",
      "name": "本地文档库",
      "version": "1.2.0",
      "author": "Melody",
      "description": "纯本地 Markdown 文档库",
      "icon": "book-open",
      "icon_url": "https://example.com/icons/melody.notes.svg",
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
      "download_url": "https://github.com/Lhy723/melody-alpha-plugins/releases/notes-1.2.0.zip",
      "sha256": "<64 hex>",
      "min_host_version": "0.1.0"
    }
  ]
}
```

约定：

- **纯数据**：索引里没有任何可执行内容；`download_url` 指向安装包，宿主按 [`16-MARKETPLACE-INSTALL-SPEC.md`](16-MARKETPLACE-INSTALL-SPEC.md) 的约束做一键安装（SHA-256 校验、安全解压、原子落位），`homepage` 只是可点击入口；
- **不可信输入**：`schema_version` 高于 `MARKETPLACE_SCHEMA_VERSION` 的索引直接拒绝；缺省 `schema_version` 视为当前版本；`id` 非法或重复的条目在 `MarketplaceIndex::normalize` 里丢弃（保留首个）；
- **运行档位与伴生入口（PL-19 / PL-20 增量）**：
  - `runtime_tier` 取值 `"wasm"`（缺省，旧索引零破坏兼容）或 `"sidecar"`，对应 `melody_plugin_api::RuntimeTier`；
  - 市场仓库 `Lhy723/melody-alpha-plugins` 索引同时支持 `sidecar_entries`（逻辑名 → 包内相对路径，`runtime_tier = "sidecar"` 时必填且非空，`plugin.toml` 的回退入口 `entry` 须在其中并真实存在于包内；`wasm` 档保持空对象或省略）；宿主侧 `MarketplaceEntry` 反序列化按 `#[serde(default)]` 兼容该字段，实际入口选择与校验在安装解包阶段读取包内 `plugin.toml` 完成；
- **图标与 README**：
  - `icon` 是语义名；可选的 `icon_url` 只允许 `https://`、本机回环 `http://127.0.0.1` / `http://localhost` 或 `file://` 绝对路径（非法地址在 `MarketplaceIndex::normalize` 中清空，不牵连条目），由宿主在后台下载并缓存（≤ 128 KiB、8 秒超时），加载中或失败时自动回退 `icon`，渲染线程永不等待网络；
  - `readme_url`（可选，URL 校验规则同 `icon_url`）指向仓库原始 README；为空时宿主由 `derive_readme_candidates` 从 `https://github.com/<owner>/<repo>` 形式的 `homepage` 推导 `main` / `master` 两个 `raw.githubusercontent.com` 候选；详情页点开时在后台线程懒加载（超时 8 秒，上限 `MAX_README_BYTES = 512 KiB`）；
- **权限同构**：`permissions` 直接复用 `melody_plugin_api::PermissionSpec`（V3 共 **11 项**：在原有 7 项基础上补齐 `pty`、`background_daemon`、`local_server`、`os_automation`），市场卡片与已安装卡片共用同一套权限徽章；
- **分类**：`category` 是自由字符串，界面固定展示 `全部 / 知识管理 / 效率工具 / AI 助手 / 开发者` 五个胶囊，中英文（`knowledge` / `知识管理`）都认；
- **安装态对比**：`install_state_for(entry, installed_version)` 产出 `未安装` / `已安装` / `可更新`；版本号按「点分数字 + `-` 预发布后缀」比较，本地不低于市场版本时一律显示 `已安装`（不误报可更新）。

### 3.1 索引源与拉取

| 项 | 值 |
| --- | --- |
| 持久化字段 | `PluginsSettings::marketplace_url`（`#[serde(default = ..)]`，旧配置零破坏迁移） |
| 默认源 | `DEFAULT_MARKETPLACE_URL` = `https://raw.githubusercontent.com/Lhy723/melody-alpha-plugins/main/index.json`（未上线时 404 降级） |
| 旧默认源迁移 | `LEGACY_DEFAULT_MARKETPLACE_URL`（`Lhy723/melody-plugins`）在读取 / `normalize` 时自动换成新源，第三方源不动 |
| 允许的协议 | `https://`、`http://127.0.0.1`、`http://localhost`、`file://`（绝对路径） |
| 拒绝 | `javascript:` 等伪协议、任何公网明文 `http://`、`file://` 相对路径 |
| 超时 | 8s（`MARKETPLACE_FETCH_TIMEOUT`，覆盖连接 + 读取） |
| 响应体上限 | 2 MiB（`MAX_MARKETPLACE_INDEX_BYTES`） |
| 线程模型 | 渲染线程**绝不**阻塞：`spawn_marketplace_fetch` 起专用后台线程，界面每 60ms 非阻塞 `try_recv` 取件 |

`file://` 让索引格式可以离线调试：把上面的 JSON 存成本地文件、把市场源改成 `file:///tmp/index.json` 即可，无需任何服务端。

## 4. 插件中心界面

`crates/melody-app/src/plugins/hub.rs` 的 `PluginHubView` 是**全宽主卡片**：

- 顶部左侧：标题「插件中心」+ 状态概览 `已安装 X 个 · 运行中 Y 个`；右侧：胶囊 Tabs（`已安装` | `插件市场`）+「重新扫描」「打开插件目录」；
- **已安装**：搜索过滤 + 插件卡片（图标、名称、运行档位胶囊、版本、运行态徽章、简介、运行档位信任提示卡、权限徽章、导出能力数、「打开」「设置」「重新加载」+ 启停开关 + 二次确认的「卸载」）+ 故障原因与「未通过校验的目录」提示；
- **插件市场**：搜索 + 分类胶囊 + 「刷新」+ 可展开的「市场源配置」（查看/修改 `marketplace_url`、保存并刷新、恢复默认源）；每条结果展示运行档位胶囊并自动标注安装态（`已安装` 给「打开」、`可更新` 展示 `旧 → 新` 并给「更新」、`未安装` 展示权限摘要与「安装」）；点击卡片可进入插件详情页（`crates/melody-app/src/plugins/market_detail.rs`，含 README 懒加载与完整信任/权限说明）；安装 / 更新执行期间按钮禁用并显示「安装中… / 更新中…」，结束后展示中文回执；
- **分级信任模型展示（PL-19 / PL-20 已落地）**：已安装卡片、市场列表卡片与市场详情页三处共用 `crates/melody-app/src/plugins/renderer.rs` 中的统一文案与组件，避免把原生进程的能力声明误读为宿主沙箱拦截项：
  - 运行档位胶囊 `render_runtime_tier_chip`：`WASM 沙箱`（中性色） / `原生可信进程`（警示色）；
  - 运行档位信任提示卡 `render_runtime_tier_notice`：
    - `WASM_SANDBOX_TEXT`（标题「WASM 沙箱运行档」）：`WASM 沙箱内运行：文件、网络与命令权限由宿主逐项拦截。`
    - `SIDECAR_TRUST_TEXT`（标题「原生可信运行档」）：`原生可信进程，运行于本机用户权限，不受 WASM 权限沙箱限制。下方能力声明是运行提示，不是宿主沙箱的拦截项。`
  - 市场详情页权限区在 Sidecar 档位下标题改为 **「能力声明（原生进程）」**，并附警示说明「以下声明由原生进程自行执行，宿主不提供沙箱拦截。」（WASM 档位保持「权限」）。
- **降级**：索引 404、网络不可达或 JSON 非法时只展示引导卡（当前索引 URL、中文原因、「重试」、「配置自定义源」），不伪造任何可下载数据；
- **零硬编码色值**：所有颜色来自 `TokenPalette` / `cx.theme()`，`renderer_has_no_hard_coded_colors` 守卫已覆盖 `hub.rs`。

## 5. 验收清单

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
./scripts/bundle-macos.sh
codesign --verify --deep --strict "target/bundle/Melody Alpha.app"
```

单测覆盖：Rail 上下分区（`PluginHub` / `Settings` 只在底部区）、`PluginHub` 无侧栏自动全宽且不覆盖折叠偏好、`SettingsSection::Plugins` 不再含 `SettingsEntry::Plugins` 且无设置项插件时为空、索引序列化/反序列化、安装态对比（未安装 / 已安装 / 可更新）、URL 协议校验、`file://` 本地索引加载、市场筛选与「拉取 / 安装不得跑在渲染线程」的源码守卫。

一键安装 / 更新 / 卸载的协议与安全约束见 [`16-MARKETPLACE-INSTALL-SPEC.md`](16-MARKETPLACE-INSTALL-SPEC.md)。
