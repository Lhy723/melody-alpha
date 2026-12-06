# 14 · 插件渲染器视觉规范与本地文档库界面精修（PL-6）

> 目标：解决当前插件页面「控件高度错位、树形选中态对比度低、侧栏元素拥挤、正文排版缺乏节奏与呼吸感」的视觉问题。从底层通用渲染器（`renderer.rs`）和示范插件（`example-notes`）两层同步精修，使所有插件默认具备与壳层「设置页」同等级的原生桌面精致感。
>
> 铁律：严禁在 `renderer.rs` / `pages.rs` 引入任何硬编码色值（Hex / RGB / `hsla(`），所有颜色必须来自 `TokenPalette` / `cx.theme()`。

---

## 1. 通用插件渲染器精修（`crates/melody-app/src/plugins/renderer.rs`）

### 1.1 控件尺寸与行内对齐
1. **`ViewNode::Button` 统一 `.small()` 高度**：
   - 与 `ViewNode::Input`（已使用 `.small()`）保持严格一致的 28px 视觉高度，避免并排摆放时按钮高出一截。
   - `Button` 外层加 `flex_shrink_0()`，防止在 `HStack` 里被挤压换行或变形。
2. **`ViewNode::HStack` 子项弹性规则**：
   - 在 `HStack` 渲染子节点时：
     - `ViewNode::Input` 自动包裹 `div().flex_1().min_w_0()`，让「输入框 + 按钮」并排时输入框优雅占满剩余宽度、按钮贴右；
     - `ViewNode::Text` 自动包裹 `div().flex_1().min_w_0()`（避免长路径/标题把右侧按钮挤出可视区）；
     - `ViewNode::Select { label: None, .. }`（无标签的工具栏下拉框）自动包裹 `div().flex_shrink_0().min_w(px(108.)).max_w(px(220.))`（`SELECT_COMPACT_MIN_WIDTH` / `SELECT_COMPACT_MAX_WIDTH`），支持多个筛选器并排紧凑排布；带 `label` 的表单下拉框仍维持 `w_full()` 全宽；
     - 其余紧致控件（`Button` / `Badge` / `Icon` / `Switch`）保持自然宽度不拉伸。
   - `ui::hstack`（`crates/melody-plugin-sdk/src/ui.rs`）默认对齐改为 `StackAlign::Center`（而非 `Stretch`），保证同一行的文字、徽章、输入框和按钮天然垂直居中对齐。

### 1.2 `ViewNode::Tree` 与 `ViewNode::List`（对齐壳层原生侧栏质感）
1. **选中态与悬停态（克制、高对比度）**：
   - 废除原先深色模式下低对比度的「淡蓝底 + 蓝字」；
   - 改为与壳层原生设置侧栏一致的克制中性高亮：
     - 选中态背景：`palette.foreground.alpha(0.10)`（浅色/深色主题下都柔和清晰）；
     - 选中态文字：`palette.foreground` + `FontWeight::MEDIUM`；
     - 选中态图标：`palette.foreground`；
     - 未选中文字：`palette.muted`（或 `palette.foreground.alpha(0.85)`），悬停态加柔和背景 `palette.foreground.alpha(0.05)`。
2. **紧凑字号与缩进对齐**：
   - 树节点字号调整为 `13px`（与壳层原生侧栏一致，不再用偏大的 14px）；
   - 行内边距 `py(px(5.))`、`px(px(8.))`，节点间距 `gap(px(6.))`；
   - 叶子节点左侧补齐一个 `13px` 宽的透明占位（对应目录节点的 `ChevronRight/ChevronDown` 图标宽度），让同级文件图标与文件夹图标纵向严格对齐；
   - 文本节点加 `truncate()`（单行省略）+ `flex_1().min_w_0()`，防止长文件名把侧栏撑破或折成两行。

### 1.3 `MarkdownPreview` 排版与连续引用块修复
1. **合并连续引用块（`parse_markdown`）**：
   - 连续的 `> ` 行（含 GitHub Callout 如 `> [!TIP]` + 后续引用行）合并为同一个 `MarkdownBlock::Quote(Vec<String>)`（或按换行拼接），渲染为**一整条连续的左侧竖线 + 浅底卡片**，彻底消除「每行一根断竖线」的视觉碎裂感。
