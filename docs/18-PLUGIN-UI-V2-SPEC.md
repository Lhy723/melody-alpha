# PL-18 · 插件 UI 与动效协议 V2 规范

> **定位**：在 `ABI_VERSION = 1` **不变**的前提下，为插件声明式 UI 补齐三块能力：通用布局原语（主轴分布 / 换行 / 网格 / 可点击容器）、gpui-kit 业务组件（表单、数据展示、反馈、浮层）、声明式动效（进离场过渡与双向显隐）。插件仍然只描述「结构 + 语义 + 事件 id」，渲染、主题、动效全部由宿主负责。
>
> **状态**：规范定稿，对应实现见 `crates/melody-plugin-api` / `crates/melody-plugin-sdk` 的 V2 提交；渲染层按本规范接入。插件系统母文档见 [`12-PLUGIN-SYSTEM-SPEC.md`](12-PLUGIN-SYSTEM-SPEC.md)，渲染视觉规范见 [`14-PLUGIN-UI-POLISH-SPEC.md`](14-PLUGIN-UI-POLISH-SPEC.md)，动效原语见 [`08-MOTION-SYSTEM-SPEC.md`](08-MOTION-SYSTEM-SPEC.md) §3.3，开发者上手文档见 [`PLUGIN-DEVELOPER-GUIDE.md`](PLUGIN-DEVELOPER-GUIDE.md) 第 5 章。

## 1. 背景与目标

V1 的 `ViewNode` 只能表达「纵向 / 横向堆叠 + 一组基础控件」。插件作者为了做出一个像样的页面，普遍在重复拼装同样的结构：

- 想「左标题、右按钮」只能靠 `HStack` + 空 `Text` 撑开，没有主轴分布；
- 想「两列 / 三列卡片」只能嵌套多层 `HStack`，换行要手动切分数组；
- 想「整块可点击的卡片」只能塞一个占满宽度的 `Button`，点哪里都是按钮样式；
- 想「设置表单」缺 `Checkbox` / `Select` / `Slider`，想「数据页」缺 `Table` / `Pagination`，想「删除确认」缺 `Modal`；
- 想「提示条渐入渐出」只能整页重渲染，没有节点级动效。

V2 的目标就是把这些**高频、可复用、与主题强相关**的模式收进协议，同时守住三条底线：

1. **不加 ABI 版本**：仍然是 `ABI_VERSION = 1`，V2 是同一 ABI 内的纯扩展；
2. **不破坏旧插件**：旧 `.wasm` 不重新编译、不重新打包，节点语义与交互行为不变；唯一有意的视觉偏差是按钮默认高度（V1 固定 24px → V2 默认 32px，见 §3.1）；
3. **不给插件线程 / 定时器**：一切动效由宿主驱动，插件侧保持「纯函数式 render + dispatch」。

## 2. 向后兼容原则

| 原则 | 落地方式 |
| --- | --- |
| 旧插件零改动 | 所有 V1 节点语义、事件、校验规则不变；旧 `.wasm` 直接加载，渲染路径与 V1 一致（按钮默认高度按 §3.1 对齐宿主，属唯一有意差异）。 |
| 只增字段，不改必填 | `VStack` / `HStack` / `Button` 等既有变体新增的字段全部 `#[serde(default)]`；旧 JSON 缺字段时落到 V1 语义的默认值（`Button.size` 的例外见 §3.1）。 |
| 只增变体，不改旧变体 | `Spacer` / `Grid` / `Box` / 业务组件 / `Transition` / `Presence` 都是新增 `ViewNode` 变体，不改变既有变体的 serde 标签。 |
| 协议版本不动 | `PROTOCOL_VERSION` 仍为 `1`、`ABI_VERSION` 仍为 `1`；V2 不要求插件重新编译，也不改变宿主 ↔ 插件的 FFI 信封。 |
| 新宿主兼容旧插件 | 新宿主必须能加载任意 V1 插件；V2 节点只在插件主动提交时才会出现。 |
| 旧宿主不保证兼容新插件 | 反向兼容不在承诺范围内：使用 V2 节点的插件应在 `plugin.toml` 里用 `min_host_version` 声明最低宿主版本，旧宿主看到未知节点时应整体拒绝并展示错误，而不是部分渲染。 |

> V2 唯一收紧的边界：`Button` 的 `label` 与 `icon` 不能同时为空（V1 的 `label` 虽是必填字段，但允许空串）。正常带文案的旧按钮不受影响；空文案且无图标的按钮本身也没有可点击内容。

默认值对齐表（旧 JSON → 新宿主的行为）：

| 节点 / 字段 | 旧 JSON 缺失时 | 等价 V1 行为 |
| --- | --- | --- |
| `VStack.justify` / `HStack.justify` | `StackJustify::Start` | 从起始端紧凑排列 |
| `HStack.wrap` | `false` | 单行、不换行 |
| `Button.label` | 空串（纯图标按钮；`label` 与 `icon` 不能同时为空） | V1 的 `label` 是必填字段（正常插件都会带文案） |
| `Button.icon` / `tooltip` | `None` | 纯文字按钮 |
| `Button.loading` | `false` | 可点击 |
| `Button.size` | `ControlSize::Md`（32px） | V1 没有尺寸字段、按钮固定 24px；V2 默认 32px 是有意的视觉对齐（见 §3.1），旧插件按钮会变高 8px |
| `Presence.visible` | `false` | 未显式声明时不显示 |

