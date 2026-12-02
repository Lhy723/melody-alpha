//! WASM 沙箱端到端测试：加载、渲染、trap / 超时隔离、Host 权限拦截与热重载。
//!
//! 所有测试模块都用最小 WAT 手写（不依赖 Rust 插件 SDK），这样断言的是**运行时
//! 契约本身**，而不是某个 SDK 的实现细节。

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use melody_core::plugin::{load_plugin_package, CapabilityBus, DiscoveredPlugin, HOST_CALLER_ID};
use melody_plugin_api::{SettingsValues, ViewNode};
use melody_plugin_host::{
    KvStore, PluginBackend, PluginHostError, WasmPluginBackend, WasmPluginConfig,
};
use tempfile::TempDir;

type TestResult = Result<(), Box<dyn std::error::Error>>;

// ---------------------------------------------------------------------------
// 测试用插件包
// ---------------------------------------------------------------------------

fn manifest_toml(id: &str, permissions: &str, exports: &[&str]) -> String {
    let mut text = format!(
        r#"id = "{id}"
name = "沙箱插件"
version = "0.1.0"
description = "WASM 沙箱测试"
entry = "plugin.wasm"

[navigation]
icon = "puzzle"
label = "沙箱"
order = 100

[permissions]
{permissions}
"#
    );
    for method in exports {
        text.push_str(&format!(
            "\n[[exports]]\nmethod = \"{method}\"\ntitle = \"{method}\"\n"
        ));
    }
    text
}

fn write_package(
    root: &Path,
    id: &str,
    permissions: &str,
    exports: &[&str],
    wasm: &[u8],
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let dir = root.join("plugins").join(id);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(
        dir.join("plugin.toml"),
        manifest_toml(id, permissions, exports),
    )?;
    std::fs::write(dir.join("plugin.wasm"), wasm)?;
    Ok(dir)
}

fn discovered(package: &Path) -> Result<DiscoveredPlugin, Box<dyn std::error::Error>> {
    Ok(load_plugin_package(package)?)
}

// ---------------------------------------------------------------------------
// 最小 WAT 模块
// ---------------------------------------------------------------------------

