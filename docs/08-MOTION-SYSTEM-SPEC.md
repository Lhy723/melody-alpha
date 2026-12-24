# Melody Alpha 全界面动效系统设计规范（Motion System）

> **同步状态**：第 3.5 节的六类 Kettu parity 原语（淡入上浮、缩放 / 按压、列表错峰、滑行 / 共享填充、双向显隐、方向性入场）以及弹层、有限脉冲、分组折叠原语均已在 `motion.rs` 落地并带单测；本文第 3.5 节给出完整审计与对照表。

> **定位**：继 [01-ARCHITECTURE-AND-DESIGN-SPEC.md](./01-ARCHITECTURE-AND-DESIGN-SPEC.md) 的视觉与配色体系之后，补齐 Melody Alpha 的统一动效底座（`motion.rs`）与全界面交互过渡规范。
> **原则**：像 `theme_bridge.rs` 统一管理颜色一样，所有时长、缓动曲线、可打断状态机与入场原语集中收口到 `crates/melody-app/src/motion.rs`，禁止在业务视图中散落硬编码时长与临时补间逻辑。

## 1. 为什么需要独立的动效底座

GPUI 是每帧重建元素树的即时风格框架，没有 Web/CSS 的隐式 `transition`。如果在各个视图里零散调用 `with_animation`，很快会出现三个问题：

1. **手感割裂**：有的地方 120ms 线性、有的地方 300ms 缓出，整体显得散乱。
2. **中途打断跳变**：原生 `with_animation` 是时间驱动的 `0 → 1`，如果用户快速连按 `Cmd+B`，直接重播会从 0 跳起或把中途宽度写脏配置文件。
3. **性能回归风险**：误用 `.repeat()` 或对大列表逐行做布局动画，会破坏 [07-RELEASE-PROFILE-ACCEPTANCE.md](./07-RELEASE-PROFILE-ACCEPTANCE.md) 确立的 **空闲 CPU 0.0%** 基线。

因此我们不引入强绑定 Zed 主干的外部 git 动画库，而是基于 `gpui` 原生 `AnimationExt::with_animation` 与 `gpui_component::animation`（`ease_out_cubic`、`ease_in_out_cubic`、`cubic_bezier`）封装零额外依赖的 `motion.rs`。

## 2. 动效设计红线（Hard Constraints）

1. **零额外依赖**：只使用 `gpui` 与 `gpui_component::animation` 现有能力，不新增第三方动画 crate，不拉大 11 MB 的 Release 产物体积。
2. **所有动画必须有限时长**：播完即停止调度重绘，严禁任何常驻 `.repeat()` 动画；验收时用 `./scripts/measure-macos-app.sh` 复测，空闲 CPU 必须维持 `0.0%`。
3. **合成友好属性优先**：页面切换、筛选切换、空状态、反馈横幅一律优先动 `opacity`、颜色与极轻位移（`4px–6px`）；仅侧边栏展开/收起这类顶层空间骨架允许插值宽度，避免每帧触发大面积 Taffy 重排。
4. **动画态不得污染配置持久化**：侧边栏伸缩动画期间严禁把中间宽度回写给 `AppState::set_sidebar_width`，快速连按 `Cmd+B` 后必须准确收敛到用户保存的宽度。
5. **可一键关闭（减弱动态效果）**：在 `AppearanceSettings` 中提供 `reduce_motion: bool`（默认 `false`），开启后全部动效立即退化为 0ms 即时切换，保证无障碍与低功耗场景可用。
6. **普通重绘不重播动画**：入场动画的 `ElementId` 必须绑定「状态键 + 切换代次（generation）」，确保同一页面内的搜索输入、勾选、窗口失焦重绘不会误触重新播放入场动画。

## 3. 动效 Token 与核心原语设计

### 3.1 统一时长阶梯（`crates/melody-app/src/motion.rs`）

