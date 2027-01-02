//! 右栏上下文面板：`文件 | 代码 | Git | 产物 | 看板 | 终端` 六个紧凑分页 + Worktree 区块。
//!
//! 纯原生 GPUI：只用主题语义色与单色矢量图标。数据全部通过引擎的异步
//! `WorkspaceCmd` / `GitCmd`、工作台内存态（会话 / 终端）与后台线程里的真实
//! 工作区扫描得到，UI 线程只做状态归并与渲染；耗时 IO 在后台执行器 /
//! `melody-engine` 的 `spawn_blocking` 里跑。

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ffi::OsString,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant, UNIX_EPOCH},
};

#[cfg(test)]
use agents_db::SessionStatus;
use gpui::{StyledText, TextRun};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenuItem},
    notification::{Notification, NotificationType},
    tab::{Tab, TabBar},
    v_flex, ActiveTheme as _, Colorize as _, Disableable as _, Icon, Sizable as _, WindowExt as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_engine::{
    DirEntryView, EngineCmd, FsOutcome, GitBranchView, GitCmd, GitOutcome, GitStatusView,
    GitWorktreeView, WorkspaceCmd,
};

use super::git_tree::{self, GitCheckState, GitCommitItem, GitSubTab, GitTreeRow};
#[cfg(test)]
use super::store::WorkspaceNode;
use super::view::{icon_action, probe, probe_dynamic, WorkbenchView};
use crate::plugins::renderer::{palette_from_app, TokenPalette};
use crate::plugins::widgets::code_view::{
    highlight_line, keyword_set, token_color, HighlightState,
};
use crate::plugins::widgets::mono_font;
use crate::settings::config_io_page::{explorer_select_arg, REVEAL_LABEL};
use crate::shell::pages::{
    format_bytes, scan_workspace_artifacts, ArtifactEntry, ARTIFACTS_MAX_ENTRIES,
};
use crate::theme_bridge::{
    CAPTION_FONT_SIZE, CODE_LINE_HEIGHT, SMALL_FONT_SIZE, WEIGHT_MEDIUM, WEIGHT_NORMAL,
};

/// Kettu 右栏行字号（`--text-row` / `--ui-size`）。
const PANEL_ROW_FONT_SIZE: f32 = 13.0;
/// Kettu 右栏行高（`--text-row--line-height`）。
const PANEL_ROW_LINE_HEIGHT: f32 = 20.0;
/// Kettu 控件行高（`--text-control--line-height`）。
const CONTROL_LINE_HEIGHT: f32 = 18.0;
/// Kettu 说明行高（`--text-caption--line-height`）。
const CAPTION_LINE_HEIGHT: f32 = 16.0;
/// Kettu 代码行高（12px × 1.7）。
const CODE_ROW_HEIGHT: f32 = SMALL_FONT_SIZE * CODE_LINE_HEIGHT;

/// 右栏顶条高度（与主顶栏 `HEADER_HEIGHT = 38px` 和侧栏顶栏 `TITLEBAR_HEIGHT = 38px` 齐平）。
const PANEL_TABS_HEIGHT: f32 = 38.0;
/// 文件树行高（对齐 Kettu `affect/pane-files.css` `.kp-node`: 28px）。
const ROW_HEIGHT: f32 = 28.0;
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
    /// Swarm 多代理协作消息板。
    Swarm,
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
            Self::Swarm => "协作",
            Self::Terminal => "终端",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Files => IconName::Folder,
            Self::Code => IconName::FileCode,
            Self::Git => IconName::GitBranch,
            Self::Artifacts => IconName::Package,
            Self::Board => IconName::LayoutDashboard,
            Self::Swarm => IconName::Network,
            Self::Terminal => IconName::Terminal,
        }
    }

    fn shortcut(self) -> &'static str {
        match self {
            Self::Terminal => "T",
            Self::Code => "C",
            Self::Files => "F",
            Self::Git => "G",
            Self::Artifacts => "A",
            Self::Board => "B",
            Self::Swarm => "S",
        }
    }

    /// 新标签页启动器里的卡片排列顺序（对齐 Kettu 2 列网格）。
    const PICKER_ORDER: [Self; 7] = [
        Self::Terminal,
        Self::Code,
        Self::Files,
        Self::Git,
        Self::Artifacts,
        Self::Board,
        Self::Swarm,
    ];

    /// 稳定的探针 / 动画 id 片段。
    fn key(self) -> &'static str {
        match self {
            Self::Files => "files",
            Self::Code => "code",
            Self::Git => "git",
            Self::Artifacts => "artifacts",
            Self::Board => "board",
            Self::Swarm => "swarm",
            Self::Terminal => "terminal",
        }
    }

    #[cfg(test)]
    const ALL: [Self; 7] = [
        Self::Files,
        Self::Code,
        Self::Git,
        Self::Artifacts,
        Self::Board,
        Self::Swarm,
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

/// 面板错误态：区分工作区路径缺失（友好空态）与其他如实展示的失败。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PanelError {
    /// 普通操作失败：保留原始原因。
    Other(String),
    /// 工作区根目录不存在：展示友好空态与提示。
    WorkspaceMissing { path: String },
}

impl PanelError {
    /// 单行错误文案（Git 页 / 提示条使用）。
    fn message(&self) -> String {
        match self {
            Self::Other(text) => text.clone(),
            Self::WorkspaceMissing { path } => {
                format!("工作区路径不存在或无法访问：{path}")
            }
        }
    }
}

/// 右栏面板状态。
pub(super) struct ContextPanel {
    /// 当前分页。
    pub tab: ContextTab,
    /// 当前在右栏顶部打开的动态标签列表（对齐 Kettu：不再把全部 7 个固定铺满顶栏）。
    pub open_tabs: Vec<ContextTab>,
    /// 是否正显示「+ 新标签页」双列卡片启动器。
    pub picker_open: bool,
    /// 文件过滤（按名称 / 相对路径，大小写不敏感）。
    pub filter: Entity<InputState>,
    /// 文件列表排序（名称 / 大小 / 修改时间，升降序）。
    files_sort: ListSort,
    /// 文件列表入场动画代次：过滤或排序变化时自增。
    files_list_seq: u64,
    /// 目录项元数据缓存（大小 / 修改时间，随刷新清空）。
    entry_meta: HashMap<String, EntryMeta>,
    /// 产物搜索（按名称 / 相对路径，大小写不敏感）。
    artifacts_filter: Entity<InputState>,
    /// 产物列表排序。
    artifacts_sort: ListSort,
    /// 产物列表入场动画代次：过滤或排序变化时自增。
    artifacts_list_seq: u64,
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
    /// Git 面板二级分页（更改 / 历史 / Worktree）。
    git_sub_tab: GitSubTab,
    /// Git 变更树中已折叠的文件夹路径。
    git_collapsed_dirs: BTreeSet<String>,
    /// 异步拉取的逐文件 `(+added, -removed)` 行数统计。
    git_numstat: HashMap<String, (u32, u32)>,
    /// 异步拉取的提交历史。
    git_history: Vec<GitCommitItem>,
    /// 最近一次加载历史对应的仓库根。
    git_history_loaded_root: Option<String>,
    /// 是否正在加载历史。
    git_history_loading: bool,
    /// 历史分页是否包含全部分支（`false` = 此分支，`true` = 全部分支）。
    git_history_all_branches: bool,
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
    pub error: Option<PanelError>,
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
    pub artifacts_error: Option<PanelError>,
    /// 目录展开 / 收起的双向过渡状态（路径 → `PresenceTransition`）。
    pub dir_presence: BTreeMap<String, crate::motion::PresenceTransition>,
    /// 分页下划线指示条滑行进度（目标为 `ContextTab` 下标）。
    pub tab_indicator: crate::motion::InterruptibleTransition,
    /// 文件列表排序胶囊滑行进度（0..=2）。
    files_sort_glide: crate::motion::InterruptibleTransition,
    /// 产物列表排序胶囊滑行进度（0..=2）。
    artifacts_sort_glide: crate::motion::InterruptibleTransition,
    /// 分页切换方向：`+1` 向右、`-1` 向左（驱动内容区轻微方向滑入）。
    pub tab_dir: i8,
    /// 分页切换代次：换页时给分页指示条与内容区换动画 id（有限入场，不重播）。
    pub tab_seq: u64,
    /// 「看板」仪表盘折叠卡片与箭头旋转状态（对齐 Kettu `features/board/`）。
    board_ui: BoardUiState,
    /// 输入实体订阅（保活，输入时触发重绘）。
    pub _subscriptions: Vec<Subscription>,
}

/// 看板各区块的折叠 / 箭头动画状态（均使用 `window.request_animation_frame()`，禁止渲染内 `cx.notify()`）。
struct BoardUiState {
    project_open: bool,
    project_fold: crate::motion::FoldGlide,
    project_chevron: crate::motion::InterruptibleTransition,
    project_path_copied_at: Option<Instant>,
    git_open: bool,
    git_fold: crate::motion::FoldGlide,
    git_chevron: crate::motion::InterruptibleTransition,
    terminal_open: bool,
    terminal_fold: crate::motion::FoldGlide,
    terminal_chevron: crate::motion::InterruptibleTransition,
    terminal_ended_open: bool,
    terminal_ended_fold: crate::motion::FoldGlide,
    terminal_ended_chevron: crate::motion::InterruptibleTransition,
}

impl BoardUiState {
    fn new() -> Self {
        let dur = crate::motion::DURATION_LG;
        Self {
            project_open: false,
            project_fold: crate::motion::FoldGlide::new(),
            project_chevron: crate::motion::InterruptibleTransition::new(0.0, dur),
            project_path_copied_at: None,
            git_open: true,
            git_fold: crate::motion::FoldGlide::new(),
            git_chevron: crate::motion::InterruptibleTransition::new(1.0, dur),
            terminal_open: true,
            terminal_fold: crate::motion::FoldGlide::new(),
            terminal_chevron: crate::motion::InterruptibleTransition::new(1.0, dur),
            terminal_ended_open: false,
            terminal_ended_fold: crate::motion::FoldGlide::new(),
            terminal_ended_chevron: crate::motion::InterruptibleTransition::new(0.0, dur),
        }
    }

    fn fold_mut(&mut self, key: BoardSectionKey) -> &mut crate::motion::FoldGlide {
        match key {
            BoardSectionKey::Project => &mut self.project_fold,
            BoardSectionKey::Git => &mut self.git_fold,
            BoardSectionKey::Terminal => &mut self.terminal_fold,
            BoardSectionKey::TerminalEnded => &mut self.terminal_ended_fold,
        }
    }

    fn sync_section(
        &mut self,
        key: BoardSectionKey,
        now: Instant,
        reduce_motion: bool,
    ) -> (bool, f32, f32, f32) {
        let (open, fold, chevron) = match key {
            BoardSectionKey::Project => (
                self.project_open,
                &mut self.project_fold,
                &mut self.project_chevron,
            ),
            BoardSectionKey::Git => (self.git_open, &mut self.git_fold, &mut self.git_chevron),
            BoardSectionKey::Terminal => (
                self.terminal_open,
                &mut self.terminal_fold,
                &mut self.terminal_chevron,
            ),
            BoardSectionKey::TerminalEnded => (
                self.terminal_ended_open,
                &mut self.terminal_ended_fold,
                &mut self.terminal_ended_chevron,
            ),
        };
        fold.sync(open, now, reduce_motion);
        chevron.retarget(if open { 1.0 } else { 0.0 }, now, reduce_motion);
        let running = fold.is_running(now) || chevron.is_running(now);
        let height = fold.height_at(now);
        let opacity = fold.content_opacity(now);
        let chev = chevron.value_at_eased(now, crate::motion::ease_out_quint);
        (running, height, opacity, chev)
    }

    fn toggle(&mut self, key: BoardSectionKey) {
        match key {
            BoardSectionKey::Project => self.project_open = !self.project_open,
            BoardSectionKey::Git => self.git_open = !self.git_open,
            BoardSectionKey::Terminal => self.terminal_open = !self.terminal_open,
            BoardSectionKey::TerminalEnded => self.terminal_ended_open = !self.terminal_ended_open,
        }
    }
}

#[derive(Clone, Copy)]
enum BoardSectionKey {
    Project,
    Git,
    Terminal,
    TerminalEnded,
}

/// 看板卡片头部：标题 + 旋转箭头 + 右侧辅助动作。
fn board_section_header(
    id: &'static str,
    title: &str,
    chevron_progress: f32,
    action: AnyElement,
    palette: &TokenPalette,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let title = title.to_string();
    h_flex()
        .w_full()
        .flex_shrink_0()
        .h(px(34.))
        .px(px(12.))
        .gap(px(6.))
        .items_center()
        .child(probe(
            h_flex()
                .id(id)
                .flex_1()
                .min_w_0()
                .gap(px(5.))
                .items_center()
                .cursor_pointer()
                .on_click(move |_, window, cx| on_toggle(window, cx))
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.muted)
                        .child(title),
                )
                .child(
                    Icon::new(IconName::ChevronRight)
                        .with_size(px(12.))
                        .text_color(palette.muted)
                        .rotate(gpui::radians(
                            chevron_progress * std::f32::consts::FRAC_PI_2,
                        )),
                ),
            id,
        ))
        .child(action)
        .into_any_element()
}

/// 看板折叠内容体：复用 `FoldGlide` 量自然高度并平滑滑行展开/收起。
fn board_fold_body(
    weak: &WeakEntity<WorkbenchView>,
    key: BoardSectionKey,
    open: bool,
    running: bool,
    height: f32,
    opacity: f32,
    content: AnyElement,
) -> AnyElement {
    if !open && !running {
        return div().into_any_element();
    }
    let weak = weak.clone();
    let slide_y = -5.0 * (1.0 - opacity);
    let container = div()
        .w_full()
        .overflow_hidden()
        .opacity(opacity)
        .on_children_prepainted(move |bounds, _, cx| {
            let Some(child) = bounds.first() else {
                return;
            };
            let measured = child.size.height.as_f32();
            let _ = weak.update(cx, |view, cx| {
                if view
                    .context_panel
                    .board_ui
                    .fold_mut(key)
                    .set_measured(measured)
                {
                    cx.notify();
                }
            });
        });
    let shifted = div().w_full().relative().top(px(slide_y)).child(content);
    if open && !running {
        container.child(shifted).into_any_element()
    } else {
        container.h(px(height)).child(shifted).into_any_element()
    }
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
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("搜索名称或路径"));
        let artifacts_filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索名称或路径"));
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
        subscriptions.push(cx.subscribe(&filter, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.context_panel.files_list_seq =
                    this.context_panel.files_list_seq.wrapping_add(1);
                cx.notify();
            }
        }));
        subscriptions.push(
            cx.subscribe(&artifacts_filter, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.context_panel.artifacts_list_seq =
                        this.context_panel.artifacts_list_seq.wrapping_add(1);
                    cx.notify();
                }
            }),
        );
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
            open_tabs: vec![ContextTab::Files],
            picker_open: false,
            filter,
            files_sort: ListSort::FILES_DEFAULT,
            files_list_seq: 0,
            entry_meta: HashMap::new(),
            artifacts_filter,
            artifacts_sort: ListSort::ARTIFACTS_DEFAULT,
            artifacts_list_seq: 0,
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
            git_sub_tab: GitSubTab::Changes,
            git_collapsed_dirs: BTreeSet::new(),
            git_numstat: HashMap::new(),
            git_history: Vec::new(),
            git_history_loaded_root: None,
            git_history_loading: false,
            git_history_all_branches: false,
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
            dir_presence: BTreeMap::new(),
            tab_indicator: crate::motion::InterruptibleTransition::new(
                0.0,
                crate::motion::DURATION_GLIDE,
            ),
            files_sort_glide: crate::motion::InterruptibleTransition::new(
                0.0,
                crate::motion::DURATION_GLIDE,
            ),
            artifacts_sort_glide: crate::motion::InterruptibleTransition::new(
                2.0,
                crate::motion::DURATION_GLIDE,
            ),
            tab_dir: 1,
            tab_seq: 0,
            board_ui: BoardUiState::new(),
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
        self.files_sort = ListSort::FILES_DEFAULT;
        self.files_list_seq = self.files_list_seq.wrapping_add(1);
        self.entry_meta.clear();
        self.artifacts_sort = ListSort::ARTIFACTS_DEFAULT;
        self.artifacts_list_seq = self.artifacts_list_seq.wrapping_add(1);
        self.dir_presence.clear();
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

/// 文件类型分组：决定文件行的紧凑图标与主题语义配色。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FileKind {
    /// Rust 与常见编程语言源码。
    Code,
    /// JSON / YAML / TOML 等配置与锁文件。
    Config,
    /// Markdown / 纯文本文档。
    Doc,
    /// 位图与矢量图片。
    Image,
    /// Shell / PowerShell / 批处理脚本。
    Shell,
    /// 未识别扩展名或无扩展名的文件。
    Other,
}

