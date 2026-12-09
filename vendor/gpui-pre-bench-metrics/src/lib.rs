//! `gpui-pre 0.3.14` 的 `test-support` feature 会激活
//! `gpui-pre-bench-metrics = "=0.3.14"`，但 crates.io 上只有 `0.3.12`，
//! 依赖解析会直接失败。gpui 的 bench 模块只在 `bench-support` feature 下编译，
//! 这里补一个同版本空壳让测试构建能解析依赖；生产构建不会编译到它。