2. **舒适的阅读宽度与垂直节奏**：
   - `render_markdown` 外层容器限制最大阅读宽 `max_w(px(720.))`（左对齐或居中由外层决定），正文字号 `14px`、行高 `line_height(relative(1.65))`；
   - 标题拉开上下呼吸间距：
     - `H1`：`24px`、`Semibold`、`pt(px(4.)) pb(px(4.))`；
     - `H2`：`19px`、`Semibold`、`pt(px(12.)) pb(px(2.))`；
     - `H3`：`16px`、`Semibold`、`pt(px(8.))`；
   - 列表项与段落之间保持清晰节奏（`gap(px(10.))`），列表项内部紧凑（`gap(px(4.))`），无序列表圆点与首行文字基线对齐。
3. **过滤或优雅降级原始 HTML 标签**：
   - 遇到 `<details>` / `<summary>` / `</details>` 等常见 Markdown 嵌入标签时，不把裸尖括号直接拍在正文中（例如 `<summary>标题</summary>` 渲染为柔和的次级小标题，跳过孤立的 `<details>` / `</details>` 行）。

### 1.4 `ViewNode::Canvas` 画布文本居中与自适应居中
- `render_canvas` 外层用 `h_flex().w_full().justify_center()`（或保持紧凑居中容器），避免固定宽度画布在大卡片里偏左空出一大片。
- `DrawCmd::Text` 在 `example-notes` 里的垂直偏移根据字号居中计算，不再偏左上贴边。

---

## 2. 本地文档库插件界面重设计（`plugins/example-notes`）

### 2.1 左侧插件侧栏：克制、清爽、无视觉噪音
- **不再常驻两个堆叠输入框**：
  - 顶部保留一个干净的搜索框（`notes.query`，placeholder `"搜索文档…"`）+ 右侧轻量「新建」幽灵按钮（`+ 新建`，`ButtonStyle::Ghost` 或 `Secondary`，不再用刺眼大白块 `Primary`）；
  - 点击「新建」才展开单行「输入标题 + 创建 / 取消」输入条，创建完成或点取消后自动收起；
- **文件树为主体**：
  - 搜索框下方一条细 `Divider`，紧接干净的递归目录树；
  - 去掉裸挂在树底部的绝对路径长串（`/Users/lhy/Documents/ArcMD`），只保留一句极轻的文档计数（如 `共 10 篇文档`），目录路径留在设置页查看即可。

### 2.2 右侧主内容区：杂志级文档阅读体验
- **顶部精简工具栏**：
  - 单行 `HStack`：左侧展示柔和的文档路径面包屑（如 `工作 / 从这里开始.md`），右侧展示紧凑的字节数徽章 + 「编辑」幽灵按钮（编辑态为「取消」+「保存」主按钮）；
  - **移除**正文上方多余的 `授权目录：/Users/...` 调试文字；
  - 工具栏下方加一条 `Divider`，与正文区拉开清晰层级。
- **文档关联图默认克制**：
  - `plugins/example-notes/plugin.toml` 中 `show_graph` 默认值改为 `false`（用户可在插件设置页随时开启）；
  - 当开启 `show_graph` 时，若当前目录内没有任何 `[[wiki-link]]` 连线，展示一句轻量的空状态提示，不再硬画 6 个孤立灰框占满半屏；有连线时渲染居中、节点文字垂直居中的关系画布。

---

## 3. 验收标准

1. `cargo fmt --check` 通过。
2. `cargo clippy --workspace --all-targets -- -D warnings` 零警告（严禁 `unwrap` / `expect` / `unsafe`）。
3. `cargo test --workspace` 全量通过，至少新增/更新以下单元测试：
   - `parse_markdown` 连续多行 `>` 合并为单一连续引用块；`<details>` / `<summary>` 优雅降级不泄漏裸标签；
   - `renderer_has_no_hard_coded_colors` 源码守卫继续通过；
   - `example-notes` 默认侧栏不展示展开的新建表单，点击「新建」后展开、取消后收起。
4. 运行 `./scripts/build-example-plugins.sh` 重新编译示例 `.wasm` 插件并同步到本地插件目录。
5. 运行 `./scripts/bundle-macos.sh` 重新打包 `target/bundle/Melody Alpha.app`。