fn escape_for_wat(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// 只导出 `memory` + `plugin_alloc` + 固定视图的 `plugin_render`。
fn wat_render(view_json: &str) -> String {
    format!(
        r#"(module
  (memory (export "memory") 4)
  (global $bump (mut i32) (i32.const 100000))
  (data (i32.const 1024) "{view}")
  (func (export "plugin_alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $bump))
    (global.set $bump (i32.add (local.get $ptr) (i32.add (local.get $len) (i32.const 16))))
    (local.get $ptr))
  (func (export "plugin_render") (param $ctx_ptr i32) (param $ctx_len i32) (result i64)
    (i64.or (i64.shl (i64.const 1024) (i64.const 32)) (i64.const {view_len})))
)"#,
        view = escape_for_wat(view_json),
        view_len = view_json.len(),
    )
}

/// 导出 `plugin_invoke`：把 `host_module` 的调用结果原样返回。
fn wat_host_call(view_json: &str, host_module: &str, request_json: &str) -> String {
    format!(
        r#"(module
  (import "{module}" "call" (func $host_call (param i32 i32 i32 i32) (result i32)))
  (memory (export "memory") 4)
  (global $bump (mut i32) (i32.const 100000))
  (data (i32.const 1024) "{view}")
  (data (i32.const 2048) "{request}")
  (func (export "plugin_alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $bump))
    (global.set $bump (i32.add (local.get $ptr) (i32.add (local.get $len) (i32.const 16))))
    (local.get $ptr))
  (func (export "plugin_render") (param $ctx_ptr i32) (param $ctx_len i32) (result i64)
    (i64.or (i64.shl (i64.const 1024) (i64.const 32)) (i64.const {view_len})))
  (func (export "plugin_invoke") (param $ctx_ptr i32) (param $ctx_len i32) (result i64)
    (local $n i32)
    (local.set $n (call $host_call (i32.const 2048) (i32.const {request_len}) (i32.const 16384) (i32.const 65536)))
    (if (i32.lt_s (local.get $n) (i32.const 0)) (then (unreachable)))
    (i64.or (i64.shl (i64.const 16384) (i64.const 32)) (i64.extend_i32_u (local.get $n))))
)"#,
        module = host_module,
        view = escape_for_wat(view_json),
        request = escape_for_wat(request_json),
        view_len = view_json.len(),
        request_len = request_json.len(),
    )
}

const OK_VIEW: &str = r#"{"type":"empty","title":"wasm ok"}"#;

fn new_backend(root: &Path) -> Result<WasmPluginBackend, PluginHostError> {
    WasmPluginBackend::new(WasmPluginConfig::new(root))
}

fn start(
    backend: &mut WasmPluginBackend,
    plugin: &DiscoveredPlugin,
    bus: &Arc<CapabilityBus>,
) -> Result<SettingsValues, PluginHostError> {
    let settings = SettingsValues::new();
    backend.load(plugin, &settings)?;
    backend.start(plugin, &settings, bus)?;
    Ok(settings)
}

fn view_title(view: &ViewNode) -> String {
    match view {
        ViewNode::Empty { title, .. } => title.clone(),
        other => format!("{other:?}"),
    }
}

// ---------------------------------------------------------------------------
// 沙箱加载与渲染
// ---------------------------------------------------------------------------

#[test]
fn wasm_module_loads_starts_renders_and_stops() -> TestResult {
    let root = TempDir::new()?;
    let package = write_package(
        root.path(),
        "melody.wasm",
        "",
        &[],
        &wat::parse_str(wat_render(OK_VIEW))?,
    )?;
    let plugin = discovered(&package)?;

    let mut backend = new_backend(root.path())?;
    assert_eq!(backend.kind(), "wasm");
    let bus = Arc::new(CapabilityBus::new());
    let settings = start(&mut backend, &plugin, &bus)?;

    assert!(backend.is_live("melody.wasm"));
    assert_eq!(backend.loaded_plugins(), vec!["melody.wasm"]);
    let view = backend.render("melody.wasm", &settings)?;
    assert_eq!(view_title(&view), "wasm ok");
    // 没有导出 dispatch / settings_changed 时按「视图不变」处理，不报错。
    assert!(backend
        .dispatch(
            "melody.wasm",
            &melody_plugin_api::UiEvent::ButtonClick {
                id: "x".to_string()
            },
            &settings,
        )?
        .is_none());
    assert!(backend
        .settings_changed("melody.wasm", &settings)?
        .is_none());
    assert!(bus.is_running("melody.wasm")?);

    backend.stop("melody.wasm", &bus)?;
    assert!(!backend.is_live("melody.wasm"));
    assert!(!bus.is_running("melody.wasm")?);
    // 停用后不再接受渲染请求。
    assert!(matches!(
        backend.render("melody.wasm", &settings),
        Err(PluginHostError::NotRunning(_))
    ));
    backend.unload("melody.wasm")?;
    assert!(backend.loaded_plugins().is_empty());
    Ok(())
}

#[test]
fn missing_memory_or_allocator_is_rejected() -> TestResult {
    let root = TempDir::new()?;
    let mut backend = new_backend(root.path())?;
    let bus = Arc::new(CapabilityBus::new());

    // 缺少 memory 导出。
    let no_memory: &[u8] = &wat::parse_str(
        r#"(module
  (func (export "plugin_alloc") (param i32) (result i32) (i32.const 0))
)"#,
    )?;
    let package = write_package(root.path(), "melody.nomem", "", &[], no_memory)?;
    let plugin = discovered(&package)?;
    let error = start(&mut backend, &plugin, &bus)
        .err()
        .ok_or("缺少 memory 必须启动失败")?;
    assert!(error.to_string().contains("memory"), "错误信息：{error}");
    assert!(!backend.is_live("melody.nomem"));

    // 缺少 plugin_alloc 导出。
    let no_alloc: &[u8] = &wat::parse_str(
        r#"(module
  (memory (export "memory") 1)
)"#,
    )?;
    let package = write_package(root.path(), "melody.noalloc", "", &[], no_alloc)?;
    let plugin = discovered(&package)?;
    let error = start(&mut backend, &plugin, &bus)
        .err()
        .ok_or("缺少 plugin_alloc 必须启动失败")?;
    assert!(
        error.to_string().contains("plugin_alloc"),
        "错误信息：{error}"
    );

    // 损坏的 wasm 在加载期就被拒绝（不会进入实例化）。
    let package = write_package(root.path(), "melody.broken", "", &[], b"\0asm-broken")?;
    let plugin = discovered(&package)?;
    let error = backend
        .load(&plugin, &SettingsValues::new())
        .err()
        .ok_or("损坏的 wasm 必须被拒绝")?;
    assert!(
        error.to_string().contains("WASM 校验失败"),
        "错误信息：{error}"
    );
    Ok(())
}

