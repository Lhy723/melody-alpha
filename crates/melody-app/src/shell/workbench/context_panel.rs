//! 右栏上下文面板：`文件 | 代码 | Git | 产物 | 看板 | 终端` 六个紧凑分页 + Worktree 区块。
//!
//! 纯原生 GPUI：只用主题语义色与单色矢量图标。数据全部通过引擎的异步
//! `WorkspaceCmd` / `GitCmd`、工作台内存态（会话 / 终端）与后台线程里的真实
//! 工作区扫描得到，UI 线程只做状态归并与渲染；耗时 IO 在后台执行器 /
//! `melody-engine` 的 `spawn_blocking` 里跑。

use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
};

use agents_db::SessionStatus;
use gpui::{StyledText, TextRun};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenuItem},
    v_flex, ActiveTheme as _, Disableable as _, Icon, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_engine::{
    DirEntryView, EngineCmd, FsOutcome, GitBranchView, GitCmd, GitFileView, GitOutcome,
    GitStatusView, GitWorktreeView, WorkspaceCmd,
};

use super::store::WorkspaceNode;
use super::view::{icon_action, probe_dynamic, WorkbenchView};
use crate::plugins::renderer::{palette_from_app, TokenPalette};
use crate::plugins::widgets::code_view::{
    highlight_line, keyword_set, token_color, HighlightState,
};
use crate::plugins::widgets::mono_font;
use crate::shell::pages::{
    format_bytes, scan_workspace_artifacts, session_status_label, ArtifactEntry,
    ARTIFACTS_MAX_ENTRIES, SESSION_BOARD_MAX_ENTRIES,
};

/// 右栏顶条高度。
const PANEL_TABS_HEIGHT: f32 = 32.0;
/// 文件树行高。
const ROW_HEIGHT: f32 = 24.0;
/// 代码预览最多渲染的行数（更大的文件按行截断，避免一帧建上万行）。
const MAX_PREVIEW_LINES: usize = 2000;

/// 面板分页。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ContextTab {
    /// 工作区文件树。
    Files,
    /// 打开的代码文件。
    Code,
    /// Git 状态 / 提交 / Worktree。
    Git,
    /// 最近修改的工作区文件（真实扫描）。
    Artifacts,
    /// 会话看板：实时状态 + 快速切换。
    Board,
    /// 终端列表：切换 / 新建 / 展开底部抽屉。
    Terminal,
}

impl ContextTab {
    fn label(self) -> &'static str {
        match self {
            Self::Files => "文件",
            Self::Code => "代码",
            Self::Git => "Git",
            Self::Artifacts => "产物",
            Self::Board => "看板",
            Self::Terminal => "终端",
        }
    }

    /// 稳定的探针 / 动画 id 片段。
    fn key(self) -> &'static str {
        match self {
            Self::Files => "files",
            Self::Code => "code",
            Self::Git => "git",
            Self::Artifacts => "artifacts",
            Self::Board => "board",
            Self::Terminal => "terminal",
        }
    }

    const ALL: [Self; 6] = [
        Self::Files,
        Self::Code,
        Self::Git,
        Self::Artifacts,
        Self::Board,
        Self::Terminal,
    ];
}

/// 一个打开的文件标签。
#[derive(Clone, Debug)]
pub(super) struct OpenFileTab {
    /// 绝对路径。
    pub path: PathBuf,
    /// 工作区相对路径（标签文案）。
    pub relative: String,
}

/// 当前展示的文件正文。
#[derive(Clone, Debug)]
pub(super) struct OpenDoc {
    /// 绝对路径。
    pub path: PathBuf,
    /// 正文。
    pub content: String,
    /// 是否可编辑。
    pub editable: bool,
    /// 是否被截断（只读）。
    pub truncated: bool,
}

/// 某个标签未保存的编辑缓冲。
#[derive(Clone, Debug)]
pub(super) struct DirtyBuffer {
    /// 未保存正文。
    pub content: String,
    /// 是否可编辑。
    pub editable: bool,
    /// 是否被截断（只读）。
    pub truncated: bool,
}

/// 按 `(工作区根, 文件绝对路径)` 保存未保存编辑。
///
/// 键带上工作区根：切换工作区时缓冲不被清空，切回后重新打开同一文件
/// 直接恢复未保存内容，而不是被磁盘内容覆盖。
#[derive(Default)]
pub(super) struct DirtyBufferStore {
    entries: HashMap<(PathBuf, PathBuf), DirtyBuffer>,
}

impl DirtyBufferStore {
    fn put(&mut self, root: &Path, path: &Path, buffer: DirtyBuffer) {
        self.entries
            .insert((root.to_path_buf(), path.to_path_buf()), buffer);
    }

    fn get(&self, root: &Path, path: &Path) -> Option<&DirtyBuffer> {
        self.entries.get(&(root.to_path_buf(), path.to_path_buf()))
    }

    fn contains(&self, root: &Path, path: &Path) -> bool {
        self.get(root, path).is_some()
    }

    fn remove(&mut self, root: &Path, path: &Path) -> Option<DirtyBuffer> {
        self.entries
            .remove(&(root.to_path_buf(), path.to_path_buf()))
    }

    /// 删除任意工作区下指向同一文件的缓冲（保存完成时用，避免切工作区竞态）。
    fn remove_matching_path(&mut self, path: &Path) {
        self.entries.retain(|(_, buffered), _| buffered != path);
    }
}

/// 换工作区重置前，把当前脏编辑写入缓冲。
///
/// 独立成函数，保证 `reset` 的唯一入口无法绕过留存逻辑。
fn stash_for_reset(
    buffers: &mut DirtyBufferStore,
    dirty: bool,
    old_root: Option<&Path>,
    doc: Option<&OpenDoc>,
    active: Option<&str>,
) {
    let (true, Some(content), Some(old_root), Some(doc)) = (dirty, active, old_root, doc) else {
        return;
    };
    buffers.put(
        old_root,
        &doc.path,
        DirtyBuffer {
            content: content.to_string(),
            editable: doc.editable,
            truncated: doc.truncated,
        },
    );
}

/// 合并磁盘读回结果与未保存缓冲：有缓冲时缓冲优先（`true` 表示恢复的是脏内容）。
fn reconcile_opened_file(
    buffers: &DirtyBufferStore,
    root: &Path,
    path: &Path,
    content: String,
    editable: bool,
    truncated: bool,
) -> (OpenDoc, bool) {
    match buffers.get(root, path) {
        Some(buffer) => (
            OpenDoc {
                path: path.to_path_buf(),
                content: buffer.content.clone(),
                editable: buffer.editable,
                truncated: buffer.truncated,
            },
            true,
        ),
        None => (
            OpenDoc {
                path: path.to_path_buf(),
                content,
                editable,
                truncated,
            },
            false,
        ),
    }
}

/// 单文件 diff 预览。
#[derive(Clone, Debug)]
pub(super) struct DiffPreview {
    /// 仓库相对路径。
    pub path: String,
    /// 暂存区 diff。
    pub staged: bool,
    /// unified diff 文本。
    pub text: String,
}

/// 需要二次确认的破坏性操作。
#[derive(Clone, Debug)]
pub(super) enum ConfirmAction {
    /// 删除文件/目录。
    Delete(PathBuf),
    /// 丢弃工作区改动。
    Discard(String),
    /// 删除 Worktree。
    RemoveWorktree(String),
    /// 关闭有未保存修改的标签。
    CloseTab(PathBuf),
}

/// 右栏面板状态。
pub(super) struct ContextPanel {
    /// 当前分页。
    pub tab: ContextTab,
    /// 文件过滤。
    pub filter: Entity<InputState>,
    /// 新建 / 重命名共用的行内输入。
    pub name_input: Entity<InputState>,
    /// 行内输入当前用途。
    pub name_mode: Option<NameMode>,
    /// 已加载的目录内容（key = 目录绝对路径）。
    pub nodes: HashMap<String, Vec<DirEntryView>>,
    /// 已展开的目录。
    pub expanded: BTreeSet<String>,
    /// 面板对应的仓库 / 工作区根（变化时整块重置）。
    pub root: Option<PathBuf>,
    /// 当前打开的文档。
    pub doc: Option<OpenDoc>,
    /// 文件标签条。
    pub tabs: Vec<OpenFileTab>,
    /// 当前标签下标。
    pub active_tab: usize,
    /// 轻量编辑模式（Textarea）。
    pub editing: bool,
    /// 编辑用多行输入。
    pub editor: Entity<TextareaState>,
    /// 编辑内容是否偏离磁盘内容。
    pub dirty: bool,
    /// 各标签未保存的编辑缓冲（跨标签、跨工作区保留）。
    pub dirty_buffers: DirtyBufferStore,
    /// Git 状态快照。
    pub git: Option<GitStatusView>,
    /// Git 仓库根（面板根）。
    pub git_root: Option<String>,
    /// 分支列表。
    pub branches: Vec<GitBranchView>,
    /// Worktree 列表。
    pub worktrees: Vec<GitWorktreeView>,
    /// Worktree 区块是否展开。
    pub worktrees_open: bool,
    /// 提交说明。
    pub commit_input: Entity<InputState>,
    /// 新建分支输入。
    pub branch_input: Entity<InputState>,
    /// 新建分支行是否展开。
    pub branch_form: bool,
    /// Worktree 新建表单：分支名。
    pub worktree_branch: Entity<InputState>,
    /// Worktree 新建表单：目标路径。
    pub worktree_path: Entity<InputState>,
    /// Worktree 新建表单是否展开。
    pub worktree_form: bool,
    /// diff 预览。
    pub diff: Option<DiffPreview>,
    /// 面板内错误提示（操作失败、路径越界等）。
    pub error: Option<String>,
    /// 新建 Worktree 成功后要在该目录开会话。
    pub pending_worktree_session: Option<PathBuf>,
    /// 待发给引擎的命令。
    pub outbox: Vec<EngineCmd>,
    /// 待同步进编辑器的文档路径。
    pub editor_target: Option<PathBuf>,
    /// 破坏性操作确认。
    pub confirm: Option<ConfirmAction>,
    /// 面板是否已完成首次加载。
    pub initialized: bool,
    /// 行内输入回车提交（渲染拿到窗口后再真正执行）。
    pub pending_name_commit: bool,
    /// 提交说明回车提交。
    pub pending_git_commit: bool,
    /// 「产物」页最近一次真实扫描到的文件（按修改时间倒序）。
    pub artifacts: Vec<ArtifactEntry>,
    /// 产物扫描对应的根 / 正在扫描中的根（按它去重与丢弃过期结果）。
    pub artifacts_root: Option<PathBuf>,
    /// 产物扫描代次：手动刷新时旧结果即使根相同也丢弃。
    pub artifacts_seq: u64,
    /// 产物扫描是否在后台进行。
    pub artifacts_loading: bool,
    /// 产物扫描是否被上限截断。
    pub artifacts_truncated: bool,
    /// 产物扫描失败原因。
    pub artifacts_error: Option<String>,
    /// 分页切换代次：换页时给分页指示条与内容区换动画 id（有限入场，不重播）。
    pub tab_seq: u64,
    /// 输入实体订阅（保活，输入时触发重绘）。
    pub _subscriptions: Vec<Subscription>,
}

/// 行内输入的用途。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum NameMode {
    /// 在根下新建文件。
    NewFile,
    /// 在根下新建目录。
    NewDir,
    /// 重命名某个条目。
    Rename(PathBuf),
}

