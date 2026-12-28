//! 全局消息搜索弹窗（`⌘⇧F` / `Ctrl+Shift+F`）。
//!
//! 对标 Kettu `features/search`：输入框停顿 [`SEARCH_DEBOUNCE_MS`] 后在后台线程
//! 走 `agents_db::MessageRepo::search`（真实 FTS5 查询，不伪造结果），命中按
//! 会话分组展示，摘要里的 `«…»` 高亮标记渲染成加粗 + 强调底色；键盘 `↑`/`↓`
//! 选择、`Enter` / 鼠标点击打开对应会话、`Esc` / 点遮罩关闭。
//!
//! 模块分三层，纯逻辑与 GPUI 视图分离以便单测：
//!
//! 1. **模型**（[`split_snippet`]、[`group_hits`]、[`step_selection`] 等）：
//!    查询裁剪、摘要分段、会话分组、扁平选中项；
//! 2. **检索**（[`run_search`]）：打开工作台 SQLite、调 `MessageRepo::search`
//!    并补查每条命中的角色；
//! 3. **视图**（[`SearchDialog`]）：模态覆盖层，显隐走 [`PresenceTransition`]
//!    （有限时长，`reduce_motion` 时瞬切）。

use std::{
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{StyledText, TextRun};
use gpui_kit::component::{
    box_shadow, h_flex,
    input::{Enter, Escape, Input, InputEvent, InputState, MoveDown, MoveUp},
    v_flex, ActiveTheme as _, Icon, IconName,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app_state::AppState;
use crate::command_palette::{clamp_highlight, step_highlight};
use crate::motion::{ease_standard, presence_opacity, PresenceTransition};
use crate::theme_bridge::{
    CAPTION_FONT_SIZE, SMALL_FONT_SIZE, UI_LINE_HEIGHT, WEIGHT_MEDIUM, WEIGHT_NORMAL,
};

/// 面板宽度（对标 Kettu 搜索弹窗 600px）。
pub const SEARCH_DIALOG_WIDTH: Pixels = px(600.);
/// 面板圆角。
pub const SEARCH_DIALOG_RADIUS: Pixels = px(12.);
/// 面板距窗口顶部的距离（居上弹出）。
const SEARCH_TOP: Pixels = px(88.);
/// 结果区最大高度。
const RESULTS_MAX_HEIGHT: Pixels = px(420.);
/// 遮罩不透明度。
const SCRIM_OPACITY: f32 = 0.3;
/// 查询停顿多久后再发 FTS 请求（对齐 Kettu 的 120ms）。
pub const SEARCH_DEBOUNCE_MS: u64 = 120;
/// 少于这个字符数（忽略空白）不发起检索（对齐 Kettu 的 2 字符门槛）。
pub const MIN_QUERY_CHARS: usize = 2;
/// 单次检索最多展示的命中数。
pub const SEARCH_RESULT_LIMIT: i64 = 50;
/// Kettu 搜索弹窗输入框字号。
const SEARCH_INPUT_FONT_SIZE: f32 = 14.0;
/// Kettu 搜索弹窗输入框行高（`--line-height-ui`）。
const SEARCH_INPUT_LINE_HEIGHT: f32 = SEARCH_INPUT_FONT_SIZE * UI_LINE_HEIGHT;
/// Kettu 搜索弹窗命中标题字号（`--ui-size`）。
const SEARCH_HIT_TITLE_FONT_SIZE: f32 = 13.0;
/// Kettu 搜索弹窗命中标题行高（`--text-menu--line-height`）。
const SEARCH_HIT_TITLE_LINE_HEIGHT: f32 = 18.0;
/// Kettu 搜索弹窗摘要字号（`--text-small`）。
const SEARCH_SNIPPET_FONT_SIZE: f32 = SMALL_FONT_SIZE;
/// Kettu 搜索弹窗摘要行高（`--text-hint--line-height`）。
const SEARCH_SNIPPET_LINE_HEIGHT: f32 = 18.0;
/// Kettu 搜索弹窗说明 / 徽章字号（`--text-caption`）。
const SEARCH_CAPTION_FONT_SIZE: f32 = CAPTION_FONT_SIZE;
/// Kettu 搜索弹窗说明 / 徽章行高（`--text-caption--line-height`）。
const SEARCH_CAPTION_LINE_HEIGHT: f32 = 16.0;

// ── 纯模型：查询、摘要、分组、选中 ─────────────────────────────────────────

/// 去掉首尾空白后的查询串。
pub fn trimmed_query(raw: &str) -> &str {
    raw.trim()
}

/// 查询是否足够长、值得发起全文检索。
pub fn query_is_searchable(raw: &str) -> bool {
    trimmed_query(raw)
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .count()
        >= MIN_QUERY_CHARS
}

/// 命中消息的角色（用于结果行的角色徽标）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HitRole {
    /// 用户消息。
    User,
    /// 助手消息。
    Assistant,
    /// 系统提示。
    System,
    /// 工具结果。
    Tool,
    /// 角色查不到时的中性占位。
    Unknown,
}

impl HitRole {
    /// 从 `agents_db::MessageRole` 转换。
    pub fn from_message_role(role: agents_db::MessageRole) -> Self {
        match role {
            agents_db::MessageRole::User => Self::User,
            agents_db::MessageRole::Assistant => Self::Assistant,
            agents_db::MessageRole::System => Self::System,
            agents_db::MessageRole::Tool => Self::Tool,
        }
    }

    /// 中文展示文案。
    pub fn label(self) -> &'static str {
        match self {
            Self::User => "用户",
            Self::Assistant => "助手",
            Self::System => "系统",
            Self::Tool => "工具",
            Self::Unknown => "消息",
        }
    }
}

/// 摘要分段：普通文本或 `«…»` 包住的高亮片段。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnippetSegment {
    /// 普通文本。
    Plain(String),
    /// 命中高亮文本（已去掉 `«` / `»` 标记）。
    Highlight(String),
}