## 3. 通用布局与样式原语

### 3.1 新增枚举

**`StackJustify`**：堆叠容器**主轴**方向的分布方式。

| 变体 | 语义 | 对应 flex 行为 |
| --- | --- | --- |
| `Start` | 起始端紧凑排列（默认） | `justify_start` |
| `Center` | 居中 | `justify_center` |
| `End` | 末尾对齐 | `justify_end` |
| `Between` | 两端对齐、中间均分 | `justify_between` |

`VStack` 的主轴是纵向，`HStack` 的主轴是横向；`Grid` 不使用 `StackJustify`（网格按列均分）。

**`RadiusToken`**：圆角刻度，宿主映射到当前平台的设计系统。

| 变体 | 半径 | 典型用途 |
| --- | --- | --- |
| `None` | 0 | 分割区块、直角容器 |
| `Sm` | 6px | 标签、输入框、Skeleton |
| `Md` | 10px（默认） | 按钮、卡片、列表项 |
| `Lg` | 16px | 面板、弹窗 |
| `Full` | 高度的一半（胶囊） | 头像、胶囊标签、圆形图标按钮 |

**`ControlSize`**：控件尺寸刻度。协议层提供**实际渲染高度**，渲染层按同一刻度联动水平内边距与字号。三个档位的数值来自宿主 `gpui-kit` 按钮的实测高度：

| 变体 | 高度 | 渲染映射 | 说明 |
| --- | --- | --- | --- |
| `Sm` | 24px | `Size::Small`（`h_6`） | 工具条、表格行内操作 |
| `Md` | 32px（默认） | `Size::Medium`（`h_8`） | 常规按钮、与宿主插件市场按钮对齐 |
| `Lg` | 32px | `Size::Large`（`h_8`，仅水平内边距更大） | 表单主操作、空状态引导 |

> `Lg` 与 `Md` 同高：`gpui-kit` 的 `Large` 按钮只把水平内边距从 `px_2p5` 增到 `px_3`，并不加高。协议层如实反映（`ControlSize::height()` 返回 32），不再虚构 40px。
>
> **兼容性影响（有意为之）**：V1 插件按钮固定为 24px（`Button::small()`），V2 默认 `Md` = 32px，是为了和宿主插件市场的按钮视觉对齐。因此已有插件不传 `size` 时按钮会变高 8px；与同为 24px 的 `Input` 放在同一行时不再齐平，需要齐平的插件显式传 `size: "sm"`。
>
> `ControlSize::height()` 与渲染层映射由测试守卫（`control_size_height_matches_button_render` 逐项对齐，见 `melody-app/src/plugins/renderer.rs`）。

三个枚举的 serde 均为 `snake_case`（如 `"between"` / `"full"` / `"md"`），与既有 `Spacing` / `StackAlign` 保持一致。

### 3.2 `VStack` / `HStack` 扩展

```rust
ViewNode::VStack {
    gap: Spacing,
    align: StackAlign,
    justify: StackJustify,   // V2 新增，#[serde(default)]
    children: Vec<ViewNode>,
}

ViewNode::HStack {
    gap: Spacing,
    align: StackAlign,
    justify: StackJustify,   // V2 新增，#[serde(default)]
    wrap: bool,              // V2 新增，#[serde(default)]
    children: Vec<ViewNode>,
}
```

- `justify` 只影响主轴；交叉轴继续由 `align` 控制，两者互不干扰；
- `wrap = true` 只对 `HStack` 生效：子节点按行排布，放不下时换行，行间距等于 `gap`；`VStack` 没有 `wrap` 字段；
- 旧的 `align` / `gap` / `children` 行为完全不变；`wrap = false` 时渲染路径与 V1 等价。

### 3.3 `ViewNode::Spacer`

```rust
ViewNode::Spacer
```

无字段的弹性占位节点：

- 在 `VStack` 里吃掉纵向剩余空间，在 `HStack` 里吃掉横向剩余空间；
- 在 `Grid` 里占据一个普通单元格（用于补齐最后一行）；
- 在 `Card` / `Scroll` / `Box` 等单子节点容器里等价于空节点（宿主忽略，不报错）；
- 不会产生事件，不参与 id 校验。

典型用法：`HStack [标题, Spacer, 主按钮]`，替代 V1 里「塞一个空 `Text` 撑开」的写法。

### 3.4 `ViewNode::Grid`

```rust
ViewNode::Grid {
    columns: u8,             // 1..=6
    gap: Spacing,            // 行 / 列间距共用
    children: Vec<ViewNode>, // ≤120 个
}
```

- **等宽列**：可用宽度按 `columns` 均分，子节点按**行优先**顺序填入（第 1 行 1..=columns，第 2 行继续）；
- `children` 为空合法，渲染为空网格（零高度）；
- `columns` 超出 `1..=6`、或 `children` 超过 `MAX_GRID_CHILDREN = 120` 时，整棵视图校验失败；
- 单元格内的子节点自己决定高度；同一行的高度由最高单元格决定，其余单元格顶部对齐（可再用 `VStack` / `Box` 自己撑满）；
- `gap` 复用 `Spacing` 刻度，行列一致，不支持行列不同间距。

### 3.5 `ViewNode::Box`