impl ContextPanel {
    /// 构造面板与全部输入实体。
    pub fn new(window: &mut Window, cx: &mut Context<WorkbenchView>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("过滤文件"));
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder("名称"));
        let commit_input = cx.new(|cx| InputState::new(window, cx).placeholder("提交说明"));
        let branch_input = cx.new(|cx| InputState::new(window, cx).placeholder("新分支名"));
        let worktree_branch =
            cx.new(|cx| InputState::new(window, cx).placeholder("分支名（不存在则新建）"));
        let worktree_path = cx.new(|cx| InputState::new(window, cx).placeholder("目标绝对路径"));
        let editor = cx.new(|cx| TextareaState::new(window, cx));
        let mut subscriptions = Vec::new();
        let notify_change = |subscriptions: &mut Vec<Subscription>,
                             cx: &mut Context<WorkbenchView>,
                             input: &Entity<InputState>| {
            subscriptions.push(cx.subscribe(input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }));
        };
        notify_change(&mut subscriptions, cx, &filter);
        notify_change(&mut subscriptions, cx, &branch_input);
        notify_change(&mut subscriptions, cx, &worktree_branch);
        notify_change(&mut subscriptions, cx, &worktree_path);
        subscriptions.push(
            cx.subscribe(&name_input, |this, _, event: &InputEvent, cx| {
                match event {
                    InputEvent::PressEnter { shift: false, .. } => {
                        this.context_panel.pending_name_commit = true
                    }
                    InputEvent::Change => {}
                    _ => {}
                }
                cx.notify();
            }),
        );
        subscriptions.push(
            cx.subscribe(&commit_input, |this, _, event: &InputEvent, cx| {
                match event {
                    InputEvent::PressEnter { shift: false, .. } => {
                        this.context_panel.pending_git_commit = true
                    }
                    InputEvent::Change => {}
                    _ => {}
                }
                cx.notify();
            }),
        );
        let editor_subscription = cx.subscribe(&editor, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                if this.context_panel.editing {
                    this.context_panel.dirty = true;
                }
                cx.notify();
            }
        });
        subscriptions.push(editor_subscription);
        Self {
            tab: ContextTab::Files,
            filter,
            name_input,
            name_mode: None,
            nodes: HashMap::new(),
            expanded: BTreeSet::new(),
            root: None,
            doc: None,
            tabs: Vec::new(),
            active_tab: 0,
            editing: false,
            editor,
            dirty: false,
            dirty_buffers: DirtyBufferStore::default(),
            git: None,
            git_root: None,
            branches: Vec::new(),
            worktrees: Vec::new(),
            worktrees_open: false,
            commit_input,
            branch_input,
            branch_form: false,
            worktree_branch,
            worktree_path,
            worktree_form: false,
            diff: None,
            error: None,
            pending_worktree_session: None,
            outbox: Vec::new(),
            editor_target: None,
            confirm: None,
            initialized: false,
            pending_name_commit: false,
            pending_git_commit: false,
            artifacts: Vec::new(),
            artifacts_root: None,
            artifacts_seq: 0,
            artifacts_loading: false,
            artifacts_truncated: false,
            artifacts_error: None,
            tab_seq: 0,
            _subscriptions: subscriptions,
        }
    }

    /// 换工作区时清空当前文档/树/Git 缓存；未保存编辑先经 `stash_for_reset`
    /// 留在 `dirty_buffers`，切回该工作区重新打开同一文件时恢复。
    fn reset(&mut self, root: &Path, active: Option<&str>) {
        stash_for_reset(
            &mut self.dirty_buffers,
            self.dirty,
            self.root.as_deref(),
            self.doc.as_ref(),
            active,
        );
        self.nodes.clear();
        self.expanded.clear();
        self.doc = None;
        self.tabs.clear();
        self.active_tab = 0;
        self.editing = false;
        self.dirty = false;
        self.git = None;
        self.branches.clear();
        self.worktrees.clear();
        self.diff = None;
        self.error = None;
        self.confirm = None;
        self.editor_target = None;
        self.git_root = None;
        self.initialized = false;
        self.artifacts.clear();
        self.artifacts_root = None;
        self.artifacts_seq = self.artifacts_seq.wrapping_add(1);
        self.artifacts_loading = false;
        self.artifacts_truncated = false;
        self.artifacts_error = None;
        self.root = Some(root.to_path_buf());
    }
}

/// 面板根：当前会话工作区目录。
fn panel_root(view: &WorkbenchView) -> Option<PathBuf> {
    view.workspace_cwd()
}

/// 目录是否值得进树（与引擎的 `list_dir` 跳过集保持一致）。
fn visible_entry(entry: &DirEntryView) -> bool {
    !matches!(entry.name.as_str(), ".git" | "node_modules" | "target")
}

/// 相对路径文案。
fn relative_label(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string())
        })
}

/// Git 状态字母配色（只用语义色：冲突=警告，新增=成功，删除=危险）。
fn git_status_color(status: char, palette: &TokenPalette) -> Hsla {
    match status {
        'A' | '?' => palette.success,
        'D' => palette.danger,
        'U' => palette.warning,
        _ => palette.accent,
    }
}

/// 从文件名猜一个 `code_view` 关键词族。
fn language_for(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?;
    Some(match ext {
        "rs" => "rust",
        "ts" | "tsx" => "typescript",
        "js" | "jsx" => "javascript",
        "py" => "python",
        "toml" => "toml",
        "json" => "json",
        "md" => "markdown",
        "sh" | "zsh" | "bash" => "shell",
        _ => return None,
    })
}

/// 「产物」页的一行展示数据：文件名 + 所在目录。
#[derive(Clone, Debug, PartialEq, Eq)]
struct ArtifactRow {
    relative: String,
    name: String,
    folder: Option<String>,
    size_bytes: u64,
}

/// 把扫描结果拆成文件行（顺序沿用扫描结果：最近修改在前）。
fn artifact_rows(entries: &[ArtifactEntry]) -> Vec<ArtifactRow> {
    entries
        .iter()
        .map(|entry| {
            let relative = entry.relative_path.replace('\\', "/");
            let (folder, name) = match relative.rsplit_once('/') {
                Some((folder, name)) if !folder.is_empty() => {
                    (Some(folder.to_string()), name.to_string())
                }
                _ => (None, relative.clone()),
            };
            ArtifactRow {
                relative,
                name,
                folder,
                size_bytes: entry.size_bytes,
            }
        })
        .collect()
}

/// 「看板」页的一行：跨工作区的真实会话 + 实时状态。
#[derive(Clone, Debug, PartialEq, Eq)]
struct BoardRow {
    workspace_id: String,
    workspace_name: String,
    session_id: String,
    title: String,
    status: SessionStatus,
    active: bool,
}

/// 把工作区树与实时状态拍平成看板行：按最后活动倒序，排除委托子会话，截断到 `cap`。
fn collect_board_rows(
    nodes: &[WorkspaceNode],
    statuses: &HashMap<String, SessionStatus>,
    active_session: Option<&str>,
    cap: usize,
) -> Vec<BoardRow> {
    let mut rows: Vec<(i64, BoardRow)> = nodes
        .iter()
        .flat_map(|node| {
            node.sessions
                .iter()
                .filter(|session| session.parent_session_id.is_none())
                .map(|session| {
                    let title = session.title.trim();
                    (
                        session.updated_at,
                        BoardRow {
                            workspace_id: node.workspace.id.clone(),
                            workspace_name: node.workspace.name.clone(),
                            session_id: session.id.clone(),
                            title: if title.is_empty() {
                                "未命名会话".to_string()
                            } else {
                                title.to_string()
                            },
                            status: statuses.get(&session.id).copied().unwrap_or(session.status),
                            active: active_session == Some(session.id.as_str()),
                        },
                    )
                })
        })
        .collect();
    rows.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| right.1.session_id.cmp(&left.1.session_id))
    });
    rows.truncate(cap);
    rows.into_iter().map(|(_, row)| row).collect()
}

/// 会话状态色（与侧栏圆点同一套语义色）。
fn session_status_color(status: SessionStatus, palette: &TokenPalette) -> Hsla {
    match status {
        SessionStatus::Idle => palette.muted,
        SessionStatus::Running => palette.accent,
        SessionStatus::WaitingApproval => palette.warning,
        SessionStatus::Error => palette.danger,
    }
}

/// 终端运行态文案。
fn terminal_state_label(running: bool) -> &'static str {
    if running {
        "运行中"
    } else {
        "已退出"
    }
}

impl WorkbenchView {
    /// 面板是否展开。
    pub(super) fn context_panel_open(&self) -> bool {
        self.context_panel_open
    }

    /// `⌘⌥B` / 顶栏按钮：展开 / 收起右栏，并持久化。
    pub(crate) fn toggle_context_panel(&mut self, cx: &mut Context<Self>) {
        let next = !self.context_panel_open;
        self.context_panel_open = next;
        self.app_state.update(cx, |state, cx| {
            let mut settings = state.workbench().clone();
            settings.context_panel_open = next;
            state.set_workbench(settings, cx);
        });
        if next {
            self.ensure_context_panel_loaded(cx);
        }
        cx.notify();
    }

    /// 打开某一页（文件树 / 代码 / Git / 产物 / 看板 / 终端），展开面板并按需加载。
    pub(super) fn open_context_tab(&mut self, tab: ContextTab, cx: &mut Context<Self>) {
        self.apply_context_tab(tab);
        if !self.context_panel_open {
            self.context_panel_open = true;
            self.app_state.update(cx, |state, cx| {
                let mut settings = state.workbench().clone();
                settings.context_panel_open = true;
                state.set_workbench(settings, cx);
            });
        }
        self.ensure_context_panel_loaded(cx);
        cx.notify();
    }

    /// 点选分页：切页时推进动画代次，进入「产物」页按需触发真实扫描。
    fn switch_context_tab(&mut self, tab: ContextTab, cx: &mut Context<Self>) {
        self.apply_context_tab(tab);
        cx.notify();
    }

    /// 记下当前分页；换页才推进动画代次，并让「产物」页按需扫描。
    fn apply_context_tab(&mut self, tab: ContextTab) {
        if self.context_panel.tab != tab {
            self.context_panel.tab = tab;
            self.context_panel.tab_seq = self.context_panel.tab_seq.wrapping_add(1);
        }
    }

    /// 「产物」页：按工作区根去重，后台扫描当前工作区最近修改的文件。
    fn ensure_artifacts_loaded(&mut self, cx: &mut Context<Self>) {
        let Some(root) = panel_root(self) else {
            return;
        };
        if self.context_panel.artifacts_root.as_deref() == Some(root.as_path()) {
            return;
        }
        self.scan_artifacts(cx);
    }