/// 把 FTS5 摘要按 `«` / `»` 拆成高亮分段。
///
/// - 成对标记之间的文本进入 [`SnippetSegment::Highlight`]，标记本身不进入显示文本；
/// - 没有配对 `»` 的 `«` 与落单的 `»` 都按普通字面文本保留，不丢内容；
/// - 空的 `«»` 不产生空的高亮段。
pub fn split_snippet(snippet: &str) -> Vec<SnippetSegment> {
    let mut segments = Vec::new();
    let mut rest = snippet;
    while let Some(open) = rest.find('«') {
        let after_open = open + '«'.len_utf8();
        let Some(close_rel) = rest[after_open..].find('»') else {
            break;
        };
        let close = after_open + close_rel;
        push_plain(&mut segments, &rest[..open]);
        let highlighted = &rest[after_open..close];
        if !highlighted.is_empty() {
            segments.push(SnippetSegment::Highlight(highlighted.to_string()));
        }
        rest = &rest[close + '»'.len_utf8()..];
    }
    push_plain(&mut segments, rest);
    segments
}

fn push_plain(segments: &mut Vec<SnippetSegment>, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(SnippetSegment::Plain(last)) = segments.last_mut() {
        last.push_str(text);
    } else {
        segments.push(SnippetSegment::Plain(text.to_string()));
    }
}

/// 一条可展示的命中消息。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessageHit {
    /// 命中的消息 id。
    pub message_id: String,
    /// 所属会话 id。
    pub session_id: String,
    /// 会话标题。
    pub session_title: String,
    /// 消息角色。
    pub role: HitRole,
    /// 带 `«…»` 高亮标记的摘要。
    pub snippet: String,
    /// 消息创建时间（毫秒）。
    pub created_at: i64,
}

/// 按会话分组后的命中。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HitGroup {
    /// 会话 id。
    pub session_id: String,
    /// 会话标题。
    pub session_title: String,
    /// 该会话内的命中（保持 FTS 相关度顺序）。
    pub hits: Vec<MessageHit>,
}

/// 把命中按会话分组：分组顺序与组内顺序都保持首次出现顺序，不重排相关度结果。
pub fn group_hits(hits: Vec<MessageHit>) -> Vec<HitGroup> {
    let mut groups: Vec<HitGroup> = Vec::new();
    for hit in hits {
        if let Some(group) = groups
            .iter_mut()
            .find(|group| group.session_id == hit.session_id)
        {
            group.hits.push(hit);
        } else {
            groups.push(HitGroup {
                session_id: hit.session_id.clone(),
                session_title: hit.session_title.clone(),
                hits: vec![hit],
            });
        }
    }
    groups
}

/// 全部命中条数（扁平选中项的数量）。
pub fn hit_count(groups: &[HitGroup]) -> usize {
    groups.iter().map(|group| group.hits.len()).sum()
}

/// 按扁平序号取命中（键盘与鼠标共用同一套序号）。
pub fn hit_at(groups: &[HitGroup], index: usize) -> Option<&MessageHit> {
    let mut remaining = index;
    for group in groups {
        if remaining < group.hits.len() {
            return group.hits.get(remaining);
        }
        remaining -= group.hits.len();
    }
    None
}

/// 扁平命中项在结果区摊平后的真实行号（计入每个分组标题）。
pub fn rendered_row_index(groups: &[HitGroup], hit_index: usize) -> usize {
    let mut row = 0usize;
    let mut seen = 0usize;
    for group in groups {
        if hit_index < seen + group.hits.len() {
            return row + 1 + (hit_index - seen);
        }
        seen += group.hits.len();
        row += 1 + group.hits.len();
    }
    row.saturating_sub(1)
}

/// 选中项移动一步（循环；列表为空时恒为 0）。
pub fn step_selection(current: usize, delta: isize, len: usize) -> usize {
    step_highlight(current, delta, len)
}

/// 把选中项夹进当前命中数量（空列表返回 `None`）。
pub fn clamp_selection(selected: usize, len: usize) -> Option<usize> {
    clamp_highlight(selected, len)
}

/// 搜索状态（驱动结果区的空态 / 加载 / 错误展示）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SearchStatus {
    /// 查询为空或字符数不足，尚未发起检索。
    #[default]
    Idle,
    /// 已发起请求，等待后台 FTS 返回。
    Searching,
    /// 检索成功且有命中。
    Results,
    /// 检索成功但没有命中。
    NoResults,
    /// 检索失败（数据库缺失 / 打开或查询报错）。
    Error(String),
}

// ── 后台检索 ─────────────────────────────────────────────────────────────

/// 工作台数据库路径：`<config_root>/workbench/workbench.db`。
fn workbench_db_path(config_root: &Path) -> PathBuf {
    config_root.join("workbench").join("workbench.db")
}

/// 在后台线程里执行真实 FTS5 检索并补全每条命中的角色。
///
/// 只读打开现有数据库（不跑迁移，避免和引擎的写锁竞争）；数据库文件不存在
/// 或表缺失都转成中文错误文案，由弹窗如实展示，不伪造命中。
fn run_search(db_path: &Path, query: &str) -> Result<Vec<MessageHit>, String> {
    let trimmed = trimmed_query(query);
    if !query_is_searchable(trimmed) {
        return Ok(Vec::new());
    }
    if !db_path.exists() {
        return Err("还没有可搜索的会话数据，请先在「工作台」开始一个会话。".to_string());
    }
    let db =
        agents_db::Db::open(db_path).map_err(|error| format!("打开工作台数据库失败：{error}"))?;
    let repo = agents_db::MessageRepo::new(db);
    let raw_hits = repo
        .search(trimmed, SEARCH_RESULT_LIMIT)
        .map_err(|error| format!("搜索消息失败：{error}"))?;

    let mut hits = Vec::with_capacity(raw_hits.len());
    for hit in raw_hits {
        let role = repo
            .get(&hit.message_id)
            .ok()
            .flatten()
            .map(|message| HitRole::from_message_role(message.role))
            .unwrap_or(HitRole::Unknown);
        hits.push(MessageHit {
            message_id: hit.message_id,
            session_id: hit.session_id,
            session_title: hit.title,
            role,
            snippet: hit.snippet,
            created_at: hit.created_at,
        });
    }
    Ok(hits)
}

/// 命中打开回调（由 `ShellView` 提供，避免弹窗直接依赖工作台 / 路由）。
pub type SearchOpenHandler = Rc<dyn Fn(MessageHit, &mut Window, &mut App)>;
/// 弹窗关闭后的焦点归还回调。
pub type SearchDismissed = Rc<dyn Fn(&mut Window, &mut App)>;

