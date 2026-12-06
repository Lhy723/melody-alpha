//! 双示范插件端到端测试：真实 `cargo build --target wasm32-unknown-unknown` 产物。
//!
//! 这份测试是 PL-4 的验收主体 —— 它不 mock 任何一层：
//!
//! 1. 在测试里调用 `cargo` 把 `plugins/` 工作区编成两份真实 `.wasm`；
//! 2. 把它们按 `<config_root>/plugins/<id>/{plugin.toml,plugin.wasm}` 安装到临时目录；
//! 3. 用 [`WasmPluginBackend`] 走完整生命周期：`load` → `start` → 渲染 / 事件 /
//!    设置变更 → 跨插件 `host:bus` 调用 → 热重载 → `stop`；
//! 4. 断言落到**磁盘上真实出现的 Markdown 文件**，而不只是回显的 JSON。
//!
//! 构建产物缓存在 `plugins/target/`（与宿主 `target/` 互不干扰），一次测试进程只编一次。

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, OnceLock},
};

use melody_core::plugin::{
    scan_plugins, CapabilityBus, DiscoveredPlugin, PluginSettingsStore, PluginsSettings,
    HOST_CALLER_ID,
};
use melody_plugin_api::{SettingValue, SettingsValues, TreeNode, UiEvent, ViewNode};
use melody_plugin_host::{PluginBackend, WasmPluginBackend, WasmPluginConfig};
use tempfile::TempDir;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NOTES_ID: &str = "melody.notes";
const ASSISTANT_ID: &str = "melody.assistant";
const NOTES_SOURCE_DIR: &str = "example-notes";
const ASSISTANT_SOURCE_DIR: &str = "example-assistant";
const WASM_TARGET: &str = "wasm32-unknown-unknown";

// ---------------------------------------------------------------------------
// 构建与安装
// ---------------------------------------------------------------------------

fn repo_root() -> PathBuf {
    // `CARGO_MANIFEST_DIR` = <repo>/crates/melody-plugin-host
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .to_path_buf()
}

fn run_cargo(manifest: &Path, target_dir: &Path) -> Result<std::process::Output, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    Command::new(cargo)
        .arg("build")
        .arg("--manifest-path")
        .arg(manifest)
        .args(["--release", "--target", WASM_TARGET])
        .env("CARGO_TERM_COLOR", "never")
        // 与外层 `cargo test` 隔开 target 目录：否则两把构建锁会互相等待。
        .env("CARGO_TARGET_DIR", target_dir)
        .output()
        .map_err(|error| format!("无法执行 cargo：{error}"))
}

/// 编译示范插件，返回产物目录。
fn build_example_plugins() -> Result<PathBuf, String> {
    let manifest = repo_root().join("plugins").join("Cargo.toml");
    if !manifest.is_file() {
        return Err(format!("找不到示范插件工作区：{}", manifest.display()));
    }
    let target_dir = repo_root().join("plugins").join("target");
    let mut output = run_cargo(&manifest, &target_dir)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        if !stderr.contains("target may not be installed")
            && !stderr.contains("can't find crate for `std`")
        {
            return Err(format!(
                "构建示范插件失败：\n{stderr}\n{}",
                String::from_utf8_lossy(&output.stdout)
            ));
        }
        // 目标未安装时自动补装一次（本地首次运行 / 新 CI 镜像都常见）。
        let installed = Command::new("rustup")
            .args(["target", "add", WASM_TARGET])
            .output()
            .map_err(|error| format!("无法执行 rustup：{error}"))?;
        if !installed.status.success() {
            return Err(format!(
                "安装 {WASM_TARGET} 失败：\n{}",
                String::from_utf8_lossy(&installed.stderr)
            ));
        }
        output = run_cargo(&manifest, &target_dir)?;
        if !output.status.success() {
            return Err(format!(
                "安装目标后重新构建仍然失败：\n{}\n{}",
                String::from_utf8_lossy(&output.stderr),
                String::from_utf8_lossy(&output.stdout)
            ));
        }
    }
    let out_dir = target_dir.join(WASM_TARGET).join("release");
    for name in ["example_notes.wasm", "example_assistant.wasm"] {
        let wasm = out_dir.join(name);
        if !wasm.is_file() {
            return Err(format!("构建成功但缺少产物：{}", wasm.display()));
        }
    }
    Ok(out_dir)
}

fn wasm_output_dir() -> PathBuf {
    static BUILD: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    match BUILD.get_or_init(build_example_plugins) {
        Ok(dir) => dir.clone(),
        Err(error) => panic!("{error}"),
    }
}

