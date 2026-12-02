//! ABI 导出层：线性内存缓冲、插件状态槽与 8 个 `plugin_*` 导出的实现。
//!
//! 插件作者不会直接调用这里 —— [`crate::export_plugin!`] 会把它们粘成 WASM 导出。
//!
//! # 内存策略（零分配器、零泄漏）
//!
//! 宿主对每个插件的调用顺序固定为
//! `plugin_alloc(len)` → 写入上下文 → `plugin_*` → 读取返回值 → `plugin_dealloc`。
//!
//! 这里用两块可复用的 `Vec<u8>` 承接：
//! - [`INPUT`]：`plugin_alloc` 按需扩容并返回裸指针，导出函数再从同一块缓冲读上下文；
//! - [`OUTPUT`]：返回值直接写在这里并返回 `(ptr, len)`，宿主复制后调用
//!   `plugin_dealloc`，我们把它当 no-op（缓冲下次调用原地复用）。
//!
//! 这样每次渲染都不需要 `malloc/free`，也不会在长时间运行的界面里泄漏线性内存；
//! 插件之间、调用之间互不共享状态（每个 `.wasm` 实例有自己的一份缓冲）。

use std::cell::RefCell;

use melody_plugin_api::UiEvent;
use serde_json::Value;

use crate::{
    context::Context,
    ffi,
    plugin::{CapabilityError, Plugin},
};

thread_local! {
    /// 宿主写入调用上下文的缓冲（`plugin_alloc` 返回它的裸指针）。
    static INPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    /// 插件返回值的缓冲（宿主复制后调用 `plugin_dealloc`，这里是 no-op）。
    static OUTPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    /// 宿主能力响应的中转缓冲。
    static HOST_BUFFER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    /// 插件实例（`plugin_start` 建立，`plugin_stop` 释放）。
    static STATE: RefCell<Option<Box<dyn Plugin>>> = const { RefCell::new(None) };
}

// ---------------------------------------------------------------------------
// 线性内存缓冲
// ---------------------------------------------------------------------------

/// `plugin_alloc(len) -> ptr` 的实现。
pub fn alloc(len: u32) -> u32 {
    let len = len as usize;
    INPUT.with(|buffer| {
        let mut buffer = buffer.borrow_mut();
        buffer.clear();
        buffer.resize(len, 0);
        buffer.as_ptr() as u32
    })
}

/// 读取宿主写在 [`INPUT`] 里的调用上下文。
///
/// `ptr` 只做诊断用途：它一定是上一次 `plugin_alloc` 返回的 `INPUT` 起始地址
/// （宿主在 `plugin_alloc` 与导出调用之间只写内存、不重入），因此这里按 `len`
/// 取前缀即可；长度越界时返回 `None` 而不是 panic。
fn read_input(_ptr: u32, len: u32) -> Option<String> {
    let len = len as usize;
    INPUT.with(|buffer| {
        let buffer = buffer.borrow();
        let bytes = buffer.get(..len)?;
        Some(String::from_utf8_lossy(bytes).into_owned())
    })
}

fn write_output(text: &str) -> i64 {
    if text.is_empty() {
        return 0;
    }
    OUTPUT.with(|buffer| {
        let mut buffer = buffer.borrow_mut();
        buffer.clear();
        buffer.extend_from_slice(text.as_bytes());
        ffi::pack(buffer.as_ptr() as u32, text.len() as u32)
    })
}

/// 预留一块宿主响应缓冲，并把它的裸指针交给 `f`。
pub fn with_host_buffer<R>(capacity: usize, f: impl FnOnce(u32) -> R) -> R {
    HOST_BUFFER.with(|buffer| {
        let mut buffer = buffer.borrow_mut();
        buffer.clear();
        buffer.resize(capacity, 0);
        f(buffer.as_ptr() as u32)
    })
}

/// 复制宿主写进响应缓冲的 `len` 字节。
pub fn copy_host_buffer(len: usize) -> String {
    HOST_BUFFER.with(|buffer| {
        let buffer = buffer.borrow();
        let end = len.min(buffer.len());
        String::from_utf8_lossy(&buffer[..end]).into_owned()
    })
}