```rust
ViewNode::Box {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<String>,                // clickable = true 时必填
    #[serde(default)]
    padding: Spacing,                  // 默认 None（0）
    #[serde(default)]
    radius: RadiusToken,               // 默认 Md（10px）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    background: Option<ColorToken>,    // 默认透明
    #[serde(default, skip_serializing_if = "Option::is_none")]
    border: Option<ColorToken>,        // 默认无边框；有值时 1px
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_width: Option<f32>,            // 默认不限制，(0, 4096]
    #[serde(default)]
    clickable: bool,                   // 默认 false
    child: Box<ViewNode>,
}
```

- `Box` 是**纯样式容器**：不参与 flex 分配策略，宽度默认由父容器决定；
- `max_width` 用于限制阅读宽度 / 表单宽度，数值必须是有限正数且 ≤ `MAX_LAYOUT_DIMENSION = 4096`；
- `background` / `border` 只接受语义 `ColorToken`，协议层依旧没有 Hex；
- `clickable = true` 时：`id` 必填、符合节点 id 规则、在整棵树内唯一；宿主给子内容包一层可点击命中区（悬停高亮用 `theme.list_hover` 一类的语义底色），点击发 `UiEvent::BoxClick { id }`；
- `clickable = false` 时 `id` 可省略；**一旦提供 `id`，即使不可点击也参与全局唯一性校验**（避免同一棵树里出现两个同名的可点击容器时行为不确定）；
- `Box` 可以嵌套；点击事件只由**最内层** clickable `Box` 产生（子节点自己的按钮 / 链接优先，宿主不冒泡穿透）。

## 4. gpui-kit 业务组件

V2 新增 11 个业务组件变体（另扩展既有 `Button`），渲染统一走宿主 `renderer.rs` 的 gpui-kit 版式：控件高度、圆角、字号、悬停 / 选中态都与壳层设置页一致。所有组件只接受语义 Token，不允许硬编码颜色。

组件与事件总览：

| 组件 | 用途 | 事件 |
| --- | --- | --- |
| `Button`（扩展） | 图标 / tooltip / loading / 尺寸 / 纯图标 | `ButtonClick` |
| `Checkbox` | 复选设置项 | `CheckboxChanged` |
| `Select` | 下拉单选 | `SelectChanged` |
| `Slider` | 数值滑杆 | `SliderChanged` |
| `Breadcrumb` | 路径导航 | `BreadcrumbClick` |
| `Alert` | 静态提示条 | 无 |
| `Avatar` | 首字母头像 | 无 |
| `Skeleton` | 加载占位 | 无 |
| `Table` | 只读数据表 | 无 |
| `Accordion` | 折叠面板 | `AccordionToggled` |
| `Pagination` | 页码 | `PageChanged` |
| `Modal` | 模态浮层 | `ModalClosed`（+ 内部节点自身事件） |

> 所有带 `id` 的组件，`id` 都遵循节点 id 规则（非空、≤128 字节、ASCII 字母数字与 `-` `_` `.` `:`），并在**整棵视图树**内唯一（侧栏与主内容区共享同一 id 空间）。组件内部的 item id 只要求**组件内唯一**（与既有 `Tabs` / `List` / `Tree` 一致）。

### 4.1 `Button` 扩展

```rust
ViewNode::Button {
    id: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    style: ButtonStyle,          // Secondary | Primary | Ghost | Danger
    #[serde(default)]
    disabled: bool,
    #[serde(default)]
    icon: Option<String>,        // V2：语义图标名
    #[serde(default)]
    tooltip: Option<String>,     // V2
    #[serde(default)]
    loading: bool,               // V2
    #[serde(default)]
    size: ControlSize,           // V2，默认 Md
}
```

| 字段 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `id` | `String` | — | 事件 id；必填、合法、全局唯一 |
| `label` | `String` | 空串 | 文案；≤256 字符。V2 起可为空（纯图标模式） |
| `style` | `ButtonStyle` | `Secondary` | 主 / 次 / 幽灵 / 危险 |
| `disabled` | `bool` | `false` | 禁用时不发事件 |
| `icon` | `Option<String>` | `None` | 语义图标名，规则同 `Icon.name`（小写字母 / 数字 / `-`，≤64） |
| `tooltip` | `Option<String>` | `None` | 悬停提示，≤256 字符；纯图标按钮建议提供 |
| `loading` | `bool` | `false` | 显示 spinner 并禁用点击；`label` 保留占位、不抖动 |
| `size` | `ControlSize` | `Md` | `Sm` 24px / `Md` 32px / `Lg` 32px（仅内边距更大）；纯图标模式按高度取正方形 |

布局规则：

- `icon` 与 `label` 同时存在 → 左图标右文字，间距 8px；
- `label` 为空且 `icon` 存在 → **纯图标模式**：正方形按钮（边长 = 高度），图标居中；
- `label` 与 `icon` 不能同时为空（`check_text` 之外单独校验，`label.trim().is_empty()` 视为空）；
- 纯图标模式不强制 `tooltip`（协议不替插件决定可访问名称），但 SDK 的 `ui::icon_button` 注释与开发手册都建议由插件补上；
- `loading = true` 时点击不产生 `ButtonClick`，视觉上显示 16px spinner。

**事件**：`UiEvent::ButtonClick { id }`。

### 4.2 `Checkbox`

```rust
ViewNode::Checkbox {
    id: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    checked: bool,
    #[serde(default)]
    disabled: bool,
}
```

