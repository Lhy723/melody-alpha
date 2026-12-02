# 13 · 插件独占主区域布局与本地文档库实用化规范

> 本文档定义 `melody-alpha` 壳层「Icon Rail 右侧全权归属当前插件」的布局架构升级，以及示范插件 `melody.notes`（本地文档库）从单层 Demo 升级为递归目录树 + 可编辑预览的实用规格。
>
> 注：插件设置页输入框宽度与 `SettingField::Path` 原生目录选择器已在前期修复中落地，本文档不再重复。

---

## 1. 架构目标：Icon Rail 右侧完全属于插件

现状问题（PL-8 之前）：
- `ShellRoute::sidebar_mode()` 把非 `Settings` 的所有路由（含 `ShellRoute::Plugin`）都硬映射到 `SidebarMode::Workspace`，导致切到任意插件时左侧仍然常驻「资料空间」的硬编码演示列表，把插件挤在右侧。
- `PluginPageView` 顶部自绘了标题栏，而插件正文里又画了一遍 `heading`，形成双重标题。

> PL-8 已彻底移除 `SidebarMode::Workspace` 与 Wave 1–2 的四个演示页：
> `SidebarMode` 只剩 `Settings` / `Plugin`，Icon Rail 顶部只放已启用插件。

目标模型：
- **最左侧 Icon Rail** 是壳层的唯一「应用切换器」。
- **Icon Rail 右侧整块空间** 归当前路由独占：
  1. **插件声明了侧边栏（`ViewNode::Page { sidebar: Some(..), content }`）**：
     - 壳层保留原生半透明毛玻璃侧栏容器（免费提供 macOS Vibrancy 单层蒙层、`SidebarTitleBar` 折叠与前进/后退按钮、可拖拽分割条和 `⌘B` 抽屉动效），但侧栏内容完全由插件自己的 `sidebar` 子树渲染，不再出现任何「资料空间」假数据。
     - 侧栏顶部展示插件名称 + 轻量的「重新加载 / 打开插件设置」图标按钮；右侧不透明圆角主卡片只渲染 `content`，消除双重标题。
  2. **插件未声明侧边栏（返回普通 `ViewNode` 或 `ViewNode::Page { sidebar: None, content }`）**：
     - 切到该插件时，壳层将该路由的**有效折叠态**视为收起（`effective_collapsed = true`），自动隐藏中间侧栏与分割条，让主卡片 100% 铺满 Icon Rail 右侧区域。
     - 该自动隐藏**不得覆盖**用户在 `AppState` 里保存的 `sidebar_collapsed` 偏好：切回「设置」或带侧栏的插件时恢复用户原本的展开/收起状态。

---

## 2. 协议与 SDK 扩展（零 WASM ABI 破坏）

保持 `ABI_VERSION = 1` 与既有 8 个导出符号不变，所有扩展均通过 `melody-plugin-api` 的数据结构向后兼容完成。

### 2.1 `ViewNode::Page`（`crates/melody-plugin-api/src/view.rs`）

新增顶层布局变体：

```rust
/// 页面布局：可选左侧插件侧边栏 + 主内容区。
Page {
    /// 可选侧边栏内容；为 `None` 时壳层自动隐藏中间侧栏，主内容区铺满 Icon Rail 右侧。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sidebar: Option<Box<ViewNode>>,
    /// 主内容区。
    content: Box<ViewNode>,
}
```

校验规则（`ViewNode::validate_node`）：
- `sidebar`（若为 `Some`）与 `content` 共用同一份 `ids: &mut BTreeSet<String>`，确保跨侧栏与主内容区的交互节点 `id` 唯一；
- `Page` 仅允许作为根节点或嵌套在有限深度内，正常计入 `MAX_VIEW_DEPTH`；不允许 `Page` 内部再次嵌套 `Page`（避免出现“侧栏套侧栏”的非法树）。

### 2.2 `ViewNode::Tree` 可选选中态与叶子点击

- 在 `ViewNode::Tree` 增加字段：
  ```rust
  #[serde(default, skip_serializing_if = "Option::is_none")]
  selected: Option<String>,
  ```
  `validate_node` 校验：若 `selected` 为 `Some(id)`，必须命中 `nodes` 树中某个节点的 `id`（与 `List` / `Tabs` 语义一致）。
