//! 示范插件 1：本地 Markdown 文档库（纯 Rust → `wasm32-unknown-unknown`）。
//!
//! 演示「插件可以是一个完整应用」这条主线：
//!
//! - **设置**：`plugin.toml` 里声明一个 `Path` 目录设置项（同时是 `fs` 授权根）
//!   与两个普通设置项，宿主自动渲染设置页并在变更后推给插件；
//! - **权限**：只声明 `fs_read` / `fs_write` / `kv`，所有文件访问都经由
//!   `host:fs`（宿主负责防路径穿越）；
//! - **独占布局**：返回 `ui::page(Some(sidebar), content)` —— Icon Rail 右侧的
//!   中间侧栏整块交给本插件（搜索框 / 新建表单 / 递归目录树），主卡片只放
//!   文档预览与编辑；
//! - **递归文档库**：`host::fs::list` 递归扫描授权目录（最多 8 层、跳过隐藏
//!   目录、最多 200 篇 `.md`），按相对 POSIX 路径展示真实的文件夹树；
//! - **可编辑预览**：预览走宿主原生的 `markdown-preview` 高阶槽，「编辑」用
//!   `Textarea` + 「保存」经 `host:fs::write` 真实落盘；
//! - **能力总线**：导出 `notes.list` / `notes.search` / `notes.create` /
//!   `notes.read`，供宿主、`⌘K` 与其它插件（如 `melody.assistant`）调用。
//!
//! 所有 I/O 都走宿主能力，插件自己既不碰文件系统、也不持有任何后台线程。

#![deny(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use melody_plugin_sdk::{
    export_plugin, host, ui, CapabilityError, ColorToken, Context, DrawCmd, Plugin, Point,
    TextSize, TextStyle, TreeNode, UiEvent, ViewNode,
};

/// 单次列举的文档数量上限（与宿主 `host:fs` 的列举上限对齐）。
const MAX_LISTED_NOTES: usize = 200;
/// 递归扫描的最大目录深度（根目录算第 0 层）。
const MAX_SCAN_DEPTH: usize = 8;
/// 搜索时最多读取多少个文档的内容。
const MAX_SEARCH_FILES: usize = 64;
/// 预览最多展示的字符数（超出部分由宿主 Markdown 组件滚动）。
const MAX_PREVIEW_CHARS: usize = 24_000;
/// 关联图最多画多少个文档节点。
const GRAPH_NODE_LIMIT: usize = 6;
/// 关联图画布尺寸。
const CANVAS_WIDTH: f32 = 480.0;
const CANVAS_HEIGHT: f32 = 180.0;
/// 关联图节点的圆角与高度。
const GRAPH_NODE_RADIUS: f32 = 6.0;
const GRAPH_NODE_HEIGHT: f32 = 28.0;
/// 关联图节点文字字号（用于垂直居中计算）。
const GRAPH_LABEL_SIZE: f32 = 11.0;
/// 文档名的最大字符数。
const MAX_NAME_CHARS: usize = 64;
/// 新建文档的默认模板（`{title}` 会被替换成标题）。
const DEFAULT_TEMPLATE: &str = "# {title}\n\n";

/// 一篇文档的元信息。
#[derive(Debug, Clone, PartialEq, Eq)]
struct NoteMeta {
    /// 相对授权根的 POSIX 路径（如 `日记/2026-12.md`）。
    path: String,
    size: u64,
}

/// 一条搜索结果。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Hit {
    path: String,
    snippet: String,
    score: u8,
}

/// 界面上的操作反馈。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Status {
    text: String,
    ok: bool,
}

impl Status {
    fn ok(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ok: true,
        }
    }

    fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ok: false,
        }
    }
}

/// 插件状态（宿主在 `plugin_start` 前建立，事件之间保持）。
#[derive(Debug, Clone, Default)]
struct NotesPlugin {
    query: String,
    draft: String,
    /// 当前选中的文档相对路径。
    selected: Option<String>,
    /// 是否展开了「新建文档」输入条（默认收起，侧栏不常驻第二个输入框）。
    creating: bool,
    /// 是否处于编辑模式。
    editing: bool,
    /// 编辑缓冲区（只在编辑模式有意义）。
    editor: String,
    /// 记住展开的目录相对路径（切走再切回仍然展开）。
    expanded: BTreeSet<String>,
    status: Option<Status>,
    /// 树节点 id → 相对路径。协议要求节点 id 只能是 ASCII，而路径可以任意，
    /// 因此每帧渲染时重建这张映射，事件回传的 id 在这里翻译成真实路径。
    tree: Vec<(String, String)>,
    /// 搜索列表项 id → 相对路径（同上）。
    hits: Vec<(String, String)>,
    /// 画布命中区 id → 相对路径（同上）。
    graph: Vec<(String, String)>,
}

// ---------------------------------------------------------------------------
// 路径与文档操作（全部经由 `host:fs`）
// ---------------------------------------------------------------------------

fn is_markdown(name: &str) -> bool {
    name.rsplit_once('.')
        .map(|(_, ext)| ext.eq_ignore_ascii_case("md"))
        == Some(true)
}

/// 把设置里的目录解析成 `host:fs` 的授权根下标（换目录后不会读写到旧根）。
fn fs_root(context: &Context) -> Result<usize, CapabilityError> {
    let configured = require_root(context)?;
    host::fs::root_index(&configured).map_err(|error| CapabilityError::from_host(&error))
}

fn require_root(context: &Context) -> Result<String, CapabilityError> {
    let root = context.setting_text("root").trim().to_string();
    if root.is_empty() {
        return Err(CapabilityError::new(
            "no_directory",
            "请先在「设置 → 插件 → 本地文档库」里选择文档目录",
        ));
    }
    Ok(root)
}

/// 校验一个相对授权根的安全路径。
///
/// 允许子目录（`日记/2026-12.md`），但严格拒绝绝对路径、反斜杠、`.` / `..`
/// 路径段、空路径段与隐藏段（`.` 开头）。宿主 `resolve_authorized_path` 还会
/// 再做一次防穿越校验，这里是更早、更清晰的拒绝。
fn validate_relative_path(path: &str, require_markdown: bool) -> Result<(), CapabilityError> {
    if path.is_empty() {
        return Err(CapabilityError::bad_params("文档路径不能为空"));
    }
    if path.starts_with('/') {
        return Err(CapabilityError::bad_params("文档路径必须是相对路径"));
    }
    if path.contains('\\') {
        return Err(CapabilityError::bad_params("文档路径不能包含反斜杠"));
    }
    for segment in path.split('/') {
        if segment.is_empty() {
            return Err(CapabilityError::bad_params("文档路径不能包含空路径段"));
        }
        if segment == "." || segment == ".." {
            return Err(CapabilityError::bad_params(
                "文档路径不能包含 `.` / `..` 路径段",
            ));
        }
        if segment.starts_with('.') {
            return Err(CapabilityError::bad_params(
                "文档路径不能包含隐藏目录或隐藏文件",
            ));
        }
    }
    if require_markdown && !is_markdown(path) {
        return Err(CapabilityError::bad_params("只支持 Markdown 文档（`.md`）"));
    }
    Ok(())
}