| 字段 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `id` | `String` | — | 事件 id；必填、合法、全局唯一 |
| `label` | `String` | 空串 | 文案，≤256 字符 |
| `checked` | `bool` | `false` | 当前勾选态 |
| `disabled` | `bool` | `false` | 禁用时不发事件 |

布局：左侧 16px 勾选框（选中 `primary` 填充 + 对勾）、右侧 label，整行可点击。

**事件**：`UiEvent::CheckboxChanged { id, checked: bool }`，`checked` 为切换后的状态。

### 4.3 `Select`

```rust
ViewNode::Select {
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    placeholder: Option<String>,
    #[serde(default)]
    options: Vec<SelectOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    selected: Option<String>,
    #[serde(default)]
    disabled: bool,
}

pub struct SelectOption {
    pub value: String,
    pub label: String,
}
```

| 字段 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `id` | `String` | — | 事件 id；必填、合法、全局唯一 |
| `label` | `Option<String>` | `None` | 上方标签，≤256 字符 |
| `placeholder` | `Option<String>` | `None` | 未选中时的占位文案，≤256 字符 |
| `options` | `Vec<SelectOption>` | 空 | **1..=64 项**；`option.value` 非空、≤256 字符、组件内唯一；`option.label` ≤256 字符 |
| `selected` | `Option<String>` | `None` | 当前选中项 **value**；若为 `Some` 必须命中某个 `option.value` |
| `disabled` | `bool` | `false` | 整项禁用 |

布局：默认保持 `w_full()`（带 `label` 的表单或在 `VStack` 内铺满可用宽度）；当作为 `HStack` 直接子节点且省略 `label`（`label: None`）时，宿主采用紧凑工具栏宽度（`108px..=220px`、`flex_shrink_0`，见 `SELECT_COMPACT_MIN_WIDTH` / `SELECT_COMPACT_MAX_WIDTH`），支持多个筛选器同行并排而不各占整行。

交互：点击展开宿主原生下拉浮层（`popover` 底、圆角、阴影与 Icon Rail `...` 菜单同一套视觉）；点外部 / `Esc` 关闭；选择后回传事件并关闭。

**事件**：`UiEvent::SelectChanged { id, value: String }`，`value` 为选中项的 `SelectOption.value`。

### 4.4 `Slider`

```rust
ViewNode::Slider {
    id: String,
    #[serde(default)]
    label: String,
    value: f32,
    min: f32,
    max: f32,
    step: f32,
}
```

| 字段 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `id` | `String` | — | 事件 id；必填、合法、全局唯一 |
| `label` | `String` | 空串 | 上方标签，≤256 字符 |
| `value` | `f32` | — | 当前值（必填），必须落在 `[min, max]` |
| `min` / `max` | `f32` | — | 必填；必须有限且 `min < max` |
| `step` | `f32` | — | 必填；必须有限且 `> 0` |

布局：左侧标签（可为空）+ 右侧当前值（按 `step` 推导小数位），下方 4px 轨道 + 14px 圆形滑块（`primary`）。

**事件**：`UiEvent::SliderChanged { id, value: f32 }`，数值已按 `step` 对齐并夹在 `[min, max]` 内。宿主负责节流，避免拖动期间以帧率级频率重建整棵树（具体回传节奏由渲染层实现，协议只规定事件形状）。

### 4.5 `Breadcrumb`

```rust
ViewNode::Breadcrumb {
    id: String,
    #[serde(default)]
    items: Vec<BreadcrumbItem>,
}

pub struct BreadcrumbItem {
    pub id: String,
    pub label: String,
}
```

| 字段 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `id` | `String` | — | 事件 id；必填、合法、全局唯一 |
| `items` | `Vec<BreadcrumbItem>` | 空 | **1..=16 段**；`item.id` 组件内唯一且合法，`label` ≤128 字符 |

规则：**最后一段是当前页**，不可点击；其余段可点击，段间用 `ChevronRight` 图标分隔。超出可用宽度时从**头部**省略，保留最后两段（`…` 作为不可点击的省略段）。

**事件**：`UiEvent::BreadcrumbClick { id, item_id: String }`，只在点击非末段时触发。

### 4.6 `Alert`

```rust
ViewNode::Alert {
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(default = "default_primary_token")]
    tone: ColorToken,
}
```

| 字段 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `title` | `String` | — | 标题，≤256 字符 |
| `description` | `Option<String>` | `None` | 说明，≤16 K 字符 |
| `tone` | `ColorToken` | `Primary` | 决定图标与左侧强调色；推荐 `Primary`（信息）/ `Success` / `Warning` / `Danger` |

视觉：`tone` 色 8% 透明底 + 1px `tone` 30% 描边 + 左侧 `tone` 图标；圆角 `Lg`。**静态节点，无 id、不可关闭、不发事件**；需要「可关闭提示条」时由插件自己维护一个 `Presence` + 关闭按钮。

### 4.7 `Avatar`

```rust
ViewNode::Avatar {
    name: String,
    #[serde(default = "default_avatar_size")]
    size: f32,
}
```

| 字段 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `name` | `String` | — | 用于取首字母 / 首字；≤128 字符 |
| `size` | `f32` | `32.0` | 直径，必须有限且 `0 < size ≤ 128` |

