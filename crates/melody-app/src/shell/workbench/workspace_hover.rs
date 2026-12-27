//! 项目（工作区）行的悬停信息卡，对标 Kettu `HostHoverCard` / `ProjectCard`。
//!
//! 指针在项目行上静止 `HOVER_REST_MS` 后，卡片从侧栏右缘 8px 处浮出，第一行
//! （主机行）中线对齐项目行中线；离开项目行与卡片 `HOVER_CLOSE_MS` 后收起。
//! 卡片在壳层根覆盖层上渲染（能跨出侧栏与主卡片的边界），显隐状态由
//! [`WorkspaceHoverCard`] 实体持有，[`super::view::WorkbenchView`] 负责驱动
//! 状态机与后台 git 摘要查询。

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::component::animation::cubic_bezier;
use gpui_kit::component::{box_shadow, h_flex, v_flex, Icon, Sizable as _};
use gpui_kit::*;

use crate::motion::{transition_id, DURATION_BASE};
use crate::theme_bridge::{WEIGHT_MEDIUM, WEIGHT_SEMIBOLD};

/// 悬停静止多久后浮出卡片（Kettu `REST_MS`）。
pub(crate) const HOVER_REST_MS: u64 = 500;
/// 离开项目行 / 卡片后延迟收起（Kettu `CLOSE_MS`）。
pub(crate) const HOVER_CLOSE_MS: u64 = 150;

/// 卡片宽度（Kettu `calc(296px * ui-scale)`）。
const CARD_WIDTH: f32 = 296.0;
/// 卡片内边距：上下 12 / 左右 14（Kettu `padding: 12px 14px`）。
const CARD_PAD_Y: f32 = 12.0;
const CARD_PAD_X: f32 = 14.0;
/// 卡片基础字号（Kettu `--text-small` = 12px）。
const CARD_FONT_SIZE: f32 = 12.0;
/// 标题字号 13px（Kettu `calc(13px * type-scale-small)`）。
const CARD_TITLE_SIZE: f32 = 13.0;
/// 路径 / 辅助字号（Kettu `--text-caption` = 11px）。
const CARD_CAPTION_SIZE: f32 = 11.0;
/// 卡片与窗口边缘的最小距离（Kettu clamp 8px）。
const CARD_EDGE_PAD: f32 = 8.0;
/// 卡片与侧栏右缘的间距。
const CARD_GAP_TO_SIDEBAR: f32 = 8.0;
/// 卡片圆角（Kettu `calc(var(--radius-card) * 1.5)`；`--radius-card` = 12px）。
const CARD_RADIUS: f32 = 18.0;
/// 主机行行高：卡片顶边让这行的中线对齐项目行中线。
const WHERE_LINE_HEIGHT: f32 = 18.0;
/// 卡片自身 padding-top + 主机行半高：顶边 = 项目行中线 - 这个值。
const CARD_ANCHOR_OFFSET: f32 = CARD_PAD_Y + WHERE_LINE_HEIGHT / 2.0;
/// 展开动画起点：只先露出顶部 38px（Kettu `clip-path: inset(0 0 calc(100% - 38px) 0 round 8px)`）。
const CARD_GROW_FROM: f32 = 38.0;
/// git 摘要缓存有效期：过期后先显示旧值，同时后台刷新。
pub(crate) const GIT_TTL: Duration = Duration::from_secs(10);

/// Kettu `--ease-standard`：`cubic-bezier(0.2, 0.8, 0.2, 1)`。
fn ease_standard() -> impl Fn(f32) -> f32 + Send + 'static {
    let curve = cubic_bezier(0.2, 0.8, 0.2, 1.0);
    move |t: f32| curve(t)
}

/// 工作区的 git 摘要。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GitSummary {
    /// 不是 git 仓库（根目录不在任何工作树内）。
    NotRepo,
    /// 根目录所在仓库有 `changed` 个改动文件。
    Repo { changed: usize },
}

/// 悬浮卡当前展示的数据。
#[derive(Clone)]
pub(crate) struct WorkspaceHoverModel {
    pub workspace_id: String,
    pub name: String,
    pub compact_path: String,
    pub sessions_total: usize,
    pub sessions_running: usize,
    /// `None` = git 摘要尚未回来（也没有旧的缓存值）。
    pub git: Option<GitSummary>,
}

