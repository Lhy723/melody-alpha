//! Wasmtime 运行时：引擎配置、资源上限、Host API 导入与 trap 隔离。
//!
//! # 隔离模型
//!
//! - **指令配额（fuel）**：每次跨边界调用前 `Store::set_fuel(N)`。插件写出死循环
//!   时会在耗尽 fuel 时被 wasmtime 以 `Trap::OutOfFuel` 打断，宿主把这次调用判定
//!   为失败并让插件进入 `Faulted`。fuel 是确定性的，因此可以在单元测试里稳定复现；
//! - **墙钟预算**：燃料只约束 CPU，不约束宿主导入里的 I/O。每次调用前后都记录
//!   耗时，超出预算（默认 2s）同样判定为超时；`host:http` 本身是异步作业，
//!   不会把网络等待塞进调用栈；
//! - **内存上限**：`StoreLimits` 限制线性内存、实例与表数量，防止「一次 `grow`
//!   吃掉整机内存」；
//! - **panic → trap**：插件（Rust 编译到 wasm32）里的 panic 会编译成
//!   `unreachable`，表现为 `Trap::UnreachableCodeReached`；宿主侧代码刻意不用
//!   `unwrap` / `expect` / 越界索引，因此宿主函数不会 panic 穿过 wasm 栈。
//!
//! # 为什么不用 epoch interruption
//!
//! epoch 需要一个后台线程周期性 `Engine::increment_epoch()`。那条线程即使只是
//! `sleep` 也会让空闲态的调度器从「完全静止」变成「每 N 毫秒唤醒一次」，
//! 与本工程「空闲 CPU 0.0%」的红线冲突。fuel 是纯计量的，不需要任何后台线程。

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use wasmtime::{
    Caller, Config, Engine, Extern, Instance, Linker, Memory, Module, Store, StoreLimits,
    StoreLimitsBuilder, Trap, TypedFunc,
};

use crate::{
    abi,
    error::{HostApiError, PluginHostError},
    host_api::{Capability, HostApi},
};

/// 单次调用的默认指令配额。
///
/// 200M 条 wasm 指令大约对应 1–2 秒的纯计算，足够渲染一个几千节点的视图或
/// 解析一份几十 KiB 的 Markdown；写成死循环则会稳定撞上配额。
pub const DEFAULT_FUEL_PER_CALL: u64 = 200_000_000;
/// 单次调用的默认墙钟预算。
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(2);
/// 单个插件实例的线性内存上限（256 MiB）。
pub const DEFAULT_MAX_MEMORY_BYTES: usize = 256 * 1024 * 1024;
/// 调用上下文 JSON 的字节上限。
pub const MAX_CONTEXT_BYTES: usize = 512 * 1024;
/// 插件返回值的字节上限。
pub const MAX_GUEST_RESULT_BYTES: usize = 1024 * 1024;
/// 实例化时预置的 fuel（覆盖 start 段与数据段初始化）。
const INSTANTIATE_FUEL: u64 = DEFAULT_FUEL_PER_CALL;

/// 单次调用的预算。
#[derive(Clone, Copy, Debug)]
pub struct CallLimits {
    /// 指令配额。
    pub fuel: u64,
    /// 墙钟预算。
    pub timeout: Duration,
}

impl Default for CallLimits {
    fn default() -> Self {
        Self {
            fuel: DEFAULT_FUEL_PER_CALL,
            timeout: DEFAULT_CALL_TIMEOUT,
        }
    }
}

/// `Store` 的宿主数据。
pub struct StoreState {
    /// 该插件的 Host API 视图。
    pub api: Arc<HostApi>,
    /// 资源上限（`Store::limiter` 从中取）。
    pub limits: StoreLimits,
    /// 当前调用的墙钟截止时间（`None` 表示不限制）。
    pub deadline: Option<Instant>,
}

/// 一个已经实例化的插件。
pub struct LiveInstance {
    store: Store<StoreState>,
    instance: Instance,
    memory: Memory,
}

impl std::fmt::Debug for LiveInstance {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LiveInstance")
            .field("plugin", &self.store.data().api.plugin_id())
            .finish_non_exhaustive()
    }
}

