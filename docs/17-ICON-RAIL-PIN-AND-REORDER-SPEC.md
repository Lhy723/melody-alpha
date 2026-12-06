# PL-17 · Icon Rail 插件固定 / 溢出菜单 / 拖拽排序规范

> **定位**：Icon Rail 顶部从「按 `navigation.order` 机械罗列全部已启用插件」升级为**用户可管理的插件区**：固定 / 取消固定、`...` 溢出菜单、垂直拖拽自定义顺序。本规范固定 `PluginsSettings::rail_order` / `rail_unpinned` 的配置契约、Rail 的三态展示规则、菜单交互与拖拽排序细节。
>
> **状态**：已落地。动效原语见 [`08-MOTION-SYSTEM-SPEC.md`](08-MOTION-SYSTEM-SPEC.md) §3.3，插件系统母文档见 [`12-PLUGIN-SYSTEM-SPEC.md`](12-PLUGIN-SYSTEM-SPEC.md)，壳层视觉规范见 [`01-ARCHITECTURE-AND-DESIGN-SPEC.md`](01-ARCHITECTURE-AND-DESIGN-SPEC.md)。

## 1. 为什么要「固定 / 取消固定」

插件装多了以后，Icon Rail 会被所有已启用插件塞满：不常用的插件长期占位，常用的插件又排不到前面。`navigation.order` 是**插件清单声明**的默认权重，属于开发者视角；用户需要一个**自己的**视角：

- 不想在 Rail 上看到的插件 → **取消固定**，从 Rail 常驻区移除（插件仍然启用、仍可通过 `...` 菜单打开）；
- 常用的插件 → 保持在 Rail 上，并可**拖拽**调整上下顺序。

默认行为保持向后兼容：**已启用插件默认全部固定**，顺序沿用 `navigation.order` 与 id 字典序。

## 2. 配置模型

`AppConfig::plugins`（`melody_core::plugin::PluginsSettings`）新增两个字段，均带 `#[serde(default)]`：

| 字段 | 类型 | 语义 |
| --- | --- | --- |
| `rail_order` | `Vec<String>` | 用户自定义的插件展示顺序（插件 id 列表，前 → 后 = 上 → 下）。空表示「全部按 `navigation.order` + id」。 |
| `rail_unpinned` | `Vec<String>` | 从 Icon Rail 常驻区**取消固定**的插件 id 黑名单。空表示「全部已启用插件都固定」。 |

用**黑名单**（`rail_unpinned`）而不是白名单记录固定状态，原因：

1. 新安装 / 新启用的插件**默认出现在 Rail 上**，符合「装了就看得见」的直觉；
2. 旧版 `config.json` 没有这两个键时，`#[serde(default)]` 补齐空列表 → 行为与旧版本完全一致（全部固定、`navigation.order` 排序）；
3. 卸载清理只维护一份「例外名单」，不会因为历史插件 id 残留而让新插件意外消失。

### 2.1 纯函数与变更方法（`PluginsSettings`）

| 方法 | 契约 |
| --- | --- |
| `is_rail_pinned(&self, plugin_id) -> bool` | 不在 `rail_unpinned` 即 `true`。 |
| `set_rail_pinned(&mut self, plugin_id, pinned) -> Result<(), PluginError>` | 校验 `is_valid_plugin_id`；`pinned = true` 时从黑名单移除，`false` 时幂等加入。非法 id 返回 `InvalidPluginId`，不改配置。 |
| `move_rail_plugin(&mut self, ordered_enabled_ids, dragged_id, target_id, insert_after) -> bool` | 基于**当前有效已启用序列**重排：先移除 `dragged_id`，在 `target_id` 的前 / 后插入，整份序列写回 `rail_order`（去重、无缺失）。无效 id、拖到自己、目标不存在时返回 `false` 且不写配置；顺序未变化也返回 `false`。 |
| `sort_rail_plugins(&self, items, id_of, default_order_of) -> Vec<T>` | 先按 `rail_order` 中的位置排序；未在 `rail_order` 出现的条目按 `default_order_of`（即 `navigation.order`）再按 id 追加到末尾。稳定排序。 |
| `normalize()` | 对 `rail_order` / `rail_unpinned` 去重（保留首次出现）并过滤非法插件 id；`set_plugins_settings` 写入前统一调用。 |
| `forget_plugin(plugin_id)` | 卸载插件时同步从 `rail_order` 与 `rail_unpinned` 移除，返回是否删除了记录。 |

