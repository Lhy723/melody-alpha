# Kettu 新建会话主页 / 侧栏对标审计（M1 调研 + 实现状态）

> 基准：用户提供的截图（我方 Workbench 对话页 / Kettu 新建会话主页）与只读参考检出 `/tmp/kettu-ref`。
> 目标：给出 Kettu 主页与侧栏的组件清单、全量动效参数、以及与我方 `melody-app` GPUI 实现的逐项映射。
> 第 0–6 节为 M1 只读调研（只记录调查结论，行号是调研时基线）；第 7 节是最终实现状态，只记录已合入 `main` 的行为，并列出仍未落地的差距。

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

> 本节行号为 M1 调研时的基线；M2/M3/M4 合入后部分代码已迁移（首页在 `shell/workbench/home.rs` 与 `home_composer.rs`，侧栏在 `shell/sidebar.rs`，导航页在 `shell/pages.rs`）。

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

## 7. 最终实现状态（`main` @ `6dbd8ea`）

本节只记录已合入 `main` 的行为与代码事实；M5 / M6 / M7 尚未合入，单独列在 §7.3，不计入已实现行为。

### 7.1 已合入提交

| 提交 | 里程碑 | 主要改动 |
| --- | --- | --- |
| `8aec3b5`（合并 `5722966`，含 WIP `c3be012`） | M2 动效原语 | `crates/melody-app/src/motion.rs` 补齐 Kettu 对齐的时长/缓动 token 与 parity 原语，同步 `docs/08-MOTION-SYSTEM-SPEC.md` |
| `cd944e1`（含 `dd7288a`、`50beb87`，及 WIP `f767572`） | M4 侧栏与原生页面 | `crates/melody-app/src/shell/sidebar.rs`、`shell/pages.rs`、`shell/mod.rs`、`shell/titlebar.rs`、`shell/icon_rail.rs`、`crates/melody-core/src/config.rs` |
| `7ff21e1`（含 `1891d67`、`972a3a1`，及 WIP `b19283c`） | M3 首页 | `crates/melody-app/src/shell/workbench/home.rs`、`home_composer.rs`、`workbench/mod.rs`、`workbench/view.rs` |
| `6dbd8ea` | 侧栏导航行修复 | `workbench_nav_row` 误用纵向 `div` 改为 `h_flex`：图标、标签与快捷键提示同一行，不再上下堆叠重叠 |

M1 审计本身是只读调研（产出即本文件），未改产品代码。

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
- **截至 `6dbd8ea` 的真实接入点**：首页整页淡入（160ms `ease_out`）、首页「对话 / 工作流」滑块（160ms `ease_out`）、Agent 胶囊展开 / 收起（160ms `ease_out` 宽度 + 底色/描边插值）、侧栏导航高亮淡入（`animated_fade_overlay`）、更新卡淡入（`animated_fade`）、`Bot` / `项目` 分组显隐（`PresenceTransition` 160ms 透明度 + 6px 上浮，播完卸载）、各原生页与路由切换入场（`animated_enter` / `animated_enter_directional`）。`GlideTransition`、`FoldTransition`、`animated_popover`、`animated_attention_pulse` / `pulse_opacity`、`animated_press`、`ScaleTransition`、`staggered_enter` 目前只有原语与单测，尚无业务调用点（接入归 M5 / M6）。

#### 7.2.2 M4 侧栏与原生页面