fn join_relative(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}/{name}")
    }
}

/// 递归扫描 `rel` 目录，收集 `.md` 文档的相对路径。
///
/// 隐藏目录 / 隐藏文件一律跳过（`.git`、`.obsidian`、`.DS_Store`）；子目录
/// 读取失败只跳过该目录，不让整次列举失败（权限问题不应该白屏）。
fn scan_dir(
    root: usize,
    rel: &str,
    depth: usize,
    notes: &mut Vec<NoteMeta>,
) -> Result<(), CapabilityError> {
    if depth > MAX_SCAN_DEPTH || notes.len() >= MAX_LISTED_NOTES {
        return Ok(());
    }
    let entries = match host::fs::list(root, rel) {
        Ok(entries) => entries,
        Err(error) if rel.is_empty() => return Err(CapabilityError::from_host(&error)),
        Err(_) => return Ok(()),
    };
    for entry in entries {
        if notes.len() >= MAX_LISTED_NOTES {
            return Ok(());
        }
        if entry.name.starts_with('.') {
            continue;
        }
        let path = join_relative(rel, &entry.name);
        if entry.is_dir {
            scan_dir(root, &path, depth + 1, notes)?;
        } else if is_markdown(&entry.name) {
            notes.push(NoteMeta {
                path,
                size: entry.size,
            });
        }
    }
    Ok(())
}

fn list_notes(context: &Context) -> Result<Vec<NoteMeta>, CapabilityError> {
    let root = fs_root(context)?;
    let mut notes = Vec::new();
    scan_dir(root, "", 0, &mut notes)?;
    notes.sort_by(|left, right| left.path.cmp(&right.path));
    notes.truncate(MAX_LISTED_NOTES);
    Ok(notes)
}

fn read_note(context: &Context, path: &str) -> Result<String, CapabilityError> {
    validate_relative_path(path, true)?;
    let root = fs_root(context)?;
    host::fs::read(root, path).map_err(|error| CapabilityError::from_host(&error))
}

fn write_note(context: &Context, path: &str, contents: &str) -> Result<(), CapabilityError> {
    validate_relative_path(path, true)?;
    let root = fs_root(context)?;
    host::fs::write(root, path, contents).map_err(|error| CapabilityError::from_host(&error))
}

fn snippet(contents: &str, needle: &str) -> String {
    let lowered = contents.to_lowercase();
    let Some(index) = lowered.find(needle) else {
        return String::new();
    };
    let lead: usize = lowered[..index]
        .chars()
        .rev()
        .take(24)
        .map(char::len_utf8)
        .sum();
    let begin = index.saturating_sub(lead);
    contents
        .get(begin..)
        .unwrap_or_default()
        .chars()
        .take(96)
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn search_notes(context: &Context, query: &str) -> Result<Vec<Hit>, CapabilityError> {
    let notes = list_notes(context)?;
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Ok(notes
            .into_iter()
            .map(|note| Hit {
                path: note.path,
                snippet: String::new(),
                score: 1,
            })
            .collect());
    }
    let mut hits = Vec::new();
    for note in notes.iter().take(MAX_SEARCH_FILES) {
        let path_hit = note.path.to_lowercase().contains(&needle);
        // 单个文档读失败（超大 / 非 UTF-8）不应让整次搜索失败，跳过即可。
        let contents = read_note(context, &note.path).unwrap_or_default();
        let body_hit = contents.to_lowercase().contains(&needle);
        if path_hit || body_hit {
            hits.push(Hit {
                path: note.path.clone(),
                snippet: if body_hit {
                    snippet(&contents, &needle)
                } else {
                    String::new()
                },
                score: if path_hit { 3 } else { 1 },
            });
        }
    }
    hits.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| left.path.cmp(&right.path))
    });
    Ok(hits)
}

/// 把用户输入的标题清洗成一个合法的文件名（不含任何路径分隔符）。
fn file_name_for(title: &str) -> Result<String, CapabilityError> {
    let cleaned: String = title
        .trim()
        .chars()
        .filter(|character| {
            !character.is_control()
                && !matches!(
                    character,
                    '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
                )
        })
        .take(MAX_NAME_CHARS)
        .collect();
    let cleaned = cleaned.trim().trim_start_matches('.').trim();
    if cleaned.is_empty() {
        return Err(CapabilityError::bad_params("标题不能为空"));
    }
    Ok(if is_markdown(cleaned) {
        cleaned.to_string()
    } else {
        format!("{cleaned}.md")
    })
}

/// 在 `dir`（`None` = 根目录）里挑一个不冲突的路径。
fn unique_path(root: usize, dir: Option<&str>, name: String) -> Result<String, CapabilityError> {
    let join = |file: &str| match dir {
        Some(dir) => join_relative(dir, file),
        None => file.to_string(),
    };
    let exists = |candidate: &str| -> Result<bool, CapabilityError> {
        host::fs::exists(root, candidate).map_err(|error| CapabilityError::from_host(&error))
    };
    let first = join(&name);
    if !exists(&first)? {
        return Ok(first);
    }
    let stem = name.strip_suffix(".md").unwrap_or(&name);
    for index in 2..=99u32 {
        let candidate = join(&format!("{stem}-{index}.md"));
        if !exists(&candidate)? {
            return Ok(candidate);
        }
    }
    Err(CapabilityError::new(
        "too_many_duplicates",
        "同名文档超过 99 个，请换一个标题",
    ))
}

fn template_for(context: &Context, title: &str) -> String {
    let template = context.setting_text("template");
    let template = if template.trim().is_empty() {
        DEFAULT_TEMPLATE.to_string()
    } else {
        template
    };
    template.replace("{title}", title.trim())
}

/// 新建一篇文档；`dir` 为 `None` 时建在授权根目录。
fn create_note(
    context: &Context,
    dir: Option<&str>,
    title: &str,
    body: Option<&str>,
) -> Result<NoteMeta, CapabilityError> {
    let root = fs_root(context)?;
    let dir = dir.map(str::trim).filter(|dir| !dir.is_empty());
    if let Some(dir) = dir {
        validate_relative_path(dir, false)?;
    }
    let path = unique_path(root, dir, file_name_for(title)?)?;
    let contents = match body {
        Some(body) if !body.trim().is_empty() => body.to_string(),
        _ => template_for(context, title),
    };
    write_note(context, &path, &contents)?;
    Ok(NoteMeta {
        path,
        size: contents.len() as u64,
    })
}