/// 按文件名（大小写不敏感）确定性归类文件类型。
fn file_kind(name: &str) -> FileKind {
    let file_name = Path::new(name)
        .file_name()
        .map(|part| part.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_else(|| name.to_ascii_lowercase());
    if file_name == ".env" || file_name.starts_with(".env.") {
        return FileKind::Config;
    }
    match file_name.as_str() {
        "dockerfile" | "containerfile" | "makefile" | "gnumakefile" | "justfile"
        | "cmakelists.txt" | ".gitignore" | ".gitattributes" | ".gitmodules" | ".editorconfig"
        | ".npmrc" | ".prettierrc" | ".eslintrc" | ".babelrc" | ".dockerignore" => {
            return FileKind::Config;
        }
        ".bashrc" | ".bash_profile" | ".zshrc" | ".zprofile" | ".profile" => {
            return FileKind::Shell;
        }
        "readme" | "license" | "licence" | "changelog" | "authors" | "notice" => {
            return FileKind::Doc;
        }
        _ => {}
    }
    let ext = Path::new(&file_name)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default();
    match ext {
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts" | "py" | "pyi"
        | "go" | "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "java" | "kt" | "kts"
        | "swift" | "m" | "mm" | "rb" | "php" | "cs" | "fs" | "vue" | "svelte" | "html" | "htm"
        | "css" | "scss" | "sass" | "less" | "sql" | "lua" | "dart" | "ex" | "exs" | "erl"
        | "hrl" | "hs" | "ml" | "mli" | "clj" | "cljs" | "zig" | "nim" | "r" | "scala"
        | "groovy" | "proto" | "graphql" | "gql" => FileKind::Code,
        "json" | "jsonc" | "json5" | "yaml" | "yml" | "toml" | "ini" | "cfg" | "conf"
        | "properties" | "env" | "xml" | "plist" | "lock" => FileKind::Config,
        "md" | "markdown" | "mdx" | "txt" | "rst" | "adoc" | "asciidoc" | "org" | "tex" => {
            FileKind::Doc
        }
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "ico" | "bmp" | "tif" | "tiff"
        | "avif" | "heic" | "icns" | "psd" => FileKind::Image,
        "sh" | "bash" | "zsh" | "fish" | "ksh" | "csh" | "tcsh" | "ps1" | "psm1" | "psd1"
        | "bat" | "cmd" | "nu" | "awk" | "sed" => FileKind::Shell,
        _ => FileKind::Other,
    }
}

/// 文件类型对应的图标与主题色（只取 `TokenPalette` 的语义颜色）。
fn file_kind_style(kind: FileKind, palette: &TokenPalette) -> (IconName, Hsla) {
    match kind {
        FileKind::Code => (IconName::FileCode, palette.accent),
        FileKind::Config => (IconName::Braces, palette.warning),
        FileKind::Doc => (IconName::FileText, palette.success),
        FileKind::Image => (IconName::Image, palette.accent.mix(palette.danger, 0.5)),
        FileKind::Shell => (IconName::Terminal, palette.danger.mix(palette.warning, 0.5)),
        FileKind::Other => (IconName::File, palette.muted),
    }
}

/// 文件类型紧凑徽标：统一 16px 占位 + 12px 图标 + 淡色底。
fn file_type_badge(name: &str, palette: &TokenPalette) -> AnyElement {
    let (icon, color) = file_kind_style(file_kind(name), palette);
    div()
        .flex_shrink_0()
        .size(px(16.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .bg(color.alpha(0.12))
        .child(Icon::new(icon).with_size(px(12.)).text_color(color))
        .into_any_element()
}

/// 文件夹图标：与文件徽标保持同样的 16px 占位，名称列对齐。
fn folder_icon(progress: f32, palette: &TokenPalette) -> AnyElement {
    div()
        .flex_shrink_0()
        .size(px(16.))
        .flex()
        .items_center()
        .justify_center()
        .child(
            Icon::new(IconName::ChevronRight)
                .with_size(px(11.))
                .text_color(palette.muted)
                .rotate(percentage(0.25 * progress.clamp(0.0, 1.0))),
        )
        .into_any_element()
}

/// 原始 IO / 引擎错误文案是否表示「路径不存在」。
fn is_not_found_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("no such file or directory")
        || lower.contains("cannot find the path specified")
        || lower.contains("cannot find the file specified")
        || lower.contains("(os error 2)")
        || lower.contains("(os error 3)")
        || message.contains("系统找不到指定的路径")
        || message.contains("系统找不到指定的文件")
}

/// 工作区根目录当前是否确实不存在（`ErrorKind::NotFound`）。
fn workspace_root_missing(root: &Path) -> bool {
    matches!(
        std::fs::metadata(root),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound
    )
}

/// 归类面板错误：只有「列出目录」且根目录确实不存在时降级为友好空态；
/// 权限、非目录等其他 IO 错误原样保留。
fn classify_workspace_error(action: &str, message: &str, root: Option<&Path>) -> PanelError {
    if action == "列出目录" && is_not_found_error(message) {
        if let Some(root) = root {
            if workspace_root_missing(root) {
                return PanelError::WorkspaceMissing {
                    path: root.display().to_string(),
                };
            }
        }
    }
    PanelError::Other(format!("{action}：{message}"))
}

/// 归类产物扫描错误：根目录不存在时同样降级为友好空态，其余保留原文。
fn classify_artifacts_error(message: String, root: &Path) -> PanelError {
    if is_not_found_error(&message) && workspace_root_missing(root) {
        PanelError::WorkspaceMissing {
            path: root.display().to_string(),
        }
    } else {
        PanelError::Other(message)
    }
}

/// 「产物」与文件搜索共用的一行展示数据：路径拆成文件名 + 所在目录。
#[derive(Clone, Debug, PartialEq, Eq)]
struct FileListRow {
    relative: String,
    name: String,
    folder: Option<String>,
    size_bytes: u64,
    modified_ms: i64,
}

/// 列表排序主键。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListSortKey {
    /// 名称（大小写不敏感）。
    Name,
    /// 文件大小。
    Size,
    /// 最后修改时间。
    Modified,
}

impl ListSortKey {
    fn label(self) -> &'static str {
        match self {
            Self::Name => "名称",
            Self::Size => "大小",
            Self::Modified => "修改时间",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Size => "size",
            Self::Modified => "modified",
        }
    }

    /// 切到该主键时的默认方向：名称升序，大小 / 修改时间降序（常用视图）。
    fn default_direction(self) -> SortDirection {
        match self {
            Self::Name => SortDirection::Asc,
            Self::Size | Self::Modified => SortDirection::Desc,
        }
    }

    const ALL: [Self; 3] = [Self::Name, Self::Size, Self::Modified];
}

/// 排序方向。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SortDirection {
    Asc,
    Desc,
}

impl SortDirection {
    fn toggled(self) -> Self {
        match self {
            Self::Asc => Self::Desc,
            Self::Desc => Self::Asc,
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Asc => IconName::ArrowUp,
            Self::Desc => IconName::ArrowDown,
        }
    }
}

/// 列表排序状态：主键 + 方向。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ListSort {
    key: ListSortKey,
    direction: SortDirection,
}

impl ListSort {
    const FILES_DEFAULT: Self = Self {
        key: ListSortKey::Name,
        direction: SortDirection::Asc,
    };
    const ARTIFACTS_DEFAULT: Self = Self {
        key: ListSortKey::Modified,
        direction: SortDirection::Desc,
    };

    /// 点同一主键翻转方向；点新主键切过去并回到该主键的默认方向。
    fn toggle_key(&mut self, key: ListSortKey) {
        if self.key == key {
            self.direction = self.direction.toggled();
        } else {
            self.key = key;
            self.direction = key.default_direction();
        }
    }
}

/// 受控列表（文件 / 产物）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListTarget {
    Files,
    Artifacts,
}

impl ListTarget {
    fn key(self) -> &'static str {
        match self {
            Self::Files => "files",
            Self::Artifacts => "artifacts",
        }
    }
}

/// 目录项的大小与修改时间（按需 stat 并缓存）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct EntryMeta {
    size_bytes: u64,
    modified_ms: i64,
}

fn read_entry_meta(path: &Path) -> EntryMeta {
    let Ok(metadata) = std::fs::metadata(path) else {
        return EntryMeta::default();
    };
    let modified_ms = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0);
    EntryMeta {
        size_bytes: metadata.len(),
        modified_ms,
    }
}

fn cached_entry_meta(cache: &mut HashMap<String, EntryMeta>, path: &str) -> EntryMeta {
    if let Some(meta) = cache.get(path) {
        return *meta;
    }
    let meta = read_entry_meta(Path::new(path));
    cache.insert(path.to_string(), meta);
    meta
}

/// 工作区相对路径（复制给剪贴板用：统一 `/` 分隔）。
fn clipboard_relative_path(root: &Path, path: &Path) -> String {
    relative_label(root, path).replace('\\', "/")
}

/// 某个文件的相对路径拆成（目录, 文件名）。
fn split_relative(relative: &str) -> (Option<String>, String) {
    match relative.rsplit_once('/') {
        Some((folder, name)) if !folder.is_empty() => (Some(folder.to_string()), name.to_string()),
        _ => (None, relative.to_string()),
    }
}

/// 把扫描结果映射成文件行（顺序沿用扫描结果：最近修改在前）。
fn artifact_rows(entries: &[ArtifactEntry]) -> Vec<FileListRow> {
    entries
        .iter()
        .map(|entry| {
            let relative = entry.relative_path.replace('\\', "/");
            let (folder, name) = split_relative(&relative);
            FileListRow {
                relative,
                name,
                folder,
                size_bytes: entry.size_bytes,
                modified_ms: entry.modified_ms,
            }
        })
        .collect()
}

/// 按名称 / 相对路径过滤（大小写不敏感），再排序；空查询返回全部。
fn filter_and_sort_file_rows(
    rows: impl IntoIterator<Item = FileListRow>,
    query: &str,
    sort: ListSort,
) -> Vec<FileListRow> {
    let needle = query.trim().replace('\\', "/").to_lowercase();
    let mut rows: Vec<FileListRow> = rows
        .into_iter()
        .filter(|row| {
            needle.is_empty()
                || row.relative.to_lowercase().contains(&needle)
                || row.name.to_lowercase().contains(&needle)
        })
        .collect();
    sort_file_rows(&mut rows, sort);
    rows
}

/// 排序文件行：主键按方向，并列时永远按相对路径升序（确定性）。
fn sort_file_rows(rows: &mut [FileListRow], sort: ListSort) {
    rows.sort_by(|left, right| {
        let primary = match sort.key {
            ListSortKey::Name => left
                .name
                .to_lowercase()
                .cmp(&right.name.to_lowercase())
                .then_with(|| left.name.cmp(&right.name)),
            ListSortKey::Size => left.size_bytes.cmp(&right.size_bytes),
            ListSortKey::Modified => left.modified_ms.cmp(&right.modified_ms),
        };
        let directed = match sort.direction {
            SortDirection::Asc => primary,
            SortDirection::Desc => primary.reverse(),
        };
        directed.then_with(|| left.relative.cmp(&right.relative))
    });
}

/// 排序一层目录项：目录始终排在文件前，组内按主键排序、并列按相对路径升序。
fn sort_tree_entries(
    entries: &mut [DirEntryView],
    root: &Path,
    sort: ListSort,
    cache: &mut HashMap<String, EntryMeta>,
) {
    let needs_meta = matches!(sort.key, ListSortKey::Size | ListSortKey::Modified);
    let mut keyed: Vec<(bool, String, String, u64, i64, String, DirEntryView)> = entries
        .iter()
        .map(|entry| {
            let meta = if needs_meta {
                cached_entry_meta(cache, &entry.path)
            } else {
                EntryMeta::default()
            };
            (
                entry.is_dir,
                entry.name.to_lowercase(),
                entry.name.clone(),
                meta.size_bytes,
                meta.modified_ms,
                clipboard_relative_path(root, Path::new(&entry.path)),
                entry.clone(),
            )
        })
        .collect();
    keyed.sort_by(|left, right| {
        right.0.cmp(&left.0).then_with(|| {
            let primary = match sort.key {
                ListSortKey::Name => left.1.cmp(&right.1).then_with(|| left.2.cmp(&right.2)),
                ListSortKey::Size => left.3.cmp(&right.3),
                ListSortKey::Modified => left.4.cmp(&right.4),
            };
            let directed = match sort.direction {
                SortDirection::Asc => primary,
                SortDirection::Desc => primary.reverse(),
            };
            directed.then_with(|| left.5.cmp(&right.5))
        })
    });
    for (slot, row) in entries.iter_mut().zip(keyed) {
        *slot = row.6;
    }
}

/// 「在系统中显示」要启动的程序与参数（按平台选择）。
///
/// Windows 复用 `config_io_page::explorer_select_arg`：`/select,` 与路径之间不能有空格，
/// 路径一律加双引号，带空格的路径才不会被 explorer 拆成多个参数。
fn reveal_command(path: &Path) -> (&'static str, Vec<OsString>) {
    if cfg!(target_os = "macos") {
        (
            "open",
            vec![OsString::from("-R"), path.as_os_str().to_os_string()],
        )
    } else if cfg!(target_os = "windows") {
        ("explorer", vec![OsString::from(explorer_select_arg(path))])
    } else {
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(path);
        ("xdg-open", vec![parent.as_os_str().to_os_string()])
    }
}

/// 在系统文件管理器里显示该路径（阻塞调用，调用方必须放到后台线程）。
///
/// `explorer.exe` 成功时也常以 1 退出，所以 Windows 只把「进程拉不起来」当失败；
/// macOS 的 `open -R` / Linux 的 `xdg-open` 会阻塞到子进程退出，在后台执行后按退出码报告。
fn run_reveal(path: &Path) -> Result<(), String> {
    let (program, args) = reveal_command(path);
    if cfg!(target_os = "windows") {
        Command::new(program)
            .args(&args)
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("无法调用 {program}：{error}"))
    } else {
        match Command::new(program).args(&args).status() {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err(format!("{REVEAL_LABEL} 调用失败（退出码 {status}）")),
            Err(error) => Err(format!("无法调用 {program}：{error}")),
        }
    }
}

/// 在当前活动窗口弹「在系统中显示失败」Toast（后台任务没有 Window 句柄）。
fn push_reveal_failed_toast(message: &str, cx: &mut App) {
    let Some(handle) = cx.active_window() else {
        tracing::info!(message, "当前没有活动窗口，无法在系统中显示的提示写入日志");
        return;
    };
    let message = message.to_string();
    if let Err(error) = handle.update(cx, |_, window, cx| {
        notify_reveal_failed(window, cx, &message);
    }) {
        tracing::warn!(%error, "「在系统中显示」失败 Toast 推送失败");
    }
}

/// 复制路径成功 Toast。
fn notify_path_copied(window: &mut Window, cx: &mut App, relative: &str) {
    window.push_notification(
        Notification::new()
            .with_type(NotificationType::Success)
            .title("已复制路径")
            .message(relative.to_string())
            .autohide(true),
        cx,
    );
}

/// 在系统中显示失败 Toast（如实报告原因）。
fn notify_reveal_failed(window: &mut Window, cx: &mut App, message: &str) {
    window.push_notification(
        Notification::new()
            .with_type(NotificationType::Error)
            .title(format!("{REVEAL_LABEL}失败"))
            .message(message.to_string())
            .autohide(true),
        cx,
    );
}

