# Vendor 的 gpui-component 0.11.0

根 `Cargo.toml` 用 `[patch.crates-io] gpui-component = { path = "vendor/gpui-component" }` 指向本目录。
上游 `gpui-kit 0.11` 依赖 crates.io 的 `gpui-component 0.11.0`，本仓库只在这个版本上维护最小补丁。

## 补丁范围

只改了 `src/menu/` 下两个文件，其余文件与 crates.io 的 `gpui-component 0.11.0` 一致：

- `src/menu/popup_menu.rs`
  - 新增 `GlideBox` / `MenuGlide`：整张菜单共享一块填充层（对标 Kettu `GlideHighlight`）。
    高亮行切换时填充块在 200ms 内滑到新行（`cubic-bezier(0.165, 0.84, 0.44, 1)`），
    首次出现直接显示，无高亮时 100ms 淡出；同一行内的位移（滚动、缩放、首次量测）直接贴合。
  - `PopupMenu` 增加 `item_bounds`（逐行 prepaint 量测）与 `glide` 状态，外层多渲染一层
    `GlideBox` 对应的高亮层。
  - 行渲染改用 `MenuItemElement::row_fill(false)`，高亮交给共享层。
- `src/menu/menu_item.rs`
  - `MenuItemElement` 增加 `row_fill: bool`（默认 `true`）与 `row_fill(bool)` setter；
    关闭时不再自绘 hover/selected 背景（文字颜色仍随 hover/selected 变化）。

## 升级时如何重放

1. 从 crates.io 取目标版本的 `gpui-component` 源码，替换 `vendor/gpui-component/`
   （去掉 `.cargo-ok` / `Cargo.lock` 等打包残留即可）。
2. 对照本文件补丁范围，把 `GlideBox` / `MenuGlide` / `PopupMenu::item_bounds` / 共享高亮层与
   `MenuItemElement::row_fill` 移植到新版本的 `src/menu/popup_menu.rs`、`src/menu/menu_item.rs`。
3. `cargo build -p melody-app` 后再实机检查：右键菜单/下拉菜单打开后指针在菜单项间移动时
   高亮是否平滑滑动；同一行内滚动/缩放不滞后；关闭后无残留填充层。
4. 若上游已提供等价能力（行间滑行高亮），优先删除本 vendor 目录与 `Cargo.toml` 的
   `[patch.crates-io]` 段，改回上游实现。