/// 当前选中文档所在的目录（`None` = 根目录）。
fn current_dir(selected: &Option<String>) -> Option<String> {
    selected
        .as_ref()
        .and_then(|path| path.rsplit_once('/'))
        .map(|(dir, _)| dir.to_string())
}

// ---------------------------------------------------------------------------
// 递归文件树
// ---------------------------------------------------------------------------

/// 目录树的中间结构（只在渲染时构造，不进入插件状态）。
#[derive(Debug, Default)]
struct DirTree {
    dirs: BTreeMap<String, DirTree>,
    files: Vec<String>,
}

fn insert_note_path(tree: &mut DirTree, path: &str) {
    let mut cursor = tree;
    let mut segments = path.split('/').peekable();
    while let Some(segment) = segments.next() {
        if segments.peek().is_none() {
            cursor.files.push(segment.to_string());
            return;
        }
        cursor = cursor.dirs.entry(segment.to_string()).or_default();
    }
}

fn note_tree(notes: &[NoteMeta]) -> DirTree {
    let mut tree = DirTree::default();
    for note in notes {
        insert_note_path(&mut tree, &note.path);
    }
    tree
}

/// FNV-1a 64 位哈希：把任意路径稳定映射成 ASCII 节点 id。
///
/// 用稳定哈希而不是遍历序号，节点 id 在增删文件后依然指向同一篇文档，
/// 展开态与选中态因此不会因为别的文件变动而串位。
fn fnv1a_hex(input: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn tree_node_id(kind: &str, path: &str) -> String {
    format!("{kind}-{}", fnv1a_hex(path))
}

/// 把目录树转成协议里的 [`TreeNode`]，同时产出「节点 id → 相对路径」映射。
fn build_tree_nodes(
    tree: &DirTree,
    prefix: &str,
    expanded: &BTreeSet<String>,
    mapping: &mut Vec<(String, String)>,
) -> Vec<TreeNode> {
    let mut nodes = Vec::new();
    for (name, child) in &tree.dirs {
        let path = join_relative(prefix, name);
        let id = tree_node_id("dir", &path);
        let open = expanded.contains(&path);
        let children = build_tree_nodes(child, &path, expanded, mapping);
        mapping.push((id.clone(), path));
        nodes.push(ui::tree_node(
            id,
            name.clone(),
            Some(if open { "folder-open" } else { "folder" }),
            open,
            children,
        ));
    }
    let mut files = tree.files.clone();
    files.sort();
    for name in files {
        let path = join_relative(prefix, &name);
        let id = tree_node_id("file", &path);
        mapping.push((id.clone(), path));
        nodes.push(ui::tree_node(
            id,
            name,
            Some("file-text"),
            false,
            Vec::new(),
        ));
    }
    nodes
}

// ---------------------------------------------------------------------------
// 关联关系画布
// ---------------------------------------------------------------------------

/// 从 `[[wiki-link]]` 语法里抽取被引用的文档名（去掉 `.md` 后缀）。
fn wikilinks(contents: &str) -> Vec<String> {
    let mut links = Vec::new();
    let mut rest = contents;
    while let Some(start) = rest.find("[[") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("]]") else {
            break;
        };
        let target = after[..end].trim();
        if !target.is_empty() {
            links.push(target.trim_end_matches(".md").to_string());
        }
        rest = &after[end + 2..];
    }
    links
}

/// 把视图节点 id 翻译回相对路径。
fn lookup(mapping: &[(String, String)], id: &str) -> Option<String> {
    mapping
        .iter()
        .find(|(candidate, _)| candidate == id)
        .map(|(_, path)| path.clone())
}

/// 文档的「名字」部分（去掉目录与 `.md` 后缀），用于 `[[wiki-link]]` 匹配。
fn note_stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.strip_suffix(".md").unwrap_or(name)
}

/// 文档之间的 `[[wiki-link]]` 连线：`(from, to)` 下标对（双向去重）。
///
/// `nodes` 是 `(命中区 id, 相对路径)`：协议要求 `hit_id` 只能是 ASCII。
fn relation_links(context: &Context, nodes: &[(String, String)]) -> BTreeSet<(usize, usize)> {
    let mut links = BTreeSet::new();
    for (index, (_, path)) in nodes.iter().enumerate() {
        let contents = read_note(context, path).unwrap_or_default();
        for target in wikilinks(&contents) {
            if let Some(other) = nodes
                .iter()
                .position(|(_, candidate)| note_stem(candidate) == target)
            {
                if other != index {
                    links.insert((index.min(other), index.max(other)));
                }
            }
        }
    }
    links
}

/// 把前 N 篇文档 + 它们之间的 `[[链接]]` 画成一张小型关联图。
fn relation_canvas(
    nodes: &[(String, String)],
    selected: Option<&str>,
    links: &BTreeSet<(usize, usize)>,
) -> Vec<DrawCmd> {
    if nodes.is_empty() {
        return Vec::new();
    }
    let columns = nodes.len().min(3);
    let rows = nodes.len().div_ceil(columns);
    let cell_width = CANVAS_WIDTH / columns as f32;
    let cell_height = CANVAS_HEIGHT / rows as f32;
    let centers: Vec<Point> = (0..nodes.len())
        .map(|index| Point {
            x: cell_width * (index % columns) as f32 + cell_width / 2.0,
            y: cell_height * (index / columns) as f32 + cell_height / 2.0,
        })
        .collect();

    let mut commands = Vec::new();
    for (from, to) in links {
        let (Some(from), Some(to)) = (centers.get(*from), centers.get(*to)) else {
            continue;
        };
        commands.push(DrawCmd::Line {
            from: *from,
            to: *to,
            color: ColorToken::Border,
            width: 1.0,
            hit_id: None,
        });
    }
    for (index, (hit_id, path)) in nodes.iter().enumerate() {
        let Some(center) = centers.get(index) else {
            continue;
        };
        let width = (cell_width - 24.0).clamp(60.0, 132.0);
        let x = (center.x - width / 2.0).clamp(0.0, CANVAS_WIDTH - width);
        let y = (center.y - GRAPH_NODE_HEIGHT / 2.0).clamp(0.0, CANVAS_HEIGHT - GRAPH_NODE_HEIGHT);
        let active = selected == Some(path.as_str());
        commands.push(DrawCmd::Rect {
            x,
            y,
            width,
            height: GRAPH_NODE_HEIGHT,
            fill: Some(ColorToken::Surface),
            stroke: Some(if active {
                ColorToken::Primary
            } else {
                ColorToken::Border
            }),
            corner_radius: GRAPH_NODE_RADIUS,
            hit_id: Some(hit_id.clone()),
        });
        // 文字垂直居中：按字号估算行高（`size * 1.4`），而不是偏上贴边。
        let label_height = GRAPH_LABEL_SIZE * 1.4;
        commands.push(DrawCmd::Text {
            position: Point {
                x: x + 8.0,
                y: y + (GRAPH_NODE_HEIGHT - label_height) / 2.0,
            },
            text: note_stem(path).chars().take(14).collect(),
            color: if active {
                ColorToken::Primary
            } else {
                ColorToken::Foreground
            },
            size: GRAPH_LABEL_SIZE,
            hit_id: None,
        });
    }
    commands
}

