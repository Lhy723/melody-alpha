//! 示范插件 1：本地 Markdown 文档库（纯 Rust → `wasm32-unknown-unknown`）。
//!
//! 演示「插件可以是一个完整应用」这条主线：
//!
//! - **设置**：`plugin.toml` 里声明一个 `Path` 目录设置项（同时是 `fs` 授权根）
//!   与两个普通设置项，宿主自动渲染设置页并在变更后推给插件；
//! - **权限**：只声明 `fs_read` / `fs_write` / `kv`，所有文件访问都经由
//!   `host:fs`（宿主负责防路径穿越）；
//! - **声明式 UI**：文件列表 + 搜索框 + 新建表单，预览走宿主原生的
//!   `markdown-preview` 高阶槽，文档关联关系用 `ViewNode::Canvas` 画一张小图；
//! - **能力总线**：导出 `notes.list` / `notes.search` / `notes.create` /
//!   `notes.read`，供宿主、`⌘K` 与其它插件（如 `melody.assistant`）调用。
//!
//! 所有 I/O 都走宿主能力，插件自己既不碰文件系统、也不持有任何后台线程。

#![deny(unsafe_code)]

use std::collections::BTreeSet;

use melody_plugin_sdk::{
    export_plugin, host, ui, CapabilityError, ColorToken, Context, DrawCmd, ListItem, Plugin,
    Point, UiEvent, ViewNode,
};

/// 单次列举的文档数量上限（与宿主 `host:fs` 的列举上限对齐）。
const MAX_LISTED_NOTES: usize = 200;
/// 搜索时最多读取多少个文档的内容。
const MAX_SEARCH_FILES: usize = 64;
/// 预览最多展示的字符数（超出部分由宿主 Markdown 组件滚动）。
const MAX_PREVIEW_CHARS: usize = 24_000;
/// 关联图最多画多少个文档节点。
const GRAPH_NODE_LIMIT: usize = 6;
/// 关联图画布尺寸。
const CANVAS_WIDTH: f32 = 480.0;
const CANVAS_HEIGHT: f32 = 180.0;
/// 文档名的最大字符数。
const MAX_NAME_CHARS: usize = 64;
/// 新建文档的默认模板（`{title}` 会被替换成标题）。
const DEFAULT_TEMPLATE: &str = "# {title}\n\n";

/// 一篇文档的元信息。
#[derive(Debug, Clone, PartialEq, Eq)]
struct NoteMeta {
    name: String,
    size: u64,
}

/// 一条搜索结果。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Hit {
    name: String,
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
    /// 当前选中的文档名（磁盘上的文件名，可以含中文与空格）。
    selected: Option<String>,
    status: Option<Status>,
    /// 列表节点 id → 文件名。协议要求节点 id 只能是 ASCII，而文件名可以任意，
    /// 因此每帧渲染时重建这张映射，事件回传的 id 在这里翻译成真实文件名。
    visible: Vec<(String, String)>,
    /// 画布命中区 id → 文件名（同上）。
    graph: Vec<(String, String)>,
}

// ---------------------------------------------------------------------------
// 文档操作（全部经由 `host:fs`）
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

fn list_notes(context: &Context) -> Result<Vec<NoteMeta>, CapabilityError> {
    let root = fs_root(context)?;
    let entries = host::fs::list(root, "").map_err(|error| CapabilityError::from_host(&error))?;
    let mut notes: Vec<NoteMeta> = entries
        .into_iter()
        .filter(|entry| !entry.is_dir && is_markdown(&entry.name))
        .map(|entry| NoteMeta {
            name: entry.name,
            size: entry.size,
        })
        .collect();
    notes.sort_by(|left, right| left.name.cmp(&right.name));
    notes.truncate(MAX_LISTED_NOTES);
    Ok(notes)
}

