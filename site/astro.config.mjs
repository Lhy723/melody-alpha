// @ts-check
import { defineConfig } from 'astro/config';

// 纯静态官网：与 Winc 官网同样的 Astro 静态输出 + 手写 CSS + 少量原生脚本。
// 部署在 GitHub Pages 项目站点 https://lhy723.github.io/melody-alpha/ 下。
export default defineConfig({
  output: 'static',
  base: '/melody-alpha/',
  compressHTML: true,
  devToolbar: { enabled: false },
});