/// 关联图区域：没有任何 `[[wiki-link]]` 连线时只给一句轻提示，
/// 有连线时才真的画布（并让画布水平居中）。
fn graph_section(
    nodes: &[(String, String)],
    links: &BTreeSet<(usize, usize)>,
    selected: Option<&str>,
) -> ViewNode {
    if links.is_empty() {
        return ui::muted(
            "目录里还没有 [[wiki-link]] 引用；在任意文档里写下 [[另一篇]] 就会出现在这里",
        );
    }
    ui::vstack_tight(vec![
        ui::canvas(
            "notes.graph",
            CANVAS_WIDTH,
            CANVAS_HEIGHT,
            relation_canvas(nodes, selected, links),
        ),
        ui::muted("点击节点可打开对应文档；连线表示 A 文档里引用了 B 文档"),
    ])
}

// ---------------------------------------------------------------------------
// 视图
// ---------------------------------------------------------------------------

/// 正文编辑框（`Textarea` + 保存 / 取消按钮在信息条上）。
fn editor_node(value: &str) -> ViewNode {
    ViewNode::Textarea {
        id: "notes.editor".to_string(),
        value: value.to_string(),
        label: None,
        placeholder: Some("在这里写 Markdown 正文…".to_string()),
        rows: 18,
    }
}

/// 侧栏渲染输入的只读快照。
///
/// 把视图构造从宿主 `Context`（设置 / 文件系统）里解耦出来：侧栏只关心
/// 「当前插件状态 + 已经算好的文档列表」，因此可以纯函数单测。
struct SidebarState<'a> {
    query: &'a str,
    draft: &'a str,
    creating: bool,
    status: Option<&'a Status>,
    notes: &'a [NoteMeta],
    selected: Option<&'a str>,
    expanded: &'a BTreeSet<String>,
    hits: &'a [Hit],
}

/// 侧栏视图 + 两张「视图节点 id → 相对路径」映射。
struct SidebarView {
    view: ViewNode,
    tree: Vec<(String, String)>,
    hits: Vec<(String, String)>,
}

/// 把相对路径变成柔和的面包屑：`工作 / 从这里开始.md`。
fn breadcrumb(path: &str) -> String {
    path.split('/').collect::<Vec<_>>().join(" / ")
}

/// 在「id → 路径」映射里找出某个路径对应的节点 id（用于选中态）。
fn node_id_for(mapping: &[(String, String)], path: Option<&str>) -> Option<String> {
    let path = path?;
    mapping
        .iter()
        .find(|(_, candidate)| candidate == path)
        .map(|(id, _)| id.clone())
}

/// 侧栏的唯一构造入口：顶部单行搜索框 + 轻量「新建」，下面是干净的树 / 命中列表。
///
/// 新建输入条默认收起：只有点了「+ 新建」才展开，创建或取消后自动收起，
/// 侧栏因此不再常驻两个堆叠输入框。
fn sidebar_view(state: &SidebarState<'_>) -> SidebarView {
    let mut children = vec![ui::hstack(vec![
        ui::input(
            "notes.query",
            state.query.to_string(),
            None,
            Some("搜索文档…"),
        ),
        ui::ghost_button("notes.create-toggle", "+ 新建"),
    ])];
    if state.creating {
        children.push(ui::hstack(vec![
            ui::input(
                "notes.draft",
                state.draft.to_string(),
                None,
                Some("新建文档标题"),
            ),
            ui::primary_button("notes.create", "创建"),
            ui::ghost_button("notes.create-cancel", "取消"),
        ]));
    }
    if let Some(status) = state.status {
        children.push(if status.ok {
            ui::muted(status.text.clone())
        } else {
            ui::error_text(status.text.clone())
        });
    }
    children.push(ui::divider());

    let mut tree = Vec::new();
    let mut hits = Vec::new();
    if state.query.trim().is_empty() {
        let nodes = build_tree_nodes(&note_tree(state.notes), "", state.expanded, &mut tree);
        let selected_id = node_id_for(&tree, state.selected);
        if nodes.is_empty() {
            children.push(ui::empty(
                "目录里还没有 Markdown",
                Some("点上面的「+ 新建」写第一篇"),
            ));
        } else {
            children.push(ui::tree("notes.tree", nodes, selected_id));
        }
    } else {
        let mut items = Vec::new();
        for (index, hit) in state.hits.iter().enumerate() {
            let id = format!("hit-{index}");
            hits.push((id.clone(), hit.path.clone()));
            items.push(ui::item(
                id,
                hit.path.clone(),
                (!hit.snippet.is_empty()).then_some(hit.snippet.as_str()),
                Some("file-text"),
            ));
        }
        let selected_id = node_id_for(&hits, state.selected);
        if items.is_empty() {
            children.push(ui::empty("没有匹配的文档", Some("换个关键词试试")));
        } else {
            let mut view = ui::list("notes.list", items);
            if let ViewNode::List { selected, .. } = &mut view {
                // 只标记仍在本列表里出现的条目：过滤后 `selected` 可能已经
                // 被筛掉，而宿主会拒绝「selected 不在 items 里」的视图。
                *selected = selected_id;
            }
            children.push(view);
        }
    }

    // 底部只留一句轻量计数，不再裸挂绝对路径长串。
    children.push(ui::muted(format!("共 {} 篇文档", state.notes.len())));

    SidebarView {
        view: ui::vstack_tight(children),
        tree,
        hits,
    }
}

impl NotesPlugin {
    /// 整页视图：左侧插件侧栏 + 右侧主内容区。
    fn render_body(&mut self, context: &Context) -> ViewNode {
        let notes = match list_notes(context) {
            Ok(notes) => notes,
            Err(error) => return error_view(context, &error),
        };
        // 选中的文档必须仍在磁盘上，否则回到「未选中」。
        if let Some(selected) = &self.selected {
            if !notes.iter().any(|note| &note.path == selected) {
                self.selected = None;
                self.editing = false;
                self.editor.clear();
            }
        }
        let hits = if self.query.trim().is_empty() {
            Vec::new()
        } else {
            match search_notes(context, &self.query) {
                Ok(hits) => hits,
                Err(error) => return error_view(context, &error),
            }
        };
        let sidebar = self.render_sidebar(&notes, &hits);
        let content = self.render_content(context, &notes);
        ui::page(Some(sidebar), content)
    }