| Token | 时长 | 默认缓动 | 适用场景 |
| :--- | ---: | :--- | :--- |
| `DURATION_MICRO` | `100 ms` | `ease_out_cubic` | 控件微反馈（激活指示、反馈横幅、空状态浮现、轻量淡入） |
| `DURATION_STANDARD` | `160 ms` | `ease_out_cubic` | 内容区切换（主路由切换、设置子页切换、侧栏模式切换、列表 ↔ 网格、分类筛选） |
| `DURATION_SPATIAL` | `210 ms` | `ease_out_cubic` / `ease_in_out_cubic` | 空间结构变化（侧边栏展开/收起、折叠态顶栏衔接） |
| `DURATION_RISE` | `220 ms` | `ease_out_quint` | Kettu 风格淡入上浮（设置正文、列表行 `.ui-as-rise`） |
| `DURATION_GLIDE` | `180 ms` | `ease_out_expo` | 共享悬停填充、面板横向滑入 |
| `DURATION_POP` | `300 ms` | 分段过冲曲线 | 选中态图标弹入（`kettu-picker-pop`） |
| `DURATION_PRESS` | `100 ms` | `ease_out_cubic` | 按压缩放反馈（`:active { scale: 0.9 }`） |

对应缓动函数：`ease_out`（`ease_out_cubic`）、`ease_out_quint` `cubic-bezier(0.22, 1, 0.36, 1)`、`ease_out_expo` `cubic-bezier(0.16, 1, 0.3, 1)`、`ease_fold` `cubic-bezier(0.32, 0.72, 0, 1)`，均直接来自 `gpui_kit::component::animation::cubic_bezier`，无新增依赖。

### 3.2 核心类型与函数

1. **`InterruptibleTransition`（纯函数可打断插值状态机）**
   - 不依赖 GPUI `Window` / `App`，可直接做高覆盖率单元测试。
   - 字段：`from: f32`、`to: f32`、`started_at: Option<Instant>`、`duration: Duration`。
   - 核心方法：
     - `new(initial: f32, duration: Duration) -> Self`
     - `set_immediate(&mut self, value: f32)`（用于 `reduce_motion == true` 或初始化）
     - `retarget(&mut self, next_target: f32, now: Instant, reduce_motion: bool)`：若目标未变则忽略；若正在途中则先算出 `current = self.value_at(now)`，以 `from = current`、`to = next_target`、`started_at = Some(now)` 重新起跑，实现无缝反向折返。
     - `value_at(&self, now: Instant) -> f32`：按 `ease_out_cubic` 计算当前值，超过 `duration` 自动收敛到 `to`。
     - `is_running(&self, now: Instant) -> bool`：判定是否仍需请求下一帧重绘，超时即返回 `false`，保证零残留 CPU。
2. **`animated_enter`（标准入场包装原语）**
   - 签名示例：`pub fn animated_enter(id: impl Into<ElementId>, enabled: bool, content: impl IntoElement) -> AnyElement`
   - `enabled == false`（即 `reduce_motion == true`）时直接零开销返回原元素。
   - `enabled == true` 时使用 `DURATION_STANDARD` + `ease_out_cubic`，执行 `opacity: 0.0 → 1.0` 叠加 `pt(px(6.0 * (1.0 - delta)))`（或等价轻量垂直偏移），让内容轻柔浮现就位。
3. **`animated_fade`（轻量淡入原语，用于横幅 / 折叠顶栏 / 空状态）**
   - 使用 `DURATION_MICRO` + `ease_out_cubic`，只动 `opacity: 0.0 → 1.0`，零布局抖动。
4. **`staggered_enter` / `animated_stagger_item`（轻量错峰入场）**
   - 仅对前 `8` 个条目施加 `index * 18ms` 的相位偏移，超出 8 项的条目直接以 `1.0` 就位，总视觉完成时间控制在 `260ms` 以内，轻快不拖沓。
   - 用 `with_animations` 的「等待期 + `DURATION_MICRO` 淡入」两段有限 oneshot 动画实现相位延迟，不引入定时器；`ElementId` 由 `transition_id(prefix, &index.to_string(), generation)` 生成，普通重绘不重播。
