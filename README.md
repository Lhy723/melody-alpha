# Melody Alpha

[![CI](https://github.com/Lhy723/melody-alpha/actions/workflows/ci.yml/badge.svg)](https://github.com/Lhy723/melody-alpha/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](./LICENSE)
[![Platform](https://img.shields.io/badge/platform-macOS%20%7C%20Windows-lightgrey.svg)](#快速开始)

基于 **Rust + GPUI Kit (`0.11`)** 构建的本地优先跨平台桌面应用壳层（macOS / Windows），内置 **WASM 沙箱微内核 + Sidecar 原生可信伴生进程** 双运行形态插件平台。

> 仓库：<https://github.com/Lhy723/melody-alpha>　·　CI：[日常双平台工作流](https://github.com/Lhy723/melody-alpha/actions/workflows/ci.yml)（`macos-latest` + `windows-latest`：fmt / clippy / test + 脚本语法守卫）　·　发版：[Release 工作流](https://github.com/Lhy723/melody-alpha/actions/workflows/release.yml)（推 `v*` tag 自动双端打包并发布 GitHub Release）

## 核心特性

- **原生毛玻璃三段式壳层**：固定 `52px` Icon Rail + 可拖拽调宽/折叠的半透明毛玻璃侧边栏 + 不透明圆角主卡片；全窗统一单层蒙层合成，杜绝左右色差断层。
- **Kettu 风格工作台（主页 · 侧栏 · 原生页面）**：草稿会话显示起始页（按时段 / 首次 / 回归 / 周一 / 周五 / 周末轮换的问候语 + StarLine 有限爆开、紧凑 Agent 下拉（196px 触发按钮 + 可搜索浮层）、输入卡、本机 / 工作区 / 分支底栏、「对话 / 工作流」段控、真实最近会话「继续会话」Pickup、拖放覆盖层，起始位置 `max(56px, 22vh - 8px)`，首页态隐藏会话顶栏与终端条，首条消息发出时播 180ms 离开过渡）；输入卡支持红色「完全访问」警示态（已知模式 id 显示中文名）与 `Shift+Tab` 模式循环，发送键长按 450ms 弹出「立即发送 / 排队」菜单（首页与对话页 Composer 共用，空闲选「排队」也进入队列并展示暂停态卡片）；全新安装首次启动显示三段式首次引导覆盖层（欢迎 → 检查本机 6 个常用 Agent 的真实 PATH 就绪 → 完成，`Esc` /「跳过」/「完成」写回 `onboarding.completed`，旧配置无该字段按已完成处理，入场 / 退场与阶段切换均为有限过渡）；「工作流」档位在 Composer 与底栏下方显示发起卡（工作流选择器 + 竖版蓝图节点图 + 开始运行）与工作流执行状态机（顺序步骤逐步发送提示词、人工确认闸门暂停 / 继续、停止 / 失败 / 完成进度条；M68 起连续同名非空 `parallel_group` 的 ≥2 步并发执行，每步各自独占新会话，整组完成后才推进或进闸门），蓝图以左侧编号轨道串起步骤节点、虚线人工确认闸门与终点节点，状态用待执行 / 运行中 / 等待确认 / 已完成 / 失败 / 已取消徽标如实着色；设置中心新增「工作流」页可创建 / 编辑 / 删除工作流、编辑步骤（名称 / 提示词 / Agent 预设 / 并行组 / 人工确认闸门，步骤卡同样走轨道式布局）、恢复内置模板与设为当前，步骤预设与当前会话不同时在该步开始前于同工作区新建会话并切换（附上一步摘要，最多 2000 字）；工作台侧栏改为 Kettu 式主导航（新建会话 / 总览 / 产物 / 定时任务 / 市场 / 用量 / Bot；六个内置项可在「自定义导航」菜单里切换显隐、上下移动或恢复默认，结果按 id 持久化到 `sidebar_nav.nav_order` / `nav_hidden`）+ 顶栏工具 + 滑行填充 / 定位脉冲 / 悬停工具 + `Bot` / `项目` 可折叠分组（320ms 高度滑行；`Bot` 分组支持新建 / 重命名 / 删除 / 折叠与把 Bot 移入分组，未分组 Bot 统一列在末尾，上限 100 组；没有 Bot 时以单行 22px 空态提供行内「新增 Bot」与新建分组图标按钮）+ 真实更新卡与账户行，用量行显示本地累计 token 徽标（万 / 亿，零用量隐藏）；总览 / 产物 / 定时任务 / 用量 / Bot 为独立原生路由页（总览卡片显示解析后的工作区名 / 路径与会话标题 / 工作区 / Agent（缺记录回退「未知工作区」「未命名会话」，随看板刷新重新读取），并含跨工作区会话看板，最多读取 50 条并排除已归档会话（M66 起快照按工作区只读未归档会话），支持按标题 / 工作区名 / Agent id 搜索、按真实状态计数筛选（全部 / 运行中 / 等待审批 / 空闲 / 错误）、按最近活动 / 创建时间 / 标题排序、按工作区筛选与清除筛选，显示实时状态 / 工作区 / 最近活动并支持快速继续；产物真实扫描活动工作区最近修改的文件，点击可预览文本 / Markdown（带可点击大纲）/ 代码 / CSV·TSV 表格（200 行 / 40 列上限）/ HTML 惰性源码与常见图片（Fit / 100% / 有限档位缩放）；文本 / Markdown / 代码预览提供查找条（大小写不敏感、命中计数、`Enter` / `Shift+Enter` 首尾回绕、最多统计 2000 个命中、无结果与截断说明）、代码 / 文本真实行号与当前命中行滚动、Markdown 正文按源字节偏移内联高亮查找命中（普通 / 当前两档底色，分块渲染并滚到当前命中所在块，大纲点击跳到对应标题块）及复制当前预览全文（截断时如实说明）；定时任务持久化到 `routines.json`，支持间隔 / 每日（固定时区偏移，默认 UTC）/ 一次性三种计划、暂停与继续、最近运行历史，错过 ≥2 次只补跑一次，并由 30 秒低频调度器到期启动会话；可绑定本地 Bot 并在到期时改用该 Bot 的 Agent 预设、把其开场提示词放在任务提示词之前（绑定 Bot 缺失时回退任务自身设置并给出提示）；用量读本地 `token_usage` 真实聚合，含最近 7 天每日堆叠柱状图与本机月度预算进度环，Bot 可绑定 Agent 预设与开场提示词并启动会话），市场复用插件中心；右栏上下文面板提供 `文件 / 代码 / Git / 产物 / 看板 / 终端` 六个分页（产物后台扫描最近 50 个文件、看板列跨工作区会话与实时状态、终端切换 / 新建并开关底部抽屉），「文件 / 产物」两页支持按名称 / 相对路径搜索、按名称 / 大小 / 修改时间排序、复制工作区相对路径、在系统中显示与刷新（文件行另有重命名 / 删除，产物行整行点击打开代码页），文件行 / 产物行按 Code / Config / Doc / Image / Shell / Other 显示带颜色的文件类型图标徽标，工作区根目录不存在时显示友好缺失空态与提示；工作台侧栏会话行悬停省略号 / 右键提供「置顶 / 取消置顶」「重命名」「导出为 Markdown」「归档」与「删除」；置顶会话在同工作区排最前并显示图钉；归档立即从活动树 / Pickup / 右栏看板 / 总览会话看板移出（M66 起总览看板快照按工作区读取未归档会话，已归档不再出现在看板、也不占 50 条上限或计数），底部「已归档」区默认收起、显示真实数量并可展开恢复，归档后先出现 6 秒撤销条；删除先进入 6 秒撤销窗口（行 150ms 淡出左移 + 180ms 收高，底部撤销条可合并多条并撤销或立即删除）；主顶栏固定显示新建会话、刷新、Harness 管理开关、上下文面板、分屏、终端与「会话操作」省略号菜单（导出为 Markdown、导入、在新 Worktree 中新建会话、原生分叉、委派给…、交接给… 收进菜单）；两栏分屏在工作台主卡片里并排显示主窗格与紧凑次窗格，6px 分隔条可拖动调比例，支持 `⌘\` / `Ctrl+\` 快捷键、View 菜单与命令面板「切换分屏」，开关与比例持久化到 `config.json` 并在启动时恢复（见下文「两栏分屏」）；消息块悬停可分叉会话；会话内 `⌘F` / `Ctrl+F` 查找条支持命中计数、上一项 / 下一项与高亮，`⌘⇧F` / `Ctrl+Shift+F`（View 菜单「搜索消息…」与命令面板「搜索消息」也可）打开全局消息搜索弹窗（FTS5 检索落库消息，`«»` 摘要高亮、按会话分组、`↑↓` / `Enter` 跳转到命中会话）；对话流支持真实文本选区引用（待引用条「引用到输入框」→ Composer 引用芯片 → 提示词内 Markdown 引用块）、滚离底部时浮出的「跳到最新」（带新消息点）、以及外链确认框（仅 `http` / `https` 可打开，可复制 / 取消）；助手正文改由可选中的 Markdown TextView 渲染（行内代码显式使用主题 surface 底 + 正文色），链接点击一律先弹确认框；用户消息、助手回复、围栏代码块与展开后的工具卡入参 / 输出 / 内容提供复制按钮（1.5 秒「已复制」/ 2.5 秒「复制失败」，macOS / Windows 回读校验剪贴板，Linux 跳过回读）；Agent 经 ACP `elicitation/create` 发起结构化多步提问（仅 form 模式，单选 / 多选 / 自由文本 / 「其他」，题目上限 32 / 每题选项上限 64）时，对话流与 Composer 之间显示多步提问卡（必答门槛与阻塞提示、步骤条、1–9 选择 · ←/→ 切换 · Enter 前进 / 提交 · Esc 取消，提交 / 拒绝 / 取消后记录中文摘要，子委托状态显示「等待回答」）；会话左侧提供大纲面板（用户提示 + 助手 Markdown 标题 / 首关键块，上限 32 项，当前阅读段高亮，点击 / 键盘激活跳转到对应块；展开时侧栏宽度与正文留白随过渡同步插值，不遮挡正文）；当前会话存在子委托时对话流上方显示子智能体栏（真实 `Delegation.status` 状态文案 排队中 / 运行中 / 已完成 / 失败 / 已停止 / 已中断、运行中计数徽标、折叠 / 展开、点击切到子会话，缺失子会话时给中文提示）；顶栏会话菜单与侧栏会话行菜单提供「导出为 Markdown」（读取真实落库历史 + 未落库实时块，写入 Downloads 或配置目录 `exports/`）；回合运行中按 Enter 入队并在 Composer 上方显示排队卡片（运行中可对不带附件的条目点「立即引导」插话），排队消息、顺序、附件与暂停态持久化到 SQLite `queued_prompts`（迁移 V8，外键级联删除），重启后懒恢复到对应会话；审批卡片按命令风险分级显示中文徽标（递归删除 / 硬重置 / 强制推送 / 远程脚本执行等），文件路径折叠成「文件名 + 省略目录」标签，diff 按新增 / 删除 / 上下文着色并显示增删行数；首页与对话页底部输入框都支持文件拖放附件；工作台顶栏与侧栏提供「导入会话」面板，扫描本机外部 Agent 历史，支持前 20 条消息预览、多选与单次最多 20 个批量导入、已导入项不可勾选与隐藏已导入筛选，并导入到当前工作区；设置中心新增「MCP 服务器」页，启用的 stdio / http / sse 服务器随 ACP `session/new` 注入新会话，列表行与编辑器支持「测试连接」探测服务器信息与 `tools/list`（stdio / http / https / 旧版 HTTP+SSE，`sse` 先开事件流等 `event: endpoint` 再 POST）；设置中心「Agents」页浏览 55 个内置预设并按本机 PATH 做真实就绪检测（搜索、全部 / 已就绪 / 未找到计数筛选、重新检测、详情展开、官网 / 文档复制）；设置中心「外观」页提供全局排版设置（界面 / 回复 / 代码 / 终端四套字体与字号 + 实时预览，M78 起），界面、对话、设置子页、面板与插件排版按 Kettu token 对齐（M79 / M80 / M83 / M84 / M85）。详见下文「Kettu 风格工作台」与 [`docs/20-KETTU-HOME-PARITY-AUDIT.md`](./docs/20-KETTU-HOME-PARITY-AUDIT.md)。
- **本地 Agent 运行时**：`melody-engine` + `agents-acp` 驱动本地 Agent 会话，`agents-acp` 内置 55 个 ACP Agent 预设（27 旧 + 28 新，对齐 Kettu 目录里有明确 ACP 启动命令 / 包的条目）；pi-acp 在 `session/new` / `session/load` 响应里声明的启动横幅原文（`_meta.piAcp.startupInfo`）会在 `agent_message_chunk` 到达时精确丢弃一次，不依赖到达时机，消除首轮 prompt 先于横幅帧发出的竞态；未声明原文的 Agent 保留回合外过滤兜底。引擎启动打开 / 迁移 `workbench.db` 遇到瞬时锁冲突时最多重试 5 次（每次间隔 100ms）并记录启动失败日志，避免引擎线程退出导致 Agent 目录为空。引擎已提供运行中插话（`SteerPrompt`）与原生分叉（`ForkSession`）命令：工作台排队卡片在回合运行中为不带附件的条目提供「立即引导」，主顶栏「会话操作」菜单提供「原生分叉」，结果以对话流中文通知如实回报。
- **纯微内核插件宿主壳层**：Icon Rail 顶部只展示已启用插件（按 `navigation.order` 排序），底部固定保留「插件中心」与「设置」；启动时优先进入排序第一的已启用插件，没有插件（或当前插件被停用）时自动落到「插件中心」。
- **全套中文设置中心（零占位）**：
  - 12 个设置子页：常规、外观（跟随系统 / 浅色 / 深色 / 3 套预设 / 自定义 Hex / 文字（界面 / 回复 / 代码 / 终端字体与字号 + 实时预览）/ 毛玻璃透明度 / 减弱动态效果）、对话、Agents（55 个内置预设浏览 / 搜索 / 本机就绪检测 / 重新检测 / 详情展开 / 默认选择与启用开关 / 自定义 Agent）、MCP 服务器（stdio / http / sse 服务器的增删改与启停、连接测试与工具探测，含旧版 HTTP+SSE）、工作流（内置模板 / 自定义步骤 / 当前工作流）、通知、布局与标签页（侧栏宽度）、快捷键、关于、配置导入导出、重置与清理。
- **原生桌面体验**：
  - `⌘K` / `Ctrl+K` 全局命令面板（33 条内置高频命令，评分模糊搜索，覆盖 12 个设置子页（含工作流、MCP 服务器与「设置：Agents」）、5 个 Kettu 原生页面（总览 / 产物 / 定时任务 / 用量 / Bot）、全局「搜索消息」、插件中心与已启用插件的动态命令；空查询时先显示「最近使用」分组，最多 8 条，持久化在 `config.json` 的 `command_palette.recent_command_ids`）；
  - 17 条单一真源快捷键（15 条带全局键位 + 2 条仅菜单栏，含「切换分屏」`⌘\` / `Ctrl+\` 与「搜索消息」`⌘⇧F` / `Ctrl+Shift+F`），同步驱动按键绑定、macOS 原生顶部菜单栏与快捷键设置页；
  - 多屏安全窗口几何记忆（拔掉外接屏自动拉回主屏可见工作区）；
  - Windows 自绘右上角窗口控制栏（最小化 / 最大化·还原 / 关闭）与 Release 控制台隐藏。
- **统一动效底座（`motion.rs`）**：Kettu 对齐的时长 token（`100 / 120 / 150 / 160 / 180 / 200 / 210 / 220 / 260 / 280 / 300 / 320 ms` 等，另含 `340 ms` 排队卡片扇出、`560 / 680 / 620 ms` StarLine 与 `650 / 950 ms` 有限脉冲）与缓动曲线（`ease_standard` / `ease_out_quart` / `ease_out_quint` / `ease_out_expo` / `ease_fold` / `ease_segment` / `ease_picker_glide`）、可打断插值状态机（连按 `⌘B` 无缝反向折返）与 `PresenceTransition` / `GlideTransition` / `FoldTransition` / `ScaleTransition` / 错峰入场 / 排队卡片扇出 / StarLine 采样 / 弹层 / 有限脉冲等原语（全部 oneshot 有限时长，播完不再调度），支持一键「减弱动态效果」瞬切。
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

工作台与壳层侧栏提供 Kettu 风格的新建会话主页、导航侧栏与原生页面；逐项对标审计与实现状态见 [`docs/20-KETTU-HOME-PARITY-AUDIT.md`](./docs/20-KETTU-HOME-PARITY-AUDIT.md)。只读查询（用量徽标 / 产物 / 会话看板）在启动期只查询、不重复执行数据库迁移，迁移由工作台存储与引擎线程负责，避免并发抢写锁导致引擎初始化失败、Agent 目录为空。

### 新建会话主页

- **触发条件**：当前会话是空草稿（已加载、无消息块、无待审批、无错误、未在运行）时，主区显示起始页而不是对话流；此时会话顶栏与终端条一并隐藏，会话有内容后自动恢复。发出的首条消息仍走 `send_prompt` → ACP 引擎，发送那一刻才把草稿会话落库；首条消息发出时先播 180ms 离开过渡（标题上移 8px 淡出、Agent 下拉行下移 8px 淡出），过渡结束后再切到对话流，`reduce_motion` 时直接切走。
- **布局**：固定起点列（`padding-top: max(56px, 22vh - 8px)`、`padding-bottom: 32px`，下方 Pickup / 工作流卡变化时标题与输入卡不跳动）——问候语（28–36px / 600，随窗口宽度在区间内缩放，按时段 / 首次 / 回归 / 周一 / 周五 / 周末轮换，右侧 StarLine 星标）→ Agent 下拉（196px 触发按钮 `wb-agent-picker-trigger` 显示当前 Agent 图标 + 名字 + ChevronDown；点开 300px 可搜索浮层 `wb-new-agent-picker`，仅列已安装 Agent，按名称 / id 大小写不敏感过滤，行高 32px，`↑` / `↓` 首尾回绕并滚入视野、`Enter` 选择并复用 `choose_composer_agent`、`Esc` / 再次点击收起，显隐走 `PresenceTransition` 与 18ms 行错峰，`reduce_motion` 直切）→ 输入卡 → 底栏 →「继续会话」Pickup。标题 / 下拉 / 输入卡 / 底栏按 18ms 错峰入场（问候语与 Agent 行 100ms 淡入，输入卡与底栏 220ms `ease_out_quint` 上浮淡入，输入卡带左右内缩近似缩放），换草稿会话才重播。
- **问候语轮换**：时段按本地时间划分（5–11 早上、12–17 下午、18–22 晚上、其余深夜）；从未开过会话显示「你好，我是 Melody」，超过 7 天没开新会话显示「好久不见，Melody」，深夜优先于星期，周一早上 / 周五下午 / 周末各有专用句，其余回落到时段句（「早上好，Melody」等 + 两条时段候选）。同一 `period:moment` 内保持稳定，换时段 / 时刻时重新挑一句并避开上一次给同一 key 看过的句子；本地时区经 `date +%z`（Windows 用 PowerShell `GetUtcOffset`）取偏移，失败回退 UTC；离开过渡期间冻结标题。
- **StarLine**：问候语右侧的星标在进入首页会话时播一轮有限爆开（星标 560ms 过冲弹入、10 个粒子按 18ms 错峰飞散 680ms、光环 620ms 扩散淡出）；`reduce_motion` 时只渲染静态星标。纯装饰，不关联 GitHub 星标操作。
- **输入卡**：84px 高输入框（14px / 1.65 行高，跟随回复字体；`@` 提及、`/` 命令与 Enter 发送沿用工作台既有键盘处理）、附件芯片行、工具行：`+` 附件、权限 / 模式菜单（Agent 自报的 `mode` 候选；完全访问模式按钮与菜单项用警示红 + 三角警告图标；已知模式 id 在按钮与菜单中映射为中文——`full-access` / `danger-full-access` / `bypassPermissions` / `bypass_permissions` / `agent-full-access` / `dangerously-skip-permissions` / `yolo` →「完全访问」、`danger-full-access-ask` →「完全访问（按需审批）」、`ask` →「询问」、`default` →「默认」、`auto` →「自动」、`acceptEdits` / `accept-edits` →「自动接受编辑」、`plan` →「规划」、`read-only` →「只读」、`workspace-write` →「工作区访问」、`agent` →「自动审查」，未知 id 保留 Agent 自报名字或原始 id，原始 id 仍用于警示判定、保存与 `Shift+Tab` 循环）、可选思考强度菜单（仅 Agent 上报 `thought_level` 时出现）、模型菜单（长列表带过滤）、圆形 `↑` 发送（空输入灰色、有内容点亮主色）。`Shift+Tab` 在 Agent 自报的模式间循环，跳过完全访问模式（当前就在完全访问时下一步离开它）。输入框重新获得焦点时描边播一轮 650ms 焦点脉冲；模型 / 模式 / 思考强度胶囊选中项变化时各自重播 200ms 淡入上浮（按类别独立，改一个不重播另外两个）；模型菜单开合走 160ms 淡入 / 6px 落位 / 宽度 94%→100% 过渡，菜单项 18ms 错峰入场。
- **底栏**：「本机」胶囊 + 工作区下拉（显示当前工作区，含「添加本地仓库」与工作区切换，切换即新建会话）+ 分支按钮（当前工作区有 Git 分支时显示，点击打开 Git 上下文页）+「对话 / 工作流」段控（滑块 160ms 过渡；底栏控件 13px、段控 12px / 500）。
- **工作流档位**：段控可切到「工作流」，首页在 Composer 与底栏下方显示工作流发起卡：工作流选择器（内置「方案 → 实现 → 审查」「缺陷定位与修复」「文档同步」三条模板，选中项写回 `config.json` 的 `workflows.selected_id`）+ 描述 + 竖版蓝图节点图 +「N 步 · M 个人工确认」+「开始运行」。蓝图用左侧 32px 轨道把节点自上而下串起来：24px 编号圆标 + 双段步骤卡（上段名称与状态徽标，下段 Agent 预设胶囊与提示词摘要），带 `approval_gate` 的步骤后紧跟一个虚线「人工确认」闸门节点（实心小人圆徽，等待确认时用警示色脉冲），最后是终点节点；节点间实线连线带向下箭头，进入闸门的段落改为三段短虚线。顶栏还用叠层图标显示涉及的 Agent（最多 4 个）与人工确认计数。节点随首页代次做 18ms 错峰上升入场；运行态下当前步骤 / 等待确认的闸门边框播一轮 650ms 有限脉冲（播完即停，`reduce_motion` 直切）。换档时标题、输入卡与底栏保持不动，只有发起卡在下方出现 / 收起；蓝图主体最高 320px，超出在卡内滚动，工作流档位整页也可滚动，窗口较矮时底栏档位仍可触达。开始后按步骤顺序把提示词发给当前会话（每步等回合结束再推进）；带 `approval_gate` 的步骤在回合结束后暂停，等用户点「继续」；对话区顶部显示运行进度条（工作流名 + 进度摘要 + 同一份蓝图的运行态 + 继续 / 停止 / 关闭，蓝图主体最高 244px）。停止会取消当前回合并结束整条工作流，引擎报错标记失败，同一时刻只允许一条活动运行；运行期间用户按 Enter 的消息照常入队，不插进步骤之间。M68 起连续 ≥2 个填写相同非空并行组（`parallel_group`，trim 后最多 40 字符）的步骤并发执行：每步各自在同一工作区新建独立会话（即使预设相同也不复用当前会话），并在同一步骤循环中立即派发（已发出的回合与后续步骤并发执行），各自带前一批的交接摘要；整组全部完成后才推进下一批或停在闸门（同一连续并行组只允许一个有效闸门，配置层归一保留最后一个，编辑器拒绝多个）；任一步创建 / 派发失败或运行报错会记录失败步骤、取消已派发的兄弟步骤并停止派发剩余步骤；非主并行会话运行中「立即发送」退回入队，非主会话先结束 / 整组结束 / 闸门继续 / 工作流非活动时把队列归并到主会话并及时派发（闸门等待时停止也会派发空闲未暂停队列）；蓝图把并行组画成 `wb-workflow-parallel-{首步}` 组容器（「并行组「<组名>」」+「N 步同时执行」/「第 X 步失败」胶囊 + 组内各自步骤卡与「独立会话 <预设>」徽标），顶栏新增「N 个并行组」计数，闸门在整组全部结束后才等待确认；「设置 → 工作流」步骤编辑器新增「并行组（可选）」输入框并校验长度 / 同组唯一闸门。工作流定义保存在 `config.json` 的 `workflows.definitions`（内置模板缺失时自动补齐，内置模板不可删除），可在「设置 → 工作流」创建 / 编辑 / 删除 / 恢复内置模板 / 设为当前（设置页的步骤编辑器也用同一套编号轨道与步骤卡，带人工确认的步骤用虚线卡与警示徽标标出）；首页没有内联步骤编辑器；步骤的 Agent 预设按步生效：留空（跟随当前 Agent）或与当前会话预设相同（忽略大小写）的步骤复用当前会话，预设不同的步骤在该步开始前于同一工作区新建会话并切过去（新会话标题「工作流名 · 步骤名」；首步切换时若当前是空草稿则新会话创建成功后直接替换，不留下空会话）；非第一步切会话时，把上一步步骤范围内的最后一条非空助手正文作为交接摘要（最多 2000 字符，超出截断并注明原字数；上一步只有工具调用或没有文字回复时如实注明「上一步没有可用的文字回复摘要」），随本步提示词一起发送，不包含工具卡 / 思考或更早步骤；切换前把旧会话的排队消息整队转到新会话（保留顺序与暂停态），旧会话保留历史并收到「已切换到新会话」通知；预设被禁用 / 找不到或新建会话失败时整条工作流标记失败并保留原会话预设；进度卡显示当前会话 Agent（`wb-workflow-current-agent`），蓝图步骤卡对会切会话的步骤显示「新会话 <预设>」徽标，「设置 → 工作流」步骤编辑器提供「跟随当前 Agent / 具体预设」下拉。
- **继续会话（Pickup）**：首页下方列出跨工作区的真实最近会话（按 `updated_at` 倒序、排除当前会话、最多 5 条），每行显示 Agent 图标、标题、真实运行状态（空闲 / 运行中 / 等待审批 / 失败）与项目名，点击恢复该会话；标题行可折叠 / 展开（320ms 高度 + 180ms 内容透明度，折叠到位后卸载行列表），入场为 120ms 延迟后 320ms 淡入并自上方 6px 落位。没有真实会话时不显示。
- **文件拖放**：文件 / 图片可直接拖到首页输入卡、首页任意位置或对话页底部输入框上（悬停高亮）；拖入首页时铺一层「松开以附加文件」覆盖层（淡入）。与 `+` 文件选择器共用同一条附件路径——`png` / `jpg` / `jpeg` / `webp` / `gif` 图片（单张 ≤ 4 MiB）发送时内联为 `PromptPart::Image`，其余文件作为 `PromptPart::ResourceLink` 引用（在工作区内时用相对路径）；目录、超限图片或不可读文件会给出中文原因提示。附件以可移除芯片展示，随消息一起发送。

### 首次运行引导（Onboarding）

- **显隐与配置**：`config.json` 的 `onboarding.completed: Option<bool>` 是唯一真源——全新安装默认 `Some(false)`（展示），完成或跳过后写回 `Some(true)`；旧版 `config.json` 缺字段、写成 `null` 或空对象都按「已完成」处理并在 `AppConfig::normalize` 里归一为 `Some(true)`，不会把老用户拦在引导里。引导覆盖层挂在壳层根节点最上层，显示期间根级捕获全部按键（`Esc` / `Enter` 交给引导，能通过修饰键的快捷键仍照常放行），命令面板与消息搜索弹窗此时不响应；关闭后焦点还给壳层。
- **三个阶段**：`Welcome`（「欢迎使用 Melody Alpha」+ 开始 / 跳过）→ `Agents`（「检查本机的智能体」，真实 PATH 检测 + 重新检测 / 跳过 / 下一步）→ `Finish`（「一切就绪」，汇总找到的可用 Agent 数量与名称，完成）。进度条显示「第 N 步，共 3 步」；左右栏固定 320px 说明区，窗口较矮时列表区（最高 292px）内部滚动；按钮探针 `onboarding-start` / `onboarding-refresh` / `onboarding-next` / `onboarding-finish` / `onboarding-skip`。
- **常用 Agent 真实检测（`CURATED_AGENT_IDS`）**：只检测注册表里 6 个常用预设 `claude-code`、`codex`、`gemini`、`opencode`、`cursor`、`kimi`，经内置 `AgentRegistry` + `resolve_program` 在 PATH 上解析；没有显式命令的 `npx` / `uvx` 预设只检查启动器是否存在，并明确写「`npx` 启动器已就绪（首次运行会下载包 …）」，不假装包已下载；原生二进制显示真实路径或「未在 PATH 找到命令 …」。状态徽标「可用」/「未找到」，汇总为「已找到 N 个可用的智能体（共检测 6 个）」或「未在本机找到可用的智能体（共检测 6 个）」，不伪造检测中进度。进入 `Agents` 阶段与点击「重新检测」都会重新做一次同步检测。
- **键盘与动效**：`Esc` 在后续阶段返回上一步、在欢迎页等同跳过；`Enter` 前进、在完成页等同「完成」；带修饰键的快捷键不在此处理。覆盖层显隐走 320ms（`DURATION_OPEN`）有限淡入 / 位移动画，阶段正文切换走 `animated_fade_slide` 并按阶段代次防重播；`reduce_motion` 或窗口不在前台时瞬切。
- **边界**：只检测上述 6 个常用预设且在 PATH 上解析启动程序，不启动 Agent、不做 ACP 握手；`npx` / `uvx` 只证明启动器存在；没有「重新查看引导」界面入口（只有配置层 `reset()`，重置 / 导入配置后才会再次出现）；只实现了引导覆盖层自身的入场 / 退场与阶段过渡，Kettu 的 A5/A6「完成后主界面入场」未单独做。

### 会话操作（分叉 · 交接 · Worktree）

- **分叉会话**：用户消息悬停显示分叉图标、助手消息悬停显示「分叉」，点击后在当前工作区新建会话并复制截至该消息的本地数据库历史（历史最多取最近 500 条，实时块另加锚点后的实时消息；保留正文 / 思考 / 工具卡 / 内联 diff / 用量，换新消息 id；新会话标题加「 · 分叉」，沿用原 Agent / 模型 / 思考强度 / 模式，不继承 Agent 侧会话 id，也不写 `parent_session_id`）。历史块按消息 id 精确截断；实时块按「最后一个已落库历史锚点 + 锚点后的实时消息数」截断，被点的实时块尚未落库时提示「这条消息尚未保存，稍后再分叉」；草稿会话需先发送一条消息再分叉。这是本地数据库历史复制，不是 Agent 原生会话分叉。主顶栏「会话操作」菜单另有「原生分叉」项调用 Agent `session/fork`（不支持时由引擎降级并如实提示，见下文「运行中插话与原生分叉」）。
- **交接给另一个 Agent**：对话页顶栏「会话操作」菜单里的「交接给 <Agent>」项列出已安装且未禁用的 Agent（当前 Agent 标「（当前）」并禁用），选择后经与 Bot / 定时任务相同的 `launch_session_with_agent_and_prompt` 路径在活动工作区新建会话、切到目标 Agent 并发送交接提示词；提示词只带最近 24 条用户 / 助手正文（单条最多 4,000 字符，超出截断），不带工具卡与思考；新会话标题加「 · 交接」。没有对话内容或没有活动工作区时菜单项禁用。
- **在新 Worktree 中新建会话**：对话页主顶栏「会话操作」菜单里的「在新 Worktree 中新建会话」项（`wb-header-worktree-session`，M73 前为独立分支图标按钮）要求当前工作区是 Git 仓库（存在 `.git`）且引擎可用；按 `melody/wt-<n>` 分支与 `<仓库目录名>-worktree-<n>` 路径（跳过已占用分支与已存在目录）发送 `GitCmd::CreateWorktree`，等 `GitOutcome::Worktrees` 回来且目录真实存在后注册为新工作区并打开草稿会话；创建中重复点击提示「正在创建 Worktree …，请稍候」，失败在对话流提示原因。没有 Worktree 删除 / 清理界面。

### 会话内查找与导出

- **查找入口与按键**：在已有会话对话页按 `⌘F` / `Ctrl+F` 在 Composer 上方打开查找条（`workbench/find.rs` + `workbench/view.rs`，探针 `wb-find-bar`）；输入框占位「在对话中查找」，输入即重算命中并显示真实计数（`当前 / 总数`，空查询为空，无结果为警示色「无结果」）。`Enter` 或点下一项（`wb-find-next`）前进、`Shift+Enter` 或点上一项（`wb-find-prev`）后退，首尾回绕；`⌘G` / `Ctrl+G` 与 `⇧⌘G` / `Shift+Ctrl+G` 同样步进；`Esc` 或关闭按钮收起并清空查询，焦点还给 Composer。查找条显隐走有限 160ms `PresenceTransition`（淡入 + 4px 落位），`reduce_motion` 时瞬切；切换会话、回到首页或离开首页时清空查找状态；草稿首页不响应 `⌘F` 打开查找。
- **匹配范围**：只对当前会话已加载对话流里的用户正文与助手正文（Markdown 原文）做大小写不敏感、非重叠的子串匹配；多字节文本保留原始字节偏移用于高亮。工具卡片、思考块、通知 / 委派卡片不参与匹配。
- **高亮与滚动**：用户气泡正文用 `StyledText` 行内 run 标出全部命中（非当前命中浅警示底、当前命中深警示底）；助手块保留 Markdown 渲染，在块顶显示 `N 处匹配` / `当前匹配 · N 处` 标记，并用左侧警示边线与淡警示底色标出当前 / 非当前命中块；步进时把当前命中所在块滚进视野并暂停自动贴底。
- **边界**：查找只作用于当前已加载的对话块（未加载的历史不在范围内），不支持正则、全词匹配或大小写敏感开关；助手块正文不做 Markdown 内联逐字高亮（用块标记 + 边线 / 底色提示），用户块才是逐段行内高亮；离开对话页或切会话即清空。

### 导出会话为 Markdown

- **入口**：对话页主顶栏的会话操作菜单（`wb-header-session-menu`，省略号图标）与侧栏会话行悬停省略号 / 右键菜单都提供「导出为 Markdown」（`export_session_markdown`，`workbench/export.rs`）。
- **内容来源**：导出读取真实落库历史（按 500 条分页读完全部消息）与当前对话流的实时块并去重——带 `message_id` 且已在存储中的块跳过（含其后的历史工具块），未落库但带 `message_id` 的块原样输出；无 `message_id` 的实时块按回合缓冲（支持文本 → 工具 → 文本被拆成多个助手块），拼接正文后与下一条未消费的存储助手消息对账，工具卡按 id（或标题 / 状态 / 类型）匹配去掉已落库部分；`system` / `tool` 角色按助手块导出。生成 `# 标题`、事实列表（Agent、可选模型、可选项目、UTC 导出时间）与 `## 用户` / `## 助手` 正文、`### 工具：…` 卡片（状态 / 类型 / 位置、入参 / 输出 / 内容、真实 diff），代码块围栏会避开内容中最长的反引号串。不导出思考块、通知 / 委派卡片或用量信息。
- **写入位置与文件名**：优先写到用户 `~/Downloads`（目录不存在时回退到 `<config_root>/exports/`）；文件名由清洗后的标题（保留字母数字 / 中文 / `_` / 内部 `.`，其余折叠为 `-`，最多 48 字符，空标题回退 `conversation`，Windows 保留设备名加 `_` 前缀）加 UTC 时间戳 `<YYYYMMDD-HHMMSS>.md`；同名文件已存在时顺延 `-2`、`-3` 后缀，不覆盖已有导出。成功 / 失败经应用内 Toast 报告真实保存路径或中文错误原因。
- **边界**：导出是当前时刻的快照副本，不修改会话、不写回数据库；只支持 Markdown，不导出附件、图片、思考过程、用量或通知 / 委派卡片；导出内容以真实存储与实时文本为准，不重新排版或摘要。

### 全局消息搜索（⌘⇧F）

- **入口**：全局快捷键 `⌘⇧F` / `Ctrl+Shift+F`（`OpenSearch`，`shortcuts.rs` 新增 `open-message-search`）、macOS View 菜单「搜索消息…」与命令面板「搜索消息」（`OpenSearchMessages`，导航分类）；在任意路由按快捷键呼出 600px 模态弹窗（距顶 88px、30% 遮罩），再按一次或 `Esc` / 点遮罩关闭并把焦点还给壳层。命令面板与消息搜索不会叠在一起：打开一个会先关掉另一个；首次引导显示期间两者都不响应。
- **检索**：输入框占位「搜索所有会话的消息…」，停顿 120ms（`SEARCH_DEBOUNCE_MS`）后在后台线程只读打开 `<config_root>/workbench/workbench.db`（不跑迁移）并调用 `MessageRepo::search` 做真实 FTS5 查询（`messages_fts` 的正文与标题由触发器同步，CJK 逐字切分，bm25 权重正文 6 / 标题 2、时间倒序兜底）；忽略空白后少于 2 个字符（`MIN_QUERY_CHARS`）不发起检索；单次最多展示 `SEARCH_RESULT_LIMIT = 50` 条命中；每条命中补查消息角色；查询变化会推进 `request_seq` 丢弃过期结果，旧结果不会覆盖新查询。数据库不存在或查询失败时如实显示中文错误与「重试」，不伪造命中。
- **结果展示**：命中按会话分组（保持首次出现顺序）；分组头显示会话标题（空标题回退「未命名会话」）+「N 条」；命中行显示角色徽标（用户 / 助手 / 系统 / 工具 / 消息）与摘要，摘要里的 `«…»` 标记由 `split_snippet` 拆成高亮段并渲染为半粗 + 强调底色（未配对的 `«` / `»` 按字面保留，空 `«»` 不生成高亮段）；底部栏显示「↑↓ 选择 · ↩ 打开会话 · esc 关闭」与「N 条命中 · M 个会话」。结果区最高 420px 内部滚动，`↑` / `↓` 首尾回绕并按含分组标题的真实行号滚动定位。
- **打开命中**：`Enter` 或鼠标点击命中行打开该会话——弹窗先关闭，壳层按命中 `session_id` 从数据库读取所属工作区，经与总览看板「继续」相同的 `resume_board_session` 进入工作台并选中会话；会话已被删除时只记日志、停留在当前页面。弹窗显隐走 160ms `PresenceTransition`，`reduce_motion` 时瞬切。
- **边界**：只检索已落库到 `messages` 表的本地消息（对话流里未落库的实时块与排队中的提示词搜不到）；只展示前 50 条命中、无分页 / 「更多」；匹配走 FTS5 查询（CJK 逐字 + 短语匹配），不是子串 / 正则 / 全词 / 大小写敏感开关；标题命中也会返回对应消息；打开命中只跳到会话，不定位到具体消息气泡；没有按角色 / 会话 / 时间筛选。

### 会话交互：选区引用 · 跳到最新 · 外链确认

- **选区引用（quote）**：用户气泡用可选中文本、助手正文改为可选中 Markdown `TextView`；在消息块上松开左键后延迟读取窗口真实选中文本，非空时在对话区顶部浮出待引用条 `wb-quote-selection`（`引用 · {角色} · {单行预览}`，按钮「引用到输入框」`wb-quote-selection-apply` / 「取消」`wb-quote-selection-cancel`）。来源角色按本次拖动的起点与经过的消息块推断：只经过用户 →「用户」，只经过助手 →「助手」，同时跨用户与助手或起点不确定 → 中性「对话」；点击消息块时在同一位置收起点，从空白起拖则在进入第一个消息块时补记。点击「引用到输入框」后收成 Composer 上方的引用芯片 `wb-composer-quote`（`引用 · 角色` + 96 字符预览 + X 移除 `wb-composer-quote-remove`），清掉窗口选区并把焦点交给 Composer。文本统一换行（CRLF / CR → LF）、把连续 3 行以上空行压成一段并裁剪首尾空白，按 `QUOTE_MAX_CHARS = 2000` 字符截断并加 `…`。发送时把芯片拼进提示词：`> 引用自用户消息：` / `> 引用自助手消息：` / `> 引用自对话内容：` 开头的 Markdown 引用块 + 空行 + 用户输入（排队路径同样生效）；发送成功清空芯片，派发失败把芯片与附件一起放回、不丢内容；切换会话收起待引用条、拖动状态与外链确认，已生成的引用芯片按会话保留（切到其他会话不显示，切回原会话仍恢复，A→B→A 不丢）。
- **跳到最新**：对话流滚离底部超过 24px（`JUMP_VISIBLE_THRESHOLD`）且没有贴底时，右下角浮出 `wb-jump-latest`（箭头 +「跳到最新」）；滚离期间有新增内容（流式增量、工具卡、回合结束、委派卡、通知）时记下 `unseen`，按钮上追加主色圆点 +「新消息」。点击后回到底部、恢复自动贴底并清掉新消息指示；回滚到底部也会自动确认。按钮显隐走 160ms `PresenceTransition`（淡入 + 上移），`reduce_motion` 瞬切；内容不足一屏或贴底时不渲染。
- **外链确认**：助手 Markdown 里的链接点击经 `TextView::on_link_click` 进队列，下一次渲染弹出确认框 `wb-link-confirm`（标题「打开外部链接？」）。地址超过 64 字符（`LINK_DISPLAY_MAX_CHARS`）时截断显示，悬停地址区域展开完整地址 `wb-link-confirm-full`；按钮为「复制链接」（`wb-link-confirm-copy`，复制完整原文并显示「已复制到剪贴板」）、「取消」（`wb-link-confirm-cancel`）与「打开」（`wb-link-confirm-open`，经系统默认浏览器打开）；`Esc`、点遮罩或「取消」关闭且不打开。只有 `http://` / `https://` 且主机合法的地址可打开（`sanitize_external_url` 拒绝控制字符、空白、缺主机与非 http(s) 协议如 `javascript:` / `file:` / `data:` / `mailto:` / `ftp:`）；不支持的地址显示「仅支持打开 http / https 链接，已阻止该地址。」且不提供「打开」按钮、复制也禁用。
- **Esc 顺序**：工作台根级 `Esc` 依次关闭外链确认 → 待引用条（并清窗口选区）→ 查找条 → Composer 引用芯片；输入框里的斜杠 / 提及浮层由 Composer 自己先关。`⌘F` 打开的查找条按一次 `Esc` 只关查找，不会顺带清掉引用芯片。
- **边界**：引用只取已加载对话流里的用户 / 助手正文并可跨块拼接，工具卡 / 思考 / 通知不参与；引用正文最多 2000 字符、芯片预览最多 72 / 96 字符；角色是按拖动起点与经过块推断的标注（起点不确定时标「对话」）；外链确认只覆盖助手 Markdown 里可点击的链接，确认框不持久化、不提供行内预览或 favicon。

### 会话大纲与长按发送菜单

- **会话大纲（`workbench/outline.rs`）**：从当前已加载的对话块构建——用户块取第一条非空行的完整文本（`Prompt`）；助手块取围栏代码块之外的全部 Markdown 标题（`#`–`######`，按 ATX 规则要求 `#` 后为空白并去掉末尾 `#`，`Heading`），没有标题时退回首个关键块（跳过围栏与空行 / 分隔线，清掉引用、列表与强调前缀，`KeyBlock`）；工具卡、通知、委派块不生成条目。条目上限 `MAX_OUTLINE_ENTRIES = 32`，超出按顺序保留前 32 项并在标题计数里如实写 `32/总数`，列表底部注明「仅显示前 32 项 · 共 N 项」；没有可列条目时整个大纲不渲染。
- **两种形态**：默认收起为对话区左侧 26px 窄轨 `wb-outline-rail`（展开按钮 `wb-outline-toggle` + 每个条目一条可点击短条 `wb-outline-dash-{i}`，当前项 14px 主色、其余 8px）；点击展开为 220px 浮层卡 `wb-outline`（标题按钮「大纲 · N」，列表最高 240px 内部滚动，条目按钮 `wb-outline-entry-{i}`，标题条目前缀按级别显示 `#` / `##` / `###`，当前项主色高亮）。窄轨宽 26px、展开侧栏宽 220px，展开时对话正文左内边距由 46px 插值到 240px（侧栏右缘 8 + 220 + 12 间距），两者由同一 `PresenceTransition` 进度驱动，正文随侧栏过渡右移不被遮挡，`reduce_motion` 直接落位。
- **当前段跟踪与跳转**：按各条目所在块的可见顶部与阅读线（`READING_LINE_OFFSET = 56px`）取最后一个越过阅读线的条目，同一助手块的多个标题固定激活该块首个条目，贴底时激活最后一项；布局未就绪时下一帧重试。点击条目（按钮本身可键盘聚焦激活）或点击窄轨短条会调用 `scroll_to_top_of_item` 跳到对应块、暂停自动贴底、清掉新消息指示、即时高亮该条目，并把展开卡收回到窄轨。
- **发送键长按菜单（450ms）**：对话页发送按钮 `wb-composer-send` 与首页圆形发送键 `wb-composer-send-round` 在按住 `HOLD_MS = 450ms` 后弹出菜单 `wb-send-menu`：**立即发送**（`wb-send-menu-now`）、**排队**（`wb-send-menu-queue`）、**取消**（`wb-send-menu-cancel`）。阈值前松手仍是普通点击并立即发送；菜单打开后松手会吞掉这次点击、菜单保持打开等选择；阈值前指针移出按钮取消计时；空输入不弹菜单；菜单打开时再按一次发送键只收起菜单且不发送；`Esc` 或切换会话关闭菜单。菜单显隐走有限淡入上滑，`reduce_motion` 瞬切。
- **立即发送 / 排队语义**：「立即发送」在空闲时直接派发；在运行中 / 等待审批时若没有活动工作流、不带附件且同会话没有在途插话，则直接下发 `EngineCmd::SteerPrompt`（在途标记 `pending_steer = 0`，不产生幻影用户消息），否则按既有入队规则入队。「排队」即使会话空闲也把当前输入与附件放进既有队列：空闲入队时把该会话队列标为暂停（不会声称自动发送），排队卡片如实显示暂停态与「继续发送」按钮，点击后才发出队首；运行中「排队」与按 Enter 入队一致。首页也渲染同一张排队卡片；两种路径都会把队列与暂停态写回 SQLite（见下文「运行中插话与原生分叉」与 §7.2.40）。
- **边界**：大纲只覆盖当前已加载的对话块（未加载的更早历史不在内），上限 32 条，只生成用户提示与助手 Markdown 标题 / 首个关键块，同一块内多条标题共享同一跳转目标，不提供编辑 / 拖拽 / 重排；长按菜单只在发送键（首页与对话页）上、输入非空时生效，阈值固定 450ms，空闲选「排队」需要用户再点「继续发送」，不会自动开始回合。

### 子智能体栏（M63）

- **模型**：当前会话的直接子委托来自 `delegations`（`Delegation.parent_session_id == 当前会话`），按委托 id 与子会话 id 去重；`SubagentState::from_status` 按真实 `Delegation.status` 映射为 `排队中`（`queued` / `pending`）、`运行中`（`running`，未知值也归此）、`已完成`（`done`）、`失败`（`failed`）、`已停止`（`cancelled`）、`已中断`（`interrupted`），只有排队中 / 运行中计为进行中。标题取子会话标题（截 32 字符），缺失时回退「委派 · <Agent 名>」；提示词预览截 48 字符、回执截 24 字符，都折叠空白并超出补 `…`。进行中的按创建时间倒序排前、已结束的按更新时间倒序排后（并列按委托 id）。徽标在存在进行中时显示「N 运行中」，否则显示总行数「N 个」；没有子委托时整条栏不渲染。
- **界面与交互**：栏 `wb-subagent-bar` 位于对话流 `wb-transcript` 上方（外层 `wb-subagent-bar-slot`），头部 `wb-subagent-bar-header` 含 Split 图标、「子智能体」、计数徽标 `wb-subagent-count`（有进行中时主色，否则弱化色）与 `wb-subagent-toggle`（「收起 / 展开」）；列表 `wb-subagent-bar-list` 最高 168px 内部滚动，显隐走有限 `PresenceTransition`（`reduce_motion` 直切）。每行 `wb-subagent-row-<委托 id>` 显示状态色圆点、标题、提示词预览与状态徽标（有回执且不同于状态文案时写成「状态 · 回执」）；点行调用 `reveal_delegation` 切到子会话（记住委托所属工作区；子会话不在内存时从存储补读并加入 `child_sessions`），成功后清掉提示；子会话没有子委托时栏隐藏。
- **诚实提示**：子会话缺失或不可用时留在当前会话，在栏内显示 `wb-subagent-note` 中文提示——「子会话不可用：这条委派没有关联的子会话」「…找不到对应的子会话（可能已被删除）」「…读取子会话失败」「…缺少工作区信息」；提示按会话保存在 `ChatState.subagent_note`，成功揭示后清掉。
- **边界**：只读取当前会话已登记的委托（不跨会话聚合，也不递归展开孙会话）；未知状态字符串按「运行中」处理；只切换已存在的子会话，不代建子会话；折叠状态只在当前 `ChatState` 内存中，不持久化；没有搜索 / 筛选；列表超过 168px 靠内部滚动。

### 消息与围栏代码块复制（M65）

- **载荷与上限**：`workbench/copy_action.rs` 统一提取复制载荷——`extract_copy_payload` 把 CRLF / CR 归一为 LF 并去掉首尾空白，空白内容返回 `None`；超过上限按字符边界截断并标记 `truncated`。消息上限 `MESSAGE_COPY_MAX_CHARS = 200_000`，代码块上限 `CODE_COPY_MAX_CHARS = 100_000`；`code_copy_payload` 额外裁掉首尾空行与行尾空白但保留每行缩进，只复制围栏内代码，不含围栏与语言行。载荷在点击时才提取 / 归一化，渲染帧只做无分配的 `has_copyable_text` 检查。
- **反馈与代次**：`COPY_FEEDBACK_DURATION = 1500ms` 显示「已复制」，`COPY_FAILURE_DURATION = 2500ms` 显示「复制失败」，按目标（用户消息 / 助手回复 / 代码块；M71 起增加工具卡入参 / 输出 / 内容）隔离；`ChatState.copy_generation` 单调递增，换历史清空当前反馈但不重置代次，旧计时器撞不上新代次；超时只在代次匹配时收起。
- **剪贴板校验**：写入后 macOS / Windows 回读比对（不一致或读不到视为 `CopyOutcome::Unavailable` → 显示「复制失败」）；Linux 的 GPUI 后端在 Wayland 下读不到自己刚写的 selection，因此跳过回读并直接视为已写入（代码内已注明 skip）；空载荷为 `Empty`，不显示成功提示。
- **入口与探针**：用户消息右侧 16px 窄槽 `wb-copy-<下标>` 悬浮或反馈时显示，紧凑槽不渲染文字 pill（仅切换勾选图标并更新 tooltip / aria 标签，避免遮挡气泡，几何测试覆盖默认与 `reduce_motion`）；助手回复底部操作行 `wb-assistant-copy-<下标>` 与「分叉」并排，显示「复制」/「已复制」/「复制失败」；Markdown 围栏代码块经 `TextView::code_block_actions` 在右上角常驻语言标签（有语言时）与 `wb-code-copy-<下标>-<key>`（探针 `wb-code-copy-<下标>`，key 取源码 span 起点，缺失时用 FNV-1a `stable_text_key`），并通过 `with_code_block(StyleRefinement::default().pt(px(28.)))` 预留顶部空间。空闲按钮不写死子元素颜色，悬停继承前景色；反馈色为 success / danger，文字淡入受 `reduce_motion` 控制。
- **边界**：M65 时工具卡片的入参 / 输出尚未加复制（**M71 已补齐入参 / 输出 / 内容复制，见下文「工具卡片复制（M71）」**）；用户消息的紧凑反馈只有图标 / tooltip / aria 变化，无浮动「已复制」文字；反馈只在 `ChatState` 内存中，不跨重启保留；载荷超过 20 万 / 10 万字符按字符截断（只记调试日志，界面不单独提示）；Linux 剪贴板回读跳过；只复制文本，不复制图片、表格结构或思考（工具卡由 M71 单独提供）。

### 总览看板与已归档会话（M66）

- `read_session_board_snapshot`（`shell/mod.rs`）改为读取工作区列表后逐工作区调用 `SessionRepo::list_by_workspace_active`，只把未归档会话放进总览看板，因此已归档会话不再出现在总览看板、不占 50 条快照上限、不触发截断，也不计入状态计数（待删会话过滤保持原样）；归档恢复后重新出现在看板并按真实数量触发截断。M74 起总览统计卡片同时显示解析后的工作区名 / 路径与会话标题 / 工作区 / Agent（见下文「总览卡片名称解析（M74）」）。详见 `docs/20-KETTU-HOME-PARITY-AUDIT.md` §7.2.56。

### 工作流并行分支（M68）

- **配置与批次**：`WorkflowStepConfig.parallel_group: Option<String>`（`#[serde(default)]`，旧配置缺字段读出 `None` 保持顺序；trim、空白归一 `None`、截断 `WORKFLOW_STEP_PARALLEL_GROUP_MAX_CHARS = 40` 字符）。`plan_step_batches` 只在连续 ≥2 个步骤共享同一非空组名（trim 后比较）时合成并行批，单步组 / 未设组 / 非连续或不同组名仍按顺序；`effective_approval_gate_count` 把整组并行步骤按一次人工确认计数，`normalize_parallel_group_gates` 在配置层保留组内最后一个闸门。`plan_step_sessions` 为并行组每一步规划独占新会话（目标预设取步骤自身预设，未设则沿用进入该组时的当前预设）。
- **并发执行与失败**：`dispatch_workflow_parallel` 在同一工作区为组内每一步新建独立会话（即使预设相同也不复用当前会话，标题仍「工作流名 · 步骤名」），并在同一步骤循环中立即派发（已发出的回合与后续步骤并发执行），每步带前一批的交接摘要（最多 2000 字，复用 `build_handoff_prompt`）；组内全部步骤回合结束后才提交主会话（落到组内最后一步的会话）并推进下一批或进入闸门；任何一步创建 / 派发失败立即取消已派发的兄弟回合（`CancelTurn`）、记录具体失败步骤、不再派发剩余步骤并不自动重试；运行中某步引擎报错同样取消仍在运行的兄弟步骤并标记失败。`progress_label` 显示「并行组「<组名>」· 第 a-b/N 步」/「等待确认 · 并行组「<组名>」· 第 a-b/N 步」。
- **蓝图与编辑器**：首页发起卡与对话区进度条的蓝图把并行组渲染成 `wb-workflow-parallel-{首步}` 组容器：Network 图标 +「并行组「<组名>」」+ 状态色胶囊（「N 步同时执行」，失败时「第 X 步失败」）与组内每步各自的步骤卡；并行步骤卡下半区显示「独立会话 <预设>」/「独立会话」徽标；蓝图顶栏新增 `wb-workflow-parallel-pill`「N 个并行组」；组内尚有步骤未结束时闸门保持未到达态，闸门文案改为「并行组「<组名>」已全部结束，确认后继续下一步」/「并行组「<组名>」全部完成后暂停，等你确认再继续」。「设置 → 工作流」步骤卡新增「并行组（可选）」输入框与说明，保存时去空白并归一 `None`；校验并行组名超 40 字符与同一连续并行组多个闸门（明确报错）；相邻步骤同组时连接线用主色。
- **队列与停止**：非主并行会话运行中「立即发送」不得插话、退回入队；工作流活动期间其归属会话的消息继续入队不直发；非主会话先结束 / 整组结束 / 闸门继续时把队列归并到主会话（保留顺序 / 附件 / 暂停态）；工作流进入完成 / 取消 / 失败后 `flush_retired_workflow_queues` 把主会话与已退休并行会话里空闲且未暂停的队列立即派发；闸门等待时停止没有引擎 Idle 事件，因此 `stop_workflow` 也会立即派发空闲未暂停队列。
- **边界**：并行只合并连续且同名非空的 ≥2 步，单步组 / 非连续组 / 不同组名按顺序执行；同一连续并行组只允许一个有效人工确认闸门（配置层归一保留最后一个，编辑器拒绝多个），整组完成后停一次；并行步骤必须各自独占新会话（同预设也不复用当前会话），每组限定同一工作区；失败不自动重试；同一时刻仍只允许一条活动运行，运行状态只在内存；蓝图仍只读；队列归并只在内存与本地 SQLite `queued_prompts` 中完成。

### 结构化提问卡片（M69）

- **ACP 协议**：`agents-acp` 客户端能力只声明 `elicitation.form`（不声明 `url`，不打开外部页面）；反向请求同时接受 `elicitation/create` 与 `elicitation/request`，`QuestionRequest::from_params` 只解析 `mode: "form"` 的 `requestedSchema`：`string` + `oneOf` / `enum` 单选、`array` + `items.anyOf` / `oneOf` / `enum` 多选、纯 `string` 自由文本、`x` + `x_other` 配对（`_other` 不能必填；必答选择题带 `_other` 时必须含 `other` 选项），按自然顺序排题；上限 `MAX_QUESTIONS = 32`、`MAX_QUESTION_OPTIONS = 64`、标题 200 / 说明 500 / 表单说明 2000 字符（截断补 `…`）；非法 / url / 不认识的表单直接回 `decline`，回合结束或超时回 `cancel`（不挂起 Agent 回合）；响应体只有 `Accept` 带 `content`，`Decline` / `Cancel` 只回动作，答案映射把自由文本写回自己的字段、带 `_other` 的选择题把自定义文本写进 `_other`（Droid 风格单选 `other` 用自定义文本替代选项值 `other`，多选额外并入 `other`）。
- **引擎桥接**：`EngineCmd::RespondQuestion { session_id, request_id, action, answers }`、`EngineEvent::QuestionRequest { session_id, request_id, title, message, questions, queue }` 与 `QuestionResolved`；提问入队时把会话状态置 `WaitingApproval`，回写时映射 `content`（必答题未答的兜底按 `Decline` 回）并移出队列，回合结束 / 会话关闭 / 清理时 `drain_questions` 逐个发 `QuestionResolved` 收起残留卡片；回写失败提示「提问回写失败：…」。
- **多步卡片**：`workbench/question_card.rs` 的 `QuestionDeck` 维护题号、每题草稿（选项下标 + 自定义文本）与有限步进动效（步进 150ms `DURATION_FAST` 水平 12px 推入 / 回退，入场 160ms `DURATION_STANDARD` 6px 上浮，`reduce_motion` 瞬切）；支持多选切换 / 单选替换、单选「其他」与文本互斥、必答门槛（当前题必答未答不能前进，向前跳落到第一道未答必答题，最后一题提交要求整张表单必答全答且至少有一个可发送字段）、阻塞原因提示（「第 N 题为必答题」/「至少回答一题后再提交」）、提交 / 拒绝 / 取消摘要（「已提交提问「标题」：…」/「已拒绝提问「标题」」/「已取消提问「标题」」）并作为通知记入对话流。
- **界面与键盘**：卡片 `wb-question-card` 位于对话流与 Composer 之间（`wb-question-shell`），卡头显示标题 / 表单说明 /「还有 N 个待回答」/「问题 N / M」与可点击步骤条 `wb-question-step-{index}`；当前题带「必答」徽标与说明；选择题 `wb-question-option-{index}`（1–9 快捷键角标，选项列表 `wb-question-options` 最高 260px 内滚动），允许文本时显示 `wb-question-input`（占位「输入回答…」或「其他（可选）」）；底部「上一步」`wb-question-back`、「拒绝」`wb-question-decline`、「取消」`wb-question-cancel`、主按钮 `wb-question-next`（非最后一题「下一步」，最后一题「提交」，必答未答 / 不可提交时禁用）；提示行显示阻塞原因或「1–9 选择 · ←/→ 切换 · Enter 下一步 · Esc 取消」/「Enter 提交 · Esc 取消」。卡片获得焦点时根级捕获快捷键：`1`–`9` 选项、`←/→` 上一步 / 下一步、`Enter` 前进 / 提交、`Esc` 取消（焦点在 Composer 输入框时让位给输入，只拦截 `Cmd/Ctrl+Enter` 前进 / 提交，纯 `Esc` 仍归 Composer 关闭浮层 / 清引用 / 取消长按；焦点在提问输入框时只拦截 `Cmd/Ctrl+Enter` 前进 / 提交与纯 `Esc` 取消，其他组合键如 `Cmd/Ctrl+←/→`、`Cmd/Ctrl+1` 交还输入框处理）；输入框按（会话 id、请求 id、题号）作用域保存，切题来回不丢，不同会话拿到同一请求 id 各自保留；有子委托时消息显示「等待回答」，侧栏状态行在等待提问时也显示「等待回答」。
- **边界**：只处理 ACP `elicitation` 的 `form` 模式（`url` 模式 / 不认识的 schema / 非法配对直接 `decline`）；只支持 string oneOf / enum、array、自由文本与 `x` + `x_other`，不支持嵌套对象 / 数字 / 布尔题；题目上限 32、每题选项上限 64；单会话多张待答卡只显示队首（其余显示「还有 N 个待回答」），不支持批量提交；未回答卡片只在内存中，重启不恢复；等待提问与等待审批共用 `WaitingApproval` 状态，界面与委派消息用「等待回答」区分。

### Markdown 预览内联查找高亮（M70）

- **偏移保留解析**：`plugins/renderer.rs` 的 Markdown 解析改为带源字节偏移的 `MappedText { text, offsets }` / `parse_markdown_mapped`，标题、段落、列表、引用、围栏代码、表格、摘要 / 分隔线与行内强调 / 代码 / 表格单元格都保留每字符的源偏移映射；`parse_markdown` 仍返回原 `Vec<MarkdownBlock>`。
- **内联高亮**：`MarkdownHighlightStyle { inactive_bg, active_bg }`、`MarkdownFindHighlight { ranges, active, style }`、`MarkdownMatchKind::{Inactive, Active}`；`highlight_segments_mapped` 把源命中区间映射成显示字节片段，`highlight_styles` 生成两档底色，`highlighted_plain_text` 在有命中时用 `StyledText::new(...).with_highlights(styles)`，无命中保持普通字符串；新增 `render_markdown_readonly_highlighted`；普通渲染路径（`render_markdown_readonly` / `render_markdown` 传 `None`）保持不变。
- **分块渲染与滚动**：`shell/artifacts_preview.rs` 用 `split_markdown_chunks` 按空行与标题边界切块（围栏代码块内的空行不切、CRLF 保持真实字节偏移），`markdown_line_offsets` + `chunk_index_for_offset` 把偏移映射到块，`localize_find_ranges` 把整篇命中裁剪到当前块并重映射 `active`；预览逐块渲染 `render_markdown_readonly_highlighted`，普通命中底色 `selection.alpha(0.7)`、当前命中 `warning.alpha(0.55)`；当前命中变化时用 `markdown_scroll.scroll_to_item(chunk_index)` 滚到所在块（同一命中不重复抢滚），大纲点击改用 `scroll_to_top_of_item(chunk_index)` 跳到对应 ATX 标题块。M62 的 Markdown「匹配行」面板（`artifact-markdown-find-lines-*`、`markdown_match_scroll`）已从预览中移除。
- **边界**：只覆盖单文件预览已读取的 256 KiB 文本前缀；命中按源字节区间映射，每个显示字符只归属一个块（跨块命中按块裁剪）；当前命中只有单个激活项；分块按空行与标题边界切分，不是任意偏移分页；查找仍不区分大小写、无正则 / 全词 / 大小写开关、最多 2000 命中。

### 工具卡片复制（M71）

- **目标与载荷**：`CopyTarget` 新增 `ToolInput { block }` / `ToolOutput { block }` / `ToolContent { block }`，与 M65 共用同一套 `ChatState.copy_feedback` / `copy_generation` 反馈（1.5 秒「已复制」/ 2.5 秒「复制失败」、代次防旧定时器、macOS / Windows 回读校验、Linux 跳过回读）；`TOOL_COPY_MAX_CHARS = 200_000`，`tool_copy_payload` 把 CRLF / CR 归 LF、去首尾空白、空白返回 `None`、超限按字符截断，载荷在点击时才提取。
- **界面**：展开的工具卡片中「入参」/「输出」/「内容」区块头右侧各放复制按钮（探针 `wb-tool-{input|output|content}-copy-{块}`，空闲标签「复制入参」/「复制输出」/「复制内容」，点击经 `apply_copy_target` 取对应字段写入剪贴板并记录反馈）；没有输出时不渲染输出复制按钮，内容为空字符串时不渲染内容复制按钮，入参 / 输出 / 内容为纯空白时显示禁用按钮（点击不改写剪贴板、不假装成功）。
- **边界**：只有展开的工具卡片才显示复制按钮；只复制该区块的原始文本（不复制文件路径标签、diff 结构或工具图标）；上限 20 万字符且界面不单独提示截断；反馈只在内存中，不跨重启保留；Linux 跳过剪贴板回读；路径、diff 与状态不提供复制。

### 首页 / 对话视觉对齐（M73）

- **大纲侧栏不遮挡正文**：`workbench/outline.rs` 新增几何常量 `OUTLINE_RAIL_WIDTH = 26px`、`OUTLINE_PANEL_WIDTH = 220px`、`OUTLINE_PANEL_LEFT = 8px`、`OUTLINE_PANEL_GAP = 12px`、`OUTLINE_RAIL_GUTTER = 46px` 与 `OUTLINE_PANEL_GUTTER = 240px`；`outline_panel_width(progress)` 在 26→220px 间插值、`outline_transcript_gutter(progress)` 在 46→240px 间插值（进度夹紧到 `0..=1`，任何进度下留白都让开侧栏右缘 + 12px 间距）。`view.rs` 用同一段 `outline_presence.progress(now)` 驱动展开外壳宽度与对话流左内边距，展开 / 收起时正文随侧栏右移不被遮挡；`reduce_motion` 下直接落位。
- **模式中文展示名**：`known_mode_name` / `mode_option_label` / `mode_choice_label` 把已知模式 id 映射为中文（`full-access` / `danger-full-access` / `bypassPermissions` / `bypass_permissions` / `agent-full-access` / `dangerously-skip-permissions` / `yolo` →「完全访问」、`danger-full-access-ask` →「完全访问（按需审批）」、`ask` →「询问」、`default` →「默认」、`auto` →「自动」、`acceptEdits` / `accept-edits` →「自动接受编辑」、`plan` →「规划」、`read-only` →「只读」、`workspace-write` →「工作区访问」、`agent` →「自动审查」）；未知 id 保留 Agent 自报名字或原始 id，`None` 回退「默认模式」。原始 id 仍用于完全访问警示判定、保存、下发与 `Shift+Tab` 循环。
- **首页 Agent 搜索下拉**：`wb-new-agents` 触发按钮 `wb-agent-picker-trigger` 为 196px × 34px 圆角胶囊（当前 Agent 图标 `wb-new-agent-trigger-icon-{id}` + 名字 + ChevronDown）；点开 300px 浮层 `wb-new-agent-picker`（`Anchor::TopLeft`、偏移 6px），含搜索框（`agent_filter`）与 `wb-agent-list-shell` / `wb-agent-list`（最高 `(menu_max_height - 44).max(120)`、内部滚动），只列已安装 Agent，行 `wb-new-agent-{id}` 高 32px、图标 `wb-new-agent-icon-{id}`，选中项带描边与 Check 图标，空过滤显示「没有匹配的 Agent」。`filter_agents` 按名称 / id 大小写不敏感子串过滤、空查询返回全部；打开时清空查询并聚焦搜索框；无修饰键 `↑` / `↓` 首尾回绕并滚入视野、`Enter` 选择并调用 `choose_composer_agent`、`Esc` 收起；点击行同样选择并收起；显隐走 `PresenceTransition` 与 18ms 行错峰，`reduce_motion` 直切。没有已安装 Agent 时退化为 34px 提示行「正在检测 Agent…」/「没有可用的 Agent」。
- **顶栏「会话操作」溢出菜单**：主顶栏固定保留 7 个可见按钮——新建会话 `wb-header-new-session`、刷新 `wb-refresh`、Harness 管理 `wb-harness-toggle`、上下文面板 `wb-header-context-panel`、分屏 `wb-header-split`（紧凑次窗格为 `wb-header-split-close`）、终端 `wb-header-terminal` 与省略号「会话操作」`wb-header-session-menu`。次要会话动作收进该菜单（可滚动、`menu_max_height` 限高）：导出为 Markdown、分隔线、「导入」（勾选态，探针 `wb-header-import-sessions`）、「在新 Worktree 中新建会话」（`wb-header-worktree-session`）、「原生分叉」/「分叉中…」（`wb-header-native-fork`）、分隔线、「委派给 <Agent>」（每个已安装 Agent，首个项带 `wb-header-delegate-slot` / `wb-header-delegate` 探针，无可用时禁用「委派（没有可用的 Agent）」）、分隔线、「交接给 <Agent>」（每个已安装且未禁用的 Agent，当前 Agent 写「交接给 <名称>（当前）」并禁用，无可用时禁用「交接（没有可用的 Agent）」，探针 `wb-header-handoff`）；各动作的禁用条件与行为不变。
- **助手 Markdown 行内代码样式**：`assistant_markdown_style(palette, is_dark)` 显式 `.with_inline_code(HighlightStyle { background_color: Some(palette.surface.alpha(0.75)), color: Some(palette.foreground), .. })`，替代此前沿用 `TextViewStyle::default()` 的浅色 accent 行内代码底（深色主题下白底白字）；正文 / 弱化前景 / 链接 / 选区 / 边框 / 代码块底色 `surface.alpha(0.45)` / 代码块顶部 `pt(28px)` 与 `with_dark` 保持不变。
- **边界**：侧栏宽度与正文留白只在同一段有限 `PresenceTransition` 进度内变化，`reduce_motion` 直接落位；模式中文名只是展示层映射（原始 id 仍是唯一真源）；Agent 下拉只列本机已安装 Agent，过滤按名称 / id 子串，不提供拼音 / 分组 / 多选；顶栏菜单只收拢次要动作，7 个可见按钮始终保留；行内代码样式只作用于助手 Markdown `TextView`。

### 总览卡片名称解析（M74）

- **展示模型**：`shell/pages.rs` 新增 `OverviewWorkspace { name, path: Option<String> }` 与 `OverviewSession { title, workspace_name, agent: Option<String> }`，`OverviewData` 的 `workspace` / `session` 替代原裸 id 展示。`resolve_overview_workspace` 在没有 id 时返回 `None`（页面显示「未选择」/「当前上下文目录」），记录缺失或名称为空时返回「未知工作区」+ `path = None`（页面回退「路径未知」）；`resolve_overview_session` 在没有 id 时返回 `None`（页面显示「无」/「工作台 SQLite 中记录的会话」），记录缺失返回「未命名会话」+「未知工作区」+ `agent = None`，空标题回退「未命名会话」、空 Agent 回退 `None`，工作区名缺失 / 空名回退「未知工作区」；`overview_session_meta` 生成「工作区 <名称> · Agent <agent>」或「工作区 <名称>」。
- **只读解析与刷新**：`shell/mod.rs` 的 `read_overview_card_data(config_root, active_workspace_id, active_session_id)` 在两个 id 都为 `None` 时直接返回 `(None, None)`；`workbench.db` 不存在时用空数组走回退；存在时只读 `Db::open`（**不调用 `migrate()`**），按活动 id 用 `WorkspaceRepo::get` / `SessionRepo::get` 取真实记录（会话所属工作区不同时补读该工作区）；读取失败只记 `warn` 日志并回退，不伪造名称 / 路径 / Agent。`refresh_session_board` 写入 `ShellView.overview_workspace` / `overview_session`，随总览页进入、点「刷新」与停留总览页的 30 秒 tick 一并刷新。
- **页面**：总览「工作区」卡显示解析后的名称与真实路径（或「路径未知」/「当前上下文目录」），「活跃会话」卡显示标题与 `overview_session_meta`（缺省「工作台 SQLite 中记录的会话」）；「已启用插件」与「可用 Agent」卡保持不变。
- **边界**：只读展示层，不迁移数据库、不推送；数据库未创建 / 读取失败沿用「未知工作区」「未命名会话」等诚实回退，缺失记录不回退到 id 或伪造路径。

### 上下文面板文件类型图标与缺失工作区（M75）

- **文件类型徽标**：`workbench/context_panel.rs` 新增 `FileKind::{Code, Config, Doc, Image, Shell, Other}` 与按文件名 / 扩展名大小写不敏感确定性分类的 `file_kind`（`.env` / `.env.*`、Dockerfile / Makefile / `.gitignore` 等与 json / yaml / toml 等为 Config；`.zshrc` 等与 sh / ps1 / bat 等为 Shell；readme / license 等与 md / txt 等为 Doc；图片扩展为 Image；常见源码扩展为 Code；其余 Other）。`file_kind_style` 映射 `FileCode` / `accent`、`Braces` / `warning`、`FileText` / `success`、`Image` / `accent.mix(danger, 0.5)`、`Terminal` / `danger.mix(warning, 0.5)`、`File` / `muted`；`file_type_badge` 为 16px 占位 + 12px 图标 + `color.alpha(0.12)` 圆角 4 底，`folder_icon` 为同尺寸 `Folder` / `FolderOpen` 弱化色图标。文件树行、搜索结果行与产物分页行统一使用该徽标。
- **缺失工作区友好空态**：`PanelError::{Other(String), WorkspaceMissing { path }}` 区分普通失败与缺失根目录；`is_not_found_error` 识别 `no such file or directory`、`cannot find the path specified`、`cannot find the file specified`、`(os error 2)`、`(os error 3)`、`系统找不到指定的路径`、`系统找不到指定的文件`，`workspace_root_missing` 用 `fs::metadata` 的 `ErrorKind::NotFound` 确认根目录确实不存在。`classify_workspace_error` 只在 `action == "列出目录"` 且 not-found 且根目录确实缺失时降级为 `WorkspaceMissing`，其它动作 / 权限 / 非目录等错误保留「{action}：{message}」；`classify_artifacts_error` 同理只在根目录缺失时降级。`missing_workspace_state` 渲染 `FolderX`（22px 警示色）+「工作区路径不存在或无法访问：{path}」+「请确认项目仍在原位置，或在左侧重新选择工作区」；文件分页在 `wb-context-files-tree` 内、产物分页在空态位置显示该友好状态，Git 页用 `error.message()` 单行警示，页头刷新保留，`DirListed` 成功后清掉 `WorkspaceMissing` 错误。
- **边界**：文件类型只按文件名 / 扩展名确定性归类，纯展示不改变预览类型或可编辑性；只有「列出目录」/ 产物扫描遇到真实 `NotFound` 根目录才降级为友好缺失空态，权限、非目录等其他错误保留原始原因；不自动重建 / 重定位缺失目录。

### 侧栏 Bot 空态（M76）

- **空态单行**：`shell/sidebar.rs` 的 `BOT_ROW_HEIGHT = 22.0`；没有 Bot 时 `Bot` 分组只渲染一行 `kettu-bot-empty`（高 22px、`px(8px)`、`gap(4px)`）：左侧截断文案「还没有 Bot」，右侧行内 ghost / xsmall「新增 Bot」`kettu-bot-add`（派发 `SidebarAction::AddBot`）与 `FolderPlus` 图标「新建分组」`kettu-bot-group-add`（Tooltip「新建分组」，派发 `SidebarAction::OpenCreateBotGroup { assign_bot: None }`）；两个按钮在分组收起（`!bots_expanded`）时禁用，空态不渲染底部 `kettu-bot-actions` 行与任何 Bot 行。
- **非空与边界**：有 Bot 时保持底部 `kettu-bot-actions`（带 `Plus` 图标的「新增 Bot」与带 `FolderPlus` 图标的「新建分组」）与分组 / Bot 行；沿用 Bot 分组滑行填充与折叠逻辑，不改变 Bot 数据、分组归属或弹层语义；空态只占一个子行高度（22px）。

### 全局排版设置与主题字体 Token（M78）

- **配置模型**：`AppearanceSettings.typography: TypographySettings`（`#[serde(default)]`，旧配置缺字段补默认值且保留旧 `font_family`），字段 `ui_font_family` / `prose_font_family` / `code_font_family` / `terminal_font_family`（空串表示继承）与 `ui_size` / `prose_size` / `code_size` / `terminal_size`；默认字号 `13 / 15 / 12 / 12`（`UI_SIZE_DEFAULT = 13`、`PROSE_SIZE_DEFAULT = 15`、`CODE_SIZE_DEFAULT = 12`、`TERMINAL_SIZE_DEFAULT = 12`），范围 `UI 11–18`、`PROSE 12–22`、`CODE 10–18`、`TERMINAL 10–20`。`TypographySettings::sanitize` / `sanitize_font_family` 去首尾空白、含控制字符或 `"` / `'` / `` ` `` / `\` / `;` / `,` / `{` / `}` / `(` / `)` / `<` / `>` 任一字符的字体名回退为空串（继承）、按 `FONT_FAMILY_MAX_CHARS = 100` 截断；`clamp_font_size` 钳制越界字号、非有限值（`NaN` / `∞`）回退默认值；`AppearanceSettings::sanitize` 同时清理 `font_family`（空白回退 `system`）与嵌套 `typography`。`FONT_CHOICES` 从 7 项扩到 9 项（新增 `Inter` 与 `Consolas`，保留 `系统默认 / PingFang SC / SF Pro / JetBrains Mono / Menlo / Microsoft YaHei UI / Segoe UI`）。
- **主题排版快照（`theme_bridge.rs`）**：`Typography` 由 `typography(appearance)` 解析——界面字体为空回退旧 `font_family`，回复为空继承界面，代码为空回退系统等宽字体（`resolve_mono_font_family`：macOS `Menlo` / Windows `Consolas` / 其他 `DejaVu Sans Mono`），终端为空继承代码；`thread_prose_size = (prose_size - 1).max(1)`（默认 14）。Kettu token 常量：`UI_LINE_HEIGHT = 1.4`、`PROSE_LINE_HEIGHT = 1.65`、`PROSE_USER_LINE_HEIGHT = 1.55`、`CODE_LINE_HEIGHT = 1.7`、`SMALL_FONT_SIZE = 12`、`CAPTION_FONT_SIZE = 11`、`HEADING_FONT_SIZE = 16.5`、`SUBHEADING_FONT_SIZE = 15`、`TITLE_FONT_SIZE = 22`、`GREETING_FONT_SIZE_MIN = 28` / `MAX = 36`、`WEIGHT_NORMAL = 400` / `MEDIUM = 500` / `SEMIBOLD = 600` / `BOLD = 700`。`apply_component_theme` 把 `ComponentTheme` 的 `font_family` / `font_size`（界面 13）与 `mono_font_family` / `mono_font_size`（代码 12）写成快照值，并把 `TerminalTypography { font_family, font_size }` 写入 GPUI 全局态（`apply_theme` 启动阶段也写入）；终端表面 `TerminalSurface` 读取该全局态（未应用外观时回退主题等宽字体 / 字号），按 `terminal_metrics(font_size)`（字符宽 `0.6 × 字号`、行高 `1.7 × 字号`，非法字号回退 12）计算网格 `terminal_grid_for`、命中测试 `hit_test_with_metrics` 与滚轮行数。
- **外观页「文字」分组**：`settings/appearance_page.rs` 的 `TypographyRole::{Ui, Prose, Code, Terminal}` 固定四行「界面 / 回复 / 代码 / 终端」（说明依次为「侧栏、菜单、设置与按钮等界面文字」「对话回复正文与输入框文字」「代码块、差异与工具输出」「工作台与插件终端」），每行一个字体下拉（`appearance-typography-font-{ui|prose|code|terminal}`，Tooltip「界面字体 / 回复字体 / 代码字体 / 终端字体」，列出 `FONT_CHOICES` 并勾选当前生效字体）与字号步进器（`appearance-typography-{key}-dec` / `-inc`，每次 ±1px 并钳制到该角色区间，Tooltip「减小字号 / 增大字号」，两端禁用，中间显示整数或一位小数）；下方实时预览卡按当前解析出的字体 / 字号渲染四行示例（「界面文字 · 设置与侧栏」「回复正文 · 这是一段示例文本」`fn main() { println!("hello"); }`「~/code/melody main $ cargo test」）。原「视觉风格」里的单字体行移入「文字」分组，重置确认文案改为「…字体与字号、侧栏透明度都会恢复为默认值。」。
- **边界**：字体族留空表示继承（界面继承旧 `font_family`、回复继承界面、代码回退系统等宽、终端继承代码）；字体名只做空白 / 非法字符清理与 100 字符截断，不校验本机是否安装；字号步进固定 ±1px 并钳制在各自区间，非有限值回退默认；终端字号 / 字体只影响终端表面网格与渲染，不改 PTY 行为。

### 界面排版对齐（M79）

- **侧栏（`shell/sidebar.rs`）**：导航行 / Bot 行 / 账户行 13px / 20px（`SIDEBAR_ROW_FONT_SIZE = 13`、`SIDEBAR_ROW_LINE_HEIGHT = 20`），普通行字重 400、当前激活导航行 500（会话行在 M79 时仍由 `workbench/view.rs` 的 `render_session_row` 渲染为 12px，M84 起改为 13px / 20px，普通 400、激活 500，见下文「面板与插件排版对齐（M84）」）；分组标签 12px / 18px 字重 500 弱化色（`SIDEBAR_GROUP_FONT_SIZE = SMALL_FONT_SIZE`、`SIDEBAR_GROUP_LINE_HEIGHT = 18`）；提示 / 计数 / 快捷键 11px / 16px（`SIDEBAR_HINT_FONT_SIZE = CAPTION_FONT_SIZE`、`SIDEBAR_HINT_LINE_HEIGHT = 16`）；底部账户行展示名 13px / 20px 字重 500；更新卡标题 13px / 20px 字重 600、副标题 12px / 18px；设置侧栏标题「设置」14px / 20px 字重 600（`SETTINGS_NAV_TITLE_FONT_SIZE = 14`），设置导航行 13px / 20px，设置分组标题改为自定义 `SettingsSidebarGroup`（12px / 18px 字重 500、`sidebar_foreground.opacity(0.7)`、行高 32px）；插件侧栏标题 16.5px / 1.4 字重 600；导航自定义菜单行 13px / 20px、标题 13px / 20px 字重 600、计数 11px / 16px。
- **首页（`workbench/home_composer.rs`）**：问候语按 `clamp(viewport_width × 0.05, 28, 36)` 在 28–36px 间缩放、行高 1.2 倍、字重 600；输入框 14px（`thread_prose_size`）/ 1.65 行高；Agent 下拉触发按钮 / 行 / 搜索框 13px / 1.4 行高，空过滤提示 12px / 18px；底栏工作区 / 分支 /「本机」13px / 1.4 行高，工作区与分支按钮保留 `accessibility_label`（`f411b05`）；「对话 / 工作流」段控 12px / 18px 字重 500。
- **原生页面与设置页（`shell/pages.rs`、`settings/settings_view.rs`）**：页面标题 22px / 1.2 倍字重 600（`TITLE_FONT_SIZE = 22`、`PAGE_TITLE_LINE_HEIGHT = 1.2`），设置页标题同样 22px / 1.2 倍 600、副标题 12px / 18px；区块标题（空态标题、会话看板、用量图表 / 预算 / 榜单）16.5px / 1.4 倍字重 600；卡片数值（统计卡、预算环百分比与金额）24px / 30px 字重 500（`PAGE_CARD_VALUE_FONT_SIZE = 24`、`PAGE_CARD_VALUE_LINE_HEIGHT = 30`）；行标签 13px / 20px（`PAGE_ROW_FONT_SIZE = 13`、`PAGE_ROW_LINE_HEIGHT = 20`）；提示 12px / 18px（`PAGE_HINT_FONT_SIZE = SMALL_FONT_SIZE`、`PAGE_HINT_LINE_HEIGHT = 18`）；说明 / 徽标 11px / 16px（`PAGE_CAPTION_FONT_SIZE = CAPTION_FONT_SIZE`、`PAGE_CAPTION_LINE_HEIGHT = 16`）；用量明细表表头 12px / 18px 字重 500、数据行 13px / 20px 字重 400。
- **边界**：侧栏与原生页面 / 设置页使用固定 Kettu token 常量（不随外观页界面字号缩放）；首页 Agent 下拉与底栏控件读取 `typography.ui_size`，对话与终端读取全局排版设置；只改字号 / 行高 / 字重，不改布局尺寸与交互。

### 对话排版对齐（M80）

- **对话流（`workbench/view.rs`）**：会话顶栏标题 15px / 20px 字重 600（`subheading_size`）；用户气泡 14px / 1.55 行高（`thread_prose_size`、`prose_user_line_height`）并使用回复字体；助手 Markdown 正文 14px / 1.65 行高（`prose_line_height`）并使用回复字体；思考块 12px / 1.65 行高；Composer 输入框 14px / 1.65 行高（界面字体），发送 / 停止按钮 13px 并保留 `accessibility_label`；工具卡标题 13px 字重 500、元信息 11px、位置 12px、入参 / 输出 / 内容与 diff 代码 12px / 1.7 行高（`code_size`、`code_line_height`）、diff 文件头与增删计数 11px；审批卡与提问卡标题 15px / 20px 字重 600，正文 / 选项 13px，提示 12px，审批命令 12px 等宽 / 1.7 行高、路径标签 12px / 目录 11px，选项按钮 13px 并保留 `accessibility_label`；大纲按钮 / 条目 12px、截断脚注 11px；任务计划标题 12px 字重 500、条目 12px；排队卡片标题 / 提示 / 继续发送 12px、条目正文 13px、附件计数 11px；子智能体栏标题 12px 字重 600、提示 / 行标题 12px、计数 / 提示词预览 / 状态徽标 11px；委派卡标题 12px 字重 600、状态 11px、正文 12px / 1.4 行高；通知 12px；模型 / 模式 / 思考强度触发按钮 13px 并保留 `accessibility_label`；模型行 13px / 元信息 11px、菜单说明 12px、提及行 13px / 11px、斜杠命令 13px / 提示与说明 12px；终端抽屉标题 13px、终端行 12px、空态 13px；移除 9 / 10 / 10.5 / 11.5px 字号。
- **助手 Markdown 样式（`assistant_markdown_style(palette, is_dark, typography)`）**：标题 H1 `1.3333em` 粗体（行高 1.35）、H2 `1.1em` 半粗（行高 1.4）、H3 `1em` 半粗（行高 1.5）；行内代码 `0.8667em` 并使用代码字体（保留 M73 的 `surface.alpha(0.75)` 底 + 正文色）；代码块 12px / 1.7 行高（保留 `pt(28px)` 顶部空间）；表格单元格 13px、表头 13px 字重 500 弱化色；引用块 13px。
- **Markdown 渲染器（`plugins/renderer.rs`）**：正文 14px / 1.65 行高；标题比例 `MARKDOWN_H1_SCALE = 1.3333` / `H2 = 1.1` / `H3 = 1.0`（H1 粗体、H2 / H3 半粗，H4+ 正文大小半粗弱化色，行高 1.35 / 1.4 / 1.5）；行内代码 `MARKDOWN_INLINE_CODE_SCALE = 0.8667` 等宽；代码块 `MARKDOWN_CODE_SIZE = 12` / `MARKDOWN_CODE_LINE_HEIGHT = 1.7`，语言标签与说明 11px；表格与引用块 13px（表头字重 500 弱化色）；运行时分级徽标与提示 11px（原 10 / 10.5px）。
- **边界**：对话字号 / 行高 / 字重取自 `theme_bridge::Typography`（用户 / 助手正文跟随回复字号与回复字体，代码块 / 工具输出 / diff 跟随代码字号与代码字体，标题比例固定）；Markdown 渲染器（插件预览等）使用固定 14px 正文基准与固定比例，不读取外观页排版设置；按钮改用自定义子元素后仍保留 `accessibility_label`；只改字号 / 行高 / 字重与字体族，不改布局与交互。

### 设置子页与弹层排版对齐（M83）

- **共享设置 Token（`settings/mod.rs`）**：`SETTINGS_TITLE_FONT_SIZE = TITLE_FONT_SIZE`（22）、`SETTINGS_TITLE_LINE_HEIGHT = TITLE_FONT_SIZE * 1.2`（26.4）、`SETTINGS_HEADING_FONT_SIZE = HEADING_FONT_SIZE`（16.5）、`SETTINGS_HEADING_LINE_HEIGHT = HEADING_FONT_SIZE * UI_LINE_HEIGHT`（23.1）、`SETTINGS_ROW_FONT_SIZE = 13`、`SETTINGS_ROW_LINE_HEIGHT = 20`、`SETTINGS_HINT_FONT_SIZE = SMALL_FONT_SIZE`（12）、`SETTINGS_HINT_LINE_HEIGHT = 18`、`SETTINGS_CAPTION_FONT_SIZE = CAPTION_FONT_SIZE`（11）、`SETTINGS_CAPTION_LINE_HEIGHT = 16`、`SETTINGS_CODE_FONT_SIZE = 12`、`SETTINGS_CODE_LINE_HEIGHT = 12 × CODE_LINE_HEIGHT`（20.4）。`settings_group` 标题 16.5px / 23.1px 字重 600、说明 12px / 18px；`setting_row` / `setting_row_stacked` 标题 13px / 20px 字重 400、说明 12px / 18px；`hint_line` 12px / 18px。
- **设置子页**：常规 / 对话 / 布局与标签页 / 通知 / 快捷键 / 重置与清理 / 关于 / 配置导入导出 / 外观 / MCP 服务器 / 工作流 / Agents 页统一改用上述共享 token（对话页复用 `setting_row` / `settings_group`，随共享 token 生效）：行标签 13px / 20px、提示与说明 12px / 18px、说明 / 徽标 11px / 16px、代码 / 命令 12px / 20.4px（等宽）、页面标题 22px / 26.4px 字重 600；Agents 页预设名 13px / 20px 字重 500、详情命令 12px / 20.4px 等宽、徽标 11px / 16px 字重 500；MCP 页服务器名 13px / 20px 字重 500、命令 / 参数 / 地址 12px / 20.4px 等宽、徽标 11px / 16px 字重 500；工作流页步骤标题 13px / 20px 字重 500、徽标 11px / 16px 字重 500；外观页模式卡标签 / 预览标题 11px / 16px 字重 500、字号数值 13px / 20px 字重 500；快捷键页键帽 12px / 16px 等宽、行标题 13px / 20px、说明 12px / 18px；关于页应用名 22px / 26.4px 字重 600；通知 / 重置 / 配置导入导出页行值 13px / 20px、提示 12px / 18px。
- **命令面板（`command_palette.rs`）**：`PALETTE_INPUT_FONT_SIZE = 14` / 行高 14 × 1.4（19.6）；`PALETTE_ROW_FONT_SIZE = 13` / 18 字重 500；副标题 12px / 18px 字重 400；分组标题 / 页脚 11px / 16px 字重 500；快捷键提示 12px / 16px（原 11px）。
- **全局消息搜索（`search_dialog.rs`）**：输入框 14px / 19.6px；命中标题 13px / 18px 字重 500；摘要 12px / 18px 字重 400；角色徽标 / 分组计数 / 页脚 11px / 16px 字重 500；错误标题 13px / 18px 字重 500、错误说明 12px / 18px。
- **首次运行引导（`onboarding.rs`）**：`ONBOARDING_TITLE_FONT_SIZE = TITLE_FONT_SIZE`（22）/ 26.4 字重 600（原 28–30px）；区块标题 16.5px / 23.1px 字重 600；正文 13px / 20px；提示 12px / 18px；说明 / 徽标 11px / 16px（状态徽标「可用 / 未找到」字重 500，步骤标签字重 600）；Agent 名称 13px / 20px 字重 500、id 11px / 16px、检测详情 12px / 18px；进度「第 N 步，共 M 步」与页脚提示 12px / 18px。
- **边界**：设置子页与弹层使用固定 Kettu token 常量（不随外观页界面字号缩放）；只改字号 / 行高 / 字重与等宽字体，不改布局尺寸与交互；M83 未新增单测，既有设置 / 命令面板 / 搜索 / 引导测试继续通过。

### 面板与插件排版对齐（M84）

- **右栏上下文面板（`workbench/context_panel.rs`）**：`PANEL_ROW_FONT_SIZE = 13`、`PANEL_ROW_LINE_HEIGHT = 20`、`CONTROL_LINE_HEIGHT = 18`、`CAPTION_LINE_HEIGHT = 16`、`CODE_ROW_HEIGHT = SMALL_FONT_SIZE × CODE_LINE_HEIGHT`（20.4）。分页标签 13px / 20px 字重 500；文件树 / 搜索结果 / 产物 / 看板 / 终端 / Git / Worktree 行 13px / 20px；搜索 / 排序 / 提示 / 空态 / 确认条 / 只读提示 12px / 18px；计数 / 状态 / 目录 / 大小 / 徽标 11px / 16px；代码与 diff 行 12px / 1.7 行高（等宽），行号 11px / 20.4px。
- **产物预览（`shell/artifacts_preview.rs`）**：`PREVIEW_TOOLBAR_FONT_SIZE = SMALL_FONT_SIZE`（12）、`PREVIEW_TOOLBAR_LINE_HEIGHT = 18`、`PREVIEW_ROW_LINE_HEIGHT = 20`、`CAPTION_LINE_HEIGHT = 16`、`CODE_ROW_HEIGHT = 12 × 1.7`（20.4）。工具栏 / 元信息 / 说明 / 查找条提示 12px / 18px；空文件 / 空表格 / 预览提示标题与正文 13px / 20px（标题字重 600）；查找条计数 12px / 16px；代码 / 文本行 12px / 20.4px（行高 20.4px）、行号 11px / 20.4px；Markdown 大纲标题 12px / 18px 字重 600、标题计数 / H 级别 11px / 16px、条目 12px / 18px；CSV 表头 12px / 18px 字重 600、单元格与行号 12px / 18px；HTML 源码 12px / 20.4px；图片缩放 / 尺寸 / 页脚 12px / 18px。
- **工作流蓝图（`workbench/workflow.rs`）**：`BLUEPRINT_TITLE_FONT_SIZE = 13`、`BLUEPRINT_TITLE_LINE_HEIGHT = 18`、`STEP_META_LINE_HEIGHT = 16`、`CAPTION_LINE_HEIGHT = 16`。蓝图标题 / 步骤名 / 闸门标题 / 并行组标题 / 进度条工作流名 13px / 18px 字重 500；步骤描述 / 提示词摘要 / 元信息 / 统计 / 空蓝图说明 12px / 16px；状态徽标 / 并行组胶囊 / 人工确认计数 / 终点行 11px / 16px（徽标与胶囊字重 500）；进度摘要 12px / 16px、预设 11px / 16px。
- **外部会话导入（`workbench/import.rs`）**：`IMPORT_ROW_FONT_SIZE = 13`、`IMPORT_ROW_LINE_HEIGHT = 20`、`HINT_LINE_HEIGHT = 18`、`SMALL_LINE_HEIGHT = 16`、`CAPTION_LINE_HEIGHT = 16`。面板标题 / 空态标题 / 会话标题 13px / 20px 字重 600；说明 / 提示 / 预览正文 / 结果摘要 12px / 18px；预览标题 12px / 18px 字重 600；计数 / 徽标（「已导入」/ Agent 胶囊）/ 源路径 / 脚注 11px / 16px（徽标字重 500）；会话元信息 12px / 16px。
- **插件界面**：市场详情（`plugins/market_detail.rs`）详情标题 22px / 26.4px 字重 600、面包屑 / 插件名 / 区块标题 13px / 18px（区块标题字重 600）、描述 13px / 1.4 行高、分页 / 版本 / 元信息 / 提示 12px / 16–18px、状态徽标 11px / 16px 字重 500、标签 / README 截断说明 11px / 16px；提及输入（`plugins/mention_input.rs`）附件芯片 12px / 16px、候选项 13px / 18px、值 11px / 16px；标签条（`plugins/tabs_bar.rs`）标签 13px / 18px（激活 500、普通 400）、徽标 11px / 16px 字重 500；终端组件（`plugins/widgets/terminal.rs`）标题 12px / 18px、状态 11px / 16px。
- **壳层浮层与侧栏（`shell/mod.rs`、`shell/rail_menu.rs`、`workbench/view.rs`）**：`shell/mod.rs` 的 `OVERLAY_ROW_FONT_SIZE = 13` / `OVERLAY_ROW_LINE_HEIGHT = 20` / `HINT_LINE_HEIGHT = 18`（Bot 分组弹层标题与行 13px / 20px 字重 600、提示 / 计数 / 错误 12px / 18px；插件不可用浮层标题 16.5px / 1.4 字重 600、正文 13px / 1.4 行高）；`shell/rail_menu.rs` 的 `MENU_ROW_FONT_SIZE = 13` / `MENU_ROW_LINE_HEIGHT = 20` / `HINT_LINE_HEIGHT = 18`（菜单标题与行 13px / 20px，标题字重 500；计数与页脚 12px / 18px）；`workbench/view.rs` 的 `UI_FONT_SIZE = 13` / `UI_ROW_LINE_HEIGHT = 20` / `HINT_LINE_HEIGHT = 18` / `SMALL_LINE_HEIGHT = 16` / `CAPTION_LINE_HEIGHT = 16`（会话行标题改为 13px / 20px，激活字重 500、普通 400，补齐 M79 遗留的 12px；工作区名 13px / 20px 字重 500；空工作区标题 13px / 20px 字重 600、提示 12px / 18px；「会话」分组头 12px / 18px 字重 500；已归档区标题 13px / 20px、计数 11px / 16px、空态 12px / 18px、归档行标题 13px / 20px、工作区 12px / 16px；Harness「当前 Harness」12px / 18px；附件芯片 12px / 16px；居中空态标题 15px / 20px 字重 600、说明 12px / 18px）。
- **边界**：面板与插件使用固定 Kettu token 常量（不随外观页界面字号缩放）；只改字号 / 行高 / 字重与等宽字体，不改布局尺寸与交互；M84 未新增单测，既有面板 / 预览 / 工作流 / 导入 / 插件测试继续通过。

### Icon Rail 拖拽预览排版对齐（M85）

- **拖拽预览标签（`shell/icon_rail.rs`）**：新增 `CAPTION_LINE_HEIGHT = 16`，`RailDragPreview` 的标签由 `text_xs()` 改为 `CAPTION_FONT_SIZE`（11px）/ 16px 行高 / 字重 500，替换 `crates/melody-app/src` 中最后一处 `text_xs()`。
- **最终审计**：`crates/melody-app/src` 中 `text_xs` / `text_sm` / `text_base` / `text_lg` 调用为 0，字号 `px(9 / 10 / 10.5 / 11.5)` 为 0（`px(9.)` / `px(10.)` 仍用于图标尺寸、间距与圆角）；M85 未新增单测。

### 设置中心：Agents 页

- **入口与路由**：`SettingsEntry::Agents` 标题改为「Agents」（key `agents`，位于应用分组，说明「浏览内置 Agent 预设、检测本机安装、默认选择与自定义 Agent」）；进入该页（侧栏、命令面板「设置：Agents」`OpenSettingsAgents` 或 `open_agents_settings`）时主动做一次真实 PATH 检测。
- **内置预设目录**：读取 `agents-acp` 内置注册表的全部 55 个预设，经 `evaluate_preset_catalog` + `resolve_program` 逐条真实解析（无显式命令的 `npx` / `uvx` 只检查启动器并注明「首次运行会下载包」，`binary` 检查程序，缺失写明原因）；每行显示名称、id、状态徽标「已就绪」/「未找到」、描述、分发摘要（`npx · 包@版本` / `uvx · 包` / `binary · 程序`）、真实路径或缺失原因，以及官网 / 文档复制行；配有探测结果与启停开关时还显示安装按钮、ACP 状态与版本来源、安装失败 / 提示文案。
- **搜索、筛选与重检**：搜索框按空白分词、大小写不敏感地匹配名称 / id / 描述（每个词都要命中）；筛选胶囊「全部 N / 已就绪 N / 未找到 N」显示基于完整目录的真实计数，`CatalogFilter::{All, Ready, Missing}` 只按就绪状态过滤；工具条下方显示「共 55 个内置预设 · 已就绪 X · 未找到 Y；当前显示 Z 个」；「重新检测」按钮（`agents-refresh-detection`）重新跑整套 PATH 解析并让列表重播一次有限入场；筛选无结果时给出中文空态。
- **详情展开**：每行「详情 / 收起」按钮（`agents-detail-<id>`）展开面板，显示启动命令、启动参数（无则「无额外参数」）、环境变量（`KEY=VALUE` 摘要，无则「无额外环境变量」）与检测说明，带有限淡入受 `reduce_motion` 控制。不在内置预设里的探测结果单独归入「其他 Agent」，不与 55 条目录重复。
- **边界**：目录是内置 55 个预设的真实检测结果，只检查 PATH 上的程序 / 启动器，不启动 Agent、不保证包已下载或能握手；不列出来自外部的自定义预设目录（自定义 Agent 仍走下方 `id | 显示名 | 命令 参数…` 表单）；「已就绪」仅表示启动程序 / 启动器可解析。

### MCP 服务器

- **设置页**：「设置 → MCP 服务器」（`settings/mcp_page.rs`，侧栏「应用」分组，位于 Agents 与工作流之间）列出已配置的服务器，每行显示名称、传输方式（`stdio` / `http` / `sse`）与启用状态徽标、命令 + 参数或远程地址、稳定 id，以及启用开关、编辑、删除；「添加服务器」打开编辑器，支持名称、传输方式切换（stdio 填启动命令 / 参数 / 环境变量，http 与 sse 填远程地址）与启用开关。参数按 shell 规则分词（支持引号与反斜杠转义，未闭合给出中文错误），环境变量每行 `KEY=VALUE`（`#` 注释与空行忽略）。
- **校验与上限**：名称必填且 ≤ 80 字符，`melody` 保留给插件桥；id 与名称在列表内唯一；stdio 必须有启动命令，http / sse 的 url 必须以 `http://` 或 `https://` 开头；最多 64 个服务器；保存时清理与当前传输方式无关的字段（stdio 清 url，远程清 command / args / env）。配置保存在 `config.json` 的 `mcp_servers`，`AppConfig::normalize` 会丢弃无效条目、按 id 去重并截断到上限。
- **引擎注入**：工作台观察配置变化后经 `EngineCmd::SetMcpServers` 推给引擎；新建 ACP 会话时把启用的服务器转换成 `mcpServers` 条目（stdio 带 command / args / env，http / sse 带 url），与插件桥 `melody` 一起注入 `session/new`。引擎侧跳过保留名 `melody`、校验失败与重名条目（保留第一条）；改动保存后对新会话生效，已打开的会话不受影响。
- **连接测试与工具探测**：列表行（`mcp-test-<id>`）与编辑器（`mcp-editor-test`，先按当前草稿校验、无需先保存，键 `editor:<id>` 与已保存行隔离）都提供「测试连接」按钮，运行中显示「测试中…」并禁用；探测状态由壳层共享的 `McpProbeHub` 持有（`shell/mod.rs`，切换设置子页后结果保留，同一键重试时旧代次结果被丢弃），默认超时 10 秒。stdio 启动子进程（独立进程组，超时 / 结束整组回收），按 NDJSON 行依次发送 `initialize` → `notifications/initialized` → `tools/list`（协议版本 `2024-11-05`）；`http://` 走内置 HTTP/1.1 客户端、`https://` 走系统 `curl`，以 JSON-RPC POST 请求并带上 `Mcp-Session-Id` / `MCP-Protocol-Version` 头，支持 JSON 与 SSE 响应、分块传输与 trailer、代理 CONNECT 块（`curl` 使用 `--suppress-connect-headers`）；`sse` 传输走旧版 HTTP+SSE：先用 GET 打开常驻事件流（要求 2xx；若响应带 `Content-Type` 则须包含 `text/event-stream`，缺该头时接受），等待 `event: endpoint` 解析 POST 地址（只接受同源地址，拒绝跨源 / 控制字符 / 空白），再通过 POST 发送 `initialize` → `notifications/initialized` → `tools/list`，在 `event: message` 里按 JSON-RPC id 匹配响应；`http://` 同样走内置客户端、`https://` 走 `curl`，读取线程使用有界 8 分块通道，单行 1 MiB、单事件 data 2 MiB、单次探测流 4 MiB、握手响应头 64 KiB，超时 / 结束关闭事件流。成功时显示服务器自报名称 / 版本、协议版本、耗时与工具列表（`tools/list` 最多跟随 5 页、最多展示 100 个工具；名称 ≤ 128 字符、描述 ≤ 240 字符，超出如实注明被截断 / 还有更多分页）；失败给出中文原因。
- **边界**：没有 OAuth 一键授权、JSON 批量导入或从其他客户端配置导入；远程服务器只支持 http / sse 地址，不管理凭据；连接测试是一次性只读探测，不把探测到的工具注入会话，也不保存探测结果；`sse` 探测只支持旧版 HTTP+SSE 常驻事件流（GET 事件流 + `endpoint` 事件 + POST），`endpoint` 必须与配置地址同源；`https://` 依赖系统自带 `curl`；`melody` 名称保留给插件桥。

### 导入外部 Agent 会话

- **入口**：工作台侧栏「会话」标题行与对话页主顶栏「会话操作」菜单（「导入」项）各有一个入口，打开右侧 420px 导入面板（`workbench/import.rs`）；打开时在后台扫描本机外部 Agent 的历史记录（只读，不写源文件），已有扫描在跑时不重复启动。
- **扫描范围**：复用 `agents-acp` 的 26 个本地历史解析器（Claude Code、Codex、Gemini、Qwen、Antigravity、Cline、Roo、Cursor、OpenCode、Aider、Goose、Copilot、Droid、Trae、Zcode、Minimax、Hermes、Pi、Kimi、OpenClaw、Command Code、Kiro、Qoder、Grok、Crush、Amp），单次最多处理 200 个候选文件、每条会话最多保留最近 2,000 条消息；解析失败、空会话与超限文件计入「已跳过」并给出说明，不静默丢数据。
- **面板**：顶部说明「点击会话查看预览并勾选，可多选后批量导入到当前工作区。」与「刷新」；Agent 筛选芯片（「全部 N」+ 每个 Agent 的会话数与展示名，再次点击同一 Agent 回到全部）；多选操作栏显示已选数量（不计已导入 / 失效路径）、「隐藏已导入 / 显示已导入」、「全选可见」与「清除」；会话列表按最近活动倒序，每行显示勾选框 / 已导入标记、标题、Agent 胶囊、「已导入」徽标、相对更新时间 / 日期、消息数与源文件路径；点击未导入行会同时聚焦预览并切换勾选，已导入行只预览不可勾选；底部显示目标工作区（当前活动工作区）、「导入 N 个」按钮（无勾选时为「导入会话」）、批量结果摘要与提示。扫描中 / 扫描失败 / 没有可导入会话各有居中状态与「重新扫描」。
- **消息预览**：聚焦会话在列表下方显示只读预览区（最高 220px，可滚动，160ms 淡入受 `reduce_motion` 控制）：最多展示前 20 条真实消息，每条显示角色（用户 / 助手 / 系统 / 工具）与压缩成单行的正文片段（超过 240 字符截断并加 `…`；正文为空时如实回退到「（思考）…」/「（工具调用）…」/「（空消息）」）；超出 20 条时注明「仅预览前 20 条消息，共 N 条（其余 M 条未展示）」，可关闭预览而不影响已勾选批次。
- **导入行为**：多选勾选后批量导入到当前活动工作区，按扫描结果顺序最多一次处理 20 个会话（已导入 / 失效路径跳过；超出 20 个的仍保持勾选，底部注明单次上限）；每个会话写入会话（`agent_id`、标题、`external_path`）与消息（正文、思考、工具调用卡片、时间；缺失时间回退会话更新时间），整批消息在一个事务里落库，消息写入失败会删掉刚建的会话。同一 `external_path` 只允许导入一次，已导入会话立即标记且不可再勾选；批量完成显示「批量导入结果：成功 X · 跳过（已导入）Y · 失败 Z」以及首个失败原因与被上限推迟的说明。仅有 1 个干净导入时会重载并打开该会话；批量导入后重载列表并保留结果摘要；没有活动工作区、工作台存储不可用或勾选均已导入了给出中文错误。
- **边界**：预览只展示前 20 条消息且每条截断到 240 字符，无全文预览 / 编辑；单次批量最多 20 个会话，只导入到当前活动工作区；按源文件路径去重，不能重复导入或增量同步；「隐藏已导入」只影响列表展示，不删除数据库记录；不写回源 Agent，也不继承源 Agent 的会话 id（导入后是本地数据库历史）。

### 运行中插话与原生分叉

- **引擎命令**：`EngineCmd::SteerPrompt { session_id, text }` 在回合运行中把一句话送进当前回合；`EngineCmd::ForkSession { session_id, external_path, seed, auto_seed }` 优先调用 ACP `session/fork`，不支持时降级为「复制外部 transcript + `session/load`」，再不行降级为「新会话 + 摘要种子」，并通过 `EngineEvent::SteerOutcome` / `ForkOutcome` 回传结果。
- **插话结果**：`SteerResult::Delivered`（Agent 支持并发 prompt，已作为并发 prompt 投递）、`Queued { position }`（Agent 不支持并发 prompt，已排队等当前回合结束后发送）、`NotRunning`（当前没有运行中的回合，调用方应改走普通发送）；空文本、分叉进行中会返回错误。
- **分叉结果**：`ForkResult { session_id, method, seed_prompt }`，`method` 为 `Native`（原生 Fork）/ `LoadedCopy`（复制历史后加载）/ `NewSessionWithSeed`（新会话 + 摘要种子）；分叉只在会话空闲且已连上 ACP 时允许（启动中、回合运行中、已有分叉进行中都会拒绝）；分叉进行中会暂缓新 prompt、拒绝并发分叉与选项修改，完成后源会话摘掉客户端并按原 `acp_session_id` 重新续接，积压的 prompt 再下发。
- **顶栏「会话操作」菜单的「原生分叉」项**：主顶栏「会话操作」溢出菜单 `wb-header-session-menu` 内的 `wb-header-native-fork`（Split 图标，Tooltip「原生分叉（Agent session/fork，不支持时由引擎降级并如实回报）」；M73 前为独立主顶栏按钮）；仅当活动会话已保存（非草稿）、引擎可用、当前没有运行中 / 等待审批的回合且没有在途分叉时可用，等待结果期间标签显示「分叉中…」并禁用。点击下发 `EngineCmd::ForkSession { external_path: None, seed: None, auto_seed: false }`；无活动会话、引擎不可用、草稿会话或回合运行中会给出中文提示且不下发命令。结果在当前对话流提示：「已分叉会话（<原生 Fork / 复制历史后加载 / 新会话 + 摘要种子>）· 新会话 <session_id>」（`seed_prompt` 非空时追加「；种子提示词未发送」）、「分叉失败：<原因>（可用消息上的「分叉」复制本地历史）」或「分叉未返回结果」；成功后只提示新会话 id，不自动切换到新会话。消息块悬停的「分叉」仍是本地数据库历史复制，保留为回退入口。
- **排队卡片「立即引导」**：当引擎可用、会话正在运行（`Running` / `WaitingApproval`）、队列未暂停、该会话没有在途插话且该条消息不带附件时，排队卡片行尾显示「立即引导」；点击把该条文本作为 `EngineCmd::SteerPrompt` 下发（同一会话一次只允许一条在途）。`SteerOutcome` 为 `Delivered` / `Queued` 时提示对应结果并从本地队列摘掉该条（避免回合结束被普通派发重复发送）；`NotRunning` 时提示「当前没有运行中的回合，未发送插话」并保留排队项（队列未暂停时立即按原排队行为派发队首）；失败时提示「插话失败：…」并保留排队项。不带附件的条件是因为 `SteerPrompt` 只携带文本，避免静默丢附件。
- **边界**：分叉只在会话空闲时允许（运行中 / 等待审批会拒绝），成功后不自动打开新分叉会话；运行中插话是否真正投递给模型取决于 Agent 是否支持并发 prompt（不支持时由引擎排队，提示「已排队（第 N 位）…」）；排队队列已持久化到 SQLite `queued_prompts`（迁移 V8，重启后懒恢复顺序、附件与暂停态：暂停队列不会自动发送，未暂停队列等历史加载完成且会话空闲 / 非出错 / 引擎可用才派发队首；删除会话经外键级联清掉排队行，清理空会话 `prune_empty_sessions` 会保留仍带排队消息的会话），但队列只在本机数据库保存、不跨设备同步；Composer 本身仍没有独立的运行中插话按钮，插话入口只在排队卡片与发送键长按菜单的「立即发送」上。

### 审批卡片（风险徽标 · 文件标签 · diff）

- **风险分级**：待审批命令交给 `workbench/approval.rs` 的 `classify_command` 分级——`Safe`（安全）/ `Risky`（需注意）/ `Destructive`（高风险）。命中规则时命令块上方出现一条徽标行：等级徽标（三角警告图标 + 中文等级）在前，随后是每条命中规则的中文标签（如「递归删除」「硬重置」「强制推送」「远程脚本执行」）。多条命中取最高等级，高风险排在前面、同等级按命中顺序、同名标签去重；高风险用危险色、需注意用警示色，卡片边框与底色也随等级切换（未命中时保持原来的警示色），未命中的命令不显示徽标行。
- **规则范围（18 条）**：`rm -r/-R/--recursive`（递归删除）、`rm -f`（强制删除）、`git reset --hard`（硬重置）、`git push --force/-f`（强制推送）、`git push --force-with-lease`（带租约）、`git clean -f/-d/-x/-X`（清理未跟踪文件；`-n` / `--dry-run` 与 `-e` / `--exclude` 的模式参数不算）、`git restore` 与路径式 `git checkout`（丢弃本地更改；`git checkout -b` / 切分支不算）、`sudo` / `doas` / `su`（超级用户）、`chmod -R`（递归改权限）、`chmod 777/0777/666`（放宽权限）、`chown -R` / `chgrp -R`（递归改所有者）、`curl | sh` 与 `sh -c "$(curl …)"` / `eval … curl`（远程脚本执行）、`dd of=/dev/…` 与 `>/dev/sd*`（磁盘写入）、`mkfs*`（磁盘格式化）、`shutdown` / `reboot` / `halt` / `poweroff` / `init 0|6`（电源操作）、fork 炸弹、`kill` / `pkill` / `killall`（终止进程）、`git branch -d/-D/--delete` 与 `git push --delete`（删除分支）。
- **命令解析**：按 `&&`、`||`、`;`、`|` 与换行切成多步（引号与反斜杠内的分隔符不切），每步剥掉 `FOO=1` 环境变量赋值与 `sudo` / `doas` / `env` / `command` / `nohup` / `time` 包装（连同它们的选项）后再看真实程序；`git` 会先跳过 `-C <dir>`、`-c k=v`、`--git-dir` 等全局选项再取子命令。所以 `git commit -m "rm -rf build"`、`echo 'sudo is not run here'` 这类引号内文本不会被误报。
- **文件标签**：`path_chips` 把审批请求的路径列表变成「文件名 + 缩短目录」标签：空路径忽略、重复路径只留第一次，根目录下的文件不显示目录，两层以上目录显示为 `…/父目录/子目录`，Windows 反斜杠归一为 `/`。
- **diff 着色**：每份 diff 走 `parse_diff_cached`——任一侧为空且内容本身是统一 diff 时按 `diff --git` / `---` / `+++` / `@@` 解析，否则把新旧文本按行做 LCS 对比（先裁掉公共前后缀；中间段超过 40 万格时改用线性贪心匹配，避免大文件的小改动被标成整文件增删）。渲染时新增行绿色、删除行红色并加浅色底，hunk 头用主色，文件头与 `\ No newline at end of file` 用弱化色，行首保留 `+` / `-` / 空格前缀；标题行显示路径与 `+n` / `−n` 增删计数。单份 diff 最多渲染 28 行 diff 内容（另加 1 行文件头），其余折叠为「…（还有 N 行）」；解析结果缓存 32 条、总字节上限 32 KiB，超过上限直接解析不缓存。
- **边界**：这一层是纯展示（`approval.rs` 不做 IO、不依赖 GPUI，全部可单测），不改变审批选项、作用域或队列；风险分级是命令文本的启发式，不是沙箱、权限判定或执行拦截；diff 只有整行着色，没有行内字符级高亮；文件标签只做展示，点击不打开文件或跳转。

### 两栏分屏

- **入口**：工作台主顶栏（上下文面板开关与终端按钮之间）的 `wb-header-split` 按钮（Split 图标，未分屏时 Tooltip「分屏 ⌘\」、分屏时「关闭分屏 ⌘\」并带选中态，键帽由 `shortcut_hint` 从快捷键表推导）；也支持全局快捷键 `⌘\` / `Ctrl+\`、macOS 原生 View 菜单「切换分屏」与命令面板「切换分屏」（`ToggleWorkbenchSplit`，从其他路由触发会先切回工作台）。分屏打开后主窗格在新建对话页也保留主顶栏，开关始终可达。紧凑次窗格顶栏提供 `wb-header-split-close`（X 图标，Tooltip「关闭分屏」），紧凑窗格始终保留主顶栏。分屏状态由壳层 `ShellView` 持有（`workbench_split` / `workbench_secondary` / `split_extent`），开关与主窗格比例持久化到 `config.json` 的 `workbench.split_open` / `workbench.split_ratio`（`WorkbenchSettings`），启动时经 `SplitPaneState::restore` 恢复（比例先钳制；若恢复为打开则同时创建紧凑次窗格）。
- **两栏布局与比例**：只有主窗格 + 紧凑次窗格两栏（`shell/split_pane.rs`）：主窗格按比例占宽（默认 `0.5`），中间 6px 分隔条（`wb-split-divider`，悬停 / 拖拽时主色高亮），次窗格占剩余宽度。比例夹在 `0.25..=0.75`，非有限值回退默认值；容器够宽时进一步保证两栏都不窄于 240px（容器太窄、两个下限冲突时退回 `0.25..=0.75`）。分隔条按下记录起点，按拖拽位移 ÷ 实测容器宽度换算比例，松手（含在窗口外松手）或拖拽失效时结束；仅在切换 / 关闭分屏与拖拽结束（含渲染兜底的丢失松手事件）时把开关和比例经 `AppState` 防抖写回配置，拖拽过程中不写盘；拖拽无动画。
- **紧凑次窗格**：`WorkbenchView::new_compact` 构造独立工作台实体，拥有独立的会话 / 引擎 / 终端：从空会话开始（不复制主窗格当前选中的会话，避免两个引擎同时写同一会话）；隐藏侧栏（不渲染工作区 / 会话树）；不接管 `AppState` 的全局引擎命令、不抢窗口焦点、不写回持久化的选中工作区 / 会话。关闭分屏即释放次窗格实体（引擎与终端随之回收），退出应用时也一并关闭次引擎 / 终端。
- **边界**：只支持两栏（主 + 紧凑次窗格），不支持 3 栏以上或嵌套分屏；分屏开关与比例（默认 `0.5`，范围 `0.25..=0.75`，配置里的越界值加载时钳制）持久化在 `config.json`（关闭分屏保留上次比例），启动时恢复打开状态并创建次窗格；拖拽不引入动画；次窗格是独立工作台状态，不共享主窗格的选中会话或侧栏；分屏只在工作台路由渲染，切到其他路由时分屏状态与次窗格实体保留在内存中，回来仍按原比例显示。

### 侧栏导航与原生页面

- **主导航**：新建会话（显示真实快捷键 `⌘⇧N` / `Ctrl+Shift+N`，打开当前工作区的新草稿会话）、总览、产物、定时任务、市场、用量、Bot；当前路由对应行高亮淡入，换到另一项时播一轮 950ms 定位脉冲；「市场」直接进入插件中心；「用量」行右侧显示本地累计 token 徽标（`format_usage_badge`：小于 1 万显示原数，按一位小数四舍五入后不足 1 亿显示 `万`，否则 `亿`，去掉多余的 `.0`；零用量或读取失败不显示；每 4 个调度 tick 约 2 分钟刷新一次）。
- **自定义导航**：导航区底部细线中央的滑杆按钮（`kettu-nav-customize`，Tooltip「自定义导航」）打开 236px 浮层菜单，列出 6 个内置导航项（总览 / 产物 / 定时任务 / 市场 / 用量 / Bot）：每行可切换显隐（「隐藏导航项」/「显示导航项」）、对可见项上移 / 下移（首末项禁用），底部「恢复默认」；菜单打开时点遮罩 / `Esc` / 切换路由 / 收起侧栏自动关闭，显隐走有限 `PresenceTransition`（`reduce_motion` 瞬切）。配置按稳定 id 落盘到 `sidebar_nav.nav_order`（可见顺序）与 `sidebar_nav.nav_hidden`（隐藏集合）：`sanitize` 只保留已知 id、去重、隐藏优先，缺失的已知 id 按默认顺序补到末尾，全隐藏也不会被补活；重新显示时按默认顺序的相对位置插回；侧栏只渲染可见项（新建会话行固定首位、不参与自定义）。
- **滑行填充与悬停工具**：导航行、Bot 子行与底部账户行各由一条共享填充托管——指针移到哪一行就滑到哪（180ms `ease_out_expo`），首次出现直接落位后淡入，指针落在 2px 行间空隙时填充停在原处，离开容器才在最后一行淡出；悬停当前激活的导航行时滑行填充让位（由激活行自己的填充接管）。行尾工具（新建会话快捷键、Bot 移除按钮）悬停 150ms 渐显、离开立即收起，隐藏期间不可点击。
- **分组**：`Bot` 与 `项目` 两个可折叠分组。折叠 / 展开走 320ms 高度滑行 + 180ms 内容透明度（`FoldTransition`，首次从收起态展开也自 0 滑到实测高度；收起期间内容不可交互，滑完才卸载）；分组标签悬停 120ms 提亮，箭头方向切换 200ms 淡入。`Bot` 分组展示本地 Bot 列表（默认 `Bot 1`、`Bot 2` …，删除后新增会复用最小未占用序号）：没有 Bot 时只渲染 22px 单行 `kettu-bot-empty`（`BOT_ROW_HEIGHT`，左侧「还没有 Bot」，右侧行内 ghost / xsmall「新增 Bot」`kettu-bot-add` 与 `FolderPlus` 图标「新建分组」`kettu-bot-group-add`，分组收起时两者禁用），不再显示底部操作行；有 Bot 时保持底部 `kettu-bot-actions`（带图标的「新增 Bot」与「新建分组」），有命名分组时按 `sidebar_nav.bot_groups` 顺序列出各分组（标题含名称、真实数量与可折叠箭头，空组显示「这个分组还没有 Bot。」；折叠 / 展开复用 320ms 高度滑行 + 180ms 内容透明度），未分组 Bot 统一落在末尾「未分组」区；分组标题行尾省略号打开「重命名分组 / 删除分组」菜单（删除无二次确认，只解散分组、组内 Bot 回到未分组），底部「新增 Bot」与「新建分组」，每个 Bot 行尾在分组展开且悬停时渐显「移入分组」与移除按钮；移动菜单列出全部分组（当前项打勾）、「移出分组」（仅在已分组时）与「新建分组…」；新建 / 重命名对话框占 318px，打开即聚焦名称输入框（重命名时全选当前名称），`Enter` 提交，`Esc` / 遮罩 / 切换路由 / 收起侧栏关闭，校验失败在框内保留草稿与原因；分组与归属持久化在 `sidebar_nav.bot_groups`（`BotGroup { id, name, collapsed }`）与 `sidebar_nav.bot_group_members`，上限 100 组、名称 ≤ 100 字符、id ≤ 128 字符，加载时清理空项 / 重复 id / 未知 Bot 或分组的归属。`项目` 分组复用工作台原生工作区 / 会话树（含其自带的真实空态）。
- **顶栏工具**：折叠 / 展开（`⌘B` / `Ctrl+B`）、后退、前进、图钉（钉住后折叠按钮不收起已展开的侧栏）、搜索（打开 `⌘K` 命令面板）、新建会话。工作台会话顶栏提供 Harness 管理开关（打开 / 收起右侧 380px Harness 面板，持久化 `workbench.harness_panel_open`）、刷新按钮与 M28 起的分屏开关（两栏分屏，见上文）。
- **更新卡与账户行**：底部更新卡只在更新器真实处于「可安装 / 待重启」状态时出现，显示 `v<版本> 已可安装`，「全部更新」打开「设置 → 关于」，关闭状态持久化；账户行显示首字母头像、可配置展示名（默认「星音」）、设备 / 版本按钮（打开「设置 → 关于」）与设置按钮。
- **原生页面**（与工作台共用同一条侧栏）：
  - 总览：统计卡片显示解析后的工作区名与路径（`OverviewWorkspace`，缺记录 / 空名回退「未知工作区」，路径空回退「路径未知」；未选择显示「未选择」/「当前上下文目录」）与活跃会话标题 / 工作区 / Agent（`OverviewSession`，缺记录 / 空标题回退「未命名会话」，Agent 为空时只显示「工作区 X」；未选择显示「无」/「工作台 SQLite 中记录的会话」），仅从 `workbench.db` 只读解析（不跑迁移，读取失败沿用回退），随总览看板进入 / 刷新 / 30 秒 tick 重新读取；另有已启用插件数、可用 Agent 数与跨工作区「会话看板」（按最近活动倒序最多读取 50 条，排除委托子会话与已归档会话；M66 起快照按工作区逐个调用 `SessionRepo::list_by_workspace_active` 读取，已归档不占 50 条上限、不触发截断、不计入计数；支持按标题 / 工作区名 / Agent id 搜索、状态筛选芯片「全部 / 运行中 / 等待审批 / 空闲 / 错误」与基于完整快照的真实计数、按最近活动 / 创建时间 / 标题排序、按工作区（选项来自当前快照并按名称排序）筛选与「清除筛选」；筛选生效时徽标显示 `筛选后 / 总数 个会话`，无匹配时显示「没有匹配的会话」与清除按钮；每行显示实时状态（运行中 / 等待审批 / 空闲 / 失败）、标题、工作区名与相对更新时间，点击在工作台切换并继续；截断时注明最多读取 50 条且筛选 / 搜索 / 排序只作用于已读取快照；进入页面、点「刷新」与停留在总览页时每 30 秒 tick 重新读取，数据库未创建时为空看板，读取失败给出错误状态；筛选 / 搜索 / 排序状态由壳层内存持有，不写入配置）；
  - 产物：真实扫描当前活动工作区里最近修改的文件（按修改时间倒序，最多 50 条；跳过隐藏目录、`.git` / `.tower` / `node_modules` / `target` / `dist` / `build` 与符号链接，最大深度 8、最多访问 20,000 项；显示相对路径 / 大小 / 相对时间，支持刷新；无工作区 / 空工作区 / 根目录不可读分别给出中文空态或错误态）。点击文件打开预览：文本 / Markdown / 代码最多读取 256 KiB（超出只显示前缀并注明截断，Markdown 只读渲染并带可点击 ATX 标题大纲，代码等宽显示），文本 / Markdown / 代码预览支持查找条（大小写不敏感、命中计数、上一项 / 下一项回绕、最多统计 2000 个命中与截断 / 封顶说明）、代码 / 文本真实行号（长行不换行、当前命中行滚进视野，长文件一次最多渲染 1200 行窗口并如实说明）、Markdown 正文内联高亮查找命中（普通 / 当前两档底色，分块渲染并滚到当前命中所在块，大纲点击跳到对应标题块）与复制当前预览全文（截断时如实说明只复制了前 256 KiB）；`csv` / `tsv` 解析成真实表格（最多 200 数据行、40 列，超出如实标注），`html` / `htm` 以移除控制字符后的惰性源码展示（不执行脚本、不加载资源），`png` / `jpg` / `jpeg` / `webp` / `gif` 图片最多 8 MiB 并校验文件头（支持 Fit / 100% / 25%–400% 有限档位缩放），未知扩展名先嗅探前缀（含 NUL 或非法 UTF-8 按二进制处理）；二进制、超大图片、读取失败或签名不符给出中文说明；预览页有「返回列表」「关闭」与刷新（刷新时文件仍在列表里就重读，否则关闭预览）。这是工作区最近文件列表，不是 Kettu 的产物存储，也不支持编辑；
  - 定时任务：本地持久化到 `<config_root>/routines.json`（原子写盘），支持新增 / 编辑 / 启用停用 / 暂停继续 / 删除：间隔 5–720 分钟、每日 `HH:MM`（可填固定时区偏移，表单留空 = 本机当前偏移，存储缺省 UTC，不随夏令时变化）或一次性 `YYYY-MM-DD HH:MM`（UTC），可绑定 Agent 预设或本地 Bot（`bot_name` 可选，旧 `routines.json` 缺字段读出 `None` 且不写回，空白归一为未绑定，名称去空白并截断到 120 字符）：未绑定使用任务自身的 Agent 预设与提示词；绑定存在的 Bot 时到期改用该 Bot 的 Agent 预设，并把 Bot 开场提示词放在任务提示词之前（空一行；开场提示词为空或任务提示词已以它开头时不重复）；绑定的 Bot 已不存在时回退任务自身预设与提示词并给出回退说明。表单提供「Bot：…」下拉（「无（使用任务自身的 Agent 预设）」/ 各 Bot；旧绑定缺失时显示「名称（已不存在）」并保留下拉项）与实时说明，任务行显示「Bot：名称」徽标（缺失时带「（已不存在）」）与生效的 Agent / 提示词来源行；暂停与启用相互独立（暂停的任务不再到期，也不会显示下一次运行时间），一次性任务到点运行一次后自动停用并标记「已完成」。每行显示状态（已启用 / 已暂停 / 已停用 / 已完成）、计划（含时区偏移）、下次运行 / 上次运行（按任务自身偏移显示）、提示词摘要与运行记录（最近 5 条成功 / 失败及「定时 / 补跑」触发方式，注明总数与「仅记录调度启动结果」）。壳层每 30 秒检查一次到期任务，到期后在活动工作区新开一个会话（该会话成为当前活动会话），按解析出的 Agent 与提示词发送并记录 `last_run_ms` 与运行历史（绑定 Bot 缺失时写日志警告并回退）；错过 2 次及以上记为「补跑」且每次 tick 只补跑一次、成功后从当前时间重算下次运行，启动失败写入失败原因但不推进 `last_run_ms`（下一 tick 仍按原触发方式重试），写盘失败保留内存运行时间避免重复触发；
  - 用量：读取本地 SQLite `token_usage` 表（`TokenUsageRepo`）的真实聚合——今日 / 最近 7 天 / 累计的输入、输出、缓存读、缓存写与合计，最近 7 天按 Agent / 模型的前 5 榜单；另显示最近 7 天逐日堆叠柱状图（输入 / 输出 / 缓存，缺失日期补零仍占真实 UTC 日期）与本机月度预算卡（`config.json` 的 `usage.monthly_token_budget`，进度环按 75% / 100% 变色，给出已用 / 剩余 / 超出文案，可保存或清除）；空表给中文空状态，读取失败给错误状态与「重新读取」，支持手动刷新；按 UTC 日桶 / UTC 自然月聚合，不展示估算数字或厂商套餐额度；侧栏用量行徽标读同一份本地累计 token（`TokenUsageRepo::summary`）；
  - Bot：本地 Bot 列表，每个 Bot 可绑定一个 Agent 预设（来自本地 Agent 目录，默认 `claude-code`）并填写开场提示词（最多 20,000 字符，保存在 `sidebar_nav.bot_starter_prompts`）；「开始会话」把 Composer 的 Agent 切到该预设、在活动工作区新开草稿会话并自动发送开场提示词（提示词为空时只开新会话；没有活动工作区或引擎不可用时按钮禁用并说明）；侧栏 Bot 分组可把 Bot 分到可折叠的命名分组（见侧栏小节），定时任务也可绑定 Bot（到期改用该 Bot 的预设并把开场提示词放在任务提示词之前）。
- 侧栏偏好（钉住、更新卡关闭、展示名、分组展开、Bot 列表、Bot 分组与归属、Bot → Agent 预设映射与 Bot 开场提示词）保存在 `config.json` 的 `sidebar_nav`（旧配置自动补齐默认预设）。

### 右栏上下文面板（产物 · 看板 · 终端）

- **分页**：右栏上下文面板提供 `文件 / 代码 / Git / 产物 / 看板 / 终端` 六个分页（`context_panel.rs`），切换时激活项指示条 100ms 淡入、正文 160ms 淡入上浮，`reduce_motion` / 窗口失焦时直切；顶栏上下文面板按钮或 `open_context_tab` 打开面板并持久化 `workbench.context_panel_open`。
- **搜索与排序（文件 / 产物）**：两页顶部都有搜索框（占位「搜索名称或路径」，按名称 / 相对路径大小写不敏感过滤，查询里的 `\` 归一为 `/`，非空时显示清空按钮 `wb-context-files-clear` / `wb-context-artifacts-clear`）与排序控件（`wb-context-sort-{files|artifacts}-{name|size|modified}`，共「名称 / 大小 / 修改时间」三个主键：点同一主键翻转升降序，点新主键切过去并回到该主键默认方向——名称升序、大小 / 修改时间降序；文件页默认名称升序，产物页默认修改时间倒序；并列永远按相对路径升序，确定性排序）。文件页空查询显示可展开目录树（目录始终排在文件前，组内按主键排序；按大小 / 修改时间排序时按需 stat 并缓存元数据，刷新 / 切换工作区 / 保存文件时清缓存），输入查询后把已加载进目录树的目录里的非目录项平铺成相对路径列表，显示「N 个匹配」/「无匹配」与空态「没有匹配「查询」的文件」；产物页在最近 50 条扫描快照上过滤排序，头部摘要显示「匹配 X / Y 个文件」/「无匹配 · 共 Y 个文件」/「最近修改 · N 个文件」，空态「没有匹配「查询」的产物」。过滤 / 排序变化时列表播 150ms 有限淡入上浮（`reduce_motion` 直切），排序与查询状态只在内存中。
- **行尾操作（复制路径 · 在系统中显示 · 刷新）**：文件树行（`wb-file-row-<路径>`）与搜索结果行（`wb-file-filter-row-<相对路径>`）的省略号 `wb-file-more-<路径>` 提供「重命名」「复制路径」「在系统中显示」「刷新列表」「删除」；产物行（`wb-context-artifact-{index}`）的整行左键打开文件（`open_file_in_panel`，切到代码页），行尾 `wb-artifact-more-<相对路径>` 提供「复制路径」「在系统中显示」「刷新列表」并拦截左键冒泡，不会误触整行打开。「复制路径」写入统一 `/` 分隔的工作区相对路径（越界路径回退文件名），成功后 Toast「已复制路径」显示完整相对路径；「在系统中显示」把阻塞调用放到后台线程，按平台调用 `open -R <路径>`（macOS）、`explorer /select,"<路径>"`（Windows，复用 `config_io_page::explorer_select_arg`：`/select,` 与路径之间不能有空格，路径一律加双引号）、`xdg-open <父目录>`（Linux），只有失败才弹失败 Toast（标题 `{REVEAL_LABEL}失败`：macOS「在访达中显示失败」/ Windows「在资源管理器中显示失败」/ 其他「在文件管理器中显示失败」）并附中文原因；Windows 只把进程无法启动当失败（`explorer` 成功时也常以 1 退出）。
- **产物分页**：按当前活动工作区在后台真实扫描最近修改的文件（与产物页同一份 50 条上限与跳过规则，同工作区不重复扫描，点刷新强制重扫）；每行显示文件名、所在目录与大小，点击切到「代码」分页并经 `WorkspaceCmd::ReadFile` 打开文件。加载中 / 扫描错误 / 空工作区有居中提示，截断时底部注明仅展示最近 50 个文件。它不做产物页的文本 / 图片预览，也不编辑。
- **看板分页**：直接读取工作台内存工作区树与实时状态（活动树不含已归档会话），排除委托子会话，按最近活动倒序最多 50 条（与总览看板共用 `SESSION_BOARD_MAX_ENTRIES = 50`）；行显示状态色圆点、标题、工作区名与中文状态标签，当前会话高亮，点击 `select_session` 快速切换；头部汇总「N 个会话 · R 运行中 · W 等待审批」。不重新打开 SQLite，也没有筛选 / 搜索 / 手动刷新，随工作台状态刷新。
- **终端分页**：列出工作台已有终端的标题、运行状态点（运行中 / 已退出）与当前激活态，头部提供新建终端与开关底部抽屉按钮，空态提供「新建终端」；点击行设为激活终端、展开并持久化底部抽屉（`workbench.terminal_open`）并聚焦终端；新建终端在工作区目录（无工作区回退 `HOME`）启动 PTY 并展开抽屉。重命名 / 关闭单个终端仍沿用底部终端抽屉。
- **文件类型图标与缺失工作区（M75）**：文件树行、搜索结果行与产物分页行按 `FileKind::{Code, Config, Doc, Image, Shell, Other}` 显示 16px 着色图标徽标（`FileCode` / `accent`、`Braces` / `warning`、`FileText` / `success`、`Image` / `accent.mix(danger, 0.5)`、`Terminal` / `danger.mix(warning, 0.5)`、`File` / `muted`，12px 图标 + 12% 语义色圆角底），文件夹用同尺寸 `Folder` / `FolderOpen` 弱化色图标；分类按文件名 / 扩展名大小写不敏感确定性判定（`.env*`、Dockerfile / Makefile / `.gitignore` 等与 json / yaml / toml 等为 Config；`.zshrc` 等与 sh / ps1 / bat 等为 Shell；readme / license 等与 md / txt 等为 Doc；图片扩展为 Image；常见源码扩展为 Code；其余 Other）。工作区根目录确实不存在（`ErrorKind::NotFound`）时，文件分页与产物分页显示 `FolderX` 友好缺失空态「工作区路径不存在或无法访问：{path}」+「请确认项目仍在原位置，或在左侧重新选择工作区」，Git 页用单行警示显示同一原因，页头刷新保留；权限 / 非目录等其他错误保留原始原因，`DirListed` 成功后清掉缺失错误。
- **边界**：三个分页只作用于当前活动工作区与当前工作台状态；紧凑分屏次窗格各自持有独立的上下文面板状态。文件搜索只过滤已加载进目录树的目录（根目录与已展开目录），不递归扫描尚未展开的目录，也不是全文内容搜索；产物搜索 / 排序只作用于最近 50 条扫描快照；过滤 / 排序状态不持久化；排序按大小 / 修改时间会对已加载文件做本地 stat（有缓存，刷新 / 保存时失效）；复制路径只复制相对路径文本；「在系统中显示」依赖本机平台命令，失败只通过 Toast 提示；文件删除仍走原有二次确认，产物行不提供重命名 / 删除；文件类型图标只按文件名 / 扩展名展示、不改变预览类型，缺失工作区只在真实 `NotFound` 根目录时降级为友好空态，不自动重建目录。

### 会话行菜单、置顶 / 归档与延迟删除撤销

- **菜单**：工作台侧栏会话行悬停显示省略号按钮，右键菜单与悬停省略号共用同一组条目——有标题时显示标题标签，随后是「置顶 / 取消置顶」（图钉图标）、「重命名」、「导出为 Markdown」、「归档」（Archive 图标）与危险色「删除」；按省略号会截断左键冒泡，不会顺带选中会话。未实现的 fork 等不摆假入口。
- **置顶**：选择「置顶」经 `WorkbenchStore::set_session_pinned` 写库 `sessions.pinned_at`（不改 `updated_at`，不打断最近活动排序），同工作区内置顶行排最前（最近置顶优先）并在行内显示图钉标记 `wb-session-pin-<id>`；再次选择「取消置顶」清空 `pinned_at` 并回到最近活动排序；已归档会话不计入置顶。
- **重命名**：选择「重命名」后该行替换为行内输入框，回车经 `WorkbenchStore::rename_session` 写库；空白标题不覆盖原标题，写库失败也会重读并把输入框拉回真实标题。
- **归档与 6 秒撤销**：已落库会话选择「归档」立即写 `sessions.archived_at` 并从活动树移出（若它是当前会话会取消选中；行先占位播 150ms 淡出左移 12px + 180ms 收高（总 330ms，`reduce_motion` 立即移除），随后从活动列表消失；同时从首页 Pickup、右栏看板、总览会话看板（M66 起按工作区只读未归档会话，已归档不占 50 条上限与计数）与选择 / 派发中排除（草稿会话不可归档）。右下角出现 `wb-undo-archive` 提示条（单条「已归档会话「标题」」/ 多条「已归档 N 个会话」，220ms 有限淡入），窗口内「撤销」`wb-undo-archive-action` 把 `archived_at` 清回 NULL 并恢复全部待撤销归档（恢复行播 180ms 返回入场），X `wb-undo-archive-dismiss`「保持归档」或 6 秒窗口到期只收起提示条、归档状态保留；同一代次定时器不会误收起重新归档后的提示。
- **已归档区**：工作台侧栏底部 `wb-archived-section` 默认收起，头部 `wb-archived-toggle` 含 Archive 图标、「已归档」与真实数量 `wb-archived-count`；展开后 `wb-archived-body`（最高 220px 滚动）按工作区（最近更新的工作区在前）、同工作区内按最近归档在前列出标题、所属工作区名与「恢复」按钮 `wb-archived-restore-btn-<id>`，空时显示「还没有已归档的会话」；归档行不可选中，点「恢复」清空 `archived_at`、把会话放回活动树并播 180ms 返回入场，恢复后该区保持展开。
- **延迟删除**：草稿会话直接丢弃，不占撤销窗口；已落库会话先记入内存待删集合，侧栏行播 150ms 淡出并左移 12px + 180ms 收高（总 330ms，`reduce_motion` 立即移除，窗口失焦时不播动画、到 330ms 后移除），同时关闭该会话的 Agent 并取消拥有它的活动工作流。窗口内会话仍留在 SQLite 供撤销，但对选择 / 派发 / Pickup / 总览会话看板隐藏（右栏看板直接读内存树，点击待删行会被忽略）。
- **删除撤销条**：右下角只显示一条提示并合并所有待删会话（单条「已删除会话「标题」」/ 多条「已删除 N 个会话」），提供「撤销」与 X「立即删除」；「撤销」恢复全部待删会话：运行态归零（状态回 `Idle`，清掉旧的流式 / 审批 / 队列 / 插话 / 分叉状态并取消工作流），恢复行重播 180ms 淡入，之后重新发送才会重建 Agent 会话；「立即删除」、6 秒窗口到期或视图销毁 / 应用退出时真正删除 SQLite 行与本地状态。
- **边界**：置顶 / 归档持久化在 `sessions.pinned_at` / `archived_at`（迁移 V9，SQLite INTEGER NULL，非正值按未设置处理），已归档列表按工作区（最近更新的工作区在前）、同工作区内按最近归档在前排列（不是全局按归档时间排序）；归档 / 撤销只改数据库时间戳与活动树 / 已归档区，总览看板快照（M66 起）与右栏看板均只读取未归档会话，不自动切换到恢复后的会话，也不恢复归档前未完成的运行态；已归档行只提供「恢复」（不可选中、不提供删除 / 重命名 / 导出），归档撤销窗口固定 6 秒且只在内存中；草稿不可归档 / 删除不可撤销；窗口内重复删除同一会话忽略，过期定时器不会误删已撤销或重新删除的会话。

### 用量洞察（7 日柱状图 · 月度预算环）

- **7 日柱状图**：以 `token_usage` 表的 UTC 日桶补齐最近 7 天（老 → 新、含今天，缺失日期为零柱但保留真实日期），每天一根堆叠柱按输入 / 输出 / 缓存读 + 缓存写着色，柱高相对 7 天最大值（最大 116px，非零最小 4px）；柱上显示紧凑合计，柱下显示 `MM-DD` 且今天高亮标「今天」；整段 7 天为零时给出明确提示。空表时页面显示空状态与预算卡，不画柱状图。
- **月度预算**：`config.json` 的 `usage.monthly_token_budget` 保存本机月度 token 预算（合法范围 1 ~ 1 万亿 token，非正数视为未设置、超上限钳制，旧配置无此字段时为未设置）。用量页显示 120px 进度环：按本月 UTC 自然月合计计算，`<75%` 主色、`>=75%` 警示色、`>=100%` 危险色，环中央显示四舍五入百分比或「—」，旁侧文案给出「已用 X / Y（Z%）· 剩余 R」或「已超出 O（Z%）· X / Y」，标题带月份与「本机统计」徽标。
- **输入与校验**：预算输入框允许 `,` / `_` / 空格分隔，留空或「清除预算」清除预算；非正数、超上限与非数字给出中文错误并保留草稿；保存后写回 `config.json`。
- **边界**：仍是本地 `token_usage` 表统计（UTC 日桶 / UTC 自然月），预算只是本机可视化上限，不拦截请求、不做告警弹窗，也不代表任何厂商配额；柱状图不提供悬浮明细或按模型拆分。

### 定时任务：Bot 绑定 · 时区偏移 · 补跑

- **Bot 绑定**：`Routine.bot_name: Option<String>`（`#[serde(default, skip_serializing_if = "Option::is_none")]`，旧 `routines.json` 缺字段读出 `None` 且不写回；去空白并截断到 120 字符，空白归一为未绑定）把任务绑定到 `sidebar_nav.bots` 里的本地 Bot：到期时 `Routine::resolve_launch` 优先取该 Bot 的 Agent 预设（覆盖任务自身的 `agent_preset`），并把 Bot 开场提示词放在任务提示词之前（空一行；开场提示词为空或任务提示词已以它开头时不重复；任务提示词为空时只发开场提示词）；未绑定任务保持原有行为；绑定的 Bot 已不存在时回退任务自身的 Agent 预设与提示词，并在解析结果里带中文回退说明（调度器写警告日志，表单与行内如实提示）。表单 `kettu-routine-form-bot` 下拉提供「无（使用任务自身的 Agent 预设）」与每个真实 Bot（旧绑定缺失时显示「名称（已不存在）」并保留下拉项），下方按当前选择说明生效的预设与提示词拼接方式；任务行显示「Bot：名称」/「Bot：名称（已不存在）」徽标与「Agent：…（来自 Bot「…」）· 提示词：…」来源行；编辑任务时回填绑定，保存 / 取消后表单绑定清空。
- **每日时区偏移**：每日计划可指定固定 UTC 偏移（`timezone_offset_minutes`，-840..=840，即 UTC-14:00 ~ UTC+14:00；存储值缺省 / 0 为 UTC）；表单时区输入框留空或填「本地」写入表单保存时本机当前偏移，也可填 `UTC` / `UTC+08:00` / `+08:00` / `-5` 等；非法格式给出中文提示；编辑时回填该偏移的展示文本。计划标签与下次 / 上次运行时间、运行历史都按任务自身偏移显示（如「每日 09:00 UTC+08:00」）。偏移是固定值，不跟随夏令时；一次性时间仍按 UTC，间隔任务不受时区影响。
- **补跑**：调度器仍每 30 秒 tick，每个任务每次 tick 最多一次。从上次运行（从未运行则创建时间）到当前已错过的计划次数：间隔任务按间隔、每日任务按偏移墙钟的每日节奏、一次性任务恒为 0。错过 2 次及以上时本次到期记为「补跑」（`CatchUp`），错过 1 次仍记为「定时」（`Scheduled`）；补跑只跑一次，成功后 `last_run_ms` 取当前时间，下一次运行从当前时间重新计算，一次性任务成功后仍自动停用；启动失败记录同样触发方式的失败历史、不推进 `last_run_ms`，下一 tick 仍按补跑重试。运行记录每行显示「定时 / 补跑」标签。
- **边界**：Bot 绑定按 Bot 名称匹配，只改到期启动使用的预设与提示词，不改变任务自身保存的 `agent_preset` / `prompt`（Bot 配置在 Bot 页修改，改后下一次到期即生效）；绑定 Bot 缺失时回退任务自身设置，不阻止任务运行；不支持 IANA 时区或夏令时切换（「本地」写入的是保存当时固定偏移）；补跑需要应用处于运行状态（没有后台常驻）；历史仍只记录调度层启动结果，不跟踪回合内容 / 输出 / token。

### 产物预览扩展（表格 · 大纲 · 图片缩放 · HTML 源码）

- **CSV / TSV 表格**：`csv` / `tsv` 解析成真实表格（支持 RFC 4180 风格引号、双写引号、引号内换行、CRLF 与 BOM 去除，末尾换行不会多出一行）：首行作表头，最多展示 200 数据行与 40 列（数据行不含表头；列在补齐前先按 40 列截断，避免超宽表撑爆内存）；不整齐的行按展示列数补齐空格并注明；列 / 行被截断时分别注明「表格共 X 列，仅显示前 40 列（已省略 Y 列）」与「仅显示前 200 行数据（共 M 行）」；网格行号列 44px、列宽 168px、行高 28px，单元格截断、外层横向滚动；空文件与仅表头各有说明。
- **Markdown 大纲**：从真实 ATX 标题（`#`–`######`，跳过围栏代码块，按 CommonMark 处理结尾 `#` 闭合序列，标题文本去掉行内标记）生成 232px 大纲列，显示 `H<level>`、按级别缩进与「N 个标题」；正文按标题分段并限制在最高 540px 的滚动区，点击大纲项跳到对应分段。Setext 标题不入大纲（与只读渲染器一致）；没有 ATX 标题时不显示大纲。
- **HTML 惰性源码**：`.html` / `.htm` 以等宽源码展示，明确标注已移除控制字符、不执行脚本、不加载外部资源；不改写标签、不做浏览器渲染。
- **图片缩放**：读取 PNG / JPEG / GIF / WebP 头里的真实宽高（损坏头部回退为尺寸未知，仅支持「适应」并禁用缩放按钮）；工具栏提供「− / 百分比 / ＋ / 适应 / 100%」与尺寸文案，缩放档位固定为 25% / 50% / 75% / 100% / 125% / 150% / 200% / 300% / 400%，两端钳制。默认「适应」（Fit）按真实 420px 舞台减去 12px 内边距与 1px 边框计算比例（首帧未布局时宽度兜底 720px），小图可放大超过 100%；从 Fit 步进时以当前显示的 fit 比例为基准跳到相邻有限档位（不跳档），fit 超出所有档位时保持 Fit；「100%」进入原始像素尺寸。缩放后的图片在可横向 / 纵向滚动的舞台内显示，缩放切换在开启动效时播 150ms 淡入（`reduce_motion` 直切）；切换文件时缩放重置为 Fit 并回到顶部。
- **边界**：CSV / TSV、Markdown 与 HTML 同样先受 256 KiB 文本读取上限约束；表格不提供排序 / 筛选 / 展开全部行列；图片缩放不持久化、不提供拖拽平移 / 旋转 / 编辑；仍不支持 PDF / Office / 视频预览。

### 产物预览查找、行号与复制

- **查找条**：文本 / Markdown / 代码预览工具栏的「查找」按钮（`artifact-preview-find-<相对路径>`，打开后变「收起查找」）在预览顶部展开 34px 查找条（`artifact-preview-find-bar-<路径>`，占位「在预览中查找」，左侧搜索图标、右侧计数 / 上一项 / 下一项 / 关闭）；再次点击、「关闭」或 `Esc` 收起并清空查询；打开时清空旧查询、聚焦并全选输入框，查询变化重置游标。`Enter` 或点下一项（`artifact-preview-find-next-*`）前进、`Shift+Enter` 或点上一项（`artifact-preview-find-prev-*`）后退，首尾回绕；无命中时上一项 / 下一项禁用。计数实时显示 `当前 / 总数`：空查询为空，无命中为危险色「无结果」，命中达到上限或预览内容已截断时在总数后追加 `+`；条下按需显示截断 / 封顶说明（文件已截断只在前 256 KiB 中查找、计数可能偏少；命中较多仅统计前 2000 个；两者同时成立时合并说明）。查找条显隐走 160ms 有限 `PresenceTransition`（淡入上浮），`reduce_motion` 直切；切换文件时清空查找状态与滚动目标。
- **匹配规则**：对当前预览已读取的文本做大小写不敏感（Unicode 小写折叠）、非重叠子串匹配，按文档顺序保留原文多字节字节区间（含 CJK 与多字节小写展开）；单次最多统计 `MAX_FIND_MATCHES = 2000` 个命中，超过后封顶并把后续命中视为未统计。无正则、全词或大小写敏感开关；空文件禁用查找按钮；CSV / TSV 表格、HTML 源码与图片不提供查找；只从工具栏打开，没有全局快捷键。
- **代码 / 纯文本：真实行号**：按物理换行（`\r\n` / `\n` / 单独 `\r`）拆出真实 1 起行号，保留中间空行、末尾换行不多出幽灵行；预览区最高 540px 内纵横滚动，长行不换行，左侧 44px 行号栏（11px 等宽、右对齐）与正文行高对齐，元信息注明「N 行」。全部命中按行内浅色底标出，当前命中深警示底并提亮行号；当前命中变化时用 `ScrollHandle::scroll_to_item` 把当前命中行滚进视野（同一命中重复渲染不重复抢滚动）。一次最多渲染 1200 行：长文件以当前命中行居中显示行窗口（没有命中时从第 1 行开始），并在上方注明「共 N 行，当前显示第 X–Y 行（跟随当前命中）；查找仍覆盖已读取的全部内容」。
- **Markdown：内联逐字高亮与分块滚动**：不再渲染「匹配行」面板；预览按空行与标题边界分块，每块用 `render_markdown_readonly_highlighted` 渲染并按源字节偏移把普通命中（`selection.alpha(0.7)`）与当前命中（`warning.alpha(0.55)`）内联标在标题 / 正文 / 列表 / 引用 / 表格单元格 / 围栏代码上；当前命中变化时把所在块滚进视野（`markdown_scroll.scroll_to_item`，同一命中不重复抢滚），点击大纲切换到 `scroll_to_top_of_item(chunk_index)` 跳到对应 ATX 标题块。普通渲染（无查找高亮）与之前一致。
- **复制当前预览**：所有文本类预览（含 CSV / TSV 与 HTML 源码）工具栏提供「复制」按钮（`artifact-preview-copy-<路径>`，空文件禁用），复制当前预览展示的完整文本（HTML 复制净化后的源码，不执行脚本 / 不加载资源），Toast「已复制预览内容」说明预览类型与字符数；预览因 256 KiB 上限截断时只复制已显示前缀，Toast 明确写「文件较大，预览已截断：仅复制了已显示的前 256 KiB（文件共 X）」。复制不依赖查找或当前匹配。
- **边界**：查找只覆盖单文件预览的已读取前缀（256 KiB 上限之外不在范围），最多统计 2000 个命中（超过后计数带 `+` 并给出截断 / 封顶说明），无正则 / 全词 / 大小写敏感开关，无全局快捷键，CSV / TSV / HTML / 图片不参与查找；**Markdown 正文内联高亮**（M70：按源字节偏移映射，仅覆盖已读取的 256 KiB 前缀，跨块命中按块裁剪，当前命中为单个激活项，分块按空行与标题边界切分）；代码 / 文本一次最多渲染 1200 行行窗口（查找仍覆盖全部已读取文本）；复制的是当前预览文本（截断时只复制前缀），不复制图片或表格结构。

### 已知边界

- **工作流**：已接入顺序执行与人工确认闸门；工作流定义保存在 `config.json` 的 `workflows.definitions`，可在「设置 → 工作流」创建 / 编辑 / 删除 / 恢复内置模板 / 设为当前（首页没有内联步骤编辑器；命令面板已提供「设置：工作流」入口）；首页发起卡与对话区进度条都画同一份只读蓝图（步骤卡 / 闸门 / 终点节点），蓝图本身不能编辑、拖动或点击步骤，确认闸门只有进度条上的「继续」按钮（蓝图里没有独立按钮）；蓝图主体最高 320px（进度条 244px），超出在卡内滚动；步骤 Agent 预设按步生效——留空 / 与当前会话相同复用当前会话，不同则在该步开始前于同一工作区新建绑定该预设的会话并切换（新会话标题「工作流名 · 步骤名」；空草稿首步切换时新会话成功后直接替换，不留空会话；非空草稿先落库）；非第一步切会话时只把上一步步骤范围内的最后一条非空助手正文作为交接摘要（最多 2000 字符，超出截断并注明原字数；上一步只有工具调用 / 没有文字回复时如实注明无可摘要，不包含工具卡 / 思考 / 更早步骤），随本步提示词发送，不是完整上下文；切换前旧会话排队消息整队转到新会话（保留顺序与暂停态），旧会话保留历史并收到切换通知；预设缺失 / 禁用或新建会话失败时整条工作流标记失败并保留原会话预设（不自动重试）；同一时刻只允许一条活动运行，运行状态保存在内存中（重启不保留）；运行期间用户消息入队。M68 起连续同名非空并行组（≥2 步）并发执行，每步各自独占新会话（同预设也不复用当前会话），整组完成后才推进下一批或进入闸门，同一连续并行组只允许一个有效闸门；失败时取消已派发兄弟步骤并停止派发剩余步骤，不自动重试；非主并行会话运行中「立即发送」退回入队，队列在非主会话先结束 / 整组结束 / 闸门继续 / 工作流结束时归并到主会话并按需派发（闸门等待时停止也会派发空闲未暂停队列）；只合并连续同组步骤（单步组 / 非连续组 / 不同组名顺序执行）。
- **审批卡片**：内联在对话流与 Composer 之间（整块最高 220px，超出在卡片队列内滚动），卡片标题 / 命令 / 文件标签 / diff / 选项按钮与队列提示都保留原有审批语义（选项、作用域与排队行为不变）；风险徽标是按命令文本的启发式分级（18 条规则：递归删除、强制删除、硬重置、强制推送、带租约强制推送、清理未跟踪文件、丢弃本地更改、sudo、递归改权限、放宽权限、递归改所有者、远程脚本执行、磁盘写入、磁盘格式化、电源操作、fork 炸弹、终止进程、删除分支），命中多条取最高等级并按等级从高到低排序，未识别的命令按「安全」处理，徽标本身不阻止执行、也不等同于沙箱或权限判定；diff 只做整行着色（没有行内字符级高亮），单份 diff 最多渲染 28 行 diff 内容（另加 1 行文件头），其余折叠为「…（还有 N 行）」，不展开全文；文件标签只做展示（点击不打开文件），空路径与重复路径会被忽略。
- **提示词队列**：回合运行中（`Running` / `WaitingApproval`）按 Enter 会把消息连同附件入队（清空输入、不产生幻影用户消息），Composer 上方显示排队卡片（`排队 · N 条`、单条删除、清空）；运行中、队列未暂停且引擎可用时，不带附件的条目行尾可点「立即引导」作为 `SteerPrompt` 插进当前回合（同会话一次只允许一条在途；`Delivered` / `Queued` 后从本地队列摘掉，`NotRunning` / 失败保留队列，详见上文）；正常回合结束（`Status Idle`）自动发送队首，Stop 或回合出错后队列暂停并给出「继续发送」，派发失败会把消息放回队首并重新暂停。队列持久化到 SQLite `queued_prompts`（迁移 V8：`position` 顺序、`files_json` / `images_json` 附件、每会话 `paused`，`session_id` 外键 `ON DELETE CASCADE`），入队 / 出队 / 删除 / 暂停 / 恢复 / 清空都整队写回；重启或切到会话时懒恢复一次（保持顺序、附件与暂停态），暂停队列不会自动发送，未暂停队列等历史加载完成且会话空闲 / 非出错 / 引擎可用才派发队首；`prune_empty_sessions` 会保留仍有排队消息的会话，撤销删除会话时保留库中排队行并在重新选中时恢复。发送键（首页与对话页）长按 450ms 打开「立即发送 / 排队」菜单（空闲选「排队」进入暂停态队列并展示「继续发送」）。引擎侧（`crates/melody-engine/src/engine.rs`）仍保留握手窗口的 FIFO 待发队列，回合运行中再提交会被引擎以 Notice 拒绝。
- **Bot**：Bot 页可绑定 Agent 预设与开场提示词并启动会话；侧栏 Bot 分组可新建 / 重命名 / 删除（无二次确认，Bot 回到未分组）/ 折叠 / 把 Bot 移入或移出分组，分组弹层打开即聚焦名称输入框（重命名全选当前名称）、`Enter` 提交、`Esc` / 遮罩关闭，上限 100 组、名称 ≤ 100 字符、id ≤ 128 字符（分组名允许重复，id 自动分配 `group-N`，不提供拖拽排序，配置层 `reset_bot_groups` 暂无界面入口）；没有 Bot 时只显示 22px 单行空态 `kettu-bot-empty`（「还没有 Bot」+ 行内「新增 Bot」与新建分组图标按钮，分组收起时禁用）；定时任务可绑定 Bot（到期改用该 Bot 的预设，并把开场提示词放在任务提示词之前；Bot 缺失时回退任务自身设置并提示），Bot 没有独立运行时 / 定时触发（定时触发由定时任务页承担）。
- **用量**：只展示本地 `token_usage` 表的真实统计（UTC 日桶 / UTC 自然月），不展示厂商套餐额度、余额或跨设备汇总；表为空时显示空状态；侧栏徽标只显示累计 token 总量。最近 7 天柱状图固定 7 列、不提供悬浮明细或按模型拆分；月度预算只是本机可视化上限（1 ~ 1 万亿 token），不拦截请求、不做告警，也不代表厂商配额。
- **产物 / 定时任务**：产物是活动工作区最近修改的文件列表（最多 50 条），点击可预览文本 / Markdown / 代码（上限 256 KiB，超出截断）、CSV / TSV 表格（最多 200 数据行 / 40 列，超出如实标注）与 `png` / `jpg` / `webp` / `gif` 图片（上限 8 MiB，校验文件头；支持 Fit / 100% / 25%–400% 九个有限档位）；Markdown 大纲只识别 ATX 标题（不含 Setext），HTML 只作移除控制字符后的惰性源码展示（不执行脚本、不加载资源、不做浏览器渲染）；文本 / Markdown / 代码预览支持查找条（大小写不敏感、非重叠、最多统计 2000 命中、截断 / 封顶说明、`Enter` / `Shift+Enter` 首尾回绕、无结果提示，无正则 / 全词 / 大小写开关，无全局快捷键，CSV / TSV / HTML / 图片不参与）、代码 / 文本真实行号与 1200 行渲染窗口、Markdown 正文内联高亮查找命中（普通 / 当前两档底色，分块渲染并滚到当前命中所在块，大纲点击跳到对应标题块；仅覆盖已读取的 256 KiB 前缀、跨块命中按块裁剪）与复制当前预览全文（截断时只复制前 256 KiB 并如实说明）；二进制 / 超大图片 / 读取失败给出说明，不支持编辑，也不支持 PDF / Office / 视频预览。定时任务的每日计划支持固定时区偏移（缺省 UTC，表单留空取保存时本机偏移，不随夏令时变化），一次性与间隔任务不受影响；可绑定本地 Bot（`bot_name` 可选、旧 JSON 兼容、去空白并截断 120 字符；到期用 Bot 的 Agent 预设并把开场提示词放在任务提示词之前，Bot 缺失时回退任务自身设置并提示）；错过 2 次及以上记为「补跑」且每次 tick 只补跑一次（错过 1 次仍为定时，成功后从当前时间重算下次运行），调度器只在应用运行时每 30 秒检查一次（没有后台常驻）；到期任务会新开并激活一个会话；暂停与启用相互独立，一次性任务成功启动一次后自动停用、启动失败时保持启用等下一 tick 重试；运行历史只记录调度层的启动结果（不跟踪回合内容或输出），每个任务最多保留 20 条、任务行显示最近 5 条。
- **分叉 / 交接 / Worktree**：消息块悬停「分叉」只复制本地数据库历史（历史最多取最近 500 条，实时块另加锚点后的实时消息；不继承 Agent 侧会话 id，未落库的实时块提示稍后再分叉）；主顶栏「会话操作」菜单的「原生分叉」项走 Agent `session/fork`（不支持时由引擎降级为复制历史后加载或新会话 + 摘要种子），只在会话已保存、空闲、引擎可用且无在途分叉时允许，成功后只提示方法与新会话 id、不自动切换到新会话；交接只带最近 24 条用户 / 助手正文（单条 ≤ 4,000 字符，不含工具卡与思考），在新会话里作为首条提示词发送；Worktree 要求当前工作区是 Git 仓库且引擎可用，创建后注册为新工作区并开草稿会话，没有删除 / 清理界面。
- **运行中插话 / 原生分叉**：引擎与 ACP 层已实现 `SteerPrompt` / `ForkSession` 及三级分叉降级与并发保护；工作台入口为主顶栏「会话操作」菜单的「原生分叉」项与排队卡片的「立即引导」——原生分叉只在会话已保存（非草稿）、空闲（非运行中 / 等待审批）、引擎可用且无在途分叉时可用，成功后不自动打开新分叉会话，且入口固定不带 `external_path` / `seed`；「立即引导」只在运行中 / 等待审批、队列未暂停、引擎可用且该条不带附件时出现，同会话一次一条在途，`Delivered` / `Queued` 后从本地队列摘掉、`NotRunning` / 失败保留队列；运行中插话是否真正投递给模型取决于 Agent 是否支持并发 prompt（不支持时引擎排队）；Composer 仍没有独立的运行中插话按钮。
- **MCP 服务器**：设置页可增删改与启停 stdio / http / sse 服务器（最多 64 个，`melody` 名称保留给插件桥），启用的条目随新会话注入 `session/new`；列表行与编辑器支持「测试连接」探测服务器信息与 `tools/list`（stdio / http / https / 旧版 HTTP+SSE：`sse` 先 GET 打开事件流等 `event: endpoint`，再 POST `initialize` / `notifications/initialized` / `tools/list` 并从 `message` 事件按 id 取回响应，`endpoint` 必须同源；单行 1 MiB / 单事件 2 MiB / 单流 4 MiB 上限，读取线程 8 分块有界通道；`https` 依赖系统 `curl`），探测是一次性只读操作，不注入工具、不保存结果；没有 OAuth 一键授权、JSON 批量导入或凭据管理，改动只对新会话生效。
- **全局消息搜索**：只检索已落库到 `messages` 表的本地消息（未落库实时块与排队提示词搜不到），FTS5 匹配（CJK 逐字 + 短语），不是子串 / 正则 / 全词 / 大小写敏感开关；单次最多展示 50 条命中、无分页，没有按角色 / 会话 / 时间筛选；标题命中也会返回对应消息；打开命中跳到会话而不定位到具体消息气泡；数据库缺失或查询失败给中文错误与「重试」。
- **首次运行引导**：全新安装（`onboarding.completed == Some(false)`）展示三段式覆盖层，旧配置缺字段 / `null` / 空对象一律按已完成处理；只检测 6 个常用预设（`claude-code` / `codex` / `gemini` / `opencode` / `cursor` / `kimi`）在 PATH 上的程序或启动器（`npx` / `uvx` 只证明启动器在、不证明包已下载），不启动或握手 Agent；Esc 返回 / 在欢迎页跳过，Enter 前进 / 在完成页完成，跳过与完成都写 `Some(true)`；没有「重新查看引导」入口；A5/A6 主界面入场未单独实现。
- **子智能体栏（M63）**：只读当前会话在内存中的直接子委托（不跨会话聚合、不递归孙会话），未知 `Delegation.status` 按「运行中」；状态文案为中文 排队中 / 运行中 / 已完成 / 失败 / 已停止 / 已中断，进行中按创建倒序排前、已结束按更新倒序排后；点击行只揭示已存在的子会话（缺失时留在当前会话并显示中文提示，不代建会话）；折叠状态与提示仅在 `ChatState` 内存中，列表最高 168px 内部滚动，没有搜索 / 筛选。
- **消息与代码块复制（M65）**：用户消息、助手回复与 Markdown 围栏代码块可复制真实文本（代码只复制围栏内内容，保留缩进并裁掉首尾空行）；反馈 1.5 秒「已复制」/ 2.5 秒「复制失败」，反馈只在内存中；用户消息用紧凑图标反馈（无浮动文字 pill），助手 / 代码块才有文字；载荷超过 20 万 / 10 万字符按字符截断且界面不单独提示；macOS / Windows 写入后回读校验剪贴板，Linux 跳过回读；M71 起展开后的工具卡入参 / 输出 / 内容也可复制（上限 20 万字符、空白禁用 / 缺失不渲染、反馈同 1.5 秒 / 2.5 秒，见「工具卡片复制（M71）」）。
- **结构化多步提问（M69）**：只处理 ACP `elicitation` 的 `form` 模式（`url` 模式 / 不认识的 schema / 非法配对直接 `decline`，不打开外部页面）；只支持 string oneOf / enum、array、自由文本与 `x` + `x_other` 配对，不支持嵌套对象 / 数字 / 布尔题；题目上限 32、每题选项上限 64、标题 200 / 说明 500 / 表单说明 2000 字符；单会话多张待答卡只显示队首（其余「还有 N 个待回答」），不支持批量提交；提交要求整张表单必答全答且至少有一个可发送字段（引擎侧再兜底：不合法按 `Decline` 回）；未回答卡片只在内存中、重启不恢复；等待提问与等待审批共用 `WaitingApproval` 状态，界面与委派消息用「等待回答」区分。
- **会话交互（选区引用 / 跳到最新 / 外链确认）**：引用只取已加载的用户 / 助手正文、最多 2000 字符；角色按拖动起点与经过块推断（跨角色或不确定标「对话」）；引用块以 `> 引用自…：` 放进提示词，派发失败会还原芯片与附件；「跳到最新」阈值 24px、滚离底部有新内容才显示「新消息」点；外链确认只覆盖助手 Markdown 里可点击链接，仅 `http` / `https` 可打开，其余协议显示已阻止且禁用打开 / 复制，地址展示截断到 64 字符（悬停看完整地址）；`Esc` 依次关闭外链确认 → 待引用条 → 查找条 → Composer 引用芯片。
- **会话大纲与长按发送菜单**：大纲只从当前已加载的对话块生成（用户首行 + 助手 Markdown 标题 / 首个关键块，工具卡 / 通知 / 委派不参与），上限 32 条（标题显示 `32/总数` 并注明截断）；默认收起为左侧 26px 窄轨、可展开为 220px 浮层卡，阅读线 56px 跟踪当前段，点击条目（按钮可键盘激活）滚动到块并收回到窄轨；展开时侧栏宽度（26→220px）与正文左内边距（46→240px）由同一 `PresenceTransition` 进度插值，正文随侧栏右移不被遮挡；发送键长按固定 450ms，只在有输入时弹「立即发送 / 排队 / 取消」，空闲选「排队」进入暂停态队列需手动点「继续发送」，运行中「立即发送」在不满足直接插话条件（有活动工作流 / 带附件 / 已有在途插话）时退回入队。
- **侧栏导航自定义**：只支持 6 个内置导航项（总览 / 产物 / 定时任务 / 市场 / 用量 / Bot）的显隐与上下移动（无拖拽排序），新建会话行固定首位；配置按稳定 id 存在 `sidebar_nav.nav_order` / `nav_hidden`（未知 / 重复 id 被清理，缺失项按默认顺序补齐，全隐藏保持全隐藏），重新显示按默认相对位置插回；自定义菜单在切换路由或收起侧栏时自动关闭。
- **Agents 设置页**：内置 55 个预设的目录与 PATH 检测（名称 / id / 描述搜索，全部 / 已就绪 / 未找到计数筛选，重新检测，详情展开启动命令 / 参数 / 环境变量 / 检测说明，官网 / 文档复制）；「已就绪」只表示启动程序或 `npx` / `uvx` 启动器可解析，不启动 Agent、不保证包已下载或可握手；不在内置预设里的探测结果单列「其他 Agent」；自定义 Agent 仍用 `id | 显示名 | 命令 参数…` 表单。
- **导入外部 Agent 会话**：右侧面板扫描本机 26 个解析器的历史（单次最多 200 个文件、每条最多 2,000 条消息），支持前 20 条消息只读预览（每条截断到 240 字符）、多选与单次最多 20 个批量导入、已导入项不可勾选与「隐藏已导入」展示筛选；只导入到当前活动工作区并按源文件路径去重，没有全文预览 / 编辑，不能重复导入或增量同步，也不写回源 Agent。
- **两栏分屏**：只支持主窗格 + 紧凑次窗格两栏（不支持 3 栏以上或嵌套分屏）；分屏开关与比例（默认 `0.5`，范围 `0.25..=0.75`，容器够宽时保证两栏各 ≥ 240px）持久化在 `config.json` 的 `workbench.split_open` / `split_ratio`，启动时恢复（关闭分屏保留上次比例），拖拽无动画；支持 `⌘\` / `Ctrl+\` 快捷键、View 菜单与命令面板「切换分屏」；紧凑次窗格从空会话开始、隐藏侧栏、不写回持久化的选中工作区 / 会话、不接管全局引擎命令与窗口焦点，关闭分屏即释放次窗格及其引擎 / 终端；切到非工作台路由时分屏状态保留在内存中。
- **右栏上下文面板**：只提供 `文件 / 代码 / Git / 产物 / 看板 / 终端` 六页；文件 / 产物两页支持按名称 / 相对路径搜索（大小写不敏感，查询 `\` 归一为 `/`）、按名称 / 大小 / 修改时间排序（同键翻转方向、新键回到默认方向、并列按相对路径升序，状态只在内存中）、复制工作区相对路径（统一 `/`）、在系统中显示（后台线程调用平台命令；Windows 复用 `explorer_select_arg` 的 `/select,"<路径>"` 约定）、刷新与行尾省略号操作（文件行另有重命名 / 删除，产物行操作菜单拦截冒泡、整行点击打开代码页）；文件树 / 搜索结果 / 产物分页行按 `FileKind`（Code / Config / Doc / Image / Shell / Other）显示 16px 着色图标徽标，工作区根目录不存在时显示 `FolderX` 友好缺失空态与提示（仅真实 `NotFound` 根目录降级，权限等其他错误保留原始原因，不自动重建目录）；文件搜索只过滤已加载进目录树的目录（根目录与已展开目录），不递归未展开目录，也不是全文内容搜索；产物分页是当前工作区最近文件（最多 50 条，点击在代码页打开，不做产物页预览），搜索 / 排序只作用于这 50 条快照；看板分页读内存会话树（最多 50 条、排除委托子会话、无筛选 / 搜索 / 手动刷新），终端分页只做列表 / 切换 / 新建 / 抽屉开关，紧凑次窗格各自持有独立面板状态。
- **会话行菜单**：提供「置顶 / 取消置顶」、「重命名」、「导出为 Markdown」、「归档」与延迟删除（6 秒内存撤销窗口）；置顶写 `pinned_at` 并让同工作区置顶行排最前、显示图钉，不改 `updated_at`；归档立即写 `archived_at`、从活动树 / 选择 / 派发 / Pickup / 右栏看板移出并以 6 秒撤销条可撤销（到期或点 X 保留归档），侧栏底部「已归档」区默认收起、显示真实数量、展开后只提供「恢复」（归档行不可选中；排序为工作区最近更新在前、同工作区内最近归档在前）；已归档会话对选择 / 派发 / Pickup / 右栏看板与总览看板隐藏（M66 起总览看板快照只读取未归档会话，不再占 50 条上限或计数）；待删会话在窗口内对选择 / 派发 / Pickup / 总览看板隐藏（右栏看板点击待删行会被忽略）；不恢复 Agent 进程，草稿删除不可撤销、草稿不可归档，归档 / 恢复不自动切到恢复后的会话；没有拖拽排序、定位到会话或 fork 菜单项。
- **Agent 预设**：内置 55 个 ACP 预设对齐 Kettu 目录里有明确 ACP 启动命令 / 包的条目，其余 harness 不编造；预设只提供默认启动命令 / 包 / 参数 / 环境变量，不捆绑安装、不保证本机已安装或可握手，可被同 id 自定义 Agent 覆写。
- **会话内查找 / 导出**：查找只作用于当前已加载对话流里的用户 / 助手正文（不含工具卡、思考与通知），大小写不敏感、非重叠子串匹配，无正则 / 全词 / 大小写敏感开关；用户气泡行内高亮，助手块用顶部计数标记与边线 / 底色提示而保留 Markdown 渲染；草稿首页不响应 `⌘F`。导出为 Markdown 快照（落库历史 + 未落库实时块去重），不修改会话、不写回数据库，不含思考 / 附件 / 图片 / 用量或通知 / 委派卡片，只写本机 `~/Downloads`（回退 `<config_root>/exports/`）；同名文件自动加 `-2`、`-3` 后缀不覆盖。
- **命令面板**：33 条内置命令（导航 21 / 外观与视图 9 / 工具与系统 3，含「切换分屏」与「搜索消息」），覆盖 12 个设置子页（含「设置：Agents」）与 5 个 Kettu 原生页面；空查询时显示「最近使用」分组（最多 8 条，持久化在 `config.json` 的 `command_palette.recent_command_ids`，忽略已下线命令与插件动态命令，非空查询不插入最近分组）；没有用户自定义命令或别名编辑。
- **会话看板**：总览页最多读取 50 条会话（排除委托子会话）；M66 起快照按工作区逐个读取 `SessionRepo::list_by_workspace_active`，已归档会话不再出现在总览看板，也不占 50 条上限、不触发截断、不计入状态计数，另只过滤待删会话；支持按标题 / 工作区名 / Agent id 搜索、状态筛选芯片与基于完整快照的真实计数、按最近活动 / 创建时间 / 标题排序、按工作区筛选与清除筛选；搜索 / 筛选 / 排序只作用于已读取的 50 条快照且在内存中持有（重启不保留），状态来自工作台内存实时态与落库快照，只在进入总览页、点「刷新」或停留在总览页的 30 秒 tick 时更新，不是推送；没有批量操作；右栏看板分页读活动内存树（不含已归档会话），同样最多 50 条但仍没有筛选 / 搜索。
- **更新卡**：只反映应用自身更新器状态（单条 `v<版本> 已可安装`），没有多机 / 多插件聚合、详情弹层或撤销。
- **排版设置与对齐（M78–M85）**：`AppearanceSettings.typography` 提供界面 / 回复 / 代码 / 终端四套字体与字号（默认 13 / 15 / 12 / 12，范围 11–18 / 12–22 / 10–18 / 10–20；字体名去空白、非法字符回退继承、截断 100 字符；旧 `font_family` 作为界面字体回退），`FONT_CHOICES` 9 项（含 `Inter` / `Consolas`）；`theme_bridge::Typography` 快照提供 Kettu token（UI 13 / 1.4、prose 15 / thread 14 / 1.65、user 1.55、code 12 / 1.7、small 12、caption 11、heading 16.5、subheading 15、title 22、greeting 28–36、字重 400 / 500 / 600 / 700），`ComponentTheme` 写入界面 13 / 等宽 12，终端表面读取 `TerminalTypography` 全局态（字符宽 0.6 × 字号、行高 1.7 × 字号）；外观页「文字」分组四行（界面 / 回复 / 代码 / 终端）字体下拉 + 字号步进器（±1px 钳制）+ 实时预览。界面排版（侧栏 / 首页 / 原生页面 / 设置页）与对话排版（对话流 / 助手 Markdown / 渲染器）按 Kettu token 对齐并移除 9 / 10 / 10.5 / 11.5px 字号；M83 起设置子页 / 命令面板 / 搜索弹窗 / 首次引导、M84 起右栏上下文面板 / 产物预览 / 工作流蓝图 / 导入面板 / 插件界面 / 壳层浮层与侧栏会话行（13 / 20）、M85 起 Icon Rail 拖拽预览也按 Kettu token 对齐，最终审计 `crates/melody-app/src` 中 `text_xs / text_sm / text_base / text_lg` 与字号 `px(9 / 10 / 10.5 / 11.5)` 均为 0；侧栏与原生页面 / 设置页使用固定 token 常量，首页 Agent 下拉 / 底栏控件与对话 / 终端读取全局排版设置；Markdown 渲染器（插件预览等）使用固定 14px 基准与固定比例；字体名不校验本机是否安装。
- **动效接入范围**：`motion.rs` 的 Kettu 对齐 token 与 parity 原语已接入首页错峰入场 / StarLine / Pickup / 拖放覆盖层 / 焦点脉冲 / 选项胶囊形态 / 模型菜单开合与行错峰 / 排队卡片扇出 / 离开过渡、首次引导覆盖层 320ms 显隐与阶段切换、全局消息搜索弹窗 160ms 显隐、会话内查找条 160ms 显隐、选区待引用条 / 跳到最新 160ms 显隐、会话大纲卡显隐与 M73 侧栏宽度 / 正文留白有限插值、首页 Agent 下拉 `PresenceTransition` 显隐与行错峰、子智能体栏列表显隐（有限过渡，`reduce_motion` 直切）、复制反馈文字有限淡入（`reduce_motion` 直切）、发送键长按菜单 160ms 显隐、导入预览 160ms 淡入、工作流蓝图节点错峰上升与活动节点 650ms 有限脉冲、侧栏滑行填充 / 定位脉冲 / 悬停工具 / 分组折叠滑行与箭头淡入 / 导航自定义菜单显隐 / Bot 分组折叠滑行与分组弹层 160ms 显隐、会话行退出（删除 / 归档共用 150ms 淡出左移 + 180ms 收高）/ 撤销与恢复入场 180ms / 撤销条（删除与归档）淡入、上下文面板分页淡入 / 文件与产物列表过滤排序 150ms 淡入上浮 / 图片缩放淡入、产物预览查找条 160ms 显隐与列表 / 当前命中块滚动、页面入场。仍未接入：模式 / 思考强度菜单（`choice_menu` 仍用 gpui-component `PopupMenu`，开合 morph 由组件自身负责）、侧栏会话行拖拽排序 / 定位到会话、首次引导完成后的主界面入场（Kettu A5/A6）、常驻连接状态点与状态文字微光（按空闲 CPU 0.0% 约束不做循环，仅保留有限脉冲原语）。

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
| 搜索消息（全局） | `⌘⇧F` | `Ctrl+Shift+F` |
| 新建工作台会话 | `⌘⇧N` | `Ctrl+Shift+N` |
| 折叠 / 展开侧边栏 | `⌘B` | `Ctrl+B` |
| 切换工作台双栏分屏 | `⌘\` | `Ctrl+\` |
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
- [20-KETTU-HOME-PARITY-AUDIT.md](./docs/20-KETTU-HOME-PARITY-AUDIT.md) — Kettu 新建会话主页 / 侧栏对标审计（M1 调研）与最终实现状态（M2–M85 范围，仍未落地的差距见 §7.3）

## 开源协议

本项目基于 [MIT License](./LICENSE) 发布。