- **工作台侧栏（`shell/sidebar.rs` 的 `SidebarView::render_workbench`）**：
  - 顶栏（`SidebarTitleBar`，`shell/titlebar.rs`）：折叠 / 展开（Tooltip 键位由 `SHORTCUT_SPECS` 推导）、后退、前进、图钉（钉住后 `toggle_sidebar` 不收起已展开侧栏；历史「钉住 + 折叠」仍允许展开）、搜索（打开 `⌘K` 命令面板）、新建会话（打开当前工作区新草稿会话；Tooltip 显示真实快捷键）、标题栏拖拽区。
  - 主导航行（`WorkbenchNav`）：`新建会话`（右侧显示 `SHORTCUT_SPECS` 里 `NewWorkbenchSession` 的真实键帽，当前为 `⌘⇧N` / `Ctrl+Shift+N`）、`总览`、`产物`、`定时任务`、`市场`、`用量`、`Bot`；当前路由对应行高亮（`workbench_nav_for`：`Overview/Artifacts/Routines/Usage/Bot/PluginHub` 分别映射，其余路由落到 `新建会话`），悬停为即时填充，高亮层由 `animated_fade_overlay` 淡入；「用量」行没有数字后缀。导航顺序 / 显隐不可自定义。
  - 分组：`Bot` 与 `项目` 两个可折叠分组（`workbench_fold_section`），折叠箭头随展开态切换，内容显隐由 `ShellView` 持有的 `bots_presence` / `projects_presence`（`PresenceTransition`，160ms）驱动，播完卸载；展开态持久化到 `sidebar_nav.bots_expanded` / `projects_expanded`。
    - `Bot` 分组：空态文案「还没有 Bot。Bot 目前是本地配置标签，点下方新增。」；列出 `sidebar_nav.bots` 的名称，行内 `×` 移除；底部「新增 Bot」按首个未占用序号命名（`Bot 1`、`Bot 2` …）并自动展开分组。
    - `项目` 分组：直接复用工作台原生工作区 / 会话树（`WorkbenchSidebar`，自带「还没有工作区」真实空态与两级分组），不叠加第二层提示。
  - 更新卡：仅由真实更新器状态驱动（`UpdateState::Available` 或 `UpdateState::ReadyToRestart` 时出现，计数 `1`、副标题 `v{version} 已可安装`）；关闭按钮写入 `sidebar_nav.update_card_dismissed` 后不再出现；「全部更新」打开「设置 → 关于」。没有多机 / 多插件聚合、详情弹层、撤销 toast 与自动隐藏。
  - 底部账户行（`kettu-sidebar-footer`）：首字母头像 + `sidebar_nav.display_name`（默认「星音」）+ 设备图标按钮（打开「设置 → 关于」）+ 齿轮按钮（打开「设置」）。没有主机切换器、真实头像、在线状态点。
- **原生页面与路由（`shell/pages.rs` + `shell/mod.rs`）**：
  - 新增 `ShellRoute::{Overview, Artifacts, Routines, Usage, Bot}`（`KETTU_PAGES` 五项），与工作台共用工作台模式侧栏（`sidebar_mode()` / `route_has_sidebar()`），在 Icon Rail 不新增入口（`icon_rail.rs` 仅补穷尽匹配）。
  - `OverviewPage`（总览）：`OverviewData` 由 `ShellView` 从真实状态组装——已启用插件数、可用 Agent 数、上次选中的工作区 id、上次选中的会话 id；附「新建会话」「进入工作台」按钮。
  - `ArtifactsPage`（产物）：暂无独立产物索引，给出说明性空状态与「打开工作台」入口。
  - `RoutinesPage`（定时任务）：暂无调度器数据，给出说明性空状态与「打开工作台」入口。
  - `UsagePage`（用量）：只展示本机配置事实——已启用插件数、可用 Agent 数、侧栏宽度、外观模式（浅色 / 深色 / 跟随系统）、是否开启减弱动效；页内注明「Token 消耗与套餐额度由接入的 Agent 服务提供，本地不展示估算数字」。未接入 `token_usage` 表。
  - `BotPage`（Bot）：展示与侧栏同一份 `sidebar_nav.bots` 列表，支持新增 / 移除；副标题与空态明确说明「本地 Bot 配置标签（尚未接入真实 Bot 运行时）」。
  - 「市场」导航直接路由到现有插件中心 `ShellRoute::PluginHub`；页面入场淡入走 `animated_enter`（`transition_id` 防重播）。