// ── 视图 ─────────────────────────────────────────────────────────────────

/// 全局消息搜索弹窗。
pub struct SearchDialog {
    app_state: Entity<AppState>,
    /// 是否处于打开态（`false` 时可能仍在播关闭渐出动画）。
    visible: bool,
    /// 显隐状态机：打开 / 关闭都做有限时长淡入淡出，`reduce_motion` 时瞬切。
    presence: PresenceTransition,
    query: Entity<InputState>,
    /// 每次查询变化自增；后台结果回来时对不上就丢弃，避免旧结果覆盖新查询。
    request_seq: u64,
    /// 当前后台检索任务（新查询 / 关闭时替换并取消等待中的任务）。
    search_task: Option<Task<()>>,
    /// 状态机当前展示的状态。
    status: SearchStatus,
    /// 结果分组（按会话）。
    groups: Vec<HitGroup>,
    /// 发起当前检索 / 最近一次查询的裁剪文本（空态文案用）。
    result_query: String,
    /// 当前选中项在扁平命中列表中的下标。
    highlighted: usize,
    /// 结果区滚动句柄。
    scroll: ScrollHandle,
    on_open: SearchOpenHandler,
    on_dismissed: SearchDismissed,
    _query_observation: Subscription,
}

impl SearchDialog {
    /// 构造弹窗（默认关闭）。
    pub fn new(
        app_state: Entity<AppState>,
        on_open: SearchOpenHandler,
        on_dismissed: SearchDismissed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("搜索所有会话的消息…"));
        let query_observation = cx.subscribe(&query, |this, _, event: &InputEvent, cx| {
            if this.visible && matches!(event, InputEvent::Change) {
                this.schedule_search(cx);
            }
        });
        Self {
            app_state,
            visible: false,
            presence: PresenceTransition::new(false, Duration::from_millis(280)),
            query,
            request_seq: 0,
            search_task: None,
            status: SearchStatus::Idle,
            groups: Vec::new(),
            result_query: String::new(),
            highlighted: 0,
            scroll: ScrollHandle::new(),
            on_open,
            on_dismissed,
            _query_observation: query_observation,
        }
    }

    /// 是否正在显示（打开态；关闭渐出期间为 `false`）。
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// 是否仍需要挂载（打开中或关闭渐出尚未结束）。
    pub fn is_mounted(&self, now: Instant) -> bool {
        self.presence.is_mounted(now)
    }

    /// 当前状态（测试与壳层自检用）。
    #[cfg(test)]
    pub fn status(&self) -> &SearchStatus {
        &self.status
    }

    /// 当前结果分组。
    #[cfg(test)]
    pub fn groups(&self) -> &[HitGroup] {
        &self.groups
    }

    /// 当前选中项下标。
    #[cfg(test)]
    pub fn highlighted(&self) -> usize {
        self.highlighted
    }

    /// 当前输入框文本。
    pub fn query_text(&self, cx: &App) -> String {
        self.query.read(cx).value().to_string()
    }

    /// 打开弹窗：清空上次查询、选中归零、焦点交给输入框。
    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.visible = true;
        self.request_seq = self.request_seq.wrapping_add(1);
        self.search_task = None;
        self.highlighted = 0;
        self.status = SearchStatus::Idle;
        self.groups.clear();
        self.result_query.clear();
        self.scroll.set_offset(point(px(0.), px(0.)));
        let query = self.query.clone();
        query.update(cx, |input, cx| input.clean(window, cx));
        self.query.update(cx, |input, cx| input.focus(window, cx));
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        self.presence.set_open(true, Instant::now(), reduce_motion);
        cx.notify();
    }

    /// 关闭弹窗（渐出播完才卸载；等待中的检索作废）。
    pub fn close(&mut self, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        self.visible = false;
        self.request_seq = self.request_seq.wrapping_add(1);
        self.search_task = None;
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        self.presence.set_open(false, Instant::now(), reduce_motion);
        cx.notify();
    }

    /// 快捷键切换打开 / 收起。
    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.visible {
            self.close(cx);
            let on_dismissed = self.on_dismissed.clone();
            on_dismissed(window, cx);
        } else {
            self.open(window, cx);
        }
    }

    /// 按当前输入重新安排一次去抖检索；空 / 过短查询直接回到提示态。
    fn schedule_search(&mut self, cx: &mut Context<Self>) {
        let raw = self.query_text(cx);
        let query = trimmed_query(&raw).to_string();
        self.request_seq = self.request_seq.wrapping_add(1);
        let seq = self.request_seq;
        self.highlighted = 0;
        self.result_query = query.clone();
        self.scroll.set_offset(point(px(0.), px(0.)));
        if !query_is_searchable(&query) {
            self.status = SearchStatus::Idle;
            self.groups.clear();
            self.search_task = None;
            cx.notify();
            return;
        }

        self.status = SearchStatus::Searching;
        self.groups.clear();
        let db_path = workbench_db_path(&self.app_state.read(cx).config_root());
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(SEARCH_DEBOUNCE_MS))
                .await;
            let search_query = query.clone();
            let path = db_path.clone();
            let result = cx
                .background_executor()
                .spawn(async move { run_search(&path, &search_query) })
                .await;
            let _ = this.update(cx, |dialog, cx| {
                if dialog.request_seq != seq || !dialog.visible {
                    return;
                }
                dialog.apply_result(result, cx);
            });
        });
        self.search_task = Some(task);
        cx.notify();
    }

    /// 接收后台检索结果并切换状态。
    fn apply_result(&mut self, result: Result<Vec<MessageHit>, String>, cx: &mut Context<Self>) {
        match result {
            Ok(hits) if hits.is_empty() => {
                self.groups.clear();
                self.status = SearchStatus::NoResults;
            }
            Ok(hits) => {
                self.groups = group_hits(hits);
                self.status = SearchStatus::Results;
            }
            Err(message) => {
                self.groups.clear();
                self.status = SearchStatus::Error(message);
            }
        }
        self.highlighted = 0;
        self.scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }

    /// 键盘 / 鼠标移动选中项，并把目标行滚进视野。
    fn move_highlight(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = hit_count(&self.groups);
        self.highlighted = step_selection(self.highlighted, delta, len);
        if len > 0 {
            self.scroll
                .scroll_to_item(rendered_row_index(&self.groups, self.highlighted));
        }
        cx.notify();
    }

    /// 打开第 `index` 条命中（`Enter` 与鼠标点击共用）。
    fn open_hit_at(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        let total = hit_count(&self.groups);
        let Some(index) = clamp_selection(index, total) else {
            return;
        };
        let Some(hit) = hit_at(&self.groups, index).cloned() else {
            return;
        };
        self.highlighted = index;
        self.visible = false;
        self.request_seq = self.request_seq.wrapping_add(1);
        self.search_task = None;
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        self.presence.set_open(false, Instant::now(), reduce_motion);
        cx.notify();
        tracing::debug!(
            session_id = %hit.session_id,
            message_id = %hit.message_id,
            "打开搜索结果"
        );
        let on_open = self.on_open.clone();
        cx.defer_in(window, move |_, window, cx| on_open(hit, window, cx));
    }

    /// 关闭并把焦点还给壳层。
    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close(cx);
        let on_dismissed = self.on_dismissed.clone();
        on_dismissed(window, cx);
    }

    fn on_move_down(&mut self, _: &MoveDown, _window: &mut Window, cx: &mut Context<Self>) {
        if self.visible {
            self.move_highlight(1, cx);
        }
        cx.stop_propagation();
    }

    fn on_move_up(&mut self, _: &MoveUp, _window: &mut Window, cx: &mut Context<Self>) {
        if self.visible {
            self.move_highlight(-1, cx);
        }
        cx.stop_propagation();
    }

    fn on_escape(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        if self.visible {
            self.dismiss(window, cx);
        }
        cx.stop_propagation();
    }

    fn on_enter(&mut self, _: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.highlighted;
        self.open_hit_at(index, window, cx);
        cx.stop_propagation();
    }

    fn on_scrim_click(&mut self, _: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.visible {
            self.dismiss(window, cx);
        }
    }

    fn render_hit_row(
        &self,
        flat_index: usize,
        selected: bool,
        hit: &MessageHit,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let is_dark = theme.mode.is_dark();
        let (role_fg, role_bg) = match hit.role {
            HitRole::User => (
                theme.foreground,
                theme.foreground.alpha(if is_dark { 0.10 } else { 0.07 }),
            ),
            _ => (theme.muted_foreground, theme.muted.alpha(0.20)),
        };
        let selected_bg = theme.muted.alpha(if is_dark { 0.42 } else { 0.55 });
        let hover_bg = theme.muted.alpha(if is_dark { 0.24 } else { 0.30 });
        let snippet_text = snippet_styled_text(
            &hit.snippet,
            theme.font_family.clone(),
            theme.foreground.alpha(0.88),
            theme.foreground,
            theme.warning.alpha(0.28),
        );

        let row = v_flex()
            .id(("search-dialog-hit", flat_index))
            .w_full()
            .flex_shrink_0()
            .min_w_0()
            .gap(px(4.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .cursor_pointer()
            .when(selected, |this| this.bg(selected_bg))
            .when(!selected, |this| this.hover(move |s| s.bg(hover_bg)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    this.open_hit_at(flat_index, window, cx);
                }),
            )
            .child(
                h_flex().items_center().gap(px(8.)).child(
                    div()
                        .flex_shrink_0()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(5.))
                        .bg(role_bg)
                        .text_size(px(SEARCH_CAPTION_FONT_SIZE))
                        .line_height(px(SEARCH_CAPTION_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_MEDIUM))
                        .text_color(role_fg)
                        .child(hit.role.label()),
                ),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_size(px(SEARCH_SNIPPET_FONT_SIZE))
                    .line_height(px(SEARCH_SNIPPET_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_NORMAL))
                    .text_color(theme.foreground)
                    .child(snippet_text),
            );
        probe_dynamic(row, move || format!("search-dialog-hit-{flat_index}")).into_any_element()
    }

    fn render_group_header(&self, group_index: usize, group: &HitGroup, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let title = if group.session_title.trim().is_empty() {
            "未命名会话".to_string()
        } else {
            group.session_title.clone()
        };
        h_flex()
            .id(("search-dialog-group", group_index))
            .w_full()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .px(px(14.))
            .pt(px(10.))
            .pb(px(4.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(SEARCH_HIT_TITLE_FONT_SIZE))
                    .line_height(px(SEARCH_HIT_TITLE_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                    .text_color(theme.muted_foreground)
                    .child(title),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(SEARCH_CAPTION_FONT_SIZE))
                    .line_height(px(SEARCH_CAPTION_LINE_HEIGHT))
                    .text_color(theme.muted_foreground.opacity(0.75))
                    .child(format!("{} 条", group.hits.len())),
            )
            .into_any_element()
    }

    fn render_empty_state(
        icon: IconName,
        icon_color: Hsla,
        title: String,
        detail: Option<String>,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        let mut stack = probe(
            v_flex()
                .id("search-dialog-empty")
                .w_full()
                .items_center()
                .gap(px(4.))
                .py(px(36.))
                .px(px(24.))
                .text_center()
                .child(Icon::new(icon).size_6().text_color(icon_color))
                .child(
                    div()
                        .text_size(px(SEARCH_HIT_TITLE_FONT_SIZE))
                        .line_height(px(SEARCH_HIT_TITLE_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_MEDIUM))
                        .text_color(theme.muted_foreground)
                        .child(title),
                ),
            "search-dialog-empty",
        );
        if let Some(detail) = detail {
            stack = stack.child(
                div()
                    .text_size(px(SEARCH_SNIPPET_FONT_SIZE))
                    .line_height(px(SEARCH_SNIPPET_LINE_HEIGHT))
                    .text_color(theme.muted_foreground.opacity(0.8))
                    .child(detail),
            );
        }
        stack.into_any_element()
    }

    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        match &self.status {
            SearchStatus::Idle => {
                let trimmed = trimmed_query(&self.query_text(cx)).to_string();
                if trimmed.is_empty() {
                    Self::render_empty_state(
                        IconName::Search,
                        theme.muted_foreground,
                        "搜索所有会话的消息".to_string(),
                        Some("输入关键词开始全文检索；多个词用空格分隔，会同时匹配。".to_string()),
                        cx,
                    )
                } else {
                    Self::render_empty_state(
                        IconName::Search,
                        theme.muted_foreground,
                        format!("至少输入 {MIN_QUERY_CHARS} 个字符"),
                        Some("再输入一个字符即可搜索。".to_string()),
                        cx,
                    )
                }
            }
            SearchStatus::Searching => Self::render_empty_state(
                IconName::Search,
                theme.muted_foreground,
                format!("正在搜索「{}」…", self.result_query),
                Some("只检索本地工作台数据库中的消息正文。".to_string()),
                cx,
            ),
            SearchStatus::NoResults => Self::render_empty_state(
                IconName::Info,
                theme.muted_foreground,
                format!("没有找到包含「{}」的消息", self.result_query),
                Some("试试更短的关键词，或检查是否有拼写错误。".to_string()),
                cx,
            ),
            SearchStatus::Error(message) => {
                let retry = h_flex()
                    .id("search-dialog-retry")
                    .mt(px(6.))
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(theme.border)
                    .cursor_pointer()
                    .text_size(px(SEARCH_SNIPPET_FONT_SIZE))
                    .line_height(px(SEARCH_SNIPPET_LINE_HEIGHT))
                    .text_color(theme.foreground)
                    .child("重试")
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseDownEvent, _window, cx| {
                            this.schedule_search(cx);
                        }),
                    );
                probe(
                    v_flex()
                        .id("search-dialog-error")
                        .w_full()
                        .items_center()
                        .gap(px(4.))
                        .py(px(36.))
                        .px(px(24.))
                        .text_center()
                        .child(
                            Icon::new(IconName::TriangleAlert)
                                .size_6()
                                .text_color(theme.danger),
                        )
                        .child(
                            div()
                                .text_size(px(SEARCH_HIT_TITLE_FONT_SIZE))
                                .line_height(px(SEARCH_HIT_TITLE_LINE_HEIGHT))
                                .font_weight(FontWeight(WEIGHT_MEDIUM))
                                .text_color(theme.foreground)
                                .child("搜索消息失败"),
                        )
                        .child(
                            div()
                                .text_size(px(SEARCH_SNIPPET_FONT_SIZE))
                                .line_height(px(SEARCH_SNIPPET_LINE_HEIGHT))
                                .text_color(theme.muted_foreground)
                                .child(message.clone()),
                        )
                        .child(retry),
                    "search-dialog-error",
                )
                .into_any_element()
            }
            SearchStatus::Results => {
                let mut elements: Vec<AnyElement> =
                    Vec::with_capacity(self.groups.len() + hit_count(&self.groups));
                let mut flat_index = 0usize;
                for (group_index, group) in self.groups.iter().enumerate() {
                    elements.push(self.render_group_header(group_index, group, cx));
                    for hit in &group.hits {
                        elements.push(self.render_hit_row(
                            flat_index,
                            flat_index == self.highlighted,
                            hit,
                            cx,
                        ));
                        flat_index += 1;
                    }
                }
                v_flex()
                    .id("search-dialog-results")
                    .w_full()
                    .max_h(RESULTS_MAX_HEIGHT)
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .px(px(6.))
                    .py(px(6.))
                    .children(elements)
                    .into_any_element()
            }
        }
    }

    fn render_footer(&self, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let right_text = match &self.status {
            SearchStatus::Idle => format!("输入至少 {MIN_QUERY_CHARS} 个字符"),
            SearchStatus::Searching => "搜索中…".to_string(),
            SearchStatus::Results => {
                format!(
                    "{} 条命中 · {} 个会话",
                    hit_count(&self.groups),
                    self.groups.len()
                )
            }
            SearchStatus::NoResults => "0 条命中".to_string(),
            SearchStatus::Error(_) => "搜索失败".to_string(),
        };
        let keycap = |text: &'static str| {
            div()
                .flex_shrink_0()
                .px(px(5.))
                .py(px(1.))
                .rounded(px(4.))
                .bg(theme
                    .muted
                    .alpha(if theme.mode.is_dark() { 0.42 } else { 0.55 }))
                .text_size(px(10.5))
                .line_height(px(14.))
                .text_color(muted)
                .child(text)
        };
        let hint = |key: &'static str, label: &'static str| {
            h_flex()
                .items_center()
                .gap(px(4.))
                .child(keycap(key))
                .child(
                    div()
                        .text_size(px(SEARCH_CAPTION_FONT_SIZE))
                        .line_height(px(SEARCH_CAPTION_LINE_HEIGHT))
                        .text_color(muted)
                        .child(label),
                )
        };
        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .px(px(14.))
            .py(px(8.))
            .border_t_1()
            .border_color(theme.border.alpha(0.5))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(12.))
                    .child(hint("↑↓", "选择"))
                    .child(hint("↩", "打开会话"))
                    .child(hint("esc", "关闭")),
            )
            .child(
                div()
                    .text_size(px(SEARCH_CAPTION_FONT_SIZE))
                    .line_height(px(SEARCH_CAPTION_LINE_HEIGHT))
                    .text_color(muted)
                    .child(right_text),
            )
            .into_any_element()
    }
}

