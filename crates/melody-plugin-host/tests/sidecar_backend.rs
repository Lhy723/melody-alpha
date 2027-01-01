//! 旁路进程（Sidecar）与复合后端的端到端测试。
//!
//! mock 进程是 `tests/support/mock_sidecar.rs`：测试运行时用 `rustc` 单独编译，
//! 复制进临时插件包，再由 [`SidecarPluginBackend`] 按清单里的平台键拉起。因此
//! 这里走的是**真实 spawn + 真实管道**，不是进程内假实现；也没有依赖任何平台
//! 专属的 shell / 解释器。

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

use melody_core::plugin::{load_plugin_package, CapabilityBus, DiscoveredPlugin};
use melody_plugin_api::{SettingsValues, UiEvent, ViewNode, ViewPatchOp};
use melody_plugin_host::{
    CompositePluginBackend, PluginBackend, PluginHostError, PluginPush, SidecarConfig,
    SidecarPluginBackend, WasmPluginBackend, WasmPluginConfig,
};
use tempfile::TempDir;

type TestResult = Result<(), Box<dyn std::error::Error>>;

// ---------------------------------------------------------------------------
// mock 可执行文件
// ---------------------------------------------------------------------------

/// 编译（一次）并返回 mock 旁路进程的路径。
fn mock_program() -> Result<PathBuf, Box<dyn std::error::Error>> {
    static PROGRAM: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    match PROGRAM.get_or_init(build_mock) {
        Ok(path) => Ok(path.clone()),
        Err(error) => Err(error.clone().into()),
    }
}