排序步骤示意（`sort_rail_plugins`）：

```text
1. 建 rail_order 名次表：{ "a": 0, "b": 1, ... }
2. 有条目名次的排前面，按名次升序
3. 没有名次的排后面：navigation.order 升序 → id 字典序
```

### 2.2 落盘链路

`AppState` 提供 `set_rail_plugin_pinned` / `move_rail_plugin` 两个操作，内部克隆 `PluginsSettings`、调用上述纯函数，再走既有的 `set_plugins_settings`（`normalize` + 防抖 + `.tmp + fsync + rename` 原子写）持久化到 `config.json`。`PluginCenter` 只是 UI 门面：切换固定 / 拖拽落位后转发给 `AppState` 并 `notify`，不存在第二条落盘路径。

### 2.3 卸载与生命周期一致性

- `PluginCenter::uninstall_plugin` 已经调用 `settings.forget_plugin(plugin_id)`，本规范要求它同时清理 `rail_order` / `rail_unpinned`；
- 配置被手工改坏（重复 id、非法 id、插件早已卸载）时，`normalize()` 在每次写入前兜底：去重、过滤非法 id，保证落盘稳定；
- `rail_order` 允许包含当前未启用的历史 id（用户先拖好顺序、后启用插件仍能命中名次）；排序时只对实际条目查名次，多余的 id 无害。

## 3. Icon Rail 三态展示规则

Rail 顶部（`flex_1` 区，自上而下）：

| 分区 | 内容 | 说明 |
| --- | --- | --- |
| ① 常驻固定区 | `is_rail_pinned == true` 的已启用插件 | 按 `sort_rail_plugins` 排序（`rail_order` → `navigation.order` → id）。 |
| ② `...` 触发按钮 | `IconName::Ellipsis`，圆形 ghost 按钮 | **只要存在至少 1 个已启用插件就渲染**；tooltip「管理侧栏插件」；菜单展开时选中高亮。 |
| ③ 临时激活区 | 24px 宽 1px 细分割线 + 当前激活但未固定的插件图标 | 仅当 `ShellRoute::Plugin(id)` 的插件**已启用且未固定**时显示；切走后自动收起。点击图标即回到该插件页。 |
| ④ 底部系统区 | 插件中心 / 设置 | 贴底固定，不属于插件排序区，不能被拖入。 |

要点：

- Rail 保持**单层毛玻璃**：不重绘不透明底色（`palette.rail_overlay_bg()` 不变）；
- 全部已启用插件都被取消固定时，顶部只剩 `...`（有激活的未固定插件时再加分割线与临时图标）；
- 没有已启用插件时，`...` 与插件区整个不渲染，Rail 只剩系统区。

## 4. `...` 浮层菜单

### 4.1 定位与视觉

| 项 | 值 |
| --- | --- |
| 弹出位置 | 紧贴 Icon Rail 右侧：`left = ICON_RAIL_WIDTH + 4px`（52 + 4），`top = TRAFFIC_LIGHT_SAFE_HEIGHT + 6px` |
| 宽度 | `236px`（`rail_menu::RAIL_MENU_WIDTH`） |
| 最大高度 | `420px`（`RAIL_MENU_MAX_HEIGHT`），超出后纵向滚动 |
| 圆角 | `12px` |
| 底色 | 主题 `popover`（surface） |
| 边框 | 1px `border` |
| 阴影 | 柔和投影（`theme.foreground` 低透明度，随明暗主题走） |
| 动效 | `motion::PresenceTransition` 双向显隐（渐入 + 轻微水平位移；渐出播完才卸载），`reduce_motion` 时瞬切、空闲 0 帧调度 |

### 4.2 列表与行

- 列出**全部已启用插件**，按 `sort_rail_plugins` 的用户顺序；
- 每行：左侧 `render_plugin_icon`（内置语义图标 + 包内自定义 `.svg` / `.png`）+ 插件展示名；右侧图钉按钮；
- 行高 34px，水平内边距 10px，圆角 8px，悬停底色 `theme.list_hover`。

### 4.3 图钉按钮