5. **`PresenceTransition`（双向显隐状态机，M-3 新增）**
   - 内部封装 `InterruptibleTransition`，进度为 `0.0`（完全收起）`↔ 1.0`（完全展开）。
   - `new(initially_open: bool, duration: Duration)`：以静止态创建，初始进度由 `initially_open` 决定。
   - `set_open(&mut self, open: bool, now: Instant, reduce_motion: bool)`：打开 `0 → 1`、关闭 `1 → 0`；每帧重复调用安全（目标未变即返回）；关闭途中再次打开会以当前采样值为起点无缝折返；`reduce_motion == true` 时瞬切到目标值并停止调度。
   - `is_mounted(&self, now: Instant) -> bool`：打开中，或渐出尚未结束（进度 `> PRESENCE_EPSILON = 0.001`）期间保持挂载；渐出播完自动返回 `false`，调用方据此卸载节点。
   - `progress(&self, now: Instant) -> f32`：供透明度与收起位移采样。
   - `is_running(&self, now: Instant) -> bool`：渐出未播完时继续 `window.request_animation_frame()`，播完即停，空闲 CPU 保持 `0.0%`。
   - 纯函数 `presence_opacity(progress)` 与 `presence_offset(progress)`（`6px → 0`）保证渐入 / 渐出走同一条曲线，可独立单测。
6. **`MotionDirection` / `animated_enter_directional`（方向性入场原语，M-3 新增）**
   - `MotionDirection { Up, Forward, Backward }`：`Up` 轻量上浮 6px + 淡入（同级 Tab / 分类 / 设置子页切换）；`Forward` 自右侧 12px 推入 + 淡入（列表 → 详情钻取）；`Backward` 自左侧 12px 回退 + 淡入（详情 → 返回列表）。
   - `animated_enter_directional(id, direction, enabled, content)`：自然流式高度，适用于滚动内容区；水平位移用 `relative + left` 只改绘制偏移、不触发 Taffy 重排；`enabled == false`（`reduce_motion == true`）时零开销直接返回原元素。
   - 纯函数 `directional_offset(direction, delta)` 把方向语义编码为 `+12px → 0` / `-12px → 0` / `0`，可单测。

### 3.3 四大动效家族与使用规范（M-3）

| 动效家族 | 原语 | 时长 Token | 适用场景 | 关键约束 |
| :--- | :--- | :--- | :--- | :--- |
| **显隐（双向）** | `PresenceTransition` + `presence_opacity` / `presence_offset` | `DURATION_STANDARD`（面板 / 队列 / 弹层）、`DURATION_MICRO`（轻量提示） | 「市场源配置」面板、安装队列、弹层、可折叠说明区 | 打开即挂载；关闭必须渐出播完（`progress <= 0.001`）才卸载；途中点击从当前进度折返；播完立即停止重绘调度 |
| **层级钻取** | `MotionDirection::Forward` / `Backward` + `animated_enter_directional` | `DURATION_STANDARD` | 列表 → 详情（右推入）、详情 → 返回（左回退） | 只动 `opacity` 与 12px 水平偏移，不参与布局；方向必须由导航动作显式决定，不能按重绘猜 |
| **同级切换** | `animated_enter_flow` / `animated_enter` | `DURATION_STANDARD` | 标签页、分类筛选、设置子页、主路由卡片 | `ElementId` 必须由「目标键 + 切换代次」拼出，页面内普通重绘不重播 |
| **空间缩放** | `InterruptibleTransition` | `DURATION_SPATIAL` | 侧边栏展开 / 收起、折叠态顶栏衔接 | 插值「值」而非进度；连按从当前值折返；动画中间值不得回写配置 |

> 选型口诀：**出现 / 消失 → Presence；往里钻 → Forward；返回 → Backward；平级换页 → Up；空间骨架伸缩 → Interruptible。**

### 3.4 配置层改动（`crates/melody-core/src/appearance.rs`）