    /// 后台扫描当前工作区最近修改的文件；结果到达时校验根未切换，过期结果直接丢弃。
    fn scan_artifacts(&mut self, cx: &mut Context<Self>) {
        let Some(root) = panel_root(self) else {
            return;
        };
        self.context_panel.artifacts_root = Some(root.clone());
        self.context_panel.artifacts_seq = self.context_panel.artifacts_seq.wrapping_add(1);
        let seq = self.context_panel.artifacts_seq;
        self.context_panel.artifacts.clear();
        self.context_panel.artifacts_loading = true;
        self.context_panel.artifacts_truncated = false;
        self.context_panel.artifacts_error = None;
        cx.spawn(async move |this, cx| {
            let scan_root = root.clone();
            let result = cx
                .background_executor()
                .spawn(async move { scan_workspace_artifacts(&scan_root, ARTIFACTS_MAX_ENTRIES) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.context_panel.artifacts_root.as_deref() != Some(root.as_path())
                    || view.context_panel.artifacts_seq != seq
                {
                    return;
                }
                view.context_panel.artifacts_loading = false;
                match result {
                    Ok((entries, truncated)) => {
                        view.context_panel.artifacts = entries;
                        view.context_panel.artifacts_truncated = truncated;
                        view.context_panel.artifacts_error = None;
                    }
                    Err(error) => {
                        view.context_panel.artifacts.clear();
                        view.context_panel.artifacts_truncated = false;
                        view.context_panel.artifacts_error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// 首次展开 / 换工作区：列根目录、拉 Git 状态、分支与 Worktree。
    pub(super) fn ensure_context_panel_loaded(&mut self, cx: &mut Context<Self>) {
        let Some(root) = panel_root(self) else {
            return;
        };
        if self.context_panel.root.as_deref() != Some(root.as_path()) {
            self.reset_context_panel(&root, cx);
        }
        if self.context_panel.initialized {
            return;
        }
        self.context_panel.initialized = true;
        let root_string = root.to_string_lossy().into_owned();
        if root.join(".git").exists() {
            self.send_panel_cmd(EngineCmd::Git(GitCmd::Status { root: root.clone() }));
            self.send_panel_cmd(EngineCmd::Git(GitCmd::ListBranches { root: root.clone() }));
            self.send_panel_cmd(EngineCmd::Git(GitCmd::ListWorktrees { root: root.clone() }));
        }
        self.context_panel.nodes.remove(&root_string);
        self.send_panel_cmd(EngineCmd::Workspace(WorkspaceCmd::ListDir {
            root: root.clone(),
            path: String::new(),
        }));
        let _ = cx;
    }

    /// 入队一条命令；真正的发送在渲染末统一完成。
    fn send_panel_cmd(&mut self, cmd: EngineCmd) {
        self.context_panel.outbox.push(cmd);
    }

    /// 渲染后把面板积压的命令交给引擎。
    fn drain_panel_commands(&mut self) {
        if self.context_panel.outbox.is_empty() {
            return;
        }
        let commands = std::mem::take(&mut self.context_panel.outbox);
        if let Some(handle) = self.engine.borrow_mut().as_mut() {
            for command in commands {
                handle.send(command);
            }
        }
    }

    /// 文件 / Git 操作失败：停在这一页，显示原因，不清空已有数据。
    pub(super) fn apply_workspace_error(&mut self, action: &str, message: &str) {
        self.context_panel.error = Some(format!("{action}：{message}"));
    }

    /// 文件操作结果归并。
    pub(super) fn apply_fs_outcome(&mut self, outcome: FsOutcome, cx: &mut Context<Self>) {
        match outcome {
            FsOutcome::DirListed { path, entries } => {
                self.context_panel
                    .nodes
                    .insert(path, entries.into_iter().filter(visible_entry).collect());
            }
            FsOutcome::FileOpened {
                path,
                content,
                editable,
                truncated,
                ..
            } => {
                let path = PathBuf::from(path);
                self.stash_active_buffer(cx);
                let relative = self
                    .context_panel
                    .root
                    .as_deref()
                    .map(|root| relative_label(root, &path))
                    .unwrap_or_else(|| path.display().to_string());
                if !self.context_panel.tabs.iter().any(|tab| tab.path == path) {
                    self.context_panel.tabs.push(OpenFileTab {
                        path: path.clone(),
                        relative,
                    });
                }
                self.context_panel.active_tab = self
                    .context_panel
                    .tabs
                    .iter()
                    .position(|tab| tab.path == path)
                    .unwrap_or(0);
                let root = self.context_panel.root.clone().unwrap_or_default();
                let (doc, restored) = reconcile_opened_file(
                    &self.context_panel.dirty_buffers,
                    &root,
                    &path,
                    content,
                    editable,
                    truncated,
                );
                self.context_panel.doc = Some(doc);
                self.context_panel.editing = restored;
                self.context_panel.dirty = restored;
                self.context_panel.editor_target = Some(path);
            }
            FsOutcome::FileSaved { path } => {
                let saved = PathBuf::from(&path);
                self.context_panel
                    .dirty_buffers
                    .remove_matching_path(&saved);
                let active = self
                    .context_panel
                    .doc
                    .as_ref()
                    .is_some_and(|doc| doc.path == saved);
                if active {
                    let content = self.context_panel.editor.read(cx).value().to_string();
                    if let Some(doc) = self.context_panel.doc.as_mut() {
                        doc.content = content;
                    }
                    self.context_panel.dirty = false;
                    self.context_panel.editing = false;
                }
            }
            FsOutcome::Created { .. } | FsOutcome::Renamed { .. } | FsOutcome::Deleted { .. } => {
                self.context_panel.name_mode = None;
                self.context_panel.confirm = None;
                self.reload_panel_dirs();
            }
            FsOutcome::Revealed { .. } => {}
        }
        cx.notify();
    }

    /// 刷新已加载的目录（新建 / 删除 / 重命名之后）。
    fn reload_panel_dirs(&mut self) {
        let Some(root) = self.context_panel.root.clone() else {
            return;
        };
        let dirs: Vec<String> = self.context_panel.nodes.keys().cloned().collect();
        for dir in dirs {
            let path = if dir == root.to_string_lossy() {
                String::new()
            } else {
                dir.clone()
            };
            self.context_panel
                .outbox
                .push(EngineCmd::Workspace(WorkspaceCmd::ListDir {
                    root: root.clone(),
                    path,
                }));
        }
        // Git 状态跟着文件操作走；不是仓库时引擎会静默报错，面板只显示提示。
        if self.context_panel.git.is_some() {
            self.context_panel
                .outbox
                .push(EngineCmd::Git(GitCmd::Status { root }));
        }
    }

    /// Git 结果归并。
    pub(super) fn apply_git_outcome(&mut self, outcome: GitOutcome, cx: &mut Context<Self>) {
        match outcome {
            GitOutcome::Status { root, status } => {
                self.context_panel.git_root = Some(root);
                self.context_panel.git = Some(status);
            }
            GitOutcome::Diff {
                path, staged, text, ..
            } => {
                self.context_panel.diff = Some(DiffPreview { path, staged, text });
            }
            GitOutcome::Branches { branches, .. } => {
                self.context_panel.branches = branches;
            }
            GitOutcome::Worktrees { entries, .. } => {
                self.context_panel.worktrees = entries;
                if let Some(path) = self.context_panel.pending_worktree_session.take() {
                    self.open_workspace_session(path, cx);
                }
            }
        }
        self.context_panel.error = None;
        cx.notify();
    }

    /// 在指定目录（通常是新 Worktree）注册工作区并开一个会话。
    pub(super) fn open_workspace_session(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        match store.add_workspace(&path) {
            Ok(workspace) => {
                self.reload(cx);
                self.create_session(&workspace.id, cx);
                self.context_panel_open = false;
                self.app_state.update(cx, |state, cx| {
                    let mut settings = state.workbench().clone();
                    settings.context_panel_open = false;
                    state.set_workbench(settings, cx);
                });
                cx.notify();
            }
            Err(error) => {
                self.context_panel.error = Some(format!("注册工作区失败：{error}"));
            }
        }
    }

    /// 点击文件树 / 工具卡路径：在「代码」页打开。
    pub(super) fn open_file_in_panel(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(root) = panel_root(self) else {
            return;
        };
        self.open_context_tab(ContextTab::Code, cx);
        let path_string = if path.is_absolute() {
            path
        } else {
            root.join(path)
        };
        self.send_panel_cmd(EngineCmd::Workspace(WorkspaceCmd::ReadFile {
            root,
            path: path_string.to_string_lossy().into_owned(),
        }));
        self.context_panel.error = None;
        cx.notify();
    }

    /// 全局 `⌘S`：面板未打开或不在「代码」页时忽略。
    pub(crate) fn save_active_panel_file(&mut self, cx: &mut Context<Self>) {
        if !self.context_panel_open() || self.context_panel.tab != ContextTab::Code {
            return;
        }
        self.save_context_file(cx);
    }

    /// `⌘S`：保存当前文档。
    pub(super) fn save_context_file(&mut self, cx: &mut Context<Self>) {
        let (Some(doc), Some(root)) = (
            self.context_panel.doc.as_ref(),
            self.context_panel.root.clone(),
        ) else {
            return;
        };
        if !doc.editable {
            self.context_panel.error = Some("文件超过 256 KiB，只能预览".to_string());
            cx.notify();
            return;
        }
        let contents = self.context_panel.editor.read(cx).value().to_string();
        self.send_panel_cmd(EngineCmd::Workspace(WorkspaceCmd::WriteFile {
            root,
            path: doc.path.to_string_lossy().into_owned(),
            contents,
        }));
        cx.notify();
    }

    /// 把当前标签的未保存文本存进按 `(工作区根, 路径)` 索引的缓冲。
    fn stash_active_buffer(&mut self, cx: &Context<Self>) {
        let content = self.context_panel.editor.read(cx).value().to_string();
        stash_for_reset(
            &mut self.context_panel.dirty_buffers,
            self.context_panel.dirty,
            self.context_panel.root.as_deref(),
            self.context_panel.doc.as_ref(),
            Some(&content),
        );
    }

    /// 切换工作区：先留存编辑器里的脏文本，再重置面板；任何 reset 都必须走这里。
    pub(super) fn reset_context_panel(&mut self, root: &Path, cx: &Context<Self>) {
        let active = (self.context_panel.dirty && self.context_panel.doc.is_some())
            .then(|| self.context_panel.editor.read(cx).value().to_string());
        self.context_panel.reset(root, active.as_deref());
    }

    /// 切到某个标签：先留存当前未保存文本，再优先恢复目标标签的脏缓冲。
    fn select_context_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.context_panel.tabs.len() || index == self.context_panel.active_tab {
            return;
        }
        self.stash_active_buffer(cx);
        let path = self.context_panel.tabs[index].path.clone();
        self.context_panel.active_tab = index;
        self.activate_tab_path(path, cx);
    }

    /// 打开一个标签的正文：有脏缓冲直接恢复，否则向引擎请求磁盘内容。
    fn activate_tab_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(root) = self.context_panel.root.clone() else {
            return;
        };
        if let Some(buffer) = self.context_panel.dirty_buffers.get(&root, &path).cloned() {
            self.context_panel.doc = Some(OpenDoc {
                path: path.clone(),
                content: buffer.content,
                editable: buffer.editable,
                truncated: buffer.truncated,
            });
            self.context_panel.editing = true;
            self.context_panel.dirty = true;
            self.context_panel.editor_target = Some(path);
            cx.notify();
            return;
        }
        self.context_panel.doc = None;
        self.context_panel.editing = false;
        self.context_panel.dirty = false;
        self.send_panel_cmd(EngineCmd::Workspace(WorkspaceCmd::ReadFile {
            root,
            path: path.to_string_lossy().into_owned(),
        }));
        cx.notify();
    }

    /// 关闭标签：有未保存修改时先走行内二次确认。
    fn request_close_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.context_panel.tabs.get(index).cloned() else {
            return;
        };
        self.stash_active_buffer(cx);
        let Some(root) = self.context_panel.root.clone() else {
            return;
        };
        let dirty = (index == self.context_panel.active_tab && self.context_panel.dirty)
            || self.context_panel.dirty_buffers.contains(&root, &tab.path);
        if dirty {
            self.context_panel.confirm = Some(ConfirmAction::CloseTab(tab.path));
            cx.notify();
            return;
        }
        self.close_context_tab(index, cx);
    }

    /// 真正关闭标签并清掉它的脏缓冲。
    fn close_context_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.context_panel.tabs.get(index).cloned() else {
            return;
        };
        if let Some(root) = self.context_panel.root.clone() {
            self.context_panel.dirty_buffers.remove(&root, &tab.path);
        }
        self.context_panel.tabs.remove(index);
        self.context_panel.confirm = None;
        self.context_panel.doc = None;
        self.context_panel.editing = false;
        self.context_panel.dirty = false;
        self.context_panel.editor_target = None;
        if self.context_panel.tabs.is_empty() {
            self.context_panel.active_tab = 0;
        } else {
            let next = index.min(self.context_panel.tabs.len() - 1);
            self.context_panel.active_tab = next;
            let path = self.context_panel.tabs[next].path.clone();
            self.activate_tab_path(path, cx);
        }
        cx.notify();
    }

    /// 右栏整体：32px 分页条 + 内容区。
    pub(super) fn render_context_panel(
        &mut self,
        weak: &WeakEntity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = palette_from_app(cx);
        let Some(root) = panel_root(self) else {
            return div().into_any_element();
        };
        if self.context_panel.root.as_deref() != Some(root.as_path()) {
            self.reset_context_panel(&root, cx);
            self.context_panel.initialized = false;
            self.ensure_context_panel_loaded(cx);
        }
        self.sync_editor(window, cx);
        if self.context_panel.pending_git_commit {
            self.context_panel.pending_git_commit = false;
            self.commit_git_message(cx);
        }
        if self.context_panel.pending_name_commit {
            self.context_panel.pending_name_commit = false;
            if let Some(mode) = self.context_panel.name_mode.take() {
                self.commit_name_input(&mode, &root, window, cx);
            }
        }
        let width = self.context_panel_width(cx);
        let active_tab = self.context_panel.tab;
        if active_tab == ContextTab::Artifacts {
            self.ensure_artifacts_loaded(cx);
        }
        let motion_enabled = !self.app_state.read(cx).reduce_motion() && self.window_active;
        let tab_seq = self.context_panel.tab_seq;
        let body = match active_tab {
            ContextTab::Files => self.render_files_tab(weak, &root, &palette, cx),
            ContextTab::Code => self.render_code_tab(weak, window, &root, &palette),
            ContextTab::Git => self.render_git_tab(weak, &root, window, &palette, cx),
            ContextTab::Artifacts => self.render_artifacts_tab(weak, &root, &palette),
            ContextTab::Board => self.render_board_tab(weak, &palette),
            ContextTab::Terminal => self.render_terminal_tab(weak, &palette, cx),
        };
        let body_box = div().flex_1().min_h_0().w_full().child(body);
        let body_box = if motion_enabled {
            body_box
                .with_animation(
                    crate::motion::transition_id("wb-context-body", active_tab.key(), tab_seq),
                    Animation::new(crate::motion::DURATION_STANDARD)
                        .with_easing(crate::motion::ease_out),
                    |this, delta| {
                        this.opacity(crate::motion::enter_opacity(delta))
                            .pt(crate::motion::enter_offset(delta))
                    },
                )
                .into_any_element()
        } else {
            body_box.into_any_element()
        };
        let tabs = ContextTab::ALL.into_iter().map(|tab| {
            let active = active_tab == tab;
            let weak = weak.clone();
            let key = tab.key();
            let mut tab_el = probe_dynamic(
                div()
                    .id(("wb-context-tab", tab as usize))
                    .relative()
                    .h_full()
                    .flex_shrink_0()
                    .px(px(6.))
                    .flex()
                    .items_center()
                    .text_xs()
                    .cursor_pointer()
                    .when(active, |el| el.text_color(palette.foreground))
                    .when(!active, |el| el.text_color(palette.muted.alpha(0.8)))
                    .hover(move |style| {
                        style
                            .text_color(palette.foreground)
                            .bg(palette.muted.alpha(0.12))
                    })
                    .child(tab.label())
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        let _ = weak.update(cx, |view, cx| view.switch_context_tab(tab, cx));
                    }),
                move || format!("wb-context-tab-{key}"),
            );
            if active {
                tab_el = tab_el.child(crate::motion::animated_fade_overlay(
                    crate::motion::transition_id("wb-context-tab-active", key, tab_seq),
                    motion_enabled,
                    div()
                        .absolute()
                        .left(px(4.))
                        .right(px(4.))
                        .bottom(px(0.))
                        .h(px(1.5))
                        .rounded(px(1.))
                        .bg(palette.primary),
                ));
            }
            tab_el.into_any_element()
        });
        let close = {
            let weak = weak.clone();
            icon_action("wb-context-close", IconName::PanelRight, palette.muted).on_mouse_down(
                MouseButton::Left,
                move |_, _, cx| {
                    let _ = weak.update(cx, |view, cx| view.toggle_context_panel(cx));
                },
            )
        };
        let head = h_flex()
            .h(px(PANEL_TABS_HEIGHT))
            .w_full()
            .items_center()
            .border_b_1()
            .border_color(palette.border.alpha(0.4))
            .child(h_flex().h_full().children(tabs))
            .child(div().flex_1())
            .child(close);
        let element = v_flex()
            .id("wb-context-panel")
            .h_full()
            .w(px(width))
            .flex_shrink_0()
            .min_w_0()
            .bg(cx.theme().background)
            .border_l_1()
            .border_color(palette.border.alpha(0.35))
            .child(head)
            .child(body_box)
            .into_any_element();
        self.drain_panel_commands();
        element
    }

    /// 把打开的文档同步进编辑器（渲染期才有 window）。
    fn sync_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.context_panel.editor_target.clone() else {
            return;
        };
        let Some(content) = self
            .context_panel
            .doc
            .as_ref()
            .filter(|doc| doc.path == path)
            .map(|doc| doc.content.clone())
        else {
            self.context_panel.editor_target = None;
            return;
        };
        if self.context_panel.editor.read(cx).value() != content {
            self.context_panel
                .editor
                .update(cx, |state, cx| state.set_value(content, window, cx));
        }
        self.context_panel.editor_target = None;
    }