impl Render for SearchDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        if !self.presence.is_mounted(now) {
            return div().into_any_element();
        }
        if self.presence.is_running(now) {
            window.request_animation_frame();
        }
        let progress = ease_standard(self.presence.progress(now));
        let overlay_opacity = presence_opacity(progress);
        // 对齐 Kettu `search.css`: 从上方 -6px 轻轻落下到 0px。
        let panel_top = px(SEARCH_TOP.as_f32() - 6.0 * (1.0 - progress));
        let shadow_scale = overlay_opacity * overlay_opacity * overlay_opacity;

        let theme = cx.theme().clone();

        let scrim = div()
            .id("search-dialog-scrim")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(black().opacity(SCRIM_OPACITY * overlay_opacity));

        let panel_bg: Hsla = if theme.mode.is_dark() {
            gpui::rgb(0x1c1c1f).into()
        } else {
            theme.background
        };
        let enter_cap = div()
            .flex_shrink_0()
            .px(px(5.))
            .py(px(2.))
            .rounded(px(5.))
            .border_1()
            .border_color(theme.border.alpha(0.55))
            .bg(theme
                .muted
                .alpha(if theme.mode.is_dark() { 0.30 } else { 0.40 }))
            .text_size(px(11.))
            .line_height(px(14.))
            .text_color(theme.muted_foreground)
            .child("↩");
        let panel = probe(
            v_flex()
                .id("search-dialog-panel")
                .w(SEARCH_DIALOG_WIDTH)
                .rounded(SEARCH_DIALOG_RADIUS)
                .bg(panel_bg)
                .border_1()
                .border_color(theme.border.alpha(0.65))
                .shadow(vec![
                    box_shadow(0., 18., 48., 0., black().opacity(0.22 * shadow_scale)),
                    box_shadow(0., 3., 10., 0., black().opacity(0.08 * shadow_scale)),
                ])
                .opacity(overlay_opacity)
                .overflow_hidden()
                // 面板内部点击不关闭遮罩；只阻断冒泡，不影响行自己的点击。
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                // 捕获阶段截获方向键 / 回车 / Esc，避免和输入框自己的光标键打架。
                .capture_action(cx.listener(Self::on_move_down))
                .capture_action(cx.listener(Self::on_move_up))
                .capture_action(cx.listener(Self::on_escape))
                .capture_action(cx.listener(Self::on_enter))
                .child(
                    h_flex()
                        .id("search-dialog-input")
                        .w_full()
                        .h(px(48.))
                        .items_center()
                        .gap(px(12.))
                        .px(px(14.))
                        .border_b_1()
                        .border_color(theme.border.alpha(0.5))
                        .child(
                            Icon::new(IconName::Search)
                                .size_4()
                                .text_color(theme.muted_foreground),
                        )
                        .child(
                            div().flex_1().min_w_0().child(
                                Input::new(&self.query)
                                    .appearance(false)
                                    .bordered(false)
                                    .text_size(px(SEARCH_INPUT_FONT_SIZE))
                                    .line_height(px(SEARCH_INPUT_LINE_HEIGHT)),
                            ),
                        )
                        .child(enter_cap),
                )
                .child(self.render_body(cx))
                .child(self.render_footer(cx)),
            "search-dialog-panel",
        );

        div()
            .id("search-dialog-overlay")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .pt(panel_top)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_scrim_click))
            .child(scrim)
            .child(panel)
            .into_any_element()
    }
}