/// 创建已按沙箱红线配置好的引擎。
pub fn build_engine() -> Result<Engine, PluginHostError> {
    let mut config = Config::new();
    // 指令配额：唯一的「主动中断」手段，无后台线程。
    config.consume_fuel(true);
    // trap 时不需要 wasm backtrace（体积 + 泄露宿主路径），宿主自己提供错误文案。
    config.wasm_backtrace_max_frames(None);
    // wasm 栈上限 1 MiB：比默认值更紧，深递归会以 trap 而不是宿主栈溢出收场。
    config.max_wasm_stack(1024 * 1024);
    Engine::new(&config)
        .map_err(|error| PluginHostError::Backend(format!("创建 WASM 引擎失败：{error}")))
}

/// 创建带全部 `host:*` 导入的链接器。
pub fn build_linker(engine: &Engine) -> Result<Linker<StoreState>, PluginHostError> {
    let mut linker = Linker::new(engine);
    for capability in Capability::ALL {
        linker
            .func_wrap(
                capability.module(),
                abi::HOST_FUNC_CALL,
                move |mut caller: Caller<'_, StoreState>,
                      request_ptr: u32,
                      request_len: u32,
                      out_ptr: u32,
                      out_cap: u32|
                      -> i32 {
                    dispatch_host_call(
                        &mut caller,
                        capability,
                        request_ptr,
                        request_len,
                        out_ptr,
                        out_cap,
                    )
                },
            )
            .map_err(|error| {
                PluginHostError::Backend(format!(
                    "注册导入 `{}::{}` 失败：{error}",
                    capability.module(),
                    abi::HOST_FUNC_CALL
                ))
            })?;
    }
    Ok(linker)
}

/// 导入函数的统一实现：读请求 → Host API → 写响应。
fn dispatch_host_call(
    caller: &mut Caller<'_, StoreState>,
    capability: Capability,
    request_ptr: u32,
    request_len: u32,
    out_ptr: u32,
    out_cap: u32,
) -> i32 {
    let Some(memory) = guest_memory(caller) else {
        tracing::error!(
            plugin = %caller.data().api.plugin_id(),
            capability = capability.id(),
            "WASM 未导出 memory，拒绝 Host API 调用"
        );
        return -1;
    };
    // 墙钟熔断：燃料只能打断 CPU 循环，管不住宿主导入里的慢 I/O。
    // 每次导入前检查截止时间，超时就拒绝继续（插件仍然可以自己收尾返回）。
    if let Some(deadline) = caller.data().deadline {
        if Instant::now() > deadline {
            let error = HostApiError::Timeout(Instant::now().saturating_duration_since(deadline));
            let envelope = abi::error_envelope(&error);
            return write_guest_bytes(caller, &memory, out_ptr, out_cap, envelope.as_bytes());
        }
    }
    let request = read_guest_bytes(memory, caller, request_ptr, request_len, MAX_CONTEXT_BYTES);
    let envelope = match request.and_then(|bytes| {
        String::from_utf8(bytes).map_err(|_| HostApiError::BadRequest("请求不是 UTF-8".to_string()))
    }) {
        Ok(text) => caller.data().api.call_envelope(capability, &text),
        Err(error) => abi::error_envelope(&error),
    };
    write_guest_bytes(caller, &memory, out_ptr, out_cap, envelope.as_bytes())
}

fn guest_memory(caller: &mut Caller<'_, StoreState>) -> Option<Memory> {
    caller
        .get_export(abi::GUEST_MEMORY)
        .and_then(Extern::into_memory)
}

fn read_guest_bytes(
    memory: Memory,
    caller: &Caller<'_, StoreState>,
    ptr: u32,
    len: u32,
    max: usize,
) -> Result<Vec<u8>, HostApiError> {
    let len = len as usize;
    if len > max {
        return Err(HostApiError::BadRequest(format!(
            "请求长度 {len} 超过上限 {max}"
        )));
    }
    let start = ptr as usize;
    let end = start
        .checked_add(len)
        .ok_or_else(|| HostApiError::BadRequest("请求指针溢出".to_string()))?;
    let data = memory.data(caller);
    data.get(start..end)
        .map(<[u8]>::to_vec)
        .ok_or_else(|| HostApiError::BadRequest("请求指针越界".to_string()))
}

fn write_guest_bytes(
    caller: &mut Caller<'_, StoreState>,
    memory: &Memory,
    out_ptr: u32,
    out_cap: u32,
    bytes: &[u8],
) -> i32 {
    let capacity = out_cap as usize;
    if bytes.len() > capacity {
        // 负数 = 所需容量，插件扩容后重试。
        let needed = bytes.len().min(i32::MAX as usize) as i32;
        return -needed.max(1);
    }
    match memory.write(&mut *caller, out_ptr as usize, bytes) {
        Ok(()) => bytes.len().min(i32::MAX as usize) as i32,
        Err(error) => {
            tracing::warn!(%error, "写入插件内存失败");
            -1
        }
    }
}