    /// 提交说明非空且有暂存改动时提交（按钮与 Enter 共用）。
    pub(super) fn commit_git_message(&mut self, cx: &mut Context<Self>) {
        let message = self
            .context_panel
            .commit_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if message.is_empty() {
            return;
        }
        let Some(root) = panel_root(self) else {
            return;
        };
        self.send_panel_cmd(EngineCmd::Git(GitCmd::Commit { root, message }));
        cx.notify();
    }

    /// 面板宽度（设置里已 clamp，这里再兜一层）。
    pub(super) fn context_panel_width(&self, cx: &Context<Self>) -> f32 {
        let width = self.app_state.read(cx).workbench().context_panel_width;
        width.clamp(
            melody_core::WORKBENCH_CONTEXT_WIDTH_MIN,
            melody_core::WORKBENCH_CONTEXT_WIDTH_MAX,
        )
    }

    /// 「文件」页。
    fn render_files_tab(
        &mut self,
        weak: &WeakEntity<Self>,
        root: &Path,
        palette: &TokenPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let root_key = root.to_string_lossy().into_owned();
        let filter = self
            .context_panel
            .filter
            .read(cx)
            .value()
            .trim()
            .to_string();
        let mut rows: Vec<AnyElement> = Vec::new();
        if filter.is_empty() {
            let entries = self
                .context_panel
                .nodes
                .get(&root_key)
                .cloned()
                .unwrap_or_default();
            for entry in entries {
                push_tree_row(&self.context_panel, &entry, 0, weak, palette, &mut rows);
            }
        } else {
            let needle = filter.to_lowercase();
            let mut entries: Vec<&DirEntryView> = self
                .context_panel
                .nodes
                .values()
                .flatten()
                .filter(|entry| !entry.is_dir)
                .filter(|entry| entry.name.to_lowercase().contains(&needle))
                .collect();
            entries.sort_by(|left, right| left.path.cmp(&right.path));
            for entry in entries {
                push_filter_row(root, entry, weak, palette, &mut rows);
            }
        }

        let filter_input = Input::new(&self.context_panel.filter)
            .xsmall()
            .w_full()
            .into_any_element();
        let mut actions = h_flex().gap_1().items_center();
        for (index, (icon, kind)) in [
            (IconName::FilePlus, NameMode::NewFile),
            (IconName::FolderPlus, NameMode::NewDir),
        ]
        .into_iter()
        .enumerate()
        {
            let weak = weak.clone();
            actions = actions.child(
                icon_action(("wb-context-new", index), icon, palette.muted).on_mouse_down(
                    MouseButton::Left,
                    move |_, window, cx| {
                        let kind = kind.clone();
                        let _ = weak.update(cx, |view, cx| {
                            view.context_panel.name_mode = Some(kind);
                            view.begin_name_input(String::new(), window, cx);
                        });
                    },
                ),
            );
        }
        {
            let weak = weak.clone();
            let root = root.to_path_buf();
            actions = actions.child(
                icon_action("wb-context-refresh", IconName::RefreshCw, palette.muted)
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        let root = root.clone();
                        let _ = weak.update(cx, |view, cx| {
                            let path = root.to_string_lossy().into_owned();
                            view.context_panel.nodes.remove(&path);
                            view.send_panel_cmd(EngineCmd::Workspace(WorkspaceCmd::ListDir {
                                root: root.clone(),
                                path: String::new(),
                            }));
                            view.reload_panel_dirs();
                            cx.notify();
                        });
                    }),
            );
        }

        let inline = self.render_name_input(weak, root, palette);
        let confirm = self.render_confirm_bar(weak, root, palette);
        let error = self.context_panel.error.clone().map(|text| {
            div()
                .w_full()
                .px(px(8.))
                .py(px(4.))
                .text_xs()
                .text_color(palette.warning)
                .child(text)
                .into_any_element()
        });
        let tree = div()
            .id("wb-context-files-tree")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .children(rows);
        v_flex()
            .h_full()
            .min_w_0()
            .child(
                v_flex().flex_shrink_0().gap_1().p(px(8.)).child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(div().flex_1().child(filter_input))
                        .child(actions),
                ),
            )
            .children(inline)
            .children(confirm)
            .children(error)
            .child(tree)
            .into_any_element()
    }

    /// 行内输入条：新建 / 重命名。
    fn render_name_input(
        &mut self,
        weak: &WeakEntity<Self>,
        root: &Path,
        palette: &TokenPalette,
    ) -> Option<AnyElement> {
        let mode = self.context_panel.name_mode.clone()?;
        let root = root.to_path_buf();
        let weak_ok = weak.clone();
        let weak_cancel = weak.clone();
        Some(
            h_flex()
                .w_full()
                .gap_1()
                .px(px(8.))
                .py(px(4.))
                .items_center()
                .border_b_1()
                .border_color(palette.border.alpha(0.3))
                .child(
                    div()
                        .flex_1()
                        .child(Input::new(&self.context_panel.name_input).xsmall()),
                )
                .child(
                    Button::new("wb-context-name-ok")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::Check).size_3())
                        .on_click(move |_, window, cx| {
                            let mode = mode.clone();
                            let root = root.clone();
                            let _ = weak_ok.update(cx, |view, cx| {
                                view.commit_name_input(&mode, &root, window, cx);
                            });
                        }),
                )
                .child(
                    Button::new("wb-context-name-cancel")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::X).size_3())
                        .on_click(move |_, window, cx| {
                            let _ = weak_cancel.update(cx, |view, cx| {
                                view.context_panel.name_mode = None;
                                view.context_panel.name_input.update(cx, |state, cx| {
                                    state.set_value(String::new(), window, cx)
                                });
                                cx.notify();
                            });
                        }),
                )
                .into_any_element(),
        )
    }

    /// 开始行内输入：清空并聚焦。
    fn begin_name_input(&mut self, value: String, window: &mut Window, cx: &mut Context<Self>) {
        self.context_panel
            .name_input
            .update(cx, |state, cx| state.set_value(value, window, cx));
        let handle = self.context_panel.name_input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    /// 提交行内输入。
    fn commit_name_input(
        &mut self,
        mode: &NameMode,
        root: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let raw = self
            .context_panel
            .name_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if raw.is_empty() {
            return;
        }
        let root = root.to_path_buf();
        let command = match mode {
            NameMode::NewFile => EngineCmd::Workspace(WorkspaceCmd::CreateFile { root, path: raw }),
            NameMode::NewDir => EngineCmd::Workspace(WorkspaceCmd::CreateDir { root, path: raw }),
            NameMode::Rename(from) => {
                let Some(name) = Path::new(&raw).file_name() else {
                    return;
                };
                let target = from
                    .parent()
                    .map(|parent| parent.join(name))
                    .unwrap_or_else(|| root.join(name));
                EngineCmd::Workspace(WorkspaceCmd::Rename {
                    root,
                    from: from.to_string_lossy().into_owned(),
                    to: target.to_string_lossy().into_owned(),
                })
            }
        };
        self.context_panel.name_mode = None;
        self.context_panel
            .name_input
            .update(cx, |state, cx| state.set_value(String::new(), window, cx));
        self.send_panel_cmd(command);
        cx.notify();
    }

    /// 删除 / 丢弃 / 删除 Worktree 的二次确认条。
    fn render_confirm_bar(
        &mut self,
        weak: &WeakEntity<Self>,
        root: &Path,
        palette: &TokenPalette,
    ) -> Option<AnyElement> {
        let confirm = self.context_panel.confirm.clone()?;
        let label = match &confirm {
            ConfirmAction::Delete(path) => format!("删除 {}？", relative_label(root, path)),
            ConfirmAction::Discard(path) => format!("丢弃 {path} 的未暂存改动？"),
            ConfirmAction::RemoveWorktree(path) => format!("删除 Worktree {path}？"),
            ConfirmAction::CloseTab(path) => {
                format!("放弃 {} 的未保存修改并关闭？", relative_label(root, path))
            }
        };
        let root = root.to_path_buf();
        let weak_ok = weak.clone();
        let weak_cancel = weak.clone();
        Some(
            h_flex()
                .w_full()
                .gap_1()
                .px(px(8.))
                .py(px(4.))
                .items_center()
                .border_b_1()
                .border_color(palette.border.alpha(0.3))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(palette.warning)
                        .child(label),
                )
                .child(
                    Button::new("wb-context-confirm")
                        .xsmall()
                        .label("确认")
                        .on_click(move |_, _, cx| {
                            let confirm = confirm.clone();
                            let root = root.clone();
                            let _ = weak_ok.update(cx, |view, cx| {
                                view.commit_confirm(&confirm, &root, cx);
                                cx.notify();
                            });
                        }),
                )
                .child(
                    Button::new("wb-context-cancel")
                        .ghost()
                        .xsmall()
                        .label("取消")
                        .on_click(move |_, _, cx| {
                            let _ = weak_cancel.update(cx, |view, cx| {
                                view.context_panel.confirm = None;
                                cx.notify();
                            });
                        }),
                )
                .into_any_element(),
        )
    }

    /// 执行确认后的破坏性操作。
    fn commit_confirm(&mut self, confirm: &ConfirmAction, root: &Path, cx: &mut Context<Self>) {
        self.context_panel.confirm = None;
        match confirm {
            ConfirmAction::Delete(path) => {
                self.send_panel_cmd(EngineCmd::Workspace(WorkspaceCmd::Delete {
                    root: root.to_path_buf(),
                    path: path.to_string_lossy().into_owned(),
                }));
            }
            ConfirmAction::Discard(path) => {
                self.send_panel_cmd(EngineCmd::Git(GitCmd::Discard {
                    root: root.to_path_buf(),
                    path: path.clone(),
                }));
            }
            ConfirmAction::RemoveWorktree(path) => {
                self.send_panel_cmd(EngineCmd::Git(GitCmd::RemoveWorktree {
                    root: root.to_path_buf(),
                    path: PathBuf::from(path),
                }));
            }
            ConfirmAction::CloseTab(path) => {
                let index = self
                    .context_panel
                    .tabs
                    .iter()
                    .position(|tab| &tab.path == path);
                if let Some(index) = index {
                    self.close_context_tab(index, cx);
                }
            }
        }
    }

    /// 「代码」页。
    fn render_code_tab(
        &mut self,
        weak: &WeakEntity<Self>,
        window: &mut Window,
        root: &Path,
        palette: &TokenPalette,
    ) -> AnyElement {
        let tabs = self
            .context_panel
            .tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                let active = index == self.context_panel.active_tab;
                let dirty = self.context_panel.dirty_buffers.contains(root, &tab.path)
                    || (active && self.context_panel.dirty);
                let label = if dirty {
                    format!("{} *", tab.relative)
                } else {
                    tab.relative.clone()
                };
                let weak = weak.clone();
                h_flex()
                    .id(SharedString::from(format!("wb-code-tab-{index}")))
                    .h(px(26.))
                    .px(px(8.))
                    .gap_1()
                    .flex_shrink_0()
                    .items_center()
                    .rounded(px(4.))
                    .text_xs()
                    .cursor_pointer()
                    .when(active, |el| el.bg(palette.primary.alpha(0.12)))
                    .when(!active, |el| el.text_color(palette.muted))
                    .hover(|style| style.text_color(palette.foreground))
                    .child(label)
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.select_context_tab(index, cx);
                        });
                    })
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let close_tab = if self.context_panel.tabs.is_empty() {
            None
        } else {
            let index = self.context_panel.active_tab;
            let weak = weak.clone();
            Some(
                icon_action("wb-code-close-tab", IconName::X, palette.muted).on_mouse_down(
                    MouseButton::Left,
                    move |_, _, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.request_close_tab(index, cx);
                        });
                    },
                ),
            )
        };
        let confirm = self.render_confirm_bar(weak, root, palette);
        let strip = h_flex()
            .id("wb-code-tab-strip")
            .w_full()
            .flex_shrink_0()
            .gap_1()
            .px(px(6.))
            .py(px(4.))
            .overflow_x_scroll()
            .children(tabs)
            .child(div().flex_1())
            .children(close_tab);

        let Some(doc) = self.context_panel.doc.clone() else {
            return v_flex()
                .h_full()
                .min_w_0()
                .child(strip)
                .children(confirm)
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .text_color(palette.muted.alpha(0.7))
                        .child("从「文件」或对话流里的路径打开一个文件"),
                )
                .into_any_element();
        };
        let path = doc.path.clone();
        let editable = doc.editable;
        let dirty = self.context_panel.dirty;
        let editing = self.context_panel.editing;
        let weak_edit = weak.clone();
        let weak_save = weak.clone();
        let toggle = Button::new("wb-code-edit")
            .ghost()
            .xsmall()
            .label(if editing { "预览" } else { "编辑" })
            .disabled(!editable)
            .on_click(move |_, _, cx| {
                let _ = weak_edit.update(cx, |view, cx| {
                    view.context_panel.editing = !editing;
                    cx.notify();
                });
            });
        let save = Button::new("wb-code-save")
            .xsmall()
            .label("保存")
            .icon(Icon::new(IconName::Save).size_3())
            .disabled(!dirty)
            .on_click(move |_, _, cx| {
                let _ = weak_save.update(cx, |view, cx| view.save_context_file(cx));
            });
        let toolbar = h_flex()
            .w_full()
            .flex_shrink_0()
            .gap_1()
            .px(px(8.))
            .py(px(4.))
            .items_center()
            .border_b_1()
            .border_color(palette.border.alpha(0.3))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(palette.muted)
                    .child(relative_label_or_name(&doc)),
            )
            .when(dirty, |el| {
                el.child(div().text_xs().text_color(palette.accent).child("*"))
            })
            .child(toggle)
            .child(save);

        let body = if editing {
            Textarea::new(&self.context_panel.editor)
                .h_full()
                .w_full()
                .bordered(false)
                .appearance(false)
                .text_sm()
                .into_any_element()
        } else {
            render_highlighted(&doc, palette)
        };
        let note = doc.truncated.then(|| {
            div()
                .px(px(8.))
                .py(px(2.))
                .text_xs()
                .text_color(palette.warning)
                .child(format!(
                    "只读预览（{} KiB 起截断）",
                    melody_engine::EDITABLE_LIMIT / 1024
                ))
                .into_any_element()
        });
        let _ = (window, path);
        v_flex()
            .h_full()
            .min_w_0()
            .child(strip)
            .children(confirm)
            .child(toolbar)
            .children(note)
            .child(div().flex_1().min_h_0().min_w_0().w_full().child(body))
            .into_any_element()
    }

    /// 「Git」页。
    fn render_git_tab(
        &mut self,
        weak: &WeakEntity<Self>,
        root: &Path,
        _window: &mut Window,
        palette: &TokenPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !root.join(".git").exists() {
            return centered_hint("当前工作区不是 Git 仓库", palette);
        }
        let status = self.context_panel.git.clone().unwrap_or_default();
        let branch = status.branch.clone().unwrap_or_else(|| "HEAD".to_string());
        let branches = self.context_panel.branches.clone();
        let weak_branch = weak.clone();
        let branch_button = Button::new("wb-git-branch")
            .ghost()
            .xsmall()
            .label(branch)
            .icon(Icon::new(IconName::GitBranch).size_3())
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                let menu = menu.item(PopupMenuItem::new("新建分支").on_click({
                    let weak = weak_branch.clone();
                    move |_, _, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.context_panel.branch_form = true;
                            cx.notify();
                        });
                    }
                }));
                let items = branches
                    .iter()
                    .filter(|branch| !branch.current)
                    .map(|branch| {
                        let weak = weak_branch.clone();
                        let name = branch.name.clone();
                        let target = name.clone();
                        PopupMenuItem::new(name).on_click(move |_, _, cx| {
                            let name = target.clone();
                            let _ = weak.update(cx, |view, cx| {
                                if let Some(root) = panel_root(view) {
                                    view.send_panel_cmd(EngineCmd::Git(GitCmd::CheckoutBranch {
                                        root,
                                        name,
                                    }));
                                }
                                cx.notify();
                            });
                        })
                    });
                items.fold(menu, |menu, item| menu.item(item))
            });
        let weak_refresh = weak.clone();
        let refresh = icon_action("wb-git-refresh", IconName::RefreshCw, palette.muted)
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                let weak = weak_refresh.clone();
                let _ = weak.update(cx, |view, cx| {
                    if let Some(root) = panel_root(view) {
                        view.send_panel_cmd(EngineCmd::Git(GitCmd::Status { root: root.clone() }));
                        view.send_panel_cmd(EngineCmd::Git(GitCmd::ListBranches { root }));
                    }
                    cx.notify();
                });
            });
        let weak_stage_all = weak.clone();
        let stage_all = icon_action("wb-git-stage-all", IconName::Plus, palette.muted)
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                let weak = weak_stage_all.clone();
                let _ = weak.update(cx, |view, cx| {
                    if let Some(root) = panel_root(view) {
                        view.send_panel_cmd(EngineCmd::Git(GitCmd::StageAll { root }));
                    }
                    cx.notify();
                });
            });
        let weak_unstage_all = weak.clone();
        let unstage_all = icon_action("wb-git-unstage-all", IconName::Minus, palette.muted)
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                let weak = weak_unstage_all.clone();
                let _ = weak.update(cx, |view, cx| {
                    if let Some(root) = panel_root(view) {
                        view.send_panel_cmd(EngineCmd::Git(GitCmd::UnstageAll { root }));
                    }
                    cx.notify();
                });
            });
        let head = h_flex()
            .w_full()
            .flex_shrink_0()
            .gap_1()
            .px(px(8.))
            .py(px(4.))
            .items_center()
            .border_b_1()
            .border_color(palette.border.alpha(0.3))
            .child(branch_button)
            .child(div().flex_1())
            .child(stage_all)
            .child(unstage_all)
            .child(refresh);

        let branch_form = if self.context_panel.branch_form {
            let weak_ok = weak.clone();
            let weak_cancel = weak.clone();
            Some(
                h_flex()
                    .w_full()
                    .gap_1()
                    .px(px(8.))
                    .py(px(4.))
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&self.context_panel.branch_input).xsmall()),
                    )
                    .child(
                        Button::new("wb-git-branch-ok")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Check).size_3())
                            .on_click(move |_, _window, cx| {
                                let _ = weak_ok.update(cx, |view, cx| {
                                    let name = view
                                        .context_panel
                                        .branch_input
                                        .read(cx)
                                        .value()
                                        .trim()
                                        .to_string();
                                    if let (Some(root), false) = (panel_root(view), name.is_empty())
                                    {
                                        view.send_panel_cmd(EngineCmd::Git(GitCmd::CreateBranch {
                                            root,
                                            name,
                                        }));
                                    }
                                    view.context_panel.branch_form = false;
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        Button::new("wb-git-branch-cancel")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::X).size_3())
                            .on_click(move |_, _, cx| {
                                let _ = weak_cancel.update(cx, |view, cx| {
                                    view.context_panel.branch_form = false;
                                    cx.notify();
                                });
                            }),
                    )
                    .into_any_element(),
            )
        } else {
            None
        };

        let can_commit = !status.staged.is_empty()
            && !self
                .context_panel
                .commit_input
                .read(cx)
                .value()
                .trim()
                .is_empty();
        let weak_commit = weak.clone();
        let commit_button = Button::new("wb-git-commit")
            .xsmall()
            .label("提交")
            .disabled(!can_commit)
            .on_click(move |_, window, cx| {
                let weak = weak_commit.clone();
                let _ = weak.update(cx, |view, cx| {
                    let message = view
                        .context_panel
                        .commit_input
                        .read(cx)
                        .value()
                        .trim()
                        .to_string();
                    if message.is_empty() {
                        return;
                    }
                    if let Some(root) = panel_root(view) {
                        view.send_panel_cmd(EngineCmd::Git(GitCmd::Commit { root, message }));
                    }
                    view.context_panel
                        .commit_input
                        .update(cx, |state, cx| state.set_value(String::new(), window, cx));
                    cx.notify();
                });
            });
        let commit_row = h_flex()
            .w_full()
            .flex_shrink_0()
            .gap_1()
            .px(px(8.))
            .py(px(4.))
            .items_center()
            .child(
                div()
                    .flex_1()
                    .child(Input::new(&self.context_panel.commit_input).xsmall()),
            )
            .child(commit_button);

        let staged = render_git_list(
            weak,
            root,
            &status.staged,
            true,
            palette,
            self.context_panel.git_root.as_deref(),
        );
        let unstaged = render_git_list(
            weak,
            root,
            &status.unstaged,
            false,
            palette,
            self.context_panel.git_root.as_deref(),
        );
        let diff = self.context_panel.diff.clone().map(|diff| {
            let weak = weak.clone();
            let lines = diff
                .text
                .lines()
                .take(MAX_PREVIEW_LINES)
                .map(|line| {
                    let color = if line.starts_with('+') && !line.starts_with("+++") {
                        palette.success
                    } else if line.starts_with('-') && !line.starts_with("---") {
                        palette.danger
                    } else if line.starts_with("@@") {
                        palette.primary
                    } else if line.starts_with("diff ") || line.starts_with("index ") {
                        palette.muted
                    } else {
                        palette.foreground
                    };
                    div()
                        .px(px(8.))
                        .text_xs()
                        .text_color(color)
                        .child(line.to_string())
                        .into_any_element()
                })
                .collect::<Vec<_>>();
            v_flex()
                .w_full()
                .border_t_1()
                .border_color(palette.border.alpha(0.3))
                .child(
                    h_flex()
                        .w_full()
                        .gap_1()
                        .px(px(8.))
                        .py(px(3.))
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(palette.muted)
                                .child(format!(
                                    "{}（{}）",
                                    diff.path,
                                    if diff.staged {
                                        "已暂存"
                                    } else {
                                        "工作区"
                                    }
                                )),
                        )
                        .child({
                            let weak = weak.clone();
                            icon_action("wb-git-diff-close", IconName::X, palette.muted)
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    let _ = weak.update(cx, |view, cx| {
                                        view.context_panel.diff = None;
                                        cx.notify();
                                    });
                                })
                        }),
                )
                .child(
                    div()
                        .id("wb-git-diff-preview")
                        .max_h(px(240.))
                        .overflow_y_scroll()
                        .children(lines),
                )
                .into_any_element()
        });

        let worktree = self.render_worktree_block(weak, root, palette);

        v_flex()
            .h_full()
            .min_w_0()
            .child(head)
            .children(branch_form)
            .child(commit_row)
            .children(self.context_panel.error.clone().map(|text| {
                div()
                    .px(px(8.))
                    .py(px(2.))
                    .text_xs()
                    .text_color(palette.warning)
                    .child(text)
            }))
            .child(
                div()
                    .id("wb-git-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .child(staged)
                    .child(unstaged)
                    .children(diff),
            )
            .child(worktree)
            .into_any_element()
    }

    /// Worktree 区块：列表 + 新建表单 + 删除。
    /// 「产物」页：真实扫描到的最近修改文件，点击在「代码」页打开。
    fn render_artifacts_tab(
        &self,
        weak: &WeakEntity<Self>,
        root: &Path,
        palette: &TokenPalette,
    ) -> AnyElement {
        let rows = artifact_rows(&self.context_panel.artifacts);
        let loading = self.context_panel.artifacts_loading;
        let truncated = self.context_panel.artifacts_truncated;
        let error = self.context_panel.artifacts_error.clone();
        let weak_refresh = weak.clone();
        let refresh = probe_dynamic(
            icon_action(
                "wb-context-artifacts-refresh",
                IconName::RefreshCw,
                palette.muted,
            ),
            || "wb-context-artifacts-refresh".to_string(),
        )
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            let weak = weak_refresh.clone();
            let _ = weak.update(cx, |view, cx| view.scan_artifacts(cx));
        });
        let summary = if loading {
            "正在扫描工作区…".to_string()
        } else if rows.is_empty() {
            "最近修改".to_string()
        } else {
            format!("最近修改 · {} 个文件", rows.len())
        };
        let head = h_flex()
            .w_full()
            .flex_shrink_0()
            .gap_1()
            .px(px(8.))
            .py(px(4.))
            .items_center()
            .border_b_1()
            .border_color(palette.border.alpha(0.3))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(10.))
                    .text_color(palette.muted)
                    .child(summary),
            )
            .child(refresh);

        let empty_hint: Option<AnyElement> = if loading {
            Some(centered_hint("正在扫描工作区…", palette))
        } else if let Some(error) = error {
            Some(centered_hint(&error, palette))
        } else if rows.is_empty() {
            Some(centered_hint("工作区里还没有可展示的产物", palette))
        } else {
            None
        };
        let content = if let Some(hint) = empty_hint {
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(hint)
                .into_any_element()
        } else {
            div()
                .id("wb-context-artifacts")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .children(rows.into_iter().enumerate().map(|(index, row)| {
                    let weak_row = weak.clone();
                    let path = root.join(&row.relative);
                    let ArtifactRow {
                        name,
                        folder,
                        size_bytes,
                        ..
                    } = row;
                    let size = format_bytes(size_bytes);
                    probe_dynamic(
                        h_flex()
                            .id(("wb-context-artifact", index))
                            .h(px(ROW_HEIGHT + 6.))
                            .w_full()
                            .px(px(8.))
                            .gap(px(6.))
                            .items_center()
                            .flex_shrink_0()
                            .rounded(px(4.))
                            .cursor_pointer()
                            .hover(|style| style.bg(palette.muted.alpha(0.18)))
                            .child(Icon::new(IconName::File).size_3().text_color(palette.muted))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(1.))
                                    .child(
                                        div()
                                            .text_xs()
                                            .truncate()
                                            .text_color(palette.foreground)
                                            .child(name),
                                    )
                                    .when_some(folder, |el, folder| {
                                        el.child(
                                            div()
                                                .text_size(px(10.))
                                                .truncate()
                                                .text_color(palette.muted.alpha(0.8))
                                                .child(folder),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(10.))
                                    .text_color(palette.muted.alpha(0.8))
                                    .child(size),
                            )
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                let path = path.clone();
                                let _ = weak_row.update(cx, |view, cx| {
                                    view.open_file_in_panel(path.clone(), cx);
                                });
                            }),
                        move || format!("wb-context-artifact-{index}"),
                    )
                    .into_any_element()
                }))
                .into_any_element()
        };
        let footer = truncated.then(|| {
            div()
                .w_full()
                .flex_shrink_0()
                .px(px(8.))
                .py(px(4.))
                .text_size(px(10.))
                .text_color(palette.muted.alpha(0.8))
                .child(format!("仅展示最近修改的 {ARTIFACTS_MAX_ENTRIES} 个文件"))
                .into_any_element()
        });
        v_flex()
            .h_full()
            .min_w_0()
            .child(head)
            .child(content)
            .children(footer)
            .into_any_element()
    }

    /// 「看板」页：跨工作区会话 + 实时状态，点击快速切换。
    fn render_board_tab(&self, weak: &WeakEntity<Self>, palette: &TokenPalette) -> AnyElement {
        let rows = collect_board_rows(
            &self.nodes,
            &self.statuses,
            self.active_session.as_deref(),
            SESSION_BOARD_MAX_ENTRIES,
        );
        let running = rows
            .iter()
            .filter(|row| row.status == SessionStatus::Running)
            .count();
        let waiting = rows
            .iter()
            .filter(|row| row.status == SessionStatus::WaitingApproval)
            .count();
        let summary = if rows.is_empty() {
            "还没有会话".to_string()
        } else if running == 0 && waiting == 0 {
            format!("{} 个会话", rows.len())
        } else {
            format!(
                "{} 个会话 · {} 运行中 · {} 等待审批",
                rows.len(),
                running,
                waiting
            )
        };
        let head = h_flex()
            .w_full()
            .flex_shrink_0()
            .px(px(8.))
            .py(px(4.))
            .items_center()
            .border_b_1()
            .border_color(palette.border.alpha(0.3))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(10.))
                    .text_color(palette.muted)
                    .child(summary),
            );
        if rows.is_empty() {
            return v_flex()
                .h_full()
                .min_w_0()
                .child(head)
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(centered_hint("还没有会话", palette)),
                )
                .into_any_element();
        }
        let list = div()
            .id("wb-context-board")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .children(rows.into_iter().enumerate().map(|(index, row)| {
                let BoardRow {
                    workspace_id,
                    workspace_name,
                    session_id,
                    title,
                    status,
                    active,
                } = row;
                let weak_row = weak.clone();
                let click_workspace = workspace_id.clone();
                let click_session = session_id.clone();
                let status_color = session_status_color(status, palette);
                probe_dynamic(
                    h_flex()
                        .id(SharedString::from(format!(
                            "wb-context-board-row-{session_id}"
                        )))
                        .w_full()
                        .px(px(8.))
                        .py(px(5.))
                        .gap(px(6.))
                        .items_center()
                        .flex_shrink_0()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .when(active, |el| el.bg(palette.accent.alpha(0.12)))
                        .hover(|style| style.bg(palette.muted.alpha(0.18)))
                        .child(
                            div()
                                .flex_shrink_0()
                                .size(px(6.))
                                .rounded(px(999.))
                                .bg(status_color),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(1.))
                                .child(
                                    div()
                                        .text_xs()
                                        .truncate()
                                        .text_color(palette.foreground)
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.))
                                        .truncate()
                                        .text_color(palette.muted.alpha(0.8))
                                        .child(workspace_name),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(10.))
                                .text_color(status_color)
                                .child(session_status_label(status)),
                        )
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            let workspace_id = click_workspace.clone();
                            let session_id = click_session.clone();
                            let _ = weak_row.update(cx, |view, cx| {
                                view.select_session(&workspace_id, &session_id, cx);
                            });
                        }),
                    move || format!("wb-context-board-row-{index}"),
                )
                .into_any_element()
            }));
        v_flex()
            .h_full()
            .min_w_0()
            .child(head)
            .child(list)
            .into_any_element()
    }

    /// 「终端」页：列出工作台终端，点击切换并展开底部抽屉，支持新建 / 收起。
    fn render_terminal_tab(
        &self,
        weak: &WeakEntity<Self>,
        palette: &TokenPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let terminals = self.panel_terminals();
        let drawer_open =
            self.app_state.read(cx).workbench().terminal_open && !terminals.is_empty();
        let weak_new = weak.clone();
        let new_action = probe_dynamic(
            icon_action("wb-context-terminal-new", IconName::Plus, palette.muted),
            || "wb-context-terminal-new".to_string(),
        )
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            let weak = weak_new.clone();
            let _ = weak.update(cx, |view, cx| view.panel_new_terminal(window, cx));
        });
        let weak_toggle = weak.clone();
        let toggle_icon = if drawer_open {
            IconName::PanelBottomClose
        } else {
            IconName::PanelBottomOpen
        };
        let toggle_action = probe_dynamic(
            icon_action("wb-context-terminal-toggle", toggle_icon, palette.muted),
            || "wb-context-terminal-toggle".to_string(),
        )
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            let weak = weak_toggle.clone();
            let _ = weak.update(cx, |view, cx| view.toggle_terminal(window, cx));
        });
        let summary = if terminals.is_empty() {
            "还没有终端".to_string()
        } else {
            format!("{} 个终端", terminals.len())
        };
        let head = h_flex()
            .w_full()
            .flex_shrink_0()
            .gap_1()
            .px(px(8.))
            .py(px(4.))
            .items_center()
            .border_b_1()
            .border_color(palette.border.alpha(0.3))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(10.))
                    .text_color(palette.muted)
                    .child(summary),
            )
            .child(toggle_action)
            .child(new_action);
        if terminals.is_empty() {
            let weak_empty = weak.clone();
            let empty_action = Button::new("wb-context-terminal-new-empty")
                .xsmall()
                .label("新建终端")
                .icon(Icon::new(IconName::Plus).size_3())
                .on_click(move |_, window, cx| {
                    let weak = weak_empty.clone();
                    let _ = weak.update(cx, |view, cx| view.panel_new_terminal(window, cx));
                });
            return v_flex()
                .h_full()
                .min_w_0()
                .child(head)
                .child(
                    v_flex()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.muted.alpha(0.7))
                                .child("还没有终端"),
                        )
                        .child(empty_action),
                )
                .into_any_element();
        }
        let list = div()
            .id("wb-context-terminals")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .children(terminals.into_iter().map(|tab| {
                let weak_row = weak.clone();
                let index = tab.index;
                let running = tab.running;
                let active = tab.active;
                let title = tab.title;
                let running_color = if running {
                    palette.success
                } else {
                    palette.muted.alpha(0.5)
                };
                probe_dynamic(
                    h_flex()
                        .id(("wb-context-terminal-row", index))
                        .h(px(ROW_HEIGHT + 4.))
                        .w_full()
                        .px(px(8.))
                        .gap(px(6.))
                        .items_center()
                        .flex_shrink_0()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .when(active, |el| el.bg(palette.accent.alpha(0.12)))
                        .hover(|style| style.bg(palette.muted.alpha(0.18)))
                        .child(
                            Icon::new(IconName::Terminal)
                                .size_3()
                                .text_color(palette.muted),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(palette.foreground)
                                .child(title),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .size(px(6.))
                                .rounded(px(999.))
                                .bg(running_color),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(10.))
                                .text_color(palette.muted)
                                .child(terminal_state_label(running)),
                        )
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            let _ = weak_row.update(cx, |view, cx| {
                                view.panel_activate_terminal(index, window, cx);
                            });
                        }),
                    move || format!("wb-context-terminal-row-{index}"),
                )
                .into_any_element()
            }));
        v_flex()
            .h_full()
            .min_w_0()
            .child(head)
            .child(list)
            .into_any_element()
    }

    fn render_worktree_block(
        &mut self,
        weak: &WeakEntity<Self>,
        root: &Path,
        palette: &TokenPalette,
    ) -> AnyElement {
        let open = self.context_panel.worktrees_open;
        let weak_toggle = weak.clone();
        let header = h_flex()
            .id("wb-worktree-header")
            .w_full()
            .gap_1()
            .px(px(8.))
            .py(px(4.))
            .items_center()
            .border_t_1()
            .border_color(palette.border.alpha(0.35))
            .cursor_pointer()
            .child(
                Icon::new(if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .size_3()
                .text_color(palette.muted),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(palette.muted)
                    .child(format!("Worktree ({})", self.context_panel.worktrees.len())),
            )
            .child(div().flex_1())
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                let _ = weak_toggle.update(cx, |view, cx| {
                    view.context_panel.worktrees_open = !open;
                    cx.notify();
                });
            });
        if !open {
            return header.into_any_element();
        }
        let mut rows: Vec<AnyElement> = Vec::new();
        for entry in self.context_panel.worktrees.clone() {
            rows.push(render_worktree_row(weak, &entry, palette));
        }
        let weak_new = weak.clone();
        let form = if self.context_panel.worktree_form {
            let weak_ok = weak.clone();
            let weak_cancel = weak.clone();
            Some(
                v_flex()
                    .w_full()
                    .gap_1()
                    .px(px(8.))
                    .py(px(4.))
                    .child(Input::new(&self.context_panel.worktree_branch).xsmall())
                    .child(Input::new(&self.context_panel.worktree_path).xsmall())
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("wb-worktree-create")
                                    .xsmall()
                                    .label("创建")
                                    .on_click(move |_, _, cx| {
                                        let weak = weak_ok.clone();
                                        let _ = weak.update(cx, |view, cx| {
                                            let branch = view
                                                .context_panel
                                                .worktree_branch
                                                .read(cx)
                                                .value()
                                                .trim()
                                                .to_string();
                                            let path = view
                                                .context_panel
                                                .worktree_path
                                                .read(cx)
                                                .value()
                                                .trim()
                                                .to_string();
                                            if branch.is_empty() || path.is_empty() {
                                                return;
                                            }
                                            if let Some(root) = panel_root(view) {
                                                view.send_panel_cmd(EngineCmd::Git(
                                                    GitCmd::CreateWorktree {
                                                        root,
                                                        branch,
                                                        path: PathBuf::from(path),
                                                    },
                                                ));
                                            }
                                            view.context_panel.worktree_form = false;
                                            cx.notify();
                                        });
                                    }),
                            )
                            .child(
                                Button::new("wb-worktree-cancel")
                                    .ghost()
                                    .xsmall()
                                    .label("取消")
                                    .on_click(move |_, _, cx| {
                                        let _ = weak_cancel.update(cx, |view, cx| {
                                            view.context_panel.worktree_form = false;
                                            cx.notify();
                                        });
                                    }),
                            ),
                    )
                    .into_any_element(),
            )
        } else {
            None
        };
        let root_for_new = root.to_path_buf();
        v_flex()
            .w_full()
            .flex_shrink_0()
            .child(header)
            .children(rows)
            .children(form)
            .child(
                h_flex().w_full().px(px(8.)).py(px(4.)).child(
                    Button::new("wb-worktree-new")
                        .ghost()
                        .xsmall()
                        .label("+ 新建 Worktree")
                        .on_click(move |_, window, cx| {
                            let _ = weak_new.update(cx, |view, cx| {
                                let suggested = root_for_new
                                    .parent()
                                    .map(|parent| parent.join("melody-worktree"))
                                    .unwrap_or_else(|| root_for_new.join("melody-worktree"));
                                view.context_panel.worktree_form = true;
                                view.context_panel.worktree_path.update(cx, |state, cx| {
                                    state.set_value(
                                        suggested.to_string_lossy().into_owned(),
                                        window,
                                        cx,
                                    )
                                });
                                cx.notify();
                            });
                        }),
                ),
            )
            .into_any_element()
    }
}