#[test]
fn trap_and_fuel_exhaustion_are_isolated() -> TestResult {
    let root = TempDir::new()?;
    let mut backend = new_backend(root.path())?;
    let bus = Arc::new(CapabilityBus::new());

    // 1) 插件 panic → wasm `unreachable`。
    let trapping: &[u8] = &wat::parse_str(
        r#"(module
  (memory (export "memory") 2)
  (global $bump (mut i32) (i32.const 4096))
  (func (export "plugin_alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $bump))
    (global.set $bump (i32.add (local.get $ptr) (local.get $len)))
    (local.get $ptr))
  (func (export "plugin_render") (param i32) (param i32) (result i64) unreachable)
)"#,
    )?;
    let package = write_package(root.path(), "melody.trap", "", &[], trapping)?;
    let trap_plugin = discovered(&package)?;
    let settings = start(&mut backend, &trap_plugin, &bus)?;
    let error = backend
        .render("melody.trap", &settings)
        .err()
        .ok_or("trap 必须变成错误")?;
    assert!(
        error.to_string().contains("崩溃") || error.to_string().contains("trap"),
        "错误信息：{error}"
    );

    // 2) 死循环 → fuel 耗尽（把配额调小，测试才能秒级完成）。
    let spinning: &[u8] = &wat::parse_str(
        r#"(module
  (memory (export "memory") 2)
  (global $bump (mut i32) (i32.const 4096))
  (func (export "plugin_alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $bump))
    (global.set $bump (i32.add (local.get $ptr) (local.get $len)))
    (local.get $ptr))
  (func (export "plugin_render") (param i32) (param i32) (result i64)
    (loop $spin (br $spin))
    (i64.const 0))
)"#,
    )?;
    let package = write_package(root.path(), "melody.spin", "", &[], spinning)?;
    let spin_plugin = discovered(&package)?;
    let mut tiny = WasmPluginBackend::new(
        WasmPluginConfig::new(root.path()).with_limits(2_000_000, Duration::from_secs(5)),
    )?;
    let settings = start(&mut tiny, &spin_plugin, &bus)?;
    let error = tiny
        .render("melody.spin", &settings)
        .err()
        .ok_or("死循环必须被 fuel 打断")?;
    assert!(error.to_string().contains("指令配额"), "错误信息：{error}");

    // 3) 坏插件不影响好插件：换一个新后端，同时加载两个。
    let mut mixed = new_backend(root.path())?;
    let good = write_package(
        root.path(),
        "melody.good",
        "",
        &[],
        &wat::parse_str(wat_render(OK_VIEW))?,
    )?;
    let good = discovered(&good)?;
    let trap_plugin = discovered(&package_parent(root.path(), "melody.trap")?)?;
    let good_settings = start(&mut mixed, &good, &bus)?;
    let trap_settings = start(&mut mixed, &trap_plugin, &bus)?;
    assert!(mixed.render("melody.trap", &trap_settings).is_err());
    // 好插件仍然可用，能力总线上也仍然在册。
    assert_eq!(
        view_title(&mixed.render("melody.good", &good_settings)?),
        "wasm ok"
    );
    assert!(bus.is_running("melody.good")?);
    Ok(())
}

fn package_parent(root: &Path, id: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    Ok(root.join("plugins").join(id))
}

// ---------------------------------------------------------------------------
// Host API 桥接：settings / kv / fs / bus
// ---------------------------------------------------------------------------