- 在 `AppearanceSettings` 中新增：
  ```rust
  /// 是否减弱界面动态效果（关闭过渡动画，改为即时切换）。
  pub reduce_motion: bool,
  ```
- 默认值 `false`；结构体已有 `#[serde(default)]`，旧版 `config.json` 缺少该字段时自动反序列化为 `false`，完全向后兼容。
- `AppearanceSettings::reset()` 自动恢复为 `false`。
- 在 `crates/melody-app/src/app_state.rs` 中提供 `reduce_motion(&self) -> bool` 与 `set_reduce_motion(&mut self, value: bool, cx: &mut Context<Self>)`（复用现有防抖落盘）。
- 在 `crates/melody-app/src/settings/appearance_page.rs` 中新增「减弱动态效果」开关行，即时生效。

### 3.5 Kettu 动效审计与 parity 原语对照（M2）

审计对象：`/tmp/kettu-ref/src/renderer/src/styles/affect/*.css`（重点 `shell.css`、`settings.css`、`panes.css`、`agent-picker.css`、`sidebar.css`、`sidebar-computers.css`、`new-session.css`）、`styles/theme.css` 的时长/缓动 token、`features/sidebar/sidebar-glide.ts` 与 `lib/glide-fill.ts`。Kettu 的重复循环动画（加载指示、呼吸光晕、波形等）按本项目红线 2 不移植；其余可复用的有限动效归纳为六类：

| 动效家族 | Kettu 参照 | Melody `motion.rs` 原语 | 时长 / 缓动 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| **淡入 + 上浮** | `.ui-as-rise`（8px / 420ms / `--stagger-frame-rise` 12ms）、`.kettu-settings__body`（4px / `--duration-slow` 220ms）、`kp-rise`（-4px）、`ui-as-cmd-in` | `animated_fade_slide(id, enabled, distance, content)` + `fade_slide_offset(distance, delta)` | `DURATION_RISE` 220ms / `ease_out_quint` | `relative + top` + `opacity`，只改绘制偏移；`RISE_OFFSET = 8.0`；现有 `animated_enter` 保留 160ms / 6px 的更轻节奏 |
| **缩放 / 按压** | `kettu-picker-pop`（0.88 → 1.04 → 1，`--duration-morph` 300ms）、`:active { scale: 0.9 }`、`ui-as-pop`（0.6 → 1） | `animated_press(key, pressed, enabled, base_size, content)`、`animated_scale_pop(id, enabled, base_size, content)`、`ScaleTransition`、`press_scale`、`pop_scale` | `DURATION_PRESS` 100ms / `DURATION_POP` 300ms | 本 GPUI 版本无通用 `transform: scale`，故通过小控件尺寸插值实现，建议只用于图标块；`ScaleTransition` 复用 `InterruptibleTransition` 保证快速连按无缝折返 |
| **列表错峰** | `.ui-as-rise` 的 `--i * 35ms`、`--stagger-frame-rise` 12ms、`bot-head.tsx` 的 `staggerChildren: 0.025` | `staggered_enter(prefix, generation, enabled, items)`、`animated_stagger_item(id, index, enabled, content)`、`stagger_delay(index)` | 前 8 项 `18ms` 步长 + `DURATION_MICRO` 100ms = 226ms ≤ 260ms | `with_animations` 的等待期 + 淡入两段有限动画；第 9 项起直接就位，总时长不随列表增长 |
| **滑行 / 共享填充** | `sidebar-glide.ts` + `lib/glide-fill.ts` + `.kettu-glide-fill`（transform/width/height/border-radius 180ms `--ease-out-expo`，opacity 160ms）、`kp-glide-*` 420ms、`kettu-peek-in`（-8px）、`kp-glide-overlay-in`（+16px） | `GlideTransition`、`GlideRect`、`glide_rect`、`glide_opacity`、`animated_glide(id, enabled, from_x, content)`、`glide_slide_offset`、`MotionDirection::Left/Right` | `DURATION_GLIDE` 180ms / `ease_out_expo` | `GlideTransition` 是可打断的四边几何 + 透明度状态机：指针滑向另一行时从当前采样几何折返；离开时只淡出 opacity、几何停在最后位置；播完即停帧 |
| **双向显隐** | `new-session.css` `.kettu-pickup`（`grid-template-rows: 1fr ↔ 0fr` + `opacity` + `visibility` 延迟）、弹层渐出 | `PresenceTransition` + `presence_opacity` / `presence_offset` + `animated_presence(progress, content)` | `DURATION_STANDARD` 160ms / `ease_out` | 打开即挂载、渐出播完（`<= PRESENCE_EPSILON`）再卸载；用透明度 + 6px 位移代替 CSS 高度折叠动画，避免每帧 Taffy 重排 |
| **方向性入场** | `kettu-peek-in`（自左 -8px）、`kp-glide-overlay-in`（自右 +16px）、`kettu-arrive-side`（自左 -14px） | `MotionDirection { Up, Forward, Backward, Left, Right }`、`animated_enter_directional`、`directional_offset` | `DURATION_STANDARD` 160ms / `ease_out_cubic` | `Forward` +12px、`Backward` -12px、`Left` -8px（`PEEK_OFFSET`）、`Right` +16px（`OVERLAY_OFFSET`）；水平位移用 `relative + left` |