/// 目录树一行（递归展开）。
fn push_tree_row(
    panel: &ContextPanel,
    entry: &DirEntryView,
    depth: usize,
    weak: &WeakEntity<WorkbenchView>,
    palette: &TokenPalette,
    rows: &mut Vec<AnyElement>,
) {
    let expanded = panel.expanded.contains(&entry.path);
    let icon = if entry.is_dir {
        if expanded {
            IconName::FolderOpen
        } else {
            IconName::Folder
        }
    } else {
        IconName::File
    };
    let path = PathBuf::from(&entry.path);
    let is_dir = entry.is_dir;
    let name = entry.name.clone();
    let weak_row = weak.clone();
    let mut row = h_flex()
        .id(SharedString::from(format!("wb-file-row-{}", entry.path)))
        .h(px(ROW_HEIGHT))
        .w_full()
        .pl(px(8. + depth as f32 * 12.))
        .pr(px(4.))
        .gap_1()
        .items_center()
        .flex_shrink_0()
        .rounded(px(4.))
        .cursor_pointer()
        .text_xs()
        .text_color(palette.foreground)
        .hover(|style| style.bg(palette.muted.alpha(0.18)))
        .child(Icon::new(icon).size_3().text_color(palette.muted))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(name)
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    let path = path.clone();
                    let _ = weak_row.update(cx, |view, cx| {
                        if is_dir {
                            if expanded {
                                let key = path.to_string_lossy().into_owned();
                                view.context_panel.expanded.remove(&key);
                            } else {
                                let key = path.to_string_lossy().into_owned();
                                view.context_panel.expanded.insert(key.clone());
                                let loaded = view
                                    .context_panel
                                    .nodes
                                    .get(&key)
                                    .is_some_and(|entries| !entries.is_empty());
                                if !loaded {
                                    if let Some(root) = panel_root(view) {
                                        view.send_panel_cmd(EngineCmd::Workspace(
                                            WorkspaceCmd::ListDir { root, path: key },
                                        ));
                                    }
                                }
                            }
                        } else {
                            view.open_file_in_panel(path.clone(), cx);
                        }
                        cx.notify();
                    });
                }),
        );
    if !entry.is_dir {
        row = row.child(row_actions(&entry.path, weak, palette));
    }
    rows.push(row.into_any_element());
    if entry.is_dir && expanded {
        for child in panel
            .nodes
            .get(&entry.path)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .to_vec()
        {
            push_tree_row(panel, &child, depth + 1, weak, palette, rows);
        }
    }
}

