# Melody Alpha 官网

与 [winc.si](https://winc.si/zh-cn/) 同款风格的静态官网：**Astro 静态输出 + 手写 CSS + 少量原生 JavaScript**，不用任何 UI 框架、Tailwind 或运行时服务。

## 技术栈

- **Astro 5**：纯静态构建（`output: 'static'`），产物是 `dist/` 里的 HTML / CSS / JS / 字体。
- **手写 CSS**：设计 token（暖纸底 `#f7f6f1`、墨色文字、衬线大标题、等宽标签、斜线 hatch 分隔带、卡片网格、圆角下载面板）集中在 `src/styles/global.css`、`page.css`、`app-mock.css`。
- **自托管字体**：`Newsreader Variable`（衬线标题 / 正文）与 `JetBrains Mono`（代码 / 标签），放在 `public/fonts/`，不依赖外部 CDN。
- **原生 JS**（`src/scripts/site.js` + `cursor-reveal.js`）：
  - 日间 / 夜间主题切换（`localStorage: melody-theme`，首帧前内联脚本防闪烁）；
  - 滚动露出与数字计数（`IntersectionObserver`）；
  - 外观预设自动轮播 + 点击切换预览色板；
  - 插件示例代码标签页、首屏工作台「对话 / 工作流 / 插件市场」视图切换；
  - **多人协作光标**（同 Winc 官网的 `<code>rv-*</code>` 效果）：页面内容整体由光标「画」出来 —— 区块进入视口时先拉出红色参考线并由 `ibeam` 光标逐字输入区块级文字（kicker / 标题 / 说明 / 主题注记 / 页脚）；**每张卡片（.figure / .work / .runtime / .code-card / .theme-list / .theme-preview / .dl-panel）各自在进入视口时由光标框选**，框画完才淡入，再由同一光标 / 伙伴光标逐字输入卡片内部文字（标题、正文、标签、指标、代码、下载面板各行与备注），按钮组由光标点按后出现；首屏文案逐字输入、主按钮被点按后出现、工作台窗口先画框再淡入并继续框选内部面板；鼠标移动时最多 5 个光标绕指针旋转跟随几秒。文字输入用 CSS Custom Highlight API，不支持时降级淡入；桌面精细指针且未开启「减弱动态效果」时启用，移动端自动关闭。
- **零截图的首屏工作台模型**（`src/components/AppMock.astro`）：用 HTML/CSS 绘制 1280×820 的工作台界面并按 `--k` 缩放，随站点明暗切换，窄屏内可横向滚动。

## 部署

- 线上地址（GitHub Pages 项目站点）：<https://lhy723.github.io/melody-alpha/>
- `astro.config.mjs` 中设置了 `base: '/melody-alpha/'`，资源路径与 CSS 字体 URL 都会自动带上该前缀；若以后改用自定义域名，记得把 `base` 改回 `'/'`。
- 推送到 `main` 且改动涉及 `site/**` 或 `.github/workflows/pages.yml` 时，[`Deploy site`](../.github/workflows/pages.yml) 工作流会自动构建 `site/dist/` 并发布；也可以在 Actions 里手动触发 `workflow_dispatch`。

## 本地开发

```bash
cd site
npm install
npm run dev        # http://localhost:4321/melody-alpha/
npm run build      # 输出到 site/dist/
npm run preview    # 预览构建产物（同样在 /melody-alpha/ 下）
```

## 目录

```text
site/
├── public/                 # 字体、logo、favicon、应用图标
├── src/
│   ├── layouts/Base.astro  # HTML 壳、SEO、主题初始化
│   ├── components/
│   │   ├── Header.astro
│   │   ├── Hero.astro
│   │   ├── AppMock.astro   # 首屏工作台窗口模型
│   │   ├── Numbers.astro   # 实测数字
│   │   ├── Features.astro  # 能力网格
│   │   ├── Plugins.astro   # 双形态插件 + 代码示例
│   │   ├── Themes.astro    # 外观预设与预览
│   │   ├── Download.astro
│   │   └── Footer.astro
│   ├── pages/index.astro
│   ├── scripts/site.js
│   └── styles/{global,page,app-mock}.css
└── astro.config.mjs
```

## 内容维护

- 下载按钮统一指向 `https://github.com/Lhy723/melody-alpha/releases`；发版后无需改页面。
- 性能数字（313 ms / 14.9 MB / 0.0%）、Agent 预设数（55）、命令数（33）与快捷键数（17）来自仓库 `README.md` 与 `docs/07-RELEASE-PROFILE-ACCEPTANCE.md`，更新实测后同步修改 `Numbers.astro` 与 `Features.astro` 即可。
- 外观预设色板取自 `crates/melody-core/src/appearance.rs` 的 `THEME_PRESETS`。