/// 「看板」页的一行：跨工作区的真实会话 + 实时状态。
#[cfg(test)]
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
#[cfg(test)]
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

    /// 顶栏快捷按钮（看板 / 文件）：若面板已打开且就在该页则收起，否则展开并切到该页。
    pub(super) fn toggle_context_tab(&mut self, tab: ContextTab, cx: &mut Context<Self>) {
        if self.context_panel_open
            && !self.context_panel.picker_open
            && self.context_panel.tab == tab
        {
            self.toggle_context_panel(cx);
        } else {
            self.open_context_tab(tab, cx);
        }
    }

    /// 打开某一页（文件树 / 代码 / Git / 产物 / 看板 / 协作 / 终端），自动加入已打开标签条。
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

    /// 切换「+ 新标签页」双列卡片启动器。
    fn toggle_context_picker(&mut self, cx: &mut Context<Self>) {
        self.context_panel.picker_open = !self.context_panel.picker_open;
        cx.notify();
    }

    /// 关闭一个已打开的右栏标签；全部关闭后直接收起右栏（对齐 Kettu 行为）。
    fn close_panel_tab(&mut self, tab: ContextTab, cx: &mut Context<Self>) {
        self.context_panel.open_tabs.retain(|item| *item != tab);
        if self.context_panel.open_tabs.is_empty() {
            self.context_panel.picker_open = false;
            self.toggle_context_panel(cx);
            return;
        }
        if self.context_panel.tab == tab {
            if let Some(&next) = self.context_panel.open_tabs.last() {
                self.context_panel.tab = next;
                self.context_panel.tab_seq = self.context_panel.tab_seq.wrapping_add(1);
            }
        }
        cx.notify();
    }

    /// 点选分页：切页时推进动画代次，进入「产物」页按需触发真实扫描。
    fn switch_context_tab(&mut self, tab: ContextTab, cx: &mut Context<Self>) {
        self.apply_context_tab(tab);
        cx.notify();
    }

    /// 记下当前分页；换页才推进动画代次并自动将其加入 `open_tabs`（悬浮看板除外）。
    fn apply_context_tab(&mut self, tab: ContextTab) {
        self.context_panel.picker_open = false;
        if tab != ContextTab::Board && !self.context_panel.open_tabs.contains(&tab) {
            self.context_panel.open_tabs.push(tab);
        }
        if self.context_panel.tab != tab {
            let old = self.context_panel.tab as usize;
            let new = tab as usize;
            self.context_panel.tab_dir = if new >= old { 1 } else { -1 };
            self.context_panel.tab = tab;
            self.context_panel.tab_seq = self.context_panel.tab_seq.wrapping_add(1);
            self.context_panel
                .tab_indicator
                .retarget(new as f32, Instant::now(), false);
        }
    }

    /// 列表排序按钮：点同一主键翻转方向，点新主键切过去；推进入场动画代次。
    fn toggle_list_sort(&mut self, target: ListTarget, key: ListSortKey, cx: &mut Context<Self>) {
        match target {
            ListTarget::Files => {
                self.context_panel.files_sort.toggle_key(key);
                self.context_panel.files_list_seq =
                    self.context_panel.files_list_seq.wrapping_add(1);
            }
            ListTarget::Artifacts => {
                self.context_panel.artifacts_sort.toggle_key(key);
                self.context_panel.artifacts_list_seq =
                    self.context_panel.artifacts_list_seq.wrapping_add(1);
            }
        }
        cx.notify();
    }

    /// 在系统文件管理器中显示路径：阻塞调用放到后台线程，只有失败才弹错误 Toast。
    fn reveal_in_system(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { run_reveal(&path) })
                .await;
            if let Err(message) = result {
                let _ = this.update(cx, |_, cx| push_reveal_failed_toast(&message, cx));
            }
        })
        .detach();
    }

    /// 清空当前列表的搜索框并推进入场动画代次。
    fn clear_list_filter(
        &mut self,
        target: ListTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match target {
            ListTarget::Files => {
                self.context_panel
                    .filter
                    .update(cx, |state, cx| state.set_value(String::new(), window, cx));
                self.context_panel.files_list_seq =
                    self.context_panel.files_list_seq.wrapping_add(1);
            }
            ListTarget::Artifacts => {
                self.context_panel
                    .artifacts_filter
                    .update(cx, |state, cx| state.set_value(String::new(), window, cx));
                self.context_panel.artifacts_list_seq =
                    self.context_panel.artifacts_list_seq.wrapping_add(1);
            }
        }
        cx.notify();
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
                        view.context_panel.artifacts_error =
                            Some(classify_artifacts_error(error, &root));
                    }
                }
                view.context_panel.artifacts_list_seq =
                    view.context_panel.artifacts_list_seq.wrapping_add(1);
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
        self.context_panel.error = Some(classify_workspace_error(
            action,
            message,
            self.context_panel.root.as_deref(),
        ));
    }

    /// 文件操作结果归并。
    pub(super) fn apply_fs_outcome(&mut self, outcome: FsOutcome, cx: &mut Context<Self>) {
        match outcome {
            FsOutcome::DirListed { path, entries } => {
                if matches!(
                    self.context_panel.error.as_ref(),
                    Some(PanelError::WorkspaceMissing { .. })
                ) {
                    self.context_panel.error = None;
                }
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
                self.context_panel.entry_meta.remove(&path);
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
        self.context_panel.entry_meta.clear();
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
                let untracked: Vec<String> = status
                    .unstaged
                    .iter()
                    .filter(|f| f.untracked)
                    .map(|f| f.path.clone())
                    .collect();
                let root_path = PathBuf::from(&root);
                self.context_panel.git_root = Some(root);
                self.context_panel.git = Some(status);
                let bg = cx.background_executor().clone();
                cx.spawn(async move |this, cx| {
                    let numstat = bg
                        .spawn(async move { git_tree::fetch_git_numstat(&root_path, &untracked) })
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        view.context_panel.git_numstat = numstat;
                        cx.notify();
                    });
                })
                .detach();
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
                self.context_panel.error =
                    Some(PanelError::Other(format!("注册工作区失败：{error}")));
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
            self.context_panel.error =
                Some(PanelError::Other("文件超过 256 KiB，只能预览".to_string()));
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
        board_sample: crate::motion::FloatingBoardSample,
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
        let picker_open = self.context_panel.picker_open;
        if !picker_open && active_tab == ContextTab::Artifacts {
            self.ensure_artifacts_loaded(cx);
        }
        let motion_enabled = !self.app_state.read(cx).reduce_motion();
        let tab_seq = self.context_panel.tab_seq;
        let body = if picker_open {
            self.render_new_tab_picker(weak, &palette, cx)
        } else {
            match active_tab {
                ContextTab::Files => {
                    self.render_files_tab(weak, &root, &palette, motion_enabled, window, cx)
                }
                ContextTab::Code => {
                    self.render_code_tab(weak, window, &root, &palette, motion_enabled)
                }
                ContextTab::Git => self.render_git_tab(weak, &root, window, &palette, cx),
                ContextTab::Artifacts => {
                    self.render_artifacts_tab(weak, &root, &palette, motion_enabled, window, cx)
                }
                ContextTab::Board => {
                    self.render_board_tab(weak, &root, window, &palette, board_sample, cx)
                }
                ContextTab::Swarm => self.render_swarm_tab(weak, cx),
                ContextTab::Terminal => self.render_terminal_tab(weak, &palette, cx),
            }
        };
        let is_dark = cx.theme().mode.is_dark();
        let hover_bg = cx.theme().muted.alpha(if is_dark { 0.45 } else { 0.55 });
        let tab_dir = self.context_panel.tab_dir as f32;
        let body_box = div().flex_1().min_h_0().w_full().child(body);
        // 悬浮看板的开合动画完全由 `FloatingBoardGlide` 驱动；若在 `running` 结束后再
        // 挂载 `wb-context-body` 的 `with_animation`，会导致落位瞬间重置到 opacity 0 再播一遍。
        let skip_tab_fade = active_tab == ContextTab::Board && !picker_open;
        let body_box = if motion_enabled && !skip_tab_fade {
            let key_tag = if picker_open {
                "picker"
            } else {
                active_tab.key()
            };
            body_box
                .with_animation(
                    crate::motion::transition_id("wb-context-body", key_tag, tab_seq),
                    Animation::new(crate::motion::DURATION_STANDARD)
                        .with_easing(crate::motion::ease_standard),
                    move |this, delta| {
                        this.opacity(crate::motion::enter_opacity(delta))
                            .relative()
                            .left(px(8.0 * tab_dir * (1.0 - delta)))
                    },
                )
                .into_any_element()
        } else {
            body_box.into_any_element()
        };
        let open_tabs = self.context_panel.open_tabs.clone();
        let can_close_tabs = open_tabs.len() > 1 || picker_open;
        let tabs = open_tabs.into_iter().map(|tab| {
            let active = !picker_open && active_tab == tab;
            let weak_sel = weak.clone();
            let weak_cls = weak.clone();
            let key = tab.key();
            let pill_bg = if active {
                if is_dark {
                    gpui::rgb(0x27272a).into()
                } else {
                    cx.theme().background
                }
            } else {
                gpui::transparent_black()
            };
            let pill_border = if active {
                palette.border.alpha(if is_dark { 0.6 } else { 0.72 })
            } else {
                gpui::transparent_black()
            };
            let mut pill = h_flex()
                .id(("wb-context-tab", tab as usize))
                .h(px(26.))
                .px(px(8.))
                .gap(px(5.))
                .flex_shrink_0()
                .items_center()
                .rounded(px(7.))
                .bg(pill_bg)
                .border_1()
                .border_color(pill_border)
                .text_size(px(SMALL_FONT_SIZE))
                .font_weight(FontWeight(if active {
                    WEIGHT_MEDIUM
                } else {
                    WEIGHT_NORMAL
                }))
                .cursor_pointer()
                .when(active, |el| el.text_color(palette.foreground))
                .when(!active, |el| {
                    el.text_color(palette.muted)
                        .hover(move |style| style.text_color(palette.foreground))
                })
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    let _ = weak_sel.update(cx, |view, cx| view.switch_context_tab(tab, cx));
                })
                .child(Icon::new(tab.icon()).with_size(px(13.)))
                .child(tab.label());
            if can_close_tabs {
                pill = pill.child(
                    div()
                        .id(("wb-context-tab-close", tab as usize))
                        .ml(px(1.))
                        .size(px(14.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.))
                        .text_color(palette.muted)
                        .hover(move |s| s.bg(hover_bg).text_color(palette.foreground))
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            let _ = weak_cls.update(cx, |view, cx| view.close_panel_tab(tab, cx));
                        })
                        .child(Icon::new(IconName::Close).with_size(px(10.))),
                );
            }
            probe_dynamic(pill, move || format!("wb-context-tab-{key}")).into_any_element()
        });
        let new_tab_pill = picker_open.then(|| {
            let weak_x = weak.clone();
            h_flex()
                .id("wb-context-picker-pill")
                .h(px(26.))
                .px(px(8.))
                .gap(px(5.))
                .flex_shrink_0()
                .items_center()
                .rounded(px(7.))
                .bg(if is_dark {
                    gpui::rgb(0x27272a).into()
                } else {
                    cx.theme().background
                })
                .border_1()
                .border_color(palette.border.alpha(if is_dark { 0.6 } else { 0.72 }))
                .text_size(px(SMALL_FONT_SIZE))
                .font_weight(FontWeight(WEIGHT_MEDIUM))
                .text_color(palette.foreground)
                .child(Icon::new(IconName::Plus).with_size(px(13.)))
                .child("新标签页")
                .child(
                    div()
                        .id("wb-context-picker-close")
                        .ml(px(1.))
                        .size(px(14.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_color(palette.muted)
                        .hover(move |s| s.bg(hover_bg).text_color(palette.foreground))
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            let _ = weak_x.update(cx, |view, cx| {
                                view.context_panel.picker_open = false;
                                cx.notify();
                            });
                        })
                        .child(Icon::new(IconName::Close).with_size(px(10.))),
                )
        });
        let add_tab = {
            let weak_add = weak.clone();
            probe(
                icon_action("wb-context-new-tab", IconName::Plus, palette.muted).on_mouse_down(
                    MouseButton::Left,
                    move |_, _, cx| {
                        let _ = weak_add.update(cx, |view, cx| view.toggle_context_picker(cx));
                    },
                ),
                "wb-context-new-tab",
            )
        };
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
            .px(px(6.))
            .gap(px(4.))
            .items_center()
            .border_b_1()
            .border_color(palette.border.alpha(0.4))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(3.))
                    .items_center()
                    .overflow_x_hidden()
                    .children(tabs)
                    .when_some(new_tab_pill, |this, pill| this.child(pill))
                    .child(add_tab),
            )
            .child(close);
        // 对齐 Kettu `FloatingBoardRail`：看板模式是不带左分割线、不带顶栏的悬浮卡片轨。
        let element = if active_tab == ContextTab::Board && !picker_open {
            v_flex()
                .id("wb-context-panel")
                .h_full()
                .w(px(width))
                .flex_shrink_0()
                .min_w_0()
                .child(body_box)
                .into_any_element()
        } else {
            v_flex()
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
                .into_any_element()
        };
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

    /// 对齐 Kettu `+ 新标签页` 双列视觉卡片启动器：带主题色缩略示意图、快捷键提示与「已打开」状态。
    fn render_new_tab_picker(
        &self,
        weak: &WeakEntity<Self>,
        palette: &TokenPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_dark = cx.theme().mode.is_dark();
        let open_tabs = &self.context_panel.open_tabs;
        let card_bg = if is_dark {
            gpui::rgb(0x1c1c1f).into()
        } else {
            cx.theme().background
        };
        let border_col = palette.border.alpha(if is_dark { 0.55 } else { 0.65 });
        let accent = cx.theme().accent;
        let mono_family = cx.theme().mono_font_family.clone();

        let build_card = |tab: ContextTab| -> AnyElement {
            let is_open = open_tabs.contains(&tab);
            let weak_click = weak.clone();
            let key = tab.key();
            let (tint_hex, preview): (u32, AnyElement) = match tab {
                ContextTab::Terminal => (
                    if is_dark { 0x26262a } else { 0xe6e7ea },
                    v_flex()
                        .w(px(116.))
                        .h(px(58.))
                        .p(px(8.))
                        .gap(px(4.))
                        .rounded(px(8.))
                        .bg(gpui::rgb(0x181b20))
                        .child(
                            div()
                                .text_size(px(9.))
                                .font_family(mono_family.clone())
                                .text_color(gpui::rgb(0x7ca7e8))
                                .child("melody-alpha"),
                        )
                        .child(
                            div()
                                .text_size(px(10.))
                                .font_family(mono_family.clone())
                                .text_color(gpui::rgb(0x4ade80))
                                .child("> _"),
                        )
                        .into_any_element(),
                ),
                ContextTab::Code => (
                    if is_dark { 0x1e293b } else { 0xdbeafe },
                    v_flex()
                        .w(px(116.))
                        .h(px(58.))
                        .p(px(8.))
                        .gap(px(5.))
                        .rounded(px(8.))
                        .bg(card_bg)
                        .border_1()
                        .border_color(border_col)
                        .child(
                            div()
                                .w(px(62.))
                                .h(px(5.))
                                .rounded(px(3.))
                                .bg(gpui::rgb(0x3b82f6).opacity(0.65)),
                        )
                        .child(
                            div()
                                .w(px(88.))
                                .h(px(5.))
                                .rounded(px(3.))
                                .bg(palette.muted.alpha(0.3)),
                        )
                        .child(
                            div()
                                .w(px(74.))
                                .h(px(5.))
                                .rounded(px(3.))
                                .bg(gpui::rgb(0x10b981).opacity(0.55)),
                        )
                        .child(
                            div()
                                .w(px(52.))
                                .h(px(5.))
                                .rounded(px(3.))
                                .bg(palette.muted.alpha(0.25)),
                        )
                        .into_any_element(),
                ),
                ContextTab::Files => (
                    if is_dark { 0x332b1c } else { 0xfef3c7 },
                    v_flex()
                        .w(px(116.))
                        .h(px(58.))
                        .p(px(8.))
                        .gap(px(5.))
                        .rounded(px(8.))
                        .bg(card_bg)
                        .border_1()
                        .border_color(border_col)
                        .child(
                            h_flex()
                                .gap(px(4.))
                                .items_center()
                                .child(
                                    div()
                                        .size(px(8.))
                                        .rounded(px(2.))
                                        .bg(gpui::rgb(0x22c55e).opacity(0.7)),
                                )
                                .child(
                                    div()
                                        .w(px(64.))
                                        .h(px(5.))
                                        .rounded(px(3.))
                                        .bg(palette.muted.alpha(0.35)),
                                ),
                        )
                        .child(
                            h_flex()
                                .pl(px(10.))
                                .gap(px(4.))
                                .items_center()
                                .child(
                                    div()
                                        .w(px(54.))
                                        .h(px(5.))
                                        .rounded(px(3.))
                                        .bg(palette.muted.alpha(0.28)),
                                )
                                .child(
                                    div()
                                        .w(px(12.))
                                        .h(px(8.))
                                        .rounded(px(2.))
                                        .bg(gpui::rgb(0xf59e0b).opacity(0.55)),
                                ),
                        )
                        .child(
                            h_flex().pl(px(10.)).gap(px(4.)).items_center().child(
                                div()
                                    .w(px(46.))
                                    .h(px(5.))
                                    .rounded(px(3.))
                                    .bg(palette.muted.alpha(0.24)),
                            ),
                        )
                        .into_any_element(),
                ),
                ContextTab::Git => (
                    if is_dark { 0x262136 } else { 0xede9fe },
                    v_flex()
                        .w(px(116.))
                        .h(px(58.))
                        .p(px(8.))
                        .gap(px(6.))
                        .rounded(px(8.))
                        .bg(card_bg)
                        .border_1()
                        .border_color(border_col)
                        .child(
                            div()
                                .w(px(34.))
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(gpui::rgb(0x8b5cf6).opacity(0.22))
                                .text_size(px(8.))
                                .text_color(gpui::rgb(0x7c3aed))
                                .child("main"),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .w(px(52.))
                                        .h(px(5.))
                                        .rounded(px(3.))
                                        .bg(palette.muted.alpha(0.32)),
                                )
                                .child(
                                    h_flex()
                                        .gap(px(2.))
                                        .child(
                                            div()
                                                .size(px(5.))
                                                .rounded(px(1.))
                                                .bg(gpui::rgb(0x22c55e)),
                                        )
                                        .child(
                                            div()
                                                .size(px(5.))
                                                .rounded(px(1.))
                                                .bg(gpui::rgb(0x22c55e)),
                                        )
                                        .child(
                                            div()
                                                .size(px(5.))
                                                .rounded(px(1.))
                                                .bg(gpui::rgb(0x22c55e)),
                                        ),
                                ),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .w(px(44.))
                                        .h(px(5.))
                                        .rounded(px(3.))
                                        .bg(palette.muted.alpha(0.24)),
                                )
                                .child(
                                    h_flex()
                                        .gap(px(2.))
                                        .child(
                                            div()
                                                .size(px(5.))
                                                .rounded(px(1.))
                                                .bg(gpui::rgb(0x22c55e)),
                                        )
                                        .child(
                                            div()
                                                .size(px(5.))
                                                .rounded(px(1.))
                                                .bg(gpui::rgb(0xef4444).opacity(0.75)),
                                        ),
                                ),
                        )
                        .into_any_element(),
                ),
                ContextTab::Artifacts => (
                    if is_dark { 0x33241d } else { 0xffedd5 },
                    h_flex()
                        .items_end()
                        .justify_center()
                        .child(
                            v_flex()
                                .w(px(72.))
                                .h(px(54.))
                                .p(px(8.))
                                .gap(px(5.))
                                .rounded(px(7.))
                                .bg(card_bg)
                                .border_1()
                                .border_color(border_col)
                                .child(
                                    div()
                                        .w(px(42.))
                                        .h(px(5.))
                                        .rounded(px(3.))
                                        .bg(palette.muted.alpha(0.35)),
                                )
                                .child(
                                    div()
                                        .w(px(52.))
                                        .h(px(4.))
                                        .rounded(px(2.))
                                        .bg(palette.muted.alpha(0.22)),
                                )
                                .child(
                                    div()
                                        .w(px(36.))
                                        .h(px(4.))
                                        .rounded(px(2.))
                                        .bg(palette.muted.alpha(0.2)),
                                ),
                        )
                        .into_any_element(),
                ),
                ContextTab::Board => (
                    if is_dark { 0x331f27 } else { 0xfce7f3 },
                    h_flex()
                        .gap(px(6.))
                        .items_center()
                        .child(
                            v_flex()
                                .w(px(54.))
                                .h(px(48.))
                                .p(px(6.))
                                .gap(px(4.))
                                .rounded(px(7.))
                                .bg(card_bg)
                                .border_1()
                                .border_color(border_col)
                                .child(
                                    div()
                                        .w(px(32.))
                                        .h(px(4.))
                                        .rounded(px(2.))
                                        .bg(palette.muted.alpha(0.35)),
                                )
                                .child(
                                    div()
                                        .w(px(40.))
                                        .h(px(4.))
                                        .rounded(px(2.))
                                        .bg(palette.muted.alpha(0.22)),
                                ),
                        )
                        .child(
                            v_flex()
                                .w(px(54.))
                                .h(px(48.))
                                .p(px(6.))
                                .gap(px(4.))
                                .rounded(px(7.))
                                .bg(card_bg)
                                .border_1()
                                .border_color(border_col)
                                .child(
                                    div()
                                        .w(px(26.))
                                        .h(px(6.))
                                        .rounded(px(3.))
                                        .bg(gpui::rgb(0xec4899).opacity(0.45)),
                                )
                                .child(
                                    div()
                                        .w(px(38.))
                                        .h(px(4.))
                                        .rounded(px(2.))
                                        .bg(palette.muted.alpha(0.22)),
                                ),
                        )
                        .into_any_element(),
                ),
                ContextTab::Swarm => (
                    if is_dark { 0x1b2e2a } else { 0xdcfce7 },
                    v_flex()
                        .w(px(116.))
                        .h(px(58.))
                        .p(px(8.))
                        .gap(px(5.))
                        .rounded(px(8.))
                        .bg(card_bg)
                        .border_1()
                        .border_color(border_col)
                        .child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .w(px(52.))
                                        .h(px(5.))
                                        .rounded(px(3.))
                                        .bg(palette.muted.alpha(0.32)),
                                )
                                .child(div().size(px(6.)).rounded_full().bg(gpui::rgb(0x16a34a))),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .w(px(44.))
                                        .h(px(5.))
                                        .rounded(px(3.))
                                        .bg(palette.muted.alpha(0.24)),
                                )
                                .child(div().size(px(6.)).rounded_full().bg(gpui::rgb(0x0ea5e9))),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .w(px(60.))
                                        .h(px(5.))
                                        .rounded(px(3.))
                                        .bg(palette.muted.alpha(0.24)),
                                )
                                .child(div().size(px(6.)).rounded_full().bg(gpui::rgb(0xf59e0b))),
                        )
                        .into_any_element(),
                ),
            };

            probe_dynamic(
                v_flex()
                    .id(SharedString::from(format!("wb-context-pick-{key}")))
                    .flex_1()
                    .min_w_0()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(border_col)
                    .bg(card_bg)
                    .overflow_hidden()
                    .cursor_pointer()
                    .hover(move |s| s.border_color(accent.alpha(0.6)))
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        let _ = weak_click.update(cx, |view, cx| view.open_context_tab(tab, cx));
                    })
                    .child(
                        div()
                            .w_full()
                            .h(px(76.))
                            .bg(gpui::rgb(tint_hex))
                            .flex()
                            .items_center()
                            .justify_center()
                            .overflow_hidden()
                            .child(preview),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .h(px(34.))
                            .px(px(10.))
                            .items_center()
                            .justify_between()
                            .border_t_1()
                            .border_color(border_col.alpha(0.7))
                            .child(
                                h_flex()
                                    .gap(px(6.))
                                    .items_center()
                                    .text_color(palette.foreground)
                                    .child(Icon::new(tab.icon()).with_size(px(13.)))
                                    .child(
                                        div()
                                            .text_size(px(PANEL_ROW_FONT_SIZE))
                                            .font_weight(FontWeight(WEIGHT_MEDIUM))
                                            .child(tab.label()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(CAPTION_FONT_SIZE))
                                    .text_color(palette.muted)
                                    .child(if is_open { "已打开" } else { tab.shortcut() }),
                            ),
                    ),
                move || format!("wb-context-pick-{key}"),
            )
            .into_any_element()
        };

        let mut rows = Vec::new();
        for chunk in ContextTab::PICKER_ORDER.chunks(2) {
            let mut row = h_flex().w_full().gap(px(10.));
            for &tab in chunk {
                row = row.child(build_card(tab));
            }
            if chunk.len() == 1 {
                row = row.child(div().flex_1());
            }
            rows.push(row);
        }

        v_flex()
            .id("wb-context-picker")
            .size_full()
            .p(px(12.))
            .gap(px(10.))
            .overflow_y_scroll()
            .children(rows)
            .into_any_element()
    }

    /// 「文件」页。
    fn render_files_tab(
        &mut self,
        weak: &WeakEntity<Self>,
        root: &Path,
        palette: &TokenPalette,
        motion_enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let root_key = root.to_string_lossy().into_owned();
        let filter_raw = self.context_panel.filter.read(cx).value().to_string();
        let query = filter_raw.trim().to_string();
        let sort = self.context_panel.files_sort;
        let list_seq = self.context_panel.files_list_seq;
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut matched_count = None;
        let mut empty_hint: Option<AnyElement> = None;
        if query.is_empty() {
            let mut nodes = self.context_panel.nodes.clone();
            let mut meta = std::mem::take(&mut self.context_panel.entry_meta);
            for entries in nodes.values_mut() {
                sort_tree_entries(entries, root, sort, &mut meta);
            }
            self.context_panel.entry_meta = meta;
            let expanded = self.context_panel.expanded.clone();
            let root_entries = nodes.get(&root_key).map(Vec::as_slice).unwrap_or_default();
            if nodes.contains_key(&root_key) && root_entries.is_empty() {
                empty_hint = Some(centered_hint("工作区里还没有文件", palette));
            }
            let now = Instant::now();
            let mut any_running = false;
            let tree = TreeRows {
                nodes: &nodes,
                expanded: &expanded,
                root,
            };
            let mut dir_presence = std::mem::take(&mut self.context_panel.dir_presence);
            for entry in root_entries {
                push_tree_row(
                    &tree,
                    entry,
                    0,
                    weak,
                    palette,
                    motion_enabled,
                    now,
                    &mut dir_presence,
                    &mut any_running,
                    &mut rows,
                );
            }
            self.context_panel.dir_presence = dir_presence;
            if any_running {
                window.request_animation_frame();
            }
        } else {
            let mut meta = std::mem::take(&mut self.context_panel.entry_meta);
            let file_rows: Vec<FileListRow> = self
                .context_panel
                .nodes
                .values()
                .flatten()
                .filter(|entry| !entry.is_dir)
                .map(|entry| {
                    let info = cached_entry_meta(&mut meta, &entry.path);
                    let relative = clipboard_relative_path(root, Path::new(&entry.path));
                    let (folder, name) = split_relative(&relative);
                    FileListRow {
                        relative,
                        name,
                        folder,
                        size_bytes: info.size_bytes,
                        modified_ms: info.modified_ms,
                    }
                })
                .collect();
            self.context_panel.entry_meta = meta;
            let matched = filter_and_sort_file_rows(file_rows, &query, sort);
            matched_count = Some(matched.len());
            if matched.is_empty() {
                empty_hint = Some(centered_hint(
                    &format!("没有匹配「{query}」的文件"),
                    palette,
                ));
            } else {
                for row in &matched {
                    push_filter_row(root, row, weak, palette, &mut rows);
                }
            }
        }

        let filter_input = Input::new(&self.context_panel.filter)
            .xsmall()
            .w_full()
            .into_any_element();
        let clear =
            (!filter_raw.is_empty()).then(|| clear_filter_button(weak, ListTarget::Files, palette));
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

        let sort_now = Instant::now();
        let sort_target = ListSortKey::ALL
            .iter()
            .position(|k| *k == sort.key)
            .unwrap_or(0) as f32;
        self.context_panel
            .files_sort_glide
            .retarget(sort_target, sort_now, !motion_enabled);
        if self.context_panel.files_sort_glide.is_running(sort_now) {
            window.request_animation_frame();
        }
        let sort_pos = self
            .context_panel
            .files_sort_glide
            .value_at_eased(sort_now, crate::motion::ease_out_quint);
        let sort_row = h_flex()
            .w_full()
            .items_center()
            .gap_1()
            .child(sort_controls(
                weak,
                ListTarget::Files,
                sort,
                sort_pos,
                palette,
            ))
            .child(div().flex_1())
            .when_some(matched_count, |el, count| {
                el.child(
                    div()
                        .text_size(px(CAPTION_FONT_SIZE))
                        .line_height(px(CAPTION_LINE_HEIGHT))
                        .text_color(palette.muted)
                        .child(if count == 0 {
                            "无匹配".to_string()
                        } else {
                            format!("{count} 个匹配")
                        }),
                )
            });

        let inline = self.render_name_input(weak, root, palette);
        let confirm = self.render_confirm_bar(weak, root, palette);
        let missing_root = match self.context_panel.error.as_ref() {
            Some(PanelError::WorkspaceMissing { path }) => Some(path.clone()),
            _ => None,
        };
        let error = match self.context_panel.error.as_ref() {
            Some(PanelError::Other(text)) => Some(text.clone()),
            _ => None,
        }
        .map(|text| {
            div()
                .w_full()
                .px(px(8.))
                .py(px(4.))
                .text_size(px(SMALL_FONT_SIZE))
                .line_height(px(CONTROL_LINE_HEIGHT))
                .text_color(palette.warning)
                .child(text)
                .into_any_element()
        });
        let body = if let Some(path) = missing_root {
            div()
                .id("wb-context-files-tree")
                .size_full()
                .overflow_y_scroll()
                .child(missing_workspace_state(&path, palette))
        } else if let Some(hint) = empty_hint {
            div()
                .id("wb-context-files-tree")
                .size_full()
                .overflow_y_scroll()
                .child(hint)
        } else {
            div()
                .id("wb-context-files-tree")
                .size_full()
                .overflow_y_scroll()
                .children(rows)
        };
        let list = animate_list(
            motion_enabled,
            crate::motion::transition_id("wb-context-files-list", "list", list_seq),
            body.into_any_element(),
        );
        v_flex()
            .h_full()
            .min_w_0()
            .child(
                v_flex()
                    .flex_shrink_0()
                    .gap_1()
                    .p(px(8.))
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(div().flex_1().child(filter_input))
                            .children(clear)
                            .child(actions),
                    )
                    .child(sort_row),
            )
            .children(inline)
            .children(confirm)
            .children(error)
            .child(list)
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
                        .text_size(px(SMALL_FONT_SIZE))
                        .line_height(px(CONTROL_LINE_HEIGHT))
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
        motion_enabled: bool,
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
                let active_bg = palette.surface;
                let hover_bg = palette.foreground.alpha(0.045);
                // 对齐 Kettu `affect/panes.css` `.kp-stab`：7px 圆角、中性卡片选中态 + 细描边。
                h_flex()
                    .id(SharedString::from(format!("wb-code-tab-{index}")))
                    .h(px(26.))
                    .px(px(8.))
                    .gap(px(5.))
                    .flex_shrink_0()
                    .items_center()
                    .rounded(px(7.))
                    .text_size(px(PANEL_ROW_FONT_SIZE))
                    .line_height(px(PANEL_ROW_LINE_HEIGHT))
                    .font_weight(FontWeight(if active {
                        WEIGHT_MEDIUM
                    } else {
                        WEIGHT_NORMAL
                    }))
                    .cursor_pointer()
                    .when(active, |el| {
                        el.bg(active_bg)
                            .border_1()
                            .border_color(palette.border.alpha(0.65))
                            .text_color(palette.foreground)
                    })
                    .when(!active, |el| {
                        el.text_color(palette.muted)
                            .hover(move |style| style.bg(hover_bg).text_color(palette.foreground))
                    })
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
                        .text_size(px(SMALL_FONT_SIZE))
                        .line_height(px(CONTROL_LINE_HEIGHT))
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
                    .text_size(px(SMALL_FONT_SIZE))
                    .line_height(px(CONTROL_LINE_HEIGHT))
                    .text_color(palette.muted)
                    .child(relative_label_or_name(&doc)),
            )
            .when(dirty, |el| {
                el.child(
                    div()
                        .text_size(px(SMALL_FONT_SIZE))
                        .line_height(px(CONTROL_LINE_HEIGHT))
                        .text_color(palette.accent)
                        .child("*"),
                )
            })
            .child(toggle)
            .child(save);

        let body = if editing {
            Textarea::new(&self.context_panel.editor)
                .h_full()
                .w_full()
                .bordered(false)
                .appearance(false)
                .text_size(px(SMALL_FONT_SIZE))
                .line_height(relative(CODE_LINE_HEIGHT))
                .into_any_element()
        } else {
            render_highlighted(&doc, palette)
        };
        let note = doc.truncated.then(|| {
            div()
                .px(px(8.))
                .py(px(2.))
                .text_size(px(SMALL_FONT_SIZE))
                .line_height(px(CONTROL_LINE_HEIGHT))
                .text_color(palette.warning)
                .child(format!(
                    "只读预览（{} KiB 起截断）",
                    melody_engine::EDITABLE_LIMIT / 1024
                ))
                .into_any_element()
        });
        let doc_key = path.to_string_lossy().into_owned();
        let code_body = div().flex_1().min_h_0().min_w_0().w_full().child(body);
        let code_body = if motion_enabled {
            code_body
                .with_animation(
                    SharedString::from(format!("wb-code-body-{doc_key}")),
                    Animation::new(crate::motion::DURATION_STANDARD)
                        .with_easing(crate::motion::ease_out_quint),
                    |this, delta| {
                        this.opacity(0.28 + 0.72 * delta)
                            .relative()
                            .left(px(6.0 * (1.0 - delta)))
                    },
                )
                .into_any_element()
        } else {
            code_body.into_any_element()
        };
        let _ = window;
        v_flex()
            .h_full()
            .min_w_0()
            .child(strip)
            .children(confirm)
            .child(toolbar)
            .children(note)
            .child(code_body)
            .into_any_element()
    }

    /// 「Git」页。
    fn ensure_git_history_loaded(&mut self, root: &Path, cx: &mut Context<Self>) {
        let all_branches = self.context_panel.git_history_all_branches;
        let cache_key = format!(
            "{}:{}",
            root.to_string_lossy(),
            if all_branches { "all" } else { "cur" }
        );
        if self.context_panel.git_history_loading
            || self.context_panel.git_history_loaded_root.as_deref() == Some(cache_key.as_str())
        {
            return;
        }
        self.context_panel.git_history_loading = true;
        let root_path = root.to_path_buf();
        let bg = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let items = bg
                .spawn(async move { git_tree::fetch_git_history(&root_path, 60, all_branches) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.context_panel.git_history = items;
                view.context_panel.git_history_loaded_root = Some(cache_key);
                view.context_panel.git_history_loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_git_dir(&mut self, path: String, cx: &mut Context<Self>) {
        if !self.context_panel.git_collapsed_dirs.remove(&path) {
            self.context_panel.git_collapsed_dirs.insert(path);
        }
        cx.notify();
    }

    fn set_git_paths_staged(&mut self, paths: Vec<String>, stage: bool, cx: &mut Context<Self>) {
        let Some(root) = panel_root(self) else {
            return;
        };
        for path in paths {
            let cmd = if stage {
                GitCmd::Stage {
                    root: root.clone(),
                    path,
                }
            } else {
                GitCmd::Unstage {
                    root: root.clone(),
                    path,
                }
            };
            self.send_panel_cmd(EngineCmd::Git(cmd));
        }
        cx.notify();
    }

    fn render_git_checkbox(
        id: ElementId,
        state: GitCheckState,
        is_dark: bool,
        accent: Hsla,
        border_col: Hsla,
        on_toggle: impl Fn(&mut App) + 'static,
    ) -> AnyElement {
        let checked = state == GitCheckState::Checked;
        let partial = state == GitCheckState::Partial;
        let bg = if checked || partial {
            accent
        } else if is_dark {
            gpui::rgb(0x27272a).into()
        } else {
            gpui::white()
        };
        let border = if checked || partial {
            accent
        } else {
            border_col
        };
        div()
            .id(id)
            .size(px(15.))
            .flex_shrink_0()
            .rounded(px(4.))
            .border_1()
            .border_color(border)
            .bg(bg)
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                cx.stop_propagation();
                on_toggle(cx);
            })
            .when(checked, |this| {
                this.child(
                    Icon::new(IconName::Check)
                        .with_size(px(10.))
                        .text_color(gpui::white()),
                )
            })
            .when(partial, |this| {
                this.child(div().w(px(7.)).h(px(1.5)).rounded(px(1.)).bg(gpui::white()))
            })
            .into_any_element()
    }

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
        let is_dark = cx.theme().mode.is_dark();
        let accent = cx.theme().accent;
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let border_col = palette.border.alpha(if is_dark { 0.55 } else { 0.65 });
        let hover_bg = cx.theme().muted.alpha(if is_dark { 0.30 } else { 0.42 });

        let status = self.context_panel.git.clone().unwrap_or_default();
        let sub_tab = self.context_panel.git_sub_tab;
        if sub_tab == GitSubTab::History {
            self.ensure_git_history_loaded(root, cx);
        }
        let (tree_rows, total_changes) = git_tree::build_git_tree(
            &status,
            &self.context_panel.git_numstat,
            &self.context_panel.git_collapsed_dirs,
        );
        let all_staged = total_changes > 0 && status.unstaged.is_empty();
        let select_all_state = if total_changes == 0 || status.staged.is_empty() {
            GitCheckState::Unchecked
        } else if all_staged {
            GitCheckState::Checked
        } else {
            GitCheckState::Partial
        };

        // 第 1 行：圆角描边分支胶囊按钮 + 领先/落后计数 + 更多菜单 `⋯`
        let branch = status.branch.clone().unwrap_or_else(|| "HEAD".to_string());
        let branches = self.context_panel.branches.clone();
        let weak_branch = weak.clone();
        let branch_button = Button::new("wb-git-branch")
            .outline()
            .small()
            .label(branch)
            .icon(Icon::new(IconName::GitBranch).with_size(px(13.)))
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
                let items = branches.iter().filter(|b| !b.current).map(|b| {
                    let weak = weak_branch.clone();
                    let name = b.name.clone();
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

        let weak_more = weak.clone();
        let more_button = Button::new("wb-git-more")
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::Ellipsis).with_size(px(15.)))
            .dropdown_menu(move |menu, _, _| {
                let w1 = weak_more.clone();
                let w2 = weak_more.clone();
                let w3 = weak_more.clone();
                menu.item(PopupMenuItem::new("新建分支").on_click(move |_, _, cx| {
                    let _ = w1.update(cx, |view, cx| {
                        view.context_panel.branch_form = true;
                        cx.notify();
                    });
                }))
                .item(PopupMenuItem::new("刷新状态").on_click(move |_, _, cx| {
                    let _ = w2.update(cx, |view, cx| {
                        if let Some(root) = panel_root(view) {
                            view.context_panel.git_history_loaded_root = None;
                            view.send_panel_cmd(EngineCmd::Git(GitCmd::Status {
                                root: root.clone(),
                            }));
                            view.send_panel_cmd(EngineCmd::Git(GitCmd::ListBranches { root }));
                        }
                        cx.notify();
                    });
                }))
                .item(
                    PopupMenuItem::new("Worktree 管理").on_click(move |_, _, cx| {
                        let _ = w3.update(cx, |view, cx| {
                            view.context_panel.git_sub_tab = GitSubTab::Worktree;
                            cx.notify();
                        });
                    }),
                )
            });

        let ahead_behind = (status.ahead > 0 || status.behind > 0).then(|| {
            let mut parts = Vec::new();
            if status.ahead > 0 {
                parts.push(format!("↑{}", status.ahead));
            }
            if status.behind > 0 {
                parts.push(format!("↓{}", status.behind));
            }
            div()
                .text_size(px(CAPTION_FONT_SIZE))
                .text_color(muted)
                .child(parts.join(" "))
        });

        let header_row_1 = h_flex()
            .w_full()
            .px(px(10.))
            .pt(px(8.))
            .pb(px(4.))
            .gap(px(8.))
            .items_center()
            .child(branch_button)
            .when_some(ahead_behind, |this, el| this.child(el))
            .child(div().flex_1())
            .child(more_button);

        // 第 2 行：中性弹簧分段控件 `更改 N | 历史 | Worktree` + 右侧刷新图标
        let weak_seg = weak.clone();
        let changes_label = if total_changes > 0 {
            format!("更改 {total_changes}")
        } else {
            "更改".to_string()
        };
        let sub_tabs = TabBar::new("wb-git-subtabs")
            .segmented()
            .small()
            .selected_index(sub_tab.index())
            .child(Tab::new().label(changes_label))
            .child(Tab::new().label("历史"))
            .child(Tab::new().label("Worktree"))
            .on_click(move |idx: &usize, _, cx| {
                let next = GitSubTab::from_index(*idx);
                let _ = weak_seg.update(cx, |view, cx| {
                    view.context_panel.git_sub_tab = next;
                    cx.notify();
                });
            });

        let history_scope = (sub_tab == GitSubTab::History).then(|| {
            let weak_scope = weak.clone();
            let all_b = self.context_panel.git_history_all_branches;
            Button::new("wb-git-history-scope")
                .ghost()
                .xsmall()
                .label(if all_b { "全部分支" } else { "此分支" })
                .dropdown_caret(true)
                .dropdown_menu(move |menu, _, _| {
                    let w1 = weak_scope.clone();
                    let w2 = weak_scope.clone();
                    menu.item(PopupMenuItem::new("此分支").checked(!all_b).on_click(
                        move |_, _, cx| {
                            let _ = w1.update(cx, |view, cx| {
                                view.context_panel.git_history_all_branches = false;
                                view.context_panel.git_history_loaded_root = None;
                                cx.notify();
                            });
                        },
                    ))
                    .item(
                        PopupMenuItem::new("全部分支")
                            .checked(all_b)
                            .on_click(move |_, _, cx| {
                                let _ = w2.update(cx, |view, cx| {
                                    view.context_panel.git_history_all_branches = true;
                                    view.context_panel.git_history_loaded_root = None;
                                    cx.notify();
                                });
                            }),
                    )
                })
        });

        let weak_refresh = weak.clone();
        let refresh = icon_action("wb-git-refresh", IconName::RefreshCw, palette.muted)
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                let _ = weak_refresh.update(cx, |view, cx| {
                    if let Some(root) = panel_root(view) {
                        view.context_panel.git_history_loaded_root = None;
                        view.send_panel_cmd(EngineCmd::Git(GitCmd::Status { root: root.clone() }));
                        view.send_panel_cmd(EngineCmd::Git(GitCmd::ListBranches { root }));
                    }
                    cx.notify();
                });
            });

        let header_row_2 = h_flex()
            .w_full()
            .px(px(10.))
            .pt(px(2.))
            .pb(px(8.))
            .gap(px(6.))
            .items_center()
            .border_b_1()
            .border_color(palette.border.alpha(0.35))
            .child(sub_tabs)
            .child(div().flex_1())
            .when_some(history_scope, |this, el| this.child(el))
            .child(refresh);

        let branch_form = self.context_panel.branch_form.then(|| {
            let weak_ok = weak.clone();
            let weak_cancel = weak.clone();
            h_flex()
                .w_full()
                .gap(px(6.))
                .px(px(10.))
                .py(px(6.))
                .items_center()
                .border_b_1()
                .border_color(palette.border.alpha(0.3))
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
                                if let (Some(root), false) = (panel_root(view), name.is_empty()) {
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
        });

        let error_bar = self.context_panel.error.as_ref().map(|error| {
            div()
                .px(px(10.))
                .py(px(4.))
                .text_size(px(SMALL_FONT_SIZE))
                .line_height(px(CONTROL_LINE_HEIGHT))
                .text_color(palette.warning)
                .child(error.message())
        });

        let body = match sub_tab {
            GitSubTab::Changes => {
                let row_elements: Vec<AnyElement> = tree_rows
                    .into_iter()
                    .enumerate()
                    .map(|(row_idx, row)| match row {
                        GitTreeRow::Dir {
                            path,
                            label,
                            depth,
                            file_count,
                            all_paths,
                            check_state,
                            collapsed,
                        } => {
                            let weak_tog = weak.clone();
                            let weak_chk = weak.clone();
                            let path_tog = path.clone();
                            let target_stage = check_state != GitCheckState::Checked;
                            let chk = Self::render_git_checkbox(
                                ElementId::NamedInteger("wb-git-dir-chk".into(), row_idx as u64),
                                check_state,
                                is_dark,
                                accent,
                                border_col,
                                move |cx| {
                                    let paths = all_paths.clone();
                                    let _ = weak_chk.update(cx, |view, cx| {
                                        view.set_git_paths_staged(paths, target_stage, cx);
                                    });
                                },
                            );
                            let indent = (depth as f32) * 14.0;
                            h_flex()
                                .id(SharedString::from(format!("wb-git-dir-{row_idx}")))
                                .w_full()
                                .h(px(28.))
                                .pl(px(8.0 + indent))
                                .pr(px(10.))
                                .gap(px(6.))
                                .items_center()
                                .rounded(px(6.))
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    let p = path_tog.clone();
                                    let _ = weak_tog.update(cx, |view, cx| {
                                        view.toggle_git_dir(p, cx);
                                    });
                                })
                                .child(
                                    Icon::new(if collapsed {
                                        IconName::ChevronRight
                                    } else {
                                        IconName::ChevronDown
                                    })
                                    .with_size(px(12.))
                                    .text_color(muted.alpha(0.75)),
                                )
                                .child(chk)
                                .child(
                                    Icon::new(IconName::Folder)
                                        .with_size(px(14.))
                                        .text_color(gpui::rgb(0x60a5fa)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(PANEL_ROW_FONT_SIZE))
                                        .text_color(muted)
                                        .child(label),
                                )
                                .when(collapsed, |this| {
                                    this.child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(CAPTION_FONT_SIZE))
                                            .text_color(muted.alpha(0.85))
                                            .child(file_count.to_string()),
                                    )
                                })
                                .into_any_element()
                        }
                        GitTreeRow::File {
                            path,
                            name,
                            depth,
                            status,
                            staged,
                            untracked,
                            conflicted,
                            added,
                            removed,
                        } => {
                            let weak_chk = weak.clone();
                            let weak_diff = weak.clone();
                            let weak_discard = weak.clone();
                            let path_chk = path.clone();
                            let path_diff = path.clone();
                            let path_discard = path.clone();
                            let chk = Self::render_git_checkbox(
                                ElementId::NamedInteger("wb-git-file-chk".into(), row_idx as u64),
                                if staged {
                                    GitCheckState::Checked
                                } else {
                                    GitCheckState::Unchecked
                                },
                                is_dark,
                                accent,
                                border_col,
                                move |cx| {
                                    let p = path_chk.clone();
                                    let _ = weak_chk.update(cx, |view, cx| {
                                        view.set_git_paths_staged(vec![p], !staged, cx);
                                    });
                                },
                            );
                            let indent = (depth as f32) * 14.0 + 18.0;
                            let is_new = untracked || status == 'A';
                            h_flex()
                                .id(SharedString::from(format!("wb-git-file-{row_idx}")))
                                .group("wb-git-file-row")
                                .w_full()
                                .h(px(28.))
                                .pl(px(8.0 + indent))
                                .pr(px(10.))
                                .gap(px(6.))
                                .items_center()
                                .rounded(px(6.))
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    let p = path_diff.clone();
                                    let _ = weak_diff.update(cx, |view, cx| {
                                        if let Some(root) = panel_root(view) {
                                            view.send_panel_cmd(EngineCmd::Git(GitCmd::Diff {
                                                root,
                                                path: p,
                                                staged,
                                            }));
                                        }
                                        cx.notify();
                                    });
                                })
                                .child(chk)
                                .child(Icon::new(IconName::FileCode).with_size(px(13.)).text_color(
                                    if conflicted {
                                        palette.danger
                                    } else {
                                        git_status_color(status, palette)
                                    },
                                ))
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(6.))
                                        .items_center()
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(PANEL_ROW_FONT_SIZE))
                                                .text_color(fg)
                                                .child(name),
                                        )
                                        .when(is_new, |this| {
                                            this.child(
                                                div()
                                                    .flex_shrink_0()
                                                    .text_size(px(11.))
                                                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                                                    .text_color(palette.success)
                                                    .child("新"),
                                            )
                                        })
                                        .when(conflicted, |this| {
                                            this.child(
                                                div()
                                                    .flex_shrink_0()
                                                    .text_size(px(11.))
                                                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                                                    .text_color(palette.danger)
                                                    .child("冲突"),
                                            )
                                        }),
                                )
                                .child(
                                    h_flex()
                                        .flex_shrink_0()
                                        .gap(px(6.))
                                        .items_center()
                                        .when(added > 0, |this| {
                                            this.child(
                                                div()
                                                    .text_size(px(CAPTION_FONT_SIZE))
                                                    .text_color(palette.success)
                                                    .child(format!("+{added}")),
                                            )
                                        })
                                        .when(removed > 0, |this| {
                                            this.child(
                                                div()
                                                    .text_size(px(CAPTION_FONT_SIZE))
                                                    .text_color(palette.danger)
                                                    .child(format!("-{removed}")),
                                            )
                                        })
                                        .when(!staged && !conflicted, |this| {
                                            this.child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "wb-git-discard-{row_idx}"
                                                    )))
                                                    .size(px(18.))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .rounded(px(4.))
                                                    .opacity(0.0)
                                                    .group_hover("wb-git-file-row", |s| {
                                                        s.opacity(1.0)
                                                    })
                                                    .text_color(muted)
                                                    .hover(move |s| {
                                                        s.bg(hover_bg).text_color(palette.danger)
                                                    })
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        move |_, _, cx| {
                                                            cx.stop_propagation();
                                                            let p = path_discard.clone();
                                                            let _ = weak_discard.update(
                                                                cx,
                                                                |view, cx| {
                                                                    view.context_panel.confirm =
                                                                        Some(
                                                                            ConfirmAction::Discard(
                                                                                p,
                                                                            ),
                                                                        );
                                                                    cx.notify();
                                                                },
                                                            );
                                                        },
                                                    )
                                                    .child(
                                                        Icon::new(IconName::Undo2)
                                                            .with_size(px(11.)),
                                                    ),
                                            )
                                        }),
                                )
                                .into_any_element()
                        }
                    })
                    .collect();

                let diff = self.context_panel.diff.clone().map(|diff| {
                    let weak_cls = weak.clone();
                    let lines = diff
                        .text
                        .lines()
                        .take(MAX_PREVIEW_LINES)
                        .map(|line| {
                            let (color, row_bg) =
                                if line.starts_with('+') && !line.starts_with("+++") {
                                    (palette.success, Some(palette.success.alpha(0.11)))
                                } else if line.starts_with('-') && !line.starts_with("---") {
                                    (palette.danger, Some(palette.danger.alpha(0.11)))
                                } else if line.starts_with("@@") {
                                    (palette.primary, Some(palette.primary.alpha(0.08)))
                                } else if line.starts_with("diff ") || line.starts_with("index ") {
                                    (palette.muted, None)
                                } else {
                                    (palette.foreground, None)
                                };
                            div()
                                .w_full()
                                .px(px(10.))
                                .when_some(row_bg, |this, bg| this.bg(bg))
                                .font(mono_font())
                                .text_size(px(SMALL_FONT_SIZE))
                                .line_height(relative(CODE_LINE_HEIGHT))
                                .text_color(color)
                                .child(line.to_string())
                                .into_any_element()
                        })
                        .collect::<Vec<_>>();
                    v_flex()
                        .w_full()
                        .mt(px(8.))
                        .overflow_hidden()
                        .rounded(px(10.))
                        .bg(palette.surface.alpha(0.45))
                        .border_1()
                        .border_color(border_col)
                        .child(
                            h_flex()
                                .w_full()
                                .h(px(30.))
                                .gap(px(4.))
                                .px(px(10.))
                                .items_center()
                                .border_b_1()
                                .border_color(border_col.alpha(0.7))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .font(mono_font())
                                        .text_size(px(SMALL_FONT_SIZE))
                                        .text_color(muted)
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
                                .child(
                                    icon_action("wb-git-diff-close", IconName::X, palette.muted)
                                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                            let _ = weak_cls.update(cx, |view, cx| {
                                                view.context_panel.diff = None;
                                                cx.notify();
                                            });
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .id("wb-git-diff-preview")
                                .max_h(px(240.))
                                .overflow_y_scroll()
                                .children(lines),
                        )
                });

                // 沉底固定提交区（对齐 Kettu：多行圆角输入框 + 底行全选复选框 + 提交按钮）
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
                    .small()
                    .label("提交")
                    .disabled(!can_commit)
                    .when(can_commit, |b| b.primary())
                    .on_click(move |_, window, cx| {
                        let _ = weak_commit.update(cx, |view, cx| {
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
                                view.send_panel_cmd(EngineCmd::Git(GitCmd::Commit {
                                    root,
                                    message,
                                }));
                            }
                            view.context_panel
                                .commit_input
                                .update(cx, |state, cx| state.set_value(String::new(), window, cx));
                            cx.notify();
                        });
                    });

                let weak_all = weak.clone();
                let select_all_box = Self::render_git_checkbox(
                    "wb-git-select-all".into(),
                    select_all_state,
                    is_dark,
                    accent,
                    border_col,
                    move |cx| {
                        let _ = weak_all.update(cx, |view, cx| {
                            if let Some(root) = panel_root(view) {
                                let cmd = if all_staged {
                                    GitCmd::UnstageAll { root }
                                } else {
                                    GitCmd::StageAll { root }
                                };
                                view.send_panel_cmd(EngineCmd::Git(cmd));
                            }
                            cx.notify();
                        });
                    },
                );

                let commit_footer = v_flex()
                    .w_full()
                    .flex_shrink_0()
                    .p(px(10.))
                    .gap(px(8.))
                    .border_t_1()
                    .border_color(palette.border.alpha(0.35))
                    .child(
                        div()
                            .w_full()
                            .rounded(px(10.))
                            .border_1()
                            .border_color(border_col)
                            .bg(if is_dark {
                                gpui::rgb(0x1c1c1f).into()
                            } else {
                                cx.theme().background
                            })
                            .px(px(2.))
                            .py(px(2.))
                            .child(
                                Input::new(&self.context_panel.commit_input)
                                    .appearance(false)
                                    .bordered(false)
                                    .small(),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(select_all_box)
                                    .child(
                                        div()
                                            .text_size(px(PANEL_ROW_FONT_SIZE))
                                            .text_color(fg)
                                            .child("全选"),
                                    ),
                            )
                            .child(commit_button),
                    );

                v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        div()
                            .id("wb-git-scroll")
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .overflow_y_scroll()
                            .px(px(4.))
                            .py(px(6.))
                            .child(if row_elements.is_empty() {
                                centered_hint("工作区干净，没有未提交更改", palette)
                            } else {
                                v_flex()
                                    .w_full()
                                    .gap(px(1.))
                                    .children(row_elements)
                                    .into_any_element()
                            })
                            .when_some(diff, |this, d| this.child(d)),
                    )
                    .child(commit_footer)
                    .into_any_element()
            }
            GitSubTab::History => {
                if self.context_panel.git_history_loading
                    && self.context_panel.git_history.is_empty()
                {
                    centered_hint("正在读取提交历史…", palette)
                } else if self.context_panel.git_history.is_empty() && total_changes == 0 {
                    centered_hint("暂无提交记录", palette)
                } else {
                    let rail_blue: Hsla = gpui::rgb(0x2563eb).into();
                    let halo_blue = rail_blue.alpha(0.22);
                    let total_commits = self.context_panel.git_history.len();
                    let has_uncommitted = total_changes > 0;
                    let mut graph_rows: Vec<AnyElement> =
                        Vec::with_capacity(total_commits + usize::from(has_uncommitted));

                    // 首行：虚线空心圆 + 未提交的更改（点击直接跳回「更改」分页）。
                    if has_uncommitted {
                        let weak_go = weak.clone();
                        graph_rows.push(
                            h_flex()
                                .id("wb-git-hist-uncommitted")
                                .w_full()
                                .h(px(30.))
                                .px(px(8.))
                                .gap(px(10.))
                                .items_center()
                                .rounded(px(6.))
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    let _ = weak_go.update(cx, |view, cx| {
                                        view.context_panel.git_sub_tab = GitSubTab::Changes;
                                        cx.notify();
                                    });
                                })
                                .child(
                                    div()
                                        .relative()
                                        .w(px(18.))
                                        .h_full()
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .when(total_commits > 0, |this| {
                                            this.child(
                                                div()
                                                    .absolute()
                                                    .top(px(19.))
                                                    .bottom(px(0.))
                                                    .w(px(1.5))
                                                    .bg(rail_blue.alpha(0.65)),
                                            )
                                        })
                                        .child(
                                            div()
                                                .size(px(10.))
                                                .rounded_full()
                                                .border_1()
                                                .border_color(rail_blue)
                                                .bg(cx.theme().background),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(PANEL_ROW_FONT_SIZE))
                                        .text_color(fg)
                                        .child("未提交的更改"),
                                )
                                .into_any_element(),
                        );
                    }

                    for (idx, item) in self.context_panel.git_history.iter().enumerate() {
                        let is_head = idx == 0;
                        let connect_top = idx > 0 || has_uncommitted;
                        let connect_bottom = idx + 1 < total_commits;
                        let hash_copy = item.hash.clone();
                        let subject_copy = item.subject.clone();
                        graph_rows.push(
                            h_flex()
                                .id(SharedString::from(format!("wb-git-hist-{idx}")))
                                .group("wb-git-hist-row")
                                .w_full()
                                .h(px(28.))
                                .px(px(8.))
                                .gap(px(10.))
                                .items_center()
                                .rounded(px(6.))
                                .hover(move |s| s.bg(hover_bg))
                                .child(
                                    div()
                                        .relative()
                                        .w(px(18.))
                                        .h_full()
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .when(connect_top, |this| {
                                            this.child(
                                                div()
                                                    .absolute()
                                                    .top(px(0.))
                                                    .bottom(px(14.))
                                                    .w(px(2.))
                                                    .bg(rail_blue),
                                            )
                                        })
                                        .when(connect_bottom, |this| {
                                            this.child(
                                                div()
                                                    .absolute()
                                                    .top(px(14.))
                                                    .bottom(px(0.))
                                                    .w(px(2.))
                                                    .bg(rail_blue),
                                            )
                                        })
                                        .when(is_head, |this| {
                                            this.child(
                                                div()
                                                    .size(px(14.))
                                                    .rounded_full()
                                                    .bg(halo_blue)
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(
                                                        div()
                                                            .size(px(7.))
                                                            .rounded_full()
                                                            .bg(rail_blue),
                                                    ),
                                            )
                                        })
                                        .when(!is_head, |this| {
                                            this.child(
                                                div().size(px(7.)).rounded_full().bg(rail_blue),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(PANEL_ROW_FONT_SIZE))
                                        .text_color(fg)
                                        .child(item.subject.clone()),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(CAPTION_FONT_SIZE))
                                        .text_color(muted)
                                        .group_hover("wb-git-hist-row", |s| s.opacity(0.0))
                                        .child(item.relative_time.clone()),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!("wb-git-hist-more-{idx}")))
                                        .flex_shrink_0()
                                        .ml(px(-28.))
                                        .opacity(0.0)
                                        .group_hover("wb-git-hist-row", |s| s.opacity(1.0))
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "wb-git-hist-menu-{idx}"
                                            )))
                                            .ghost()
                                            .xsmall()
                                            .icon(Icon::new(IconName::Ellipsis).with_size(px(13.)))
                                            .dropdown_menu(move |menu, _, _| {
                                                let h = hash_copy.clone();
                                                let s = subject_copy.clone();
                                                menu.item(
                                                    PopupMenuItem::new(format!("复制 Hash（{h}）"))
                                                        .on_click(move |_, _, cx| {
                                                            cx.write_to_clipboard(
                                                                ClipboardItem::new_string(
                                                                    h.clone(),
                                                                ),
                                                            );
                                                        }),
                                                )
                                                .item(PopupMenuItem::new("复制提交信息").on_click(
                                                    move |_, _, cx| {
                                                        cx.write_to_clipboard(
                                                            ClipboardItem::new_string(s.clone()),
                                                        );
                                                    },
                                                ))
                                            }),
                                        ),
                                )
                                .into_any_element(),
                        );
                    }

                    div()
                        .id("wb-git-history-scroll")
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_y_scroll()
                        .px(px(4.))
                        .py(px(6.))
                        .child(v_flex().w_full().children(graph_rows))
                        .into_any_element()
                }
            }
            GitSubTab::Worktree => {
                self.context_panel.worktrees_open = true;
                div()
                    .id("wb-git-worktree-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .child(self.render_worktree_block(weak, root, palette))
                    .into_any_element()
            }
        };

        v_flex()
            .h_full()
            .min_w_0()
            .child(header_row_1)
            .child(header_row_2)
            .when_some(branch_form, |this, f| this.child(f))
            .when_some(error_bar, |this, e| this.child(e))
            .child(body)
            .into_any_element()
    }

    /// 「产物」页：真实扫描到的最近修改文件，支持搜索 / 排序 / 复制路径 / 在系统中显示。
    fn render_artifacts_tab(
        &mut self,
        weak: &WeakEntity<Self>,
        root: &Path,
        palette: &TokenPalette,
        motion_enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let all_rows = artifact_rows(&self.context_panel.artifacts);
        let filter_raw = self
            .context_panel
            .artifacts_filter
            .read(cx)
            .value()
            .to_string();
        let query = filter_raw.trim().to_string();
        let sort = self.context_panel.artifacts_sort;
        let list_seq = self.context_panel.artifacts_list_seq;
        let rows = filter_and_sort_file_rows(all_rows.clone(), &query, sort);
        let loading = self.context_panel.artifacts_loading;
        let truncated = self.context_panel.artifacts_truncated;
        let error = self.context_panel.artifacts_error.clone();

        let filter_input = Input::new(&self.context_panel.artifacts_filter)
            .xsmall()
            .w_full()
            .into_any_element();
        let clear = (!filter_raw.is_empty())
            .then(|| clear_filter_button(weak, ListTarget::Artifacts, palette));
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
        } else if error.is_some() {
            "最近修改".to_string()
        } else if !query.is_empty() {
            if rows.is_empty() {
                format!("无匹配 · 共 {} 个文件", all_rows.len())
            } else {
                format!("匹配 {} / {} 个文件", rows.len(), all_rows.len())
            }
        } else if all_rows.is_empty() {
            "最近修改".to_string()
        } else {
            format!("最近修改 · {} 个文件", all_rows.len())
        };
        let sort_now = Instant::now();
        let sort_target = ListSortKey::ALL
            .iter()
            .position(|k| *k == sort.key)
            .unwrap_or(0) as f32;
        self.context_panel
            .artifacts_sort_glide
            .retarget(sort_target, sort_now, !motion_enabled);
        if self.context_panel.artifacts_sort_glide.is_running(sort_now) {
            window.request_animation_frame();
        }
        let sort_pos = self
            .context_panel
            .artifacts_sort_glide
            .value_at_eased(sort_now, crate::motion::ease_out_quint);
        let head = v_flex()
            .w_full()
            .flex_shrink_0()
            .gap_1()
            .px(px(8.))
            .py(px(4.))
            .border_b_1()
            .border_color(palette.border.alpha(0.3))
            .child(
                h_flex()
                    .w_full()
                    .gap_1()
                    .items_center()
                    .child(div().flex_1().min_w_0().child(filter_input))
                    .children(clear)
                    .child(refresh),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_1()
                    .child(sort_controls(
                        weak,
                        ListTarget::Artifacts,
                        sort,
                        sort_pos,
                        palette,
                    ))
                    .child(div().flex_1())
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(CAPTION_FONT_SIZE))
                            .line_height(px(CAPTION_LINE_HEIGHT))
                            .text_color(palette.muted)
                            .child(summary),
                    ),
            );

        let empty_hint: Option<AnyElement> = if loading {
            Some(centered_hint("正在扫描工作区…", palette))
        } else if let Some(PanelError::WorkspaceMissing { path }) = error.as_ref() {
            Some(missing_workspace_state(path, palette))
        } else if let Some(error) = error.as_ref() {
            Some(centered_hint(&error.message(), palette))
        } else if all_rows.is_empty() {
            Some(centered_hint("工作区里还没有可展示的产物", palette))
        } else if rows.is_empty() {
            Some(centered_hint(
                &format!("没有匹配「{query}」的产物"),
                palette,
            ))
        } else {
            None
        };
        let content: AnyElement = if let Some(hint) = empty_hint {
            div().size_full().child(hint).into_any_element()
        } else {
            div()
                .id("wb-context-artifacts")
                .size_full()
                .overflow_y_scroll()
                .children(rows.iter().enumerate().map(|(index, row)| {
                    let weak_row = weak.clone();
                    let path = root.join(&row.relative);
                    let size = format_bytes(row.size_bytes);
                    let relative = row.relative.clone();
                    let FileListRow { name, folder, .. } = row;
                    probe_dynamic(
                        h_flex()
                            .id(("wb-context-artifact", index))
                            .group("wb-artifact-row")
                            .h(px(40.))
                            .w_full()
                            .px(px(8.))
                            .py(px(4.))
                            .gap(px(6.))
                            .items_center()
                            .flex_shrink_0()
                            .rounded(px(7.))
                            .cursor_pointer()
                            .hover(|style| style.bg(palette.foreground.alpha(0.045)))
                            .child(file_type_badge(name, palette))
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(6.))
                                    .items_center()
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(1.))
                                            .child(
                                                div()
                                                    .text_size(px(PANEL_ROW_FONT_SIZE))
                                                    .line_height(px(PANEL_ROW_LINE_HEIGHT))
                                                    .truncate()
                                                    .text_color(palette.foreground)
                                                    .child(name.clone()),
                                            )
                                            .when_some(folder.clone(), |el, folder| {
                                                el.child(
                                                    div()
                                                        .text_size(px(CAPTION_FONT_SIZE))
                                                        .line_height(px(CAPTION_LINE_HEIGHT))
                                                        .truncate()
                                                        .text_color(palette.muted.alpha(0.8))
                                                        .child(folder),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(CAPTION_FONT_SIZE))
                                            .line_height(px(CAPTION_LINE_HEIGHT))
                                            .text_color(palette.muted.alpha(0.8))
                                            .child(size),
                                    ),
                            )
                            .child(artifact_row_actions(root, &relative, weak))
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
        let content = animate_list(
            motion_enabled,
            crate::motion::transition_id("wb-context-artifacts-list", "list", list_seq),
            content,
        );
        let footer = truncated.then(|| {
            div()
                .w_full()
                .flex_shrink_0()
                .px(px(8.))
                .py(px(4.))
                .text_size(px(CAPTION_FONT_SIZE))
                .line_height(px(CAPTION_LINE_HEIGHT))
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

    /// 「看板」页（对齐 Kettu `features/board/`）：
    /// 顶部固定可展开项目卡 + Git 卡片 + 终端卡片（运行中 / 已结束折叠区）+ 默认收起的会话切换区。
    /// 全部折叠区与箭头旋转均走 `FoldGlide` / `InterruptibleTransition` + `request_animation_frame()`。
    fn render_board_tab(
        &mut self,
        weak: &WeakEntity<Self>,
        root: &Path,
        window: &mut Window,
        palette: &TokenPalette,
        board_sample: crate::motion::FloatingBoardSample,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let now = Instant::now();
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let mut any_running = false;
        let is_dark = cx.theme().mode.is_dark();
        let card_bg = if is_dark {
            gpui::white().alpha(0.03)
        } else {
            gpui::black().alpha(0.025)
        };
        let card_border = palette.border.alpha(if is_dark { 0.35 } else { 0.45 });
        let chip_bg = if is_dark {
            gpui::white().alpha(0.06)
        } else {
            gpui::black().alpha(0.05)
        };
        let btn_bg = if is_dark {
            gpui::white().alpha(0.045)
        } else {
            gpui::black().alpha(0.035)
        };
        let btn_hover = if is_dark {
            gpui::white().alpha(0.09)
        } else {
            gpui::black().alpha(0.07)
        };
        let info_tint = cx.theme().info.alpha(0.14);
        let info_fg = cx.theme().info;
        let ok_fg = cx.theme().success;
        let ok_tint = ok_fg.alpha(0.14);
        let danger_fg = cx.theme().danger;
        let danger_tint = danger_fg.alpha(0.12);
        let danger_border = danger_fg.alpha(0.45);
        let ws_name = self
            .active_node()
            .map(|node| node.workspace.name.clone())
            .or_else(|| {
                root.file_name()
                    .and_then(|name| name.to_str())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "工作区".to_string());
        let ws_path_raw = root.to_string_lossy().to_string();
        let ws_path_short = super::workspace_hover::compact_display_path(&ws_path_raw);
        let ws_sessions = self
            .active_node()
            .map(|node| node.sessions.len())
            .unwrap_or(0);
        let is_repo = root.join(".git").exists();
        let git = self.context_panel.git.clone().unwrap_or_default();
        let branch = if is_repo {
            Some(git.branch.clone().unwrap_or_else(|| {
                if git.detached {
                    "HEAD (detached)".to_string()
                } else {
                    "HEAD".to_string()
                }
            }))
        } else {
            None
        };
        let mut changed_paths: BTreeSet<&str> = BTreeSet::new();
        for file in git.staged.iter().chain(git.unstaged.iter()) {
            changed_paths.insert(file.path.as_str());
        }
        let dirty_count = changed_paths.len();
        let staged_count = git.staged.len();

        let copied_recently = self
            .context_panel
            .board_ui
            .project_path_copied_at
            .is_some_and(|at| now.saturating_duration_since(at) < Duration::from_millis(1500));
        if copied_recently {
            window.request_animation_frame();
        }

        // 1. 项目卡（顶部固定，可折叠展开详情抽屉）。
        let (proj_running, proj_h, proj_op, proj_chev) =
            self.context_panel
                .board_ui
                .sync_section(BoardSectionKey::Project, now, reduce_motion);
        any_running |= proj_running;
        let proj_open = self.context_panel.board_ui.project_open;
        let weak_proj_toggle = weak.clone();
        let mut proj_tags = h_flex().flex_wrap().items_center().gap(px(5.)).child(
            div()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(5.))
                .bg(chip_bg)
                .text_size(px(10.5))
                .text_color(palette.muted)
                .child("本机 · 主工作区"),
        );
        if let Some(branch_name) = branch.as_ref() {
            proj_tags = proj_tags.child(
                h_flex()
                    .items_center()
                    .gap(px(3.))
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(5.))
                    .bg(chip_bg)
                    .text_size(px(11.))
                    .text_color(palette.foreground.alpha(0.85))
                    .child(
                        Icon::new(IconName::GitBranch)
                            .with_size(px(11.))
                            .text_color(palette.muted),
                    )
                    .child(branch_name.clone()),
            );
        }
        let proj_trigger = probe(
            v_flex()
                .id("wb-board-project-trigger")
                .w_full()
                .px(px(12.))
                .py(px(10.))
                .gap(px(6.))
                .cursor_pointer()
                .hover(move |style| style.bg(btn_hover))
                .on_click(move |_, _, cx| {
                    let _ = weak_proj_toggle.update(cx, |view, cx| {
                        view.context_panel.board_ui.toggle(BoardSectionKey::Project);
                        cx.notify();
                    });
                })
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(7.))
                        .child(
                            div()
                                .size(px(22.))
                                .flex_shrink_0()
                                .rounded(px(6.))
                                .bg(info_tint)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(IconName::Folder)
                                        .with_size(px(13.))
                                        .text_color(info_fg),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(13.5))
                                .line_height(px(18.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.foreground)
                                .child(ws_name),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(px(999.))
                                .bg(chip_bg)
                                .text_size(px(11.))
                                .text_color(palette.muted)
                                .child(format!("{ws_sessions} 会话")),
                        )
                        .child(
                            Icon::new(IconName::ChevronDown)
                                .with_size(px(13.))
                                .text_color(if proj_open {
                                    palette.foreground
                                } else {
                                    palette.muted
                                })
                                .rotate(gpui::radians(proj_chev * std::f32::consts::PI)),
                        ),
                )
                .child(proj_tags)
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .text_size(px(11.5))
                        .text_color(palette.muted)
                        .child(ws_path_short),
                ),
            "wb-board-project-trigger",
        );
        let weak_copy = weak.clone();
        let copy_path_val = ws_path_raw.clone();
        let weak_go_files = weak.clone();
        let weak_go_git = weak.clone();
        let weak_go_term = weak.clone();
        let proj_drawer_content = v_flex()
            .w_full()
            .px(px(12.))
            .pb(px(10.))
            .pt(px(2.))
            .gap(px(8.))
            .border_t_1()
            .border_color(palette.border.alpha(0.25))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(palette.muted)
                            .child(ws_path_raw),
                    )
                    .child(
                        Button::new("wb-board-copy-path")
                            .ghost()
                            .xsmall()
                            .label(if copied_recently {
                                "已复制"
                            } else {
                                "复制"
                            })
                            .icon(
                                Icon::new(if copied_recently {
                                    IconName::Check
                                } else {
                                    IconName::Copy
                                })
                                .with_size(px(12.)),
                            )
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    copy_path_val.clone(),
                                ));
                                let _ = weak_copy.update(cx, |view, cx| {
                                    view.context_panel.board_ui.project_path_copied_at =
                                        Some(Instant::now());
                                    cx.notify();
                                });
                            }),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap(px(6.))
                    .child(
                        Button::new("wb-board-open-files")
                            .ghost()
                            .xsmall()
                            .flex_1()
                            .label("文件")
                            .icon(Icon::new(IconName::Folder).with_size(px(12.)))
                            .on_click(move |_, _, cx| {
                                let _ = weak_go_files.update(cx, |view, cx| {
                                    view.switch_context_tab(ContextTab::Files, cx);
                                });
                            }),
                    )
                    .child(
                        Button::new("wb-board-open-git")
                            .ghost()
                            .xsmall()
                            .flex_1()
                            .label("Git")
                            .icon(Icon::new(IconName::GitBranch).with_size(px(12.)))
                            .on_click(move |_, _, cx| {
                                let _ = weak_go_git.update(cx, |view, cx| {
                                    view.switch_context_tab(ContextTab::Git, cx);
                                });
                            }),
                    )
                    .child(
                        Button::new("wb-board-open-term")
                            .ghost()
                            .xsmall()
                            .flex_1()
                            .label("终端")
                            .icon(Icon::new(IconName::Terminal).with_size(px(12.)))
                            .on_click(move |_, _, cx| {
                                let _ = weak_go_term.update(cx, |view, cx| {
                                    view.switch_context_tab(ContextTab::Terminal, cx);
                                });
                            }),
                    ),
            );
        let project_card = probe(
            v_flex()
                .id("wb-board-project-card")
                .w_full()
                .flex_shrink_0()
                .rounded(px(12.))
                .border_1()
                .border_color(card_border)
                .bg(card_bg)
                .overflow_hidden()
                .child(proj_trigger)
                .child(board_fold_body(
                    weak,
                    BoardSectionKey::Project,
                    proj_open,
                    proj_running,
                    proj_h,
                    proj_op,
                    proj_drawer_content.into_any_element(),
                )),
            "wb-board-project-card",
        );

        // 2. Git 卡片（对齐 Kettu `git-section.tsx`）。
        let (git_running, git_h, git_op, git_chev) =
            self.context_panel
                .board_ui
                .sync_section(BoardSectionKey::Git, now, reduce_motion);
        any_running |= git_running;
        let git_open = self.context_panel.board_ui.git_open;
        let weak_git_refresh = weak.clone();
        let weak_git_detail = weak.clone();
        let git_actions = h_flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(4.))
            .child(
                probe_dynamic(
                    icon_action("wb-board-git-refresh", IconName::RefreshCw, palette.muted),
                    || "wb-board-git-refresh".to_string(),
                )
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    let _ = weak_git_refresh.update(cx, |view, cx| {
                        if let Some(root) = panel_root(view) {
                            view.send_panel_cmd(EngineCmd::Git(GitCmd::Status {
                                root: root.clone(),
                            }));
                            view.send_panel_cmd(EngineCmd::Git(GitCmd::ListBranches { root }));
                        }
                        cx.notify();
                    });
                }),
            )
            .child(
                Button::new("wb-board-git-detail")
                    .ghost()
                    .xsmall()
                    .label("详情")
                    .on_click(move |_, _, cx| {
                        let _ = weak_git_detail.update(cx, |view, cx| {
                            view.switch_context_tab(ContextTab::Git, cx);
                        });
                    }),
            );
        let git_summary = if !is_repo {
            "当前不是 Git 仓库".to_string()
        } else {
            let mut parts = Vec::new();
            if dirty_count > 0 {
                parts.push(format!("{dirty_count} 处改动"));
            } else {
                parts.push("工作区干净".to_string());
            }
            if git.ahead > 0 {
                parts.push(format!("↑{}", git.ahead));
            }
            if git.behind > 0 {
                parts.push(format!("↓{}", git.behind));
            }
            parts.join(" · ")
        };
        type GridClick = Box<dyn Fn(&mut Window, &mut App)>;
        let git_grid_btn = |id: &'static str,
                            icon: IconName,
                            label: String,
                            enabled: bool,
                            on_click: GridClick| {
            let mut el = h_flex()
                .id(id)
                .flex_1()
                .min_w_0()
                .h(px(28.))
                .px(px(8.))
                .gap(px(5.))
                .items_center()
                .justify_center()
                .rounded(px(7.))
                .border_1()
                .border_color(card_border)
                .bg(btn_bg)
                .text_size(px(12.))
                .text_color(if enabled {
                    palette.foreground
                } else {
                    palette.muted.alpha(0.6)
                })
                .child(Icon::new(icon).with_size(px(12.)).text_color(if enabled {
                    palette.muted
                } else {
                    palette.muted.alpha(0.5)
                }))
                .child(div().truncate().child(label));
            if enabled {
                el = el
                    .cursor_pointer()
                    .hover(move |style| style.bg(btn_hover))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        on_click(window, cx);
                    });
            }
            el
        };
        let weak_stage = weak.clone();
        let weak_unstage = weak.clone();
        let weak_refresh2 = weak.clone();
        let weak_diff = weak.clone();
        let git_body = if !is_repo {
            div()
                .px(px(12.))
                .pb(px(10.))
                .text_size(px(12.))
                .text_color(palette.muted)
                .child("当前工作区不是 Git 仓库")
                .into_any_element()
        } else {
            v_flex()
                .w_full()
                .px(px(12.))
                .pb(px(10.))
                .gap(px(8.))
                .child(
                    v_flex()
                        .w_full()
                        .gap(px(2.))
                        .child(
                            h_flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    Icon::new(IconName::GitBranch)
                                        .with_size(px(13.))
                                        .text_color(info_fg),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(palette.foreground)
                                        .child(branch.unwrap_or_else(|| "HEAD".to_string())),
                                )
                                .child(
                                    div()
                                        .px(px(5.))
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(chip_bg)
                                        .text_size(px(10.5))
                                        .text_color(palette.muted)
                                        .child("主工作区"),
                                ),
                        )
                        .child(
                            div()
                                .pl(px(19.))
                                .text_size(px(11.5))
                                .text_color(palette.muted)
                                .child(git_summary),
                        ),
                )
                .child(
                    v_flex()
                        .w_full()
                        .gap(px(6.))
                        .child(
                            h_flex()
                                .w_full()
                                .gap(px(6.))
                                .child(git_grid_btn(
                                    "wb-board-git-stage",
                                    IconName::Plus,
                                    "暂存全部".to_string(),
                                    dirty_count > 0,
                                    Box::new(move |_, cx| {
                                        let _ = weak_stage.update(cx, |view, cx| {
                                            if let Some(root) = panel_root(view) {
                                                view.send_panel_cmd(EngineCmd::Git(
                                                    GitCmd::StageAll { root },
                                                ));
                                            }
                                            cx.notify();
                                        });
                                    }),
                                ))
                                .child(git_grid_btn(
                                    "wb-board-git-unstage",
                                    IconName::Minus,
                                    "取消暂存".to_string(),
                                    staged_count > 0,
                                    Box::new(move |_, cx| {
                                        let _ = weak_unstage.update(cx, |view, cx| {
                                            if let Some(root) = panel_root(view) {
                                                view.send_panel_cmd(EngineCmd::Git(
                                                    GitCmd::UnstageAll { root },
                                                ));
                                            }
                                            cx.notify();
                                        });
                                    }),
                                )),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .gap(px(6.))
                                .child(git_grid_btn(
                                    "wb-board-git-sync",
                                    IconName::RefreshCw,
                                    "刷新状态".to_string(),
                                    true,
                                    Box::new(move |_, cx| {
                                        let _ = weak_refresh2.update(cx, |view, cx| {
                                            if let Some(root) = panel_root(view) {
                                                view.send_panel_cmd(EngineCmd::Git(
                                                    GitCmd::Status { root: root.clone() },
                                                ));
                                                view.send_panel_cmd(EngineCmd::Git(
                                                    GitCmd::ListBranches { root },
                                                ));
                                            }
                                            cx.notify();
                                        });
                                    }),
                                ))
                                .child(git_grid_btn(
                                    "wb-board-git-diff",
                                    IconName::FileDiff,
                                    if dirty_count > 0 {
                                        format!("Diff · {dirty_count}")
                                    } else {
                                        "Diff".to_string()
                                    },
                                    true,
                                    Box::new(move |_, cx| {
                                        let _ = weak_diff.update(cx, |view, cx| {
                                            view.switch_context_tab(ContextTab::Git, cx);
                                        });
                                    }),
                                )),
                        ),
                )
                .into_any_element()
        };
        let git_card = probe(
            v_flex()
                .id("wb-board-git")
                .w_full()
                .flex_shrink_0()
                .rounded(px(12.))
                .border_1()
                .border_color(card_border)
                .bg(card_bg)
                .overflow_hidden()
                .child(board_section_header(
                    "wb-board-git-toggle",
                    "Git",
                    git_chev,
                    git_actions.into_any_element(),
                    palette,
                    {
                        let weak = weak.clone();
                        move |_, cx| {
                            let _ = weak.update(cx, |view, cx| {
                                view.context_panel.board_ui.toggle(BoardSectionKey::Git);
                                cx.notify();
                            });
                        }
                    },
                ))
                .child(board_fold_body(
                    weak,
                    BoardSectionKey::Git,
                    git_open,
                    git_running,
                    git_h,
                    git_op,
                    git_body,
                )),
            "wb-board-git",
        );

        // 3. 终端卡片（运行中 + 可折叠「已结束 · N」）。
        let terminals = self.panel_terminals();
        let running_terms: Vec<_> = terminals.iter().filter(|term| term.running).collect();
        let ended_terms: Vec<_> = terminals.iter().filter(|term| !term.running).collect();
        let (term_running, term_h, term_op, term_chev) =
            self.context_panel
                .board_ui
                .sync_section(BoardSectionKey::Terminal, now, reduce_motion);
        any_running |= term_running;
        let term_open = self.context_panel.board_ui.terminal_open;
        let (ended_running, ended_h, ended_op, ended_chev) = self
            .context_panel
            .board_ui
            .sync_section(BoardSectionKey::TerminalEnded, now, reduce_motion);
        any_running |= ended_running;
        let ended_open = self.context_panel.board_ui.terminal_ended_open;

        let weak_new_term = weak.clone();
        let term_header_action = Button::new("wb-board-term-new")
            .ghost()
            .xsmall()
            .label("新建")
            .icon(Icon::new(IconName::Plus).with_size(px(12.)))
            .on_click(move |_, window, cx| {
                let _ = weak_new_term.update(cx, |view, cx| view.panel_new_terminal(window, cx));
            });

        let mut term_body = v_flex().w_full().px(px(8.)).pb(px(8.)).gap(px(4.));
        if running_terms.is_empty() && ended_terms.is_empty() {
            term_body = term_body.child(
                div()
                    .px(px(4.))
                    .py(px(6.))
                    .text_size(px(12.))
                    .text_color(palette.muted)
                    .child("暂无运行中的终端"),
            );
        } else {
            for term in running_terms {
                let idx = term.index;
                let stop_idx = term.index;
                let weak_open = weak.clone();
                let weak_stop = weak.clone();
                term_body = term_body.child(
                    h_flex()
                        .id(SharedString::from(format!("wb-board-term-run-{idx}")))
                        .w_full()
                        .px(px(6.))
                        .py(px(6.))
                        .gap(px(8.))
                        .items_center()
                        .rounded(px(7.))
                        .cursor_pointer()
                        .hover(move |style| style.bg(btn_hover))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            let _ = weak_open.update(cx, |view, cx| {
                                view.panel_activate_terminal(idx, window, cx);
                            });
                        })
                        .child(
                            Icon::new(IconName::Terminal)
                                .with_size(px(14.))
                                .text_color(ok_fg),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.foreground)
                                .child(term.title.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(ok_tint)
                                .text_size(px(10.5))
                                .text_color(ok_fg)
                                .child("运行"),
                        )
                        .child(
                            h_flex()
                                .id(SharedString::from(format!("wb-board-term-stop-{stop_idx}")))
                                .flex_shrink_0()
                                .h(px(20.))
                                .px(px(6.5))
                                .gap(px(4.))
                                .items_center()
                                .rounded(px(5.))
                                .border_1()
                                .border_color(danger_border)
                                .bg(danger_tint)
                                .text_size(px(11.))
                                .text_color(danger_fg)
                                .cursor_pointer()
                                .hover(move |style| style.bg(danger_fg.alpha(0.20)))
                                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                    cx.stop_propagation();
                                    let _ = weak_stop.update(cx, |view, cx| {
                                        view.close_terminal(stop_idx, window, cx);
                                    });
                                })
                                .child(
                                    Icon::new(IconName::Square)
                                        .with_size(px(9.))
                                        .text_color(danger_fg),
                                )
                                .child("停止"),
                        ),
                );
            }
            if !ended_terms.is_empty() {
                let ended_count = ended_terms.len();
                let mut ended_rows = v_flex().w_full().gap(px(2.)).pt(px(2.));
                for term in ended_terms {
                    let idx = term.index;
                    let weak_open = weak.clone();
                    ended_rows = ended_rows.child(
                        h_flex()
                            .id(SharedString::from(format!("wb-board-term-end-{idx}")))
                            .w_full()
                            .px(px(8.))
                            .py(px(5.))
                            .gap(px(8.))
                            .items_center()
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(move |style| style.bg(btn_hover))
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                let _ = weak_open.update(cx, |view, cx| {
                                    view.panel_activate_terminal(idx, window, cx);
                                });
                            })
                            .child(
                                Icon::new(IconName::Terminal)
                                    .with_size(px(13.))
                                    .text_color(palette.muted),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(palette.muted)
                                    .child(term.title.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.))
                                    .text_color(palette.muted.alpha(0.75))
                                    .child("已结束"),
                            ),
                    );
                }
                let weak_ended = weak.clone();
                term_body = term_body
                    .child(
                        h_flex()
                            .id("wb-board-term-ended-toggle")
                            .w_full()
                            .px(px(6.))
                            .py(px(5.))
                            .gap(px(6.))
                            .items_center()
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(move |style| style.bg(btn_hover))
                            .on_click(move |_, _, cx| {
                                let _ = weak_ended.update(cx, |view, cx| {
                                    view.context_panel
                                        .board_ui
                                        .toggle(BoardSectionKey::TerminalEnded);
                                    cx.notify();
                                });
                            })
                            .child(
                                div()
                                    .size(px(6.))
                                    .rounded(px(999.))
                                    .bg(palette.muted.alpha(0.6)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(12.))
                                    .text_color(palette.muted)
                                    .child(format!("已结束 · {ended_count}")),
                            )
                            .child(
                                Icon::new(IconName::ChevronRight)
                                    .with_size(px(12.))
                                    .text_color(palette.muted)
                                    .rotate(gpui::radians(
                                        ended_chev * std::f32::consts::FRAC_PI_2,
                                    )),
                            ),
                    )
                    .child(board_fold_body(
                        weak,
                        BoardSectionKey::TerminalEnded,
                        ended_open,
                        ended_running,
                        ended_h,
                        ended_op,
                        ended_rows.into_any_element(),
                    ));
            }
        }
        let terminal_card = probe(
            v_flex()
                .id("wb-board-terminal")
                .w_full()
                .flex_shrink_0()
                .rounded(px(12.))
                .border_1()
                .border_color(card_border)
                .bg(card_bg)
                .overflow_hidden()
                .child(board_section_header(
                    "wb-board-terminal-toggle",
                    "终端",
                    term_chev,
                    term_header_action.into_any_element(),
                    palette,
                    {
                        let weak = weak.clone();
                        move |_, cx| {
                            let _ = weak.update(cx, |view, cx| {
                                view.context_panel
                                    .board_ui
                                    .toggle(BoardSectionKey::Terminal);
                                cx.notify();
                            });
                        }
                    },
                ))
                .child(board_fold_body(
                    weak,
                    BoardSectionKey::Terminal,
                    term_open,
                    term_running,
                    term_h,
                    term_op,
                    term_body.into_any_element(),
                )),
            "wb-board-terminal",
        );

        if any_running {
            window.request_animation_frame();
        }

        // 对齐 Kettu `FloatingBoardRail`：三张独立悬浮卡片（项目 / Git / 终端），无第 4 张会话卡。
        // 开合期间按自上而下展开（0/35/70ms）、自下而上收起（70/35/0ms）交错滑行与淡入淡出。
        let target_width = self.context_panel_width(cx);
        let wrapper_open = board_sample.wrapper_open;
        let glide_card = |index: usize, card: AnyElement| -> AnyElement {
            let (offset_x, opacity) = if !board_sample.running && board_sample.open {
                (0.0, 1.0)
            } else {
                (
                    target_width * (wrapper_open - board_sample.card_pos[index]).max(0.0),
                    board_sample.card_opacity[index],
                )
            };
            div()
                .relative()
                .left(px(offset_x))
                .w_full()
                .flex_shrink_0()
                .opacity(opacity)
                .child(card)
                .into_any_element()
        };
        div()
            .id("wb-board-scroll")
            .h_full()
            .min_w_0()
            .w_full()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .w_full()
                    .p(px(12.))
                    .gap(px(10.))
                    .child(glide_card(0, project_card.into_any_element()))
                    .child(glide_card(1, git_card.into_any_element()))
                    .child(glide_card(2, terminal_card.into_any_element())),
            )
            .into_any_element()
    }

    /// 「终端」页：列出工作台终端并直接内嵌显示活跃终端；底部抽屉按需通过顶栏按钮切换。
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
                    .text_size(px(CAPTION_FONT_SIZE))
                    .line_height(px(CAPTION_LINE_HEIGHT))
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
                                .text_size(px(SMALL_FONT_SIZE))
                                .line_height(px(CONTROL_LINE_HEIGHT))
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
                let row_active_bg = palette.foreground.alpha(0.075);
                let row_hover_bg = palette.foreground.alpha(0.045);
                probe_dynamic(
                    h_flex()
                        .id(("wb-context-terminal-row", index))
                        .h(px(30.))
                        .w_full()
                        .px(px(8.))
                        .gap(px(6.))
                        .items_center()
                        .flex_shrink_0()
                        .rounded(px(8.))
                        .cursor_pointer()
                        .when(active, |el| el.bg(row_active_bg))
                        .hover(move |style| style.bg(row_hover_bg))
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
                                .text_size(px(PANEL_ROW_FONT_SIZE))
                                .line_height(px(PANEL_ROW_LINE_HEIGHT))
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
                                .text_size(px(CAPTION_FONT_SIZE))
                                .line_height(px(CAPTION_LINE_HEIGHT))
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
        let inline_surface = (!drawer_open)
            .then(|| self.render_active_terminal_surface(weak, cx))
            .flatten();
        let list = if inline_surface.is_some() {
            list.flex_none().max_h(px(120.))
        } else {
            list
        };
        v_flex()
            .h_full()
            .min_w_0()
            .child(head)
            .child(list)
            .when_some(inline_surface, |el, surface| {
                el.child(probe_dynamic(
                    div()
                        .id("wb-context-terminal-surface")
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .border_t_1()
                        .border_color(palette.border.alpha(0.4))
                        .child(surface),
                    || "wb-context-terminal-surface".to_string(),
                ))
            })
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
                    .text_size(px(SMALL_FONT_SIZE))
                    .line_height(px(CONTROL_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_MEDIUM))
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

/// 目录树渲染所需的只读快照（已排序的目录项 + 展开集合 + 工作区根）。
struct TreeRows<'a> {
    nodes: &'a HashMap<String, Vec<DirEntryView>>,
    expanded: &'a BTreeSet<String>,
    root: &'a Path,
}