/// 实例化一个插件。
pub fn instantiate(
    engine: &Engine,
    linker: &Linker<StoreState>,
    module: &Module,
    api: Arc<HostApi>,
    max_memory_bytes: usize,
) -> Result<LiveInstance, PluginHostError> {
    let limits = StoreLimitsBuilder::new()
        .memory_size(max_memory_bytes)
        .instances(1)
        .memories(1)
        .tables(2)
        .build();
    let plugin_id = api.plugin_id().to_string();
    let mut store = Store::new(
        engine,
        StoreState {
            api,
            limits,
            deadline: None,
        },
    );
    store.limiter(|state| &mut state.limits);
    store.set_fuel(INSTANTIATE_FUEL).map_err(|error| {
        PluginHostError::Backend(format!("插件 `{plugin_id}` 初始化 fuel 失败：{error}"))
    })?;

    let instance = linker.instantiate(&mut store, module).map_err(|error| {
        PluginHostError::Backend(format!("插件 `{plugin_id}` 实例化失败：{error}"))
    })?;
    let Some(memory) = instance.get_memory(&mut store, abi::GUEST_MEMORY) else {
        return Err(PluginHostError::Backend(format!(
            "插件 `{plugin_id}` 必须导出线性内存 `{}`",
            abi::GUEST_MEMORY
        )));
    };
    if instance
        .get_typed_func::<(u32,), u32>(&mut store, abi::GUEST_ALLOC)
        .is_err()
    {
        return Err(PluginHostError::Backend(format!(
            "插件 `{plugin_id}` 必须导出 `{}(len: i32) -> i32`，宿主用它写入调用上下文",
            abi::GUEST_ALLOC
        )));
    }
    Ok(LiveInstance {
        store,
        instance,
        memory,
    })
}

impl LiveInstance {
    /// 调用 `plugin_*(ptr, len) -> i64` 形态的导出。
    ///
    /// 返回 `Ok(None)` 表示插件没有导出该函数，或返回 `(0, 0)`。
    pub fn call_export(
        &mut self,
        export: &str,
        context: &str,
        limits: CallLimits,
    ) -> Result<Option<String>, PluginHostError> {
        if context.len() > MAX_CONTEXT_BYTES {
            return Err(PluginHostError::Backend(format!(
                "调用上下文 {} 字节超过上限 {MAX_CONTEXT_BYTES}",
                context.len()
            )));
        }
        let Some(function) = self.instance.get_func(&mut self.store, export) else {
            return Ok(None);
        };
        let function = function
            .typed::<(u32, u32), i64>(&self.store)
            .map_err(|_| {
                PluginHostError::Backend(format!("导出 `{export}` 的签名必须是 (i32, i32) -> i64"))
            })?;
        let alloc = self.alloc_function()?;
        let start = Instant::now();
        let deadline = if limits.timeout > Duration::ZERO {
            Some(start + limits.timeout)
        } else {
            None
        };
        self.store.data_mut().deadline = deadline;
        self.store
            .set_fuel(limits.fuel)
            .map_err(|error| PluginHostError::Backend(format!("设置 fuel 失败：{error}")))?;

        let len = u32::try_from(context.len())
            .map_err(|_| PluginHostError::Backend("调用上下文过长".to_string()))?;
        let ptr = alloc
            .call(&mut self.store, (len,))
            .map_err(|error| map_call_error(error, start.elapsed(), limits.timeout))?;
        if ptr == 0 && len > 0 {
            return Err(PluginHostError::Backend(
                "`plugin_alloc` 返回了空指针".to_string(),
            ));
        }
        self.memory
            .write(&mut self.store, ptr as usize, context.as_bytes())
            .map_err(|error| PluginHostError::Backend(format!("写入插件上下文失败：{error}")))?;

        let packed = function
            .call(&mut self.store, (ptr, len))
            .map_err(|error| map_call_error(error, start.elapsed(), limits.timeout))?;
        self.store.data_mut().deadline = None;
        // 观测用的 fuel 消耗（`trace` 级，默认关闭，不影响运行时开销）。
        let remaining = self.store.get_fuel().unwrap_or_default();
        tracing::trace!(
            plugin = %self.store.data().api.plugin_id(),
            export,
            fuel_used = limits.fuel.saturating_sub(remaining),
            "插件调用完成"
        );
        let elapsed = start.elapsed();
        if limits.timeout > Duration::ZERO && elapsed > limits.timeout {
            return Err(PluginHostError::Backend(format!(
                "单次调用耗时 {elapsed:?} 超过上限 {:?}",
                limits.timeout
            )));
        }

        let (out_ptr, out_len) = abi::unpack(packed);
        if out_len == 0 {
            return Ok(None);
        }
        let out_len = out_len as usize;
        if out_len > MAX_GUEST_RESULT_BYTES {
            return Err(PluginHostError::Backend(format!(
                "插件返回值 {out_len} 字节超过上限 {MAX_GUEST_RESULT_BYTES}"
            )));
        }
        let start_index = out_ptr as usize;
        let end = start_index
            .checked_add(out_len)
            .ok_or_else(|| PluginHostError::Backend("返回值指针溢出".to_string()))?;
        let text = {
            let data = self.memory.data(&self.store);
            let bytes = data
                .get(start_index..end)
                .ok_or_else(|| PluginHostError::Backend("插件返回的指针越界".to_string()))?;
            String::from_utf8(bytes.to_vec())
                .map_err(|_| PluginHostError::Backend("插件返回值不是 UTF-8".to_string()))?
        };
        self.dealloc(out_ptr, out_len as u32);
        Ok(Some(text))
    }