#[test]
fn host_settings_snapshot_reaches_the_sandbox() -> TestResult {
    let root = TempDir::new()?;
    let wasm = wat::parse_str(wat_host_call(OK_VIEW, "host:settings", r#"{"op":"get"}"#))?;
    let package = write_package(root.path(), "melody.settings", "", &["demo.echo"], &wasm)?;
    let plugin = discovered(&package)?;

    let mut backend = new_backend(root.path())?;
    let bus = Arc::new(CapabilityBus::new());
    let mut settings = SettingsValues::new();
    settings.insert(
        "title",
        melody_plugin_api::SettingValue::Text("初始".to_string()),
    );
    backend.load(&plugin, &settings)?;
    backend.start(&plugin, &settings, &bus)?;

    let first = bus.invoke(HOST_CALLER_ID, "melody.settings", "demo.echo", "{}")?;
    assert!(first.contains("\"ok\":true"), "输出：{first}");
    assert!(first.contains("初始"), "输出：{first}");

    // 设置变更推送：宿主写盘后推给插件，插件随后读到的是新快照。
    let mut updated = settings.clone();
    updated.insert(
        "title",
        melody_plugin_api::SettingValue::Text("已更新".to_string()),
    );
    backend.settings_changed("melody.settings", &updated)?;
    let second = bus.invoke(HOST_CALLER_ID, "melody.settings", "demo.echo", "{}")?;
    assert!(second.contains("已更新"), "输出：{second}");
    assert!(!second.contains("初始"));
    Ok(())
}

#[test]
fn host_kv_is_permission_gated_and_persisted() -> TestResult {
    let root = TempDir::new()?;
    let wasm = wat::parse_str(wat_host_call(
        OK_VIEW,
        "host:kv",
        r#"{"op":"set","key":"token","value":"v"}"#,
    ))?;

    // 未声明 kv 权限：调用被拒绝，存储里没有数据。
    let package = write_package(root.path(), "melody.denied", "", &["kv.set"], &wasm)?;
    let plugin = discovered(&package)?;
    let mut backend = new_backend(root.path())?;
    let bus = Arc::new(CapabilityBus::new());
    let _settings = start(&mut backend, &plugin, &bus)?;
    let output = bus.invoke(HOST_CALLER_ID, "melody.denied", "kv.set", "{}")?;
    assert!(output.contains("permission_denied"), "输出：{output}");
    assert_eq!(backend.kv().get("melody.denied", "token")?, None);

    // 声明 kv 权限：写入成功且落盘。
    let package = write_package(
        root.path(),
        "melody.allowed",
        "kv = true",
        &["kv.set"],
        &wasm,
    )?;
    let plugin = discovered(&package)?;
    let mut backend = new_backend(root.path())?;
    let settings2 = start(&mut backend, &plugin, &bus)?;
    let _ = settings2;
    let output = bus.invoke(HOST_CALLER_ID, "melody.allowed", "kv.set", "{}")?;
    assert!(output.contains("\"ok\":true"), "输出：{output}");
    assert_eq!(
        backend.kv().get("melody.allowed", "token")?.as_deref(),
        Some("v")
    );
    assert_eq!(backend.kv().get("melody.denied", "token")?, None);
    // 数据落在 `<config_root>/plugin-data/<id>/kv.json`。
    let reopened = KvStore::new(root.path());
    assert_eq!(
        reopened.get("melody.allowed", "token")?.as_deref(),
        Some("v")
    );
    Ok(())
}

#[test]
fn host_fs_only_reads_authorized_dirs() -> TestResult {
    let root = TempDir::new()?;
    let notes = root.path().join("notes");
    std::fs::create_dir_all(&notes)?;
    std::fs::write(notes.join("a.md"), "hello")?;
    std::fs::write(root.path().join("secret.txt"), "nope")?;

    let wasm = wat::parse_str(wat_host_call(
        OK_VIEW,
        "host:fs",
        r#"{"op":"read","path":"a.md"}"#,
    ))?;
    let package = write_package(
        root.path(),
        "melody.fs",
        "fs_read = true",
        &["fs.read"],
        &wasm,
    )?;
    let plugin = discovered(&package)?;

    let mut backend = new_backend(root.path())?;
    let bus = Arc::new(CapabilityBus::new());
    let _settings = start(&mut backend, &plugin, &bus)?;
    // 没有授权目录：拒绝。
    let output = bus.invoke(HOST_CALLER_ID, "melody.fs", "fs.read", "{}")?;
    assert!(output.contains("no_authorized_root"), "输出：{output}");

    // 同步授权目录（`PluginHost::apply_enabled` 会喂同一份快照）。
    let mut dirs = BTreeMap::new();
    dirs.insert("melody.fs".to_string(), vec![notes.clone()]);
    backend.set_authorized_dirs(&dirs);
    let output = bus.invoke(HOST_CALLER_ID, "melody.fs", "fs.read", "{}")?;
    assert!(output.contains("\"ok\":true"), "输出：{output}");
    assert!(output.contains("hello"), "输出：{output}");

    // 穿越与越权绝对路径在进入文件系统前被 `resolve_authorized_path` 拦下。
    let escape = wat::parse_str(wat_host_call(
        OK_VIEW,
        "host:fs",
        r#"{"op":"read","path":"../secret.txt"}"#,
    ))?;
    let package = write_package(
        root.path(),
        "melody.escape",
        "fs_read = true",
        &["fs.read"],
        &escape,
    )?;
    let plugin = discovered(&package)?;
    let mut backend = new_backend(root.path())?;
    let _settings2 = start(&mut backend, &plugin, &bus)?;
    let mut escape_dirs = dirs.clone();
    escape_dirs.insert("melody.escape".to_string(), vec![notes.clone()]);
    backend.set_authorized_dirs(&escape_dirs);
    let output = bus.invoke(HOST_CALLER_ID, "melody.escape", "fs.read", "{}")?;
    assert!(output.contains("path_rejected"), "输出：{output}");
    assert!(!output.contains("nope"));
    Ok(())
}

#[test]
fn reentrant_bus_call_is_rejected_instead_of_deadlocking() -> TestResult {
    let root = TempDir::new()?;
    let wasm = wat::parse_str(wat_host_call(
        OK_VIEW,
        "host:bus",
        r#"{"op":"invoke","target":"melody.rec","method":"demo.rec","params":{}}"#,
    ))?;
    let package = write_package(
        root.path(),
        "melody.rec",
        "bus_invoke = [\"*\"]",
        &["demo.rec"],
        &wasm,
    )?;
    let plugin = discovered(&package)?;

    let mut backend = new_backend(root.path())?;
    let bus = Arc::new(CapabilityBus::new());
    let _settings = start(&mut backend, &plugin, &bus)?;
    // 宿主 → 插件 → host:bus → 同一个插件：必须立刻报「拒绝重入」而不是死锁。
    let output = bus.invoke(HOST_CALLER_ID, "melody.rec", "demo.rec", "{}")?;
    assert!(output.contains("拒绝重入"), "输出：{output}");
    Ok(())
}

// ---------------------------------------------------------------------------
// 热插拔
// ---------------------------------------------------------------------------

#[test]
fn hot_reload_replaces_the_wasm_module() -> TestResult {
    let root = TempDir::new()?;
    let package = write_package(
        root.path(),
        "melody.hot",
        "",
        &[],
        &wat::parse_str(wat_render(r#"{"type":"empty","title":"v1"}"#))?,
    )?;
    let plugin = discovered(&package)?;

    let mut backend = new_backend(root.path())?;
    let bus = Arc::new(CapabilityBus::new());
    let settings = start(&mut backend, &plugin, &bus)?;
    assert_eq!(view_title(&backend.render("melody.hot", &settings)?), "v1");

    // 磁盘上的 `plugin.wasm` 被替换（模拟安装新版本）。
    std::fs::write(
        package.join("plugin.wasm"),
        wat::parse_str(wat_render(r#"{"type":"empty","title":"v2"}"#))?,
    )?;
    let plugin = discovered(&package)?;

    // `PluginHost::reload` 的等价动作：stop → load → start。
    backend.stop("melody.hot", &bus)?;
    backend.load(&plugin, &settings)?;
    backend.start(&plugin, &settings, &bus)?;

    assert_eq!(view_title(&backend.render("melody.hot", &settings)?), "v2");
    assert!(bus.is_running("melody.hot")?);

    // 卸载后能力总线与实例都消失，但键值数据保留（数据与包产物解耦）。
    backend.kv().set("melody.hot", "k", "v")?;
    backend.stop("melody.hot", &bus)?;
    backend.unload("melody.hot")?;
    assert!(backend.loaded_plugins().is_empty());
    assert!(!bus.is_running("melody.hot")?);
    assert_eq!(backend.kv().get("melody.hot", "k")?.as_deref(), Some("v"));
    Ok(())
}