/// 过滤结果一行（平铺）。
fn push_filter_row(
    root: &Path,
    entry: &DirEntryView,
    weak: &WeakEntity<WorkbenchView>,
    palette: &TokenPalette,
    rows: &mut Vec<AnyElement>,
) {
    let weak_row = weak.clone();
    let path = PathBuf::from(&entry.path);
    rows.push(
        h_flex()
            .id(SharedString::from(format!(
                "wb-file-filter-row-{}",
                entry.path
            )))
            .h(px(ROW_HEIGHT))
            .w_full()
            .px(px(8.))
            .gap_1()
            .items_center()
            .flex_shrink_0()
            .rounded(px(4.))
            .cursor_pointer()
            .text_xs()
            .text_color(palette.foreground)
            .hover(|style| style.bg(palette.muted.alpha(0.18)))
            .child(Icon::new(IconName::File).size_3().text_color(palette.muted))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(relative_label(root, &path))
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        let path = path.clone();
                        let _ = weak_row.update(cx, |view, cx| {
                            view.open_file_in_panel(path.clone(), cx);
                        });
                    }),
            )
            .into_any_element(),
    );
}

/// 文件行尾操作：重命名 / 复制路径 / 访达显示 / 删除。
fn row_actions(
    path: &str,
    weak: &WeakEntity<WorkbenchView>,
    _palette: &TokenPalette,
) -> AnyElement {
    let path_owned = path.to_string();
    let weak_rename = weak.clone();
    let weak_copy = weak.clone();
    let weak_reveal = weak.clone();
    let weak_delete = weak.clone();
    Button::new(SharedString::from(format!("wb-file-more-{path_owned}")))
        .ghost()
        .xsmall()
        .icon(Icon::new(IconName::Ellipsis).size_3())
        .dropdown_menu(move |menu, _, _| {
            let rename = {
                let weak = weak_rename.clone();
                let path = path_owned.clone();
                PopupMenuItem::new("重命名").on_click(move |_, window, cx| {
                    let path = path.clone();
                    let _ = weak.update(cx, |view, cx| {
                        let value = Path::new(&path)
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        view.context_panel.name_mode = Some(NameMode::Rename(PathBuf::from(&path)));
                        view.begin_name_input(value, window, cx);
                    });
                })
            };
            let copy = {
                let weak = weak_copy.clone();
                let path = path_owned.clone();
                PopupMenuItem::new("复制路径").on_click(move |_, _, cx| {
                    let path = path.clone();
                    let _ = weak.update(cx, |view, cx| {
                        let _ = view;
                        cx.write_to_clipboard(ClipboardItem::new_string(path));
                    });
                })
            };
            let reveal = {
                let weak = weak_reveal.clone();
                let path = path_owned.clone();
                PopupMenuItem::new("在访达中显示").on_click(move |_, _, cx| {
                    let path = path.clone();
                    let _ = weak.update(cx, |view, cx| {
                        if let Some(root) = panel_root(view) {
                            view.send_panel_cmd(EngineCmd::Workspace(WorkspaceCmd::Reveal {
                                root,
                                path,
                            }));
                        }
                        cx.notify();
                    });
                })
            };
            let delete = {
                let weak = weak_delete.clone();
                let path = path_owned.clone();
                PopupMenuItem::new("删除").on_click(move |_, _, cx| {
                    let path = path.clone();
                    let _ = weak.update(cx, |view, cx| {
                        view.context_panel.confirm =
                            Some(ConfirmAction::Delete(PathBuf::from(path)));
                        cx.notify();
                    });
                })
            };
            menu.item(rename).item(copy).item(reveal).item(delete)
        })
        .into_any_element()
}