- 在 `UiEvent`（`crates/melody-plugin-api/src/event.rs`）新增：
  ```rust
  /// 树节点被点击选中（通常为叶子文件节点）。
  TreeNodeSelected {
      id: String,
      node_id: String,
  }
  ```

### 2.3 SDK 便捷构造（`crates/melody-plugin-sdk/src/ui.rs`）

- 新增 `ui::page(sidebar: Option<ViewNode>, content: ViewNode) -> ViewNode`；
- 新增 `ui::tree(id, nodes, selected: Option<String>) -> ViewNode` 与 `ui::tree_node(...)` 便捷函数。

---

## 3. 壳层与渲染器改造（`crates/melody-app`）

### 3.1 渲染器（`crates/melody-app/src/plugins/renderer.rs`）
- `ViewNode::Page { sidebar, content }`：作为兜底（若在壳层外单独渲染），有 `sidebar` 时按左右分栏渲染，否则直接渲染 `content`。
- `ViewNode::Tree { id, nodes, selected }`：
  - 目录节点（`!children.is_empty()`）：点击触发 `UiEvent::TreeNodeToggled { id, node_id, expanded: !expanded }`，显示展开/折叠箭头；
  - 叶子节点（`children.is_empty()`）：添加 `cursor_pointer()`，点击触发 `UiEvent::TreeNodeSelected { id, node_id }`；
  - 当 `selected.as_deref() == Some(node.id.as_str())` 时，应用与其他列表一致的高亮态（`palette.primary.alpha(0.12)` + 主题文字色，严禁硬编码色值）。

### 3.2 插件侧栏视图与页面拆分（`crates/melody-app/src/plugins/pages.rs`）
- 为 `PluginPageView` 提供辅助拆分：从当前插件的 `ViewNode` 中拆出 `(Option<&ViewNode>, &ViewNode)`（`Page` 拆成 `(sidebar, content)`；其他变体视为 `(None, node)`）。
- 新增 `PluginSidebarView`（或在 `SidebarView` 中托管 `SidebarMode::Plugin`），复用 `PluginCenter` 的渲染上下文与独立的 `PluginInputHost` 输入框缓存（避免搜索框每帧重建丢焦点），把事件统一回传给 `center.dispatch(&plugin_id, event, cx)`。
- `PluginSidebarView` 顶部保留：
  - `SidebarTitleBar`（折叠 / 前进 / 后退 / 窗口拖拽，与其他模式完全统一）；
  - 插件标题栏：插件名称 + 紧凑图标按钮（重新加载、打开该插件设置）。
- 主卡片内的 `PluginPageView`：
  - 当插件提供了侧栏时，不再重复渲染顶部大标题栏（插件名与操作按钮已在侧栏顶栏），直接把主内容区完整交给插件 `content`；
  - 当插件无侧栏时（如 `melody.assistant`），保留紧凑单行工具栏（插件名 + 状态徽章 + 重新加载 / 设置图标按钮）+ 全宽 `content`。

### 3.3 壳层路由与侧栏自动隐藏（`crates/melody-app/src/shell/mod.rs` & `sidebar.rs`）
- `ShellRoute` 只保留 `PluginHub`（默认）/ `Settings` / `Plugin(String)`；`BUILTIN = [PluginHub, Settings]`。
- `SidebarMode` 只保留 `Settings` 与 `Plugin` 两个变体；`ShellRoute::Plugin(_)` 与 `ShellRoute::PluginHub` 都返回 `SidebarMode::Plugin`（插件中心没有侧栏，内容为空）。
- 启动默认路由由纯函数 `start_route_for(&[PluginSummary])` 决定：排序第一的已启用插件，否则 `PluginHub`。
- 在 `ShellView::render` 中计算当前路由是否拥有侧栏：
  - `PluginHub`：`route_has_sidebar = false`；
  - `Settings`：`route_has_sidebar = true`；
  - 插件路由：`route_has_sidebar = plugin_has_sidebar(plugin_id)`（即当前视图为 `ViewNode::Page { sidebar: Some(_), .. }`）。
- `effective_collapsed = collapsed || !route_has_sidebar`：
  - 驱动 `sidebar_motion` 插值目标与 `WorkspaceShell` 的 `collapse_progress`；
  - **绝不把 `!route_has_sidebar` 写回 `AppState::sidebar_collapsed`**；
  - 当 `!route_has_sidebar` 时，折叠态顶栏不显示“展开侧栏”按钮（或点击无副作用），避免用户对着无侧栏插件点展开空转。