/// 目录树一行（递归展开）。
/// 估算子树在完全展开时的近似高度，用于 `overflow_hidden` 双向展开 / 收起高度裁切。
fn estimate_subtree_height(
    nodes: &HashMap<String, Vec<DirEntryView>>,
    expanded: &BTreeSet<String>,
    dir_path: &str,
) -> f32 {
    let Some(children) = nodes.get(dir_path) else {
        return 0.0;
    };
    let mut h = 0.0f32;
    for child in children {
        h += ROW_HEIGHT;
        if child.is_dir && expanded.contains(&child.path) {
            h += estimate_subtree_height(nodes, expanded, &child.path);
        }
    }
    h
}

#[allow(clippy::too_many_arguments)]
fn push_tree_row(
    tree: &TreeRows<'_>,
    entry: &DirEntryView,
    depth: usize,
    weak: &WeakEntity<WorkbenchView>,
    palette: &TokenPalette,
    motion_enabled: bool,
    now: Instant,
    dir_presence: &mut BTreeMap<String, crate::motion::PresenceTransition>,
    any_running: &mut bool,
    rows: &mut Vec<AnyElement>,
) {
    let is_open = tree.expanded.contains(&entry.path);
    let loaded = !entry.is_dir || tree.nodes.contains_key(&entry.path);
    let visual_open = is_open && loaded;
    let (mounted, progress) = if entry.is_dir {
        let state = dir_presence.entry(entry.path.clone()).or_insert_with(|| {
            crate::motion::PresenceTransition::new(visual_open, crate::motion::DURATION_RISE)
        });
        state.set_open(visual_open, now, !motion_enabled);
        if state.is_running(now) {
            *any_running = true;
        }
        (visual_open || state.is_mounted(now), state.progress(now))
    } else {
        (false, 0.0)
    };
    let icon = if entry.is_dir {
        folder_icon(progress, palette)
    } else {
        file_type_badge(&entry.name, palette)
    };
    let path = PathBuf::from(&entry.path);
    let is_dir = entry.is_dir;
    let name = entry.name.clone();
    let weak_row = weak.clone();
    let row_text_color = if is_dir {
        palette.muted.alpha(0.95)
    } else {
        palette.foreground
    };
    let row_hover_bg = palette.foreground.alpha(0.045);
    let row_hover_fg = palette.foreground;
    // 把点击热区包在图标 + 名称整段上（而非仅文字 div），点左侧箭头或行内空白都能展开/打开；
    // 文件右侧 `row_actions` 保持独立，避免点 `...` 误触打开文件。
    let hit = h_flex()
        .flex_1()
        .h_full()
        .min_w_0()
        .gap(px(6.))
        .items_center()
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            let path = path.clone();
            let _ = weak_row.update(cx, |view, cx| {
                if is_dir {
                    let key = path.to_string_lossy().into_owned();
                    if view.context_panel.expanded.contains(&key) {
                        view.context_panel.expanded.remove(&key);
                    } else {
                        view.context_panel.expanded.insert(key.clone());
                        let loaded = view
                            .context_panel
                            .nodes
                            .get(&key)
                            .is_some_and(|entries| !entries.is_empty());
                        if !loaded {
                            if let Some(root) = panel_root(view) {
                                view.send_panel_cmd(EngineCmd::Workspace(WorkspaceCmd::ListDir {
                                    root,
                                    path: key,
                                }));
                            }
                        }
                    }
                } else {
                    view.open_file_in_panel(path.clone(), cx);
                }
                cx.notify();
            });
        })
        .child(icon)
        .child(div().flex_1().min_w_0().truncate().child(name));
    let mut row = h_flex()
        .id(SharedString::from(format!("wb-file-row-{}", entry.path)))
        .group("wb-file-row")
        .h(px(ROW_HEIGHT))
        .w_full()
        .pl(px(8. + depth as f32 * 12.))
        .pr(px(6.))
        .gap(px(6.))
        .items_center()
        .flex_shrink_0()
        .rounded(px(7.))
        .text_size(px(PANEL_ROW_FONT_SIZE))
        .line_height(px(PANEL_ROW_LINE_HEIGHT))
        .text_color(row_text_color)
        .hover(move |style| style.bg(row_hover_bg).text_color(row_hover_fg))
        .child(hit);
    if !entry.is_dir {
        row = row.child(row_actions(tree.root, &entry.path, weak, palette));
    }
    rows.push(row.into_any_element());
    if entry.is_dir && mounted {
        let mut children_rows: Vec<AnyElement> = Vec::new();
        for child in tree
            .nodes
            .get(&entry.path)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .to_vec()
        {
            push_tree_row(
                tree,
                &child,
                depth + 1,
                weak,
                palette,
                motion_enabled,
                now,
                dir_presence,
                any_running,
                &mut children_rows,
            );
        }
        if !children_rows.is_empty() {
            if progress >= 0.999 {
                rows.extend(children_rows);
            } else {
                let est_h =
                    estimate_subtree_height(tree.nodes, tree.expanded, &entry.path).max(ROW_HEIGHT);
                rows.push(
                    v_flex()
                        .w_full()
                        .flex_shrink_0()
                        .overflow_hidden()
                        .h(px(est_h * progress))
                        .opacity(crate::motion::presence_opacity(progress))
                        .children(children_rows)
                        .into_any_element(),
                );
            }
        }
    }
}

