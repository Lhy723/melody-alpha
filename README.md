# Melody Alpha

[![CI](https://github.com/Lhy723/melody-alpha/actions/workflows/ci.yml/badge.svg)](https://github.com/Lhy723/melody-alpha/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](./LICENSE)
[![Platform](https://img.shields.io/badge/platform-macOS%20%7C%20Windows-lightgrey.svg)](#快速开始)

基于 **Rust + GPUI Kit (`0.11`)** 构建的本地优先跨平台桌面应用壳层（macOS / Windows），内置 **WASM 沙箱微内核 + Sidecar 原生可信伴生进程** 双运行形态插件平台。

> 仓库：<https://github.com/Lhy723/melody-alpha>　·　CI：[日常双平台工作流](https://github.com/Lhy723/melody-alpha/actions/workflows/ci.yml)（`macos-latest` + `windows-latest`：fmt / clippy / test + 脚本语法守卫）　·　发版：[Release 工作流](https://github.com/Lhy723/melody-alpha/actions/workflows/release.yml)（推 `v*` tag 自动双端打包并发布 GitHub Release）

## 核心特性

- **原生毛玻璃三段式壳层**：固定 `52px` Icon Rail + 可拖拽调宽/折叠的半透明毛玻璃侧边栏 + 不透明圆角主卡片；全窗统一单层蒙层合成，杜绝左右色差断层。
- **Kettu 风格工作台（主页 · 侧栏 · 原生页面）**：草稿会话显示起始页（按时段 / 首次 / 回归 / 周一 / 周五 / 周末轮换的问候语 + StarLine 有限爆开、Agent 胶囊行、输入卡、本机 / 工作区 / 分支底栏、「对话 / 工作流」段控、真实最近会话「继续会话」Pickup、拖放覆盖层，起始位置 `max(56px, 22vh - 8px)`，首页态隐藏会话顶栏与终端条，首条消息发出时播 180ms 离开过渡）；输入卡支持红色「完全访问」警示态与 `Shift+Tab` 模式循环；「工作流」档位在 Composer 与底栏下方显示发起卡（工作流选择器 + 竖版蓝图节点图 + 开始运行）与顺序执行状态机（逐步发送提示词、人工确认闸门暂停 / 继续、停止 / 失败 / 完成进度条），蓝图以左侧编号轨道串起步骤节点、虚线人工确认闸门与终点节点，状态用待执行 / 运行中 / 等待确认 / 已完成 / 失败 / 已取消徽标如实着色；设置中心新增「工作流」页可创建 / 编辑 / 删除工作流、编辑步骤（名称 / 提示词 / Agent 预设 / 人工确认闸门，步骤卡同样走轨道式布局）、恢复内置模板与设为当前；工作台侧栏改为 Kettu 式主导航（新建会话 / 总览 / 产物 / 定时任务 / 市场 / 用量 / Bot）+ 顶栏工具 + 滑行填充 / 定位脉冲 / 悬停工具 + `Bot` / `项目` 可折叠分组（320ms 高度滑行）+ 真实更新卡与账户行，用量行显示本地累计 token 徽标（万 / 亿，零用量隐藏）；总览 / 产物 / 定时任务 / 用量 / Bot 为独立原生路由页（总览含跨工作区会话看板，显示实时状态 / 工作区 / 最近活动并支持快速继续；产物真实扫描活动工作区最近修改的文件，点击可预览文本 / Markdown（带可点击大纲）/ 代码 / CSV·TSV 表格（200 行 / 40 列上限）/ HTML 惰性源码与常见图片（Fit / 100% / 有限档位缩放）；定时任务持久化到 `routines.json`，支持间隔 / 每日（固定时区偏移，默认 UTC）/ 一次性三种计划、暂停与继续、最近运行历史，错过 ≥2 次只补跑一次，并由 30 秒低频调度器到期启动会话；用量读本地 `token_usage` 真实聚合，含最近 7 天每日堆叠柱状图与本机月度预算进度环，Bot 可绑定 Agent 预设与开场提示词并启动会话），市场复用插件中心；右栏上下文面板提供 `文件 / 代码 / Git / 产物 / 看板 / 终端` 六个分页（产物后台扫描最近 50 个文件、看板列跨工作区会话与实时状态、终端切换 / 新建并开关底部抽屉）；工作台侧栏会话行悬停省略号 / 右键提供「重命名」与「删除」，删除先进入 6 秒撤销窗口（行 150ms 淡出左移 + 180ms 收高，底部撤销条可合并多条并撤销或立即删除）；主顶栏提供「交接」下拉、「原生分叉」、在新 Worktree 中新建会话、Harness 管理开关、分屏开关与刷新；两栏分屏在工作台主卡片里并排显示主窗格与紧凑次窗格，6px 分隔条可拖动调比例（见下文「两栏分屏」）；消息块悬停可分叉会话；回合运行中按 Enter 入队并在 Composer 上方显示排队卡片（运行中可对不带附件的条目点「立即引导」插话）；审批卡片按命令风险分级显示中文徽标（递归删除 / 硬重置 / 强制推送 / 远程脚本执行等），文件路径折叠成「文件名 + 省略目录」标签，diff 按新增 / 删除 / 上下文着色并显示增删行数；首页与对话页底部输入框都支持文件拖放附件；工作台顶栏与侧栏提供「导入会话」面板，扫描本机外部 Agent 历史并导入到当前工作区；设置中心新增「MCP 服务器」页，启用的 stdio / http / sse 服务器随 ACP `session/new` 注入新会话。详见下文「Kettu 风格工作台」与 [`docs/20-KETTU-HOME-PARITY-AUDIT.md`](./docs/20-KETTU-HOME-PARITY-AUDIT.md)。
- **本地 Agent 运行时**：`melody-engine` + `agents-acp` 驱动本地 Agent 会话，`agents-acp` 内置 55 个 ACP Agent 预设（27 旧 + 28 新，对齐 Kettu 目录里有明确 ACP 启动命令 / 包的条目）；pi-acp 在 `session/new` / `session/load` 响应里声明的启动横幅原文（`_meta.piAcp.startupInfo`）会在 `agent_message_chunk` 到达时精确丢弃一次，不依赖到达时机，消除首轮 prompt 先于横幅帧发出的竞态；未声明原文的 Agent 保留回合外过滤兜底。引擎启动打开 / 迁移 `workbench.db` 遇到瞬时锁冲突时最多重试 5 次（每次间隔 100ms）并记录启动失败日志，避免引擎线程退出导致 Agent 目录为空。引擎已提供运行中插话（`SteerPrompt`）与原生分叉（`ForkSession`）命令：工作台排队卡片在回合运行中为不带附件的条目提供「立即引导」，主顶栏提供「原生分叉」按钮，结果以对话流中文通知如实回报。
- **纯微内核插件宿主壳层**：Icon Rail 顶部只展示已启用插件（按 `navigation.order` 排序），底部固定保留「插件中心」与「设置」；启动时优先进入排序第一的已启用插件，没有插件（或当前插件被停用）时自动落到「插件中心」。
- **全套中文设置中心（零占位）**：
  - 12 个设置子页：常规、外观（跟随系统 / 浅色 / 深色 / 3 套预设 / 自定义 Hex / 字体 / 毛玻璃透明度 / 减弱动态效果）、对话、Agent、MCP 服务器（stdio / http / sse 服务器的增删改与启停）、工作流（内置模板 / 自定义步骤 / 当前工作流）、通知、布局与标签页（侧栏宽度）、快捷键、关于、配置导入导出、重置与清理。
- **原生桌面体验**：
  - `⌘K` / `Ctrl+K` 全局命令面板（31 条内置高频命令，评分模糊搜索，覆盖 12 个设置子页（含工作流与 MCP 服务器）、5 个 Kettu 原生页面（总览 / 产物 / 定时任务 / 用量 / Bot）、插件中心与已启用插件的动态命令）；
  - 15 条单一真源快捷键（13 条带全局键位 + 2 条仅菜单栏），同步驱动按键绑定、macOS 原生顶部菜单栏与快捷键设置页；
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

- **触发条件**：当前会话是空草稿（已加载、无消息块、无待审批、无错误、未在运行）时，主区显示起始页而不是对话流；此时会话顶栏与终端条一并隐藏，会话有内容后自动恢复。发出的首条消息仍走 `send_prompt` → ACP 引擎，发送那一刻才把草稿会话落库；首条消息发出时先播 180ms 离开过渡（标题上移 8px 淡出、胶囊下移 8px 淡出），过渡结束后再切到对话流，`reduce_motion` 时直接切走。
- **布局**：固定起点列（`padding-top: max(56px, 22vh - 8px)`、`padding-bottom: 32px`，下方 Pickup / 工作流卡变化时标题与输入卡不跳动）——问候语（28px / MEDIUM，按时段 / 首次 / 回归 / 周一 / 周五 / 周末轮换，右侧 StarLine 星标）→ Agent 胶囊行（已安装 Agent 的圆形图标，选中项展开为「图标 + 名字」，切换时宽度 / 底色 / 描边 160ms 插值）→ 输入卡 → 底栏 →「继续会话」Pickup。标题 / 胶囊 / 输入卡 / 底栏按 18ms 错峰入场（问候语与胶囊行 100ms 淡入，输入卡与底栏 220ms `ease_out_quint` 上浮淡入，输入卡带左右内缩近似缩放），换草稿会话才重播。
- **问候语轮换**：时段按本地时间划分（5–11 早上、12–17 下午、18–22 晚上、其余深夜）；从未开过会话显示「你好，我是 Melody」，超过 7 天没开新会话显示「好久不见，Melody」，深夜优先于星期，周一早上 / 周五下午 / 周末各有专用句，其余回落到时段句（「早上好，Melody」等 + 两条时段候选）。同一 `period:moment` 内保持稳定，换时段 / 时刻时重新挑一句并避开上一次给同一 key 看过的句子；本地时区经 `date +%z`（Windows 用 PowerShell `GetUtcOffset`）取偏移，失败回退 UTC；离开过渡期间冻结标题。
- **StarLine**：问候语右侧的星标在进入首页会话时播一轮有限爆开（星标 560ms 过冲弹入、10 个粒子按 18ms 错峰飞散 680ms、光环 620ms 扩散淡出）；`reduce_motion` 时只渲染静态星标。纯装饰，不关联 GitHub 星标操作。
- **输入卡**：84px 高输入框（`@` 提及、`/` 命令与 Enter 发送沿用工作台既有键盘处理）、附件芯片行、工具行：`+` 附件、权限 / 模式菜单（Agent 自报的 `mode` 候选；完全访问模式按钮与菜单项用警示红 + 三角警告图标）、可选思考强度菜单（仅 Agent 上报 `thought_level` 时出现）、模型菜单（长列表带过滤）、圆形 `↑` 发送（空输入灰色、有内容点亮主色）。`Shift+Tab` 在 Agent 自报的模式间循环，跳过完全访问模式（当前就在完全访问时下一步离开它）。输入框重新获得焦点时描边播一轮 650ms 焦点脉冲；模型 / 模式 / 思考强度胶囊选中项变化时各自重播 200ms 淡入上浮（按类别独立，改一个不重播另外两个）；模型菜单开合走 160ms 淡入 / 6px 落位 / 宽度 94%→100% 过渡，菜单项 18ms 错峰入场。
- **底栏**：「本机」胶囊 + 工作区下拉（显示当前工作区，含「添加本地仓库」与工作区切换，切换即新建会话）+ 分支按钮（当前工作区有 Git 分支时显示，点击打开 Git 上下文页）+「对话 / 工作流」段控（滑块 160ms 过渡）。
- **工作流档位**：段控可切到「工作流」，首页在 Composer 与底栏下方显示工作流发起卡：工作流选择器（内置「方案 → 实现 → 审查」「缺陷定位与修复」「文档同步」三条模板，选中项写回 `config.json` 的 `workflows.selected_id`）+ 描述 + 竖版蓝图节点图 +「N 步 · M 个人工确认」+「开始运行」。蓝图用左侧 32px 轨道把节点自上而下串起来：24px 编号圆标 + 双段步骤卡（上段名称与状态徽标，下段 Agent 预设胶囊与提示词摘要），带 `approval_gate` 的步骤后紧跟一个虚线「人工确认」闸门节点（实心小人圆徽，等待确认时用警示色脉冲），最后是终点节点；节点间实线连线带向下箭头，进入闸门的段落改为三段短虚线。顶栏还用叠层图标显示涉及的 Agent（最多 4 个）与人工确认计数。节点随首页代次做 18ms 错峰上升入场；运行态下当前步骤 / 等待确认的闸门边框播一轮 650ms 有限脉冲（播完即停，`reduce_motion` 直切）。换档时标题、输入卡与底栏保持不动，只有发起卡在下方出现 / 收起；蓝图主体最高 320px，超出在卡内滚动，工作流档位整页也可滚动，窗口较矮时底栏档位仍可触达。开始后按步骤顺序把提示词发给当前会话（每步等回合结束再推进）；带 `approval_gate` 的步骤在回合结束后暂停，等用户点「继续」；对话区顶部显示运行进度条（工作流名 + 进度摘要 + 同一份蓝图的运行态 + 继续 / 停止 / 关闭，蓝图主体最高 244px）。停止会取消当前回合并结束整条工作流，引擎报错标记失败，同一时刻只允许一条活动运行；运行期间用户按 Enter 的消息照常入队，不插进步骤之间。工作流定义保存在 `config.json` 的 `workflows.definitions`（内置模板缺失时自动补齐，内置模板不可删除），可在「设置 → 工作流」创建 / 编辑 / 删除 / 恢复内置模板 / 设为当前（设置页的步骤编辑器也用同一套编号轨道与步骤卡，带人工确认的步骤用虚线卡与警示徽标标出）；首页没有内联步骤编辑器；步骤的 `agent_preset` 只在它是该会话的首条提示词（通常是第一步）时生效，后续步骤复用同一会话的 Agent。
- **继续会话（Pickup）**：首页下方列出跨工作区的真实最近会话（按 `updated_at` 倒序、排除当前会话、最多 5 条），每行显示 Agent 图标、标题、真实运行状态（空闲 / 运行中 / 等待审批 / 失败）与项目名，点击恢复该会话；标题行可折叠 / 展开（320ms 高度 + 180ms 内容透明度，折叠到位后卸载行列表），入场为 120ms 延迟后 320ms 淡入并自上方 6px 落位。没有真实会话时不显示。
- **文件拖放**：文件 / 图片可直接拖到首页输入卡、首页任意位置或对话页底部输入框上（悬停高亮）；拖入首页时铺一层「松开以附加文件」覆盖层（淡入）。与 `+` 文件选择器共用同一条附件路径——`png` / `jpg` / `jpeg` / `webp` / `gif` 图片（单张 ≤ 4 MiB）发送时内联为 `PromptPart::Image`，其余文件作为 `PromptPart::ResourceLink` 引用（在工作区内时用相对路径）；目录、超限图片或不可读文件会给出中文原因提示。附件以可移除芯片展示，随消息一起发送。

### 会话操作（分叉 · 交接 · Worktree）

- **分叉会话**：用户消息悬停显示分叉图标、助手消息悬停显示「分叉」，点击后在当前工作区新建会话并复制截至该消息的本地数据库历史（历史最多取最近 500 条，实时块另加锚点后的实时消息；保留正文 / 思考 / 工具卡 / 内联 diff / 用量，换新消息 id；新会话标题加「 · 分叉」，沿用原 Agent / 模型 / 思考强度 / 模式，不继承 Agent 侧会话 id，也不写 `parent_session_id`）。历史块按消息 id 精确截断；实时块按「最后一个已落库历史锚点 + 锚点后的实时消息数」截断，被点的实时块尚未落库时提示「这条消息尚未保存，稍后再分叉」；草稿会话需先发送一条消息再分叉。这是本地数据库历史复制，不是 Agent 原生会话分叉。主顶栏另有「原生分叉」按钮调用 Agent `session/fork`（不支持时由引擎降级并如实提示，见下文「运行中插话与原生分叉」）。
- **交接给另一个 Agent**：对话页顶栏「交接」下拉列出已安装且未禁用的 Agent（当前 Agent 禁用），选择后经与 Bot / 定时任务相同的 `launch_session_with_agent_and_prompt` 路径在活动工作区新建会话、切到目标 Agent 并发送交接提示词；提示词只带最近 24 条用户 / 助手正文（单条最多 4,000 字符，超出截断），不带工具卡与思考；新会话标题加「 · 交接」。没有对话内容或没有活动工作区时按钮禁用。
- **在新 Worktree 中新建会话**：对话页顶栏分支图标按钮要求当前工作区是 Git 仓库（存在 `.git`）且引擎可用；按 `melody/wt-<n>` 分支与 `<仓库目录名>-worktree-<n>` 路径（跳过已占用分支与已存在目录）发送 `GitCmd::CreateWorktree`，等 `GitOutcome::Worktrees` 回来且目录真实存在后注册为新工作区并打开草稿会话；创建中重复点击提示「正在创建 Worktree …，请稍候」，失败在对话流提示原因。没有 Worktree 删除 / 清理界面。

### MCP 服务器

- **设置页**：「设置 → MCP 服务器」（`settings/mcp_page.rs`，侧栏「应用」分组，位于 Agent 与工作流之间）列出已配置的服务器，每行显示名称、传输方式（`stdio` / `http` / `sse`）与启用状态徽标、命令 + 参数或远程地址、稳定 id，以及启用开关、编辑、删除；「添加服务器」打开编辑器，支持名称、传输方式切换（stdio 填启动命令 / 参数 / 环境变量，http 与 sse 填远程地址）与启用开关。参数按 shell 规则分词（支持引号与反斜杠转义，未闭合给出中文错误），环境变量每行 `KEY=VALUE`（`#` 注释与空行忽略）。
- **校验与上限**：名称必填且 ≤ 80 字符，`melody` 保留给插件桥；id 与名称在列表内唯一；stdio 必须有启动命令，http / sse 的 url 必须以 `http://` 或 `https://` 开头；最多 64 个服务器；保存时清理与当前传输方式无关的字段（stdio 清 url，远程清 command / args / env）。配置保存在 `config.json` 的 `mcp_servers`，`AppConfig::normalize` 会丢弃无效条目、按 id 去重并截断到上限。
- **引擎注入**：工作台观察配置变化后经 `EngineCmd::SetMcpServers` 推给引擎；新建 ACP 会话时把启用的服务器转换成 `mcpServers` 条目（stdio 带 command / args / env，http / sse 带 url），与插件桥 `melody` 一起注入 `session/new`。引擎侧跳过保留名 `melody`、校验失败与重名条目（保留第一条）；改动保存后对新会话生效，已打开的会话不受影响。
- **边界**：没有 OAuth 一键授权、连接测试 / 工具列表探测、JSON 批量导入或从其他客户端配置导入；远程服务器只支持 http / sse 地址，不管理凭据；`melody` 名称保留给插件桥。

### 导入外部 Agent 会话

- **入口**：工作台侧栏「会话」标题行与对话页主顶栏各有一个「导入会话」按钮，打开右侧 420px 导入面板（`workbench/import.rs`）；打开时在后台扫描本机外部 Agent 的历史记录（只读，不写源文件），已有扫描在跑时不重复启动。
- **扫描范围**：复用 `agents-acp` 的 26 个本地历史解析器（Claude Code、Codex、Gemini、Qwen、Antigravity、Cline、Roo、Cursor、OpenCode、Aider、Goose、Copilot、Droid、Trae、Zcode、Minimax、Hermes、Pi、Kimi、OpenClaw、Command Code、Kiro、Qoder、Grok、Crush、Amp），单次最多处理 200 个候选文件、每条会话最多保留最近 2,000 条消息；解析失败、空会话与超限文件计入「已跳过」并给出说明，不静默丢数据。
- **面板**：顶部说明与「刷新」；Agent 筛选芯片（「全部 N」+ 每个 Agent 的会话数与展示名，再次点击同一 Agent 回到全部）；会话列表按最近活动倒序，每行显示标题、Agent 胶囊、「已导入」徽标、相对更新时间 / 日期、消息数与源文件路径；底部显示目标工作区（当前活动工作区）与「导入会话」按钮。扫描中 / 扫描失败 / 没有可导入会话各有居中状态与「重新扫描」。
- **导入行为**：单选一条会话后导入到当前活动工作区，写入会话（`agent_id`、标题、`external_path`）与消息（正文、思考、工具调用卡片、时间；缺失时间回退会话更新时间），整批消息在一个事务里落库，消息写入失败会删掉刚建的会话；成功后重载并打开该会话。同一 `external_path` 只允许导入一次，重复导入提示「该会话已导入（标题）」；没有活动工作区或工作台存储不可用时给出中文错误。
- **边界**：单选、无消息预览 / 编辑；只导入到当前活动工作区；按源文件路径去重，不能重复导入或增量同步；不写回源 Agent，也不继承源 Agent 的会话 id（导入后是本地数据库历史）。

### 运行中插话与原生分叉

- **引擎命令**：`EngineCmd::SteerPrompt { session_id, text }` 在回合运行中把一句话送进当前回合；`EngineCmd::ForkSession { session_id, external_path, seed, auto_seed }` 优先调用 ACP `session/fork`，不支持时降级为「复制外部 transcript + `session/load`」，再不行降级为「新会话 + 摘要种子」，并通过 `EngineEvent::SteerOutcome` / `ForkOutcome` 回传结果。
- **插话结果**：`SteerResult::Delivered`（Agent 支持并发 prompt，已作为并发 prompt 投递）、`Queued { position }`（Agent 不支持并发 prompt，已排队等当前回合结束后发送）、`NotRunning`（当前没有运行中的回合，调用方应改走普通发送）；空文本、分叉进行中会返回错误。
- **分叉结果**：`ForkResult { session_id, method, seed_prompt }`，`method` 为 `Native`（原生 Fork）/ `LoadedCopy`（复制历史后加载）/ `NewSessionWithSeed`（新会话 + 摘要种子）；分叉只在会话空闲且已连上 ACP 时允许（启动中、回合运行中、已有分叉进行中都会拒绝）；分叉进行中会暂缓新 prompt、拒绝并发分叉与选项修改，完成后源会话摘掉客户端并按原 `acp_session_id` 重新续接，积压的 prompt 再下发。
- **顶栏「原生分叉」按钮**：主顶栏「交接」与「在新 Worktree 中新建会话」之间的 `wb-header-native-fork`（Split 图标，Tooltip「原生分叉（Agent session/fork，不支持时由引擎降级并如实回报）」）；仅当活动会话已保存（非草稿）、引擎可用、当前没有运行中 / 等待审批的回合且没有在途分叉时可用，等待结果期间标签显示「分叉中…」并禁用。点击下发 `EngineCmd::ForkSession { external_path: None, seed: None, auto_seed: false }`；无活动会话、引擎不可用、草稿会话或回合运行中会给出中文提示且不下发命令。结果在当前对话流提示：「已分叉会话（<原生 Fork / 复制历史后加载 / 新会话 + 摘要种子>）· 新会话 <session_id>」（`seed_prompt` 非空时追加「；种子提示词未发送」）、「分叉失败：<原因>（可用消息上的「分叉」复制本地历史）」或「分叉未返回结果」；成功后只提示新会话 id，不自动切换到新会话。消息块悬停的「分叉」仍是本地数据库历史复制，保留为回退入口。
- **排队卡片「立即引导」**：当引擎可用、会话正在运行（`Running` / `WaitingApproval`）、队列未暂停、该会话没有在途插话且该条消息不带附件时，排队卡片行尾显示「立即引导」；点击把该条文本作为 `EngineCmd::SteerPrompt` 下发（同一会话一次只允许一条在途）。`SteerOutcome` 为 `Delivered` / `Queued` 时提示对应结果并从本地队列摘掉该条（避免回合结束被普通派发重复发送）；`NotRunning` 时提示「当前没有运行中的回合，未发送插话」并保留排队项（队列未暂停时立即按原排队行为派发队首）；失败时提示「插话失败：…」并保留排队项。不带附件的条件是因为 `SteerPrompt` 只携带文本，避免静默丢附件。
- **边界**：分叉只在会话空闲时允许（运行中 / 等待审批会拒绝），成功后不自动打开新分叉会话；运行中插话是否真正投递给模型取决于 Agent 是否支持并发 prompt（不支持时由引擎排队，提示「已排队（第 N 位）…」）；队列保存在内存中，重启不保留；Composer 本身仍没有独立的运行中插话按钮，插话入口只在排队卡片上。

### 审批卡片（风险徽标 · 文件标签 · diff）

- **风险分级**：待审批命令交给 `workbench/approval.rs` 的 `classify_command` 分级——`Safe`（安全）/ `Risky`（需注意）/ `Destructive`（高风险）。命中规则时命令块上方出现一条徽标行：等级徽标（三角警告图标 + 中文等级）在前，随后是每条命中规则的中文标签（如「递归删除」「硬重置」「强制推送」「远程脚本执行」）。多条命中取最高等级，高风险排在前面、同等级按命中顺序、同名标签去重；高风险用危险色、需注意用警示色，卡片边框与底色也随等级切换（未命中时保持原来的警示色），未命中的命令不显示徽标行。
- **规则范围（18 条）**：`rm -r/-R/--recursive`（递归删除）、`rm -f`（强制删除）、`git reset --hard`（硬重置）、`git push --force/-f`（强制推送）、`git push --force-with-lease`（带租约）、`git clean -f/-d/-x/-X`（清理未跟踪文件；`-n` / `--dry-run` 与 `-e` / `--exclude` 的模式参数不算）、`git restore` 与路径式 `git checkout`（丢弃本地更改；`git checkout -b` / 切分支不算）、`sudo` / `doas` / `su`（超级用户）、`chmod -R`（递归改权限）、`chmod 777/0777/666`（放宽权限）、`chown -R` / `chgrp -R`（递归改所有者）、`curl | sh` 与 `sh -c "$(curl …)"` / `eval … curl`（远程脚本执行）、`dd of=/dev/…` 与 `>/dev/sd*`（磁盘写入）、`mkfs*`（磁盘格式化）、`shutdown` / `reboot` / `halt` / `poweroff` / `init 0|6`（电源操作）、fork 炸弹、`kill` / `pkill` / `killall`（终止进程）、`git branch -d/-D/--delete` 与 `git push --delete`（删除分支）。
- **命令解析**：按 `&&`、`||`、`;`、`|` 与换行切成多步（引号与反斜杠内的分隔符不切），每步剥掉 `FOO=1` 环境变量赋值与 `sudo` / `doas` / `env` / `command` / `nohup` / `time` 包装（连同它们的选项）后再看真实程序；`git` 会先跳过 `-C <dir>`、`-c k=v`、`--git-dir` 等全局选项再取子命令。所以 `git commit -m "rm -rf build"`、`echo 'sudo is not run here'` 这类引号内文本不会被误报。
- **文件标签**：`path_chips` 把审批请求的路径列表变成「文件名 + 缩短目录」标签：空路径忽略、重复路径只留第一次，根目录下的文件不显示目录，两层以上目录显示为 `…/父目录/子目录`，Windows 反斜杠归一为 `/`。
- **diff 着色**：每份 diff 走 `parse_diff_cached`——任一侧为空且内容本身是统一 diff 时按 `diff --git` / `---` / `+++` / `@@` 解析，否则把新旧文本按行做 LCS 对比（先裁掉公共前后缀；中间段超过 40 万格时改用线性贪心匹配，避免大文件的小改动被标成整文件增删）。渲染时新增行绿色、删除行红色并加浅色底，hunk 头用主色，文件头与 `\ No newline at end of file` 用弱化色，行首保留 `+` / `-` / 空格前缀；标题行显示路径与 `+n` / `−n` 增删计数。单份 diff 最多渲染 28 行 diff 内容（另加 1 行文件头），其余折叠为「…（还有 N 行）」；解析结果缓存 32 条、总字节上限 32 KiB，超过上限直接解析不缓存。
- **边界**：这一层是纯展示（`approval.rs` 不做 IO、不依赖 GPUI，全部可单测），不改变审批选项、作用域或队列；风险分级是命令文本的启发式，不是沙箱、权限判定或执行拦截；diff 只有整行着色，没有行内字符级高亮；文件标签只做展示，点击不打开文件或跳转。

### 两栏分屏

- **入口**：工作台主顶栏（上下文面板开关与终端按钮之间）的 `wb-header-split` 按钮（Split 图标，未分屏时 Tooltip「分屏」、分屏时「关闭分屏」并带选中态）；分屏打开后主窗格在新建对话页也保留主顶栏，开关始终可达。紧凑次窗格顶栏提供 `wb-header-split-close`（X 图标，Tooltip「关闭分屏」），紧凑窗格始终保留主顶栏。分屏状态由壳层 `ShellView` 持有（`workbench_split` / `workbench_secondary` / `split_extent`），没有快捷键与命令面板入口。
- **两栏布局与比例**：只有主窗格 + 紧凑次窗格两栏（`shell/split_pane.rs`）：主窗格按比例占宽（默认 `0.5`），中间 6px 分隔条（`wb-split-divider`，悬停 / 拖拽时主色高亮），次窗格占剩余宽度。比例夹在 `0.25..=0.75`，非有限值回退默认值；容器够宽时进一步保证两栏都不窄于 240px（容器太窄、两个下限冲突时退回 `0.25..=0.75`）。分隔条按下记录起点，按拖拽位移 ÷ 实测容器宽度换算比例，松手（含在窗口外松手）或拖拽失效时结束；拖拽无动画。
- **紧凑次窗格**：`WorkbenchView::new_compact` 构造独立工作台实体，拥有独立的会话 / 引擎 / 终端：从空会话开始（不复制主窗格当前选中的会话，避免两个引擎同时写同一会话）；隐藏侧栏（不渲染工作区 / 会话树）；不接管 `AppState` 的全局引擎命令、不抢窗口焦点、不写回持久化的选中工作区 / 会话。关闭分屏即释放次窗格实体（引擎与终端随之回收），退出应用时也一并关闭次引擎 / 终端。
- **边界**：只支持两栏（主 + 紧凑次窗格），不支持 3 栏以上或嵌套分屏；分屏开关与比例只保存在内存中，不写配置、重启回到关闭与默认 `0.5`，拖拽不引入动画；次窗格是独立工作台状态，不共享主窗格的选中会话或侧栏；分屏只在工作台路由渲染，切到其他路由时分屏状态与次窗格实体保留在内存中，回来仍按原比例显示。

### 侧栏导航与原生页面

- **主导航**：新建会话（显示真实快捷键 `⌘⇧N` / `Ctrl+Shift+N`，打开当前工作区的新草稿会话）、总览、产物、定时任务、市场、用量、Bot；当前路由对应行高亮淡入，换到另一项时播一轮 950ms 定位脉冲；「市场」直接进入插件中心；「用量」行右侧显示本地累计 token 徽标（`format_usage_badge`：小于 1 万显示原数，按一位小数四舍五入后不足 1 亿显示 `万`，否则 `亿`，去掉多余的 `.0`；零用量或读取失败不显示；每 4 个调度 tick 约 2 分钟刷新一次）。
- **滑行填充与悬停工具**：导航行、Bot 子行与底部账户行各由一条共享填充托管——指针移到哪一行就滑到哪（180ms `ease_out_expo`），首次出现直接落位后淡入，指针落在 2px 行间空隙时填充停在原处，离开容器才在最后一行淡出；悬停当前激活的导航行时滑行填充让位（由激活行自己的填充接管）。行尾工具（新建会话快捷键、Bot 移除按钮）悬停 150ms 渐显、离开立即收起，隐藏期间不可点击。
- **分组**：`Bot` 与 `项目` 两个可折叠分组。折叠 / 展开走 320ms 高度滑行 + 180ms 内容透明度（`FoldTransition`，首次从收起态展开也自 0 滑到实测高度；收起期间内容不可交互，滑完才卸载）；分组标签悬停 120ms 提亮，箭头方向切换 200ms 淡入。`Bot` 分组管理本地 Bot 名称列表（默认 `Bot 1`、`Bot 2` …，删除后新增会复用最小未占用序号）；`项目` 分组复用工作台原生工作区 / 会话树（含其自带的真实空态）。
- **顶栏工具**：折叠 / 展开（`⌘B` / `Ctrl+B`）、后退、前进、图钉（钉住后折叠按钮不收起已展开的侧栏）、搜索（打开 `⌘K` 命令面板）、新建会话。工作台会话顶栏提供 Harness 管理开关（打开 / 收起右侧 380px Harness 面板，持久化 `workbench.harness_panel_open`）、刷新按钮与 M28 起的分屏开关（两栏分屏，见上文）。
- **更新卡与账户行**：底部更新卡只在更新器真实处于「可安装 / 待重启」状态时出现，显示 `v<版本> 已可安装`，「全部更新」打开「设置 → 关于」，关闭状态持久化；账户行显示首字母头像、可配置展示名（默认「星音」）、设备 / 版本按钮（打开「设置 → 关于」）与设置按钮。
- **原生页面**（与工作台共用同一条侧栏）：
  - 总览：已启用插件数、可用 Agent 数、上次选中的工作区 / 活跃会话，以及跨工作区「会话看板」（按最近活动倒序最多 20 条，排除委托子会话；显示实时状态（运行中 / 等待审批 / 空闲 / 失败）、标题、工作区名与相对更新时间，点击在工作台切换并继续；进入页面、点「刷新」与停留在总览页时每 30 秒 tick 重新读取，数据库未创建时为空看板，读取失败给出错误状态）；
  - 产物：真实扫描当前活动工作区里最近修改的文件（按修改时间倒序，最多 50 条；跳过隐藏目录、`.git` / `.tower` / `node_modules` / `target` / `dist` / `build` 与符号链接，最大深度 8、最多访问 20,000 项；显示相对路径 / 大小 / 相对时间，支持刷新；无工作区 / 空工作区 / 根目录不可读分别给出中文空态或错误态）。点击文件打开预览：文本 / Markdown / 代码最多读取 256 KiB（超出只显示前缀并注明截断，Markdown 只读渲染并带可点击 ATX 标题大纲，代码等宽显示），`csv` / `tsv` 解析成真实表格（最多 200 数据行、40 列，超出如实标注），`html` / `htm` 以移除控制字符后的惰性源码展示（不执行脚本、不加载资源），`png` / `jpg` / `jpeg` / `webp` / `gif` 图片最多 8 MiB 并校验文件头（支持 Fit / 100% / 25%–400% 有限档位缩放），未知扩展名先嗅探前缀（含 NUL 或非法 UTF-8 按二进制处理）；二进制、超大图片、读取失败或签名不符给出中文说明；预览页有「返回列表」「关闭」与刷新（刷新时文件仍在列表里就重读，否则关闭预览）。这是工作区最近文件列表，不是 Kettu 的产物存储，也不支持编辑；
  - 定时任务：本地持久化到 `<config_root>/routines.json`（原子写盘），支持新增 / 编辑 / 启用停用 / 暂停继续 / 删除：间隔 5–720 分钟、每日 `HH:MM`（可填固定时区偏移，表单留空 = 本机当前偏移，存储缺省 UTC，不随夏令时变化）或一次性 `YYYY-MM-DD HH:MM`（UTC），可绑定 Agent 预设；暂停与启用相互独立（暂停的任务不再到期，也不会显示下一次运行时间），一次性任务到点运行一次后自动停用并标记「已完成」。每行显示状态（已启用 / 已暂停 / 已停用 / 已完成）、计划（含时区偏移）、下次运行 / 上次运行（按任务自身偏移显示）、提示词摘要与运行记录（最近 5 条成功 / 失败及「定时 / 补跑」触发方式，注明总数与「仅记录调度启动结果」）。壳层每 30 秒检查一次到期任务，到期后在活动工作区新开一个会话（该会话成为当前活动会话），按任务绑定的 Agent 发送提示词并记录 `last_run_ms` 与运行历史；错过 2 次及以上记为「补跑」且每次 tick 只补跑一次、成功后从当前时间重算下次运行，启动失败写入失败原因但不推进 `last_run_ms`（下一 tick 仍按原触发方式重试），写盘失败保留内存运行时间避免重复触发；
  - 用量：读取本地 SQLite `token_usage` 表（`TokenUsageRepo`）的真实聚合——今日 / 最近 7 天 / 累计的输入、输出、缓存读、缓存写与合计，最近 7 天按 Agent / 模型的前 5 榜单；另显示最近 7 天逐日堆叠柱状图（输入 / 输出 / 缓存，缺失日期补零仍占真实 UTC 日期）与本机月度预算卡（`config.json` 的 `usage.monthly_token_budget`，进度环按 75% / 100% 变色，给出已用 / 剩余 / 超出文案，可保存或清除）；空表给中文空状态，读取失败给错误状态与「重新读取」，支持手动刷新；按 UTC 日桶 / UTC 自然月聚合，不展示估算数字或厂商套餐额度；侧栏用量行徽标读同一份本地累计 token（`TokenUsageRepo::summary`）；
  - Bot：本地 Bot 列表，每个 Bot 可绑定一个 Agent 预设（来自本地 Agent 目录，默认 `claude-code`）并填写开场提示词（最多 20,000 字符，保存在 `sidebar_nav.bot_starter_prompts`）；「开始会话」把 Composer 的 Agent 切到该预设、在活动工作区新开草稿会话并自动发送开场提示词（提示词为空时只开新会话；没有活动工作区或引擎不可用时按钮禁用并说明）。
- 侧栏偏好（钉住、更新卡关闭、展示名、分组展开、Bot 列表、Bot → Agent 预设映射与 Bot 开场提示词）保存在 `config.json` 的 `sidebar_nav`（旧配置自动补齐默认预设）。

### 右栏上下文面板（产物 · 看板 · 终端）

- **分页**：右栏上下文面板提供 `文件 / 代码 / Git / 产物 / 看板 / 终端` 六个分页（`context_panel.rs`），切换时激活项指示条 100ms 淡入、正文 160ms 淡入上浮，`reduce_motion` / 窗口失焦时直切；顶栏上下文面板按钮或 `open_context_tab` 打开面板并持久化 `workbench.context_panel_open`。
- **产物分页**：按当前活动工作区在后台真实扫描最近修改的文件（与产物页同一份 50 条上限与跳过规则，同工作区不重复扫描，点刷新强制重扫）；每行显示文件名、所在目录与大小，点击切到「代码」分页并经 `WorkspaceCmd::ReadFile` 打开文件。加载中 / 扫描错误 / 空工作区有居中提示，截断时底部注明仅展示最近 50 个文件。它不做产物页的文本 / 图片预览，也不编辑。
- **看板分页**：直接读取工作台内存工作区树与实时状态，排除委托子会话，按最近活动倒序最多 20 条；行显示状态色圆点、标题、工作区名与中文状态标签，当前会话高亮，点击 `select_session` 快速切换；头部汇总「N 个会话 · R 运行中 · W 等待审批」。不重新打开 SQLite，也没有筛选 / 搜索 / 手动刷新，随工作台状态刷新。
- **终端分页**：列出工作台已有终端的标题、运行状态点（运行中 / 已退出）与当前激活态，头部提供新建终端与开关底部抽屉按钮，空态提供「新建终端」；点击行设为激活终端、展开并持久化底部抽屉（`workbench.terminal_open`）并聚焦终端；新建终端在工作区目录（无工作区回退 `HOME`）启动 PTY 并展开抽屉。重命名 / 关闭单个终端仍沿用底部终端抽屉。
- **边界**：三个分页只作用于当前活动工作区与当前工作台状态；紧凑分屏次窗格各自持有独立的上下文面板状态。

### 会话行菜单与延迟删除撤销

- **菜单**：工作台侧栏会话行悬停显示省略号按钮，右键菜单与悬停省略号共用同一组条目——有标题时显示标题标签，随后是「重命名」与危险色「删除」；按省略号会截断左键冒泡，不会顺带选中会话。未实现的 pin / fork / archive 等不摆假入口。
- **重命名**：选择「重命名」后该行替换为行内输入框，回车经 `WorkbenchStore::rename_session` 写库；空白标题不覆盖原标题，写库失败也会重读并把输入框拉回真实标题。
- **延迟删除**：草稿会话直接丢弃，不占撤销窗口；已落库会话先记入内存待删集合，侧栏行播 150ms 淡出并左移 12px + 180ms 收高（总 330ms，`reduce_motion` 立即移除，窗口失焦时不播动画、到 330ms 后移除），同时关闭该会话的 Agent 并取消拥有它的活动工作流。窗口内会话仍留在 SQLite 供撤销，但对选择 / 派发 / Pickup / 总览会话看板隐藏（右栏看板直接读内存树，点击待删行会被忽略）。
- **撤销条**：右下角只显示一条提示并合并所有待删会话（单条「已删除会话「标题」」/ 多条「已删除 N 个会话」），提供「撤销」与 X「立即删除」；「撤销」恢复全部待删会话：运行态归零（状态回 `Idle`，清掉旧的流式 / 审批 / 队列 / 插话 / 分叉状态并取消工作流），恢复行重播 180ms 淡入，之后重新发送才会重建 Agent 会话；「立即删除」、6 秒窗口到期或视图销毁 / 应用退出时真正删除 SQLite 行与本地状态。
- **边界**：撤销窗口固定 6 秒且只在内存中，不恢复 Agent 进程；草稿删除不可撤销；窗口内重复删除同一会话忽略，过期定时器不会误删已撤销或重新删除的会话。

### 用量洞察（7 日柱状图 · 月度预算环）

- **7 日柱状图**：以 `token_usage` 表的 UTC 日桶补齐最近 7 天（老 → 新、含今天，缺失日期为零柱但保留真实日期），每天一根堆叠柱按输入 / 输出 / 缓存读 + 缓存写着色，柱高相对 7 天最大值（最大 116px，非零最小 4px）；柱上显示紧凑合计，柱下显示 `MM-DD` 且今天高亮标「今天」；整段 7 天为零时给出明确提示。空表时页面显示空状态与预算卡，不画柱状图。
- **月度预算**：`config.json` 的 `usage.monthly_token_budget` 保存本机月度 token 预算（合法范围 1 ~ 1 万亿 token，非正数视为未设置、超上限钳制，旧配置无此字段时为未设置）。用量页显示 120px 进度环：按本月 UTC 自然月合计计算，`<75%` 主色、`>=75%` 警示色、`>=100%` 危险色，环中央显示四舍五入百分比或「—」，旁侧文案给出「已用 X / Y（Z%）· 剩余 R」或「已超出 O（Z%）· X / Y」，标题带月份与「本机统计」徽标。
- **输入与校验**：预算输入框允许 `,` / `_` / 空格分隔，留空或「清除预算」清除预算；非正数、超上限与非数字给出中文错误并保留草稿；保存后写回 `config.json`。
- **边界**：仍是本地 `token_usage` 表统计（UTC 日桶 / UTC 自然月），预算只是本机可视化上限，不拦截请求、不做告警弹窗，也不代表任何厂商配额；柱状图不提供悬浮明细或按模型拆分。

### 定时任务时区与补跑

- **每日时区偏移**：每日计划可指定固定 UTC 偏移（`timezone_offset_minutes`，-840..=840，即 UTC-14:00 ~ UTC+14:00；存储值缺省 / 0 为 UTC）；表单时区输入框留空或填「本地」写入表单保存时本机当前偏移，也可填 `UTC` / `UTC+08:00` / `+08:00` / `-5` 等；非法格式给出中文提示；编辑时回填该偏移的展示文本。计划标签与下次 / 上次运行时间、运行历史都按任务自身偏移显示（如「每日 09:00 UTC+08:00」）。偏移是固定值，不跟随夏令时；一次性时间仍按 UTC，间隔任务不受时区影响。
- **补跑**：调度器仍每 30 秒 tick，每个任务每次 tick 最多一次。从上次运行（从未运行则创建时间）到当前已错过的计划次数：间隔任务按间隔、每日任务按偏移墙钟的每日节奏、一次性任务恒为 0。错过 2 次及以上时本次到期记为「补跑」（`CatchUp`），错过 1 次仍记为「定时」（`Scheduled`）；补跑只跑一次，成功后 `last_run_ms` 取当前时间，下一次运行从当前时间重新计算，一次性任务成功后仍自动停用；启动失败记录同样触发方式的失败历史、不推进 `last_run_ms`，下一 tick 仍按补跑重试。运行记录每行显示「定时 / 补跑」标签。
- **边界**：不支持 IANA 时区或夏令时切换（「本地」写入的是保存当时固定偏移）；补跑需要应用处于运行状态（没有后台常驻）；历史仍只记录调度层启动结果，不跟踪回合内容 / 输出 / token。

### 产物预览扩展（表格 · 大纲 · 图片缩放 · HTML 源码）

- **CSV / TSV 表格**：`csv` / `tsv` 解析成真实表格（支持 RFC 4180 风格引号、双写引号、引号内换行、CRLF 与 BOM 去除，末尾换行不会多出一行）：首行作表头，最多展示 200 数据行与 40 列（数据行不含表头；列在补齐前先按 40 列截断，避免超宽表撑爆内存）；不整齐的行按展示列数补齐空格并注明；列 / 行被截断时分别注明「表格共 X 列，仅显示前 40 列（已省略 Y 列）」与「仅显示前 200 行数据（共 M 行）」；网格行号列 44px、列宽 168px、行高 28px，单元格截断、外层横向滚动；空文件与仅表头各有说明。
- **Markdown 大纲**：从真实 ATX 标题（`#`–`######`，跳过围栏代码块，按 CommonMark 处理结尾 `#` 闭合序列，标题文本去掉行内标记）生成 232px 大纲列，显示 `H<level>`、按级别缩进与「N 个标题」；正文按标题分段并限制在最高 540px 的滚动区，点击大纲项跳到对应分段。Setext 标题不入大纲（与只读渲染器一致）；没有 ATX 标题时不显示大纲。
- **HTML 惰性源码**：`.html` / `.htm` 以等宽源码展示，明确标注已移除控制字符、不执行脚本、不加载外部资源；不改写标签、不做浏览器渲染。
- **图片缩放**：读取 PNG / JPEG / GIF / WebP 头里的真实宽高（损坏头部回退为尺寸未知，仅支持「适应」并禁用缩放按钮）；工具栏提供「− / 百分比 / ＋ / 适应 / 100%」与尺寸文案，缩放档位固定为 25% / 50% / 75% / 100% / 125% / 150% / 200% / 300% / 400%，两端钳制。默认「适应」（Fit）按真实 420px 舞台减去 12px 内边距与 1px 边框计算比例（首帧未布局时宽度兜底 720px），小图可放大超过 100%；从 Fit 步进时以当前显示的 fit 比例为基准跳到相邻有限档位（不跳档），fit 超出所有档位时保持 Fit；「100%」进入原始像素尺寸。缩放后的图片在可横向 / 纵向滚动的舞台内显示，缩放切换在开启动效时播 150ms 淡入（`reduce_motion` 直切）；切换文件时缩放重置为 Fit 并回到顶部。
- **边界**：CSV / TSV、Markdown 与 HTML 同样先受 256 KiB 文本读取上限约束；表格不提供排序 / 筛选 / 展开全部行列；图片缩放不持久化、不提供拖拽平移 / 旋转 / 编辑；仍不支持 PDF / Office / 视频预览。

### 已知边界

- **工作流**：已接入顺序执行与人工确认闸门；工作流定义保存在 `config.json` 的 `workflows.definitions`，可在「设置 → 工作流」创建 / 编辑 / 删除 / 恢复内置模板 / 设为当前（首页没有内联步骤编辑器；命令面板已提供「设置：工作流」入口）；首页发起卡与对话区进度条都画同一份只读蓝图（步骤卡 / 闸门 / 终点节点），蓝图本身不能编辑、拖动或点击步骤，确认闸门只有进度条上的「继续」按钮（蓝图里没有独立按钮）；蓝图主体最高 320px（进度条 244px），超出在卡内滚动；步骤的 `agent_preset` 只在首条提示词（通常第一步）生效；同一时刻只允许一条活动运行，运行状态保存在内存中（重启不保留）；运行期间用户消息入队。
- **审批卡片**：内联在对话流与 Composer 之间（整块最高 220px，超出在卡片队列内滚动），卡片标题 / 命令 / 文件标签 / diff / 选项按钮与队列提示都保留原有审批语义（选项、作用域与排队行为不变）；风险徽标是按命令文本的启发式分级（18 条规则：递归删除、强制删除、硬重置、强制推送、带租约强制推送、清理未跟踪文件、丢弃本地更改、sudo、递归改权限、放宽权限、递归改所有者、远程脚本执行、磁盘写入、磁盘格式化、电源操作、fork 炸弹、终止进程、删除分支），命中多条取最高等级并按等级从高到低排序，未识别的命令按「安全」处理，徽标本身不阻止执行、也不等同于沙箱或权限判定；diff 只做整行着色（没有行内字符级高亮），单份 diff 最多渲染 28 行 diff 内容（另加 1 行文件头），其余折叠为「…（还有 N 行）」，不展开全文；文件标签只做展示（点击不打开文件），空路径与重复路径会被忽略。
- **提示词队列**：回合运行中（`Running` / `WaitingApproval`）按 Enter 会把消息连同附件入队（清空输入、不产生幻影用户消息），Composer 上方显示排队卡片（`排队 · N 条`、单条删除、清空）；运行中、队列未暂停且引擎可用时，不带附件的条目行尾可点「立即引导」作为 `SteerPrompt` 插进当前回合（同会话一次只允许一条在途；`Delivered` / `Queued` 后从本地队列摘掉，`NotRunning` / 失败保留队列，详见上文）；正常回合结束（`Status Idle`）自动发送队首，Stop 或回合出错后队列暂停并给出「继续发送」，派发失败会把消息放回队首并重新暂停。队列按会话保存在内存中，重启不保留；没有 Kettu 的发送键长按 450ms「立即发送 / 排队」菜单。引擎侧（`crates/melody-engine/src/engine.rs`）仍保留握手窗口的 FIFO 待发队列，回合运行中再提交会被引擎以 Notice 拒绝。
- **Bot**：Bot 页可绑定 Agent 预设与开场提示词并启动新会话；侧栏 Bot 分组仍只做名称增删；Bot 没有独立运行时 / 定时触发（定时触发由定时任务页承担）。
- **用量**：只展示本地 `token_usage` 表的真实统计（UTC 日桶 / UTC 自然月），不展示厂商套餐额度、余额或跨设备汇总；表为空时显示空状态；侧栏徽标只显示累计 token 总量。最近 7 天柱状图固定 7 列、不提供悬浮明细或按模型拆分；月度预算只是本机可视化上限（1 ~ 1 万亿 token），不拦截请求、不做告警，也不代表厂商配额。
- **产物 / 定时任务**：产物是活动工作区最近修改的文件列表（最多 50 条），点击可预览文本 / Markdown / 代码（上限 256 KiB，超出截断）、CSV / TSV 表格（最多 200 数据行 / 40 列，超出如实标注）与 `png` / `jpg` / `webp` / `gif` 图片（上限 8 MiB，校验文件头；支持 Fit / 100% / 25%–400% 九个有限档位）；Markdown 大纲只识别 ATX 标题（不含 Setext），HTML 只作移除控制字符后的惰性源码展示（不执行脚本、不加载资源、不做浏览器渲染）；二进制 / 超大图片 / 读取失败给出说明，不支持编辑，也不支持 PDF / Office / 视频预览。定时任务的每日计划支持固定时区偏移（缺省 UTC，表单留空取保存时本机偏移，不随夏令时变化），一次性与间隔任务不受影响；错过 2 次及以上记为「补跑」且每次 tick 只补跑一次（错过 1 次仍为定时，成功后从当前时间重算下次运行），调度器只在应用运行时每 30 秒检查一次（没有后台常驻）；到期任务会新开并激活一个会话；暂停与启用相互独立，一次性任务成功启动一次后自动停用、启动失败时保持启用等下一 tick 重试；运行历史只记录调度层的启动结果（不跟踪回合内容或输出），每个任务最多保留 20 条、任务行显示最近 5 条。
- **分叉 / 交接 / Worktree**：消息块悬停「分叉」只复制本地数据库历史（历史最多取最近 500 条，实时块另加锚点后的实时消息；不继承 Agent 侧会话 id，未落库的实时块提示稍后再分叉）；主顶栏「原生分叉」按钮走 Agent `session/fork`（不支持时由引擎降级为复制历史后加载或新会话 + 摘要种子），只在会话已保存、空闲、引擎可用且无在途分叉时允许，成功后只提示方法与新会话 id、不自动切换到新会话；交接只带最近 24 条用户 / 助手正文（单条 ≤ 4,000 字符，不含工具卡与思考），在新会话里作为首条提示词发送；Worktree 要求当前工作区是 Git 仓库且引擎可用，创建后注册为新工作区并开草稿会话，没有删除 / 清理界面。
- **运行中插话 / 原生分叉**：引擎与 ACP 层已实现 `SteerPrompt` / `ForkSession` 及三级分叉降级与并发保护；工作台入口为主顶栏「原生分叉」按钮与排队卡片的「立即引导」——原生分叉只在会话已保存（非草稿）、空闲（非运行中 / 等待审批）、引擎可用且无在途分叉时可用，成功后不自动打开新分叉会话，且入口固定不带 `external_path` / `seed`；「立即引导」只在运行中 / 等待审批、队列未暂停、引擎可用且该条不带附件时出现，同会话一次一条在途，`Delivered` / `Queued` 后从本地队列摘掉、`NotRunning` / 失败保留队列；运行中插话是否真正投递给模型取决于 Agent 是否支持并发 prompt（不支持时引擎排队）；Composer 仍没有独立的运行中插话按钮。
- **MCP 服务器**：设置页可增删改与启停 stdio / http / sse 服务器（最多 64 个，`melody` 名称保留给插件桥），启用的条目随新会话注入 `session/new`；没有 OAuth 一键授权、连接测试 / 工具探测、JSON 批量导入或凭据管理，改动只对新会话生效。
- **导入外部 Agent 会话**：右侧面板扫描本机 26 个解析器的历史（单次最多 200 个文件、每条最多 2,000 条消息），单选导入到当前活动工作区并按源文件路径去重；没有消息预览 / 编辑、多选或批量导入，不能重复导入或增量同步，也不写回源 Agent。
- **两栏分屏**：只支持主窗格 + 紧凑次窗格两栏（不支持 3 栏以上或嵌套分屏）；分屏开关与比例（默认 `0.5`，范围 `0.25..=0.75`，容器够宽时保证两栏各 ≥ 240px）只保存在内存中，不写配置、重启不保留，拖拽无动画；紧凑次窗格从空会话开始、隐藏侧栏、不写回持久化的选中工作区 / 会话、不接管全局引擎命令与窗口焦点，关闭分屏即释放次窗格及其引擎 / 终端；切到非工作台路由时分屏状态保留在内存中；没有快捷键或命令面板入口。
- **右栏上下文面板**：只提供 `文件 / 代码 / Git / 产物 / 看板 / 终端` 六页；产物分页是当前工作区最近文件（最多 50 条，点击在代码页打开，不做产物页预览），看板分页读内存会话树（最多 20 条、排除委托子会话、无筛选 / 搜索 / 手动刷新），终端分页只做列表 / 切换 / 新建 / 抽屉开关，紧凑次窗格各自持有独立面板状态。
- **会话行菜单**：只提供重命名与延迟删除（6 秒内存撤销窗口）；不恢复 Agent 进程，草稿删除不可撤销，待删会话在窗口内对选择 / 派发 / Pickup / 总览看板隐藏（右栏看板点击待删行会被忽略）；没有拖拽排序、定位到会话或 pin / fork / archive 菜单项。
- **Agent 预设**：内置 55 个 ACP 预设对齐 Kettu 目录里有明确 ACP 启动命令 / 包的条目，其余 harness 不编造；预设只提供默认启动命令 / 包 / 参数 / 环境变量，不捆绑安装、不保证本机已安装或可握手，可被同 id 自定义 Agent 覆写。
- **命令面板**：31 条内置命令（导航 20 / 外观与视图 8 / 工具与系统 3），覆盖 12 个设置子页与 5 个 Kettu 原生页面；没有用户自定义命令或最近使用列表。
- **会话看板**：总览页最多展示 20 条会话（排除委托子会话），状态来自工作台内存实时态与落库快照，只在进入总览页、点「刷新」或停留在总览页的 30 秒 tick 时更新，不是推送；没有筛选 / 搜索 / 批量操作。
- **更新卡**：只反映应用自身更新器状态（单条 `v<版本> 已可安装`），没有多机 / 多插件聚合、详情弹层或撤销。
- **动效接入范围**：`motion.rs` 的 Kettu 对齐 token 与 parity 原语已接入首页错峰入场 / StarLine / Pickup / 拖放覆盖层 / 焦点脉冲 / 选项胶囊形态 / 模型菜单开合与行错峰 / 排队卡片扇出 / 离开过渡、工作流蓝图节点错峰上升与活动节点 650ms 有限脉冲、侧栏滑行填充 / 定位脉冲 / 悬停工具 / 分组折叠滑行与箭头淡入、会话行退出（150ms 淡出左移 + 180ms 收高）/ 撤销恢复入场 180ms / 撤销条淡入、上下文面板分页淡入与图片缩放淡入、页面入场。仍未接入：模式 / 思考强度菜单（`choice_menu` 仍用 gpui-component `PopupMenu`，开合 morph 由组件自身负责）、侧栏会话行拖拽排序 / 定位到会话、onboarding 入场、常驻连接状态点与状态文字微光（按空闲 CPU 0.0% 约束不做循环，仅保留有限脉冲原语）。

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
- [20-KETTU-HOME-PARITY-AUDIT.md](./docs/20-KETTU-HOME-PARITY-AUDIT.md) — Kettu 新建会话主页 / 侧栏对标审计（M1 调研）与最终实现状态（M2–M39 已合入范围、仍未落地的差距）

## 开源协议

本项目基于 [MIT License](./LICENSE) 发布。