// ---------------------------------------------------------------------------
// 调用封装
// ---------------------------------------------------------------------------

fn to_json<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
}

fn input_context(ptr: u32, len: u32) -> Option<Context> {
    Context::parse(&read_input(ptr, len)?)
}

fn respond(
    ptr: u32,
    len: u32,
    handle: impl FnOnce(&mut dyn Plugin, &Context) -> Option<String>,
) -> i64 {
    let Some(context) = input_context(ptr, len) else {
        return 0;
    };
    let text = STATE.with(|state| {
        let Ok(mut slot) = state.try_borrow_mut() else {
            // 理论上不可能（宿主对同一实例串行调用）；真发生了也绝不能 panic。
            return None;
        };
        let plugin = slot.as_mut()?;
        handle(plugin.as_mut(), &context)
    });
    match text {
        Some(text) => write_output(&text),
        None => 0,
    }
}

/// `plugin_start(ptr, len)`：首次调用建实例，随后每次开始都复位到已有状态。
pub fn start<S: Plugin + Default>(ptr: u32, len: u32) -> i64 {
    let Some(context) = input_context(ptr, len) else {
        return 0;
    };
    STATE.with(|state| {
        let Ok(mut slot) = state.try_borrow_mut() else {
            return;
        };
        if slot.is_none() {
            *slot = Some(Box::new(S::default()));
        }
        if let Some(plugin) = slot.as_mut() {
            plugin.on_start(&context);
        }
    });
    0
}

/// `plugin_render(ptr, len)`：总是返回一棵视图树。
pub fn render(ptr: u32, len: u32) -> i64 {
    respond(ptr, len, |plugin, context| {
        Some(to_json(&plugin.render(context)))
    })
}

/// `plugin_dispatch(ptr, len)`：没有状态变化时返回 `(0, 0)`。
pub fn dispatch(ptr: u32, len: u32) -> i64 {
    respond(ptr, len, |plugin, context| {
        let event: UiEvent = context.event()?;
        plugin.dispatch(context, &event).map(|view| to_json(&view))
    })
}

/// `plugin_settings_changed(ptr, len)`。
pub fn settings_changed(ptr: u32, len: u32) -> i64 {
    respond(ptr, len, |plugin, context| {
        plugin
            .on_settings_changed(context)
            .map(|view| to_json(&view))
    })
}

/// `plugin_invoke(ptr, len)`：能力总线的目标侧。
pub fn invoke(ptr: u32, len: u32) -> i64 {
    respond(ptr, len, |plugin, context| {
        let method = context.method().to_string();
        let params = context.params().clone();
        let result: Result<Value, CapabilityError> = plugin.invoke(context, &method, &params);
        Some(match result {
            Ok(value) => to_json(&value),
            Err(error) => to_json(&error.to_json()),
        })
    })
}

/// `plugin_stop()`：释放插件状态。
pub fn stop() {
    STATE.with(|state| {
        let Ok(mut slot) = state.try_borrow_mut() else {
            return;
        };
        if let Some(mut plugin) = slot.take() {
            plugin.on_stop();
        }
    });
}

/// 是否存在活着的插件实例（诊断用）。
pub fn is_started() -> bool {
    STATE.with(|state| {
        state
            .try_borrow()
            .map(|slot| slot.is_some())
            .unwrap_or(false)
    })
}

#[cfg(test)]
mod tests {
    use super::{alloc, is_started, read_input};
    use melody_plugin_api::{TextSize, ViewNode};

    #[test]
    fn input_buffer_is_reused_and_readable() {
        let ptr = alloc(5);
        assert!(ptr > 0);
        let text = read_input(ptr, 5).unwrap_or_default();
        assert_eq!(text.len(), 5);
        // 第二次分配会复用同一块缓冲，长度按需变化。
        let ptr2 = alloc(2);
        assert_eq!(read_input(ptr2, 2).map(|text| text.len()), Some(2));
        assert!(read_input(ptr2, 9_999_999).is_none());
        assert!(!is_started());
        assert_eq!(ViewNode::text("x").kind(), "text");
        assert_eq!(TextSize::Title.value(), 28.0);
    }
}