/// 过滤结果一行（平铺）。
fn push_filter_row(
    root: &Path,
    row: &FileListRow,
    weak: &WeakEntity<WorkbenchView>,
    palette: &TokenPalette,
    rows: &mut Vec<AnyElement>,
) {
    let weak_row = weak.clone();
    let path = root.join(&row.relative);
    let path_for_open = path.clone();
    let row_id = SharedString::from(format!("wb-file-filter-row-{}", row.relative));
    let label = row.relative.clone();
    let row_hover_bg = palette.foreground.alpha(0.045);
    rows.push(
        h_flex()
            .id(row_id)
            .group("wb-file-row")
            .h(px(ROW_HEIGHT))
            .w_full()
            .pl(px(8.))
            .pr(px(6.))
            .gap(px(6.))
            .items_center()
            .flex_shrink_0()
            .rounded(px(7.))
            .text_size(px(PANEL_ROW_FONT_SIZE))
            .line_height(px(PANEL_ROW_LINE_HEIGHT))
            .text_color(palette.foreground)
            .hover(move |style| style.bg(row_hover_bg))
            .child(
                h_flex()
                    .flex_1()
                    .h_full()
                    .min_w_0()
                    .gap(px(6.))
                    .items_center()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        let path = path_for_open.clone();
                        let _ = weak_row.update(cx, |view, cx| {
                            view.open_file_in_panel(path.clone(), cx);
                        });
                    })
                    .child(file_type_badge(&row.name, palette))
                    .child(div().flex_1().min_w_0().truncate().child(label)),
            )
            .child(row_actions(root, &path.to_string_lossy(), weak, palette))
            .into_any_element(),
    );
}