/// Git 文件列表（已暂存 / 更改）。
fn render_git_list(
    weak: &WeakEntity<WorkbenchView>,
    root: &Path,
    files: &[GitFileView],
    staged: bool,
    palette: &TokenPalette,
    git_root: Option<&str>,
) -> AnyElement {
    let title = if staged {
        format!("已暂存 ({})", files.len())
    } else {
        format!("更改 ({})", files.len())
    };
    let rows = files.iter().map(|file| {
        let weak_row = weak.clone();
        let path = file.path.clone();
        let weak_diff = weak_row.clone();
        let diff_path = path.clone();
        let status_color = git_status_color(file.status, palette);
        let conflicted = file.conflicted;
        let mut actions = h_flex().gap_1().items_center().flex_shrink_0();
        if staged {
            actions = actions.child({
                let weak = weak.clone();
                let path = path.clone();
                icon_action(
                    SharedString::from(format!("wb-git-unstage-{path}")),
                    IconName::Minus,
                    palette.muted,
                )
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    let path = path.clone();
                    let _ = weak.update(cx, |view, cx| {
                        if let Some(root) = panel_root(view) {
                            view.send_panel_cmd(EngineCmd::Git(GitCmd::Unstage { root, path }));
                        }
                        cx.notify();
                    });
                })
            });
        } else {
            actions = actions.child({
                let weak = weak.clone();
                let path = path.clone();
                icon_action(
                    SharedString::from(format!("wb-git-stage-{path}")),
                    IconName::Plus,
                    palette.muted,
                )
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    let path = path.clone();
                    let _ = weak.update(cx, |view, cx| {
                        if let Some(root) = panel_root(view) {
                            view.send_panel_cmd(EngineCmd::Git(GitCmd::Stage { root, path }));
                        }
                        cx.notify();
                    });
                })
            });
            if !conflicted {
                actions = actions.child({
                    let weak = weak.clone();
                    let path = path.clone();
                    icon_action(
                        SharedString::from(format!("wb-git-discard-{path}")),
                        IconName::Undo,
                        palette.muted,
                    )
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        let path = path.clone();
                        let _ = weak.update(cx, |view, cx| {
                            view.context_panel.confirm = Some(ConfirmAction::Discard(path));
                            cx.notify();
                        });
                    })
                });
            }
        }
        let row = h_flex()
            .id(SharedString::from(format!("wb-git-row-{staged}:{path}")))
            .h(px(ROW_HEIGHT))
            .w_full()
            .px(px(8.))
            .gap_1()
            .items_center()
            .flex_shrink_0()
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|style| style.bg(palette.muted.alpha(0.18)))
            .child(
                div()
                    .w(px(12.))
                    .text_xs()
                    .text_color(status_color)
                    .child(file.status.to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .when(conflicted, |el| el.text_color(palette.warning))
                    .child(path.clone())
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        let path = diff_path.clone();
                        let _ = weak_diff.update(cx, |view, cx| {
                            if let Some(root) = panel_root(view) {
                                view.send_panel_cmd(EngineCmd::Git(GitCmd::Diff {
                                    root,
                                    path,
                                    staged,
                                }));
                            }
                            cx.notify();
                        });
                    }),
            )
            .child(actions);
        row.into_any_element()
    });
    let _ = (root, git_root);
    v_flex()
        .w_full()
        .flex_shrink_0()
        .child(
            div()
                .px(px(8.))
                .py(px(3.))
                .text_xs()
                .text_color(palette.muted.alpha(0.8))
                .child(title),
        )
        .children(rows.collect::<Vec<_>>())
        .into_any_element()
}