/// 项目悬停卡的共享状态：`WorkbenchView` 驱动，`ShellView` 观察并渲染。
pub(crate) struct WorkspaceHoverCard {
    /// 指针当前所在的项目行 id。
    pub(crate) hovered: Option<String>,
    /// 最新布局下每个项目行的 bounds（行内 `on_children_prepainted` 上报）。
    pub(crate) row_bounds: HashMap<String, Bounds<Pixels>>,
    /// 卡片锚定的项目行 bounds（卡片打开时记录；指针移到卡片上后仍用它定位）。
    pub(crate) anchor: Option<Bounds<Pixels>>,
    /// 已静止到点：卡片显示中。
    pub(crate) rested: bool,
    /// 指针在卡片自身上（保持打开，不启动收起计时）。
    pub(crate) card_hovered: bool,
    /// 计时器代次：进入 / 离开 / 清除都自增，旧定时器醒来发现代次不符即忽略。
    pub(crate) seq: u64,
    /// 「从无到有」显示代次：只用于展开动画 ElementId（切换工作区不重播）。
    pub(crate) open_seq: u64,
    /// 卡片当前数据。
    pub(crate) model: Option<WorkspaceHoverModel>,
    /// 卡片内容自然高度（渲染时量得，供展开动画与底部 clamp 用）。
    pub(crate) measured_height: f32,
    /// git 摘要缓存（按工作区根目录）。
    pub(crate) git_cache: HashMap<String, (GitSummary, Instant)>,
}

impl Default for WorkspaceHoverCard {
    fn default() -> Self {
        Self {
            hovered: None,
            row_bounds: HashMap::new(),
            anchor: None,
            rested: false,
            card_hovered: false,
            seq: 0,
            open_seq: 0,
            model: None,
            measured_height: 0.0,
            git_cache: HashMap::new(),
        }
    }
}

impl WorkspaceHoverCard {
    /// 是否有需要清理的行悬停 / 显示状态（不含 git 缓存）。
    pub(crate) fn is_active(&self) -> bool {
        self.rested || self.model.is_some() || self.hovered.is_some()
    }

    pub(crate) fn bump_seq(&mut self) -> u64 {
        self.seq = self.seq.wrapping_add(1);
        self.seq
    }

    /// 清空行 / 卡片显隐状态（保留行 bounds 与 git 缓存）。
    pub(crate) fn clear(&mut self) -> u64 {
        self.hovered = None;
        self.anchor = None;
        self.rested = false;
        self.card_hovered = false;
        self.model = None;
        self.measured_height = 0.0;
        self.bump_seq()
    }

    /// 项目行 bounds 变化（滚动 / 侧栏宽度变化 / 布局）：记录行位置，卡片开着时同步锚点。
    pub(crate) fn sync_row_bounds(&mut self, workspace_id: &str, bounds: Bounds<Pixels>) -> bool {
        let near = |a: Bounds<Pixels>, b: Bounds<Pixels>| {
            (a.origin.x - b.origin.x).as_f32().abs() <= 0.5
                && (a.origin.y - b.origin.y).as_f32().abs() <= 0.5
                && (a.size.height - b.size.height).as_f32().abs() <= 0.5
        };
        let changed = self
            .row_bounds
            .get(workspace_id)
            .is_none_or(|previous| !near(*previous, bounds));
        if changed {
            self.row_bounds.insert(workspace_id.to_string(), bounds);
        }
        if self
            .model
            .as_ref()
            .is_some_and(|model| model.workspace_id == workspace_id)
            && self.anchor.is_none_or(|anchor| !near(anchor, bounds))
        {
            self.anchor = Some(bounds);
            return true;
        }
        changed
    }
}

/// Kettu `compactDisplayPath`：家目录缩成 `~`。
pub(crate) fn compact_display_path(path: &str) -> String {
    let raw = path.trim().trim_end_matches(['/', '\\']);
    if raw.is_empty() {
        return path.trim().to_string();
    }
    let parts: Vec<&str> = raw.split('/').collect();
    // `/Users/<name>[/...]` 与 `/home/<name>[/...]`。
    if parts.len() >= 3 && (parts[1] == "Users" || parts[1] == "home") && !parts[2].is_empty() {
        let rest = parts[3..].join("/");
        return if rest.is_empty() {
            "~".to_string()
        } else {
            format!("~/{rest}")
        };
    }
    // Windows：`C:\Users\<name>[\...]`（不区分盘符与 Users 大小写）。
    if raw.len() > 3 && raw.as_bytes()[1] == b':' && matches!(raw.as_bytes()[2], b'\\' | b'/') {
        let rest = &raw[3..];
        let mut segments = rest
            .split(['\\', '/'])
            .filter(|segment| !segment.is_empty());
        if segments
            .next()
            .is_some_and(|first| first.eq_ignore_ascii_case("users"))
        {
            if let Some(_user) = segments.next() {
                let tail: Vec<&str> = segments.collect();
                return if tail.is_empty() {
                    "~".to_string()
                } else {
                    format!("~/{}", tail.join("/"))
                };
            }
        }
    }
    raw.to_string()
}