/// 文件行尾操作：重命名 / 复制路径 / 在系统中显示 / 刷新列表 / 删除。
fn row_actions(
    root: &Path,
    path: &str,
    weak: &WeakEntity<WorkbenchView>,
    _palette: &TokenPalette,
) -> AnyElement {
    let path_owned = path.to_string();
    let relative = clipboard_relative_path(root, Path::new(path));
    let weak_rename = weak.clone();
    let weak_reveal = weak.clone();
    let weak_refresh = weak.clone();
    let weak_delete = weak.clone();
    div()
        .flex_shrink_0()
        .opacity(0.0)
        .group_hover("wb-file-row", |style| style.opacity(1.0))
        .child(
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
                                view.context_panel.name_mode =
                                    Some(NameMode::Rename(PathBuf::from(&path)));
                                view.begin_name_input(value, window, cx);
                            });
                        })
                    };
                    let copy = {
                        let relative = relative.clone();
                        PopupMenuItem::new("复制路径").on_click(move |_, window, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(relative.clone()));
                            notify_path_copied(window, cx, &relative);
                        })
                    };
                    let reveal = {
                        let weak = weak_reveal.clone();
                        let path = path_owned.clone();
                        PopupMenuItem::new("在系统中显示").on_click(move |_, _, cx| {
                            let path = PathBuf::from(&path);
                            let _ = weak.update(cx, |view, cx| view.reveal_in_system(path, cx));
                        })
                    };
                    let refresh = {
                        let weak = weak_refresh.clone();
                        PopupMenuItem::new("刷新列表").on_click(move |_, _, cx| {
                            let _ = weak.update(cx, |view, cx| {
                                view.reload_panel_dirs();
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
                    menu.item(rename)
                        .item(copy)
                        .item(reveal)
                        .item(refresh)
                        .item(delete)
                }),
        )
        .into_any_element()
}

/// 产物行尾操作：复制路径 / 在系统中显示 / 刷新列表。
fn artifact_row_actions(
    root: &Path,
    relative: &str,
    weak: &WeakEntity<WorkbenchView>,
) -> AnyElement {
    let root = root.to_path_buf();
    let relative = relative.to_string();
    let weak_reveal = weak.clone();
    let weak_refresh = weak.clone();
    div()
        .flex_shrink_0()
        .opacity(0.0)
        .group_hover("wb-artifact-row", |style| style.opacity(1.0))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            Button::new(SharedString::from(format!("wb-artifact-more-{relative}")))
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::Ellipsis).size_3())
                .dropdown_menu(move |menu, _, _| {
                    let copy = {
                        let relative = relative.clone();
                        PopupMenuItem::new("复制路径").on_click(move |_, window, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(relative.clone()));
                            notify_path_copied(window, cx, &relative);
                        })
                    };
                    let reveal = {
                        let weak = weak_reveal.clone();
                        let root = root.clone();
                        let relative = relative.clone();
                        PopupMenuItem::new("在系统中显示").on_click(move |_, _, cx| {
                            let path = root.join(&relative);
                            let _ = weak.update(cx, |view, cx| view.reveal_in_system(path, cx));
                        })
                    };
                    let refresh = {
                        let weak = weak_refresh.clone();
                        PopupMenuItem::new("刷新列表").on_click(move |_, _, cx| {
                            let _ = weak.update(cx, |view, cx| view.scan_artifacts(cx));
                        })
                    };
                    menu.item(copy).item(reveal).item(refresh)
                }),
        )
        .into_any_element()
}