    /// 左侧插件侧栏：单行搜索 + 按需展开的新建输入条 + 递归目录树。
    fn render_sidebar(&mut self, notes: &[NoteMeta], hits: &[Hit]) -> ViewNode {
        let state = SidebarState {
            query: &self.query,
            draft: &self.draft,
            creating: self.creating,
            status: self.status.as_ref(),
            notes,
            selected: self.selected.as_deref(),
            expanded: &self.expanded,
            hits,
        };
        let sidebar = sidebar_view(&state);
        self.tree = sidebar.tree;
        self.hits = sidebar.hits;
        sidebar.view
    }

    /// 右侧主内容区：单行工具栏（面包屑 + 字节数 + 编辑/保存）+ 正文。
    fn render_content(&mut self, context: &Context, notes: &[NoteMeta]) -> ViewNode {
        let mut children = Vec::new();

        match self.selected.clone() {
            Some(path) => {
                let size = notes
                    .iter()
                    .find(|note| note.path == path)
                    .map(|note| note.size)
                    .unwrap_or(0);
                let mut header = vec![
                    ViewNode::Text {
                        id: None,
                        content: breadcrumb(&path),
                        style: TextStyle {
                            color: ColorToken::Muted,
                            size: TextSize::Base,
                            ..TextStyle::default()
                        },
                    },
                    ui::badge(format!("{size} 字节"), ColorToken::Muted),
                ];
                if self.editing {
                    header.push(ui::ghost_button("notes.cancel", "取消"));
                    header.push(ui::primary_button("notes.save", "保存"));
                } else {
                    header.push(ui::ghost_button("notes.edit", "编辑"));
                }
                children.push(ui::hstack(header));
                // 工具栏与正文之间用一条分割线拉开层级。
                children.push(ui::divider());

                if self.editing {
                    let editor = editor_node(&self.editor);
                    children.push(ui::vstack_tight(vec![
                        editor,
                        ui::muted("改动只有点「保存」后才会写回磁盘"),
                    ]));
                } else {
                    match read_note(context, &path) {
                        Ok(contents) => {
                            let preview: String =
                                contents.chars().take(MAX_PREVIEW_CHARS).collect();
                            children.push(ui::markdown_preview("notes.preview", preview));
                        }
                        Err(error) => {
                            children.push(ui::error_text(format!("读取 {path} 失败：{error}")))
                        }
                    }
                }
            }
            None => {
                children.push(ui::empty(
                    "未选择文档",
                    Some("在左侧文件树里点击 .md 文件，或先新建一篇"),
                ));
            }
        }

        if context.setting_bool("show_graph") && !notes.is_empty() {
            let graph: Vec<(String, String)> = notes
                .iter()
                .take(GRAPH_NODE_LIMIT)
                .enumerate()
                .map(|(index, note)| (format!("graph-{index}"), note.path.clone()))
                .collect();
            let links = relation_links(context, &graph);
            let body = graph_section(&graph, &links, self.selected.as_deref());
            self.graph = graph;
            children.push(ui::card("文档关联（[[wiki-link]]）", body));
        } else {
            self.graph.clear();
        }

        ui::vstack(children)
    }

    fn set_status(&mut self, status: Status) {
        self.status = Some(status);
    }

    /// 打开一篇文档（预览模式，丢弃未保存的编辑缓冲）。
    fn open_note(&mut self, path: String) {
        self.editing = false;
        self.editor.clear();
        // 展开全部祖先目录：从搜索结果 / 关联画布 / 新建文档跳进来的文件
        // 必须在文件树里可见，否则「当前文档」和树对不上。
        let segments: Vec<&str> = path.split('/').collect();
        let mut prefix = String::new();
        for segment in segments.iter().take(segments.len().saturating_sub(1)) {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(segment);
            self.expanded.insert(prefix.clone());
        }
        let _ = host::kv::set("last_selected", &path);
        self.selected = Some(path);
    }

    fn start_edit(&mut self, context: &Context) {
        let Some(path) = self.selected.clone() else {
            return;
        };
        match read_note(context, &path) {
            Ok(contents) => {
                self.editor = contents;
                self.editing = true;
                self.status = None;
            }
            Err(error) => self.set_status(Status::error(format!("读取 {path} 失败：{error}"))),
        }
    }

    fn save_edit(&mut self, context: &Context) {
        let Some(path) = self.selected.clone() else {
            return;
        };
        match write_note(context, &path, &self.editor) {
            Ok(()) => {
                self.editing = false;
                self.set_status(Status::ok(format!("已保存 {path}")));
            }
            Err(error) => self.set_status(Status::error(format!("保存 {path} 失败：{error}"))),
        }
    }

    fn create(&mut self, context: &Context) {
        let draft = self.draft.clone();
        let dir = current_dir(&self.selected);
        match create_note(context, dir.as_deref(), &draft, None) {
            Ok(note) => {
                self.draft.clear();
                self.query.clear();
                // 创建成功后输入条自动收起，侧栏回到干净的文件树。
                self.creating = false;
                self.set_status(Status::ok(format!("已创建 {}", note.path)));
                self.open_note(note.path);
            }
            Err(error) => self.set_status(Status::error(error.message().to_string())),
        }
    }
}

fn error_view(context: &Context, error: &CapabilityError) -> ViewNode {
    ui::vstack(vec![
        ui::heading("本地文档库"),
        ui::empty(
            error.message().to_string(),
            Some("插件只在用户授权目录内读写；请检查设置里的目录与插件权限"),
        ),
        ui::muted(format!("错误码：{}", error.code())),
        ui::muted(format!("插件 id：{}", context.plugin_id)),
    ])
}

// ---------------------------------------------------------------------------
// 事件
// ---------------------------------------------------------------------------