显示规则：拉丁文取首字母大写，中文取第一个字；圆形（等价 `RadiusToken::Full`），底色取 `primary`、文字用 `surface` 反白。纯展示节点，无事件。

### 4.8 `Skeleton`

```rust
ViewNode::Skeleton {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    width: Option<f32>,
    height: f32,
    #[serde(default)]
    radius: RadiusToken,
}
```

| 字段 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `width` | `Option<f32>` | `None` | `None` = 撑满可用宽度；`Some` 时必须有限且 `0 < width ≤ 4096` |
| `height` | `f32` | — | 必填；必须有限且 `0 < height ≤ 4096` |
| `radius` | `RadiusToken` | `Md` | 推荐 `Sm`；头像占位可用 `Full` |

视觉：`foreground` 8% 底、呼吸式透明度动画。动效由宿主统一驱动，`reduce_motion` 时静止。纯展示节点，无事件。

### 4.9 `Table`

```rust
ViewNode::Table {
    #[serde(default)]
    headers: Vec<String>,
    #[serde(default)]
    rows: Vec<Vec<String>>,
}
```

| 字段 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `headers` | `Vec<String>` | 空 | **1..=12 列**；每列表头 ≤256 字符 |
| `rows` | `Vec<Vec<String>>` | 空 | **≤200 行**；每行 `len()` 必须等于 `headers.len()`；单元格 ≤4096 字符 |

渲染：表头 `muted` 小字号、底部 1px `border`；数据行隔行淡底。**只读数据表，无 id、无行选中、不发事件**；需要「点击行进入详情」时，用 `List` 或在单元格内放 `Button` / 可点击 `Box`。

### 4.10 `Accordion`

```rust
ViewNode::Accordion {
    id: String,
    #[serde(default)]
    items: Vec<AccordionItem>,
}

pub struct AccordionItem {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub expanded: bool,
    pub content: Box<ViewNode>,
}
```

| 字段 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `id` | `String` | — | 事件 id；必填、合法、全局唯一 |
| `items` | `Vec<AccordionItem>` | 空 | **1..=24 项**；`item.id` 组件内唯一且合法；`title` ≤256 字符；`content` 正常参与整树校验 |
| `item.expanded` | `bool` | `false` | 该条目的展开态（展开状态由插件在事件后回写） |

交互：点击标题行切换展开；标题左侧 `ChevronRight`（展开时旋转 90°）。展开 / 收起动效由宿主内建的过渡驱动，`reduce_motion` 时瞬切。

**事件**：`UiEvent::AccordionToggled { id, item_id: String, expanded: bool }`，`expanded` 为该 item 切换后的状态。

### 4.11 `Pagination`

```rust
ViewNode::Pagination {
    id: String,
    page: u32,
    page_count: u32,
}
```

| 字段 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `id` | `String` | — | 事件 id；必填、合法、全局唯一 |
| `page` | `u32` | — | 当前页（**1 起**，必填），必须 `1..=page_count` |
| `page_count` | `u32` | — | 总页数（必填），必须 `1..=100000` |

渲染：上一页 / 下一页箭头 + 页码按钮；页数 ≤7 全展示，>7 用折叠规则，当前页 `primary` 实底。第一页禁用「上一页」，最后一页禁用「下一页」。

**事件**：`UiEvent::PageChanged { id, page: u32 }`，`page` 已夹在 `1..=page_count` 内。

### 4.12 `Modal`

```rust
ViewNode::Modal {
    id: String,
    #[serde(default)]
    open: bool,
    title: String,
    child: Box<ViewNode>,
}
```

| 字段 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `id` | `String` | — | 浮层 id；必填、合法、全局唯一（也用于 `ModalClosed`） |
| `open` | `bool` | `false` | 是否展示；`false` 时宿主不渲染内容，但 `child` 仍参与整树校验 |
| `title` | `String` | — | 标题，≤256 字符 |
| `child` | `Box<ViewNode>` | — | 弹窗内容；内部按钮照常发自己的事件 |

视觉：全窗遮罩 + 居中卡片（`popover` 底、`Lg` 圆角、1px `border`、柔和阴影），标题 + 关闭按钮；遮罩使用 `occlude` 阻断底层交互。动效按宿主统一过渡处理，`reduce_motion` 时瞬切。

同帧单弹窗不变量与 `Esc` 优先序：

- **同帧单弹窗渲染**：整棵视图树（跨 `Page.sidebar` 与 `Page.content` 通过 `pin_topmost_modal` / `topmost_open_modal` 统一选定）每帧最多挂载一个 `Modal`，即深度优先（DFS）最后一个可见且 `open: true` 的 `Modal`，其余同帧打开的 `Modal` 压制不挂载（避免多层遮罩互压导致页面点不动）。由于 DFS 遍历先走 `Page.sidebar` 再走 `Page.content`，同一帧内 `Page.content` 中打开的 `Modal` 会优先于并压制 `Page.sidebar` 中的 `Modal`，插件应避免在两区同时挂载弹窗；
- **可见子树与嵌套边界**：嵌套的 `open: true` `Modal` 停在最外层（不继续下钻，避免父弹窗被压制后内层无处挂载）；关闭的父 `Modal`（`open: false`）、不可见 `Presence`（`visible: false`）及收起的 `Accordion` 条目（`expanded: false`）内的弹窗不参与选择；
- **壳层 `Esc` 优先序**：壳层在捕获阶段处理原始 `escape` 按键——优先关闭 Icon Rail `...` 菜单（菜单展开时不关闭弹窗），命令面板可见时不介入，否则向当前插件页最顶层 `Modal`（与渲染层共用 `topmost_open_modal`）派发 `UiEvent::ModalClosed { id }` 并调用 `cx.stop_propagation()`，避免底层输入框同时收到 `Esc`。