    /// 调用无参数的 `plugin_stop` 形态导出；未导出时视为成功。
    pub fn call_void(&mut self, export: &str, limits: CallLimits) -> Result<(), PluginHostError> {
        let Some(function) = self.instance.get_func(&mut self.store, export) else {
            return Ok(());
        };
        let function = function.typed::<(), ()>(&self.store).map_err(|_| {
            PluginHostError::Backend(format!("导出 `{export}` 的签名必须是 () -> ()"))
        })?;
        let start = Instant::now();
        self.store.data_mut().deadline = if limits.timeout > Duration::ZERO {
            Some(start + limits.timeout)
        } else {
            None
        };
        self.store
            .set_fuel(limits.fuel)
            .map_err(|error| PluginHostError::Backend(format!("设置 fuel 失败：{error}")))?;
        function
            .call(&mut self.store, ())
            .map_err(|error| map_call_error(error, start.elapsed(), limits.timeout))
    }

    fn alloc_function(&mut self) -> Result<TypedFunc<(u32,), u32>, PluginHostError> {
        self.instance
            .get_typed_func::<(u32,), u32>(&mut self.store, abi::GUEST_ALLOC)
            .map_err(|_| {
                PluginHostError::Backend(format!(
                    "插件必须导出 `{}(len: i32) -> i32`",
                    abi::GUEST_ALLOC
                ))
            })
    }

    fn dealloc(&mut self, ptr: u32, len: u32) {
        // 归还失败不影响结果：插件也可以自己管理这块内存。
        let Ok(dealloc) = self
            .instance
            .get_typed_func::<(u32, u32), ()>(&mut self.store, abi::GUEST_DEALLOC)
        else {
            return;
        };
        if let Err(error) = dealloc.call(&mut self.store, (ptr, len)) {
            tracing::debug!(%error, "plugin_dealloc 失败（已忽略）");
        }
    }

    /// 清空能力总线绑定（停机时调用；授权目录来自设置，保持不变）。
    pub fn detach_bus(&mut self) {
        self.store.data().api.set_bus(None);
    }
}

/// 把 wasmtime 的错误翻译成面向用户的失败原因。
fn map_call_error(error: wasmtime::Error, elapsed: Duration, budget: Duration) -> PluginHostError {
    if budget > Duration::ZERO && elapsed > budget {
        return PluginHostError::Backend(format!(
            "插件调用超时：耗时 {elapsed:?} 超过上限 {budget:?}"
        ));
    }
    let reason = match error.downcast_ref::<Trap>() {
        Some(Trap::OutOfFuel) => "指令配额耗尽（疑似死循环），宿主已强行中断".to_string(),
        Some(Trap::UnreachableCodeReached) => {
            "插件内部崩溃（wasm `unreachable` / panic）".to_string()
        }
        Some(Trap::MemoryOutOfBounds) => "插件访问了越界内存".to_string(),
        Some(Trap::StackOverflow) => "插件调用栈溢出".to_string(),
        Some(trap) => format!("插件触发 wasm trap：{trap}"),
        None => format!("插件执行失败：{error}"),
    };
    PluginHostError::Backend(reason)
}