fn read_note(context: &Context, name: &str) -> Result<String, CapabilityError> {
    let root = fs_root(context)?;
    if !is_markdown(name) {
        return Err(CapabilityError::bad_params("只支持读取 Markdown 文档"));
    }
    // 文档库是扁平的：文件名里不允许出现分隔符或前导点（宿主还会再做一次
    // `resolve_authorized_path` 的防穿越校验，这里是更早、更清晰的拒绝）。
    if name.contains(['/', '\\']) || name.starts_with('.') {
        return Err(CapabilityError::bad_params("文档名不能包含路径分隔符"));
    }
    host::fs::read(root, name).map_err(|error| CapabilityError::from_host(&error))
}

fn write_note(context: &Context, name: &str, contents: &str) -> Result<(), CapabilityError> {
    let root = fs_root(context)?;
    host::fs::write(root, name, contents).map_err(|error| CapabilityError::from_host(&error))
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
                name: note.name,
                snippet: String::new(),
                score: 1,
            })
            .collect());
    }
    let mut hits = Vec::new();
    for note in notes.iter().take(MAX_SEARCH_FILES) {
        let name_hit = note.name.to_lowercase().contains(&needle);
        // 单个文档读失败（超大 / 非 UTF-8）不应让整次搜索失败，跳过即可。
        let contents = read_note(context, &note.name).unwrap_or_default();
        let body_hit = contents.to_lowercase().contains(&needle);
        if name_hit || body_hit {
            hits.push(Hit {
                name: note.name.clone(),
                snippet: if body_hit {
                    snippet(&contents, &needle)
                } else {
                    String::new()
                },
                score: if name_hit { 3 } else { 1 },
            });
        }
    }
    hits.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| left.name.cmp(&right.name))
    });
    Ok(hits)
}

/// 把用户输入的标题清洗成一个合法的扁平文件名（不合法时返回错误）。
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