**事件**：`UiEvent::ModalClosed { id }`，用户点遮罩 / 关闭按钮 / 按 `Esc` 时触发；`open` 由插件自己维护（收到事件后把 `open` 置 `false` 并重新渲染）。

## 5. 声明式动效与宿主桥接

### 5.1 `TransitionKind` 与 `ViewNode::Transition`

```rust
pub enum TransitionKind {
    Fade,       // 原地淡入淡出（默认）
    Up,         // 上浮进入（同级内容替换）
    Forward,    // 向右推入（进入更深一层）
    Backward,   // 向左回退（返回上一层）
}

ViewNode::Transition {
    key: String,
    #[serde(default)]
    kind: TransitionKind,
    child: Box<ViewNode>,
}
```

| 字段 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `key` | `String` | — | 内容身份键：非空、≤128 字节、字符规则同节点 id；**只校验格式，不要求全局唯一** |
| `kind` | `TransitionKind` | `Fade` | 过渡方向语义，映射见 5.3 |
| `child` | `Box<ViewNode>` | — | 被过渡包裹的子树 |

语义：宿主把 `Transition` 当作「同一位置的一个槽位」；`key` 变化 = 换了一份内容 → 在新内容上重放一次**进入**动效。`key` 不变时完全不参与动效（零开销）。同一个 `key` 允许在树的多个位置复用（比如两个列表都用 `"empty"`），因为它不参与事件路由，只表达「这一槽位当前是哪一帧」。

典型用法：

- 分页列表：`key = format!("page-{}", self.page)`；
- 详情钻取：`key = self.selected_id.clone()`，`kind = Forward`；返回时 `kind = Backward`；
- 空态 ↔ 内容切换：`key = if items.is_empty() { "empty" } else { "list" }`。

`Transition` 只负责**进入**方向；成对的出现 / 消失请用 `Presence`（5.2），或由外层 `Presence` 包住 `Transition`。

### 5.2 `ViewNode::Presence`

```rust
ViewNode::Presence {
    id: String,
    #[serde(default)]
    visible: bool,   // 默认 false
    child: Box<ViewNode>,
}
```

| 字段 | 类型 | 默认 | 说明 |
| --- | --- | --- | --- |
| `id` | `String` | — | 显隐状态机的缓存键；必填、合法、**全局唯一** |
| `visible` | `bool` | `false` | 目标可见性；`false` 触发退场 |
| `child` | `Box<ViewNode>` | — | 被包裹的子树；退场播放期间仍然挂载 |

语义（双向显隐）：

- `visible = true`：若当前未挂载，则以淡入 + 轻微上浮挂载；
- `visible = false`：不立即卸载，先播放反向动画；播放完成后宿主**自动卸载**子树；
- 退场途中折返（`false → true`）：从当前采样进度继续向 1.0 播放，不闪烁、不重置；
- 整个生命周期由宿主 `motion::PresenceTransition` 驱动，插件只翻转 `visible`。

### 5.3 与宿主 `motion.rs` 的桥接

| 插件协议 | 宿主实现 | 说明 |
| --- | --- | --- |
| `TransitionKind::Fade` | 透明度 0→1 | 不位移 |
| `TransitionKind::Up` | `motion::MotionDirection::Up` + 淡入 | 上浮 6px |
| `TransitionKind::Forward` | `motion::MotionDirection::Forward` + 淡入 | 从右 +12px 推入 |
| `TransitionKind::Backward` | `motion::MotionDirection::Backward` + 淡入 | 从左 -12px 推入 |
| `ViewNode::Presence` | `motion::PresenceTransition` | 双向 0.0↔1.0 状态机，退场播完自动卸载 |

缓存与生命周期：

- 宿主按 `(plugin_id, node_id)` 维护 `PresenceTransition` 实例；`node_id` 即 `Presence.id`；
- `Transition` 按「树内路径 + `key`」识别槽位，只记录上一帧的 `key`，用于判断是否变化；
- 插件**停用 / 卸载 / 热重载**时，清空该 `plugin_id` 名下的全部动效缓存，避免跨代状态泄漏；
- 节点从树中消失（且不是 `Presence` 的退场挂载）时，当帧回收对应缓存；
- `Presence.id` 全局唯一是缓存正确性的前提，重复 id 会让整棵视图校验失败。

性能红线：

- 插件侧**零线程、零定时器**：动效完全由宿主帧循环驱动；
- 只在有运行中的过渡时请求下一帧（`is_running()` 为 `true` 才 `cx.notify()`）；全部播完立即停帧，**空闲 0% CPU**；
- 动效不改布局：位移一律走 `relative` + `left` / `top`，不触发重排。

`reduce_motion`：

- 读取 `AppearanceSettings::reduce_motion`（系统「减弱动态效果」或应用内开关）；
- 开启时 `Presence` 直接挂载 / 卸载（无动画），`Transition` 直接返回原元素（不包动效层）；
- 不请求任何动画帧，行为与 V1 完全一致；
- 插件无需感知该开关，也不能覆盖它。