**扩展时长与缓动 token**（同一 `motion.rs`）：`DURATION_XS` 120ms、`DURATION_FAST` 150ms、`DURATION_BASE` 180ms、`DURATION_FRAME_RISE` 200ms、`DURATION_LG` 260ms、`DURATION_THUMB` 280ms、`DURATION_OPEN` 320ms、`DURATION_PULSE_ATTENTION` 650ms、`DURATION_PULSE_REVEAL` 950ms；缓动 `ease_standard`、`ease_out_quart`、`ease_fold`、`ease_segment`、`ease_picker_glide`。

**补充 parity 原语**（同一审计来源，归入既有家族）：

| 动效家族 | Kettu 参照 | Melody `motion.rs` 原语 | 时长 / 缓动 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| **弹层 / 菜单** | `ui-as-popover`（`scale(0.96)` + `translateY(±4px)`） | `animated_popover(id, enabled, from_y, content)` + `popover_offset(from_y, delta)` | `DURATION_RISE` 220ms / `ease_out_quint` | GPUI 无通用缩放，用 `relative + top` 的 ±4px 落位 + 淡入近似；包装层不施加尺寸约束 |
| **有限脉冲** | `kettu-reveal-pulse`（950ms）、`kettu-composer-attention`（650ms） | `animated_attention_pulse(id, enabled, duration, content)` + `pulse_opacity(delta)` | `DURATION_PULSE_REVEAL` / `DURATION_PULSE_ATTENTION` | 只播一轮：`0 → 1 (18%) → 0.9 (42%) → 0`，播完停在 0 并停止调度；状态指示仍用静态样式 |
| **分组折叠** | `glideFold`（几何 320ms `--ease-fold`、内容 180ms） | `FoldTransition` + `fold_height(from, to, delta)` + `fold_content_opacity(opening, delta)` | `DURATION_OPEN` 320ms / `ease_fold` | 可打断高度状态机：展开时内容前 180ms 淡入、折叠时后 180ms 淡出；连点箭头从当前采样高度折返；`reduce_motion` 瞬切且 `is_running == false` |

**统一约束**：所有新原语只使用 `gpui` 原生 `AnimationExt` / `with_animations` 与 `gpui_kit::component::animation` 缓动函数，零新增 crate；动画均为 oneshot 有限时长，播完零重绘调度；`reduce_motion == true` 时包装函数直接返回原元素，状态机（`ScaleTransition` / `GlideTransition`）瞬间落位且 `is_running == false`；`ElementId` 统一经 `transition_id` 绑定「目标键 + 代次」，同一页面内普通重绘不重播。

## 4. 全界面动效落地规划（拆分为 2 张看板卡）

### Card M1：动效底座 + 壳层空间与页面过渡（优先落地）