- **配置（`crates/melody-core/src/config.rs`）**：`AppConfig.sidebar_nav: SidebarNavSettings`（`#[serde(default)]` 兼容旧配置），字段 `pinned`、`update_card_dismissed`、`display_name`（默认「星音」）、`bots_expanded`、`projects_expanded`、`bots: Vec<String>`；`AppConfig::normalize()` 调 `sidebar_nav.sanitize()`（去空白、空展示名回退「星音」、Bot 去重去空）。

#### 7.2.3 M3 首页（新建会话起始页）

- **入口**：`WorkbenchView::is_new_conversation` 为真（会话已加载、无消息块、无待审批、无错误、未在运行，即草稿会话）时，主区渲染 `render_home`（`home_composer.rs`），不再渲染对话流与贴底 Composer；首条消息仍由 `send_prompt` 走 ACP 引擎发送，发送时才将草稿会话落库。
- **布局**（`home_composer.rs`，状态与文案在 `home.rs`）：
  - 居中列：`问候语`（`HOME_GREETING = "你好，我是 Melody"`，28px、`MEDIUM`）→ `Agent 胶囊行`（列出已安装 Agent 的圆形图标；选中项展开为「图标 + 名字」，切换时宽度、底色、描边 160ms 插值，`reduce_motion` 或窗口失焦时直切）→ `输入卡`（14px 圆角，聚焦时主色描边；首条入场 160ms 淡入，`HomeState::enter` 只在切换草稿会话时推进代次，普通重绘不重播）→ `底栏` → 可选工作流说明。
  - 输入卡：`Textarea`（84px 高）+ 附件芯片行 + `@` 提及 / `/` 命令浮层（复用工作台既有浮层与键盘处理）+ 工具行：`+` 附件（系统文件选择器 `pick_attachments`）、权限 / 模式菜单（Agent 自报 `mode` 候选）、可选思考强度菜单（仅 Agent 上报 `thought_level` 时出现）、模型菜单（长列表带过滤）、圆形 `↑` 发送（空输入灰、有内容点亮主色）。
  - 底栏：「本机」胶囊（静态）、工作区下拉按钮（显示当前工作区名，含「添加本地仓库」与各工作区切换项，切换即新建会话）、分支按钮（当前 `context_panel` Git 快照归属当前工作区且有分支时显示，点击打开 Git 上下文页）、右侧「对话 / 工作流」段控（两段各 74px 宽，滑块 160ms `ease_out` 从另一档滑来；`reduce_motion` 瞬切）。
- **档位**：`HomeMode::Chat`（默认）与 `HomeMode::Workflow`；切到「工作流」只显示说明「工作流编排即将接入：首条消息仍按对话发起」，发送行为不变，未接工作流编排。
- **未做的 Kettu 项**：时段 / 首次 / 回归问候语轮换、`max(56px, 22vh - 8px)` 固定起点（当前整列垂直居中）、红色「完全访问」警示态与 `Shift+Tab` 循环、发送键长按 450ms「立即发送 / 排队」、`@`/`/` 外的「选择项目」独立菜单、首页退出过渡、Pickup「继续会话」、StarLine、首页拖放覆盖层、隐藏会话头与终端条。
- **ASCII 字标**：首页不再使用 `ascii_wordmark.rs`（`workbench/mod.rs` 仍声明该模块，首页无调用）。

#### 7.2.4 §5 清单逐项状态