## 6. 协议安全上限与校验规则

### 6.1 既有上限（V1 已生效，V2 不变）

以下数值来自 `crates/melody-plugin-api/src/view.rs` 的常量与 `ViewNode::validate`：

| 项 | 上限 / 规则 |
| --- | --- |
| 视图树嵌套深度 | `MAX_VIEW_DEPTH = 32`（根为第 1 层） |
| 节点 id | 非空、≤128 **字节**、仅 ASCII 字母数字与 `-` `_` `.` `:` |
| 节点 id 唯一性 | 整棵树唯一（`Page` 的侧栏与主内容区共用同一集合） |
| `Text` 内容 / `Input` · `Textarea` 值 / `Empty.description` / `List.subtitle` | 16 K 字符（`MAX_TEXT_LEN`） |
| `Card.title` / `Badge.label` / `Tabs.tab.label` | 128 字符 |
| `Button.label` / `Input` · `Textarea` 的 `label` · `placeholder` / `Switch.label` / `Empty.title` / `Progress.label` | 256 字符 |
| `Switch.description` | 1024 字符 |
| `Tabs.badge` | 64 字符 |
| `List.item.title` / `Tree.node.label` | 512 / 256 字符 |
| `Tabs` | 至少 1 个标签；`tab.id` 组件内唯一；`selected` 必须命中已有标签 |
| `List` | `item.id` 组件内唯一；`selected` 必须命中已有项 |
| `Tree` | 节点嵌套 ≤ `MAX_TREE_DEPTH = 16`；`node.id` 组件内唯一；`selected` 必须命中已有节点 |
| `Page` | 只能作为根节点；禁止嵌套 `Page` |
| `Split.ratio` | 有限且 `0.05..=0.95` |
| `Progress.value` | `0.0..=1.0` |
| `Icon` | `name` 非空、≤64、仅小写字母 / 数字 / `-`；`size` 在 `(0, 512]` |
| `Textarea.rows` | `1..=64` |
| `Widget` | `id` 全局唯一；`kind` 同图标名规则；`props` 必须是 JSON 对象（或 null），序列化后 ≤64 KiB |
| `Canvas` | 宽高有限、`> 0` 且 ≤8192；指令 ≤4096；文本 ≤16 K；线宽 `(0, 64]`；矩形宽高 ≤画布；圆半径 ≤画布长边；文本字号 `(0, 256]`；坐标落在画布内；`hit_id` 合法且在画布内唯一 |
| `UiEvent` | `id` 合法；`InputChanged` / `TextareaChanged` 的 `value` ≤1 MiB；`WidgetEvent.kind` 1..=64、`event` 1..=128、`payload` ≤64 KiB |

> 既有 `validate` **没有节点总数上限**：体积由「深度 ≤32 + 单项文本 / props / 画布指令上限」间接约束，不存在「整棵树字节数」这一条。V2 延续同一策略，只对个别容器补了子节点计数上限（如 `Grid` ≤120）。

### 6.2 V2 新增上限

| 项 | 上限 / 规则 |
| --- | --- |
| `Grid.columns` | `1..=6`；`children` ≤120；子节点按行优先填充 |
| `Box.max_width` | `Some` 时有限且 `0 < max_width ≤ 4096` |
| `Box.id` | `clickable = true` 时必填、合法、全局唯一；`clickable = false` 时可选，但提供即参与全局唯一性校验 |
| `Button.label` | `≤256` 字符；`label.trim()` 与 `icon` 不能同时为空 |
| `Button.icon` / `tooltip` | `icon` 同 `Icon.name` 规则；`tooltip` ≤256 字符 |
| `Checkbox.label` | ≤256 字符 |
| `Select.options` | 1..=64 项；`option.value` 非空、≤256 字符、组件内唯一；`option.label` ≤256 字符 |
| `Select.selected` | 若为 `Some`，必须命中某个 `option.value` |
| `Slider` | `value` / `min` / `max` / `step` 均为有限数；`min < max`；`step > 0`；`value ∈ [min, max]`；`label` ≤256 字符 |
| `Breadcrumb.items` | 1..=16 段；`item.id` 组件内唯一且合法；`item.label` ≤128 字符 |
| `Alert.title` / `description` | 256 / 16 K 字符；无 id、无事件 |
| `Avatar` | `name` ≤128 字符；`size ∈ (0, 128]` |
| `Skeleton.width` / `height` | `Some` 时 `0 < width ≤ 4096`；`height ∈ (0, 4096]`（必填） |
| `Table.headers` | 1..=12 列；每列表头 ≤256 字符 |
| `Table.rows` | ≤200 行；`row.len() == headers.len()`；单元格 ≤4096 字符 |
| `Accordion.items` | 1..=24 项；`item.id` 组件内唯一且合法；`title` ≤256 字符 |
| `Pagination` | `page_count ∈ 1..=100000`；`page ∈ 1..=page_count` |
| `Modal.title` | ≤256 字符 |
| `Transition.key` | 合法节点 id（非空、≤128 字节、字符规则同 id）；不要求全局唯一 |
| `Presence.id` | 必填、合法、全局唯一（动效缓存键） |
| V2 `UiEvent` | `CheckboxChanged` 无额外约束；`SelectChanged.value` ≤1024 字符；`SliderChanged.value` 有限；`BreadcrumbClick.item_id` / `AccordionToggled.item_id` 合法节点 id；`PageChanged.page ≥ 1` |