| 模块 / 文件 | 改动内容 | 动效规格 |
| :--- | :--- | :--- |
| `crates/melody-core/src/appearance.rs` | 新增 `reduce_motion: bool` 字段与默认/兼容测试 | 配置开关 |
| `crates/melody-app/src/app_state.rs` | 暴露 `reduce_motion` 读写与持久化 | 状态透传 |
| `crates/melody-app/src/motion.rs` | **新建**：时长 Token、缓动曲线、`InterruptibleTransition`、`animated_enter`、`animated_fade` + 单元测试 | 动效底座 |
| `crates/melody-app/src/settings/appearance_page.rs` | 新增「减弱动态效果」开关 | 即时生效 |
| `crates/melody-app/src/shell/mod.rs` + `workspace_shell.rs` | 侧边栏展开/收起平滑插值宽度 `0 ↔ sidebar_width` + 内部内容透明度衔接 + 折叠态 38px 顶栏淡入；动画期禁止回写宽度；连按 `Cmd+B` 无缝反向 | `DURATION_SPATIAL` (210ms) |
| `crates/melody-app/src/shell/mod.rs` | 主卡片路由切换（资料空间/工作台/通知/主题预览/设置）与侧边栏模式切换（工作区 ↔ 设置）接入 `animated_enter`，用 `generation` 防误重播 | `DURATION_STANDARD` (160ms) |
| `crates/melody-app/src/settings/settings_view.rs` | 设置子页切换（常规/外观/通知/布局/关于/占位页）接入 `animated_enter`，用 `entry + generation` 防误重播 | `DURATION_STANDARD` (160ms) |

### Card M2：全界面微交互与反馈动效（M1 验收后跟进）

| 模块 / 文件 | 改动内容 | 动效规格 |
| :--- | :--- | :--- |
| `crates/melody-app/src/motion.rs` | 补充 `staggered_enter`（前 8 项错峰，18ms 步长）及单测 | 错峰原语 |
| `crates/melody-app/src/workspace/home_view.rs` | 胶囊分类筛选切换内容区过渡、列表 ↔ 网格视图模式切换过渡、列表行/网格卡片前 8 项轻量错峰入场、搜索空状态 `animated_fade` 浮现 | `DURATION_STANDARD` / `DURATION_MICRO` |
| `crates/melody-app/src/shell/sidebar.rs` | 设置侧栏搜索无结果空状态接入 `animated_fade` | `DURATION_MICRO` (100ms) |
| `crates/melody-app/src/settings/{about_page,notification_page,appearance_page}.rs` | 检查更新结果横幅、测试通知反馈提示、主题导入/导出提示接入 `animated_fade` | `DURATION_MICRO` (100ms) |

## 5. 验收标准

- **静态质量**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 全部零警告零失败；遵守 `unsafe_code = "forbid"`、`unwrap_used = "deny"`、`expect_used = "deny"`。
- **单元测试**：
  - `InterruptibleTransition` 覆盖：初始静止态、正向展开、反向收起、途中打断反向无缝衔接、超时自动收敛且 `is_running == false`、`reduce_motion == true` 瞬间到位。
  - `PresenceTransition` 覆盖：初始开 / 关静止态、打开 `0 → 1`、关闭保持挂载直到渐出播完、播完 `is_mounted == false` 且 `is_running == false`、途中反向无缝折返、重复目标不重播、`reduce_motion == true` 瞬切并立即卸载。
  - `MotionDirection` 覆盖：`Up` 无水平位移、`Forward` 从 `+12px` 推入归零、`Backward` 从 `-12px` 回退归零、`Left` -8px、`Right` +16px、越界输入夹紧。
  - Kettu parity 原语覆盖：新增时长与缓动 token、`fade_slide_offset`、`press_scale` / `ScaleTransition`、`pop_scale`、`stagger_delay` 预算、`glide_rect` / `glide_opacity` / `GlideTransition`（行间折返、淡出保几何、`reduce_motion` 瞬切）、`popover_offset`、`pulse_opacity` 有限一轮边界、`fold_height` / `fold_content_opacity` / `FoldTransition`（展开折叠、途中反向、`reduce_motion` 瞬切）。
  - `AppearanceSettings::reduce_motion` 覆盖：默认值、旧配置缺字段反序列化兼容、`reset()` 恢复。