/// 列表排序控件：三个主键按钮，当前主键后带升降序箭头；点同一主键翻转方向。
/// 排序胶囊各槽位 `(left, width)`，供滑行底板连续插值。
fn sort_slot_rect(pos: f32) -> (f32, f32) {
    const SLOTS: [(f32, f32); 3] = [(0.0, 52.0), (54.0, 52.0), (108.0, 76.0)];
    let clamped = pos.clamp(0.0, 2.0);
    let idx = clamped.floor() as usize;
    if idx >= 2 {
        return SLOTS[2];
    }
    let t = clamped - idx as f32;
    let (l0, w0) = SLOTS[idx];
    let (l1, w1) = SLOTS[idx + 1];
    (l0 + (l1 - l0) * t, w0 + (w1 - w0) * t)
}

fn sort_controls(
    weak: &WeakEntity<WorkbenchView>,
    target: ListTarget,
    sort: ListSort,
    glide_pos: f32,
    palette: &TokenPalette,
) -> AnyElement {
    const WIDTHS: [f32; 3] = [52.0, 52.0, 76.0];
    let (pill_left, pill_width) = sort_slot_rect(glide_pos);
    let active_bg = palette.foreground.alpha(0.075);
    let hover_bg = palette.foreground.alpha(0.045);
    let mut row = h_flex().relative().items_center().gap(px(2.)).child(
        div()
            .absolute()
            .top(px(0.))
            .bottom(px(0.))
            .left(px(pill_left))
            .w(px(pill_width))
            .rounded(px(6.))
            .bg(active_bg),
    );
    for (idx, key) in ListSortKey::ALL.into_iter().enumerate() {
        let active = sort.key == key;
        let weak = weak.clone();
        // 箭头槽位常驻（非激活时透明），切换选中项时文字零位移。
        let button = div()
            .id(SharedString::from(format!(
                "wb-context-sort-{}-{}",
                target.key(),
                key.key()
            )))
            .relative()
            .w(px(WIDTHS[idx]))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(3.))
            .py(px(2.))
            .rounded(px(6.))
            .text_size(px(CAPTION_FONT_SIZE))
            .line_height(px(CAPTION_LINE_HEIGHT))
            .cursor_pointer()
            .when(active, |el| {
                el.font_weight(FontWeight(WEIGHT_MEDIUM))
                    .text_color(palette.foreground)
            })
            .when(!active, |el| {
                el.text_color(palette.muted)
                    .hover(move |style| style.bg(hover_bg).text_color(palette.foreground))
            })
            .child(key.label())
            .child(
                div()
                    .w(px(10.))
                    .h(px(10.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(if active { 1.0 } else { 0.0 })
                    .child(
                        Icon::new(sort.direction.icon())
                            .with_size(px(10.))
                            .text_color(palette.foreground),
                    ),
            )
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                let _ = weak.update(cx, |view, cx| view.toggle_list_sort(target, key, cx));
            });
        row = row.child(button);
    }
    row.into_any_element()
}