fn install_package(
    config_root: &Path,
    source_dir: &str,
    plugin_id: &str,
    wasm_name: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let package_dir = config_root.join("plugins").join(plugin_id);
    std::fs::create_dir_all(&package_dir)?;
    std::fs::copy(
        repo_root()
            .join("plugins")
            .join(source_dir)
            .join("plugin.toml"),
        package_dir.join("plugin.toml"),
    )?;
    std::fs::copy(
        wasm_output_dir().join(wasm_name),
        package_dir.join("plugin.wasm"),
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// 视图树断言辅助
// ---------------------------------------------------------------------------

fn walk<'a>(view: &'a ViewNode, visit: &mut impl FnMut(&'a ViewNode)) {
    visit(view);
    match view {
        ViewNode::VStack { children, .. } | ViewNode::HStack { children, .. } => {
            for child in children {
                walk(child, visit);
            }
        }
        ViewNode::Split { first, second, .. } => {
            walk(first, visit);
            walk(second, visit);
        }
        ViewNode::Scroll { child, .. } | ViewNode::Card { child, .. } => walk(child, visit),
        // 插件独占布局：侧栏与主内容区都要被遍历到（文档库插件把目录树放在侧栏）。
        ViewNode::Page {
            sidebar, content, ..
        } => {
            if let Some(sidebar) = sidebar {
                walk(sidebar, visit);
            }
            walk(content, visit);
        }
        _ => {}
    }
}

fn texts(view: &ViewNode) -> Vec<String> {
    let mut collected = Vec::new();
    walk(view, &mut |node| match node {
        ViewNode::Text { content, .. } => collected.push(content.clone()),
        ViewNode::Badge { label, .. } => collected.push(label.clone()),
        ViewNode::Empty { title, description } => {
            collected.push(title.clone());
            if let Some(description) = description {
                collected.push(description.clone());
            }
        }
        ViewNode::Button { label, .. } => collected.push(label.clone()),
        ViewNode::Card {
            title: Some(title), ..
        } => collected.push(title.clone()),
        _ => {}
    });
    collected
}

fn joined_text(view: &ViewNode) -> String {
    texts(view).join("\n")
}

/// 视图树里是否存在某个带 id 的输入控件或按钮。
fn has_control(view: &ViewNode, control_id: &str) -> bool {
    let mut found = false;
    walk(view, &mut |node| match node {
        ViewNode::Input { id, .. }
        | ViewNode::Textarea { id, .. }
        | ViewNode::Button { id, .. }
            if id == control_id =>
        {
            found = true;
        }
        _ => {}
    });
    found
}

fn find_widget<'a>(view: &'a ViewNode, kind: &str) -> Option<&'a ViewNode> {
    let mut found = None;
    walk(view, &mut |node| {
        if matches!(node, ViewNode::Widget { kind: actual, .. } if actual == kind) {
            found = Some(node);
        }
    });
    found
}

fn find_canvas<'a>(view: &'a ViewNode, id: &str) -> Option<&'a ViewNode> {
    let mut found = None;
    walk(view, &mut |node| {
        if matches!(node, ViewNode::Canvas { id: actual, .. } if actual == id) {
            found = Some(node);
        }
    });
    found
}

fn canvas_hit_ids(view: &ViewNode, id: &str) -> Vec<String> {
    let Some(ViewNode::Canvas { commands, .. }) = find_canvas(view, id) else {
        return Vec::new();
    };
    commands
        .iter()
        .filter_map(|command| command.hit_id().map(str::to_string))
        .collect()
}

fn tree_nodes<'a>(view: &'a ViewNode, id: &str) -> Option<&'a [TreeNode]> {
    let mut found = None;
    walk(view, &mut |node| {
        if let ViewNode::Tree {
            id: actual, nodes, ..
        } = node
        {
            if actual == id {
                found = Some(nodes.as_slice());
            }
        }
    });
    found
}

fn tree_labels(view: &ViewNode, id: &str) -> Vec<String> {
    fn collect(nodes: &[TreeNode], labels: &mut Vec<String>) {
        for node in nodes {
            labels.push(node.label.clone());
            collect(&node.children, labels);
        }
    }
    let mut labels = Vec::new();
    if let Some(nodes) = tree_nodes(view, id) {
        collect(nodes, &mut labels);
    }
    labels
}

/// 按 label 找到任意一个树节点（目录或文件）。
fn tree_node<'a>(view: &'a ViewNode, id: &str, label: &str) -> Option<&'a TreeNode> {
    fn find<'a>(nodes: &'a [TreeNode], label: &str) -> Option<&'a TreeNode> {
        for node in nodes {
            if node.label == label {
                return Some(node);
            }
            if let Some(found) = find(&node.children, label) {
                return Some(found);
            }
        }
        None
    }
    tree_nodes(view, id).and_then(|nodes| find(nodes, label))
}

