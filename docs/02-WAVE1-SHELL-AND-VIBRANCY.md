# Wave 1：工程初始化 + 半透明可调宽三段式壳层

> **历史文档（Wave 1）**：文中「资料空间 / 工作台 / 通知历史 / 主题预览」演示页与工作区假侧栏已在 PL-8 移除；当前壳层为纯微内核插件宿主，路由与 Icon Rail 规则见 `docs/15-PLUGIN-HUB-AND-MARKETPLACE-SPEC.md`。

> **目标**：从零初始化 `melody-alpha` Cargo Workspace，搭建与截图高度一致的“最左 Icon Rail + 半透明可调宽侧边栏 + 右侧纯白圆角主卡片”桌面壳层，打通标题栏红绿灯融合、侧边栏折叠与宽度持久化。
> **前序必读**：`00-MASTER-ROADMAP.md`、`01-ARCHITECTURE-AND-DESIGN-SPEC.md`。

## 1. 详细任务拆解

### 1.1 Workspace 与依赖初始化
- 在仓库根目录创建 `Cargo.toml`（Workspace），包含 `crates/melody-core` 和 `crates/melody-app`。
- 在 `melody-app` 引入 [`gpui-kit`](https://github.com/longbridge/gpui-kit)（`0.11.x`），启用默认特性；初始化入口按 `gpui-kit` 官方规范调用组件库初始化并注册 `gpui_kit::assets::Assets`（图标资源）。
- 在 `melody-core` 引入 `serde`、`serde_json`、`directories`、`tracing`、`thiserror`，实现 `AppConfig` 的加载、默认值填充、原子写盘（写 `.tmp` 后 `rename`）和损坏备份回退（发现非法 JSON 时备份为 `config.json.bak` 并回退默认配置）。

### 1.2 窗口配置与半透明毛玻璃（Vibrancy）
- 在 `melody-app/src/main.rs` 打开主窗口时配置：
  - `window_background`: 根据 `config.appearance.sidebar_vibrancy` 设置为 [`WindowBackgroundAppearance::Blurred`](https://github.com/yicheng47/runner/issues/557)（开启时）或 `WindowBackgroundAppearance::Opaque`（关闭时）。
  - `titlebar`: 启用自定义透明顶栏（`appears_transparent: true`），配置 `traffic_light_position` 使红绿灯自然居中落在左上角 `52px × 38px` 区域内。
  - 窗口最小尺寸设为 `960px × 640px`，初始尺寸 `1280px × 800px` 并居中打开。
- 顶层视图严格使用 `gpui_component::Root::new(view, window, cx)` 包裹（参考 [`gpui_component` 文档](https://docs.rs/gpui-component)）。
- **macOS 27 兼容预留**：将“设置窗口背景材质”封装在独立函数 `apply_window_backdrop(window, &appearance)` 中；如果未来在 macOS 27 遇到 `NSVisualEffectMaterial` 模糊失效（[`zed#64284`](https://github.com/zed-industries/zed/issues/64284)），只需在该单点补充降级或 AppKit 桥接，不影响业务视图。

### 1.3 三段式布局与可调宽侧边栏
- 使用 [`h_resizable`](https://gpui-kit.com/component/resizable)（`ResizablePanelGroup` + `ResizableState`）管理“左侧半透明侧边栏”和“右侧主内容卡片”的水平分割：
  - **最左 Icon Rail（`52px` 固定宽）**：放在 `h_resizable` 左侧外部作为固定条，顶部保留 `38px` 红绿灯安全区，中部放置至少 5 个带 Tooltip 的中文图标按钮（资料空间、工作台、通知历史、主题预览、设置），底部放状态图标与头像。
  - **中间 Sidebar（可调宽）**：使用 [`gpui_component::sidebar`](https://docs.rs/gpui-component/latest/gpui_component/sidebar/index.html) 构建分组与菜单项，放入第一个 `ResizablePanel`：
    - 宽度初始值从 `config.layout.sidebar_width` 读取（默认 `240px`），硬约束 `min_size(px(180.))`、`max_size(px(380.))`。
    - 订阅 `ResizablePanelEvent`（或 `on_resize` 回调），在拖拽结束后防抖写回 `config.layout.sidebar_width`（参考 [`ResizablePanelGroup` API](https://docs.rs/gpui-component/latest/gpui_component/struct.ResizablePanelGroup.html)）。
    - 支持一键折叠/展开（顶部折叠按钮 + 快捷键 `Cmd+B`），折叠时隐藏侧栏面板但保留 Icon Rail 和主卡片内的展开入口。
    - 背景色必须使用带 alpha 通道的颜色（依据 `sidebar_opacity` 计算），确保透出窗口底层毛玻璃。
  - **分割线样式**：通过 `with_handle_appearance` 将拖拽分割线视觉做到极克制（常态透明，悬停时显示极淡的高亮竖线），避免左侧半透明区域与右侧圆角卡片之间出现生硬黑线。
  - **右侧主内容卡片**：放入第二个 `ResizablePanel`（弹性占满剩余宽度），外层保留 `6px`（上/右/下）透明留白，内层容器设置不透明背景色 + `rounded(px(12.))` + `border_1()` 极浅描边 + 轻阴影。

### 1.4 标题栏融合与窗口拖拽区
- 左侧顶栏（高度 `38px`）需支持鼠标按住空白处拖动整个窗口（使用 GPUI `TitleBar` 或 `window_control_area` 标记），同时确保折叠按钮、前进/后退按钮的点击事件不被拖拽吞掉。
- 主内容卡片内部先放置 Wave 1 占位视图（显示当前路由标题、当前侧栏宽度实时数值、以及切换“资料空间 / 设置”两个侧栏模式的测试按钮），为 Wave 2 和 Wave 3 留好清晰挂载点。

## 2. 本阶段禁止事项

- 禁止在 Wave 1 中提前实现 Dock 分屏、完整设置项、托盘或系统通知。
- 禁止给整个根容器涂上不透明背景色（会导致 `WindowBackgroundAppearance::Blurred` 完全看不出半透明效果）。
- 禁止在拖拽 `on_resize` 的每一帧直接同步写磁盘（必须做防抖或在鼠标释放/间隔保存）。

## 3. Checkpoint CP-1（强制停机验收清单）

完成 Wave 1 后，Coding Agent **必须停下**并按 `00-MASTER-ROADMAP.md` 第 5 节格式汇报以下检查项：

1. **工程与代码质量**：
   - `cargo fmt --check` 通过。
   - `cargo clippy --workspace --all-targets -- -D warnings` 零警告通过。
   - `cargo test --workspace` 通过（至少包含 `melody-core` 的配置读写、默认值、损坏 JSON 回退 3 个单元测试）。
2. **视觉与布局还原**：
   - 主窗口启动后左侧 Icon Rail + Sidebar 呈现明显半透明毛玻璃效果（背后有其他窗口或桌面壁纸时可清晰辨识透底），右侧主卡片为完全不透明纯白圆角卡片且四周有 `6px` 呼吸留白。
   - macOS 红绿灯与顶栏图标垂直对齐，无重叠遮挡；按住顶栏空白区可平滑拖动窗口。
   - 左侧栏与右侧卡片之间无多余硬分割线，悬停拖拽区时光标变为左右双向箭头。
3. **交互与持久化**：
   - 拖动侧边栏宽度可在 `180px–380px` 之间平滑调整，超出范围被正确钳制。
   - 点击折叠按钮或按 `Cmd+B` 可折叠/展开侧边栏。
   - 调整宽度并重启应用后，侧边栏恢复为上次保存的宽度。
4. **代码卫生检查**：
   - UI 回调与配置读写中无 `.unwrap()` / `.expect()`。
   - 确认已使用 `gpui_component::Root`、`h_resizable`、`sidebar`，未手搓基础分割器。