### 6.3 校验时机与失败行为

- 宿主在**渲染前**对整棵树调用一次 `ViewNode::validate()`；V2 节点与 V1 节点走同一条校验链路；
- 任一节点校验失败 → **整棵视图拒绝渲染**，插件页展示中文错误（节点类型 + 原因），绝不部分渲染；
- 事件回传前调用 `UiEvent::validate()`；非法事件被丢弃并记录一条插件错误，不会 panic；
- `Widget` / `Canvas` / `Modal` / `Presence` 等节点的 id 与普通交互节点共用同一份全局集合，跨区域重复同样被拒绝。

## 7. 迁移与示例

### 7.1 最小示例：图标按钮 + 网格卡片 + Presence

下面这棵视图树覆盖 V2 的三块能力：`Spacer` 撑开的两端布局 + 纯图标 `Button`、`Grid` + `clickable_box` 卡片、`Presence` 包住提示条。

```rust
use melody_plugin_sdk::{
    ui, ColorToken, RadiusToken, Spacing, ViewNode,
};

fn render(&self) -> ViewNode {
    let cards = self
        .cards
        .iter()
        .map(|card| {
            ui::clickable_box(
                format!("notes.card.{}", card.id),
                Spacing::Md,
                RadiusToken::Lg,
                ui::vstack(vec![
                    ui::section(&card.title),
                    ui::muted(&card.summary),
                ]),
            )
        })
        .collect::<Vec<_>>();

    ui::page(
        None,
        ui::vstack(vec![
            // 左标题、右纯图标按钮：Spacer 吃掉中间剩余空间
            ui::hstack(vec![
                ui::section("最近文档"),
                ui::spacer(),
                ui::icon_button("notes.refresh", "refresh-cw"),
            ]),
            // 提示条：visible 翻转即可淡入 / 淡出，无需插件自己定时
            ui::presence(
                "notes.banner",
                self.show_banner,
                ui::alert(
                    "索引尚未建立",
                    Some("点击右上角刷新开始扫描"),
                    ColorToken::Warning,
                ),
            ),
            // 三列卡片网格
            ui::grid(3, Spacing::Md, cards),
            ui::spacer(),
            ui::hstack(vec![
                ui::muted(format!("共 {} 篇", self.cards.len())),
                ui::spacer(),
                ui::primary_button("notes.new", "新建文档"),
            ]),
        ]),
    )
}

fn dispatch(&mut self, context: &Context, event: &UiEvent) -> Option<ViewNode> {
    match event {
        UiEvent::ButtonClick { id } if id == "notes.refresh" => {
            self.refresh(context);
            Some(self.render())
        }
        UiEvent::BoxClick { id } if id.starts_with("notes.card.") => {
            self.open_card(id.trim_start_matches("notes.card."));
            Some(self.render())
        }
        _ => None,
    }
}
```

> 提示条不可关闭（`Alert` 无 id、无事件）；想让它消失，把 `show_banner` 置 `false` 即可，`Presence` 会播放退场并自动卸载。

### 7.2 旧插件为什么不用改

- 旧插件编译出的 `.wasm` 里的 JSON 只有 V1 字段：`Button` 没有 `icon` / `tooltip` / `loading` / `size`，`HStack` 没有 `justify` / `wrap`——反序列化时全部落到默认值，按钮仍是纯文字、可点击；唯一视觉差异是按钮默认高度（V1 24px → V2 32px，见 §3.1），其余渲染结果与 V1 一致；
- 旧插件不提交 `Grid` / `Box` / `Transition` / `Presence`，宿主不会主动生成这些节点，动效缓存也不会为旧插件建立任何条目；
- `PROTOCOL_VERSION` 与 `ABI_VERSION` 仍为 `1`，宿主加载插件时的 ABI 校验、FFI 信封、`render` / `dispatch` 签名都不变；
- 想用 V2 的插件**只需升级 SDK 重编译**（或手写新增字段的 JSON），不需要改 `plugin.toml`（除非要限制最低宿主版本，此时加 `min_host_version`）；
- 新宿主渲染旧插件的路径与 V1 一致，回归测试以「同一插件在 V1 / V2 宿主下截图一致」为准，仅允许按钮高度按 §3.1 出现差异。

## 8. 实现分工与验收

| 层 | 范围 | 验收 |
| --- | --- | --- |
| 协议层 | `melody-plugin-api`：新增枚举 / 变体 / `UiEvent` 变体 / `validate` 规则；旧 JSON 反序列化测试 | `cargo test -p melody-plugin-api`，含「V1 JSON 原样解析」与每条新上限的拒绝用例 |
| SDK 层 | `melody-plugin-sdk::ui`：新增构造器与 `ViewSelectOption` / `BreadcrumbItem` / `AccordionItem` 再导出 | 构造器产物与手写 `ViewNode` 等值测试 |
| 渲染层 | `melody-app`：gpui-kit 组件渲染、`motion.rs` 桥接、`reduce_motion`、空闲 0 帧 | 源码守卫（无硬编码色值、动效走 `motion` 原语）+ 渲染 / 交互测试 |
| 文档 | 本文件、`PLUGIN-DEVELOPER-GUIDE.md` 第 5 章、README 索引 | 与协议层字段名逐项对照，无「文档有、代码无」的悬空 API |

统一验证命令：

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