/// 在后台线程计算工作区根目录的 git 摘要。
pub(crate) fn compute_git_summary(root: &str) -> GitSummary {
    use std::process::{Command, Stdio};

    let inside = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--is-inside-work-tree"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())
        .is_some_and(|output| String::from_utf8_lossy(&output.stdout).trim() == "true");
    if !inside {
        return GitSummary::NotRepo;
    }
    let changed = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["status", "--porcelain=v1", "-uall"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| {
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter(|line| !line.is_empty())
                .count()
        })
        .unwrap_or(0);
    GitSummary::Repo { changed }
}

/// 从主题取出的卡片配色（`cx.theme()` 的借用结束之后再读实体状态）。
pub(crate) struct HoverCardPalette {
    pub popover: Hsla,
    pub ink: Hsla,
    pub muted: Hsla,
    pub subtle: Hsla,
    pub border: Hsla,
    pub folder: Hsla,
}

/// 在壳层根覆盖层上渲染项目悬停卡。
///
/// `sidebar_right` 是侧栏右缘的窗口 x 坐标（icon rail 宽 + 侧栏动画宽度）。
pub(crate) fn render_workspace_hover_card(
    state: &WorkspaceHoverCard,
    sidebar_right: f32,
    viewport_height: f32,
    palette: HoverCardPalette,
    weak: WeakEntity<super::view::WorkbenchView>,
    motion_enabled: bool,
) -> Option<AnyElement> {
    if !state.rested {
        return None;
    }
    let model = state.model.as_ref()?;
    let anchor = state.anchor?;

    let row_center = anchor.origin.y.as_f32() + anchor.size.height.as_f32() / 2.0;
    let desired_top = row_center - CARD_ANCHOR_OFFSET;
    let max_top = (viewport_height - state.measured_height - CARD_EDGE_PAD).max(CARD_EDGE_PAD);
    let top = desired_top.clamp(CARD_EDGE_PAD, max_top);
    let left = sidebar_right + CARD_GAP_TO_SIDEBAR;

    let faint = palette.muted.alpha(0.68);
    let (host_icon, this_device) = if cfg!(target_os = "macos") {
        (IconName::Apple, "这台 Mac")
    } else {
        (IconName::Computer, "这台电脑")
    };

    let where_row = h_flex()
        .h(px(WHERE_LINE_HEIGHT))
        .items_center()
        .gap(px(6.))
        .child(
            Icon::new(host_icon)
                .with_size(px(13.))
                .text_color(palette.muted),
        )
        .child(
            div()
                .text_size(px(CARD_FONT_SIZE))
                .line_height(px(16.))
                .font_weight(FontWeight(WEIGHT_MEDIUM))
                .text_color(palette.ink)
                .child("本机"),
        )
        .child(
            div()
                .text_size(px(CARD_FONT_SIZE))
                .line_height(px(16.))
                .text_color(faint)
                .child("·"),
        )
        .child(
            div()
                .text_size(px(CARD_FONT_SIZE))
                .line_height(px(16.))
                .text_color(palette.muted)
                .child(this_device),
        );

    let head = h_flex()
        .min_w_0()
        .items_center()
        .gap(px(10.))
        .child(
            div()
                .flex_none()
                .size(px(32.))
                .rounded(px(8.))
                .bg(palette.subtle)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(IconName::Folder)
                        .with_size(px(18.))
                        .text_color(palette.folder),
                ),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(1.))
                .child(
                    div()
                        .truncate()
                        .text_size(px(CARD_TITLE_SIZE))
                        .line_height(px(18.))
                        .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                        .text_color(palette.ink)
                        .child(model.name.clone()),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(CARD_CAPTION_SIZE))
                        .line_height(px(15.))
                        .text_color(palette.muted)
                        .child(model.compact_path.clone()),
                ),
        );

    let mut sessions = format!("{} 个会话", model.sessions_total);
    if model.sessions_running > 0 {
        sessions.push_str(&format!(" · {} 个在跑", model.sessions_running));
    }
    let repos = match model.git {
        Some(GitSummary::NotRepo) => "不是 git 仓库".to_string(),
        Some(GitSummary::Repo { changed: 0 }) => "1 个 git 仓库".to_string(),
        Some(GitSummary::Repo { changed }) => format!("1 个 git 仓库 · {changed} 个文件有改动"),
        None => "正在读取…".to_string(),
    };

    let stat_row = |label: &'static str, value: String| {
        h_flex()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex_none()
                    .line_height(px(17.))
                    .text_size(px(CARD_FONT_SIZE))
                    .text_color(faint)
                    .child(label),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .line_height(px(17.))
                    .text_size(px(CARD_FONT_SIZE))
                    .text_color(palette.ink)
                    .child(value),
            )
    };

    let rows = v_flex()
        .pt(px(10.))
        .border_t_1()
        .border_color(palette.border)
        .gap(px(5.))
        .child(stat_row("会话", sessions))
        .child(stat_row("仓库", repos));

    let content = v_flex()
        .w_full()
        .pt(px(CARD_PAD_Y))
        .pb(px(CARD_PAD_Y))
        .px(px(CARD_PAD_X))
        .gap(px(10.))
        .child(where_row)
        .child(head)
        .child(rows);

    let height_cell = Rc::new(Cell::new(state.measured_height.max(CARD_GROW_FROM)));
    let prepaint_cell = height_cell.clone();
    let measure_weak = weak.clone();
    let clip = div()
        .on_children_prepainted(move |bounds, _, cx| {
            let Some(child) = bounds.first() else {
                return;
            };
            let height = child.size.height.as_f32();
            if (prepaint_cell.get() - height).abs() <= 0.5 {
                return;
            }
            prepaint_cell.set(height);
            let _ = measure_weak.update(cx, |view, cx| {
                view.set_workspace_hover_card_height(height, cx)
            });
        })
        .id("workspace-hover-clip")
        .w(px(CARD_WIDTH))
        .overflow_hidden()
        .child(content);

    // 入场：从顶部 38px 条带向下展开（Kettu `kettu-host-card-grow`，180ms）。
    let clip: AnyElement = if motion_enabled {
        clip.with_animation(
            transition_id("workspace-hover-card", "open", state.open_seq),
            Animation::new(DURATION_BASE).with_easing(ease_standard()),
            move |this, delta| {
                let progress = delta.clamp(0.0, 1.0);
                let target = height_cell.get().max(CARD_GROW_FROM);
                let visible = CARD_GROW_FROM + (target - CARD_GROW_FROM) * progress;
                // 动画中 clip 圆角 8 → 12；播完落到卡片自身的 18px 圆角。
                let radius = if progress >= 1.0 {
                    CARD_RADIUS
                } else {
                    8.0 + 4.0 * progress
                };
                this.h(px(visible)).rounded(px(radius))
            },
        )
        .into_any_element()
    } else {
        clip.rounded(px(CARD_RADIUS)).into_any_element()
    };

    Some(
        div()
            .id("workspace-hover-card")
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(CARD_WIDTH))
            .rounded(px(CARD_RADIUS))
            .bg(palette.popover)
            .shadow(vec![
                box_shadow(0., 14., 36., 0., black().opacity(0.22)),
                box_shadow(0., 2., 8., 0., black().opacity(0.10)),
            ])
            .on_hover(move |hovered, _, cx| {
                let _ = weak.update(cx, |view, cx| view.workspace_card_hover(*hovered, cx));
            })
            .child(clip)
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::{compact_display_path, compute_git_summary, GitSummary};

    #[test]
    fn compact_display_path_shortens_home_directories() {
        assert_eq!(
            compact_display_path("/Users/lhy/Project/Client/melody-alpha"),
            "~/Project/Client/melody-alpha"
        );
        assert_eq!(compact_display_path("/Users/lhy"), "~");
        assert_eq!(compact_display_path("/home/alice/work/"), "~/work");
        assert_eq!(
            compact_display_path("/opt/projects/melody"),
            "/opt/projects/melody"
        );
        assert_eq!(
            compact_display_path("C:\\Users\\Bob\\code\\app"),
            "~/code/app"
        );
        assert_eq!(compact_display_path("C:\\Work\\app"), "C:\\Work\\app");
    }

    #[test]
    fn compute_git_summary_distinguishes_repo_and_non_repo() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        assert_eq!(
            compute_git_summary(&dir.path().to_string_lossy()),
            GitSummary::NotRepo
        );
        Ok(())
    }
}