impl NotesPlugin {
    fn handle_event(&mut self, context: &Context, event: &UiEvent) {
        match event {
            UiEvent::InputChanged { id, value } if id == "notes.query" => {
                self.query = value.clone();
            }
            UiEvent::InputChanged { id, value } if id == "notes.draft" => {
                self.draft = value.clone();
            }
            UiEvent::TextareaChanged { id, value } if id == "notes.editor" => {
                self.editor = value.clone();
            }
            UiEvent::ButtonClick { id } if id == "notes.create-toggle" => {
                self.creating = true;
                self.status = None;
            }
            UiEvent::ButtonClick { id } if id == "notes.create-cancel" => {
                self.creating = false;
                self.draft.clear();
            }
            UiEvent::ButtonClick { id } if id == "notes.create" => self.create(context),
            UiEvent::ButtonClick { id } if id == "notes.edit" => self.start_edit(context),
            UiEvent::ButtonClick { id } if id == "notes.save" => self.save_edit(context),
            UiEvent::ButtonClick { id } if id == "notes.cancel" => {
                self.editing = false;
                self.editor.clear();
                self.status = None;
            }
            UiEvent::ListItemSelected { id, item_id } if id == "notes.list" => {
                if let Some(path) = lookup(&self.hits, item_id) {
                    self.open_note(path);
                }
            }
            UiEvent::TreeNodeSelected { id, node_id } if id == "notes.tree" => {
                if let Some(path) = lookup(&self.tree, node_id) {
                    self.open_note(path);
                }
            }
            UiEvent::TreeNodeToggled {
                id,
                node_id,
                expanded,
            } if id == "notes.tree" => {
                if let Some(path) = lookup(&self.tree, node_id) {
                    if *expanded {
                        self.expanded.insert(path);
                    } else {
                        self.expanded.remove(&path);
                    }
                }
            }
            UiEvent::CanvasClick {
                id,
                hit_id: Some(hit_id),
            } if id == "notes.graph" => {
                if let Some(path) = lookup(&self.graph, hit_id) {
                    self.open_note(path);
                }
            }
            _ => {}
        }
    }
}

impl Plugin for NotesPlugin {
    fn on_start(&mut self, _context: &Context) {
        if let Ok(Some(path)) = host::kv::get("last_selected") {
            self.selected = Some(path);
        }
    }

    fn render(&mut self, context: &Context) -> ViewNode {
        self.render_body(context)
    }

    fn dispatch(&mut self, context: &Context, event: &UiEvent) -> Option<ViewNode> {
        self.handle_event(context, event);
        Some(self.render_body(context))
    }

    fn on_settings_changed(&mut self, context: &Context) -> Option<ViewNode> {
        // 目录变了：之前选中的文档可能已经不在新目录里，交给 render 自己校正。
        Some(self.render_body(context))
    }

    fn invoke(
        &mut self,
        context: &Context,
        method: &str,
        params: &serde_json::Value,
    ) -> Result<serde_json::Value, CapabilityError> {
        use serde_json::json;
        match method {
            "notes.list" => {
                let notes = list_notes(context)?;
                Ok(json!({
                    "directory": require_root(context)?,
                    "notes": notes
                        .iter()
                        .map(|note| json!({ "name": note.path, "size": note.size }))
                        .collect::<Vec<_>>(),
                    "count": notes.len(),
                }))
            }
            "notes.search" => {
                let query = query_param(params).ok_or_else(|| {
                    CapabilityError::bad_params("notes.search 需要参数 {\"query\": \"…\"}")
                })?;
                let hits = search_notes(context, &query)?;
                Ok(json!({
                    "query": query,
                    "hits": hits
                        .iter()
                        .map(|hit| json!({
                            "name": hit.path,
                            "snippet": hit.snippet,
                            "score": hit.score,
                        }))
                        .collect::<Vec<_>>(),
                    "count": hits.len(),
                }))
            }
            "notes.create" => {
                let title = title_param(params).ok_or_else(|| {
                    CapabilityError::bad_params("notes.create 需要参数 {\"title\": \"…\"}")
                })?;
                let body = params
                    .get("content")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                let note = create_note(context, None, &title, body.as_deref())?;
                self.selected = Some(note.path.clone());
                self.set_status(Status::ok(format!("已创建 {}", note.path)));
                Ok(json!({
                    "name": note.path,
                    "bytes": note.size,
                    "directory": require_root(context)?,
                }))
            }
            "notes.read" => {
                let name = params
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| {
                        CapabilityError::bad_params("notes.read 需要参数 {\"name\": \"…\"}")
                    })?;
                let contents = read_note(context, name)?;
                Ok(json!({
                    "name": name,
                    "contents": contents,
                    "bytes": contents.len(),
                }))
            }
            other => Err(CapabilityError::unknown_method(other)),
        }
    }
}

/// 能力参数里的查询词：允许 `{"query": "x"}`、`{"q": "x"}` 或裸字符串 `"x"`。
fn query_param(params: &serde_json::Value) -> Option<String> {
    if let Some(text) = params.as_str() {
        return Some(text.to_string());
    }
    ["query", "q", "keyword"]
        .into_iter()
        .find_map(|key| params.get(key).and_then(serde_json::Value::as_str))
        .map(str::to_string)
}

/// 能力参数里的标题：`{"title": …}` / `{"name": …}` / 裸字符串。
fn title_param(params: &serde_json::Value) -> Option<String> {
    if let Some(text) = params.as_str() {
        return Some(text.to_string());
    }
    ["title", "name"]
        .into_iter()
        .find_map(|key| params.get(key).and_then(serde_json::Value::as_str))
        .map(str::to_string)
}

export_plugin!(NotesPlugin);

#[cfg(test)]
mod tests {
    use super::{
        breadcrumb, build_tree_nodes, current_dir, file_name_for, graph_section, insert_note_path,
        is_markdown, note_stem, note_tree, query_param, relation_canvas, sidebar_view, snippet,
        title_param, tree_node_id, validate_relative_path, wikilinks, DirTree, Hit, NoteMeta,
        SidebarState,
    };
    use melody_plugin_sdk::{DrawCmd, ViewNode};
    use std::collections::BTreeSet;

    fn note(path: &str) -> NoteMeta {
        NoteMeta {
            path: path.to_string(),
            size: 12,
        }
    }

    /// 收集视图树里所有带 id 的控件（输入框 / 按钮 / 列表 / 树 / 画布）。
    fn control_ids(view: &ViewNode) -> Vec<String> {
        let mut ids = Vec::new();
        collect_control_ids(view, &mut ids);
        ids
    }

    fn collect_control_ids(view: &ViewNode, ids: &mut Vec<String>) {
        match view {
            ViewNode::VStack { children, .. } | ViewNode::HStack { children, .. } => {
                for child in children {
                    collect_control_ids(child, ids);
                }
            }
            ViewNode::Split { first, second, .. } => {
                collect_control_ids(first, ids);
                collect_control_ids(second, ids);
            }
            ViewNode::Scroll { child, .. } | ViewNode::Card { child, .. } => {
                collect_control_ids(child, ids)
            }
            ViewNode::Page {
                sidebar, content, ..
            } => {
                if let Some(sidebar) = sidebar {
                    collect_control_ids(sidebar, ids);
                }
                collect_control_ids(content, ids);
            }
            ViewNode::Button { id, .. }
            | ViewNode::Input { id, .. }
            | ViewNode::Textarea { id, .. }
            | ViewNode::Switch { id, .. }
            | ViewNode::Tabs { id, .. }
            | ViewNode::List { id, .. }
            | ViewNode::Tree { id, .. }
            | ViewNode::Widget { id, .. }
            | ViewNode::Canvas { id, .. } => ids.push(id.clone()),
            _ => {}
        }
    }