| 清单项（§5） | 状态 | 说明 |
| --- | --- | --- |
| 侧栏顶部主导航 6 项 | 部分合入 | 已合入 7 行导航（新建会话 + 真实快捷键键帽 `⌘⇧N` / `Ctrl+Shift+N`、总览、产物、定时任务、市场、用量、Bot）与当前路由高亮淡入；「用量」行暂无数字后缀；顺序 / 显隐自定义未做 |
| `Bot` / `项目` 分组、空态、行尾工具 120ms | 部分合入 | 两个折叠分组与各自空态 / 数据已合入（`PresenceTransition` 160ms 淡入 + 6px 上浮，播完卸载）；行尾工具显隐 120ms、悬停微动效与滑行填充未接（M6） |
| 更新提示卡与账户行 | 部分合入 | 更新卡仅反映应用自身更新器真实状态（`1 个更新` + `vX 已可安装`），关闭持久化，「全部更新」进「设置 → 关于」；无聚合、详情弹层、撤销与自动隐藏。账户行已合入（首字母头像 + 可配置展示名 + 设备 / 设置按钮）；无主机切换与连接状态点 |
| 主页问候语 28/34px + 文案轮换 + 22vh 起点 | 部分合入 | 居中问候语「你好，我是 Melody」28px `MEDIUM` 已合入；无时段 / 首次 / 回归轮换，无 22vh 固定起点，首页不播 ASCII 字标 |
| Composer 三行结构 | 部分合入 | 已合入文本域、`+`、权限 / 模式菜单、可选思考强度、模型菜单、圆形 `↑` 发送（空灰 / 有内容点亮）、底栏「本机」/ 工作区下拉 / 分支 / 「对话 · 工作流」段控；未做红色「完全访问」警示态与 `Shift+Tab` 循环、长按发送 / 排队菜单、独立「选择项目」菜单 |
| 主页 → 对话 180ms 过渡；侧栏 180ms 滑行填充 | 未做 | 首页仅 160ms 淡入，发首条消息后直接切对话流；侧栏高亮淡入、悬停即时填充；`GlideTransition` 原语已在 `motion.rs`（M6 接入） |
| 分组折叠 320ms `--ease-fold` + 180ms 内容淡出 | 部分合入 | 侧栏折叠现用 `PresenceTransition` 160ms（透明度 + 6px 上浮）；`FoldTransition`（320ms `ease_fold` + 内容前 / 后 180ms）已在 `motion.rs` 并有单测，尚无调用点 |
| Pickup「继续会话」列表 | 未做 | 归 M5 |
| Composer 菜单 morph / 菜单滑行填充 / 勾选 pop / 模型权限切换浮现 | 未做 | 菜单仍为 gpui-component `PopupMenu` 默认行为；`animated_popover`、`pulse_opacity` 等原语已在 `motion.rs`；归 M5 |
| 分段控件 200ms 滑块；`attention` 650ms 脉冲 | 部分合入 | 「对话 / 工作流」滑块已合入（160ms `ease_out`，非 Kettu 的 200ms `--ui-segc-ease`）；焦点环脉冲未接（`animated_attention_pulse` 原语已有，归 M5） |
| 会话行 Undo 恢复 / QUIET 退出 / 定位脉冲 950ms / 拖拽排序 250ms | 未做 | 项目 / 会话列表复用原工作台树；原语已在 `motion.rs`，侧栏行动效归 M6 |
| 侧栏顶栏工具与 `⌘K` | 已合入 | 折叠 / 展开、后退、前进、图钉、搜索（命令面板）、新建会话按钮与 Tooltip 键位均已合入 |
| 连接中状态点闪烁 / 状态文字微光 | 未做（按约束） | 不做常驻循环以保空闲 CPU 0.0%；`pulse_opacity` / `animated_attention_pulse` 提供有限一轮替代；状态点本身未接 |
| StarLine / onboarding 入场 / 排队消息扇出 | 未做 | StarLine 归 M5；A16 排队卡片无实现（真实提示词队列在引擎侧，见 §7.2.5） |
| 跨主机 / 定时任务 / 产物 / 市场 / 用量真实数据源 | 部分合入 | 市场路由到现有插件中心（真实）；定时任务、产物为明确中文空状态；用量页仅本机配置事实，无 Token / 额度数字；Bot 为本地配置标签。M7 计划接 `agents-db::TokenUsageRepo`（本地 SQLite `token_usage` 表）与 Bot Agent 预设启动 |

#### 7.2.5 真实提示词队列与首页文件拖放（已合入现状）