fn unique_name(root: usize, name: String) -> Result<String, CapabilityError> {
    let exists = |candidate: &str| -> Result<bool, CapabilityError> {
        host::fs::exists(root, candidate).map_err(|error| CapabilityError::from_host(&error))
    };
    if !exists(&name)? {
        return Ok(name);
    }
    let stem = name.strip_suffix(".md").unwrap_or(&name);
    for index in 2..=99u32 {
        let candidate = format!("{stem}-{index}.md");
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

fn create_note(
    context: &Context,
    title: &str,
    body: Option<&str>,
) -> Result<NoteMeta, CapabilityError> {
    let root = fs_root(context)?;
    let name = unique_name(root, file_name_for(title)?)?;
    let contents = match body {
        Some(body) if !body.trim().is_empty() => body.to_string(),
        _ => template_for(context, title),
    };
    write_note(context, &name, &contents)?;
    Ok(NoteMeta {
        name,
        size: contents.len() as u64,
    })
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

/// 把视图节点 id 翻译回文件名。
fn lookup(mapping: &[(String, String)], id: &str) -> Option<String> {
    mapping
        .iter()
        .find(|(candidate, _)| candidate == id)
        .map(|(_, name)| name.clone())
}

fn stem(name: &str) -> &str {
    name.strip_suffix(".md").unwrap_or(name)
}

/// 把前 N 篇文档 + 它们之间的 `[[链接]]` 画成一张小型关联图。
///
/// `nodes` 是 `(命中区 id, 文件名)`：协议要求 `hit_id` 只能是 ASCII，文件名不一定。
fn relation_canvas(
    context: &Context,
    nodes: &[(String, String)],
    selected: Option<&str>,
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

    let mut links: BTreeSet<(usize, usize)> = BTreeSet::new();
    for (index, (_, name)) in nodes.iter().enumerate() {
        let contents = read_note(context, name).unwrap_or_default();
        for target in wikilinks(&contents) {
            if let Some(other) = nodes
                .iter()
                .position(|(_, candidate)| stem(candidate) == target)
            {
                if other != index {
                    links.insert((index.min(other), index.max(other)));
                }
            }
        }
    }

    let mut commands = Vec::new();
    for (from, to) in links {
        commands.push(DrawCmd::Line {
            from: centers[from],
            to: centers[to],
            color: ColorToken::Border,
            width: 1.0,
            hit_id: None,
        });
    }
    for (index, (hit_id, name)) in nodes.iter().enumerate() {
        let center = centers[index];
        let width = (cell_width - 24.0).clamp(60.0, 132.0);
        let height = 28.0;
        let x = (center.x - width / 2.0).clamp(0.0, CANVAS_WIDTH - width);
        let y = (center.y - height / 2.0).clamp(0.0, CANVAS_HEIGHT - height);
        let active = selected == Some(name.as_str());
        commands.push(DrawCmd::Rect {
            x,
            y,
            width,
            height,
            fill: Some(ColorToken::Surface),
            stroke: Some(if active {
                ColorToken::Primary
            } else {
                ColorToken::Border
            }),
            corner_radius: 6.0,
            hit_id: Some(hit_id.clone()),
        });
        commands.push(DrawCmd::Text {
            position: Point {
                x: x + 8.0,
                y: y + 9.0,
            },
            text: stem(name).chars().take(14).collect(),
            color: if active {
                ColorToken::Primary
            } else {
                ColorToken::Foreground
            },
            size: 11.0,
            hit_id: None,
        });
    }
    commands
}

// ---------------------------------------------------------------------------
// 视图
// ---------------------------------------------------------------------------

impl NotesPlugin {
    fn render_body(&mut self, context: &Context) -> ViewNode {
        let notes = match list_notes(context) {
            Ok(notes) => notes,
            Err(error) => return error_view(context, &error),
        };
        let root = context.setting_text("root").trim().to_string();
        let hits = match search_notes(context, &self.query) {
            Ok(hits) => hits,
            Err(error) => return error_view(context, &error),
        };
        if let Some(selected) = self.selected.clone() {
            if !notes.iter().any(|note| note.name == selected) {
                self.selected = None;
            }
        }

        // 节点 id 只能用 ASCII（协议校验），文件名却可能含中文/空格：
        // 每帧重建「id → 文件名」映射，事件回来时再翻译回去。
        let visible: Vec<(String, String)> = hits
            .iter()
            .enumerate()
            .map(|(index, hit)| (format!("note-{index}"), hit.name.clone()))
            .collect();
        let graph: Vec<(String, String)> = notes
            .iter()
            .take(GRAPH_NODE_LIMIT)
            .enumerate()
            .map(|(index, note)| (format!("graph-{index}"), note.name.clone()))
            .collect();
        self.visible = visible.clone();
        self.graph = graph.clone();

        let mut children = vec![
            ui::hstack(vec![
                ui::heading("本地文档库"),
                ui::badge(format!("{} 篇 Markdown", notes.len()), ColorToken::Primary),
            ]),
            ui::muted(format!("授权目录：{root}")),
            ui::input(
                "notes.query",
                self.query.clone(),
                Some("搜索"),
                Some("按文件名或正文过滤"),
            ),
        ];

        if let Some(status) = &self.status {
            children.push(if status.ok {
                ui::badge(status.text.clone(), ColorToken::Success)
            } else {
                ui::error_text(status.text.clone())
            });
        }

        children.push(ui::card(
            "文档",
            notes_list_view(&hits, &visible, self.query.is_empty(), &self.selected),
        ));
        children.push(ui::card(
            "新建文档",
            ui::hstack(vec![
                ui::input(
                    "notes.draft",
                    self.draft.clone(),
                    Some("标题"),
                    Some("例如：周报 2026-W12"),
                ),
                ui::primary_button("notes.create", "创建"),
            ]),
        ));

        if let Some(selected) = self.selected.clone() {
            match read_note(context, &selected) {
                Ok(contents) => {
                    let preview: String = contents.chars().take(MAX_PREVIEW_CHARS).collect();
                    children.push(ui::card(
                        format!("预览 · {selected}"),
                        ui::markdown_preview("notes.preview", preview),
                    ));
                }
                Err(error) => {
                    children.push(ui::error_text(format!("读取 {selected} 失败：{error}")))
                }
            }
        }

        if context.setting_bool("show_graph") && !notes.is_empty() {
            let commands = relation_canvas(context, &graph, self.selected.as_deref());
            children.push(ui::card(
                "文档关联（[[wiki-link]]）",
                ui::vstack_tight(vec![
                    ui::canvas("notes.graph", CANVAS_WIDTH, CANVAS_HEIGHT, commands),
                    ui::muted("点击节点可打开对应文档；连线表示 A 文档里引用了 B 文档"),
                ]),
            ));
        }

        ui::vstack(children)
    }

    fn set_status(&mut self, status: Status) {
        self.status = Some(status);
    }
}

fn notes_list_view(
    hits: &[Hit],
    visible: &[(String, String)],
    show_all: bool,
    selected: &Option<String>,
) -> ViewNode {
    if hits.is_empty() {
        return ui::empty(
            if show_all {
                "目录里还没有 Markdown"
            } else {
                "没有匹配的文档"
            },
            Some(if show_all {
                "在下面的表单里新建第一篇文档"
            } else {
                "换个关键词试试"
            }),
        );
    }
    let items: Vec<ListItem> = visible
        .iter()
        .filter_map(|(id, name)| {
            let hit = hits.iter().find(|hit| &hit.name == name)?;
            let subtitle = if hit.snippet.is_empty() {
                None
            } else {
                Some(hit.snippet.as_str())
            };
            Some(ui::item(
                id.clone(),
                name.clone(),
                subtitle,
                Some("file-text"),
            ))
        })
        .collect();
    let mut view = ui::list("notes.list", items);
    if let ViewNode::List { selected: slot, .. } = &mut view {
        // 只标记仍在本列表里出现的条目：过滤后 `selected` 可能已经被筛掉，
        // 而宿主会拒绝「selected 不在 items 里」的视图。
        *slot = selected.as_ref().and_then(|name| {
            visible
                .iter()
                .find(|(_, candidate)| candidate == name)
                .map(|(id, _)| id.clone())
        });
    }
    view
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
            UiEvent::ButtonClick { id } if id == "notes.create" => {
                let draft = self.draft.clone();
                let created = create_note(context, &draft, None);
                match created {
                    Ok(note) => {
                        self.selected = Some(note.name.clone());
                        self.draft.clear();
                        self.query.clear();
                        self.set_status(Status::ok(format!("已创建 {}", note.name)));
                        // `kv` 只是「上次打开的文档」这类小状态，失败不影响功能。
                        let _ = host::kv::set("last_selected", &note.name);
                    }
                    Err(error) => self.set_status(Status::error(error.message().to_string())),
                }
            }
            UiEvent::ListItemSelected { id, item_id } if id == "notes.list" => {
                if let Some(name) = lookup(&self.visible, item_id) {
                    let _ = host::kv::set("last_selected", &name);
                    self.selected = Some(name);
                }
            }
            UiEvent::CanvasClick {
                id,
                hit_id: Some(hit_id),
            } if id == "notes.graph" => {
                if let Some(name) = lookup(&self.graph, hit_id) {
                    let _ = host::kv::set("last_selected", &name);
                    self.selected = Some(name);
                }
            }
            _ => {}
        }
    }
}

impl Plugin for NotesPlugin {
    fn on_start(&mut self, _context: &Context) {
        if let Ok(Some(name)) = host::kv::get("last_selected") {
            self.selected = Some(name);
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
                        .map(|note| json!({ "name": note.name, "size": note.size }))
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
                            "name": hit.name,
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
                let note = create_note(context, &title, body.as_deref())?;
                self.selected = Some(note.name.clone());
                self.set_status(Status::ok(format!("已创建 {}", note.name)));
                Ok(json!({
                    "name": note.name,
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
    use super::{file_name_for, is_markdown, query_param, snippet, stem, title_param, wikilinks};

    #[test]
    fn markdown_names_are_recognised_case_insensitively() {
        assert!(is_markdown("a.md"));
        assert!(is_markdown("A.MD"));
        assert!(!is_markdown("a.txt"));
        assert!(!is_markdown("md"));
        assert_eq!(stem("日报.md"), "日报");
        assert_eq!(stem("日报"), "日报");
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
}
