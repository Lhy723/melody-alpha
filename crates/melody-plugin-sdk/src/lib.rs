//! Melody Alpha 插件 SDK：用纯 Rust 写 `.wasm` 插件的薄封装。
//!
//! # 一分钟上手
//!
//! ```ignore
//! use melody_plugin_sdk::{export_plugin, ui, Context, Plugin, ViewNode};
//!
//! #[derive(Default)]
//! struct Hello;
//!
//! impl Plugin for Hello {
//!     fn render(&mut self, context: &Context) -> ViewNode {
//!         ui::vstack(vec![ui::heading("你好"), ui::muted(context.setting_text("name"))])
//!     }
//! }
//!
//! export_plugin!(Hello);
//! ```
//!
//! `Cargo.toml` 里只需要：
//!
//! ```toml
//! [lib]
//! crate-type = ["cdylib"]
//! ```
//!
//! 然后 `cargo build --target wasm32-unknown-unknown` 得到的 `.wasm` 直接放进
//! `<config_root>/plugins/<plugin-id>/plugin.wasm` 就能被宿主加载。
//!
//! # 设计原则
//!
//! 1. **零协议复制**：所有类型（`ViewNode` / `UiEvent` / `SettingValue`）都来自
//!    `melody-plugin-api`，宿主与插件共享同一份定义，不存在两套 JSON 结构；
//! 2. **零 `unsafe` 暴露**：插件作者看不到裸指针，[`export_plugin!`] 生成的 8 个
//!    导出负责内存与 JSON 往返；唯一一处 `unsafe` 在 [`ffi`] 内部声明宿主导入；
//! 3. **零 panic 契约**：所有输入（上下文、事件、宿主响应）都被当作不可信数据，
//!    解析失败只降级、不 `unwrap`，因此坏数据不会把插件打成 `Faulted`；
//! 4. **零后台线程**：SDK 不启动任何计时器 / 线程，空闲时就完全静止。
//!
//! # 可用的宿主能力
//!
//! | 模块 | 用途 | 需要的 `plugin.toml` 权限 |
//! | --- | --- | --- |
//! | [`host::kv`] | 按插件隔离的键值存储 | `kv = true` |
//! | [`host::fs`] | 授权目录内读写（宿主防路径穿越） | `fs_read` / `fs_write` |
//! | [`host::bus`] | 发现并调用其他插件的能力 | `bus_invoke = ["…"]` |
//! | [`host::settings`] | 读取设置快照 | 无 |
//! | [`host::notifications`] | 发系统通知 | `notifications = true` |

#![deny(unsafe_code)]

pub mod context;
pub mod entry;
pub mod ffi;
pub mod host;
pub mod plugin;
pub mod ui;

pub use context::Context;
pub use ffi::{Module, ABI_VERSION};
pub use host::HostError;
pub use plugin::{CapabilityError, Plugin};

// `melody-plugin-api` 的类型是插件最常用的词汇，直接在这里再导出一次，
// 插件 crate 里只需要 `use melody_plugin_sdk::*;` 一行。
pub use melody_plugin_api::{
    apply_patches, AccordionItem, BreadcrumbItem, ButtonStyle, ColorToken, ControlSize, DrawCmd,
    ListItem, Point, RadiusToken, RuntimeTier, SettingValue, SettingsValues, Spacing,
    SplitDirection, StackAlign, StackJustify, TabSpec, TextAlign, TextSize, TextStyle, TextWeight,
    TransitionKind, TreeAction, TreeNode, UiEvent, ViewError, ViewNode, ViewPatchOp,
    ViewSelectOption,
};