| 状态 | 展示 | 交互 |
| --- | --- | --- |
| 已固定 | 常驻显示**实心图钉**（`IconName::Pin`，`primary` 色，高亮） | tooltip「从侧栏取消固定」；点击取消固定 |
| 未固定 | 默认不显示；整行悬停时才浮现**淡色图钉**（`muted_foreground`） | tooltip「固定到侧栏」；点击固定 |

- 点图钉：只切换固定态并**即时持久化**，**不关闭菜单**（`stop_propagation`，不会连带触发行点击）；
- 行主体点击：打开该插件页并关闭菜单；
- 点击外部遮罩（整窗透明命中层，`occlude` 阻断背后交互）或按 `Esc` 关闭；
- 打开菜单时不抢占输入焦点。`Esc` 不走 gpui 的 `Escape` 动作（它只绑定在 `Input` 键上下文，菜单 / 弹窗不抢焦点、焦点停在壳层或插件页时该动作不会产生），而是由壳层根元素在**捕获阶段**用原始 key down（`on_rail_menu_key_down`）分层兜底：菜单展开时只关闭菜单且不 `stop_propagation`、不移动焦点（不关闭底层插件弹窗，也不抢走输入框的 `Esc` 语义）；菜单关闭且命令面板未打开时，若当前插件页存在最顶层打开的 `Modal`，则向其派发 `UiEvent::ModalClosed { id }` 并 `stop_propagation`（避免底层输入框同时收到 `Esc`，详见 [`18-PLUGIN-UI-V2-SPEC.md`](./18-PLUGIN-UI-V2-SPEC.md#412-modal)）；其余场景原样放行、不移动焦点。

## 5. 垂直拖拽排序

### 5.1 可拖拽范围

- 只有**常驻固定区**的插件图标可拖拽、可作为放置目标；
- 底部系统区（插件中心 / 设置）与临时激活区不可拖、不可作为目标；
- 拖拽载荷：

```rust
pub struct RailPluginDrag {
    pub plugin_id: String,
    pub label: String,
    pub icon_source: PluginIconSource,
}
```

### 5.2 交互细节

1. **拖拽开始**：在固定区图标上按住并移动，GPUI 原生 `on_drag` 生效；拖拽预览是一个轻量半透明胶囊（插件图标 + 文案），跟随光标；
2. **插入指示**：`on_drag_move` 命中某个槽位时，以槽位垂直中线判定「插入到上方 / 下方」；在目标槽位边缘画 **2px `palette.primary` 圆角插入指示线**（宽 20px）；移出槽位即清除；
3. **松手**：槽位 `on_drop` 调用 `move_rail_plugin(当前有效序列, dragged, target, insert_after)`，写回 `rail_order` 并原子落盘；拖到自己或无效目标时不产生任何写入；
4. **单击不受影响**：GPUI 的点击 / 拖拽按位移阈值区分，普通单击仍然灵敏切路由；
5. 拖拽只在按住左键时存在；未拖拽的普通重绘不渲染指示线（`cx.has_active_drag()` 门槛）。

### 5.3 边界行为

- 拖到列表首位之上 → 插到最前；
- 拖到末位之下 → 插到最后；
- 拖到自己 → `can_drop` 拒绝，无指示线、无写入；
- 拖到系统区 / 主卡片 → 不产生 drop 目标，松手即取消。

## 6. 工程约束与验收

- 生产代码零 `unwrap()` / `expect()` / `unsafe`（workspace lint 强制）；
- 零硬编码色值：`rail_menu.rs` 已纳入 `renderer_has_no_hard_coded_colors` 守卫（与 `renderer.rs` / `hub.rs` 等同一套规则），颜色全部来自 `cx.theme()` / `ShellPalette`；
- 文案与 tooltip 全中文；
- 动效尊重 `reduce_motion`，播完即停（空闲 0% CPU）；
- 单元测试：
  - `melody-core`：`rail_order` / `rail_unpinned` 默认兼容反序列化、`sort_rail_plugins` 顺序合并、`set_rail_pinned`、`move_rail_plugin`（上移 / 下移 / 边界 / 无效 id）、`forget_plugin` 清理；
  - `melody-app`：Rail 固定列表 + 临时激活未固定插件的分区纯函数（`rail_plugin_sections`）测试。