fn build_mock() -> Result<PathBuf, String> {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/mock_sidecar.rs");
    let output_dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("sidecar-mock");
    std::fs::create_dir_all(&output_dir)
        .map_err(|error| format!("创建 mock 输出目录失败：{error}"))?;
    let binary = output_dir.join(if cfg!(windows) {
        "mock_sidecar.exe"
    } else {
        "mock_sidecar"
    });
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let output = Command::new(rustc)
        .arg("--edition=2021")
        .arg("-O")
        .arg("-o")
        .arg(&binary)
        .arg(&source)
        .output()
        .map_err(|error| format!("无法执行 rustc：{error}"))?;
    if !output.status.success() {
        return Err(format!(
            "编译 mock sidecar 失败：\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(binary)
}

// ---------------------------------------------------------------------------
// 测试插件包
// ---------------------------------------------------------------------------

fn platform_key() -> String {
    melody_core::plugin::sidecar_platform_key().unwrap_or_else(|| "unknown-platform".to_string())
}

fn sidecar_binary_name() -> &'static str {
    if cfg!(windows) {
        "worker.exe"
    } else {
        "worker"
    }
}

fn write_sidecar_package(
    config_root: &Path,
    plugin_id: &str,
    program: &Path,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let package = config_root.join("plugins").join(plugin_id);
    std::fs::create_dir_all(package.join("bin"))?;
    let relative = format!("bin/{}", sidecar_binary_name());
    std::fs::copy(program, package.join(&relative))?;
    let manifest = format!(
        "id = \"{plugin_id}\"\nname = \"旁路测试 {plugin_id}\"\nversion = \"0.1.0\"\nruntime_tier = \"sidecar\"\n\n[navigation]\nlabel = \"旁路\"\n\n[sidecar_entries]\n\"{key}\" = \"{relative}\"\n",
        key = platform_key(),
    );
    std::fs::write(package.join("plugin.toml"), manifest)?;
    Ok(package)
}

/// 带 `[[exports]]` 的旁路插件包（能力总线桥接测试）。
fn write_sidecar_package_with_exports(
    config_root: &Path,
    plugin_id: &str,
    program: &Path,
    method: &str,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let package = write_sidecar_package(config_root, plugin_id, program)?;
    let manifest = format!(
        "id = \"{plugin_id}\"\nname = \"旁路测试 {plugin_id}\"\nversion = \"0.1.0\"\nruntime_tier = \"sidecar\"\n\n[navigation]\nlabel = \"旁路\"\n\n[sidecar_entries]\n\"{key}\" = \"bin/{bin}\"\n\n[[exports]]\nmethod = \"{method}\"\ntitle = \"检索\"\n",
        key = platform_key(),
        bin = sidecar_binary_name(),
    );
    std::fs::write(package.join("plugin.toml"), manifest)?;
    Ok(package)
}

fn write_wasm_package(
    config_root: &Path,
    plugin_id: &str,
    wasm: &[u8],
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let package = config_root.join("plugins").join(plugin_id);
    std::fs::create_dir_all(&package)?;
    let manifest = format!(
        "id = \"{plugin_id}\"\nname = \"WASM 测试\"\nversion = \"0.1.0\"\nentry = \"plugin.wasm\"\n\n[navigation]\nlabel = \"WASM\"\n"
    );
    std::fs::write(package.join("plugin.toml"), manifest)?;
    std::fs::write(package.join("plugin.wasm"), wasm)?;
    Ok(package)
}

fn discover(package: &Path) -> Result<DiscoveredPlugin, Box<dyn std::error::Error>> {
    Ok(load_plugin_package(package)?)
}

/// 只导出 `memory` + `plugin_alloc` + 固定视图的 `plugin_render`（同 wasm_sandbox）。
fn wat_render(view_json: &str) -> String {
    let view = view_json.replace('\\', "\\\\").replace('"', "\\\"");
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
        view_len = view_json.len(),
    )
}

// ---------------------------------------------------------------------------
// 后端辅助
// ---------------------------------------------------------------------------

fn sidecar_backend(config_root: &Path) -> SidecarPluginBackend {
    SidecarPluginBackend::new(
        SidecarConfig::new(config_root)
            .with_request_timeout(Duration::from_secs(5))
            .with_stop_grace(Duration::from_secs(2)),
    )
}

/// 反复排空某个插件的推流直到 `done` 成立（测试侧轮询；生产代码没有轮询）。
fn collect_pushes(
    backend: &mut impl PluginBackend,
    plugin_id: &str,
    timeout: Duration,
    done: impl Fn(&[PluginPush]) -> bool,
) -> Result<Vec<PluginPush>, Box<dyn std::error::Error>> {
    let deadline = Instant::now() + timeout;
    let mut collected: Vec<PluginPush> = Vec::new();
    loop {
        collected.extend(backend.drain_push_events(plugin_id));
        if done(&collected) {
            return Ok(collected);
        }
        if Instant::now() >= deadline {
            return Err(format!("等待推流超时，已收到：{collected:?}").into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn env_value<'a>(dump: &'a str, key: &str) -> Result<&'a str, Box<dyn std::error::Error>> {
    let prefix = format!("{key}=");
    Ok(dump
        .lines()
        .find_map(|line| line.strip_prefix(&prefix))
        .ok_or_else(|| format!("mock 环境快照缺少 {key}"))?)
}

// ---------------------------------------------------------------------------
// 生命周期
// ---------------------------------------------------------------------------

#[test]
fn sidecar_lifecycle_handshake_render_pushes_and_terminal() -> TestResult {
    let config_root = TempDir::new()?;
    let program = mock_program()?;
    let package = write_sidecar_package(config_root.path(), "melody.mock.basic", &program)?;
    let plugin = discover(&package)?;
    assert_eq!(
        plugin.manifest.runtime_tier,
        melody_plugin_api::RuntimeTier::Sidecar
    );

    let mut backend = sidecar_backend(config_root.path());
    let bus = Arc::new(CapabilityBus::new());
    let settings = SettingsValues::new();
    let docs = config_root.path().join("docs");
    std::fs::create_dir_all(&docs)?;
    let mut authorized = BTreeMap::new();
    authorized.insert("melody.mock.basic".to_string(), vec![docs.clone()]);
    backend.set_authorized_dirs(&authorized);

    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&wakes);
    backend.set_wake_callback(Arc::new(move |_plugin_id| {
        counter.fetch_add(1, Ordering::SeqCst);
    }));

    // 启动握手：mock 回应然后落盘环境变量快照。
    backend.load(&plugin, &settings)?;
    backend.start(&plugin, &settings, &bus)?;
    assert!(backend.is_running("melody.mock.basic"));
    assert!(backend.process_id("melody.mock.basic").is_some());

    let dump = std::fs::read_to_string(config_root.path().join("mock-start.env"))?;
    assert_eq!(env_value(&dump, "MELODY_PLUGIN_ID")?, "melody.mock.basic");
    assert_eq!(
        env_value(&dump, "MELODY_CONFIG_DIR")?,
        config_root.path().display().to_string()
    );
    assert_eq!(
        env_value(&dump, "MELODY_PLUGIN_DIR")?,
        package.display().to_string()
    );
    assert_eq!(env_value(&dump, "MELODY_PROTOCOL_VERSION")?, "2");
    let dirs_json = env_value(&dump, "MELODY_AUTHORIZED_DIRS")?;
    assert_eq!(
        serde_json::from_str::<Vec<String>>(dirs_json)?,
        vec![docs.display().to_string()],
        "MELODY_AUTHORIZED_DIRS 必须是 JSON 数组"
    );
    let start_frame = env_value(&dump, "START_FRAME")?;
    assert!(
        start_frame.contains("\"type\":\"start\""),
        "原始 start 帧：{start_frame}"
    );
    assert!(
        start_frame.contains("\"protocol\":2"),
        "原始 start 帧：{start_frame}"
    );
    assert!(
        start_frame.contains("\"min_protocol\":1"),
        "start 帧必须声明最低兼容版本：{start_frame}"
    );
    assert!(
        start_frame.contains("\"authorized_dirs\":["),
        "start 帧必须带授权目录：{start_frame}"
    );

    // render 请求-应答。
    let view = backend.render("melody.mock.basic", &settings)?;
    match &view {
        ViewNode::Empty { title, .. } => assert_eq!(title, "sidecar ok"),
        other => return Err(format!("期望 Empty 视图，实际：{other:?}").into()),
    }

    // mock 在 render 之后主动推了补丁 + 通知。
    let pushes = collect_pushes(
        &mut backend,
        "melody.mock.basic",
        Duration::from_secs(3),
        |pushes| {
            pushes
                .iter()
                .any(|push| matches!(push, PluginPush::ViewPatched(_)))
                && pushes
                    .iter()
                    .any(|push| matches!(push, PluginPush::Notification(_)))
        },
    )?;
    let patch = pushes
        .iter()
        .find_map(|push| match push {
            PluginPush::ViewPatched(ops) => Some(ops),
            _ => None,
        })
        .ok_or("缺少 ViewPatched 推流")?;
    assert_eq!(patch.len(), 1, "补丁条数");
    assert!(
        matches!(&patch[0], ViewPatchOp::AppendText { id, delta } if id == "log-view" && delta == "tick"),
        "补丁内容不符：{:?}",
        patch[0]
    );
    let notification = pushes
        .iter()
        .find_map(|push| match push {
            PluginPush::Notification(notification) => Some(notification),
            _ => None,
        })
        .ok_or("缺少 Notification 推流")?;
    assert_eq!(notification.title, "来自旁路");
    assert_eq!(notification.plugin_id, "melody.mock.basic");
    assert!(!notification.plugin_name.is_empty());
    assert!(
        wakes.load(Ordering::SeqCst) > 0,
        "推流入队后必须调用唤醒回调"
    );

    // dispatch：应答不带视图 → `None`；随后 mock 主动推一整棵树。
    let event = UiEvent::ButtonClick {
        id: "run".to_string(),
    };
    assert!(backend
        .dispatch("melody.mock.basic", &event, &settings)?
        .is_none());
    let replaced = collect_pushes(
        &mut backend,
        "melody.mock.basic",
        Duration::from_secs(3),
        |pushes| {
            pushes
                .iter()
                .any(|push| matches!(push, PluginPush::ViewReplaced(_)))
        },
    )?;
    assert!(
        replaced
            .iter()
            .any(|push| matches!(push, PluginPush::ViewReplaced(ViewNode::Empty { title, .. }) if title == "dispatch 之后")),
        "缺少 view_replaced 推流：{replaced:?}"
    );

    // settings_changed：应答不带视图。
    assert!(backend
        .settings_changed("melody.mock.basic", &settings)?
        .is_none());

    // 终端字节流往返。
    backend.send_terminal_input("melody.mock.basic:pane-1", b"hello")?;
    let terminal = collect_pushes(
        &mut backend,
        "melody.mock.basic",
        Duration::from_secs(3),
        |pushes| {
            pushes.iter().any(
            |push| matches!(push, PluginPush::TerminalOutput { bytes, .. } if bytes == b"hello"),
        )
        },
    )?;
    let output = terminal
        .iter()
        .find_map(|push| match push {
            PluginPush::TerminalOutput { pane_id, bytes } => Some((pane_id, bytes)),
            _ => None,
        })
        .ok_or("缺少 terminal_output 推流")?;
    assert_eq!(output.0.as_str(), "melody.mock.basic:pane-1");
    assert_eq!(output.1.as_slice(), b"hello");

    // 尺寸变化透传。
    backend.resize_terminal("melody.mock.basic:pane-1", 120, 30)?;
    collect_pushes(
        &mut backend,
        "melody.mock.basic",
        Duration::from_secs(3),
        |pushes| {
            pushes.iter().any(
            |push| matches!(push, PluginPush::TerminalOutput { bytes, .. } if bytes == b"120x30"),
        )
        },
    )?;

    // 停止：`stop` 请求送达（mock 落盘 marker），进程被回收。
    backend.stop("melody.mock.basic", &bus)?;
    assert!(!backend.is_running("melody.mock.basic"));
    assert!(backend.process_id("melody.mock.basic").is_none());
    assert!(
        config_root.path().join("mock-stopped.marker").is_file(),
        "`stop` 请求必须送达插件"
    );
    assert!(matches!(
        backend.render("melody.mock.basic", &settings),
        Err(PluginHostError::NotRunning(_))
    ));

    backend.unload("melody.mock.basic")?;
    assert!(backend.loaded_plugins().is_empty());
    Ok(())
}

#[test]
fn crashing_sidecar_reports_backend_error_without_affecting_other_plugins() -> TestResult {
    let config_root = TempDir::new()?;
    let program = mock_program()?;
    let crash_package = write_sidecar_package(config_root.path(), "melody.mock.crash", &program)?;
    let crash_plugin = discover(&crash_package)?;

    let mut backend = sidecar_backend(config_root.path());
    let bus = Arc::new(CapabilityBus::new());
    let settings = SettingsValues::new();
    backend.load(&crash_plugin, &settings)?;
    backend.start(&crash_plugin, &settings, &bus)?;

    let error = backend
        .render("melody.mock.crash", &settings)
        .err()
        .ok_or("异常退出的旁路进程必须返回错误")?;
    match &error {
        PluginHostError::Backend(message) => {
            assert!(
                message.contains("旁路进程"),
                "错误必须点明旁路进程：{message}"
            );
            assert!(
                message.contains("退出") || message.contains("标准输出"),
                "错误必须说明进程已退出：{message}"
            );
        }
        other => return Err(format!("期望 Backend 错误，实际：{other:?}").into()),
    }

    // 同一个后端里的第二个插件不受影响。
    let healthy_package =
        write_sidecar_package(config_root.path(), "melody.mock.healthy", &program)?;
    let healthy_plugin = discover(&healthy_package)?;
    backend.load(&healthy_plugin, &settings)?;
    backend.start(&healthy_plugin, &settings, &bus)?;
    let view = backend.render("melody.mock.healthy", &settings)?;
    assert!(
        matches!(&view, ViewNode::Empty { title, .. } if title == "sidecar ok"),
        "第二个插件必须正常工作：{view:?}"
    );

    backend.stop("melody.mock.crash", &bus)?;
    backend.stop("melody.mock.healthy", &bus)?;
    Ok(())
}

#[test]
fn unresponsive_sidecar_times_out_and_is_still_reclaimed() -> TestResult {
    let config_root = TempDir::new()?;
    let program = mock_program()?;
    let package = write_sidecar_package(config_root.path(), "melody.mock.silent", &program)?;
    let plugin = discover(&package)?;

    let mut backend = SidecarPluginBackend::new(
        SidecarConfig::new(config_root.path())
            // 首次 spawn 新编译出来的二进制在 macOS 上会有一次系统扫描，
            // 超时阈值必须留足冷启动余量，否则测的是杀毒软件而不是超时逻辑。
            .with_request_timeout(Duration::from_millis(1500))
            .with_stop_grace(Duration::from_millis(500)),
    );
    let bus = Arc::new(CapabilityBus::new());
    let settings = SettingsValues::new();
    backend.load(&plugin, &settings)?;
    backend.start(&plugin, &settings, &bus)?;

    let started = Instant::now();
    let error = backend
        .render("melody.mock.silent", &settings)
        .err()
        .ok_or("无应答的 render 必须超时")?;
    assert!(
        matches!(&error, PluginHostError::Backend(message) if message.contains("没有响应")),
        "超时必须返回中文 Backend 错误：{error}"
    );
    assert!(
        started.elapsed() >= Duration::from_millis(1200),
        "超时判定不能过早：{:?}",
        started.elapsed()
    );

    // 即使插件不配合，停机阶梯仍要回收进程。
    backend.stop("melody.mock.silent", &bus)?;
    assert!(!backend.is_running("melody.mock.silent"));
    Ok(())
}

// ---------------------------------------------------------------------------
// 复合后端
// ---------------------------------------------------------------------------

#[test]
fn composite_routes_by_runtime_tier_and_forwards_pushes() -> TestResult {
    let config_root = TempDir::new()?;
    let program = mock_program()?;
    let sidecar_package =
        write_sidecar_package(config_root.path(), "melody.mock.composite", &program)?;
    let sidecar_plugin = discover(&sidecar_package)?;
    let wasm_bytes = wat::parse_str(wat_render(r#"{"type":"empty","title":"wasm ok"}"#))?;
    let wasm_package =
        write_wasm_package(config_root.path(), "melody.wasm.composite", &wasm_bytes)?;
    let wasm_plugin = discover(&wasm_package)?;

    let wasm = WasmPluginBackend::new(WasmPluginConfig::new(config_root.path()))?;
    let sidecar = sidecar_backend(config_root.path());
    let mut backend = CompositePluginBackend::new(wasm, sidecar);

    let bus = Arc::new(CapabilityBus::new());
    let settings = SettingsValues::new();
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&wakes);
    backend.set_wake_callback(Arc::new(move |_plugin_id| {
        counter.fetch_add(1, Ordering::SeqCst);
    }));

    backend.load(&wasm_plugin, &settings)?;
    backend.load(&sidecar_plugin, &settings)?;
    backend.start(&wasm_plugin, &settings, &bus)?;
    backend.start(&sidecar_plugin, &settings, &bus)?;

    assert_eq!(
        backend.routed_plugins(),
        vec![
            (
                "melody.mock.composite",
                melody_plugin_api::RuntimeTier::Sidecar
            ),
            (
                "melody.wasm.composite",
                melody_plugin_api::RuntimeTier::Wasm
            ),
        ]
    );

    let wasm_view = backend.render("melody.wasm.composite", &settings)?;
    assert!(
        matches!(&wasm_view, ViewNode::Empty { title, .. } if title == "wasm ok"),
        "WASM 档位必须路由到 WASM 后端：{wasm_view:?}"
    );
    let sidecar_view = backend.render("melody.mock.composite", &settings)?;
    assert!(
        matches!(&sidecar_view, ViewNode::Empty { title, .. } if title == "sidecar ok"),
        "Sidecar 档位必须路由到旁路后端：{sidecar_view:?}"
    );

    // 推流只来自 sidecar，且唤醒回调被转发到位。
    collect_pushes(
        &mut backend,
        "melody.mock.composite",
        Duration::from_secs(3),
        |pushes| {
            pushes
                .iter()
                .any(|push| matches!(push, PluginPush::ViewPatched(_)))
        },
    )?;
    assert!(wakes.load(Ordering::SeqCst) > 0, "复合后端必须转发唤醒回调");

    // 未知插件不能静默落到某个默认实现。
    let error = backend
        .render("melody.unknown", &settings)
        .err()
        .ok_or("未加载的插件必须报错")?;
    assert!(
        matches!(&error, PluginHostError::Backend(message) if message.contains("尚未加载")),
        "未知插件必须返回中文错误：{error}"
    );

    backend.stop("melody.wasm.composite", &bus)?;
    backend.stop("melody.mock.composite", &bus)?;
    backend.unload("melody.wasm.composite")?;
    backend.unload("melody.mock.composite")?;
    assert!(backend.routed_plugins().is_empty());
    Ok(())
}

// ---------------------------------------------------------------------------
// 推流归属
// ---------------------------------------------------------------------------

/// 推流内容是否提到某个插件 id（`.push` 模式的 mock 把自身 id 写进 payload）。
fn push_mentions(push: &PluginPush, plugin_id: &str) -> bool {
    match push {
        PluginPush::ViewReplaced(ViewNode::Empty { title, .. }) => title.contains(plugin_id),
        PluginPush::ViewPatched(ops) => ops.iter().any(
            |op| matches!(op, ViewPatchOp::AppendText { delta, .. } if delta.contains(plugin_id)),
        ),
        _ => false,
    }
}

/// 两个 sidecar 插件在同一窗口推流：队列按插件隔离，drain 互不串台。
#[test]
fn two_sidecars_pushing_at_once_keep_their_own_queues() -> TestResult {
    const PLUGIN_A: &str = "melody.mock.a.push";
    const PLUGIN_B: &str = "melody.mock.b.push";

    let config_root = TempDir::new()?;
    let program = mock_program()?;
    let package_a = write_sidecar_package(config_root.path(), PLUGIN_A, &program)?;
    let package_b = write_sidecar_package(config_root.path(), PLUGIN_B, &program)?;
    let plugin_a = discover(&package_a)?;
    let plugin_b = discover(&package_b)?;

    let mut backend = sidecar_backend(config_root.path());
    let bus = Arc::new(CapabilityBus::new());
    let settings = SettingsValues::new();

    // 唤醒计数按插件分开记：等两个进程各推完 2 帧再开始 drain，
    // 确保「同时推流」的窗口真实存在（取 A 时 B 的帧也已在队列里）。
    let wakes: Arc<Mutex<BTreeMap<String, usize>>> = Arc::new(Mutex::new(BTreeMap::new()));
    let counted = Arc::clone(&wakes);
    backend.set_wake_callback(Arc::new(move |plugin_id: &str| {
        let mut map = counted
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *map.entry(plugin_id.to_string()).or_insert(0) += 1;
    }));

    backend.load(&plugin_a, &settings)?;
    backend.load(&plugin_b, &settings)?;
    backend.start(&plugin_a, &settings, &bus)?;
    backend.start(&plugin_b, &settings, &bus)?;

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let counts = {
            let map = wakes
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (
                map.get(PLUGIN_A).copied().unwrap_or(0),
                map.get(PLUGIN_B).copied().unwrap_or(0),
            )
        };
        if counts.0 >= 2 && counts.1 >= 2 {
            break;
        }
        if Instant::now() >= deadline {
            return Err(format!("等待两个 sidecar 推流超时，唤醒计数：{counts:?}").into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    // drain("A") 只拿到 A 的帧：一帧整树 + 一帧补丁，内容都带 A 的 id。
    let pushes_a = backend.drain_push_events(PLUGIN_A);
    assert_eq!(pushes_a.len(), 2, "A 必须恰好拿到自己的两帧：{pushes_a:?}");
    assert_eq!(
        (
            pushes_a
                .iter()
                .filter(|push| matches!(push, PluginPush::ViewReplaced(_)))
                .count(),
            pushes_a
                .iter()
                .filter(|push| matches!(push, PluginPush::ViewPatched(_)))
                .count(),
        ),
        (1, 1),
        "A 的帧组成不符：{pushes_a:?}"
    );
    for push in &pushes_a {
        assert!(
            push_mentions(push, PLUGIN_A),
            "A 拿到了一帧不属于自己的推流：{push:?}"
        );
        assert!(
            !push_mentions(push, PLUGIN_B),
            "A 的队列里混进了 B 的推流：{push:?}"
        );
    }
    assert!(
        backend.drain_push_events(PLUGIN_A).is_empty(),
        "A 的队列必须已排空"
    );

    // drain("A") 没有取走 B 的队列：B 的两帧原封不动还在。
    let pushes_b = backend.drain_push_events(PLUGIN_B);
    assert_eq!(pushes_b.len(), 2, "B 必须恰好拿到自己的两帧：{pushes_b:?}");
    for push in &pushes_b {
        assert!(
            push_mentions(push, PLUGIN_B),
            "B 拿到的帧内容不符：{push:?}"
        );
        assert!(
            !push_mentions(push, PLUGIN_A),
            "B 的队列里混进了 A 的推流：{push:?}"
        );
    }
    assert!(backend.drain_push_events(PLUGIN_B).is_empty());

    // 没在跑的插件没有队列可取。
    assert!(backend.drain_push_events("melody.mock.unknown").is_empty());

    backend.stop(PLUGIN_A, &bus)?;
    backend.stop(PLUGIN_B, &bus)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// PL-20：异步请求 / ready 握手 / 动态授权目录 / 能力桥 / 进程组 / 动作回填
// ---------------------------------------------------------------------------

/// 异步请求：投递立刻返回，结局通过推流回到调用方。
#[test]
fn async_requests_settle_through_push_events() -> TestResult {
    let config_root = TempDir::new()?;
    let program = mock_program()?;
    let package = write_sidecar_package(config_root.path(), "melody.mock.async", &program)?;
    let plugin = discover(&package)?;
    let mut backend = sidecar_backend(config_root.path());
    let bus = Arc::new(CapabilityBus::new());
    let settings = SettingsValues::new();
    backend.load(&plugin, &settings)?;

    let queued = Instant::now();
    backend.start_async(&plugin, &settings, &bus)?;
    assert!(
        queued.elapsed() < Duration::from_millis(200),
        "start_async 必须立刻返回，实际耗时 {:?}",
        queued.elapsed()
    );
    let started = collect_pushes(
        &mut backend,
        "melody.mock.async",
        Duration::from_secs(5),
        |pushes| {
            pushes.iter().any(|push| {
                matches!(
                    push,
                    PluginPush::RequestSettled(outcome)
                        if outcome.request == melody_plugin_host::BackendRequestKind::Start && outcome.ok
                )
            })
        },
    )?;
    assert!(started.iter().any(|push| matches!(
        push,
        PluginPush::RequestSettled(outcome)
            if outcome.request == melody_plugin_host::BackendRequestKind::Start
    )));

    backend.render_async("melody.mock.async", &settings)?;
    let rendered = collect_pushes(
        &mut backend,
        "melody.mock.async",
        Duration::from_secs(5),
        |pushes| {
            pushes.iter().any(|push| {
                matches!(
                    push,
                    PluginPush::RequestSettled(outcome)
                        if outcome.request == melody_plugin_host::BackendRequestKind::Render
                            && outcome.ok
                            && outcome.view.is_some()
                )
            })
        },
    )?;
    let view = rendered.iter().find_map(|push| match push {
        PluginPush::RequestSettled(outcome) if outcome.view.is_some() => outcome.view.clone(),
        _ => None,
    });
    assert!(
        matches!(view, Some(ViewNode::Empty { title, .. }) if title == "sidecar ok"),
        "异步渲染必须带回视图：{rendered:?}"
    );

    backend.stop("melody.mock.async", &bus)?;
    Ok(())
}

/// `ready` 协商：v2 插件声明版本 2；不发 ready 的旧插件回落到 v1。
#[test]
fn ready_handshake_negotiates_v2_and_legacy_falls_back_to_v1() -> TestResult {
    let config_root = TempDir::new()?;
    let program = mock_program()?;
    let bus = Arc::new(CapabilityBus::new());
    let settings = SettingsValues::new();
    let mut backend = sidecar_backend(config_root.path());

    let modern = discover(&write_sidecar_package(
        config_root.path(),
        "melody.mock.modern",
        &program,
    )?)?;
    backend.load(&modern, &settings)?;
    backend.start(&modern, &settings, &bus)?;
    assert_eq!(backend.negotiated_protocol("melody.mock.modern"), Some(2));

    let legacy = discover(&write_sidecar_package(
        config_root.path(),
        "melody.mock.legacy",
        &program,
    )?)?;
    backend.load(&legacy, &settings)?;
    backend.start(&legacy, &settings, &bus)?;
    assert_eq!(
        backend.negotiated_protocol("melody.mock.legacy"),
        Some(1),
        "没有 ready 帧的旧插件必须按 v1 兼容"
    );

    backend.stop("melody.mock.modern", &bus)?;
    backend.stop("melody.mock.legacy", &bus)?;
    Ok(())
}

/// 动态授权目录：v2 插件运行中收到 `authorized_dirs_changed`，无需重启。
#[test]
fn authorized_dirs_change_reaches_running_v2_sidecar() -> TestResult {
    let config_root = TempDir::new()?;
    let program = mock_program()?;
    let bus = Arc::new(CapabilityBus::new());
    let settings = SettingsValues::new();
    let mut backend = sidecar_backend(config_root.path());

    let package = write_sidecar_package(config_root.path(), "melody.mock.dirs", &program)?;
    let plugin = discover(&package)?;
    backend.load(&plugin, &settings)?;
    backend.start(&plugin, &settings, &bus)?;

    let docs = config_root.path().join("new-docs");
    std::fs::create_dir_all(&docs)?;
    let mut authorized = BTreeMap::new();
    authorized.insert("melody.mock.dirs".to_string(), vec![docs.clone()]);
    backend.set_authorized_dirs(&authorized);

    let log = config_root.path().join("mock-frames.log");
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        if text.contains("authorized_dirs_changed") && text.contains("new-docs") {
            break;
        }
        if Instant::now() >= deadline {
            return Err(format!("等待 authorized_dirs_changed 超时，已收到：{text}").into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    // 旧插件（v1）不接收 v2 帧：同一次授权不能往它的 stdin 写未知类型。
    let legacy = discover(&write_sidecar_package(
        config_root.path(),
        "melody.mock.dirs.legacy",
        &program,
    )?)?;
    backend.load(&legacy, &settings)?;
    backend.start(&legacy, &settings, &bus)?;
    let mut legacy_dirs = BTreeMap::new();
    legacy_dirs.insert("melody.mock.dirs".to_string(), vec![docs.clone()]);
    legacy_dirs.insert("melody.mock.dirs.legacy".to_string(), vec![docs.clone()]);
    backend.set_authorized_dirs(&legacy_dirs);
    std::thread::sleep(Duration::from_millis(200));
    // 两个插件共用一个日志文件：旧插件没有记录自己的授权帧（只有新插件的）。
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    assert_eq!(
        text.matches("authorized_dirs_changed").count(),
        1,
        "v1 插件不应收到 v2 帧：{text}"
    );

    backend.stop("melody.mock.dirs", &bus)?;
    backend.stop("melody.mock.dirs.legacy", &bus)?;
    Ok(())
}

/// `[[exports]]` 接回能力总线：宿主 `bus.invoke` → sidecar `invoke` 帧 → result。
#[test]
fn sidecar_exports_bridge_bus_invoke() -> TestResult {
    let config_root = TempDir::new()?;
    let program = mock_program()?;
    let package = write_sidecar_package_with_exports(
        config_root.path(),
        "melody.mock.bus",
        &program,
        "notes.search",
    )?;
    let plugin = discover(&package)?;
    let mut backend = sidecar_backend(config_root.path());
    let bus = Arc::new(CapabilityBus::new());
    let settings = SettingsValues::new();
    backend.load(&plugin, &settings)?;
    backend.start(&plugin, &settings, &bus)?;

    let output = bus.invoke(
        melody_core::plugin::HOST_CALLER_ID,
        "melody.mock.bus",
        "notes.search",
        "{\"q\":\"a\"}",
    )?;
    let value: serde_json::Value = serde_json::from_str(&output)?;
    assert_eq!(value["echo"], "notes.search", "能力结果必须回填：{output}");

    backend.stop("melody.mock.bus", &bus)?;
    assert!(!bus.is_running("melody.mock.bus")?, "停用后必须注销能力");
    Ok(())
}

/// 进程组：停止插件时连孙进程一起回收（ACP / PTY 孤儿问题的回归守卫）。
#[cfg(unix)]
#[test]
fn stop_reclaims_the_whole_process_group() -> TestResult {
    let config_root = TempDir::new()?;
    let program = mock_program()?;
    let package = write_sidecar_package(config_root.path(), "melody.mock.tree", &program)?;
    let plugin = discover(&package)?;
    let mut backend = sidecar_backend(config_root.path());
    let bus = Arc::new(CapabilityBus::new());
    let settings = SettingsValues::new();
    backend.load(&plugin, &settings)?;
    backend.start(&plugin, &settings, &bus)?;
    let pid = backend.process_id("melody.mock.tree").ok_or("缺少进程号")?;

    let child_pid_path = config_root.path().join("mock-child.pid");
    let deadline = Instant::now() + Duration::from_secs(3);
    while !child_pid_path.is_file() {
        if Instant::now() >= deadline {
            return Err("等待 mock 孙进程启动超时".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let child_pid = std::fs::read_to_string(&child_pid_path)?.trim().to_string();
    assert!(
        process_group_members(&pid.to_string())?.contains(&child_pid),
        "孙进程必须与 sidecar 同组"
    );

    backend.stop("melody.mock.tree", &bus)?;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let members = process_group_members(&pid.to_string())?;
        if members.is_empty() {
            break;
        }
        if Instant::now() >= deadline {
            return Err(format!("停止后进程组仍有成员：{members:?}").into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// `ps` 里属于指定进程组的 pid 列表。
#[cfg(unix)]
fn process_group_members(pgid: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let output = Command::new("ps")
        .args(["-A", "-o", "pid=,pgid="])
        .output()?;
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(text
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let pid = parts.next()?;
            let group = parts.next()?;
            (group == pgid && pid != pgid).then(|| pid.to_string())
        })
        .collect())
}

/// 宿主动作：`pick_path` 到达渲染线程，结果经 `host_action_result` 回填。
#[test]
fn host_actions_round_trip_to_the_plugin() -> TestResult {
    let config_root = TempDir::new()?;
    let program = mock_program()?;
    let bus = Arc::new(CapabilityBus::new());
    let settings = SettingsValues::new();
    let mut backend = sidecar_backend(config_root.path());

    let pick = discover(&write_sidecar_package(
        config_root.path(),
        "melody.mock.pick",
        &program,
    )?)?;
    backend.load(&pick, &settings)?;
    backend.start(&pick, &settings, &bus)?;
    backend.render("melody.mock.pick", &settings)?;
    let action = collect_pushes(
        &mut backend,
        "melody.mock.pick",
        Duration::from_secs(3),
        |pushes| {
            pushes.iter().any(|push| {
                matches!(
                    push,
                    PluginPush::HostAction(melody_plugin_host::HostActionRequest::PickPath { .. })
                )
            })
        },
    )?;
    let request_id = action.iter().find_map(|push| match push {
        PluginPush::HostAction(melody_plugin_host::HostActionRequest::PickPath {
            request_id,
            mode,
            ..
        }) => Some((*request_id, *mode)),
        _ => None,
    });
    let (request_id, mode) = request_id.ok_or("缺少 pick_path 请求")?;
    assert_eq!(mode, melody_plugin_host::PathPickMode::Directory);
    backend.respond_host_action(
        "melody.mock.pick",
        request_id,
        true,
        Some("/tmp/picked"),
        None,
    )?;
    let log = config_root.path().join("mock-frames.log");
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        if text.contains("host_action_result") && text.contains("/tmp/picked") {
            break;
        }
        if Instant::now() >= deadline {
            return Err(format!("等待 host_action_result 超时，已收到：{text}").into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    // 剪贴板请求走同一队列，只是不需要回填。
    let clip = discover(&write_sidecar_package(
        config_root.path(),
        "melody.mock.clip",
        &program,
    )?)?;
    backend.load(&clip, &settings)?;
    backend.start(&clip, &settings, &bus)?;
    let clip_action = collect_pushes(
        &mut backend,
        "melody.mock.clip",
        Duration::from_secs(3),
        |pushes| {
            pushes.iter().any(|push| {
                matches!(
                    push,
                    PluginPush::HostAction(
                        melody_plugin_host::HostActionRequest::ClipboardWrite { .. }
                    )
                )
            })
        },
    )?;
    assert!(clip_action.iter().any(|push| matches!(
        push,
        PluginPush::HostAction(melody_plugin_host::HostActionRequest::ClipboardWrite { text, .. })
            if text == "来自旁路"
    )));

    backend.stop("melody.mock.pick", &bus)?;
    backend.stop("melody.mock.clip", &bus)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// 重启回归：协议协商状态不得跨进程复用
// ---------------------------------------------------------------------------

/// 同一个插件在 v2 → v1 → v2 之间反复重启：每次都必须按**新进程**的 `ready`
/// 重新协商，不能沿用上一个进程的结果。
///
/// - v2 → v1：旧实现会立即返回缓存的 v2，继续发 `authorized_dirs_changed`；
/// - v1 → v2：旧实现会停在 v1，`[[exports]]` 永远不注册、v2 帧永远不发。
#[test]
fn protocol_negotiation_is_reset_on_every_restart() -> TestResult {
    const PLUGIN: &str = "melody.mock.restart";

    let config_root = TempDir::new()?;
    let program = mock_program()?;
    let package =
        write_sidecar_package_with_exports(config_root.path(), PLUGIN, &program, "notes.search")?;
    let plugin = discover(&package)?;
    let mut backend = sidecar_backend(config_root.path());
    let bus = Arc::new(CapabilityBus::new());
    let settings = SettingsValues::new();
    let protocol_file = config_root.path().join("mock-protocol");
    let frames_log = config_root.path().join("mock-frames.log");

    let restart = |backend: &mut SidecarPluginBackend,
                   bus: &Arc<CapabilityBus>,
                   protocol: u32|
     -> Result<(), Box<dyn std::error::Error>> {
        std::fs::write(&protocol_file, protocol.to_string())?;
        backend.start(&plugin, &settings, bus)?;
        Ok(())
    };

    // 1) v2：注册能力，`authorized_dirs_changed` 允许发送。
    restart(&mut backend, &bus, 2)?;
    assert_eq!(backend.negotiated_protocol(PLUGIN), Some(2));
    assert!(bus.is_running(PLUGIN)?, "v2 必须注册 [[exports]]");
    let docs = config_root.path().join("docs");
    std::fs::create_dir_all(&docs)?;
    let mut authorized = BTreeMap::new();
    authorized.insert(PLUGIN.to_string(), vec![docs.clone()]);
    backend.set_authorized_dirs(&authorized);
    wait_for_log(
        &frames_log,
        "authorized_dirs_changed",
        Duration::from_secs(3),
    )?;

    // 2) v2 → v1：协商结果必须回到 1，能力注销，v2-only 帧不再发送。
    std::fs::remove_file(&frames_log).ok();
    restart(&mut backend, &bus, 1)?;
    assert_eq!(
        backend.negotiated_protocol(PLUGIN),
        Some(1),
        "重启为 v1 后不能沿用上一次的 v2"
    );
    assert!(
        !bus.is_running(PLUGIN)?,
        "v1 进程不得继续挂着上一次注册的能力"
    );
    let other = config_root.path().join("other");
    std::fs::create_dir_all(&other)?;
    let mut changed = BTreeMap::new();
    changed.insert(PLUGIN.to_string(), vec![other]);
    backend.set_authorized_dirs(&changed);
    std::thread::sleep(Duration::from_millis(200));
    let text = std::fs::read_to_string(&frames_log).unwrap_or_default();
    assert!(
        !text.contains("authorized_dirs_changed"),
        "v1 进程不能收到 v2-only 帧：{text}"
    );

    // 3) v1 → v2：协商结果必须回到 2，能力重新注册，v2 帧恢复发送。
    restart(&mut backend, &bus, 2)?;
    assert_eq!(
        backend.negotiated_protocol(PLUGIN),
        Some(2),
        "从 v1 升级回 v2 后不能继续停在 v1"
    );
    assert!(bus.is_running(PLUGIN)?, "v2 重启后必须重新注册能力");
    let output = bus.invoke(
        melody_core::plugin::HOST_CALLER_ID,
        PLUGIN,
        "notes.search",
        "{\"q\":\"a\"}",
    )?;
    let value: serde_json::Value = serde_json::from_str(&output)?;
    assert_eq!(value["echo"], "notes.search", "重启后的能力调用必须可用");

    let third = config_root.path().join("third");
    std::fs::create_dir_all(&third)?;
    let mut changed = BTreeMap::new();
    changed.insert(PLUGIN.to_string(), vec![third]);
    backend.set_authorized_dirs(&changed);
    wait_for_log(
        &frames_log,
        "authorized_dirs_changed",
        Duration::from_secs(3),
    )?;

    backend.stop(PLUGIN, &bus)?;
    Ok(())
}

/// 子窗口事件派发时必须带上窗口上下文（`window_id`），主窗口不带该键。
#[test]
fn dispatch_carries_the_window_context() -> TestResult {
    const PLUGIN: &str = "melody.mock.basic";

    let config_root = TempDir::new()?;
    let program = mock_program()?;
    let bus = Arc::new(CapabilityBus::new());
    let settings = SettingsValues::new();
    let mut backend = sidecar_backend(config_root.path());
    let package = write_sidecar_package(config_root.path(), PLUGIN, &program)?;
    let plugin = discover(&package)?;
    backend.load(&plugin, &settings)?;
    backend.start(&plugin, &settings, &bus)?;

    let event = UiEvent::ButtonClick {
        id: "run".to_string(),
    };
    // 主窗口：`window_id` 必须整个键都不出现（向后兼容旧插件）。
    backend.dispatch(PLUGIN, &event, &settings)?;
    // 子窗口：带上窗口 id。
    backend.dispatch_in_window(PLUGIN, Some("preview"), &event, &settings)?;

    let log = config_root.path().join("mock-frames.log");
    wait_for_log(&log, "\"window_id\":\"preview\"", Duration::from_secs(3))?;
    let text = std::fs::read_to_string(&log)?;
    let dispatch_frames: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with("{\"type\":\"dispatch\""))
        .collect();
    assert_eq!(dispatch_frames.len(), 2, "两条 dispatch 帧：{text}");
    assert!(
        !dispatch_frames[0].contains("window_id"),
        "主窗口帧不得出现 window_id：{}",
        dispatch_frames[0]
    );
    assert!(
        dispatch_frames[1].contains("\"window_id\":\"preview\""),
        "子窗口帧必须带 window_id：{}",
        dispatch_frames[1]
    );

    backend.stop(PLUGIN, &bus)?;
    Ok(())
}

/// 等日志里出现某个帧类型（mock 把收到的帧追加到 `mock-frames.log`）。
fn wait_for_log(
    path: &Path,
    needle: &str,
    timeout: Duration,
) -> Result<(), Box<dyn std::error::Error>> {
    let deadline = Instant::now() + timeout;
    loop {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        if text.contains(needle) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!("等待 `{needle}` 超时，已收到：{text}").into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

// ---------------------------------------------------------------------------
// 代际隔离：重启时旧进程的 pending 与推流不得污染新进程
// ---------------------------------------------------------------------------

/// 重启时旧进程还有在途异步请求、队列里还有旧推流：
/// 新进程不得继承这些状态（否则旧请求超时会把新进程标成 Faulted，
/// 旧视图 / 终端字节会画到新进程界面上）。
#[test]
fn restart_isolates_previous_generation_pending_and_pushes() -> TestResult {
    const PLUGIN: &str = "melody.mock.stale";

    let config_root = TempDir::new()?;
    let program = mock_program()?;
    let package = write_sidecar_package(config_root.path(), PLUGIN, &program)?;
    let plugin = discover(&package)?;
    // 较短超时：旧代际的在途请求会在重启后很快到期，能真实检验「是否会被
    // expire() 推一条失败结局」；留出余量避免全 workspace 并发负载下冷启动误超。
    let mut backend = SidecarPluginBackend::new(
        SidecarConfig::new(config_root.path())
            .with_request_timeout(Duration::from_millis(1200))
            .with_stop_grace(Duration::from_secs(1)),
    );
    let bus = Arc::new(CapabilityBus::new());
    let settings = SettingsValues::new();
    let stale_marker = config_root.path().join("mock-stale-once");

    // 第一代进程：render 不回应答，只推旧视图 + 旧终端字节。
    std::fs::write(&stale_marker, b"1")?;
    backend.start(&plugin, &settings, &bus)?;
    backend.render_async(PLUGIN, &settings)?;
    let stale = collect_pushes(&mut backend, PLUGIN, Duration::from_secs(3), |pushes| {
        pushes
            .iter()
            .any(|push| matches!(push, PluginPush::ViewPatched(_)))
            && pushes
                .iter()
                .any(|push| matches!(push, PluginPush::TerminalOutput { .. }))
    })?;
    assert!(
        stale
            .iter()
            .any(|push| matches!(push, PluginPush::ViewPatched(_))),
        "第一代必须推出过旧补丁：{stale:?}"
    );
    // 故意不 drain：旧推流留在队列里，模拟「重启时还有未取走的帧」。

    // 重启：新进程正常应答。
    backend.start(&plugin, &settings, &bus)?;

    // 旧代际的推流必须已被丢弃，新进程的队列里不能有 stale 内容。
    let after_restart = backend.drain_push_events(PLUGIN);
    assert!(
        !after_restart.iter().any(|push| match push {
            PluginPush::ViewPatched(ops) => ops
                .iter()
                .any(|op| matches!(op, ViewPatchOp::AppendText { delta, .. } if delta == "stale")),
            PluginPush::TerminalOutput { bytes, .. } => bytes == b"stale",
            _ => false,
        }),
        "重启后不得残留上一代推流：{after_restart:?}"
    );

    // 旧的在途 render 已作废：不会被 `expire()` 推一条失败结局。
    // 等到远超旧请求的超时时间，仍不应出现失败结局。
    std::thread::sleep(Duration::from_millis(1200));
    let settled = backend.drain_push_events(PLUGIN);
    assert!(
        !settled.iter().any(|push| matches!(
            push,
            PluginPush::RequestSettled(outcome) if !outcome.ok
        )),
        "旧代际的在途请求不得在新进程上产生失败结局：{settled:?}"
    );
    assert!(
        !settled
            .iter()
            .any(|push| matches!(push, PluginPush::Fault { .. })),
        "旧代际不得把新进程标成故障：{settled:?}"
    );

    // 新进程本身仍然可用。
    let view = backend.render(PLUGIN, &settings)?;
    assert!(
        matches!(&view, ViewNode::Empty { title, .. } if title == "sidecar ok"),
        "重启后新进程必须正常渲染：{view:?}"
    );

    backend.stop(PLUGIN, &bus)?;
    Ok(())
}

/// 旧进程退出时的 EOF 不能清掉新进程刚注册的在途请求。
#[test]
fn stale_reader_eof_does_not_cancel_new_generation_requests() -> TestResult {
    const PLUGIN: &str = "melody.mock.stale";

    let config_root = TempDir::new()?;
    let program = mock_program()?;
    let package = write_sidecar_package(config_root.path(), PLUGIN, &program)?;
    let plugin = discover(&package)?;
    let mut backend = sidecar_backend(config_root.path());
    let bus = Arc::new(CapabilityBus::new());
    let settings = SettingsValues::new();
    std::fs::write(config_root.path().join("mock-stale-once"), b"1")?;

    backend.start(&plugin, &settings, &bus)?;
    // 旧进程的 render 永远不答，第一代读线程会在重启时收到 EOF。
    backend.render_async(PLUGIN, &settings)?;
    backend.start(&plugin, &settings, &bus)?;

    // 新进程的 render 必须正常完成，而不是被旧读线程的 EOF 提前取消。
    backend.render_async(PLUGIN, &settings)?;
    let settled = collect_pushes(&mut backend, PLUGIN, Duration::from_secs(5), |pushes| {
        pushes.iter().any(|push| {
            matches!(
                push,
                PluginPush::RequestSettled(outcome)
                    if outcome.request == melody_plugin_host::BackendRequestKind::Render && outcome.ok
            )
        })
    })?;
    let render_ok = settled.iter().any(|push| {
        matches!(
            push,
            PluginPush::RequestSettled(outcome)
                if outcome.request == melody_plugin_host::BackendRequestKind::Render
                    && outcome.ok
                    && outcome.view.is_some()
        )
    });
    assert!(render_ok, "新代际的 render 必须成功：{settled:?}");

    backend.stop(PLUGIN, &bus)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// 异步启动失败：结局必须按新代际送达，宿主不能停在 Starting
// ---------------------------------------------------------------------------

/// `start_async` 的进程拉起失败必须变成一条**新代际**的失败结局。
///
/// `spawn_process` 第一件事就是切代；若失败结局用调用前的旧代际投递，代际
/// 校验会把它静默丢弃，宿主就永远停在 `Starting`，也永远不计入故障计数。
#[test]
fn async_start_failure_settles_with_the_new_generation() -> TestResult {
    const PLUGIN: &str = "melody.mock.nobinary";

    let config_root = TempDir::new()?;
    let program = mock_program()?;
    let package = write_sidecar_package(config_root.path(), PLUGIN, &program)?;
    let plugin = discover(&package)?;
    let mut backend = sidecar_backend(config_root.path());
    let bus = Arc::new(CapabilityBus::new());
    let settings = SettingsValues::new();
    // 先正常加载（加载期会校验入口），再把入口清空：失败点因此落在
    // `spawn_process` 内部，也就是 `begin_new_process()` 之后。
    backend.load(&plugin, &settings)?;
    let entry = package.join(format!("bin/{}", sidecar_binary_name()));
    std::fs::write(&entry, b"")?;

    let queued = Instant::now();
    backend.start_async(&plugin, &settings, &bus)?;
    assert!(
        queued.elapsed() < Duration::from_millis(200),
        "start_async 必须立刻返回，实际耗时 {:?}",
        queued.elapsed()
    );

    let settled = collect_pushes(&mut backend, PLUGIN, Duration::from_secs(5), |pushes| {
        pushes.iter().any(|push| {
            matches!(
                push,
                PluginPush::RequestSettled(outcome)
                    if outcome.request == melody_plugin_host::BackendRequestKind::Start
            )
        })
    })?;
    let outcome = settled
        .iter()
        .find_map(|push| match push {
            PluginPush::RequestSettled(outcome)
                if outcome.request == melody_plugin_host::BackendRequestKind::Start =>
            {
                Some(outcome)
            }
            _ => None,
        })
        .ok_or("启动失败必须交付一条 Start 结局")?;
    assert!(
        !outcome.ok,
        "空入口文件必须失败，而不是报告启动成功：{outcome:?}"
    );
    assert!(
        outcome
            .error
            .as_deref()
            .is_some_and(|error| error.contains("旁路")),
        "失败原因必须可诊断：{outcome:?}"
    );
    // worker 线程按插件长期存活（供重试），但绝不能留下子进程。
    assert!(
        backend.process_id(PLUGIN).is_none(),
        "启动失败后不能留下活进程"
    );

    backend.unload(PLUGIN)?;
    Ok(())
}

/// 真实 spawn 失败的异步启动必须能驱动宿主的故障计数与自动停用。
///
/// 这条覆盖的是「失败结局是否到达渲染线程」：只要结局按新代际投递，宿主就会
/// 把它计入 `Faulted`；连续三次即可自动停用，而不是永远停在 `Starting`。
#[test]
fn repeated_async_start_failures_are_observable_by_the_host() -> TestResult {
    const PLUGIN: &str = "melody.mock.nobinary";

    let config_root = TempDir::new()?;
    let program = mock_program()?;
    let package = write_sidecar_package(config_root.path(), PLUGIN, &program)?;
    let plugin = discover(&package)?;
    let mut backend = sidecar_backend(config_root.path());
    let bus = Arc::new(CapabilityBus::new());
    let settings = SettingsValues::new();
    backend.load(&plugin, &settings)?;
    std::fs::write(package.join(format!("bin/{}", sidecar_binary_name())), b"")?;

    for round in 0..3 {
        backend.start_async(&plugin, &settings, &bus)?;
        let settled = collect_pushes(&mut backend, PLUGIN, Duration::from_secs(5), |pushes| {
            pushes.iter().any(|push| {
                matches!(
                    push,
                    PluginPush::RequestSettled(outcome)
                        if outcome.request == melody_plugin_host::BackendRequestKind::Start
                )
            })
        })?;
        let failed = settled.iter().any(|push| {
            matches!(
                push,
                PluginPush::RequestSettled(outcome)
                    if outcome.request == melody_plugin_host::BackendRequestKind::Start
                        && !outcome.ok
            )
        });
        assert!(
            failed,
            "第 {round} 次启动失败必须交付可观察的失败结局：{settled:?}"
        );
        assert!(
            backend.process_id(PLUGIN).is_none(),
            "第 {round} 次失败后不能留下活进程"
        );
    }

    backend.unload(PLUGIN)?;
    Ok(())
}