/// 把 [`Plugin`] 实现导出成宿主 ABI 要求的 8 个 WASM 符号。
///
/// 每个插件 crate 只调用一次（放在 `lib.rs` 末尾）。
///
/// ```ignore
/// melody_plugin_sdk::export_plugin!(MyPlugin);
/// ```
///
/// 生成的符号与宿主 `melody_plugin_host::abi` 一一对应：
/// `plugin_alloc` / `plugin_dealloc` / `plugin_start` / `plugin_render` /
/// `plugin_dispatch` / `plugin_settings_changed` / `plugin_invoke` / `plugin_stop`。
#[macro_export]
macro_rules! export_plugin {
    ($plugin:ty) => {
        /// 宿主写入调用上下文用的缓冲区（见 [`melody_plugin_sdk::entry::alloc`]）。
        #[no_mangle]
        pub extern "C" fn plugin_alloc(len: u32) -> u32 {
            $crate::entry::alloc(len)
        }

        /// 宿主复制完返回值后归还缓冲；SDK 的缓冲原地复用，因此这里是 no-op。
        #[no_mangle]
        pub extern "C" fn plugin_dealloc(_ptr: u32, _len: u32) {}

        /// `plugin_start`。
        #[no_mangle]
        pub extern "C" fn plugin_start(ptr: u32, len: u32) -> i64 {
            $crate::entry::start::<$plugin>(ptr, len)
        }

        /// `plugin_render`。
        #[no_mangle]
        pub extern "C" fn plugin_render(ptr: u32, len: u32) -> i64 {
            $crate::entry::render(ptr, len)
        }

        /// `plugin_dispatch`。
        #[no_mangle]
        pub extern "C" fn plugin_dispatch(ptr: u32, len: u32) -> i64 {
            $crate::entry::dispatch(ptr, len)
        }

        /// `plugin_settings_changed`。
        #[no_mangle]
        pub extern "C" fn plugin_settings_changed(ptr: u32, len: u32) -> i64 {
            $crate::entry::settings_changed(ptr, len)
        }

        /// `plugin_invoke`：能力总线的接收侧。
        #[no_mangle]
        pub extern "C" fn plugin_invoke(ptr: u32, len: u32) -> i64 {
            $crate::entry::invoke(ptr, len)
        }

        /// `plugin_stop`。
        #[no_mangle]
        pub extern "C" fn plugin_stop() {
            $crate::entry::stop()
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reexported_protocol_types_match_the_host_contract() {
        assert_eq!(ABI_VERSION, 1);
        assert_eq!(Module::Bus.name(), "host:bus");
        // 常用类型的路径稳定（插件 crate 依赖这些再导出）。
        let item = ListItem {
            id: "a".to_string(),
            title: "a.md".to_string(),
            subtitle: None,
            icon: Some("file".to_string()),
        };
        assert_eq!(item.id, "a");
        assert_eq!(ColorToken::Primary.id(), "primary");
        assert_eq!(Spacing::Md.value(), 12.0);
        assert_eq!(TextSize::Base.value(), 14.0);
        assert_eq!(ButtonStyle::Primary, ButtonStyle::Primary);
        assert!(CapabilityError::bad_params("x").to_json().is_object());
        assert!(HostError::new("code", "msg").message() == "msg");

        // UI v2 协议类型同样在 SDK 根级可用，插件只需 `use melody_plugin_sdk::*;`。
        assert_eq!(StackJustify::Between, StackJustify::Between);
        assert!(RadiusToken::Full.value() >= 128.0);
        assert!(ControlSize::Sm.height() < ControlSize::Lg.height());
        assert_eq!(TransitionKind::Forward, TransitionKind::Forward);
        let option = ViewSelectOption {
            value: "a".to_string(),
            label: "A".to_string(),
        };
        assert_eq!(option.value, "a");
        let crumb = BreadcrumbItem {
            id: "home".to_string(),
            label: "首页".to_string(),
        };
        assert_eq!(crumb.id, "home");
        let spec = TabSpec {
            id: "all".to_string(),
            label: "全部".to_string(),
            badge: None,
            closable: false,
            dirty: false,
        };
        assert!(spec.badge.is_none());
        let entry = AccordionItem {
            id: "q1".to_string(),
            title: "问题".to_string(),
            expanded: false,
            content: Box::new(ViewNode::text("答案")),
        };
        assert!(!entry.expanded);

        // UI v3 协议类型同样在 SDK 根级可用。
        assert_eq!(RuntimeTier::default(), RuntimeTier::Wasm);
        assert_eq!(SplitDirection::default(), SplitDirection::Horizontal);
        let op = ViewPatchOp::AppendText {
            id: "log".to_string(),
            delta: "\n".to_string(),
        };
        assert_eq!(op.kind(), "append_text");
        let mut tree = ViewNode::Text {
            id: None,
            content: "a".to_string(),
            style: TextStyle::default(),
        };
        // 根节点没有 id，补丁必须明确报错而不是静默失败。
        assert!(matches!(
            apply_patches(&mut tree, &[op]),
            Err(ViewError::PatchNodeNotFound(_))
        ));
    }
}