/// 把带 `«…»` 标记的摘要渲染成 `StyledText`：高亮段加粗 + 强调底色。
fn snippet_styled_text(
    snippet: &str,
    font_family: SharedString,
    plain_color: Hsla,
    highlight_color: Hsla,
    highlight_bg: Hsla,
) -> StyledText {
    let segments = split_snippet(snippet);
    let base_font = font(font_family);
    let mut highlight_font = base_font.clone();
    highlight_font.weight = FontWeight::SEMIBOLD;
    let mut display = String::new();
    let mut runs = Vec::with_capacity(segments.len());
    for segment in segments {
        let (text, highlighted) = match &segment {
            SnippetSegment::Plain(text) => (text.as_str(), false),
            SnippetSegment::Highlight(text) => (text.as_str(), true),
        };
        display.push_str(text);
        runs.push(TextRun {
            len: text.len(),
            font: if highlighted {
                highlight_font.clone()
            } else {
                base_font.clone()
            },
            color: if highlighted {
                highlight_color
            } else {
                plain_color
            },
            background_color: highlighted.then_some(highlight_bg),
            underline: None,
            strikethrough: None,
        });
    }
    StyledText::new(display).with_runs(runs)
}

/// 给布局探针挂 `debug_selector`（仅测试构建记录边界）。
#[cfg(test)]
fn probe<E: InteractiveElement>(el: E, selector: &'static str) -> E {
    el.debug_selector(move || selector.to_string())
}