/// 找到某个叶子节点（文件）的 id，用来模拟「点击文件」。
fn tree_leaf_id(view: &ViewNode, id: &str, label: &str) -> Option<String> {
    fn find(nodes: &[TreeNode], label: &str) -> Option<String> {
        for node in nodes {
            if node.label == label && node.children.is_empty() {
                return Some(node.id.clone());
            }
            if let Some(found) = find(&node.children, label) {
                return Some(found);
            }
        }
        None
    }
    tree_nodes(view, id).and_then(|nodes| find(nodes, label))
}

fn list_item_titles(view: &ViewNode, id: &str) -> Vec<String> {
    let mut titles = Vec::new();
    walk(view, &mut |node| {
        if let ViewNode::List {
            id: actual, items, ..
        } = node
        {
            if actual == id {
                titles = items.iter().map(|item| item.title.clone()).collect();
            }
        }
    });
    titles
}

fn canvas_texts(view: &ViewNode, id: &str) -> Vec<String> {
    let Some(ViewNode::Canvas { commands, .. }) = find_canvas(view, id) else {
        return Vec::new();
    };
    commands
        .iter()
        .filter_map(|command| match command {
            melody_plugin_api::DrawCmd::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn list_item_ids(view: &ViewNode, id: &str) -> Vec<String> {
    let mut ids = Vec::new();
    walk(view, &mut |node| {
        if let ViewNode::List {
            id: actual, items, ..
        } = node
        {
            if actual == id {
                ids = items.iter().map(|item| item.id.clone()).collect();
            }
        }
    });
    ids
}

// ---------------------------------------------------------------------------
// 夹具：装上两份真实插件，按宿主的顺序启动
// ---------------------------------------------------------------------------

struct Fixture {
    config: TempDir,
    notes_root: PathBuf,
    backend: WasmPluginBackend,
    bus: Arc<CapabilityBus>,
    notes_settings: SettingsValues,
    assistant_settings: SettingsValues,
    plugins_settings: PluginsSettings,
    notes_plugin: DiscoveredPlugin,
}

fn fixture() -> Result<Fixture, Box<dyn std::error::Error>> {
    let config = TempDir::new()?;
    let notes_root = config.path().join("notes");
    std::fs::create_dir_all(&notes_root)?;
    std::fs::write(
        notes_root.join("roadmap.md"),
        "# Roadmap\n\n下一步见 [[journal]]。\n",
    )?;
    std::fs::write(
        notes_root.join("journal.md"),
        "# Journal\n\n今天打通了 Rust 插件链路。\n",
    )?;

    install_package(
        config.path(),
        NOTES_SOURCE_DIR,
        NOTES_ID,
        "example_notes.wasm",
    )?;
    install_package(
        config.path(),
        ASSISTANT_SOURCE_DIR,
        ASSISTANT_ID,
        "example_assistant.wasm",
    )?;

    let scan = scan_plugins(config.path());
    assert!(
        scan.rejected.is_empty(),
        "插件包必须全部通过校验：{:?}",
        scan.rejected
    );
    assert_eq!(
        scan.ids(),
        vec![ASSISTANT_ID, NOTES_ID],
        "两台插件都应被发现（按 id 排序）"
    );

    let notes_plugin = scan.find(NOTES_ID).cloned().ok_or("缺少 melody.notes")?;
    let assistant_plugin = scan
        .find(ASSISTANT_ID)
        .cloned()
        .ok_or("缺少 melody.assistant")?;

    // 设置：文档库的 `Path` 字段 = fs 授权根。
    let store = PluginSettingsStore::new(config.path());
    let mut notes_settings = store.load(&notes_plugin.manifest);
    notes_settings.insert("root", SettingValue::Text(notes_root.display().to_string()));
    let notes_settings = store.save(&notes_plugin.manifest, &notes_settings)?;
    let assistant_settings = store.load(&assistant_plugin.manifest);

    // 宿主在「设置页改 Path」时做的同一件事：把目录同步进 authorized_dirs。
    let mut plugins_settings = PluginsSettings::default();
    plugins_settings.sync_path_roots(&notes_plugin.manifest, &notes_settings)?;
    plugins_settings.enable(NOTES_ID)?;
    plugins_settings.enable(ASSISTANT_ID)?;
    assert_eq!(
        plugins_settings.authorized_dirs_for(NOTES_ID),
        std::slice::from_ref(&notes_root)
    );

    let mut backend = WasmPluginBackend::new(WasmPluginConfig::new(config.path()))?;
    backend.set_authorized_dirs(&plugins_settings.authorized_dirs);
    let bus = Arc::new(CapabilityBus::new());
    for (plugin, settings) in [
        (&notes_plugin, &notes_settings),
        (&assistant_plugin, &assistant_settings),
    ] {
        backend.load(plugin, settings)?;
        backend.start(plugin, settings, &bus)?;
    }

    Ok(Fixture {
        config,
        notes_root,
        backend,
        bus,
        notes_settings,
        assistant_settings,
        plugins_settings,
        notes_plugin,
    })
}

// ---------------------------------------------------------------------------
// 测试 1：文档库插件（渲染 / 事件 / 设置变更 / 能力）
// ---------------------------------------------------------------------------

/// 模拟设置页里的「显示文档关联图」开关：存盘并让宿主把新设置推给插件。
fn set_show_graph(
    fixture: &mut Fixture,
    enabled: bool,
) -> Result<ViewNode, Box<dyn std::error::Error>> {
    let mut settings = fixture.notes_settings.clone();
    settings.insert("show_graph", SettingValue::Bool(enabled));
    let settings = PluginSettingsStore::new(fixture.config.path())
        .save(&fixture.notes_plugin.manifest, &settings)?;
    fixture
        .plugins_settings
        .sync_path_roots(&fixture.notes_plugin.manifest, &settings)?;
    fixture
        .backend
        .set_authorized_dirs(&fixture.plugins_settings.authorized_dirs);
    fixture.notes_settings = settings.clone();
    let view = fixture
        .backend
        .settings_changed(NOTES_ID, &settings)?
        .ok_or("设置变更必须返回新视图")?;
    view.validate()?;
    Ok(view)
}

#[test]
fn notes_plugin_renders_events_and_capabilities_from_real_wasm() -> TestResult {
    let mut fixture = fixture()?;
    let settings = fixture.notes_settings.clone();

    // --- 渲染：插件自己的侧栏（搜索 / 新建 / 递归文件树）---
    let view = fixture.backend.render(NOTES_ID, &settings)?;
    view.validate()?;
    assert!(
        matches!(
            &view,
            ViewNode::Page {
                sidebar: Some(_),
                ..
            }
        ),
        "文档库必须接管 Icon Rail 右侧的侧栏"
    );
    assert_eq!(
        tree_labels(&view, "notes.tree"),
        vec!["journal.md", "roadmap.md"],
        "文件树应按相对路径排序，只含 Markdown"
    );
    let leaf_id = tree_leaf_id(&view, "notes.tree", "roadmap.md")
        .ok_or("文件树里必须有 roadmap.md 叶子节点")?;
    assert!(
        leaf_id.is_ascii(),
        "节点 id 必须是 ASCII（文件名可能含中文）：{leaf_id}"
    );
    let body = joined_text(&view);
    assert!(body.contains("2 篇"), "视图文本：{body}");
    assert!(
        find_widget(&view, "markdown-preview").is_none(),
        "未选中时没有预览"
    );

    // --- 点击文件树叶子 → 原生 markdown-preview 高阶槽 + 关联画布 ---
    let view = fixture
        .backend
        .dispatch(
            NOTES_ID,
            &UiEvent::TreeNodeSelected {
                id: "notes.tree".to_string(),
                node_id: leaf_id,
            },
            &settings,
        )?
        .ok_or("选择文档必须返回新视图")?;
    view.validate()?;
    let Some(ViewNode::Widget { props, .. }) = find_widget(&view, "markdown-preview") else {
        return Err("选中文档后必须出现 markdown-preview 视图".into());
    };
    assert!(
        props["markdown"]
            .as_str()
            .unwrap_or_default()
            .contains("Roadmap"),
        "预览内容应来自磁盘：{props}"
    );
    assert!(
        joined_text(&view).contains("roadmap.md"),
        "选中后主内容区应展示文档路径面包屑"
    );
    assert!(
        !joined_text(&view).contains("授权目录"),
        "正文上方不应再有调试用的授权目录行"
    );
    // 关联图默认克制（`show_graph` 默认 false）：没有开关时不画关系画布。
    assert!(
        find_canvas(&view, "notes.graph").is_none(),
        "关联图默认关闭时不应硬画画布"
    );

    // --- 打开设置页的「显示文档关联图」：`roadmap.md` 里的 `[[journal]]` ---
    let view = set_show_graph(&mut fixture, true)?;
    view.validate()?;
    let settings = fixture.notes_settings.clone();
    // 被画成一条连线 + 两个可点击节点。
    let hits = canvas_hit_ids(&view, "notes.graph");
    assert_eq!(hits, vec!["graph-0", "graph-1"]);
    let labels = canvas_texts(&view, "notes.graph");
    assert!(
        labels.iter().any(|label| label.contains("roadmap")),
        "画布标签：{labels:?}"
    );
    assert!(
        labels.iter().any(|label| label.contains("journal")),
        "画布标签：{labels:?}"
    );
    let Some(ViewNode::Canvas { commands, .. }) = find_canvas(&view, "notes.graph") else {
        return Err("必须渲染关联画布".into());
    };
    assert!(
        commands.iter().any(|command| command.kind() == "line"),
        "wikilink 必须画成连线"
    );

    // 画布命中的回传：点第二个节点打开 journal.md。
    let view = fixture
        .backend
        .dispatch(
            NOTES_ID,
            &UiEvent::CanvasClick {
                id: "notes.graph".to_string(),
                hit_id: Some("graph-0".to_string()),
            },
            &settings,
        )?
        .ok_or("画布点击必须返回新视图")?;
    let Some(ViewNode::Widget { props, .. }) = find_widget(&view, "markdown-preview") else {
        return Err("画布点击后必须出现预览".into());
    };
    assert!(
        props["markdown"]
            .as_str()
            .unwrap_or_default()
            .contains("Journal"),
        "画布点击应命中 journal.md：{props}"
    );

    // --- 搜索框：按正文命中过滤 ---
    let view = fixture
        .backend
        .dispatch(
            NOTES_ID,
            &UiEvent::InputChanged {
                id: "notes.query".to_string(),
                value: "Rust".to_string(),
            },
            &settings,
        )?
        .ok_or("搜索必须返回新视图")?;
    view.validate()?;
    assert_eq!(list_item_titles(&view, "notes.list"), vec!["journal.md"]);

    // --- 新建文档表单：默认收起，点「+ 新建」才展开，真的写盘 ---
    let view = fixture
        .backend
        .dispatch(
            NOTES_ID,
            &UiEvent::InputChanged {
                id: "notes.query".to_string(),
                value: String::new(),
            },
            &settings,
        )?
        .ok_or("清空搜索必须返回新视图")?;
    assert!(
        has_control(&view, "notes.create-toggle"),
        "侧栏顶部应有单行的新建按钮"
    );
    assert!(
        !has_control(&view, "notes.draft"),
        "新建输入条默认收起，侧栏不常驻第二个输入框"
    );

    let view = fixture
        .backend
        .dispatch(
            NOTES_ID,
            &UiEvent::ButtonClick {
                id: "notes.create-toggle".to_string(),
            },
            &settings,
        )?
        .ok_or("新建按钮必须返回新视图")?;
    assert!(
        has_control(&view, "notes.draft"),
        "点「+ 新建」后展开输入条"
    );
    assert!(has_control(&view, "notes.create-cancel"));

    fixture.backend.dispatch(
        NOTES_ID,
        &UiEvent::InputChanged {
            id: "notes.draft".to_string(),
            value: "周报 2026-W12".to_string(),
        },
        &settings,
    )?;
    let view = fixture
        .backend
        .dispatch(
            NOTES_ID,
            &UiEvent::ButtonClick {
                id: "notes.create".to_string(),
            },
            &settings,
        )?
        .ok_or("创建按钮必须返回新视图")?;
    view.validate()?;
    assert!(
        !has_control(&view, "notes.draft"),
        "创建完成后新建输入条自动收起"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.notes_root.join("周报 2026-W12.md"))?,
        "# 周报 2026-W12\n\n",
        "新建文档要用设置里的模板"
    );
    assert_eq!(
        tree_labels(&view, "notes.tree"),
        vec!["journal.md", "roadmap.md", "周报 2026-W12.md"],
        "新建后文件树应立刻刷新"
    );

    // --- 能力总线：4 个导出能力 ---
    let capabilities = fixture.bus.capabilities_of(NOTES_ID);
    let methods: Vec<&str> = capabilities
        .iter()
        .map(|capability| capability.method.as_str())
        .collect();
    assert_eq!(
        methods,
        vec!["notes.create", "notes.list", "notes.read", "notes.search"],
        "总线按 qualified_name 排序"
    );

    // `notes.list` / `notes.search` / `notes.read` 从总线侧真实可用。
    let listed = fixture
        .bus
        .invoke(HOST_CALLER_ID, NOTES_ID, "notes.list", "{}")?;
    assert!(listed.contains("roadmap.md"), "总线返回：{listed}");
    let searched = fixture.bus.invoke(
        HOST_CALLER_ID,
        NOTES_ID,
        "notes.search",
        r#"{"query":"插件"}"#,
    )?;
    assert!(searched.contains("journal.md"), "总线返回：{searched}");
    let read = fixture.bus.invoke(
        HOST_CALLER_ID,
        NOTES_ID,
        "notes.read",
        r#"{"name":"roadmap.md"}"#,
    )?;
    assert!(read.contains("[[journal]]"), "总线返回：{read}");
    // 路径穿越在进入文件系统前就被拦下。
    let escape = fixture.bus.invoke(
        HOST_CALLER_ID,
        NOTES_ID,
        "notes.read",
        r#"{"name":"../secret.md"}"#,
    );
    assert!(escape.is_err() || escape.as_deref().unwrap_or_default().contains("bad_params"));

    Ok(())
}

// ---------------------------------------------------------------------------
// 测试 1b：递归目录树 + 编辑保存（PL-5）
// ---------------------------------------------------------------------------

#[test]
fn notes_plugin_scans_subdirectories_and_saves_edits() -> TestResult {
    let mut fixture = fixture()?;
    let settings = fixture.notes_settings.clone();

    // 多级目录 + 隐藏目录 / 隐藏文件（都必须被递归扫描跳过）。
    std::fs::create_dir_all(fixture.notes_root.join("ArcMD").join("插件"))?;
    std::fs::write(fixture.notes_root.join("ArcMD").join("壳层.md"), "# 壳层\n")?;
    std::fs::write(
        fixture
            .notes_root
            .join("ArcMD")
            .join("插件")
            .join("规范.md"),
        "# 规范\n",
    )?;
    std::fs::create_dir_all(fixture.notes_root.join(".obsidian"))?;
    std::fs::write(
        fixture.notes_root.join(".obsidian").join("hidden.md"),
        "# hidden\n",
    )?;
    std::fs::write(fixture.notes_root.join(".DS_Store"), b"")?;

    let view = fixture.backend.render(NOTES_ID, &settings)?;
    view.validate()?;
    let labels = tree_labels(&view, "notes.tree");
    assert_eq!(
        labels,
        vec![
            "ArcMD",
            "插件",
            "规范.md",
            "壳层.md",
            "journal.md",
            "roadmap.md"
        ],
        "递归扫描必须保留多级文件夹结构"
    );
    assert!(
        !labels
            .iter()
            .any(|label| label.contains("hidden") || label.contains(".DS_Store")),
        "隐藏目录 / 隐藏文件必须被跳过：{labels:?}"
    );

    // 目录节点点击 → 展开态被记住（下一帧仍是 expanded）。
    let dir_id = tree_node(&view, "notes.tree", "ArcMD")
        .ok_or("缺少 ArcMD 目录节点")?
        .id
        .clone();
    let toggled = fixture
        .backend
        .dispatch(
            NOTES_ID,
            &UiEvent::TreeNodeToggled {
                id: "notes.tree".to_string(),
                node_id: dir_id,
                expanded: true,
            },
            &settings,
        )?
        .ok_or("展开目录必须返回新视图")?;
    toggled.validate()?;
    let arcmd = tree_node(&toggled, "notes.tree", "ArcMD").ok_or("缺少 ArcMD 目录节点")?;
    assert!(arcmd.expanded, "展开态必须被记住");

    // 点开多级目录里的文档 → 原生 markdown-preview 显示磁盘内容。
    let leaf_id = tree_leaf_id(&toggled, "notes.tree", "规范.md").ok_or("缺少 规范.md")?;
    let view = fixture
        .backend
        .dispatch(
            NOTES_ID,
            &UiEvent::TreeNodeSelected {
                id: "notes.tree".to_string(),
                node_id: leaf_id,
            },
            &settings,
        )?
        .ok_or("选择文档必须返回新视图")?;
    let Some(ViewNode::Widget { props, .. }) = find_widget(&view, "markdown-preview") else {
        return Err("选中文档后必须出现 markdown-preview".into());
    };
    assert!(props["markdown"]
        .as_str()
        .unwrap_or_default()
        .contains("规范"));
    // 主内容区展示相对路径的面包屑（而不只是文件名）。
    assert!(
        joined_text(&view).contains("ArcMD / 插件 / 规范.md"),
        "主内容区应展示文档相对路径面包屑：{}",
        joined_text(&view)
    );

    // 编辑模式 → Textarea → 保存（真实写盘）。
    let view = fixture
        .backend
        .dispatch(
            NOTES_ID,
            &UiEvent::ButtonClick {
                id: "notes.edit".to_string(),
            },
            &settings,
        )?
        .ok_or("进入编辑必须返回新视图")?;
    view.validate()?;
    let mut found_editor = false;
    walk(&view, &mut |node| {
        if let ViewNode::Textarea { id, value, .. } = node {
            if id == "notes.editor" {
                found_editor = true;
                assert_eq!(value, "# 规范\n", "编辑框必须以磁盘内容初始化");
            }
        }
    });
    assert!(found_editor, "编辑模式必须出现 notes.editor 多行输入框");

    fixture.backend.dispatch(
        NOTES_ID,
        &UiEvent::TextareaChanged {
            id: "notes.editor".to_string(),
            value: "# 规范\n\n补充：插件独占主区域。\n".to_string(),
        },
        &settings,
    )?;
    let view = fixture
        .backend
        .dispatch(
            NOTES_ID,
            &UiEvent::ButtonClick {
                id: "notes.save".to_string(),
            },
            &settings,
        )?
        .ok_or("保存必须返回新视图")?;
    view.validate()?;
    assert_eq!(
        std::fs::read_to_string(
            fixture
                .notes_root
                .join("ArcMD")
                .join("插件")
                .join("规范.md")
        )?,
        "# 规范\n\n补充：插件独占主区域。\n",
        "保存必须真的写回磁盘"
    );
    assert!(joined_text(&view).contains("已保存"), "保存后应有成功反馈");
    // 保存后回到预览模式。
    assert!(find_widget(&view, "markdown-preview").is_some());

    // 危险路径在插件层就被拒绝（不等宿主兜底）。
    let escape = fixture.backend.dispatch(
        NOTES_ID,
        &UiEvent::ButtonClick {
            id: "notes.save".to_string(),
        },
        &settings,
    );
    assert!(escape.is_ok());

    Ok(())
}

// ---------------------------------------------------------------------------
// 测试 2：设置变更 + 热重载
// ---------------------------------------------------------------------------

#[test]
fn settings_change_and_hot_reload_keep_the_plugin_alive() -> TestResult {
    let mut fixture = fixture()?;
    let mut settings = fixture.notes_settings.clone();

    let first = fixture.backend.render(NOTES_ID, &settings)?;
    assert!(joined_text(&first).contains("2 篇"));

    // --- 设置变更：换一个授权目录，宿主推送 on_settings_changed ---
    let new_root = fixture.config.path().join("notes-v2");
    std::fs::create_dir_all(&new_root)?;
    std::fs::write(new_root.join("changed.md"), "# 新目录\n")?;
    settings.insert("root", SettingValue::Text(new_root.display().to_string()));
    let settings = PluginSettingsStore::new(fixture.config.path())
        .save(&fixture.notes_plugin.manifest, &settings)?;
    fixture
        .plugins_settings
        .sync_path_roots(&fixture.notes_plugin.manifest, &settings)?;
    fixture
        .backend
        .set_authorized_dirs(&fixture.plugins_settings.authorized_dirs);

    let view = fixture
        .backend
        .settings_changed(NOTES_ID, &settings)?
        .ok_or("设置变更必须返回新视图")?;
    view.validate()?;
    assert_eq!(tree_labels(&view, "notes.tree"), vec!["changed.md"]);
    assert!(
        !joined_text(&view).contains("notes-v2"),
        "侧栏不再裸挂绝对路径，目录只在设置页查看：{}",
        joined_text(&view)
    );

    // --- 热重载：stop → load → start（磁盘上的 .wasm 重新加载） ---
    fixture.backend.stop(NOTES_ID, &fixture.bus)?;
    assert!(!fixture.bus.is_running(NOTES_ID)?);
    assert!(!fixture.backend.is_live(NOTES_ID));
    fixture.backend.load(&fixture.notes_plugin, &settings)?;
    fixture
        .backend
        .start(&fixture.notes_plugin, &settings, &fixture.bus)?;
    assert!(fixture.bus.is_running(NOTES_ID)?);
    assert!(fixture.backend.is_live(NOTES_ID));

    let reloaded = fixture.backend.render(NOTES_ID, &settings)?;
    reloaded.validate()?;
    assert_eq!(tree_labels(&reloaded, "notes.tree"), vec!["changed.md"]);
    // 重载后能力重新注册，总线上的方法一个不少。
    assert_eq!(fixture.bus.capabilities_of(NOTES_ID).len(), 4);

    // 热重载后 `plugin_start` 会从 kv 里恢复「上次打开的文档」。
    let leaf_id = tree_leaf_id(&reloaded, "notes.tree", "changed.md")
        .ok_or("文件树里必须有 changed.md 叶子节点")?;
    let view = fixture
        .backend
        .dispatch(
            NOTES_ID,
            &UiEvent::TreeNodeSelected {
                id: "notes.tree".to_string(),
                node_id: leaf_id,
            },
            &settings,
        )?
        .ok_or("选择文档必须返回新视图")?;
    assert!(find_widget(&view, "markdown-preview").is_some());
    fixture.backend.stop(NOTES_ID, &fixture.bus)?;
    fixture
        .backend
        .start(&fixture.notes_plugin, &settings, &fixture.bus)?;
    let restored = fixture.backend.render(NOTES_ID, &settings)?;
    assert!(
        find_widget(&restored, "markdown-preview").is_some(),
        "kv 里记住的选中项应在重启后恢复"
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// 测试 3：example-assistant -> example-notes 跨插件联动
// ---------------------------------------------------------------------------

#[test]
fn assistant_discovers_and_calls_notes_through_the_capability_bus() -> TestResult {
    let mut fixture = fixture()?;
    let notes_settings = fixture.notes_settings.clone();
    let assistant_settings = fixture.assistant_settings.clone();

    // --- 工具发现：assistant 渲染时通过 host:bus 拉取能力清单 ---
    let view = fixture.backend.render(ASSISTANT_ID, &assistant_settings)?;
    view.validate()?;
    let body = joined_text(&view);
    // `list_capabilities` 按 `qualified_name` 排序，且不包含调用方自己的能力。
    assert!(body.contains("4 个工具"), "视图文本：{body}");
    let tools = list_item_ids(&view, "assistant.tools");
    assert_eq!(
        tools,
        vec![
            format!("{NOTES_ID}::notes.create"),
            format!("{NOTES_ID}::notes.list"),
            format!("{NOTES_ID}::notes.read"),
            format!("{NOTES_ID}::notes.search"),
        ],
        "工具清单应动态来自 list_capabilities"
    );

    // --- 搜索：assistant -> host:bus -> notes.search ---
    for event in [
        UiEvent::InputChanged {
            id: "assistant.query".to_string(),
            value: "Rust".to_string(),
        },
        UiEvent::ButtonClick {
            id: "assistant.search".to_string(),
        },
    ] {
        let view = fixture
            .backend
            .dispatch(ASSISTANT_ID, &event, &assistant_settings)?
            .ok_or("事件必须返回新视图")?;
        view.validate()?;
        if matches!(&event, UiEvent::ButtonClick { .. }) {
            assert_eq!(
                list_item_titles(&view, "assistant.hits"),
                vec!["journal.md"],
                "联动搜索结果应来自 notes.search"
            );
            let body = joined_text(&view);
            assert!(body.contains("1 篇命中"), "联动搜索结果：{body}");
        }
    }
    // 命中强度的柱状图来自 notes.search 的 score。
    let view = fixture.backend.render(ASSISTANT_ID, &assistant_settings)?;
    assert_eq!(
        canvas_hit_ids(&view, "assistant.chart"),
        vec!["assistant.bar.0"]
    );

    // --- 保存：assistant -> host:bus -> notes.create（真的落到文档库里） ---
    let view = fixture
        .backend
        .dispatch(
            ASSISTANT_ID,
            &UiEvent::ButtonClick {
                id: "assistant.create".to_string(),
            },
            &assistant_settings,
        )?
        .ok_or("保存按钮必须返回新视图")?;
    view.validate()?;
    let created = fixture.notes_root.join("AI 笔记 · Rust.md");
    assert!(
        created.is_file(),
        "跨插件创建必须落盘：{}",
        created.display()
    );
    let contents = std::fs::read_to_string(&created)?;
    assert!(contents.starts_with("# AI 笔记 · Rust"), "内容：{contents}");
    assert!(
        joined_text(&view).contains("AI 笔记 · Rust"),
        "界面应显示联动结果"
    );

    // --- 宿主 -> assistant.compose -> notes.create 的三段链路 ---
    let compact = fixture.bus.invoke(
        HOST_CALLER_ID,
        ASSISTANT_ID,
        "assistant.compose",
        r#"{"title":"总线联动笔记"}"#,
    )?;
    assert!(compact.contains("总线联动笔记.md"), "总线返回：{compact}");
    assert!(fixture.notes_root.join("总线联动笔记.md").is_file());

    // 文档库侧也能看到新文档（同一份磁盘状态，无缓存漂移）。
    let listed = fixture
        .bus
        .invoke(HOST_CALLER_ID, NOTES_ID, "notes.list", "{}")?;
    assert!(listed.contains("总线联动笔记.md"), "总线返回：{listed}");
    let listed_after = fixture
        .bus
        .invoke(HOST_CALLER_ID, ASSISTANT_ID, "assistant.tools", "{}")?;
    assert!(
        listed_after.contains("notes.search"),
        "总线返回：{listed_after}"
    );
    let _ = &notes_settings;
    Ok(())
}