- 严格遵守单层毛玻璃约束：`PluginSidebarView` / `SidebarView` 禁止自绘 `sidebar_bg`。

---

## 4. 本地文档库插件实用化（`plugins/example-notes`）

将 `melody.notes` 升级为真正可用的本地 Markdown 文档库示范插件：

1. **递归扫描子目录**
   - `list_notes` 通过 `host::fs::list(root, rel_dir)` 递归遍历授权目录：
     - 最大递归深度 `MAX_SCAN_DEPTH = 8`；
     - 自动跳过隐藏目录与隐藏文件（以 `.` 开头，如 `.git`、`.obsidian`、`.DS_Store`）；
     - 收集所有 `.md`（大小写不敏感）的相对 POSIX 路径（如 `日记/2026-12.md`），按路径排序，上限 `MAX_LISTED_NOTES = 200`。
   - `read_note` / `write_note` 放开安全的相对子路径（允许 `/`），继续严格拒绝空路径、前导 `/`、`\`、`.` / `..` 路径段与非 `.md` 后缀（同时宿主 `resolve_authorized_path` 继续做二次防穿越校验）。

2. **左右结构（`ui::page(Some(sidebar), content)`）**
   - **左侧插件侧边栏**：
     - 顶部**单行**「搜索框（`notes.query`）+ 轻量「+ 新建」幽灵按钮」；点击「+ 新建」才展开一行「`notes.draft` + 创建 / 取消」，创建或取消后自动收起（见 `docs/14-PLUGIN-UI-POLISH-SPEC.md` §2.1）；
     - 底部只留一句轻量的「共 N 篇文档」，不再裸挂授权目录的绝对路径；
     - 文档导航区：
       - 无搜索词时，用 `ViewNode::Tree` 渲染真实的**文件夹 + `.md` 文件树**，支持目录展开/折叠（记住展开集合）与点击文件选中打开；
       - 有搜索词时，用 `ViewNode::List` 渲染命中列表（展示相对路径 + 命中正文片段）。
   - **右侧主内容区**：
     - 顶部**单行工具栏**：路径面包屑（`工作 / 从这里开始.md`）+ 字节数徽章 + 「编辑」（编辑态为「取消」+「保存」），下方一条 `Divider`；不再展示 `授权目录：…` 调试行；
     - **预览模式**：宿主原生 `markdown-preview` 渲染正文（最大阅读宽 720px、居中）；
     - **编辑模式**：多行 `Textarea` 编辑正文 + 「保存」按钮（经 `host:fs::write` 真实落盘）+ 「取消」按钮；
     - 底部「文档关联（`[[wiki-link]]`）」画布卡片，受设置项 `show_graph` 开关控制且**默认关闭**；开启后若目录内没有任何 `[[wiki-link]]` 连线，只展示一句轻量提示而不是一排孤立灰框。

3. **重新构建示范插件与 `.app`**
   - 执行 `./scripts/build-example-plugins.sh` 重新编译 `.wasm` 并同步到本机插件目录；
   - 执行 `./scripts/bundle-macos.sh` 重新打包 `target/bundle/Melody Alpha.app`。

---

## 5. 验收标准

1. `cargo fmt --check` 通过。
2. `cargo clippy --workspace --all-targets -- -D warnings` 零警告（严禁 `unwrap` / `expect` / `unsafe`）。
3. `cargo test --workspace` 全量通过，至少覆盖：
   - `ViewNode::Page` 序列化/反序列化、重复 id 校验、禁止嵌套 `Page` 校验；
   - `ViewNode::Tree` 的 `selected` 校验与 `UiEvent::TreeNodeSelected` 往返；
   - 壳层 `route_has_sidebar` / `effective_collapsed` 判定（无侧栏插件自动全宽且不污染持久化配置）；
   - `example-notes` 相对子路径安全校验与多级目录树构建单测。
4. 实机验证 `Melody Alpha.app`：
   - 切到「本地文档库」时，左侧毛玻璃侧栏完全显示文档库自己的搜索框与真实文件夹树，不再出现「资料空间」假数据；选中有子目录的文件夹（如 `ArcMD`）可递归扫出全部 `.md` 文档，点击可预览、切编辑可保存；
   - 切到「联动助手」（无侧栏插件）时，中间侧栏平滑收起，主卡片全宽铺满 Icon Rail 右侧；
   - 切回「设置」时，设置侧栏正常恢复展开。