#[cfg(not(test))]
fn probe<E>(el: E, _selector: &'static str) -> E {
    el
}

/// 选择器在运行期生成的布局探针（命中行按下标编号）。
#[cfg(test)]
fn probe_dynamic<E: InteractiveElement>(el: E, selector: impl Fn() -> String + 'static) -> E {
    el.debug_selector(selector)
}

#[cfg(not(test))]
fn probe_dynamic<E>(el: E, _selector: impl Fn() -> String + 'static) -> E {
    el
}

// 说明：逐个导入，避免 `use super::*` 把 gpui 的 `test` 属性宏带进来。
#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use std::{cell::RefCell, rc::Rc};

    use agents_db::{
        Db, Message, MessageRepo, MessageRole, Session, SessionRepo, Workspace, WorkspaceRepo,
    };
    // 逐项导入：glob 会把 `gpui_kit::test` 带进模块并遮蔽内建 `#[test]`，
    // `#[gpui_kit::test]` 展开出的外层 `#[test]` 会递归成自己直到栈溢出。
    use gpui_kit::{
        div, px, size, AppContext as _, Context, Entity, IntoElement, Modifiers,
        ParentElement as _, Render, Styled as _, TestAppContext, Window,
    };
    use melody_core::{AppConfig, ConfigStore};

    use super::{
        clamp_selection, group_hits, hit_at, hit_count, query_is_searchable, rendered_row_index,
        run_search, split_snippet, step_selection, trimmed_query, HitRole, MessageHit,
        SearchDialog, SearchOpenHandler, SearchStatus, SnippetSegment, MIN_QUERY_CHARS,
        SEARCH_DEBOUNCE_MS, SEARCH_RESULT_LIMIT,
    };
    use crate::app_state::AppState;

    fn settle_search(cx: &mut TestAppContext) {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(SEARCH_DEBOUNCE_MS + 20));
        cx.run_until_parked();
    }

    fn hit(session_id: &str, session_title: &str, message_id: &str, role: HitRole) -> MessageHit {
        MessageHit {
            message_id: message_id.to_string(),
            session_id: session_id.to_string(),
            session_title: session_title.to_string(),
            role,
            snippet: format!("包含 «{message_id}» 的摘要"),
            created_at: 1_000,
        }
    }

    fn seed_search_db(config_root: &std::path::Path) -> (String, String, String) {
        let path = config_root.join("workbench").join("workbench.db");
        let db = Db::open(&path).expect("打开测试数据库");
        db.migrate().expect("迁移测试数据库");
        let workspace = Workspace::new("搜索测试", "/tmp/search-test");
        WorkspaceRepo::new(db.clone())
            .insert(&workspace)
            .expect("插入工作区");
        let session = Session::new(&workspace.id, "claude-code", "苹果派会话");
        SessionRepo::new(db.clone())
            .insert(&session)
            .expect("插入会话");
        let mut first = Message::new(
            session.id.clone(),
            MessageRole::User,
            "请帮我写下 apple pie 的做法",
        );
        first.created_at = 1_000;
        let mut second = Message::new(
            session.id.clone(),
            MessageRole::Assistant,
            "apple pie 需要苹果、面粉和黄油。",
        );
        second.created_at = 2_000;
        let repo = MessageRepo::new(db);
        repo.insert_many(&[first.clone(), second.clone()])
            .expect("插入消息");
        (workspace.id, session.id, second.id)
    }

    #[test]
    fn snippet_splitting_marks_highlight_segments() {
        assert_eq!(
            split_snippet("…一下«会话»记录…"),
            vec![
                SnippetSegment::Plain("…一下".to_string()),
                SnippetSegment::Highlight("会话".to_string()),
                SnippetSegment::Plain("记录…".to_string()),
            ]
        );
        assert_eq!(
            split_snippet("«apple» pie 和 «苹果»"),
            vec![
                SnippetSegment::Highlight("apple".to_string()),
                SnippetSegment::Plain(" pie 和 ".to_string()),
                SnippetSegment::Highlight("苹果".to_string()),
            ]
        );
        assert_eq!(
            split_snippet("没有标记的摘要"),
            vec![SnippetSegment::Plain("没有标记的摘要".to_string())]
        );
        assert!(split_snippet("").is_empty());
    }

    #[test]
    fn snippet_splitting_keeps_unmatched_markers_literal() {
        assert_eq!(
            split_snippet("开头 «没有结束"),
            vec![SnippetSegment::Plain("开头 «没有结束".to_string())]
        );
        assert_eq!(
            split_snippet("«命中» 后面落单 »"),
            vec![
                SnippetSegment::Highlight("命中".to_string()),
                SnippetSegment::Plain(" 后面落单 »".to_string()),
            ]
        );
        assert_eq!(
            split_snippet("空高亮 «» 跳过"),
            vec![SnippetSegment::Plain("空高亮  跳过".to_string())]
        );
    }

    #[test]
    fn query_trimming_and_search_threshold() {
        assert_eq!(trimmed_query("  apple pie \t"), "apple pie");
        assert_eq!(trimmed_query("   "), "");
        assert!(query_is_searchable("苹果"));
        assert!(query_is_searchable("  ab  "));
        assert!(query_is_searchable("a b"));
        assert!(!query_is_searchable(""));
        assert!(!query_is_searchable("   "));
        assert!(!query_is_searchable("a"));
        assert!(!query_is_searchable(" 苹 "));
        assert_eq!(MIN_QUERY_CHARS, 2);
    }

    #[test]
    fn hits_group_by_session_preserving_first_seen_order() {
        let hits = vec![
            hit("s1", "会话一", "m1", HitRole::User),
            hit("s2", "会话二", "m2", HitRole::Assistant),
            hit("s1", "会话一", "m3", HitRole::Tool),
        ];
        let groups = group_hits(hits);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].session_id, "s1");
        assert_eq!(groups[0].session_title, "会话一");
        assert_eq!(groups[0].hits.len(), 2);
        assert_eq!(groups[0].hits[0].message_id, "m1");
        assert_eq!(groups[0].hits[1].message_id, "m3");
        assert_eq!(groups[1].session_id, "s2");
        assert_eq!(groups[1].hits.len(), 1);
        assert_eq!(hit_count(&groups), 3);
        assert_eq!(
            hit_at(&groups, 0).map(|h| h.message_id.as_str()),
            Some("m1")
        );
        assert_eq!(
            hit_at(&groups, 1).map(|h| h.message_id.as_str()),
            Some("m3")
        );
        assert_eq!(
            hit_at(&groups, 2).map(|h| h.message_id.as_str()),
            Some("m2")
        );
        assert!(hit_at(&groups, 3).is_none());
    }

    #[test]
    fn selection_steps_wrap_and_clamps_over_flattened_hits() {
        assert_eq!(step_selection(0, 1, 3), 1);
        assert_eq!(step_selection(2, 1, 3), 0);
        assert_eq!(step_selection(0, -1, 3), 2);
        assert_eq!(step_selection(0, 1, 0), 0);
        assert_eq!(clamp_selection(5, 2), Some(1));
        assert_eq!(clamp_selection(usize::MAX, 1), Some(0));
        assert_eq!(clamp_selection(0, 0), None);
    }

    #[test]
    fn rendered_row_index_accounts_for_group_headers() {
        let hits = vec![
            hit("s1", "会话一", "m1", HitRole::User),
            hit("s1", "会话一", "m2", HitRole::Assistant),
            hit("s2", "会话二", "m3", HitRole::User),
        ];
        let groups = group_hits(hits);
        // 行布局：组标题 / m1 / m2 / 组标题 / m3
        assert_eq!(rendered_row_index(&groups, 0), 1);
        assert_eq!(rendered_row_index(&groups, 1), 2);
        assert_eq!(rendered_row_index(&groups, 2), 4);
        assert_eq!(rendered_row_index(&groups, 5), 4);
        assert_eq!(rendered_row_index(&[], 0), 0);
    }

    #[test]
    fn role_labels_are_chinese_and_stable() {
        assert_eq!(HitRole::User.label(), "用户");
        assert_eq!(HitRole::Assistant.label(), "助手");
        assert_eq!(HitRole::System.label(), "系统");
        assert_eq!(HitRole::Tool.label(), "工具");
        assert_eq!(HitRole::Unknown.label(), "消息");
        assert_eq!(HitRole::from_message_role(MessageRole::Tool), HitRole::Tool);
    }

    #[test]
    fn run_search_returns_real_fts_hits_with_roles() {
        let dir = tempfile::tempdir().expect("临时目录");
        let config_root = dir.path().join("config");
        let (workspace_id, session_id, second_message_id) = seed_search_db(&config_root);
        assert!(!workspace_id.is_empty());

        let db_path = config_root.join("workbench").join("workbench.db");
        let hits = run_search(&db_path, "  apple pie  ").expect("真实 FTS 检索");
        assert_eq!(hits.len(), 2, "两条消息都应命中 apple pie");
        assert!(hits.iter().all(|hit| hit.session_id == session_id));
        assert!(hits.iter().all(|hit| hit.session_title == "苹果派会话"));
        assert!(hits
            .iter()
            .any(|hit| hit.message_id == second_message_id && hit.role == HitRole::Assistant));
        assert!(hits.iter().any(|hit| hit.role == HitRole::User));
        assert!(
            hits.iter().any(|hit| hit.snippet.contains('«')),
            "FTS 摘要必须带高亮标记"
        );

        // 空 / 过短查询不查库；不存在的库给出明确错误而不是伪造结果。
        assert!(run_search(&db_path, " ").expect("空查询").is_empty());
        assert!(run_search(&config_root.join("missing.db"), "apple").is_err());
    }

    #[test]
    fn search_result_limit_is_bounded() {
        const { assert!(SEARCH_RESULT_LIMIT > 0) };
        const { assert!(SEARCH_RESULT_LIMIT <= 200) };
    }

    struct DialogHarness {
        dialog: Entity<SearchDialog>,
    }

    impl Render for DialogHarness {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().relative().child(self.dialog.clone())
        }
    }

    #[gpui_kit::test]
    fn dialog_opens_filters_selects_opens_hit_and_closes(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let config_root = dir.path().join("config");
        let (_workspace_id, _session_id, second_message_id) = seed_search_db(&config_root);
        let mut config = AppConfig::default();
        config.appearance.reduce_motion = true;
        let store = ConfigStore::new(&config_root);
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(store, config)));

        let opened: Rc<RefCell<Vec<MessageHit>>> = Rc::new(RefCell::new(Vec::new()));
        let dismissed = Rc::new(std::cell::Cell::new(0usize));
        let opened_handler = opened.clone();
        let dismissed_handler = dismissed.clone();
        let on_open: SearchOpenHandler = Rc::new(move |hit, _window, _cx| {
            opened_handler.borrow_mut().push(hit);
        });
        let on_dismissed: super::SearchDismissed = Rc::new(move |_window, _cx| {
            dismissed_handler.set(dismissed_handler.get() + 1);
        });

        let (harness, cx) = cx.add_window_view(move |window, cx| {
            let dialog =
                cx.new(|cx| SearchDialog::new(app_state, on_open, on_dismissed, window, cx));
            DialogHarness { dialog }
        });
        cx.simulate_resize(size(px(900.), px(700.)));
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(cx.debug_bounds("search-dialog-panel").is_none());

        cx.update(|window, cx| {
            harness.update(cx, |harness, cx| {
                let dialog = harness.dialog.clone();
                dialog.update(cx, |dialog, cx| dialog.open(window, cx));
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(harness.read_with(cx, |harness, cx| { harness.dialog.read(cx).is_visible() }));
        assert!(cx.debug_bounds("search-dialog-panel").is_some());
        assert!(matches!(
            harness.read_with(cx, |harness, cx| harness.dialog.read(cx).status().clone()),
            SearchStatus::Idle
        ));

        // 输入查询：去抖后后台 FTS 返回真实命中。
        cx.simulate_input("apple pie");
        settle_search(cx);
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let (status, hits, highlighted) = harness.read_with(cx, |harness, cx| {
            let dialog = harness.dialog.read(cx);
            (
                dialog.status().clone(),
                hit_count(dialog.groups()),
                dialog.highlighted(),
            )
        });
        let query_text =
            harness.read_with(cx, |harness, cx| harness.dialog.read(cx).query_text(cx));
        assert!(
            matches!(&status, SearchStatus::Results),
            "status={status:?} query={query_text:?}"
        );
        assert_eq!(hits, 2);
        assert_eq!(highlighted, 0);
        assert!(cx.debug_bounds("search-dialog-hit-0").is_some());
        assert!(cx.debug_bounds("search-dialog-hit-1").is_some());

        // ↓ 选到第二条，Enter 打开它。
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        assert_eq!(
            harness.read_with(cx, |harness, cx| harness.dialog.read(cx).highlighted()),
            1
        );
        cx.simulate_keystrokes("up");
        cx.run_until_parked();
        assert_eq!(
            harness.read_with(cx, |harness, cx| harness.dialog.read(cx).highlighted()),
            0
        );
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(opened.borrow().len(), 1);
        assert_eq!(opened.borrow()[0].message_id, second_message_id);
        assert!(!harness.read_with(cx, |harness, cx| { harness.dialog.read(cx).is_visible() }));

        // 再打开、输入、鼠标点击第二条命中同样能打开它。
        cx.update(|window, cx| {
            harness.update(cx, |harness, cx| {
                let dialog = harness.dialog.clone();
                dialog.update(cx, |dialog, cx| dialog.open(window, cx));
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.simulate_input("apple pie");
        settle_search(cx);
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let second_bounds = cx
            .debug_bounds("search-dialog-hit-1")
            .expect("第二条命中应有布局边界");
        cx.simulate_click(second_bounds.center(), Modifiers::default());
        cx.run_until_parked();
        assert_eq!(opened.borrow().len(), 2);
        assert_eq!(opened.borrow()[1].message_id, second_message_id);
        assert!(!harness.read_with(cx, |harness, cx| { harness.dialog.read(cx).is_visible() }));

        // 再打开、输入无结果查询、Esc 关闭并触发焦点归还回调。
        cx.update(|window, cx| {
            harness.update(cx, |harness, cx| {
                let dialog = harness.dialog.clone();
                dialog.update(cx, |dialog, cx| dialog.open(window, cx));
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.simulate_input("不存在的关键词zzzz");
        settle_search(cx);
        assert!(matches!(
            harness.read_with(cx, |harness, cx| harness.dialog.read(cx).status().clone()),
            SearchStatus::NoResults
        ));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!harness.read_with(cx, |harness, cx| { harness.dialog.read(cx).is_visible() }));
        assert_eq!(dismissed.get(), 1);
    }
}