/// 搜索框清空按钮（查询非空时显示）。
fn clear_filter_button(
    weak: &WeakEntity<WorkbenchView>,
    target: ListTarget,
    palette: &TokenPalette,
) -> AnyElement {
    let weak = weak.clone();
    icon_action(
        SharedString::from(format!("wb-context-{}-clear", target.key())),
        IconName::X,
        palette.muted,
    )
    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
        let _ = weak.update(cx, |view, cx| view.clear_list_filter(target, window, cx));
    })
    .into_any_element()
}

/// 有限的列表入场动画（过滤 / 排序变化时重新起跑）；reduce_motion 时直接返回原元素。
fn animate_list(motion_enabled: bool, id: ElementId, child: AnyElement) -> AnyElement {
    let wrapper = div().flex_1().min_h_0().w_full().child(child);
    if motion_enabled {
        wrapper
            .with_animation(
                id,
                Animation::new(crate::motion::DURATION_FAST).with_easing(crate::motion::ease_out),
                |this, delta| {
                    this.opacity(crate::motion::enter_opacity(delta))
                        .pt(crate::motion::enter_offset(delta))
                },
            )
            .into_any_element()
    } else {
        wrapper.into_any_element()
    }
}

/// Git 文件列表（已暂存 / 更改）。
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
                        .text_size(px(PANEL_ROW_FONT_SIZE))
                        .line_height(px(PANEL_ROW_LINE_HEIGHT))
                        .text_color(palette.foreground)
                        .child(branch),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(CAPTION_FONT_SIZE))
                        .line_height(px(CAPTION_LINE_HEIGHT))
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
                        .text_size(px(CAPTION_FONT_SIZE))
                        .line_height(px(CODE_ROW_HEIGHT))
                        .text_color(palette.muted.alpha(0.45))
                        .child((index + 1).to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_nowrap()
                        .font(mono_font())
                        .text_size(px(SMALL_FONT_SIZE))
                        .line_height(px(CODE_ROW_HEIGHT))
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

/// 工作区路径缺失时的友好提示。
const WORKSPACE_MISSING_HINT: &str = "请确认项目仍在原位置，或在左侧重新选择工作区";

/// 工作区根目录不存在时的友好空态：标题 + 说明，刷新按钮保留在页头。
fn missing_workspace_state(path: &str, palette: &TokenPalette) -> AnyElement {
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_2()
        .px(px(16.))
        .py(px(24.))
        .child(
            Icon::new(IconName::FolderX)
                .with_size(px(22.))
                .text_color(palette.warning),
        )
        .child(
            div()
                .w_full()
                .text_center()
                .text_size(px(PANEL_ROW_FONT_SIZE))
                .line_height(px(PANEL_ROW_LINE_HEIGHT))
                .text_color(palette.foreground)
                .child(format!("工作区路径不存在或无法访问：{path}")),
        )
        .child(
            div()
                .w_full()
                .text_center()
                .text_size(px(SMALL_FONT_SIZE))
                .line_height(px(CONTROL_LINE_HEIGHT))
                .text_color(palette.muted)
                .child(WORKSPACE_MISSING_HINT),
        )
        .into_any_element()
}

/// Git 页空态。
fn centered_hint(text: &str, palette: &TokenPalette) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(SMALL_FONT_SIZE))
        .line_height(px(CONTROL_LINE_HEIGHT))
        .text_color(palette.muted.alpha(0.7))
        .child(text.to_string())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::{
        artifact_rows, classify_workspace_error, clipboard_relative_path, collect_board_rows,
        file_kind, filter_and_sort_file_rows, is_not_found_error, reconcile_opened_file,
        reveal_command, sort_file_rows, sort_tree_entries, stash_for_reset, BoardRow, ContextTab,
        DirtyBuffer, DirtyBufferStore, EntryMeta, FileKind, FileListRow, ListSort, ListSortKey,
        OpenDoc, PanelError, SortDirection, WORKSPACE_MISSING_HINT,
    };
    use crate::shell::pages::{scan_workspace_artifacts, ArtifactEntry};
    use agents_db::{Session, SessionStatus, Workspace};
    use melody_engine::DirEntryView;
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
                ContextTab::Swarm,
                ContextTab::Terminal,
            ]
        );
        let labels: Vec<&str> = ContextTab::ALL.iter().map(|tab| tab.label()).collect();
        assert_eq!(
            labels,
            vec!["文件", "代码", "Git", "产物", "看板", "协作", "终端"]
        );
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
        assert_eq!(main.name, "main.rs");
        assert_eq!(main.folder.as_deref(), Some("src"));
        assert_eq!(main.size_bytes, 12);
        assert!(main.modified_ms > 0);
        let readme = rows
            .iter()
            .find(|row| row.relative == "README.md")
            .expect("应扫描到 README.md");
        assert_eq!(readme.name, "README.md");
        assert_eq!(readme.folder, None);
        assert_eq!(readme.size_bytes, 5);
        assert!(readme.modified_ms > 0);
    }

    fn row(relative: &str, size_bytes: u64, modified_ms: i64) -> FileListRow {
        let (folder, name) = super::split_relative(relative);
        FileListRow {
            relative: relative.to_string(),
            name,
            folder,
            size_bytes,
            modified_ms,
        }
    }

    fn relatives(rows: &[FileListRow]) -> Vec<&str> {
        rows.iter().map(|row| row.relative.as_str()).collect()
    }

    #[test]
    fn file_rows_filter_matches_case_insensitive_name_and_path() {
        let rows = vec![
            row("src/App.tsx", 300, 10),
            row("src/lib.rs", 100, 30),
            row("docs/readme.md", 200, 20),
        ];
        let name_match = filter_and_sort_file_rows(rows.clone(), "APP.TS", ListSort::FILES_DEFAULT);
        assert_eq!(relatives(&name_match), vec!["src/App.tsx"]);

        let path_match = filter_and_sort_file_rows(rows.clone(), "DOCS\\", ListSort::FILES_DEFAULT);
        assert_eq!(relatives(&path_match), vec!["docs/readme.md"]);

        let folder_match =
            filter_and_sort_file_rows(rows.clone(), "  SRC ", ListSort::FILES_DEFAULT);
        assert_eq!(relatives(&folder_match), vec!["src/App.tsx", "src/lib.rs"]);

        let all = filter_and_sort_file_rows(rows.clone(), "", ListSort::FILES_DEFAULT);
        assert_eq!(all.len(), 3);

        let none = filter_and_sort_file_rows(rows, "does-not-exist", ListSort::FILES_DEFAULT);
        assert!(none.is_empty(), "无匹配时返回空列表");
    }

    #[test]
    fn file_rows_sort_by_name_size_and_modified_with_deterministic_tiebreak() {
        let mut rows = vec![
            row("b/same.txt", 50, 100),
            row("a/same.txt", 50, 100),
            row("z/large.txt", 900, 50),
            row("m/old.txt", 10, 5),
        ];
        sort_file_rows(
            &mut rows,
            ListSort {
                key: ListSortKey::Name,
                direction: SortDirection::Asc,
            },
        );
        assert_eq!(
            relatives(&rows),
            vec!["z/large.txt", "m/old.txt", "a/same.txt", "b/same.txt"],
            "名称升序：large < old < same，同名按路径升序"
        );

        let mut desc = vec![
            row("b.txt", 50, 100),
            row("a.txt", 50, 100),
            row("c.txt", 900, 50),
        ];
        sort_file_rows(
            &mut desc,
            ListSort {
                key: ListSortKey::Size,
                direction: SortDirection::Desc,
            },
        );
        assert_eq!(relatives(&desc), vec!["c.txt", "a.txt", "b.txt"]);

        let mut by_size = vec![
            row("b.txt", 50, 100),
            row("a.txt", 50, 100),
            row("c.txt", 900, 50),
        ];
        sort_file_rows(
            &mut by_size,
            ListSort {
                key: ListSortKey::Size,
                direction: SortDirection::Asc,
            },
        );
        assert_eq!(relatives(&by_size), vec!["a.txt", "b.txt", "c.txt"]);

        let mut recent = vec![
            row("b.txt", 1, 100),
            row("c.txt", 1, 300),
            row("a.txt", 1, 100),
        ];
        sort_file_rows(&mut recent, ListSort::ARTIFACTS_DEFAULT);
        assert_eq!(
            relatives(&recent),
            vec!["c.txt", "a.txt", "b.txt"],
            "默认按修改时间倒序，同时间按路径升序"
        );
    }

    #[test]
    fn list_sort_toggle_flips_direction_and_resets_on_new_key() {
        let mut sort = ListSort::FILES_DEFAULT;
        assert_eq!(sort.key, ListSortKey::Name);
        assert_eq!(sort.direction, SortDirection::Asc);
        sort.toggle_key(ListSortKey::Name);
        assert_eq!(sort.direction, SortDirection::Desc);
        sort.toggle_key(ListSortKey::Size);
        assert_eq!(sort.key, ListSortKey::Size);
        assert_eq!(sort.direction, SortDirection::Desc);
        sort.toggle_key(ListSortKey::Modified);
        assert_eq!(sort.key, ListSortKey::Modified);
        assert_eq!(sort.direction, SortDirection::Desc);
    }

    #[test]
    fn tree_entries_sort_directories_first_and_tiebreak_by_path() {
        let mut entries = vec![
            DirEntryView {
                name: "b.txt".to_string(),
                path: "/ws/b.txt".to_string(),
                is_dir: false,
            },
            DirEntryView {
                name: "sub".to_string(),
                path: "/ws/sub".to_string(),
                is_dir: true,
            },
            DirEntryView {
                name: "a.txt".to_string(),
                path: "/ws/a.txt".to_string(),
                is_dir: false,
            },
        ];
        let mut cache = HashMap::new();
        sort_tree_entries(
            &mut entries,
            std::path::Path::new("/ws"),
            ListSort::FILES_DEFAULT,
            &mut cache,
        );
        let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, vec!["sub", "a.txt", "b.txt"]);

        cache.insert(
            "/ws/sub".to_string(),
            EntryMeta {
                size_bytes: 1,
                modified_ms: 5,
            },
        );
        cache.insert(
            "/ws/a.txt".to_string(),
            EntryMeta {
                size_bytes: 30,
                modified_ms: 1,
            },
        );
        cache.insert(
            "/ws/b.txt".to_string(),
            EntryMeta {
                size_bytes: 30,
                modified_ms: 9,
            },
        );
        sort_tree_entries(
            &mut entries,
            std::path::Path::new("/ws"),
            ListSort {
                key: ListSortKey::Size,
                direction: SortDirection::Desc,
            },
            &mut cache,
        );
        let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, vec!["sub", "a.txt", "b.txt"], "同大小按路径升序");
    }

    #[test]
    fn artifact_rows_map_relative_path_size_and_modified_time() {
        let entries = vec![
            ArtifactEntry {
                relative_path: "src\\main.rs".to_string(),
                size_bytes: 12,
                modified_ms: 1234,
            },
            ArtifactEntry {
                relative_path: "README.md".to_string(),
                size_bytes: 5,
                modified_ms: 99,
            },
        ];
        let rows = artifact_rows(&entries);
        assert_eq!(
            rows,
            vec![row("src/main.rs", 12, 1234), row("README.md", 5, 99),]
        );
        let matched = filter_and_sort_file_rows(rows, "readme", ListSort::ARTIFACTS_DEFAULT);
        assert_eq!(relatives(&matched), vec!["README.md"]);
        assert!(filter_and_sort_file_rows(matched, "zzz", ListSort::ARTIFACTS_DEFAULT).is_empty());
    }

    #[test]
    fn clipboard_relative_path_uses_workspace_relative_forward_slashes() {
        let root = std::path::Path::new("/tmp/workspace");
        let nested = root.join("src").join("ui").join("App.tsx");
        assert_eq!(
            clipboard_relative_path(root, &nested),
            "src/ui/App.tsx",
            "复制的是工作区相对路径"
        );
        let outside = std::path::Path::new("/tmp/other/file.txt");
        assert_eq!(
            clipboard_relative_path(root, outside),
            "file.txt",
            "越界路径退回文件名"
        );
    }

    #[test]
    fn reveal_command_formats_platform_specific_arguments() {
        let path = std::path::Path::new("/tmp/workspace/src/main.rs");
        let (program, args) = reveal_command(path);
        if cfg!(target_os = "macos") {
            assert_eq!(program, "open");
            assert_eq!(args, vec![std::ffi::OsString::from("-R"), path.into()]);
        } else if cfg!(target_os = "windows") {
            assert_eq!(program, "explorer");
            assert_eq!(
                args,
                vec![std::ffi::OsString::from(
                    "/select,\"/tmp/workspace/src/main.rs\""
                )]
            );
        } else {
            assert_eq!(program, "xdg-open");
            assert_eq!(args, vec![std::ffi::OsString::from("/tmp/workspace/src")]);
        }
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

    #[test]
    fn file_kind_maps_extensions_and_special_names_deterministically() {
        assert_eq!(file_kind("src/main.rs"), FileKind::Code);
        assert_eq!(file_kind("App.TSX"), FileKind::Code);
        assert_eq!(file_kind("scripts/setup.py"), FileKind::Code);
        assert_eq!(file_kind("Cargo.toml"), FileKind::Config);
        assert_eq!(file_kind("config/app.YAML"), FileKind::Config);
        assert_eq!(file_kind("package.json"), FileKind::Config);
        assert_eq!(file_kind(".gitignore"), FileKind::Config);
        assert_eq!(file_kind(".env.local"), FileKind::Config);
        assert_eq!(file_kind("Dockerfile"), FileKind::Config);
        assert_eq!(file_kind("Makefile"), FileKind::Config);
        assert_eq!(file_kind("README.md"), FileKind::Doc);
        assert_eq!(file_kind("docs/notes.txt"), FileKind::Doc);
        assert_eq!(file_kind("LICENSE"), FileKind::Doc);
        assert_eq!(file_kind("assets/logo.PNG"), FileKind::Image);
        assert_eq!(file_kind("icon.svg"), FileKind::Image);
        assert_eq!(file_kind("scripts/build.sh"), FileKind::Shell);
        assert_eq!(file_kind("scripts/run.PS1"), FileKind::Shell);
        assert_eq!(file_kind(".zshrc"), FileKind::Shell);
        assert_eq!(file_kind("data.bin"), FileKind::Other);
        assert_eq!(file_kind("unknown"), FileKind::Other);
    }

    #[test]
    fn not_found_error_markers_cover_platform_messages() {
        for message in [
            "无法访问：No such file or directory (os error 2)",
            "无法访问：The system cannot find the path specified. (os error 3)",
            "无法访问：The system cannot find the file specified. (os error 2)",
            "无法访问：系统找不到指定的路径。",
            "无法访问：系统找不到指定的文件。",
        ] {
            assert!(is_not_found_error(message), "{message}");
        }
        for message in [
            "无法访问：Permission denied (os error 13)",
            "读取失败：Not a directory (os error 20)",
            "目标不是目录",
        ] {
            assert!(!is_not_found_error(message), "{message}");
        }
    }

    #[test]
    fn missing_workspace_error_becomes_friendly_state_only_for_not_found_root() {
        let dir = tempfile::tempdir().expect("临时目录");
        let missing = dir.path().join("gone");
        let io_error = std::fs::metadata(&missing).expect_err("路径不存在");
        let missing_error =
            classify_workspace_error("列出目录", &format!("无法访问：{io_error}"), Some(&missing));
        assert_eq!(
            missing_error,
            PanelError::WorkspaceMissing {
                path: missing.display().to_string()
            }
        );
        assert_eq!(
            missing_error.message(),
            format!("工作区路径不存在或无法访问：{}", missing.display())
        );
        let artifacts_missing =
            super::classify_artifacts_error(format!("无法读取工作区目录：{io_error}"), &missing);
        assert_eq!(artifacts_missing, missing_error);
        let artifacts_denied = super::classify_artifacts_error(
            "无法读取工作区目录：Permission denied (os error 13)".to_string(),
            &missing,
        );
        assert_eq!(
            artifacts_denied,
            PanelError::Other("无法读取工作区目录：Permission denied (os error 13)".to_string())
        );
        assert_eq!(
            WORKSPACE_MISSING_HINT,
            "请确认项目仍在原位置，或在左侧重新选择工作区"
        );

        let denied = classify_workspace_error(
            "列出目录",
            "无法访问：Permission denied (os error 13)",
            Some(&missing),
        );
        assert_eq!(
            denied,
            PanelError::Other("列出目录：无法访问：Permission denied (os error 13)".to_string())
        );
        assert_eq!(
            denied.message(),
            "列出目录：无法访问：Permission denied (os error 13)"
        );

        let existing = classify_workspace_error(
            "列出目录",
            "无法访问：No such file or directory (os error 2)",
            Some(dir.path()),
        );
        assert_eq!(
            existing,
            PanelError::Other(
                "列出目录：无法访问：No such file or directory (os error 2)".to_string()
            )
        );

        let other_action = classify_workspace_error(
            "删除",
            "无法访问：No such file or directory (os error 2)",
            Some(&missing),
        );
        assert!(matches!(other_action, PanelError::Other(text) if text.starts_with("删除：")));

        let no_root = classify_workspace_error(
            "列出目录",
            "无法访问：No such file or directory (os error 2)",
            None,
        );
        assert!(matches!(no_root, PanelError::Other(_)));
    }
}