- **行为回归**：
  - 连续快速按 `Cmd+B` 10 次后，侧边栏准确回到原宽度，配置文件 `sidebar_width` 未被中间值覆盖。
  - 开启「减弱动态效果」后，所有切换立即生效、无延迟。
  - 同一路由内输入搜索词或勾选列表项，主卡片不会误触重播入场动画。
- **性能基线**：复测 `./scripts/measure-macos-app.sh`，空闲 CPU 仍为 `0.0%`，`.app` 体积无明显膨胀。

## 6. 看板任务 Prompt（可直接复制使用）

### 看板卡 M1 Prompt

```markdown
体验架构（M1）：建立统一动效系统 motion.rs 并接入壳层空间与页面过渡动画

请严格按 `docs/08-MOTION-SYSTEM-SPEC.md` 的 Card M1 规范执行：

1. 在 `crates/melody-core/src/appearance.rs` 新增 `AppearanceSettings::reduce_motion: bool`（默认 `false`，兼容旧版缺少该字段的 `config.json`），在 `app_state.rs` 暴露读写，并在 `settings/appearance_page.rs` 新增「减弱动态效果」开关。
2. 新建 `crates/melody-app/src/motion.rs`（零新增外部依赖，基于 `gpui` 与 `gpui_component::animation`），实现统一时长 Token（`DURATION_MICRO` 100ms / `DURATION_STANDARD` 160ms / `DURATION_SPATIAL` 210ms）、纯函数可打断状态机 `InterruptibleTransition`、入场包装 `animated_enter` 与轻量淡入 `animated_fade`，并补齐完整单元测试。
3. 在 `shell/mod.rs` 与 `shell/workspace_shell.rs` 接入侧边栏展开/收起平滑插值（`0 <-> sidebar_width` + 内容透明度衔接 + 折叠态 38px 顶栏淡入）：动画期间禁止把中间宽度回写进 `AppState::set_sidebar_width`，连按 `Cmd+B` 能从当前进度无缝反向且最终宽度准确。
4. 为主路由切换（`shell/mod.rs`）、侧栏模式切换（工作区 ↔ 设置）以及设置子页切换（`settings/settings_view.rs`）接入 `animated_enter`，使用「目标键 + 切换代次」作 `ElementId`，确保页面内普通重绘不误触重播动画。
5. 遵守工作区 strict lints，跑通 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。
```

### 看板卡 M2 Prompt（待 M1 验收通过后再发）

```markdown
体验升级（M2）：全界面微交互与反馈动效接入 motion.rs

请在 M1 已落地的 `crates/melody-app/src/motion.rs` 基础上，严格按 `docs/08-MOTION-SYSTEM-SPEC.md` 的 Card M2 规范执行：

1. 在 `crates/melody-app/src/motion.rs` 补充 `staggered_enter`（仅前 8 项按 18ms 错峰入场，超过 8 项直接就位，尊重 `reduce_motion`）及单元测试。
2. 在 `crates/melody-app/src/workspace/home_view.rs` 接入：胶囊分类筛选切换内容区过渡、列表 ↔ 网格视图模式切换过渡、内容项前 8 项轻量错峰淡入、搜索空状态 `animated_fade` 浮现；注意搜索框打字和勾选复选框时不得反复重播整块列表入场动画。
3. 在 `shell/sidebar.rs`（设置搜索空状态）以及 `settings/{about_page,notification_page,appearance_page}.rs`（检查更新状态条、测试通知反馈、主题导入导出提示）统一接入 `animated_fade`。
4. 跑通 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`，并用 `./scripts/measure-macos-app.sh` 复测确认空闲 CPU 维持 0.0%。
```
