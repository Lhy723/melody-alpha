//! 插件 → 宿主的 WASM 导入声明。
//!
//! # 为什么这个模块允许 `unsafe`
//!
//! 宿主 ABI（见 `melody_plugin_host::abi`）规定每个能力是一个 WASM 模块
//! （`host:kv` / `host:fs` / …），模块里只有一个函数 `call`。Rust 里声明并调用
//! `extern "C"` 导入**只能**走 `unsafe`，没有任何安全替代品；把插件改成「不调用
//! 宿主能力」又会直接废掉 `fs` / `kv` / `bus` 这些能力本身。
//!
//! 因此整个 SDK 只在这里放开 `unsafe_code`：
//! - 只有一个 [`call_raw`]，它把「指针 → `u32`」与一次导入调用包在一次 `unsafe`
//!   里，函数签名与宿主 ABI 逐字对应；
//! - 指针只来自 `&[u8]` 的值拷贝（WASM32 上指针就是 `u32`），宿主只在调用期间
//!   读写自己的线性内存，不存在跨边界的生命周期；
//! - 所有返回值都被 [`crate::host`] 当作不可信的整数处理（负数是「缓冲区不够」），
//!   不在这里解引用任何宿主给出的地址。
#![allow(unsafe_code)]

/// 当前 ABI 版本（与宿主 `melody_plugin_host::abi::ABI_VERSION` 保持一致）。
pub const ABI_VERSION: u32 = 1;

/// 宿主 `host:*` 模块与它的 `call` 函数名。
pub const HOST_FUNC_CALL: &str = "call";

/// 插件可以调用的宿主能力模块。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Module {
    /// `host:kv`
    Kv,
    /// `host:fs`
    Fs,
    /// `host:http`
    Http,
    /// `host:notifications`
    Notifications,
    /// `host:bus`
    Bus,
    /// `host:settings`
    Settings,
}

impl Module {
    /// WASM 模块名（与宿主 ABI 一字不差）。
    pub fn name(self) -> &'static str {
        match self {
            Self::Kv => "host:kv",
            Self::Fs => "host:fs",
            Self::Http => "host:http",
            Self::Notifications => "host:notifications",
            Self::Bus => "host:bus",
            Self::Settings => "host:settings",
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod imports {
    #[link(wasm_import_module = "host:kv")]
    extern "C" {
        /// 宿主侧函数名恒为 `call`（见 `melody_plugin_host::abi::HOST_FUNC_CALL`）。
        #[link_name = "call"]
        pub fn kv(req_ptr: u32, req_len: u32, out_ptr: u32, out_cap: u32) -> i32;
    }

    #[link(wasm_import_module = "host:fs")]
    extern "C" {
        /// 宿主侧函数名恒为 `call`（见 `melody_plugin_host::abi::HOST_FUNC_CALL`）。
        #[link_name = "call"]
        pub fn fs(req_ptr: u32, req_len: u32, out_ptr: u32, out_cap: u32) -> i32;
    }

    #[link(wasm_import_module = "host:http")]
    extern "C" {
        /// 宿主侧函数名恒为 `call`（见 `melody_plugin_host::abi::HOST_FUNC_CALL`）。
        #[link_name = "call"]
        pub fn http(req_ptr: u32, req_len: u32, out_ptr: u32, out_cap: u32) -> i32;
    }

    #[link(wasm_import_module = "host:notifications")]
    extern "C" {
        /// 宿主侧函数名恒为 `call`（见 `melody_plugin_host::abi::HOST_FUNC_CALL`）。
        #[link_name = "call"]
        pub fn notifications(req_ptr: u32, req_len: u32, out_ptr: u32, out_cap: u32) -> i32;
    }

    #[link(wasm_import_module = "host:bus")]
    extern "C" {
        /// 宿主侧函数名恒为 `call`（见 `melody_plugin_host::abi::HOST_FUNC_CALL`）。
        #[link_name = "call"]
        pub fn bus(req_ptr: u32, req_len: u32, out_ptr: u32, out_cap: u32) -> i32;
    }

    #[link(wasm_import_module = "host:settings")]
    extern "C" {
        /// 宿主侧函数名恒为 `call`（见 `melody_plugin_host::abi::HOST_FUNC_CALL`）。
        #[link_name = "call"]
        pub fn settings(req_ptr: u32, req_len: u32, out_ptr: u32, out_cap: u32) -> i32;
    }
}

/// 调用一个宿主能力，返回宿主写入的字节数（`<0` 表示缓冲区不足 / 协议错误）。
///
/// 这是整个 SDK 唯一的 `unsafe` 调用点。
#[cfg(target_arch = "wasm32")]
pub fn call_raw(module: Module, request: &[u8], out_ptr: u32, out_cap: u32) -> i32 {
    let req_ptr = request.as_ptr() as u32;
    let req_len = request.len().min(u32::MAX as usize) as u32;
    // SAFETY：签名与宿主 `abi::HOST_FUNC_CALL` 完全一致；`req_ptr`/`req_len`
    // 来自本次调用期间仍然存活的 `request` 切片，`out_ptr`/`out_cap` 是插件
    // 自己预留的线性内存区域，宿主只在这段范围内写入。
    unsafe {
        match module {
            Module::Kv => imports::kv(req_ptr, req_len, out_ptr, out_cap),
            Module::Fs => imports::fs(req_ptr, req_len, out_ptr, out_cap),
            Module::Http => imports::http(req_ptr, req_len, out_ptr, out_cap),
            Module::Notifications => imports::notifications(req_ptr, req_len, out_ptr, out_cap),
            Module::Bus => imports::bus(req_ptr, req_len, out_ptr, out_cap),
            Module::Settings => imports::settings(req_ptr, req_len, out_ptr, out_cap),
        }
    }
}

/// 非 WASM 目标（宿主侧单元测试、`cargo clippy`）没有宿主导入：
/// 一律返回 `-1`（协议级错误），让调用方走「能力不可用」分支。
#[cfg(not(target_arch = "wasm32"))]
pub fn call_raw(module: Module, _request: &[u8], _out_ptr: u32, _out_cap: u32) -> i32 {
    let _ = module;
    -1
}

/// 当前编译目标是否真的具备宿主导入。
pub const IS_WASM_TARGET: bool = cfg!(target_arch = "wasm32");

/// 把 `(ptr, len)` 打包成宿主期望的 64 位返回值。
pub fn pack(ptr: u32, len: u32) -> i64 {
    (((ptr as u64) << 32) | (len as u64)) as i64
}