- **提示词队列（`crates/melody-engine/src/engine.rs`）**：每个会话槽持有真实 FIFO `pending_prompts: VecDeque<PendingPrompt>`。`send_prompt` / `send_prompt_with_resources` / `send_prompt_with_parts` 统一经 `queue_prompt` 入队：提示先入队再 `ensure_started` 懒启动 Agent；`pump` 在 Agent 就绪（`on_ready`）、回合结束（`on_prompt_done`）、回合失败恢复（`on_prompt_failed`）或补发选项完成（`OptionApplied`）后按队首顺序逐条派发，同一时刻只跑一个回合；启动失败（`fail`）清空队列。回合运行中若仍有入队请求，引擎回 `Notice`「当前回合仍在运行，请先停止或等待结束。」；界面 `WorkbenchView::send_prompt` 在会话处于 `Running` / `WaitingApproval` 时直接忽略 Enter（不清空输入、不产生幻影用户消息）。没有 Kettu 的排队消息扇出卡片与长按「立即发送 / 排队」菜单。
- **文件拖放（首页与贴底 Composer 共用同一套附件状态）**：首页输入卡（`wb-composer`）与贴底 Composer 都接收 `ExternalPaths` 拖放，悬停时卡片高亮；路径经 `crate::plugins::drop_target::normalize_dropped_paths` 规范化后由 `attachments::classify` 分类：`png` / `jpg` / `jpeg` / `webp` / `gif` 图片（单张 ≤ 4 MiB）进入 `attached_images`，发送时转为 `PromptPart::Image`（base64 内联）；其余文件进入 `attached_files`，发送时转为 `PromptPart::ResourceLink`（`file:` URI；在工作区内时展示相对路径，否则用文件名；MIME 按扩展名识别，认不出则不声明）。目录、超过 4 MiB 的图片、不可读文件给出中文拒绝原因并在当前会话提示。附件以可移除芯片展示；`+` 按钮的文件选择器走同一条 `pick_attachments` 路径。没有独立的拖放覆盖层（归 M5）。

### 7.3 进行中的后续工作（未合入，不计入当前行为）

| 任务 | 范围 | 计划内容 |
| --- | --- | --- |
| M5 首页打磨 | `workbench/home*.rs`、`workbench/view.rs`、`motion.rs` | 「继续会话」Pickup 列表（真实最近会话 + 折叠）与点击恢复；StarLine 有限入场；首页拖放覆盖层并复用现有附件路径；Composer / 菜单 morph、权限 / 模型切换浮现、焦点脉冲、底栏上浮、排队卡片扇出；首页态隐藏会话头与终端条 |
| M6 侧栏动效 | `shell/sidebar.rs`、`shell/titlebar.rs` | 基于 `GlideTransition` / `InterruptibleTransition` 的单一滑行填充（导航 / Bot / 账户行），导航行悬停微动效与定位脉冲（A20 / A25 / A26），分组折叠打磨（A19） |
| M7 用量 / Bot 真实数据 | `shell/pages.rs`、`shell/mod.rs`、`melody-core/src/config.rs` | 用量页改读本地 SQLite `token_usage` 表聚合（总量、今日、近 7 天、Top Agent / 模型，空表给中文空态）；Bot 增加每 Bot 的 Agent 预设并可启动带可选起始提示的新会话；配置向后兼容迁移与数据聚合映射单测 |

上述任务合入后，§7.2、§7.3 与 `README.md` 中对应描述需同步更新。

### 7.4 验收说明

- 本次仅文档改动，未运行构建或测试。
- 已合入代码自带的测试覆盖：`motion.rs`（Kettu 时长与缓动曲线、`popover_offset`、`pulse_opacity` 边界、`fold_height` / `fold_content_opacity` / `FoldTransition` 展开-中途反向-`reduce_motion`）、`shell/workbench/view.rs`（`home_greeting_and_mode_toggle`、`home_first_prompt_is_cleared_and_sent_through_send_prompt`）、`shell/pages.rs`（`overview_and_usage_snapshots_are_plain_data`）。