    /// 收集视图树里所有文本节点的内容。
    fn texts(view: &ViewNode) -> Vec<String> {
        let mut texts = Vec::new();
        collect_texts(view, &mut texts);
        texts
    }

    fn collect_texts(view: &ViewNode, out: &mut Vec<String>) {
        match view {
            ViewNode::Text { content, .. } | ViewNode::Badge { label: content, .. } => {
                out.push(content.clone())
            }
            ViewNode::VStack { children, .. } | ViewNode::HStack { children, .. } => {
                for child in children {
                    collect_texts(child, out);
                }
            }
            ViewNode::Split { first, second, .. } => {
                collect_texts(first, out);
                collect_texts(second, out);
            }
            ViewNode::Scroll { child, .. } | ViewNode::Card { child, .. } => {
                collect_texts(child, out)
            }
            ViewNode::Page {
                sidebar, content, ..
            } => {
                if let Some(sidebar) = sidebar {
                    collect_texts(sidebar, out);
                }
                collect_texts(content, out);
            }
            _ => {}
        }
    }

    fn sidebar_for(creating: bool, notes: &[NoteMeta], expanded: &BTreeSet<String>) -> ViewNode {
        sidebar_view(&SidebarState {
            query: "",
            draft: "周报",
            creating,
            status: None,
            notes,
            selected: None,
            expanded,
            hits: &[],
        })
        .view
    }

    #[test]
    fn markdown_names_are_recognised_case_insensitively() {
        assert!(is_markdown("a.md"));
        assert!(is_markdown("A.MD"));
        assert!(!is_markdown("a.txt"));
        assert!(!is_markdown("md"));
        assert_eq!(note_stem("日报.md"), "日报");
        assert_eq!(note_stem("日记/2026-12.md"), "2026-12");
        assert_eq!(note_stem("日报"), "日报");
    }

    #[test]
    fn file_names_are_sanitised_into_flat_markdown() {
        assert_eq!(
            file_name_for("  周报 2026-W12  ").ok().as_deref(),
            Some("周报 2026-W12.md")
        );
        assert_eq!(file_name_for("a/b\\c.md").ok().as_deref(), Some("abc.md"));
        assert_eq!(
            file_name_for("...hidden").ok().as_deref(),
            Some("hidden.md")
        );
        assert!(file_name_for("   ").is_err());
        assert!(file_name_for("///").is_err());
    }

    #[test]
    fn relative_sub_paths_are_accepted_but_unsafe_ones_rejected() {
        // 安全的多级相对路径。
        for path in ["a.md", "日记/2026-12.md", "projects/melody/notes/壳层.md"] {
            assert!(
                validate_relative_path(path, true).is_ok(),
                "应当接受：{path}"
            );
        }
        // 目录（新建文档时用来定位目标目录）不要求 `.md` 后缀。
        assert!(validate_relative_path("日记/2026", false).is_ok());

        for path in [
            "",
            "/etc/passwd",
            "../secret.md",
            "日记/../../secret.md",
            "./a.md",
            "日记//a.md",
            "日记\\a.md",
            ".obsidian/a.md",
            "日记/.hidden.md",
            "a.txt",
            "日记/a",
        ] {
            assert!(
                validate_relative_path(path, true).is_err(),
                "应当拒绝：{path}"
            );
        }
    }

    #[test]
    fn nested_paths_build_a_real_folder_tree() {
        let notes = vec![
            note("ArcMD/壳层.md"),
            note("ArcMD/插件/规范.md"),
            note("日记/2026-12.md"),
            note("root.md"),
        ];
        let mut expanded = BTreeSet::new();
        expanded.insert("ArcMD".to_string());
        let mut mapping = Vec::new();
        let nodes = build_tree_nodes(&note_tree(&notes), "", &expanded, &mut mapping);

        // 目录在前、文件在后；根目录下两个文件夹 + 一篇 root.md。
        let labels: Vec<String> = nodes.iter().map(|node| node.label.clone()).collect();
        assert_eq!(labels, vec!["ArcMD", "日记", "root.md"]);

        let arcmd = &nodes[0];
        assert!(arcmd.expanded, "展开态必须来自记忆集合");
        assert_eq!(arcmd.icon.as_deref(), Some("folder-open"));
        assert_eq!(
            arcmd
                .children
                .iter()
                .map(|node| node.label.as_str())
                .collect::<Vec<_>>(),
            vec!["插件", "壳层.md"]
        );
        // 未展开的目录仍带完整子树（渲染器只按 expanded 决定是否画出来）。
        let diary = &nodes[1];
        assert!(!diary.expanded);
        assert_eq!(diary.children.len(), 1);

        // 映射覆盖全部目录与文件，且 id 唯一、全为 ASCII。
        assert_eq!(mapping.len(), 7);
        let ids: BTreeSet<&String> = mapping.iter().map(|(id, _)| id).collect();
        assert_eq!(ids.len(), mapping.len());
        assert!(mapping.iter().all(|(id, _)| id.is_ascii()));
        assert!(mapping.iter().any(|(_, path)| path == "ArcMD/插件/规范.md"));
        // 稳定哈希：同一路径的 id 不随遍历顺序变化。
        assert_eq!(
            tree_node_id("file", "ArcMD/壳层.md"),
            tree_node_id("file", "ArcMD/壳层.md")
        );
        assert_ne!(
            tree_node_id("file", "a.md"),
            tree_node_id("dir", "a.md"),
            "目录与文件必须落在不同 id 空间"
        );
    }

    #[test]
    fn empty_tree_and_flat_tree_are_handled() {
        let mut empty = DirTree::default();
        let mut mapping = Vec::new();
        assert!(build_tree_nodes(&empty, "", &BTreeSet::new(), &mut mapping).is_empty());
        assert!(mapping.is_empty());

        insert_note_path(&mut empty, "a.md");
        insert_note_path(&mut empty, "b.md");
        let nodes = build_tree_nodes(&empty, "", &BTreeSet::new(), &mut mapping);
        assert_eq!(
            nodes
                .iter()
                .map(|node| node.label.as_str())
                .collect::<Vec<_>>(),
            vec!["a.md", "b.md"]
        );
    }

    #[test]
    fn current_directory_follows_the_selected_note() {
        assert_eq!(current_dir(&None), None);
        assert_eq!(
            current_dir(&Some("root.md".to_string())),
            None,
            "根目录文档的新建目标就是根目录"
        );
        assert_eq!(
            current_dir(&Some("ArcMD/插件/规范.md".to_string())).as_deref(),
            Some("ArcMD/插件")
        );
    }

