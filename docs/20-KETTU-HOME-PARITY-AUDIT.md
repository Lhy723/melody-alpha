# Kettu 新建会话主页 / 侧栏对标审计（M1 调研 + 实现状态）

> 基准：用户提供的截图（我方 Workbench 对话页 / Kettu 新建会话主页）与只读参考检出 `/tmp/kettu-ref`。
> 目标：给出 Kettu 主页与侧栏的组件清单、全量动效参数、以及与我方 `melody-app` GPUI 实现的逐项映射。
> 第 0–6 节为 M1 只读调研（只记录调查结论，行号是调研时基线）；第 7 节是最终实现状态（`main` @ `f842ff4`，M2–M55；M54 `984b658` 写作时位于分支 `feat/m54-session-outline-panel-and-long-press`，尚未并入 `main`），只记录已合入 `main`（以及明确标注分支状态）的行为，并列出仍未落地的差距。

## 0. 结论摘要

> 以下为 M1 调研时的结论；最终落地情况见第 7 节。

1. 我方已经有与 Kettu 主页同构的骨架：`ShellView`（Icon Rail + 可调宽侧栏 + 主卡片圆角壳）+ `WorkbenchView::render_new_conversation`（居中品牌字 + Agent 胶囊 + hero Composer + 工作区/分支底栏），对应 GPUI 文件 `crates/melody-app/src/shell/mod.rs`、`crates/melody-app/src/shell/workbench/view.rs:2987`。
2. Kettu 的视觉/交互差异集中在：**侧栏顶部主导航（新建会话 ⌘N / 总览 / 产物 / 定时任务 / 市场 / 用量）**、**底部更新卡片与账户行**、**主页问候语（按时段/首次/回归轮换）**、**Composer 三行结构（输入行 + 权限/模型/发送 + 本机/项目 + 对话/工作流分段）**、以及**一整族可打断的悬停滑行填充与折叠动效**。
3. 动效底座差距：我方 `motion.rs` 统一定义 100/160/210ms 三档与 `ease_out_cubic`，并具备 `InterruptibleTransition` / `PresenceTransition`；Kettu 定义了 60–450ms 共 15 档时长与 5 条贝塞尔曲线。我方 `gpui-component 0.11` 已提供 `animation::cubic_bezier`（`gpui-base-0.11.0/src/animation.rs:14`），可在零新依赖下补齐精确曲线。
4. 我方硬约束：所有动画有限时长、空闲 CPU 0.0%、`reduce_motion` 一键关闭（见 `docs/08-MOTION-SYSTEM-SPEC.md:10-14`、`docs/07-RELEASE-PROFILE-ACCEPTANCE.md`）。Kettu 的 `kettu-host-dot` 常驻闪烁、ASCII 字标常驻循环与之冲突，建议以有限次脉冲或静态态替代。

## 1. 截图中可见的 Kettu 结构（对应源码）

### 1.1 主页（右侧圆角面板）

| 元素 | Kettu 源码 | 行为 / 交互 |
| --- | --- | --- |
| 圆角主面板外壳 + 顶栏右端侧栏开关 | `src/renderer/src/components/affect/shell.css:17-56`、`src/renderer/src/components/affect/app-shell.tsx:864-905` | 主区为单一圆角 sheet；`[data-collapsed]` 时侧栏收成 rail，可 peek |
| 居中问候语 `你好，我是 Kettu`（28px/34px，500，居中） | `src/renderer/src/features/session/new-session.tsx:594-640`、`src/renderer/src/styles/affect/new-session.css:26-41`、`src/renderer/src/components/affect/assistant-home.tsx:746-769` | `WelcomeHeading` 按时段/首次/回归/周一/周五/周末选文案，并在同组候选行中随机且不重复上一句（`src/renderer/src/features/session/new-session/greeting.ts:11-86`；文案 `src/shared/locales/zh-CN/session.json:1346-1364`） |
| 固定纵向起点（非绝对居中） | `src/renderer/src/styles/affect/new-session.css:26-34` | `padding-top: max(56px, calc(22vh - 8px))`、`padding-bottom: 32px`，下方「继续会话」/工作流卡片变化时标题与 Composer 不跳动 |
| 主 Composer 卡片（`ui-as-start__composer.kettu-composer`） | `new-session.tsx:2155-2490`、`src/renderer/src/components/affect/chat-composer.tsx:1740-2110` | 输入行占位「描述一个任务…」；`+` 附件菜单；`⚠ 完全访问` 权限菜单（红色警示态，Shift+Tab 循环）；模型选择器（`Opus 5.6 Max` + 品牌标记 + 下拉）；圆形 `↑` 发送（空输入灰、有内容点亮、长按 450ms 提供「立即发送 / 排队」） |
| Composer 底栏（`ui-as-composer__tray.kettu-tray`） | `src/renderer/src/features/session/composer/start-foot.tsx:29-47`、`src/renderer/src/styles/affect/tray.css:1-162` | `⌘ 本机`（HostMenu）、`📁 选择项目`（ProjectMenu）、分支/Worktree 标签；右侧 `对话 / 工作流` 分段控件（`ui-segc`），按容器宽度分档折叠 |
| 「继续会话」Pickup 卡片 | `new-session.tsx:2829-2900`、`new-session.css:151-260` | 列出未完成/等待中的会话，状态点 + 标签 + 项目名；出现时从上方 -6px/0.98 淡入，隐藏时 `grid-template-rows: 1fr→0fr` 折叠 |
| 主页下方 StarLine / 状态微光 | `new-session.tsx:583-588`、`src/renderer/src/features/github-star/*.css:11-96`、`src/renderer/src/styles/session/replies.css:405-430` | 星标提示浮现/飞入/光环；状态文字 60ms 步进微光 |
| 拖拽文件覆盖层 | `new-session.tsx:580`、`src/renderer/src/features/session/attachments/drop-overlay.tsx` | 拖入文件时覆盖提示 |

### 1.2 侧栏（左侧）

| 元素 | Kettu 源码 | 行为 / 交互 |
| --- | --- | --- |
| 顶栏交通灯 + 侧栏开关 / 前进后退 / 图钉 / 搜索 / 收件箱图标 | `app-shell.tsx:850-905`、顶栏工具 `HeaderTools` | macOS 原生交通灯 + `ui-as-side__head` 工具按钮 |
| 主导航：`新建会话 ⌘N`、`总览`、`产物`、`定时任务`、`市场`、`用量 3.3亿` | `src/renderer/src/features/sidebar/sidebar-nav.tsx:150-396`、`src/shared/sidebar-pages.ts:9-18`、`src/renderer/src/features/sidebar/nav-ends.tsx` | 顺序/显隐可由用户自定义（`sidebar-pages.ts:35-60`）；右侧可带未读徽标、定时任务信号、市场信号、用量数字；`⌘N` 新建会话并高亮当前项 |
| `Bot` 分组与 `项目` 分组 | `src/renderer/src/features/sidebar/app-sidebar.tsx:501-660`、`src/renderer/src/features/sidebar/bot-group.tsx`、`src/renderer/src/features/sidebar/projects-heading.tsx` | 分组可折叠（`fold-glide.ts`）；项目下按会话分组，行尾悬停显示工具按钮；支持拖拽排序、置顶、多选 |
| 空态 `会话会显示在这里。` | `app-sidebar.tsx:524`、`sidebar-nav.tsx`/本地化 | 项目/会话为空时的说明文案 |
| 底部更新卡片（`3 个更新 / Google Antigr… / 全部更新` + 关闭） | `app-sidebar.tsx:2893-2914`、`src/renderer/src/features/updates/fleet-sidebar-card.tsx:90-130` | 跨机器/插件更新聚合卡，点击弹出详情 popover，`全部更新` 进设置 › 更新，关闭可撤销 toast；完成 3.5s 后自动隐藏 |
| 底部账户行（头像 + `星音` + 设备图标 + 齿轮） | `src/renderer/src/styles/affect/sidebar-foot.css:160-200`、`src/renderer/src/features/account/host-switcher.tsx` | 主机切换器、账户头像、远程设备入口、设置入口；连接中状态点闪烁 |

## 2. Kettu 动效 Token 基线

`src/renderer/src/styles/theme.css:517-519,621-653`：

| Token | 值 | Token | 值 |
| --- | --- | --- | --- |
| `--motion-scale` | `1`（减弱动效时 `0`） | `--ease-standard` | `cubic-bezier(0.2, 0.8, 0.2, 1)` |
| `--duration-instant` | `60ms` | `--ease-out-quart` | `cubic-bezier(0.165, 0.84, 0.44, 1)` |
| `--duration-xs` | `120ms` | `--ease-out-quint` | `cubic-bezier(0.22, 1, 0.36, 1)` |
| `--duration-sm` | `140ms` | `--ease-out-expo` | `cubic-bezier(0.16, 1, 0.3, 1)` |
| `--duration-fast` | `150ms` | `--ease-fold` | `cubic-bezier(0.32, 0.72, 0, 1)` |
| `--duration-md` | `160ms` | `--ui-ccc-ease` | `cubic-bezier(0.22, 1, 0.36, 1)`（`chat-composer.tsx:1744`） |
| `--duration-base` | `180ms` | `--ui-ccc-ease-pop` | `cubic-bezier(0.34, 1.5, 0.64, 1)`（`chat-composer.tsx:1745`） |
| `--duration-slow` | `220ms` | `--ui-segc-ease` | `cubic-bezier(0.25, 0.9, 0.3, 1)`（`segmented-control.tsx:451`） |
| `--duration-lg` | `260ms` | `--morph` | `380ms cubic-bezier(0.32, 0.72, 0, 1)` |
| `--duration-open` | `320ms` | `--duration-morph` | `300ms` |
| `--duration-frame-rise` | `200ms` | `--duration-present-step` | `280ms` |
| `--duration-slower` | `450ms` | `--duration-breath` | `2400ms` |

`src/renderer/src/lib/motion.ts:3-45` 的 JS 动效常量：`springs.card = (320, 28, 1)`、`springs.panel = (1200, 80, 0.1)`、`fadeExit = 120ms opacity 0`、`follow = 120ms out-quart`、`glide = 200ms out-quart`、`viewerCard = 280ms out-quint`、`cardIn = 240ms out-quint`、`cardOut = 180ms out-quint`、`cameraGlide = 240ms out-quint`、`openGlide = 320ms out-quint`。

## 3. 全量动效清单（主页 + 侧栏，含时长 / 缓动 / 触发）

| # | 动效 | 触发 | 时长 | 缓动 | 变化量 | 源码 |
| --- | --- | --- | --- | --- | --- | --- |
| A1 | `ui-as-cmd-in`（Pickup 出现、命令面板条目） | 新建页有可继续会话 / 打开命令面板 | `320ms` + `120ms` 延迟 | `ease` | `opacity 0→1`, `translateY(-6px)→0`, `scale(0.98)→1` | `styles/affect/new-session.css:156`；`components/affect/app-shell.tsx:3435-3437` |
| A2 | Pickup 折叠/展开 | Pickup 数据出现/消失 | `180ms`（visibility 延迟 `180ms`） | `--ease-standard` / `ease` | `grid-template-rows 1fr↔0fr`, `margin-top 28px↔0`, `opacity`, `visibility` | `styles/affect/new-session.css:151-190` |
| A3 | 主页 → 对话过渡（leaving） | 发送第一条消息 | `180ms` | `ease` | 标题 `opacity 0, translateY(-8px)`；chips `translateY(+8px)` | `components/affect/assistant-home.tsx:771-773` |
| A4 | `kettu-composer-attention` | 工作流建议点 Edit / 请求聚焦 Composer | `650ms` | `--ease-standard` | 焦点环 box-shadow `0→5px→0` | `styles/affect/composer.css:327-348` |
| A5 | `kettu-arrive-main` | 完成 onboarding 进入主界面 | `480ms` + `80ms` 延迟 | `--ease-out-quint` | `opacity 0→1`, `blur(4px)→0`, `scale(0.955)→1` | `styles/affect/shell.css:39-49` |
| A6 | `kettu-arrive-side` | 同上 | `400ms` + `140ms` 延迟 | `--ease-out-quint` | `opacity 0→1`, `translateX(-14px)→0` | `styles/affect/shell.css:43-56` |
| A7 | `kettu-peek-in` / `kettu-peek-fade` | 收起态侧栏 peek | `200ms` | `--ease-out-quint` | 侧栏浮出淡入/淡出 | `styles/affect/shell.css:336-360` |
| A8 | `ui-ccc-model-in` / `ui-ccc-logo-in` | 权限模式或模型 `[data-morph]` 切换 | `460ms` / `520ms` | `cubic-bezier(0.25, 1, 0.5, 1)` | `opacity 0→1`, `blur(3px)→0`, `translateY(30%)→0`；logo `scale(0.6) rotate(-12deg)→1` | `components/affect/chat-composer.tsx:1861-1862,1892-1893,2085-2086` |
| A9 | Composer 下拉菜单 clip-path morph | 打开/关闭权限、模型、`+` 菜单 | 开 `380ms`；关 `260ms` | `cubic-bezier(0.32, 0.72, 0, 1)`；关 `cubic-bezier(0.4, 0, 0.2, 1)` | `clip-path` 从按钮角展开；子项 `opacity 220ms ease-out +100ms`, `translateY 360ms --ease +60ms`；关闭子项 `opacity 120ms ease-in`, `translateY ±4px` | `components/affect/chat-composer.tsx:1982-2014` |
| A10 | `ui-ccc__menu-fill` 滑行填充 | 菜单内悬停/键盘移动 | `190ms`（transform/height）；`160ms`（opacity） | `cubic-bezier(0.25, 1, 0.3, 1)` / `ease-out` | 单一填充块滑到当前项；reduced motion 仅淡出 | `components/affect/chat-composer.tsx:2040-2042` |
| A11 | `ui-ccc__switch` | 开关切换 | 底 `220ms`；旋钮 `280ms` | `ease` / `--ui-ccc-ease` | `background-color`, `transform` | `components/affect/chat-composer.tsx:2053-2054` |
| A12 | `ui-segc` 分段控件（对话/工作流） | 选中项切换、出现 | `200ms`；hover `90ms` | `cubic-bezier(0.25, 0.9, 0.3, 1)` | track `--ui-segc-min`、option `width`、thumb `left/right`；`scale 120ms`、`opacity 120ms`；`ui-segc-in` 200ms | `components/affect/segmented-control.tsx:451,517,535,567,598` |
| A13 | `ui-ccc__option-check` | 菜单选中项变化 | `160ms`（opacity）/ `260ms`（transform） | `ease-out` / `--ui-ccc-ease-pop` | `opacity 0→1`, `scale(0.6)→1` | `components/affect/chat-composer.tsx:2067` |
| A14 | `ui-ccc__chevron` | 下拉开合 | `220ms` | `--ui-ccc-ease` | `rotate` | `components/affect/chat-composer.tsx:1897` |
| A15 | Composer 按钮/高度/尾组微反馈 | 输入、按钮悬停、状态切换 | `160ms` / `200ms` / `220ms` / `320ms` / `110ms` | `--ui-ccc-ease` / `ease` / `ease-out` | `height 260ms`, `background-color`, `color`, `transform`, 尾组 `opacity+transform`, trace `height` | `components/affect/chat-composer.tsx:1807,1835,1855,1885,1911,1918,1923,1934,1963` |
| A16 | `kettu-queue__card` 排队消息扇出 | 会话运行中输入下一条 | `340ms`（几何）/ `220ms`（opacity）/ `160ms`（子项 +90ms 延迟） | `--ease-out-quint` / `ease` | `transform`, `left/right/height/padding`, `border-radius`, `background-color`, `opacity`; 计数箭头 `rotate(180deg) 300ms` | `styles/affect/composer.css:36-90,239` |
| A17 | `ks-tray-rise` / `ks-tray-in` | Composer 底栏出现 | `200ms` / `180ms` | `--ease-out-quint` | 底栏上浮淡入 | `styles/composer-tray.css:36-55` |
| A18 | `kettu-glide-fill`（侧栏悬停滑行填充） | 指针移动、列表滚动、键盘焦点 | `180ms`（几何）/ `160ms`（opacity） | `--ease-out-expo` / `ease-out` | 单个绝对定位填充块 `transform/width/height/border-radius` 滑向当前行；触屏或 reduced motion 关闭滑行 | `styles/affect/sidebar.css:862-884`；`features/sidebar/sidebar-glide.ts:1-77`；`lib/glide-fill.ts:64-215` |
| A19 | 侧栏分组折叠 `glideFold` | 点击 Bot / 项目 / 主机分组折叠箭头 | 高度 `320ms`；内容 `180ms` | `--ease-fold` / `ease` | `height`, `opacity`；主机区间距 `margin-bottom 320ms --ease-fold` | `styles/affect/sidebar.css:852-857,1092`；`features/sidebar/fold-glide.ts:31-52` |
| A20 | `kettu-reveal-pulse` | 定位到某条会话行（`locate-session`） | `950ms` | `--ease-out-quint` | 覆盖层 `opacity 0→1(18%)→0.9(42%)→0` | `styles/affect/sidebar.css:1230-1248` |
| A21 | `kettu-host-dot` | 远端主机状态 `connecting` | `1.2s`，`steps(18, end)`，无限循环 | 阶跃（15fps 节流） | `opacity 0.35 @ 50%` | `styles/affect/sidebar-foot.css:163-167` |
| A22 | 会话行入场 `rowVariants.shown` | Undo 恢复会话 / 行进入 | `180ms` | `--ease-out-quint` | `opacity 0→1`, `y 4→0`, `x→0`, `height→auto`; 隐藏态 `opacity 0, y 4` | `features/sidebar/row-exit.ts:95-101`；`features/sidebar/session-row.tsx:1300-1334` |
| A23 | 会话行退出 `QUIET` / `FADE` / dust / instant | 归档/删除、尘化扫过、仅移动或被筛选 | 淡出/横移 `150ms`；收高 `180ms` 延迟 `150ms`；dust `200ms` 动态延迟；移动 `0ms` | `--ease-out-quint` / `--ease-standard` | `opacity 0`, `x -12`, `height 0`；reduced motion 用 FADE | `features/sidebar/row-exit.ts:52-92` |
| A24 | 侧栏拖拽排序落位 `layout` | 拖放行归位 | `250ms`（reduced motion `0ms`） | `cubic-bezier(0.25, 0.1, 0.25, 1)` | `layout: position` 位移 | `features/split/sidebar-reorder.ts:428-434`；`shared/sidebar-reorder-shift.ts:16` |
| A25 | 行尾工具显隐与按钮悬停 | 悬停/键盘聚焦/菜单打开 | `120ms` | `ease` | `.ui-as-chat-row__tools opacity 0→1`；工具按钮 `bg/color` | `components/affect/app-shell.tsx:3405-3408` |
| A26 | 折叠箭头与分组标签微交互 | 悬停分组标题 | 箭头 `opacity 120ms`, `transform 200ms`；`toggle-all 150ms`；section action `150ms` | `ease` / `--ease-out-quint` | `opacity`, `rotate(90deg)`, `background-color`, `color` | `styles/affect/sidebar.css:263-269,345-350,743-748` |
| A27 | `ui-as-popover-up` / `ui-as-popover` / `ui-as-pop` | 菜单/气泡/徽标弹出 | `160ms` / `220ms` / `220ms` | `--ease-out-quint` | `opacity 0→1`, `scale(0.96)`, `translateY(±4px)`；pop `scale(0.6)→1` | `components/affect/app-shell.tsx:3417,3832,3851,3864,3876,4003-4004` |
| A28 | `ui-as-rise` / `ui-as-toast` | 内容切换 / Toast 生命周期 | `420ms`（`35ms * --i` 错峰）；Toast `2200ms` | `--ease-out-quint` | `translateY(8px)→0`；Toast `translateY(12px) scale(0.96)→0→translateY(6px)` | `components/affect/app-shell.tsx:3995,4002` |
| A29 | `kstar-pop` / `kstar-fly` / `kstar-ring` | 主页 StarLine 出现 | `560ms` / `680ms`（错峰 `--d`）/ `620ms`；退场 `600ms` | `--ease-out-quint` / `cubic-bezier(0.2, 0.7, 0.3, 1)` / `ease` | 缩放浮现、飞入、光环 | `features/github-star/*.css:11-96,134` |
| A30 | `ks-status__glint` | 会话状态文字微光 | `1620ms` 周期 / `60ms` 步进（27 拍） | 离散步进 | 文字扫光进度 `--ks-glint-progress` | `styles/session/replies.css:405-430` |
| A31 | `TurnDots` 入场 | 发送中状态点 | `180ms` | `--duration-base` fade-in | `opacity 0→1` | `features/session/turn-dots.tsx:67` |
| A32 | 减弱动效总开关 | `prefers-reduced-motion` / `[data-motion-none]` / `[data-reduce-motion="always"]` | `0ms` / `1ms` | — | 禁用全部动画与滑行，仅保留静态高亮 | `styles/theme.css:914,920`；`styles/motion-none.css:1-16`；`styles/reduce-motion-always.css` |

## 4. 与我方 GPUI 组件的映射

> 本节行号为 M1 调研时的基线；M2–M55 合入后部分代码已迁移（首页在 `shell/workbench/home.rs`、`home_composer.rs`、`home_pickup.rs`、`home_starline.rs`、`home_drop.rs`，首次引导在 `onboarding.rs`，全局消息搜索在 `search_dialog.rs`，选区引用与外链确认模型在 `shell/workbench/selection_quote.rs`、会话大纲与长按发送模型在 `shell/workbench/outline.rs`，回合内查找与 Markdown 导出在 `shell/workbench/find.rs`、`export.rs`，工作流在 `shell/workbench/workflow.rs`，审批卡片展示在 `shell/workbench/approval.rs`，分叉 / 交接 / Worktree 在 `shell/workbench/handoff.rs`，外部会话导入在 `shell/workbench/import.rs`，右栏上下文面板在 `shell/workbench/context_panel.rs`，工作台两栏分屏在 `shell/split_pane.rs`，侧栏在 `shell/sidebar.rs`，导航页在 `shell/pages.rs`，产物预览在 `shell/artifacts_preview.rs`，工作流设置在 `settings/workflows_page.rs`，Agents 设置在 `settings/agents_page.rs`，MCP 服务器设置在 `settings/mcp_page.rs` 与 `mcp_probe.rs`，定时调度在 `shell/routines_scheduler.rs`，定时任务模型在 `melody-core/src/routines.rs`，Agent 预设目录在 `agents-acp/src/registry/mod.rs`，排队消息仓储在 `agents-db/src/repo/queued_prompt.rs`）。

### 4.1 已存在、可直接复用（无需新建基础组件）

| Kettu 元素 / 动效 | 我方组件（文件:行） | 说明 |
| --- | --- | --- |
| 主圆角面板壳、侧栏开合、分割条拖拽 | `ShellView` `crates/melody-app/src/shell/mod.rs:344,1390,1443-1455,1560`；`ShellPalette` | 已有 `DURATION_SPATIAL = 210ms` 的 `InterruptibleTransition` 宽度插值与内容淡出 |
| 侧栏切换 / 路由入场 | `shell/mod.rs:1382-1386,1645-1680`、`crates/melody-app/src/motion.rs:295,396` | `animated_enter` / `animated_fade` + `transition_id` 防重播 |
| Icon Rail / 底部图标栏 | `crates/melody-app/src/shell/icon_rail.rs:169`、`shell/rail_menu.rs` | 支持拖拽排序、固定/取消固定、展开菜单 |
| 顶栏（返回/前进/折叠/标题/操作） | `crates/melody-app/src/shell/titlebar.rs:64`、`shell/workbench/view.rs:2446` | 已有 `WB` 顶栏的状态点、分支徽标、`+`、终端、上下文面板按钮 |
| 侧栏导航视图组件 | `gpui_kit::component::sidebar::{Sidebar, SidebarGroup, SidebarMenuItem}`（`crates/melody-app/src/shell/sidebar.rs:10-13`） | 用于设置/插件侧栏；Workbench 侧栏目前自绘树 `workbench/view.rs:2365-2446` |
| 会话树 / 分组行 / 圆点状态 | `workbench/view.rs:2254` `render_session_row`、`shell/workbench/store.rs:1-30` | SQLite 单一真源（`workbench.db`），已有工作区/会话两级分组与折叠 |
| 居中新建对话页 + 大输入框 | `workbench/view.rs:2987` `render_new_conversation`、`render_composer_inner(..., hero: true)`（`:3964,4097,4555`） | 已有 hero Composer、`+` 附件、模型/模式/思考强度菜单、圆形发送按钮、工作区/分支底栏 |
| 品牌字标动画 | `crates/melody-app/src/shell/workbench/ascii_wordmark.rs:24-33` | 7.4s 一轮 ASCII 写/停/融（与 Kettu 静态问候语定位不同，见下） |
| 可打断动画底座 / 双向显隐 | `motion.rs:109,197,282-420` | `InterruptibleTransition`、`PresenceTransition`、`animated_enter_directional`、`animated_fade_overlay` |
| 通用控件 | `gpui-component 0.11`：`Button`、`Input`/`Textarea`、`PopupMenu`、`Tooltip`、`Badge`、`Avatar`、`Collapsible`、`Tab`、`Dialog`、`Alert`、`Popover`、`Progress`、`Skeleton` | 见 `/Users/lhy/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/gpui-component-0.11.0/src/components/` |
| 精确贝塞尔曲线 | `gpui_kit::component::animation::cubic_bezier`（`gpui-base-0.11.0/src/animation.rs:14`） | 零新依赖即可在 `motion.rs` 定义 Kettu 的 5 条曲线 |
| 更新闭环 | `crates/melody-app/src/settings/about_page.rs:4-8,289`；`services::UpdateController` | 已有检查/下载/重启/更新日志；侧栏卡片形态待新建 |

### 4.2 需要自定义 GPUI 实现

| 项 | 实现要点 |
| --- | --- |
| 侧栏主导航页（新建会话 ⌘N / 总览 / 产物 / 定时任务 / 市场 / 用量） | 新数据模型 + `SidebarGroup`/`SidebarMenuItem` 或自绘行，含徽标、快捷键提示、自定义排序/显隐 |
| 侧栏底部更新卡片 | 读取 `UpdateController` 状态，自绘卡片 + `Popover` 详情 + 关闭/撤销；完成自动隐藏用有限计时 |
| 侧栏账户行与主机切换 | 头像、名称、主机/设备/设置入口；`gpui_kit::avatar` + `Button` |
| 主页问候语（时段/首次/回归 + 随机不重复） | 移植 `greeting.ts` 的 `greetingPeriod` / `greetingMoment` / `pickLine` / `lastStartedAt` 到 Rust；替换或并存于当前 ASCII 字标 |
| 主页固定纵向起点（22vh）与 Pickup 折叠卡 | 在 `render_new_conversation` 中加 `padding_top` 比例计算 + `PresenceTransition` 驱动的列表显隐 |
| Composer 底栏三行结构（本机/项目 + 对话/工作流分段） | 新增 Host/Project 菜单与 `对话/工作流` 分段控件（可用 `Button` 组 + 自绘滑块，对应 A12） |
| 权限模式红色警示态（完全访问）+ Shift+Tab 循环 | 扩展 `choice_menu` / `OptionKind::Mode`，增加 `tone: alert` |
| 悬停滑行填充（A18 / A10） | 自绘单个绝对定位 `Div`，用 `InterruptibleTransition` 插值 `left/top/width/height/radius`，由指针/焦点/滚动事件 `retarget`；命中行隐藏自身 hover 填充 |
| 分组折叠高度滑行（A19） | `fold-glide.ts` 思路 + `PresenceTransition`：`height`/`opacity` 同步，180/320ms |
| 菜单 clip-path morph（A9） | GPUI 无 CSS `clip-path` 过渡，建议以 `PresenceTransition` + `scale/translateY/opacity`（160ms 标准）近似 |
| 模型/权限切换模糊浮现（A8） | `opacity + translateY + scale` 近似（`blur` 不在 GPUI 常规样式中） |
| 会话行退出/入场编排（A22/A23） | `PresenceTransition` + 行高插值；注意空闲 CPU 0.0% 约束，禁止常驻重绘 |
| 拖拽排序落位（A24） | `InterruptibleTransition` 只在排序提交后运行 250ms |
| 定位脉冲（A20） / 焦点环脉冲（A4） | 有限时长 `with_animation` + `transition_id`；`attention` 650ms，`reveal` 950ms |
| 状态微光与连接中点（A21/A30） | 我方规范禁止无限 `.repeat()`；改为有限 1–2 次脉冲或静态指示，需与验收口径确认 |
| StarLine 星标飞入（A29） | 自定义粒子 `Div` + `with_animation`，560/680/620ms，仅一轮不循环 |

### 4.3 与我方现有动效参数的对齐建议

我方 `motion.rs:26-30` 为 `100 / 160 / 210ms` + `ease_out_cubic`；Kettu 主节奏为 `120 / 150 / 180 / 200 / 320ms` + `cubic-bezier(0.2, 0.8, 0.2, 1)` 与 `cubic-bezier(0.22, 1, 0.36, 1)`。建议扩展而非替换：

- `DURATION_MICRO = 100ms`（保留），新增 `DURATION_XS = 120ms`、`DURATION_FAST = 150ms`、`DURATION_OPEN = 320ms`；
- 保留 `DURATION_STANDARD = 160ms`（对齐 `--duration-md`），新增 `DURATION_BASE = 180ms`、`DURATION_FRAME_RISE = 200ms`；`DURATION_SPATIAL = 210ms` 可作为侧栏折叠的中间档，或用 `320ms --ease-fold` 对齐 Kettu 分组折叠；
- 新增 `ease_standard = cubic_bezier(0.2, 0.8, 0.2, 1)`、`ease_out_quint = cubic_bezier(0.22, 1, 0.36, 1)`、`ease_out_expo = cubic_bezier(0.16, 1, 0.3, 1)`、`ease_fold = cubic_bezier(0.32, 0.72, 0, 1)`、`ease_out_quart = cubic_bezier(0.165, 0.84, 0.44, 1)`；
- 统一入口 `reduce_motion` 关闭全部动效（已有 `AppearanceSettings::reduce_motion`）。

以上建议已由 M2（`8aec3b5`，合并 `5722966`）落地到 `motion.rs`，详见 §7.2.1。

## 5. Parity Checklist

> 以下为 M1 调研时列出的差距清单（保持原样以便对照）；每项的最终实现状态见 §7.2.4。

**P0 — 截图可见的一次性对齐**
- [ ] 侧栏顶部主导航 6 项（新建会话 `⌘N`、总览、产物、定时任务、市场、用量数字），含高亮与快捷键
- [ ] `Bot` / `项目` 分组、项目空态文案、会话分组与行尾工具显隐（120ms）
- [ ] 侧栏底部更新提示卡（聚合数字 + 详情 + 全部更新 + 关闭）与账户行（头像 + 用户名 + 设备 + 设置）
- [ ] 主页居中问候语（28/34px，500）与时段/首次/回归文案轮换；起始高度 `max(56px, 22vh - 8px)`
- [ ] Composer 三行结构：输入占位、`+`、红色「完全访问」权限菜单、模型下拉、圆形 `↑` 发送、`本机` + `选择项目`、对话/工作流分段
- [ ] 主页 → 对话 180ms 标题上移淡出过渡；侧栏悬停滑行填充 180ms `--ease-out-expo`
- [ ] 分组折叠 320ms `--ease-fold` + 180ms 内容淡出

**P1 — 交互与动效细节**
- [ ] Pickup「继续会话」列表 + 320ms/-6px/0.98 入场 + `1fr→0fr` 180ms 折叠
- [ ] Composer 下拉菜单 380ms clip-path morph（GPUI 近似）、菜单填充 190ms 滑行、勾选 260ms pop、模型/权限切换 460/520ms 浮现
- [ ] 分段控件 200ms 滑块与宽度过渡；`attention` 650ms 焦点环脉冲
- [ ] 会话行 Undo 恢复 180ms、归档/删除 QUIET 退出 150+180ms、定位脉冲 950ms、拖拽排序 250ms 落位
- [ ] 侧栏顶栏工具（侧栏开关/前进后退/搜索/图钉）与命令面板 `⌘K`

**P2 — 次要/受约束项**
- [ ] 主机连接中状态点闪烁与状态文字微光：受我方「空闲 CPU 0.0%、禁止 `.repeat()`」限制，改为有限次脉冲或静态态
- [ ] StarLine 560/680/620ms 星标飞入、A5/A6 onboarding 入场 480/400ms、A16 排队消息扇出 340ms
- [ ] 跨主机/远端工作区、定时任务、产物、市场、用量的真实数据源（超出 UI 对标范围）

## 6. 调研时待确认问题（及最终决策）

1. 主页品牌区：保留我方 ASCII `Melody α` 动效，还是替换为 Kettu 式纯文字问候语（或二者叠放）？
   - **决策**：首页改为居中问候语「你好，我是 Melody」，首页不再播放 ASCII 字标循环。
2. 侧栏导航的页面（总览/产物/定时任务/市场/用量）是否需要真实功能页面，还是先做可与现有设置/插件中心对接的入口？
   - **决策**：做独立原生路由页（`Overview` / `Artifacts` / `Routines` / `Usage` / `Bot`），与工作台共用同一侧栏；「市场」直接路由到现有插件中心（`PluginHub`）。没有数据源的页面给出明确中文空状态，不塞假统计。
3. 无限循环微动画（A21/A30）与我方空闲 CPU 0.0% 验收红线如何取舍？
   - **决策**：不做常驻循环；`motion.rs` 提供有限一轮的 `pulse_opacity` / `animated_attention_pulse` 供后续状态提示使用。
4. GPUI 无原生 CSS `blur` / `clip-path` 插值，A8/A9 以 `opacity + translate + scale` 近似是否满足预期？
   - **决策**：接受近似；`motion.rs` 以 `animated_popover`（±4px + 淡入）等原语表达。

## 7. 最终实现状态（`main` @ `f842ff4` + M54 分支 `984b658`）

本节只记录已合入 `main` 的行为与代码事实；M2–M55（含 M28 两栏分屏、M30 审批卡风险分级与 diff 着色、M31 定时任务暂停 / 一次性 / 运行历史、M32 工作流蓝图节点图、M34 用量 7 日柱状图与月度预算环、M35 右栏产物 / 看板 / 终端分页、M36 Agent 预设目录对齐 Kettu、M37 会话行菜单与延迟删除撤销、M38 定时任务时区偏移与补跑、M39 产物表格 / Markdown 大纲 / 图片缩放 / HTML 源码、M41 会话内查找条与 Markdown 导出、M42 总览看板搜索 / 状态筛选 / 排序 / 工作区筛选、M43 命令面板最近使用命令、M44 MCP 服务器连接测试与工具探测、M45 外部会话导入预览 / 多选批量 / 已导入筛选、M46 分屏持久化与快捷键 / 菜单 / 命令面板入口、M48 排队消息持久化、M49 全局消息搜索、M50 首次运行引导、M51 选区引用 / 跳到最新 / 外链确认、M52 侧栏导航自定义、M53 Agents 设置页、M54 会话大纲与长按发送菜单、M55 旧版 HTTP+SSE MCP 探测）、侧栏导航行修复、只读数据库迁移竞态修复与引擎启动重试均已合入；其中 M54（`984b658`）写作时仍位于分支 `feat/m54-session-outline-panel-and-long-press`（基线为 M51 合并提交 `c71b0ab`，尚未并入 `main`），本节按该分支代码记录并在 §7.3 保留该状态说明。§7.3 列出仍未落地的差距。

### 7.1 已合入提交

| 提交 | 里程碑 | 主要改动 |
| --- | --- | --- |
| `8aec3b5`（合并 `5722966`，含 WIP `c3be012`） | M2 动效原语 | `crates/melody-app/src/motion.rs` 补齐 Kettu 对齐的时长/缓动 token 与 parity 原语，同步 `docs/08-MOTION-SYSTEM-SPEC.md` |
| `cd944e1`（含 `dd7288a`、`50beb87`，及 WIP `f767572`） | M4 侧栏与原生页面 | `crates/melody-app/src/shell/sidebar.rs`、`shell/pages.rs`、`shell/mod.rs`、`shell/titlebar.rs`、`shell/icon_rail.rs`、`crates/melody-core/src/config.rs` |
| `7ff21e1`（含 `1891d67`、`972a3a1`，及 WIP `b19283c`） | M3 首页 | `crates/melody-app/src/shell/workbench/home.rs`、`home_composer.rs`、`workbench/mod.rs`、`workbench/view.rs` |
| `6dbd8ea` | 侧栏导航行修复 | `workbench_nav_row` 误用纵向 `div` 改为 `h_flex`：图标、标签与快捷键提示同一行，不再上下堆叠重叠 |
| `7ad505a`（合并 `2ce32c2`，含 `fe3393d`） | M5 首页打磨 | `crates/melody-app/src/motion.rs`、`shell/workbench/home.rs`、`home_composer.rs`、`home_pickup.rs`、`home_starline.rs`、`home_drop.rs`、`workbench/view.rs` |
| `3787c9c`（合并 `fdb8cee`，含 `37c6955`、`0fb8994`） | M6 侧栏动效 | `crates/melody-app/src/shell/sidebar.rs` |
| `b2ee920`（合并 `8a70d9e`） | M7 用量 / Bot 真实数据 | `crates/melody-app/src/shell/pages.rs`、`shell/mod.rs`、`crates/melody-core/src/config.rs` |
| `c62637f`（合并 `9160683`） | M10 工作流 | `crates/melody-app/src/shell/workbench/workflow.rs`、`home.rs`、`home_composer.rs`、`view.rs`、`crates/melody-core/src/config.rs` |
| `f564bb7`（合并 `416729a`，含 `891799a`） | M11 产物 / 定时任务 / Bot | `crates/melody-app/src/shell/pages.rs`、`shell/mod.rs`、`crates/melody-core/src/routines.rs`、`lib.rs` |
| `c02b806`（合并 `3b953e5`） | M12 启动横幅竞态修复 | `crates/agents-acp/src/client.rs`、`crates/melody-engine/src/bin/fake_agent.rs` |
| `cecbeb6`（合并 `e6ecb1d`，含 `a8bbeff`） | M13 首页动效细节与顶栏 Harness | `crates/melody-app/src/shell/workbench/home.rs`、`home_composer.rs`、`view.rs` |
| `28e0ca6`（合并 `19e65cd`，含 `6ca56e2`） | M14 Bot 开场提示词 / 定时调度 / 用量徽标 | `crates/melody-app/src/shell/routines_scheduler.rs`、`shell/mod.rs`、`shell/pages.rs`、`shell/sidebar.rs`、`workbench/view.rs`、`crates/melody-core/src/config.rs`、`routines.rs` |
| `4cf9f68` | 只读数据库迁移竞态修复 | `crates/melody-app/src/shell/mod.rs`：`read_usage_badge` / `read_artifacts_snapshot` 的只读打开不再调用 `Db::migrate()`，迁移由 `WorkbenchStore::open` / 引擎线程负责 |
| `eb7684f`（合并 `31d0811`） | M16 工作流设置页 | `crates/melody-app/src/settings/workflows_page.rs`、`settings/mod.rs`、`settings/settings_view.rs`、`crates/melody-core/src/config.rs` |
| `5031cdd` + `ea0421f`（合并 `fb01a4d`） | M17 会话分叉 / 交接 / Worktree | `crates/melody-app/src/shell/workbench/handoff.rs`、`chat.rs`、`view.rs`、`mod.rs` |
| `ba56450`（合并 `048a827`） | M18 产物预览 / 会话看板 | `crates/melody-app/src/shell/artifacts_preview.rs`、`shell/pages.rs`、`shell/mod.rs`、`workbench/view.rs` |
| `2a1ca94`（合并 `a1f877e`） | M20 命令面板工作流与页面命令 | `crates/melody-app/src/command_palette.rs`、`shell/mod.rs` |
| `6b3f29f`（合并 `69434ce`） | M21 MCP 服务器设置页与引擎注入 | `crates/melody-app/src/settings/mcp_page.rs`、`settings/mod.rs`、`settings/settings_view.rs`、`shell/workbench/view.rs`、`crates/melody-core/src/config.rs`、`crates/melody-engine/src/engine.rs`、`runtime.rs`、`types.rs` |
| `ed400f1`（合并 `38bc9af`） | M22 外部 Agent 会话导入 | `crates/melody-app/src/shell/workbench/import.rs`、`workbench/store.rs`、`workbench/view.rs`、`workbench/mod.rs`、`crates/melody-app/Cargo.toml` |
| `26421c8`（合并 `d5aee40`） | M23 命令面板 MCP 命令与 `SettingsEntry::ALL` 12 | `crates/melody-app/src/command_palette.rs`、`settings/mod.rs`、`shell/mod.rs` |
| `1b7e72b`（合并 `9f45118`，含 `65480d8`、`dbf75d5`） | M24 引擎运行中插话与原生分叉 | `crates/melody-engine/src/engine.rs`、`types.rs`、`bin/fake_agent.rs`、`tests/engine_flow.rs` |
| `aa9f517` | 工作台处理插话 / 分叉结果通知 | `crates/melody-app/src/shell/workbench/view.rs` |
| `9022b62` | 引擎启动数据库打开 / 迁移重试 | `crates/melody-engine/src/runtime.rs`、`crates/melody-app/src/shell/workbench/view.rs` |
| `12eff55`（合并 `7dbb2f7`） | M25 队列「立即引导」与顶栏「原生分叉」 | `crates/melody-app/src/shell/workbench/view.rs` |
| `40c12e6`（合并 `b8acf37`、`c4e10a5`） | M28 工作台两栏分屏 | `crates/melody-app/src/shell/split_pane.rs`、`shell/mod.rs`、`shell/workbench/view.rs` |
| `b2a308c`（合并 `e076a2a`、`b62bf08`） | M30 审批卡风险分级与 diff 着色 | `crates/melody-app/src/shell/workbench/approval.rs`、`workbench/view.rs` |
| `f8b1de3`（含 `90b4b5e`） | M31 定时任务暂停 / 继续、一次性计划、运行历史 | `crates/melody-core/src/routines.rs`、`shell/routines_scheduler.rs`、`shell/pages.rs`、`shell/mod.rs` |
| `029dbe9`（含 `492a89a`） | M32 工作流蓝图节点图 | `crates/melody-app/src/shell/workbench/workflow.rs`、`workbench/home_composer.rs`、`settings/workflows_page.rs` |
| `9bc451c`（含 `b8790e0`） | M34 用量 7 日柱状图与月度预算环 | `crates/melody-app/src/shell/pages.rs`、`shell/mod.rs`、`crates/melody-core/src/config.rs` |
| `929e551`（含 `9b92a95`） | M35 右栏上下文面板产物 / 看板 / 终端分页 | `crates/melody-app/src/shell/workbench/context_panel.rs`、`workbench/view.rs` |
| `f95ff30`（含 `85d67a9`） | M36 Agent 预设目录对齐 Kettu | `crates/agents-acp/src/registry/mod.rs` |
| `ec87804`（含 `eee0099`、`98b0b69`、`729d653`） | M37 会话行菜单与延迟删除撤销 | `crates/melody-app/src/shell/workbench/view.rs`、`workbench/home_pickup.rs`、`shell/mod.rs` |
| `1986fd5`（含 `b7acbe3`、`1973e86`） | M38 定时任务时区偏移与补跑 | `crates/melody-core/src/routines.rs`、`shell/routines_scheduler.rs`、`shell/pages.rs`、`shell/mod.rs` |
| `7d6fb68`（含 `129685d`、`b3d1ada`） | M39 产物表格 / Markdown 大纲 / 图片缩放 / HTML 源码 | `crates/melody-app/src/shell/artifacts_preview.rs`、`shell/pages.rs` |
| `a5c8a29`（含 `c851530`、`26dc244`、`9518f59`、`f779a91`、`9f7ee36`） | M41 会话内查找条与 Markdown 导出 | `crates/melody-app/src/shell/workbench/find.rs`、`export.rs`、`view.rs`、`mod.rs` |
| `60d8610`（含 `f6eff30`） | M42 总览会话看板搜索 / 状态筛选 / 排序 | `crates/melody-app/src/shell/pages.rs`、`shell/mod.rs` |
| `e54dae1`（含 `d48677e`） | M43 命令面板最近使用命令 | `crates/melody-app/src/command_palette.rs`、`shell/mod.rs`、`crates/melody-core/src/config.rs` |
| `008b431`（含 `bd19241`、`b3ee06f`、`54b4f95`、`ef20e58`） | M44 MCP 服务器连接测试与工具探测 | `crates/melody-app/src/mcp_probe.rs`、`settings/mcp_page.rs`、`shell/mod.rs`、`main.rs` |
| `9af285b`（含 `117c294`） | M45 外部会话导入预览 / 多选批量 / 已导入筛选 | `crates/melody-app/src/shell/workbench/import.rs` |
| `14b8a73`（含 `4d65663`、`291e649`） | M46 分屏持久化、快捷键与命令面板入口 | `crates/melody-app/src/shell/split_pane.rs`、`shell/mod.rs`、`shell/workbench/view.rs`、`command_palette.rs`、`shortcuts.rs`、`menus.rs`、`crates/melody-core/src/config.rs` |
| `5de0b61` + `a770f69`（合并 `4897d34`） | M48 排队消息持久化 | `crates/agents-db/src/repo/queued_prompt.rs`、`repo/mod.rs`、`schema.rs`、`crates/melody-app/src/shell/workbench/store.rs`、`workbench/view.rs` |
| `e3a26de`（合并 `717e6b9`） | M49 全局消息搜索弹窗 | `crates/melody-app/src/search_dialog.rs`、`shell/mod.rs`、`shortcuts.rs`、`menus.rs`、`command_palette.rs`、`main.rs` |
| `40a3e0c`（合并 `c18f1cd`） | M50 首次运行引导覆盖层 | `crates/melody-app/src/onboarding.rs`、`shell/mod.rs`、`crates/melody-core/src/config.rs`、`main.rs` |
| `e933fe5` + `342c5b4` + `2a2905d`（合并 `c71b0ab`） | M51 选区引用 / 跳到最新 / 外链确认 | `crates/melody-app/src/shell/workbench/selection_quote.rs`、`chat.rs`、`view.rs` |
| `5d0c537`（合并 `1060ca3`） | M52 侧栏导航显隐与顺序自定义 | `crates/melody-app/src/shell/sidebar.rs`、`shell/mod.rs`、`crates/melody-core/src/config.rs` |
| `1430e50`（合并 `8275d20`） | M53 Agents 设置页（55 预设目录 / 检测 / 搜索 / 详情） | `crates/melody-app/src/settings/agents_page.rs`、`settings/mod.rs`、`settings/settings_view.rs`、`command_palette.rs`、`shell/mod.rs` |
| `984b658`（分支 `feat/m54-session-outline-panel-and-long-press`，写作时未并入 `main`） | M54 会话大纲与发送键长按菜单 | `crates/melody-app/src/shell/workbench/outline.rs`、`view.rs`、`home_composer.rs` |
| `812d1bb` + `4f6455a`（合并 `f842ff4`） | M55 旧版 HTTP+SSE MCP 服务器探测 | `crates/melody-app/src/mcp_probe.rs`、`settings/mcp_page.rs` |

M1 审计本身是只读调研（产出即本文件），未改产品代码；M47 是上一轮文档同步（`820986e`、`44c8235`），同样只改文档。

### 7.2 已合入的行为

#### 7.2.1 M2 动效原语（`crates/melody-app/src/motion.rs`）

- **M2 新增的时长 token**（`8d935f3` → `5722966` 的 `motion.rs` API 差量）：`DURATION_XS` 120ms、`DURATION_FAST` 150ms、`DURATION_BASE` 180ms、`DURATION_FRAME_RISE` 200ms、`DURATION_RISE` 220ms、`DURATION_LG` 260ms、`DURATION_THUMB` 280ms、`DURATION_POP` 300ms、`DURATION_OPEN` 320ms、`DURATION_PRESS` 100ms、`DURATION_PULSE_ATTENTION` 650ms、`DURATION_PULSE_REVEAL` 950ms，以及 `DURATION_GLIDE = DURATION_BASE`；M2 之前的 `DURATION_MICRO` 100ms、`DURATION_STANDARD` 160ms、`DURATION_SPATIAL` 210ms、`STAGGER_STEP` 18ms 保留。
- **新增缓动曲线**：`ease_standard`（0.2, 0.8, 0.2, 1）、`ease_out_quart`（0.165, 0.84, 0.44, 1）、`ease_out_quint`（0.22, 1, 0.36, 1）、`ease_out_expo`（0.16, 1, 0.3, 1）、`ease_fold`（0.32, 0.72, 0, 1）、`ease_segment`（0.25, 0.9, 0.3, 1）、`ease_picker_glide`（0.25, 1, 0.3, 1），保留 `ease_out`；全部基于 `gpui_kit::component::animation::cubic_bezier`，零新增 crate。
- **M2 新增的 parity 原语**：
  - 淡入上浮：`fade_slide_offset` / `animated_fade_slide`；
  - 缩放 / 按压：`PRESS_SCALE`、`POP_SCALE_FROM`、`POP_SCALE_OVERSHOOT`、`POP_OVERSHOOT_AT`、`pop_scale`、`press_scale`、上下浮偏移常量（`RISE_OFFSET`、`PEEK_OFFSET`、`OVERLAY_OFFSET`），`ScaleTransition` / `animated_press` / `animated_scale_pop`；
  - 列表错峰：`animated_stagger_item` / `staggered_enter`（复用已有 `stagger_delay` 预算）；
  - 滑行 / 共享填充：`GlideRect` / `glide_rect` / `glide_opacity` / `glide_slide_offset` / `GlideTransition` / `animated_glide`；
  - 双向显隐：`animated_presence`（`PresenceTransition` 在 M2 之前已有）；
  - 弹层：`animated_popover` + `popover_offset`（`DURATION_RISE` 220ms，`ease_out_quint`，±4px 落位淡入）；
  - 有限一轮脉冲：`animated_attention_pulse` + `pulse_opacity`（`0 → 1(18%) → 0.9(42%) → 0`，播完停在 0 并停止调度）；
  - 分组折叠状态机：`FoldTransition` + `fold_height` + `fold_content_opacity`（320ms `ease_fold`，展开时内容前 180ms 淡入、折叠时后 180ms 淡出，可中途折返，`reduce_motion` 瞬切）。
- **约束**：全部 oneshot 有限时长、播完零重绘调度、`reduce_motion == true` 瞬切；`ElementId` 统一经 `transition_id(前缀, 目标键, 代次)` 防重播。
- **M2 合入时的真实接入点（截至 `6dbd8ea`）**：首页整页淡入（160ms `ease_out`）、首页「对话 / 工作流」滑块（160ms `ease_out`）、Agent 胶囊展开 / 收起（160ms `ease_out` 宽度 + 底色/描边插值）、侧栏导航高亮淡入（`animated_fade_overlay`）、更新卡淡入（`animated_fade`）、`Bot` / `项目` 分组显隐（`PresenceTransition` 160ms 透明度 + 6px 上浮，播完卸载）、各原生页与路由切换入场（`animated_enter` / `animated_enter_directional`）。当时 `GlideTransition`、`FoldTransition`、`animated_popover`、`animated_attention_pulse` / `pulse_opacity`、`animated_press`、`ScaleTransition`、`staggered_enter` 只有原语与单测；M5 / M6 已接入的业务调用点见 §7.2.6 / §7.2.7。

#### 7.2.2 M4 侧栏与原生页面

- **工作台侧栏（`shell/sidebar.rs` 的 `SidebarView::render_workbench`）**：
  - 顶栏（`SidebarTitleBar`，`shell/titlebar.rs`）：折叠 / 展开（Tooltip 键位由 `SHORTCUT_SPECS` 推导）、后退、前进、图钉（钉住后 `toggle_sidebar` 不收起已展开侧栏；历史「钉住 + 折叠」仍允许展开）、搜索（打开 `⌘K` 命令面板）、新建会话（打开当前工作区新草稿会话；Tooltip 显示真实快捷键）、标题栏拖拽区。
  - 主导航行（`WorkbenchNav`）：`新建会话`（右侧显示 `SHORTCUT_SPECS` 里 `NewWorkbenchSession` 的真实键帽，当前为 `⌘⇧N` / `Ctrl+Shift+N`）、`总览`、`产物`、`定时任务`、`市场`、`用量`、`Bot`；当前路由对应行高亮（`workbench_nav_for`：`Overview/Artifacts/Routines/Usage/Bot/PluginHub` 分别映射，其余路由落到 `新建会话`），M4 时悬停为即时填充、高亮层由 `animated_fade_overlay` 淡入（M6 已改为共享滑行填充 + 950ms 定位脉冲，见 §7.2.7）；「用量」行没有数字后缀。导航顺序 / 显隐不可自定义。
  - 分组：`Bot` 与 `项目` 两个可折叠分组（`workbench_fold_section`），折叠箭头随展开态切换，M4 时内容显隐由 `ShellView` 持有的 `bots_presence` / `projects_presence`（`PresenceTransition`，160ms）驱动、播完卸载（M6 已改为 `FoldTransition` 320ms 高度滑行 + 180ms 内容透明度，见 §7.2.7）；展开态持久化到 `sidebar_nav.bots_expanded` / `projects_expanded`。
    - `Bot` 分组：空态文案「还没有 Bot。Bot 目前是本地配置标签，点下方新增。」；列出 `sidebar_nav.bots` 的名称，行内 `×` 移除；底部「新增 Bot」按首个未占用序号命名（`Bot 1`、`Bot 2` …）并自动展开分组。M7 起 Bot 页可为每个 Bot 绑定 Agent 预设并启动会话（§7.2.8），侧栏分组本身仍只做名称增删。
    - `项目` 分组：直接复用工作台原生工作区 / 会话树（`WorkbenchSidebar`，自带「还没有工作区」真实空态与两级分组），不叠加第二层提示。
  - 更新卡：仅由真实更新器状态驱动（`UpdateState::Available` 或 `UpdateState::ReadyToRestart` 时出现，计数 `1`、副标题 `v{version} 已可安装`）；关闭按钮写入 `sidebar_nav.update_card_dismissed` 后不再出现；「全部更新」打开「设置 → 关于」。没有多机 / 多插件聚合、详情弹层、撤销 toast 与自动隐藏。
  - 底部账户行（`kettu-sidebar-footer`）：首字母头像 + `sidebar_nav.display_name`（默认「星音」）+ 设备图标按钮（打开「设置 → 关于」）+ 齿轮按钮（打开「设置」）。没有主机切换器、真实头像、在线状态点。
- **原生页面与路由（`shell/pages.rs` + `shell/mod.rs`）**：
  - 新增 `ShellRoute::{Overview, Artifacts, Routines, Usage, Bot}`（`KETTU_PAGES` 五项），与工作台共用工作台模式侧栏（`sidebar_mode()` / `route_has_sidebar()`），在 Icon Rail 不新增入口（`icon_rail.rs` 仅补穷尽匹配）。
  - `OverviewPage`（总览）：`OverviewData` 由 `ShellView` 从真实状态组装——已启用插件数、可用 Agent 数、上次选中的工作区 id、上次选中的会话 id；附「新建会话」「进入工作台」按钮。
  - `ArtifactsPage`（产物）：暂无独立产物索引，给出说明性空状态与「打开工作台」入口。
  - `RoutinesPage`（定时任务）：暂无调度器数据，给出说明性空状态与「打开工作台」入口。
  - `UsagePage`（用量）：M4 时只展示本机配置事实（已启用插件数、可用 Agent 数、侧栏宽度、外观模式、是否开启减弱动效）；M7 已改为读取本地 `token_usage` 表的真实聚合，见 §7.2.8。
  - `BotPage`（Bot）：M4 时只展示与侧栏同一份 `sidebar_nav.bots` 列表并支持新增 / 移除；M7 已增加 Agent 预设下拉与「开始会话」，见 §7.2.8。
  - 「市场」导航直接路由到现有插件中心 `ShellRoute::PluginHub`；页面入场淡入走 `animated_enter`（`transition_id` 防重播）。
- **配置（`crates/melody-core/src/config.rs`）**：`AppConfig.sidebar_nav: SidebarNavSettings`（`#[serde(default)]` 兼容旧配置），字段 `pinned`、`update_card_dismissed`、`display_name`（默认「星音」）、`bots_expanded`、`projects_expanded`、`bots: Vec<String>`；`AppConfig::normalize()` 调 `sidebar_nav.sanitize()`（去空白、空展示名回退「星音」、Bot 去重去空）。M7 新增 `bot_agent_presets: BTreeMap<String, String>`（见 §7.2.8）。

#### 7.2.3 M3 首页（新建会话起始页）

- **入口**：`WorkbenchView::is_new_conversation` 为真（会话已加载、无消息块、无待审批、无错误、未在运行，即草稿会话）时，主区渲染 `render_home`（`home_composer.rs`），不再渲染对话流与贴底 Composer；首条消息仍由 `send_prompt` 走 ACP 引擎发送，发送时才将草稿会话落库。
- **布局**（`home_composer.rs`，状态与文案在 `home.rs`）：
  - 居中列：`问候语`（`HOME_GREETING = "你好，我是 Melody"`，28px、`MEDIUM`）→ `Agent 胶囊行`（列出已安装 Agent 的圆形图标；选中项展开为「图标 + 名字」，切换时宽度、底色、描边 160ms 插值，`reduce_motion` 或窗口失焦时直切）→ `输入卡`（14px 圆角，聚焦时主色描边；首条入场 160ms 淡入，`HomeState::enter` 只在切换草稿会话时推进代次，普通重绘不重播）→ `底栏` → 可选工作流说明。
  - 输入卡：`Textarea`（84px 高）+ 附件芯片行 + `@` 提及 / `/` 命令浮层（复用工作台既有浮层与键盘处理）+ 工具行：`+` 附件（系统文件选择器 `pick_attachments`）、权限 / 模式菜单（Agent 自报 `mode` 候选）、可选思考强度菜单（仅 Agent 上报 `thought_level` 时出现）、模型菜单（长列表带过滤）、圆形 `↑` 发送（空输入灰、有内容点亮主色）。
  - 底栏：「本机」胶囊（静态）、工作区下拉按钮（显示当前工作区名，含「添加本地仓库」与各工作区切换项，切换即新建会话）、分支按钮（当前 `context_panel` Git 快照归属当前工作区且有分支时显示，点击打开 Git 上下文页）、右侧「对话 / 工作流」段控（两段各 74px 宽，滑块 160ms `ease_out` 从另一档滑来；`reduce_motion` 瞬切）。
- **档位**：`HomeMode::Chat`（默认）与 `HomeMode::Workflow`；M3 时切到「工作流」只显示说明「工作流编排即将接入：首条消息仍按对话发起」，发送行为不变，未接工作流编排（M10 已接入真实发起卡与顺序执行，见 §7.2.9）。
- **M3 合入时未做的 Kettu 项**：时段 / 首次 / 回归问候语轮换、`max(56px, 22vh - 8px)` 固定起点（当前整列垂直居中）、红色「完全访问」警示态与 `Shift+Tab` 循环、发送键长按 450ms「立即发送 / 排队」、`@`/`/` 外的「选择项目」独立菜单、首页退出过渡。其中 Pickup「继续会话」、StarLine、首页拖放覆盖层、隐藏会话头与终端条、焦点脉冲、选项胶囊形态、模型菜单开合过渡与错峰入场已由 M5 补齐（§7.2.6）；问候语轮换、`22vh` 固定起点、完全访问红色、`Shift+Tab` 与首页离开过渡已由 M13 补齐（§7.2.12）；发送键长按 450ms「立即发送 / 排队」菜单已由 M54 补齐（§7.2.46）；独立「选择项目」菜单仍未做（§7.3）。
- **ASCII 字标**：首页不再使用 `ascii_wordmark.rs`（`workbench/mod.rs` 仍声明该模块，首页无调用）。

#### 7.2.4 §5 清单逐项状态

| 清单项（§5） | 状态 | 说明 |
| --- | --- | --- |
| 侧栏顶部主导航 6 项 | 已合入 | 已合入 7 行导航（新建会话 + 真实快捷键键帽 `⌘⇧N` / `Ctrl+Shift+N`、总览、产物、定时任务、市场、用量、Bot）与当前路由高亮淡入；「用量」行 M14 起显示累计 token 徽标（万 / 亿，零用量隐藏）；M52（`5d0c537`）起 6 个内置导航项可在「自定义导航」菜单切换显隐、上下移动与恢复默认，按稳定 id 持久化到 `sidebar_nav.nav_order` / `nav_hidden`（§7.2.44） |
| `Bot` / `项目` 分组、空态、行尾工具 120ms | 已合入 | 两个折叠分组与各自空态 / 数据已合入；折叠走 `FoldTransition` 320ms 高度 + 180ms 内容透明度（首次展开自 0 滑入、收起 inert、`reduce_motion` 瞬切）；分组标签悬停 120ms 提亮、箭头方向切换 200ms 淡入；行尾工具（新建会话快捷键、Bot 移除按钮）悬停 150ms 渐显、离开立即收起、隐藏不可点（M6，§7.2.7） |
| 更新提示卡与账户行 | 部分合入 | 更新卡仅反映应用自身更新器真实状态（`1 个更新` + `vX 已可安装`），关闭持久化，「全部更新」进「设置 → 关于」；无聚合、详情弹层、撤销与自动隐藏。账户行已合入（首字母头像 + 可配置展示名 + 设备 / 设置按钮），底部单行填充只淡入淡出；无主机切换与连接状态点 |
| 主页问候语 28/34px + 文案轮换 + 22vh 起点 | 已合入 | 问候语 28px / 34px `MEDIUM` 与右侧 StarLine 有限爆开已合入；M13 补齐时段（5–11 早上 / 12–17 下午 / 18–22 晚上 / 其余深夜）、首次 / 回归（≥7 天）/ 周一早上 / 周五下午 / 周末轮换与同 key 不重复上一句，起始位置改为 `max(56px, 22vh - 8px)`（`padding-bottom: 32px`），首页不播 ASCII 字标（§7.2.12） |
| Composer 三行结构 | 已合入 | 文本域、`+`、权限 / 模式菜单、可选思考强度、模型菜单（带过滤与开合过渡）、圆形 `↑` 发送（空灰 / 有内容点亮）、底栏「本机」/ 工作区下拉 / 分支 / 「对话 · 工作流」段控；M13 补齐完全访问警示红（按钮与菜单项）与 `Shift+Tab` 模式循环（跳过完全访问）；发送键长按 450ms「立即发送 / 排队」菜单已由 M54 补齐（首页与对话页，§7.2.46）；独立「选择项目」菜单仍未做 |
| 主页 → 对话 180ms 过渡；侧栏 180ms 滑行填充 | 已合入 | 侧栏 180ms `ease_out_expo` 滑行填充已合入（M6）；首页 → 对话 180ms 离开过渡已合入（标题上移 8px 淡出、胶囊下移 8px 淡出，过渡结束后切对话流，`reduce_motion` 直接切走，M13，§7.2.12） |
| 分组折叠 320ms `--ease-fold` + 180ms 内容淡出 | 已合入 | `FoldTransition` 320ms 高度 + 180ms 内容透明度，高度由 `on_children_prepainted` 实测；首次从收起态展开自 0 滑到实测高度，首帧即展开直接落位，完全展开且静止交还自然高度；收起期间 occlude + 捕获阶段截断鼠标按下 + 按钮禁用（M6，§7.2.7） |
| Pickup「继续会话」列表 | 已合入 | 真实最近会话（跨工作区按 `updated_at` 倒序、排除当前、最多 5 条）+ Agent 图标 / 标题 / 真实状态 / 项目名 + 点击恢复；折叠 320ms 高度 + 180ms 内容透明度；入场 120ms 延迟 + 320ms `ease_standard` 自上方 6px 落位；无真实会话时不显示（M5，§7.2.6） |
| Composer 菜单 morph / 菜单滑行填充 / 勾选 pop / 模型权限切换浮现 | 部分合入 | 模型菜单自定义开合（160ms `PresenceTransition` 淡入 + 6px 落位 + 宽度 94%→100%，关闭保留到渐出播完再卸载）与菜单项 18ms 错峰已合入；选项胶囊切换 200ms `ease_out_quint` 淡入 + 3px 上浮已合入（按模型 / 模式 / 思考强度独立代次）；模式 / 思考强度菜单仍用 gpui-component `PopupMenu`（开合 morph 由组件负责）；菜单内滑行填充与勾选 pop 未做 |
| 分段控件 200ms 滑块；`attention` 650ms 脉冲 | 部分合入 | 「对话 / 工作流」滑块 160ms `ease_out`（非 Kettu 的 200ms `--ui-segc-ease`）；首页输入框重新获得焦点时 650ms 焦点环脉冲已合入（`pulse_opacity`，描边 0.55→1.0→0.55，M5） |
| 会话行 Undo 恢复 / QUIET 退出 / 定位脉冲 950ms / 拖拽排序 250ms | 部分合入 | 导航项切换 950ms 定位脉冲已合入（首帧不播、仅激活项变化时起跑，M6）；M37 补齐会话行省略号 / 右键菜单（重命名、删除）、延迟删除 6 秒撤销条（多选合并、撤销重播 180ms 入场）、退出动画 150ms 淡出左移 12px + 180ms 收高（`reduce_motion` 瞬切）、待删会话对选择 / Pickup / 总览看板隐藏与活动工作流取消；M41 在会话行菜单与顶栏会话菜单加入「导出为 Markdown」；拖拽排序与「定位到会话」未做（§7.2.31 / §7.2.34） |
| 侧栏顶栏工具与 `⌘K` | 已合入 | 折叠 / 展开、后退、前进、图钉、搜索（命令面板）、新建会话按钮与 Tooltip 键位均已合入；M46 起命令面板 32 条内置命令（导航 20 / 外观与视图 9 / 工具与系统 3）覆盖 5 个 Kettu 原生页面与全部 12 个设置子页（含工作流与 MCP 服务器），M43 起空查询显示「最近使用」分组（最多 8 条，持久化在 `config.json` 的 `command_palette`），见 §7.2.18 / §7.2.36 / §7.2.39；M49 追加「搜索消息」、M53 把 Agents 命令更名「设置：Agents」后共 33 条（导航 21 / 外观与视图 9 / 工具与系统 3），见 §7.2.41 / §7.2.45 |
| 连接中状态点闪烁 / 状态文字微光 | 未做（按约束） | 不做常驻循环以保空闲 CPU 0.0%；`pulse_opacity` / `animated_attention_pulse` 提供有限一轮替代；状态点本身未接 |
| StarLine / onboarding 入场 / 排队消息扇出 | 部分合入 | StarLine 有限爆开已合入（星标 560ms / 粒子 680ms 按 18ms 错峰 / 光环 620ms，`reduce_motion` 静态，纯装饰）；排队消息卡片扇出已合入（340ms `ease_out_quint` + 90ms 错峰，前 4 张动画，M5）；首次运行引导覆盖层 M50 起有 320ms 入场 / 退场与阶段切换有限过渡（§7.2.42）；Kettu A5/A6「完成后主界面入场」仍未做 |
| 跨主机 / 定时任务 / 产物 / 市场 / 用量真实数据源 | 部分合入 | 市场路由到现有插件中心（真实）；用量页读本地 `token_usage` 表真实聚合（今日 / 最近 7 天 / 累计 + Top Agent / 模型，空表空态、错误态、刷新，M7；M34 起增加最近 7 天逐日堆叠柱状图与本机月度预算进度环），侧栏用量行显示本地累计 token 徽标（M14）；产物页真实扫描活动工作区最近修改的文件（M11），M18 起可点击预览文本 / Markdown / 代码（256 KiB 上限）与常见图片（8 MiB 上限），M39 起支持 CSV / TSV 表格（200 行 / 40 列上限）、Markdown ATX 标题大纲跳转、图片 Fit / 100% / 25%–400% 有限档位缩放与 HTML 惰性源码；定时任务持久化到 `routines.json` 并由 30 秒低频调度器到期启动会话（M11 / M14），M31 起支持间隔 / 每日 / 一次性三种计划、暂停 / 继续（与启用独立）与每任务最近 20 条运行历史（页面显示最近 5 条），M38 起每日计划支持固定时区偏移、错过 ≥ 2 次记为「补跑」只补跑一次；Bot 可绑定 Agent 预设与开场提示词并启动会话（M7 / M14）；总览页新增跨工作区会话看板（实时状态 / 工作区 / 相对更新时间 / 快速继续，最多 20 条，M18；M42 起最多 50 条并支持搜索 / 状态筛选与真实计数 / 排序 / 工作区筛选，见 §7.2.35）；M36 内置 Agent 预设对齐 Kettu 目录扩到 55 个；跨主机未做 |
| 工作流编排（主页「工作流」档位） | 已合入 | 首页工作流发起卡（选择器 + M32 竖版蓝图节点图 + 开始运行，位于 Composer 与底栏之后）+ 顺序执行状态机 + 人工确认闸门 + 对话区同一份蓝图的进度条（继续 / 停止 / 关闭）；定义保存在 `config.json`，M16 起可在「设置 → 工作流」创建 / 编辑 / 删除 / 恢复内置模板 / 设为当前（M32 起步骤编辑器用轨道式步骤卡；首页无内联步骤编辑器；M20 起命令面板提供「设置：工作流」入口）；步骤 `agent_preset` 仅首条提示词生效（M10 / M16 / M20 / M32，§7.2.9 / §7.2.14 / §7.2.18 / §7.2.27） |
| MCP 服务器（设置页 + 引擎注入） | 已合入 | 「设置 → MCP 服务器」可增删改与启停 stdio / http / sse 服务器（最多 64 个，`melody` 保留给插件桥）；启用的条目经 `EngineCmd::SetMcpServers` 推给引擎，随 ACP `session/new` 与插件桥一起注入；M44 起列表行与编辑器提供「测试连接」探测服务器信息与 `tools/list`（stdio / http / https），M55 起 `sse`（旧版 HTTP+SSE）也可探测；一次性只读探测，不注入工具；无 OAuth 一键授权 / 批量导入，改动只对新会话生效（M21 / M23 / M44 / M55，§7.2.19 / §7.2.37 / §7.2.47） |
| 外部 Agent 会话导入 | 已合入 | 工作台顶栏 / 侧栏「导入会话」打开右侧 420px 面板，后台扫描本机 26 个解析器的历史（单次最多 200 文件、每条最多 2,000 条消息），按 Agent 筛选并导入到当前活动工作区、按 `external_path` 去重；M45 起支持前 20 条消息只读预览（每条截断 240 字符）、多选与单次最多 20 个批量导入、已导入项不可勾选与「隐藏已导入」筛选；仍无全文预览 / 编辑或增量同步（M22 / M45，§7.2.20 / §7.2.38） |
| 运行中插话 / 原生分叉 | 已合入 | 引擎与 ACP 层实现 `SteerPrompt` / `ForkSession` 及三级分叉降级（原生 `session/fork` → 复制 transcript + `session/load` → 新会话 + 摘要种子）与并发保护；M25 起主顶栏提供「原生分叉」按钮（会话已保存、空闲、引擎可用且无在途分叉时可用，等待时显示「分叉中…」），排队卡片为运行中 / 等待审批、队列未暂停、不带附件的条目提供「立即引导」；结果以对话流中文通知如实回报：`Delivered` / `Queued` 摘掉本地排队项，`NotRunning` / 失败保留队列，分叉成功提示方法与新会话 id 但不自动打开新会话，失败提示可改用消息块「分叉」复制本地历史（M24 / `aa9f517` / M25 `12eff55`，§7.2.21 / §7.2.23） |
| 两栏分屏（M28） | 已合入 | 主顶栏 `wb-header-split` 开关 + 紧凑次窗格顶栏 `wb-header-split-close` 关闭；主窗格按比例占宽（默认 `0.5`，`0.25..=0.75`，容器够宽时两栏各 ≥ 240px），6px 分隔条可拖动无动画；次窗格是独立工作台实体（空会话起点、隐藏侧栏、独立引擎 / 终端、不写回持久化选中项）；只支持两栏；M46 起开关与比例持久化到 `WorkbenchSettings` 并在启动时恢复，新增 `⌘\` / `Ctrl+\` 快捷键、View 菜单与命令面板「切换分屏」入口（M28 `40c12e6` / M46 `14b8a73`，§7.2.24 / §7.2.39） |
| 审批卡片风险徽标 / 文件标签 / diff 着色（M30） | 已合入 | 待审批卡片按命令风险分级显示中文徽标（3 级 / 18 条规则），文件路径折叠成「文件名 + 缩短目录」标签，diff 按新增 / 删除 / 上下文 / hunk / 文件头着色并显示 `+n` / `−n`；解析走 32 条 / 32 KiB 线程本地缓存；纯展示层，不改变审批选项与队列（M30 `b2a308c`，§7.2.25） |
| 定时任务暂停 / 继续、一次性计划、运行历史（M31） | 已合入 | `RoutineSchedule` 新增 `At { at_ms }`（成功启动一次后自动停用、标记「已完成」）；`paused` 与 `enabled` 独立，暂停时不显示下一次运行时间也不到期；每个任务保留最近 20 条 `RoutineRun`（页面显示最近 5 条，仅记录调度启动结果），启动失败不推进 `last_run_ms`、下一 tick 重试（M31 `f8b1de3`，§7.2.26） |
| 工作流蓝图节点图（M32） | 已合入 | 首页发起卡与对话区进度条改为竖版蓝图节点图（32px 轨道、24px 编号圆标、双段步骤卡、虚线人工确认闸门、终点节点、状态色连线与箭头）；发起卡移到 Composer 与底栏之后，工作流档位整页可滚动；设置页步骤编辑器同样改为轨道式步骤卡（M32 `029dbe9`，§7.2.27） |
| 右侧上下文面板产物 / 看板 / 终端分页（M35） | 已合入 | 右栏六个分页 `文件 / 代码 / Git / 产物 / 看板 / 终端`；产物分页按当前工作区后台扫描最近文件（50 条上限，点击切到代码页打开）；看板分页列出内存会话树 + 实时状态（排除委托子会话、最多 50 条（M42 起，与总览看板共用常量）、点击快速切换，无筛选 / 搜索 / 手动刷新）；终端分页列出已有终端并切换激活 / 新建 / 开关底部抽屉（M35 `9b92a95`，§7.2.29） |
| 用量 7 日柱状图 / 月度预算环（M34） | 已合入 | `UsageData` 增加 7 天逐日都补零的 UTC 日桶与本月合计；堆叠柱状图（输入 / 输出 / 缓存）按 UTC 日期排列；`config.json` 的 `usage.monthly_token_budget` 保存本机月度预算，进度环按 75% / 100% 变色并给出已用 / 剩余 / 超出文案；预算只作本机可视化、不拦截请求（M34 `b8790e0`，§7.2.28） |
| Agent 预设目录对齐 Kettu（M36） | 已合入 | `AgentRegistry::builtin()` 从 27 扩到 55 个 ACP 预设（新增 28 个），启动命令 / 包 / 参数 / 环境变量来自 Kettu agent 定义与公开 ACP 入口；仍不捆绑安装、可被自定义 Agent 覆写（M36 `85d67a9`，§7.2.30） |
| 会话行菜单与延迟删除撤销（M37） | 已合入 | 悬停省略号与右键菜单共用「重命名 / 删除」（M41 起加入「导出为 Markdown」，见 §7.2.34）；重命名行内输入回车提交并写库（空白标题不覆盖）；删除先进 6 秒内存撤销窗口（行 150ms 淡出左移 + 180ms 收高），撤销条合并多条删除并可「立即删除」，撤销恢复重播 180ms 入场并归零运行态，待删会话对选择 / Pickup / 总览看板隐藏；删除会关闭会话 Agent 并取消其活动工作流；窗口到期 / 丢弃 / 应用退出后真正删库（M37 `ec87804`，§7.2.31） |
| 定时任务时区偏移与补跑（M38） | 已合入 | 每日计划新增固定 `timezone_offset_minutes`（-840..=840，缺省 UTC，旧 JSON 兼容）；界面时区留空取本机当前偏移、也可填 `UTC` / `UTC+08:00`（不随夏令时变化）；错过 2 次及以上记为 `CatchUp`（补跑），每次 tick 只补跑一次、成功从当前时间重算下次运行、失败保留补跑触发重试，历史与页面显示「定时 / 补跑」（M38 `1986fd5`，§7.2.32） |
| 产物预览表格 / 大纲 / 缩放 / HTML 源码（M39） | 已合入 | CSV / TSV 解析成真实表格（200 数据行 / 40 列上限，引号 / 引号内换行 / CRLF / BOM，补空单元格与截断脚注）；Markdown 只识别 ATX 标题生成可点击大纲（跳过围栏代码块，Setext 不入大纲）；图片读真实尺寸并在 Fit / 100% / 0.25–4.0 九个有限档位间切换（Fit 为基准，缩放淡入受 `reduce_motion` 控制）；HTML 以移除控制字符后的惰性源码显示（不执行脚本、不加载资源）（M39 `7d6fb68`，§7.2.33） |
| 排队消息持久化（M48） | 已合入 | `agents-db` 迁移 V8 新建 `queued_prompts`（`session_id` 外键 `ON DELETE CASCADE`、`position`、`files_json` / `images_json`、`paused`），`QueuedPromptRepo` + `WorkbenchStore` 读写；工作台入队 / 出队 / 删除 / 暂停 / 恢复 / 清空整队写回，打开会话懒恢复顺序、附件与暂停态；暂停队列不自动发送，未暂停队列等历史加载且空闲才派发；`prune_empty_sessions` 保留带排队消息的会话（M48 `5de0b61` / `a770f69`，§7.2.40） |
| 全局消息搜索（M49） | 已合入 | `⌘⇧F` / `Ctrl+Shift+F`、View 菜单「搜索消息…」、命令面板「搜索消息」打开 600px 模态弹窗；120ms 去抖后后台只读打开工作台库调用 `MessageRepo::search`（FTS5，前 50 条），`«»` 摘要高亮、按会话分组、角色徽标、`↑↓` / `Enter` / 点击打开命中会话；失败给中文错误与「重试」；`SHORTCUT_SPECS` 17 条、`COMMANDS` 33 条（M49 `e3a26de`，§7.2.41） |
| 首次运行引导（M50） | 已合入 | `onboarding.completed: Option<bool>`（全新安装 `Some(false)`，旧配置缺字段 / `null` / 空对象按已完成处理）；Welcome → Agents → Finish 三阶段、6 个常用 Agent 真实 PATH 检测（`npx` / `uvx` 只查启动器并如实说明）、重新检测、`Esc` 返回 / 跳过、`Enter` 前进 / 完成、320ms 有限入场退场；完成后写回 `Some(true)`（M50 `40a3e0c`，§7.2.42） |
| 会话交互：选区引用 / 跳到最新 / 外链确认（M51） | 已合入 | 用户与助手正文可真实选中，松手浮出待引用条（角色按拖动起点推断，跨角色标「对话」），「引用到输入框」生成 Composer 引用芯片，发送时拼 `> 引用自…：` 引用块（≤ 2000 字符，失败还原）；滚离底部 24px 浮出「跳到最新」（带新消息点）；助手 Markdown 改走可选中 `TextView`，链接点击弹确认框（仅 `http` / `https` 可打开，可复制 / 悬停看完整地址）；`Esc` 依次关外链确认 → 待引用条 → 查找条 → 引用芯片（M51 `e933fe5` / `342c5b4` / `2a2905d`，§7.2.43） |
| 侧栏导航自定义（M52） | 已合入 | `sidebar_nav.nav_order` / `nav_hidden` 按稳定 id 落盘；滑杆按钮打开「自定义导航」菜单，6 个内置导航项可显隐切换、上移 / 下移、恢复默认；`sanitize` 清理未知 / 重复并补齐缺失项，重新显示按默认相对位置插回；菜单打开时路由切换 / 侧栏收起 / 遮罩 / `Esc` 自动关闭（M52 `5d0c537`，§7.2.44） |
| Agents 设置页（M53） | 已合入 | 设置页更名「Agents」，浏览 55 个内置预设并按 PATH 真实检测（名称 / id / 描述搜索、全部 / 已就绪 / 未找到计数筛选、重新检测、详情展开启动命令 / 参数 / 环境变量 / 检测说明、官网 / 文档复制）；进入设置页自动重检；非内置探测结果归入「其他 Agent」；命令面板「设置：Agents」（M53 `1430e50`，§7.2.45） |
| 会话大纲与长按发送菜单（M54） | 已合入（分支 `984b658`，写作时未并入 `main`） | 会话大纲从已加载对话块提炼用户首行与助手 Markdown 标题 / 首关键块（上限 32 项，诚实计数），默认收起窄轨 + 可展开 220px 浮层卡，56px 阅读线跟踪当前段，点击 / 键盘激活跳到块并收回到窄轨；发送键长按 450ms 弹「立即发送 / 排队 / 取消」（首页与对话页），空闲「排队」进入暂停态队列并展示可「继续发送」的排队卡片，运行中「立即发送」满足条件直接 `SteerPrompt` 插话（M54 `984b658`，§7.2.46） |
| 旧版 HTTP+SSE MCP 探测（M55） | 已合入 | `sse` 传输改为真实探测：GET 打开事件流（要求 2xx；带 `Content-Type` 时须包含 `text/event-stream`）→ 等 `event: endpoint`（必须同源）→ POST `initialize` / `notifications/initialized` / `tools/list`，`event: message` 按 id 匹配响应；单行 1 MiB / 单事件 2 MiB / 单流 4 MiB 上限、8 分块有界读取通道；`ProbeStatus::Unsupported` 移除，设置页文案同步更新（M55 `812d1bb` / `4f6455a`，§7.2.47） |

#### 7.2.5 提示词队列与文件拖放（最终状态）

- **界面侧提示词队列（`crates/melody-app/src/shell/workbench/view.rs`）**：
  - 状态：`queued: HashMap<String, VecDeque<QueuedPrompt>>`（每条含自增 `id`、文本与入队时摘下的附件芯片）、`queued_paused: HashSet<String>`、`queue_seq`；M25 新增 `pending_steer: HashMap<String, u64>`（会话 → 在途插话的排队消息 id）。队列按会话保存在内存中，M48 起同时整队持久化到 SQLite `queued_prompts`（重启 / 选中会话时懒恢复顺序、附件与暂停态，见 §7.2.40）。
  - 入队：`send_prompt` 在会话状态为 `Running` / `WaitingApproval` 时不再丢弃 Enter，而是把文本与当前附件入队、清空输入、不向对话流追加用户消息（不产生幻影用户消息）。
  - 卡片：`render_queued_prompts` 在贴底 Composer 上方渲染 `wb-queue`——标题行 `排队 · N 条` + 提示（运行中未暂停「本轮结束后自动发送」；运行中暂停「已暂停 · 点「继续发送」接着跑」；未运行 / 空闲排队「已排队 · 点「继续发送」立即发送」）+ 对应状态的「继续发送」按钮 +「清空」；每条卡片显示时钟图标、截断文本、附件数量（有附件时）与单条 `×` 删除，运行中 / 等待审批且队列未暂停、引擎可用、该会话无在途插话且该条不带附件时行尾还显示「立即引导」（`wb-queue-steer-<id>`，详见 §7.2.23）。卡片入场走 `motion::animated_queue_card`（340ms `ease_out_quint`，10px 上浮 + 12px 内缩，90ms 错峰，仅前 4 张做动画）。
  - 派发与暂停：正常回合结束的 `Status Idle` 触发 `dispatch_next_queued` 发送队首（`dispatch_prompt` 与直发共用同一份，附件随消息带走）；`Status Error` 或用户 Stop（`cancel_turn`）会暂停队列，等用户点「继续发送」（`resume_queued`）；派发失败（引擎 / 会话 / 工作区不在）把消息放回队首并重新暂停，不静默丢消息。
  - M54 起发送键（首页与对话页）支持长按 450ms「立即发送 / 排队 / 取消」菜单，空闲选「排队」进入暂停态队列并展示「继续发送」（见 §7.2.46）。
- **引擎侧握手队列（`crates/melody-engine/src/engine.rs`）**：每个会话槽仍持有 FIFO `pending_prompts: VecDeque<PendingPrompt>`。`send_prompt` / `send_prompt_with_resources` / `send_prompt_with_parts` 统一经 `queue_prompt` 入队：提示先入队再 `ensure_started` 懒启动 Agent；`pump` 在 Agent 就绪（`on_ready`）、回合结束（`on_prompt_done`）、回合失败恢复（`on_prompt_failed`）或补发选项完成（`OptionApplied`）后按队首顺序逐条派发，同一时刻只跑一个回合；启动失败（`fail`）清空队列。回合运行中若仍有入队请求，引擎回 `Notice`「当前回合仍在运行，请先停止或等待结束。」（界面侧队列在 Running 时已先拦截，不会走到这条）。
- **文件拖放（首页与贴底 Composer 共用同一套附件状态）**：首页输入卡（`wb-composer`）、首页整页（`wb-home`）与贴底 Composer 都接收 `ExternalPaths` 拖放，悬停时高亮；拖入首页时铺一层覆盖层（`home_drop.rs`：上传图标 +「松开以附加文件」+「图片与文件会随本条消息一起发送」，`animated_fade_overlay` 淡入，离开或落下即复位，`reduce_motion` 静态）。路径经 `crate::plugins::drop_target::normalize_dropped_paths` 规范化后由 `attachments::classify` 分类：`png` / `jpg` / `jpeg` / `webp` / `gif` 图片（单张 ≤ 4 MiB）进入 `attached_images`，发送时转为 `PromptPart::Image`（base64 内联）；其余文件进入 `attached_files`，发送时转为 `PromptPart::ResourceLink`（`file:` URI；在工作区内时展示相对路径，否则用文件名；MIME 按扩展名识别，认不出则不声明）。目录、超过 4 MiB 的图片、不可读文件给出中文拒绝原因并在当前会话提示。附件以可移除芯片展示；`+` 按钮的文件选择器走同一条 `pick_attachments` 路径。

#### 7.2.6 M5 首页打磨（`home*.rs`、`view.rs`、`motion.rs`）

- **状态与职责（`home.rs`）**：`HomeState` 持有档位、入场代次 `generation`（只在换草稿会话时自增）、Pickup 折叠状态 `pickup_collapsed` / `pickup_fold` / `pickup_rows`、焦点脉冲代次 `focus_pulse_seq`、按类别分开的选项形态代次 `option_morph: [u64; 3]`（`OptionChip::{Model, Mode, Effort}`）与拖拽悬停 `drop_hover`。布局在 `home_composer.rs`，Pickup 在 `home_pickup.rs`，StarLine 在 `home_starline.rs`，拖放覆盖层在 `home_drop.rs`。
- **入场编排（`home_composer.rs`）**：整页 160ms `ease_out` 淡入；问候语（index 0）与 Agent 胶囊行（1）用 `animated_stagger_item`（18ms 错峰、100ms `ease_out_cubic` 淡入），输入卡（2）与底栏（3）用 `animated_stagger_scale_rise` / `animated_stagger_rise`（18ms 错峰、220ms `ease_out_quint` 上浮淡入；输入卡左右各 10px 内缩近似 `scale(0.98) → 1`，`self_stretch` 避免溢出）；`reduce_motion` 或窗口失焦时直切。
- **StarLine（`home_starline.rs`）**：问候语右侧锚点 22px，进入首页会话（`generation` 变化）时播一轮——星标 560ms 过冲弹入（`star_pop_scale`：0.6→1.4→0.92→1.0）、10 个粒子（圆点 + 星形，按 18ms 错峰，半径 15/21px）飞散 680ms（`ease_standard` 近似 Kettu 曲线，前 65% 不透明、尾段淡出）、光环 620ms 从 0.3 扩到 2.1 并淡出；零延迟粒子（0/4/8）跳过等待段，避免 0/0 产生 NaN。`reduce_motion` 时只渲染静态星标，不创建动画元素。纯装饰，不关联 GitHub 星标存储或跳转。
- **Pickup「继续会话」（`home_pickup.rs`）**：`collect` 从工作台真实会话树跨工作区收集，排除当前会话，按 `updated_at` 倒序截断到 5 条，实时状态（`statuses`）优先于落库状态；每行 36px 高、行距 2px、最大宽 640px，显示 Agent 图标、标题、状态点 + 中文标签（空闲 / 运行中 / 等待审批 / 失败）与项目名，点击 `select_session` 恢复。标题行「继续会话 + 数量 + 折叠按钮」常驻；行列表由 `FoldTransition` 折叠（320ms 高度 `ease_fold` + 180ms 内容透明度，行数变化重建并保持折叠态，折叠到位后卸载）；入场为 120ms 延迟后 320ms `ease_standard` 淡入并自上方 6px 落位。没有真实会话时不渲染。
- **拖放覆盖层（`home_drop.rs`）**：`wb-home` 的 `drag_over` 置 `drop_hover = true` 并显示覆盖层，`on_drop` 与输入卡共用 `attach_dropped_paths`（`attachments::classify`）；拖拽已不在窗口时复位。覆盖层不带交互监听，事件继续冒泡到首页 `on_drop`。
- **焦点脉冲与选项形态**：首页输入框重新获得焦点时 `pulse_focus` 推进代次，描边在 650ms `ease_standard` 内按 `pulse_opacity` 从 0.55 提到 1.0 再回落；模型 / 模式 / 思考强度胶囊选中项变化时各自重播 200ms `ease_out_quint` 淡入 + 3px 上浮（`chip_morph`，代次按 `OptionChip` 独立）。
- **模型菜单开合（`view.rs` `render_model_menu`）**：自定义 `Popover` + `PresenceTransition`（160ms）——打开时面板淡入、自上方 6px 落位、宽度由 94% 展开到 100%，菜单项按 18ms 错峰入场；关闭时保留到渐出播完再卸载；打开时清空过滤并聚焦过滤框（长列表）。首页与贴底 Composer 共用这一份。
- **排队卡片**：见 §7.2.5。
- **首页态隐藏会话头与终端条（`view.rs`）**：`home_view_active()` 等价于当前会话满足 `is_new_conversation`；`Render` 仅在非首页时渲染 `render_main_header` 与 `render_terminal_drawer`，会话有内容后自动恢复，不额外存开关状态。
- **仍未做（M5 时）**：首页 → 对话离场过渡、问候语时段 / 首次 / 回归轮换、`22vh` 固定起点、红色「完全访问」警示态与 `Shift+Tab` 循环、发送键长按 450ms 菜单、独立「选择项目」菜单（见 §7.3）。其中首页离开过渡、问候语轮换、`22vh` 固定起点、完全访问红色与 `Shift+Tab` 已由 M13 补齐（§7.2.12）；发送键长按 450ms 菜单已由 M54 补齐（§7.2.46）；独立「选择项目」菜单仍未做（§7.3）。

#### 7.2.7 M6 侧栏动效（`crates/melody-app/src/shell/sidebar.rs`）

- **状态托管**：`SidebarMotionState` 经 `window.use_keyed_state("kettu-sidebar-motion")` 按窗口保存，`SidebarView` 作为 `RenderOnce` 重建不会重播动画；每帧 `sync` 一次，只有 `is_running` 为真才 `request_animation_frame`，全部播完即停帧；`reduce_motion == true` 时所有状态瞬切并停止调度。
- **A18 滑行填充**：导航行、Bot 子行、底部账户行三组各一条 `GlideTransition`（180ms `ease_out_expo`，`DURATION_GLIDE = DURATION_BASE`）。首次出现先瞬移就位再淡入（Kettu `data-glide=false`）；指针在行间 2px 空隙时几何停在原处；离开容器才在最后一行淡出；悬停当前激活的导航行时滑行填充让位（`ownsFill`，停在激活行并透明度归零，移开后从该行继续滑）；底部单行填充只淡入淡出，不滑行。
- **A20 定位脉冲**：`RevealPulse` 在激活导航项真正换人时播一轮 950ms 有限脉冲（`pulse_opacity`：0→1(18%)→0.9(42%)→0），首帧只记录不播，播完停在 0 并停止调度。
- **A25 行尾工具**：新建会话快捷键与 Bot 移除按钮由 `InterruptibleTransition`（150ms `DURATION_FAST`）渐显；悬停行与定位填充的最后停留行分开记录，指针离开行或容器立即收起，隐藏期间按钮 `disabled`（不可误触）；Bot 移除按钮在分组折叠时禁用。
- **A26 分组标签与箭头**：分组标签悬停 120ms（`DURATION_XS`）提亮；箭头展开态随悬停渐显、折叠态常驻；方向切换用 200ms（`DURATION_FRAME_RISE`）淡入代替旋转。
- **A19 分组折叠**：`FoldGlide` 包装 `FoldTransition`（320ms 高度 `ease_fold` + 180ms 内容透明度），展开高度由 `on_children_prepainted` 实测；首次从收起态展开自 0 滑到实测高度，首帧即展开的折叠直接落位；完全展开且静止时交还自然高度（内容增删不被裁切）；收起期间内容 inert（`occlude` + 捕获阶段截断鼠标按下 + Bot 按钮禁用 + 悬停标记每帧清空），滑完才卸载。
- **测试覆盖**：`sidebar.rs` 单测覆盖填充几何、首次悬停淡入、行间滑行、空隙保持、离开淡出、激活行让位、工具 150ms 显隐、定位脉冲、标签悬停、折叠滑行、首次展开、收起清悬停、`reduce_motion` 瞬切、Bot 行数变化、共享原语守卫与 gpui 行网格。

#### 7.2.8 M7 用量与 Bot 真实数据（`pages.rs`、`shell/mod.rs`、`config.rs`）

- **用量页（`pages.rs` `UsagePage` / `UsageData` / `load_usage_snapshot`）**：
  - 数据源：`ShellView::read_usage_snapshot` 打开 `<config_root>/workbench/workbench.db`（`Db::open` + `migrate`，WAL + busy_timeout，只读聚合），经 `agents_db::TokenUsageRepo` 读取；进入用量路由与点击「刷新」时重新读取。
  - 窗口：今日（`day_start_ms(now)..now`）、最近 7 天（`today_start - 6 * DAY_MS..now`）、累计；按 UTC 日桶闭区间，与表内 `token_usage.date` 语义一致。
  - 展示：今日 / 最近 7 天 / 累计三张卡片（合计 + 输入 / 输出 / 记录数），明细表列出输入 / 输出 / 缓存读 / 缓存写 / 合计，最近 7 天按 Agent 与按模型的前 5 榜单（零 token 组丢弃，空 key 显示「未知 Agent」/「未知模型」）；数字用 `k` / `M` 紧凑格式。
  - 空态与错误态：空表显示「还没有 Token 用量记录」与「重新读取」；读取失败显示「无法读取本地用量库」与错误原因，不把读不到误报成没有用量。不展示估算数字、套餐额度或跨设备汇总。
- **Bot 配置（`crates/melody-core/src/config.rs`）**：`SidebarNavSettings.bot_agent_presets: BTreeMap<String, String>`（`#[serde(default)]` 向后兼容），`DEFAULT_BOT_AGENT_PRESET = "claude-code"`；`sanitize` 为列表内每个 Bot 补齐默认预设、清掉空白 / 孤儿预设；`add_bot` 分配最小空闲序号并写入默认预设；`remove_bot` 连带清预设；`set_bot_agent_preset` 空白按默认、非列表 Bot 忽略。旧配置（只有 `bots` 名称列表）载入后自动补齐默认预设。
- **Bot 页（`pages.rs` `BotPage` + `shell/mod.rs`）**：每行显示 Bot 名称、Agent 预设下拉（选项来自 `state.agent_catalog()`，目录为空时回退 `claude-code` / Claude Code）、「开始会话」与移除；`can_launch = active_workspace_id.is_some()`，没有活动工作区时按钮禁用并提示先添加工作区。`launch_bot` 把 `composer_agent_id` 设为该 Bot 的预设、导航到工作台并调用 `new_session_in_active_workspace` 新开草稿会话。M7 时副标题明确「开场提示词待工作台接口就绪后接入」——starter prompt 尚未接入（M14 已接入开场提示词并自动发送，见 §7.2.13）；侧栏 Bot 分组仍只做名称增删（启动入口在 Bot 页）。

#### 7.2.9 M10 工作流（`workflow.rs`、`home*.rs`、`view.rs`、`config.rs`）

- **定义与配置（`crates/melody-core/src/config.rs`）**：
  - `WorkflowStepConfig { id, name, prompt, agent_preset: Option<String>, approval_gate: bool }`；`WorkflowDefinition { id, name, description, steps }`；`WorkflowSettings { definitions, selected_id }` 挂在 `AppConfig.workflows`（`#[serde(default)]`）。
  - 内置模板 `builtin_workflows()` 三条：`builtin-plan-build-review`「方案 → 实现 → 审查」（需求拆解带人工确认 → 实现改动 → 审查验证）、`builtin-bugfix`「缺陷定位与修复」（复现定位 → 修复并验证带人工确认）、`builtin-docs-sync`「文档同步」（盘点差异 → 更新文档带人工确认）。
  - 上限：名称 80 字符、描述 2,000、步骤名 80、步骤提示词 20,000、每流最多 30 步、最多 50 条定义。`sanitize` 去空白 / 去重 id、空步骤 id 补 `step-N`、跳过空提示词、补齐缺失的内置模板、校验 `selected_id`；`upsert` / `remove`（内置模板不可删除）/ `select` 为配置层 API，M10 时没有内联步骤编辑器、定义通过 `config.json` 编辑（M16 已新增「设置 → 工作流」页与 `restore_builtin`，见 §7.2.14；首页仍无内联步骤编辑器）。
- **首页发起卡（`workflow.rs` `render_workflow_card`）**：仅 `HomeMode::Workflow` 时渲染在输入卡上方（`home_composer.rs`）。内容：工作流选择器（`PopupMenu` 列出全部定义，当前项打勾，选中写回 `workflows.selected_id`）、描述、步骤蓝图（序号 / 状态圆标、步骤名、可选 Agent 预设胶囊、人工确认徽标、提示词摘要）、摘要「N 步 · M 个人工确认」与「开始运行」按钮（无步骤 / 引擎不可用 / 已有活动运行时禁用）。没有可用定义时提示「还没有可用的工作流，请在配置里添加步骤。」
- **顺序执行状态机（`WorkflowRunner`，与 GPUI 解耦）**：
  - 阶段 `WorkflowRunPhase::{Running, AwaitingApproval, Completed, Cancelled, Failed(String)}`；步骤状态 `Pending / Running / AwaitingApproval / Done / Failed / Cancelled`；动作 `SendStep { index, prompt, agent_preset } / AwaitApproval { index } / Completed / Cancelled`。
  - `start_workflow_run` 先落库草稿会话，再建 runner 并派发第一步；每步经 `dispatch_prompt_with_agent` 发给当前会话（`agent_override` 取步骤的 `agent_preset`，不改 Composer 偏好），等 `TurnFinished` 后推进；带 `approval_gate` 的步骤在回合结束后暂停为 `AwaitingApproval`，用户点「继续」才进入下一步或完成；`stop_reason == "cancelled"` 或用户 Stop 会取消整条工作流（运行中还会发 `CancelTurn`）；引擎报错走 `on_workflow_error` 标记 `Failed`；同一时刻只允许一条活动运行（`workflow_run: Option<WorkflowRunner>`，保存在内存中，重启不保留）。
  - 工作流刚发出下一步时，同一批里的 `Status Idle` 不会把状态覆盖回空闲（`effective_status` 保持 `Running`）；运行期间用户按 Enter 的消息照常入队，不插进步骤之间。
- **运行进度条（`render_workflow_progress`）**：对话区顶部显示工作流名 + 进度摘要（`第 x/y 步 · 名称`、`等待确认 · 第 x/y 步 · 名称`、`全部步骤已完成`、`已停止`、`失败：原因`）+ 各步状态徽标；`Running` 显示「停止」，`AwaitingApproval` 显示「继续 / 停止」，结束态显示「关闭」（活动运行期间不能关闭）。
- **限制（M10 时）**：工作流定义通过 `config.json` 编辑（无内联步骤编辑器；M16 已新增设置页编辑器，见 §7.2.14）；步骤的 `agent_preset` 只在它是该会话的首条提示词（通常是第一步）时生效——引擎槽位在首条提示词时固定 `SessionKey`，后续步骤复用同一会话的 Agent；运行状态保存在内存中，重启不保留。

#### 7.2.10 M11 产物真实扫描 / 定时任务持久化 / Bot 预设（`pages.rs`、`shell/mod.rs`、`routines.rs`）

- **产物页（`pages.rs` `ArtifactsPage` / `ArtifactsData` / `scan_workspace_artifacts`）**：
  - 数据源：`ShellView` 按活动工作区 id 从 `<config_root>/workbench/workbench.db` 的 `WorkspaceRepo` 取根目录，再调用 `scan_workspace_artifacts(root, ARTIFACTS_MAX_ENTRIES)`；进入路由、点「刷新」、后退 / 前进回到可见路由时重新扫描。
  - 扫描规则：按修改时间倒序（同值按路径升序），最多 `ARTIFACTS_MAX_ENTRIES = 50` 条；跳过隐藏目录、`.git` / `.tower` / `node_modules` / `target` / `dist` / `build` 与符号链接；最大深度 8、最多访问 20,000 项，超限置 `truncated`；不可读子目录跳过，根目录本身不可读返回错误（`891799a`）。
  - 展示：相对路径（`/` 分隔）/ 大小（B / KB / MB / GB）/ 相对时间（刚刚 / N 分钟前 / N 小时前 / N 天前）；标题「产物」，副标题「当前活动工作区里最近修改的文件（真实扫描，不伪造条目）」，徽标「N 个文件」，工作区名 · 路径与刷新按钮，截断时注明。
  - 空态与错误态：无活动工作区「还没有工作区」；空目录 / 只有被跳过目录「工作区里还没有可展示的文件」；根目录不可读「无法读取工作区文件」+「重新扫描」；工作区记录缺失 / 读取失败给出中文错误状态。
  - 这是活动工作区的最近文件列表，不是 Kettu 的产物存储；M11 时不提供打开 / 预览（M18 已支持点击预览，见 §7.2.16）。
- **定时任务模型（`crates/melody-core/src/routines.rs`）**：
  - 持久化到 `<config_root>/routines.json`（原子写盘：`.tmp` + `fsync` + `rename`，与 `config.json` 分开）；`RoutineList { version: 1, routines }`，最多 200 条。
  - `Routine { id: "r-" + 12 位十六进制, name, prompt, schedule, agent_preset, enabled, last_run_ms, created_at_ms, updated_at_ms }`；名称留空时从提示词首行派生（最多 60 字符），名称上限 120、提示词上限 100,000；`schedule` 为 `Every { minutes: 5–720（默认 60） }` 或 `Daily { time: "HH:MM"（UTC，默认 09:00） }`；`agent_preset` 默认 `claude-code`。
  - `next_run_ms` / `is_due`：间隔任务从上次运行（从未运行则从创建时间）起算，满一个间隔即到期；每日任务在 M31 时按 UTC 墙钟（M38 起按 `timezone_offset_minutes` 的固定偏移墙钟解释，见 §7.2.32），当天计划时间已过且上次运行早于该时间时到期，创建时间晚于该次计划时间时不补跑；停用任务永不到期。`format_utc_minute` 输出 `YYYY-MM-DD HH:MM UTC`。
  - `RoutineList` 提供 `add / update / set_enabled / remove / record_run / due_routines` 与 `sanitize`；`RoutineStore` 提供 `load`（失败降级空列表）/ `read`（区分文件不存在、解析失败、读取失败）/ `save`。
- **定时任务页（`pages.rs` `RoutinesPage`）**：表单（名称、提示词、按间隔 / 每日时间切换、间隔分钟数或 `HH:MM` 输入、Agent 预设下拉、清空 / 取消编辑、添加任务 / 保存修改、错误行）；列表行（启用开关、名称、计划标签「每 N 分钟」/「每日 HH:MM UTC」、编辑 / 删除、提示词摘要、Agent、下次运行 / 上次运行 / 已停用 / 尚未运行）；徽标「N 个」；空态「还没有定时任务」。M11 时执行调度明确标注为未接入，M14 已接入（§7.2.13）。
- **Bot 页预设选择**：预设下拉始终列出当前绑定的预设（即使它不在本地 Agent 目录里），避免旧配置 / 已卸载 Agent 的 Bot 显示空白。

#### 7.2.11 M12 启动横幅竞态修复（`crates/agents-acp/src/client.rs`、`fake_agent.rs`）

- **问题**：pi-acp 0.0.35 / 0.0.36 在 `session/new` 响应里通过 `_meta.piAcp.startupInfo` 声明启动横幅原文，并用 `setTimeout(..., 0)` 在响应之后推送；引擎可能先发出首轮 prompt，此时 `turn_running()` 已为 true，仅靠「回合外过滤」会漏掉横幅。
- **修复**：`Inner.startup_info: StdMutex<Option<String>>` 记住 `session/new` / `session/load` 响应声明的原文；`agent_message_chunk` 到达时若正文与声明原文完全一致则精确丢弃一次（`consume_startup_info`），不依赖到达时机，也不误伤后续回答；未声明原文的 Agent 保留「回合外正文块丢弃」兜底；空正文直接忽略。
- **回归**：假 Agent 的 `session/new` 响应补上同样的 `_meta.piAcp.startupInfo`，`melody-engine` 的 `startup_banner_never_reaches_the_chat_or_history` 继续覆盖横幅在响应之后到达的竞态。

#### 7.2.12 M13 问候语轮换 / 22vh / 完全访问 / Shift+Tab / 离开过渡 / 顶栏 Harness（`home.rs`、`home_composer.rs`、`view.rs`）

- **问候语轮换（`home.rs`）**：
  - 时段 `GreetingPeriod`：5–11 早上、12–17 下午、18–22 晚上、其余深夜；时刻 `GreetingMoment`：从未开过会话 `First`、超过 7 天没开新会话 `Back`、深夜 `Late`（优先于星期）、周一早上 `Monday`、周五下午 `Friday`、周末 `Weekend`，其余回落到时段。
  - 文案：`First` →「你好，我是 Melody」；`Back` →「好久不见，Melody」；周一 / 周五 / 周末各 2 句；时段为「早上好 / 下午好 / 晚上好 / 夜深了，Melody」+ 2 句时段候选（共 3 句）。`pick_line_index` 避开上一次给同一 key 看过的句子；key 为 `period:moment`，同一 key 内保持稳定，换时段 / 时刻才重挑；随机种子来自系统时间（xorshift）。
  - 本地时区：Unix 调 `date +%z`、Windows 调 PowerShell `[TimeZoneInfo]::Local.GetUtcOffset`，进程内缓存一次，失败回退 UTC；`last_started_at` 取全部工作区会话 `created_at` 最大值。离开过渡期间冻结标题。
- **22vh 固定起点（`home_composer.rs`）**：`stage_top = (viewport_height * 0.22 - 8.0).max(56.0)`，页面 `justify_start` + `pt(stage_top)` + `pb(32px)`，对齐 Kettu `padding-top: max(56px, calc(22vh - 8px))`、`padding-bottom: 32px`；下方 Pickup / 工作流卡变化时标题与输入卡不跳动。
- **完全访问警示红与 `Shift+Tab`（`view.rs`）**：`FULL_ACCESS_MODES` 7 个 id（`bypassPermissions`、`agent-full-access`、`danger-full-access`、`dangerously-skip-permissions`、`yolo`、`full-access`、`bypass_permissions`）加 `danger-full-access-ask`；`is_full_access_look` 判定；模式胶囊在首页与贴底 Composer 都用警示红（`ButtonCustomVariant` 前景红 + 淡红悬停 / 按下），模式菜单里对应项用红字 + 三角警告图标。`Shift+Tab` 调 `cycle_composer_mode`：按 Agent 顺序循环，跳过完全访问模式（当前就在完全访问时下一步离开它），只有一个可选模式时不切；同步更新 Composer 偏好、下发 `SetSessionOption` 并推进模式形态代次。
- **首页离开过渡（`home.rs` / `home_composer.rs` / `view.rs`）**：首条消息发出时 `begin_leaving` 进入 180ms（`DURATION_BASE`、`ease_out`）过渡——标题上移 8px 淡出、Agent 胶囊下移 8px 淡出；过渡期间仍渲染首页（`show_home = new_conversation || leaving`，每帧 `request_animation_frame`），180ms 后 `finish_leaving` 切到对话流；`reduce_motion` 直接切走；`home_view_active` 把过渡期也算作首页，顶栏与终端条保持隐藏；换会话清掉旧过渡。
- **顶栏 Harness 开关与刷新（`a8bbeff`）**：主顶栏（`render_main_header`）提供 `wb-harness-toggle`（Wrench 图标、选中态、Tooltip「Harness 管理」）与 `wb-refresh`；开关切换右侧 380px Harness 面板（当前 Harness 选择器 + 内嵌 Agent 管理页），并持久化 `workbench.harness_panel_open`；没有工作区时面板也能打开且不挤出窗口。

#### 7.2.13 M14 Bot 开场提示词 / 30 秒定时调度 / 用量侧栏徽标（`routines_scheduler.rs`、`shell/mod.rs`、`pages.rs`、`sidebar.rs`、`config.rs`、`routines.rs`）

- **Bot 开场提示词**：
  - 配置：`SidebarNavSettings.bot_starter_prompts: BTreeMap<String, String>`（`#[serde(default)]`），上限 `BOT_STARTER_PROMPT_MAX_CHARS = 20_000`；`bot_starter_prompt` / `set_bot_starter_prompt`（去空白、截断、空白即清空、忽略不在列表里的 Bot）；`sanitize` 与 Bot 列表对齐，`remove_bot` 连带清掉提示词；旧配置无损升级。
  - 界面：Bot 页每行下方一个 56px 开场提示词输入框（草稿由 `ShellView.bot_prompt_inputs` 持有，跨重绘保留；每次变化写回配置）。
  - 启动：`launch_bot` 读取输入框（回退配置）→ 导航到工作台 → `WorkbenchView::launch_session_with_agent_and_prompt(preset, prompt)`：设置 `composer_agent_id`、在活动工作区新建草稿会话（成为当前活动会话）、把提示词填进 Composer 并 `send_prompt`；提示词为空时只开新会话；没有活动工作区或引擎不可用时不假装成功。`6ca56e2` 修复：发送后检查发送前捕获的 Composer 实体，避免贴底草稿让启动误判为未发送。
- **30 秒低频调度器（`routines_scheduler.rs` + `shell/mod.rs`）**：
  - 壳层启动时 `cx.spawn_in` 一个循环定时器，每 `ROUTINE_TICK_INTERVAL = 30s` 调一次 `tick_routines`；每次只做内存里的到期判断，无忙等，空闲 CPU 接近 0。
  - `plan_tick(list, now_ms, tick)` 返回到期任务与是否刷新用量徽标（每 `USAGE_BADGE_REFRESH_TICKS = 4` 个 tick 约 2 分钟刷新一次）；`record_launched` 只在 `launch` 返回 `true`（提示词真的交给引擎）时记录 `last_run_ms`，启动失败不假装运行过。
  - 到期任务经 `WorkbenchView::launch_session_with_agent_and_prompt(routine.agent_preset, routine.prompt)` 在活动工作区新开一个会话（该会话成为当前活动会话），按任务绑定的 Agent 发送提示词；成功后写回 `routines.json`，写盘失败保留内存里的 `last_run_ms` 避免下一个 tick 重复触发，并在表单下方显示错误；成功保存时清空 `routine_error`。
  - 定时任务页文案更新为真实调度说明（每 30 秒检查、到期新开会话、记录上次运行时间）。
- **用量侧栏徽标**：
  - `format_usage_badge(total)`：`≤ 0` 返回 `None`；`< 10,000` 显示原数；按一位小数四舍五入后不足 10,000 万显示 `万`，否则显示 `亿`；去掉多余的 `.0`（如 `980`、`9999`、`1万`、`1.2万`、`120万`、`1亿`、`3.3亿`；`99,999,999` 四舍五入为 `1亿`）。
  - `read_usage_badge` 读 `TokenUsageRepo::summary` 的累计总量（输入 + 输出 + 缓存读 + 缓存写），读取失败或零用量返回 `None`；侧栏「用量」行右侧以弱化文字显示，零用量隐藏；进入用量页 / 手动刷新 / 每 4 个调度 tick 刷新。

#### 7.2.14 M16 工作流设置页（`settings/workflows_page.rs`、`settings/mod.rs`、`settings/settings_view.rs`、`melody-core/src/config.rs`）

- **入口与页面**：新增 `SettingsEntry::Workflows`（标题「工作流」，key `workflows`，说明「内置模板、自定义步骤与当前工作流」，搜索关键词含工作流 / workflow / 模板 / 步骤 / 提示词 / agent / 预设 / 确认 / 闸门 / 自动化），加入 `SettingsSection::Application` 侧栏分组（位于 Agents 与通知之间；M53 前该页名为 Agent）；`SettingsView` 持有 `WorkflowsPage` 实体。M16 时 `SettingsEntry::ALL` 仍为 10 个带命令面板入口的页面、工作流页暂不列入（命令面板仍 24 条）；M20 已补「设置：工作流」命令，M23 起 `SettingsEntry::ALL` 扩为 12 项（含工作流与 MCP 服务器），见 §7.2.18。
- **页面结构**：顶部「工作流」分组显示当前工作流（名称 + 步数，未选择显示「未选择」）、定义总数与「新建工作流」按钮、错误 / 提示行；「全部工作流」分组列出每条定义：名称、内置模板 / 自定义徽标、当前徽标、说明、`N 步 · M 个确认闸门 · id`（改过的内置模板追加「已修改」），操作按钮「设为当前」（非当前项）、「编辑」、「恢复默认」（仅改过的内置模板）、「删除」（仅自定义）；空列表显示「还没有工作流定义。」。
- **编辑器**：新建生成未占用的 `custom-N` id 与一个空白步骤；编辑保留原 id。字段：名称、说明、步骤卡片（步骤名、提示词 Textarea、Agent 预设输入框（留空跟随当前 Agent）、人工确认闸门 Switch、删除步骤按钮（仅剩一步时禁用））、「添加步骤」「取消」「保存」；步骤 id 自动分配未占用的 `step-N`，最多 `MAX_WORKFLOW_STEPS = 30` 步。
- **校验与保存**：`validate_draft` 先于 `upsert` 给出中文错误（id 为空 / 内置模板 id 不可修改 / id 已存在 / 定义数达 `MAX_WORKFLOW_DEFINITIONS = 50` / 名称必填且 ≤ 80 字符 / 说明 ≤ 2,000 / 至少一步且 ≤ 30 步 / 每步名称必填且 ≤ 80、提示词必填且 ≤ 20,000）；`save_draft` 裁剪空白、空 Agent 预设归一为 `None`、编辑自定义工作流改 id 时移除旧 id，经 `WorkflowSettings::upsert`（内部 `sanitize`）写回，再经 `AppState::replace_config` 防抖落盘；保存成功提示「已创建工作流」/「已保存工作流」。
- **删除 / 恢复 / 选择**：`delete_workflow` 拒绝内置模板（「内置模板不可删除；如需还原请使用「恢复默认」」）；`restore_builtin_workflow` 调 `WorkflowSettings::restore_builtin`（新增配置层 API：把内置模板恢复为出厂内容，缺失时补回，返回内容是否变化；非内置 id 返回 `false`）；`select_workflow` 调 `WorkflowSettings::select` 写回 `workflows.selected_id`（删除当前选中项后 `sanitize` 回退到第一条）。所有改动经 `AppState::replace_config` 防抖落盘。
- **与首页的关系**：首页「工作流」档位的选择器与发起卡读取同一份 `workflows` 配置；设置页只编辑定义与当前选择，不改变运行状态机（仍为单活动运行、内存态、步骤 `agent_preset` 仅首条提示词生效）。

#### 7.2.15 M17 会话分叉 / 交接 / Worktree（`workbench/handoff.rs`、`chat.rs`、`view.rs`、`mod.rs`）

- **消息块携带数据库 id**：`Block::User` 与 `AssistantBlock` 新增 `message_id: Option<String>`（历史重建时填数据库消息 id，实时块为 `None`）；`ChatState::message_id_at` 取块对应消息 id，`live_fork_anchor` 返回「最后一个已落库历史消息 id + 锚点之后的实时消息数」（`ea0421f` 修复：不再用消息序号，避免长会话 / 未落库实时块少复制）。
- **分叉（`fork_session_at_block` / `handoff::fork_session`）**：
  - 入口：用户消息悬停显示分叉图标（`wb-fork-<index>`），助手消息悬停显示「分叉」文本；点击调用 `fork_session_at_block(index)`。这是本地数据库历史复制；主顶栏另有 M25「原生分叉」按钮走 Agent `session/fork`，见 §7.2.23。
  - 截断点：历史块按 `ForkPoint::MessageId`（`MessageRepo::list_through`，最多 500 条）；实时块按 `ForkPoint::LiveAfter { anchor, live }`（锚点前历史 + 锚点后前 `live` 条实时消息；数据库不足 `live` 条说明被点实时块尚未落库，返回「这条消息尚未保存，稍后再分叉」，不建空壳会话）；长会话取最近 500 条历史而不是最老 500 条。
  - 新会话：同工作区、同 Agent，标题加「 · 分叉」（空标题为「分叉会话」），沿用 `model` / `reasoning_effort` / `mode`；不继承 `acp_session_id`，不写 `parent_session_id`（避免被当成委托子会话从侧栏消失）；复制消息保留正文 / 思考 / 工具卡 / 内联 diff / UI 渲染 / 输入输出与缓存 token / `created_at`，换新消息 id 与归属会话；消息复制失败时删除刚建的会话。
  - 错误：草稿会话提示「当前会话尚未保存，先发送一条消息再分叉」；存储不可用 / 找不到会话 / 对话流未加载 / 数据库打开失败都在当前对话流给出中文提示（`report_session_error`）。
  - 成功后 `reload` 并 `select_session` 打开分叉会话。
- **交接（`handoff_to_agent` / `handoff::handoff_prompt`）**：
  - 入口：对话页主顶栏「交接」按钮（`wb-header-handoff`，Split 图标 + 下拉箭头），下拉列出已安装且未禁用的 Agent，当前 Agent 显示「（当前）」并禁用；没有对话正文或没有活动工作区时按钮禁用。
  - 行为：从当前对话取最近 `HANDOFF_MAX_LINES = 24` 条非空用户 / 助手正文（从尾部倒取），单条最多 `HANDOFF_MAX_CHARS = 4,000` 字符（超出追加「…（已截断）」），拼成带「你正在接手另一个 Agent 的会话」与「## 你的任务」的提示词；经 `launch_session_with_agent_and_prompt` 在活动工作区新建会话、切到目标 Agent 并发送；新会话标题改为「 · 交接」（空标题「交接会话」）。
  - 失败：没有可交接内容提示「当前会话还没有可交接的内容」；没有活动工作区或引擎不可用提示「无法交接：没有活动工作区或引擎不可用」，不新建会话。
- **新 Worktree 会话（`new_session_in_new_worktree` / `handoff::next_worktree_target`）**：
  - 入口：对话页主顶栏分支图标按钮（`wb-header-worktree-session`），要求有活动工作区且引擎可用。
  - 校验：当前工作区根目录必须存在 `.git`（主仓库目录或 Worktree 的 `.git` 文件），否则提示「当前工作区不是 Git 仓库，无法创建 Worktree」；已有待创建目标时提示「正在创建 Worktree <name>，请稍候」并忽略重复点击。
  - 目标：分支 `melody/wt-<n>`、路径 `<父目录>/<仓库目录名>-worktree-<n>`，跳过当前分支 / 分支列表 / Worktree 列表已占用的分支与已存在目录；发送 `EngineCmd::Git(GitCmd::CreateWorktree { root, branch, path })`。
  - 完成：`GitOutcome::Worktrees` 到达时只有 `pending_worktree` 目录真实存在才 `open_workspace_session(path)`（先到的 `ListWorktrees` 响应不算完成）；`open_workspace_session` 把目录注册为新工作区、重载并新建草稿会话、关闭上下文面板；`WorkspaceError { action: "新建 Worktree" }` 清掉等待状态并在对话流提示「新建 Worktree 失败：…」。

#### 7.2.16 M18 产物预览 / 会话看板（`shell/artifacts_preview.rs`、`shell/pages.rs`、`shell/mod.rs`、`workbench/view.rs`）

- **产物预览（`artifacts_preview.rs` + `ArtifactsPage`）**：
  - 入口：产物列表行可点击（`kettu-artifact-row-<path>`，悬停高亮 + 右箭头），点击经 `open_artifact_preview` 读取并打开预览；预览页头部显示「返回列表」、相对路径、文件大小、「刷新」与「关闭」，徽标「预览」；渲染路径不读磁盘，只在点击 / 刷新时调用 `load_preview`。
  - 分类（`classify_preview`，M18 时）：`md` / `markdown` / `mdx` → Markdown；`rs` / `ts` / `tsx` / `js` / `json` / `toml` / `yaml` / `html` / `css` / `sh` / `py` / `go` / `sql` / `xml` / `svg` / `lock` 等 → 代码；`txt` / `log` / `csv` / `rst` / `tex` 与 `README` / `LICENSE` / `Makefile` / `Dockerfile` / `.gitignore` 等无扩展名文件 → 纯文本；`png` / `jpg` / `jpeg` / `webp` / `gif` → 图片；其余 → 未知（嗅探前缀）。M39 起 `csv` / `tsv` 拆为 `Csv` / `Tsv` 表格类别、`html` / `htm` 拆为 `Html` 只读源码类别，见 §7.2.33。
  - 上限与截断：文本 / Markdown / 代码最多读取 `PREVIEW_TEXT_MAX_BYTES = 256 KiB`，超出只保留合法 UTF-8 前缀并显示「文件较大，仅显示前 256 KB（共 …）」；图片超过 `PREVIEW_IMAGE_MAX_BYTES = 8 MiB` 不读取内容，显示「文件过大」说明；未知扩展名先读前缀，含 NUL 或前缀非法 UTF-8 按二进制处理，否则按纯文本预览。
  - 图片：校验文件头（PNG / JPEG / GIF87a / GIF89a / RIFF…WEBP），不符显示「文件内容不是有效的 <格式> 图片」；通过后交给 GPUI 解码，最大显示高度 420px、`ObjectFit::Contain`。
  - 诚实说明：二进制显示「二进制文件」与大小；超大图片显示「文件过大」与上限；路径不安全（绝对路径 / `..` / `.`）、非普通文件、读取失败显示「无法预览」与原因；空文件显示「（空文件）」。
  - 刷新：`reload_artifacts_preview` 在刷新产物列表时重读当前预览；文件已不在列表或没有工作区时关闭预览。
- **会话看板（`pages.rs` `map_session_board` / `session_board_section` + `shell/mod.rs` `read_session_board_snapshot`）**：
  - 数据源：`ShellView::refresh_session_board` 读取 `<config_root>/workbench/workbench.db` 的 `WorkspaceRepo::list(0, 500)` 与 `SessionRepo::list(0, 500)`（只读查询，不跑 migrate），并合并工作台内存实时状态 `WorkbenchView::statuses`（`pub(crate)`）；数据库文件不存在时返回空看板（不是错误），读取失败显示「无法读取会话看板」与原因。
  - 映射：排除委托子会话（`parent_session_id` 非空）；按 `updated_at` 倒序（同值按会话 id 倒序）；M18 时最多 `SESSION_BOARD_MAX_ENTRIES = 20` 条并置 `truncated`（M42 起常量改为 50，并加入搜索 / 筛选 / 排序 / 工作区筛选，见 §7.2.35）；标题空回退「未命名会话」，工作区缺失标注「未知工作区」；状态优先取实时状态，缺省回落落库状态；中文标签「运行中 / 等待审批 / 空闲 / 失败」。
  - 展示与交互：总览页在统计卡片与操作按钮下方显示「会话看板」区块（标题 + 「N 个会话」徽标 + 「刷新」）；每行状态点 + 状态标签 + 标题 + 工作区名 + 相对更新时间 + 箭头，点击经 `resume_board_session` 进入工作台并 `select_session` 切换 / 继续；空态「还没有会话」+「新建会话」；截断时注明最多展示 20 条（M42 起为 50 条并注明筛选 / 搜索 / 排序只作用于已读取快照）。
  - 刷新时机：进入总览路由（含后退 / 前进）、点「刷新」、停留在总览页时每 30 秒调度 tick；其他路由不做数据库读取。

#### 7.2.17 只读数据库迁移竞态修复（`shell/mod.rs`）

- **问题**：`read_usage_badge`（经 `open_usage_repo`）与 `read_artifacts_snapshot` 在启动期对 `workbench.db` 调用 `Db::migrate()`，与引擎线程打开 / 迁移同一个数据库并发抢写锁，可能导致引擎初始化失败、Agent 目录为空。
- **修复**：只读打开（`open_usage_repo`、`read_artifacts_snapshot`、M18 的 `read_session_board_snapshot`）只做查询，不再调用 `migrate()`；迁移由 `WorkbenchStore::open` / 引擎线程负责（`handoff::open_workbench_db` 用于分叉写入，仍会 `migrate()`，因为分叉需要读写消息表）。

#### 7.2.18 M20 / M23 命令面板（`command_palette.rs`、`shell/mod.rs`、`settings/mod.rs`）

- **命令目录**：`COMMANDS` 从 24 条扩到 31 条（M20 加 6 条、M23 加 1 条），分类计数为导航 20 / 外观与视图 8 / 工具与系统 3（M46 再加「切换分屏」1 条，共 32 条、外观与视图 9；见 §7.2.39）；`catalog_is_grouped_and_has_no_duplicate_ids` 增加标题唯一性断言。
- **M20 新增命令**：
  - 5 个 Kettu 原生页面入口（`CommandCategory::Navigation`）：`OpenOverview`「总览」、`OpenArtifacts`「产物」、`OpenRoutines`「定时任务」、`OpenUsage`「用量」、`OpenBot`「Bot 快捷启动」，各带中文副标题与中英文搜索关键词；执行时 `ShellView` 调 `navigate_to(ShellRoute::{Overview, Artifacts, Routines, Usage, Bot})`。
  - `OpenSettingsWorkflows`「设置：工作流」（副标题「内置模板、自定义步骤与当前工作流」），执行时 `open_settings_entry(SettingsEntry::Workflows)`；M20 时工作流页尚未列入 `SettingsEntry::ALL`，命令面板单独补入口。
- **M23 新增命令**：`OpenSettingsMcpServers`「设置：MCP 服务器」（副标题「配置注入会话的 stdio / http / sse MCP 服务器」，关键词含 mcp / mcp server / 服务器 / stdio / http / sse / 工具 / 模型上下文），执行时 `open_settings_entry(SettingsEntry::McpServers)`。
- **`SettingsEntry::ALL` 扩为 12 项**：顺序与侧栏分组一致——应用分组 10 项（常规、外观、对话、Agent、MCP 服务器、工作流、通知、布局与标签页、快捷键、关于）+ 数据与隐私分组 2 项（配置导入导出、重置与清理）；`all_static_entries()` 不再额外追加工作流 / MCP 页。`catalog_covers_every_settings_page` 对账 12 个设置页命令，`catalog_covers_every_kettu_page` 对账 5 个页面命令，`filter_commands` 按标题 / 英文别名都能把对应命令排在第一位。
- **边界**：命令面板仍只有内置目录，没有用户自定义命令或别名编辑（M43 起已有持久化的「最近使用」分组，最多 8 条，只记录内置命令 key 并可解析当前目录中的命令，见 §7.2.36）；插件动态命令仍由已启用插件提供。

#### 7.2.19 M21 MCP 服务器设置页与引擎注入（`settings/mcp_page.rs`、`melody-core/src/config.rs`、`melody-engine/src/engine.rs`、`runtime.rs`、`types.rs`、`workbench/view.rs`）

- **配置模型（`melody-core/src/config.rs`）**：
  - `McpServerTransport::{Stdio, Http, Sse}`（`#[serde(rename_all = "lowercase")]`，反序列化对未知字面量宽容回退 stdio；`parse` 接受 `streamable-http` / `streamable_http` / 大小写变体）。
  - `McpServerSettings { id, name, transport, command, args, env, url, enabled }`（`#[serde(default)]`，`enabled` 默认 `true`）；上限常量 `MAX_MCP_SERVERS = 64`、名称 80、id 64、命令 1024、url 2048、单个参数 1024、参数 64 个、环境变量 64 个。
  - `validate()` 给出中文原因：名称必填；stdio 必须有 command；http / sse 必须有 `http://` 或 `https://` 地址。`sanitize()` 裁剪空白 / 截断越界字段、丢弃空参数与空环境变量、按传输方式清掉无关字段（stdio 清 url，远程清 command / args / env），返回条目是否仍有效；`sanitize_mcp_servers` 丢弃无效条目、按 id 去重（保留第一条）并截断到 64 条。
  - `AppConfig.mcp_servers: Vec<McpServerSettings>`（`#[serde(default)]`），`AppConfig::normalize()` 调用 `sanitize_mcp_servers`；`enabled_mcp_servers()` 返回启用条目。
- **设置页（`settings/mcp_page.rs`）**：
  - 入口 `SettingsEntry::McpServers`（标题「MCP 服务器」，key `mcp-servers`，说明「配置注入会话的 stdio / http / sse MCP 服务器」，搜索关键词含 mcp / mcp server / 服务器 / stdio / http / sse / 工具 / tool / 插件桥），加入 `SettingsSection::Application`（位于 Agents 与工作流之间；M53 前该页名为 Agent）；`SettingsView` 持有 `McpPage` 实体。
  - 列表：每行显示名称、传输方式徽标、已启用 / 已停用徽标、`endpoint · id`（stdio 为命令 + 参数，远程为 url），以及启用开关（关闭后保留配置但不注入新会话）、编辑、删除；空态「还没有 MCP Server。点击「添加服务器」配置本地 stdio 或远程 http / SSE 服务器。」；顶部显示已配置数量与「添加服务器」按钮。
  - 编辑器：标题「新建 MCP Server · mcp-N」/「编辑 MCP Server · id」；字段为名称、传输方式 Tab（stdio / http / sse）、stdio 的启动命令 / 参数 Textarea / 环境变量 Textarea（每行 `KEY=VALUE`，`#` 注释与空行忽略）或远程地址、启用开关、取消 / 保存。新建自动分配未占用的 `mcp-N` id；编辑保留原 id。
  - 校验与保存（纯数据函数，便于单测）：`validate_draft` 检查名称必填且 ≤ 80、`melody` 保留给插件桥、id / 名称在列表内唯一、stdio 必填命令、http / sse 必填 url；`parse_args` 按 shell 规则分词（引号保留空格、反斜杠转义，未闭合 / 未转义完整给出中文错误）；`parse_env` 对缺 `=` / 缺名称的行给出带行号的错误；`save_draft` 编辑时内容未变返回 `false`，新建超过 64 条报错；`delete_server` / `toggle_server` 对不存在的 id 报错。
- **工作台推送（`workbench/view.rs`）**：`WorkbenchView` 持有 `mcp_servers` 并观察 `AppState`，配置变化时经 `EngineCmd::SetMcpServers { servers }` 推给引擎；`mcp_server_configs` 只转换启用条目（stdio 要求 command 非空，带 args / env；http / sse 转远程 `McpServerConfig`）。
- **引擎注入（`melody-engine`）**：
  - `EngineConfig.extra_mcp_servers` + `with_mcp_servers`；`Engine::new` 与 `EngineCmd::SetMcpServers` 都经 `sanitize_extra_mcp_servers` 过滤：跳过保留名 `melody`、`validate()` 失败与重名条目（保留第一条）。
  - 建会话时 `session_mcp_servers` 把用户启用的服务器排在前面、插件桥 `melody` 固定追加在后，一起写入 ACP `session/new` 的 `mcpServers`；没有插件桥时只注入用户服务器。
- **边界**：没有 OAuth 一键授权、JSON 批量导入或从其他客户端配置导入；远程服务器只支持 http / sse 地址，不管理凭据；改动保存后只对新会话生效；`melody` 名称保留给插件桥。M44 已补齐连接测试 / 工具列表探测（stdio / http / https；只读探测不注入工具），M55 再补齐旧版 `sse` 传输探测，见 §7.2.37 / §7.2.47。

#### 7.2.20 M22 外部 Agent 会话导入（`workbench/import.rs`、`workbench/store.rs`、`workbench/view.rs`、`agents-acp/src/history.rs`）

- **入口与面板**：工作台侧栏「会话」标题行（`wb-sidebar-import-sessions`）与对话页主顶栏（`wb-header-import-sessions`）各有一个「导入会话」按钮，切换右侧 420px 导入面板（`wb-import-panel`）；打开时在后台扫描本机外部 Agent 历史（`cx.background_executor().spawn`，只读），已有扫描在跑时不重复启动；扫描代次 `scan_seq` 只接受最新一次结果。
- **扫描范围（`agents-acp/src/history.rs`）**：`scan_transcripts` 复用 26 个本地历史解析器（Claude Code、Codex、Gemini、Qwen、Antigravity、Cline、Roo、Cursor、OpenCode、Aider、Goose、Copilot、Droid、Trae、Zcode、Minimax、Hermes、Pi、Kimi、OpenClaw、Command Code、Kiro、Qoder、Grok、Crush、Amp），单次最多处理 200 个候选文件（`MAX_FILES`）、每条会话最多保留最近 2,000 条消息（`MAX_MESSAGES`）；解析失败、空会话与超限文件计入 `skipped_files` 并在面板底部注明「已跳过 N 个无法读取的文件（原因）」。
- **面板内容**：头部「导入会话」+ 关闭；工具栏说明「选择一条外部会话，导入到当前工作区。」+「刷新」（扫描中显示「扫描中…」并禁用）；Agent 筛选芯片「全部 N」+ 每个 Agent 的展示名与会话数（按会话数倒序、同数按展示名排序，再次点击同一 Agent 回到全部）；会话列表按最近活动倒序，每行显示标题、Agent 胶囊、「已导入」徽标、相对更新时间 / 日期（刚刚 / N 分钟前 / N 小时前 / N 天前 / 日期）、消息数与源文件路径；底部显示「导入到：<工作区名>」与「导入会话」按钮（已导入时按钮文案为「已导入」）。扫描中 / 扫描失败 / 没有可导入会话各有居中状态与「重新扫描」。
- **导入行为（`WorkbenchStore::import_transcript_session`）**：
  - 单选一条会话后导入到当前活动工作区；`build_import` 生成会话（`agent_id`、标题为空时回退文件名 /「未命名会话」、`external_path`、`created_at` / `updated_at` 取消息时间或会话更新时间）与消息（正文、思考、工具调用卡片、时间缺失回退会话更新时间），消息整批在一个事务里落库；消息写入失败时删掉刚建的会话，不留空壳。
  - 去重：同一 `external_path` 只允许导入一次（`SessionRepo::get_by_external_path`），重复导入提示「该会话已导入（标题）」；`imported_external_paths` 为面板标记「已导入」。
  - 成功后重载工作台并 `select_session` 打开导入的会话；没有活动工作区、工作台存储不可用、选中的会话已不在扫描结果中分别给出中文错误。
- **边界**：M22 时单选、无消息预览 / 编辑；只导入到当前活动工作区；按源文件路径去重，不能重复导入或增量同步；不写回源 Agent，也不继承源 Agent 的会话 id（导入后是本地数据库历史）。M45 已补齐前 20 条消息预览、多选批量导入（单次上限 20）、已导入项不可勾选与「隐藏已导入」展示筛选，仍没有全文预览 / 编辑或增量同步，见 §7.2.38。

#### 7.2.21 M24 引擎运行中插话与原生分叉（`melody-engine/src/engine.rs`、`types.rs`、`agents-acp/src/client.rs`、`workbench/view.rs`）

- **引擎命令（`EngineCmd`）**：
  - `SteerPrompt { session_id, text }`：后台调用 ACP `steer`，结果经 `SlotEvent::SteerDone` → `EngineEvent::SteerOutcome { session_id, outcome, error }` 回传，不阻塞命令循环；空文本、分叉进行中直接返回错误。
  - `ForkSession { session_id, external_path, seed, auto_seed }`：后台调用 ACP `fork`，结果经 `SlotEvent::ForkDone` → `EngineEvent::ForkOutcome { session_id, outcome, error }` 回传；只在会话已存在、未启动中、无运行中回合、无进行中分叉时允许，否则给出中文错误。
- **ACP 层（`agents-acp/src/client.rs`）**：
  - `steer`：空文本报错；当前没有运行中回合返回 `SteerOutcome::NotRunning`；Agent 允许并发 prompt 时以 `send_prompt_background` 投递并返回 `Delivered { request_id }`；否则把文本放进队列并返回 `Queued { position }`（不假装成功）。
  - `fork`：先尝试 `session/fork`（成功为 `ForkMethod::Native`）；方法不存在时降级：有 `external_path` 且文件存在则复制 transcript 到新会话目录并 `session/load`（`LoadedCopy`），加载失败继续降级为 `session/new` + 摘要种子（`NewSessionWithSeed`，`auto_seed` 时立刻发送种子）。
- **引擎结果类型（`melody-engine/src/types.rs`）**：`SteerResult::{Delivered { request_id }, Queued { position }, NotRunning}`；`ForkMethod::{Native, LoadedCopy, NewSessionWithSeed}`（`as_str` / `label`：原生 Fork / 复制历史后加载 / 新会话 + 摘要种子）；`ForkResult { session_id, method, seed_prompt }`。
- **并发保护（`engine.rs`）**：槽位新增 `fork_pending`；分叉进行中暂缓 `pump` 与新 prompt（入队等待）、拒绝并发分叉与 `set_*` 选项修改（回 `OptionApplied` 错误「会话正在分叉，请稍候。」）、拒绝 `SteerPrompt`；`ForkDone` 成功后 `detach_client` 摘掉源会话客户端（撤销桥 token、停流、置空闲），下一次发消息按原 `acp_session_id` 重新续接，再 `resume_pending` 下发积压 prompt；失败时清 `fork_pending` 并回错误。
- **工作台通知（`aa9f517`，`workbench/view.rs`）**：`EngineEvent::SteerOutcome` 在当前对话流给出中文通知——`Delivered`「已插话，Agent 会在当前回合处理」、`Queued { position }`「已排队（第 N 位），将在当前回合结束后处理」、`NotRunning` / `None`「当前没有运行中的回合，未发送插话」、错误「插话失败：…」；`ForkOutcome` 给出「已分叉会话（原生 Fork / 复制历史后加载 / 新会话 + 摘要种子）」「分叉失败：…」或「分叉未返回结果」（M25 起成功通知追加新会话 id 与种子提示词未发送说明，失败通知指向消息块「分叉」本地历史回退，见 §7.2.23）。
- **边界**：引擎与 ACP 层的并发保护与三级降级成立；工作台 UI 入口由 M25 接入（顶栏「原生分叉」与排队卡片「立即引导」，见 §7.2.23）。分叉只在会话空闲时允许；运行中插话是否真正投递给模型取决于 Agent 是否支持并发 prompt（不支持时由引擎排队）。

#### 7.2.22 引擎启动数据库重试（`9022b62`，`melody-engine/src/runtime.rs`、`workbench/view.rs`）

- **问题**：Release 启动时 UI 侧只读用量查询与引擎线程的 `open_db` / `migrate` 重叠，SQLite WAL / 迁移在极短时间窗内可能返回 busy，导致引擎线程因一次瞬时锁冲突直接退出、Agent 目录为空。
- **修复**：`open_db` 对 `Db::open` + `migrate` 最多重试 5 次（每次失败间隔 100ms），全部失败才返回最后一次错误；工作台收到空 `session_id` 的 `EngineEvent::Error` 时额外 `tracing::warn!` 记录「引擎启动失败」。

#### 7.2.23 M25 队列「立即引导」与顶栏「原生分叉」（`12eff55`，合并 `7dbb2f7`；`workbench/view.rs`）

- **状态**：`WorkbenchView` 新增 `pending_steer: HashMap<String, u64>`（会话 → 在途插话的排队消息 id，同会话一次只允许一条在途）与 `pending_fork: HashSet<String>`（该会话原生分叉进行中）；测试构建另有 `sent_commands` 记录下发的 `EngineCmd`（`send_engine` 统一发送与记录）。
- **顶栏「原生分叉」按钮（`wb-header-native-fork`）**：
  - 位置：主顶栏「交接」下拉与「在新 Worktree 中新建会话」之间（首页态主顶栏隐藏，入口随主顶栏一起不显示）；Split 图标 + 标签「原生分叉」（在途时改「分叉中…」），Tooltip「原生分叉（Agent session/fork，不支持时由引擎降级并如实回报）」。
  - 可用条件：活动会话存在且已保存（不是草稿）、引擎可用、当前会话没有 `Running` / `WaitingApproval` 回合（`session_is_running` 同时检查 `chats` 与 `statuses`）、且不在 `pending_fork` 中；不满足时按钮禁用。
  - `fork_session_native` 守卫：无活动会话提示「没有可分叉的会话」；引擎不可用「引擎不可用，无法原生分叉」；草稿会话「当前会话尚未保存，先发送一条消息再分叉」；已在途直接忽略；回合运行中 / 等待审批「当前回合仍在运行，请先停止或等待结束后再分叉」。通过后记入 `pending_fork` 并下发 `EngineCmd::ForkSession { session_id, external_path: None, seed: None, auto_seed: false }`（固定不带外部 transcript 与 seed）。
  - `ForkOutcome` 处理：先 `pending_fork.remove`；错误提示「分叉失败：{error}（可用消息上的「分叉」复制本地历史）」；成功提示「已分叉会话（{method.label()}）· 新会话 {result.session_id}」，`seed_prompt.is_some()` 时追加「；种子提示词未发送」；无结果无错误提示「分叉未返回结果」。只写入当前对话流的 Notice，不自动 `reload` / 切换 / 打开新会话。消息块悬停「分叉」（本地数据库历史复制，§7.2.15）保持可用作为回退。
- **排队卡片「立即引导」（`wb-queue-steer-<id>`）**：
  - 显示条件：`engine_ready && running && !paused && !pending_steer && row.attachments == 0`——引擎可用、会话正在运行或等待审批、队列未暂停、该会话当前没有在途插话、该条排队消息不带附件；显示为卡片行尾的「立即引导」文本操作（主色 11px 文字、悬停背景高亮、左键按下触发）。
  - `steer_queued(session_id, id)`：该会话已有 `pending_steer`、找不到对应排队项、该条带文件或图片、引擎不可用时直接返回；否则记入 `pending_steer(session_id, id)` 并下发 `EngineCmd::SteerPrompt { session_id, text }`。
  - `SteerOutcome` 处理：先取出 `pending_steer`；无错误且结果为 `Delivered` / `Queued` 时视为引擎已接管，按原中文提示（「已插话，Agent 会在当前回合处理」/「已排队（第 N 位），将在当前回合结束后处理」）并经 `remove_queued_entry` 从本地队列摘掉该条（队列空了顺带清掉暂停标记），避免回合结束被普通派发重复发送；`NotRunning` 时提示「当前没有运行中的回合，未发送插话」、保留排队项，若队列未暂停则立即 `dispatch_next_queued` 按原有排队行为派发；错误时提示「插话失败：{error}」并保留排队项；无结果且无错误时也提示「当前没有运行中的回合，未发送插话」但不触发立即派发。
- **限制**：原生分叉只在会话已保存、空闲（非运行中 / 等待审批）、引擎可用且无在途分叉时可用，成功后只提示方法与新会话 id、不自动打开新分叉会话，入口不提供 `external_path` / `seed` / `auto_seed`；「立即引导」只在运行中 / 等待审批且队列未暂停时出现，带附件的排队消息没有该入口（`SteerPrompt` 只携带文本，避免静默丢附件），同会话一次一条在途；Composer 上仍没有独立的运行中插话按钮。
- **测试**：`workbench/view.rs` 新增 `queued_prompt_steer_button_dispatches_and_handles_outcomes`（点击下发 `SteerPrompt`、在途标记、`Delivered` / `Queued` 摘队列、`NotRunning` / 失败保留队列与对应提示、带附件条目不显示「立即引导」）与 `native_fork_button_dispatches_and_surfaces_outcome`（点击下发 `ForkSession`、`pending_fork` 标记、原生 / 降级成功提示与种子未发送说明、失败提示含本地历史回退、运行中拒绝且不下发）。

#### 7.2.24 M28 工作台两栏分屏（`40c12e6`，合并 `b8acf37`、`c4e10a5`；`shell/split_pane.rs`、`shell/mod.rs`、`shell/workbench/view.rs`）

- **状态与纯函数（`split_pane.rs`）**：常量 `SPLIT_RATIO_DEFAULT = 0.5`、`SPLIT_RATIO_MIN = 0.25`、`SPLIT_RATIO_MAX = 0.75`、`SPLIT_DIVIDER_WIDTH = 6.0`、`SPLIT_MIN_PANE_WIDTH = 240.0`；`clamp_ratio` 夹到 `0.25..=0.75` 且非有限值回退 `0.5`；`ratio_for_drag(start_ratio, delta_x, extent)` 按 `start_ratio + delta_x / extent` 换算，`extent <= 0` 或非有限时保持原比例；`ratio_for_extent(ratio, extent)` 在容器够宽时进一步保证两栏都不窄于 240px，容器太窄、两个下限冲突时退回 `0.25..=0.75`。`SplitPaneState` 持有 `open`、`ratio`、拖拽起点 `drag_origin: Option<(f32, f32)>` 与 `drag_started`（区分「按下未越过阈值」与「拖拽结束但松手丢失」），提供 `open` / `close` / `toggle` / `begin_drag` / `drag_to`（同一像素内比例变化小于 `1e-4` 不触发重绘）/ `end_drag`；`close` 清掉拖拽起点；状态只在内存里，不写配置、不引入动画。
- **渲染（`render_split_pane`）**：`h_flex` 根容器（`wb-split-root`）：主窗格（`wb-split-primary`）按 `ratio_for_extent(ratio, extent)` 的 `relative` 宽度占宽；6px 分隔条（`wb-split-divider`，`cursor_col_resize`，悬停 / 拖拽主色高亮）；次窗格（`wb-split-secondary`）`flex_1` 占剩余宽度并裁切溢出。容器上覆盖一层透明 `canvas` 把实测宽度回填给 `Rc<Cell<f32>>` 并在宽度变化时请求下一帧重绘，供拖拽换算比例。
- **壳层接线（`shell/mod.rs`）**：`ShellView` 新增 `workbench_split: SplitPaneState`、`workbench_secondary: Option<Entity<WorkbenchView>>`、`split_extent: Rc<Cell<f32>>`。`render_workbench_card` 在分屏打开且次窗格存在时并排渲染主窗格与次窗格，否则单窗格渲染主工作台（仅 `ShellRoute::Workbench` 路由使用）。`toggle_workbench_split`：打开时按需以 `WorkbenchView::new_compact` 创建次窗格实体并注入关闭回调，同步主窗格 `set_split_open(true)`；关闭时 `close_workbench_split` 释放 `workbench_secondary` 并把主窗格 `split_open` 置 `false`（次窗格引擎与终端随实体析构回收，`shutdown_workbench_terminals` 也会关闭次窗格）。拖拽接线：分隔条按下调用 `begin_split_drag`（记录按下指针 X 与当前比例，不 `cx.notify()`，避免按下后阈值前重绘清掉起点）；根容器 `on_drag_move` 走 `drag_split_divider`（按 `split_extent` 换算，比例真变化才 `cx.notify()`）；`on_mouse_up` / `on_mouse_up_out` 走 `end_split_drag`；`Render` 每帧兜底：`drag_started && !cx.has_active_drag()` 时结束拖拽。
- **顶栏分屏控制（`workbench/view.rs`）**：`WorkbenchView` 新增 `compact`、`split_open`、`split_toggle`、`split_close`，以及 `new_compact` / `set_split_toggle` / `set_split_close` / `set_split_open`。`render_split_control`：主窗格渲染 `wb-header-split`（Split 图标，`selected(split_open)`，Tooltip 随状态为「分屏」/「关闭分屏」，位于上下文面板开关与终端按钮之间），紧凑窗格渲染 `wb-header-split-close`（X 图标，Tooltip「关闭分屏」）；回调直接以 `&mut App` 调用壳层处理器，不包 `weak.update`，避免处理器更新同一 `WorkbenchView` 时嵌套租借 panic（`c4e10a5`）。主顶栏在首页 / 草稿态原本隐藏，M28 起 `compact || split_open` 时主窗格也保留主顶栏，紧凑窗格始终保留顶栏，保证分屏开关与关闭按钮在新建对话页可达。
- **紧凑次窗格语义（`workbench/view.rs`）**：`new_compact` 经 `build(..., compact = true)` 启动独立引擎句柄（自己的会话 / 引擎 / 终端状态，沿用同一 `app_state` 与数据库路径）；不向 `AppState` 安装全局引擎命令（主窗格保留）、不调用 `window.focus` 抢焦点；初始化后清空 `active_session` 与 `draft_session`（从空会话开始，不复制主窗格选中会话，避免两个引擎同时写同一会话）；`persist` 在紧凑模式下直接返回（不覆盖主窗格持久化的选中工作区 / 会话）；侧栏体在紧凑模式下返回空元素（隐藏工作区 / 会话树）。
- **边界**：只支持两栏（主窗格 + 紧凑次窗格），不支持 3 栏以上或嵌套分屏（紧凑窗格顶栏只有关闭按钮，无分屏开关）；M28 时分屏开关与比例只保存在 `ShellView` 内存中、不写配置、重启回到关闭与默认 `0.5`；M46（`14b8a73`）起开关与比例持久化到 `WorkbenchSettings`（`split_open` / `split_ratio`，加载 / 保存时钳在 `0.25..=0.75`，关闭保留上次比例）并在启动时恢复，新增 `⌘\` / `Ctrl+\` 快捷键、View 菜单与命令面板「切换分屏」入口，见 §7.2.39；拖拽不引入动画；比例受 `0.25..=0.75` 与容器够宽时两栏 ≥ 240px 约束；切到非工作台路由时分屏状态与次窗格实体保留在内存中（不销毁），回到工作台仍按原比例显示；`c4e10a5` 修复了分屏开关 / 关闭分屏时的 panic（回调嵌套租借）与分隔条拖拽起点被按下后的重绘清掉的问题。
- **测试**：`split_pane.rs` 新增 `toggle_open_close_round_trips`、`ratio_is_clamped_and_non_finite_falls_back`、`drag_maps_pointer_delta_to_ratio_and_clamps`、`extent_clamp_keeps_both_panes_usable`、`drag_requires_begin_and_uses_its_own_start_point`、`drag_origin_survives_until_drag_move_or_end`、`close_clears_drag_origin`、`split_pane_renders_two_panes_with_divider_at_ratio`、`divider_drag_survives_mouse_down_repaint_and_resizes`、`split_pane_clicking_divider_does_not_panic`；`workbench/view.rs` 新增 `primary_header_exposes_split_toggle_and_invokes_handler`、`primary_split_toggle_handler_can_update_the_same_view`、`compact_workbench_hides_sidebar_and_closes_split`。

#### 7.2.25 M30 审批卡风险分级与 diff 着色（`b2a308c`，合并 `e076a2a`、`b62bf08`；`workbench/approval.rs`、`workbench/view.rs`）

- **纯展示模块（`workbench/approval.rs`）**：由 `workbench/view.rs` 以 `#[path = "approval.rs"] mod approval;` 引入；不做 IO、不依赖 GPUI，输入都是字符串 / 路径，输出可直接单测。
- **风险等级与规则**：`RiskLevel::{Safe, Risky, Destructive}`（派生 `Ord`，由低到高；`is_flagged()` 排除 `Safe`；`label()` 返回中文「安全 / 需注意 / 高风险」）；`RiskFlag { level, label, detail }`；`CommandRisk { level, flags }` 的 `level` 取所有命中的最高等级，`flags` 按等级从高到低排序（同等级保持命中顺序）。共 18 条 `RiskRule`：
  - 高风险（`Destructive`）：递归删除 `rm -r/-R/--recursive`、硬重置 `git reset --hard`、强制推送 `git push --force/-f`、清理未跟踪文件 `git clean`（`-f/-d/-x/-X` / `--force`，`-n` / `--dry-run` 与 `-e` / `--exclude` 的值不算）、超级用户 `sudo` / `doas` / `su`、递归修改权限 `chmod -R`、递归修改所有者 `chown -R` / `chgrp -R`、远程脚本执行（`curl` / `wget` 接 shell 管道或 `sh -c "$(curl …)"` / `eval … curl`）、磁盘写入（`dd of=/dev/…`、`>/dev/sd*`、`>/dev/nvme*`）、磁盘格式化 `mkfs` / `mkfs.*`、系统电源操作（`shutdown` / `reboot` / `halt` / `poweroff` / `init 0|6`）、Fork 炸弹（`:(){:|:&};:`，兼容全角冒号）；
  - 需注意（`Risky`）：强制删除 `rm -f`、带租约强制推送 `git push --force-with-lease`、丢弃本地更改（`git restore` 非 `-h/--help`；`git checkout` 带 `--` 或参数像路径且不是 `-b/-B/--orphan/--detach`）、放宽文件权限（`chmod 777/0777/666`）、终止进程（`kill` / `pkill` / `killall`）、删除分支（`git branch -d/-D/--delete` 与 `git push --delete/-d/-D`）。
- **命令解析**：
  - `command_steps` 把命令按 `&&`、`||`、`;`、`|` 与换行切成 `(words, piped)` 步骤，单 / 双引号内与反斜杠转义的字符不切；`piped` 标记该步由管道接入（识别 `curl … | sh`）。
  - `classify_command` 对每一步先剥掉环境变量赋值前缀（`FOO=1`）与最多 4 层 `sudo` / `doas` / `env` / `command` / `nohup` / `time` / `builtin` 包装及其选项（命中 `sudo` / `doas` 同时记超级用户），再按程序基线名（`path_base`，小写）匹配 `rm` / `git` / `sudo` / `doas` / `su` / `chmod` / `chown` / `chgrp` / `mkfs` / `dd` / `shutdown` / `reboot` / `halt` / `poweroff` / `init` / `kill` / `pkill` / `killall`；shell（`sh` / `bash` / `zsh` / `dash` / `ksh` / `fish` / `ash` / `env`）接下载器或管道前一命令是 `curl` / `wget` 时记远程脚本执行。
  - `git` 先经 `git_subcommand` 跳过 `-C <dir>`、`-c k=v`、`--git-dir` / `--work-tree` / `--namespace` / `--config-env` / `--super-prefix` / `--exec-path` / `--attr-source` 等全局选项再取子命令；`git clean` 由 `git_clean_writes` 只看短选项簇与 `--force` / `--dry-run`，并跳过 `-e` / `--exclude[=]` 的模式参数。
  - 同一标签只记一次；`git commit -m "rm -rf build"`、`echo 'sudo is not run here'` 这类引号内文本不误报。
- **路径标签（`path_chips`）**：`PathChip { path, label, dir }`；裁剪空白、忽略空路径、按原始路径去重（`src/main.rs` 与绝对路径算两条）、反斜杠归一为 `/`、去尾斜杠；`label` 为最后一段（目录路径取归一后的整串），`dir` 为缩短父目录（0 段为空串、1 段为目录名、≥ 2 段为 `…/父/子`）。
- **diff 解析与缓存**：
  - `DiffLineKind::{Header, Hunk, Added, Removed, Context, Meta}`、`DiffLine { kind, old_line, new_line, text }`（`display_text()` 对增删 / 上下文加 `+` / `-` / 空格前缀）、`DiffStats { additions, deletions }`（`has_changes()`）、`ParsedDiff { lines, stats }`。
  - `parse_unified_diff` 解析文件头（`diff --git`、`index`、`new file mode`、`deleted file mode`、`old/new mode`、`similarity index`、`rename/copy from/to`）、`@@ -a,b +c,d @@`（后续按新旧行号递推）、`\ No newline at end of file`、`+` / `-` / 空格行。
  - `diff_from_texts` 做行级 LCS：先裁掉首尾相同的行，中间段乘积不超过 `LCS_CELL_LIMIT = 400_000` 用 `diff_middle_lcs`，超过则用 `diff_middle_greedy`（按新文本出现顺序贪心配对相同行，未变行保留为上下文）。
  - `parse_diff(old, new)` 在任一侧为空且内容本身是统一 diff（首行 `diff --git` 或 `--- ` + `+++ `，且含 `@@ ` 行）时走 `parse_unified_diff`，否则走 `diff_from_texts`；`parse_diff_cached` 是 32 条、32 KiB 上限的线程本地缓存（超出上限直接解析不缓存；命中按完整新旧文本比较）。
- **审批卡渲染（`workbench/view.rs`）**：
  - `render_approvals`：命令非空时调 `approval::classify_command` 并 `filter(is_flagged())`；命中时在命令上方渲染徽标行（`probe(..., "wb-perm-risk")`）——等级徽标（`approval_badge(risk.level.label(), Some(IconName::TriangleAlert), tone)`）+ 每条命中规则一个 `approval_badge(flag.label, None, flag_tone)`；`tone` 为高风险 `danger`、其余（含未命中）`warning`；卡片边框 `tone.alpha(0.45)`、底色 `tone.alpha(0.07)`（M30 之前全部为 `warning`）。
  - 路径：`path_chips(&permission.paths)` 非空时渲染 `wb-perm-chips` 行——每个标签一个 `File` 图标 + 文件名 + 缩短目录（目录为空不显示）。
  - diff：`render_diff(diff, danger, success, muted, accent, foreground, mono)` 调 `parse_diff_cached`；标题行显示 `diff.path`，`stats.has_changes()` 时追加绿色 `+n` 与红色 `−n`；行着色为新增绿色 + 12% 绿底、删除红色 + 12% 红底、`Hunk` 主色、`Header` / `Meta` 弱化色、`Context` 前景色；最多渲染 `TOOL_PREVIEW_LINES * 2 = 28` 行 diff 内容（行列表另含 1 行文件头），其余折叠为「…（还有 N 行）」；整块 `probe(..., "wb-perm-diff")`。
  - 选项按钮、作用域标签、队列提示（「还有 N 个待审批」）与滚动区（`APPROVALS_MAX_HEIGHT = 220px`）保持原样。
- **边界**：纯展示层，不改变审批选项、作用域与队列；风险分级是命令文本的启发式，不是沙箱、权限判定或执行拦截，未识别的命令按「安全」处理；diff 只有整行着色（没有行内字符级高亮），单份 diff 最多渲染 28 行内容（另加文件头）后折叠不展开；文件标签只做展示（点击不打开文件）。
- **测试**：`approval.rs` 内 14 个单测（`safe_commands_are_not_flagged`、`destructive_commands_are_classified_with_chinese_labels`、`risky_commands_are_flagged_without_escalating`、`git_global_options_and_assignments_are_unwrapped`、`git_clean_exclude_patterns_and_dry_run_are_safe`、`flags_are_ordered_from_high_to_low_severity`、`large_file_single_line_edit_reports_one_change`、`oversized_middle_keeps_unchanged_lines_as_context`、`parse_diff_cached_matches_direct_parse`、`compound_commands_collect_every_flag`、`path_chips_shorten_directories_and_deduplicate`、`parse_unified_diff_recognises_headers_hunks_and_counts`、`diff_from_texts_marks_context_removed_and_added_lines`、`diff_from_texts_handles_new_and_deleted_files`）；`workbench/view.rs` 新增 `approval_card_shows_risk_badge_chips_and_diff`。

#### 7.2.26 M31 定时任务暂停 / 继续、一次性计划、运行历史（`f8b1de3`，含 `90b4b5e`；`melody-core/src/routines.rs`、`shell/routines_scheduler.rs`、`shell/pages.rs`、`shell/mod.rs`）

- **计划模型（`routines.rs`）**：
  - `RoutineSchedule` 新增 `At { at_ms }`（Unix 毫秒时间戳，UTC），`RoutineScheduleKind::{Every, Daily, At}` 供表单切换；`RoutineSchedule::sanitize` 对 `At` 只把 `at_ms` 钳到 `>= 0`。
  - `parse_utc_datetime` 解析 `YYYY-MM-DD HH:MM`（接受 `T` / `t` 分隔与 `UTC` 后缀），校验 4 位年份 1970–9999、月份、当月天数（含闰年）与 `HH:MM`（复用 `parse_daily_time`），返回毫秒时间戳。
- **暂停与启用独立**：`Routine.paused: bool`（`#[serde(default)]`）；`Routine::is_active() = enabled && !paused`；`RoutineList::set_paused / pause / resume`（状态未变化或任务不存在返回 `false`，变化时更新 `updated_at_ms`）；`next_run_ms` 在 `!is_active()` 时返回 `None`，因此暂停 / 停用的任务既不到期也不显示下一次运行时间。
- **一次性计划语义**：`next_run_ms` 对 `At { at_ms }` 在 `at_ms <= 0` 或 `last_run_ms >= at_ms` 时返回 `None`，否则返回 `at_ms`；`record_success` 写入成功历史后把 `At` 任务的 `enabled` 置 `false`；状态标签因 `last_run_ms.is_some()` 显示「已完成」。启动失败走 `record_failure`，不推进 `last_run_ms`，下一 tick 仍可重试（成功前不会停用）。
- **运行历史**：
  - `RoutineRunStatus::{Succeeded, Failed}`（`#[default]` 为 `Failed`）；`RoutineRun { status, started_at_ms, finished_at_ms, session_id, error }`（`#[serde(default)]`），`sanitize` 钳时间、裁剪空白、`error` 截断到 `ROUTINE_RUN_ERROR_MAX_CHARS = 500`、空白即清空。
  - `Routine.runs` 旧 → 新，最多 `ROUTINE_RUN_HISTORY_MAX = 20` 条（`push_run` 与 `sanitize` 都会截掉超出的旧记录）。
  - `record_success(id, at_ms, session_id)` 追加成功记录并更新 `last_run_ms`；`record_failure(id, at_ms, error)` 只追加失败记录（空错误记为「未知错误」），不更新 `last_run_ms`；`record_run` 保留为 `record_success(.., None)` 的兼容入口。
- **调度器（`routines_scheduler.rs` + `shell/mod.rs`）**：
  - `plan_tick` 不变（30 秒 tick、`USAGE_BADGE_REFRESH_TICKS = 4` 刷新用量徽标），暂停任务由 `due_routines` / `is_due` 自然排除。
  - `record_launched(list, due, now_ms, launch)`：对每个到期任务调用 `launch`——返回 `true` 记录成功（`session_id` 为 `None`，调度层拿不到），返回 `false` 记录失败（错误为 `ROUTINE_LAUNCH_FAILED_ERROR`「无法启动会话：没有活动工作区或引擎不可用」）；返回是否有记录变化。
  - `ShellView::tick_routines` 仍先记录再落盘、写盘失败保留内存运行时间；新增 `set_routine_paused`（写回 `routines.json`）与 `routine_pause_handler`。
- **定时任务页（`pages.rs`）**：
  - 表单触发方式新增「一次性」（`kettu-routine-schedule-at`）与 `form_at` 输入，提示「一次性时间 YYYY-MM-DD HH:MM（UTC），到点运行一次后自动停用」；`save_routine` 用 `parse_utc_datetime` 校验，失败提示「一次性时间格式应为 YYYY-MM-DD HH:MM（UTC，例如 2026-01-02 09:30）」。
  - `RoutinesPageActions.on_set_paused`（`RoutinePausedHandler`）；任务行新增状态标签（`routine_state_label`：已停用 / 已完成 / 已暂停 / 已启用）、计划标签（`routine_schedule_label`：「每 N 分钟」/「每日 HH:MM UTC」/「一次性 YYYY-MM-DD HH:MM UTC」）、启用时显示暂停 / 继续按钮（`kettu-routine-pause-<id>`，Tooltip「暂停这个定时任务（保持启用）」/「继续这个定时任务」）。
  - `routine_runs_section` 列出最近 5 条运行记录（`VISIBLE_RUNS = 5`）：标题「运行记录（共 N 条，仅记录调度启动结果）」，超出时「运行记录（最近 5 / 共 N 条，仅记录调度启动结果）」；每行显示状态标签（`routine_run_status_label`：成功 / 失败）、UTC 时间、可选会话 id 与截断到 120 字符的错误；没有记录时显示「运行记录：暂无」。`next_run_ms` 为 `None` 时用状态标签代替下次运行。
  - 页面说明与副标题同步改写（三种计划、暂停 / 继续、运行历史）。
- **边界（M31 时）**：每日与一次性时间都按 UTC 墙钟解释（界面标注 UTC，不假装本地时间）；M38 起每日计划支持固定时区偏移并在错过 ≥ 2 次时记「补跑」（一次性任务仍按 UTC），见 §7.2.32；调度器只在应用运行时每 30 秒检查一次，错过的间隔只在下一个 tick 补跑一次，没有后台常驻；运行历史只记录调度层的启动结果（是否成功把提示词交给引擎），不跟踪回合完成情况、输出或 token；每个任务最多 20 条，页面只显示最近 5 条。
- **测试**：`routines.rs` 新增 `parse_utc_datetime_accepts_known_instants_and_rejects_bad_input`、`pause_and_resume_are_independent_from_enabled`、`one_time_schedule_is_due_at_timestamp_and_fires_once`、`next_run_preview_stays_consistent_with_is_due_for_all_schedules`、`run_history_is_capped_and_persisted_with_pause_and_once`，并把 `next_run_for_every_uses_last_run_when_recent` 重命名为 `next_run_for_every_matches_due_and_uses_created_at_when_never_run`，另保留 `next_run_for_daily_rolls_to_next_day`、`due_selection_respects_enabled_interval_and_daily` 等；`routines_scheduler.rs` 新增 `one_time_routine_records_success_and_fires_only_once`、`launch_failure_records_error_and_keeps_routine_due_for_retry`、`paused_routine_is_not_launched_and_resume_restores_due`；`pages.rs` 新增 `routine_state_and_run_labels_are_honest`。

#### 7.2.27 M32 工作流蓝图节点图（`029dbe9`，含 `492a89a`；`workbench/workflow.rs`、`workbench/home_composer.rs`、`settings/workflows_page.rs`）

- **蓝图几何与样式**：`BLUEPRINT_RAIL_WIDTH = 32px`、`BLUEPRINT_DISC = 24px`、`BLUEPRINT_CONNECTOR_HEIGHT = 18px`、`BLUEPRINT_CARD_MAX_HEIGHT = 320px`（首页发起卡）、`BLUEPRINT_PROGRESS_MAX_HEIGHT = 244px`（对话区进度卡）；`BlueprintStyle` 汇总调色板、危险 / 成功 / 警示色、动效开关 / 动画键 / 代次与最大高度。
- **节点结构（`blueprint_graph`）**：按步骤顺序输出「步骤行 →（带闸门时）虚线连线 + 闸门行 → 连线 → … → 终点行」，整体 `v_flex`、`max_h(style.max_height)`、`overflow_y_scroll()`，容器 id `wb-workflow-blueprint-<动画键>`；每行包在 `motion::animated_stagger_rise`（`wb-wf-node`，18ms 错峰、`RISE_OFFSET` 上浮淡入，错峰最多前 8 行、之后直接就位，`reduce_motion` 直切）。
- **步骤行（`blueprint_step_row` / `blueprint_step_card`）**：左轨道 24px 圆标（无状态图标时显示两位编号，预览态与 `Pending` 均如此；有状态图标时按 `StepVisual` 换图标：运行中 `Clock`、等待确认 `Shield`、已完成 `Check`、失败 `TriangleAlert`、已取消 `Square`）；右侧双段卡片——上段步骤名 + 状态徽标，下段浅底规格行：Agent 预设胶囊（`agent_preset_chip`，空预设显示 Sparkles +「跟随当前 Agent」）+ `·` + 提示词摘要（截断）。状态徽标：`Pending`「待执行」、`Running`「运行中」、`AwaitingApproval`「等待确认」、`Done`「已完成」、`Failed`「失败」、`Cancelled`「已取消」；预览态（无运行）只显示中性编号圆标。行 probe id `wb-workflow-step-<i>`，带预设的步骤另有 `wb-workflow-agent-<i>`。活动步骤（`Running` / `AwaitingApproval`）在 `motion_enabled` 时用 `DURATION_PULSE_ATTENTION = 650ms`、`ease_standard` 的描边脉冲（描边透明度在 0.6–1.0 间随 `pulse_opacity` 有限变化一次）。
- **闸门行（`blueprint_gate_row` / `blueprint_gate_card`）**：步骤带 `approval_gate` 时在其后先画三段短虚线连线（`blueprint_connector(dashed = true)`），再画虚线边框的「人工确认」卡片与 `User` 圆标：默认配「由你确认」胶囊与「回合结束后暂停，等你确认再继续」；等待确认（`AwaitingApproval`）时为警示色 +「等待确认」徽标 +「「<步骤名>」已结束，确认后继续下一步」，卡片边框同播 650ms 脉冲；已确认（`Done`）时为成功色 +「已确认」+「已确认，继续下一步」。行 probe id `wb-workflow-gate-<i>`；闸门卡片本身不带按钮（继续 / 停止在进度卡顶栏）。
- **连线与终点**：`connector_tone` 按上一节点状态取色（已完成成功色 0.5、运行中主色 0.5、等待确认警示色 0.55、失败危险色 0.45、其余前景色 0.22）；实线为 1.5px 竖线 + 底部 `ChevronDown` 箭头，虚线为三段 1.5×3.5px 圆角短条。`blueprint_end_row` 输出 22px 终点节点（`wb-workflow-end`），按运行阶段显示：无运行「准备就绪」、`Running`「执行中」、`AwaitingApproval`「等待你确认」、`Completed`「全部完成」、`Cancelled`「已停止」、`Failed`「运行失败」。
- **顶栏统计（`blueprint_stats`）**：去重后的 Agent 预设按首次出现顺序叠层显示（`agent_icon`，最多 4 个 18px 圆标、负边距叠放；`wb-workflow-agent-marks`）+「N 个 Agent」；有闸门时显示带盾牌图标的「M 个人工确认」胶囊（`wb-workflow-pause-pill`）；没有 Agent 预设时显示「跟随当前 Agent」。
- **空态（`empty_blueprint_note`）**：虚线框 + Sparkles 图标提示——无步骤「这条工作流还没有步骤，请在设置里添加步骤。」、无可用工作流「还没有可用的工作流，请在配置里添加步骤。」。
- **发起卡与进度卡**：`render_workflow_card` 头部改为「工作流蓝图 · N 步」+ `blueprint_stats` + 选择器，正文为描述 + `blueprint_graph(&definition.steps, None, &style)` 或空态，底部仍为「N 步 · M 个人工确认」+「开始运行」；`render_workflow_progress` 保留工作流名 / 进度摘要 / 继续·停止·关闭按钮，正文改为同一份 `blueprint_graph(run.steps(), Some(run), &style)`（按 `step_state(i)` 与 `phase()` 着色）。
- **首页布局（`home_composer.rs`）**：发起卡从输入卡之前移到 Composer 与底栏之后（错峰序号 2 → 4，其余内容序号相应前移），换档时标题、输入卡与档位段控保持不动、只有发起卡在下方出现 / 收起；首页列加 `flex_shrink_0()`；`HomeMode::Workflow` 时 `wb-home` 加 `overflow_y_scroll()`，蓝图较高或窗口较矮时整页可滚动。
- **设置页（`workflows_page.rs`）**：步骤编辑器改为轨道式步骤卡——左侧 32px 轨道里放 24px 圆标显示两位编号（带人工确认的步骤用警示色描边），右侧步骤卡顶部一行显示「步骤 N」、人工确认胶囊（警示色 + 盾牌）、Agent 胶囊（有预设显示 Bot 图标 + 预设名，为空显示 Sparkles +「跟随当前 Agent」；Agent 预设输入框变化经 `cx.observe` 触发重绘），以及人工确认闸门 Switch 与删除按钮；卡片内仍是步骤名称、提示词、Agent 预设输入；相邻步骤之间插 16px 轨道连线（`editor_step_connector`：按下一步骤是否带闸门决定三段短虚线 + 警示色或实线 + `ChevronDown` 箭头）；带人工确认的步骤卡用警示色虚线边框。
- **边界**：蓝图是只读呈现（不能编辑 / 拖动 / 点击步骤，确认闸门没有独立按钮）；节点入场与活动脉冲都是有限时长、播完即停，`reduce_motion` 直切；步骤数上限仍为 30，全部节点都会画出，靠蓝图内部 / 整页滚动查看；Agent 叠层最多显示 4 个图标（文字显示总数）。
- **测试**：`workflow.rs` 新增 `blueprint_render_tests` 模块——`unique_agent_presets_keep_first_seen_order`、`blueprint_renders_vertical_nodes_with_gate_between_steps`（步骤自上而下、闸门紧跟带闸门的步骤、终点在最后一步之后、节点不超出可用宽度、带预设渲染 Agent 标记、无闸门步骤不渲染闸门）、`blueprint_progress_tracks_running_gate_and_done_states`（运行中 → 第一步完成、第二步运行 → 停在人工确认闸门 → 确认后全部完成）。

#### 7.2.28 M34 用量 7 日柱状图与月度预算环（`b8790e0`，合并 `9bc451c`；`shell/pages.rs`、`shell/mod.rs`、`melody-core/src/config.rs`）

- **数据模型（`pages.rs`）**：
  - `USAGE_DAILY_DAYS = 7`；`UsageDay { date: String（UTC 日桶 YYYY-MM-DD）, totals: TokenTotals }`；`UsageData` 新增 `daily: Vec<UsageDay>`（老 → 新、含今天）、`month_to_date: TokenTotals` 与 `month_key: String`（`YYYY-MM`）。
  - `month_start_ms(now_ms)` 把时刻归到所在 UTC 自然月 1 日 00:00；`map_daily_buckets(buckets, today_start_ms, days)` 把 `TokenUsageRepo::summary_by_day` 的有记录日桶映射成连续 `days` 天，缺失日期补零但仍保留真实日期（`days.max(1)`，未知 key 忽略）。
  - `load_usage_snapshot` 仍是只读查询（不调用 `migrate()`）：`summary()`、今日 / 最近 7 天 / 本月（`month_start_ms(now)..now`）的 `summary_filtered`、最近 7 天的 Agent / 模型榜单，以及 `summary_by_day(week_start, today_start)` 填入 `daily`。按 UTC 日桶与 UTC 自然月聚合。
- **7 日柱状图（`usage_daily_chart`）**：卡片标题「最近 7 天每日用量（UTC 日桶）」，右侧图例「输入 / 输出 / 缓存」；每天一根堆叠柱（输入主色、输出 `info`、缓存读 + 写为 55% 弱化色），柱高按当日合计占 7 天最大值比例（最大 116px，非零最小 4px，零日不画柱；整段 7 天为零时标注「最近 7 天没有用量记录；每一列仍是真实的 UTC 日期。」）；每列上方 `format_tokens` 合计，下方 `MM-DD` 日期（今天高亮并标「今天」）。空表时页面仍走空状态 + 月度预算卡，不渲染柱状图。
- **月度预算配置（`config.rs`）**：`UsageSettings { monthly_token_budget: Option<i64> }` 挂在 `AppConfig.usage`（`#[serde(default)]` 兼容旧配置）；`MONTHLY_TOKEN_BUDGET_MIN = 1`、`MONTHLY_TOKEN_BUDGET_MAX = 1_000_000_000_000`（1 万亿 token）；`sanitize()` 把非正数视为 `None`、超上限钳到上限；`monthly_budget()` / `set_monthly_budget()`；`AppConfig::normalize` 调 `usage.sanitize()`。预算只用于用量页展示，不拦截任何请求，也不代表任何厂商配额。
- **进度环与差额文案（`budget_percent` / `budget_ring_value` / `budget_level` / `budget_percent_label` / `budget_summary_text` / `parse_monthly_budget_input`）**：
  - 百分比不封顶（`used.max(0) / budget * 100`）；进度环填充值夹在 `0..=100`；等级 `< 75%` 为 `Normal`（主色）、`>= 75%` 为 `Warning`（警示色）、`>= 100%` 为 `Over`（危险色）；环中央显示四舍五入整数百分比或「—」。
  - 文案：`已用 X / Y（Z%）· 剩余 R`，超出时 `已超出 O（Z%）· X / Y`；卡片标题带月份 `（YYYY-MM）` 与「本机统计」徽标，并写明「预算只与本机 token_usage 表的本月合计比较，不拦截任何请求，也不代表任何厂商的配额」。
  - 输入框接受正整数并忽略 `,` / `_` / 空格分隔；留空或「清除预算」清除预算；非正数、超上限与非数字给出中文错误（保留草稿）；保存后经 `AppState::replace_config` 写回 `config.json` 的 `usage.monthly_token_budget`；空表时预算卡同样显示。
- **边界**：仍是本地 `token_usage` 表的真实统计（UTC 日桶 / UTC 自然月），不展示厂商套餐额度、余额或跨设备汇总；预算只是本机可视化上限，不做告警弹窗或请求拦截；柱状图不显示悬浮明细或按模型拆分的每日堆叠。
- **测试**：`shell/pages.rs` 新增 `daily_buckets_map_to_seven_real_dates_with_zero_gaps`、`map_daily_buckets_ignores_unknown_keys_and_clamps_days`、`month_start_and_month_to_date_follow_utc_month`、`budget_percent_ring_and_levels_are_honest`、`budget_summary_text_reports_used_remaining_and_overrun`、`monthly_budget_input_parses_and_rejects_garbage`、`short_day_label_strips_year_prefix_only_for_date_keys`；`melody-core/src/config.rs` 新增 `usage_settings_budget_sanitizes_and_roundtrips`。

#### 7.2.29 M35 右栏上下文面板产物 / 看板 / 终端分页（`9b92a95`，合并 `929e551`；`shell/workbench/context_panel.rs`、`workbench/view.rs`）

- **分页与切换**：`ContextTab::{Files, Code, Git, Artifacts, Board, Terminal}`，文案依次为「文件 / 代码 / Git / 产物 / 看板 / 终端」，探针 `wb-context-tab-{files|code|git|artifacts|board|terminal}`；激活项下方 1.5px 指示条走 `animated_fade_overlay`（100ms `DURATION_MICRO` `ease_out_cubic`），正文切换按 `tab_seq` 做 160ms `DURATION_STANDARD` `ease_out` 淡入上浮（`reduce_motion` / 窗口失焦直切）。`open_context_tab` 打开面板并持久化 `workbench.context_panel_open`；`switch_context_tab` 只在换页时推进代次。
- **「产物」分页（`render_artifacts_tab`）**：进入分页时按当前工作区根后台扫描一次（`ensure_artifacts_loaded`；同根不重复扫描，点刷新按钮 `wb-context-artifacts-refresh` 强制重扫），后台执行器调用 `scan_workspace_artifacts(root, ARTIFACTS_MAX_ENTRIES = 50)`，用 `artifacts_seq` 丢弃换工作区后的过期结果。行 `wb-context-artifact-{i}` 显示文件名、所在目录与大小，头部分显示「最近修改 · N 个文件」/「正在扫描工作区…」；加载中 / 扫描错误 / 空工作区各有居中提示，截断时底部注明「仅展示最近修改的 50 个文件」。点击行调用 `open_file_in_panel`：切到「代码」分页并经 `WorkspaceCmd::ReadFile` 打开文件。这是工作区最近文件列表：不提供产物页那套文本 / 图片预览，也不编辑。
- **「看板」分页（`render_board_tab` / `collect_board_rows`）**：直接拍平工作台内存工作区树与实时状态（`nodes` / `statuses`），不重新打开 SQLite；排除委托子会话（`parent_session_id` 非空），按 `updated_at` 倒序（同值按会话 id 倒序）截断到 `SESSION_BOARD_MAX_ENTRIES`（M35 时为 20；M42 起与总览看板共用常量 50，见 §7.2.35）；空标题显示「未命名会话」，实时状态优先于落库状态；头部汇总「N 个会话」或「N 个会话 · R 运行中 · W 等待审批」；行 `wb-context-board-row-{session_id}` 显示状态色圆点、标题、工作区名与中文状态标签，当前会话高亮，点击 `select_session` 快速切换（待删会话会被 `select_session` 忽略）。没有筛选 / 搜索 / 手动刷新按钮，随工作台状态刷新。
- **「终端」分页（`render_terminal_tab` / `panel_terminals` / `panel_activate_terminal` / `panel_new_terminal`）**：列出工作台已有终端（`wb-context-terminal-row-{i}`：终端图标、标题、6px 运行状态点（运行中成功色 / 已退出弱化色）与「运行中 / 已退出」文案），当前激活终端高亮；头部提供切换底部抽屉（`wb-context-terminal-toggle`，图标随抽屉开合切换）与新建终端（`wb-context-terminal-new`）；无终端时显示「还没有终端」与「新建终端」按钮（`wb-context-terminal-new-empty`）。点击行把该终端设为激活、展开并持久化底部抽屉（`workbench.terminal_open`）并聚焦终端；新建终端在工作区目录（无工作区回退 `HOME`）启动 PTY、标题「终端 N」、设为激活并展开抽屉。
- **边界**：三个分页都只作用于当前活动工作区 / 当前工作台状态；产物扫描与产物页共用 50 条上限且只读；看板是内存会话树快照（M42 起最多 50 条、排除委托子会话，不是 SQLite 推送）；终端分页只做列表 / 切换 / 新建 / 抽屉开关，重命名、关闭单个终端等操作仍沿用底部终端抽屉既有能力；紧凑分屏次窗格仍各自持有独立上下文面板状态。
- **测试**：`context_panel.rs` 新增 `context_tabs_cover_the_unified_panel_kinds`、`artifact_rows_use_real_scan_and_split_folders`、`board_rows_sort_by_activity_merge_live_status_and_mark_active`；`workbench/view.rs` 新增 `context_panel_artifacts_board_and_terminal_tabs_work`（产物分页真实扫描并点击在代码页打开、看板行快速切换会话、终端行切换激活并展开底部抽屉）。

#### 7.2.30 M36 Agent 预设目录对齐 Kettu（`85d67a9`，合并 `f95ff30`；`agents-acp/src/registry/mod.rs`）

- **预设目录**：`builtin_presets()` 从 27 个扩到 55 个（27 旧 + 28 新），对齐 Kettu 目录里 50 个内置 harness 中有明确 ACP 启动命令 / 包的条目；新增 28 个 id：`auggie`、`codebuddy`、`deepagents`、`dimcode`、`dirac`、`glm`、`nova`、`qoder-cn`、`sigit`、`autohand`、`bob`、`kilo`、`omp`、`muse`、`codewhale`、`kimchi`、`devin`、`cortex-code`、`corust-agent`、`crow-cli`、`junie`、`mistral-vibe`、`poolside`、`stakpak`、`vtcode`、`fast-agent`、`minion`、`deveco`。每个预设的启动命令 / npm·uvx 包、参数与环境变量取自各项目公开 ACP 入口或 Kettu agent 定义，`docs_url` 指向官方仓库 / 文档，命令对不上时可查证并在自定义 Agent 里就地改。
- **注册表行为不变**：`AgentRegistry::builtin()` 仍按 id 去重、保持顺序；`launch_command()` 显式 `command` 优先，否则按 `distribution` 推导并带上 `env`；`validate_agent_id`、`program_name`、受管安装（仅 npx + 已知入口 + 无显式 command）沿用原逻辑；预设经引擎目录进入设置页 / Composer / Bot / 定时任务的 Agent 选择。
- **边界**：只收有明确 ACP 启动命令 / 包的条目，其余无明确入口的 harness 不编造命令；预设只提供默认启动方式，不捆绑安装 CLI，也不保证本机已安装或能握手（就绪探测仍走引擎探测）；可被同 id 自定义 Agent 覆写。
- **测试**：`builtin_registry_covers_kettu_catalog`（内置数为 55、id 唯一且合法、名称 / 描述 / 启动命令 / 官网 / 文档均非空）与 `kettu_harnesses_resolve_grounded_launch_commands`（逐个断言 28 个新预设解析出的程序、参数与环境变量）。

#### 7.2.31 M37 会话行菜单与延迟删除撤销（`eee0099` + `98b0b69` + `729d653`，合并 `ec87804`；`workbench/view.rs`、`workbench/home_pickup.rs`、`shell/mod.rs`）

- **菜单入口**：会话行悬停显示省略号按钮 `wb-session-more-{id}`（外层 `wb-session-more-wrap-{id}` 截断左键冒泡，按省略号不会顺带选中会话），右键菜单与悬停省略号共用 `session_menu_items`：有标题时先显示标题标签，随后是「重命名」、M41 加入的「导出为 Markdown」（§7.2.34）与危险色「删除」；未实现的 pin / fork / archive 等不摆假入口。
- **重命名（`start_rename` / `commit_rename`）**：菜单触发后行内替换为 `rename_input`（占位「会话名称」）并聚焦；回车提交，经 `WorkbenchStore::rename_session` 持久化，空白标题不覆盖原标题；空标题或写库失败都重读一次把输入框拉回真实标题。
- **延迟删除（`DELETE_UNDO_WINDOW = 6s`）**：
  - 草稿会话（尚未落库）直接丢弃，不占撤销窗口。
  - 已落库会话：记入 `pending_deletes`（标题、工作区、`deleted_at` 与自增 `token`），同一会话在窗口内重复删除忽略；删除时先发 `EngineCmd::CloseSession`，并调用 `cancel_workflow_for_session` 取消拥有该会话的活动工作流（`CloseSession` 不补发 `TurnFinished` / `Status`，不取消会让 runner 停在 Running / AwaitingApproval）；若删的是当前会话则清空 `active_session`，随后 `reload` 并按 token 调度 6 秒到期。
  - **侧栏退出动画**：行先按 Kettu row-exit QUIET 播 150ms 淡出并左移 12px（`ease_out_quint`），再用 180ms 收高（`ease_standard`），总长 `ROW_EXIT_TOTAL = 330ms`；`reduce_motion` 时立即跳过该行，窗口不在前台时不播动画、待 330ms 后随下一次重绘卸载；退出动画播完（或 `reduce_motion`）后行从侧栏树卸载。
  - **隐藏语义**：撤销窗口内会话仍留在 SQLite / `nodes` 供退出动画渲染，但 `session_by_id` / `select_session` / 选中项校验都把它当不存在（不可选中、不可派发），Pickup 的 `collect` 通过 `hidden` 闭包排除待删会话，总览页会话看板经 `pending_delete_ids()` 过滤；右栏上下文面板看板直接读内存树，仍可能列出待删行，但点击会被 `select_session` 拒绝。
- **撤销提示条（`wb-undo-delete`）**：右下角浮层，只显示一条并合并所有待删记录——单条「已删除会话「标题」」、多条「已删除 N 个会话」；提供「撤销」（`wb-undo-delete-action`）与 X「立即删除」（`wb-undo-delete-dismiss`，立即落库删除全部待删）；入场 220ms `DURATION_RISE` `ease_out_quint` 淡入（`reduce_motion` 直切）。
- **撤销与到期落库**：
  - `undo_all_deletes` 取出全部待删会话，逐个 `reset_session_runtime`（取消活动工作流；状态归 `Idle`；清掉 chats / history_requested / options / queued / queued_paused / pending_steer / pending_fork / child_sessions / delegations_loaded，清掉重命名态），并记入 `returning_sessions` 代次让恢复行重播 180ms `ease_out` 自下方 4px 淡入；随后 `reload`。撤销恢复的是会话记录与历史（Agent 进程已在删除时关闭，需要重新发送才会续接）。
  - `expire_delete` 只在 token 仍匹配时 `finalize_delete`（撤销或重新删除后的陈旧定时器不误删）；`finalize_delete` 再次 `CloseSession`、取消工作流、`WorkbenchStore::delete_session`、`forget_session` 并 `reload`；视图销毁 / 切换时 `flush_pending_deletes` 把未到期的待删会话落库，保证删除最终生效。
- **边界**：撤销窗口 6 秒、待删集只在内存；不恢复 Agent 侧进程或会话连接（只恢复 SQLite 会话与历史）；草稿删除不可撤销；窗口到期 / 手动立即删除 / 应用退出都会真正删库；会话菜单只做重命名与删除，没有拖拽排序或「定位到会话」等项。
- **测试**：`workbench/view.rs` 新增 `session_rename_persists_in_store_and_ignores_blank`、`delete_session_can_be_undone_before_window_expires`、`delete_session_persists_after_undo_window_expires`、`delete_active_session_is_hidden_from_pickup_and_not_selectable`、`multi_delete_uses_one_undo_banner_and_restores_all`、`ellipsis_press_does_not_select_session`、`undo_delete_of_running_session_resets_runtime_state`、`deleting_session_cancels_owned_workflow_runner`；`workbench/home_pickup.rs` 新增 `collect_skips_pending_deleted_sessions`。

#### 7.2.32 M38 定时任务时区偏移与补跑（`b7acbe3` + `1973e86`，合并 `1986fd5`；`melody-core/src/routines.rs`、`shell/routines_scheduler.rs`、`shell/pages.rs`、`shell/mod.rs`）

- **每日时区偏移模型（`routines.rs`）**：`RoutineSchedule::Daily` 新增 `timezone_offset_minutes: Option<i32>`（`#[serde(default)]`，`None` 序列化时省略 = UTC，旧 JSON 默认为 UTC；表单留空「本地」只是把当时本机偏移写进这个字段）；`ROUTINE_TIMEZONE_OFFSET_MIN_MINUTES = -840`、`MAX = 840`（UTC-14:00 ~ UTC+14:00），`sanitize` 钳到范围，偏移为 `0` 在输入解析时归一为 `None`（UTC）。偏移是**固定偏移，不随夏令时变化**。
- **解析与展示**：`format_timezone_offset` 输出 `UTC` / `UTC+08:00` / `UTC-05:30`；`parse_timezone_offset` 接受 `UTC` / `GMT` / `Z`、`UTC+08:00`、`+8`、`+08:00`、`-0530`、`+05:45` 等（`HH:MM` / `HHMM`，也接受仅小时），拒绝缺方向（如 `8`）、分钟 > 59 与越界偏移；`parse_timezone_offset_input` 对留空 /「本地」/`local`/`auto` 取本机当前偏移，否则解析显式偏移，非法给出中文提示。`local_timezone_offset_minutes` 进程内缓存一次：Unix 调 `date +%z`、Windows 调 PowerShell `[TimeZoneInfo]::Local.GetUtcOffset`，失败回退 UTC；`format_minute_in_offset` 按给定偏移格式化 `YYYY-MM-DD HH:MM UTC+08:00`，`format_utc_minute` 仍用于 UTC。
- **调度计算**：`next_run_ms` 对每日任务把 `last_run_ms`（从未运行则 `created_at_ms`）加上偏移换算到本地墙钟，取严格晚于基准的下一个 `HH:MM` 再减回偏移；暂停 / 停用返回 `None`。间隔与一次性任务时间语义不变（一次性仍按 UTC 时间戳）。`format_timezone_offset` / `!=` 展示按任务自身偏移（`routine_display_offset`），每日任务的下次运行 / 上次运行 / 运行历史时间都按该固定偏移显示。
- **错过与补跑（`RoutineRunTrigger::{Scheduled, CatchUp}`）**：
  - `RoutineRun` 新增 `trigger: RoutineRunTrigger`（`#[serde(default)]` 默认 `Scheduled`，序列化为 `scheduled` / `catch_up`）；`missed_occurrences(now_ms)`：停用 / 暂停恒为 0；间隔任务按 `(now - base) / interval` 取整，每日任务按下一次计划到 `now` 跨过的 `DAY_MS` 个数计算（偏移时区按本地墙钟节奏），一次性任务恒为 0。
  - `due_trigger`：错过 **2 次及以上**才记为 `CatchUp`（补跑），错过 1 次仍为 `Scheduled`；`record_success_with_trigger` / `record_failure_with_trigger` 把触发方式写入运行历史，兼容入口 `record_success` / `record_failure` / `record_run` 保持 `Scheduled`。
  - 调度器仍是 30 秒 tick、每任务每 tick 最多一次：`record_launched` 先算 `due_trigger`，成功记录成功历史并把 `last_run_ms` 推进到本次 `now_ms`（下一次运行从当前时间重新计算；一次性任务随后停用）；失败记录同触发方式的失败历史且不推进 `last_run_ms`，下一 tick 仍按补跑重试；错过多次也只补跑一次，不逐次追发。
- **界面（`pages.rs` / `shell/mod.rs`）**：每日触发方式新增时区输入框（`form_timezone`，宽 190px，占位「留空=本地 或 UTC+08:00」），提示「每日时间 HH:MM；时区留空 = 本地（UTC+XX:XX），也可填 UTC 或 UTC+08:00（固定偏移，不随夏令时变化）」；编辑任务时回填该偏移的展示文本；计划标签变为「每日 HH:MM UTC」/「每日 HH:MM UTC+08:00」等；运行记录每行显示状态 · 触发方式（定时 / 补跑）· 按任务偏移格式化的时间 · 可选会话 id · 截断错误；页面说明更新为到期新开会话、补跑一次并从当前时间重算下次运行。一次性任务仍 UTC，间隔任务不受时区影响。
- **边界**：时区只支持固定 UTC 偏移（UTC-14:00 ~ UTC+14:00），不读取 IANA 时区、不跟随夏令时；界面「留空=本地」写入的是保存表单当时本机当前偏移（之后跨夏令时不会自动变）；只在 `Daily` 计划上生效；补跑要求错过 ≥ 2 次且应用处于运行状态（没有后台常驻，应用关闭期间不会执行）；一次性任务不补跑；错过 1 次仍按定时触发，不计补跑。
- **测试**：`melody-core/src/routines.rs` 新增 `daily_schedule_respects_timezone_offset`、`timezone_offset_sanitizes_clamps_and_parses`、`daily_json_is_backwards_compatible_without_timezone`、`missed_occurrences_mark_catch_up_only_after_multiple_misses`、`catch_up_trigger_is_recorded_in_history_and_next_run_follows_now`；`shell/routines_scheduler.rs` 新增 `scheduled_on_time_run_is_marked_scheduled`、`catch_up_runs_once_per_tick_and_advances_next_run_from_now`、`catch_up_failure_keeps_catch_up_trigger_and_retries_next_tick`；`shell/pages.rs` 的 `routine_state_and_run_labels_are_honest` 补充时区偏移与「定时 / 补跑」标签断言。

#### 7.2.33 M39 产物预览表格 / Markdown 大纲 / 图片缩放 / HTML 源码（`129685d` + `b3d1ada`，合并 `7d6fb68`；`shell/artifacts_preview.rs`、`shell/pages.rs`）

- **分类（`TextPreviewKind` / `classify_preview`）**：文本类别细分为 `Plain`（文本）/ `Markdown` / `Code`（代码）/ `Csv`（CSV 表格）/ `Tsv`（TSV 表格）/ `Html`（HTML 源码）；`csv` → Csv、`tsv` → Tsv、`html` / `htm` → Html（M18 时 html 归在代码），其余扩展名与 256 KiB / 8 MiB 上限、图片签名校验、未知扩展名嗅探规则不变。
- **CSV / TSV 表格（`parse_delimited_rows` / `parse_csv_table` / `render_csv_preview`）**：
  - 解析支持 RFC 4180 风格引号、双写引号、引号内换行与 CRLF、BOM 去除，末尾换行不会凭空多出一行；第一行作表头，其余为数据行；空文本得到空表并显示「（空表格）」。
  - 上限 `PREVIEW_TABLE_MAX_ROWS = 200`（数据行，不含表头）与 `PREVIEW_TABLE_MAX_COLUMNS = 40`；列数在补齐前先按 40 列截断（`b3d1ada`，避免超宽表按源列数补齐造成分配 / 元素爆炸），不整齐的行按展示列数补齐空单元格并置 `ragged`。
  - 渲染：脚注显示「N 列 · M 行数据」；列被截断时注明「表格共 X 列，仅显示前 40 列（已省略 Y 列）。」；数据行超出时注明「仅显示前 200 行数据（共 M 行）。」；有补齐时注明不一致行已补齐；只有表头时注明没有数据行。网格行号列 44px、列宽 168px、行高 28px，单元格截断，整表外层横向滚动；空表与仅表头都有说明。
- **Markdown 大纲（`extract_markdown_headings` / `split_markdown_sections` / `render_markdown_preview`）**：
  - 只识别 ATX 标题 `#`–`######`（跳过三反引号围栏代码块）；按 CommonMark 处理结尾 `#` 闭合序列（`# C#` 的 `#` 属于标题文字）；标题文本去掉行内标记（反引号 / 星号 / 链接语法等）。Setext 标题不识别（与只读渲染器一致）。
  - `split_markdown_sections` 按标题切段，首个标题前的非空正文单独成段（`MarkdownHeading.section_index` 计入引言段）；预览左侧 232px 大纲列显示「大纲 · N 个标题」、`H<level>` 与按级别缩进的标题，文档在右侧滚动（`max_h = 540px`）；点击大纲项调用 `scroll.to_top_of_item(section_index)` 跳到对应分段。没有 ATX 标题时仍直接渲染 Markdown，不显示大纲。
- **HTML 源码（`sanitize_html_source` / `render_html_source_preview`）**：`.html` / `.htm` 以纯源码等宽展示，说明「HTML 以净化后的源码显示：已移除控制字符，不执行脚本，也不加载外部资源。」；`sanitize_html_source` 只移除控制字符并把 CR / CRLF 统一为 LF，不改写标签、不执行脚本、不加载外部资源，也不做浏览器渲染。
- **图片缩放（`image_dimensions` / `clamp_zoom` / `step_zoom` / `fit_scale_for` / `next_zoom` / `render_image_preview`）**：
  - `image_dimensions` 从 PNG（IHDR）、JPEG（SOF 段）、GIF（逻辑屏）与 WebP（`VP8 ` / `VP8L` / `VP8X`）头部读真实宽高；损坏 / 截断头部返回 `None`，此时只允许「适应」并注明「无法读取图片尺寸，仅支持适应窗口」，各缩放按钮禁用。
  - 有限档位 `ZOOM_LEVELS = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0]`，`MIN_ZOOM = 0.25`、`MAX_ZOOM = 4.0`；模式 `Fit`（默认）与 `Scale(f32)`；非有限值回退 100%；工具栏提供「− / 百分比 / ＋ / 适应 / 100%」与尺寸文案，两端或尺寸未知时对应按钮禁用。
  - `Fit` 的显示比例用真实舞台几何计算（高 420px、内边距 12px、边框 1px；首帧未布局时宽度兜底 720px），小图可被放大到超过 100%；从 Fit 点「＋/−」时以当前显示的 fit 比例为准，跳到有限档位中严格大于 / 小于它的相邻一档（`b3d1ada` 修正：此前误以 100% 为基准会跳档），若 fit 比例超出所有档位则保持 Fit；`Scale` 模式在档位间步进并钳制；「100%」进入 `Scale(1.0)`，「适应」回到 Fit。缩放后的图片按 `width × scale`、`height × scale` 在可横向 / 纵向滚动的 420px 舞台里以 `ObjectFit::Fill` 显示，Fit 模式用 `ObjectFit::Contain`。缩放切换在 `motion_enabled` 时播 150ms `DURATION_FAST` `ease_out` 透明度过渡（`reduce_motion` 直切）。
  - 交互状态放在 GPUI 全局 `ArtifactsPreviewState`（按 `relative_path` 区分）：换文件时重置为 Fit、清空滚动偏移，并推进 `zoom_generation` 重播淡入；`pages.rs` 把 `motion_enabled` 传入 `render_preview`，产物列表说明补充表格 / 大纲 / HTML 源码 / 图片缩放。
- **边界**：CSV / TSV 与 Markdown / HTML 同样先受 256 KiB 文本读取上限约束（超出只预览前缀）；表格最多展示 200 数据行 / 40 列，超出如实标注不提供展开；Markdown 大纲只含 ATX 标题，不含 Setext 标题或文档内标题跳转以外的大纲操作；HTML 只作源码展示，没有网页渲染、脚本执行或资源加载；图片缩放只在 25%–400% 的 9 个有限档位之间切换（Fit 与 100% 除外），不持久化缩放、不提供拖拽平移 / 旋转 / 编辑；仍不支持 PDF / Office / 视频预览。
- **测试**：`shell/artifacts_preview.rs`（M39 新增）`csv_parsing_handles_quotes_ragged_rows_and_empty_input`、`csv_table_caps_rows_and_reports_truncation`、`csv_table_caps_columns_before_padding`、`markdown_headings_skip_fences_and_clean_inline_markup`、`markdown_sections_include_intro_only_when_non_empty`、`zoom_levels_are_finite_and_clamped`、`fit_baseline_steps_from_displayed_fit_scale`、`html_source_is_sanitized_for_inert_display`、`image_dimensions_are_read_from_real_headers`、`webp_dimensions_and_malformed_headers_are_handled`。

#### 7.2.34 M41 会话内查找与 Markdown 导出（`a5c8a29` 并入 `c851530`、`26dc244`、`9518f59`、`f779a91`、`9f7ee36`；`workbench/find.rs`、`workbench/export.rs`、`workbench/view.rs`、`workbench/mod.rs`）

- **查找模型（`workbench/find.rs`，纯数据、不依赖 GPUI）**：
  - `FindField::{UserText, AssistantText}`；`FindMatch { block, field, start, end }` 用原始字节偏移；`FindResults { query, matches }`；`FindHighlight { ranges, active }` 与 `FindOverlay::highlight(block, field)` 供渲染层按块 / 字段取高亮；`FindDirection::{Next, Previous}`。
  - `FindResults::compute(blocks, query)`：查询去首尾空白后为空则返回空；逐字符小写折叠（`fold`）做大小写不敏感、非重叠的子串匹配，并把折叠后的字节位置映射回原文（多字节文本 / 大小写展开仍用原文字节区间）；只扫描 `Block::User { text }` 与 `Block::Assistant(assistant.text)`，工具卡、通知、委派块不参与。
  - `count_label`：空查询为空串、无命中为「无结果」、否则「当前 / 总数」；`step_cursor` 在首尾回绕（无当前命中时 `Next → 0`、`Previous → total-1`，空结果返回 `None`）；`highlight_segments` 把整段文本按命中范围切成普通 / 非当前命中（`Inactive`）/ 当前命中（`Active`）连续片段，供 `StyledText::with_runs` 使用。
- **按键与状态（`workbench/view.rs`）**：
  - 工作台根级捕获 `on_workbench_key_down`：`Esc`（无修饰）关闭查找并 `stop_propagation`；`⌘F` / `Ctrl+F`（`secondary` + 仅单修饰）打开查找；`⌘G` / `Ctrl+G` 前进、`Shift+⌘G` / `Shift+Ctrl+G` 后退（仅查找打开时）。查找输入框事件：`Change` 实时重算，`Enter` / `Shift+Enter` 步进。查找条按钮提供 `wb-find-prev`（Tooltip「上一项 Shift+Enter」）、`wb-find-next`（「下一项 Enter」）、`wb-find-close`（「关闭 Esc」），无命中时上一项 / 下一项禁用。
  - `open_find` 只在存在活动会话且不在首页（`!home_view_active()`）时打开：清空输入、聚焦并全选查询、重算命中；返回 `false` 时快捷键不拦截。`close_find` 清空查询与命中并把焦点还给 Composer；切换会话 / 回到首页 / 离开首页时 `reset_find_state`。
  - 命中重算用签名 `(session_id, query, block_count, assistant/user text bytes)` 跳过无变化重绘；查询变化时游标归零并滚动到首命中，内容只增不减时把游标夹到新总数内；`scroll_to_find_cursor` 把 `chat.stick = false` 并 `scroll.scroll_to_item(block)` 滚到当前命中块。
  - 查找条显隐走 `PresenceTransition::new(false, DURATION_STANDARD)`（160ms），`set_open` 传入 `reduce_motion`（关闭时立即卸载）；渲染时进行中每帧 `request_animation_frame`，按 `presence_opacity` 淡入并自下方 4px 落位。查找条 `wb-find-bar` 紧贴 Composer 上方（34px 高，搜索图标 + `Input` 占位「在对话中查找」+ 计数 + 上一项 / 下一项 / 关闭）。
- **高亮呈现**：用户气泡命中时用 `highlighted_styled_text` 生成 `StyledText` 行内 run（非当前命中 `warning` 30% 底、当前命中 75% 底）；助手块命中时保留 Markdown 渲染，并在块顶插入标记行 `wb-find-marker-{index}`（搜索图标 +「当前匹配 · N 处」或「N 处匹配」），整块加左侧 2px 警示边线与淡警示底色（当前 8% / 非当前 4%）。用户块不显示助手标记（测试断言 `wb-find-marker-0` 不存在）。
- **导出模型（`workbench/export.rs`）**：
  - `load_stored_messages(config_root, session_id)`：数据库不存在返回空列表；按 `HISTORY_PAGE = 500` 分页读完全部持久化消息（`MessageRepo::list_page`），打开 / 读取失败返回中文错误；只读不写库。
  - `export_dir_for(config_root, home)` 优先 `~/Downloads`（`is_dir()` 才用），否则 `<config_root>/exports/`；`write_export` 自动 `create_dir_all`，`unique_path` 在同名文件存在时顺延 `-2`、`-3`… 不覆盖；`export_filename` 为 `<清洗后标题>-<YYYYMMDD-HHMMSS>.md`（UTC）；`sanitize_filename` 保留字母数字（含中文）与 `_` / 内部 `.`，其余折叠为 `-`，裁掉首尾分隔符并限制 48 字符，空标题回退 `conversation`，Windows 保留设备名（CON / PRN / AUX / NUL / COM1-9 / LPT1-9）加 `_` 前缀。
  - `conversation_markdown(meta, stored, blocks)`：先按存储顺序导出全部持久化消息（`User` → 用户块，`Assistant` / `System` / `Tool` → 助手块，`tool_calls_json` 解析成工具卡）；再对账实时块：
    - 带 `message_id` 且该 id 已在存储中：跳过该块（助手块还会跳过紧随其后的历史工具块并把游标移到该消息之后）；带 `message_id` 但不在存储中的历史块原样输出、不参与正文对账（`foreign_history`）；
    - 不带 `message_id` 的实时块按回合缓冲（文本 / 工具 / 文本被工具切成多个助手块的情况），把连续助手片段拼接后与下一条未消费的存储助手消息按 trim 后正文匹配；命中则消耗存储消息、吞掉已落库片段与工具卡（工具按 id，或标题 / 状态 / 类型匹配），只输出额外未落库工具卡；匹配不上才按原顺序输出实时内容；
    - 无 `message_id` 的用户块按正文匹配未消费的存储用户消息，命中则跳过。
  - Markdown 结构：`# 标题`（空标题「未命名会话」）+ 事实列表（`- Agent：…`、可选 `- 模型：…`、可选 `- 项目：\`…\``、`- 导出时间：YYYY-MM-DD HH:MM:SS UTC`）+ `---` + `## 用户` / `## 助手` 正文；工具卡输出 `### 工具：<标题>`、状态 / 类型 / 位置列表、`**入参**` / `**输出**` / `**内容**` 围栏块与 `**Diff：<path>**`（旧行 `-`、新行 `+`，文件头 `--- a/<path>` / `+++ b/<path>` 或 `/dev/null`）；`fenced` 使用比内容里最长反引号串多一个的围栏；`one_line` 把标题 / 工具名压成单行并截断到 200 字符。
  - `export_session_markdown` 解析会话标题、Agent 展示名、模型展示名（会话模型或活动会话 Composer 模型）、工作区路径与当前对话流块，拼出 Markdown 后经 `export_to_file` 写盘；成功 Toast「已导出对话」+「已保存到 <完整路径>」，失败 Toast「导出失败」+ 中文原因。
- **导出入口**：对话页主顶栏会话操作菜单 `wb-header-session-menu`（省略号图标，下拉项「导出为 Markdown」）与侧栏会话行 `session_menu_items`（悬停省略号 / 右键菜单：标题标签、重命名、「导出为 Markdown」、危险色「删除」）共用同一导出路径。
- **边界**：查找只作用于当前已加载对话流里的用户 / 助手正文（未加载历史、工具卡、思考、通知 / 委派卡片都不参与），不支持正则、全词匹配或大小写敏感开关；助手块不做 Markdown 内联逐字高亮，只用块顶计数标记与边线 / 底色提示，用户块才是行内 run 高亮；草稿首页不响应 `⌘F`，切会话即清空查找。导出是当前时刻的快照副本，不修改会话或写回数据库，只支持 Markdown，不导出思考过程、附件 / 图片、用量、通知 / 委派卡片；整份文档一次性在内存拼出（无流式 / 分页写出），同名文件顺延后缀不覆盖。
- **测试**：`workbench/find.rs` 新增 `finds_user_and_assistant_text_case_insensitively_in_order`、`matches_multibyte_text_with_original_byte_offsets`、`empty_query_and_no_matches_report_honestly`、`step_cursor_wraps_in_both_directions`、`highlight_marks_only_the_active_range`；`workbench/export.rs` 新增 `export_filename_sanitizes_and_stamps_utc`、`format_utc_handles_known_timestamps`、`conversation_markdown_live_turn_repeating_stored_history_is_not_swallowed`、`conversation_markdown_live_turn_repeating_stored_text_remains_exported`、`conversation_markdown_reconciles_stored_system_message_history`、`conversation_markdown_reconciles_stored_tool_role_history`、`conversation_markdown_reconciles_text_tool_text_turn`、`conversation_markdown_uses_real_stored_and_live_content`、`conversation_markdown_skips_already_persisted_chat_blocks`、`conversation_markdown_does_not_duplicate_persisted_live_blocks_without_ids`、`conversation_markdown_reconciles_live_only_blocks_against_stored_tail`、`conversation_markdown_falls_back_to_blocks_without_stored_history`、`write_export_creates_directory_and_avoids_overwriting`、`export_dir_prefers_downloads_and_falls_back_to_config`、`loads_stored_messages_from_workbench_db`、`fenced_uses_longer_fence_when_content_has_backticks`；`workbench/view.rs` 新增 `cmd_f_opens_find_bar_and_steps_matches_without_motion`（`⌘F` 打开、`wb-find-bar` 显示、命中计数、Enter / Shift+Enter / `⌘G` / `⇧⌘G` 步进与回绕、助手块标记、Esc 关闭与 `reduce_motion` 立即卸载）。

#### 7.2.35 M42 总览会话看板搜索 / 状态筛选 / 排序 / 工作区筛选（`60d8610` 并入 `f6eff30`；`shell/pages.rs`、`shell/mod.rs`）

- **上限与快照**：`SESSION_BOARD_MAX_ENTRIES` 从 20 改为 50（总览看板与右栏看板分页共用同一常量）；`read_session_board_snapshot` 仍只读查询 `workspace.db`（`WorkspaceRepo::list(0, 500)`、`SessionRepo::list(0, 500)`，不跑 `migrate()`），排除待删会话后由 `map_session_board` 按 `updated_at` 倒序截断到 50 条，非委托子会话数超过 50 时置 `truncated`；`BoardSession` 保留 `created_at` 供「创建时间」排序。
- **筛选 / 排序模型（`pages.rs`，纯函数）**：
  - `BoardSort::{Recent, Created, Title}`（`ALL` 顺序即下拉顺序；标签「最近活动 / 创建时间 / 标题」，key `recent / created / title`）：最近活动按 `updated_at` 倒序、创建时间按 `created_at` 倒序、标题按 `to_lowercase()` 升序；同值均用会话 id 倒序兜底，标题排序再以 `updated_at` 倒序区分同名。
  - `BoardStatusFilter::{All, Running, WaitingApproval, Idle, Error}`（标签「全部 / 运行中 / 等待审批 / 空闲 / 错误」，key `all / running / waiting / idle / error`）；`BoardStatusCounts { total, running, waiting_approval, idle, error }` 与 `board_status_counts(sessions)` 基于完整快照统计（不受当前筛选影响），与真实计数，筛选芯片显示「<标签> <真实计数>」。
  - `BoardViewState { query, status, sort, workspace_id }`：`is_default()`（空查询、全部状态、最近活动、无工作区）、`has_active_filters()`（不含排序）、`motion_key()`（`status:sort:workspace`，不含搜索词避免每次键入重播动画）。
  - `board_session_matches_query`：忽略大小写与首尾空白，匹配标题、工作区名或 Agent id 的子串；空查询匹配全部。`filter_board_sessions` 先按状态、工作区、搜索词过滤，再在过滤结果内排序；`board_workspace_options` 从当前快照去重 `(workspace_id, workspace_name)` 并按名称（忽略大小写）排序。
- **壳层状态与刷新（`shell/mod.rs`）**：`ShellView` 持有 `board_search_input: Entity<InputState>`（占位「搜索标题、工作区或 Agent」，`Change` 事件只 `cx.notify()`，跨重绘保留查询）、`board_status_filter`（默认 `All`）、`board_sort`（默认 `Recent`）、`board_workspace_filter`（默认 `None`）；`refresh_session_board` 重新读快照并在读取成功且已选工作区不在新快照里时清掉工作区筛选；`clear_board_filters` 清空搜索框并复位状态 / 排序 / 工作区。筛选状态保存在内存，不写入 `config.json`。
- **界面（`session_board_section`）**：
  - 徽标：有过滤条件时显示「`筛选后 / 总数` 个会话」，否则「`总数` 个会话」；
  - 工具栏：可清空搜索框 + 排序下拉 `kettu-board-sort`（「排序：<当前标签>」）+ 工作区下拉 `kettu-board-workspace`（「工作区：<名称 / 全部>」，菜单含「全部工作区」与按名称排序的快照工作区）+「清除筛选」按钮 `kettu-board-clear-filters`（默认视图时禁用）；
  - 状态芯片行：`kettu-board-status-<key>` 依次显示「全部 N / 运行中 N / 等待审批 N / 空闲 N / 错误 N」，当前项高亮为主按钮；
  - 无匹配时显示「没有匹配的会话」与 `kettu-board-empty-clear-filters`「清除筛选」按钮；列表按 `motion_key` 做有限入场（与 M18 一致的 `transition_id("kettu-board-list", ...)`，不因输入搜索词而重播）；截断时底部注明「看板最多读取 50 条会话（按最近活动取前 50 条）；搜索、筛选与排序只作用于已读取的会话，更多会话请到工作台查看」。
- **边界**：总览看板只读取前 50 条（按最近活动截断），搜索 / 状态筛选 / 排序 / 工作区筛选都只作用于这份已读取快照，不是全库检索；状态计数同样基于快照，不是全库统计；仍只在进入总览路由、点「刷新」与停留总览页时的 30 秒 tick 重新读取（不是推送）；搜索词 / 筛选 / 排序只存在壳层内存，重启回到默认视图；没有批量操作；右栏上下文面板看板分页共用 50 条上限，但仍没有筛选 / 搜索 / 手动刷新。
- **测试**：`shell/pages.rs` 新增 `board_status_counts_match_snapshot_statuses`、`board_filter_matches_title_workspace_and_agent_case_insensitively`、`board_filter_applies_status_and_workspace_with_real_counts`、`board_sort_orders_by_recent_created_and_title`、`board_workspace_options_dedupe_and_sort_by_name`；既有 `session_board_maps_workspaces_statuses_and_order`、`session_board_is_capped_and_status_labels_are_chinese`、`board_session_is_plain_data` 随上限 50 更新；`shell/mod.rs` 新增 `session_board_snapshot_caps_at_fifty_and_counts_match_snapshot`（快照截断到 50、`truncated` 为真、创建时间保留、状态计数之和等于快照总数）。

#### 7.2.36 M43 命令面板最近使用命令（`e54dae1` 并入 `d48677e`；`command_palette.rs`、`shell/mod.rs`、`melody-core/src/config.rs`）

- **配置（`config.rs`）**：`COMMAND_PALETTE_RECENT_MAX = 8`、`COMMAND_PALETTE_RECENT_ID_MAX_CHARS = 128`；`CommandPaletteSettings { recent_command_ids: Vec<String> }`（`#[serde(default)]`，挂在 `AppConfig.command_palette`，旧配置自动为空列表）。`sanitize` 去空白、丢弃空串 / 超过 128 字符 / 重复项（保留最靠前的一条）并截断到 8 条；`record_recent(id)` 去空白、拒绝空串与超长 id，把 id 去重后插到最前再 `sanitize`，返回列表是否真的变化（已在最前时返回 `false` 不写盘）；`recent()` 返回最新在前的切片；`AppConfig::normalize` 调 `command_palette.sanitize()`。
- **命令模型与解析（`command_palette.rs`）**：
  - `CommandItem::storage_key()` 提供稳定持久化 key（内置命令为 kebab-case 英文名，插件命令带插件 id）；`is_dynamic()` 标记插件动态命令；`RECENT_SECTION_TITLE = "最近使用"`。
  - `PaletteRow::{RecentHeader, CategoryHeader, Command}` 统一结果区行模型；`resolve_recent_commands(recent_ids, catalog)` 按存储顺序（最新在前）返回当前目录里可解析的命令，重复 id 只留第一条，跳过未知 id（旧版本删除的命令 / 脏数据）与所有插件动态命令，最多 8 条。
  - `build_rows(query, recent_ids, catalog)`：查询 trim 后为空时，先插入「最近使用」标题与可解析的最近命令，再按分类顺序列出其余命令（最近使用过的命令不在下方重复出现；被最近命令完全覆盖的分类不再显示空分类标题）；非空查询只按 `filter_commands` 过滤并按分类分组，不插入最近分组。`row_commands` / `row_command_count` / `rendered_row_index` 负责命令行顺序与含标题行的真实滚动行号。
- **记录时机（`shell/mod.rs`）**：`run_command` 先取 `id.storage_key()`，命令分发完成后调用 `record_recent_command`（必须在主题 / 毛玻璃 / 减弱动态效果等会同步写配置的命令之后，避免旧快照覆盖刚写入的配置）；只有 `record_recent` 返回变化时才经 `AppState::replace_config` 防抖落盘。
- **界面**：命令面板空查询时在结果区顶部渲染「最近使用」分组标题（`render_recent_header`）与最近命令行；键盘上下高亮与滚动定位把标题行计入行号；输入查询后进入普通分组过滤，不在结果里额外插入最近分组；未知 / 插件动态 id 全部失效时不渲染空分组，完整目录照常显示。
- **边界**：最近使用只记录内置命令 key，插件动态命令不进入也不展示在最近分组；最多 8 条、id 最长 128 字符；只在空查询显示，搜索时不影响过滤结果；没有固定 / 收藏、别名编辑或用户自定义命令。
- **测试**：`melody-core/src/config.rs` 新增 `command_palette_recent_ids_sanitize_dedupe_and_roundtrip`；`command_palette.rs` 新增 `rendered_row_index_accounts_for_category_headers_and_recent_section`、`storage_keys_are_unique_and_ascii`、`recent_ids_resolve_unknown_and_plugin_ids_are_skipped`、`empty_query_shows_recent_section_above_full_list_without_duplicates`、`empty_query_omits_category_headers_fully_covered_by_recent`、`invoking_a_command_moves_it_to_front_of_recent`、`non_empty_query_filters_normally_without_recent_section`；`catalog_covers_the_spec_high_frequency_commands` 在 M46 后更新为 32 条命令。

#### 7.2.37 M44 MCP 服务器连接测试与工具探测（`008b431` 并入 `bd19241`、`b3ee06f`、`54b4f95`、`ef20e58`；`mcp_probe.rs`、`settings/mcp_page.rs`、`shell/mod.rs`、`main.rs`）

- **协议常量与结果模型（`mcp_probe.rs`）**：`PROTOCOL_VERSION = "2024-11-05"`、`DEFAULT_PROBE_TIMEOUT = 10s`、`MAX_PROBE_TOOLS = 100`、`MAX_TOOL_NAME_CHARS = 128`、`MAX_TOOL_DESCRIPTION_CHARS = 240`、`MAX_TOOL_PAGES = 5`；`ProbeTool { name, description }`；`ProbeStatus::{Connected, Failed}`（M44 时曾有 `Unsupported`，M55 已移除）；`ProbeReport { status, server_name, server_version, protocol_version, tools, total_tools, tools_truncated, has_more_tools, tool_text_truncated, error, elapsed_ms }`，`is_connected()` 与 `status_text()`（成功为「连接成功 · <名称> <版本> · 发现 N 个工具」+ 截断 / 更多分页说明；失败为「连接失败：<原因>」；M44 时的「不支持」分支已由 M55 的旧版 SSE 探测取代）。`probe_server(server, timeout)` 先调用 `server.validate()`，再按传输方式分派（M44 对 `sse` 返回 `Unsupported`，M55 改为 `probe_sse`，见 §7.2.47），永远返回结构化报告。
- **stdio 探测**：启动子进程（`configure_process_group` 独立进程组，超时 / 结束 / `Drop` 整组回收），按 NDJSON 行发送 `initialize` → `notifications/initialized` → `tools/list`（请求 id 固定递增）；解析响应时匹配 id、识别 JSON-RPC 错误；单行输出上限 1 MiB、响应有界通道（64 行）、stderr 保留尾部 4 KiB 用于错误提示；支持 `tools/list` 的 `nextCursor` 分页（最多 5 页 / 100 个工具）；超时后杀子进程并报「超时」。
- **HTTP / HTTPS 探测**：
  - `parse_http_url` 只接受 `http://` 与 `https://`，默认端口 80 / 443，解析路径与 authority；请求头固定 `Content-Type: application/json`、`Accept: application/json, text/event-stream`，初始化响应带 `Mcp-Session-Id` 时后续请求附带该头，初始化后附带 `MCP-Protocol-Version`。
  - `http://` 走内置 HTTP/1.1 客户端（`http_post_tcp`）：`POST` + `Content-Length` + `Connection: close`，支持 `Content-Length`、分块传输（含 trailer 与 0 块结束判定）、1xx 临时响应、JSON 与 SSE 响应体（`extract_http_reply` 解析 SSE `data:` 事件）；响应上限 2 MiB。
  - `https://` 走系统 `curl`（`curl_args`：`-sS -i -N --suppress-connect-headers --max-time <秒> -X POST -H ... --data-binary @- <url>`），进程组回收 + 流式有界读取；`parse_http_response_transfer_decoded` 跳过代理 CONNECT 的 `200 Connection established` 块、不对 curl 已解码的分块体二次解码，并剥离 curl 输出的 trailer 行；未读到零块 / trailer 前不误判完成（`54b4f95`、`b3ee06f`）。
  - `notifications/initialized` 要求 2xx；成功解析 `serverInfo` 与 `protocolVersion`，再按分页拉取 `tools/list` 并截断名称 / 描述；失败给出中文原因（解析 / HTTP 状态 / 超时 / 过大响应 / curl 启动失败等）。
- **SSE 传输边界**：M44 合入时 `McpServerTransport::Sse`（旧版 HTTP+SSE 常驻事件流）返回 `Unsupported` 与中文说明「暂不支持 SSE 连接测试…」；**M55（`812d1bb` + `4f6455a`）已改为真实探测旧版 HTTP+SSE 传输**（GET 事件流 → `event: endpoint` → POST `initialize` / `notifications/initialized` / `tools/list` → 从 `event: message` 按 id 取回响应，`endpoint` 必须同源，上限见 §7.2.47），`ProbeStatus::Unsupported` 随之移除。HTTP 响应正文为 `text/event-stream` 的 Streamable HTTP 服务器仍可用 `http` / `https` 传输探测。
- **共享探测状态与界面（`shell/mod.rs`、`settings/mcp_page.rs`）**：
  - `ShellView` 持有 `mcp_probe_hub: Entity<McpProbeHub>`（`mcp_probe_hub()` 供设置页读取）；`McpProbeHub` 维护 `states: HashMap<String, McpProbeState>` 与 `sequences`，`start / start_keyed` 把状态置 `Running`、在后台执行器运行 `probe_server`，`finish` 只接受最新代次结果（旧任务丢弃），`clear` 推进代次并移除状态；状态在设置子页间保留，重启不保留。
  - `McpPage` 惰性绑定壳层 hub 并 `observe` 重绘（壳层不可用时退回页面私有 hub）；列表行按钮 `mcp-test-<id>`（「测试连接」/「测试中…」，运行中禁用，Tooltip「启动服务器并请求 initialize 与 tools/list」）；编辑器按钮 `mcp-editor-test`（「测试连接」，Tooltip「按当前草稿校验并测试连接（无需先保存）」），使用独立键 `editor:<id>` 与已保存行结果隔离，校验失败在编辑器中显示提示且不启动探测；取消编辑、保存、删除服务器时清掉对应探测状态。
  - 结果区：运行中显示「测试中…正在启动服务器并请求 tools/list」（M55 改为「测试中…正在连接服务器并请求 tools/list」）；成功显示成功色状态文案 + 耗时、协议版本、工具列表（名称 + 描述）与截断 / 更多分页说明，无工具显示「服务器没有声明任何工具」；M44 的「不支持」警示展示已随 M55 移除；失败显示危险色原因 + 耗时；结果以有限淡入呈现（`transition_id("mcp-probe", ...)`，受 `reduce_motion` 控制）。
- **边界**：探测是设置页一次性只读展示，不保存探测结果到配置、不把探测到的工具注入会话或改动已配置服务器；M44 时 `sse` 传输不支持连接测试，M55 已补齐旧版 HTTP+SSE 探测（§7.2.47）；`https://` 依赖系统自带 `curl`，`http://` 使用内置客户端；`tools/list` 最多跟随 5 页 / 展示 100 个工具，工具名与描述会截断；默认超时 10 秒；没有 OAuth / 凭据管理 / JSON 批量导入。
- **测试**：`mcp_probe.rs` 新增 22 个单测：`initialize_request_has_expected_shape`、`jsonrpc_line_is_compact_newline_terminated`、`rpc_response_parsing_matches_ids_and_reports_errors`、`initialize_reply_extracts_server_identity_and_errors`、`tools_reply_maps_and_caps_tools`、`http_url_parsing_handles_defaults_paths_ports_and_errors`、`http_request_building_includes_headers_and_body`、`http_response_parsing_handles_content_length_chunked_and_interim`、`curl_style_transfer_decoded_responses_are_not_dechunked_twice`、`curl_args_suppress_proxy_connect_headers`、`curl_connect_block_is_skipped_before_the_real_response`、`raw_chunked_with_trailers_completes_at_the_zero_chunk`、`curl_decoded_bodies_strip_trailer_lines_before_parsing`、`sse_messages_and_replies_are_parsed`、`sse_probe_reports_unsupported_honestly`（M55 已移除，改为 §7.2.47 的 SSE 探测测试）、`status_text_summarizes_connected_and_failed_reports`、`invalid_server_settings_fail_before_spawning`、`stdio_probe_handshakes_and_lists_tools`、`stdio_probe_reports_rpc_errors_and_bad_shapes`、`stdio_probe_times_out_and_kills_the_child`、`stdio_probe_reports_spawn_and_early_exit_failures`、`http_probe_handshakes_against_a_local_server`。

#### 7.2.38 M45 外部 Agent 会话导入预览 / 多选批量 / 已导入筛选（`9af285b` 并入 `117c294`；`workbench/import.rs`）

- **常量与模型**：`BATCH_IMPORT_LIMIT = 20`、`PREVIEW_MESSAGE_LIMIT = 20`、`PREVIEW_TEXT_LIMIT = 240`（沿用 420px 面板、200 文件 / 2,000 消息扫描上限）；`PreviewMessage { role, role_label, text, truncated }`、`TranscriptPreview { messages, total, omitted }`；`role_label` 返回「用户 / 助手 / 系统 / 工具」。
- **只读消息预览**：
  - `preview_snippet(raw, limit)` 把空白折叠为单行并按字符数截断（超出追加 `…` 并置 `truncated`，按字符边界切）；`preview_message` 优先取真实正文，正文为空时依次回退到「（思考）…」「（工具调用）…」（拼接工具名）与「（空消息）」，不补造内容；`transcript_preview_messages` 只取前 20 条并计算 `omitted`，`omitted_note` 生成「仅预览前 20 条消息，共 N 条（其余 M 条未展示）」。
  - UI：点击行（`click_import_transcript`）聚焦该会话为预览目标（`selection_seq` 仅在目标变化时自增）并切换勾选；已导入行只预览不勾选；预览区 `wb-import-preview`（最高 220px、可滚动、`selection_seq` 驱动 160ms 淡入受 `reduce_motion` 控制）显示「预览 · 标题」、已导入徽标、消息总数、关闭按钮 `wb-import-preview-close`，逐条行 `wb-import-preview-row-{i}` 为角色色标 + 最多 3 行正文片段，末尾给出省略说明；空会话显示「这条会话没有可预览的消息」。
- **多选与批量（纯函数）**：
  - `BatchPlan { selected, deferred, dropped }` 与 `plan_batch(transcripts, picked, imported)`：按扫描结果顺序取仍被勾选、未导入且不重复的路径，超出 20 个的部分计入 `deferred`（仍保持勾选），已导入 / 失效的勾选计入 `dropped`；`toggle_pick` 拒绝勾选已导入项；`visible_pickable_keys` / `select_all_visible` / `prune_picks` 覆盖「全选可见」与扫描刷新后的勾选清理。
  - `BatchImportSummary { imported, skipped, failed, deferred, first_error }`：`summary_text()` 输出「批量导入结果：成功 X · 跳过（已导入）Y · 失败 Z」；`deferred_note()` 输出「单次最多导入 20 个，另有 N 个仍保持勾选，可再次点击导入」；`has_failures()` 控制危险色。
  - `ImportState` 新增 `hide_imported`、`picked`、`selection_seq`、`batch_result`（`imported_paths` 与「已导入」徽标 M22 已有；M45 以它们实现「隐藏已导入」筛选、已导入项不可勾选与批量结果摘要）；`visible()` 同时应用 Agent 筛选与「隐藏已导入」（仅影响展示）；`picked_count()` 按 `plan_batch` 统计有效勾选；`visible_pickable_count()` / `select_all_visible()` 只覆盖当前可见且未导入的会话。
- **面板与交互**：工具栏说明改为「点击会话查看预览并勾选，可多选后批量导入到当前工作区。」；多选操作栏 `wb-import-selection` 显示「已选 N 个 / 未勾选会话」+「隐藏已导入 / 显示已导入」（`wb-import-toggle-imported`）+「全选可见」（`wb-import-select-all`）+「清除」（`wb-import-clear-picks`）；列表行左侧显示标记（已导入绿色对勾 / 已勾选主色对勾 / 未勾选空白框），保留标题、Agent 胶囊、「已导入」徽标、相对更新时间、消息数与源路径；底部按钮 `wb-import-confirm` 文案为「导入 N 个」（未选时「导入会话」、导入中「导入中…」），超过 20 个时提示「已选 N 个，单次最多导入 20 个，超出部分仍保持勾选」，并显示批量摘要、被推迟说明与「首个失败原因：…」。
- **批量导入行为**：`import_picked_transcripts` 要求活动工作区与工作台存储可用；没有有效勾选时区分「请先勾选要导入的会话」与「勾选的会话均已导入或不在扫描结果中，请重新勾选」；逐个按扫描顺序导入（写入前再次 `find_imported_session` 检查，已导入则计入跳过并清掉勾选；`import_transcript_session` 成功则写入 `imported_paths` 并清掉勾选，失败记入 `failed` 与 `first_error`）；全部完成后保存 `batch_result`，有导入时 `reload`；仅「成功 1 个且无跳过 / 失败 / 推迟」时自动 `select_session` 打开该会话，批量场景保留列表面板与结果摘要。
- **边界**：预览仅前 20 条消息且单条截断到 240 字符，没有全文预览 / 编辑；单次批量最多 20 个会话（超出仍勾选、需再次点击），只导入到当前活动工作区；仍按 `external_path` 去重，不能重复导入或增量同步；已导入项不可勾选，「隐藏已导入」只影响列表展示；不写回源 Agent，也不继承源 Agent 的会话 id。
- **测试**：`workbench/import.rs` 新增 `preview_limits_to_first_messages_and_reports_omitted`、`preview_snippet_truncates_on_char_boundaries`、`preview_message_maps_roles_and_falls_back_honestly`、`selection_model_skips_imported_and_selects_visible`、`plan_batch_applies_limit_in_scan_order`、`batch_summary_reports_counts_and_limit_note`、`import_state_marks_imported_and_counts_picks`；既有 `filter_transcripts_by_agent_and_all`、`agent_chips_sort_by_count_then_label`、`build_import_maps_session_and_messages`、`build_import_falls_back_for_empty_title_and_missing_times`、`format_updated_at_is_relative_then_date`、`import_state_visible_and_selected_respect_filter` 保留。

#### 7.2.39 M46 分屏持久化、快捷键与命令面板入口（`14b8a73` 并入 `4d65663`、`291e649`；`shell/split_pane.rs`、`shell/mod.rs`、`shell/workbench/view.rs`、`command_palette.rs`、`shortcuts.rs`、`menus.rs`、`melody-core/src/config.rs`）

- **配置模型（`config.rs`）**：`WorkbenchSettings` 新增 `split_open: bool`（默认 `false`）与 `split_ratio: f32`（默认 `0.5`）；常量 `WORKBENCH_SPLIT_RATIO_MIN = 0.25`、`WORKBENCH_SPLIT_RATIO_MAX = 0.75`、`WORKBENCH_SPLIT_RATIO_DEFAULT = 0.5`；`clamp_split_ratio` 把有限值夹到 `0.25..=0.75`、非有限值回退 `0.5`；`sanitize` 钳制比例；`split()` 返回钳制后的 `(bool, f32)`；`set_split(open, ratio)` 写入并钳制；`#[serde(default)]` 兼容旧配置。
- **分屏状态与写回（`split_pane.rs`）**：`SplitPaneState::restore(open, ratio)` 恢复开关与钳制后的比例并清空拖拽态（`drag_origin` / `drag_started`）；`persisted()` 返回当前 `(open, clamp_ratio(ratio))`；`write_to(&mut WorkbenchSettings)` 比较钳制后的值，只有真的变化才经 `set_split` 写入并返回 `true`（拖拽期间只改内存比例，不写配置）。
- **壳层接线（`shell/mod.rs`）**：
  - 启动：从 `AppState::workbench().split()` 读取 `(split_open, split_ratio)`，以 `SplitPaneState::restore` 构造 `workbench_split`；若 `split_open` 为真则 `ensure_workbench_secondary` 创建紧凑次窗格并 `set_split_open(true)`，同步恢复分屏布局。
  - `persist_workbench_split` 经 `AppState::update` 复制 `workbench()` 设置、调用 `split.write_to`，变化时 `set_workbench` 防抖落盘；`toggle_workbench_split` 打开时创建次窗格并持久化、关闭时走 `close_workbench_split` 释放次窗格、清 `split_open` 并持久化（保留上次比例）；`ensure_workbench_secondary` 复用给启动恢复与首次打开。
  - 拖拽持久化：`begin_split_drag`（仅打开分屏时记录起点）、`drag_split_divider` 只更新内存比例；`end_split_drag` 在 `is_dragging()` 时 `end_drag` 并 `persist_workbench_split`；根容器 `on_mouse_up` / `on_mouse_up_out` 都绑定它；`render` 每帧兜底 `drag_started() && !cx.has_active_drag()` 时结束拖拽并持久化，覆盖松手事件丢失（如失焦）的情况。
- **入口（快捷键 / 菜单 / 命令面板 / 工具提示）**：
  - `shortcuts.rs` 新增 `ShortcutAction::ToggleWorkbenchSplit` 与 `SHORTCUT_SPECS` 项 `id: "toggle-workbench-split"`（组 `ViewAppearance`，标题「切换分屏」，说明「展开 / 收起工作台双栏分屏」，macOS `cmd-\`、其他 `ctrl-\`）；规格表从 15 条增至 16 条（14 条带全局键位 + 2 条仅菜单栏）；新增 `shortcut_hint(id)` 返回当前平台键帽（`⌘\` / `Ctrl+\`），目前仅分屏开关 `wb-header-split` 的 Tooltip 键位从这里取（其余既有 Tooltip 文案保持不变）。
  - `menus.rs` 在 View 菜单「上下文面板」与「保存工作台文件」之间加入「切换分屏」；`shell/mod.rs` 根容器绑定 `on_action(Self::on_toggle_workbench_split_action)`，从任意路由触发先 `navigate_to(ShellRoute::Workbench)` 再切换。
  - `command_palette.rs` 新增 `CommandId::ToggleWorkbenchSplit`（storage key `toggle-workbench-split`，标题「切换分屏」，副标题「展开 / 收起工作台双栏分屏」，分类 `AppearanceAndView`，含 workbench / split / pane / 双栏 / 分屏 / 窗格 / 工作台 / 切换关键词）；`COMMANDS` 从 31 条增至 32 条（导航 20 / 外观与视图 9 / 工具与系统 3）；`run_command` 中先导航到工作台再调用 `toggle_workbench_split`。
  - `workbench/view.rs` 的 `wb-header-split` Tooltip 改为 `分屏 <键位>` / `关闭分屏 <键位>`（`shortcut_hint("toggle-workbench-split")`），`wb-header-split-close` 保持「关闭分屏」。
- **边界**：仍只支持主窗格 + 紧凑次窗格两栏，不支持 3 栏以上或嵌套分屏；分屏开关与比例持久化在 `config.json` 的 `workbench.split_open` / `workbench.split_ratio`（越界 / 非有限值加载时钳制或回退 `0.5`，关闭分屏保留上次比例），启动时恢复打开状态并创建次窗格；拖拽过程中不写盘、松手或渲染兜底才写入，拖拽无动画；紧凑次窗格从空会话开始、隐藏侧栏、不写回持久化的选中工作区 / 会话、不接管全局引擎命令与窗口焦点，关闭分屏即释放次窗格及其引擎 / 终端；切到非工作台路由时分屏状态保留在内存中。
- **测试**：`melody-core/src/config.rs` 新增 `split_pane_settings_default_clamp_and_roundtrip`；`shell/split_pane.rs` 新增 `restore_clamps_ratio_and_discards_drag_state`、`drag_end_commits_ratio_to_workbench_settings`；`shortcuts.rs` 新增 `shortcut_hint_follows_the_platform_keycaps` 并把带全局键位的断言更新为 14；`shell/mod.rs` 新增 `palette_command_toggles_split_and_persists`、`shell_restores_persisted_split_layout_on_startup`、`split_shortcut_toggles_split`、`render_time_lost_mouse_up_fallback_persists_dragged_ratio`；`command_palette.rs` 的 `catalog_covers_the_spec_high_frequency_commands` 更新为 32 条命令并确认包含 `ToggleWorkbenchSplit`。

#### 7.2.40 M48 排队消息持久化（`5de0b61` + `a770f69`，合并 `4897d34`；`agents-db/src/schema.rs`、`repo/queued_prompt.rs`、`repo/mod.rs`、`workbench/store.rs`、`workbench/view.rs`）

- **迁移 V8（`queued_prompts`）**：`MIGRATION_V8` 新建 `queued_prompts`（`id` 主键、`session_id REFERENCES sessions(id) ON DELETE CASCADE`、`position`、`text`、`files_json`、`images_json`、`paused INTEGER NOT NULL DEFAULT 0`、`created_at`）与索引 `idx_queued_prompts_session_position (session_id, position)`；`BUSINESS_TABLES` 从 16 扩到 17，`LATEST_VERSION` 7 → 8。
- **仓储（`agents-db/src/repo/queued_prompt.rs`）**：`QueuedPromptDraft { text, files_json, images_json }`、`QueuedPromptRow { id, session_id, position, text, files_json, images_json, paused, created_at }`、`QueuedPromptRepo`：`list_by_session`（按 `position ASC, created_at ASC, id ASC` 排、分页受 `checked_paging` 约束）、`save_for_session(session_id, prompts, paused)`（事务内先删该会话旧行再按数组顺序从 0 重新编号写入，空队列等于清空）、`set_paused`、`get`、`delete`、`delete_by_session`、`count_by_session`；经 `crates/agents-db/src/repo/mod.rs` 与 `schema.rs`（`agents_db::schema::{QueuedPromptDraft, QueuedPromptRepo, QueuedPromptRow}`）导出。
- **存储层（`workbench/store.rs`）**：`StoredQueuedPrompt`、`QueuedPromptSnapshot { prompts, paused }`；`list_queued_prompts`（按 `PAGE_LIMIT` 分页读完，任一行 `paused` 即记为暂停）、`save_queued_prompts`、`delete_queued_prompts`、`clear_queued_prompts`。`prune_empty_sessions`（`a770f69`）除「改过名 / 发过消息」外，还保留 `count_by_session > 0` 的会话——删掉会经外键级联丢失待发队列。
- **工作台读写（`workbench/view.rs`）**：
  - 状态：`queued_loaded: HashSet<String>`（每会话只恢复一次）、`queued_dispatch_pending: HashSet<String>`（恢复出的未暂停队列等历史加载后再派发）；附件落库编码 `encode_queued_files` / `decode_queued_files`（JSON 数组）与 `encode_queued_images` / `decode_queued_images`（图片字节 base64 编进 JSON），空附件写 `None`，损坏 JSON 回退为空附件。
  - 写回：`persist_queued` 以内存队列为准整队写回（`paused = !队列为空 && queued_paused.contains`），在入队、派发成功 / 失败回滚、单条删除、暂停（Stop / 回合 Error）、恢复（`resume_queued`）、清空（`clear_queued` 调 `clear_queued_prompts`）与删除会话（`forget_session` 调 `delete_queued_prompts`，另有外键级联兜底）时调用；写库失败只记 `tracing::warn!`。
  - 懒恢复：选中 / 打开会话时 `load_active_history` 调 `restore_queued`，从库里按顺序还原消息与附件（新分配本地 `id`）并恢复 `queued_paused`；暂停队列不登记自动派发；未暂停队列仅在 `queue_ready_to_dispatch`（未暂停、会话未在运行、状态不是 `Error`、引擎可用）时登记 `queued_dispatch_pending`，并在历史事件到达 / 对话流已加载后经 `maybe_dispatch_restored_queue` 派发队首，避免旧历史回填覆盖刚发的消息。撤销删除会话（`reset_session_runtime`）只清内存运行态并移除 `queued_loaded`，库里的排队行保留，重新选中会话时再次恢复。
- **边界**：队列只保存在本机 SQLite（不跨设备 / 不同步）；内存是队列顺序的权威，每次整队替换（事务内删旧写新），不是逐行增量写入；暂停态按会话记录（同会话各行 `paused` 一致）；空队列会删掉该会话全部排队行；附件以 JSON 文本原样往返（图片 base64），不做额外校验；恢复出的队列必须等历史加载完成且会话空闲才会自动发出，暂停队列始终需要用户点「继续发送」；写库失败只记日志、不阻断界面队列。
- **测试**：`queued_prompt.rs` 新增 `save_and_list_roundtrips_order_and_attachments`、`save_replaces_queue_and_preserves_paused_flag`、`delete_and_clear_are_scoped_per_session`、`deleting_session_cascades_queued_prompts`、`missing_session_insert_is_rejected_by_foreign_key`；`workbench/store.rs` 新增 `queued_prompts_roundtrip_order_pause_and_session_delete` 并更新 `prune_empty_sessions_keeps_titled_and_used_sessions`（保留只有排队消息的会话）；`workbench/view.rs` 新增 `queued_attachment_json_roundtrips_files_and_images`、`queued_prompt_persists_restores_and_skips_paused_auto_dispatch`（恢复顺序 / 附件 / 暂停态、暂停队列不自动发送、继续发送后库中减少已发一条、未暂停队列等待历史加载后派发）。

#### 7.2.41 M49 全局消息搜索弹窗（`e3a26de`，合并 `717e6b9`；`search_dialog.rs`、`shell/mod.rs`、`shortcuts.rs`、`menus.rs`、`command_palette.rs`、`main.rs`）

- **常量**：`SEARCH_DIALOG_WIDTH = 600px`、`SEARCH_DIALOG_RADIUS = 12px`、`SEARCH_TOP = 88px`、`RESULTS_MAX_HEIGHT = 420px`、`SCRIM_OPACITY = 0.3`、`SEARCH_DEBOUNCE_MS = 120`、`MIN_QUERY_CHARS = 2`、`SEARCH_RESULT_LIMIT = 50`。
- **纯模型（`search_dialog.rs`）**：`trimmed_query`；`query_is_searchable`（去掉空白后字符数 ≥ 2）；`HitRole::{User, Assistant, System, Tool, Unknown}`（中文标签「用户 / 助手 / 系统 / 工具 / 消息」）；`SnippetSegment::{Plain, Highlight}` 与 `split_snippet`（成对 `«…»` 之间进高亮、标记本身不显示；未配对的 `«` / `»` 按字面保留；空 `«»` 不产生高亮段）；`MessageHit { message_id, session_id, session_title, role, snippet, created_at }`；`group_hits`（按会话分组并保持首次出现顺序，不重排相关度）、`HitCount` / `hit_at` / `rendered_row_index`（计入每个分组标题的真实滚动行号）、`step_selection` / `clamp_selection`（复用命令面板的循环步进与夹取）；`SearchStatus::{Idle, Searching, Results, NoResults, Error(String)}`。
- **检索（`run_search`）**：只读打开 `<config_root>/workbench/workbench.db`（不跑迁移）；数据库不存在返回中文说明「还没有可搜索的会话数据…」；调用既有 `MessageRepo::search(trimmed, SEARCH_RESULT_LIMIT)`（FTS5 `messages_fts` 由触发器与 `messages` / `sessions` 同步，正文与标题都索引、CJK 逐字切分、bm25 权重 `6.0` / `2.0`、`created_at DESC` 兜底、摘要使用 `«` / `»` 标记），再按 `message_id` 查回角色；查询为空 / 过短返回空；查询每次变化推进 `request_seq`，过期结果与已关闭弹窗的结果丢弃。
- **视图（`SearchDialog`）**：顶部 88px、600px 宽模态面板 + 30% 遮罩；输入框占位「搜索所有会话的消息…」；显隐走 160ms `PresenceTransition`（`reduce_motion` 瞬切），关闭渐出播完才卸载。状态区：空白提示「搜索所有会话的消息」/ 不足 2 字符提示「至少输入 2 个字符」/「正在搜索「…」…」/「没有找到包含「…」的消息」/ 失败显示「搜索消息失败」+ 原因 + `search-dialog-retry`「重试」/ 结果区 `search-dialog-results`（最高 420px 内部滚动）。分组头显示会话标题（空标题回退「未命名会话」）+「N 条」；命中行 `search-dialog-hit-{i}` 显示角色徽标（用户主色、其余弱化）与 `snippet_styled_text`（高亮段半粗 + 强调底色、普通段前景色）；底部提示「↑↓ 选择 · ↩ 打开会话 · esc 关闭」与右侧状态（「输入至少 2 个字符」/「搜索中…」/「N 条命中 · M 个会话」/「0 条命中」/「搜索失败」）。面板捕获阶段截获 `MoveDown` / `MoveUp` / `Enter` / `Escape`：上下首尾回绕并滚动定位到含标题行的真实行号，`Enter` 或点击命中行打开，`Esc` / 点遮罩关闭并把焦点还给壳层。
- **壳层接线（`shell/mod.rs`）**：`ShellView` 持有 `search_dialog: Entity<SearchDialog>`；打开时先关命令面板、命令面板打开时先关搜索弹窗（两层模态不叠加）；首次引导可见期间两者都不响应；打开命中 `open_search_hit` 按 `session_id` 从数据库读取所属工作区，经 `resume_board_session` 切到工作台并选中会话（会话不存在只记日志），随后 `on_search_dismissed` 把焦点还给壳层；`⌘⇧F` / `Ctrl+Shift+F`（`OpenSearch`）呼出 / 收起，macOS View 菜单加「搜索消息…」，命令面板 `OpenSearchMessages` 标题「搜索消息」、副标题「在所有会话的消息正文中全文检索」、分类 `Navigation`、快捷键 `open-message-search`。
- **快捷键与命令计数**：`SHORTCUT_SPECS` 从 16 条增至 17 条（15 条带全局键位 + 2 条仅菜单栏）；`COMMANDS` 从 32 条增至 33 条（导航 21 / 外观与视图 9 / 工具与系统 3）；`menus.rs` 测试断言包含「搜索消息…」。
- **边界**：只检索已落库到 `messages` 表的本地消息（未落库的实时块与排队提示词搜不到）；单次只取前 50 条、无分页 / 「更多」；匹配是 FTS5 查询（CJK 逐字 + 短语匹配），不是子串 / 正则 / 全词 / 大小写敏感开关；标题命中同样返回对应消息；打开命中只跳到会话、不定位到具体消息气泡；没有按角色 / 会话 / 时间筛选；数据库为只读打开，不跑迁移。
- **测试**：`search_dialog.rs` 新增 `snippet_splitting_marks_highlight_segments`、`snippet_splitting_keeps_unmatched_markers_literal`、`query_trimming_and_search_threshold`、`hits_group_by_session_preserving_first_seen_order`、`selection_steps_wrap_and_clamps_over_flattened_hits`、`rendered_row_index_accounts_for_group_headers`、`role_labels_are_chinese_and_stable`、`run_search_returns_real_fts_hits_with_roles`、`search_result_limit_is_bounded`、`dialog_opens_filters_selects_opens_hit_and_closes`（打开 → 去抖后真实 FTS 命中 → ↑↓ 与 Enter / 鼠标点击打开 → 无结果 Esc 关闭并触发焦点归还）；`shell/mod.rs` 新增 `message_search_shortcut_filters_and_opens_session`（快捷键打开、`search-dialog-panel` 探针、真实命中、Enter 打开并切到会话、命令面板命令打开与 Esc 关闭）；`command_palette.rs` 新增 `search_messages_command_is_searchable_and_has_shortcut` 并把 `catalog_covers_the_spec_high_frequency_commands` 更新为 33 条；`shortcuts.rs` 带键位断言从 14 更新为 15。

#### 7.2.42 M50 首次运行引导覆盖层（`40a3e0c`，合并 `c18f1cd`；`onboarding.rs`、`shell/mod.rs`、`melody-core/src/config.rs`、`main.rs`）

- **配置模型（`config.rs`）**：`OnboardingSettings { completed: Option<bool> }`（字段级 `#[serde(default = "legacy_onboarding_completed")]` 返回 `None`，整个 `onboarding` 字段缺失时用 `legacy_onboarding_settings()` 同样得 `None`）；`Default` 为 `Some(false)`（全新安装展示）。`is_completed()` = `completed.unwrap_or(true)`（`None` 按已完成）；`should_show()` = 仅显式 `Some(false)` 才展示；`mark_completed` / `mark_skipped` 都写 `Some(true)`；`reset` 写 `Some(false)`；`sanitize()` 把遗留的 `None` 归一成 `Some(true)`；`AppConfig.onboarding` 接入 `normalize()`。
- **流程状态机（`onboarding.rs`）**：`OnboardingStage::{Welcome, Agents, Finish}`（`ALL`、`index`、`key` = `welcome/agents/finish`）；`OnboardingExit::{Completed, Skipped}`；`EnterAction::{Advanced, Finish}`；`EscapeAction::{Backed, Skip}`；`OnboardingFlow` 只允许 `Welcome → Agents → Finish` 单向推进、逐级返回，`next/back/enter/escape/skip/finish` 纯迁移，每次真正换阶段推进 `generation`（重新检测 / 重绘不重播动画），跳过 / 完成保持当前阶段避免退场渐出闪回。
- **常用 Agent 就绪检测**：`CURATED_AGENT_IDS = ["claude-code", "codex", "gemini", "opencode", "cursor", "kimi"]`；`AgentReadinessStatus::{Installed { program }, Missing { program }}`、`AgentReadiness { id, name, status, detail }`、`AgentDetection { entries }` + `installed_count` / `missing_count` / `is_empty` / `installed_names` / `summary`（「已找到 N 个可用的智能体（共检测 6 个）」/「未在本机找到可用的智能体（共检测 6 个）」）。`evaluate_agent_readiness(registry, ids, probe)` 按注册表解析（未知 id 忽略）并支持注入探测函数；`evaluate_preset` 对没有显式命令的 `npx` / `uvx` 预设只探测启动器并如实写「`{launcher}` 启动器已就绪（首次运行会下载包 `{package}`）」/「未在 PATH 找到启动器 `{launcher}`」，其余按 `program_name()` 探测并显示真实路径或「未在 PATH 找到命令 `{program}`」；`detect_curated_agents` 用内置注册表 + `resolve_program`。
- **视图（`OnboardingView`）**：`visible` 由配置 `should_show()` 决定，配置是唯一真源（重置 / 导入配置后重新从欢迎页出现并重做检测）；全屏 `onboarding-overlay`（occlude）+ 880×560 `onboarding-panel`，左侧内容 + 右侧 320px 说明栏 `onboarding-side-stage`。三步进度条「第 N 步，共 3 步」；`Welcome` 标题「欢迎使用 Melody Alpha」；`Agents` 标题「检查本机的智能体」、检测列表 `onboarding-agents-list`（最高 292px 滚动，每行 `onboarding-agent-{id}` 显示首字圆标、名称 / id、说明与「可用」/「未找到」徽标）、摘要 `onboarding-agents-summary`；`Finish` 标题「一切就绪」+ 找到数量 / 可用名称或「没有找到」说明与提示卡。底栏按钮：欢迎页「跳过」`onboarding-skip` +「开始」`onboarding-start`；Agent 页「返回」`onboarding-back` +「重新检测」`onboarding-refresh` +「跳过」+「下一步」`onboarding-next`；完成页「返回」+「完成」`onboarding-finish`；中间提示「Esc 跳过 · Enter 开始」/「Esc 返回 · Enter 继续」/「Esc 返回 · Enter 完成」。`on_key_down` 忽略带修饰键的按键：`Esc` 有上一步则返回、欢迎页等同跳过；`Enter` 前进（进入 `Agents` 时重新做一次真实检测）、完成页等同完成。`close_with` 写回完成 / 跳过标记（`AppState::replace_config`）、按 `window_active && !reduce_motion` 播退场、调用回调还给壳层焦点。显隐走 320ms（`DURATION_OPEN`）`PresenceTransition`，阶段正文走 `animated_fade_slide`（`transition_id("onboarding-stage", key, generation)`），`reduce_motion` 或窗口不在前台时瞬切。
- **壳层接线（`shell/mod.rs`）**：`ShellView` 持有 `onboarding: Entity<OnboardingView>`，按 `should_show() || is_mounted(now)` 挂在根节点最后一层（盖住壳层与其它覆盖层）；根级 `capture_key_down` 最先注册 `on_onboarding_key_down`，引导可见时吞掉全部按键；`toggle_command_palette` / `toggle_search_dialog` 在引导可见时直接返回。
- **边界**：只检测 6 个常用预设且在 PATH 上解析启动程序 / 启动器，不启动 Agent、不做 ACP 握手；`npx` / `uvx` 只证明启动器存在、不证明包已下载或可握手；旧配置缺字段 / `null` / 空对象一律按已完成处理；没有「重新查看引导」界面入口（仅配置层 `reset()`）；检测是同步的，没有「检测中」占位；只实现了覆盖层自身入场 / 退场与阶段过渡，Kettu A5/A6「完成后主界面入场」未单独实现。
- **测试**：`melody-core/src/config.rs` 新增 `onboarding_defaults_fresh_and_back_compat_legacy_configs`、`onboarding_completed_and_skipped_helpers_persist`；`onboarding.rs` 新增 `flow_transitions_are_finite_and_generation_tracks_real_changes`、`enter_and_escape_map_to_advance_back_skip_and_finish`、`curated_agent_ids_all_resolve_in_the_builtin_registry`、`agent_detection_reports_honest_installed_and_missing_status`、`real_path_detection_is_consistent_and_finite`、`overlay_shows_from_config_flag_and_hides_after_completing`（配置决定显隐、开始 → 检测 → 重新检测 → Esc 返回 → Enter 到完成、完成写回配置并归还焦点、重置后重新出现、欢迎页 Esc 跳过）。

#### 7.2.43 M51 选区引用 / 跳到最新 / 外链确认（`e933fe5` + `342c5b4` + `2a2905d`，合并 `c71b0ab`；`workbench/selection_quote.rs`、`chat.rs`、`view.rs`）

- **纯模型（`selection_quote.rs`）**：`QUOTE_MAX_CHARS = 2000`、`LINK_DISPLAY_MAX_CHARS = 64`；`MessageRole::{User, Assistant, Conversation}`（芯片标签「用户 / 助手 / 对话」，引用块来源「用户消息 / 助手消息 / 对话内容」）；`normalize_quote_text`（CRLF / CR → LF、连续 3 行以上空行压成一段、裁首尾空白）；`cap_chars`（按字符截断，上限含省略号）；`format_quote_block(text, source)` 生成 `> 引用自{来源}：` + 每行 `> {line}`（空行写 `>`），空文本返回空串；`QuoteChip { text, source }` 提供 `new`（归一化 + 截断，空白返回 `None`）、`text`、`source`、`preview(max_chars)`（空白折叠为单行再截断）、`prompt_text(input)`（引用块 + 空行 + 用户输入）；`quote_for_session` / `remove_quote_for_session` / `take_quote_for_session` 按会话归属管理芯片。外部链接：`sanitize_external_url` 去空白与尖括号后只接受 `http://` / `https://`（大小写不敏感、保留原始大小写），拒绝空串 / 控制字符 / 空白 / 缺主机 / 非法主机（`.`、`..`、`.` 开头）与其他协议；`truncate_link_display`；`LinkConfirmState { raw, url, display, hover_full, copied }` 提供 `is_openable` / `url` / `raw` / `display`（悬停时展示完整原文）/ `is_truncated` / `set_hover_full` / `mark_copied` / `feedback`（「已复制到剪贴板」）。
- **跳到最新（`chat.rs`）**：`JUMP_VISIBLE_THRESHOLD = 24.0px`；`scrolled_away_from_bottom(offset, max)` = `max > 0 && max + offset > 24`（贴底 / 无滚动行程 / 回弹越界都算贴底）；`ChatState` 新增 `unseen` 与 `jump_presence`（`PresenceTransition`，160ms `DURATION_STANDARD`）；`delta` / `tool` / `finished` / 委派卡 / `notice` 追加内容时在 `!stick` 下置 `unseen = true`（贴底保持静默）；`acknowledge_latest` 清 `unseen`；加载历史时 `unseen = false`。
- **对话流与 Composer（`view.rs`）**：
  - 选区捕获：`SelectionPress` / `SelectionDrag`（`note_role` 记录起点与经过块，`resolved_role`：只用户 → 用户、只助手 → 助手、两者都有或无起点信息 → 对话）；消息块左键按下记录位置与角色，对话流容器确认同一位置后开始拖动，经过其它消息块补记角色，松手（`window.defer` 等选区快照写入）读取窗口真实选中文本，非空时设为 `pending_quote_selection`，空选区（普通点击 / 打开链接）不覆盖已有暂存；普通点击空白处清除待引用条。用户块用 `SelectableText`（`wb-user-sel-…`），助手块改由 GPUI `TextView::markdown`（`wb-md-…`，`selectable(true)`）渲染（保留查找高亮标记、边线与底色）。
  - 待引用条与芯片：对话区顶部 `wb-quote-selection` 显示 `引用 · {角色} · {72 字符单行预览}` +「引用到输入框」`wb-quote-selection-apply` /「取消」`wb-quote-selection-cancel`；点击引用后 `quote_pending_selection` 生成 `composer_quote`（按会话归属）、清窗口选区并聚焦 Composer；Composer 输入框上方 `wb-composer-quote` 显示 `引用 · {角色}` + 96 字符预览 + X 移除 `wb-composer-quote-remove`。`Esc` 在工作台根级依次处理：外链确认 → 待引用条（并清选区）→ 查找条（`2a2905d` 把查找条移到引用芯片之前，一次 `Esc` 只关查找、保留芯片）→ Composer 引用芯片（输入框内斜杠 / 提及浮层由 Composer 先关）；切换会话收起待引用条、拖动状态与外链确认，但不丢弃 `composer_quote`——芯片带会话归属（`quote_for_session` / `take_quote_for_session`），切到其他会话时不显示、切回原会话仍恢复。
  - 发送与失败回滚：`send_prompt` 先按会话取走引用芯片，把 `prompt_text(input)` 作为提示词（入队路径同样带引用块）；派发失败把芯片与附件一起放回 Composer，发送成功清空芯片。
  - 跳到最新：对话流右下角 `wb-jump-latest` 在 `!stick && scrolled_away_from_bottom(offset, max)` 时挂载（`跳到最新` + 箭头），`unseen` 时追加主色圆点 +「新消息」；点击把 `stick = true`、清 `unseen`、`scroll_to_bottom` 并同步 `last_offset`；显隐走 160ms `PresenceTransition`（淡入 + 上移），`reduce_motion` 瞬切；贴底或无滚动行程时不渲染；面板收起后同样收起。
  - 外链确认：助手 Markdown 的 `TextView::on_link_click` 把 `(session_id, url)` 压进 `link_clicks` 队列，下一次 `Render` 的 `drain_link_clicks` 弹出 `wb-link-confirm` 模态「打开外部链接？」：地址超过 64 字符截断显示、悬停地址区域展开完整地址 `wb-link-confirm-full`；「复制链接」`wb-link-confirm-copy`（复制完整原文 +「已复制到剪贴板」，不可打开时禁用）、「取消」`wb-link-confirm-cancel`、「打开」`wb-link-confirm-open`（仅 http(s) 存在，`cx.open_url` 后关闭）；不支持的地址显示「仅支持打开 http / https 链接，已阻止该地址。」且无「打开」按钮；`Esc` 或点遮罩 / 取消关闭且不打开。
- **边界**：引用只取已加载对话流里的用户 / 助手正文（可跨块拼接），工具卡 / 思考 / 通知不参与；引用正文上限 2000 字符，芯片预览 72 / 96 字符；来源角色是按拖动起点与经过块推断的标注（不确定时标「对话」）；跳到最新只在滚离超过 24px 时出现，新消息指示只在滚离期间到达新内容时点亮；外链确认只覆盖助手 Markdown 里可点击的链接，确认框不持久化、无行内预览 / favicon，实际打开仍交给系统默认浏览器。
- **测试**：`workbench/chat.rs` 新增 `jump_visibility_threshold_holds_only_when_scrolled_away`、`new_content_marks_unseen_only_while_scrolled_away`、`jump_presence_starts_hidden_and_reduce_motion_snaps`；`workbench/selection_quote.rs` 新增 `normalize_quote_text_cleans_line_breaks_and_trims`、`cap_chars_respects_limit_and_boundaries`、`quote_chip_normalizes_caps_and_previews`、`quote_block_marks_source_and_prompt_carries_context`、`quote_slot_belongs_to_its_session_and_can_be_removed_or_taken`、`sanitize_external_url_accepts_only_http_and_https`、`link_display_truncates_and_full_url_is_shown_on_hover`；`workbench/view.rs` 新增 `selection_text_spans_rows_and_trims_trailing_space`、`selection_drag_role_follows_anchor_and_marks_mixed_as_conversation`、`jump_to_latest_floats_when_scrolled_away_and_returns_to_bottom`、`selection_quote_pill_adds_chip_and_esc_removes_it`、`find_escape_keeps_quote_chip_open`、`rendered_selection_quotes_from_anchor_and_focuses_composer`、`sending_with_quote_chip_injects_context_and_clears_chip`、`link_click_opens_confirm_dialog_and_esc_cancels`。

#### 7.2.44 M52 侧栏导航显隐与顺序自定义（`5d0c537`，合并 `1060ca3`；`melody-core/src/config.rs`、`shell/sidebar.rs`、`shell/mod.rs`）

- **配置模型（`config.rs`）**：`SIDEBAR_NAV_IDS = ["overview", "artifacts", "routines", "marketplace", "usage", "bot"]`（稳定字符串 id，顺序即默认顺序）与 `default_sidebar_nav_order()`；`SidebarNavSettings` 新增 `nav_order: Vec<String>`（`#[serde(default = "default_sidebar_nav_order")]`）与 `nav_hidden: Vec<String>`（`#[serde(default)]`）。`sanitize_nav`：先清理 `nav_hidden`（只留已知 id 去重），再清理 `nav_order`（只留已知、未隐藏、去重），最后把缺失的已知 id 按默认顺序补到末尾（隐藏项不会被补活）；`sanitize()` 末段调用它。`toggle_nav(id)`（未知 id 忽略；隐藏时从 `nav_order` 移除并记入 `nav_hidden`；重新显示时按默认顺序的相对位置插回，而非沉底）；`move_nav(id, delta) -> bool`（只对可见项，越界 / 零位移 / 隐藏 / 未知返回 `false`）；`reset_nav()`（恢复默认顺序并清空隐藏集合）。
- **侧栏模型与菜单（`shell/sidebar.rs`）**：`BUILTIN_NAV` 六个内置项元数据（id / `WorkbenchNav` / 标签「总览 / 产物 / 定时任务 / 市场 / 用量 / Bot」/ 图标）；`visible_nav_entries(order, hidden)` 按配置解析真实条目（同 `sanitize` 规则：忽略未知 / 重复 / 隐藏、缺失补齐）；`NavCustomizeEntry { id, label, icon, visible, can_move_up, can_move_down }` 与 `nav_customize_entries(order, hidden)`（先列可见项按配置顺序、再补隐藏项按默认顺序）；`nav_customize_is_default`；`NAV_CUSTOMIZE_WIDTH = 236px`、`NAV_CUSTOMIZE_MAX_HEIGHT = 360px`、`nav_customize_menu_origin(visible_rows)`（紧贴可见导航行下方）。导航区底部细线中央的滑杆按钮 `kettu-nav-customize`（`SlidersHorizontal`，Tooltip「自定义导航」，打开时选中）打开 `NavCustomizeMenu`：标题「自定义导航」+「N 项」、可滚动列表 `kettu-nav-customize-list`、每行 `kettu-nav-customize-row-{i}` 含显隐按钮 `kettu-nav-customize-visibility-{i}`（Tooltip「隐藏导航项」/「显示导航项」）、上移 `-up-{i}` / 下移 `-down-{i}`（首末项或隐藏项禁用）、底部「恢复默认」`kettu-nav-customize-reset`（默认状态禁用）。`SidebarAction` 新增 `ToggleNavCustomize`、`ToggleNavEntry(String)`、`MoveNavEntry { id, delta }`、`ResetNavEntries`（全部按 id 派发）。
- **壳层接线（`shell/mod.rs`）**：`ShellView` 新增 `nav_customize_open` 与 `nav_customize_presence`（`DURATION_STANDARD`，有限双向显隐、`reduce_motion` 瞬切）；`render_nav_customize_menu` 输出遮罩 `nav-customize-scrim` + 面板 `nav-customize-panel`（`nav-customize-layer` 挂到侧栏之上）；遮罩点击、`Esc`（在 `...` 菜单之后）、切到非工作台路由或收起侧栏都会自动关闭；`on_sidebar_action` 处理四个新 action，经 `update_sidebar_nav`（既有防抖配置写盘）更新 `nav_order` / `nav_hidden`；`WorkbenchSidebarData` 增加 `nav_order` / `nav_hidden` / `nav_customize_open`，侧栏只渲染可见项且激活项被隐藏时滑行填充仍正常显示。
- **边界**：只支持 6 个内置导航项的显隐与上下移动（无拖拽排序），新建会话行固定首位不参与自定义；配置为全局单份（不按工作区区分）；未知 / 重复 id 与隐藏项由 `sanitize` / 渲染层双重过滤，缺失已知项自动补齐（全隐藏保持全隐藏）；隐藏的是导航行，对应路由仍可通过命令面板 / 其他入口进入；自定义菜单只在工作台侧栏展开时存在。
- **测试**：`melody-core/src/config.rs` 新增 `sidebar_nav_order_defaults_and_sanitizes_dirty_configs`、`sidebar_nav_toggle_move_and_reset_helpers`、`sidebar_nav_order_roundtrips_through_config_store`；`shell/sidebar.rs` 新增 `nav_ordering_helper_filters_hidden_unknown_and_duplicates`、`nav_customize_entries_show_visible_then_hidden_with_move_bounds`、`nav_customize_menu_sits_below_the_nav_rows`、`hidden_active_entry_keeps_the_glide_fill_visible`、`workbench_rows_follow_configured_order_and_hidden_entries`（按配置顺序渲染、隐藏项不渲染）。

#### 7.2.45 M53 Agents 设置页（`1430e50`，合并 `8275d20`；`settings/agents_page.rs`、`settings/mod.rs`、`settings/settings_view.rs`、`command_palette.rs`、`shell/mod.rs`）

- **目录模型（`settings/agents_page.rs`）**：`CatalogFilter::{All, Ready, Missing}`（标签「全部 / 已就绪 / 未找到」、key `all/ready/missing`、`matches(ready)`）；`CatalogCounts { total, ready, missing }`；`PresetReadiness { ready, program, resolved_path, detail }`；`PresetCatalogEntry { id, name, description, distribution_summary, launch_command, launch_args, env, website, docs_url, readiness }` + `is_ready` / `resolved_path` / `args_summary`（无参数「无额外参数」）/ `env_summary`（无环境变量「无额外环境变量」）。`distribution_summary` 输出 `npx · 包@版本` / `uvx · 包@版本` / `binary · 程序`；`evaluate_preset_entry` 与首次引导同语义（无显式命令的 `npx` / `uvx` 只探测启动器并注明首次运行会下载包，其余探测 `program_name()`）；`evaluate_preset_catalog`、`detect_builtin_agents`（内置注册表 + `resolve_program`）、`catalog_counts`、`filter_chip_label`（「全部 N / 已就绪 N / 未找到 N」）、`filter_catalog`（空白分词、大小写不敏感，每个词都需命中名称 / id / 描述，再按筛选条件过滤）。
- **页面（`AgentsPage`）**：状态含 `catalog`、`filter`、`expanded`（单个展开 id）、`refresh_count`、搜索输入框；`refresh_detection` 重新跑 `detect_builtin_agents` 并递增 `refresh_count`（列表入场 id 随筛选 / 查询 / 重检变化重播有限动画，`reduce_motion` 直切）。工具栏：搜索框（可清空）+「重新检测」`agents-refresh-detection` + 筛选胶囊 `agents-catalog-filter` + 摘要「共 N 个内置预设 · 已就绪 R · 未找到 M；当前显示 Z 个」。`render_preset_row`：状态色点 + 名称 + id +「已就绪」/「未找到」徽标 + 描述 +「分发：…」+ 程序路径或缺失原因；若 `agent_catalog()` 有对应摘要，还提供安装按钮、启用开关、版本来源（受管适配器 / 适配器 / 启动器 / `v…`）、「ACP 就绪 / 不可用 / 未探测」、未安装提示与安装失败信息；官网 / 文档复制行（`agents-website-<id>` / `agents-docs-<id>`，空地址显示「未提供」）；「详情 / 收起」按钮 `agents-detail-<id>` 展开 `启动命令 / 启动参数 / 环境变量 / 检测说明`（有限淡入）。搜索 / 筛选无结果显示「没有匹配的内置 Agent 预设。调整搜索词或筛选条件。」；不在内置预设里的探测结果归入「其他 Agent」分组，不再与 55 条目录重复；页面保留默认 Agent 下拉、本机 Agent 开关、自定义 Agent（`id | 显示名 | 命令 参数…`，`agents-add`）与「已添加」卡片。
- **入口与命名**：`SettingsEntry::Agents` 标题从「Agent」改为「Agents」（key `agents`，说明「浏览内置 Agent 预设、检测本机安装、默认选择与自定义 Agent」，关键词扩展 agent / agents / 预设 / 内置 / 检测 / 已就绪 / 未找到 / 安装 / 官网 / 文档等）；`SettingsView::set_entry` 进入 Agents 时主动调用 `refresh_detection`（侧栏、命令面板与外部入口共用这条路由）；壳层新增 `open_agents_settings`；命令面板 `OpenSettingsAgents` 标题改为「设置：Agents」、副标题「浏览内置预设、检测本机安装与自定义 Agent」并补全关键词，与设置页标题对账。
- **边界**：目录是内置 55 个预设的真实 PATH 检测结果，只检查程序 / 启动器，不启动 Agent、不保证包已下载或能握手；不列出外部自定义预设目录（自定义 Agent 仍用表单添加）；「已就绪」仅表示启动程序或 `npx` / `uvx` 启动器可解析；一次只展开一条预设详情；重新检测为同步 PATH 探测，没有「检测中」占位。
- **测试**：`settings/agents_page.rs` 新增 `builtin_catalog_lists_every_preset_with_metadata`、`detection_distinguishes_real_resolution_from_missing`、`live_detection_returns_one_entry_per_builtin_preset`、`catalog_filter_chips_use_real_counts`、`catalog_search_matches_name_id_and_description_case_insensitively`、`launch_details_include_args_and_env_summary`（既有 `parses_id_name_and_arguments`、`rejects_bad_input_without_touching_settings`、`command_line_flattens_program_and_args` 保留）；`settings/mod.rs` 新增 `agents_entry_is_listed_searchable_and_matches_command_palette`；`command_palette.rs` 的 `catalog_covers_the_spec_high_frequency_commands` 与 `catalog_covers_every_settings_page` 更新为「设置：Agents」；`shell/mod.rs` 新增 `open_settings_agents_command_routes_to_agents_page`。

#### 7.2.46 M54 会话大纲与发送键长按菜单（`984b658`，分支 `feat/m54-session-outline-panel-and-long-press`，基线 `c71b0ab`，写作时未并入 `main`；`workbench/outline.rs`、`view.rs`、`home_composer.rs`）

- **纯模型（`workbench/outline.rs`）**：`MAX_OUTLINE_ENTRIES = 32`、`HOLD_MS = 450ms`、`READING_LINE_OFFSET = 56px`；`OutlineKind::{Prompt, Heading, KeyBlock}`、`OutlineEntry { block, kind, level, label }`、`Outline { entries, total }` + `is_empty` / `is_truncated` / `count_label`（`N` 或 `M/N`）/ `truncation_note`（「仅显示前 32 项 · 共 N 项」）；`first_line` 取第一条非空行完整文本；`markdown_headings` 跳过 ``` / ~~~ 围栏代码块、按 ATX 规则（`#`–`######`，`#` 后须空白，`#tag` 不是标题）并去掉结尾 `#`、折叠空白；`key_block_label` 跳过围栏 / 空行 / 分隔线，清理引用 / 列表 / 强调前缀；`build_outline` 用户块取首行（`Prompt`）、助手块有标题取全部标题（`Heading`，level 1–6）否则取首个关键块（`KeyBlock`）、工具 / 通知 / 委派块不参与，候选超过 32 条截断并如实保留 `total`。
- **当前段与跳转**：`active_entry(tops, reading_line, at_bottom)`：贴底激活最后一项；否则取顶部越过阅读线的最后一个条目，同一助手块的多个标题共享顶部时只激活该块首个条目，没有越过阅读线的条目激活首项。
- **长按状态机**：`SendOrigin::{Main, Home}`；`SendMenuChoice::{SendNow, Queue, Cancel}`；`HoldPhase::{Idle, Pressing, MenuOpen}`；`HoldRelease::{Idle, Click, Suppress}`；`HoldState` 的 `press` / `tick(held)`（仅 `Pressing` 且 `held >= HOLD_MS` 时进入 `MenuOpen` 并返回 `true`）/ `release`（阈值前返回 `Click`、菜单打开时返回 `Suppress` 且保持菜单打开、空闲返回 `Idle`）/ `cancel_press`（阈值前移出按钮）/ `cancel`（Esc、切会话）/ `choose(choice)`（仅 `MenuOpen` 有效并回到 `Idle`）。
- **发送菜单与队列（`view.rs`、`home_composer.rs`）**：
  - 状态：`outline_open` / `outline_presence` / `outline_active` / `outline_pending_layout`；`send_hold: HoldState`、`send_hold_seq`、`send_click_suppressed`、`send_menu_origin`、`send_menu_session`、`send_menu_presence`。`begin_send_hold`（空输入直接忽略；菜单已开时再按一次发送键只收菜单并吞掉点击；否则记下来源 / 会话并起 450ms 后台计时）、`send_hold_elapsed`、`release_send_hold`、`cancel_send_hold_out`、`on_send_click`（被吞则消耗；菜单开着直接返回；否则取消计时并调既有 `send_prompt`）、`choose_send_menu`（先关菜单，同会话下 `SendNow → send_prompt_now`、`Queue → enqueue_prompt`、`Cancel` 仅关闭）、`cancel_send_menu`（`Esc` / 切会话）、`reset_send_hold`。
  - 「立即发送」`send_prompt_now`：运行中 / 等待审批时，若没有活动工作流、不带附件且该会话无在途插话，直接下发 `EngineCmd::SteerPrompt`（`pending_steer = 0` 标记在途、清空输入、不产生幻影用户消息并带上引用块）；否则按既有规则入队；空闲时直接 `dispatch_prompt`（失败回滚附件与引用芯片）。
  - 「排队」`enqueue_prompt`：即使会话空闲也把当前输入 + 附件（+ 引用块）压进既有队列，空闲入队时把该会话加入 `queued_paused`（不声称会自动发送），整队 `persist_queued` 并清空输入；运行中入队不置暂停。首页与对话页用同一张 `render_queued_prompts` 排队卡片：空闲入队（`paused && !running`）显示「已排队 · 点「继续发送」立即发送」与 `wb-queue-resume`；运行中暂停（`paused && running`，Stop / 回合出错）显示「已暂停 · 点「继续发送」接着跑」；未暂停且空闲时也提供 `wb-queue-resume` 并显示「已排队 · 点「继续发送」立即发送」；运行中未暂停显示「本轮结束后自动发送」。首页在标题与输入卡之间渲染该卡片。
  - 菜单渲染 `render_send_menu`：`wb-send-menu`（176px 宽、绝对定位在发送键上方）含「立即发送」`wb-send-menu-now`、「排队」`wb-send-menu-queue`、分隔线与「取消」`wb-send-menu-cancel`；显隐走 160ms `PresenceTransition`（淡入上滑），`reduce_motion` 瞬切；主对话 `wb-composer-send`（`按→up→out→click` 四个回调）与首页圆形 `wb-composer-send-round` 共用；`Esc` 与切会话取消菜单；运行中发送键旁仍保留「停止」。
- **大纲渲染与跳转（`view.rs`）**：从 `chat.blocks` 构建大纲，空大纲不渲染；按 `scroll.bounds_for_item(entry.block)` 实测各块可见顶部并加当前滚动偏移，以视口顶部 + 56px 为阅读线调用 `active_entry`；布局未就绪时置 `outline_pending_layout` 并请求下一帧重试；条目下标夹到最新长度。收起态为左侧 26px 窄轨 `wb-outline-rail`（展开按钮 `wb-outline-toggle`「展开大纲」+ 每个条目 22×5px 可点击短条 `wb-outline-dash-{i}`，当前项 14px 主色、其余 8px）；展开态为 220px 浮层卡 `wb-outline`（按钮「大纲 · N」+ 列表 `wb-outline-list` 最高 240px 内部滚动，条目按钮 `wb-outline-entry-{i}`，标题按级别加 `#` 前缀（最多 `###`），当前项主色高亮，截断时显示脚注）。`jump_to_outline` 把 `stick = false`、`unseen = false`、`scroll_to_top_of_item(block)`、即时高亮条目，并在展开时收回到窄轨。大纲可见时对话流左侧加 46px 内边距；卡与窄轨显隐走有限 `PresenceTransition`，按钮可键盘聚焦激活。
- **边界**：大纲只覆盖当前已加载的对话块（未加载的更早历史不在内），上限 32 条，只生成用户首行与助手 Markdown 标题 / 首个关键块，工具卡 / 通知 / 委派不参与，同一块内多条标题共享同一跳转目标，不提供编辑 / 重排 / 拖拽；长按菜单只在首页与对话页发送键上、输入非空时生效，阈值固定 450ms，空闲选「排队」形成暂停队列需再点「继续发送」；停止键无长按菜单；写作时分支尚未并入 `main`。
- **测试**：`workbench/outline.rs` 新增 `first_line_keeps_the_full_first_non_empty_line`、`markdown_headings_skip_code_fences_and_keep_levels`、`build_outline_mixes_prompts_and_assistant_headings_without_tools`、`assistant_without_headings_falls_back_to_first_key_block`、`empty_conversation_and_non_message_blocks_hide_the_outline`、`outline_caps_entries_and_reports_the_honest_total`、`active_entry_picks_the_last_block_past_the_reading_line`、`hold_state_machine_covers_threshold_release_and_selection`；`workbench/view.rs` 新增 `session_outline_lists_prompts_and_headings_collapses_and_jumps`、`session_outline_hides_when_there_are_no_messages`、`send_long_press_menu_plain_click_queue_and_steer`、`home_send_long_press_queues_idle_prompt_with_honest_card`（普通点击立即发送、<450ms 不开菜单、按住 450ms 弹菜单且松手不发送、空闲选「排队」进入暂停队列并显示 `wb-queue-resume`、点继续发送派发、运行中选「立即发送」下发 `SteerPrompt`；首页输入卡同样长按排队并显示 `wb-queue` 卡片）。

#### 7.2.47 M55 旧版 HTTP+SSE MCP 服务器探测（`812d1bb` + `4f6455a`，合并 `f842ff4`；`mcp_probe.rs`、`settings/mcp_page.rs`）

- **模块与状态模型**：`mcp_probe.rs` 模块文档与 `probe_server` 分派加入 `McpServerTransport::Sse => probe_sse(server, timeout)`；`ProbeStatus` 收缩为 `{Connected, Failed}`（移除 `Unsupported`）；`mcp_page.rs` 去掉「不支持」警示展示，列表行 Tooltip 改为「测试连接：stdio 启动服务器，http / SSE 连接远程地址并请求 initialize 与 tools/list」，运行中文案改为「测试中…正在连接服务器并请求 tools/list」，页头说明改为「支持本地 stdio 与远程 http / SSE，均可测试连接；改动保存后对新会话生效」，`sse` 传输编辑器下方新增提示「旧版 HTTP+SSE：测试连接会先打开 SSE 事件流等待 endpoint 事件，再通过 POST 发送 initialize 与 tools/list」。
- **上限常量**：`MAX_PENDING_SSE_CHUNKS = 8`（SSE 读取线程有界通道）、`MAX_SSE_LINE_BYTES = 1 MiB`、`MAX_SSE_EVENT_BYTES = MAX_RESPONSE_BYTES = 2 MiB`、`MAX_SSE_EVENT_NAME_CHARS = 64`、`MAX_HTTP_HEAD_BYTES = 64 KiB`、`MAX_SSE_STREAM_BYTES = 4 MiB`（单次探测读取的原始流上限）；HTTP 的 curl 流与 SSE 流读取都使用 8 分块有界通道，满载时反压读线程（`spawn_stream_reader` / `spawn_sse_reader`），丢弃接收端会解除读线程阻塞。
- **SSE 协议解析（纯函数）**：`SseEvent { name, data }` + `is_endpoint`（`event: endpoint`，大小写不敏感）/ `is_message`（未指定事件名按默认 `message`）；`SseEventParser` 增量按字节喂入：忽略 `:` 注释行、多行 `data:` 以换行拼接、空行派发事件，单行超过 1 MiB / 事件 data 超过 2 MiB / event 名称超过 64 字符时给出中文错误；未知字段与无冒号行忽略，空事件块跳过；`ChunkedDecoder` 为 TCP 长连接做增量 chunked 解码（支持跨分块帧、拒绝非法块大小、限制大小行长度）；`StreamHead` + `read_sse_handshake` + `validate_sse_handshake`（状态码必须 2xx、存在 `Content-Type` 时必须包含 `text/event-stream`）；`parse_sse_messages` / `parse_sse_reply` 继续用于解析 Streamable HTTP 的 SSE 响应体。
- **事件流与探测流程**：`SseStream::open` 对 `http://` 用内置 TCP 客户端发 `build_sse_get_request`（`GET <path> HTTP/1.1`、`Host`、`Accept: text/event-stream`、`Cache-Control: no-cache`、`Connection: keep-alive`），对 `https://` 用 `sse_curl_args` 调系统 `curl`（`-sS -i -N --suppress-connect-headers --max-time … -X GET -H Accept/Cache-Control/Connection <url>`）；读取线程经 8 分块有界通道回传，`SseStream` 在超时 / 结束 / `Drop` 时终止子进程与连接。`resolve_sse_endpoint(base, data)` 解析 `event: endpoint` 地址：支持绝对 `http` / `https`、`//host/...`、`/path`、`?query` 与相对目录路径；拒绝空地址、控制字符、空白、不支持的协议，并要求解析结果的 scheme / host / port 与配置地址完全一致（跨源 endpoint 被拒绝）。`sse_post` 向 endpoint POST JSON-RPC（要求 2xx，非 2xx 报「…被服务器拒绝：HTTP <code>」）；`probe_sse` 依次：打开事件流 → `wait_endpoint` → POST `initialize`（id 1）→ `wait_reply(1)` 取 `serverInfo` / `protocolVersion` → POST `notifications/initialized` → 分页 POST `tools/list`（id 从 2 递增，最多 `MAX_TOOL_PAGES = 5` 页 / `MAX_PROBE_TOOLS = 100` 个工具）→ 汇总 `ProbeData`；超时、EOF、非 2xx 握手、endpoint 缺失 / 跨源、POST 被拒等都转为 `ProbeStatus::Failed` 的中文原因。
- **边界**：`sse` 探测只覆盖旧版 HTTP+SSE 传输（GET 常驻事件流 + `event: endpoint` + POST 响应走 `event: message`），`endpoint` 必须与配置地址同源；单行 1 MiB、单事件 2 MiB、单次探测流 4 MiB、握手头 64 KiB、读取队列 8 分块；仍是设置页一次性只读探测，不保存结果、不注入工具、不改动服务器配置；`https://` 依赖系统自带 `curl`；没有 OAuth / 凭据管理 / JSON 批量导入；默认超时 10 秒，`tools/list` 最多 5 页 / 100 个工具并截断名称 128 / 描述 240 字符。
- **测试**：`mcp_probe.rs` 移除 `sse_probe_reports_unsupported_honestly`，新增 `sse_event_parser_handles_comments_multiline_data_and_caps`、`sse_stream_drop_unblocks_bounded_reader_before_joining`、`chunked_decoder_handles_split_frames_and_rejects_bad_sizes`、`sse_endpoint_resolution_handles_relative_absolute_and_invalid_values`、`sse_get_and_curl_requests_target_the_stream`、`sse_probe_handshakes_against_a_local_server`、`sse_probe_times_out_without_endpoint_event_and_cleans_up`、`sse_probe_reports_eof_before_reply`、`sse_probe_reports_non_2xx_handshake`、`sse_probe_rejects_cross_origin_endpoint_event`、`sse_probe_reports_rejected_post`；既有的 `sse_messages_and_replies_are_parsed`、`status_text_summarizes_connected_and_failed_reports` 及 M44 的 stdio / http 探测测试继续覆盖。

### 7.3 仍未落地的差距（最终状态）

| 项 | 现状 |
| --- | --- |
| 工作流定义编辑 | 「设置 → 工作流」页可创建 / 编辑 / 删除 / 恢复内置模板 / 设为当前（M32 起步骤编辑器用轨道式步骤卡），定义仍保存在 `config.json` 的 `workflows.definitions`；首页没有内联步骤编辑器；M20 起命令面板提供「设置：工作流」入口 |
| 工作流蓝图节点图 | M32（`029dbe9`）已接入：首页发起卡与对话区进度条都用只读蓝图节点图（编号轨道、双段步骤卡、虚线人工确认闸门、终点节点、状态色连线）；蓝图不能编辑 / 拖动 / 点击步骤，闸门卡片没有独立按钮（确认在进度卡顶栏的「继续」）；蓝图主体最高 320px / 244px，超出内部滚动；步骤数上限 30 全部画出靠滚动查看；节点错峰与活动脉冲有限时长、`reduce_motion` 直切 |
| 工作流步骤 Agent 预设 | 步骤的 `agent_preset` 只在它是该会话的首条提示词（通常第一步）时生效；后续步骤复用同一会话的 Agent |
| 工作流运行状态 | 同一时刻只允许一条活动运行；运行状态保存在内存中，重启不保留；运行期间用户消息入队 |
| 模式 / 思考强度菜单开合 morph | 仍用 gpui-component `PopupMenu`（`choice_menu`），开合 morph 由组件自身负责；模型菜单已做自定义开合过渡 |
| 菜单内滑行填充 / 勾选 pop | 未做 |
| 独立「选择项目」菜单 | 未做（首页 / 对话页底栏仍是工作区下拉）；发送键长按 450ms「立即发送 / 排队」菜单已由 M54 补齐（首页与对话页，见 §7.2.46） |
| Bot 独立运行时 / 定时触发 | 未接；Bot 页可绑定 Agent 预设与开场提示词并启动会话，侧栏 Bot 分组仍只增删名称；定时触发由定时任务页承担 |
| 定时任务时区 / 补跑 / 后台常驻 | M38（`1986fd5`）起每日计划支持固定 `timezone_offset_minutes`（-840..=840，缺省 UTC；界面留空写入本机当前偏移，也接受 `UTC` / `UTC+08:00`），**固定偏移不跟随夏令时**；一次性时间仍按 UTC 解释，间隔任务不受时区影响；错过 **≥ 2 次**才记为 `CatchUp`（补跑），每次 tick 只补跑一次，成功以当前时间作为 `last_run_ms` 重算下次运行，失败保留补跑触发下一 tick 重试，错过 1 次仍记为定时触发；调度器只在应用运行时每 30 秒检查一次，没有后台常驻，应用关闭期间不会执行 |
| 定时任务暂停 / 一次性 / 运行历史 | M31（`f8b1de3`）已接入：`paused` 与 `enabled` 独立（暂停不到期、不显示下次运行）；`At { at_ms }` 成功一次后自动停用并显示「已完成」，启动失败保持启用等下一 tick 重试；`RoutineRun` 历史只记录调度层的启动结果（成功 / 失败、时间、可选会话 id、截断到 500 字符的错误），不跟踪回合内容 / 输出 / token；每任务最多 20 条，任务行只显示最近 5 条 |
| 审批卡片风险分级 / diff 着色 | M30（`b2a308c`）已接入：3 级风险（安全 / 需注意 / 高风险）与 18 条命令文本规则，「高风险 / 需注意」中文徽标 + 逐条规则标签；路径折叠为「文件名 + 缩短目录」标签；diff 整行着色（新增绿 / 删除红 / hunk 主色 / 文件头与元信息弱化）并显示 `+n` / `−n`；仍未做：风险分级只是命令文本启发式，不是沙箱 / 权限判定，也不拦截执行，未识别命令按安全处理；diff 没有行内字符级高亮，单份 diff 最多渲染 28 行内容（另加文件头）后折叠；文件标签点击不打开文件；审批选项 / 作用域 / 队列行为不变 |
| 产物打开 / 预览 | M18 起可点击预览文本 / Markdown / 代码（256 KiB 上限，超出截断）与 `png` / `jpg` / `webp` / `gif` 图片（8 MiB 上限，校验文件头）；M39（`7d6fb68`）扩展：CSV / TSV 解析成表格（**最多 200 数据行、40 列**，超出如实标注，列在补齐前先截断；引号、双写引号、引号内换行、CRLF 与 BOM 支持，空单元格补齐）；Markdown 从真实 ATX 标题生成可点击大纲（跳过围栏代码块，**Setext 标题不入大纲**，文档区最高 540px）；图片支持 Fit / 100% / 0.25–4.0 共 9 个有限档位（Fit 基准取真实舞台几何，读 PNG / JPEG / GIF / WebP 头取尺寸，无尺寸时仅 Fit，切换淡入受 `reduce_motion` 控制）；`.html` / `.htm` 以移除控制字符后的**惰性源码**显示（不改写标签、不执行脚本、不加载资源）；仍受 256 KiB 文本前缀限制，不支持编辑、PDF / Office / 视频预览，仍是活动工作区最近文件列表（最多 50 条）而非 Kettu 产物存储 |
| 会话分叉 | 复制本地数据库历史（历史最多取最近 500 条，实时块另加锚点后的实时消息；保留正文 / 思考 / 工具卡 / 内联 diff / 用量），不继承 Agent 侧会话 id，不是 Agent 原生会话分叉；未落库的实时块提示「尚未保存」；草稿会话需先发消息 |
| 交接给另一个 Agent | 只带最近 24 条用户 / 助手正文（单条 ≤ 4,000 字符，不含工具卡与思考），在新会话里作为首条提示词发送；当前 Agent 在菜单中禁用；没有活动工作区或对话为空时不可用 |
| 新 Worktree 会话 | 要求当前工作区是 Git 仓库且引擎可用；分支 `melody/wt-<n>`、目录 `<仓库名>-worktree-<n>`；创建后注册为新工作区并开草稿会话；没有 Worktree 删除 / 清理界面 |
| 会话看板 | M42（`60d8610`）起总览页最多读取 **50 条**（排除委托子会话），支持按标题 / 工作区名 / Agent id 搜索、状态筛选芯片（全部 / 运行中 / 等待审批 / 空闲 / 错误）与基于完整快照的真实计数、按最近活动 / 创建时间 / 标题排序、按工作区筛选与清除筛选；搜索 / 筛选 / 排序只作用于已读取的 50 条快照，计数也基于该快照而非全库；状态来自工作台内存实时态与落库快照，只在进入总览页 / 点刷新 / 停留在总览页的 30 秒 tick 更新（不是推送）；筛选状态只在壳层内存中，重启不保留；没有批量操作；右栏看板分页共用 50 条上限但仍没有筛选 / 搜索 |
| 命令面板工作流 / MCP 入口 | 已做（M20 / M23）；`SettingsEntry::ALL` 为 12 项，M49 起命令面板 **33 条**内置命令（导航 21 / 外观与视图 9 / 工具与系统 3，含「切换分屏」「搜索消息」）覆盖 12 个设置子页（M53 起 Agents 命令为「设置：Agents」）与 5 个 Kettu 原生页面；M43 起空查询显示「最近使用」分组（最多 8 条，持久化在 `config.json` 的 `command_palette.recent_command_ids`，跳过未知 / 插件动态命令，非空查询不插入）；仍没有用户自定义命令或别名编辑 |
| MCP 服务器 | 设置页可增删改与启停 stdio / http / sse 服务器（最多 64 个，`melody` 保留给插件桥），启用的条目随新会话注入 `session/new`；M44（`008b431`）起列表行与编辑器提供「测试连接」：stdio 走 NDJSON `initialize` → `notifications/initialized` → `tools/list`（独立进程组回收），`http://` 走内置 HTTP/1.1 客户端、`https://` 走系统 `curl`（代理 CONNECT 块与 trailer / 分块处理），支持 JSON 与 SSE 响应与 `tools/list` 分页（最多 5 页 / 100 个工具，名称 128 / 描述 240 字符截断），默认超时 10 秒；**M55（`812d1bb` + `4f6455a`）起 `sse` 传输也支持连接测试**：GET 打开旧版 HTTP+SSE 事件流（要求 2xx；带 `Content-Type` 时须包含 `text/event-stream`）→ 等 `event: endpoint`（必须与配置地址同源）→ POST `initialize` / `notifications/initialized` / `tools/list`，从 `event: message` 按 JSON-RPC id 匹配响应；`http://` 同样走内置客户端、`https://` 走 `curl`，读取线程 8 分块有界通道，单行 1 MiB / 单事件 2 MiB / 单次探测流 4 MiB / 握手头 64 KiB；探测是一次性只读展示，不保存结果、不注入工具；没有 OAuth 一键授权、JSON 批量导入或凭据管理；改动只对新会话生效 |
| 外部 Agent 会话导入 | 右侧面板扫描本机 26 个解析器的历史（单次最多 200 个文件、每条最多 2,000 条消息），M45（`9af285b`）起支持**前 20 条消息只读预览**（单条正文截断到 240 字符，空正文回退思考 / 工具调用 / 空消息，并注明省略条数）、多选与**单次最多 20 个批量导入**（超出仍保持勾选、需再次点击，结果摘要区分成功 / 跳过已导入 / 失败）、已导入项不可勾选与「隐藏已导入」展示筛选；只导入到当前活动工作区并按源文件路径去重；没有全文预览 / 编辑、不能重复导入或增量同步，也不写回源 Agent |
| 运行中插话 / 原生分叉 | 引擎与 ACP 层 + 工作台入口（M25）均已接入：主顶栏「原生分叉」按钮、排队卡片「立即引导」；仍未做：原生分叉成功后不自动打开新分叉会话、分叉入口固定不带 `external_path` / `seed` / `auto_seed`、Composer 无独立运行中插话按钮、带附件的排队消息不能「立即引导」、同会话一次只允许一条在途插话；分叉只在会话空闲时允许，运行中插话是否真正投递给模型取决于 Agent 是否支持并发 prompt（不支持时由引擎排队） |
| 两栏分屏 | M28（`40c12e6`）已接入主顶栏 `wb-header-split` 开关、紧凑次窗格 `wb-header-split-close` 关闭与 6px 分隔条拖拽；M46（`14b8a73`）起开关与比例持久化到 `WorkbenchSettings`（`config.json` 的 `workbench.split_open` / `workbench.split_ratio`，默认关闭、比例 `0.5`，范围 `0.25..=0.75` 越界 / 非有限值钳制或回退），启动时恢复分屏并同步创建次窗格，关闭分屏保留上次比例，拖拽松手 / 渲染兜底丢失松手时写回；新增 `⌘\` / `Ctrl+\` 全局快捷键、macOS View 菜单「切换分屏」与命令面板「切换分屏」（从其他路由触发先切回工作台）；仍只支持主窗格 + 紧凑次窗格两栏，不支持 3 栏以上或嵌套分屏；拖拽无动画；紧凑次窗格从空会话开始、隐藏侧栏、不写回持久化的选中工作区 / 会话、不接管全局引擎命令与窗口焦点，关闭分屏即释放次窗格及其引擎 / 终端；切到非工作台路由时保留分屏状态 |
| 用量套餐额度 / 跨设备汇总 / 月度预算 | 不展示厂商套餐额度、余额或跨设备汇总；仅本地 `token_usage` 表（UTC 日桶 / UTC 自然月）；侧栏徽标只显示累计 token 总量。M34（`b8790e0`）起用量页展示最近 7 天逐日堆叠柱状图（输入 / 输出 / 缓存，缺失日期补零仍占真实 UTC 日期）与可配置的本机月度预算进度环（`config.json` 的 `usage.monthly_token_budget`，1 ~ 1 万亿 token，非正数视为未设置）；预算只是本机可视化上限，**不拦截请求、不做告警弹窗**，也不代表任何厂商配额 |
| 队列持久化 / 长按「立即发送 / 排队」 | M48（`5de0b61` + `a770f69`）已持久化：`queued_prompts`（迁移 V8，`session_id` 外键 `ON DELETE CASCADE`、顺序 `position`、附件 JSON、`paused`），入队 / 出队 / 删除 / 暂停 / 恢复 / 清空整队写回，打开会话懒恢复顺序 / 附件 / 暂停态，`prune_empty_sessions` 保留带排队消息的会话；暂停队列不自动发送，未暂停队列等历史加载且会话空闲 / 非出错 / 引擎可用才派发队首；M54（`984b658`，写作时在分支未并入 `main`）补发送键长按 450ms「立即发送 / 排队 / 取消」（首页与对话页），空闲选「排队」进入暂停队列需再点「继续发送」；仍为单机本地队列、不跨设备同步，写库失败只记日志，整队替换不做逐行增量；M54 写作时分支状态见 §7.2.46 |
| 侧栏会话行菜单 / 删除撤销 / 退出动画 / 导出 | M37（`ec87804`）已做：悬停省略号 `wb-session-more-<id>` 与右键菜单共用「重命名 / 导出为 Markdown / 删除」（无 pin / fork / archive 假入口；M41 加入导出）；重命名行内回车提交并写库（空白标题不覆盖）；删除先进 **6 秒内存撤销窗口**，行 150ms 淡出左移 12px + 180ms 收高（`reduce_motion` 立即移除），窗口内对选择 / Pickup / 总览看板隐藏，撤销条合并多条删除并提供「撤销 / 立即删除」，撤销恢复重播 180ms 入场并归零运行态；删除与撤销都会取消拥有该会话的活动工作流；撤销只恢复 SQLite 会话与历史（Agent 进程已关闭），草稿删除不可撤销，到期 / 立即删除 / 应用退出才真正删库 |
| 会话内查找 / 导出 Markdown | M41（`a5c8a29`）已接入：`⌘F` / `Ctrl+F` 查找条（`Enter` / `Shift+Enter` / `⌘G` / `⇧⌘G` 步进、首尾回绕、真实计数、`Esc` 关闭、160ms 有限显隐受 `reduce_motion` 控制），只匹配当前**已加载对话块**的用户 / 助手正文（大小写不敏感、非重叠子串），用户气泡行内高亮、助手块用顶部计数标记与边线 / 底色提示且保留 Markdown 渲染；草稿首页不响应 `⌘F`，无正则 / 全词 / 大小写敏感开关，工具卡 / 思考 / 通知不参与。Markdown 导出入口在顶栏会话操作菜单与侧栏会话行菜单，读取真实落库历史 + 未落库实时块并跨 message_id / 内容 / 工具卡 / `text-tool-text` 回合去重（含 `system` / `tool` 角色），写入 `~/Downloads`（回退 `<config_root>/exports/`），同名文件加 `-2`、`-3` 后缀；导出是快照副本，不修改会话，不导出思考 / 附件 / 图片 / 用量 / 通知 / 委派卡片，只支持 Markdown |
| 全局消息搜索（M49） | M49（`e3a26de`）已接入：`⌘⇧F` / `Ctrl+Shift+F`、macOS View 菜单「搜索消息…」与命令面板「搜索消息」打开 600px 模态弹窗；输入停顿 120ms 后后台只读打开工作台库调用 `MessageRepo::search`（真实 FTS5，最多 50 条），`«»` 摘要高亮、按会话首次出现顺序分组、角色徽标（用户 / 助手 / 系统 / 工具 / 消息）、`↑↓` 滚动选择、`Enter` / 点击跳转到命中会话；`Esc` / 遮罩关闭并归还焦点；失败显示中文原因与「重试」。边界：只搜已落库到 `messages` 表的本地消息（未落库实时块与排队提示词搜不到），单次 50 条无分页，无角色 / 会话 / 时间筛选，FTS5 查询而非子串 / 正则 / 全词 / 大小写敏感开关，标题命中也会返回对应消息，打开命中只跳到会话不定位到具体消息气泡 |
| 首次运行引导（M50） | M50（`40a3e0c`）已接入：`onboarding.completed: Option<bool>` 决定显隐（全新安装默认 `Some(false)`，旧配置缺字段 / `null` / 空对象按已完成并归一为 `Some(true)`）；Welcome / Agents / Finish 三段、6 个常用 Agent 真实 PATH 检测（`npx` / `uvx` 只查启动器并注明首次运行会下载包）、重新检测、`Esc` 返回 / 欢迎页跳过、`Enter` 前进 / 完成页完成、320ms 有限入场退场与阶段切换；完成或跳过都写 `Some(true)`；引导显示期间根级捕获按键、命令面板与消息搜索不响应。边界：只检测 6 个常用预设且在 PATH 上解析启动程序，不启动 Agent / 不握手；无「重新查看引导」界面入口（仅配置层 `reset()`）；A5/A6 完成后主界面入场仍未做 |
| 会话交互：选区引用 / 跳到最新 / 外链确认（M51） | M51（`e933fe5` + `342c5b4` + `2a2905d`）已接入：用户与助手正文可真实选中（助手改走可选中 Markdown `TextView`），松手浮出待引用条 `wb-quote-selection`（`引用 · {用户 / 助手 / 对话} · 摘要`，角色按拖动起点与经过块推断，跨角色 / 不确定标「对话」），「引用到输入框」生成 Composer 引用芯片 `wb-composer-quote`（96 字符预览 + 移除），发送时在提示词前拼 `> 引用自…：` 引用块 + 空行（上限 2000 字符），派发失败还原芯片与附件；滚离底部超过 24px 浮出 `wb-jump-latest`「跳到最新」，滚离期间新内容点亮新消息点，点击回到底部并恢复贴底；助手 Markdown 链接点击弹 `wb-link-confirm`「打开外部链接？」（64 字符截断 + 悬停完整地址、复制链接、取消、打开；仅 `http` / `https` 可打开，其余显示已阻止且无打开按钮）；`Esc` 依次关外链确认 → 待引用条 → 查找条 → Composer 引用芯片。边界：引用只取已加载的用户 / 助手正文，不参与工具卡 / 思考 / 通知；角色是推断标注；外链确认只覆盖助手 Markdown 里可点击链接，不持久化、无 favicon / 行内预览 |
| 侧栏导航自定义（M52） | M52（`5d0c537`）已接入：`sidebar_nav.nav_order` / `nav_hidden` 按稳定 id 落盘（`SIDEBAR_NAV_IDS` 6 项：overview / artifacts / routines / marketplace / usage / bot），`sanitize` 过滤未知 / 重复并补齐缺失项；导航区底部滑杆按钮 `kettu-nav-customize` 打开 236px「自定义导航」浮层菜单（显隐切换、上移 / 下移、恢复默认），`SidebarAction` 按 id 派发；菜单在遮罩 / `Esc` / 切路由 / 收起侧栏时关闭，显隐走有限 `PresenceTransition`。边界：只有 6 个内置导航项、新建会话固定首位，只支持上下移动不支持拖拽排序，全局单份不按工作区区分；隐藏仅影响导航行，路由仍可经命令面板进入 |
| Agents 设置页（M53） | M53（`1430e50`）已接入：`SettingsEntry::Agents` 更名「Agents」，浏览 55 个内置预设并按 PATH 真实检测（无显式命令的 `npx` / `uvx` 只查启动器并注明首次运行会下载包）；搜索（名称 / id / 描述，空白分词全部命中）、筛选胶囊「全部 N / 已就绪 N / 未找到 N」（真实计数）、「重新检测」、每行状态徽标 / 分发摘要 / 路径或缺失原因 / 官网与文档复制、`agents-detail-<id>`「详情 / 收起」展开启动命令 / 参数 / 环境变量 / 检测说明；进入设置页自动重检；不在内置预设里的探测结果单列「其他 Agent」；命令面板「设置：Agents」。边界：只检查程序 / 启动器，不启动 Agent、不保证包已下载或可握手，已就绪仅表示程序 / 启动器可解析；不列出外部自定义预设目录 |
| 会话大纲与长按发送菜单（M54） | M54（`984b658`，写作时在分支 `feat/m54-session-outline-panel-and-long-press`，尚未并入 `main`）已实现：会话大纲从已加载对话块提炼用户首行与助手 Markdown 标题 / 首个关键块（工具 / 通知 / 委派不参与），上限 32 条并诚实计数（`32/总数` + 截断脚注），默认收起为左侧 26px 窄轨（可点击短条）、可展开为 220px 浮层卡，56px 阅读线跟踪当前段（同块多标题取首条、贴底取最后一项），点击条目或窄轨短条滚到对应块、暂停贴底并收回到窄轨，无条目时隐藏；发送键长按 450ms 弹 `wb-send-menu`「立即发送 / 排队 / 取消」（首页与对话页共用），阈值前松手为普通点击、菜单打开后松手吞掉点击，空闲「排队」进入暂停态队列并展示带「继续发送」的排队卡片，运行中「立即发送」满足条件直接 `SteerPrompt` 插话否则入队，Esc / 切会话取消。边界：大纲只覆盖已加载块、上限 32 条、同块标题共享跳转目标、不提供编辑 / 重排 / 拖拽；长按菜单只在发送键且输入非空时生效，阈值固定 450ms |
| 侧栏会话行拖拽排序 / 定位到会话 | 未做（项目 / 会话列表复用原工作台树）；导航项定位脉冲与 M37 的会话行退出 / 入场动画已做 |
| 右栏上下文面板（产物 / 看板 / 终端） | M35（`9b92a95`）已接入：`文件 / 代码 / Git / 产物 / 看板 / 终端` 六分页；产物分页按当前工作区后台扫描最近 50 条文件（点击切到代码页打开，不做产物页预览）；看板分页直接用内存工作区树 + 实时状态（排除委托子会话、最多 50 条（M42 起与总览看板共用常量）、点击快速切换，无筛选 / 搜索 / 手动刷新）；终端分页列出已有终端、切换激活并展开底部抽屉、新建终端，重命名 / 关闭单个终端仍沿用底部抽屉；三个分页只作用于当前活动工作区 |
| Agent 预设目录 | M36（`85d67a9`）已对齐 Kettu 目录里 50 个内置 harness 中有明确 ACP 启动命令 / 包的条目，内置共 **55 个**（27 旧 + 28 新）；其余没有明确 ACP 入口的 harness 不编造；预设只给默认启动方式，不捆绑安装也不保证本机已安装 / 可握手；可被同 id 自定义 Agent 覆写 |
| onboarding 入场（A5/A6）/ 连接状态点 / 状态文字微光 | M50（`40a3e0c`）已实现首次运行引导覆盖层（Welcome / Agents / Finish 三段、6 个常用 Agent 真实 PATH 检测、`Esc` 返回 / 跳过、`Enter` 前进 / 完成、320ms 有限入场退场与阶段切换，§7.2.42）；Kettu A5/A6「完成后主界面入场」仍未单独做；连接状态点与状态文字微光按空闲 CPU 0.0% 约束不做，仅保留有限脉冲原语 |
| 多机 / 多插件更新聚合、详情弹层、撤销 | 未做（更新卡只反映应用自身更新器状态） |
| 侧栏导航顺序 / 显隐自定义 | M52（`5d0c537`）已做：6 个内置导航项（总览 / 产物 / 定时任务 / 市场 / 用量 / Bot）可在「自定义导航」菜单切换显隐、上移 / 下移、恢复默认，配置存 `sidebar_nav.nav_order` / `nav_hidden`（稳定 id，`sanitize` 清理未知 / 重复并补齐缺失项，全隐藏保持全隐藏）；新建会话行固定首位，只支持上下移动不支持拖拽排序，全局单份不按工作区区分；用量行累计 token 徽标保持（万 / 亿，零用量隐藏） |
| StarLine 星标操作 | 纯装饰，无 GitHub 星标存储或跳转 |

### 7.4 验收说明

- 本次仅文档改动，未运行构建或测试；所有行为描述均对照 `main` @ `f842ff4` 与 M54 分支 `984b658` 的实际代码（`onboarding.rs`、`search_dialog.rs`、`command_palette.rs`、`shortcuts.rs`、`menus.rs`、`mcp_probe.rs`、`settings/mcp_page.rs`、`settings/agents_page.rs`、`settings/mod.rs`、`settings/settings_view.rs`、`settings/workflows_page.rs`、`workbench/outline.rs`、`workbench/selection_quote.rs`、`workbench/find.rs`、`workbench/export.rs`、`workbench/approval.rs`、`workbench/import.rs`、`workbench/store.rs`、`workbench/chat.rs`、`workbench/handoff.rs`、`workbench/context_panel.rs`、`workbench/home_pickup.rs`、`workbench/home_composer.rs`、`workbench/view.rs`、`workbench/workflow.rs`、`workbench/home.rs`、`shell/artifacts_preview.rs`、`shell/split_pane.rs`、`shell/sidebar.rs`、`shell/pages.rs`、`shell/mod.rs`、`shell/routines_scheduler.rs`、`melody-core/src/config.rs`、`melody-core/src/routines.rs`、`agents-acp/src/client.rs`、`agents-acp/src/history.rs`、`agents-acp/src/parsers/mod.rs`、`agents-acp/src/registry/mod.rs`、`agents-db/src/schema.rs`、`agents-db/src/repo/queued_prompt.rs`、`agents-db/src/repo/message.rs`、`agents-db/src/fts.rs`、`melody-engine/src/bin/fake_agent.rs`、`melody-engine/src/engine.rs`、`melody-engine/src/runtime.rs`、`melody-engine/src/types.rs`、`motion.rs`）核对。
- 已合入代码自带的测试覆盖：
  - `workbench/workflow.rs`：`start_sends_first_step_and_advances_on_turn_finished`、`approval_gate_pauses_and_continue_resumes`、`approval_gate_on_last_step_completes_after_continue`、`cancel_marks_current_step_cancelled_and_reports_running_turn`、`fail_marks_current_step_failed_and_is_sticky`、`empty_workflow_does_not_start`、`agent_preset_is_carried_into_send_action`（M32 新增 `blueprint_render_tests`：`unique_agent_presets_keep_first_seen_order`、`blueprint_renders_vertical_nodes_with_gate_between_steps`、`blueprint_progress_tracks_running_gate_and_done_states`，见 §7.2.27）；
  - `workbench/approval.rs`（M30 新增）：`safe_commands_are_not_flagged`、`destructive_commands_are_classified_with_chinese_labels`、`risky_commands_are_flagged_without_escalating`、`git_global_options_and_assignments_are_unwrapped`、`git_clean_exclude_patterns_and_dry_run_are_safe`、`flags_are_ordered_from_high_to_low_severity`、`large_file_single_line_edit_reports_one_change`、`oversized_middle_keeps_unchanged_lines_as_context`、`parse_diff_cached_matches_direct_parse`、`compound_commands_collect_every_flag`、`path_chips_shorten_directories_and_deduplicate`、`parse_unified_diff_recognises_headers_hunks_and_counts`、`diff_from_texts_marks_context_removed_and_added_lines`、`diff_from_texts_handles_new_and_deleted_files`；
  - `workbench/view.rs`：`workflow_launch_card_starts_and_advances_through_approval_gate`、`workflow_stop_cancels_and_engine_error_marks_failed`、`full_access_modes_are_alert_and_skipped_by_shift_tab`、`home_leaving_transition_holds_home_then_switches_to_chat`、`header_exposes_harness_toggle_and_refresh`、`harness_button_opens_right_panel_and_composer_drops_agent_picker`、`harness_panel_opens_without_workspace`、`launch_session_with_agent_and_prompt_sets_preset_and_sends`、`launch_with_draft_in_bottom_composer_reports_sent_and_records_run`、`home_greeting_and_mode_toggle`、`home_first_prompt_is_cleared_and_sent_through_send_prompt`、`send_prompt_while_running_enqueues_instead_of_dropping`、`home_renders_with_motion_enabled_and_active_window`、`queued_prompt_dispatches_on_status_idle_and_pauses_on_error`、`home_hides_session_header_and_terminal_drawer_until_messages_exist`、`home_pickup_lists_real_sessions_and_folds_to_zero`、`home_drop_overlay_appears_on_drag_and_attaches_dropped_files`、`queued_prompt_card_renders_above_composer_and_removes`（M30 新增：`approval_card_shows_risk_badge_chips_and_diff`，见 §7.2.25）；
  - `workbench/home.rs`：`greeting_period_matches_kettu_hours`、`greeting_moment_prefers_first_back_and_special_days`、`greeting_lines_keep_the_melody_name`、`pick_line_never_repeats_the_last_line`、`greeting_line_is_stable_within_a_moment_and_rotates_across_them`、`leaving_transition_is_finite_and_reduce_motion_gated`、`workflow_selection_reports_only_real_changes`、`utc_offset_parses_date_output`、入场代次、档位切换、Pickup 折叠与 `reduce_motion`、焦点脉冲与选项形态代次；
  - `shell/pages.rs`（M34 新增）：`daily_buckets_map_to_seven_real_dates_with_zero_gaps`、`map_daily_buckets_ignores_unknown_keys_and_clamps_days`、`month_start_and_month_to_date_follow_utc_month`、`budget_percent_ring_and_levels_are_honest`、`budget_summary_text_reports_used_remaining_and_overrun`、`monthly_budget_input_parses_and_rejects_garbage`、`short_day_label_strips_year_prefix_only_for_date_keys`（见 §7.2.28）；
  - `shell/pages.rs`：`usage_badge_formats_compact_chinese_units_and_hides_zero`、`artifact_entries_map_sorted_capped_and_filtered`、`scan_workspace_artifacts_lists_real_files_and_skips_build_dirs`、`scan_workspace_artifacts_caps_and_reports_truncation`、`scan_workspace_artifacts_rejects_missing_root`、`scan_workspace_artifacts_rejects_unreadable_root`、`artifact_sizes_and_relative_times_are_readable`、`overview_snapshot_is_plain_data`、`token_totals_sum_all_categories`、`usage_snapshot_reads_real_rows_and_windows`、`unknown_group_keys_get_honest_labels`、`empty_table_maps_to_empty_snapshot`、`top_entries_are_capped_and_sorted_by_tokens`、`tokens_are_formatted_compactly`（M31 新增：`routine_state_and_run_labels_are_honest`，见 §7.2.26）；
  - `shell/routines_scheduler.rs`：`plan_tick_forwards_due_routines_and_refreshes_usage_on_cadence`、`one_time_routine_records_success_and_fires_only_once`、`launch_failure_records_error_and_keeps_routine_due_for_retry`、`paused_routine_is_not_launched_and_resume_restores_due`（后三项 M31 新增，见 §7.2.26；M38 再新增 `scheduled_on_time_run_is_marked_scheduled`、`catch_up_runs_once_per_tick_and_advances_next_run_from_now`、`catch_up_failure_keeps_catch_up_trigger_and_retries_next_tick`，见 §7.2.32）；
  - `agents-acp/src/registry/mod.rs`（M36 新增）：`builtin_registry_covers_kettu_catalog`、`kettu_harnesses_resolve_grounded_launch_commands`（见 §7.2.30）；
  - `melody-core/src/routines.rs`（M38 新增）：`daily_schedule_respects_timezone_offset`、`timezone_offset_sanitizes_clamps_and_parses`、`daily_json_is_backwards_compatible_without_timezone`、`missed_occurrences_mark_catch_up_only_after_multiple_misses`、`catch_up_trigger_is_recorded_in_history_and_next_run_follows_now`（见 §7.2.32）；
  - `melody-core/src/routines.rs`：`routines_roundtrip_through_store`、`missing_file_loads_empty_list`、`corrupted_file_loads_empty_list`、`sanitize_trims_clamps_and_drops_invalid`、`sanitize_caps_interval_and_count`、`add_update_toggle_remove`、`next_run_for_every_matches_due_and_uses_created_at_when_never_run`、`next_run_for_daily_rolls_to_next_day`、`due_selection_respects_enabled_interval_and_daily`、`utc_minute_formatting_matches_known_instants`、`parse_daily_time_accepts_and_rejects`、`parse_utc_datetime_accepts_known_instants_and_rejects_bad_input`、`pause_and_resume_are_independent_from_enabled`、`one_time_schedule_is_due_at_timestamp_and_fires_once`、`next_run_preview_stays_consistent_with_is_due_for_all_schedules`、`run_history_is_capped_and_persisted_with_pause_and_once`（`parse_utc_datetime_accepts_known_instants_and_rejects_bad_input` 起后五项 M31 新增；`next_run_for_every_matches_due_and_uses_created_at_when_never_run` 由 `next_run_for_every_uses_last_run_when_recent` 重命名，见 §7.2.26）；
  - `melody-core/src/config.rs`：`sidebar_nav_bots_migrate_agent_presets_backward_compatibly`、`sidebar_nav_bot_starter_prompts_migrate_and_sanitize`、`workflow_settings_default_to_builtin_templates`、`workflow_settings_sanitize_trims_dedupes_and_restores_builtins`、`workflow_settings_upsert_select_remove_and_persist`、`workflow_settings_truncate_overlong_text`；
  - `melody-core/src/config.rs`（M34 新增）：`usage_settings_budget_sanitizes_and_roundtrips`（见 §7.2.28）；
  - `workbench/find.rs`（M41 新增）：`finds_user_and_assistant_text_case_insensitively_in_order`、`matches_multibyte_text_with_original_byte_offsets`、`empty_query_and_no_matches_report_honestly`、`step_cursor_wraps_in_both_directions`、`highlight_marks_only_the_active_range`（见 §7.2.34）；
  - `workbench/export.rs`（M41 新增）：`export_filename_sanitizes_and_stamps_utc`、`format_utc_handles_known_timestamps`、`conversation_markdown_live_turn_repeating_stored_history_is_not_swallowed`、`conversation_markdown_live_turn_repeating_stored_text_remains_exported`、`conversation_markdown_reconciles_stored_system_message_history`、`conversation_markdown_reconciles_stored_tool_role_history`、`conversation_markdown_reconciles_text_tool_text_turn`、`conversation_markdown_uses_real_stored_and_live_content`、`conversation_markdown_skips_already_persisted_chat_blocks`、`conversation_markdown_does_not_duplicate_persisted_live_blocks_without_ids`、`conversation_markdown_reconciles_live_only_blocks_against_stored_tail`、`conversation_markdown_falls_back_to_blocks_without_stored_history`、`write_export_creates_directory_and_avoids_overwriting`、`export_dir_prefers_downloads_and_falls_back_to_config`、`loads_stored_messages_from_workbench_db`、`fenced_uses_longer_fence_when_content_has_backticks`（见 §7.2.34）；
  - `workbench/view.rs`（M41 新增）：`cmd_f_opens_find_bar_and_steps_matches_without_motion`（见 §7.2.34）；
  - `mcp_probe.rs`（M44 新增）：`initialize_request_has_expected_shape`、`jsonrpc_line_is_compact_newline_terminated`、`rpc_response_parsing_matches_ids_and_reports_errors`、`initialize_reply_extracts_server_identity_and_errors`、`tools_reply_maps_and_caps_tools`、`http_url_parsing_handles_defaults_paths_ports_and_errors`、`http_request_building_includes_headers_and_body`、`http_response_parsing_handles_content_length_chunked_and_interim`、`curl_style_transfer_decoded_responses_are_not_dechunked_twice`、`curl_args_suppress_proxy_connect_headers`、`curl_connect_block_is_skipped_before_the_real_response`、`raw_chunked_with_trailers_completes_at_the_zero_chunk`、`curl_decoded_bodies_strip_trailer_lines_before_parsing`、`sse_messages_and_replies_are_parsed`、`sse_probe_reports_unsupported_honestly`（M55 已移除，见下条与 §7.2.47）、`status_text_summarizes_connected_and_failed_reports`、`invalid_server_settings_fail_before_spawning`、`stdio_probe_handshakes_and_lists_tools`、`stdio_probe_reports_rpc_errors_and_bad_shapes`、`stdio_probe_times_out_and_kills_the_child`、`stdio_probe_reports_spawn_and_early_exit_failures`、`http_probe_handshakes_against_a_local_server`（见 §7.2.37）；
  - `melody-engine/tests/engine_flow.rs`：`startup_banner_never_reaches_the_chat_or_history`；
  - `settings/workflows_page.rs`：`new_custom_draft_gets_unique_id_and_blank_step`、`validation_reports_honest_errors`、`save_draft_trims_and_sanitizes_through_workflow_settings`、`editing_existing_workflow_keeps_id_and_updates_steps`、`builtins_are_protected_from_delete_and_restorable`、`selection_and_delete_fallback`、`step_editing_respects_limits`、`summaries_mark_selected_and_builtin`；
  - `settings/mod.rs`：`every_entry_has_unique_title_and_key`、`workflows_entry_is_listed_and_searchable`、`no_entry_is_left_as_a_placeholder`；
  - `workbench/handoff.rs`：`fork_session_copies_messages_through_anchor`、`fork_session_live_after_copies_anchor_and_first_live_messages`、`fork_session_live_after_reports_unpersisted_live_block`、`fork_session_live_after_long_session_uses_recent_tail`、`fork_session_reports_missing_anchor_and_empty_source`、`handoff_prompt_keeps_recent_lines_and_truncates_long_text`、`handoff_title_handles_blank`、`next_worktree_target_skips_taken_branches_and_existing_paths`、`is_git_workspace_checks_dot_git`；
  - `workbench/chat.rs`：`history_records_message_ids_and_ordinals`；
  - `workbench/context_panel.rs`（M35 新增）：`context_tabs_cover_the_unified_panel_kinds`、`artifact_rows_use_real_scan_and_split_folders`、`board_rows_sort_by_activity_merge_live_status_and_mark_active`（见 §7.2.29）；
  - `workbench/home_pickup.rs`（M37 新增）：`collect_skips_pending_deleted_sessions`（见 §7.2.31）；
  - `workbench/view.rs`（M35 / M37 新增）：`context_panel_artifacts_board_and_terminal_tabs_work`、`session_rename_persists_in_store_and_ignores_blank`、`delete_session_can_be_undone_before_window_expires`、`delete_session_persists_after_undo_window_expires`、`delete_active_session_is_hidden_from_pickup_and_not_selectable`、`multi_delete_uses_one_undo_banner_and_restores_all`、`ellipsis_press_does_not_select_session`、`undo_delete_of_running_session_resets_runtime_state`、`deleting_session_cancels_owned_workflow_runner`（见 §7.2.29 / §7.2.31）；
  - `workbench/view.rs`：`fork_session_at_message_copies_history_and_opens_new_session`、`fork_session_reports_unpersisted_live_block`、`fork_session_long_session_uses_recent_tail`、`fork_session_reports_error_when_store_unavailable`、`handoff_to_agent_creates_session_with_context_prompt`、`handoff_without_conversation_reports_error`、`new_session_in_new_worktree_rejects_non_git_workspace`、`worktree_result_waits_for_directory_and_clears_on_error`、`new_session_in_new_worktree_creates_worktree_and_session`、`queued_prompt_steer_button_dispatches_and_handles_outcomes`、`native_fork_button_dispatches_and_surfaces_outcome`（M28 新增：`primary_header_exposes_split_toggle_and_invokes_handler`、`primary_split_toggle_handler_can_update_the_same_view`、`compact_workbench_hides_sidebar_and_closes_split`，见 §7.2.24；M30 新增：`approval_card_shows_risk_badge_chips_and_diff`，见 §7.2.25）；
  - `shell/split_pane.rs`（M28 新增）：`toggle_open_close_round_trips`、`ratio_is_clamped_and_non_finite_falls_back`、`drag_maps_pointer_delta_to_ratio_and_clamps`、`extent_clamp_keeps_both_panes_usable`、`drag_requires_begin_and_uses_its_own_start_point`、`drag_origin_survives_until_drag_move_or_end`、`close_clears_drag_origin`、`split_pane_renders_two_panes_with_divider_at_ratio`、`divider_drag_survives_mouse_down_repaint_and_resizes`、`split_pane_clicking_divider_does_not_panic`（M46 新增 `restore_clamps_ratio_and_discards_drag_state`、`drag_end_commits_ratio_to_workbench_settings`，见 §7.2.39）；
  - `shell/artifacts_preview.rs`：`classification_covers_text_markdown_code_and_images`、`classification_reports_size_caps_per_kind`、`relative_paths_must_stay_inside_the_workspace`、`text_preview_reads_real_content`、`text_preview_truncates_at_cap_on_char_boundary`、`binary_and_unknown_files_are_reported_honestly`、`images_require_matching_signature`、`oversized_images_are_not_read`、`missing_and_unsafe_paths_return_errors`；
  - `shell/artifacts_preview.rs`（M39 新增）：`csv_parsing_handles_quotes_ragged_rows_and_empty_input`、`csv_table_caps_rows_and_reports_truncation`、`csv_table_caps_columns_before_padding`、`markdown_headings_skip_fences_and_clean_inline_markup`、`markdown_sections_include_intro_only_when_non_empty`、`zoom_levels_are_finite_and_clamped`、`fit_baseline_steps_from_displayed_fit_scale`、`html_source_is_sanitized_for_inert_display`、`image_dimensions_are_read_from_real_headers`、`webp_dimensions_and_malformed_headers_are_handled`（见 §7.2.33）；
  - `shell/pages.rs`（M18 新增）：`session_board_maps_workspaces_statuses_and_order`、`session_board_is_capped_and_status_labels_are_chinese`、`board_session_is_plain_data`（M42 起上限断言更新为 50；并新增 `board_status_counts_match_snapshot_statuses`、`board_filter_matches_title_workspace_and_agent_case_insensitively`、`board_filter_applies_status_and_workspace_with_real_counts`、`board_sort_orders_by_recent_created_and_title`、`board_workspace_options_dedupe_and_sort_by_name`，见 §7.2.35）；
  - `shell/mod.rs`：`session_board_snapshot_reads_real_db_and_live_statuses`（M42 新增 `session_board_snapshot_caps_at_fifty_and_counts_match_snapshot`，见 §7.2.35；M46 新增 `palette_command_toggles_split_and_persists`、`shell_restores_persisted_split_layout_on_startup`、`split_shortcut_toggles_split`、`render_time_lost_mouse_up_fallback_persists_dragged_ratio`，见 §7.2.39）；
  - `melody-core/src/config.rs`（M16 新增）：`workflow_settings_restore_builtin_restores_template`；
  - `melody-core/src/config.rs`（M43 / M46 新增）：`command_palette_recent_ids_sanitize_dedupe_and_roundtrip`、`split_pane_settings_default_clamp_and_roundtrip`（见 §7.2.36 / §7.2.39）；
  - `command_palette.rs`（M20 / M23 新增 / 更新）：`catalog_is_grouped_and_has_no_duplicate_ids`、`catalog_covers_every_settings_page`（12 个设置页）、`catalog_covers_every_kettu_page`（5 个页面）、`filter_commands` 排序断言（M43 新增 `rendered_row_index_accounts_for_category_headers_and_recent_section`、`storage_keys_are_unique_and_ascii`、`recent_ids_resolve_unknown_and_plugin_ids_are_skipped`、`empty_query_shows_recent_section_above_full_list_without_duplicates`、`empty_query_omits_category_headers_fully_covered_by_recent`、`invoking_a_command_moves_it_to_front_of_recent`、`non_empty_query_filters_normally_without_recent_section`；M46 将 `catalog_covers_the_spec_high_frequency_commands` 更新为 32 条命令并确认包含 `ToggleWorkbenchSplit`，见 §7.2.36 / §7.2.39）；
  - `shortcuts.rs`（M46 新增）：`shortcut_hint_follows_the_platform_keycaps`，并把带全局键位的断言更新为 14 条（`SHORTCUT_SPECS` 共 16 条，见 §7.2.39）；
  - `settings/mcp_page.rs`（M21 新增）：`split_command_handles_quotes_escapes_and_errors`、`args_roundtrip_through_format_and_parse`、`parse_env_accepts_comments_and_reports_bad_lines`、`validate_draft_checks_required_fields_and_uniqueness`、`save_edit_delete_and_toggle_flow`、`save_draft_enforces_server_cap_and_next_id_reuses_gaps`、`summaries_describe_stdio_and_remote_endpoints`；
  - `settings/mod.rs`（M21 / M23 新增 / 更新）：`mcp_servers_entry_is_listed_and_searchable`、`every_entry_has_unique_title_and_key`、`workflows_entry_is_listed_and_searchable`、`no_entry_is_left_as_a_placeholder`；
  - `melody-core/src/config.rs`（M21 新增）：`mcp_server_settings_defaults_and_partial_json`、`mcp_server_settings_validate_and_sanitize`、`sanitize_mcp_servers_drops_invalid_dedupes_and_caps`、`mcp_servers_roundtrip_through_config_file`；
  - `melody-engine/src/engine.rs`（M21 新增）：`session_mcp_servers_keeps_user_servers_and_appends_bridge`、`session_mcp_servers_works_without_bridge_and_skips_reserved_or_invalid`、`engine_set_mcp_servers_replaces_and_filters`；
  - `workbench/view.rs`（M21 / M22 新增）：`mcp_server_configs_maps_enabled_stdio_and_remote_servers`、`import_panel_opens_from_header_and_lists_transcripts`；
  - `workbench/import.rs`（M22 新增）：`filter_transcripts_by_agent_and_all`、`agent_chips_sort_by_count_then_label`、`build_import_maps_session_and_messages`、`build_import_falls_back_for_empty_title_and_missing_times`、`format_updated_at_is_relative_then_date`、`import_state_visible_and_selected_respect_filter`（M45 新增 `preview_limits_to_first_messages_and_reports_omitted`、`preview_snippet_truncates_on_char_boundaries`、`preview_message_maps_roles_and_falls_back_honestly`、`selection_model_skips_imported_and_selects_visible`、`plan_batch_applies_limit_in_scan_order`、`batch_summary_reports_counts_and_limit_note`、`import_state_marks_imported_and_counts_picks`，见 §7.2.38）；
  - `workbench/store.rs`（M22 新增）：`import_transcript_session_writes_session_and_messages`、`import_transcript_session_rejects_duplicate_external_path`、`import_transcript_session_rejects_missing_workspace`；
  - `melody-engine/tests/engine_flow.rs`（M24 新增）：`steer_delivers_while_running_and_reports_not_running_when_idle`、`steer_queues_when_agent_lacks_concurrent_prompt`、`fork_uses_native_session_fork_and_keeps_source_session`、`fork_falls_back_to_loaded_transcript_copy`、`fork_falls_back_to_new_session_with_seed`、`fork_reports_errors_without_live_idle_session`、`prompt_and_second_fork_are_held_while_fork_is_in_flight`、`fork_is_rejected_while_session_is_starting`、`option_change_during_fork_is_rejected_and_prompt_stays_deferred`；
  - `motion.rs`（Kettu 时长与缓动曲线、`popover_offset`、`pulse_opacity` 边界、`fold_height` / `fold_content_opacity` / `FoldTransition` 展开-中途反向-`reduce_motion`、StarLine 采样有限有界、排队扇出与菜单形态 token）、`sidebar.rs`（滑行填充 / 悬停工具 / 定位脉冲 / 折叠滑行 / `reduce_motion` / gpui 行网格）、`home_pickup.rs`（收集 / 排序 / 截断 / 高度 / 状态标签 / 可见性）、`home_starline.rs`（粒子表 / 偏移 / 零延迟帧）。
  - `agents-db/src/repo/queued_prompt.rs`（M48 新增）：`save_and_list_roundtrips_order_and_attachments`、`save_replaces_queue_and_preserves_paused_flag`、`delete_and_clear_are_scoped_per_session`、`deleting_session_cascades_queued_prompts`、`missing_session_insert_is_rejected_by_foreign_key`；`workbench/store.rs`（M48 新增 / 更新）：`queued_prompts_roundtrip_order_pause_and_session_delete`、`prune_empty_sessions_keeps_titled_and_used_sessions`；`workbench/view.rs`（M48 新增）：`queued_attachment_json_roundtrips_files_and_images`、`queued_prompt_persists_restores_and_skips_paused_auto_dispatch`（见 §7.2.40）。
  - `search_dialog.rs`（M49 新增）：`snippet_splitting_marks_highlight_segments`、`snippet_splitting_keeps_unmatched_markers_literal`、`query_trimming_and_search_threshold`、`hits_group_by_session_preserving_first_seen_order`、`selection_steps_wrap_and_clamps_over_flattened_hits`、`rendered_row_index_accounts_for_group_headers`、`role_labels_are_chinese_and_stable`、`run_search_returns_real_fts_hits_with_roles`、`search_result_limit_is_bounded`、`dialog_opens_filters_selects_opens_hit_and_closes`；`shell/mod.rs`（M49 新增）：`message_search_shortcut_filters_and_opens_session`；`command_palette.rs`（M49 新增 / 更新）：`search_messages_command_is_searchable_and_has_shortcut`、`catalog_covers_the_spec_high_frequency_commands`（33 条）；`shortcuts.rs` 带键位断言更新为 15（见 §7.2.41）。
  - `melody-core/src/config.rs`（M50 新增）：`onboarding_defaults_fresh_and_back_compat_legacy_configs`、`onboarding_completed_and_skipped_helpers_persist`；`onboarding.rs`（M50 新增）：`flow_transitions_are_finite_and_generation_tracks_real_changes`、`enter_and_escape_map_to_advance_back_skip_and_finish`、`curated_agent_ids_all_resolve_in_the_builtin_registry`、`agent_detection_reports_honest_installed_and_missing_status`、`real_path_detection_is_consistent_and_finite`、`overlay_shows_from_config_flag_and_hides_after_completing`（见 §7.2.42）。
  - `workbench/chat.rs`（M51 新增）：`jump_visibility_threshold_holds_only_when_scrolled_away`、`new_content_marks_unseen_only_while_scrolled_away`、`jump_presence_starts_hidden_and_reduce_motion_snaps`；`workbench/selection_quote.rs`（M51 新增）：`normalize_quote_text_cleans_line_breaks_and_trims`、`cap_chars_respects_limit_and_boundaries`、`quote_chip_normalizes_caps_and_previews`、`quote_block_marks_source_and_prompt_carries_context`、`quote_slot_belongs_to_its_session_and_can_be_removed_or_taken`、`sanitize_external_url_accepts_only_http_and_https`、`link_display_truncates_and_full_url_is_shown_on_hover`；`workbench/view.rs`（M51 新增）：`selection_text_spans_rows_and_trims_trailing_space`、`selection_drag_role_follows_anchor_and_marks_mixed_as_conversation`、`jump_to_latest_floats_when_scrolled_away_and_returns_to_bottom`、`selection_quote_pill_adds_chip_and_esc_removes_it`、`find_escape_keeps_quote_chip_open`、`rendered_selection_quotes_from_anchor_and_focuses_composer`、`sending_with_quote_chip_injects_context_and_clears_chip`、`link_click_opens_confirm_dialog_and_esc_cancels`（见 §7.2.43）。
  - `melody-core/src/config.rs`（M52 新增）：`sidebar_nav_order_defaults_and_sanitizes_dirty_configs`、`sidebar_nav_toggle_move_and_reset_helpers`、`sidebar_nav_order_roundtrips_through_config_store`；`shell/sidebar.rs`（M52 新增）：`nav_ordering_helper_filters_hidden_unknown_and_duplicates`、`nav_customize_entries_show_visible_then_hidden_with_move_bounds`、`nav_customize_menu_sits_below_the_nav_rows`、`hidden_active_entry_keeps_the_glide_fill_visible`、`workbench_rows_follow_configured_order_and_hidden_entries`（见 §7.2.44）。
  - `settings/agents_page.rs`（M53 新增 / 保留）：`parses_id_name_and_arguments`、`rejects_bad_input_without_touching_settings`、`command_line_flattens_program_and_args`、`builtin_catalog_lists_every_preset_with_metadata`、`detection_distinguishes_real_resolution_from_missing`、`live_detection_returns_one_entry_per_builtin_preset`、`catalog_filter_chips_use_real_counts`、`catalog_search_matches_name_id_and_description_case_insensitively`、`launch_details_include_args_and_env_summary`；`settings/mod.rs`（M53 新增）：`agents_entry_is_listed_searchable_and_matches_command_palette`；`shell/mod.rs`（M53 新增）：`open_settings_agents_command_routes_to_agents_page`；`command_palette.rs` 更新 `catalog_covers_the_spec_high_frequency_commands` / `catalog_covers_every_settings_page`（「设置：Agents」）（见 §7.2.45）。
  - `workbench/outline.rs`（M54 新增，分支 `984b658`）：`first_line_keeps_the_full_first_non_empty_line`、`markdown_headings_skip_code_fences_and_keep_levels`、`build_outline_mixes_prompts_and_assistant_headings_without_tools`、`assistant_without_headings_falls_back_to_first_key_block`、`empty_conversation_and_non_message_blocks_hide_the_outline`、`outline_caps_entries_and_reports_the_honest_total`、`active_entry_picks_the_last_block_past_the_reading_line`、`hold_state_machine_covers_threshold_release_and_selection`；`workbench/view.rs`（M54 新增）：`session_outline_lists_prompts_and_headings_collapses_and_jumps`、`session_outline_hides_when_there_are_no_messages`、`send_long_press_menu_plain_click_queue_and_steer`、`home_send_long_press_queues_idle_prompt_with_honest_card`（见 §7.2.46）。
  - `mcp_probe.rs`（M55 新增 / 移除）：移除 `sse_probe_reports_unsupported_honestly`，新增 `sse_event_parser_handles_comments_multiline_data_and_caps`、`sse_stream_drop_unblocks_bounded_reader_before_joining`、`chunked_decoder_handles_split_frames_and_rejects_bad_sizes`、`sse_endpoint_resolution_handles_relative_absolute_and_invalid_values`、`sse_get_and_curl_requests_target_the_stream`、`sse_probe_handshakes_against_a_local_server`、`sse_probe_times_out_without_endpoint_event_and_cleans_up`、`sse_probe_reports_eof_before_reply`、`sse_probe_reports_non_2xx_handshake`、`sse_probe_rejects_cross_origin_endpoint_event`、`sse_probe_reports_rejected_post`（见 §7.2.47）。
