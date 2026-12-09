//! 测试专用的依赖锚点：本 crate 没有代码，只负责在测试构建里为 GPUI
//! 打开 `test-support`（`TestAppContext`、`#[gpui::test]`、`debug_bounds`、
//! 真实滚轮事件等），并钉住 `proptest` 版本，避开 crates.io 上不可解析的
//! `proptest 1.12 → bit-vec 0.10 → borsh 1.7` 链条。
//!
//! 生产构建不会编译到它。