    #[test]
    fn wikilinks_are_extracted_and_tolerate_broken_syntax() {
        assert_eq!(
            wikilinks("见 [[日报]] 与 [[周报.md]]，还有 [[ ]]"),
            vec!["日报".to_string(), "周报".to_string()]
        );
        assert!(wikilinks("没有链接").is_empty());
        assert!(wikilinks("[[未闭合").is_empty());
    }

    #[test]
    fn snippets_are_character_safe() {
        let contents = "标题\n\n这是一段很长的中文正文，用来验证搜索结果的片段不会切断 UTF-8。";
        let found = snippet(contents, "中文正文");
        assert!(found.contains("中文正文"));
        // 片段是「命中位置前后若干字符」，再做空白归一，长度必须有上限。
        assert!(found.chars().count() <= 96, "片段过长：{found}");
        // 不存在的关键词不产生片段。
        assert_eq!(snippet(contents, "不存在的词"), "");
        assert_eq!(snippet("abc", "zzz"), "");
    }

    #[test]
    fn capability_params_accept_objects_and_bare_strings() {
        assert_eq!(
            query_param(&serde_json::json!({ "query": "rust" })).as_deref(),
            Some("rust")
        );
        assert_eq!(
            query_param(&serde_json::json!("rust")).as_deref(),
            Some("rust")
        );
        assert_eq!(
            title_param(&serde_json::json!({ "name": "周报" })).as_deref(),
            Some("周报")
        );
        assert!(title_param(&serde_json::json!({})).is_none());
    }

    #[test]
    fn breadcrumbs_join_relative_path_segments() {
        assert_eq!(breadcrumb("工作/从这里开始.md"), "工作 / 从这里开始.md");
        assert_eq!(breadcrumb("a/b/c.md"), "a / b / c.md");
        assert_eq!(breadcrumb("从这里开始.md"), "从这里开始.md");
    }

    #[test]
    fn sidebar_keeps_the_create_form_collapsed_until_asked() {
        let notes = vec![note("工作/从这里开始.md")];
        let expanded = BTreeSet::new();

        // 默认：只有一行搜索框，不常驻第二个输入框。
        let collapsed = sidebar_for(false, &notes, &expanded);
        let ids = control_ids(&collapsed);
        assert!(ids.contains(&"notes.query".to_string()), "搜索框常驻");
        assert!(ids.contains(&"notes.create-toggle".to_string()));
        assert!(
            !ids.contains(&"notes.draft".to_string()),
            "默认收起时不应展示新建输入框：{ids:?}"
        );
        assert!(!ids.contains(&"notes.create".to_string()));
        assert!(!ids.contains(&"notes.create-cancel".to_string()));

        // 点了「+ 新建」才展开单行「输入标题 + 创建 / 取消」。
        let opened = sidebar_for(true, &notes, &expanded);
        let ids = control_ids(&opened);
        assert!(ids.contains(&"notes.draft".to_string()));
        assert!(ids.contains(&"notes.create".to_string()));
        assert!(ids.contains(&"notes.create-cancel".to_string()));

        // 取消 / 创建完成后回到收起态：输入条与创建按钮一起消失。
        let closed = sidebar_for(false, &notes, &expanded);
        let ids = control_ids(&closed);
        assert!(!ids.contains(&"notes.draft".to_string()));
        assert!(!ids.contains(&"notes.create".to_string()));
    }

    #[test]
    fn sidebar_footer_is_a_light_count_without_absolute_paths() {
        let notes = vec![note("a.md"), note("b.md")];
        let expanded = BTreeSet::new();
        let view = sidebar_for(false, &notes, &expanded);
        let texts = texts(&view);
        assert!(
            texts.iter().any(|text| text == "共 2 篇文档"),
            "侧栏底部应当只展示轻量计数：{texts:?}"
        );
        for text in texts {
            assert!(!text.contains("授权目录"), "侧栏不应当裸挂调试行：{text}");
            assert!(!text.starts_with('/'), "侧栏不应当裸挂绝对路径：{text}");
        }
    }

    #[test]
    fn graph_section_stays_quiet_until_a_wikilink_exists() {
        let nodes = vec![
            ("graph-0".to_string(), "a.md".to_string()),
            ("graph-1".to_string(), "b.md".to_string()),
        ];
        let no_links = BTreeSet::new();
        let quiet = graph_section(&nodes, &no_links, None);
        assert!(
            !control_ids(&quiet).contains(&"notes.graph".to_string()),
            "没有连线时不应硬画画布"
        );
        assert!(texts(&quiet).iter().any(|text| text.contains("wiki-link")));

        let mut links = BTreeSet::new();
        links.insert((0usize, 1usize));
        let drawn = graph_section(&nodes, &links, Some("a.md"));
        assert!(control_ids(&drawn).contains(&"notes.graph".to_string()));
    }

    #[test]
    fn graph_node_labels_are_vertically_centered() {
        let nodes = vec![
            ("graph-0".to_string(), "a.md".to_string()),
            ("graph-1".to_string(), "b.md".to_string()),
        ];
        let mut links = BTreeSet::new();
        links.insert((0usize, 1usize));
        let commands = relation_canvas(&nodes, Some("a.md"), &links);
        assert_eq!(
            commands.len(),
            1 + nodes.len() * 2,
            "一条连线 + 每个节点一个矩形与一段文字"
        );

        let mut rect: Option<(f32, f32)> = None;
        let mut checked = 0;
        for command in &commands {
            match command {
                DrawCmd::Rect { y, height, .. } => rect = Some((*y, *height)),
                DrawCmd::Text { position, size, .. } => {
                    let Some((top, height)) = rect else {
                        continue;
                    };
                    let centered = top + (height - size * 1.4) / 2.0;
                    assert!(
                        (position.y - centered).abs() < 0.01,
                        "节点文字必须按字号垂直居中"
                    );
                    checked += 1;
                }
                _ => {}
            }
        }
        assert_eq!(checked, nodes.len());
    }

    #[test]
    fn hit_results_keep_their_own_ids() {
        // 搜索态下侧栏展示命中列表，树映射必须清空（否则事件会串到旧树上）。
        let notes = vec![note("a.md")];
        let expanded = BTreeSet::new();
        let hits = vec![Hit {
            path: "a.md".to_string(),
            snippet: "正文".to_string(),
            score: 3,
        }];
        let view = sidebar_view(&SidebarState {
            query: "a",
            draft: "",
            creating: false,
            status: None,
            notes: &notes,
            selected: Some("a.md"),
            expanded: &expanded,
            hits: &hits,
        });
        assert!(view.tree.is_empty());
        assert_eq!(view.hits.len(), 1);
        assert!(control_ids(&view.view).contains(&"notes.list".to_string()));
    }
}