/// Worktree 一行：分支 / 路径 / 脏标记 / 删除按钮。
fn render_worktree_row(
    weak: &WeakEntity<WorkbenchView>,
    entry: &GitWorktreeView,
    palette: &TokenPalette,
) -> AnyElement {
    let branch = entry
        .branch
        .clone()
        .unwrap_or_else(|| "detached".to_string());
    let path = entry.path.clone();
    let weak_open = weak.clone();
    let weak_remove = weak.clone();
    let target = path.clone();
    let main = entry.main;
    h_flex()
        .id(SharedString::from(format!("wb-worktree-row-{path}")))
        .w_full()
        .px(px(8.))
        .py(px(3.))
        .gap_1()
        .items_center()
        .child(
            Icon::new(IconName::GitBranch)
                .size_3()
                .text_color(palette.muted),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(palette.foreground)
                        .child(branch),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(10.))
                        .text_color(palette.muted.alpha(0.8))
                        .child(path.clone()),
                )
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    let target = target.clone();
                    let _ = weak_open.update(cx, |view, cx| {
                        view.open_workspace_session(PathBuf::from(target), cx);
                    });
                }),
        )
        .when(entry.dirty, |el| {
            el.child(div().size(px(6.)).rounded(px(3.)).bg(palette.warning))
        })
        .when(!main, |el| {
            el.child(
                icon_action(
                    SharedString::from(format!("wb-worktree-remove-{path}")),
                    IconName::Trash,
                    palette.muted,
                )
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    let path = path.clone();
                    let _ = weak_remove.update(cx, |view, cx| {
                        view.context_panel.confirm = Some(ConfirmAction::RemoveWorktree(path));
                        cx.notify();
                    });
                }),
            )
        })
        .into_any_element()
}

/// 代码只读预览：复用 `code_view` 的轻量高亮。
fn render_highlighted(doc: &OpenDoc, palette: &TokenPalette) -> AnyElement {
    let set = keyword_set(language_for(&doc.path));
    let mut state = HighlightState::default();
    let mut rows: Vec<AnyElement> = Vec::new();
    for (index, line) in doc.content.lines().take(MAX_PREVIEW_LINES).enumerate() {
        let expanded = line.replace('\t', "    ");
        let spans = highlight_line(&expanded, set, &mut state);
        let runs: Vec<TextRun> = spans
            .into_iter()
            .map(|span| TextRun {
                len: span.text.len(),
                font: mono_font(),
                color: token_color(span.token, palette),
                background_color: None,
                underline: None,
                strikethrough: None,
            })
            .collect();
        rows.push(
            h_flex()
                .w_full()
                .flex_shrink_0()
                .child(
                    div()
                        .w(px(34.))
                        .flex_shrink_0()
                        .text_right()
                        .pr(px(8.))
                        .text_size(px(10.))
                        .text_color(palette.muted.alpha(0.45))
                        .child((index + 1).to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_nowrap()
                        .text_xs()
                        .child(StyledText::new(expanded).with_runs(runs)),
                )
                .into_any_element(),
        );
    }
    div()
        .id("wb-code-preview")
        .size_full()
        .overflow_y_scroll()
        .py(px(4.))
        .children(rows)
        .into_any_element()
}

/// 文件名行（标签标题）。
fn relative_label_or_name(doc: &OpenDoc) -> String {
    doc.path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| doc.path.display().to_string())
}

/// Git 页空态。
fn centered_hint(text: &str, palette: &TokenPalette) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_xs()
        .text_color(palette.muted.alpha(0.7))
        .child(text.to_string())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::{
        artifact_rows, collect_board_rows, reconcile_opened_file, stash_for_reset, ArtifactRow,
        BoardRow, ContextTab, DirtyBuffer, DirtyBufferStore, OpenDoc,
    };
    use crate::shell::pages::scan_workspace_artifacts;
    use agents_db::{Session, SessionStatus, Workspace};
    use std::collections::HashMap;
    use std::path::PathBuf;

    use super::super::store::WorkspaceNode;

    #[test]
    fn context_tabs_cover_the_unified_panel_kinds() {
        assert_eq!(
            ContextTab::ALL,
            [
                ContextTab::Files,
                ContextTab::Code,
                ContextTab::Git,
                ContextTab::Artifacts,
                ContextTab::Board,
                ContextTab::Terminal,
            ]
        );
        let labels: Vec<&str> = ContextTab::ALL.iter().map(|tab| tab.label()).collect();
        assert_eq!(labels, vec!["文件", "代码", "Git", "产物", "看板", "终端"]);
        let keys: std::collections::BTreeSet<&str> =
            ContextTab::ALL.iter().map(|tab| tab.key()).collect();
        assert_eq!(keys.len(), ContextTab::ALL.len());
    }

    #[test]
    fn artifact_rows_use_real_scan_and_split_folders() {
        let dir = tempfile::tempdir().expect("临时目录");
        std::fs::create_dir_all(dir.path().join("src")).expect("创建 src");
        std::fs::write(dir.path().join("README.md"), "hello").expect("写 README");
        std::fs::write(dir.path().join("src/main.rs"), "fn main() {}").expect("写 main");

        let (entries, truncated) = scan_workspace_artifacts(dir.path(), 10).expect("扫描工作区");
        assert!(!truncated);
        assert_eq!(entries.len(), 2);
        let rows = artifact_rows(&entries);
        assert_eq!(rows.len(), 2);

        let main = rows
            .iter()
            .find(|row| row.relative == "src/main.rs")
            .expect("应扫描到 src/main.rs");
        assert_eq!(
            main,
            &ArtifactRow {
                relative: "src/main.rs".to_string(),
                name: "main.rs".to_string(),
                folder: Some("src".to_string()),
                size_bytes: 12,
            }
        );
        let readme = rows
            .iter()
            .find(|row| row.relative == "README.md")
            .expect("应扫描到 README.md");
        assert_eq!(readme.name, "README.md");
        assert_eq!(readme.folder, None);
        assert_eq!(readme.size_bytes, 5);
    }

    #[test]
    fn board_rows_sort_by_activity_merge_live_status_and_mark_active() {
        let mut first = Workspace::new("alpha", "/tmp/alpha");
        first.id = "ws-a".to_string();
        let mut second = Workspace::new("beta", "/tmp/beta");
        second.id = "ws-b".to_string();

        let mut older = Session::new("ws-a", "workbench", "旧会话");
        older.id = "s-old".to_string();
        older.updated_at = 100;
        older.status = SessionStatus::Idle;
        let mut untitled = Session::new("ws-a", "workbench", "  ");
        untitled.id = "s-new".to_string();
        untitled.updated_at = 300;
        untitled.status = SessionStatus::Idle;
        let mut middle = Session::new("ws-b", "workbench", "运行中会话");
        middle.id = "s-mid".to_string();
        middle.updated_at = 200;
        middle.status = SessionStatus::Idle;
        let mut child = Session::new("ws-a", "workbench", "子会话");
        child.id = "s-child".to_string();
        child.parent_session_id = Some("s-old".to_string());
        child.updated_at = 400;

        let nodes = vec![
            WorkspaceNode {
                workspace: first,
                sessions: vec![older, untitled, child],
            },
            WorkspaceNode {
                workspace: second,
                sessions: vec![middle],
            },
        ];
        let statuses = HashMap::from([
            ("s-mid".to_string(), SessionStatus::Running),
            ("s-old".to_string(), SessionStatus::WaitingApproval),
        ]);

        let rows = collect_board_rows(&nodes, &statuses, Some("s-mid"), 10);
        let ids: Vec<&str> = rows.iter().map(|row| row.session_id.as_str()).collect();
        assert_eq!(ids, vec!["s-new", "s-mid", "s-old"]);
        assert_eq!(rows[0].title, "未命名会话");
        assert_eq!(rows[0].workspace_name, "alpha");
        assert_eq!(rows[0].status, SessionStatus::Idle);
        assert!(!rows[0].active);
        assert_eq!(rows[1].status, SessionStatus::Running);
        assert!(rows[1].active);
        assert_eq!(rows[2].status, SessionStatus::WaitingApproval);
        assert_eq!(rows[2].workspace_id, "ws-a");

        let capped: Vec<BoardRow> = collect_board_rows(&nodes, &statuses, None, 2);
        assert_eq!(capped.len(), 2);
        assert!(capped.iter().all(|row| !row.active));
    }

    #[test]
    fn unsaved_buffer_survives_tab_switch_and_file_reload() {
        let root = PathBuf::from("/tmp/workspace");
        let path = root.join("src/main.rs");
        let mut buffers = DirtyBufferStore::default();

        // 切走当前标签：未保存文本进缓冲。
        buffers.put(
            &root,
            &path,
            DirtyBuffer {
                content: "fn edited() {}".to_string(),
                editable: true,
                truncated: false,
            },
        );

        // FileOpened 带着旧磁盘内容回来，不得覆盖脏缓冲。
        let (doc, restored) = reconcile_opened_file(
            &buffers,
            &root,
            &path,
            "fn disk() {}".to_string(),
            true,
            false,
        );
        assert!(restored);
        assert_eq!(doc.content, "fn edited() {}");

        // 确认放弃（关闭脏标签）后清缓冲，再读磁盘恢复真实内容。
        buffers.remove(&root, &path);
        let (doc, restored) = reconcile_opened_file(
            &buffers,
            &root,
            &path,
            "fn disk() {}".to_string(),
            true,
            false,
        );
        assert!(!restored);
        assert_eq!(doc.content, "fn disk() {}");
    }

    #[test]
    fn buffers_are_scoped_to_workspace_root() {
        let first = PathBuf::from("/tmp/first");
        let second = PathBuf::from("/tmp/second");
        let relative = PathBuf::from("README.md");
        let mut buffers = DirtyBufferStore::default();
        buffers.put(
            &first,
            &first.join(&relative),
            DirtyBuffer {
                content: "first".to_string(),
                editable: true,
                truncated: false,
            },
        );

        assert!(buffers.contains(&first, &first.join(&relative)));
        assert!(!buffers.contains(&second, &second.join(&relative)));
    }

    #[test]
    fn reset_path_stashes_dirty_edit_and_reopen_restores_buffer() {
        let old_root = PathBuf::from("/tmp/old-workspace");
        let new_root = PathBuf::from("/tmp/new-workspace");
        let path = old_root.join("src/main.rs");
        let mut buffers = DirtyBufferStore::default();
        let doc = OpenDoc {
            path: path.clone(),
            content: "fn disk() {}".to_string(),
            editable: true,
            truncated: false,
        };

        // 模拟 reset 切工作区：脏编辑进缓冲，再清空文档态。
        stash_for_reset(
            &mut buffers,
            true,
            Some(&old_root),
            Some(&doc),
            Some("fn edited() {}"),
        );
        assert!(buffers.contains(&old_root, &path));
        assert!(!buffers.contains(&new_root, &new_root.join("src/main.rs")));

        // 切回旧工作区重新打开：磁盘内容不得覆盖未保存编辑，且可直接继续编辑。
        let (restored_doc, restored) = reconcile_opened_file(
            &buffers,
            &old_root,
            &path,
            "fn disk() {}".to_string(),
            true,
            false,
        );
        assert!(restored);
        assert_eq!(restored_doc.content, "fn edited() {}");
        assert!(restored_doc.editable);
    }
}
